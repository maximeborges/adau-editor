//! `Native.EQ`: a parametric EQ on N channels, single or double precision, any number of bands up
//! to [`MAX_BANDS`], one coefficient set shared by every channel.
//!
//! SigmaStudio's equivalent is the `EQ1940` family: `EQ1940Single` / `Dual` / `Triple` / `Quad` /
//! `Penta` / `Hexa` (1–6 channels, double precision) and their `…S` single-precision twins, each
//! grown to 1–15 sections that every channel shares. Per section and channel the body is that
//! family's code verbatim (captured emission, `catalog::grown_body`): direct form I, the input
//! history read through the channel's input shift register, each section's output shift register
//! feeding the next section; double precision adds the low-word feedback (`accum0_shiftright23` /
//! `accum0_shiftleft23`) and the NOP before the store. Declarations and code are emitted in the
//! same order (sections outer, channels inner), so for ≤ 6 channels and ≤ 15 bands without an
//! output gain the program is the reference cell's, word for word. There is no cheaper form to
//! pick: SigmaStudio's own grown code already chains each section off the previous output shift
//! register, so the input history is read once per channel, not per section.
//!
//! What the native block adds: 7 and 8 channels with one coefficient set (SigmaStudio needs two
//! cells, each with its own copy), more than 15 bands in one block, and the band types the editor
//! offers (SigmaStudio's own `EQAlg.GetCoef` designs through [`crate::filter::sigma_eq`], plus Q
//! forms and first-order sections as biquads with `b2 = a2 = 0`).
//!
//! **Structural**: channels, precision, band count, the output-gain stage. **Tunable**: every band's
//! type, frequency, boost, width, level and bypass (a bypassed band is the identity section
//! `[1, 0, 0, 0, 0]`, so toggling it is a parameter write), and the output gain value.
//!
//! **Output gain**: when enabled (`output_gain`), a `Gain1940AlgNS` stage per channel sharing one
//! coefficient, as SigmaStudio users wire it; disabled, it costs nothing. It is not folded into the
//! last section's B coefficients yet (cross-block folding is milestone S2).

use super::{channels, gain, Body, NativeControl, NativeGen, NativeSetting, Reference, SettingKind};
use crate::filter::{sigma_eq, Biquad, Complex, FS_DEFAULT};
use crate::schematic::{Ic, PinRef};
use serde::{Deserialize, Serialize};

/// Class name.
pub const CLASS: &str = "Native.EQ";

/// Most channels one block takes.
pub const MAX_CHANNELS: u16 = 8;

/// Most bands one block takes.
pub const MAX_BANDS: usize = 32;

/// Most channels one SigmaStudio EQ cell takes (`EQ1940Hexa`).
const REF_MAX_CHANNELS: usize = 6;

/// Most sections one SigmaStudio EQ cell grows to.
const REF_MAX_UNITS: usize = 15;

/// SigmaStudio cells this block fully covers: the whole `EQ1940` family in both precisions.
pub(crate) const REPLACES: &[&str] = &[
    "EQ1940Single",
    "EQ1940Dual",
    "EQ1940Triple",
    "EQ1940Quad",
    "EQ1940Penta",
    "EQ1940Hexa",
    "EQ1940SingleS",
    "EQ1940DualS",
    "EQ1940TripleS",
    "EQ1940QuadS",
    "EQ1940PentaS",
    "EQ1940HexaS",
];

/// Arithmetic precision of every section. Structural.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Precision {
    /// Single precision (`EQ1940…S`): 6 instructions per section and channel.
    Single,
    /// Double precision (`EQ1940…`): 10 instructions and 3 more data words per section and
    /// channel; the low word of the feedback keeps low-frequency sections quiet.
    #[default]
    Double,
}

/// A band's filter type. Every type is a biquad section, so the type is tunable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum BandType {
    /// SigmaStudio "Parametric": a bell of `gain_db` at `freq_hz`, width Q (0 dB = pure level).
    #[default]
    Peaking,
    /// SigmaStudio "Shelving" low: `gain_db` below `freq_hz`, width slope or Q.
    LowShelf,
    /// SigmaStudio "Shelving" high: `gain_db` above `freq_hz`, width slope or Q.
    HighShelf,
    /// SigmaStudio "General" 2nd-order low-pass, width Q.
    LowPass,
    /// SigmaStudio "General" 2nd-order high-pass, width Q.
    HighPass,
    /// SigmaStudio "General" band-pass, width octaves or Q.
    Bandpass,
    /// SigmaStudio "Notch", width Q.
    Notch,
    /// SigmaStudio "General" band-stop, width octaves or Q.
    BandStop,
    /// Butterworth low-pass (Q 1/√2).
    ButterworthLowPass,
    /// Butterworth high-pass (Q 1/√2).
    ButterworthHighPass,
    /// Bessel low-pass (Q 1/√3).
    BesselLowPass,
    /// Bessel high-pass (Q 1/√3).
    BesselHighPass,
    /// SigmaStudio "All Pass", width Q.
    AllPass,
    /// SigmaStudio "Peaking": a 0 dB-peak band-pass, width Q.
    PeakingBandPass,
    /// 1st-order low-pass (bilinear, 6 dB/oct).
    LowPassFirst,
    /// 1st-order high-pass.
    HighPassFirst,
    /// 1st-order low shelf: `gain_db` below `freq_hz`.
    LowShelfFirst,
    /// 1st-order high shelf: `gain_db` above `freq_hz`.
    HighShelfFirst,
    /// 1st-order all-pass.
    AllPassFirst,
}

impl BandType {
    /// Every type, in menu order.
    pub const ALL: [BandType; 19] = [
        BandType::Peaking,
        BandType::LowShelf,
        BandType::HighShelf,
        BandType::LowPass,
        BandType::HighPass,
        BandType::Bandpass,
        BandType::Notch,
        BandType::BandStop,
        BandType::ButterworthLowPass,
        BandType::ButterworthHighPass,
        BandType::BesselLowPass,
        BandType::BesselHighPass,
        BandType::AllPass,
        BandType::PeakingBandPass,
        BandType::LowPassFirst,
        BandType::HighPassFirst,
        BandType::LowShelfFirst,
        BandType::HighShelfFirst,
        BandType::AllPassFirst,
    ];

    /// Menu label (SigmaStudio's vocabulary where it is unambiguous).
    pub fn label(self) -> &'static str {
        match self {
            BandType::Peaking => "Parametric",
            BandType::LowShelf => "Low Shelf",
            BandType::HighShelf => "High Shelf",
            BandType::LowPass => "Low Pass",
            BandType::HighPass => "High Pass",
            BandType::Bandpass => "Band Pass",
            BandType::Notch => "Notch",
            BandType::BandStop => "Band Stop",
            BandType::ButterworthLowPass => "Butterworth LP",
            BandType::ButterworthHighPass => "Butterworth HP",
            BandType::BesselLowPass => "Bessel LP",
            BandType::BesselHighPass => "Bessel HP",
            BandType::AllPass => "All Pass",
            BandType::PeakingBandPass => "Peaking (band-pass)",
            BandType::LowPassFirst => "1st-order LP",
            BandType::HighPassFirst => "1st-order HP",
            BandType::LowShelfFirst => "1st-order Low Shelf",
            BandType::HighShelfFirst => "1st-order High Shelf",
            BandType::AllPassFirst => "1st-order All Pass",
        }
    }

    /// SigmaStudio's own width parameter for the type (`None`: no width).
    pub fn sigma_width(self) -> Option<Width> {
        match self {
            BandType::LowShelf | BandType::HighShelf => Some(Width::Slope),
            BandType::Bandpass | BandType::BandStop => Some(Width::Octaves),
            t if t.uses_width() => Some(Width::Q),
            _ => None,
        }
    }

    /// Whether the type uses `gain_db` (the boost).
    pub fn uses_boost(self) -> bool {
        matches!(
            self,
            BandType::Peaking
                | BandType::LowShelf
                | BandType::HighShelf
                | BandType::LowShelfFirst
                | BandType::HighShelfFirst
        )
    }

    /// Whether the type has a width (`q`).
    pub fn uses_width(self) -> bool {
        !matches!(
            self,
            BandType::ButterworthLowPass
                | BandType::ButterworthHighPass
                | BandType::BesselLowPass
                | BandType::BesselHighPass
                | BandType::LowPassFirst
                | BandType::HighPassFirst
                | BandType::LowShelfFirst
                | BandType::HighShelfFirst
                | BandType::AllPassFirst
        )
    }
}

/// The unit a band's `q` is in. `Slope` applies to the 2nd-order shelves and `Octaves` to
/// band-pass / band-stop (SigmaStudio's own parameters for them); every other type reads `q` as a Q.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Width {
    #[default]
    Q,
    /// Shelf slope `S`.
    Slope,
    /// Bandwidth in octaves.
    Octaves,
}

/// One EQ band. Every field is tunable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Band {
    pub kind: BandType,
    /// Centre / corner frequency (Hz).
    pub freq_hz: f64,
    /// SigmaStudio "Boost": the bell / shelf amount (dB).
    pub gain_db: f64,
    /// Width, in `width`'s unit.
    pub q: f64,
    /// How `q` is expressed.
    pub width: Width,
    /// SigmaStudio "Gain": a flat level applied to the whole band (dB), scaling its B coefficients.
    pub level_db: f64,
    /// Band switched off: the identity section.
    pub bypass: bool,
}

impl Default for Band {
    fn default() -> Band {
        Band::new(BandType::Peaking, 1000.0, 0.0)
    }
}

impl Band {
    /// A band of `kind` at `freq_hz` with boost `gain_db`, SigmaStudio's width parameter for the type
    /// and its default value (slope 1, 1 octave, Q 1.41 for a bell, 0.707 otherwise).
    pub fn new(kind: BandType, freq_hz: f64, gain_db: f64) -> Band {
        let (width, q) = match kind {
            BandType::LowShelf | BandType::HighShelf => (Width::Slope, 1.0),
            BandType::Bandpass | BandType::BandStop => (Width::Octaves, 1.0),
            BandType::Peaking => (Width::Q, 1.41),
            _ => (Width::Q, std::f64::consts::FRAC_1_SQRT_2),
        };
        Band { kind, freq_hz, gain_db, q, width, level_db: 0.0, bypass: false }
    }

    /// The unit `q` is read in, `None` for a type without a width. A unit the type doesn't take
    /// reads as Q, as [`Band::biquad`] does.
    pub fn width_mode(&self) -> Option<Width> {
        let sigma = self.kind.sigma_width()?;
        Some(if self.width == sigma { sigma } else { Width::Q })
    }

    /// The other unit the width can be switched to (SigmaStudio's parameter ⇄ Q), if any.
    pub fn alt_width(&self) -> Option<Width> {
        let sigma = self.kind.sigma_width().filter(|w| *w != Width::Q)?;
        Some(if self.width_mode() == Some(sigma) { Width::Q } else { sigma })
    }

    /// Switch the width to [`Band::alt_width`], converting the value so the response is unchanged
    /// (a parameter write). False, changing nothing, when the value has no equivalent.
    pub fn toggle_width(&mut self) -> bool {
        let (Some(from), Some(to)) = (self.width_mode(), self.alt_width()) else { return false };
        let f = self.freq_hz.clamp(1.0, FS_DEFAULT / 2.0 - 1.0);
        let v = match (from, to) {
            (Width::Slope, Width::Q) => sigma_eq::shelf_slope_to_q(self.gain_db, self.q),
            (Width::Q, Width::Slope) => sigma_eq::shelf_q_to_slope(self.gain_db, self.q),
            (Width::Octaves, Width::Q) => Some(sigma_eq::octaves_to_q(f, self.q, FS_DEFAULT)),
            (Width::Q, Width::Octaves) => Some(sigma_eq::q_to_octaves(f, self.q, FS_DEFAULT)),
            _ => None,
        };
        match v.filter(|v| v.is_finite() && *v > 0.0) {
            Some(v) => {
                (self.q, self.width) = (v, to);
                true
            }
            None => false,
        }
    }

    /// Switch the band to type `kind`, in the new type's own width unit (SigmaStudio's parameter).
    /// The width value is kept when that unit doesn't change, else it starts from the type's default.
    pub fn set_kind(&mut self, kind: BandType) {
        if kind == self.kind {
            return;
        }
        let old = self.width_mode();
        self.kind = kind;
        let d = Band::new(kind, self.freq_hz, self.gain_db);
        if kind.sigma_width().is_some() && kind.sigma_width() != old {
            self.q = d.q;
        }
        self.width = d.width;
    }

    /// The range a width control offers in the current unit.
    pub fn width_range(&self) -> std::ops::RangeInclusive<f64> {
        match self.width_mode() {
            Some(Width::Slope) => 0.1..=10.0,
            Some(Width::Octaves) => 0.05..=5.0,
            _ => 0.1..=20.0,
        }
    }

    /// The band's transfer-function biquad at `fs` (identity when bypassed). Second-order types use
    /// SigmaStudio's own `EQAlg.GetCoef` designs ([`sigma_eq`], bit-exact); first-order types the
    /// bilinear designs of [`Biquad`].
    pub fn biquad(&self, fs: f64) -> Biquad {
        if self.bypass {
            return Biquad::IDENTITY;
        }
        // SigmaStudio's math propagates NaN; a damaged project must still compile to something sane.
        let finite = |v: f64, d: f64| if v.is_finite() { v } else { d };
        let f = finite(self.freq_hz, 1000.0).clamp(1.0, fs / 2.0 - 1.0);
        let w = finite(self.q, 0.707);
        let (boost, lvl) = (finite(self.gain_db, 0.0), finite(self.level_db, 0.0));
        let (slope, octaves) = (self.width == Width::Slope, self.width == Width::Octaves);
        let level = |b: Biquad| {
            let g = 10f64.powf(lvl / 20.0);
            Biquad { b0: b.b0 * g, b1: b.b1 * g, b2: b.b2 * g, ..b }
        };
        use sigma_eq::*;
        match self.kind {
            BandType::Peaking => parametric(boost, f, w, lvl, fs),
            BandType::LowShelf if slope => low_shelf(boost, f, w, lvl, fs),
            BandType::LowShelf => low_shelf_q(boost, f, w, lvl, fs),
            BandType::HighShelf if slope => high_shelf(boost, f, w, lvl, fs),
            BandType::HighShelf => high_shelf_q(boost, f, w, lvl, fs),
            BandType::LowPass => general_low_pass(f, w, lvl, fs),
            BandType::HighPass => general_high_pass(f, w, lvl, fs),
            BandType::Bandpass if octaves => general_band_pass(f, w, lvl, fs),
            BandType::Bandpass => band_pass_q(f, w, lvl, fs),
            BandType::BandStop if octaves => general_band_stop(f, w, lvl, fs),
            BandType::BandStop => band_stop_q(f, w, lvl, fs),
            BandType::Notch => notch(f, w, lvl, fs),
            BandType::ButterworthLowPass => butterworth_low_pass(f, lvl, fs),
            BandType::ButterworthHighPass => butterworth_high_pass(f, lvl, fs),
            BandType::BesselLowPass => bessel_low_pass(f, lvl, fs),
            BandType::BesselHighPass => bessel_high_pass(f, lvl, fs),
            BandType::AllPass => all_pass(f, w, lvl, fs),
            BandType::PeakingBandPass => peaking_band_pass(f, w, lvl, fs),
            BandType::LowPassFirst => level(Biquad::lowpass_first(f, fs)),
            BandType::HighPassFirst => level(Biquad::highpass_first(f, fs)),
            BandType::LowShelfFirst => level(Biquad::low_shelf_first(f, boost, fs)),
            BandType::HighShelfFirst => level(Biquad::high_shelf_first(f, boost, fs)),
            BandType::AllPassFirst => level(Biquad::allpass_first(f, fs)),
        }
    }

    /// The five words of the section in SigmaStudio's `EQ1940` order `[B0, B1, B2, A1, A2]`, with the
    /// stored feedback negated (`A = -a`).
    pub fn words(&self, fs: f64) -> [f64; 5] {
        let b = self.biquad(fs);
        [b.b0, b.b1, b.b2, -b.a1, -b.a2]
    }
}

/// Settings of a [`CLASS`] block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Equalizer {
    /// Channels (1..=[`MAX_CHANNELS`]). Structural.
    pub channels: u16,
    /// Section precision. Structural.
    pub precision: Precision,
    /// The bands, first applied first (1..=[`MAX_BANDS`]). The count is structural, the contents
    /// tunable.
    pub bands: Vec<Band>,
    /// Whether the block ends with a gain stage. Structural.
    pub output_gain: bool,
    /// The output gain (dB) when `output_gain` is on. Tunable.
    pub output_gain_db: f64,
}

impl Default for Equalizer {
    fn default() -> Equalizer {
        Equalizer {
            channels: 1,
            precision: Precision::Double,
            bands: vec![Band::default()],
            output_gain: false,
            output_gain_db: 0.0,
        }
    }
}

impl Equalizer {
    /// A flat parametric EQ: `bands` bells at 0 dB spread log-evenly from 60 Hz to 12 kHz.
    pub fn parametric(channels: u16, bands: usize) -> Equalizer {
        let n = bands.max(1);
        let (lo, hi) = (60f64.log10(), 12_000f64.log10());
        let bands = (0..n)
            .map(|i| {
                let t = if n == 1 { 0.5 } else { i as f64 / (n - 1) as f64 };
                Band::new(BandType::Peaking, 10f64.powf(lo + t * (hi - lo)), 0.0)
            })
            .collect();
        Equalizer { channels, bands, ..Equalizer::default() }
    }

    /// A single filter (a Butterworth low-pass at 1 kHz): the "Filter" preset.
    pub fn filter(channels: u16) -> Equalizer {
        Equalizer {
            channels,
            bands: vec![Band::new(BandType::ButterworthLowPass, 1000.0, 0.0)],
            ..Equalizer::default()
        }
    }

    /// Bass and treble shelves (100 Hz and 10 kHz, flat): the "Tone" preset.
    pub fn tone(channels: u16) -> Equalizer {
        Equalizer {
            channels,
            bands: vec![
                Band::new(BandType::LowShelf, 100.0, 0.0),
                Band::new(BandType::HighShelf, 10_000.0, 0.0),
            ],
            ..Equalizer::default()
        }
    }

    fn dp(&self) -> bool {
        self.precision == Precision::Double
    }

    /// Every band's complex response at `freq` Hz as the block runs it (5.23 coefficients); a
    /// bypassed band is 1.
    pub fn band_responses(&self, freq: f64, fs: f64) -> Vec<Complex> {
        self.bands.iter().map(|b| b.biquad(fs).quantised().response(freq, fs)).collect()
    }

    /// The whole block's complex response at `freq` Hz as it runs: the product of its bands'
    /// responses (bypassed bands excluded) and, when on, the output gain (5.23 like the rest).
    pub fn response(&self, freq: f64, fs: f64) -> Complex {
        let gain = if self.output_gain {
            crate::Q5_23::from_f64(gain::linear(self.output_gain_db)).to_f64()
        } else {
            1.0
        };
        self.band_responses(freq, fs).into_iter().fold(Complex::ONE, |acc, h| acc * h) * gain
    }
}

/// Coefficient base names of band `b` (1-based), in SigmaStudio's declaration order
/// (`0B`, `1B`, `2B`, `1A`, `2A`).
fn band_coeffs(b: usize) -> [String; 5] {
    ["b0", "b1", "b2", "a1", "a2"].map(|c| format!("band{b}_{c}"))
}

/// The SigmaStudio EQ cell for `channels` (1..=6) channels at `precision`.
fn reference_class(channels: usize, precision: Precision) -> String {
    let base = ["Single", "Dual", "Triple", "Quad", "Penta", "Hexa"][channels - 1];
    let s = if precision == Precision::Single { "S" } else { "" };
    format!("EQ1940{base}{s}")
}

/// SigmaStudio's cell for the output gain stage.
const GAIN_CLASS: &str = "Gain1940AlgNS";

impl NativeGen for Equalizer {
    fn class(&self) -> &'static str {
        CLASS
    }

    fn pins(&self) -> (Vec<String>, Vec<String>) {
        let n = self.channels as usize;
        if n == 1 {
            return (vec!["Input".into()], vec!["Output".into()]);
        }
        ((1..=n).map(|c| format!("Input {c}")).collect(), (1..=n).map(|c| format!("Output {c}")).collect())
    }

    fn body(&self) -> Result<Body, String> {
        let n = self.channels;
        if !(1..=MAX_CHANNELS).contains(&n) {
            return Err(format!("{CLASS}: {n} channels (1..={MAX_CHANNELS})"));
        }
        let nb = self.bands.len();
        if !(1..=MAX_BANDS).contains(&nb) {
            return Err(format!("{CLASS}: {nb} bands (1..={MAX_BANDS})"));
        }
        let (n, dp) = (n as usize, self.dp());
        let mut lines = Vec::new();
        for b in 1..=nb {
            lines.extend(band_coeffs(b).iter().map(|c| format!("#define_spi_coeff {c} @auto_coeff")));
        }
        if self.output_gain {
            lines.push("#define_spi_coeff gain @auto_coeff".into());
        }
        // Declarations in the EQ1940 cells' order: every channel's input shift register, then per
        // section and channel the output shift register (+ the three low words in double precision).
        let out = |b: usize, ch: usize| {
            if b == nb && !self.output_gain {
                format!("O{ch}_out")
            } else {
                format!("y_b{b}_c{ch}")
            }
        };
        let shiftreg = |lines: &mut Vec<String>, zm2: String, zm1: String, x: String| {
            lines.push("#set_shiftreg_len 2".into());
            lines.push(format!("#define_data {zm2} auto"));
            lines.push(format!("#define_data {zm1} auto"));
            lines.push(format!("#define_data {x} auto"));
            lines.push("#end_set_shiftreg".into());
        };
        for ch in 0..n {
            shiftreg(&mut lines, format!("x_zm2_c{ch}"), format!("x_zm1_c{ch}"), format!("I{ch}_in"));
        }
        for b in 1..=nb {
            for ch in 0..n {
                shiftreg(&mut lines, format!("y_zm2_b{b}_c{ch}"), format!("y_zm1_b{b}_c{ch}"), out(b, ch));
                if dp {
                    for k in [2, 1, 0] {
                        lines.push(format!("#define_data lo{k}_b{b}_c{ch} auto"));
                    }
                }
            }
        }
        if self.output_gain {
            for ch in 0..n {
                lines.push(format!("#define_data O{ch}_out auto"));
            }
        }
        for b in 1..=nb {
            let [b0, b1, b2, a1, a2] = band_coeffs(b);
            for ch in 0..n {
                let (x, xz1, xz2) = if b == 1 {
                    (format!("I{ch}_in"), format!("x_zm1_c{ch}"), format!("x_zm2_c{ch}"))
                } else {
                    let p = b - 1;
                    (out(p, ch), format!("y_zm1_b{p}_c{ch}"), format!("y_zm2_b{p}_c{ch}"))
                };
                let (yz1, yz2) = (format!("y_zm1_b{b}_c{ch}"), format!("y_zm2_b{b}_c{ch}"));
                if dp {
                    lines.push(format!("accum0 = 0 + coeff[{a1}]*data[lo1_b{b}_c{ch}];"));
                    lines.push(format!("accum0 = accum0 + coeff[{a2}]*data[lo2_b{b}_c{ch}];"));
                    lines.push(format!("accum0 = accum0_shiftright23 + coeff[{a1}]*data[{yz1}];"));
                } else {
                    lines.push(format!("accum0 = 0 + coeff[{a1}]*data[{yz1}];"));
                }
                lines.push(format!("accum0 = accum0 + coeff[{a2}]*data[{yz2}];"));
                lines.push(format!("accum0 = accum0 + coeff[{b0}]*data[{x}];"));
                lines.push(format!("accum0 = accum0 + coeff[{b1}]*data[{xz1}];"));
                lines.push(format!("accum0 = accum0 + coeff[{b2}]*data[{xz2}];"));
                if dp {
                    lines.push("nop;".into());
                }
                lines.push(format!("data[{}] = accum0;", out(b, ch)));
                if dp {
                    lines.push(format!("data[lo0_b{b}_c{ch}] = accum0_shiftleft23;"));
                }
            }
        }
        if self.output_gain {
            // `Gain1940AlgNS`'s code per channel, NOP included (see `native::gain`).
            for ch in 0..n {
                lines.push(format!("accum0 = 0 + coeff[gain]*data[{}];", out(nb, ch)));
                lines.push(format!("data[O{ch}_out] = accum0;"));
                lines.push("nop;".into());
            }
        }
        let layout =
            (0..n).map(|c| format!("I{c}")).chain((0..n).map(|c| format!("O{c}"))).collect::<Vec<_>>();
        Ok(Body { lines, layout: layout.join(" ") })
    }

    fn coeff_values(&self) -> Vec<f64> {
        let mut v: Vec<f64> = self.bands.iter().flat_map(|b| b.words(FS_DEFAULT)).collect();
        if self.output_gain {
            v.push(gain::linear(self.output_gain_db));
        }
        v
    }

    fn structure_key(&self) -> String {
        format!(
            "{CLASS} channels={} precision={:?} bands={} output_gain={}",
            self.channels,
            self.precision,
            self.bands.len(),
            self.output_gain
        )
    }

    fn controls(&self) -> Vec<NativeControl> {
        let mut out = Vec::new();
        let ctl = |label: String,
                   unit,
                   (min, max): (f64, f64),
                   (hard_min, hard_max): (f64, f64),
                   default,
                   coeffs| {
            NativeControl { label, unit, min, max, hard_min, hard_max, default, coeffs }
        };
        for (i, _) in self.bands.iter().enumerate() {
            let k = i + 1;
            let coeffs: Vec<usize> = (5 * i..5 * i + 5).collect();
            let nyq = FS_DEFAULT / 2.0 - 1.0;
            out.push(ctl(
                format!("Band {k} Frequency"),
                Some("Hz"),
                (20.0, 20_000.0),
                (1.0, nyq),
                1000.0,
                coeffs.clone(),
            ));
            out.push(ctl(
                format!("Band {k} Boost"),
                Some("dB"),
                (-15.0, 15.0),
                (-30.0, 30.0),
                0.0,
                coeffs.clone(),
            ));
            out.push(ctl(format!("Band {k} Width"), None, (0.1, 10.0), (0.01, 100.0), 1.41, coeffs.clone()));
            out.push(ctl(format!("Band {k} Gain"), Some("dB"), (-20.0, 20.0), (-60.0, 24.0), 0.0, coeffs));
        }
        if self.output_gain {
            let base = &crate::params::controls(GAIN_CLASS)[0];
            out.push(ctl(
                "Output Gain".into(),
                Some("dB"),
                (base.min, base.max),
                (base.hard_min, base.hard_max),
                base.default,
                vec![5 * self.bands.len()],
            ));
        }
        out
    }

    fn control_value(&self, k: usize) -> Option<f64> {
        match self.bands.get(k / 4) {
            Some(b) => Some([b.freq_hz, b.gain_db, b.q, b.level_db][k % 4]),
            None => (self.output_gain && k == 4 * self.bands.len()).then_some(self.output_gain_db),
        }
    }

    fn set_control(&mut self, k: usize, value: f64) -> bool {
        let nb = self.bands.len();
        match self.bands.get_mut(k / 4) {
            Some(b) => {
                *[&mut b.freq_hz, &mut b.gain_db, &mut b.q, &mut b.level_db][k % 4] = value;
                true
            }
            None if self.output_gain && k == 4 * nb => {
                self.output_gain_db = value;
                true
            }
            None => false,
        }
    }

    /// Channels, Precision, Bands, Output gain: all structural. A band's type, width unit and
    /// bypass are tunable but per band, so they are edited with the band (the editor's EQ band
    /// panel), not listed here.
    fn settings(&self) -> Vec<NativeSetting> {
        vec![
            NativeSetting::channels(MAX_CHANNELS),
            NativeSetting::structural(
                "Precision",
                SettingKind::Choice(vec!["Single".into(), "Double".into()]),
                "Double precision keeps low-frequency bands quiet.",
            ),
            NativeSetting::structural(
                "Bands",
                SettingKind::Count { min: 1, max: MAX_BANDS as u32 },
                "Biquad sections in the cascade. New bands start flat; removing bands drops the last.",
            ),
            NativeSetting::structural("Output gain", SettingKind::Flag, "A gain stage after the last band."),
        ]
    }

    fn setting_value(&self, k: usize) -> Option<u32> {
        match k {
            0 => Some(self.channels as u32),
            1 => Some(self.dp() as u32),
            2 => Some(self.bands.len() as u32),
            3 => Some(self.output_gain as u32),
            _ => None,
        }
    }

    fn set_setting(&mut self, k: usize, value: u32) -> bool {
        match k {
            0 => self.channels = channels::clamp(value),
            1 => self.precision = if value == 0 { Precision::Single } else { Precision::Double },
            2 => {
                let n = (value as usize).clamp(1, MAX_BANDS);
                // New bands are flat bells where an n-band parametric EQ would put them.
                let spread = Equalizer::parametric(1, n).bands;
                while self.bands.len() < n {
                    let f = spread[self.bands.len()].freq_hz;
                    self.bands.push(Band::new(BandType::Peaking, f, 0.0));
                }
                self.bands.truncate(n);
            }
            3 => self.output_gain = value != 0,
            _ => return false,
        }
        true
    }

    fn sanitize(&mut self) {
        self.channels = channels::clamp(self.channels as u32);
        self.bands.truncate(MAX_BANDS);
        if self.bands.is_empty() {
            self.bands.push(Band::default());
        }
        for b in &mut self.bands {
            let d = Band::new(b.kind, 1000.0, 0.0);
            channels::finite(&mut b.freq_hz, d.freq_hz);
            channels::finite(&mut b.gain_db, d.gain_db);
            channels::finite(&mut b.level_db, d.level_db);
            if !b.q.is_finite() {
                (b.q, b.width) = (d.q, d.width);
            }
        }
        channels::finite(&mut self.output_gain_db, 0.0);
    }

    fn reference(&self) -> Reference {
        // Settings `body` rejects have no reference (`native::lower` reports the body error).
        if self.body().is_err() {
            return Reference::default();
        }
        let n = self.channels as usize;
        let mut ic = Ic::new();
        let mut r = Reference { inputs: vec![Vec::new(); n], outputs: Vec::new(), ..Reference::default() };
        // Last cell output feeding each channel's output (before the gain stage).
        let mut last: Vec<PinRef> = Vec::with_capacity(n);
        let mut nets: Vec<(PinRef, PinRef)> = Vec::new();
        // Channels in groups of ≤ 6 (one cell each, each with its own copy of the coefficients),
        // bands in chains of ≤ 15 sections: a chained cell's input shift register aliases the
        // previous cell's output shift register (net ownership), so the cascade is unchanged.
        for group in (0..n).collect::<Vec<_>>().chunks(REF_MAX_CHANNELS) {
            let g = group.len() as u16;
            let class = reference_class(group.len(), self.precision);
            let mut prev: Option<u32> = None;
            for chunk in self.bands.chunks(REF_MAX_UNITS) {
                let params: Vec<f64> = chunk.iter().flat_map(|b| b.words(FS_DEFAULT)).collect();
                let id = ic.add_repeated(&class, params, chunk.len() as u16);
                for k in 0..g {
                    let to = PinRef { cell: id, pin: k + 1 };
                    match prev {
                        Some(p) => nets.push((PinRef { cell: p, pin: g + k + 1 }, to)),
                        None => r.inputs[group[k as usize]].push(to),
                    }
                }
                prev = Some(id);
            }
            let p = prev.expect("`body` rejects an EQ without bands");
            last.extend((0..g).map(|k| PinRef { cell: p, pin: g + k + 1 }));
        }
        if self.output_gain {
            for &from in &last {
                let id = ic.add(GAIN_CLASS, vec![gain::linear(self.output_gain_db)]);
                nets.push((from, PinRef { cell: id, pin: 1 }));
                r.outputs.push(PinRef { cell: id, pin: 2 });
            }
        } else {
            r.outputs = last;
        }
        for (from, to) in nets {
            ic.connect(from, to);
        }
        r.ic = ic;
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_classes() {
        assert_eq!(reference_class(1, Precision::Double), "EQ1940Single");
        assert_eq!(reference_class(6, Precision::Single), "EQ1940HexaS");
    }

    #[test]
    fn bypass_is_the_identity_section() {
        let mut b = Band::new(BandType::LowShelf, 200.0, 6.0);
        assert_ne!(b.words(FS_DEFAULT), [1.0, 0.0, 0.0, 0.0, 0.0]);
        b.bypass = true;
        assert_eq!(b.words(FS_DEFAULT), [1.0, 0.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn bad_counts_are_errors() {
        assert!(Equalizer { channels: 0, ..Equalizer::default() }.body().is_err());
        assert!(Equalizer { channels: 9, ..Equalizer::default() }.body().is_err());
        assert!(Equalizer { bands: vec![], ..Equalizer::default() }.body().is_err());
        assert!(Equalizer::parametric(1, MAX_BANDS + 1).body().is_err());
        assert!(Equalizer::parametric(8, MAX_BANDS).body().is_ok());
    }

    #[test]
    fn controls_set_tunables_only() {
        let mut e = Equalizer { output_gain: true, ..Equalizer::tone(2) };
        let key = e.structure_key();
        let c = e.controls();
        assert_eq!(c.len(), 9);
        assert_eq!(c[8].coeffs, [10]);
        assert!(e.set_control(4, 250.0) && e.set_control(5, 3.0) && e.set_control(8, -6.0));
        assert_eq!((e.bands[1].freq_hz, e.bands[1].gain_db, e.output_gain_db), (250.0, 3.0, -6.0));
        assert_eq!(e.control_value(4), Some(250.0));
        assert_eq!(e.control_value(8), Some(-6.0));
        assert!(!e.set_control(9, 0.0));
        assert_eq!(e.structure_key(), key);
    }

    #[test]
    fn width_toggles_keep_the_response_and_types_keep_their_width() {
        let fs = FS_DEFAULT;
        for kind in [BandType::LowShelf, BandType::Bandpass, BandType::BandStop] {
            let mut b = Band::new(kind, 800.0, 6.0);
            let before = b.biquad(fs);
            assert!(b.toggle_width() && b.width == Width::Q, "{kind:?}");
            for f in [100.0, 800.0, 5000.0] {
                assert!((b.biquad(fs).response_db(f, fs) - before.response_db(f, fs)).abs() < 1e-6);
            }
            assert!(b.toggle_width() && b.width_mode() == kind.sigma_width());
        }
        assert!(!Band::new(BandType::Peaking, 1e3, 0.0).toggle_width(), "a bell only has Q");
        let mut b = Band::new(BandType::Peaking, 1e3, 3.0);
        b.q = 2.5;
        b.set_kind(BandType::Notch);
        assert_eq!((b.q, b.width), (2.5, Width::Q), "Q carries over");
        b.set_kind(BandType::LowShelf);
        assert_eq!((b.q, b.width), (1.0, Width::Slope), "a shelf starts from its slope");
        b.q = 3.0;
        b.set_kind(BandType::HighShelf);
        assert_eq!((b.q, b.width), (3.0, Width::Slope), "same unit, same value");
        b.set_kind(BandType::LowPassFirst);
        assert_eq!(b.width_mode(), None);
        assert!(BandType::ALL.iter().all(|t| !t.label().is_empty()));
    }

    #[test]
    fn band_count_setting_keeps_existing_bands() {
        let mut e = Equalizer::tone(1);
        let tone = e.bands.clone();
        assert!(e.set_setting(2, 5) && e.bands.len() == 5);
        assert_eq!(e.bands[..2], tone[..]);
        assert!(e.bands[2..].iter().all(|b| b.kind == BandType::Peaking && b.gain_db == 0.0));
        assert!(e.set_setting(2, 0) && e.bands == tone[..1], "at least one band");
        assert!(e.set_setting(1, 0) && e.precision == Precision::Single);
        let mut bad = Equalizer { channels: 0, bands: Vec::new(), output_gain_db: f64::NAN, ..e.clone() };
        bad.bands.push(Band {
            q: f64::INFINITY,
            freq_hz: f64::NAN,
            ..Band::new(BandType::LowShelf, 1.0, 0.0)
        });
        bad.sanitize();
        assert_eq!((bad.channels, bad.output_gain_db), (1, 0.0));
        assert_eq!(bad.bands[0], Band::new(BandType::LowShelf, 1000.0, 0.0));
    }
}
