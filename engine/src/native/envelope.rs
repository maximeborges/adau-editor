//! `Native.Envelope`: an envelope / level follower on N channels, one shared set of constants.
//!
//! SigmaStudio's equivalents are its mono envelope cells, one per channel:
//!
//! | [`EnvelopeDetector`] | SigmaStudio cell | Level |
//! |---|---|---|
//! | `Rms` | `MonoEnvelopeDetectAlg` ("Mono RMS Envelope") | mean square, double-precision one-pole average |
//! | `Average` | `MonoRunAvgDetectAlg` ("Average Envelope") | running average of the absolute value, single precision |
//! | `Peak` | `MonoEnvelopePeakAlg` ("Mono Envelope Peak") | absolute value |
//! | `AccuratePeak` | `MonoEnvelopeAccuratePeakAlg` | the largest absolute value of the input and two interpolated phases |
//!
//! Each then holds a new maximum for `hold` samples and lets it fall linearly by `decay` per sample.
//! Every channel runs its cell's code verbatim (`channels::template_channel`), so the block is class
//! A against one cell per channel. The constants (time constant, hold, decay and the accurate
//! detector's interpolation filters) are declared once for every channel, and the scratch words
//! (`val`, the square's two halves) are shared. Not covered: `MonoEnvelopePeakExtDecayAlg` (decay
//! from a pin), `MonoEnvelopeAccuratePeakExtDecayAlg` (SigmaStudio refuses its code under its
//! own pipeline rules), `MultiEnvelopeDetectAlg` (one channel per sample, through coefficient-RAM
//! writes the compiler can't express) and the level detectors whose level only feeds SigmaStudio's
//! display.

use super::{channels, Body, NativeControl, NativeGen, NativeSetting, Reference, SettingKind};
use crate::schematic::Ic;
use serde::{Deserialize, Serialize};

/// Class name.
pub const CLASS: &str = "Native.Envelope";

/// SigmaStudio cells this block covers.
pub const REPLACES: &[&str] =
    &["MonoEnvelopeDetectAlg", "MonoRunAvgDetectAlg", "MonoEnvelopePeakAlg", "MonoEnvelopeAccuratePeakAlg"];

/// Most channels.
pub const MAX_CHANNELS: u16 = channels::MAX_CHANNELS;

/// Which SigmaStudio detector each channel runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum EnvelopeDetector {
    /// Mean square through a double-precision one-pole average (`MonoEnvelopeDetectAlg`).
    #[default]
    Rms,
    /// Running average of `|x|` (`MonoRunAvgDetectAlg`).
    Average,
    /// `|x|` (`MonoEnvelopePeakAlg`).
    Peak,
    /// The largest `|x|` among the input and two interpolated in-between phases, which catches
    /// inter-sample peaks (`MonoEnvelopeAccuratePeakAlg`).
    AccuratePeak,
}

/// Every detector, in the Detector setting's order.
const DETECTORS: [EnvelopeDetector; 4] = [
    EnvelopeDetector::Rms,
    EnvelopeDetector::Average,
    EnvelopeDetector::Peak,
    EnvelopeDetector::AccuratePeak,
];

impl EnvelopeDetector {
    /// The SigmaStudio cell.
    pub fn reference_class(self) -> &'static str {
        match self {
            EnvelopeDetector::Rms => "MonoEnvelopeDetectAlg",
            EnvelopeDetector::Average => "MonoRunAvgDetectAlg",
            EnvelopeDetector::Peak => "MonoEnvelopePeakAlg",
            EnvelopeDetector::AccuratePeak => "MonoEnvelopeAccuratePeakAlg",
        }
    }

    /// Whether it averages (has an RMS TC).
    pub fn averages(self) -> bool {
        matches!(self, EnvelopeDetector::Rms | EnvelopeDetector::Average)
    }

    /// The cell's coefficients (template base name → native name), in declaration order.
    fn coeffs(self) -> &'static [(&'static str, &'static str)] {
        match self {
            EnvelopeDetector::Rms | EnvelopeDetector::Average => {
                &[("RMS", "rms_tc"), ("hold", "hold"), ("decay", "decay")]
            }
            EnvelopeDetector::Peak => &[("hold", "hold"), ("decay", "decay")],
            EnvelopeDetector::AccuratePeak => &[
                ("hold", "hold"),
                ("decay", "decay"),
                ("f1_b0", "f1_b0"),
                ("f1_b1", "f1_b1"),
                ("f1_a1", "f1_a1"),
                ("f2_b0", "f2_b0"),
                ("f2_b1", "f2_b1"),
                ("f2_a1", "f2_a1"),
                ("f3_b0", "f3_b0"),
                ("f3_b1", "f3_b1"),
                ("f3_a1", "f3_a1"),
            ],
        }
    }
}

/// Scratch words every channel reuses (written and read within one channel's code).
const SHARED: &[&str] = &["val", "x_sq_hi", "x_sq_lo"];

/// Settings of a [`CLASS`] block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Envelope {
    /// Channels (1..=[`MAX_CHANNELS`]), each with its own follower. Structural.
    pub channels: u16,
    /// The detector. Structural.
    pub detector: EnvelopeDetector,
    /// SigmaStudio's "RMS TC" (dB/s; RMS and average only). Tunable.
    pub rms_tc_dbps: f64,
    /// SigmaStudio's "Hold" (ms). Tunable.
    pub hold_ms: f64,
    /// SigmaStudio's "Decay" (dB/s). Tunable.
    pub decay_dbps: f64,
}

impl Default for Envelope {
    /// SigmaStudio's defaults: RMS, TC 120 dB/s, no hold, decay 10 dB/s.
    fn default() -> Envelope {
        Envelope {
            channels: 1,
            detector: EnvelopeDetector::Rms,
            rms_tc_dbps: 120.0,
            hold_ms: 0.0,
            decay_dbps: 10.0,
        }
    }
}

impl Envelope {
    /// UI values in the reference cell's control order.
    fn values(&self) -> Vec<f64> {
        if self.detector.averages() {
            vec![self.rms_tc_dbps, self.hold_ms, self.decay_dbps]
        } else {
            vec![self.hold_ms, self.decay_dbps]
        }
    }

    fn values_mut(&mut self) -> Vec<&mut f64> {
        if self.detector.averages() {
            vec![&mut self.rms_tc_dbps, &mut self.hold_ms, &mut self.decay_dbps]
        } else {
            vec![&mut self.hold_ms, &mut self.decay_dbps]
        }
    }
}

impl NativeGen for Envelope {
    fn class(&self) -> &'static str {
        CLASS
    }

    fn pins(&self) -> (Vec<String>, Vec<String>) {
        channels::pin_labels(self.channels)
    }

    fn body(&self) -> Result<Body, String> {
        let n = channels::check(CLASS, self.channels)?;
        let class = self.detector.reference_class();
        let mut lines = Vec::new();
        for ch in 0..n {
            lines.extend(channels::template_channel(class, ch, self.detector.coeffs(), SHARED)?);
        }
        Ok(Body { lines, layout: channels::layout(n) })
    }

    fn coeff_values(&self) -> Vec<f64> {
        let class = self.detector.reference_class();
        channels::sigma_values(class, &self.values(), self.detector.coeffs().len())
    }

    fn structure_key(&self) -> String {
        format!("{CLASS} channels={} detector={:?}", self.channels, self.detector)
    }

    fn controls(&self) -> Vec<NativeControl> {
        let class = self.detector.reference_class();
        let first = if self.detector.averages() { 0 } else { 1 };
        let labels = ["RMS TC", "Hold", "Decay"];
        (first..3)
            .enumerate()
            .map(|(k, l)| channels::control_like(class, k, labels[l].into(), vec![k]))
            .collect()
    }

    fn control_value(&self, k: usize) -> Option<f64> {
        self.values().get(k).copied()
    }

    fn set_control(&mut self, k: usize, value: f64) -> bool {
        match self.values_mut().into_iter().nth(k) {
            Some(v) => {
                *v = value;
                true
            }
            None => false,
        }
    }

    /// Channels, Detector (both structural).
    fn settings(&self) -> Vec<NativeSetting> {
        vec![
            NativeSetting::channels(MAX_CHANNELS),
            NativeSetting::structural(
                "Detector",
                SettingKind::Choice(
                    ["RMS", "Average", "Peak", "Accurate peak"].into_iter().map(String::from).collect(),
                ),
                "RMS: smoothed mean square. Average: running average of |x|. Peak: |x|. Accurate \
                 peak: also catches peaks between samples.",
            ),
        ]
    }

    fn setting_value(&self, k: usize) -> Option<u32> {
        match k {
            0 => Some(self.channels as u32),
            1 => DETECTORS.iter().position(|d| *d == self.detector).map(|p| p as u32),
            _ => None,
        }
    }

    fn set_setting(&mut self, k: usize, value: u32) -> bool {
        match k {
            0 => self.channels = channels::clamp(value),
            1 => self.detector = DETECTORS[(value as usize).min(DETECTORS.len() - 1)],
            _ => return false,
        }
        true
    }

    fn sanitize(&mut self) {
        self.channels = channels::clamp(self.channels as u32);
        let d = Envelope::default();
        channels::finite(&mut self.rms_tc_dbps, d.rms_tc_dbps);
        channels::finite(&mut self.hold_ms, d.hold_ms);
        channels::finite(&mut self.decay_dbps, d.decay_dbps);
    }

    /// One SigmaStudio envelope cell per channel (P1 in, P2 out).
    fn reference(&self) -> Reference {
        let mut ic = Ic::new();
        let mut r = Reference::default();
        let class = self.detector.reference_class();
        for _ in 0..self.channels {
            let id = ic.add(class, self.coeff_values());
            r.inputs.push(vec![channels::cell_pin(id, class, 0, true, 0)]);
            r.outputs.push(channels::cell_pin(id, class, 0, false, 0));
        }
        r.ic = ic;
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_share_constants_and_scratch() {
        let e = Envelope { channels: 3, ..Envelope::default() };
        let b = e.body().unwrap();
        let count = |p: &str| b.lines.iter().filter(|l| l.starts_with(p)).count();
        assert_eq!(count("#define_spi_coeff"), 3);
        assert_eq!(count("#define_data x_sq_hi"), 1);
        assert_eq!(count("#define_data rmshi_ch2"), 1);
        assert!(
            b.lines.iter().any(|l| l.contains("data[I2_in]")) && !b.lines.iter().any(|l| l.contains("@inst"))
        );
        assert_eq!(e.coeff_values().len(), 3);
        let a = Envelope { detector: EnvelopeDetector::AccuratePeak, ..Envelope::default() };
        assert_eq!(a.coeff_values()[2..5], [0.775, 1.0, -0.775]);
    }
}
