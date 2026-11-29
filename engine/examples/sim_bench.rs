//! Real-time factor of the Sigma100 simulator
//! (`cargo run --release -p sigma100 --example sim_bench [project.dspproj]`).
use sigma100::compile::CompiledProgram;
use sigma100::sim::Sim;
use std::time::Instant;

fn rtf(name: &str, p: &CompiledProgram) {
    let mut s = Sim::new(p);
    let n = 48_000 * 2;
    let t = Instant::now();
    for k in 0..n {
        s.inputs[0] = ((k as i64 * 977) % 8_000_000) - 4_000_000;
        s.inputs[1] = s.inputs[0] / 2;
        s.step();
    }
    let secs = t.elapsed().as_secs_f64();
    let used = s.instructions();
    let (mac, store) = s.fast_ops();
    println!(
        "{name:<26} {used:>5} instr ({mac} MAC + {store} store fast)  {:>7.2}x real time (48 kHz)  {:.1} M instr/s",
        2.0 / secs,
        used as f64 * n as f64 / secs / 1e6
    );
}

/// A 2.1 design built here: two 2-way DP crossovers, the low bands summed and
/// inverted, four DACs.
fn two_one() -> sigma100::schematic::Ic {
    use sigma100::filter::CrossoverDesign;
    use sigma100::schematic::{Boundary, Ic, PinRef};
    let mut ic = Ic::new();
    let input = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
    let xo: Vec<u32> = (0..2)
        .map(|_| ic.add_crossover("CrossoverFilter2WayAlgDP", CrossoverDesign::two_way_lr4(150.0, 48000.0)))
        .collect();
    let adder = ic.add_repeated("AdderAlg", vec![], 2);
    let inv = ic.add("EQ1940Invert", vec![]);
    let dacs: Vec<u32> =
        (8..12).map(|d| ic.add_boundary("ICSigma100Out", Boundary::Out { digout: d })).collect();
    let pin = |cell, pin| PinRef { cell, pin };
    for (ch, &x) in xo.iter().enumerate() {
        ic.connect(pin(input, ch as u16 + 1), pin(x, 1));
        ic.connect(pin(x, 2), pin(adder, ch as u16 + 2));
        ic.connect(pin(x, 3), pin(dacs[ch], 1));
    }
    ic.connect(pin(adder, 1), pin(inv, 1));
    ic.connect(pin(inv, 2), pin(dacs[2], 1));
    ic.connect(pin(inv, 2), pin(dacs[3], 1));
    ic
}

/// `sim_bench [project.dspproj]`: without an argument, a 2.1 design built in code.
fn main() {
    let (name, ic) = match std::env::args().nth(1) {
        Some(path) => {
            let w = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
            (path, sigma100::dspproj::import(&w).unwrap().ic())
        }
        None => ("2.1 crossover".to_string(), two_one()),
    };
    let p = sigma100::compile::compile_ic(&ic).unwrap();
    rtf(&name, &p);
    // A full program: every usable slot executes a real instruction (worst case).
    let mut full = p.clone();
    let body: Vec<u64> = p.program.iter().copied().filter(|&w| w != 0x1).collect();
    for (i, w) in full.program.iter_mut().enumerate().take(sigma100::asm::MAX_INSTRUCTIONS) {
        *w = body[i % body.len()];
    }
    rtf("full 1016 (tiled)", &full);
}
