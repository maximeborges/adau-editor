//! `Native.Compressor`: an N-channel compressor / limiter / noise gate with a table gain curve, an
//! RMS or peak detector, and one detector for all channels (linked) or one per channel.
//!
//! The detector, hold / decay and curve-lookup code is SigmaStudio's, verbatim:
//!
//! - **RMS**: the "Lower Range" RMS compressors (`MonoNoPostGain`, `MonoAlg`,
//!   `TwoChannelSingleDetectAlgNoGainFix`, `TwoChannelSingleDetectAlgFix`): a double-precision
//!   one-pole mean square (`RMS` time constant), `db`, then hold and a linear decay in the log
//!   domain, a 34-word gain table `[g0, g0, g1..g32]` read with linear interpolation;
//! - **Peak**: the peak compressors (`MonoChannelSingleDetectNoPost2prec`,
//!   `TwoChannelSingleDetectNoPost2prec`, `TwoChannelSingleDetect2prec`): instant `x²` (the
//!   stereo cell keeps the larger of the two), `db`, hold, decay, a 33-word table `[g0..g32]`.
//!
//! Linking follows SigmaStudio's stereo cells: RMS detects the channels' mean
//! (`Σ x_k / N`, SigmaStudio's `channel_sum` with `2_POW_M1` at two channels), peak the largest
//! `x_k²` (the stereo cell's compare-and-skip, chained over N channels). Beyond two channels
//! SigmaStudio has no single cell; the reference is its external-detector cells fed by a mixer
//! (`SingleCtrlMixer1940` + `N_ChannelStereoDetectInNoGainB`) or an `AbsMaxAlg`
//! (+ `MonoChannelSeparateDetectNoPost2prec` per channel), which compute the same words.
//!
//! The curve table and the time-constant words are declared once and shared by every detector,
//! where N single SigmaStudio cells carry N copies. The post gain is SigmaStudio's: the output
//! multiplied twice by `√gain` (`post_gain_sqrt`), so +30 dB fits in 5.23.
//!
//! The curve is SigmaStudio's general compressor curve ([`crate::curves::GeneralCurve`]): either
//! breakpoints, or built from threshold / ratio / gate settings, then `SoftCurve` and packed in
//! the detector's table layout. Every curve, time-constant and post-gain setting is tunable.

use super::{channels, Body, NativeBlock, NativeControl, NativeGen, NativeSetting, Reference, SettingKind};
use crate::curves::{CurveFamily, GeneralCurve};
use crate::schematic::{Ic, PinRef};
use serde::{Deserialize, Serialize};

/// Class name.
pub const CLASS: &str = "Native.Compressor";

/// Most channels one block takes.
pub const MAX_CHANNELS: u16 = channels::MAX_CHANNELS;

/// SigmaStudio cell whose control formulas give the scalar words (`rms_tc`, `post_gain_sqrt`,
/// `hold_samples`, `decay_rate`); the peak cells use the same Hold / Decay formulas.
const FORMULA_CLASS: &str = "MonoAlg";

/// Bottom and top of the curve's input axis (dB), as SigmaStudio's "Lower Range" cells.
const CURVE_MIN_DB: f64 = -90.0;
const CURVE_TOP_DB: f64 = 6.0;

/// SigmaStudio cells this block fully covers: the RMS "Lower Range" compressors (mono, stereo,
/// with or without post gain) and the double-precision peak compressors.
pub(crate) const REPLACES: &[&str] = &[
    "MonoNoPostGain",
    "MonoAlg",
    "TwoChannelSingleDetectAlgNoGainFix",
    "TwoChannelSingleDetectAlgFix",
    "MonoChannelSingleDetectNoPost2prec",
    "TwoChannelSingleDetectNoPost2prec",
    "TwoChannelSingleDetect2prec",
];

/// The level detector. Structural: the two bodies differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Detector {
    /// Mean square through a one-pole filter (`rms_tc_dbps`).
    #[default]
    Rms,
    /// Instant peak (`x²`), no smoothing before hold / decay.
    Peak,
}

/// Settings of a [`CLASS`] block.
///
/// Structural: `channels`, `detector`, `linked`, `post_gain`. Everything else is tunable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Compressor {
    /// Channels (1..=[`MAX_CHANNELS`]). Structural.
    pub channels: u16,
    /// RMS or peak detection. Structural.
    pub detector: Detector,
    /// One detector for every channel (`true`, same gain everywhere) or one per channel.
    /// Structural; ignored with one channel.
    pub linked: bool,
    /// Post-gain stage after the compressor. Structural (four instructions per channel).
    pub post_gain: bool,
    /// Compression threshold (dB, -89..=5): unity gain below (down to the gate), `ratio` above.
    /// Tunable.
    pub threshold_db: f64,
    /// Compression ratio above the threshold (N:1, ≥ 1; 100 ≈ a limiter). Tunable.
    pub ratio: f64,
    /// Round the curve's corners over 75 % of their segments (SigmaStudio's Soft Knee), else 1 %.
    /// Tunable.
    pub soft_knee: bool,
    /// Gate / expander threshold (dB, -90 = off): below it the level falls `gate_ratio` times
    /// faster than the input. Tunable.
    pub gate_db: f64,
    /// Expansion ratio below `gate_db` (1:N, ≥ 1; 1 = none, ≥ 10 ≈ a gate). Tunable.
    pub gate_ratio: f64,
    /// Free-form curve breakpoints `(input dB, output dB)`, ascending in input, from -90 to +6 dB.
    /// With 3 or more, they replace the threshold / ratio / gate curve. Tunable.
    pub breakpoints: Vec<(f32, f32)>,
    /// RMS time constant (dB/s, SigmaStudio's "RMS TC"; RMS only). Tunable.
    pub rms_tc_dbps: f64,
    /// Hold time (ms) before the gain recovers. Tunable.
    pub hold_ms: f64,
    /// Recovery rate (dB/s, SigmaStudio's "Decay"). Tunable.
    pub decay_dbps: f64,
    /// Post gain (dB, -30..=30) when `post_gain`. Tunable.
    pub post_gain_db: f64,
}

impl Default for Compressor {
    /// The "Compressor" preset on one channel: RMS, 4:1 above -20 dB, soft knee, SigmaStudio's
    /// RMS TC (120 dB/s), hold (0) and decay (10 dB/s).
    fn default() -> Compressor {
        Compressor {
            channels: 1,
            detector: Detector::Rms,
            linked: true,
            post_gain: false,
            threshold_db: -20.0,
            ratio: 4.0,
            soft_knee: true,
            gate_db: CURVE_MIN_DB,
            gate_ratio: 1.0,
            breakpoints: Vec::new(),
            rms_tc_dbps: 120.0,
            hold_ms: 0.0,
            decay_dbps: 10.0,
            post_gain_db: 0.0,
        }
    }
}

/// The "Compressor" preset.
pub fn compressor_preset(channels: u16) -> NativeBlock {
    NativeBlock::Compressor(Compressor { channels, ..Compressor::default() })
}

/// The "Limiter" preset: peak detection, 100:1 above -1 dB, hard knee, 200 dB/s recovery.
pub fn limiter_preset(channels: u16) -> NativeBlock {
    NativeBlock::Compressor(Compressor {
        channels,
        detector: Detector::Peak,
        threshold_db: -1.0,
        ratio: 100.0,
        soft_knee: false,
        decay_dbps: 200.0,
        ..Compressor::default()
    })
}

/// The "Noise gate" preset: peak detection, 1:10 expansion below -60 dB (a signal 3 dB under it
/// comes out 30 dB down), unity above, 50 ms hold, 100 dB/s fade.
pub fn gate_preset(channels: u16) -> NativeBlock {
    NativeBlock::Compressor(Compressor {
        channels,
        detector: Detector::Peak,
        threshold_db: 0.0,
        ratio: 1.0,
        soft_knee: false,
        gate_db: -60.0,
        gate_ratio: 10.0,
        hold_ms: 50.0,
        decay_dbps: 100.0,
        ..Compressor::default()
    })
}

/// Coefficient indices, in declaration order.
struct Coeffs {
    /// Table words (34 RMS, 33 peak).
    table: usize,
    rms: Option<usize>,
    post: Option<usize>,
    hold: usize,
    decay: usize,
    /// The `1/N` mean weight (linked RMS beyond two channels, N not a power of two).
    link: Option<usize>,
}

impl Compressor {
    /// One detector for every channel.
    fn is_linked(&self) -> bool {
        self.linked && self.channels > 1
    }

    /// The table layout SigmaStudio's cells for this detector use, and how many words they read.
    fn family(&self) -> (CurveFamily, usize) {
        match self.detector {
            // `GeneralCompressorNoGain` / `GeneralCompressor` pack `[g0, g0, g1..g32, ext]`; the
            // RMS alg reserves 34.
            Detector::Rms => (CurveFamily::DupExt, 34),
            // `CompressorPeak(NoPost)` / `MonoCompressorPeakNoPost`: `[g0..g32, ext]`, 33 read.
            Detector::Peak => (CurveFamily::NoDup, 33),
        }
    }

    /// The mean weight's ROM constant (`2_POW_M{k}`) when linked RMS over 2^k channels.
    fn link_rom(&self) -> Option<String> {
        let n = self.channels;
        (n.is_power_of_two()).then(|| format!("2_POW_M{}", n.trailing_zeros()))
    }

    fn coeffs(&self) -> Coeffs {
        let (_, len) = self.family();
        let mut k = len;
        let mut next = || {
            k += 1;
            k - 1
        };
        let rms = (self.detector == Detector::Rms).then(&mut next);
        let post = self.post_gain.then(&mut next);
        let hold = next();
        let decay = next();
        let link =
            (self.detector == Detector::Rms && self.is_linked() && self.link_rom().is_none()).then(&mut next);
        Coeffs { table: 0, rms, post, hold, decay, link }
    }

    /// The table layout of this detector's curve (its input axis: -90 to +6 dB), for curve editors.
    pub fn curve_family(&self) -> CurveFamily {
        self.family().0
    }

    /// Whether the curve is the free-form `breakpoints` (3 or more) rather than threshold / ratio /
    /// gate.
    pub fn uses_breakpoints(&self) -> bool {
        self.breakpoints.len() >= 3
    }

    /// The curve as SigmaStudio's general-compressor control holds it.
    pub fn curve(&self) -> GeneralCurve {
        if self.uses_breakpoints() {
            return GeneralCurve { points: self.breakpoints.clone(), soft_knee: self.soft_knee };
        }
        let t = self.threshold_db.clamp(CURVE_MIN_DB + 1.0, CURVE_TOP_DB - 1.0);
        let ratio = self.ratio.max(1.0);
        let mut pts: Vec<(f64, f64)> = Vec::with_capacity(4);
        let g = self.gate_db.clamp(CURVE_MIN_DB, t);
        if self.gate_ratio > 1.0 && g > CURVE_MIN_DB {
            pts.push((CURVE_MIN_DB, g - (g - CURVE_MIN_DB) * self.gate_ratio));
            pts.push((g, g));
        } else {
            pts.push((CURVE_MIN_DB, CURVE_MIN_DB));
        }
        if t > pts[pts.len() - 1].0 {
            pts.push((t, t));
        }
        pts.push((CURVE_TOP_DB, t + (CURVE_TOP_DB - t) / ratio));
        GeneralCurve {
            points: pts.iter().map(|&(x, y)| (x as f32, y as f32)).collect(),
            soft_knee: self.soft_knee,
        }
    }

    /// The gain-table words, or why the curve can't be built (breakpoints SigmaStudio's
    /// `SoftCurve` rejects).
    pub fn table(&self) -> Result<Vec<f64>, String> {
        let (family, len) = self.family();
        let t = self
            .curve()
            .table(family)
            .ok_or_else(|| format!("{CLASS}: the curve needs 3+ breakpoints ascending in input"))?;
        Ok(t[..len].to_vec())
    }

    /// (RMS TC, post gain, hold, decay) words by SigmaStudio's own formulas.
    fn scalars(&self) -> [f64; 4] {
        let names = crate::catalog::params(FORMULA_CLASS).unwrap_or_default();
        let values: Vec<f64> = crate::params::controls(FORMULA_CLASS)
            .iter()
            .map(|c| match c.label.as_str() {
                "RMS TC" => self.rms_tc_dbps,
                "Post Gain" => self.post_gain_db,
                "Hold" => self.hold_ms,
                "Decay" => self.decay_dbps,
                _ => c.default,
            })
            .collect();
        let p = channels::sigma_values(FORMULA_CLASS, &values, names.len());
        let word = |n: &str| names.iter().position(|x| x == n).map_or(0.0, |i| p[i]);
        [word("RMS"), word("post_gain"), word("hold"), word("decay")]
    }

    /// A control shaped like `FORMULA_CLASS`'s control `label`.
    fn sigma_control(label: &str, coeffs: Vec<usize>) -> NativeControl {
        let k = crate::params::controls(FORMULA_CLASS).iter().position(|c| c.label == label).unwrap_or(0);
        channels::control_like(FORMULA_CLASS, k, label.into(), coeffs)
    }
}

/// Detector `s`'s state, declared as SigmaStudio's cells do (RMS: `channel_sum` after the hold
/// counter when linked; peak: the two `ttt` words last).
fn state_decls(detector: Detector, s: &str, linked: bool) -> Vec<String> {
    let mut d: Vec<&str> = Vec::new();
    if detector == Detector::Rms {
        d.extend(["rmshi_zm1", "rmshi", "rmslo_zm1", "rmslo"]);
    }
    d.extend(["held_db_zm1", "held_db", "hold_count_zm1", "hold_count"]);
    if detector == Detector::Rms && linked {
        d.push("channel_sum");
    }
    d.extend(["delta", "temp", "gain"]);
    if detector == Detector::Rms {
        d.extend(["x_sq_hi", "x_sq_lo"]);
    }
    d.extend(["dbout", "db_int", "db_fract"]);
    if detector == Detector::Peak {
        d.extend(["ttt_lo", "ttt_hi"]);
    }
    d.iter().map(|n| format!("#define_data {n}{s} auto")).collect()
}

/// The RMS detector on data word `x`: SigmaStudio's double-precision mean square into `dbout`.
fn rms_detect(s: &str, x: &str) -> Vec<String> {
    vec![
        format!("yreg = data[{x}];"),
        format!("accum0 = 0 + coeff[yreg]*data[{x}];"),
        "nop;".into(),
        format!("data[x_sq_hi{s}] = accum0;"),
        format!("data[x_sq_lo{s}] = accum0_shiftleft23;"),
        format!("accum0 = 0 + coeff[2_POW_P0]*data[rmslo_zm1{s}];"),
        format!("accum0 = accum0 - coeff[rms_tc]*data[rmslo_zm1{s}];"),
        format!("accum0 = accum0 + coeff[rms_tc]*data[x_sq_lo{s}];"),
        format!("accum0 = accum0_shiftright23 + coeff[2_POW_P0]*data[rmshi_zm1{s}];"),
        format!("accum0 = accum0 - coeff[rms_tc]*data[rmshi_zm1{s}];"),
        format!("dbreg = accum0 + coeff[rms_tc]*data[x_sq_hi{s}];"),
        format!("accum0 = accum0 + coeff[rms_tc]*data[x_sq_hi{s}];"),
        "nop;".into(),
        format!("data[rmshi{s}] = accum0;"),
        format!("data[rmslo{s}] = accum0_shiftleft23;"),
        format!("data[dbout{s}] = db;"),
    ]
}

/// The peak detector's `x²` in `accum0`: one input squared, or the largest square of several
/// (SigmaStudio's stereo compare-and-skip, last input first, chained).
fn peak_square(inputs: &[String]) -> Vec<String> {
    let last = &inputs[inputs.len() - 1];
    let mut l = vec![format!("yreg = data[{last}];"), format!("accum0 = 0 + coeff[yreg]*data[{last}];")];
    for x in inputs[..inputs.len() - 1].iter().rev() {
        l.push(format!("yreg = data[{x}];"));
        l.push(format!("accum1 = 0 + coeff[yreg]*data[{x}], ucr;"));
        l.push(format!("accum0 = 0 + coeff[yreg]*data[{x}], skip, acc0_gt_acc1;"));
    }
    l
}

/// The peak detector after the square: SigmaStudio's double-precision `x²/4` into `dbout`.
fn peak_detect(s: &str) -> Vec<String> {
    vec![
        "nop;".into(),
        format!("data[ttt_hi{s}] = accum0;"),
        format!("data[ttt_lo{s}] = accum0_shiftleft23;"),
        format!("accum0 = 0 + coeff[2_POW_M2]*data[ttt_lo{s}];"),
        format!("accum0 = accum0_shiftright23 + coeff[2_POW_M2]*data[ttt_hi{s}];"),
        "nop;".into(),
        "dbreg = accum0 + coeff[2_POW_P0]*data[zero];".into(),
        "nop;".into(),
        "nop;".into(),
        format!("data[dbout{s}] = db;"),
    ]
}

/// Hold, decay and the interpolated table lookup into `gain`, then `yreg = gain`: the code every
/// SigmaStudio compressor shares, verbatim.
fn hold_decay_lookup(s: &str) -> Vec<String> {
    vec![
        format!("accum0 = 0 + coeff[2_POW_P0]*data[hold_count_zm1{s}], ucr;"),
        format!("data[hold_count{s}] = accum0;"),
        format!("accum0 = 0 + coeff[2_POW_P0]*data[held_db_zm1{s}];"),
        "accum0 = accum0 - coeff[decay]*data[ONE], skip, acc0_gt_0;".into(),
        format!("data[held_db{s}] = accum0;"),
        format!("accum0 = accum0 - coeff[2_POW_P0]*data[dbout{s}], ucr;"),
        format!("accum0 = 0 + coeff[2_POW_P0]*data[dbout{s}];"),
        format!("data[held_db{s}] = accum0, skip, acc0_gt_0;"),
        "accum0 = 0 + coeff[hold]*data[ONE];".into(),
        format!("data[hold_count{s}] = accum0, skip, acc0_gt_0;"),
        "nop;".into(),
        format!("accum0 = 0 + coeff[2_POW_P0]*data[hold_count{s}], ucr;"),
        "accum0 = accum0 - coeff[2_POW_P0]*data[2M23];".into(),
        format!("data[hold_count{s}] = accum0, skip, acc0_eq_0;"),
        format!("accum0 = 0 + coeff[2_POW_M18]*data[held_db{s}];"),
        "nop;".into(),
        format!("data[db_int{s}] = accum0;"),
        format!("data[db_fract{s}] = accum0_shiftleft23;"),
        format!("yreg = data[db_int{s}];"),
        "nop;".into(),
        "xreg = coeff[curve_1 + yreg];".into(),
        "accum0 = 0 + coeff[2_POW_P0]*data[xreg];".into(),
        "xreg = coeff[curve_0 + yreg];".into(),
        "accum0 = accum0 - coeff[2_POW_P0]*data[xreg];".into(),
        format!("data[delta{s}] = accum0;"),
        format!("yreg = data[db_fract{s}];"),
        format!("accum0 = 0 + coeff[yreg]*data[delta{s}];"),
        "accum0 = accum0 + coeff[2_POW_P0]*data[xreg];".into(),
        format!("data[gain{s}] = accum0;"),
        format!("yreg = data[gain{s}];"),
    ]
}

/// Channel `ch`'s output: the gain (in `yreg`) times the input, then the post gain if any.
fn apply(ch: usize, s: &str, post: bool) -> Vec<String> {
    let mut l = vec![format!("accum0 = 0 + coeff[yreg]*data[I{ch}_in];")];
    if post {
        for _ in 0..2 {
            l.push(format!("data[temp{s}] = accum0;"));
            l.push(format!("accum0 = 0 + coeff[post_gain]*data[temp{s}];"));
        }
    }
    l.push(format!("data[O{ch}_out] = accum0;"));
    l
}

impl NativeGen for Compressor {
    fn class(&self) -> &'static str {
        CLASS
    }

    fn pins(&self) -> (Vec<String>, Vec<String>) {
        channels::pin_labels(self.channels)
    }

    fn body(&self) -> Result<Body, String> {
        let n = channels::check(CLASS, self.channels)?;
        self.table()?;
        let (_, len) = self.family();
        let c = self.coeffs();
        let mut lines: Vec<String> =
            (0..len).map(|k| format!("#define_spi_coeff curve_{k} @auto_coeff")).collect();
        let mut named = |name: &str| lines.push(format!("#define_spi_coeff {name} @auto_coeff"));
        if c.rms.is_some() {
            named("rms_tc");
        }
        if c.post.is_some() {
            named("post_gain");
        }
        named("hold");
        named("decay");
        if c.link.is_some() {
            named("link");
        }
        let mut code = Vec::new();
        let input = |ch: usize| format!("I{ch}_in");
        if self.is_linked() {
            // One cell's worth: every pin, one detector, then every channel.
            for ch in 0..n {
                lines.push(format!("#define_data {} auto", input(ch)));
            }
            for ch in 0..n {
                lines.push(format!("#define_data O{ch}_out auto"));
            }
            lines.extend(state_decls(self.detector, "", true));
            // `TwoChannelSingleDetect2prec` declares one more (unused) word; kept so the stereo
            // program is that cell's word for word.
            if self.detector == Detector::Peak && self.post_gain && n == 2 {
                lines.push("#define_data dummy auto".into());
            }
            match self.detector {
                Detector::Rms => {
                    let w = self.link_rom().unwrap_or_else(|| "link".into());
                    code.push(format!("accum0 = 0 + coeff[{w}]*data[{}];", input(0)));
                    for ch in 1..n {
                        code.push(format!("accum0 = accum0 + coeff[{w}]*data[{}];", input(ch)));
                    }
                    code.push("data[channel_sum] = accum0;".into());
                    code.extend(rms_detect("", "channel_sum"));
                }
                Detector::Peak => {
                    code.extend(peak_square(&(0..n).map(input).collect::<Vec<_>>()));
                    code.extend(peak_detect(""));
                }
            }
            code.extend(hold_decay_lookup(""));
            (0..n).for_each(|ch| code.extend(apply(ch, "", self.post_gain)));
        } else {
            // N single cells sharing their coefficients: per channel its pins, its detector, its
            // output (the same data words in the same order as the reference cells).
            for ch in 0..n {
                let s = if n == 1 { String::new() } else { format!("_ch{}", ch + 1) };
                lines.push(format!("#define_data {} auto", input(ch)));
                lines.push(format!("#define_data O{ch}_out auto"));
                lines.extend(state_decls(self.detector, &s, false));
                match self.detector {
                    Detector::Rms => code.extend(rms_detect(&s, &input(ch))),
                    Detector::Peak => {
                        code.extend(peak_square(&[input(ch)]));
                        code.extend(peak_detect(&s));
                    }
                }
                code.extend(hold_decay_lookup(&s));
                code.extend(apply(ch, &s, self.post_gain));
            }
        }
        lines.extend(code);
        Ok(Body { lines, layout: channels::layout(n) })
    }

    fn coeff_values(&self) -> Vec<f64> {
        let (_, len) = self.family();
        let c = self.coeffs();
        let [rms, post, hold, decay] = self.scalars();
        let mut v = self.table().unwrap_or_else(|_| vec![1.0; len]);
        if c.rms.is_some() {
            v.push(rms);
        }
        if c.post.is_some() {
            v.push(post);
        }
        v.push(hold);
        v.push(decay);
        if c.link.is_some() {
            v.push(1.0 / self.channels as f64);
        }
        v
    }

    fn structure_key(&self) -> String {
        format!(
            "{CLASS} channels={} detector={:?} linked={} post_gain={}",
            self.channels,
            self.detector,
            self.is_linked(),
            self.post_gain
        )
    }

    /// Threshold, Ratio, Gate, Gate ratio (each rewrites the table), then RMS TC (RMS
    /// only), Hold, Decay, Post Gain (with a post gain).
    fn controls(&self) -> Vec<NativeControl> {
        let c = self.coeffs();
        let table: Vec<usize> = (c.table..c.table + self.family().1).collect();
        let level = |label: &str, min: f64, max: f64, default: f64| NativeControl {
            label: label.into(),
            unit: Some("dB"),
            min,
            max,
            hard_min: CURVE_MIN_DB,
            hard_max: CURVE_TOP_DB,
            default,
            coeffs: table.clone(),
        };
        let ratio = |label: &str, max: f64, default: f64| NativeControl {
            label: label.into(),
            unit: None,
            min: 1.0,
            max,
            hard_min: 1.0,
            hard_max: 1000.0,
            default,
            coeffs: table.clone(),
        };
        let mut v = vec![
            level("Threshold", -60.0, 0.0, -20.0),
            ratio("Ratio", 100.0, 4.0),
            level("Gate", CURVE_MIN_DB, -20.0, CURVE_MIN_DB),
            ratio("Gate ratio", 20.0, 1.0),
        ];
        if let Some(k) = c.rms {
            v.push(Compressor::sigma_control("RMS TC", vec![k]));
        }
        v.push(Compressor::sigma_control("Hold", vec![c.hold]));
        v.push(Compressor::sigma_control("Decay", vec![c.decay]));
        if let Some(k) = c.post {
            v.push(Compressor::sigma_control("Post Gain", vec![k]));
        }
        v
    }

    fn control_value(&self, k: usize) -> Option<f64> {
        let c = self.coeffs();
        let mut tail = vec![];
        if c.rms.is_some() {
            tail.push(self.rms_tc_dbps);
        }
        tail.extend([self.hold_ms, self.decay_dbps]);
        if c.post.is_some() {
            tail.push(self.post_gain_db);
        }
        let head = [self.threshold_db, self.ratio, self.gate_db, self.gate_ratio];
        head.into_iter().chain(tail).nth(k)
    }

    /// A curve control switches a free-form curve back to threshold / ratio / gate.
    fn set_control(&mut self, k: usize, value: f64) -> bool {
        let c = self.coeffs();
        let mut tail: Vec<&mut f64> = Vec::new();
        if c.rms.is_some() {
            tail.push(&mut self.rms_tc_dbps);
        }
        tail.push(&mut self.hold_ms);
        tail.push(&mut self.decay_dbps);
        if c.post.is_some() {
            tail.push(&mut self.post_gain_db);
        }
        if let Some(slot) = k.checked_sub(4).and_then(|t| tail.into_iter().nth(t)) {
            *slot = value;
            return true;
        }
        match k {
            0 => self.threshold_db = value,
            1 => self.ratio = value,
            2 => self.gate_db = value,
            3 => self.gate_ratio = value,
            _ => return false,
        }
        self.breakpoints.clear();
        true
    }

    /// Channels, Detector, Linked, Post gain (structural), then Soft knee (tunable: the table).
    fn settings(&self) -> Vec<NativeSetting> {
        let c = self.coeffs();
        vec![
            NativeSetting::channels(MAX_CHANNELS),
            NativeSetting::structural(
                "Detector",
                SettingKind::Choice(vec!["RMS".into(), "Peak".into()]),
                "RMS: a smoothed mean-square level (RMS TC). Peak: the instant level.",
            ),
            NativeSetting::structural(
                "Linked",
                SettingKind::Flag,
                "One detector for every channel (the same gain everywhere, keeping the image), or \
                 one per channel. Ignored with one channel.",
            ),
            NativeSetting::structural("Post gain", SettingKind::Flag, "A make-up gain after the compressor."),
            NativeSetting::tunable(
                "Soft knee",
                SettingKind::Flag,
                "Round the curve's corners (SigmaStudio's Soft Knee).",
                (c.table..c.table + self.family().1).collect(),
            ),
        ]
    }

    fn setting_value(&self, k: usize) -> Option<u32> {
        let v = [
            self.channels as u32,
            (self.detector == Detector::Peak) as u32,
            self.linked as u32,
            self.post_gain as u32,
            self.soft_knee as u32,
        ];
        v.get(k).copied()
    }

    fn set_setting(&mut self, k: usize, value: u32) -> bool {
        match k {
            0 => self.channels = channels::clamp(value),
            1 => self.detector = if value == 0 { Detector::Rms } else { Detector::Peak },
            2 => self.linked = value != 0,
            3 => self.post_gain = value != 0,
            4 => {
                self.soft_knee = value != 0;
                // Like the curve controls: back to the threshold / ratio / gate curve.
                self.breakpoints.clear();
            }
            _ => return false,
        }
        true
    }

    /// Channels clamped, non-finite values reset to the defaults, breakpoints cleaned up (finite,
    /// inside the curve's range, sorted, one per input level) or dropped if still unusable.
    fn sanitize(&mut self) {
        self.channels = channels::clamp(self.channels as u32);
        let d = Compressor::default();
        for (v, def) in [
            (&mut self.threshold_db, d.threshold_db),
            (&mut self.ratio, d.ratio),
            (&mut self.gate_db, d.gate_db),
            (&mut self.gate_ratio, d.gate_ratio),
            (&mut self.rms_tc_dbps, d.rms_tc_dbps),
            (&mut self.hold_ms, d.hold_ms),
            (&mut self.decay_dbps, d.decay_dbps),
            (&mut self.post_gain_db, d.post_gain_db),
        ] {
            channels::finite(v, def);
        }
        let (lo, hi) = (CURVE_MIN_DB as f32, CURVE_TOP_DB as f32);
        self.breakpoints.retain(|(i, o)| i.is_finite() && o.is_finite());
        self.breakpoints.iter_mut().for_each(|(i, _)| *i = i.clamp(lo, hi));
        self.breakpoints.sort_by(|a, b| a.0.total_cmp(&b.0));
        self.breakpoints.dedup_by(|a, b| a.0 == b.0);
        if self.breakpoints.len() >= 3 && self.table().is_err() {
            self.breakpoints.clear();
        }
    }

    /// Per variant (`G` = two `Gain1940AlgNS` at `√post gain` per channel where SigmaStudio's
    /// cell has no post gain):
    /// - one channel, or not linked: per channel `MonoNoPostGain` / `MonoAlg` (RMS) or
    ///   `MonoChannelSingleDetectNoPost2prec` + `G` (peak);
    /// - linked stereo: `TwoChannelSingleDetectAlgNoGainFix` / `TwoChannelSingleDetectAlgFix`
    ///   (RMS), `TwoChannelSingleDetectNoPost2prec` / `TwoChannelSingleDetect2prec` (peak);
    /// - linked, more channels: RMS `SingleCtrlMixer1940` (`1/N`) → `N_ChannelStereoDetectInNoGainB`
    ///   (+ `G`); peak `AbsMaxAlg` → `MonoChannelSeparateDetectNoPost2prec` per channel (+ `G`).
    fn reference(&self) -> Reference {
        let n = self.channels;
        let table = self.table().unwrap_or_else(|_| vec![1.0; self.family().1]);
        let [rms, post, hold, decay] = self.scalars();
        let rms_detector = self.detector == Detector::Rms;
        // A compressor cell's params (`""`, `_p1`, then the scalars) and its table tail.
        let cell = |ic: &mut Ic, class: &str, repeat: Option<u16>, with_post: bool| -> u32 {
            let mut p = vec![table[0], table[1]];
            if rms_detector {
                p.push(rms);
            }
            if with_post {
                p.push(post);
            }
            p.extend([hold, decay]);
            let id = match repeat {
                Some(r) => ic.add_repeated(class, p, r),
                None => ic.add(class, p),
            };
            ic.cells.last_mut().expect("just added").tables = vec![table[2..].to_vec()];
            id
        };
        // Two `Gain1940AlgNS` after `from` when the cell has no post gain; the output pin.
        let post_gain = |ic: &mut Ic, from: PinRef| -> PinRef {
            let mut out = from;
            for _ in 0..2 {
                let g = ic.add("Gain1940AlgNS", vec![post]);
                ic.connect(out, PinRef { cell: g, pin: 1 });
                out = PinRef { cell: g, pin: 2 };
            }
            out
        };
        let mut ic = Ic::new();
        let mut r = Reference::default();
        let pin = |cell: u32, pin: u16| PinRef { cell, pin };
        if !self.is_linked() {
            for _ in 0..n {
                let (id, out) = match (self.detector, self.post_gain) {
                    (Detector::Rms, true) => {
                        let id = cell(&mut ic, "MonoAlg", None, true);
                        (id, pin(id, 2))
                    }
                    (Detector::Rms, false) => {
                        let id = cell(&mut ic, "MonoNoPostGain", None, false);
                        (id, pin(id, 2))
                    }
                    (Detector::Peak, post) => {
                        let id = cell(&mut ic, "MonoChannelSingleDetectNoPost2prec", None, false);
                        (id, if post { post_gain(&mut ic, pin(id, 2)) } else { pin(id, 2) })
                    }
                };
                r.inputs.push(vec![pin(id, 1)]);
                r.outputs.push(out);
            }
        } else if n == 2 {
            let class = match (self.detector, self.post_gain) {
                (Detector::Rms, false) => "TwoChannelSingleDetectAlgNoGainFix",
                (Detector::Rms, true) => "TwoChannelSingleDetectAlgFix",
                (Detector::Peak, false) => "TwoChannelSingleDetectNoPost2prec",
                (Detector::Peak, true) => "TwoChannelSingleDetect2prec",
            };
            let id = cell(&mut ic, class, None, self.post_gain);
            r.inputs = vec![vec![pin(id, 1)], vec![pin(id, 2)]];
            r.outputs = vec![pin(id, 3), pin(id, 4)];
        } else if rms_detector {
            // Mixer pins: P1 out, P2.. in. Detector pins: P1 detect, then (in, out) per channel.
            let mix = ic.add_repeated("SingleCtrlMixer1940", vec![1.0 / n as f64], n);
            let det = cell(&mut ic, "N_ChannelStereoDetectInNoGainB", Some(n), false);
            ic.connect(pin(mix, 1), pin(det, 1));
            for ch in 0..n {
                r.inputs.push(vec![pin(mix, ch + 2), pin(det, 2 * ch + 2)]);
            }
            for ch in 0..n {
                let o = pin(det, 2 * ch + 3);
                r.outputs.push(if self.post_gain { post_gain(&mut ic, o) } else { o });
            }
        } else {
            // AbsMaxAlg pins: P1 out, P2.. in. Detector pins: P1 audio, P2 detect, P3 out.
            let max = ic.add_repeated("AbsMaxAlg", Vec::new(), n);
            for ch in 0..n {
                let det = cell(&mut ic, "MonoChannelSeparateDetectNoPost2prec", None, false);
                ic.connect(pin(max, 1), pin(det, 2));
                r.inputs.push(vec![pin(max, ch + 2), pin(det, 1)]);
                let o = pin(det, 3);
                r.outputs.push(if self.post_gain { post_gain(&mut ic, o) } else { o });
            }
        }
        r.ic = ic;
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curves_follow_the_settings() {
        let c = Compressor::default();
        assert_eq!(c.curve().points, [(-90.0, -90.0), (-20.0, -20.0), (6.0, -13.5)]);
        let g = match gate_preset(1) {
            NativeBlock::Compressor(g) => g,
            _ => unreachable!(),
        };
        assert_eq!(g.curve().points, [(-90.0, -360.0), (-60.0, -60.0), (0.0, 0.0), (6.0, 6.0)]);
        let t = g.table().unwrap();
        assert_eq!(t.len(), 33);
        assert_eq!(crate::Q5_23::from_f64(t[0]).0, 0, "gated to silence at the bottom");
        assert!((t[32] - 1.0).abs() < 1e-6, "unity at the top");
        let mut b = Compressor { breakpoints: vec![(-90.0, -90.0), (-10.0, -10.0)], ..c.clone() };
        assert_eq!(b.curve(), c.curve(), "fewer than 3 breakpoints: the parametric curve");
        b.breakpoints = vec![(-90.0, -90.0), (0.0, -30.0), (-10.0, -10.0)];
        assert!(b.table().is_err() && b.body().is_err());
        let mut fixed = b.clone();
        fixed.sanitize();
        assert_eq!(fixed.breakpoints, [(-90.0, -90.0), (-10.0, -10.0), (0.0, -30.0)], "sorted");
        assert!(fixed.body().is_ok());
        assert!(b.set_control(0, -10.0) && b.breakpoints.is_empty() && b.body().is_ok());
    }

    #[test]
    fn coefficients_follow_sigmastudios_order() {
        let c = Compressor { channels: 3, post_gain: true, ..Compressor::default() };
        let names = |c: &Compressor| -> Vec<String> {
            c.body()
                .unwrap()
                .lines
                .iter()
                .filter_map(|l| {
                    l.strip_prefix("#define_spi_coeff ").map(|r| r.split(' ').next().unwrap().into())
                })
                .filter(|n: &String| !n.starts_with("curve_"))
                .collect()
        };
        assert_eq!(names(&c), ["rms_tc", "post_gain", "hold", "decay", "link"]);
        assert_eq!(c.coeff_values().len(), 34 + 5);
        let p = Compressor { detector: Detector::Peak, channels: 4, ..c };
        assert_eq!(names(&p), ["post_gain", "hold", "decay"]);
        let four = Compressor { channels: 4, ..Compressor::default() };
        assert_eq!(names(&four), ["rms_tc", "hold", "decay"], "2^k channels use a ROM weight");
        // Controls and the Soft knee setting cover every coefficient.
        for c in [p, four] {
            let mut seen: Vec<usize> = c.controls().iter().flat_map(|k| k.coeffs.clone()).collect();
            seen.extend(c.settings().iter().flat_map(|s| s.coeffs.clone()));
            seen.sort();
            seen.dedup();
            assert_eq!(seen, (0..c.coeff_values().len()).collect::<Vec<_>>());
        }
    }
}
