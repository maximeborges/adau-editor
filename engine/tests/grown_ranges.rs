//! Every growable catalog cell builds at every unit count SigmaStudio allows (its runtime
//! `RepeaterAttribute` min..max, `catalog_repeat.rs`), fully wired, except a short list of cells
//! SigmaStudio itself can't build on an ADAU1701 or that have no captured/ported body.

use sigma100::schematic::{Boundary, Ic, PinRef};
use sigma100::{catalog, catalog_repeat::CELL_REPEAT, compile, support};

/// Not buildable, with the reason. Anything else failing is a regression.
const EXCEPTIONS: &[(&str, &str)] = &[
    ("FlangeAlg", "no capture (SigmaStudio's own compiler crashes on it) and no port"),
    ("HWGain1940Alg", "AD1940-only: needs a hardware-volume IC, SigmaStudio refuses it on an ADAU1701"),
    ("MultiEnvelopeDetectAlg", "stores into coefficient memory, which Sigma100 has no form for"),
    (
        "SoftClipTanAlg",
        "ends on a conditional write to its output, which the output read straight after breaks a \
         pipeline rule; SigmaStudio refuses it too (SoftClipTanAlgFullRange adds the nop)",
    ),
];

/// In → cell(repeat) → Out per output, input i from serial channel i (cycled over 10).
fn compile_grown(class: &str, repeat: u16) -> Result<(), String> {
    let (ins, outs) = support::pin_counts(class, repeat);
    let mut ic = Ic::new();
    let inp = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: ins.clamp(1, 10) as u16 });
    let np = catalog::params(class).map_or(0, |p| p.len()) * repeat.max(1) as usize;
    let cell = ic.add_repeated(class, vec![0.5; np], repeat);
    for i in 0..ins {
        let pin = support::schematic_pin(class, repeat, true, i);
        ic.connect(PinRef { cell: inp, pin: (i % 10 + 1) as u16 }, PinRef { cell, pin });
    }
    for o in 0..outs.min(12) {
        let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: o as u16 });
        ic.connect(
            PinRef { cell, pin: support::schematic_pin(class, repeat, false, o) },
            PinRef { cell: out, pin: 1 },
        );
    }
    compile::compile_ic(&ic).map(|_| ())
}

#[test]
fn every_repeater_builds_across_sigmastudios_range() {
    let mut problems = vec![];
    for (class, r) in CELL_REPEAT {
        if EXCEPTIONS.iter().any(|(c, _)| c == class) {
            continue;
        }
        match compile::repeat_bounds(class) {
            Some((lo, hi)) if lo <= r.min.max(1) && hi >= r.max => {
                for n in r.min.max(1)..=r.max {
                    if let Err(e) = compile_grown(class, n) {
                        problems.push(format!("{class}@{n}: {e}"));
                    }
                }
            }
            b => problems.push(format!("{class}: buildable {b:?}, SigmaStudio allows {}..{}", r.min, r.max)),
        }
    }
    assert!(problems.is_empty(), "{} repeater problems:\n  {}", problems.len(), problems.join("\n  "));
}

#[test]
fn exceptions_are_still_real() {
    // If one of these starts building, drop it from EXCEPTIONS so it is covered.
    for (class, why) in EXCEPTIONS {
        let r = catalog::repeat(class).unwrap_or_else(|| panic!("{class} is not a repeater"));
        let ok = compile::repeat_bounds(class)
            .is_some_and(|(lo, hi)| (lo..=hi).all(|n| compile_grown(class, n).is_ok()) && hi >= r.max);
        assert!(!ok, "{class} now builds across its range ({why}) — remove it from EXCEPTIONS");
    }
}
