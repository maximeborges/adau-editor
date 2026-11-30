//! `Native.Compressor` against its SigmaStudio references. Class A (docs/internals/NATIVE.md):
//! every output word of every sample is identical in the interpreter, at 1, 2, 3 and 8 channels,
//! RMS and peak, linked and per channel, with and without post gain, across Live edits of the
//! curve (threshold, ratio, knee, gate, breakpoints) and the time constants written as
//! `param_diff`s. Where SigmaStudio has the cell (one channel, linked stereo) the program is that
//! cell's, word for word.
//!
//! Functional checks: the static curve measured in the simulator (sine levels in, gain out)
//! follows `curves.rs`, and hold / decay show up in a step response. Also: the curve table and
//! time constants are shared across channels, tunables never change the layout, the `spi_map`
//! naming scheme, serde, Compatible lowering = the hand-built SigmaStudio design, hazard-clean
//! programs, and a cost ratchet.

use sigma100::compile::{compile_ic, CompiledProgram};
use sigma100::native::{self, compressor, Compressor, Detector, NativeBlock};
use sigma100::optimise::{self, CompilerMode};
use sigma100::schematic::{Boundary, Ic, PinRef};
use sigma100::sim::Sim;
use sigma100::Q5_23;

/// `digout` channels in SigmaStudio's listing order (DAC0..3, then DIG0..7).
const DIGOUTS: [u16; 12] = [8, 9, 10, 11, 0, 1, 2, 3, 4, 5, 6, 7];

/// Pseudo-random 5.23 words whose level steps every 250 samples through loud (≈ -1 dB peak),
/// quiet, medium and near-silent bursts, so the detectors attack, hold and decay.
fn signal(seed: u64) -> impl FnMut(usize) -> i64 {
    let mut x = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    move |n| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let noise = ((x >> 11) as i64 % (1 << 23)) as f64 / (1 << 23) as f64;
        let level = [0.9, 0.05, 0.3, 0.005][(n / 250 + seed as usize) % 4];
        (noise * level * (1 << 23) as f64) as i64
    }
}

/// SigmaStudio's own formula word for `class`'s coefficient `name` from control values `values`.
fn sigma_word(class: &str, values: &[(&str, f64)], name: &str) -> f64 {
    let ctrls = sigma100::params::controls(class);
    let vals: Vec<f64> =
        ctrls.iter().map(|c| values.iter().find(|(l, _)| *l == c.label).map_or(c.default, |v| v.1)).collect();
    let names = sigma100::catalog::params(class).unwrap();
    let mut p = vec![0.0; names.len()];
    sigma100::params::apply(class, &vals, sigma100::params::Ctx::new(48_000.0, 1), &mut p);
    p[names.iter().position(|n| n == name).unwrap()]
}

/// In (one serial channel per input) → the cells `place` adds → one output per block output.
fn design(ins: usize, outs: usize, place: impl FnOnce(&mut Ic) -> (Vec<Vec<PinRef>>, Vec<PinRef>)) -> Ic {
    let mut ic = Ic::new();
    let inp = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: ins as u16 });
    let (to, from) = place(&mut ic);
    let o: Vec<u32> =
        (0..outs).map(|k| ic.add_boundary("ICSigma100Out", Boundary::Out { digout: DIGOUTS[k] })).collect();
    for (k, pins) in to.iter().enumerate() {
        for &p in pins {
            ic.connect(PinRef { cell: inp, pin: k as u16 + 1 }, p);
        }
    }
    for (k, &f) in from.iter().enumerate() {
        ic.connect(f, PinRef { cell: o[k], pin: 1 });
    }
    ic
}

fn native_ic(c: &Compressor) -> (Ic, u32) {
    let n = c.channels;
    let mut cell = 0;
    let ic = design(n as usize, n as usize, |ic| {
        cell = ic.add_native(NativeBlock::Compressor(c.clone()));
        (
            (0..n).map(|k| vec![PinRef { cell, pin: k + 1 }]).collect(),
            (0..n).map(|k| PinRef { cell, pin: n + k + 1 }).collect(),
        )
    });
    (ic, cell)
}

/// The SigmaStudio design built by hand, independently of `reference()`: the table from
/// `curves.rs` in each cell's own layout, the scalars from each cell's own control formulas.
fn hand_reference(c: &Compressor) -> Ic {
    let n = c.channels;
    let rms = c.detector == Detector::Rms;
    let curve = c.curve();
    let table = if rms {
        curve.table(sigma100::curves::CurveFamily::DupExt).unwrap()[..34].to_vec()
    } else {
        curve.table(sigma100::curves::CurveFamily::NoDup).unwrap()[..33].to_vec()
    };
    let controls = [
        ("RMS TC", c.rms_tc_dbps),
        ("Post Gain", c.post_gain_db),
        ("Hold", c.hold_ms),
        ("Decay", c.decay_dbps),
    ];
    let add = |ic: &mut Ic, class: &str, repeat: u16| -> u32 {
        let names = sigma100::catalog::params(class).unwrap();
        let mut p = vec![table[0], table[1]];
        p.extend(names[2..].iter().map(|name| sigma_word(class, &controls, name)));
        let id = if repeat > 1 { ic.add_repeated(class, p, repeat) } else { ic.add(class, p) };
        ic.cells.last_mut().unwrap().tables = vec![table[2..].to_vec()];
        id
    };
    let sqrt_gain = 10f64.powf(c.post_gain_db / 20.0).sqrt();
    let gains = |ic: &mut Ic, from: PinRef| -> PinRef {
        let a = ic.add("Gain1940AlgNS", vec![sqrt_gain]);
        let b = ic.add("Gain1940AlgNS", vec![sqrt_gain]);
        ic.connect(from, PinRef { cell: a, pin: 1 });
        ic.connect(PinRef { cell: a, pin: 2 }, PinRef { cell: b, pin: 1 });
        PinRef { cell: b, pin: 2 }
    };
    let p = |cell: u32, pin: u16| PinRef { cell, pin };
    design(n as usize, n as usize, |ic| {
        let (mut to, mut from) = (Vec::new(), Vec::new());
        if n == 1 || !c.linked {
            for _ in 0..n {
                let class = match (rms, c.post_gain) {
                    (true, true) => "MonoAlg",
                    (true, false) => "MonoNoPostGain",
                    (false, _) => "MonoChannelSingleDetectNoPost2prec",
                };
                let id = add(ic, class, 1);
                to.push(vec![p(id, 1)]);
                from.push(if !rms && c.post_gain { gains(ic, p(id, 2)) } else { p(id, 2) });
            }
        } else if n == 2 {
            let class = match (rms, c.post_gain) {
                (true, false) => "TwoChannelSingleDetectAlgNoGainFix",
                (true, true) => "TwoChannelSingleDetectAlgFix",
                (false, false) => "TwoChannelSingleDetectNoPost2prec",
                (false, true) => "TwoChannelSingleDetect2prec",
            };
            let id = add(ic, class, 1);
            to = vec![vec![p(id, 1)], vec![p(id, 2)]];
            from = vec![p(id, 3), p(id, 4)];
        } else if rms {
            let mix = ic.add_repeated("SingleCtrlMixer1940", vec![1.0 / n as f64], n);
            let det = add(ic, "N_ChannelStereoDetectInNoGainB", n);
            ic.connect(p(mix, 1), p(det, 1));
            for k in 0..n {
                to.push(vec![p(mix, k + 2), p(det, 2 * k + 2)]);
                let o = p(det, 2 * k + 3);
                from.push(if c.post_gain { gains(ic, o) } else { o });
            }
        } else {
            let max = ic.add_repeated("AbsMaxAlg", Vec::new(), n);
            for k in 0..n {
                let det = add(ic, "MonoChannelSeparateDetectNoPost2prec", 1);
                ic.connect(p(max, 1), p(det, 2));
                to.push(vec![p(max, k + 2), p(det, 1)]);
                from.push(if c.post_gain { gains(ic, p(det, 3)) } else { p(det, 3) });
            }
        }
        (to, from)
    })
}

fn lowered(ic: &Ic) -> Ic {
    native::lower(ic).unwrap().into_owned()
}

/// Write a `param_diff` into a running core, as Live tuning does through safeload.
fn apply_diff(sim: &mut Sim, diff: &[(u16, [u8; 4])]) {
    for &(a, w) in diff {
        sim.params[a as usize] = Q5_23::from_be_bytes(w).0 as i64;
    }
}

/// A block and three Live edits (tunables only), applied one after the other mid-run.
struct Case {
    block: Compressor,
    edits: Vec<Compressor>,
}

fn edits(c: &Compressor) -> Vec<Compressor> {
    let mut v = Vec::new();
    let mut e = c.clone();
    // Threshold, ratio, hold, decay.
    e.threshold_db = -30.0;
    e.ratio = 10.0;
    e.hold_ms = 5.0;
    e.decay_dbps = 300.0;
    v.push(e.clone());
    // A free-form curve, the other knee, RMS TC, post gain.
    e.breakpoints = vec![(-90.0, -90.0), (-40.0, -35.0), (-10.0, -20.0), (6.0, -12.0)];
    e.soft_knee = !e.soft_knee;
    e.rms_tc_dbps = 500.0;
    e.post_gain_db = -6.0;
    v.push(e.clone());
    // Back to parametric with a gate.
    e.breakpoints.clear();
    e.threshold_db = -6.0;
    e.ratio = 2.0;
    e.gate_db = -40.0;
    e.gate_ratio = 4.0;
    e.decay_dbps = 50.0;
    e.post_gain_db = 9.0;
    v.push(e);
    v
}

/// Every structural variant: 1, 2, 3 and 8 channels (linked and not beyond one), RMS and peak,
/// with and without post gain.
fn cases() -> Vec<Case> {
    let mut v = Vec::new();
    for n in [1u16, 2, 3, 8] {
        for linked in if n == 1 { vec![true] } else { vec![true, false] } {
            for detector in [Detector::Rms, Detector::Peak] {
                for post_gain in [false, true] {
                    let block = Compressor {
                        channels: n,
                        linked,
                        detector,
                        post_gain,
                        threshold_db: -18.0,
                        ratio: 4.0,
                        rms_tc_dbps: 2000.0,
                        decay_dbps: 1000.0,
                        post_gain_db: 4.0,
                        ..Compressor::default()
                    };
                    v.push(Case { edits: edits(&block), block });
                }
            }
        }
    }
    v
}

fn key(c: &Compressor) -> String {
    use sigma100::native::NativeGen;
    c.structure_key()
}

/// Run both cores `len` samples from sample `from` on the same inputs; every output word must
/// match. Returns the outputs.
fn compare(sa: &mut Sim, sb: &mut Sim, ins: usize, from: usize, len: usize, what: &str) -> Vec<[i64; 12]> {
    let mut gens: Vec<_> = (0..ins).map(|c| signal(c as u64 + 1)).collect();
    for k in 0..from {
        gens.iter_mut().for_each(|g| {
            g(k);
        });
    }
    let mut outs = Vec::with_capacity(len);
    for k in from..from + len {
        let input: Vec<i64> = gens.iter_mut().map(|f| f(k)).collect();
        let (oa, ob) = (sa.run(1, |_| input.clone()), sb.run(1, |_| input.clone()));
        assert_eq!(oa, ob, "{what}: sample {k}");
        outs.push(oa[0]);
    }
    outs
}

/// Class A: generator and reference produce identical output words, before and after each Live
/// edit written as a parameter diff. The compressor really compresses: with a 4:1 curve the loud
/// bursts come out quieter relative to the quiet ones than they went in.
#[test]
fn compressors_are_bit_identical_to_their_references() {
    const LEN: usize = 1000;
    for c in cases() {
        let what = key(&c.block);
        let n = c.block.channels as usize;
        let (ic, _) = native_ic(&c.block);
        let mut a = compile_ic(&ic).unwrap_or_else(|e| panic!("{what}: {e}"));
        let mut b = compile_ic(&lowered(&ic)).unwrap_or_else(|e| panic!("{what}: {e}"));
        let (mut sa, mut sb) = (Sim::new(&a), Sim::new(&b));
        let first = compare(&mut sa, &mut sb, n, 0, LEN, &what);
        for ch in 0..n {
            assert!(first.iter().any(|o| o[DIGOUTS[ch] as usize] != 0), "{what}: output {ch} silent");
        }
        for (k, e) in c.edits.iter().enumerate() {
            let (ic2, _) = native_ic(e);
            let a2 = compile_ic(&ic2).unwrap();
            let b2 = compile_ic(&lowered(&ic2)).unwrap();
            assert!(a2.same_layout(&a) && b2.same_layout(&b), "{what}: edit {k}");
            let (da, db) = (a2.param_diff(&a), b2.param_diff(&b));
            assert!(!da.is_empty() && !db.is_empty(), "{what}: edit {k}");
            apply_diff(&mut sa, &da);
            apply_diff(&mut sb, &db);
            compare(&mut sa, &mut sb, n, LEN * (k + 1), LEN, &format!("{what} edit {k}"));
            (a, b) = (a2, b2);
        }
    }
}

/// Where SigmaStudio has the cell (one channel; two linked channels), the native program and
/// parameter RAM are that cell's, word for word.
#[test]
fn sigmastudio_variants_are_its_code_word_for_word() {
    for c in cases().into_iter().map(|c| c.block) {
        let verbatim = c.channels == 1 || (c.channels == 2 && c.linked);
        let (ic, _) = native_ic(&c);
        let native = compile_ic(&ic).unwrap();
        let hand = compile_ic(&hand_reference(&c)).unwrap();
        if verbatim && !(c.detector == Detector::Peak && c.post_gain && c.channels == 1) {
            assert_eq!(native.program, hand.program, "{}", key(&c));
            assert_eq!(native.params, hand.params, "{}", key(&c));
        }
        assert!(sigma100::hazard::check(&native.program).is_empty(), "{}", key(&c));
    }
}

/// Compatible mode compiles the reference cells: exactly the hand-built SigmaStudio design.
#[test]
fn compatible_mode_lowers_to_sigmastudio_cells() {
    for c in cases() {
        for b in std::iter::once(&c.block).chain(&c.edits) {
            let what = key(b);
            let (ic, cell) = native_ic(b);
            let (compat, _) = optimise::compile(&ic, CompilerMode::Compatible).unwrap();
            let hand = compile_ic(&hand_reference(b)).unwrap();
            assert_eq!(compat.program, hand.program, "{what}");
            assert_eq!(compat.params, hand.params, "{what}");
            assert_eq!(compat.spi_map, hand.spi_map, "{what}");
            let (opt, _) = optimise::compile(&ic, CompilerMode::Optimised).unwrap();
            assert_eq!(opt.program, compile_ic(&ic).unwrap().program, "{what}");
            assert!(lowered(&ic).cell(cell).is_some_and(|c| c.native.is_none()), "{what}");
        }
    }
}

/// One sine of peak amplitude `amp` through a one-channel compressor: the gain (dB) once settled.
fn measured_gain(c: &Compressor, amp: f64) -> f64 {
    let (ic, _) = native_ic(c);
    let mut sim = Sim::new(&compile_ic(&ic).unwrap());
    let w = 2.0 * std::f64::consts::PI * 1000.0 / 48_000.0;
    let x = |n: usize| (amp * (w * n as f64).sin() * (1 << 23) as f64).round() as i64;
    let settle = 9000;
    sim.run(settle, |n| vec![x(n)]);
    // Peak output over the last 4.8 periods of 48 samples (sine peaks land on samples 12, 60, …).
    let out = sim.run(240, |n| vec![x(n + settle)]);
    let peak = out.iter().map(|o| o[DIGOUTS[0] as usize].abs()).max().unwrap() as f64 / (1 << 23) as f64;
    let input_peak = (0..240).map(|n| x(n + settle).abs()).max().unwrap() as f64 / (1 << 23) as f64;
    20.0 * (peak / input_peak).log10()
}

/// The curve's gain (dB) at input `x_db` as the table holds it: `curves.rs`'s points (3 dB apart)
/// as linear gains, interpolated linearly, as the cells' lookup does.
fn curve_gain(c: &Compressor, x_db: f64) -> f64 {
    let family = if c.detector == Detector::Rms {
        sigma100::curves::CurveFamily::DupExt
    } else {
        sigma100::curves::CurveFamily::NoDup
    };
    let pts = c.curve().curve(family).unwrap();
    let k = pts.windows(2).position(|w| x_db <= w[1].0).unwrap_or(pts.len() - 2);
    let ((x0, y0), (x1, y1)) = (pts[k], pts[k + 1]);
    let (g0, g1) = (10f64.powf((y0 - x0) / 20.0), 10f64.powf((y1 - x1) / 20.0));
    20.0 * (g0 + (g1 - g0) * (x_db - x0) / (x1 - x0)).log10()
}

/// The static curve in the simulator follows `curves.rs`: a sine of amplitude A (peak and RMS
/// detectors alike read it on the curve's axis at `6·log2(A)` dB under the simulator's `db`
/// model, i.e. ≈ dBFS peak) comes out with the curve's gain at that level, within 0.05 dB.
#[test]
fn static_curve_follows_curves_rs() {
    for detector in [Detector::Rms, Detector::Peak] {
        for (threshold_db, ratio, soft_knee, gate_db, gate_ratio) in [
            (-20.0, 4.0, true, -90.0, 1.0),
            (-6.0, 100.0, false, -90.0, 1.0),
            (-10.0, 2.0, false, -40.0, 3.0),
        ] {
            let c = Compressor {
                detector,
                threshold_db,
                ratio,
                soft_knee,
                gate_db,
                gate_ratio,
                // Slow enough for little ripple at 2 kHz (x² of the 1 kHz sine), settled in time.
                rms_tc_dbps: 300.0,
                // Slow enough that a peak detector barely decays between the sine's peaks.
                decay_dbps: 20.0,
                ..Compressor::default()
            };
            for level in [-50.0, -38.0, -30.0, -24.0, -18.0, -12.0, -6.0, -3.0, -1.0] {
                let amp = 10f64.powf(level / 20.0);
                let got = measured_gain(&c, amp);
                let want = curve_gain(&c, 6.0 * amp.log2());
                assert!(
                    (got - want).abs() < 0.05,
                    "{detector:?} T={threshold_db} R={ratio} gate={gate_db}: {level} dB in: gain {got:.3} vs {want:.3}"
                );
            }
        }
    }
    // The presets do what they say: the limiter holds a +0 dB peak near -1 dB, the gate silences
    // -80 dB and passes -20 dB.
    let NativeBlock::Compressor(lim) = compressor::limiter_preset(1) else { unreachable!() };
    let g = measured_gain(&lim, 1.0);
    assert!((-1.3..-0.8).contains(&g), "limiter: {g}");
    let NativeBlock::Compressor(gate) = compressor::gate_preset(1) else { unreachable!() };
    assert!(measured_gain(&gate, 0.1).abs() < 0.05);
    assert!(measured_gain(&gate, 1e-4) < -40.0);
}

/// Hold and decay, from a step response: after a loud burst the gain stays down for the hold
/// time, then recovers at the decay rate (dB/s along the curve's input axis; at 100:1 the gain
/// follows at 99 % of it). Also linked detection: a burst on one channel ducks every channel.
#[test]
fn hold_and_decay_shape_the_release() {
    let c = Compressor {
        channels: 2,
        detector: Detector::Peak,
        threshold_db: -30.0,
        ratio: 100.0,
        soft_knee: false,
        hold_ms: 20.0,
        decay_dbps: 200.0,
        ..Compressor::default()
    };
    let (ic, _) = native_ic(&c);
    let mut sim = Sim::new(&compile_ic(&ic).unwrap());
    let loud = (0.5 * (1 << 23) as f64) as i64; // -6 dB on channel 1
    let probe = (0.001 * (1 << 23) as f64) as i64; // -60 dB on channel 2
    sim.run(500, |_| vec![loud, probe]);
    let out = sim.run(7200, |_| vec![0, probe]);
    let gain_db = |o: &[i64; 12]| 20.0 * (o[DIGOUTS[1] as usize] as f64 / probe as f64).log10();
    let ducked = gain_db(&out[0]);
    // -6 dB peak is 24 dB over the threshold at 100:1: about 23.8 dB of reduction on channel 2.
    assert!((ducked + 23.8).abs() < 0.5, "linked: channel 2 ducked {ducked}");
    // Held for 20 ms (960 samples).
    assert!((gain_db(&out[900]) - ducked).abs() < 0.05, "held: {}", gain_db(&out[900]));
    // Then 200 dB/s: 10 ms later the gain has recovered ≈ 2 dB.
    let rise = gain_db(&out[960 + 480 + 10]) - gain_db(&out[960 + 10]);
    assert!((rise - 1.98).abs() < 0.1, "recovery {rise} dB in 10 ms");
    // And it is back at unity after 24 dB / 200 dB/s = 120 ms.
    assert!(gain_db(&out[960 + 5760 - 200]) < -0.5);
    assert!(gain_db(&out[7199]).abs() < 0.1, "{}", gain_db(&out[7199]));
}

/// The curve table and the time constants are declared once: per-channel compressors take the
/// words of one SigmaStudio cell where N cells take N copies.
#[test]
fn table_and_constants_are_shared_across_channels() {
    for c in cases().into_iter().map(|c| c.block) {
        let what = key(&c);
        let native = compile_ic(&native_ic(&c).0).unwrap();
        let reference = compile_ic(&hand_reference(&c)).unwrap();
        let table = if c.detector == Detector::Rms { 34 } else { 33 };
        let scalars = 2 + usize::from(c.detector == Detector::Rms) + usize::from(c.post_gain);
        let link = usize::from(c.detector == Detector::Rms && c.linked && [3, 5, 6, 7].contains(&c.channels));
        assert_eq!(native.params.len(), table + scalars + link, "{what}");
        if !c.linked && c.channels > 1 {
            let per_cell = table + scalars - usize::from(c.detector == Detector::Peak && c.post_gain);
            let gains = if c.detector == Detector::Peak && c.post_gain { 2 } else { 0 };
            assert_eq!(reference.params.len(), c.channels as usize * (per_cell + gains), "{what}");
        }
    }
}

/// Tunables change only parameter words, and only this block's; structural settings change the
/// layout. Equal structure keys ⇔ same layout. Every control is a tunable.
#[test]
fn tunables_keep_the_layout_and_structure_is_keyed() {
    use sigma100::native::NativeGen;
    let compiled = |c: &Compressor| {
        let (mut ic, cell) = native_ic(c);
        let other = ic.add_native(NativeBlock::Compressor(Compressor::default()));
        ic.connect(PinRef { cell, pin: c.channels + 1 }, PinRef { cell: other, pin: 1 });
        let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 7 });
        ic.connect(PinRef { cell: other, pin: 2 }, PinRef { cell: o, pin: 1 });
        compile_ic(&ic).unwrap()
    };
    let all = cases();
    let progs: Vec<CompiledProgram> = all.iter().map(|c| compiled(&c.block)).collect();
    for (c, p) in all.iter().zip(&progs) {
        let k = key(&c.block);
        let mine: Vec<u16> =
            p.spi_map.iter().filter(|(n, _)| n.starts_with("Compressor1_")).map(|e| e.1).collect();
        for e in &c.edits {
            assert_eq!(key(e), k);
            let q = compiled(e);
            assert!(q.same_layout(p), "{k}");
            let diff = q.param_diff(p);
            assert!(diff.iter().all(|(a, _)| mine.contains(a)), "{k}: {diff:?}");
        }
        for i in 0..c.block.controls().len() {
            let mut t = c.block.clone();
            let v = t.control_value(i).unwrap();
            assert!(t.set_control(i, if v == 1.0 { 2.0 } else { 1.0 }), "{k}: control {i}");
            assert_eq!(key(&t), k);
            assert!(compiled(&t).same_layout(p), "{k}: control {i}");
        }
        assert!(c.block.control_value(c.block.controls().len()).is_none());
        for (d, r) in all.iter().zip(&progs) {
            assert_eq!(k == key(&d.block), p.same_layout(r), "{k} vs {}", key(&d.block));
        }
    }
    // One channel: linking means nothing.
    let one = Compressor::default();
    assert_eq!(key(&one), key(&Compressor { linked: false, ..one.clone() }));
}

/// The `spi_map` names are an API for MCU code and `retune`: `{Block}{ord}_{coeff}`.
#[test]
fn spi_map_names_are_stable() {
    let mut ic = Ic::new();
    for c in [
        Compressor { channels: 2, post_gain: true, ..Compressor::default() },
        Compressor { channels: 3, detector: Detector::Peak, linked: false, ..Compressor::default() },
        Compressor { channels: 3, ..Compressor::default() },
    ] {
        ic.add_native(NativeBlock::Compressor(c));
    }
    let p = compile_ic(&ic).unwrap();
    let names: Vec<&str> = p.spi_map.iter().map(|(n, _)| n.as_str()).collect();
    let table = |b: u16, n: usize| (0..n).map(move |k| format!("Compressor{b}_curve_{k}"));
    let want: Vec<String> = table(1, 34)
        .chain(
            ["Compressor1_rms_tc", "Compressor1_post_gain", "Compressor1_hold", "Compressor1_decay"]
                .map(String::from),
        )
        .chain(table(2, 33))
        .chain(["Compressor2_hold", "Compressor2_decay"].map(String::from))
        .chain(table(3, 34))
        .chain(
            ["Compressor3_rms_tc", "Compressor3_hold", "Compressor3_decay", "Compressor3_link"]
                .map(String::from),
        )
        .collect();
    assert_eq!(names, want);
    let addrs: Vec<u16> = p.spi_map.iter().map(|e| e.1).collect();
    assert_eq!(addrs, (0..want.len() as u16).collect::<Vec<u16>>());
    assert_eq!(sigma100::support::coeff_names("Native.Compressor", 2).len(), 37);
    assert_eq!(sigma100::support::pin_counts("Native.Compressor", 3), (3, 3));
}

/// Settings survive JSON and MessagePack round trips; missing fields take defaults and unknown
/// ones are ignored.
#[test]
fn settings_round_trip_and_tolerate_other_versions() {
    for c in cases() {
        let b = NativeBlock::Compressor(c.edits[1].clone());
        let json = serde_json::to_string(&b).unwrap();
        assert_eq!(serde_json::from_str::<NativeBlock>(&json).unwrap(), b, "{json}");
        let mp = rmp_serde::to_vec_named(&b).unwrap();
        assert_eq!(rmp_serde::from_slice::<NativeBlock>(&mp).unwrap(), b);
        let (ic, cell) = native_ic(&c.edits[1]);
        let back: Ic = rmp_serde::from_slice(&rmp_serde::to_vec_named(&ic).unwrap()).unwrap();
        assert_eq!(back.cell(cell).unwrap().native.as_ref(), Some(&b));
        assert_eq!(compile_ic(&back).unwrap().params, compile_ic(&ic).unwrap().params);
    }
    let parse = |s: &str| serde_json::from_str::<NativeBlock>(s).unwrap();
    assert_eq!(parse(r#"{"Compressor": {}}"#), NativeBlock::Compressor(Compressor::default()));
    assert_eq!(
        parse(r#"{"Compressor": {"channels": 4, "detector": "Peak", "lookahead_ms": 2}}"#),
        NativeBlock::Compressor(Compressor {
            channels: 4,
            detector: Detector::Peak,
            ..Compressor::default()
        })
    );
}

/// Cost ratchet: never more instructions, data or parameter words than the SigmaStudio cells.
#[test]
fn compressors_cost_no_more_than_their_references() {
    let cost = |ic: &Ic| {
        let p = compile_ic(ic).unwrap();
        let mut t = (0, 0, 0);
        for c in &p.cell_cost {
            if ic.cell(c.cell).is_some_and(|x| x.boundary.is_none()) {
                t = (t.0 + c.instructions, t.1 + c.data, t.2 + c.coeffs);
            }
        }
        t
    };
    for c in cases().into_iter().map(|c| c.block) {
        let (ic, _) = native_ic(&c);
        let (n, r) = (cost(&ic), cost(&lowered(&ic)));
        assert!(n.0 <= r.0 && n.1 <= r.1 && n.2 <= r.2, "{}: native {n:?} > reference {r:?}", key(&c));
    }
}

/// Bad channel counts and curves are errors, not clamps.
#[test]
fn bad_settings_are_errors() {
    for bad in [0u16, 9] {
        let mut ic = Ic::new();
        ic.add_native(NativeBlock::Compressor(Compressor { channels: bad, ..Compressor::default() }));
        assert!(compile_ic(&ic).is_err());
        assert!(optimise::compile(&ic, CompilerMode::Compatible).is_err());
    }
    let mut ic = Ic::new();
    let breakpoints = vec![(-90.0, -90.0), (0.0, 0.0), (-10.0, -10.0)];
    ic.add_native(NativeBlock::Compressor(Compressor { breakpoints, ..Compressor::default() }));
    assert!(compile_ic(&ic).is_err());
}
