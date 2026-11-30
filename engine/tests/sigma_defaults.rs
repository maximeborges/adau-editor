//! SigmaStudio's own default parameter RAM per cell (`engine/data/sigma_defaults.txt`, captured by
//! the oracle harness with RT_ORACLE_PARAMS=1) against what we compute and seed.

use sigma100::compile::compile_ic;
use sigma100::params::{Ctx, ParamRole};
use sigma100::schematic::{Boundary, Ic, PinRef};
use sigma100::sim::{word, Sim};
use sigma100::support::{initial_repeat, param_layout, pin_counts, schematic_pin};

const LSB: f64 = 1.0 / 8_388_608.0;

/// Coefficients a control or formula computes for a freshly placed cell that differ from
/// SigmaStudio's own: `(class, name, ours, sigmastudio)`.
fn computed_mismatches() -> Vec<(String, String, f64, f64)> {
    let mut out = Vec::new();
    for c in sigma100::catalog::all() {
        let class = c.name.to_string();
        let Some(d) = sigma100::sigma_defaults::defaults_any(&class) else { continue };
        let layout = param_layout(&class, d.repeat);
        let ctx = Ctx::new(48000.0, d.repeat).with_max_delay(Some(1));
        let mut p = vec![0.0; layout.names.len()];
        layout.apply(&layout.defaults(), ctx, &mut p, true);
        for (i, role) in layout.roles().into_iter().enumerate() {
            let (Some(&ours), Some(&theirs)) = (p.get(i), d.params.get(i)) else { continue };
            if matches!(role, ParamRole::Control(_) | ParamRole::Computed)
                && (ours - theirs).abs() > 2.5 * LSB
            {
                out.push((class.clone(), layout.names[i].clone(), ours, theirs));
            }
        }
    }
    out
}

/// A ratchet: fewer and fewer computed coefficients may differ from SigmaStudio's. Most of the rest
/// are cells whose controls SigmaStudio doesn't pack headless (all-zero captures, e.g. the RMS
/// compressors); a new formula bug shows up here.
#[test]
fn computed_defaults_match_sigmastudio() {
    let bad = computed_mismatches();
    for (class, name, ours, theirs) in &bad {
        println!("{class} {name}: ours {ours:.7} sigmastudio {theirs:.7}");
    }
    assert!(bad.len() <= 127, "{} computed coefficients differ from SigmaStudio's (was 127)", bad.len());
    // Fixed formulas stay fixed.
    for class in
        ["SoftClipAlgG2", "SingleBandLevelDet", "SevenBandLevelDet", "PlugStringAlg", "LoudnessLH100"]
    {
        assert!(bad.iter().all(|b| b.0 != class), "{class} differs again");
    }
    assert!(bad.iter().all(|b| !(b.0 == "SuperPhatAlg" && b.1 == "RMS")), "SuperPhatAlg RMS differs again");
}

/// `(seeded raw coefficients, DAC words per sample)` for `class` at its default size, placed as
/// the editor places it, fed a 1 kHz sine on every input for one second.
fn run(class: &str) -> (usize, Vec<[i64; 4]>) {
    let r = initial_repeat(class).max(1);
    let layout = param_layout(class, r);
    let mut p = vec![0.0; layout.names.len()];
    let seeded = layout.seed_captured(r, &mut p);
    layout.apply(&layout.defaults(), Ctx::new(48000.0, r).with_max_delay(Some(1)), &mut p, true);
    let (ni, no) = pin_counts(class, r);
    let mut ic = Ic::new();
    let i = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
    let c = ic.add_repeated(class, p, r);
    for k in 0..ni {
        ic.connect(
            PinRef { cell: i, pin: (k % 2 + 1) as u16 },
            PinRef { cell: c, pin: schematic_pin(class, r, true, k) },
        );
    }
    for k in 0..no.min(4) {
        let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 + k as u16 });
        ic.connect(PinRef { cell: c, pin: schematic_pin(class, r, false, k) }, PinRef { cell: o, pin: 1 });
    }
    let mut s = Sim::new(&compile_ic(&ic).unwrap());
    let w = std::f64::consts::TAU * 1000.0 / 48000.0;
    let out = s.run(48000, |k| {
        let x = word(0.25 * (w * k as f64).sin());
        vec![x, x]
    });
    (seeded, out.iter().map(|o| [o[8], o[9], o[10], o[11]]).collect())
}

/// Cells whose coefficients no formula computes are seeded from SigmaStudio's defaults, so they
/// make sound (left at 0 they would stay silent).
#[test]
fn cells_with_uncomputed_coefficients_are_not_silent() {
    for class in ["HilbertAlg", "PinkFAlg", "Chorus1940", "SuperPhatAlg", "TrackFiltAlg", "BassBAlg"] {
        let (seeded, out) = run(class);
        assert!(seeded > 0, "{class}: nothing seeded");
        assert!(out[24000..].iter().any(|o| o[0] != 0), "{class} is silent");
    }
}

/// The Hilbert transform's outputs are 90° apart once its all-pass sections hold SigmaStudio's
/// coefficients (left at zero, both outputs would be the same delayed input).
#[test]
fn hilbert_outputs_are_in_quadrature() {
    let (_, out) = run("HilbertAlg");
    let (a, b): (Vec<f64>, Vec<f64>) = out[24000..].iter().map(|o| (o[0] as f64, o[1] as f64)).unzip();
    let dot: f64 = a.iter().zip(&b).map(|(x, y)| x * y).sum();
    let norm = a.iter().map(|x| x * x).sum::<f64>().sqrt() * b.iter().map(|x| x * x).sum::<f64>().sqrt();
    let phase = (dot / norm).acos().to_degrees();
    assert!((phase - 90.0).abs() < 1.0, "phase {phase:.1}°");
}
