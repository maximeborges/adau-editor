//! `Native.Crossover` against its SigmaStudio reference: one mono `CrossoverFilter{2,3}WayAlg{SP,DP}`
//! per channel (plus an `EQ1940Invert` after a band SigmaStudio's cell can't invert).
//!
//! - Class A (docs/internals/NATIVE.md), folded and unfolded: every output word of every sample
//!   identical in the interpreter, across a Live change applied through `param_diff`.
//! - Class B: an inverted MID band (3-way) or HIGH band (2-way) inverts at the band's input instead
//!   of its output, so every store rounds the other way; the difference stays within the bound
//!   derived in [`class_b_bound`].
//! - Designed responses measured in the simulator, hazard-clean programs, one coefficient set for N
//!   channels, tunables vs structure (section shapes), the `spi_map` scheme, serde, Compatible
//!   lowering and a cost ratchet (savings printed with `--nocapture`).

use sigma100::compile::{compile_ic, CompiledProgram};
use sigma100::filter::{self, Biquad, CrossoverType, Ways, FS_DEFAULT};
use sigma100::native::crossover::{section_shape, Crossover};
use sigma100::native::eq::Precision;
use sigma100::native::{self, NativeBlock, NativeGen};
use sigma100::optimise::{self, CompilerMode};
use sigma100::schematic::{Boundary, Ic, PinRef};
use sigma100::sim::Sim;
use sigma100::Q5_23;

use CrossoverType::*;

/// `digout` channels in SigmaStudio's listing order (DAC0..3, then DIG0..7).
const DIGOUTS: [u16; 12] = [8, 9, 10, 11, 0, 1, 2, 3, 4, 5, 6, 7];

/// Pseudo-random 5.23 words in ±0.125 plus a ±0.5 step every 97 samples (never −16.0, the one word
/// SigmaStudio's polarity tap saturates).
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

/// In (one serial channel per block channel) → the crossover → outputs `window·12 ..` (by channel,
/// then band) on the 12 DAC / digital outputs. The block computes every output whichever are wired.
fn xo_ic(x: &Crossover, window: usize) -> (Ic, u32) {
    let n = x.channels;
    let mut ic = Ic::new();
    let inp = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: n });
    let cell = ic.add_native(NativeBlock::Crossover(x.clone()));
    for ch in 0..n {
        ic.connect(PinRef { cell: inp, pin: ch + 1 }, PinRef { cell, pin: ch + 1 });
    }
    let outs = n as usize * x.band_count();
    for (k, o) in (window * 12..outs.min(window * 12 + 12)).enumerate() {
        let b = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: DIGOUTS[k] });
        ic.connect(PinRef { cell, pin: n + 1 + o as u16 }, PinRef { cell: b, pin: 1 });
    }
    (ic, cell)
}

fn windows(x: &Crossover) -> usize {
    (x.channels as usize * x.band_count()).div_ceil(12)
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

/// Compile, checking the program against the pipeline rules.
fn compile(ic: &Ic, what: &str) -> CompiledProgram {
    let p = compile_ic(ic).unwrap_or_else(|e| panic!("{what}: {e}"));
    let n: usize = p.cell_cost.iter().map(|c| c.instructions as usize).sum();
    let h = sigma100::hazard::check(&p.program[..n]);
    assert!(h.is_empty(), "{what}: {}", sigma100::hazard::describe(&h));
    p
}

/// Run `a` and `b` side by side on the same per-channel signals for `len` samples (from `from`),
/// before and after pushing each its `param_diff` from `a2` / `b2`; `cmp` checks each sample's
/// outputs (`[digout]` arrays) and returns whether they differ.
#[allow(clippy::too_many_arguments)]
fn side_by_side(
    what: &str,
    (a, a2): (&CompiledProgram, &CompiledProgram),
    (b, b2): (&CompiledProgram, &CompiledProgram),
    channels: usize,
    len: usize,
    mut cmp: impl FnMut(usize, &[i64; 12], &[i64; 12]),
) {
    let (mut sa, mut sb) = (Sim::new(a), Sim::new(b));
    let mut gens: Vec<_> = (0..channels).map(|c| signal(c as u64 + 1)).collect();
    let mut feed = |k: usize| gens.iter_mut().map(|f| f(k)).collect::<Vec<i64>>();
    assert!(a2.same_layout(a) && b2.same_layout(b), "{what}: tunables changed the layout");
    let (da, db) = (a2.param_diff(a), b2.param_diff(b));
    assert!(!da.is_empty(), "{what}");
    for k in 0..2 * len {
        if k == len {
            apply_diff(&mut sa, &da);
            apply_diff(&mut sb, &db);
        }
        let input = feed(k);
        let (oa, ob) = (sa.run(1, |_| input.clone()), sb.run(1, |_| input.clone()));
        cmp(k, &oa[0], &ob[0]);
    }
}

/// Class A: `x` and its reference (and `x2`, a tunable edit of it) give identical words on every
/// output, and every output is live.
fn class_a(x: &Crossover, x2: &Crossover) {
    let what = x.structure_key();
    let used = x.channels as usize * x.band_count();
    for w in 0..windows(x) {
        let (ic, ic2) = (xo_ic(x, w).0, xo_ic(x2, w).0);
        let (a, a2) = (compile(&ic, &what), compile(&ic2, &what));
        let (b, b2) = (compile(&lowered(&ic), &what), compile(&lowered(&ic2), &what));
        let live = (used - w * 12).min(12);
        let mut heard = vec![false; live];
        side_by_side(&what, (&a, &a2), (&b, &b2), x.channels as usize, 600, |k, oa, ob| {
            assert_eq!(oa, ob, "{what}: window {w}, sample {k}");
            for (o, h) in heard.iter_mut().enumerate() {
                *h |= oa[DIGOUTS[o] as usize] != 0;
            }
        });
        assert!(heard.iter().all(|&h| h), "{what}: a silent output");
    }
}

/// Edge types for a configuration: `small` keeps 8 channels inside the program memory.
fn type_sets(ways: Ways, small: bool) -> Vec<Vec<CrossoverType>> {
    match (ways, small) {
        (Ways::Two, false) => vec![
            vec![LinkwitzRiley24; 2],
            vec![LinkwitzRiley12, Butterworth18],
            vec![LinkwitzRiley48, LinkwitzRiley36],
        ],
        (Ways::Two, true) => vec![vec![LinkwitzRiley24; 2], vec![Bessel12, LinkwitzRiley12]],
        (Ways::Three, false) => {
            vec![vec![LinkwitzRiley24; 4], vec![LinkwitzRiley12, Bessel18, Butterworth24, LinkwitzRiley36]]
        }
        (Ways::Three, true) => vec![vec![Butterworth12, LinkwitzRiley12, Bessel12, Butterworth18]],
    }
}

fn configs() -> Vec<Crossover> {
    let mut v = Vec::new();
    for ch in [1u16, 2, 8] {
        for ways in [Ways::Two, Ways::Three] {
            for precision in [Precision::Single, Precision::Double] {
                for types in type_sets(ways, ch == 8) {
                    for fold in [false, true] {
                        let mut x =
                            if ways == Ways::Two { Crossover::two_way(ch) } else { Crossover::three_way(ch) };
                        x.precision = precision;
                        x.fold = fold;
                        let edges: Vec<&mut filter::CrossoverEdge> = match ways {
                            Ways::Two => vec![&mut x.low, &mut x.high],
                            Ways::Three => vec![&mut x.low, &mut x.mid_low, &mut x.mid_high, &mut x.high],
                        };
                        for (e, t) in edges.into_iter().zip(&types) {
                            e.ty = *t;
                        }
                        x.invert_low = true;
                        x.high_gain_db = -3.0;
                        x.low_gain_db = 2.0;
                        x.mid_gain_db = -1.5;
                        x.link_low = ch != 2;
                        if ways == Ways::Three {
                            x.mid_low.freq = 300.0;
                            x.mid_high.freq = 2500.0;
                        }
                        v.push(x);
                    }
                }
            }
        }
    }
    v
}

/// A Live edit of every tunable class A covers: corners, gains, and an edge type change that keeps
/// the section shape. (Polarity flips: [`polarity_flips_converge_after_the_transient`].)
fn retune(x: &Crossover) -> Crossover {
    let mut t = x.clone();
    for e in [&mut t.low, &mut t.mid_low, &mut t.mid_high, &mut t.high] {
        e.freq *= 1.3;
        e.ty = match e.ty {
            LinkwitzRiley24 => Butterworth24,
            Butterworth24 => Bessel24,
            Butterworth12 => Bessel12,
            Bessel12 => Butterworth12,
            Butterworth18 => Bessel18,
            Bessel18 => Butterworth18,
            other => other,
        };
    }
    t.low_gain_db -= 3.0;
    t.mid_gain_db += 2.0;
    t.high_gain_db += 1.0;
    t
}

/// A Live polarity flip of every band SigmaStudio's cell can invert.
fn flip(x: &Crossover) -> Crossover {
    let mut t = x.clone();
    t.invert_low = !t.invert_low;
    if t.ways == Ways::Three {
        t.invert_high = !t.invert_high;
    }
    t
}

/// Class A at 1, 2 and 8 channels, 2- and 3-way, SP and DP, several edge types, folded and
/// unfolded, across a mid-run Live edit.
#[test]
fn native_crossover_is_bit_identical_to_its_reference() {
    for x in configs() {
        class_a(&x, &retune(&x));
    }
}

/// Flipping a polarity mid-run: unfolded is class A throughout. Folded, the flip applies to the
/// whole input history at once, while SigmaStudio's band history still holds two samples of the old
/// polarity, so the outputs differ for a transient (a click either way). Once those samples have
/// left the filter the two run the same linear filter on the same input, differing only in their
/// rounding history: double-precision sections return to the same words; single precision can keep
/// a small limit cycle (its stored word is its only state), within the same quantisation bound as
/// [`class_b_bound`] (`Σₖ ‖gₖ‖₁`: each store's rounding error, in (−1, 0] LSB on both sides, so
/// differing by less than 1 LSB, filtered by `gₖ`).
#[test]
fn polarity_flips_converge_after_the_transient() {
    for x in configs().into_iter().filter(|x| x.channels <= 2) {
        let what = x.structure_key();
        let t = flip(&x);
        let (ic, ic2) = (xo_ic(&x, 0).0, xo_ic(&t, 0).0);
        let (a, a2) = (compile(&ic, &what), compile(&ic2, &what));
        let (b, b2) = (compile(&lowered(&ic), &what), compile(&lowered(&ic2), &what));
        let (mut last_diff, mut tail) = (0, 0i64);
        side_by_side(&what, (&a, &a2), (&b, &b2), x.channels as usize, 4800, |k, oa, ob| {
            if k < 4800 || !x.fold {
                assert_eq!(oa, ob, "{what}: sample {k}");
            } else if oa != ob {
                last_diff = k;
                if k >= 4800 + 2400 {
                    tail = tail.max(oa.iter().zip(ob).map(|(p, q)| (p - q).abs()).max().unwrap());
                }
            }
        });
        println!(
            "{what}: last difference {} samples after the flip, {tail} LSB after 50 ms",
            last_diff.saturating_sub(4800)
        );
        if tail == 0 {
            continue;
        }
        if x.precision == Precision::Double {
            assert!(last_diff < 4800 + 2400, "{what}: still differs {} samples later", last_diff - 4800);
        }
        let bound = (0..x.band_count()).map(|b| class_b_bound(&t, b)).fold(0.0, f64::max);
        assert!(tail as f64 <= bound, "{what}: {tail} LSB after 50 ms (bound {bound:.1})");
    }
}

/// One channel unfolded is SigmaStudio's mono cell word for word (program and parameter RAM).
#[test]
fn unfolded_mono_is_the_sigmastudio_cell() {
    for x in configs().into_iter().filter(|x| x.channels == 1 && !x.fold) {
        let ic = xo_ic(&x, 0).0;
        let (n, r) = (compile_ic(&ic).unwrap(), compile_ic(&lowered(&ic)).unwrap());
        assert_eq!(n.program, r.program, "{}", x.structure_key());
        assert_eq!(n.params, r.params, "{}", x.structure_key());
    }
}

/// ℓ1 norm of the impulse response of `cascade` (TF form), optionally after a pure feedback
/// `1/A(z)` of `fb`, summed over `len` samples.
fn l1(fb: Option<&Biquad>, cascade: &[Biquad], len: usize) -> f64 {
    let mut stages: Vec<Biquad> = Vec::new();
    if let Some(s) = fb {
        stages.push(Biquad { b0: 1.0, b1: 0.0, b2: 0.0, ..*s });
    }
    stages.extend_from_slice(cascade);
    let mut state = vec![[0.0f64; 4]; stages.len()];
    let mut sum = 0.0;
    for n in 0..len {
        let mut v = if n == 0 { 1.0 } else { 0.0 };
        for (s, z) in stages.iter().zip(&mut state) {
            let y = s.b0 * v + s.b1 * z[0] + s.b2 * z[1] - s.a1 * z[2] - s.a2 * z[3];
            *z = [v, z[0], y, z[2]];
            v = y;
        }
        sum += v.abs();
    }
    sum
}

/// The class B bound, in LSBs, for band `band` inverted at its input instead of its output.
///
/// Derivation: the core's products and sums are exact and a store floors, so negating the band's
/// input negates every accumulator, and each store then rounds the other way (`⌊−s⌋ = −⌈s⌉`):
/// section `k` contributes an error `δₖ` with `|δₖ| < 1` LSB at its stored output. Everything
/// between the stores is linear and exact, so the band output differs by `Σₖ gₖ * δₖ`, where `gₖ`
/// is the response from section `k`'s store to the band output:
///
/// - single precision: the stored word feeds back, so `gₖ = (1/Aₖ) · Πⱼ>ₖ Hⱼ`;
/// - double precision: the store's remainder is kept in the low word and fed back with the high
///   word, so the section's own state stays exactly negated and `gₖ = Πⱼ>ₖ Hⱼ` (the next sections
///   read the high word). The low-word products are floored once more by `accum0_shiftright23`,
///   an error below 2⁻²³ LSB per sample that does recirculate: `2⁻²³ · ‖(1/Aₖ) · Πⱼ>ₖ Hⱼ‖₁`.
///
/// Bound = `Σₖ ‖gₖ‖₁` (+1 LSB for the final `EQ1940Invert` of the reference saturating, which
/// these signals don't reach, kept as slack).
fn class_b_bound(x: &Crossover, band: usize) -> f64 {
    let bands = x.design().bands();
    let secs = &bands[band];
    let len = 1 << 16;
    let mut bound = 1.0;
    for k in 0..secs.len() {
        let rest = &secs[k + 1..];
        bound += match x.precision {
            Precision::Single => l1(Some(&secs[k]), rest, len),
            Precision::Double => l1(None, rest, len) + l1(Some(&secs[k]), rest, len) / (1u64 << 23) as f64,
        };
    }
    bound
}

/// Class B: an inverted MID band (3-way) or HIGH band (2-way), which SigmaStudio inverts with an
/// `EQ1940Invert` after the band, stays within [`class_b_bound`]; every other output is class A.
#[test]
fn inverted_extra_bands_stay_within_the_derived_bound() {
    let mut cases = Vec::new();
    for precision in [Precision::Single, Precision::Double] {
        for ch in [1u16, 2] {
            let mut two = Crossover { precision, invert_high: true, ..Crossover::two_way(ch) };
            two.low.ty = LinkwitzRiley12;
            two.high.ty = LinkwitzRiley12;
            cases.push((two.clone(), 1));
            two.low.ty = LinkwitzRiley48;
            two.high.ty = LinkwitzRiley48;
            two.low.freq = 120.0;
            cases.push((two, 1));
            let mut three = Crossover { precision, invert_mid: true, ..Crossover::three_way(ch) };
            three.mid_low.ty = Butterworth18;
            cases.push((three, 1));
        }
    }
    for (x, band) in cases {
        let what = x.structure_key();
        let nb = x.band_count();
        let bound = class_b_bound(&x, band);
        // Retune: corners and gains move, the inversion stays.
        let mut t = x.clone();
        t.low.freq *= 1.2;
        t.high.freq *= 1.2;
        t.mid_gain_db = 2.0;
        t.high_gain_db = -2.0;
        let (ic, ic2) = (xo_ic(&x, 0).0, xo_ic(&t, 0).0);
        let (a, a2) = (compile(&ic, &what), compile(&ic2, &what));
        let (b, b2) = (compile(&lowered(&ic), &what), compile(&lowered(&ic2), &what));
        let mut worst = 0i64;
        let mut differs = false;
        side_by_side(&what, (&a, &a2), (&b, &b2), x.channels as usize, 2400, |k, oa, ob| {
            for (o, &d) in DIGOUTS.iter().enumerate().take(x.channels as usize * nb) {
                let d = d as usize;
                if o % nb == band {
                    worst = worst.max((oa[d] - ob[d]).abs());
                    differs |= oa[d] != ob[d];
                } else {
                    assert_eq!(oa[d], ob[d], "{what}: output {o}, sample {k}");
                }
            }
        });
        let bound_t = class_b_bound(&t, band);
        println!("{what}: inverted band {band}: worst {worst} LSB, bound {:.2} LSB", bound.max(bound_t));
        assert!(worst as f64 <= bound.max(bound_t), "{what}: {worst} > {bound} LSB");
        assert!(differs, "{what}: expected rounding differences (else class A)");
        // Unfolded, the block emits the same EQ1940Invert code: class A.
        let u = Crossover { fold: false, ..x.clone() };
        let ut = Crossover { fold: false, ..t.clone() };
        class_a(&u, &ut);
    }
}

/// A folded MID / 2-way HIGH inversion is a parameter write; unfolded (SigmaStudio's code) it adds
/// an `EQ1940Invert` stage, so it is structural there.
#[test]
fn extra_inversions_are_tunable_only_when_folded() {
    for fold in [true, false] {
        for x in [Crossover { fold, ..Crossover::two_way(2) }, Crossover { fold, ..Crossover::three_way(2) }]
        {
            let mut t = x.clone();
            t.invert_high = x.ways == Ways::Two;
            t.invert_mid = x.ways == Ways::Three;
            let (p, q) = (compile_ic(&xo_ic(&x, 0).0).unwrap(), compile_ic(&xo_ic(&t, 0).0).unwrap());
            assert_eq!(q.same_layout(&p), fold, "{}", x.structure_key());
            assert_eq!(x.structure_key() == t.structure_key(), fold);
        }
    }
}

/// RMS gain (dB) of `cell`'s output `out` (by channel then band) for a sine at `freq`, measured in
/// the simulator; `sum` adds every band of channel 0 instead.
fn measured_db(x: &Crossover, freq: f64, out: Option<usize>) -> f64 {
    let p = compile_ic(&xo_ic(x, 0).0).unwrap();
    let mut sim = Sim::new(&p);
    let amp = 0.125 * (1 << 23) as f64;
    let w = 2.0 * std::f64::consts::PI * freq / FS_DEFAULT;
    let period = FS_DEFAULT / freq;
    let settle = 24_000;
    let len = (period * (9600.0 / period).ceil()).round() as usize;
    let res = sim.run(settle + len, |n| vec![(amp * (w * n as f64).sin()).round() as i64]);
    let (mut si, mut so) = (0.0, 0.0);
    for (n, o) in res.iter().enumerate().skip(settle) {
        let s = amp * (w * n as f64).sin();
        si += s * s;
        let y: f64 = match out {
            Some(k) => o[DIGOUTS[k] as usize] as f64,
            None => (0..x.band_count()).map(|b| o[DIGOUTS[b] as usize] as f64).sum(),
        };
        so += y * y;
    }
    10.0 * (so / si).log10()
}

/// Designed responses in the simulator: Linkwitz-Riley bands are −6 dB at the corner and sum flat
/// (LR12 with the HIGH band inverted, folded into its coefficients), Butterworth bands −3 dB, in
/// single and double precision.
#[test]
fn designed_responses_hold_in_the_simulator() {
    for precision in [Precision::Single, Precision::Double] {
        let lr = |ty, fc: f64, inv: bool| {
            let mut x = Crossover { precision, channels: 1, invert_high: inv, ..Crossover::two_way(1) };
            x.low = filter::CrossoverEdge::new(ty, fc);
            x.high = x.low;
            x
        };
        for (x, corner_db) in [
            (lr(LinkwitzRiley24, 1000.0, false), -6.0206),
            (lr(LinkwitzRiley48, 2000.0, false), -6.0206),
            (lr(LinkwitzRiley12, 1500.0, true), -6.0206),
            (lr(Butterworth12, 1000.0, false), -3.0103),
        ] {
            let fc = x.low.freq;
            for band in 0..2 {
                let got = measured_db(&x, fc, Some(band));
                assert!((got - corner_db).abs() < 0.05, "{:?} band {band} at fc: {got:.3} dB", x.low.ty);
            }
            if x.low.ty != Butterworth12 {
                for f in [100.0, fc / 2.0, fc, fc * 2.0, 10_000.0] {
                    let got = measured_db(&x, f, None);
                    assert!(got.abs() < 0.05, "{:?} sum at {f} Hz: {got:.3} dB", x.low.ty);
                }
            }
        }
        // 3-way bands pass in their own range.
        let x = Crossover { precision, ..Crossover::three_way(1) };
        assert!(measured_db(&x, 40.0, Some(0)).abs() < 0.1);
        assert!(measured_db(&x, 900.0, Some(1)).abs() < 0.5);
        assert!(measured_db(&x, 15_000.0, Some(2)).abs() < 0.1);
        let stop = measured_db(&x, 15_000.0, Some(0));
        println!("{precision:?} 3-way LOW band at 15 kHz: {stop:.1} dB");
        // Single precision's 250 Hz sections have a higher noise floor (their rounding recirculates).
        assert!(stop < if precision == Precision::Double { -60.0 } else { -40.0 });
    }
}

/// One coefficient set for N channels (the reference needs one per channel); folding drops the
/// polarity words.
#[test]
fn channels_share_one_coefficient_set() {
    for x in configs() {
        let ic = xo_ic(&x, 0).0;
        let p = compile_ic(&ic).unwrap();
        let one = x.design().coeff_layout(None).len();
        let want = if x.fold { one - (x.band_count() - 1) } else { one };
        assert_eq!(p.params.len(), want, "{}", x.structure_key());
        let r = compile_ic(&lowered(&ic)).unwrap();
        assert_eq!(r.params.len(), one * x.channels as usize, "{}", x.structure_key());
    }
}

/// Tunables (corners, gains, polarity, same-shape type changes, links) keep the layout and touch
/// only this block's words; section-shape changes and the structural settings change it. Equal
/// structure keys ⇔ same layout.
#[test]
fn tunables_keep_the_layout_and_shapes_are_structural() {
    let design = |x: &Crossover| {
        let (mut ic, cell) = xo_ic(x, 0);
        // Another block after it, so the parameter words of other cells are there to be left alone.
        let other = ic.add_native(NativeBlock::Crossover(Crossover::two_way(1)));
        ic.connect(PinRef { cell, pin: x.channels + 1 }, PinRef { cell: other, pin: 1 });
        compile_ic(&ic).unwrap()
    };
    let base = Crossover::three_way(2);
    let with = |f: &dyn Fn(&mut Crossover)| {
        let mut x = base.clone();
        f(&mut x);
        x
    };
    let variants = vec![
        base.clone(),
        with(&|x| x.channels = 1),
        with(&|x| x.ways = Ways::Two),
        with(&|x| x.precision = Precision::Single),
        with(&|x| x.fold = false),
        with(&|x| x.low.ty = LinkwitzRiley48),   // 2 → 4 sections
        with(&|x| x.low.ty = LinkwitzRiley12),   // 2 → 2 first-order sections
        with(&|x| x.high.ty = Butterworth12),    // 2 → 1 section
        with(&|x| x.mid_low.ty = Butterworth18), // a first-order second section
    ];
    let progs: Vec<CompiledProgram> = variants.iter().map(design).collect();
    for (x, p) in variants.iter().zip(&progs) {
        for (y, q) in variants.iter().zip(&progs) {
            assert_eq!(x.structure_key() == y.structure_key(), p.same_layout(q), "{x:?} vs {y:?}");
        }
        let mut edits = vec![retune(x)];
        let mut t = x.clone();
        t.invert_mid = !t.invert_mid;
        t.invert_high = !t.invert_high;
        if x.fold {
            edits.push(t);
        }
        let mut t = x.clone();
        t.link_low = !t.link_low;
        t.link_high = !t.link_high;
        t.mid_low.freq = 410.0;
        t.mid_high.freq = 2200.0;
        edits.push(t);
        let mine: Vec<u16> =
            p.spi_map.iter().filter(|(n, _)| n.starts_with("Crossover1_")).map(|e| e.1).collect();
        for t in edits {
            assert_eq!(t.structure_key(), x.structure_key());
            let q = design(&t);
            assert!(q.same_layout(p), "{}", x.structure_key());
            let diff = q.param_diff(p);
            assert!(!diff.is_empty(), "{}", x.structure_key());
            assert!(diff.iter().all(|(a, _)| mine.contains(a)), "{}: {diff:?}", x.structure_key());
        }
    }
    // Every type's shape key: equal shapes compile to the same layout.
    for a in CrossoverType::ALL {
        for b in CrossoverType::ALL {
            let (x, y) = (with(&|x| x.high.ty = a), with(&|x| x.high.ty = b));
            let same =
                compile_ic(&xo_ic(&x, 0).0).unwrap().same_layout(&compile_ic(&xo_ic(&y, 0).0).unwrap());
            assert_eq!(section_shape(a) == section_shape(b), same, "{a:?} vs {b:?}");
        }
    }
}

/// The `spi_map` names are an API: `Crossover{ord}_{coeff}` with SigmaStudio's crossover
/// coefficient names; folded blocks have no polarity words.
#[test]
fn spi_map_names_are_stable() {
    let mut ic = Ic::new();
    let inp = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
    let mut a = Crossover::two_way(2);
    a.high.ty = Butterworth12;
    let b = Crossover { fold: false, channels: 1, ..Crossover::two_way(1) };
    let mut c = Crossover { fold: false, invert_mid: true, ..Crossover::three_way(1) };
    c.low.ty = Butterworth12;
    c.mid_low.ty = Butterworth12;
    c.mid_high.ty = LinkwitzRiley12;
    c.high.ty = Butterworth12;
    let ca = ic.add_native(NativeBlock::Crossover(a));
    let cb = ic.add_native(NativeBlock::Crossover(b));
    let cc = ic.add_native(NativeBlock::Crossover(c));
    ic.connect(PinRef { cell: inp, pin: 1 }, PinRef { cell: ca, pin: 1 });
    ic.connect(PinRef { cell: inp, pin: 2 }, PinRef { cell: ca, pin: 2 });
    ic.connect(PinRef { cell: ca, pin: 3 }, PinRef { cell: cb, pin: 1 });
    ic.connect(PinRef { cell: cb, pin: 2 }, PinRef { cell: cc, pin: 1 });
    let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
    ic.connect(PinRef { cell: cc, pin: 3 }, PinRef { cell: o, pin: 1 });
    let p = compile_ic(&ic).unwrap();
    let got: Vec<&str> = p.spi_map.iter().map(|(n, _)| n.as_str()).collect();
    let sec = |blk: &str, n: usize, fo: bool| {
        let mut v = vec![format!("{blk}_B0_{n}"), format!("{blk}_B1_{n}"), format!("{blk}_A1_{n}")];
        if !fo {
            v.extend([format!("{blk}_B2_{n}"), format!("{blk}_A2_{n}")]);
        }
        v
    };
    let mut want: Vec<String> = Vec::new();
    want.extend((0..2).flat_map(|n| sec("Crossover1", n, false)));
    want.extend(sec("Crossover1", 2, false));
    want.push("Crossover2_LowInvert".into());
    want.extend((0..4).flat_map(|n| sec("Crossover2", n, false)));
    want.extend(["Crossover3_LowInvert".to_string(), "Crossover3_HighInvert".to_string()]);
    want.extend(sec("Crossover3", 0, false));
    want.extend(sec("Crossover3", 1, false));
    want.extend(sec("Crossover3", 2, true));
    want.extend(sec("Crossover3", 3, true));
    want.extend(sec("Crossover3", 4, false));
    want.push("Crossover3_MidInvert".into());
    assert_eq!(got, want);
    let addrs: Vec<u16> = p.spi_map.iter().map(|e| e.1).collect();
    assert_eq!(addrs, (0..got.len() as u16).collect::<Vec<u16>>());
}

/// Settings survive JSON and MessagePack round trips; missing fields take defaults, unknown ones
/// are ignored.
#[test]
fn settings_round_trip_and_tolerate_other_versions() {
    for x in configs().into_iter().step_by(7) {
        let block = NativeBlock::Crossover(x);
        let json = serde_json::to_string(&block).unwrap();
        assert_eq!(serde_json::from_str::<NativeBlock>(&json).unwrap(), block);
        let mp = rmp_serde::to_vec_named(&block).unwrap();
        assert_eq!(rmp_serde::from_slice::<NativeBlock>(&mp).unwrap(), block);
    }
    let (ic, cell) = xo_ic(&configs()[5], 0);
    let back: Ic = rmp_serde::from_slice(&rmp_serde::to_vec_named(&ic).unwrap()).unwrap();
    assert_eq!(compile_ic(&back).unwrap().program, compile_ic(&ic).unwrap().program);
    assert_eq!(back.cell(cell).unwrap().native, ic.cell(cell).unwrap().native);

    let newer: NativeBlock = serde_json::from_str(
        r#"{"Crossover": {"channels": 4, "ways": "Three", "low": {"ty": "Bessel24", "freq": 90.0}, "z": 1}}"#,
    )
    .unwrap();
    let want = Crossover {
        channels: 4,
        ways: Ways::Three,
        low: filter::CrossoverEdge::new(Bessel24, 90.0),
        ..Crossover::default()
    };
    assert_eq!(newer, NativeBlock::Crossover(want));
    assert_eq!(
        serde_json::from_str::<NativeBlock>(r#"{"Crossover": {}}"#).unwrap(),
        NativeBlock::Crossover(Crossover::default())
    );
    assert_eq!(Crossover::default().channels, 2, "a speaker is split in pairs");
}

/// Compatible mode compiles exactly the hand-built SigmaStudio design: one mono crossover per
/// channel, an `EQ1940Invert` after an inverted MID band.
#[test]
fn compatible_mode_lowers_to_sigmastudio_cells() {
    let x = Crossover { invert_mid: true, invert_low: true, ..Crossover::three_way(2) };
    let (ic, cell) = xo_ic(&x, 0);
    let (compat, _) = optimise::compile(&ic, CompilerMode::Compatible).unwrap();

    let mut hand = Ic::new();
    let inp = hand.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
    let mut outs = Vec::new();
    let mut nets = Vec::new();
    for ch in 0..2u16 {
        let xo = hand.add_crossover("CrossoverFilter3WayAlgDP", x.design());
        nets.push((PinRef { cell: inp, pin: ch + 1 }, PinRef { cell: xo, pin: 1 }));
        outs.push(PinRef { cell: xo, pin: 2 });
        let inv = hand.add("EQ1940Invert", vec![-1.0]);
        nets.push((PinRef { cell: xo, pin: 3 }, PinRef { cell: inv, pin: 1 }));
        outs.push(PinRef { cell: inv, pin: 2 });
        outs.push(PinRef { cell: xo, pin: 4 });
    }
    for (k, from) in outs.into_iter().enumerate() {
        let o = hand.add_boundary("ICSigma100Out", Boundary::Out { digout: DIGOUTS[k] });
        nets.insert(k, (from, PinRef { cell: o, pin: 1 }));
    }
    for (from, to) in nets {
        hand.connect(from, to);
    }
    let hand = compile_ic(&hand).unwrap();
    assert_eq!(compat.program, hand.program);
    assert_eq!(compat.params, hand.params);
    assert_eq!(compat.spi_map, hand.spi_map);
    let low = lowered(&ic);
    assert_eq!(low.cell(cell).unwrap().cell_type, "CrossoverFilter3WayAlgDP");
    let classes: Vec<&str> =
        low.cells.iter().filter(|c| c.boundary.is_none()).map(|c| c.cell_type.as_str()).collect();
    assert_eq!(
        classes,
        ["CrossoverFilter3WayAlgDP", "EQ1940Invert", "CrossoverFilter3WayAlgDP", "EQ1940Invert"]
    );
    let (opt, _) = optimise::compile(&ic, CompilerMode::Optimised).unwrap();
    assert_eq!(opt.program, compile_ic(&ic).unwrap().program);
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

/// Cost ratchet: never more than the SigmaStudio cells; folded saves 3 instructions per band and
/// channel, and more than one channel shares the coefficients.
#[test]
fn native_crossover_costs_no_more_than_its_reference() {
    for x in configs() {
        let (ic, cell) = xo_ic(&x, 0);
        let (n, r) = costs(&ic, cell);
        let key = x.structure_key();
        println!("{key}: native {n:?} vs reference {r:?} (instructions, data, parameters)");
        assert!(n.0 <= r.0 && n.1 <= r.1 && n.2 <= r.2, "{key}: {n:?} > {r:?}");
        let taps = 3 * (x.band_count() * x.channels as usize) as u16;
        if x.fold {
            assert_eq!(n.0 + taps, r.0, "{key}");
            assert!(n.1 < r.1, "{key}");
        } else {
            assert_eq!(n.0, r.0, "{key}");
        }
        if x.channels > 1 {
            assert!(n.2 < r.2, "{key}");
        }
    }
}

/// Presets, the registry and the editor-facing lookups.
#[test]
fn presets_and_support_lookups() {
    let labels: Vec<&str> = native::PRESETS.iter().map(|p| p.label).collect();
    assert!(labels.contains(&"Crossover 2-way") && labels.contains(&"Crossover 3-way"));
    let three = native::PRESETS.iter().find(|p| p.label == "Crossover 3-way").map(|p| (p.build)(2)).unwrap();
    let NativeBlock::Crossover(t) = &three else { panic!() };
    assert_eq!((t.channels, t.ways, t.fold), (2, Ways::Three, true));
    assert_eq!(t.pins().1, ["Low 1", "Mid 1", "High 1", "Low 2", "Mid 2", "High 2"]);
    assert_eq!(Crossover::two_way(1).pins(), (vec!["Input".to_string()], vec!["Low".into(), "High".into()]));
    assert!(sigma100::support::cell_status("Native.Crossover").is_ok());
    for n in [1u16, 2, 8] {
        assert_eq!(sigma100::support::pin_counts("Native.Crossover", n), (n as usize, 2 * n as usize));
    }
    // Controls address declared coefficients.
    for x in configs() {
        let mut ic = Ic::new();
        let id = ic.add_native(NativeBlock::Crossover(x.clone()));
        let names = sigma100::compile::coeff_names(ic.cell(id).unwrap()).unwrap();
        assert_eq!(x.coeff_values().len(), names.len(), "{}", x.structure_key());
        for c in x.controls() {
            assert!(!c.coeffs.is_empty() && c.coeffs.iter().all(|&i| i < names.len()), "{}", c.label);
            assert!(c.hard_min <= c.min && c.max <= c.hard_max, "{}", c.label);
        }
    }
    // A SigmaStudio crossover cell's design converts as it is.
    let d = filter::Crossover { low_invert: true, ..filter::Crossover::two_way(Bessel24, 300.0, FS_DEFAULT) };
    let x = Crossover::from_design(&d, 3, Precision::Single);
    assert_eq!(x.design(), d);
}
