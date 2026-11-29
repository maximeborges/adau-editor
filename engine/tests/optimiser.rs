//! The optimising compiler, checked differentially: the Compatible and the Optimised program run in
//! the interpreter (`sim.rs`) on the same inputs / GPIO states must give bit-identical outputs.

use sigma100::compile::{compile_ic, CompiledProgram, GPIO_INPUT_CLASS};
use sigma100::optimise::{self, CompilerMode};
use sigma100::schematic::{Boundary, Ic, PinRef};
use sigma100::sim::{word, Sim};
use sigma100::support::schematic_pin;

#[path = "common/re_testdata.rs"]
mod re_testdata;

const LSB: f64 = 1.0 / 8_388_608.0;

fn out(ic: &Ic, cell: u32, ord: usize) -> PinRef {
    let c = ic.cell(cell).unwrap();
    PinRef { cell, pin: schematic_pin(&c.cell_type, c.repeat, false, ord) }
}

fn inp(ic: &Ic, cell: u32, ord: usize) -> PinRef {
    let c = ic.cell(cell).unwrap();
    PinRef { cell, pin: schematic_pin(&c.cell_type, c.repeat, true, ord) }
}

/// Connect (arguments evaluated before `ic` is borrowed mutably).
macro_rules! link {
    ($ic:expr, $from:expr, $to:expr) => {{
        let (f, t) = ($from, $to);
        $ic.connect(f, t);
    }};
}

fn dac(ic: &mut Ic, from: PinRef, digout: u16) {
    let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout });
    ic.connect(from, PinRef { cell: o, pin: 1 });
}

/// Pseudo-random 5.23 words in ±0.5.
fn noise(seed: u64) -> impl FnMut() -> i64 {
    let mut x = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        ((x >> 11) as i64 % (1 << 22)) - (1 << 21)
    }
}

/// Both programs, run on the same inputs (`input(n)`) and GPIO states (`gpio(n)`): every DAC/digout
/// word of every sample equal.
fn same_outputs(
    a: &CompiledProgram,
    b: &CompiledProgram,
    samples: usize,
    mut input: impl FnMut(usize) -> Vec<i64>,
    mut gpio: impl FnMut(usize) -> [i64; 13],
) {
    let (mut sa, mut sb) = (Sim::new(a), Sim::new(b));
    for n in 0..samples {
        let i = input(n);
        let g = gpio(n);
        sa.inputs = i.clone();
        sb.inputs = i;
        sa.gpio = g;
        sb.gpio = g;
        sa.step();
        sb.step();
        assert_eq!(sa.digout, sb.digout, "sample {n}");
    }
}

fn both(ic: &Ic) -> (CompiledProgram, CompiledProgram, optimise::OptReport) {
    let a = compile_ic(ic).expect("compatible compiles");
    let (b, r) = optimise::compile(ic, CompilerMode::Optimised).expect("optimised compiles");
    (a, b, r)
}

fn instr(p: &CompiledProgram) -> usize {
    p.cell_cost.iter().map(|c| c.instructions as usize).sum()
}

#[test]
fn compatible_mode_is_the_plain_compile() {
    let mut ic = Ic::new();
    let i = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
    let g = ic.add("EQ1940Single", vec![0.5, 0.1, 0.0, 0.2, 0.0]);
    link!(ic, PinRef { cell: i, pin: 1 }, inp(&ic, g, 0));
    let o = out(&ic, g, 0);
    dac(&mut ic, o, 8);
    let (p, r) = optimise::compile(&ic, CompilerMode::Compatible).unwrap();
    assert_eq!(p.program, compile_ic(&ic).unwrap().program);
    assert!(!r.changed());
}

/// Stereo (and 3-output) clickless muxes sharing a select: one crossfade controller, same sound,
/// including through crossfades (the select changes every 300 samples).
#[test]
fn shared_crossfade_is_bit_identical() {
    for (k, n) in [(2usize, 2usize), (2, 3), (3, 2), (4, 4)] {
        let mut ic = Ic::new();
        let i = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 8 });
        let rep = n as u16 + 1;
        let muxes: Vec<u32> = (0..k)
            .map(|_| {
                let p = sigma100::support::param_layout("DCinputmuxAlgSlew", rep);
                let mut params = vec![0.0; p.names.len()];
                p.apply(&p.defaults(), sigma100::params::Ctx::new(48_000.0, rep), &mut params, true);
                ic.add_repeated("DCinputmuxAlgSlew", params, rep)
            })
            .collect();
        for (ch, &m) in muxes.iter().enumerate() {
            link!(ic, PinRef { cell: i, pin: 1 }, inp(&ic, m, 0));
            for d in 0..n {
                // The last channel's first input is left open (a Switch case driving nothing).
                if ch == k - 1 && d == 0 {
                    continue;
                }
                let src = 2 + ((ch * n + d) % 7) as u16;
                link!(ic, PinRef { cell: i, pin: src }, inp(&ic, m, d + 1));
            }
        }
        for (ch, &m) in muxes.iter().enumerate() {
            let o = out(&ic, m, 0);
            dac(&mut ic, o, 8 + ch as u16 % 4);
        }
        let (a, b, r) = both(&ic);
        assert_eq!(r.shared_muxes, vec![k], "{k}×{n}");
        assert!(instr(&b) < instr(&a), "{k}×{n}: {} vs {}", instr(&b), instr(&a));
        let mut rng = noise(k as u64 * 31 + n as u64);
        same_outputs(
            &a,
            &b,
            3000,
            |s| {
                let sel = ((s / 300) % n) as i64; // a raw 28.0 index
                std::iter::once(sel).chain((0..7).map(|_| rng())).collect()
            },
            |_| [0; 13],
        );
    }
}

/// Muxes that would change timing if moved together (a cell between them reads the first one) are
/// left alone.
#[test]
fn crossfade_sharing_respects_order() {
    let mut ic = Ic::new();
    let i = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 4 });
    let p = sigma100::support::param_layout("DCinputmuxAlgSlew", 3);
    let mut params = vec![0.0; p.names.len()];
    p.apply(&p.defaults(), sigma100::params::Ctx::new(48_000.0, 3), &mut params, true);
    let m1 = ic.add_repeated("DCinputmuxAlgSlew", params.clone(), 3);
    let g = ic.add("EQ1940Single", vec![0.5, 0.0, 0.0, 0.0, 0.0]);
    let m2 = ic.add_repeated("DCinputmuxAlgSlew", params, 3);
    for &m in &[m1, m2] {
        link!(ic, PinRef { cell: i, pin: 1 }, inp(&ic, m, 0));
        link!(ic, PinRef { cell: i, pin: 2 }, inp(&ic, m, 1));
        link!(ic, PinRef { cell: i, pin: 3 }, inp(&ic, m, 2));
    }
    link!(ic, out(&ic, m1, 0), inp(&ic, g, 0));
    let (o1, o2) = (out(&ic, g, 0), out(&ic, m2, 0));
    dac(&mut ic, o1, 8);
    dac(&mut ic, o2, 9);
    let (_, _, r) = both(&ic);
    assert!(r.shared_muxes.is_empty());
}

/// The editor's GPIO selector chain (`GPIOInput → BufferAlg` ×P → `AdderAlg` → lookup `DCinputmuxAlg`
/// over DC codes) feeding an index mux: fused, same output for every pin state and every encoding of
/// a high pin (raw 1, 1.0, −1.0).
#[test]
fn fused_gpio_selector_is_bit_identical() {
    for (pins, map) in [
        (vec![2u16], vec![0u16, 1]),
        (vec![2, 3], vec![0, 1, 2, 2]),
        (vec![2, 3], vec![0, 1, 2, 3]), // identity: the lookup goes too
        (vec![2, 3, 8], vec![0, 1, 2, 3, 4, 5, 6, 7]),
        (vec![9, 2, 3], vec![3, 0, 1, 1, 2, 2, 2, 2]),
    ] {
        let mut ic = Ic::new();
        let i = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 8 });
        let bits: Vec<PinRef> = pins
            .iter()
            .enumerate()
            .map(|(k, &p)| {
                let gpio = ic.add(GPIO_INPUT_CLASS, vec![p as f64]);
                let buf = ic.add("BufferAlg", vec![(1u32 << k) as f64 * LSB]);
                link!(ic, out(&ic, gpio, 0), inp(&ic, buf, 0));
                out(&ic, buf, 0)
            })
            .collect();
        let code = if bits.len() > 1 {
            let rep = bits.len() as u16;
            let add = ic.add_repeated("AdderAlg", vec![], rep);
            for (k, &b) in bits.iter().enumerate() {
                link!(ic, b, inp(&ic, add, k));
            }
            out(&ic, add, 0)
        } else {
            bits[0]
        };
        let rep = map.len() as u16 + 1;
        let dcs: Vec<PinRef> = map
            .iter()
            .map(|&c| {
                let dc = ic.add("DCInpAlg", vec![c as f64 * LSB]);
                out(&ic, dc, 0)
            })
            .collect();
        let lookup = ic.add_repeated("DCinputmuxAlg", vec![], rep);
        ic.cells.last_mut().unwrap().tap = true;
        link!(ic, code, inp(&ic, lookup, 0));
        for (k, &dc) in dcs.iter().enumerate() {
            link!(ic, dc, inp(&ic, lookup, k + 1));
        }
        let cases = *map.iter().max().unwrap() + 1;
        let mux = ic.add_repeated("DCinputmuxAlg", vec![], cases + 1);
        link!(ic, out(&ic, lookup, 0), inp(&ic, mux, 0));
        for c in 0..cases as usize {
            link!(ic, PinRef { cell: i, pin: 1 + c as u16 }, inp(&ic, mux, c + 1));
        }
        let o = out(&ic, mux, 0);
        dac(&mut ic, o, 8);
        let (a, b, r) = both(&ic);
        assert_eq!(r.fused_selectors, 1, "{pins:?}");
        let identity = map.iter().enumerate().all(|(k, &c)| k as u16 == c);
        assert_eq!(r.lookups_bypassed, identity as usize, "{pins:?} {map:?}");
        assert!(instr(&b) < instr(&a));
        // The live-readback tap survives (on the lookup, or on the fused code when bypassed).
        assert_eq!(b.readback.iter().filter(|p| p.kind == sigma100::compile::ReadbackKind::Index).count(), 1);
        for high in [1i64, 1 << 23, -(1 << 23)] {
            let states = 1usize << pins.len();
            same_outputs(
                &a,
                &b,
                states * 8,
                |s| (0..8).map(|c| word(0.01 * (c + 1) as f64 + 0.001 * s as f64)).collect(),
                |s| {
                    let state = s / 8;
                    let mut g = [0i64; 13];
                    for (k, &p) in pins.iter().enumerate() {
                        if state >> k & 1 == 1 {
                            g[p as usize] = high;
                        }
                    }
                    g
                },
            );
        }
    }
}

/// Cells whose results go nowhere are dropped; outputs unchanged.
#[test]
fn dead_code_is_dropped() {
    let mut ic = Ic::new();
    let i = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
    let live = ic.add("EQ1940Single", vec![0.5, 0.1, 0.0, 0.2, 0.0]);
    let dead1 = ic.add("EQ1940Single", vec![0.5, 0.1, 0.0, 0.2, 0.0]);
    let dead2 = ic.add_repeated("AdderAlg", vec![], 2);
    link!(ic, PinRef { cell: i, pin: 1 }, inp(&ic, live, 0));
    link!(ic, PinRef { cell: i, pin: 2 }, inp(&ic, dead1, 0));
    link!(ic, out(&ic, dead1, 0), inp(&ic, dead2, 0));
    let o = out(&ic, live, 0);
    dac(&mut ic, o, 8);
    let (a, b, r) = both(&ic);
    assert_eq!(r.dead_cells, 2);
    assert!(b.data_used < a.data_used);
    let mut rng = noise(7);
    same_outputs(&a, &b, 500, |_| vec![rng(), rng()], |_| [0; 13]);
}

/// The 2.1 reference factory schematic (SigmaStudio import): Optimised gives the same outputs; report the
/// saving.
#[test]
#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
fn reference_2_1_optimised_is_bit_identical() {
    let bytes = re_testdata::read("dspproj/factory_board.dspproj");
    let ic = sigma100::dspproj::import(&bytes).unwrap().ic();
    let (a, b, r) = both(&ic);
    eprintln!(
        "2.1 reference: {} → {} instructions, data {} → {}, {r:?}",
        instr(&a),
        instr(&b),
        a.data_used,
        b.data_used
    );
    assert!(instr(&b) <= instr(&a));
    let mut rng = noise(3);
    same_outputs(&a, &b, 2000, |_| (0..8).map(|_| rng()).collect(), |_| [0; 13]);
}
