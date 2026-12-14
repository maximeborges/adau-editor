//! Compiler: schematic → DSP program. Generates IR from the plaintext cell templates
//! (`catalog`), allocates coeff/data addresses, and assembles to 40-bit words (`asm`).
//! See docs/internals/ARCHITECTURE.md. This is our own IR generation — we do NOT consume SigmaStudio's
//! tokenized as_code.enc (a per-file salted blob); we instantiate the templates directly.
//!
//! Status: `compile_cell` does single-cell body generation; `compile_ic` does full-schematic
//! compile (IC-boundary ADC/DAC + multi-cell net-linking + spi_map), validated BYTE-EXACT against
//! biq, dk_filter, dk_mult_dc, gain_biquad and every per-cell SigmaStudio oracle (see tests).
//! Crossover cells (whose body is synthesized at compile time from a `filter::Crossover`) compile
//! through the SAME machinery via `cell_template` — double precision byte-exact against a reference
//! project, single precision validated functionally (see docs/internals/CROSSOVER.md).

use crate::asm::{self, SymTab, COEFF_BASE};
use crate::catalog;
use crate::fixed::Q5_23;
use crate::schematic::{Boundary, Ic, PinRef};
use std::collections::HashMap;

/// Synthetic cell class for the "Auxiliary ADC input" source (reads a pot / control voltage on one
/// of the ADAU1701's 4 aux-ADC channels). Not a catalog cell — its body is generated in
/// `cell_template` and its `_out` is a readback tap. `params[0]` selects the channel (0..3).
pub const AUX_ADC_INPUT_CLASS: &str = "AuxADCInput";

/// Synthetic cell class for a "GPIO input" source: the level of one multipurpose pin (MP0..MP11,
/// `params[0]`) set as a GPIO input in the hardware configuration. Port of SigmaStudio's
/// `MPIAlgLP1.get_Code` (`accum0 = 0 + coeff[GPIO_n]*data[one]; data[_out] = accum0;`); its `_out`
/// is a readback tap.
pub const GPIO_INPUT_CLASS: &str = "GPIOInput";

/// Result of compiling one cell's template body.
#[derive(Debug, Clone)]
pub struct CompiledCell {
    /// Assembled program words for this cell's executable IR lines (in order).
    pub words: Vec<u64>,
    /// spi_map entries: (param base name, address as written to spi_map.dat = internal-512).
    pub spi_map: Vec<(String, u16)>,
    /// Next free data-RAM address after this cell.
    pub next_data: u16,
    /// Next free coeff index (spi_map index) after this cell.
    pub next_coeff_idx: u16,
}

/// Strip the `_@inst` placeholder off a declared name, substituting the instance number so the
/// symbol is unique per instance (matches SigmaStudio's @inst expansion).
fn expand_inst(tok: &str, inst: u32) -> String {
    tok.replace("@inst", &inst.to_string())
}

/// The assembler symbol for a template coeff/data `name` in instance `inst`. In SigmaStudio every
/// such name embeds the alg's `Text` (unique per instance); the templates were captured with an empty
/// `Text`, so names that also lack `@inst` (`output1`, `counter_zm1`, …) are made instance-local here
/// — otherwise two instances would share one symbol and one would read the other's coefficient.
fn sym_key(name: &str, inst: u32) -> String {
    if name.contains("@inst") {
        expand_inst(name, inst)
    } else {
        format!("{name}@{inst}")
    }
}

/// The cell's declared coeff/data names that carry no `@inst` (see [`sym_key`]).
fn instance_local_names(tmpl: &Template) -> Vec<&str> {
    let coeffs = tmpl.coeffs.iter().filter_map(|c| match c {
        CoeffItem::Named(n) => Some(n.as_str()),
        _ => None,
    });
    let data = tmpl.data.iter().filter(|s| s.pin.is_none() && !s.name.is_empty()).map(|s| s.name.as_str());
    coeffs.chain(data).filter(|n| !n.contains("@inst")).collect()
}

/// Rewrites process lines' references to a cell's instance-local names (see [`sym_key`]).
///
/// A whole-word replace of each name in turn costs lines × names; native blocks and grown cells
/// declare hundreds of names over hundreds of lines, so identifier names are instead looked up per
/// identifier token in one pass. Names that aren't plain identifiers keep the per-name replace.
struct Localizer<'a> {
    words: HashMap<&'a str, String>,
    other: Vec<(&'a str, String)>,
}

impl<'a> Localizer<'a> {
    fn new(names: &[&'a str], inst: u32) -> Self {
        let mut words = HashMap::new();
        let mut other = Vec::new();
        for &n in names {
            if !n.is_empty() && n.bytes().all(is_word_byte) {
                words.entry(n).or_insert_with(|| sym_key(n, inst));
            } else {
                other.push((n, sym_key(n, inst)));
            }
        }
        Localizer { words, other }
    }

    fn line(&self, line: &str) -> String {
        let b = line.as_bytes();
        let mut out = String::with_capacity(line.len() + 8);
        let (mut i, mut last) = (0, 0);
        while i < b.len() {
            if !is_word_byte(b[i]) {
                i += 1;
                continue;
            }
            let start = i;
            while i < b.len() && is_word_byte(b[i]) {
                i += 1;
            }
            if let Some(to) = self.words.get(&line[start..i]) {
                out.push_str(&line[last..start]);
                out.push_str(to);
                last = i;
            }
        }
        out.push_str(&line[last..]);
        self.other.iter().fold(out, |l, (n, to)| replace_word(&l, n, to))
    }
}

/// An identifier byte, the word boundary of [`replace_word`].
fn is_word_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// Cells whose `get_Code` puts the alg's instance name (`Text`, e.g. `BeepAlg1`) right before the
/// `_@inst` suffix of each coeff (`"enable" + Text + "_@inst"`), per SigmaStudio's cell
/// behaviour and the per-cell oracles.
const TEXT_BEFORE_INST: &[&str] =
    &["BeepAlg", "HilbertAlg", "SignalDetectAlg", "StopWatchAlgReset", "ValueCrossAlg", "WhiteNAlg"];
/// Cells whose `get_Code` appends `Text` to the end of each coeff name (`"freqincrement" + Text`).
const TEXT_AT_END: &[&str] = &["ChimeAlg", "OptimizedChimeAlg"];

/// The spi_map name SigmaStudio writes for template coeff `name` (as captured with an empty `Text`):
/// the netlist name verbatim, i.e. `Text` = `{cell_type}{ord}` re-inserted where the cell's
/// `get_Code` puts it (prefix for nearly every cell), then `@inst` → the instance number (names
/// without `@inst`, e.g. `output1`, carry no instance suffix: `BufferAlg1output1`).
fn spi_name(cell_type: &str, ord: u16, name: &str, inst: u32) -> String {
    if crate::native::is_native(cell_type) {
        return crate::native::spi_name(cell_type, ord, &expand_inst(name, inst));
    }
    let text = format!("{cell_type}{ord}");
    let full = if TEXT_BEFORE_INST.contains(&cell_type) && name.ends_with("_@inst") {
        format!("{}{text}_@inst", &name[..name.len() - "_@inst".len()])
    } else if TEXT_AT_END.contains(&cell_type) {
        format!("{name}{text}")
    } else {
        format!("{text}{name}")
    };
    expand_inst(&full, inst)
}

/// Instantiate a catalog cell's template into assembled words + allocated addresses.
///
/// - `inst`: per-cell ordinal (affects symbol names only, not the encoded bits).
/// - `data_base`: first data-RAM address this cell may use (running across the program).
/// - `coeff_idx_base`: first coeff index (spi_map address) this cell may use.
///
/// Data cells are allocated in template declaration order from `data_base`; coeff params from
/// `COEFF_BASE + coeff_idx_base`. `_in`/`_out` are allocated like any data cell here (net-linking
/// to override them with shared addresses is M2).
pub fn compile_cell(
    cell_type: &str,
    inst: u32,
    data_base: u16,
    coeff_idx_base: u16,
) -> Result<CompiledCell, String> {
    let raw = catalog::get(cell_type).ok_or_else(|| format!("unknown cell `{cell_type}`"))?.raw;

    let mut sym = SymTab::with_constants();
    let mut spi_map = Vec::new();
    let mut data_next = data_base;
    let mut coeff_next = coeff_idx_base;
    let mut process: Vec<String> = Vec::new();

    for line in raw.lines() {
        let l = line.trim();
        if l.is_empty() || l == "START_CELL" || l.starts_with("#set_shiftreg_len") || l == "#end_set_shiftreg"
        {
            continue;
        }
        if let Some(rest) = l.strip_prefix("#define_spi_coeff") {
            // "#define_spi_coeff NAME_@inst @auto_coeff"
            let name = rest.split_whitespace().next().ok_or("bad spi_coeff")?;
            let full = expand_inst(name, inst);
            let base = name.strip_suffix("_@inst").unwrap_or(name).to_string();
            sym.coeff.insert(full, COEFF_BASE.checked_add(coeff_next).ok_or("coeff address overflow")?);
            spi_map.push((base, coeff_next));
            coeff_next = coeff_next.checked_add(1).ok_or("coeff address overflow")?;
        } else if let Some(rest) = l.strip_prefix("#increment_autocoeff") {
            let n: u16 = rest.trim().parse().map_err(|_| "bad increment_autocoeff")?;
            coeff_next = coeff_next.checked_add(n).ok_or("coeff address overflow")?;
        } else if let Some(rest) =
            l.strip_prefix("#define_data").or_else(|| l.strip_prefix("#define_nonmodulo_data"))
        {
            let name = rest.split_whitespace().next().ok_or("bad define_data")?;
            sym.data.insert(expand_inst(name, inst), data_next);
            data_next = data_next.checked_add(1).ok_or("data address overflow")?;
        } else if l.starts_with('#') {
            // other directives (#write_trap_file, #auto*, …) — no code / not modeled yet
            continue;
        } else {
            process.push(expand_inst(l, inst));
        }
    }

    let mut words = Vec::with_capacity(process.len());
    for line in &process {
        words.push(asm::encode_line(line, &sym).map_err(|e| format!("{cell_type}: `{line}`: {e}"))?);
    }
    Ok(CompiledCell { words, spi_map, next_data: data_next, next_coeff_idx: coeff_next })
}

// ============================================================================================
// Full-IC compile (M2): walk a schematic, emit IC-boundary (ADC/DAC) code + catalog cell bodies,
// net-link `_in`/`_out` to shared data addresses, assemble to a 1024-word program.
//
// Reversed from real programs (biq / dk_filter / dk_mult_dc / Basic_Stereo, byte-exact):
//   • ICSigma100In emits, per serial channel, a NOP then `data[a] = ser_port`. A channel wired to
//     a downstream cell reads into that net's shared address; an unwired channel gets a fresh
//     scratch data slot (single linear bump counter, shared with cell blocks).
//   • Net-address ownership follows Sigma100Compiler's duplicate removal over every declaration of
//     a net (see `net_owners`): a shift-register block (`#set_shiftreg_len` around the net's
//     `#define_data`, e.g. EQ1940Single/FistOrderSingle inputs and outputs) beats a plain
//     declaration; the longest block wins (a tie keeps the first) and every other block on the net
//     aliases its words; among plain declarations the first wins. The owner allocates, the other
//     ends link to it — forward when it comes later (gain_biquad: Gain `_out` == EQ `_in` ==
//     data[4]). One net feeding several delay-line inputs therefore shares ONE delay line
//     (oracles: adau-editor-re testdata/cells_fanout/).
//   • ICSigma100Out emits `accum0 = 0 + coeff[2_POW_P0]*data[src]` then `digout[M] = accum0`
//     (no surrounding NOP; M is the IC's configured DAC channel).
//   • Cells are emitted in netlist order; no inter-cell NOPs (interleaving lives in templates).
// ============================================================================================

// ---- Pin identity ----
//
// SigmaStudio's get_Code() names every operand `{pin.Name}_in` / `{pin.Name}_out` for one specific
// pin object, in whatever order the body visits pins (CondAlg compares Pins[1], Pins[0], Pins[1]).
// Our catalog templates carry bare `_in`/`_out` (the dump ran with unnamed pins), so each operand's
// pin comes from the generated `CELL_PINS` table (adau-editor-re's tools/gen_pinmap.py, from pin-named re-dumps).
// Templates are rewritten to markers carrying pin + suffix (`@pin_I0i`, `@pin_O1o`) before
// allocation/emission. An input's `_in` / an output's `_out` is the net; the rare cross-suffix name
// (an input pin's `_out`, as LoudnessLHExtAlg declares) is a symbol of its own — see `compile_ic`.
//
// Schematic numbering (`PinRef.pin`) is SigmaStudio's own `_P{n}`: 1-based, in the alg's REAL pin
// order — the order `BaseAlgorithm.Initialize` creates them (non-repeaters: inputs then outputs;
// repeaters: static side first, then each repeat unit's pins). See [`pin_layout`].

/// A cell pin by direction and direction-relative ordinal: `In(j)` = j-th input, `Out(j)` = j-th
/// output. [`pin_layout`] maps schematic pin numbers to these.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PinId {
    In(u16),
    Out(u16),
}

mod pin_table {
    use super::PinId;
    use super::PinId::{In as I, Out as O};
    include!("catalog_pins.rs");
}

/// The generated pin map for a catalog cell: (real pin order, pin of each bare `_in`/`_out` token in
/// template-text order).
fn table_pins(cell_type: &str) -> Option<(&'static [PinId], &'static [PinId])> {
    pin_table::CELL_PINS.iter().find(|(n, _, _)| *n == cell_type).map(|&(_, l, t)| (l, t))
}

/// A template data symbol tied to a pin: the pin plus the operand's suffix (`out` = `_out`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct Sym {
    pin: PinId,
    out: bool,
}

impl Sym {
    /// The pin's own net symbol: an input's `_in`, an output's `_out`.
    fn net(pin: PinId) -> Sym {
        Sym { pin, out: matches!(pin, PinId::Out(_)) }
    }
}

const PIN_MARK: &str = "@pin_";

fn sym_marker(s: Sym) -> String {
    let (d, j) = match s.pin {
        PinId::In(j) => ('I', j),
        PinId::Out(j) => ('O', j),
    };
    format!("{PIN_MARK}{d}{j}{}", if s.out { 'o' } else { 'i' })
}

fn pin_marker(p: PinId) -> String {
    sym_marker(Sym::net(p))
}

/// Parse a marker at the start of `s` (`@pin_I3i…`) → (symbol, marker length).
fn parse_pin_marker(s: &str) -> Option<(Sym, usize)> {
    let rest = s.strip_prefix(PIN_MARK)?;
    let dir = rest.chars().next()?;
    let digits = rest[1..].chars().take_while(|c| c.is_ascii_digit()).count();
    let j: u16 = rest[1..1 + digits].parse().ok()?;
    let pin = match dir {
        'I' => PinId::In(j),
        'O' => PinId::Out(j),
        _ => return None,
    };
    let out = match rest[1 + digits..].chars().next()? {
        'i' => false,
        'o' => true,
        _ => return None,
    };
    Some((Sym { pin, out }, PIN_MARK.len() + 2 + digits))
}

/// Byte ranges + kinds (`true` = `_in`) of whole-word `_in`/`_out` tokens in `line`.
fn bare_tokens(line: &str) -> Vec<(usize, usize, bool)> {
    let b = line.as_bytes();
    let is_word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut v = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if (i == 0 || !is_word(b[i - 1])) && b[i] == b'_' {
            for (tok, is_in) in [("_out", false), ("_in", true)] {
                let e = i + tok.len();
                if line[i..].starts_with(tok) && (e == b.len() || !is_word(b[e])) {
                    v.push((i, e, is_in));
                    break;
                }
            }
        }
        i += 1;
    }
    v
}

fn replace_ranges(line: &str, ranges: &[(usize, usize)], with: impl Fn(usize) -> String) -> String {
    let mut out = String::with_capacity(line.len() + 8 * ranges.len());
    let mut last = 0;
    for (k, &(s, e)) in ranges.iter().enumerate() {
        out.push_str(&line[last..s]);
        out.push_str(&with(k));
        last = e;
    }
    out.push_str(&line[last..]);
    out
}

/// Rewrite every bare `_in`/`_out` token as a marker for pin `pins[k]` (k-th token in text order),
/// keeping the token's suffix.
fn qualify_with_map(lines: &[&str], pins: &[PinId], cell_type: &str) -> Result<Vec<String>, String> {
    let mut k = 0usize;
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        let toks = bare_tokens(line);
        if k + toks.len() > pins.len() {
            return Err(format!(
                "{cell_type}: template has more `_in`/`_out` operands than its pin map \
                                (regenerate engine/src/catalog_pins.rs with adau-editor-re's tools/gen_pinmap.py)"
            ));
        }
        let ranges: Vec<(usize, usize)> = toks.iter().map(|&(s, e, _)| (s, e)).collect();
        out.push(replace_ranges(line, &ranges, |i| sym_marker(Sym { pin: pins[k + i], out: !toks[i].2 })));
        k += toks.len();
    }
    if k != pins.len() {
        return Err(format!(
            "{cell_type}: template has fewer `_in`/`_out` operands than its pin map \
                            (regenerate engine/src/catalog_pins.rs with adau-editor-re's tools/gen_pinmap.py)"
        ));
    }
    Ok(out)
}

fn is_data_decl(l: &str) -> bool {
    l.starts_with("#define_data") || l.starts_with("#define_nonmodulo_data")
}

/// Pin-qualify a body generated in-crate (crossover / multi-band EQ / aux-ADC), whose pins are
/// declared inputs-then-outputs: the k-th `_in`/`_out` declaration is input/output k; a process
/// operand is that single pin when only one is declared, else the k-th operand is pin k.
/// Returns the qualified lines and the inputs-first pin layout.
fn qualify_sequential(lines: &[&str]) -> Result<(Vec<String>, Vec<PinId>), String> {
    let (mut n_in, mut n_out) = (0u16, 0u16);
    for l in lines.iter().map(|l| l.trim()).filter(|l| is_data_decl(l)) {
        for (_, _, is_in) in bare_tokens(l) {
            if is_in {
                n_in += 1
            } else {
                n_out += 1
            }
        }
    }
    let (mut d_in, mut d_out, mut r_in, mut r_out) = (0u16, 0u16, 0u16, 0u16);
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        let decl = is_data_decl(line.trim());
        let toks = bare_tokens(line);
        let mut pins = Vec::with_capacity(toks.len());
        for &(_, _, is_in) in &toks {
            let (n, ctr, mk): (u16, &mut u16, fn(u16) -> PinId) = match (is_in, decl) {
                (true, true) => (n_in, &mut d_in, PinId::In),
                (false, true) => (n_out, &mut d_out, PinId::Out),
                (true, false) => (n_in, &mut r_in, PinId::In),
                (false, false) => (n_out, &mut r_out, PinId::Out),
            };
            let j = if !decl && n == 1 { 0 } else { *ctr };
            if j >= n {
                return Err(format!(
                    "generated body references {} operand #{} but declares {n}",
                    if is_in { "_in" } else { "_out" },
                    j + 1
                ));
            }
            *ctr += 1;
            pins.push(mk(j));
        }
        let ranges: Vec<(usize, usize)> = toks.iter().map(|&(s, e, _)| (s, e)).collect();
        out.push(replace_ranges(line, &ranges, |i| pin_marker(pins[i])));
    }
    let layout = (0..n_in).map(PinId::In).chain((0..n_out).map(PinId::Out)).collect();
    Ok((out, layout))
}

#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Debug)]
enum DataKind {
    In,
    Out,
    Other,
}

/// A declared data slot: a pin slot (`pin` set) or the cell's own state.
#[derive(Clone, Debug)]
struct DataSlot {
    name: String,
    pin: Option<Sym>,
    reserve: u32,
    /// The `#set_shiftreg_len N` block this slot sits in: (block id within the template, N).
    block: Option<(usize, u16)>,
}

impl DataSlot {
    #[cfg(test)]
    fn kind(&self) -> DataKind {
        match self.pin.map(|s| s.pin) {
            Some(PinId::In(_)) => DataKind::In,
            Some(PinId::Out(_)) => DataKind::Out,
            None => DataKind::Other,
        }
    }
}

/// Coefficient declaration in template order.
#[derive(Clone, Debug)]
enum CoeffItem {
    Named(String),
    IncAuto(u16),
}

/// A parsed cell template: ordered coeff decls, data slots (pin slots tagged with their pin and
/// shift-register block), the executable process lines (carrying `@inst` and pin markers), and the
/// cell's real pin order (schematic pin `P{n}` = `layout[n-1]`).
struct Template {
    coeffs: Vec<CoeffItem>,
    data: Vec<DataSlot>,
    process: Vec<String>,
    layout: Vec<PinId>,
}

/// Build a cell's `Template` from either the static catalog or (for crossover cells) the
/// dynamic IR body generated from its [`crate::filter::CrossoverDesign`]. Every other consumer
/// of the schematic still routes through `parse_template(cell_type)`; crossover cells are the one
/// class whose body is synthesized at compile time, so the `Template` view is produced the same
/// way from an in-memory IR string.
fn cell_template(cell: &crate::schematic::CellInstance) -> Result<Template, String> {
    // Native blocks: the block's own generator (see `crate::native`).
    if let Some(body) = crate::native::cell_body(cell) {
        let body = body?;
        return parse_named(body.lines.iter().map(|s| s.as_str()), &body.layout);
    }
    if let Some(d) = &cell.design {
        let dp = cell.cell_type.ends_with("AlgDP");
        // A multi-channel crossover (`repeat` = channel count) reads the same `_in` once per band
        // and channel, so its pins are named (`I{ch}_in` / `O{k}_out`) rather than positional.
        if cell.repeat >= 2 {
            if cell.repeat > crate::filter::CROSSOVER_MAX_CHANNELS {
                return Err(format!(
                    "{}: {} channels exceeds the maximum of {}",
                    cell.cell_type,
                    cell.repeat,
                    crate::filter::CROSSOVER_MAX_CHANNELS
                ));
            }
            let (lines, layout) = crate::filter::crossover_ir_body_channels(d, dp, cell.repeat);
            return parse_named(lines.iter().map(|s| s.as_str()), &layout);
        }
        let lines =
            if dp { crate::filter::crossover_ir_body_dp(d) } else { crate::filter::crossover_ir_body(d) };
        return parse_template_lines(lines.iter().map(|s| s.as_str()));
    }
    if let Some(bands) = &cell.eq_design {
        let lines = crate::filter::eq_ir_body(bands);
        return parse_template_lines(lines.iter().map(|s| s.as_str()));
    }
    // Cells made by the optimiser (Optimised mode only; see optimise.rs).
    if cell.cell_type.starts_with(crate::optimise::OPT_MUX_SLEW) {
        let (lines, layout) = crate::optimise::shared_mux_lines(&cell.cell_type, cell.repeat)
            .ok_or_else(|| format!("{}: no shared body for {} inputs", cell.cell_type, cell.repeat))?;
        return parse_named(lines.iter().map(|s| s.as_str()), &layout);
    }
    if cell.cell_type.starts_with(crate::optimise::OPT_GPIO_CODE) {
        let (lines, layout) = crate::optimise::gpio_code_lines(&cell.cell_type, cell.params.len())
            .ok_or_else(|| format!("{}: bad fused GPIO selector", cell.cell_type))?;
        return parse_named(lines.iter().map(|s| s.as_str()), &layout);
    }
    // Synthetic "Auxiliary ADC input" source (reads a pot / control voltage). Not in the catalog —
    // it's an IC-level source like the serial input. Body reads the aux-ADC ROM-constant coefficient
    // for its channel (`AUX_ADC_0..3`, params[0]) times 1.0 and stores to `_out`. See SigmaStudio's
    // aux-ADC-input cell; the address map (coeff space 1557..1560) is RE-confirmed.
    if cell.cell_type == AUX_ADC_INPUT_CLASS {
        let ch = cell.params.first().copied().unwrap_or(0.0).max(0.0) as u16 % 4;
        let lines = [
            "START_CELL".to_string(),
            "#define_data _out auto".to_string(),
            format!("accum0 = 0 + coeff[AUX_ADC_{ch}]*data[one];"),
            "data[_out] = accum0;".to_string(),
        ];
        return parse_template_lines(lines.iter().map(|s| s.as_str()));
    }
    if cell.cell_type == GPIO_INPUT_CLASS {
        let pin = cell.params.first().copied().unwrap_or(0.0).max(0.0) as u16 % 12;
        let lines = [
            "START_CELL".to_string(),
            "#define_data _out auto".to_string(),
            format!("accum0 = 0 + coeff[GPIO_{pin}]*data[one];"),
            "data[_out] = accum0;".to_string(),
        ];
        return parse_template_lines(lines.iter().map(|s| s.as_str()));
    }
    // SigmaStudio's RepeaterAttribute caps every repeater (≤ 18 units); reject more before building
    // a body — an absurd count from a project file would otherwise stall the compile.
    if let Some(rep) = catalog::repeat(&cell.cell_type) {
        if cell.repeat > rep.max {
            return Err(format!(
                "{}: {} repeat units exceeds the maximum of {}",
                cell.cell_type, cell.repeat, rep.max
            ));
        }
    }
    // Growable "repeater" cell with N>=2 repeat units. SigmaStudio's own get_Code() emission for
    // exactly N units wins when it was captured; otherwise generate the grown IR body (mirroring
    // SigmaStudio's duplication of the marked get_Code section).
    let max_delay = cell.max_delay.unwrap_or(crate::delay::DEFAULT_MAX_DELAY);
    if max_delay == 0 && crate::delay::is_delay(&cell.cell_type) {
        return Err(format!("{}: max delay must be at least 1 sample", cell.cell_type));
    }
    if let Some((lines, layout)) = crate::delay::delay_body(&cell.cell_type, cell.repeat.max(1), max_delay) {
        return parse_named(lines.iter().map(|s| s.as_str()), &layout);
    }
    if cell.repeat >= 1 {
        if let Some(body) = catalog::grown_body(&cell.cell_type, cell.repeat) {
            return parse_grown(body);
        }
    } else if catalog::repeat(&cell.cell_type).is_none() {
        // Fixed-pin cells whose get_Code still loops over RepeatCount (e.g. a chime's point table)
        // compile as SigmaStudio places them: with its default count.
        if let Some(body) =
            catalog::default_repeat(&cell.cell_type).and_then(|u| catalog::grown_body(&cell.cell_type, u))
        {
            return parse_grown(body);
        }
    }
    if cell.repeat >= 2 {
        if let Some((lines, layout)) = grown_template_lines(&cell.cell_type, cell.repeat)? {
            return parse_qualified(&lines, layout);
        }
        let have = catalog::grown_units(&cell.cell_type);
        if !have.is_empty() {
            return Err(format!(
                "{}: {} repeat units is not supported yet (supported: {have:?})",
                cell.cell_type, cell.repeat
            ));
        }
        // Growable but this family's op isn't reconstructed yet — fall back to the base template
        // (compiles at 1 unit). See docs/internals/REPEATERS.md for the coverage gap.
    }
    parse_template(&cell.cell_type)
}

/// Parse SigmaStudio's captured emission for a repeater at a given unit count: its operands carry
/// real pin names (`I<j>_in` / `O<j>_out`, incl. the rare cross-suffix `I<j>_out`), so each becomes
/// that pin's marker directly; `layout` is the real pin order.
fn parse_grown(body: &catalog::GrownBody) -> Result<Template, String> {
    parse_named(body.text.lines(), body.layout)
}

/// Parse IR text whose operands carry real pin names, with `layout` as the real pin order.
fn parse_named<'a>(lines: impl Iterator<Item = &'a str>, layout: &str) -> Result<Template, String> {
    let layout = layout
        .split_whitespace()
        .map(|t| named_pin(t).ok_or_else(|| format!("bad pin `{t}` in layout")))
        .collect::<Result<Vec<PinId>, String>>()?;
    let lines: Vec<String> = lines.map(qualify_named).collect();
    parse_qualified(&lines, layout)
}

/// `I3` → `In(3)`, `O0` → `Out(0)`.
fn named_pin(t: &str) -> Option<PinId> {
    let j: u16 = t.get(1..)?.parse().ok()?;
    match t.as_bytes().first()? {
        b'I' => Some(PinId::In(j)),
        b'O' => Some(PinId::Out(j)),
        _ => None,
    }
}

/// Rewrite whole-word pin-named operands (`I1_in`, `O0_out`, `I1_out`) as pin markers.
fn qualify_named(line: &str) -> String {
    let b = line.as_bytes();
    let is_word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let (mut out, mut last, mut i) = (String::with_capacity(line.len()), 0usize, 0usize);
    while i < b.len() {
        if (b[i] == b'I' || b[i] == b'O') && (i == 0 || !is_word(b[i - 1])) {
            let digits = b[i + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
            let j = i + 1 + digits;
            let hit = (digits > 0)
                .then(|| {
                    [("_out", true), ("_in", false)].into_iter().find(|(suf, _)| {
                        let e = j + suf.len();
                        line[j..].starts_with(suf) && (e == b.len() || !is_word(b[e]))
                    })
                })
                .flatten();
            if let (Some((suf, is_out)), Some(pin)) = (hit, named_pin(&line[i..j])) {
                out.push_str(&line[last..i]);
                out.push_str(&sym_marker(Sym { pin, out: is_out }));
                i = j + suf.len();
                last = i;
                continue;
            }
        }
        i += 1;
    }
    out.push_str(&line[last..]);
    out
}

/// Whether the compiler can build this repeater at more than one unit count (see
/// [`repeat_bounds`]) — so the UI only offers add/remove where it compiles.
pub fn supports_grow(cell_type: &str) -> bool {
    repeat_bounds(cell_type).is_some_and(|(lo, hi)| hi > lo)
}

/// The repeat-unit range the compiler can build for a repeater: its full `RepeaterAttribute` range
/// when a generic grower reconstructs the body, else the contiguous run (from `min`) of unit counts
/// whose real SigmaStudio emission was captured (`catalog::grown_units`). `None` if neither.
/// Base names (no `_@inst`) of the named coefficients `cell` actually declares, in param order —
/// the layout `CellInstance.params` is read against. For a grown cell this is SigmaStudio's own
/// emission for that unit count (e.g. a multi-channel mute shares ONE coefficient).
pub fn coeff_names(cell: &crate::schematic::CellInstance) -> Result<Vec<String>, String> {
    Ok(cell_template(cell)?
        .coeffs
        .iter()
        .filter_map(|c| match c {
            CoeffItem::Named(n) => Some(n.strip_suffix("_@inst").unwrap_or(n).to_string()),
            CoeffItem::IncAuto(_) => None,
        })
        .collect())
}

/// `cell`'s instruction lines as the compiler emits them, one per program word, before its
/// symbols are resolved (pin markers and instance-local names still symbolic). Analyze predicts
/// a body's instruction fields from them without compiling it (`reconstruct`).
pub(crate) fn process_lines(cell: &crate::schematic::CellInstance) -> Result<Vec<String>, String> {
    Ok(cell_template(cell)?.process)
}

pub fn repeat_bounds(cell_type: &str) -> Option<(u16, u16)> {
    let rep = catalog::repeat(cell_type)?;
    let lo = rep.min.max(1);
    if crate::delay::is_delay(cell_type) || matches!(grown_template_lines(cell_type, 2), Ok(Some(_))) {
        return Some((lo, rep.max));
    }
    let units = catalog::grown_units(cell_type);
    if !units.contains(&lo) {
        return None;
    }
    let mut hi = lo;
    while hi < rep.max && units.contains(&(hi + 1)) {
        hi += 1;
    }
    Some((lo, hi))
}

/// A generated grown body: pin-qualified lines plus the real pin order.
type GrownLines = Option<(Vec<String>, Vec<PinId>)>;

/// Generate the grown IR body for a repeater `cell_type` with `n >= 2` repeat units, mirroring how
/// SigmaStudio duplicates the marked section of `get_Code` — used where no captured emission for
/// that count exists (`catalog::grown_body` wins otherwise). `Ok(None)` for a growable cell whose
/// repeat op we cannot reconstruct, and for non-repeaters.
///
/// The generators are keyed on the cell's [`crate::catalog::RepeatDir`] and a small set of
/// recognizable base shapes:
/// * `Inputs` (additive) — AdderAlg / SubAlg style: one input-tap MAC into `accum0`, then one
///   store to `_out`. Grown: N MAC taps (`+`/`-`), N `_in`, one `_out`.
/// * `Outputs` (fan-out) — MultiCtrlSplitter / SingleCtrlSplit style: per-output (coeff, MAC,
///   store) with one shared `_in`. Grown: N (coeff, MAC, `_out`), one `_in`.
/// * `Channels` (paired) — one whole body per channel with per-channel-unique state names and
///   N `_in`/N `_out`. (SigmaStudio's own multi-channel gain/mute instead share one control —
///   the captured emissions take precedence wherever they exist.)
///
/// Pin orders follow `BaseRepeater.RepeatCount` (static side first, then each unit's dynamic
/// pins): grown inputs `[O0, I0..]`, grown outputs `[I0, O0..]`, channels `[I0, O0, I1, O1, ..]`.
fn grown_template_lines(cell_type: &str, n: u16) -> Result<GrownLines, String> {
    let Some(rep) = catalog::repeat(cell_type) else { return Ok(None) };
    let n = n.clamp(rep.min.max(1), rep.max);
    if n < 2 {
        return Ok(None);
    }
    let raw = catalog::get(cell_type).ok_or_else(|| format!("unknown cell `{cell_type}`"))?.raw;
    let (lines, layout): (Option<Vec<String>>, Vec<PinId>) = match rep.dir {
        catalog::RepeatDir::Inputs => (
            grow_inputs(cell_type, raw, n)?,
            std::iter::once(PinId::Out(0)).chain((0..n).map(PinId::In)).collect(),
        ),
        catalog::RepeatDir::Outputs => (
            grow_outputs(cell_type, raw, n)?,
            std::iter::once(PinId::In(0)).chain((0..n).map(PinId::Out)).collect(),
        ),
        catalog::RepeatDir::Channels => {
            (grow_channels(cell_type, raw, n)?, (0..n).flat_map(|k| [PinId::In(k), PinId::Out(k)]).collect())
        }
    };
    Ok(lines.map(|l| (l, layout)))
}

/// A parsed "line class" for a repeater base body, used to recognize the repeat unit.
fn is_directive(l: &str) -> bool {
    l.starts_with('#')
}

/// Additive fan-in (AdderAlg / SubAlg). Base body is exactly: one `accum0 = 0 <op> C*data[_in]`
/// tap, an optional `nop`, then one `data[_out] = accum0`. We reproduce SigmaStudio's grow: emit
/// the first tap with `0 +`, then `accum0 = accum0 <op> C*data[_in]` for each extra input, then the
/// (optional) nop and the single store. `op`/coeff token are taken verbatim from the base tap so
/// the coeff naming is preserved (AdderAlg/SubAlg use the constant `coeff[2_POW_P0]`).
fn grow_inputs(cell_type: &str, raw: &str, n: u16) -> Result<Option<Vec<String>>, String> {
    // Collect the executable (non-directive, non-header) lines.
    let body: Vec<&str> = raw
        .lines()
        .map(|l| l.trim())
        .filter(|l| {
            !l.is_empty()
                && *l != "START_CELL"
                && !is_directive(l)
                && !l.starts_with("/*")
                && !l.starts_with("//")
        })
        .collect();
    // Recognize the simple additive shape: exactly one input-tap MAC referencing `_in`, exactly one
    // store to `_out`, and no per-input spi_coeff / no yreg indirection. Anything else (mixers with
    // per-input coeffs, min/max conditional ladders, stereo interleave) → unsupported for now.
    let tap_idx = body.iter().position(|l| l.contains("data[_in]") && l.starts_with("accum0"));
    let store_idx = body.iter().position(|l| l.contains("data[_out]"));
    let (Some(ti), Some(si)) = (tap_idx, store_idx) else { return Ok(None) };
    // Only the recognized additive families; guard by name so we never mis-grow a lookalike.
    if !matches!(cell_type, "AdderAlg" | "SubAlg") {
        return Ok(None);
    }
    // The base tap is the canonical `accum0 = 0 + <coeff>*data[_in]` (both families seed with `+`).
    let tap = body[ti];
    // Extract the `<coeff>*data[_in]...` remainder (drop the leading `0 +`, trailing `;`), reused
    // verbatim for every input tap so the coeff naming is preserved (`coeff[2_POW_P0]`).
    let rhs = tap.split_once('=').map(|(_, r)| r.trim()).unwrap_or("");
    let after_zero = rhs.strip_prefix("0").map(|s| s.trim()).unwrap_or(rhs);
    let tap_tail = after_zero.trim_start_matches(['+', '-']).trim().trim_end_matches(';').trim();
    // The op for EXTRA inputs is a semantic property of the family, not visible in the 1-input base:
    // AdderAlg sums, SubAlg subtracts inputs 2..N (SigmaStudio's Signal Subtract).
    let op = if cell_type == "SubAlg" { '-' } else { '+' };

    let (o, tap) =
        (pin_marker(PinId::Out(0)), |k: u16| replace_word(tap_tail, "_in", &pin_marker(PinId::In(k))));
    let mut out = vec!["START_CELL".to_string()];
    // N input declarations, one output.
    for k in 0..n {
        out.push(format!("#define_data {} auto", pin_marker(PinId::In(k))));
    }
    out.push(format!("#define_data {o} auto"));
    // First tap seeds accum0; extra inputs accumulate with the base op.
    out.push(format!("accum0 = 0 + {}", tap(0)));
    for k in 1..n {
        out.push(format!("accum0 = accum0 {op} {}", tap(k)));
    }
    // Preserve a `nop` between the taps and the store if the base had one (AdderAlg does; SubAlg not).
    if body.get(si.saturating_sub(1)).is_some_and(|l| l.trim() == "nop") {
        out.push("nop".to_string());
    }
    out.push(format!("data[{o}] = accum0;"));
    Ok(Some(out))
}

/// Fan-out splitter (MultiCtrlSplitter / SingleCtrlSplit). Base body is a per-output triple:
/// `#define_spi_coeff <c>_@inst`, one `_in`, one `_out`, `accum0 = 0 + coeff[<c>]*data[_in]`,
/// optional `nop`, `data[_out] = accum0`. We grow to N outputs, each with its own coeff and store,
/// sharing the single `_in`. The extra coeffs extend the spi_map naturally (`1_@inst`, `2_@inst`,…).
fn grow_outputs(cell_type: &str, raw: &str, n: u16) -> Result<Option<Vec<String>>, String> {
    // Only the coeff-scaled single-tap splitters have a body simple enough to duplicate directly.
    if !matches!(cell_type, "MultiCtrlSplitter" | "SingleCtrlSplit") {
        return Ok(None);
    }
    let body: Vec<&str> = raw
        .lines()
        .map(|l| l.trim())
        .filter(|l| {
            !l.is_empty()
                && *l != "START_CELL"
                && !is_directive(l)
                && !l.starts_with("/*")
                && !l.starts_with("//")
        })
        .collect();
    let mac = body.iter().find(|l| l.contains("data[_in]") && l.starts_with("accum0")).copied();
    let has_store = body.iter().any(|l| l.contains("data[_out]"));
    let (Some(mac), true) = (mac, has_store) else { return Ok(None) };
    let has_nop = body.iter().any(|l| l.trim() == "nop");
    // The base coeff token used in the MAC (e.g. `1_@inst`). We renumber it per output.
    // Extract `coeff[<tok>]` from the MAC.
    let ct = mac.split_once("coeff[").and_then(|(_, r)| r.split_once(']')).map(|(t, _)| t);
    let Some(coeff_tok) = ct else { return Ok(None) };
    // Base name minus `_@inst` and any leading index digits (MultiCtrlSplitter uses `1_@inst`).
    let coeff_stem = coeff_tok.strip_suffix("_@inst").unwrap_or(coeff_tok);
    // Whether the stem carries a leading numeric index we should renumber (`1` -> `1..N`).
    let stem_is_indexed = coeff_stem.chars().next().is_some_and(|c| c.is_ascii_digit());

    let i0 = pin_marker(PinId::In(0));
    let mut out = vec!["START_CELL".to_string()];
    // SingleCtrlSplit has ONE control: every output scales by the same coeff (real 2-output dump:
    // a single `#define_spi_coeff _@inst`, oracle-confirmed spi_map). MultiCtrlSplitter gets one
    // coeff per output.
    let shared = cell_type == "SingleCtrlSplit";
    if shared {
        out.push(format!("#define_spi_coeff {coeff_tok} @auto_coeff"));
    }
    out.push(format!("#define_data {i0} auto"));
    for k in 1..=n {
        let name = if shared {
            coeff_tok.to_string()
        } else if stem_is_indexed {
            format!("{k}_@inst")
        } else {
            format!("{coeff_stem}{k}_@inst")
        };
        let o = pin_marker(PinId::Out(k - 1));
        if !shared {
            out.push(format!("#define_spi_coeff {name} @auto_coeff"));
        }
        out.push(format!("#define_data {o} auto"));
        out.push(format!("accum0 = 0 + coeff[{name}]*data[{i0}]"));
        if has_nop {
            out.push("nop".to_string());
        }
        out.push(format!("data[{o}] = accum0;"));
    }
    Ok(Some(out))
}

/// Per-channel repeater (Gain / Mute / SWGain / delay …). Base body is ONE channel: some coeffs,
/// some state `#define_data`, a `_in`/`_out` pair, and a run of process lines. We duplicate the
/// WHOLE body N times, suffixing every declared `#define_data` NAME (the per-channel state) and its
/// references with a channel index so each channel gets its own state, keeping N `_in`/N `_out`.
/// Coeffs may be shared or per-channel — SigmaStudio's per-channel repeaters give each channel its
/// own coeff instance (the `_@inst` already differs per placed cell; here we make them differ per
/// channel too by suffixing the coeff base), matching the grown spi_map (one coeff row per channel).
fn grow_channels(cell_type: &str, raw: &str, n: u16) -> Result<Option<Vec<String>>, String> {
    // Parse the base body into declarations + process lines, remembering per-channel-renamable names
    // (all `#define_data` names except the `_in`/`_out` placeholders, and all `#define_spi_coeff`
    // base names). We only handle bodies that reference exactly one `_in` and one `_out` (a single
    // repeat unit); multi-in/out channel cells are left to the base template.
    /// One ordered element of the base body.
    enum Item {
        Coeff(String),                       // #define_spi_coeff <name> — name renamed per channel
        Data { name: String, modulo: bool }, // state #define_data / _nonmodulo_data — renamed per channel
        In,                                  // #define_data _in
        Out,                                 // #define_data _out
        Shiftreg(String),                    // #set_shiftreg_len.. / #end_set_shiftreg (verbatim)
        Process(String),                     // executable line
    }
    let mut coeff_names: Vec<String> = Vec::new(); // base coeff decl names (with `_@inst`)
    let mut data_names: Vec<String> = Vec::new(); // state data decl names (with `_@inst`)
    let mut items: Vec<Item> = Vec::new();
    let mut in_count = 0usize;
    let mut out_count = 0usize;
    for line in raw.lines() {
        let l = line.trim();
        if l.is_empty() || l == "START_CELL" || l.starts_with("/*") || l.starts_with("//") {
            continue;
        }
        if l.starts_with("#set_shiftreg_len") || l == "#end_set_shiftreg" {
            items.push(Item::Shiftreg(l.to_string()));
            continue;
        }
        if let Some(rest) = l.strip_prefix("#define_spi_coeff") {
            let name = rest.split_whitespace().next().unwrap_or("").to_string();
            coeff_names.push(name.clone());
            items.push(Item::Coeff(name));
            continue;
        }
        if let Some(rest) =
            l.strip_prefix("#define_data").or_else(|| l.strip_prefix("#define_nonmodulo_data"))
        {
            let name = rest.split_whitespace().next().unwrap_or("").to_string();
            let modulo = l.starts_with("#define_data");
            if name == "_in" {
                in_count += 1;
                items.push(Item::In);
            } else if name == "_out" {
                out_count += 1;
                items.push(Item::Out);
            } else {
                data_names.push(name.clone());
                items.push(Item::Data { name, modulo });
            }
            continue;
        }
        if l.starts_with('#') {
            continue;
        } // other directives dropped (as elsewhere)
        items.push(Item::Process(l.to_string()));
    }
    if in_count != 1 || out_count != 1 {
        return Ok(None);
    }
    // Every operand must be that one pair (some cells declare one `_in` but read other pins).
    if table_pins(cell_type).map(|(layout, _)| layout) != Some(&[PinId::In(0), PinId::Out(0)][..]) {
        return Ok(None);
    }

    // Insert a `_chK` channel tag into every state data name and coeff base so channels don't
    // collide. Placed BEFORE the `_@inst` placeholder (`mute_@inst` -> `mute_ch2_@inst`) so the
    // spi_map base-name derivation (which strips `_@inst`) yields a clean per-channel base. References
    // inside process lines use the same names, so a whole-word replace threads them through.
    let rename = |s: &str, k: u16| -> String {
        match s.strip_suffix("_@inst") {
            Some(stem) => format!("{stem}_ch{k}_@inst"),
            None => format!("{s}_ch{k}"),
        }
    };

    let mut out = vec!["START_CELL".to_string()];
    for k in 1..=n {
        // Channel k owns pins In(k-1)/Out(k-1): every operand of its copy refers to them.
        let (i, o) = (pin_marker(PinId::In(k - 1)), pin_marker(PinId::Out(k - 1)));
        for it in &items {
            match it {
                Item::Coeff(name) => out.push(format!("#define_spi_coeff {} @auto_coeff", rename(name, k))),
                Item::Shiftreg(s) => out.push(s.clone()),
                Item::In => out.push(format!("#define_data {i} auto")),
                Item::Out => out.push(format!("#define_data {o} auto")),
                Item::Data { name, modulo } => {
                    let directive = if *modulo { "#define_data" } else { "#define_nonmodulo_data" };
                    out.push(format!("{directive} {} auto", rename(name, k)));
                }
                Item::Process(pl) => {
                    let mut line = replace_word(&replace_word(pl, "_in", &i), "_out", &o);
                    for name in data_names.iter().chain(coeff_names.iter()) {
                        line = replace_word(&line, name, &rename(name, k));
                    }
                    out.push(line);
                }
            }
        }
    }
    Ok(Some(out))
}

/// Whole-word (identifier-boundary) replace of `from` with `to` in `line`. Avoids partial hits
/// inside longer identifiers (e.g. renaming `currentvalue` must not touch `currentvalue_zm1`).
fn replace_word(line: &str, from: &str, to: &str) -> String {
    if from.is_empty() {
        return line.to_string();
    }
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < line.len() {
        if line[i..].starts_with(from) {
            let before_ok = i == 0 || !is_word_byte(bytes[i - 1]);
            let after = i + from.len();
            let after_ok = after >= bytes.len() || !is_word_byte(bytes[after]);
            if before_ok && after_ok {
                out.push_str(to);
                i = after;
                continue;
            }
        }
        // advance one char (utf8-safe)
        let ch = line[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// A catalog cell's base template, pin-qualified from the generated pin map. The few catalog
/// templates without one declare no pins at all (nothing to qualify).
fn parse_template(cell_type: &str) -> Result<Template, String> {
    let raw = catalog::get(cell_type).ok_or_else(|| format!("unknown cell `{cell_type}`"))?.raw;
    let lines: Vec<&str> = raw.lines().collect();
    match table_pins(cell_type) {
        Some((layout, tokens)) => {
            parse_qualified(&qualify_with_map(&lines, tokens, cell_type)?, layout.to_vec())
        }
        None => parse_template_lines(lines.into_iter()),
    }
}

/// Parse a body generated in-crate with bare `_in`/`_out` (pins declared inputs-then-outputs).
fn parse_template_lines<'a>(raw_lines: impl Iterator<Item = &'a str>) -> Result<Template, String> {
    let lines: Vec<&str> = raw_lines.collect();
    let (qualified, layout) = qualify_sequential(&lines)?;
    parse_qualified(&qualified, layout)
}

/// Parse the ordered coeff decls, data slots, and process lines out of pin-qualified IR text.
fn parse_qualified(lines: &[String], layout: Vec<PinId>) -> Result<Template, String> {
    let (mut coeffs, mut data, mut process) = (Vec::new(), Vec::new(), Vec::new());
    let mut block: Option<(usize, u16)> = None;
    let mut blocks = 0usize;
    for line in lines {
        // Sigma100Compiler drops a raw line whose first two characters are `/*` (a comment).
        if line.starts_with("/*") {
            continue;
        }
        let l = line.trim();
        if l.is_empty() || l == "START_CELL" {
            continue;
        }
        if let Some(rest) = l.strip_prefix("#set_shiftreg_len") {
            let len = rest.split_whitespace().next().and_then(|n| n.parse().ok()).unwrap_or(0);
            block = Some((blocks, len));
            blocks += 1;
            continue;
        }
        if l == "#end_set_shiftreg" {
            block = None;
            continue;
        }
        if let Some(rest) = l.strip_prefix("#define_spi_coeff") {
            let name = rest.split_whitespace().next().ok_or("bad spi_coeff")?;
            coeffs.push(CoeffItem::Named(name.to_string()));
        } else if let Some(rest) = l.strip_prefix("#increment_autocoeff") {
            let n: u16 = rest.trim().parse().map_err(|_| "bad increment_autocoeff")?;
            coeffs.push(CoeffItem::IncAuto(n));
        } else if let Some(rest) =
            l.strip_prefix("#define_data").or_else(|| l.strip_prefix("#define_nonmodulo_data"))
        {
            let name = rest.split_whitespace().next().ok_or("bad define_data")?.to_string();
            let pin = parse_pin_marker(&name).filter(|&(_, len)| len == name.len()).map(|(p, _)| p);
            data.push(DataSlot { name, pin, reserve: 0, block });
        } else if let Some(n) = auto_reserve(l) {
            data.push(DataSlot { name: String::new(), pin: None, reserve: n, block });
        } else if l.starts_with('#') {
            continue; // other directives not modeled
        } else {
            process.push(l.to_string());
        }
    }
    for s in data.iter().filter_map(|s| s.pin).chain(process.iter().flat_map(|l| line_syms(l))) {
        if !layout.contains(&s.pin) {
            return Err(format!("template references {:?}, which is not one of its pins {layout:?}", s.pin));
        }
    }
    Ok(Template { coeffs, data, process, layout })
}

/// `#auto = auto + N`: reserve N words of (modulo) data RAM at this point of the cell's data
/// declarations — delay lines and tables (Sigma100Compiler `DataRAM_List`).
fn auto_reserve(l: &str) -> Option<u32> {
    match l.split_whitespace().collect::<Vec<_>>().as_slice() {
        ["#auto", "=", "auto", "+", n] => n.parse::<f64>().ok().map(|v| v as u32),
        _ => None,
    }
}

/// Pin symbols referenced by a qualified process line, in order.
fn line_syms(line: &str) -> Vec<Sym> {
    let mut v = Vec::new();
    let mut rest = line;
    while let Some(i) = rest.find(PIN_MARK) {
        match parse_pin_marker(&rest[i..]) {
            Some((p, len)) => {
                v.push(p);
                rest = &rest[i + len..];
            }
            None => rest = &rest[i + PIN_MARK.len()..],
        }
    }
    v
}

/// Nets (index into `ic.nets`) whose destination touches `cell`, paired with the dest pin on
/// `cell`, sorted by that pin — so the k-th entry is the cell's k-th input pin.
fn input_nets(ic: &Ic, cell: u32) -> Vec<(usize, u16)> {
    let mut v: Vec<(usize, u16)> = ic
        .nets
        .iter()
        .enumerate()
        .filter_map(|(i, n)| n.to.iter().find(|p| p.cell == cell).map(|p| (i, p.pin)))
        .collect();
    v.sort_by_key(|&(_, pin)| pin);
    v
}

/// The data declaration that ends up holding a net's address: an IC-in channel (`slot: None`) or a
/// catalog cell's template data slot.
#[derive(Clone, Copy, PartialEq, Debug)]
struct NetOwner {
    cell: u32,
    slot: Option<usize>,
}

/// Index of the last slot of shift-register block `b`.
fn block_last(tmpl: &Template, b: usize) -> usize {
    tmpl.data.iter().rposition(|s| s.block.is_some_and(|(id, _)| id == b)).unwrap_or(0)
}

/// The slot declaring `pin`'s net in `tmpl` (its first declaration — the assembler keeps the first
/// `#define_data` of a name), plus the shift-register length when that slot ends a
/// `#set_shiftreg_len` block (the assembler only compares a block through its last entry).
fn net_decl(tmpl: &Template, pin: PinId) -> Option<(usize, Option<u16>)> {
    let i = tmpl.data.iter().position(|s| s.pin == Some(Sym::net(pin)))?;
    let len = tmpl.data[i].block.filter(|&(b, _)| block_last(tmpl, b) == i).map(|(_, n)| n);
    Some((i, len))
}

/// Outputs the body writes without declaring them, in first-use order. Each is allocated right
/// after the cell's declared data (oracle-confirmed, LoudnessLHExtAlg), i.e. it acts as a plain
/// declaration at position `tmpl.data.len() + k`.
fn undeclared_outputs(tmpl: &Template) -> Vec<Sym> {
    let mut v: Vec<Sym> = vec![];
    for s in tmpl.process.iter().flat_map(|l| line_syms(l)) {
        if matches!(s.pin, PinId::Out(_))
            && s.out
            && !tmpl.data.iter().any(|d| d.pin == Some(s))
            && !v.contains(&s)
        {
            v.push(s);
        }
    }
    v
}

/// The net on each pin of a catalog `cell`. Net ends are checked against the real pin order, so a
/// mis-numbered or mis-directed end is an error, not a silent miswire.
fn cell_pin_nets(
    ic: &Ic,
    cell: &crate::schematic::CellInstance,
    tmpl: &Template,
) -> Result<HashMap<PinId, usize>, String> {
    let label = || format!("{} (cell {})", cell.cell_type, cell.id);
    let mut pin_net: HashMap<PinId, usize> = HashMap::new();
    for (ni, n) in ic.nets.iter().enumerate() {
        if n.from.cell == cell.id {
            pin_net.insert(resolve_pin(cell, &tmpl.layout, n.from.pin, false)?, ni);
        }
        for t in n.to.iter().filter(|t| t.cell == cell.id) {
            let pin = resolve_pin(cell, &tmpl.layout, t.pin, true)?;
            if pin_net.insert(pin, ni).is_some_and(|prev| prev != ni) {
                return Err(format!("{}: input P{} has more than one incoming net", label(), t.pin));
            }
        }
    }
    Ok(pin_net)
}

/// Which declaration owns each net, by Sigma100Compiler's duplicate removal (`RemoveDuplicates_Opt`)
/// over the declarations in emission order: a shift-register block beats a plain declaration; of
/// two blocks the longer survives (a tie keeps the first) and the loser's entries alias the
/// survivor's, aligned at the net end; of plain declarations the first survives. So one net feeding
/// several delay-line inputs (In → 2× EQ, EQ → 2× EQ) shares ONE delay line.
fn net_owners(ic: &Ic, tmpls: &HashMap<u32, Template>) -> Result<HashMap<usize, NetOwner>, String> {
    let mut decls: HashMap<usize, Vec<(NetOwner, Option<u16>)>> = HashMap::new();
    for cell in &ic.cells {
        match &cell.boundary {
            Some(Boundary::In { in_channels }) => {
                for ch in 1..=*in_channels {
                    let from = PinRef { cell: cell.id, pin: ch };
                    if let Some(ni) = ic.nets.iter().position(|n| n.from == from) {
                        decls.entry(ni).or_default().push((NetOwner { cell: cell.id, slot: None }, None));
                    }
                }
            }
            Some(Boundary::Out { .. }) => {}
            None => {
                let tmpl = &tmpls[&cell.id];
                let pin_net = cell_pin_nets(ic, cell, tmpl)?;
                let mut mine: Vec<(usize, usize, Option<u16>)> = pin_net
                    .iter()
                    .filter_map(|(&pin, &ni)| net_decl(tmpl, pin).map(|(slot, len)| (slot, ni, len)))
                    .collect();
                for (k, s) in undeclared_outputs(tmpl).into_iter().enumerate() {
                    if let Some(&ni) = pin_net.get(&s.pin) {
                        mine.push((tmpl.data.len() + k, ni, None));
                    }
                }
                mine.sort();
                for (slot, ni, len) in mine {
                    decls.entry(ni).or_default().push((NetOwner { cell: cell.id, slot: Some(slot) }, len));
                }
            }
        }
    }
    Ok(decls
        .into_iter()
        .filter_map(|(ni, d)| {
            let longest = d.iter().filter(|(_, len)| len.is_some()).fold(
                None,
                |best: Option<&(NetOwner, Option<u16>)>, x| match best {
                    Some(b) if b.1 >= x.1 => Some(b),
                    _ => Some(x),
                },
            );
            longest.or(d.first()).map(|&(o, _)| (ni, o))
        })
        .collect())
}

/// (inputs, outputs) in a pin layout.
fn pin_counts(layout: &[PinId]) -> (usize, usize) {
    let n_in = layout.iter().filter(|p| matches!(p, PinId::In(_))).count();
    (n_in, layout.len() - n_in)
}

/// Map schematic pin number `n` (`PinRef.pin`) of `cell` to its [`PinId`], checking it exists and
/// has the direction the net end implies. See [`pin_layout`] for the numbering.
fn resolve_pin(
    cell: &crate::schematic::CellInstance,
    layout: &[PinId],
    n: u16,
    want_input: bool,
) -> Result<PinId, String> {
    let label = || format!("{} (cell {})", cell.cell_type, cell.id);
    let pin = n.checked_sub(1).and_then(|i| layout.get(i as usize)).copied().ok_or_else(|| {
        let (ins, outs) = pin_counts(layout);
        format!("{}: no pin P{n} (it has {ins} inputs, {outs} outputs)", label())
    })?;
    match (pin, want_input) {
        (PinId::In(_), true) | (PinId::Out(_), false) => Ok(pin),
        (PinId::In(_), false) => Err(format!("{}: P{n} is an input pin, wired as a net source", label())),
        (PinId::Out(_), true) => {
            Err(format!("{}: P{n} is an output pin, wired as a net destination", label()))
        }
    }
}

/// Schematic pin number (`P{n}`) of `pin` in `layout` (0 if absent).
fn pin_number(layout: &[PinId], pin: PinId) -> u16 {
    layout.iter().position(|&p| p == pin).map_or(0, |i| i as u16 + 1)
}

/// A cell instance's pins in SigmaStudio's real order: schematic pin `P{n}` (`PinRef.pin`,
/// 1-based) is entry `n-1`. This is SigmaStudio's own `_P{n}` numbering (net_list.cir2, the
/// `.dspproj` pin names, the per-cell oracle topologies): the order `BaseAlgorithm.Initialize`
/// creates pins in — non-repeaters inputs then outputs; repeaters their static side first, then
/// each repeat unit's pins. E.g. a 2-input `AdderAlg` is `[Out(0), In(0), In(1)]`: output P1,
/// inputs P2/P3; a 2-channel `MuteNoSlewAlg` is `[In(0), Out(0), In(1), Out(1)]`.
pub fn pin_layout(cell: &crate::schematic::CellInstance) -> Result<Vec<PinId>, String> {
    Ok(cell_template(cell)?.layout)
}

/// Per input of `cell` (by ordinal): the length of the shift-register delay line its declaration
/// ends, 0 for a plain input. A delay-line input's words sit just below its own word, and on a
/// shared net they are another cell's words (see `net_owners`).
pub fn input_delay_lens(cell: &crate::schematic::CellInstance) -> Result<Vec<u16>, String> {
    let tmpl = cell_template(cell)?;
    Ok((0..)
        .map(PinId::In)
        .take_while(|p| tmpl.layout.contains(p))
        .map(|p| net_decl(&tmpl, p).and_then(|(_, len)| len).unwrap_or(0))
        .collect())
}

/// Schematic pin number (`P{n}`) of the j-th input / output of `cell`. See [`pin_layout`].
pub fn schematic_pin(cell: &crate::schematic::CellInstance, pin: PinId) -> Result<u16, String> {
    match pin_number(&pin_layout(cell)?, pin) {
        0 => Err(format!("{}: has no {pin:?}", cell.cell_type)),
        n => Ok(n),
    }
}

/// A cell instance's (inputs, outputs) pin counts. Unlike [`catalog::pins`] (which counts
/// `_in`/`_out` declarations) this is the pin set SigmaStudio's code actually uses, and it follows
/// the instance's repeat count.
pub fn cell_pins(cell: &crate::schematic::CellInstance) -> Result<(usize, usize), String> {
    Ok(pin_counts(&cell_template(cell)?.layout))
}

/// What kind of quantity a [`ReadbackPoint`] holds, so the UI can render/scale it appropriately.
///
/// On the ADAU1701 the DSP's working "data RAM" (`data[0..1023]`) IS the control-port-readable
/// parameter RAM (0x0000–0x03FF) — a single flat, 5.23-formatted space (established by RE against
/// SigmaStudio's own `ParamDataWnd.refresh`, which meters live values with plain param-RAM block
/// reads; see docs/FLASHING.md). So every cell that stores a readable value in a data slot can be
/// metered over the same verified `0xB3`/`0xB4` read path — nothing is scoped out on the 1701.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadbackKind {
    /// A signal-level value (linear 5.23 sample), e.g. a `ReadBackAlg` tap or a limiter/detector
    /// signal output — render as a level/dB meter.
    Signal,
    /// A limiter/compressor gain-reduction RATIO (linear, ≤ 1.0 while limiting).
    Ratio,
    /// A boolean-ish flag (0 = inactive, non-zero = active), e.g. the limiter "active" indicator.
    Flag,
    /// An integer in 28.0 format (e.g. a case / input index): the raw word, not a 5.23 level.
    /// Decode with [`CompiledProgram::decode_index`].
    Index,
}

/// A single live-readback tap: the parameter-RAM address whose 5.23 word holds a cell's readable
/// value at runtime, plus enough identity to attach the reading to a node/pin in the UI. Produced
/// by [`CompiledProgram::readback_points`] for the readback-capable cells actually present.
#[derive(Debug, Clone)]
pub struct ReadbackPoint {
    /// Human label, e.g. `"limiterAlg1 Ratio"`.
    pub label: String,
    /// The schematic cell instance id this tap belongs to (matches `CellInstance::id`).
    pub cell_id: u32,
    /// The cell class (e.g. `"limiterAlg"`).
    pub cell_type: String,
    /// The cell's OUTPUT pin (1-based, matching `PinRef::pin` / catalog `pins_out` order) whose
    /// value this taps — so the UI can place a meter on that pin.
    pub pin: u16,
    /// Control-port / param-RAM address (0..1023) to read a 4-byte 5.23 word from.
    pub addr: u16,
    /// What the value means (level / ratio / flag) for display.
    pub kind: ReadbackKind,
}

/// The full result of compiling an IC schematic: the 1024-word program plus the parameter-RAM
/// layout (`spi_map`) — the ordered coeff entries `(name, param-RAM address)` matching
/// SigmaStudio's `spi_map.dat` — and the resource high-water marks.
#[derive(Debug, Clone)]
pub struct CompiledProgram {
    /// 1024 assembled program words (NOP-padded).
    pub program: Vec<u64>,
    /// spi_map: `(instance-qualified coeff name, param-RAM address)` in allocation order.
    /// Name format `{cell_type}{type_ordinal}{coeff_base}_{inst}`, address = coeff index.
    pub spi_map: Vec<(String, u16)>,
    /// Parameter-RAM contents (Route A): `(address, value)` for every named coeff, encoded from
    /// each cell's `params`. Unset params default to 0.0. Parallel to `spi_map`.
    pub params: Vec<(u16, Q5_23)>,
    /// Data-RAM words used.
    pub data_used: u16,
    /// Parameter-RAM (coeff) words used.
    pub coeff_used: u16,
    /// Live-readback taps for the readback-capable cells present (limiter ratio/active flag,
    /// ReadBackAlg output, …) — each a param-RAM address to poll + how to interpret it. Empty when
    /// no such cell is present. See [`readback_points`](CompiledProgram::readback_points).
    pub readback: Vec<ReadbackPoint>,
    /// What each cell takes, in `ic.cells` order (for resource budgets in the editor).
    pub cell_cost: Vec<CellCost>,
}

/// The program / RAM words one cell of a compiled design takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CellCost {
    /// Engine cell id.
    pub cell: u32,
    /// Program lines it emits (its instructions, NOPs included).
    pub instructions: u16,
    /// Data-RAM words it allocates (net slots it owns, state, delay lines).
    pub data: u16,
    /// Parameter-RAM words it allocates.
    pub coeffs: u16,
}

/// For a cell class, which OUTPUT pins (1-based, in `pins_out` order) carry a readable value, and
/// how to interpret each. `None` = this class exposes no readback tap. The value of the k-th listed
/// output pin lands in that cell's k-th `_out` data slot, which the compiler resolves to a
/// param-RAM address (readable via the control port on the 1701).
///
/// Kept deliberately small + explicit (only cells whose readback semantics are confirmed): the
/// limiter's Ratio + Active-Flag indicator pins, and the ReadBackAlg pass-through tap. Detector
/// families (SingleBandLevelDet, MonoEnvelope*, …) also store readable values in named data slots,
/// but their meter tap is the DETECTOR's internal dB/level slot (not a plain `_out` pin) and those
/// cells aren't yet placeable/wired in the editor — so they are intentionally not listed here (they
/// would simply produce no readback points, never a wrong one). See docs/FLASHING.md.
/// Whether `cell_type` exposes live-readback taps (its outputs are read by the host).
pub fn has_readback(cell_type: &str) -> bool {
    readback_out_pins(cell_type).is_some()
}

fn readback_out_pins(cell_type: &str) -> Option<&'static [(u16, &'static str, ReadbackKind)]> {
    match cell_type {
        // pins_out = [Output Signal(1), Limter Ratio(2), Limiter Active Flag(3)]
        "limiterAlg" => Some(&[(2, "Ratio", ReadbackKind::Ratio), (3, "Active", ReadbackKind::Flag)]),
        // ReadBackAlg: single `_out` (pin 1) mirrors its input — a signal tap.
        "ReadBackAlg" => Some(&[(1, "Readback", ReadbackKind::Signal)]),
        // Auxiliary ADC input: its single `_out` (pin 1) carries the live pot / control-voltage
        // value, readable via the control port — so it meters directly (no separate ReadBack cell).
        AUX_ADC_INPUT_CLASS => Some(&[(1, "Aux ADC", ReadbackKind::Signal)]),
        GPIO_INPUT_CLASS => Some(&[(1, "GPIO", ReadbackKind::Signal)]),
        _ => None,
    }
}

impl CompiledProgram {
    /// The live-readback taps for the readback-capable cells present in this program (limiter
    /// ratio/active flag, ReadBackAlg output). Each entry is a param-RAM address to poll (via
    /// [`crate::usbi::Usbi::read_words`]) plus how to interpret the 4-byte 5.23 word read there.
    /// Empty when no such cell is present. See docs/FLASHING.md "Live readback / meters".
    pub fn readback_points(&self) -> &[ReadbackPoint] {
        &self.readback
    }

    /// The param-RAM addresses to poll for meters, in `readback_points` order — the batch handed to
    /// [`crate::usbi::Usbi::read_words`].
    pub fn readback_addrs(&self) -> Vec<u16> {
        self.readback.iter().map(|p| p.addr).collect()
    }

    /// Decode a 4-byte big-endian word read back from a readback point into its real value (5.23
    /// fixed-point → f64). Flags are 0.0 / non-zero like any value; the UI thresholds them.
    pub fn decode_readback(word: [u8; 4]) -> f64 {
        Q5_23::from_be_bytes(word).to_f64()
    }

    /// The integer an [`ReadbackKind::Index`] tap holds, from its decoded 5.23 value (a 28.0 word
    /// read through the 5.23 decode is `n·2^-23`).
    pub fn decode_index(value: f64) -> i64 {
        (value * 8_388_608.0).round() as i64
    }

    /// Render `spi_map.dat`: one `NAME ADDRESS` line per coeff, in allocation order.
    pub fn spi_map_dat(&self) -> String {
        self.spi_map.iter().map(|(n, a)| format!("{n} {a}\n")).collect()
    }

    /// The parameter RAM as a dense array of 4-byte big-endian 5.23 words (Route A). Slots without
    /// an assigned coeff are zero-filled. Length = `len` words (typically 1024, or `coeff_used`).
    pub fn param_ram_words(&self, len: usize) -> Vec<[u8; 4]> {
        let mut ram = vec![[0u8; 4]; len];
        for &(addr, v) in &self.params {
            if (addr as usize) < len {
                ram[addr as usize] = v.to_be_bytes();
            }
        }
        ram
    }

    /// The sparse parameter RAM as `(param-RAM address, 5.23-encoded 4-byte word)` entries — one per
    /// assigned coeff, in `spi_map` allocation order. This is the unit of a **live parameter push**:
    /// each entry is a direct 4-byte control-port write at `addr` (see
    /// [`crate::usbi::Usbi::write_param_words`]).
    pub fn param_words(&self) -> Vec<(u16, [u8; 4])> {
        self.params.iter().map(|&(addr, v)| (addr, v.to_be_bytes())).collect()
    }

    /// Whether two compiles have the **same program image and param-RAM layout** — i.e. only
    /// coefficient VALUES may differ, so a live parameter push (rather than a full re-download) is
    /// valid. True iff the opcodes (`program`) are identical AND the `spi_map` layout (names at
    /// addresses, in order) is identical.
    ///
    /// A topology edit (add/remove a cell or wire) changes the program and/or the spi_map, so this
    /// returns `false` and the caller must fall back to a full download.
    pub fn same_layout(&self, other: &CompiledProgram) -> bool {
        self.program == other.program && self.spi_map == other.spi_map
    }

    /// Given a previously-pushed program `prev`, the param-RAM words that must be written to bring
    /// the device from `prev`'s coefficients to `self`'s. Only entries whose 5.23-encoded value
    /// differs are returned (address + new word), in `spi_map` order.
    ///
    /// PRECONDITION: `self.same_layout(prev)` — the addresses line up one-to-one. If the layout
    /// differs this still returns something sensible (all of `self`'s changed words) but the caller
    /// should have taken the full-download path instead.
    /// This program with the parameter RAM a device reports (`words[addr]`, e.g. from
    /// [`crate::device::Device::read_param_words`]) in place of its own values: the baseline for
    /// Live diffs when the DSP runs this program with coefficients of its own. Addresses beyond
    /// `words` keep their compiled value.
    pub fn with_param_words(&self, words: &[[u8; 4]]) -> CompiledProgram {
        let mut p = self.clone();
        for (addr, v) in &mut p.params {
            if let Some(w) = words.get(*addr as usize) {
                *v = Q5_23(i32::from_be_bytes(*w));
            }
        }
        p
    }

    /// The safeload transfers that write `words` (a [`CompiledProgram::param_diff`]) without
    /// splitting a filter's coefficients across two transfers (see [`crate::safeload::Groups`]).
    pub fn safeload_batches(&self, words: &[(u16, [u8; 4])]) -> Vec<crate::safeload::Batch> {
        crate::safeload::Groups::from_program(&self.program).batches(words)
    }

    pub fn param_diff(&self, prev: &CompiledProgram) -> Vec<(u16, [u8; 4])> {
        use std::collections::HashMap;
        let old: HashMap<u16, [u8; 4]> = prev.param_words().into_iter().collect();
        self.param_words().into_iter().filter(|(addr, word)| old.get(addr) != Some(word)).collect()
    }

    /// Render `program_data.dat`: 1024 lines, each the 40-bit word as a zero-padded binary string.
    /// Byte-exact with SigmaStudio's ADI-loader program file — CRLF line endings (Windows tool),
    /// including a trailing CRLF (1024 × 42 bytes).
    pub fn program_data_dat(&self) -> String {
        let mut s = String::with_capacity(self.program.len() * 42);
        for &w in &self.program {
            s.push_str(&format!("{:040b}\r\n", w & 0xFF_FFFF_FFFF));
        }
        s
    }

    /// Each program word as 5 big-endian bytes (the ADAU1701 program-RAM word width).
    pub fn program_words_5b(&self) -> Vec<[u8; 5]> {
        self.program
            .iter()
            .map(|&w| [(w >> 32) as u8, (w >> 24) as u8, (w >> 16) as u8, (w >> 8) as u8, w as u8])
            .collect()
    }

    /// Whether `device_words` (as read back from the DSP's program RAM, e.g. via
    /// [`crate::usbi::Usbi::read_program_words`]) contains THIS program's exact opcode image in its
    /// leading words. Trailing device words beyond our program length are ignored (they're NOPs /
    /// unused RAM). Used to detect whether the DSP is already running the current graph — so Live can
    /// be enabled without a re-download. A `false` (or a failed read) means "unknown → Download".
    pub fn matches_device_program(&self, device_words: &[[u8; 5]]) -> bool {
        let ours = self.program_words_5b();
        device_words.len() >= ours.len() && device_words[..ours.len()] == ours[..]
    }

    /// Build a minimal self-boot image: a param-RAM block followed by a program-RAM block
    /// (see `download`). `param_len` param words are written from address 0 (use `coeff_used`
    /// for a tight image or 1024 for the full RAM). Registers/PLL setup are not emitted here.
    pub fn boot_image(&self, param_len: usize) -> Vec<u8> {
        let mut out = Vec::new();
        crate::download::param_block(&mut out, 0, &self.param_ram_words(param_len));
        crate::download::program_block(&mut out, 0, &self.program_words_5b());
        out
    }

    /// Build a **complete** self-boot image that also configures + starts the chip, matching
    /// SigmaStudio's sequence (see `hardware` and `docs/HARDWARE.md`):
    ///   1. `0x081C = CORE_STOP` — stop the DSP core before loading RAM,
    ///   2. param-RAM block, then program-RAM block,
    ///   3. the control-register config block `0x081C..=0x0827`,
    ///   4. `0x081C = CORE_RUN` last — start the core.
    ///
    /// When `hw.emit_registers` is false this is byte-identical to [`boot_image`] (RAM-only), so
    /// callers that must stay byte-exact against the historical image can opt out.
    ///
    /// [`boot_image`]: Self::boot_image
    pub fn boot_image_with(&self, param_len: usize, hw: &crate::hardware::HardwareConfig) -> Vec<u8> {
        if !hw.emit_registers {
            return self.boot_image(param_len);
        }
        let mut out = Vec::new();
        // 1. core stop (before RAM) — matches the live download's pre-load 0x081C=0x0018.
        hw.emit_core_stop(&mut out);
        // 2. RAM.
        crate::download::param_block(&mut out, 0, &self.param_ram_words(param_len));
        crate::download::program_block(&mut out, 0, &self.program_words_5b());
        // 3. config block + 4. core run (last).
        hw.emit_config_and_run(&mut out);
        out
    }

    /// The number of program words actually used: the instructions the cells emitted, and never
    /// less than up to the last non-NOP word. The rest of the 1024-word image is NOP padding.
    /// SigmaStudio's self-boot image writes exactly this many words (266 for the 2.1 reference project, which is both
    /// its compiled instruction count and its last non-NOP word + 1).
    pub fn program_len(&self) -> usize {
        let emitted: usize = self.cell_cost.iter().map(|c| c.instructions as usize).sum();
        let last = self.program.iter().rposition(|&w| (w & 0xFF_FFFF_FFFF) != 1).map_or(0, |i| i + 1);
        emitted.max(last).clamp(1, self.program.len().max(1))
    }

    /// The **self-boot EEPROM image**, laid out exactly as SigmaStudio writes it (see
    /// [`crate::download::eeprom_image`]): core stop, NOP padding, interface registers, the used
    /// parameter words (`coeff_used`, at least 1), the used program words ([`Self::program_len`]),
    /// the control registers + core run, and the `0x06` end message.
    ///
    /// The image always configures and starts the chip (a self-boot has no earlier setup to rely
    /// on), whatever `hw.emit_registers` says; that flag only affects the live download.
    pub fn eeprom_image(&self, hw: &crate::hardware::HardwareConfig) -> Vec<u8> {
        let params = self.param_ram_words(self.coeff_used.max(1) as usize);
        let mut program = self.program_words_5b();
        program.truncate(self.program_len());
        crate::download::eeprom_image(hw, &params, &program)
    }
}

/// A data address that is either already fixed, or deferred to a net whose owner is allocated
/// later in the walk (e.g. a producer `_out` that net-links forward to a consumer's shiftreg `_in`,
/// or an IC-in channel read that targets a consumer-owned net). Resolved after the allocation pass.
enum Addr {
    Fixed(u16),
    Net(usize),
    /// Entry `k` from the net end of the shift-register block that owns net `.0` (k = 0 is the
    /// net's own word): a losing delay-line block aliases the surviving one.
    Block(usize, usize),
}

/// Allocate `n` words of data RAM at the bump pointer; returns the first. Past `u16::MAX` the address
/// saturates — the design is then far over [`asm::DATA_RAM_SIZE`] and rejected after the pass.
fn alloc_data(next: &mut u32, n: u32) -> u16 {
    let a = narrow(*next);
    *next = next.saturating_add(n);
    a
}

/// A RAM count or address as `u16`, saturating (only out-of-range designs, which fail, saturate).
fn narrow(v: u32) -> u16 {
    u16::try_from(v).unwrap_or(u16::MAX)
}

/// Address of an output pin's net symbol: allocated here when this declaration owns the net (or the
/// output is unconnected), else the owner's address, resolved after the pass.
fn output_addr(
    owner_elsewhere: bool,
    pin_net: &HashMap<PinId, usize>,
    pin: PinId,
    data_next: &mut u32,
    net_addr: &mut HashMap<usize, u16>,
) -> Addr {
    let net = pin_net.get(&pin).copied();
    if let (Some(ni), true) = (net, owner_elsewhere) {
        return Addr::Net(ni);
    }
    let a = alloc_data(data_next, 1);
    if let Some(ni) = net {
        net_addr.insert(ni, a);
    }
    Addr::Fixed(a)
}

/// The net address on input `pin` when its source is a catalog cell (which declared that net's
/// `_out` name), else `None`.
fn upstream_net_addr(
    ic: &Ic,
    pin_net: &HashMap<PinId, usize>,
    net_addr: &HashMap<usize, u16>,
    pin: PinId,
) -> Option<u16> {
    let ni = *pin_net.get(&pin)?;
    let src = ic.cell(ic.nets[ni].from.cell)?;
    if src.boundary.is_some() {
        return None;
    }
    net_addr.get(&ni).copied()
}

/// Address of an input pin that doesn't own its net: the net's owner's address — already allocated,
/// or deferred to a later owner.
fn bare_input_addr(
    pin_net: &HashMap<PinId, usize>,
    net_addr: &HashMap<usize, u16>,
    owners: &HashMap<usize, NetOwner>,
    pin: PinId,
    layout: &[PinId],
    label: &dyn Fn() -> String,
) -> Result<Addr, String> {
    let n = pin_number(layout, pin);
    let ni = pin_net.get(&pin).ok_or_else(|| format!("{}: input P{n} is not connected", label()))?;
    match net_addr.get(ni) {
        Some(&a) => Ok(Addr::Fixed(a)),
        None if owners.contains_key(ni) => Ok(Addr::Net(*ni)),
        None => Err(format!("{}: input P{n} reads a net whose source comes later in the netlist", label())),
    }
}

/// Replace every pin marker in a process line with that symbol's resolved data address.
fn subst_pins(line: &str, addrs: &HashMap<Sym, u16>) -> Result<String, String> {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(i) = rest.find(PIN_MARK) {
        let (pin, len) = parse_pin_marker(&rest[i..]).ok_or_else(|| format!("bad pin marker in `{line}`"))?;
        let a = addrs.get(&pin).ok_or_else(|| format!("unresolved {pin:?} in `{line}`"))?;
        out.push_str(&rest[..i]);
        out.push_str(&a.to_string());
        rest = &rest[i + len..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Compile a whole IC schematic → a 1024-word program (NOP-padded), byte-exact vs SigmaStudio.
///
/// Two passes: (1) allocate data/coeff addresses walking cells in netlist order, binding each
/// net to its shared data address; (2) emit IC-boundary + cell-body IR and assemble.
pub fn compile_ic(ic: &Ic) -> Result<CompiledProgram, String> {
    compile_ic_with(ic, false).map(|(p, _)| p)
}

/// [`compile_ic`] with every NOP the pipeline rules don't need removed (`hazard::redundant_nops`
/// over the whole emitted program, before assembly, so the instruction limit applies to what is
/// left). Returns the program and how many NOPs went. Addresses, `spi_map` and parameters are
/// those of [`compile_ic`]; only the program and `cell_cost[..].instructions` shrink.
///
/// Not SigmaStudio's output (it never removes a NOP), and the rules are not yet confirmed on a
/// board: used only by the Optimised mode when asked (`optimise::Options::elide_nops`). The IC
/// input's `nop; data[a] = ser_port` pairs keep their NOP (see docs/internals/OPTIMISER.md).
pub fn compile_ic_elide_nops(ic: &Ic) -> Result<(CompiledProgram, usize), String> {
    compile_ic_with(ic, true)
}

fn compile_ic_with(ic: &Ic, elide_nops: bool) -> Result<(CompiledProgram, usize), String> {
    // Counted wide: a hostile delay length or channel count must end in the overflow error below,
    // not wrap into a program with aliased RAM.
    let mut data_next: u32 = 0;
    let mut coeff_next: u32 = 0;
    let mut inst: u32 = 1;

    let mut spi_map: Vec<(String, u16)> = Vec::new();
    let mut params: Vec<(u16, Q5_23)> = Vec::new();
    let mut type_ord: HashMap<String, u16> = HashMap::new();
    let mut net_addr: HashMap<usize, u16> = HashMap::new();
    // Per catalog cell: SymTab (coeff + state-data names) + each pin's address (an output may defer
    // to a consumer-owned net, resolved after the pass).
    let mut cell_sym: HashMap<u32, (SymTab, HashMap<Sym, Addr>)> = HashMap::new();
    // Per IC-in cell: resolved channel targets.
    let mut in_targets: HashMap<u32, Vec<Addr>> = HashMap::new();
    // Per catalog cell: its 1-based per-type ordinal (for readback labels like "limiterAlg2 Ratio").
    let mut cell_ord: HashMap<u32, u16> = HashMap::new();
    // Each catalog cell's template, built once.
    let mut tmpls: HashMap<u32, Template> = HashMap::new();
    for cell in ic.cells.iter().filter(|c| c.boundary.is_none()) {
        tmpls.insert(cell.id, cell_template(cell)?);
    }
    // Which declaration owns each net, and the words of every surviving net-ending delay line
    // (losing blocks alias them).
    let owners = net_owners(ic, &tmpls)?;
    let mut block_addrs: HashMap<usize, Vec<u16>> = HashMap::new();
    // Instance-local data names whose address is another block's word (resolved after the pass).
    let mut aliased: Vec<(String, Addr)> = Vec::new();

    // ---- Pass 1: allocation ----
    let mut cell_cost: Vec<CellCost> = Vec::with_capacity(ic.cells.len());
    for cell in &ic.cells {
        let (data0, coeff0) = (data_next, coeff_next);
        match &cell.boundary {
            Some(Boundary::In { in_channels }) => {
                let mut targets = Vec::with_capacity(*in_channels as usize);
                for ch in 1..=*in_channels {
                    let from = PinRef { cell: cell.id, pin: ch };
                    match ic.nets.iter().position(|n| n.from == from) {
                        Some(ni) if owners.get(&ni).is_some_and(|o| o.cell != cell.id) => {
                            // another declaration owns this net; the read writes into it
                            targets.push(Addr::Net(ni));
                        }
                        Some(ni) => {
                            let a = alloc_data(&mut data_next, 1);
                            net_addr.insert(ni, a);
                            targets.push(Addr::Fixed(a));
                        }
                        None => {
                            let a = alloc_data(&mut data_next, 1);
                            targets.push(Addr::Fixed(a));
                        }
                    }
                }
                in_targets.insert(cell.id, targets);
            }
            Some(Boundary::Out { .. }) => { /* no allocation */ }
            None => {
                let tmpl = &tmpls[&cell.id];
                // Only this cell's names: the shared constants go in once, in the merged table
                // the assembler reads (building them per cell was most of a large compile).
                let mut sym = SymTab::default();
                // Schematic instance label ordinal (1-based per cell type), e.g. "EQ1940Single1".
                let ord = {
                    let e = type_ord.entry(cell.cell_type.clone()).or_insert(0);
                    *e += 1;
                    *e
                };
                cell_ord.insert(cell.id, ord);
                // Coeff VALUES: crossover / multi-band-EQ cells derive them from their design's
                // `coeff_layout` and native blocks from their settings (their synthesized body
                // carries no netlist params); every other cell uses `cell.params` in order.
                let design_vals: Option<Vec<f64>> = cell
                    .design
                    .as_ref()
                    .map(|d| d.coeff_layout(None).into_iter().map(|(_, v)| v).collect())
                    .or_else(|| {
                        cell.eq_design.as_ref().map(|b| {
                            crate::filter::eq_coeff_layout(b, None).into_iter().map(|(_, v)| v).collect()
                        })
                    })
                    .or_else(|| cell.native.as_ref().map(|b| b.generator().coeff_values()));
                let mut named_i = 0usize; // index into the value source (named coeffs only, in order)
                let mut block = 0usize; // index of the next reserved block (`#increment_autocoeff`)
                let mut last_named: Option<&str> = None;
                let pctx = crate::params::Ctx::new(crate::filter::FS_DEFAULT, cell.repeat)
                    .with_max_delay(Some(cell.max_delay.unwrap_or(crate::delay::DEFAULT_MAX_DELAY)));
                for c in &tmpl.coeffs {
                    match c {
                        CoeffItem::Named(name) => {
                            last_named = Some(name.strip_suffix("_@inst").unwrap_or(name));
                            let ci = narrow(coeff_next);
                            sym.coeff.insert(sym_key(name, inst), COEFF_BASE.saturating_add(ci));
                            spi_map.push((spi_name(&cell.cell_type, ord, name, inst), ci));
                            // Route A: encode the matching param value (default 0.0 if unset).
                            let v = match &design_vals {
                                Some(vals) => vals.get(named_i).copied().unwrap_or(0.0),
                                None => cell.params.get(named_i).copied().unwrap_or(0.0),
                            };
                            params.push((ci, Q5_23::from_f64(v)));
                            named_i += 1;
                            coeff_next += 1;
                        }
                        CoeffItem::IncAuto(n) => {
                            // A reserved block is the tail of the preceding coeff's table (written
                            // as one block by SigmaStudio): the cell's own words, else the default.
                            // A table no formula describes falls back to SigmaStudio's own default
                            // block (`sigma_defaults`), when captured at this unit count.
                            let words = match cell.tables.get(block) {
                                Some(w) => w.clone(),
                                None => last_named
                                    .map(|after| {
                                        crate::params::default_tail(&cell.cell_type, after, *n as usize, pctx)
                                    })
                                    .filter(|t| t.len() >= *n as usize)
                                    .or_else(|| {
                                        crate::sigma_defaults::defaults(&cell.cell_type, cell.repeat)
                                            .and_then(|d| d.tables.get(block))
                                            .filter(|t| t.len() >= *n as usize)
                                            .cloned()
                                    })
                                    .unwrap_or_default(),
                            };
                            for (k, v) in words.iter().take(*n as usize).enumerate() {
                                params.push((narrow(coeff_next + k as u32), Q5_23::from_f64(*v)));
                            }
                            block += 1;
                            coeff_next += u32::from(*n);
                        }
                    }
                }
                let label = || format!("{} (cell {})", cell.cell_type, cell.id);
                let pin_net = cell_pin_nets(ic, cell, tmpl)?;
                // Each symbol's address comes from its FIRST declaration (as in the assembler).
                // Does declaration `slot` of this cell own net `ni` (see `net_owners`)?
                let owns = |ni: usize, slot: usize| {
                    owners.get(&ni) == Some(&NetOwner { cell: cell.id, slot: Some(slot) })
                };
                let mut sym_addr: HashMap<Sym, Addr> = HashMap::new();
                let mut i = 0;
                while i < tmpl.data.len() {
                    let slot = &tmpl.data[i];
                    // A shift-register block ending in this cell's declaration of a net: if another
                    // block owns that net, every entry aliases the owner's (aligned at the net end);
                    // if this one owns it, its words are the net's delay line.
                    let net_block = slot.block.and_then(|(b, _)| {
                        let last = block_last(tmpl, b);
                        let s = tmpl.data[last].pin?;
                        let ni = *pin_net.get(&s.pin)?;
                        (s == Sym::net(s.pin)
                            && !sym_addr.contains_key(&s)
                            && net_decl(tmpl, s.pin)?.0 == last)
                            .then_some((last, ni))
                    });
                    if let Some((last, ni)) = net_block {
                        let mine = owns(ni, last);
                        let mut words = Vec::new();
                        for (j, e) in tmpl.data.iter().enumerate().take(last + 1).skip(i) {
                            let a = if mine {
                                let a = alloc_data(&mut data_next, e.reserve.max(1));
                                words.push(a);
                                Addr::Fixed(a)
                            } else {
                                Addr::Block(ni, last - j)
                            };
                            match (e.pin, a) {
                                (Some(p), a) => {
                                    sym_addr.entry(p).or_insert(a);
                                }
                                (None, Addr::Fixed(v)) => {
                                    sym.data.insert(sym_key(&e.name, inst), v);
                                }
                                (None, a) => aliased.push((sym_key(&e.name, inst), a)),
                            }
                        }
                        if mine {
                            net_addr.insert(ni, *words.last().expect("block has entries"));
                            block_addrs.insert(ni, words);
                        }
                        i = last + 1;
                        continue;
                    }
                    let this = i;
                    i += 1;
                    if slot.reserve > 0 {
                        alloc_data(&mut data_next, slot.reserve);
                        continue;
                    }
                    let Some(s) = slot.pin else {
                        sym.data.insert(sym_key(&slot.name, inst), alloc_data(&mut data_next, 1));
                        continue;
                    };
                    if sym_addr.contains_key(&s) {
                        continue;
                    }
                    let net = pin_net.get(&s.pin).copied();
                    let elsewhere = net.is_some_and(|ni| owners.contains_key(&ni) && !owns(ni, this));
                    let a = match (s.pin, s.out) {
                        // Plain input left unconnected: its name is linked to nothing, so its
                        // declaration allocates a fresh (never written) slot like any local —
                        // SigmaStudio compiles open inputs this way (oracle: cells_grown_unwired/).
                        (PinId::In(_), false) if net.is_none() => {
                            let a = alloc_data(&mut data_next, 1);
                            Addr::Fixed(a)
                        }
                        // This declaration owns the net (e.g. it precedes the net's source).
                        (PinId::In(_), false) if !elsewhere => {
                            let a = alloc_data(&mut data_next, 1);
                            net_addr.insert(net.expect("connected"), a);
                            Addr::Fixed(a)
                        }
                        // Reads the address the net's owner allocated (now or later in the walk).
                        (PinId::In(_), false) => {
                            bare_input_addr(&pin_net, &net_addr, &owners, s.pin, &tmpl.layout, &label)?
                        }
                        (PinId::Out(_), true) => {
                            output_addr(elsewhere, &pin_net, s.pin, &mut data_next, &mut net_addr)
                        }
                        // Cross-suffix name (an input pin's `_out`, an output pin's `_in`): a symbol
                        // of its own. It is the net only if an upstream catalog cell already declared
                        // that name (its output); otherwise this declaration allocates a fresh slot
                        // (LoudnessLHExtAlg's stray `#define_data <in1>_out` — oracle-confirmed).
                        (PinId::In(_), true) => match upstream_net_addr(ic, &pin_net, &net_addr, s.pin) {
                            Some(a) => Addr::Fixed(a),
                            None => {
                                let a = alloc_data(&mut data_next, 1);
                                Addr::Fixed(a)
                            }
                        },
                        (PinId::Out(_), false) => {
                            let a = alloc_data(&mut data_next, 1);
                            Addr::Fixed(a)
                        }
                    };
                    sym_addr.insert(s, a);
                }
                // Symbols the body uses without declaring them. An undeclared output is allocated
                // right after the cell's declared data, in first-use order (LoudnessLHExtAlg writes
                // its never-declared output there — oracle-confirmed); an input reads its net.
                for s in tmpl.process.iter().flat_map(|l| line_syms(l)) {
                    if sym_addr.contains_key(&s) {
                        continue;
                    }
                    let a = match (s.pin, s.out) {
                        (PinId::Out(_), true) => {
                            let at = undeclared_outputs(tmpl)
                                .iter()
                                .position(|&u| u == s)
                                .map(|k| tmpl.data.len() + k);
                            let elsewhere = pin_net.get(&s.pin).is_some_and(|&ni| {
                                owners.contains_key(&ni) && !at.is_some_and(|slot| owns(ni, slot))
                            });
                            output_addr(elsewhere, &pin_net, s.pin, &mut data_next, &mut net_addr)
                        }
                        (PinId::In(_), _) => {
                            bare_input_addr(&pin_net, &net_addr, &owners, s.pin, &tmpl.layout, &label)?
                        }
                        (PinId::Out(_), false) => {
                            return Err(format!(
                                "{}: body reads the input-side name of output P{} without declaring it",
                                label(),
                                pin_number(&tmpl.layout, s.pin)
                            ))
                        }
                    };
                    sym_addr.insert(s, a);
                }
                cell_sym.insert(cell.id, (sym, sym_addr));
            }
        }
        cell_cost.push(CellCost {
            cell: cell.id,
            instructions: 0,
            data: narrow(data_next - data0),
            coeffs: narrow(coeff_next - coeff0),
        });
        inst += 1;
    }
    // A reservation (`#auto = auto + N`, e.g. a delay line) can run past the end without any symbol
    // landing there; SigmaStudio's UI caps the delay at the free space, so reject it here.
    if coeff_next > u32::from(asm::PARAM_RAM_SIZE) {
        return Err(format!(
            "the design needs {coeff_next} words of parameter RAM; the ADAU1701 has {}",
            asm::PARAM_RAM_SIZE
        ));
    }
    if data_next > u32::from(asm::DATA_RAM_SIZE) {
        return Err(format!(
            "the design needs {data_next} words of data RAM; the ADAU1701 has {} words of data RAM",
            asm::DATA_RAM_SIZE
        ));
    }
    let (data_next, coeff_next) = (narrow(data_next), narrow(coeff_next));

    // Resolve every deferred address now that all net owners are allocated.
    let resolve = |a: &Addr| -> Result<u16, String> {
        Ok(match a {
            Addr::Fixed(v) => *v,
            Addr::Net(ni) => *net_addr.get(ni).ok_or_else(|| format!("net {ni} never allocated"))?,
            Addr::Block(ni, k) => {
                let words =
                    block_addrs.get(ni).ok_or_else(|| format!("net {ni} has no owning delay line"))?;
                *words
                    .iter()
                    .rev()
                    .nth(*k)
                    .ok_or_else(|| format!("net {ni}: delay line shorter than its alias"))?
            }
        })
    };
    let aliased: Vec<(String, u16)> =
        aliased.iter().map(|(name, a)| Ok((name.clone(), resolve(a)?))).collect::<Result<_, String>>()?;

    // ---- Pass 2: emission ----
    let mut lines: Vec<String> = Vec::new();
    let mut readback: Vec<ReadbackPoint> = Vec::new();
    for (k, cell) in ic.cells.iter().enumerate() {
        let lines0 = lines.len();
        match &cell.boundary {
            Some(Boundary::In { .. }) => {
                for t in &in_targets[&cell.id] {
                    let addr = resolve(t)?;
                    lines.push("nop".into());
                    lines.push(format!("data[{addr}] = ser_port"));
                }
            }
            Some(Boundary::Out { digout }) => {
                // route each wired input to the DAC channel
                for (ni, _) in input_nets(ic, cell.id) {
                    let src =
                        *net_addr.get(&ni).ok_or_else(|| format!("IC-out input net {ni} unresolved"))?;
                    lines.push(format!("accum0 = 0 + coeff[2_POW_P0]*data[{src}]"));
                    lines.push(format!("digout[{digout}] = accum0"));
                }
            }
            None => {
                let (_sym, pin_refs) = &cell_sym[&cell.id];
                let pin_addrs: HashMap<Sym, u16> =
                    pin_refs.iter().map(|(&p, a)| Ok((p, resolve(a)?))).collect::<Result<_, String>>()?;
                let inst_n = k as u32 + 1; // = the allocation pass's numbering (position, not id)
                                           // Record live-readback taps for this cell's readback-capable output pins: output
                                           // pin `p` (1-based output ordinal) is `Out(p-1)` — a param-RAM address readable
                                           // over the control port.
                                           // A cell marked `tap` (e.g. an editor-generated selector lookup) reads back its first
                                           // output as a 28.0 index.
                if cell.tap {
                    if let Some(&addr) = pin_addrs.get(&Sym::net(PinId::Out(0))) {
                        let ord = cell_ord.get(&cell.id).copied().unwrap_or(0);
                        readback.push(ReadbackPoint {
                            label: format!("{}{ord} Index", cell.cell_type),
                            cell_id: cell.id,
                            cell_type: cell.cell_type.clone(),
                            pin: 1,
                            addr,
                            kind: ReadbackKind::Index,
                        });
                    }
                }
                if let Some(specs) = readback_out_pins(&cell.cell_type) {
                    let ord = cell_ord.get(&cell.id).copied().unwrap_or(0);
                    for &(pin, tag, kind) in specs {
                        if let Some(&addr) = pin_addrs.get(&Sym::net(PinId::Out(pin - 1))) {
                            readback.push(ReadbackPoint {
                                label: format!("{}{ord} {tag}", cell.cell_type),
                                cell_id: cell.id,
                                cell_type: cell.cell_type.clone(),
                                pin,
                                addr,
                                kind,
                            });
                        }
                    }
                }
                let tmpl = &tmpls[&cell.id];
                let local = Localizer::new(&instance_local_names(tmpl), inst_n);
                for pl in &tmpl.process {
                    let pl = local.line(pl);
                    lines.push(subst_pins(&expand_inst(&pl, inst_n), &pin_addrs)?);
                }
            }
        }
        cell_cost[k].instructions = (lines.len() - lines0) as u16;
    }

    // Re-resolve every cell's SymTab together for the flat assemble (coeff/data names are unique
    // per instance, so a merged table is unambiguous).
    let mut merged = SymTab::with_constants();
    for (sym, _) in cell_sym.values() {
        for (k, v) in &sym.coeff {
            merged.coeff.insert(k.clone(), *v);
        }
        for (k, v) in &sym.data {
            merged.data.insert(k.clone(), *v);
        }
    }
    for (k, v) in &aliased {
        merged.data.insert(k.clone(), *v);
    }
    let nops_removed =
        if elide_nops { elide_redundant_nops(ic, &mut lines, &mut cell_cost, &merged)? } else { 0 };
    let refs: Vec<&str> = lines.iter().map(|s| s.as_str()).collect();
    let program = asm::assemble(&refs, &merged)?;
    // Sigma100Compiler saturates every data address it assigns at the 2048-word data RAM. The
    // fixed RAM constants (one/zero/xreg/…) and output registers live far above that range.
    let overflow = cell_sym
        .values()
        .flat_map(|(s, _)| s.data.values().copied())
        .chain(program.iter().map(|&w| crate::word::Word::decode(w).data_addr))
        .filter(|&a| (asm::DATA_RAM_SIZE..crate::asm::RAM_CONST_START).contains(&a))
        .max();
    if let Some(a) = overflow {
        return Err(format!(
            "the design needs data RAM address {a}; the ADAU1701 has {} words of data RAM",
            asm::DATA_RAM_SIZE
        ));
    }
    // Sigma100Compiler's `PipeLineViolations` rejects a program that breaks a pipeline rule, over
    // the instructions it assembled (not the padding); so do we. Every SigmaStudio-compiled program
    // is clean, and so is everything this compiler and the optimiser generate around SigmaStudio's
    // cell code (see the `hazard` tests), so this fires exactly where SigmaStudio fails too. With
    // NOPs elided it is also the re-check of the elision (clean by construction).
    let hazards = crate::hazard::check(&program[..lines.len()]);
    if !hazards.is_empty() {
        return Err(hazard_error(ic, &cell_cost, &hazards));
    }
    Ok((
        CompiledProgram {
            program,
            spi_map,
            params,
            data_used: data_next,
            coeff_used: coeff_next,
            readback,
            cell_cost,
        },
        nops_removed,
    ))
}

/// Delete the NOPs of the emitted program that no pipeline rule needs (`hazard::redundant_nops`),
/// keeping each cell's instruction count in step. Returns how many went.
///
/// The IC input's `nop` before each `data[a] = ser_port` is kept: no rule needs it in our corpus,
/// but it is part of SigmaStudio's fixed input framing (`ICSigma100In`), not of any cell's code,
/// and what it is for (serial-port timing?) isn't known; at one word per input channel it is cheap
/// to leave alone until a board says otherwise.
fn elide_redundant_nops(
    ic: &Ic,
    lines: &mut Vec<String>,
    cell_cost: &mut [CellCost],
    sym: &SymTab,
) -> Result<usize, String> {
    let words: Vec<u64> = lines
        .iter()
        .enumerate()
        .map(|(i, l)| asm::encode_line(l, sym).map_err(|e| format!("line {i} (`{l}`): {e}")))
        .collect::<Result<_, _>>()?;
    // Which cell emitted each line (cells are emitted in `ic.cells` order).
    let owner: Vec<usize> = cell_cost
        .iter()
        .enumerate()
        .flat_map(|(k, c)| std::iter::repeat_n(k, c.instructions as usize))
        .collect();
    debug_assert_eq!(owner.len(), lines.len());
    let input =
        |i: usize| owner.get(i).is_some_and(|&k| matches!(ic.cells[k].boundary, Some(Boundary::In { .. })));
    let gone = crate::hazard::redundant_nops(&words, input);
    for &i in &gone {
        cell_cost[owner[i]].instructions -= 1;
    }
    let mut next = gone.iter().copied().peekable();
    let mut i = 0;
    lines.retain(|_| {
        let drop = next.next_if_eq(&i).is_some();
        i += 1;
        !drop
    });
    Ok(gone.len())
}

/// The compile error for a program with pipeline hazards, naming the cell each flagged word
/// belongs to (cells are emitted in `ic.cells` order, `cell_cost` holds their lengths).
fn hazard_error(ic: &Ic, cell_cost: &[CellCost], hazards: &[crate::hazard::Violation]) -> String {
    let owner = |word: usize| {
        let mut end = 0usize;
        for (cell, cost) in ic.cells.iter().zip(cell_cost) {
            end += cost.instructions as usize;
            if word < end {
                return format!("{} (cell {})", cell.cell_type, cell.id);
            }
        }
        "?".to_string()
    };
    let mut msg = String::from(
        "the program breaks the ADAU1701 pipeline rules (SigmaStudio refuses to compile it too):",
    );
    for v in hazards {
        let (a, b) = (owner(v.earlier), owner(v.index));
        let cells = if a == b { a } else { format!("{a} → {b}") };
        msg.push_str(&format!("\n  {cells}: {v}"));
    }
    msg
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schematic::{Boundary, Ic, PinRef};

    fn real(name: &str) -> Vec<u64> {
        crate::re_testdata::program_words(&format!("{name}.dat"))
    }
    fn biq_words() -> Vec<u64> {
        real("biq")
    }

    /// The one-pass localizer rewrites exactly what a whole-word replace of each name in turn does.
    #[test]
    fn localizer_matches_per_name_replace() {
        let names = ["currentvalue", "output1", "x.y", "a"];
        let loc = Localizer::new(&names, 7);
        for line in [
            "acc0 = currentvalue * currentvalue_zm1",
            "data[output1] = accum0; x.y = a+a_b+ba(a)",
            "currentvalue_@inst = output1@pin_O0o",
            "",
            "é a ü",
        ] {
            let slow = names.iter().fold(line.to_string(), |l, n| replace_word(&l, n, &sym_key(n, 7)));
            assert_eq!(loc.line(line), slow, "{line}");
        }
    }

    /// Compare a compiled program against a real sample, reporting the first differing word.
    fn assert_byte_exact(prog: &[u64], sample: &str) {
        let want = real(sample);
        assert_eq!(prog.len(), want.len(), "{sample}: program length");
        if let Some(i) = prog.iter().zip(&want).position(|(a, b)| a != b) {
            panic!("{sample}: first mismatch at word {i}\n got: {:010X}\nwant: {:010X}\n got ir: {}\nwant ir: {}",
                prog[i], want[i], asm::disassemble_word(prog[i]), asm::disassemble_word(want[i]));
        }
    }

    /// Compile, assert program byte-exact, and assert the generated spi_map matches the sample's
    /// real spi_map.dat byte-exact.
    fn check(ic: &Ic, sample: &str) -> CompiledProgram {
        let c = compile_ic(ic).unwrap();
        assert_byte_exact(&c.program, sample);
        assert_eq!(c.spi_map, real_spi_map(sample), "{sample}: spi_map layout mismatch");
        c
    }

    /// Read a sample's real spi_map.dat as ordered (name, address) pairs.
    fn real_spi_map(sample: &str) -> Vec<(String, u16)> {
        crate::re_testdata::spi_map(&format!("spi_map/{sample}.dat"))
    }

    /// Generating EQ1940Single from its template, with the data base (4) and coeff base (0) that
    /// biq used, reproduces biq's biquad block (words 10..=19) BYTE-EXACT. This validates the
    /// full schematic→IR→assemble path for a cell body.
    #[test]
    #[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
    fn eq1940single_body_matches_biq_byte_exact() {
        let c = compile_cell("EQ1940Single", 1, /*data_base*/ 4, /*coeff_idx_base*/ 0).unwrap();
        let biq = biq_words();
        let expected = &biq[10..=19]; // 7 MACs + nop + 2 stores
        assert_eq!(c.words.len(), expected.len(), "instruction count");
        for (i, (&got, &want)) in c.words.iter().zip(expected).enumerate() {
            assert_eq!(got, want, "\nword {i}\n got: {got:010X}\nwant: {want:010X}");
        }
        // spi_map: 5 biquad coeffs at indices 0..4 (== biq spi_map.dat).
        let idxs: Vec<u16> = c.spi_map.iter().map(|(_, a)| *a).collect();
        assert_eq!(idxs, vec![0, 1, 2, 3, 4]);
        assert_eq!(c.spi_map[0].0, "0B1");
        assert_eq!(c.next_data, 13); // used 4..=12
    }

    /// Build the biq schematic (In → EQ1940Single → Out, single channel) and compile the whole
    /// IC. The resulting 1024-word program must equal adau-editor-re `testdata/biq.dat` BYTE-EXACT.
    #[test]
    #[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
    fn biq_full_ic_matches_byte_exact() {
        let mut ic = Ic::new();
        let ic_in = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 5 });
        let eq = ic.add("EQ1940Single", vec![]);
        let ic_out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 9 });
        // In.P5 → EQ.P1_in  (net 0);  EQ.P2_out → Out.P1_in (net 1)
        ic.connect(PinRef { cell: ic_in, pin: 5 }, PinRef { cell: eq, pin: 1 });
        ic.connect(PinRef { cell: eq, pin: 2 }, PinRef { cell: ic_out, pin: 1 });

        let c = compile_ic(&ic).unwrap();
        assert_byte_exact(&c.program, "biq");
        assert_eq!(c.program, biq_words(), "full 1024-word program byte-exact vs biq.dat");
        // spi_map: 5 EQ coeffs, instance @inst=2, schematic label EQ1940Single1.
        assert_eq!(
            c.spi_map,
            vec![
                ("EQ1940Single10B1_2".into(), 0),
                ("EQ1940Single11B1_2".into(), 1),
                ("EQ1940Single12B1_2".into(), 2),
                ("EQ1940Single11A1_2".into(), 3),
                ("EQ1940Single12A1_2".into(), 4)
            ]
        );
        assert_eq!(c.data_used, 13);
    }

    /// dk_filter (In → FistOrderSingle → Out): same shift-register ownership path as biq but a
    /// different serial channel count (10) and DAC channel (11). Byte-exact.
    #[test]
    #[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
    fn dk_filter_full_ic_matches_byte_exact() {
        let mut ic = Ic::new();
        let ic_in = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 10 });
        let filt = ic.add("FistOrderSingle", vec![]);
        let ic_out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 11 });
        ic.connect(PinRef { cell: ic_in, pin: 5 }, PinRef { cell: filt, pin: 1 });
        ic.connect(PinRef { cell: filt, pin: 2 }, PinRef { cell: ic_out, pin: 1 });
        check(&ic, "dk_filter");
    }

    /// dk_mult_dc (In → MultAlg ← DCInpAlg → Out): exercises the BARE-`_in` (producer-owned)
    /// path, a two-input cell, and a DC-constant source cell. Byte-exact.
    #[test]
    #[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
    fn dk_mult_dc_full_ic_matches_byte_exact() {
        let mut ic = Ic::new();
        let ic_in = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 10 });
        let dc = ic.add("DCInpAlg", vec![]);
        let mult = ic.add("MultAlg", vec![]);
        let ic_out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 11 });
        // netlist order In(0) DCInp(1) Mult(2) Out(3); In.P1→Mult.P1_in, DCInp.P1→Mult.P2_in
        ic.connect(PinRef { cell: ic_in, pin: 1 }, PinRef { cell: mult, pin: 1 });
        ic.connect(PinRef { cell: dc, pin: 1 }, PinRef { cell: mult, pin: 2 });
        ic.connect(PinRef { cell: mult, pin: 3 }, PinRef { cell: ic_out, pin: 1 });
        check(&ic, "dk_mult_dc");
    }

    /// gain_biquad (In → Gain1940AlgNS → EQ1940Single → Out): a real 2-cell chain. Exercises the
    /// forward `_out` net-linking (Gain's bare `_out` shares EQ's shift-register `_in` slot) and
    /// coeff allocation continuing across cells (Gain=0, EQ=1..5). Byte-exact.
    #[test]
    #[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
    fn gain_biquad_full_ic_matches_byte_exact() {
        let mut ic = Ic::new();
        let ic_in = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
        let gain = ic.add("Gain1940AlgNS", vec![]);
        let eq = ic.add("EQ1940Single", vec![]);
        let ic_out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 9 });
        ic.connect(PinRef { cell: ic_in, pin: 1 }, PinRef { cell: gain, pin: 1 });
        ic.connect(PinRef { cell: gain, pin: 2 }, PinRef { cell: eq, pin: 1 });
        ic.connect(PinRef { cell: eq, pin: 2 }, PinRef { cell: ic_out, pin: 1 });
        check(&ic, "gain_biquad");
    }

    /// Route A: cell coeff values flow through the 5.23 codec into the param RAM at their spi_map
    /// addresses. (No real spi_params.dat exists for these samples, so this validates the
    /// mechanical path — codec correctness itself is proven vs the real EEPROM in `fixed.rs`.)
    #[test]
    fn param_ram_encodes_coeffs_route_a() {
        let mut ic = Ic::new();
        let ic_in = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 5 });
        // EQ coeffs in spi_map order: 0B1,1B1,2B1,1A1,2A1.
        let coeffs = vec![0.986212, -1.972424, 1.972234, 1.0, -1.0];
        let eq = ic.add("EQ1940Single", coeffs.clone());
        let ic_out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 9 });
        ic.connect(PinRef { cell: ic_in, pin: 5 }, PinRef { cell: eq, pin: 1 });
        ic.connect(PinRef { cell: eq, pin: 2 }, PinRef { cell: ic_out, pin: 1 });

        let c = compile_ic(&ic).unwrap();
        // Each param sits at its spi_map address, encoded 5.23.
        assert_eq!(c.params.len(), 5);
        for (i, &val) in coeffs.iter().enumerate() {
            assert_eq!(c.params[i], (i as u16, Q5_23::from_f64(val)), "param {i}");
        }
        // Dense param RAM: addresses 0..4 populated, rest zero.
        let ram = c.param_ram_words(1024);
        assert_eq!(ram[0], Q5_23::from_f64(0.986212).to_be_bytes());
        assert_eq!(ram[3], Q5_23::ONE.to_be_bytes()); // 1.0 -> 0x00800000
        assert_eq!(ram[4], Q5_23::from_f64(-1.0).to_be_bytes()); // -1.0 -> 0x0F800000
        assert_eq!(ram[5], [0, 0, 0, 0]); // unused slot
    }

    /// Program words are unaffected by param values (Route A writes RAM, not code): the EQ with
    /// real coefficients still compiles to biq's program.
    #[test]
    #[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
    fn param_ram_route_a_program_stays_byte_exact() {
        let mut ic = Ic::new();
        let ic_in = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 5 });
        let eq = ic.add("EQ1940Single", vec![0.986212, -1.972424, 1.972234, 1.0, -1.0]);
        let ic_out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 9 });
        ic.connect(PinRef { cell: ic_in, pin: 5 }, PinRef { cell: eq, pin: 1 });
        ic.connect(PinRef { cell: eq, pin: 2 }, PinRef { cell: ic_out, pin: 1 });
        assert_byte_exact(&compile_ic(&ic).unwrap().program, "biq");
    }

    /// Live tuning: two compiles differing in ONE coeff value have the same program+layout, and the
    /// param-diff is EXACTLY the one changed word (address + new 5.23 encoding). This is the unit a
    /// live parameter push writes to the running DSP (no full re-download).
    #[test]
    fn param_diff_only_changed_words() {
        let build = |coeffs: Vec<f64>| {
            let mut ic = Ic::new();
            let ic_in = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 5 });
            let eq = ic.add("EQ1940Single", coeffs);
            let ic_out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 9 });
            ic.connect(PinRef { cell: ic_in, pin: 5 }, PinRef { cell: eq, pin: 1 });
            ic.connect(PinRef { cell: eq, pin: 2 }, PinRef { cell: ic_out, pin: 1 });
            compile_ic(&ic).unwrap()
        };
        let base = vec![0.986212, -1.972424, 1.972234, 1.0, -1.0];
        let prev = build(base.clone());
        // Change only the 3rd coeff (index 2, spi_map addr 2 = "2B1").
        let mut edited = base.clone();
        edited[2] = 1.5;
        let now = build(edited);

        // Same program image + spi_map layout → a live push is valid (not a full download).
        assert!(now.same_layout(&prev), "only a coeff value changed — layout must match");
        // The diff is exactly the one changed word.
        let diff = now.param_diff(&prev);
        assert_eq!(diff, vec![(2u16, Q5_23::from_f64(1.5).to_be_bytes())]);
        // No change → empty diff (idempotent push).
        assert!(now.param_diff(&now).is_empty());
        // A full recompile of the same design also yields an empty diff.
        let now2 = build(vec![0.986212, -1.972424, 1.5, 1.0, -1.0]);
        assert!(now.param_diff(&now2).is_empty());
    }

    /// A topology change (adding a cell) makes `same_layout` false, so the caller falls back to a
    /// full download rather than a param push.
    #[test]
    fn same_layout_false_on_topology_change() {
        let mut a = Ic::new();
        let a_in = a.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
        let a_eq = a.add("EQ1940Single", vec![]);
        let a_out = a.add_boundary("ICSigma100Out", Boundary::Out { digout: 9 });
        a.connect(PinRef { cell: a_in, pin: 1 }, PinRef { cell: a_eq, pin: 1 });
        a.connect(PinRef { cell: a_eq, pin: 2 }, PinRef { cell: a_out, pin: 1 });
        let pa = compile_ic(&a).unwrap();

        // Same design plus a Gain cell in front → different program AND spi_map.
        let mut b = Ic::new();
        let b_in = b.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
        let gain = b.add("Gain1940AlgNS", vec![]);
        let b_eq = b.add("EQ1940Single", vec![]);
        let b_out = b.add_boundary("ICSigma100Out", Boundary::Out { digout: 9 });
        b.connect(PinRef { cell: b_in, pin: 1 }, PinRef { cell: gain, pin: 1 });
        b.connect(PinRef { cell: gain, pin: 2 }, PinRef { cell: b_eq, pin: 1 });
        b.connect(PinRef { cell: b_eq, pin: 2 }, PinRef { cell: b_out, pin: 1 });
        let pb = compile_ic(&b).unwrap();

        assert!(!pa.same_layout(&pb), "adding a cell must change program/layout");
    }

    /// The synthetic Auxiliary-ADC-input source compiles (reads AUX_ADC_ch into its `_out`) and
    /// exposes a readback tap, so a pot can be metered live.
    #[test]
    fn aux_adc_input_compiles_and_meters() {
        let mut ic = Ic::new();
        // Channel 2 → coeff[AUX_ADC_2] = 1559.
        let aux = ic.add(AUX_ADC_INPUT_CLASS, vec![2.0]);
        let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
        ic.connect(PinRef { cell: aux, pin: 1 }, PinRef { cell: out, pin: 1 });
        let c = compile_ic(&ic).unwrap();
        // A readback point exists for the aux-ADC output.
        assert!(
            c.readback.iter().any(|r| r.cell_type == AUX_ADC_INPUT_CLASS),
            "aux-ADC input should produce a readback tap"
        );
        // Its read-back address is in the control-port-readable param region.
        assert!(c.readback.iter().all(|r| r.addr < 1024));
        // The program actually references coeff[AUX_ADC_2] (1559).
        use crate::word::Word;
        assert!(
            c.program.iter().map(|&w| Word::decode(w)).any(|w| w.coeff_addr == 1559),
            "program should read AUX_ADC_2 (coeff 1559)"
        );
    }

    /// `matches_device_program` recognises our own program image in a program-RAM read-back, and
    /// rejects a different program — the basis for "is the current graph already flashed?".
    #[test]
    fn matches_device_program_identifies_our_image() {
        let mut a = Ic::new();
        let a_in = a.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
        let a_eq = a.add("EQ1940Single", vec![]);
        let a_out = a.add_boundary("ICSigma100Out", Boundary::Out { digout: 9 });
        a.connect(PinRef { cell: a_in, pin: 1 }, PinRef { cell: a_eq, pin: 1 });
        a.connect(PinRef { cell: a_eq, pin: 2 }, PinRef { cell: a_out, pin: 1 });
        let pa = compile_ic(&a).unwrap();

        // A faithful read-back of our own program → match.
        let readback = pa.program_words_5b();
        assert!(pa.matches_device_program(&readback), "should match its own program image");

        // A different program (extra Gain cell) → no match.
        let mut b = Ic::new();
        let b_in = b.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
        let gain = b.add("Gain1940AlgNS", vec![]);
        let b_eq = b.add("EQ1940Single", vec![]);
        let b_out = b.add_boundary("ICSigma100Out", Boundary::Out { digout: 9 });
        b.connect(PinRef { cell: b_in, pin: 1 }, PinRef { cell: gain, pin: 1 });
        b.connect(PinRef { cell: gain, pin: 2 }, PinRef { cell: b_eq, pin: 1 });
        b.connect(PinRef { cell: b_eq, pin: 2 }, PinRef { cell: b_out, pin: 1 });
        let pb = compile_ic(&b).unwrap();
        assert!(!pa.matches_device_program(&pb.program_words_5b()), "a different program must not match");

        // A truncated read-back can't be trusted → no match.
        assert!(!pa.matches_device_program(&readback[..readback.len() - 1]));
    }

    fn exporter_biq() -> CompiledProgram {
        let mut ic = Ic::new();
        let ic_in = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 5 });
        let eq = ic.add("EQ1940Single", vec![0.986212, -1.972424, 1.972234, 1.0, -1.0]);
        let ic_out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 9 });
        ic.connect(PinRef { cell: ic_in, pin: 5 }, PinRef { cell: eq, pin: 1 });
        ic.connect(PinRef { cell: eq, pin: 2 }, PinRef { cell: ic_out, pin: 1 });
        compile_ic(&ic).unwrap()
    }

    /// The full-project exporter: `program_data_dat()` must reproduce the real biq.dat TEXT file
    /// byte-for-byte.
    #[test]
    #[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
    fn exporter_program_data_matches_biq() {
        let real_text = crate::re_testdata::read_string("biq.dat");
        assert_eq!(exporter_biq().program_data_dat(), real_text, "program_data.dat text not byte-exact");
    }

    /// The self-boot image carries well-formed param + program blocks.
    #[test]
    fn exporter_boot_image() {
        let c = exporter_biq();

        // Self-boot image: [0x01][len][addr=param 0x000000] ... then a program block at 0x000400.
        let img = c.boot_image(c.coeff_used as usize);
        assert_eq!(img[0], 0x01);
        let param_len = u16::from_be_bytes([img[1], img[2]]) as usize; // 3 + data
        assert_eq!(u32::from_be_bytes([0, img[3], img[4], img[5]]), crate::download::addr::PARAM_RAM);
        assert_eq!(param_len, 3 + c.coeff_used as usize * 4);
        // program block header follows the param block (6-byte header + data each).
        let prog_hdr = 6 + (param_len - 3);
        assert_eq!(img[prog_hdr], 0x01);
        assert_eq!(
            u32::from_be_bytes([0, img[prog_hdr + 3], img[prog_hdr + 4], img[prog_hdr + 5]]),
            crate::download::addr::PROGRAM_RAM
        );
        // first program word (nop = ...01) is 5 bytes ending 0x01.
        assert_eq!(&img[prog_hdr + 6..prog_hdr + 11], &[0, 0, 0, 0, 1]);
    }

    /// `boot_image_with` prepends the core-STOP, then RAM, then the register block, then core-RUN
    /// last — the SigmaStudio configure+start sequence. `emit_registers=false` == the old image.
    #[test]
    fn boot_image_with_registers_wraps_ram_with_core_toggle() {
        use crate::hardware::{HardwareConfig, CORE_RUN, CORE_STOP};
        let mut ic = Ic::new();
        let ic_in = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 5 });
        let eq = ic.add("EQ1940Single", vec![0.986212, -1.972424, 1.972234, 1.0, -1.0]);
        let ic_out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 9 });
        ic.connect(PinRef { cell: ic_in, pin: 5 }, PinRef { cell: eq, pin: 1 });
        ic.connect(PinRef { cell: eq, pin: 2 }, PinRef { cell: ic_out, pin: 1 });
        let c = compile_ic(&ic).unwrap();

        // Opt-out is byte-identical to the historical image.
        let off = HardwareConfig::default().with_emit_registers(false);
        assert_eq!(c.boot_image_with(c.coeff_used as usize, &off), c.boot_image(c.coeff_used as usize));

        // Full image blocks, in order.
        let img = c.boot_image_with(c.coeff_used as usize, &HardwareConfig::default());
        let blocks = crate::download::decode_blocks(&img).unwrap();
        // First block: core STOP.
        assert_eq!(blocks[0].address, 0x081C);
        assert_eq!(blocks[0].data, (CORE_STOP as u16).to_be_bytes());
        // Then param RAM, then program RAM.
        assert_eq!(blocks[1].address, crate::download::addr::PARAM_RAM);
        assert_eq!(blocks[2].address, crate::download::addr::PROGRAM_RAM);
        // Then the 12 config registers 0x081C..=0x0827.
        let cfg: Vec<u32> = blocks[3..3 + 12].iter().map(|b| b.address).collect();
        assert_eq!(cfg, (0x081Cu32..=0x0827).collect::<Vec<_>>());
        // Last block: core RUN.
        let last = blocks.last().unwrap();
        assert_eq!(last.address, 0x081C);
        assert_eq!(last.data, (CORE_RUN as u16).to_be_bytes());
    }

    // ------------------------------------------------------------------------------------------
    // Crossover (CrossoverFilter2WayAlgSP) — functional validation. There is no standalone
    // crossover program oracle in the archive, so we assert: (1) a well-formed 1024-word program
    // compiles with no assembler panic; (2) the spi_map coeff names + order match the design's
    // `coeff_layout`; (3) the encoded param values equal the design's 5.23-quantized coeffs;
    // (4) every crossover word disassembles and round-trips. Coeff VALUES themselves are proven
    // byte-exact vs the 2.1 reference board's EEPROM in `filter.rs`.
    // ------------------------------------------------------------------------------------------

    /// Build In -> CrossoverFilter2WayAlgSP -> {DAC0 (low), DAC1 (high)} and compile it.
    fn crossover_ic(design: crate::filter::CrossoverDesign) -> (Ic, u32) {
        let mut ic = Ic::new();
        let ic_in = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
        let xo = ic.add_crossover("CrossoverFilter2WayAlgSP", design);
        let low_out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 }); // DAC0
        let high_out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 9 }); // DAC1
                                                                                      // In.P1 -> Xover.P1 (input) ; Xover.P2 (low out) -> DAC0 ; Xover.P3 (high out) -> DAC1
        ic.connect(PinRef { cell: ic_in, pin: 1 }, PinRef { cell: xo, pin: 1 });
        ic.connect(PinRef { cell: xo, pin: 2 }, PinRef { cell: low_out, pin: 1 });
        ic.connect(PinRef { cell: xo, pin: 3 }, PinRef { cell: high_out, pin: 1 });
        (ic, xo)
    }

    #[test]
    fn crossover_2way_sp_compiles_well_formed() {
        let design = crate::filter::CrossoverDesign::two_way_lr4(150.0, 48_000.0);
        let (ic, _) = crossover_ic(design);
        let c = compile_ic(&ic).unwrap();
        // 1024 NOP-padded words, no assembler panic.
        assert_eq!(c.program.len(), asm::PROGRAM_SIZE);
        // Two DAC routes at the tail → non-trivial program length.
        let non_nop = c.program.iter().filter(|&&w| (w & 0xFF_FFFF_FFFF) != 1).count();
        assert!(non_nop > 20, "expected a substantial crossover program, got {non_nop} ops");
    }

    #[test]
    fn crossover_2way_sp_spi_map_matches_layout() {
        let design = crate::filter::CrossoverDesign::two_way_lr4(150.0, 48_000.0);
        let (ic, _) = crossover_ic(design);
        let c = compile_ic(&ic).unwrap();

        // spi_map coeff base names (strip the "{type}{ord}" prefix and "_{inst}" suffix) must equal
        // the design's coeff_layout names, in order, and land at addresses 0..N-1.
        let layout = design.coeff_layout(None);
        assert_eq!(c.spi_map.len(), layout.len(), "coeff count");
        for (i, ((got_name, got_addr), (want_base, _))) in c.spi_map.iter().zip(&layout).enumerate() {
            assert_eq!(*got_addr, i as u16, "coeff {i} address");
            // got_name = CrossoverFilter2WayAlgSP{ord}{base}_{inst}
            assert!(
                got_name.contains(want_base),
                "coeff {i}: spi_map name {got_name:?} should contain base {want_base:?}"
            );
        }

        // Encoded param VALUES equal the design's 5.23-quantized coeffs, at their spi_map addresses.
        assert_eq!(c.params.len(), layout.len());
        for (i, (_, want_val)) in layout.iter().enumerate() {
            assert_eq!(c.params[i], (i as u16, Q5_23::from_f64(*want_val)), "param {i} value ({want_val})");
        }
    }

    #[test]
    fn crossover_2way_sp_words_roundtrip() {
        let design = crate::filter::CrossoverDesign::two_way_lr4(150.0, 48_000.0);
        let (ic, _) = crossover_ic(design);
        let c = compile_ic(&ic).unwrap();
        // Every used (non-NOP) word disassembles to a non-empty IR line.
        for &w in &c.program {
            let masked = w & 0xFF_FFFF_FFFF;
            if masked == 1 {
                continue;
            } // NOP
            let ir = asm::disassemble_word(w);
            assert!(!ir.is_empty(), "word {w:010X} disassembled to empty IR");
        }
    }

    /// Different filter type (Butterworth-2, 1 section/band → 2 sections total) also compiles and
    /// its coeff layout tracks the design.
    #[test]
    fn crossover_2way_sp_butterworth2_compiles() {
        let design = crate::filter::CrossoverDesign {
            ways: crate::filter::Ways::Two,
            ftype: crate::filter::FilterType::Butterworth2,
            fc_low: 1000.0,
            fc_high: 0.0,
            low_polarity: crate::filter::Polarity::Normal,
            high_polarity: crate::filter::Polarity::Normal,
            fs: 48_000.0,
        };
        let (ic, _) = crossover_ic(design);
        let c = compile_ic(&ic).unwrap();
        assert_eq!(c.program.len(), asm::PROGRAM_SIZE);
        // 1 LowInvert + 2 sections (LP, HP) × 5 = 11 coeffs.
        assert_eq!(c.spi_map.len(), 1 + 2 * 5);
    }

    /// The 2.1 reference factory schematic, rebuilt cell by
    /// cell: In(6 ch) → 72×DCInpAlg → 2× CrossoverFilter2WayAlgDP (LR4 @150 Hz) → AdderAlg(2) of the
    /// two low bands → EQ1940Invert, with four DAC routes. Compiles to the real program_data.dat
    /// BYTE-EXACT (266 instructions, incl. both double-precision crossover bodies) and the real
    /// spi_map.dat.
    fn reference_2_1_ic() -> Ic {
        let xo = || crate::filter::CrossoverDesign::two_way_lr4(150.0, 48_000.0);
        let mut ic = Ic::new();
        let ic_in = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 6 });
        for _ in 0..72 {
            ic.add("DCInpAlg", vec![0.0]);
        }
        let xo1 = ic.add_crossover("CrossoverFilter2WayAlgDP", xo());
        let xo2 = ic.add_crossover("CrossoverFilter2WayAlgDP", xo());
        let adder = ic.add_repeated("AdderAlg", vec![], 2);
        let out3 = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 10 });
        let out4 = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 11 });
        let inv = ic.add("EQ1940Invert", vec![-1.0]);
        let out1 = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
        let out2 = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 9 });
        let p = |cell, pin| PinRef { cell, pin };
        ic.connect(p(ic_in, 5), p(xo1, 1)); // Link0
        ic.connect(p(ic_in, 6), p(xo2, 1)); // Link1
        ic.connect(p(xo1, 2), p(adder, 2)); // Link2 (low)
        ic.connect(p(xo2, 2), p(adder, 3)); // Link3 (low)
        ic.connect(p(xo1, 3), p(out3, 1)); // Link5 (high)
        ic.connect(p(xo2, 3), p(out4, 1)); // Link6 (high)
        ic.connect(p(adder, 1), p(inv, 1)); // Link7
        ic.connect(p(adder, 1), p(out1, 1)); // Link7
        ic.connect(p(inv, 2), p(out2, 1)); // Link4
        ic
    }

    #[test]
    #[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
    fn reference_2_1_dp_crossover_matches_byte_exact() {
        let c = compile_ic(&reference_2_1_ic()).unwrap();
        assert_byte_exact(&c.program, "program_data");
        let want = real_spi_map("factory_board_full");
        if !want.is_empty() {
            assert_eq!(c.spi_map, want, "2.1 reference: spi_map layout mismatch");
        }
        assert_eq!((c.data_used, c.coeff_used), (144, 115), "compiler_output.txt RAM usage");
    }

    /// Both crossovers' 42 param-RAM words (addrs 72..=113) equal the real EEPROM's param block
    /// byte-for-byte (param RAM starts at byte 70 of e2prom.bin, 4 bytes/word).
    #[test]
    #[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
    fn reference_2_1_crossover_params_match_eeprom() {
        let eeprom = crate::re_testdata::read("e2prom.bin");
        let ram = compile_ic(&reference_2_1_ic()).unwrap().param_ram_words(1024);
        for addr in 72..=113usize {
            let want = &eeprom[70 + 4 * addr..70 + 4 * addr + 4];
            assert_eq!(&ram[addr][..], want, "param word {addr}");
        }
    }

    // ------------------------------------------------------------------------------------------
    // Multi-band parametric EQ (synthetic "MultiBandEQ" cell) — functional validation. No oracle
    // exists, so we assert: (1) a well-formed 1024-word program compiles; (2) spi_map has exactly
    // 5·N coeffs in [B0,B1,A1,B2,A2] order per section; (3) encoded param values == each band's
    // 5.23-quantized `to_adau()`; (4) every emitted word disassembles / round-trips.
    // ------------------------------------------------------------------------------------------

    /// Build In -> MultiBandEQ(bands) -> DAC0 and compile it.
    fn multiband_eq_ic(bands: Vec<crate::filter::Biquad>) -> Ic {
        let mut ic = Ic::new();
        let ic_in = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
        let eq = ic.add_multiband_eq("MultiBandEQ", bands);
        let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
        ic.connect(PinRef { cell: ic_in, pin: 1 }, PinRef { cell: eq, pin: 1 });
        ic.connect(PinRef { cell: eq, pin: 2 }, PinRef { cell: out, pin: 1 });
        ic
    }

    /// A representative 3-band EQ: low shelf + peaking + high shelf.
    fn three_band_eq() -> Vec<crate::filter::Biquad> {
        use crate::filter::EqBand;
        crate::filter::eq_design(
            &[
                EqBand::LowShelf { freq: 120.0, gain_db: 4.0, q: 0.707 },
                EqBand::Peaking { freq: 1000.0, gain_db: -6.0, q: 2.0 },
                EqBand::HighShelf { freq: 8000.0, gain_db: 3.0, q: 0.707 },
            ],
            crate::filter::FS_DEFAULT,
        )
    }

    #[test]
    fn multiband_eq_compiles_well_formed() {
        let c = compile_ic(&multiband_eq_ic(three_band_eq())).unwrap();
        assert_eq!(c.program.len(), asm::PROGRAM_SIZE);
        let non_nop = c.program.iter().filter(|&&w| (w & 0xFF_FFFF_FFFF) != 1).count();
        assert!(non_nop > 20, "expected a substantial EQ program, got {non_nop} ops");
    }

    #[test]
    fn multiband_eq_spi_map_and_params_match_bands() {
        let bands = three_band_eq();
        let c = compile_ic(&multiband_eq_ic(bands.clone())).unwrap();
        let layout = crate::filter::eq_coeff_layout(&bands, None);
        // 3 sections × 5 = 15 coeffs.
        assert_eq!(c.spi_map.len(), 15, "coeff count == 5*N");
        assert_eq!(c.params.len(), 15);
        for (i, ((got_name, got_addr), (want_base, want_val))) in c.spi_map.iter().zip(&layout).enumerate() {
            assert_eq!(*got_addr, i as u16, "coeff {i} address in order");
            // spi_map name = MultiBandEQ{ord}{base}_{inst} — must carry the base name.
            assert!(
                got_name.contains(want_base),
                "coeff {i}: {got_name:?} should contain base {want_base:?}"
            );
            // Encoded param VALUE == the band's 5.23-quantized to_adau() coeff.
            assert_eq!(c.params[i], (i as u16, Q5_23::from_f64(*want_val)), "param {i} value ({want_val})");
        }
        // Verify the [B0,B1,A1,B2,A2] order per section explicitly against to_adau().
        for (sec, bq) in bands.iter().enumerate() {
            let a = bq.to_adau();
            for (k, &v) in a.iter().enumerate() {
                assert_eq!(
                    c.params[sec * 5 + k],
                    ((sec * 5 + k) as u16, Q5_23::from_f64(v)),
                    "section {sec} coeff {k}"
                );
            }
        }
    }

    #[test]
    fn multiband_eq_words_roundtrip() {
        let c = compile_ic(&multiband_eq_ic(three_band_eq())).unwrap();
        for &w in &c.program {
            if (w & 0xFF_FFFF_FFFF) == 1 {
                continue;
            } // NOP
            assert!(!asm::disassemble_word(w).is_empty(), "word {w:010X} disassembled empty");
        }
    }

    #[test]
    fn multiband_eq_single_band_compiles() {
        use crate::filter::EqBand;
        let bands = crate::filter::eq_design(
            &[EqBand::Peaking { freq: 2000.0, gain_db: 5.0, q: 1.5 }],
            crate::filter::FS_DEFAULT,
        );
        let c = compile_ic(&multiband_eq_ic(bands)).unwrap();
        assert_eq!(c.spi_map.len(), 5, "one section = 5 coeffs");
    }

    // ------------------------------------------------------------------------------------------
    // Repeater (grown-cell) compilation — functional validation. No grown-cell oracle exists, so
    // we assert: well-formed 1024-word program; `_in`/`_out` counts wired through; coeff/spi_map
    // counts scale with the repeat count; every used word disassembles (round-trips). The base
    // (un-grown) byte-exact tests above still cover the repeat=0/1 path.
    // ------------------------------------------------------------------------------------------

    /// Count used (non-NOP) words and assert they all disassemble.
    fn assert_wellformed(c: &CompiledProgram) -> usize {
        assert_eq!(c.program.len(), asm::PROGRAM_SIZE, "program size");
        let mut used = 0;
        for &w in &c.program {
            if (w & 0xFF_FFFF_FFFF) == 1 {
                continue;
            } // NOP
            used += 1;
            assert!(!asm::disassemble_word(w).is_empty(), "word {w:010X} disassembled empty");
        }
        used
    }

    /// Inputs (additive): In(5ch) -> AdderAlg(repeat=3) -> Out. Grown body must wire 3 `_in` taps
    /// into one `_out`; AdderAlg carries no named coeff so the spi_map stays empty.
    #[test]
    fn adder_repeat3_grows_inputs() {
        let mut ic = Ic::new();
        let ic_in = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 5 });
        let add = ic.add_repeated("AdderAlg", vec![], 3);
        let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
        // three input channels -> the adder's three input pins (P2..P4; its output is P1)
        for pin in 1..=3u16 {
            ic.connect(PinRef { cell: ic_in, pin }, PinRef { cell: add, pin: pin + 1 });
        }
        ic.connect(PinRef { cell: add, pin: 1 }, PinRef { cell: out, pin: 1 });

        let c = compile_ic(&ic).unwrap();
        assert_wellformed(&c);
        // AdderAlg has no #define_spi_coeff -> no coeffs regardless of repeat.
        assert!(c.spi_map.is_empty(), "AdderAlg has no named coeffs");

        // The grown body is: seed tap + 2 accumulate taps + nop + store = 4 accum/store lines.
        let cell = ic.cell(add).unwrap();
        let tmpl = cell_template(cell).unwrap();
        assert_eq!(tmpl.data.iter().filter(|s| s.kind() == DataKind::In).count(), 3, "3 _in");
        assert_eq!(tmpl.data.iter().filter(|s| s.kind() == DataKind::Out).count(), 1, "1 _out");
        let accum_lines = tmpl.process.iter().filter(|l| l.starts_with("accum0")).count();
        assert_eq!(accum_lines, 3, "1 seed + 2 accumulate taps");
    }

    /// SubAlg grows the same way but with subtractive accumulate taps and no `nop`.
    #[test]
    fn sub_repeat4_grows_inputs_subtractive() {
        let cell = crate::schematic::CellInstance {
            id: 0,
            cell_type: "SubAlg".into(),
            params: vec![],
            boundary: None,
            design: None,
            eq_design: None,
            repeat: 4,
            ..Default::default()
        };
        let tmpl = cell_template(&cell).unwrap();
        assert_eq!(tmpl.data.iter().filter(|s| s.kind() == DataKind::In).count(), 4);
        assert_eq!(tmpl.data.iter().filter(|s| s.kind() == DataKind::Out).count(), 1);
        // First tap `0 +`, the rest subtract.
        let taps: Vec<&String> = tmpl.process.iter().filter(|l| l.starts_with("accum0 =")).collect();
        assert_eq!(taps.len(), 4);
        assert!(taps[0].contains("0 +"), "seed tap adds: {}", taps[0]);
        for t in &taps[1..] {
            assert!(t.contains("accum0 -"), "extra tap subtracts: {t}");
        }
    }

    /// Outputs (fan-out): In(2ch) -> MultiCtrlSplitter(repeat=3) -> {3 DACs}. Grown body must have
    /// one shared `_in`, 3 `_out`, and 3 per-output named coeffs -> spi_map length 3.
    #[test]
    fn splitter_repeat3_grows_outputs() {
        let mut ic = Ic::new();
        let ic_in = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
        let split = ic.add_repeated("MultiCtrlSplitter", vec![0.5, 0.25, 0.125], 3);
        let d0 = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
        let d1 = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 9 });
        let d2 = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 10 });
        ic.connect(PinRef { cell: ic_in, pin: 1 }, PinRef { cell: split, pin: 1 });
        ic.connect(PinRef { cell: split, pin: 2 }, PinRef { cell: d0, pin: 1 });
        ic.connect(PinRef { cell: split, pin: 3 }, PinRef { cell: d1, pin: 1 });
        ic.connect(PinRef { cell: split, pin: 4 }, PinRef { cell: d2, pin: 1 });

        let c = compile_ic(&ic).unwrap();
        assert_wellformed(&c);
        // 3 outputs -> 3 coeffs in the spi_map (base MultiCtrlSplitter has 1).
        assert_eq!(c.spi_map.len(), 3, "one coeff per grown output");
        assert_eq!(c.params.len(), 3);

        let cell = ic.cell(split).unwrap();
        let tmpl = cell_template(cell).unwrap();
        assert_eq!(tmpl.data.iter().filter(|s| s.kind() == DataKind::In).count(), 1, "1 shared _in");
        assert_eq!(tmpl.data.iter().filter(|s| s.kind() == DataKind::Out).count(), 3, "3 _out");
        assert_eq!(tmpl.coeffs.len(), 3, "3 per-output coeffs");
    }

    /// Channels (paired): In(2ch) -> MuteNoSlewAlg(repeat=2) -> {2 DACs}. SigmaStudio's own
    /// 2-channel get_Code gives each channel its `_in`/`_out` but ONE shared `mute` coeff (one
    /// checkbox mutes every channel).
    #[test]
    fn mute_repeat2_grows_channels() {
        let mut ic = Ic::new();
        let ic_in = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
        let mute = ic.add_repeated("MuteNoSlewAlg", vec![1.0, 0.0], 2);
        let d0 = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
        let d1 = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 9 });
        // SigmaStudio numbers a grown channel cell per unit: ch1 = P1 in / P2 out, ch2 = P3 in / P4 out.
        ic.connect(PinRef { cell: ic_in, pin: 1 }, PinRef { cell: mute, pin: 1 });
        ic.connect(PinRef { cell: ic_in, pin: 2 }, PinRef { cell: mute, pin: 3 });
        ic.connect(PinRef { cell: mute, pin: 2 }, PinRef { cell: d0, pin: 1 });
        ic.connect(PinRef { cell: mute, pin: 4 }, PinRef { cell: d1, pin: 1 });

        let c = compile_ic(&ic).unwrap();
        assert_wellformed(&c);
        assert_eq!(c.spi_map.len(), 1, "one shared mute coeff");
        assert_eq!(c.params.len(), 1);

        let cell = ic.cell(mute).unwrap();
        let tmpl = cell_template(cell).unwrap();
        assert_eq!(tmpl.data.iter().filter(|s| s.kind() == DataKind::In).count(), 2, "2 _in");
        assert_eq!(tmpl.data.iter().filter(|s| s.kind() == DataKind::Out).count(), 2, "2 _out");
        assert_eq!(tmpl.coeffs.len(), 1, "one shared coeff");
        assert_eq!(tmpl.layout, [PinId::In(0), PinId::Out(0), PinId::In(1), PinId::Out(1)]);
    }

    /// Channel repeater with slew state (SWGain1940DBAlg): SigmaStudio's 2-channel get_Code runs ONE
    /// slew ramp (shared target/step coeffs + state) and applies it to every channel via `yreg`.
    #[test]
    fn swgain_repeat2_shares_one_ramp() {
        let cell = crate::schematic::CellInstance {
            id: 0,
            cell_type: "SWGain1940DBAlg".into(),
            params: vec![],
            boundary: None,
            design: None,
            eq_design: None,
            repeat: 2,
            ..Default::default()
        };
        let tmpl = cell_template(&cell).unwrap();
        assert_eq!(tmpl.data.iter().filter(|s| s.kind() == DataKind::In).count(), 2);
        assert_eq!(tmpl.data.iter().filter(|s| s.kind() == DataKind::Out).count(), 2);
        assert_eq!(tmpl.coeffs.len(), 2, "shared target + step");
        let state: Vec<&String> =
            tmpl.data.iter().filter(|s| s.kind() == DataKind::Other).map(|s| &s.name).collect();
        let mut uniq = state.clone();
        uniq.sort();
        uniq.dedup();
        assert_eq!(uniq.len(), state.len(), "state names must be unique: {state:?}");
        assert_eq!(state.len(), 5, "one ramp's state");
    }

    /// A repeat count below the family minimum, or repeat<2, keeps the base template (no grow).
    #[test]
    fn repeat_below_two_uses_base_template() {
        for rep in [0u16, 1] {
            let cell = crate::schematic::CellInstance {
                id: 0,
                cell_type: "AdderAlg".into(),
                params: vec![],
                boundary: None,
                design: None,
                eq_design: None,
                repeat: rep,
                ..Default::default()
            };
            let tmpl = cell_template(&cell).unwrap();
            assert_eq!(
                tmpl.data.iter().filter(|s| s.kind() == DataKind::In).count(),
                1,
                "repeat={rep} keeps the single-input base body"
            );
        }
    }

    /// A repeater without a generic grower compiles SigmaStudio's own captured emission for the
    /// requested unit count (StereoMixerAlg: 4 stereo pairs = 8 inputs), and refuses a count that
    /// was not captured instead of silently mis-wiring.
    #[test]
    fn repeater_uses_captured_emission_or_refuses() {
        let cell = |repeat| crate::schematic::CellInstance {
            id: 0,
            cell_type: "StereoMixerAlg".into(),
            params: vec![],
            boundary: None,
            design: None,
            eq_design: None,
            repeat,
            ..Default::default()
        };
        let tmpl = cell_template(&cell(4)).unwrap();
        assert_eq!(tmpl.data.iter().filter(|s| s.kind() == DataKind::In).count(), 8);
        assert_eq!(tmpl.data.iter().filter(|s| s.kind() == DataKind::Out).count(), 2);
        assert_eq!(repeat_bounds("StereoMixerAlg"), Some((2, 15)));
        let tmpl = cell_template(&cell(5)).unwrap();
        assert_eq!(tmpl.data.iter().filter(|s| s.kind() == DataKind::In).count(), 10);
        assert!(cell_template(&cell(16)).err().is_some_and(|e| e.contains("exceeds the maximum of 15")));
    }

    /// `/*` comment lines (some captured templates carry `/** Testing for comments`) emit nothing.
    #[test]
    fn comment_lines_are_not_instructions() {
        let t = parse_template_lines(
            [
                "START_CELL",
                "/** note",
                "#define_data _out auto",
                "accum0 = 0 + coeff[2_POW_P0]*data[one]",
                "data[_out] = accum0",
            ]
            .into_iter(),
        )
        .unwrap();
        assert_eq!(t.process.len(), 2);
    }

    /// `#auto = auto + N` reserves N data words where it appears (delay lines / tables).
    #[test]
    fn auto_reservation_advances_data_allocation() {
        let t = parse_template_lines(
            [
                "START_CELL",
                "#define_data a auto",
                "#auto = auto + 350",
                "#define_data b auto",
                "#define_data _out auto",
                "data[_out] = accum0",
            ]
            .into_iter(),
        )
        .unwrap();
        assert_eq!(t.data.iter().map(|s| s.reserve).collect::<Vec<_>>(), [0, 350, 0, 0]);
    }

    /// SigmaStudio refuses designs that overflow data RAM ("RAM Address exceeds: 2048"); so do we.
    #[test]
    fn data_ram_overflow_is_an_error() {
        let mut ic = Ic::new();
        let i = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
        let r = ic.add("Reverb3rdGen", vec![0.0; catalog::params("Reverb3rdGen").unwrap().len()]);
        let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
        ic.connect(PinRef { cell: i, pin: 1 }, PinRef { cell: r, pin: 1 });
        ic.connect(PinRef { cell: i, pin: 2 }, PinRef { cell: r, pin: 2 });
        ic.connect(PinRef { cell: r, pin: 3 }, PinRef { cell: o, pin: 1 });
        let e = compile_ic(&ic).unwrap_err();
        assert!(e.contains("2048 words of data RAM"), "{e}");
    }

    /// spi_map names follow each cell's get_Code: `Text` (= type + ordinal) as a prefix for nearly
    /// every cell, before `_@inst` for a few, appended for the chimes; no `_inst` when the name has
    /// no `@inst`.
    #[test]
    fn spi_names_follow_get_code() {
        assert_eq!(spi_name("EQ1940Single", 1, "0B1_@inst", 2), "EQ1940Single10B1_2");
        assert_eq!(spi_name("BeepAlg", 1, "enable_@inst", 1), "enableBeepAlg1_1");
        assert_eq!(spi_name("BufferAlg", 1, "output1", 3), "BufferAlg1output1");
        assert_eq!(spi_name("ChimeAlg", 2, "startfreq", 1), "startfreqChimeAlg2");
    }

    /// The catalog's whole cell set should instantiate without encode errors for cells whose
    /// templates only use forms the assembler supports (smoke test over a sample).
    #[test]
    fn representative_cells_compile() {
        for cell in ["Gain1940AlgNS", "EQ1940Single", "MultAlg", "SWGain1940DBAlg"] {
            let c = compile_cell(cell, 1, 4, 0).unwrap_or_else(|e| panic!("{cell}: {e}"));
            assert!(!c.words.is_empty() || cell == "MultAlg", "{cell} produced no words");
        }
    }

    /// A compiled In → limiterAlg → Out program exposes the limiter's Ratio + Active-Flag readback
    /// points, each at a valid param-RAM address that is distinct and in range. (The limiter's
    /// 3 `_out` slots are allocated regardless of wiring, so the unwired ratio/active pins still
    /// have readable addresses.)
    #[test]
    fn readback_points_finds_limiter_outputs() {
        let mut ic = Ic::new();
        let ic_in = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 5 });
        let lim = ic.add("limiterAlg", vec![0.0; 15]);
        let ic_out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 9 });
        ic.connect(PinRef { cell: ic_in, pin: 5 }, PinRef { cell: lim, pin: 1 });
        ic.connect(PinRef { cell: lim, pin: 2 }, PinRef { cell: ic_out, pin: 1 });

        let c = compile_ic(&ic).unwrap();
        let pts = c.readback_points();
        assert_eq!(pts.len(), 2, "limiter exposes Ratio + Active");
        assert_eq!(pts[0].kind, ReadbackKind::Ratio);
        assert_eq!(pts[0].pin, 2);
        assert!(pts[0].label.contains("Ratio"));
        assert_eq!(pts[1].kind, ReadbackKind::Flag);
        assert_eq!(pts[1].pin, 3);
        // Every tap points to a distinct, in-range param-RAM word, and belongs to the limiter cell.
        for p in pts {
            assert!(p.addr < 1024, "readback addr in param-RAM range");
            assert_eq!(p.cell_id, lim);
        }
        assert_ne!(pts[0].addr, pts[1].addr);
        // And the batch-address helper matches.
        assert_eq!(c.readback_addrs(), vec![pts[0].addr, pts[1].addr]);
    }

    /// A cell marked `tap` reads back its first output as a 28.0 index (the address of the slot it
    /// writes), and the index decodes from the 5.23 read.
    #[test]
    fn tapped_cell_reads_back_an_index() {
        let mut ic = Ic::new();
        let dc = ic.add("DCInpAlg", vec![2.0 / 8_388_608.0]);
        ic.cells[dc as usize].tap = true;
        let ic_out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
        ic.connect(PinRef { cell: dc, pin: 1 }, PinRef { cell: ic_out, pin: 1 });
        let c = compile_ic(&ic).unwrap();
        let pts = c.readback_points();
        assert_eq!(pts.len(), 1);
        assert_eq!((pts[0].cell_id, pts[0].pin, pts[0].kind), (dc, 1, ReadbackKind::Index));
        assert!(pts[0].addr < 1024);
        // The DAC route reads that same slot.
        let dis =
            c.program.iter().take(4).map(|&w| crate::asm::disassemble_word(w)).collect::<Vec<_>>().join("\n");
        assert!(dis.contains(&format!("data[{}]", pts[0].addr)), "{dis}");
        let word = Q5_23::from_f64(2.0 / 8_388_608.0).to_be_bytes();
        assert_eq!(CompiledProgram::decode_index(CompiledProgram::decode_readback(word)), 2);
        // Without the mark: no tap.
        ic.cells[dc as usize].tap = false;
        assert!(compile_ic(&ic).unwrap().readback_points().is_empty());
    }

    /// A program with no readback-capable cell exposes no readback points.
    #[test]
    fn readback_points_empty_without_readback_cell() {
        let mut ic = Ic::new();
        let ic_in = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 5 });
        let eq = ic.add("EQ1940Single", vec![]);
        let ic_out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 9 });
        ic.connect(PinRef { cell: ic_in, pin: 5 }, PinRef { cell: eq, pin: 1 });
        ic.connect(PinRef { cell: eq, pin: 2 }, PinRef { cell: ic_out, pin: 1 });
        assert!(compile_ic(&ic).unwrap().readback_points().is_empty());
    }

    /// Readback decode round-trips through the 5.23 codec: a value encoded to param RAM decodes
    /// back to (approximately) itself, and 0 decodes to exactly 0 (the "flag inactive" case).
    #[test]
    fn readback_decode_roundtrips_5_23() {
        for &v in &[0.0, 1.0, -1.0, 0.5, -0.25, 0.123456] {
            let word = Q5_23::from_f64(v).to_be_bytes();
            assert!((CompiledProgram::decode_readback(word) - v).abs() < 1e-5, "{v}");
        }
        assert_eq!(CompiledProgram::decode_readback([0, 0, 0, 0]), 0.0);
    }

    // ---- Pin identity: every `_in`/`_out` operand reads/writes the net on the RIGHT pin ----

    /// Every catalog template pin-qualifies against the generated pin map — fails if a template is
    /// regenerated without re-running adau-editor-re's tools/gen_pinmap.py.
    #[test]
    fn every_catalog_template_matches_its_pin_map() {
        for c in catalog::all() {
            parse_template(&c.name).unwrap_or_else(|e| panic!("{e}"));
        }
        assert!(pin_table::CELL_PINS.len() >= 264, "pin map covers every pinned template");
    }

    /// The public numbering API agrees with SigmaStudio's real pin order.
    #[test]
    fn pin_layout_follows_sigmastudio_order() {
        let cell = |ty: &str, repeat: u16| crate::schematic::CellInstance {
            id: 0,
            cell_type: ty.into(),
            params: vec![],
            boundary: None,
            design: None,
            eq_design: None,
            repeat,
            ..Default::default()
        };
        use PinId::{In as I, Out as O};
        assert_eq!(pin_layout(&cell("CondAlg", 0)).unwrap(), vec![I(0), I(1), O(0)]);
        assert_eq!(pin_layout(&cell("AdderAlg", 3)).unwrap(), vec![O(0), I(0), I(1), I(2)]);
        assert_eq!(pin_layout(&cell("MuteNoSlewAlg", 2)).unwrap(), vec![I(0), O(0), I(1), O(1)]);
        assert_eq!(pin_layout(&cell("StereoMixerAlg", 0)).unwrap(), vec![O(0), O(1), I(0), I(1)]);
        assert_eq!(schematic_pin(&cell("AdderAlg", 3), O(0)).unwrap(), 1);
        assert_eq!(schematic_pin(&cell("AdderAlg", 3), I(2)).unwrap(), 4);
        assert_eq!(cell_pins(&cell("GPIOmuxAlg", 0)).unwrap(), (3, 1), "real pins, not decl counts");
    }

    /// Non-NOP ops of a compiled program, disassembled.
    fn ops(c: &CompiledProgram) -> Vec<String> {
        c.program.iter().map(|&w| asm::disassemble_word(w)).filter(|l| l != "nop").collect()
    }

    /// The `data[N]` operand of a disassembled op, if any.
    fn data_addr(op: &str) -> u16 {
        let i = op.find("data[").unwrap_or_else(|| panic!("no data operand in `{op}`")) + 5;
        op[i..].split(|c: char| !c.is_ascii_digit()).next().unwrap().parse().unwrap()
    }

    /// Distinguishable sources: each `DCInpAlg` stores its constant into its own `_out` slot; the
    /// k-th source's address is the data operand of its store (ops[2k+1] when sources come first).
    fn dc_sources(ic: &mut Ic, n: usize) -> Vec<u32> {
        (0..n).map(|k| ic.add("DCInpAlg", vec![0.1 * (k + 1) as f64])).collect()
    }

    /// The source address each DAC (`ICSigma100Out`, emitted last) reads, in DAC order.
    fn dac_srcs(ops: &[String], n_dacs: usize) -> Vec<u16> {
        ops[ops.len() - 2 * n_dacs..].chunks(2).map(|c| data_addr(&c[0])).collect()
    }

    /// CondAlg's get_Code compares Pins[1], Pins[0], Pins[1] (SigmaStudio's behaviour) — not the
    /// declaration order. Each operand must read the net wired to THAT pin.
    #[test]
    fn condalg_operands_follow_real_pin_identity() {
        let mut ic = Ic::new();
        let src = dc_sources(&mut ic, 2);
        let cond = ic.add("CondAlg", vec![]);
        let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
        let p = |cell, pin| PinRef { cell, pin };
        ic.connect(p(src[0], 1), p(cond, 1)); // A -> input 0 (P1)
        ic.connect(p(src[1], 1), p(cond, 2)); // B -> input 1 (P2)
        ic.connect(p(cond, 3), p(out, 1));
        let ops = ops(&compile_ic(&ic).unwrap());
        let (a, b) = (data_addr(&ops[1]), data_addr(&ops[3]));
        assert_ne!(a, b);
        let reads: Vec<u16> = ops[4..7].iter().map(|o| data_addr(o)).collect();
        assert_eq!(reads, vec![b, a, b], "{ops:#?}");
        assert_eq!(data_addr(&ops[7]), dac_srcs(&ops, 1)[0], "CondAlg output feeds the DAC");
    }

    /// Partially wired multi-channel cell: only channel 2 of EQ1940Dual is used. The source must
    /// feed channel 2's input and the DAC must read channel 2's output — not channel 1's, which is
    /// what binding nets to slots by position among the *wired* pins did.
    #[test]
    fn partially_wired_cell_binds_nets_by_pin_number() {
        let mut ic = Ic::new();
        let src = dc_sources(&mut ic, 1);
        let eq = ic.add("EQ1940Dual", vec![]);
        let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
        let p = |cell, pin| PinRef { cell, pin };
        ic.connect(p(src[0], 1), p(eq, 2)); // input 1 (P2); input 0 (P1) left open
        ic.connect(p(eq, 4), p(out, 1)); // output 1 (P4); output 0 (P3) left open
        let ops = ops(&compile_ic(&ic).unwrap());
        let x = data_addr(&ops[1]); // the source's store == channel 2's input slot (EQ-owned)
        let eq_ops = &ops[2..ops.len() - 2];
        let stores: Vec<usize> = (0..eq_ops.len()).filter(|&i| eq_ops[i].ends_with("= accum0")).collect();
        let first_read = eq_ops.iter().position(|o| o.contains(&format!("data[{x}]"))).unwrap();
        assert!(first_read > stores[0], "source read in channel 1's section:\n{eq_ops:#?}");
        assert_eq!(
            dac_srcs(&ops, 1)[0],
            data_addr(&eq_ops[*stores.last().unwrap()]),
            "DAC must read channel 2's output"
        );
    }

    /// Grown per-channel repeater whose base body references `_out` twice (HardClipAlg):
    /// channel k's three refs must all hit channel k's pins (grown layout I0 O0 I1 O1 …).
    #[test]
    fn grown_channels_keep_every_ref_on_its_channel() {
        let mut ic = Ic::new();
        let src = dc_sources(&mut ic, 2);
        let clip = ic.add_repeated("HardClipAlg", vec![1.0, 1.0], 2);
        let dac = [8u16, 9].map(|d| ic.add_boundary("ICSigma100Out", Boundary::Out { digout: d }));
        let p = |cell, pin| PinRef { cell, pin };
        ic.connect(p(src[0], 1), p(clip, 1)); // ch0 in  (P1)
        ic.connect(p(clip, 2), p(dac[0], 1)); // ch0 out (P2)
        ic.connect(p(src[1], 1), p(clip, 3)); // ch1 in  (P3)
        ic.connect(p(clip, 4), p(dac[1], 1)); // ch1 out (P4)
        let ops = ops(&compile_ic(&ic).unwrap());
        let (a, b) = (data_addr(&ops[1]), data_addr(&ops[3]));
        let d = dac_srcs(&ops, 2);
        let body = &ops[4..ops.len() - 4];
        assert_eq!(body.len(), 10, "{body:#?}");
        let addrs = |r: std::ops::Range<usize>| body[r].iter().map(|o| data_addr(o)).collect::<Vec<_>>();
        // per channel: MAC(one) · store out · MAC(in) · MAC(one) · store out
        assert_eq!([addrs(1..3), addrs(4..5)].concat(), vec![d[0], a, d[0]], "ch0:\n{body:#?}");
        assert_eq!([addrs(6..8), addrs(9..10)].concat(), vec![d[1], b, d[1]], "ch1:\n{body:#?}");
    }

    /// StereoMixerAlg's real pin order is outputs first (P1,P2 = out L/R, P3,P4 = in L/R); its
    /// real body (one shared gain coeff) mixes in L → out L, in R → out R.
    #[test]
    fn stereo_mixer_uses_real_template_and_pin_order() {
        let mut ic = Ic::new();
        let src = dc_sources(&mut ic, 2);
        let mix = ic.add("StereoMixerAlg", vec![1.0]);
        let dac = [8u16, 9].map(|d| ic.add_boundary("ICSigma100Out", Boundary::Out { digout: d }));
        let p = |cell, pin| PinRef { cell, pin };
        ic.connect(p(src[0], 1), p(mix, 3));
        ic.connect(p(src[1], 1), p(mix, 4));
        ic.connect(p(mix, 1), p(dac[0], 1));
        ic.connect(p(mix, 2), p(dac[1], 1));
        let c = compile_ic(&ic).unwrap();
        let ops = ops(&c);
        let (l, r) = (data_addr(&ops[1]), data_addr(&ops[3]));
        let d = dac_srcs(&ops, 2);
        let body: Vec<u16> = ops[4..8].iter().map(|o| data_addr(o)).collect();
        assert_eq!(body, vec![l, r, d[0], d[1]], "{ops:#?}");
        assert_eq!(c.spi_map.iter().filter(|(n, _)| n.starts_with("StereoMixerAlg")).count(), 1);
    }

    /// Real SigmaStudio numbering for a grown Adder: P1 is the output, P2.. the inputs (the
    /// 2.1 reference netlist wires it exactly so). Each input tap reads its own pin's net.
    #[test]
    fn grown_adder_uses_real_pin_numbering() {
        let mut ic = Ic::new();
        let src = dc_sources(&mut ic, 3);
        let add = ic.add_repeated("AdderAlg", vec![], 3);
        let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
        let p = |cell, pin| PinRef { cell, pin };
        for (k, &s) in src.iter().enumerate() {
            ic.connect(p(s, 1), p(add, 2 + k as u16));
        }
        ic.connect(p(add, 1), p(out, 1));
        let ops = ops(&compile_ic(&ic).unwrap());
        let srcs: Vec<u16> = (0..3).map(|k| data_addr(&ops[2 * k + 1])).collect();
        let taps: Vec<u16> = ops[6..9].iter().map(|o| data_addr(o)).collect();
        assert_eq!(taps, srcs, "{ops:#?}");
        assert_eq!(data_addr(&ops[9]), dac_srcs(&ops, 1)[0]);
    }

    /// Wiring mistakes are reported, not silently compiled: a net into an output pin, a pin
    /// number the cell doesn't have, and an unconnected plain (non-delay-line) input.
    #[test]
    fn bad_pin_wiring_is_an_error() {
        let p = |cell, pin| PinRef { cell, pin };
        let build = |dst_pin: u16, wire_second: bool| {
            let mut ic = Ic::new();
            let src = dc_sources(&mut ic, 2);
            let mult = ic.add("MultAlg", vec![]);
            let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
            ic.connect(p(src[0], 1), p(mult, dst_pin));
            if wire_second {
                ic.connect(p(src[1], 1), p(mult, 2));
            }
            ic.connect(p(mult, 3), p(out, 1));
            compile_ic(&ic)
        };
        assert!(build(1, true).is_ok());
        let e = build(3, true).unwrap_err();
        assert!(e.contains("MultAlg") && e.contains("P3") && e.contains("output"), "{e}");
        let e = build(9, true).unwrap_err();
        assert!(e.contains("MultAlg") && e.contains("P9"), "{e}");
        // Two drivers on one input.
        let mut ic = Ic::new();
        let src = dc_sources(&mut ic, 2);
        let mult = ic.add("MultAlg", vec![]);
        ic.connect(p(src[0], 1), p(mult, 1));
        ic.connect(p(src[1], 1), p(mult, 1));
        let e = compile_ic(&ic).unwrap_err();
        assert!(e.contains("MultAlg") && e.contains("more than one"), "{e}");
    }

    /// An input left open compiles as SigmaStudio does: its declaration gets a fresh data slot that
    /// nothing writes (reads as 0), not an error (oracle: adau-editor-re testdata/cells_grown_unwired/).
    #[test]
    fn unconnected_inputs_read_a_fresh_slot() {
        let p = |cell, pin| PinRef { cell, pin };
        let mut ic = Ic::new();
        let src = dc_sources(&mut ic, 1);
        let mult = ic.add("MultAlg", vec![]);
        let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
        ic.connect(p(src[0], 1), p(mult, 1));
        ic.connect(p(mult, 3), p(out, 1));
        let open = compile_ic(&ic).expect("an open input compiles");
        let mut ic = Ic::new();
        let src = dc_sources(&mut ic, 2);
        let mult = ic.add("MultAlg", vec![]);
        let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
        ic.connect(p(src[0], 1), p(mult, 1));
        ic.connect(p(src[1], 1), p(mult, 2));
        ic.connect(p(mult, 3), p(out, 1));
        let wired = compile_ic(&ic).unwrap();
        assert_ne!(open.program, wired.program);
    }
}
