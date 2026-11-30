//! `Native.FirstOrder`: a first-order filter or a DC blocker on N channels, double precision, one
//! coefficient set shared by every channel.
//!
//! SigmaStudio's equivalents are single-channel cells, one per channel:
//! - filters (low/high-pass, shelves, all-pass): `FistOrderSingle` ("1st order filter"). Per
//!   channel the body is its code verbatim (`y = b0·x + b1·x[n-1] + a1·y[n-1]`, double precision
//!   with the low-word feedback and the NOP before the store);
//! - the DC blocker: `DCBlockAlgDoublePrec` ("DC Blocking"), `y = x - x[n-1] + pole·y[n-1]` with the
//!   unit coefficients read from the `2_POW_P0` ROM constant, so it takes one parameter word. Its
//!   code is kept verbatim except the `temp` data word it declares and never uses.
//!
//! Whether the block is a DC blocker is structural (the two bodies differ); the filter type among
//! low/high-pass, shelves and all-pass, the frequency and the shelf gain are tunable. Filters use
//! the bilinear designs of [`crate::filter::Biquad`] (`lowpass_first`, …): SigmaStudio's own
//! `FirstOrderFilter` math approximates e by 2.7 and isn't a matched design. The DC blocker's pole
//! is `exp(-2π·f/fs)`; the preset's cutoff gives SigmaStudio's fixed 0.9999.

use super::{channels, Body, NativeControl, NativeGen, NativeSetting, Reference, SettingKind};
use crate::filter::{Biquad, Complex, FS_DEFAULT};
use crate::schematic::{Ic, PinRef};
use serde::{Deserialize, Serialize};

/// Class name.
pub const CLASS: &str = "Native.FirstOrder";

/// Most channels one block takes.
pub const MAX_CHANNELS: u16 = 8;

/// SigmaStudio's first-order filter cell.
const FILTER_CLASS: &str = "FistOrderSingle";

/// SigmaStudio's DC blocker cell.
const DC_CLASS: &str = "DCBlockAlgDoublePrec";

/// SigmaStudio cells this block fully covers. The obsolete single-precision `DCBlockAlg` is
/// already hidden as legacy.
pub(crate) const REPLACES: &[&str] = &[FILTER_CLASS, DC_CLASS];

/// The DC blocker's cutoff (Hz) whose pole is SigmaStudio's fixed `DCBlockAlg` pole 0.9999 at 48 kHz.
/// (`-ln(0.9999)·48000 / 2π`).
pub const DC_DEFAULT_HZ: f64 = 0.763_981_926_574_025_6;

/// What the block computes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FirstOrderType {
    #[default]
    LowPass,
    HighPass,
    /// `gain_db` below `freq_hz`, unity above.
    LowShelf,
    /// `gain_db` above `freq_hz`, unity below.
    HighShelf,
    AllPass,
    /// DC blocker with cutoff `freq_hz` (structural: a different body).
    DcBlock,
}

impl FirstOrderType {
    /// Every type, in menu order (the index of the Type setting).
    pub const ALL: [FirstOrderType; 6] = [
        FirstOrderType::LowPass,
        FirstOrderType::HighPass,
        FirstOrderType::LowShelf,
        FirstOrderType::HighShelf,
        FirstOrderType::AllPass,
        FirstOrderType::DcBlock,
    ];

    /// Menu label.
    pub fn label(self) -> &'static str {
        match self {
            FirstOrderType::LowPass => "Low-pass",
            FirstOrderType::HighPass => "High-pass",
            FirstOrderType::LowShelf => "Low shelf",
            FirstOrderType::HighShelf => "High shelf",
            FirstOrderType::AllPass => "All-pass",
            FirstOrderType::DcBlock => "DC blocker",
        }
    }
}

/// Settings of a [`CLASS`] block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FirstOrder {
    /// Channels (1..=[`MAX_CHANNELS`]). Structural.
    pub channels: u16,
    /// The type. `DcBlock` vs the others is structural; among the others it is tunable.
    pub kind: FirstOrderType,
    /// Corner frequency (Hz); the DC blocker's cutoff. Tunable.
    pub freq_hz: f64,
    /// Shelf gain (dB). Tunable.
    pub gain_db: f64,
}

impl Default for FirstOrder {
    fn default() -> FirstOrder {
        FirstOrder { channels: 1, kind: FirstOrderType::LowPass, freq_hz: 1000.0, gain_db: 0.0 }
    }
}

impl FirstOrder {
    /// A DC blocker with SigmaStudio's pole: the "DC blocker" preset.
    pub fn dc_blocker(channels: u16) -> FirstOrder {
        FirstOrder { channels, kind: FirstOrderType::DcBlock, freq_hz: DC_DEFAULT_HZ, gain_db: 0.0 }
    }

    fn is_dc(&self) -> bool {
        self.kind == FirstOrderType::DcBlock
    }

    /// The filter's transfer function (`b2 = a2 = 0`); for the DC blocker `[1, -1] / [1, -pole]`.
    pub fn biquad(&self, fs: f64) -> Biquad {
        let f = if self.freq_hz.is_finite() { self.freq_hz } else { 1000.0 }.clamp(0.001, fs / 2.0 - 1.0);
        let g = if self.gain_db.is_finite() { self.gain_db } else { 0.0 };
        match self.kind {
            FirstOrderType::LowPass => Biquad::lowpass_first(f, fs),
            FirstOrderType::HighPass => Biquad::highpass_first(f, fs),
            FirstOrderType::LowShelf => Biquad::low_shelf_first(f, g, fs),
            FirstOrderType::HighShelf => Biquad::high_shelf_first(f, g, fs),
            FirstOrderType::AllPass => Biquad::allpass_first(f, fs),
            FirstOrderType::DcBlock => {
                let pole = (-2.0 * std::f64::consts::PI * f / fs).exp();
                Biquad { b0: 1.0, b1: -1.0, b2: 0.0, a1: -pole, a2: 0.0 }
            }
        }
    }

    /// The block's complex response at `freq` Hz as it runs (5.23 coefficients).
    pub fn response(&self, freq: f64, fs: f64) -> Complex {
        self.biquad(fs).quantised().response(freq, fs)
    }
}

impl NativeGen for FirstOrder {
    fn class(&self) -> &'static str {
        CLASS
    }

    fn pins(&self) -> (Vec<String>, Vec<String>) {
        let n = self.channels as usize;
        if n == 1 {
            return (vec!["Input".into()], vec!["Output".into()]);
        }
        ((1..=n).map(|c| format!("Input {c}")).collect(), (1..=n).map(|c| format!("Output {c}")).collect())
    }

    fn body(&self) -> Result<Body, String> {
        let n = self.channels;
        if !(1..=MAX_CHANNELS).contains(&n) {
            return Err(format!("{CLASS}: {n} channels (1..={MAX_CHANNELS})"));
        }
        let n = n as usize;
        let mut lines: Vec<String> = if self.is_dc() {
            vec!["#define_spi_coeff pole @auto_coeff".into()]
        } else {
            ["b0", "b1", "a1"].iter().map(|c| format!("#define_spi_coeff {c} @auto_coeff")).collect()
        };
        // Per channel, as N reference cells declare them: input and output shift registers, then
        // the two low words of the feedback.
        for ch in 0..n {
            for (z, x) in [
                (format!("x_zm1_c{ch}"), format!("I{ch}_in")),
                (format!("y_zm1_c{ch}"), format!("O{ch}_out")),
            ] {
                lines.push("#set_shiftreg_len 1".into());
                lines.push(format!("#define_data {z} auto"));
                lines.push(format!("#define_data {x} auto"));
                lines.push("#end_set_shiftreg".into());
            }
            lines.push(format!("#define_data lo1_c{ch} auto"));
            lines.push(format!("#define_data lo0_c{ch} auto"));
        }
        for ch in 0..n {
            let (x, xz1, y, yz1) =
                (format!("I{ch}_in"), format!("x_zm1_c{ch}"), format!("O{ch}_out"), format!("y_zm1_c{ch}"));
            if self.is_dc() {
                // DCBlockAlgDoublePrec.
                lines.push(format!("accum0 = 0 + coeff[pole]*data[lo1_c{ch}];"));
                lines.push(format!("accum0 = accum0_shiftright23 + coeff[pole]*data[{yz1}];"));
                lines.push(format!("accum0 = accum0 - coeff[2_POW_P0]*data[{xz1}];"));
                lines.push(format!("accum0 = accum0 + coeff[2_POW_P0]*data[{x}];"));
                lines.push(format!("data[{y}] = accum0;"));
                lines.push("nop;".into());
                lines.push(format!("data[lo0_c{ch}] = accum0_shiftleft23;"));
            } else {
                // FistOrderSingle.
                lines.push(format!("accum0 = 0 + coeff[a1]*data[lo1_c{ch}];"));
                lines.push(format!("accum0 = accum0_shiftright23 + coeff[a1]*data[{yz1}];"));
                lines.push(format!("accum0 = accum0 + coeff[b0]*data[{x}];"));
                lines.push(format!("accum0 = accum0 + coeff[b1]*data[{xz1}];"));
                lines.push("nop;".into());
                lines.push(format!("data[{y}] = accum0;"));
                lines.push(format!("data[lo0_c{ch}] = accum0_shiftleft23;"));
            }
        }
        let layout =
            (0..n).map(|c| format!("I{c}")).chain((0..n).map(|c| format!("O{c}"))).collect::<Vec<_>>();
        Ok(Body { lines, layout: layout.join(" ") })
    }

    fn coeff_values(&self) -> Vec<f64> {
        let b = self.biquad(FS_DEFAULT);
        if self.is_dc() {
            vec![-b.a1]
        } else {
            // FistOrderSingle's `01`, `11`, `21`: b0, b1 and the negated transfer-function a1.
            vec![b.b0, b.b1, -b.a1]
        }
    }

    fn structure_key(&self) -> String {
        format!("{CLASS} channels={} dc_block={}", self.channels, self.is_dc())
    }

    fn controls(&self) -> Vec<NativeControl> {
        let coeffs: Vec<usize> = (0..if self.is_dc() { 1 } else { 3 }).collect();
        let nyq = FS_DEFAULT / 2.0 - 1.0;
        let mut c = vec![if self.is_dc() {
            NativeControl {
                label: "Cutoff".into(),
                unit: Some("Hz"),
                min: 0.1,
                max: 50.0,
                hard_min: 0.001,
                hard_max: nyq,
                default: DC_DEFAULT_HZ,
                coeffs: coeffs.clone(),
            }
        } else {
            NativeControl {
                label: "Frequency".into(),
                unit: Some("Hz"),
                min: 20.0,
                max: 20_000.0,
                hard_min: 1.0,
                hard_max: nyq,
                default: 1000.0,
                coeffs: coeffs.clone(),
            }
        }];
        if matches!(self.kind, FirstOrderType::LowShelf | FirstOrderType::HighShelf) {
            c.push(NativeControl {
                label: "Gain".into(),
                unit: Some("dB"),
                min: -15.0,
                max: 15.0,
                hard_min: -30.0,
                hard_max: 24.0,
                default: 0.0,
                coeffs,
            });
        }
        c
    }

    fn control_value(&self, k: usize) -> Option<f64> {
        (k < self.controls().len()).then(|| [self.freq_hz, self.gain_db][k])
    }

    fn set_control(&mut self, k: usize, value: f64) -> bool {
        if k >= self.controls().len() {
            return false;
        }
        *[&mut self.freq_hz, &mut self.gain_db][k] = value;
        true
    }

    /// Channels, then Type (structural: a DC blocker has another body; among the filters the
    /// type only changes the coefficients, but it is still a choice, not a slider).
    fn settings(&self) -> Vec<NativeSetting> {
        vec![
            NativeSetting::channels(MAX_CHANNELS),
            NativeSetting::structural(
                "Type",
                SettingKind::Choice(FirstOrderType::ALL.iter().map(|t| t.label().to_string()).collect()),
                "The filter. Switching between the filters is a parameter change; to or from the DC \
                 blocker rebuilds the program.",
            ),
        ]
    }

    fn setting_value(&self, k: usize) -> Option<u32> {
        match k {
            0 => Some(self.channels as u32),
            1 => FirstOrderType::ALL.iter().position(|t| *t == self.kind).map(|p| p as u32),
            _ => None,
        }
    }

    fn set_setting(&mut self, k: usize, value: u32) -> bool {
        match k {
            0 => self.channels = channels::clamp(value),
            1 => {
                let kind = FirstOrderType::ALL[(value as usize).min(FirstOrderType::ALL.len() - 1)];
                // A DC blocker's cutoff is under a hertz, a filter's corner in the audio band: crossing
                // over starts from the other side's default.
                if (kind == FirstOrderType::DcBlock) != self.is_dc() {
                    self.freq_hz = if kind == FirstOrderType::DcBlock {
                        DC_DEFAULT_HZ
                    } else {
                        FirstOrder::default().freq_hz
                    };
                }
                self.kind = kind;
            }
            _ => return false,
        }
        true
    }

    fn sanitize(&mut self) {
        self.channels = self.channels.clamp(1, MAX_CHANNELS);
        let d = if self.is_dc() { FirstOrder::dc_blocker(1) } else { FirstOrder::default() };
        channels::finite(&mut self.freq_hz, d.freq_hz);
        channels::finite(&mut self.gain_db, d.gain_db);
    }

    fn reference(&self) -> Reference {
        let mut ic = Ic::new();
        let mut r = Reference::default();
        let (class, params) = (if self.is_dc() { DC_CLASS } else { FILTER_CLASS }, self.coeff_values());
        for _ in 0..self.channels {
            let id = ic.add(class, params.clone());
            // Both cells: P1 = input, P2 = output.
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
    fn dc_preset_has_sigmastudios_pole() {
        let d = FirstOrder::dc_blocker(1);
        let p = d.coeff_values()[0];
        assert!((p - 0.9999).abs() < 1e-12, "{p}");
        assert!((DC_DEFAULT_HZ + 0.9999f64.ln() * FS_DEFAULT / (2.0 * std::f64::consts::PI)).abs() < 1e-12);
        assert_eq!(crate::Q5_23::from_f64(p).0, crate::Q5_23::from_f64(0.9999).0);
    }

    #[test]
    fn controls_follow_the_type() {
        let mut f = FirstOrder { kind: FirstOrderType::LowShelf, ..FirstOrder::default() };
        assert_eq!(f.controls().len(), 2);
        assert!(f.set_control(1, 6.0) && f.gain_db == 6.0);
        f.kind = FirstOrderType::HighPass;
        assert_eq!(f.controls().len(), 1);
        assert!(!f.set_control(1, 0.0));
        assert_eq!(FirstOrder::dc_blocker(2).controls()[0].coeffs, [0]);
    }

    #[test]
    fn type_setting_resets_the_frequency_across_the_dc_blocker() {
        let mut f = FirstOrder { freq_hz: 250.0, ..FirstOrder::default() };
        assert!(f.set_setting(1, 2) && f.kind == FirstOrderType::LowShelf && f.freq_hz == 250.0);
        assert!(f.set_setting(1, 5) && f.is_dc() && f.freq_hz == DC_DEFAULT_HZ);
        assert_eq!(f, FirstOrder::dc_blocker(1));
        assert!(f.set_setting(1, 0) && f.freq_hz == 1000.0);
        assert_eq!(f.setting_value(1), Some(0));
    }
}
