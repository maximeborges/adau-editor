//! `Native.DC`: a constant source.
//!
//! SigmaStudio's equivalent is `DCInpAlg` ("dc Input"): `accum0 = value * 1.0` stored to the
//! output every sample. The body is that code verbatim; the value is a coefficient, so it is
//! tunable. The block has no channels (one output; place one per constant).

use super::{channels, Body, NativeControl, NativeGen, NativeSetting, Reference};
use crate::schematic::{Ic, PinRef};
use serde::{Deserialize, Serialize};

/// Class name.
pub const CLASS: &str = "Native.DC";

/// SigmaStudio's cell; its `dc_value` formula (clamped to the 5.23 range) is reused.
const REFERENCE_CLASS: &str = "DCInpAlg";

/// SigmaStudio cells this block fully covers.
pub(crate) const REPLACES: &[&str] = &[REFERENCE_CLASS];

/// Settings of a [`CLASS`] block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Dc {
    /// The output value, linear (1.0 = digital full scale). Tunable.
    pub value: f64,
}

impl Default for Dc {
    /// 1.0, as SigmaStudio sets a freshly dropped `DCInpAlg`.
    fn default() -> Dc {
        Dc { value: 1.0 }
    }
}

impl NativeGen for Dc {
    fn class(&self) -> &'static str {
        CLASS
    }

    fn pins(&self) -> (Vec<String>, Vec<String>) {
        (Vec::new(), vec!["Output".into()])
    }

    fn body(&self) -> Result<Body, String> {
        let lines = [
            "#define_spi_coeff value @auto_coeff",
            "#define_data O0_out auto",
            "accum0 = 0 + coeff[value]*data[one];",
            "data[O0_out] = accum0;",
        ];
        Ok(Body { lines: lines.map(String::from).to_vec(), layout: "O0".into() })
    }

    fn coeff_values(&self) -> Vec<f64> {
        channels::sigma_values(REFERENCE_CLASS, &[self.value], 1)
    }

    fn structure_key(&self) -> String {
        CLASS.to_string()
    }

    fn controls(&self) -> Vec<NativeControl> {
        vec![channels::control_like(REFERENCE_CLASS, 0, "Value".into(), vec![0])]
    }

    fn control_value(&self, k: usize) -> Option<f64> {
        (k == 0).then_some(self.value)
    }

    fn set_control(&mut self, k: usize, value: f64) -> bool {
        if k != 0 {
            return false;
        }
        self.value = value;
        true
    }

    fn settings(&self) -> Vec<NativeSetting> {
        Vec::new()
    }

    fn setting_value(&self, _: usize) -> Option<u32> {
        None
    }

    fn set_setting(&mut self, _: usize, _: u32) -> bool {
        false
    }

    fn sanitize(&mut self) {
        channels::finite(&mut self.value, Dc::default().value);
    }

    /// One `DCInpAlg` (P1 = its output).
    fn reference(&self) -> Reference {
        let mut ic = Ic::new();
        let id = ic.add(REFERENCE_CLASS, self.coeff_values());
        Reference { ic, inputs: Vec::new(), outputs: vec![PinRef { cell: id, pin: 1 }] }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_is_clamped_like_sigmastudio() {
        assert_eq!(Dc::default().coeff_values(), [1.0]);
        assert_eq!(Dc { value: -0.25 }.coeff_values(), [-0.25]);
        assert!(Dc { value: 99.0 }.coeff_values()[0] < 16.0);
    }
}
