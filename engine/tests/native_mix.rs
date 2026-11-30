//! The mixing blocks (`Native.Mixer`, `Native.Crossfade`, `Native.Mux`, `Native.Demux`) against
//! their SigmaStudio references (docs/internals/NATIVE.md):
//!
//! - class A against `reference()` (matrix-mixer rows, `XFadeAlg`, `DCinputmuxAlg(Slew)`,
//!   `IndexDemuxAlg`): every output word of every sample identical, across mid-run parameter changes
//!   written as `param_diff`s (crosspoint gains, positions, selections, slew rates), so clickless
//!   ramps match sample for sample;
//! - class A against `monoMuxSwSlew` / `StMuxSwSlew` (clickless mux, default slew rate), and
//!   word for word against the optimiser's shared crossfade (`OptMuxSlew`) and `XFadeAlg`;
//! - class B against a gain per crosspoint plus an adder per output: 0..=M−1 LSB, never below;
//! - hazard-clean programs, shared coefficients, tunables keeping the layout, the `spi_map` names,
//!   serde, Compatible lowering and a cost ratchet (savings printed).

use sigma100::compile::{compile_ic, CompiledProgram};
use sigma100::native::{self, Crossfade, Demux, Mixer, Mux, NativeBlock, NativeGen};
use sigma100::optimise::{self, CompilerMode};
use sigma100::schematic::{Boundary, Ic, PinRef};
use sigma100::sim::Sim;
use sigma100::Q5_23;

/// `digout` channels in SigmaStudio's listing order (DAC0..3, then DIG0..7).
const DIGOUTS: [u16; 12] = [8, 9, 10, 11, 0, 1, 2, 3, 4, 5, 6, 7];

/// Serial input channels every rig enables.
const SERIAL: u16 = 8;

/// One LSB of a 5.23 word as an f64.
const LSB: f64 = 1.0 / (1u32 << 23) as f64;

/// Pseudo-random 5.23 words in ±0.125 plus a ±0.45 step every 97 samples.
fn signal(seed: u64) -> impl FnMut(usize) -> i64 {
    let mut x = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    move |n| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let noise = ((x >> 11) as i64 % (1 << 20)) - (1 << 19);
        let step = if (n / 97) % 2 == 0 { 3_774_873 } else { -3_774_873 };
        noise + if (n / 97) % 3 == 0 { step } else { 0 }
    }
}

/// The serial inputs of every sample, the same for every rig and run.
struct Feed(Vec<Box<dyn FnMut(usize) -> i64>>, Vec<Vec<i64>>);

impl Feed {
    fn new() -> Feed {
        Feed(
            (0..SERIAL).map(|c| Box::new(signal(c as u64 + 1)) as Box<dyn FnMut(usize) -> i64>).collect(),
            vec![],
        )
    }

    fn at(&mut self, n: usize) -> Vec<i64> {
        while self.1.len() <= n {
            let k = self.1.len();
            let v = self.0.iter_mut().map(|f| f(k)).collect();
            self.1.push(v);
        }
        self.1[n].clone()
    }
}

/// Whether `block`'s first input is a control (position / select) pin.
fn control_pin(block: &NativeBlock) -> bool {
    match block {
        NativeBlock::Mux(m) => m.select_pin,
        NativeBlock::Demux(d) => d.select_pin,
        NativeBlock::Crossfade(x) => x.position_pin,
        _ => false,
    }
}

/// A design around `block`: a `DCInpAlg` holding `control` on its control pin (if it has one),
/// every other input from a serial channel (inputs past the eighth through a `Gain1940AlgNS`, so
/// every input differs), every output to a `digout`.
struct Rig {
    ic: Ic,
    cell: u32,
    /// The ids the design had before lowering (everything else in a lowered design is reference).
    max_id: u32,
}

fn rig(block: &NativeBlock, control: f64) -> Rig {
    let (ins, outs) = block.generator().pins();
    assert!(outs.len() <= DIGOUTS.len(), "{}: too many outputs to observe", block.class());
    let mut ic = Ic::new();
    let inp = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: SERIAL });
    let ctl = control_pin(block).then(|| ic.add("DCInpAlg", vec![control]));
    let data = ins.len() - ctl.is_some() as usize;
    let sources: Vec<PinRef> = (0..data)
        .map(|i| {
            let serial = PinRef { cell: inp, pin: (i % SERIAL as usize) as u16 + 1 };
            if i < SERIAL as usize {
                return serial;
            }
            let g = ic.add("Gain1940AlgNS", vec![0.9 - 0.13 * (i - SERIAL as usize) as f64]);
            ic.connect(serial, PinRef { cell: g, pin: 1 });
            PinRef { cell: g, pin: 2 }
        })
        .collect();
    let cell = ic.add_native(block.clone());
    let mut pin = 1;
    if let Some(c) = ctl {
        ic.connect(PinRef { cell: c, pin: 1 }, PinRef { cell, pin });
        pin += 1;
    }
    for s in sources {
        ic.connect(s, PinRef { cell, pin });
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

/// Write a `param_diff` into a running core, as Live tuning does through safeload.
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

/// Class A: `a` and `b` (the same design before and after a tunable change) compiled natively and
/// lowered produce identical words on every output, for `len` samples on each side of the change,
/// which is applied mid-run as a `param_diff`. Returns the native outputs and the inputs.
fn class_a(what: &str, a: &Ic, b: &Ic, len: usize) -> (Vec<[i64; 12]>, Vec<Vec<i64>>) {
    let (na, ra) = (compile(a, what), compile(&lowered(a), what));
    let (nb, rb) = (compile(b, what), compile(&lowered(b), what));
    assert!(nb.same_layout(&na) && rb.same_layout(&ra), "{what}: a tunable changed the layout");
    let (dn, dr) = (nb.param_diff(&na), rb.param_diff(&ra));
    assert!(!dn.is_empty() && !dr.is_empty(), "{what}: nothing changed");
    let (mut sn, mut sr) = (Sim::new(&na), Sim::new(&ra));
    let mut feed = Feed::new();
    let mut out = Vec::with_capacity(2 * len);
    let mut inputs = Vec::with_capacity(2 * len);
    for n in 0..2 * len {
        if n == len {
            apply_diff(&mut sn, &dn);
            apply_diff(&mut sr, &dr);
        }
        let x = feed.at(n);
        let (on, or) = (sn.run(1, |_| x.clone()), sr.run(1, |_| x.clone()));
        assert_eq!(on, or, "{what}: sample {n}");
        out.push(on[0]);
        inputs.push(x);
    }
    assert!(out.iter().any(|o| o.iter().any(|&w| w != 0)), "{what}: silent");
    (out, inputs)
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

// ---- Mixer ----

fn mixer(inputs: u16, outputs: u16, clickless: bool) -> Mixer {
    let mut m = Mixer { inputs, outputs, clickless, ..Mixer::default() };
    for o in 0..outputs as usize {
        for i in 0..inputs as usize {
            // Distinct gains, some off, some boosted.
            let g = match (o * 7 + i * 3) % 6 {
                0 => None,
                1 => Some(6.0),
                k => Some(-(k as f64) * 2.5),
            };
            m.set_gain_db(o, i, g);
        }
    }
    m
}

fn retune_mixer(m: &Mixer) -> Mixer {
    let mut t = m.clone();
    for o in 0..m.outputs as usize {
        for i in 0..m.inputs as usize {
            t.set_gain_db(o, i, if (o + i) % 4 == 3 { None } else { Some(-1.5 * (o + 2 * i) as f64) });
        }
    }
    t
}

fn mixer_configs() -> Vec<Mixer> {
    let sizes = [(1, 1), (2, 1), (4, 1), (4, 2), (3, 5), (15, 3), (2, 12)];
    sizes.iter().flat_map(|&(m, k)| [mixer(m, k, false), mixer(m, k, true)]).collect()
}

#[test]
fn mixer_is_bit_identical_to_sigmastudios_matrix_mixer() {
    for m in mixer_configs() {
        let what = m.structure_key();
        let a = rig(&NativeBlock::Mixer(m.clone()), 0.0);
        let b = rig(&NativeBlock::Mixer(retune_mixer(&m)), 0.0);
        let len = if m.clickless { 3000 } else { 400 };
        class_a(&what, &a.ic, &b.ic, len);
    }
}

/// Without slew the block's program is the `NxNMixer1940Alg` rows', word for word.
#[test]
fn mixer_program_is_the_matrix_mixer_rows() {
    for m in mixer_configs().into_iter().filter(|m| !m.clickless) {
        let r = rig(&NativeBlock::Mixer(m.clone()), 0.0);
        let native = compile_ic(&r.ic).unwrap();
        let reference = compile_ic(&lowered(&r.ic)).unwrap();
        let cell = |p: &CompiledProgram| p.cell_cost.iter().find(|c| c.cell == r.cell).unwrap().instructions;
        assert_eq!(cell(&native) as usize, (m.inputs as usize + 2) * m.outputs as usize);
        assert_eq!(native.params, reference.params, "{}", m.structure_key());
        assert_eq!(native.program, reference.program, "{}", m.structure_key());
    }
}

/// The same mix built from SigmaStudio's generic cells: a `Gain1940AlgNS` per crosspoint and an
/// `AdderAlg` per output.
fn gain_adder(m: &Mixer) -> (Ic, Vec<u32>) {
    let (mi, k) = (m.inputs as usize, m.outputs as usize);
    let mut ic = Ic::new();
    let inp = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: SERIAL });
    let mut cells = Vec::new();
    for (o, &digout) in DIGOUTS.iter().enumerate().take(k) {
        let adder =
            if mi >= 2 { ic.add_repeated("AdderAlg", vec![], mi as u16) } else { ic.add("AdderAlg", vec![]) };
        let rep = if mi >= 2 { mi as u16 } else { 0 };
        for i in 0..mi {
            let g = ic.add("Gain1940AlgNS", vec![Mixer::linear(m.gain_db(o, i))]);
            ic.connect(PinRef { cell: inp, pin: i as u16 + 1 }, PinRef { cell: g, pin: 1 });
            let pin = sigma100::support::schematic_pin("AdderAlg", rep, true, i);
            ic.connect(PinRef { cell: g, pin: 2 }, PinRef { cell: adder, pin });
            cells.push(g);
        }
        // Gains first, then the adder (emission order follows the cell list).
        let pos = ic.cells.iter().position(|c| c.id == adder).unwrap();
        let a = ic.cells.remove(pos);
        ic.cells.push(a);
        let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout });
        let pin = sigma100::support::schematic_pin("AdderAlg", rep, false, 0);
        ic.connect(PinRef { cell: adder, pin }, PinRef { cell: out, pin: 1 });
        cells.push(adder);
    }
    (ic, cells)
}

/// Class B against gain cells + adders: they round every crosspoint on its store, the mixer once,
/// so the mixer is 0..=M−1 LSB above (floor rounding never makes the sum of the rounded terms
/// larger). No saturation in this test (gains ≤ 0 dB, |inputs| ≤ 0.6).
#[test]
fn mixer_is_within_m_minus_1_lsb_of_gains_and_adders() {
    for (mi, k) in [(1, 1), (2, 1), (4, 1), (8, 2), (5, 3)] {
        let mut m = mixer(mi, k, false);
        for o in 0..k as usize {
            for i in 0..mi as usize {
                m.set_gain_db(o, i, m.gain_db(o, i).map(|g| -g.abs() - 0.7 * i as f64));
            }
        }
        let r = rig(&NativeBlock::Mixer(m.clone()), 0.0);
        let (native, (reference, _)) = (compile_ic(&r.ic).unwrap(), gain_adder(&m));
        let reference = compile_ic(&reference).unwrap();
        let (mut sn, mut sr) = (Sim::new(&native), Sim::new(&reference));
        let mut feed = Feed::new();
        let (mut lo, mut hi) = (i64::MAX, i64::MIN);
        for n in 0..2000 {
            let x = feed.at(n);
            let (on, or) = (sn.run(1, |_| x.clone()), sr.run(1, |_| x.clone()));
            for &d in DIGOUTS.iter().take(k as usize) {
                let e = on[0][d as usize] - or[0][d as usize];
                lo = lo.min(e);
                hi = hi.max(e);
            }
        }
        assert!(lo >= 0 && hi < mi as i64, "{mi}→{k}: mixer − gains+adder in {lo}..={hi} LSB");
        println!(
            "Mixer {mi}→{k} vs Gain1940AlgNS+AdderAlg: difference {lo}..={hi} LSB (bound 0..={})",
            mi - 1
        );
    }
}

// ---- Crossfade ----

fn crossfades() -> Vec<Crossfade> {
    [1u16, 2, 4, 11]
        .iter()
        .flat_map(|&channels| {
            [false, true].map(|position_pin| Crossfade { channels, position: 0.2, slew: 9, position_pin })
        })
        .collect()
}

#[test]
fn crossfade_is_bit_identical_to_xfadealg() {
    for x in crossfades() {
        let what = x.structure_key();
        let a = rig(&NativeBlock::Crossfade(x.clone()), 0.2);
        // A new position (and, with a parameter position, a new slew) or a new control value.
        let t = Crossfade { position: 0.85, slew: 7, ..x.clone() };
        let b = rig(&NativeBlock::Crossfade(t), 0.85);
        let len = 6000;
        let (out, ins) = class_a(&what, &a.ic, &b.ic, len);
        // Channel 0 settles on position·B + (1 − position)·A (A = the first data input, serial 0;
        // B = serial `channels`), and moves gradually after the change.
        let n = x.channels as usize;
        if 2 * n <= SERIAL as usize {
            let o = |k: usize| out[k][DIGOUTS[0] as usize] as f64;
            let mix = |k: usize, p: f64| p * ins[k][n] as f64 + (1.0 - p) * ins[k][0] as f64;
            assert!(
                (o(len - 1) - mix(len - 1, 0.2)).abs() < 200.0,
                "{what}: {} vs {}",
                o(len - 1),
                mix(len - 1, 0.2)
            );
            assert!((o(len) - mix(len, 0.85)).abs() > 1000.0, "{what}: jumped");
            assert!((o(2 * len - 1) - mix(2 * len - 1, 0.85)).abs() < 200.0, "{what}: settled");
        }
    }
}

/// With its position on a pin the block is `XFadeAlg` grown to N channels, word for word.
#[test]
fn crossfade_with_a_position_pin_is_xfadealg_word_for_word() {
    for channels in [1u16, 2, 5] {
        let x = Crossfade { channels, position_pin: true, ..Crossfade::default() };
        let r = rig(&NativeBlock::Crossfade(x), 0.5);
        assert_eq!(compile_ic(&r.ic).unwrap().program, compile_ic(&lowered(&r.ic)).unwrap().program);
    }
}

// ---- Mux ----

fn muxes() -> Vec<Mux> {
    let mut v = Vec::new();
    for (channels, inputs) in [(1, 2), (2, 3), (1, 15), (3, 4), (8, 2)] {
        for clickless in [false, true] {
            for select_pin in [false, true] {
                v.push(Mux { channels, inputs, clickless, select_pin, select: 1, slew: 8 });
            }
        }
    }
    v
}

fn index(k: u16) -> f64 {
    k as f64 * LSB
}

#[test]
fn mux_is_bit_identical_to_sigmastudios_index_mux() {
    for m in muxes() {
        let what = m.structure_key();
        let len = if m.clickless { 4000 } else { 300 };
        let a = rig(&NativeBlock::Mux(m.clone()), index(1));
        // Select another input (and a faster crossfade).
        let t = Mux { select: 0, slew: 7, ..m.clone() };
        let b = rig(&NativeBlock::Mux(t), index(0));
        let (out, ins) = class_a(&what, &a.ic, &b.ic, len);
        // Which serial channel feeds source d of channel 0 (inputs past the 8th aren't serial).
        let k = m.channels as usize;
        let serial = |d: usize| d * k;
        let o = |n: usize| out[n][DIGOUTS[0] as usize];
        // Settled on source 1 before the change, then on source 0. A settled crossfade still sums
        // two rounded voices, so it can sit 1 LSB off its source.
        let tol = m.clickless as i64;
        if serial(1) < SERIAL as usize {
            assert!((o(len - 1) - ins[len - 1][serial(1)]).abs() <= tol, "{what}: source 1");
        }
        assert!((o(2 * len - 1) - ins[2 * len - 1][0]).abs() <= tol, "{what}: source 0");
        if m.clickless {
            // A crossfade: right after the change the output is neither source.
            assert!((o(len + 1) - ins[len + 1][0]).abs() > 1000, "{what}: jumped");
        } else {
            assert_eq!(o(len), ins[len][0], "{what}: switched at once");
        }
    }
}

/// A clickless mux with its select on a pin is the optimiser's shared crossfade over K
/// `DCinputmuxAlgSlew` cells, word for word.
#[test]
fn clickless_mux_is_the_optimisers_shared_crossfade() {
    for (channels, inputs) in [(2, 2), (2, 3), (3, 4)] {
        let m = Mux { channels, inputs, clickless: true, select_pin: true, ..Mux::default() };
        let r = rig(&NativeBlock::Mux(m), index(1));
        let (opt, report) = optimise::compile(&lowered(&r.ic), CompilerMode::Optimised).unwrap();
        assert_eq!(report.shared_muxes, [channels as usize]);
        assert_eq!(compile_ic(&r.ic).unwrap().program, opt.program, "{channels}×{inputs}");
    }
}

/// With the default slew rate a clickless mux with a parameter select is SigmaStudio's Mux Switch
/// (`monoMuxSwSlew`, `StMuxSwSlew`) sample for sample, across a selection change.
#[test]
fn clickless_mux_matches_sigmastudios_mux_switch() {
    for (channels, class) in [(1u16, "monoMuxSwSlew"), (2, "StMuxSwSlew")] {
        for inputs in [2u16, 3] {
            let m = Mux { channels, inputs, clickless: true, select: 2.min(inputs - 1), ..Mux::default() };
            let native = |m: &Mux| compile_ic(&rig(&NativeBlock::Mux(m.clone()), 0.0).ic).unwrap();
            let sigma = |sel: u16| {
                let mut ic = Ic::new();
                let inp = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: SERIAL });
                let c = ic.add_repeated(class, vec![index(sel)], inputs);
                for j in 0..(channels * inputs) as usize {
                    let pin = sigma100::support::schematic_pin(class, inputs, true, j);
                    ic.connect(PinRef { cell: inp, pin: j as u16 + 1 }, PinRef { cell: c, pin });
                }
                for (ch, &digout) in DIGOUTS.iter().enumerate().take(channels as usize) {
                    let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout });
                    let pin = sigma100::support::schematic_pin(class, inputs, false, ch);
                    ic.connect(PinRef { cell: c, pin }, PinRef { cell: o, pin: 1 });
                }
                compile_ic(&ic).unwrap()
            };
            let (na, sa) = (native(&m), sigma(m.select));
            let (nb, sb) = (native(&Mux { select: 0, ..m.clone() }), sigma(0));
            let (mut x, mut y) = (Sim::new(&na), Sim::new(&sa));
            let mut feed = Feed::new();
            for n in 0..12_000 {
                if n == 6000 {
                    apply_diff(&mut x, &nb.param_diff(&na));
                    apply_diff(&mut y, &sb.param_diff(&sa));
                }
                let v = feed.at(n);
                assert_eq!(x.run(1, |_| v.clone()), y.run(1, |_| v.clone()), "{class}({inputs}) sample {n}");
            }
        }
    }
}

// ---- Demux ----

fn demuxes() -> Vec<Demux> {
    let mut v = Vec::new();
    for (channels, outputs) in [(1, 2), (1, 4), (2, 3), (3, 4), (1, 12)] {
        for select_pin in [false, true] {
            v.push(Demux { channels, outputs, select_pin, select: 0 });
        }
    }
    v
}

#[test]
fn demux_is_bit_identical_to_indexdemuxalg() {
    for d in demuxes() {
        let what = d.structure_key();
        let a = rig(&NativeBlock::Demux(d.clone()), index(0));
        let last = d.outputs - 1;
        let b = rig(&NativeBlock::Demux(Demux { select: last, ..d.clone() }), index(last));
        let (out, ins) = class_a(&what, &a.ic, &b.ic, 200);
        // Destination 0, then the last one, carries channel 0's input (serial 0); the others are 0.
        let k = d.channels as usize;
        for (n, sel) in [(199, 0), (399, last as usize)] {
            for dst in 0..d.outputs as usize {
                let w = out[n][DIGOUTS[dst * k] as usize];
                assert_eq!(w, if dst == sel { ins[n][0] } else { 0 }, "{what}: output {dst} at {n}");
            }
        }
    }
}

// ---- Shared properties ----

fn every_block() -> Vec<NativeBlock> {
    let mut v: Vec<NativeBlock> = mixer_configs().into_iter().map(NativeBlock::Mixer).collect();
    v.extend(crossfades().into_iter().map(NativeBlock::Crossfade));
    v.extend(muxes().into_iter().map(NativeBlock::Mux));
    v.extend(demuxes().into_iter().map(NativeBlock::Demux));
    v
}

/// Every tunable of a block changed.
fn retuned(b: &NativeBlock) -> NativeBlock {
    match b {
        NativeBlock::Mixer(m) => NativeBlock::Mixer(retune_mixer(m)),
        NativeBlock::Crossfade(x) => {
            NativeBlock::Crossfade(Crossfade { position: 0.6, slew: 4, ..x.clone() })
        }
        NativeBlock::Mux(m) => NativeBlock::Mux(Mux { select: 0, slew: 15, ..m.clone() }),
        NativeBlock::Demux(d) => NativeBlock::Demux(Demux { select: d.outputs - 1, ..d.clone() }),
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
        let r = rig(b, 0.0);
        let q = compile_ic(&rig(&retuned(b), 0.0).ic).unwrap();
        assert!(q.same_layout(p), "{key}");
        let diff = q.param_diff(p);
        let prefix = native::spi_name(b.class(), 1, "");
        let mine: Vec<u16> = p.spi_map.iter().filter(|(n, _)| n.starts_with(&prefix)).map(|e| e.1).collect();
        assert!(!diff.is_empty() || p.params.iter().all(|(a, _)| !mine.contains(a)), "{key}");
        assert!(diff.iter().all(|(a, _)| mine.contains(a)), "{key}: {diff:?}");
        assert_eq!(compile_ic(&r.ic).unwrap().program, p.program);
        for (c, s) in blocks.iter().zip(&progs) {
            if b.class() == c.class() {
                let same = key == c.generator().structure_key();
                assert_eq!(same, p.same_layout(s), "{key} vs {}", c.generator().structure_key());
            }
        }
    }
}

/// Channels share one set of coefficients: a K-channel mux, demux or crossfade takes as many
/// parameter words as a mono one.
#[test]
fn channels_share_coefficients() {
    let words = |b: NativeBlock| {
        let r = rig(&b, 0.0);
        let p = compile_ic(&r.ic).unwrap();
        p.cell_cost.iter().find(|c| c.cell == r.cell).unwrap().coeffs as usize
    };
    for clickless in [false, true] {
        let m = |channels| NativeBlock::Mux(Mux { channels, inputs: 3, clickless, ..Mux::default() });
        assert_eq!(words(m(1)), words(m(4)));
        assert_eq!(words(m(1)), 1 + 2 * clickless as usize);
    }
    let d = |channels| NativeBlock::Demux(Demux { channels, outputs: 3, ..Demux::default() });
    assert_eq!((words(d(1)), words(d(3))), (1, 1));
    let x = |channels| NativeBlock::Crossfade(Crossfade { channels, ..Crossfade::default() });
    assert_eq!((words(x(1)), words(x(11))), (2, 2));
    assert_eq!(words(NativeBlock::Mixer(mixer(4, 3, true))), 12);
}

/// The `spi_map` names are an API for MCU code and `retune`: `{Block}{ord}_{coeff}`.
#[test]
fn spi_map_names_are_stable() {
    let mut ic = Ic::new();
    let inp = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
    let mx = ic.add_native(NativeBlock::Mixer(Mixer { inputs: 2, outputs: 2, ..Mixer::default() }));
    let xf = ic.add_native(NativeBlock::Crossfade(Crossfade { channels: 2, ..Crossfade::default() }));
    let mux = ic.add_native(NativeBlock::Mux(Mux { clickless: true, ..Mux::default() }));
    let dmx = ic.add_native(NativeBlock::Demux(Demux::default()));
    let mux2 = ic.add_native(NativeBlock::Mux(Mux::default()));
    for p in 1..=2 {
        ic.connect(PinRef { cell: inp, pin: p }, PinRef { cell: mx, pin: p });
    }
    for p in 1..=4 {
        ic.connect(PinRef { cell: mx, pin: 3 + (p - 1) % 2 }, PinRef { cell: xf, pin: p });
    }
    ic.connect(PinRef { cell: xf, pin: 5 }, PinRef { cell: mux, pin: 1 });
    ic.connect(PinRef { cell: xf, pin: 6 }, PinRef { cell: mux, pin: 2 });
    ic.connect(PinRef { cell: mux, pin: 3 }, PinRef { cell: dmx, pin: 1 });
    ic.connect(PinRef { cell: dmx, pin: 2 }, PinRef { cell: mux2, pin: 1 });
    ic.connect(PinRef { cell: dmx, pin: 3 }, PinRef { cell: mux2, pin: 2 });
    let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
    ic.connect(PinRef { cell: mux2, pin: 3 }, PinRef { cell: o, pin: 1 });
    let p = compile_ic(&ic).unwrap();
    let got: Vec<&str> = p.spi_map.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        got,
        [
            "Mixer1_gain_out1_in1",
            "Mixer1_gain_out1_in2",
            "Mixer1_gain_out2_in1",
            "Mixer1_gain_out2_in2",
            "Crossfade1_position",
            "Crossfade1_step",
            "Mux1_select",
            "Mux1_step",
            "Mux1_stepcomplement",
            "Demux1_select",
            "Mux2_select",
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
    let m: NativeBlock =
        serde_json::from_str(r#"{"Mixer": {"inputs": 3, "gains_db": [[-6.0, null]], "x": 1}}"#).unwrap();
    let mut want = Mixer { inputs: 3, ..Mixer::default() };
    want.set_gain_db(0, 0, Some(-6.0));
    want.set_gain_db(0, 1, None);
    assert_eq!(m, NativeBlock::Mixer(want.clone()));
    assert_eq!(want.coeff_values(), [Mixer::linear(Some(-6.0)), 0.0, 1.0]);
    for (json, block) in [
        (r#"{"Mixer": {}}"#, NativeBlock::Mixer(Mixer::default())),
        (r#"{"Crossfade": {}}"#, NativeBlock::Crossfade(Crossfade::default())),
        (r#"{"Mux": {"channels": 2}}"#, NativeBlock::Mux(Mux { channels: 2, ..Mux::default() })),
        (r#"{"Demux": {"later": true}}"#, NativeBlock::Demux(Demux::default())),
    ] {
        assert_eq!(serde_json::from_str::<NativeBlock>(json).unwrap(), block);
    }
}

/// Compatible mode compiles the reference cells; Optimised compiles the generators.
#[test]
fn compatible_mode_lowers_to_sigmastudio_cells() {
    for b in every_block() {
        let key = b.generator().structure_key();
        let r = rig(&b, 0.0);
        let (compat, _) = optimise::compile(&r.ic, CompilerMode::Compatible).unwrap();
        let low = lowered(&r.ic);
        assert_eq!(compat.program, compile_ic(&low).unwrap().program, "{key}");
        assert!(low.cells.iter().all(|c| !native::is_native(&c.cell_type)), "{key}");
        let (opt, _) = optimise::compile(&r.ic, CompilerMode::Optimised).unwrap();
        assert_eq!(opt.program, compile_ic(&r.ic).unwrap().program, "{key}");
    }
}

/// Cost ratchet: never more instructions, data or parameter words than the reference cells. The
/// savings are printed (`cargo test --test native_mix -- --nocapture`).
#[test]
fn mixing_blocks_cost_no_more_than_their_references() {
    for b in every_block() {
        let key = b.generator().structure_key();
        let r = rig(&b, 0.0);
        let (n, rf) = costs(&r);
        assert!(n.0 <= rf.0 && n.1 <= rf.1 && n.2 <= rf.2, "{key}: {n:?} > {rf:?}");
        println!("{key}: native {n:?} vs reference {rf:?} (instructions, data, parameters)");
        match &b {
            NativeBlock::Mux(m) if m.channels > 1 || !m.select_pin => assert!(n.0 < rf.0, "{key}"),
            NativeBlock::Demux(d) if d.channels > 1 || !d.select_pin => assert!(n.0 < rf.0, "{key}"),
            NativeBlock::Crossfade(x) if !x.position_pin => assert!(n.0 < rf.0, "{key}"),
            _ => {}
        }
    }
    // Against a gain per crosspoint plus an adder per output.
    for (mi, k) in [(2, 1), (4, 1), (4, 2), (8, 8)] {
        let m = mixer(mi, k, false);
        let r = rig(&NativeBlock::Mixer(m.clone()), 0.0);
        let n = compile_ic(&r.ic).unwrap();
        let n = n.cell_cost.iter().find(|c| c.cell == r.cell).unwrap();
        let (ga, cells) = gain_adder(&m);
        let g = compile_ic(&ga).unwrap();
        let (i, d): (u16, u16) = g
            .cell_cost
            .iter()
            .filter(|c| cells.contains(&c.cell))
            .fold((0, 0), |(i, d), c| (i + c.instructions, d + c.data));
        assert!(n.instructions < i && n.data <= d);
        println!(
            "Mixer {mi}→{k}: {} instructions, {} data vs Gain1940AlgNS + AdderAlg: {i} instructions, {d} data",
            n.instructions, n.data
        );
    }
}

/// Presets build their class and compile.
#[test]
fn presets_compile() {
    let labels = ["Mixer 2→1", "Stereo mixer 4→2", "Crossfade", "Mux", "Mux (clickless)", "Demux"];
    for label in labels {
        let p = native::PRESETS.iter().find(|p| p.label == label).unwrap_or_else(|| panic!("{label}"));
        for ch in [1, 2] {
            let b = (p.build)(ch);
            assert_eq!(b.class(), p.class);
            compile(&rig(&b, 0.0).ic, label);
        }
    }
}

/// The generators' controls address declared coefficients.
#[test]
fn controls_address_declared_coefficients() {
    for b in every_block() {
        let key = b.generator().structure_key();
        let r = rig(&b, 0.0);
        let names = sigma100::compile::coeff_names(r.ic.cell(r.cell).unwrap()).unwrap();
        let g = b.generator();
        assert_eq!(g.coeff_values().len(), names.len(), "{key}");
        for (k, c) in g.controls().iter().enumerate() {
            assert!(c.coeffs.iter().all(|&i| i < names.len()), "{key}: {}", c.label);
            assert!(g.control_value(k).is_some(), "{key}");
        }
        assert!(g.control_value(g.controls().len()).is_none(), "{key}");
    }
}

/// A SigmaStudio cell `class` at `repeat` units with `params`, wired as [`rig`] wires a block: a
/// `DCInpAlg` holding `select` on its I0 (if given), serial channels on its other `ins` inputs, its
/// `outs` outputs on `digout`s.
fn sigma_rig(class: &str, repeat: u16, params: Vec<f64>, ins: usize, outs: usize, select: Option<f64>) -> Ic {
    let mut ic = Ic::new();
    let inp = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: SERIAL });
    let dc = select.map(|v| ic.add("DCInpAlg", vec![v]));
    let c = if repeat >= 2 { ic.add_repeated(class, params, repeat) } else { ic.add(class, params) };
    let rep = if repeat >= 2 { repeat } else { 0 };
    let pin = |is_input, k| sigma100::support::schematic_pin(class, rep, is_input, k);
    if let Some(dc) = dc {
        ic.connect(PinRef { cell: dc, pin: 1 }, PinRef { cell: c, pin: pin(true, 0) });
    }
    let first = dc.is_some() as usize;
    for j in 0..ins {
        ic.connect(PinRef { cell: inp, pin: j as u16 + 1 }, PinRef { cell: c, pin: pin(true, j + first) });
    }
    for (k, &digout) in DIGOUTS.iter().enumerate().take(outs) {
        let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout });
        ic.connect(PinRef { cell: c, pin: pin(false, k) }, PinRef { cell: o, pin: 1 });
    }
    ic
}

/// A two-channel mux / demux is SigmaStudio's stereo index mux / demux (`DCinputmux_stereo_Alg`,
/// `StereoIndexDemuxAlg`, whose buffers interleave the channels and double the index) sample for
/// sample, across a selection change.
#[test]
fn two_channel_mux_and_demux_match_sigmastudios_stereo_cells() {
    for n in [2u16, 3, 4] {
        let mux = Mux { channels: 2, inputs: n, select_pin: true, ..Mux::default() };
        let demux = Demux { channels: 2, outputs: n, select_pin: true, ..Demux::default() };
        let cases = [
            (NativeBlock::Mux(mux), "DCinputmux_stereo_Alg", 2 * n as usize, 2),
            (NativeBlock::Demux(demux), "StereoIndexDemuxAlg", 2, 2 * n as usize),
        ];
        for (block, class, ins, outs) in cases {
            let what = format!("{class}({n})");
            let (na, nb) = (rig(&block, index(n - 1)).ic, rig(&block, index(0)).ic);
            let (sa, sb) = {
                let sigma = |sel: u16| sigma_rig(class, n, vec![], ins, outs, Some(index(sel)));
                (sigma(n - 1), sigma(0))
            };
            let (na, nb, sa, sb) =
                (compile(&na, &what), compile(&nb, &what), compile(&sa, &what), compile(&sb, &what));
            let (mut x, mut y) = (Sim::new(&na), Sim::new(&sa));
            let mut feed = Feed::new();
            for k in 0..400 {
                if k == 200 {
                    apply_diff(&mut x, &nb.param_diff(&na));
                    apply_diff(&mut y, &sb.param_diff(&sa));
                }
                let v = feed.at(k);
                let (ox, oy) = (x.run(1, |_| v.clone()), y.run(1, |_| v.clone()));
                assert_eq!(ox, oy, "{what}: sample {k}");
                assert!(ox[0].iter().any(|&w| w != 0), "{what}: silent");
            }
        }
    }
}

/// SigmaStudio's one-output mixers are the mixer with one row: per-input gains
/// (`MultCtrlMixer1940Alg`, clickless `MultCtrlMixerSlewAlg`), one gain for every input
/// (`SingleCtrlMixer1940`, `SingleCtrlMixerNEW1940`, clickless `SingleCtrlMixerSLEW`: equal ramps
/// evolve identically) and the adder (`AdderAlg`, every gain 0 dB), sample for sample across a gain
/// change.
#[test]
fn one_row_mixer_matches_sigmastudios_mixers() {
    for m in [1u16, 3, 5] {
        let per = |k: u16| (0..m).map(|i| -2.0 * (i + k) as f64).collect::<Vec<f64>>();
        let one = |k: u16| vec![-3.0 * k as f64; m as usize];
        let cases = [
            ("MultCtrlMixer1940Alg", false, true, per(0), per(2)),
            ("MultCtrlMixerSlewAlg", true, true, per(0), per(2)),
            ("SingleCtrlMixer1940", false, false, one(1), one(2)),
            ("SingleCtrlMixerNEW1940", false, false, one(1), one(2)),
            ("SingleCtrlMixerSLEW", true, false, one(1), one(2)),
            ("AdderAlg", false, false, one(0), one(0)),
        ];
        for (class, clickless, per_input, a, b) in cases {
            let what = format!("{class}({m})");
            let block = |g: &[f64]| {
                let mut x = Mixer { inputs: m, outputs: 1, clickless, ..Mixer::default() };
                for (i, &d) in g.iter().enumerate() {
                    x.set_gain_db(0, i, Some(d));
                }
                compile(&rig(&NativeBlock::Mixer(x), 0.0).ic, &what)
            };
            let sigma = |g: &[f64]| {
                let params = match class {
                    "AdderAlg" => vec![],
                    _ if per_input => g.iter().map(|&d| Mixer::linear(Some(d))).collect(),
                    _ => vec![Mixer::linear(Some(g[0]))],
                };
                compile(&sigma_rig(class, m, params, m as usize, 1, None), &what)
            };
            let (na, nb, sa, sb) = (block(&a), block(&b), sigma(&a), sigma(&b));
            let (mut x, mut y) = (Sim::new(&na), Sim::new(&sa));
            let mut feed = Feed::new();
            for k in 0..3000 {
                if k == 1000 {
                    apply_diff(&mut x, &nb.param_diff(&na));
                    apply_diff(&mut y, &sb.param_diff(&sa));
                }
                let v = feed.at(k);
                assert_eq!(x.run(1, |_| v.clone()), y.run(1, |_| v.clone()), "{what}: sample {k}");
            }
        }
    }
}
