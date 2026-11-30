//! `Native.Gain`: one gain block for N channels covering SigmaStudio's plain gain, clickless volume,
//! mute and polarity cells.
//!
//! Options, and what they cost:
//!
//! - **Linked** (structural): one gain word for every channel, or one per channel.
//! - **Clickless** (structural): the gain ramps to its target (SigmaStudio's `SWGain1940DBAlg`,
//!   "Gain (RC Slew)", slew index `slew_step`), or changes at once.
//! - **Muted** and **Invert** (tunable): folded into the gain words, so they cost nothing. Muted,
//!   every gain word (the ramp target when clickless) is 0; inverted, a channel's word is negated.
//!   A linked block has one word, so one Invert for all channels; per-channel polarity needs the
//!   per-channel words of an unlinked block.
//!
//! The generator emits the cheapest code for the structural options, each of them SigmaStudio's
//! own code with folded words:
//!
//! - plain: `Gain1940AlgNS`'s code per channel (`accum0 = 0 + coeff[g]*data[in]; data[out] =
//!   accum0;`, 2 instructions per channel, the same two `EQ1940Invert` and the grown
//!   `MuteNoSlewAlg` use), one shared or one per-channel word. SigmaStudio's `Gain1940AlgNS` ends
//!   with a NOP its `PipeLineViolations` rules don't need (the hazard tests check every option);
//! - clickless, linked: the grown `SWGain1940DBAlg` body verbatim (one ramp, then one MAC per
//!   channel);
//! - clickless, unlinked: one ramp per channel, as N single `SWGain1940DBAlg` cells, sharing one
//!   `step` word (N + 1 words where the N cells take 2N).
//!
//! The reference ([`NativeGen::reference`], also what Compatible mode compiles) is SigmaStudio's
//! cells with the same folded words: one `Gain1940AlgNS` per channel, or the `SWGain1940DBAlg`
//! cells. SigmaStudio's sliders can't reach a 0 or negative word, but the words hold them.
//!
//! Exactness of the folds against SigmaStudio's own chain of cells (stores floor to 5.23, see
//! `sim`): mute is exact against Gain → Mute (`floor(g·x)·1`, `0`); invert is exact against
//! Polarity → Gain (`floor(g·(−x)) = floor(−g·x)`, except for a full-scale negative input, which
//! the invert cell saturates), and at most one LSB below Gain → Polarity (`floor(−p)` is
//! `−floor(p) − 1` when `p` isn't a whole LSB). At 0 dB the products are whole LSBs, so the folded
//! invert equals the Polarity cell either way. Clickless, the same bounds hold once the ramp has
//! settled; while it ramps towards a negated target, the low word's floors make it track the
//! negated ramp to within 2 LSBs of output (Polarity → Volume) or 3 (Volume → Polarity). A clickless
//! mute is one ramp to 0 (SigmaStudio's Volume with its target at 0), not a ramp of a ramp
//! (Volume → clickless Mute). The tests check each of these.

use super::{channels, Body, NativeControl, NativeGen, NativeSetting, Reference, SettingKind};
use crate::schematic::{Ic, PinRef};
use serde::{Deserialize, Serialize};

/// Class name.
pub const CLASS: &str = "Native.Gain";

/// Most channels one block takes.
pub const MAX_CHANNELS: u16 = 8;

/// SigmaStudio's plain gain for one channel; its gain control and encoding are reused verbatim.
const PLAIN_CLASS: &str = "Gain1940AlgNS";
/// SigmaStudio's clickless gain; its control formulas (`db_to_lin` target, `2^-step` slew) are
/// reused.
const CLICKLESS_CLASS: &str = "SWGain1940DBAlg";

/// SigmaStudio cells this block fully covers: the plain and clickless gains, both mutes and the
/// invert cell. The external-control gain (`ExtSWGainDB`) takes its gain from a pin, which this
/// block doesn't do.
pub(crate) const REPLACES: &[&str] =
    &[PLAIN_CLASS, CLICKLESS_CLASS, "MuteSWSlewAlg", "MuteNoSlewAlg", "EQ1940Invert"];

/// The slew index whose step is SigmaStudio's clickless mute ramp at the default sample rate
/// (`MuteSWSlewAlg`: `2^-(floor(log2 fs) - 5)` = `2^-10` at 48 kHz).
pub const MUTE_SLEW_STEP: f64 = 10.0;

/// Settings index of the first Invert flag.
const INVERT: usize = 4;

/// Settings of a [`CLASS`] block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Gain {
    /// Channels (1..=[`MAX_CHANNELS`]). Structural.
    pub channels: u16,
    /// Gain in dB of every channel when linked; the fallback for channels without their own entry
    /// in `channel_gains_db` when not. Tunable.
    pub gain_db: f64,
    /// One gain word for all channels (`true`) or one per channel. Structural.
    pub linked: bool,
    /// Per-channel gains in dB when not linked (channel 1 first). Tunable.
    pub channel_gains_db: Vec<f64>,
    /// Ramp to every new gain (SigmaStudio's RC slew) instead of switching at once. Structural.
    pub clickless: bool,
    /// SigmaStudio's slew index (1..=23) when clickless: each sample the gain moves by `2^-step` of
    /// the remaining distance (time constant ≈ `2^step` samples). Tunable.
    pub slew_step: f64,
    /// Silence every channel (ramping down when clickless). Tunable.
    pub muted: bool,
    /// Invert the polarity of every channel when linked; the fallback for channels without their
    /// own entry in `channel_invert` when not. Tunable.
    pub invert: bool,
    /// Per-channel polarity inversion when not linked (channel 1 first). Tunable.
    pub channel_invert: Vec<bool>,
}

impl Default for Gain {
    fn default() -> Gain {
        Gain {
            channels: 1,
            gain_db: 0.0,
            linked: true,
            channel_gains_db: Vec::new(),
            clickless: false,
            slew_step: 12.0,
            muted: false,
            invert: false,
            channel_invert: Vec::new(),
        }
    }
}

impl Gain {
    /// A clickless gain on `channels` channels (the "Volume (clickless)" preset).
    pub fn volume(channels: u16) -> Gain {
        Gain { channels, clickless: true, ..Gain::default() }
    }

    /// The gain in dB of channel `ch` (0-based), mute and polarity aside.
    pub fn channel_gain_db(&self, ch: usize) -> f64 {
        if self.linked {
            self.gain_db
        } else {
            self.channel_gains_db.get(ch).copied().unwrap_or(self.gain_db)
        }
    }

    /// Whether channel `ch` (0-based) is inverted.
    pub fn is_inverted(&self, ch: usize) -> bool {
        if self.linked {
            self.invert
        } else {
            self.channel_invert.get(ch).copied().unwrap_or(self.invert)
        }
    }

    /// Gain words (ramp targets when clickless): 1 when linked, else one per channel.
    fn words(&self) -> usize {
        if self.linked {
            1
        } else {
            self.channels as usize
        }
    }

    /// Word `k`'s name suffix: none when linked, `_ch{n}` (1-based) per channel.
    fn suffix(&self, k: usize) -> String {
        if self.linked {
            String::new()
        } else {
            format!("_ch{}", k + 1)
        }
    }

    /// Word `k`'s unsigned value, by the reference cell's own control formula.
    fn magnitude(&self, k: usize) -> f64 {
        let db = self.channel_gain_db(k);
        if self.clickless {
            channels::sigma_values(CLICKLESS_CLASS, &[db, self.slew_step], 2)[0]
        } else {
            linear(db)
        }
    }

    /// Gain word `k` with mute and polarity folded in: 0 when muted, negated when inverted.
    fn word(&self, k: usize) -> f64 {
        if self.muted {
            0.0
        } else if self.is_inverted(k) {
            -self.magnitude(k)
        } else {
            self.magnitude(k)
        }
    }

    /// The clickless ramp's `step` word (`SWGain1940DBAlg`'s `2^-slew_step`).
    fn step(&self) -> f64 {
        channels::sigma_values(CLICKLESS_CLASS, &[0.0, self.slew_step], 2)[1]
    }
}

/// The 5.23 value of a `db` gain, as SigmaStudio's `Gain1940AlgNS` slider writes it (`db_to_lin`,
/// clamped just under +24.08 dB): the formula is the reference cell's own.
pub(crate) fn linear(db: f64) -> f64 {
    channels::sigma_values(PLAIN_CLASS, &[db], 1)[0]
}

/// One ramp, `SWGain1940DBAlg`'s code verbatim: a double-precision one-pole step of
/// `currentvalue` towards gain word `gain{s}` (low word kept in `currentvalue_lo`), left in `yreg`
/// for the channel MACs that follow. Returns (declarations, process lines).
fn ramp(s: &str) -> (Vec<String>, Vec<String>) {
    let decls = vec![
        "#set_shiftreg_len 2".to_string(),
        format!("#define_data currentvalue_zm1{s} auto"),
        format!("#define_data currentvalue{s} auto"),
        "#end_set_shiftreg".to_string(),
        format!("#define_data currentvalue_zm1_lo{s} auto"),
        format!("#define_data currentvalue_lo{s} auto"),
        format!("#define_data dif{s} auto"),
    ];
    let code = vec![
        format!("accum0 = 0 + coeff[gain{s}]*data[ONE];"),
        format!("accum0 = accum0 - coeff[2_POW_P0]*data[currentvalue_zm1{s}];"),
        format!("data[dif{s}] = accum0;"),
        format!("accum0 = 0 + coeff[2_POW_P0]*data[currentvalue_zm1_lo{s}];"),
        format!("accum0 = accum0_shiftright23 + coeff[2_POW_P0]*data[currentvalue_zm1{s}];"),
        format!("accum0 = accum0 + coeff[step]*data[dif{s}];"),
        format!("data[currentvalue{s}] = accum0;"),
        format!("yreg = data[currentvalue{s}];"),
        format!("data[currentvalue_lo{s}] = accum0_shiftleft23;"),
    ];
    (decls, code)
}

/// Channel `ch`'s gain stage: gain operand `g` (a coefficient name, or `yreg`) times the input.
fn apply(ch: usize, g: &str) -> [String; 2] {
    [format!("accum0 = 0 + coeff[{g}]*data[I{ch}_in];"), format!("data[O{ch}_out] = accum0;")]
}

impl NativeGen for Gain {
    fn class(&self) -> &'static str {
        CLASS
    }

    fn pins(&self) -> (Vec<String>, Vec<String>) {
        channels::pin_labels(self.channels)
    }

    fn body(&self) -> Result<Body, String> {
        let n = channels::check(CLASS, self.channels)?;
        let mut lines: Vec<String> = (0..self.words())
            .map(|k| format!("#define_spi_coeff gain{} @auto_coeff", self.suffix(k)))
            .collect();
        if self.clickless {
            lines.push("#define_spi_coeff step @auto_coeff".into());
        }
        let pins = |lines: &mut Vec<String>, ch: usize| {
            lines.push(format!("#define_data I{ch}_in auto"));
            lines.push(format!("#define_data O{ch}_out auto"));
        };
        let mut code = Vec::new();
        if !self.clickless {
            // Each channel's pins in-then-out, channel by channel, as N reference cells declare
            // them, so the data words are the reference's.
            (0..n).for_each(|ch| pins(&mut lines, ch));
            for ch in 0..n {
                let k = if self.linked { 0 } else { ch };
                code.extend(apply(ch, &format!("gain{}", self.suffix(k))));
            }
        } else if self.linked {
            // The grown cell: every pin, then one ramp, then one MAC per channel.
            (0..n).for_each(|ch| pins(&mut lines, ch));
            let (decls, ramp_code) = ramp("");
            lines.extend(decls);
            code.extend(ramp_code);
            (0..n).for_each(|ch| code.extend(apply(ch, "yreg")));
        } else {
            // N single cells: per channel its pins, its ramp, its MAC (the same data words in the
            // same order as the reference cells).
            for ch in 0..n {
                pins(&mut lines, ch);
                let (decls, ramp_code) = ramp(&self.suffix(ch));
                lines.extend(decls);
                code.extend(ramp_code);
                code.extend(apply(ch, "yreg"));
            }
        }
        lines.extend(code);
        Ok(Body { lines, layout: channels::layout(n) })
    }

    /// The gain words (`gain` or `gain_ch1..N`), then `step` when clickless.
    fn coeff_values(&self) -> Vec<f64> {
        let mut v: Vec<f64> = (0..self.words()).map(|k| self.word(k)).collect();
        if self.clickless {
            v.push(self.step());
        }
        v
    }

    fn structure_key(&self) -> String {
        format!("{CLASS} channels={} linked={} clickless={}", self.channels, self.linked, self.clickless)
    }

    /// Gain (one, or one per channel), then Slew when clickless. Mute and Invert are tunable flag
    /// settings.
    fn controls(&self) -> Vec<NativeControl> {
        let class = if self.clickless { CLICKLESS_CLASS } else { PLAIN_CLASS };
        let w = self.words();
        let mut c: Vec<NativeControl> = (0..w)
            .map(|k| {
                let label =
                    if self.linked { "Gain".into() } else { channels::label("Gain", self.channels, k) };
                channels::control_like(class, 0, label, vec![k])
            })
            .collect();
        if self.clickless {
            c.push(channels::control_like(CLICKLESS_CLASS, 1, "Slew".into(), vec![w]));
        }
        c
    }

    fn control_value(&self, k: usize) -> Option<f64> {
        let w = self.words();
        match k {
            k if k < w => Some(self.channel_gain_db(k)),
            k if k == w && self.clickless => Some(self.slew_step),
            _ => None,
        }
    }

    fn set_control(&mut self, k: usize, value: f64) -> bool {
        let w = self.words();
        if k < w {
            if self.linked {
                self.gain_db = value;
            } else {
                if self.channel_gains_db.len() <= k {
                    let fill = self.gain_db;
                    self.channel_gains_db.resize(k + 1, fill);
                }
                self.channel_gains_db[k] = value;
            }
        } else if k == w && self.clickless {
            self.slew_step = value;
        } else {
            return false;
        }
        true
    }

    /// Channels, Linked, Clickless (structural), Muted (every gain word), then Invert: one when
    /// linked, else one per channel (that channel's word).
    fn settings(&self) -> Vec<NativeSetting> {
        let mut s = vec![
            NativeSetting::channels(MAX_CHANNELS),
            NativeSetting::structural(
                "Linked",
                SettingKind::Flag,
                "One gain (and one Invert) for every channel, one parameter word; or one per channel.",
            ),
            NativeSetting::structural(
                "Clickless",
                SettingKind::Flag,
                "Ramp to every new gain, mute and polarity (SigmaStudio's Gain with RC slew) instead of \
                 switching at once.",
            ),
            NativeSetting::tunable(
                "Muted",
                SettingKind::Flag,
                "Silence every channel (ramping down and back up when clickless).",
                (0..self.words()).collect(),
            ),
        ];
        if self.linked {
            s.push(NativeSetting::tunable(
                "Invert",
                SettingKind::Flag,
                "Invert the polarity of every channel (the gain word's sign). Untick Linked to invert \
                 channels separately.",
                vec![0],
            ));
        } else {
            s.extend((0..self.channels as usize).map(|ch| {
                NativeSetting::tunable(
                    channels::label("Invert", self.channels, ch),
                    SettingKind::Flag,
                    "Invert this channel's polarity (its gain word's sign).",
                    vec![ch],
                )
            }));
        }
        s
    }

    fn setting_value(&self, k: usize) -> Option<u32> {
        match k {
            0 => Some(self.channels as u32),
            1 => Some(self.linked as u32),
            2 => Some(self.clickless as u32),
            3 => Some(self.muted as u32),
            k if k >= INVERT && k - INVERT < self.words() => Some(self.is_inverted(k - INVERT) as u32),
            _ => None,
        }
    }

    fn set_setting(&mut self, k: usize, value: u32) -> bool {
        match k {
            0 => {
                self.channels = channels::clamp(value);
                self.channel_gains_db.truncate(self.channels as usize);
                self.channel_invert.truncate(self.channels as usize);
            }
            1 => {
                let linked = value != 0;
                if linked != self.linked {
                    // Each channel starts from what it had: unlinking spreads the shared gain and
                    // polarity, linking keeps channel 1's.
                    if linked {
                        (self.gain_db, self.invert) = (self.channel_gain_db(0), self.is_inverted(0));
                        self.channel_gains_db.clear();
                        self.channel_invert.clear();
                    } else {
                        self.channel_gains_db = vec![self.gain_db; self.channels as usize];
                        self.channel_invert = vec![self.invert; self.channels as usize];
                    }
                    self.linked = linked;
                }
            }
            2 => self.clickless = value != 0,
            3 => self.muted = value != 0,
            k if k >= INVERT && k - INVERT < self.words() => {
                let on = value != 0;
                if self.linked {
                    self.invert = on;
                } else {
                    let ch = k - INVERT;
                    if self.channel_invert.len() <= ch {
                        let fill = self.invert;
                        self.channel_invert.resize(ch + 1, fill);
                    }
                    self.channel_invert[ch] = on;
                }
            }
            _ => return false,
        }
        true
    }

    fn sanitize(&mut self) {
        self.channels = channels::clamp(self.channels as u32);
        self.channel_gains_db.truncate(self.channels as usize);
        self.channel_invert.truncate(self.channels as usize);
        let d = Gain::default();
        channels::finite(&mut self.gain_db, d.gain_db);
        channels::finite(&mut self.slew_step, d.slew_step);
        self.channel_gains_db.iter_mut().for_each(|g| channels::finite(g, d.gain_db));
    }

    /// SigmaStudio's cells with the folded words. Plain: one `Gain1940AlgNS` per channel (P1 in,
    /// P2 out). Clickless and linked: one grown `SWGain1940DBAlg` (pins `P2k+1` in, `P2k+2` out per
    /// channel); unlinked: one single-channel `SWGain1940DBAlg` per channel.
    fn reference(&self) -> Reference {
        let n = self.channels as usize;
        let mut ic = Ic::new();
        let mut r = Reference::default();
        if self.clickless && self.linked {
            let id = ic.add_repeated(CLICKLESS_CLASS, vec![self.word(0), self.step()], self.channels);
            for ch in 0..n as u16 {
                r.inputs.push(vec![PinRef { cell: id, pin: 2 * ch + 1 }]);
                r.outputs.push(PinRef { cell: id, pin: 2 * ch + 2 });
            }
        } else {
            for ch in 0..n {
                let k = if self.linked { 0 } else { ch };
                let id = if self.clickless {
                    ic.add(CLICKLESS_CLASS, vec![self.word(k), self.step()])
                } else {
                    ic.add(PLAIN_CLASS, vec![self.word(k)])
                };
                r.inputs.push(vec![PinRef { cell: id, pin: 1 }]);
                r.outputs.push(PinRef { cell: id, pin: 2 });
            }
        }
        r.ic = ic;
        r
    }
}

/// Classes of the native blocks merged into [`Gain`]. Older files with them are converted on load
/// ([`Legacy`]).
pub const LEGACY_CLASSES: &[&str] = &["Native.Volume", "Native.Mute", "Native.Polarity"];

/// Settings of a block merged into [`Gain`], as older files store them (`{"Volume": {...}}`,
/// `{"Mute": {...}}`, `{"Polarity": {...}}`). Each converts to the gain with the same output
/// ([`Legacy::into_gain`]).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub enum Legacy {
    /// `Native.Volume`: a clickless gain.
    Volume(LegacyVolume),
    /// `Native.Mute`: a linked 0 dB gain, clickless at SigmaStudio's mute ramp, or instant.
    Mute(LegacyMute),
    /// `Native.Polarity`: an unlinked 0 dB gain with per-channel inversion.
    Polarity(LegacyPolarity),
}

/// `Native.Volume`'s settings (see [`Gain`] for the fields).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
#[allow(missing_docs)]
pub struct LegacyVolume {
    pub channels: u16,
    pub gain_db: f64,
    pub linked: bool,
    pub channel_gains_db: Vec<f64>,
    pub slew_step: f64,
    pub muted: bool,
}

impl Default for LegacyVolume {
    fn default() -> LegacyVolume {
        LegacyVolume {
            channels: 1,
            gain_db: 0.0,
            linked: true,
            channel_gains_db: Vec::new(),
            slew_step: 12.0,
            muted: false,
        }
    }
}

/// `Native.Mute`'s settings.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
#[allow(missing_docs)]
pub struct LegacyMute {
    pub channels: u16,
    pub muted: bool,
    pub clickless: bool,
}

impl Default for LegacyMute {
    fn default() -> LegacyMute {
        LegacyMute { channels: 1, muted: false, clickless: true }
    }
}

/// `Native.Polarity`'s settings: per-channel inversion.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
#[allow(missing_docs)]
pub struct LegacyPolarity {
    pub channels: u16,
    pub inverted: Vec<bool>,
}

impl Default for LegacyPolarity {
    fn default() -> LegacyPolarity {
        LegacyPolarity { channels: 1, inverted: Vec::new() }
    }
}

impl Legacy {
    /// The defaults of legacy class `class` (one of [`LEGACY_CLASSES`]): what a file without
    /// settings for it loaded as.
    pub fn default_for(class: &str) -> Option<Legacy> {
        match class {
            "Native.Volume" => Some(Legacy::Volume(LegacyVolume::default())),
            "Native.Mute" => Some(Legacy::Mute(LegacyMute::default())),
            "Native.Polarity" => Some(Legacy::Polarity(LegacyPolarity::default())),
            _ => None,
        }
    }

    /// The legacy class these settings belong to.
    pub fn class(&self) -> &'static str {
        match self {
            Legacy::Volume(_) => LEGACY_CLASSES[0],
            Legacy::Mute(_) => LEGACY_CLASSES[1],
            Legacy::Polarity(_) => LEGACY_CLASSES[2],
        }
    }

    /// The equivalent [`Gain`]: the same output, sample for sample (the old blocks compiled to
    /// SigmaStudio code these options emit, with the same words; NOPs aside).
    pub fn into_gain(self) -> Gain {
        match self {
            Legacy::Volume(v) => Gain {
                channels: v.channels,
                gain_db: v.gain_db,
                linked: v.linked,
                channel_gains_db: v.channel_gains_db,
                clickless: true,
                slew_step: v.slew_step,
                muted: v.muted,
                ..Gain::default()
            },
            Legacy::Mute(m) => Gain {
                channels: m.channels,
                clickless: m.clickless,
                slew_step: MUTE_SLEW_STEP,
                muted: m.muted,
                ..Gain::default()
            },
            Legacy::Polarity(p) => {
                Gain { channels: p.channels, linked: false, channel_invert: p.inverted, ..Gain::default() }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_matches_the_reference_control() {
        assert_eq!(linear(0.0), 1.0);
        assert!((linear(-6.0) - 10f64.powf(-0.3)).abs() < 1e-15);
        assert!(linear(30.0) < 16.0, "clamped below 5.23 full scale");
    }

    #[test]
    fn plain_body_is_two_instructions_per_channel() {
        let g = Gain { channels: 2, ..Gain::default() };
        let b = g.body().unwrap();
        assert_eq!(b.layout, "I0 I1 O0 O1");
        assert_eq!(
            b.lines,
            [
                "#define_spi_coeff gain @auto_coeff",
                "#define_data I0_in auto",
                "#define_data O0_out auto",
                "#define_data I1_in auto",
                "#define_data O1_out auto",
                "accum0 = 0 + coeff[gain]*data[I0_in];",
                "data[O0_out] = accum0;",
                "accum0 = 0 + coeff[gain]*data[I1_in];",
                "data[O1_out] = accum0;",
            ]
        );
        assert!(Gain { channels: 0, ..Gain::default() }.body().is_err());
        assert!(Gain { channels: MAX_CHANNELS + 1, ..Gain::default() }.body().is_err());
    }

    #[test]
    fn clickless_linked_body_is_the_grown_cell() {
        let b = Gain::volume(2).body().unwrap();
        assert_eq!(b.layout, "I0 I1 O0 O1");
        let grown = crate::catalog::grown_body(CLICKLESS_CLASS, 2).unwrap();
        // Same lines once SigmaStudio's `@inst` placeholders and START_CELL are dropped, `target`
        // named `gain` and the coefficients declared first.
        let mut theirs: Vec<String> = grown
            .text
            .lines()
            .map(|l| l.trim().replace("_@inst", "").replace("target", "gain"))
            .filter(|l| !l.is_empty() && l != "START_CELL")
            .collect();
        let coeffs: Vec<String> =
            theirs.iter().filter(|l| l.starts_with("#define_spi_coeff")).cloned().collect();
        theirs.retain(|l| !l.starts_with("#define_spi_coeff"));
        let theirs: Vec<String> = coeffs.into_iter().chain(theirs).collect();
        assert_eq!(b.lines, theirs);
    }

    #[test]
    fn mute_and_invert_fold_into_the_words() {
        let mut g = Gain { linked: false, gain_db: -6.0, ..Gain::volume(3) };
        assert_eq!(g.coeff_values().len(), 4, "3 targets + one shared step");
        assert_eq!(g.coeff_values()[3], 2f64.powi(-12));
        let key = g.structure_key();
        assert!(g.set_setting(5, 1) && g.setting_value(5) == Some(1) && g.setting_value(4) == Some(0));
        assert_eq!(g.coeff_values()[1], -g.coeff_values()[0]);
        assert!(g.set_setting(3, 1) && g.muted);
        assert_eq!(&g.coeff_values()[..3], [0.0; 3]);
        assert!(g.set_control(3, 8.0) && g.set_control(1, -20.0) && !g.set_control(4, 0.0));
        assert_eq!(g.structure_key(), key);
        assert_eq!(g.control_value(3), Some(8.0));
        assert_eq!(g.settings()[3].coeffs, [0, 1, 2]);
        assert_eq!(g.settings()[6].label, "Invert 3");
        assert!(!g.set_setting(7, 1));
        assert!(g.set_setting(1, 1) && g.linked && g.gain_db == -6.0 && !g.invert, "keeps channel 1's");
        assert_eq!(g.settings().len(), 5, "one Invert when linked");
        assert!(g.set_setting(4, 1) && g.set_setting(1, 0));
        assert_eq!(g.channel_invert, [true; 3], "unlinking spreads the shared polarity");
        assert!(g.set_setting(0, 1) && g.channel_invert.len() == 1, "removed channels drop their flags");
    }

    #[test]
    fn controls_set_tunables_only() {
        let mut g = Gain { channels: 3, linked: false, gain_db: -1.0, ..Gain::default() };
        assert_eq!(g.controls().len(), 3);
        assert_eq!(g.control_value(2), Some(-1.0));
        assert!(g.set_control(1, -6.0));
        assert_eq!(g.channel_gains_db, [-1.0, -6.0]);
        assert_eq!(g.channel_gain_db(2), -1.0);
        assert!(!g.set_control(3, 0.0), "no slew when not clickless");
        let key = g.structure_key();
        g.set_control(0, -20.0);
        assert_eq!(g.structure_key(), key);
        let mut l = Gain { channels: 3, ..Gain::default() };
        assert_eq!(l.controls().len(), 1);
        assert!(l.set_control(0, -3.0) && !l.set_control(1, 0.0));
        assert_eq!(l.coeff_values(), vec![linear(-3.0)]);
        let mut bad = Gain {
            channels: 300,
            gain_db: f64::NAN,
            slew_step: f64::INFINITY,
            linked: false,
            channel_gains_db: vec![1.0; 20],
            channel_invert: vec![true; 20],
            ..Gain::default()
        };
        bad.sanitize();
        assert_eq!((bad.channels, bad.gain_db, bad.slew_step), (MAX_CHANNELS, 0.0, 12.0));
        assert_eq!((bad.channel_gains_db.len(), bad.channel_invert.len()), (8, 8));
    }

    #[test]
    fn legacy_blocks_convert_to_their_gain() {
        let mute = Legacy::Mute(LegacyMute { channels: 2, muted: true, clickless: true }).into_gain();
        assert_eq!(mute.coeff_values(), [0.0, 2f64.powi(-10)], "MuteSWSlewAlg's step");
        let instant = Legacy::Mute(LegacyMute { channels: 2, muted: false, clickless: false }).into_gain();
        assert_eq!(instant.coeff_values(), [1.0]);
        let pol = Legacy::Polarity(LegacyPolarity { channels: 3, inverted: vec![false, true] }).into_gain();
        assert_eq!(pol.coeff_values(), [1.0, -1.0, 1.0]);
        for class in LEGACY_CLASSES {
            assert_eq!(Legacy::default_for(class).unwrap().class(), *class);
        }
        assert!(Legacy::default_for(CLASS).is_none());
    }
}
