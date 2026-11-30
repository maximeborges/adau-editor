//! `Native.Gain` (gain, clickless volume, mute and polarity in one block) against SigmaStudio's
//! cells. See docs/internals/NATIVE.md.
//!
//! - Class A: every option (linked × clickless) at 1, 2 and 8 channels produces the same output
//!   words as its reference (`Gain1940AlgNS` / `SWGain1940DBAlg` cells with the folded words),
//!   sample for sample, across Live edits (mute, unmute, polarity flips, new gains and slew)
//!   applied mid-run as `param_diff`s.
//! - Class A against the blocks it replaces: the settings of the old `Native.Volume`,
//!   `Native.Mute` and `Native.Polarity`, converted on load, against those blocks' own SigmaStudio
//!   cells (`SWGain1940DBAlg`, `MuteSWSlewAlg`, `MuteNoSlewAlg`, `EQ1940Invert`).
//! - The folds against SigmaStudio's chains of separate cells: mute exact; invert exact against
//!   Polarity → Gain and within one LSB below Gain → Polarity (the derived bound in `gain.rs`).
//! - Hazard-clean in chains of every option, tunables keep the layout, the `spi_map` naming
//!   scheme, serde (and the old blocks' encodings), Compatible lowering = the hand-built SigmaStudio
//!   design, and cost ratchets (against the reference, and against the chains it replaces).

use sigma100::compile::{compile_ic, CompiledProgram};
use sigma100::native::gain::{Legacy, LegacyMute, LegacyPolarity, LegacyVolume, LEGACY_CLASSES};
use sigma100::native::{self, Gain, NativeBlock, NativeGen};
use sigma100::optimise::{self, CompilerMode};
use sigma100::schematic::{Boundary, CellInstance, Ic, PinRef};
use sigma100::sim::Sim;
use sigma100::support;
use sigma100::Q5_23;

/// `digout` channels in SigmaStudio's listing order (DAC0..3, then DIG0..7).
const DIGOUTS: [u16; 12] = [8, 9, 10, 11, 0, 1, 2, 3, 4, 5, 6, 7];

/// Pseudo-random 5.23 words in ±0.25 plus a ±0.9 step every 97 samples (so +dB gains are loud).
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

/// A gain with distinct per-channel gains (boosts and cuts) and polarities.
fn gain(channels: u16, linked: bool, clickless: bool) -> Gain {
    let per = [-6.0, 0.0, 12.0, -80.0, -0.5, 6.0, -20.0, 24.0];
    Gain {
        channels,
        gain_db: -3.5,
        linked,
        channel_gains_db: per[..channels as usize].to_vec(),
        clickless,
        slew_step: 6.0,
        invert: false,
        channel_invert: (0..channels).map(|c| c % 3 == 1).collect(),
        ..Gain::default()
    }
}

/// In (one serial channel per block input) → the cells `place` adds → one output per block
/// output. `place` returns where each input lands and which pin drives each output.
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

/// Pins of native cell `cell` with `n` channels: (inputs, outputs).
fn native_pins(cell: u32, n: u16) -> (Vec<Vec<PinRef>>, Vec<PinRef>) {
    (
        (0..n).map(|k| vec![PinRef { cell, pin: k + 1 }]).collect(),
        (0..n).map(|k| PinRef { cell, pin: n + k + 1 }).collect(),
    )
}

/// Pins of single-channel cells (P1 in, P2 out), one per channel.
fn single_pins(ids: &[u32]) -> (Vec<Vec<PinRef>>, Vec<PinRef>) {
    (
        ids.iter().map(|&id| vec![PinRef { cell: id, pin: 1 }]).collect(),
        ids.iter().map(|&id| PinRef { cell: id, pin: 2 }).collect(),
    )
}

/// Pins of a grown SigmaStudio cell: channel `ch` is `P2ch+1` in, `P2ch+2` out.
fn grown_pins(id: u32, n: u16) -> (Vec<Vec<PinRef>>, Vec<PinRef>) {
    (
        (0..n).map(|c| vec![PinRef { cell: id, pin: 2 * c + 1 }]).collect(),
        (0..n).map(|c| PinRef { cell: id, pin: 2 * c + 2 }).collect(),
    )
}

/// `n` single-channel `class` cells with `params`.
fn singles(ic: &mut Ic, class: &str, params: &[f64], n: u16) -> (Vec<Vec<PinRef>>, Vec<PinRef>) {
    single_pins(&(0..n).map(|_| ic.add(class, params.to_vec())).collect::<Vec<_>>())
}

/// In → `Native.Gain` → one output per channel.
fn native_ic(g: &Gain) -> (Ic, u32) {
    let n = g.channels as usize;
    let mut cell = 0;
    let ic = design(n, n, |ic| {
        cell = ic.add_native(NativeBlock::Gain(g.clone()));
        native_pins(cell, g.channels)
    });
    (ic, cell)
}

/// Gain word `k` of `g`, independently of the generator: SigmaStudio's own formula for the cell
/// the option compiles to, negated when inverted, 0 when muted.
fn folded_word(g: &Gain, k: usize) -> f64 {
    let db = g.channel_gain_db(k);
    let w = if g.clickless {
        sigma("SWGain1940DBAlg", &[db, g.slew_step], 2)[0]
    } else {
        sigma("Gain1940AlgNS", &[db], 1)[0]
    };
    let inverted = if g.linked { g.invert } else { g.channel_invert.get(k).copied().unwrap_or(g.invert) };
    match (g.muted, inverted) {
        (true, _) => 0.0,
        (false, true) => -w,
        (false, false) => w,
    }
}

/// The same design built by hand from SigmaStudio cells, independently of `reference()`.
fn hand_reference(g: &Gain) -> Ic {
    let n = g.channels;
    design(n as usize, n as usize, |ic| {
        let step = sigma("SWGain1940DBAlg", &[0.0, g.slew_step], 2)[1];
        if g.clickless && g.linked {
            let id = ic.add_repeated("SWGain1940DBAlg", vec![folded_word(g, 0), step], n);
            return grown_pins(id, n);
        }
        let ids: Vec<u32> = (0..n as usize)
            .map(|ch| {
                let k = if g.linked { 0 } else { ch };
                if g.clickless {
                    ic.add("SWGain1940DBAlg", vec![folded_word(g, k), step])
                } else {
                    ic.add("Gain1940AlgNS", vec![folded_word(g, k)])
                }
            })
            .collect();
        single_pins(&ids)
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

/// Compile `ic`, checking the program against SigmaStudio's pipeline rules.
fn compile(ic: &Ic, what: &str) -> CompiledProgram {
    let p = compile_ic(ic).unwrap_or_else(|e| panic!("{what}: {e}"));
    let h = sigma100::hazard::check(&p.program[..p.cell_cost.iter().map(|c| c.instructions as usize).sum()]);
    assert!(h.is_empty(), "{what}: {}", sigma100::hazard::describe(&h));
    p
}

/// A block and the Live edits (tunables only) applied one after the other mid-run.
struct Case {
    block: Gain,
    edits: Vec<Gain>,
}

/// Every option at 1, 2 and 8 channels, with three edits: mute; unmute and flip every polarity;
/// new gains and slew.
fn cases() -> Vec<Case> {
    let mut v = Vec::new();
    for n in [1u16, 2, 8] {
        for linked in [true, false] {
            for clickless in [false, true] {
                let block = gain(n, linked, clickless);
                let mut edits = Vec::new();
                let mut b = block.clone();
                b.muted = true;
                edits.push(b.clone());
                b.muted = false;
                b.invert = !b.invert;
                b.channel_invert.iter_mut().for_each(|i| *i = !*i);
                edits.push(b.clone());
                b.gain_db = 3.0;
                b.channel_gains_db.iter_mut().for_each(|d| *d -= 4.0);
                b.slew_step = 4.0;
                edits.push(b);
                v.push(Case { block, edits });
            }
        }
    }
    v
}

/// Run both cores `len` samples on the same inputs (continuing the signal from sample `from`);
/// every output word must match. Returns the first core's outputs.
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
/// edit written as a parameter diff.
#[test]
fn gain_is_bit_identical_to_its_reference() {
    const LEN: usize = 700;
    for c in cases() {
        let what = c.block.structure_key();
        let n = c.block.channels as usize;
        let (ic, _) = native_ic(&c.block);
        let mut a = compile(&ic, &what);
        let mut b = compile(&lowered(&ic), &what);
        let (mut sa, mut sb) = (Sim::new(&a), Sim::new(&b));
        let first = compare(&mut sa, &mut sb, n, 0, LEN, &what);
        // Not trivially equal: every output carries signal.
        for ch in 0..n {
            assert!(first.iter().any(|o| o[DIGOUTS[ch] as usize] != 0), "{what}: output {ch} silent");
        }
        for (k, e) in c.edits.iter().enumerate() {
            let (ic2, _) = native_ic(e);
            let a2 = compile(&ic2, &what);
            let b2 = compile(&lowered(&ic2), &what);
            assert!(a2.same_layout(&a) && b2.same_layout(&b), "{what}: edit {k}");
            let (da, db) = (a2.param_diff(&a), b2.param_diff(&b));
            assert!(!da.is_empty() && !db.is_empty(), "{what}: edit {k}");
            apply_diff(&mut sa, &da);
            apply_diff(&mut sb, &db);
            let out = compare(&mut sa, &mut sb, n, LEN * (k + 1), LEN, &format!("{what} edit {k}"));
            if k == 0 {
                // Plain: silence at once; clickless: ramped down by 10 time constants or more.
                let peak = |o: &[[i64; 12]]| {
                    o.iter().flat_map(|o| (0..n).map(|ch| o[DIGOUTS[ch] as usize].abs())).max().unwrap()
                };
                let (tail, before) = (peak(&out[LEN - 50..]), peak(&first));
                let ok = if c.block.clickless { tail * 1000 < before } else { tail == 0 };
                assert!(ok, "{what}: muted, {tail} after {before}");
            }
            (a, b) = (a2, b2);
        }
    }
}

/// The old blocks' SigmaStudio cells, built by hand from their own control formulas: what
/// `Native.Volume`, `Native.Mute` and `Native.Polarity` compiled to (word for word, NOPs aside).
fn old_reference(l: &Legacy) -> Ic {
    let n = match l {
        Legacy::Volume(v) => v.channels,
        Legacy::Mute(m) => m.channels,
        Legacy::Polarity(p) => p.channels,
    };
    design(n as usize, n as usize, |ic| match l {
        Legacy::Volume(v) => {
            let words = |ch: usize| {
                let db = if v.linked { v.gain_db } else { v.channel_gains_db[ch] };
                let mut p = sigma("SWGain1940DBAlg", &[db, v.slew_step], 2);
                if v.muted {
                    p[0] = 0.0;
                }
                p
            };
            if v.linked {
                grown_pins(ic.add_repeated("SWGain1940DBAlg", words(0), n), n)
            } else {
                let ids: Vec<u32> = (0..n as usize).map(|ch| ic.add("SWGain1940DBAlg", words(ch))).collect();
                single_pins(&ids)
            }
        }
        Legacy::Mute(m) => {
            let (class, k) = if m.clickless { ("MuteSWSlewAlg", 2) } else { ("MuteNoSlewAlg", 1) };
            grown_pins(ic.add_repeated(class, sigma(class, &[m.muted as u8 as f64], k), n), n)
        }
        Legacy::Polarity(p) => {
            let ids: Vec<u32> = (0..n as usize)
                .map(|ch| {
                    let inv = p.inverted.get(ch).copied().unwrap_or(false);
                    ic.add("EQ1940Invert", sigma("EQ1940Invert", &[inv as u8 as f64], 1))
                })
                .collect();
            single_pins(&ids)
        }
    })
}

/// Class A against the blocks `Native.Gain` replaces: each old block's settings, converted as a
/// file loads them, give the same output words as that block's SigmaStudio cells, across its Live
/// edits (mute / unmute, polarity flips, new volumes).
#[test]
fn converted_blocks_are_bit_identical_to_the_blocks_they_replace() {
    const LEN: usize = 700;
    for n in [1u16, 2, 8] {
        let mut runs: Vec<Vec<Legacy>> = Vec::new();
        for linked in [true, false] {
            let v = LegacyVolume {
                channels: n,
                gain_db: -3.5,
                linked,
                channel_gains_db: [-6.0, 0.0, 12.0, -80.0, -0.5, 6.0, -20.0, 24.0][..n as usize].to_vec(),
                slew_step: 6.0,
                muted: false,
            };
            let edits =
                [LegacyVolume { muted: true, ..v.clone() }, LegacyVolume { gain_db: 3.0, ..v.clone() }];
            runs.push(std::iter::once(v).chain(edits).map(Legacy::Volume).collect());
        }
        for clickless in [true, false] {
            let m = |muted| Legacy::Mute(LegacyMute { channels: n, muted, clickless });
            runs.push(vec![m(false), m(true), m(false)]);
        }
        let p = |k: u16| {
            let inverted = (0..n).map(|c| (c + k) % 2 == 1).collect();
            Legacy::Polarity(LegacyPolarity { channels: n, inverted })
        };
        runs.push(vec![p(0), p(1), p(0)]);
        for run in runs {
            let what = format!("{:?}", run[0]);
            let mine = |l: &Legacy| native_ic(&l.clone().into_gain()).0;
            let (mut a, mut b) = (compile(&mine(&run[0]), &what), compile(&old_reference(&run[0]), &what));
            let (mut sa, mut sb) = (Sim::new(&a), Sim::new(&b));
            compare(&mut sa, &mut sb, n as usize, 0, LEN, &what);
            for (k, l) in run.iter().enumerate().skip(1) {
                let (a2, b2) = (compile(&mine(l), &what), compile(&old_reference(l), &what));
                assert!(a2.same_layout(&a) && b2.same_layout(&b), "{what}: edit {k}");
                apply_diff(&mut sa, &a2.param_diff(&a));
                apply_diff(&mut sb, &b2.param_diff(&b));
                compare(&mut sa, &mut sb, n as usize, LEN * k, LEN, &format!("{what} edit {k}"));
                (a, b) = (a2, b2);
            }
        }
    }
}

/// Run `a` and `b` on the same inputs; per sample and output, `a - b` (in LSBs).
fn differences(a: &Ic, b: &Ic, n: usize, len: usize) -> Vec<i64> {
    let (pa, pb) = (compile(a, "a"), compile(b, "b"));
    let (mut sa, mut sb) = (Sim::new(&pa), Sim::new(&pb));
    let mut gens: Vec<_> = (0..n).map(|c| signal(c as u64 + 7)).collect();
    let mut d = Vec::new();
    for k in 0..len {
        let input: Vec<i64> = gens.iter_mut().map(|f| f(k)).collect();
        let (oa, ob) = (sa.run(1, |_| input.clone()), sb.run(1, |_| input.clone()));
        d.extend((0..n).map(|ch| oa[0][DIGOUTS[ch] as usize] - ob[0][DIGOUTS[ch] as usize]));
    }
    d
}

/// Connect stage outputs `from` to stage inputs `to`, channel by channel.
fn link(ic: &mut Ic, from: &[PinRef], to: &[Vec<PinRef>]) {
    for (f, t) in from.iter().zip(to) {
        t.iter().for_each(|&t| ic.connect(*f, t));
    }
}

/// The folds against SigmaStudio's chains of separate cells (plain gain): muting exact; the
/// folded invert exact against Polarity → Gain → Mute, and 0 or 1 LSB below Gain → Mute →
/// Polarity (`floor(−p)` vs `−floor(p)`), never more. At 0 dB both chains are exact.
#[test]
fn folded_mute_and_invert_against_sigmastudio_chains() {
    let n = 8u16;
    let un = n as usize;
    for (db, muted) in [(-3.5, false), (6.0, false), (0.0, false), (-3.5, true)] {
        let mut g = gain(n, false, false);
        g.channel_gains_db = vec![db; un];
        g.muted = muted;
        let (mine, _) = native_ic(&g);
        let gain_word = sigma("Gain1940AlgNS", &[db], 1);
        let mute_word = sigma("MuteNoSlewAlg", &[muted as u8 as f64], 1);
        let invert = |ic: &mut Ic| {
            let ids: Vec<u32> = (0..un)
                .map(|ch| {
                    ic.add("EQ1940Invert", sigma("EQ1940Invert", &[g.channel_invert[ch] as u8 as f64], 1))
                })
                .collect();
            single_pins(&ids)
        };
        let after = design(un, un, |ic| {
            let gains = singles(ic, "Gain1940AlgNS", &gain_word, n);
            let mute = grown_pins(ic.add_repeated("MuteNoSlewAlg", mute_word.clone(), n), n);
            let invs = invert(ic);
            link(ic, &gains.1, &mute.0);
            link(ic, &mute.1, &invs.0);
            (gains.0, invs.1)
        });
        let before = design(un, un, |ic| {
            let invs = invert(ic);
            let gains = singles(ic, "Gain1940AlgNS", &gain_word, n);
            let mute = grown_pins(ic.add_repeated("MuteNoSlewAlg", mute_word.clone(), n), n);
            link(ic, &invs.1, &gains.0);
            link(ic, &gains.1, &mute.0);
            (invs.0, mute.1)
        });
        let what = format!("{db} dB muted={muted}");
        let exact = differences(&mine, &before, un, 2000);
        assert!(exact.iter().all(|&d| d == 0), "{what}: Polarity → Gain");
        let d = differences(&mine, &after, un, 2000);
        assert!(d.iter().all(|&d| d == 0 || d == -1), "{what}: Gain → Polarity: {:?}", d.iter().min());
        let off = d.iter().filter(|&&d| d != 0).count();
        if db == 0.0 || muted {
            assert_eq!(off, 0, "{what}: whole LSBs fold exactly");
        } else {
            assert!(off > 0, "{what}: the bound is reached");
            eprintln!("{what}: folded invert vs Gain → Polarity: {off} of {} words 1 LSB lower", d.len());
        }
    }
}

/// A clickless gain inverted from the start against Polarity → Volume and Volume → Polarity
/// (SigmaStudio's `EQ1940Invert` and `SWGain1940DBAlg`). Once the ramp has settled its state is the
/// target word exactly, so the bounds are the plain gain's (exact before, 0 or 1 LSB below after).
/// While it ramps, the ramp towards a negated target tracks the negated ramp only to the low
/// word's floor (`accum0_shiftleft23` / `shiftright23` round towards −∞ both ways), which the
/// product's floor can turn into up to 2 LSBs (before) or 3 (after), as measured here.
#[test]
fn folded_invert_on_a_ramp_against_sigmastudio_chains() {
    let n = 8u16;
    let un = n as usize;
    for linked in [true, false] {
        let mut g = Gain { linked, gain_db: -3.5, slew_step: 6.0, invert: true, ..Gain::volume(n) };
        g.channel_invert = (0..n).map(|c| c % 3 == 1).collect();
        let (mine, _) = native_ic(&g);
        let words = sigma("SWGain1940DBAlg", &[-3.5, 6.0], 2);
        let volume = |ic: &mut Ic| {
            if linked {
                grown_pins(ic.add_repeated("SWGain1940DBAlg", words.clone(), n), n)
            } else {
                singles(ic, "SWGain1940DBAlg", &words, n)
            }
        };
        let invert = |ic: &mut Ic| {
            let ids: Vec<u32> = (0..un)
                .map(|ch| ic.add("EQ1940Invert", sigma("EQ1940Invert", &[g.is_inverted(ch) as u8 as f64], 1)))
                .collect();
            single_pins(&ids)
        };
        let before = design(un, un, |ic| {
            let (i, v) = (invert(ic), volume(ic));
            link(ic, &i.1, &v.0);
            (i.0, v.1)
        });
        let after = design(un, un, |ic| {
            let (v, i) = (volume(ic), invert(ic));
            link(ic, &v.1, &i.0);
            (v.0, i.1)
        });
        // Per sample: from sample 400 on (6 time constants at slew 6) the ramps have settled.
        const LEN: usize = 2000;
        const SETTLED: usize = 400;
        let exact = differences(&mine, &before, un, LEN);
        let (ramp, settled) = exact.split_at(SETTLED * un);
        assert!(ramp.iter().all(|d| d.abs() <= 2), "linked={linked}: Polarity → Volume while ramping");
        assert!(ramp.iter().any(|&d| d != 0), "linked={linked}: the ramps differ");
        assert!(settled.iter().all(|&d| d == 0), "linked={linked}: Polarity → Volume");
        let d = differences(&mine, &after, un, LEN);
        let (ramp, settled) = d.split_at(SETTLED * un);
        assert!(
            ramp.iter().all(|&d| (-3..=0).contains(&d)),
            "linked={linked}: Volume → Polarity while ramping"
        );
        assert!(settled.iter().all(|&d| d == 0 || d == -1), "linked={linked}: Volume → Polarity");
    }
}

/// The clickless ramp, functionally: a DC level rises along SigmaStudio's RC curve, ramps down to
/// silence when muted and back up when unmuted, and an inverted channel ramps through zero to the
/// negated level (a clickless polarity flip); the reference does the same, sample for sample.
#[test]
fn clickless_ramps_through_mute_unmute_and_invert() {
    for linked in [true, false] {
        let g = Gain { linked, gain_db: -6.0, slew_step: 5.0, ..Gain::volume(2) };
        let build = |g: &Gain| {
            let mut ic = Ic::new();
            let dc = ic.add_native(NativeBlock::Dc(sigma100::native::Dc { value: 0.5 }));
            let cell = ic.add_native(NativeBlock::Gain(g.clone()));
            ic.connect(PinRef { cell: dc, pin: 1 }, PinRef { cell, pin: 1 });
            ic.connect(PinRef { cell: dc, pin: 1 }, PinRef { cell, pin: 2 });
            for (ch, &digout) in DIGOUTS[..2].iter().enumerate() {
                let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout });
                ic.connect(PinRef { cell, pin: 3 + ch as u16 }, PinRef { cell: o, pin: 1 });
            }
            ic
        };
        let ic = build(&g);
        let (a, b) = (compile(&ic, "a"), compile(&lowered(&ic), "b"));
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
        let step = |sa: &mut Sim, sb: &mut Sim, g: &Gain| {
            let next = compile(&build(g), "next");
            let nb = compile(&lowered(&build(g)), "next ref");
            assert!(next.same_layout(&a) && nb.same_layout(&b));
            apply_diff(sa, &next.param_words());
            apply_diff(sb, &nb.param_words());
        };
        step(&mut sa, &mut sb, &Gain { muted: true, ..g.clone() });
        let down = run(&mut sa, &mut sb, 600);
        assert!(down[0] > level / 2, "a ramp, not a cut");
        assert!(down.windows(2).all(|w| w[1] <= w[0]), "falls monotonically");
        assert!(down[599].abs() < level / 1000, "muted: {}", down[599]);

        step(&mut sa, &mut sb, &g);
        let again = run(&mut sa, &mut sb, 600);
        assert!(again[0] < level / 2, "unmute ramps too");
        assert!((again[599] - level).abs() < level / 1000, "unmuted: {} vs {level}", again[599]);

        let flipped = if linked {
            Gain { invert: true, ..g.clone() }
        } else {
            Gain { channel_invert: vec![true, false], ..g.clone() }
        };
        step(&mut sa, &mut sb, &flipped);
        let flip = run(&mut sa, &mut sb, 600);
        assert!(flip[0] > 0 && flip.windows(2).all(|w| w[1] <= w[0]), "ramps through zero");
        assert!((flip[599] + level).abs() < level / 1000, "inverted: {} vs -{level}", flip[599]);
    }
}

/// Every option back to back (each one followed by each, then a clipper and the first again) is
/// clean under SigmaStudio's pipeline rules: dropping `Gain1940AlgNS`'s NOP is safe.
#[test]
fn chains_of_every_option_are_hazard_clean() {
    for n in [1u16, 2, 8] {
        let opts = [(true, false), (false, false), (true, true), (false, true)].map(|(l, c)| gain(n, l, c));
        for first in &opts {
            for second in &opts {
                let ic = design(n as usize, n as usize, |ic| {
                    let a = native_pins(ic.add_native(NativeBlock::Gain(first.clone())), n);
                    let b = native_pins(ic.add_native(NativeBlock::Gain(second.clone())), n);
                    let clip = sigma100::native::Clipper { channels: n, ..Default::default() };
                    let c = native_pins(ic.add_native(NativeBlock::Clipper(clip)), n);
                    let d = native_pins(ic.add_native(NativeBlock::Gain(first.clone())), n);
                    link(ic, &a.1, &b.0);
                    link(ic, &b.1, &c.0);
                    link(ic, &c.1, &d.0);
                    (a.0, d.1)
                });
                compile(&ic, &format!("{} → {}", first.structure_key(), second.structure_key()));
            }
        }
    }
}

/// Parameter words: linked plain 1, unlinked plain N, clickless 2 linked or N + 1 unlinked (one
/// shared `step` where N SigmaStudio cells take 2N).
#[test]
fn coefficients_are_shared_across_channels() {
    for c in cases() {
        let g = &c.block;
        let what = g.structure_key();
        let n = g.channels as usize;
        let native = compile(&native_ic(g).0, &what);
        let reference = compile(&hand_reference(g), &what);
        let expect = match (g.linked, g.clickless) {
            (true, false) => (1, n),
            (false, false) => (n, n),
            (true, true) => (2, 2),
            (false, true) => (n + 1, 2 * n),
        };
        assert_eq!((native.params.len(), reference.params.len()), expect, "{what}");
        assert_eq!(native.coeff_used as usize, expect.0, "{what}");
    }
}

/// Tunables change only parameter words, and only this block's; structural settings change the
/// layout. Equal structure keys ⇔ same layout. Every control and tunable setting is Live-tunable.
#[test]
fn tunables_keep_the_layout_and_structure_is_keyed() {
    // A second block whose words must stay untouched.
    let compiled = |g: &Gain| {
        let (mut ic, cell) = native_ic(g);
        let other = ic.add_native(NativeBlock::Gain(Gain { gain_db: -12.0, ..Gain::default() }));
        ic.connect(PinRef { cell, pin: g.channels + 1 }, PinRef { cell: other, pin: 1 });
        let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 7 });
        ic.connect(PinRef { cell: other, pin: 2 }, PinRef { cell: o, pin: 1 });
        compile_ic(&ic).unwrap()
    };
    let all = cases();
    let progs: Vec<CompiledProgram> = all.iter().map(|c| compiled(&c.block)).collect();
    for (c, p) in all.iter().zip(&progs) {
        let key = c.block.structure_key();
        let mine: Vec<u16> = p.spi_map.iter().filter(|(n, _)| n.starts_with("Gain1_")).map(|e| e.1).collect();
        for e in &c.edits {
            assert_eq!(e.structure_key(), key);
            let q = compiled(e);
            assert!(q.same_layout(p), "{key}");
            let diff = q.param_diff(p);
            assert!(!diff.is_empty() && diff.iter().all(|(a, _)| mine.contains(a)), "{key}: {diff:?}");
        }
        for k in 0..c.block.controls().len() {
            let mut t = c.block.clone();
            let v = t.control_value(k).unwrap();
            assert!(t.set_control(k, if v == -10.0 { -11.0 } else { -10.0 }));
            assert_eq!(t.structure_key(), key);
            let q = compiled(&t);
            assert!(q.same_layout(p) && !q.param_diff(p).is_empty(), "{key}: control {k}");
        }
        for (k, s) in c.block.settings().iter().enumerate().filter(|(_, s)| !s.structural) {
            let mut t = c.block.clone();
            let v = t.setting_value(k).unwrap();
            assert!(t.set_setting(k, 1 - v));
            assert!(compiled(&t).same_layout(p), "{key}: {}", s.label);
        }
        for (d, r) in all.iter().zip(&progs) {
            let same = key == d.block.structure_key();
            assert_eq!(same, p.same_layout(r), "{key} vs {}", d.block.structure_key());
        }
    }
}

/// The `spi_map` names are an API for MCU code and `retune`: `{Block}{ord}_{coeff}`. The gain
/// word is always `gain` (linked) or `gain_ch{n}` (the ramp target when clickless), then `step`
/// when clickless.
#[test]
fn spi_map_names_are_stable() {
    let mut ic = Ic::new();
    let inp = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
    let a = ic.add_native(NativeBlock::Gain(Gain { channels: 2, ..Gain::default() }));
    let s = ic.add("Gain1940AlgNS", vec![1.0]);
    let b = ic.add_native(NativeBlock::Gain(Gain { channels: 3, linked: false, ..Gain::default() }));
    let c = ic.add_native(NativeBlock::Gain(Gain::volume(2)));
    let d = ic.add_native(NativeBlock::Gain(Gain { linked: false, ..Gain::volume(2) }));
    ic.connect(PinRef { cell: inp, pin: 1 }, PinRef { cell: a, pin: 1 });
    ic.connect(PinRef { cell: inp, pin: 2 }, PinRef { cell: a, pin: 2 });
    ic.connect(PinRef { cell: a, pin: 3 }, PinRef { cell: s, pin: 1 });
    ic.connect(PinRef { cell: s, pin: 2 }, PinRef { cell: b, pin: 1 });
    ic.connect(PinRef { cell: b, pin: 4 }, PinRef { cell: c, pin: 1 });
    ic.connect(PinRef { cell: c, pin: 3 }, PinRef { cell: d, pin: 1 });
    let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
    ic.connect(PinRef { cell: d, pin: 3 }, PinRef { cell: o, pin: 1 });
    let p = compile_ic(&ic).unwrap();
    let got: Vec<(&str, u16)> = p.spi_map.iter().map(|(n, a)| (n.as_str(), *a)).collect();
    assert_eq!(
        got,
        [
            ("Gain1_gain", 0),
            ("Gain1940AlgNS1_3", 1),
            ("Gain2_gain_ch1", 2),
            ("Gain2_gain_ch2", 3),
            ("Gain2_gain_ch3", 4),
            ("Gain3_gain", 5),
            ("Gain3_step", 6),
            ("Gain4_gain_ch1", 7),
            ("Gain4_gain_ch2", 8),
            ("Gain4_step", 9),
        ]
    );
    // The editor's per-class lookups see the default settings' names.
    assert_eq!(support::coeff_names("Native.Gain", 3), ["gain"]);
    let names = sigma100::compile::coeff_names(ic.cell(b).unwrap()).unwrap();
    assert_eq!(names, ["gain_ch1", "gain_ch2", "gain_ch3"]);
}

/// Settings survive JSON and MessagePack round trips; missing fields take defaults, unknown ones
/// are ignored, a `Native.Gain` saved before the merge loads unchanged (plain, unmuted), and a cell
/// saved before native blocks existed loads with `native: None`.
#[test]
fn settings_round_trip_and_tolerate_other_versions() {
    for c in cases() {
        let block = NativeBlock::Gain(c.edits[1].clone());
        let json = serde_json::to_string(&block).unwrap();
        assert_eq!(serde_json::from_str::<NativeBlock>(&json).unwrap(), block, "{json}");
        let mp = rmp_serde::to_vec_named(&block).unwrap();
        assert_eq!(rmp_serde::from_slice::<NativeBlock>(&mp).unwrap(), block);
        let (ic, cell) = native_ic(&c.edits[1]);
        let back: Ic = rmp_serde::from_slice(&rmp_serde::to_vec_named(&ic).unwrap()).unwrap();
        assert_eq!(back.cell(cell).unwrap().native.as_ref(), Some(&block));
        assert_eq!(compile_ic(&back).unwrap().params, compile_ic(&ic).unwrap().params);
    }
    let parse = |s: &str| serde_json::from_str::<NativeBlock>(s).unwrap();
    let old = parse(
        r#"{"Gain": {"channels": 2, "gain_db": -6.0, "linked": false, "channel_gains_db": [-1.0, -2.0]}}"#,
    );
    let expect = Gain {
        channels: 2,
        gain_db: -6.0,
        linked: false,
        channel_gains_db: vec![-1.0, -2.0],
        ..Gain::default()
    };
    assert_eq!(old, NativeBlock::Gain(expect));
    let newer = parse(r#"{"Gain": {"channels": 2, "gain_db": -6.0, "curve": "log"}}"#);
    assert_eq!(newer, NativeBlock::Gain(Gain { channels: 2, gain_db: -6.0, ..Gain::default() }));
    assert_eq!(parse(r#"{"Gain": {}}"#), NativeBlock::Gain(Gain::default()));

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

/// The merged blocks' encodings (`{"Volume": {...}}` …) are no longer `NativeBlock`s, so a project
/// keeps them verbatim until the editor converts them; [`Legacy`] reads them (every field as the
/// old blocks wrote them, missing ones at the old defaults) and converts each to its gain.
#[test]
fn merged_blocks_settings_convert_to_gain() {
    let old = [
        (
            r#"{"Volume": {"channels": 2, "gain_db": -6.0, "linked": false, "channel_gains_db": [-1.0, -2.0],
                "slew_step": 8.0, "muted": true}}"#,
            Gain {
                gain_db: -6.0,
                linked: false,
                channel_gains_db: vec![-1.0, -2.0],
                slew_step: 8.0,
                muted: true,
                ..Gain::volume(2)
            },
        ),
        (r#"{"Volume": {}}"#, Gain::volume(1)),
        (
            r#"{"Mute": {"channels": 4, "muted": true, "clickless": true}}"#,
            Gain { muted: true, slew_step: 10.0, ..Gain::volume(4) },
        ),
        (r#"{"Mute": {"clickless": false}}"#, Gain { slew_step: 10.0, ..Gain::default() }),
        (r#"{"Mute": {}}"#, Gain { slew_step: 10.0, ..Gain::volume(1) }),
        (
            r#"{"Polarity": {"channels": 3, "inverted": [false, true]}}"#,
            Gain { channels: 3, linked: false, channel_invert: vec![false, true], ..Gain::default() },
        ),
    ];
    for (json, gain) in old {
        assert!(serde_json::from_str::<NativeBlock>(json).is_err(), "{json}: not a current block");
        let l: Legacy = serde_json::from_str(json).unwrap();
        let value: serde_json::Value = serde_json::from_str(json).unwrap();
        let mp = rmp_serde::to_vec_named(&value).unwrap();
        assert_eq!(rmp_serde::from_slice::<Legacy>(&mp).unwrap(), l, "{json}");
        assert_eq!(l.into_gain(), gain, "{json}");
    }
    for class in LEGACY_CLASSES {
        assert!(native::info(class).is_none(), "{class} is no longer registered");
        assert!(Legacy::default_for(class).is_some());
    }
}

/// Compatible mode compiles the reference cells: exactly the program, parameter RAM and `spi_map`
/// of the hand-built SigmaStudio design. Optimised compiles the generator; where it emits
/// SigmaStudio's code with the same words (clickless and linked: the grown `SWGain1940DBAlg`), the
/// program is word for word the reference's.
#[test]
fn compatible_mode_lowers_to_sigmastudio_cells() {
    for c in cases() {
        for g in std::iter::once(&c.block).chain(&c.edits) {
            let what = g.structure_key();
            let (ic, cell) = native_ic(g);
            let (compat, _) = optimise::compile(&ic, CompilerMode::Compatible).unwrap();
            let hand = compile_ic(&hand_reference(g)).unwrap();
            assert_eq!(compat.program, hand.program, "{what}");
            assert_eq!(compat.params, hand.params, "{what}");
            assert_eq!(compat.spi_map, hand.spi_map, "{what}");
            let (opt, _) = optimise::compile(&ic, CompilerMode::Optimised).unwrap();
            let native = compile_ic(&ic).unwrap();
            assert_eq!(opt.program, native.program, "{what}");
            let low = lowered(&ic);
            assert!(low.cell(cell).is_some_and(|c| c.native.is_none()), "{what}");
            let mut ids: Vec<u32> = low.cells.iter().map(|c| c.id).collect();
            ids.sort();
            ids.dedup();
            assert_eq!(ids.len(), low.cells.len(), "{what}: unique ids");
            if g.clickless && g.linked {
                assert_eq!((&native.program, &native.params), (&hand.program, &hand.params), "{what}");
            }
        }
    }
    // Nothing native: Compatible is untouched (no copy).
    let plain = hand_reference(&gain(2, true, false));
    assert!(matches!(native::lower(&plain).unwrap(), std::borrow::Cow::Borrowed(_)));
}

/// (instructions, data words, parameter words) of every non-boundary cell in `ic`.
fn cost(ic: &Ic) -> (u16, u16, u16) {
    let p = compile_ic(ic).unwrap();
    let mut t = (0, 0, 0);
    for c in &p.cell_cost {
        if ic.cell(c.cell).is_some_and(|x| x.boundary.is_none()) {
            t = (t.0 + c.instructions, t.1 + c.data, t.2 + c.coeffs);
        }
    }
    t
}

/// Cost ratchet: the block never takes more instructions, data or parameter words than its
/// reference; plain, it saves `Gain1940AlgNS`'s NOP per channel.
#[test]
fn gain_costs_no_more_than_its_reference() {
    for c in cases() {
        let g = &c.block;
        let what = g.structure_key();
        let (n, r) = (cost(&native_ic(g).0), cost(&hand_reference(g)));
        assert!(n.0 <= r.0 && n.1 <= r.1 && n.2 <= r.2, "{what}: native {n:?} > reference {r:?}");
        if !g.clickless {
            assert_eq!(r.0 - n.0, g.channels, "{what}: one NOP per channel");
        }
    }
}

/// One stage of a chain: places its cells, returns (inputs, outputs) per channel.
type Stage = Box<dyn Fn(&mut Ic) -> (Vec<Vec<PinRef>>, Vec<PinRef>)>;

/// In → `stages` in a row, channel by channel → out.
fn chain(n: u16, stages: Vec<Stage>) -> Ic {
    design(n as usize, n as usize, |ic| {
        let placed: Vec<_> = stages.iter().map(|s| s(ic)).collect();
        for w in placed.windows(2) {
            link(ic, &w[0].1, &w[1].0);
        }
        (placed[0].0.clone(), placed.last().unwrap().1.clone())
    })
}

/// Cost ratchet against the chains of separate SigmaStudio cells (= the separate native blocks,
/// which compiled to those cells' code) that `Native.Gain` replaces, at 1, 2 and 8 channels:
///
/// - Gain → Mute → Polarity (per channel) = one plain unlinked gain;
/// - Volume → Mute → Polarity (all channels alike) = one clickless linked gain;
/// - Volume (per channel) → Polarity (per channel) = one clickless unlinked gain;
/// - Volume (linked) → Polarity (per channel) = a clickless linked gain then a plain unlinked one
///   (a shared ramp can't carry per-channel signs).
///
/// Prints the savings.
#[test]
fn merged_gain_costs_no_more_than_the_chain_it_replaces() {
    for n in [1u16, 2, 8] {
        let plain_gain = || -> Stage {
            Box::new(move |ic| singles(ic, "Gain1940AlgNS", &sigma("Gain1940AlgNS", &[-6.0], 1), n))
        };
        let mute = |class: &'static str, k: usize| -> Stage {
            Box::new(move |ic| grown_pins(ic.add_repeated(class, sigma(class, &[0.0], k), n), n))
        };
        let polarity = || -> Stage {
            Box::new(move |ic| singles(ic, "EQ1940Invert", &sigma("EQ1940Invert", &[1.0], 1), n))
        };
        let volume = |linked: bool| -> Stage {
            Box::new(move |ic| {
                let w = sigma("SWGain1940DBAlg", &[-6.0, 12.0], 2);
                if linked {
                    grown_pins(ic.add_repeated("SWGain1940DBAlg", w, n), n)
                } else {
                    singles(ic, "SWGain1940DBAlg", &w, n)
                }
            })
        };
        let block = |g: Gain| -> Stage {
            Box::new(move |ic| native_pins(ic.add_native(NativeBlock::Gain(g.clone())), n))
        };
        let per = Gain {
            channels: n,
            linked: false,
            gain_db: -6.0,
            channel_invert: vec![true; n as usize],
            ..Gain::default()
        };
        let rows = [
            (
                "Gain → Mute → Polarity",
                chain(n, vec![plain_gain(), mute("MuteNoSlewAlg", 1), polarity()]),
                chain(n, vec![block(per.clone())]),
            ),
            (
                "Volume → Mute → Polarity (shared)",
                chain(n, vec![volume(true), mute("MuteSWSlewAlg", 2), polarity()]),
                chain(n, vec![block(Gain { gain_db: -6.0, invert: true, ..Gain::volume(n) })]),
            ),
            (
                "Volume (per channel) → Polarity",
                chain(n, vec![volume(false), polarity()]),
                chain(n, vec![block(Gain { clickless: true, ..per.clone() })]),
            ),
            (
                "Volume (linked) → Polarity (per channel)",
                chain(n, vec![volume(true), polarity()]),
                chain(
                    n,
                    vec![
                        block(Gain { gain_db: -6.0, ..Gain::volume(n) }),
                        block(Gain { gain_db: 0.0, ..per.clone() }),
                    ],
                ),
            ),
        ];
        for (what, theirs, mine) in rows {
            let (t, m) = (cost(&theirs), cost(&mine));
            assert!(m.0 <= t.0 && m.1 <= t.1 && m.2 <= t.2, "{n} ch, {what}: {m:?} > {t:?}");
            eprintln!(
                "{n} ch, {what}: chain {t:?} → merged {m:?} (instructions, data, parameters): saves {:?}",
                (t.0 - m.0, t.1 - m.1, t.2 - m.2)
            );
        }
    }
}

/// The editor-facing lookups work (channels passed as `repeat`), and bad channel counts and
/// mismatched settings are errors.
#[test]
fn support_lookups_and_channel_limits() {
    assert!(support::cell_status("Native.Gain").is_ok());
    for n in [1u16, 2, 8] {
        assert_eq!(support::pin_counts("Native.Gain", n), (n as usize, n as usize));
        for k in 0..n as usize {
            assert_eq!(support::schematic_pin("Native.Gain", n, true, k), k as u16 + 1);
            assert_eq!(support::schematic_pin("Native.Gain", n, false, k), n + k as u16 + 1);
        }
    }
    let mut wrong = native_ic(&gain(2, true, false)).0;
    wrong.cells[1].cell_type = "Native.Other".into();
    assert!(compile_ic(&wrong).unwrap_err().contains("settings are for Native.Gain"));
    wrong.cells[1].native = None;
    assert!(compile_ic(&wrong).unwrap_err().contains("missing block settings"));
    for bad in [0u16, 9] {
        for clickless in [false, true] {
            let mut ic = native_ic(&gain(2, true, clickless)).0;
            ic.cells[1].native =
                Some(NativeBlock::Gain(Gain { channels: bad, clickless, ..Gain::default() }));
            assert!(compile_ic(&ic).is_err(), "{bad} channels");
            assert!(optimise::compile(&ic, CompilerMode::Compatible).is_err(), "{bad} channels");
        }
    }
}

/// Controls and tunable settings address declared coefficients, and every coefficient is written
/// by one of them; gain ranges are SigmaStudio's sliders'.
#[test]
fn controls_address_declared_coefficients() {
    for c in cases() {
        let g = &c.block;
        let what = g.structure_key();
        let (ic, cell) = native_ic(g);
        let names = sigma100::compile::coeff_names(ic.cell(cell).unwrap()).unwrap();
        assert_eq!(g.coeff_values().len(), names.len(), "{what}");
        let mut written = vec![false; names.len()];
        for (k, ctl) in g.controls().iter().enumerate() {
            assert!(ctl.min <= ctl.default && ctl.default <= ctl.max, "{what}: {}", ctl.label);
            assert!(ctl.hard_min <= ctl.min && ctl.max <= ctl.hard_max, "{what}: {}", ctl.label);
            if ctl.label.starts_with("Gain") {
                assert_eq!(
                    (ctl.min, ctl.max, ctl.default, ctl.unit),
                    (-80.0, 0.0, 0.0, Some("dB")),
                    "{what}"
                );
            }
            assert!(g.control_value(k).is_some());
            ctl.coeffs.iter().for_each(|&i| written[i] = true);
        }
        assert!(g.control_value(g.controls().len()).is_none());
        for s in g.settings().iter().filter(|s| !s.structural) {
            s.coeffs.iter().for_each(|&i| written[i] = true);
        }
        assert!(written.iter().all(|w| *w), "{what}");
    }
}
