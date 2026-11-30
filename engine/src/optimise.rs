//! The optimising compiler ("Optimised" mode): a schematic → schematic rewrite applied before the
//! normal compile. "Compatible" is the plain `compile_ic`, byte-exact with
//! SigmaStudio; Optimised output has no SigmaStudio oracle, so every rewrite here is checked by
//! running both programs in the instruction-level interpreter (`sim.rs`) on the same inputs and
//! requiring bit-identical outputs (`tests/optimiser.rs`). See docs/internals/OPTIMISER.md.
//!
//! Rewrites, in order:
//! 1. **Fused GPIO selector** — `GPIOInput → BufferAlg` bits summed by an `AdderAlg` (or a single
//!    bit) become one `OptGpioCode…` cell: per pin, latch the pin and conditionally add its weight
//!    into `accum1` (2 instructions per pin instead of ~12). If the code then feeds a lookup index
//!    mux whose table is the identity (DC k on data input k), the lookup is bypassed too.
//! 2. **Shared crossfade** — `DCinputmuxAlgSlew` cells with the same select source, size and
//!    parameters (a stereo clickless Mux, every output of a Switch) become one `OptMuxSlew{K}` cell:
//!    the crossfade control runs once, each channel only copies its inputs and does the two voices.
//! 3. **Dead code** — cells none of whose results reach an output, a readback tap or a meter-like
//!    cell are dropped.
//! 4. **Write-first delays** — `MultCtrlDelGrowAlg` becomes `delay::WRITE_FIRST_DELAY`: each
//!    channel stores its input before reading the line, so a Delay of 0 is a wire (SigmaStudio's
//!    order makes 0 read a stale word); 1..=max sound the same. One `nop` more per cell.
//!
//! Then, on the compiled program and only when [`Options::elide_nops`] is set: **NOP elision**,
//! every NOP SigmaStudio's pipeline rules (`hazard`) don't need is removed
//! (`compile::compile_ic_elide_nops`). Opt-in until the rules are confirmed on a board.

use crate::catalog;
use crate::compile::{self, CompiledProgram};
use crate::schematic::{Boundary, Ic, PinRef};
use std::collections::{HashMap, HashSet};

/// Class prefix of a shared crossfade mux: `OptMuxSlew{K}` (K channels, `repeat` = SigmaStudio's).
pub const OPT_MUX_SLEW: &str = "OptMuxSlew";
/// Class prefix of a fused GPIO code: `OptGpioCode_{pin}_{pin}…` (weights in `params`).
pub const OPT_GPIO_CODE: &str = "OptGpioCode";

/// Which compiler to use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CompilerMode {
    /// SigmaStudio's own cell code, byte-exact (the same program SigmaStudio compiles).
    Compatible,
    /// Rewritten for fewer instructions / RAM words (differentially tested against Compatible);
    /// the default.
    #[default]
    Optimised,
}

/// What the optimiser did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OptReport {
    /// Cells dropped because nothing reads their results.
    pub dead_cells: usize,
    /// Shared crossfade muxes made (each from this many stock cells).
    pub shared_muxes: Vec<usize>,
    /// GPIO selector chains fused.
    pub fused_selectors: usize,
    /// Identity lookups bypassed.
    pub lookups_bypassed: usize,
    /// Whole-sample delays made write-first (Delay 0 = a wire).
    pub write_first_delays: usize,
    /// NOPs removed from the program ([`Options::elide_nops`]).
    pub nops_removed: usize,
}

/// Optimised-mode switches (Compatible ignores them: it is SigmaStudio's program, byte for byte).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Options {
    /// Remove every NOP the pipeline rules don't need (`hazard::redundant_nops`). Off by default:
    /// the rules are SigmaStudio's, not yet confirmed on silicon (docs/HARDWARE-TEST-PLAN.md §9).
    pub elide_nops: bool,
}

impl OptReport {
    pub fn changed(&self) -> bool {
        *self != OptReport::default()
    }
}

/// Compile `ic` in `mode` with the default [`Options`].
pub fn compile(ic: &Ic, mode: CompilerMode) -> Result<(CompiledProgram, OptReport), String> {
    compile_with(ic, mode, Options::default())
}

/// Compile `ic` in `mode`; `opts` apply to Optimised only.
pub fn compile_with(
    ic: &Ic,
    mode: CompilerMode,
    opts: Options,
) -> Result<(CompiledProgram, OptReport), String> {
    match mode {
        // Native blocks compile as their SigmaStudio reference cells (see `native::lower`).
        CompilerMode::Compatible => {
            Ok((compile::compile_ic(&*crate::native::lower(ic)?)?, OptReport::default()))
        }
        CompilerMode::Optimised => {
            let build = |ic: &Ic| match opts.elide_nops {
                true => compile::compile_ic_elide_nops(ic),
                false => compile::compile_ic(ic).map(|p| (p, 0)),
            };
            // The whole design must compile: an error in a cell nothing reads still counts, even
            // though the optimiser would drop that cell.
            build(ic)?;
            let (opt, mut report) = optimise(ic);
            let (program, nops_removed) = build(&opt)?;
            report.nops_removed = nops_removed;
            Ok((program, report))
        }
    }
}

/// The Optimised schematic for `ic` (cell ids of surviving / replacing cells are kept, so the
/// editor's cell → node mapping still works).
pub fn optimise(ic: &Ic) -> (Ic, OptReport) {
    let mut ic = ic.clone();
    let mut r = OptReport::default();
    fuse_gpio(&mut ic, &mut r);
    share_muxes(&mut ic, &mut r);
    dead_code(&mut ic, &mut r);
    write_first_delays(&mut ic, &mut r);
    (ic, r)
}

// ---- graph helpers ----

fn class_of(ic: &Ic, id: u32) -> Option<&str> {
    ic.cell(id).map(|c| c.cell_type.as_str())
}

fn pos(ic: &Ic, id: u32) -> usize {
    ic.cells.iter().position(|c| c.id == id).unwrap_or(usize::MAX)
}

/// The output driving input `to`.
fn driver(ic: &Ic, to: PinRef) -> Option<PinRef> {
    ic.nets.iter().find(|n| n.to.contains(&to)).map(|n| n.from)
}

/// Every input fed by output `from`.
fn readers(ic: &Ic, from: PinRef) -> Vec<PinRef> {
    ic.nets.iter().filter(|n| n.from == from).flat_map(|n| n.to.iter().copied()).collect()
}

/// Every input of `cell` that is wired, with its driver.
fn inputs_of(ic: &Ic, cell: u32) -> Vec<(PinRef, PinRef)> {
    ic.nets.iter().flat_map(|n| n.to.iter().filter(|t| t.cell == cell).map(move |t| (*t, n.from))).collect()
}

fn in_pin(class: &str, repeat: u16, ordinal: usize) -> u16 {
    crate::support::schematic_pin(class, repeat, true, ordinal)
}

fn out_pin(class: &str, repeat: u16, ordinal: usize) -> u16 {
    crate::support::schematic_pin(class, repeat, false, ordinal)
}

/// Remove cells and every reference to them; nets left without readers go too.
fn remove_cells(ic: &mut Ic, dead: &HashSet<u32>) {
    ic.cells.retain(|c| !dead.contains(&c.id));
    for n in &mut ic.nets {
        n.to.retain(|t| !dead.contains(&t.cell));
    }
    ic.nets.retain(|n| !dead.contains(&n.from.cell) && !n.to.is_empty());
}

/// Merge nets with the same source (after re-pointing several outputs onto one).
fn merge_nets(ic: &mut Ic) {
    let mut merged: Vec<crate::schematic::Net> = Vec::new();
    for n in std::mem::take(&mut ic.nets) {
        match merged.iter_mut().find(|m| m.from == n.from) {
            Some(m) => m.to.extend(n.to),
            None => merged.push(n),
        }
    }
    ic.nets = merged;
}

// ---- 1. fused GPIO selector ----

/// A `GPIOInput → BufferAlg` bit: (gpio cell, buffer cell, pin, weight word).
type Bit = (u32, u32, u16, f64);

/// A GPIO selector chain: the code's output, its bits, the adder summing them (if several).
type Chain = (PinRef, Vec<Bit>, Option<u32>);

fn gpio_bit(ic: &Ic, buf_out: PinRef) -> Option<Bit> {
    let buf = ic.cell(buf_out.cell)?;
    if buf.cell_type != "BufferAlg" || buf.tap {
        return None;
    }
    let (_, gpio_out) = inputs_of(ic, buf.id).into_iter().next()?;
    let gpio = ic.cell(gpio_out.cell)?;
    if gpio.cell_type != compile::GPIO_INPUT_CLASS || gpio.tap {
        return None;
    }
    // Both only feed the chain.
    if readers(ic, gpio_out).len() != 1 || readers(ic, buf_out).len() != 1 {
        return None;
    }
    let pin = gpio.params.first().copied().unwrap_or(0.0).max(0.0) as u16 % 12;
    Some((gpio.id, buf.id, pin, buf.params.first().copied().unwrap_or(0.0)))
}

fn fuse_gpio(ic: &mut Ic, r: &mut OptReport) {
    // Candidate code sources: an AdderAlg whose every input is a GPIO bit, or a lone GPIO bit.
    let mut chains: Vec<Chain> = Vec::new();
    for c in &ic.cells {
        if c.cell_type == "AdderAlg" && !c.tap {
            let ins = inputs_of(ic, c.id);
            let n = c.repeat.max(2) as usize;
            if ins.len() != n {
                continue;
            }
            let mut ordered: Vec<(usize, PinRef)> = ins
                .iter()
                .filter_map(|&(to, from)| {
                    (0..n).find(|&k| in_pin("AdderAlg", c.repeat, k) == to.pin).map(|k| (k, from))
                })
                .collect();
            ordered.sort_by_key(|o| o.0);
            let bits: Option<Vec<_>> = ordered.iter().map(|&(_, from)| gpio_bit(ic, from)).collect();
            if let Some(bits) = bits.filter(|b| b.len() == n) {
                let out = PinRef { cell: c.id, pin: out_pin("AdderAlg", c.repeat, 0) };
                chains.push((out, bits, Some(c.id)));
            }
        } else if c.cell_type == "BufferAlg" {
            let out = PinRef { cell: c.id, pin: out_pin("BufferAlg", 1, 0) };
            let into_adder = readers(ic, out).iter().any(|t| class_of(ic, t.cell) == Some("AdderAlg"));
            if let (Some(bit), false) = (gpio_bit(ic, out), into_adder) {
                chains.push((out, vec![bit], None));
            }
        }
    }
    for (code_out, bits, adder) in chains {
        // The fused cell takes the place (and id) of the chain's last cell.
        let id = adder.unwrap_or(bits[0].1);
        let at = bits
            .iter()
            .flat_map(|b| [pos(ic, b.0), pos(ic, b.1)])
            .chain(adder.map(|a| pos(ic, a)))
            .max()
            .unwrap();
        let pins: Vec<String> = bits.iter().map(|b| b.2.to_string()).collect();
        let mut cell = ic.cell(id).unwrap().clone();
        cell.cell_type = format!("{OPT_GPIO_CODE}_{}", pins.join("_"));
        cell.params = bits.iter().map(|b| b.3).collect();
        cell.repeat = 1;
        cell.tap = false;
        let new_out = PinRef { cell: id, pin: 1 };
        let gone: HashSet<u32> = bits.iter().flat_map(|b| [b.0, b.1]).chain(adder).collect();
        // Readers of the code now read the fused cell.
        let to = readers(ic, code_out);
        let at_cell = ic.cells[at].id;
        let at_after = ic.cells.iter().position(|c| c.id == at_cell).unwrap();
        ic.cells.insert(at_after + 1, cell.clone());
        // Give the inserted cell a temporary id to avoid clashing while removing the old ones.
        let tmp = u32::MAX - 1;
        ic.cells[at_after + 1].id = tmp;
        remove_cells(ic, &gone);
        if let Some(c) = ic.cells.iter_mut().find(|c| c.id == tmp) {
            c.id = id;
        }
        if !to.is_empty() {
            ic.nets.push(crate::schematic::Net { from: new_out, to });
        }
        r.fused_selectors += 1;
        bypass_identity_lookup(ic, new_out, r);
    }
}

/// If `code` only feeds the select of a lookup `DCinputmuxAlg` whose data input k is a `DCInpAlg`
/// holding k (28.0), the lookup is the identity: its readers read the code directly.
fn bypass_identity_lookup(ic: &mut Ic, code: PinRef, r: &mut OptReport) {
    let to = readers(ic, code);
    let [sel] = to.as_slice() else { return };
    let Some(lookup) = ic.cell(sel.cell).cloned() else { return };
    if lookup.cell_type != "DCinputmuxAlg" || in_pin("DCinputmuxAlg", lookup.repeat, 0) != sel.pin {
        return;
    }
    let n = lookup.repeat as usize - 1;
    let mut dcs = Vec::new();
    for k in 0..n {
        let Some(src) =
            driver(ic, PinRef { cell: lookup.id, pin: in_pin("DCinputmuxAlg", lookup.repeat, k + 1) })
        else {
            return;
        };
        let Some(dc) = ic.cell(src.cell) else { return };
        let want = k as f64 / 8_388_608.0;
        if dc.cell_type != "DCInpAlg"
            || dc.params.first().copied() != Some(want)
            || readers(ic, src).len() != 1
        {
            return;
        }
        dcs.push(dc.id);
    }
    let out = PinRef { cell: lookup.id, pin: out_pin("DCinputmuxAlg", lookup.repeat, 0) };
    let readers_of_lookup = readers(ic, out);
    // The lookup's live-readback tap moves to the code.
    if lookup.tap {
        if let Some(c) = ic.cells.iter_mut().find(|c| c.id == code.cell) {
            c.tap = true;
        }
    }
    let gone: HashSet<u32> = dcs.into_iter().chain([lookup.id]).collect();
    remove_cells(ic, &gone);
    ic.nets.retain(|n| n.from != code);
    // The code takes the lookup's id: the editor finds the selector's readback tap (and the cell's
    // owner) by that id.
    if let Some(c) = ic.cells.iter_mut().find(|c| c.id == code.cell) {
        c.id = lookup.id;
    }
    let code = PinRef { cell: lookup.id, pin: code.pin };
    if !readers_of_lookup.is_empty() {
        ic.nets.push(crate::schematic::Net { from: code, to: readers_of_lookup });
    }
    r.lookups_bypassed += 1;
}

/// The fused GPIO code body: `accum1` collects the weight of every high pin.
pub(crate) fn gpio_code_lines(class: &str, weights: usize) -> Option<(Vec<String>, String)> {
    let pins: Vec<u16> = class
        .strip_prefix(OPT_GPIO_CODE)?
        .split('_')
        .filter(|s| !s.is_empty())
        .map(|s| s.parse().ok())
        .collect::<Option<_>>()?;
    if pins.len() != weights || pins.iter().any(|&p| p > 11) {
        return None;
    }
    let mut l = vec!["START_CELL".to_string(), "#define_data O0_out auto".to_string()];
    for k in 0..pins.len() {
        l.push(format!("#define_spi_coeff w{k}_@inst @auto_coeff"));
    }
    l.push("accum1 = 0 + coeff[2_POW_P0]*data[zero];".into());
    for (k, p) in pins.iter().enumerate() {
        l.push(format!("accum0 = 0 + coeff[GPIO_{p}]*data[one], ucr;"));
        l.push(format!("accum1 = accum1 + coeff[w{k}_@inst]*data[one], skip, acc0_eq_0;"));
    }
    l.push("data[O0_out] = accum1;".into());
    Some((l, "O0".into()))
}

// ---- 2. shared crossfade ----

const SLEW_MUX: &str = "DCinputmuxAlgSlew";

fn share_muxes(ic: &mut Ic, r: &mut OptReport) {
    // Group the slewed index muxes by (select source, size, parameter bits).
    type Key = (PinRef, u16, Vec<u64>);
    let mut groups: Vec<(Key, Vec<u32>)> = Vec::new();
    for c in ic.cells.iter().filter(|c| c.cell_type == SLEW_MUX && !c.tap) {
        let Some(sel) = driver(ic, PinRef { cell: c.id, pin: in_pin(SLEW_MUX, c.repeat, 0) }) else {
            continue;
        };
        let key = (sel, c.repeat, c.params.iter().map(|p| p.to_bits()).collect());
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, v)) => v.push(c.id),
            None => groups.push((key, vec![c.id])),
        }
    }
    for ((_, repeat, _), members) in groups {
        if members.len() < 2 || catalog::grown_body(SLEW_MUX, repeat).is_none() {
            continue;
        }
        let members = safe_run(ic, members, repeat);
        if members.len() < 2 {
            continue;
        }
        let n = repeat as usize - 1; // data inputs per channel
        let k = members.len();
        let id = members[0];
        let mut cell = ic.cell(id).unwrap().clone();
        cell.cell_type = format!("{OPT_MUX_SLEW}{k}");
        cell.tap = false;
        let last = *members.iter().max_by_key(|&&m| pos(ic, m)).unwrap();
        // New pin numbers: layout O0..O{k-1}, I0 (select), then N data inputs per channel.
        let new_out = |ch: usize| PinRef { cell: id, pin: ch as u16 + 1 };
        let new_in = |ord: usize| PinRef { cell: id, pin: (k + 1 + ord) as u16 };
        let mut wires: Vec<(PinRef, PinRef)> = Vec::new(); // (from, to) on the new cell
        let sel = driver(ic, PinRef { cell: id, pin: in_pin(SLEW_MUX, repeat, 0) }).unwrap();
        wires.push((sel, new_in(0)));
        let mut outs: Vec<(usize, Vec<PinRef>)> = Vec::new();
        let mut open = String::new();
        for (ch, &m) in members.iter().enumerate() {
            for d in 0..n {
                match driver(ic, PinRef { cell: m, pin: in_pin(SLEW_MUX, repeat, d + 1) }) {
                    Some(src) => wires.push((src, new_in(1 + ch * n + d))),
                    None => open.push_str(&format!("z{}", 1 + ch * n + d)),
                }
            }
            outs.push((ch, readers(ic, PinRef { cell: m, pin: out_pin(SLEW_MUX, repeat, 0) })));
        }
        // An unwired input reads a true zero: SigmaStudio's never-written slot holds whatever the
        // circular data RAM left there, which depends on the layout (see docs/internals/OPTIMISER.md).
        cell.cell_type.push_str(&open);
        // Insert at the last member's place, then drop the members.
        let at = pos(ic, last);
        let tmp = u32::MAX - 2;
        let mut placed = cell;
        placed.id = tmp;
        ic.cells.insert(at + 1, placed);
        remove_cells(ic, &members.iter().copied().collect());
        // Rename wire ends that pointed at the tmp id (none) and add the new wiring.
        if let Some(c) = ic.cells.iter_mut().find(|c| c.id == tmp) {
            c.id = id;
        }
        for (from, to) in wires {
            match ic.nets.iter_mut().find(|n| n.from == from) {
                Some(net) => net.to.push(to),
                None => ic.nets.push(crate::schematic::Net { from, to: vec![to] }),
            }
        }
        for (ch, to) in outs {
            if !to.is_empty() {
                ic.nets.push(crate::schematic::Net { from: new_out(ch), to });
            }
        }
        merge_nets(ic);
        r.shared_muxes.push(k);
    }
}

/// The members that can share one controller placed at the last member's position without changing
/// when anything is computed: nothing between the first and the last member may read a member's
/// output or produce a member's input. Members breaking that are left alone.
fn safe_run(ic: &Ic, mut members: Vec<u32>, repeat: u16) -> Vec<u32> {
    members.sort_by_key(|&m| pos(ic, m));
    loop {
        if members.len() < 2 {
            return members;
        }
        let first = pos(ic, members[0]);
        let last = pos(ic, *members.last().unwrap());
        let set: HashSet<u32> = members.iter().copied().collect();
        let between: HashSet<u32> =
            ic.cells[first..=last].iter().map(|c| c.id).filter(|id| !set.contains(id)).collect();
        let reads_member = members.iter().any(|&m| {
            readers(ic, PinRef { cell: m, pin: out_pin(SLEW_MUX, repeat, 0) })
                .iter()
                .any(|t| between.contains(&t.cell))
        });
        let feeds_member =
            members.iter().any(|&m| inputs_of(ic, m).iter().any(|(_, f)| between.contains(&f.cell)));
        if !reads_member && !feeds_member {
            return members;
        }
        members.pop();
    }
}

/// The shared crossfade body for `class` = `OptMuxSlew{K}` at SigmaStudio size `repeat`: the stock
/// `DCinputmuxAlgSlew` body with K input-copy blocks and K outputs, the control computed once.
pub fn shared_mux_lines(class: &str, repeat: u16) -> Option<(Vec<String>, String)> {
    // `OptMuxSlew{K}` then `z{input}` per unwired data input.
    let mut parts = class.strip_prefix(OPT_MUX_SLEW)?.split('z');
    let k: usize = parts.next()?.parse().ok().filter(|&k| k >= 1)?;
    let open: Vec<String> = parts.map(|p| format!("data[I{p}_in]")).collect();
    let body = catalog::grown_body(SLEW_MUX, repeat)?;
    let n = repeat as usize - 1;
    let input = |ch: usize, d: usize| format!("I{}_in", 1 + ch * n + d);
    let copy = |ch: usize, d: usize| {
        if ch == 0 {
            format!("CopyInPin_{}_@inst", d + 2)
        } else {
            format!("CopyCh{ch}_{}_@inst", d + 2)
        }
    };
    let squash = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    let voice_a = squash("accum0 = 0 + coeff[yreg]*data[CopyInPin_2_@inst + xreg];");
    let out0 = squash("data[O0_out] = accum0;");
    let add_out0 = squash("accum0 = accum0 + coeff[2_POW_P0]*data[O0_out];");
    let lines: Vec<&str> = body.text.lines().collect();
    let mut l: Vec<String> = Vec::new();
    let mut voice = 0;
    let mut i = 0;
    while i < lines.len() {
        let raw = lines[i];
        let t = raw.trim();
        let s = squash(t);
        if t.starts_with("#define_data O0_out") {
            l.push(raw.to_string());
            for ch in 1..k {
                l.push(format!("#define_data O{ch}_out auto"));
            }
        } else if t.starts_with(&format!("#define_data I{n}_in")) {
            l.push(raw.to_string());
            for ch in 1..k {
                for d in 0..n {
                    l.push(format!("#define_data {} auto", input(ch, d)));
                }
            }
        } else if t.starts_with("#define_data CopyInPin_2_@inst") {
            // The channel-0 copy block: replicate it per channel right after its end.
            let mut j = i;
            while !lines[j].trim().starts_with("#end_set_shiftreg") {
                j += 1;
            }
            l.extend(lines[i..=j].iter().map(|s| s.to_string()));
            for ch in 1..k {
                l.push("#set_shiftreg_len 1".into());
                for d in 0..n {
                    l.push(format!("#define_data {} auto", copy(ch, d)));
                }
                l.push("#end_set_shiftreg".into());
            }
            i = j + 1;
            continue;
        } else if s == squash(&format!("data[{}]=accum0;", copy(0, n - 1))) {
            // After channel 0's last input copy: the other channels' copies.
            l.push(raw.to_string());
            for ch in 1..k {
                for d in 0..n {
                    l.push(format!("accum0 = 0 + coeff[2_POW_P0]*data[{}];", input(ch, d)));
                    l.push(format!("data[{}]=accum0;", copy(ch, d)));
                }
            }
        } else if s == voice_a && i + 1 < lines.len() {
            // A voice: `accum0 = coeff[yreg]*data[copy + xreg]` then (voice B) add the output so far,
            // then store. Repeat it per channel with the registers already loaded.
            voice += 1;
            let mut j = i + 1;
            let mut tail = Vec::new();
            while j < lines.len() {
                let sj = squash(lines[j].trim());
                if sj == add_out0 || sj == out0 {
                    tail.push(lines[j].to_string());
                    j += 1;
                    if sj == out0 {
                        break;
                    }
                } else {
                    break;
                }
            }
            l.push(raw.to_string());
            l.extend(tail.iter().cloned());
            for ch in 1..k {
                l.push(format!("accum0 = 0 + coeff[yreg]*data[{} + xreg];", copy(ch, 0)));
                for t in &tail {
                    l.push(t.replace("O0_out", &format!("O{ch}_out")));
                }
            }
            i = j;
            continue;
        } else {
            l.push(raw.to_string());
        }
        i += 1;
    }
    if voice != 2 {
        return None; // not the body this was written against
    }
    for line in l.iter_mut().filter(|line| !line.trim_start().starts_with('#')) {
        for o in &open {
            if line.contains(o.as_str()) {
                *line = line.replace(o.as_str(), "data[zero]");
            }
        }
    }
    let mut layout: Vec<String> = (0..k).map(|ch| format!("O{ch}")).collect();
    layout.extend((0..=k * n).map(|d| format!("I{d}")));
    Some((l, layout.join(" ")))
}

// ---- 4. write-first delays ----

const DELAY: &str = "MultCtrlDelGrowAlg";

/// Every whole-sample delay → [`crate::delay::WRITE_FIRST_DELAY`] (same pins, coefficient and
/// data layout, so the Delay stays a parameter-only change from 0 to the line's length). A delay
/// whose own output feeds one of its inputs keeps SigmaStudio's order: there, writing first would
/// store last sample's output instead of this one's.
fn write_first_delays(ic: &mut Ic, r: &mut OptReport) {
    let ids: Vec<u32> = ic
        .cells
        .iter()
        .filter(|c| c.cell_type == DELAY && !inputs_of(ic, c.id).iter().any(|(_, f)| f.cell == c.id))
        .map(|c| c.id)
        .collect();
    for c in ic.cells.iter_mut().filter(|c| ids.contains(&c.id)) {
        c.cell_type = crate::delay::WRITE_FIRST_DELAY.into();
        r.write_first_delays += 1;
    }
}

// ---- 3. dead code ----

/// Cells kept whatever reads them: outputs, readback taps and cells meant to be read by a host.
fn is_sink(c: &crate::schematic::CellInstance) -> bool {
    if matches!(c.boundary, Some(Boundary::Out { .. }) | Some(Boundary::In { .. })) || c.tap {
        return true;
    }
    if compile::has_readback(&c.cell_type) {
        return true;
    }
    // Meter-like cells (their state is read over the control port) and cells with no outputs.
    let tree = catalog::tree_path(&c.cell_type);
    if tree.starts_with("Level Detectors") || tree.contains("Meter") {
        return true;
    }
    compile::cell_pins(c).map(|(_, outs)| outs == 0).unwrap_or(true)
}

fn dead_code(ic: &mut Ic, r: &mut OptReport) {
    let mut live: HashSet<u32> = ic.cells.iter().filter(|c| is_sink(c)).map(|c| c.id).collect();
    let mut stack: Vec<u32> = live.iter().copied().collect();
    let feeders: HashMap<u32, Vec<u32>> =
        ic.cells.iter().map(|c| (c.id, inputs_of(ic, c.id).iter().map(|(_, f)| f.cell).collect())).collect();
    while let Some(c) = stack.pop() {
        for &f in feeders.get(&c).into_iter().flatten() {
            if live.insert(f) {
                stack.push(f);
            }
        }
    }
    let dead: HashSet<u32> = ic.cells.iter().map(|c| c.id).filter(|id| !live.contains(id)).collect();
    r.dead_cells += dead.len();
    remove_cells(ic, &dead);
}
