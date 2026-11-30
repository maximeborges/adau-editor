//! The [`Mixer`]'s body and SigmaStudio reference, built output by output.
//!
//! The body declares every coefficient (in [`Mixer::coeffs`] order), every pin, then each output's
//! state, then each output's code, in output order. Code that comes from a whole-cell generator
//! (the crossfade, the clickless select, the route demux) is generated with local names and moved
//! into place by [`section`]: its pins renamed to the block's, its state prefixed with the output,
//! its coefficients given their block names.

use super::{index_word, slew_words, Coeff, Control, Mixer, Mode};
use crate::native::{Body, Reference};
use crate::schematic::{Ic, PinRef};
use std::collections::HashSet;

/// SigmaStudio's matrix-mixer row (one output, a gain per input).
const MIX: &str = "NxNMixer1940Alg";
/// SigmaStudio's clickless mixer (one output, a slewed gain per input).
const MIX_SLEW: &str = "MultCtrlMixerSlewAlg";
/// SigmaStudio's index mux.
const MUX: &str = "DCinputmuxAlg";
/// SigmaStudio's clickless index mux.
const MUX_SLEW: &str = "DCinputmuxAlgSlew";
/// SigmaStudio's crossfade.
const XFADE: &str = "XFadeAlg";
/// The most channels one `XFadeAlg` grows to.
const XFADE_MAX_CHANNELS: usize = 10;
/// SigmaStudio's index demux.
const DEMUX: &str = "IndexDemuxAlg";
/// SigmaStudio's DC source (a reference's parameter index or position).
const DC: &str = "DCInpAlg";

/// Pin names of a block.
struct Pins {
    control: Vec<Control>,
    channels: usize,
}

impl Pins {
    fn new(m: &Mixer) -> Pins {
        Pins { control: m.control_pins(), channels: m.channels as usize }
    }

    /// Input ordinal of channel `c` of input `d`.
    fn input(&self, d: usize, c: usize) -> usize {
        self.control.len() + d * self.channels + c
    }

    /// Output ordinal of channel `c` of output `o`.
    fn output(&self, o: usize, c: usize) -> usize {
        o * self.channels + c
    }

    /// Input ordinal of control pin `c` (the block has it).
    fn control(&self, c: Control) -> usize {
        self.control.iter().position(|&x| x == c).expect("a declared control pin")
    }

    fn i(&self, d: usize, c: usize) -> String {
        format!("I{}_in", self.input(d, c))
    }

    fn o(&self, o: usize, c: usize) -> String {
        format!("O{}_out", self.output(o, c))
    }

    fn ctl(&self, c: Control) -> String {
        format!("I{}_in", self.control(c))
    }
}

/// The block's body.
pub(super) fn body(m: &Mixer) -> Result<Body, String> {
    let (n, mi, k) = (m.channels as usize, m.inputs as usize, m.outputs as usize);
    let p = Pins::new(m);
    let ins = p.control.len() + mi * n;
    let mut lines: Vec<String> = m
        .coeffs()
        .into_iter()
        .map(|c| format!("#define_spi_coeff {} @auto_coeff", Mixer::coeff_name(c)))
        .collect();
    lines.extend((0..ins).map(|i| format!("#define_data I{i}_in auto")));
    lines.extend((0..k * n).map(|o| format!("#define_data O{o}_out auto")));
    let (mut decls, mut code) = (Vec::new(), Vec::new());
    let plain: Vec<usize> =
        (0..k).filter(|&o| m.mode(o) == Mode::Select && !m.out(o).clickless && mi >= 2).collect();
    let routed = m.routed();
    let mut mix_dif = false;
    for o in 0..k {
        let x = m.out(o);
        match x.mode {
            Mode::Mix if x.clickless => {
                mix_clickless(m, &p, o, &mut decls, &mut code);
                mix_dif = true;
            }
            Mode::Mix => mix(m, &p, o, &mut code),
            Mode::Select if mi < 2 => copy(&p, 0, o, &mut code),
            Mode::Select if !x.clickless => {
                if plain[0] == o {
                    select(m, &p, &plain, &mut decls, &mut code);
                }
            }
            Mode::Select => select_clickless(m, &p, o, &mut decls, &mut code)?,
            Mode::Crossfade => crossfade(m, &p, o, &mut decls, &mut code),
            Mode::Route if routed[0] != o => {}
            Mode::Route if routed.len() < 2 => copy(&p, m.route_input() as usize, o, &mut code),
            Mode::Route => route(m, &p, &routed, &mut decls, &mut code),
        }
    }
    if mix_dif {
        // One scratch word for every clickless mix output (it is written and read straight away).
        decls.push("#define_data mix_dif auto".into());
    }
    lines.extend(decls);
    lines.extend(code);
    let layout = (0..ins).map(|i| format!("I{i}")).chain((0..k * n).map(|o| format!("O{o}")));
    Ok(Body { lines, layout: layout.collect::<Vec<_>>().join(" ") })
}

/// Input `src` copied to output `o` (a Select with one input, a Route group of one).
fn copy(p: &Pins, src: usize, o: usize, code: &mut Vec<String>) {
    for c in 0..p.channels {
        code.push(format!("accum0 = 0 + coeff[2_POW_P0]*data[{}];", p.i(src, c)));
        code.push(format!("data[{}] = accum0;", p.o(o, c)));
    }
}

/// A Mix output: `NxNMixer1940Alg`'s code per channel (M MACs into `accum0`, the cell's NOP, one
/// store), the channels sharing the gains.
fn mix(m: &Mixer, p: &Pins, o: usize, code: &mut Vec<String>) {
    for c in 0..p.channels {
        for i in 0..m.inputs as usize {
            let acc = if i == 0 { "0" } else { "accum0" };
            let g = Mixer::coeff_name(Coeff::Gain(o, i));
            code.push(format!("accum0 = {acc} + coeff[{g}]*data[{}];", p.i(i, c)));
        }
        code.push("nop;".into());
        code.push(format!("data[{}] = accum0;", p.o(o, c)));
    }
}

/// A clickless Mix output: `MultCtrlMixerSlewAlg`'s code (a double-precision ramp per crosspoint
/// moving 2^-12 of the remaining way per sample, the ramped gain in `yreg`, the mix in `accum1`).
/// The ramps are computed once for the group: channel 1 accumulates in `accum2` next to channel 0,
/// later channel pairs reload each ramped gain into `yreg`. Equal ramps evolve identically, so this
/// is a `MultCtrlMixerSlewAlg` per channel sample for sample.
fn mix_clickless(m: &Mixer, p: &Pins, o: usize, decls: &mut Vec<String>, code: &mut Vec<String>) {
    let (n, mi) = (p.channels, m.inputs as usize);
    let cv = |i: usize| format!("cv{o}_{i}");
    for i in 0..mi {
        decls.push("#set_shiftreg_len 2".into());
        decls.push(format!("#define_data {}_zm1 auto", cv(i)));
        decls.push(format!("#define_data {} auto", cv(i)));
        decls.push("#end_set_shiftreg".into());
        decls.push(format!("#define_data {}_zm1_lo auto", cv(i)));
        decls.push(format!("#define_data {}_lo auto", cv(i)));
    }
    let mac = |acc: &str, i: usize, c: usize| {
        let from = if i == 0 { "0" } else { acc };
        format!("{acc} = {from} + coeff[yreg]*data[{}];", p.i(i, c))
    };
    for i in 0..mi {
        let (cv, g) = (cv(i), Mixer::coeff_name(Coeff::Gain(o, i)));
        code.push(format!("accum0 = 0 + coeff[{g}]*data[one];"));
        code.push(format!("accum0 = accum0 - coeff[2_POW_P0]*data[{cv}_zm1];"));
        code.push("data[mix_dif] = accum0;".into());
        code.push(format!("accum0 = 0 + coeff[2_POW_P0]*data[{cv}_zm1_lo];"));
        code.push(format!("accum0 = accum0_shiftright23 + coeff[2_POW_P0]*data[{cv}_zm1];"));
        code.push("accum0 = accum0 + coeff[2_POW_M12]*data[mix_dif];".into());
        code.push(format!("data[{cv}] = accum0;"));
        code.push(format!("yreg = data[{cv}];"));
        code.push(format!("data[{cv}_lo] = accum0_shiftleft23;"));
        code.push(mac("accum1", i, 0));
        if n >= 2 {
            code.push(mac("accum2", i, 1));
        }
    }
    code.push("nop;".into());
    code.push(format!("data[{}] = accum1;", p.o(o, 0)));
    if n >= 2 {
        code.push(format!("data[{}] = accum2;", p.o(o, 1)));
    }
    for c in (2..n).step_by(2) {
        for i in 0..mi {
            code.push(format!("yreg = data[{}];", cv(i)));
            code.push("nop;".into());
            code.push(mac("accum1", i, c));
            if c + 1 < n {
                code.push(mac("accum2", i, c + 1));
            }
        }
        code.push("nop;".into());
        code.push(format!("data[{}] = accum1;", p.o(o, c)));
        if c + 1 < n {
            code.push(format!("data[{}] = accum2;", p.o(o, c + 1)));
        }
    }
}

/// The xreg load of Select output `o`'s index (from its parameter or its control pin).
fn select_index(m: &Mixer, p: &Pins, o: usize) -> Vec<String> {
    if m.has_control_pin(o) {
        vec![format!("yreg = data[{}];", p.ctl(Control::Select(o as u16))), "xreg = coeff[yreg];".into()]
    } else {
        vec![format!("xreg = coeff[{}];", Mixer::coeff_name(Coeff::Select(o)))]
    }
}

/// The block's (non-clickless) Select outputs `outs`: `DCinputmuxAlg`'s code, the inputs copied
/// once into a buffer per channel, each output reading `buffer + xreg`. The first index is loaded
/// before the copies (which cover its latency, so the cell's NOP goes); each next one between the
/// previous output's last read and its store, so no read follows a load directly.
fn select(m: &Mixer, p: &Pins, outs: &[usize], decls: &mut Vec<String>, code: &mut Vec<String>) {
    let (n, mi) = (p.channels, m.inputs as usize);
    for c in 0..n {
        decls.push(format!("#set_shiftreg_len {}", mi - 1));
        decls.extend((0..mi).map(|d| format!("#define_data sel_buf{c}_{d} auto")));
        decls.push("#end_set_shiftreg".into());
    }
    code.extend(select_index(m, p, outs[0]));
    for c in 0..n {
        for d in 0..mi {
            code.push(format!("accum0 = 0 + coeff[2_POW_P0]*data[{}];", p.i(d, c)));
            code.push(format!("data[sel_buf{c}_{d}] = accum0;"));
        }
    }
    for (j, &o) in outs.iter().enumerate() {
        for c in 0..n {
            code.push(format!("accum0 = 0 + coeff[2_POW_P0]*data[sel_buf{c}_0 + xreg];"));
            if c + 1 == n && j + 1 < outs.len() {
                code.extend(select_index(m, p, outs[j + 1]));
            }
            code.push(format!("data[{}] = accum0;", p.o(o, c)));
        }
    }
}

/// A clickless Select output: the optimiser's shared crossfade (`optimise::shared_mux_lines`,
/// `DCinputmuxAlgSlew`'s body with its crossfade control run once for the group); with a parameter
/// index its select read becomes `coeff[select]·1`.
fn select_clickless(
    m: &Mixer,
    p: &Pins,
    o: usize,
    decls: &mut Vec<String>,
    code: &mut Vec<String>,
) -> Result<(), String> {
    let (n, mi) = (p.channels, m.inputs as usize);
    let class = format!("{}{n}", crate::optimise::OPT_MUX_SLEW);
    let (shared, _) = crate::optimise::shared_mux_lines(&class, mi as u16 + 1)
        .ok_or_else(|| format!("{}: no clickless select for {mi} inputs", super::CLASS))?;
    let pin = m.has_control_pin(o);
    let squash = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    let mut lines = Vec::with_capacity(shared.len());
    for line in shared {
        let t = line.trim();
        if t == "START_CELL" {
            continue;
        }
        if !pin && t.starts_with("#define_data I0_in") {
            continue;
        }
        if !pin && t.contains("data[I0_in]") {
            if squash(t) != "accum0=0+coeff[2_POW_P0]*data[I0_in];" {
                return Err(format!("{}: unexpected select read `{t}`", super::CLASS));
            }
            lines.push("accum0 = 0 + coeff[select]*data[one];".to_string());
            continue;
        }
        lines.push(line.replace("stepcomplement_@inst", "stepcomplement").replace("step_@inst", "step"));
    }
    // `shared_mux_lines` names the select I0 and channel ch's source d I(1 + ch·M + d).
    let input = |j: usize| match j {
        0 => p.ctl(Control::Select(o as u16)),
        j => p.i((j - 1) % mi, (j - 1) / mi),
    };
    let coeff = |name: &str| match name {
        "select" => Some(Coeff::Select(o)),
        "step" => Some(Coeff::Step(o)),
        "stepcomplement" => Some(Coeff::StepComplement(o)),
        _ => None,
    };
    section(&lines, &format!("o{o}_"), &coeff, &input, &|c| p.o(o, c), decls, code);
    Ok(())
}

/// A Crossfade output: `XFadeAlg`'s code grown to the group, one double-precision ramp moving the
/// position towards its target by `step` of the remaining way per sample, then per channel
/// `position·B + (1 − position)·A`. With a parameter position the target read is
/// `coeff[position]·1` instead of a DC cell and the control pin.
fn crossfade(m: &Mixer, p: &Pins, o: usize, decls: &mut Vec<String>, code: &mut Vec<String>) {
    let n = p.channels;
    let pin = m.has_control_pin(o);
    // Local pins: [position], A for every channel, then B for every channel.
    let off = pin as usize;
    let a = |ch: usize| format!("I{}_in", off + ch);
    let b = |ch: usize| format!("I{}_in", off + n + ch);
    let mut lines = Vec::new();
    lines.push("#set_shiftreg_len 2".into());
    lines.push("#define_data current_zm1 auto".into());
    lines.push("#define_data current auto".into());
    lines.push("#end_set_shiftreg".into());
    lines.push("#define_data current_zm1_lo auto".into());
    lines.push("#define_data current_lo auto".into());
    lines.push("#define_data dif auto".into());
    lines.push("#define_data minuscurrent auto".into());
    lines.push(if pin {
        "accum0 = 0 + coeff[2_POW_P0]*data[I0_in];".into()
    } else {
        "accum0 = 0 + coeff[position]*data[one];".into()
    });
    lines.extend(
        [
            "accum0 = accum0 - coeff[2_POW_P0]*data[current_zm1];",
            "data[dif] = accum0;",
            "accum0 = 0 + coeff[2_POW_P0]*data[current_zm1_lo];",
            "accum0 = accum0_shiftright23 + coeff[2_POW_P0]*data[current_zm1];",
            "accum0 = accum0 + coeff[step]*data[dif];",
            "data[current] = accum0;",
            "yreg = data[current];",
            "data[current_lo] = accum0_shiftleft23;",
            "accum0 = 0 + coeff[2_POW_P0]*data[one];",
            "accum0 = accum0 - coeff[2_POW_P0]*data[current];",
            "data[minuscurrent] = accum0;",
        ]
        .map(String::from),
    );
    for ch in 0..n {
        if ch > 0 {
            lines.push("yreg = data[current];".into());
        }
        lines.push(format!("accum0 = 0 + coeff[yreg]*data[{}];", b(ch)));
        lines.push("yreg = data[minuscurrent];".into());
        lines.push(format!("accum0 = accum0 + coeff[yreg]*data[{}];", a(ch)));
        lines.push(format!("data[O{ch}_out] = accum0;"));
    }
    let (ia, ib) = m.crossfade_inputs(o);
    let input = |j: usize| match j.checked_sub(off) {
        None => p.ctl(Control::Position(o as u16)),
        Some(j) if j < n => p.i(ia as usize, j),
        Some(j) => p.i(ib as usize, j - n),
    };
    let coeff = |name: &str| match name {
        "position" => Some(Coeff::Position(o)),
        "step" => Some(Coeff::CrossfadeStep(o)),
        _ => None,
    };
    section(&lines, &format!("o{o}_"), &coeff, &input, &|c| p.o(o, c), decls, code);
}

/// The Route group (two or more outputs): `IndexDemuxAlg`'s code, per channel a buffer of zeros,
/// the input stored at `buffer + xreg`, the buffer copied to the routed outputs; `xreg` is loaded
/// once, and one NOP separates every indexed store from the reads (SigmaStudio's gap).
fn route(m: &Mixer, p: &Pins, routed: &[usize], decls: &mut Vec<String>, code: &mut Vec<String>) {
    let (k, n) = (p.channels, routed.len());
    let pin = m.route.pin;
    let off = pin as usize;
    let mut lines = Vec::new();
    for ch in 0..k {
        lines.push(format!("#set_shiftreg_len {}", n - 1));
        lines.extend((0..n).map(|d| format!("#define_data buf{ch}_{d} auto")));
        lines.push("#end_set_shiftreg".into());
    }
    if pin {
        lines.push("yreg = data[I0_in];".into());
        lines.push("xreg = coeff[yreg];".into());
    } else {
        lines.push("xreg = coeff[select];".into());
    }
    for ch in 0..k {
        for d in 0..n {
            lines.push("accum0 = 0 + coeff[2_POW_P0]*data[zero];".into());
            lines.push(format!("data[buf{ch}_{d}] = accum0;"));
        }
    }
    for ch in 0..k {
        lines.push(format!("accum0 = 0 + coeff[2_POW_P0]*data[I{}_in];", off + ch));
        lines.push(format!("data[buf{ch}_0 + xreg] = accum0;"));
    }
    lines.push("nop;".into());
    for ch in 0..k {
        for d in 0..n {
            lines.push(format!("accum0 = 0 + coeff[2_POW_P0]*data[buf{ch}_{d}];"));
            lines.push(format!("data[O{}_out] = accum0;", d * k + ch));
        }
    }
    let src = m.route_input() as usize;
    let input = |j: usize| match j.checked_sub(off) {
        None => p.ctl(Control::Route),
        Some(ch) => p.i(src, ch),
    };
    let output = |l: usize| p.o(routed[l / k], l % k);
    let coeff = |name: &str| (name == "select").then_some(Coeff::Route);
    section(&lines, "route_", &coeff, &input, &output, decls, code);
}

/// The `j` of a `{prefix}{j}{suffix}` pin name.
fn pin_number(tok: &str, prefix: &str, suffix: &str) -> Option<usize> {
    let digits = tok.strip_prefix(prefix)?.strip_suffix(suffix)?;
    (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())).then(|| digits.parse().ok())?
}

/// Every whole identifier of `line` (letters, digits, `_`, `@`; not starting with a digit) that
/// `f` maps, replaced.
fn rename(line: &str, f: &dyn Fn(&str) -> Option<String>) -> String {
    let b = line.as_bytes();
    let is_word = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'@';
    let (mut out, mut last, mut i) = (String::with_capacity(line.len()), 0usize, 0usize);
    while i < b.len() {
        if !is_word(b[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < b.len() && is_word(b[i]) {
            i += 1;
        }
        let tok = &line[start..i];
        if tok.as_bytes()[0].is_ascii_digit() {
            continue;
        }
        if let Some(r) = f(tok) {
            out.push_str(&line[last..start]);
            out.push_str(&r);
            last = i;
        }
    }
    out.push_str(&line[last..]);
    out
}

/// Move a whole-cell body into the block: its pin declarations and coefficient declarations
/// dropped (the block declares both), local pins `I{j}_in` / `O{j}_out` renamed with `input` /
/// `output`, its data names prefixed with `prefix`, its coefficients named by `coeff`. Its
/// declarations go to `decls`, the rest to `code`.
fn section(
    lines: &[String],
    prefix: &str,
    coeff: &dyn Fn(&str) -> Option<Coeff>,
    input: &dyn Fn(usize) -> String,
    output: &dyn Fn(usize) -> String,
    decls: &mut Vec<String>,
    code: &mut Vec<String>,
) {
    let is_pin = |t: &str| pin_number(t, "I", "_in").is_some() || pin_number(t, "O", "_out").is_some();
    let declared =
        |l: &str| l.trim().strip_prefix("#define_data")?.split_whitespace().next().map(String::from);
    let data: HashSet<String> = lines.iter().filter_map(|l| declared(l)).filter(|t| !is_pin(t)).collect();
    let map = |tok: &str| {
        if let Some(j) = pin_number(tok, "I", "_in") {
            Some(input(j))
        } else if let Some(j) = pin_number(tok, "O", "_out") {
            Some(output(j))
        } else if data.contains(tok) {
            Some(format!("{prefix}{tok}"))
        } else {
            coeff(tok).map(Mixer::coeff_name)
        }
    };
    for line in lines {
        let t = line.trim();
        if t.starts_with("#define_spi_coeff") || declared(t).is_some_and(|d| is_pin(&d)) {
            continue;
        }
        let renamed = rename(line, &map);
        if t.starts_with('#') {
            decls.push(renamed);
        } else {
            code.push(renamed);
        }
    }
}

/// `class`'s schematic pin for its `k`-th input / output at `repeat` units (a base cell below 2).
fn ref_pin(class: &str, repeat: usize, is_input: bool, k: usize) -> u16 {
    let rep = if repeat >= 2 { repeat as u16 } else { 0 };
    crate::support::schematic_pin(class, rep, is_input, k)
}

/// A cell `class` at `repeat` units (a base cell below 2).
fn add(ic: &mut Ic, class: &str, params: Vec<f64>, repeat: usize) -> u32 {
    if repeat >= 2 {
        ic.add_repeated(class, params, repeat as u16)
    } else {
        ic.add(class, params)
    }
}

/// The block's SigmaStudio equivalent, output by output: per output channel a matrix-mixer row
/// (`NxNMixer1940Alg`, clickless `MultCtrlMixerSlewAlg`), an index mux (`DCinputmuxAlg`, clickless
/// `DCinputmuxAlgSlew`) or an `XFadeAlg` (≤ 10 channels per cell), per channel of the Route group
/// an `IndexDemuxAlg`; a `DCInpAlg` holding each parameter index / position; a 0 dB one-input
/// mixer row where an output only copies an input.
pub(super) fn reference(m: &Mixer) -> Reference {
    let (n, mi, k) = (m.channels as usize, m.inputs as usize, m.outputs as usize);
    let p = Pins::new(m);
    let mut ic = Ic::new();
    let mut r = Reference {
        inputs: vec![Vec::new(); p.control.len() + mi * n],
        outputs: vec![PinRef { cell: 0, pin: 0 }; k * n],
        ..Reference::default()
    };
    let at = |cell: u32, class: &str, repeat: usize, is_input: bool, k: usize| PinRef {
        cell,
        pin: ref_pin(class, repeat, is_input, k),
    };
    let copy = |ic: &mut Ic, r: &mut Reference, src: usize, o: usize| {
        for c in 0..n {
            let id = ic.add(MIX, vec![1.0]);
            r.inputs[p.input(src, c)].push(at(id, MIX, 0, true, 0));
            r.outputs[p.output(o, c)] = at(id, MIX, 0, false, 0);
        }
    };
    let routed = m.routed();
    for o in 0..k {
        let x = m.out(o);
        match x.mode {
            Mode::Mix => {
                let class = if x.clickless { MIX_SLEW } else { MIX };
                let row: Vec<f64> = (0..mi).map(|i| Mixer::linear(m.gain_db(o, i))).collect();
                for c in 0..n {
                    let id = add(&mut ic, class, row.clone(), mi);
                    for i in 0..mi {
                        r.inputs[p.input(i, c)].push(at(id, class, mi, true, i));
                    }
                    r.outputs[p.output(o, c)] = at(id, class, mi, false, 0);
                }
            }
            Mode::Select if mi < 2 => copy(&mut ic, &mut r, 0, o),
            Mode::Select => {
                let (class, params) =
                    if x.clickless { (MUX_SLEW, slew_words(x.slew).to_vec()) } else { (MUX, Vec::new()) };
                let rep = mi + 1;
                let pin = m.has_control_pin(o);
                let dc = (!pin).then(|| ic.add(DC, vec![index_word(m.selected(o))]));
                for c in 0..n {
                    // I0 = select, I(1 + d) = input d, O0.
                    let id = ic.add_repeated(class, params.clone(), rep as u16);
                    let sel = at(id, class, rep, true, 0);
                    match dc {
                        Some(dc) => ic.connect(PinRef { cell: dc, pin: 1 }, sel),
                        None => r.inputs[p.control(Control::Select(o as u16))].push(sel),
                    }
                    for d in 0..mi {
                        r.inputs[p.input(d, c)].push(at(id, class, rep, true, 1 + d));
                    }
                    r.outputs[p.output(o, c)] = at(id, class, rep, false, 0);
                }
            }
            Mode::Crossfade => {
                let (a, b) = m.crossfade_inputs(o);
                let pin = m.has_control_pin(o);
                let step = m.crossfade_step(o);
                let dc = (!pin).then(|| ic.add(DC, vec![m.target(o)]));
                for group in (0..n).collect::<Vec<_>>().chunks(XFADE_MAX_CHANNELS) {
                    let g = group.len();
                    let id = add(&mut ic, XFADE, vec![step], g);
                    // XFadeAlg: I0 = control, then per channel I(1+2j) (weighted by the position)
                    // and I(2+2j), output O(j).
                    let control = at(id, XFADE, g, true, 0);
                    match dc {
                        Some(dc) => ic.connect(PinRef { cell: dc, pin: 1 }, control),
                        None => r.inputs[p.control(Control::Position(o as u16))].push(control),
                    }
                    for (j, &ch) in group.iter().enumerate() {
                        r.inputs[p.input(b as usize, ch)].push(at(id, XFADE, g, true, 1 + 2 * j));
                        r.inputs[p.input(a as usize, ch)].push(at(id, XFADE, g, true, 2 + 2 * j));
                        r.outputs[p.output(o, ch)] = at(id, XFADE, g, false, j);
                    }
                }
            }
            Mode::Route if routed[0] != o => {}
            Mode::Route if routed.len() < 2 => copy(&mut ic, &mut r, m.route_input() as usize, o),
            Mode::Route => {
                let rep = routed.len();
                let src = m.route_input() as usize;
                let dc = (!m.route.pin).then(|| ic.add(DC, vec![index_word(m.route_select())]));
                for c in 0..n {
                    // IndexDemuxAlg: I0 = select, I1 = input, O(d) = destination d.
                    let id = ic.add_repeated(DEMUX, Vec::new(), rep as u16);
                    let sel = at(id, DEMUX, rep, true, 0);
                    match dc {
                        Some(dc) => ic.connect(PinRef { cell: dc, pin: 1 }, sel),
                        None => r.inputs[p.control(Control::Route)].push(sel),
                    }
                    r.inputs[p.input(src, c)].push(at(id, DEMUX, rep, true, 1));
                    for (d, &dst) in routed.iter().enumerate() {
                        r.outputs[p.output(dst, c)] = at(id, DEMUX, rep, false, d);
                    }
                }
            }
        }
    }
    r.ic = ic;
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_matches_whole_names() {
        let f = |t: &str| (t == "I1_in" || t == "x@inst").then(|| format!("<{t}>"));
        assert_eq!(
            rename("data[I1_in] = I12_in + I1_inx + aI1_in + 2_POW_P0", &f),
            "data[<I1_in>] = I12_in + I1_inx + aI1_in + 2_POW_P0"
        );
        assert_eq!(rename("data[x@inst + xreg]", &f), "data[<x@inst> + xreg]");
        assert_eq!(pin_number("I12_in", "I", "_in"), Some(12));
        assert_eq!(pin_number("I_in", "I", "_in"), None);
    }
}
