//! `Native.Oscillator`: a square, triangle, sawtooth or pulse oscillator.
//!
//! Each shape is a different SigmaStudio program, so the shape is structural, and each body is that
//! cell's code verbatim (NOPs included):
//!
//! - **Square**: `SquareAlg`: the sine lookup's phase accumulator and interpolation, then ±1 by the
//!   sign of the interpolated sine.
//! - **Triangle**: `TriAlg`: a 4-point table `[0, 1, 0, −1]` in parameter RAM read with linear
//!   interpolation. As in `TriAlg`, the interpolation past the last entry reads the word after the
//!   table, which is `mask` (3 LSB, ≈ 0); the block declares its words in the same order.
//! - **Saw**: `SawAlg`: `1 − 2·phase`, a falling ramp from +1 to −1. `SawAlg` declares a `mask` word
//!   it never reads (its AND uses the frequency still in `xreg`, which only touches bits the ramp
//!   ignores); the block leaves that word out.
//! - **Pulse**: `PulseAlg`: a remainder counting down by `f/fs` per sample and wrapping at 0; the
//!   output is 1 while the remainder is at or below the duty cycle, else 0 (a unipolar pulse).
//!   With `Round` on, the wrap restarts at exactly 1, so the period is a whole number of samples.
//!
//! Every shape ends with `output = ison · value`; SigmaStudio's checkbox writes `ison` as 0 / 1,
//! here it holds the level (`on ? 10^(dB/20) : 0`), so level and on/off cost nothing. The reference
//! is the shape's cell with that word: class A.

use super::source::{self, DEFAULT_LEVEL_DB, FS};
use super::{channels, Body, NativeControl, NativeGen, NativeSetting, Reference, SettingKind};
use crate::schematic::{Ic, PinRef};
use serde::{Deserialize, Serialize};

/// Class name.
pub const CLASS: &str = "Native.Oscillator";

/// SigmaStudio cells this block replaces (sample for sample).
pub const REPLACES: &[&str] = &["SquareAlg", "TriAlg", "SawAlg", "PulseAlg"];

/// One LSB of a 5.23 word (28.0 integers are stored as `n` LSBs).
const LSB: f64 = 1.0 / 8_388_608.0;

/// The waveform. Structural (each is a different program).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Shape {
    /// ±1 square wave (`SquareAlg`).
    #[default]
    Square,
    /// Triangle wave between ±1 (`TriAlg`).
    Triangle,
    /// Falling sawtooth from +1 to −1 (`SawAlg`).
    Saw,
    /// 0 / 1 pulse with a duty cycle (`PulseAlg`).
    Pulse,
}

impl Shape {
    /// Every shape, in toolbox order.
    pub const ALL: [Shape; 4] = [Shape::Square, Shape::Triangle, Shape::Saw, Shape::Pulse];

    /// The SigmaStudio cell with this shape's code.
    pub fn reference_class(self) -> &'static str {
        match self {
            Shape::Square => "SquareAlg",
            Shape::Triangle => "TriAlg",
            Shape::Saw => "SawAlg",
            Shape::Pulse => "PulseAlg",
        }
    }

    /// Display name.
    pub fn label(self) -> &'static str {
        match self {
            Shape::Square => "Square",
            Shape::Triangle => "Triangle",
            Shape::Saw => "Saw",
            Shape::Pulse => "Pulse",
        }
    }
}

/// Settings of a [`CLASS`] block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Oscillator {
    /// Waveform. Structural.
    pub shape: Shape,
    /// Frequency in Hz (at the default 48 kHz sample rate). Tunable.
    pub freq_hz: f64,
    /// Output level in dB (0 dB = ±1, or 0..1 for the pulse). Tunable.
    pub level_db: f64,
    /// Output on (`false` = silence; the oscillator keeps running). Tunable.
    pub on: bool,
    /// Pulse only: the share of each period the output is high, in % (0..=100). Tunable.
    pub duty_pct: f64,
    /// Pulse only: round the period to a whole number of samples (`PulseAlg`'s "Round"). Tunable.
    pub rounded: bool,
}

impl Default for Oscillator {
    fn default() -> Oscillator {
        Oscillator {
            shape: Shape::Square,
            freq_hz: 1000.0,
            level_db: DEFAULT_LEVEL_DB,
            on: true,
            duty_pct: 50.0,
            rounded: false,
        }
    }
}

impl Oscillator {
    /// The default oscillator with `shape`.
    pub fn with_shape(shape: Shape) -> Oscillator {
        Oscillator { shape, ..Oscillator::default() }
    }

    fn level(&self) -> f64 {
        source::level_word(self.level_db, self.on)
    }

    /// Indices of the frequency and level coefficients.
    fn freq_level_index(&self) -> (usize, usize) {
        match self.shape {
            Shape::Square => (1, 2),
            Shape::Triangle => (5, 6),
            Shape::Saw => (0, 1),
            Shape::Pulse => (0, 2),
        }
    }

    /// The pulse's per-sample step: `f/fs` (`PulseAlg`'s formula), or rounded to a period of
    /// `N = round(fs/f)` samples: `1/N` rounded up to the next LSB, so the remainder needs exactly N
    /// steps to wrap.
    fn pulse_step(&self) -> f64 {
        let f = if self.freq_hz.is_nan() { 0.0 } else { self.freq_hz.clamp(0.0, FS) };
        if !self.rounded {
            return f / FS;
        }
        let n = (FS / f.max(1e-9)).round().clamp(1.0, 8_388_608.0);
        (8_388_608.0 / n).ceil() * LSB
    }

    fn duty(&self) -> f64 {
        if self.duty_pct.is_nan() {
            0.5
        } else {
            self.duty_pct.clamp(0.0, 100.0) / 100.0
        }
    }

    fn is_pulse(&self) -> bool {
        self.shape == Shape::Pulse
    }
}

/// The 256-entry lookup oscillators' accumulator update (`SquareAlg`, `TriAlg`), `scale` the
/// increment's weight (`2_POW_M16` for 256 entries, `2_POW_M22` for 4).
fn accumulate(scale: &str) -> Vec<String> {
    vec![
        "accum0 = 0 + coeff[2_POW_M23]*data[index_zm1_LO];".into(),
        "accum0 = accum0 + coeff[2_POW_P0]*data[index_zm1_HI];".into(),
        "xreg = coeff[increment];".into(),
        format!("accum0 = accum0 + coeff[{scale}]*data[xreg];"),
        "xreg = coeff[mask];".into(),
        "data[index_HI] = accum0_and_xreg;".into(),
        "data[index_LO] = accum0_shiftleft23;".into(),
        "yreg = data[index_HI];".into(),
        "nop;".into(),
    ]
}

const STATE: [&str; 6] = [
    "#set_shiftreg_len 1",
    "#define_data index_zm1_HI auto",
    "#define_data index_HI auto",
    "#end_set_shiftreg",
    "#define_data index_zm1_LO auto",
    "#define_data index_LO auto",
];

impl NativeGen for Oscillator {
    fn class(&self) -> &'static str {
        CLASS
    }

    fn pins(&self) -> (Vec<String>, Vec<String>) {
        (Vec::new(), vec!["Output".into()])
    }

    fn body(&self) -> Result<Body, String> {
        let s = |v: &[&str]| v.iter().map(|l| l.to_string()).collect::<Vec<_>>();
        let mut lines = vec!["#define_data O0_out auto".to_string()];
        match self.shape {
            Shape::Square => {
                lines.extend(s(&STATE));
                lines.extend(s(&[
                    "#define_spi_coeff mask @auto_coeff",
                    "#define_spi_coeff increment @auto_coeff",
                    "#define_spi_coeff level @auto_coeff",
                    "#define_data delta auto",
                    "#define_data temp auto",
                ]));
                lines.extend(accumulate("2_POW_M16"));
                lines.extend(s(&[
                    "xreg = coeff[sin_1 + yreg];",
                    "accum0 = 0 + coeff[2_POW_P0]*data[xreg];",
                    "xreg = coeff[sin_0 + yreg];",
                    "accum0 = accum0 - coeff[2_POW_P0]*data[xreg];",
                    "data[delta] = accum0;",
                    "yreg = data[index_LO];",
                    "accum0 = 0 + coeff[yreg]*data[delta];",
                    "accum0 = accum0 + coeff[2_POW_P0]*data[xreg], ucr;",
                    "accum0 = 0 + coeff[2_POW_P0]*data[one];",
                    "accum0 = 0 - coeff[2_POW_P0]*data[one], skip, acc0_gt_0;",
                ]));
            }
            Shape::Triangle => {
                lines.extend(s(&[
                    "#define_spi_coeff table @auto_coeff",
                    "#define_spi_coeff table_p1 @auto_coeff",
                    "#define_spi_coeff table_p2 @auto_coeff",
                    "#define_spi_coeff table_p3 @auto_coeff",
                ]));
                lines.extend(s(&STATE));
                lines.extend(s(&[
                    "#define_spi_coeff mask @auto_coeff",
                    "#define_spi_coeff increment @auto_coeff",
                    "#define_spi_coeff level @auto_coeff",
                    "#define_data delta auto",
                    "#define_data temp auto",
                ]));
                lines.extend(accumulate("2_POW_M22"));
                lines.extend(s(&[
                    "xreg = coeff[table_p1 + yreg];",
                    "accum0 = 0 + coeff[2_POW_P0]*data[xreg];",
                    "xreg = coeff[table + yreg];",
                    "accum0 = accum0 - coeff[2_POW_P0]*data[xreg];",
                    "data[delta] = accum0;",
                    "yreg = data[index_LO];",
                    "accum0 = 0 + coeff[yreg]*data[delta];",
                    "accum0 = accum0 + coeff[2_POW_P0]*data[xreg];",
                ]));
            }
            Shape::Saw => {
                lines.extend(s(&STATE));
                lines.extend(s(&[
                    "#define_spi_coeff increment @auto_coeff",
                    "#define_spi_coeff level @auto_coeff",
                    "#define_data temp auto",
                    "accum0 = 0 + coeff[2_POW_M23]*data[index_zm1_LO];",
                    "accum0 = accum0 + coeff[2_POW_P0]*data[index_zm1_HI];",
                    "xreg = coeff[increment];",
                    "accum0 = accum0 + coeff[2_POW_M23]*data[xreg];",
                    "nop;",
                    "data[index_HI] = accum0_and_xreg;",
                    "data[index_LO] = accum0_shiftleft23;",
                    "accum0 = 0 - coeff[2_POW_P1]*data[index_LO];",
                    "accum0 = accum0 + coeff[2_POW_P0]*data[one];",
                ]));
            }
            Shape::Pulse => {
                lines.extend(s(&[
                    "#set_shiftreg_len 1",
                    "#define_data remainder_zm1 auto",
                    "#define_data remainder auto",
                    "#end_set_shiftreg",
                    "#define_spi_coeff step @auto_coeff",
                    "#define_spi_coeff duty @auto_coeff",
                    "#define_spi_coeff level @auto_coeff",
                    "#define_spi_coeff rounded @auto_coeff",
                    "#define_data temp auto",
                    "accum0 = 0 + coeff[rounded]*data[one], ucr;",
                    "accum0 = 0 + coeff[2_POW_P0]*data[remainder_zm1];",
                    "accum0 = accum0 - coeff[step]*data[one];",
                    "accum1 = accum0 + coeff[2_POW_P0]*data[one];",
                    "accum1 = 0 + coeff[2_POW_P0]*data[one], skip, acc0_eq_0;",
                    "accum0 = accum0 + coeff[2_POW_P0]*data[zero], ucr;",
                    "nop;",
                    "accum0 = accum1 + coeff[2_POW_P0]*data[zero], skip, acc0_gt_0;",
                    "data[remainder] = accum0;",
                    "accum1 = 0 + coeff[duty]*data[one], ucr;",
                    "accum0 = 0 + coeff[2_POW_P0]*data[zero];",
                    "accum0 = 0 + coeff[2_POW_P0]*data[one], skip, acc0_gt_acc1;",
                ]));
            }
        }
        lines.extend(s(&[
            "data[temp] = accum0;",
            "accum0 = 0 + coeff[level]*data[temp];",
            "data[O0_out] = accum0;",
        ]));
        Ok(Body { lines, layout: "O0".into() })
    }

    fn coeff_values(&self) -> Vec<f64> {
        let inc = source::osc_increment(self.freq_hz);
        let level = self.level();
        match self.shape {
            Shape::Square => vec![255.0 * LSB, inc, level],
            Shape::Triangle => vec![0.0, 1.0, 0.0, -1.0, 3.0 * LSB, inc, level],
            // SigmaStudio's `saw_increment`: f / fs.
            Shape::Saw => vec![self.freq_hz.clamp(0.0, FS) / FS, level],
            Shape::Pulse => {
                vec![self.pulse_step(), self.duty(), level, if self.rounded { 1.0 } else { 0.0 }]
            }
        }
    }

    fn structure_key(&self) -> String {
        format!("{CLASS} shape={:?}", self.shape)
    }

    fn controls(&self) -> Vec<NativeControl> {
        let (f, l) = self.freq_level_index();
        let mut c = vec![source::frequency("Frequency", 1000.0, vec![f]), source::level(vec![l])];
        if self.is_pulse() {
            c.push(NativeControl {
                label: "Duty cycle".into(),
                unit: None,
                min: 0.0,
                max: 100.0,
                hard_min: 0.0,
                hard_max: 100.0,
                default: 50.0,
                coeffs: vec![1],
            });
        }
        c
    }

    fn control_value(&self, k: usize) -> Option<f64> {
        match k {
            0 => Some(self.freq_hz),
            1 => Some(self.level_db),
            2 if self.is_pulse() => Some(self.duty_pct),
            _ => None,
        }
    }

    fn set_control(&mut self, k: usize, value: f64) -> bool {
        match k {
            0 => self.freq_hz = value,
            1 => self.level_db = value,
            2 if self.is_pulse() => self.duty_pct = value,
            _ => return false,
        }
        true
    }

    /// Shape (structural), On (tunable: the level word), and for a pulse Round (tunable).
    fn settings(&self) -> Vec<NativeSetting> {
        let (_, l) = self.freq_level_index();
        let mut s = vec![
            NativeSetting::structural(
                "Shape",
                SettingKind::Choice(Shape::ALL.iter().map(|s| format!("{s:?}")).collect()),
                "The waveform (each is its own program).",
            ),
            NativeSetting::tunable(
                "On",
                SettingKind::Flag,
                "Output the signal (off: silence, a parameter write).",
                vec![l],
            ),
        ];
        if self.is_pulse() {
            s.push(NativeSetting::tunable(
                "Round",
                SettingKind::Flag,
                "Round the period to whole samples (SigmaStudio's pulse option).",
                vec![3, 0],
            ));
        }
        s
    }

    fn setting_value(&self, k: usize) -> Option<u32> {
        match k {
            0 => Shape::ALL.iter().position(|s| *s == self.shape).map(|p| p as u32),
            1 => Some(self.on as u32),
            2 if self.is_pulse() => Some(self.rounded as u32),
            _ => None,
        }
    }

    fn set_setting(&mut self, k: usize, value: u32) -> bool {
        match k {
            0 => self.shape = Shape::ALL[(value as usize).min(Shape::ALL.len() - 1)],
            1 => self.on = value != 0,
            2 if self.is_pulse() => self.rounded = value != 0,
            _ => return false,
        }
        true
    }

    fn sanitize(&mut self) {
        let d = Oscillator::default();
        channels::finite(&mut self.freq_hz, d.freq_hz);
        channels::finite(&mut self.level_db, d.level_db);
        channels::finite(&mut self.duty_pct, d.duty_pct);
    }

    /// The shape's SigmaStudio cell, its `ison` word holding the level.
    fn reference(&self) -> Reference {
        let mut v = self.coeff_values();
        let params = match self.shape {
            // TriAlg: `""`, `_p1` (its table's last two words are the reserved block that follows,
            // SigmaStudio's default [0, −1]), mask, freq, ison.
            Shape::Triangle => vec![v[0], v[1], v[4], v[5], v[6]],
            // SawAlg's unused mask word (SigmaStudio leaves it 0).
            Shape::Saw => {
                v.insert(0, 0.0);
                v
            }
            _ => v,
        };
        let mut ic = Ic::new();
        let id = ic.add(self.shape.reference_class(), params);
        Reference { ic, inputs: Vec::new(), outputs: vec![PinRef { cell: id, pin: 1 }] }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pulse_words() {
        let p = Oscillator {
            shape: Shape::Pulse,
            freq_hz: 1000.0,
            duty_pct: 25.0,
            level_db: 0.0,
            on: true,
            ..Oscillator::default()
        };
        assert_eq!(p.coeff_values(), [1000.0 / FS, 0.25, 1.0, 0.0]);
        let r = Oscillator { rounded: true, freq_hz: 1001.0, ..p.clone() };
        // 48 samples: the step is 1/48 rounded up, so 48 steps reach 0 and 47 don't.
        let s = (r.coeff_values()[0] / LSB) as i64;
        assert!(48 * s >= 1 << 23 && 47 * s < 1 << 23);
        assert_eq!(r.coeff_values()[3], 1.0);
        assert_eq!((p.controls().len(), p.settings().len()), (3, 3));
        assert_eq!((Oscillator::default().controls().len(), Oscillator::default().settings().len()), (2, 2));
        assert!(!Oscillator::default().clone().set_control(2, 10.0));
        assert_eq!(p.settings()[2].coeffs, [3, 0]);
    }
}
