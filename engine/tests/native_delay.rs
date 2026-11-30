//! `Native.Delay` against its SigmaStudio reference (`MultCtrlDelGrowAlg`, grown when linked, one
//! single-channel cell per channel when not). Class A (docs/internals/NATIVE.md) at every fixed
//! delay: identical output words to the reference's Optimised (write-first, `OptDelay`) program at
//! any delay including 0, and to its Compatible (SigmaStudio, read-first) program at delays ≥ 1,
//! where SigmaStudio's own code reads a stale word at 0. Every output is also checked against the
//! input shifted by exactly the delay.
//!
//! Across a Live delay change (a `param_diff`) the native block switches at once (its whole line
//! always holds the last `max + 1` inputs), while SigmaStudio's cell plays out what it had queued
//! (shorter delay) or stale words (longer delay) for up to the new delay; the two are compared
//! again, bit for bit, once that transition is over. Also: hazard-clean with SigmaStudio's `xreg`
//! spacing, tunables never change the layout, data RAM = the reference's, the `spi_map` naming
//! scheme, serde compatibility, Compatible-mode lowering and a cost ratchet.

use sigma100::compile::{compile_ic, CompiledProgram};
use sigma100::native::delay::XREG_GAP;
use sigma100::native::{self, Delay, NativeBlock, NativeGen};
use sigma100::optimise::{self, CompilerMode};
use sigma100::schematic::{Boundary, Ic, PinRef};
use sigma100::sim::Sim;
use sigma100::support;
use sigma100::Q5_23;

/// `digout` channels in SigmaStudio's listing order (DAC0..3, then DIG0..7).
const DIGOUTS: [u16; 12] = [8, 9, 10, 11, 0, 1, 2, 3, 4, 5, 6, 7];

/// Pseudo-random 5.23 words in ±0.25, a different stream per channel, never 0 (so a delayed
/// sample can't be mistaken for silence).
fn input(n: usize, ch: usize) -> i64 {
    let mut x = (n as u64 * 31 + ch as u64 + 1).wrapping_mul(6364136223846793005);
    x ^= x >> 29;
    x = x.wrapping_mul(0xBF58476D1CE4E5B9);
    x ^= x >> 32;
    ((x % (1 << 21)) as i64 - (1 << 20)) | 1
}

fn delay(channels: u16, max_delay: u32, linked: bool, delay: u32, per: &[u32]) -> Delay {
    Delay { channels, max_delay, linked, delay, channel_delays: per[..channels as usize].to_vec() }
}

/// The configurations every test runs: 1, 2 and 8 channels, linked and per channel, short and long
/// lines, delays of 0, 1, in between and the line's length.
fn configs() -> Vec<Delay> {
    let mut v = Vec::new();
    for (n, max) in [(1u16, 1u32), (1, 300), (2, 1), (2, 64), (8, 200)] {
        for d in [0, 1, max / 2, max] {
            v.push(delay(n, max, true, d, &[0; 8]));
        }
        let per = [0, max, 1, max / 2, max.saturating_sub(1), 2, 3, max / 3];
        v.push(delay(n, max, false, 1, &per));
        v.push(delay(n, max, false, 0, &[max, 0, max, 0, 1, 1, 0, 0]));
    }
    v
}

/// In (one serial channel per delay channel) → `Native.Delay` → one output per channel.
fn native_ic(d: &Delay) -> (Ic, u32) {
    let n = d.channels;
    let mut ic = Ic::new();
    let inp = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: n });
    let cell = ic.add_native(NativeBlock::Delay(d.clone()));
    for ch in 0..n {
        ic.connect(PinRef { cell: inp, pin: ch + 1 }, PinRef { cell, pin: ch + 1 });
    }
    for ch in 0..n {
        let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: DIGOUTS[ch as usize] });
        ic.connect(PinRef { cell, pin: n + ch + 1 }, PinRef { cell: o, pin: 1 });
    }
    (ic, cell)
}

/// The same design built by hand from SigmaStudio cells, each delay word set by SigmaStudio's own
/// control formula (`delay_samples`).
fn hand_reference(d: &Delay) -> Ic {
    let n = d.channels;
    let mut ic = Ic::new();
    let inp = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: n });
    let word = |ch: usize| {
        let mut p = vec![0.0];
        let ctx = sigma100::params::Ctx::new(48_000.0, 1).with_max_delay(Some(d.max_delay));
        sigma100::params::apply("MultCtrlDelGrowAlg", &[d.effective_delay(ch) as f64], ctx, &mut p);
        p
    };
    // (cell, channel within it) per delay channel.
    let pins: Vec<(u32, u16)> = if d.linked {
        let id = ic.add_repeated("MultCtrlDelGrowAlg", word(0), n);
        (0..n).map(|k| (id, k)).collect()
    } else {
        (0..n as usize).map(|ch| (ic.add("MultCtrlDelGrowAlg", word(ch)), 0)).collect()
    };
    for c in ic.cells.iter_mut().filter(|c| c.cell_type == "MultCtrlDelGrowAlg") {
        c.max_delay = Some(d.max_delay);
    }
    for (ch, &(id, k)) in pins.iter().enumerate() {
        ic.connect(PinRef { cell: inp, pin: ch as u16 + 1 }, PinRef { cell: id, pin: 2 * k + 1 });
        let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: DIGOUTS[ch] });
        ic.connect(PinRef { cell: id, pin: 2 * k + 2 }, PinRef { cell: o, pin: 1 });
    }
    ic
}

fn lowered(ic: &Ic) -> Ic {
    native::lower(ic).unwrap().into_owned()
}

fn compile(ic: &Ic, mode: CompilerMode) -> CompiledProgram {
    optimise::compile(ic, mode).unwrap_or_else(|e| panic!("{mode:?}: {e}")).0
}

/// Write a `param_diff` into a running core, as Live tuning does through safeload.
fn apply_diff(sim: &mut Sim, diff: &[(u16, [u8; 4])]) {
    for &(a, w) in diff {
        sim.params[a as usize] = Q5_23::from_be_bytes(w).0 as i64;
    }
}

/// One sample on every core; returns each core's outputs for the block's channels.
fn step(sims: &mut [&mut Sim], n: usize, k: usize) -> Vec<Vec<i64>> {
    let x: Vec<i64> = (0..n).map(|ch| input(k, ch)).collect();
    sims.iter_mut()
        .map(|s| {
            let o = s.run(1, |_| x.clone());
            (0..n).map(|ch| o[0][DIGOUTS[ch] as usize]).collect()
        })
        .collect()
}

/// What a write-first delay of `d` plays at sample `k` (silence before the line fills).
fn shifted(k: usize, d: u32, ch: usize) -> i64 {
    if k >= d as usize {
        input(k - d as usize, ch)
    } else {
        0
    }
}

/// The delays after a Live edit: every channel moves (longer and shorter), within the line.
fn edited(d: &Delay) -> Delay {
    let mut e = d.clone();
    let max = d.max_delay;
    e.delay = if d.delay == 0 { max } else { d.delay / 2 };
    e.channel_delays.iter_mut().enumerate().for_each(|(ch, x)| *x = (*x + 1 + ch as u32 * 7) % (max + 1));
    e
}

/// Class A: native = the reference's Optimised program at every delay, = its Compatible program
/// at delays ≥ 1, = the input shifted by exactly the delay; and the same after a mid-run delay
/// change once the reference's transition is over (the native block has none).
#[test]
fn native_delay_is_bit_identical_to_its_reference() {
    for d in configs() {
        let what = format!(
            "{} delays {:?}",
            d.structure_key(),
            (0..d.channels as usize).map(|c| d.effective_delay(c)).collect::<Vec<_>>()
        );
        let n = d.channels as usize;
        let (ic, _) = native_ic(&d);
        let a = compile_ic(&ic).unwrap_or_else(|e| panic!("{what}: {e}"));
        let low = lowered(&ic);
        let opt = compile(&low, CompilerMode::Optimised);
        let comp = compile(&low, CompilerMode::Compatible);
        assert_ne!(opt.program, comp.program, "{what}: the reference runs write-first in Optimised");
        let (mut sa, mut so, mut sc) = (Sim::new(&a), Sim::new(&opt), Sim::new(&comp));
        let len = d.max_delay as usize + 400;
        for k in 0..len {
            let out = step(&mut [&mut sa, &mut so, &mut sc], n, k);
            for (ch, (&y, &c)) in out[0].iter().zip(&out[2]).enumerate() {
                assert_eq!(y, shifted(k, d.effective_delay(ch), ch), "{what}: ch {ch}, sample {k}");
                if d.effective_delay(ch) > 0 {
                    assert_eq!(y, c, "{what}: Compatible ch {ch}, sample {k}");
                }
            }
            assert_eq!(out[0], out[1], "{what}: Optimised reference, sample {k}");
        }

        // Live change: new delays, same program; push only the changed words to each core.
        let e = edited(&d);
        let (ic2, _) = native_ic(&e);
        let a2 = compile_ic(&ic2).unwrap();
        let low2 = lowered(&ic2);
        let opt2 = compile(&low2, CompilerMode::Optimised);
        assert!(a2.same_layout(&a) && opt2.same_layout(&opt), "{what}");
        let da = a2.param_diff(&a);
        assert!(!da.is_empty(), "{what}");
        apply_diff(&mut sa, &da);
        apply_diff(&mut so, &opt2.param_diff(&opt));
        let settle = len + e.max_delay as usize;
        for k in len..settle + 300 {
            let out = step(&mut [&mut sa, &mut so], n, k);
            // The native line always holds the last max + 1 inputs: the new delay plays at once.
            for (ch, &y) in out[0].iter().enumerate() {
                assert_eq!(y, shifted(k, e.effective_delay(ch), ch), "{what}: edited ch {ch}, {k}");
            }
            if k >= settle {
                assert_eq!(out[0], out[1], "{what}: edited, sample {k}");
            }
        }
    }
}

/// Hazard-clean (the compiler refuses violations; checked again here) and SigmaStudio's spacing
/// between every `xreg` load and its first indexed access.
#[test]
fn delay_keeps_sigmastudio_xreg_spacing() {
    for d in configs() {
        let p = compile_ic(&native_ic(&d).0).unwrap();
        assert!(sigma100::hazard::check(&p.program).is_empty(), "{}", d.structure_key());
        let code: Vec<String> = d.body().unwrap().lines.into_iter().filter(|l| !l.starts_with('#')).collect();
        // (last load, whether an indexed access has followed it)
        let mut load: Option<(usize, bool)> = None;
        for (i, l) in code.iter().enumerate() {
            if l.starts_with("xreg =") {
                load = Some((i, false));
            } else if l.contains("+ xreg]") {
                let (at, used) = load.expect("a load before every indexed access");
                if !used {
                    let gap = i - at - 1;
                    assert!(gap >= XREG_GAP, "{}: {gap} words after the load: {code:#?}", d.structure_key());
                }
                load = Some((at, true));
            }
        }
    }
}

/// Tunables change only parameter words, and only this block's; structural settings change the
/// layout. Equal structure keys ⇔ same layout.
#[test]
fn delay_is_tunable_and_structure_is_keyed() {
    let design = |d: &Delay| {
        let (mut ic, cell) = native_ic(d);
        // A second block whose words must stay untouched.
        let other = ic.add_native(NativeBlock::Delay(Delay { delay: 3, max_delay: 8, ..Delay::default() }));
        ic.connect(PinRef { cell, pin: d.channels + 1 }, PinRef { cell: other, pin: 1 });
        let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 7 });
        ic.connect(PinRef { cell: other, pin: 2 }, PinRef { cell: o, pin: 1 });
        compile_ic(&ic).unwrap()
    };
    let variants: Vec<Delay> = configs().into_iter().filter(|d| d.delay == 0 || !d.linked).collect();
    let progs: Vec<CompiledProgram> = variants.iter().map(design).collect();
    for (d, p) in variants.iter().zip(&progs) {
        // 0 → max and back: any delay is a parameter write at any line length.
        for e in [edited(d), Delay { delay: d.max_delay, ..edited(d) }] {
            let q = design(&e);
            assert!(q.same_layout(p), "{}", d.structure_key());
            let mine: Vec<u16> =
                p.spi_map.iter().filter(|(n, _)| n.starts_with("Delay1_")).map(|e| e.1).collect();
            let diff = q.param_diff(p);
            assert!(diff.iter().all(|(a, _)| mine.contains(a)), "{}: {diff:?}", d.structure_key());
        }
        for (h, r) in variants.iter().zip(&progs) {
            assert_eq!(d.structure_key() == h.structure_key(), p.same_layout(r), "{d:?} vs {h:?}");
        }
    }
}

/// Data RAM: the line is `max + 1` words per channel, exactly as SigmaStudio's cells reserve
/// (no more), plus the same pin words.
#[test]
fn delay_uses_the_references_data_ram() {
    for d in configs() {
        let (ic, cell) = native_ic(&d);
        let p = compile_ic(&ic).unwrap();
        let c = p.cell_cost.iter().find(|c| c.cell == cell).unwrap();
        let r = compile_ic(&hand_reference(&d)).unwrap();
        let rdata: u16 =
            r.cell_cost.iter().filter(|c| (1..=d.channels as u32).contains(&c.cell)).map(|c| c.data).sum();
        assert_eq!(c.data, rdata, "{}", d.structure_key());
        assert_eq!(p.data_used, r.data_used, "{}", d.structure_key());
        // Owned pin words: the input boundary owns the inputs; the outputs are the block's.
        let line = d.channels * (d.max_delay as u16 + 1);
        assert_eq!(c.data, line + d.channels, "{}", d.structure_key());
    }
}

/// The `spi_map` names are an API for MCU code and `retune`: `{Block}{ord}_{coeff}`. The word is
/// the read offset `max_delay − delay` (28.0).
#[test]
fn spi_map_names_are_stable() {
    let mut ic = Ic::new();
    let inp = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
    let a =
        ic.add_native(NativeBlock::Delay(Delay { channels: 2, max_delay: 10, delay: 4, ..Delay::default() }));
    let b = ic.add_native(NativeBlock::Delay(Delay {
        channels: 3,
        max_delay: 5,
        linked: false,
        channel_delays: vec![0, 5, 2],
        ..Delay::default()
    }));
    ic.connect(PinRef { cell: inp, pin: 1 }, PinRef { cell: a, pin: 1 });
    ic.connect(PinRef { cell: inp, pin: 2 }, PinRef { cell: a, pin: 2 });
    ic.connect(PinRef { cell: a, pin: 3 }, PinRef { cell: b, pin: 1 });
    let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
    ic.connect(PinRef { cell: b, pin: 4 }, PinRef { cell: o, pin: 1 });
    let p = compile_ic(&ic).unwrap();
    let got: Vec<(&str, u16)> = p.spi_map.iter().map(|(n, a)| (n.as_str(), *a)).collect();
    assert_eq!(
        got,
        [("Delay1_offset", 0), ("Delay2_offset_ch1", 1), ("Delay2_offset_ch2", 2), ("Delay2_offset_ch3", 3)]
    );
    let words: Vec<i32> = p.params.iter().map(|(_, w)| w.0).collect();
    assert_eq!(words, [6, 5, 0, 3]);
    assert_eq!(support::coeff_names("Native.Delay", 3), ["offset"]);
    assert_eq!(
        sigma100::compile::coeff_names(ic.cell(b).unwrap()).unwrap(),
        ["offset_ch1", "offset_ch2", "offset_ch3"]
    );
}

/// Settings survive JSON and MessagePack round trips; missing fields take defaults, unknown ones
/// are ignored.
#[test]
fn settings_round_trip_and_tolerate_other_versions() {
    let block = NativeBlock::Delay(delay(3, 77, false, 4, &[1, 2, 3, 0, 0, 0, 0, 0]));
    let json = serde_json::to_string(&block).unwrap();
    assert_eq!(serde_json::from_str::<NativeBlock>(&json).unwrap(), block);
    let mp = rmp_serde::to_vec_named(&block).unwrap();
    assert_eq!(rmp_serde::from_slice::<NativeBlock>(&mp).unwrap(), block);

    let (ic, cell) = native_ic(&delay(2, 9, true, 3, &[0; 8]));
    let back: Ic = rmp_serde::from_slice(&rmp_serde::to_vec_named(&ic).unwrap()).unwrap();
    assert_eq!(compile_ic(&back).unwrap().program, compile_ic(&ic).unwrap().program);
    assert_eq!(back.cell(cell).unwrap().native, ic.cell(cell).unwrap().native);

    let newer: NativeBlock =
        serde_json::from_str(r#"{"Delay": {"channels": 2, "delay": 6, "units": "ms"}}"#).unwrap();
    assert_eq!(newer, NativeBlock::Delay(Delay { channels: 2, delay: 6, ..Delay::default() }));
    let older: NativeBlock = serde_json::from_str(r#"{"Delay": {}}"#).unwrap();
    assert_eq!(older, NativeBlock::Delay(Delay::default()));
}

/// Compatible mode compiles the reference cells: exactly the program, parameter RAM and `spi_map`
/// of the hand-built SigmaStudio design (read-first, so a delay of 0 is SigmaStudio's stale word
/// there). Optimised compiles the generator.
#[test]
fn compatible_mode_lowers_to_sigmastudio_cells() {
    for d in configs() {
        let what = d.structure_key();
        let (ic, cell) = native_ic(&d);
        let compat = compile(&ic, CompilerMode::Compatible);
        let hand = compile_ic(&hand_reference(&d)).unwrap();
        assert_eq!(compat.program, hand.program, "{what}");
        assert_eq!(compat.params, hand.params, "{what}");
        assert_eq!(compat.spi_map, hand.spi_map, "{what}");
        assert_eq!(compile(&ic, CompilerMode::Optimised).program, compile_ic(&ic).unwrap().program, "{what}");
        let low = lowered(&ic);
        assert_eq!(low.cell(cell).unwrap().cell_type, "MultCtrlDelGrowAlg");
        assert!(low
            .cells
            .iter()
            .filter(|c| c.cell_type == "MultCtrlDelGrowAlg")
            .all(|c| c.max_delay == Some(d.max_delay)));
    }
}

/// Cost ratchet. Against the reference's Optimised (write-first) program, the only one that also
/// plays a delay of 0: never more instructions. Against SigmaStudio's read-first cells: the same
/// when linked with ≥ 2 channels, one NOP more otherwise (the `xreg` spacing of [`XREG_GAP`] the
/// first channel can't fill). Data RAM the same, parameter words 1 (linked) or N.
#[test]
fn delay_costs_no_more_than_its_reference() {
    for d in configs() {
        let what = d.structure_key();
        let (ic, cell) = native_ic(&d);
        let p = compile_ic(&ic).unwrap();
        let c = p.cell_cost.iter().find(|c| c.cell == cell).unwrap();
        let low = lowered(&ic);
        // The reference cells' ids (the Optimised rewrite renames the class, the ids survive).
        let ids: Vec<u32> =
            low.cells.iter().filter(|c| c.cell_type == "MultCtrlDelGrowAlg").map(|c| c.id).collect();
        let sum = |p: &CompiledProgram| {
            p.cell_cost
                .iter()
                .filter(|c| ids.contains(&c.cell))
                .fold((0, 0, 0), |(i, dd, k), c| (i + c.instructions, dd + c.data, k + c.coeffs))
        };
        let (oi, od, ok) = sum(&compile(&low, CompilerMode::Optimised));
        let (ci, cd, ck) = sum(&compile_ic(&low).unwrap());
        assert!(c.instructions <= oi, "{what}: {} > Optimised reference {oi}", c.instructions);
        let extra = u16::from(!d.linked || d.channels == 1);
        assert_eq!(c.instructions, ci + extra, "{what}: vs SigmaStudio {ci}");
        assert_eq!((c.data, od), (cd, cd), "{what}");
        assert!(c.coeffs <= ok && c.coeffs <= ck, "{what}");
        assert_eq!(c.coeffs, if d.linked { 1 } else { d.channels }, "{what}");
    }
}

/// The editor-facing lookups and the registry know the class.
#[test]
fn support_lookups_and_presets() {
    assert!(support::cell_status("Native.Delay").is_ok());
    for n in [1u16, 2, 8] {
        assert_eq!(support::pin_counts("Native.Delay", n), (n as usize, n as usize));
        assert_eq!(support::schematic_pin("Native.Delay", n, false, 0), n + 1);
    }
    assert!(native::PRESETS.iter().any(|p| p.label == "Delay" && p.class == "Native.Delay"));
    let NativeBlock::Delay(d) = NativeBlock::default_for("Native.Delay", 8).unwrap() else { panic!() };
    assert_eq!((d.channels, d.delay, d.linked), (8, 0, true));
    compile_ic(&native_ic(&d).0).unwrap();
    // A line too long for data RAM is a compile error, in both modes.
    let big = Delay { channels: 2, max_delay: 1500, ..Delay::default() };
    assert!(compile_ic(&native_ic(&big).0).is_err());
    assert!(optimise::compile(&native_ic(&big).0, CompilerMode::Compatible).is_err());
}

/// The generator's controls address its coefficients in declaration order, in samples, 0..max.
#[test]
fn controls_address_declared_coefficients() {
    for d in configs() {
        let (ic, cell) = native_ic(&d);
        let names = sigma100::compile::coeff_names(ic.cell(cell).unwrap()).unwrap();
        let ctrls = d.controls();
        assert_eq!(ctrls.len(), names.len());
        for (k, c) in ctrls.iter().enumerate() {
            assert_eq!(c.coeffs, [k]);
            assert_eq!((c.min, c.max, c.default, c.unit), (0.0, d.max_delay as f64, 0.0, Some("samples")));
        }
        assert_eq!(d.coeff_values().len(), names.len());
    }
}
