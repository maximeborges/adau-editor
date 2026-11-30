//! `Native.Mux` and `Native.Demux`: index selectors over N sources (mux) or N destinations
//! (demux) on K channels, every channel switched by one index.
//!
//! The index is a parameter word (`select`, SigmaStudio's 28.0 "radio index" word: k LSBs) or,
//! with `select_pin`, a data input as on SigmaStudio's index-selectable cells (the editor's
//! selector sources, GPIO / pot / panel, feed that pin).
//!
//! - **Mux**: `DCinputmuxAlg`'s code: the inputs are copied into a buffer per channel and the
//!   output reads `buffer + xreg`. The index is loaded into `xreg` once for every channel, before
//!   the copies, so the copies cover the load's latency and the cell's NOP goes. **Clickless**: the
//!   shared crossfade body of the optimiser's `OptMuxSlew` (`optimise::shared_mux_lines`,
//!   SigmaStudio's `DCinputmuxAlgSlew` body with the crossfade control computed once for K
//!   channels); with a parameter index its select read becomes `coeff[select]·1`.
//! - **Demux**: `IndexDemuxAlg`'s code: per channel a buffer of N zeros, the input written at
//!   `buffer + xreg`, then the buffer copied to the outputs; `xreg` is loaded once, and one NOP
//!   separates every indexed write from the reads (SigmaStudio's gap).
//!
//! The reference is K SigmaStudio cells (`DCinputmuxAlg`, `DCinputmuxAlgSlew` or `IndexDemuxAlg`,
//! one per channel) sharing the select pin, fed by a `DCInpAlg` holding the index when the index is
//! a parameter: class A. With the default slew rate (12) a clickless mux also matches
//! `monoMuxSwSlew` / `StMuxSwSlew` (whose select is a parameter and whose ramp is fixed at 2^-12)
//! sample for sample.

use super::crossfade::DC_CLASS;
use super::{Body, NativeControl, NativeGen, NativeSetting, Reference, SettingKind};
use crate::schematic::{Ic, PinRef};
use serde::{Deserialize, Serialize};

/// Mux class name.
pub const MUX_CLASS: &str = "Native.Mux";

/// Demux class name.
pub const DEMUX_CLASS: &str = "Native.Demux";

/// Most channels one block takes.
pub const MAX_CHANNELS: u16 = 8;

/// Most mux inputs (`DCinputmuxAlg` grows to 15 data inputs).
pub const MAX_INPUTS: u16 = 15;

/// Most demux outputs (`IndexDemuxAlg` grows to 16).
pub const MAX_OUTPUTS: u16 = 16;

const MUX_REF: &str = "DCinputmuxAlg";
const SLEW_MUX_REF: &str = "DCinputmuxAlgSlew";
const DEMUX_REF: &str = "IndexDemuxAlg";

/// SigmaStudio cells [`Mux`] fully covers: the index muxes (mono, stereo, clickless) and the
/// clickless switch muxes, whose code it runs or matches.
pub(crate) const MUX_REPLACES: &[&str] =
    &[MUX_REF, "DCinputmux_stereo_Alg", SLEW_MUX_REF, "monoMuxSwSlew", "StMuxSwSlew"];

/// SigmaStudio cells [`Demux`] fully covers.
pub(crate) const DEMUX_REPLACES: &[&str] = &[DEMUX_REF, "StereoIndexDemuxAlg"];

/// The tunable "Selected" setting: one of `n` sources or destinations, named `what 1..n`, writing
/// the index word (coefficient 0).
fn selected_setting(what: &str, n: u16) -> NativeSetting {
    NativeSetting::tunable(
        "Selected",
        SettingKind::Choice((1..=n.max(1)).map(|k| format!("{what} {k}")).collect()),
        "Which one is routed (a parameter write, live-tunable).",
        vec![0],
    )
}

/// The 28.0 index word SigmaStudio writes for selection `k` (k LSBs of a 5.23 word).
pub(crate) fn index_word(k: u16) -> f64 {
    k as f64 / (1u32 << 23) as f64
}

/// `class`'s schematic pin for its `k`-th input / output at `repeat` units.
fn ref_pin(class: &str, repeat: u16, is_input: bool, k: usize) -> u16 {
    crate::support::schematic_pin(class, repeat, is_input, k)
}

/// Rewrite every `I{j}_in` pin name in `line` (as a whole name) with `map(j)`.
fn rename_inputs(line: &str, map: &dyn Fn(usize) -> String) -> String {
    let b = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < b.len() {
        let starts_name = b[i] == b'I' && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_'));
        if starts_name {
            let digits = b[i + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
            let end = i + 1 + digits;
            if digits > 0 && line[end..].starts_with("_in") {
                let after = end + 3;
                if after == b.len() || !(b[after].is_ascii_alphanumeric() || b[after] == b'_') {
                    out.push_str(&map(line[i + 1..end].parse().unwrap()));
                    i = after;
                    continue;
                }
            }
        }
        out.push(b[i] as char);
        i += 1;
    }
    out
}

/// The slew words SigmaStudio's `DCinputmuxAlgSlew` writes for "SW Slew Rate" `rate`: `2^-rate`
/// and its complement `2^(rate-23)` (`params::apply`, `mux_slew_step`).
fn slew_words(rate: u8) -> [f64; 2] {
    let mut p = [0.0; 2];
    let ctx = crate::params::Ctx::new(crate::filter::FS_DEFAULT, 1);
    crate::params::apply(SLEW_MUX_REF, &[rate.clamp(6, 22) as f64], ctx, &mut p);
    p
}

/// Settings of a [`MUX_CLASS`] block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mux {
    /// Channels switched together (1..=[`MAX_CHANNELS`]). Structural.
    pub channels: u16,
    /// Sources per channel (2..=[`MAX_INPUTS`]). Structural.
    pub inputs: u16,
    /// Crossfade on a change (SigmaStudio's clickless mux) instead of switching instantly.
    /// Structural.
    pub clickless: bool,
    /// The index comes from a data input (the first pin) instead of `select`. Structural.
    pub select_pin: bool,
    /// The selected source, 0-based (clamped to `inputs - 1`). Tunable.
    pub select: u16,
    /// Clickless only: "SW Slew Rate" (6..=22, default 12); the crossfade moves 2^-rate of the
    /// way per sample. Tunable.
    pub slew: u8,
}

impl Default for Mux {
    fn default() -> Mux {
        Mux { channels: 1, inputs: 2, clickless: false, select_pin: false, select: 0, slew: 12 }
    }
}

impl Mux {
    fn index(&self) -> u16 {
        self.select.min(self.inputs.saturating_sub(1))
    }

    fn check(&self) -> Result<(), String> {
        if !(1..=MAX_CHANNELS).contains(&self.channels) {
            return Err(format!("{MUX_CLASS}: {} channels (1..={MAX_CHANNELS})", self.channels));
        }
        if !(2..=MAX_INPUTS).contains(&self.inputs) {
            return Err(format!("{MUX_CLASS}: {} inputs (2..={MAX_INPUTS})", self.inputs));
        }
        Ok(())
    }

    /// Native input pin of source `d`, channel `ch` (sources outer, after the select pin).
    fn input(&self, d: usize, ch: usize) -> usize {
        self.select_pin as usize + d * self.channels as usize + ch
    }

    fn clickless_lines(&self) -> Result<Vec<String>, String> {
        let (k, n) = (self.channels as usize, self.inputs as usize);
        let class = format!("{}{k}", crate::optimise::OPT_MUX_SLEW);
        let (shared, _) = crate::optimise::shared_mux_lines(&class, n as u16 + 1)
            .ok_or_else(|| format!("{MUX_CLASS}: no clickless body for {n} inputs"))?;
        // `shared_mux_lines` names the select I0 and channel ch's source d I(1 + ch·n + d).
        let map = |j: usize| match j {
            0 => "I0_in".to_string(),
            j => format!("I{}_in", self.input((j - 1) % n, (j - 1) / n)),
        };
        let mut lines = Vec::with_capacity(shared.len() + 1);
        for line in shared {
            let t = line.trim();
            if t == "START_CELL" {
                continue;
            }
            if t.starts_with("#define_spi_coeff step_@inst") && !self.select_pin {
                lines.push("#define_spi_coeff select @auto_coeff".to_string());
            }
            if !self.select_pin {
                if t.starts_with("#define_data I0_in") {
                    continue;
                }
                if t.contains("data[I0_in]") {
                    let s: String = t.chars().filter(|c| !c.is_whitespace()).collect();
                    if s != "accum0=0+coeff[2_POW_P0]*data[I0_in];" {
                        return Err(format!("{MUX_CLASS}: unexpected select read `{t}`"));
                    }
                    lines.push("accum0 = 0 + coeff[select]*data[one];".to_string());
                    continue;
                }
            }
            let line = line.replace("stepcomplement_@inst", "stepcomplement").replace("step_@inst", "step");
            lines.push(rename_inputs(&line, &map));
        }
        Ok(lines)
    }

    fn plain_lines(&self) -> Vec<String> {
        let (k, n) = (self.channels as usize, self.inputs as usize);
        let mut lines = Vec::new();
        if !self.select_pin {
            lines.push("#define_spi_coeff select @auto_coeff".into());
        }
        let ins = self.select_pin as usize + k * n;
        lines.extend((0..ins).map(|i| format!("#define_data I{i}_in auto")));
        lines.extend((0..k).map(|ch| format!("#define_data O{ch}_out auto")));
        for ch in 0..k {
            lines.push(format!("#set_shiftreg_len {}", n - 1));
            lines.extend((0..n).map(|d| format!("#define_data buf{ch}_{d} auto")));
            lines.push("#end_set_shiftreg".into());
        }
        if self.select_pin {
            lines.push("yreg = data[I0_in];".into());
            lines.push("xreg = coeff[yreg];".into());
        } else {
            lines.push("xreg = coeff[select];".into());
        }
        for ch in 0..k {
            for d in 0..n {
                lines.push(format!("accum0 = 0 + coeff[2_POW_P0]*data[I{}_in];", self.input(d, ch)));
                lines.push(format!("data[buf{ch}_{d}] = accum0;"));
            }
        }
        for ch in 0..k {
            lines.push(format!("accum0 = 0 + coeff[2_POW_P0]*data[buf{ch}_0 + xreg];"));
            lines.push(format!("data[O{ch}_out] = accum0;"));
        }
        lines
    }
}

impl NativeGen for Mux {
    fn class(&self) -> &'static str {
        MUX_CLASS
    }

    fn pins(&self) -> (Vec<String>, Vec<String>) {
        let (k, n) = (self.channels as usize, self.inputs as usize);
        let mut ins: Vec<String> = Vec::new();
        if self.select_pin {
            ins.push("Select".into());
        }
        for d in 1..=n {
            if k == 1 {
                ins.push(format!("Input {d}"));
            } else {
                ins.extend((1..=k).map(|c| format!("Input {d} ch {c}")));
            }
        }
        let outs =
            if k == 1 { vec!["Output".into()] } else { (1..=k).map(|c| format!("Output {c}")).collect() };
        (ins, outs)
    }

    fn body(&self) -> Result<Body, String> {
        self.check()?;
        let lines = if self.clickless { self.clickless_lines()? } else { self.plain_lines() };
        let (k, n) = (self.channels as usize, self.inputs as usize);
        let ins = self.select_pin as usize + k * n;
        let layout =
            (0..ins).map(|i| format!("I{i}")).chain((0..k).map(|c| format!("O{c}"))).collect::<Vec<_>>();
        Ok(Body { lines, layout: layout.join(" ") })
    }

    fn coeff_values(&self) -> Vec<f64> {
        let mut v = Vec::new();
        if !self.select_pin {
            v.push(index_word(self.index()));
        }
        if self.clickless {
            v.extend(slew_words(self.slew));
        }
        v
    }

    fn structure_key(&self) -> String {
        format!(
            "{MUX_CLASS} channels={} inputs={} clickless={} select_pin={}",
            self.channels, self.inputs, self.clickless, self.select_pin
        )
    }

    /// The clickless slew rate; the selection is the "Selected" setting.
    fn controls(&self) -> Vec<NativeControl> {
        let mut c = Vec::new();
        if self.clickless {
            let at = usize::from(!self.select_pin);
            c.push(NativeControl {
                label: "Slew rate".into(),
                unit: None,
                min: 6.0,
                max: 22.0,
                hard_min: 6.0,
                hard_max: 22.0,
                default: 12.0,
                coeffs: vec![at, at + 1],
            });
        }
        c
    }

    fn control_value(&self, k: usize) -> Option<f64> {
        (k == 0 && self.clickless).then_some(self.slew as f64)
    }

    fn set_control(&mut self, k: usize, value: f64) -> bool {
        if k != 0 || !self.clickless {
            return false;
        }
        self.slew = value.round().clamp(6.0, 22.0) as u8;
        true
    }

    /// Channels, Inputs, Clickless, Select pin (structural), then Selected (tunable, unless the
    /// index comes from the pin).
    fn settings(&self) -> Vec<NativeSetting> {
        let mut s = vec![
            NativeSetting::channels(MAX_CHANNELS),
            NativeSetting::structural(
                "Inputs",
                SettingKind::Count { min: 2, max: MAX_INPUTS as u32 },
                "Sources per channel.",
            ),
            NativeSetting::structural(
                "Clickless",
                SettingKind::Flag,
                "Crossfade to the new source (SigmaStudio's clickless mux) instead of switching at once.",
            ),
            NativeSetting::structural(
                "Select pin",
                SettingKind::Flag,
                "Read the index (0 = the first source) from a first input pin instead of the panel.",
            ),
        ];
        if !self.select_pin {
            s.push(selected_setting("Input", self.inputs));
        }
        s
    }

    fn setting_value(&self, k: usize) -> Option<u32> {
        let v = [self.channels, self.inputs, self.clickless as u16, self.select_pin as u16];
        match k {
            k if k < v.len() => Some(v[k] as u32),
            4 if !self.select_pin => Some(self.index() as u32),
            _ => None,
        }
    }

    fn set_setting(&mut self, k: usize, value: u32) -> bool {
        match k {
            0 => self.channels = value.clamp(1, MAX_CHANNELS as u32) as u16,
            1 => {
                self.inputs = value.clamp(2, MAX_INPUTS as u32) as u16;
                self.select = self.index();
            }
            2 => self.clickless = value != 0,
            3 => self.select_pin = value != 0,
            4 if !self.select_pin => self.select = value.min(self.inputs as u32 - 1) as u16,
            _ => return false,
        }
        true
    }

    fn sanitize(&mut self) {
        self.channels = self.channels.clamp(1, MAX_CHANNELS);
        self.inputs = self.inputs.clamp(2, MAX_INPUTS);
        self.select = self.index();
        self.slew = self.slew.clamp(6, 22);
    }

    fn reference(&self) -> Reference {
        if self.check().is_err() {
            return Reference::default();
        }
        let (k, n) = (self.channels as usize, self.inputs as usize);
        let (class, params) = if self.clickless {
            (SLEW_MUX_REF, slew_words(self.slew).to_vec())
        } else {
            (MUX_REF, Vec::new())
        };
        let rep = n as u16 + 1;
        let mut ic = Ic::new();
        let mut r =
            Reference { inputs: vec![Vec::new(); self.select_pin as usize + k * n], ..Reference::default() };
        let dc = (!self.select_pin).then(|| ic.add(DC_CLASS, vec![index_word(self.index())]));
        for ch in 0..k {
            let id = ic.add_repeated(class, params.clone(), rep);
            // I0 = select, I(1 + d) = source d, O0.
            let sel = PinRef { cell: id, pin: ref_pin(class, rep, true, 0) };
            match dc {
                Some(dc) => ic.connect(PinRef { cell: dc, pin: 1 }, sel),
                None => r.inputs[0].push(sel),
            }
            for d in 0..n {
                r.inputs[self.input(d, ch)].push(PinRef { cell: id, pin: ref_pin(class, rep, true, 1 + d) });
            }
            r.outputs.push(PinRef { cell: id, pin: ref_pin(class, rep, false, 0) });
        }
        r.ic = ic;
        r
    }
}

/// Settings of a [`DEMUX_CLASS`] block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Demux {
    /// Channels switched together (1..=[`MAX_CHANNELS`]). Structural.
    pub channels: u16,
    /// Destinations per channel (2..=[`MAX_OUTPUTS`]). Structural.
    pub outputs: u16,
    /// The index comes from a data input (the first pin) instead of `select`. Structural.
    pub select_pin: bool,
    /// The output that carries the input, 0-based (clamped to `outputs - 1`); the others are 0.
    /// Tunable.
    pub select: u16,
}

impl Default for Demux {
    fn default() -> Demux {
        Demux { channels: 1, outputs: 2, select_pin: false, select: 0 }
    }
}

impl Demux {
    fn check(&self) -> Result<(), String> {
        if !(1..=MAX_CHANNELS).contains(&self.channels) {
            return Err(format!("{DEMUX_CLASS}: {} channels (1..={MAX_CHANNELS})", self.channels));
        }
        if !(2..=MAX_OUTPUTS).contains(&self.outputs) {
            return Err(format!("{DEMUX_CLASS}: {} outputs (2..={MAX_OUTPUTS})", self.outputs));
        }
        Ok(())
    }

    /// Native output ordinal of destination `d`, channel `ch` (destinations outer).
    fn output(&self, d: usize, ch: usize) -> usize {
        d * self.channels as usize + ch
    }
}

impl NativeGen for Demux {
    fn class(&self) -> &'static str {
        DEMUX_CLASS
    }

    fn pins(&self) -> (Vec<String>, Vec<String>) {
        let (k, n) = (self.channels as usize, self.outputs as usize);
        let mut ins: Vec<String> = Vec::new();
        if self.select_pin {
            ins.push("Select".into());
        }
        if k == 1 {
            ins.push("Input".into());
        } else {
            ins.extend((1..=k).map(|c| format!("Input {c}")));
        }
        let mut outs = Vec::new();
        for d in 1..=n {
            if k == 1 {
                outs.push(format!("Output {d}"));
            } else {
                outs.extend((1..=k).map(|c| format!("Output {d} ch {c}")));
            }
        }
        (ins, outs)
    }

    fn body(&self) -> Result<Body, String> {
        self.check()?;
        let (k, n) = (self.channels as usize, self.outputs as usize);
        let off = self.select_pin as usize;
        let mut lines = Vec::new();
        if !self.select_pin {
            lines.push("#define_spi_coeff select @auto_coeff".into());
        }
        lines.extend((0..off + k).map(|i| format!("#define_data I{i}_in auto")));
        lines.extend((0..k * n).map(|o| format!("#define_data O{o}_out auto")));
        for ch in 0..k {
            lines.push(format!("#set_shiftreg_len {}", n - 1));
            lines.extend((0..n).map(|d| format!("#define_data buf{ch}_{d} auto")));
            lines.push("#end_set_shiftreg".into());
        }
        if self.select_pin {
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
                lines.push(format!("data[O{}_out] = accum0;", self.output(d, ch)));
            }
        }
        let layout = (0..off + k)
            .map(|i| format!("I{i}"))
            .chain((0..k * n).map(|o| format!("O{o}")))
            .collect::<Vec<_>>();
        Ok(Body { lines, layout: layout.join(" ") })
    }

    fn coeff_values(&self) -> Vec<f64> {
        if self.select_pin {
            Vec::new()
        } else {
            vec![index_word(self.select.min(self.outputs.saturating_sub(1)))]
        }
    }

    fn structure_key(&self) -> String {
        format!(
            "{DEMUX_CLASS} channels={} outputs={} select_pin={}",
            self.channels, self.outputs, self.select_pin
        )
    }

    /// None: the selection is the "Selected" setting.
    fn controls(&self) -> Vec<NativeControl> {
        Vec::new()
    }

    fn control_value(&self, _: usize) -> Option<f64> {
        None
    }

    fn set_control(&mut self, _: usize, _: f64) -> bool {
        false
    }

    /// Channels, Outputs, Select pin (structural), then Selected (tunable, unless the index
    /// comes from the pin).
    fn settings(&self) -> Vec<NativeSetting> {
        let mut s = vec![
            NativeSetting::channels(MAX_CHANNELS),
            NativeSetting::structural(
                "Outputs",
                SettingKind::Count { min: 2, max: MAX_OUTPUTS as u32 },
                "Destinations per channel.",
            ),
            NativeSetting::structural(
                "Select pin",
                SettingKind::Flag,
                "Read the index (0 = the first output) from a first input pin instead of the panel.",
            ),
        ];
        if !self.select_pin {
            s.push(selected_setting("Output", self.outputs));
        }
        s
    }

    fn setting_value(&self, k: usize) -> Option<u32> {
        match k {
            0 => Some(self.channels as u32),
            1 => Some(self.outputs as u32),
            2 => Some(self.select_pin as u32),
            3 if !self.select_pin => Some(self.select.min(self.outputs.saturating_sub(1)) as u32),
            _ => None,
        }
    }

    fn set_setting(&mut self, k: usize, value: u32) -> bool {
        match k {
            0 => self.channels = value.clamp(1, MAX_CHANNELS as u32) as u16,
            1 => {
                self.outputs = value.clamp(2, MAX_OUTPUTS as u32) as u16;
                self.select = self.select.min(self.outputs - 1);
            }
            2 => self.select_pin = value != 0,
            3 if !self.select_pin => self.select = value.min(self.outputs as u32 - 1) as u16,
            _ => return false,
        }
        true
    }

    fn sanitize(&mut self) {
        self.channels = self.channels.clamp(1, MAX_CHANNELS);
        self.outputs = self.outputs.clamp(2, MAX_OUTPUTS);
        self.select = self.select.min(self.outputs - 1);
    }

    fn reference(&self) -> Reference {
        if self.check().is_err() {
            return Reference::default();
        }
        let (k, n) = (self.channels as usize, self.outputs as usize);
        let rep = n as u16;
        let off = self.select_pin as usize;
        let mut ic = Ic::new();
        let mut r = Reference {
            inputs: vec![Vec::new(); off + k],
            outputs: vec![PinRef { cell: 0, pin: 0 }; k * n],
            ..Reference::default()
        };
        let dc = (!self.select_pin)
            .then(|| ic.add(DC_CLASS, vec![index_word(self.select.min(self.outputs.saturating_sub(1)))]));
        for ch in 0..k {
            let id = ic.add_repeated(DEMUX_REF, Vec::new(), rep);
            // IndexDemuxAlg: I0 = select, I1 = input, O(d) = destination d.
            let sel = PinRef { cell: id, pin: ref_pin(DEMUX_REF, rep, true, 0) };
            match dc {
                Some(dc) => ic.connect(PinRef { cell: dc, pin: 1 }, sel),
                None => r.inputs[0].push(sel),
            }
            r.inputs[off + ch].push(PinRef { cell: id, pin: ref_pin(DEMUX_REF, rep, true, 1) });
            for d in 0..n {
                r.outputs[self.output(d, ch)] = PinRef { cell: id, pin: ref_pin(DEMUX_REF, rep, false, d) };
            }
        }
        r.ic = ic;
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_inputs_matches_whole_names() {
        let m = |j: usize| format!("X{j}");
        assert_eq!(
            rename_inputs("data[I1_in] = I12_in + I1_inx + aI1_in", &m),
            "data[X1] = X12 + I1_inx + aI1_in"
        );
    }

    #[test]
    fn index_words_are_lsb_counts() {
        assert_eq!(crate::Q5_23::from_f64(index_word(3)).0, 3);
        assert_eq!(slew_words(12), [2f64.powi(-12), 2f64.powi(-11)]);
    }

    #[test]
    fn select_is_clamped_and_tunable() {
        let mut m = Mux { inputs: 3, select: 9, clickless: true, ..Mux::default() };
        assert_eq!(m.coeff_values()[0], index_word(2));
        assert_eq!(m.setting_value(4), Some(2));
        assert_eq!(
            m.settings()[4].kind,
            SettingKind::Choice(vec!["Input 1".into(), "Input 2".into(), "Input 3".into()])
        );
        assert!(m.set_setting(4, 1) && m.select == 1 && m.coeff_values()[0] == index_word(1));
        assert_eq!(m.controls().len(), 1);
        assert_eq!(m.controls()[0].coeffs, [1, 2]);
        assert!(m.set_control(0, 8.0) && m.slew == 8);
        m.select_pin = true;
        assert_eq!((m.controls()[0].coeffs.as_slice(), m.settings().len()), (&[0, 1][..], 4));
        let mut d = Demux { outputs: 4, select: 7, ..Demux::default() };
        assert_eq!(d.coeff_values(), [index_word(3)]);
        assert!(d.set_setting(1, 2) && d.select == 1, "fewer outputs keep the selection in range");
        assert!(Demux { select_pin: true, ..Demux::default() }.settings().len() == 3);
    }
}
