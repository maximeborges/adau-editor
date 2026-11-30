//! `Native.Sine`: a sine oscillator, optionally with several outputs at phase offsets (quadrature,
//! three-phase, …) that share one phase accumulator.
//!
//! - **One output**: SigmaStudio's `sin_lookupAlg1940` ("Tone Synthesis (lookup/sine)") code
//!   verbatim: a 16.23 phase accumulator, a 256-entry sine lookup in ROM (`sin_0` / `sin_1`) with
//!   linear interpolation, then the output multiplier. That multiplier is the cell's `ison` word,
//!   which SigmaStudio's checkbox writes as 0 / 1; here it holds the level (`on ? 10^(dB/20) : 0`),
//!   so level and on/off cost nothing. The cell's `one_minus_ison` data word is declared and never
//!   used, so it is left out.
//! - **Several outputs**: `sin_lookupPhase` ("Sine Tone with Phase and Gain") grown to N outputs
//!   runs one phase accumulator per output, all with the same increment, so they all hold the same
//!   phase. Here the accumulator runs once and each output re-reads it (two MACs and the mask load)
//!   before adding its own phase offset and doing the lookup as `sin_lookupPhase` does: 4
//!   instructions and 4 data words fewer per extra output, and one shared level word.
//!
//! The references are `sin_lookupAlg1940` (one output) and `sin_lookupPhase` grown to N outputs,
//! every `Gain_k` holding the level: class A, sample for sample, across frequency, level and phase
//! changes.

use super::source;
use super::{channels, Body, NativeControl, NativeGen, NativeSetting, Reference, SettingKind};
use crate::schematic::{Ic, PinRef};
use serde::{Deserialize, Serialize};

/// Class name.
pub const CLASS: &str = "Native.Sine";

/// SigmaStudio cells this block replaces (sample for sample).
pub const REPLACES: &[&str] = &["sin_lookupAlg1940", "sin_lookupPhase"];

/// Most outputs one block takes (`sin_lookupPhase`'s largest size).
pub const MAX_OUTPUTS: u16 = 15;

/// The single-output reference.
const REF_SINGLE: &str = "sin_lookupAlg1940";

/// The multi-output reference (a repeater over outputs).
const REF_PHASE: &str = "sin_lookupPhase";

/// The phase-accumulator mask: a 256-entry table (28.0).
const MASK: f64 = 255.0 / 8_388_608.0;

/// Settings of a [`CLASS`] block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sine {
    /// Outputs sharing the oscillator (1..=[`MAX_OUTPUTS`]). Structural.
    pub outputs: u16,
    /// Frequency in Hz (at the default 48 kHz sample rate). Tunable.
    pub freq_hz: f64,
    /// Output level in dB (0 dB = a full-scale sine), every output. Tunable.
    pub level_db: f64,
    /// Output on (`false` = silence; the oscillator keeps running). Tunable.
    pub on: bool,
    /// Phase offset of each output in degrees (output 1 first; missing entries are 0). Tunable;
    /// only used with two or more outputs.
    pub phases_deg: Vec<f64>,
}

impl Default for Sine {
    fn default() -> Sine {
        Sine {
            outputs: 1,
            freq_hz: 1000.0,
            level_db: source::DEFAULT_LEVEL_DB,
            on: true,
            phases_deg: Vec::new(),
        }
    }
}

impl Sine {
    /// Two outputs, the second 90° ahead of the first (sine and cosine).
    pub fn quadrature() -> Sine {
        Sine { outputs: 2, phases_deg: vec![0.0, 90.0], ..Sine::default() }
    }

    /// Output `k`'s (0-based) phase offset in degrees.
    pub fn phase_deg(&self, k: usize) -> f64 {
        self.phases_deg.get(k).copied().unwrap_or(0.0)
    }

    fn set_phase_deg(&mut self, k: usize, deg: f64) {
        if self.phases_deg.len() <= k {
            self.phases_deg.resize(k + 1, 0.0);
        }
        self.phases_deg[k] = deg;
    }

    /// SigmaStudio's `osc_phase` words for output `k`: `w = deg·256/360` split into its integer
    /// part and its fraction·2^23, both 28.0. Degrees wrap into 0..360.
    fn phase_words(&self, k: usize) -> (f64, f64) {
        let deg = self.phase_deg(k);
        let deg = if deg.is_finite() { deg.rem_euclid(360.0) } else { 0.0 };
        let w = deg * 256.0 / 360.0;
        let lsb = 1.0 / 8_388_608.0;
        (w.trunc() * lsb, (w.fract() * 8_388_608.0).trunc() * lsb)
    }

    fn level(&self) -> f64 {
        source::level_word(self.level_db, self.on)
    }

    fn check(&self) -> Result<usize, String> {
        if (1..=MAX_OUTPUTS).contains(&self.outputs) {
            Ok(self.outputs as usize)
        } else {
            Err(format!("{CLASS}: {} outputs (1..={MAX_OUTPUTS})", self.outputs))
        }
    }

    /// Index of the `increment` coefficient.
    fn increment_index(&self) -> usize {
        if self.outputs <= 1 {
            1
        } else {
            0
        }
    }
}

/// The lookup and interpolation of `sin_lookupAlg1940` / `sin_lookupPhase`, from `yreg` = the
/// table index and `lo` = the fraction, to `out` scaled by `level`.
fn lookup(lines: &mut Vec<String>, lo: &str, out: &str) {
    lines.extend([
        "accum0 = 0 + coeff[sin_1 + yreg]*data[one];".to_string(),
        "xreg = coeff[sin_0 + yreg];".into(),
        "accum0 = accum0 - coeff[2_POW_P0]*data[xreg];".into(),
        "data[delta] = accum0;".into(),
        format!("yreg = data[{lo}];"),
        "accum0 = 0 + coeff[yreg]*data[delta];".into(),
        "accum0 = accum0 + coeff[2_POW_P0]*data[xreg];".into(),
        "data[temp] = accum0;".into(),
        "accum0 = 0 + coeff[level]*data[temp];".into(),
        format!("data[{out}] = accum0;"),
    ]);
}

impl NativeGen for Sine {
    fn class(&self) -> &'static str {
        CLASS
    }

    fn pins(&self) -> (Vec<String>, Vec<String>) {
        let n = self.outputs as usize;
        let outs =
            if n <= 1 { vec!["Output".into()] } else { (1..=n).map(|k| format!("Output {k}")).collect() };
        (Vec::new(), outs)
    }

    fn body(&self) -> Result<Body, String> {
        let n = self.check()?;
        let decl = |s: &str| s.to_string();
        let mut lines: Vec<String> = Vec::new();
        if n == 1 {
            lines.extend(
                [
                    "#define_spi_coeff mask @auto_coeff",
                    "#define_spi_coeff increment @auto_coeff",
                    "#define_spi_coeff level @auto_coeff",
                    "#define_data O0_out auto",
                    "#set_shiftreg_len 1",
                    "#define_data index_zm1_HI auto",
                    "#define_data index_HI auto",
                    "#end_set_shiftreg",
                    "#define_data index_zm1_LO auto",
                    "#define_data index_LO auto",
                    "#define_data delta auto",
                    "#define_data temp auto",
                    "accum0 = 0 + coeff[2_POW_M23]*data[index_zm1_LO];",
                    "accum0 = accum0 + coeff[2_POW_P0]*data[index_zm1_HI];",
                    "xreg = coeff[increment];",
                    "accum0 = accum0 + coeff[2_POW_M16]*data[xreg];",
                    "xreg = coeff[mask];",
                    "data[index_HI] = accum0_and_xreg;",
                    "data[index_LO] = accum0_shiftleft23;",
                    "yreg = data[index_HI];",
                    "nop;",
                ]
                .map(decl),
            );
            lookup(&mut lines, "index_LO", "O0_out");
            return Ok(Body { lines, layout: "O0".into() });
        }
        lines.extend(
            [
                "#define_spi_coeff increment @auto_coeff",
                "#define_spi_coeff mask @auto_coeff",
                "#define_spi_coeff level @auto_coeff",
            ]
            .map(decl),
        );
        for k in 1..=n {
            lines.push(format!("#define_spi_coeff phase_hi_out{k} @auto_coeff"));
            lines.push(format!("#define_spi_coeff phase_lo_out{k} @auto_coeff"));
        }
        lines.extend((0..n).map(|k| format!("#define_data O{k}_out auto")));
        lines.extend(
            [
                "#set_shiftreg_len 1",
                "#define_data index_zm1_HI auto",
                "#define_data index_HI auto",
                "#end_set_shiftreg",
                "#define_data index_zm1_LO auto",
                "#define_data index_LO auto",
                "#define_nonmodulo_data out_HI auto",
                "#define_nonmodulo_data out_LO auto",
                "#define_data delta auto",
                "#define_data temp auto",
                // The shared phase accumulator (sin_lookupPhase's per-output state update, once).
                "accum0 = 0 + coeff[2_POW_M23]*data[index_zm1_LO];",
                "accum0 = accum0 + coeff[2_POW_P0]*data[index_zm1_HI];",
                "xreg = coeff[increment];",
                "accum0 = accum0 + coeff[2_POW_M16]*data[xreg];",
                "xreg = coeff[mask];",
                "data[index_HI] = accum0_and_xreg;",
                "data[index_LO] = accum0_shiftleft23;",
            ]
            .map(decl),
        );
        for k in 0..n {
            if k > 0 {
                // Re-read the accumulator (the lookup clobbered accum0 and xreg). Its integer part
                // is already masked, which the next mask makes no difference to.
                lines.extend(
                    [
                        "accum0 = 0 + coeff[2_POW_M23]*data[index_LO];",
                        "accum0 = accum0 + coeff[2_POW_P0]*data[index_HI];",
                        "xreg = coeff[mask];",
                    ]
                    .map(decl),
                );
            }
            lines.push(format!("accum0 = accum0 + coeff[phase_hi_out{}]*data[one];", k + 1));
            lines.push(format!("accum0 = accum0 + coeff[phase_lo_out{}]*data[2m23];", k + 1));
            lines.extend(
                [
                    "data[out_HI] = accum0_and_xreg;",
                    "yreg = data[out_HI];",
                    "data[out_LO] = accum0_shiftleft23;",
                ]
                .map(decl),
            );
            lookup(&mut lines, "out_LO", &format!("O{k}_out"));
        }
        let layout = (0..n).map(|k| format!("O{k}")).collect::<Vec<_>>().join(" ");
        Ok(Body { lines, layout })
    }

    fn coeff_values(&self) -> Vec<f64> {
        let inc = source::osc_increment(self.freq_hz);
        if self.outputs <= 1 {
            return vec![MASK, inc, self.level()];
        }
        let mut v = vec![inc, MASK, self.level()];
        for k in 0..self.outputs as usize {
            let (hi, lo) = self.phase_words(k);
            v.extend([hi, lo]);
        }
        v
    }

    fn structure_key(&self) -> String {
        format!("{CLASS} outputs={}", self.outputs)
    }

    fn controls(&self) -> Vec<NativeControl> {
        let mut c = vec![
            source::frequency("Frequency", 1000.0, vec![self.increment_index()]),
            source::level(vec![2]),
        ];
        if self.outputs >= 2 {
            for k in 0..self.outputs as usize {
                c.push(NativeControl {
                    label: format!("Phase {}", k + 1),
                    unit: None,
                    min: 0.0,
                    max: 360.0,
                    hard_min: 0.0,
                    hard_max: 360.0,
                    default: 0.0,
                    coeffs: vec![3 + 2 * k, 4 + 2 * k],
                });
            }
        }
        c
    }

    fn control_value(&self, k: usize) -> Option<f64> {
        match k {
            0 => Some(self.freq_hz),
            1 => Some(self.level_db),
            k if self.outputs >= 2 && k >= 2 && k - 2 < self.outputs as usize => Some(self.phase_deg(k - 2)),
            _ => None,
        }
    }

    fn set_control(&mut self, k: usize, value: f64) -> bool {
        match k {
            0 => self.freq_hz = value,
            1 => self.level_db = value,
            k if self.outputs >= 2 && k >= 2 && k - 2 < self.outputs as usize => {
                self.set_phase_deg(k - 2, value)
            }
            _ => return false,
        }
        true
    }

    /// Outputs (structural), On (tunable: the level word).
    fn settings(&self) -> Vec<NativeSetting> {
        vec![
            NativeSetting::structural(
                "Outputs",
                SettingKind::Count { min: 1, max: MAX_OUTPUTS as u32 },
                "Sines sharing the oscillator, each with its own phase.",
            ),
            NativeSetting::tunable(
                "On",
                SettingKind::Flag,
                "Output the signal (off: silence, a parameter write).",
                vec![2],
            ),
        ]
    }

    fn setting_value(&self, k: usize) -> Option<u32> {
        [self.outputs as u32, self.on as u32].get(k).copied()
    }

    fn set_setting(&mut self, k: usize, value: u32) -> bool {
        match k {
            0 => {
                self.outputs = value.clamp(1, MAX_OUTPUTS as u32) as u16;
                self.phases_deg.truncate(self.outputs as usize);
            }
            1 => self.on = value != 0,
            _ => return false,
        }
        true
    }

    fn sanitize(&mut self) {
        self.outputs = self.outputs.clamp(1, MAX_OUTPUTS);
        self.phases_deg.truncate(self.outputs as usize);
        let d = Sine::default();
        channels::finite(&mut self.freq_hz, d.freq_hz);
        channels::finite(&mut self.level_db, d.level_db);
        self.phases_deg.iter_mut().for_each(|p| channels::finite(p, 0.0));
    }

    /// `sin_lookupAlg1940` (its `ison` word holding the level), or `sin_lookupPhase` grown to N
    /// outputs with every `Gain_k` holding the level.
    fn reference(&self) -> Reference {
        let Ok(n) = self.check() else { return Reference::default() };
        let mut ic = Ic::new();
        if n == 1 {
            let id = ic.add(REF_SINGLE, self.coeff_values());
            return Reference { ic, inputs: Vec::new(), outputs: vec![PinRef { cell: id, pin: 1 }] };
        }
        let mut params = vec![source::osc_increment(self.freq_hz), MASK];
        for k in 0..n {
            let (hi, lo) = self.phase_words(k);
            params.extend([self.level(), hi, lo]);
        }
        let id = ic.add_repeated(REF_PHASE, params, n as u16);
        let outputs = (0..n)
            .map(|k| PinRef { cell: id, pin: crate::support::schematic_pin(REF_PHASE, n as u16, false, k) })
            .collect();
        Reference { ic, inputs: Vec::new(), outputs }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::source::FS;

    #[test]
    fn words_follow_sigmastudios_formulas() {
        let s = Sine { freq_hz: FS / 4.0, level_db: -6.0, ..Sine::default() };
        let v = s.coeff_values();
        assert_eq!(v[..2], [MASK, 0.5]);
        assert!((v[2] - 10f64.powf(-0.3)).abs() < 1e-12);
        let q = Sine::quadrature();
        // 90° = 64 table entries, no fraction.
        assert_eq!(q.phase_words(1), (64.0 / 8_388_608.0, 0.0));
        // -90° wraps to 270° = 192 entries; 1° = 0.711… entries (integer 0, fraction kept).
        let w = Sine { phases_deg: vec![-90.0, 1.0], ..q.clone() };
        assert_eq!(w.phase_words(0), (192.0 / 8_388_608.0, 0.0));
        let (hi, lo) = w.phase_words(1);
        assert_eq!(hi, 0.0);
        assert_eq!(lo * 8_388_608.0, (256.0 / 360.0 * 8_388_608.0f64).trunc());
    }
}
