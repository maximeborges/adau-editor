//! A cell's settings written into its exported copy — the importer's per-family mapping in reverse.
//!
//! SigmaStudio doesn't store coefficients in a project: a cell keeps its settings in its host
//! control's fields (`gain`, `mute`, `knobval0`, …) and in its UI snapshot (`S{alg}.R{row}.Name` →
//! value), and recomputes the coefficients from them when the project loads. So each setting is
//! recovered from the cell's coefficients (`params::Layout::infer`, or the EQ / crossover design) and
//! written to the field(s) SigmaStudio reads it back from. Fields and snapshot entries are only ever
//! overwritten (the template has every one of them); a value whose slot is missing is reported.

use super::{find_in, find_in_mut, member_id};
use crate::curves::{GeneralCurve, StdCompressorCurve};
use crate::dspproj::raw::{self, Member, Rec};
use crate::dspproj::{sigma_section, ImportedCell};
use crate::filter::{self, Biquad, EqBand};
use crate::fixed::Q5_23;
use crate::{params, support};
use std::collections::BTreeMap;

/// A value to store: SigmaStudio's field / snapshot entry keeps its own primitive type.
#[derive(Debug, Clone, Copy)]
enum V {
    Num(f64),
    Bool(bool),
}

impl V {
    fn num(self) -> f64 {
        match self {
            V::Num(v) => v,
            V::Bool(b) => b as u8 as f64,
        }
    }
}

/// The copied records of one placed cell.
pub(super) struct Target<'a> {
    pub c: &'a mut [Rec],
    pub host: i32,
    /// Next free object id (strings written fresh, never shared with another member).
    pub next_id: &'a mut i32,
    pub fs: f64,
    /// Snapshot key (without the `S{alg}.` prefix) → its `UIData` object.
    ui: BTreeMap<String, i32>,
    missing: Vec<String>,
}

impl<'a> Target<'a> {
    pub fn new(c: &'a mut [Rec], host: i32, next_id: &'a mut i32, fs: f64) -> Self {
        let ui = snapshot(c, host);
        Target { c, host, next_id, fs, ui, missing: Vec::new() }
    }

    /// Set host field `name`.
    fn field(&mut self, name: &str, v: V) {
        let ok = find_in_mut(self.c, self.host)
            .and_then(|h| raw::member_mut(h, name))
            .is_some_and(|m| set_prim(m, v));
        if !ok {
            self.missing.push(name.to_string());
        }
    }

    /// Set host field `name` if the host has it.
    fn field_opt(&mut self, name: &str, v: V) {
        if find_in(self.c, self.host).and_then(|h| raw::member(h, name)).is_some() {
            self.field(name, v);
        }
    }

    fn get_field(&self, name: &str) -> Option<f64> {
        match raw::member(find_in(self.c, self.host)?, name)? {
            Member::Prim(t, raw) => super::prim_value(*t, raw),
            _ => None,
        }
    }

    /// Set a host string field (a fresh string object: string objects are shared by value).
    fn field_str(&mut self, name: &str, s: &str) {
        let id = self.fresh();
        match find_in_mut(self.c, self.host).and_then(|h| raw::member_mut(h, name)) {
            Some(m @ Member::Rec(_)) => *m = Member::Rec(Rec::Str { id, s: s.to_string() }),
            _ => self.missing.push(name.to_string()),
        }
    }

    /// Set snapshot entry `key` (`R{row}.Name`).
    fn ui(&mut self, key: &str, v: V) {
        let ok = match self.ui.get(key) {
            Some(&d) => find_in_mut(self.c, d)
                .and_then(|d| raw::member_mut(d, "data"))
                .is_some_and(|m| set_prim(m, v)),
            None => false,
        };
        if !ok {
            self.missing.push(key.to_string());
        }
    }

    /// Set snapshot entry `key` if the snapshot has it.
    fn ui_opt(&mut self, key: &str, v: V) {
        if self.ui.contains_key(key) {
            self.ui(key, v);
        }
    }

    fn has_ui(&self, key: &str) -> bool {
        self.ui.contains_key(key)
    }

    /// Set host field `name` (a `PointF[]`) to `pts`.
    fn field_points(&mut self, name: &str, pts: &[(f32, f32)]) {
        let arr = find_in(self.c, self.host).and_then(|h| member_id(h, name));
        if !arr.is_some_and(|a| self.set_points(a, pts)) {
            self.missing.push(name.to_string());
        }
    }

    /// Set snapshot entry `key` (a `PointF[]`) to `pts`, if the snapshot has it.
    fn ui_points_opt(&mut self, key: &str, pts: &[(f32, f32)]) {
        let Some(&d) = self.ui.get(key) else { return };
        let arr = find_in(self.c, d).and_then(|d| member_id(d, "data"));
        if !arr.is_some_and(|a| self.set_points(a, pts)) {
            self.missing.push(key.to_string());
        }
    }

    /// Rewrite the `PointF[]` array object `arr` to hold `pts`: its inline `PointF` records are
    /// reused (the first keeps its metadata), extra ones cloned from the last with fresh ids.
    fn set_points(&mut self, arr: i32, pts: &[(f32, f32)]) -> bool {
        let Some(Rec::BinArray { elems, .. }) = find_in(self.c, arr) else { return false };
        let proto: Vec<Rec> = elems
            .iter()
            .filter_map(|e| match e {
                raw::Elem::Rec(r @ Rec::Class { .. }) => Some(r.clone()),
                _ => None,
            })
            .collect();
        if proto.is_empty() || proto.len() != elems.len() || pts.is_empty() {
            return false;
        }
        let mut out = Vec::with_capacity(pts.len());
        for (i, &(x, y)) in pts.iter().enumerate() {
            let mut r = match proto.get(i) {
                Some(r) => r.clone(),
                None => {
                    let mut r = proto[proto.len() - 1].clone();
                    if let Rec::Class { id, .. } = &mut r {
                        *id = -self.fresh();
                    }
                    r
                }
            };
            if !(raw::set_num(&mut r, "x", x as f64) && raw::set_num(&mut r, "y", y as f64)) {
                return false;
            }
            out.push(raw::Elem::Rec(r));
        }
        let Some(Rec::BinArray { elems, lens, .. }) = find_in_mut(self.c, arr) else { return false };
        *lens = vec![out.len() as i32];
        *elems = out;
        true
    }

    fn fresh(&mut self) -> i32 {
        *self.next_id += 1;
        *self.next_id - 1
    }
}

/// Overwrite a primitive member (or a boxed primitive `object` member) with `v`, in its own type.
fn set_prim(m: &mut Member, v: V) -> bool {
    let (t, raw) = match m {
        Member::Prim(t, raw) => (*t, raw),
        Member::Rec(Rec::Prim { t, raw }) => (*t, raw),
        _ => return false,
    };
    let x = v.num();
    *raw = match t {
        1 => vec![(x != 0.0) as u8],
        6 => x.to_le_bytes().to_vec(),
        8 => (x.round() as i32).to_le_bytes().to_vec(),
        9 => (x.round() as i64).to_le_bytes().to_vec(),
        11 => (x as f32).to_le_bytes().to_vec(),
        _ => return false,
    };
    true
}

/// The host's UI snapshot entries: key (minus the `S{alg}.` prefix) → `UIData` object id.
fn snapshot(c: &[Rec], host: i32) -> BTreeMap<String, i32> {
    let mut out = BTreeMap::new();
    let Some(dict) = find_in(c, host)
        .and_then(|h| member_id(h, "UICellSnapShot"))
        .and_then(|s| find_in(c, s))
        .and_then(|s| member_id(s, "_localUIs"))
        .and_then(|d| find_in(c, d))
    else {
        return out;
    };
    let text = |r: &Rec| match r {
        Rec::Str { s, .. } => Some(s.clone()),
        Rec::Ref(id) => match find_in(c, *id)? {
            Rec::Str { s, .. } => Some(s.clone()),
            _ => None,
        },
        _ => None,
    };
    let id_of = |r: &Rec| match r {
        Rec::Ref(id) => Some(*id),
        r => raw::rec_id(r),
    };
    let mut add = |k: Option<String>, v: Option<i32>| {
        if let (Some(k), Some(v)) = (k, v) {
            // Keys are per algorithm (`S{alg}`); every exported cell has one, `S0`.
            if let Some(rest) = k.strip_prefix("S0.") {
                out.insert(rest.to_string(), v);
            }
        }
    };
    if let Some(ht) = member_id(dict, "hashtable").and_then(|h| find_in(c, h)) {
        let elems = |name: &str| -> Vec<Rec> {
            match member_id(ht, name).and_then(|a| find_in(c, a)) {
                Some(Rec::Array { elems, .. }) => elems.clone(),
                _ => Vec::new(),
            }
        };
        for (k, v) in elems("Keys").iter().zip(elems("Values").iter()) {
            add(text(k), id_of(v));
        }
    }
    let mut node = member_id(dict, "list").and_then(|l| find_in(c, l)).and_then(|l| member_id(l, "head"));
    let mut guard = 0;
    while let Some(n) = node.and_then(|n| find_in(c, n)) {
        guard += 1;
        if guard > 10_000 {
            break;
        }
        let key = raw::member(n, "key").and_then(|m| match m {
            Member::Rec(r) => text(r),
            _ => None,
        });
        add(key, member_id(n, "value"));
        node = member_id(n, "next");
    }
    out
}

/// Write `cell`'s settings into the placed copy. `host_type` = the host control's class (last path
/// segment). Returns notes on settings that couldn't be written.
pub(super) fn write(t: &mut Target, host_type: &str, cell: &ImportedCell) -> Vec<String> {
    let mut notes = Vec::new();
    let c = &cell.cell;
    if let Some(xo) = &c.design {
        crossover(t, xo, cell.crossover_links);
    } else if matches!(host_type, "Filter" | "Equalizer" | "ParametricEQ") {
        eq(t, cell, &mut notes);
    } else {
        controls(t, host_type, cell, &mut notes);
    }
    if !t.missing.is_empty() {
        notes.push(format!("{}: settings not stored (no {})", cell.name, t.missing.join(", ")));
    }
    notes
}

/// Control values recovered from the cell's coefficients, by control label (one per instance).
fn control_values(cell: &ImportedCell, fs: f64) -> Option<BTreeMap<String, Vec<f64>>> {
    let c = &cell.cell;
    let layout = support::param_layout(&c.cell_type, c.repeat);
    if c.params.len() != layout.names.len() || layout.names.is_empty() {
        return None;
    }
    let ctx = params::Ctx::new(fs, c.repeat).with_max_delay(c.max_delay);
    let mut values = layout.infer(&c.params, ctx);
    // An inverted value is somewhere inside the range that gives the coefficient word; prefer the
    // round number in that range (SigmaStudio's controls round to whole numbers / their decimals).
    let words = |values: &[f64]| {
        let mut p = c.params.clone();
        layout.apply(values, ctx, &mut p, false);
        same_words(&p, &c.params)
    };
    if words(&values) {
        for i in 0..values.len() {
            let v = values[i];
            for k in [1.0, 100.0] {
                let r = (v * k).round() / k;
                if r == v {
                    break;
                }
                values[i] = r;
                if words(&values) {
                    break;
                }
                values[i] = v;
            }
        }
    }
    let mut out = BTreeMap::new();
    for (k, ctrl) in params::controls(&c.cell_type).iter().enumerate() {
        let n = layout.counts.get(k).copied().unwrap_or(0);
        let v: Vec<f64> = (0..n).filter_map(|j| values.get(layout.value_index(k, j)).copied()).collect();
        if !v.is_empty() {
            out.insert(ctrl.label.to_ascii_lowercase(), v);
        }
    }
    Some(out)
}

/// Plain-control families: host fields (and the snapshot entries mirroring them).
fn controls(t: &mut Target, host_type: &str, cell: &ImportedCell, notes: &mut Vec<String>) {
    let c = &cell.cell;
    // Delay length (the max-delay buffer) is a cell setting, not a coefficient.
    if let Some(max) = c.max_delay {
        if matches!(host_type, "MultipleCtrlDelay" | "MultipleCtrlFracDelay") {
            t.field("CtrlMax0", V::Num(max as f64));
            t.field_opt("CtrlMaxMS0", V::Num((max as f64 * 1000.0 / t.fs).ceil()));
        }
    }
    let Some(vals) = control_values(cell, t.fs) else { return };
    let one = |label: &str| vals.get(label).and_then(|v| v.first().copied());
    let lin = |db: f64| 10f64.powf(db / 20.0);
    match host_type {
        "LinGain" => {
            if let Some(g) = one("gain") {
                t.field("GainIndB", V::Num(g));
                t.field_opt("textvalue", V::Num(lin(g)));
                t.ui_opt("R0.Gain", V::Num(lin(g)));
                t.ui_opt("R0.dBLinearLabel", V::Num(0.0));
            }
        }
        "SingleSWSlider" => {
            if let Some(g) = one("gain") {
                t.field("gain", V::Num(g));
                align(t, "min", "max", "res", g);
            }
            if let Some(s) = one("step") {
                t.field("step", V::Num(s));
            }
        }
        "SingleSWExtVol" => {
            if let Some(s) = one("step") {
                t.field("step", V::Num(s));
            }
        }
        "MuteCell" => {
            if let Some(m) = one("mute") {
                t.field("mute", V::Bool(m != 0.0));
                t.ui_opt("R0.Mute", V::Bool(m != 0.0));
            }
        }
        "Invert" => {
            if let Some(m) = one("invert") {
                t.field("checked", V::Bool(m != 0.0));
            }
        }
        "limiter" => {
            // limiterCTRL's spin boxes: RMS TC 1..10000 dB/s, decay 5..23 (whole numbers), threshold 2
            // decimals; SigmaStudio holds any threshold below -24 dB at -24 (seen in its param RAM: -24.5,
            // -25, -30, -60 all load as -24), though the spin box says -100.
            for (f, l, spin) in [
                ("threshold", "threshold", Spin(-24.0, 24.0, 2)),
                ("rmsvalue", "rms tc", Spin(1.0, 10000.0, 0)),
                ("decay", "decay", Spin(5.0, 23.0, 0)),
            ] {
                if let Some(v) = one(l) {
                    t.field(f, V::Num(spin.snap(cell, l, v, notes)));
                }
            }
        }
        "MultipleCtrlDelay" | "MultipleCtrlFracDelay" => {
            if let Some(d) = one("delay") {
                t.field("Value0", V::Num(d));
                t.field_opt("ValueMS0", V::Num((d * 1000.0 / t.fs * 1e4).round() / 1e4));
            }
        }
        "MultipleCtrlMixer"
        | "SingleCntrlMixerCell"
        | "SingleCntrlMixerNEWCell"
        | "MergingCell"
        | "MultipleCtrlSplitter"
        | "SingleCtrlSplitter"
        | "StereoMixerCell" => {
            let gains = vals.get("gain").cloned().unwrap_or_default();
            for (k, g) in gains.iter().enumerate() {
                t.field(&format!("knobval{k}"), V::Num(*g));
                let range =
                    align(t, &format!("knobmin{k}"), &format!("knobmax{k}"), &format!("knobres{k}"), *g);
                t.ui_opt(&format!("R{k}.Gain"), V::Num(*g));
                if let Some((lo, hi, n)) = range {
                    t.ui_opt(&format!("R{k}.Gain`min"), V::Num(lo));
                    t.ui_opt(&format!("R{k}.Gain`max"), V::Num(hi));
                    t.ui_opt(&format!("R{k}.Gain`res"), V::Num(n));
                }
            }
        }
        "sin_look" | "sawlook_cell" | "square_look" | "tri_look" | "SineLookUpWithPhaseAmpCell" => {
            if let Some(f) = one("frequency") {
                t.field("freq", V::Num(f));
            }
            if let Some(on) = one("on") {
                t.field_opt("ison", V::Bool(on != 0.0));
            }
        }
        "DC" | "DCHex" => {
            if let Some(v) = one("dc value") {
                let w = Q5_23::from_f64(v).0 as i64 & 0x0fff_ffff;
                t.field_str("dchex", &format!("{w:X}"));
                t.field_opt("textvalue", V::Num(v));
            }
        }
        "GeneralCompressor"
        | "GeneralCompressor2"
        | "GeneralCompressorNoGain"
        | "N_CH_GeneralCompressor"
        | "HiResolutionCompressor"
        | "CompressorPeak"
        | "CompressorPeakNoPost"
        | "MonoCompressorPeakNoPost"
        | "Peaking_NoPost_FullRange_CELL"
        | "CompNoHoldNoDecayNoPost"
        | "ComboCompressorNoGain" => {
            // GeneralCompressor / ComboPeakRMSCTRL2 spin boxes (whole numbers).
            for (f, ui, l, spin) in [
                ("gain", "", "post gain", None),
                // GeneralCompressor_FullRange caps its decay at 1000 dB/s.
                (
                    "decay",
                    "R0.DecayTime",
                    "decay",
                    Some(Spin(
                        if host_type == "Peaking_NoPost_FullRange_CELL" { 0.0 } else { 1.0 },
                        if host_type == "Peaking_NoPost_FullRange_CELL" { 1000.0 } else { 10000.0 },
                        0,
                    )),
                ),
                ("hold", "R0.HoldTime", "hold", Some(Spin(0.0, 2000.0, 0))),
                ("timeconstant", "R0.TimeConstant", "rms tc", Some(Spin(1.0, 10000.0, 0))),
                ("peakdecay", "", "peak decay", Some(Spin(0.0, 10000.0, 0))),
                ("peakhold", "", "peak hold", Some(Spin(0.0, 1000.0, 0))),
            ] {
                if let Some(v) = one(l) {
                    let v = spin.map_or(v, |s| s.snap(cell, l, v, notes));
                    t.field_opt(f, V::Num(v));
                    if !ui.is_empty() {
                        t.ui_opt(ui, V::Num(v));
                    }
                }
            }
            curve(t, cell, notes);
        }
        // The Mux Switch cells: the checked radio button (`Mux.checked`, read back by its
        // `FinishDeserialize`).
        "Mux" | "StereoMux" => {
            if let Some(v) = one("select") {
                t.field("checked", V::Num(v.round()));
            }
        }
        "GenFirstOrder" => first_order(t, cell, notes),
        "StdCompressorCell" => {
            for (ui, l) in [
                ("R0.Attack", "attack"),
                ("R0.Hold", "hold"),
                ("R0.Release", "release"),
                ("R0.InputGain", "input gain"),
            ] {
                if let Some(v) = one(l) {
                    t.ui(ui, V::Num(v));
                }
            }
            curve(t, cell, notes);
        }
        _ => {
            if !vals.is_empty() {
                notes.push(format!("{}: settings left at SigmaStudio's defaults", cell.name));
            }
        }
    }
}

/// The "General (1st order)" filter: type / frequency / gain per unit (host fields and snapshot),
/// enable and phase-shift (snapshot). Its settings are the given design or recovered from the
/// coefficients, kept only when SigmaStudio's math gives back the cell's words.
fn first_order(t: &mut Target, cell: &ImportedCell, notes: &mut Vec<String>) {
    use crate::dspproj::{FirstOrder, FirstOrderKind};
    let c = &cell.cell;
    let units = c.params.len() / 3;
    for u in 0..units {
        let words = &c.params[3 * u..3 * u + 3];
        let fo = cell
            .first_order
            .filter(|_| u == 0)
            .into_iter()
            .chain(FirstOrder::infer(words, t.fs))
            .find(|fo| same_words(&fo.coeffs(t.fs), words));
        let Some(fo) = fo else {
            notes.push(format!(
                "{}: first-order coefficients aren't a SigmaStudio low/high/all-pass; SigmaStudio will use its default",
                cell.name
            ));
            continue;
        };
        let ty = match fo.kind {
            FirstOrderKind::LowPass => 0.0,
            FirstOrderKind::HighPass => 1.0,
            FirstOrderKind::AllPass => 2.0,
        };
        t.field(&format!("firstorder_type{u}"), V::Num(ty));
        t.field(&format!("firstorder_freq{u}"), V::Num(fo.freq));
        t.field(&format!("firstorder_gain{u}"), V::Num(fo.gain_db));
        t.ui_opt(&format!("R{u}.Type"), V::Num(ty));
        t.ui_opt(&format!("R{u}.Frequency"), V::Num(fo.freq));
        t.ui_opt(&format!("R{u}.Gain"), V::Num(fo.gain_db));
        t.ui(&format!("R{u}.FilterEnable"), V::Bool(fo.enabled));
        t.ui(&format!("R{u}.PhaseShifted"), V::Bool(fo.invert));
    }
}

/// A compressor's curve: the breakpoints the host packs (field + snapshot copy), the soft-knee box
/// or the standard compressor's threshold / ratio / knee entries. The curve must reproduce the
/// cell's table (else it isn't SigmaStudio's and is reported); a cell without one is checked against
/// SigmaStudio's default curve.
fn curve(t: &mut Target, cell: &ImportedCell, notes: &mut Vec<String>) {
    let c = &cell.cell;
    let gain = control_values(cell, t.fs)
        .and_then(|v| v.get("input gain").and_then(|g| g.first().copied()))
        .unwrap_or(0.0);
    let family = crate::dspproj::curve_family(&c.cell_type);
    let (std_curve, general) = match (&cell.std_curve, &cell.general_curve, family) {
        (Some(s), _, None) => (Some(*s), None),
        (_, Some(g), Some(_)) => (None, Some(g.clone())),
        (_, _, None) => (Some(StdCompressorCurve::default()), None),
        (_, _, Some(f)) => (None, Some(GeneralCurve::default_for(f))),
    };
    // The cell's table: its own, else SigmaStudio's default curve's (what the compiler writes).
    let tail = |sc: Option<&StdCompressorCurve>, gc: Option<&GeneralCurve>| {
        let mut p = c.clone();
        crate::dspproj::write_curve(&mut p, sc, gc, gain).then_some(p)
    };
    let cell_tail = match c.tables.first() {
        Some(t) => Some(t.clone()),
        None => tail(Some(&StdCompressorCurve::default()), family.map(GeneralCurve::default_for).as_ref())
            .and_then(|p| p.tables.first().cloned()),
    };
    let reproduces = tail(std_curve.as_ref(), general.as_ref()).is_some_and(|p| {
        same_words(&p.params, &c.params)
            && same_words(p.tables.first().map_or(&[], |t| t), cell_tail.as_deref().unwrap_or(&[]))
    });
    let given = cell.std_curve.is_some() || cell.general_curve.is_some();
    if !reproduces {
        notes.push(format!(
            "{}: compressor curve {}; SigmaStudio will use {}",
            cell.name,
            if given { "doesn't match the cell's gain table" } else { "not known (custom gain table)" },
            if given { "the curve" } else { "its default curve" }
        ));
        if !given {
            return;
        }
    }
    if let Some(s) = std_curve {
        let pts: Vec<(f32, f32)> = s.breakpoints(gain).iter().map(|&(x, y)| (x as f32, y as f32)).collect();
        t.field_points("breakpoints", &pts);
        t.ui_points_opt("R0.BreakPoints", &pts);
        t.ui("R0.Threshold", V::Num(s.threshold_db));
        t.ui("R0.CompressorRatio", V::Num(s.ratio));
        t.ui("R0.ExpanderRatio", V::Num(s.expander_ratio));
        t.ui("R0.Knee", V::Num(s.knee));
    } else if let Some(g) = general {
        t.field_points("breakpoints", &g.points);
        t.ui_points_opt("R0.BreakPoints", &g.points);
        t.field("softknee", V::Bool(g.soft_knee));
        t.ui_opt("R0.SoftKnee", V::Bool(g.soft_knee));
    }
}

/// A SigmaStudio spin box (`MySpinText`): `[min, max]`, rounded to `decimals` places as its
/// `CurrentValue` setter does (`Math.Round((decimal)v, d)`, halves to even).
#[derive(Clone, Copy)]
struct Spin(f64, f64, i32);

impl Spin {
    fn value(self, v: f64) -> f64 {
        let v = v.clamp(self.0, self.1);
        // Observed: 2537.4999999999905 is held as 2538, 501.5 as 502 — the value reaches the setter
        // at single precision.
        let v = v as f32 as f64;
        let k = 10f64.powi(self.2);
        let x = v * k;
        let r = x.round();
        let r = if (x - x.trunc()).abs() == 0.5 && r % 2.0 != 0.0 { r - x.signum() } else { r };
        r / k
    }

    /// The value SigmaStudio will hold for `v`; a note when that isn't `v`.
    fn snap(self, cell: &ImportedCell, label: &str, v: f64, notes: &mut Vec<String>) -> f64 {
        let s = self.value(v);
        if (s - v).abs() > 1e-9 * v.abs().max(1.0) {
            notes.push(format!("{}: {label} {v} is held as {s} by SigmaStudio's control", cell.name));
        }
        s
    }
}

/// Coefficient lists equal once stored as 5.23 words.
fn same_words(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| Q5_23::from_f64(*x) == Q5_23::from_f64(*y))
}

/// Put `v` on a tick of a slider (`min`/`max`/`res` host fields): SigmaStudio snaps a slider's value
/// to `min + i·(max − min)/res`, so the range is shifted (same step, widened to cover `v`) to have
/// `v` exactly on a tick. Returns the new `(min, max, res)`.
fn align(t: &mut Target, min: &str, max: &str, res: &str, v: f64) -> Option<(f64, f64, f64)> {
    let (lo, hi, n) = (t.get_field(min)?, t.get_field(max)?, t.get_field(res)?);
    if n < 1.0 || hi <= lo {
        return None;
    }
    let step = (hi - lo) / n;
    let below = ((v - lo) / step).ceil().max(0.0);
    let above = ((hi - v) / step).ceil().max(0.0);
    let (lo, hi, n) = (v - below * step, v + above * step, below + above);
    if n < 1.0 {
        return None;
    }
    t.field(min, V::Num(lo));
    t.field(max, V::Num(hi));
    t.field(res, V::Num(n));
    Some((lo, hi, n))
}

/// A crossover's design: `filter::Crossover` is exactly what SigmaStudio's crossover stores.
fn crossover(t: &mut Target, xo: &filter::Crossover, links: (bool, bool)) {
    for (k, e) in [("1", xo.low), ("2", xo.mid_low), ("3", xo.mid_high), ("4", xo.high)] {
        t.ui(&format!("R0.Type{k}"), V::Num(e.ty.index() as f64));
    }
    t.ui("R0.FrequencyLow", V::Num(xo.low.freq));
    t.ui("R0.FrequencyMidLow", V::Num(xo.mid_low.freq));
    t.ui("R0.FrequencyMidHigh", V::Num(xo.mid_high.freq));
    t.ui("R0.FrequencyHigh", V::Num(xo.high.freq));
    t.ui("R0.Gain1", V::Num(xo.low_gain_db));
    t.ui("R0.Gain2", V::Num(xo.mid_gain_db));
    t.ui("R0.Gain3", V::Num(xo.high_gain_db));
    t.ui("R0.InvertLow", V::Bool(xo.low_invert));
    t.ui("R0.InvertHigh", V::Bool(xo.high_invert));
    t.ui("R0.Link1", V::Bool(links.0));
    t.ui("R0.Link2", V::Bool(links.1));
}

/// EQ sections: each row as stored by SigmaStudio (an imported row) or as its own filter type for
/// the band, when SigmaStudio's math (`sigma_section`)
/// reproduces the section's coefficients to the 5.23 bit, else as custom coefficients (type 5).
fn eq(t: &mut Target, cell: &ImportedCell, notes: &mut Vec<String>) {
    let c = &cell.cell;
    let layout = support::param_layout(&c.cell_type, c.repeat);
    let sections = layout.names.len() / 5;
    if c.params.len() != layout.names.len() || sections == 0 {
        return;
    }
    let words = |b: &Biquad| b.to_adau().map(|x| Q5_23::from_f64(x).0);
    for sec in 0..sections {
        let r = format!("R{sec}.");
        if !t.has_ui(&format!("{r}Type")) {
            notes.push(format!("{}: EQ section {} not stored (no row in the template)", cell.name, sec + 1));
            continue;
        }
        let bq = read_section(&layout.names, &c.params, sec + 1);
        let want = words(&bq);
        // SigmaStudio recomputes the section from its row: keep a row only if that gives our words.
        let exact = |row: &[(String, f64)]| {
            let get = |k: &str| row.iter().find(|(n, _)| n == k).map(|(_, v)| *v);
            sigma_section(&get, t.fs).is_some_and(|b| words(&b) == want)
        };
        let stored = cell.eq.get(sec).map(|s| s.row.clone()).filter(|row| !row.is_empty());
        let designed = cell.eq.get(sec).and_then(|s| sigma_row(s.band?, s.gain_db, t.fs));
        let custom: Vec<(String, f64)> = [
            ("Type", 5.0),
            ("FilterEnable", 1.0),
            ("PhaseShifted", 0.0),
            ("Coefficients.B0", bq.b0),
            ("Coefficients.B1", bq.b1),
            ("Coefficients.B2", bq.b2),
            ("Coefficients.A1", bq.a1),
            ("Coefficients.A2", bq.a2),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        let row = [stored, designed].into_iter().flatten().find(|row| exact(row)).unwrap_or(custom);
        for (k, v) in &row {
            let key = format!("{r}{k}");
            if matches!(k.as_str(), "FilterEnable" | "PhaseShifted") {
                t.ui_opt(&key, V::Bool(*v != 0.0));
            } else {
                t.ui(&key, V::Num(*v));
            }
        }
    }
}

/// Section `sec` (1-based) of an EQ cell's coefficients as a transfer-function biquad.
fn read_section(names: &[String], params: &[f64], sec: usize) -> Biquad {
    let get = |key: &str| {
        let want = format!("{key}{sec}");
        names.iter().position(|n| *n == want).and_then(|i| params.get(i)).copied().unwrap_or(0.0)
    };
    // Param RAM keeps the A's negated.
    Biquad { b0: get("0B"), b1: get("1B"), b2: get("2B"), a1: -get("1A"), a2: -get("2A") }
}

/// A SigmaStudio row for `band` (+ flat `gain_db`): its own filter types where one fits.
fn sigma_row(band: EqBand, gain_db: f64, fs: f64) -> Option<Vec<(String, f64)>> {
    use filter::sigma_eq as s;
    let row: Vec<(&str, f64)> = match band {
        EqBand::Peaking { freq, gain_db: boost, q } => {
            vec![("Type", 0.0), ("Frequency1", freq), ("Boost1", boost), ("Q", q)]
        }
        EqBand::LowShelf { freq, gain_db: boost, q } | EqBand::HighShelf { freq, gain_db: boost, q } => {
            let high = matches!(band, EqBand::HighShelf { .. });
            let slope = s::shelf_q_to_slope(boost, q)?;
            vec![
                ("Type", 1.0),
                ("ShelvingType", high as u8 as f64),
                ("Frequency1", freq),
                ("Boost1", boost),
                ("Slope", slope),
            ]
        }
        EqBand::LowPass { freq, q } => {
            vec![("Type", 2.0), ("GeneralType", 0.0), ("Frequency1", freq), ("Q", q)]
        }
        EqBand::HighPass { freq, q } => {
            vec![("Type", 2.0), ("GeneralType", 1.0), ("Frequency1", freq), ("Q", q)]
        }
        EqBand::BandPass { freq, q } => vec![("Type", 8.0), ("Frequency1", freq), ("Q", q)],
        EqBand::Notch { freq, q } => vec![("Type", 9.0), ("Frequency1", freq), ("Q", q)],
        EqBand::AllPass { freq, q } => vec![("Type", 7.0), ("Frequency1", freq), ("Q", q)],
        _ => return None,
    };
    let _ = fs;
    let mut row: Vec<(String, f64)> = row.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
    row.extend([
        ("Gain".to_string(), gain_db),
        ("FilterEnable".to_string(), 1.0),
        ("PhaseShifted".to_string(), 0.0),
    ]);
    Some(row)
}
