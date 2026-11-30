//! An instruction-level interpreter of the ADAU1701 (Sigma100) core.
//!
//! It runs an assembled 1024-word program once per sample over data RAM, parameter RAM, the ROM
//! constants, the serial inputs and the hardware registers, and records the outputs (`digout`,
//! `regout`). It serves two purposes: DIFFERENTIAL testing of the optimising compiler
//! (`optimise.rs`: the Compatible and the Optimised program run side by side on the same inputs),
//! and the editor's Simulation mode (a design heard offline, see [`crate::simdev`]). Its
//! self-checks run stock programs against known behaviour (a biquad's frequency response, a gain, a
//! delay, a mux), so its semantics are plausible — but several details of the real core are NOT
//! confirmed and are modelled as documented in docs/internals/SIMULATOR.md ("ASSUMED"): accumulator width /
//! saturation, store rounding, the `shiftleft23` low-part store, bitwise ops, `db`/`dbreg`,
//! `update_slew` (the hardware coefficient slew is not modelled), ROM `sin_*` values, and pipeline
//! hazards (none modelled: every instruction sees the previous one's result).
//!
//! Word semantics (see `word.rs` / `asm.rs`; note the assembler's bit naming: bit 8 `data_off_en`
//! adds `yreg` to the COEFF address, bit 7 `coeff_off_en` adds `xreg` to the DATA address):
//! - MAC (`reg_dest` 1–4): `dest = src(mux) ± coeff × data`, accumulators exact (i128, 2^-46 units).
//! - store (`reg_dest` 7): `data[a] = src` → 28-bit word (floor, saturating); `ser_port` reads the
//!   next serial input channel (k-th read of the sample = channel k).
//! - out (`reg_dest` 0): `digout[n]` / `regout[...]` = src as a 28-bit word.
//! - `xreg = coeff[..]` (5), `yreg = data[..]` (6): raw 28-bit words; as offsets they are integers.
//! - `ucr` latches (acc0, acc1) after the instruction; `skip` drops this instruction's write when
//!   the selected condition holds on the latched values; `swap` (stores) stores accum1 for accum0.
//! - Data RAM below 2048 is circular: the base advances by one word per sample, so a word written
//!   at address a+1 is read at address a one sample later (`x_zm1` is declared before `x`).
//!
//! Speed: the program is decoded once into a compact op list (NOPs dropped; plain MACs and stores
//! take a fast path) and every coefficient read is one load from a flat 2048-word coefficient
//! memory (ROM + parameter RAM + hardware registers, refreshed each sample). See
//! `cargo run --release -p sigma100 --example sim_bench` for the real-time factor.

use crate::asm::{DIGOUT_START, PROGRAM_SIZE, RAM_CONST_START};
use crate::compile::CompiledProgram;
use crate::word::{mux, reg_dest, Word};

const DATA_WORDS: usize = 2048;
const MASK: usize = DATA_WORDS - 1;
/// Coefficient address space (11 bits).
const COEFF_WORDS: usize = 2048;
/// An always-zero coefficient slot (between the ROM and parameter RAM) for unmapped addresses.
const ZERO_COEFF: u16 = 300;
const W_MIN: i64 = -(1 << 27);
const W_MAX: i64 = (1 << 27) - 1;
const LOW: i128 = (1 << 23) - 1;

/// ASSUMED: what `db` reads from `dbreg` (a 2^-46-unit value `v`): the level `1 + log2(v) / 32`,
/// floored at 0 (`v` ≤ 2^-32, or not positive). The cells read word `floor(32 · db)` of a table,
/// so one word is a factor of 2 in `v`, which is what SigmaStudio's own tables expect:
/// `DivisionAlgDB` looks `db(|x| / 16)` up in a reciprocal table that halves per word (1/|x| right
/// for |x| = 2^-6 at word 22), and the compressor cells look `db(x²)` (a power: a factor of 2 ≈
/// 3 dB) up in their 3 dB-per-word gain curves, +6 dB peak / +3 dB RMS at word 32. Whether the
/// core's log is exact or a piecewise-linear mantissa is not confirmed.
fn db_level(dbreg: i128) -> i128 {
    if dbreg <= 0 {
        return 0;
    }
    let level = 1.0 + (dbreg as f64 / (1u64 << 46) as f64).log2() / 32.0;
    if level <= 0.0 {
        0
    } else {
        (level * (1u64 << 46) as f64) as i128
    }
}

/// Saturate to a 28-bit data word.
fn sat(v: i64) -> i64 {
    v.clamp(W_MIN, W_MAX)
}

/// How an op executes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// `accumK = (0 | accumJ) ± coeff[c] × data[d]`: no condition, no offsets, RAM data.
    Mac,
    /// [`Kind::Mac`] over a constant data word (`data[one]`, `data[zero]`…, held in `daddr`).
    MacConst,
    /// `data[d] = accumJ`: no condition, no offset, RAM address.
    Store,
    /// Anything else.
    General,
}

/// One pre-decoded program word (NOPs are dropped: they change no state in this model).
#[derive(Clone, Copy, Debug)]
struct Op {
    kind: Kind,
    dest: u8,
    mux: u8,
    sub: bool,
    skip: bool,
    swap: bool,
    ucr: bool,
    cond: u8,
    /// Coefficient address (an unmapped one points at an always-zero slot).
    caddr: u16,
    /// `coeff[a + yreg]`.
    yoff: bool,
    /// Data address before the `xreg` offset.
    daddr: i64,
    /// `data[a + xreg]`.
    xoff: bool,
}

/// The NOP word (`asm::assemble("nop")`).
const NOP: u64 = 0x00_0000_0001;

/// ROM constant at coefficient address `a` (5.23 units), or `None` outside the ROM.
fn rom(a: i64) -> Option<i64> {
    match a {
        // ASSUMED: one sine period over 256 entries (+4 guard), 5.23.
        0..=259 => {
            Some(((a as f64) * std::f64::consts::TAU / 256.0).sin().mul_add(8_388_608.0, 0.0).round() as i64)
        }
        260..=264 => Some(1i64 << (23 + (264 - a))),
        265..=287 => Some(1i64 << (23 - (a - 264))),
        _ => None,
    }
}

fn decode_ops(words: &[u64]) -> Vec<Op> {
    words
        .iter()
        .take(PROGRAM_SIZE)
        .filter(|&&w| w != NOP)
        .map(|&w| {
            let w = Word::decode(w);
            let plain = w.skip_on_cond == 0 && w.swap_on_cond == 0 && w.coeff_off_en == 0;
            let ram = (w.data_addr as usize) < DATA_WORDS;
            // Every source but the serial port (which advances a per-sample read counter).
            let acc_src = w.mux != mux::SER_PORT;
            // The fixed RAM constants (`zero`, `one`, …): their value never changes.
            let dconst = match w.data_addr {
                8187 | 8189 => Some(0),
                8190 => Some(1 << 23),
                8191 => Some(1),
                _ => None,
            };
            let mac = matches!(w.reg_dest, reg_dest::ACCUM0 | reg_dest::ACCUM1 | reg_dest::ACCUM2)
                && plain
                && acc_src
                && w.data_off_en == 0;
            let kind = match w.reg_dest {
                _ if mac && ram => Kind::Mac,
                _ if mac && dconst.is_some() => Kind::MacConst,
                reg_dest::DATA if plain && ram && acc_src && w.mux != mux::ZERO => Kind::Store,
                _ => Kind::General,
            };
            let caddr = w.coeff_addr;
            Op {
                kind,
                dest: w.reg_dest,
                mux: w.mux,
                sub: w.subtract == 1,
                skip: w.skip_on_cond == 1,
                swap: w.swap_on_cond == 1,
                ucr: w.update_cond == 1,
                cond: w.cond_sel,
                caddr: if (caddr as usize) < COEFF_WORDS { caddr } else { ZERO_COEFF },
                yoff: w.data_off_en == 1,
                daddr: if kind == Kind::MacConst { dconst.unwrap_or(0) } else { w.data_addr as i64 },
                xoff: w.coeff_off_en == 1,
            }
        })
        .collect()
}

/// A running ADAU1701 program.
#[derive(Clone)]
pub struct Sim {
    /// The loaded program words, as assembled (for read-back).
    words: Vec<u64>,
    ops: Vec<Op>,
    /// Parameter RAM, 1024 raw 5.23 words (addresses 0..1023 = coeff addresses 512..1535).
    pub params: Vec<i64>,
    /// The whole coefficient space as the core reads it (ROM, `params`, registers, `yreg`).
    cmem: Vec<i64>,
    data: Vec<i64>,
    base: usize,
    acc: [i128; 3],
    dbreg: i128,
    xreg: i64,
    yreg: i64,
    latch: (i128, i128),
    /// Serial inputs for the next sample, by channel (5.23 words).
    pub inputs: Vec<i64>,
    /// `digout[0..=11]` after the last sample (DIG0–7, DAC0–3).
    pub digout: [i64; 12],
    /// `regout` window (INTFACE_0..7, GPIO_0..11, GPIO_ALL) after the last sample.
    pub regout: [i64; 21],
    /// Hardware inputs the program reads as coefficients: GPIO pins (raw words), aux ADCs, interface.
    pub gpio: [i64; 13],
    pub aux_adc: [i64; 4],
    pub intface: [i64; 8],
}

impl Sim {
    /// A fresh core (zeroed data RAM) loaded with `p`'s program and parameter RAM.
    pub fn new(p: &CompiledProgram) -> Sim {
        let mut s = Sim::empty();
        s.load(p);
        s
    }

    /// A core with no program (every sample is silent until [`Sim::load`]).
    pub fn empty() -> Sim {
        let mut cmem = vec![0i64; COEFF_WORDS];
        for (a, w) in cmem.iter_mut().enumerate().take(512) {
            *w = rom(a as i64).unwrap_or(0);
        }
        Sim {
            words: Vec::new(),
            ops: Vec::new(),
            params: vec![0; 1024],
            cmem,
            data: vec![0; DATA_WORDS],
            base: 0,
            acc: [0; 3],
            dbreg: 0,
            xreg: 0,
            yreg: 0,
            latch: (0, 0),
            inputs: vec![0; 8],
            digout: [0; 12],
            regout: [0; 21],
            gpio: [0; 13],
            aux_adc: [0; 4],
            intface: [0; 8],
        }
    }

    /// Load `p` as a download does: new program and parameter RAM, data RAM and registers cleared.
    /// Hardware inputs (GPIO, aux ADC, interface) and the serial inputs are kept.
    pub fn load(&mut self, p: &CompiledProgram) {
        self.load_words(&p.program, p.params.iter().map(|&(a, q)| (a, q.0 as i64)));
    }

    /// [`Sim::load`] from raw program words and `(param address, 5.23 word)` pairs.
    pub fn load_words(&mut self, program: &[u64], params: impl IntoIterator<Item = (u16, i64)>) {
        self.words = program.to_vec();
        self.ops = decode_ops(program);
        self.params.iter_mut().for_each(|w| *w = 0);
        for (a, v) in params {
            if let Some(w) = self.params.get_mut(a as usize) {
                *w = v;
            }
        }
        self.data.iter_mut().for_each(|w| *w = 0);
        self.base = 0;
        self.acc = [0; 3];
        self.dbreg = 0;
        self.xreg = 0;
        self.yreg = 0;
        self.latch = (0, 0);
        self.digout = [0; 12];
        self.regout = [0; 21];
    }

    /// The loaded program words (a device's program-RAM read-back).
    pub fn program_words(&self) -> &[u64] {
        &self.words
    }

    /// Instructions executed per sample (NOPs excluded).
    pub fn instructions(&self) -> usize {
        self.ops.len()
    }

    /// How many ops take the (MAC, store) fast paths — a profiling aid.
    pub fn fast_ops(&self) -> (usize, usize) {
        let n = |k| self.ops.iter().filter(|o| o.kind == k).count();
        (n(Kind::Mac), n(Kind::Store))
    }

    /// Copy parameter RAM and the hardware inputs into the coefficient memory.
    fn refresh_cmem(&mut self) {
        self.cmem[512..1536].copy_from_slice(&self.params[..1024]);
        self.cmem[1536..1544].copy_from_slice(&self.intface);
        self.cmem[1544..1557].copy_from_slice(&self.gpio);
        self.cmem[1557..1561].copy_from_slice(&self.aux_adc);
        self.cmem[2047] = self.yreg;
    }

    /// Coefficient at address `a` (0 outside the 11-bit space).
    #[inline(always)]
    fn coeff(&self, a: i64) -> i64 {
        if (0..COEFF_WORDS as i64).contains(&a) {
            self.cmem[a as usize]
        } else {
            0
        }
    }

    #[inline(always)]
    fn data_index(&self, a: i64) -> usize {
        (a.rem_euclid(DATA_WORDS as i64) as usize + self.base) & MASK
    }

    /// Data word at address `a` (fixed window above `RAM_CONST_START`, else circular RAM).
    #[inline(always)]
    fn data(&self, a: i64) -> i64 {
        if (0..DATA_WORDS as i64).contains(&a) {
            return self.data[(a as usize + self.base) & MASK];
        }
        match a {
            8187 => 0,
            8188 => self.xreg,
            8189 => 0,
            8190 => 1 << 23,
            8191 => 1,
            a if a >= RAM_CONST_START as i64 => 0,
            a => self.data[self.data_index(a)],
        }
    }

    /// The mux source as a 2^-46-unit value.
    #[inline(always)]
    fn src(&self, m: u8, ser: &mut usize) -> i128 {
        let a0 = self.acc[0];
        match m {
            mux::ZERO => 0,
            mux::ACCUM0 => a0,
            mux::ACCUM1 => self.acc[1],
            mux::ACCUM2 => self.acc[2],
            mux::SER_PORT => {
                let v = self.inputs.get(*ser).copied().unwrap_or(0);
                *ser += 1;
                (v as i128) << 23
            }
            mux::ACC0_AND_XREG => (((a0 >> 23) as i64 & self.xreg) as i128) << 23,
            mux::ACC0_OR_XREG => (((a0 >> 23) as i64 | self.xreg) as i128) << 23,
            mux::ACC0_XOR_XREG => (((a0 >> 23) as i64 ^ self.xreg) as i128) << 23,
            mux::ACCUM0_ABS => a0.abs(),
            // ASSUMED: the low part below the 5.23 LSB, positioned as a data word.
            mux::ACC0_SHL23 => (a0 & LOW) << 23,
            mux::ACC0_SHR23 => a0 >> 23,
            mux::DB => db_level(self.dbreg),
            _ => 0,
        }
    }

    #[inline(always)]
    fn cond(&self, sel: u8) -> bool {
        let (a0, a1) = self.latch;
        match sel {
            0 => a0 >= 0,
            1 => a0 >= a1,
            2 => a0 <= a1,
            3 => a0 > a1,
            4 => a0 == a1,
            5 => a0 <= 0,
            6 => a0 == 0,
            _ => a0 > 0,
        }
    }

    /// A fast-path op's source (never `ser_port`).
    #[inline(always)]
    fn acc_src(&self, m: u8) -> i128 {
        match m {
            mux::ZERO => 0,
            mux::ACCUM0 => self.acc[0],
            mux::ACCUM1 => self.acc[1],
            mux::ACCUM2 => self.acc[2],
            m => self.src(m, &mut 0),
        }
    }

    /// Run one sample: every program word once, then advance the circular data base.
    pub fn step(&mut self) {
        self.refresh_cmem();
        let mut ser = 0usize;
        for i in 0..self.ops.len() {
            let w = self.ops[i];
            match w.kind {
                Kind::Mac => {
                    let c = self.cmem[w.caddr as usize] as i128;
                    let d = self.data[(w.daddr as usize + self.base) & MASK] as i128;
                    let s = self.acc_src(w.mux);
                    let v = if w.sub { s - c * d } else { s + c * d };
                    self.acc[(w.dest - reg_dest::ACCUM0) as usize] = v;
                }
                Kind::MacConst => {
                    let c = self.cmem[w.caddr as usize] as i128;
                    let s = self.acc_src(w.mux);
                    let p = c * w.daddr as i128;
                    self.acc[(w.dest - reg_dest::ACCUM0) as usize] = if w.sub { s - p } else { s + p };
                }
                Kind::Store => {
                    let word = sat((self.acc_src(w.mux) >> 23) as i64);
                    self.data[(w.daddr as usize + self.base) & MASK] = word;
                }
                Kind::General => self.general(w, &mut ser),
            }
            if w.ucr {
                self.latch = (self.acc[0], self.acc[1]);
            }
        }
        self.base = (self.base + 1) & MASK;
    }

    /// Any op off the fast paths (conditions, offsets, special sources/destinations).
    fn general(&mut self, w: Op, ser: &mut usize) {
        let hit = (w.skip || w.swap) && self.cond(w.cond);
        let skip = w.skip && hit;
        let daddr = if w.xoff { w.daddr + self.xreg } else { w.daddr };
        let coeff =
            || if w.yoff { self.coeff(w.caddr as i64 + self.yreg) } else { self.cmem[w.caddr as usize] };
        match w.dest {
            reg_dest::ACCUM0 | reg_dest::ACCUM1 | reg_dest::ACCUM2 | reg_dest::DBREG => {
                let prod = coeff() as i128 * self.data(daddr) as i128;
                let s = self.src(w.mux, ser);
                let v = if w.sub { s - prod } else { s + prod };
                if !skip {
                    match w.dest {
                        reg_dest::ACCUM0 => self.acc[0] = v,
                        reg_dest::ACCUM1 => self.acc[1] = v,
                        reg_dest::ACCUM2 => self.acc[2] = v,
                        _ => self.dbreg = v,
                    }
                }
            }
            reg_dest::DATA | reg_dest::OUT => {
                let m = if w.swap && hit && w.mux == mux::ACCUM0 { mux::ACCUM1 } else { w.mux };
                let word = sat((self.src(m, ser) >> 23) as i64);
                if !skip {
                    if w.dest == reg_dest::DATA {
                        if daddr < RAM_CONST_START as i64 {
                            let ix = self.data_index(daddr);
                            self.data[ix] = word;
                        }
                    } else {
                        let a = w.daddr as usize;
                        if (DIGOUT_START as usize..DIGOUT_START as usize + 12).contains(&a) {
                            self.digout[a - DIGOUT_START as usize] = word;
                        } else if (RAM_CONST_START as usize..RAM_CONST_START as usize + 21).contains(&a) {
                            self.regout[a - RAM_CONST_START as usize] = word;
                        }
                    }
                }
            }
            reg_dest::XREG => {
                if !skip {
                    self.xreg = coeff();
                }
            }
            _ => {
                // YREG
                if !skip {
                    self.yreg = self.data(daddr);
                    self.cmem[2047] = self.yreg;
                }
            }
        }
    }

    /// Run `samples` samples feeding `input(n)` (per-channel words) and collect `digout` after each.
    pub fn run(&mut self, samples: usize, mut input: impl FnMut(usize) -> Vec<i64>) -> Vec<[i64; 12]> {
        (0..samples)
            .map(|n| {
                self.inputs = input(n);
                self.step();
                self.digout
            })
            .collect()
    }

    /// The word at data address `a` as the last sample left it (a readback tap: what the program
    /// stored at `a` during its most recent run). The circular base has advanced since, so this is
    /// one word behind what the next sample will see at `a`.
    pub fn read_data(&self, a: u16) -> i64 {
        let a = a as i64;
        if (0..DATA_WORDS as i64).contains(&a) {
            return self.data[(a as usize + self.base + DATA_WORDS - 1) & MASK];
        }
        self.data(a)
    }
}

/// 5.23 word for a real value.
pub fn word(x: f64) -> i64 {
    sat((x * 8_388_608.0).round() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compile::compile_ic;
    use crate::schematic::{Boundary, Ic, PinRef};

    /// In ch0 → `class(params)` → DAC0.
    fn chain(class: &str, params: Vec<f64>) -> CompiledProgram {
        let mut ic = Ic::new();
        let i = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
        let c = ic.add(class, params);
        let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
        ic.connect(PinRef { cell: i, pin: 1 }, PinRef { cell: c, pin: 1 });
        let out = crate::support::schematic_pin(class, 1, false, 0);
        ic.connect(PinRef { cell: c, pin: out }, PinRef { cell: o, pin: 1 });
        compile_ic(&ic).expect("compiles")
    }

    #[test]
    fn wire_passes_and_gain_scales() {
        let mut ic = Ic::new();
        let i = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
        let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
        ic.connect(PinRef { cell: i, pin: 1 }, PinRef { cell: o, pin: 1 });
        let p = compile_ic(&ic).unwrap();
        let mut s = Sim::new(&p);
        let out = s.run(4, |n| vec![word(0.1 * n as f64), 0]);
        assert_eq!(out[3][8], word(0.3));

        let p = chain("MultAlg", vec![]);
        assert!(!p.program.is_empty());
    }

    /// Reloading resets the core and NOPs are not executed.
    #[test]
    fn load_resets_and_skips_nops() {
        let p = chain("EQ1940Single", vec![0.5, 0.0, 0.0, 0.0, 0.0]);
        let mut s = Sim::new(&p);
        assert!(s.instructions() < p.program.len(), "NOPs dropped");
        s.run(10, |_| vec![word(0.5), 0]);
        assert_ne!(s.digout[8], 0);
        s.load(&p);
        assert_eq!(s.digout[8], 0);
        assert_eq!(s.program_words(), &p.program[..]);
        let mut fresh = Sim::new(&p);
        assert_eq!(s.run(5, |_| vec![word(0.25), 0]), fresh.run(5, |_| vec![word(0.25), 0]));
    }

    /// A readback tap reads what the last sample stored at the tapped address.
    #[test]
    fn readback_reads_the_last_stored_word() {
        let mut ic = Ic::new();
        let i = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
        let r = ic.add("ReadBackAlg", vec![]);
        ic.connect(
            PinRef { cell: i, pin: 1 },
            PinRef { cell: r, pin: crate::support::schematic_pin("ReadBackAlg", 1, true, 0) },
        );
        let p = compile_ic(&ic).unwrap();
        let tap = p.readback_points().first().expect("a readback point").addr;
        let mut s = Sim::new(&p);
        for k in 1..5 {
            s.run(1, |_| vec![word(0.1 * k as f64), 0]);
            assert_eq!(s.read_data(tap), word(0.1 * k as f64), "sample {k}");
        }
    }

    /// Steady-state gain (dB) of the DAC0 output for a sine at `f` on input channel 0.
    fn sine_gain_db(p: &CompiledProgram, f: f64) -> f64 {
        let mut s = Sim::new(p);
        let w = std::f64::consts::TAU * f / crate::filter::FS_DEFAULT;
        let n = 9600;
        let out = s.run(n, |k| vec![word(0.25 * (w * k as f64).sin()), 0]);
        let peak = out[n / 2..].iter().map(|o| o[8].abs()).max().unwrap() as f64 / 8_388_608.0;
        20.0 * (peak / 0.25).log10()
    }

    /// The catalog's double-precision biquad (EQ1940Single: `accum0_shiftright23` / `shiftleft23`).
    #[test]
    fn double_precision_biquad_matches_its_response() {
        use crate::filter::{Biquad, FS_DEFAULT};
        let b = Biquad::peaking(200.0, -9.0, 2.0, FS_DEFAULT);
        let a = b.to_adau(); // [b0, b1, A1, b2, A2] → EQ1940Single's 0B1, 1B1, 2B1, 1A1, 2A1
        let p = chain("EQ1940Single", vec![a[0], a[1], a[3], a[2], a[4]]);
        for f in [50.0, 200.0, 2000.0] {
            let got = sine_gain_db(&p, f);
            let want = crate::filter::response_db(&[b], f, FS_DEFAULT);
            assert!((got - want).abs() < 0.1, "{f} Hz: sim {got:.2} dB, design {want:.2} dB");
        }
    }

    #[test]
    fn biquad_matches_its_frequency_response() {
        use crate::filter::{Biquad, FS_DEFAULT};
        let b = Biquad::peaking(1000.0, 6.0, 1.0, FS_DEFAULT);
        let mut ic = Ic::new();
        let i = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
        let e = ic.add_multiband_eq(crate::support::MULTIBAND_EQ_CLASS, vec![b]);
        let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
        ic.connect(PinRef { cell: i, pin: 1 }, PinRef { cell: e, pin: 1 });
        ic.connect(PinRef { cell: e, pin: 2 }, PinRef { cell: o, pin: 1 });
        let p = compile_ic(&ic).unwrap();
        for f in [100.0, 1000.0, 5000.0] {
            let mut s = Sim::new(&p);
            let w = std::f64::consts::TAU * f / FS_DEFAULT;
            let n = 9600;
            let out = s.run(n, |k| vec![word(0.25 * (w * k as f64).sin()), 0]);
            let peak = out[n / 2..].iter().map(|o| o[8].abs()).max().unwrap() as f64 / 8_388_608.0;
            let got = 20.0 * (peak / 0.25).log10();
            let want = crate::filter::response_db(&[b], f, FS_DEFAULT);
            assert!((got - want).abs() < 0.1, "{f} Hz: sim {got:.2} dB, design {want:.2} dB");
        }
    }
}
