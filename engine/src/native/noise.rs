//! `Native.Noise`: white or pink noise on N decorrelated channels.
//!
//! - **White**: SigmaStudio's `WhiteNAlgNew` ("White Noise") generator: a linear congruential
//!   generator `x ← 345675·x + 1 (mod 2^23)` (period 2^22 samples, 87 s at 48 kHz), output
//!   `x·2^-23 − 0.5`, uniform in ±0.5. `WhiteNAlgNew` gates it with an `enable` word latched into the
//!   condition flags and has no level; here the level multiplies the output instead (two
//!   instructions in place of the gate's two; `WhiteNAlgNew`'s NOP after its output store stays
//!   where it was, before the store is read), and `on` is a level of 0. The generator keeps running
//!   while off, as `WhiteNAlgNew`'s does.
//! - **Channels**: channel 1 starts from 0 as `WhiteNAlgNew` does; every other channel starts from
//!   its own seed, written on the first sample as `WhiteNAlgNew2` ("White Noise w/seed") does, with
//!   one first-sample flag for the whole block instead of one per channel. Seed k is the generator's
//!   state (2^19 − 1)·(k−1) samples on (10.9 s at 48 kHz), so the channels play disjoint,
//!   uncorrelated stretches of the sequence ([`CHANNEL_SPACING`]).
//! - **Pink**: SigmaStudio's `PinkFAlg` ("Pink Noise Filter", Paul Kellet's six-pole filter) fed by
//!   the white generator, fused: the generator's output goes straight to the filter's input stage.
//!   The filter's constants and input gain are SigmaStudio's own words; its output gain is the level.
//!   `PinkFAlg` declares a seventh pole's state it never uses; the block leaves it out.
//!
//! The reference per channel is `WhiteNAlgNew` (channel 1) or `WhiteNAlgNew2` with the channel's
//! seed, enabled, followed by a `Gain1940AlgNS` holding the level (white) or a `PinkFAlg` whose
//! output gain is the level (pink): class A, sample for sample, across level and on/off changes.

use super::source;
use super::{channels, Body, NativeControl, NativeGen, NativeSetting, Reference, SettingKind};
use crate::schematic::{Ic, PinRef};
use serde::{Deserialize, Serialize};

/// Class name.
pub const CLASS: &str = "Native.Noise";

/// SigmaStudio cells this block replaces: white noise sample for sample (`WhiteNAlgNew`, and
/// `WhiteNAlgNew2` at the block's seeds), and the white-noise + `PinkFAlg` pair.
pub const REPLACES: &[&str] = &["WhiteNAlgNew", "WhiteNAlgNew2", "PinkFAlg"];

/// Most channels one block takes.
pub const MAX_CHANNELS: u16 = channels::MAX_CHANNELS;

/// The generator's multiplier (SigmaStudio's `mxx`, 28.0).
pub const LCG_MULTIPLIER: u32 = 345_675;

/// Samples between two channels' starting points (10.9 s at 48 kHz). Not a power of two: the
/// generator jumped by 2^k samples is an affine map close to the identity modulo 2^23 (`a^(2^k) ≡ 1`
/// modulo a high power of two), so power-of-two spacings give strongly correlated channels (2^20:
/// −0.13); 2^19 − 1 keeps every pair, at any lag, below 0.01.
pub const CHANNEL_SPACING: u32 = (1 << 19) - 1;

const LSB: f64 = 1.0 / 8_388_608.0;
const MASK23: u64 = (1 << 23) - 1;

/// `PinkFAlg`'s fixed words in its declaration order (pole and feed of each of the six sections,
/// the previous and current white-sample taps, then SigmaStudio's default input gain, −10.1 dB),
/// as SigmaStudio writes them (5.23, sign-extended).
const PINK_WORDS: [i32; 15] = [
    0x007F_DAA5,
    0x0007_1B36,
    0x007F_251C,
    0x0009_9C16,
    0x007C_0831,
    0x0013_B16C,
    0x006E_E979,
    0x0027_BDFE,
    0x0046_6666,
    0x0044_37C7,
    0xFF9E_83E4_u32 as i32,
    0xFFFD_D649_u32 as i32,
    0x000E_D6AA,
    0x0044_A234,
    0x0028_0813,
];

/// The block's names for [`PINK_WORDS`].
const PINK_NAMES: [&str; 15] = [
    "pole1",
    "feed1",
    "pole2",
    "feed2",
    "pole3",
    "feed3",
    "pole4",
    "feed4",
    "pole5",
    "feed5",
    "pole6",
    "feed6",
    "tap_zm1",
    "tap",
    "input_gain",
];

/// White or pink. Structural.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Color {
    /// Flat spectrum (`WhiteNAlgNew`).
    #[default]
    White,
    /// −3 dB per octave (`WhiteNAlgNew` → `PinkFAlg`).
    Pink,
}

/// Settings of a [`CLASS`] block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Noise {
    /// White or pink. Structural.
    pub color: Color,
    /// Decorrelated outputs (1..=[`MAX_CHANNELS`]). Structural.
    pub channels: u16,
    /// Output level in dB (0 dB: white peaks at ±0.5). Tunable.
    pub level_db: f64,
    /// Output on (`false` = silence; the generator keeps running). Tunable.
    pub on: bool,
}

impl Default for Noise {
    fn default() -> Noise {
        Noise { color: Color::White, channels: 1, level_db: source::DEFAULT_LEVEL_DB, on: false }
    }
}

/// The generator's state `n` steps after 0 (`x ← a·x + 1 mod 2^23`, by squaring the affine map).
pub fn lcg_state(mut n: u64) -> u32 {
    // The state so far (the accumulated map applied to 0), and the current power-of-two step
    // x ↦ pa·x + pc.
    let mut c = 0u64;
    let (mut pa, mut pc) = (u64::from(LCG_MULTIPLIER), 1u64);
    while n > 0 {
        if n & 1 == 1 {
            c = (pa * c + pc) & MASK23;
        }
        pc = (pa * pc + pc) & MASK23;
        pa = (pa * pa) & MASK23;
        n >>= 1;
    }
    c as u32
}

impl Noise {
    /// Pink noise.
    pub fn pink(channels: u16) -> Noise {
        Noise { color: Color::Pink, channels, ..Noise::default() }
    }

    /// Channel `ch`'s (0-based) seed: the state it starts from.
    pub fn seed(ch: usize) -> u32 {
        lcg_state(u64::from(CHANNEL_SPACING) * ch as u64)
    }

    fn level(&self) -> f64 {
        source::level_word(self.level_db, self.on)
    }

    fn pink_values() -> impl Iterator<Item = f64> {
        PINK_WORDS.iter().map(|&w| f64::from(w) * LSB)
    }
}

impl NativeGen for Noise {
    fn class(&self) -> &'static str {
        CLASS
    }

    fn pins(&self) -> (Vec<String>, Vec<String>) {
        (Vec::new(), channels::pin_labels(self.channels).1)
    }

    fn body(&self) -> Result<Body, String> {
        let n = channels::check(CLASS, self.channels)?;
        let pink = self.color == Color::Pink;
        let mut l: Vec<String> =
            vec!["#define_spi_coeff mxx @auto_coeff".into(), "#define_spi_coeff level @auto_coeff".into()];
        l.extend((2..=n).map(|c| format!("#define_spi_coeff seed_ch{c} @auto_coeff")));
        if pink {
            l.extend(PINK_NAMES.iter().map(|p| format!("#define_spi_coeff {p} @auto_coeff")));
        }
        for c in 0..n {
            l.push(format!("#define_data O{c}_out auto"));
            l.push(format!("#define_data var_zm1_{c} auto"));
            l.push(format!("#define_data var_zm0_{c} auto"));
            if pink {
                for s in (0..6).map(|k| format!("filt{k}")).chain(["white".to_string()]) {
                    l.push("#set_shiftreg_len 1".into());
                    l.push(format!("#define_data {s}_zm1_{c} auto"));
                    l.push(format!("#define_data {s}_{c} auto"));
                    l.push("#end_set_shiftreg".into());
                }
            }
        }
        if n > 1 {
            l.push("#define_data firsttime_zm1 auto".into());
            l.push("#define_data firsttime auto".into());
        }
        l.push("#define_data temp auto".into());
        if n > 1 {
            // WhiteNAlgNew2's first-pass seeding, one flag for every seeded channel.
            l.push("accum0 = 0 + coeff[2_POW_P0]*data[firsttime_zm1], ucr;".into());
            l.push("accum0 = 0 + coeff[2_POW_P0]*data[one];".into());
            l.push("data[firsttime] = accum0;".into());
            for c in 1..n {
                l.push(format!("accum0 = 0 + coeff[seed_ch{}]*data[one];", c + 1));
                l.push(format!("data[var_zm1_{c}] = accum0, skip, acc0_gt_0;"));
            }
        }
        for c in 0..n {
            l.push(format!("accum0 = 0 + coeff[mxx]*data[var_zm1_{c}];"));
            l.push("accum0 = accum0 + coeff[2_POW_M23]*data[2m23];".into());
            l.push(format!("data[var_zm0_{c}] = accum0_shiftleft23;"));
            l.push("accum0 = accum0_shiftleft23 - coeff[2_POW_M1]*data[one];".into());
            l.push("data[temp] = accum0;".into());
            // WhiteNAlgNew's NOP after its output store, kept before the store is read.
            l.push("nop;".into());
            if pink {
                // PinkFAlg's code, its input being the generator's output in `temp`.
                l.push("accum0 = 0 + coeff[input_gain]*data[temp];".into());
                l.push(format!("data[white_{c}] = accum0;"));
                for k in 0..6 {
                    l.push(format!("accum0 = 0 + coeff[pole{}]*data[filt{k}_zm1_{c}];", k + 1));
                    l.push(format!("accum0 = accum0 + coeff[feed{}]*data[white_{c}];", k + 1));
                    l.push(format!("data[filt{k}_{c}] = accum0;"));
                }
                l.push(format!("accum0 = 0 + coeff[2_POW_P0]*data[filt0_{c}];"));
                for k in 1..6 {
                    l.push(format!("accum0 = accum0 + coeff[2_POW_P0]*data[filt{k}_{c}];"));
                }
                l.push(format!("accum0 = accum0 + coeff[tap_zm1]*data[white_zm1_{c}];"));
                l.push(format!("accum0 = accum0 + coeff[tap]*data[white_{c}];"));
                l.push("data[temp] = accum0;".into());
            }
            l.push("accum0 = 0 + coeff[level]*data[temp];".into());
            l.push(format!("data[O{c}_out] = accum0;"));
        }
        let layout = (0..n).map(|c| format!("O{c}")).collect::<Vec<_>>().join(" ");
        Ok(Body { lines: l, layout })
    }

    fn coeff_values(&self) -> Vec<f64> {
        let mut v = vec![f64::from(LCG_MULTIPLIER) * LSB, self.level()];
        v.extend((1..self.channels.max(1) as usize).map(|c| f64::from(Noise::seed(c)) * LSB));
        if self.color == Color::Pink {
            v.extend(Noise::pink_values());
        }
        v
    }

    fn structure_key(&self) -> String {
        format!("{CLASS} color={:?} channels={}", self.color, self.channels)
    }

    fn controls(&self) -> Vec<NativeControl> {
        vec![source::level(vec![1])]
    }

    fn control_value(&self, k: usize) -> Option<f64> {
        match k {
            0 => Some(self.level_db),
            _ => None,
        }
    }

    fn set_control(&mut self, k: usize, value: f64) -> bool {
        match k {
            0 => self.level_db = value,
            _ => return false,
        }
        true
    }

    /// Color, Channels (structural), On (tunable: the level word).
    fn settings(&self) -> Vec<NativeSetting> {
        vec![
            NativeSetting::structural(
                "Color",
                SettingKind::Choice(vec!["White".into(), "Pink".into()]),
                "White: flat spectrum. Pink: -3 dB per octave (SigmaStudio's pink filter).",
            ),
            NativeSetting::channels(MAX_CHANNELS),
            NativeSetting::tunable(
                "On",
                SettingKind::Flag,
                "Output the signal (off: silence, a parameter write).",
                vec![1],
            ),
        ]
    }

    fn setting_value(&self, k: usize) -> Option<u32> {
        [(self.color == Color::Pink) as u32, self.channels as u32, self.on as u32].get(k).copied()
    }

    fn set_setting(&mut self, k: usize, value: u32) -> bool {
        match k {
            0 => self.color = if value == 0 { Color::White } else { Color::Pink },
            1 => self.channels = channels::clamp(value),
            2 => self.on = value != 0,
            _ => return false,
        }
        true
    }

    fn sanitize(&mut self) {
        self.channels = channels::clamp(self.channels as u32);
        channels::finite(&mut self.level_db, Noise::default().level_db);
    }

    /// Per channel `WhiteNAlgNew` (channel 1) or `WhiteNAlgNew2` (its seed), enabled, into a
    /// `Gain1940AlgNS` (white) or a `PinkFAlg` (pink) holding the level.
    fn reference(&self) -> Reference {
        let Ok(n) = channels::check(CLASS, self.channels) else { return Reference::default() };
        let mxx = f64::from(LCG_MULTIPLIER) * LSB;
        let mut ic = Ic::new();
        let mut outputs = Vec::with_capacity(n);
        for c in 0..n {
            let gen = if c == 0 {
                ic.add("WhiteNAlgNew", vec![1.0, mxx])
            } else {
                ic.add("WhiteNAlgNew2", vec![1.0, f64::from(Noise::seed(c)) * LSB, mxx])
            };
            let (class, params) = match self.color {
                Color::White => ("Gain1940AlgNS", vec![self.level()]),
                Color::Pink => ("PinkFAlg", Noise::pink_values().chain([self.level()]).collect()),
            };
            let stage = ic.add(class, params);
            let pin = |is_input, k| crate::support::schematic_pin(class, 0, is_input, k);
            ic.connect(PinRef { cell: gen, pin: 1 }, PinRef { cell: stage, pin: pin(true, 0) });
            outputs.push(PinRef { cell: stage, pin: pin(false, 0) });
        }
        Reference { ic, inputs: Vec::new(), outputs }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generator_jumps_match_stepping() {
        let step = |x: u64| (u64::from(LCG_MULTIPLIER) * x + 1) & MASK23;
        let mut x = 0;
        for n in 0..2000u64 {
            assert_eq!(u64::from(lcg_state(n)), x, "{n}");
            x = step(x);
        }
        // Period 2^22 from 0.
        assert_eq!(lcg_state(1 << 22), 0);
        assert_ne!(lcg_state(1 << 21), 0);
        assert_eq!(Noise::seed(0), 0);
        let seeds: Vec<u32> = (0..MAX_CHANNELS as usize).map(Noise::seed).collect();
        let mut sorted = seeds.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), seeds.len());
    }

    #[test]
    fn pink_words_are_sigmastudios() {
        let d = crate::sigma_defaults::defaults("PinkFAlg", 1).expect("PinkFAlg captured");
        let mine: Vec<f64> = Noise::pink_values().collect();
        assert_eq!(mine[..], d.params[..15]);
    }
}
