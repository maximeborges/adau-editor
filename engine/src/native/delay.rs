//! `Native.Delay`: a whole-sample delay on N channels, write-first, so a delay of 0 is a wire.
//!
//! SigmaStudio's equivalent is `MultCtrlDelGrowAlg` (grown: one delay word shared by every channel)
//! or one single-channel `MultCtrlDelGrowAlg` per channel (one delay word each). That cell reads its
//! line and then stores the input at `buff + Delay`, so a Delay of 0 reads a stale word of the
//! circular data RAM instead of this sample's input (`crate::delay::delay_body`).
//!
//! The generator stores first and reads second, with the line turned round: each channel stores
//! its input at the **head** of its line (`line + max_delay`, a fixed address) and reads at
//! `line + xreg`, where `xreg` holds the read **offset** `max_delay − delay`. Data RAM is circular
//! (a word written at address `a` is at `a − d` d samples later), so the read sees the input from
//! `delay` samples ago, and this sample's input at a delay of 0. Turning the line round moves the
//! `xreg`-indexed access from the store to the read, which comes after the store anyway, so the
//! `xreg` load gets its spacing from useful instructions instead of NOPs (see [`XREG_GAP`]).
//! Delays 1..=max are sample-for-sample SigmaStudio's; the data RAM is the reference's
//! (`max_delay + 1` words per channel).
//!
//! The delay is a tunable (a parameter write, safeload-able at any line length); `max_delay`, the
//! channel count and `linked` are structural.

use super::{channels, Body, NativeControl, NativeGen, NativeSetting, Reference, SettingKind};
use crate::schematic::{Ic, PinRef};
use serde::{Deserialize, Serialize};

/// Class name.
pub const CLASS: &str = "Native.Delay";

/// SigmaStudio's whole-sample delay cell (grown: one shared delay; single: one per channel).
const REFERENCE_CLASS: &str = "MultCtrlDelGrowAlg";

/// SigmaStudio cells this block fully covers.
pub(crate) const REPLACES: &[&str] = &[REFERENCE_CLASS];

/// Words kept between an `xreg = coeff[…]` load and the first `data[… + xreg]` access. SigmaStudio's
/// pipeline rule only asks for one ([`crate::hazard::Rule::XregLoadThenOffset`]), but its
/// `MultCtrlDelGrowAlg` always leaves three there, and that spacing is what has run on hardware;
/// kept until the hardware test plan (docs/HARDWARE-TEST-PLAN.md §9) confirms the rule's distance.
pub const XREG_GAP: usize = 3;

/// Line length of a freshly placed block, in samples (5 ms at 48 kHz, 1.7 m of air; 8 channels
/// still fit in data RAM).
pub const DEFAULT_MAX_DELAY: u32 = 240;

/// Speed of sound used to express a delay as a distance (m/s, air at about 20 °C).
pub const SPEED_OF_SOUND: f64 = 343.0;

/// Settings of a [`CLASS`] block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Delay {
    /// Channels (1..=[`super::gain::MAX_CHANNELS`]). Structural.
    pub channels: u16,
    /// Line length in samples per channel: the longest delay, and `max_delay + 1` words of data RAM
    /// per channel (`channels · (max_delay + 1)` ≤ 2048). Structural (≥ 1).
    pub max_delay: u32,
    /// One delay for every channel (`true`, one coefficient) or one per channel. Structural.
    pub linked: bool,
    /// Delay in samples of every channel when linked; the fallback for channels without their own
    /// entry in `channel_delays` when not. Tunable; above `max_delay` it plays as `max_delay`.
    pub delay: u32,
    /// Per-channel delays in samples when not linked (channel 1 first). Tunable.
    pub channel_delays: Vec<u32>,
}

impl Default for Delay {
    fn default() -> Delay {
        Delay {
            channels: 1,
            max_delay: DEFAULT_MAX_DELAY,
            linked: true,
            delay: 0,
            channel_delays: Vec::new(),
        }
    }
}

/// Samples for a delay of `ms` milliseconds at `fs` Hz, rounded up as SigmaStudio's delay cells
/// convert their ms field (`ceil(ms · fs / 1000)`).
pub fn samples_for_ms(ms: f64, fs: f64) -> u32 {
    (ms * fs / 1000.0).ceil().max(0.0) as u32
}

/// Samples for a path difference of `metres` at `fs` Hz ([`SPEED_OF_SOUND`]), rounded up.
pub fn samples_for_metres(metres: f64, fs: f64) -> u32 {
    samples_for_ms(metres / SPEED_OF_SOUND * 1000.0, fs)
}

/// A 28.0 integer word in the 5.23 parameter domain (`n · 2^-23`, written back as exactly `n`).
fn int_word(n: u32) -> f64 {
    f64::from(n) / 8_388_608.0
}

impl Delay {
    /// The delay in samples of channel `ch` (0-based) as set, before clamping to `max_delay`.
    pub fn channel_delay(&self, ch: usize) -> u32 {
        if self.linked {
            self.delay
        } else {
            self.channel_delays.get(ch).copied().unwrap_or(self.delay)
        }
    }

    /// The delay channel `ch` plays: [`Delay::channel_delay`] clamped to `max_delay`.
    pub fn effective_delay(&self, ch: usize) -> u32 {
        self.channel_delay(ch).min(self.max_delay)
    }

    /// Coefficients the body declares: 1 when linked, else one per channel.
    fn coeff_count(&self) -> usize {
        if self.linked {
            1
        } else {
            self.channels as usize
        }
    }

    /// Coefficient `k`'s name: `offset` when linked, `offset_ch{n}` (1-based) per channel.
    fn coeff_name(&self, k: usize) -> String {
        if self.linked {
            "offset".to_string()
        } else {
            format!("offset_ch{}", k + 1)
        }
    }

    /// The longest line `channels` lines of `max_delay + 1` words fit in data RAM with.
    pub fn longest_line(channels: u16) -> u32 {
        crate::asm::DATA_RAM_SIZE as u32 / u32::from(channels.max(1)) - 1
    }

    /// The structural settings, checked: (channels, max_delay).
    fn checked(&self) -> Result<(usize, u32), String> {
        let n = channels::check(CLASS, self.channels)?;
        let words = n as u64 * (u64::from(self.max_delay) + 1);
        if self.max_delay == 0 {
            return Err(format!("{CLASS}: max delay must be at least 1 sample"));
        }
        if words > u64::from(crate::asm::DATA_RAM_SIZE) {
            return Err(format!(
                "{CLASS}: {n} lines of {} samples need {words} words of data RAM; the ADAU1701 has {}",
                self.max_delay,
                crate::asm::DATA_RAM_SIZE
            ));
        }
        Ok((n, self.max_delay))
    }
}

/// `accum0 = in; data[head] = accum0;` for channel `ch`.
fn store(ch: usize) -> [String; 2] {
    [format!("accum0 = 0 + coeff[2_POW_P0]*data[I{ch}_in];"), format!("data[head{ch}] = accum0;")]
}

/// The read of channel `ch` at `line + xreg` (the output store is separate, see [`output`]).
fn read(ch: usize) -> String {
    format!("accum0 = 0 + coeff[2_POW_P0]*data[line{ch} + xreg];")
}

fn output(ch: usize) -> String {
    format!("data[O{ch}_out] = accum0;")
}

impl NativeGen for Delay {
    fn class(&self) -> &'static str {
        CLASS
    }

    fn pins(&self) -> (Vec<String>, Vec<String>) {
        channels::pin_labels(self.channels)
    }

    fn body(&self) -> Result<Body, String> {
        let (n, max) = self.checked()?;
        let mut l: Vec<String> = (0..self.coeff_count())
            .map(|k| format!("#define_spi_coeff {} @auto_coeff", self.coeff_name(k)))
            .collect();
        // Per channel as the reference declares it (in, out, then the line), so the data words
        // match: `line` .. `head` = `line + max` is the reference's `buff` + `#auto = auto + max`.
        for ch in 0..n {
            l.push(format!("#define_data I{ch}_in auto"));
            l.push(format!("#define_data O{ch}_out auto"));
            l.push(format!("#define_data line{ch} auto"));
            if max > 1 {
                l.push(format!("#auto = auto + {}", max - 1));
            }
            l.push(format!("#define_data head{ch} auto"));
        }
        if self.linked {
            // One `xreg` load; the stores of the first channels fill its gap, and every channel
            // still stores before it reads.
            l.push(format!("xreg = coeff[{}];", self.coeff_name(0)));
            let (mut gap, mut stored) = (0, 0);
            while gap < XREG_GAP {
                if stored < n {
                    l.extend(store(stored));
                    stored += 1;
                    gap += 2;
                } else {
                    l.push("nop;".into());
                    gap += 1;
                }
            }
            for ch in 0..n {
                if stored <= ch {
                    l.extend(store(ch));
                    stored += 1;
                }
                l.push(read(ch));
                l.push(output(ch));
            }
        } else {
            // One `xreg` load per channel; the previous channel's output store and this channel's
            // input store fill the gap (the first channel has no previous one: one NOP).
            for ch in 0..n {
                l.push(format!("xreg = coeff[{}];", self.coeff_name(ch)));
                let mut gap = 0;
                if ch > 0 {
                    l.push(output(ch - 1));
                    gap += 1;
                }
                l.extend(store(ch));
                gap += 2;
                while gap < XREG_GAP {
                    l.push("nop;".into());
                    gap += 1;
                }
                l.push(read(ch));
            }
            l.push(output(n - 1));
        }
        Ok(Body { lines: l, layout: channels::layout(n) })
    }

    fn coeff_values(&self) -> Vec<f64> {
        (0..self.coeff_count()).map(|k| int_word(self.max_delay - self.effective_delay(k))).collect()
    }

    fn structure_key(&self) -> String {
        format!("{CLASS} channels={} max_delay={} linked={}", self.channels, self.max_delay, self.linked)
    }

    fn controls(&self) -> Vec<NativeControl> {
        let max = f64::from(self.max_delay);
        let control = |label: String, coeff: usize| NativeControl {
            label,
            unit: Some("samples"),
            min: 0.0,
            max,
            hard_min: 0.0,
            hard_max: max,
            default: 0.0,
            coeffs: vec![coeff],
        };
        if self.linked {
            vec![control("Delay".into(), 0)]
        } else {
            (0..self.channels as usize)
                .map(|ch| control(channels::label("Delay", self.channels, ch), ch))
                .collect()
        }
    }

    fn control_value(&self, k: usize) -> Option<f64> {
        (k < self.coeff_count()).then(|| f64::from(self.channel_delay(k)))
    }

    fn set_control(&mut self, k: usize, value: f64) -> bool {
        if k >= self.coeff_count() {
            return false;
        }
        let d = value.round().clamp(0.0, f64::from(self.max_delay)) as u32;
        if self.linked {
            self.delay = d;
        } else {
            if self.channel_delays.len() <= k {
                let fill = self.delay;
                self.channel_delays.resize(k + 1, fill);
            }
            self.channel_delays[k] = d;
        }
        true
    }

    /// Channels, Max delay, Linked: all structural (the delays themselves are controls).
    fn settings(&self) -> Vec<NativeSetting> {
        vec![
            NativeSetting::channels(channels::MAX_CHANNELS),
            NativeSetting::structural(
                "Max delay (samples)",
                SettingKind::Count { min: 1, max: Delay::longest_line(self.channels) },
                "The longest delay: each channel takes this many words of data RAM, plus one.",
            ),
            NativeSetting::structural(
                "Linked",
                SettingKind::Flag,
                "One delay for every channel (one parameter word), or one delay per channel.",
            ),
        ]
    }

    fn setting_value(&self, k: usize) -> Option<u32> {
        [self.channels as u32, self.max_delay, self.linked as u32].get(k).copied()
    }

    fn set_setting(&mut self, k: usize, value: u32) -> bool {
        match k {
            0 => {
                self.channels = channels::clamp(value);
                self.channel_delays.truncate(self.channels as usize);
                // More lines may need shorter ones to fit in data RAM.
                self.max_delay = self.max_delay.min(Delay::longest_line(self.channels));
            }
            1 => self.max_delay = value.clamp(1, Delay::longest_line(self.channels)),
            2 => {
                let linked = value != 0;
                if linked != self.linked {
                    // Each channel starts from the delay it had: unlinking spreads the shared
                    // delay, linking keeps channel 1's.
                    if linked {
                        self.delay = self.channel_delay(0);
                        self.channel_delays.clear();
                    } else {
                        self.channel_delays = vec![self.delay; self.channels as usize];
                    }
                    self.linked = linked;
                }
            }
            _ => return false,
        }
        true
    }

    /// Channels and the line length clamped to fit, delays clamped to the line.
    fn sanitize(&mut self) {
        self.channels = channels::clamp(self.channels as u32);
        self.max_delay = self.max_delay.clamp(1, Delay::longest_line(self.channels));
        self.channel_delays.truncate(self.channels as usize);
        let max = self.max_delay;
        self.delay = self.delay.min(max);
        self.channel_delays.iter_mut().for_each(|d| *d = (*d).min(max));
    }

    fn reference(&self) -> Reference {
        let n = self.channels;
        let mut ic = Ic::new();
        let mut r = Reference::default();
        // SigmaStudio's delay word is the delay itself (`delay_samples`, 28.0).
        let word = |ch: usize| int_word(self.effective_delay(ch));
        let mut place = |ic: &mut Ic, units: u16, ch: usize| {
            let id = if units > 1 {
                ic.add_repeated(REFERENCE_CLASS, vec![word(ch)], units)
            } else {
                ic.add(REFERENCE_CLASS, vec![word(ch)])
            };
            ic.cells.iter_mut().find(|c| c.id == id).unwrap().max_delay = Some(self.max_delay);
            // MultCtrlDelGrowAlg: channel k is P2k+1 in, P2k+2 out.
            for k in 0..units {
                r.inputs.push(vec![PinRef { cell: id, pin: 2 * k + 1 }]);
                r.outputs.push(PinRef { cell: id, pin: 2 * k + 2 });
            }
        };
        if self.linked {
            place(&mut ic, n, 0);
        } else {
            for ch in 0..n as usize {
                place(&mut ic, 1, ch);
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
    fn linked_body_shares_one_xreg_load() {
        let d = Delay { channels: 2, max_delay: 3, ..Delay::default() };
        let b = d.body().unwrap();
        assert_eq!(b.layout, "I0 I1 O0 O1");
        assert_eq!(
            b.lines,
            [
                "#define_spi_coeff offset @auto_coeff",
                "#define_data I0_in auto",
                "#define_data O0_out auto",
                "#define_data line0 auto",
                "#auto = auto + 2",
                "#define_data head0 auto",
                "#define_data I1_in auto",
                "#define_data O1_out auto",
                "#define_data line1 auto",
                "#auto = auto + 2",
                "#define_data head1 auto",
                "xreg = coeff[offset];",
                "accum0 = 0 + coeff[2_POW_P0]*data[I0_in];",
                "data[head0] = accum0;",
                "accum0 = 0 + coeff[2_POW_P0]*data[I1_in];",
                "data[head1] = accum0;",
                "accum0 = 0 + coeff[2_POW_P0]*data[line0 + xreg];",
                "data[O0_out] = accum0;",
                "accum0 = 0 + coeff[2_POW_P0]*data[line1 + xreg];",
                "data[O1_out] = accum0;",
            ]
        );
    }

    #[test]
    fn per_channel_body_fills_the_gap_with_stores() {
        let d = Delay { channels: 2, max_delay: 1, linked: false, ..Delay::default() };
        let b = d.body().unwrap();
        let code: Vec<&str> = b.lines.iter().map(|s| s.as_str()).filter(|s| !s.starts_with('#')).collect();
        assert_eq!(
            code,
            [
                "xreg = coeff[offset_ch1];",
                "accum0 = 0 + coeff[2_POW_P0]*data[I0_in];",
                "data[head0] = accum0;",
                "nop;",
                "accum0 = 0 + coeff[2_POW_P0]*data[line0 + xreg];",
                "xreg = coeff[offset_ch2];",
                "data[O0_out] = accum0;",
                "accum0 = 0 + coeff[2_POW_P0]*data[I1_in];",
                "data[head1] = accum0;",
                "accum0 = 0 + coeff[2_POW_P0]*data[line1 + xreg];",
                "data[O1_out] = accum0;",
            ]
        );
        assert!(!b.lines.iter().any(|l| l.starts_with("#auto")), "a 1-sample line is line + head");
    }

    #[test]
    fn structural_limits() {
        assert!(Delay { max_delay: 0, ..Delay::default() }.body().is_err());
        assert!(Delay { channels: 0, ..Delay::default() }.body().is_err());
        assert!(Delay { channels: 9, ..Delay::default() }.body().is_err());
        assert!(Delay { channels: 1, max_delay: 2047, ..Delay::default() }.body().is_ok());
        assert!(Delay { channels: 1, max_delay: 2048, ..Delay::default() }.body().is_err());
        assert!(Delay { channels: 8, max_delay: 255, ..Delay::default() }.body().is_ok());
        assert!(Delay { channels: 8, max_delay: 256, ..Delay::default() }.body().is_err());
        assert!(Delay { channels: 8, max_delay: u32::MAX, ..Delay::default() }.body().is_err());
    }

    #[test]
    fn controls_set_tunables_only() {
        let mut d = Delay { channels: 3, max_delay: 100, linked: false, delay: 7, ..Delay::default() };
        assert_eq!(d.controls().len(), 3);
        assert_eq!(d.controls()[2].label, "Delay 3");
        assert_eq!(d.control_value(2), Some(7.0));
        let key = d.structure_key();
        assert!(d.set_control(1, 12.4));
        assert_eq!(d.channel_delays, [7, 12]);
        assert!(d.set_control(0, 1e9), "clamped to the line");
        assert_eq!(d.channel_delays[0], 100);
        assert!(!d.set_control(3, 0.0));
        assert_eq!(d.structure_key(), key);
        assert_eq!(d.coeff_values(), [int_word(0), int_word(88), int_word(93)]);
        // A delay above the line (an edited file) plays as the longest delay.
        let over = Delay { max_delay: 4, delay: 9, ..Delay::default() };
        assert_eq!((over.effective_delay(0), over.coeff_values()), (4, vec![0.0]));
    }

    #[test]
    fn unit_conversions_round_up() {
        assert_eq!(samples_for_ms(1.0, 48_000.0), 48);
        assert_eq!(samples_for_ms(0.01, 48_000.0), 1);
        assert_eq!(samples_for_ms(0.0, 48_000.0), 0);
        assert_eq!(samples_for_metres(SPEED_OF_SOUND, 48_000.0), 48_000);
    }
}
