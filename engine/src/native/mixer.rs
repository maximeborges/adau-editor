//! `Native.Mixer`: the mixer / router. M inputs × K outputs, each a group of N channels (1..=8,
//! so one crosspoint carries a stereo pair), and every output its own **mode**:
//!
//! - **Mix**: a gain per input (dB or off), optionally clickless (every crosspoint ramps).
//!   SigmaStudio's matrix-mixer row (`NxNMixer1940Alg`) or clickless mixer (`MultCtrlMixerSlewAlg`)
//!   per output channel, the channels of a group sharing the gains (and, clickless, the ramps).
//! - **Select**: exactly one input routed, by an index (a parameter or a control pin). The index
//!   mux code (`DCinputmuxAlg`, the index loaded once for the group); every non-clickless Select
//!   output of a block reads one shared copy of the inputs. Clickless: the optimiser's shared
//!   crossfade (`DCinputmuxAlgSlew`'s body, the crossfade control run once for the group).
//! - **Crossfade**: two chosen inputs A / B and a position (a parameter or a control pin) that
//!   ramps to its target: `XFadeAlg`'s code grown to the group.
//! - **Route**: the outputs in Route mode share one index and one source input, and carry it to
//!   the selected one of them (the others are silent): `IndexDemuxAlg`'s code (a demux).
//!
//! Every mode emits the code its SigmaStudio cell runs (or cheaper code that is bit-identical), so
//! the block is class A against its reference: one SigmaStudio cell per output channel (per channel
//! of the routed group for Route), a `DCInpAlg` holding each parameter index / position. See
//! docs/internals/NATIVE.md.
//!
//! Older native blocks (`Native.Crossfade`, `Native.Mux`, `Native.Demux` and the previous mixer
//! fields) load as mixer settings: [`legacy`].

use super::{Body, NativeControl, NativeGen, NativeSetting, Reference, SettingKind};
use serde::{Deserialize, Serialize};

mod code;
pub mod legacy;

/// Class name.
pub const CLASS: &str = "Native.Mixer";

/// Most inputs (groups): `MultCtrlMixerSlewAlg` and `DCinputmuxAlg` grow to 15.
pub const MAX_INPUTS: u16 = 15;

/// Most outputs (groups): `IndexDemuxAlg` grows to 16.
pub const MAX_OUTPUTS: u16 = 16;

/// Most channels per group.
pub const MAX_CHANNELS: u16 = 8;

/// A Select output's clickless "SW Slew Rate" range (`DCinputmuxAlgSlew`).
pub const SELECT_SLEW: (u8, u8) = (6, 22);

/// A Crossfade output's "Step" range (`XFadeAlg`).
pub const CROSSFADE_SLEW: (u8, u8) = (1, 23);

/// SigmaStudio cells this block fully covers: every mixer (one output row with a gain per input,
/// with or without slew, one or several controls) and the plain adder (a 0 dB mix), the crossfade,
/// the index muxes (mono, stereo, clickless) and the clickless switch muxes, the index demuxes.
pub(crate) const REPLACES: &[&str] = &[
    "NxNMixer1940Alg",
    "MultCtrlMixer1940Alg",
    "MultCtrlMixerSlewAlg",
    "SingleCtrlMixer1940",
    "SingleCtrlMixerNEW1940",
    "SingleCtrlMixerSLEW",
    "AdderAlg",
    "XFadeAlg",
    "DCinputmuxAlg",
    "DCinputmux_stereo_Alg",
    "DCinputmuxAlgSlew",
    "monoMuxSwSlew",
    "StMuxSwSlew",
    "IndexDemuxAlg",
    "StereoIndexDemuxAlg",
];

/// How one output (group) is made from the inputs. Structural.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Mode {
    /// A gain per input.
    #[default]
    Mix,
    /// One input, by index.
    Select,
    /// Two inputs A / B weighted by a ramped position.
    Crossfade,
    /// One of the block's routed outputs carries the route input (a demux).
    Route,
}

/// The settings of one output (group).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Output {
    /// What the output carries. Structural.
    pub mode: Mode,
    /// Mix: every crosspoint ramps to a new gain; Select: crossfade to a newly selected input.
    /// Structural.
    pub clickless: bool,
    /// Select / Crossfade: the index / position comes from a control pin instead of the panel.
    /// Structural.
    pub pin: bool,
    /// Select: the input, 0-based (clamped). Tunable.
    pub select: u16,
    /// Crossfade: input A (position 0), 0-based. Structural.
    pub a: u16,
    /// Crossfade: input B (position 1), 0-based. Structural.
    pub b: u16,
    /// Crossfade: target position, 0 = only A, 1 = only B (clamped). Tunable.
    pub position: f64,
    /// Ramp speed, 2^-slew of the remaining way per sample. Select (clickless): "SW Slew Rate"
    /// [`SELECT_SLEW`]; Crossfade: "Step" [`CROSSFADE_SLEW`]; default 12. Tunable.
    pub slew: u8,
}

impl Default for Output {
    fn default() -> Output {
        Output {
            mode: Mode::Mix,
            clickless: false,
            pin: false,
            select: 0,
            a: 0,
            b: 1,
            position: 0.0,
            slew: 12,
        }
    }
}

impl Output {
    /// An output in `mode`.
    pub fn new(mode: Mode) -> Output {
        Output { mode, ..Output::default() }
    }
}

/// The Route group's settings (the outputs in [`Mode::Route`]).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Route {
    /// The routed input, 0-based. Structural.
    pub input: u16,
    /// The index comes from a control pin instead of `select`. Structural.
    pub pin: bool,
    /// Which routed output carries the input (0 = the first output in Route mode). Tunable.
    pub select: u16,
}

/// Settings of a [`CLASS`] block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "MixerRepr")]
pub struct Mixer {
    /// Channels per input and output group (1..=[`MAX_CHANNELS`]). Structural.
    pub channels: u16,
    /// Input groups (1..=[`MAX_INPUTS`]). Structural.
    pub inputs: u16,
    /// Output groups (1..=[`MAX_OUTPUTS`]). Structural.
    pub outputs: u16,
    /// Mix crosspoint gains in dB, `gains_db[output][input]` (0-based); `None` = off (a 0
    /// coefficient). A missing entry is 0 dB. Tunable.
    pub gains_db: Vec<Vec<Option<f64>>>,
    /// Per output; a missing entry is a plain Mix output.
    pub outs: Vec<Output>,
    /// The Route group.
    pub route: Route,
}

impl Default for Mixer {
    fn default() -> Mixer {
        Mixer::mix(1, 2, 1)
    }
}

/// [`Mixer`] as stored, accepting the previous mixer's fields: a file without `outs` whose
/// `clickless` was set made every output a clickless mix.
#[derive(Deserialize)]
#[serde(default)]
struct MixerRepr {
    channels: u16,
    inputs: u16,
    outputs: u16,
    gains_db: Vec<Vec<Option<f64>>>,
    outs: Option<Vec<Output>>,
    route: Route,
    clickless: bool,
}

impl Default for MixerRepr {
    fn default() -> MixerRepr {
        let m = Mixer::default();
        MixerRepr {
            channels: m.channels,
            inputs: m.inputs,
            outputs: m.outputs,
            gains_db: m.gains_db,
            outs: None,
            route: m.route,
            clickless: false,
        }
    }
}

impl From<MixerRepr> for Mixer {
    fn from(r: MixerRepr) -> Mixer {
        let outs = r.outs.unwrap_or_else(|| {
            let clickless = Output { clickless: true, ..Output::default() };
            if r.clickless {
                vec![clickless; r.outputs as usize]
            } else {
                Vec::new()
            }
        });
        Mixer {
            channels: r.channels,
            inputs: r.inputs,
            outputs: r.outputs,
            gains_db: r.gains_db,
            outs,
            route: r.route,
        }
    }
}

/// A control input pin: what it sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Control {
    /// Output `o`'s Select index (28.0, 0 = the first input).
    Select(u16),
    /// Output `o`'s Crossfade position (0..1).
    Position(u16),
    /// The Route group's index (28.0, 0 = the first routed output).
    Route,
}

/// What a pin of the block is, independent of where it sits: the editor keeps a wire on the pin
/// with the same key when a structural edit moves pins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PinKey {
    /// A control input.
    Control(Control),
    /// Channel `channel` of input group `group` (0-based).
    Input { group: u16, channel: u16 },
    /// Channel `channel` of output group `group` (0-based).
    Output { group: u16, channel: u16 },
}

/// One coefficient of the block, in declaration order ([`Mixer::coeffs`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Coeff {
    /// Mix crosspoint (output, input).
    Gain(usize, usize),
    /// Select index of an output.
    Select(usize),
    /// Clickless Select ramp step `2^-rate` of an output.
    Step(usize),
    /// Its complement `2^(rate-23)`.
    StepComplement(usize),
    /// Crossfade target of an output.
    Position(usize),
    /// Crossfade ramp step `2^-slew` of an output.
    CrossfadeStep(usize),
    /// The Route index.
    Route,
}

/// The 28.0 index word SigmaStudio writes for selection `k` (k LSBs of a 5.23 word).
pub(crate) fn index_word(k: u16) -> f64 {
    k as f64 / (1u32 << 23) as f64
}

/// The slew words SigmaStudio's `DCinputmuxAlgSlew` writes for "SW Slew Rate" `rate`: `2^-rate`
/// and its complement `2^(rate-23)` (`params::apply`, `mux_slew_step`).
pub(crate) fn slew_words(rate: u8) -> [f64; 2] {
    let mut p = [0.0; 2];
    let ctx = crate::params::Ctx::new(crate::filter::FS_DEFAULT, 1);
    let rate = rate.clamp(SELECT_SLEW.0, SELECT_SLEW.1) as f64;
    crate::params::apply("DCinputmuxAlgSlew", &[rate], ctx, &mut p);
    p
}

/// " L" / " R" for a stereo group, " ch c" past that, nothing for mono.
pub fn channel_suffix(n: usize, c: usize) -> String {
    match n {
        1 => String::new(),
        2 => [" L", " R"][c.min(1)].to_string(),
        _ => format!(" ch {}", c + 1),
    }
}

/// `s` with its first letter upper-case.
fn capitalised(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

impl Mixer {
    /// `inputs` × `outputs` groups of `channels`, every output a mix with every crosspoint at 0 dB.
    pub fn mix(channels: u16, inputs: u16, outputs: u16) -> Mixer {
        Mixer { channels, inputs, outputs, gains_db: Vec::new(), outs: Vec::new(), route: Route::default() }
    }

    /// One output selecting one of `inputs` (the first), optionally clickless.
    pub fn select(channels: u16, inputs: u16, clickless: bool) -> Mixer {
        let out = Output { mode: Mode::Select, clickless, ..Output::default() };
        Mixer { outs: vec![out], ..Mixer::mix(channels, inputs, 1) }
    }

    /// One output crossfading from input 1 (A) to input 2 (B).
    pub fn crossfade(channels: u16) -> Mixer {
        Mixer { outs: vec![Output::new(Mode::Crossfade)], ..Mixer::mix(channels, 2, 1) }
    }

    /// `n` × `n`, every output selecting its own input (output k ← input k).
    pub fn router(channels: u16, n: u16) -> Mixer {
        let outs = (0..n).map(|k| Output { mode: Mode::Select, select: k, ..Output::default() }).collect();
        Mixer { outs, ..Mixer::mix(channels, n, n) }
    }

    /// One input routed to one of `outputs` (a demux), the first selected.
    pub fn demux(channels: u16, outputs: u16) -> Mixer {
        Mixer { outs: vec![Output::new(Mode::Route); outputs as usize], ..Mixer::mix(channels, 1, outputs) }
    }

    fn sizes(&self) -> (usize, usize, usize) {
        (self.channels as usize, self.inputs as usize, self.outputs as usize)
    }

    /// Output `o`'s settings (a missing entry is a plain mix).
    pub fn out(&self, o: usize) -> Output {
        self.outs.get(o).cloned().unwrap_or_default()
    }

    /// Output `o`'s settings, mutable (filling in missing entries).
    pub fn out_mut(&mut self, o: usize) -> &mut Output {
        if self.outs.len() <= o {
            self.outs.resize(o + 1, Output::default());
        }
        &mut self.outs[o]
    }

    /// Output `o`'s mode.
    pub fn mode(&self, o: usize) -> Mode {
        self.outs.get(o).map_or(Mode::Mix, |x| x.mode)
    }

    /// The outputs in Route mode, in order.
    pub fn routed(&self) -> Vec<usize> {
        (0..self.outputs as usize).filter(|&o| self.mode(o) == Mode::Route).collect()
    }

    /// Output `o`'s selected input, clamped to the inputs.
    pub fn selected(&self, o: usize) -> u16 {
        self.out(o).select.min(self.inputs.saturating_sub(1))
    }

    /// Output `o`'s crossfade inputs (A, B), clamped to the inputs.
    pub fn crossfade_inputs(&self, o: usize) -> (u16, u16) {
        let x = self.out(o);
        let top = self.inputs.saturating_sub(1);
        (x.a.min(top), x.b.min(top))
    }

    /// The routed input, clamped.
    pub fn route_input(&self) -> u16 {
        self.route.input.min(self.inputs.saturating_sub(1))
    }

    /// The routed output carrying the input (an index into [`Mixer::routed`]), clamped.
    pub fn route_select(&self) -> u16 {
        self.route.select.min(self.routed().len().saturating_sub(1) as u16)
    }

    /// Whether output `o`'s index / position comes from a control pin.
    pub fn has_control_pin(&self, o: usize) -> bool {
        let x = self.out(o);
        match x.mode {
            Mode::Select => x.pin && self.inputs >= 2,
            Mode::Crossfade => x.pin,
            _ => false,
        }
    }

    /// The control input pins, in pin order: per output (Select with more than one input, or
    /// Crossfade, with `pin`), the Route pin at the first routed output (with two or more routed
    /// outputs and `route.pin`).
    pub fn control_pins(&self) -> Vec<Control> {
        let routed = self.routed();
        let mut v = Vec::new();
        for o in 0..self.outputs as usize {
            match self.mode(o) {
                Mode::Select if self.has_control_pin(o) => v.push(Control::Select(o as u16)),
                Mode::Crossfade if self.has_control_pin(o) => v.push(Control::Position(o as u16)),
                Mode::Route if routed.len() >= 2 && self.route.pin && routed[0] == o => {
                    v.push(Control::Route)
                }
                _ => {}
            }
        }
        v
    }

    /// Every pin's key: (inputs, outputs), in pin order.
    pub fn pin_keys(&self) -> (Vec<PinKey>, Vec<PinKey>) {
        let (n, m, k) = (self.channels, self.inputs, self.outputs);
        let mut ins: Vec<PinKey> = self.control_pins().into_iter().map(PinKey::Control).collect();
        for group in 0..m {
            ins.extend((0..n).map(|channel| PinKey::Input { group, channel }));
        }
        let outs = (0..k).flat_map(|group| (0..n).map(move |channel| PinKey::Output { group, channel }));
        (ins, outs.collect())
    }

    /// The gain in dB from input `i` to output `o` (0-based); `None` = off.
    pub fn gain_db(&self, o: usize, i: usize) -> Option<f64> {
        match self.gains_db.get(o).and_then(|r| r.get(i)) {
            Some(g) => *g,
            None => Some(0.0),
        }
    }

    /// Set the gain from input `i` to output `o`; `None` (or −∞) = off.
    pub fn set_gain_db(&mut self, o: usize, i: usize, db: Option<f64>) {
        let db = db.filter(|d| *d != f64::NEG_INFINITY);
        if self.gains_db.len() <= o {
            self.gains_db.resize(o + 1, Vec::new());
        }
        let row = &mut self.gains_db[o];
        if row.len() <= i {
            row.resize(i + 1, Some(0.0));
        }
        row[i] = db;
    }

    /// The linear gain of a crosspoint: SigmaStudio's mixer formula `10^(dB/20)` (no clamp: the
    /// 5.23 encoder saturates), 0 when off.
    pub fn linear(db: Option<f64>) -> f64 {
        match db {
            Some(d) if !d.is_nan() => 10f64.powf(d / 20.0),
            _ => 0.0,
        }
    }

    /// Output `o`'s crossfade target, clamped to 0..=1.
    fn target(&self, o: usize) -> f64 {
        let p = self.out(o).position;
        if p.is_nan() {
            0.0
        } else {
            p.clamp(0.0, 1.0)
        }
    }

    /// The coefficients, in declaration order: per output, Mix gains (`gain_out{o}_in{i}`), the
    /// Select index (`select_out{o}`, unless on a pin) and clickless ramp words (`step_out{o}`,
    /// `stepcomplement_out{o}`), the Crossfade position (`position_out{o}`, unless on a pin) and
    /// step (`step_out{o}`); the Route index (`route`) at the first routed output.
    pub(crate) fn coeffs(&self) -> Vec<Coeff> {
        let (_, m, k) = self.sizes();
        let routed = self.routed();
        let mut v = Vec::new();
        for o in 0..k {
            let x = self.out(o);
            match x.mode {
                Mode::Mix => v.extend((0..m).map(|i| Coeff::Gain(o, i))),
                Mode::Select if m >= 2 => {
                    if !x.pin {
                        v.push(Coeff::Select(o));
                    }
                    if x.clickless {
                        v.extend([Coeff::Step(o), Coeff::StepComplement(o)]);
                    }
                }
                Mode::Select => {}
                Mode::Crossfade => {
                    if !x.pin {
                        v.push(Coeff::Position(o));
                    }
                    v.push(Coeff::CrossfadeStep(o));
                }
                Mode::Route => {
                    if routed.len() >= 2 && !self.route.pin && routed[0] == o {
                        v.push(Coeff::Route);
                    }
                }
            }
        }
        v
    }

    /// A coefficient's declared name (the `spi_map` name without `Mixer{ord}_`).
    pub(crate) fn coeff_name(c: Coeff) -> String {
        match c {
            Coeff::Gain(o, i) => format!("gain_out{}_in{}", o + 1, i + 1),
            Coeff::Select(o) => format!("select_out{}", o + 1),
            Coeff::Step(o) | Coeff::CrossfadeStep(o) => format!("step_out{}", o + 1),
            Coeff::StepComplement(o) => format!("stepcomplement_out{}", o + 1),
            Coeff::Position(o) => format!("position_out{}", o + 1),
            Coeff::Route => "route".into(),
        }
    }

    fn coeff_value(&self, c: Coeff) -> f64 {
        match c {
            Coeff::Gain(o, i) => Mixer::linear(self.gain_db(o, i)),
            Coeff::Select(o) => index_word(self.selected(o)),
            Coeff::Step(o) => slew_words(self.out(o).slew)[0],
            Coeff::StepComplement(o) => slew_words(self.out(o).slew)[1],
            Coeff::Position(o) => self.target(o),
            Coeff::CrossfadeStep(o) => self.crossfade_step(o),
            Coeff::Route => index_word(self.route_select()),
        }
    }

    /// Output `o`'s crossfade ramp step, `XFadeAlg`'s `2^-step`.
    fn crossfade_step(&self, o: usize) -> f64 {
        2f64.powi(-(self.out(o).slew.clamp(CROSSFADE_SLEW.0, CROSSFADE_SLEW.1) as i32))
    }

    /// Declaration index of coefficient `c`.
    fn coeff_index(&self, c: Coeff) -> usize {
        self.coeffs().iter().position(|&x| x == c).unwrap_or(0)
    }

    fn check(&self) -> Result<(), String> {
        let (n, m, k) = (self.channels, self.inputs, self.outputs);
        if !(1..=MAX_CHANNELS).contains(&n) {
            return Err(format!("{CLASS}: {n} channels (1..={MAX_CHANNELS})"));
        }
        if !(1..=MAX_INPUTS).contains(&m) {
            return Err(format!("{CLASS}: {m} inputs (1..={MAX_INPUTS})"));
        }
        if !(1..=MAX_OUTPUTS).contains(&k) {
            return Err(format!("{CLASS}: {k} outputs (1..={MAX_OUTPUTS})"));
        }
        Ok(())
    }

    /// The settings shown, in order (see [`NativeGen::settings`]).
    fn setting_ids(&self) -> Vec<Set> {
        let (_, m, k) = self.sizes();
        let mut v = vec![Set::Channels, Set::Inputs, Set::Outputs];
        for o in 0..k {
            v.push(Set::Mode(o));
            let x = self.out(o);
            match x.mode {
                Mode::Select if m >= 2 => {
                    v.push(Set::Pin(o));
                    if !x.pin {
                        v.push(Set::Selected(o));
                    }
                }
                Mode::Crossfade => v.extend([Set::A(o), Set::B(o), Set::Pin(o)]),
                _ => {}
            }
        }
        let routed = self.routed().len();
        if routed >= 1 {
            v.push(Set::RouteInput);
        }
        if routed >= 2 {
            v.push(Set::RoutePin);
            if !self.route.pin {
                v.push(Set::RouteTo);
            }
        }
        v
    }

    /// The controls shown, in order (see [`NativeGen::controls`]).
    fn control_ids(&self) -> Vec<Ctl> {
        let (_, m, k) = self.sizes();
        let mut v = Vec::new();
        for o in 0..k {
            let x = self.out(o);
            match x.mode {
                Mode::Mix => v.extend((0..m).map(|i| Ctl::Gain(o, i))),
                Mode::Select if x.clickless && m >= 2 => v.push(Ctl::SelectSlew(o)),
                Mode::Crossfade => {
                    if !x.pin {
                        v.push(Ctl::Position(o));
                    }
                    v.push(Ctl::CrossfadeSlew(o));
                }
                _ => {}
            }
        }
        v
    }

    /// "Output 2 " (or nothing with one output), the start of a per-output label.
    fn out_label(&self, o: usize) -> String {
        if self.outputs == 1 {
            String::new()
        } else {
            format!("Output {} ", o + 1)
        }
    }
}

/// A [`Mixer`] setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Set {
    Channels,
    Inputs,
    Outputs,
    Mode(usize),
    Pin(usize),
    Selected(usize),
    A(usize),
    B(usize),
    RouteInput,
    RoutePin,
    RouteTo,
}

/// A [`Mixer`] control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ctl {
    Gain(usize, usize),
    SelectSlew(usize),
    Position(usize),
    CrossfadeSlew(usize),
}

/// The Mode setting's options: (label, mode, clickless).
pub const MODE_CHOICES: [(&str, Mode, bool); 6] = [
    ("Mix", Mode::Mix, false),
    ("Mix (clickless)", Mode::Mix, true),
    ("Select", Mode::Select, false),
    ("Select (clickless)", Mode::Select, true),
    ("Crossfade", Mode::Crossfade, false),
    ("Route", Mode::Route, false),
];

/// The [`MODE_CHOICES`] index of `x`.
pub fn mode_choice(x: &Output) -> usize {
    let clickless = x.clickless && matches!(x.mode, Mode::Mix | Mode::Select);
    MODE_CHOICES.iter().position(|&(_, m, c)| m == x.mode && c == clickless).unwrap_or(0)
}

impl NativeGen for Mixer {
    fn class(&self) -> &'static str {
        CLASS
    }

    fn pins(&self) -> (Vec<String>, Vec<String>) {
        let (n, m, k) = self.sizes();
        let mut ins: Vec<String> = self
            .control_pins()
            .iter()
            .map(|c| match *c {
                Control::Select(o) => capitalised(&format!("{}select", self.out_label(o as usize))),
                Control::Position(o) => capitalised(&format!("{}position", self.out_label(o as usize))),
                Control::Route => "Route".to_string(),
            })
            .collect();
        for d in 0..m {
            ins.extend((0..n).map(|c| format!("Input {}{}", d + 1, channel_suffix(n, c))));
        }
        let mut outs = Vec::new();
        for o in 0..k {
            let base = if k == 1 { "Output".to_string() } else { format!("Output {}", o + 1) };
            outs.extend((0..n).map(|c| format!("{base}{}", channel_suffix(n, c))));
        }
        (ins, outs)
    }

    fn body(&self) -> Result<Body, String> {
        self.check()?;
        code::body(self)
    }

    fn coeff_values(&self) -> Vec<f64> {
        self.coeffs().into_iter().map(|c| self.coeff_value(c)).collect()
    }

    fn structure_key(&self) -> String {
        let (_, m, k) = self.sizes();
        let mut s = format!("{CLASS} channels={} inputs={m} outputs={k} [", self.channels);
        for o in 0..k {
            let x = self.out(o);
            let pin = if self.has_control_pin(o) { "+pin" } else { "" };
            match x.mode {
                Mode::Mix => s.push_str(if x.clickless { " mix~" } else { " mix" }),
                Mode::Select if m < 2 => s.push_str(" select"),
                Mode::Select => s.push_str(&format!(" select{}{pin}", if x.clickless { "~" } else { "" })),
                Mode::Crossfade => {
                    let (a, b) = self.crossfade_inputs(o);
                    s.push_str(&format!(" xfade({a},{b}){pin}"));
                }
                Mode::Route => s.push_str(" route"),
            }
        }
        s.push_str(" ]");
        if !self.routed().is_empty() {
            s.push_str(&format!(" route_input={} route_pin={}", self.route_input(), self.route.pin));
        }
        s
    }

    fn controls(&self) -> Vec<NativeControl> {
        self.control_ids()
            .into_iter()
            .map(|c| match c {
                Ctl::Gain(o, i) => NativeControl {
                    label: if self.outputs == 1 {
                        format!("Input {}", i + 1)
                    } else {
                        format!("Input {} → Output {}", i + 1, o + 1)
                    },
                    unit: Some("dB"),
                    // SigmaStudio's mixer knob range; −∞ (or below `hard_min`) is off.
                    min: -30.0,
                    max: 6.0,
                    hard_min: -138.0,
                    hard_max: 24.08,
                    default: 0.0,
                    coeffs: vec![self.coeff_index(Coeff::Gain(o, i))],
                },
                Ctl::SelectSlew(o) => {
                    let at = self.coeff_index(Coeff::Step(o));
                    let (lo, hi) = (SELECT_SLEW.0 as f64, SELECT_SLEW.1 as f64);
                    NativeControl {
                        label: capitalised(&format!("{}slew rate", self.out_label(o))),
                        unit: None,
                        min: lo,
                        max: hi,
                        hard_min: lo,
                        hard_max: hi,
                        default: 12.0,
                        coeffs: vec![at, at + 1],
                    }
                }
                Ctl::Position(o) => NativeControl {
                    label: capitalised(&format!("{}position", self.out_label(o))),
                    unit: None,
                    min: 0.0,
                    max: 1.0,
                    hard_min: 0.0,
                    hard_max: 1.0,
                    default: 0.0,
                    coeffs: vec![self.coeff_index(Coeff::Position(o))],
                },
                Ctl::CrossfadeSlew(o) => {
                    let (lo, hi) = (CROSSFADE_SLEW.0 as f64, CROSSFADE_SLEW.1 as f64);
                    NativeControl {
                        label: capitalised(&format!("{}slew", self.out_label(o))),
                        unit: None,
                        min: lo,
                        max: hi,
                        hard_min: lo,
                        hard_max: hi,
                        default: 12.0,
                        coeffs: vec![self.coeff_index(Coeff::CrossfadeStep(o))],
                    }
                }
            })
            .collect()
    }

    /// A crosspoint's gain in dB (−∞ when off), a slew rate, a position.
    fn control_value(&self, k: usize) -> Option<f64> {
        Some(match *self.control_ids().get(k)? {
            Ctl::Gain(o, i) => self.gain_db(o, i).unwrap_or(f64::NEG_INFINITY),
            Ctl::SelectSlew(o) | Ctl::CrossfadeSlew(o) => self.out(o).slew as f64,
            Ctl::Position(o) => self.out(o).position,
        })
    }

    /// −∞ (or anything below −138 dB) switches a crosspoint off.
    fn set_control(&mut self, k: usize, value: f64) -> bool {
        let Some(&c) = self.control_ids().get(k) else { return false };
        let slew = |(lo, hi): (u8, u8)| value.round().clamp(lo as f64, hi as f64) as u8;
        match c {
            Ctl::Gain(o, i) => self.set_gain_db(o, i, (value >= -138.0).then_some(value)),
            Ctl::SelectSlew(o) => self.out_mut(o).slew = slew(SELECT_SLEW),
            Ctl::CrossfadeSlew(o) => self.out_mut(o).slew = slew(CROSSFADE_SLEW),
            Ctl::Position(o) => self.out_mut(o).position = value,
        }
        true
    }

    /// Channels, Inputs, Outputs; per output its Mode and, for Select, the pin flag and the
    /// selected input (tunable), for Crossfade A, B and the pin flag; the Route input, pin flag and
    /// destination (tunable). All structural but Selected and Routed to.
    fn settings(&self) -> Vec<NativeSetting> {
        let (_, m, _) = self.sizes();
        let inputs = || (1..=m).map(|i| format!("Input {i}")).collect::<Vec<_>>();
        self.setting_ids()
            .into_iter()
            .map(|s| match s {
                Set::Channels => NativeSetting::structural(
                    "Channels",
                    SettingKind::Count { min: 1, max: MAX_CHANNELS as u32 },
                    "Channels per input and output: 2 makes every input and output a stereo pair \
                     sharing one crosspoint.",
                ),
                Set::Inputs => NativeSetting::structural(
                    "Inputs",
                    SettingKind::Count { min: 1, max: MAX_INPUTS as u32 },
                    "Inputs (each as wide as Channels).",
                ),
                Set::Outputs => NativeSetting::structural(
                    "Outputs",
                    SettingKind::Count { min: 1, max: MAX_OUTPUTS as u32 },
                    "Outputs (each as wide as Channels), each with its own mode.",
                ),
                Set::Mode(o) => NativeSetting::structural(
                    capitalised(&format!("{}mode", self.out_label(o))),
                    SettingKind::Choice(MODE_CHOICES.iter().map(|c| c.0.to_string()).collect()),
                    "Mix: a gain per input. Select: one input. Crossfade: between two inputs. Route: \
                     the outputs in Route mode share one input and carry it to one of them (a demux).",
                ),
                Set::Pin(o) => NativeSetting::structural(
                    capitalised(&format!("{}control pin", self.out_label(o))),
                    SettingKind::Flag,
                    "Read the index (0 = the first input) or position (0 = A, 1 = B) from a control \
                     input pin instead of the panel.",
                ),
                Set::Selected(o) => NativeSetting::tunable(
                    capitalised(&format!("{}selected", self.out_label(o))),
                    SettingKind::Choice(inputs()),
                    "Which input is routed (a parameter write, live-tunable).",
                    vec![self.coeff_index(Coeff::Select(o))],
                ),
                Set::A(o) => NativeSetting::structural(
                    capitalised(&format!("{}A", self.out_label(o))),
                    SettingKind::Choice(inputs()),
                    "The input at position 0.",
                ),
                Set::B(o) => NativeSetting::structural(
                    capitalised(&format!("{}B", self.out_label(o))),
                    SettingKind::Choice(inputs()),
                    "The input at position 1.",
                ),
                Set::RouteInput => NativeSetting::structural(
                    "Route input",
                    SettingKind::Choice(inputs()),
                    "The input the Route outputs carry.",
                ),
                Set::RoutePin => NativeSetting::structural(
                    "Route pin",
                    SettingKind::Flag,
                    "Read the destination (0 = the first Route output) from a control input pin \
                     instead of the panel.",
                ),
                Set::RouteTo => NativeSetting::tunable(
                    "Routed to",
                    SettingKind::Choice(self.routed().iter().map(|o| format!("Output {}", o + 1)).collect()),
                    "Which Route output carries the input; the others are silent (a parameter write, \
                     live-tunable).",
                    vec![self.coeff_index(Coeff::Route)],
                ),
            })
            .collect()
    }

    fn setting_value(&self, k: usize) -> Option<u32> {
        Some(match *self.setting_ids().get(k)? {
            Set::Channels => self.channels as u32,
            Set::Inputs => self.inputs as u32,
            Set::Outputs => self.outputs as u32,
            Set::Mode(o) => mode_choice(&self.out(o)) as u32,
            Set::Pin(o) => self.out(o).pin as u32,
            Set::Selected(o) => self.selected(o) as u32,
            Set::A(o) => self.crossfade_inputs(o).0 as u32,
            Set::B(o) => self.crossfade_inputs(o).1 as u32,
            Set::RouteInput => self.route_input() as u32,
            Set::RoutePin => self.route.pin as u32,
            Set::RouteTo => self.route_select() as u32,
        })
    }

    fn set_setting(&mut self, k: usize, value: u32) -> bool {
        let Some(&s) = self.setting_ids().get(k) else { return false };
        let top = |n: usize| value.min(n.saturating_sub(1) as u32) as u16;
        let m = self.inputs as usize;
        match s {
            Set::Channels => self.channels = value.clamp(1, MAX_CHANNELS as u32) as u16,
            Set::Inputs => self.inputs = value.clamp(1, MAX_INPUTS as u32) as u16,
            Set::Outputs => self.outputs = value.clamp(1, MAX_OUTPUTS as u32) as u16,
            Set::Mode(o) => {
                let (_, mode, clickless) = MODE_CHOICES[(value as usize).min(MODE_CHOICES.len() - 1)];
                let x = self.out_mut(o);
                (x.mode, x.clickless) = (mode, clickless);
            }
            Set::Pin(o) => self.out_mut(o).pin = value != 0,
            Set::Selected(o) => self.out_mut(o).select = top(m),
            Set::A(o) => self.out_mut(o).a = top(m),
            Set::B(o) => self.out_mut(o).b = top(m),
            Set::RouteInput => self.route.input = top(m),
            Set::RoutePin => self.route.pin = value != 0,
            Set::RouteTo => self.route.select = top(self.routed().len()),
        }
        self.sanitize();
        true
    }

    /// Sizes clamped, removed inputs' and outputs' settings dropped, selections and inputs kept in
    /// range; −∞ is off, other non-finite gains and positions are reset.
    fn sanitize(&mut self) {
        self.channels = self.channels.clamp(1, MAX_CHANNELS);
        self.inputs = self.inputs.clamp(1, MAX_INPUTS);
        self.outputs = self.outputs.clamp(1, MAX_OUTPUTS);
        let (_, m, k) = self.sizes();
        self.gains_db.truncate(k);
        self.gains_db.iter_mut().for_each(|r| r.truncate(m));
        self.outs.truncate(k);
        let top = self.inputs - 1;
        // Only the inputs an output's mode reads are clamped (a Route output keeps the default B).
        for x in &mut self.outs {
            match x.mode {
                Mode::Select => x.select = x.select.min(top),
                Mode::Crossfade => (x.a, x.b) = (x.a.min(top), x.b.min(top)),
                _ => {}
            }
            if !x.position.is_finite() {
                x.position = Output::default().position;
            }
            x.slew = x.slew.clamp(CROSSFADE_SLEW.0, CROSSFADE_SLEW.1);
        }
        for g in self.gains_db.iter_mut().flatten() {
            *g = match *g {
                Some(d) if d == f64::NEG_INFINITY => None,
                Some(d) if !d.is_finite() => Some(0.0),
                g => g,
            };
        }
        self.route.input = self.route.input.min(top);
        self.route.select = self.route_select();
    }

    fn reference(&self) -> Reference {
        if self.check().is_err() {
            return Reference::default();
        }
        code::reference(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gains_default_to_unity_and_off_is_zero() {
        let mut m = Mixer::mix(1, 3, 2);
        assert_eq!(m.coeff_values(), vec![1.0; 6]);
        assert!(m.set_control(4, f64::NEG_INFINITY));
        assert_eq!(m.gain_db(1, 1), None);
        assert_eq!(m.control_value(4), Some(f64::NEG_INFINITY));
        assert!(m.set_control(0, -6.0) && m.control_value(0) == Some(-6.0));
        assert_eq!(m.coeff_values()[4], 0.0);
        assert!(!m.set_control(6, 0.0));
    }

    #[test]
    fn sizes_are_checked() {
        assert!(Mixer { inputs: 0, ..Mixer::default() }.body().is_err());
        assert!(Mixer { inputs: MAX_INPUTS + 1, ..Mixer::default() }.body().is_err());
        assert!(Mixer { outputs: MAX_OUTPUTS + 1, ..Mixer::default() }.body().is_err());
        assert!(Mixer { channels: 0, ..Mixer::default() }.body().is_err());
        assert!(Mixer::mix(1, MAX_INPUTS, MAX_OUTPUTS).body().is_ok());
    }

    #[test]
    fn index_words_are_lsb_counts() {
        assert_eq!(crate::Q5_23::from_f64(index_word(3)).0, 3);
        assert_eq!(slew_words(12), [2f64.powi(-12), 2f64.powi(-11)]);
    }

    /// Coefficients follow the outputs: names, values and the controls / settings writing them.
    #[test]
    fn coefficients_follow_the_output_modes() {
        let mut m = Mixer::mix(2, 3, 4);
        *m.out_mut(1) =
            Output { mode: Mode::Select, clickless: true, select: 2, slew: 8, ..Output::default() };
        *m.out_mut(2) = Output { mode: Mode::Crossfade, a: 2, b: 0, position: 0.25, ..Output::default() };
        *m.out_mut(3) = Output { mode: Mode::Select, pin: true, ..Output::default() };
        let names: Vec<String> = m.coeffs().into_iter().map(Mixer::coeff_name).collect();
        assert_eq!(
            names,
            [
                "gain_out1_in1",
                "gain_out1_in2",
                "gain_out1_in3",
                "select_out2",
                "step_out2",
                "stepcomplement_out2",
                "position_out3",
                "step_out3",
            ]
        );
        let v = m.coeff_values();
        assert_eq!(&v[3..], &[index_word(2), 2f64.powi(-8), 2f64.powi(-15), 0.25, 2f64.powi(-12)]);
        let c = m.controls();
        let labels: Vec<&str> = c.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels[3..], ["Output 2 slew rate", "Output 3 position", "Output 3 slew"]);
        assert_eq!((c[3].coeffs.as_slice(), c[4].coeffs.as_slice()), (&[4, 5][..], &[6][..]));
        assert_eq!(m.control_pins(), [Control::Select(3)]);
        let (ins, outs) = m.pins();
        assert_eq!(ins[..3], ["Output 4 select", "Input 1 L", "Input 1 R"]);
        assert_eq!((ins.len(), outs.len()), (7, 8));
        assert_eq!(outs[3], "Output 2 R");
        let s = m.settings();
        let selected = s.iter().position(|s| s.label == "Output 2 selected").unwrap();
        assert_eq!((m.setting_value(selected), s[selected].coeffs.as_slice()), (Some(2), &[3][..]));
        assert!(m.set_setting(selected, 9) && m.selected(1) == 2, "clamped to the inputs");
    }

    #[test]
    fn route_outputs_share_one_index() {
        let mut m = Mixer::demux(1, 3);
        assert_eq!(m.coeffs(), [Coeff::Route]);
        let to = m.settings().iter().position(|s| s.label == "Routed to").unwrap();
        assert!(m.set_setting(to, 2) && m.coeff_values() == [index_word(2)]);
        // One output leaves the group: the selection stays in range.
        let mode = m.settings().iter().position(|s| s.label == "Output 3 mode").unwrap();
        assert!(m.set_setting(mode, 0));
        assert_eq!((m.routed(), m.route_select()), (vec![0, 1], 1));
        m.route.pin = true;
        assert_eq!((m.control_pins(), m.coeffs()), (vec![Control::Route], vec![Coeff::Gain(2, 0)]));
    }

    /// The previous mixer's fields load: `clickless` without `outs` makes every output a clickless
    /// mix.
    #[test]
    fn previous_mixer_fields_load() {
        let m: Mixer =
            serde_json::from_str(r#"{"inputs": 3, "outputs": 2, "clickless": true, "gains_db": [[-6.0]]}"#)
                .unwrap();
        assert_eq!((m.channels, m.inputs, m.outputs), (1, 3, 2));
        assert!((0..2).all(|o| m.out(o).clickless && m.mode(o) == Mode::Mix));
        assert_eq!(m.gain_db(0, 0), Some(-6.0));
        let back: Mixer = serde_json::from_str(&serde_json::to_string(&m).unwrap()).unwrap();
        assert_eq!(back, m);
        let plain: Mixer = serde_json::from_str(r#"{"clickless": false}"#).unwrap();
        assert_eq!(plain, Mixer::default());
    }
}
