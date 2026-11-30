//! The mixer / router (`Native.Mixer`, every output a Mix, Select, Crossfade or Route) against its
//! SigmaStudio references (docs/internals/NATIVE.md):
//!
//! - class A against `reference()` per mode and mixed in one block (matrix-mixer rows,
//!   `MultCtrlMixerSlewAlg`, `XFadeAlg`, `DCinputmuxAlg(Slew)`, `IndexDemuxAlg`), at several sizes
//!   and channel counts: every output word of every sample identical, across mid-run parameter
//!   changes written as `param_diff`s (crosspoint gains, positions, selections, slew rates), so
//!   clickless ramps match sample for sample;
//! - class A against `monoMuxSwSlew` / `StMuxSwSlew`, the stereo index mux / demux and the
//!   one-output mixers; word for word against the matrix-mixer rows, `XFadeAlg` and the optimiser's
//!   shared crossfade (`OptMuxSlew`);
//! - class B against a gain per crosspoint plus an adder per output: 0..=M−1 LSB, never below;
//! - functional checks (a selection switches at once or crossfades and settles, a crossfade
//!   settles on `position·B + (1 − position)·A`, a route zeroes the other outputs);
//! - hazard-clean programs, shared coefficients, tunables keeping the layout, the `spi_map` names,
//!   serde and the replaced blocks' migration, Compatible lowering and a cost ratchet (savings
//!   printed, also against separate blocks).

use sigma100::compile::{compile_ic, CompiledProgram};
use sigma100::native::mixer::{self, legacy::Legacy, Control, Mode, Output, Route};
use sigma100::native::{self, Mixer, NativeBlock, NativeGen};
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

/// A design around mixer `m`: a `DCInpAlg` holding `control` on each control pin, every other
/// input from a serial channel (inputs past the eighth through a `Gain1940AlgNS`, so every input
/// differs), every output to a `digout`.
struct Rig {
    ic: Ic,
    cell: u32,
    /// The ids the design had before lowering (everything else in a lowered design is reference).
    max_id: u32,
}

fn rig(m: &Mixer, control: f64) -> Rig {
    let block = NativeBlock::Mixer(m.clone());
    let (ins, outs) = block.generator().pins();
    assert!(outs.len() <= DIGOUTS.len(), "{}: too many outputs to observe", m.structure_key());
    let mut ic = Ic::new();
    let inp = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: SERIAL });
    let ctl: Vec<u32> = m.control_pins().iter().map(|_| ic.add("DCInpAlg", vec![control])).collect();
    let data = ins.len() - ctl.len();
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
    let cell = ic.add_native(block);
    let mut pin = 1;
    for c in ctl {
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

fn index(k: u16) -> f64 {
    k as f64 * LSB
}

// ---- Configurations ----

/// A matrix mix with distinct gains, some off, some boosted.
fn mixer(channels: u16, inputs: u16, outputs: u16, clickless: bool) -> Mixer {
    let mut m = Mixer::mix(channels, inputs, outputs);
    for o in 0..outputs as usize {
        m.out_mut(o).clickless = clickless;
        for i in 0..inputs as usize {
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

fn crossfade(channels: u16, pin: bool) -> Mixer {
    let mut m = Mixer::crossfade(channels);
    *m.out_mut(0) = Output { mode: Mode::Crossfade, pin, position: 0.2, slew: 9, ..Output::default() };
    m
}

fn mux(channels: u16, inputs: u16, clickless: bool, pin: bool) -> Mixer {
    let mut m = Mixer::select(channels, inputs, clickless);
    let x = m.out_mut(0);
    (x.pin, x.select, x.slew) = (pin, 1, 8);
    m
}

fn demux(channels: u16, outputs: u16, pin: bool) -> Mixer {
    Mixer { route: Route { pin, ..Route::default() }, ..Mixer::demux(channels, outputs) }
}

/// Several modes in one block: every output a different mode (two Route outputs).
fn mixed(channels: u16, pins: bool) -> Mixer {
    let mut m = mixer(channels, 3, 6, false);
    m.out_mut(0).clickless = true;
    *m.out_mut(1) = Output { mode: Mode::Select, select: 2, pin: pins, ..Output::default() };
    *m.out_mut(2) = Output { mode: Mode::Select, clickless: true, select: 1, slew: 7, ..Output::default() };
    *m.out_mut(3) =
        Output { mode: Mode::Crossfade, a: 2, b: 0, position: 0.4, slew: 8, pin: pins, ..Output::default() };
    *m.out_mut(4) = Output::new(Mode::Route);
    *m.out_mut(5) = Output::new(Mode::Route);
    m.route = Route { input: 1, pin: pins, select: 1 };
    m
}

/// A router: every output selecting (sharing one copy of the inputs), output 2 optionally on a
/// control pin.
fn router(channels: u16, n: u16, pin: bool) -> Mixer {
    let mut m = Mixer::router(channels, n);
    m.out_mut(1).pin = pin;
    m
}

/// Every tunable changed: gains, selections, positions, slew rates, the route.
fn retune(m: &Mixer) -> Mixer {
    let mut t = m.clone();
    let top = m.inputs.saturating_sub(1);
    for o in 0..m.outputs as usize {
        for i in 0..m.inputs as usize {
            t.set_gain_db(o, i, if (o + i) % 4 == 3 { None } else { Some(-1.5 * (o + 2 * i) as f64) });
        }
        let sel = m.selected(o);
        let x = t.out_mut(o);
        x.select = if sel == 0 { top } else { 0 };
        x.position = 0.85;
        x.slew = 7;
    }
    let routed = m.routed().len() as u16;
    t.route.select = if m.route_select() == 0 { routed.saturating_sub(1) } else { 0 };
    t
}

/// The control value a rig feeds, before and after [`retune`] (an index for Select / Route, a
/// position for Crossfade; one value for every control pin).
fn controls(m: &Mixer) -> (f64, f64) {
    match m.control_pins().first() {
        Some(Control::Position(_)) => (0.2, 0.85),
        Some(_) => (index(1), index(0)),
        None => (0.0, 0.0),
    }
}

fn mixers() -> Vec<Mixer> {
    let sizes = [
        (1, 1, 1),
        (1, 2, 1),
        (1, 4, 1),
        (1, 4, 2),
        (1, 3, 5),
        (1, 15, 3),
        (1, 2, 12),
        (2, 3, 2),
        (3, 2, 3),
        (5, 3, 2),
    ];
    sizes.iter().flat_map(|&(c, m, k)| [mixer(c, m, k, false), mixer(c, m, k, true)]).collect()
}

fn crossfades() -> Vec<Mixer> {
    [1u16, 2, 4, 8].iter().flat_map(|&c| [crossfade(c, false), crossfade(c, true)]).collect()
}

fn muxes() -> Vec<Mixer> {
    let mut v = Vec::new();
    for (channels, inputs) in [(1, 2), (2, 3), (1, 15), (3, 4), (8, 2)] {
        for clickless in [false, true] {
            for pin in [false, true] {
                v.push(mux(channels, inputs, clickless, pin));
            }
        }
    }
    v
}

fn demuxes() -> Vec<Mixer> {
    let mut v = Vec::new();
    for (channels, outputs) in [(1, 2), (1, 4), (2, 3), (3, 4), (1, 12)] {
        for pin in [false, true] {
            v.push(demux(channels, outputs, pin));
        }
    }
    v
}

fn combined() -> Vec<Mixer> {
    let mut v = vec![mixed(1, false), mixed(2, false), mixed(1, true), mixed(2, true)];
    v.extend([router(1, 4, false), router(2, 4, true), router(1, 3, true), router(3, 2, false)]);
    // Degenerate groups: a one-input Select, a one-output Route group, a crossfade of one input.
    let mut d = Mixer::mix(2, 1, 3);
    *d.out_mut(0) = Output::new(Mode::Select);
    *d.out_mut(1) = Output::new(Mode::Route);
    *d.out_mut(2) = Output::new(Mode::Crossfade);
    v.push(d);
    v
}

fn every_block() -> Vec<Mixer> {
    let mut v = mixers();
    v.extend(crossfades());
    v.extend(muxes());
    v.extend(demuxes());
    v.extend(combined());
    v
}

// ---- Class A per mode ----

/// Class A for one configuration, retuned mid-run.
fn check_class_a(m: &Mixer, len: usize) -> (Vec<[i64; 12]>, Vec<Vec<i64>>) {
    let what = m.structure_key();
    let (ca, cb) = controls(m);
    class_a(&what, &rig(m, ca).ic, &rig(&retune(m), cb).ic, len)
}

#[test]
fn mix_outputs_are_bit_identical_to_sigmastudios_matrix_mixer() {
    for m in mixers() {
        let clickless = m.out(0).clickless;
        check_class_a(&m, if clickless { 3000 } else { 400 });
    }
}

/// Without slew, one channel, the block's program is the `NxNMixer1940Alg` rows', word for word.
#[test]
fn mix_program_is_the_matrix_mixer_rows() {
    for m in mixers().into_iter().filter(|m| !m.out(0).clickless && m.channels == 1) {
        let r = rig(&m, 0.0);
        let native = compile_ic(&r.ic).unwrap();
        let reference = compile_ic(&lowered(&r.ic)).unwrap();
        let cell = |p: &CompiledProgram| p.cell_cost.iter().find(|c| c.cell == r.cell).unwrap().instructions;
        assert_eq!(cell(&native) as usize, (m.inputs as usize + 2) * m.outputs as usize);
        assert_eq!(native.params, reference.params, "{}", m.structure_key());
        assert_eq!(native.program, reference.program, "{}", m.structure_key());
    }
}

/// The same mix built from SigmaStudio's generic cells: a `Gain1940AlgNS` per crosspoint and an
/// `AdderAlg` per output (one channel).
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
fn mix_is_within_m_minus_1_lsb_of_gains_and_adders() {
    for (mi, k) in [(1, 1), (2, 1), (4, 1), (8, 2), (5, 3)] {
        let mut m = mixer(1, mi, k, false);
        for o in 0..k as usize {
            for i in 0..mi as usize {
                m.set_gain_db(o, i, m.gain_db(o, i).map(|g| -g.abs() - 0.7 * i as f64));
            }
        }
        let r = rig(&m, 0.0);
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

#[test]
fn crossfade_outputs_are_bit_identical_to_xfadealg() {
    for m in crossfades() {
        let what = m.structure_key();
        let len = 6000;
        let (out, ins) = check_class_a(&m, len);
        // Channel 0 settles on position·B + (1 − position)·A (A = input 1, serial 0; B = input 2,
        // serial `channels`), and moves gradually after the change.
        let n = m.channels as usize;
        if 2 * n <= SERIAL as usize {
            let o = |k: usize| out[k][DIGOUTS[0] as usize] as f64;
            let mix = |k: usize, p: f64| p * ins[k][n] as f64 + (1.0 - p) * ins[k][0] as f64;
            let settled = (o(len - 1) - mix(len - 1, 0.2)).abs();
            assert!(settled < 200.0, "{what}: {} vs {}", o(len - 1), mix(len - 1, 0.2));
            assert!((o(len) - mix(len, 0.85)).abs() > 1000.0, "{what}: jumped");
            assert!((o(2 * len - 1) - mix(2 * len - 1, 0.85)).abs() < 200.0, "{what}: settled");
        }
    }
}

/// With its position on a pin a Crossfade output is `XFadeAlg` grown to N channels, word for word.
#[test]
fn crossfade_with_a_position_pin_is_xfadealg_word_for_word() {
    for channels in [1u16, 2, 5] {
        let r = rig(&crossfade(channels, true), 0.5);
        assert_eq!(compile_ic(&r.ic).unwrap().program, compile_ic(&lowered(&r.ic)).unwrap().program);
    }
}

#[test]
fn select_outputs_are_bit_identical_to_sigmastudios_index_mux() {
    for m in muxes() {
        let what = m.structure_key();
        let clickless = m.out(0).clickless;
        let len = if clickless { 4000 } else { 300 };
        let (out, ins) = check_class_a(&m, len);
        // Which serial channel feeds source d of channel 0 (inputs past the 8th aren't serial).
        let k = m.channels as usize;
        let serial = |d: usize| d * k;
        let o = |n: usize| out[n][DIGOUTS[0] as usize];
        // Settled on source 1 before the change, then on source 0. A settled crossfade still sums
        // two rounded voices, so it can sit 1 LSB off its source.
        let tol = clickless as i64;
        if serial(1) < SERIAL as usize {
            assert!((o(len - 1) - ins[len - 1][serial(1)]).abs() <= tol, "{what}: source 1");
        }
        assert!((o(2 * len - 1) - ins[2 * len - 1][0]).abs() <= tol, "{what}: source 0");
        if clickless {
            // A crossfade: right after the change the output is neither source.
            assert!((o(len + 1) - ins[len + 1][0]).abs() > 1000, "{what}: jumped");
        } else {
            assert_eq!(o(len), ins[len][0], "{what}: switched at once");
        }
    }
}

/// A clickless Select output with its select on a pin is the optimiser's shared crossfade over K
/// `DCinputmuxAlgSlew` cells, word for word.
#[test]
fn clickless_select_is_the_optimisers_shared_crossfade() {
    for (channels, inputs) in [(2, 2), (2, 3), (3, 4)] {
        let r = rig(&mux(channels, inputs, true, true), index(1));
        let (opt, report) = optimise::compile(&lowered(&r.ic), CompilerMode::Optimised).unwrap();
        assert_eq!(report.shared_muxes, [channels as usize]);
        assert_eq!(compile_ic(&r.ic).unwrap().program, opt.program, "{channels}×{inputs}");
    }
}

/// With the default slew rate a clickless Select with a parameter select is SigmaStudio's Mux Switch
/// (`monoMuxSwSlew`, `StMuxSwSlew`) sample for sample, across a selection change.
#[test]
fn clickless_select_matches_sigmastudios_mux_switch() {
    for (channels, class) in [(1u16, "monoMuxSwSlew"), (2, "StMuxSwSlew")] {
        for inputs in [2u16, 3] {
            let at = |sel: u16| {
                let mut m = Mixer::select(channels, inputs, true);
                m.out_mut(0).select = sel;
                compile_ic(&rig(&m, 0.0).ic).unwrap()
            };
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
            let sel = 2.min(inputs - 1);
            let (na, sa) = (at(sel), sigma(sel));
            let (nb, sb) = (at(0), sigma(0));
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

#[test]
fn route_outputs_are_bit_identical_to_indexdemuxalg() {
    for m in demuxes() {
        let what = m.structure_key();
        let last = m.outputs - 1;
        // Destination 0, then the last one (by parameter or on the pin).
        let b = Mixer { route: Route { select: last, ..m.route.clone() }, ..m.clone() };
        let (out, ins) = class_a(&what, &rig(&m, index(0)).ic, &rig(&b, index(last)).ic, 200);
        // Destination 0, then the last one, carries channel 0's input (serial 0); the others are 0.
        let k = m.channels as usize;
        for (n, sel) in [(199, 0), (399, last as usize)] {
            for dst in 0..m.outputs as usize {
                let w = out[n][DIGOUTS[dst * k] as usize];
                assert_eq!(w, if dst == sel { ins[n][0] } else { 0 }, "{what}: output {dst} at {n}");
            }
        }
    }
}

/// Several modes in one block, routers sharing one copy of their inputs, degenerate groups: class
/// A, every tunable changed mid-run (clickless ramps included).
#[test]
fn combined_blocks_are_bit_identical_to_their_references() {
    for m in combined() {
        let (out, ins) = check_class_a(&m, 3000);
        // A router without pins: output k carries input k, then (retuned) the last input or input 0.
        if m.outs.iter().all(|x| x.mode == Mode::Select && !x.pin) && m.channels == 1 {
            let n = m.outputs as usize;
            for o in 0..n {
                assert_eq!(out[2999][DIGOUTS[o] as usize], ins[2999][o], "router output {o}");
                let to = if o == 0 { n - 1 } else { 0 };
                assert_eq!(out[5999][DIGOUTS[o] as usize], ins[5999][to], "retuned router output {o}");
            }
        }
    }
}

// ---- SigmaStudio's other cells ----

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

/// A stereo Select / Route is SigmaStudio's stereo index mux / demux (`DCinputmux_stereo_Alg`,
/// `StereoIndexDemuxAlg`, whose buffers interleave the channels and double the index) sample for
/// sample, across a selection change.
#[test]
fn stereo_select_and_route_match_sigmastudios_stereo_cells() {
    for n in [2u16, 3, 4] {
        let cases = [
            (mux(2, n, false, true), "DCinputmux_stereo_Alg", 2 * n as usize, 2),
            (demux(2, n, true), "StereoIndexDemuxAlg", 2, 2 * n as usize),
        ];
        for (block, class, ins, outs) in cases {
            let what = format!("{class}({n})");
            let (na, nb) = (rig(&block, index(n - 1)).ic, rig(&block, index(0)).ic);
            let sigma = |sel: u16| sigma_rig(class, n, vec![], ins, outs, Some(index(sel)));
            let (sa, sb) = (sigma(n - 1), sigma(0));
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
                let mut x = Mixer::mix(1, m, 1);
                x.out_mut(0).clickless = clickless;
                for (i, &d) in g.iter().enumerate() {
                    x.set_gain_db(0, i, Some(d));
                }
                compile(&rig(&x, 0.0).ic, &what)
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

// ---- Shared properties ----

/// Tunables change only this block's parameter words; structural settings change the layout;
/// equal structure keys ⇔ same layout.
#[test]
fn tunables_keep_the_layout_and_structure_is_keyed() {
    let blocks = every_block();
    let progs: Vec<CompiledProgram> = blocks.iter().map(|b| compile_ic(&rig(b, 0.0).ic).unwrap()).collect();
    for (b, p) in blocks.iter().zip(&progs) {
        let key = b.structure_key();
        let q = compile_ic(&rig(&retune(b), 0.0).ic).unwrap();
        assert!(q.same_layout(p), "{key}");
        let diff = q.param_diff(p);
        let prefix = native::spi_name(mixer::CLASS, 1, "");
        let mine: Vec<u16> = p.spi_map.iter().filter(|(n, _)| n.starts_with(&prefix)).map(|e| e.1).collect();
        assert!(!diff.is_empty() || p.params.iter().all(|(a, _)| !mine.contains(a)), "{key}");
        assert!(diff.iter().all(|(a, _)| mine.contains(a)), "{key}: {diff:?}");
        for (c, s) in blocks.iter().zip(&progs) {
            let same = key == c.structure_key();
            assert_eq!(same, p.same_layout(s), "{key} vs {}", c.structure_key());
        }
    }
}

/// Channels share one set of coefficients: a K-channel select, route or crossfade takes as many
/// parameter words as a mono one, a multi-channel mix as many as a mono mix.
#[test]
fn channels_share_coefficients() {
    let words = |m: Mixer| {
        let r = rig(&m, 0.0);
        let p = compile_ic(&r.ic).unwrap();
        p.cell_cost.iter().find(|c| c.cell == r.cell).unwrap().coeffs as usize
    };
    for clickless in [false, true] {
        assert_eq!(words(mux(1, 3, clickless, false)), words(mux(4, 3, clickless, false)));
        assert_eq!(words(mux(1, 3, clickless, false)), 1 + 2 * clickless as usize);
        assert_eq!(words(mixer(1, 4, 3, clickless)), words(mixer(3, 4, 3, clickless)));
    }
    assert_eq!((words(demux(1, 3, false)), words(demux(3, 3, false))), (1, 1));
    assert_eq!((words(crossfade(1, false)), words(crossfade(8, false))), (2, 2));
    assert_eq!(words(mixer(1, 4, 3, true)), 12);
}

/// The `spi_map` names are an API for MCU code and `retune`: `Mixer{ord}_{coeff}`, per output.
#[test]
fn spi_map_names_are_stable() {
    let mut ic = Ic::new();
    let inp = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
    let mx = ic.add_native(NativeBlock::Mixer(mixed(1, false)));
    let sel = ic.add_native(NativeBlock::Mixer(Mixer::select(1, 2, true)));
    let xf = ic.add_native(NativeBlock::Mixer(Mixer::crossfade(1)));
    for p in 1..=3 {
        ic.connect(PinRef { cell: inp, pin: 1 + (p - 1) % 2 }, PinRef { cell: mx, pin: p });
    }
    for p in 1..=2 {
        ic.connect(PinRef { cell: mx, pin: 3 + p }, PinRef { cell: sel, pin: p });
        ic.connect(PinRef { cell: mx, pin: 5 + p }, PinRef { cell: xf, pin: p });
    }
    for (k, (cell, pin)) in [(mx, 8), (mx, 9), (sel, 3), (xf, 3)].into_iter().enumerate() {
        let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: k as u16 });
        ic.connect(PinRef { cell, pin }, PinRef { cell: o, pin: 1 });
    }
    let p = compile_ic(&ic).unwrap();
    let got: Vec<&str> = p.spi_map.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        got,
        [
            "Mixer1_gain_out1_in1",
            "Mixer1_gain_out1_in2",
            "Mixer1_gain_out1_in3",
            "Mixer1_select_out2",
            "Mixer1_select_out3",
            "Mixer1_step_out3",
            "Mixer1_stepcomplement_out3",
            "Mixer1_position_out4",
            "Mixer1_step_out4",
            "Mixer1_route",
            "Mixer2_select_out1",
            "Mixer2_step_out1",
            "Mixer2_stepcomplement_out1",
            "Mixer3_position_out1",
            "Mixer3_step_out1",
        ]
    );
}

/// `Mixer::mix` with every output clickless or not, gains at 0 dB.
fn mixer_all(inputs: u16, outputs: u16, clickless: bool) -> Mixer {
    let mut m = Mixer::mix(1, inputs, outputs);
    for o in 0..outputs as usize {
        m.out_mut(o).clickless = clickless;
    }
    m
}

/// Settings survive JSON and MessagePack round trips; missing fields take defaults, unknown ones
/// are ignored; the previous mixer's fields load.
#[test]
fn settings_round_trip_and_tolerate_other_versions() {
    for b in every_block().into_iter().map(NativeBlock::Mixer) {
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
    let old: NativeBlock =
        serde_json::from_str(r#"{"Mixer": {"inputs": 2, "outputs": 2, "clickless": true}}"#).unwrap();
    assert_eq!(old, NativeBlock::Mixer(mixer_all(2, 2, true)));
    for (json, block) in [
        (r#"{"Mixer": {}}"#, Mixer::default()),
        (r#"{"Mixer": {"outs": [{"mode": "Select", "later": 1}]}}"#, Mixer::select(1, 2, false)),
    ] {
        assert_eq!(serde_json::from_str::<NativeBlock>(json).unwrap(), NativeBlock::Mixer(block));
    }
}

/// The replaced blocks (`Native.Crossfade`, `Native.Mux`, `Native.Demux`, as stored) load as mixer
/// settings with the same pins (their code is the mixer's for that shape, whose class A guarantees
/// are checked above).
#[test]
fn replaced_blocks_migrate_to_the_mixer() {
    let cases = [
        (
            r#"{"Crossfade": {"channels": 2, "position": 0.2, "slew": 9, "position_pin": false}}"#,
            crossfade(2, false),
        ),
        (
            r#"{"Mux": {"channels": 3, "inputs": 4, "clickless": true, "select_pin": true, "select": 1, "slew": 8}}"#,
            mux(3, 4, true, true),
        ),
        (r#"{"Demux": {"channels": 2, "outputs": 3, "select_pin": true}}"#, demux(2, 3, true)),
        (r#"{"Mux": {}}"#, Mixer::select(1, 2, false)),
    ];
    for (json, want) in cases {
        let legacy: Legacy = serde_json::from_str(json).unwrap();
        let class = legacy.class();
        let m = legacy.clone().into_mixer();
        assert_eq!(m.structure_key(), want.structure_key(), "{json}");
        assert_eq!(m.pin_keys(), want.pin_keys(), "{json}");
        assert_eq!(m.coeff_values(), want.coeff_values(), "{json}");
        // MessagePack, as the project file holds it.
        let value: serde_json::Value = serde_json::from_str(json).unwrap();
        let mp = rmp_serde::to_vec_named(&value).unwrap();
        assert_eq!(Legacy::from_msgpack(&mp), Some(legacy), "{json}");
        assert!(mixer::legacy::CLASSES.contains(&class));
        compile(&rig(&m, index(1)).ic, json);
    }
}

/// Compatible mode compiles the reference cells; Optimised compiles the generators.
#[test]
fn compatible_mode_lowers_to_sigmastudio_cells() {
    for b in every_block() {
        let key = b.structure_key();
        let r = rig(&b, 0.0);
        let (compat, _) = optimise::compile(&r.ic, CompilerMode::Compatible).unwrap();
        let low = lowered(&r.ic);
        assert_eq!(compat.program, compile_ic(&low).unwrap().program, "{key}");
        assert!(low.cells.iter().all(|c| !native::is_native(&c.cell_type)), "{key}");
        let (opt, _) = optimise::compile(&r.ic, CompilerMode::Optimised).unwrap();
        assert_eq!(opt.program, compile_ic(&r.ic).unwrap().program, "{key}");
    }
}

/// Cost ratchet: never more instructions, data or parameter words than the reference cells, and
/// fewer instructions where the code shares work the reference repeats. The savings are printed
/// (`cargo test --test native_mix -- --nocapture`).
#[test]
fn mixer_costs_no_more_than_its_references() {
    for b in every_block() {
        let key = b.structure_key();
        let r = rig(&b, 0.0);
        let (n, rf) = costs(&r);
        assert!(n.0 <= rf.0 && n.1 <= rf.1 && n.2 <= rf.2, "{key}: {n:?} > {rf:?}");
        println!("{key}: native {n:?} vs reference {rf:?} (instructions, data, parameters)");
        if b.outputs == 1 || b.routed().len() == b.outputs as usize {
            let x = b.out(0);
            let saves = match x.mode {
                Mode::Select => b.inputs >= 2 && (b.channels > 1 || !x.pin),
                Mode::Route => b.channels > 1 || !b.route.pin,
                Mode::Crossfade => !x.pin,
                Mode::Mix => b.channels > 1 && x.clickless,
            };
            assert!(!saves || n.0 < rf.0, "{key}: no instruction saved");
        }
    }
    // Against a gain per crosspoint plus an adder per output.
    for (mi, k) in [(2, 1), (4, 1), (4, 2), (8, 8)] {
        let m = mixer(1, mi, k, false);
        let r = rig(&m, 0.0);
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

/// The instructions, data and parameter words of `m`'s cell.
fn cost(m: &Mixer) -> (u16, u16, u16) {
    let r = rig(m, 0.0);
    let p = compile_ic(&r.ic).unwrap();
    let c = p.cell_cost.iter().find(|c| c.cell == r.cell).unwrap();
    (c.instructions, c.data, c.coeffs)
}

/// One block against the same routing as separate one-output blocks (each output alone, as the
/// replaced Mixer / Mux / Crossfade blocks built it; a clickless multi-channel mix one channel at a
/// time, as SigmaStudio's cell): never more, and less where outputs share work (a router's Select
/// outputs read one copy of the inputs; a multi-channel clickless mix ramps once per crosspoint).
/// Printed.
#[test]
fn one_block_costs_no_more_than_separate_blocks() {
    let alone = |m: &Mixer, o: usize| {
        let mut one = Mixer { outputs: 1, gains_db: vec![], outs: vec![m.out(o)], ..m.clone() };
        for i in 0..m.inputs as usize {
            one.set_gain_db(0, i, m.gain_db(o, i));
        }
        cost(&one)
    };
    let mut select_and_mix = mixer(1, 3, 2, false);
    *select_and_mix.out_mut(0) = Output::new(Mode::Select);
    let cases = [
        ("4×4 router (Select per output)", router(1, 4, false), true),
        ("stereo 4×4 router", router(2, 4, false), true),
        ("mux + mixer (a Select and a Mix output)", select_and_mix, false),
        ("stereo clickless 3→2 mix", mixer(2, 3, 2, true), true),
    ];
    for (what, m, saves) in cases {
        let one = cost(&m);
        let mut sep = (0, 0, 0);
        for o in 0..m.outputs as usize {
            let c = if m.mode(o) == Mode::Mix && m.channels > 1 && m.out(o).clickless {
                let c = alone(&Mixer { channels: 1, ..m.clone() }, o);
                (c.0 * m.channels, c.1 * m.channels, c.2)
            } else {
                alone(&m, o)
            };
            sep = (sep.0 + c.0, sep.1 + c.1, sep.2 + c.2);
        }
        assert!(one.0 <= sep.0 && one.1 <= sep.1 && one.2 <= sep.2, "{what}: {one:?} > {sep:?}");
        assert_eq!(saves, one.0 < sep.0, "{what}: {one:?} vs {sep:?}");
        println!("{what}: one Mixer {one:?} vs separate blocks {sep:?} (instructions, data, parameters)");
    }
    // A demux as Route outputs, against Mix outputs switched on / off from the same input: the mix
    // takes fewer instructions and data words, the route one parameter word for the whole group.
    for (channels, outputs) in [(1u16, 2u16), (2, 4), (1, 8)] {
        let route = cost(&demux(channels, outputs, false));
        let mut m = Mixer::mix(channels, 1, outputs);
        for o in 1..outputs as usize {
            m.set_gain_db(o, 0, None);
        }
        let mix = cost(&m);
        println!("1→{outputs} ×{channels} demux: Route {route:?} vs Mix on/off {mix:?}");
        assert!(mix.0 <= route.0 && mix.1 <= route.1 && route.2 <= mix.2);
    }
}

/// Presets build the mixer and compile.
#[test]
fn presets_compile() {
    let presets: Vec<_> = native::PRESETS.iter().filter(|p| p.class == mixer::CLASS).collect();
    let labels: Vec<&str> = presets.iter().map(|p| p.label).collect();
    assert_eq!(labels, ["Mixer", "Source select", "Crossfade", "Router"]);
    for p in presets {
        for ch in [1, 2] {
            let NativeBlock::Mixer(m) = (p.build)(ch) else { panic!("{}", p.label) };
            assert_eq!(m.channels, ch, "{}", p.label);
            compile(&rig(&m, 0.0).ic, p.label);
        }
    }
}

/// The generators' controls and tunable settings address declared coefficients.
#[test]
fn controls_address_declared_coefficients() {
    for b in every_block() {
        let key = b.structure_key();
        let r = rig(&b, 0.0);
        let names = sigma100::compile::coeff_names(r.ic.cell(r.cell).unwrap()).unwrap();
        assert_eq!(b.coeff_values().len(), names.len(), "{key}");
        for (k, c) in b.controls().iter().enumerate() {
            assert!(c.coeffs.iter().all(|&i| i < names.len()), "{key}: {}", c.label);
            assert!(b.control_value(k).is_some(), "{key}");
        }
        assert!(b.control_value(b.controls().len()).is_none(), "{key}");
        for s in b.settings() {
            assert!(s.coeffs.iter().all(|&i| i < names.len()), "{key}: {}", s.label);
        }
    }
}
