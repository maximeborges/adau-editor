//! `Native.EQ` and `Native.FirstOrder` against their SigmaStudio references (`EQ1940…` cells;
//! `FistOrderSingle` / `DCBlockAlgDoublePrec` per channel). Class A (docs/internals/NATIVE.md): every
//! output word of every sample identical in the interpreter, including across a Live change applied
//! through `param_diff`. Also: the EQ cells' program word for word, designed responses measured in
//! the simulator, one coefficient set for N channels, tunables never change the layout, the
//! `spi_map` naming scheme, serde compatibility, Compatible-mode lowering and a cost ratchet.

use sigma100::compile::{compile_ic, CompiledProgram};
use sigma100::filter::{Complex, FS_DEFAULT};
use sigma100::native::eq::{Band, BandType, Precision, Width};
use sigma100::native::first_order::FirstOrderType;
use sigma100::native::{self, Equalizer, FirstOrder, NativeBlock, NativeGen};
use sigma100::optimise::{self, CompilerMode};
use sigma100::schematic::{Boundary, Ic, PinRef};
use sigma100::sim::Sim;
use sigma100::Q5_23;

/// `digout` channels in SigmaStudio's listing order (DAC0..3, then DIG0..7).
const DIGOUTS: [u16; 12] = [8, 9, 10, 11, 0, 1, 2, 3, 4, 5, 6, 7];

/// Pseudo-random 5.23 words in ±0.125 plus a ±0.5 step every 97 samples.
fn signal(seed: u64) -> impl FnMut(usize) -> i64 {
    let mut x = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    move |n| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let noise = ((x >> 11) as i64 % (1 << 20)) - (1 << 19);
        let step = if (n / 97) % 2 == 0 { 1 << 22 } else { -(1 << 22) };
        noise + if (n / 97) % 3 == 0 { step } else { 0 }
    }
}

/// In (one serial channel per block channel) → `block` → one output per channel.
fn native_ic(block: NativeBlock, channels: u16) -> (Ic, u32) {
    let mut ic = Ic::new();
    let inp = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: channels });
    let cell = ic.add_native(block);
    for ch in 0..channels {
        ic.connect(PinRef { cell: inp, pin: ch + 1 }, PinRef { cell, pin: ch + 1 });
    }
    for ch in 0..channels {
        let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: DIGOUTS[ch as usize] });
        ic.connect(PinRef { cell, pin: channels + ch + 1 }, PinRef { cell: o, pin: 1 });
    }
    (ic, cell)
}

fn eq_ic(e: &Equalizer) -> (Ic, u32) {
    native_ic(NativeBlock::Eq(e.clone()), e.channels)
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

/// A band of every kind, in turn, at spread frequencies (and one bypassed).
fn mixed_bands(n: usize) -> Vec<Band> {
    (0..n)
        .map(|i| {
            let kind = BandType::ALL[(i * 7 + 3) % BandType::ALL.len()];
            let f = 40.0 * 1.45f64.powi(i as i32 % 16);
            let mut b = Band::new(kind, f, [6.0, -9.0, 3.5, -2.0][i % 4]);
            b.level_db = [0.0, -1.5, 0.0, 2.0, 0.0][i % 5];
            b.bypass = i % 6 == 5;
            b
        })
        .collect()
}

/// The configurations every comparison runs over: 1, 2 and 8 channels, SP and DP, 1 / 3 / 17
/// bands (17 chains two reference cells), with and without an output gain. 8 channels × 17 DP
/// bands would not fit in the program memory, so the largest band count runs on ≤ 2 channels.
fn configs() -> Vec<Equalizer> {
    let mut v = Vec::new();
    for ch in [1u16, 2, 8] {
        for precision in [Precision::Single, Precision::Double] {
            for nb in [1usize, 3, 17] {
                if ch == 8 && nb == 17 {
                    continue;
                }
                let output_gain = nb == 3;
                v.push(Equalizer {
                    channels: ch,
                    precision,
                    bands: mixed_bands(nb),
                    output_gain,
                    output_gain_db: -4.5,
                });
            }
        }
    }
    v
}

/// A Live edit of every tunable: frequencies, boosts, widths, levels, a type change, a bypass
/// toggle, a width-unit change and the output gain.
fn retune(e: &Equalizer) -> Equalizer {
    let mut t = e.clone();
    for (i, b) in t.bands.iter_mut().enumerate() {
        b.freq_hz *= 1.3;
        b.gain_db -= 2.0;
        b.q *= 0.8;
        b.level_db += 0.5;
        if i % 2 == 0 {
            b.bypass = !b.bypass;
        }
        if i % 3 == 1 {
            b.kind = BandType::ALL[(i * 5) % BandType::ALL.len()];
        }
        if matches!(b.kind, BandType::LowShelf | BandType::HighShelf) {
            b.width = if b.width == Width::Slope { Width::Q } else { Width::Slope };
        }
    }
    t.output_gain_db = 3.0;
    t
}

/// Run both designs side by side, asserting identical output words, before and after a Live edit
/// pushed to each as a `param_diff`.
fn class_a(what: &str, ic: &Ic, ic2: &Ic, channels: usize) {
    let a = compile_ic(ic).unwrap_or_else(|e| panic!("{what}: {e}"));
    let b = compile_ic(&lowered(ic)).unwrap_or_else(|e| panic!("{what}: reference: {e}"));
    let (mut sa, mut sb) = (Sim::new(&a), Sim::new(&b));
    let mut gens: Vec<_> = (0..channels).map(|c| signal(c as u64 + 1)).collect();
    let mut feed = |k: usize| gens.iter_mut().map(|f| f(k)).collect::<Vec<i64>>();
    let mut check = |sa: &mut Sim, sb: &mut Sim, from: usize, len: usize| {
        let mut heard = vec![false; channels];
        for k in from..from + len {
            let input = feed(k);
            let (oa, ob) = (sa.run(1, |_| input.clone()), sb.run(1, |_| input.clone()));
            assert_eq!(oa, ob, "{what}: sample {k}");
            for (ch, h) in heard.iter_mut().enumerate() {
                *h |= oa[0][DIGOUTS[ch] as usize] != 0;
            }
        }
        assert!(heard.iter().all(|&h| h), "{what}: a silent channel");
    };
    check(&mut sa, &mut sb, 0, 600);
    let a2 = compile_ic(ic2).unwrap();
    let b2 = compile_ic(&lowered(ic2)).unwrap();
    assert!(a2.same_layout(&a) && b2.same_layout(&b), "{what}");
    let (da, db) = (a2.param_diff(&a), b2.param_diff(&b));
    assert!(!da.is_empty(), "{what}");
    apply_diff(&mut sa, &da);
    apply_diff(&mut sb, &db);
    check(&mut sa, &mut sb, 600, 600);
}

/// Class A: the EQ and its reference cells produce identical output words, before and after a
/// mid-run edit of every tunable.
#[test]
fn native_eq_is_bit_identical_to_its_reference() {
    for e in configs() {
        let what = e.structure_key();
        class_a(&what, &eq_ic(&e).0, &eq_ic(&retune(&e)).0, e.channels as usize);
    }
}

/// Up to 6 channels and 15 bands without an output gain, the generator emits SigmaStudio's grown
/// `EQ1940…` code: the same program and parameter RAM as the reference cell.
#[test]
fn eq_program_is_the_eq1940_cells_word_for_word() {
    for ch in 1..=6u16 {
        for precision in [Precision::Single, Precision::Double] {
            for nb in [1usize, 4, 15] {
                let e = Equalizer { channels: ch, precision, bands: mixed_bands(nb), ..Equalizer::default() };
                let ic = eq_ic(&e).0;
                let (n, r) = (compile_ic(&ic).unwrap(), compile_ic(&lowered(&ic)).unwrap());
                assert_eq!(n.program, r.program, "{}", e.structure_key());
                assert_eq!(n.params, r.params, "{}", e.structure_key());
                assert_eq!(lowered(&ic).cells.len(), ch as usize + 2, "one reference cell");
            }
        }
    }
}

/// Amplitude of a sine through a 1-channel design, measured in the simulator over whole periods.
fn measured_db(ic: &Ic, freq: f64) -> f64 {
    let p = compile_ic(ic).unwrap();
    let mut sim = Sim::new(&p);
    let amp = 0.125 * (1 << 23) as f64;
    let period = (FS_DEFAULT / freq).round() as usize;
    let settle = 9600;
    let len = period * (4800 / period).max(1);
    let w = 2.0 * std::f64::consts::PI * freq / FS_DEFAULT;
    let out = sim.run(settle + len, |n| vec![(amp * (w * n as f64).sin()).round() as i64]);
    let (mut si, mut so) = (0.0, 0.0);
    for (n, o) in out.iter().enumerate().skip(settle) {
        let x = amp * (w * n as f64).sin();
        si += x * x;
        let y = o[DIGOUTS[0] as usize] as f64;
        so += y * y;
    }
    10.0 * (so / si).log10()
}

/// Designed responses: each type's defining magnitude (bell height, shelf plateau, −3 dB corner,
/// flat all-pass, …) holds in the design, and the compiled block measured in the simulator follows
/// the design within ±0.1 dB, SP and DP.
#[test]
fn eq_responses_match_their_design() {
    let q = std::f64::consts::FRAC_1_SQRT_2;
    let with_q = |kind, f, g, w: f64| Band { q: w, width: Width::Q, ..Band::new(kind, f, g) };
    // (band, frequency, expected dB from the type's definition).
    let cases: Vec<(Band, f64, f64)> = vec![
        (with_q(BandType::Peaking, 1000.0, 6.0, 1.41), 1000.0, 6.0),
        (with_q(BandType::Peaking, 1000.0, -9.0, 2.0), 1000.0, -9.0),
        (with_q(BandType::LowShelf, 300.0, 6.0, q), 20.0, 6.0),
        (with_q(BandType::LowShelf, 300.0, 6.0, q), 10_000.0, 0.0),
        (with_q(BandType::HighShelf, 2000.0, -6.0, q), 18_000.0, -6.0),
        (with_q(BandType::HighShelf, 2000.0, -6.0, q), 40.0, 0.0),
        (with_q(BandType::LowPass, 1000.0, 0.0, q), 1000.0, -3.0103),
        (with_q(BandType::LowPass, 1000.0, 0.0, q), 50.0, 0.0),
        (with_q(BandType::HighPass, 500.0, 0.0, q), 500.0, -3.0103),
        (Band::new(BandType::ButterworthHighPass, 100.0, 0.0), 100.0, -3.0103),
        (Band::new(BandType::ButterworthLowPass, 5000.0, 0.0), 5000.0, -3.0103),
        (with_q(BandType::Bandpass, 2000.0, 0.0, 2.0), 2000.0, 0.0),
        (with_q(BandType::AllPass, 1000.0, 0.0, 1.0), 300.0, 0.0),
        (with_q(BandType::AllPass, 1000.0, 0.0, 1.0), 3000.0, 0.0),
        (with_q(BandType::Notch, 1000.0, 0.0, 4.0), 3000.0, -0.3),
        (Band::new(BandType::LowPassFirst, 1000.0, 0.0), 1000.0, -3.0103),
        (Band::new(BandType::HighPassFirst, 200.0, 0.0), 200.0, -3.0103),
        (Band::new(BandType::LowShelfFirst, 200.0, 6.0), 20.0, 6.0),
        (Band { level_db: -6.0, ..Band::new(BandType::Peaking, 1000.0, 0.0) }, 300.0, -6.0),
    ];
    for (band, f, want) in &cases {
        let design = band.biquad(FS_DEFAULT).response_db(*f, FS_DEFAULT);
        // Notch away from its centre isn't defined by a number; it is checked by the simulator only.
        if band.kind != BandType::Notch {
            assert!((design - want).abs() < 0.1, "{band:?} at {f} Hz: designed {design:.3} dB, want {want}");
        }
        for precision in [Precision::Single, Precision::Double] {
            let e = Equalizer { precision, bands: vec![band.clone()], ..Equalizer::default() };
            let got = measured_db(&eq_ic(&e).0, *f);
            assert!((got - design).abs() < 0.1, "{band:?} {precision:?} at {f} Hz: {got:.3} vs {design:.3}");
        }
    }
    // A notch nulls its centre.
    let notch = Equalizer { bands: vec![with_q(BandType::Notch, 1000.0, 0.0, 4.0)], ..Equalizer::default() };
    assert!(measured_db(&eq_ic(&notch).0, 1000.0) < -40.0);
    // Bands cascade: two bells add.
    let two = Equalizer {
        bands: vec![with_q(BandType::Peaking, 1000.0, 4.0, 1.0), with_q(BandType::Peaking, 1000.0, 2.0, 1.0)],
        ..Equalizer::default()
    };
    assert!((measured_db(&eq_ic(&two).0, 1000.0) - 6.0).abs() < 0.1);
}

/// One coefficient set whatever the channel count: 5 words per band (+1 for the output gain);
/// the reference needs one copy per SigmaStudio cell (two cells above 6 channels).
#[test]
fn channels_share_one_coefficient_set() {
    for ch in [1u16, 2, 6, 7, 8] {
        for output_gain in [false, true] {
            let e = Equalizer { channels: ch, output_gain, bands: mixed_bands(3), ..Equalizer::default() };
            let ic = eq_ic(&e).0;
            let p = compile_ic(&ic).unwrap();
            let want = 15 + output_gain as usize;
            assert_eq!(p.params.len(), want, "{ch} channels");
            let r = compile_ic(&lowered(&ic)).unwrap();
            let copies = if ch > 6 { 2 } else { 1 };
            let gains = if output_gain { ch as usize } else { 0 };
            assert_eq!(r.params.len(), 15 * copies + gains, "{ch} channels");
        }
    }
}

/// Tunables (including a band type change, a bypass toggle and a width-unit change) change only
/// this block's parameter words; structural settings change the layout. Equal keys ⇔ same layout.
#[test]
fn eq_tunables_keep_the_layout_and_structure_is_keyed() {
    let design = |e: &Equalizer| {
        let (mut ic, cell) = eq_ic(e);
        let other = ic.add_native(NativeBlock::Eq(Equalizer::tone(1)));
        ic.connect(PinRef { cell, pin: e.channels + 1 }, PinRef { cell: other, pin: 1 });
        let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 7 });
        ic.connect(PinRef { cell: other, pin: 2 }, PinRef { cell: o, pin: 1 });
        compile_ic(&ic).unwrap()
    };
    let mut variants: Vec<Equalizer> = vec![
        Equalizer::parametric(1, 3),
        Equalizer::parametric(2, 3),
        Equalizer { precision: Precision::Single, ..Equalizer::parametric(2, 3) },
        Equalizer::parametric(2, 4),
        Equalizer { output_gain: true, ..Equalizer::parametric(2, 3) },
    ];
    variants.push(Equalizer { bands: mixed_bands(3), ..variants[1].clone() });
    let progs: Vec<CompiledProgram> = variants.iter().map(design).collect();
    for (e, p) in variants.iter().zip(&progs) {
        let q = design(&retune(e));
        assert!(q.same_layout(p), "{}", e.structure_key());
        let mine: Vec<u16> = p.spi_map.iter().filter(|(n, _)| n.starts_with("EQ1_")).map(|e| e.1).collect();
        let diff = q.param_diff(p);
        assert!(!diff.is_empty());
        assert!(diff.iter().all(|(a, _)| mine.contains(a)), "{}: {diff:?}", e.structure_key());
        for (h, r) in variants.iter().zip(&progs) {
            assert_eq!(e.structure_key() == h.structure_key(), p.same_layout(r), "{e:?} vs {h:?}");
        }
    }
    // Toggling one band's bypass rewrites exactly that band's five words.
    let e = Equalizer::tone(2);
    let mut t = e.clone();
    t.bands[0].gain_db = 6.0;
    let mut u = t.clone();
    u.bands[0].bypass = true;
    let (pt, pu) = (design(&t), design(&u));
    assert!(pu.same_layout(&pt));
    let band1: Vec<u16> =
        pt.spi_map.iter().filter(|(n, _)| n.starts_with("EQ1_band1_")).map(|e| e.1).collect();
    let diff = pu.param_diff(&pt);
    assert!(!diff.is_empty() && diff.iter().all(|(a, _)| band1.contains(a)), "{diff:?}");
}

/// The `spi_map` names are an API for MCU code and `retune`: `{Block}{ord}_{coeff}`.
#[test]
fn spi_map_names_are_stable() {
    let mut ic = Ic::new();
    let inp = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
    let eq = Equalizer { channels: 2, output_gain: true, ..Equalizer::tone(2) };
    let a = ic.add_native(NativeBlock::Eq(eq));
    let f = ic.add_native(NativeBlock::FirstOrder(FirstOrder::default()));
    let d = ic.add_native(NativeBlock::FirstOrder(FirstOrder::dc_blocker(1)));
    let b = ic.add_native(NativeBlock::Eq(Equalizer::filter(1)));
    ic.connect(PinRef { cell: inp, pin: 1 }, PinRef { cell: a, pin: 1 });
    ic.connect(PinRef { cell: inp, pin: 2 }, PinRef { cell: a, pin: 2 });
    ic.connect(PinRef { cell: a, pin: 3 }, PinRef { cell: f, pin: 1 });
    ic.connect(PinRef { cell: f, pin: 2 }, PinRef { cell: d, pin: 1 });
    ic.connect(PinRef { cell: d, pin: 2 }, PinRef { cell: b, pin: 1 });
    let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
    ic.connect(PinRef { cell: b, pin: 2 }, PinRef { cell: o, pin: 1 });
    let p = compile_ic(&ic).unwrap();
    let got: Vec<&str> = p.spi_map.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        got,
        [
            "EQ1_band1_b0",
            "EQ1_band1_b1",
            "EQ1_band1_b2",
            "EQ1_band1_a1",
            "EQ1_band1_a2",
            "EQ1_band2_b0",
            "EQ1_band2_b1",
            "EQ1_band2_b2",
            "EQ1_band2_a1",
            "EQ1_band2_a2",
            "EQ1_gain",
            "FirstOrder1_b0",
            "FirstOrder1_b1",
            "FirstOrder1_a1",
            "FirstOrder2_pole",
            "EQ2_band1_b0",
            "EQ2_band1_b1",
            "EQ2_band1_b2",
            "EQ2_band1_a1",
            "EQ2_band1_a2",
        ]
    );
    let addrs: Vec<u16> = p.spi_map.iter().map(|e| e.1).collect();
    assert_eq!(addrs, (0..20).collect::<Vec<u16>>());
}

/// Settings survive JSON and MessagePack round trips; missing fields take defaults, unknown ones
/// are ignored.
#[test]
fn settings_round_trip_and_tolerate_other_versions() {
    let blocks = [
        NativeBlock::Eq(Equalizer { output_gain: true, output_gain_db: -3.0, ..configs()[4].clone() }),
        NativeBlock::FirstOrder(FirstOrder {
            channels: 3,
            kind: FirstOrderType::HighShelf,
            ..Default::default()
        }),
        NativeBlock::FirstOrder(FirstOrder::dc_blocker(2)),
    ];
    for block in blocks {
        let json = serde_json::to_string(&block).unwrap();
        assert_eq!(serde_json::from_str::<NativeBlock>(&json).unwrap(), block);
        let mp = rmp_serde::to_vec_named(&block).unwrap();
        assert_eq!(rmp_serde::from_slice::<NativeBlock>(&mp).unwrap(), block);
    }
    let (ic, cell) = eq_ic(&configs()[4]);
    let back: Ic = rmp_serde::from_slice(&rmp_serde::to_vec_named(&ic).unwrap()).unwrap();
    assert_eq!(compile_ic(&back).unwrap().program, compile_ic(&ic).unwrap().program);
    assert_eq!(back.cell(cell).unwrap().native, ic.cell(cell).unwrap().native);

    let newer: NativeBlock = serde_json::from_str(
        r#"{"EQ": {"channels": 2, "bands": [{"kind": "Notch", "freq_hz": 50.0, "dynamic": true}], "x": 1}}"#,
    )
    .unwrap();
    let mut want = Equalizer {
        channels: 2,
        bands: vec![Band { kind: BandType::Notch, freq_hz: 50.0, ..Band::default() }],
        ..Equalizer::default()
    };
    assert_eq!(newer, NativeBlock::Eq(want.clone()));
    want = Equalizer::default();
    assert_eq!(serde_json::from_str::<NativeBlock>(r#"{"EQ": {}}"#).unwrap(), NativeBlock::Eq(want));
    assert_eq!(
        serde_json::from_str::<NativeBlock>(r#"{"FirstOrder": {}}"#).unwrap(),
        NativeBlock::FirstOrder(FirstOrder::default())
    );
}

/// Compatible mode compiles exactly the hand-built SigmaStudio design: here 8 channels, 4 DP bands
/// and an output gain = `EQ1940Hexa` and `EQ1940Dual` grown to 4 sections, then one
/// `Gain1940AlgNS` per channel.
#[test]
fn compatible_mode_lowers_to_sigmastudio_cells() {
    let e = Equalizer {
        channels: 8,
        bands: mixed_bands(4),
        output_gain: true,
        output_gain_db: -2.0,
        ..Equalizer::default()
    };
    let (ic, cell) = eq_ic(&e);
    let (compat, _) = optimise::compile(&ic, CompilerMode::Compatible).unwrap();

    let words = |bands: &[Band]| bands.iter().flat_map(|b| b.words(FS_DEFAULT)).collect::<Vec<f64>>();
    let mut hand = Ic::new();
    let inp = hand.add_boundary("ICSigma100In", Boundary::In { in_channels: 8 });
    let hexa = hand.add_repeated("EQ1940Hexa", words(&e.bands), 4);
    let dual = hand.add_repeated("EQ1940Dual", words(&e.bands), 4);
    let mut g = vec![0.0];
    sigma100::params::apply("Gain1940AlgNS", &[-2.0], sigma100::params::Ctx::new(FS_DEFAULT, 1), &mut g);
    let gains: Vec<u32> = (0..8).map(|_| hand.add("Gain1940AlgNS", g.clone())).collect();
    let outs: Vec<u32> =
        (0..8).map(|ch| hand.add_boundary("ICSigma100Out", Boundary::Out { digout: DIGOUTS[ch] })).collect();
    for ch in 0..8u16 {
        let (c, k, n) = if ch < 6 { (hexa, ch, 6) } else { (dual, ch - 6, 2) };
        hand.connect(PinRef { cell: inp, pin: ch + 1 }, PinRef { cell: c, pin: k + 1 });
        hand.connect(PinRef { cell: c, pin: n + k + 1 }, PinRef { cell: gains[ch as usize], pin: 1 });
        hand.connect(PinRef { cell: gains[ch as usize], pin: 2 }, PinRef { cell: outs[ch as usize], pin: 1 });
    }
    let hand = compile_ic(&hand).unwrap();
    assert_eq!(compat.program, hand.program);
    assert_eq!(compat.params, hand.params);
    assert_eq!(compat.spi_map, hand.spi_map);

    let (opt, _) = optimise::compile(&ic, CompilerMode::Optimised).unwrap();
    assert_eq!(opt.program, compile_ic(&ic).unwrap().program);
    let low = lowered(&ic);
    assert_eq!(low.cell(cell).unwrap().cell_type, "EQ1940Hexa");

    // More than 15 bands chain reference cells; the chain is the same cascade (class A above).
    let long = Equalizer { bands: mixed_bands(17), ..Equalizer::default() };
    let classes: Vec<(String, u16)> = lowered(&eq_ic(&long).0)
        .cells
        .iter()
        .filter(|c| c.boundary.is_none())
        .map(|c| (c.cell_type.clone(), c.repeat))
        .collect();
    assert_eq!(classes, [("EQ1940Single".to_string(), 15), ("EQ1940Single".to_string(), 2)]);
}

/// Instructions, data and parameter words of the native cell vs the reference cells it replaces.
fn costs(ic: &Ic, cell: u32) -> ((u16, u16, u16), (u16, u16, u16)) {
    let p = compile_ic(ic).unwrap();
    let c = p.cell_cost.iter().find(|c| c.cell == cell).unwrap();
    let low = lowered(ic);
    let r = compile_ic(&low).unwrap();
    let refs: Vec<u32> = low.cells.iter().filter(|c| c.boundary.is_none()).map(|c| c.id).collect();
    let (mut i, mut d, mut k) = (0, 0, 0);
    for rc in r.cell_cost.iter().filter(|c| refs.contains(&c.cell)) {
        i += rc.instructions;
        d += rc.data;
        k += rc.coeffs;
    }
    ((c.instructions, c.data, c.coeffs), (i, d, k))
}

/// Cost ratchet: never more instructions, data or parameter words than the SigmaStudio cells.
#[test]
fn native_eq_costs_no_more_than_its_reference() {
    for e in configs() {
        let (ic, cell) = eq_ic(&e);
        let (n, r) = costs(&ic, cell);
        assert!(n.0 <= r.0 && n.1 <= r.1 && n.2 <= r.2, "{}: {n:?} > {r:?}", e.structure_key());
        if e.channels > 6 {
            assert!(n.2 < r.2, "{}: shared coefficients", e.structure_key());
        }
    }
    for f in first_order_configs() {
        let (ic, cell) = native_ic(NativeBlock::FirstOrder(f.clone()), f.channels);
        let (n, r) = costs(&ic, cell);
        assert!(n.0 <= r.0 && n.1 <= r.1 && n.2 <= r.2, "{}: {n:?} > {r:?}", f.structure_key());
        if f.channels > 1 {
            assert!(n.2 < r.2, "{}", f.structure_key());
        }
        if f.kind == FirstOrderType::DcBlock {
            // DCBlockAlgDoublePrec's unused `temp` word is gone.
            assert_eq!(n.1 + f.channels, r.1, "{}", f.structure_key());
        }
    }
}

fn first_order_configs() -> Vec<FirstOrder> {
    let mut v = Vec::new();
    for ch in [1u16, 2, 8] {
        v.push(FirstOrder { channels: ch, kind: FirstOrderType::LowShelf, freq_hz: 300.0, gain_db: 6.0 });
        v.push(FirstOrder { channels: ch, kind: FirstOrderType::AllPass, freq_hz: 2000.0, gain_db: 0.0 });
        v.push(FirstOrder { channels: ch, freq_hz: 5.0, ..FirstOrder::dc_blocker(ch) });
    }
    v
}

/// Class A for the first-order block: filters against `FistOrderSingle`, the DC blocker against
/// `DCBlockAlgDoublePrec`, with a Live change (a filter type change is tunable).
#[test]
fn native_first_order_is_bit_identical_to_its_reference() {
    for f in first_order_configs() {
        let mut t = f.clone();
        t.freq_hz *= 1.7;
        t.gain_db = -3.0;
        if t.kind != FirstOrderType::DcBlock {
            t.kind = FirstOrderType::HighPass;
        }
        let ch = f.channels;
        let (ic, _) = native_ic(NativeBlock::FirstOrder(f.clone()), ch);
        let (ic2, _) = native_ic(NativeBlock::FirstOrder(t), ch);
        class_a(&f.structure_key(), &ic, &ic2, ch as usize);
        if f.kind != FirstOrderType::DcBlock && ch == 1 {
            // The filter body is FistOrderSingle's: the same program (more channels share the
            // coefficients, so their operands differ).
            let (n, r) = (compile_ic(&ic).unwrap(), compile_ic(&lowered(&ic)).unwrap());
            assert_eq!(n.program, r.program, "{}", f.structure_key());
        }
    }
    // Filter type ⇄ DC blocker is structural.
    let a = FirstOrder::default();
    let b = FirstOrder::dc_blocker(1);
    assert_ne!(a.structure_key(), b.structure_key());
    let (pa, pb) = (
        compile_ic(&native_ic(NativeBlock::FirstOrder(a), 1).0).unwrap(),
        compile_ic(&native_ic(NativeBlock::FirstOrder(b), 1).0).unwrap(),
    );
    assert!(!pa.same_layout(&pb));
}

/// First-order responses measured in the simulator follow the bilinear designs (−3 dB corners,
/// shelf plateaus) and the DC blocker removes DC.
#[test]
fn first_order_responses_match_their_design() {
    let cases = [
        (FirstOrderType::LowPass, 1000.0, 0.0, 1000.0, -3.0103),
        (FirstOrderType::HighPass, 300.0, 0.0, 300.0, -3.0103),
        (FirstOrderType::LowShelf, 200.0, 6.0, 20.0, 6.0),
        (FirstOrderType::HighShelf, 2000.0, -6.0, 20_000.0, -6.0),
        (FirstOrderType::AllPass, 1000.0, 0.0, 3000.0, 0.0),
        (FirstOrderType::DcBlock, 5.0, 0.0, 1000.0, 0.0),
    ];
    for (kind, freq_hz, gain_db, f, want) in cases {
        let fo = FirstOrder { channels: 1, kind, freq_hz, gain_db };
        let design = fo.biquad(FS_DEFAULT).response_db(f, FS_DEFAULT);
        assert!((design - want).abs() < 0.1, "{kind:?}: designed {design:.3}, want {want}");
        let got = measured_db(&native_ic(NativeBlock::FirstOrder(fo), 1).0, f);
        assert!((got - design).abs() < 0.1, "{kind:?} at {f} Hz: {got:.3} vs {design:.3}");
    }
    // DC in, (almost) nothing out after the blocker settles.
    let p = compile_ic(
        &native_ic(NativeBlock::FirstOrder(FirstOrder { freq_hz: 20.0, ..FirstOrder::dc_blocker(1) }), 1).0,
    )
    .unwrap();
    let out = Sim::new(&p).run(48_000, |_| vec![1 << 22]);
    assert!(out.last().unwrap()[DIGOUTS[0] as usize].abs() < 64, "{:?}", out.last());
}

/// Complex gain of a sine at `freq` through a 1-channel design, measured in the simulator by a
/// least-squares sine / cosine fit after settling.
fn measured_complex(ic: &Ic, freq: f64) -> Complex {
    let p = compile_ic(ic).unwrap();
    let mut sim = Sim::new(&p);
    let amp = 0.125 * (1 << 23) as f64;
    let w = 2.0 * std::f64::consts::PI * freq / FS_DEFAULT;
    let (settle, len) = (24_000, 9_600);
    let out = sim.run(settle + len, |n| vec![(amp * (w * n as f64).sin()).round() as i64]);
    let (mut ss, mut cc, mut sc, mut ps, mut pc) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (n, o) in out.iter().enumerate().skip(settle) {
        let (s, c) = ((w * n as f64).sin(), (w * n as f64).cos());
        let y = o[DIGOUTS[0] as usize] as f64;
        (ss, cc, sc, ps, pc) = (ss + s * s, cc + c * c, sc + s * c, ps + y * s, pc + y * c);
    }
    // y ≈ a·sin + b·cos = |H|·A·sin(wn + φ): H = (a + jb) / A.
    let det = ss * cc - sc * sc;
    Complex { re: (ps * cc - pc * sc) / det / amp, im: (pc * ss - ps * sc) / det / amp }
}

/// Phase difference `a − b` wrapped to ±180°.
fn phase_diff(a: Complex, b: Complex) -> f64 {
    (a.phase_deg() - b.phase_deg() + 540.0).rem_euclid(360.0) - 180.0
}

/// The plotted response (`Equalizer::response`, `FirstOrder::response`) is what runs: a sine
/// through the compiled block in the simulator has the helper's magnitude (±0.05 dB) and phase
/// (±0.5°) at frequencies across the band, for a mixed cascade with a bypassed band and an output
/// gain (single and double precision) and for each first-order type.
#[test]
fn plotted_complex_response_matches_the_simulator() {
    let q = |kind, f, g, w: f64| Band { q: w, width: Width::Q, ..Band::new(kind, f, g) };
    let bands = vec![
        q(BandType::HighPass, 60.0, 0.0, 0.707),
        q(BandType::Peaking, 400.0, -5.0, 2.0),
        Band { bypass: true, ..q(BandType::Peaking, 800.0, 12.0, 4.0) },
        q(BandType::AllPass, 1500.0, 0.0, 1.0),
        q(BandType::HighShelf, 6000.0, 4.0, 0.707),
    ];
    let freqs = [50.0, 200.0, 400.0, 1500.0, 4000.0, 12_000.0];
    let check = |what: &str, ic: &Ic, plotted: &dyn Fn(f64) -> Complex| {
        for f in freqs {
            let (got, want) = (measured_complex(ic, f), plotted(f));
            assert!(
                (got.db() - want.db()).abs() < 0.05,
                "{what} at {f} Hz: {:.3} vs {:.3} dB",
                got.db(),
                want.db()
            );
            let d = phase_diff(got, want);
            assert!(
                d.abs() < 0.5,
                "{what} at {f} Hz: phase {:.2}° vs {:.2}°",
                got.phase_deg(),
                want.phase_deg()
            );
        }
    };
    for precision in [Precision::Single, Precision::Double] {
        let e = Equalizer {
            precision,
            bands: bands.clone(),
            output_gain: true,
            output_gain_db: -3.0,
            ..Equalizer::default()
        };
        check(&e.structure_key(), &eq_ic(&e).0, &|f| e.response(f, FS_DEFAULT));
    }
    for kind in [
        FirstOrderType::LowPass,
        FirstOrderType::HighPass,
        FirstOrderType::LowShelf,
        FirstOrderType::HighShelf,
        FirstOrderType::AllPass,
    ] {
        let fo = FirstOrder { channels: 1, kind, freq_hz: 700.0, gain_db: 6.0 };
        let ic = native_ic(NativeBlock::FirstOrder(fo.clone()), 1).0;
        check(&format!("{kind:?}"), &ic, &|f| fo.response(f, FS_DEFAULT));
    }
}

/// Known cases of the complex response: a second-order all-pass band is flat with −180° at its
/// frequency (and 0° far below it), a first-order all-pass −90° at its corner, an output gain only
/// scales, and bypassed bands are 1.
#[test]
fn complex_response_of_known_filters() {
    let ap = Band { q: 0.707, width: Width::Q, ..Band::new(BandType::AllPass, 1000.0, 0.0) };
    let e = Equalizer { bands: vec![ap.clone()], ..Equalizer::default() };
    for f in [20.0, 300.0, 1000.0, 5000.0, 20_000.0] {
        assert!(e.response(f, FS_DEFAULT).db().abs() < 1e-3, "all-pass at {f} Hz");
    }
    let at = e.response(1000.0, FS_DEFAULT);
    assert!(180.0 - at.phase_deg().abs() < 0.05, "all-pass at its frequency: {:.3}°", at.phase_deg());
    assert!(e.response(10.0, FS_DEFAULT).phase_deg().abs() < 2.0);
    let fo = FirstOrder { channels: 1, kind: FirstOrderType::AllPass, freq_hz: 1000.0, gain_db: 0.0 };
    let h = fo.response(1000.0, FS_DEFAULT);
    assert!((h.phase_deg() + 90.0).abs() < 0.05 && h.db().abs() < 1e-3, "{h:?}");
    // The output gain scales without turning; bypassed bands drop out.
    let g = Equalizer { output_gain: true, output_gain_db: -6.0, ..e.clone() };
    let (a, b) = (g.response(700.0, FS_DEFAULT), e.response(700.0, FS_DEFAULT));
    assert!((a.db() - b.db() + 6.0).abs() < 1e-3 && phase_diff(a, b).abs() < 1e-9);
    let off = Equalizer { bands: vec![Band { bypass: true, ..ap }, Band::default()], ..Equalizer::default() };
    assert_eq!(off.response(1234.0, FS_DEFAULT), Complex::ONE);
    assert_eq!(off.band_responses(1234.0, FS_DEFAULT), vec![Complex::ONE; 2]);
}

/// The generators' controls address their coefficients in declaration order.
#[test]
fn controls_address_declared_coefficients() {
    let blocks: Vec<NativeBlock> = configs()
        .into_iter()
        .map(NativeBlock::Eq)
        .chain(first_order_configs().into_iter().map(NativeBlock::FirstOrder))
        .collect();
    for b in blocks {
        let g = b.generator();
        let mut ic = Ic::new();
        let id = ic.add_native(b.clone());
        let names = sigma100::compile::coeff_names(ic.cell(id).unwrap()).unwrap();
        assert_eq!(g.coeff_values().len(), names.len(), "{}", g.structure_key());
        for (k, c) in g.controls().iter().enumerate() {
            assert!(!c.coeffs.is_empty() && c.coeffs.iter().all(|&i| i < names.len()));
            assert!(c.hard_min <= c.min && c.max <= c.hard_max, "{}", c.label);
            assert!(g.control_value(k).is_some());
        }
        assert!(g.control_value(g.controls().len()).is_none());
    }
}

/// The editor-facing lookups and the presets.
#[test]
fn support_lookups_and_presets() {
    for class in ["Native.EQ", "Native.FirstOrder"] {
        assert!(sigma100::support::cell_status(class).is_ok());
        for n in [1u16, 2, 8] {
            assert_eq!(sigma100::support::pin_counts(class, n), (n as usize, n as usize));
        }
    }
    assert_eq!(sigma100::support::coeff_names("Native.FirstOrder", 2), ["b0", "b1", "a1"]);
    let labels: Vec<&str> = native::PRESETS.iter().map(|p| p.label).collect();
    for l in ["Parametric EQ", "Filter", "Tone", "First-order filter", "DC blocker"] {
        assert!(labels.contains(&l), "{l}");
    }
    let tone = native::PRESETS.iter().find(|p| p.label == "Tone").map(|p| (p.build)(2)).unwrap();
    let NativeBlock::Eq(t) = &tone else { panic!() };
    assert_eq!((t.channels, t.bands.len()), (2, 2));
    assert_eq!((t.bands[0].kind, t.bands[1].kind), (BandType::LowShelf, BandType::HighShelf));
}
