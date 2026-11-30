//! The native sources (`Native.Sine`, `Native.Oscillator`, `Native.Noise`, `Native.Sweep`) against
//! their SigmaStudio references (docs/internals/NATIVE.md):
//!
//! - class A against `reference()` (`sin_lookupAlg1940` / `sin_lookupPhase`, `SquareAlg`, `TriAlg`,
//!   `SawAlg`, `PulseAlg`, `WhiteNAlgNew(2)` + gain / `PinkFAlg`, the eight sweep cells + gain):
//!   every output word of every sample identical, across a run of Live changes written as
//!   `param_diff`s (frequency, level, on / off, phases, duty, sweep range and restarts);
//! - the folded level against SigmaStudio's own way to set one (the cell at 0 dB, then a
//!   `Gain1940AlgNS`): sample for sample;
//! - word-for-word programs where the block keeps the cell's declarations (square, triangle,
//!   pulse);
//! - functional checks in the simulator: measured frequency, level, phase offsets, duty cycle,
//!   noise statistics, channel decorrelation, white / pink spectra, the sweep's frequencies,
//!   duration, burst and restart;
//! - hazard-clean programs, tunables keeping the layout, the `spi_map` names, serde, Compatible
//!   lowering, presets, controls and a cost ratchet (savings printed with `--nocapture`).

use sigma100::compile::{compile_ic, CompiledProgram};
use sigma100::native::noise::Color;
use sigma100::native::oscillator::Shape;
use sigma100::native::sweep::Scale;
use sigma100::native::{self, NativeBlock, NativeGen, Noise, Oscillator, Sine, Sweep};
use sigma100::optimise::{self, CompilerMode};
use sigma100::schematic::{Boundary, Ic, PinRef};
use sigma100::sim::Sim;
use sigma100::Q5_23;

/// The blocks at full level and on: the defaults start quieter (and noise / sweeps off), but the
/// comparisons with SigmaStudio's cells are made at SigmaStudio's own 0 dB, on.
fn audible_sine() -> Sine {
    Sine { level_db: 0.0, on: true, ..Sine::default() }
}
fn audible_oscillator() -> Oscillator {
    Oscillator { level_db: 0.0, on: true, ..Oscillator::default() }
}
fn audible_noise() -> Noise {
    Noise { level_db: 0.0, on: true, ..Noise::default() }
}
fn audible_sweep() -> Sweep {
    Sweep { level_db: 0.0, on: true, ..Sweep::default() }
}

/// `digout` channels in SigmaStudio's listing order (DAC0..3, then DIG0..7).
const DIGOUTS: [u16; 12] = [8, 9, 10, 11, 0, 1, 2, 3, 4, 5, 6, 7];

/// One LSB of a 5.23 word as an f64.
const LSB: f64 = 1.0 / (1u32 << 23) as f64;

const FS: f64 = 48_000.0;

/// A design around `block`: a `DCInpAlg` holding `trigger` on its input (the sweep's trigger pin),
/// every output to a `digout` (the first 12).
struct Rig {
    ic: Ic,
    cell: u32,
    /// The ids the design had before lowering (everything else in a lowered design is reference).
    max_id: u32,
}

fn rig(block: &NativeBlock, trigger: f64) -> Rig {
    let (ins, outs) = block.generator().pins();
    let mut ic = Ic::new();
    let trig = (!ins.is_empty()).then(|| ic.add("DCInpAlg", vec![trigger]));
    let cell = ic.add_native(block.clone());
    let mut pin = 1;
    if let Some(t) = trig {
        ic.connect(PinRef { cell: t, pin: 1 }, PinRef { cell, pin });
        pin += 1;
    }
    for &d in DIGOUTS.iter().take(outs.len()) {
        let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: d });
        ic.connect(PinRef { cell, pin }, PinRef { cell: o, pin: 1 });
        pin += 1;
    }
    let max_id = ic.cells.iter().map(|c| c.id).max().unwrap();
    Rig { ic, cell, max_id }
}

fn lowered(ic: &Ic) -> Ic {
    native::lower(ic).unwrap().into_owned()
}

fn apply_diff(sim: &mut Sim, diff: &[(u16, [u8; 4])]) {
    for &(a, w) in diff {
        sim.params[a as usize] = Q5_23::from_be_bytes(w).0 as i64;
    }
}

fn compile(ic: &Ic, what: &str) -> CompiledProgram {
    let p = compile_ic(ic).unwrap_or_else(|e| panic!("{what}: {e}"));
    let h = sigma100::hazard::check(&p.program[..p.cell_cost.iter().map(|c| c.instructions as usize).sum()]);
    assert!(h.is_empty(), "{what}: {}", sigma100::hazard::describe(&h));
    p
}

/// Run `ic` (compiled natively) for `n` samples.
fn run(ic: &Ic, n: usize) -> Vec<[i64; 12]> {
    Sim::new(&compile(ic, "run")).run(n, |_| Vec::new())
}

/// Output `k` (block output order) of every sample, as reals.
fn channel(out: &[[i64; 12]], k: usize) -> Vec<f64> {
    out.iter().map(|o| o[DIGOUTS[k] as usize] as f64 * LSB).collect()
}

/// Class A: the designs `steps` (one design, then the same design after each Live change), compiled
/// natively and lowered, produce identical words on every output, `len` samples per step, each
/// change applied mid-run as a `param_diff`. Returns the native outputs.
fn class_a(what: &str, steps: &[Ic], len: usize) -> Vec<[i64; 12]> {
    let native: Vec<CompiledProgram> = steps.iter().map(|ic| compile(ic, what)).collect();
    let refs: Vec<CompiledProgram> = steps.iter().map(|ic| compile(&lowered(ic), what)).collect();
    let (mut sn, mut sr) = (Sim::new(&native[0]), Sim::new(&refs[0]));
    let mut out = Vec::with_capacity(steps.len() * len);
    let mut changed = false;
    for k in 0..steps.len() {
        if k > 0 {
            assert!(native[k].same_layout(&native[0]), "{what}: a tunable changed the layout");
            assert!(refs[k].same_layout(&refs[0]), "{what}: a tunable changed the reference layout");
            let (dn, dr) = (native[k].param_diff(&native[k - 1]), refs[k].param_diff(&refs[k - 1]));
            changed |= !dn.is_empty();
            apply_diff(&mut sn, &dn);
            apply_diff(&mut sr, &dr);
        }
        for n in 0..len {
            let (on, or) = (sn.run(1, |_| Vec::new()), sr.run(1, |_| Vec::new()));
            assert_eq!(on, or, "{what}: step {k}, sample {n}");
            out.push(on[0]);
        }
    }
    assert!(changed || steps.len() == 1, "{what}: nothing changed");
    assert!(out.iter().any(|o| o.iter().any(|&w| w != 0)), "{what}: silent");
    out
}

/// The rig of each block in `blocks`, `trigger` on the sweep's pin.
fn rigs(blocks: &[NativeBlock], trigger: f64) -> Vec<Ic> {
    blocks.iter().map(|b| rig(b, trigger).ic).collect()
}

/// Rising zero crossings of `x` (interpolated positions), from sample `from`.
fn crossings(x: &[f64], from: usize) -> Vec<f64> {
    (from.max(1)..x.len())
        .filter(|&n| x[n - 1] < 0.0 && x[n] >= 0.0)
        .map(|n| (n - 1) as f64 + x[n - 1] / (x[n - 1] - x[n]))
        .collect()
}

/// Frequency from the rising zero crossings of `x` after `from`.
fn frequency(x: &[f64], from: usize) -> f64 {
    let c = crossings(x, from);
    assert!(c.len() >= 3, "too few crossings");
    (c.len() - 1) as f64 * FS / (c[c.len() - 1] - c[0])
}

fn rms(x: &[f64]) -> f64 {
    (x.iter().map(|v| v * v).sum::<f64>() / x.len() as f64).sqrt()
}

fn db(x: f64) -> f64 {
    20.0 * x.log10()
}

// ---- Sine ----

fn sines() -> Vec<Sine> {
    vec![
        audible_sine(),
        Sine { freq_hz: 440.0, level_db: -12.0, ..audible_sine() },
        Sine::quadrature(),
        Sine { outputs: 3, freq_hz: 50.0, phases_deg: vec![0.0, 120.0, 240.0], ..audible_sine() },
        Sine {
            outputs: 12,
            freq_hz: 3_333.3,
            phases_deg: (0..12).map(|k| k as f64 * 37.5 - 10.0).collect(),
            ..audible_sine()
        },
        // sin_lookupPhase's largest size; outputs 13..15 aren't observed.
        Sine {
            outputs: 15,
            freq_hz: 61.0,
            phases_deg: (0..15).map(|k| k as f64 * 24.0).collect(),
            ..audible_sine()
        },
    ]
}

fn retune_sine(s: &Sine, k: usize) -> Sine {
    match k {
        0 => Sine { freq_hz: s.freq_hz * 1.37 + 3.1, ..s.clone() },
        1 => {
            Sine { level_db: -7.5, phases_deg: s.phases_deg.iter().map(|p| p + 33.3).collect(), ..s.clone() }
        }
        _ => Sine { on: false, ..s.clone() },
    }
}

#[test]
fn sine_is_bit_identical_to_sin_lookup() {
    for s in sines() {
        let steps: Vec<Sine> = [
            s.clone(),
            retune_sine(&s, 0),
            retune_sine(&retune_sine(&s, 0), 1),
            retune_sine(&s, 2),
            s.clone(),
        ]
        .into();
        let blocks: Vec<NativeBlock> = steps.into_iter().map(NativeBlock::Sine).collect();
        class_a(&blocks[0].generator().structure_key(), &rigs(&blocks, 0.0), 1500);
    }
}

/// Sample for sample, the level folded into `ison` / the shared gain word is SigmaStudio's cell at
/// 0 dB followed by a `Gain1940AlgNS` per output.
#[test]
fn sine_level_matches_a_gain_cell_after_sigmastudios_oscillator() {
    for outputs in [1u16, 2, 12] {
        let s = Sine {
            outputs,
            level_db: -9.3,
            phases_deg: (0..outputs).map(|k| k as f64 * 24.0).collect(),
            ..audible_sine()
        };
        let out = run(&rig(&NativeBlock::Sine(s.clone()), 0.0).ic, 600);
        // SigmaStudio's oscillator at 0 dB, then a gain cell per output.
        let unity = Sine { level_db: 0.0, ..s.clone() }.reference();
        let mut ic = unity.ic;
        let g = 10f64.powf(-9.3 / 20.0);
        let gains: Vec<u32> = unity
            .outputs
            .iter()
            .map(|&from| {
                let gain = ic.add("Gain1940AlgNS", vec![g]);
                ic.connect(from, PinRef { cell: gain, pin: 1 });
                gain
            })
            .collect();
        for (k, gain) in gains.into_iter().enumerate() {
            let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: DIGOUTS[k] });
            ic.connect(PinRef { cell: gain, pin: 2 }, PinRef { cell: o, pin: 1 });
        }
        let reference = Sim::new(&compile(&ic, "gain")).run(600, |_| Vec::new());
        assert_eq!(out, reference, "{outputs} outputs");
    }
}

#[test]
fn sine_frequency_level_and_phases_are_as_designed() {
    let s = Sine { freq_hz: 1000.0, level_db: -6.0, ..audible_sine() };
    let out = run(&rig(&NativeBlock::Sine(s), 0.0).ic, 48_000);
    let x = channel(&out, 0);
    let f = frequency(&x, 0);
    assert!((f - 1000.0).abs() < 0.05, "{f}");
    let level = db(rms(&x[..48_000]) * 2f64.sqrt());
    assert!((level + 6.0).abs() < 0.01, "{level}");
    // 50 Hz (3-phase), 960 samples per cycle: outputs 2 and 3 lead output 1 by 320 and 640 samples.
    let s = Sine { outputs: 3, freq_hz: 50.0, phases_deg: vec![0.0, 120.0, 240.0], ..audible_sine() };
    let out = run(&rig(&NativeBlock::Sine(s), 0.0).ic, 4000);
    let (a, b, c) = (channel(&out, 0), channel(&out, 1), channel(&out, 2));
    for n in 0..2000 {
        assert!((a[n + 320] - b[n]).abs() < 2e-4, "120° at {n}");
        assert!((a[n + 640] - c[n]).abs() < 2e-4, "240° at {n}");
    }
    // Quadrature at 750 Hz (64 samples per cycle): output 2 is output 1 a quarter cycle on.
    let q = Sine { freq_hz: 750.0, level_db: 0.0, ..Sine::quadrature() };
    let out = run(&rig(&NativeBlock::Sine(q), 0.0).ic, 2000);
    let (s1, s2) = (channel(&out, 0), channel(&out, 1));
    for n in 0..1900 {
        assert!((s1[n + 16] - s2[n]).abs() < 2e-4, "90° at {n}");
    }
    assert!(s1.iter().zip(&s2).map(|(a, b)| a * a + b * b).all(|p| (p - 1.0).abs() < 1e-3));
}

// ---- Oscillator ----

fn oscillators() -> Vec<Oscillator> {
    let mut v: Vec<Oscillator> = Shape::ALL.into_iter().map(Oscillator::with_shape).collect();
    v.push(Oscillator {
        shape: Shape::Pulse,
        freq_hz: 1001.0,
        duty_pct: 30.0,
        rounded: true,
        ..audible_oscillator()
    });
    v.push(Oscillator { shape: Shape::Triangle, freq_hz: 77.7, level_db: -20.0, ..audible_oscillator() });
    v
}

fn retune_osc(o: &Oscillator, k: usize) -> Oscillator {
    match k {
        0 => Oscillator { freq_hz: o.freq_hz * 2.3 + 1.7, level_db: -3.3, ..o.clone() },
        1 => Oscillator { duty_pct: 12.5, rounded: !o.rounded, ..o.clone() },
        _ => Oscillator { on: false, ..o.clone() },
    }
}

#[test]
fn oscillator_is_bit_identical_to_sigmastudios_cells() {
    for o in oscillators() {
        let mut steps = vec![o.clone(), retune_osc(&o, 0), retune_osc(&o, 2), o.clone()];
        if o.shape == Shape::Pulse {
            steps.insert(2, retune_osc(&retune_osc(&o, 0), 1));
        }
        let blocks: Vec<NativeBlock> = steps.into_iter().map(NativeBlock::Oscillator).collect();
        class_a(&blocks[0].generator().structure_key(), &rigs(&blocks, 0.0), 1500);
    }
}

/// Square, triangle and pulse keep their cell's declarations: the program is the cell's, word for
/// word (the saw drops `SawAlg`'s unused `mask` word, so its addresses differ).
#[test]
fn oscillator_programs_are_the_cells_word_for_word() {
    for shape in [Shape::Square, Shape::Triangle, Shape::Pulse] {
        let r = rig(&NativeBlock::Oscillator(Oscillator::with_shape(shape)), 0.0);
        let (n, l) = (compile(&r.ic, "native"), compile(&lowered(&r.ic), "reference"));
        assert_eq!(n.program, l.program, "{shape:?}");
        assert_eq!(n.param_words(), l.param_words(), "{shape:?}");
    }
}

#[test]
fn oscillator_frequency_level_and_duty_are_as_designed() {
    for shape in [Shape::Square, Shape::Triangle, Shape::Saw] {
        let o = Oscillator { shape, freq_hz: 1234.5, level_db: -6.0, ..audible_oscillator() };
        let x = channel(&run(&rig(&NativeBlock::Oscillator(o), 0.0).ic, 24_000), 0);
        let f = frequency(&x, 100);
        assert!((f - 1234.5).abs() < 0.1, "{shape:?}: {f}");
        let peak = x.iter().fold(0f64, |m, v| m.max(v.abs()));
        let g = 10f64.powf(-6.0 / 20.0);
        assert!((peak - g).abs() < 1e-3 * g + 2.0 * LSB, "{shape:?}: peak {peak}");
        match shape {
            Shape::Square => assert!(x[10..].iter().all(|v| (v.abs() - g).abs() < 2.0 * LSB)),
            // A triangle's RMS is peak/√3, a sawtooth's too.
            _ => assert!((rms(&x) * 3f64.sqrt() / g - 1.0).abs() < 0.01, "{shape:?}"),
        }
    }
    // The saw falls: within a cycle each sample is below the previous one.
    let saw =
        channel(&run(&rig(&NativeBlock::Oscillator(Oscillator::with_shape(Shape::Saw)), 0.0).ic, 200), 0);
    let falls = saw.windows(2).filter(|w| w[1] < w[0]).count();
    assert!(falls > 190, "{falls}");
    // Pulse: 0 / level, rising edges at f, high for duty·period.
    for (freq, duty, rounded) in [(1000.0, 25.0, false), (733.0, 60.0, false), (1001.0, 50.0, true)] {
        let o = Oscillator {
            shape: Shape::Pulse,
            freq_hz: freq,
            duty_pct: duty,
            rounded,
            ..audible_oscillator()
        };
        let x = channel(&run(&rig(&NativeBlock::Oscillator(o), 0.0).ic, 48_000), 0);
        assert!(x.iter().all(|&v| v == 0.0 || v == 1.0));
        let edges: Vec<usize> = (1..x.len()).filter(|&n| x[n - 1] == 0.0 && x[n] == 1.0).collect();
        let f = (edges.len() - 1) as f64 * FS / (edges[edges.len() - 1] - edges[0]) as f64;
        let high = x[edges[0]..edges[edges.len() - 1]].iter().sum::<f64>()
            / (edges[edges.len() - 1] - edges[0]) as f64;
        assert!((high * 100.0 - duty).abs() < 0.5, "duty {high}");
        if rounded {
            // Every period exactly 48 samples (1000 Hz).
            assert!(edges.windows(2).all(|w| w[1] - w[0] == 48), "rounded period");
        } else {
            assert!((f - freq).abs() < 0.05, "{f}");
        }
    }
}

// ---- Noise ----

fn noises() -> Vec<Noise> {
    let mut v = Vec::new();
    for color in [Color::White, Color::Pink] {
        for channels in [1, 2, 8] {
            v.push(Noise { color, channels, level_db: -3.0, ..audible_noise() });
        }
    }
    v
}

#[test]
fn noise_is_bit_identical_to_sigmastudios_generators() {
    for n in noises() {
        let steps = [
            n.clone(),
            Noise { level_db: 4.0, ..n.clone() },
            Noise { on: false, ..n.clone() },
            Noise { level_db: -20.0, ..n.clone() },
        ];
        let blocks: Vec<NativeBlock> = steps.into_iter().map(NativeBlock::Noise).collect();
        class_a(&blocks[0].generator().structure_key(), &rigs(&blocks, 0.0), 1200);
    }
}

/// With the level at 0 dB and one channel, white noise is `WhiteNAlgNew`'s output itself.
#[test]
fn white_noise_is_whitenalgnew() {
    let out = run(&rig(&NativeBlock::Noise(audible_noise()), 0.0).ic, 3000);
    let mut ic = Ic::new();
    let w = ic.add("WhiteNAlgNew", vec![1.0, 345_675.0 * LSB]);
    let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
    ic.connect(PinRef { cell: w, pin: 1 }, PinRef { cell: o, pin: 1 });
    assert_eq!(out, Sim::new(&compile(&ic, "WhiteNAlgNew")).run(3000, |_| Vec::new()));
}

/// Band power of `x` between `lo` and `hi` Hz: averaged DFT power over 4096-sample frames.
fn band_power(x: &[f64], lo: f64, hi: f64) -> f64 {
    const N: usize = 4096;
    let bins = (lo * N as f64 / FS).ceil() as usize..=(hi * N as f64 / FS).floor() as usize;
    let mut p = 0.0;
    for frame in x.as_chunks::<N>().0 {
        for k in bins.clone() {
            let w = 2.0 * std::f64::consts::PI * k as f64 / N as f64;
            let (mut re, mut im) = (0.0, 0.0);
            for (n, v) in frame.iter().enumerate() {
                re += v * (w * n as f64).cos();
                im -= v * (w * n as f64).sin();
            }
            p += re * re + im * im;
        }
    }
    p
}

#[test]
fn noise_statistics_spectra_and_decorrelation() {
    let g = 10f64.powf(-6.0 / 20.0);
    let white = Noise { channels: 4, level_db: -6.0, ..audible_noise() };
    let out = run(&rig(&NativeBlock::Noise(white), 0.0).ic, 48_000);
    let chans: Vec<Vec<f64>> = (0..4).map(|k| channel(&out, k)).collect();
    for x in &chans {
        assert!(x.iter().all(|v| v.abs() <= 0.5 * g + LSB));
        let mean = x.iter().sum::<f64>() / x.len() as f64;
        assert!(mean.abs() < 0.01 * g, "mean {mean}");
        // Uniform in ±0.5: RMS 0.5/√3.
        assert!((rms(x) / (0.5 * g / 3f64.sqrt()) - 1.0).abs() < 0.02);
    }
    for a in 0..4 {
        for b in a + 1..4 {
            let r = chans[a].iter().zip(&chans[b]).map(|(x, y)| x * y).sum::<f64>()
                / (rms(&chans[a]) * rms(&chans[b]) * 48_000.0);
            assert!(r.abs() < 0.03, "channels {a}, {b}: correlation {r}");
        }
    }
    // White: 4 kHz–8 kHz holds 16× the power of 250–500 Hz (+12 dB); pink: the same (0 dB).
    for (color, want) in [(Color::White, 12.04), (Color::Pink, 0.0)] {
        let x =
            channel(&run(&rig(&NativeBlock::Noise(Noise { color, ..audible_noise() }), 0.0).ic, 65_536), 0);
        let ratio = 10.0 * (band_power(&x, 4000.0, 8000.0) / band_power(&x, 250.0, 500.0)).log10();
        assert!((ratio - want).abs() < 1.5, "{color:?}: {ratio:.2} dB");
        if color == Color::Pink {
            // And −3 dB per octave in between.
            let oct = 10.0 * (band_power(&x, 1000.0, 2000.0) / band_power(&x, 500.0, 1000.0)).log10();
            assert!(oct.abs() < 1.0, "pink octave {oct:.2} dB");
        }
    }
}

// ---- Sweep ----

/// Short sweeps (a few thousand samples), so runs see them end.
fn sweeps() -> Vec<Sweep> {
    let mut v = Vec::new();
    for scale in [Scale::Linear, Scale::Log] {
        for burst in [false, true] {
            for trigger_pin in [false, true] {
                v.push(Sweep {
                    scale,
                    burst,
                    trigger_pin,
                    start_hz: 500.0,
                    stop_hz: 4000.0,
                    steps: 4,
                    cycles_per_step: 6,
                    ..audible_sweep()
                });
            }
        }
    }
    v
}

#[test]
fn sweep_is_bit_identical_to_sigmastudios_sweeps() {
    for s in sweeps() {
        let key = s.structure_key();
        let blocks = [
            s.clone(),
            Sweep { level_db: -5.0, ..s.clone() },
            Sweep { on: false, ..s.clone() },
            Sweep { start_hz: 2000.0, stop_hz: 2000.0, steps: 3, cycles_per_step: 9, ..s.clone() },
            Sweep { start_hz: 300.0, stop_hz: 9000.0, ..s.clone() },
        ];
        // Plain sweeps restart when switched on; triggered ones on the pin's rising edge.
        let ics: Vec<Ic> = if s.trigger_pin {
            [(0, 1.0), (1, 1.0), (1, 0.0), (3, 1.0), (4, 0.0), (4, 0.7)]
                .into_iter()
                .map(|(k, t)| rig(&NativeBlock::Sweep(blocks[k].clone()), t).ic)
                .collect()
        } else {
            [0, 1, 2, 3, 2, 4]
                .into_iter()
                .map(|k| rig(&NativeBlock::Sweep(blocks[k].clone()), 0.0).ic)
                .collect()
        };
        class_a(&key, &ics, 2500);
    }
}

#[test]
fn sweep_frequencies_duration_burst_and_restart() {
    // 500 → 4000 Hz in 4 log steps (500, 1000, 2000, 4000), 10 cycles each: 37.5 ms.
    let s = Sweep {
        start_hz: 500.0,
        stop_hz: 4000.0,
        steps: 4,
        cycles_per_step: 10,
        level_db: -6.0,
        ..audible_sweep()
    };
    let dur = s.duration_s() * FS;
    assert!((dur - 1800.0).abs() < 1e-9);
    let x = channel(&run(&rig(&NativeBlock::Sweep(s.clone()), 0.0).ic, 6000), 0);
    let end = x.iter().rposition(|&v| v != 0.0).unwrap() as f64;
    assert!((end - dur).abs() < 0.05 * dur, "ends at {end}, expected {dur}");
    assert!(x[end as usize + 1..].iter().all(|&v| v == 0.0));
    let c = crossings(&x, 0);
    assert!((c.len() as i64 - 40).abs() <= 2, "{} cycles", c.len());
    let f = |k: usize| FS / (c[k + 1] - c[k]);
    for (k, want) in [(2, 500.0), (14, 1000.0), (24, 2000.0), (35, 4000.0)] {
        assert!((f(k) / want - 1.0).abs() < 0.02, "cycle {k}: {} Hz, want {want}", f(k));
    }
    let peak = x.iter().fold(0f64, |m, v| m.max(v.abs()));
    assert!((db(peak) + 6.0).abs() < 0.05, "{peak}");
    // Linear: 500, 1666.7, 2833.3, 4000.
    let lin = Sweep { scale: Scale::Linear, ..s.clone() };
    assert!((lin.frequencies()[1] - 1666.67).abs() < 0.01);
    let x = channel(&run(&rig(&NativeBlock::Sweep(lin.clone()), 0.0).ic, 6000), 0);
    let c = crossings(&x, 0);
    let f = |k: usize| FS / (c[k + 1] - c[k]);
    assert!((f(14) / 1666.67 - 1.0).abs() < 0.02 && (f(24) / 2833.3 - 1.0).abs() < 0.02);
    // start = stop: a continuous tone, or (burst) steps × cycles cycles and silence.
    let tone = Sweep { start_hz: 1000.0, stop_hz: 1000.0, steps: 3, cycles_per_step: 5, ..s.clone() };
    let x = channel(&run(&rig(&NativeBlock::Sweep(tone.clone()), 0.0).ic, 9600), 0);
    assert!((199..=200).contains(&crossings(&x, 0).len()), "continuous");
    let burst = Sweep { burst: true, ..tone };
    let x = channel(&run(&rig(&NativeBlock::Sweep(burst), 0.0).ic, 9600), 0);
    let n = crossings(&x, 0).len();
    assert!((14..=16).contains(&n), "burst of {n} cycles");
    // Switching on again restarts it.
    let ics = [
        rig(&NativeBlock::Sweep(s.clone()), 0.0).ic,
        rig(&NativeBlock::Sweep(Sweep { on: false, ..s.clone() }), 0.0).ic,
        rig(&NativeBlock::Sweep(s.clone()), 0.0).ic,
    ];
    let out = class_a("restart", &ics, 3000);
    let x = channel(&out, 0);
    assert!(x[2500..3000].iter().all(|&v| v == 0.0) && x[3000..6000].iter().all(|&v| v == 0.0));
    let again = channel(&out[6000..], 0);
    assert_eq!(&again[..1500], &channel(&out, 0)[..1500], "restarted from the start");
}

// ---- Shared properties ----

fn every_block() -> Vec<NativeBlock> {
    let mut v: Vec<NativeBlock> = sines().into_iter().map(NativeBlock::Sine).collect();
    v.extend(oscillators().into_iter().map(NativeBlock::Oscillator));
    v.extend(noises().into_iter().map(NativeBlock::Noise));
    v.extend(sweeps().into_iter().map(NativeBlock::Sweep));
    v
}

/// Every tunable of a block changed.
fn retuned(b: &NativeBlock) -> NativeBlock {
    match b {
        NativeBlock::Sine(s) => NativeBlock::Sine(retune_sine(&retune_sine(s, 0), 1)),
        NativeBlock::Oscillator(o) => NativeBlock::Oscillator(retune_osc(&retune_osc(o, 0), 1)),
        NativeBlock::Noise(n) => NativeBlock::Noise(Noise { level_db: -40.0, on: false, ..n.clone() }),
        NativeBlock::Sweep(s) => NativeBlock::Sweep(Sweep {
            start_hz: 99.0,
            stop_hz: 12_345.0,
            steps: 77,
            cycles_per_step: 2,
            level_db: -1.0,
            on: false,
            ..s.clone()
        }),
        _ => unreachable!(),
    }
}

/// Tunables change only this block's parameter words; structural settings change the layout;
/// equal structure keys ⇔ same layout.
#[test]
fn tunables_keep_the_layout_and_structure_is_keyed() {
    let blocks = every_block();
    let progs: Vec<CompiledProgram> = blocks.iter().map(|b| compile_ic(&rig(b, 0.0).ic).unwrap()).collect();
    for (b, p) in blocks.iter().zip(&progs) {
        let key = b.generator().structure_key();
        let q = compile_ic(&rig(&retuned(b), 0.0).ic).unwrap();
        assert!(q.same_layout(p), "{key}");
        let diff = q.param_diff(p);
        assert!(!diff.is_empty(), "{key}");
        let prefix = native::spi_name(b.class(), 1, "");
        let mine: Vec<u16> = p.spi_map.iter().filter(|(n, _)| n.starts_with(&prefix)).map(|e| e.1).collect();
        assert!(diff.iter().all(|(a, _)| mine.contains(a)), "{key}: {diff:?}");
        for c in b.generator().controls().iter().enumerate().map(|(k, _)| k) {
            let mut t = b.clone();
            let v = t.generator().control_value(c).unwrap();
            assert!(t.generator_mut().set_control(c, v * 0.5 + 0.25));
            assert!(compile_ic(&rig(&t, 0.0).ic).unwrap().same_layout(p), "{key}: control {c}");
        }
        for (c, s) in blocks.iter().zip(&progs) {
            if b.class() == c.class() {
                let same = key == c.generator().structure_key();
                assert_eq!(same, p.same_layout(s), "{key} vs {}", c.generator().structure_key());
            }
        }
    }
}

/// The `spi_map` names are an API for MCU code and `retune`: `{Block}{ord}_{coeff}`.
#[test]
fn spi_map_names_are_stable() {
    let mut ic = Ic::new();
    let blocks = [
        NativeBlock::Sine(audible_sine()),
        NativeBlock::Sine(Sine::quadrature()),
        NativeBlock::Oscillator(Oscillator::with_shape(Shape::Triangle)),
        NativeBlock::Oscillator(Oscillator::with_shape(Shape::Pulse)),
        NativeBlock::Noise(Noise::pink(2)),
        NativeBlock::Sweep(audible_sweep()),
    ];
    let mut d = 0;
    for b in blocks {
        let outs = b.generator().pins().1.len();
        let cell = ic.add_native(b);
        for k in 0..outs {
            let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: DIGOUTS[d] });
            ic.connect(PinRef { cell, pin: k as u16 + 1 }, PinRef { cell: o, pin: 1 });
            d += 1;
        }
    }
    let p = compile_ic(&ic).unwrap();
    let got: Vec<&str> = p.spi_map.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        got,
        [
            "Sine1_mask",
            "Sine1_increment",
            "Sine1_level",
            "Sine2_increment",
            "Sine2_mask",
            "Sine2_level",
            "Sine2_phase_hi_out1",
            "Sine2_phase_lo_out1",
            "Sine2_phase_hi_out2",
            "Sine2_phase_lo_out2",
            "Oscillator1_table",
            "Oscillator1_table_p1",
            "Oscillator1_table_p2",
            "Oscillator1_table_p3",
            "Oscillator1_mask",
            "Oscillator1_increment",
            "Oscillator1_level",
            "Oscillator2_step",
            "Oscillator2_duty",
            "Oscillator2_level",
            "Oscillator2_rounded",
            "Noise1_mxx",
            "Noise1_level",
            "Noise1_seed_ch2",
            "Noise1_pole1",
            "Noise1_feed1",
            "Noise1_pole2",
            "Noise1_feed2",
            "Noise1_pole3",
            "Noise1_feed3",
            "Noise1_pole4",
            "Noise1_feed4",
            "Noise1_pole5",
            "Noise1_feed5",
            "Noise1_pole6",
            "Noise1_feed6",
            "Noise1_tap_zm1",
            "Noise1_tap",
            "Noise1_input_gain",
            "Sweep1_start",
            "Sweep1_stop",
            "Sweep1_cycles",
            "Sweep1_increment",
            "Sweep1_mask",
            "Sweep1_steps",
            "Sweep1_on",
            "Sweep1_level",
        ]
    );
}

/// Settings survive JSON and MessagePack round trips; missing fields take defaults, unknown ones
/// are ignored.
#[test]
fn settings_round_trip_and_tolerate_other_versions() {
    for b in every_block() {
        let json = serde_json::to_string(&b).unwrap();
        assert_eq!(serde_json::from_str::<NativeBlock>(&json).unwrap(), b, "{json}");
        let mp = rmp_serde::to_vec_named(&b).unwrap();
        assert_eq!(rmp_serde::from_slice::<NativeBlock>(&mp).unwrap(), b);
    }
    for (json, block) in [
        (r#"{"Sine": {}}"#, NativeBlock::Sine(Sine::default())),
        (r#"{"Sine": {"outputs": 2, "phases_deg": [0, 90], "x": 1}}"#, NativeBlock::Sine(Sine::quadrature())),
        (r#"{"Oscillator": {"shape": "Saw"}}"#, NativeBlock::Oscillator(Oscillator::with_shape(Shape::Saw))),
        (r#"{"Noise": {"color": "Pink", "channels": 3}}"#, NativeBlock::Noise(Noise::pink(3))),
        (r#"{"Sweep": {"later": true}}"#, NativeBlock::Sweep(Sweep::default())),
    ] {
        assert_eq!(serde_json::from_str::<NativeBlock>(json).unwrap(), block, "{json}");
    }
}

/// Compatible mode compiles the reference cells; Optimised compiles the generators.
#[test]
fn compatible_mode_lowers_to_sigmastudio_cells() {
    for b in every_block() {
        let key = b.generator().structure_key();
        let r = rig(&b, 1.0);
        let (compat, _) = optimise::compile(&r.ic, CompilerMode::Compatible).unwrap();
        let low = lowered(&r.ic);
        assert_eq!(compat.program, compile_ic(&low).unwrap().program, "{key}");
        assert!(low.cells.iter().all(|c| !native::is_native(&c.cell_type)), "{key}");
        let (opt, _) = optimise::compile(&r.ic, CompilerMode::Optimised).unwrap();
        assert_eq!(opt.program, compile_ic(&r.ic).unwrap().program, "{key}");
    }
}

/// Instructions, data and parameter words of the native cell, and of the reference cells it lowers
/// to (the cell's own id plus every id the lowering added).
fn costs(r: &Rig) -> ((u16, u16, u16), (u16, u16, u16)) {
    let p = compile_ic(&r.ic).unwrap();
    let c = p.cell_cost.iter().find(|c| c.cell == r.cell).unwrap();
    let low = compile_ic(&lowered(&r.ic)).unwrap();
    let (mut i, mut d, mut k) = (0, 0, 0);
    for rc in low.cell_cost.iter().filter(|c| c.cell == r.cell || c.cell > r.max_id) {
        i += rc.instructions;
        d += rc.data;
        k += rc.coeffs;
    }
    ((c.instructions, c.data, c.coeffs), (i, d, k))
}

/// Cost ratchet: never more instructions, data or parameter words than the reference cells; fewer
/// instructions where sharing or folding saves some. The savings are printed
/// (`cargo test --test native_sources -- --nocapture`).
#[test]
fn sources_cost_no_more_than_their_references() {
    for b in every_block() {
        let key = b.generator().structure_key();
        let r = rig(&b, 0.0);
        let (n, rf) = costs(&r);
        assert!(n.0 <= rf.0 && n.1 <= rf.1 && n.2 <= rf.2, "{key}: {n:?} > {rf:?}");
        println!("{key}: native {n:?} vs reference {rf:?} (instructions, data, parameters)");
        match &b {
            NativeBlock::Sine(s) if s.outputs > 1 => {
                let k = s.outputs - 1;
                assert_eq!((rf.0 - n.0, rf.1 - n.1, rf.2 - n.2), (4 * k, 4 * k, k), "{key}");
            }
            NativeBlock::Sine(_) => assert_eq!((n.0, rf.1 - n.1), (rf.0, 1), "{key}"),
            NativeBlock::Noise(_) | NativeBlock::Sweep(_) => assert!(n.0 < rf.0, "{key}"),
            _ => {}
        }
    }
}

/// Presets build their class and compile.
#[test]
fn presets_compile() {
    let labels = [
        "Sine",
        "Quadrature sine",
        "Square",
        "Triangle",
        "Saw",
        "Pulse",
        "White noise",
        "Pink noise",
        "Sweep",
    ];
    for label in labels {
        let p = native::PRESETS.iter().find(|p| p.label == label).unwrap_or_else(|| panic!("{label}"));
        for ch in [1, 2] {
            let mut b = (p.build)(ch);
            assert_eq!(b.class(), p.class);
            // Noise and sweeps are placed switched off, like SigmaStudio's cells.
            match &mut b {
                NativeBlock::Noise(n) => n.on = true,
                NativeBlock::Sweep(s) => s.on = true,
                _ => {}
            }
            let what = format!("{label} ({ch})");
            let out = run(&rig(&b, 1.0).ic, 400);
            assert!(out.iter().any(|o| o.iter().any(|&w| w != 0)), "{what}: silent");
        }
    }
}

/// The generators' controls address declared coefficients, and every control round-trips.
#[test]
fn controls_address_declared_coefficients() {
    for b in every_block() {
        let key = b.generator().structure_key();
        let r = rig(&b, 0.0);
        let names = sigma100::compile::coeff_names(r.ic.cell(r.cell).unwrap()).unwrap();
        let g = b.generator();
        assert_eq!(g.coeff_values().len(), names.len(), "{key}");
        for (k, c) in g.controls().iter().enumerate() {
            assert!(!c.coeffs.is_empty() && c.coeffs.iter().all(|&i| i < names.len()), "{key}: {}", c.label);
            let mut t = b.clone();
            assert!(t.generator_mut().set_control(k, c.default), "{key}: {}", c.label);
            assert_eq!(t.generator().control_value(k), Some(c.default), "{key}: {}", c.label);
        }
        assert!(g.control_value(g.controls().len()).is_none(), "{key}");
    }
}
