//! Helpers shared by the native-block tests (`native_*.rs`): compiling with the pipeline-rule
//! check, Compatible lowering, Live edits on a simulated core, test signals and costs.
#![allow(dead_code)]

use sigma100::compile::{compile_ic, CompiledProgram};
use sigma100::native;
use sigma100::schematic::{Ic, PinRef};
use sigma100::sim::Sim;
use sigma100::Q5_23;

/// `digout` channels in SigmaStudio's listing order (DAC0..3, then DIG0..7).
pub const DIGOUTS: [u16; 12] = [8, 9, 10, 11, 0, 1, 2, 3, 4, 5, 6, 7];

/// Compile `ic`, checking the program against SigmaStudio's pipeline rules.
pub fn compile(ic: &Ic, what: &str) -> CompiledProgram {
    let p = compile_ic(ic).unwrap_or_else(|e| panic!("{what}: {e}"));
    let n: usize = p.cell_cost.iter().map(|c| c.instructions as usize).sum();
    let h = sigma100::hazard::check(&p.program[..n]);
    assert!(h.is_empty(), "{what}: {}", sigma100::hazard::describe(&h));
    p
}

/// `ic` with every native block lowered to its SigmaStudio reference cells (Compatible mode).
pub fn lowered(ic: &Ic) -> Ic {
    native::lower(ic).unwrap().into_owned()
}

/// Write a `param_diff` into a running core, as Live tuning does through safeload.
pub fn apply_diff(sim: &mut Sim, diff: &[(u16, [u8; 4])]) {
    for &(a, w) in diff {
        sim.params[a as usize] = Q5_23::from_be_bytes(w).0 as i64;
    }
}

/// Pseudo-random 5.23 words, uniform in ±2^(`noise_bits` − 1) LSBs, plus a ±`step` square wave
/// every 97 samples on one block of three.
pub fn stepped_noise(seed: u64, noise_bits: u32, step: i64) -> impl FnMut(usize) -> i64 {
    let mut x = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    move |n| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let noise = ((x >> 11) as i64 % (1 << noise_bits)) - (1 << (noise_bits - 1));
        let step = if (n / 97) % 2 == 0 { step } else { -step };
        noise + if (n / 97) % 3 == 0 { step } else { 0 }
    }
}

/// SigmaStudio's own control formula for `class` (default sample rate), `n` coefficients.
pub fn sigma(class: &str, values: &[f64], n: usize) -> Vec<f64> {
    let mut p = vec![0.0; n];
    sigma100::params::apply(class, values, sigma100::params::Ctx::new(48_000.0, 1), &mut p);
    p
}

/// Pins of a grown SigmaStudio cell: channel `ch` is `P2ch+1` in, `P2ch+2` out.
pub fn grown_pins(id: u32, n: u16) -> (Vec<Vec<PinRef>>, Vec<PinRef>) {
    (
        (0..n).map(|c| vec![PinRef { cell: id, pin: 2 * c + 1 }]).collect(),
        (0..n).map(|c| PinRef { cell: id, pin: 2 * c + 2 }).collect(),
    )
}

/// Instructions, data and parameter words of native cell `cell` vs the reference cells it
/// replaces (every non-boundary cell of the lowered design).
pub fn costs(ic: &Ic, cell: u32) -> ((u16, u16, u16), (u16, u16, u16)) {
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
