//! Reconstruct a schematic from a compiled program image — the inverse of `compile`.
//!
//! Motivation: a self-boot board (e.g. a commercial ADAU1701 amplifier) runs a program we don't have the
//! source `.dspproj` for, and its on-board MCU writes coefficients into param RAM at runtime (volume
//! knob, tone controls, …). Each such write targets a control-port param-RAM address `A`; the one
//! instruction that consumes it is a named-coeff MAC with `coeff_addr = 512 + A` (see
//! [`crate::word::Word::coeff_param_index`]). So by disassembling the program and identifying which
//! CELL each instruction belongs to, we can say what any written address controls — and, from the
//! data addresses cells share, how they are wired.
//!
//! ## How cells are identified
//! Every body the compiler can emit is a candidate *shape*: each catalog cell (every growable cell
//! at every unit count it can be built with), the multi-band EQ for each band count, the aux-ADC
//! input, and every crossover band (SP/DP × each SigmaStudio section structure × tap kind). Each is
//! obtained by compiling a small probe schematic with the real compiler (DC sources feeding its
//! inputs, an IC output reading each output, a sentinel route delimiting the span), so a shape is
//! exactly what `compile_ic` emits in context.
//!
//! A shape matches at a program position **modulo address renaming**: every instruction field must
//! be equal (`reg_dest`/`mux`/`subtract`/offset/condition bits), ROM constants must be equal, and the
//! *pattern* of operand-address equality must line up (template address ↔ program address is a
//! bijection — except that distinct input pins may share a program address, e.g. one net feeding two
//! inputs). A dynamic-programming segmentation then picks the cover that explains the most words
//! with the fewest cells. Crossover bands that tap the same input are grouped back into one
//! crossover cell. Wiring is recovered by matching each input pin's program address against the
//! output pins (and IC input reads) that write it.
//!
//! Structurally identical cells (e.g. every single-coeff gain) can't be told apart from opcodes
//! alone, so a match reports ALL candidate cell types plus a coarse [`Category`].
//!
//! ## Native blocks
//! Programs compiled from native blocks (`crate::native`, Optimised mode) hold bodies SigmaStudio
//! never emits. Each native class is probed at representative settings (`native_families`:
//! channels 1–8, EQ band counts 1–10 at both precisions, mixer / mux / demux sizes up to 8, every
//! detector, mode and shape …); GPIO and aux-ADC blocks match any pin of the bank they were probed
//! on, and a delay's line length is read from its addresses. Probing every size compiles ~1150
//! bodies (seconds of CPU for the largest EQs), so a size is only probed when its instruction
//! signatures, predicted from its parsed template without compiling, occur in the program. A
//! folded `Native.Crossover` is matched band by band and regrouped, like SigmaStudio's. A
//! phase-aligned one chains its splits and adds all-passes, so its bands are runs of sections whose
//! structures are too many to probe ahead: the runs the program holds are found from instruction
//! signatures, their shapes generated from the crossover's own body generator without compiling
//! (`xover_run_words`), and the runs regrouped by how they read each other (`aligned_crossover`).
//!
//! SigmaStudio cells are always tried first: native shapes join only when they leave words
//! unexplained or two cells share a parameter address (no two SigmaStudio cells do; the channels
//! of a native block do). A program SigmaStudio could have compiled therefore reads as SigmaStudio
//! cells, with the native blocks compiling to the same code listed next to them: per cell
//! ([`ReconCell::native_twins`]) and per run of cells ([`Reconstruction::native_groups`], e.g. a
//! 5-band EQ that is five chained EQ cells). Native coefficients are named as the compiler's
//! `spi_map` names them (`EQ1_band2_b0`).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use crate::asm::{disassemble_word, COEFF_BASE, DIGOUT_START};
use crate::filter::{Crossover, CrossoverEdge, CrossoverType, Pass, Ways};
use crate::native::{self, NativeBlock};
use crate::schematic::{Boundary, Ic, PinRef};
use crate::word::{mux, reg_dest, Word};
use crate::{catalog, compile, support};

/// A coarse functional category inferred from the matched cell's shape — the useful answer when the
/// exact cell type is ambiguous.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    /// A single named coeff multiplying the signal path → a gain / volume control.
    Gain,
    /// A run of 5 named coeffs in a biquad MAC shape → a 2nd-order EQ / filter section.
    Biquad,
    /// A crossover (its bands regrouped into one cell).
    Crossover,
    /// An IC input read (`data[a] = ser_port`).
    InputRead,
    /// An IC output store (`digout[m] = accum0`).
    OutputStore,
    /// Anything else that matched a shape (see `candidates` for the names).
    Other,
    /// Program words that matched no shape.
    Unmatched,
}

/// One controllable coefficient found in the program: the param-RAM address the MCU would write, and
/// what it drives.
#[derive(Debug, Clone)]
pub struct Control {
    /// Control-port param-RAM address (0..=1023) — what a WriteRegister targets.
    pub addr: u16,
    /// Index of the owning cell in [`Reconstruction::cells`].
    pub cell: usize,
    /// The coefficient's base name within the cell (e.g. `0B1`, or empty for a lone gain).
    pub coeff: String,
}

/// A reconstructed span of the program.
#[derive(Debug, Clone)]
pub struct ReconCell {
    /// Program word index where this cell's body starts.
    pub start: usize,
    /// Number of program words it spans.
    pub len: usize,
    pub category: Category,
    /// All cell types whose shape matched here (empty for boundary/unmatched spans).
    /// Structurally identical cells all appear; the first is the representative.
    pub candidates: Vec<String>,
    /// `(coeff base name, param-RAM address)` for each named coeff this cell exposes.
    pub params: Vec<(String, u16)>,
    /// Repeat units of a growable cell (0 = not growable), or the band count of a multi-band EQ.
    pub repeat: u16,
    /// Extra structure, e.g. a crossover's per-band section layout.
    pub detail: Option<String>,
    /// `(schematic pin, program data address)` of each input pin (SigmaStudio `_P{n}` numbering).
    pub pins_in: Vec<(u16, u16)>,
    /// `(schematic pin, program data address)` of each output pin. For an input read, the pin is
    /// the serial channel (1-based).
    pub pins_out: Vec<(u16, u16)>,
    /// The DAC/digital output channel of an output store.
    pub digout: Option<u16>,
    /// A native block: its structural settings (channel count, precision, topology, pins …).
    /// Tunables (gains, frequencies) are the block's defaults: their values live in parameter RAM,
    /// at the addresses in `params`.
    pub native: Option<NativeBlock>,
    /// A SigmaStudio cell: the native blocks whose code is this cell's, word for word
    /// (structure keys, e.g. `Native.Gain channels=1 linked=true`).
    pub native_twins: Vec<String>,
}

impl ReconCell {
    fn boundary(start: usize, len: usize, category: Category) -> ReconCell {
        ReconCell {
            start,
            len,
            category,
            candidates: vec![],
            params: vec![],
            repeat: 0,
            detail: None,
            pins_in: vec![],
            pins_out: vec![],
            digout: None,
            native: None,
            native_twins: vec![],
        }
    }

    /// A short human name for the span.
    pub fn name(&self) -> String {
        match self.category {
            Category::InputRead => "input (ser_port read)".into(),
            Category::OutputStore => match self.digout {
                Some(d) => format!("output (digout {d})"),
                None => "output (digout)".into(),
            },
            Category::Unmatched => "· unmatched".into(),
            _ => {
                let mut n = match self.candidates.first() {
                    Some(n) if self.candidates.len() == 1 => n.clone(),
                    Some(n) => format!("{n} (+{} like it)", self.candidates.len() - 1),
                    None => "?".into(),
                };
                if self.repeat >= 2 {
                    n = format!("{n} ×{}", self.repeat);
                }
                if let Some(d) = &self.detail {
                    n = format!("{n} [{d}]");
                }
                n
            }
        }
    }
}

/// A recovered net: one output pin feeding one or more input pins (cell indices into
/// [`Reconstruction::cells`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconNet {
    pub from: (usize, u16),
    pub to: Vec<(usize, u16)>,
}

/// The result of reconstructing a program.
#[derive(Debug, Clone)]
pub struct Reconstruction {
    pub cells: Vec<ReconCell>,
    /// Every controllable coeff across all identified cells, sorted by param address — the map from
    /// "an address the MCU writes" to "what node/param it is".
    pub controls: Vec<Control>,
    /// Wiring recovered from shared data addresses.
    pub nets: Vec<ReconNet>,
    /// How many of the program's non-NOP words were attributed to an identified cell.
    pub matched_words: usize,
    pub total_nonnop_words: usize,
    /// Native blocks whose code is a run of several identified cells, word for word (a 5-band
    /// `Native.EQ` is five chained EQ cells): a program SigmaStudio could have compiled reads as
    /// SigmaStudio cells, these are its native readings. Runs don't overlap: the earliest, longest
    /// readings are kept (an EQ of more bands than probed reads as several).
    pub native_groups: Vec<NativeGroup>,
}

/// A native block whose code is a run of several identified cells (see
/// [`Reconstruction::native_groups`]).
#[derive(Debug, Clone)]
pub struct NativeGroup {
    /// The cells it spans (indices into [`Reconstruction::cells`]).
    pub cells: std::ops::Range<usize>,
    /// Its structural settings (tunables are the block's defaults).
    pub block: NativeBlock,
    /// `(spi_map name, param-RAM address)` of its coefficients, named as the native block names
    /// them (`EQ1_band3_b0`).
    pub params: Vec<(String, u16)>,
}

impl Reconstruction {
    /// What controls a given param-RAM address, if anything — the direct answer to "the MCU just
    /// wrote address `A`; what is it?".
    pub fn control_at(&self, addr: u16) -> Option<&Control> {
        self.controls.iter().find(|c| c.addr == addr)
    }
}

// ---------------------------------------------------------------------------------------------
// Shapes
// ---------------------------------------------------------------------------------------------

/// How a crossover band starts: the tap coefficient it reads its input with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Tap {
    /// Via a named coeff: `LowInvert` (LOW band) or `HighInvert` (3-way HIGH band) — the two bodies
    /// compile identically.
    Named,
    /// Via the `2_POW_P0` ROM constant (2-way HIGH, 3-way MID).
    Plain,
}

#[derive(Debug, Clone, PartialEq)]
enum Family {
    Cell,
    /// One band of a crossover: section orders (1 = 1st-order, 2 = biquad).
    XoverBand {
        dp: bool,
        tap: Tap,
        seq: Vec<u8>,
    },
    /// A whole native block body, probed with these settings.
    Native(Box<NativeBlock>),
    /// One band of one channel of a folded `Native.Crossover` (no input tap: its first section
    /// reads the channel input and the input's delay-line words directly).
    NativeXoverBand {
        dp: bool,
        seq: Vec<u8>,
    },
}

impl Family {
    /// Shapes of one kind can be structural twins of each other (listed together as candidates).
    fn kind(&self) -> u8 {
        match self {
            Family::Cell => 0,
            Family::XoverBand { .. } => 1,
            Family::Native(_) => 2,
            Family::NativeXoverBand { .. } => 3,
        }
    }

    /// Native code: may read a GPIO / aux-ADC register or write a GPIO output other than the one
    /// it was probed with (the probe uses pin 0; the pin is a setting).
    fn native(&self) -> bool {
        matches!(self, Family::Native(_) | Family::NativeXoverBand { .. })
    }
}

/// A compiled body, ready for matching.
struct Shape {
    class: String,
    repeat: u16,
    family: Family,
    words: Vec<Word>,
    /// (coeff base name, template coeff address = 512 + spi index).
    coeffs: Vec<(String, u16)>,
    /// (schematic pin, template data address) per input / output pin.
    ins: Vec<(u16, u16)>,
    outs: Vec<(u16, u16)>,
    /// Per input (by ordinal): the length of the delay line ending at its word (0 = plain input).
    in_delay: Vec<u16>,
}

/// A shape plus what matching needs precomputed: per-word signatures and its input addresses.
struct Entry {
    shape: Shape,
    sigs: Vec<Sig>,
    inputs: HashSet<u16>,
}

impl From<Shape> for Entry {
    fn from(shape: Shape) -> Entry {
        let sigs = shape.words.iter().map(sig).collect();
        // An input's delay-line words (just below its own word) belong to its net: when one net
        // feeds several delay-line inputs they are another cell's words, shared like the input.
        let inputs = shape
            .ins
            .iter()
            .enumerate()
            .flat_map(|(k, &(_, a))| {
                let len = shape.in_delay.get(k).copied().unwrap_or(0);
                (0..=len).filter_map(move |d| a.checked_sub(d))
            })
            .collect();
        Entry { shape, sigs, inputs }
    }
}

impl std::ops::Deref for Entry {
    type Target = Shape;
    fn deref(&self) -> &Shape {
        &self.shape
    }
}

/// What a probe compile produced for the cell under test.
struct Probe {
    words: Vec<Word>,
    coeffs: Vec<(String, u16)>,
    ins: Vec<(u16, u16)>,
    outs: Vec<(u16, u16)>,
}

const PROBE_SOURCE: &str = "DCInpAlg";
/// Outputs probed per compile (12 digouts, one kept for the sentinel route).
const OUT_WINDOW: usize = 11;

/// Words + coeff count of one DC source (the probes' input drivers).
fn dc_source() -> &'static (usize, usize) {
    static DC: OnceLock<(usize, usize)> = OnceLock::new();
    DC.get_or_init(|| {
        let pins = Pins { ins: vec![], outs: vec![1] };
        let p = probe_window(&|ic: &mut Ic| ic.add(PROBE_SOURCE, vec![0.0]), &pins, 0, 1, (0, 0))
            .expect("DC source probe compiles");
        (p.words.len(), p.coeffs.len())
    })
}

/// Compile `add`'s cell with every input driven by its own DC source and outputs `win` routed to
/// IC outputs, then cut the cell's words out of the program.
fn probe_window(
    add: &dyn Fn(&mut Ic) -> u32,
    pins: &Pins,
    win_start: usize,
    win_end: usize,
    dc: (usize, usize),
) -> Option<Probe> {
    let (n_in, n_out) = (pins.ins.len(), pins.outs.len());
    let pin = |is_input: bool, k: usize| if is_input { pins.ins[k] } else { pins.outs[k] };
    let mut ic = Ic::new();
    let input = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 1 });
    let sources: Vec<u32> = (0..n_in).map(|_| ic.add(PROBE_SOURCE, vec![0.0])).collect();
    let cell = add(&mut ic);
    for (k, &src) in sources.iter().enumerate() {
        ic.connect(PinRef { cell: src, pin: 1 }, PinRef { cell, pin: pin(true, k) });
    }
    let window: Vec<usize> = (win_start..win_end.min(n_out)).collect();
    for (slot, &j) in window.iter().enumerate() {
        let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: slot as u16 });
        ic.connect(PinRef { cell, pin: pin(false, j) }, PinRef { cell: out, pin: 1 });
    }
    let sentinel = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 11 });
    ic.connect(PinRef { cell: input, pin: 1 }, PinRef { cell: sentinel, pin: 1 });
    let compiled =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| compile::compile_ic(&ic))).ok()?.ok()?;
    let prog: Vec<Word> = compiled.program.iter().map(|&w| Word::decode(w)).collect();

    let (dc_len, dc_coeffs) = dc;
    let start = 2 + n_in * dc_len;
    let last_out = prog.iter().rposition(|w| w.reg_dest == reg_dest::OUT && w.data_addr >= DIGOUT_START)?;
    let glue = 2 * (window.len() + 1);
    let end = (last_out + 1).checked_sub(glue)?;
    if end < start {
        return None;
    }
    // A DC source's last data store is the slot it drives (the consumer's slot when it owns the net).
    let ins = (0..n_in)
        .map(|k| {
            let body = &prog[2 + k * dc_len..2 + (k + 1) * dc_len];
            let w = body.iter().rev().find(|w| w.reg_dest == reg_dest::DATA)?;
            Some((pin(true, k), w.data_addr))
        })
        .collect::<Option<Vec<_>>>()?;
    let outs =
        window.iter().enumerate().map(|(slot, &j)| (pin(false, j), prog[end + 2 * slot].data_addr)).collect();

    let cell_spi = compiled.spi_map.get(n_in * dc_coeffs..).unwrap_or_default();
    let names = ic.cell(cell).and_then(|c| compile::coeff_names(c).ok()).unwrap_or_default();
    let coeffs = cell_spi
        .iter()
        .enumerate()
        .map(|(i, (full, idx))| {
            let name = if names.len() == cell_spi.len() { names[i].clone() } else { full.clone() };
            (name, COEFF_BASE + *idx)
        })
        .collect();
    Some(Probe { words: prog[start..end].to_vec(), coeffs, ins, outs })
}

/// Schematic pin numbers (`_P{n}`) of a cell's inputs and outputs, in ordinal order.
struct Pins {
    ins: Vec<u16>,
    outs: Vec<u16>,
}

/// The cell's real pin layout (one template build), else inputs-first numbering for `fallback`
/// pin counts.
fn pins_of(add: &dyn Fn(&mut Ic) -> u32, fallback: (usize, usize)) -> Pins {
    let mut ic = Ic::new();
    let id = add(&mut ic);
    let layout = ic.cell(id).and_then(|c| compile::pin_layout(c).ok());
    match layout {
        Some(layout) if !layout.is_empty() => {
            let mut ins = vec![];
            let mut outs = vec![];
            for k in 0.. {
                match layout.iter().position(|p| *p == compile::PinId::In(k)) {
                    Some(at) => ins.push(at as u16 + 1),
                    None => break,
                }
            }
            for k in 0.. {
                match layout.iter().position(|p| *p == compile::PinId::Out(k)) {
                    Some(at) => outs.push(at as u16 + 1),
                    None => break,
                }
            }
            Pins { ins, outs }
        }
        _ => {
            let (i, o) = fallback;
            Pins { ins: (1..=i as u16).collect(), outs: (i as u16 + 1..=(i + o) as u16).collect() }
        }
    }
}

/// Probe a cell with every output covered (several compiles when it has more than 11 outputs).
fn probe_cell(add: &dyn Fn(&mut Ic) -> u32, fallback: (usize, usize)) -> Option<Probe> {
    let dc = *dc_source();
    let pins = pins_of(add, fallback);
    let n_out = pins.outs.len();
    let mut first = probe_window(add, &pins, 0, OUT_WINDOW, dc)?;
    let mut w = OUT_WINDOW;
    while w < n_out {
        let more = probe_window(add, &pins, w, w + OUT_WINDOW, dc)?;
        if more.words.len() != first.words.len() {
            return None;
        }
        first.outs.extend(more.outs);
        w += OUT_WINDOW;
    }
    Some(first)
}

fn cell_shape(class: &str, repeat: u16) -> Option<Shape> {
    let base = catalog::params(class).map_or(0, |p| p.len());
    let add = |ic: &mut Ic| {
        if repeat >= 1 {
            ic.add_repeated(class, vec![0.5; base * repeat.max(1) as usize], repeat)
        } else {
            ic.add(class, vec![0.5; base])
        }
    };
    let p = probe_cell(&add, catalog::pins(class).unwrap_or((1, 1)))?;
    if p.words.is_empty() {
        return None;
    }
    let mut ic = Ic::new();
    let id = add(&mut ic);
    let in_delay = ic.cell(id).and_then(|c| compile::input_delay_lens(c).ok()).unwrap_or_default();
    Some(Shape {
        class: class.to_string(),
        repeat,
        family: Family::Cell,
        words: p.words,
        coeffs: p.coeffs,
        ins: p.ins,
        outs: p.outs,
        in_delay,
    })
}

/// The section structure a crossover edge of type `ty` compiles to (1 = 1st-order section).
fn edge_seq(ty: CrossoverType) -> Vec<u8> {
    crate::filter::crossover_sections(ty, Pass::Low, 1000.0, 0.0, 48_000.0)
        .iter()
        .map(|b| if b.b2 == 0.0 && b.a2 == 0.0 { 1 } else { 2 })
        .collect()
}

/// One representative crossover type per distinct section structure.
fn edge_structures() -> Vec<(CrossoverType, Vec<u8>)> {
    let mut out: Vec<(CrossoverType, Vec<u8>)> = vec![];
    for ty in CrossoverType::ALL {
        let s = edge_seq(ty);
        if !out.iter().any(|(_, o)| *o == s) {
            out.push((ty, s));
        }
    }
    out
}

/// Crossover types per section structure, for reporting what an edge could have been.
fn types_for(seq: &[u8]) -> Vec<CrossoverType> {
    CrossoverType::ALL.into_iter().filter(|&t| edge_seq(t) == seq).collect()
}

/// Compile one crossover design and cut its body into band shapes.
fn crossover_bands(design: Crossover, dp: bool) -> Vec<Shape> {
    let class = format!(
        "CrossoverFilter{}WayAlg{}",
        if design.ways == Ways::Three { 3 } else { 2 },
        if dp { "DP" } else { "SP" }
    );
    let bands = design.band_count();
    let add = |ic: &mut Ic| ic.add_crossover(&class, design);
    let Some(p) = probe_cell(&add, (1, bands)) else { return vec![] };
    let Some(&(_, in_addr)) = p.ins.first() else { return vec![] };
    let starts: Vec<usize> = (0..p.words.len())
        .filter(|&k| {
            let w = &p.words[k];
            w.reg_dest == reg_dest::ACCUM0 && w.mux == mux::ZERO && w.data_addr == in_addr
        })
        .collect();
    if starts.len() != bands || starts[0] != 0 {
        return vec![];
    }
    let seqs: Vec<Vec<u8>> = match design.ways {
        Ways::Two => vec![edge_seq(design.low.ty), edge_seq(design.high.ty)],
        Ways::Three => {
            let mut mid = edge_seq(design.mid_low.ty);
            mid.extend(edge_seq(design.mid_high.ty));
            vec![edge_seq(design.low.ty), mid, edge_seq(design.high.ty)]
        }
    };
    (0..bands)
        .map(|b| {
            let (s, e) = (starts[b], if b + 1 < bands { starts[b + 1] } else { p.words.len() });
            let words = p.words[s..e].to_vec();
            let used: HashSet<u16> = words.iter().map(|w| w.coeff_addr).collect();
            let tap = if b == 1 { Tap::Plain } else { Tap::Named };
            Shape {
                class: class.clone(),
                repeat: 0,
                family: Family::XoverBand { dp, tap, seq: seqs[b].clone() },
                words,
                coeffs: p.coeffs.iter().filter(|(_, a)| used.contains(a)).cloned().collect(),
                ins: vec![(1, in_addr)],
                outs: p.outs.get(b).map(|&(_, a)| vec![(b as u16 + 2, a)]).unwrap_or_default(),
                in_delay: vec![],
            }
        })
        .collect()
}

/// Crossover designs covering every band structure: 2-way low × high, 3-way mid (HP × LP edge)
/// with every high structure.
fn crossover_designs() -> Vec<(Crossover, bool)> {
    let structs = edge_structures();
    let first = structs[0].0;
    let mut out = vec![];
    for dp in [false, true] {
        for &(lo, _) in &structs {
            for &(hi, _) in &structs {
                let mut x = Crossover::two_way(first, 800.0, 48_000.0);
                x.low = CrossoverEdge::new(lo, 800.0);
                x.high = CrossoverEdge::new(hi, 800.0);
                out.push((x, dp));
            }
        }
        for &(ml, _) in &structs {
            for &(mh, _) in &structs {
                let mut x = Crossover::three_way(first, 250.0, 3000.0, 48_000.0);
                x.mid_low = CrossoverEdge::new(ml, 250.0);
                x.mid_high = CrossoverEdge::new(mh, 3000.0);
                x.high = CrossoverEdge::new(ml, 3000.0);
                out.push((x, dp));
            }
        }
    }
    out
}

/// One unit of shape-building work.
enum Job {
    Cell(String, u16),
    Eq(u16),
    Aux(u8),
    Xover(Crossover, bool),
    Native(Box<NativeBlock>),
    NativeXover(Box<native::Crossover>),
}

fn probe_shape(p: Probe, class: &str, repeat: u16) -> Shape {
    Shape {
        class: class.into(),
        repeat,
        family: Family::Cell,
        words: p.words,
        coeffs: p.coeffs,
        ins: p.ins,
        outs: p.outs,
        in_delay: vec![],
    }
}

fn run_job(job: &Job) -> Vec<Shape> {
    match job {
        Job::Cell(class, n) => cell_shape(class, *n).into_iter().collect(),
        Job::Eq(bands) => {
            let eq = vec![crate::filter::Biquad::IDENTITY; *bands as usize];
            let add = |ic: &mut Ic| ic.add_multiband_eq(support::MULTIBAND_EQ_CLASS, eq.clone());
            probe_cell(&add, (1, 1))
                .map(|p| probe_shape(p, support::MULTIBAND_EQ_CLASS, *bands))
                .into_iter()
                .collect()
        }
        Job::Aux(ch) => {
            let add = |ic: &mut Ic| ic.add(compile::AUX_ADC_INPUT_CLASS, vec![*ch as f64]);
            probe_cell(&add, (0, 1))
                .map(|p| probe_shape(p, compile::AUX_ADC_INPUT_CLASS, 0))
                .into_iter()
                .collect()
        }
        Job::Xover(design, dp) => crossover_bands(*design, *dp),
        Job::Native(block) => native_shape(block).into_iter().collect(),
        Job::NativeXover(x) => native_crossover_bands(x),
    }
}

/// Run jobs on every core (work-stealing), keeping job order in the result.
fn run_jobs(jobs: &[Job]) -> Vec<Shape> {
    run_jobs_each(jobs).into_iter().flatten().collect()
}

/// [`run_jobs`], one result per job.
fn run_jobs_each(jobs: &[Job]) -> Vec<Vec<Shape>> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(jobs.len()).max(1);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut done: Vec<(usize, Vec<Shape>)> = std::thread::scope(|sc| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                sc.spawn(|| {
                    let mut mine = vec![];
                    loop {
                        let k = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(job) = jobs.get(k) else { break };
                        mine.push((k, run_job(job)));
                    }
                    mine
                })
            })
            .collect();
        workers.into_iter().flat_map(|w| w.join().unwrap_or_default()).collect()
    });
    done.sort_by_key(|(k, _)| *k);
    done.into_iter().map(|(_, s)| s).collect()
}

fn same_body(a: &Shape, b: &Shape) -> bool {
    a.words.len() == b.words.len()
        && a.words.iter().zip(&b.words).all(|(x, y)| x.encode() == y.encode())
        && a.ins.len() == b.ins.len()
        && a.outs.len() == b.outs.len()
}

fn growable(class: &str) -> Option<(u16, u16)> {
    compile::repeat_bounds(class).filter(|_| compile::supports_grow(class))
}

/// The always-loaded library: every non-growable cell, each growable class at its smallest unit
/// count, multi-band EQs, aux-ADC inputs and crossover bands.
fn base_shapes() -> &'static Vec<Arc<Entry>> {
    static BASE: OnceLock<Vec<Arc<Entry>>> = OnceLock::new();
    BASE.get_or_init(|| {
        let mut jobs = vec![];
        for entry in catalog::all() {
            let class = entry.name;
            if class.starts_with("CrossoverFilter") {
                continue;
            }
            match growable(&class) {
                Some((lo, _)) => {
                    // Oscillator-style cells are placed below `repeat_bounds` (SigmaStudio count N
                    // has N-1 outputs), so the 1-unit body is a base shape too.
                    jobs.push(Job::Cell(class.clone(), lo.max(1)));
                    if lo > 1 {
                        jobs.push(Job::Cell(class, 1));
                    }
                }
                None => jobs.push(Job::Cell(class, 0)),
            }
        }
        jobs.extend((1..=MAX_EQ_BANDS).map(Job::Eq));
        jobs.extend((0..4).map(Job::Aux));
        jobs.extend(crossover_designs().into_iter().map(|(x, dp)| Job::Xover(x, dp)));
        let mut out: Vec<Shape> = vec![];
        for s in run_jobs(&jobs) {
            // Crossover designs share bands; keep one shape per band kind.
            if matches!(s.family, Family::XoverBand { .. }) && out.iter().any(|o| o.family == s.family) {
                continue;
            }
            // A unit count the compiler builds as another (e.g. 1 unit of a 2-unit-minimum ladder)
            // is the same body: keep the first.
            if out.iter().any(|o| o.class == s.class && same_body(o, &s)) {
                continue;
            }
            out.push(s);
        }
        out.into_iter().map(|s| Arc::new(Entry::from(s))).collect()
    })
}

/// Every other unit count of the growable classes in `classes`, built on first need and cached.
fn grown_shapes(classes: &[String]) -> Vec<Arc<Entry>> {
    type Cache = Mutex<HashMap<String, Vec<Arc<Entry>>>>;
    static GROWN: OnceLock<Cache> = OnceLock::new();
    static BUILDING: Mutex<()> = Mutex::new(());
    let cache = GROWN.get_or_init(Default::default);
    // One builder at a time: concurrent callers wait and reuse what it built.
    let _building = BUILDING.lock().unwrap_or_else(|e| e.into_inner());
    let missing: Vec<String> = {
        let c = cache.lock().unwrap_or_else(|e| e.into_inner());
        classes.iter().filter(|k| !c.contains_key(*k)).cloned().collect()
    };
    if !missing.is_empty() {
        let jobs: Vec<Job> = missing
            .iter()
            .filter_map(|class| growable(class).map(|(lo, hi)| (class, lo.max(1), hi)))
            .flat_map(|(class, lo, hi)| (lo + 1..=hi).map(move |n| Job::Cell(class.clone(), n)))
            .collect();
        let built = run_jobs(&jobs);
        let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
        for class in &missing {
            c.entry(class.clone()).or_default();
        }
        let base = base_shapes();
        for s in built {
            let dup = base.iter().any(|o| o.class == s.class && same_body(o, &s))
                || c.get(&s.class).is_some_and(|v| v.iter().any(|o| same_body(o, &s)));
            if !dup {
                c.entry(s.class.clone()).or_default().push(Arc::new(Entry::from(s)));
            }
        }
    }
    let c = cache.lock().unwrap_or_else(|e| e.into_inner());
    classes.iter().flat_map(|k| c.get(k).cloned().unwrap_or_default()).collect()
}

/// The shapes to match `prog` against: the base library plus every unit count of each growable
/// class whose smallest shape's first two instruction signatures occur in the program. (Every unit
/// count of a growable class starts with the same two signatures as its smallest — measured over
/// all 993 grown bodies — so this never misses a count.) With `with_native`, also the native
/// bodies whose predicted signatures occur in the program and the folded crossover bands.
fn index_for(prog: &[Word], with_native: bool) -> ShapeIndex {
    const PREFIX: usize = 2;
    static TRIGGERS: OnceLock<Vec<(String, Vec<Sig>)>> = OnceLock::new();
    let triggers = TRIGGERS.get_or_init(|| {
        base_shapes()
            .iter()
            .filter(|s| s.repeat >= 1 && growable(&s.class).is_some())
            .map(|s| (s.class.clone(), s.sigs.iter().take(PREFIX).copied().collect()))
            .collect()
    });
    let sigs: Vec<Sig> = prog.iter().map(sig).collect();
    let mut wanted: Vec<String> = vec![];
    for (class, pre) in triggers {
        if !wanted.contains(class) && sigs.windows(pre.len()).any(|w| w == pre.as_slice()) {
            wanted.push(class.clone());
        }
    }
    let mut shapes = base_shapes().clone();
    shapes.extend(grown_shapes(&wanted));
    if with_native {
        shapes.extend(native_entries(&sigs, None));
        shapes.extend(native_crossover_shapes().iter().cloned());
        shapes.extend(native_run_entries(&sigs));
    }
    ShapeIndex::new(shapes)
}

// ---------------------------------------------------------------------------------------------
// Native blocks
// ---------------------------------------------------------------------------------------------

/// A native block's body, probed in context like a catalog cell.
fn native_shape(block: &NativeBlock) -> Option<Shape> {
    let g = block.generator();
    g.body().ok()?;
    let (ins, outs) = g.pins();
    let add = |ic: &mut Ic| ic.add_native(block.clone());
    let p = probe_cell(&add, (ins.len(), outs.len()))?;
    if p.words.is_empty() {
        return None;
    }
    let mut ic = Ic::new();
    let id = add(&mut ic);
    let in_delay = ic.cell(id).and_then(|c| compile::input_delay_lens(c).ok()).unwrap_or_default();
    Some(Shape {
        class: block.class().to_string(),
        repeat: 0,
        family: Family::Native(Box::new(block.clone())),
        words: p.words,
        coeffs: p.coeffs,
        ins: p.ins,
        outs: p.outs,
        in_delay,
    })
}

/// Largest size probed along a native family (channels, inputs, outputs, sine outputs).
const NATIVE_MAX_SIZE: u16 = native::gain::MAX_CHANNELS;
/// Largest `Native.EQ` band count probed.
const NATIVE_MAX_EQ_BANDS: usize = 10;
/// `Native.Delay` probe length: the line length only moves data addresses, which matching renames.
const NATIVE_PROBE_DELAY: u32 = 8;

/// Native probe settings, by family: settings that differ only in one size (channels, bands,
/// inputs …), smallest first. Each is probed only when its predicted signatures occur in a program
/// ([`native_entries`]). GPIO and aux-ADC blocks are probed on MP0 / channel 0 (matching renames
/// registers, see [`reg_bank`]); crossovers are matched band by band ([`native_crossover_designs`]).
fn native_families() -> Vec<Vec<NativeBlock>> {
    use native::*;
    let sizes = |lo: u16, f: &dyn Fn(u16) -> NativeBlock| (lo..=NATIVE_MAX_SIZE).map(f).collect::<Vec<_>>();
    let one = |b: NativeBlock| vec![b];
    let mut out = vec![];
    for linked in [true, false] {
        for clickless in [false, true] {
            out.push(sizes(1, &|channels| {
                NativeBlock::Gain(Gain { channels, linked, clickless, ..Gain::default() })
            }));
        }
        out.push(sizes(1, &|channels| {
            NativeBlock::Delay(Delay { channels, linked, max_delay: NATIVE_PROBE_DELAY, ..Delay::default() })
        }));
    }
    out.push(sizes(1, &|channels| NativeBlock::Clipper(Clipper { channels, ..Clipper::default() })));
    out.push(sizes(1, &|channels| NativeBlock::FirstOrder(FirstOrder { channels, ..FirstOrder::default() })));
    out.push(sizes(1, &|channels| NativeBlock::FirstOrder(FirstOrder::dc_blocker(channels))));
    for precision in [eq::Precision::Single, eq::Precision::Double] {
        for output_gain in [false, true] {
            for bands in 1..=NATIVE_MAX_EQ_BANDS {
                out.push(sizes(1, &|channels| {
                    NativeBlock::Eq(Equalizer {
                        precision,
                        output_gain,
                        ..Equalizer::parametric(channels, bands)
                    })
                }));
            }
        }
    }
    out.push(one(NativeBlock::Dc(Dc::default())));
    // The mixer: matrix mixes by output count, and by channel count the shapes of the replaced
    // blocks and the presets (one output selecting, crossfading, a demux, a router).
    let mix = |channels: u16, inputs: u16, outputs: u16, clickless: bool| {
        let mut m = Mixer::mix(channels, inputs, outputs);
        if clickless {
            m.outs = vec![mixer::Output { clickless: true, ..mixer::Output::default() }; outputs as usize];
        }
        NativeBlock::Mixer(m)
    };
    for clickless in [false, true] {
        for inputs in 1..=NATIVE_MAX_SIZE {
            out.push(sizes(1, &|outputs| mix(1, inputs, outputs, clickless)));
            out.push(sizes(2, &|channels| mix(channels, inputs, 1, clickless)));
        }
    }
    for pin in [false, true] {
        out.push(sizes(1, &|channels| {
            let mut m = Mixer::crossfade(channels);
            m.out_mut(0).pin = pin;
            NativeBlock::Mixer(m)
        }));
        for inputs in 2..=NATIVE_MAX_SIZE {
            for clickless in [false, true] {
                out.push(sizes(1, &|channels| {
                    let mut m = Mixer::select(channels, inputs, clickless);
                    m.out_mut(0).pin = pin;
                    NativeBlock::Mixer(m)
                }));
            }
            let outputs = inputs;
            out.push(sizes(1, &|channels| {
                NativeBlock::Mixer(Mixer {
                    route: mixer::Route { pin, ..Default::default() },
                    ..Mixer::demux(channels, outputs)
                })
            }));
            if !pin {
                out.push(sizes(1, &|channels| NativeBlock::Mixer(Mixer::router(channels, inputs))));
            }
        }
    }
    for detector in [Detector::Rms, Detector::Peak] {
        for post_gain in [false, true] {
            // A linked detector reads every channel first: its multi-channel bodies start unlike
            // the 1-channel one, so they form their own family.
            for (linked, lo) in [(false, 1), (true, 2)] {
                out.push(sizes(lo, &|channels| {
                    NativeBlock::Compressor(Compressor {
                        channels,
                        detector,
                        linked,
                        post_gain,
                        ..Compressor::default()
                    })
                }));
            }
        }
    }
    out.push(sizes(1, &|outputs| NativeBlock::Sine(Sine { outputs, ..Sine::default() })));
    for shape in oscillator::Shape::ALL {
        out.push(one(NativeBlock::Oscillator(Oscillator::with_shape(shape))));
    }
    for color in [noise::Color::White, noise::Color::Pink] {
        // Several channels share one generator whose code starts unlike the 1-channel one.
        let noise = |channels| NativeBlock::Noise(Noise { channels, color, ..Noise::default() });
        out.push(one(noise(1)));
        out.push(sizes(2, &noise));
    }
    for scale in [sweep::Scale::Linear, sweep::Scale::Log] {
        for burst in [false, true] {
            for trigger_pin in [false, true] {
                out.push(one(NativeBlock::Sweep(Sweep { scale, burst, trigger_pin, ..Sweep::default() })));
            }
        }
    }
    for combine in [Combine::Max, Combine::Sum] {
        for gpio in [None, Some(0)] {
            out.push(sizes(1, &|channels| {
                NativeBlock::SignalDetect(SignalDetect { channels, combine, gpio, ..SignalDetect::default() })
            }));
        }
    }
    for detector in [
        EnvelopeDetector::Rms,
        EnvelopeDetector::Average,
        EnvelopeDetector::Peak,
        EnvelopeDetector::AccuratePeak,
    ] {
        out.push(sizes(1, &|channels| {
            NativeBlock::Envelope(Envelope { channels, detector, ..Envelope::default() })
        }));
    }
    for mode in [CompareMode::Above, CompareMode::Crossing, CompareMode::Zero, CompareMode::NonZero] {
        for hysteresis in [false, true] {
            out.push(sizes(1, &|channels| {
                NativeBlock::Compare(Compare { channels, mode, hysteresis, ..Compare::default() })
            }));
        }
    }
    for op in [MinMaxOp::Max, MinMaxOp::Min, MinMaxOp::AbsMax] {
        out.push(sizes(2, &|inputs| NativeBlock::MinMax(MinMax { op, inputs })));
    }
    out.push(sizes(1, &|inputs| NativeBlock::MinMax(MinMax { op: MinMaxOp::Abs, inputs })));
    for taper in [Taper::Linear, Taper::Log] {
        for smoothing in [false, true] {
            out.push(one(NativeBlock::AuxAdc(AuxAdc { taper, smoothing, ..AuxAdc::default() })));
        }
    }
    for output in [GpioOutput::Levels, GpioOutput::Code] {
        let pins = gpio::MAX_PIN as u16 + 1;
        out.push(
            (1..=pins)
                .map(|n| {
                    NativeBlock::GpioIn(GpioIn { pins: (0..n as u8).collect(), output, ..GpioIn::default() })
                })
                .collect(),
        );
    }
    // Case maps (a Switch / Case or multiplexer selector on GPIO pins): additive, and tables
    // (non-additive, from two pins).
    out.push(
        (1..=gpio::MAX_MAP_PINS as u8)
            .map(|n| NativeBlock::GpioIn(GpioIn::case_map((0..n).collect(), (0..1u16 << n).collect())))
            .collect(),
    );
    out.push(
        (2..=gpio::MAX_MAP_PINS as u8)
            .map(|n| {
                let map = (0..1u16 << n).map(|c| c.min(2)).collect();
                NativeBlock::GpioIn(GpioIn::case_map((0..n).collect(), map))
            })
            .collect(),
    );
    // Pot zones (the same selectors on an aux ADC).
    out.push(
        (1..=aux_adc::MAX_ZONES as u16)
            .map(|n| NativeBlock::AuxAdc(AuxAdc::zones(0, (0..n).collect())))
            .collect(),
    );
    for compare in [false, true] {
        out.push(one(NativeBlock::GpioOut(GpioOut { compare, ..GpioOut::default() })));
    }
    // Settings whose structure keys coincide (a 1-channel block linked or not) are probed once.
    let mut seen = HashSet::new();
    for family in &mut out {
        family.retain(|b| seen.insert(b.generator().structure_key()));
    }
    out.retain(|f| !f.is_empty());
    out
}

/// Single-channel folded `Native.Crossover` designs covering every band structure (as
/// [`crossover_designs`] for SigmaStudio's), both precisions. Unfolded native crossovers run
/// SigmaStudio's band code and match its bands.
fn native_crossover_designs() -> Vec<native::Crossover> {
    crossover_designs()
        .into_iter()
        .map(|(x, dp)| {
            let precision = if dp { native::eq::Precision::Double } else { native::eq::Precision::Single };
            native::Crossover::from_design(&x, 1, precision)
        })
        .collect()
}

/// The section structure (1 = 1st-order section, 2 = biquad) a native crossover edge compiles to.
fn native_edge_seq(ty: CrossoverType) -> Vec<u8> {
    native::crossover::section_shape(ty).iter().map(|&first| if first { 1 } else { 2 }).collect()
}

/// Per band of native crossover `x`: its section structure (a middle band: its high-pass edge's
/// sections, then its low-pass edge's).
fn native_band_seqs(x: &native::Crossover) -> Vec<Vec<u8>> {
    (0..x.ways())
        .map(|b| {
            let mut seq = vec![];
            if let Some(s) = b.checked_sub(1).and_then(|k| x.splits.get(k)) {
                seq.extend(native_edge_seq(s.high_pass.ty));
            }
            if let Some(s) = x.splits.get(b) {
                seq.extend(native_edge_seq(s.low_pass.ty));
            }
            seq
        })
        .collect()
}

/// Cut a single-channel folded native crossover into its band shapes. Sections are numbered
/// across the bands (`B0_3` is section 3), so a band starts at the first word using its first
/// section's coefficients.
fn native_crossover_bands(x: &native::Crossover) -> Vec<Shape> {
    let Some(s) = native_shape(&NativeBlock::Crossover(x.clone())) else { return vec![] };
    let section: HashMap<u16, usize> =
        s.coeffs.iter().filter_map(|(name, a)| Some((*a, name.rsplit_once('_')?.1.parse().ok()?))).collect();
    let seqs = native_band_seqs(x);
    let mut starts = vec![];
    let mut first = 0;
    for seq in &seqs {
        let Some(k) =
            s.words.iter().position(|w| uses_coeff(w) && section.get(&w.coeff_addr) == Some(&first))
        else {
            return vec![];
        };
        starts.push(k);
        first += seq.len();
    }
    if starts.first() != Some(&0) || starts.windows(2).any(|w| w[0] >= w[1]) || s.outs.len() != seqs.len() {
        return vec![];
    }
    let dp = x.precision == native::eq::Precision::Double;
    (0..seqs.len())
        .map(|b| {
            let end = starts.get(b + 1).copied().unwrap_or(s.words.len());
            let words = s.words[starts[b]..end].to_vec();
            let used: HashSet<u16> = words.iter().map(|w| w.coeff_addr).collect();
            Shape {
                class: native::crossover::CLASS.to_string(),
                repeat: 0,
                family: Family::NativeXoverBand { dp, seq: seqs[b].clone() },
                words,
                coeffs: s.coeffs.iter().filter(|(_, a)| used.contains(a)).cloned().collect(),
                ins: s.ins.clone(),
                outs: vec![(b as u16 + 2, s.outs[b].1)],
                in_delay: s.in_delay.clone(),
            }
        })
        .collect()
}

/// Every native probe setting, with the instruction signatures its body is predicted to have.
struct NativeLib {
    blocks: Vec<NativeBlock>,
    /// Per block: its words' [`Sig`]s, predicted from its template (`None` if it doesn't build).
    sigs: Vec<Option<Vec<Sig>>>,
    /// First two signatures → the blocks starting with them (bodies of at least two words).
    by_prefix: HashMap<(Sig, Sig), Vec<usize>>,
    /// One-word bodies.
    single: Vec<usize>,
}

fn native_lib() -> &'static NativeLib {
    static LIB: OnceLock<NativeLib> = OnceLock::new();
    LIB.get_or_init(|| {
        let blocks: Vec<NativeBlock> = native_families().into_iter().flatten().collect();
        // Parsing ~1000 templates takes a moment: spread them (strided, the large ones are
        // grouped) over every core.
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(blocks.len()).max(1);
        let mut sigs: Vec<Option<Vec<Sig>>> = vec![None; blocks.len()];
        let parts: Vec<Vec<(usize, Option<Vec<Sig>>)>> = std::thread::scope(|sc| {
            let workers: Vec<_> = (0..threads)
                .map(|t| {
                    let blocks = &blocks;
                    sc.spawn(move || {
                        (t..blocks.len()).step_by(threads).map(|k| (k, predicted_sigs(&blocks[k]))).collect()
                    })
                })
                .collect();
            workers.into_iter().map(|w| w.join().unwrap_or_default()).collect()
        });
        for (k, s) in parts.into_iter().flatten() {
            sigs[k] = s;
        }
        let mut by_prefix: HashMap<(Sig, Sig), Vec<usize>> = HashMap::new();
        let mut single = vec![];
        for (k, s) in sigs.iter().enumerate() {
            match s.as_deref() {
                Some([a, b, ..]) => by_prefix.entry((*a, *b)).or_default().push(k),
                Some([_]) => single.push(k),
                _ => {}
            }
        }
        NativeLib { blocks, sigs, by_prefix, single }
    })
}

/// The [`Sig`] of each word `block` compiles to, from its template's instruction lines: the
/// fields a signature holds don't depend on the addresses, so every operand is assembled at a
/// placeholder address (checked against probes by `predicted_signatures_are_the_compiled_ones`).
fn predicted_sigs(block: &NativeBlock) -> Option<Vec<Sig>> {
    let cell = crate::schematic::CellInstance {
        cell_type: block.class().to_string(),
        native: Some(block.clone()),
        ..Default::default()
    };
    let sym = crate::asm::SymTab::with_constants();
    compile::process_lines(&cell)
        .ok()?
        .iter()
        .map(|l| crate::asm::encode_line(&placeholder_operands(l), &sym).ok().map(|w| sig(&Word::decode(w))))
        .collect()
}

/// `line` with each `coeff[…]` / `data[…]` operand's address part replaced by `0`, keeping the
/// `xreg` / `yreg` offsets and the bare `coeff[yreg]` / `data[xreg]` registers.
fn placeholder_operands(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = ["coeff[", "data["].iter().filter_map(|k| rest.find(k).map(|i| i + k.len())).min() {
        let Some(close) = rest[at..].find(']') else { break };
        out.push_str(&rest[..at]);
        let inner = &rest[at..at + close];
        let parts: Vec<&str> = inner.split('+').map(str::trim).collect();
        let regs: Vec<&str> = parts.iter().copied().filter(|p| *p == "xreg" || *p == "yreg").collect();
        if regs.len() == parts.len() {
            out.push_str(inner);
        } else {
            out.push('0');
            for r in regs {
                out.push_str(" + ");
                out.push_str(r);
            }
        }
        rest = &rest[at + close..];
    }
    out.push_str(rest);
    out
}

/// The native shapes whose predicted signatures occur in `psigs` at one of `starts` (every
/// position when `None`), probed on first need and cached (a probe compiles the block: up to
/// ~100 ms for the largest).
fn native_entries(psigs: &[Sig], starts: Option<&[usize]>) -> Vec<Arc<Entry>> {
    type Cache = Mutex<HashMap<usize, Option<Arc<Entry>>>>;
    static CACHE: OnceLock<Cache> = OnceLock::new();
    static BUILDING: Mutex<()> = Mutex::new(());
    let lib = native_lib();
    let mut found = vec![false; lib.blocks.len()];
    let all: Vec<usize>;
    let starts = match starts {
        Some(s) => s,
        None => {
            all = (0..psigs.len()).collect();
            &all
        }
    };
    for &p in starts {
        if let Some(&[a, b]) = psigs.get(p..p + 2) {
            for &k in lib.by_prefix.get(&(a, b)).into_iter().flatten() {
                let sigs = lib.sigs[k].as_deref().unwrap_or_default();
                found[k] |= psigs.get(p..p + sigs.len()) == Some(sigs);
            }
        }
        for &k in &lib.single {
            found[k] |= lib.sigs[k].as_deref().is_some_and(|s| psigs.get(p..p + 1) == Some(s));
        }
    }
    let wanted: Vec<usize> = (0..lib.blocks.len()).filter(|&k| found[k]).collect();
    let cache = CACHE.get_or_init(Default::default);
    // One builder at a time: concurrent callers wait and reuse what it built.
    let _building = BUILDING.lock().unwrap_or_else(|e| e.into_inner());
    let missing: Vec<usize> = {
        let c = cache.lock().unwrap_or_else(|e| e.into_inner());
        wanted.iter().copied().filter(|k| !c.contains_key(k)).collect()
    };
    if !missing.is_empty() {
        let jobs: Vec<Job> = missing.iter().map(|&k| Job::Native(Box::new(lib.blocks[k].clone()))).collect();
        let built = run_jobs_each(&jobs);
        let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
        for (&k, shapes) in missing.iter().zip(built) {
            c.insert(k, shapes.into_iter().next().map(|s| Arc::new(Entry::from(s))));
        }
    }
    let c = cache.lock().unwrap_or_else(|e| e.into_inner());
    wanted.iter().filter_map(|k| c.get(k).cloned().flatten()).collect()
}

/// Folded native crossover bands (single-channel probes, one shape per band kind).
fn native_crossover_shapes() -> &'static Vec<Arc<Entry>> {
    static BANDS: OnceLock<Vec<Arc<Entry>>> = OnceLock::new();
    BANDS.get_or_init(|| {
        let jobs: Vec<Job> =
            native_crossover_designs().into_iter().map(|x| Job::NativeXover(Box::new(x))).collect();
        let mut out: Vec<Shape> = vec![];
        for s in run_jobs(&jobs) {
            if !out.iter().any(|o| o.family == s.family) {
                out.push(s);
            }
        }
        out.into_iter().map(|s| Arc::new(Entry::from(s))).collect()
    })
}

/// Most sections in one crossover run: a phase-aligned 6-way's longest is a Linkwitz-Riley 48
/// high-pass, the next split's low-pass and three all-passes (4 + 4 + 3 × 2).
const MAX_RUN_SECTIONS: usize = 16;

/// What [`xover_run_words`] assembled.
struct XoverRun {
    words: Vec<Word>,
    /// `(coeff name, address)` per coefficient (`B0_0` …, sections numbered from 0).
    coeffs: Vec<(String, u16)>,
    input: u16,
    output: Option<u16>,
    /// The input's delay-line length (2, or 1 when the first section is first order).
    in_delay: u16,
}

/// The words of one folded crossover *run*: sections of orders `seq` (1 = first order), each
/// reading the previous one's output history, the first reading the input history, the last
/// storing the output when `store`. Generated by the crossover's own body generator
/// ([`crate::filter::crossover_chains_ir_body`]) for one chain and assembled with a fresh address
/// per symbol, allocated in declaration order (so the input history sits just below the input, as
/// the compiler's shift register puts it). Matching only looks at which operands are equal, so
/// this is the compiled body up to address renaming (`synthesised_runs_are_the_compiled_bands`).
fn xover_run_words(dp: bool, seq: &[u8], store: bool) -> Option<XoverRun> {
    let section = |order: u8| match order {
        1 => crate::filter::Biquad { b0: 0.5, b1: 0.5, b2: 0.0, a1: 0.25, a2: 0.0 },
        _ => crate::filter::Biquad { b0: 0.5, b1: 0.25, b2: 0.125, a1: 0.25, a2: 0.125 },
    };
    let chain = crate::filter::XoChain {
        sections: seq.iter().map(|&o| section(o)).collect(),
        from: None,
        band: store.then_some(0),
        sign: 1.0,
    };
    let (lines, _) = crate::filter::crossover_chains_ir_body(&[chain], dp, 1);
    let mut sym = crate::asm::SymTab::with_constants();
    let mut run = XoverRun { words: vec![], coeffs: vec![], input: 0, output: None, in_delay: 0 };
    // Clear of address 0, so the input history (input − 1, − 2) has addresses.
    let mut next_data = 16u16;
    for line in lines {
        let line = line.replace("_@inst", "");
        if let Some(rest) = line.strip_prefix("#define_data ") {
            let name = rest.split_whitespace().next()?.to_string();
            match name.as_str() {
                "I0_in" => run.input = next_data,
                "O0_out" => run.output = Some(next_data),
                n if n.starts_with("biquad_x_zm") => run.in_delay += 1,
                _ => {}
            }
            sym.data.insert(name, next_data);
            next_data += 1;
        } else if let Some(rest) = line.strip_prefix("#define_spi_coeff ") {
            let name = rest.split_whitespace().next()?.to_string();
            let addr = COEFF_BASE + run.coeffs.len() as u16;
            sym.coeff.insert(name.clone(), addr);
            run.coeffs.push((name, addr));
        } else if !line.starts_with('#') && line != "START_CELL" {
            run.words.push(Word::decode(crate::asm::encode_line(&line, &sym).ok()?));
        }
    }
    Some(run)
}

/// The shape of a folded crossover run ending in an output store ([`xover_run_words`]): a
/// parallel band, or a phase-aligned crossover's band together with the high-pass feeding it and
/// its all-passes.
fn xover_run_shape(dp: bool, seq: &[u8]) -> Option<Shape> {
    let run = xover_run_words(dp, seq, true)?;
    Some(Shape {
        class: native::crossover::CLASS.to_string(),
        repeat: 0,
        family: Family::NativeXoverBand { dp, seq: seq.to_vec() },
        words: run.words,
        coeffs: run.coeffs,
        ins: vec![(1, run.input)],
        outs: vec![(2, run.output?)],
        in_delay: vec![run.in_delay],
    })
}

/// One section of a folded crossover run: precision, order (1 or 2), whether the band's output
/// store follows, and its words' signatures.
struct RunAtom {
    dp: bool,
    order: u8,
    store: bool,
    sigs: Vec<Sig>,
}

fn run_atoms() -> &'static Vec<RunAtom> {
    static ATOMS: OnceLock<Vec<RunAtom>> = OnceLock::new();
    ATOMS.get_or_init(|| {
        let mut out = vec![];
        // Store variants first: without the store, a section's words are a prefix of them.
        for store in [true, false] {
            for dp in [false, true] {
                for order in [1u8, 2] {
                    if let Some(run) = xover_run_words(dp, &[order], store) {
                        out.push(RunAtom { dp, order, store, sigs: run.words.iter().map(sig).collect() });
                    }
                }
            }
        }
        out
    })
}

/// The section structures of the crossover runs `psigs` may hold: from every position, sections
/// of one precision whose signatures follow each other, up to the first one storing an output.
/// Signatures only, so cheap; shapes are then built for these structures alone.
fn xover_run_seqs(psigs: &[Sig]) -> Vec<(bool, Vec<u8>)> {
    let atoms = run_atoms();
    let mut found: Vec<(bool, Vec<u8>)> = vec![];
    for start in 0..psigs.len() {
        for dp in [false, true] {
            let mut at = start;
            let mut seq = vec![];
            while seq.len() < MAX_RUN_SECTIONS {
                let fits = |a: &&RunAtom| a.dp == dp && psigs.get(at..at + a.sigs.len()) == Some(&a.sigs[..]);
                let Some(atom) = atoms.iter().find(fits) else { break };
                seq.push(atom.order);
                at += atom.sigs.len();
                if atom.store {
                    if !found.iter().any(|(d, s)| *d == dp && *s == seq) {
                        found.push((dp, seq.clone()));
                    }
                    break;
                }
            }
        }
    }
    found
}

/// Crossover run shapes for the runs `psigs` may hold ([`xover_run_seqs`]) that the probed bands
/// ([`native_crossover_shapes`]) don't cover: the phase-aligned crossovers' chained bands, whose
/// section structures are too many to probe ahead (one per combination of the split types a band
/// runs through). Built without compiling, and cached.
fn native_run_entries(psigs: &[Sig]) -> Vec<Arc<Entry>> {
    type Cache = Mutex<HashMap<(bool, Vec<u8>), Option<Arc<Entry>>>>;
    static CACHE: OnceLock<Cache> = OnceLock::new();
    let probed = native_crossover_shapes();
    let wanted: Vec<(bool, Vec<u8>)> = xover_run_seqs(psigs)
        .into_iter()
        .filter(|(dp, seq)| {
            let family = Family::NativeXoverBand { dp: *dp, seq: seq.clone() };
            !probed.iter().any(|p| p.family == family)
        })
        .collect();
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    wanted
        .into_iter()
        .filter_map(|key| {
            if let Some(e) = cache.get(&key) {
                return e.clone();
            }
            let entry = xover_run_shape(key.0, &key.1).map(|s| Arc::new(Entry::from(s)));
            cache.insert(key, entry.clone());
            entry
        })
        .collect()
}

/// The settings of native shape `shape`'s block as matched by `maps`: the registers the program
/// uses (probes read GPIO / aux-ADC 0) and a delay's line length (probes use
/// [`NATIVE_PROBE_DELAY`]: channel 0's line is read at `line + xreg` and written at
/// `line + max`).
fn settle(block: &NativeBlock, shape: &Shape, maps: &Maps) -> NativeBlock {
    match retarget(block, &maps.regs) {
        NativeBlock::Delay(mut d) => {
            let line = shape
                .words
                .iter()
                .find(|w| w.reg_dest != reg_dest::DATA && uses_data(w) && w.coeff_off_en == 1);
            let max = line.and_then(|w| {
                let at = |t: u16| maps.data.get(&t).copied();
                at(w.data_addr + NATIVE_PROBE_DELAY as u16)?.checked_sub(at(w.data_addr)?)
            });
            if let Some(max) = max.filter(|&m| m > 0) {
                d.max_delay = u32::from(max);
            }
            NativeBlock::Delay(d)
        }
        b => b,
    }
}

/// `block` with the registers the program uses (its probe read GPIO / aux-ADC 0).
fn retarget(block: &NativeBlock, regs: &HashMap<u16, u16>) -> NativeBlock {
    let map = |base: u16, k: u8| regs.get(&(base + u16::from(k))).map_or(k, |&a| (a - base) as u8);
    match block.clone() {
        NativeBlock::GpioIn(mut g) => {
            g.pins = g.pins.iter().map(|&p| map(GPIO_IN, p)).collect();
            NativeBlock::GpioIn(g)
        }
        NativeBlock::GpioOut(mut g) => {
            g.pin = map(GPIO_OUT, g.pin);
            NativeBlock::GpioOut(g)
        }
        NativeBlock::AuxAdc(mut a) => {
            a.channel = map(AUX_ADC, a.channel);
            NativeBlock::AuxAdc(a)
        }
        NativeBlock::SignalDetect(mut d) => {
            d.gpio = d.gpio.map(|p| map(GPIO_OUT, p));
            NativeBlock::SignalDetect(d)
        }
        b => b,
    }
}

/// A native block's structural settings, for [`ReconCell::detail`] (its structure key without the
/// class).
fn settings_of(b: &NativeBlock) -> String {
    let key = b.generator().structure_key();
    key.strip_prefix(b.class()).map_or(key.clone(), |k| k.trim().to_string())
}

/// Give native cells and groups their `spi_map` coefficient names (`Gain2_gain`). The per-class
/// ordinal is the block's rank among the class's blocks in the program, reading it as a native
/// design: a native group counts for its class, and so does a SigmaStudio cell whose code a native
/// block shares (each class among its twins), since a native design's small blocks often compile
/// to SigmaStudio's code.
fn name_native_params(cells: &mut [ReconCell], groups: &mut [NativeGroup]) {
    let mut ord: HashMap<&'static str, u16> = HashMap::new();
    let mut bump = |class: &'static str| {
        let n = ord.entry(class).or_default();
        *n += 1;
        *n
    };
    let rename = |params: &mut Vec<(String, u16)>, class: &str, n: u16| {
        for (name, _) in params.iter_mut() {
            *name = native::spi_name(class, n, name);
        }
    };
    let mut k = 0;
    while k < cells.len() {
        if let Some(class) = cells[k].native.as_ref().map(NativeBlock::class) {
            let n = bump(class);
            rename(&mut cells[k].params, class, n);
            k += 1;
            continue;
        }
        let starting: Vec<usize> = (0..groups.len()).filter(|&g| groups[g].cells.start == k).collect();
        if !starting.is_empty() {
            let mut numbered: HashMap<&'static str, u16> = HashMap::new();
            for &g in &starting {
                let class = groups[g].block.class();
                let n = *numbered.entry(class).or_insert_with(|| bump(class));
                rename(&mut groups[g].params, class, n);
            }
            k = starting.iter().map(|&g| groups[g].cells.end).max().unwrap_or(k + 1);
            continue;
        }
        let classes: std::collections::BTreeSet<&'static str> = cells[k]
            .native_twins
            .iter()
            .filter_map(|key| native::classes().find(|c| key.split_whitespace().next() == Some(*c)))
            .collect();
        for class in classes {
            bump(class);
        }
        k += 1;
    }
}

/// Native readings of the SigmaStudio cells in a cover: every native body (whose signatures occur
/// in the program) that matches exactly a run of contiguous cells. One cell → its
/// [`ReconCell::native_twins`]; several → a [`NativeGroup`] (the longest runs, not overlapping).
fn native_readings(
    prog: &[Word],
    cells: &mut [ReconCell],
    shapes: &[Option<Arc<Entry>>],
) -> Vec<NativeGroup> {
    let psigs: Vec<Sig> = prog.iter().map(sig).collect();
    let is_cell = |k: usize| shapes[k].as_deref().is_some_and(|e| e.family == Family::Cell);
    let starts: Vec<(usize, usize)> =
        (0..cells.len()).filter(|&k| is_cell(k)).map(|k| (cells[k].start, k)).collect();
    // The end of span `start..end` without its trailing NOPs.
    let footprint = |start: usize, mut end: usize| {
        while end > start && is_nop(&prog[end - 1]) {
            end -= 1;
        }
        end
    };
    let mut groups: Vec<NativeGroup> = vec![];
    let mut twins: Vec<(usize, String)> = vec![];
    let at: Vec<usize> = starts.iter().map(|&(s, _)| s).collect();
    for e in native_entries(&psigs, Some(&at)) {
        let Family::Native(b) = &e.family else { continue };
        for &(start, k) in &starts {
            if psigs[start] != e.sigs[0] {
                continue;
            }
            let Some(maps) = window_match(&e, prog, &psigs, start) else { continue };
            let end = footprint(start, start + e.words.len());
            let mut j = k + 1;
            while j < cells.len()
                && is_cell(j)
                && cells[j].start == cells[j - 1].start + cells[j - 1].len
                && cells[j].start < end
            {
                j += 1;
            }
            if footprint(cells[j - 1].start, cells[j - 1].start + cells[j - 1].len) != end {
                continue;
            }
            let block = settle(b, &e, &maps);
            if j - k == 1 {
                twins.push((k, block.generator().structure_key()));
                continue;
            }
            let params = e
                .coeffs
                .iter()
                .filter_map(|(n, t)| maps.coeff.get(t).map(|&p| (n.clone(), p.saturating_sub(COEFF_BASE))))
                .collect();
            let key = block.generator().structure_key();
            if !groups.iter().any(|g| g.cells == (k..j) && g.block.generator().structure_key() == key) {
                groups.push(NativeGroup { cells: k..j, block, params });
            }
        }
    }
    for (k, key) in twins {
        if !cells[k].native_twins.contains(&key) {
            cells[k].native_twins.push(key);
        }
    }
    for c in cells.iter_mut() {
        c.native_twins.sort();
    }
    // Earliest, then longest runs first; a run overlapping a kept one is a sub-reading of it (a
    // 5-band EQ also reads as a 2- and a 3-band one), unless it is that run again (another block
    // with the same code).
    groups.sort_by_key(|g| {
        (g.cells.start, std::cmp::Reverse(g.cells.end), g.block.generator().structure_key())
    });
    let mut kept: Vec<std::ops::Range<usize>> = vec![];
    groups.retain(|g| {
        let ok = kept.iter().all(|r| *r == g.cells || r.end <= g.cells.start || g.cells.end <= r.start);
        if ok && !kept.contains(&g.cells) {
            kept.push(g.cells.clone());
        }
        ok
    });
    groups
}

/// Largest multi-band EQ recognised.
const MAX_EQ_BANDS: u16 = 16;

/// Instruction fields that must match exactly (everything but the operand addresses).
type Sig = (u8, u8, u8, u8, u8, u8, u8, u8, u8);

fn sig(w: &Word) -> Sig {
    (
        w.reg_dest,
        w.mux,
        w.subtract,
        w.data_off_en,
        w.coeff_off_en,
        w.skip_on_cond,
        w.swap_on_cond,
        w.update_cond,
        w.cond_sel,
    )
}

struct ShapeIndex {
    shapes: Vec<Arc<Entry>>,
    /// First-word signature → shapes starting with it.
    by_first: HashMap<Sig, Vec<usize>>,
}

impl ShapeIndex {
    fn new(shapes: Vec<Arc<Entry>>) -> ShapeIndex {
        let mut by_first: HashMap<Sig, Vec<usize>> = HashMap::new();
        for (i, s) in shapes.iter().enumerate() {
            by_first.entry(s.sigs[0]).or_default().push(i);
        }
        ShapeIndex { shapes, by_first }
    }
}

// ---------------------------------------------------------------------------------------------
// Matching
// ---------------------------------------------------------------------------------------------

/// Whether a decoded instruction reads a coeff operand.
fn uses_coeff(w: &Word) -> bool {
    matches!(
        w.reg_dest,
        reg_dest::ACCUM0 | reg_dest::ACCUM1 | reg_dest::ACCUM2 | reg_dest::DBREG | reg_dest::XREG
    )
}

/// Whether a decoded instruction references a data-RAM address (MAC operand or store target).
fn uses_data(w: &Word) -> bool {
    matches!(
        w.reg_dest,
        reg_dest::ACCUM0
            | reg_dest::ACCUM1
            | reg_dest::ACCUM2
            | reg_dest::DBREG
            | reg_dest::DATA
            | reg_dest::YREG
    )
}

/// Template ↔ program address correspondence. `loose` template addresses (input pins) may share a
/// program address with another template address.
struct Binding<'a> {
    t2p: HashMap<u16, u16>,
    p2t: HashMap<u16, u16>,
    loose: Option<&'a HashSet<u16>>,
}

impl<'a> Binding<'a> {
    fn new(loose: Option<&'a HashSet<u16>>) -> Self {
        Binding { t2p: HashMap::new(), p2t: HashMap::new(), loose }
    }

    fn bind(&mut self, t: u16, p: u16) -> bool {
        if let Some(&x) = self.t2p.get(&t) {
            return x == p;
        }
        let is_loose = |a: &u16| self.loose.is_some_and(|l| l.contains(a));
        if let Some(other) = self.p2t.get(&p) {
            if !(is_loose(&t) || is_loose(other)) {
                return false;
            }
        } else {
            self.p2t.insert(p, t);
        }
        self.t2p.insert(t, p);
        true
    }
}

/// Coeff and data address maps of a successful match.
struct Maps {
    coeff: HashMap<u16, u16>,
    data: HashMap<u16, u16>,
    /// Hardware registers a native shape was matched to (template → program address): GPIO and
    /// aux-ADC inputs (coeff space), GPIO outputs (`regout`, data space).
    regs: HashMap<u16, u16>,
}

/// A named (param-RAM) coefficient: 512 + N for the 1024 param-RAM words.
fn is_named_coeff(a: u16) -> bool {
    (COEFF_BASE..COEFF_BASE + 1024).contains(&a)
}

/// Coeff address of `GPIO_0` (MP0 as an input), `GPIO_0..=GPIO_11` in a row (`asm`'s symbol table).
const GPIO_IN: u16 = 1544;
/// Coeff address of `AUX_ADC_0`, `AUX_ADC_0..=AUX_ADC_3` in a row.
const AUX_ADC: u16 = 1557;
/// Data address of `regout[GPIO_0]` (MP0 as an output), `GPIO_0..=GPIO_11` in a row.
const GPIO_OUT: u16 = 8152;

/// The register bank an address belongs to (`coeff` space or `regout` data space), if any.
fn reg_bank(a: u16, coeff: bool) -> Option<(u16, u16)> {
    let banks: &[(u16, u16)] = if coeff { &[(GPIO_IN, 12), (AUX_ADC, 4)] } else { &[(GPIO_OUT, 12)] };
    banks.iter().copied().find(|&(base, n)| (base..base + n).contains(&a))
}

fn window_match(entry: &Entry, prog: &[Word], psigs: &[Sig], start: usize) -> Option<Maps> {
    let n = entry.words.len();
    if start + n > prog.len() || entry.sigs[..] != psigs[start..start + n] {
        return None;
    }
    let mut coeff = Binding::new(None);
    let mut data = Binding::new(Some(&entry.inputs));
    let mut regs = Binding::new(None);
    let renamable = entry.family.native();
    // A register of a native shape may be any register of the same bank (bijectively).
    let mut fixed = |t: u16, p: u16, coeff_space: bool| {
        t == p
            || (renamable
                && reg_bank(t, coeff_space).is_some()
                && reg_bank(t, coeff_space) == reg_bank(p, coeff_space)
                && regs.bind(t, p))
    };
    for (t, p) in entry.words.iter().zip(&prog[start..start + n]) {
        if uses_coeff(t) {
            if !is_named_coeff(t.coeff_addr) || !is_named_coeff(p.coeff_addr) {
                // ROM constants and the special coeff registers (INTFACE/GPIO/AUX_ADC, the `yreg`
                // indirect read at 2047) are fixed addresses.
                if !fixed(t.coeff_addr, p.coeff_addr, true) {
                    return None;
                }
            } else if !coeff.bind(t.coeff_addr, p.coeff_addr) {
                return None;
            }
        }
        if uses_data(t) {
            if !data.bind(t.data_addr, p.data_addr) {
                return None;
            }
        } else if !fixed(t.data_addr, p.data_addr, false) {
            return None;
        }
    }
    Some(Maps { coeff: coeff.t2p, data: data.t2p, regs: regs.t2p })
}

fn is_nop(w: &Word) -> bool {
    // A NOP decodes to all-zero fields except cond_sel (0 or 1) — no store, no operands.
    w.reg_dest == reg_dest::OUT && w.mux == mux::ZERO && w.data_addr == 0 && w.coeff_addr == 0
}

fn is_input_read(w: &Word) -> bool {
    w.reg_dest == reg_dest::DATA && w.mux == mux::SER_PORT
}

fn is_digout(w: &Word) -> bool {
    w.reg_dest == reg_dest::OUT && w.data_addr >= DIGOUT_START
}

/// How implausible a shape match is, beyond explaining its words: data it reads that another cell
/// writes but that isn't one of its input pins (it would have to be an input), and whether every
/// input it has is dangling (nothing outside it writes them).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
struct Fit {
    unexplained_reads: u16,
    dangling: bool,
}

/// A candidate span at one program position.
#[derive(Clone, Copy)]
enum Cand {
    Input,
    Output(usize),
    /// A shape, with its implausibility (see [`Fit`]).
    Shape(usize, Fit),
}

impl Cand {
    fn len(self, idx: &ShapeIndex) -> usize {
        match self {
            Cand::Input => 1,
            Cand::Output(n) => n,
            Cand::Shape(s, _) => idx.shapes[s].words.len(),
        }
    }
}

/// Reconstruct the cell graph from a raw program image (up to 1024 40-bit words).
///
/// SigmaStudio's cells are tried first. Only when they leave words unexplained, or two cells
/// share a parameter address (no two SigmaStudio cells do; a multi-channel native block's
/// channels do), are native block bodies tried as well, so a program SigmaStudio could have
/// compiled always reads as SigmaStudio cells.
pub fn reconstruct(program: &[u64]) -> Reconstruction {
    let prog: Vec<Word> = program.iter().map(|&w| Word::decode(w)).collect();
    let found = cover(&prog, &index_for(&prog, false));
    if found.sigma_studio_like() {
        return finish(&prog, found);
    }
    finish(&prog, cover(&prog, &index_for(&prog, true)))
}

/// The chosen cover of a program: its spans and the shape behind each.
struct Cover {
    cells: Vec<ReconCell>,
    shapes: Vec<Option<Arc<Entry>>>,
}

impl Cover {
    /// Every word explained and no parameter address shared between two cells.
    fn sigma_studio_like(&self) -> bool {
        if self.cells.iter().any(|c| c.category == Category::Unmatched) {
            return false;
        }
        let mut owner: HashMap<u16, usize> = HashMap::new();
        for (k, c) in self.cells.iter().enumerate() {
            for &(_, a) in &c.params {
                if *owner.entry(a).or_insert(k) != k {
                    return false;
                }
            }
        }
        true
    }
}

fn cover(prog: &[Word], idx: &ShapeIndex) -> Cover {
    let n = prog.len();

    // Where each data address is written (stores and IC input reads), to tell fed inputs from
    // dangling ones.
    let mut writers: HashMap<u16, Vec<usize>> = HashMap::new();
    for (k, w) in prog.iter().enumerate() {
        if w.reg_dest == reg_dest::DATA {
            writers.entry(w.data_addr).or_default().push(k);
        }
    }

    // Every candidate at every position (nothing past the last real instruction can explain a word).
    let psigs: Vec<Sig> = prog.iter().map(sig).collect();
    let used = prog.iter().rposition(|w| !is_nop(w)).map_or(0, |k| k + 1);
    let cands: Vec<Vec<Cand>> = (0..n)
        .map(|i| {
            let w = &prog[i];
            let mut v = vec![];
            if i >= used {
                return v;
            }
            // Some bodies start with a NOP, so shapes are tried everywhere; boundary glue never is.
            let nop = is_nop(w);
            if !nop && is_input_read(w) {
                v.push(Cand::Input);
            }
            if !nop
                && w.reg_dest == reg_dest::ACCUM0
                && w.mux == mux::ZERO
                && i + 1 < n
                && is_digout(&prog[i + 1])
            {
                v.push(Cand::Output(2));
            }
            if !nop && is_digout(w) {
                v.push(Cand::Output(1));
            }
            if let Some(list) = idx.by_first.get(&sig(w)) {
                for &s in list {
                    let shape = &idx.shapes[s];
                    let Some(maps) = window_match(shape, prog, &psigs, i) else { continue };
                    let span = i..i + shape.words.len();
                    let fed = |&(_, t): &(u16, u16)| {
                        maps.data.get(&t).is_some_and(|a| {
                            writers.get(a).is_some_and(|ws| ws.iter().any(|w| !span.contains(w)))
                        })
                    };
                    let dangling = !shape.ins.is_empty() && !shape.ins.iter().any(fed);
                    let inputs = &shape.inputs;
                    let external =
                        |a: &u16| writers.get(a).is_some_and(|ws| ws.iter().any(|w| !span.contains(w)));
                    let unexplained: HashSet<u16> = shape
                        .words
                        .iter()
                        .filter(|t| {
                            uses_data(t) && t.reg_dest != reg_dest::DATA && !inputs.contains(&t.data_addr)
                        })
                        .filter_map(|t| maps.data.get(&t.data_addr))
                        .filter(|a| external(a))
                        .copied()
                        .collect();
                    let fit = Fit { unexplained_reads: unexplained.len() as u16, dangling };
                    v.push(Cand::Shape(s, fit));
                }
            }
            v
        })
        .collect();

    // Non-NOP words in a span, via prefix sums.
    let nonnop = nonnop_prefix(prog);

    // Best cover of prog[i..]: maximise explained words, then prefer plausible readings (fewest
    // reads of other cells' data that aren't input pins, fewest cells whose inputs are all
    // dangling — e.g. one wide grown cell standing in for several independent sources), then
    // fewest spans, then fewest native spans (a SigmaStudio cell over native code that coincides).
    // Last tie-break: account for more words (a cell whose body includes NOPs over the same
    // instructions without them).
    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    struct Score {
        matched: usize,
        unexplained: std::cmp::Reverse<usize>,
        dangling: std::cmp::Reverse<usize>,
        spans: std::cmp::Reverse<usize>,
        native: std::cmp::Reverse<usize>,
        covered: usize,
    }
    use std::cmp::Reverse as R;
    let zero = Score { matched: 0, unexplained: R(0), dangling: R(0), spans: R(0), native: R(0), covered: 0 };
    let mut best = vec![zero; n + 1];
    let mut choice: Vec<Option<Cand>> = vec![None; n + 1];
    for i in (0..n).rev() {
        best[i] = best[i + 1];
        for &c in &cands[i] {
            let len = c.len(idx);
            let next = best[i + len];
            let (fit, native) = match c {
                Cand::Shape(s, f) => (f, idx.shapes[s].family.native()),
                _ => (Fit::default(), false),
            };
            let score = Score {
                matched: next.matched + nonnop[i + len] - nonnop[i],
                unexplained: R(next.unexplained.0 + fit.unexplained_reads as usize),
                dangling: R(next.dangling.0 + fit.dangling as usize),
                spans: R(next.spans.0 + 1),
                native: R(next.native.0 + native as usize),
                covered: next.covered + len,
            };
            if score > best[i] {
                best[i] = score;
                choice[i] = Some(c);
            }
        }
    }

    // Walk the chosen cover.
    let mut cells: Vec<ReconCell> = vec![];
    let mut shapes: Vec<Option<Arc<Entry>>> = vec![]; // the shape behind each cell
    let mut channel = 0u16;
    let mut i = 0;
    while i < n {
        match choice[i] {
            None => {
                if !is_nop(&prog[i]) {
                    cells.push(ReconCell::boundary(i, 1, Category::Unmatched));
                    shapes.push(None);
                }
                i += 1;
            }
            Some(Cand::Input) => {
                channel += 1;
                let mut c = ReconCell::boundary(i, 1, Category::InputRead);
                c.pins_out = vec![(channel, prog[i].data_addr)];
                cells.push(c);
                shapes.push(None);
                i += 1;
            }
            Some(Cand::Output(len)) => {
                let mut c = ReconCell::boundary(i, len, Category::OutputStore);
                let store = &prog[i + len - 1];
                c.digout = Some(store.data_addr - DIGOUT_START);
                if len == 2 {
                    c.pins_in = vec![(1, prog[i].data_addr)];
                }
                cells.push(c);
                shapes.push(None);
                i += len;
            }
            Some(Cand::Shape(si, chosen_fit)) => {
                let s = &idx.shapes[si];
                let len = s.words.len();
                let maps = window_match(s, prog, &psigs, i).expect("chosen candidate matches");
                // Every class whose shape (same length, same kind) also matches here.
                // Twins: same kind, covering the same instructions (trailing NOPs aside).
                let footprint = |l: usize| {
                    let mut end = i + l;
                    while end > i && is_nop(&prog[end - 1]) {
                        end -= 1;
                    }
                    end
                };
                let mut classes = vec![s.class.clone()];
                for &c in &cands[i] {
                    if let Cand::Shape(o, f) = c {
                        let os = &idx.shapes[o];
                        if f <= chosen_fit
                            && os.family.kind() == s.family.kind()
                            && footprint(os.words.len()) == footprint(len)
                            && !classes.contains(&os.class)
                        {
                            classes.push(os.class.clone());
                        }
                    }
                }
                let params = s
                    .coeffs
                    .iter()
                    .filter_map(|(name, t)| {
                        maps.coeff.get(t).map(|&p| (name.clone(), p.saturating_sub(COEFF_BASE)))
                    })
                    .collect::<Vec<_>>();
                // A pin slot the code only reaches by indexed addressing (muxes, shift registers)
                // isn't named in any word: place it by the cell's own allocation offset (its slots
                // keep their template layout), i.e. the most common template→program shift.
                let pin_slots: HashSet<u16> = s.ins.iter().chain(&s.outs).map(|&(_, a)| a).collect();
                let mut shifts: HashMap<i32, usize> = HashMap::new();
                for (&t, &p) in &maps.data {
                    if !pin_slots.contains(&t) {
                        *shifts.entry(p as i32 - t as i32).or_default() += 1;
                    }
                }
                let shift = shifts.into_iter().max_by_key(|&(d, n)| (n, -d.abs())).map(|(d, _)| d);
                let named: HashSet<u16> =
                    s.ins.iter().chain(&s.outs).filter_map(|(_, t)| maps.data.get(t).copied()).collect();
                let pin = |&(pin, t): &(u16, u16)| {
                    let addr = maps.data.get(&t).copied().or_else(|| {
                        // An inferred slot that lands on another pin's slot is a wrong guess.
                        u16::try_from(t as i32 + shift?).ok().filter(|a| !named.contains(a))
                    });
                    addr.map(|a| (pin, a))
                };
                let mut c = ReconCell::boundary(i, len, Category::Other);
                c.candidates = classes;
                c.params = params;
                c.repeat = s.repeat;
                c.pins_in = s.ins.iter().filter_map(pin).collect();
                c.pins_out = s.outs.iter().filter_map(pin).collect();
                c.category = classify(s, &c.params);
                if let Family::Native(b) = &s.family {
                    let b = settle(b, s, &maps);
                    c.detail = Some(settings_of(&b));
                    c.native = Some(b);
                }
                cells.push(c);
                shapes.push(Some(idx.shapes[si].clone()));
                i += len;
            }
        }
    }
    Cover { cells, shapes }
}

/// `nonnop[k]` = non-NOP words in `prog[..k]`.
fn nonnop_prefix(prog: &[Word]) -> Vec<usize> {
    let mut nonnop = vec![0usize; prog.len() + 1];
    for (i, w) in prog.iter().enumerate() {
        nonnop[i + 1] = nonnop[i] + usize::from(!is_nop(w));
    }
    nonnop
}

/// Group, wire and index a cover.
fn finish(prog: &[Word], found: Cover) -> Reconstruction {
    let Cover { cells, shapes } = found;
    let (cells, shapes) = group_crossovers(cells, &shapes);
    let (mut cells, shapes) = group_native_crossovers(prog, cells, &shapes);
    let mut native_groups = native_readings(prog, &mut cells, &shapes);
    name_native_params(&mut cells, &mut native_groups);

    let nets = wire(&cells);

    let mut controls: Vec<Control> = vec![];
    for (ci, c) in cells.iter().enumerate() {
        for (name, addr) in &c.params {
            controls.push(Control { addr: *addr, cell: ci, coeff: name.clone() });
        }
    }
    controls.sort_by_key(|c| c.addr);

    let nonnop = nonnop_prefix(prog);
    let total_nonnop_words = nonnop[prog.len()];
    let matched_words = cells
        .iter()
        .filter(|c| !matches!(c.category, Category::Unmatched))
        .map(|c| nonnop[c.start + c.len] - nonnop[c.start])
        .sum();
    Reconstruction { cells, controls, nets, matched_words, total_nonnop_words, native_groups }
}

/// How a cell can serve as one crossover band: double precision, whether its tap reads through a
/// named coeff (`LowInvert`/`HighInvert` — the LOW and 3-way HIGH bands compile identically), and
/// its section orders. A multi-band EQ body is exactly a single-precision plain band.
fn as_band(cell: &ReconCell, shape: Option<&Shape>) -> Option<(bool, bool, Vec<u8>)> {
    let shape = shape?;
    match &shape.family {
        Family::XoverBand { dp, tap, seq } => Some((*dp, *tap != Tap::Plain, seq.clone())),
        Family::Cell if shape.class == support::MULTIBAND_EQ_CLASS => {
            Some((false, false, vec![2; cell.repeat as usize]))
        }
        Family::Cell | Family::Native(_) | Family::NativeXoverBand { .. } => None,
    }
}

/// Merge folded native crossover bands back into `Native.Crossover` cells, and the channels of a
/// multi-channel SigmaStudio crossover (which share its coefficients) into one cell.
///
/// A native crossover's channels run one after the other, each its bands in order, every channel
/// reading its own input with the first channel's coefficients. So within a run of contiguous
/// bands, the band count is the distance to the first band using the first band's coefficients
/// again (else the bands sharing the first input), and channels follow while the coefficients
/// repeat. Phase-aligned crossovers are recognised first, by their chaining
/// ([`aligned_crossover`]).
fn group_native_crossovers(
    prog: &[Word],
    cells: Vec<ReconCell>,
    shapes: &[Option<Arc<Entry>>],
) -> (Vec<ReconCell>, Vec<Option<Arc<Entry>>>) {
    let n = cells.len();
    let band = |k: usize| match shapes[k].as_deref().map(|e| &e.family) {
        Some(Family::NativeXoverBand { dp, seq }) => Some((*dp, seq.clone())),
        _ => None,
    };
    let input = |k: usize| cells[k].pins_in.first().map(|&(_, a)| a);
    let addrs = |k: usize| cells[k].params.iter().map(|&(_, a)| a).collect::<Vec<u16>>();
    let next_to = |k: usize| k + 1 < n && cells[k + 1].start == cells[k].start + cells[k].len;
    let mut out: Vec<ReconCell> = vec![];
    let mut out_shapes: Vec<Option<Arc<Entry>>> = vec![];
    let mut k = 0;
    while k < n {
        // SigmaStudio crossovers: a later channel reads its own input with the same coefficients.
        if cells[k].category == Category::Crossover && cells[k].native.is_none() && band(k).is_none() {
            let mut channels = 1;
            while k + channels < n
                && next_to(k + channels - 1)
                && cells[k + channels].candidates == cells[k].candidates
                && addrs(k + channels) == addrs(k)
            {
                channels += 1;
            }
            out.push(if channels > 1 { merge_channels(&cells[k..k + channels]) } else { cells[k].clone() });
            out_shapes.push(if channels > 1 { None } else { shapes[k].clone() });
            k += channels;
            continue;
        }
        let Some((dp, _)) = band(k) else {
            out.push(cells[k].clone());
            out_shapes.push(shapes[k].clone());
            k += 1;
            continue;
        };
        let mut end = k + 1;
        while end < n && band(end).is_some_and(|b| b.0 == dp) && next_to(end - 1) {
            end += 1;
        }
        let runs: Vec<XoverRunCell> = (k..end)
            .map(|j| XoverRunCell {
                seq: band(j).expect("a band").1,
                input: input(j),
                sections: section_outputs(prog, &cells[j]),
                coeffs: addrs(j),
            })
            .collect();
        if let Some((types, channels)) = aligned_crossover(&runs) {
            let ways = types.len() + 1;
            let seqs: Vec<Vec<u8>> = runs[..ways].iter().map(|r| r.seq.clone()).collect();
            let precision = if dp { native::eq::Precision::Double } else { native::eq::Precision::Single };
            let mut x = native::Crossover::with_ways(channels as u16, ways);
            x.precision = precision;
            x.phase_aligned = true;
            for (s, &ty) in x.splits.iter_mut().zip(&types) {
                s.low_pass.ty = ty;
                s.high_pass.ty = ty;
            }
            let splits = types.iter().map(|t| format!("{t:?}")).collect::<Vec<_>>().join(", ");
            let note = format!("splits {splits}");
            out.push(crossover_cell(
                &cells[k..k + channels * ways],
                &seqs,
                channels,
                NativeBlock::Crossover(x),
                &note,
            ));
            out_shapes.push(None);
            k += channels * ways;
            continue;
        }
        let same_input = (k..end).take_while(|&j| input(j) == input(k)).count();
        // Without a second channel to give the period, the most bands reading the input that make
        // one crossover (a run of mono crossovers on one input reads as few, wide ones).
        let max_ways = native::crossover::MAX_WAYS;
        let fits = |w: usize| {
            native_crossover_seqs(&(k..k + w).map(|j| band(j).expect("a band").1).collect::<Vec<_>>())
        };
        let ways = match (k + 1..end).find(|&j| addrs(j) == addrs(k)).map(|j| j - k) {
            Some(w) if (2..=max_ways).contains(&w) && w <= same_input => w,
            _ => (2..=same_input.min(max_ways)).rev().find(|&w| fits(w)).unwrap_or(0),
        };
        if ways == 0 {
            out.push(cells[k].clone());
            out_shapes.push(shapes[k].clone());
            k += 1;
            continue;
        }
        let mut channels = 1;
        while k + (channels + 1) * ways <= end
            && (0..ways).all(|b| {
                let j = k + channels * ways + b;
                addrs(j) == addrs(k + b) && input(j) == input(k + channels * ways)
            })
        {
            channels += 1;
        }
        let seqs: Vec<Vec<u8>> = (k..k + ways).map(|j| band(j).expect("a band").1).collect();
        out.push(native_crossover_cell(&cells[k..k + channels * ways], &seqs, dp, channels));
        out_shapes.push(None);
        k += channels * ways;
    }
    (out, out_shapes)
}

/// One matched folded crossover run, as [`aligned_crossover`] reads it.
struct XoverRunCell {
    /// Section orders.
    seq: Vec<u8>,
    /// The data address its first section reads.
    input: Option<u16>,
    /// Each section's output (the `zm0` word of its output history), in order.
    sections: Vec<u16>,
    /// Its coefficients' parameter addresses.
    coeffs: Vec<u16>,
}

/// Each section's output address in a folded crossover run's span: every section ends with a NOP
/// and the store of its result.
fn section_outputs(prog: &[Word], cell: &ReconCell) -> Vec<u16> {
    let span = prog.get(cell.start..cell.start + cell.len).unwrap_or_default();
    span.windows(2)
        .filter(|w| is_nop(&w[0]) && w[1].reg_dest == reg_dest::DATA)
        .map(|w| w[1].data_addr)
        .collect()
}

/// What each run of a channel reads: the channel's input (`None`), or the output of section `s` of
/// an earlier run `r` (`Some((r, s))`).
type RunReads = Vec<Option<(usize, usize)>>;

/// A split type with the section orders of its edge and of its all-pass.
type SplitSections = (CrossoverType, Vec<u8>, Vec<u8>);

/// The Linkwitz-Riley types a phase-aligned split can have, with the section orders of its edge
/// and of its all-pass ([`crate::filter::linkwitz_riley_allpass`]).
fn aligned_split_types() -> &'static Vec<SplitSections> {
    static TYPES: OnceLock<Vec<SplitSections>> = OnceLock::new();
    TYPES.get_or_init(|| {
        CrossoverType::ALL
            .into_iter()
            .filter_map(|ty| {
                let ap = crate::filter::linkwitz_riley_allpass(ty, 1000.0, crate::filter::FS_DEFAULT)?;
                let ap = ap.iter().map(|s| if s.b2 == 0.0 && s.a2 == 0.0 { 1 } else { 2 }).collect();
                Some((ty, native_edge_seq(ty), ap))
            })
            .collect()
    })
}

/// The runs a phase-aligned crossover with splits of types `types` (indices into
/// [`aligned_split_types`]) compiles to, per channel, with what each reads. The compiler emits
/// band 0 (split 0's low-pass, then the all-pass of every split above), split 0's high-pass,
/// band 1 (split 1's low-pass on that high-pass, then its all-passes), split 1's high-pass, …
/// (`native::crossover::Crossover::chains`); a high-pass feeding the band right after it reads as
/// one run with it. So run 0 is band 0, run `k` split `k − 1`'s high-pass and band `k`, the last
/// run the last split's high-pass (the HIGH band); runs 0 and 1 read the input, run `k ≥ 2` the
/// high-pass at the start of run `k − 1`.
fn aligned_plan(types: &[usize]) -> (Vec<Vec<u8>>, RunReads) {
    let t = aligned_split_types();
    let edge = |k: usize| t[types[k]].1.clone();
    let aps = |from: usize| -> Vec<u8> { types[from..].iter().flat_map(|&i| t[i].2.clone()).collect() };
    let n = types.len();
    let mut seqs = vec![[edge(0), aps(1)].concat()];
    let mut reads = vec![None];
    for k in 1..=n {
        let mut seq = edge(k - 1);
        if k < n {
            seq.extend(edge(k));
            seq.extend(aps(k + 1));
        }
        seqs.push(seq);
        reads.push((k >= 2).then(|| (k - 1, edge(k - 2).len() - 1)));
    }
    (seqs, reads)
}

/// What the runs of one channel read ([`RunReads`]), or `None` when a run reads neither the
/// channel's input nor an earlier run's section.
fn run_reads(runs: &[XoverRunCell]) -> Option<RunReads> {
    let input = runs.first()?.input?;
    runs.iter()
        .enumerate()
        .map(|(j, r)| {
            let a = r.input?;
            if a == input {
                return Some(None);
            }
            runs[..j]
                .iter()
                .enumerate()
                .find_map(|(i, p)| p.sections.iter().position(|&s| s == a).map(|s| Some((i, s))))
        })
        .collect()
}

/// A phase-aligned `Native.Crossover` starting at `runs[0]`: its split types (3 to
/// [`native::crossover::MAX_WAYS`] ways) and channel count. Channel 0's runs must chain as
/// [`aligned_plan`] says for some Linkwitz-Riley type per split; later channels repeat them on
/// their own input with the same coefficients.
fn aligned_crossover(runs: &[XoverRunCell]) -> Option<(Vec<CrossoverType>, usize)> {
    let t = aligned_split_types();
    let max_ways = native::crossover::MAX_WAYS.min(runs.len());
    let (types, ways) = (3..=max_ways).rev().find_map(|ways| {
        let ch = &runs[..ways];
        // The chaining is checked first (cheap, and it rules out parallel crossovers, whose bands
        // all read the input); then every type combination, at most 4⁵.
        let reads = run_reads(ch)?;
        if reads.iter().skip(2).any(Option::is_none) {
            return None;
        }
        let n = ways - 1;
        let mut types = vec![0usize; n];
        loop {
            let (seqs, r) = aligned_plan(&types);
            if r == reads && seqs.iter().zip(ch).all(|(s, run)| *s == run.seq) {
                return Some((types.iter().map(|&i| t[i].0).collect::<Vec<_>>(), ways));
            }
            // The next combination (an odometer over the split types).
            let mut d = 0;
            while d < n {
                types[d] += 1;
                if types[d] < t.len() {
                    break;
                }
                types[d] = 0;
                d += 1;
            }
            if d == n {
                return None;
            }
        }
    })?;
    let mut channels = 1;
    let reads = run_reads(&runs[..ways]);
    while runs.len() >= (channels + 1) * ways {
        let ch = &runs[channels * ways..(channels + 1) * ways];
        let same = ch.iter().zip(&runs[..ways]).all(|(a, b)| a.coeffs == b.coeffs && a.seq == b.seq);
        if !same || run_reads(ch) != reads {
            break;
        }
        channels += 1;
    }
    Some((types, channels))
}

/// Several channels of one SigmaStudio crossover (`repeat` = channels).
fn merge_channels(chs: &[ReconCell]) -> ReconCell {
    let class = chs[0].candidates[0].clone();
    let channels = chs.len() as u16;
    let bands = chs[0].pins_out.len();
    let mut c = chs[0].clone();
    c.len = chs.iter().map(|x| x.len).sum();
    c.repeat = channels;
    c.pins_in = vec![];
    c.pins_out = vec![];
    for (ch, x) in chs.iter().enumerate() {
        if let Some(&(_, a)) = x.pins_in.first() {
            c.pins_in.push((support::schematic_pin(&class, channels, true, ch), a));
        }
        for (b, &(_, a)) in x.pins_out.iter().enumerate() {
            c.pins_out.push((support::schematic_pin(&class, channels, false, ch * bands + b), a));
        }
    }
    c
}

/// A crossover edge type compiling to sections `seq` (the first of several that do).
fn native_edge(seq: &[u8]) -> Option<CrossoverType> {
    CrossoverType::ALL.into_iter().find(|&t| native_edge_seq(t) == seq)
}

/// Where a middle band's sections `seq` split into a high-pass edge and a low-pass edge (the first
/// split point where both halves are an edge's sections).
fn native_mid_split(seq: &[u8]) -> Option<usize> {
    (1..seq.len()).find(|&at| native_edge(&seq[..at]).is_some() && native_edge(&seq[at..]).is_some())
}

/// Whether bands of sections `seqs` can be one native crossover: the outer bands one edge each,
/// every middle band two.
fn native_crossover_seqs(seqs: &[Vec<u8>]) -> bool {
    let n = seqs.len();
    (2..=native::crossover::MAX_WAYS).contains(&n)
        && native_edge(&seqs[0]).is_some()
        && native_edge(&seqs[n - 1]).is_some()
        && seqs[1..n - 1].iter().all(|s| native_mid_split(s).is_some())
}

/// One `Native.Crossover` from its bands (`ways` per channel, channel after channel).
fn native_crossover_cell(bands: &[ReconCell], seqs: &[Vec<u8>], dp: bool, channels: usize) -> ReconCell {
    let ways = seqs.len();
    let precision = if dp { native::eq::Precision::Double } else { native::eq::Precision::Single };
    let mut x = native::Crossover::with_ways(channels as u16, ways);
    x.precision = precision;
    let edge = |e: &mut CrossoverEdge, seq: &[u8]| {
        if let Some(t) = native_edge(seq) {
            e.ty = t;
        }
    };
    edge(&mut x.splits[0].low_pass, &seqs[0]);
    edge(&mut x.splits[ways - 2].high_pass, &seqs[ways - 1]);
    // A middle band is the high-pass edge's sections, then the low-pass edge's.
    for (b, seq) in seqs.iter().enumerate().take(ways - 1).skip(1) {
        if let Some(at) = native_mid_split(seq) {
            edge(&mut x.splits[b - 1].high_pass, &seq[..at]);
            edge(&mut x.splits[b].low_pass, &seq[at..]);
        }
    }
    let low = types_for_native(&seqs[0]).iter().map(|t| format!("{t:?}")).collect::<Vec<_>>().join("/");
    crossover_cell(bands, seqs, channels, NativeBlock::Crossover(x), &format!("low edge {low}"))
}

/// One `Native.Crossover` cell for `block` from its bands (runs of sections `seqs`, one per output
/// band, channel after channel): sections numbered across the bands as the compiler numbers them,
/// pins per channel, `note` after the settings in [`ReconCell::detail`].
fn crossover_cell(
    bands: &[ReconCell],
    seqs: &[Vec<u8>],
    channels: usize,
    block: NativeBlock,
    note: &str,
) -> ReconCell {
    let ways = seqs.len();
    let mut c = ReconCell::boundary(bands[0].start, bands.iter().map(|b| b.len).sum(), Category::Crossover);
    c.candidates = vec![native::crossover::CLASS.to_string()];
    let mut section = 0;
    for (b, band) in bands[..ways].iter().enumerate() {
        let first = first_section(&band.params);
        for (name, addr) in &band.params {
            let renamed = match name.rsplit_once('_') {
                Some((base, num)) => {
                    num.parse::<usize>().map_or(name.clone(), |k| format!("{base}_{}", section + k - first))
                }
                None => name.clone(),
            };
            c.params.push((renamed, *addr));
        }
        section += seqs[b].len();
    }
    for ch in 0..channels {
        if let Some(&(_, a)) = bands[ch * ways].pins_in.first() {
            c.pins_in.push((ch as u16 + 1, a));
        }
        for b in 0..ways {
            if let Some(&(_, a)) = bands[ch * ways + b].pins_out.first() {
                c.pins_out.push(((channels + ch * ways + b) as u16 + 1, a));
            }
        }
    }
    c.detail = Some(format!("{}; {note}", settings_of(&block)));
    c.native = Some(block);
    c
}

/// Crossover types whose native sections are `seq`.
fn types_for_native(seq: &[u8]) -> Vec<CrossoverType> {
    CrossoverType::ALL.into_iter().filter(|&t| native_edge_seq(t) == seq).collect()
}

/// Merge crossover bands back into crossover cells. Each run of contiguous bands that tap one input
/// is split into 2-way (named + plain) and 3-way (named + plain + named) groups, covering as many
/// bands as possible.
/// Returns the cells with the shape behind each (none for a grouped crossover).
fn group_crossovers(
    cells: Vec<ReconCell>,
    shape_of: &[Option<Arc<Entry>>],
) -> (Vec<ReconCell>, Vec<Option<Arc<Entry>>>) {
    let bands: Vec<Option<(bool, bool, Vec<u8>)>> =
        cells.iter().zip(shape_of).map(|(c, s)| as_band(c, s.as_deref().map(|e| &e.shape))).collect();
    let input_of = |c: &ReconCell| c.pins_in.first().map(|&(_, a)| a);
    // Can cells k..k+n form one crossover (same precision, same input, contiguous, tap pattern)?
    let group_ok = |k: usize, n: usize| -> bool {
        if k + n > cells.len() {
            return false;
        }
        let Some((dp, _, _)) = &bands[k] else { return false };
        (0..n).all(|j| {
            let Some((d, named, _)) = &bands[k + j] else { return false };
            let want_named = j != 1;
            d == dp
                && *named == want_named
                && input_of(&cells[k + j]) == input_of(&cells[k])
                && (j == 0 || cells[k + j].start == cells[k + j - 1].start + cells[k + j - 1].len)
        })
    };
    // best[k] = most cells grouped in cells[k..]; take[k] = group size chosen at k (0 = none).
    let n = cells.len();
    let mut best = vec![0usize; n + 1];
    let mut take = vec![0usize; n + 1];
    for k in (0..n).rev() {
        best[k] = best[k + 1];
        for size in [2, 3] {
            if group_ok(k, size) && size + best[k + size] > best[k] {
                best[k] = size + best[k + size];
                take[k] = size;
            }
        }
    }

    let mut out = vec![];
    let mut out_shapes = vec![];
    let mut k = 0;
    while k < n {
        let ways = take[k];
        if ways == 0 {
            out.push(cells[k].clone());
            out_shapes.push(shape_of[k].clone());
            k += 1;
            continue;
        }
        let dp = bands[k].as_ref().is_some_and(|b| b.0);
        let class = format!("CrossoverFilter{ways}WayAlg{}", if dp { "DP" } else { "SP" });
        let mut c = ReconCell::boundary(cells[k].start, 0, Category::Crossover);
        let mut layout = vec![];
        let mut section = 0;
        for b in 0..ways {
            let mc = &cells[k + b];
            let seq = &bands[k + b].as_ref().expect("grouped cell is a band").2;
            c.len += mc.len;
            layout.push(format!("{}{:?}", ["low", if ways == 3 { "mid" } else { "high" }, "high"][b], seq));
            let first = first_section(&mc.params);
            for (name, addr) in &mc.params {
                let renamed = match name.rsplit_once('_') {
                    _ if name.ends_with("Invert") => {
                        (if b == 0 { "LowInvert" } else { "HighInvert" }).to_string()
                    }
                    Some((base, num)) if num.chars().all(|ch| ch.is_ascii_digit()) => {
                        format!("{base}_{}", section + num.parse::<usize>().unwrap_or(0) - first)
                    }
                    _ => name.clone(),
                };
                c.params.push((renamed, *addr));
            }
            section += seq.len();
            if let Some(&(_, a)) = mc.pins_out.first() {
                c.pins_out.push((support::schematic_pin(&class, 0, false, b), a));
            }
        }
        if let Some(a) = input_of(&cells[k]) {
            c.pins_in = vec![(support::schematic_pin(&class, 0, true, 0), a)];
        }
        let low = &bands[k].as_ref().expect("grouped cell is a band").2;
        let edge_types = types_for(low).iter().map(|t| format!("{t:?}")).collect::<Vec<_>>().join("/");
        c.detail = Some(format!("{}; low edge {edge_types}", layout.join(" ")));
        c.candidates = vec![class];
        out.push(c);
        out_shapes.push(None);
        k += ways;
    }
    (out, out_shapes)
}

/// Lowest section number among a band's `X_n` coeff names (bands number sections globally).
fn first_section(params: &[(String, u16)]) -> usize {
    params
        .iter()
        .filter_map(|(n, _)| n.rsplit_once('_').and_then(|(_, num)| num.parse().ok()))
        .min()
        .unwrap_or(0)
}

/// Recover nets: every input pin is fed by the output pin (or IC input read) that writes its
/// address.
fn wire(cells: &[ReconCell]) -> Vec<ReconNet> {
    let mut producer: HashMap<u16, (usize, u16)> = HashMap::new();
    for (ci, c) in cells.iter().enumerate() {
        for &(pin, addr) in &c.pins_out {
            producer.entry(addr).or_insert((ci, pin));
        }
    }
    let mut nets: Vec<ReconNet> = vec![];
    for (ci, c) in cells.iter().enumerate() {
        for &(pin, addr) in &c.pins_in {
            let Some(&from) = producer.get(&addr) else { continue };
            match nets.iter_mut().find(|n| n.from == from) {
                Some(n) => n.to.push((ci, pin)),
                None => nets.push(ReconNet { from, to: vec![(ci, pin)] }),
            }
        }
    }
    nets
}

/// Coarse category from the winning shape + its exposed params.
fn classify(s: &Shape, params: &[(String, u16)]) -> Category {
    if matches!(s.family, Family::XoverBand { .. } | Family::NativeXoverBand { .. }) {
        return Category::Crossover;
    }
    let macs = s.words.iter().filter(|w| w.reg_dest == reg_dest::ACCUM0).count();
    if params.len() == 1 && macs <= 2 && !s.ins.is_empty() {
        return Category::Gain;
    }
    if params.len() == 5 && macs >= 5 {
        return Category::Biquad;
    }
    Category::Other
}

/// A one-line-per-entry human dump of the reconstruction (handy for logging / a report).
pub fn describe(r: &Reconstruction) -> String {
    let mut s = String::new();
    s.push_str(&format!(
        "Reconstructed {} span(s), {}/{} non-NOP words identified:\n",
        r.cells.len(),
        r.matched_words,
        r.total_nonnop_words
    ));
    for (i, c) in r.cells.iter().enumerate() {
        s.push_str(&format!("  #{i} @w{:<4} {:<28} {:?}", c.start, c.name(), c.category));
        if !c.params.is_empty() {
            let ps: Vec<String> = c
                .params
                .iter()
                .map(|(n, a)| format!("{}→{a}", if n.is_empty() { "coeff" } else { n }))
                .collect();
            s.push_str(&format!("  params: {}", ps.join(", ")));
        }
        if !c.native_twins.is_empty() {
            s.push_str(&format!("  ≡ {}", c.native_twins.join(" | ")));
        }
        s.push('\n');
    }
    if !r.controls.is_empty() {
        s.push_str("Controllable params (what an MCU write targets):\n");
        for c in &r.controls {
            let cell = &r.cells[c.cell];
            s.push_str(&format!(
                "  addr {:>4}: {} {} [{:?}]\n",
                c.addr,
                cell.name(),
                if c.coeff.is_empty() { "gain" } else { &c.coeff },
                cell.category
            ));
        }
    }
    if !r.native_groups.is_empty() {
        s.push_str("Native readings (runs of cells whose code is one native block):\n");
        for g in &r.native_groups {
            let ps: Vec<String> = g.params.iter().map(|(n, a)| format!("{n}→{a}")).collect();
            s.push_str(&format!(
                "  #{}..#{}: {}  params: {}\n",
                g.cells.start,
                g.cells.end - 1,
                g.block.generator().structure_key(),
                ps.join(", ")
            ));
        }
    }
    if !r.nets.is_empty() {
        s.push_str("Wiring (cell#.pin → cell#.pin):\n");
        for n in &r.nets {
            let to: Vec<String> = n.to.iter().map(|(c, p)| format!("#{c}.{p}")).collect();
            s.push_str(&format!("  #{}.{} → {}\n", n.from.0, n.from.1, to.join(", ")));
        }
    }
    s
}

/// Disassemble a program to text (one instruction per line, word index prefixed) — for a raw view.
pub fn disassemble(program: &[u64]) -> String {
    program
        .iter()
        .enumerate()
        .map(|(i, &w)| format!("{i:>4}: {}", disassemble_word(w)))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Warm the shape library (it is built on first use; building takes a moment). Native bodies are
/// probed later, when a program needs them; only their predicted signatures are prepared here.
pub fn prepare() {
    let _ = base_shapes();
    let _ = native_lib();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn biq() -> Vec<u64> {
        crate::re_testdata::program_words("biq.dat")
    }

    #[test]
    #[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
    fn reconstruct_biq_finds_eq_and_boundaries() {
        let r = reconstruct(&biq());
        assert_eq!(r.matched_words, r.total_nonnop_words);
        let eq = r.cells.iter().find(|c| c.category == Category::Biquad).expect("should identify a biquad");
        assert!(eq.candidates.iter().any(|n| n == "EQ1940Single"), "{:?}", eq.candidates);
        let mut addrs: Vec<u16> = eq.params.iter().map(|(_, a)| *a).collect();
        addrs.sort();
        assert_eq!(addrs, vec![0, 1, 2, 3, 4], "biquad coeffs occupy param addr 0..=4");
        assert!(r.cells.iter().any(|c| c.category == Category::InputRead));
        assert!(r.cells.iter().any(|c| c.category == Category::OutputStore));
        let c0 = r.control_at(0).expect("addr 0 is controllable");
        assert_eq!(r.cells[c0.cell].category, Category::Biquad);
        // biq wires serial channel 5 into the EQ and the EQ into DAC1.
        let eq_i = r.cells.iter().position(|c| c.category == Category::Biquad).unwrap();
        assert!(r.nets.iter().any(|n| r.cells[n.from.0].category == Category::InputRead
            && n.from.1 == 5
            && n.to.iter().any(|&(c, _)| c == eq_i)));
        assert!(r
            .nets
            .iter()
            .any(|n| n.from.0 == eq_i && n.to.iter().any(|&(c, _)| r.cells[c].digout == Some(9))));
    }

    /// Native bodies are only probed when their predicted signatures occur in a program, so the
    /// prediction must be exactly what the compiler emits: checked for every probe setting up to
    /// 200 words (every family's smaller sizes; the largest EQs take long to compile).
    #[test]
    fn predicted_signatures_are_the_compiled_ones() {
        let lib = native_lib();
        assert!(lib.sigs.iter().all(Option::is_some), "every probe setting builds");
        let small: Vec<usize> =
            (0..lib.blocks.len()).filter(|&k| lib.sigs[k].as_ref().is_some_and(|s| s.len() <= 200)).collect();
        assert!(small.len() > 900, "{}", small.len());
        let jobs: Vec<Job> = small.iter().map(|&k| Job::Native(Box::new(lib.blocks[k].clone()))).collect();
        for (&k, built) in small.iter().zip(run_jobs_each(&jobs)) {
            let key = lib.blocks[k].generator().structure_key();
            let shape = built.first().unwrap_or_else(|| panic!("{key}: no probe"));
            let got: Vec<Sig> = shape.words.iter().map(sig).collect();
            assert_eq!(Some(&got), lib.sigs[k].as_ref(), "{key}");
        }
    }

    #[test]
    fn placeholder_operands_keep_the_offsets() {
        assert_eq!(
            placeholder_operands("accum0 = 0 + coeff[yreg]*data[line0 + xreg];"),
            "accum0 = 0 + coeff[yreg]*data[0 + xreg];"
        );
        assert_eq!(placeholder_operands("xreg = coeff[a_@inst + yreg];"), "xreg = coeff[0 + yreg];");
        assert_eq!(placeholder_operands("data[@pin_0i] = accum0;"), "data[0] = accum0;");
        assert_eq!(placeholder_operands("regout[GPIO_3] = accum0;"), "regout[GPIO_3] = accum0;");
    }

    #[test]
    fn gain_program_classifies_as_gain() {
        use crate::schematic::{Boundary, Ic, PinRef};
        let mut ic = Ic::new();
        let i = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
        let g = ic.add("Gain1940AlgNS", vec![]);
        let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 9 });
        ic.connect(PinRef { cell: i, pin: 1 }, PinRef { cell: g, pin: 1 });
        ic.connect(PinRef { cell: g, pin: 2 }, PinRef { cell: o, pin: 1 });
        let prog = crate::compile::compile_ic(&ic).unwrap();
        let r = reconstruct(&prog.program);
        let gain = r.cells.iter().find(|c| c.category == Category::Gain).expect("should classify the gain");
        assert_eq!(gain.params.len(), 1);
        assert!(gain.candidates.iter().any(|n| n == "Gain1940AlgNS"), "{:?}", gain.candidates);
    }

    /// The crossover runs Analyze builds without compiling are the compiled bands: every probed
    /// folded band (each SigmaStudio section structure, both precisions) matches its synthesised
    /// run word for word up to address renaming, with the same coefficients and input history.
    #[test]
    fn synthesised_runs_are_the_compiled_bands() {
        let probed = native_crossover_shapes();
        assert!(!probed.is_empty());
        for band in probed {
            let Family::NativeXoverBand { dp, seq } = &band.family else { panic!("not a band") };
            let run = Entry::from(xover_run_shape(*dp, seq).expect("synthesises"));
            let words: Vec<Word> = band.words.clone();
            let psigs: Vec<Sig> = words.iter().map(sig).collect();
            assert_eq!(run.words.len(), words.len(), "{dp} {seq:?}");
            let maps = window_match(&run, &words, &psigs, 0).unwrap_or_else(|| panic!("{dp} {seq:?}"));
            assert_eq!(run.coeffs.len(), band.coeffs.len());
            assert_eq!(maps.data.get(&run.ins[0].1), Some(&band.ins[0].1), "{dp} {seq:?}: input");
            assert_eq!(maps.data.get(&run.outs[0].1), Some(&band.outs[0].1), "{dp} {seq:?}: output");
            assert_eq!(run.in_delay, band.in_delay, "{dp} {seq:?}");
        }
    }

    /// [`aligned_plan`] is the chaining `native::Crossover::chains` compiles: chains merged into
    /// runs (a chain driving no band, read by the next one, runs into it), with what each reads.
    #[test]
    fn aligned_plan_is_the_compiled_chaining() {
        let types = aligned_split_types();
        let combos: Vec<Vec<usize>> = (2..=native::crossover::MAX_WAYS - 1)
            .flat_map(|n| (0..types.len()).map(move |t| (0..n).map(|k| (t + k) % types.len()).collect()))
            .collect();
        for combo in combos {
            let mut x =
                native::Crossover { phase_aligned: true, ..native::Crossover::with_ways(1, combo.len() + 1) };
            for (s, &t) in x.splits.iter_mut().zip(&combo) {
                s.low_pass.ty = types[t].0;
                s.high_pass.ty = types[t].0;
            }
            assert!(x.aligned());
            // Chain → (run, offset of its first section in the run).
            let chains = x.chains();
            let mut at: Vec<(usize, usize)> = vec![];
            let mut seqs: Vec<Vec<u8>> = vec![];
            let mut reads: RunReads = vec![];
            for (c, chain) in chains.iter().enumerate() {
                let order = chain.sections.iter().map(|s| if s.b2 == 0.0 && s.a2 == 0.0 { 1 } else { 2 });
                let joins = c > 0 && chains[c - 1].band.is_none() && chain.from == Some(c - 1);
                if !joins {
                    seqs.push(vec![]);
                    reads.push(chain.from.map(|f| {
                        let (r, off) = at[f];
                        (r, off + chains[f].sections.len() - 1)
                    }));
                }
                let run = seqs.len() - 1;
                at.push((run, seqs[run].len()));
                seqs[run].extend(order);
            }
            assert_eq!(aligned_plan(&combo), (seqs, reads), "{combo:?}");
        }
    }
}
