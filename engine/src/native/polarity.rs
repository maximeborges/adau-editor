//! `Native.Polarity`: per-channel polarity inversion on N channels.
//!
//! SigmaStudio's equivalent is one `EQ1940Invert` ("Invert") per channel: a multiply by a ±1
//! coefficient (the Invert checkbox writes -1, unchecked +1). Inverting is a coefficient, not a
//! code change, so it stays tunable per channel and Live tuning flips it with a safeload. The body
//! is that cell's code per channel, so the program is word-for-word the reference's.

use super::{channels, Body, NativeControl, NativeGen, NativeSetting, Reference, SettingKind};
use crate::schematic::{Ic, PinRef};
use serde::{Deserialize, Serialize};

/// Class name.
pub const CLASS: &str = "Native.Polarity";

/// SigmaStudio's cell for one channel; its `invert` formula is reused.
const REFERENCE_CLASS: &str = "EQ1940Invert";

/// SigmaStudio cells this block fully covers.
pub(crate) const REPLACES: &[&str] = &[REFERENCE_CLASS];

/// Settings of a [`CLASS`] block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Polarity {
    /// Channels (1..=[`super::gain::MAX_CHANNELS`]). Structural.
    pub channels: u16,
    /// Per-channel inversion (channel 1 first); channels without an entry pass unchanged, like a
    /// freshly placed `EQ1940Invert`. Tunable.
    pub inverted: Vec<bool>,
}

impl Default for Polarity {
    fn default() -> Polarity {
        Polarity { channels: 1, inverted: Vec::new() }
    }
}

impl Polarity {
    /// Whether channel `ch` (0-based) is inverted.
    pub fn is_inverted(&self, ch: usize) -> bool {
        self.inverted.get(ch).copied().unwrap_or(false)
    }

    /// Channel `ch`'s coefficient, by `EQ1940Invert`'s own formula (+1 / -1).
    fn sign(&self, ch: usize) -> f64 {
        channels::sigma_values(REFERENCE_CLASS, &[if self.is_inverted(ch) { 1.0 } else { 0.0 }], 1)[0]
    }
}

impl NativeGen for Polarity {
    fn class(&self) -> &'static str {
        CLASS
    }

    fn pins(&self) -> (Vec<String>, Vec<String>) {
        channels::pin_labels(self.channels)
    }

    fn body(&self) -> Result<Body, String> {
        let n = channels::check(CLASS, self.channels)?;
        let mut lines: Vec<String> =
            (1..=n).map(|c| format!("#define_spi_coeff sign_ch{c} @auto_coeff")).collect();
        for ch in 0..n {
            lines.push(format!("#define_data I{ch}_in auto"));
            lines.push(format!("#define_data O{ch}_out auto"));
        }
        for ch in 0..n {
            lines.push(format!("accum0 = 0 + coeff[sign_ch{}]*data[I{ch}_in];", ch + 1));
            lines.push(format!("data[O{ch}_out] = accum0;"));
        }
        Ok(Body { lines, layout: channels::layout(n) })
    }

    fn coeff_values(&self) -> Vec<f64> {
        (0..self.channels as usize).map(|ch| self.sign(ch)).collect()
    }

    fn structure_key(&self) -> String {
        format!("{CLASS} channels={}", self.channels)
    }

    /// None: inverting is a tunable flag setting per channel.
    fn controls(&self) -> Vec<NativeControl> {
        Vec::new()
    }

    fn control_value(&self, _: usize) -> Option<f64> {
        None
    }

    fn set_control(&mut self, _: usize, _: f64) -> bool {
        false
    }

    /// Channels (structural), then Invert per channel (tunable: that channel's sign word).
    fn settings(&self) -> Vec<NativeSetting> {
        let mut s = vec![NativeSetting::channels(channels::MAX_CHANNELS)];
        s.extend((0..self.channels as usize).map(|ch| {
            NativeSetting::tunable(
                channels::label("Invert", self.channels, ch),
                SettingKind::Flag,
                "Invert this channel's polarity (multiply by -1).",
                vec![ch],
            )
        }));
        s
    }

    fn setting_value(&self, k: usize) -> Option<u32> {
        match k {
            0 => Some(self.channels as u32),
            k if k <= self.channels as usize => Some(self.is_inverted(k - 1) as u32),
            _ => None,
        }
    }

    fn set_setting(&mut self, k: usize, value: u32) -> bool {
        match k {
            0 => {
                self.channels = channels::clamp(value);
                self.inverted.truncate(self.channels as usize);
            }
            k if k <= self.channels as usize => {
                if self.inverted.len() < k {
                    self.inverted.resize(k, false);
                }
                self.inverted[k - 1] = value != 0;
            }
            _ => return false,
        }
        true
    }

    fn sanitize(&mut self) {
        self.channels = channels::clamp(self.channels as u32);
        self.inverted.truncate(self.channels as usize);
    }

    /// One `EQ1940Invert` per channel (P1 in, P2 out).
    fn reference(&self) -> Reference {
        let mut ic = Ic::new();
        let mut r = Reference::default();
        for ch in 0..self.channels as usize {
            let id = ic.add(REFERENCE_CLASS, vec![self.sign(ch)]);
            r.inputs.push(vec![PinRef { cell: id, pin: 1 }]);
            r.outputs.push(PinRef { cell: id, pin: 2 });
        }
        r.ic = ic;
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_follow_the_invert_checkbox() {
        let mut p = Polarity { channels: 3, ..Polarity::default() };
        assert_eq!(p.coeff_values(), [1.0, 1.0, 1.0]);
        assert!(p.set_setting(2, 1) && !p.set_setting(4, 1));
        assert_eq!(p.coeff_values(), [1.0, -1.0, 1.0]);
        assert_eq!(p.setting_value(2), Some(1));
        assert_eq!(p.settings()[3].label, "Invert 3");
        assert_eq!(p.settings()[3].coeffs, [2]);
        assert!(p.set_setting(0, 1) && p.inverted.len() == 1, "removed channels drop their flags");
    }
}
