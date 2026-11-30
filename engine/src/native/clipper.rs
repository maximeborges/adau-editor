//! `Native.Clipper`: a hard clipper on N channels with one shared threshold.
//!
//! SigmaStudio's equivalent is the grown `HardClipNewAlg` ("Hard Clip"; the obsolete `HardClipAlg`
//! and `ClipAlg` have the same code). Per channel: write the threshold to the output, latch
//! (input, threshold) with `ucr`, then overwrite the output with the input unless
//! `acc0_gt_acc1`. The grown cell already shares its one `up` coefficient, so the body is its code
//! verbatim, NOPs included, and the block costs exactly what the reference does.
//!
//! Which way the core compares the latched accumulators is not confirmed on hardware: the
//! simulator models a signed compare (an upper clip, docs/internals/SIMULATOR.md). The code is
//! SigmaStudio's, so the block clips exactly as `HardClipNewAlg` does on a board.

use super::{channels, Body, NativeControl, NativeGen, NativeSetting, Reference};
use crate::schematic::{Ic, PinRef};
use serde::{Deserialize, Serialize};

/// Class name.
pub const CLASS: &str = "Native.Clipper";

/// SigmaStudio's cell; its clip-level formula (`db_to_lin`) is reused.
const REFERENCE_CLASS: &str = "HardClipNewAlg";

/// SigmaStudio cells this block fully covers. The obsolete `HardClipAlg` and `ClipAlg` have
/// `HardClipNewAlg`'s code and only set their level linearly instead of in dB; a dB threshold
/// reaches every positive linear level they take, so they are covered too.
pub(crate) const REPLACES: &[&str] = &[REFERENCE_CLASS, "HardClipAlg", "ClipAlg"];

/// Settings of a [`CLASS`] block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Clipper {
    /// Channels (1..=[`super::gain::MAX_CHANNELS`]). Structural.
    pub channels: u16,
    /// Clip level in dBFS (0 dB = digital full scale), shared by every channel. Tunable.
    pub threshold_db: f64,
}

impl Default for Clipper {
    fn default() -> Clipper {
        Clipper { channels: 1, threshold_db: 0.0 }
    }
}

impl NativeGen for Clipper {
    fn class(&self) -> &'static str {
        CLASS
    }

    fn pins(&self) -> (Vec<String>, Vec<String>) {
        channels::pin_labels(self.channels)
    }

    fn body(&self) -> Result<Body, String> {
        let n = channels::check(CLASS, self.channels)?;
        let mut lines = Vec::new();
        for ch in 0..n {
            lines.push(format!("#define_data I{ch}_in auto"));
            lines.push(format!("#define_data O{ch}_out auto"));
        }
        lines.push("#define_spi_coeff threshold @auto_coeff".into());
        for ch in 0..n {
            lines.extend([
                "accum0 = 0 + coeff[threshold]*data[one];".to_string(),
                format!("data[O{ch}_out] = accum0;"),
                format!("accum0 = 0 + coeff[2_POW_P0]*data[I{ch}_in];"),
                "accum1 = 0 + coeff[threshold]*data[one], ucr;".to_string(),
                "nop;".to_string(),
                format!("data[O{ch}_out] = accum0, skip, acc0_gt_acc1;"),
            ]);
        }
        lines.push("nop;".into());
        Ok(Body { lines, layout: channels::layout(n) })
    }

    fn coeff_values(&self) -> Vec<f64> {
        channels::sigma_values(REFERENCE_CLASS, &[self.threshold_db], 1)
    }

    fn structure_key(&self) -> String {
        format!("{CLASS} channels={}", self.channels)
    }

    fn controls(&self) -> Vec<NativeControl> {
        vec![channels::control_like(REFERENCE_CLASS, 0, "Threshold".into(), vec![0])]
    }

    fn control_value(&self, k: usize) -> Option<f64> {
        (k == 0).then_some(self.threshold_db)
    }

    fn set_control(&mut self, k: usize, value: f64) -> bool {
        if k != 0 {
            return false;
        }
        self.threshold_db = value;
        true
    }

    fn settings(&self) -> Vec<NativeSetting> {
        vec![NativeSetting::channels(channels::MAX_CHANNELS)]
    }

    fn setting_value(&self, k: usize) -> Option<u32> {
        (k == 0).then_some(self.channels as u32)
    }

    fn set_setting(&mut self, k: usize, value: u32) -> bool {
        if k != 0 {
            return false;
        }
        self.channels = channels::clamp(value);
        true
    }

    fn sanitize(&mut self) {
        self.channels = channels::clamp(self.channels as u32);
        channels::finite(&mut self.threshold_db, Clipper::default().threshold_db);
    }

    /// One grown `HardClipNewAlg` (pins `P2k+1` in, `P2k+2` out per channel).
    fn reference(&self) -> Reference {
        let mut ic = Ic::new();
        let mut r = Reference::default();
        let id = ic.add_repeated(REFERENCE_CLASS, self.coeff_values(), self.channels);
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
    fn threshold_is_the_linear_level() {
        assert_eq!(Clipper::default().coeff_values(), [1.0]);
        let c = Clipper { threshold_db: -6.0, ..Clipper::default() }.coeff_values()[0];
        assert!((c - 10f64.powf(-0.3)).abs() < 1e-15);
    }
}
