//! `Native.Mute`: mute N channels at once, clickless (RC-slewed) or instant.
//!
//! SigmaStudio's equivalents are the grown `MuteSWSlewAlg` ("SW (RCtype Slew)", clickless) and the
//! grown `MuteNoSlewAlg` ("No Slew (Standard)"). Both already share their coefficients between
//! channels (one `mute`, plus one `step` and one ramp when clickless), so the body is the grown
//! cell's code verbatim, NOPs included, and the block costs exactly what the reference does. What
//! it adds is one block for both behaviours (`clickless` is structural) and the native naming.

use super::{channels, Body, NativeControl, NativeGen, NativeSetting, Reference, SettingKind};
use crate::schematic::{Ic, PinRef};
use serde::{Deserialize, Serialize};

/// Class name.
pub const CLASS: &str = "Native.Mute";

/// The clickless reference cell; its `mute` / `mute_slew_step` formulas are reused.
const SLEW_CLASS: &str = "MuteSWSlewAlg";
/// The instant reference cell.
const NO_SLEW_CLASS: &str = "MuteNoSlewAlg";

/// SigmaStudio cells this block fully covers (clickless and instant).
pub(crate) const REPLACES: &[&str] = &[SLEW_CLASS, NO_SLEW_CLASS];

/// Settings of a [`CLASS`] block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mute {
    /// Channels (1..=[`super::gain::MAX_CHANNELS`]). Structural.
    pub channels: u16,
    /// Silence every channel. Tunable.
    pub muted: bool,
    /// Ramp to and from silence (`MuteSWSlewAlg`) instead of switching at once (`MuteNoSlewAlg`).
    /// Structural.
    pub clickless: bool,
}

impl Default for Mute {
    fn default() -> Mute {
        Mute { channels: 1, muted: false, clickless: true }
    }
}

impl Mute {
    fn reference_class(&self) -> &'static str {
        if self.clickless {
            SLEW_CLASS
        } else {
            NO_SLEW_CLASS
        }
    }
}

impl NativeGen for Mute {
    fn class(&self) -> &'static str {
        CLASS
    }

    fn pins(&self) -> (Vec<String>, Vec<String>) {
        channels::pin_labels(self.channels)
    }

    fn body(&self) -> Result<Body, String> {
        let n = channels::check(CLASS, self.channels)?;
        let mut lines = vec!["#define_spi_coeff mute @auto_coeff".to_string()];
        for ch in 0..n {
            lines.push(format!("#define_data I{ch}_in auto"));
            lines.push(format!("#define_data O{ch}_out auto"));
        }
        let mac = |ch: usize, c: &str| {
            [format!("accum0 = 0 + coeff[{c}]*data[I{ch}_in];"), format!("data[O{ch}_out] = accum0;")]
        };
        if self.clickless {
            // MuteSWSlewAlg grown: one ramp of `currentvalue` towards `mute` (double precision,
            // low word in `currentvalue_lo`), a NOP after `yreg` is loaded, then one MAC per
            // channel and a closing NOP.
            lines.push("#define_spi_coeff step @auto_coeff".into());
            lines.extend(
                [
                    "#set_shiftreg_len 2",
                    "#define_data currentvalue_zm1 auto",
                    "#define_data currentvalue auto",
                    "#end_set_shiftreg",
                    "#define_data currentvalue_zm1_lo auto",
                    "#define_data currentvalue_lo auto",
                    "#define_data dif auto",
                    "accum0 = 0 + coeff[mute]*data[ONE];",
                    "accum0 = accum0 - coeff[2_POW_P0]*data[currentvalue_zm1];",
                    "data[dif] = accum0;",
                    "accum0 = 0 + coeff[2_POW_P0]*data[currentvalue_zm1_lo];",
                    "accum0 = accum0_shiftright23 + coeff[2_POW_P0]*data[currentvalue_zm1];",
                    "accum0 = accum0 + coeff[step]*data[dif];",
                    "data[currentvalue] = accum0;",
                    "yreg = data[currentvalue];",
                    "data[currentvalue_lo] = accum0_shiftleft23;",
                    "nop;",
                ]
                .map(String::from),
            );
            (0..n).for_each(|ch| lines.extend(mac(ch, "yreg")));
            lines.push("nop;".into());
        } else {
            // MuteNoSlewAlg grown: one MAC per channel by the shared `mute` word.
            (0..n).for_each(|ch| lines.extend(mac(ch, "mute")));
        }
        Ok(Body { lines, layout: channels::layout(n) })
    }

    /// `mute` (1 = passing, 0 = muted, SigmaStudio's checkbox formula), then the clickless ramp's
    /// `step`, which SigmaStudio derives from the sample rate (`2^-(floor(log2 fs) - 5)`).
    fn coeff_values(&self) -> Vec<f64> {
        let n = if self.clickless { 2 } else { 1 };
        channels::sigma_values(self.reference_class(), &[if self.muted { 1.0 } else { 0.0 }], n)
    }

    fn structure_key(&self) -> String {
        format!("{CLASS} channels={} clickless={}", self.channels, self.clickless)
    }

    /// None: muting is a tunable flag setting.
    fn controls(&self) -> Vec<NativeControl> {
        Vec::new()
    }

    fn control_value(&self, _: usize) -> Option<f64> {
        None
    }

    fn set_control(&mut self, _: usize, _: f64) -> bool {
        false
    }

    /// Channels, Clickless (structural), Muted (tunable: the `mute` word).
    fn settings(&self) -> Vec<NativeSetting> {
        vec![
            NativeSetting::channels(channels::MAX_CHANNELS),
            NativeSetting::structural(
                "Clickless",
                SettingKind::Flag,
                "Ramp to and from silence (SigmaStudio's Mute with slew) instead of switching at once.",
            ),
            NativeSetting::tunable("Muted", SettingKind::Flag, "Silence every channel.", vec![0]),
        ]
    }

    fn setting_value(&self, k: usize) -> Option<u32> {
        [self.channels as u32, self.clickless as u32, self.muted as u32].get(k).copied()
    }

    fn set_setting(&mut self, k: usize, value: u32) -> bool {
        match k {
            0 => self.channels = channels::clamp(value),
            1 => self.clickless = value != 0,
            2 => self.muted = value != 0,
            _ => return false,
        }
        true
    }

    fn sanitize(&mut self) {
        self.channels = channels::clamp(self.channels as u32);
    }

    /// One grown `MuteSWSlewAlg` / `MuteNoSlewAlg` (pins `P2k+1` in, `P2k+2` out per channel).
    fn reference(&self) -> Reference {
        let mut ic = Ic::new();
        let mut r = Reference::default();
        let id = ic.add_repeated(self.reference_class(), self.coeff_values(), self.channels);
        for ch in 0..self.channels {
            r.inputs.push(vec![PinRef { cell: id, pin: 2 * ch + 1 }]);
            r.outputs.push(PinRef { cell: id, pin: 2 * ch + 2 });
        }
        r.ic = ic;
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coefficients_follow_sigmastudio() {
        let mut m = Mute::default();
        assert_eq!(m.coeff_values(), [1.0, 2f64.powi(-10)]);
        assert!(m.set_setting(2, 1) && m.muted && m.setting_value(2) == Some(1));
        assert_eq!(m.coeff_values(), [0.0, 2f64.powi(-10)]);
        assert!(m.set_setting(1, 0) && !m.clickless);
        assert_eq!(m.coeff_values(), [0.0]);
        assert!(!m.set_control(0, 0.0) && !m.set_setting(3, 0));
    }
}
