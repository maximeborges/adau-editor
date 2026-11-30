//! `Native.Compare`: a per-channel comparator producing a control signal, one shared setting.
//!
//! | [`CompareMode`] | Output | SigmaStudio equivalent |
//! |---|---|---|
//! | `Above` | `high` while the input is above `threshold`, else 0 | `DCInpAlg` → `SubAlg` → `MaxAlg` (with 0) → `BufferAlg`: class A |
//! | `Above` + hysteresis | turns on above `threshold`, off at or below `threshold − width`, else holds | none: class C, its own reference |
//! | `Crossing` | 1.0 for the one sample the input crosses `threshold` (either way), else 0 | `ValueCrossAlg` ("ValXDetect"), its code verbatim: class A |
//! | `Zero` | `high` while the input is exactly 0, else 0 | `ZeroCompareAlg`, grown: class A |
//! | `NonZero` | `high` while the input is not 0, else 0 | `BufferAlg` ("LBuffer"), grown: class A |
//!
//! `high` is SigmaStudio's bit-select word, 2^bit as a 28.0 integer (bit 23 = 1.0, the default;
//! bit 0 = the integer 1). Thresholds are linear (1.0 = full scale).
//!
//! **Above**: `in − threshold` is latched and the output word chosen by a conditional load, 5
//! instructions per channel where the SigmaStudio chain takes 14 (plus its DC cells). With
//! hysteresis the previous output is the state: per channel `accum1` starts from it, is cleared
//! when the input is at or below the release level and set when above the threshold. Each
//! channel's output store is placed after the next channel's first MAC, so only one NOP closes
//! the block. `CondAlg` / `CondAlg2` (select between inputs by a comparison) are not covered: their
//! comparison is a structural `State` SigmaStudio sets per instance, whose variants aren't
//! captured.

use super::{
    channels, own_reference, Body, NativeBlock, NativeControl, NativeGen, NativeSetting, Reference,
    SettingKind,
};
use crate::schematic::{Ic, PinRef};
use serde::{Deserialize, Serialize};

/// Class name.
pub const CLASS: &str = "Native.Compare";

/// SigmaStudio cells this block covers.
pub const REPLACES: &[&str] = &[ZERO_CLASS, NONZERO_CLASS, CROSS_CLASS];

/// Most channels.
pub const MAX_CHANNELS: u16 = channels::MAX_CHANNELS;

const ZERO_CLASS: &str = "ZeroCompareAlg";
const NONZERO_CLASS: &str = "BufferAlg";
const CROSS_CLASS: &str = "ValueCrossAlg";
const DC_CLASS: &str = "DCInpAlg";
const SUB_CLASS: &str = "SubAlg";
const MAX_CLASS: &str = "MaxAlg";

/// What a [`Compare`] block detects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CompareMode {
    /// The input is above the threshold (optionally with hysteresis).
    #[default]
    Above,
    /// The input crossed the threshold since the previous sample (a one-sample 1.0 pulse).
    Crossing,
    /// The input is exactly zero (a logic inverter).
    Zero,
    /// The input is not zero (a logic buffer).
    NonZero,
}

/// Every mode, in the Mode setting's order.
const MODES: [CompareMode; 4] =
    [CompareMode::Above, CompareMode::Crossing, CompareMode::Zero, CompareMode::NonZero];

/// Settings of a [`CLASS`] block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Compare {
    /// Channels (1..=[`MAX_CHANNELS`]), compared independently. Structural.
    pub channels: u16,
    /// What is detected. Structural.
    pub mode: CompareMode,
    /// `Above` only: hold the output between `threshold − hysteresis_width` and `threshold`.
    /// Structural.
    pub hysteresis: bool,
    /// The level compared with (`Above`, `Crossing`), linear. Tunable.
    pub threshold: f64,
    /// How far below `threshold` the output turns off again (`Above` with hysteresis, ≥ 0),
    /// linear. Tunable.
    pub hysteresis_width: f64,
    /// The output word while true (`Above`, `Zero`, `NonZero`): 2^bit, 0..=27 (23 = 1.0).
    /// Tunable.
    pub bit: u8,
}

impl Default for Compare {
    fn default() -> Compare {
        Compare {
            channels: 1,
            mode: CompareMode::Above,
            hysteresis: false,
            threshold: 0.5,
            hysteresis_width: 0.1,
            bit: 23,
        }
    }
}

impl Compare {
    fn latched(&self) -> bool {
        self.mode == CompareMode::Above && self.hysteresis
    }

    /// Coefficient names in declaration order.
    fn coeff_names(&self) -> &'static [&'static str] {
        match self.mode {
            CompareMode::Above if self.hysteresis => &["threshold", "release", "high"],
            CompareMode::Above => &["threshold", "high"],
            CompareMode::Crossing => &["threshold"],
            CompareMode::Zero | CompareMode::NonZero => &["high"],
        }
    }

    fn high(&self) -> f64 {
        channels::sigma_values(NONZERO_CLASS, &[self.bit.min(27) as f64], 1)[0]
    }

    fn level(x: f64) -> f64 {
        channels::sigma_values(DC_CLASS, &[x], 1)[0]
    }

    fn above_lines(&self, n: usize) -> Vec<String> {
        let mut l = Vec::new();
        if !self.latched() {
            for ch in 0..n {
                l.extend([
                    format!("accum0 = 0 + coeff[2_POW_P0]*data[I{ch}_in];"),
                    "accum0 = accum0 - coeff[threshold]*data[one], ucr;".into(),
                    "accum0 = 0 + coeff[2_POW_P0]*data[zero];".into(),
                    "accum0 = 0 + coeff[high]*data[one], skip, acc0_lte_0;".into(),
                    format!("data[O{ch}_out] = accum0;"),
                ]);
            }
            return l;
        }
        for ch in 0..n {
            l.push(format!("accum0 = 0 + coeff[2_POW_P0]*data[I{ch}_in];"));
            if ch > 0 {
                l.push(format!("data[O{}_out] = accum1;", ch - 1));
            }
            l.extend([
                format!("accum1 = 0 + coeff[2_POW_P0]*data[state_zm1_ch{ch}];"),
                "accum0 = accum0 - coeff[release]*data[one], ucr;".into(),
                "accum1 = 0 + coeff[2_POW_P0]*data[zero], skip, acc0_gt_0;".into(),
                format!("accum0 = 0 + coeff[2_POW_P0]*data[I{ch}_in];"),
                "accum0 = accum0 - coeff[threshold]*data[one], ucr;".into(),
                "accum1 = 0 + coeff[high]*data[one], skip, acc0_lte_0;".into(),
                format!("data[state_ch{ch}] = accum1;"),
            ]);
        }
        l.extend(["nop;".to_string(), format!("data[O{}_out] = accum1;", n - 1)]);
        l
    }

    fn logic_lines(&self, n: usize) -> Vec<String> {
        let (first, second) = if self.mode == CompareMode::Zero {
            ("coeff[high]*data[one]", "coeff[2_POW_P0]*data[zero]")
        } else {
            ("coeff[2_POW_P0]*data[zero]", "coeff[high]*data[one]")
        };
        let mut l = Vec::new();
        for ch in 0..n {
            l.extend([
                format!("accum0 = 0 + coeff[2_POW_P0]*data[I{ch}_in], ucr;"),
                format!("accum0 = 0 + {first};"),
                format!("accum0 = 0 + {second}, skip, acc0_eq_0;"),
                format!("data[O{ch}_out] = accum0;"),
            ]);
        }
        l
    }
}

impl NativeGen for Compare {
    fn class(&self) -> &'static str {
        CLASS
    }

    fn pins(&self) -> (Vec<String>, Vec<String>) {
        channels::pin_labels(self.channels)
    }

    fn body(&self) -> Result<Body, String> {
        let n = channels::check(CLASS, self.channels)?;
        if self.mode == CompareMode::Crossing {
            let mut lines = Vec::new();
            for ch in 0..n {
                lines.extend(channels::template_channel(
                    CROSS_CLASS,
                    ch,
                    &[("Cross", "threshold")],
                    &["temp"],
                )?);
            }
            return Ok(Body { lines, layout: channels::layout(n) });
        }
        let mut lines: Vec<String> =
            self.coeff_names().iter().map(|c| format!("#define_spi_coeff {c} @auto_coeff")).collect();
        for ch in 0..n {
            lines.push(format!("#define_data I{ch}_in auto"));
            lines.push(format!("#define_data O{ch}_out auto"));
            if self.latched() {
                lines.push(format!("#define_data state_zm1_ch{ch} auto"));
                lines.push(format!("#define_data state_ch{ch} auto"));
            }
        }
        lines.extend(if self.mode == CompareMode::Above { self.above_lines(n) } else { self.logic_lines(n) });
        Ok(Body { lines, layout: channels::layout(n) })
    }

    fn coeff_values(&self) -> Vec<f64> {
        self.coeff_names()
            .iter()
            .map(|c| match *c {
                "threshold" => Compare::level(self.threshold),
                "release" => Compare::level(self.threshold - self.hysteresis_width.max(0.0)),
                _ => self.high(),
            })
            .collect()
    }

    fn structure_key(&self) -> String {
        format!("{CLASS} channels={} mode={:?} hysteresis={}", self.channels, self.mode, self.latched())
    }

    fn controls(&self) -> Vec<NativeControl> {
        let level = |label: &str, min: f64, default: f64, k: usize| NativeControl {
            label: label.into(),
            unit: Some("FS"),
            min,
            max: 1.0,
            hard_min: -16.0,
            hard_max: 15.999_999,
            default,
            coeffs: vec![k],
        };
        let names = self.coeff_names();
        let at = |c: &str| names.iter().position(|n| *n == c).unwrap_or(0);
        let mut v = Vec::new();
        if names.contains(&"threshold") {
            v.push(level("Threshold", -1.0, 0.5, at("threshold")));
        }
        if names.contains(&"release") {
            let mut c = level("Hysteresis", 0.0, 0.1, at("release"));
            c.hard_min = 0.0;
            v.push(c);
        }
        if names.contains(&"high") {
            v.push(NativeControl {
                label: "Output bit".into(),
                unit: None,
                min: 0.0,
                max: 27.0,
                hard_min: 0.0,
                hard_max: 27.0,
                default: 23.0,
                coeffs: vec![at("high")],
            });
        }
        v
    }

    fn control_value(&self, k: usize) -> Option<f64> {
        let names = self.coeff_names();
        let mut v = Vec::new();
        if names.contains(&"threshold") {
            v.push(self.threshold);
        }
        if names.contains(&"release") {
            v.push(self.hysteresis_width);
        }
        if names.contains(&"high") {
            v.push(self.bit as f64);
        }
        v.get(k).copied()
    }

    fn set_control(&mut self, k: usize, value: f64) -> bool {
        let names = self.coeff_names();
        let mut slots: Vec<&str> = Vec::new();
        if names.contains(&"threshold") {
            slots.push("threshold");
        }
        if names.contains(&"release") {
            slots.push("width");
        }
        if names.contains(&"high") {
            slots.push("bit");
        }
        match slots.get(k) {
            Some(&"threshold") => self.threshold = value,
            Some(&"width") => self.hysteresis_width = value.max(0.0),
            Some(_) => self.bit = value.round().clamp(0.0, 27.0) as u8,
            None => return false,
        }
        true
    }

    /// Channels, Mode, Hysteresis (all structural).
    fn settings(&self) -> Vec<NativeSetting> {
        vec![
            NativeSetting::channels(MAX_CHANNELS),
            NativeSetting::structural(
                "Mode",
                SettingKind::Choice(
                    ["Above threshold", "Crossing", "Is zero", "Is not zero"]
                        .into_iter()
                        .map(String::from)
                        .collect(),
                ),
                "What sets the output.",
            ),
            NativeSetting::structural(
                "Hysteresis",
                SettingKind::Flag,
                "Above threshold only: turn off again only below threshold − hysteresis.",
            ),
        ]
    }

    fn setting_value(&self, k: usize) -> Option<u32> {
        match k {
            0 => Some(self.channels as u32),
            1 => MODES.iter().position(|m| *m == self.mode).map(|p| p as u32),
            2 => Some(self.hysteresis as u32),
            _ => None,
        }
    }

    fn set_setting(&mut self, k: usize, value: u32) -> bool {
        match k {
            0 => self.channels = channels::clamp(value),
            1 => self.mode = MODES[(value as usize).min(MODES.len() - 1)],
            2 => self.hysteresis = value != 0,
            _ => return false,
        }
        true
    }

    fn sanitize(&mut self) {
        self.channels = channels::clamp(self.channels as u32);
        let d = Compare::default();
        channels::finite(&mut self.threshold, d.threshold);
        channels::finite(&mut self.hysteresis_width, d.hysteresis_width);
        self.hysteresis_width = self.hysteresis_width.max(0.0);
        self.bit = self.bit.min(27);
    }

    /// See the module table.
    fn reference(&self) -> Reference {
        let n = self.channels;
        let mut ic = Ic::new();
        let mut r = Reference::default();
        let grown = |ic: &mut Ic, r: &mut Reference, class: &str, params: Vec<f64>| -> u32 {
            let id = ic.add_repeated(class, params, n);
            for k in 0..n as usize {
                r.outputs.push(channels::cell_pin(id, class, n, false, k));
            }
            id
        };
        match self.mode {
            CompareMode::Above if self.hysteresis => {
                return own_reference(NativeBlock::Compare(self.clone()))
            }
            CompareMode::Above => {
                let w = self.coeff_values();
                let dc = ic.add(DC_CLASS, vec![w[0]]);
                let zero = ic.add(DC_CLASS, vec![0.0]);
                let dc_out = |c: u32| PinRef { cell: c, pin: 1 };
                let mut maxes = Vec::new();
                for _ in 0..n {
                    let sub = ic.add_repeated(SUB_CLASS, Vec::new(), 2);
                    let max = ic.add_repeated(MAX_CLASS, Vec::new(), 2);
                    r.inputs.push(vec![channels::cell_pin(sub, SUB_CLASS, 2, true, 0)]);
                    ic.connect(dc_out(dc), channels::cell_pin(sub, SUB_CLASS, 2, true, 1));
                    ic.connect(
                        channels::cell_pin(sub, SUB_CLASS, 2, false, 0),
                        channels::cell_pin(max, MAX_CLASS, 2, true, 0),
                    );
                    ic.connect(dc_out(zero), channels::cell_pin(max, MAX_CLASS, 2, true, 1));
                    maxes.push(max);
                }
                let buf = grown(&mut ic, &mut r, NONZERO_CLASS, vec![w[1]]);
                for (k, &m) in maxes.iter().enumerate() {
                    ic.connect(
                        channels::cell_pin(m, MAX_CLASS, 2, false, 0),
                        channels::cell_pin(buf, NONZERO_CLASS, n, true, k),
                    );
                }
            }
            CompareMode::Crossing => {
                for _ in 0..n {
                    let id = ic.add(CROSS_CLASS, self.coeff_values());
                    r.inputs.push(vec![channels::cell_pin(id, CROSS_CLASS, 0, true, 0)]);
                    r.outputs.push(channels::cell_pin(id, CROSS_CLASS, 0, false, 0));
                }
            }
            CompareMode::Zero | CompareMode::NonZero => {
                let class = if self.mode == CompareMode::Zero { ZERO_CLASS } else { NONZERO_CLASS };
                let id = grown(&mut ic, &mut r, class, self.coeff_values());
                for k in 0..n as usize {
                    r.inputs.push(vec![channels::cell_pin(id, class, n, true, k)]);
                }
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
    fn coefficient_words() {
        let c = Compare { hysteresis: true, threshold: 0.25, hysteresis_width: 0.5, ..Compare::default() };
        assert_eq!(c.coeff_values(), [0.25, -0.25, 1.0]);
        let z = Compare { mode: CompareMode::Zero, bit: 0, ..Compare::default() };
        assert_eq!(z.coeff_values(), [1.0 / (1u32 << 23) as f64]);
    }
}
