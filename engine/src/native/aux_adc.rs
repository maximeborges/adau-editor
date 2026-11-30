//! `Native.AuxAdc`: one auxiliary-ADC channel (a pot or control voltage) as a control signal,
//! optionally through a taper and a smoothing filter.
//!
//! - **Plain**: the editor's `AuxADCInput` code (`compile::AUX_ADC_INPUT_CLASS`: the
//!   `AUX_ADC_n` register times 1.0, stored), so the block is class A against that cell, which is
//!   also its reference.
//! - **Log taper**: the reading `x` (0..1) is mapped through a 17-point table, linearly
//!   interpolated: `i = floor(16·x)` (the word shifted right by 19, `2_POW_M19`), the fraction
//!   `16·(x − i/16)` (the low 19 bits via `accum0_and_xreg`, times 16), then
//!   `t[i]·(1 − f) + t[i+1]·f` with `yreg = i` indexing the table. The table is the curve
//!   `10^(−range·(1 − x)/20)` (0 at x = 0), so `log_range_db` is tunable. A reading below 0 is taken
//!   as 0; one at 1.0 reads the last point (`t[17] = t[16]`).
//! - **Smoothing**: a double-precision one-pole low-pass on the (tapered) value, SigmaStudio's
//!   envelope averaging code (`MonoEnvelopeDetectAlg`'s mean-square stage) with `k =
//!   1 − e^(−1/(τ·fs))`, so a step settles exactly, with time constant `smoothing_ms`.
//!
//! - **Zones** (`zones`, what the editor generates for a Switch / Case or multiplexer selector on a
//!   pot): the reading cut into N equal zones by the thresholds `k/N` (a zone starts strictly above
//!   its threshold), the output the zone's case as a 28.0 index. The case accumulates from the
//!   first zone's: per threshold, `accum0 = reading − threshold_k` sets the condition and
//!   `step_k = case_k − case_{k−1}` is added unless it is ≤ 0 (2 instructions per threshold,
//!   exact integer words). Taper and smoothing don't apply. Reference: the editor's pot chain
//!   (`AuxADCInput`, per threshold `DCInpAlg` → `SubAlg` → `MaxAlg` with a 0 → `BufferAlg`, an
//!   `AdderAlg`, a lookup index mux among one `DCInpAlg` per zone): class A.
//!
//! Taper and smoothing have no SigmaStudio equivalent: the block is then its own reference
//! (Compatible mode compiles it as is) and is checked functionally (class C). They rely on the
//! simulator's model of `accum0_and_xreg`, the `yreg`-indexed coefficient read and the
//! `shiftright23` / `shiftleft23` low word, as SigmaStudio's own cells use them; the aux-ADC
//! reading's range (0..1 assumed) is **not confirmed on hardware** (docs/HARDWARE-TEST-PLAN.md).

use super::{
    own_reference, Body, NativeBlock, NativeControl, NativeGen, NativeSetting, Reference, SettingKind,
};
use crate::compile::AUX_ADC_INPUT_CLASS;
use crate::schematic::{Ic, PinRef};
use serde::{Deserialize, Serialize};

/// Class name.
pub const CLASS: &str = "Native.AuxAdc";

/// The editor's synthetic aux-ADC input this block covers.
pub const REPLACES: &[&str] = &[AUX_ADC_INPUT_CLASS];

/// Highest aux-ADC channel (the ADAU1701 has four).
pub const MAX_CHANNEL: u8 = 3;

/// Taper table segments (a power of two: the index is the reading's top bits).
pub const SEGMENTS: usize = 16;

/// Most zones (the reference's lookup mux grows to 15 data inputs).
pub const MAX_ZONES: usize = 15;

/// The reading's fraction bits below the segment index (`log2(2^23 / SEGMENTS)`).
const FRACTION_BITS: u32 = 19;

/// How the reading maps to the output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Taper {
    /// The reading as is.
    #[default]
    Linear,
    /// An audio (log) taper: `10^(−range·(1 − x)/20)`, 0 at x = 0.
    Log,
}

/// Settings of a [`CLASS`] block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AuxAdc {
    /// The aux-ADC channel, 0..=3 (its pin must be set to aux ADC in the hardware settings).
    /// Structural.
    pub channel: u8,
    /// The taper. Structural.
    pub taper: Taper,
    /// The log taper's range in dB (the output at the first table point above 0 is about
    /// `−range` dB). Tunable.
    pub log_range_db: f64,
    /// Smooth the output with a one-pole low-pass. Structural.
    pub smoothing: bool,
    /// The low-pass time constant in ms (> 0). Tunable.
    pub smoothing_ms: f64,
    /// The case (a 28.0 index) for each of N equal zones of the reading, lowest first; empty = the
    /// reading itself. The count is structural, the cases tunable; taper and smoothing don't
    /// apply.
    pub zones: Vec<u16>,
}

impl Default for AuxAdc {
    fn default() -> AuxAdc {
        AuxAdc {
            channel: 0,
            taper: Taper::Linear,
            log_range_db: 60.0,
            smoothing: false,
            smoothing_ms: 20.0,
            zones: Vec::new(),
        }
    }
}

impl AuxAdc {
    /// A volume pot: log taper (60 dB) smoothed over 20 ms.
    pub fn volume_pot(channel: u8) -> AuxAdc {
        AuxAdc { channel, taper: Taper::Log, smoothing: true, ..AuxAdc::default() }
    }

    /// The case for each of `zones.len()` equal zones of channel `channel`'s reading.
    pub fn zones(channel: u8, zones: Vec<u16>) -> AuxAdc {
        AuxAdc { channel, zones, ..AuxAdc::default() }
    }

    fn plain(&self) -> bool {
        self.taper == Taper::Linear && !self.smoothing
    }

    /// The zone body (see the module docs): the case of the zone the reading is in.
    fn zone_lines(&self) -> Vec<String> {
        let n = self.zones.len();
        let mut lines =
            vec!["#define_data O0_out auto".to_string(), "#define_spi_coeff case_base @auto_coeff".into()];
        for k in 1..n {
            lines.push(format!("#define_spi_coeff threshold_{k} @auto_coeff"));
            lines.push(format!("#define_spi_coeff step_{k} @auto_coeff"));
        }
        lines.push(format!("accum1 = 0 + coeff[AUX_ADC_{}]*data[one];", self.channel));
        lines.push("accum2 = 0 + coeff[case_base]*data[one];".into());
        for k in 1..n {
            lines.push(format!("accum0 = accum1 - coeff[threshold_{k}]*data[one], ucr;"));
            lines.push(format!("accum2 = accum2 + coeff[step_{k}]*data[one], skip, acc0_lte_0;"));
        }
        lines.push("data[O0_out] = accum2;".into());
        lines
    }

    /// The zones' coefficients: the first zone's case, then per threshold `k/N` and the step.
    fn zone_values(&self) -> Vec<f64> {
        let n = self.zones.len();
        let index = |k: i64| k as f64 / (1u32 << 23) as f64;
        let mut v = vec![index(self.zones[0] as i64)];
        for k in 1..n {
            v.push(k as f64 / n as f64);
            v.push(index(self.zones[k] as i64 - self.zones[k - 1] as i64));
        }
        v
    }

    /// The taper table: `SEGMENTS + 2` points (the last repeats the top one).
    pub fn table(&self) -> Vec<f64> {
        let range = self.log_range_db.max(0.0);
        let mut t: Vec<f64> = (0..=SEGMENTS)
            .map(
                |i| if i == 0 { 0.0 } else { 10f64.powf(-range * (1.0 - i as f64 / SEGMENTS as f64) / 20.0) },
            )
            .collect();
        t.push(t[SEGMENTS]);
        t
    }

    /// The smoothing coefficient `1 − e^(−1/(τ·fs))` at the default sample rate.
    pub fn smoothing_coeff(&self) -> f64 {
        let samples = self.smoothing_ms.max(1e-3) * crate::filter::FS_DEFAULT / 1000.0;
        1.0 - (-1.0 / samples).exp()
    }
}

impl NativeGen for AuxAdc {
    fn class(&self) -> &'static str {
        CLASS
    }

    fn pins(&self) -> (Vec<String>, Vec<String>) {
        (Vec::new(), vec!["Output".into()])
    }

    fn body(&self) -> Result<Body, String> {
        if self.channel > MAX_CHANNEL {
            return Err(format!("{CLASS}: aux ADC {} (0..={MAX_CHANNEL})", self.channel));
        }
        if self.zones.len() > MAX_ZONES {
            return Err(format!("{CLASS}: {} zones (1..={MAX_ZONES})", self.zones.len()));
        }
        if !self.zones.is_empty() {
            return Ok(Body { lines: self.zone_lines(), layout: "O0".into() });
        }
        let c = self.channel;
        let read = format!("accum0 = 0 + coeff[AUX_ADC_{c}]*data[one];");
        if self.plain() {
            let lines = vec!["#define_data O0_out auto".to_string(), read, "data[O0_out] = accum0;".into()];
            return Ok(Body { lines, layout: "O0".into() });
        }
        let mut lines = vec!["#define_data O0_out auto".to_string()];
        if self.taper == Taper::Log {
            lines.extend((0..=SEGMENTS + 1).map(|i| format!("#define_spi_coeff taper_{i} @auto_coeff")));
            lines.push("#define_spi_coeff mask @auto_coeff".into());
            lines.extend(["x", "index", "fraction"].map(|d| format!("#define_data {d} auto")));
        }
        if self.smoothing {
            lines.push("#define_spi_coeff smoothing @auto_coeff".into());
            lines.extend(
                ["smooth_hi_zm1", "smooth_hi", "smooth_lo_zm1", "smooth_lo", "value"]
                    .map(|d| format!("#define_data {d} auto")),
            );
        }
        if self.taper == Taper::Log {
            lines.extend([
                format!("accum0 = 0 + coeff[AUX_ADC_{c}]*data[one], ucr;"),
                "accum0 = 0 + coeff[2_POW_P0]*data[zero], skip, acc0_gte_0;".into(),
                "data[x] = accum0;".into(),
                format!("accum0 = 0 + coeff[2_POW_M{FRACTION_BITS}]*data[x];"),
                "data[index] = accum0;".into(),
                "yreg = data[index];".into(),
                "xreg = coeff[mask];".into(),
                "accum0 = 0 + coeff[2_POW_P0]*data[x];".into(),
                "data[fraction] = accum0_and_xreg;".into(),
                "accum0 = 0 + coeff[2_POW_P4]*data[fraction];".into(),
                "data[fraction] = accum0;".into(),
                "accum0 = 0 + coeff[taper_0 + yreg]*data[one];".into(),
                "accum0 = accum0 - coeff[taper_0 + yreg]*data[fraction];".into(),
                "accum0 = accum0 + coeff[taper_1 + yreg]*data[fraction];".into(),
            ]);
        } else {
            lines.push(read);
        }
        if self.smoothing {
            // The smoother reads the taper's result (or the reading) from `value`.
            lines.extend(
                [
                    "data[value] = accum0;",
                    "accum0 = 0 + coeff[2_POW_P0]*data[smooth_lo_zm1];",
                    "accum0 = accum0 - coeff[smoothing]*data[smooth_lo_zm1];",
                    "accum0 = accum0_shiftright23 + coeff[2_POW_P0]*data[smooth_hi_zm1];",
                    "accum0 = accum0 - coeff[smoothing]*data[smooth_hi_zm1];",
                    "accum0 = accum0 + coeff[smoothing]*data[value];",
                    "nop;",
                    "data[smooth_hi] = accum0;",
                    "data[smooth_lo] = accum0_shiftleft23;",
                ]
                .map(String::from),
            );
        }
        lines.push("data[O0_out] = accum0;".into());
        Ok(Body { lines, layout: "O0".into() })
    }

    fn coeff_values(&self) -> Vec<f64> {
        if !self.zones.is_empty() {
            return self.zone_values();
        }
        let mut v = Vec::new();
        if self.taper == Taper::Log {
            v.extend(self.table());
            v.push(((1u32 << FRACTION_BITS) - 1) as f64 / (1u32 << 23) as f64);
        }
        if self.smoothing {
            v.push(self.smoothing_coeff());
        }
        v
    }

    fn structure_key(&self) -> String {
        if !self.zones.is_empty() {
            return format!("{CLASS} channel={} zones={}", self.channel, self.zones.len());
        }
        format!("{CLASS} channel={} taper={:?} smoothing={}", self.channel, self.taper, self.smoothing)
    }

    fn controls(&self) -> Vec<NativeControl> {
        let mut v = Vec::new();
        if !self.zones.is_empty() {
            return v;
        }
        if self.taper == Taper::Log {
            v.push(NativeControl {
                label: "Range".into(),
                unit: Some("dB"),
                min: 20.0,
                max: 100.0,
                hard_min: 0.0,
                hard_max: 140.0,
                default: 60.0,
                coeffs: (0..=SEGMENTS + 1).collect(),
            });
        }
        if self.smoothing {
            let k = if self.taper == Taper::Log { SEGMENTS + 3 } else { 0 };
            v.push(NativeControl {
                label: "Smoothing".into(),
                unit: Some("ms"),
                min: 1.0,
                max: 500.0,
                hard_min: 0.001,
                hard_max: 10_000.0,
                default: 20.0,
                coeffs: vec![k],
            });
        }
        v
    }

    fn control_value(&self, k: usize) -> Option<f64> {
        let mut v = Vec::new();
        if !self.zones.is_empty() {
            return None;
        }
        if self.taper == Taper::Log {
            v.push(self.log_range_db);
        }
        if self.smoothing {
            v.push(self.smoothing_ms);
        }
        v.get(k).copied()
    }

    fn set_control(&mut self, k: usize, value: f64) -> bool {
        if !self.zones.is_empty() {
            return false;
        }
        let log = self.taper == Taper::Log;
        match (k, log, self.smoothing) {
            (0, true, _) => self.log_range_db = value.max(0.0),
            (0, false, true) | (1, true, true) => self.smoothing_ms = value.max(1e-3),
            _ => return false,
        }
        true
    }

    /// Channel, Taper, Smoothing (all structural).
    fn settings(&self) -> Vec<NativeSetting> {
        vec![
            NativeSetting::structural(
                "Channel",
                SettingKind::Choice((0..=MAX_CHANNEL).map(|c| format!("ADC{c}")).collect()),
                "The aux-ADC input (set its pin to aux ADC in the hardware settings).",
            ),
            NativeSetting::structural(
                "Taper",
                SettingKind::Choice(vec!["Linear".into(), "Log (audio)".into()]),
                "Linear: the reading as is. Log: an audio taper over Range dB, for a volume pot.",
            ),
            NativeSetting::structural(
                "Smoothing",
                SettingKind::Flag,
                "Smooth the reading (a one-pole low-pass).",
            ),
        ]
    }

    fn setting_value(&self, k: usize) -> Option<u32> {
        [self.channel as u32, (self.taper == Taper::Log) as u32, self.smoothing as u32].get(k).copied()
    }

    fn set_setting(&mut self, k: usize, value: u32) -> bool {
        match k {
            0 => self.channel = value.min(MAX_CHANNEL as u32) as u8,
            1 => self.taper = if value == 0 { Taper::Linear } else { Taper::Log },
            2 => self.smoothing = value != 0,
            _ => return false,
        }
        true
    }

    fn sanitize(&mut self) {
        self.channel = self.channel.min(MAX_CHANNEL);
        let d = AuxAdc::default();
        if !(self.log_range_db.is_finite() && self.log_range_db >= 0.0) {
            self.log_range_db = d.log_range_db;
        }
        if !(self.smoothing_ms.is_finite() && self.smoothing_ms > 0.0) {
            self.smoothing_ms = d.smoothing_ms;
        }
        self.zones.truncate(MAX_ZONES);
    }

    /// Plain: the `AuxADCInput` cell. Zones: the editor's pot chain. With a taper or smoothing:
    /// the block itself.
    fn reference(&self) -> Reference {
        if !self.zones.is_empty() {
            return self.zone_reference();
        }
        if !self.plain() {
            return own_reference(NativeBlock::AuxAdc(self.clone()));
        }
        let mut ic = Ic::new();
        let id = ic.add(AUX_ADC_INPUT_CLASS, vec![self.channel as f64]);
        Reference { ic, inputs: Vec::new(), outputs: vec![PinRef { cell: id, pin: 1 }] }
    }
}

impl AuxAdc {
    /// The editor's pot selector chain: `AuxADCInput`; per threshold `k/N`, the reading minus a DC
    /// source, the max with a DC 0, a `BufferAlg` giving 1 (a 28.0 integer) when above; an
    /// `AdderAlg` counting them (more than one threshold); a lookup index mux choosing among one DC
    /// source per zone.
    fn zone_reference(&self) -> Reference {
        let (sub, max, buf, add, lookup, dc) =
            ("SubAlg", "MaxAlg", "BufferAlg", "AdderAlg", "DCinputmuxAlg", "DCInpAlg");
        let lsb = 1.0 / (1u32 << 23) as f64;
        let out = |cell, class: &str, rep| PinRef {
            cell,
            pin: crate::support::schematic_pin(class, rep, false, 0),
        };
        let to = |cell, class: &str, rep, k| PinRef {
            cell,
            pin: crate::support::schematic_pin(class, rep, true, k),
        };
        let mut ic = Ic::new();
        let n = self.zones.len();
        if n == 1 {
            let c = ic.add(dc, vec![self.zones[0] as f64 * lsb]);
            return Reference { ic, inputs: Vec::new(), outputs: vec![out(c, dc, 0)] };
        }
        let aux = ic.add(AUX_ADC_INPUT_CLASS, vec![self.channel as f64]);
        let pot = out(aux, AUX_ADC_INPUT_CLASS, 0);
        let zero = out(ic.add(dc, vec![0.0]), dc, 0);
        let bits: Vec<PinRef> = (1..n)
            .map(|k| {
                let t = out(ic.add(dc, vec![k as f64 / n as f64]), dc, 0);
                let s = ic.add_repeated(sub, Vec::new(), 2);
                ic.connect(pot, to(s, sub, 2, 0));
                ic.connect(t, to(s, sub, 2, 1));
                let m = ic.add_repeated(max, Vec::new(), 2);
                ic.connect(out(s, sub, 2), to(m, max, 2, 0));
                ic.connect(zero, to(m, max, 2, 1));
                let b = ic.add(buf, vec![lsb]);
                ic.connect(out(m, max, 2), to(b, buf, 0, 0));
                out(b, buf, 0)
            })
            .collect();
        let code = if bits.len() > 1 {
            let rep = bits.len() as u16;
            let a = ic.add_repeated(add, Vec::new(), rep);
            for (k, &b) in bits.iter().enumerate() {
                ic.connect(b, to(a, add, rep, k));
            }
            out(a, add, rep)
        } else {
            bits[0]
        };
        let rep = n as u16 + 1;
        let dcs: Vec<PinRef> =
            self.zones.iter().map(|&c| out(ic.add(dc, vec![c as f64 * lsb]), dc, 0)).collect();
        let l = ic.add_repeated(lookup, Vec::new(), rep);
        ic.connect(code, to(l, lookup, rep, 0));
        for (k, &d) in dcs.iter().enumerate() {
            ic.connect(d, to(l, lookup, rep, k + 1));
        }
        Reference { ic, inputs: Vec::new(), outputs: vec![out(l, lookup, rep)] }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taper_table_and_coefficients() {
        let a = AuxAdc::volume_pot(1);
        let t = a.table();
        assert_eq!(t.len(), SEGMENTS + 2);
        assert_eq!((t[0], t[SEGMENTS], t[SEGMENTS + 1]), (0.0, 1.0, 1.0));
        assert!((t[8] - 10f64.powf(-1.5)).abs() < 1e-12);
        assert_eq!(a.coeff_values().len(), SEGMENTS + 4);
        assert!(AuxAdc::default().coeff_values().is_empty());
        assert!(AuxAdc { channel: 4, ..AuxAdc::default() }.body().is_err());
    }
}
