//! `Native.Sweep`: a stepped sine sweep from a start to a stop frequency, linear or logarithmic,
//! played once each time it is switched on (or triggered from a pin).
//!
//! The body is SigmaStudio's sweep code verbatim (`LinearSweepAlg` and its seven siblings, NOPs
//! included): a 256-entry sine lookup whose frequency starts at `start`, and after every
//! `cycles` cycles steps up by `increment` (linear: added; logarithmic: multiplied), `steps`
//! frequencies in all, then stops. A rising edge of `on` (or of the trigger pin) restarts it.
//!
//! - **Scale** (structural): linear and logarithmic differ in one instruction.
//! - **Burst** (structural): with `start = stop`, SigmaStudio's plain sweeps hold a continuous tone;
//!   the "Burst" variants play `steps × cycles` cycles and stop. The continuous-tone check is 6
//!   instructions the burst variants don't have.
//! - **Trigger pin** (structural): the `…ExTrig…` variants: the sweep restarts on a rising edge of
//!   the pin, and the output is the sine times the pin's value (a gate).
//! - **Level**: SigmaStudio's sweeps have none (the plain variants scale the output by their `ison`
//!   word, which is also the restart trigger). Here the output is scaled by its own `level` word
//!   (`on ? 10^(dB/20) : 0`), so a level change doesn't restart the sweep: the last multiply reads
//!   `level` instead of `ison` (plain), or two instructions scale the gated output (trigger pin).
//!
//! The reference is the matching SigmaStudio sweep cell followed by a `Gain1940AlgNS` holding the
//! level: class A, sample for sample.

use super::source::{self, DEFAULT_LEVEL_DB, FS};
use super::{channels, Body, NativeControl, NativeGen, NativeSetting, Reference, SettingKind};
use crate::schematic::{Ic, PinRef};
use serde::{Deserialize, Serialize};

/// Class name.
pub const CLASS: &str = "Native.Sweep";

/// SigmaStudio cells this block replaces (with a gain cell for the level; sample for sample).
pub const REPLACES: &[&str] = &[
    "LinearSweepAlg",
    "LinearSweepAlgBurst",
    "LinearSweepExTrigAlg",
    "LinearSweepExTrigAlgBurst",
    "LogSweepAlg",
    "LogSweepAlgBurst",
    "LogSweepExTrigAlg",
    "LogSweepExTrigAlgBurst",
];

/// Most steps (and cycles per step) SigmaStudio's controls take.
pub const MAX_STEPS: u32 = 65_535;

/// Frequency spacing of the steps. Structural.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Scale {
    /// Equal steps in Hz.
    Linear,
    /// Equal frequency ratios.
    #[default]
    Log,
}

/// Settings of a [`CLASS`] block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sweep {
    /// Linear or logarithmic. Structural.
    pub scale: Scale,
    /// With `start = stop`: play `steps × cycles` cycles and stop (`true`) or a continuous tone.
    /// Structural.
    pub burst: bool,
    /// Restart on a rising edge of an input pin, the output gated by its value, instead of `on`.
    /// Structural.
    pub trigger_pin: bool,
    /// First frequency in Hz (1..=24000). Tunable.
    pub start_hz: f64,
    /// Last frequency in Hz (1..=24000). Tunable.
    pub stop_hz: f64,
    /// Frequencies played, start and stop included (2..=[`MAX_STEPS`]). Tunable.
    pub steps: u32,
    /// Cycles of each frequency (1..=[`MAX_STEPS`]). Tunable.
    pub cycles_per_step: u32,
    /// Output level in dB (0 dB = a full-scale sine). Tunable.
    pub level_db: f64,
    /// Plain sweeps: switching on (a rising edge) starts the sweep; off silences it. With the
    /// trigger pin: off silences the output. Tunable.
    pub on: bool,
}

impl Default for Sweep {
    /// 20 Hz – 20 kHz, logarithmic, 100 steps of 4 cycles (about 4.4 s), as the test-signal demo.
    fn default() -> Sweep {
        Sweep {
            scale: Scale::Log,
            burst: false,
            trigger_pin: false,
            start_hz: 20.0,
            stop_hz: 20_000.0,
            steps: 100,
            cycles_per_step: 4,
            level_db: DEFAULT_LEVEL_DB,
            on: false,
        }
    }
}

impl Sweep {
    /// The SigmaStudio cell with this variant's code.
    pub fn reference_class(&self) -> &'static str {
        match (self.scale, self.trigger_pin, self.burst) {
            (Scale::Linear, false, false) => "LinearSweepAlg",
            (Scale::Linear, false, true) => "LinearSweepAlgBurst",
            (Scale::Linear, true, false) => "LinearSweepExTrigAlg",
            (Scale::Linear, true, true) => "LinearSweepExTrigAlgBurst",
            (Scale::Log, false, false) => "LogSweepAlg",
            (Scale::Log, false, true) => "LogSweepAlgBurst",
            (Scale::Log, true, false) => "LogSweepExTrigAlg",
            (Scale::Log, true, true) => "LogSweepExTrigAlgBurst",
        }
    }

    fn hz(f: f64) -> f64 {
        if f.is_nan() {
            1.0
        } else {
            f.clamp(1.0, FS / 2.0)
        }
    }

    fn steps(&self) -> u32 {
        self.steps.clamp(2, MAX_STEPS)
    }

    fn cycles(&self) -> u32 {
        self.cycles_per_step.clamp(1, MAX_STEPS)
    }

    /// The frequencies played, in order (as designed, before 5.23 rounding).
    pub fn frequencies(&self) -> Vec<f64> {
        let (a, b, n) = (Sweep::hz(self.start_hz), Sweep::hz(self.stop_hz), self.steps());
        (0..n)
            .map(|k| {
                let t = k as f64 / (n - 1) as f64;
                match self.scale {
                    Scale::Linear => a + (b - a) * t,
                    Scale::Log => a * (b / a).powf(t),
                }
            })
            .collect()
    }

    /// How long one sweep lasts in seconds: `cycles` periods of every frequency.
    pub fn duration_s(&self) -> f64 {
        self.frequencies().iter().map(|f| self.cycles() as f64 / f).sum()
    }

    fn level(&self) -> f64 {
        source::level_word(self.level_db, self.on)
    }

    /// Index of the `level` coefficient (after `on` unless triggered from the pin).
    fn level_index(&self) -> usize {
        if self.trigger_pin {
            6
        } else {
            7
        }
    }

    /// The reference cell's words, SigmaStudio's formulas.
    fn sigma_words(&self) -> Vec<f64> {
        let mut values = vec![
            Sweep::hz(self.start_hz),
            Sweep::hz(self.stop_hz),
            self.cycles() as f64,
            self.steps() as f64,
        ];
        let n = if self.trigger_pin {
            6
        } else {
            values.push(if self.on { 1.0 } else { 0.0 });
            7
        };
        channels::sigma_values(self.reference_class(), &values, n)
    }
}

impl NativeGen for Sweep {
    fn class(&self) -> &'static str {
        CLASS
    }

    fn pins(&self) -> (Vec<String>, Vec<String>) {
        let ins = if self.trigger_pin { vec!["Trigger".into()] } else { Vec::new() };
        (ins, vec!["Output".into()])
    }

    fn body(&self) -> Result<Body, String> {
        let trig = self.trigger_pin;
        let mut l: Vec<String> = vec!["#define_data O0_out auto".into()];
        if trig {
            l.push("#define_data I0_in auto".into());
        }
        for c in ["start", "stop", "cycles", "increment", "mask", "steps"] {
            l.push(format!("#define_spi_coeff {c} @auto_coeff"));
        }
        for d in [
            "reached_one_cycle",
            "counter_cycles_zm1",
            "counter_cycles",
            "current_freq_zm1",
            "current_freq",
            "index_HI_zm1",
            "index_HI",
            "index_LO_zm1",
            "index_LO",
            "stepcount_zm1",
            "stepcount",
            "delta",
            "temp",
            "start_zm1",
            "start_flag",
            "onflag_zm1",
            "onflag",
            "endsweep",
        ] {
            l.push(format!("#define_data {d} auto"));
        }
        if !trig {
            l.push("#define_spi_coeff on @auto_coeff".into());
        }
        l.push("#define_spi_coeff level @auto_coeff".into());
        l.push(if trig {
            "accum0 = 0 + coeff[2_POW_P0]*data[I0_in];".into()
        } else {
            "accum0 = 0 + coeff[on]*data[one];".into()
        });
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
        l.extend(s(&[
            "data[start_flag] = accum0;",
            "accum0 = accum0 - coeff[2_POW_P0]*data[start_zm1], ucr;",
            "data[temp] = accum0;",
            "accum0 = 0 + coeff[2_POW_P0]*data[onflag_zm1];",
            "accum0 = 0 + coeff[2_POW_P0]*data[one], skip, acc0_lte_0;",
            "data[onflag] = accum0;",
            "accum0 = 0 + coeff[2_POW_P0]*data[onflag], ucr;",
            "accum0 = 0 + coeff[2_POW_P0]*data[current_freq_zm1];",
            "accum0 = 0 + coeff[start]*data[one], skip, acc0_gt_0;",
            "data[current_freq] = accum0;",
            "accum0 = 0 + coeff[2_POW_P0]*data[zero];",
            "data[counter_cycles] = accum0, skip, acc0_gt_0;",
            "nop;",
            "data[stepcount] = accum0, skip, acc0_gt_0;",
            "accum0 = 0 + coeff[2_POW_P0]*data[temp], ucr;",
            "accum0 = 0 + coeff[start]*data[one], skip, acc0_eq_0;",
            "data[current_freq] = accum0, skip, acc0_eq_0;",
            "accum0 = 0 + coeff[2_POW_M23]*data[index_LO_zm1];",
            "accum0 = accum0 + coeff[2_POW_P0]*data[index_HI_zm1];",
            "accum0 = accum0 + coeff[2_POW_M16]*data[current_freq];",
            "data[temp] = accum0;",
            "xreg = coeff[mask];",
            "nop;",
            "data[index_HI] = accum0_and_xreg;",
            "data[index_LO] = accum0_shiftleft23;",
            "accum0 = 0 + coeff[2_POW_P0]*data[temp];",
            "accum0 = accum0 - coeff[mask]*data[one], ucr;",
            "accum0 = 0 + coeff[2_POW_P0]*data[zero];",
            "accum0 = 0 + coeff[2_POW_P0]*data[one], skip, acc0_lte_0;",
            "data[reached_one_cycle] = accum0;",
            "accum0 = 0 + coeff[2_POW_P0]*data[reached_one_cycle], ucr;",
            "accum0 = 0 + coeff[2_POW_P0]*data[counter_cycles_zm1];",
            "accum0 = accum0 + coeff[2_POW_P0]*data[2m23], skip, acc0_eq_0;",
            "data[counter_cycles] = accum0;",
            "accum1 = 0 + coeff[2_POW_P0]*data[counter_cycles];",
            "accum0 = 0 + coeff[cycles]*data[one], ucr;",
            "accum0 = 0 + coeff[2_POW_P0]*data[current_freq];",
        ]));
        l.push(match self.scale {
            Scale::Linear => "accum0 = accum0 + coeff[increment]*data[one], skip, acc0_gt_acc1;".into(),
            Scale::Log => "accum0 = 0 + coeff[increment]*data[current_freq], skip, acc0_gt_acc1;".into(),
        });
        l.extend(s(&[
            "data[current_freq] = accum0;",
            "accum0 = 0 + coeff[2_POW_P0]*data[stepcount_zm1];",
            "accum0 = accum0 + coeff[2_POW_P0]*data[2m23], skip, acc0_gt_acc1;",
            "data[stepcount] = accum0;",
            "accum0 = 0 + coeff[2_POW_P0]*data[zero];",
            "data[counter_cycles] = accum0, skip, acc0_gt_acc1;",
            "accum0 = 0 + coeff[steps]*data[one];",
            "accum0 = accum0 - coeff[2_POW_P0]*data[stepcount], ucr;",
            "accum0 = 0 + coeff[2_POW_P0]*data[one];",
            "accum0 = 0 + coeff[2_POW_P0]*data[zero], skip, acc0_eq_0;",
            "data[endsweep] = accum0;",
            "accum0 = 0 + coeff[2_POW_P0]*data[zero];",
            "accum0 = 0 + coeff[2_POW_P0]*data[stepcount], skip, acc0_eq_0;",
            "data[stepcount] = accum0;",
            "accum0 = 0 + coeff[2_POW_P0]*data[endsweep], ucr;",
            "accum0 = 0 + coeff[2_POW_P0]*data[zero], skip, acc0_eq_0;",
            "data[onflag] = accum0, skip, acc0_eq_0;",
        ]));
        if !self.burst {
            // start = stop holds a continuous tone (the plain variants' extra check).
            l.extend(s(&[
                "accum0 = 0 + coeff[start]*data[one];",
                "accum0 = accum0 - coeff[stop]*data[one], ucr;",
                "nop;",
                "accum0 = accum0_abs + coeff[2_POW_P0]*data[zero], ucr;",
                "accum0 = 0 + coeff[2_POW_P0]*data[one];",
                "data[onflag] = accum0, skip, acc0_gt_0;",
            ]));
        }
        l.extend(s(&[
            "nop;",
            "accum0 = 0 + coeff[2_POW_P0]*data[onflag], ucr;",
            "accum0 = 0 + coeff[2_POW_P0]*data[zero];",
            "nop;",
            "data[index_HI] = accum0, skip, acc0_gt_0;",
            "data[index_LO] = accum0, skip, acc0_gt_0;",
            "yreg = data[index_HI];",
            "nop;",
            "xreg = coeff[sin_1 + yreg];",
            "accum0 = 0 + coeff[2_POW_P0]*data[xreg];",
            "xreg = coeff[sin_0 + yreg];",
            "accum0 = accum0 - coeff[2_POW_P0]*data[xreg];",
            "data[delta] = accum0;",
            "yreg = data[index_LO];",
            "accum0 = 0 + coeff[yreg]*data[delta];",
            "accum0 = accum0 + coeff[2_POW_P0]*data[xreg];",
            "data[temp] = accum0;",
        ]));
        if trig {
            // The ExTrig variants gate the sine by the pin; then the level.
            l.extend(s(&[
                "yreg = data[temp];",
                "accum0 = 0 + coeff[yreg]*data[I0_in];",
                "data[temp] = accum0;",
            ]));
        }
        l.extend(s(&["accum0 = 0 + coeff[level]*data[temp];", "data[O0_out] = accum0;"]));
        let layout = if trig { "I0 O0" } else { "O0" };
        Ok(Body { lines: l, layout: layout.into() })
    }

    fn coeff_values(&self) -> Vec<f64> {
        let mut v = self.sigma_words();
        v.push(self.level());
        v
    }

    fn structure_key(&self) -> String {
        format!("{CLASS} scale={:?} burst={} trigger_pin={}", self.scale, self.burst, self.trigger_pin)
    }

    fn controls(&self) -> Vec<NativeControl> {
        let count = |label: &str, min: f64, max: f64, default: f64, coeffs: Vec<usize>| NativeControl {
            label: label.into(),
            unit: None,
            min,
            max,
            hard_min: min,
            hard_max: MAX_STEPS as f64,
            default,
            coeffs,
        };
        let l = self.level_index();
        vec![
            source::frequency("Start", 20.0, vec![0, 3]),
            source::frequency("Stop", 20_000.0, vec![1, 3]),
            count("Steps", 2.0, 1000.0, 100.0, vec![5, 3]),
            count("Cycles per step", 1.0, 100.0, 4.0, vec![2]),
            source::level(vec![l]),
        ]
    }

    fn control_value(&self, k: usize) -> Option<f64> {
        match k {
            0 => Some(self.start_hz),
            1 => Some(self.stop_hz),
            2 => Some(self.steps as f64),
            3 => Some(self.cycles_per_step as f64),
            4 => Some(self.level_db),
            _ => None,
        }
    }

    fn set_control(&mut self, k: usize, value: f64) -> bool {
        let count = |v: f64, min: u32| {
            if v.is_nan() {
                min
            } else {
                v.round().clamp(min as f64, MAX_STEPS as f64) as u32
            }
        };
        match k {
            0 => self.start_hz = value,
            1 => self.stop_hz = value,
            2 => self.steps = count(value, 2),
            3 => self.cycles_per_step = count(value, 1),
            4 => self.level_db = value,
            _ => return false,
        }
        true
    }

    /// Scale, Burst, Trigger pin (structural), On (tunable: the level word, and the run word
    /// unless a pin triggers the sweep).
    fn settings(&self) -> Vec<NativeSetting> {
        let l = self.level_index();
        let on = if self.trigger_pin { vec![l] } else { vec![6, l] };
        vec![
            NativeSetting::structural(
                "Scale",
                SettingKind::Choice(vec!["Linear".into(), "Log".into()]),
                "How the frequency steps from Start to Stop.",
            ),
            NativeSetting::structural(
                "Burst",
                SettingKind::Flag,
                "Sweep once per trigger instead of repeating.",
            ),
            NativeSetting::structural(
                "Trigger pin",
                SettingKind::Flag,
                "Start the sweep from an input pin instead of the On setting.",
            ),
            NativeSetting::tunable(
                "On",
                SettingKind::Flag,
                "Output the signal (off: silence, a parameter write).",
                on,
            ),
        ]
    }

    fn setting_value(&self, k: usize) -> Option<u32> {
        let v =
            [(self.scale == Scale::Log) as u32, self.burst as u32, self.trigger_pin as u32, self.on as u32];
        v.get(k).copied()
    }

    fn set_setting(&mut self, k: usize, value: u32) -> bool {
        match k {
            0 => self.scale = if value == 0 { Scale::Linear } else { Scale::Log },
            1 => self.burst = value != 0,
            2 => self.trigger_pin = value != 0,
            3 => self.on = value != 0,
            _ => return false,
        }
        true
    }

    fn sanitize(&mut self) {
        let d = Sweep::default();
        channels::finite(&mut self.start_hz, d.start_hz);
        channels::finite(&mut self.stop_hz, d.stop_hz);
        channels::finite(&mut self.level_db, d.level_db);
        self.steps = self.steps.clamp(2, MAX_STEPS);
        self.cycles_per_step = self.cycles_per_step.clamp(1, MAX_STEPS);
    }

    /// The matching SigmaStudio sweep cell, then a `Gain1940AlgNS` holding the level.
    fn reference(&self) -> Reference {
        let class = self.reference_class();
        let mut ic = Ic::new();
        let sweep = ic.add(class, self.sigma_words());
        let gain = ic.add("Gain1940AlgNS", vec![self.level()]);
        let pin = |c: &str, is_input, k| crate::support::schematic_pin(c, 0, is_input, k);
        ic.connect(
            PinRef { cell: sweep, pin: pin(class, false, 0) },
            PinRef { cell: gain, pin: pin("Gain1940AlgNS", true, 0) },
        );
        let inputs = if self.trigger_pin {
            vec![vec![PinRef { cell: sweep, pin: pin(class, true, 0) }]]
        } else {
            Vec::new()
        };
        Reference { ic, inputs, outputs: vec![PinRef { cell: gain, pin: pin("Gain1940AlgNS", false, 0) }] }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_and_variants() {
        let s = Sweep { level_db: 0.0, on: true, ..Sweep::default() };
        let v = s.coeff_values();
        assert_eq!(v.len(), 8);
        assert_eq!(v[0], 20.0 / 24_000.0);
        assert_eq!(v[6], 1.0);
        assert_eq!(v[7], 1.0);
        let f = s.frequencies();
        assert_eq!((f.len(), f[0], f[99].round()), (100, 20.0, 20_000.0));
        let t = Sweep { trigger_pin: true, on: false, ..s.clone() };
        assert_eq!(t.coeff_values().len(), 7);
        assert_eq!(t.coeff_values()[6], 0.0);
        assert_eq!(t.reference_class(), "LogSweepExTrigAlg");
        let mut b = Sweep { scale: Scale::Linear, burst: true, ..s };
        assert_eq!(b.reference_class(), "LinearSweepAlgBurst");
        assert!(b.set_control(2, 1.0) && b.steps == 2);
        assert!(b.duration_s() > 0.0);
    }
}
