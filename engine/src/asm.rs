//! ADAU1701 assembler — turns cell IR (the `get_Code()` / `as_code.enc` intermediate assembly)
//! into 40-bit program words. Faithful reimplementation of Sigma100Compiler's instruction
//! encoder + linear address allocators (see docs/internals/SCHEDULER.md; the compiler does NO scheduling —
//! it is a deterministic assembler + bump-allocator).
//!
//! Scope: the instruction encoder + coeff/data allocators are implemented and validated
//! byte-exact against real `samples/biq` words. The full upstream IR-concatenation order for
//! arbitrary multi-cell topologies is out of scope here (it lives in ADICtrls, not the compiler).

use crate::word::{mux, reg_dest, Word};
use std::collections::HashMap;

/// Symbol table: coeff-ROM names→address and data-RAM names→address, plus the fixed
/// hardware constants the templates reference (`coeff[2_POW_P0]`, `data[one]`, …).
#[derive(Default, Clone)]
pub struct SymTab {
    pub coeff: HashMap<String, u16>,
    pub data: HashMap<String, u16>,
}

impl SymTab {
    /// Preloaded with the SIGMA100 fixed RAM/ROM constants, mirroring Sigma100Compiler's
    /// `Rom_Constants_S100`/`Ram_Constants_S100` exactly — including which names exist in both
    /// lower and upper case (sin/2_pow/one/zero/2m23) and which only in one spelling.
    pub fn with_constants() -> SymTab {
        let mut s = SymTab::default();
        let mut rom = |name: String, a: u16| {
            s.coeff.insert(name.to_uppercase(), a);
            s.coeff.insert(name, a);
        };
        for i in 0..=259u16 {
            rom(format!("sin_{i}"), i);
        }
        // 2_pow_p4..p0 = 260..264, 2_pow_m1..m23 = 265..287
        for p in 0..=4u16 {
            rom(format!("2_pow_p{p}"), 264 - p);
        }
        for m in 1..=23u16 {
            rom(format!("2_pow_m{m}"), 264 + m);
        }
        for i in 0..=7u16 {
            s.coeff.insert(format!("INTFACE_{i}"), 1536 + i);
        }
        for i in 0..=11u16 {
            s.coeff.insert(format!("GPIO_{i}"), 1544 + i);
        }
        s.coeff.insert("GPIO_ALL".into(), 1556);
        s.coeff.insert("yreg".into(), 2047);
        for i in 0..=3u16 {
            s.coeff.insert(format!("AUX_ADC_{i}"), 1557 + i);
        }
        for (n, a) in [
            ("one", 8190u16),
            ("ONE", 8190),
            ("zero", 8189),
            ("ZERO", 8189),
            ("xreg", 8188),
            ("2m23", 8191),
            ("2M23", 8191),
            ("ext_mem", 8187),
        ] {
            s.data.insert(n.into(), a);
        }
        s
    }
}

/// SIGMA100 fixed addresses.
pub const PROGRAM_SIZE: usize = 1024;
/// Most instructions SigmaStudio will assemble (`program_size - 8`).
pub const MAX_INSTRUCTIONS: usize = PROGRAM_SIZE - 8;
/// Data RAM words; allocating a symbol at or above this is an error ("RAM Address exceeds: 2048").
pub const DATA_RAM_SIZE: u16 = 2048;
/// Parameter RAM words (named coeffs 0..1024, stored as `COEFF_BASE` + N).
pub const PARAM_RAM_SIZE: u16 = 1024;
/// Start of the fixed high data-address window (regout 8144…, digout 8165…, RAM constants 8187…).
pub const RAM_CONST_START: u16 = 8144;
pub const COEFF_BASE: u16 = 512; // named coeff N stored internally as 512+N
pub const DIGOUT_START: u16 = 8165;
const REGOUT: &[(&str, u16)] = &[
    ("INTFACE_0", 8144),
    ("INTFACE_1", 8145),
    ("INTFACE_2", 8146),
    ("INTFACE_3", 8147),
    ("INTFACE_4", 8148),
    ("INTFACE_5", 8149),
    ("INTFACE_6", 8150),
    ("INTFACE_7", 8151),
    ("GPIO_0", 8152),
    ("GPIO_1", 8153),
    ("GPIO_2", 8154),
    ("GPIO_3", 8155),
    ("GPIO_4", 8156),
    ("GPIO_5", 8157),
    ("GPIO_6", 8158),
    ("GPIO_7", 8159),
    ("GPIO_8", 8160),
    ("GPIO_9", 8161),
    ("GPIO_10", 8162),
    ("GPIO_11", 8163),
    ("GPIO_ALL", 8164),
];

fn mux_of(tok: &str) -> Option<u8> {
    Some(match tok {
        "0" => mux::ZERO,
        "accum0" => mux::ACCUM0,
        "accum1" => mux::ACCUM1,
        "accum2" => mux::ACCUM2,
        "ser_port" => mux::SER_PORT,
        "accum0_and_xreg" => mux::ACC0_AND_XREG,
        "accum0_or_xreg" => mux::ACC0_OR_XREG,
        "accum0_xor_xreg" => mux::ACC0_XOR_XREG,
        "accum0_abs" => mux::ACCUM0_ABS,
        "accum0_shiftleft23" => mux::ACC0_SHL23,
        "accum0_shiftright23" => mux::ACC0_SHR23,
        "db" => mux::DB,
        _ => return None,
    })
}
fn accum_dest(tok: &str) -> Option<u8> {
    Some(match tok {
        "accum0" => 1,
        "accum1" => 2,
        "accum2" => 3,
        "dbreg" => 4,
        _ => return None,
    })
}
fn condition_select(tok: &str) -> Option<u8> {
    Some(match tok {
        "acc0_gte_0" => 0,
        "acc0_gte_acc1" => 1,
        "acc0_lte_acc1" => 2,
        "acc0_gt_acc1" => 3,
        "acc0_eq_acc1" => 4,
        "acc0_lte_0" => 5,
        "acc0_eq_0" => 6,
        "acc0_gt_0" => 7,
        _ => return None,
    })
}

/// Content between `[` and `]` of a `coeff[...]`/`data[...]` operand.
fn bracket(operand: &str) -> Option<&str> {
    let l = operand.find('[')?;
    let r = operand.rfind(']')?;
    if r > l {
        Some(operand[l + 1..r].trim())
    } else {
        None
    }
}

impl SymTab {
    /// Resolve a coeff operand → (address, uses_yreg_offset). Handles `coeff[NAME]`,
    /// `coeff[123]`, `coeff[yreg]`, `coeff[NAME + yreg]` / `coeff[yreg + NAME]`.
    fn resolve_coeff(&self, inner: &str) -> Result<(u16, bool), String> {
        // ArchecturalViolations: "Can not read xreg out of coeff ROM".
        if inner.split('+').any(|p| p.trim() == "xreg") {
            return Err(format!("`coeff[{inner}]`: coefficient addresses are offset by yreg, not xreg"));
        }
        // `coeff[yreg]` alone is the yreg-indirect address (2047), NOT a `base + yreg` offset;
        // only `coeff[NAME + yreg]` sets the offset bit (mirror of `data[xreg]` handling).
        let yreg = inner.contains("yreg") && inner != "yreg";
        let base: String = inner.split('+').map(|p| p.trim()).filter(|p| *p != "yreg").collect();
        let addr = if base.is_empty() {
            2047 // plain coeff[yreg]
        } else if let Ok(n) = base.parse::<u16>() {
            n
        } else {
            *self.coeff.get(&base).ok_or_else(|| format!("unknown coeff `{base}`"))?
        };
        Ok((addr, yreg))
    }
    /// Resolve a data operand → (address, uses_xreg_offset).
    fn resolve_data(&self, inner: &str) -> Result<(u16, bool), String> {
        // ArchecturalViolations: "Can not read yreg out of data RAM".
        if inner.split('+').any(|p| p.trim() == "yreg") {
            return Err(format!("`data[{inner}]`: data addresses are offset by xreg, not yreg"));
        }
        let xreg = inner.contains("xreg") && inner != "xreg"; // `data[xreg]` is the xreg RAM const, not an offset
        let base: String = inner.split('+').map(|p| p.trim()).filter(|p| *p != "xreg").collect();
        let addr = if base.is_empty() {
            8188 // data[xreg] constant
        } else if let Ok(n) = base.parse::<u16>() {
            n
        } else {
            *self.data.get(&base).ok_or_else(|| format!("unknown data `{base}`"))?
        };
        Ok((addr, xreg))
    }
}

/// Encode one IR instruction line → a 40-bit program word. Returns Ok(word) or an error
/// describing what couldn't be resolved. `nop`/blank → the NOP word (cond_sel=1).
pub fn encode_line(raw: &str, sym: &SymTab) -> Result<u64, String> {
    // strip a trailing comment, `;`, and surrounding whitespace
    let line = raw.split("/*").next().unwrap_or(raw).trim().trim_end_matches(';').trim();
    if line.is_empty() || line == "nop" {
        return Ok(Word { cond_sel: 1, ..Word::decode(0) }.encode());
    }
    let mut w = Word::decode(0);
    w.cond_sel = 1; // default on every real instruction

    let (lhs, rhs) = line.split_once('=').ok_or_else(|| format!("no `=` in `{line}`"))?;
    let lhs = lhs.trim();
    let rhs = rhs.trim();

    // ---- store / register-write / output forms (LHS decides) ----
    if lhs.starts_with("data[") {
        w.reg_dest = reg_dest::DATA;
        let (addr, xoff) = sym.resolve_data(bracket(lhs).ok_or("bad data[] lhs")?)?;
        w.data_addr = addr;
        w.coeff_off_en = xoff as u8;
        store_rhs(&mut w, rhs, sym)?;
        return Ok(w.encode());
    }
    if lhs.starts_with("digout[") {
        w.reg_dest = reg_dest::OUT;
        let n: u16 = bracket(lhs).ok_or("bad digout[]")?.parse().map_err(|_| "digout idx")?;
        // ADAU1701 outputs: DIG0–7 → 0..=7, DAC0–3 → 8..=11.
        if n > 11 {
            return Err(format!("output channel digout[{n}] does not exist (valid: 0..=11)"));
        }
        w.data_addr = DIGOUT_START + n;
        store_rhs(&mut w, rhs, sym)?;
        return Ok(w.encode());
    }
    if lhs.starts_with("regout[") {
        w.reg_dest = reg_dest::OUT;
        let name = bracket(lhs).ok_or("bad regout[]")?;
        w.data_addr = REGOUT
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, a)| *a)
            .ok_or_else(|| format!("unknown regout `{name}`"))?;
        store_rhs(&mut w, rhs, sym)?;
        return Ok(w.encode());
    }
    if lhs == "xreg" {
        // xreg = coeff[...] -> loads from coeff-ROM (Register_Write: reg_dest=5, romadr)
        w.reg_dest = reg_dest::XREG;
        // RegisterViolations: xreg loads only from coefficient memory, yreg only from data RAM.
        if !rhs.starts_with("coeff[") {
            return Err(format!("`xreg = {rhs}`: xreg can only be loaded from coefficient memory"));
        }
        let (addr, off) = sym.resolve_coeff(bracket(rhs).ok_or("xreg needs coeff[]")?)?;
        w.coeff_addr = addr;
        w.data_off_en = off as u8;
        return Ok(w.encode());
    }
    if lhs == "yreg" {
        // yreg = data[...] -> loads from data-RAM (Register_Write: reg_dest=6, ramadr)
        w.reg_dest = reg_dest::YREG;
        if !rhs.starts_with("data[") {
            return Err(format!("`yreg = {rhs}`: yreg can only be loaded from data RAM"));
        }
        let (addr, off) = sym.resolve_data(bracket(rhs).ok_or("yreg needs data[]")?)?;
        w.data_addr = addr;
        w.coeff_off_en = off as u8;
        return Ok(w.encode());
    }

    if lhs.starts_with("coeff[") {
        // Sigma100Compiler has no coeff-RAM store form (only data/digout/regout/xreg/yreg and MAC
        // accumulators); SigmaStudio rejects such cells for the ADAU1701 too.
        return Err(format!("`{lhs} = …` writes coefficient RAM, which the ADAU1701 (Sigma100) cannot do"));
    }

    // ---- MAC: dest = MUXSRC (+|-) coeff[C]*data[D] [, opts...] ----
    w.reg_dest = accum_dest(lhs).ok_or_else(|| format!("unknown MAC dest `{lhs}`"))?;
    // split off options after the first comma
    let (expr, opts) = rhs.split_once(',').map(|(a, b)| (a.trim(), Some(b))).unwrap_or((rhs, None));
    // MUXSRC is the leading token before the +/- that precedes coeff
    // find the operator separating mux source from the coeff*data product
    let star = expr.find('*').ok_or_else(|| format!("MAC missing `*`: `{expr}`"))?;
    let left = &expr[..star]; // e.g. "accum0 + coeff[C]"  or "0 + coeff[C]"
    let data_part = &expr[star + 1..]; // "data[D]"
                                       // left = MUXSRC (+|-) coeff[C]; find the sign that splits them (the one before `coeff`)
    let cpos = left.find("coeff").ok_or_else(|| format!("MAC missing coeff: `{left}`"))?;
    let pre = left[..cpos].trim(); // "accum0 +" | "0 +" | "accum0 -" | "accum0_shiftright23 +"
    let coeff_op = &left[cpos..]; // "coeff[C]"
    let (muxtok, sign) = if let Some(m) = pre.strip_suffix('-') {
        (m.trim(), 1u8)
    } else if let Some(m) = pre.strip_suffix('+') {
        (m.trim(), 0u8)
    } else {
        return Err(format!("MAC missing +/- before coeff: `{pre}`"));
    };
    w.mux = mux_of(muxtok).ok_or_else(|| format!("unknown mux src `{muxtok}`"))?;
    w.subtract = sign;
    let (caddr, yoff) = sym.resolve_coeff(bracket(coeff_op).ok_or("bad coeff[]")?)?;
    w.coeff_addr = caddr;
    w.data_off_en = yoff as u8;
    let (daddr, xoff) = sym.resolve_data(bracket(data_part).ok_or("bad data[]")?)?;
    w.data_addr = daddr;
    w.coeff_off_en = xoff as u8;
    if let Some(opts) = opts {
        apply_opts(&mut w, opts);
    }
    Ok(w.encode())
}

/// store RHS: `MUXSRC [, skip|swap] [, cond]`
fn store_rhs(w: &mut Word, rhs: &str, _sym: &SymTab) -> Result<(), String> {
    let mut parts = rhs.split(',').map(|s| s.trim());
    let src = parts.next().ok_or("empty store rhs")?;
    w.mux = mux_of(src).ok_or_else(|| format!("unknown store src `{src}`"))?;
    for opt in parts {
        match opt {
            "skip" => w.skip_on_cond = 1,
            "swap" => w.swap_on_cond = 1,
            c if condition_select(c).is_some() => w.cond_sel = condition_select(c).unwrap(),
            "" => {}
            _ => {}
        }
    }
    Ok(())
}

/// MAC option tokens after the comma: `ucr`, `skip`, `swap`, `update_slew`, or a condition name.
fn apply_opts(w: &mut Word, opts: &str) {
    for opt in opts.split(',').map(|s| s.trim()) {
        match opt {
            "ucr" => w.update_cond = 1,
            "skip" => w.skip_on_cond = 1,
            "swap" => w.swap_on_cond = 1,
            "update_slew" => w.coeff_addr += 64,
            c if condition_select(c).is_some() => w.cond_sel = condition_select(c).unwrap(),
            _ => {}
        }
    }
}

fn mux_name(m: u8) -> &'static str {
    match m {
        mux::ZERO => "0",
        mux::ACCUM0 => "accum0",
        mux::ACCUM1 => "accum1",
        mux::ACCUM2 => "accum2",
        mux::SER_PORT => "ser_port",
        mux::ACC0_AND_XREG => "accum0_and_xreg",
        mux::ACC0_OR_XREG => "accum0_or_xreg",
        mux::ACC0_XOR_XREG => "accum0_xor_xreg",
        mux::ACCUM0_ABS => "accum0_abs",
        mux::ACC0_SHL23 => "accum0_shiftleft23",
        mux::ACC0_SHR23 => "accum0_shiftright23",
        mux::DB => "db",
        _ => "?",
    }
}
fn cond_name(c: u8) -> &'static str {
    [
        "acc0_gte_0",
        "acc0_gte_acc1",
        "acc0_lte_acc1",
        "acc0_gt_acc1",
        "acc0_eq_acc1",
        "acc0_lte_0",
        "acc0_eq_0",
        "acc0_gt_0",
    ][(c & 7) as usize]
}

/// Disassemble a 40-bit word back to a canonical IR line (numeric operands) that `encode_line`
/// re-encodes to the identical bits. Useful for reading programs + as a round-trip oracle.
pub fn disassemble_word(w: u64) -> String {
    let d = Word::decode(w);
    if w == 1 || (d.cond_sel == 1 && (w & !0b111u64) == 0) {
        return "nop".into();
    }
    // operand renderers honoring the offset bits
    let coeff =
        |a: u16, yoff: u8| if yoff == 1 { format!("coeff[{a} + yreg]") } else { format!("coeff[{a}]") };
    let data = |a: u16, xoff: u8| if xoff == 1 { format!("data[{a} + xreg]") } else { format!("data[{a}]") };
    let cond_suffix = |s: &mut String, w: &Word| {
        if w.skip_on_cond == 1 {
            s.push_str(", skip");
        }
        if w.swap_on_cond == 1 {
            s.push_str(", swap");
        }
        if w.update_cond == 1 {
            s.push_str(", ucr");
        }
        if w.cond_sel != 1 {
            s.push_str(", ");
            s.push_str(cond_name(w.cond_sel));
        }
    };
    match d.reg_dest {
        reg_dest::DATA => {
            let mut s = format!("{} = {}", data(d.data_addr, d.coeff_off_en), mux_name(d.mux));
            cond_suffix(&mut s, &d);
            s
        }
        reg_dest::OUT => {
            if d.data_addr >= DIGOUT_START {
                format!("digout[{}] = {}", d.data_addr - DIGOUT_START, mux_name(d.mux))
            } else if let Some((n, _)) = REGOUT.iter().find(|(_, a)| *a == d.data_addr) {
                format!("regout[{n}] = {}", mux_name(d.mux))
            } else {
                format!("out[{}] = {}", d.data_addr, mux_name(d.mux))
            }
        }
        reg_dest::XREG => format!("xreg = {}", coeff(d.coeff_addr, d.data_off_en)),
        reg_dest::YREG => format!("yreg = {}", data(d.data_addr, d.coeff_off_en)),
        rd @ (1..=4) => {
            let dest = ["", "accum0", "accum1", "accum2", "dbreg"][rd as usize];
            let sign = if d.subtract == 1 { "-" } else { "+" };
            let mut s = format!(
                "{dest} = {} {sign} {}*{}",
                mux_name(d.mux),
                coeff(d.coeff_addr, d.data_off_en),
                data(d.data_addr, d.coeff_off_en)
            );
            cond_suffix(&mut s, &d);
            s
        }
        _ => format!("; unknown reg_dest {} word={w:010X}", d.reg_dest),
    }
}

/// A coeff-ROM declaration line, in netlist order.
pub enum CoeffDecl {
    Named(String),
    IncrementAuto(u16),
}

/// Allocate coeff-ROM addresses (docs/internals/SCHEDULER.md, CoeffROM_list): named coeffs get 512+num
/// contiguously in declaration order; `#increment_autocoeff N` reserves N scratch slots.
/// Returns (name→internal_address(512+n)); spi_map value = address-512.
pub fn alloc_coeffs(decls: &[CoeffDecl]) -> HashMap<String, u16> {
    let mut map = HashMap::new();
    let mut num = 0u16;
    for d in decls {
        match d {
            CoeffDecl::Named(name) => {
                map.insert(name.clone(), COEFF_BASE + num);
                num += 1;
            }
            CoeffDecl::IncrementAuto(n) => {
                num += n;
            }
        }
    }
    map
}

/// A data-RAM declaration, in order. Modulo (normal) vs non-modulo counter (docs/internals/SCHEDULER.md).
pub enum DataDecl {
    Modulo(String),
    NonModulo(String),
    AutoSet(u16),
}

/// Allocate data-RAM addresses with the two independent bump counters.
pub fn alloc_data(decls: &[DataDecl]) -> (HashMap<String, u16>, u16, u16) {
    let mut map = HashMap::new();
    let (mut m, mut nm) = (0u16, 0u16);
    for d in decls {
        match d {
            DataDecl::Modulo(n) => {
                map.insert(n.clone(), m);
                m += 1;
            }
            DataDecl::NonModulo(n) => {
                map.insert(n.clone(), nm);
                nm += 1;
            }
            DataDecl::AutoSet(k) => {
                m += k;
            }
        }
    }
    (map, m, nm)
}

/// Assemble a list of resolved IR instruction lines into a full 1024-word program,
/// NOP-padded to length. `sym` must already contain all coeff/data addresses.
pub fn assemble(process: &[&str], sym: &SymTab) -> Result<Vec<u64>, String> {
    // Sigma100Compiler only assembles up to program_size - 8 instructions ("Run out of MIPS").
    if process.len() > MAX_INSTRUCTIONS {
        return Err(format!(
            "the program needs {} instructions; the ADAU1701 runs at most {} per sample",
            process.len(),
            MAX_INSTRUCTIONS
        ));
    }
    let mut prog = Vec::with_capacity(PROGRAM_SIZE);
    for (i, line) in process.iter().enumerate() {
        prog.push(encode_line(line, sym).map_err(|e| format!("line {i} (`{line}`): {e}"))?);
    }
    let nop = Word { cond_sel: 1, ..Word::decode(0) }.encode();
    while prog.len() < PROGRAM_SIZE {
        prog.push(nop);
    }
    Ok(prog)
}

#[cfg(test)]
mod tests {
    use super::*;

    // biq's biquad (EQ1940Single, double precision) maps line-for-line onto real words.
    // Symbol table taken from decoding samples/biq: coeffs 0B1..2A1 = 512..516, and the
    // data-RAM cells the biquad MACs reference.
    fn biq_syms() -> SymTab {
        let mut s = SymTab::with_constants();
        for (n, a) in [("0B1", 512u16), ("1B1", 513), ("2B1", 514), ("1A1", 515), ("2A1", 516)] {
            s.coeff.insert(n.into(), a);
        }
        s
    }

    #[test]
    fn encodes_real_biq_words() {
        let s = biq_syms();
        // (IR line, expected 40-bit word) — pairs verified via word.rs decode of samples/biq.
        let cases: &[(&str, u64)] = &[
            ("accum0 = 0 + coeff[1A1]*data[11]", 0x005A032001),
            ("accum0 = accum0 + coeff[2A1]*data[10]", 0x0052042201),
            ("accum0 = accum0_shiftright23 + coeff[1A1]*data[8]", 0x0042033401),
            ("accum0 = accum0 + coeff[2A1]*data[7]", 0x003A042201),
            ("accum0 = accum0 + coeff[0B1]*data[6]", 0x0032002201),
            ("accum0 = accum0 + coeff[1B1]*data[5]", 0x002A012201),
            ("accum0 = accum0 + coeff[2B1]*data[4]", 0x0022022201),
            ("data[9] = accum0", 0x004800E201),
            ("data[12] = accum0_shiftleft23", 0x006000F201),
            ("accum0 = 0 + coeff[2_POW_P0]*data[9]", 0x0049082001),
            ("nop", 0x0000000001),
            ("digout[9] = accum0", 0xFF70000201),
        ];
        for (line, want) in cases {
            let got = encode_line(line, &s).unwrap_or_else(|e| panic!("`{line}`: {e}"));
            assert_eq!(got, *want, "\n line: {line}\n  got: {got:010X}\n want: {want:010X}");
        }
    }

    #[test]
    fn coeff_allocator_matches_biq_spi_map() {
        // biq declares the 5 biquad coeffs in order -> spi_map addresses 0..4.
        let decls: Vec<CoeffDecl> =
            ["0B1", "1B1", "2B1", "1A1", "2A1"].iter().map(|n| CoeffDecl::Named(n.to_string())).collect();
        let map = alloc_coeffs(&decls);
        for (n, want) in [("0B1", 0u16), ("1B1", 1), ("2B1", 2), ("1A1", 3), ("2A1", 4)] {
            assert_eq!(map[n] - COEFF_BASE, want, "spi_map addr for {n}");
        }
    }

    #[test]
    fn increment_autocoeff_reserves_scratch() {
        let decls = vec![
            CoeffDecl::Named("a".into()), // 512
            CoeffDecl::IncrementAuto(3),  // reserve 513,514,515
            CoeffDecl::Named("b".into()), // 516
        ];
        let m = alloc_coeffs(&decls);
        assert_eq!(m["a"], 512);
        assert_eq!(m["b"], 516);
    }

    #[test]
    fn data_allocator_two_counters() {
        let decls = vec![
            DataDecl::Modulo("x".into()),     // 0
            DataDecl::Modulo("y".into()),     // 1
            DataDecl::AutoSet(4),             // skip 2..5
            DataDecl::Modulo("z".into()),     // 6
            DataDecl::NonModulo("nm".into()), // 0 (separate counter)
        ];
        let (m, used_mod, used_nonmod) = alloc_data(&decls);
        assert_eq!((m["x"], m["y"], m["z"], m["nm"]), (0, 1, 6, 0));
        assert_eq!((used_mod, used_nonmod), (7, 1));
    }

    fn real(sample: &str) -> Vec<u64> {
        crate::re_testdata::program_words(&format!("{sample}.dat"))
    }

    /// Round-trip EVERY instruction in real sample programs: word -> IR text -> word.
    /// This exercises the encoder against every instruction FORM that appears in real output
    /// (far broader than the 12 hand-picked cases), proving assemble→program_data byte-exact.
    #[test]
    #[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
    fn roundtrip_all_real_sample_words() {
        let s = SymTab::with_constants();
        for sample in [
            "biq",
            "dk_filter",
            "dk_mult_dc",
            "dk_vlm_mixer",
            "gain_biquad",
            "ui_biq_abs",
            "ui_biq_adder",
            "ui_biq_delay",
            "ui_biq_multitapgain",
            "ui_biq_mute",
            "ui_g3_biq",
            "program_data",
        ] {
            let words = real(sample);
            assert!(!words.is_empty(), "no data for {sample}");
            for (i, &w) in words.iter().enumerate() {
                if w == 0 {
                    continue;
                } // bare-zero fill (not an instruction)
                let ir = disassemble_word(w);
                let back =
                    encode_line(&ir, &s).unwrap_or_else(|e| panic!("{sample}[{i}] {w:010X} -> `{ir}`: {e}"));
                assert_eq!(back, w, "\n{sample}[{i}] {w:010X} disasm `{ir}` re-encoded {back:010X}");
            }
        }
    }

    /// SigmaStudio's `ArchecturalViolations` / `RegisterViolations` operand forms are refused.
    #[test]
    fn architectural_operand_forms_are_errors() {
        let s = SymTab::with_constants();
        for bad in [
            "xreg = data[5]",
            "yreg = coeff[5]",
            "accum0 = 0 + coeff[600 + xreg]*data[3]",
            "accum0 = 0 + coeff[600]*data[3 + yreg]",
            "yreg = data[3 + yreg]",
            "xreg = coeff[600 + xreg]",
            "data[3] = data[4]",
            "data[3] = xreg",
            "coeff[600] = accum0",
        ] {
            assert!(encode_line(bad, &s).is_err(), "{bad}");
        }
        for good in
            ["xreg = coeff[600 + yreg]", "yreg = data[3 + xreg]", "accum0 = 0 + coeff[yreg]*data[xreg]"]
        {
            assert!(encode_line(good, &s).is_ok(), "{good}");
        }
    }

    #[test]
    fn assemble_pads_to_1024() {
        let s = biq_syms();
        let prog = assemble(&["nop", "data[9] = accum0"], &s).unwrap();
        assert_eq!(prog.len(), PROGRAM_SIZE);
        assert_eq!(prog[0], 0x0000000001);
        assert_eq!(prog[1], 0x004800E201);
        assert_eq!(prog[2], 0x0000000001); // padding NOP
    }
}
