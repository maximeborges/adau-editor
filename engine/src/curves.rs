//! Dynamics-processor gain curves, ported from SigmaStudio.
//!
//! [`soft_curve`] is a line-for-line port of `CustomADIControls.Graphing.MathCurves.SoftCurve`
//! (`CustomControls.dll`) and its `Knee` helper: piecewise-linear breakpoints
//! with each inner corner rounded by a quartic over `deltaX` percent of its neighbouring segments.
//! It is validated bit-for-bit against SigmaStudio's own output
//! (adau-editor-re: `tools/compressor_curve/`, `testdata/softcurve.txt`).
//!
//! [`StdCompressorCurve`] reproduces the "Standard" RMS compressor cells
//! (`StdRMSCompressorAlg_2ndGen`, `…Indp_SecondGen`, `…ExtDetAlg_SecondGen`): their curve editor
//! (`Standard_Compressor.CompressorCurveEditorGraph` / `StandardCompressorCtrl`) keeps three
//! breakpoints derived from Threshold / Ratio / Expander ratio / Input gain, and the host cell's
//! `StdCompressorCell.PackData` turns `SoftCurve(points, Knee, 0, 33)` into the 34-word table.
//!
//! [`GeneralCurve`] reproduces every other compressor curve (the "general", peak, peak+RMS combo,
//! full-range and hi-resolution families): the `CustomADIControls.Compressor.GeneralCompressor`
//! control holds free-form breakpoints (`PointF`, i.e. f32) plus a Soft Knee checkbox and computes
//! `SoftCurve(points, softKnee ? 75 : 1, 0, n)`; each host cell's `PackData` packs
//! `10^((Y-X)/20)` per point in its own layout ([`CurveFamily`]). Validated against SigmaStudio's
//! output (adau-editor-re: `tools/general_curve/`, `testdata/general_curve.txt`).

use serde::{Deserialize, Serialize};

/// One rounded corner (`MathCurves.Knee`, the overload without axis scaling).
#[derive(Debug, Clone, Copy, Default)]
struct Knee {
    x_up: f64,
    x_low: f64,
    x_break: f64,
    slope_low: f64,
    cos_low: f64,
    cos_up: f64,
    y_break: f64,
    sina: f64,
    cosa: f64,
    project_on_xr: f64,
    a0: f64,
    a2: f64,
    a4: f64,
}

impl Knee {
    fn init(points: &[(f64, f64)], index: usize, delta_x: f64, tension: f64) -> Knee {
        let mut delta_x = delta_x;
        let mut num = 0.0;
        let mut num2 = 0.0;
        let mut num3 = f64::MAX;
        let mut k = Knee { x_break: points[index].0, y_break: points[index].1, ..Knee::default() };
        if index == 0 {
            k.x_low = f64::NEG_INFINITY;
            k.x_up = f64::NEG_INFINITY;
            return k;
        }
        if index < points.len() - 1 {
            k.x_up = points[index + 1].0;
            num2 = (points[index + 1].1 - k.y_break).atan2(k.x_up - k.x_break);
            k.x_up = (k.x_up - k.x_break) * (delta_x / 100.0);
            k.cos_up = num2.cos();
            num3 = k.x_up / k.cos_up;
        } else {
            delta_x = 0.0;
        }
        k.x_low = points[index - 1].0;
        let num4 = k.x_break - k.x_low;
        let num5 = k.y_break - points[index - 1].1;
        num = f64::atan2(num5, num4) + num * 0.0;
        k.cos_low = num.cos();
        k.slope_low = if num4 != 0.0 {
            num5 / num4
        } else if num5 >= 0.0 {
            f64::INFINITY
        } else {
            f64::NEG_INFINITY
        };
        let mut num6 = (num2 - num) / 2.0;
        k.project_on_xr = num6.cos();
        let num7 = num6.sin();
        k.x_low = (k.x_break - k.x_low) * (delta_x / 100.0);
        let num8 = k.x_low / k.cos_low;
        let num9;
        if num8.abs() < num3.abs() {
            num9 = num8 * k.project_on_xr;
            k.x_up = k.x_up * num8 / num3;
        } else {
            num9 = num3 * k.project_on_xr;
            k.x_low = k.x_low * num3 / num8;
        }
        let num10 = num9 * num9;
        num6 = (num + num2) / 2.0;
        k.sina = num6.sin();
        k.cosa = num6.cos();
        let mut num11 = num7 / k.project_on_xr;
        k.a4 = (0.0 - num11) * (num9 * tension * 2.0 + 1.0) / (8.0 * num9 * num10);
        k.a2 = (0.0 - num11) * tension - 6.0 * k.a4 * num10;
        num11 *= num9;
        k.a0 = num11 - k.a2 * num10 - k.a4 * num10 * num10;
        k.x_low = k.x_break - k.x_low;
        k.x_up += k.x_break;
        k
    }

    /// `Some(y)` if `x` falls on this knee's segment (left of `x_up`); `None` = try the next knee.
    fn interpolate(&self, x: f64) -> Option<f64> {
        if x <= self.x_low {
            return Some(self.slope_low * (x - self.x_break) + self.y_break);
        }
        if x < self.x_up {
            let x = x - self.x_break;
            let num = x * self.project_on_xr / if x < 0.0 { self.cos_low } else { self.cos_up };
            let num2 = num * num;
            let num3 = 2.0 * self.a2 * num + 4.0 * self.a4 * num * num2;
            return Some(
                (self.a0 + self.a2 * num2 + self.a4 * num2 * num2 - num3 * num
                    + (num3 * self.cosa + self.sina) * x)
                    / (self.cosa - num3 * self.sina)
                    + self.y_break,
            );
        }
        None
    }
}

/// `MathCurves.SoftCurve(breakPoints, deltaXratio, tension, softCurveLength)`: `len` points evenly
/// spaced in X from the first to the last breakpoint, each corner rounded over `delta_x` percent of
/// its segments. `None` (SigmaStudio throws) with fewer than 3 breakpoints, `len` below the
/// breakpoint count, or breakpoints not ascending in X.
pub fn soft_curve(points: &[(f64, f64)], delta_x: f64, tension: f64, len: usize) -> Option<Vec<(f64, f64)>> {
    let n = points.len();
    if n < 3 || len < n || points.windows(2).any(|w| w[1].0 < w[0].0) {
        return None;
    }
    let step_x = (points[n - 1].0 - points[0].0) / (len - 1) as f64;
    let step_y = (points[n - 1].1 - points[0].1) / (len - 1) as f64;
    let knees: Vec<Knee> = (0..n).map(|i| Knee::init(points, i, delta_x, tension)).collect();
    let mut out = Vec::with_capacity(len);
    let mut j = 0;
    for k in 0..len {
        let x = step_x * k as f64 + points[0].0;
        let mut y = step_y * k as f64 + points[0].1;
        // The last point keeps its linear value: SigmaStudio breaks out before assigning it.
        let last = k == len - 1;
        loop {
            match knees[j].interpolate(x) {
                Some(v) => {
                    if !last {
                        y = v;
                    }
                    break;
                }
                // Past the last knee (only for non-finite input — SigmaStudio would spin forever).
                None if last || j == n - 1 => break,
                None => j += 1,
            }
        }
        out.push((x, y));
    }
    Some(out)
}

/// The "Standard" compressor's curve settings (SigmaStudio's defaults: a 100:1 limiter at 0 dB,
/// knee 1 %).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StdCompressorCurve {
    /// Threshold, dB (SigmaStudio clamps it below the top of the curve, 6 dB).
    pub threshold_db: f64,
    /// Compression ratio above the threshold (N:1).
    pub ratio: f64,
    /// Expansion ratio below the threshold (1:N); 1 = none.
    pub expander_ratio: f64,
    /// Knee rounding, percent of the neighbouring segments (`deltaXratio`), applied as an integer.
    pub knee: f64,
}

impl Default for StdCompressorCurve {
    fn default() -> Self {
        StdCompressorCurve { threshold_db: 0.0, ratio: 100.0, expander_ratio: 1.0, knee: 1.0 }
    }
}

/// Bottom of every compressor curve, dB.
const COMP_MIN: f64 = -90.0;
/// Top of the standard compressor's curve before input gain, dB.
const STD_TOP: f64 = 6.0;
/// Points in the standard compressor's table curve.
const STD_POINTS: usize = 33;

impl StdCompressorCurve {
    /// The three breakpoints `(input dB, output dB)` the curve editor holds for `input_gain_db`
    /// (`StandardCompressorCtrl` threshold / ratio / expander / input-gain handlers).
    pub fn breakpoints(&self, input_gain_db: f64) -> [(f64, f64); 3] {
        let g = input_gain_db;
        let t = self.threshold_db.min(STD_TOP);
        let top = STD_TOP + g;
        let p1 = (t + g, t);
        let p2 = (top, p1.1 + (top - p1.0) / self.ratio);
        let p0 = (p1.1 + (COMP_MIN - (p1.0 - g)) / self.expander_ratio + g, COMP_MIN);
        [p0, p1, p2]
    }

    /// The curve as `(input dB, output dB)` points, as plotted and packed.
    pub fn points(&self, input_gain_db: f64) -> Vec<(f64, f64)> {
        let bp = self.breakpoints(input_gain_db);
        soft_curve(&bp, self.knee.trunc(), 0.0, STD_POINTS).unwrap_or_else(|| bp.to_vec())
    }

    /// The 34-word gain table `StdCompressorCell.PackData` writes: `h_m = 10^((Y_m - (X_m - G))/20)`
    /// for the 33 curve points, point 0 written twice.
    pub fn table(&self, input_gain_db: f64) -> Vec<f64> {
        let pts = self.points(input_gain_db);
        let mut out = Vec::with_capacity(pts.len() + 1);
        for (m, &(x, y)) in pts.iter().enumerate() {
            let h = 10f64.powf((y - (x - input_gain_db)) / 20.0);
            out.push(h);
            if m == 0 {
                out.push(h);
            }
        }
        out
    }
}

/// The packing families of the free-form compressor curves (the `comp_table_*` formulas of
/// `data/param_semantics.json`), from each host cell's `PackData`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CurveFamily {
    /// `[g0..g32, ext1..ext6]`: peak compressors (`CompressorPeak*`, `MonoCompressorPeakNoPost`,
    /// `AttackHoldDecayPeakingCompCell_B`); the alg reads the first 33 words.
    NoDup,
    /// `[g0, g0, g1..g32]`: `CompNoHoldNoDecayNoPost`, `N_CH_GeneralCompressor`, `GeneralCompressor2`.
    Dup,
    /// `[g0, g0, g1..g32, ext1..ext6]`: `GeneralCompressor(NoGain)`, `ComboCompressorNoGain`.
    DupExt,
    /// 39 points from -90 to +24 dB: `[g0..g38, ext1..ext6]` (`Peaking_NoPost_FullRange_CELL`).
    FullRange,
    /// 65 points: `[g0, g0, g1, g1, g2..g64]` (`HiResolutionCompressor`).
    HiRes,
}

impl CurveFamily {
    /// The family of a `comp_table_*` formula id.
    pub fn from_formula(id: &str) -> Option<CurveFamily> {
        Some(match id {
            "comp_table_nodup" => CurveFamily::NoDup,
            "comp_table_dup" => CurveFamily::Dup,
            "comp_table_dup_ext" => CurveFamily::DupExt,
            "comp_table_fullrange" => CurveFamily::FullRange,
            "comp_table_hires" => CurveFamily::HiRes,
            _ => return None,
        })
    }

    /// Curve points the control computes (`CurveInit(.., dspPointsCount, ..)`).
    pub fn points(self) -> usize {
        match self {
            CurveFamily::FullRange => 39,
            CurveFamily::HiRes => 65,
            _ => 33,
        }
    }

    /// Top of the input axis, dB (the last default breakpoint).
    pub fn top_db(self) -> f64 {
        if self == CurveFamily::FullRange {
            24.0
        } else {
            6.0
        }
    }
}

/// A free-form compressor curve as SigmaStudio's `GeneralCompressor` control holds it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeneralCurve {
    /// Breakpoints `(input dB, output dB)`, ascending in input, stored as f32 like the control.
    pub points: Vec<(f32, f32)>,
    /// Soft Knee checkbox: corners rounded over 75 % of their segments (else 1 %).
    pub soft_knee: bool,
}

impl GeneralCurve {
    /// SigmaStudio's default: breakpoints on the 1:1 diagonal (no gain change), hard knee
    /// (`CurveInit(false, n)` with no breakpoints).
    pub fn default_for(family: CurveFamily) -> GeneralCurve {
        let mut points = vec![(-90.0, -90.0), (-72.0, -72.0), (-45.0, -45.0), (-20.0, -20.0), (6.0, 6.0)];
        if family == CurveFamily::FullRange {
            points.push((24.0, 24.0));
        }
        GeneralCurve { points, soft_knee: false }
    }

    /// A limiter/compressor: unity below `threshold_db`, `ratio`:1 above it, up to the top of the
    /// family's input axis.
    pub fn compressor(family: CurveFamily, threshold_db: f64, ratio: f64, soft_knee: bool) -> GeneralCurve {
        let top = family.top_db();
        let t = threshold_db.clamp(-89.0, top - 1.0);
        let y_top = t + (top - t) / ratio.max(1.0);
        GeneralCurve {
            points: vec![(-90.0, -90.0), (t as f32, t as f32), (top as f32, y_top as f32)],
            soft_knee,
        }
    }

    /// `(threshold dB, ratio)` when the curve has the shape [`GeneralCurve::compressor`] builds
    /// (1:1 up to a threshold on the diagonal, then a straight segment to the top of the axis);
    /// `None` for any other (hand-drawn) curve.
    pub fn as_compressor(&self, family: CurveFamily) -> Option<(f64, f64)> {
        let top = family.top_db() as f32;
        let [p0, p1, p2] = self.points[..] else { return None };
        if p0 != (-90.0, -90.0) || p2.0 != top || (p1.0 - p1.1).abs() > 0.01 || p1.0 >= top {
            return None;
        }
        let t = f64::from(p1.0);
        let rise = f64::from(p2.1) - t;
        if rise <= 0.0 {
            return Some((t, 100.0));
        }
        let ratio = (f64::from(top) - t) / rise;
        (ratio >= 0.999).then(|| (t, (ratio * 100.0).round() / 100.0))
    }

    /// The curve points `(input dB, output dB)` the control computes, or `None` when SigmaStudio's
    /// `SoftCurve` would reject the breakpoints (fewer than 3, or not ascending in input).
    pub fn curve(&self, family: CurveFamily) -> Option<Vec<(f64, f64)>> {
        let bp: Vec<(f64, f64)> = self.points.iter().map(|&(x, y)| (x as f64, y as f64)).collect();
        soft_curve(&bp, if self.soft_knee { 75.0 } else { 1.0 }, 0.0, family.points())
    }

    /// The table words the host cell's `PackData` sends, in order (the alg's coefficient block
    /// takes as many leading words as it reserves). `None` for an invalid curve.
    pub fn table(&self, family: CurveFamily) -> Option<Vec<f64>> {
        let g: Vec<f64> = self.curve(family)?.iter().map(|&(x, y)| 10f64.powf((y - x) / 20.0)).collect();
        // Extrapolation beyond the last point: the gain at point 32, falling 3 dB per step.
        let ext: Vec<f64> = (1..=6).map(|k| g[32] / 2f64.powf(0.5 * k as f64)).collect();
        let mut out = Vec::with_capacity(g.len() + 8);
        match family {
            CurveFamily::NoDup | CurveFamily::FullRange => {
                out.extend_from_slice(&g);
                out.extend_from_slice(&ext);
            }
            CurveFamily::Dup => {
                out.push(g[0]);
                out.extend_from_slice(&g);
            }
            CurveFamily::DupExt => {
                out.push(g[0]);
                out.extend_from_slice(&g);
                out.extend_from_slice(&ext);
            }
            CurveFamily::HiRes => {
                for (i, &v) in g.iter().enumerate() {
                    out.push(v);
                    if i < 2 {
                        out.push(v);
                    }
                }
            }
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(x: f64) -> String {
        format!("{:016x}", x.to_bits())
    }

    /// SigmaStudio's own `MathCurves.SoftCurve` output (adau-editor-re tools/compressor_curve),
    /// over a grid of standard-compressor settings: every output point bit-for-bit.
    /// Regression: a NaN threshold / breakpoint (a damaged project, a pasted value) made every knee
    /// miss and `soft_curve` loop forever.
    #[test]
    fn non_finite_curves_terminate() {
        for t in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 1e300] {
            let c = StdCompressorCurve { threshold_db: t, ..Default::default() };
            assert_eq!(c.table(0.0).len(), 34);
            let c = StdCompressorCurve { ratio: t, expander_ratio: t, ..Default::default() };
            assert_eq!(c.table(t).len(), 34);
            let g =
                GeneralCurve { points: vec![(-90.0, -90.0), (t as f32, -10.0), (6.0, 6.0)], soft_knee: true };
            let _ = g.table(CurveFamily::HiRes);
            let g = GeneralCurve {
                points: vec![(-90.0, t as f32), (-10.0, -10.0), (6.0, 6.0)],
                soft_knee: false,
            };
            let _ = g.table(CurveFamily::Dup);
        }
    }

    #[test]
    #[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
    fn soft_curve_matches_sigmastudio() {
        let data = crate::re_testdata::read_string("softcurve.txt");
        let mut cases = 0;
        for line in data.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()) {
            let f: Vec<&str> = line.split_whitespace().collect();
            // threshold ratio expander knee gain : x0 y0 x1 y1 … (hex f64 bits)
            let num = |i: usize| f[i].parse::<f64>().unwrap();
            let curve = StdCompressorCurve {
                threshold_db: num(0),
                ratio: num(1),
                expander_ratio: num(2),
                knee: num(3),
            };
            let got = curve.points(num(4));
            let want: Vec<&str> = f[6..].to_vec();
            assert_eq!(want.len(), got.len() * 2, "{line}");
            for (k, (x, y)) in got.iter().enumerate() {
                assert_eq!(
                    (bits(*x).as_str(), bits(*y).as_str()),
                    (want[2 * k], want[2 * k + 1]),
                    "{line}: point {k}"
                );
            }
            cases += 1;
        }
        assert!(cases >= 50, "only {cases} cases");
    }

    #[test]
    fn default_curve_is_a_limiter_at_0_db() {
        let t = StdCompressorCurve::default().table(0.0);
        assert_eq!(t.len(), 34);
        // Below threshold: unity gain (the knee only rounds the corner at 0 dB).
        for (k, &h) in t[..30].iter().enumerate() {
            assert!((h - 1.0).abs() < 1e-12, "word {k}: {h}");
        }
        // Above it, output stays near 0 dB: 6 dB in → ≈ 6 dB of gain reduction.
        assert!((20.0 * t[33].log10() + 5.94).abs() < 0.01, "{}", 20.0 * t[33].log10());
    }

    #[test]
    fn hard_knee_ratio_is_exact() {
        let c = StdCompressorCurve { threshold_db: -30.0, ratio: 4.0, expander_ratio: 1.0, knee: 0.0 };
        let pts = c.points(0.0);
        // 3 dB grid from -90: -18 dB in is 12 dB above threshold → 3 dB above at 4:1.
        let (x, y) = pts.iter().copied().find(|p| (p.0 + 18.0).abs() < 1e-9).unwrap();
        assert!((y - (-30.0 + (x + 30.0) / 4.0)).abs() < 1e-9);
    }

    /// SigmaStudio's `SoftCurve` output on general-compressor breakpoints (f32, as `PointF`;
    /// adau-editor-re tools/general_curve): every point bit-for-bit, both knees, 33/39/65 points.
    #[test]
    #[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
    fn general_curve_matches_sigmastudio() {
        let data = crate::re_testdata::read_string("general_curve.txt");
        let mut cases = 0;
        for line in data.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()) {
            let (input, want) = line.split_once(" = ").unwrap();
            let (head, bp) = input.split_once(':').unwrap();
            let head: Vec<f64> = head.split_whitespace().map(|v| v.parse().unwrap()).collect();
            let bp: Vec<f32> = bp.split_whitespace().map(|v| v.parse().unwrap()).collect();
            let family = match head[1] as usize {
                39 => CurveFamily::FullRange,
                65 => CurveFamily::HiRes,
                _ => CurveFamily::NoDup,
            };
            let curve = GeneralCurve {
                points: bp.chunks(2).map(|p| (p[0], p[1])).collect(),
                soft_knee: head[0] > 1.0,
            };
            let got = curve.curve(family).unwrap();
            let want: Vec<&str> = want.split_whitespace().collect();
            assert_eq!(want.len(), got.len() * 2, "{line}");
            for (k, (x, y)) in got.iter().enumerate() {
                assert_eq!(
                    (bits(*x).as_str(), bits(*y).as_str()),
                    (want[2 * k], want[2 * k + 1]),
                    "{input}: point {k}"
                );
            }
            cases += 1;
        }
        assert!(cases >= 100, "only {cases} cases");
    }

    #[test]
    fn general_default_is_flat_and_packs_per_family() {
        for (f, len) in [
            (CurveFamily::NoDup, 39),
            (CurveFamily::Dup, 34),
            (CurveFamily::DupExt, 40),
            (CurveFamily::FullRange, 45),
            (CurveFamily::HiRes, 67),
        ] {
            let t = GeneralCurve::default_for(f).table(f).unwrap();
            assert_eq!(t.len(), len, "{f:?}");
            let ext = matches!(f, CurveFamily::NoDup | CurveFamily::DupExt | CurveFamily::FullRange);
            let n = t.len() - if ext { 6 } else { 0 };
            for (k, &v) in t[..n].iter().enumerate() {
                assert!((v - 1.0).abs() < 1e-6, "{f:?} word {k}: {v}");
            }
        }
    }

    #[test]
    fn compressor_shape_round_trips() {
        for f in [CurveFamily::NoDup, CurveFamily::FullRange, CurveFamily::HiRes] {
            for (t, r) in [(-10.0, 100.0), (-24.0, 4.0), (-3.5, 2.0)] {
                let c = GeneralCurve::compressor(f, t, r, false);
                let (t2, r2) = c.as_compressor(f).unwrap();
                assert!((t2 - t).abs() < 1e-3 && (r2 - r).abs() < 0.02, "{f:?} {t} {r} -> {t2} {r2}");
            }
            assert_eq!(GeneralCurve::default_for(f).as_compressor(f), None);
        }
    }

    #[test]
    fn general_compressor_preset_limits_above_threshold() {
        let c = GeneralCurve::compressor(CurveFamily::NoDup, -10.0, 100.0, false);
        let t = c.table(CurveFamily::NoDup).unwrap();
        // Point 32 is +6 dB in: 16 dB over threshold at 100:1, i.e. about -15.84 dB of gain.
        assert!((20.0 * t[32].log10() + 15.84).abs() < 0.01, "{}", 20.0 * t[32].log10());
        assert!((t[5] - 1.0).abs() < 1e-6);
    }
}
