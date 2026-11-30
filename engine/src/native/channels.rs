//! Helpers shared by the multi-channel native blocks: channel-count checks, pin labels and layouts,
//! and SigmaStudio's own control formulas for the reference cells' coefficients.

use super::NativeControl;

/// Most channels one block takes (every block of the gain family; [`super::gain::MAX_CHANNELS`]).
pub const MAX_CHANNELS: u16 = super::gain::MAX_CHANNELS;

/// `n` as a channel count, or why `class` can't be built with it (out-of-range counts are errors,
/// not clamps, so a corrupt project fails loudly).
pub(crate) fn check(class: &str, n: u16) -> Result<usize, String> {
    if (1..=MAX_CHANNELS).contains(&n) {
        Ok(n as usize)
    } else {
        Err(format!("{class}: {n} channels (1..={MAX_CHANNELS})"))
    }
}

/// Pin labels of an N-in / N-out block: `Input` / `Output`, numbered from 1 when N > 1.
pub(crate) fn pin_labels(n: u16) -> (Vec<String>, Vec<String>) {
    let n = n as usize;
    if n == 1 {
        return (vec!["Input".into()], vec!["Output".into()]);
    }
    ((1..=n).map(|c| format!("Input {c}")).collect(), (1..=n).map(|c| format!("Output {c}")).collect())
}

/// The `parse_named` layout of an N-in / N-out block: inputs first, then outputs (`I0 I1 O0 O1`).
pub(crate) fn layout(n: usize) -> String {
    (0..n).map(|c| format!("I{c}")).chain((0..n).map(|c| format!("O{c}"))).collect::<Vec<_>>().join(" ")
}

/// Label of one per-channel control: `base` alone for a single channel, else `base k` (1-based).
pub(crate) fn label(base: &str, channels: u16, ch: usize) -> String {
    if channels <= 1 {
        base.to_string()
    } else {
        format!("{base} {}", ch + 1)
    }
}

/// The coefficient values SigmaStudio's own control formulas give reference cell `class` for UI
/// values `values` (at the default sample rate), `n` coefficients. Reusing them keeps a native
/// block's words equal to the reference cell's.
pub(crate) fn sigma_values(class: &str, values: &[f64], n: usize) -> Vec<f64> {
    let mut p = vec![0.0; n];
    let ctx = crate::params::Ctx::new(crate::filter::FS_DEFAULT, 1);
    crate::params::apply(class, values, ctx, &mut p);
    p
}

/// A [`NativeControl`] shaped like reference cell `class`'s control `k` (range, default), labelled
/// `label`, writing `coeffs`.
pub(crate) fn control_like(class: &str, k: usize, label: String, coeffs: Vec<usize>) -> NativeControl {
    let base = &crate::params::controls(class)[k];
    NativeControl {
        label,
        unit: base.unit.as_deref().and_then(unit),
        min: base.min,
        max: base.max,
        hard_min: base.hard_min,
        hard_max: base.hard_max,
        default: base.default,
        coeffs,
    }
}

/// A `'static` unit string ([`NativeControl::unit`]) for a reference control's unit.
fn unit(u: &str) -> Option<&'static str> {
    ["dB", "dB/s", "FS", "Hz", "ms"].into_iter().find(|k| *k == u)
}

/// An on / off control (mute, invert): 0 = off, 1 = on, no unit.
pub(crate) fn switch(label: String, default: bool, coeffs: Vec<usize>) -> NativeControl {
    NativeControl {
        label,
        unit: None,
        min: 0.0,
        max: 1.0,
        hard_min: 0.0,
        hard_max: 1.0,
        default: if default { 1.0 } else { 0.0 },
        coeffs,
    }
}

/// A switch control's value as a flag (SigmaStudio's checkbox formulas test `>= 0.5`).
pub(crate) fn on(value: f64) -> bool {
    value >= 0.5
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_and_labels() {
        assert_eq!(layout(2), "I0 I1 O0 O1");
        assert_eq!(pin_labels(1), (vec!["Input".to_string()], vec!["Output".to_string()]));
        assert_eq!(pin_labels(2).1, ["Output 1", "Output 2"]);
        assert_eq!(label("Invert", 1, 0), "Invert");
        assert_eq!(label("Invert", 3, 2), "Invert 3");
        assert!(check("X", 0).is_err() && check("X", MAX_CHANNELS + 1).is_err());
        assert_eq!(check("X", MAX_CHANNELS), Ok(MAX_CHANNELS as usize));
    }
}
