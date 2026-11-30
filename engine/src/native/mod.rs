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

/// Settings of a block with the given channel count (≥ 1; blocks without channels ignore it).
type BuildFn = fn(u16) -> NativeBlock;

/// A registered native block: its class, what the editor shows for it and the SigmaStudio cells it
/// replaces. Its default settings are its first preset's ([`NativeBlock::default_for`]).
pub struct NativeInfo {
    /// Class name (`"Native.Gain"`).
    pub class: &'static str,
    /// Display name (`"Gain"`).
    pub name: &'static str,
    /// One-line description of what the block does.
    pub description: &'static str,
    /// SigmaStudio classes whose behaviour this block fully covers: the editor's toolbox hides them
    /// by default in favour of the block (they still load, import and compile).
    pub replaces: &'static [&'static str],
}

/// A registry entry.
const fn block(
    class: &'static str,
    name: &'static str,
    description: &'static str,
    replaces: &'static [&'static str],
) -> NativeInfo {
    NativeInfo { class, name, description, replaces }
}

/// The registry: every native block, in toolbox order. Toolbox entries are [`PRESETS`].
const REGISTRY: &[NativeInfo] = &[
    block(
        gain::CLASS,
        "Gain",
        "A gain on 1 to 8 channels, one shared (linked) or one per-channel setting. The same code as \
         SigmaStudio's Gain (no slew) per channel; linked, it takes one parameter word.",
        gain::REPLACES,
    ),
    block(
        eq::CLASS,
        "Parametric EQ",
        "A cascade of up to 32 biquad bands on 1 to 8 channels, single or double precision, one \
         coefficient set for every channel. Band types, frequencies, gains, widths and bypass are \
         tunable live.",
        eq::REPLACES,
    ),
    block(
        first_order::CLASS,
        "First-order filter",
        "A first-order low/high-pass, shelf or all-pass, or a DC blocker, on 1 to 8 channels in double \
         precision, one coefficient set for every channel.",
        first_order::REPLACES,
    ),
    block(
        volume::CLASS,
        "Volume",
        "A clickless volume on 1 to 8 channels: the gain ramps to its target, one shared ramp (linked) \
         or one per channel; mute ramps down and back up.",
        volume::REPLACES,
    ),
    block(
        mute::CLASS,
        "Mute",
        "Mutes 1 to 8 channels together, clickless (a short ramp) or instantly.",
        mute::REPLACES,
    ),
    block(
        polarity::CLASS,
        "Polarity",
        "Inverts the polarity of the selected channels (1 to 8).",
        polarity::REPLACES,
    ),
    block(
        clipper::CLASS,
        "Clipper",
        "Hard-clips 1 to 8 channels at one shared threshold (dB).",
        clipper::REPLACES,
    ),
    block(dc::CLASS, "DC", "A constant source (default 1.0).", dc::REPLACES),
    block(
        mixer::CLASS,
        "Mixer",
        "Mixes 1 to 15 inputs into 1 to 16 outputs, one gain per crosspoint (off below -138 dB), \
         optionally clickless (every gain ramps).",
        mixer::REPLACES,
    ),
    block(
        crossfade::CLASS,
        "Crossfade",
        "Crossfades 1 to 16 channels from input A to input B along one shared ramp, the position set in \
         the panel or read from a pin.",
        crossfade::REPLACES,
    ),
    block(
        mux::MUX_CLASS,
        "Mux",
        "Picks one of 2 to 15 sources on 1 to 8 channels together, by one index (set in the panel or \
         read from a pin), optionally crossfading on a change.",
        mux::MUX_REPLACES,
    ),
    block(
        mux::DEMUX_CLASS,
        "Demux",
        "Routes each of 1 to 8 channels to one of 2 to 16 outputs (the others are silent), by one index \
         set in the panel or read from a pin.",
        mux::DEMUX_REPLACES,
    ),
    block(
        delay::CLASS,
        "Delay",
        "Delays 1 to 8 channels by up to a set maximum (samples), one shared delay (linked) or one per \
         channel. A delay of 0 is a true pass-through (Optimised compiler).",
        delay::REPLACES,
    ),
    block(
        compressor::CLASS,
        "Compressor",
        "A compressor, limiter or noise gate on 1 to 8 channels: one RMS or peak detector per channel \
         or one linked detector, one shared curve, optional post gain.",
        compressor::REPLACES,
    ),
    block(
        crossover::CLASS,
        "Crossover",
        "A 2- or 3-way crossover on 1 to 8 channels sharing one design (SigmaStudio's band types and \
         math), single or double precision; any band's polarity and gain is a parameter.",
        crossover::REPLACES,
    ),
    block(
        sine::CLASS,
        "Sine",
        "A sine oscillator (SigmaStudio's lookup sine), 1 to 15 outputs sharing it, each with its own \
         phase. Starts at -20 dB.",
        sine::REPLACES,
    ),
    block(
        oscillator::CLASS,
        "Oscillator",
        "A square, triangle, saw or pulse oscillator (SigmaStudio's code). Starts at -20 dB.",
        oscillator::REPLACES,
    ),
    block(
        noise::CLASS,
        "Noise",
        "White or pink noise on 1 to 8 uncorrelated channels. Starts off (tick On).",
        noise::REPLACES,
    ),
    block(
        sweep::CLASS,
        "Sweep",
        "A stepped sine sweep, linear or log, repeating or in bursts. Starts off (tick On).",
        sweep::REPLACES,
    ),
    block(
        signal_detect::CLASS,
        "Signal detect",
        "A silence detector over 1 to 8 channels: its output goes to 1.0 once the level has stayed at or \
         below the threshold for the duration, 0 while there is signal (auto-standby); optionally \
         drives a GPIO.",
        signal_detect::REPLACES,
    ),
    block(
        envelope::CLASS,
        "Envelope",
        "An envelope follower (RMS, average, peak or inter-sample peak) on 1 to 8 channels sharing one \
         set of time constants.",
        envelope::REPLACES,
    ),
    block(
        compare::CLASS,
        "Compare",
        "A per-channel comparator making a control signal: above a threshold (optionally with \
         hysteresis), a crossing pulse, zero or non-zero.",
        compare::REPLACES,
    ),
    block(
        minmax::CLASS,
        "Min / Max",
        "The largest, smallest or largest absolute value of 2 to 16 inputs, or |x| per channel.",
        minmax::REPLACES,
    ),
    block(
        aux_adc::CLASS,
        "Aux ADC",
        "An auxiliary-ADC input (a pot or control voltage) as a control signal, linear or with an audio \
         taper, optionally smoothed.",
        aux_adc::REPLACES,
    ),
    block(
        gpio::IN_CLASS,
        "GPIO input",
        "Multipurpose pins read as control signals: one level per pin, or one code (pin k weighs 2^k).",
        gpio::IN_REPLACES,
    ),
    block(
        gpio::OUT_CLASS,
        "GPIO output",
        "Drives a multipurpose pin from a signal (set the pin as a GPIO output in the hardware \
         settings).",
        gpio::OUT_REPLACES,
    ),
];

/// A toolbox entry that places a registered class with preset settings. Several entries share a
/// class (the Filter and Tone entries are parametric EQs), so a preset never needs its own class.
/// A class's first preset is its default.
#[derive(Debug, Clone, Copy)]
pub struct Preset {
    /// Toolbox label, unique among presets (the editor keys favorites on it).
    pub label: &'static str,
    /// The class it places.
    pub class: &'static str,
    /// Hover help; empty to use the class's [`NativeInfo::description`].
    pub description: &'static str,
    /// The settings for a channel count (`channels` ≥ 1).
    pub build: BuildFn,
}

impl Preset {
    /// The preset's description, or its class's.
    pub fn help(&self) -> &'static str {
        if self.description.is_empty() {
            info(self.class).map_or("", |i| i.description)
        } else {
            self.description
        }
    }
}

/// A preset with its class's description.
const fn preset(label: &'static str, class: &'static str, build: BuildFn) -> Preset {
    Preset { label, class, description: "", build }
}

/// A preset with its own description.
const fn described(
    label: &'static str,
    class: &'static str,
    description: &'static str,
    build: BuildFn,
) -> Preset {
    Preset { label, class, description, build }
}

/// Every preset, in toolbox order. Each class's first preset is its default.
pub const PRESETS: &[Preset] = &[
    preset("Gain", gain::CLASS, |channels| NativeBlock::Gain(Gain { channels, ..Gain::default() })),
    preset("Volume", volume::CLASS, |channels| NativeBlock::Volume(Volume { channels, ..Volume::default() })),
    preset("Mute", mute::CLASS, |channels| NativeBlock::Mute(Mute { channels, ..Mute::default() })),
    preset("Polarity", polarity::CLASS, |channels| {
        NativeBlock::Polarity(Polarity { channels, ..Polarity::default() })
    }),
    preset("Clipper", clipper::CLASS, |channels| {
        NativeBlock::Clipper(Clipper { channels, ..Clipper::default() })
    }),
    preset("Parametric EQ", eq::CLASS, |c| NativeBlock::Eq(Equalizer::parametric(c, 5))),
    described(
        "Filter",
        eq::CLASS,
        "One filter (a Butterworth low-pass at 1 kHz to start with): a parametric EQ with one band; any \
         band type, more bands later.",
        |c| NativeBlock::Eq(Equalizer::filter(c)),
    ),
    described(
        "Tone",
        eq::CLASS,
        "Bass and treble shelves (100 Hz and 10 kHz, flat): a parametric EQ with two shelving bands.",
        |c| NativeBlock::Eq(Equalizer::tone(c)),
    ),
    preset("First-order filter", first_order::CLASS, |channels| {
        NativeBlock::FirstOrder(FirstOrder { channels, ..FirstOrder::default() })
    }),
    described(
        "DC blocker",
        first_order::CLASS,
        "Removes DC on 1 to 8 channels (SigmaStudio's DC Blocking pole by default, cutoff tunable).",
        |c| NativeBlock::FirstOrder(FirstOrder::dc_blocker(c)),
    ),
    preset("DC", dc::CLASS, |_| NativeBlock::Dc(Dc::default())),
    preset("Mixer 2→1", mixer::CLASS, |_| NativeBlock::Mixer(Mixer::default())),
    described(
        "Stereo mixer 4→2",
        mixer::CLASS,
        "Two stereo pairs (inputs L1, R1, L2, R2) mixed into one stereo pair.",
        |_| NativeBlock::Mixer(Mixer::stereo(2)),
    ),
    preset("Crossfade", crossfade::CLASS, |channels| {
        NativeBlock::Crossfade(Crossfade { channels, ..Crossfade::default() })
    }),
    preset("Mux", mux::MUX_CLASS, |channels| NativeBlock::Mux(Mux { channels, ..Mux::default() })),
    described(
        "Mux (clickless)",
        mux::MUX_CLASS,
        "A mux that crossfades to the newly selected source instead of switching at once.",
        |channels| NativeBlock::Mux(Mux { channels, clickless: true, ..Mux::default() }),
    ),
    preset("Demux", mux::DEMUX_CLASS, |channels| NativeBlock::Demux(Demux { channels, ..Demux::default() })),
    preset("Delay", delay::CLASS, |channels| NativeBlock::Delay(Delay { channels, ..Delay::default() })),
    preset("Compressor", compressor::CLASS, compressor::compressor_preset),
    described(
        "Limiter",
        compressor::CLASS,
        "A peak limiter: 100:1 above -1 dB, hard knee, 200 dB/s recovery.",
        compressor::limiter_preset,
    ),
    described(
        "Noise gate",
        compressor::CLASS,
        "Attenuates the signal below -60 dB (1:10 expansion), unity above, 50 ms hold.",
        compressor::gate_preset,
    ),
    preset("Crossover 2-way", crossover::CLASS, |c| NativeBlock::Crossover(Crossover::two_way(c))),
    preset("Crossover 3-way", crossover::CLASS, |c| NativeBlock::Crossover(Crossover::three_way(c))),
    preset("Sine", sine::CLASS, |_| NativeBlock::Sine(Sine::default())),
    described("Quadrature sine", sine::CLASS, "Two sines 90° apart (sine and cosine).", |_| {
        NativeBlock::Sine(Sine::quadrature())
    }),
    preset("Square", oscillator::CLASS, |_| NativeBlock::Oscillator(Oscillator::default())),
    preset("Triangle", oscillator::CLASS, |_| osc(oscillator::Shape::Triangle)),
    preset("Saw", oscillator::CLASS, |_| osc(oscillator::Shape::Saw)),
    described("Pulse", oscillator::CLASS, "A 0 / 1 pulse with a duty cycle.", |_| {
        osc(oscillator::Shape::Pulse)
    }),
    preset("White noise", noise::CLASS, |channels| {
        NativeBlock::Noise(Noise { channels, ..Noise::default() })
    }),
    described("Pink noise", noise::CLASS, "Noise falling 3 dB per octave. Starts off (tick On).", |c| {
        NativeBlock::Noise(Noise::pink(c))
    }),
    preset("Sweep", sweep::CLASS, |_| NativeBlock::Sweep(Sweep::default())),
    preset("Signal detect", signal_detect::CLASS, |channels| {
        NativeBlock::SignalDetect(SignalDetect { channels, ..SignalDetect::default() })
    }),
    preset("Envelope (RMS)", envelope::CLASS, |channels| {
        NativeBlock::Envelope(Envelope { channels, ..Envelope::default() })
    }),
    preset("Envelope (peak)", envelope::CLASS, |channels| {
        NativeBlock::Envelope(Envelope { channels, detector: EnvelopeDetector::Peak, ..Envelope::default() })
    }),
    preset("Compare", compare::CLASS, |channels| {
        NativeBlock::Compare(Compare { channels, ..Compare::default() })
    }),
    preset("Compare (hysteresis)", compare::CLASS, |channels| {
        NativeBlock::Compare(Compare { channels, hysteresis: true, ..Compare::default() })
    }),
    described(
        "Crossing detect",
        compare::CLASS,
        "A one-sample 1.0 pulse when the input crosses the threshold (either way).",
        |channels| {
            NativeBlock::Compare(Compare { channels, mode: CompareMode::Crossing, ..Compare::default() })
        },
    ),
    preset("Max", minmax::CLASS, |_| NativeBlock::MinMax(MinMax::default())),
    preset("Min", minmax::CLASS, |_| NativeBlock::MinMax(MinMax { op: MinMaxOp::Min, ..MinMax::default() })),
    preset("Abs max", minmax::CLASS, |_| {
        NativeBlock::MinMax(MinMax { op: MinMaxOp::AbsMax, ..MinMax::default() })
    }),
    preset("Abs", minmax::CLASS, |channels| {
        NativeBlock::MinMax(MinMax { op: MinMaxOp::Abs, inputs: channels })
    }),
    preset("Aux ADC", aux_adc::CLASS, |_| NativeBlock::AuxAdc(AuxAdc::default())),
    described(
        "Volume pot",
        aux_adc::CLASS,
        "A pot on aux ADC 0 with an audio taper and smoothing: feed it to a gain's control input.",
        |_| NativeBlock::AuxAdc(AuxAdc::volume_pot(0)),
    ),
    preset("GPIO input", gpio::IN_CLASS, |_| NativeBlock::GpioIn(GpioIn::default())),
    described(
        "GPIO code",
        gpio::IN_CLASS,
        "Two pins read as one number 0..3 (pin k weighs 2^k), e.g. a mux index.",
        |_| NativeBlock::GpioIn(GpioIn::code(2)),
    ),
    preset("GPIO output", gpio::OUT_CLASS, |_| NativeBlock::GpioOut(GpioOut::default())),
];

/// An oscillator preset.
fn osc(shape: oscillator::Shape) -> NativeBlock {
    NativeBlock::Oscillator(Oscillator::with_shape(shape))
}

/// The preset labelled `label`.
pub fn preset_by_label(label: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.label == label)
}

/// Every registered native class, in toolbox order.
pub fn classes() -> impl Iterator<Item = &'static str> {
    REGISTRY.iter().map(|i| i.class)
}

/// Every registered native block, in toolbox order.
pub fn infos() -> &'static [NativeInfo] {
    REGISTRY
}

/// The registry entry of native `class`, if registered.
pub fn info(class: &str) -> Option<&'static NativeInfo> {
    REGISTRY.iter().find(|i| i.class == class)
}

/// The native block that replaces SigmaStudio class `class` in the toolbox, if any.
pub fn replaced_by(class: &str) -> Option<&'static NativeInfo> {
    REGISTRY.iter().find(|i| i.replaces.contains(&class))
}

impl NativeBlock {
    /// Default settings of native `class` with `channels` channels (0 is taken as 1; blocks without
    /// channels ignore it). `None` if `class` is not a registered native block.
    pub fn default_for(class: &str, channels: u16) -> Option<NativeBlock> {
        PRESETS.iter().find(|p| p.class == class).map(|p| (p.build)(channels.max(1)))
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

/// A setting of a native block shown as a checkbox, count or choice in a generic settings panel
/// (sliders are [`NativeControl`]s). Values are integers: a count, 0 / 1 for a flag, an index into
/// a choice's options.
///
/// A **structural** setting (channel count, linking, topology) can change the program, so changing
/// it on a running board means a full download. A **tunable** one (mute, invert) only changes the
/// parameter words in `coeffs`, so Live tuning writes them with a safeload.
#[derive(Debug, Clone, PartialEq)]
pub struct NativeSetting {
    /// Label shown next to the setting (`"Channels"`, `"Invert 2"`).
    pub label: String,
    /// What values it takes.
    pub kind: SettingKind,
    /// Hover help.
    pub help: &'static str,
    /// Whether changing it can change the program (see above).
    pub structural: bool,
    /// For a tunable setting, the indices (coefficient declaration order) of the coefficients it
    /// writes; empty for a structural one.
    pub coeffs: Vec<usize>,
}

impl NativeSetting {
    /// A structural setting.
    pub fn structural(label: impl Into<String>, kind: SettingKind, help: &'static str) -> NativeSetting {
        NativeSetting { label: label.into(), kind, help, structural: true, coeffs: Vec::new() }
    }

    /// A tunable setting writing coefficients `coeffs`.
    pub fn tunable(
        label: impl Into<String>,
        kind: SettingKind,
        help: &'static str,
        coeffs: Vec<usize>,
    ) -> NativeSetting {
        NativeSetting { label: label.into(), kind, help, structural: false, coeffs }
    }

    /// The channel-count setting every multi-channel block starts with.
    pub(crate) fn channels(max: u16) -> NativeSetting {
        NativeSetting::structural(
            "Channels",
            SettingKind::Count { min: 1, max: max as u32 },
            "Inputs and outputs, one per channel. Removing channels drops their wires.",
        )
    }

    /// The largest value this setting takes.
    pub fn max(&self) -> u32 {
        match &self.kind {
            SettingKind::Count { max, .. } => *max,
            SettingKind::Flag => 1,
            SettingKind::Choice(o) => o.len().saturating_sub(1) as u32,
        }
    }
}

/// The values a [`NativeSetting`] takes.
#[derive(Debug, Clone, PartialEq)]
pub enum SettingKind {
    /// A count in `min..=max`.
    Count { min: u32, max: u32 },
    /// Off (0) or on (1).
    Flag,
    /// One of these options (by index).
    Choice(Vec<String>),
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

    /// Settings shown as checkboxes, counts or choices (see [`NativeSetting`]): the structural
    /// ones, and the tunable on / off switches (mute, invert).
    fn settings(&self) -> Vec<NativeSetting>;

    /// The current value of setting `k` (in [`NativeGen::settings`] order).
    fn setting_value(&self, k: usize) -> Option<u32>;

    /// Set setting `k` (clamped to its range); returns whether `k` exists.
    fn set_setting(&mut self, k: usize, value: u32) -> bool;

    /// Bring every setting into range (a corrupt or hand-edited file): structural values clamped,
    /// non-finite tunables reset to their defaults. A valid block is left unchanged.
    fn sanitize(&mut self);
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
            // A class this build doesn't register comes from a newer version's file.
            let why = if info(&cell.cell_type).is_some() {
                ""
            } else {
                " (a native block this version doesn't know: saved by a newer adau-editor?)"
            };
            Some(Err(format!("{} (cell {}): missing block settings{why}", cell.cell_type, cell.id)))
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
        for i in infos() {
            assert!(info(i.class).is_some() && !i.name.is_empty() && !i.description.is_empty());
            for r in i.replaces {
                assert!(!is_native(r), "{} replaces a SigmaStudio class, not {r}", i.class);
                // A catalog class, or one of the compiler's synthetic hardware inputs.
                let synthetic = [crate::compile::AUX_ADC_INPUT_CLASS, crate::compile::GPIO_INPUT_CLASS];
                assert!(
                    crate::catalog::params(r).is_some() || synthetic.contains(r),
                    "{r} is not a cell class"
                );
                assert_eq!(replaced_by(r).map(|x| x.class), Some(i.class));
            }
        }
        assert_eq!(replaced_by("SWGain1940DBAlg").map(|i| i.class), Some(volume::CLASS));
        assert!(replaced_by("ExtSWGainDB").is_none(), "an externally controlled gain is not a volume");
    }

    /// Every block's settings stay in range and a sanitized default is unchanged.
    #[test]
    fn settings_are_clamped_and_sanitize_keeps_valid_blocks() {
        for class in classes() {
            let mut b = NativeBlock::default_for(class, 2).unwrap();
            let before = b.clone();
            b.generator_mut().sanitize();
            assert_eq!(b, before, "{class}");
            let g = b.generator_mut();
            for (k, s) in g.settings().iter().enumerate() {
                assert_eq!(s.structural, s.coeffs.is_empty(), "{class}: {}", s.label);
                // An earlier setting can remove a later one (a select pin removes Selected).
                if k >= g.settings().len() {
                    continue;
                }
                assert!(g.set_setting(k, u32::MAX));
                // The range can depend on other settings (a delay line's length on the channels).
                let hi = g.settings()[k].max();
                assert_eq!(g.setting_value(k), Some(hi), "{class}: {}", s.label);
                assert!(g.body().is_ok(), "{class}: {} at its maximum", s.label);
            }
            assert!(!g.set_setting(g.settings().len(), 0));
        }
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
        for (k, p) in PRESETS.iter().enumerate() {
            assert!(info(p.class).is_some(), "{}: unregistered class {}", p.label, p.class);
            assert!(PRESETS[..k].iter().all(|q| q.label != p.label), "{}: label used twice", p.label);
            assert_eq!(preset_by_label(p.label).map(|q| q.class), Some(p.class));
        }
        // A class's default is its first preset.
        assert_eq!(
            NativeBlock::default_for(eq::CLASS, 2),
            Some(NativeBlock::Eq(Equalizer::parametric(2, 5)))
        );
    }

    /// Tunable settings (mute, invert) are parameter-only: the structure key stays, and only the
    /// coefficients they name change.
    #[test]
    fn tunable_settings_only_write_their_coefficients() {
        for p in PRESETS {
            let b = (p.build)(3);
            let g = b.generator();
            for (k, s) in g.settings().iter().enumerate().filter(|(_, s)| !s.structural) {
                let mut t = b.clone();
                let v = g.setting_value(k).unwrap();
                assert!(t.generator_mut().set_setting(k, 1 - v.min(1)), "{}: {}", p.label, s.label);
                assert_eq!(t.generator().structure_key(), g.structure_key(), "{}: {}", p.label, s.label);
                let (old, new) = (g.coeff_values(), t.generator().coeff_values());
                let changed: Vec<usize> = (0..old.len()).filter(|&i| old[i] != new[i]).collect();
                assert!(!changed.is_empty(), "{}: {} changes nothing", p.label, s.label);
                assert!(changed.iter().all(|i| s.coeffs.contains(i)), "{}: {}", p.label, s.label);
            }
        }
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
