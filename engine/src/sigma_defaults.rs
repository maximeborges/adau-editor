//! SigmaStudio's own default coefficients per cell: its parameter RAM right after dropping the cell
//! with default settings and compiling (captured by the oracle harness in the adau-editor-re repo,
//! `RT_ORACLE_PARAMS=1`, and mapped to our param order by its `tools/oracle/check --defaults`).
//!
//! They fill what the param schema can't compute (fixed filter sets, LFO tables, gain tables…):
//! left at 0, cells such as the Hilbert transform, pink-noise filter or chorus would be silent.
//! Captured at the cell's default unit count.

use std::collections::HashMap;
use std::sync::OnceLock;

/// One cell's captured defaults.
#[derive(Debug, Default)]
pub struct Defaults {
    /// The unit count they were captured at (SigmaStudio's default size).
    pub repeat: u16,
    /// Per param, in catalog / `coeff_names` order (5.23 values; 28.0 words as `n·2^-23`).
    pub params: Vec<f64>,
    /// Reserved table blocks (`#increment_autocoeff`), in template order.
    pub tables: Vec<Vec<f64>>,
}

const DATA: &str = include_str!("../data/sigma_defaults.txt");

fn word(hex: &str) -> f64 {
    // A 28-bit 5.23 value in a 32-bit word: SigmaStudio sign-extends some negative values and
    // leaves others' top 4 bits clear, so only bits 0..27 count.
    let w = u32::from_str_radix(hex, 16).unwrap_or(0) & 0x0FFF_FFFF;
    f64::from(((w << 4) as i32) >> 4) / 8_388_608.0
}

fn all() -> &'static HashMap<String, Defaults> {
    static MAP: OnceLock<HashMap<String, Defaults>> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut map: HashMap<String, Defaults> = HashMap::new();
        for line in DATA.lines() {
            let f: Vec<&str> = line.split_whitespace().collect();
            let (Some(class), Some(repeat), Some(kind), Some(index)) = (
                f.first(),
                f.get(1).and_then(|r| r.parse().ok()),
                f.get(2),
                f.get(3).and_then(|i| i.parse().ok()),
            ) else {
                continue;
            };
            let index: usize = index;
            let d = map.entry(class.to_string()).or_default();
            d.repeat = repeat;
            let list = match *kind {
                "p" => &mut d.params,
                "t" => {
                    if d.tables.len() <= index {
                        d.tables.resize(index + 1, Vec::new());
                    }
                    d.tables[index] = f[4..].iter().map(|w| word(w)).collect();
                    continue;
                }
                _ => continue,
            };
            if list.len() <= index {
                list.resize(index + 1, 0.0);
            }
            list[index] = f.get(4).map(|w| word(w)).unwrap_or(0.0);
        }
        map
    })
}

/// SigmaStudio's defaults for `class` at `repeat` units, if captured at that size.
pub fn defaults(class: &str, repeat: u16) -> Option<&'static Defaults> {
    all().get(class).filter(|d| d.repeat == repeat.max(1))
}

/// SigmaStudio's defaults for `class` at whatever size they were captured.
pub fn defaults_any(class: &str) -> Option<&'static Defaults> {
    all().get(class)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_known_cells() {
        // Soft clip: alpha 1, 1/alpha, 1/3, 2/3.
        let d = defaults("SoftClipAlgG2", 1).expect("soft clip captured");
        assert_eq!(d.params, vec![1.0, 1.0, 0x2AAAAB as f64 / 8_388_608.0, 0x555555 as f64 / 8_388_608.0]);
        // Negative words sign-extend.
        assert!(defaults("HilbertAlg", 1).unwrap().params[0] < 0.0);
        assert!(defaults("SoftClipAlgG2", 2).is_none(), "only the captured size");
    }
}
