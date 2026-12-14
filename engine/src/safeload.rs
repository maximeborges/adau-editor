//! ADAU1701 **safeload**: glitch-free parameter-RAM updates while the core runs.
//!
//! Up to five `(param address, word)` pairs are staged in the safeload registers, then the IST bit
//! of the core-control register is set; the DSP copies the staged words into parameter RAM within
//! one audio frame (one LRCLK, 21 µs at 48 kHz), between program passes. A biquad's five coefficients
//! therefore change together instead of running for a frame or two with a mix of old and new values.
//!
//! The sequence is a port of SigmaStudio's own ADAU1701 USBi driver (`Sigma100EB_USBi.WriteSafeLoad`
//! and `CoreForceSafeloadBit` in `Sigma100.dll`) with the register map of its
//! `SpiSpecMap100`, cross-checked against the ADAU1701 datasheet (Rev. C, Table 38 and the core
//! control register's IST bit):
//!
//! | Register | Addresses | Bytes | Written as |
//! |---|---|---|---|
//! | Safeload data 0–4 | `0x0810`–`0x0814` | 5 | `[0x00, w3, w2, w1, w0]` (the 4-byte 5.23 word, zero-extended) |
//! | Safeload address 0–4 | `0x0815`–`0x0819` | 2 | parameter RAM address, big-endian |
//! | DSP core control | `0x081C` | 2 | the current core value with IST (`0x0020`) set |
//!
//! Per batch of ≤ 5 words, slot `i` gets data then address (SigmaStudio's order), then one IST write.
//! Only the slots written since the last transfer are copied (datasheet), so short batches leave the
//! other slots alone. IST clears itself; the next batch's register writes take far longer than one
//! frame on any control-port transport (a single I2C byte at 400 kHz is ~22 µs), so no explicit wait
//! is needed between batches — SigmaStudio inserts none either.
//!
//! **Batches never split a filter.** Between two transfers the DSP runs for many samples with the
//! first batch applied and the second not; if a biquad's coefficients straddled them, it would run
//! with new feedback coefficients next to old ones, which can be unstable (full-scale output for
//! as long as it lasts). [`Groups`] finds the coefficients that belong together from the program
//! itself — those multiplied into one accumulator chain — and [`Groups::batches`] keeps each group
//! in one transfer.

use std::collections::HashMap;

use crate::download;
use crate::word::{mux, reg_dest, Word};

/// First safeload data register (`SafeLoadDataRegisters`, 5 × 5 bytes).
pub const DATA_REG: u16 = 0x0810;
/// First safeload address register (`SafeLoadAddressRegisters`, 5 × 2 bytes).
pub const ADDR_REG: u16 = 0x0815;
/// DSP core-control register.
pub const CORE_REG: u16 = 0x081C;
/// Core-control "Initiate Safeload Transfer" bit.
pub const IST: u16 = 0x0020;
/// Words per safeload transfer.
pub const SLOTS: usize = 5;

/// One control-port register write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegWrite {
    pub reg: u16,
    pub data: Vec<u8>,
}

/// One safeload transfer: at most [`SLOTS`] `(param address, word)` pairs, applied together.
pub type Batch = Vec<(u16, [u8; 4])>;

/// The parameter words a program uses together: the named coefficients multiplied into one
/// accumulator chain (`accum = 0 + c0·d0`, then `accum = accum + c1·d1`, …), such as a biquad's
/// B0…A2. A coefficient used in several chains joins them into one group.
#[derive(Debug, Clone, Default)]
pub struct Groups {
    /// Parameter address → group id (addresses no chain multiplies are absent).
    group_of: HashMap<u16, usize>,
}

impl Groups {
    /// The groups of `program` (assembled 40-bit words).
    pub fn from_program(program: &[u64]) -> Groups {
        // Union-find over chain ids; each accumulator holds the chain its value belongs to.
        let mut parent: Vec<usize> = Vec::new();
        fn find(parent: &mut [usize], mut x: usize) -> usize {
            while parent[x] != x {
                parent[x] = parent[parent[x]];
                x = parent[x];
            }
            x
        }
        let mut acc: [Option<usize>; 3] = [None; 3];
        let mut chain_of: HashMap<u16, usize> = HashMap::new();
        for &raw in program {
            let w = Word::decode(raw);
            if !matches!(w.reg_dest, reg_dest::ACCUM0 | reg_dest::ACCUM1 | reg_dest::ACCUM2) {
                continue;
            }
            let k = (w.reg_dest - reg_dest::ACCUM0) as usize;
            // The value added to the product: a running accumulator continues its chain; zero, an
            // input port or the dB register starts a new one.
            let src = match w.mux {
                mux::ACCUM0
                | mux::ACC0_AND_XREG
                | mux::ACC0_OR_XREG
                | mux::ACC0_XOR_XREG
                | mux::ACCUM0_ABS
                | mux::ACC0_SHL23
                | mux::ACC0_SHR23 => acc[0],
                mux::ACCUM1 => acc[1],
                mux::ACCUM2 => acc[2],
                _ => None,
            };
            let chain = src.unwrap_or_else(|| {
                parent.push(parent.len());
                parent.len() - 1
            });
            acc[k] = Some(chain);
            if (512..1024).contains(&w.coeff_addr) {
                let addr = w.coeff_addr - 512;
                match chain_of.get(&addr) {
                    Some(&other) => {
                        let (a, b) = (find(&mut parent, other), find(&mut parent, chain));
                        parent[a] = b;
                    }
                    None => {
                        chain_of.insert(addr, chain);
                    }
                }
            }
        }
        let group_of = chain_of.into_iter().map(|(a, c)| (a, find(&mut parent, c))).collect();
        Groups { group_of }
    }

    /// The group of parameter word `addr`, if a chain multiplies it.
    pub fn group(&self, addr: u16) -> Option<usize> {
        self.group_of.get(&addr).copied()
    }

    /// Split `words` into safeload transfers that keep every group whole: the words of one group
    /// go in one batch, and groups are packed in address order up to [`SLOTS`] words a batch. A
    /// group with more changed words than a batch holds (a mixer's many gains, say) is split, in
    /// address order.
    pub fn batches(&self, words: &[(u16, [u8; 4])]) -> Vec<Batch> {
        let mut sorted = words.to_vec();
        sorted.sort_by_key(|&(a, _)| a);
        // Gather each group's words, in the order of its first (lowest) address.
        let mut order: Vec<Batch> = Vec::new();
        let mut index: HashMap<usize, usize> = HashMap::new();
        for w in sorted {
            match self.group(w.0) {
                Some(g) => match index.get(&g) {
                    Some(&i) => order[i].push(w),
                    None => {
                        index.insert(g, order.len());
                        order.push(vec![w]);
                    }
                },
                None => order.push(vec![w]),
            }
        }
        let mut out: Vec<Batch> = Vec::new();
        for group in order {
            if group.len() > SLOTS {
                out.extend(group.chunks(SLOTS).map(<[_]>::to_vec));
                continue;
            }
            match out.last_mut() {
                Some(last) if last.len() + group.len() <= SLOTS => last.extend(group),
                _ => out.push(group),
            }
        }
        out
    }
}

/// The register writes that safeload `batches` (each ≤ [`SLOTS`] param-RAM `(address, 4-byte word)`
/// pairs, one transfer each; see [`Groups::batches`]) with core-control value `core` preserved
/// around the IST bit. Errors on an address outside parameter RAM (safeload only targets parameter
/// RAM) or a batch larger than the safeload registers.
pub fn plan(batches: &[Batch], core: u16) -> Result<Vec<RegWrite>, String> {
    let words = || batches.iter().flatten();
    if let Some(&(a, _)) = words().find(|(a, _)| (*a as u32) >= download::addr::PROGRAM_RAM) {
        return Err(format!("safeload only reaches parameter RAM (0x0000–0x03FF), not {a:#06x}"));
    }
    if let Some(b) = batches.iter().find(|b| b.len() > SLOTS) {
        return Err(format!("a safeload transfer holds at most {SLOTS} words, not {}", b.len()));
    }
    let n = words().count();
    let mut out = Vec::with_capacity(n * 2 + batches.len());
    for batch in batches.iter().filter(|b| !b.is_empty()) {
        for (i, &(addr, w)) in batch.iter().enumerate() {
            out.push(RegWrite { reg: DATA_REG + i as u16, data: vec![0, w[0], w[1], w[2], w[3]] });
            out.push(RegWrite { reg: ADDR_REG + i as u16, data: addr.to_be_bytes().to_vec() });
        }
        out.push(RegWrite { reg: CORE_REG, data: (core | IST).to_be_bytes().to_vec() });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(a: u16, v: u32) -> (u16, [u8; 4]) {
        (a, v.to_be_bytes())
    }

    #[test]
    fn one_word_is_data_address_then_ist() {
        let p = plan(&[vec![w(0x0005, 0x0080_0000)]], 0x001C).unwrap();
        assert_eq!(
            p,
            vec![
                RegWrite { reg: 0x0810, data: vec![0, 0x00, 0x80, 0x00, 0x00] },
                RegWrite { reg: 0x0815, data: vec![0x00, 0x05] },
                RegWrite { reg: 0x081C, data: vec![0x00, 0x3C] },
            ]
        );
    }

    #[test]
    fn each_batch_ends_with_ist() {
        let words: Vec<_> = (0..12u16).map(|i| w(0x0100 + i, i as u32)).collect();
        let batches: Vec<Batch> = words.chunks(SLOTS).map(<[_]>::to_vec).collect();
        let p = plan(&batches, 0x001C).unwrap();
        // 12 words = 5 + 5 + 2 → 3 IST writes, each after its batch's slots.
        let ist: Vec<usize> =
            p.iter().enumerate().filter(|(_, r)| r.reg == CORE_REG).map(|(i, _)| i).collect();
        assert_eq!(ist, vec![10, 21, 26]);
        // The third batch reuses slots 0 and 1 for words 10 and 11.
        assert_eq!(p[22], RegWrite { reg: 0x0810, data: vec![0, 0, 0, 0, 10] });
        assert_eq!(p[23], RegWrite { reg: 0x0815, data: vec![0x01, 0x0A] });
        assert_eq!(p[25], RegWrite { reg: 0x0816, data: vec![0x01, 0x0B] });
    }

    #[test]
    fn ist_preserves_the_other_core_bits() {
        let p = plan(&[vec![w(0, 1)]], 0x3018).unwrap();
        assert_eq!(p.last().unwrap().data, vec![0x30, 0x38]);
    }

    #[test]
    fn rejects_non_parameter_ram() {
        assert!(plan(&[vec![w(0x0400, 0)]], 0x001C).is_err());
        assert!(plan(&[(0..6).map(|a| w(a, 0)).collect()], 0x001C).is_err(), "six words in one transfer");
    }
}
