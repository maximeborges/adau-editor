//! `Native.Gain` against its SigmaStudio reference (one `Gain1940AlgNS` per channel). Class A
//! (docs/internals/NATIVE.md): every output word of every sample must be identical in the
//! interpreter, including across a Live parameter change applied through `param_diff`. Also: one
//! parameter word when linked, tunables never change the layout, the `spi_map` naming scheme, serde
//! compatibility, Compatible-mode lowering and a cost ratchet.

use sigma100::compile::{compile_ic, CompiledProgram};
use sigma100::native::{self, Gain, NativeBlock, NativeGen};
use sigma100::optimise::{self, CompilerMode};
use sigma100::schematic::{Boundary, CellInstance, Ic, PinRef};
use sigma100::sim::Sim;
use sigma100::support;
use sigma100::Q5_23;

/// `digout` channels in SigmaStudio's listing order (DAC0..3, then DIG0..7).
const DIGOUTS: [u16; 12] = [8, 9, 10, 11, 0, 1, 2, 3, 4, 5, 6, 7];

/// Pseudo-random 5.23 words in ±0.25 plus a ±0.9 step every 97 samples (so +dB gains saturate).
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

/// Gain settings with distinct per-channel gains (including boosts that clip).
fn gain(channels: u16, linked: bool) -> Gain {
    let per = [-6.0, 0.0, 12.0, -80.0, -0.5, 6.0, -20.0, 24.0];
    Gain { channels, gain_db: -3.5, linked, channel_gains_db: per[..channels as usize].to_vec() }
}

/// In (one serial channel per gain channel) → `Native.Gain` → one output per channel.
fn native_ic(g: &Gain) -> (Ic, u32) {
    let n = g.channels;
    let mut ic = Ic::new();
    let inp = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: n });
    let cell = ic.add_native(NativeBlock::Gain(g.clone()));
    for ch in 0..n {
        ic.connect(PinRef { cell: inp, pin: ch + 1 }, PinRef { cell, pin: ch + 1 });
    }
    for ch in 0..n {
        let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: DIGOUTS[ch as usize] });
        ic.connect(PinRef { cell, pin: n + ch + 1 }, PinRef { cell: o, pin: 1 });
    }
    (ic, cell)
}

/// The same design built by hand from SigmaStudio cells: one `Gain1940AlgNS` per channel, its
/// coefficient set by SigmaStudio's own control formula.
fn hand_reference(g: &Gain) -> Ic {
    let n = g.channels;
    let mut ic = Ic::new();
    let inp = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: n });
    let cells: Vec<u32> = (0..n as usize)
        .map(|ch| {
            let mut p = vec![0.0];
            let ctx = sigma100::params::Ctx::new(48_000.0, 1);
            sigma100::params::apply("Gain1940AlgNS", &[g.channel_gain_db(ch)], ctx, &mut p);
            ic.add("Gain1940AlgNS", p)
        })
        .collect();
    let outs: Vec<u32> = (0..n as usize)
        .map(|ch| ic.add_boundary("ICSigma100Out", Boundary::Out { digout: DIGOUTS[ch] }))
        .collect();
    for (ch, &c) in cells.iter().enumerate() {
        ic.connect(PinRef { cell: inp, pin: ch as u16 + 1 }, PinRef { cell: c, pin: 1 });
    }
    for (&c, &o) in cells.iter().zip(&outs) {
        ic.connect(PinRef { cell: c, pin: 2 }, PinRef { cell: o, pin: 1 });
    }
    ic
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

fn configs() -> Vec<Gain> {
    [1u16, 2, 8].iter().flat_map(|&n| [gain(n, true), gain(n, false)]).collect()
}

/// Class A: the generator and its reference produce identical output words for noise and steps,
/// before and after a mid-run gain change written as a parameter diff.
#[test]
fn native_gain_is_bit_identical_to_its_reference() {
    for g in configs() {
        let what = g.structure_key();
        let n = g.channels as usize;
        let (ic, _) = native_ic(&g);
        let a = compile_ic(&ic).unwrap_or_else(|e| panic!("{what}: {e}"));
        let b = compile_ic(&lowered(&ic)).unwrap();
        let (mut sa, mut sb) = (Sim::new(&a), Sim::new(&b));
        let mut gens: Vec<_> = (0..n).map(|c| signal(c as u64 + 1)).collect();
        let mut feed = |k: usize| gens.iter_mut().map(|f| f(k)).collect::<Vec<i64>>();
        let mut check = |sa: &mut Sim, sb: &mut Sim, from: usize, len: usize| {
            let mut heard = vec![false; n];
            for k in from..from + len {
                let input = feed(k);
                let (oa, ob) = (sa.run(1, |_| input.clone()), sb.run(1, |_| input.clone()));
                assert_eq!(oa, ob, "{what}: sample {k}");
                for (ch, h) in heard.iter_mut().enumerate() {
                    *h |= oa[0][DIGOUTS[ch] as usize] != 0;
                }
            }
            // Not trivially equal: every channel carries signal.
            assert!(heard.iter().all(|&h| h), "{what}: a silent channel");
        };
        check(&mut sa, &mut sb, 0, 600);

        // Live change: new gains, same program; push only the changed words to each core.
        let mut g2 = g.clone();
        g2.gain_db = 9.0;
        g2.channel_gains_db.iter_mut().for_each(|d| *d -= 4.0);
        let (ic2, _) = native_ic(&g2);
        let a2 = compile_ic(&ic2).unwrap();
        let b2 = compile_ic(&lowered(&ic2)).unwrap();
        assert!(a2.same_layout(&a) && b2.same_layout(&b), "{what}");
        let (da, db) = (a2.param_diff(&a), b2.param_diff(&b));
        assert!(!da.is_empty(), "{what}");
        apply_diff(&mut sa, &da);
        apply_diff(&mut sb, &db);
        check(&mut sa, &mut sb, 600, 600);
    }
}

/// A linked gain takes one parameter word whatever its channel count; unlinked, one per channel,
/// like the reference.
#[test]
fn linked_gain_uses_one_coefficient_word() {
    for n in [1u16, 2, 4, 8] {
        let linked = compile_ic(&native_ic(&gain(n, true)).0).unwrap();
        assert_eq!((linked.params.len(), linked.coeff_used), (1, 1), "{n} channels");
        let unlinked = compile_ic(&native_ic(&gain(n, false)).0).unwrap();
        assert_eq!(unlinked.params.len(), n as usize);
        let reference = compile_ic(&hand_reference(&gain(n, true))).unwrap();
        assert_eq!(reference.params.len(), n as usize);
    }
}

/// Tunables change only parameter words, and only this block's; structural settings change the
/// layout. Equal structure keys ⇔ same layout.
#[test]
fn gain_is_tunable_and_structure_is_keyed() {
    // A second block whose words must stay untouched.
    let design = |g: &Gain| {
        let (mut ic, cell) = native_ic(g);
        let other = ic.add_native(NativeBlock::Gain(Gain { gain_db: -12.0, ..Gain::default() }));
        ic.connect(PinRef { cell, pin: g.channels + 1 }, PinRef { cell: other, pin: 1 });
        let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 7 });
        ic.connect(PinRef { cell: other, pin: 2 }, PinRef { cell: o, pin: 1 });
        compile_ic(&ic).unwrap()
    };
    let variants: Vec<Gain> = configs();
    let progs: Vec<CompiledProgram> = variants.iter().map(design).collect();
    for (g, p) in variants.iter().zip(&progs) {
        let mut t = g.clone();
        t.gain_db = -40.0;
        t.channel_gains_db.iter_mut().for_each(|d| *d = 3.0);
        let q = design(&t);
        assert!(q.same_layout(p), "{}", g.structure_key());
        let mine: Vec<u16> = p.spi_map.iter().filter(|(n, _)| n.starts_with("Gain1_")).map(|e| e.1).collect();
        let diff = q.param_diff(p);
        assert!(!diff.is_empty());
        assert!(diff.iter().all(|(a, _)| mine.contains(a)), "{}: {diff:?}", g.structure_key());
        for (h, r) in variants.iter().zip(&progs) {
            assert_eq!(g.structure_key() == h.structure_key(), p.same_layout(r), "{g:?} vs {h:?}");
        }
    }
}

/// The `spi_map` names are an API for MCU code and `retune`: `{Block}{ord}_{coeff}`.
#[test]
fn spi_map_names_are_stable() {
    let mut ic = Ic::new();
    let inp = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
    let a = ic.add_native(NativeBlock::Gain(Gain { channels: 2, ..Gain::default() }));
    let s = ic.add("Gain1940AlgNS", vec![1.0]);
    let b = ic.add_native(NativeBlock::Gain(Gain { channels: 3, linked: false, ..Gain::default() }));
    ic.connect(PinRef { cell: inp, pin: 1 }, PinRef { cell: a, pin: 1 });
    ic.connect(PinRef { cell: inp, pin: 2 }, PinRef { cell: a, pin: 2 });
    ic.connect(PinRef { cell: a, pin: 3 }, PinRef { cell: s, pin: 1 });
    ic.connect(PinRef { cell: s, pin: 2 }, PinRef { cell: b, pin: 1 });
    let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
    ic.connect(PinRef { cell: b, pin: 4 }, PinRef { cell: o, pin: 1 });
    let p = compile_ic(&ic).unwrap();
    let got: Vec<(&str, u16)> = p.spi_map.iter().map(|(n, a)| (n.as_str(), *a)).collect();
    assert_eq!(
        got,
        [
            ("Gain1_gain", 0),
            ("Gain1940AlgNS1_3", 1),
            ("Gain2_gain_ch1", 2),
            ("Gain2_gain_ch2", 3),
            ("Gain2_gain_ch3", 4)
        ]
    );
    // The editor's per-class lookups see the same names (base names, in declaration order).
    assert_eq!(support::coeff_names("Native.Gain", 3), ["gain"]);
    assert_eq!(
        sigma100::compile::coeff_names(ic.cell(b).unwrap()).unwrap(),
        ["gain_ch1", "gain_ch2", "gain_ch3"]
    );
}

/// Settings survive JSON and MessagePack round trips; missing fields take defaults, unknown ones
/// are ignored, and a cell saved before native blocks existed loads with `native: None`.
#[test]
fn settings_round_trip_and_tolerate_other_versions() {
    let block = NativeBlock::Gain(gain(3, false));
    let json = serde_json::to_string(&block).unwrap();
    assert_eq!(serde_json::from_str::<NativeBlock>(&json).unwrap(), block);
    let mp = rmp_serde::to_vec_named(&block).unwrap();
    assert_eq!(rmp_serde::from_slice::<NativeBlock>(&mp).unwrap(), block);

    let (ic, cell) = native_ic(&gain(2, true));
    let back: Ic = rmp_serde::from_slice(&rmp_serde::to_vec_named(&ic).unwrap()).unwrap();
    assert_eq!(compile_ic(&back).unwrap().program, compile_ic(&ic).unwrap().program);
    assert_eq!(back.cell(cell).unwrap().native, ic.cell(cell).unwrap().native);

    let newer: NativeBlock =
        serde_json::from_str(r#"{"Gain": {"channels": 2, "gain_db": -6.0, "slew_ms": 5}}"#).unwrap();
    assert_eq!(newer, NativeBlock::Gain(Gain { channels: 2, gain_db: -6.0, ..Gain::default() }));
    let older: NativeBlock = serde_json::from_str(r#"{"Gain": {}}"#).unwrap();
    assert_eq!(older, NativeBlock::Gain(Gain::default()));

    #[derive(serde::Serialize)]
    struct OldCell {
        id: u32,
        cell_type: String,
        params: Vec<f64>,
        boundary: Option<()>,
        design: Option<()>,
        eq_design: Option<()>,
        repeat: u16,
    }
    let old = OldCell {
        id: 3,
        cell_type: "Gain1940AlgNS".into(),
        params: vec![0.5],
        boundary: None,
        design: None,
        eq_design: None,
        repeat: 0,
    };
    let c: CellInstance = rmp_serde::from_slice(&rmp_serde::to_vec_named(&old).unwrap()).unwrap();
    assert!(c.native.is_none());
}

/// Compatible mode compiles the reference cells: exactly the program, parameter RAM and `spi_map`
/// of the hand-built SigmaStudio design. Optimised compiles the generator.
#[test]
fn compatible_mode_lowers_to_sigmastudio_cells() {
    for g in configs() {
        let what = g.structure_key();
        let (ic, cell) = native_ic(&g);
        let (compat, _) = optimise::compile(&ic, CompilerMode::Compatible).unwrap();
        let hand = compile_ic(&hand_reference(&g)).unwrap();
        assert_eq!(compat.program, hand.program, "{what}");
        assert_eq!(compat.params, hand.params, "{what}");
        assert_eq!(compat.spi_map, hand.spi_map, "{what}");

        let (opt, _) = optimise::compile(&ic, CompilerMode::Optimised).unwrap();
        assert_eq!(opt.program, compile_ic(&ic).unwrap().program, "{what}");

        // The first reference cell keeps the native cell's id; the others get fresh ones.
        let low = lowered(&ic);
        assert_eq!(low.cell(cell).unwrap().cell_type, "Gain1940AlgNS");
        let mut ids: Vec<u32> = low.cells.iter().map(|c| c.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), low.cells.len(), "{what}: unique ids");
        // An unlinked gain's program is the reference's, word for word.
        if !g.linked {
            assert_eq!(compile_ic(&ic).unwrap().program, hand.program, "{what}");
        }
    }
    // Nothing native: Compatible is untouched (no copy).
    let plain = hand_reference(&gain(2, true));
    assert!(matches!(native::lower(&plain).unwrap(), std::borrow::Cow::Borrowed(_)));
}

/// Cost ratchet: the native block never takes more instructions, data or parameter words than the
/// SigmaStudio cells it replaces.
#[test]
fn native_gain_costs_no_more_than_its_reference() {
    for g in configs() {
        let what = g.structure_key();
        let (ic, cell) = native_ic(&g);
        let p = compile_ic(&ic).unwrap();
        let c = p.cell_cost.iter().find(|c| c.cell == cell).unwrap();
        let r = compile_ic(&hand_reference(&g)).unwrap();
        let ref_cells = r.cell_cost.iter().filter(|c| (1..=g.channels as u32).contains(&c.cell));
        let (mut ins, mut data, mut coeffs) = (0, 0, 0);
        for rc in ref_cells {
            ins += rc.instructions;
            data += rc.data;
            coeffs += rc.coeffs;
        }
        assert!(c.instructions <= ins, "{what}: instructions {} > {ins}", c.instructions);
        assert!(c.data <= data, "{what}: data {} > {data}", c.data);
        assert!(c.coeffs <= coeffs, "{what}: coeffs {} > {coeffs}", c.coeffs);
        assert_eq!(c.coeffs, if g.linked { 1 } else { g.channels }, "{what}");
    }
}

/// The editor-facing lookups work for native classes (channels passed as `repeat`).
#[test]
fn support_lookups_cover_native_classes() {
    assert!(support::cell_status("Native.Gain").is_ok());
    for n in [1u16, 2, 8] {
        assert_eq!(support::pin_counts("Native.Gain", n), (n as usize, n as usize));
        for k in 0..n as usize {
            assert_eq!(support::schematic_pin("Native.Gain", n, true, k), k as u16 + 1);
            assert_eq!(support::schematic_pin("Native.Gain", n, false, k), n + k as u16 + 1);
        }
    }
    assert_eq!(native::classes().collect::<Vec<_>>(), ["Native.Gain"]);
    let mut wrong = native_ic(&gain(2, true)).0;
    wrong.cells[1].cell_type = "Native.Other".into();
    assert!(compile_ic(&wrong).unwrap_err().contains("settings are for Native.Gain"));
    wrong.cells[1].native = None;
    assert!(compile_ic(&wrong).unwrap_err().contains("missing block settings"));
    let mut too_many = native_ic(&gain(2, true)).0;
    too_many.cells[1].native = Some(NativeBlock::Gain(Gain { channels: 9, ..Gain::default() }));
    assert!(compile_ic(&too_many).is_err());
    assert!(optimise::compile(&too_many, CompilerMode::Compatible).is_err());
}

/// The generator's controls address its coefficients in declaration order.
#[test]
fn controls_address_declared_coefficients() {
    for g in configs() {
        let cell = native_ic(&g).1;
        let ic = native_ic(&g).0;
        let names = sigma100::compile::coeff_names(ic.cell(cell).unwrap()).unwrap();
        let ctrls = g.controls();
        assert_eq!(ctrls.len(), names.len());
        for c in &ctrls {
            assert!(c.coeffs.iter().all(|&k| k < names.len()));
            assert_eq!((c.min, c.max, c.default, c.unit), (-80.0, 0.0, 0.0, Some("dB")));
        }
        assert_eq!(g.coeff_values().len(), names.len());
    }
}
