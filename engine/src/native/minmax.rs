//! `Native.MinMax`: the largest, smallest or largest absolute value of N inputs, or the absolute
//! value of N channels.
//!
//! | [`MinMaxOp`] | Pins | SigmaStudio equivalent |
//! |---|---|---|
//! | `Max` | N in (2..=16), 1 out | `MaxAlg` grown to N |
//! | `Min` | N in (2..=15), 1 out | `MinAlg` grown to N |
//! | `AbsMax` | N in (2..=15), 1 out | `AbsMaxAlg` grown to N |
//! | `Abs` | N in, N out (1..=8) | one `AbsAlg` per channel |
//!
//! All class A: the result is the same input word SigmaStudio's code picks (ties pick equal
//! words). The code is shorter: the running result stays in `accum1`, and each further input is
//! latched against it and loaded only when it wins (`accum0 = in, ucr; accum1 = in, skip, …`),
//! 2 instructions per input where `MaxAlg` / `MinAlg` take 5 and `AbsMaxAlg` 7, and no `temp`
//! words. `AbsMax` stores each `|in|` once (after the NOP `accum0_abs` needs) and compares that.
//! `Abs` is `AbsAlg`'s code per channel.

use super::{channels, Body, NativeControl, NativeGen, NativeSetting, Reference, SettingKind};
use crate::schematic::Ic;
use serde::{Deserialize, Serialize};

/// Class name.
pub const CLASS: &str = "Native.MinMax";

/// SigmaStudio cells this block covers.
pub const REPLACES: &[&str] = &["MaxAlg", "MinAlg", "AbsMaxAlg", "AbsAlg"];

/// The operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MinMaxOp {
    /// The largest input.
    #[default]
    Max,
    /// The smallest input.
    Min,
    /// The largest `|input|`.
    AbsMax,
    /// `|input|` per channel.
    Abs,
}

impl MinMaxOp {
    /// The SigmaStudio cell.
    pub fn reference_class(self) -> &'static str {
        match self {
            MinMaxOp::Max => "MaxAlg",
            MinMaxOp::Min => "MinAlg",
            MinMaxOp::AbsMax => "AbsMaxAlg",
            MinMaxOp::Abs => "AbsAlg",
        }
    }

    /// The input-count range (`Abs`: channels).
    pub fn input_range(self) -> (u16, u16) {
        match self {
            MinMaxOp::Max => (2, 16),
            MinMaxOp::Min | MinMaxOp::AbsMax => (2, 15),
            MinMaxOp::Abs => (1, channels::MAX_CHANNELS),
        }
    }
}

/// Every operation, in the Operation setting's order.
const OPS: [MinMaxOp; 4] = [MinMaxOp::Max, MinMaxOp::Min, MinMaxOp::AbsMax, MinMaxOp::Abs];

/// Settings of a [`CLASS`] block. No tunables: the program is all there is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MinMax {
    /// The operation. Structural.
    pub op: MinMaxOp,
    /// Inputs (`Abs`: channels), within [`MinMaxOp::input_range`]. Structural.
    pub inputs: u16,
}

impl Default for MinMax {
    fn default() -> MinMax {
        MinMax { op: MinMaxOp::Max, inputs: 2 }
    }
}

impl NativeGen for MinMax {
    fn class(&self) -> &'static str {
        CLASS
    }

    fn pins(&self) -> (Vec<String>, Vec<String>) {
        if self.op == MinMaxOp::Abs {
            return channels::pin_labels(self.inputs);
        }
        ((1..=self.inputs).map(|k| format!("Input {k}")).collect(), vec!["Output".into()])
    }

    fn body(&self) -> Result<Body, String> {
        let (lo, hi) = self.op.input_range();
        if !(lo..=hi).contains(&self.inputs) {
            return Err(format!("{CLASS}: {:?} of {} inputs ({lo}..={hi})", self.op, self.inputs));
        }
        let n = self.inputs as usize;
        let mut lines: Vec<String> = (0..n).map(|k| format!("#define_data I{k}_in auto")).collect();
        let read = |k: usize| format!("coeff[2_POW_P0]*data[I{k}_in]");
        if self.op == MinMaxOp::Abs {
            lines.extend((0..n).map(|k| format!("#define_data O{k}_out auto")));
            for k in 0..n {
                lines.extend([
                    format!("accum0 = 0 + {};", read(k)),
                    "nop;".into(),
                    format!("data[O{k}_out] = accum0_abs;"),
                ]);
            }
            return Ok(Body { lines, layout: channels::layout(n) });
        }
        lines.push("#define_data O0_out auto".into());
        match self.op {
            MinMaxOp::Max | MinMaxOp::Min => {
                // Load input k when it is strictly larger (smaller) than the result so far.
                let keep = if self.op == MinMaxOp::Max { "acc0_lte_acc1" } else { "acc0_gte_acc1" };
                lines.push(format!("accum1 = 0 + {};", read(0)));
                for k in 1..n {
                    lines.push(format!("accum0 = 0 + {}, ucr;", read(k)));
                    lines.push(format!("accum1 = 0 + {}, skip, {keep};", read(k)));
                }
            }
            _ => {
                lines.push("#define_data abs auto".into());
                lines.extend([
                    format!("accum0 = 0 + {};", read(0)),
                    "nop;".into(),
                    "data[abs] = accum0_abs;".into(),
                ]);
                lines.push("accum1 = 0 + coeff[2_POW_P0]*data[abs];".into());
                for k in 1..n {
                    lines.extend([
                        format!("accum0 = 0 + {};", read(k)),
                        "nop;".into(),
                        "data[abs] = accum0_abs;".into(),
                        "accum0 = 0 + coeff[2_POW_P0]*data[abs], ucr;".into(),
                        "accum1 = 0 + coeff[2_POW_P0]*data[abs], skip, acc0_lte_acc1;".into(),
                    ]);
                }
            }
        }
        lines.push("data[O0_out] = accum1;".into());
        let mut layout = (0..n).map(|k| format!("I{k}")).collect::<Vec<_>>().join(" ");
        layout.push_str(" O0");
        Ok(Body { lines, layout })
    }

    fn coeff_values(&self) -> Vec<f64> {
        Vec::new()
    }

    fn structure_key(&self) -> String {
        format!("{CLASS} op={:?} inputs={}", self.op, self.inputs)
    }

    fn controls(&self) -> Vec<NativeControl> {
        Vec::new()
    }

    fn control_value(&self, _: usize) -> Option<f64> {
        None
    }

    fn set_control(&mut self, _: usize, _: f64) -> bool {
        false
    }

    /// Operation, Inputs (both structural; the input range depends on the operation).
    fn settings(&self) -> Vec<NativeSetting> {
        let (min, max) = self.op.input_range();
        vec![
            NativeSetting::structural(
                "Operation",
                SettingKind::Choice(["Max", "Min", "Abs max", "Abs"].into_iter().map(String::from).collect()),
                "Max / Min / Abs max of the inputs (one output), or |x| per channel.",
            ),
            NativeSetting::structural(
                if self.op == MinMaxOp::Abs { "Channels" } else { "Inputs" },
                SettingKind::Count { min: min as u32, max: max as u32 },
                "Inputs compared (Abs: channels).",
            ),
        ]
    }

    fn setting_value(&self, k: usize) -> Option<u32> {
        match k {
            0 => OPS.iter().position(|o| *o == self.op).map(|p| p as u32),
            1 => Some(self.inputs as u32),
            _ => None,
        }
    }

    fn set_setting(&mut self, k: usize, value: u32) -> bool {
        match k {
            0 => self.op = OPS[(value as usize).min(OPS.len() - 1)],
            1 => self.inputs = value.min(u16::MAX as u32) as u16,
            _ => return false,
        }
        let (min, max) = self.op.input_range();
        self.inputs = self.inputs.clamp(min, max);
        true
    }

    fn sanitize(&mut self) {
        let (min, max) = self.op.input_range();
        self.inputs = self.inputs.clamp(min, max);
    }

    /// The SigmaStudio cell grown to N inputs, or one `AbsAlg` per channel.
    fn reference(&self) -> Reference {
        let mut ic = Ic::new();
        let mut r = Reference::default();
        let class = self.op.reference_class();
        let n = self.inputs;
        if self.op == MinMaxOp::Abs {
            for _ in 0..n {
                let id = ic.add(class, Vec::new());
                r.inputs.push(vec![channels::cell_pin(id, class, 0, true, 0)]);
                r.outputs.push(channels::cell_pin(id, class, 0, false, 0));
            }
        } else {
            let id = ic.add_repeated(class, Vec::new(), n);
            r.inputs = (0..n as usize).map(|k| vec![channels::cell_pin(id, class, n, true, k)]).collect();
            r.outputs.push(channels::cell_pin(id, class, n, false, 0));
        }
        r.ic = ic;
        r
    }
}
