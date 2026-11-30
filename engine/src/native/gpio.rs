//! `Native.GpioIn` and `Native.GpioOut`: multipurpose pins (MP0..MP11) as control inputs and
//! outputs. The pins' functions (GPIO input / output) are set in the hardware configuration, not
//! here.
//!
//! - **GpioIn** reads one or more pins. **Levels**: one output per pin, the `high` word (2^bit, as
//!   SigmaStudio's LBuffer writes it) while the pin reads non-zero, else 0. **Code**: one output,
//!   the pins' weights summed (pin k weighs 2^(bit + k)): the optimiser's fused GPIO code
//!   (`optimise::gpio_code_lines`, 2 instructions per pin), called, not copied. The reference is
//!   SigmaStudio's chain, `GPIOInput` → `BufferAlg` per pin (→ `AdderAlg` for a code): class A.
//!   **Code with a case map** (`map`, what the editor generates for a Switch / Case or multiplexer
//!   selector reading GPIO pins): the output is `map[code]`, a 28.0 index, for the binary code of
//!   the pins. A map that is additive in the pins (`map[b] = map[0] + Σ (map[2^k] − map[0])` over
//!   the high pins: always with one pin, the identity, any offset binary) is the code itself with a
//!   `base` and per-pin weights; any other map is a coefficient table read through `yreg`
//!   (`coeff[case_0 + yreg]`, 5 more instructions). Reference: the code chain into the editor's
//!   lookup, an index mux choosing among one `DCInpAlg` per code: class A.
//! - **GpioOut** writes its input (or, comparing, 1.0 while the input is above a threshold, else
//!   0) to `regout[GPIO_n]`. No SigmaStudio cell in the catalog writes a GPIO output, so the
//!   block is its own reference (Compatible mode compiles it as is) and is validated functionally
//!   in the simulator (class C). Which bits of the written word set the pin is **not confirmed on
//!   hardware**: the block writes 1.0 (5.23) for high, the level a high input pin reads
//!   (docs/HARDWARE-TEST-PLAN.md).

use super::{
    channels, own_reference, Body, NativeBlock, NativeControl, NativeGen, NativeSetting, Reference,
    SettingKind,
};
use crate::compile::GPIO_INPUT_CLASS;
use crate::schematic::{Ic, PinRef};
use serde::{Deserialize, Serialize};

/// GPIO input class name.
pub const IN_CLASS: &str = "Native.GpioIn";

/// GPIO output class name.
pub const OUT_CLASS: &str = "Native.GpioOut";

/// SigmaStudio cells (and the editor's synthetic GPIO input) [`IN_CLASS`] covers.
pub const IN_REPLACES: &[&str] = &[GPIO_INPUT_CLASS];

/// SigmaStudio cells [`OUT_CLASS`] covers: none (no catalog cell drives a GPIO output).
pub const OUT_REPLACES: &[&str] = &[];

/// Highest multipurpose pin (MP11).
pub const MAX_PIN: u8 = 11;

/// Highest bit a weight can set (bit 27 is the 28-bit word's sign).
pub const MAX_BIT: u8 = 27;

/// SigmaStudio's logic buffer: `output1` (2^bit) when its input is non-zero.
const BUFFER_CLASS: &str = "BufferAlg";
const ADDER_CLASS: &str = "AdderAlg";
/// The index mux a case map's reference looks the code up in, and its DC sources.
const LOOKUP_CLASS: &str = "DCinputmuxAlg";
const DC_CLASS: &str = "DCInpAlg";

/// Most pins a case map covers: 8 codes, within the reference lookup mux's 15 data inputs.
pub const MAX_MAP_PINS: usize = 3;

/// `pin` as a multipurpose pin number, or why `class` can't use it.
pub(crate) fn check_pin(class: &str, pin: u8) -> Result<u8, String> {
    if pin <= MAX_PIN {
        Ok(pin)
    } else {
        Err(format!("{class}: MP{pin} (MP0..=MP{MAX_PIN})"))
    }
}

/// The word SigmaStudio's LBuffer writes for bit `bit` (2^bit as a 28.0 integer), clamped to
/// [`MAX_BIT`].
fn bit_word(bit: u32) -> f64 {
    channels::sigma_values(BUFFER_CLASS, &[bit.min(MAX_BIT as u32) as f64], 1)[0]
}

/// A bit-index control (0..=27).
fn bit_control(label: &str, default: u8, coeffs: Vec<usize>) -> NativeControl {
    NativeControl {
        label: label.into(),
        unit: None,
        min: 0.0,
        max: MAX_BIT as f64,
        hard_min: 0.0,
        hard_max: MAX_BIT as f64,
        default: default as f64,
        coeffs,
    }
}

/// What a [`GpioIn`] outputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum GpioOutput {
    /// One output per pin: the `high` word while the pin is high, else 0.
    #[default]
    Levels,
    /// One output: the sum of the high pins' weights (pin k weighs 2^(bit + k)), e.g. a mux index.
    Code,
}

/// Settings of an [`IN_CLASS`] block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GpioIn {
    /// The pins read, MP0..=MP11, distinct, 1 to 12 of them; the first is the code's lowest bit.
    /// Structural.
    pub pins: Vec<u8>,
    /// One level per pin or one code. Structural.
    pub output: GpioOutput,
    /// The bit a high pin sets (0..=27): 23 is 1.0, 0 is the integer 1 (a 28.0 index, what a mux
    /// select pin reads). With a code, pin k sets bit `bit + k` (capped at 27). Tunable.
    pub bit: u8,
    /// Code only: the output for each code (`2^pins` entries, a 28.0 index each), e.g. the case a
    /// Switch / Case selector picks for each pin state. Empty = the code itself. Whether the map
    /// is additive in the pins (see the module docs) is structural; within a form the entries are
    /// tunable.
    pub map: Vec<u16>,
}

impl Default for GpioIn {
    /// One pin, MP0, reading 1.0 when high.
    fn default() -> GpioIn {
        GpioIn { pins: vec![0], output: GpioOutput::Levels, bit: 23, map: Vec::new() }
    }
}

impl GpioIn {
    /// A code of `pins` pins (MP0, MP1, …) as an integer index, e.g. to drive a mux select pin.
    pub fn code(pins: u8) -> GpioIn {
        GpioIn {
            pins: (0..pins.clamp(1, MAX_PIN + 1)).collect(),
            output: GpioOutput::Code,
            bit: 0,
            map: Vec::new(),
        }
    }

    /// The case index for each code of `pins` (pin k = bit k of the code), as a selector reads
    /// them: `map[code]`.
    pub fn case_map(pins: Vec<u8>, map: Vec<u16>) -> GpioIn {
        GpioIn { pins, output: GpioOutput::Code, bit: 0, map }
    }

    /// How a case map is built: `None` without one, `Some(true)` additive (a base word and
    /// weights), `Some(false)` a table.
    fn map_form(&self) -> Option<bool> {
        if !self.is_code() || self.map.is_empty() {
            return None;
        }
        let m = |b: usize| self.map.get(b).copied().unwrap_or(0) as i64;
        let additive = (0..self.map.len()).all(|b| {
            let sum: i64 = (0..self.pins.len()).filter(|k| b >> k & 1 == 1).map(|k| m(1 << k) - m(0)).sum();
            m(b) == m(0) + sum
        });
        Some(additive)
    }

    /// Whether the case map is additive: its code starts from a base word (the first code's case,
    /// often 0, kept as a word so that editing the map stays a parameter change).
    fn has_base(&self) -> bool {
        self.map_form() == Some(true)
    }
    fn check(&self) -> Result<(), String> {
        if self.pins.is_empty() || self.pins.len() > MAX_PIN as usize + 1 {
            return Err(format!("{IN_CLASS}: {} pins (1..={})", self.pins.len(), MAX_PIN + 1));
        }
        if self.is_code() && !self.map.is_empty() {
            if self.pins.len() > MAX_MAP_PINS {
                return Err(format!("{IN_CLASS}: a case map covers at most {MAX_MAP_PINS} pins"));
            }
            if self.map.len() != 1 << self.pins.len() {
                return Err(format!(
                    "{IN_CLASS}: {} map entries for {} codes",
                    self.map.len(),
                    1 << self.pins.len()
                ));
            }
        }
        for (k, &p) in self.pins.iter().enumerate() {
            check_pin(IN_CLASS, p)?;
            if self.pins[..k].contains(&p) {
                return Err(format!("{IN_CLASS}: MP{p} listed twice"));
            }
        }
        Ok(())
    }

    fn is_code(&self) -> bool {
        self.output == GpioOutput::Code
    }
}

impl NativeGen for GpioIn {
    fn class(&self) -> &'static str {
        IN_CLASS
    }

    fn pins(&self) -> (Vec<String>, Vec<String>) {
        if self.is_code() {
            return (Vec::new(), vec!["Code".into()]);
        }
        (Vec::new(), self.pins.iter().map(|p| format!("MP{p}")).collect())
    }

    fn body(&self) -> Result<Body, String> {
        self.check()?;
        if self.is_code() {
            let pins: Vec<String> = self.pins.iter().map(|p| p.to_string()).collect();
            let class = format!("{}_{}", crate::optimise::OPT_GPIO_CODE, pins.join("_"));
            let (code, layout) = crate::optimise::gpio_code_lines(&class, self.pins.len())
                .ok_or_else(|| format!("{IN_CLASS}: no fused code for {class}"))?;
            let form = self.map_form();
            let mut lines = Vec::with_capacity(code.len() + 6);
            let base = self.has_base();
            if base {
                lines.push("#define_spi_coeff base @auto_coeff".to_string());
            }
            for line in code.iter().filter(|l| l.trim() != "START_CELL") {
                let mut line = line.clone();
                // `w{k}_@inst` → `weight_mp{p}` (highest k first, so `w1` never eats `w10`).
                for (k, p) in self.pins.iter().enumerate().rev() {
                    line = line.replace(&format!("w{k}_@inst"), &format!("weight_mp{p}"));
                }
                // An additive map starts the sum at its base instead of 0.
                if base && line.starts_with("accum1 = 0 + coeff[2_POW_P0]*data[zero]") {
                    line = "accum1 = 0 + coeff[base]*data[one];".into();
                }
                lines.push(line);
            }
            if form == Some(false) {
                // The code indexes a table of cases: `yreg` = the code, then (a word later, the
                // yreg-offset rule) the table entry times 1.0.
                let at = lines.iter().position(|l| l.starts_with("accum1 =")).unwrap_or(lines.len());
                let table = (0..self.map.len()).map(|j| format!("#define_spi_coeff case_{j} @auto_coeff"));
                lines.splice(at..at, table);
                lines.extend(
                    [
                        "yreg = data[O0_out];",
                        "nop;",
                        "accum0 = 0 + coeff[case_0 + yreg]*data[one];",
                        "data[O0_out] = accum0;",
                    ]
                    .map(String::from),
                );
            }
            return Ok(Body { lines, layout });
        }
        let mut lines = vec!["#define_spi_coeff high @auto_coeff".to_string()];
        lines.extend((0..self.pins.len()).map(|k| format!("#define_data O{k}_out auto")));
        for (k, p) in self.pins.iter().enumerate() {
            lines.extend([
                format!("accum0 = 0 + coeff[GPIO_{p}]*data[one], ucr;"),
                "accum0 = 0 + coeff[high]*data[one], skip, acc0_eq_0;".to_string(),
                format!("data[O{k}_out] = accum0;"),
            ]);
        }
        let layout = (0..self.pins.len()).map(|k| format!("O{k}")).collect::<Vec<_>>().join(" ");
        Ok(Body { lines, layout })
    }

    fn coeff_values(&self) -> Vec<f64> {
        let index = |k: i64| k as f64 / (1u32 << 23) as f64;
        let m = |b: usize| self.map.get(b).copied().unwrap_or(0) as i64;
        match self.map_form() {
            // `base`, then per pin its step from the base.
            Some(true) => self
                .has_base()
                .then(|| index(m(0)))
                .into_iter()
                .chain((0..self.pins.len()).map(|k| index(m(1 << k) - m(0))))
                .collect(),
            // The pins' binary weights, then the table.
            Some(false) => (0..self.pins.len())
                .map(|k| bit_word(k as u32))
                .chain((0..self.map.len()).map(|j| index(m(j))))
                .collect(),
            None if self.is_code() => {
                (0..self.pins.len()).map(|k| bit_word(self.bit as u32 + k as u32)).collect()
            }
            None => vec![bit_word(self.bit as u32)],
        }
    }

    fn structure_key(&self) -> String {
        let map = match self.map_form() {
            None => String::new(),
            Some(true) => " map=additive".into(),
            Some(false) => format!(" map=table({})", self.map.len()),
        };
        format!("{IN_CLASS} pins={:?} output={:?}{map}", self.pins, self.output)
    }

    fn controls(&self) -> Vec<NativeControl> {
        // A case map fixes the code's weights: no bit to choose.
        if self.map_form().is_some() {
            return Vec::new();
        }
        let n = self.coeff_values().len();
        let (label, default) = if self.is_code() { ("Lowest bit", 0) } else { ("Bit", 23) };
        vec![bit_control(label, default, (0..n).collect())]
    }

    fn control_value(&self, k: usize) -> Option<f64> {
        (k == 0 && self.map_form().is_none()).then_some(self.bit as f64)
    }

    fn set_control(&mut self, k: usize, value: f64) -> bool {
        if k != 0 || self.map_form().is_some() {
            return false;
        }
        self.bit = value.round().clamp(0.0, MAX_BIT as f64) as u8;
        true
    }

    /// Pins (count), then each pin's MP number, then Output (all structural).
    fn settings(&self) -> Vec<NativeSetting> {
        let mut s = vec![NativeSetting::structural(
            "Pins",
            SettingKind::Count { min: 1, max: MAX_PIN as u32 + 1 },
            "Pins read (set them as GPIO inputs in the hardware settings).",
        )];
        for k in 0..self.pins.len() {
            s.push(NativeSetting::structural(
                format!("Pin {}", k + 1),
                SettingKind::Choice((0..=MAX_PIN).map(|p| format!("MP{p}")).collect()),
                "The multipurpose pin (picking one already used swaps the two).",
            ));
        }
        s.push(NativeSetting::structural(
            "Output",
            SettingKind::Choice(vec!["One level per pin".into(), "One code".into()]),
            "A level per pin, or one number with pin k weighing 2^k (e.g. a mux index).",
        ));
        s
    }

    fn setting_value(&self, k: usize) -> Option<u32> {
        let n = self.pins.len();
        match k {
            0 => Some(n as u32),
            k if k <= n => Some(self.pins[k - 1] as u32),
            k if k == n + 1 => Some((self.output == GpioOutput::Code) as u32),
            _ => None,
        }
    }

    fn set_setting(&mut self, k: usize, value: u32) -> bool {
        let n = self.pins.len();
        match k {
            0 => {
                let want = value.clamp(1, MAX_PIN as u32 + 1) as usize;
                self.pins.truncate(want);
                while self.pins.len() < want {
                    let free = (0..=MAX_PIN).find(|p| !self.pins.contains(p)).unwrap_or(0);
                    self.pins.push(free);
                }
            }
            k if k <= n => {
                let p = value.min(MAX_PIN as u32) as u8;
                if let Some(other) = self.pins.iter().position(|&q| q == p) {
                    self.pins[other] = self.pins[k - 1];
                }
                self.pins[k - 1] = p;
            }
            k if k == n + 1 => self.output = if value == 0 { GpioOutput::Levels } else { GpioOutput::Code },
            _ => return false,
        }
        true
    }

    /// Pins in range, without repeats, at least one.
    fn sanitize(&mut self) {
        let mut seen = Vec::new();
        for p in self.pins.iter().map(|&p| p.min(MAX_PIN)) {
            if !seen.contains(&p) {
                seen.push(p);
            }
        }
        if seen.is_empty() {
            seen.push(0);
        }
        self.pins = seen;
        self.bit = self.bit.min(MAX_BIT);
        // A case map: one entry per code (missing codes → the last entry), only for a code of few
        // enough pins.
        if self.output != GpioOutput::Code || self.pins.len() > MAX_MAP_PINS {
            self.map.clear();
        } else if !self.map.is_empty() {
            let last = *self.map.last().unwrap_or(&0);
            self.map.resize(1 << self.pins.len(), last);
        }
    }

    /// Per pin a `GPIOInput` → `BufferAlg`; levels share one grown `BufferAlg` (one `output1`),
    /// a code gives each pin its own buffer weight and sums them in an `AdderAlg`.
    fn reference(&self) -> Reference {
        let mut ic = Ic::new();
        let mut r = Reference::default();
        let n = self.pins.len() as u16;
        let gpio: Vec<u32> = self.pins.iter().map(|&p| ic.add(GPIO_INPUT_CLASS, vec![p as f64])).collect();
        let read = |g: u32| PinRef { cell: g, pin: 1 };
        // With a case map the code is binary (pin k = bit k), looked up below.
        let words = match self.map_form() {
            Some(_) => (0..self.pins.len()).map(|k| bit_word(k as u32)).collect(),
            None => self.coeff_values(),
        };
        if !self.is_code() {
            let buf = ic.add_repeated(BUFFER_CLASS, words, n);
            for (k, &g) in gpio.iter().enumerate() {
                ic.connect(read(g), channels::cell_pin(buf, BUFFER_CLASS, n, true, k));
                r.outputs.push(channels::cell_pin(buf, BUFFER_CLASS, n, false, k));
            }
        } else {
            let bufs: Vec<u32> = words.iter().map(|&w| ic.add(BUFFER_CLASS, vec![w])).collect();
            for (&g, &b) in gpio.iter().zip(&bufs) {
                ic.connect(read(g), channels::cell_pin(b, BUFFER_CLASS, 0, true, 0));
            }
            let out = |b: u32| channels::cell_pin(b, BUFFER_CLASS, 0, false, 0);
            if n == 1 {
                r.outputs.push(out(bufs[0]));
            } else {
                let add = ic.add_repeated(ADDER_CLASS, Vec::new(), n);
                for (k, &b) in bufs.iter().enumerate() {
                    ic.connect(out(b), channels::cell_pin(add, ADDER_CLASS, n, true, k));
                }
                r.outputs.push(channels::cell_pin(add, ADDER_CLASS, n, false, 0));
            }
            if self.map_form().is_some() {
                // The editor's selector lookup: an index mux choosing among one DC source per code.
                let code = r.outputs.pop().expect("the code");
                let rep = self.map.len() as u16 + 1;
                let dcs: Vec<u32> = self
                    .map
                    .iter()
                    .map(|&c| ic.add(DC_CLASS, vec![c as f64 / (1u32 << 23) as f64]))
                    .collect();
                let lookup = ic.add_repeated(LOOKUP_CLASS, Vec::new(), rep);
                ic.connect(code, channels::cell_pin(lookup, LOOKUP_CLASS, rep, true, 0));
                for (j, &dc) in dcs.iter().enumerate() {
                    ic.connect(
                        PinRef { cell: dc, pin: 1 },
                        channels::cell_pin(lookup, LOOKUP_CLASS, rep, true, j + 1),
                    );
                }
                r.outputs.push(channels::cell_pin(lookup, LOOKUP_CLASS, rep, false, 0));
            }
        }
        r.ic = ic;
        r
    }
}

/// Settings of an [`OUT_CLASS`] block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GpioOut {
    /// The pin driven, MP0..=MP11 (set it as a GPIO output in the hardware settings). Structural.
    pub pin: u8,
    /// Drive the pin high (1.0) while the input is above `threshold`, low (0) otherwise, instead
    /// of writing the input word as is. Structural.
    pub compare: bool,
    /// The comparison level, linear (1.0 = full scale). Tunable.
    pub threshold: f64,
}

impl Default for GpioOut {
    fn default() -> GpioOut {
        GpioOut { pin: 0, compare: false, threshold: 0.5 }
    }
}

impl NativeGen for GpioOut {
    fn class(&self) -> &'static str {
        OUT_CLASS
    }

    fn pins(&self) -> (Vec<String>, Vec<String>) {
        (vec!["Input".into()], Vec::new())
    }

    fn body(&self) -> Result<Body, String> {
        let p = check_pin(OUT_CLASS, self.pin)?;
        let mut lines = vec!["#define_data I0_in auto".to_string()];
        if self.compare {
            lines.extend(
                [
                    "#define_spi_coeff threshold @auto_coeff",
                    "accum0 = 0 + coeff[2_POW_P0]*data[I0_in];",
                    "accum0 = accum0 - coeff[threshold]*data[one], ucr;",
                    "accum0 = 0 + coeff[2_POW_P0]*data[zero];",
                    "accum0 = 0 + coeff[2_POW_P0]*data[one], skip, acc0_lte_0;",
                ]
                .map(String::from),
            );
        } else {
            lines.push("accum0 = 0 + coeff[2_POW_P0]*data[I0_in];".into());
        }
        lines.push(format!("regout[GPIO_{p}] = accum0;"));
        Ok(Body { lines, layout: "I0".into() })
    }

    fn coeff_values(&self) -> Vec<f64> {
        if self.compare {
            channels::sigma_values("DCInpAlg", &[self.threshold], 1)
        } else {
            Vec::new()
        }
    }

    fn structure_key(&self) -> String {
        format!("{OUT_CLASS} pin={} compare={}", self.pin, self.compare)
    }

    fn controls(&self) -> Vec<NativeControl> {
        if !self.compare {
            return Vec::new();
        }
        vec![NativeControl {
            label: "Threshold".into(),
            unit: Some("FS"),
            min: -1.0,
            max: 1.0,
            hard_min: -16.0,
            hard_max: 15.999_999,
            default: 0.5,
            coeffs: vec![0],
        }]
    }

    fn control_value(&self, k: usize) -> Option<f64> {
        (self.compare && k == 0).then_some(self.threshold)
    }

    fn set_control(&mut self, k: usize, value: f64) -> bool {
        if !self.compare || k != 0 {
            return false;
        }
        self.threshold = value;
        true
    }

    /// Pin, Compare (both structural).
    fn settings(&self) -> Vec<NativeSetting> {
        vec![
            NativeSetting::structural(
                "Pin",
                SettingKind::Choice((0..=MAX_PIN).map(|p| format!("MP{p}")).collect()),
                "The multipurpose pin driven. It must be set as a GPIO output in Hardware › \
                 multipurpose pins, or nothing comes out.",
            ),
            NativeSetting::structural(
                "Compare",
                SettingKind::Flag,
                "Drive the pin high while the input is above Threshold, instead of following the \
                 input directly.",
            ),
        ]
    }

    fn setting_value(&self, k: usize) -> Option<u32> {
        [self.pin as u32, self.compare as u32].get(k).copied()
    }

    fn set_setting(&mut self, k: usize, value: u32) -> bool {
        match k {
            0 => self.pin = value.min(MAX_PIN as u32) as u8,
            1 => self.compare = value != 0,
            _ => return false,
        }
        true
    }

    fn sanitize(&mut self) {
        self.pin = self.pin.min(MAX_PIN);
        channels::finite(&mut self.threshold, GpioOut::default().threshold);
    }

    /// No SigmaStudio equivalent: the block itself.
    fn reference(&self) -> Reference {
        own_reference(NativeBlock::GpioOut(self.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weights_are_bit_words() {
        assert_eq!(GpioIn::default().coeff_values(), [1.0]);
        let lsb = 1.0 / (1u32 << 23) as f64;
        assert_eq!(GpioIn::code(3).coeff_values(), [lsb, 2.0 * lsb, 4.0 * lsb]);
        assert_eq!(GpioIn { bit: 26, ..GpioIn::code(3) }.coeff_values()[2], bit_word(27));
    }

    #[test]
    fn bad_pins_are_errors() {
        assert!(GpioIn { pins: vec![], ..GpioIn::default() }.body().is_err());
        assert!(GpioIn { pins: vec![2, 2], ..GpioIn::default() }.body().is_err());
        assert!(GpioIn { pins: vec![12], ..GpioIn::default() }.body().is_err());
        assert!(GpioOut { pin: 12, ..GpioOut::default() }.body().is_err());
        assert!(GpioIn { pins: (0..12).collect(), ..GpioIn::code(1) }.body().is_ok());
    }
}
