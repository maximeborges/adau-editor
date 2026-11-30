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
use sigma100::native::crossover::{section_shape, Crossover, Split};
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

/// Every edge, by split (low-pass, then high-pass): LOW, [MID high-pass, MID low-pass,] HIGH.
fn edges(x: &mut Crossover) -> Vec<&mut filter::CrossoverEdge> {
    x.splits.iter_mut().flat_map(|s| [&mut s.low_pass, &mut s.high_pass]).collect()
}

/// The HIGH band's high-pass edge.
fn high(x: &mut Crossover) -> &mut filter::CrossoverEdge {
    &mut x.splits.last_mut().unwrap().high_pass
}

/// Whether `x` is a 3-way.
fn three(x: &Crossover) -> bool {
    x.ways() == 3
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
                        for (e, t) in edges(&mut x).into_iter().zip(&types) {
                            e.ty = *t;
                        }
                        x.bands[0].invert = true;
                        x.bands.last_mut().unwrap().gain_db = -3.0;
                        x.bands[0].gain_db = 2.0;
                        x.splits[0].linked = ch != 2;
                        if ways == Ways::Three {
                            x.bands[1].gain_db = -1.5;
                            x.splits[0].high_pass.freq = 300.0;
                            x.splits[1].low_pass.freq = 2500.0;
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
    for e in edges(&mut t) {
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
    t.bands[0].gain_db -= 3.0;
    if three(x) {
        t.bands[1].gain_db += 2.0;
    }
    t.bands.last_mut().unwrap().gain_db += 1.0;
    t
}

/// A Live polarity flip of every band SigmaStudio's cell can invert.
fn flip(x: &Crossover) -> Crossover {
    let mut t = x.clone();
    t.bands[0].invert = !t.bands[0].invert;
    if three(x) {
        t.bands[2].invert = !t.bands[2].invert;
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
    let bands = x.design().unwrap().bands();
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
            let mut two = Crossover { precision, ..Crossover::two_way(ch) };
            two.bands[1].invert = true;
            two.splits[0].low_pass.ty = LinkwitzRiley12;
            two.splits[0].high_pass.ty = LinkwitzRiley12;
            cases.push((two.clone(), 1));
            two.splits[0].low_pass.ty = LinkwitzRiley48;
            two.splits[0].high_pass.ty = LinkwitzRiley48;
            two.splits[0].low_pass.freq = 120.0;
            cases.push((two, 1));
            let mut three = Crossover { precision, ..Crossover::three_way(ch) };
            three.bands[1].invert = true;
            three.splits[0].high_pass.ty = Butterworth18;
            cases.push((three, 1));
        }
    }
    for (x, band) in cases {
        let what = x.structure_key();
        let nb = x.band_count();
        let bound = class_b_bound(&x, band);
        // Retune: corners and gains move, the inversion stays.
        let mut t = x.clone();
        t.splits[0].low_pass.freq *= 1.2;
        high(&mut t).freq *= 1.2;
        if three(&x) {
            t.bands[1].gain_db = 2.0;
        }
        t.bands.last_mut().unwrap().gain_db = -2.0;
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
            // The MID band (3-way) or the HIGH band (2-way).
            t.bands[1].invert = true;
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
            let mut x = Crossover { precision, channels: 1, ..Crossover::two_way(1) };
            x.bands[1].invert = inv;
            x.splits[0].low_pass = filter::CrossoverEdge::new(ty, fc);
            x.splits[0].high_pass = x.splits[0].low_pass;
            x
        };
        for (x, corner_db) in [
            (lr(LinkwitzRiley24, 1000.0, false), -6.0206),
            (lr(LinkwitzRiley48, 2000.0, false), -6.0206),
            (lr(LinkwitzRiley12, 1500.0, true), -6.0206),
            (lr(Butterworth12, 1000.0, false), -3.0103),
        ] {
            let low = x.splits[0].low_pass;
            let fc = low.freq;
            for band in 0..2 {
                let got = measured_db(&x, fc, Some(band));
                assert!((got - corner_db).abs() < 0.05, "{:?} band {band} at fc: {got:.3} dB", low.ty);
            }
            if low.ty != Butterworth12 {
                for f in [100.0, fc / 2.0, fc, fc * 2.0, 10_000.0] {
                    let got = measured_db(&x, f, None);
                    assert!(got.abs() < 0.05, "{:?} sum at {f} Hz: {got:.3} dB", low.ty);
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
        let one = x.design().unwrap().coeff_layout(None).len();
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
        with(&|x| x.set_ways(2)),
        with(&|x| x.precision = Precision::Single),
        with(&|x| x.fold = false),
        with(&|x| x.splits[0].low_pass.ty = LinkwitzRiley48), // 2 → 4 sections
        with(&|x| x.splits[0].low_pass.ty = LinkwitzRiley12), // 2 → 2 first-order sections
        with(&|x| high(x).ty = Butterworth12),                // 2 → 1 section
        with(&|x| x.splits[0].high_pass.ty = Butterworth18),  // a first-order second section
    ];
    let progs: Vec<CompiledProgram> = variants.iter().map(design).collect();
    for (x, p) in variants.iter().zip(&progs) {
        for (y, q) in variants.iter().zip(&progs) {
            assert_eq!(x.structure_key() == y.structure_key(), p.same_layout(q), "{x:?} vs {y:?}");
        }
        let mut edits = vec![retune(x)];
        let mut t = x.clone();
        for b in &mut t.bands[1..] {
            b.invert = !b.invert;
        }
        if x.fold {
            edits.push(t);
        }
        let mut t = x.clone();
        for s in &mut t.splits {
            s.linked = !s.linked;
        }
        t.splits[0].high_pass.freq = 410.0;
        if three(x) {
            t.splits[1].low_pass.freq = 2200.0;
        }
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
            let (x, y) = (with(&|x| high(x).ty = a), with(&|x| high(x).ty = b));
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
    high(&mut a).ty = Butterworth12;
    let b = Crossover { fold: false, channels: 1, ..Crossover::two_way(1) };
    let mut c = Crossover { fold: false, ..Crossover::three_way(1) };
    c.bands[1].invert = true;
    c.splits[0].low_pass.ty = Butterworth12;
    c.splits[0].high_pass.ty = Butterworth12;
    c.splits[1].low_pass.ty = LinkwitzRiley12;
    c.splits[1].high_pass.ty = Butterworth12;
    // A 4-way: sections numbered on across its bands (Mid A: 2..=5, its low-pass Butterworth 18).
    let mut d = Crossover::with_ways(1, 4);
    d.splits[1].low_pass.ty = Butterworth18;
    let ca = ic.add_native(NativeBlock::Crossover(a));
    let cb = ic.add_native(NativeBlock::Crossover(b));
    let cc = ic.add_native(NativeBlock::Crossover(c));
    let cd = ic.add_native(NativeBlock::Crossover(d));
    ic.connect(PinRef { cell: cc, pin: 4 }, PinRef { cell: cd, pin: 1 });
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
    want.extend((0..5).flat_map(|n| sec("Crossover4", n, false)));
    want.extend(sec("Crossover4", 5, true));
    want.extend((6..12).flat_map(|n| sec("Crossover4", n, false)));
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
    // A 3-way saved before N-way crossovers, its other fields at that version's defaults (MID
    // edges at 250 Hz / 3 kHz, HIGH at 800 Hz, Low-Mid linked: the MID high-pass follows LOW).
    let lr = |f| filter::CrossoverEdge::new(LinkwitzRiley24, f);
    let want = Crossover {
        channels: 4,
        splits: vec![
            Split { low_pass: filter::CrossoverEdge::new(Bessel24, 90.0), high_pass: lr(90.0), linked: true },
            Split { low_pass: lr(3000.0), high_pass: lr(800.0), linked: false },
        ],
        bands: vec![Default::default(); 3],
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
    let mut x = Crossover::three_way(2);
    x.bands[0].invert = true;
    x.bands[1].invert = true;
    let (ic, cell) = xo_ic(&x, 0);
    let (compat, _) = optimise::compile(&ic, CompilerMode::Compatible).unwrap();

    let mut hand = Ic::new();
    let inp = hand.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
    let mut outs = Vec::new();
    let mut nets = Vec::new();
    for ch in 0..2u16 {
        let xo = hand.add_crossover("CrossoverFilter3WayAlgDP", x.design().unwrap());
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
    assert_eq!(labels.iter().filter(|l| l.starts_with("Crossover")).collect::<Vec<_>>(), [&"Crossover"]);
    let preset = native::PRESETS.iter().find(|p| p.label == "Crossover").map(|p| (p.build)(2)).unwrap();
    assert_eq!(preset, NativeBlock::Crossover(Crossover::two_way(2)));
    let t = Crossover::three_way(2);
    assert_eq!((t.channels, t.ways(), t.fold), (2, 3, true));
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
    assert_eq!(x.design(), Some(d));
}

// ---- More than 3 ways (class C: no SigmaStudio cell) ----

/// A complex number (re, im).
#[derive(Clone, Copy, Debug, PartialEq)]
struct C(f64, f64);

impl C {
    fn mul(self, o: C) -> C {
        C(self.0 * o.0 - self.1 * o.1, self.0 * o.1 + self.1 * o.0)
    }
    fn add(self, o: C) -> C {
        C(self.0 + o.0, self.1 + o.1)
    }
    fn db(self) -> f64 {
        10.0 * (self.0 * self.0 + self.1 * self.1).log10()
    }
}

/// `cascade` with its coefficients as the core holds them (5.23, rounded).
fn quantised(cascade: &[Biquad]) -> Vec<Biquad> {
    let q = |v: f64| (v * (1 << 23) as f64).round() / (1 << 23) as f64;
    cascade
        .iter()
        .map(|s| Biquad { b0: q(s.b0), b1: q(s.b1), b2: q(s.b2), a1: q(s.a1), a2: q(s.a2) })
        .collect()
}

/// Response of a cascade (TF form) at `freq`.
fn response(cascade: &[Biquad], freq: f64) -> C {
    let w = 2.0 * std::f64::consts::PI * freq / FS_DEFAULT;
    let z1 = C(w.cos(), -w.sin()); // z⁻¹
    let z2 = z1.mul(z1);
    cascade.iter().fold(C(1.0, 0.0), |acc, s| {
        let num = C(s.b0, 0.0).add(z1.mul(C(s.b1, 0.0))).add(z2.mul(C(s.b2, 0.0)));
        let den = C(1.0, 0.0).add(z1.mul(C(s.a1, 0.0))).add(z2.mul(C(s.a2, 0.0)));
        let d = den.0 * den.0 + den.1 * den.1;
        acc.mul(C((num.0 * den.0 + num.1 * den.1) / d, (num.1 * den.0 - num.0 * den.1) / d))
    })
}

/// Every output's complex gain (by channel, then band; the first 12) for a sine at `freq` fed to
/// every channel, measured in the simulator by a least-squares sine / cosine fit after settling.
fn measured(p: &CompiledProgram, channels: usize, outputs: usize, freq: f64) -> Vec<C> {
    let mut sim = Sim::new(p);
    let amp = 0.125 * (1 << 23) as f64;
    let w = 2.0 * std::f64::consts::PI * freq / FS_DEFAULT;
    let (settle, len) = (24_000, 9_600);
    let res = sim.run(settle + len, |n| vec![(amp * (w * n as f64).sin()).round() as i64; channels]);
    let (mut ss, mut cc, mut sc) = (0.0, 0.0, 0.0);
    let mut proj = vec![(0.0, 0.0); outputs];
    for (n, o) in res.iter().enumerate().skip(settle) {
        let (s, c) = ((w * n as f64).sin(), (w * n as f64).cos());
        (ss, cc, sc) = (ss + s * s, cc + c * c, sc + s * c);
        for (k, p) in proj.iter_mut().enumerate() {
            let y = o[DIGOUTS[k] as usize] as f64;
            *p = (p.0 + y * s, p.1 + y * c);
        }
    }
    // y ≈ a·sin + b·cos = |H|·A·sin(wn + φ): H = (a + jb) / A.
    let det = ss * cc - sc * sc;
    proj.iter().map(|&(ps, pc)| C((ps * cc - pc * sc) / det / amp, (pc * ss - ps * sc) / det / amp)).collect()
}

/// The N-way configurations checked: 4 to [`crossover::MAX_WAYS`] ways, 1 and 2 channels, single
/// and double precision, Linkwitz-Riley 24 at the default corners.
fn n_way_configs() -> Vec<Crossover> {
    let mut v = Vec::new();
    for ways in 4..=sigma100::native::crossover::MAX_WAYS {
        for ch in [1u16, 2] {
            for precision in [Precision::Single, Precision::Double] {
                v.push(Crossover { precision, ..Crossover::with_ways(ch, ways) });
            }
        }
    }
    v
}

/// Class C for 4..=6 ways, in the simulator: every band follows its design in magnitude (within
/// 0.05 dB wherever it is above −40 dB, −30 dB in single precision) and the bands' sum follows the designed sum (magnitude and
/// phase, so within 0.05 dB), each Linkwitz-Riley split is −6 dB on both of its bands at the
/// corner, every band passes its own range and stops the others, and the channels are identical.
///
/// The sum is not flat: like SigmaStudio's 3-way, a middle band is only its own two edges and the
/// HIGH band only its high-pass, so near a corner the bands further away still add a little, in
/// another phase. The deviation from 0 dB is printed (plain, and with each band delayed by the
/// all-pass of the splits above it, which leaves the corners' own mismatch). The phase-aligned
/// layout sums flat: [`phase_aligned_bands_sum_flat`].
#[test]
fn n_way_crossovers_split_and_sum_as_designed() {
    for x in n_way_configs() {
        let what = x.structure_key();
        let (nb, ch) = (x.ways(), x.channels as usize);
        let p = compile(&xo_ic(&x, 0).0, &what);
        // The design as the core runs it (deep in a stop band, 5.23 coefficients move the response).
        let bands: Vec<Vec<Biquad>> = x.band_sections().iter().map(|b| quantised(b)).collect();
        let corners: Vec<f64> = x.splits.iter().map(|s| s.low_pass.freq).collect();
        // The all-pass of split j (Linkwitz-Riley: low-pass + high-pass).
        let allpass = |j: usize, f: f64| {
            let s =
                filter::crossover_sections(LinkwitzRiley24, filter::Pass::Low, corners[j], 0.0, FS_DEFAULT);
            let h =
                filter::crossover_sections(LinkwitzRiley24, filter::Pass::High, corners[j], 0.0, FS_DEFAULT);
            response(&s, f).add(response(&h, f))
        };
        // Band centres: geometric means of their corners, an octave and a half outside the outer ones.
        let centre = |b: usize| match b {
            0 => corners[0] / 2.8,
            b if b == nb - 1 => corners[nb - 2] * 2.8,
            b => (corners[b - 1] * corners[b]).sqrt(),
        };
        let mut freqs: Vec<f64> = corners.clone();
        freqs.extend((0..nb).map(centre));
        let (mut worst_raw, mut worst_aligned): (f64, f64) = (0.0, 0.0);
        for f in freqs {
            let h = measured(&p, ch, ch * nb, f);
            for c in 1..ch {
                assert_eq!(h[c * nb..(c + 1) * nb], h[..nb], "{what}: channel {c} at {f} Hz");
            }
            let db: Vec<f64> = h[..nb].iter().map(|c| c.db()).collect();
            for (b, &got) in db.iter().enumerate() {
                let want = response(&bands[b], f).db();
                // Single-precision sections are noisier deep in a stop band.
                if want > if x.precision == Precision::Double { -40.0 } else { -30.0 } {
                    assert!(
                        (got - want).abs() < 0.05,
                        "{what}: band {b} at {f} Hz: {got:.3} dB, designed {want:.3}"
                    );
                }
            }
            let mut aligned = C(0.0, 0.0);
            for (b, &hb) in h[..nb].iter().enumerate() {
                aligned = aligned.add((b + 1..nb - 1).fold(hb, |acc, j| acc.mul(allpass(j, f))));
            }
            worst_aligned = worst_aligned.max(aligned.db().abs());
            let sum = h[..nb].iter().fold(C(0.0, 0.0), |a, &c| a.add(c));
            let designed = bands.iter().fold(C(0.0, 0.0), |a, b| a.add(response(b, f)));
            let err = C(sum.0 - designed.0, sum.1 - designed.1);
            assert!(
                err.db() - designed.db() < -44.0,
                "{what}: sum at {f} Hz {:.3} dB, designed {:.3} dB",
                sum.db(),
                designed.db()
            );
            worst_raw = worst_raw.max(sum.db().abs());
            if let Some(j) = corners.iter().position(|&c| c == f) {
                for b in [j, j + 1] {
                    assert!(
                        (db[b] + 6.0206).abs() < 0.15,
                        "{what}: band {b} at its corner {f} Hz: {:.3} dB",
                        db[b]
                    );
                }
            } else {
                let k = (0..nb).find(|&b| centre(b) == f).unwrap();
                assert!(db[k] > -1.5, "{what}: band {k} at its centre {f:.0} Hz: {:.2} dB", db[k]);
                for (b, &d) in db.iter().enumerate().filter(|&(b, _)| b != k) {
                    let floor = if b.abs_diff(k) == 1 { -15.0 } else { -30.0 };
                    assert!(d < floor, "{what}: band {b} at band {k}'s centre {f:.0} Hz: {d:.1} dB");
                }
            }
        }
        println!("{what}: sum within {worst_raw:.2} dB of flat, {worst_aligned:.2} dB aligned");
    }
}

/// Past 3 ways the block is its own reference: Compatible mode compiles the same program.
#[test]
fn n_way_crossovers_compile_the_same_in_both_modes() {
    for x in n_way_configs() {
        let ic = xo_ic(&x, 0).0;
        let (compat, _) = optimise::compile(&ic, CompilerMode::Compatible).unwrap();
        let (opt, _) = optimise::compile(&ic, CompilerMode::Optimised).unwrap();
        assert_eq!(compat.program, opt.program, "{}", x.structure_key());
        assert_eq!(compat.params, opt.params, "{}", x.structure_key());
        let low = lowered(&ic);
        assert!(low.cells.iter().any(|c| c.cell_type == "Native.Crossover"), "{}", x.structure_key());
        // `fold` only chooses SigmaStudio's code, which a 4-way doesn't have.
        let unfolded = compile_ic(&xo_ic(&Crossover { fold: false, ..x.clone() }, 0).0).unwrap();
        assert_eq!(unfolded.program, compat.program, "{}", x.structure_key());
    }
}

/// Past 3 ways every tunable (corners, gains, every band's polarity, links, same-shape type
/// changes) keeps the layout and touches only the block's words; equal structure keys ⇔ same
/// layout across way counts, types and precisions.
#[test]
fn n_way_tunables_keep_the_layout() {
    let base = Crossover::with_ways(2, 5);
    let with = |f: &dyn Fn(&mut Crossover)| {
        let mut x = base.clone();
        f(&mut x);
        x
    };
    let variants = [
        base.clone(),
        with(&|x| x.set_ways(4)),
        with(&|x| x.set_ways(6)),
        with(&|x| x.set_ways(3)),
        with(&|x| x.precision = Precision::Single),
        with(&|x| x.splits[2].high_pass.ty = LinkwitzRiley48),
        with(&|x| x.splits[1].low_pass.ty = Butterworth18),
    ];
    let progs: Vec<CompiledProgram> = variants.iter().map(|x| compile_ic(&xo_ic(x, 0).0).unwrap()).collect();
    for (x, p) in variants.iter().zip(&progs) {
        for (y, q) in variants.iter().zip(&progs) {
            assert_eq!(x.structure_key() == y.structure_key(), p.same_layout(q), "{x:?} vs {y:?}");
        }
    }
    let mut edits = vec![retune(&base)];
    let mut t = base.clone();
    for b in &mut t.bands {
        b.invert = !b.invert;
    }
    edits.push(t);
    let mut t = base.clone();
    for s in &mut t.splits {
        s.linked = false;
        s.high_pass.freq *= 1.1;
    }
    edits.push(t);
    let p = &progs[0];
    for t in edits {
        assert_eq!(t.structure_key(), base.structure_key());
        let q = compile_ic(&xo_ic(&t, 0).0).unwrap();
        assert!(q.same_layout(p));
        assert!(!q.param_diff(p).is_empty());
    }
    // Every invert is a tunable setting past 3 ways.
    let s = base.settings();
    assert!(s.iter().filter(|s| s.label.ends_with("Invert")).all(|s| !s.structural && !s.coeffs.is_empty()));
}

/// Instructions per channel for every way count, both precisions, Linkwitz-Riley 24 and 48 (the
/// budget table in NATIVE.md), and a stereo 6-way with Linkwitz-Riley 48 everywhere still fits.
#[test]
fn n_way_instruction_budget() {
    for ty in [LinkwitzRiley24, LinkwitzRiley48] {
        for precision in [Precision::Single, Precision::Double] {
            let mut row = Vec::new();
            for ways in 2..=sigma100::native::crossover::MAX_WAYS {
                let mut x = Crossover { precision, ..Crossover::with_ways(1, ways) };
                for e in edges(&mut x) {
                    e.ty = ty;
                }
                let (ic, cell) = xo_ic(&x, 0);
                let p = compile_ic(&ic).unwrap();
                let c = p.cell_cost.iter().find(|c| c.cell == cell).unwrap();
                // Each extra way adds a split: its low-pass and high-pass edges, and one output store.
                let per_section = if precision == Precision::Double { 10 } else { 7 };
                let sections: usize = x.band_sections().iter().map(Vec::len).sum();
                assert_eq!(c.instructions as usize, sections * per_section + ways, "{}", x.structure_key());
                row.push(c.instructions);
            }
            println!("{ty:?} {precision:?}: instructions per channel for 2..=6 ways: {row:?}");
        }
    }
    let mut x = Crossover::with_ways(2, sigma100::native::crossover::MAX_WAYS);
    for e in edges(&mut x) {
        e.ty = LinkwitzRiley48;
    }
    compile(&xo_ic(&x, 0).0, "stereo 6-way LR48 DP");
}

/// Projects saved before N-way crossovers (`ways: "Two" | "Three"` with the fixed LOW / MID / HIGH
/// fields) load as the same crossover: the same program and parameters, links included.
#[test]
fn two_and_three_way_settings_from_older_files_load_unchanged() {
    let cases = [
        // Linked 2-way with a stale HIGH corner: the LOW corner leads.
        (
            r#"{"channels":2,"ways":"Two","precision":"Double","fold":true,
               "low":{"ty":"LinkwitzRiley24","freq":700.0},"high":{"ty":"Butterworth24","freq":5000.0},
               "low_gain_db":-2.0,"high_gain_db":1.5,"invert_low":false,"invert_high":true,
               "link_low":true,"link_high":false}"#,
            {
                let mut x = Crossover::two_way(2);
                x.splits[0].high_pass = filter::CrossoverEdge::new(Butterworth24, 700.0);
                x.splits[0].low_pass.freq = 700.0;
                x.bands[0].gain_db = -2.0;
                x.bands[1] = sigma100::native::crossover::Band { gain_db: 1.5, invert: true };
                x
            },
        ),
        // 3-way, Mid-High linked: the HIGH corner leads.
        (
            r#"{"channels":1,"ways":"Three","precision":"Single","fold":false,
               "low":{"ty":"LinkwitzRiley12","freq":200.0},"mid_low":{"ty":"LinkwitzRiley12","freq":260.0},
               "mid_high":{"ty":"Bessel18","freq":2000.0},"high":{"ty":"Butterworth18","freq":3500.0},
               "low_gain_db":0.5,"mid_gain_db":-1.0,"high_gain_db":2.0,
               "invert_low":true,"invert_mid":true,"invert_high":true,"link_low":false,"link_high":true}"#,
            {
                let mut x =
                    Crossover { precision: Precision::Single, fold: false, ..Crossover::three_way(1) };
                x.splits[0] = Split {
                    low_pass: filter::CrossoverEdge::new(LinkwitzRiley12, 200.0),
                    high_pass: filter::CrossoverEdge::new(LinkwitzRiley12, 260.0),
                    linked: false,
                };
                x.splits[1].low_pass = filter::CrossoverEdge::new(Bessel18, 3500.0);
                x.splits[1].high_pass = filter::CrossoverEdge::new(Butterworth18, 3500.0);
                for (b, g) in x.bands.iter_mut().zip([0.5, -1.0, 2.0]) {
                    *b = sigma100::native::crossover::Band { gain_db: g, invert: true };
                }
                x
            },
        ),
    ];
    for (json, want) in cases {
        let got: NativeBlock = serde_json::from_str(&format!(r#"{{"Crossover":{json}}}"#)).unwrap();
        assert_eq!(got, NativeBlock::Crossover(want.clone()));
        let (a, b) = (compile_ic(&xo_ic(&want, 0).0).unwrap(), {
            let NativeBlock::Crossover(g) = &got else { panic!() };
            compile_ic(&xo_ic(g, 0).0).unwrap()
        });
        assert_eq!((a.program, a.params), (b.program, b.params));
        // The old design (links applied as SigmaStudio's editor does) is the new one.
        let d = want.design().unwrap();
        if want.ways() == 2 {
            assert_eq!((d.low.freq, d.high.freq, d.high.ty), (700.0, 700.0, Butterworth24));
        } else {
            assert_eq!((d.mid_low.freq, d.mid_high.freq, d.high.freq), (260.0, 3500.0, 3500.0));
        }
        // Saved again in the current form, it reads back the same.
        let mp = rmp_serde::to_vec_named(&got).unwrap();
        assert_eq!(rmp_serde::from_slice::<NativeBlock>(&mp).unwrap(), got);
    }
}

// ---- Phase aligned (class C: no SigmaStudio equivalent) ----

/// Every output's complex response (by channel, then band; the first `outputs`) at each of
/// `freqs` (whole hertz), measured in the simulator with one multitone: a sine per frequency
/// (Schroeder phases, 0.08 each, so the sum stays below 1.0) on every channel, settled for half a
/// second, then one second of output. Over a whole second the tones are orthogonal to each other
/// and to a constant, so each output's DFT at a tone divided by the input's is the response there,
/// untouched by the other tones and by any DC offset the core's rounding leaves (single-precision
/// low-frequency sections hold one: a step or impulse can't be measured through them that way).
fn multitone(
    p: &CompiledProgram,
    channels: usize,
    outputs: usize,
    freqs: &[f64],
) -> Vec<Vec<filter::Complex>> {
    let k = freqs.len() as f64;
    let amp = 0.08 * (1 << 23) as f64;
    let phase: Vec<f64> =
        (0..freqs.len()).map(|i| -std::f64::consts::PI * (i * i.saturating_sub(1)) as f64 / k).collect();
    let (settle, len) = (24_000, FS_DEFAULT as usize);
    let x: Vec<i64> = (0..settle + len)
        .map(|n| {
            let t = n as f64 / FS_DEFAULT;
            let v: f64 = freqs
                .iter()
                .zip(&phase)
                .map(|(&f, &ph)| (2.0 * std::f64::consts::PI * f * t + ph).sin())
                .sum();
            (amp * v).round() as i64
        })
        .collect();
    let mut sim = Sim::new(p);
    let res = sim.run(settle + len, |n| vec![x[n]; channels]);
    freqs
        .iter()
        .map(|&f| {
            assert_eq!(f.fract(), 0.0, "{f} Hz: whole hertz only");
            let (mut xin, mut ys) = (filter::Complex::ZERO, vec![filter::Complex::ZERO; outputs]);
            for (n, o) in res.iter().enumerate().skip(settle) {
                let (s, c) = (2.0 * std::f64::consts::PI * f * n as f64 / FS_DEFAULT).sin_cos();
                let e = filter::Complex { re: c, im: -s };
                xin = xin + e * x[n] as f64;
                for (y, &d) in ys.iter_mut().zip(&DIGOUTS) {
                    *y = *y + e * o[d as usize] as f64;
                }
            }
            let d = xin.re * xin.re + xin.im * xin.im;
            ys.iter()
                .map(|y| filter::Complex {
                    re: (y.re * xin.re + y.im * xin.im) / d,
                    im: (y.im * xin.re - y.re * xin.im) / d,
                })
                .collect()
        })
        .collect::<Vec<Vec<_>>>()
        .into_iter()
        .fold(vec![Vec::new(); outputs], |mut acc, row| {
            for (o, v) in row.into_iter().enumerate() {
                acc[o].push(v);
            }
            acc
        })
}

/// `ways` corners for a corner set: the defaults, an octave apart, or 80 / 200 / 1200 Hz (then
/// 4 kHz, 12 kHz).
fn aligned_corners(ways: usize, set: usize) -> Vec<f64> {
    match set {
        0 => Crossover::with_ways(1, ways).splits.iter().map(|s| s.low_pass.freq).collect(),
        1 => (0..ways - 1).map(|k| 125.0 * 2f64.powi(k as i32)).collect(),
        _ => [80.0, 200.0, 1200.0, 4000.0, 12_000.0][..ways - 1].to_vec(),
    }
}

/// A phase-aligned crossover of `ways` ways, every split `ty` at `corners`, with the polarity a
/// flat sum needs (Linkwitz-Riley 12 / 36: every other band inverted, as for a 2-way).
fn aligned(
    channels: u16,
    ways: usize,
    ty: CrossoverType,
    corners: &[f64],
    precision: Precision,
) -> Crossover {
    let mut x = Crossover { precision, phase_aligned: true, ..Crossover::with_ways(channels, ways) };
    for (s, &f) in x.splits.iter_mut().zip(corners) {
        *s = Split::new(ty, f);
    }
    if ty.allpass_is_difference() {
        for (b, band) in x.bands.iter_mut().enumerate() {
            band.invert = b % 2 == 1;
        }
    }
    assert!(x.aligned());
    x
}

/// Frequencies checked (whole hertz): 20 Hz to 20 kHz in sixth-octave steps, plus the corners.
fn sweep(corners: &[f64]) -> Vec<f64> {
    let mut f: Vec<f64> =
        (0..=60).map(|k| (20.0 * 2f64.powf(k as f64 / 6.0)).round()).filter(|&f| f <= 20_000.0).collect();
    f.extend(corners);
    f.sort_by(f64::total_cmp);
    f.dedup();
    f
}

/// Phase aligned, 3 to 6 ways, Linkwitz-Riley 12 / 24 / 48, single and double precision, three
/// corner spacings (the defaults, an octave apart, 80 / 200 / 1200 Hz …): the bands add up flat.
/// Computed ([`Crossover::sum_response`]: within 0.05 dB) and measured in the simulator (impulse
/// response, DFT at each frequency): every band is its computed response (within 0.05 dB
/// wherever it is above −40 dB, −30 dB in single precision), the measured sum is flat within
/// 0.05 dB in double precision and [`SP_SUM_DB`] in single, the stereo channels are identical.
#[test]
fn phase_aligned_bands_sum_flat() {
    let mut configs = Vec::new();
    for ways in 3..=sigma100::native::crossover::MAX_WAYS {
        for ty in [LinkwitzRiley12, LinkwitzRiley24, LinkwitzRiley48] {
            for set in 0..3 {
                let corners = aligned_corners(ways, set);
                for precision in [Precision::Single, Precision::Double] {
                    // Stereo for one spacing, to check the channels are identical.
                    let ch = if ty == LinkwitzRiley24 && set == 0 { 2 } else { 1 };
                    configs.push((aligned(ch, ways, ty, &corners, precision), corners.clone()));
                }
            }
        }
    }
    // Worst (computed sum, measured sum, band error), in dB, by precision; checked on 4 threads.
    let check = |x: &Crossover, corners: &[f64]| -> (f64, f64, f64) {
        let (ways, ch) = (x.ways(), x.channels as usize);
        let what = x.structure_key() + &format!(" {corners:?}");
        let dp = x.precision == Precision::Double;
        let p = compile(&xo_ic(x, 0).0, &what);
        let freqs = sweep(corners);
        let h = multitone(&p, ch, ch * ways, &freqs);
        for c in 1..ch {
            assert_eq!(h[c * ways..(c + 1) * ways], h[..ways], "{what}: channel {c}");
        }
        let mut w = (0.0f64, 0.0f64, f64::NEG_INFINITY);
        for (i, &f) in freqs.iter().enumerate() {
            let computed = x.sum_response(f).db();
            assert!(computed.abs() < 0.05, "{what}: computed sum at {f} Hz: {computed:.3} dB");
            let got = h[..ways].iter().map(|b| b[i]).sum::<filter::Complex>().db();
            assert!(
                got.abs() < if dp { 0.05 } else { SP_SUM_DB },
                "{what}: measured sum at {f} Hz: {got:.3} dB"
            );
            w = (w.0.max(computed.abs()), w.1.max(got.abs()), w.2);
            for (b, want) in x.band_responses(f).into_iter().enumerate() {
                // The core's rounding noise, in dB below the input.
                let err = (h[b][i] - want).db();
                w.2 = w.2.max(err);
                assert!(
                    err < if dp { BAND_ERR_DB.1 } else { BAND_ERR_DB.0 },
                    "{what}: band {b} at {f} Hz: error {err:.1} dB (band at {:.1} dB)",
                    want.db()
                );
            }
        }
        w
    };
    let results: Vec<(bool, (f64, f64, f64))> = std::thread::scope(|sc| {
        let threads: Vec<_> = configs
            .chunks(configs.len().div_ceil(4))
            .map(|chunk| {
                sc.spawn(move || {
                    chunk
                        .iter()
                        .map(|(x, c)| (x.precision == Precision::Double, check(x, c)))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        threads.into_iter().flat_map(|t| t.join().unwrap()).collect()
    });
    for dp in [false, true] {
        let w =
            results.iter().filter(|r| r.0 == dp).fold((0.0f64, 0.0f64, f64::NEG_INFINITY), |a, (_, r)| {
                (a.0.max(r.0), a.1.max(r.1), a.2.max(r.2))
            });
        println!(
            "phase aligned, {}: worst computed sum {:.4} dB, measured sum {:.4} dB, band error {:.1} dB",
            if dp { "double" } else { "single" },
            w.0,
            w.1,
            w.2
        );
    }
}

/// The largest difference allowed between a measured band and its computed response, in dB below
/// the input (single, double precision): the core's rounding noise. Measured: −74.6 dB in single
/// precision, −148.7 dB in double.
const BAND_ERR_DB: (f64, f64) = (-60.0, -120.0);

/// Tolerance of the measured phase-aligned sum in single precision (dB). Measured: 0.032 dB, the
/// same as double precision and the computed sum (the deviation is the 5.23 coefficients', at
/// the lowest corners), so the single-precision noise doesn't show in the sum.
const SP_SUM_DB: f64 = 0.05;

/// A sine through the compiled block (a least-squares fit after settling, as for the N-way checks)
/// gives the computed complex responses, and the phase-aligned 4-way at 80 / 200 / 1200 Hz sums
/// flat where the parallel one dips.
#[test]
fn phase_aligned_sine_matches_the_computed_response() {
    let corners = [80.0, 200.0, 1200.0];
    for precision in [Precision::Single, Precision::Double] {
        let x = aligned(1, 4, LinkwitzRiley24, &corners, precision);
        let parallel = Crossover { phase_aligned: false, ..x.clone() };
        let (pa, pp) = (compile(&xo_ic(&x, 0).0, "aligned"), compile(&xo_ic(&parallel, 0).0, "parallel"));
        for f in [40.0, 80.0, 153.0, 200.0, 500.0, 1200.0, 5000.0] {
            let h = measured(&pa, 1, 4, f);
            let sum = h.iter().fold(C(0.0, 0.0), |a, &c| a.add(c));
            assert!(sum.db().abs() < 0.05, "{precision:?} aligned sum at {f} Hz: {:.3} dB", sum.db());
            for (b, want) in x.band_responses(f).into_iter().enumerate() {
                let err = C(h[b].0 - want.re, h[b].1 - want.im);
                assert!(err.db() < -50.0, "{precision:?} band {b} at {f} Hz: error {:.1} dB", err.db());
            }
            let hp = measured(&pp, 1, 4, f);
            let psum = hp.iter().fold(C(0.0, 0.0), |a, &c| a.add(c));
            assert!(
                (psum.db() - parallel.sum_response(f).db()).abs() < 0.05,
                "{precision:?} parallel at {f}"
            );
        }
        let dip = parallel.sum_response(153.0).db();
        assert!(dip < -4.5, "parallel 4-way dips {dip:.2} dB at 153 Hz");
    }
}

/// Phase aligned: corners (linked or not), gains and every polarity stay parameter writes and touch
/// only the block's words; turning it on or off, or a type without an all-pass sum, changes the
/// structure. Equal structure keys ⇔ same layout. Compatible mode compiles the block itself.
#[test]
fn phase_aligned_tunables_keep_the_layout() {
    let base = Crossover { phase_aligned: true, ..Crossover::with_ways(2, 5) };
    let with = |f: &dyn Fn(&mut Crossover)| {
        let mut x = base.clone();
        f(&mut x);
        x
    };
    let variants = [
        base.clone(),
        with(&|x| x.phase_aligned = false),
        with(&|x| x.set_ways(4)),
        with(&|x| x.precision = Precision::Single),
        with(&|x| x.splits[2] = Split::new(LinkwitzRiley48, 1200.0)),
        // Same shape as Linkwitz-Riley 24, but no all-pass: parallel again.
        with(&|x| x.splits[1] = Split::new(Butterworth24, 300.0)),
    ];
    let progs: Vec<CompiledProgram> =
        variants.iter().map(|x| compile(&xo_ic(x, 0).0, &x.structure_key())).collect();
    for (x, p) in variants.iter().zip(&progs) {
        for (y, q) in variants.iter().zip(&progs) {
            assert_eq!(x.structure_key() == y.structure_key(), p.same_layout(q), "{x:?} vs {y:?}");
        }
    }
    let mut edits = Vec::new();
    let mut t = base.clone();
    for (s, f) in t.splits.iter_mut().zip([1.2, 0.8, 1.1, 0.9]) {
        s.low_pass.freq *= f;
    }
    t.bands[0].gain_db = -4.0;
    t.bands[4].gain_db = 3.0;
    edits.push(t);
    let mut t = base.clone();
    for b in &mut t.bands {
        b.invert = !b.invert;
    }
    edits.push(t);
    let mut t = base.clone();
    for s in &mut t.splits {
        s.linked = false;
        s.high_pass.freq *= 1.1;
    }
    edits.push(t);
    for t in edits {
        assert_eq!(t.structure_key(), base.structure_key());
        let q = compile_ic(&xo_ic(&t, 0).0).unwrap();
        assert!(q.same_layout(&progs[0]));
        assert!(!q.param_diff(&progs[0]).is_empty());
    }
    assert!(base.settings().iter().filter(|s| s.label.ends_with("Invert")).all(|s| !s.structural));
    // No SigmaStudio equivalent, even for 3 ways: Compatible compiles the block.
    for x in [base.clone(), Crossover { phase_aligned: true, ..Crossover::three_way(1) }] {
        let ic = xo_ic(&x, 0).0;
        let (compat, _) = optimise::compile(&ic, CompilerMode::Compatible).unwrap();
        let (opt, _) = optimise::compile(&ic, CompilerMode::Optimised).unwrap();
        assert_eq!((&compat.program, &compat.params), (&opt.program, &opt.params), "{}", x.structure_key());
        let unfolded = compile_ic(&xo_ic(&Crossover { fold: false, ..x.clone() }, 0).0).unwrap();
        assert_eq!(unfolded.program, opt.program, "{}", x.structure_key());
    }
}

/// Settings saved before phase alignment load with it off (the same program); saved on, it reads
/// back on.
#[test]
fn phase_alignment_is_off_in_older_files() {
    let json = r#"{"Crossover":{"channels":1,"ways":4,"precision":"Double","fold":true,
        "splits":[{"low_pass":{"ty":"LinkwitzRiley24","freq":120.0},"high_pass":{"ty":"LinkwitzRiley24","freq":120.0},"linked":true},
                  {"low_pass":{"ty":"LinkwitzRiley24","freq":600.0},"high_pass":{"ty":"LinkwitzRiley24","freq":600.0},"linked":true},
                  {"low_pass":{"ty":"LinkwitzRiley24","freq":3500.0},"high_pass":{"ty":"LinkwitzRiley24","freq":3500.0},"linked":true}],
        "bands":[{"gain_db":0.0,"invert":false},{"gain_db":0.0,"invert":false},{"gain_db":0.0,"invert":false},{"gain_db":0.0,"invert":false}]}}"#;
    let got: NativeBlock = serde_json::from_str(json).unwrap();
    assert_eq!(got, NativeBlock::Crossover(Crossover::with_ways(1, 4)));
    let on = NativeBlock::Crossover(Crossover { phase_aligned: true, ..Crossover::with_ways(1, 4) });
    let mp = rmp_serde::to_vec_named(&on).unwrap();
    assert_eq!(rmp_serde::from_slice::<NativeBlock>(&mp).unwrap(), on);
}

/// Instructions per channel, parallel vs phase aligned, 3 to 6 ways, Linkwitz-Riley 24 (the table
/// in NATIVE.md): aligned adds one all-pass section per (band, split above it), (N − 1)(N − 2) / 2,
/// and nothing else (the chained high-passes replace the bands' own).
#[test]
fn phase_aligned_cost() {
    for precision in [Precision::Single, Precision::Double] {
        let per_section = if precision == Precision::Double { 10 } else { 7 };
        for ways in 3..=sigma100::native::crossover::MAX_WAYS {
            let x = Crossover { precision, ..Crossover::with_ways(1, ways) };
            let y = Crossover { phase_aligned: true, ..x.clone() };
            let cost = |x: &Crossover| {
                let (ic, cell) = xo_ic(x, 0);
                let p = compile(&ic, &x.structure_key());
                let c = p.cell_cost.iter().find(|c| c.cell == cell).unwrap();
                (c.instructions, c.data, c.coeffs)
            };
            let (a, b) = (cost(&x), cost(&y));
            let allpasses = ((ways - 1) * (ways - 2) / 2) as u16;
            assert_eq!(b.0, a.0 + allpasses * per_section, "{precision:?} {ways}-way");
            println!(
                "LR24 {precision:?} {ways}-way per channel: parallel {a:?}, phase aligned {b:?} \
                 (instructions, data, parameters)"
            );
        }
    }
    // Linkwitz-Riley 48 everywhere in stereo: 6 ways fit in single precision, 5 in double, not 6.
    let lr48 = |ways, precision| {
        let mut x = Crossover { precision, phase_aligned: true, ..Crossover::with_ways(2, ways) };
        for e in edges(&mut x) {
            e.ty = LinkwitzRiley48;
        }
        compile_ic(&xo_ic(&x, 0).0)
    };
    assert!(lr48(6, Precision::Single).is_ok());
    assert!(lr48(5, Precision::Double).is_ok());
    assert!(lr48(6, Precision::Double).is_err());
}
