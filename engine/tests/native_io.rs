//! Native I/O and control blocks (`Native.SignalDetect`, `Native.Envelope`, `Native.Compare`,
//! `Native.MinMax`, `Native.AuxAdc`, `Native.GpioIn`, `Native.GpioOut`), milestone N10.
//!
//! - **Class A** (docs/internals/NATIVE.md) wherever SigmaStudio has an equivalent: every output
//!   word (`digout` and the GPIO `regout` words) of every sample is identical between the generator
//!   and its SigmaStudio reference in the interpreter, at 1, 2 and 8 channels (or 2 to 16 inputs),
//!   across Live edits of every tunable written mid-run as `param_diff`s. Inputs are bursts of
//!   noise, exact silence, quiet noise and slow sines; GPIO pins toggle; aux-ADC channels ramp.
//! - **Class C** where it has none (a comparator with hysteresis, the aux-ADC taper and smoothing,
//!   GPIO outputs): functional checks against the intended behaviour in the simulator.
//! - Also: hazard-clean programs, SigmaStudio's code word for word where the generator emits it,
//!   the silence flag's timing, tunables keeping `same_layout` (and only touching the block's
//!   words), equal structure keys ⇔ same layout, the `spi_map` snapshot, serde, Compatible
//!   lowering, and a cost ratchet (never more than the reference).

use sigma100::compile::{compile_ic, CompiledProgram};
use sigma100::native::{
    self, AuxAdc, Combine, Compare, CompareMode, Envelope, EnvelopeDetector, Gain, GpioIn, GpioOut, MinMax,
    MinMaxOp, NativeBlock, SignalDetect, Taper,
};
use sigma100::optimise::{self, CompilerMode};
use sigma100::schematic::{Boundary, Ic, PinRef};
use sigma100::sim::Sim;
use sigma100::Q5_23;

/// `digout` channels in SigmaStudio's listing order (DAC0..3, then DIG0..7).
const DIGOUTS: [u16; 12] = [8, 9, 10, 11, 0, 1, 2, 3, 4, 5, 6, 7];

/// 1.0 in 5.23.
const ONE: i64 = 1 << 23;

/// First `regout` slot of the GPIO words (`regout` = INTFACE_0..7, GPIO_0..11, GPIO_ALL).
const REGOUT_GPIO: usize = 8;

/// Deterministic stimulus: audio inputs, GPIO levels, aux-ADC readings.
struct Stim {
    x: u64,
}

impl Stim {
    fn new() -> Stim {
        Stim { x: 0x9E37_79B9_7F4A_7C15 }
    }

    fn noise(&mut self) -> i64 {
        self.x ^= self.x << 13;
        self.x ^= self.x >> 7;
        self.x ^= self.x << 17;
        ((self.x >> 11) as i64 % (1 << 22)) - (1 << 21)
    }

    /// Serial input `ch` at sample `n`: 160-sample segments of exact silence, loud noise (±0.25),
    /// quiet noise (about −60 dBFS) and a slow ±0.8 sine (which crosses every threshold), in a
    /// per-channel rotation; every fifth segment is silent on every channel.
    fn audio(&mut self, ch: usize, n: usize) -> i64 {
        let noise = self.noise();
        if (n / 160) % 5 == 4 {
            return 0;
        }
        match (n / 160 + ch) % 4 {
            0 => 0,
            1 => noise,
            2 => noise >> 12,
            _ => ((n as f64 * 0.07 + ch as f64).sin() * 0.8 * ONE as f64) as i64,
        }
    }

    /// GPIO pin `p` at sample `n`: high (1.0, the simulator's high level) in alternating runs.
    fn gpio(p: usize, n: usize) -> i64 {
        if (n / (23 + 7 * p)) % 2 == 1 {
            ONE
        } else {
            0
        }
    }

    /// Aux-ADC channel `c` at sample `n`: a triangle from 0 to 1.0 and back over 520 samples.
    fn aux(c: usize, n: usize) -> i64 {
        let t = (n + 97 * c) % 520;
        let up = if t < 260 { t } else { 520 - t };
        (up as i64 * ONE / 256).min(ONE)
    }
}

/// One sample of a running design: every output word, `digout` then the 12 GPIO `regout` words.
fn step(sim: &mut Sim, stim: &mut Stim, ins: usize, n: usize) -> Vec<i64> {
    for p in 0..12 {
        sim.gpio[p] = Stim::gpio(p, n);
    }
    for c in 0..4 {
        sim.aux_adc[c] = Stim::aux(c, n);
    }
    let x: Vec<i64> = (0..ins).map(|ch| stim.audio(ch, n)).collect();
    let mut out = sim.run(1, |_| x.clone())[0].to_vec();
    out.extend_from_slice(&sim.regout[REGOUT_GPIO..REGOUT_GPIO + 12]);
    out
}

fn io(b: &NativeBlock) -> (usize, usize) {
    let (i, o) = b.generator().pins();
    (i.len(), o.len())
}

/// Serial inputs → the block → one DAC / digital output per block output.
fn native_ic(b: &NativeBlock) -> (Ic, u32) {
    let (ins, outs) = io(b);
    let mut ic = Ic::new();
    let inp = (ins > 0).then(|| ic.add_boundary("ICSigma100In", Boundary::In { in_channels: ins as u16 }));
    let cell = ic.add_native(b.clone());
    for k in 0..ins as u16 {
        ic.connect(PinRef { cell: inp.unwrap(), pin: k + 1 }, PinRef { cell, pin: k + 1 });
    }
    for (k, &d) in DIGOUTS.iter().take(outs).enumerate() {
        let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: d });
        ic.connect(PinRef { cell, pin: (ins + k) as u16 + 1 }, PinRef { cell: o, pin: 1 });
    }
    (ic, cell)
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

/// Compile, and check the program against the pipeline rules.
fn compile(ic: &Ic, what: &str) -> CompiledProgram {
    let p = compile_ic(ic).unwrap_or_else(|e| panic!("{what}: {e}"));
    let n: usize = p.cell_cost.iter().map(|c| c.instructions as usize).sum();
    let h = sigma100::hazard::check(&p.program[..n]);
    assert!(h.is_empty(), "{what}: {}", sigma100::hazard::describe(&h));
    p
}

/// A block, the Live edits (tunables only) applied one after the other mid-run, and whether
/// SigmaStudio has an equivalent (class A) or the block is its own reference (class C).
struct Case {
    block: NativeBlock,
    edits: Vec<NativeBlock>,
}

fn case(block: NativeBlock, edits: usize, edit: impl Fn(&mut NativeBlock, usize)) -> Case {
    let mut v = Vec::new();
    let mut b = block.clone();
    for k in 0..edits {
        edit(&mut b, k);
        v.push(b.clone());
    }
    Case { block, edits: v }
}

/// Whether the block lowers to SigmaStudio cells (class A) rather than to itself. A GPIO output
/// (no SigmaStudio equivalent) may follow them.
fn has_sigma_reference(b: &NativeBlock) -> bool {
    let (ic, _) = native_ic(b);
    let low = lowered(&ic);
    low.cells.iter().any(|c| c.native.is_none() && c.boundary.is_none())
        && low.cells.iter().all(|c| c.native.is_none() || matches!(c.native, Some(NativeBlock::GpioOut(_))))
}

/// Every class A configuration, with edits of every tunable.
fn cases() -> Vec<Case> {
    let mut v = Vec::new();
    for n in [1u16, 2, 3, 8] {
        for combine in [Combine::Max, Combine::Sum] {
            for gpio in [None, Some(5)] {
                if n == 1 && combine == Combine::Sum {
                    continue;
                }
                let b = SignalDetect { channels: n, combine, threshold_db: -40.0, duration_ms: 0.0005, gpio };
                v.push(case(NativeBlock::SignalDetect(b), 2, |b, k| {
                    let NativeBlock::SignalDetect(s) = b else { unreachable!() };
                    match k {
                        0 => s.threshold_db = -70.0,
                        _ => s.duration_ms = 0.001,
                    }
                }));
            }
        }
    }
    for n in [1u16, 2, 8] {
        for detector in [
            EnvelopeDetector::Rms,
            EnvelopeDetector::Average,
            EnvelopeDetector::Peak,
            EnvelopeDetector::AccuratePeak,
        ] {
            let e = Envelope { channels: n, detector, rms_tc_dbps: 3000.0, hold_ms: 1.0, decay_dbps: 2000.0 };
            v.push(case(NativeBlock::Envelope(e), 3, |b, k| {
                let NativeBlock::Envelope(e) = b else { unreachable!() };
                match k {
                    0 => e.hold_ms = 0.25,
                    1 => e.decay_dbps = 500.0,
                    _ if e.detector.averages() => e.rms_tc_dbps = 800.0,
                    _ => e.hold_ms = 2.0,
                }
            }));
        }
        for mode in [CompareMode::Above, CompareMode::Crossing, CompareMode::Zero, CompareMode::NonZero] {
            let c = Compare { channels: n, mode, threshold: 0.3, bit: 23, ..Compare::default() };
            v.push(case(NativeBlock::Compare(c), 2, |b, k| {
                let NativeBlock::Compare(c) = b else { unreachable!() };
                let thresholded = matches!(c.mode, CompareMode::Above | CompareMode::Crossing);
                match (k, thresholded) {
                    (0, true) => c.threshold = -0.1,
                    (0, false) => c.bit = 5,
                    (_, _) if c.mode == CompareMode::Crossing => c.threshold = 0.6,
                    _ => c.bit = 0,
                }
            }));
        }
        v.push(case(NativeBlock::MinMax(MinMax { op: MinMaxOp::Abs, inputs: n }), 0, |_, _| {}));
    }
    for (op, sizes) in
        [(MinMaxOp::Max, [2u16, 3, 8, 16]), (MinMaxOp::Min, [2, 3, 8, 15]), (MinMaxOp::AbsMax, [2, 3, 8, 15])]
    {
        for inputs in sizes {
            v.push(case(NativeBlock::MinMax(MinMax { op, inputs }), 0, |_, _| {}));
        }
    }
    for channel in 0..4 {
        v.push(case(NativeBlock::AuxAdc(AuxAdc { channel, ..AuxAdc::default() }), 0, |_, _| {}));
    }
    for pins in [vec![0u8], vec![2, 5, 7], (0..12).collect()] {
        for code in [false, true] {
            if code && pins.len() > 4 {
                continue;
            }
            let g = if code {
                GpioIn { pins: pins.clone(), ..GpioIn::code(1) }
            } else {
                GpioIn { pins: pins.clone(), ..GpioIn::default() }
            };
            v.push(case(NativeBlock::GpioIn(g), 2, |b, k| {
                let NativeBlock::GpioIn(g) = b else { unreachable!() };
                g.bit = [3, 22][k];
            }));
        }
    }
    // Case maps (a Switch / Case selector on GPIO pins): additive ones (one pin, the identity,
    // reversed binary) and tables, each edited within its form.
    for (pins, map, edit) in [
        (vec![2u8], vec![1u16, 0], vec![0u16, 1]),
        (vec![2, 3], vec![0, 1, 2, 3], vec![3, 2, 1, 0]),
        (vec![2, 3], vec![0, 1, 2, 2], vec![2, 1, 0, 0]),
        (vec![2, 3, 6], vec![0, 1, 2, 2, 3, 3, 3, 3], vec![3, 3, 3, 3, 2, 2, 1, 0]),
    ] {
        v.push(case(NativeBlock::GpioIn(GpioIn::case_map(pins, map)), 1, move |b, _| {
            let NativeBlock::GpioIn(g) = b else { unreachable!() };
            g.map = edit.clone();
        }));
    }
    // Zones of a pot (a Switch / Case selector on an aux ADC), the cases edited.
    for (zones, edit) in [
        (vec![0u16, 1], vec![1u16, 0]),
        (vec![2, 0, 1], vec![1, 1, 0]),
        (vec![0, 1, 2, 3, 4], vec![4, 0, 3, 1, 2]),
        ((0..15).collect(), (0..15).rev().collect()),
    ] {
        v.push(case(NativeBlock::AuxAdc(AuxAdc::zones(1, zones)), 1, move |b, _| {
            let NativeBlock::AuxAdc(a) = b else { unreachable!() };
            a.zones = edit.clone();
        }));
    }
    v
}

/// Class C configurations: no SigmaStudio equivalent, each its own reference.
fn own_cases() -> Vec<Case> {
    let mut v = Vec::new();
    for n in [1u16, 2, 8] {
        let c = Compare {
            channels: n,
            hysteresis: true,
            threshold: 0.3,
            hysteresis_width: 0.4,
            ..Compare::default()
        };
        v.push(case(NativeBlock::Compare(c), 2, |b, k| {
            let NativeBlock::Compare(c) = b else { unreachable!() };
            match k {
                0 => c.hysteresis_width = 0.05,
                _ => c.bit = 3,
            }
        }));
    }
    for (taper, smoothing) in [(Taper::Log, false), (Taper::Linear, true), (Taper::Log, true)] {
        let a = AuxAdc { channel: 2, taper, smoothing, smoothing_ms: 0.5, ..AuxAdc::default() };
        v.push(case(NativeBlock::AuxAdc(a), 1, |b, _| {
            let NativeBlock::AuxAdc(a) = b else { unreachable!() };
            a.log_range_db = 40.0;
            a.smoothing_ms = 2.0;
        }));
    }
    for compare in [false, true] {
        v.push(case(
            NativeBlock::GpioOut(GpioOut { pin: 4, compare, threshold: 0.2 }),
            compare as usize,
            |b, _| {
                let NativeBlock::GpioOut(g) = b else { unreachable!() };
                g.threshold = -0.3;
            },
        ));
    }
    v
}

/// Run native and lowered designs side by side for `len` samples per segment, applying each edit
/// as a `param_diff`; every output word must match. Returns the native outputs.
fn run_pair(c: &Case, len: usize) -> Vec<Vec<i64>> {
    let what = c.block.generator().structure_key();
    let (ins, outs) = io(&c.block);
    let (ic, _) = native_ic(&c.block);
    let mut a = compile(&ic, &what);
    let mut b = compile(&lowered(&ic), &what);
    let (mut sa, mut sb) = (Sim::new(&a), Sim::new(&b));
    let (mut ta, mut tb) = (Stim::new(), Stim::new());
    let mut all = Vec::new();
    for seg in 0..=c.edits.len() {
        if seg > 0 {
            let e = &c.edits[seg - 1];
            let (ic2, _) = native_ic(e);
            let a2 = compile(&ic2, &what);
            let b2 = compile(&lowered(&ic2), &what);
            assert!(a2.same_layout(&a) && b2.same_layout(&b), "{what}: edit {seg}");
            let (da, db) = (a2.param_diff(&a), b2.param_diff(&b));
            assert!(!da.is_empty() && !db.is_empty(), "{what}: edit {seg} changed nothing");
            apply_diff(&mut sa, &da);
            apply_diff(&mut sb, &db);
            (a, b) = (a2, b2);
        }
        for n in seg * len..(seg + 1) * len {
            let (oa, ob) = (step(&mut sa, &mut ta, ins, n), step(&mut sb, &mut tb, ins, n));
            assert_eq!(oa, ob, "{what}: sample {n}");
            all.push(oa);
        }
    }
    for k in 0..outs {
        assert!(all.iter().any(|o| o[DIGOUTS[k] as usize] != 0), "{what}: output {k} silent");
    }
    all
}

/// Class A: generator and SigmaStudio reference give identical output words, before and after
/// every Live edit.
#[test]
fn io_blocks_are_bit_identical_to_their_references() {
    for c in cases() {
        let what = c.block.generator().structure_key();
        assert!(has_sigma_reference(&c.block), "{what}");
        let out = run_pair(&c, 700);
        // Control signals really switch (both states seen on every output).
        if matches!(c.block, NativeBlock::SignalDetect(_) | NativeBlock::Compare(_) | NativeBlock::GpioIn(_))
        {
            for k in 0..io(&c.block).1 {
                assert!(out.iter().any(|o| o[DIGOUTS[k] as usize] == 0), "{what}: output {k} never 0");
            }
        }
    }
}

/// Where the generator emits SigmaStudio's code with the same declarations, the program is the
/// reference's word for word (one or summed signal detector, envelope followers at one channel,
/// one crossing detector, the grown zero / non-zero compares, the plain aux ADC).
#[test]
fn sigmastudio_code_is_kept_word_for_word() {
    let verbatim = [
        NativeBlock::SignalDetect(SignalDetect::default()),
        NativeBlock::SignalDetect(SignalDetect {
            channels: 4,
            combine: Combine::Sum,
            ..SignalDetect::default()
        }),
        NativeBlock::Envelope(Envelope::default()),
        NativeBlock::Envelope(Envelope { detector: EnvelopeDetector::AccuratePeak, ..Envelope::default() }),
        NativeBlock::Envelope(Envelope { detector: EnvelopeDetector::Peak, ..Envelope::default() }),
        NativeBlock::Envelope(Envelope { detector: EnvelopeDetector::Average, ..Envelope::default() }),
        NativeBlock::Compare(Compare { mode: CompareMode::Crossing, ..Compare::default() }),
        NativeBlock::Compare(Compare { channels: 3, mode: CompareMode::Zero, ..Compare::default() }),
        NativeBlock::Compare(Compare { channels: 3, mode: CompareMode::NonZero, ..Compare::default() }),
        NativeBlock::MinMax(MinMax { op: MinMaxOp::Abs, inputs: 1 }),
        NativeBlock::AuxAdc(AuxAdc { channel: 3, ..AuxAdc::default() }),
    ];
    for b in verbatim {
        let what = b.generator().structure_key();
        let (ic, _) = native_ic(&b);
        let (n, r) = (compile_ic(&ic).unwrap(), compile_ic(&lowered(&ic)).unwrap());
        assert_eq!(n.program, r.program, "{what}");
        assert_eq!(n.params, r.params, "{what}");
    }
}

/// The silence flag: 0 while the level is above the threshold, 1.0 once it has stayed at or below
/// it for SigmaStudio's hold-off (`ln(16 / 0.0001) / ln(16) · duration · fs / 2` samples, within
/// the 5.23 rounding of the decay word); a loud channel among quiet ones keeps it down (max).
/// The GPIO word follows the flag.
#[test]
fn signal_detect_flags_silence_after_its_hold_off() {
    for (combine, gpio) in [(Combine::Max, None), (Combine::Sum, Some(3u8))] {
        let d = SignalDetect { channels: 2, combine, threshold_db: -40.0, duration_ms: 0.001, gpio };
        let (ic, _) = native_ic(&NativeBlock::SignalDetect(d.clone()));
        let mut sim = Sim::new(&compile(&ic, "detect"));
        let expect = (160_000f64).ln() / 16f64.ln() * 0.001 * 48_000.0 / 2.0;
        let flag = |sim: &mut Sim, x: [i64; 2]| {
            let o = sim.run(1, |_| x.to_vec())[0][DIGOUTS[0] as usize];
            if let Some(p) = gpio {
                assert_eq!(sim.regout[REGOUT_GPIO + p as usize], o, "GPIO follows the flag");
            }
            o
        };
        // Signal on channel 2 only (-20 dB), then silence on both.
        for _ in 0..200 {
            assert_eq!(flag(&mut sim, [0, ONE / 10]), 0, "{combine:?}: signal present");
        }
        let mut rose = None;
        for k in 0..400 {
            let o = flag(&mut sim, [0, 0]);
            assert!(o == 0 || o == ONE, "a flag: {o}");
            if o == ONE && rose.is_none() {
                rose = Some(k as f64);
            }
            if rose.is_some() {
                assert_eq!(o, ONE, "{combine:?}: stays up during silence");
            }
        }
        let rose = rose.expect("flag rises");
        assert!(
            (rose - expect).abs() <= 0.1 * expect + 3.0,
            "{combine:?}: rose after {rose}, expected ~{expect}"
        );
        // Quiet (−60 dB) is below −40 dB: still silent. Back above: down at once.
        for _ in 0..50 {
            assert_eq!(flag(&mut sim, [ONE / 1000, -ONE / 1000]), ONE);
        }
        assert_eq!(flag(&mut sim, [ONE / 2, 0]), 0);
    }
}

/// The envelope followers, functionally: the peak follower holds a peak for `hold` and then falls
/// by `decay` per sample; the RMS follower settles on the mean square of a sine (A²/2).
#[test]
fn envelopes_hold_decay_and_average() {
    // Peak: one impulse of 0.5, hold 1 ms (48 samples), decay 6000 dB/s.
    let e = Envelope {
        detector: EnvelopeDetector::Peak,
        hold_ms: 1.0,
        decay_dbps: 6000.0,
        ..Envelope::default()
    };
    let (ic, _) = native_ic(&NativeBlock::Envelope(e.clone()));
    let mut sim = Sim::new(&compile(&ic, "peak"));
    let out: Vec<i64> = sim
        .run(200, |n| vec![if n == 10 { ONE / 2 } else { 0 }])
        .iter()
        .map(|o| o[DIGOUTS[0] as usize])
        .collect();
    assert_eq!(out[10], ONE / 2);
    let held = out[10..].iter().take_while(|&&o| o == ONE / 2).count();
    assert!((48..=50).contains(&held), "held {held} samples");
    let decay = (6000.0 / (96.0 * 48_000.0) * ONE as f64).round() as i64;
    let k = 10 + held + 5;
    assert!(
        (out[k - 1] - out[k] - decay).abs() <= 1,
        "falls {} per sample, expected {decay}",
        out[k - 1] - out[k]
    );
    // RMS: a 0.5 sine settles near 0.125 (mean square).
    let r = Envelope { rms_tc_dbps: 2000.0, ..Envelope::default() };
    let (ic, _) = native_ic(&NativeBlock::Envelope(r));
    let mut sim = Sim::new(&compile(&ic, "rms"));
    let out = sim.run(6000, |n| vec![((n as f64 * 0.3).sin() * 0.5 * ONE as f64) as i64]);
    let last = out[5999][DIGOUTS[0] as usize] as f64 / ONE as f64;
    assert!((last - 0.125).abs() < 0.01, "mean square {last}");
}

/// The comparator with hysteresis (class C): on above the threshold, off at or below
/// `threshold − width`, holding in between; with no width it is the plain comparator, which is
/// class A against SigmaStudio's chain. Checked against a model on every sample, across the edits.
#[test]
fn compare_with_hysteresis_holds_between_levels() {
    for c in own_cases().into_iter().filter(|c| matches!(c.block, NativeBlock::Compare(_))) {
        let outs = run_pair(&c, 700);
        let (ins, _) = io(&c.block);
        let mut stim = Stim::new();
        let mut state = vec![0i64; ins];
        for (n, o) in outs.iter().enumerate() {
            let NativeBlock::Compare(cfg) = (if n < 700 { &c.block } else { &c.edits[(n / 700 - 1).min(1)] })
            else {
                unreachable!()
            };
            let on = (cfg.threshold * ONE as f64).round() as i64;
            let off = ((cfg.threshold - cfg.hysteresis_width) * ONE as f64).round() as i64;
            let high = 1i64 << cfg.bit;
            for (ch, s) in state.iter_mut().enumerate() {
                let x = stim.audio(ch, n);
                if x > on {
                    *s = high;
                } else if x <= off {
                    *s = 0;
                }
                assert_eq!(o[DIGOUTS[ch] as usize], *s, "{}: sample {n} ch {ch}", cfg.channels);
            }
        }
    }
    // Width 0 in the hysteresis form = the class A comparator.
    for n in [1u16, 3] {
        let c = Compare { channels: n, threshold: 0.3, hysteresis_width: 0.0, ..Compare::default() };
        let plain = NativeBlock::Compare(c.clone());
        let held = NativeBlock::Compare(Compare { hysteresis: true, ..c });
        let (pa, pb) = (compile_ic(&native_ic(&plain).0).unwrap(), compile_ic(&native_ic(&held).0).unwrap());
        let (mut sa, mut sb) = (Sim::new(&pa), Sim::new(&pb));
        let (mut ta, mut tb) = (Stim::new(), Stim::new());
        for k in 0..1400 {
            assert_eq!(step(&mut sa, &mut ta, n as usize, k), step(&mut sb, &mut tb, n as usize, k));
        }
    }
}

/// The aux ADC's taper and smoothing (class C): the log taper interpolates its table exactly
/// (within a word of rounding per term); smoothing is a one-pole low-pass that settles on the
/// (tapered) reading with time constant `smoothing_ms`.
#[test]
fn aux_adc_taper_and_smoothing() {
    // Taper alone: the output follows the interpolated table at every reading.
    let a = AuxAdc { channel: 1, taper: Taper::Log, ..AuxAdc::default() };
    let t = a.table();
    let (ic, _) = native_ic(&NativeBlock::AuxAdc(a.clone()));
    let mut sim = Sim::new(&compile(&ic, "taper"));
    let mut last = -1;
    for r in (0..=ONE).step_by(4099).chain([ONE / 2, ONE - 1, ONE]) {
        sim.aux_adc[1] = r;
        let y = sim.run(1, |_| Vec::new())[0][DIGOUTS[0] as usize];
        let x = r as f64 / ONE as f64 * 16.0;
        let i = (x.floor() as usize).min(16);
        let f = x - i as f64;
        let want = t[i] * (1.0 - f) + t[i + 1] * f;
        assert!((y as f64 / ONE as f64 - want).abs() < 4.0 / ONE as f64, "reading {r}: {y} vs {want}");
        if r <= ONE / 2 {
            assert!(y >= last, "monotonic");
            last = y;
        }
    }
    sim.aux_adc[1] = ONE / 2;
    let half = sim.run(1, |_| Vec::new())[0][DIGOUTS[0] as usize] as f64 / ONE as f64;
    assert!((20.0 * half.log10() + 30.0).abs() < 0.01, "half way is -30 dB of a 60 dB range: {half}");
    sim.aux_adc[1] = -ONE / 4;
    assert_eq!(sim.run(1, |_| Vec::new())[0][DIGOUTS[0] as usize], 0, "a negative reading is 0");

    // Smoothing: a step from 0 to 0.8 reaches 63 % after tau and settles exactly.
    for taper in [Taper::Linear, Taper::Log] {
        let a = AuxAdc { channel: 0, taper, smoothing: true, smoothing_ms: 2.0, ..AuxAdc::default() };
        let (ic, _) = native_ic(&NativeBlock::AuxAdc(a));
        let mut sim = Sim::new(&compile(&ic, "smooth"));
        sim.aux_adc[0] = ONE * 4 / 5;
        let out: Vec<f64> = sim
            .run(2000, |_| Vec::new())
            .iter()
            .map(|o| o[DIGOUTS[0] as usize] as f64 / ONE as f64)
            .collect();
        // 0.8 is 12.8 table segments: between points 12 and 13.
        let t = AuxAdc::default().table();
        let target = if taper == Taper::Log { t[12] * 0.2 + t[13] * 0.8 } else { 0.8 };
        let tau = 96; // 2 ms at 48 kHz
        assert!(out.windows(2).all(|w| w[1] >= w[0]), "rises monotonically");
        assert!(
            (out[tau - 1] / target - (1.0 - (-1f64).exp())).abs() < 0.01,
            "{taper:?}: {}",
            out[tau - 1] / target
        );
        assert!(
            (out[1999] - target).abs() < 4.0 / ONE as f64,
            "{taper:?}: settles on {target}: {}",
            out[1999]
        );
    }
}

/// GPIO outputs (class C, hardware-unverified): the input word as is, or 1.0 / 0 against the
/// threshold, in `regout[GPIO_n]` and nowhere else.
#[test]
fn gpio_out_writes_its_pin() {
    for c in own_cases().into_iter().filter(|c| matches!(c.block, NativeBlock::GpioOut(_))) {
        let outs = run_pair(&c, 600);
        let mut stim = Stim::new();
        for (n, o) in outs.iter().enumerate() {
            let NativeBlock::GpioOut(g) = (if n < 600 { &c.block } else { &c.edits[0] }) else {
                unreachable!()
            };
            let x = stim.audio(0, n);
            let want = if !g.compare {
                x
            } else if x > (g.threshold * ONE as f64).round() as i64 {
                ONE
            } else {
                0
            };
            for p in 0..12 {
                let got = o[12 + p];
                assert_eq!(got, if p == g.pin as usize { want } else { 0 }, "sample {n} MP{p}");
            }
        }
    }
}

/// GPIO inputs: levels and codes against the pins, and the code equals the optimiser's fused
/// GPIO code fed by the same pins.
#[test]
fn gpio_in_reads_levels_and_codes() {
    let g = GpioIn { pins: vec![1, 4, 9], ..GpioIn::default() };
    let c = GpioIn { pins: vec![1, 4, 9], ..GpioIn::code(1) };
    for (b, code) in [(g, false), (c, true)] {
        let (ic, _) = native_ic(&NativeBlock::GpioIn(b.clone()));
        let mut sim = Sim::new(&compile(&ic, "gpio"));
        let mut stim = Stim::new();
        for n in 0..1000 {
            let o = step(&mut sim, &mut stim, 0, n);
            let high: Vec<bool> = b.pins.iter().map(|&p| Stim::gpio(p as usize, n) != 0).collect();
            if code {
                let want: i64 = high.iter().enumerate().map(|(k, &h)| (h as i64) << k).sum();
                assert_eq!(o[DIGOUTS[0] as usize], want, "sample {n}");
            } else {
                for (k, &h) in high.iter().enumerate() {
                    assert_eq!(o[DIGOUTS[k] as usize], if h { ONE } else { 0 }, "sample {n} pin {k}");
                }
            }
        }
    }
    // Optimised mode fuses the reference chain into the same code.
    let b = NativeBlock::GpioIn(GpioIn::code(3));
    let (ic, _) = native_ic(&b);
    let (opt, _) = optimise::compile(&lowered(&ic), CompilerMode::Optimised).unwrap();
    let native = compile_ic(&ic).unwrap();
    assert_eq!(opt.program, native.program);
    assert_eq!(opt.params, native.params);
}

/// Tunables change only parameter words, and only this block's; structural settings change the
/// layout. Equal structure keys ⇔ same layout. Every control is a tunable.
#[test]
fn tunables_keep_the_layout_and_structure_is_keyed() {
    let compiled = |b: &NativeBlock| {
        let (mut ic, _) = native_ic(b);
        let other = ic.add_native(NativeBlock::Gain(Gain { gain_db: -12.0, ..Gain::default() }));
        let dc = ic.add_native(NativeBlock::Dc(Default::default()));
        ic.connect(PinRef { cell: dc, pin: 1 }, PinRef { cell: other, pin: 1 });
        let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 7 });
        ic.connect(PinRef { cell: other, pin: 2 }, PinRef { cell: o, pin: 1 });
        compile_ic(&ic).unwrap()
    };
    let all: Vec<Case> = cases().into_iter().chain(own_cases()).collect();
    let progs: Vec<CompiledProgram> = all.iter().map(|c| compiled(&c.block)).collect();
    for (c, p) in all.iter().zip(&progs) {
        let key = c.block.generator().structure_key();
        let prefix = format!("{}1_", c.block.class().strip_prefix("Native.").unwrap());
        let mine: Vec<u16> = p.spi_map.iter().filter(|(n, _)| n.starts_with(&prefix)).map(|e| e.1).collect();
        for e in &c.edits {
            assert_eq!(e.generator().structure_key(), key);
            let q = compiled(e);
            assert!(q.same_layout(p), "{key}");
            assert!(q.param_diff(p).iter().all(|(a, _)| mine.contains(a)), "{key}");
        }
        for k in 0..c.block.generator().controls().len() {
            let mut t = c.block.clone();
            let ctl = &t.generator().controls()[k];
            let v = t.generator().control_value(k).unwrap();
            let new = if v == ctl.max { ctl.min } else { ctl.max };
            assert!(t.generator_mut().set_control(k, new), "{key}: control {k}");
            assert_eq!(t.generator().structure_key(), key);
            assert!(compiled(&t).same_layout(p), "{key}: control {k}");
        }
        assert!(c.block.generator().control_value(c.block.generator().controls().len()).is_none());
        for (d, r) in all.iter().zip(&progs) {
            if c.block.class() == d.block.class() {
                let same = key == d.block.generator().structure_key();
                assert_eq!(same, p.same_layout(r), "{key} vs {}", d.block.generator().structure_key());
            }
        }
    }
}

/// Controls address declared coefficients, with sane ranges.
#[test]
fn controls_address_declared_coefficients() {
    for c in cases().into_iter().chain(own_cases()) {
        let what = c.block.generator().structure_key();
        let (ic, cell) = native_ic(&c.block);
        let names = sigma100::compile::coeff_names(ic.cell(cell).unwrap()).unwrap();
        let g = c.block.generator();
        assert_eq!(g.coeff_values().len(), names.len(), "{what}");
        for ctl in g.controls() {
            assert!(ctl.min <= ctl.default && ctl.default <= ctl.max, "{what}: {}", ctl.label);
            assert!(ctl.hard_min <= ctl.min && ctl.max <= ctl.hard_max, "{what}: {}", ctl.label);
            assert!(ctl.coeffs.iter().all(|&k| k < names.len()), "{what}: {}", ctl.label);
        }
    }
}

/// The `spi_map` names are an API for MCU code and `retune`: `{Block}{ord}_{coeff}`.
#[test]
fn spi_map_names_are_stable() {
    let mut ic = Ic::new();
    for b in [
        NativeBlock::SignalDetect(SignalDetect { channels: 2, ..SignalDetect::default() }),
        NativeBlock::Envelope(Envelope { channels: 2, ..Envelope::default() }),
        NativeBlock::Envelope(Envelope { detector: EnvelopeDetector::Peak, ..Envelope::default() }),
        NativeBlock::Compare(Compare { hysteresis: true, ..Compare::default() }),
        NativeBlock::Compare(Compare { mode: CompareMode::Crossing, ..Compare::default() }),
        NativeBlock::MinMax(MinMax::default()),
        NativeBlock::AuxAdc(AuxAdc { taper: Taper::Linear, smoothing: true, ..AuxAdc::default() }),
        NativeBlock::GpioIn(GpioIn { pins: vec![2, 3], ..GpioIn::code(1) }),
        NativeBlock::GpioIn(GpioIn::default()),
        NativeBlock::GpioOut(GpioOut { compare: true, ..GpioOut::default() }),
    ] {
        ic.add_native(b);
    }
    let p = compile_ic(&ic).unwrap();
    let got: Vec<&str> = p.spi_map.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        got,
        [
            "SignalDetect1_time_constant",
            "SignalDetect1_floor",
            "SignalDetect1_threshold",
            "Envelope1_rms_tc",
            "Envelope1_hold",
            "Envelope1_decay",
            "Envelope2_hold",
            "Envelope2_decay",
            "Compare1_threshold",
            "Compare1_release",
            "Compare1_high",
            "Compare2_threshold",
            "AuxAdc1_smoothing",
            "GpioIn1_weight_mp2",
            "GpioIn1_weight_mp3",
            "GpioIn2_high",
            "GpioOut1_threshold",
        ]
    );
    let mut ic = Ic::new();
    ic.add_native(NativeBlock::AuxAdc(AuxAdc::volume_pot(0)));
    let names: Vec<String> = compile_ic(&ic).unwrap().spi_map.into_iter().map(|(n, _)| n).collect();
    assert_eq!(names.len(), 20);
    assert_eq!((names[0].as_str(), names[17].as_str()), ("AuxAdc1_taper_0", "AuxAdc1_taper_17"));
    assert_eq!((names[18].as_str(), names[19].as_str()), ("AuxAdc1_mask", "AuxAdc1_smoothing"));
}

/// Settings survive JSON and MessagePack round trips; missing fields take defaults and unknown
/// ones are ignored.
#[test]
fn settings_round_trip_and_tolerate_other_versions() {
    for c in cases().into_iter().chain(own_cases()) {
        let b = c.edits.last().unwrap_or(&c.block);
        let json = serde_json::to_string(b).unwrap();
        assert_eq!(&serde_json::from_str::<NativeBlock>(&json).unwrap(), b, "{json}");
        let mp = rmp_serde::to_vec_named(b).unwrap();
        assert_eq!(&rmp_serde::from_slice::<NativeBlock>(&mp).unwrap(), b);
        let (ic, cell) = native_ic(b);
        let back: Ic = rmp_serde::from_slice(&rmp_serde::to_vec_named(&ic).unwrap()).unwrap();
        assert_eq!(back.cell(cell).unwrap().native.as_ref(), Some(b));
    }
    let parse = |s: &str| serde_json::from_str::<NativeBlock>(s).unwrap();
    assert_eq!(parse(r#"{"SignalDetect": {}}"#), NativeBlock::SignalDetect(SignalDetect::default()));
    assert_eq!(parse(r#"{"Envelope": {}}"#), NativeBlock::Envelope(Envelope::default()));
    assert_eq!(parse(r#"{"Compare": {}}"#), NativeBlock::Compare(Compare::default()));
    assert_eq!(parse(r#"{"MinMax": {}}"#), NativeBlock::MinMax(MinMax::default()));
    assert_eq!(parse(r#"{"AuxAdc": {}}"#), NativeBlock::AuxAdc(AuxAdc::default()));
    assert_eq!(parse(r#"{"GpioIn": {}}"#), NativeBlock::GpioIn(GpioIn::default()));
    assert_eq!(parse(r#"{"GpioOut": {}}"#), NativeBlock::GpioOut(GpioOut::default()));
    assert_eq!(
        parse(r#"{"SignalDetect": {"channels": 3, "combine": "Sum", "gpio": 7, "led": true}}"#),
        NativeBlock::SignalDetect(SignalDetect {
            channels: 3,
            combine: Combine::Sum,
            gpio: Some(7),
            ..SignalDetect::default()
        })
    );
    assert_eq!(
        parse(r#"{"MinMax": {"op": "AbsMax", "inputs": 4}}"#),
        NativeBlock::MinMax(MinMax { op: MinMaxOp::AbsMax, inputs: 4 })
    );
}

/// Compatible mode compiles the lowered design: SigmaStudio cells for every class A
/// configuration, the block itself where there is no equivalent. Spot checks against hand-built
/// SigmaStudio designs (pins numbered by hand).
#[test]
fn compatible_mode_lowers_to_sigmastudio_cells() {
    for c in cases().into_iter().chain(own_cases()) {
        let what = c.block.generator().structure_key();
        let (ic, _) = native_ic(&c.block);
        let (compat, _) = optimise::compile(&ic, CompilerMode::Compatible).unwrap();
        let low = compile_ic(&lowered(&ic)).unwrap();
        assert_eq!(compat.program, low.program, "{what}");
        assert_eq!(compat.params, low.params, "{what}");
    }
    // SignalDetectAlg: out P1, inputs P2..; SigmaStudio's defaults.
    let d = SignalDetect { channels: 3, combine: Combine::Sum, ..SignalDetect::default() };
    let (ic, _) = native_ic(&NativeBlock::SignalDetect(d.clone()));
    let words = sigma_values("SignalDetectAlg", &[120.0, -60.0], 3);
    let want = hand(
        |ic: &mut Ic| {
            let id = ic.add_repeated("SignalDetectAlg", words.clone(), 3);
            ((2..5).map(|p| PinRef { cell: id, pin: p }).collect(), PinRef { cell: id, pin: 1 })
        },
        3,
    );
    let (compat, _) = optimise::compile(&ic, CompilerMode::Compatible).unwrap();
    assert_eq!((compat.program, compat.params), (want.program, want.params));
    // MaxAlg grown to 4: out P1, inputs P2..P5.
    let (ic, _) = native_ic(&NativeBlock::MinMax(MinMax { op: MinMaxOp::Max, inputs: 4 }));
    let want = hand(
        |ic: &mut Ic| {
            let id = ic.add_repeated("MaxAlg", Vec::new(), 4);
            ((2..6).map(|p| PinRef { cell: id, pin: p }).collect(), PinRef { cell: id, pin: 1 })
        },
        4,
    );
    let (compat, _) = optimise::compile(&ic, CompilerMode::Compatible).unwrap();
    assert_eq!(compat.program, want.program);
    // ValueCrossAlg: in P1, out P2.
    let (ic, _) =
        native_ic(&NativeBlock::Compare(Compare { mode: CompareMode::Crossing, ..Compare::default() }));
    let want = hand(
        |ic: &mut Ic| {
            let id = ic.add("ValueCrossAlg", vec![0.5]);
            (vec![PinRef { cell: id, pin: 1 }], PinRef { cell: id, pin: 2 })
        },
        1,
    );
    let (compat, _) = optimise::compile(&ic, CompilerMode::Compatible).unwrap();
    assert_eq!((compat.program, compat.params), (want.program, want.params));
}

/// A hand-built SigmaStudio design: serial inputs → the cells `build` places (it returns the pins
/// the inputs feed and the output pin) → one output.
fn hand(build: impl Fn(&mut Ic) -> (Vec<PinRef>, PinRef), ins: u16) -> CompiledProgram {
    let mut ic = Ic::new();
    let inp = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: ins });
    let (to, from) = build(&mut ic);
    for (k, t) in to.into_iter().enumerate() {
        ic.connect(PinRef { cell: inp, pin: k as u16 + 1 }, t);
    }
    let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: DIGOUTS[0] });
    ic.connect(from, PinRef { cell: o, pin: 1 });
    compile_ic(&ic).unwrap()
}

fn sigma_values(class: &str, values: &[f64], n: usize) -> Vec<f64> {
    let mut p = vec![0.0; n];
    sigma100::params::apply(class, values, sigma100::params::Ctx::new(48_000.0, 1), &mut p);
    p
}

/// Cost ratchet: a native block never takes more instructions, data or parameter words than the
/// SigmaStudio cells it replaces. Savings are printed with `--nocapture`.
#[test]
fn io_blocks_cost_no_more_than_their_references() {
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
        if n != r {
            println!("{what}: {n:?} instead of {r:?}");
        }
    }
}

/// Bad structural settings are compile errors, in both modes.
#[test]
fn bad_settings_are_errors() {
    for b in [
        NativeBlock::SignalDetect(SignalDetect { channels: 9, ..SignalDetect::default() }),
        NativeBlock::SignalDetect(SignalDetect { gpio: Some(12), ..SignalDetect::default() }),
        NativeBlock::Envelope(Envelope { channels: 0, ..Envelope::default() }),
        NativeBlock::Compare(Compare { channels: 9, ..Compare::default() }),
        NativeBlock::MinMax(MinMax { op: MinMaxOp::Max, inputs: 17 }),
        NativeBlock::MinMax(MinMax { op: MinMaxOp::Min, inputs: 1 }),
        NativeBlock::MinMax(MinMax { op: MinMaxOp::Abs, inputs: 9 }),
        NativeBlock::AuxAdc(AuxAdc { channel: 4, ..AuxAdc::default() }),
        NativeBlock::GpioIn(GpioIn { pins: vec![3, 3], ..GpioIn::default() }),
        NativeBlock::GpioOut(GpioOut { pin: 12, ..GpioOut::default() }),
    ] {
        let mut ic = Ic::new();
        ic.add_native(b.clone());
        assert!(compile_ic(&ic).is_err(), "{b:?}");
        assert!(optimise::compile(&ic, CompilerMode::Compatible).is_err(), "{b:?}");
    }
}
