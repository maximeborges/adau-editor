//! `Native.SignalDetect`: one signal-presence detector over N channels, optionally driving a GPIO.
//!
//! SigmaStudio's equivalent is `SignalDetectAlg` ("Signal Detect"). Its code takes the level
//! (`|in|`; grown, the **sum** of every input's `|in|`), and while the level is above the threshold
//! reloads an accumulator with 16; otherwise the accumulator decays by `time_constant` per sample.
//! The output is 1.0 once the accumulator has fallen to `counterdown` (0.0001), i.e. after the
//! level has stayed at or below the threshold for long enough, and 0 while there is signal: a
//! silence (auto-standby) flag.
//!
//! - **Level**: [`Combine::Sum`] is SigmaStudio's grown code verbatim (class A against the grown
//!   cell); [`Combine::Max`] (the default) detects the loudest channel instead, `max |in|` with a
//!   running maximum held in `accum1` (class A against `AbsMaxAlg` → `SignalDetectAlg`). With one
//!   channel both are `SignalDetectAlg`'s code.
//! - **Timing**: SigmaStudio's own `signal_detect_tc` formula for its "Duration" control
//!   (`10^(-log10(15.9999) / (duration · fs / 2))`), so the flag rises about
//!   `log(16 / 0.0001) / log(16) · duration · fs / 2` samples after the signal stops.
//! - **GPIO**: with [`SignalDetect::gpio`] set, the flag is also written to `regout[GPIO_n]` (the
//!   pin must be a GPIO output in the hardware settings). No SigmaStudio cell writes a GPIO output,
//!   so the reference ends in a [`super::GpioOut`] block (compiled as itself in Compatible mode);
//!   hardware-unverified (docs/HARDWARE-TEST-PLAN.md).

use super::gpio::{self, GpioOut};
use super::{channels, Body, NativeBlock, NativeControl, NativeGen, NativeSetting, Reference, SettingKind};
use crate::schematic::{Ic, PinRef};
use serde::{Deserialize, Serialize};

/// Class name.
pub const CLASS: &str = "Native.SignalDetect";

/// SigmaStudio cells this block covers.
pub const REPLACES: &[&str] = &[REFERENCE_CLASS];

/// SigmaStudio's cell; its Duration / Threshold formulas are reused.
const REFERENCE_CLASS: &str = "SignalDetectAlg";

/// SigmaStudio's max-of-absolute-values cell (the [`Combine::Max`] reference's first stage).
const ABS_MAX_CLASS: &str = "AbsMaxAlg";

/// How the channels' levels combine into the one detected level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Combine {
    /// The loudest channel: `max |in|`.
    #[default]
    Max,
    /// Every channel's `|in|` summed, as SigmaStudio's grown `SignalDetectAlg` does.
    Sum,
}

/// Settings of a [`CLASS`] block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SignalDetect {
    /// Channels watched (1..=8). Structural.
    pub channels: u16,
    /// How the channels combine (ignored with one channel, where both are the same code).
    /// Structural.
    pub combine: Combine,
    /// Threshold in dBFS: a level at or below it counts as silence. Tunable.
    pub threshold_db: f64,
    /// SigmaStudio's "Duration" control (ms, > 0): the hold-off before the flag rises. Tunable.
    pub duration_ms: f64,
    /// Also drive multipurpose pin MP`n` (0..=11) with the flag. Structural.
    pub gpio: Option<u8>,
}

impl Default for SignalDetect {
    /// SigmaStudio's defaults for a freshly dropped `SignalDetectAlg` (-60 dB, 120).
    fn default() -> SignalDetect {
        SignalDetect {
            channels: 1,
            combine: Combine::Max,
            threshold_db: -60.0,
            duration_ms: 120.0,
            gpio: None,
        }
    }
}

impl SignalDetect {
    /// Whether the level is the maximum over several channels (else SigmaStudio's code verbatim).
    fn is_max(&self) -> bool {
        self.combine == Combine::Max && self.channels > 1
    }
}

impl NativeGen for SignalDetect {
    fn class(&self) -> &'static str {
        CLASS
    }

    fn pins(&self) -> (Vec<String>, Vec<String>) {
        (channels::pin_labels(self.channels).0, vec!["Silent".into()])
    }

    fn body(&self) -> Result<Body, String> {
        let n = channels::check(CLASS, self.channels)?;
        if let Some(p) = self.gpio {
            gpio::check_pin(CLASS, p)?;
        }
        // Declared in SigmaStudio's order (output, inputs, state, coefficients), so one channel or
        // a summed detector is the reference cell word for word.
        let mut lines = vec!["#define_data O0_out auto".to_string()];
        lines.extend((0..n).map(|ch| format!("#define_data I{ch}_in auto")));
        lines.extend(
            [
                "#define_data level auto",
                "#define_data hold_zm1 auto",
                "#define_data hold auto",
                "#define_spi_coeff time_constant @auto_coeff",
                "#define_spi_coeff floor @auto_coeff",
                "#define_spi_coeff threshold @auto_coeff",
                "accum0 = 0 + coeff[2_POW_P0]*data[I0_in];",
                "nop;",
                "data[level] = accum0_abs;",
            ]
            .map(String::from),
        );
        if self.is_max() {
            // Running maximum of |in| in accum1: each channel's |in| is stored, compared and loaded
            // into accum1 when larger (equal levels keep the earlier, the same word).
            lines.push("accum1 = 0 + coeff[2_POW_P0]*data[level];".into());
            for ch in 1..n {
                lines.extend([
                    format!("accum0 = 0 + coeff[2_POW_P0]*data[I{ch}_in];"),
                    "nop;".into(),
                    "data[level] = accum0_abs;".into(),
                    "accum0 = 0 + coeff[2_POW_P0]*data[level], ucr;".into(),
                    "accum1 = 0 + coeff[2_POW_P0]*data[level], skip, acc0_lte_acc1;".into(),
                ]);
            }
            lines.push("accum0 = accum1 - coeff[threshold]*data[one], ucr;".into());
        } else {
            for ch in 1..n {
                lines.extend([
                    format!("accum0 = 0 + coeff[2_POW_P0]*data[I{ch}_in];"),
                    "nop;".into(),
                    "accum0 = accum0_abs + coeff[2_POW_P0]*data[level];".into(),
                    "nop;".into(),
                    "data[level] = accum0;".into(),
                ]);
            }
            lines.push("accum0 = accum0_abs - coeff[threshold]*data[one], ucr;".into());
        }
        lines.extend(
            [
                "accum0 = 0 + coeff[2_POW_P4]*data[one];",
                "accum0 = 0 + coeff[time_constant]*data[hold_zm1], skip, acc0_gt_0;",
                "data[hold] = accum0;",
                "accum0 = accum0 - coeff[floor]*data[one], ucr;",
                "accum0 = 0 + coeff[2_POW_P0]*data[zero];",
                "accum0 = 0 + coeff[2_POW_P0]*data[one], skip, acc0_gt_0;",
                "data[O0_out] = accum0;",
            ]
            .map(String::from),
        );
        if let Some(p) = self.gpio {
            lines.push(format!("regout[GPIO_{p}] = accum0;"));
        }
        let mut layout = channels::layout(n).split(' ').take(n).collect::<Vec<_>>().join(" ");
        layout.push_str(" O0");
        Ok(Body { lines, layout })
    }

    fn coeff_values(&self) -> Vec<f64> {
        channels::sigma_values(REFERENCE_CLASS, &[self.duration_ms, self.threshold_db], 3)
    }

    fn structure_key(&self) -> String {
        format!(
            "{CLASS} channels={} combine={:?} gpio={:?}",
            self.channels,
            if self.channels > 1 { self.combine } else { Combine::Max },
            self.gpio
        )
    }

    fn controls(&self) -> Vec<NativeControl> {
        vec![
            channels::control_like(REFERENCE_CLASS, 1, "Threshold".into(), vec![2]),
            // SigmaStudio's own unit (about 2.2 s each at 48 kHz), not milliseconds.
            NativeControl {
                unit: None,
                ..channels::control_like(
                    REFERENCE_CLASS,
                    0,
                    "Duration (SigmaStudio units, ≈2.2 s)".into(),
                    vec![0],
                )
            },
        ]
    }

    fn control_value(&self, k: usize) -> Option<f64> {
        [self.threshold_db, self.duration_ms].get(k).copied()
    }

    fn set_control(&mut self, k: usize, value: f64) -> bool {
        match k {
            0 => self.threshold_db = value,
            1 => self.duration_ms = value,
            _ => return false,
        }
        true
    }

    /// Channels, Combine, GPIO (all structural).
    fn settings(&self) -> Vec<NativeSetting> {
        let mut gpio = vec!["None".to_string()];
        gpio.extend((0..=gpio::MAX_PIN).map(|p| format!("MP{p}")));
        vec![
            NativeSetting::channels(channels::MAX_CHANNELS),
            NativeSetting::structural(
                "Combine",
                SettingKind::Choice(vec!["Loudest channel".into(), "Sum".into()]),
                "How the channels' levels make the one detected level.",
            ),
            NativeSetting::structural(
                "GPIO",
                SettingKind::Choice(gpio),
                "Also drive a multipurpose pin with the Silent flag (set the pin as a GPIO output in \
                 the hardware settings).",
            ),
        ]
    }

    fn setting_value(&self, k: usize) -> Option<u32> {
        match k {
            0 => Some(self.channels as u32),
            1 => Some((self.combine == Combine::Sum) as u32),
            2 => Some(self.gpio.map_or(0, |p| p as u32 + 1)),
            _ => None,
        }
    }

    fn set_setting(&mut self, k: usize, value: u32) -> bool {
        match k {
            0 => self.channels = channels::clamp(value),
            1 => self.combine = if value == 0 { Combine::Max } else { Combine::Sum },
            2 => self.gpio = (value > 0).then(|| (value - 1).min(gpio::MAX_PIN as u32) as u8),
            _ => return false,
        }
        true
    }

    fn sanitize(&mut self) {
        self.channels = channels::clamp(self.channels as u32);
        self.gpio = self.gpio.map(|p| p.min(gpio::MAX_PIN));
        let d = SignalDetect::default();
        channels::finite(&mut self.threshold_db, d.threshold_db);
        if !(self.duration_ms.is_finite() && self.duration_ms > 0.0) {
            self.duration_ms = d.duration_ms;
        }
    }

    /// `SignalDetectAlg` grown to the channel count (sum), or `AbsMaxAlg` → one `SignalDetectAlg`
    /// (max); then, with a GPIO, a [`GpioOut`] on the flag.
    fn reference(&self) -> Reference {
        let n = self.channels;
        let mut ic = Ic::new();
        let mut r = Reference::default();
        let params = self.coeff_values();
        let (detect, units) = if self.is_max() {
            let max = ic.add_repeated(ABS_MAX_CLASS, Vec::new(), n);
            let det = ic.add_repeated(REFERENCE_CLASS, params, 1);
            ic.connect(
                channels::cell_pin(max, ABS_MAX_CLASS, n, false, 0),
                channels::cell_pin(det, REFERENCE_CLASS, 1, true, 0),
            );
            for k in 0..n as usize {
                r.inputs.push(vec![channels::cell_pin(max, ABS_MAX_CLASS, n, true, k)]);
            }
            (det, 1)
        } else {
            let det = ic.add_repeated(REFERENCE_CLASS, params, n);
            for k in 0..n as usize {
                r.inputs.push(vec![channels::cell_pin(det, REFERENCE_CLASS, n, true, k)]);
            }
            (det, n)
        };
        let flag = channels::cell_pin(detect, REFERENCE_CLASS, units, false, 0);
        if let Some(pin) = self.gpio {
            let out = ic.add_native(NativeBlock::GpioOut(GpioOut { pin, ..GpioOut::default() }));
            ic.connect(flag, PinRef { cell: out, pin: 1 });
        }
        r.outputs.push(flag);
        r.ic = ic;
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_sigmastudios() {
        let w = SignalDetect::default().coeff_values();
        assert!((w[0] - 0.999_999_037).abs() < 1e-9 && w[1] == 0.0001 && (w[2] - 0.001).abs() < 1e-12);
    }

    #[test]
    fn bad_gpio_pins_are_errors() {
        assert!(SignalDetect { gpio: Some(12), ..SignalDetect::default() }.body().is_err());
        assert!(SignalDetect { gpio: Some(11), ..SignalDetect::default() }.body().is_ok());
    }
}
