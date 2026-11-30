//! Native blocks: cells with their own code generators instead of SigmaStudio's cell code.
//!
//! A native block is a [`CellInstance`] whose class is `"Native.<Name>"` and whose typed settings
//! sit in [`CellInstance::native`]. Its generator ([`NativeGen`]) emits IR with named pins
//! (`I{k}_in` / `O{k}_out`) that goes through the same parse / link / allocate / assemble path as
//! every catalog cell (`compile::cell_template`), so instance ordinals, `spi_map` names, net
//! ownership and the cost report work unchanged.
//!
//! Every block also describes its SigmaStudio equivalent ([`NativeGen::reference`]): the cell graph
//! it replaces. Tests compare the two in the simulator, and Compatible mode compiles that graph
//! instead of the generator ([`lower`]), so a Compatible program only ever holds SigmaStudio's own
//! code. See docs/internals/NATIVE.md.

pub mod aux_adc;
mod channels;
pub mod clipper;
pub mod compare;
pub mod compressor;
pub mod crossfade;
pub mod crossover;
pub mod dc;
pub mod delay;
pub mod envelope;
pub mod eq;
pub mod first_order;
pub mod gain;
pub mod gpio;
pub mod minmax;
pub mod mixer;
pub mod mute;
pub mod mux;
pub mod noise;
pub mod oscillator;
pub mod polarity;
pub mod signal_detect;
pub mod sine;
mod source;
pub mod sweep;
pub mod volume;

pub use aux_adc::{AuxAdc, Taper};
pub use clipper::Clipper;
pub use compare::{Compare, CompareMode};
pub use compressor::{Compressor, Detector};
pub use crossfade::Crossfade;
pub use crossover::Crossover;
pub use dc::Dc;
pub use delay::Delay;
pub use envelope::{Envelope, EnvelopeDetector};
pub use eq::Equalizer;
pub use first_order::FirstOrder;
pub use gain::Gain;
pub use gpio::{GpioIn, GpioOut, GpioOutput};
pub use minmax::{MinMax, MinMaxOp};
pub use mixer::Mixer;
pub use mute::Mute;
pub use mux::{Demux, Mux};
pub use noise::Noise;
pub use oscillator::Oscillator;
pub use polarity::Polarity;
pub use signal_detect::{Combine, SignalDetect};
pub use sine::Sine;
pub use sweep::Sweep;
pub use volume::Volume;

use crate::schematic::{CellInstance, Ic, Net, PinRef};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::HashMap;

/// Class-name prefix of every native block (`"Native.Gain"`).
pub const PREFIX: &str = "Native.";

/// Whether `class` names a native block (registered or not).
pub fn is_native(class: &str) -> bool {
    class.starts_with(PREFIX)
}

/// A native block's settings, one variant per block. Serialized externally tagged
/// (`{"Gain": {...}}`); every settings struct is `#[serde(default)]`, so fields added later load
/// from older files and unknown fields from newer ones are ignored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum NativeBlock {
    /// [`Gain`]: N channels, one shared or N per-channel gain coefficients.
    Gain(Gain),
    /// [`Equalizer`]: N-channel parametric EQ, single or double precision, shared coefficients.
    #[serde(rename = "EQ")]
    Eq(Equalizer),
    /// [`FirstOrder`]: N-channel first-order filter or DC blocker, shared coefficients.
    FirstOrder(FirstOrder),
    /// [`Volume`]: clickless N-channel volume, one shared ramp or one per channel, mute folded in.
    Volume(Volume),
    /// [`Mute`]: N-channel mute, clickless or instant.
    Mute(Mute),
    /// [`Polarity`]: per-channel polarity inversion.
    Polarity(Polarity),
    /// [`Clipper`]: N-channel hard clip with one shared threshold.
    Clipper(Clipper),
    /// [`Dc`]: a constant source.
    #[serde(rename = "DC")]
    Dc(Dc),
    /// [`Mixer`]: M inputs × K outputs, a gain per crosspoint, optionally clickless.
    Mixer(Mixer),
    /// [`Crossfade`]: N channels crossfading from A to B along one shared ramp.
    Crossfade(Crossfade),
    /// [`Mux`]: one of N sources on K channels, by one index, optionally clickless.
    Mux(Mux),
    /// [`Demux`]: one input per channel routed to one of N destinations, by one index.
    Demux(Demux),
    /// [`Delay`]: N-channel write-first whole-sample delay, one shared or N per-channel delays.
    Delay(Delay),
    /// [`Compressor`]: N-channel compressor / limiter / gate, RMS or peak, linked or per channel.
    Compressor(Compressor),
    /// [`Crossover`]: N-channel 2- or 3-way crossover, SP/DP, one shared design.
    Crossover(Crossover),
    /// [`Sine`]: a sine oscillator, optionally with phase-offset outputs sharing its accumulator.
    Sine(Sine),
    /// [`Oscillator`]: a square, triangle, sawtooth or pulse oscillator.
    Oscillator(Oscillator),
    /// [`Noise`]: white or pink noise on N decorrelated channels.
    Noise(Noise),
    /// [`Sweep`]: a stepped linear or logarithmic sine sweep.
    Sweep(Sweep),
    /// [`SignalDetect`]: one silence detector over N channels, optionally driving a GPIO.
    SignalDetect(SignalDetect),
    /// [`Envelope`]: N-channel RMS / average / peak envelope follower, shared constants.
    Envelope(Envelope),
    /// [`Compare`]: per-channel threshold, crossing or zero comparator producing a control signal.
    Compare(Compare),
    /// [`MinMax`]: max / min / abs-max of N inputs, or abs of N channels.
    MinMax(MinMax),
    /// [`AuxAdc`]: an aux-ADC channel (pot), optional log taper and smoothing.
    AuxAdc(AuxAdc),
    /// [`GpioIn`]: GPIO pins as levels or one code.
    GpioIn(GpioIn),
    /// [`GpioOut`]: drive a GPIO pin from a signal or a threshold.
    GpioOut(GpioOut),
}

/// Default settings of a block with the given channel count.
type DefaultFn = fn(u16) -> NativeBlock;

/// The registry: every native class with its default settings constructor (`channels` ≥ 1).
const REGISTRY: &[(&str, DefaultFn)] = &[
    (gain::CLASS, |channels| NativeBlock::Gain(Gain { channels, ..Gain::default() })),
    (eq::CLASS, |channels| NativeBlock::Eq(Equalizer { channels, ..Equalizer::default() })),
    (first_order::CLASS, |channels| {
        NativeBlock::FirstOrder(FirstOrder { channels, ..FirstOrder::default() })
    }),
    (volume::CLASS, |channels| NativeBlock::Volume(Volume { channels, ..Volume::default() })),
    (mute::CLASS, |channels| NativeBlock::Mute(Mute { channels, ..Mute::default() })),
    (polarity::CLASS, |channels| NativeBlock::Polarity(Polarity { channels, ..Polarity::default() })),
    (clipper::CLASS, |channels| NativeBlock::Clipper(Clipper { channels, ..Clipper::default() })),
    (dc::CLASS, |_| NativeBlock::Dc(Dc::default())),
    (mixer::CLASS, |_| NativeBlock::Mixer(Mixer::default())),
    (crossfade::CLASS, |channels| NativeBlock::Crossfade(Crossfade { channels, ..Crossfade::default() })),
    (mux::MUX_CLASS, |channels| NativeBlock::Mux(Mux { channels, ..Mux::default() })),
    (mux::DEMUX_CLASS, |channels| NativeBlock::Demux(Demux { channels, ..Demux::default() })),
    (delay::CLASS, |channels| NativeBlock::Delay(Delay { channels, ..Delay::default() })),
    (compressor::CLASS, compressor::compressor_preset),
    (crossover::CLASS, |channels| NativeBlock::Crossover(Crossover::two_way(channels))),
    (sine::CLASS, |_| NativeBlock::Sine(Sine::default())),
    (oscillator::CLASS, |_| NativeBlock::Oscillator(Oscillator::default())),
    (noise::CLASS, |channels| NativeBlock::Noise(Noise { channels, ..Noise::default() })),
    (sweep::CLASS, |_| NativeBlock::Sweep(Sweep::default())),
    (signal_detect::CLASS, |channels| {
        NativeBlock::SignalDetect(SignalDetect { channels, ..SignalDetect::default() })
    }),
    (envelope::CLASS, |channels| NativeBlock::Envelope(Envelope { channels, ..Envelope::default() })),
    (compare::CLASS, |channels| NativeBlock::Compare(Compare { channels, ..Compare::default() })),
    (minmax::CLASS, |_| NativeBlock::MinMax(MinMax::default())),
    (aux_adc::CLASS, |_| NativeBlock::AuxAdc(AuxAdc::default())),
    (gpio::IN_CLASS, |_| NativeBlock::GpioIn(GpioIn::default())),
    (gpio::OUT_CLASS, |_| NativeBlock::GpioOut(GpioOut::default())),
];

/// A toolbox entry that places a registered class with preset settings. Several entries can share
/// a class (the Filter and Tone entries are parametric EQs), so a preset never needs its own class.
#[derive(Debug, Clone, Copy)]
pub struct Preset {
    /// Toolbox label.
    pub label: &'static str,
    /// The class it places.
    pub class: &'static str,
    /// The settings for a channel count (`channels` ≥ 1).
    pub build: DefaultFn,
}

/// Every preset, in toolbox order (each registered class's default is also a preset).
pub const PRESETS: &[Preset] = &[
    Preset { label: "Gain", class: gain::CLASS, build: REGISTRY[0].1 },
    Preset { label: "Volume", class: volume::CLASS, build: REGISTRY[3].1 },
    Preset { label: "Mute", class: mute::CLASS, build: REGISTRY[4].1 },
    Preset { label: "Polarity", class: polarity::CLASS, build: REGISTRY[5].1 },
    Preset { label: "Clipper", class: clipper::CLASS, build: REGISTRY[6].1 },
    Preset {
        label: "Parametric EQ",
        class: eq::CLASS,
        build: |c| NativeBlock::Eq(Equalizer::parametric(c, 5)),
    },
    Preset { label: "Filter", class: eq::CLASS, build: |c| NativeBlock::Eq(Equalizer::filter(c)) },
    Preset { label: "Tone", class: eq::CLASS, build: |c| NativeBlock::Eq(Equalizer::tone(c)) },
    Preset { label: "First-order filter", class: first_order::CLASS, build: REGISTRY[2].1 },
    Preset {
        label: "DC blocker",
        class: first_order::CLASS,
        build: |c| NativeBlock::FirstOrder(FirstOrder::dc_blocker(c)),
    },
    Preset { label: "DC", class: dc::CLASS, build: REGISTRY[7].1 },
    Preset { label: "Mixer 2→1", class: mixer::CLASS, build: REGISTRY[8].1 },
    Preset {
        label: "Stereo mixer 4→2",
        class: mixer::CLASS,
        build: |_| NativeBlock::Mixer(Mixer::stereo(2)),
    },
    Preset { label: "Crossfade", class: crossfade::CLASS, build: REGISTRY[9].1 },
    Preset { label: "Mux", class: mux::MUX_CLASS, build: REGISTRY[10].1 },
    Preset {
        label: "Mux (clickless)",
        class: mux::MUX_CLASS,
        build: |channels| NativeBlock::Mux(Mux { channels, clickless: true, ..Mux::default() }),
    },
    Preset { label: "Demux", class: mux::DEMUX_CLASS, build: REGISTRY[11].1 },
    Preset { label: "Delay", class: delay::CLASS, build: REGISTRY[12].1 },
    Preset { label: "Compressor", class: compressor::CLASS, build: compressor::compressor_preset },
    Preset { label: "Limiter", class: compressor::CLASS, build: compressor::limiter_preset },
    Preset { label: "Noise gate", class: compressor::CLASS, build: compressor::gate_preset },
    Preset { label: "Crossover 2-way", class: crossover::CLASS, build: REGISTRY[14].1 },
    Preset {
        label: "Crossover 3-way",
        class: crossover::CLASS,
        build: |c| NativeBlock::Crossover(Crossover::three_way(c)),
    },
    Preset { label: "Sine", class: sine::CLASS, build: REGISTRY[15].1 },
    Preset { label: "Quadrature sine", class: sine::CLASS, build: |_| NativeBlock::Sine(Sine::quadrature()) },
    Preset { label: "Square", class: oscillator::CLASS, build: REGISTRY[16].1 },
    Preset { label: "Triangle", class: oscillator::CLASS, build: |_| osc(oscillator::Shape::Triangle) },
    Preset { label: "Saw", class: oscillator::CLASS, build: |_| osc(oscillator::Shape::Saw) },
    Preset { label: "Pulse", class: oscillator::CLASS, build: |_| osc(oscillator::Shape::Pulse) },
    Preset { label: "White noise", class: noise::CLASS, build: REGISTRY[17].1 },
    Preset { label: "Pink noise", class: noise::CLASS, build: |c| NativeBlock::Noise(Noise::pink(c)) },
    Preset { label: "Sweep", class: sweep::CLASS, build: REGISTRY[18].1 },
    Preset { label: "Signal detect", class: signal_detect::CLASS, build: REGISTRY[19].1 },
    Preset { label: "Envelope (RMS)", class: envelope::CLASS, build: REGISTRY[20].1 },
    Preset {
        label: "Envelope (peak)",
        class: envelope::CLASS,
        build: |channels| {
            NativeBlock::Envelope(Envelope {
                channels,
                detector: EnvelopeDetector::Peak,
                ..Envelope::default()
            })
        },
    },
    Preset { label: "Compare", class: compare::CLASS, build: REGISTRY[21].1 },
    Preset {
        label: "Compare (hysteresis)",
        class: compare::CLASS,
        build: |channels| NativeBlock::Compare(Compare { channels, hysteresis: true, ..Compare::default() }),
    },
    Preset {
        label: "Crossing detect",
        class: compare::CLASS,
        build: |channels| {
            NativeBlock::Compare(Compare { channels, mode: CompareMode::Crossing, ..Compare::default() })
        },
    },
    Preset { label: "Max", class: minmax::CLASS, build: REGISTRY[22].1 },
    Preset {
        label: "Min",
        class: minmax::CLASS,
        build: |_| NativeBlock::MinMax(MinMax { op: MinMaxOp::Min, ..MinMax::default() }),
    },
    Preset {
        label: "Abs max",
        class: minmax::CLASS,
        build: |_| NativeBlock::MinMax(MinMax { op: MinMaxOp::AbsMax, ..MinMax::default() }),
    },
    Preset {
        label: "Abs",
        class: minmax::CLASS,
        build: |channels| NativeBlock::MinMax(MinMax { op: MinMaxOp::Abs, inputs: channels }),
    },
    Preset { label: "Aux ADC", class: aux_adc::CLASS, build: REGISTRY[23].1 },
    Preset {
        label: "Volume pot",
        class: aux_adc::CLASS,
        build: |_| NativeBlock::AuxAdc(AuxAdc::volume_pot(0)),
    },
    Preset { label: "GPIO input", class: gpio::IN_CLASS, build: REGISTRY[24].1 },
    Preset { label: "GPIO code", class: gpio::IN_CLASS, build: |_| NativeBlock::GpioIn(GpioIn::code(2)) },
    Preset { label: "GPIO output", class: gpio::OUT_CLASS, build: REGISTRY[25].1 },
];

/// An oscillator preset.
fn osc(shape: oscillator::Shape) -> NativeBlock {
    NativeBlock::Oscillator(Oscillator::with_shape(shape))
}

/// Every registered native class, in toolbox order.
pub fn classes() -> impl Iterator<Item = &'static str> {
    REGISTRY.iter().map(|(c, _)| *c)
}

impl NativeBlock {
    /// Default settings of native `class` with `channels` channels (0 is taken as 1; blocks without
    /// channels ignore it). `None` if `class` is not a registered native block.
    pub fn default_for(class: &str, channels: u16) -> Option<NativeBlock> {
        REGISTRY.iter().find(|(c, _)| *c == class).map(|(_, f)| f(channels.max(1)))
    }

    /// The block's generator.
    pub fn generator(&self) -> &dyn NativeGen {
        match self {
            NativeBlock::Gain(g) => g,
            NativeBlock::Eq(e) => e,
            NativeBlock::FirstOrder(f) => f,
            NativeBlock::Volume(g) => g,
            NativeBlock::Mute(g) => g,
            NativeBlock::Polarity(g) => g,
            NativeBlock::Clipper(g) => g,
            NativeBlock::Dc(g) => g,
            NativeBlock::Mixer(m) => m,
            NativeBlock::Crossfade(x) => x,
            NativeBlock::Mux(m) => m,
            NativeBlock::Demux(d) => d,
            NativeBlock::Delay(g) => g,
            NativeBlock::Compressor(g) => g,
            NativeBlock::Crossover(x) => x,
            NativeBlock::Sine(s) => s,
            NativeBlock::Oscillator(o) => o,
            NativeBlock::Noise(n) => n,
            NativeBlock::Sweep(w) => w,
            NativeBlock::SignalDetect(g) => g,
            NativeBlock::Envelope(g) => g,
            NativeBlock::Compare(g) => g,
            NativeBlock::MinMax(g) => g,
            NativeBlock::AuxAdc(g) => g,
            NativeBlock::GpioIn(g) => g,
            NativeBlock::GpioOut(g) => g,
        }
    }

    /// The block's generator, mutable (to set controls).
    pub fn generator_mut(&mut self) -> &mut dyn NativeGen {
        match self {
            NativeBlock::Gain(g) => g,
            NativeBlock::Eq(e) => e,
            NativeBlock::FirstOrder(f) => f,
            NativeBlock::Volume(g) => g,
            NativeBlock::Mute(g) => g,
            NativeBlock::Polarity(g) => g,
            NativeBlock::Clipper(g) => g,
            NativeBlock::Dc(g) => g,
            NativeBlock::Mixer(m) => m,
            NativeBlock::Crossfade(x) => x,
            NativeBlock::Mux(m) => m,
            NativeBlock::Demux(d) => d,
            NativeBlock::Delay(g) => g,
            NativeBlock::Compressor(g) => g,
            NativeBlock::Crossover(x) => x,
            NativeBlock::Sine(s) => s,
            NativeBlock::Oscillator(o) => o,
            NativeBlock::Noise(n) => n,
            NativeBlock::Sweep(w) => w,
            NativeBlock::SignalDetect(g) => g,
            NativeBlock::Envelope(g) => g,
            NativeBlock::Compare(g) => g,
            NativeBlock::MinMax(g) => g,
            NativeBlock::AuxAdc(g) => g,
            NativeBlock::GpioIn(g) => g,
            NativeBlock::GpioOut(g) => g,
        }
    }

    /// The block's class name (`"Native.Gain"`).
    pub fn class(&self) -> &'static str {
        self.generator().class()
    }
}

/// A generated cell body: IR lines with named pins and the pin layout for
/// `compile::parse_named` (space-separated `I{k}` / `O{k}`, inputs first, then outputs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Body {
    /// IR lines: `#define_spi_coeff` / `#define_data` declarations, then the process lines.
    pub lines: Vec<String>,
    /// Pin order (`"I0 I1 O0 O1"`): schematic pin `P{n}` is entry `n - 1`.
    pub layout: String,
}

/// One user-facing control of a native block: the Rust-side sibling of
/// [`crate::params::Control`], for blocks whose settings are not in SigmaStudio's schema.
#[derive(Debug, Clone, PartialEq)]
pub struct NativeControl {
    /// Label shown next to the control (`"Gain"`, `"Gain 2"`).
    pub label: String,
    /// Display unit (`"dB"`), if any.
    pub unit: Option<&'static str>,
    /// Suggested slider range.
    pub min: f64,
    pub max: f64,
    /// Widest value the coefficient can represent (≥ the slider range).
    pub hard_min: f64,
    pub hard_max: f64,
    /// Value of a freshly placed block.
    pub default: f64,
    /// Indices, in coefficient declaration order ([`crate::compile::coeff_names`]), of the
    /// coefficients this control writes.
    pub coeffs: Vec<usize>,
}

/// A block's SigmaStudio equivalent: catalog cells (local ids `0..`) and their internal nets, plus
/// where each of the native block's pins lands.
#[derive(Debug, Clone, Default)]
pub struct Reference {
    /// The SigmaStudio cells and the nets between them, in emission order.
    pub ic: Ic,
    /// Per native input (by ordinal): the reference input pins it feeds.
    pub inputs: Vec<Vec<PinRef>>,
    /// Per native output (by ordinal): the reference output pin that drives it.
    pub outputs: Vec<PinRef>,
}

/// A native block's code generator and its metadata.
///
/// Settings split into **structural** ones (anything that changes the program or the `spi_map`:
/// channel count, linking, topology) and **tunables** (anything else, which only changes
/// coefficient values, so Live tuning stays a safeload). [`NativeGen::structure_key`] names the
/// structural part; a test per block checks that changing only tunables keeps
/// `CompiledProgram::same_layout`.
pub trait NativeGen {
    /// The block's class name (`"Native.Gain"`).
    fn class(&self) -> &'static str;

    /// Pin labels: (inputs, outputs). Schematic pins are the inputs (P1..), then the outputs.
    fn pins(&self) -> (Vec<String>, Vec<String>);

    /// The cell body, or why these settings can't be built.
    fn body(&self) -> Result<Body, String>;

    /// Coefficient values in the body's declaration order (one per `#define_spi_coeff`).
    fn coeff_values(&self) -> Vec<f64>;

    /// What the program depends on: equal keys ⇒ same program and `spi_map`.
    fn structure_key(&self) -> String;

    /// User-facing controls.
    fn controls(&self) -> Vec<NativeControl>;

    /// The current value of control `k` (in [`NativeGen::controls`] order).
    fn control_value(&self, k: usize) -> Option<f64>;

    /// Set control `k`; returns whether `k` exists. Only ever changes tunables.
    fn set_control(&mut self, k: usize, value: f64) -> bool;

    /// The equivalent SigmaStudio cell graph (see [`Reference`]).
    fn reference(&self) -> Reference;
}

/// The `spi_map` name of native coefficient `name` in the `ord`-th (1-based, emission order)
/// instance of `class`: `{Block}{ord}_{name}`, e.g. `Gain1_gain`, `Gain2_gain_ch3`. Stable across
/// edits elsewhere in the design except for the per-class ordinal, as SigmaStudio's names are.
pub fn spi_name(class: &str, ord: u16, name: &str) -> String {
    let block = class.strip_prefix(PREFIX).unwrap_or(class);
    format!("{block}{ord}_{name}")
}

/// Split native schematic pin `pin` (1-based) into (is input, ordinal), given the block's pin
/// counts. Native blocks number their inputs first, then their outputs.
fn pin_ordinal(ins: usize, outs: usize, pin: u16) -> Option<(bool, usize)> {
    let p = (pin as usize).checked_sub(1)?;
    if p < ins {
        Some((true, p))
    } else if p < ins + outs {
        Some((false, p - ins))
    } else {
        None
    }
}

/// `ic` with every native block replaced by its SigmaStudio [`Reference`] (Compatible mode).
///
/// The reference cells take the native cell's place in `ic.cells` (so emission order is kept); the
/// first one keeps the native cell's id, the others get fresh ids above every existing one. Nets
/// keep their order: a net from a native output starts at the reference pin driving it, a native
/// input becomes the reference pins it feeds, and each reference's internal nets follow. Without
/// native blocks `ic` is returned as is.
pub fn lower(ic: &Ic) -> Result<Cow<'_, Ic>, String> {
    if ic.cells.iter().all(|c| c.native.is_none()) {
        return Ok(Cow::Borrowed(ic));
    }
    let mut next_id = ic.cells.iter().map(|c| c.id).max().map_or(0, |m| m + 1);
    let mut out = Ic { cells: Vec::with_capacity(ic.cells.len()), nets: Vec::new() };
    // Per native cell: (input pin counts, output pin counts, reference with global ids).
    let mut lowered: HashMap<u32, (usize, usize, Reference)> = HashMap::new();
    let mut internal: Vec<Net> = Vec::new();
    for cell in &ic.cells {
        let Some(block) = &cell.native else {
            out.cells.push(cell.clone());
            continue;
        };
        check_class(cell, block)?;
        let g = block.generator();
        g.body()?;
        let (ins, outs) = g.pins();
        let r = g.reference();
        let ids: HashMap<u32, u32> =
            r.ic.cells
                .iter()
                .enumerate()
                .map(|(k, c)| {
                    let id = if k == 0 {
                        cell.id
                    } else {
                        next_id += 1;
                        next_id - 1
                    };
                    (c.id, id)
                })
                .collect();
        let map = |p: PinRef| PinRef { cell: ids[&p.cell], pin: p.pin };
        out.cells.extend(r.ic.cells.iter().map(|c| CellInstance { id: ids[&c.id], ..c.clone() }));
        internal.extend(
            r.ic.nets.iter().map(|n| Net { from: map(n.from), to: n.to.iter().copied().map(map).collect() }),
        );
        let mapped = Reference {
            ic: Ic::default(),
            inputs: r.inputs.iter().map(|v| v.iter().copied().map(map).collect()).collect(),
            outputs: r.outputs.iter().copied().map(map).collect(),
        };
        lowered.insert(cell.id, (ins.len(), outs.len(), mapped));
    }
    for n in &ic.nets {
        let from = match lowered.get(&n.from.cell) {
            Some((ins, outs, r)) => match pin_ordinal(*ins, *outs, n.from.pin) {
                Some((false, k)) => r.outputs[k],
                _ => return Err(format!("{}: pin {} is not an output", n.from.cell, n.from.pin)),
            },
            None => n.from,
        };
        let mut to = Vec::with_capacity(n.to.len());
        for t in &n.to {
            match lowered.get(&t.cell) {
                Some((ins, outs, r)) => match pin_ordinal(*ins, *outs, t.pin) {
                    Some((true, k)) => to.extend(r.inputs[k].iter().copied()),
                    _ => return Err(format!("{}: pin {} is not an input", t.cell, t.pin)),
                },
                None => to.push(*t),
            }
        }
        // `connect` merges nets that now share a source and keeps first-seen order.
        for t in to {
            out.connect(from, t);
        }
    }
    for n in internal {
        for t in n.to {
            out.connect(n.from, t);
        }
    }
    Ok(Cow::Owned(out))
}

/// The reference of a block (or a setting of one) SigmaStudio has no equivalent for: the block
/// itself, so Compatible mode compiles its generator ([`lower`] keeps a native cell found in a
/// reference as it is). Such blocks are validated functionally (class C).
pub(crate) fn own_reference(block: NativeBlock) -> Reference {
    let (ins, outs) = block.generator().pins();
    let (ins, outs) = (ins.len() as u16, outs.len() as u16);
    let mut ic = Ic::new();
    let cell = ic.add_native(block);
    Reference {
        ic,
        inputs: (0..ins).map(|k| vec![PinRef { cell, pin: k + 1 }]).collect(),
        outputs: (0..outs).map(|k| PinRef { cell, pin: ins + k + 1 }).collect(),
    }
}

/// A native cell's class must be its settings' class (a mismatch is a corrupt project).
pub(crate) fn check_class(cell: &CellInstance, block: &NativeBlock) -> Result<(), String> {
    if cell.cell_type == block.class() {
        Ok(())
    } else {
        Err(format!("{} (cell {}): settings are for {}", cell.cell_type, cell.id, block.class()))
    }
}

/// The body of native cell `cell` for `compile::cell_template`: `None` if it isn't native.
pub(crate) fn cell_body(cell: &CellInstance) -> Option<Result<Body, String>> {
    match &cell.native {
        Some(b) => Some(check_class(cell, b).and_then(|_| b.generator().body())),
        None if is_native(&cell.cell_type) => {
            Some(Err(format!("{} (cell {}): missing block settings", cell.cell_type, cell.id)))
        }
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_builds_every_class() {
        for class in classes() {
            let b = NativeBlock::default_for(class, 2).unwrap();
            assert_eq!(b.class(), class);
            assert!(is_native(class));
            b.generator().body().unwrap();
        }
        assert!(NativeBlock::default_for("Native.Nope", 1).is_none());
    }

    #[test]
    fn presets_build_their_class() {
        for p in PRESETS {
            for ch in [1, 2, 8] {
                let b = (p.build)(ch);
                assert_eq!(b.class(), p.class, "{}", p.label);
                b.generator().body().unwrap();
            }
        }
        assert!(classes().all(|c| PRESETS.iter().any(|p| p.class == c)));
    }

    #[test]
    fn pins_are_inputs_then_outputs() {
        assert_eq!(pin_ordinal(2, 3, 1), Some((true, 0)));
        assert_eq!(pin_ordinal(2, 3, 3), Some((false, 0)));
        assert_eq!(pin_ordinal(2, 3, 5), Some((false, 2)));
        assert_eq!(pin_ordinal(2, 3, 6), None);
        assert_eq!(pin_ordinal(2, 3, 0), None);
    }

    #[test]
    fn spi_names_drop_the_prefix() {
        assert_eq!(spi_name("Native.Gain", 1, "gain"), "Gain1_gain");
        assert_eq!(spi_name("Native.Gain", 2, "gain_ch3"), "Gain2_gain_ch3");
    }
}
