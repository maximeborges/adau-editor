//! `Native.Crossover`: a crossover of 2 to [`MAX_WAYS`] ways on N channels, single or double
//! precision, one design and one coefficient set shared by every channel.
//!
//! **Bands and splits.** `ways` bands, LOW first, separated by `ways − 1` [`Split`]s. Split `k`
//! sits between band `k` and band `k + 1` and has two edges, as SigmaStudio's crossover cells do:
//! the low-pass ending band `k` and the high-pass starting band `k + 1`, each with its own type and
//! corner. So the LOW band is the low-pass of split 0, band `k` the high-pass of split `k − 1`
//! followed by the low-pass of split `k`, the HIGH band the high-pass of the last split. A band's
//! gain scales its first section (the MID band's high-pass, as SigmaStudio's 3-way does). A
//! **linked** split has one corner: both edges take the low-pass edge's frequency.
//!
//! **2 and 3 ways** are SigmaStudio's `CrossoverFilter{2,3}WayAlg{SP,DP}`: one mono cell per
//! channel, with the same design and its own copy of the coefficients. The body is that cell's code
//! per channel ([`filter::crossover_ir_body_channels`], ported from its `get_Code`), so the design
//! math is SigmaStudio's, bit for bit ([`filter::crossover_sections`]). **More ways** have no
//! SigmaStudio cell: the same section code and design math on more bands
//! ([`filter::crossover_bands_ir_body_folded`]); the block is its own reference (Compatible mode
//! compiles it too, `native::own_reference`) and it is validated functionally (class C).
//!
//! **Folding** (`fold`, default on): SigmaStudio's code copies the input into each band's own
//! input history through a polarity tap (`LowInvert`, `HighInvert` or the ROM constant 1.0), a NOP
//! and a store: 3 instructions and 2–3 data words per band and channel. Folded, every band's first
//! section reads the channel's input history directly (a shift register on the input pin, the
//! `EQ1940` idiom) and the band's polarity is multiplied into that section's B coefficients
//! ([`filter::crossover_bands_ir_body_folded`], [`filter::crossover_coeff_layout_folded`]). The
//! 5.23 encoder rounds symmetrically and the core's products are exact, so this is bit-identical to
//! the tap (class A), except for the one input word the tap cannot negate (−16.0, which
//! SigmaStudio's store saturates; the folded block uses the exact value). The band gain needs no
//! folding: SigmaStudio's design already scales the band's first section. Unfolded code exists for
//! 2 and 3 ways only (it is SigmaStudio's); beyond, `fold` has no effect.
//!
//! **Polarity on every band**: SigmaStudio can only invert LOW (and HIGH on a 3-way). Folded, any
//! band's polarity is a free parameter write. Its reference for an inverted MID band or 2-way HIGH
//! band is the crossover cell followed by an `EQ1940Invert` on that band, as a SigmaStudio user
//! wires it: the folded block inverts at the band's input rather than its output, so its rounding
//! differs (class B, bound in `engine/tests/native_crossover.rs`). Unfolded (`fold: false`, the
//! verification path), the block emits the same `EQ1940Invert` code, so there such an inversion is
//! structural (it adds code), as it is in Compatible mode.
//!
//! **Phase aligned** (`phase_aligned`, 3 ways and more, Linkwitz-Riley splits): the bands add up
//! flat. In parallel (SigmaStudio's 3-way structure, kept for N ways) band `k` is split `k − 1`'s
//! high-pass then split `k`'s low-pass, so near a corner the farther bands add in another phase
//! and the sum dips (−4.7 dB for a 4-way Linkwitz-Riley 24 at 80 / 200 / 1200 Hz). Aligned, the
//! splits are chained: split `k` runs on split `k − 1`'s high-pass output (computed once and
//! shared, so no extra edge sections), and every band below a split is delayed by that split's
//! all-pass (`LP ± HP` of a Linkwitz-Riley split, [`filter::linkwitz_riley_allpass`]). From the
//! top split down, the bands above split `k` add up to the product of the all-passes above it, so
//! the whole sum is the product of every split's all-pass: flat in magnitude. Costs one all-pass
//! per (band, split above it): `(N − 1)(N − 2) / 2` per channel, each half a Linkwitz-Riley edge's
//! sections. Other edge types have no all-pass sum, so there the option has no effect
//! ([`Crossover::can_phase_align`]). No SigmaStudio equivalent: the block is its own reference.
//!
//! **Structural**: `channels`, the way count, `precision`, `fold` (2 and 3 ways), phase alignment
//! (where it applies, [`Crossover::aligned`]), and each edge
//! type's *section shape* ([`section_shape`]: how many sections and which are first order, which
//! sets the code and the coefficient names). Changing an edge between types of the same shape
//! (Linkwitz-Riley 24 ⇄ Butterworth 24 ⇄ Bessel 24, Butterworth 12 ⇄ Bessel 12, Butterworth 18 ⇄
//! Bessel 18) is a parameter write, unless it turns phase alignment on or off; any other type
//! change rebuilds the program. **Tunable**:
//! corners, band gains, polarity (except as above when unfolded or in Compatible mode), and the
//! links.

use super::{
    eq::Precision, own_reference, Body, NativeBlock, NativeControl, NativeGen, NativeSetting, Reference,
    SettingKind,
};
use crate::filter::{self, Biquad, Complex, CrossoverEdge, CrossoverType, Pass, Ways, XoChain, FS_DEFAULT};
use crate::schematic::{Ic, PinRef};
use serde::{Deserialize, Serialize};

/// Class name.
pub const CLASS: &str = "Native.Crossover";

/// Most channels one block takes.
pub const MAX_CHANNELS: u16 = filter::CROSSOVER_MAX_CHANNELS;

/// Most bands per channel. A stereo 6-way crossover feeds all 12 outputs of the ADAU1701 (4 DACs,
/// 8 serial outputs), and still fits the program memory with the steepest type everywhere
/// (Linkwitz-Riley 48, double precision: 406 instructions per channel); see NATIVE.md for the
/// instruction budget per way.
pub const MAX_WAYS: usize = 6;

/// The SigmaStudio cells this block replaces (with `EQ1940Invert` after a band, for polarity).
pub const REPLACES: &[&str] = &[
    "CrossoverFilter2WayAlgSP",
    "CrossoverFilter2WayAlgDP",
    "CrossoverFilter3WayAlgSP",
    "CrossoverFilter3WayAlgDP",
];

/// Band gain range (dB): SigmaStudio's editor allows ±10 dB; wider attenuation is allowed, and
/// +12 dB keeps every B coefficient well inside 5.23.
pub const GAIN_RANGE_DB: (f64, f64) = (-60.0, 12.0);

/// SigmaStudio's cell for an inverted band it has no polarity coefficient for.
const INVERT_CLASS: &str = "EQ1940Invert";

/// The edge type of a freshly placed crossover (SigmaStudio's crossover editor default).
const DEFAULT_TYPE: CrossoverType = CrossoverType::LinkwitzRiley24;

/// The boundary between two neighbouring bands: the low-pass ending the lower band and the
/// high-pass starting the upper one.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Split {
    /// The lower band's low-pass edge. Type: structural by [`section_shape`] only; corner: tunable.
    pub low_pass: CrossoverEdge,
    /// The upper band's high-pass edge.
    pub high_pass: CrossoverEdge,
    /// One corner for both edges (the low-pass edge's), so the bands meet. Tunable.
    pub linked: bool,
}

impl Split {
    /// Both edges of type `ty` at `freq`, linked.
    pub fn new(ty: CrossoverType, freq: f64) -> Split {
        let e = CrossoverEdge::new(ty, freq);
        Split { low_pass: e, high_pass: e, linked: true }
    }
}

/// One output band's gain and polarity.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Band {
    /// Gain (dB, [`GAIN_RANGE_DB`]) on the band's first section. Tunable.
    pub gain_db: f64,
    /// Polarity. Tunable (see the module docs when unfolded or in Compatible mode).
    pub invert: bool,
}

/// Settings of a [`CLASS`] block. Serialized with the way count (`ways`, a number), the splits and
/// the bands; files from before N-way crossovers (`ways: "Two" | "Three"` and the fixed
/// LOW / MID / HIGH fields) load as the same crossover (`Saved`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "Saved", into = "Saved")]
pub struct Crossover {
    /// Channels split by the one design (1..=[`MAX_CHANNELS`]). Structural.
    pub channels: u16,
    /// Section precision (`…AlgSP` / `…AlgDP` code). Structural.
    pub precision: Precision,
    /// Fold the polarity taps into the first sections (see the module docs). Structural.
    pub fold: bool,
    /// The splits, lowest first: one fewer than [`Crossover::bands`].
    pub splits: Vec<Split>,
    /// The bands, LOW first: the way count (2..=[`MAX_WAYS`]). Structural.
    pub bands: Vec<Band>,
    /// Phase-aligned bands (see the module docs): chained splits plus all-passes, so Linkwitz-Riley
    /// bands add up flat. Used from 3 ways when every split can be aligned
    /// ([`Crossover::can_phase_align`]); off in files from before it. Structural.
    pub phase_aligned: bool,
}

impl Default for Crossover {
    /// SigmaStudio's freshly placed crossover (Linkwitz-Riley 24 at 800 Hz, linked), double
    /// precision, folded, in stereo: a speaker is usually split in pairs.
    fn default() -> Crossover {
        Crossover::two_way(2)
    }
}

impl Crossover {
    /// A 2-way Linkwitz-Riley 24 split at 800 Hz (SigmaStudio's crossover editor default).
    pub fn two_way(channels: u16) -> Crossover {
        Crossover {
            channels,
            precision: Precision::Double,
            fold: true,
            splits: vec![Split::new(DEFAULT_TYPE, 800.0)],
            bands: vec![Band::default(); 2],
            phase_aligned: false,
        }
    }

    /// A 3-way Linkwitz-Riley 24 split at 250 Hz / 3 kHz, both splits linked.
    pub fn three_way(channels: u16) -> Crossover {
        Crossover {
            splits: vec![Split::new(DEFAULT_TYPE, 250.0), Split::new(DEFAULT_TYPE, 3000.0)],
            bands: vec![Band::default(); 3],
            ..Crossover::two_way(channels)
        }
    }

    /// A `ways`-way Linkwitz-Riley 24 crossover (clamped to 2..=[`MAX_WAYS`]), linked, at usual
    /// loudspeaker corners: [`Crossover::two_way`], [`Crossover::three_way`], then 120 Hz / 600 Hz
    /// / 3.5 kHz, 80 Hz / 300 Hz / 1.2 kHz / 5 kHz and 60 Hz / 200 Hz / 700 Hz / 2.5 kHz / 8 kHz.
    pub fn with_ways(channels: u16, ways: usize) -> Crossover {
        let corners: &[f64] = match ways {
            0..=2 => return Crossover::two_way(channels),
            3 => return Crossover::three_way(channels),
            4 => &[120.0, 600.0, 3500.0],
            5 => &[80.0, 300.0, 1200.0, 5000.0],
            _ => &[60.0, 200.0, 700.0, 2500.0, 8000.0],
        };
        Crossover {
            splits: corners.iter().map(|&f| Split::new(DEFAULT_TYPE, f)).collect(),
            bands: vec![Band::default(); corners.len() + 1],
            ..Crossover::two_way(channels)
        }
    }

    /// The settings of SigmaStudio crossover `design` on `channels` channels (a later "convert to
    /// native" of a `CrossoverFilter…` cell with `repeat` = channels). Splits are unlinked: the
    /// corners are taken as they are.
    pub fn from_design(design: &filter::Crossover, channels: u16, precision: Precision) -> Crossover {
        let split = |low_pass, high_pass| Split { low_pass, high_pass, linked: false };
        let band = |gain_db, invert| Band { gain_db, invert };
        let (splits, bands) = match design.ways {
            Ways::Two => (
                vec![split(design.low, design.high)],
                vec![band(design.low_gain_db, design.low_invert), band(design.high_gain_db, false)],
            ),
            Ways::Three => (
                vec![split(design.low, design.mid_low), split(design.mid_high, design.high)],
                vec![
                    band(design.low_gain_db, design.low_invert),
                    band(design.mid_gain_db, false),
                    band(design.high_gain_db, design.high_invert),
                ],
            ),
        };
        Crossover { channels, precision, fold: true, splits, bands, phase_aligned: false }
    }

    /// Number of output bands per channel (the way count).
    pub fn ways(&self) -> usize {
        self.bands.len()
    }

    /// Number of output bands per channel ([`Crossover::ways`]).
    pub fn band_count(&self) -> usize {
        self.ways()
    }

    /// Change the way count to `ways` (clamped to 2..=[`MAX_WAYS`]), keeping every band and split
    /// that still exists: bands are added and removed at the top. A new top band starts as the old
    /// HIGH band's high-pass followed by a low-pass at a new split two octaves above the last
    /// corner, or halfway (in octaves) to 20 kHz if that is lower, with the last split's types,
    /// linked; removing bands drops the top ones, so the band below the last one kept becomes the
    /// HIGH band (its high-pass only).
    pub fn set_ways(&mut self, ways: usize) {
        let ways = ways.clamp(2, MAX_WAYS);
        self.bands.resize(ways, Band::default());
        self.splits.truncate(ways - 1);
        while self.splits.len() + 1 < ways {
            let last = self.splits.last().copied().unwrap_or_else(|| Split::new(DEFAULT_TYPE, 800.0));
            let f = last.low_pass.freq;
            let f = if f.is_finite() && f > 0.0 { f } else { 1000.0 };
            let freq = if f < 19_000.0 {
                (4.0 * f).min((f * 20_000.0).sqrt())
            } else {
                (f * 1.1).min(FS_DEFAULT / 2.0 - 1.0)
            };
            self.splits.push(Split {
                low_pass: CrossoverEdge::new(last.low_pass.ty, freq),
                high_pass: CrossoverEdge::new(last.high_pass.ty, freq),
                linked: true,
            });
        }
    }

    /// Whether SigmaStudio has a crossover cell with this many ways (2 or 3).
    pub fn has_sigma_cell(&self) -> bool {
        matches!(self.ways(), 2 | 3)
    }

    /// Whether the body is the folded one (always beyond 3 ways and when phase aligned: unfolded
    /// code is SigmaStudio's).
    pub fn folded(&self) -> bool {
        self.fold || !self.has_sigma_cell() || self.aligned()
    }

    /// Whether every split can be phase aligned: both of its edges Linkwitz-Riley of the same
    /// order, whose low-pass and high-pass add up to an all-pass
    /// ([`filter::linkwitz_riley_allpass`]). Other types don't: their bands don't add up to an
    /// all-pass at the split, so there is nothing to align the other bands to.
    pub fn can_phase_align(&self) -> bool {
        self.splits.iter().all(|s| s.low_pass.ty.is_linkwitz_riley() && s.low_pass.ty == s.high_pass.ty)
    }

    /// Whether the program is phase aligned: [`Crossover::phase_aligned`] on, 3 ways or more (a
    /// 2-way is aligned as it is) and [`Crossover::can_phase_align`].
    pub fn aligned(&self) -> bool {
        self.phase_aligned && self.ways() >= 3 && self.can_phase_align()
    }

    /// The split edges every channel runs, with the links applied and the values made safe
    /// (non-finite values take 1 kHz, corners are clamped to 1 Hz..fs/2 − 1 Hz) so a damaged
    /// project still compiles and the section shapes depend on the edge types only.
    fn edges_used(&self) -> Vec<(CrossoverEdge, CrossoverEdge)> {
        let freq = |f: f64| if f.is_finite() { f } else { 1000.0 }.clamp(1.0, FS_DEFAULT / 2.0 - 1.0);
        let edge = |e: CrossoverEdge| CrossoverEdge::new(e.ty, freq(e.freq));
        self.splits
            .iter()
            .map(|s| {
                let (lp, mut hp) = (edge(s.low_pass), edge(s.high_pass));
                if s.linked {
                    hp.freq = lp.freq;
                }
                (lp, hp)
            })
            .collect()
    }

    /// Band `b`'s gain, made safe (non-finite: 0 dB; clamped to [`GAIN_RANGE_DB`]).
    fn gain_used(&self, b: usize) -> f64 {
        let g = self.bands.get(b).map_or(0.0, |b| b.gain_db);
        if g.is_finite() { g } else { 0.0 }.clamp(GAIN_RANGE_DB.0, GAIN_RANGE_DB.1)
    }

    /// The design as SigmaStudio's 2- or 3-way crossover stores it (`None` beyond 3 ways, or when
    /// the splits don't match the bands), links applied and values made safe as for the program.
    /// Polarity is SigmaStudio's (`low_invert`, and `high_invert` on a 3-way); see
    /// [`Crossover::band_signs`] for every band's.
    pub fn design(&self) -> Option<filter::Crossover> {
        if !self.has_sigma_cell() || self.splits.len() + 1 != self.bands.len() {
            return None;
        }
        let e = self.edges_used();
        let (low, low_invert) = (e[0].0, self.bands[0].invert);
        Some(match self.ways() {
            2 => filter::Crossover {
                ways: Ways::Two,
                low,
                low_gain_db: self.gain_used(0),
                low_invert,
                // SigmaStudio's 2-way leaves the MID edges as its 3-way would have them.
                mid_low: low,
                mid_high: e[0].1,
                mid_gain_db: 0.0,
                high: e[0].1,
                high_gain_db: self.gain_used(1),
                high_invert: false,
                fs: FS_DEFAULT,
            },
            _ => filter::Crossover {
                ways: Ways::Three,
                low,
                low_gain_db: self.gain_used(0),
                low_invert,
                mid_low: e[0].1,
                mid_high: e[1].0,
                mid_gain_db: self.gain_used(1),
                high: e[1].1,
                high_gain_db: self.gain_used(2),
                high_invert: self.bands[2].invert,
                fs: FS_DEFAULT,
            },
        })
    }

    /// Every band's sections, LOW first (SigmaStudio's `writeFilterData` order for 2 and 3 ways):
    /// the LOW band is split 0's low-pass, band `k` split `k − 1`'s high-pass then split `k`'s
    /// low-pass, the HIGH band the last split's high-pass; each band's gain on its first section.
    pub fn band_sections(&self) -> Vec<Vec<Biquad>> {
        let e = self.edges_used();
        let edge =
            |x: CrossoverEdge, pass, gain| filter::crossover_sections(x.ty, pass, x.freq, gain, FS_DEFAULT);
        (0..self.ways())
            .map(|b| {
                let mut s = Vec::new();
                if let Some(&(_, hp)) = b.checked_sub(1).and_then(|k| e.get(k)) {
                    s.extend(edge(hp, Pass::High, self.gain_used(b)));
                }
                if let Some(&(lp, _)) = e.get(b) {
                    s.extend(edge(lp, Pass::Low, if b == 0 { self.gain_used(b) } else { 0.0 }));
                }
                s
            })
            .collect()
    }

    /// Magnitude response (dB) of band `band` at `freq` Hz, as compiled ([`Crossover::band_responses`]).
    pub fn band_response_db(&self, band: usize, freq: f64) -> f64 {
        self.band_responses(freq).get(band).map_or(f64::NEG_INFINITY, |h| h.db())
    }

    /// Every band's complex response at `freq` Hz, LOW first, as the block runs it: the chains it
    /// compiles ([`Crossover::chains`]: parallel or phase aligned), 5.23 coefficients, band gain
    /// and polarity. The same for every channel.
    pub fn band_responses(&self, freq: f64) -> Vec<Complex> {
        filter::crossover_chain_responses(&self.chains(), freq, FS_DEFAULT)
    }

    /// The bands' sum at `freq` Hz (what the outputs add up to when mixed back together).
    pub fn sum_response(&self, freq: f64) -> Complex {
        self.band_responses(freq).into_iter().sum()
    }

    /// The section chains every channel runs, in program order (see [`XoChain`]): one chain per
    /// band reading the input ([`Crossover::band_sections`]), or, phase aligned
    /// ([`Crossover::aligned`]), chained splits with all-passes.
    pub fn chains(&self) -> Vec<XoChain> {
        self.chain_plan().into_iter().map(|(c, _)| c).collect()
    }

    /// [`Crossover::chains`] with, per section, the split it belongs to (its edge or all-pass).
    ///
    /// Phase aligned, split `k` runs on the high side of split `k − 1`: band `k` is split `k`'s
    /// low-pass (with the band's gain and polarity) reading split `k − 1`'s high-pass, followed by
    /// the all-pass of every split above it; split `k`'s high-pass feeds split `k + 1` and is the
    /// HIGH band for the last split (the HIGH band's gain and polarity on it). The program order
    /// is band 0, high-pass 0, band 1, high-pass 1, …, so every chain follows the one it reads.
    fn chain_plan(&self) -> Vec<(XoChain, Vec<usize>)> {
        let signs = self.band_signs();
        if !self.aligned() {
            let e = self.edges_used();
            return self
                .band_sections()
                .into_iter()
                .enumerate()
                .map(|(b, sections)| {
                    // A band is split b − 1's high-pass then split b's low-pass.
                    let hp = if b == 0 { 0 } else { section_shape(e[b - 1].1.ty).len() };
                    let split = (0..sections.len()).map(|j| if j < hp { b - 1 } else { b }).collect();
                    let chain = XoChain { sections, from: None, band: Some(b), sign: signs[b] };
                    (chain, split)
                })
                .collect();
        }
        let e = self.edges_used();
        let last = e.len() - 1;
        let edge =
            |x: CrossoverEdge, pass, gain| filter::crossover_sections(x.ty, pass, x.freq, gain, FS_DEFAULT);
        let mut plan = Vec::new();
        let mut high_side = None;
        for (k, &(lp, hp)) in e.iter().enumerate() {
            let mut sections = edge(lp, Pass::Low, self.gain_used(k));
            let mut split = vec![k; sections.len()];
            for (j, &(above, _)) in e.iter().enumerate().skip(k + 1) {
                let ap = filter::linkwitz_riley_allpass(above.ty, above.freq, FS_DEFAULT).unwrap_or_default();
                split.extend(std::iter::repeat_n(j, ap.len()));
                sections.extend(ap);
            }
            plan.push((XoChain { sections, from: high_side, band: Some(k), sign: signs[k] }, split));
            let top = k == last;
            let sections = edge(hp, Pass::High, if top { self.gain_used(k + 1) } else { 0.0 });
            let split = vec![k; sections.len()];
            let (band, sign) = if top { (Some(k + 1), signs[k + 1]) } else { (None, 1.0) };
            plan.push((XoChain { sections, from: high_side, band, sign }, split));
            high_side = Some(plan.len() - 1);
        }
        plan
    }

    /// Coefficient indices (declaration order) of every section, by chain, with its split.
    fn section_coeffs(&self) -> Vec<ChainCoeffs> {
        // Unfolded, SigmaStudio's `LowInvert` [`HighInvert`] come first.
        let mut next = if self.folded() { 0 } else { self.ways() - 1 };
        self.chain_plan()
            .into_iter()
            .map(|(chain, split)| {
                let secs = chain
                    .sections
                    .iter()
                    .zip(split)
                    .map(|(s, k)| {
                        let n = if s.b2 == 0.0 && s.a2 == 0.0 { 3 } else { 5 };
                        next += n;
                        (k, (next - n..next).collect())
                    })
                    .collect();
                (chain.band, secs)
            })
            .collect()
    }

    /// Coefficient indices of every section of split `k` (its edges and its all-passes).
    fn split_coeffs(&self, k: usize) -> Vec<usize> {
        let mut v: Vec<usize> = self
            .section_coeffs()
            .into_iter()
            .flat_map(|(_, secs)| secs)
            .filter(|(s, _)| *s == k)
            .flat_map(|(_, c)| c)
            .collect();
        v.sort_unstable();
        v
    }

    /// Every band's polarity (±1), LOW first.
    pub fn band_signs(&self) -> Vec<f64> {
        self.bands.iter().map(|b| if b.invert { -1.0 } else { 1.0 }).collect()
    }

    /// Bands SigmaStudio's crossover cell cannot invert (no polarity coefficient) that are
    /// inverted: a 2-way's HIGH band, a 3-way's MID band. Their reference (and the unfolded block)
    /// adds an `EQ1940Invert` stage. None beyond 3 ways (no SigmaStudio cell).
    pub fn extra_inverts(&self) -> Vec<usize> {
        match self.ways() {
            2 | 3 if self.bands[1].invert => vec![1],
            _ => Vec::new(),
        }
    }

    /// Whether band `b`'s polarity is a word of SigmaStudio's cell (LOW, and HIGH on a 3-way).
    fn sigma_invert_word(&self, b: usize) -> bool {
        b == 0 || (self.ways() == 3 && b == 2)
    }

    /// The edges in use, by split (low-pass, then high-pass).
    fn edges(&self) -> Vec<CrossoverEdge> {
        self.splits.iter().flat_map(|s| [s.low_pass, s.high_pass]).collect()
    }

    fn dp(&self) -> bool {
        self.precision == Precision::Double
    }

    /// The SigmaStudio cell class for one channel of a 2- or 3-way crossover.
    pub fn reference_class(&self) -> String {
        let w = if self.ways() == 3 { 3 } else { 2 };
        let p = if self.dp() { "DP" } else { "SP" };
        format!("CrossoverFilter{w}WayAlg{p}")
    }

    /// Coefficient indices (declaration order) of the chain driving each band, LOW first.
    fn band_coeffs(&self) -> Vec<Vec<usize>> {
        let mut out = vec![Vec::new(); self.ways()];
        for (band, secs) in self.section_coeffs() {
            if let Some(b) = band.filter(|&b| b < out.len()) {
                out[b] = secs.into_iter().flat_map(|(_, c)| c).collect();
            }
        }
        out
    }

    /// The bands' names, LOW first: Low, High; Low, Mid, High; past 3 ways the middle bands are
    /// Mid A, Mid B, …
    pub fn band_names(&self) -> Vec<String> {
        band_names(self.ways())
    }

    /// The control labels of split `k`'s two corners: the lower band's upper corner, the upper
    /// band's lower corner ("Low Frequency" / "Mid Low Frequency" on a 3-way's first split).
    fn corner_labels(&self, k: usize) -> [String; 2] {
        let names = self.band_names();
        let nb = names.len();
        let lower =
            if k == 0 { format!("{} Frequency", names[0]) } else { format!("{} High Frequency", names[k]) };
        let upper = if k + 2 == nb {
            format!("{} Frequency", names[k + 1])
        } else {
            format!("{} Low Frequency", names[k + 1])
        };
        [lower, upper]
    }

    /// Set split `k`'s low-pass (`high: false`) or high-pass corner; a linked split moves both.
    pub fn set_corner(&mut self, k: usize, high: bool, hz: f64) {
        let Some(s) = self.splits.get_mut(k) else { return };
        if s.linked || !high {
            s.low_pass.freq = hz;
        }
        if s.linked || high {
            s.high_pass.freq = hz;
        }
    }

    /// Whether the settings are consistent (a channel and way count in range, one split fewer than
    /// bands); `sanitize` makes them so.
    fn check(&self) -> Result<(), String> {
        let n = self.channels;
        if !(1..=MAX_CHANNELS).contains(&n) {
            return Err(format!("{CLASS}: {n} channels (1..={MAX_CHANNELS})"));
        }
        let w = self.ways();
        if !(2..=MAX_WAYS).contains(&w) || self.splits.len() + 1 != w {
            return Err(format!("{CLASS}: {w} bands and {} splits (2..={MAX_WAYS} ways)", self.splits.len()));
        }
        Ok(())
    }
}

/// A chain's output band and, per section, its split and coefficient indices.
type ChainCoeffs = (Option<usize>, Vec<(usize, Vec<usize>)>);

/// The names of `ways` bands, LOW first (see [`Crossover::band_names`]).
pub fn band_names(ways: usize) -> Vec<String> {
    match ways {
        0..=2 => vec!["Low".into(), "High".into()],
        3 => vec!["Low".into(), "Mid".into(), "High".into()],
        n => std::iter::once("Low".to_string())
            .chain((0..n - 2).map(|k| format!("Mid {}", (b'A' + k as u8) as char)))
            .chain(std::iter::once("High".to_string()))
            .collect(),
    }
}

/// The section shape of one edge of type `ty`: per section, whether it is first order (3
/// coefficients, no `zm2` state) rather than a biquad. Equal shapes ⇔ the same code and coefficient
/// names, so a type change between equal shapes is a parameter write.
pub fn section_shape(ty: CrossoverType) -> &'static [bool] {
    use CrossoverType::*;
    match ty {
        LinkwitzRiley12 => &[true, true],
        LinkwitzRiley24 | Butterworth24 | Bessel24 => &[false, false],
        LinkwitzRiley36 => &[false, true, false, true],
        LinkwitzRiley48 => &[false, false, false, false],
        Butterworth12 | Bessel12 => &[false],
        Butterworth18 | Bessel18 => &[false, true],
    }
}

/// Strip the `_@inst` placeholders off the crossover generator's names: native coefficient and
/// data names carry none (the compiler makes them instance-local), so the `spi_map` reads
/// `Crossover1_B0_0`.
fn native_line(l: String) -> String {
    l.replace("_@inst", "")
}

impl NativeGen for Crossover {
    fn class(&self) -> &'static str {
        CLASS
    }

    fn pins(&self) -> (Vec<String>, Vec<String>) {
        let n = self.channels as usize;
        let names = self.band_names();
        if n == 1 {
            return (vec!["Input".into()], names);
        }
        (
            (1..=n).map(|c| format!("Input {c}")).collect(),
            (1..=n).flat_map(|c| names.iter().map(move |b| format!("{b} {c}"))).collect(),
        )
    }

    fn body(&self) -> Result<Body, String> {
        self.check()?;
        let n = self.channels;
        let (lines, layout) = if self.folded() {
            filter::crossover_chains_ir_body(&self.chains(), self.dp(), n)
        } else {
            let x = self.design().ok_or_else(|| format!("{CLASS}: no unfolded code past 3 ways"))?;
            filter::crossover_ir_body_channels(&x, self.dp(), n)
        };
        let mut lines: Vec<String> =
            lines.into_iter().filter(|l| l != "START_CELL").map(native_line).collect();
        let extra = if self.folded() { Vec::new() } else { self.extra_inverts() };
        if !extra.is_empty() {
            // Unfolded: SigmaStudio's code, then `EQ1940Invert`'s per channel on each band the cell
            // can't invert. The band's last section writes `band_out` instead of the pin.
            let nb = self.band_count();
            let last_coeff = lines.iter().rposition(|l| l.starts_with("#define_spi_coeff")).unwrap_or(0);
            let name = |b: usize| if b == nb - 1 { "HighInvert" } else { "MidInvert" };
            for (k, &b) in extra.iter().enumerate() {
                lines.insert(last_coeff + 1 + k, format!("#define_spi_coeff {} @auto_coeff", name(b)));
            }
            for ch in 0..n as usize {
                for &b in &extra {
                    let (pin, inner) = (format!("O{}_out", ch * nb + b), format!("band_out_b{b}_c{ch}"));
                    let store = format!("data[{pin}] = accum0;");
                    if let Some(l) = lines.iter_mut().find(|l| **l == store) {
                        *l = format!("data[{inner}] = accum0;");
                    }
                    let code = lines.iter().position(|l| !l.starts_with('#')).unwrap_or(lines.len());
                    lines.insert(code, format!("#define_data {inner} auto"));
                    lines.push(format!("accum0 = 0 + coeff[{}]*data[{inner}];", name(b)));
                    lines.push(store);
                }
            }
        }
        Ok(Body { lines, layout })
    }

    fn coeff_values(&self) -> Vec<f64> {
        if self.folded() {
            return filter::crossover_chains_coeff_layout(&self.chains())
                .into_iter()
                .map(|(_, v)| v)
                .collect();
        }
        let Some(x) = self.design() else { return Vec::new() };
        let mut v: Vec<f64> = x.coeff_layout(None).into_iter().map(|(_, v)| v).collect();
        v.extend(self.extra_inverts().iter().map(|_| -1.0));
        v
    }

    fn structure_key(&self) -> String {
        let shapes: Vec<String> = self
            .edges()
            .iter()
            .map(|e| section_shape(e.ty).iter().map(|&fo| if fo { '1' } else { '2' }).collect())
            .collect();
        let mut key = format!(
            "{CLASS} channels={} ways={} precision={:?} fold={} shapes={}",
            self.channels,
            self.ways(),
            self.precision,
            self.folded(),
            shapes.join(",")
        );
        if !self.folded() {
            key += &format!(" extra_inverts={:?}", self.extra_inverts());
        }
        if self.aligned() {
            key += " aligned";
        }
        key
    }

    /// Per split, its two corners (lower band's, then upper band's; a linked split moves both),
    /// then one gain per band.
    fn controls(&self) -> Vec<NativeControl> {
        let coeffs = self.band_coeffs();
        let defaults = Crossover::with_ways(1, self.ways());
        let mut out = Vec::new();
        for k in 0..self.splits.len() {
            let default = defaults.splits.get(k).map_or(1000.0, |s| s.low_pass.freq);
            // Parallel: both bands of the split (as before); aligned: the split's own sections.
            let corner_coeffs: Vec<usize> = if self.aligned() {
                self.split_coeffs(k)
            } else {
                [k, k + 1].iter().flat_map(|&b| coeffs.get(b).cloned().unwrap_or_default()).collect()
            };
            for label in self.corner_labels(k) {
                out.push(NativeControl {
                    label,
                    unit: Some("Hz"),
                    min: 20.0,
                    max: 20_000.0,
                    hard_min: 1.0,
                    hard_max: FS_DEFAULT / 2.0 - 1.0,
                    default,
                    coeffs: corner_coeffs.clone(),
                });
            }
        }
        for (b, name) in self.band_names().iter().enumerate() {
            out.push(NativeControl {
                label: format!("{name} Gain"),
                unit: Some("dB"),
                min: -10.0,
                max: 10.0,
                hard_min: GAIN_RANGE_DB.0,
                hard_max: GAIN_RANGE_DB.1,
                default: 0.0,
                coeffs: coeffs.get(b).cloned().unwrap_or_default(),
            });
        }
        out
    }

    fn control_value(&self, k: usize) -> Option<f64> {
        let nf = 2 * self.splits.len();
        if k < nf {
            let s = &self.splits[k / 2];
            return Some(if k.is_multiple_of(2) { s.low_pass.freq } else { s.high_pass.freq });
        }
        self.bands.get(k - nf).map(|b| b.gain_db)
    }

    fn set_control(&mut self, k: usize, value: f64) -> bool {
        let nf = 2 * self.splits.len();
        if k < nf {
            self.set_corner(k / 2, k % 2 == 1, value);
            return true;
        }
        match self.bands.get_mut(k - nf) {
            Some(b) => {
                b.gain_db = value;
                true
            }
            None => false,
        }
    }

    /// Channels, Ways, Precision (structural), then one Invert flag per band: tunable for bands
    /// SigmaStudio's cell has a polarity word for (LOW, a 3-way's HIGH: that word, or the folded
    /// first section) and for every band past 3 ways (folded, its own reference); structural for
    /// a 2/3-way's MID and 2-way HIGH, which add an `EQ1940Invert` after the band in Compatible
    /// mode (and unfolded) even though the folded block only rewrites words.
    fn settings(&self) -> Vec<NativeSetting> {
        let mut s = vec![
            NativeSetting::channels(MAX_CHANNELS),
            NativeSetting::structural(
                "Ways",
                SettingKind::Count { min: 2, max: MAX_WAYS as u32 },
                "Output bands per channel. Bands are added and removed at the top.",
            ),
            NativeSetting::structural(
                "Precision",
                SettingKind::Choice(vec!["Single".into(), "Double".into()]),
                "Double precision keeps low corners quiet.",
            ),
        ];
        // `fold` is not offered: it changes how the code is built, not what the block does (it
        // stays settable through the settings struct for tests and comparisons).
        let coeffs = self.band_coeffs();
        for (b, name) in self.band_names().iter().enumerate() {
            let label = format!("{name} Invert");
            let help = "Invert this band's polarity.";
            let band = coeffs.get(b).cloned().unwrap_or_default();
            s.push(if !self.has_sigma_cell() || self.aligned() {
                // No SigmaStudio cell to match (past 3 ways, or phase aligned): folded polarity.
                NativeSetting::tunable(label, SettingKind::Flag, help, band)
            } else {
                // Compatible mode builds SigmaStudio's cell, which has a polarity word for LOW and
                // a 3-way's HIGH only; any other band gets an `EQ1940Invert` there (and unfolded
                // here).
                match (self.sigma_invert_word(b), self.fold) {
                    (true, true) => NativeSetting::tunable(label, SettingKind::Flag, help, band),
                    // SigmaStudio's polarity words: LowInvert, then HighInvert on a 3-way.
                    (true, false) => NativeSetting::tunable(
                        label,
                        SettingKind::Flag,
                        help,
                        vec![if b == 0 { 0 } else { 1 }],
                    ),
                    (false, _) => NativeSetting::structural(label, SettingKind::Flag, help),
                }
            });
        }
        s
    }

    fn setting_value(&self, k: usize) -> Option<u32> {
        match k {
            0 => Some(self.channels as u32),
            1 => Some(self.ways() as u32),
            2 => Some((self.precision == Precision::Double) as u32),
            k => self.bands.get(k - 3).map(|b| b.invert as u32),
        }
    }

    fn set_setting(&mut self, k: usize, value: u32) -> bool {
        match k {
            0 => self.channels = value.clamp(1, MAX_CHANNELS as u32) as u16,
            1 => {
                // A 2-way turned into more ways starts phase aligned, so its bands add up flat.
                let was = self.ways();
                self.set_ways(value as usize);
                if was == 2 && self.ways() > 2 {
                    self.phase_aligned = true;
                }
            }
            2 => self.precision = if value == 0 { Precision::Single } else { Precision::Double },
            k => match self.bands.get_mut(k - 3) {
                Some(b) => b.invert = value != 0,
                None => return false,
            },
        }
        true
    }

    /// Channels clamped; ways in range with one split per band boundary (missing splits added as
    /// [`Crossover::set_ways`] adds them); non-finite corners and gains back to the defaults.
    fn sanitize(&mut self) {
        self.channels = self.channels.clamp(1, MAX_CHANNELS);
        let ways = self.bands.len().clamp(2, MAX_WAYS);
        self.bands.truncate(ways);
        self.splits.truncate(ways - 1);
        let defaults = Crossover::with_ways(1, ways);
        for (s, d) in self.splits.iter_mut().zip(&defaults.splits) {
            for (e, def) in
                [(&mut s.low_pass.freq, d.low_pass.freq), (&mut s.high_pass.freq, d.high_pass.freq)]
            {
                if !e.is_finite() {
                    *e = def;
                }
            }
        }
        self.set_ways(ways);
        for b in &mut self.bands {
            if !b.gain_db.is_finite() {
                b.gain_db = 0.0;
            }
        }
    }

    /// 2 and 3 ways: one mono SigmaStudio crossover per channel with the same design, plus an
    /// `EQ1940Invert` per channel after a band it can't invert. Past 3 ways, or phase aligned
    /// (SigmaStudio has no such crossover): the block itself.
    fn reference(&self) -> Reference {
        if self.body().is_err() {
            return Reference::default();
        }
        let design = if self.aligned() { None } else { self.design() };
        let Some(design) = design else {
            return own_reference(NativeBlock::Crossover(self.clone()));
        };
        let (n, nb) = (self.channels as usize, self.band_count());
        let class = self.reference_class();
        let extra = self.extra_inverts();
        let mut ic = Ic::new();
        let mut r = Reference { inputs: vec![Vec::new(); n], outputs: Vec::new(), ..Reference::default() };
        let mut nets = Vec::new();
        for ch in 0..n {
            let xo = ic.add_crossover(&class, design);
            r.inputs[ch].push(PinRef { cell: xo, pin: 1 });
            for b in 0..nb {
                let out = PinRef { cell: xo, pin: 2 + b as u16 };
                if extra.contains(&b) {
                    let inv = ic.add(INVERT_CLASS, vec![-1.0]);
                    nets.push((out, PinRef { cell: inv, pin: 1 }));
                    r.outputs.push(PinRef { cell: inv, pin: 2 });
                } else {
                    r.outputs.push(out);
                }
            }
        }
        for (from, to) in nets {
            ic.connect(from, to);
        }
        r.ic = ic;
        r
    }
}

/// The settings as saved: the current fields, or those of a file from before N-way crossovers
/// (`ways: "Two" | "Three"`, the fixed LOW / MID / HIGH edges, gains, inverts and the two Link
/// Enable flags). Every field is optional so either loads; [`Crossover`] is written in the current
/// form, with `ways` as a number (an older build reading it reports the block as unsupported
/// rather than loading another crossover).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    #[serde(skip_serializing_if = "Option::is_none")]
    channels: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ways: Option<SavedWays>,
    #[serde(skip_serializing_if = "Option::is_none")]
    precision: Option<Precision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fold: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    splits: Option<Vec<Split>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bands: Option<Vec<Band>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    phase_aligned: Option<bool>,
    // The 2/3-way fields.
    #[serde(skip_serializing)]
    low: Option<CrossoverEdge>,
    #[serde(skip_serializing)]
    mid_low: Option<CrossoverEdge>,
    #[serde(skip_serializing)]
    mid_high: Option<CrossoverEdge>,
    #[serde(skip_serializing)]
    high: Option<CrossoverEdge>,
    #[serde(skip_serializing)]
    low_gain_db: Option<f64>,
    #[serde(skip_serializing)]
    mid_gain_db: Option<f64>,
    #[serde(skip_serializing)]
    high_gain_db: Option<f64>,
    #[serde(skip_serializing)]
    invert_low: Option<bool>,
    #[serde(skip_serializing)]
    invert_mid: Option<bool>,
    #[serde(skip_serializing)]
    invert_high: Option<bool>,
    #[serde(skip_serializing)]
    link_low: Option<bool>,
    #[serde(skip_serializing)]
    link_high: Option<bool>,
}

/// A saved way count: a number, or the 2/3-way enum of older files.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(untagged)]
enum SavedWays {
    Count(u8),
    Fixed(Ways),
}

impl From<Crossover> for Saved {
    fn from(x: Crossover) -> Saved {
        Saved {
            channels: Some(x.channels),
            ways: Some(SavedWays::Count(x.bands.len().min(u8::MAX as usize) as u8)),
            precision: Some(x.precision),
            fold: Some(x.fold),
            splits: Some(x.splits),
            bands: Some(x.bands),
            phase_aligned: Some(x.phase_aligned),
            ..Saved::default()
        }
    }
}

impl From<Saved> for Crossover {
    /// Missing fields take [`Crossover::default`]'s values. A 2/3-way file maps LOW, MID, HIGH to
    /// bands 0..3 and its edges to the splits (2-way: `low` / `high`; 3-way: `low` / `mid_low`,
    /// `mid_high` / `high`); its `invert_mid` (3-way) or `invert_high` (2-way) is band 1's.
    /// SigmaStudio's links tie the follower to a leader (Low-Mid / Low-High: LOW's corner;
    /// Mid-High: HIGH's), so a linked split takes its leader's corner on both edges: the same
    /// design.
    fn from(s: Saved) -> Crossover {
        let d = Crossover::default();
        let mut x = Crossover {
            channels: s.channels.unwrap_or(d.channels),
            precision: s.precision.unwrap_or(d.precision),
            fold: s.fold.unwrap_or(d.fold),
            splits: d.splits,
            bands: d.bands,
            // Files from before phase alignment keep their (parallel) program.
            phase_aligned: s.phase_aligned.unwrap_or(false),
        };
        if let (Some(splits), Some(bands)) = (s.splits, s.bands) {
            (x.splits, x.bands) = (splits, bands);
            return x;
        }
        // An older file (or a newer one missing the lists): the fixed 2/3-way fields, defaulting
        // as that version's `Crossover::default()` did (2-way at 800 Hz, MID edges at 250 Hz /
        // 3 kHz, Low link on).
        let ways = match s.ways {
            Some(SavedWays::Fixed(Ways::Three)) => 3,
            Some(SavedWays::Count(n)) => (n as usize).clamp(2, 3),
            _ => 2,
        };
        let lr = |f| CrossoverEdge::new(DEFAULT_TYPE, f);
        let low = s.low.unwrap_or(lr(800.0));
        let high = s.high.unwrap_or(lr(800.0));
        let (mid_low, mid_high) = (s.mid_low.unwrap_or(lr(250.0)), s.mid_high.unwrap_or(lr(3000.0)));
        let (link_low, link_high) = (s.link_low.unwrap_or(true), s.link_high.unwrap_or(false));
        let band = |g: Option<f64>, inv: Option<bool>| Band {
            gain_db: g.unwrap_or(0.0),
            invert: inv.unwrap_or(false),
        };
        let led = |lp: CrossoverEdge, hp: CrossoverEdge, linked: bool, leader: f64| {
            if linked {
                Split {
                    low_pass: CrossoverEdge::new(lp.ty, leader),
                    high_pass: CrossoverEdge::new(hp.ty, leader),
                    linked,
                }
            } else {
                Split { low_pass: lp, high_pass: hp, linked }
            }
        };
        if ways == 2 {
            x.splits = vec![led(low, high, link_low, low.freq)];
            x.bands = vec![band(s.low_gain_db, s.invert_low), band(s.high_gain_db, s.invert_high)];
        } else {
            x.splits = vec![led(low, mid_low, link_low, low.freq), led(mid_high, high, link_high, high.freq)];
            x.bands = vec![
                band(s.low_gain_db, s.invert_low),
                band(s.mid_gain_db, s.invert_mid),
                band(s.high_gain_db, s.invert_high),
            ];
        }
        x
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn section_shapes_follow_the_designs() {
        for ty in CrossoverType::ALL {
            for pass in [filter::Pass::Low, filter::Pass::High] {
                for f in [1.0, 37.0, 800.0, 12_000.0, FS_DEFAULT / 2.0 - 1.0] {
                    for g in [GAIN_RANGE_DB.0, 0.0, GAIN_RANGE_DB.1] {
                        let s = filter::crossover_sections(ty, pass, f, g, FS_DEFAULT);
                        let got: Vec<bool> = s.iter().map(|b| b.b2 == 0.0 && b.a2 == 0.0).collect();
                        assert_eq!(got, section_shape(ty), "{ty:?} {pass:?} {f} Hz {g} dB");
                    }
                }
            }
        }
    }

    #[test]
    fn bad_channel_and_way_counts_are_errors() {
        assert!(Crossover::two_way(0).body().is_err());
        assert!(Crossover::two_way(MAX_CHANNELS + 1).body().is_err());
        assert!(Crossover::three_way(MAX_CHANNELS).body().is_ok());
        let mut x = Crossover::with_ways(1, 4);
        x.splits.pop();
        assert!(x.body().is_err());
        x.sanitize();
        assert_eq!((x.ways(), x.splits.len()), (4, 3));
        assert!(x.body().is_ok());
        let mut one = Crossover { bands: vec![Band::default()], splits: vec![], ..Crossover::two_way(1) };
        assert!(one.body().is_err());
        one.sanitize();
        assert_eq!((one.ways(), one.splits.len()), (2, 1));
    }

    #[test]
    fn links_tie_corners() {
        let mut x = Crossover::three_way(1);
        assert!(x.set_control(0, 300.0));
        assert_eq!((x.splits[0].low_pass.freq, x.splits[0].high_pass.freq), (300.0, 300.0));
        assert!(x.set_control(3, 4000.0));
        assert_eq!((x.splits[1].low_pass.freq, x.splits[1].high_pass.freq), (4000.0, 4000.0));
        x.splits[0].linked = false;
        x.set_control(1, 350.0);
        assert_eq!((x.splits[0].low_pass.freq, x.splits[0].high_pass.freq), (300.0, 350.0));
        let mut two = Crossover::two_way(1);
        two.set_control(1, 1200.0);
        assert_eq!((two.splits[0].low_pass.freq, two.splits[0].high_pass.freq), (1200.0, 1200.0));
        // The design applies links even when the stored corners disagree.
        two.splits[0].high_pass.freq = 5000.0;
        assert_eq!(two.design().unwrap().high.freq, 1200.0);
    }

    #[test]
    fn controls_set_tunables_only() {
        for mut x in [
            Crossover::two_way(2),
            Crossover::three_way(2),
            Crossover { fold: false, ..Crossover::three_way(1) },
            Crossover::with_ways(2, 5),
        ] {
            let key = x.structure_key();
            let c = x.controls();
            assert_eq!(c.len(), 2 * (x.ways() - 1) + x.ways());
            for (k, ctl) in c.iter().enumerate() {
                assert!(x.control_value(k).is_some(), "{}", ctl.label);
                assert!(x.set_control(k, if ctl.unit.is_none() { 1.0 } else { ctl.min }));
            }
            assert!(x.control_value(c.len()).is_none() && !x.set_control(c.len(), 0.0));
            assert_eq!(x.structure_key(), key);
        }
    }

    /// The control labels of 2 and 3 ways are SigmaStudio's corners; more ways name the bands.
    #[test]
    fn control_and_pin_labels() {
        let labels = |x: &Crossover| x.controls().into_iter().map(|c| c.label).collect::<Vec<_>>();
        assert_eq!(
            labels(&Crossover::two_way(1)),
            ["Low Frequency", "High Frequency", "Low Gain", "High Gain"]
        );
        assert_eq!(
            labels(&Crossover::three_way(1))[..4],
            ["Low Frequency", "Mid Low Frequency", "Mid High Frequency", "High Frequency"]
        );
        let four = Crossover::with_ways(2, 4);
        assert_eq!(
            labels(&four)[..6],
            [
                "Low Frequency",
                "Mid A Low Frequency",
                "Mid A High Frequency",
                "Mid B Low Frequency",
                "Mid B High Frequency",
                "High Frequency"
            ]
        );
        assert_eq!(four.pins().1[..4], ["Low 1", "Mid A 1", "Mid B 1", "High 1"]);
    }

    /// Changing the way count keeps the splits and bands that remain; new bands go on top, ordered.
    #[test]
    fn way_changes_keep_existing_bands() {
        let mut x = Crossover::two_way(1);
        x.bands[1].gain_db = -2.0;
        x.splits[0].low_pass.ty = CrossoverType::Bessel24;
        x.set_ways(4);
        assert_eq!(x.ways(), 4);
        assert_eq!(x.splits[0].low_pass, CrossoverEdge::new(CrossoverType::Bessel24, 800.0));
        assert_eq!(x.bands[1].gain_db, -2.0);
        let corners: Vec<f64> = x.splits.iter().map(|s| s.low_pass.freq).collect();
        assert!(corners.windows(2).all(|w| w[0] < w[1]) && corners[2] < 20_000.0, "{corners:?}");
        x.set_ways(3);
        assert_eq!(x.splits.len(), 2);
        assert_eq!(x.splits[0].low_pass.freq, 800.0);
        x.set_ways(1);
        assert_eq!(x.ways(), 2);
        x.set_ways(99);
        assert_eq!(x.ways(), MAX_WAYS);
        assert!(x.body().is_ok());
    }

    /// For 2 and 3 ways the bands are SigmaStudio's design's.
    #[test]
    fn two_and_three_way_bands_are_sigmastudio_designs() {
        for mut x in [Crossover::two_way(1), Crossover::three_way(1)] {
            x.bands[0].gain_db = 3.0;
            x.bands[1].gain_db = -4.0;
            x.splits[0].linked = false;
            x.splits[0].high_pass = CrossoverEdge::new(CrossoverType::Bessel18, 300.0);
            assert_eq!(x.band_sections(), x.design().unwrap().bands());
        }
        assert!(Crossover::with_ways(1, 4).design().is_none());
    }

    /// Phase alignment applies from 3 ways, to splits whose edges are both Linkwitz-Riley of one
    /// order; it is in the structure key only where it applies.
    #[test]
    fn phase_alignment_needs_linkwitz_riley_splits() {
        use CrossoverType::*;
        let mut x = Crossover { phase_aligned: true, ..Crossover::with_ways(1, 4) };
        assert!(x.aligned());
        let key = x.structure_key();
        assert!(key.ends_with(" aligned"), "{key}");
        assert_eq!(key.replace(" aligned", ""), Crossover::with_ways(1, 4).structure_key());
        // Same section shape, but no all-pass sum: the program goes back to parallel.
        x.splits[1].high_pass.ty = Butterworth24;
        x.splits[1].low_pass.ty = Butterworth24;
        assert!(!x.can_phase_align() && !x.aligned());
        assert_ne!(x.structure_key(), key);
        x.splits[1].low_pass.ty = LinkwitzRiley48;
        x.splits[1].high_pass.ty = LinkwitzRiley24;
        assert!(!x.aligned(), "edges of different orders");
        for ty in [LinkwitzRiley12, LinkwitzRiley36, LinkwitzRiley48] {
            x.splits[1] = Split::new(ty, 600.0);
            assert!(x.aligned(), "{ty:?}");
        }
        let two = Crossover { phase_aligned: true, ..Crossover::two_way(1) };
        assert!(!two.aligned());
        assert_eq!(two.structure_key(), Crossover::two_way(1).structure_key());
        assert_eq!(two.coeff_values(), Crossover::two_way(1).coeff_values());
    }

    /// Raising a 2-way to more ways turns phase alignment on; other way changes leave it as it is.
    /// The SigmaStudio-shaped constructors are parallel.
    #[test]
    fn raising_a_two_way_turns_phase_alignment_on() {
        let mut x = Crossover::two_way(2);
        assert!(!x.phase_aligned);
        assert!(x.set_setting(1, 4));
        assert!(x.phase_aligned && x.aligned());
        x.phase_aligned = false;
        x.set_setting(1, 5);
        assert!(!x.phase_aligned);
        x.set_setting(1, 2);
        x.set_setting(1, 3);
        assert!(x.phase_aligned);
        for x in [Crossover::default(), Crossover::three_way(1), Crossover::with_ways(1, MAX_WAYS)] {
            assert!(!x.phase_aligned);
        }
    }

    /// Aligned, band `k` is the high-passes of every split below it, its own low-pass and the
    /// all-passes of the splits above: its magnitude is the chained bands' (the all-passes change
    /// none), and the bands add up flat. Parallel, the sum dips.
    #[test]
    fn aligned_bands_are_chained_splits_and_add_up_flat() {
        let mut x = Crossover::with_ways(1, 4);
        for (s, f) in x.splits.iter_mut().zip([80.0, 200.0, 1200.0]) {
            *s = Split::new(DEFAULT_TYPE, f);
        }
        x.bands[2].gain_db = -3.0;
        x.bands[3].gain_db = 2.0;
        let parallel = x.clone();
        x.phase_aligned = true;
        let sec = |k: usize, pass, gain| {
            filter::crossover_sections(DEFAULT_TYPE, pass, x.splits[k].low_pass.freq, gain, FS_DEFAULT)
        };
        let (mut dip, mut worst): (f64, f64) = (0.0, 0.0);
        let mut f = 10.0;
        while f < 20_000.0 {
            let h = x.band_responses(f);
            for (b, hb) in h.iter().enumerate() {
                let mut chained: Vec<Biquad> = (0..b).flat_map(|k| sec(k, Pass::High, 0.0)).collect();
                if b < 3 {
                    chained.extend(sec(b, Pass::Low, x.bands[b].gain_db));
                } else {
                    let g = chained.len() - 2;
                    chained.splice(g.., sec(2, Pass::High, x.bands[3].gain_db));
                }
                // As the core holds them (5.23): deep in the stop bands that moves the response.
                let chained: Vec<Biquad> = chained.iter().map(Biquad::quantised).collect();
                let want = filter::response_db(&chained, f, FS_DEFAULT);
                if want > -80.0 {
                    assert!((hb.db() - want).abs() < 1e-3, "band {b} at {f} Hz: {} vs {want}", hb.db());
                }
            }
            // LOW and the first middle band are the parallel ones, exactly (the bands above also
            // carry the lower splits' high-passes, a little below their pass band).
            let par = parallel.band_responses(f);
            for b in 0..2 {
                if par[b].db() > -80.0 {
                    assert!((h[b].db() - par[b].db()).abs() < 1e-4, "band {b} at {f} Hz");
                }
            }
            // Gains off, the sum is flat; parallel it isn't.
            let flat = Crossover { bands: vec![Band::default(); 4], ..x.clone() };
            worst = worst.max(flat.sum_response(f).db().abs());
            let par = Crossover { bands: vec![Band::default(); 4], ..parallel.clone() };
            dip = dip.min(par.sum_response(f).db());
            f *= 1.01;
        }
        assert!(worst < 0.01, "aligned sum within {worst} dB");
        assert!(dip < -4.5, "parallel sum dips {dip} dB");
    }

    /// Every control and tunable setting writes only the coefficients it lists, aligned or not.
    #[test]
    fn controls_list_the_coefficients_they_write() {
        for x in [
            Crossover::three_way(2),
            Crossover::with_ways(1, 5),
            Crossover { phase_aligned: true, ..Crossover::three_way(1) },
            Crossover { phase_aligned: true, ..Crossover::with_ways(1, 6) },
        ] {
            let old = x.coeff_values();
            for (k, c) in x.controls().iter().enumerate() {
                let mut t = x.clone();
                for s in &mut t.splits {
                    s.linked = false;
                }
                let v = x.control_value(k).unwrap();
                t.set_control(k, v * 1.1 + 0.5);
                assert_eq!(t.structure_key(), x.structure_key());
                let new = t.coeff_values();
                let changed: Vec<usize> = (0..old.len()).filter(|&i| old[i] != new[i]).collect();
                assert!(!changed.is_empty(), "{}: {}", x.structure_key(), c.label);
                assert!(changed.iter().all(|i| c.coeffs.contains(i)), "{}: {}", x.structure_key(), c.label);
            }
        }
    }
}
