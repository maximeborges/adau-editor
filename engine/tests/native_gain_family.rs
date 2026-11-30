//! The gain family of native blocks (`Native.Volume`, `Native.Mute`, `Native.Polarity`,
//! `Native.Clipper`, `Native.DC`) against their SigmaStudio references. All class A
//! (docs/internals/NATIVE.md): every output word of every sample is identical in the interpreter,
//! at 1, 2 and 8 channels, across Live parameter changes applied through `param_diff` (for Volume:
//! the RC ramp, including mute and unmute, sample for sample). Also: coefficient sharing, tunables
//! never change the layout, the `spi_map` naming scheme, serde compatibility, Compatible-mode
//! lowering = the hand-built SigmaStudio design, and a cost ratchet.

use sigma100::compile::{compile_ic, CompiledProgram};
use sigma100::native::{self, Clipper, Dc, Gain, Mute, NativeBlock, Polarity, Volume};
use sigma100::optimise::{self, CompilerMode};
use sigma100::schematic::{Boundary, Ic, PinRef};
use sigma100::sim::Sim;
use sigma100::support;
use sigma100::Q5_23;

/// `digout` channels in SigmaStudio's listing order (DAC0..3, then DIG0..7).
const DIGOUTS: [u16; 12] = [8, 9, 10, 11, 0, 1, 2, 3, 4, 5, 6, 7];

/// Pseudo-random 5.23 words in ±0.25 plus a ±0.9 step every 97 samples (so clippers clip).
fn signal(seed: u64) -> impl FnMut(usize) -> i64 {
    let mut x = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    move |n| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let noise = ((x >> 11) as i64 % (1 << 21)) - (1 << 20);
        let step = if (n / 97) % 2 == 0 { 7_549_747 } else { -7_549_747 };
        noise + if (n / 97) % 3 == 0 { step } else { 0 }
    }
}

/// SigmaStudio's own control formula for `class` (default sample rate), `n` coefficients.
fn sigma(class: &str, values: &[f64], n: usize) -> Vec<f64> {
    let mut p = vec![0.0; n];
    sigma100::params::apply(class, values, sigma100::params::Ctx::new(48_000.0, 1), &mut p);
    p
}

/// Pins of a grown SigmaStudio cell: channel `ch` is `P2ch+1` in, `P2ch+2` out.
fn grown_pins(id: u32, n: u16) -> (Vec<Vec<PinRef>>, Vec<PinRef>) {
    (
        (0..n).map(|c| vec![PinRef { cell: id, pin: 2 * c + 1 }]).collect(),
        (0..n).map(|c| PinRef { cell: id, pin: 2 * c + 2 }).collect(),
    )
}

/// One `class` cell per channel (P1 in, P2 out), with `params(ch)`.
fn per_channel(
    ic: &mut Ic,
    class: &str,
    n: u16,
    params: impl Fn(usize) -> Vec<f64>,
) -> (Vec<Vec<PinRef>>, Vec<PinRef>) {
    let ids: Vec<u32> = (0..n as usize).map(|c| ic.add(class, params(c))).collect();
    (
        ids.iter().map(|&id| vec![PinRef { cell: id, pin: 1 }]).collect(),
        ids.iter().map(|&id| PinRef { cell: id, pin: 2 }).collect(),
    )
}

/// In (one serial channel per block input) → the cells `place` adds → one output per block
/// output. `place` returns where each input lands and which pin drives each output.
fn design(ins: usize, outs: usize, place: impl FnOnce(&mut Ic) -> (Vec<Vec<PinRef>>, Vec<PinRef>)) -> Ic {
    let mut ic = Ic::new();
    let inp = (ins > 0).then(|| ic.add_boundary("ICSigma100In", Boundary::In { in_channels: ins as u16 }));
    let (to, from) = place(&mut ic);
    let o: Vec<u32> =
        (0..outs).map(|k| ic.add_boundary("ICSigma100Out", Boundary::Out { digout: DIGOUTS[k] })).collect();
    for (k, pins) in to.iter().enumerate() {
        for &p in pins {
            ic.connect(PinRef { cell: inp.unwrap(), pin: k as u16 + 1 }, p);
        }
    }
    for (k, &f) in from.iter().enumerate() {
        ic.connect(f, PinRef { cell: o[k], pin: 1 });
    }
    ic
}

fn io(b: &NativeBlock) -> (usize, usize) {
    let (i, o) = b.generator().pins();
    (i.len(), o.len())
}

/// The native block in [`design`].
fn native_ic(b: &NativeBlock) -> (Ic, u32) {
    let (ins, outs) = io(b);
    let mut cell = 0;
    let ic = design(ins, outs, |ic| {
        cell = ic.add_native(b.clone());
        let to = (0..ins as u16).map(|k| vec![PinRef { cell, pin: k + 1 }]).collect();
        let from = (0..outs as u16).map(|k| PinRef { cell, pin: ins as u16 + k + 1 }).collect();
        (to, from)
    });
    (ic, cell)
}

/// The same design built by hand from SigmaStudio cells, independently of `reference()`.
fn hand_reference(b: &NativeBlock) -> Ic {
    let (ins, outs) = io(b);
    design(ins, outs, |ic| match b {
        NativeBlock::Volume(v) => {
            let words = |ch: usize| {
                let mut p = sigma("SWGain1940DBAlg", &[v.channel_gain_db(ch), v.slew_step], 2);
                if v.muted {
                    p[0] = 0.0;
                }
                p
            };
            if v.linked {
                let id = ic.add_repeated("SWGain1940DBAlg", words(0), v.channels);
                grown_pins(id, v.channels)
            } else {
                per_channel(ic, "SWGain1940DBAlg", v.channels, words)
            }
        }
        NativeBlock::Mute(m) => {
            let (class, n) = if m.clickless { ("MuteSWSlewAlg", 2) } else { ("MuteNoSlewAlg", 1) };
            let id = ic.add_repeated(class, sigma(class, &[m.muted as u8 as f64], n), m.channels);
            grown_pins(id, m.channels)
        }
        NativeBlock::Polarity(p) => per_channel(ic, "EQ1940Invert", p.channels, |ch| {
            sigma("EQ1940Invert", &[p.is_inverted(ch) as u8 as f64], 1)
        }),
        NativeBlock::Clipper(c) => {
            let id =
                ic.add_repeated("HardClipNewAlg", sigma("HardClipNewAlg", &[c.threshold_db], 1), c.channels);
            grown_pins(id, c.channels)
        }
        NativeBlock::Dc(d) => {
            let id = ic.add("DCInpAlg", sigma("DCInpAlg", &[d.value], 1));
            (Vec::new(), vec![PinRef { cell: id, pin: 1 }])
        }
        _ => unreachable!("other blocks have their own test files"),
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

/// A block and the Live edits (tunables only) applied one after the other mid-run.
struct Case {
    block: NativeBlock,
    edits: Vec<NativeBlock>,
}

fn case(block: NativeBlock, edit: impl Fn(&mut NativeBlock, usize)) -> Case {
    let mut edits = Vec::new();
    let mut b = block.clone();
    for k in 0..3 {
        edit(&mut b, k);
        edits.push(b.clone());
    }
    Case { block, edits }
}

fn volume(n: u16, linked: bool) -> Volume {
    let per = [-6.0, 0.0, 12.0, -80.0, -0.5, 6.0, -20.0, 24.0];
    Volume {
        channels: n,
        gain_db: -3.5,
        linked,
        channel_gains_db: per[..n as usize].to_vec(),
        slew_step: 6.0,
        muted: false,
    }
}

/// Every block at 1, 2 and 8 channels (both settings of each structural switch), with three edits:
/// Volume mutes, unmutes, then changes gains and slew; Mute mutes and unmutes; Polarity flips;
/// Clipper moves its threshold; DC changes its value.
fn cases() -> Vec<Case> {
    let mut v = Vec::new();
    for n in [1u16, 2, 8] {
        for linked in [true, false] {
            v.push(case(NativeBlock::Volume(volume(n, linked)), |b, k| {
                let NativeBlock::Volume(v) = b else { unreachable!() };
                match k {
                    0 => v.muted = true,
                    1 => v.muted = false,
                    _ => {
                        v.gain_db = 3.0;
                        v.channel_gains_db.iter_mut().for_each(|d| *d -= 4.0);
                        v.slew_step = 4.0;
                    }
                }
            }));
        }
        for clickless in [true, false] {
            v.push(case(NativeBlock::Mute(Mute { channels: n, muted: false, clickless }), |b, k| {
                let NativeBlock::Mute(m) = b else { unreachable!() };
                m.muted = k % 2 == 0;
            }));
        }
        let inverted = (0..n).map(|c| c % 2 == 1).collect();
        v.push(case(NativeBlock::Polarity(Polarity { channels: n, inverted }), |b, _| {
            let NativeBlock::Polarity(p) = b else { unreachable!() };
            let n = p.channels as usize;
            p.inverted = (0..n).map(|c| !p.is_inverted(c)).collect();
        }));
        v.push(case(NativeBlock::Clipper(Clipper { channels: n, threshold_db: -6.0 }), |b, k| {
            let NativeBlock::Clipper(c) = b else { unreachable!() };
            c.threshold_db = [-12.0, 3.0, -1.0][k];
        }));
    }
    v.push(case(NativeBlock::Dc(Dc { value: 0.3 }), |b, k| {
        let NativeBlock::Dc(d) = b else { unreachable!() };
        d.value = [-0.7, 1.5, 0.0][k];
    }));
    v
}

/// Run both cores `len` samples on the same inputs; every output word must match.
fn compare(sa: &mut Sim, sb: &mut Sim, ins: usize, from: usize, len: usize, what: &str) -> Vec<[i64; 12]> {
    let mut gens: Vec<_> = (0..ins).map(|c| signal(c as u64 + 1)).collect();
    // Skip the generators to `from` so each segment continues the same signal.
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
/// edit written as a parameter diff.
#[test]
fn gain_family_is_bit_identical_to_its_references() {
    const LEN: usize = 700;
    for c in cases() {
        let what = c.block.generator().structure_key();
        let (ins, outs) = io(&c.block);
        let (ic, _) = native_ic(&c.block);
        let mut a = compile_ic(&ic).unwrap_or_else(|e| panic!("{what}: {e}"));
        let mut b = compile_ic(&lowered(&ic)).unwrap();
        let (mut sa, mut sb) = (Sim::new(&a), Sim::new(&b));
        let first = compare(&mut sa, &mut sb, ins, 0, LEN, &what);
        // Not trivially equal: every output carries signal.
        for ch in 0..outs {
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
            compare(&mut sa, &mut sb, ins, LEN * (k + 1), LEN, &format!("{what} edit {k}"));
            (a, b) = (a2, b2);
        }
    }
}

/// Volume's ramp, functionally: a DC level through a volume rises along SigmaStudio's RC curve,
/// ramps down to silence when muted and back up when unmuted, and the reference does the same,
/// sample for sample.
#[test]
fn volume_ramps_through_mute_and_unmute() {
    for linked in [true, false] {
        let v = Volume { channels: 2, linked, gain_db: -6.0, slew_step: 5.0, ..Volume::default() };
        let build = |v: &Volume| {
            let mut ic = Ic::new();
            let dc = ic.add_native(NativeBlock::Dc(Dc { value: 0.5 }));
            let cell = ic.add_native(NativeBlock::Volume(v.clone()));
            ic.connect(PinRef { cell: dc, pin: 1 }, PinRef { cell, pin: 1 });
            ic.connect(PinRef { cell: dc, pin: 1 }, PinRef { cell, pin: 2 });
            for (ch, &digout) in DIGOUTS[..2].iter().enumerate() {
                let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout });
                ic.connect(PinRef { cell, pin: 3 + ch as u16 }, PinRef { cell: o, pin: 1 });
            }
            ic
        };
        let ic = build(&v);
        let (a, b) = (compile_ic(&ic).unwrap(), compile_ic(&lowered(&ic)).unwrap());
        let (mut sa, mut sb) = (Sim::new(&a), Sim::new(&b));
        let run = |sa: &mut Sim, sb: &mut Sim, len: usize| {
            let (oa, ob) = (sa.run(len, |_| Vec::new()), sb.run(len, |_| Vec::new()));
            assert_eq!(oa, ob, "linked={linked}");
            oa.iter().map(|o| o[DIGOUTS[0] as usize]).collect::<Vec<i64>>()
        };
        let level = (0.5 * 10f64.powf(-6.0 / 20.0) * (1 << 23) as f64) as i64;
        let up = run(&mut sa, &mut sb, 600);
        assert!(up.windows(2).all(|w| w[1] >= w[0]), "rises monotonically");
        assert!(up[0] < level / 10, "starts from silence: {}", up[0]);
        assert!((up[599] - level).abs() < level / 1000, "settles at -6 dB: {} vs {level}", up[599]);

        // Live writes: every parameter word of the new settings (same layout).
        let step = |sa: &mut Sim, sb: &mut Sim, v: &Volume| {
            let next = compile_ic(&build(v)).unwrap();
            let nb = compile_ic(&lowered(&build(v))).unwrap();
            assert!(next.same_layout(&a) && nb.same_layout(&b));
            apply_diff(sa, &next.param_words());
            apply_diff(sb, &nb.param_words());
        };
        step(&mut sa, &mut sb, &Volume { muted: true, ..v.clone() });
        let down = run(&mut sa, &mut sb, 600);
        assert!(down[0] > level / 2, "a ramp, not a cut");
        assert!(down.windows(2).all(|w| w[1] <= w[0]), "falls monotonically");
        assert!(down[599].abs() < level / 1000, "muted: {}", down[599]);

        step(&mut sa, &mut sb, &v);
        let again = run(&mut sa, &mut sb, 600);
        assert!(again[0] < level / 2, "unmute ramps too");
        assert!((again[599] - level).abs() < level / 1000, "unmuted: {} vs {level}", again[599]);
    }
}

/// Coefficient words per block, against the reference's: Volume shares one `step` (N + 1 words
/// unlinked, 2 linked, where N SigmaStudio cells take 2N); the grown references already share.
#[test]
fn coefficients_are_shared_across_channels() {
    for c in cases() {
        let what = c.block.generator().structure_key();
        let native = compile_ic(&native_ic(&c.block).0).unwrap();
        let reference = compile_ic(&hand_reference(&c.block)).unwrap();
        let (mine, theirs) = (native.params.len(), reference.params.len());
        let expect = match &c.block {
            NativeBlock::Volume(v) if v.linked => (2, 2),
            NativeBlock::Volume(v) => (v.channels as usize + 1, 2 * v.channels as usize),
            NativeBlock::Mute(m) => (if m.clickless { 2 } else { 1 }, if m.clickless { 2 } else { 1 }),
            NativeBlock::Polarity(p) => (p.channels as usize, p.channels as usize),
            NativeBlock::Clipper(_) | NativeBlock::Dc(_) => (1, 1),
            _ => unreachable!(),
        };
        assert_eq!((mine, theirs), expect, "{what}");
        assert_eq!(native.coeff_used as usize, mine, "{what}");
    }
}

/// Tunables change only parameter words, and only this block's; structural settings change the
/// layout. Equal structure keys ⇔ same layout.
#[test]
fn tunables_keep_the_layout_and_structure_is_keyed() {
    // A second block whose words must stay untouched.
    let compiled = |b: &NativeBlock| {
        let (mut ic, cell) = native_ic(b);
        let other = ic.add_native(NativeBlock::Gain(Gain { gain_db: -12.0, ..Gain::default() }));
        let (ins, _) = io(b);
        ic.connect(PinRef { cell, pin: ins as u16 + 1 }, PinRef { cell: other, pin: 1 });
        let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 7 });
        ic.connect(PinRef { cell: other, pin: 2 }, PinRef { cell: o, pin: 1 });
        compile_ic(&ic).unwrap()
    };
    let all = cases();
    let progs: Vec<CompiledProgram> = all.iter().map(|c| compiled(&c.block)).collect();
    for (c, p) in all.iter().zip(&progs) {
        let key = c.block.generator().structure_key();
        let prefix = format!("{}1_", c.block.class().strip_prefix("Native.").unwrap());
        let mine: Vec<u16> = p.spi_map.iter().filter(|(n, _)| n.starts_with(&prefix)).map(|e| e.1).collect();
        assert!(!mine.is_empty(), "{key}");
        for e in &c.edits {
            assert_eq!(e.generator().structure_key(), key);
            let q = compiled(e);
            assert!(q.same_layout(p), "{key}");
            let diff = q.param_diff(p);
            assert!(diff.iter().all(|(a, _)| mine.contains(a)), "{key}: {diff:?}");
        }
        // Every control is a tunable.
        for k in 0..c.block.generator().controls().len() {
            let mut t = c.block.clone();
            let v = t.generator().control_value(k).unwrap();
            assert!(t.generator_mut().set_control(k, if v == 0.0 { 1.0 } else { 0.0 }));
            assert_eq!(t.generator().structure_key(), key);
            assert!(compiled(&t).same_layout(p), "{key}: control {k}");
        }
        for (d, r) in all.iter().zip(&progs) {
            if c.block.class() == d.block.class() {
                let same = key == d.block.generator().structure_key();
                assert_eq!(same, p.same_layout(r), "{key} vs {}", d.block.generator().structure_key());
            }
        }
    }
}

/// The `spi_map` names are an API for MCU code and `retune`: `{Block}{ord}_{coeff}`.
#[test]
fn spi_map_names_are_stable() {
    let mut ic = Ic::new();
    for b in [
        NativeBlock::Volume(Volume { channels: 2, ..Volume::default() }),
        NativeBlock::Volume(Volume { channels: 3, linked: false, ..Volume::default() }),
        NativeBlock::Mute(Mute { channels: 2, ..Mute::default() }),
        NativeBlock::Mute(Mute { channels: 2, clickless: false, ..Mute::default() }),
        NativeBlock::Polarity(Polarity { channels: 2, ..Polarity::default() }),
        NativeBlock::Clipper(Clipper { channels: 2, ..Clipper::default() }),
        NativeBlock::Dc(Dc::default()),
    ] {
        ic.add_native(b);
    }
    let p = compile_ic(&ic).unwrap();
    let got: Vec<&str> = p.spi_map.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        got,
        [
            "Volume1_target",
            "Volume1_step",
            "Volume2_target_ch1",
            "Volume2_target_ch2",
            "Volume2_target_ch3",
            "Volume2_step",
            "Mute1_mute",
            "Mute1_step",
            "Mute2_mute",
            "Polarity1_sign_ch1",
            "Polarity1_sign_ch2",
            "Clipper1_threshold",
            "DC1_value",
        ]
    );
    let addrs: Vec<u16> = p.spi_map.iter().map(|e| e.1).collect();
    assert_eq!(addrs, (0..13).collect::<Vec<u16>>());
    // The editor's per-class lookups see the default settings' names.
    assert_eq!(support::coeff_names("Native.Volume", 3), ["target", "step"]);
    assert_eq!(support::coeff_names("Native.Mute", 3), ["mute", "step"]);
    assert_eq!(support::coeff_names("Native.Polarity", 2), ["sign_ch1", "sign_ch2"]);
    assert_eq!(support::coeff_names("Native.Clipper", 4), ["threshold"]);
    assert_eq!(support::coeff_names("Native.DC", 1), ["value"]);
}

/// Settings survive JSON and MessagePack round trips (alone and inside an `Ic`); missing fields
/// take defaults and unknown ones are ignored.
#[test]
fn settings_round_trip_and_tolerate_other_versions() {
    for c in cases() {
        let b = c.edits.last().unwrap();
        let json = serde_json::to_string(b).unwrap();
        assert_eq!(&serde_json::from_str::<NativeBlock>(&json).unwrap(), b, "{json}");
        let mp = rmp_serde::to_vec_named(b).unwrap();
        assert_eq!(&rmp_serde::from_slice::<NativeBlock>(&mp).unwrap(), b);
        let (ic, cell) = native_ic(b);
        let back: Ic = rmp_serde::from_slice(&rmp_serde::to_vec_named(&ic).unwrap()).unwrap();
        assert_eq!(back.cell(cell).unwrap().native.as_ref(), Some(b));
        assert_eq!(compile_ic(&back).unwrap().params, compile_ic(&ic).unwrap().params);
    }
    let parse = |s: &str| serde_json::from_str::<NativeBlock>(s).unwrap();
    assert_eq!(parse(r#"{"Volume": {}}"#), NativeBlock::Volume(Volume::default()));
    assert_eq!(parse(r#"{"Mute": {}}"#), NativeBlock::Mute(Mute::default()));
    assert_eq!(parse(r#"{"Polarity": {}}"#), NativeBlock::Polarity(Polarity::default()));
    assert_eq!(parse(r#"{"Clipper": {}}"#), NativeBlock::Clipper(Clipper::default()));
    assert_eq!(parse(r#"{"DC": {}}"#), NativeBlock::Dc(Dc::default()));
    assert_eq!(
        parse(r#"{"Volume": {"channels": 4, "muted": true, "curve": "log"}}"#),
        NativeBlock::Volume(Volume { channels: 4, muted: true, ..Volume::default() })
    );
    assert_eq!(
        serde_json::to_string(&NativeBlock::Dc(Dc { value: 0.5 })).unwrap(),
        r#"{"DC":{"value":0.5}}"#
    );
}

/// Compatible mode compiles the reference cells: exactly the program, parameter RAM and `spi_map`
/// of the hand-built SigmaStudio design. Where the generator emits SigmaStudio's code with the
/// same coefficients (grown Mute and Clipper, Polarity, DC, linked Volume), the Optimised program
/// is word-for-word the reference's too.
#[test]
fn compatible_mode_lowers_to_sigmastudio_cells() {
    for c in cases() {
        for b in std::iter::once(&c.block).chain(&c.edits) {
            let what = b.generator().structure_key();
            let (ic, cell) = native_ic(b);
            let (compat, _) = optimise::compile(&ic, CompilerMode::Compatible).unwrap();
            let hand = compile_ic(&hand_reference(b)).unwrap();
            assert_eq!(compat.program, hand.program, "{what}");
            assert_eq!(compat.params, hand.params, "{what}");
            assert_eq!(compat.spi_map, hand.spi_map, "{what}");
            let (opt, _) = optimise::compile(&ic, CompilerMode::Optimised).unwrap();
            let native = compile_ic(&ic).unwrap();
            assert_eq!(opt.program, native.program, "{what}");
            assert!(lowered(&ic).cell(cell).is_some_and(|c| c.native.is_none()), "{what}");
            let verbatim = !matches!(b, NativeBlock::Volume(v) if !v.linked);
            if verbatim {
                assert_eq!(native.program, hand.program, "{what}");
                assert_eq!(native.params, hand.params, "{what}");
            }
        }
    }
}

/// Cost ratchet: a native block never takes more instructions, data or parameter words than the
/// SigmaStudio cells it replaces.
#[test]
fn gain_family_costs_no_more_than_its_references() {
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
    for c in cases() {
        let what = c.block.generator().structure_key();
        let (ic, _) = native_ic(&c.block);
        let (n, r) = (cost(&ic), cost(&lowered(&ic)));
        assert!(n.0 <= r.0 && n.1 <= r.1 && n.2 <= r.2, "{what}: native {n:?} > reference {r:?}");
        if let NativeBlock::Volume(v) = &c.block {
            if !v.linked {
                assert_eq!(r.2 - n.2, v.channels - 1, "{what}: one shared step");
            }
        }
    }
}

/// The editor-facing lookups work for every class (channels passed as `repeat`), and bad channel
/// counts are errors.
#[test]
fn support_lookups_and_channel_limits() {
    for class in ["Native.Volume", "Native.Mute", "Native.Polarity", "Native.Clipper", "Native.DC"] {
        assert!(native::classes().any(|c| c == class), "{class} registered");
        assert!(support::cell_status(class).is_ok(), "{class}");
    }
    for class in ["Native.Volume", "Native.Mute", "Native.Polarity", "Native.Clipper"] {
        for n in [1u16, 2, 8] {
            assert_eq!(support::pin_counts(class, n), (n as usize, n as usize), "{class}");
            for k in 0..n as usize {
                assert_eq!(support::schematic_pin(class, n, true, k), k as u16 + 1);
                assert_eq!(support::schematic_pin(class, n, false, k), n + k as u16 + 1);
            }
        }
        for bad in [0u16, 9] {
            let mut b = NativeBlock::default_for(class, 1).unwrap();
            match &mut b {
                NativeBlock::Volume(x) => x.channels = bad,
                NativeBlock::Mute(x) => x.channels = bad,
                NativeBlock::Polarity(x) => x.channels = bad,
                NativeBlock::Clipper(x) => x.channels = bad,
                _ => unreachable!(),
            }
            let mut ic = Ic::new();
            ic.add_native(b);
            assert!(compile_ic(&ic).is_err(), "{class} at {bad} channels");
            assert!(optimise::compile(&ic, CompilerMode::Compatible).is_err(), "{class} at {bad} channels");
        }
    }
    assert_eq!(support::pin_counts("Native.DC", 4), (0, 1));
}

/// Controls and tunable settings address declared coefficients; controls stay inside their
/// ranges' defaults.
#[test]
fn controls_address_declared_coefficients() {
    for c in cases() {
        let what = c.block.generator().structure_key();
        let (ic, cell) = native_ic(&c.block);
        let names = sigma100::compile::coeff_names(ic.cell(cell).unwrap()).unwrap();
        let g = c.block.generator();
        assert_eq!(g.coeff_values().len(), names.len(), "{what}");
        let mut written = vec![false; names.len()];
        for (k, ctl) in g.controls().iter().enumerate() {
            assert!(ctl.min <= ctl.default && ctl.default <= ctl.max, "{what}: {}", ctl.label);
            assert!(ctl.hard_min <= ctl.min && ctl.max <= ctl.hard_max, "{what}: {}", ctl.label);
            assert!(g.control_value(k).is_some());
            for &i in &ctl.coeffs {
                written[i] = true;
            }
        }
        assert!(g.control_value(g.controls().len()).is_none());
        // On / off switches (mute, invert) are tunable settings, each naming its words.
        for s in g.settings().iter().filter(|s| !s.structural) {
            for &i in &s.coeffs {
                written[i] = true;
            }
        }
        // Every coefficient but the clickless mute's sample-rate-derived step has a control.
        let internal = matches!(c.block, NativeBlock::Mute(Mute { clickless: true, .. }));
        assert_eq!(written.iter().filter(|w| !**w).count(), internal as usize, "{what}");
    }
}
