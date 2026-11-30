//! Helpers shared by the native sources (`Native.Sine`, `Native.Oscillator`, `Native.Noise`,
//! `Native.Sweep`): the level word, frequency words and the common controls.

use super::NativeControl;

/// Level a freshly placed source starts at. Not SigmaStudio's 0 dB: a block dropped onto a live
/// speaker system shouldn't play at full scale. Noise and sweeps also start off, as SigmaStudio's
/// cells do.
pub const DEFAULT_LEVEL_DB: f64 = -20.0;

/// Default sample rate the frequency words are computed at (as every native block's).
pub(crate) const FS: f64 = crate::filter::FS_DEFAULT;

/// Highest level in dB a 5.23 multiplier can hold (just under 16.0).
pub(crate) const MAX_LEVEL_DB: f64 = 24.08;

/// The output multiplier of a source: `10^(level/20)` when on, else 0 (SigmaStudio's `osc_gain`
/// formula, `on ? 10^(G/20) : 0`). Clamped just under the 5.23 range's top.
pub(crate) fn level_word(level_db: f64, on: bool) -> f64 {
    if !on || level_db.is_nan() {
        return 0.0;
    }
    10f64.powf(level_db.min(MAX_LEVEL_DB) / 20.0).min(15.999_999)
}

/// SigmaStudio's `osc_increment` formula: the 256-entry lookup oscillators' phase increment,
/// `f / (fs/2)`. Negative or NaN frequencies give 0.
pub(crate) fn osc_increment(freq_hz: f64) -> f64 {
    if freq_hz.is_nan() {
        0.0
    } else {
        freq_hz.clamp(0.0, FS) / (FS / 2.0)
    }
}

/// A frequency control (Hz) writing `coeffs`.
pub(crate) fn frequency(label: &str, default: f64, coeffs: Vec<usize>) -> NativeControl {
    NativeControl {
        label: label.into(),
        unit: Some("Hz"),
        min: 1.0,
        max: 20_000.0,
        hard_min: 0.01,
        hard_max: FS / 2.0,
        default,
        coeffs,
    }
}

/// The Level control (dB) writing `coeffs`.
pub(crate) fn level(coeffs: Vec<usize>) -> NativeControl {
    NativeControl {
        label: "Level".into(),
        unit: Some("dB"),
        min: -60.0,
        max: 0.0,
        hard_min: -100.0,
        hard_max: MAX_LEVEL_DB,
        default: 0.0,
        coeffs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_and_increment_words() {
        assert_eq!(level_word(0.0, true), 1.0);
        assert_eq!(level_word(0.0, false), 0.0);
        assert!((level_word(-20.0, true) - 0.1).abs() < 1e-12);
        assert!(level_word(99.0, true) < 16.0);
        assert_eq!(level_word(f64::NAN, true), 0.0);
        assert_eq!(osc_increment(12_000.0), 0.5);
        assert_eq!(osc_increment(-5.0), 0.0);
    }
}
