//! Biquad filter-design math for crossover / EQ cells.
//!
//! Ported from SigmaStudio's crossover-filter coefficient generation (determined by analysing
//! SigmaStudio for interoperability) and validated byte-exact against a 2.1 reference board's
//! EEPROM (a 2-way Linkwitz-Riley 4th-order crossover @ fc = 150 Hz, fs = 48 kHz). See
//! `docs/internals/CROSSOVER.md`.
//!
//! # Coefficient conventions
//!
//! A biquad section is `{b0, b1, b2, a1, a2}` describing the transfer function
//!
//! ```text
//!        b0 + b1 z^-1 + b2 z^-2
//! H(z) = ----------------------
//!         1 + a1 z^-1 + a2 z^-2
//! ```
//!
//! The ADAU1701 IIR difference equation is
//!
//! ```text
//! y[n] = b0 x[n] + b1 x[n-1] + b2 x[n-2] + A1 y[n-1] + A2 y[n-2]
//! ```
//!
//! where the **stored** feedback coefficients are the *negated* transfer-function
//! denominator: `A1 = -a1`, `A2 = -a2`. Use [`Biquad::adau_a1`] / [`Biquad::adau_a2`]
//! (or [`Biquad::to_adau`]) to get the stored form. SigmaStudio writes each section
//! to param RAM in the order **B0, B1, A1, B2, A2** (see `docs/internals/CROSSOVER.md`).
//!
//! All designs use the standard RBJ bilinear-transform biquad formulas. A cascade
//! (`Vec<Biquad>`) realizes higher-order responses; Linkwitz-Riley order N is two
//! cascaded Butterworth (N/2) sections, matching SigmaStudio exactly.

use core::f64::consts::PI;

/// Default ADAU1701 sample rate.
pub const FS_DEFAULT: f64 = 48_000.0;

/// A single biquad section in transfer-function form (`a0` normalized to 1).
#[derive(Copy, Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Biquad {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    /// Transfer-function denominator coefficient (NOT the ADAU-stored value).
    pub a1: f64,
    /// Transfer-function denominator coefficient (NOT the ADAU-stored value).
    pub a2: f64,
}

impl Biquad {
    /// Identity (pass-through) section.
    pub const IDENTITY: Biquad = Biquad { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0 };

    /// ADAU-stored feedback coefficient `A1 = -a1`.
    pub fn adau_a1(&self) -> f64 {
        -self.a1
    }
    /// ADAU-stored feedback coefficient `A2 = -a2`.
    pub fn adau_a2(&self) -> f64 {
        -self.a2
    }

    /// The five coefficients in SigmaStudio param-RAM order: `[B0, B1, A1, B2, A2]`
    /// with `A1 = -a1`, `A2 = -a2`.
    pub fn to_adau(&self) -> [f64; 5] {
        [self.b0, self.b1, self.adau_a1(), self.b2, self.adau_a2()]
    }

    /// Inverse of [`to_adau`]: rebuild a transfer-function biquad from ADAU-stored coefficients
    /// `[b0, b1, A1, b2, A2]` (feedback stored negated → `a1 = -A1`, `a2 = -A2`). Used to recover a
    /// filter from coefficients read/observed on a device.
    ///
    /// [`to_adau`]: Self::to_adau
    pub fn from_adau(c: [f64; 5]) -> Biquad {
        Biquad { b0: c[0], b1: c[1], a1: -c[2], b2: c[3], a2: -c[4] }
    }

    /// Whether the denominator poles lie inside the unit circle (a realisable, stable IIR section).
    pub fn is_stable(&self) -> bool {
        // Roots of 1 + a1 z^-1 + a2 z^-2 are inside |z|<1  iff  |a2|<1 and |a1| < 1 + a2.
        self.a2.abs() < 1.0 && self.a1.abs() < 1.0 + self.a2
    }

    /// Complex frequency response `H(e^{jw})` at `freq` Hz for sample rate `fs`.
    /// Returns `(re, im)`.
    fn response_complex(&self, freq: f64, fs: f64) -> (f64, f64) {
        let w = 2.0 * PI * freq / fs;
        // z^-1 = e^{-jw}, z^-2 = e^{-2jw}
        let (s1, c1) = (-w).sin_cos();
        let (s2, c2) = (-2.0 * w).sin_cos();
        let num_re = self.b0 + self.b1 * c1 + self.b2 * c2;
        let num_im = self.b1 * s1 + self.b2 * s2;
        let den_re = 1.0 + self.a1 * c1 + self.a2 * c2;
        let den_im = self.a1 * s1 + self.a2 * s2;
        // (num_re + j num_im) / (den_re + j den_im)
        let d = den_re * den_re + den_im * den_im;
        let re = (num_re * den_re + num_im * den_im) / d;
        let im = (num_im * den_re - num_re * den_im) / d;
        (re, im)
    }

    /// Magnitude response in dB at `freq` Hz.
    pub fn response_db(&self, freq: f64, fs: f64) -> f64 {
        let (re, im) = self.response_complex(freq, fs);
        10.0 * (re * re + im * im).log10()
    }

    /// Complex frequency response at `freq` Hz for sample rate `fs`.
    pub fn response(&self, freq: f64, fs: f64) -> Complex {
        let (re, im) = self.response_complex(freq, fs);
        Complex { re, im }
    }

    /// The section as the core runs it: every stored coefficient (`B0, B1, A1, B2, A2`) rounded to
    /// 5.23 as parameter RAM holds it.
    pub fn quantised(&self) -> Biquad {
        let q = |v: f64| crate::Q5_23::from_f64(v).to_f64();
        Biquad::from_adau(self.to_adau().map(q))
    }

    /// The all-pass with this section's poles: `(a2 + a1 z⁻¹ + z⁻²) / (1 + a1 z⁻¹ + a2 z⁻²)`, or
    /// `(a1 + z⁻¹) / (1 + a1 z⁻¹)` for a first-order section (`b2 == a2 == 0`). Unity gain at DC.
    pub fn allpass_of(&self) -> Biquad {
        if is_first_order_section(self) {
            Biquad { b0: self.a1, b1: 1.0, b2: 0.0, a1: self.a1, a2: 0.0 }
        } else {
            Biquad { b0: self.a2, b1: self.a1, b2: 1.0, a1: self.a1, a2: self.a2 }
        }
    }
}

/// A complex number: a frequency response value.
#[derive(Copy, Clone, Debug, PartialEq, Default)]
pub struct Complex {
    pub re: f64,
    pub im: f64,
}

impl Complex {
    /// 0.
    pub const ZERO: Complex = Complex { re: 0.0, im: 0.0 };
    /// 1.
    pub const ONE: Complex = Complex { re: 1.0, im: 0.0 };

    /// `|z|`.
    pub fn abs(self) -> f64 {
        self.re.hypot(self.im)
    }

    /// `20·log10 |z|` (dB).
    pub fn db(self) -> f64 {
        10.0 * (self.re * self.re + self.im * self.im).log10()
    }

    /// The phase, in degrees (−180..=180).
    pub fn phase_deg(self) -> f64 {
        self.im.atan2(self.re).to_degrees()
    }
}

impl core::ops::Add for Complex {
    type Output = Complex;
    fn add(self, o: Complex) -> Complex {
        Complex { re: self.re + o.re, im: self.im + o.im }
    }
}

impl core::ops::Sub for Complex {
    type Output = Complex;
    fn sub(self, o: Complex) -> Complex {
        Complex { re: self.re - o.re, im: self.im - o.im }
    }
}

impl core::ops::Mul for Complex {
    type Output = Complex;
    fn mul(self, o: Complex) -> Complex {
        Complex { re: self.re * o.re - self.im * o.im, im: self.re * o.im + self.im * o.re }
    }
}

impl core::ops::Mul<f64> for Complex {
    type Output = Complex;
    fn mul(self, k: f64) -> Complex {
        Complex { re: self.re * k, im: self.im * k }
    }
}

impl core::iter::Sum for Complex {
    fn sum<I: Iterator<Item = Complex>>(it: I) -> Complex {
        it.fold(Complex::ZERO, |a, b| a + b)
    }
}

/// Complex response of a whole cascade at `freq` Hz.
pub fn cascade_response(cascade: &[Biquad], freq: f64, fs: f64) -> Complex {
    cascade.iter().fold(Complex::ONE, |acc, b| acc * b.response(freq, fs))
}

/// Complex response of a whole cascade at `freq` Hz as the core runs it: every section's
/// coefficients rounded to 5.23 ([`Biquad::quantised`]).
pub fn quantised_cascade_response(cascade: &[Biquad], freq: f64, fs: f64) -> Complex {
    cascade.iter().fold(Complex::ONE, |acc, b| acc * b.quantised().response(freq, fs))
}

/// Low-pass or high-pass selection.
#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Pass {
    Low,
    High,
}

/// A subset of the SigmaStudio crossover families (the 12/24 dB slopes), kept as the shorthand
/// used by [`CrossoverDesign`]. [`CrossoverType`] is the complete set of all 10 families.
#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum FilterType {
    /// Butterworth 2nd order (Q = 1/√2, 12 dB/oct).
    Butterworth2,
    /// Butterworth 4th order (two cascaded biquads, 24 dB/oct).
    Butterworth4,
    /// Linkwitz-Riley 2nd order (two cascaded 1st-order Butterworth, -6 dB at fc).
    LinkwitzRiley2,
    /// Linkwitz-Riley 4th order (two cascaded 2nd-order Butterworth, -6 dB at fc).
    LinkwitzRiley4,
    /// Bessel 2nd order.
    Bessel2,
    /// SigmaStudio "Bessel 24" (two identical Bessel-12 sections).
    Bessel4,
}

impl FilterType {
    /// Number of biquad sections this design produces.
    pub fn num_sections(self) -> usize {
        self.crossover_type().num_sections()
    }

    /// The SigmaStudio crossover dropdown entry this type corresponds to.
    pub fn crossover_type(self) -> CrossoverType {
        match self {
            FilterType::Butterworth2 => CrossoverType::Butterworth12,
            FilterType::Butterworth4 => CrossoverType::Butterworth24,
            FilterType::LinkwitzRiley2 => CrossoverType::LinkwitzRiley12,
            FilterType::LinkwitzRiley4 => CrossoverType::LinkwitzRiley24,
            FilterType::Bessel2 => CrossoverType::Bessel12,
            FilterType::Bessel4 => CrossoverType::Bessel24,
        }
    }
}

/// Design a filter as a cascade of biquad sections: SigmaStudio's own crossover design (see
/// [`crossover_sections`]) at unity gain, so the coefficients match what SigmaStudio writes.
pub fn design(pass: Pass, ftype: FilterType, fc: f64, fs: f64) -> Vec<Biquad> {
    crossover_sections(ftype.crossover_type(), pass, fc, 0.0, fs)
}

/// Convenience: design at the default 48 kHz sample rate.
pub fn design_48k(pass: Pass, ftype: FilterType, fc: f64) -> Vec<Biquad> {
    design(pass, ftype, fc, FS_DEFAULT)
}

/// The crossover filter families in SigmaStudio's crossover band dropdown, in dropdown order. The
/// discriminant is the `type` index of `CrossoverFilterBaseAlg.GetCoeffs` (high-pass adds 10).
///
/// The names follow SigmaStudio, where the number is the slope in dB/octave. Note SigmaStudio's
/// "Bessel 24" is two identical Bessel-12 sections, not a true 4th-order Bessel, and its Bessel
/// sections use the nominal corner frequency (no group-delay normalisation).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum CrossoverType {
    LinkwitzRiley12 = 0,
    LinkwitzRiley24 = 1,
    LinkwitzRiley36 = 2,
    LinkwitzRiley48 = 3,
    Butterworth12 = 4,
    Butterworth18 = 5,
    Butterworth24 = 6,
    Bessel12 = 7,
    Bessel18 = 8,
    Bessel24 = 9,
}

impl CrossoverType {
    /// All types, in SigmaStudio dropdown order.
    pub const ALL: [CrossoverType; 10] = [
        CrossoverType::LinkwitzRiley12,
        CrossoverType::LinkwitzRiley24,
        CrossoverType::LinkwitzRiley36,
        CrossoverType::LinkwitzRiley48,
        CrossoverType::Butterworth12,
        CrossoverType::Butterworth18,
        CrossoverType::Butterworth24,
        CrossoverType::Bessel12,
        CrossoverType::Bessel18,
        CrossoverType::Bessel24,
    ];

    /// SigmaStudio's dropdown index (the low-pass `GetCoeffs` type).
    pub fn index(self) -> u8 {
        self as u8
    }

    pub fn from_index(i: u8) -> Option<CrossoverType> {
        Self::ALL.get(i as usize).copied()
    }

    /// SigmaStudio's dropdown label.
    pub fn label(self) -> &'static str {
        match self {
            CrossoverType::LinkwitzRiley12 => "Linkwitz-Riley 12",
            CrossoverType::LinkwitzRiley24 => "Linkwitz-Riley 24",
            CrossoverType::LinkwitzRiley36 => "Linkwitz-Riley 36",
            CrossoverType::LinkwitzRiley48 => "Linkwitz-Riley 48",
            CrossoverType::Butterworth12 => "Butterworth 12",
            CrossoverType::Butterworth18 => "Butterworth 18",
            CrossoverType::Butterworth24 => "Butterworth 24",
            CrossoverType::Bessel12 => "Bessel 12",
            CrossoverType::Bessel18 => "Bessel 18",
            CrossoverType::Bessel24 => "Bessel 24",
        }
    }

    /// Biquad sections one band edge of this type emits (see [`crossover_sections`]).
    pub fn num_sections(self) -> usize {
        use CrossoverType::*;
        match self {
            Butterworth12 | Bessel12 => 1,
            LinkwitzRiley12 | LinkwitzRiley24 | Butterworth18 | Butterworth24 | Bessel18 | Bessel24 => 2,
            LinkwitzRiley36 | LinkwitzRiley48 => 4,
        }
    }

    /// Whether this is a Linkwitz-Riley type: a Butterworth response twice over, so a low-pass and
    /// a high-pass of this type at one corner add up to an all-pass ([`linkwitz_riley_allpass`]).
    pub fn is_linkwitz_riley(self) -> bool {
        use CrossoverType::*;
        matches!(self, LinkwitzRiley12 | LinkwitzRiley24 | LinkwitzRiley36 | LinkwitzRiley48)
    }

    /// Whether the all-pass of a Linkwitz-Riley split of this type is the low-pass *minus* the
    /// high-pass (Linkwitz-Riley 12 and 36, built on odd-order Butterworths, whose bands are in
    /// opposite phase at the corner) rather than their sum.
    pub fn allpass_is_difference(self) -> bool {
        matches!(self, CrossoverType::LinkwitzRiley12 | CrossoverType::LinkwitzRiley36)
    }
}

/// The all-pass a Linkwitz-Riley split of type `ty` at `freq` adds up to: with the Butterworth
/// denominator `B` its low-pass `1/B²` and high-pass `sⁿ·sⁿ/B²` share, `LP ± HP = B(−s)/B(s)` (sum
/// for an even Butterworth order, difference for odd, [`CrossoverType::allpass_is_difference`]).
/// The bilinear transform keeps the identity, so digitally it is one all-pass section per distinct
/// Butterworth section ([`Biquad::allpass_of`]): the first half of the edge's sections. `None` for
/// any other type.
pub fn linkwitz_riley_allpass(ty: CrossoverType, freq: f64, fs: f64) -> Option<Vec<Biquad>> {
    if !ty.is_linkwitz_riley() {
        return None;
    }
    let s = crossover_sections(ty, Pass::Low, freq, 0.0, fs);
    Some(s[..s.len() / 2].iter().map(Biquad::allpass_of).collect())
}

impl Default for CrossoverType {
    /// SigmaStudio's crossover editor selects "Linkwitz-Riley 24" in every band combo.
    fn default() -> Self {
        CrossoverType::LinkwitzRiley24
    }
}

/// The sections of one crossover band, in param-RAM order — a port of ADICtrls
/// `CrossoverFilterBaseAlg.GetCoeffs` and the `CustomADIControls.FilterMath` designs it calls,
/// reproducing SigmaStudio's floating-point operation order. Verified bit-for-bit against those
/// methods executed from the real assembly (adau-editor-re `testdata/crossover_getcoeffs.txt`).
///
/// `gain_db` scales only the first section, as in SigmaStudio. 1st-order sections have
/// `b2 == a2 == 0` (SigmaStudio then writes 3 coefficients for them instead of 5).
pub fn crossover_sections(ty: CrossoverType, pass: Pass, freq: f64, gain_db: f64, fs: f64) -> Vec<Biquad> {
    use CrossoverType::*;
    let mut gain = gain_db;
    let mut take = move || core::mem::replace(&mut gain, 0.0);
    let bw2 = |g| butterworth2(pass, freq, g, fs);
    let bwn = |order, i, g| butterworth_higher(pass, freq, g, fs, order, i);
    let first = |g| butter_first_order(pass, freq, g, fs);
    let bessel = |g| bessel2(pass, freq, g, fs);
    match ty {
        LinkwitzRiley12 => vec![first(take()), first(take())],
        LinkwitzRiley24 => vec![bw2(take()), bw2(take())],
        LinkwitzRiley36 => vec![bwn(3, 0, take()), first(take()), bwn(3, 0, take()), first(take())],
        LinkwitzRiley48 => vec![bwn(4, 0, take()), bwn(4, 1, take()), bwn(4, 0, take()), bwn(4, 1, take())],
        Butterworth12 => vec![bw2(take())],
        Butterworth18 => vec![bwn(3, 0, take()), first(take())],
        Butterworth24 => vec![bwn(4, 0, take()), bwn(4, 1, take())],
        Bessel12 => vec![bessel(take())],
        Bessel18 => vec![bessel(take()), butter_first_order_filters(pass, freq, take(), fs)],
        Bessel24 => vec![bessel(take()), bessel(take())],
    }
}

/// `FilterMath.ButterWorthLowPass` / `ButterWorthHighPass`.
fn butterworth2(pass: Pass, frequency: f64, gain: f64, fs: f64) -> Biquad {
    sigma_second_order(pass, frequency, gain, fs, 1.0 / 2f64.sqrt())
}

/// `FilterMath.ButterWorth{Low,High}PassHigherOrder`: section `i` of an `order`-th order
/// Butterworth (SigmaStudio emits the high-Q section first).
fn butterworth_higher(pass: Pass, frequency: f64, gain: f64, fs: f64, order: u32, i: u32) -> Biquad {
    let a = PI / order as f64 * (i as f64 + 0.5);
    sigma_second_order(pass, frequency, gain, fs, 1.0 / (2.0 * a.sin()))
}

/// `FilterMath.BesselLowPass` / `BesselHighPass`: Q = 1/√3 at the nominal corner.
fn bessel2(pass: Pass, frequency: f64, gain: f64, fs: f64) -> Biquad {
    sigma_second_order(pass, frequency, gain, fs, 1.0 / 3f64.sqrt())
}

/// The RBJ low/high-pass shared by every SigmaStudio 2nd-order crossover design, written in the
/// same operation order as `FilterMath` so results are bit-identical.
fn sigma_second_order(pass: Pass, frequency: f64, gain: f64, fs: f64, q: f64) -> Biquad {
    let w = PI * 2.0 * frequency / fs;
    let s = w.sin();
    let c = w.cos();
    let alpha = s / (2.0 * q);
    let a0 = 1.0 + alpha;
    let a1 = (0.0 - 2.0 * c) / a0;
    let a2 = (1.0 - alpha) / a0;
    let g = 10f64.powf(gain / 20.0);
    match pass {
        Pass::Low => {
            let b1 = (1.0 - c) / a0 * g;
            let b0 = b1 / 2.0;
            Biquad { b0, b1, b2: b0, a1, a2 }
        }
        Pass::High => {
            let b1 = (0.0 - (1.0 + c)) / a0 * g;
            let b0 = (0.0 - b1) / 2.0;
            Biquad { b0, b1, b2: b0, a1, a2 }
        }
    }
}

/// `FilterMath.ButterFirstOrderFilter` (bilinear 1st-order low/high-pass), as a biquad with
/// `b2 = a2 = 0`.
fn butter_first_order(pass: Pass, frequency: f64, gain: f64, fs: f64) -> Biquad {
    let g = 10f64.powf(gain / 20.0);
    let w = PI * 2.0 * frequency / fs;
    let s = w.sin();
    let c = w.cos();
    let d = s + c + 1.0;
    let a1 = (s - c - 1.0) / d;
    let (b0, b1) = match pass {
        Pass::Low => (g * s / d, g * s / d),
        Pass::High => (g * (1.0 + c) / d, (0.0 - g) * (1.0 + c) / d),
    };
    Biquad { b0, b1, b2: 0.0, a1, a2: 0.0 }
}

/// `FilterMath.ButterFirstOrderFilters` with only filter 1 active (how "Bessel 18" builds its
/// 1st-order section): the product with filter 2's default coefficients (`b0 = 1`, `b1 = a1 = 0`).
/// Kept as the literal product so signed zeros match SigmaStudio.
fn butter_first_order_filters(pass: Pass, frequency: f64, gain: f64, fs: f64) -> Biquad {
    let f1 = butter_first_order(pass, frequency, gain, fs);
    let (f2_b0, f2_b1, f2_a1) = (1.0, 0.0, 0.0);
    Biquad {
        b0: f1.b0 * f2_b0,
        b1: f1.b0 * f2_b1 + f1.b1 * f2_b0,
        b2: f1.b1 * f2_b1,
        a1: f1.a1 + f2_a1,
        a2: f1.a1 * f2_a1,
    }
}

/// Magnitude response in dB of a whole cascade at `freq` Hz.
pub fn response_db(cascade: &[Biquad], freq: f64, fs: f64) -> f64 {
    cascade.iter().map(|b| b.response_db(freq, fs)).sum()
}

// ================================================================================================
// RBJ "Audio EQ Cookbook" biquad design library (2nd-order + 1st-order forms).
//
// These are the standard Robert Bristow-Johnson bilinear-transform biquads used by every graphic /
// parametric EQ. Each constructor returns a [`Biquad`] in transfer-function form (`a0` normalized to
// 1); call [`Biquad::to_adau`] to get the ADAU param-RAM `[B0, B1, A1, B2, A2]` (A negated).
//
// Common intermediates (2nd order):
//   w0 = 2π·f0/fs ;  cos(w0) ;  sin(w0) ;  alpha = sin(w0)/(2Q)
// Peaking / shelving also use A = 10^(gainDb/40) (amplitude, so power gain is A²).
//
// The crossover path uses `sigma_second_order` (SigmaStudio's own LP/HP, bit-exact); the
// constructors here cover the full cookbook and are the ones the graphic-EQ UI calls via
// [`eq_band_biquad`].
// ================================================================================================

impl Biquad {
    /// Normalize a raw `(b0,b1,b2,a0,a1,a2)` by `a0` into transfer-function form.
    fn from_raw(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Biquad {
        Biquad { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0 }
    }

    // ---- 2nd-order RBJ cookbook forms ----

    /// 2nd-order low-pass, corner `f0` (Hz), quality `q`.
    pub fn lowpass(f0: f64, q: f64, fs: f64) -> Biquad {
        let (_w0, cw, sw) = wcs(f0, fs);
        let alpha = sw / (2.0 * q);
        Biquad::from_raw((1.0 - cw) / 2.0, 1.0 - cw, (1.0 - cw) / 2.0, 1.0 + alpha, -2.0 * cw, 1.0 - alpha)
    }

    /// 2nd-order high-pass, corner `f0` (Hz), quality `q`.
    pub fn highpass(f0: f64, q: f64, fs: f64) -> Biquad {
        let (_w0, cw, sw) = wcs(f0, fs);
        let alpha = sw / (2.0 * q);
        Biquad::from_raw((1.0 + cw) / 2.0, -(1.0 + cw), (1.0 + cw) / 2.0, 1.0 + alpha, -2.0 * cw, 1.0 - alpha)
    }

    /// 2nd-order band-pass (constant 0 dB peak gain), center `f0` (Hz), quality `q`.
    pub fn bandpass(f0: f64, q: f64, fs: f64) -> Biquad {
        let (_w0, cw, sw) = wcs(f0, fs);
        let alpha = sw / (2.0 * q);
        Biquad::from_raw(alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cw, 1.0 - alpha)
    }

    /// 2nd-order notch (band-reject), center `f0` (Hz), quality `q`.
    pub fn notch(f0: f64, q: f64, fs: f64) -> Biquad {
        let (_w0, cw, sw) = wcs(f0, fs);
        let alpha = sw / (2.0 * q);
        Biquad::from_raw(1.0, -2.0 * cw, 1.0, 1.0 + alpha, -2.0 * cw, 1.0 - alpha)
    }

    /// 2nd-order all-pass (flat magnitude, phase shaping), center `f0` (Hz), quality `q`.
    pub fn allpass(f0: f64, q: f64, fs: f64) -> Biquad {
        let (_w0, cw, sw) = wcs(f0, fs);
        let alpha = sw / (2.0 * q);
        Biquad::from_raw(1.0 - alpha, -2.0 * cw, 1.0 + alpha, 1.0 + alpha, -2.0 * cw, 1.0 - alpha)
    }

    /// Peaking (bell) EQ: `+gain_db` at center `f0`, bandwidth set by `q`. `gain_db` may be negative
    /// (cut). DC and Nyquist gains are unity.
    pub fn peaking(f0: f64, gain_db: f64, q: f64, fs: f64) -> Biquad {
        let (_w0, cw, sw) = wcs(f0, fs);
        let a = db_to_amp(gain_db);
        let alpha = sw / (2.0 * q);
        Biquad::from_raw(
            1.0 + alpha * a,
            -2.0 * cw,
            1.0 - alpha * a,
            1.0 + alpha / a,
            -2.0 * cw,
            1.0 - alpha / a,
        )
    }

    /// Low-shelf: `gain_db` applied below `f0`, unity above. `q` controls the transition (use
    /// `1/√2` for a Butterworth-like shelf; higher `q` overshoots at the corner).
    pub fn low_shelf(f0: f64, gain_db: f64, q: f64, fs: f64) -> Biquad {
        let (_w0, cw, sw) = wcs(f0, fs);
        let a = db_to_amp(gain_db);
        let alpha = sw / (2.0 * q);
        let tsa = 2.0 * a.sqrt() * alpha;
        let ap1 = a + 1.0;
        let am1 = a - 1.0;
        Biquad::from_raw(
            a * (ap1 - am1 * cw + tsa),
            2.0 * a * (am1 - ap1 * cw),
            a * (ap1 - am1 * cw - tsa),
            ap1 + am1 * cw + tsa,
            -2.0 * (am1 + ap1 * cw),
            ap1 + am1 * cw - tsa,
        )
    }

    /// High-shelf: `gain_db` applied above `f0`, unity below. `q` controls the transition.
    pub fn high_shelf(f0: f64, gain_db: f64, q: f64, fs: f64) -> Biquad {
        let (_w0, cw, sw) = wcs(f0, fs);
        let a = db_to_amp(gain_db);
        let alpha = sw / (2.0 * q);
        let tsa = 2.0 * a.sqrt() * alpha;
        let ap1 = a + 1.0;
        let am1 = a - 1.0;
        Biquad::from_raw(
            a * (ap1 + am1 * cw + tsa),
            -2.0 * a * (am1 + ap1 * cw),
            a * (ap1 + am1 * cw - tsa),
            ap1 - am1 * cw + tsa,
            2.0 * (am1 - ap1 * cw),
            ap1 - am1 * cw - tsa,
        )
    }

    // ---- 1st-order forms (return a biquad with b2 = a2 = 0, 6 dB/oct) ----

    /// 1st-order low-pass, corner `f0` (Hz). `b2 = a2 = 0`.
    pub fn lowpass_first(f0: f64, fs: f64) -> Biquad {
        let k = prewarp(f0, fs);
        let norm = 1.0 / (1.0 + k);
        Biquad { b0: k * norm, b1: k * norm, b2: 0.0, a1: (k - 1.0) * norm, a2: 0.0 }
    }

    /// 1st-order high-pass, corner `f0` (Hz). `b2 = a2 = 0`.
    pub fn highpass_first(f0: f64, fs: f64) -> Biquad {
        let k = prewarp(f0, fs);
        let norm = 1.0 / (1.0 + k);
        Biquad { b0: norm, b1: -norm, b2: 0.0, a1: (k - 1.0) * norm, a2: 0.0 }
    }

    /// 1st-order low-shelf: `gain_db` below `f0`, unity above (6 dB/oct transition). `b2 = a2 = 0`.
    ///
    /// Bilinear transform of the analog prototype `H(s) = (s + g·wc)/(s + wc)` where
    /// `g = 10^(dB/20)` is the DC voltage gain; gives DC gain `g`, Nyquist gain `1`.
    pub fn low_shelf_first(f0: f64, gain_db: f64, fs: f64) -> Biquad {
        let g = db_to_gain(gain_db);
        let k = prewarp(f0, fs);
        Biquad::from_raw(
            1.0 + g * k, // b0
            g * k - 1.0, // b1
            0.0,         // b2
            1.0 + k,     // a0
            k - 1.0,     // a1
            0.0,         // a2
        )
    }

    /// 1st-order high-shelf: `gain_db` above `f0`, unity below (6 dB/oct). `b2 = a2 = 0`.
    ///
    /// Bilinear transform of `H(s) = (g·s + wc)/(s + wc)` with `g = 10^(dB/20)`; gives DC gain `1`,
    /// Nyquist gain `g`.
    pub fn high_shelf_first(f0: f64, gain_db: f64, fs: f64) -> Biquad {
        let g = db_to_gain(gain_db);
        let k = prewarp(f0, fs);
        Biquad::from_raw(
            g + k,   // b0
            k - g,   // b1
            0.0,     // b2
            1.0 + k, // a0
            k - 1.0, // a1
            0.0,     // a2
        )
    }

    /// 1st-order all-pass, corner `f0` (Hz). `b2 = a2 = 0`.
    pub fn allpass_first(f0: f64, fs: f64) -> Biquad {
        let k = prewarp(f0, fs);
        let norm = 1.0 / (1.0 + k);
        // H(z) = (a1 + z^-1)/(1 + a1 z^-1) with a1 = (k-1)/(k+1).
        let c = (k - 1.0) * norm;
        Biquad { b0: c, b1: 1.0, b2: 0.0, a1: c, a2: 0.0 }
    }
}

/// `(w0, cos w0, sin w0)` for center `f0` at sample rate `fs`.
fn wcs(f0: f64, fs: f64) -> (f64, f64, f64) {
    let w0 = 2.0 * PI * f0 / fs;
    (w0, w0.cos(), w0.sin())
}

/// Amplitude gain from decibels: `10^(db/40)` (RBJ convention — `A²` is the shelf/peak gain).
fn db_to_amp(db: f64) -> f64 {
    (10.0_f64).powf(db / 40.0)
}

/// Voltage gain from decibels: `10^(db/20)` (used by the 1st-order shelves, where the shelf's
/// asymptotic magnitude is exactly this gain).
fn db_to_gain(db: f64) -> f64 {
    (10.0_f64).powf(db / 20.0)
}

/// Bilinear-transform pre-warped 1st-order cutoff factor `tan(π f0/fs)`.
fn prewarp(f0: f64, fs: f64) -> f64 {
    (PI * f0 / fs).tan()
}

// ================================================================================================
// Multi-band parametric EQ: a graphic/parametric EQ is N independent bands cascaded on ONE channel.
// The UI describes each band with an [`EqBand`] (type + freq + gain + Q); [`eq_band_biquad`] designs
// its biquad; the whole EQ is a `Vec<Biquad>` fed to [`eq_ir_body`] / [`eq_coeff_layout`].
// ================================================================================================

/// A single parametric-EQ band: the filter type plus its parameters. This is the clean,
/// UI-facing description of one graphic-EQ node; [`eq_band_biquad`] turns it into a [`Biquad`].
///
/// `freq` is Hz; `gain_db` is only meaningful for peaking/shelf types (ignored otherwise); `q`
/// controls bandwidth / shelf slope (ignored by the 1st-order and pure LP/HP-less types that take
/// no Q — see each variant).
#[derive(Copy, Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum EqBand {
    /// Peaking / bell: boost or cut `gain_db` at `freq`, bandwidth from `q`.
    Peaking { freq: f64, gain_db: f64, q: f64 },
    /// Low-shelf (2nd order): `gain_db` below `freq`, transition shaped by `q`.
    LowShelf { freq: f64, gain_db: f64, q: f64 },
    /// High-shelf (2nd order): `gain_db` above `freq`, transition shaped by `q`.
    HighShelf { freq: f64, gain_db: f64, q: f64 },
    /// 2nd-order low-pass at `freq` with `q`.
    LowPass { freq: f64, q: f64 },
    /// 2nd-order high-pass at `freq` with `q`.
    HighPass { freq: f64, q: f64 },
    /// Band-pass (0 dB peak) at `freq` with `q`.
    BandPass { freq: f64, q: f64 },
    /// Notch (band-reject) at `freq` with `q`.
    Notch { freq: f64, q: f64 },
    /// All-pass (2nd order) at `freq` with `q`.
    AllPass { freq: f64, q: f64 },
    /// 1st-order low-shelf: `gain_db` below `freq` (6 dB/oct).
    LowShelfFirst { freq: f64, gain_db: f64 },
    /// 1st-order high-shelf: `gain_db` above `freq` (6 dB/oct).
    HighShelfFirst { freq: f64, gain_db: f64 },
    /// 1st-order low-pass at `freq` (6 dB/oct).
    LowPassFirst { freq: f64 },
    /// 1st-order high-pass at `freq` (6 dB/oct).
    HighPassFirst { freq: f64 },
    /// 1st-order all-pass at `freq`.
    AllPassFirst { freq: f64 },
}

/// Design one EQ band into a [`Biquad`] at sample rate `fs`.
pub fn eq_band_biquad(band: EqBand, fs: f64) -> Biquad {
    match band {
        EqBand::Peaking { freq, gain_db, q } => Biquad::peaking(freq, gain_db, q, fs),
        EqBand::LowShelf { freq, gain_db, q } => Biquad::low_shelf(freq, gain_db, q, fs),
        EqBand::HighShelf { freq, gain_db, q } => Biquad::high_shelf(freq, gain_db, q, fs),
        EqBand::LowPass { freq, q } => Biquad::lowpass(freq, q, fs),
        EqBand::HighPass { freq, q } => Biquad::highpass(freq, q, fs),
        EqBand::BandPass { freq, q } => Biquad::bandpass(freq, q, fs),
        EqBand::Notch { freq, q } => Biquad::notch(freq, q, fs),
        EqBand::AllPass { freq, q } => Biquad::allpass(freq, q, fs),
        EqBand::LowShelfFirst { freq, gain_db } => Biquad::low_shelf_first(freq, gain_db, fs),
        EqBand::HighShelfFirst { freq, gain_db } => Biquad::high_shelf_first(freq, gain_db, fs),
        EqBand::LowPassFirst { freq } => Biquad::lowpass_first(freq, fs),
        EqBand::HighPassFirst { freq } => Biquad::highpass_first(freq, fs),
        EqBand::AllPassFirst { freq } => Biquad::allpass_first(freq, fs),
    }
}

/// Design a whole EQ (a slice of band specs) into a biquad cascade at `fs`.
pub fn eq_design(bands: &[EqBand], fs: f64) -> Vec<Biquad> {
    bands.iter().map(|&b| eq_band_biquad(b, fs)).collect()
}

/// SigmaStudio's own EQ section designs, ported expression-for-expression from
/// `CustomADIControls.FilterMath` as dispatched by `ADICtrls.EQAlg.GetCoef` (the EQ1940 family's
/// coefficient path). Bit-exact against SigmaStudio's own output
/// (adau-editor-re `testdata/eq_getcoeffs.txt`, `tools/eq_getcoeffs/`). Every result is a transfer-function
/// [`Biquad`] (`A1`/`A2` not negated — the cell negates them when writing param RAM).
///
/// `boost_db` is SigmaStudio's "Boost" (the bell/shelf amount) and `gain_db` its "Gain" (a flat level
/// applied to the whole section). Operation order (and `0.0 - x` instead of `-x`) is kept verbatim so
/// results match to the bit. The `*_q` variants and the width conversions are adau-editor additions
/// (SigmaStudio has no Q-parameterised shelf, nor a Q-parameterised General band-pass/stop).
pub mod sigma_eq {
    use super::Biquad;
    use std::f64::consts::PI;

    fn level(gain_db: f64) -> f64 {
        10f64.powf(gain_db / 20.0)
    }

    /// "Parametric" (EQAlg type 0). A 0 dB boost is SigmaStudio's boost-bypass: a pure level.
    pub fn parametric(boost_db: f64, freq: f64, q: f64, gain_db: f64, fs: f64) -> Biquad {
        if boost_db == 0.0 {
            return Biquad { b0: level(gain_db), b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0 };
        }
        let q = if q < 0.01 { 0.01 } else { q };
        let a = 10f64.powf(boost_db / 40.0);
        let w = PI * 2.0 * freq / fs;
        let (s, c) = (w.sin(), w.cos());
        let alpha = s / (2.0 * q);
        let a0 = 1.0 + alpha / a;
        let g = level(gain_db) / a0;
        Biquad {
            a1: (0.0 - 2.0 * c) / a0,
            a2: (1.0 - alpha / a) / a0,
            b0: (1.0 + alpha * a) * g,
            b1: (0.0 - 2.0 * c) * g,
            b2: (1.0 - alpha * a) * g,
        }
    }

    /// SigmaStudio's shelf "width" term `2·√A·α` from the slope `S`.
    fn shelf_width_slope(a: f64, s: f64, slope: f64) -> f64 {
        let slope = if slope == 0.0 { 0.01 } else { slope };
        s * ((a.powf(2.0) + 1.0) / slope - (a - 1.0).powf(2.0)).abs().sqrt()
    }

    /// The same width term from a Q (`α = sin w / 2Q` → `2·√A·α = sin w·√A / Q`).
    fn shelf_width_q(a: f64, s: f64, q: f64) -> f64 {
        let q = if q < 0.01 { 0.01 } else { q };
        s * a.sqrt() / q
    }

    fn low_shelf_core(a: f64, c: f64, k: f64, gain_db: f64) -> Biquad {
        let a0 = a + 1.0 + (a - 1.0) * c + k;
        let g = level(gain_db) / a0;
        Biquad {
            a1: -2.0 * (a - 1.0 + (a + 1.0) * c) / a0,
            a2: (a + 1.0 + (a - 1.0) * c - k) / a0,
            b0: a * (a + 1.0 - (a - 1.0) * c + k) * g,
            b1: 2.0 * a * (a - 1.0 - (a + 1.0) * c) * g,
            b2: a * (a + 1.0 - (a - 1.0) * c - k) * g,
        }
    }

    fn high_shelf_core(a: f64, c: f64, k: f64, gain_db: f64) -> Biquad {
        let a0 = a + 1.0 - (a - 1.0) * c + k;
        let g = level(gain_db) / a0;
        Biquad {
            a1: 2.0 * (a - 1.0 - (a + 1.0) * c) / a0,
            a2: (a + 1.0 - (a - 1.0) * c - k) / a0,
            b0: a * (a + 1.0 + (a - 1.0) * c + k) * g,
            b1: -2.0 * a * (a - 1.0 + (a + 1.0) * c) * g,
            b2: a * (a + 1.0 + (a - 1.0) * c - k) * g,
        }
    }

    fn shelf_trig(boost_db: f64, freq: f64, fs: f64) -> (f64, f64, f64) {
        let a = 10f64.powf(boost_db / 40.0);
        let w = PI * 2.0 * freq / fs;
        (a, w.cos(), w.sin())
    }

    /// "Shelving" low (EQAlg type 1/2, sub-type 0), parameterised by slope `S`.
    pub fn low_shelf(boost_db: f64, freq: f64, slope: f64, gain_db: f64, fs: f64) -> Biquad {
        let (a, c, s) = shelf_trig(boost_db, freq, fs);
        low_shelf_core(a, c, shelf_width_slope(a, s, slope), gain_db)
    }

    /// "Shelving" high (EQAlg type 1/2, sub-type 1), parameterised by slope `S`.
    pub fn high_shelf(boost_db: f64, freq: f64, slope: f64, gain_db: f64, fs: f64) -> Biquad {
        let (a, c, s) = shelf_trig(boost_db, freq, fs);
        high_shelf_core(a, c, shelf_width_slope(a, s, slope), gain_db)
    }

    /// Low shelf parameterised by Q instead of slope (same SigmaStudio formula otherwise).
    pub fn low_shelf_q(boost_db: f64, freq: f64, q: f64, gain_db: f64, fs: f64) -> Biquad {
        let (a, c, s) = shelf_trig(boost_db, freq, fs);
        low_shelf_core(a, c, shelf_width_q(a, s, q), gain_db)
    }

    /// High shelf parameterised by Q instead of slope (same SigmaStudio formula otherwise).
    pub fn high_shelf_q(boost_db: f64, freq: f64, q: f64, gain_db: f64, fs: f64) -> Biquad {
        let (a, c, s) = shelf_trig(boost_db, freq, fs);
        high_shelf_core(a, c, shelf_width_q(a, s, q), gain_db)
    }

    /// Shelf slope `S` → the Q with the same response at this boost (`1/Q² = (A+1/A)(1/S−1)+2`).
    /// `None` if the slope has no real Q equivalent at this boost.
    pub fn shelf_slope_to_q(boost_db: f64, slope: f64) -> Option<f64> {
        let a = 10f64.powf(boost_db / 40.0);
        let inv_q2 = (a + 1.0 / a) * (1.0 / slope - 1.0) + 2.0;
        (inv_q2 > 0.0 && slope > 0.0).then(|| 1.0 / inv_q2.sqrt())
    }

    /// Shelf Q → the slope `S` with the same response at this boost. `None` if there is none
    /// (a Q that low/high has no slope equivalent at this boost).
    pub fn shelf_q_to_slope(boost_db: f64, q: f64) -> Option<f64> {
        let a = 10f64.powf(boost_db / 40.0);
        let inv_s = (1.0 / (q * q) - 2.0) / (a + 1.0 / a) + 1.0;
        (inv_s > 0.0 && q > 0.0).then(|| 1.0 / inv_s)
    }

    fn rbj_q_section(freq: f64, q: f64, fs: f64) -> (f64, f64, f64) {
        let q = if q == 0.0 { 0.01 } else { q };
        let w = PI * 2.0 * freq / fs;
        let (s, c) = (w.sin(), w.cos());
        let alpha = s / (2.0 * q);
        (c, alpha, 1.0 + alpha)
    }

    /// "General" low-pass (EQAlg type 3, sub-type 0).
    pub fn general_low_pass(freq: f64, q: f64, gain_db: f64, fs: f64) -> Biquad {
        let (c, alpha, a0) = rbj_q_section(freq, q, fs);
        let b1 = (1.0 - c) / a0 * level(gain_db);
        Biquad { a1: (0.0 - 2.0 * c) / a0, a2: (1.0 - alpha) / a0, b1, b0: b1 / 2.0, b2: b1 / 2.0 }
    }

    /// "General" high-pass (EQAlg type 3, sub-type 1).
    pub fn general_high_pass(freq: f64, q: f64, gain_db: f64, fs: f64) -> Biquad {
        let (c, alpha, a0) = rbj_q_section(freq, q, fs);
        let b1 = (0.0 - (1.0 + c)) / a0 * level(gain_db);
        let b0 = (0.0 - b1) / 2.0;
        Biquad { a1: (0.0 - 2.0 * c) / a0, a2: (1.0 - alpha) / a0, b1, b0, b2: b0 }
    }

    /// The band-pass/stop half-width `α` from a bandwidth in octaves (SigmaStudio's constant
    /// 0.3465735905 = ln 2 / 2).
    fn alpha_octaves(w: f64, s: f64, bandwidth: f64) -> f64 {
        let bandwidth = if bandwidth == 0.0 { 0.01 } else { bandwidth };
        s * (0.3465735905 * bandwidth * w / s).sinh()
    }

    fn alpha_q(s: f64, q: f64) -> f64 {
        let q = if q < 0.01 { 0.01 } else { q };
        s / (2.0 * q)
    }

    fn band_pass_core(c: f64, alpha: f64, gain_db: f64) -> Biquad {
        let a0 = 1.0 + alpha;
        let b0 = alpha / a0 * level(gain_db);
        Biquad { a1: (0.0 - 2.0 * c) / a0, a2: (1.0 - alpha) / a0, b0, b1: 0.0, b2: 0.0 - b0 }
    }

    fn band_stop_core(c: f64, alpha: f64, gain_db: f64) -> Biquad {
        let a0 = 1.0 + alpha;
        let b0 = level(gain_db) / a0;
        Biquad { a1: (0.0 - 2.0 * c) / a0, a2: (1.0 - alpha) / a0, b0, b1: (0.0 - 2.0 * c) * b0, b2: b0 }
    }

    fn trig(freq: f64, fs: f64) -> (f64, f64, f64) {
        let w = PI * 2.0 * freq / fs;
        (w, w.sin(), w.cos())
    }

    /// "General" band-pass (EQAlg type 3, sub-type 2), bandwidth in octaves.
    pub fn general_band_pass(freq: f64, bandwidth: f64, gain_db: f64, fs: f64) -> Biquad {
        let (w, s, c) = trig(freq, fs);
        band_pass_core(c, alpha_octaves(w, s, bandwidth), gain_db)
    }

    /// "General" band-stop (EQAlg type 3, sub-type 3), bandwidth in octaves.
    pub fn general_band_stop(freq: f64, bandwidth: f64, gain_db: f64, fs: f64) -> Biquad {
        let (w, s, c) = trig(freq, fs);
        band_stop_core(c, alpha_octaves(w, s, bandwidth), gain_db)
    }

    /// General band-pass parameterised by Q instead of octaves.
    pub fn band_pass_q(freq: f64, q: f64, gain_db: f64, fs: f64) -> Biquad {
        let (_, s, c) = trig(freq, fs);
        band_pass_core(c, alpha_q(s, q), gain_db)
    }

    /// General band-stop parameterised by Q instead of octaves.
    pub fn band_stop_q(freq: f64, q: f64, gain_db: f64, fs: f64) -> Biquad {
        let (_, s, c) = trig(freq, fs);
        band_stop_core(c, alpha_q(s, q), gain_db)
    }

    /// Bandwidth in octaves → the equivalent Q at `freq` (`Q = 1 / 2·sinh(ln2/2 · BW · w/sin w)`).
    pub fn octaves_to_q(freq: f64, bandwidth: f64, fs: f64) -> f64 {
        let (w, s, _) = trig(freq, fs);
        1.0 / (2.0 * (0.3465735905 * bandwidth * w / s).sinh())
    }

    /// Q → the equivalent bandwidth in octaves at `freq`.
    pub fn q_to_octaves(freq: f64, q: f64, fs: f64) -> f64 {
        let (w, s, _) = trig(freq, fs);
        (1.0 / (2.0 * q)).asinh() / (0.3465735905 * w / s)
    }

    fn fixed_q_low_pass(freq: f64, q: f64, gain_db: f64, fs: f64) -> Biquad {
        let (_, s, c) = trig(freq, fs);
        let alpha = s / (2.0 * q);
        let a0 = 1.0 + alpha;
        let b1 = (1.0 - c) / a0 * level(gain_db);
        Biquad { a1: (0.0 - 2.0 * c) / a0, a2: (1.0 - alpha) / a0, b1, b0: b1 / 2.0, b2: b1 / 2.0 }
    }

    fn fixed_q_high_pass(freq: f64, q: f64, gain_db: f64, fs: f64) -> Biquad {
        let (_, s, c) = trig(freq, fs);
        let alpha = s / (2.0 * q);
        let a0 = 1.0 + alpha;
        let b1 = (0.0 - (1.0 + c)) / a0 * level(gain_db);
        let b0 = (0.0 - b1) / 2.0;
        Biquad { a1: (0.0 - 2.0 * c) / a0, a2: (1.0 - alpha) / a0, b1, b0, b2: b0 }
    }

    /// Butterworth low-pass (EQAlg type 4, sub-type 2): Q = 1/√2.
    pub fn butterworth_low_pass(freq: f64, gain_db: f64, fs: f64) -> Biquad {
        fixed_q_low_pass(freq, 1.0 / 2f64.sqrt(), gain_db, fs)
    }

    /// Butterworth high-pass (EQAlg type 4, sub-type 3): Q = 1/√2.
    pub fn butterworth_high_pass(freq: f64, gain_db: f64, fs: f64) -> Biquad {
        fixed_q_high_pass(freq, 1.0 / 2f64.sqrt(), gain_db, fs)
    }

    /// Bessel low-pass (EQAlg type 4, sub-type 0): Q = 1/√3.
    pub fn bessel_low_pass(freq: f64, gain_db: f64, fs: f64) -> Biquad {
        fixed_q_low_pass(freq, 1.0 / 3f64.sqrt(), gain_db, fs)
    }

    /// Bessel high-pass (EQAlg type 4, sub-type 1): Q = 1/√3.
    pub fn bessel_high_pass(freq: f64, gain_db: f64, fs: f64) -> Biquad {
        fixed_q_high_pass(freq, 1.0 / 3f64.sqrt(), gain_db, fs)
    }

    /// "All Pass" (EQAlg type 7).
    pub fn all_pass(freq: f64, q: f64, gain_db: f64, fs: f64) -> Biquad {
        let g = level(gain_db);
        let (_, s, c) = trig(freq, fs);
        let alpha = s / (2.0 * q);
        let a0 = 1.0 + alpha;
        Biquad {
            b0: g * (1.0 - alpha) / a0,
            b1: g * (-2.0 * c) / a0,
            b2: g * (1.0 + alpha) / a0,
            a1: -2.0 * c / a0,
            a2: (1.0 - alpha) / a0,
        }
    }

    fn tan_section(freq: f64, q: f64, fs: f64) -> (f64, f64) {
        let w = freq * 2.0 * PI / fs;
        let k = 1.0 / (1.0 + (w / q / 2.0).tan());
        (w, k)
    }

    /// "Peaking" (EQAlg type 9): a 0 dB-peak band-pass from SigmaStudio's tan-based design (not the
    /// boost/cut bell — that's [`parametric`]).
    pub fn peaking_band_pass(freq: f64, q: f64, gain_db: f64, fs: f64) -> Biquad {
        let (w, k) = tan_section(freq, q, fs);
        let g = level(gain_db);
        Biquad { b0: g * (1.0 - k), b1: 0.0, b2: g * (k - 1.0), a1: -2.0 * k * w.cos(), a2: 2.0 * k - 1.0 }
    }

    /// "Notch" (EQAlg type 10), SigmaStudio's tan-based design.
    pub fn notch(freq: f64, q: f64, gain_db: f64, fs: f64) -> Biquad {
        let (w, k) = tan_section(freq, q, fs);
        let g = level(gain_db);
        Biquad {
            b0: g * k,
            b1: g * (-2.0 * k * w.cos()),
            b2: g * k,
            a1: -2.0 * k * w.cos(),
            a2: 2.0 * k - 1.0,
        }
    }
}

/// Generate the multi-band-EQ cell's dynamic IR body: ONE input tap, then `bands.len()` cascaded
/// direct-form-I biquad sections on a SINGLE channel, the last section writing `_out`.
///
/// Modeled on [`crossover_ir_body`] but single-channel with N sections and one output. Reuses the
/// same `biquad_section_ir` helper (EQ1940Single single-precision pattern), so it plugs into the
/// existing `compile::cell_template` pipeline exactly like the crossover body: each section's five
/// coeffs (`B0_{k}, B1_{k}, A1_{k}, B2_{k}, A2_{k}`) are declared in order (matching
/// [`eq_coeff_layout`]), the single `_in` net-links to the producer, and the single `_out`
/// net-links to the consumer.
///
/// An empty `bands` slice yields a unity pass-through (input copied straight to `_out`).
pub fn eq_ir_body(bands: &[Biquad]) -> Vec<String> {
    let mut lines = Vec::new();
    lines.push("START_CELL".to_string());
    lines.push("#define_data _in auto".to_string());
    lines.push("#define_data _out auto".to_string());

    // Declare every section's coeffs first, in param-RAM order (B0,B1,A1,B2,A2 per section).
    for sec in 0..bands.len() {
        for k in ["B0", "B1", "A1", "B2", "A2"] {
            lines.push(format!("#define_spi_coeff {k}_{sec}_@inst @auto_coeff"));
        }
    }

    // Latch the shared input once into an internal slot (single `_in` net reference, like the
    // crossover body) — this is section 0's input.
    lines.push("#define_data eq_in_@inst auto".to_string());
    lines.push("accum0 = 0 + coeff[2_POW_P0]*data[_in];".to_string());
    lines.push("nop".to_string());
    if bands.is_empty() {
        // No sections: pass the latched input straight through to _out.
        lines.push("data[_out] = accum0;".to_string());
        return lines;
    }
    lines.push("data[biquad_in_zm0_S0_@inst] = accum0;".to_string());

    // Cascade the sections; the last one writes `_out`.
    let last = bands.len() - 1;
    for sec in 0..bands.len() {
        biquad_section_ir(&mut lines, sec, sec == last);
    }
    lines
}

/// The ordered coefficient list a multi-band EQ writes to param RAM: `(name, value)` per section
/// in `[B0, B1, A1, B2, A2]` order (values ADAU-form, i.e. `A = -a`, ready for 5.23 encoding).
///
/// Names mirror [`CrossoverDesign::coeff_layout`]: bare suffix `B0_0, B1_0, ...` when `inst` is
/// `None`, or `..._{inst}` when `Some(n)`. Total length is `5 * bands.len()`, matching the
/// `#define_spi_coeff` lines emitted by [`eq_ir_body`].
pub fn eq_coeff_layout(bands: &[Biquad], inst: Option<u32>) -> Vec<(String, f64)> {
    let suffix = |s: &str| match inst {
        Some(n) => format!("{s}_{n}"),
        None => s.to_string(),
    };
    let mut out = Vec::with_capacity(bands.len() * 5);
    for (sec, bq) in bands.iter().enumerate() {
        let a = bq.to_adau(); // [B0, B1, A1, B2, A2]
        out.push((suffix(&format!("B0_{sec}")), a[0]));
        out.push((suffix(&format!("B1_{sec}")), a[1]));
        out.push((suffix(&format!("A1_{sec}")), a[2]));
        out.push((suffix(&format!("B2_{sec}")), a[3]));
        out.push((suffix(&format!("A2_{sec}")), a[4]));
    }
    out
}

// ================================================================================================
// Crossover cell design (CrossoverFilter{2,3}WayAlg{SP,DP})
//
// Reversed from SigmaStudio: the crossover cell's catalog template is only an input-tap stub; the
// biquad sections + coefficients are generated dynamically from the crossover UI (ADICtrls
// `CrossoverFilter{2,3}WayAlg{SP,DP}.get_Code`). Sections are numbered globally across bands
// (LOW, [MID,] HIGH); the section count per band follows the filter type (LR4 = 2, so the reference
// 2-way LR4 has sections 0,1 = LP and 2,3 = HP). The param-RAM coefficient ORDER per section is
// [B0, B1, A1, B2, A2] (A1/A2 = ADAU-stored, negated; B2/A2 omitted for a 1st-order section).
// Preceding the sections is one `LowInvert` coeff (polarity of the low output; +1.0 or −1.0).
// 3-way adds a `HighInvert` coeff and a third output band.
// ================================================================================================

/// Generate the SINGLE-precision crossover body (`CrossoverFilter{2,3}WayAlgSP`). See
/// `crossover_body`; reconstructed from ADICtrls `CrossoverFilter2WayAlgSP.get_Code`.
pub fn crossover_ir_body(x: &Crossover) -> Vec<String> {
    crossover_body(x, false)
}

/// Generate the DOUBLE-precision crossover body (`CrossoverFilter{2,3}WayAlgDP`). See
/// `crossover_body`; byte-exact vs the 2.1 reference program (two 2-way LR4 DP crossovers).
pub fn crossover_ir_body_dp(x: &Crossover) -> Vec<String> {
    crossover_body(x, true)
}

/// A section is emitted as 1st-order (no `B2`/`A2` coeffs, no `zm2` state, no `A2`/`B2` MACs) when
/// both its `b2` and `a2` are exactly zero — SigmaStudio's `A2 == 0 && B2 == 0` test.
fn is_first_order_section(bq: &Biquad) -> bool {
    bq.b2 == 0.0 && bq.a2 == 0.0
}

/// The crossover cell's dynamic IR body, a line-for-line reconstruction of ADICtrls
/// `CrossoverFilter{2,3}WayAlg{SP,DP}.get_Code` (SigmaStudio's behaviour). Lines keep
/// the template placeholders (`@inst`, `_in`, `_out`) so the body goes through the same
/// `compile::cell_template` → `parse_template_lines` → net-link/alloc/assemble path as a catalog cell.
///
/// Shape, per output band (sections numbered globally `0..` across bands, LOW→[MID→]HIGH):
/// * declarations: per section `B0,B1,A1[,B2,A2]` coeffs; for the band's FIRST section an input
///   delay line `biquad_in_zm{2,1,0}_N` (zm2 only for 2nd order); every section an output shift
///   register `biquad_zm{2,1,0}_N`; DP adds the low-word state `biquad_zm{2,1,0}_lo_N`.
/// * an input tap `accum0 = 0 + coeff[T] * data[_in]` (T = `LowInvert` for the LOW band,
///   `HighInvert` for a 3-way HIGH band, else `2_POW_P0`), `nop`, store to `biquad_in_zm0_first`.
/// * per section a direct-form-I MAC: feedback first, then the feed-forward taps. Section `j>0`
///   reads the PREVIOUS section's output shift register as its input (no copy instruction).
///   DP computes the feedback in double precision: `A·y_lo` terms, then
///   `accum0_shiftright23 + A·y_hi` terms; after the `nop`/store it saves the low word with
///   `data[biquad_zm0_lo_N] = accum0_shiftleft23`.
/// * the band's last section also stores to the band's `_out` (between the `zm0` and `lo` stores).
///
/// The SigmaStudio `nop`s are emitted because the ADAU1701 (`IDspSigma100`) is not an
/// `IDspSigmaCode2ndto3rd` part.
fn crossover_body(x: &Crossover, dp: bool) -> Vec<String> {
    let mut lines = vec!["START_CELL".to_string(), "#define_data _in auto".to_string()];
    let bands = x.bands();
    for _ in 0..bands.len() {
        lines.push("#define_data _out auto".to_string());
    }
    crossover_invert_coeffs(x, &mut lines);
    let outs = vec![Some("_out".to_string()); bands.len()];
    let from = vec![None; bands.len()];
    let input = BandInput::Tap("_in".to_string());
    crossover_channel(x.ways, &bands, &from, dp, &input, &outs, "", true, &mut lines);
    lines
}

/// Most channels one multi-channel crossover cell carries (`CellInstance::repeat`).
pub const CROSSOVER_MAX_CHANNELS: u16 = 8;

/// The body of a `channels`-channel crossover cell (2 ≤ `channels` ≤ [`CROSSOVER_MAX_CHANNELS`]):
/// one mono `crossover_body` per channel, all reading the ONE coefficient set declared by
/// channel 0, so the channels share a design and its parameter RAM (SigmaStudio has no such cell;
/// it is the stereo / multi-channel form of its crossover, validated functionally in the
/// simulator). Returns the IR lines and the named-pin layout for `compile::parse_named`: inputs
/// `I{ch}_in` first, then outputs by channel, `O{ch·bands + band}_out` (LOW, MID if 3-way, HIGH per channel).
///
/// Channel 0's state keeps the mono names; channel `c ≥ 1` tags each state name `_c{c}` so every
/// data slot stays unique within the cell. Coefficient names (and so the `spi_map`) are the mono
/// cell's, in the same order, so the design's [`Crossover::coeff_layout`] still fills them.
pub fn crossover_ir_body_channels(x: &Crossover, dp: bool, channels: u16) -> (Vec<String>, String) {
    crossover_channels_body(&parallel_chains(&x.bands(), &[]), Some(x), dp, channels)
}

/// [`crossover_ir_body_channels`] without the per-band input taps: every band's first section reads
/// its channel's input directly as its `x[n]` history, through a shift register declared on the
/// input pin (`#set_shiftreg_len 2`: `biquad_x_zm2_c{ch}`, `biquad_x_zm1_c{ch}`, `I{ch}_in`; length 1
/// without `zm2` when no band starts with a 2nd-order section), the `EQ1940` cells' idiom. So there
/// are no `LowInvert` / `HighInvert` coefficients and no `biquad_in_*` slots: the caller folds each
/// band's polarity into its first section's B coefficients ([`Crossover::coeff_layout_folded`]).
/// Per band and channel this drops SigmaStudio's tap, its `nop` and the store (3 instructions) and
/// the band's 2–3 input words; the band arithmetic is unchanged.
pub fn crossover_ir_body_folded(x: &Crossover, dp: bool, channels: u16) -> (Vec<String>, String) {
    crossover_bands_ir_body_folded(&x.bands(), dp, channels)
}

/// [`crossover_ir_body_folded`] for any list of bands (each a cascade of sections, numbered across
/// the bands in order): the body of a crossover with more bands than SigmaStudio's cells have.
pub fn crossover_bands_ir_body_folded(
    bands: &[Vec<Biquad>],
    dp: bool,
    channels: u16,
) -> (Vec<String>, String) {
    crossover_chains_ir_body(&parallel_chains(bands, &[]), dp, channels)
}

/// One cascade of sections in a folded crossover body ([`crossover_chains_ir_body`]): it reads the
/// channel's input (`from: None`) or the output of an earlier chain (`Some(c)`, `c` below this
/// chain's index), and drives output band `band` when it has one (a chain without a band only feeds
/// later chains). `sign` (±1) is the polarity folded into its first section's B coefficients.
///
/// A parallel crossover is one chain per band, each reading the input ([`parallel_chains`]); a
/// chained one splits the high side of each split again, so a high-pass runs once for every band
/// above it.
#[derive(Clone, Debug, PartialEq)]
pub struct XoChain {
    /// The sections, in order (gain on the first, as the design puts it).
    pub sections: Vec<Biquad>,
    /// The input: the channel's (`None`) or chain `c`'s output (`Some(c)`).
    pub from: Option<usize>,
    /// The output band this chain drives, if any.
    pub band: Option<usize>,
    /// Polarity (±1) folded into the first section's B coefficients.
    pub sign: f64,
}

/// The chains of a parallel crossover: band `b` is chain `b`, reading the input, with polarity
/// `signs[b]` (missing = +1).
pub fn parallel_chains(bands: &[Vec<Biquad>], signs: &[f64]) -> Vec<XoChain> {
    bands
        .iter()
        .enumerate()
        .map(|(b, s)| XoChain {
            sections: s.clone(),
            from: None,
            band: Some(b),
            sign: signs.get(b).copied().unwrap_or(1.0),
        })
        .collect()
}

/// The number of output bands `chains` drive (one past the highest band).
fn chain_band_count(chains: &[XoChain]) -> usize {
    chains.iter().filter_map(|c| c.band).max().map_or(0, |b| b + 1)
}

/// [`crossover_bands_ir_body_folded`] for any chain graph ([`XoChain`]): chains are emitted in
/// order, sections numbered across them, and a chain reading another reads that chain's last
/// section's output history directly (as a band's next section does), so a shared high-pass is
/// computed once. Outputs are `O{ch·bands + band}_out` as for parallel bands.
pub fn crossover_chains_ir_body(chains: &[XoChain], dp: bool, channels: u16) -> (Vec<String>, String) {
    crossover_channels_body(chains, None, dp, channels)
}

/// Every output band's complex response at `freq` Hz for `chains` as the core runs them: each
/// section's coefficients rounded to 5.23 (with the polarity folded in), a chain's response the
/// product of its input's and its own sections'.
pub fn crossover_chain_responses(chains: &[XoChain], freq: f64, fs: f64) -> Vec<Complex> {
    let mut at: Vec<Complex> = Vec::with_capacity(chains.len());
    let mut bands = vec![Complex::ZERO; chain_band_count(chains)];
    for (c, chain) in chains.iter().enumerate() {
        let input = chain.from.filter(|&f| f < c).map_or(Complex::ONE, |f| at[f]);
        let h = signed_sections(chain).iter().fold(input, |acc, s| acc * s.quantised().response(freq, fs));
        if let Some(b) = chain.band {
            bands[b] = h;
        }
        at.push(h);
    }
    bands
}

/// A chain's sections with its polarity multiplied into the first section's B coefficients.
fn signed_sections(chain: &XoChain) -> Vec<Biquad> {
    let mut s = chain.sections.clone();
    if let Some(first) = s.first_mut() {
        first.b0 *= chain.sign;
        first.b1 *= chain.sign;
        first.b2 *= chain.sign;
    }
    s
}

/// The channels body: SigmaStudio's tapped bands for crossover `tapped` (`chains` are then its
/// parallel bands), else (`None`) the folded chains reading the input history directly.
fn crossover_channels_body(
    chains: &[XoChain],
    tapped: Option<&Crossover>,
    dp: bool,
    channels: u16,
) -> (Vec<String>, String) {
    let direct = tapped.is_none();
    let nb = chain_band_count(chains);
    let ch_n = channels as usize;
    let bands: Vec<Vec<Biquad>> = chains.iter().map(|c| c.sections.clone()).collect();
    let from: Vec<Option<usize>> = chains.iter().map(|c| c.from).collect();
    // The input history the first sections read: zm2 only if some chain reading it starts 2nd
    // order.
    let zm2 = chains
        .iter()
        .any(|c| c.from.is_none() && c.sections.first().is_some_and(|s| !is_first_order_section(s)));
    let mut lines = vec!["START_CELL".to_string()];
    let mut layout: Vec<String> = Vec::new();
    for ch in 0..ch_n {
        if direct {
            lines.push(format!("#set_shiftreg_len {}", if zm2 { 2 } else { 1 }));
            if zm2 {
                lines.push(format!("#define_data biquad_x_zm2_c{ch}_@inst auto"));
            }
            lines.push(format!("#define_data biquad_x_zm1_c{ch}_@inst auto"));
            lines.push(format!("#define_data I{ch}_in auto"));
            lines.push("#end_set_shiftreg".to_string());
        } else {
            lines.push(format!("#define_data I{ch}_in auto"));
        }
        layout.push(format!("I{ch}"));
    }
    for o in 0..ch_n * nb {
        lines.push(format!("#define_data O{o}_out auto"));
        layout.push(format!("O{o}"));
    }
    if let Some(x) = tapped {
        crossover_invert_coeffs(x, &mut lines);
    }
    let ways = tapped.map_or(Ways::Two, |x| x.ways);
    for ch in 0..ch_n {
        let outs: Vec<Option<String>> =
            chains.iter().map(|c| c.band.map(|b| format!("O{}_out", ch * nb + b))).collect();
        let tag = if ch == 0 { String::new() } else { format!("_c{ch}") };
        let input = if direct {
            BandInput::Direct([
                format!("I{ch}_in"),
                format!("biquad_x_zm1_c{ch}_@inst"),
                format!("biquad_x_zm2_c{ch}_@inst"),
            ])
        } else {
            BandInput::Tap(format!("I{ch}_in"))
        };
        crossover_channel(ways, &bands, &from, dp, &input, &outs, &tag, ch == 0, &mut lines);
    }
    (lines, layout.join(" "))
}

/// The polarity coefficients every crossover declares ahead of its sections.
fn crossover_invert_coeffs(x: &Crossover, lines: &mut Vec<String>) {
    lines.push("#define_spi_coeff LowInvert_@inst @auto_coeff".to_string());
    if x.ways == Ways::Three {
        lines.push("#define_spi_coeff HighInvert_@inst @auto_coeff".to_string());
    }
}

/// Where a crossover channel's bands take their input from.
enum BandInput {
    /// SigmaStudio's code: every band copies the input (`_in` or a named pin) through its polarity
    /// tap into its own input history (`biquad_in_zm*`).
    Tap(String),
    /// The first sections read this `[x0, x1, x2]` input history directly (no tap).
    Direct([String; 3]),
}

/// One channel of a crossover body (see [`crossover_body`]): band (chain) `b` reads `input`, or
/// chain `from[b]`'s output history, and writes `outs[b]` when it has one; state is named with
/// `tag` after the section number, and the section coefficients are declared only when `coeffs`
/// (the first channel; the others read the same ones). `ways` picks the polarity taps of a tapped
/// input.
#[allow(clippy::too_many_arguments)]
fn crossover_channel(
    ways: Ways,
    bands: &[Vec<Biquad>],
    from: &[Option<usize>],
    dp: bool,
    input: &BandInput,
    outs: &[Option<String>],
    tag: &str,
    coeffs: bool,
    lines: &mut Vec<String>,
) {
    // Each chain's last section, whose output history a later chain reads.
    let last: Vec<usize> = bands
        .iter()
        .scan(0usize, |n, b| {
            *n += b.len();
            Some(n.saturating_sub(1))
        })
        .collect();
    let mut num = 0usize;
    for (band_i, band) in bands.iter().enumerate() {
        let first = num;
        for (i, bq) in band.iter().enumerate() {
            let fo = is_first_order_section(bq);
            if coeffs {
                for k in ["B0", "B1", "A1"] {
                    lines.push(format!("#define_spi_coeff {k}_{num}_@inst @auto_coeff"));
                }
                if !fo {
                    for k in ["B2", "A2"] {
                        lines.push(format!("#define_spi_coeff {k}_{num}_@inst @auto_coeff"));
                    }
                }
            }
            if i == 0 && from[band_i].is_none() && matches!(input, BandInput::Tap(_)) {
                if !fo {
                    lines.push(format!("#define_data biquad_in_zm2_{num}{tag}_@inst auto"));
                }
                lines.push(format!("#define_data biquad_in_zm1_{num}{tag}_@inst auto"));
                lines.push(format!("#define_data biquad_in_zm0_{num}{tag}_@inst auto"));
            }
            lines.push("#set_shiftreg_len 2".to_string());
            for z in [2, 1, 0] {
                lines.push(format!("#define_data biquad_zm{z}_{num}{tag}_@inst auto"));
            }
            lines.push("#end_set_shiftreg".to_string());
            if dp {
                if !fo {
                    lines.push(format!("#define_data biquad_zm2_lo_{num}{tag}_@inst auto"));
                }
                lines.push(format!("#define_data biquad_zm1_lo_{num}{tag}_@inst auto"));
                lines.push(format!("#define_data biquad_zm0_lo_{num}{tag}_@inst auto"));
            }
            num += 1;
        }

        if let (BandInput::Tap(input), None) = (input, from[band_i]) {
            let tap = match (ways, band_i) {
                (_, 0) => "LowInvert_@inst",
                (Ways::Three, 2) => "HighInvert_@inst",
                _ => "2_POW_P0",
            };
            lines.push(format!("accum0 = 0 + coeff[{tap}] * data[{input}];"));
            lines.push("nop".to_string());
            lines.push(format!("data[biquad_in_zm0_{first}{tag}_@inst] = accum0"));
        }

        for (j, bq) in band.iter().enumerate() {
            let fo = is_first_order_section(bq);
            let n = first + j;
            if dp {
                lines.push(format!("accum0 = 0 + coeff[A1_{n}_@inst] * data[biquad_zm1_lo_{n}{tag}_@inst];"));
                if !fo {
                    lines.push(format!(
                        "accum0 = accum0 + coeff[A2_{n}_@inst] * data[biquad_zm2_lo_{n}{tag}_@inst];"
                    ));
                }
                lines.push(format!(
                    "accum0 = accum0_shiftright23 + coeff[A1_{n}_@inst] * data[biquad_zm1_{n}{tag}_@inst];"
                ));
            } else {
                lines.push(format!("accum0 = 0 + coeff[A1_{n}_@inst] * data[biquad_zm1_{n}{tag}_@inst];"));
            }
            if !fo {
                lines.push(format!(
                    "accum0 = accum0 + coeff[A2_{n}_@inst] * data[biquad_zm2_{n}{tag}_@inst];"
                ));
            }
            let [x0, x1, x2] = match (j, input, from[band_i]) {
                (0, _, Some(c)) => [0, 1, 2].map(|z| format!("biquad_zm{z}_{}{tag}_@inst", last[c])),
                (0, BandInput::Direct(h), None) => h.clone(),
                (0, BandInput::Tap(_), None) => [0, 1, 2].map(|z| format!("biquad_in_zm{z}_{n}{tag}_@inst")),
                _ => [0, 1, 2].map(|z| format!("biquad_zm{z}_{}{tag}_@inst", n - 1)),
            };
            lines.push(format!("accum0 = accum0 + coeff[B0_{n}_@inst]*data[{x0}];"));
            lines.push(format!("accum0 = accum0 + coeff[B1_{n}_@inst]*data[{x1}];"));
            if !fo {
                lines.push(format!("accum0 = accum0 + coeff[B2_{n}_@inst]*data[{x2}];"));
            }
            lines.push("nop".to_string());
            lines.push(format!("data[biquad_zm0_{n}{tag}_@inst] = accum0;"));
            if let (true, Some(out)) = (j == band.len() - 1, &outs[band_i]) {
                lines.push(format!("data[{out}] = accum0;"));
            }
            if dp {
                lines.push(format!("data[biquad_zm0_lo_{n}{tag}_@inst] = accum0_shiftleft23;"));
            }
        }
    }
}

/// Append one biquad section's IR (state delay lines + a direct-form-I MAC block) using the
/// EQ1940Single single-precision body pattern, with a per-section tag `S{sec}` to keep data names
/// unique. The section's coeffs (`B0_{sec}` … `A2_{sec}`) must already be declared by the caller.
///
/// Convention: this section's input sample `x[n]` lives in `biquad_in_zm0_S{sec}` (written by the
/// input tap for section 0 of a band, or by the previous section's output store). The result
/// `y[n]` is written to `biquad_out_zm0_S{sec}`, and ALSO forwarded to the next section's input
/// slot `biquad_in_zm0_S{sec+1}` — or, for the last section in a band, to the band's `_out`.
fn biquad_section_ir(lines: &mut Vec<String>, sec: usize, last_in_band: bool) {
    // State delay lines (unique per section via the `S{sec}` tag).
    lines.push("#set_shiftreg_len 2".to_string());
    lines.push(format!("#define_data biquad_in_zm2_S{sec}_@inst auto"));
    lines.push(format!("#define_data biquad_in_zm1_S{sec}_@inst auto"));
    lines.push(format!("#define_data biquad_in_zm0_S{sec}_@inst auto"));
    lines.push("#end_set_shiftreg".to_string());
    lines.push("#set_shiftreg_len 2".to_string());
    lines.push(format!("#define_data biquad_out_zm2_S{sec}_@inst auto"));
    lines.push(format!("#define_data biquad_out_zm1_S{sec}_@inst auto"));
    lines.push(format!("#define_data biquad_out_zm0_S{sec}_@inst auto"));
    lines.push("#end_set_shiftreg".to_string());
    // Direct-form-I MAC block (mirrors EQ1940Single, single precision).
    // y = A1*y1 + A2*y2 + B0*x0 + B1*x1 + B2*x2  (A already ADAU-negated).
    lines.push(format!("accum0 = 0 + coeff[A1_{sec}_@inst]*data[biquad_out_zm1_S{sec}_@inst];"));
    lines.push(format!("accum0 = accum0 + coeff[A2_{sec}_@inst]*data[biquad_out_zm2_S{sec}_@inst];"));
    lines.push(format!("accum0 = accum0 + coeff[B0_{sec}_@inst]*data[biquad_in_zm0_S{sec}_@inst];"));
    lines.push(format!("accum0 = accum0 + coeff[B1_{sec}_@inst]*data[biquad_in_zm1_S{sec}_@inst];"));
    lines.push(format!("accum0 = accum0 + coeff[B2_{sec}_@inst]*data[biquad_in_zm2_S{sec}_@inst];"));
    lines.push("nop".to_string());
    lines.push(format!("data[biquad_out_zm0_S{sec}_@inst] = accum0;"));
    // Forward this section's output to the next stage's input (or the band output).
    if last_in_band {
        lines.push("data[_out] = accum0;".to_string());
    } else {
        lines.push(format!("data[biquad_in_zm0_S{}_@inst] = accum0;", sec + 1));
    }
}

/// A crossover band's polarity (SigmaStudio "Invert" checkbox).
#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Polarity {
    Normal,
    Inverted,
}
impl Polarity {
    pub fn sign(self) -> f64 {
        match self {
            Polarity::Normal => 1.0,
            Polarity::Inverted => -1.0,
        }
    }
}

/// Number of output ways.
#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Ways {
    Two,
    Three,
}

/// One filter edge of a crossover band: SigmaStudio's band dropdown type + corner frequency.
#[derive(Copy, Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CrossoverEdge {
    pub ty: CrossoverType,
    /// Corner frequency, Hz.
    pub freq: f64,
}

impl CrossoverEdge {
    pub fn new(ty: CrossoverType, freq: f64) -> CrossoverEdge {
        CrossoverEdge { ty, freq }
    }
}

/// A crossover exactly as SigmaStudio's `CrossoverFilter{2,3}WayAlg{SP,DP}` stores it
/// (`ReceiveData`): every band edge has its own type and corner, every band its own gain.
///
/// * LOW band: low-pass `low`, gain `low_gain_db`, `low_invert` (the `LowInvert` coeff).
/// * HIGH band: high-pass `high`, gain `high_gain_db`.
/// * 3-way MID band: high-pass `mid_low` followed by low-pass `mid_high`; `mid_gain_db` applies to
///   the high-pass edge only (SigmaStudio passes gain 0 for the low-pass edge).
/// * `high_invert` is the 3-way `HighInvert` coeff; a 2-way cell has no such coeff (SigmaStudio's
///   2-way `ReceiveHiInvert` does nothing), so it is ignored there.
///
/// The `mid_*` fields are ignored for a 2-way crossover. Each band's gain scales its first section
/// only, as in SigmaStudio.
#[derive(Copy, Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Crossover {
    pub ways: Ways,
    pub low: CrossoverEdge,
    pub low_gain_db: f64,
    pub low_invert: bool,
    pub mid_low: CrossoverEdge,
    pub mid_high: CrossoverEdge,
    pub mid_gain_db: f64,
    pub high: CrossoverEdge,
    pub high_gain_db: f64,
    pub high_invert: bool,
    pub fs: f64,
}

impl Crossover {
    /// A 2-way crossover: both bands of type `ty`, split at `freq`.
    pub fn two_way(ty: CrossoverType, freq: f64, fs: f64) -> Crossover {
        Crossover { ways: Ways::Two, ..Crossover::three_way(ty, freq, freq, fs) }
    }

    /// A 3-way crossover: every edge of type `ty`, LOW/MID split at `f_low`, MID/HIGH at `f_high`.
    pub fn three_way(ty: CrossoverType, f_low: f64, f_high: f64, fs: f64) -> Crossover {
        Crossover {
            ways: Ways::Three,
            low: CrossoverEdge::new(ty, f_low),
            low_gain_db: 0.0,
            low_invert: false,
            mid_low: CrossoverEdge::new(ty, f_low),
            mid_high: CrossoverEdge::new(ty, f_high),
            mid_gain_db: 0.0,
            high: CrossoverEdge::new(ty, f_high),
            high_gain_db: 0.0,
            high_invert: false,
            fs,
        }
    }

    /// Number of output bands (2 or 3).
    pub fn band_count(&self) -> usize {
        match self.ways {
            Ways::Two => 2,
            Ways::Three => 3,
        }
    }

    /// The biquad cascade for each output band, in band order (LOW, HIGH for 2-way; LOW, MID,
    /// HIGH for 3-way) — SigmaStudio's `writeFilterData` order.
    pub fn bands(&self) -> Vec<Vec<Biquad>> {
        let edge = |e: CrossoverEdge, pass, gain| crossover_sections(e.ty, pass, e.freq, gain, self.fs);
        let low = edge(self.low, Pass::Low, self.low_gain_db);
        let high = edge(self.high, Pass::High, self.high_gain_db);
        match self.ways {
            Ways::Two => vec![low, high],
            Ways::Three => {
                let mut mid = edge(self.mid_low, Pass::High, self.mid_gain_db);
                mid.extend(edge(self.mid_high, Pass::Low, 0.0));
                vec![low, mid, high]
            }
        }
    }

    /// Magnitude response of output band `band` (0 = LOW, last = HIGH) at `freq` Hz, in dB.
    /// Polarity does not affect magnitude.
    pub fn band_response_db(&self, band: usize, freq: f64) -> f64 {
        response_db(&self.bands()[band], freq, self.fs)
    }

    /// Every output band's complex response at `freq` Hz as the cell runs it (5.23 coefficients,
    /// band gain and polarity: `LowInvert`, and `HighInvert` on a 3-way), LOW first.
    pub fn band_responses(&self, freq: f64) -> Vec<Complex> {
        let sign = |inverted: bool| if inverted { -1.0 } else { 1.0 };
        let signs = match self.ways {
            Ways::Two => vec![sign(self.low_invert), 1.0],
            Ways::Three => vec![sign(self.low_invert), 1.0, sign(self.high_invert)],
        };
        crossover_chain_responses(&parallel_chains(&self.bands(), &signs), freq, self.fs)
    }

    /// The complete ordered coefficient list as written to param RAM, matching the SigmaStudio
    /// `spi_map` naming/order: `LowInvert` [, `HighInvert`], then every section's
    /// `B0_n, B1_n, A1_n [, B2_n, A2_n]` with `n` counted across bands (LOW, MID, HIGH). A 1st-order
    /// section (b2 == a2 == 0) has no B2/A2 coeffs, as in SigmaStudio's `writeFilterData`.
    ///
    /// `inst` is the schematic-instance number appended by SigmaStudio (e.g. `_74`); pass `None`
    /// to omit the suffix.
    pub fn coeff_layout(&self, inst: Option<u32>) -> Vec<(String, f64)> {
        let suffix = |s: &str| match inst {
            Some(n) => format!("{s}_{n}"),
            None => s.to_string(),
        };
        let sign = |inverted: bool| if inverted { -1.0 } else { 1.0 };
        let mut out = vec![(suffix("LowInvert"), sign(self.low_invert))];
        if self.ways == Ways::Three {
            out.push((suffix("HighInvert"), sign(self.high_invert)));
        }
        let mut sec = 0usize;
        for band in self.bands() {
            for bq in band {
                let a = bq.to_adau(); // [B0, B1, A1, B2, A2]
                out.push((suffix(&format!("B0_{sec}")), a[0]));
                out.push((suffix(&format!("B1_{sec}")), a[1]));
                out.push((suffix(&format!("A1_{sec}")), a[2]));
                if !is_first_order_section(&bq) {
                    out.push((suffix(&format!("B2_{sec}")), a[3]));
                    out.push((suffix(&format!("A2_{sec}")), a[4]));
                }
                sec += 1;
            }
        }
        out
    }
}

impl Crossover {
    /// The coefficients of [`crossover_ir_body_folded`], in its declaration order:
    /// [`Crossover::coeff_layout`] without `LowInvert` / `HighInvert`, with band `b`'s polarity
    /// `signs[b]` (±1; missing = +1) multiplied into its first section's `B0`, `B1` (and `B2`).
    ///
    /// Exact: the 5.23 encoder rounds half away from zero, so a negated value encodes to exactly the
    /// negated word, and the core's products are exact, so `(−B)·x` adds exactly what SigmaStudio's
    /// `B·(−x)` does. The one input SigmaStudio's tap cannot negate is the most negative word
    /// (−16.0, which its store saturates to +16 − 2⁻²³); the folded form uses the exact value there.
    pub fn coeff_layout_folded(&self, signs: &[f64]) -> Vec<(String, f64)> {
        crossover_coeff_layout_folded(&self.bands(), signs)
    }
}

/// [`Crossover::coeff_layout_folded`] for any list of bands ([`crossover_bands_ir_body_folded`]).
pub fn crossover_coeff_layout_folded(bands: &[Vec<Biquad>], signs: &[f64]) -> Vec<(String, f64)> {
    crossover_chains_coeff_layout(&parallel_chains(bands, signs))
}

/// The coefficients of [`crossover_chains_ir_body`], in its declaration order: every chain's
/// sections `B0_n, B1_n, A1_n [, B2_n, A2_n]`, numbered across the chains, each chain's polarity
/// multiplied into its first section's B coefficients (exact, see
/// [`Crossover::coeff_layout_folded`]).
pub fn crossover_chains_coeff_layout(chains: &[XoChain]) -> Vec<(String, f64)> {
    let mut out = Vec::new();
    let mut sec = 0usize;
    for chain in chains {
        let sign = chain.sign;
        for (j, bq) in chain.sections.iter().enumerate() {
            let a = bq.to_adau(); // [B0, B1, A1, B2, A2]
            let g = if j == 0 { sign } else { 1.0 };
            out.push((format!("B0_{sec}"), g * a[0]));
            out.push((format!("B1_{sec}"), g * a[1]));
            out.push((format!("A1_{sec}"), a[2]));
            if !is_first_order_section(bq) {
                out.push((format!("B2_{sec}"), g * a[3]));
                out.push((format!("A2_{sec}"), a[4]));
            }
            sec += 1;
        }
    }
    out
}

impl From<CrossoverDesign> for Crossover {
    fn from(d: CrossoverDesign) -> Crossover {
        let ty = d.ftype.crossover_type();
        let x = match d.ways {
            Ways::Two => Crossover::two_way(ty, d.fc_low, d.fs),
            Ways::Three => Crossover::three_way(ty, d.fc_low, d.fc_high, d.fs),
        };
        Crossover {
            low_invert: d.low_polarity == Polarity::Inverted,
            high_invert: d.high_polarity == Polarity::Inverted,
            ..x
        }
    }
}

/// Shorthand for a crossover whose edges all share one [`FilterType`] and whose bands are at unity
/// gain; converts into the full per-band [`Crossover`].
///
/// * 2-way: split at `fc_low` into LOW (low-pass) and HIGH (high-pass).
/// * 3-way: LOW (low-pass @ fc_low), MID (band-pass = high-pass @ fc_low then low-pass @ fc_high),
///   HIGH (high-pass @ fc_high).
#[derive(Copy, Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct CrossoverDesign {
    pub ways: Ways,
    pub ftype: FilterType,
    /// Lower corner (2-way split; 3-way low/mid split), Hz.
    pub fc_low: f64,
    /// Upper corner (3-way mid/high split), Hz. Ignored for 2-way.
    pub fc_high: f64,
    pub low_polarity: Polarity,
    /// Only used for 3-way.
    pub high_polarity: Polarity,
    pub fs: f64,
}

impl CrossoverDesign {
    /// A 2-way Linkwitz-Riley 4th-order crossover — the SigmaStudio default, matching the 2.1
    /// reference board when `fc_low = 150.0`, `fs = 48000.0`.
    pub fn two_way_lr4(fc: f64, fs: f64) -> CrossoverDesign {
        CrossoverDesign {
            ways: Ways::Two,
            ftype: FilterType::LinkwitzRiley4,
            fc_low: fc,
            fc_high: 0.0,
            low_polarity: Polarity::Normal,
            high_polarity: Polarity::Normal,
            fs,
        }
    }

    /// See [`Crossover::bands`].
    pub fn bands(&self) -> Vec<Vec<Biquad>> {
        Crossover::from(*self).bands()
    }

    /// See [`Crossover::coeff_layout`].
    pub fn coeff_layout(&self, inst: Option<u32>) -> Vec<(String, f64)> {
        Crossover::from(*self).coeff_layout(inst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f64, b: f64, tol: f64, what: &str) {
        assert!((a - b).abs() < tol, "{what}: {a} vs {b} (tol {tol})");
    }

    #[test]
    fn butterworth2_dc_gain_unity_lp() {
        let c = design_48k(Pass::Low, FilterType::Butterworth2, 1000.0);
        approx(response_db(&c, 1.0, FS_DEFAULT), 0.0, 1e-6, "LP DC gain");
    }

    #[test]
    fn butterworth2_corner_is_minus_3db() {
        let fc = 1000.0;
        let c = design_48k(Pass::Low, FilterType::Butterworth2, fc);
        approx(response_db(&c, fc, FS_DEFAULT), -3.0103, 0.02, "BW2 corner");
    }

    #[test]
    fn linkwitz_riley4_corner_is_minus_6db() {
        // LR is defined so LP and HP are each −6 dB at the corner (and sum flat).
        let fc = 1000.0;
        let lp = design_48k(Pass::Low, FilterType::LinkwitzRiley4, fc);
        let hp = design_48k(Pass::High, FilterType::LinkwitzRiley4, fc);
        approx(response_db(&lp, fc, FS_DEFAULT), -6.0206, 0.05, "LR4 LP corner");
        approx(response_db(&hp, fc, FS_DEFAULT), -6.0206, 0.05, "LR4 HP corner");
    }

    #[test]
    fn butterworth2_rolloff_slope_12db_per_octave() {
        // Keep test frequencies well below Nyquist (24 kHz) so bilinear warping
        // near Nyquist doesn't steepen the measured slope.
        let fc = 100.0;
        let c = design_48k(Pass::Low, FilterType::Butterworth2, fc);
        // Well above corner: each octave should drop ~12 dB (2nd order).
        let a = response_db(&c, 800.0, FS_DEFAULT);
        let b = response_db(&c, 1600.0, FS_DEFAULT);
        approx(a - b, 12.0, 0.3, "BW2 octave slope");
    }

    #[test]
    fn butterworth4_rolloff_slope_24db_per_octave() {
        let fc = 500.0;
        let c = design_48k(Pass::Low, FilterType::Butterworth4, fc);
        let a = response_db(&c, 2000.0, FS_DEFAULT);
        let b = response_db(&c, 4000.0, FS_DEFAULT);
        approx(a - b, 24.0, 1.0, "BW4 octave slope");
    }

    #[test]
    fn highpass_dc_is_deeply_attenuated() {
        let c = design_48k(Pass::High, FilterType::Butterworth2, 1000.0);
        assert!(response_db(&c, 1.0, FS_DEFAULT) < -80.0, "HP should kill DC");
    }

    #[test]
    fn first_order_slope_6db_per_octave() {
        let fc = 100.0;
        let c = [butter_first_order(Pass::Low, fc, 0.0, FS_DEFAULT)];
        let a = response_db(&c, 800.0, FS_DEFAULT);
        let b = response_db(&c, 1600.0, FS_DEFAULT);
        approx(a - b, 6.0, 0.3, "1st-order octave slope");
    }

    /// Every section of every SigmaStudio crossover type (all 10 families × low/high-pass, several
    /// corners, band gains and sample rates) against SigmaStudio's own `GetCoeffs`, executed from the
    /// real assembly — see the header of adau-editor-re `testdata/crossover_getcoeffs.txt`.
    #[test]
    #[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
    fn crossover_sections_match_sigmastudio_getcoeffs() {
        use crate::fixed::Q5_23;
        let reference = crate::re_testdata::read_string("crossover_getcoeffs.txt");
        // The reference was produced on glibc, whose libm Rust also uses on linux-gnu, so there the
        // port must be bit-identical. Elsewhere libm may differ in the last bits.
        let exact = cfg!(all(target_os = "linux", target_env = "gnu"));
        let ulps = |a: f64, b: f64| (a.to_bits() as i64).wrapping_sub(b.to_bits() as i64).unsigned_abs();

        // ((type, freq, gain, fs), sections)
        type Case = ((u8, f64, f64, f64), Vec<[f64; 5]>);
        let mut cases: Vec<Case> = Vec::new();
        for line in reference.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()) {
            let t: Vec<&str> = line.split_whitespace().collect();
            let key =
                (t[0].parse().unwrap(), t[1].parse().unwrap(), t[2].parse().unwrap(), t[3].parse().unwrap());
            let sec: usize = t[4].parse().unwrap();
            let c: Vec<f64> = t[5..10]
                .iter()
                .map(|kv| f64::from_bits(u64::from_str_radix(kv.split_once('=').unwrap().1, 16).unwrap()))
                .collect();
            if cases.last().is_none_or(|(k, _)| *k != key) {
                cases.push((key, Vec::new()));
            }
            let secs = &mut cases.last_mut().unwrap().1;
            assert_eq!(secs.len(), sec, "{line}: sections out of order");
            secs.push([c[0], c[1], c[2], c[3], c[4]]);
        }
        assert_eq!(cases.len(), 20 * 17, "every type × every reference point");

        for ((ty, freq, gain, fs), want) in &cases {
            let pass = if *ty >= 10 { Pass::High } else { Pass::Low };
            let xt = CrossoverType::from_index(ty % 10).unwrap();
            let got = crossover_sections(xt, pass, *freq, *gain, *fs);
            let what = format!("type {ty} ({}, {pass:?}) f={freq} g={gain} fs={fs}", xt.label());
            assert_eq!(got.len(), want.len(), "{what}: section count");
            for (k, (g, w)) in got.iter().zip(want).enumerate() {
                let g = [g.b0, g.b1, g.b2, g.a1, g.a2];
                for (n, (gv, wv)) in g.iter().zip(w).enumerate() {
                    let name = ["b0", "b1", "b2", "a1", "a2"][n];
                    if exact {
                        assert_eq!(gv.to_bits(), wv.to_bits(), "{what} section {k} {name}: {gv:e} vs {wv:e}");
                    } else {
                        assert!(ulps(*gv, *wv) <= 4, "{what} section {k} {name}: {gv:e} vs {wv:e}");
                    }
                    // What actually reaches param RAM must match on every platform.
                    assert_eq!(
                        Q5_23::from_f64(*gv),
                        Q5_23::from_f64(*wv),
                        "{what} section {k} {name} (5.23)"
                    );
                }
            }
        }
    }

    #[test]
    fn sigmastudio_bessel24_is_two_identical_bessel12_sections() {
        let b = design_48k(Pass::Low, FilterType::Bessel4, 1000.0);
        assert_eq!(b.len(), 2);
        assert_eq!(b[0], b[1]);
        assert_eq!(b[0], design_48k(Pass::Low, FilterType::Bessel2, 1000.0)[0]);
    }

    #[test]
    fn sigmastudio_butterworth24_emits_high_q_section_first() {
        // SigmaStudio's section 0 is the Q≈1.31 pole pair (largest a2), section 1 the Q≈0.54 one.
        let b = design_48k(Pass::Low, FilterType::Butterworth4, 1000.0);
        assert!(b[0].a2 > b[1].a2);
    }

    #[test]
    fn crossover_type_index_and_labels_follow_the_dropdown() {
        for (i, t) in CrossoverType::ALL.iter().enumerate() {
            assert_eq!(t.index() as usize, i);
            assert_eq!(CrossoverType::from_index(i as u8), Some(*t));
        }
        assert_eq!(CrossoverType::from_index(10), None);
        assert_eq!(CrossoverType::Bessel18.label(), "Bessel 18");
        assert_eq!(FilterType::LinkwitzRiley4.crossover_type(), CrossoverType::LinkwitzRiley24);
        for t in CrossoverType::ALL {
            assert_eq!(
                crossover_sections(t, Pass::Low, 1000.0, 0.0, FS_DEFAULT).len(),
                t.num_sections(),
                "{t:?}"
            );
        }
    }

    #[test]
    fn crossover_band_gain_scales_only_the_first_section() {
        let flat = crossover_sections(CrossoverType::LinkwitzRiley24, Pass::Low, 500.0, 0.0, FS_DEFAULT);
        let loud = crossover_sections(CrossoverType::LinkwitzRiley24, Pass::Low, 500.0, 6.0, FS_DEFAULT);
        let g = 10f64.powf(6.0 / 20.0);
        approx(loud[0].b1 / flat[0].b1, g, 1e-12, "first section gain");
        assert_eq!(loud[1], flat[1]);
        approx(response_db(&loud, 10.0, FS_DEFAULT), 6.0, 1e-3, "band DC gain");
    }

    /// The decisive test: reproduce the 2.1 reference board's EEPROM crossover coefficients exactly.
    /// 2-way LR4 @ fc = 150 Hz, fs = 48 kHz. Values decoded from the real EEPROM.
    #[test]
    fn matches_reference_eeprom_lr4_150hz() {
        let fc = 150.0;
        let lp = design(Pass::Low, FilterType::LinkwitzRiley4, fc, 48_000.0);
        let hp = design(Pass::High, FilterType::LinkwitzRiley4, fc, 48_000.0);
        assert_eq!(lp.len(), 2);
        assert_eq!(hp.len(), 2);

        // Param-RAM order [B0, B1, A1, B2, A2]. Tolerance = 5.23 quantization noise.
        let tol = 3e-5;
        let lp_expect = [0.00009501, 0.00019014, 1.97223377, 0.00009501, -0.97261393];
        let hp_expect = [0.98621190, -1.97242379, 1.97223377, 0.98621190, -0.97261393];

        for (i, v) in lp[0].to_adau().iter().enumerate() {
            approx(*v, lp_expect[i], tol, "LP section coeff");
        }
        for (i, v) in hp[0].to_adau().iter().enumerate() {
            approx(*v, hp_expect[i], tol, "HP section coeff");
        }
        // Both cascade sections identical (LR4 = two identical Butterworth-2).
        assert_eq!(lp[0], lp[1]);
        assert_eq!(hp[0], hp[1]);
    }

    /// The crossover coeff layout reproduces the 2.1 reference spi_map names AND values byte-exact
    /// (2-way LR4 @ 150 Hz). This is the full oracle for a compilable crossover cell.
    #[test]
    fn crossover_layout_matches_reference_2_1() {
        let x = CrossoverDesign::two_way_lr4(150.0, 48_000.0);
        let layout = x.coeff_layout(Some(74));
        // 1 LowInvert + 4 sections × 5 coeffs = 21.
        assert_eq!(layout.len(), 21);

        // Names in exact spi_map order (from the 2.1 reference spi_map).
        let expect_names = [
            "LowInvert_74",
            "B0_0_74",
            "B1_0_74",
            "A1_0_74",
            "B2_0_74",
            "A2_0_74",
            "B0_1_74",
            "B1_1_74",
            "A1_1_74",
            "B2_1_74",
            "A2_1_74",
            "B0_2_74",
            "B1_2_74",
            "A1_2_74",
            "B2_2_74",
            "A2_2_74",
            "B0_3_74",
            "B1_3_74",
            "A1_3_74",
            "B2_3_74",
            "A2_3_74",
        ];
        for (i, (name, _)) in layout.iter().enumerate() {
            assert_eq!(name, expect_names[i], "name at {i}");
        }

        // Values decoded from the real EEPROM (5.23), tol = quantization noise.
        let expect_vals = [
            1.00000000,
            0.00009501,
            0.00019014,
            1.97223377,
            0.00009501,
            -0.97261393,
            0.00009501,
            0.00019014,
            1.97223377,
            0.00009501,
            -0.97261393,
            0.98621190,
            -1.97242379,
            1.97223377,
            0.98621190,
            -0.97261393,
            0.98621190,
            -1.97242379,
            1.97223377,
            0.98621190,
            -0.97261393,
        ];
        for (i, (_, v)) in layout.iter().enumerate() {
            approx(*v, expect_vals[i], 3e-5, expect_names[i]);
        }
    }

    #[test]
    fn crossover_ir_body_structure() {
        let x = CrossoverDesign::two_way_lr4(150.0, 48_000.0);
        let body = crossover_ir_body(&x.into());
        // 2-way => 2 _out slots, 1 LowInvert declaration, 4 sections each defining 5 spi_coeffs.
        assert_eq!(body.iter().filter(|l| l.contains("#define_data _out")).count(), 2);
        assert_eq!(
            body.iter().filter(|l| l.starts_with("#define_spi_coeff") && l.contains("LowInvert")).count(),
            1
        );
        assert_eq!(body.iter().filter(|l| l.contains("HighInvert")).count(), 0);
        // 4 sections × 5 named biquad coeffs.
        let ncoeff =
            body.iter().filter(|l| l.starts_with("#define_spi_coeff") && !l.contains("Invert")).count();
        assert_eq!(ncoeff, 20);
        // References section indices 0..=3.
        for s in 0..4 {
            assert!(body.iter().any(|l| l.contains(&format!("B0_{s}_@inst"))), "missing B0_{s}");
        }
        // Each band taps the single `_in` directly (LOW with LowInvert, HIGH at unity); each band's
        // final section writes _out. SP has no double-precision idiom.
        assert_eq!(body.iter().filter(|l| l.contains("data[_in]")).count(), 2, "one _in tap per band");
        assert!(
            body.contains(&"accum0 = 0 + coeff[LowInvert_@inst] * data[_in];".to_string()),
            "low input tap"
        );
        assert!(body.contains(&"accum0 = 0 + coeff[2_POW_P0] * data[_in];".to_string()), "high input tap");
        assert_eq!(
            body.iter().filter(|l| l.trim() == "data[_out] = accum0;").count(),
            2,
            "one _out write per band"
        );
        assert!(!body.iter().any(|l| l.contains("shiftright23") || l.contains("_lo_")), "SP has no DP state");
        // Section 1 reads section 0's output shift register as its input.
        assert!(body.contains(&"accum0 = accum0 + coeff[B0_1_@inst]*data[biquad_zm0_0_@inst];".to_string()));
    }

    #[test]
    fn crossover_dp_body_structure() {
        let x = CrossoverDesign::two_way_lr4(150.0, 48_000.0);
        let body = crossover_ir_body_dp(&x.into());
        // Per section: 2 lo-feedback MACs + 1 shiftright23 MAC + 1 hi A2 MAC + 3 feed-forward = 7.
        assert_eq!(body.iter().filter(|l| l.contains("accum0_shiftright23")).count(), 4);
        assert_eq!(body.iter().filter(|l| l.ends_with("= accum0_shiftleft23;")).count(), 4);
        assert_eq!(
            body.iter().filter(|l| l.starts_with("#define_data biquad_zm") && l.contains("_lo_")).count(),
            12
        );
        // The `_out` store sits between the section's zm0 store and its lo store.
        let i = body.iter().position(|l| l == "data[biquad_zm0_1_@inst] = accum0;").unwrap();
        assert_eq!(body[i + 1], "data[_out] = accum0;");
        assert_eq!(body[i + 2], "data[biquad_zm0_lo_1_@inst] = accum0_shiftleft23;");
    }

    /// 1st-order sections (LR2 = two 1st-order Butterworth) drop B2/A2 and every zm2 slot/MAC, as
    /// SigmaStudio's `A2 == 0 && B2 == 0` test does; the layout and body stay in lockstep.
    #[test]
    fn crossover_first_order_sections_omit_b2_a2() {
        let x = CrossoverDesign {
            ftype: FilterType::LinkwitzRiley2,
            ..CrossoverDesign::two_way_lr4(1000.0, 48_000.0)
        };
        let layout = x.coeff_layout(None);
        assert_eq!(layout.len(), 1 + 4 * 3);
        assert!(!layout.iter().any(|(n, _)| n.starts_with("B2_") || n.starts_with("A2_")));
        for body in [crossover_ir_body(&x.into()), crossover_ir_body_dp(&x.into())] {
            let decls: Vec<String> = body
                .iter()
                .filter_map(|l| l.strip_prefix("#define_spi_coeff "))
                .map(|l| l.split_whitespace().next().unwrap().trim_end_matches("_@inst").to_string())
                .collect();
            let names: Vec<String> = layout.iter().map(|(n, _)| n.clone()).collect();
            assert_eq!(decls, names);
            // The output shift register keeps its zm2 slot, but nothing reads zm2 and the input
            // delay line / lo state have none.
            assert!(!body.iter().any(|l| !l.starts_with('#') && l.contains("zm2")), "no zm2 MACs");
            assert!(!body.iter().any(|l| l.contains("biquad_in_zm2") || l.contains("zm2_lo")));
        }
    }

    /// A 2-way cell has no `HighInvert` coeff and no mid band (SigmaStudio's 2-way
    /// `ReceiveHiInvert` is a no-op), so those fields must not change its layout.
    #[test]
    fn crossover_two_way_ignores_mid_and_high_invert() {
        let base = Crossover::two_way(CrossoverType::Butterworth18, 700.0, FS_DEFAULT);
        let other = Crossover {
            high_invert: true,
            mid_low: CrossoverEdge::new(CrossoverType::Bessel12, 50.0),
            mid_high: CrossoverEdge::new(CrossoverType::LinkwitzRiley48, 9000.0),
            mid_gain_db: 6.0,
            ..base
        };
        assert_eq!(base.coeff_layout(None), other.coeff_layout(None));
        assert_eq!(base.coeff_layout(None)[0], ("LowInvert".to_string(), 1.0));
    }

    /// SigmaStudio designs the mid band as `GetCoeffs(midLowType+10, f1, gain)` then
    /// `GetCoeffs(midHighType, f2, 0)`: the gain lands on the high-pass edge only.
    #[test]
    fn crossover_mid_gain_applies_to_its_high_pass_edge_only() {
        let mut x = Crossover::three_way(CrossoverType::LinkwitzRiley24, 200.0, 2000.0, FS_DEFAULT);
        x.mid_gain_db = -4.0;
        let mid = &x.bands()[1];
        let hp = crossover_sections(CrossoverType::LinkwitzRiley24, Pass::High, 200.0, -4.0, FS_DEFAULT);
        let lp = crossover_sections(CrossoverType::LinkwitzRiley24, Pass::Low, 2000.0, 0.0, FS_DEFAULT);
        assert_eq!(*mid, [hp, lp].concat());
        approx(x.band_response_db(1, 630.0), -4.0, 0.3, "mid passband gain");
    }

    #[test]
    fn crossover_design_shorthand_converts_to_uniform_crossover() {
        let d = CrossoverDesign {
            ways: Ways::Three,
            ftype: FilterType::Bessel2,
            fc_low: 300.0,
            fc_high: 4000.0,
            low_polarity: Polarity::Inverted,
            high_polarity: Polarity::Normal,
            fs: FS_DEFAULT,
        };
        let x = Crossover::from(d);
        assert_eq!(
            x,
            Crossover {
                low_invert: true,
                ..Crossover::three_way(CrossoverType::Bessel12, 300.0, 4000.0, FS_DEFAULT)
            }
        );
        assert_eq!(d.coeff_layout(None), x.coeff_layout(None));
    }

    #[test]
    fn crossover_three_way_layout_shape() {
        let x = CrossoverDesign {
            ways: Ways::Three,
            ftype: FilterType::LinkwitzRiley4,
            fc_low: 200.0,
            fc_high: 2000.0,
            low_polarity: Polarity::Normal,
            high_polarity: Polarity::Inverted,
            fs: 48_000.0,
        };
        // LOW: 2 sec, MID: HP(2)+LP(2)=4 sec, HIGH: 2 sec => 8 sections.
        let layout = x.coeff_layout(None);
        // 2 invert coeffs + 8 sections × 5 = 42.
        assert_eq!(layout.len(), 2 + 8 * 5);
        assert_eq!(layout[0].0, "LowInvert");
        assert_eq!(layout[1].0, "HighInvert");
        approx(layout[1].1, -1.0, 1e-12, "HighInvert inverted");
    }

    // -------------------------------------------------------------------------------------------
    // RBJ cookbook design library + multi-band EQ.
    // -------------------------------------------------------------------------------------------

    #[test]
    fn peaking_peak_gain_at_center() {
        // +6 dB peaking bell: gain at center == +6 dB; DC and Nyquist ~0 dB.
        let b = Biquad::peaking(1000.0, 6.0, 2.0, FS_DEFAULT);
        approx(b.response_db(1000.0, FS_DEFAULT), 6.0, 0.01, "peak center gain");
        approx(b.response_db(10.0, FS_DEFAULT), 0.0, 0.05, "peak DC ~0");
        // Cut is symmetric.
        let cut = Biquad::peaking(1000.0, -6.0, 2.0, FS_DEFAULT);
        approx(cut.response_db(1000.0, FS_DEFAULT), -6.0, 0.01, "cut center gain");
    }

    #[test]
    fn low_shelf_asymptotes() {
        // +9 dB low shelf: DC ~ +9 dB, Nyquist ~ 0 dB.
        let b = Biquad::low_shelf(500.0, 9.0, core::f64::consts::FRAC_1_SQRT_2, FS_DEFAULT);
        approx(b.response_db(5.0, FS_DEFAULT), 9.0, 0.05, "low-shelf DC gain");
        approx(b.response_db(20_000.0, FS_DEFAULT), 0.0, 0.3, "low-shelf HF ~0");
        // Midpoint of the shelf is ~ +4.5 dB at the corner.
        approx(b.response_db(500.0, FS_DEFAULT), 4.5, 0.5, "low-shelf corner ~mid");
    }

    #[test]
    fn high_shelf_asymptotes() {
        // +9 dB high shelf: DC ~ 0 dB, Nyquist ~ +9 dB.
        let b = Biquad::high_shelf(5000.0, 9.0, core::f64::consts::FRAC_1_SQRT_2, FS_DEFAULT);
        approx(b.response_db(20.0, FS_DEFAULT), 0.0, 0.1, "high-shelf DC ~0");
        approx(b.response_db(23_900.0, FS_DEFAULT), 9.0, 0.3, "high-shelf HF gain");
    }

    #[test]
    fn bandpass_notch_center() {
        // Band-pass peaks at ~0 dB at center; notch nulls deeply at center.
        let bp = Biquad::bandpass(1000.0, 4.0, FS_DEFAULT);
        approx(bp.response_db(1000.0, FS_DEFAULT), 0.0, 0.01, "BP center 0 dB");
        assert!(bp.response_db(200.0, FS_DEFAULT) < -6.0, "BP attenuates away from center");
        let n = Biquad::notch(1000.0, 4.0, FS_DEFAULT);
        assert!(n.response_db(1000.0, FS_DEFAULT) < -40.0, "notch nulls center");
        approx(n.response_db(50.0, FS_DEFAULT), 0.0, 0.1, "notch passband ~0");
    }

    #[test]
    fn allpass_flat_magnitude() {
        let ap = Biquad::allpass(1000.0, 1.0, FS_DEFAULT);
        for f in [50.0, 500.0, 1000.0, 5000.0, 20_000.0] {
            approx(ap.response_db(f, FS_DEFAULT), 0.0, 1e-6, "allpass flat");
        }
    }

    #[test]
    fn second_order_lp_hp_corner_minus_3db() {
        // Butterworth Q at the corner => -3.01 dB.
        let q = core::f64::consts::FRAC_1_SQRT_2;
        let lp = Biquad::lowpass(1000.0, q, FS_DEFAULT);
        approx(lp.response_db(1000.0, FS_DEFAULT), -3.0103, 0.02, "LP2 corner");
        approx(lp.response_db(5.0, FS_DEFAULT), 0.0, 1e-4, "LP2 DC unity");
        let hp = Biquad::highpass(1000.0, q, FS_DEFAULT);
        approx(hp.response_db(1000.0, FS_DEFAULT), -3.0103, 0.02, "HP2 corner");
        assert!(hp.response_db(5.0, FS_DEFAULT) < -80.0, "HP2 kills DC");
    }

    #[test]
    fn first_order_forms_are_biquad_b2_a2_zero() {
        let lp = Biquad::lowpass_first(1000.0, FS_DEFAULT);
        assert_eq!((lp.b2, lp.a2), (0.0, 0.0), "1st-order has b2=a2=0");
        // 6 dB/octave slope, well below Nyquist.
        let fc = 100.0;
        let lp = Biquad::lowpass_first(fc, FS_DEFAULT);
        let a = lp.response_db(800.0, FS_DEFAULT);
        let b = lp.response_db(1600.0, FS_DEFAULT);
        approx(a - b, 6.0, 0.3, "1st-order LP 6 dB/oct");
        // 5 Hz vs a 100 Hz corner is ~-0.01 dB — essentially unity.
        approx(lp.response_db(5.0, FS_DEFAULT), 0.0, 0.05, "1st-order LP DC unity");

        let hp = Biquad::highpass_first(fc, FS_DEFAULT);
        assert_eq!((hp.b2, hp.a2), (0.0, 0.0));
        // Below the corner the HP rises 6 dB/oct (measure well below fc).
        let a = hp.response_db(20.0, FS_DEFAULT);
        let b = hp.response_db(10.0, FS_DEFAULT);
        approx(a - b, 6.0, 0.3, "1st-order HP 6 dB/oct");
    }

    #[test]
    fn first_order_shelves_asymptotes() {
        let ls = Biquad::low_shelf_first(500.0, 6.0, FS_DEFAULT);
        assert_eq!((ls.b2, ls.a2), (0.0, 0.0));
        approx(ls.response_db(5.0, FS_DEFAULT), 6.0, 0.05, "1st low-shelf DC");
        approx(ls.response_db(23_000.0, FS_DEFAULT), 0.0, 0.3, "1st low-shelf HF ~0");

        let hs = Biquad::high_shelf_first(5000.0, 6.0, FS_DEFAULT);
        assert_eq!((hs.b2, hs.a2), (0.0, 0.0));
        approx(hs.response_db(10.0, FS_DEFAULT), 0.0, 0.05, "1st high-shelf DC ~0");
        approx(hs.response_db(23_900.0, FS_DEFAULT), 6.0, 0.3, "1st high-shelf HF");
    }

    #[test]
    fn first_order_allpass_flat() {
        let ap = Biquad::allpass_first(1000.0, FS_DEFAULT);
        assert_eq!((ap.b2, ap.a2), (0.0, 0.0));
        for f in [50.0, 1000.0, 10_000.0] {
            approx(ap.response_db(f, FS_DEFAULT), 0.0, 1e-6, "1st allpass flat");
        }
    }

    #[test]
    fn eq_band_dispatch_matches_constructors() {
        let fs = FS_DEFAULT;
        assert_eq!(
            eq_band_biquad(EqBand::Peaking { freq: 1000.0, gain_db: 3.0, q: 1.0 }, fs),
            Biquad::peaking(1000.0, 3.0, 1.0, fs)
        );
        assert_eq!(
            eq_band_biquad(EqBand::LowShelf { freq: 200.0, gain_db: -4.0, q: 0.7 }, fs),
            Biquad::low_shelf(200.0, -4.0, 0.7, fs)
        );
        assert_eq!(
            eq_band_biquad(EqBand::HighPassFirst { freq: 80.0 }, fs),
            Biquad::highpass_first(80.0, fs)
        );
    }

    #[test]
    fn eq_multiband_response_is_sum_of_bands() {
        // Three independent bands: low shelf + peaking + high shelf.
        let bands = [
            EqBand::LowShelf { freq: 120.0, gain_db: 4.0, q: 0.7 },
            EqBand::Peaking { freq: 1000.0, gain_db: -6.0, q: 2.0 },
            EqBand::HighShelf { freq: 8000.0, gain_db: 3.0, q: 0.7 },
        ];
        let cascade = eq_design(&bands, FS_DEFAULT);
        assert_eq!(cascade.len(), 3);
        // Cascade dB response == sum of the individual band dB responses.
        let f = 1000.0;
        let sum: f64 = cascade.iter().map(|b| b.response_db(f, FS_DEFAULT)).sum();
        approx(response_db(&cascade, f, FS_DEFAULT), sum, 1e-9, "cascade == sum");
        // Near the peaking center the cut dominates (negative overall).
        assert!(response_db(&cascade, 1000.0, FS_DEFAULT) < 0.0, "cut band shows through");
    }

    #[test]
    fn eq_coeff_layout_names_and_values() {
        let bands = eq_design(
            &[
                EqBand::LowShelf { freq: 120.0, gain_db: 4.0, q: 0.7 },
                EqBand::Peaking { freq: 1000.0, gain_db: -6.0, q: 2.0 },
            ],
            FS_DEFAULT,
        );
        let layout = eq_coeff_layout(&bands, Some(7));
        // 2 sections × 5 coeffs.
        assert_eq!(layout.len(), 10);
        let names: Vec<&str> = layout.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "B0_0_7", "B1_0_7", "A1_0_7", "B2_0_7", "A2_0_7", "B0_1_7", "B1_1_7", "A1_1_7", "B2_1_7",
                "A2_1_7",
            ]
        );
        // Values == to_adau() of each band, in order.
        for (sec, bq) in bands.iter().enumerate() {
            let a = bq.to_adau();
            for k in 0..5 {
                approx(layout[sec * 5 + k].1, a[k], 1e-12, "layout value");
            }
        }
    }

    #[test]
    fn eq_ir_body_structure() {
        let bands = eq_design(
            &[
                EqBand::LowShelf { freq: 120.0, gain_db: 4.0, q: 0.7 },
                EqBand::Peaking { freq: 1000.0, gain_db: -6.0, q: 2.0 },
                EqBand::HighShelf { freq: 8000.0, gain_db: 3.0, q: 0.7 },
            ],
            FS_DEFAULT,
        );
        let body = eq_ir_body(&bands);
        // Single input, single output.
        assert_eq!(body.iter().filter(|l| l.contains("#define_data _in")).count(), 1);
        assert_eq!(body.iter().filter(|l| l.contains("#define_data _out")).count(), 1);
        assert_eq!(body.iter().filter(|l| l.contains("data[_in]")).count(), 1, "single _in ref");
        assert_eq!(body.iter().filter(|l| l.trim() == "data[_out] = accum0;").count(), 1);
        // 3 sections × 5 named coeffs.
        let ncoeff = body.iter().filter(|l| l.starts_with("#define_spi_coeff")).count();
        assert_eq!(ncoeff, 15);
        for s in 0..3 {
            assert!(body.iter().any(|l| l.contains(&format!("B0_{s}_@inst"))), "missing B0_{s}");
        }
    }

    #[test]
    fn eq_ir_body_empty_is_passthrough() {
        let body = eq_ir_body(&[]);
        assert_eq!(body.iter().filter(|l| l.starts_with("#define_spi_coeff")).count(), 0);
        assert_eq!(body.iter().filter(|l| l.trim() == "data[_out] = accum0;").count(), 1);
    }

    #[test]
    fn adau_sign_convention() {
        // Stored A1/A2 are the negated transfer-function a1/a2.
        let b = Biquad { b0: 1.0, b1: 0.0, b2: 0.0, a1: -1.9, a2: 0.9 };
        approx(b.adau_a1(), 1.9, 1e-12, "A1 negation");
        approx(b.adau_a2(), -0.9, 1e-12, "A2 negation");
    }

    /// Every row of adau-editor-re `testdata/eq_getcoeffs.txt` (SigmaStudio's `EQAlg.GetCoef` output)
    /// reproduced bit-for-bit by [`sigma_eq`], dispatched exactly like `GetCoef`.
    #[test]
    #[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
    fn sigma_eq_matches_sigmastudio_bit_for_bit() {
        use super::sigma_eq::*;
        let text = crate::re_testdata::read_string("eq_getcoeffs.txt");
        let mut rows = 0;
        for line in text.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()) {
            let mut it = line.split_whitespace();
            let rarr: Vec<f64> = it.next().unwrap().split(',').map(|v| v.parse().unwrap()).collect();
            let fs: f64 = it.next().unwrap().parse().unwrap();
            let want: Vec<u64> =
                it.map(|kv| u64::from_str_radix(kv.split_once('=').unwrap().1, 16).unwrap()).collect();
            let sub = rarr.get(1).copied().unwrap_or(0.0) as i32;
            let p = |i: usize| rarr[i];
            let got = match (rarr[0] as i32, sub) {
                (0, _) => parametric(p(1), p(2), p(3), p(4), fs),
                (1 | 2, 0) => low_shelf(p(2), p(3), p(4), p(5), fs),
                (1 | 2, 1) => high_shelf(p(2), p(3), p(4), p(5), fs),
                (3, 0) => general_low_pass(p(2), p(3), p(4), fs),
                (3, 1) => general_high_pass(p(2), p(3), p(4), fs),
                (3, 2) => general_band_pass(p(2), p(3), p(4), fs),
                (3, 3) => general_band_stop(p(2), p(3), p(4), fs),
                (4, 0) => bessel_low_pass(p(2), p(3), fs),
                (4, 1) => bessel_high_pass(p(2), p(3), fs),
                (4, 2) => butterworth_low_pass(p(2), p(3), fs),
                (4, 3) => butterworth_high_pass(p(2), p(3), fs),
                (7, _) => all_pass(p(1), p(2), p(3), fs),
                (9, _) => peaking_band_pass(p(1), p(2), p(3), fs),
                (10, _) => notch(p(1), p(2), p(3), fs),
                other => panic!("unhandled EQ type {other:?} in reference data"),
            };
            let got = [got.b0, got.b1, got.b2, got.a1, got.a2].map(f64::to_bits);
            assert_eq!(got.as_slice(), want.as_slice(), "row: {line}");
            rows += 1;
        }
        assert_eq!(rows, 1440);
    }

    /// Switching a shelf between slope and Q, or a band-pass/stop between octaves and Q, keeps the
    /// response: the converted parameter designs the same section (to rounding).
    #[test]
    fn sigma_eq_width_conversions_preserve_the_response() {
        use super::sigma_eq::*;
        let close = |a: Biquad, b: Biquad| {
            for (x, y) in [(a.b0, b.b0), (a.b1, b.b1), (a.b2, b.b2), (a.a1, b.a1), (a.a2, b.a2)] {
                assert!((x - y).abs() < 1e-12, "{a:?} vs {b:?}");
            }
        };
        for boost in [-12.0, -3.0, 4.0, 15.0] {
            for slope in [0.3, 0.7, 1.0, 1.5] {
                let q = shelf_slope_to_q(boost, slope).unwrap();
                close(
                    low_shelf(boost, 200.0, slope, 0.0, 48000.0),
                    low_shelf_q(boost, 200.0, q, 0.0, 48000.0),
                );
                close(
                    high_shelf(boost, 6000.0, slope, -2.0, 48000.0),
                    high_shelf_q(boost, 6000.0, q, -2.0, 48000.0),
                );
                let back = shelf_q_to_slope(boost, q).unwrap();
                assert!((back - slope).abs() < 1e-12, "{slope} -> {q} -> {back}");
            }
        }
        for f in [50.0, 1000.0, 12000.0] {
            for bw in [0.3, 1.0, 2.5] {
                let q = octaves_to_q(f, bw, 48000.0);
                close(general_band_pass(f, bw, 0.0, 48000.0), band_pass_q(f, q, 0.0, 48000.0));
                close(general_band_stop(f, bw, -3.0, 48000.0), band_stop_q(f, q, -3.0, 48000.0));
                assert!((q_to_octaves(f, q, 48000.0) - bw).abs() < 1e-9);
            }
        }
    }

    /// A Linkwitz-Riley split's low-pass plus (Linkwitz-Riley 12 / 36: minus) its high-pass is the
    /// all-pass `linkwitz_riley_allpass` builds, at any corner and frequency, for every order; no
    /// other type has one.
    #[test]
    fn linkwitz_riley_splits_add_up_to_their_allpass() {
        for ty in CrossoverType::ALL {
            let Some(_) = linkwitz_riley_allpass(ty, 1000.0, FS_DEFAULT) else {
                assert!(!ty.is_linkwitz_riley());
                continue;
            };
            let sign = if ty.allpass_is_difference() { -1.0 } else { 1.0 };
            for fc in [20.0, 250.0, 3000.0, 18_000.0] {
                let ap = linkwitz_riley_allpass(ty, fc, FS_DEFAULT).unwrap();
                assert_eq!(ap.len() * 2, ty.num_sections(), "{ty:?}: one all-pass per Butterworth section");
                let lp = crossover_sections(ty, Pass::Low, fc, 0.0, FS_DEFAULT);
                let hp = crossover_sections(ty, Pass::High, fc, 0.0, FS_DEFAULT);
                let mut f = 5.0;
                while f < FS_DEFAULT / 2.0 {
                    let sum =
                        cascade_response(&lp, f, FS_DEFAULT) + cascade_response(&hp, f, FS_DEFAULT) * sign;
                    let a = cascade_response(&ap, f, FS_DEFAULT);
                    assert!((sum - a).abs() < 1e-9, "{ty:?} at {fc} Hz, {f} Hz: {sum:?} vs {a:?}");
                    assert!((a.abs() - 1.0).abs() < 1e-9);
                    f *= 1.07;
                }
            }
        }
    }

    /// A chain reading another multiplies its response; parallel chains are the bands' cascades
    /// with their polarity; a 5.23 coefficient set is what the response is computed from.
    #[test]
    fn chain_responses_follow_the_graph() {
        let lp = crossover_sections(CrossoverType::LinkwitzRiley24, Pass::Low, 500.0, -2.0, FS_DEFAULT);
        let hp = crossover_sections(CrossoverType::LinkwitzRiley24, Pass::High, 500.0, 0.0, FS_DEFAULT);
        let chains = vec![
            XoChain { sections: lp.clone(), from: None, band: Some(0), sign: -1.0 },
            XoChain { sections: hp.clone(), from: None, band: None, sign: 1.0 },
            XoChain { sections: lp.clone(), from: Some(1), band: Some(1), sign: 1.0 },
        ];
        let q = |c: &[Biquad]| c.iter().map(Biquad::quantised).collect::<Vec<_>>();
        for f in [50.0, 500.0, 5000.0] {
            let h = crossover_chain_responses(&chains, f, FS_DEFAULT);
            assert_eq!(h.len(), 2);
            assert!((h[0] + cascade_response(&q(&lp), f, FS_DEFAULT)).abs() < 1e-15);
            let want = cascade_response(&q(&hp), f, FS_DEFAULT) * cascade_response(&q(&lp), f, FS_DEFAULT);
            assert!((h[1] - want).abs() < 1e-15);
        }
        let x =
            Crossover { low_invert: true, ..Crossover::two_way(CrossoverType::Bessel24, 900.0, FS_DEFAULT) };
        let h = x.band_responses(900.0);
        assert!((h[0] + cascade_response(&q(&x.bands()[0]), 900.0, FS_DEFAULT)).abs() < 1e-15);
        assert!((h[1].db() - x.band_response_db(1, 900.0)).abs() < 1e-3);
    }
}
