//! `Native.Crossfade`: N channels crossfading from source A to source B along one shared ramp.
//!
//! The body is SigmaStudio's `XFadeAlg` ("Externally Controlled XFade") grown to N channels: one
//! double-precision ramp moves the current position towards the target by `step` of the remaining
//! distance per sample, then every channel computes `position·B + (1 − position)·A`. `XFadeAlg`
//! reads its target from a pin; here the target is a parameter (`position`, tunable), read with
//! one `coeff[position]·1` instead of a DC cell and the pin, or, with `position_pin`, the pin
//! itself.
//!
//! The reference is a `DCInpAlg` holding the position feeding `XFadeAlg` cells (≤ 10 channels
//! each, SigmaStudio's largest), or with `position_pin` the cells alone: class A. `XFadeAlg`
//! weights its first input by the position, so the block's input B is the cell's first input of
//! each pair and A its second.

use super::{Body, NativeControl, NativeGen, NativeSetting, Reference, SettingKind};
use crate::schematic::{Ic, PinRef};
use serde::{Deserialize, Serialize};

/// Class name.
pub const CLASS: &str = "Native.Crossfade";

/// Most channels one block takes.
pub const MAX_CHANNELS: u16 = 16;

/// SigmaStudio's crossfade cell.
const REFERENCE_CLASS: &str = "XFadeAlg";

/// SigmaStudio cells this block fully covers.
pub(crate) const REPLACES: &[&str] = &[REFERENCE_CLASS];

/// The most channels one `XFadeAlg` grows to.
const REF_MAX_CHANNELS: usize = 10;

/// SigmaStudio's DC source (the reference's position).
pub(crate) const DC_CLASS: &str = "DCInpAlg";

/// Settings of a [`CLASS`] block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Crossfade {
    /// Channels (1..=[`MAX_CHANNELS`]). Structural.
    pub channels: u16,
    /// Target position, 0 = only A, 1 = only B (clamped to 0..=1). Tunable.
    pub position: f64,
    /// Ramp speed: the position moves 2^-`slew` of the remaining distance per sample
    /// (`XFadeAlg`'s "Step", 1..=23, default 12). Tunable.
    pub slew: u8,
    /// The target comes from an input pin (first input, 0..1 as `position`) instead of `position`.
    /// Structural.
    pub position_pin: bool,
}

impl Default for Crossfade {
    fn default() -> Crossfade {
        Crossfade { channels: 1, position: 0.0, slew: 12, position_pin: false }
    }
}

impl Crossfade {
    fn target(&self) -> f64 {
        if self.position.is_nan() {
            0.0
        } else {
            self.position.clamp(0.0, 1.0)
        }
    }

    /// The ramp step, SigmaStudio's `XFadeAlg` formula `2^-step` (step 1..=23).
    fn step(&self) -> f64 {
        2f64.powi(-(self.slew.clamp(1, 23) as i32))
    }
}

impl NativeGen for Crossfade {
    fn class(&self) -> &'static str {
        CLASS
    }

    fn pins(&self) -> (Vec<String>, Vec<String>) {
        let n = self.channels as usize;
        let mut ins: Vec<String> = Vec::new();
        if self.position_pin {
            ins.push("Position".into());
        }
        for src in ["A", "B"] {
            if n == 1 {
                ins.push(src.into());
            } else {
                ins.extend((1..=n).map(|c| format!("{src} {c}")));
            }
        }
        let outs =
            if n == 1 { vec!["Output".into()] } else { (1..=n).map(|c| format!("Output {c}")).collect() };
        (ins, outs)
    }

    fn body(&self) -> Result<Body, String> {
        let n = self.channels;
        if !(1..=MAX_CHANNELS).contains(&n) {
            return Err(format!("{CLASS}: {n} channels (1..={MAX_CHANNELS})"));
        }
        let n = n as usize;
        // Inputs: [position], A for every channel, then B for every channel.
        let off = self.position_pin as usize;
        let a = |ch: usize| format!("I{}_in", off + ch);
        let b = |ch: usize| format!("I{}_in", off + n + ch);
        let mut lines = Vec::new();
        // XFadeAlg's declaration order: per channel its first input (B), second (A) and output,
        // then the control input.
        for ch in 0..n {
            lines.push(format!("#define_data {} auto", b(ch)));
            lines.push(format!("#define_data {} auto", a(ch)));
            lines.push(format!("#define_data O{ch}_out auto"));
        }
        if self.position_pin {
            lines.push("#define_data I0_in auto".into());
        } else {
            lines.push("#define_spi_coeff position @auto_coeff".into());
        }
        lines.push("#define_spi_coeff step @auto_coeff".into());
        lines.push("#set_shiftreg_len 2".into());
        lines.push("#define_data current_zm1 auto".into());
        lines.push("#define_data current auto".into());
        lines.push("#end_set_shiftreg".into());
        lines.push("#define_data current_zm1_lo auto".into());
        lines.push("#define_data current_lo auto".into());
        lines.push("#define_data dif auto".into());
        lines.push("#define_data minuscurrent auto".into());
        lines.push(if self.position_pin {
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
        let ins = off + 2 * n;
        let layout =
            (0..ins).map(|i| format!("I{i}")).chain((0..n).map(|c| format!("O{c}"))).collect::<Vec<_>>();
        Ok(Body { lines, layout: layout.join(" ") })
    }

    fn coeff_values(&self) -> Vec<f64> {
        if self.position_pin {
            vec![self.step()]
        } else {
            vec![self.target(), self.step()]
        }
    }

    fn structure_key(&self) -> String {
        format!("{CLASS} channels={} position_pin={}", self.channels, self.position_pin)
    }

    fn controls(&self) -> Vec<NativeControl> {
        let mut c = Vec::new();
        if !self.position_pin {
            c.push(NativeControl {
                label: "Position".into(),
                unit: None,
                min: 0.0,
                max: 1.0,
                hard_min: 0.0,
                hard_max: 1.0,
                default: 0.0,
                coeffs: vec![0],
            });
        }
        c.push(NativeControl {
            label: "Slew".into(),
            unit: None,
            min: 1.0,
            max: 23.0,
            hard_min: 1.0,
            hard_max: 23.0,
            default: 12.0,
            coeffs: vec![c.len()],
        });
        c
    }

    fn control_value(&self, k: usize) -> Option<f64> {
        match (self.position_pin, k) {
            (false, 0) => Some(self.position),
            (false, 1) | (true, 0) => Some(self.slew as f64),
            _ => None,
        }
    }

    fn set_control(&mut self, k: usize, value: f64) -> bool {
        match (self.position_pin, k) {
            (false, 0) => self.position = value,
            (false, 1) | (true, 0) => self.slew = value.round().clamp(1.0, 23.0) as u8,
            _ => return false,
        }
        true
    }

    /// Channels, Position pin: both structural.
    fn settings(&self) -> Vec<NativeSetting> {
        vec![
            NativeSetting::channels(MAX_CHANNELS),
            NativeSetting::structural(
                "Position pin",
                SettingKind::Flag,
                "Read the position (0 = A, 1 = B) from a first input pin instead of the panel.",
            ),
        ]
    }

    fn setting_value(&self, k: usize) -> Option<u32> {
        [self.channels as u32, self.position_pin as u32].get(k).copied()
    }

    fn set_setting(&mut self, k: usize, value: u32) -> bool {
        match k {
            0 => self.channels = value.clamp(1, MAX_CHANNELS as u32) as u16,
            1 => self.position_pin = value != 0,
            _ => return false,
        }
        true
    }

    fn sanitize(&mut self) {
        self.channels = self.channels.clamp(1, MAX_CHANNELS);
        if !self.position.is_finite() {
            self.position = Crossfade::default().position;
        }
        self.slew = self.slew.clamp(1, 23);
    }

    fn reference(&self) -> Reference {
        if self.body().is_err() {
            return Reference::default();
        }
        let n = self.channels as usize;
        let off = self.position_pin as usize;
        let mut ic = Ic::new();
        let mut r = Reference { inputs: vec![Vec::new(); off + 2 * n], ..Reference::default() };
        let dc = (!self.position_pin).then(|| ic.add(DC_CLASS, vec![self.target()]));
        let pin = |rep: usize, is_input: bool, k: usize| {
            let rep = if rep >= 2 { rep as u16 } else { 0 };
            crate::support::schematic_pin(REFERENCE_CLASS, rep, is_input, k)
        };
        for group in (0..n).collect::<Vec<_>>().chunks(REF_MAX_CHANNELS) {
            let g = group.len();
            let id = if g >= 2 {
                ic.add_repeated(REFERENCE_CLASS, vec![self.step()], g as u16)
            } else {
                ic.add(REFERENCE_CLASS, vec![self.step()])
            };
            // XFadeAlg: I0 = control, then per channel I(1+2j) (weighted by the position) and
            // I(2+2j), output O(j).
            let control = PinRef { cell: id, pin: pin(g, true, 0) };
            match dc {
                Some(dc) => ic.connect(PinRef { cell: dc, pin: 1 }, control),
                None => r.inputs[0].push(control),
            }
            for (j, &ch) in group.iter().enumerate() {
                r.inputs[off + n + ch].push(PinRef { cell: id, pin: pin(g, true, 1 + 2 * j) });
                r.inputs[off + ch].push(PinRef { cell: id, pin: pin(g, true, 2 + 2 * j) });
                r.outputs.push(PinRef { cell: id, pin: pin(g, false, j) });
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
    fn controls_follow_the_position_source() {
        let mut x = Crossfade::default();
        assert_eq!(x.controls().len(), 2);
        assert!(x.set_control(0, 0.25) && x.set_control(1, 8.0));
        assert_eq!(x.coeff_values(), [0.25, 2f64.powi(-8)]);
        x.position_pin = true;
        assert_eq!(x.controls().len(), 1);
        assert_eq!(x.controls()[0].coeffs, [0]);
        assert_eq!(x.control_value(0), Some(8.0));
        assert!(!x.set_control(1, 0.0));
        assert_eq!(Crossfade { position: 3.0, ..Crossfade::default() }.coeff_values()[0], 1.0);
    }
}
