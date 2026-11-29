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

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use crate::asm::{disassemble_word, COEFF_BASE, DIGOUT_START};
use crate::filter::{Crossover, CrossoverEdge, CrossoverType, Pass, Ways};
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
    /// A 2- or 3-way crossover (its bands regrouped into one cell).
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
    }
}

/// Run jobs on every core (work-stealing), keeping job order in the result.
fn run_jobs(jobs: &[Job]) -> Vec<Shape> {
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
    done.into_iter().flat_map(|(_, s)| s).collect()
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
/// all 993 grown bodies — so this never misses a count.)
fn index_for(prog: &[Word]) -> ShapeIndex {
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
    ShapeIndex::new(shapes)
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
}

/// A named (param-RAM) coefficient: 512 + N for the 1024 param-RAM words.
fn is_named_coeff(a: u16) -> bool {
    (COEFF_BASE..COEFF_BASE + 1024).contains(&a)
}

fn window_match(idx: &ShapeIndex, si: usize, prog: &[Word], psigs: &[Sig], start: usize) -> Option<Maps> {
    let entry = &idx.shapes[si];
    let n = entry.words.len();
    if start + n > prog.len() || entry.sigs[..] != psigs[start..start + n] {
        return None;
    }
    let mut coeff = Binding::new(None);
    let mut data = Binding::new(Some(&entry.inputs));
    for (t, p) in entry.words.iter().zip(&prog[start..start + n]) {
        if uses_coeff(t) {
            if !is_named_coeff(t.coeff_addr) || !is_named_coeff(p.coeff_addr) {
                // ROM constants and the special coeff registers (INTFACE/GPIO/AUX_ADC, the `yreg`
                // indirect read at 2047) are fixed addresses.
                if t.coeff_addr != p.coeff_addr {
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
        } else if t.data_addr != p.data_addr {
            return None;
        }
    }
    Some(Maps { coeff: coeff.t2p, data: data.t2p })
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
pub fn reconstruct(program: &[u64]) -> Reconstruction {
    let prog: Vec<Word> = program.iter().map(|&w| Word::decode(w)).collect();
    let idx = &index_for(&prog);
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
                    let Some(maps) = window_match(idx, s, &prog, &psigs, i) else { continue };
                    let shape = &idx.shapes[s];
                    let span = i..i + shape.words.len();
                    let fed = |&(_, t): &(u16, u16)| {
                        maps.data.get(&t).is_some_and(|a| {
                            writers.get(a).is_some_and(|ws| ws.iter().any(|w| !span.contains(w)))
                        })
                    };
                    let dangling = !shape.ins.is_empty() && !shape.ins.iter().any(fed);
                    let inputs = &idx.shapes[s].inputs;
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
    let mut nonnop = vec![0usize; n + 1];
    for i in 0..n {
        nonnop[i + 1] = nonnop[i] + usize::from(!is_nop(&prog[i]));
    }

    // Best cover of prog[i..]: maximise explained words, then prefer plausible readings (fewest
    // reads of other cells' data that aren't input pins, fewest cells whose inputs are all
    // dangling — e.g. one wide grown cell standing in for several independent sources), then
    // fewest spans.
    // Last tie-break: account for more words (a cell whose body includes NOPs over the same
    // instructions without them).
    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    struct Score {
        matched: usize,
        unexplained: std::cmp::Reverse<usize>,
        dangling: std::cmp::Reverse<usize>,
        spans: std::cmp::Reverse<usize>,
        covered: usize,
    }
    use std::cmp::Reverse as R;
    let zero = Score { matched: 0, unexplained: R(0), dangling: R(0), spans: R(0), covered: 0 };
    let mut best = vec![zero; n + 1];
    let mut choice: Vec<Option<Cand>> = vec![None; n + 1];
    for i in (0..n).rev() {
        best[i] = best[i + 1];
        for &c in &cands[i] {
            let len = c.len(idx);
            let next = best[i + len];
            let fit = match c {
                Cand::Shape(_, f) => f,
                _ => Fit::default(),
            };
            let score = Score {
                matched: next.matched + nonnop[i + len] - nonnop[i],
                unexplained: R(next.unexplained.0 + fit.unexplained_reads as usize),
                dangling: R(next.dangling.0 + fit.dangling as usize),
                spans: R(next.spans.0 + 1),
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
    let mut shape_of: Vec<Option<usize>> = vec![]; // shape index behind each cell
    let mut channel = 0u16;
    let mut i = 0;
    while i < n {
        match choice[i] {
            None => {
                if !is_nop(&prog[i]) {
                    cells.push(ReconCell::boundary(i, 1, Category::Unmatched));
                    shape_of.push(None);
                }
                i += 1;
            }
            Some(Cand::Input) => {
                channel += 1;
                let mut c = ReconCell::boundary(i, 1, Category::InputRead);
                c.pins_out = vec![(channel, prog[i].data_addr)];
                cells.push(c);
                shape_of.push(None);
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
                shape_of.push(None);
                i += len;
            }
            Some(Cand::Shape(si, _)) => {
                let s = &idx.shapes[si];
                let len = s.words.len();
                let maps = window_match(idx, si, &prog, &psigs, i).expect("chosen candidate matches");
                // Every class whose shape (same length, same kind) also matches here.
                // Twins: same kind, covering the same instructions (trailing NOPs aside).
                let footprint = |l: usize| {
                    let mut end = i + l;
                    while end > i && is_nop(&prog[end - 1]) {
                        end -= 1;
                    }
                    end
                };
                let same_kind = |o: &Shape| {
                    footprint(o.words.len()) == footprint(len)
                        && matches!(o.family, Family::Cell) == matches!(s.family, Family::Cell)
                };
                let chosen_fit = match choice[i] {
                    Some(Cand::Shape(_, f)) => f,
                    _ => Fit::default(),
                };
                let mut classes = vec![s.class.clone()];
                for &c in &cands[i] {
                    if let Cand::Shape(o, f) = c {
                        let os = &idx.shapes[o];
                        if f <= chosen_fit && same_kind(os) && !classes.contains(&os.class) {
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
                cells.push(c);
                shape_of.push(Some(si));
                i += len;
            }
        }
    }

    let cells = group_crossovers(cells, &shape_of, idx);

    let nets = wire(&cells);

    let mut controls: Vec<Control> = vec![];
    for (ci, c) in cells.iter().enumerate() {
        for (name, addr) in &c.params {
            controls.push(Control { addr: *addr, cell: ci, coeff: name.clone() });
        }
    }
    controls.sort_by_key(|c| c.addr);

    let total_nonnop_words = nonnop[n];
    let matched_words = cells
        .iter()
        .filter(|c| !matches!(c.category, Category::Unmatched))
        .map(|c| nonnop[c.start + c.len] - nonnop[c.start])
        .sum();
    Reconstruction { cells, controls, nets, matched_words, total_nonnop_words }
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
        Family::Cell => None,
    }
}

/// Merge crossover bands back into crossover cells. Each run of contiguous bands that tap one input
/// is split into 2-way (named + plain) and 3-way (named + plain + named) groups, covering as many
/// bands as possible.
fn group_crossovers(cells: Vec<ReconCell>, shape_of: &[Option<usize>], idx: &ShapeIndex) -> Vec<ReconCell> {
    let bands: Vec<Option<(bool, bool, Vec<u8>)>> =
        cells.iter().zip(shape_of).map(|(c, s)| as_band(c, s.map(|s| &**idx.shapes[s]))).collect();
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
    let mut k = 0;
    while k < n {
        let ways = take[k];
        if ways == 0 {
            out.push(cells[k].clone());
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
        k += ways;
    }
    out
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
    if matches!(s.family, Family::XoverBand { .. }) {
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

/// Warm the shape library (it is built on first use; building takes a moment).
pub fn prepare() {
    let _ = base_shapes();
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
}
