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

use crate::download;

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

/// The register writes that safeload `words` (param-RAM `(address, 4-byte word)` pairs, in order)
/// with core-control value `core` preserved around the IST bit. Errors on an address outside
/// parameter RAM (safeload only targets parameter RAM).
pub fn plan(words: &[(u16, [u8; 4])], core: u16) -> Result<Vec<RegWrite>, String> {
    if let Some(&(a, _)) = words.iter().find(|(a, _)| (*a as u32) >= download::addr::PROGRAM_RAM) {
        return Err(format!("safeload only reaches parameter RAM (0x0000–0x03FF), not {a:#06x}"));
    }
    let mut out = Vec::with_capacity(words.len() * 2 + words.len().div_ceil(SLOTS));
    for batch in words.chunks(SLOTS) {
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
        let p = plan(&[w(0x0005, 0x0080_0000)], 0x001C).unwrap();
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
    fn batches_of_five_each_end_with_ist() {
        let words: Vec<_> = (0..12u16).map(|i| w(0x0100 + i, i as u32)).collect();
        let p = plan(&words, 0x001C).unwrap();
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
        let p = plan(&[w(0, 1)], 0x3018).unwrap();
        assert_eq!(p.last().unwrap().data, vec![0x30, 0x38]);
    }

    #[test]
    fn rejects_non_parameter_ram() {
        assert!(plan(&[w(0x0400, 0)], 0x001C).is_err());
    }
}
