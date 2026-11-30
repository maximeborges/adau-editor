//! UI-side filter designs (crossover, parametric EQ, first-order, limiter): their parameters,
//! response math and coefficient generation.

use super::*;

/// The graphical crossover design stored on a crossover-cell node: the engine's per-band
/// [`filter::Crossover`] (exactly what SigmaStudio's crossover cell stores — every band edge has its
/// own type + corner, every band its own gain) plus the editor's two "Link Enable" checkboxes.
#[derive(Clone, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(from = "CrossoverDesignRepr")]
pub(crate) struct CrossoverDesign {
    pub(crate) xo: filter::Crossover,
    /// "Low-Mid" (3-way: LOW corner ↔ MID high-pass edge) / "Low-High" (2-way: LOW ↔ HIGH corner).
    pub(crate) link_low: bool,
    /// "Mid-High" (3-way only: HIGH corner ↔ MID low-pass edge).
    pub(crate) link_high: bool,
}

/// One draggable corner frequency of a crossover.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum XoCorner {
    Low,
    MidLow,
    MidHigh,
    High,
}

impl CrossoverDesign {
    /// Default design for a crossover cell (Linkwitz-Riley 24 on every edge, SigmaStudio's default
    /// type): a 2-way split at 800 Hz, or a 3-way at 250 Hz / 3 kHz, with Link Enable on so the
    /// bands meet.
    pub(crate) fn new(three_way: bool) -> Self {
        let ty = filter::CrossoverType::default();
        let xo = if three_way {
            filter::Crossover::three_way(ty, 250.0, 3000.0, FS)
        } else {
            filter::Crossover::two_way(ty, 800.0, FS)
        };
        CrossoverDesign { xo, link_low: true, link_high: three_way }
    }

    pub(crate) fn three_way(&self) -> bool {
        self.xo.ways == filter::Ways::Three
    }

    /// The engine model compiled into the crossover cell (`Ic::add_crossover`).
    pub(crate) fn to_engine(&self) -> filter::Crossover {
        self.xo
    }

    /// The corners shown as plot handles, with the output band each belongs to.
    pub(crate) fn corners(&self) -> Vec<(XoCorner, usize)> {
        if self.three_way() {
            vec![(XoCorner::Low, 0), (XoCorner::MidLow, 1), (XoCorner::MidHigh, 1), (XoCorner::High, 2)]
        } else {
            vec![(XoCorner::Low, 0), (XoCorner::High, 1)]
        }
    }

    pub(crate) fn corner_hz(&self, c: XoCorner) -> f64 {
        match c {
            XoCorner::Low => self.xo.low.freq,
            XoCorner::MidLow => self.xo.mid_low.freq,
            XoCorner::MidHigh => self.xo.mid_high.freq,
            XoCorner::High => self.xo.high.freq,
        }
    }

    /// Set a corner and move whichever corner Link Enable ties to it.
    pub(crate) fn set_corner(&mut self, c: XoCorner, hz: f64) {
        let three = self.three_way();
        let partner = match (c, three) {
            (XoCorner::Low, false) | (XoCorner::High, false) if self.link_low => {
                Some(if c == XoCorner::Low { XoCorner::High } else { XoCorner::Low })
            }
            (XoCorner::Low, true) if self.link_low => Some(XoCorner::MidLow),
            (XoCorner::MidLow, true) if self.link_low => Some(XoCorner::Low),
            (XoCorner::High, true) if self.link_high => Some(XoCorner::MidHigh),
            (XoCorner::MidHigh, true) if self.link_high => Some(XoCorner::High),
            _ => None,
        };
        self.write_corner(c, hz);
        if let Some(p) = partner {
            self.write_corner(p, hz);
        }
    }

    fn write_corner(&mut self, c: XoCorner, hz: f64) {
        match c {
            XoCorner::Low => self.xo.low.freq = hz,
            XoCorner::MidLow => self.xo.mid_low.freq = hz,
            XoCorner::MidHigh => self.xo.mid_high.freq = hz,
            XoCorner::High => self.xo.high.freq = hz,
        }
    }

    /// Re-apply Link Enable after a checkbox is ticked: the follower corner snaps to its leader
    /// (LOW for Low-Mid / Low-High, HIGH for Mid-High).
    pub(crate) fn sync_links(&mut self) {
        if self.link_low {
            self.set_corner(XoCorner::Low, self.xo.low.freq);
        }
        if self.three_way() && self.link_high {
            self.set_corner(XoCorner::High, self.xo.high.freq);
        }
    }

    /// The passband of output band `band` (`None` = open-ended), for shading the plot.
    pub(crate) fn band_range(&self, band: usize) -> (Option<f64>, Option<f64>) {
        match (band, self.three_way()) {
            (0, _) => (None, Some(self.xo.low.freq)),
            (1, true) => (Some(self.xo.mid_low.freq), Some(self.xo.mid_high.freq)),
            _ => (Some(self.xo.high.freq), None),
        }
    }
}

/// On-disk forms of [`CrossoverDesign`]: the current one, and the per-band list written by
/// earlier v1 project files (one filter type per band, the MID band tracking its neighbours).
#[derive(serde::Deserialize)]
#[serde(untagged)]
enum CrossoverDesignRepr {
    Current { xo: filter::Crossover, link_low: bool, link_high: bool },
    Legacy { bands: Vec<LegacyBand> },
}

#[derive(serde::Deserialize)]
struct LegacyBand {
    kind: LegacyBandKind,
    corner_hz: f64,
    gain_db: f64,
    filter: LegacyFilterType,
    invert: bool,
    link: bool,
}

#[derive(serde::Deserialize, Clone, Copy, PartialEq)]
enum LegacyBandKind {
    Low,
    Mid,
    High,
}

#[derive(serde::Deserialize, Clone)]
#[serde(untagged)]
enum LegacyFilterType {
    Known(FilterType),
    Other(String),
}

impl LegacyFilterType {
    fn crossover_type(&self) -> filter::CrossoverType {
        match self {
            LegacyFilterType::Known(t) => t.crossover_type(),
            // A 6 dB/oct slope SigmaStudio's crossover never offered: the nearest is 12 dB/oct.
            LegacyFilterType::Other(name) if name == "Butterworth1" => filter::CrossoverType::Butterworth12,
            LegacyFilterType::Other(_) => filter::CrossoverType::default(),
        }
    }
}

impl From<CrossoverDesignRepr> for CrossoverDesign {
    fn from(r: CrossoverDesignRepr) -> Self {
        match r {
            CrossoverDesignRepr::Current { xo, link_low, link_high } => {
                CrossoverDesign { xo, link_low, link_high }
            }
            CrossoverDesignRepr::Legacy { bands } => {
                let three_way = bands.iter().any(|b| b.kind == LegacyBandKind::Mid);
                let mut d = CrossoverDesign::new(three_way);
                let find = |k| bands.iter().find(|b| b.kind == k);
                let edge =
                    |b: &LegacyBand| filter::CrossoverEdge::new(b.filter.crossover_type(), b.corner_hz);
                if let Some(b) = find(LegacyBandKind::Low) {
                    d.xo.low = edge(b);
                    d.xo.low_gain_db = b.gain_db;
                    d.xo.low_invert = b.invert;
                }
                if let Some(b) = find(LegacyBandKind::High) {
                    d.xo.high = edge(b);
                    d.xo.high_gain_db = b.gain_db;
                    d.xo.high_invert = b.invert;
                }
                if let Some(b) = find(LegacyBandKind::Mid) {
                    // The old MID band used its neighbours' corners with its own type.
                    let ty = b.filter.crossover_type();
                    d.xo.mid_low = filter::CrossoverEdge::new(ty, d.xo.low.freq);
                    d.xo.mid_high = filter::CrossoverEdge::new(ty, d.xo.high.freq);
                    d.xo.mid_gain_db = b.gain_db;
                }
                if !three_way {
                    d.link_low = bands.iter().all(|b| b.link);
                }
                d
            }
        }
    }
}

// ===========================================================================================
// Parametric EQ — fully wired to compile, coefficients bit-exact with SigmaStudio.
//
// The EQ cells' biquad coefficients ARE their compile params: `catalog::params("EQ1940Single") ==
// ["0B1","1B1","2B1","1A1","2A1"]` = one biquad `[b0, b1, b2, a1_stored, a2_stored]`; the
// multi-band variants repeat that 5-tuple per band. Whenever an `EqDesign` changes we recompute each
// band's biquad and write it into the node's `params` (see `write_eq_params`).
//
// Designs come from `filter::sigma_eq`, a bit-exact port of SigmaStudio's own EQ code
// (`EQAlg.GetCoef` → `FilterMath`). Band widths use SigmaStudio's parameterisation by default (slope
// for shelves, octaves for General band-pass/stop, Q elsewhere); shelves and band-pass/stop can be
// switched to Q per band (`EqWidth`), keeping the response.

use sigma100::filter::sigma_eq;

/// The EQ filter types offered by the parametric-EQ editor (SigmaStudio's "Filter" types).
#[derive(Clone, Copy, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) enum EqType {
    Peaking,             // SigmaStudio "Parametric": boost/cut bell (Boost + Q)
    LowShelf,            // "Shelving" low (Boost + Slope | Q)
    HighShelf,           // "Shelving" high (Boost + Slope | Q)
    LowPass,             // "General" 2nd-order low-pass (Q)
    HighPass,            // "General" 2nd-order high-pass (Q)
    Bandpass,            // "General" band-pass (Bandwidth in octaves | Q)
    Notch,               // "Notch" (Q)
    BandStop,            // "General" band-stop (Bandwidth in octaves | Q)
    ButterworthLowPass,  // Butterworth low-pass (fixed Q 1/√2)
    ButterworthHighPass, // Butterworth high-pass
    BesselLowPass,       // Bessel low-pass (fixed Q 1/√3)
    BesselHighPass,      // Bessel high-pass
    AllPass,             // "All Pass" (Q)
    PeakingBandPass,     // SigmaStudio "Peaking": a 0 dB-peak band-pass (Q)
}

/// Every EQ type (the dropdown groups them, see [`EQ_FAMILIES`]).
#[cfg(test)]
pub(crate) const EQ_TYPES: &[EqType] = &[
    EqType::Peaking,
    EqType::LowShelf,
    EqType::HighShelf,
    EqType::LowPass,
    EqType::HighPass,
    EqType::ButterworthLowPass,
    EqType::ButterworthHighPass,
    EqType::BesselLowPass,
    EqType::BesselHighPass,
    EqType::Bandpass,
    EqType::BandStop,
    EqType::PeakingBandPass,
    EqType::Notch,
    EqType::AllPass,
];

/// What the EQ type dropdown offers: the response shapes, with the low/high-pass designs grouped
/// under one entry each and picked by a separate "Algorithm" selector (see [`EqAlgo`]).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum EqFamily {
    Single(EqType),
    LowPass,
    HighPass,
}

/// The design used by a low/high-pass band.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum EqAlgo {
    /// 2nd order with an adjustable Q.
    General,
    Butterworth,
    Bessel,
}

pub(crate) const EQ_ALGOS: &[EqAlgo] = &[EqAlgo::General, EqAlgo::Butterworth, EqAlgo::Bessel];

/// Type dropdown entries, in menu order.
pub(crate) const EQ_FAMILIES: &[EqFamily] = &[
    EqFamily::Single(EqType::Peaking),
    EqFamily::Single(EqType::LowShelf),
    EqFamily::Single(EqType::HighShelf),
    EqFamily::LowPass,
    EqFamily::HighPass,
    EqFamily::Single(EqType::Bandpass),
    EqFamily::Single(EqType::BandStop),
    EqFamily::Single(EqType::PeakingBandPass),
    EqFamily::Single(EqType::Notch),
    EqFamily::Single(EqType::AllPass),
];

impl EqFamily {
    pub(crate) fn of(t: EqType) -> Self {
        match t {
            EqType::LowPass | EqType::ButterworthLowPass | EqType::BesselLowPass => EqFamily::LowPass,
            EqType::HighPass | EqType::ButterworthHighPass | EqType::BesselHighPass => EqFamily::HighPass,
            t => EqFamily::Single(t),
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            EqFamily::Single(t) => eq_label(t),
            EqFamily::LowPass => "Low Pass",
            EqFamily::HighPass => "High Pass",
        }
    }

    /// The concrete type for this family with `algo` (ignored for single-type families).
    pub(crate) fn with_algo(self, algo: EqAlgo) -> EqType {
        match (self, algo) {
            (EqFamily::Single(t), _) => t,
            (EqFamily::LowPass, EqAlgo::General) => EqType::LowPass,
            (EqFamily::LowPass, EqAlgo::Butterworth) => EqType::ButterworthLowPass,
            (EqFamily::LowPass, EqAlgo::Bessel) => EqType::BesselLowPass,
            (EqFamily::HighPass, EqAlgo::General) => EqType::HighPass,
            (EqFamily::HighPass, EqAlgo::Butterworth) => EqType::ButterworthHighPass,
            (EqFamily::HighPass, EqAlgo::Bessel) => EqType::BesselHighPass,
        }
    }

    pub(crate) fn has_algo(self) -> bool {
        !matches!(self, EqFamily::Single(_))
    }
}

impl EqAlgo {
    pub(crate) fn of(t: EqType) -> Self {
        match t {
            EqType::ButterworthLowPass | EqType::ButterworthHighPass => EqAlgo::Butterworth,
            EqType::BesselLowPass | EqType::BesselHighPass => EqAlgo::Bessel,
            _ => EqAlgo::General,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            EqAlgo::General => "General (Q)",
            EqAlgo::Butterworth => "Butterworth",
            EqAlgo::Bessel => "Bessel",
        }
    }
}

/// Human label for an EQ type (SigmaStudio's vocabulary where it is unambiguous).
pub(crate) fn eq_label(t: EqType) -> &'static str {
    match t {
        EqType::Peaking => "Parametric",
        EqType::LowShelf => "Low Shelf",
        EqType::HighShelf => "High Shelf",
        EqType::LowPass => "Low Pass",
        EqType::HighPass => "High Pass",
        EqType::Bandpass => "Band Pass",
        EqType::Notch => "Notch",
        EqType::BandStop => "Band Stop",
        EqType::ButterworthLowPass => "Butterworth LP",
        EqType::ButterworthHighPass => "Butterworth HP",
        EqType::BesselLowPass => "Bessel LP",
        EqType::BesselHighPass => "Bessel HP",
        EqType::AllPass => "All Pass",
        EqType::PeakingBandPass => "Peaking (band-pass)",
    }
}

/// Whether this EQ type uses the Boost (dB) parameter (parametric + shelves). The others ignore it,
/// so the plot handle's Y drag and the Boost control are disabled for them.
pub(crate) fn eq_uses_gain(t: EqType) -> bool {
    matches!(t, EqType::Peaking | EqType::LowShelf | EqType::HighShelf)
}

/// How a band's width parameter (`EqBand::q`) is expressed.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) enum EqWidth {
    Q,
    /// Shelf slope `S` (SigmaStudio's shelving parameter).
    Slope,
    /// Bandwidth in octaves (SigmaStudio's General band-pass/stop parameter).
    Octaves,
}

impl EqWidth {
    pub(crate) fn label(self) -> &'static str {
        match self {
            EqWidth::Q => "Q",
            EqWidth::Slope => "Slope",
            EqWidth::Octaves => "Bandwidth (oct)",
        }
    }
}

/// SigmaStudio's own width parameter for `t` (None: the type has no width control).
pub(crate) fn eq_default_width(t: EqType) -> Option<EqWidth> {
    match t {
        EqType::LowShelf | EqType::HighShelf => Some(EqWidth::Slope),
        EqType::Bandpass | EqType::BandStop => Some(EqWidth::Octaves),
        EqType::ButterworthLowPass
        | EqType::ButterworthHighPass
        | EqType::BesselLowPass
        | EqType::BesselHighPass => None,
        _ => Some(EqWidth::Q),
    }
}

/// The width alternative a band of type `t` can switch to from SigmaStudio's parameterisation.
fn eq_alt_width(t: EqType) -> Option<EqWidth> {
    match eq_default_width(t) {
        Some(EqWidth::Slope | EqWidth::Octaves) => Some(EqWidth::Q),
        _ => None,
    }
}

/// A sensible starting value for a width expressed as `w`.
pub(crate) fn eq_default_width_value(w: EqWidth) -> f64 {
    match w {
        EqWidth::Q => 0.707,
        EqWidth::Slope => 1.0,
        EqWidth::Octaves => 1.0,
    }
}

/// One parametric-EQ band: filter kind, centre/corner frequency, boost (dB, parametric/shelf), width
/// (`q`, in the unit given by `width`), and a flat level (SigmaStudio's per-band "Gain").
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct EqBand {
    pub(crate) kind: EqType,
    pub(crate) freq_hz: f64,
    /// SigmaStudio "Boost" (parametric bell / shelf amount).
    pub(crate) gain_db: f64,
    /// The width value, in `width`'s unit (Q, slope or octaves).
    pub(crate) q: f64,
    /// SigmaStudio "Gain": a flat level applied to the whole band.
    #[serde(default)]
    pub(crate) level_db: f64,
    /// How `q` is expressed. Missing in files saved before the width choice existed, where every
    /// band's `q` was a Q.
    #[serde(default)]
    pub(crate) width: Option<EqWidth>,
    /// Band switched off: it passes the signal through unchanged (identity biquad).
    #[serde(default)]
    pub(crate) bypass: bool,
}

impl EqBand {
    /// A band of type `kind` with SigmaStudio's width parameterisation and a default width.
    pub(crate) fn new(kind: EqType, freq_hz: f64, gain_db: f64) -> Self {
        let width = eq_default_width(kind);
        let q = width.map(eq_default_width_value).unwrap_or(0.707);
        EqBand { kind, freq_hz, gain_db, q, level_db: 0.0, width, bypass: false }
    }

    /// The unit `q` is in (`None` for types without a width control).
    pub(crate) fn width_mode(&self) -> Option<EqWidth> {
        eq_default_width(self.kind)?;
        Some(self.width.unwrap_or(EqWidth::Q))
    }

    /// Switch the band to type `kind`, keeping the width value when its unit doesn't change.
    pub(crate) fn set_kind(&mut self, kind: EqType) {
        if kind == self.kind {
            return;
        }
        let old = self.width_mode();
        self.kind = kind;
        let new = eq_default_width(kind);
        if new.is_some() && new != old {
            self.q = new.map(eq_default_width_value).unwrap_or(self.q);
        }
        self.width = new;
    }

    /// The other width parameterisation this band can switch to, if any.
    pub(crate) fn alt_width(&self) -> Option<EqWidth> {
        let alt = eq_alt_width(self.kind)?;
        let native = eq_default_width(self.kind)?;
        Some(if self.width_mode() == Some(alt) { native } else { alt })
    }

    /// Switch the width between SigmaStudio's parameter and Q, converting the value so the response
    /// stays identical. Returns false (and changes nothing) when the current value has no equivalent.
    pub(crate) fn toggle_width(&mut self) -> bool {
        let (Some(from), Some(to)) = (self.width_mode(), self.alt_width()) else {
            return false;
        };
        let f = self.freq_hz.clamp(1.0, FS / 2.0 - 1.0);
        let converted = match (from, to) {
            (EqWidth::Slope, EqWidth::Q) => sigma_eq::shelf_slope_to_q(self.gain_db, self.q),
            (EqWidth::Q, EqWidth::Slope) => sigma_eq::shelf_q_to_slope(self.gain_db, self.q),
            (EqWidth::Octaves, EqWidth::Q) => Some(sigma_eq::octaves_to_q(f, self.q, FS)),
            (EqWidth::Q, EqWidth::Octaves) => Some(sigma_eq::q_to_octaves(f, self.q, FS)),
            _ => None,
        };
        match converted.filter(|v| v.is_finite() && *v > 0.0) {
            Some(v) => {
                self.q = v;
                self.width = Some(to);
                true
            }
            None => false,
        }
    }

    /// The range the width control accepts in its current unit.
    pub(crate) fn width_range(&self) -> std::ops::RangeInclusive<f64> {
        match self.width_mode() {
            Some(EqWidth::Slope) => 0.1..=10.0,
            Some(EqWidth::Octaves) => 0.05..=5.0,
            _ => 0.1..=20.0,
        }
    }
}

/// A graphical parametric-EQ design stored on an EQ-family cell node. Each band maps 1:1 onto a
/// biquad in the cell's param RAM (see the module comment + `write_eq_params`).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct EqDesign {
    pub(crate) bands: Vec<EqBand>,
}

impl EqDesign {
    /// Default design for an EQ cell with `nbands` bands: bands spread log-evenly across the audio
    /// band, all flat (parametric, 0 dB boost = SigmaStudio's exact bypass).
    pub(crate) fn new(nbands: usize) -> Self {
        let nbands = nbands.max(1);
        // spread centre frequencies log-evenly between ~60 Hz and ~12 kHz
        let (lf_lo, lf_hi) = (60f64.log10(), 12_000f64.log10());
        let bands = (0..nbands)
            .map(|i| {
                let t = if nbands == 1 { 0.5 } else { i as f64 / (nbands - 1) as f64 };
                let f = 10f64.powf(lf_lo + t * (lf_hi - lf_lo));
                EqBand::new(EqType::Peaking, f, 0.0)
            })
            .collect();
        EqDesign { bands }
    }

    /// Combined magnitude response (dB) of the whole cascade at `f` Hz (sum of per-band dB).
    pub(crate) fn mag_db(&self, f: f64) -> f64 {
        self.bands.iter().map(|b| eq_band_db(b, f)).sum()
    }

    /// Complex response of the whole cascade at `f` Hz as it runs (5.23 coefficients; a bypassed
    /// band is 1).
    pub(crate) fn response(&self, f: f64) -> filter::Complex {
        let sections: Vec<filter::Biquad> = self.bands.iter().map(|b| tf_biquad(eq_biquad(b))).collect();
        filter::quantised_cascade_response(&sections, f, FS)
    }
}

/// A transfer-function `[b0, b1, b2, a1, a2]` as the engine's [`filter::Biquad`].
fn tf_biquad([b0, b1, b2, a1, a2]: [f64; 5]) -> filter::Biquad {
    filter::Biquad { b0, b1, b2, a1, a2 }
}

/// Whether two EQ band lists are field-for-field equal (to detect control edits so we only write
/// params back when something actually changed).
pub(crate) fn eq_bands_eq(a: &[EqBand], b: &[EqBand]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            x.kind == y.kind
                && x.freq_hz == y.freq_hz
                && x.gain_db == y.gain_db
                && x.q == y.q
                && x.level_db == y.level_db
                && x.width == y.width
                && x.bypass == y.bypass
        })
}

/// Transfer-function biquad coefficients `[b0, b1, b2, a1, a2]` (a0 = 1,
/// `y = b0 x + b1 x1 + b2 x2 - a1 y1 - a2 y2`) at `fs = FS`, designed exactly as SigmaStudio does.
pub(crate) fn eq_biquad(band: &EqBand) -> [f64; 5] {
    use sigma_eq::*;
    if band.bypass {
        return [1.0, 0.0, 0.0, 0.0, 0.0];
    }
    // SigmaStudio's math (ported verbatim) propagates NaN; a damaged project must still draw.
    let finite = |v: f64, d: f64| if v.is_finite() { v } else { d };
    let f = finite(band.freq_hz, 1000.0).clamp(1.0, FS / 2.0 - 1.0);
    let w = finite(band.q, band.width_mode().map(eq_default_width_value).unwrap_or(0.707));
    let (boost, lvl) = (finite(band.gain_db, 0.0), finite(band.level_db, 0.0));
    let slope = band.width_mode() == Some(EqWidth::Slope);
    let octaves = band.width_mode() == Some(EqWidth::Octaves);
    let b = match band.kind {
        EqType::Peaking => parametric(boost, f, w, lvl, FS),
        EqType::LowShelf if slope => low_shelf(boost, f, w, lvl, FS),
        EqType::LowShelf => low_shelf_q(boost, f, w, lvl, FS),
        EqType::HighShelf if slope => high_shelf(boost, f, w, lvl, FS),
        EqType::HighShelf => high_shelf_q(boost, f, w, lvl, FS),
        EqType::LowPass => general_low_pass(f, w, lvl, FS),
        EqType::HighPass => general_high_pass(f, w, lvl, FS),
        EqType::Bandpass if octaves => general_band_pass(f, w, lvl, FS),
        EqType::Bandpass => band_pass_q(f, w, lvl, FS),
        EqType::BandStop if octaves => general_band_stop(f, w, lvl, FS),
        EqType::BandStop => band_stop_q(f, w, lvl, FS),
        EqType::Notch => notch(f, w, lvl, FS),
        EqType::ButterworthLowPass => butterworth_low_pass(f, lvl, FS),
        EqType::ButterworthHighPass => butterworth_high_pass(f, lvl, FS),
        EqType::BesselLowPass => bessel_low_pass(f, lvl, FS),
        EqType::BesselHighPass => bessel_high_pass(f, lvl, FS),
        EqType::AllPass => all_pass(f, w, lvl, FS),
        EqType::PeakingBandPass => peaking_band_pass(f, w, lvl, FS),
    };
    [b.b0, b.b1, b.b2, b.a1, b.a2]
}

/// Magnitude response (dB) of a single EQ band at `f` Hz, evaluated from its transfer-function
/// biquad. `z^-1 = e^{-jw}`.
pub(crate) fn eq_band_db(band: &EqBand, f: f64) -> f64 {
    let [b0, b1, b2, a1, a2] = eq_biquad(band);
    let w = 2.0 * std::f64::consts::PI * f / FS;
    let (s1, c1) = (-w).sin_cos();
    let (s2, c2) = (-2.0 * w).sin_cos();
    let num_re = b0 + b1 * c1 + b2 * c2;
    let num_im = b1 * s1 + b2 * s2;
    let den_re = 1.0 + a1 * c1 + a2 * c2;
    let den_im = a1 * s1 + a2 * s2;
    let d = den_re * den_re + den_im * den_im;
    let mag2 = (num_re * num_re + num_im * num_im) / d;
    10.0 * mag2.log10()
}

// ===========================================================================================
// First-order filter (cell `FistOrderSingle`) — fully wired to compile.
//
// The FistOrderSingle template has a COMPLETE body with 3 settable coeffs in this order:
//   catalog::params("FistOrderSingle") == ["01","11","21"] == [b0, b1, a1]
// The chip evaluates `y = b0*x + b1*x1 + a1*y1`, and the stored `21` coeff multiplies the
// y-feedback term, i.e. it is the NEGATED transfer-function a1 (same sign convention as the
// EQ/crossover cells). So we design a first-order transfer function `y = b0 x + b1 x1 - a1_tf y1`
// (a2=b2=0) and write `params = [b0, b1, -a1_tf]` (see `write_fo_params`), flowing straight into
// `compile_ic`.

/// First-order filter kinds offered by the first-order editor.
#[derive(Clone, Copy, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) enum FoType {
    LowPass,   // 1st-order low-pass
    HighPass,  // 1st-order high-pass
    LowShelf,  // 1st-order low shelf (uses gain)
    HighShelf, // 1st-order high shelf (uses gain)
    Allpass,   // 1st-order all-pass
}

/// First-order filter types in dropdown order.
pub(crate) const FO_TYPES: &[FoType] =
    &[FoType::LowPass, FoType::HighPass, FoType::LowShelf, FoType::HighShelf, FoType::Allpass];

/// Human label for a first-order type.
pub(crate) fn fo_label(t: FoType) -> &'static str {
    match t {
        FoType::LowPass => "Low Pass",
        FoType::HighPass => "High Pass",
        FoType::LowShelf => "Low Shelf",
        FoType::HighShelf => "High Shelf",
        FoType::Allpass => "Allpass",
    }
}

/// Whether this first-order type uses the gain-dB parameter (shelves only).
pub(crate) fn fo_uses_gain(t: FoType) -> bool {
    matches!(t, FoType::LowShelf | FoType::HighShelf)
}

/// A graphical first-order-filter design stored on a `FistOrderSingle` node. Its coefficients ARE
/// the cell's compile params (see the module comment + `write_fo_params`).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct FoDesign {
    pub(crate) kind: FoType,
    pub(crate) freq_hz: f64,
    pub(crate) gain_db: f64,
}

impl FoDesign {
    pub(crate) fn new() -> Self {
        FoDesign { kind: FoType::LowPass, freq_hz: 1000.0, gain_db: 0.0 }
    }
    /// Magnitude response (dB) at `f` Hz, from the transfer-function biquad (b2=a2=0).
    pub(crate) fn mag_db(&self, f: f64) -> f64 {
        let [b0, b1, _b2, a1, _a2] = fo_biquad(self);
        let w = 2.0 * std::f64::consts::PI * f / FS;
        let (s1, c1) = (-w).sin_cos();
        let num_re = b0 + b1 * c1;
        let num_im = b1 * s1;
        let den_re = 1.0 + a1 * c1;
        let den_im = a1 * s1;
        let d = den_re * den_re + den_im * den_im;
        let mag2 = (num_re * num_re + num_im * num_im) / d;
        10.0 * mag2.log10()
    }

    /// Complex response at `f` Hz as the cell runs it (5.23 coefficients).
    pub(crate) fn response(&self, f: f64) -> filter::Complex {
        tf_biquad(fo_biquad(self)).quantised().response(f, FS)
    }
}

/// Whether two first-order designs are equal (to detect control edits).
pub(crate) fn fo_eq(a: &FoDesign, b: &FoDesign) -> bool {
    a.kind == b.kind && a.freq_hz == b.freq_hz && a.gain_db == b.gain_db
}

/// First-order transfer-function biquad `[b0, b1, b2=0, a1, a2=0]`, normalized so a0 = 1
/// (`y = b0 x + b1 x1 - a1 y1`). Bilinear-transform designs at `fs = FS`.
pub(crate) fn fo_biquad(d: &FoDesign) -> [f64; 5] {
    let f0 = d.freq_hz.clamp(1.0, FS / 2.0 - 1.0);
    let w0 = 2.0 * std::f64::consts::PI * f0 / FS;
    // k = tan(w0/2) — bilinear pre-warp.
    let k = (w0 / 2.0).tan();
    let (b0, b1, a0, a1) = match d.kind {
        FoType::LowPass => {
            // H(s) = 1/(s+1), bilinear
            (k, k, k + 1.0, k - 1.0)
        }
        FoType::HighPass => (1.0, -1.0, k + 1.0, k - 1.0),
        FoType::Allpass => {
            // H(s) = (s-1)/(s+1)
            (k - 1.0, k + 1.0, k + 1.0, k - 1.0)
        }
        FoType::LowShelf => {
            let v = 10f64.powf(d.gain_db / 20.0);
            // boost/cut low frequencies; unity at high freq
            (v * k + 1.0, v * k - 1.0, k + 1.0, k - 1.0)
        }
        FoType::HighShelf => {
            let v = 10f64.powf(d.gain_db / 20.0);
            // boost/cut high frequencies; unity at DC
            (k + v, k - v, k + 1.0, k - 1.0)
        }
    };
    [b0 / a0, b1 / a0, 0.0, a1 / a0, 0.0]
}

// ===========================================================================================
// Limiter with Indicator (cell `limiterAlg`).
//
// Its 15 coeffs come from SigmaStudio's three real controls through `sigma100::params` (see
// docs/internals/PARAM-SEMANTICS.md): Threshold (dB) -> 10^(dB/20); RMS TC (dB/s) -> |1 - 10^(TC/(10*fs))|;
// Decay (integer 5..23) -> 2^-Decay and its complement 1 - 2^-(23-Decay); the other 11 are a fixed
// built-in limiting curve. Those values live in the node's `controls`; this design only holds what
// SigmaStudio doesn't have: the display ratio of the transfer-curve plot.

/// Limiter plot settings stored on a `limiterAlg` node (see `is_limiter`).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct LimiterDesign {
    /// Display-only compression ratio for the transfer-curve plot. The real cell's above-threshold
    /// characteristic is a FIXED built-in curve with no user ratio; this only shapes the plotted
    /// line so the knee is easy to read. It never changes the compiled coeffs.
    #[serde(default = "default_limiter_ratio")]
    pub(crate) ratio: f64,
}

fn default_limiter_ratio() -> f64 {
    10.0
}

impl LimiterDesign {
    pub(crate) fn new() -> Self {
        LimiterDesign { ratio: default_limiter_ratio() }
    }

    /// Static transfer characteristic drawn on the plot: output level (dB) vs input level (dB) for
    /// threshold `t_db`. Below threshold it's unity (out = in); above, `out = T + (in - T)/R` using
    /// the display-only ratio.
    pub(crate) fn out_db(&self, t_db: f64, in_db: f64) -> f64 {
        if in_db <= t_db {
            in_db
        } else {
            t_db + (in_db - t_db) / self.ratio.max(1.0)
        }
    }
}

impl App {
    /// Write an `EqDesign`'s biquads into a node's `params` in catalog order. The EQ cells' param
    /// layout is `["0B1","1B1","2B1","1A1","2A1"]` repeated per band, so for band `i`:
    ///     params[i*5+0] = b0
    ///     params[i*5+1] = b1
    ///     params[i*5+2] = b2
    ///     params[i*5+3] = -a1_tf   (stored "1A1": the NEGATED transfer-function a1)
    ///     params[i*5+4] = -a2_tf   (stored "2A1": the NEGATED transfer-function a2)
    /// i.e. the chip evaluates `y = b0 x + b1 x1 + b2 x2 + A1 y1 + A2 y2` with `A1=-a1_tf`,
    /// `A2=-a2_tf` (sign convention established for this chip; see docs/internals/CROSSOVER.md). The `biq`
    /// demo (an EQ1940Single) compiles byte-exact with exactly this order, proving the placement.
    pub(crate) fn write_eq_params(params: &mut [f64], design: &EqDesign) {
        for (i, band) in design.bands.iter().enumerate() {
            let base = i * 5;
            if base + 5 > params.len() {
                break;
            }
            let [b0, b1, b2, a1_tf, a2_tf] = eq_biquad(band);
            params[base] = b0;
            params[base + 1] = b1;
            params[base + 2] = b2;
            params[base + 3] = -a1_tf;
            params[base + 4] = -a2_tf;
        }
    }

    /// Write a `FoDesign`'s first-order biquad into a `FistOrderSingle` node's `params`. The cell's
    /// param layout is `["01","11","21"]` = `[b0, b1, a1]`; the chip evaluates
    /// `y = b0 x + b1 x1 + a1 y1`, so the stored `21` is the NEGATED transfer-function a1 (same sign
    /// convention as the EQ/crossover cells):
    ///
    /// ```text
    ///     params[0] = b0
    ///     params[1] = b1
    ///     params[2] = -a1_tf
    /// ```
    pub(crate) fn write_fo_params(params: &mut [f64], design: &FoDesign) {
        if params.len() < 3 {
            return;
        }
        let [b0, b1, _b2, a1_tf, _a2] = fo_biquad(design);
        params[0] = b0;
        params[1] = b1;
        params[2] = -a1_tf;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use filter::CrossoverType as T;

    fn biquads_close(a: [f64; 5], b: [f64; 5]) {
        for (x, y) in a.iter().zip(b) {
            assert!((x - y).abs() < 1e-12, "{a:?} vs {b:?}");
        }
    }

    #[test]
    fn eq_width_toggle_keeps_the_response() {
        for kind in [EqType::LowShelf, EqType::HighShelf, EqType::Bandpass, EqType::BandStop] {
            let mut band = EqBand::new(kind, 800.0, 6.0);
            band.q = 0.8;
            let native = band.width_mode();
            let before = eq_biquad(&band);
            assert!(band.toggle_width(), "{kind:?}");
            assert_eq!(band.width_mode(), Some(EqWidth::Q));
            biquads_close(before, eq_biquad(&band));
            assert!(band.toggle_width());
            assert_eq!(band.width_mode(), native);
            biquads_close(before, eq_biquad(&band));
        }
    }

    #[test]
    fn eq_types_without_alternative_width_do_not_toggle() {
        let mut p = EqBand::new(EqType::Peaking, 1000.0, 3.0);
        assert_eq!(p.alt_width(), None);
        assert!(!p.toggle_width());
        let bw = EqBand::new(EqType::ButterworthLowPass, 1000.0, 0.0);
        assert_eq!(bw.width_mode(), None);
    }

    #[test]
    fn every_eq_type_is_reachable_from_the_grouped_dropdown() {
        for &t in EQ_TYPES {
            let fam = EqFamily::of(t);
            assert!(EQ_FAMILIES.contains(&fam), "{t:?} has no dropdown entry");
            assert_eq!(fam.with_algo(EqAlgo::of(t)), t);
        }
    }

    #[test]
    fn bypassed_band_is_an_exact_pass_through() {
        let mut band = EqBand::new(EqType::Peaking, 1000.0, 9.0);
        assert!(eq_band_db(&band, 1000.0) > 8.0);
        band.bypass = true;
        assert_eq!(eq_biquad(&band), [1.0, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(eq_band_db(&band, 1000.0), 0.0);
    }

    /// Files saved before the width choice existed have no `width`: every `q` was a Q.
    #[test]
    fn legacy_bands_without_width_read_q_as_q() {
        let legacy = EqBand {
            kind: EqType::LowShelf,
            freq_hz: 200.0,
            gain_db: 4.0,
            q: 0.707,
            level_db: 0.0,
            width: None,
            bypass: false,
        };
        assert_eq!(legacy.width_mode(), Some(EqWidth::Q));
        let b = filter::sigma_eq::low_shelf_q(4.0, 200.0, 0.707, 0.0, FS);
        assert_eq!(eq_biquad(&legacy), [b.b0, b.b1, b.b2, b.a1, b.a2]);
    }

    /// A 0 dB parametric band is SigmaStudio's boost-bypass: a pure level, no recursion.
    #[test]
    fn flat_parametric_band_is_an_exact_bypass() {
        let mut band = EqBand::new(EqType::Peaking, 1000.0, 0.0);
        assert_eq!(eq_biquad(&band), [1.0, 0.0, 0.0, 0.0, 0.0]);
        band.level_db = -6.0;
        assert_eq!(eq_biquad(&band)[1..], [0.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn link_enable_moves_the_tied_corner() {
        let mut d = CrossoverDesign::new(true);
        d.set_corner(XoCorner::Low, 400.0);
        assert_eq!(d.xo.mid_low.freq, 400.0, "Low-Mid link");
        d.set_corner(XoCorner::MidHigh, 5000.0);
        assert_eq!(d.xo.high.freq, 5000.0, "Mid-High link");

        d.link_low = false;
        d.set_corner(XoCorner::Low, 300.0);
        assert_eq!(d.xo.mid_low.freq, 400.0, "unlinked corners move independently");
        d.link_low = true;
        d.sync_links();
        assert_eq!(d.xo.mid_low.freq, 300.0, "re-linking snaps the mid edge to the low corner");

        let mut two = CrossoverDesign::new(false);
        two.set_corner(XoCorner::High, 1200.0);
        assert_eq!(two.xo.low.freq, 1200.0, "Low-High link");
    }

    #[test]
    fn crossover_design_round_trips() {
        let mut d = CrossoverDesign::new(true);
        d.xo.mid_high.ty = T::Bessel18;
        d.xo.high_gain_db = -2.5;
        d.link_high = false;
        let bytes = rmp_serde::to_vec_named(&d).unwrap();
        assert_eq!(rmp_serde::from_slice::<CrossoverDesign>(&bytes).unwrap(), d);
    }

    /// Projects saved before per-band types stored one `FilterType` per band and let the MID band
    /// follow its neighbours' corners.
    #[test]
    fn loads_the_earlier_v1_band_list() {
        #[derive(serde::Serialize)]
        struct OldBand {
            kind: &'static str,
            corner_hz: f64,
            gain_db: f64,
            filter: &'static str,
            invert: bool,
            link: bool,
        }
        #[derive(serde::Serialize)]
        struct Old {
            bands: Vec<OldBand>,
        }
        let band = |kind, corner_hz, gain_db, filter, invert| OldBand {
            kind,
            corner_hz,
            gain_db,
            filter,
            invert,
            link: false,
        };
        let old = Old {
            bands: vec![
                band("Low", 250.0, 1.0, "LinkwitzRiley4", true),
                band("Mid", 0.0, -2.0, "Bessel2", false),
                band("High", 3000.0, 0.5, "Butterworth1", true),
            ],
        };
        let d: CrossoverDesign = rmp_serde::from_slice(&rmp_serde::to_vec_named(&old).unwrap()).unwrap();
        let x = d.xo;
        assert_eq!(x.ways, filter::Ways::Three);
        assert_eq!(
            (x.low.ty, x.low.freq, x.low_gain_db, x.low_invert),
            (T::LinkwitzRiley24, 250.0, 1.0, true)
        );
        assert_eq!((x.mid_low.ty, x.mid_low.freq), (T::Bessel12, 250.0));
        assert_eq!((x.mid_high.ty, x.mid_high.freq, x.mid_gain_db), (T::Bessel12, 3000.0, -2.0));
        assert_eq!(
            (x.high.ty, x.high.freq, x.high_gain_db, x.high_invert),
            (T::Butterworth12, 3000.0, 0.5, true)
        );
    }
}
