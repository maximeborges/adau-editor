//! Multi-channel crossovers (`Ic::add_crossover_channels`): N channels split by ONE design that
//! share one coefficient set. SigmaStudio has no such cell, so they are checked functionally: in the
//! interpreter (`sim.rs`) every channel's bands must be bit-identical to a separate mono crossover
//! of the same design fed the same signal, and parameter RAM must hold the design once.

use sigma100::compile::{compile_ic, CompiledProgram};
use sigma100::filter::{Crossover, CrossoverType, CROSSOVER_MAX_CHANNELS};
use sigma100::schematic::{Boundary, Ic, PinRef};
use sigma100::sim::Sim;
use sigma100::support::schematic_pin;

/// `digout` channels in SigmaStudio's listing order (DAC0..3, then DIG0..7).
const DIGOUTS: [u16; 12] = [8, 9, 10, 11, 0, 1, 2, 3, 4, 5, 6, 7];

const CLASSES: [&str; 4] = [
    "CrossoverFilter2WayAlgSP",
    "CrossoverFilter2WayAlgDP",
    "CrossoverFilter3WayAlgSP",
    "CrossoverFilter3WayAlgDP",
];

fn design(class: &str) -> Crossover {
    let mut x = if class.contains("3Way") {
        Crossover::three_way(CrossoverType::LinkwitzRiley24, 250.0, 3000.0, 48_000.0)
    } else {
        Crossover::two_way(CrossoverType::LinkwitzRiley24, 800.0, 48_000.0)
    };
    // Exercise both polarity taps and a band gain.
    x.low_invert = true;
    x.high_invert = true;
    x.high_gain_db = -3.0;
    x
}

/// Pseudo-random 5.23 words in ±0.25, a different stream per seed.
fn noise(seed: u64) -> impl FnMut() -> i64 {
    let mut x = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        ((x >> 11) as i64 % (1 << 21)) - (1 << 20)
    }
}

fn input(ic: &mut Ic, channels: usize) -> u32 {
    ic.add_boundary("ICSigma100In", Boundary::In { in_channels: channels as u16 })
}

fn dac(ic: &mut Ic, from: PinRef, k: usize) {
    let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: DIGOUTS[k] });
    ic.connect(from, PinRef { cell: o, pin: 1 });
}

/// One `channels`-channel crossover; output `k` (by channel, then band) goes to `DIGOUTS[k]`.
fn shared(class: &str, channels: usize) -> (Ic, u32) {
    let mut ic = Ic::new();
    let inp = input(&mut ic, channels);
    let xo = ic.add_crossover_channels(class, design(class), channels as u16);
    let rep = ic.cell(xo).unwrap().repeat;
    for ch in 0..channels {
        ic.connect(PinRef { cell: inp, pin: ch as u16 + 1 }, PinRef { cell: xo, pin: ch as u16 + 1 });
    }
    let bands = design(class).band_count();
    for k in 0..(channels * bands).min(DIGOUTS.len()) {
        dac(&mut ic, PinRef { cell: xo, pin: schematic_pin(class, rep, false, k) }, k);
    }
    (ic, xo)
}

/// The same split built from `channels` mono crossovers, outputs routed identically.
fn separate(class: &str, channels: usize) -> Ic {
    let mut ic = Ic::new();
    let inp = input(&mut ic, channels);
    let bands = design(class).band_count();
    for ch in 0..channels {
        let xo = ic.add_crossover(class, design(class));
        ic.connect(PinRef { cell: inp, pin: ch as u16 + 1 }, PinRef { cell: xo, pin: 1 });
        for b in 0..bands {
            let k = ch * bands + b;
            if k < DIGOUTS.len() {
                dac(&mut ic, PinRef { cell: xo, pin: 2 + b as u16 }, k);
            }
        }
    }
    ic
}

fn run(p: &CompiledProgram, channels: usize, samples: usize, live: &[bool]) -> Vec<[i64; 12]> {
    let mut gens: Vec<_> = (0..channels).map(|c| noise(c as u64 + 1)).collect();
    let mut sim = Sim::new(p);
    sim.run(samples, |_| gens.iter_mut().zip(live).map(|(g, &on)| if on { g() } else { 0 }).collect())
}

#[test]
fn one_channel_is_the_mono_cell() {
    for class in CLASSES {
        let mut a = Ic::new();
        let mut b = Ic::new();
        let (ia, ib) = (input(&mut a, 1), input(&mut b, 1));
        let xa = a.add_crossover(class, design(class));
        let xb = b.add_crossover_channels(class, design(class), 1);
        a.connect(PinRef { cell: ia, pin: 1 }, PinRef { cell: xa, pin: 1 });
        b.connect(PinRef { cell: ib, pin: 1 }, PinRef { cell: xb, pin: 1 });
        for k in 0..design(class).band_count() {
            dac(&mut a, PinRef { cell: xa, pin: 2 + k as u16 }, k);
            dac(&mut b, PinRef { cell: xb, pin: 2 + k as u16 }, k);
        }
        let (pa, pb) = (compile_ic(&a).unwrap(), compile_ic(&b).unwrap());
        assert_eq!(pa.program, pb.program, "{class}");
        assert_eq!(pa.params, pb.params, "{class}");
        assert_eq!(pa.spi_map, pb.spi_map, "{class}");
    }
}

/// Each channel of a shared crossover is bit-identical to its own mono crossover, for every
/// precision / way count and a range of channel counts (as many outputs as the IC can route).
#[test]
fn every_channel_matches_a_mono_crossover() {
    for class in CLASSES {
        let bands = design(class).band_count();
        for channels in 2..=(DIGOUTS.len() / bands) {
            let (ic, _) = shared(class, channels);
            let a = compile_ic(&ic).unwrap_or_else(|e| panic!("{class} ×{channels}: {e}"));
            let b = compile_ic(&separate(class, channels)).unwrap();
            let live = vec![true; channels];
            let (oa, ob) = (run(&a, channels, 2000, &live), run(&b, channels, 2000, &live));
            for (n, (x, y)) in oa.iter().zip(&ob).enumerate() {
                assert_eq!(x, y, "{class} ×{channels}: sample {n}");
            }
            // Not trivially equal: every routed output carries signal.
            for k in 0..channels * bands {
                assert!(
                    oa.iter().any(|o| o[DIGOUTS[k] as usize] != 0),
                    "{class} ×{channels}: output {k} silent"
                );
            }
        }
    }
}

/// The design's coefficients sit in parameter RAM once, under the mono cell's names, whatever the
/// channel count; the state (data RAM) grows per channel.
#[test]
fn channels_share_one_coefficient_set() {
    for class in CLASSES {
        let layout = design(class).coeff_layout(None);
        let mono = compile_ic(&shared(class, 1).0).unwrap();
        for channels in [2usize, 4, CROSSOVER_MAX_CHANNELS as usize] {
            let (ic, _) = shared(class, channels);
            let p = compile_ic(&ic).unwrap_or_else(|e| panic!("{class} ×{channels}: {e}"));
            assert_eq!(p.spi_map, mono.spi_map, "{class} ×{channels}: spi_map");
            assert_eq!(p.params, mono.params, "{class} ×{channels}: param RAM");
            assert_eq!(p.params.len(), layout.len(), "{class} ×{channels}");
            let separate = compile_ic(&separate(class, channels)).unwrap();
            assert_eq!(separate.params.len(), channels * layout.len(), "{class} ×{channels}");
            assert!(p.data_used > mono.data_used, "{class} ×{channels}: per-channel state");
        }
    }
}

/// A signal on one channel never reaches another channel's outputs.
#[test]
fn channels_do_not_bleed() {
    for class in CLASSES {
        let bands = design(class).band_count();
        let channels = DIGOUTS.len() / bands;
        let p = compile_ic(&shared(class, channels).0).unwrap();
        for on in 0..channels {
            let live: Vec<bool> = (0..channels).map(|c| c == on).collect();
            let out = run(&p, channels, 1000, &live);
            for k in 0..channels * bands {
                let heard = out.iter().any(|o| o[DIGOUTS[k] as usize] != 0);
                assert_eq!(heard, k / bands == on, "{class}: channel {on} on output {k}");
            }
        }
    }
}

/// Inputs come first (one per channel), then the outputs grouped by channel: stereo 2-way is
/// `[In L, In R, L low, L high, R low, R high]` = P1..P6.
#[test]
fn pins_are_inputs_then_outputs_by_channel() {
    for class in CLASSES {
        let bands = design(class).band_count();
        for channels in 2..=CROSSOVER_MAX_CHANNELS {
            let c = channels as usize;
            assert_eq!(sigma100::support::pin_counts(class, channels), (c, c * bands), "{class}");
            for ch in 0..c {
                assert_eq!(schematic_pin(class, channels, true, ch), ch as u16 + 1, "{class}");
            }
            for k in 0..c * bands {
                assert_eq!(schematic_pin(class, channels, false, k), (c + k) as u16 + 1, "{class}");
            }
        }
    }
}

#[test]
fn too_many_channels_is_an_error() {
    let mut ic = Ic::new();
    ic.add_crossover_channels(CLASSES[0], design(CLASSES[0]), CROSSOVER_MAX_CHANNELS + 1);
    let e = compile_ic(&ic).unwrap_err();
    assert!(e.contains("exceeds the maximum"), "{e}");
}
