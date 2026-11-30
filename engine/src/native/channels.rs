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

/// Pin `k` (0-based input or output ordinal) of reference cell `cell`, a `class` cell at `repeat`
/// units, as a schematic [`PinRef`](crate::schematic::PinRef) (SigmaStudio's own pin numbering).
pub(crate) fn cell_pin(
    cell: u32,
    class: &str,
    repeat: u16,
    input: bool,
    k: usize,
) -> crate::schematic::PinRef {
    crate::schematic::PinRef { cell, pin: crate::support::schematic_pin(class, repeat, input, k) }
}

/// One channel of SigmaStudio cell `class`'s own template code, renamed for a multi-channel native
/// body: `_in` / `_out` become `I{ch}_in` / `O{ch}_out`; each coefficient is renamed by `coeffs`
/// (template base name → native name, declared on channel 0 only, so every channel shares it);
/// names in `shared` are scratch words kept as they are (declared on channel 0 only, reused by
/// every channel); every other `X_@inst` data word becomes channel state `X_ch{ch}`. The code is
/// the template's, word for word, so a channel computes exactly what one reference cell does.
pub(crate) fn template_channel(
    class: &str,
    ch: usize,
    coeffs: &[(&str, &str)],
    shared: &[&str],
) -> Result<Vec<String>, String> {
    let raw = crate::catalog::get(class).ok_or_else(|| format!("{class}: no template"))?.raw;
    let in_pin = format!("I{ch}_in");
    let out_pin = format!("O{ch}_out");
    let rename = |tok: &str| -> String {
        let base = tok.strip_suffix("_@inst").unwrap_or(tok);
        if let Some((_, to)) = coeffs.iter().find(|(from, _)| *from == base) {
            return to.to_string();
        }
        match tok {
            "_in" => in_pin.clone(),
            "_out" => out_pin.clone(),
            _ if shared.contains(&base) => base.to_string(),
            _ if tok.ends_with("_@inst") => format!("{base}_ch{ch}"),
            _ => tok.to_string(),
        }
    };
    let mut out = Vec::new();
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty() || t == "START_CELL" {
            continue;
        }
        let decl = |prefix: &str| t.strip_prefix(prefix).and_then(|r| r.split_whitespace().next());
        if let Some(name) = decl("#define_spi_coeff") {
            if ch == 0 {
                out.push(format!("#define_spi_coeff {} @auto_coeff", rename(name)));
            }
            continue;
        }
        if let Some(name) = decl("#define_data") {
            let base = name.strip_suffix("_@inst").unwrap_or(name);
            if ch == 0 || !shared.contains(&base) {
                out.push(format!("#define_data {} auto", rename(name)));
            }
            continue;
        }
        // Rename every identifier-like token (letters, digits, `_`, `@`).
        let mut line = String::with_capacity(t.len() + 8);
        let mut word = String::new();
        for c in t.chars().chain(std::iter::once(' ')) {
            if c.is_ascii_alphanumeric() || c == '_' || c == '@' {
                word.push(c);
            } else {
                if !word.is_empty() {
                    line.push_str(&rename(&word));
                    word.clear();
                }
                line.push(c);
            }
        }
        out.push(line.trim_end().to_string());
    }
    Ok(out)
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
