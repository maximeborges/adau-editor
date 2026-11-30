//! `Native.Mixer`: an M-input × K-output matrix mixer, one gain per crosspoint.
//!
//! Per output the body is SigmaStudio's own matrix-mixer code: every input multiplied by its
//! crosspoint gain and accumulated, then one store (`NxNMixer1940Alg` grown to M inputs:
//! `accum0 = g0·in0; accum0 += g1·in1; …; nop; data[out] = accum0`). A clickless mixer uses
//! `MultCtrlMixerSlewAlg`'s code instead: every crosspoint ramps towards its gain by 2^-12 of the
//! remaining distance per sample (double-precision ramp state per crosspoint) and the mix
//! accumulates in `accum1`; the scratch word `dif` is shared by every output.
//!
//! The reference is one of those cells per output, so the block is bit-identical to SigmaStudio's
//! matrix mixer (class A). Against the other way to build a mix in SigmaStudio, a gain cell per
//! crosspoint and an adder per output, it is class B: the adder sums gains that were each rounded
//! to 28 bits on their store, while the mixer rounds once, so the mixer's output is between 0 and
//! M − 1 LSB above the gain-and-adder one (never below: each store floors).

use super::{Body, NativeControl, NativeGen, NativeSetting, Reference, SettingKind};
use crate::schematic::{Ic, PinRef};
use serde::{Deserialize, Serialize};

/// Class name.
pub const CLASS: &str = "Native.Mixer";

/// Most inputs: `MultCtrlMixerSlewAlg`, the clickless reference, grows to 15.
pub const MAX_INPUTS: u16 = 15;

/// Most outputs.
pub const MAX_OUTPUTS: u16 = 16;

/// SigmaStudio's matrix-mixer row (one output, a gain per input).
const REFERENCE_CLASS: &str = "NxNMixer1940Alg";

/// SigmaStudio's clickless mixer (one output, a slewed gain per input).
const SLEW_CLASS: &str = "MultCtrlMixerSlewAlg";

/// SigmaStudio cells this block fully covers: every mixer (one output row with a gain per input,
/// with or without slew, one or several controls) and the plain adder (a 0 dB mix).
pub(crate) const REPLACES: &[&str] = &[
    REFERENCE_CLASS,
    "MultCtrlMixer1940Alg",
    SLEW_CLASS,
    "SingleCtrlMixer1940",
    "SingleCtrlMixerNEW1940",
    "SingleCtrlMixerSLEW",
    "AdderAlg",
];

/// Settings of a [`CLASS`] block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mixer {
    /// Inputs (1..=[`MAX_INPUTS`]). Structural.
    pub inputs: u16,
    /// Outputs (1..=[`MAX_OUTPUTS`]). Structural.
    pub outputs: u16,
    /// Every crosspoint ramps to a new gain (SigmaStudio's clickless mixer) instead of jumping.
    /// Structural.
    pub clickless: bool,
    /// Crosspoint gains in dB, `gains_db[output][input]` (0-based); `None` = off (a 0
    /// coefficient). A missing entry is 0 dB. Tunable.
    pub gains_db: Vec<Vec<Option<f64>>>,
}

impl Default for Mixer {
    fn default() -> Mixer {
        Mixer { inputs: 2, outputs: 1, clickless: false, gains_db: Vec::new() }
    }
}

impl Mixer {
    /// Two stereo pairs (inputs L1, R1, L2, R2) mixed into one stereo pair: left inputs to the left
    /// output at 0 dB, right inputs to the right output, cross terms off.
    pub fn stereo(pairs: u16) -> Mixer {
        let inputs = 2 * pairs;
        let row = |side: u16| (0..inputs).map(|i| (i % 2 == side).then_some(0.0)).collect();
        Mixer { inputs, outputs: 2, clickless: false, gains_db: vec![row(0), row(1)] }
    }

    /// The gain in dB from input `i` to output `o` (0-based); `None` = off.
    pub fn gain_db(&self, o: usize, i: usize) -> Option<f64> {
        match self.gains_db.get(o).and_then(|r| r.get(i)) {
            Some(g) => *g,
            None => Some(0.0),
        }
    }

    /// Set the gain from input `i` to output `o`; `None` (or −∞) = off.
    pub fn set_gain_db(&mut self, o: usize, i: usize, db: Option<f64>) {
        let db = db.filter(|d| *d != f64::NEG_INFINITY);
        if self.gains_db.len() <= o {
            self.gains_db.resize(o + 1, Vec::new());
        }
        let row = &mut self.gains_db[o];
        if row.len() <= i {
            row.resize(i + 1, Some(0.0));
        }
        row[i] = db;
    }

    /// The linear gain of a crosspoint: SigmaStudio's mixer formula `10^(dB/20)` (no clamp: the
    /// 5.23 encoder saturates), 0 when off.
    pub fn linear(db: Option<f64>) -> f64 {
        match db {
            Some(d) if !d.is_nan() => 10f64.powf(d / 20.0),
            _ => 0.0,
        }
    }

    /// Drop the gains of removed inputs and outputs.
    fn trim(&mut self) {
        let (m, k) = self.sizes();
        self.gains_db.truncate(k);
        self.gains_db.iter_mut().for_each(|r| r.truncate(m));
    }

    fn sizes(&self) -> (usize, usize) {
        (self.inputs as usize, self.outputs as usize)
    }
}

impl NativeGen for Mixer {
    fn class(&self) -> &'static str {
        CLASS
    }

    fn pins(&self) -> (Vec<String>, Vec<String>) {
        let (m, k) = self.sizes();
        let ins = (1..=m).map(|i| format!("Input {i}")).collect();
        let outs =
            if k == 1 { vec!["Output".into()] } else { (1..=k).map(|o| format!("Output {o}")).collect() };
        (ins, outs)
    }

    fn body(&self) -> Result<Body, String> {
        if !(1..=MAX_INPUTS).contains(&self.inputs) {
            return Err(format!("{CLASS}: {} inputs (1..={MAX_INPUTS})", self.inputs));
        }
        if !(1..=MAX_OUTPUTS).contains(&self.outputs) {
            return Err(format!("{CLASS}: {} outputs (1..={MAX_OUTPUTS})", self.outputs));
        }
        let (m, k) = self.sizes();
        let g = |o: usize, i: usize| format!("gain_out{}_in{}", o + 1, i + 1);
        let mut lines = Vec::new();
        for o in 0..k {
            for i in 0..m {
                lines.push(format!("#define_spi_coeff {} @auto_coeff", g(o, i)));
            }
        }
        lines.extend((0..m).map(|i| format!("#define_data I{i}_in auto")));
        lines.extend((0..k).map(|o| format!("#define_data O{o}_out auto")));
        if !self.clickless {
            // NxNMixer1940Alg per output.
            for o in 0..k {
                for i in 0..m {
                    let acc = if i == 0 { "0" } else { "accum0" };
                    lines.push(format!("accum0 = {acc} + coeff[{}]*data[I{i}_in];", g(o, i)));
                }
                lines.push("nop;".into());
                lines.push(format!("data[O{o}_out] = accum0;"));
            }
        } else {
            // MultCtrlMixerSlewAlg per output: a double-precision ramp per crosspoint (state
            // `cv{o}_{i}`), the mix in accum1.
            for o in 0..k {
                for i in 0..m {
                    lines.push("#set_shiftreg_len 2".into());
                    lines.push(format!("#define_data cv{o}_{i}_zm1 auto"));
                    lines.push(format!("#define_data cv{o}_{i} auto"));
                    lines.push("#end_set_shiftreg".into());
                    lines.push(format!("#define_data cv{o}_{i}_zm1_lo auto"));
                    lines.push(format!("#define_data cv{o}_{i}_lo auto"));
                }
            }
            lines.push("#define_data dif auto".into());
            for o in 0..k {
                for i in 0..m {
                    let cv = format!("cv{o}_{i}");
                    lines.push(format!("accum0 = 0 + coeff[{}]*data[one];", g(o, i)));
                    lines.push(format!("accum0 = accum0 - coeff[2_POW_P0]*data[{cv}_zm1];"));
                    lines.push("data[dif] = accum0;".into());
                    lines.push(format!("accum0 = 0 + coeff[2_POW_P0]*data[{cv}_zm1_lo];"));
                    lines.push(format!("accum0 = accum0_shiftright23 + coeff[2_POW_P0]*data[{cv}_zm1];"));
                    lines.push("accum0 = accum0 + coeff[2_POW_M12]*data[dif];".into());
                    lines.push(format!("data[{cv}] = accum0;"));
                    lines.push(format!("yreg = data[{cv}];"));
                    lines.push(format!("data[{cv}_lo] = accum0_shiftleft23;"));
                    let acc = if i == 0 { "0" } else { "accum1" };
                    lines.push(format!("accum1 = {acc} + coeff[yreg]*data[I{i}_in];"));
                }
                lines.push("nop;".into());
                lines.push(format!("data[O{o}_out] = accum1;"));
            }
        }
        let layout =
            (0..m).map(|i| format!("I{i}")).chain((0..k).map(|o| format!("O{o}"))).collect::<Vec<_>>();
        Ok(Body { lines, layout: layout.join(" ") })
    }

    fn coeff_values(&self) -> Vec<f64> {
        let (m, k) = self.sizes();
        (0..k)
            .flat_map(|o| (0..m).map(move |i| (o, i)))
            .map(|(o, i)| Mixer::linear(self.gain_db(o, i)))
            .collect()
    }

    fn structure_key(&self) -> String {
        format!("{CLASS} inputs={} outputs={} clickless={}", self.inputs, self.outputs, self.clickless)
    }

    fn controls(&self) -> Vec<NativeControl> {
        let (m, k) = self.sizes();
        let mut c = Vec::with_capacity(m * k);
        for o in 0..k {
            for i in 0..m {
                let label = if k == 1 {
                    format!("Input {}", i + 1)
                } else {
                    format!("Input {} → Output {}", i + 1, o + 1)
                };
                c.push(NativeControl {
                    label,
                    unit: Some("dB"),
                    // SigmaStudio's mixer knob range; −∞ (or below `hard_min`) is off.
                    min: -30.0,
                    max: 6.0,
                    hard_min: -138.0,
                    hard_max: 24.08,
                    default: 0.0,
                    coeffs: vec![o * m + i],
                });
            }
        }
        c
    }

    /// The crosspoint's gain in dB, −∞ when off.
    fn control_value(&self, k: usize) -> Option<f64> {
        let (m, n) = self.sizes();
        (k < m * n).then(|| self.gain_db(k / m, k % m).unwrap_or(f64::NEG_INFINITY))
    }

    /// −∞ (or anything below −138 dB) switches the crosspoint off.
    fn set_control(&mut self, k: usize, value: f64) -> bool {
        let (m, n) = self.sizes();
        if k >= m * n {
            return false;
        }
        self.set_gain_db(k / m, k % m, (value >= -138.0).then_some(value));
        true
    }

    /// Inputs, Outputs, Clickless: all structural.
    fn settings(&self) -> Vec<NativeSetting> {
        vec![
            NativeSetting::structural(
                "Inputs",
                SettingKind::Count { min: 1, max: MAX_INPUTS as u32 },
                "Signals mixed into every output.",
            ),
            NativeSetting::structural(
                "Outputs",
                SettingKind::Count { min: 1, max: MAX_OUTPUTS as u32 },
                "Mixes, each with its own gain per input.",
            ),
            NativeSetting::structural(
                "Clickless",
                SettingKind::Flag,
                "Every gain ramps to a new setting (SigmaStudio's mixer with slew) instead of jumping.",
            ),
        ]
    }

    fn setting_value(&self, k: usize) -> Option<u32> {
        [self.inputs as u32, self.outputs as u32, self.clickless as u32].get(k).copied()
    }

    fn set_setting(&mut self, k: usize, value: u32) -> bool {
        match k {
            0 => self.inputs = value.clamp(1, MAX_INPUTS as u32) as u16,
            1 => self.outputs = value.clamp(1, MAX_OUTPUTS as u32) as u16,
            2 => self.clickless = value != 0,
            _ => return false,
        }
        self.trim();
        true
    }

    /// Sizes clamped; −∞ is off, other non-finite gains are reset to 0 dB.
    fn sanitize(&mut self) {
        self.inputs = self.inputs.clamp(1, MAX_INPUTS);
        self.outputs = self.outputs.clamp(1, MAX_OUTPUTS);
        self.trim();
        for g in self.gains_db.iter_mut().flatten() {
            *g = match *g {
                Some(d) if d == f64::NEG_INFINITY => None,
                Some(d) if !d.is_finite() => Some(0.0),
                g => g,
            };
        }
    }

    fn reference(&self) -> Reference {
        if self.body().is_err() {
            return Reference::default();
        }
        let (m, k) = self.sizes();
        let class = if self.clickless { SLEW_CLASS } else { REFERENCE_CLASS };
        let values = self.coeff_values();
        let mut ic = Ic::new();
        let mut r = Reference { inputs: vec![Vec::new(); m], ..Reference::default() };
        for o in 0..k {
            let row = values[o * m..(o + 1) * m].to_vec();
            let id = if m >= 2 { ic.add_repeated(class, row, m as u16) } else { ic.add(class, row) };
            let rep = if m >= 2 { m as u16 } else { 0 };
            for (i, ins) in r.inputs.iter_mut().enumerate() {
                ins.push(PinRef { cell: id, pin: crate::support::schematic_pin(class, rep, true, i) });
            }
            r.outputs.push(PinRef { cell: id, pin: crate::support::schematic_pin(class, rep, false, 0) });
        }
        r.ic = ic;
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gains_default_to_unity_and_off_is_zero() {
        let mut m = Mixer { inputs: 3, outputs: 2, ..Mixer::default() };
        assert_eq!(m.coeff_values(), vec![1.0; 6]);
        assert!(m.set_control(4, f64::NEG_INFINITY));
        assert_eq!(m.gain_db(1, 1), None);
        assert_eq!(m.control_value(4), Some(f64::NEG_INFINITY));
        assert!(m.set_control(0, -6.0) && m.control_value(0) == Some(-6.0));
        assert_eq!(m.coeff_values()[4], 0.0);
        assert!(!m.set_control(6, 0.0));
        let s = Mixer::stereo(2);
        assert_eq!(s.coeff_values(), [1.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 1.0]);
    }

    #[test]
    fn sizes_are_checked() {
        assert!(Mixer { inputs: 0, ..Mixer::default() }.body().is_err());
        assert!(Mixer { inputs: MAX_INPUTS + 1, ..Mixer::default() }.body().is_err());
        assert!(Mixer { outputs: MAX_OUTPUTS + 1, ..Mixer::default() }.body().is_err());
        assert!(Mixer { inputs: MAX_INPUTS, outputs: MAX_OUTPUTS, ..Mixer::default() }.body().is_ok());
    }
}
