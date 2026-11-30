//! `Native.Crossover`: a 2- or 3-way crossover on N channels, single or double precision, one design
//! and one coefficient set shared by every channel.
//!
//! SigmaStudio's equivalent is one mono `CrossoverFilter{2,3}WayAlg{SP,DP}` per channel, each with
//! the same design and its own copy of the coefficients. The body is that cell's code per channel
//! ([`filter::crossover_ir_body_channels`], ported from its `get_Code`), so the design math (every
//! band edge's type and corner, every band's gain on its first section) is SigmaStudio's, bit for
//! bit ([`filter::crossover_sections`]).
//!
//! **Folding** (`fold`, default on): SigmaStudio's code copies the input into each band's own
//! input history through a polarity tap (`LowInvert`, `HighInvert` or the ROM constant 1.0), a NOP
//! and a store: 3 instructions and 2–3 data words per band and channel. Folded, every band's first
//! section reads the channel's input history directly (a shift register on the input pin, the
//! `EQ1940` idiom) and the band's polarity is multiplied into that section's B coefficients
//! ([`filter::crossover_ir_body_folded`], [`filter::Crossover::coeff_layout_folded`]). The 5.23
//! encoder rounds symmetrically and the core's products are exact, so this is bit-identical to the
//! tap (class A), except for the one input word the tap cannot negate (−16.0, which SigmaStudio's
//! store saturates; the folded block uses the exact value). The band gain needs no folding:
//! SigmaStudio's design already scales the band's first section.
//!
//! **Polarity on every band**: SigmaStudio can only invert LOW (and HIGH on a 3-way). Folded, any
//! band's polarity is a free parameter write. Its reference for an inverted MID band or 2-way HIGH
//! band is the crossover cell followed by an `EQ1940Invert` on that band, as a SigmaStudio user
//! wires it: the folded block inverts at the band's input rather than its output, so its rounding
//! differs (class B, bound in `engine/tests/native_crossover.rs`). Unfolded (`fold: false`, the
//! verification path), the block emits the same `EQ1940Invert` code, so there such an inversion is
//! structural (it adds code), as it is in Compatible mode.
//!
//! **Structural**: `channels`, `ways`, `precision`, `fold`, and each edge type's *section shape*
//! ([`section_shape`]: how many sections and which are first order, which sets the code and the
//! coefficient names). Changing an edge between types of the same shape (Linkwitz-Riley 24 ⇄
//! Butterworth 24 ⇄ Bessel 24, Butterworth 12 ⇄ Bessel 12, Butterworth 18 ⇄ Bessel 18) is a
//! parameter write; any other type change rebuilds the program. **Tunable**: corners, band gains,
//! polarity (except as above when unfolded), and the Link Enable flags.

use super::{eq::Precision, Body, NativeControl, NativeGen, NativeSetting, Reference, SettingKind};
use crate::filter::{self, CrossoverEdge, CrossoverType, Ways, FS_DEFAULT};
use crate::schematic::{Ic, PinRef};
use serde::{Deserialize, Serialize};

/// Class name.
pub const CLASS: &str = "Native.Crossover";

/// Most channels one block takes.
pub const MAX_CHANNELS: u16 = filter::CROSSOVER_MAX_CHANNELS;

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

/// Settings of a [`CLASS`] block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Crossover {
    /// Channels split by the one design (1..=[`MAX_CHANNELS`]). Structural.
    pub channels: u16,
    /// 2 or 3 output bands per channel. Structural.
    pub ways: Ways,
    /// Section precision (`…AlgSP` / `…AlgDP` code). Structural.
    pub precision: Precision,
    /// Fold the polarity taps into the first sections (see the module docs). Structural.
    pub fold: bool,
    /// LOW band low-pass edge. Type: structural by [`section_shape`] only; corner: tunable.
    pub low: CrossoverEdge,
    /// 3-way MID band high-pass edge (ignored on a 2-way).
    pub mid_low: CrossoverEdge,
    /// 3-way MID band low-pass edge (ignored on a 2-way).
    pub mid_high: CrossoverEdge,
    /// HIGH band high-pass edge.
    pub high: CrossoverEdge,
    /// Band gains (dB, [`GAIN_RANGE_DB`]), on each band's first section. Tunable.
    pub low_gain_db: f64,
    pub mid_gain_db: f64,
    pub high_gain_db: f64,
    /// Band polarity. Tunable (see the module docs for `invert_mid` / a 2-way's `invert_high`
    /// when unfolded).
    pub invert_low: bool,
    pub invert_mid: bool,
    pub invert_high: bool,
    /// SigmaStudio's "Link Enable" boxes: Low-Mid ties the LOW corner and the MID high-pass edge
    /// (2-way: LOW and HIGH corners); Mid-High ties the HIGH corner and the MID low-pass edge. The
    /// leader is LOW (resp. HIGH): a linked follower takes its leader's corner. Tunable.
    pub link_low: bool,
    pub link_high: bool,
}

impl Default for Crossover {
    /// SigmaStudio's freshly placed crossover (Linkwitz-Riley 24 at 800 Hz, Link Enable on), double
    /// precision, folded, in stereo: a speaker is usually split in pairs.
    fn default() -> Crossover {
        Crossover::two_way(2)
    }
}

impl Crossover {
    /// A 2-way Linkwitz-Riley 24 split at 800 Hz (SigmaStudio's crossover editor default).
    pub fn two_way(channels: u16) -> Crossover {
        let edge = CrossoverEdge::new(CrossoverType::LinkwitzRiley24, 800.0);
        Crossover {
            channels,
            ways: Ways::Two,
            precision: Precision::Double,
            fold: true,
            low: edge,
            mid_low: CrossoverEdge::new(CrossoverType::LinkwitzRiley24, 250.0),
            mid_high: CrossoverEdge::new(CrossoverType::LinkwitzRiley24, 3000.0),
            high: edge,
            low_gain_db: 0.0,
            mid_gain_db: 0.0,
            high_gain_db: 0.0,
            invert_low: false,
            invert_mid: false,
            invert_high: false,
            link_low: true,
            link_high: false,
        }
    }

    /// A 3-way Linkwitz-Riley 24 split at 250 Hz / 3 kHz, both links on.
    pub fn three_way(channels: u16) -> Crossover {
        Crossover {
            ways: Ways::Three,
            low: CrossoverEdge::new(CrossoverType::LinkwitzRiley24, 250.0),
            high: CrossoverEdge::new(CrossoverType::LinkwitzRiley24, 3000.0),
            link_high: true,
            ..Crossover::two_way(channels)
        }
    }

    /// The settings of SigmaStudio crossover `design` on `channels` channels (a later "convert to
    /// native" of a `CrossoverFilter…` cell with `repeat` = channels). Links are off: the corners
    /// are taken as they are.
    pub fn from_design(design: &filter::Crossover, channels: u16, precision: Precision) -> Crossover {
        Crossover {
            channels,
            ways: design.ways,
            precision,
            fold: true,
            low: design.low,
            mid_low: design.mid_low,
            mid_high: design.mid_high,
            high: design.high,
            low_gain_db: design.low_gain_db,
            mid_gain_db: design.mid_gain_db,
            high_gain_db: design.high_gain_db,
            invert_low: design.low_invert,
            invert_mid: false,
            invert_high: design.ways == Ways::Three && design.high_invert,
            link_low: false,
            link_high: false,
        }
    }

    /// Number of output bands per channel.
    pub fn band_count(&self) -> usize {
        match self.ways {
            Ways::Two => 2,
            Ways::Three => 3,
        }
    }

    /// The design every channel runs, as SigmaStudio's crossover stores it, with the links applied
    /// and the values made safe (non-finite values take the defaults, corners are clamped to
    /// 1 Hz..fs/2 − 1 Hz, gains to [`GAIN_RANGE_DB`]) so a damaged project still compiles and the
    /// section shapes depend on the edge types only. Polarity is SigmaStudio's (`low_invert`, and
    /// `high_invert` on a 3-way); see [`Crossover::band_signs`] for every band's.
    pub fn design(&self) -> filter::Crossover {
        let fs = FS_DEFAULT;
        let freq = |f: f64| if f.is_finite() { f } else { 1000.0 }.clamp(1.0, fs / 2.0 - 1.0);
        let gain = |g: f64| if g.is_finite() { g } else { 0.0 }.clamp(GAIN_RANGE_DB.0, GAIN_RANGE_DB.1);
        let edge = |e: CrossoverEdge| CrossoverEdge::new(e.ty, freq(e.freq));
        let (low, mut mid_low, mut mid_high, mut high) =
            (edge(self.low), edge(self.mid_low), edge(self.mid_high), edge(self.high));
        match self.ways {
            Ways::Two if self.link_low => high.freq = low.freq,
            Ways::Two => {}
            Ways::Three => {
                if self.link_low {
                    mid_low.freq = low.freq;
                }
                if self.link_high {
                    mid_high.freq = high.freq;
                }
            }
        }
        filter::Crossover {
            ways: self.ways,
            low,
            low_gain_db: gain(self.low_gain_db),
            low_invert: self.invert_low,
            mid_low,
            mid_high,
            mid_gain_db: gain(self.mid_gain_db),
            high,
            high_gain_db: gain(self.high_gain_db),
            high_invert: self.ways == Ways::Three && self.invert_high,
            fs,
        }
    }

    /// Every band's polarity (±1), LOW first.
    pub fn band_signs(&self) -> Vec<f64> {
        let s = |inv: bool| if inv { -1.0 } else { 1.0 };
        match self.ways {
            Ways::Two => vec![s(self.invert_low), s(self.invert_high)],
            Ways::Three => vec![s(self.invert_low), s(self.invert_mid), s(self.invert_high)],
        }
    }

    /// Bands SigmaStudio's crossover cell cannot invert (no polarity coefficient) that are
    /// inverted: a 2-way's HIGH band, a 3-way's MID band. Their reference (and the unfolded block)
    /// adds an `EQ1940Invert` stage.
    pub fn extra_inverts(&self) -> Vec<usize> {
        match self.ways {
            Ways::Two if self.invert_high => vec![1],
            Ways::Three if self.invert_mid => vec![1],
            _ => Vec::new(),
        }
    }

    /// The edges in use, in band order (LOW, [MID high-pass, MID low-pass,] HIGH).
    fn edges(&self) -> Vec<CrossoverEdge> {
        match self.ways {
            Ways::Two => vec![self.low, self.high],
            Ways::Three => vec![self.low, self.mid_low, self.mid_high, self.high],
        }
    }

    fn dp(&self) -> bool {
        self.precision == Precision::Double
    }

    /// The SigmaStudio cell class for one channel.
    pub fn reference_class(&self) -> String {
        let w = if self.ways == Ways::Three { 3 } else { 2 };
        let p = if self.dp() { "DP" } else { "SP" };
        format!("CrossoverFilter{w}WayAlg{p}")
    }

    /// Coefficient indices (declaration order) of each band's sections, LOW first.
    fn band_coeffs(&self) -> Vec<Vec<usize>> {
        let base = if self.fold { 0 } else { self.band_count() - 1 };
        let mut next = base;
        let mut out = Vec::new();
        for band in self.design().bands() {
            let n: usize = band.iter().map(|s| if s.b2 == 0.0 && s.a2 == 0.0 { 3 } else { 5 }).sum();
            out.push((next..next + n).collect());
            next += n;
        }
        out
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
        let names: &[&str] =
            if self.ways == Ways::Three { &["Low", "Mid", "High"] } else { &["Low", "High"] };
        if n == 1 {
            return (vec!["Input".into()], names.iter().map(|s| s.to_string()).collect());
        }
        (
            (1..=n).map(|c| format!("Input {c}")).collect(),
            (1..=n).flat_map(|c| names.iter().map(move |b| format!("{b} {c}"))).collect(),
        )
    }

    fn body(&self) -> Result<Body, String> {
        let n = self.channels;
        if !(1..=MAX_CHANNELS).contains(&n) {
            return Err(format!("{CLASS}: {n} channels (1..={MAX_CHANNELS})"));
        }
        let x = self.design();
        let (lines, layout) = if self.fold {
            filter::crossover_ir_body_folded(&x, self.dp(), n)
        } else {
            filter::crossover_ir_body_channels(&x, self.dp(), n)
        };
        let mut lines: Vec<String> =
            lines.into_iter().filter(|l| l != "START_CELL").map(native_line).collect();
        let extra = if self.fold { Vec::new() } else { self.extra_inverts() };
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
        let x = self.design();
        if self.fold {
            return x.coeff_layout_folded(&self.band_signs()).into_iter().map(|(_, v)| v).collect();
        }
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
            "{CLASS} channels={} ways={:?} precision={:?} fold={} shapes={}",
            self.channels,
            self.ways,
            self.precision,
            self.fold,
            shapes.join(",")
        );
        if !self.fold {
            key += &format!(" extra_inverts={:?}", self.extra_inverts());
        }
        key
    }

    fn controls(&self) -> Vec<NativeControl> {
        let coeffs = self.band_coeffs();
        let nb = self.band_count();
        let freq = |label: &str, bands: &[usize], default: f64| NativeControl {
            label: label.into(),
            unit: Some("Hz"),
            min: 20.0,
            max: 20_000.0,
            hard_min: 1.0,
            hard_max: FS_DEFAULT / 2.0 - 1.0,
            default,
            coeffs: bands.iter().flat_map(|&b| coeffs[b].clone()).collect(),
        };
        let mut out = Vec::new();
        match self.ways {
            Ways::Two => {
                out.push(freq("Low Frequency", &[0, 1], 800.0));
                out.push(freq("High Frequency", &[0, 1], 800.0));
            }
            Ways::Three => {
                out.push(freq("Low Frequency", &[0, 1], 250.0));
                out.push(freq("Mid Low Frequency", &[0, 1], 250.0));
                out.push(freq("Mid High Frequency", &[1, 2], 3000.0));
                out.push(freq("High Frequency", &[1, 2], 3000.0));
            }
        }
        let names: &[&str] = if nb == 3 { &["Low", "Mid", "High"] } else { &["Low", "High"] };
        for (b, name) in names.iter().enumerate() {
            out.push(NativeControl {
                label: format!("{name} Gain"),
                unit: Some("dB"),
                min: -10.0,
                max: 10.0,
                hard_min: GAIN_RANGE_DB.0,
                hard_max: GAIN_RANGE_DB.1,
                default: 0.0,
                coeffs: coeffs[b].clone(),
            });
        }
        out
    }

    fn control_value(&self, k: usize) -> Option<f64> {
        let nf = if self.ways == Ways::Three { 4 } else { 2 };
        let nb = self.band_count();
        if k < nf {
            return Some(self.corner(k).freq);
        }
        let gains =
            [self.low_gain_db, if nb == 3 { self.mid_gain_db } else { self.high_gain_db }, self.high_gain_db];
        (k < nf + nb).then(|| gains[k - nf])
    }

    fn set_control(&mut self, k: usize, value: f64) -> bool {
        let nf = if self.ways == Ways::Three { 4 } else { 2 };
        let nb = self.band_count();
        if k < nf {
            // A linked pair moves together (the editor's `set_corner`).
            let partner = match (self.ways, k) {
                (Ways::Two, _) if self.link_low => Some(1 - k),
                (Ways::Three, 0 | 1) if self.link_low => Some(1 - k),
                (Ways::Three, 2 | 3) if self.link_high => Some(5 - k),
                _ => None,
            };
            self.corner_mut(k).freq = value;
            if let Some(p) = partner {
                self.corner_mut(p).freq = value;
            }
            return true;
        }
        if k < nf + nb {
            let g = match (k - nf, nb) {
                (0, _) => &mut self.low_gain_db,
                (1, 3) => &mut self.mid_gain_db,
                _ => &mut self.high_gain_db,
            };
            *g = value;
            return true;
        }
        false
    }

    /// Channels, Ways, Precision, Fold (structural), then one Invert flag per band: tunable for
    /// LOW and a 3-way's HIGH (SigmaStudio's `LowInvert` / `HighInvert` words, or the folded first
    /// section), structural for MID and a 2-way's HIGH, which add an `EQ1940Invert` after the band
    /// in Compatible mode (and unfolded) even though the folded block only rewrites words.
    fn settings(&self) -> Vec<NativeSetting> {
        let mut s = vec![
            NativeSetting::channels(MAX_CHANNELS),
            NativeSetting::structural(
                "Ways",
                SettingKind::Choice(vec!["2-way".into(), "3-way".into()]),
                "Output bands per channel.",
            ),
            NativeSetting::structural(
                "Precision",
                SettingKind::Choice(vec!["Single".into(), "Double".into()]),
                "Double precision keeps low corners quiet (SigmaStudio's DP crossover code).",
            ),
            NativeSetting::structural(
                "Fold polarity",
                SettingKind::Flag,
                "Fold each band's polarity into its first section (fewer instructions, any band \
                 invertible as a parameter); off builds SigmaStudio's own input taps.",
            ),
        ];
        let coeffs = self.band_coeffs();
        let names: &[&str] = if self.band_count() == 3 { &["Low", "Mid", "High"] } else { &["Low", "High"] };
        for (b, name) in names.iter().enumerate() {
            let label = format!("{name} Invert");
            let help = "Invert this band's polarity.";
            // Compatible mode builds SigmaStudio's cell, which has a polarity word for LOW and a
            // 3-way's HIGH only; any other band gets an `EQ1940Invert` there (and unfolded here).
            let sigma_word = b == 0 || (self.ways == Ways::Three && b == 2);
            s.push(match (sigma_word, self.fold) {
                (true, true) => NativeSetting::tunable(label, SettingKind::Flag, help, coeffs[b].clone()),
                // SigmaStudio's polarity words: LowInvert, then HighInvert on a 3-way.
                (true, false) => {
                    NativeSetting::tunable(label, SettingKind::Flag, help, vec![if b == 0 { 0 } else { 1 }])
                }
                (false, _) => NativeSetting::structural(label, SettingKind::Flag, help),
            });
        }
        s
    }

    fn setting_value(&self, k: usize) -> Option<u32> {
        match k {
            0 => Some(self.channels as u32),
            1 => Some((self.ways == Ways::Three) as u32),
            2 => Some((self.precision == Precision::Double) as u32),
            3 => Some(self.fold as u32),
            k if k < 4 + self.band_count() => Some((self.band_signs()[k - 4] < 0.0) as u32),
            _ => None,
        }
    }

    fn set_setting(&mut self, k: usize, value: u32) -> bool {
        match k {
            0 => self.channels = value.clamp(1, MAX_CHANNELS as u32) as u16,
            1 => self.ways = if value == 0 { Ways::Two } else { Ways::Three },
            2 => self.precision = if value == 0 { Precision::Single } else { Precision::Double },
            3 => self.fold = value != 0,
            k if k < 4 + self.band_count() => *self.invert_flag(k - 4) = value != 0,
            _ => return false,
        }
        true
    }

    /// Channels clamped; non-finite corners and gains back to the defaults.
    fn sanitize(&mut self) {
        self.channels = self.channels.clamp(1, MAX_CHANNELS);
        let d = Crossover::three_way(1);
        for (e, def) in [
            (&mut self.low.freq, d.low.freq),
            (&mut self.mid_low.freq, d.mid_low.freq),
            (&mut self.mid_high.freq, d.mid_high.freq),
            (&mut self.high.freq, d.high.freq),
            (&mut self.low_gain_db, 0.0),
            (&mut self.mid_gain_db, 0.0),
            (&mut self.high_gain_db, 0.0),
        ] {
            if !e.is_finite() {
                *e = def;
            }
        }
    }

    fn reference(&self) -> Reference {
        if self.body().is_err() {
            return Reference::default();
        }
        let (n, nb) = (self.channels as usize, self.band_count());
        let class = self.reference_class();
        let design = self.design();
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

impl Crossover {
    /// Corner `k` in control order (2-way: LOW, HIGH; 3-way: LOW, MID low, MID high, HIGH).
    fn corner(&self, k: usize) -> &CrossoverEdge {
        match (self.ways, k) {
            (Ways::Two, 0) | (Ways::Three, 0) => &self.low,
            (Ways::Three, 1) => &self.mid_low,
            (Ways::Three, 2) => &self.mid_high,
            _ => &self.high,
        }
    }

    fn corner_mut(&mut self, k: usize) -> &mut CrossoverEdge {
        match (self.ways, k) {
            (Ways::Two, 0) | (Ways::Three, 0) => &mut self.low,
            (Ways::Three, 1) => &mut self.mid_low,
            (Ways::Three, 2) => &mut self.mid_high,
            _ => &mut self.high,
        }
    }

    fn invert_flag(&mut self, b: usize) -> &mut bool {
        match (b, self.ways) {
            (0, _) => &mut self.invert_low,
            (1, Ways::Three) => &mut self.invert_mid,
            _ => &mut self.invert_high,
        }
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
    fn bad_channel_counts_are_errors() {
        assert!(Crossover::two_way(0).body().is_err());
        assert!(Crossover::two_way(MAX_CHANNELS + 1).body().is_err());
        assert!(Crossover::three_way(MAX_CHANNELS).body().is_ok());
    }

    #[test]
    fn links_tie_corners() {
        let mut x = Crossover::three_way(1);
        assert!(x.set_control(0, 300.0));
        assert_eq!((x.low.freq, x.mid_low.freq), (300.0, 300.0));
        assert!(x.set_control(2, 4000.0));
        assert_eq!((x.mid_high.freq, x.high.freq), (4000.0, 4000.0));
        x.link_low = false;
        x.set_control(1, 350.0);
        assert_eq!((x.low.freq, x.mid_low.freq), (300.0, 350.0));
        let mut two = Crossover::two_way(1);
        two.set_control(1, 1200.0);
        assert_eq!((two.low.freq, two.high.freq), (1200.0, 1200.0));
        // The design applies links even when the stored corners disagree.
        two.high.freq = 5000.0;
        assert_eq!(two.design().high.freq, 1200.0);
    }

    #[test]
    fn controls_set_tunables_only() {
        for mut x in [
            Crossover::two_way(2),
            Crossover::three_way(2),
            Crossover { fold: false, ..Crossover::three_way(1) },
        ] {
            let key = x.structure_key();
            let c = x.controls();
            for (k, ctl) in c.iter().enumerate() {
                assert!(x.control_value(k).is_some(), "{}", ctl.label);
                assert!(x.set_control(k, if ctl.unit.is_none() { 1.0 } else { ctl.min }));
            }
            assert!(x.control_value(c.len()).is_none() && !x.set_control(c.len(), 0.0));
            assert_eq!(x.structure_key(), key);
        }
    }
}
