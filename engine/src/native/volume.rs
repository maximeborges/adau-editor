//! `Native.Volume`: a clickless (RC-slewed) volume on N channels, with mute folded into the ramp.
//!
//! SigmaStudio's equivalent is `SWGain1940DBAlg` ("Gain (RC Slew)"). Its grown form already shares
//! one ramp between all channels: one `target` and one `step` coefficient, one ramp state, then
//! `coeff[yreg]*data[in]` per channel. A linked volume is that grown cell's code verbatim. An
//! unlinked volume is one ramp per channel, as N single `SWGain1940DBAlg` cells, but with a single
//! `step` coefficient where the N cells each carry their own (N + 1 parameter words instead of 2N).
//!
//! Mute is a tunable folded into the ramp target: muted, every target word is 0, so the volume
//! ramps down (and back up on unmute) along the same RC curve, with no extra cell and the same
//! program. SigmaStudio's slider can't reach 0 (its hard minimum is -100 dB), but the target word
//! can hold it, so the reference is still `SWGain1940DBAlg` alone, with its target written as 0.

use super::{channels, Body, NativeControl, NativeGen, NativeSetting, Reference, SettingKind};
use crate::schematic::{Ic, PinRef};
use serde::{Deserialize, Serialize};

/// Class name.
pub const CLASS: &str = "Native.Volume";

/// SigmaStudio's cell; its control formulas (`db_to_lin` target, `2^-step` slew) are reused.
const REFERENCE_CLASS: &str = "SWGain1940DBAlg";

/// SigmaStudio cells this block fully covers: the slider-controlled clickless gain. The external
/// control variant (`ExtSWGainDB`) takes its gain from a pin, which this block doesn't do.
pub(crate) const REPLACES: &[&str] = &[REFERENCE_CLASS];

/// Settings of a [`CLASS`] block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Volume {
    /// Channels (1..=[`super::gain::MAX_CHANNELS`]). Structural.
    pub channels: u16,
    /// Volume in dB of every channel when linked; the fallback for channels without their own
    /// entry in `channel_gains_db` when not. Tunable.
    pub gain_db: f64,
    /// One ramp for every channel (`true`) or one per channel. Structural.
    pub linked: bool,
    /// Per-channel volumes in dB when not linked (channel 1 first). Tunable.
    pub channel_gains_db: Vec<f64>,
    /// SigmaStudio's slew index (1..=23): each sample the gain moves by `2^-step` of the remaining
    /// distance (time constant ≈ `2^step` samples). Tunable.
    pub slew_step: f64,
    /// Ramp every channel to silence. Tunable.
    pub muted: bool,
}

impl Default for Volume {
    fn default() -> Volume {
        Volume {
            channels: 1,
            gain_db: 0.0,
            linked: true,
            channel_gains_db: Vec::new(),
            slew_step: 12.0,
            muted: false,
        }
    }
}

impl Volume {
    /// The volume in dB of channel `ch` (0-based), mute aside.
    pub fn channel_gain_db(&self, ch: usize) -> f64 {
        if self.linked {
            self.gain_db
        } else {
            self.channel_gains_db.get(ch).copied().unwrap_or(self.gain_db)
        }
    }

    /// Ramps (target coefficients): 1 when linked, else one per channel.
    fn ramps(&self) -> usize {
        if self.linked {
            1
        } else {
            self.channels as usize
        }
    }

    /// Ramp `r`'s name suffix: none when linked, `_ch{n}` (1-based) per channel.
    fn suffix(&self, r: usize) -> String {
        if self.linked {
            String::new()
        } else {
            format!("_ch{}", r + 1)
        }
    }

    /// Ramp `r`'s (target, step) words, by `SWGain1940DBAlg`'s own control formulas; muted, the
    /// target is 0.
    fn words(&self, r: usize) -> [f64; 2] {
        let p = channels::sigma_values(REFERENCE_CLASS, &[self.channel_gain_db(r), self.slew_step], 2);
        [if self.muted { 0.0 } else { p[0] }, p[1]]
    }
}

/// One ramp, `SWGain1940DBAlg`'s code verbatim: a double-precision one-pole step of
/// `currentvalue` towards `target` (low word kept in `currentvalue_lo`), left in `yreg` for the
/// channel MACs that follow. Returns (declarations, process lines).
fn ramp(s: &str) -> (Vec<String>, Vec<String>) {
    let decls = vec![
        "#set_shiftreg_len 2".to_string(),
        format!("#define_data currentvalue_zm1{s} auto"),
        format!("#define_data currentvalue{s} auto"),
        "#end_set_shiftreg".to_string(),
        format!("#define_data currentvalue_zm1_lo{s} auto"),
        format!("#define_data currentvalue_lo{s} auto"),
        format!("#define_data dif{s} auto"),
    ];
    let code = vec![
        format!("accum0 = 0 + coeff[target{s}]*data[ONE];"),
        format!("accum0 = accum0 - coeff[2_POW_P0]*data[currentvalue_zm1{s}];"),
        format!("data[dif{s}] = accum0;"),
        format!("accum0 = 0 + coeff[2_POW_P0]*data[currentvalue_zm1_lo{s}];"),
        format!("accum0 = accum0_shiftright23 + coeff[2_POW_P0]*data[currentvalue_zm1{s}];"),
        format!("accum0 = accum0 + coeff[step]*data[dif{s}];"),
        format!("data[currentvalue{s}] = accum0;"),
        format!("yreg = data[currentvalue{s}];"),
        format!("data[currentvalue_lo{s}] = accum0_shiftleft23;"),
    ];
    (decls, code)
}

/// Channel `ch`'s gain stage: the ramp value (in `yreg`) times the input.
fn apply(ch: usize) -> [String; 2] {
    [format!("accum0 = 0 + coeff[yreg]*data[I{ch}_in];"), format!("data[O{ch}_out] = accum0;")]
}

impl NativeGen for Volume {
    fn class(&self) -> &'static str {
        CLASS
    }

    fn pins(&self) -> (Vec<String>, Vec<String>) {
        channels::pin_labels(self.channels)
    }

    fn body(&self) -> Result<Body, String> {
        let n = channels::check(CLASS, self.channels)?;
        let mut lines: Vec<String> = (0..self.ramps())
            .map(|r| format!("#define_spi_coeff target{} @auto_coeff", self.suffix(r)))
            .collect();
        lines.push("#define_spi_coeff step @auto_coeff".into());
        let mut code = Vec::new();
        if self.linked {
            // The grown cell: every pin, then one ramp, then one MAC per channel.
            for ch in 0..n {
                lines.push(format!("#define_data I{ch}_in auto"));
                lines.push(format!("#define_data O{ch}_out auto"));
            }
            let (decls, ramp_code) = ramp("");
            lines.extend(decls);
            code.extend(ramp_code);
            (0..n).for_each(|ch| code.extend(apply(ch)));
        } else {
            // N single cells: per channel its pins, its ramp, its MAC (the same data words in the
            // same order as the reference cells).
            for ch in 0..n {
                lines.push(format!("#define_data I{ch}_in auto"));
                lines.push(format!("#define_data O{ch}_out auto"));
                let (decls, ramp_code) = ramp(&self.suffix(ch));
                lines.extend(decls);
                code.extend(ramp_code);
                code.extend(apply(ch));
            }
        }
        lines.extend(code);
        Ok(Body { lines, layout: channels::layout(n) })
    }

    fn coeff_values(&self) -> Vec<f64> {
        let mut v: Vec<f64> = (0..self.ramps()).map(|r| self.words(r)[0]).collect();
        v.push(self.words(0)[1]);
        v
    }

    fn structure_key(&self) -> String {
        format!("{CLASS} channels={} linked={}", self.channels, self.linked)
    }

    /// Volume (one, or one per channel), then Slew. Mute is a tunable flag setting.
    fn controls(&self) -> Vec<NativeControl> {
        let r = self.ramps();
        let mut c: Vec<NativeControl> = (0..r)
            .map(|k| {
                let label =
                    if self.linked { "Volume".into() } else { channels::label("Volume", self.channels, k) };
                channels::control_like(REFERENCE_CLASS, 0, label, vec![k])
            })
            .collect();
        c.push(channels::control_like(REFERENCE_CLASS, 1, "Slew".into(), vec![r]));
        c
    }

    fn control_value(&self, k: usize) -> Option<f64> {
        let r = self.ramps();
        match k {
            k if k < r => Some(self.channel_gain_db(k)),
            k if k == r => Some(self.slew_step),
            _ => None,
        }
    }

    fn set_control(&mut self, k: usize, value: f64) -> bool {
        let r = self.ramps();
        if k < r {
            if self.linked {
                self.gain_db = value;
            } else {
                if self.channel_gains_db.len() <= k {
                    let fill = self.gain_db;
                    self.channel_gains_db.resize(k + 1, fill);
                }
                self.channel_gains_db[k] = value;
            }
        } else if k == r {
            self.slew_step = value;
        } else {
            return false;
        }
        true
    }

    /// Channels, Linked (structural), Muted (tunable: every target word).
    fn settings(&self) -> Vec<NativeSetting> {
        vec![
            NativeSetting::channels(channels::MAX_CHANNELS),
            NativeSetting::structural(
                "Linked",
                SettingKind::Flag,
                "One volume and one ramp for every channel, or one per channel (one parameter word \
                 each, the slew shared).",
            ),
            NativeSetting::tunable(
                "Muted",
                SettingKind::Flag,
                "Ramp every channel to silence (and back to its volume when unticked).",
                (0..self.ramps()).collect(),
            ),
        ]
    }

    fn setting_value(&self, k: usize) -> Option<u32> {
        [self.channels as u32, self.linked as u32, self.muted as u32].get(k).copied()
    }

    fn set_setting(&mut self, k: usize, value: u32) -> bool {
        match k {
            0 => {
                self.channels = channels::clamp(value);
                self.channel_gains_db.truncate(self.channels as usize);
            }
            1 => {
                let linked = value != 0;
                if linked != self.linked {
                    // Each channel starts from the volume it had: unlinking spreads the shared
                    // volume, linking keeps channel 1's.
                    if linked {
                        self.gain_db = self.channel_gain_db(0);
                        self.channel_gains_db.clear();
                    } else {
                        self.channel_gains_db = vec![self.gain_db; self.channels as usize];
                    }
                    self.linked = linked;
                }
            }
            2 => self.muted = value != 0,
            _ => return false,
        }
        true
    }

    fn sanitize(&mut self) {
        self.channels = channels::clamp(self.channels as u32);
        self.channel_gains_db.truncate(self.channels as usize);
        let d = Volume::default();
        channels::finite(&mut self.gain_db, d.gain_db);
        channels::finite(&mut self.slew_step, d.slew_step);
        self.channel_gains_db.iter_mut().for_each(|g| channels::finite(g, d.gain_db));
    }

    /// Linked: one grown `SWGain1940DBAlg` (pins `P2k+1` in, `P2k+2` out per channel). Unlinked:
    /// one single-channel `SWGain1940DBAlg` per channel.
    fn reference(&self) -> Reference {
        let n = self.channels as usize;
        let mut ic = Ic::new();
        let mut r = Reference::default();
        if self.linked {
            let id = ic.add_repeated(REFERENCE_CLASS, self.words(0).to_vec(), self.channels);
            for ch in 0..n as u16 {
                r.inputs.push(vec![PinRef { cell: id, pin: 2 * ch + 1 }]);
                r.outputs.push(PinRef { cell: id, pin: 2 * ch + 2 });
            }
        } else {
            for ch in 0..n {
                let id = ic.add(REFERENCE_CLASS, self.words(ch).to_vec());
                r.inputs.push(vec![PinRef { cell: id, pin: 1 }]);
                r.outputs.push(PinRef { cell: id, pin: 2 });
            }
        }
        r.ic = ic;
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linked_body_is_the_grown_cell() {
        let v = Volume { channels: 2, ..Volume::default() };
        let b = v.body().unwrap();
        assert_eq!(b.layout, "I0 I1 O0 O1");
        let grown = crate::catalog::grown_body(REFERENCE_CLASS, 2).unwrap();
        // Same lines once SigmaStudio's `@inst` placeholders and START_CELL are dropped and the
        // coefficients declared first.
        let mut theirs: Vec<String> = grown
            .text
            .lines()
            .map(|l| l.trim().replace("_@inst", ""))
            .filter(|l| !l.is_empty() && l != "START_CELL")
            .collect();
        let coeffs: Vec<String> =
            theirs.iter().filter(|l| l.starts_with("#define_spi_coeff")).cloned().collect();
        theirs.retain(|l| !l.starts_with("#define_spi_coeff"));
        let theirs: Vec<String> = coeffs.into_iter().chain(theirs).collect();
        assert_eq!(b.lines, theirs);
    }

    #[test]
    fn mute_folds_into_the_targets() {
        let mut v = Volume { channels: 3, linked: false, gain_db: -6.0, ..Volume::default() };
        assert_eq!(v.coeff_values().len(), 4, "3 targets + one shared step");
        assert_eq!(v.coeff_values()[3], 2f64.powi(-12));
        let key = v.structure_key();
        assert!(v.set_setting(2, 1) && v.muted);
        assert_eq!(&v.coeff_values()[..3], [0.0; 3]);
        assert!(v.set_control(3, 8.0) && v.set_control(1, -20.0) && !v.set_control(4, 0.0));
        assert_eq!(v.structure_key(), key);
        assert_eq!(v.control_value(3), Some(8.0));
        assert_eq!(v.settings()[2].coeffs, [0, 1, 2]);
        assert!(v.set_setting(1, 1) && v.linked && v.gain_db == -6.0, "linking keeps channel 1's volume");
    }
}
