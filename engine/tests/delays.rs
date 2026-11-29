//! Whole-sample and fractional delays in the interpreter (`sim.rs`): a Delay of d samples shifts
//! the signal by exactly d, and a Delay of 0 is a wire. SigmaStudio's `MultCtrlDelGrowAlg` reads its
//! line before writing it, so Compatible mode (byte-exact with SigmaStudio) can't do 0; Optimised
//! builds it write-first (`delay::WRITE_FIRST_DELAY`), at any line length, with the Delay still a
//! parameter-only change.

use sigma100::compile::CompiledProgram;
use sigma100::delay::WRITE_FIRST_DELAY;
use sigma100::optimise::{self, CompilerMode};
use sigma100::params::Ctx;
use sigma100::schematic::{Boundary, Ic, PinRef};
use sigma100::sim::Sim;
use sigma100::support::{param_layout, schematic_pin};

const DELAY: &str = "MultCtrlDelGrowAlg";

/// In (ch 0..channels) → `class` (`channels` units, line `max_delay`, Delay control `delay`) →
/// DACs / DIG outs 0..channels. Returns the design and the delay cell's id.
fn design(class: &str, channels: u16, max_delay: u32, delay: f64) -> (Ic, u32) {
    let mut ic = Ic::new();
    let input = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: channels.max(2) });
    let layout = param_layout(class, channels);
    let mut params = vec![0.0; layout.names.len()];
    let mut values = layout.defaults();
    values.iter_mut().for_each(|v| *v = delay);
    let ctx = Ctx::new(48_000.0, channels).with_max_delay(Some(max_delay));
    layout.apply(&values, ctx, &mut params, true);
    let d = ic.add_repeated(class, params, channels);
    ic.cells.iter_mut().find(|c| c.id == d).unwrap().max_delay = Some(max_delay);
    for ch in 0..channels as usize {
        ic.connect(
            PinRef { cell: input, pin: ch as u16 + 1 },
            PinRef { cell: d, pin: schematic_pin(class, channels, true, ch) },
        );
        let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: ch as u16 });
        ic.connect(
            PinRef { cell: d, pin: schematic_pin(class, channels, false, ch) },
            PinRef { cell: o, pin: 1 },
        );
    }
    (ic, d)
}

fn compile(ic: &Ic, mode: CompilerMode) -> CompiledProgram {
    optimise::compile(ic, mode).unwrap_or_else(|e| panic!("{mode:?}: {e}")).0
}

/// Pseudo-random 5.23 words in ±0.5, a different stream per channel.
fn input(n: usize, ch: usize) -> i64 {
    let mut x = (n as u64 * 31 + ch as u64 + 1).wrapping_mul(6364136223846793005);
    x ^= x >> 29;
    x = x.wrapping_mul(0xBF58476D1CE4E5B9);
    x ^= x >> 32;
    (x % (1 << 22)) as i64 - (1 << 21)
}

/// The first `samples` outputs of channels 0..channels.
fn run(p: &CompiledProgram, channels: usize, samples: usize) -> Vec<Vec<i64>> {
    let mut sim = Sim::new(p);
    let mut out = vec![Vec::with_capacity(samples); channels];
    for n in 0..samples {
        sim.inputs = (0..channels.max(2)).map(|ch| input(n, ch)).collect();
        sim.step();
        for (ch, o) in out.iter_mut().enumerate() {
            o.push(sim.digout[ch]);
        }
    }
    out
}

/// `out` is the input delayed by exactly `d` samples (zero before the line fills).
fn assert_shifted(out: &[Vec<i64>], d: usize, what: &str) {
    for (ch, o) in out.iter().enumerate() {
        for (n, &y) in o.iter().enumerate() {
            let want = if n >= d { input(n - d, ch) } else { 0 };
            assert_eq!(y, want, "{what}: channel {ch}, sample {n}");
        }
    }
}

#[test]
fn optimised_zero_delay_is_a_wire_at_any_line_length() {
    for (channels, max) in [(1u16, 1u32), (1, 480), (3, 1), (3, 480)] {
        let (ic, _) = design(DELAY, channels, max, 0.0);
        let (p, r) = optimise::compile(&ic, CompilerMode::Optimised).unwrap();
        assert_eq!(r.write_first_delays, 1);
        assert_shifted(&run(&p, channels as usize, 600), 0, &format!("{channels} ch, line {max}"));
    }
}

#[test]
fn delay_d_shifts_by_exactly_d_in_both_modes() {
    for (channels, max, d) in [(1u16, 1u32, 1usize), (1, 480, 1), (1, 480, 2), (2, 480, 37), (2, 480, 480)] {
        let (ic, _) = design(DELAY, channels, max, d as f64);
        for mode in [CompilerMode::Compatible, CompilerMode::Optimised] {
            let out = run(&compile(&ic, mode), channels as usize, 1200);
            assert_shifted(&out, d, &format!("{mode:?}, {channels} ch, line {max}, delay {d}"));
        }
    }
}

/// SigmaStudio's own order (Compatible, byte-exact) can't do 0: the cell reads the word it then
/// overwrites, so it plays some other word of the circular data RAM. Pinned so a change to it is
/// noticed; the editor warns about it.
#[test]
fn compatible_zero_delay_is_not_a_wire() {
    let (ic, _) = design(DELAY, 1, 1, 0.0);
    let out = run(&compile(&ic, CompilerMode::Compatible), 1, 2100);
    assert!(out[0][..2000].iter().all(|&y| y == 0), "nothing above the line: silence first");
    // ... then the cell's own input slot comes round, almost a full 2048-sample cycle late.
    let late = out[0].iter().position(|&y| y != 0).unwrap();
    assert!((2040..2048).contains(&late), "{late}");
    assert_eq!(out[0][late], input(0, 0));
}

#[test]
fn zero_to_nonzero_delay_is_parameter_only() {
    let (zero, d) = design(DELAY, 2, 480, 0.0);
    let (some, _) = design(DELAY, 2, 480, 120.0);
    let (a, b) = (compile(&zero, CompilerMode::Optimised), compile(&some, CompilerMode::Optimised));
    assert!(b.same_layout(&a), "program / spi_map identical");
    let diff = b.param_diff(&a);
    assert_eq!(diff.len(), 1, "only the Delay word changes: {diff:?}");
    assert_eq!(zero.cell(d).unwrap().params.len(), 1);
}

#[test]
fn optimised_matches_compatible_for_nonzero_delays() {
    for (channels, max, d) in [(1u16, 1u32, 1.0), (4, 64, 5.0), (2, 480, 480.0)] {
        let (ic, _) = design(DELAY, channels, max, d);
        let c = run(&compile(&ic, CompilerMode::Compatible), channels as usize, 1500);
        let o = run(&compile(&ic, CompilerMode::Optimised), channels as usize, 1500);
        assert_eq!(c, o, "{channels} ch, line {max}, delay {d}");
    }
}

/// The write-first body costs one `nop` per cell, whatever the channel count.
#[test]
fn write_first_costs_one_instruction() {
    for channels in [1u16, 4] {
        let (ic, d) = design(DELAY, channels, 8, 3.0);
        let cost = |p: &CompiledProgram| p.cell_cost.iter().find(|c| c.cell == d).unwrap().instructions;
        let (c, o) = (compile(&ic, CompilerMode::Compatible), compile(&ic, CompilerMode::Optimised));
        assert_eq!(cost(&o), cost(&c) + 1, "{channels} ch");
        assert_eq!(o.data_used, c.data_used);
    }
}

/// A delay fed by its own output keeps SigmaStudio's order (writing first would store the previous
/// sample's output).
#[test]
fn self_feedback_keeps_stock_order() {
    let (mut ic, d) = design(DELAY, 2, 8, 3.0);
    let o1 = PinRef { cell: d, pin: schematic_pin(DELAY, 2, false, 0) };
    let i2 = PinRef { cell: d, pin: schematic_pin(DELAY, 2, true, 1) };
    ic.nets.iter_mut().for_each(|n| n.to.retain(|t| *t != i2));
    ic.connect(o1, i2);
    let (opt, r) = optimise::optimise(&ic);
    assert_eq!(r.write_first_delays, 0);
    assert!(opt.cells.iter().all(|c| c.cell_type != WRITE_FIRST_DELAY));
}

/// The fractional delays write before they read: Delay 0 is a wire already, in both modes.
#[test]
fn fractional_zero_delay_is_a_wire() {
    for class in ["MultCtrlFracDelGrowFixedAlg", "MultCtrlFracDelGrowAllPassAlg"] {
        for max in [1u32, 480] {
            let (ic, _) = design(class, 2, max, 0.0);
            for mode in [CompilerMode::Compatible, CompilerMode::Optimised] {
                assert_shifted(&run(&compile(&ic, mode), 2, 600), 0, &format!("{class} {mode:?} line {max}"));
            }
        }
    }
}
