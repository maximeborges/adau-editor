//! Authoritative ADAU1701 40-bit program-word field map, matching SigmaStudio's
//! `Sigma100Compiler.decodedbits()` (see docs/internals/SCHEDULER.md): the named fields the
//! assembler (`asm.rs`) encodes and decodes.
//!
//! Layout, MSB (bit 39) → LSB (bit 0):
//! ```text
//! [Data_Address:13][Coeff_Address:11][Reg_Destination:3][Mux_Control:4]
//! [Data_Addr_Offset_En:1][Coeff_Addr_Offset_En:1][Subtract:1]
//! [SkipOnCond:1][SwapOnCond:1][UpdateCond:1][Condition_Select:3]
//! ```

/// Reg_Destination (AccumDestination) values.
pub mod reg_dest {
    pub const OUT: u8 = 0; // digital/analog output store
    pub const ACCUM0: u8 = 1;
    pub const ACCUM1: u8 = 2;
    pub const ACCUM2: u8 = 3;
    pub const DBREG: u8 = 4;
    pub const XREG: u8 = 5; // indexes data-RAM
    pub const YREG: u8 = 6; // indexes coeff-ROM
    pub const DATA: u8 = 7; // store -> data-RAM
}

/// Mux_Control (SourceReg ∪ {"0","db"}) values.
pub mod mux {
    pub const ZERO: u8 = 0; // "0" — start a fresh accumulate
    pub const ACCUM0: u8 = 1;
    pub const ACCUM1: u8 = 2;
    pub const ACCUM2: u8 = 3;
    pub const SER_PORT: u8 = 4; // serial/input port
    pub const ACC0_AND_XREG: u8 = 5;
    pub const ACC0_OR_XREG: u8 = 6;
    pub const ACC0_XOR_XREG: u8 = 7;
    pub const ACCUM0_ABS: u8 = 8;
    pub const ACC0_SHL23: u8 = 9;
    pub const ACC0_SHR23: u8 = 10;
    pub const DB: u8 = 11;
}

/// Named-field decode of a 40-bit program word.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Word {
    pub data_addr: u16,   // [39:27] 13 bits
    pub coeff_addr: u16,  // [26:16] 11 bits (named coeff N is stored as 512+N)
    pub reg_dest: u8,     // [15:13] 3 bits
    pub mux: u8,          // [12:9]  4 bits
    pub data_off_en: u8,  // [8]
    pub coeff_off_en: u8, // [7]
    pub subtract: u8,     // [6]
    pub skip_on_cond: u8, // [5]
    pub swap_on_cond: u8, // [4]
    pub update_cond: u8,  // [3]
    pub cond_sel: u8,     // [2:0] 3 bits (default 1 on every real instruction)
}

impl Word {
    pub fn decode(w: u64) -> Word {
        let f = |hi: u32, lo: u32| (w >> lo) & ((1u64 << (hi - lo + 1)) - 1);
        Word {
            data_addr: f(39, 27) as u16,
            coeff_addr: f(26, 16) as u16,
            reg_dest: f(15, 13) as u8,
            mux: f(12, 9) as u8,
            data_off_en: f(8, 8) as u8,
            coeff_off_en: f(7, 7) as u8,
            subtract: f(6, 6) as u8,
            skip_on_cond: f(5, 5) as u8,
            swap_on_cond: f(4, 4) as u8,
            update_cond: f(3, 3) as u8,
            cond_sel: f(2, 0) as u8,
        }
    }

    pub fn encode(&self) -> u64 {
        ((self.data_addr as u64 & 0x1FFF) << 27)
            | ((self.coeff_addr as u64 & 0x7FF) << 16)
            | ((self.reg_dest as u64 & 0x7) << 13)
            | ((self.mux as u64 & 0xF) << 9)
            | ((self.data_off_en as u64 & 1) << 8)
            | ((self.coeff_off_en as u64 & 1) << 7)
            | ((self.subtract as u64 & 1) << 6)
            | ((self.skip_on_cond as u64 & 1) << 5)
            | ((self.swap_on_cond as u64 & 1) << 4)
            | ((self.update_cond as u64 & 1) << 3)
            | (self.cond_sel as u64 & 0x7)
    }

    /// A named coeff MAC references coeff_addr in [512, 1024); return the spi_map param index.
    pub fn coeff_param_index(&self) -> Option<u16> {
        if self.reg_dest == reg_dest::ACCUM0 && (512..1024).contains(&self.coeff_addr) {
            Some(self.coeff_addr - 512)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn biq() -> Vec<u64> {
        crate::re_testdata::program_words("biq.dat")
    }

    #[test]
    fn encode_decode_roundtrip() {
        for w in [0x000000E801u64, 0x0032002201, 0x006000F201, 0xFF70000201, 0x0049082001] {
            assert_eq!(Word::decode(w).encode(), w);
        }
    }

    #[test]
    #[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
    fn every_instruction_has_cond_sel_1() {
        for w in biq().into_iter().filter(|&w| w != 0 && w != 1) {
            assert_eq!(Word::decode(w).cond_sel, 1);
        }
    }

    #[test]
    #[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
    fn biquad_macs_reference_coeff_512_to_516() {
        // The 5 named biquad coeffs (spi_map 0..4) => coeff_addr 512..516.
        let idxs: Vec<u16> = biq().into_iter().filter_map(|w| Word::decode(w).coeff_param_index()).collect();
        for want in 0..=4u16 {
            assert!(idxs.contains(&want), "missing biquad coeff {want}");
        }
    }
}
