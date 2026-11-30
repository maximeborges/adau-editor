//! `Native.Gain`: a gain on N channels, with one shared coefficient (linked) or one per channel.
//!
//! SigmaStudio's equivalent is one `Gain1940AlgNS` ("Gain (no slew)") per channel, each with its
//! own coefficient. Per channel the body is that cell's code verbatim
//! (`accum0 = 0 + coeff[g]*data[in]; data[out] = accum0; nop;`), NOP included, until the hazard
//! checker says which NOPs can go. A linked gain reads one coefficient from every channel, so it
//! takes one parameter word instead of N; an unlinked one compiles to exactly the reference's
//! program.

use super::{Body, NativeControl, NativeGen, NativeSetting, Reference, SettingKind};
use crate::schematic::{Ic, PinRef};
use serde::{Deserialize, Serialize};

/// Class name.
pub const CLASS: &str = "Native.Gain";

/// Most channels one block takes.
pub const MAX_CHANNELS: u16 = 8;

/// SigmaStudio's cell for one channel; its gain control and encoding are reused verbatim.
const REFERENCE_CLASS: &str = "Gain1940AlgNS";

/// SigmaStudio cells this block fully covers: only the plain gain. The slewed gains
/// (`SWGain1940DBAlg`, `ExtSWGainDB`) ramp towards their target and the external-control one
/// takes its gain from a pin, which this block doesn't do.
pub(crate) const REPLACES: &[&str] = &[REFERENCE_CLASS];

/// Settings of a [`CLASS`] block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Gain {
    /// Channels (1..=[`MAX_CHANNELS`]). Structural.
    pub channels: u16,
    /// Gain in dB of every channel when linked; the fallback for channels without their own entry
    /// in `channel_gains_db` when not. Tunable.
    pub gain_db: f64,
    /// One coefficient for all channels (`true`) or one per channel. Structural.
    pub linked: bool,
    /// Per-channel gains in dB when not linked (channel 1 first). Tunable.
    pub channel_gains_db: Vec<f64>,
}

impl Default for Gain {
    fn default() -> Gain {
        Gain { channels: 1, gain_db: 0.0, linked: true, channel_gains_db: Vec::new() }
    }
}

impl Gain {
    /// The gain in dB of channel `ch` (0-based).
    pub fn channel_gain_db(&self, ch: usize) -> f64 {
        if self.linked {
            self.gain_db
        } else {
            self.channel_gains_db.get(ch).copied().unwrap_or(self.gain_db)
        }
    }

    /// Coefficients the body declares: 1 when linked, else one per channel.
    fn coeff_count(&self) -> usize {
        if self.linked {
            1
        } else {
            self.channels as usize
        }
    }

    /// The coefficient's base name: `gain` when linked, `gain_ch{n}` (1-based) per channel.
    fn coeff_name(&self, k: usize) -> String {
        if self.linked {
            "gain".to_string()
        } else {
            format!("gain_ch{}", k + 1)
        }
    }

    /// Channel `ch`'s coefficient index.
    fn coeff_of(&self, ch: usize) -> usize {
        if self.linked {
            0
        } else {
            ch
        }
    }
}

/// The 5.23 value of a `db` gain, as SigmaStudio's `Gain1940AlgNS` slider writes it (`db_to_lin`,
/// clamped just under +24.08 dB): the formula is the reference cell's own.
pub(crate) fn linear(db: f64) -> f64 {
    let mut p = [0.0];
    let ctx = crate::params::Ctx::new(crate::filter::FS_DEFAULT, 1);
    crate::params::apply(REFERENCE_CLASS, &[db], ctx, &mut p);
    p[0]
}

impl NativeGen for Gain {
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
        let mut lines: Vec<String> = (0..self.coeff_count())
            .map(|k| format!("#define_spi_coeff {} @auto_coeff", self.coeff_name(k)))
            .collect();
        // Each channel's pins are declared in-then-out, channel by channel, as N reference cells
        // declare them, so an unlinked gain allocates exactly the reference's data words.
        for ch in 0..n {
            lines.push(format!("#define_data I{ch}_in auto"));
            lines.push(format!("#define_data O{ch}_out auto"));
        }
        for ch in 0..n {
            let g = self.coeff_name(self.coeff_of(ch));
            lines.push(format!("accum0 = 0 + coeff[{g}]*data[I{ch}_in];"));
            lines.push(format!("data[O{ch}_out] = accum0;"));
            lines.push("nop;".into());
        }
        let layout =
            (0..n).map(|c| format!("I{c}")).chain((0..n).map(|c| format!("O{c}"))).collect::<Vec<_>>();
        Ok(Body { lines, layout: layout.join(" ") })
    }

    fn coeff_values(&self) -> Vec<f64> {
        if self.linked {
            vec![linear(self.gain_db)]
        } else {
            (0..self.channels as usize).map(|ch| linear(self.channel_gain_db(ch))).collect()
        }
    }

    fn structure_key(&self) -> String {
        format!("{CLASS} channels={} linked={}", self.channels, self.linked)
    }

    fn controls(&self) -> Vec<NativeControl> {
        let base = &crate::params::controls(REFERENCE_CLASS)[0];
        let control = |label: String, coeff: usize| NativeControl {
            label,
            unit: Some("dB"),
            min: base.min,
            max: base.max,
            hard_min: base.hard_min,
            hard_max: base.hard_max,
            default: base.default,
            coeffs: vec![coeff],
        };
        if self.linked || self.channels <= 1 {
            vec![control("Gain".into(), 0)]
        } else {
            (0..self.channels as usize).map(|ch| control(format!("Gain {}", ch + 1), ch)).collect()
        }
    }

    fn control_value(&self, k: usize) -> Option<f64> {
        (k < self.coeff_count()).then(|| self.channel_gain_db(k))
    }

    fn set_control(&mut self, k: usize, value: f64) -> bool {
        if k >= self.coeff_count() {
            return false;
        }
        if self.linked {
            self.gain_db = value;
        } else {
            if self.channel_gains_db.len() <= k {
                let fill = self.gain_db;
                self.channel_gains_db.resize(k + 1, fill);
            }
            self.channel_gains_db[k] = value;
        }
        true
    }

    fn settings(&self) -> Vec<NativeSetting> {
        vec![
            NativeSetting::channels(MAX_CHANNELS),
            NativeSetting::structural(
                "Linked",
                SettingKind::Flag,
                "One gain for every channel (one parameter word), or one gain per channel.",
            ),
        ]
    }

    fn setting_value(&self, k: usize) -> Option<u32> {
        match k {
            0 => Some(self.channels as u32),
            1 => Some(self.linked as u32),
            _ => None,
        }
    }

    fn set_setting(&mut self, k: usize, value: u32) -> bool {
        match k {
            0 => {
                self.channels = value.clamp(1, MAX_CHANNELS as u32) as u16;
                self.channel_gains_db.truncate(self.channels as usize);
            }
            1 => {
                let linked = value != 0;
                if linked == self.linked {
                    return true;
                }
                // Each channel starts from the gain it had: unlinking spreads the shared gain,
                // linking keeps channel 1's.
                if linked {
                    self.gain_db = self.channel_gain_db(0);
                    self.channel_gains_db.clear();
                } else {
                    self.channel_gains_db = vec![self.gain_db; self.channels as usize];
                }
                self.linked = linked;
            }
            _ => return false,
        }
        true
    }

    fn sanitize(&mut self) {
        self.channels = self.channels.clamp(1, MAX_CHANNELS);
        self.channel_gains_db.truncate(self.channels as usize);
        let default = Gain::default().gain_db;
        for g in std::iter::once(&mut self.gain_db).chain(self.channel_gains_db.iter_mut()) {
            if !g.is_finite() {
                *g = default;
            }
        }
    }

    fn reference(&self) -> Reference {
        let mut ic = Ic::new();
        let mut r = Reference::default();
        for ch in 0..self.channels as usize {
            let id = ic.add(REFERENCE_CLASS, vec![linear(self.channel_gain_db(ch))]);
            // Gain1940AlgNS: P1 = input, P2 = output.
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
    fn linear_matches_the_reference_control() {
        assert_eq!(linear(0.0), 1.0);
        assert!((linear(-6.0) - 10f64.powf(-0.3)).abs() < 1e-15);
        assert!(linear(30.0) < 16.0, "clamped below 5.23 full scale");
    }

    #[test]
    fn body_is_the_reference_code_per_channel() {
        let g = Gain { channels: 2, ..Gain::default() };
        let b = g.body().unwrap();
        assert_eq!(b.layout, "I0 I1 O0 O1");
        assert_eq!(
            b.lines,
            [
                "#define_spi_coeff gain @auto_coeff",
                "#define_data I0_in auto",
                "#define_data O0_out auto",
                "#define_data I1_in auto",
                "#define_data O1_out auto",
                "accum0 = 0 + coeff[gain]*data[I0_in];",
                "data[O0_out] = accum0;",
                "nop;",
                "accum0 = 0 + coeff[gain]*data[I1_in];",
                "data[O1_out] = accum0;",
                "nop;",
            ]
        );
        assert!(Gain { channels: 0, ..Gain::default() }.body().is_err());
        assert!(Gain { channels: MAX_CHANNELS + 1, ..Gain::default() }.body().is_err());
    }

    #[test]
    fn controls_set_tunables_only() {
        let mut g = Gain { channels: 3, linked: false, gain_db: -1.0, ..Gain::default() };
        assert_eq!(g.controls().len(), 3);
        assert_eq!(g.control_value(2), Some(-1.0));
        assert!(g.set_control(1, -6.0));
        assert_eq!(g.channel_gains_db, [-1.0, -6.0]);
        assert_eq!(g.channel_gain_db(2), -1.0);
        assert!(!g.set_control(3, 0.0));
        let key = g.structure_key();
        g.set_control(0, -20.0);
        assert_eq!(g.structure_key(), key);
        let mut l = Gain { channels: 3, ..Gain::default() };
        assert_eq!(l.controls().len(), 1);
        assert!(l.set_control(0, -3.0) && !l.set_control(1, 0.0));
        assert_eq!(l.coeff_values(), vec![linear(-3.0)]);
    }

    #[test]
    fn linking_keeps_each_channels_gain() {
        let mut g = Gain { channels: 3, gain_db: -6.0, ..Gain::default() };
        assert!(g.set_setting(1, 0));
        assert_eq!(g.channel_gains_db, [-6.0; 3]);
        g.set_control(1, -12.0);
        g.set_control(0, -3.0);
        assert!(g.set_setting(1, 1));
        assert_eq!((g.gain_db, g.channel_gains_db.len()), (-3.0, 0));
        assert!(g.set_setting(0, 2) && g.channels == 2);
        assert!(g.set_setting(0, 0) && g.channels == 1, "clamped to one channel");
        let mut bad =
            Gain { channels: 300, gain_db: f64::NAN, linked: false, channel_gains_db: vec![1.0; 20] };
        bad.sanitize();
        assert_eq!((bad.channels, bad.gain_db, bad.channel_gains_db.len()), (MAX_CHANNELS, 0.0, 8));
    }
}
