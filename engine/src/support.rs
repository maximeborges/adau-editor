//! Per-cell support status: does a cell compile when placed in a minimal schematic?
//!
//! The probe wires the cell the way the editor does — an `ICSigma100In` feeding every input from a
//! serial channel, every output to its own DAC/DIG output — and runs the real compiler. The result is
//! computed (and cached), never hard-coded, so cells become available as soon as the compiler learns
//! to handle them.

use crate::catalog;
use crate::compile;
use crate::filter;
use crate::params;
use crate::schematic::{Boundary, Ic, PinRef};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// Synthetic (non-catalog) multi-band parametric EQ class, compiled from `CellInstance::eq_design`.
pub const MULTIBAND_EQ_CLASS: &str = "MultiBandEQ";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Ok,
    CompileError(String),
}

impl Status {
    pub fn is_ok(&self) -> bool {
        matches!(self, Status::Ok)
    }
}

/// `digout` channels in SigmaStudio's listing order (DAC0..3, then DIG0..7).
const DIGOUTS: [u16; 12] = [8, 9, 10, 11, 0, 1, 2, 3, 4, 5, 6, 7];
const SERIAL_CHANNELS: usize = 10;

/// Whether `class` can be placed on an ADAU1701 at all. False for AD1940-only cells (hardware-slew
/// gains, loudness, midnight mode, reverbs) that SigmaStudio itself refuses to place on a 1701.
pub fn for_adau1701(class: &str) -> bool {
    crate::params::schema(class).is_none_or(|s| s.adau1701)
}

/// SigmaStudio's reason for keeping `class` out of its toolbox (`obsolete`,
/// `no-sigmastudio-toolbox-entry`, …), if it does.
pub fn toolbox_hidden(class: &str) -> Option<String> {
    match &crate::params::schema(class)?.toolbox {
        crate::params::Toolbox::Hide(reason) => Some(reason.clone()),
        crate::params::Toolbox::Show => None,
    }
}

/// Compile status of `class`, cached for the life of the process.
pub fn cell_status(class: &str) -> Status {
    static CACHE: OnceLock<Mutex<HashMap<String, Status>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(s) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(class) {
        return s.clone();
    }
    let status = probe(class);
    cache.lock().unwrap_or_else(|e| e.into_inner()).insert(class.to_string(), status.clone());
    status
}

/// Repeat units a freshly placed growable cell starts with (0 = not growable by the compiler).
pub fn initial_repeat(class: &str) -> u16 {
    catalog::repeat(class).filter(|_| compile::supports_grow(class)).map(|r| r.min).unwrap_or(0)
}

/// The repeat count a `class` cell actually compiles at: growable cells have at least their
/// minimum units; others ignore `repeat`.
fn effective_repeat(class: &str, repeat: u16) -> u16 {
    match catalog::repeat(class).filter(|_| compile::supports_grow(class)) {
        Some(r) => repeat.max(r.min).max(1),
        None => repeat,
    }
}

/// `(inputs, outputs)` of `class` at `repeat` units — the pins SigmaStudio's code for the cell
/// really has (see [`compile::cell_pins`]).
pub fn pin_counts(class: &str, repeat: u16) -> (usize, usize) {
    let mut ic = Ic::new();
    let id = add_cell(&mut ic, class, effective_repeat(class, repeat));
    ic.cell(id)
        .and_then(|c| compile::cell_pins(c).ok())
        .unwrap_or_else(|| catalog::pins(class).unwrap_or((1, 1)))
}

/// Base names of the coefficients a `class` cell at `repeat` units actually declares, in param
/// order ([`compile::coeff_names`]) — the layout its `params` follow. Grown cells use
/// SigmaStudio's own per-unit naming (and may share one coefficient across all units).
pub fn coeff_names(class: &str, repeat: u16) -> Vec<String> {
    type Cache = Mutex<HashMap<(String, u16), Vec<String>>>;
    static CACHE: OnceLock<Cache> = OnceLock::new();
    let key = (class.to_string(), repeat);
    let cache = CACHE.get_or_init(Default::default);
    if let Some(v) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return v.clone();
    }
    let mut ic = Ic::new();
    let id = add_cell(&mut ic, class, effective_repeat(class, repeat));
    let names = ic
        .cell(id)
        .and_then(|c| compile::coeff_names(c).ok())
        .unwrap_or_else(|| catalog::params(class).unwrap_or_default());
    cache.lock().unwrap_or_else(|e| e.into_inner()).insert(key, names.clone());
    names
}

/// How the control values of a `class` cell at `repeat` units map onto its actual coefficients.
pub fn param_layout(class: &str, repeat: u16) -> params::Layout {
    params::layout(class, &coeff_names(class, repeat))
}

fn probe(class: &str) -> Status {
    let class = class.to_string();
    let result = std::panic::catch_unwind(move || compile::compile_ic(&probe_schematic(&class)).map(|_| ()));
    match result {
        Ok(Ok(())) => Status::Ok,
        Ok(Err(e)) => Status::CompileError(e.lines().next().unwrap_or("compile error").to_string()),
        Err(p) => {
            let msg = p
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default();
            Status::CompileError(format!("compiler panicked: {msg}"))
        }
    }
}

/// Schematic pin number (`PinRef.pin`) of the `ordinal`-th input (or output) of a `class` cell
/// at `repeat` units. Pins are numbered in SigmaStudio's real order (see
/// [`compile::pin_layout`]), which for growable-input cells (adders, mixers, min/max, muxes) puts
/// the output(s) FIRST — so callers must not assume inputs `1..=ins`.
pub fn schematic_pin(class: &str, repeat: u16, is_input: bool, ordinal: usize) -> u16 {
    // Called for every wire on every recompile (live tuning recompiles per frame), so memoise.
    type Key = (String, u16, bool, usize);
    static CACHE: OnceLock<Mutex<HashMap<Key, u16>>> = OnceLock::new();
    let key = (class.to_string(), repeat, is_input, ordinal);
    let cache = CACHE.get_or_init(Default::default);
    if let Some(&p) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return p;
    }
    let p = schematic_pin_uncached(class, repeat, is_input, ordinal);
    cache.lock().unwrap_or_else(|e| e.into_inner()).insert(key, p);
    p
}

fn schematic_pin_uncached(class: &str, repeat: u16, is_input: bool, ordinal: usize) -> u16 {
    let pin = if is_input { compile::PinId::In(ordinal as u16) } else { compile::PinId::Out(ordinal as u16) };
    let mut ic = Ic::new();
    let id = add_cell(&mut ic, class, effective_repeat(class, repeat));
    ic.cell(id).and_then(|c| compile::schematic_pin(c, pin).ok()).unwrap_or_else(|| {
        // No layout (unknown class): inputs first.
        let ins = catalog::pins(class).map_or(0, |(i, _)| i);
        (if is_input { ordinal } else { ins + ordinal }) as u16 + 1
    })
}

/// Add one `class` cell at `repeat` units, with the same params/design a freshly placed cell gets.
fn add_cell(ic: &mut Ic, class: &str, repeat: u16) -> u32 {
    let base_params = catalog::params(class).map(|p| p.len()).unwrap_or(0);
    // A native block's channel count travels as `repeat` here, as a multi-channel crossover's does.
    if let Some(block) = crate::native::NativeBlock::default_for(class, repeat) {
        ic.add_native(block)
    } else if class == MULTIBAND_EQ_CLASS {
        ic.add_multiband_eq(class, vec![filter::Biquad::IDENTITY; 3])
    } else if class == compile::AUX_ADC_INPUT_CLASS || class == compile::GPIO_INPUT_CLASS {
        ic.add(class, vec![0.0])
    } else if class.starts_with("CrossoverFilter") {
        let mut design = filter::CrossoverDesign::two_way_lr4(800.0, filter::FS_DEFAULT);
        if class.contains("3Way") {
            design.ways = filter::Ways::Three;
            design.fc_low = 250.0;
            design.fc_high = 3000.0;
        }
        ic.add_crossover_channels(class, design, repeat)
    } else if repeat >= 2 {
        ic.add_repeated(class, vec![0.5; base_params * repeat as usize], repeat)
    } else {
        ic.add(class, vec![0.5; base_params])
    }
}

/// In → `class` → Out(s), wired the way the editor wires a freshly placed cell.
pub(crate) fn probe_schematic(class: &str) -> Ic {
    probe_schematic_at(class, initial_repeat(class))
}

/// [`probe_schematic`] with the cell at `repeat` units.
pub(crate) fn probe_schematic_at(class: &str, repeat: u16) -> Ic {
    let (ins, outs) = pin_counts(class, repeat);
    let mut ic = Ic::new();
    let in_channels = ins.clamp(1, SERIAL_CHANNELS) as u16;
    let input = ic.add_boundary("ICSigma100In", Boundary::In { in_channels });
    let cell = add_cell(&mut ic, class, repeat);
    for i in 0..ins {
        let from = PinRef { cell: input, pin: (i % SERIAL_CHANNELS + 1) as u16 };
        ic.connect(from, PinRef { cell, pin: schematic_pin(class, repeat, true, i) });
    }
    for (o, &digout) in DIGOUTS.iter().enumerate().take(outs) {
        let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout });
        ic.connect(
            PinRef { cell, pin: schematic_pin(class, repeat, false, o) },
            PinRef { cell: out, pin: 1 },
        );
    }
    ic
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn working_cells_compile() {
        for class in ["EQ1940Single", "Gain1940AlgNS", "MuteNoSlewAlg", "AdderAlg", "limiterAlg"] {
            assert_eq!(cell_status(class), Status::Ok, "{class}");
        }
    }

    #[test]
    fn synthetic_and_designed_cells_compile() {
        for class in [
            MULTIBAND_EQ_CLASS,
            compile::AUX_ADC_INPUT_CLASS,
            compile::GPIO_INPUT_CLASS,
            "CrossoverFilter2WayAlgDP",
            "CrossoverFilter3WayAlgSP",
        ] {
            assert_eq!(cell_status(class), Status::Ok, "{class}");
        }
    }

    /// Every multi-word table (compressor curves, reciprocal / tanh tables, …) reaches param RAM in
    /// full: SigmaStudio writes the whole block, not just the named head words.
    #[test]
    fn tables_are_written_in_full() {
        let mut checked = 0;
        for class in catalog::all().map(|c| c.name) {
            let Some(s) = params::schema(&class) else { continue };
            if !cell_status(&class).is_ok() {
                continue;
            }
            let ic = probe_schematic(&class);
            let prog = compile::compile_ic(&ic).unwrap();
            let cell = ic.cells.iter().find(|c| c.cell_type == class).unwrap();
            let names = compile::coeff_names(cell).unwrap();
            let written: std::collections::HashSet<u16> = prog.params.iter().map(|p| p.0).collect();
            let spec = |n: &str| s.coeffs.iter().find(|c| c.name == n);
            for (k, name) in names.iter().enumerate() {
                let Some(len) = spec(name).and_then(|c| c.table_len) else { continue };
                // Only table heads: a `_p1` continues the table started by the coeff before it.
                let continues = k > 0
                    && spec(&names[k - 1])
                        .is_some_and(|p| p.table_len.is_some() && p.formula == spec(name).unwrap().formula);
                // Tables described only in prose (BassB, SuperPhat) have no generated default.
                let ctx = params::Ctx::new(filter::FS_DEFAULT, 1);
                if continues || params::default_tail(&class, name, len - 1, ctx).is_empty() {
                    continue;
                }
                let a = prog.spi_map[k].1;
                for w in 0..len as u16 {
                    assert!(written.contains(&(a + w)), "{class}: table {name:?} word {w} not written");
                }
                checked += 1;
            }
        }
        assert!(checked >= 30, "only {checked} tables checked");
    }

    #[test]
    fn default_tables_are_sigmastudio_defaults() {
        let prog = compile::compile_ic(&probe_schematic("StdRMSCompressorAlg_2ndGen")).unwrap();
        let word = |a: u16| prog.params.iter().find(|p| p.0 == a).map(|p| p.1.to_f64());
        // SigmaStudio's default "Standard" curve (a 100:1 limiter at 0 dB) in the 32 reserved words
        // after the two named head words (which come from the cell's params), up to RMS at 34.
        let want = crate::curves::StdCompressorCurve::default().table(0.0);
        for a in 2..34 {
            let q = crate::fixed::Q5_23::from_f64(want[a as usize]).to_f64();
            assert_eq!(word(a), Some(q), "curve word {a}");
        }
        // DivisionAlgDB's fixed reciprocal table continues past its two named words.
        let prog = compile::compile_ic(&probe_schematic("DivisionAlgDB")).unwrap();
        let word = |a: u16| prog.params.iter().find(|p| p.0 == a).map(|p| p.1.to_f64());
        assert!((word(2).unwrap() - 15.999).abs() < 1e-5);
        assert_eq!(word(19), Some(8.0));
        assert_eq!(word(20), Some(4.0));
    }

    #[test]
    fn explicit_table_tails_override_defaults() {
        let mut ic = probe_schematic("StdRMSCompressorAlg_2ndGen");
        let before = compile::compile_ic(&ic).unwrap();
        let cell = ic.cells.iter_mut().find(|c| c.cell_type == "StdRMSCompressorAlg_2ndGen").unwrap();
        cell.tables = vec![vec![0.25; 40]];
        let prog = compile::compile_ic(&ic).unwrap();
        let word =
            |p: &compile::CompiledProgram, a: u16| p.params.iter().find(|x| x.0 == a).map(|x| x.1.to_f64());
        assert_eq!(word(&prog, 2), Some(0.25));
        assert_eq!(word(&prog, 33), Some(0.25));
        assert_eq!(word(&prog, 34), word(&before, 34), "an over-long table must not spill into RMS");
    }

    /// Grown cells whose coefficients SigmaStudio names per unit map back onto the schema; cells
    /// that share one coefficient across channels get one (shared) control.
    #[test]
    fn grown_layouts_follow_sigmastudio() {
        let l = param_layout("MuteNoSlewAlg", 4);
        assert_eq!(l.names, ["mute"]);
        assert_eq!(l.counts, [1], "one mute for all four channels");
        let l = param_layout("MultCtrlMixer1940Alg", 3);
        assert_eq!(l.counts, [3], "one gain per input");
        let l = param_layout("EightChanXMixer1940Alg", 2);
        // `{in}{out}`: input 1 → output 2 is "11", the second instance of "10".
        let k = l.names.iter().position(|n| n == "11").unwrap();
        let ten =
            params::schema("EightChanXMixer1940Alg").unwrap().coeffs.iter().position(|c| c.name == "10");
        assert_eq!(l.slots[k], Some((ten.unwrap(), 1)));
        let l = param_layout("SWGain1940DBAlg", 3);
        assert_eq!(l.names, ["target", "step"], "one ramped gain shared by every channel");
        assert_eq!(l.counts, [1, 1]);
    }

    /// The delay-line length is a per-cell setting: it reserves `max_delay` data words per channel
    /// (SigmaStudio's `ReserveResources`), feeds the fractional delays' buffer-size coefficients,
    /// and overflowing data RAM is a compile error.
    #[test]
    fn max_delay_reserves_data_ram() {
        let compile_with = |class: &str, max_delay: Option<u32>| {
            let mut ic = probe_schematic(class);
            ic.cells.iter_mut().find(|c| c.cell_type == class).unwrap().max_delay = max_delay;
            compile::compile_ic(&ic)
        };
        let units = initial_repeat("MultCtrlDelGrowAlg").max(1);
        let base = compile_with("MultCtrlDelGrowAlg", None).unwrap();
        let long = compile_with("MultCtrlDelGrowAlg", Some(500)).unwrap();
        assert_eq!(long.data_used - base.data_used, 499 * units, "499 more words per channel");
        // The fractional delays' buffer-size coefficient follows the max delay (a 28.0 integer).
        let class = "MultCtrlFracDelGrowFixedAlg";
        let layout = param_layout(class, initial_repeat(class));
        let mut p = vec![0.0; layout.names.len()];
        let ctx = params::Ctx::new(filter::FS_DEFAULT, 1).with_max_delay(Some(480));
        layout.apply(&layout.defaults(), ctx, &mut p, true);
        let k = layout.names.iter().position(|n| n == "Limit1buffersize").unwrap();
        assert_eq!(p[k], 480.0 / 8_388_608.0);
        let err = compile_with("MultCtrlDelGrowAlg", Some(5000)).unwrap_err();
        assert!(err.to_lowercase().contains("data"), "{err}");
        assert!(compile_with("MultCtrlDelGrowAlg", Some(0)).is_err());
    }

    #[test]
    fn unknown_cell_is_an_error() {
        assert!(!cell_status("NoSuchCell").is_ok());
    }

    /// The exact set of catalog cells that don't compile today. When the compiler gains support for
    /// one of these, this test fails on purpose: remove it from the list (the editor picks it up
    /// automatically, since status is computed).
    #[test]
    fn known_unsupported_cells() {
        let mut failing: Vec<String> =
            catalog::all().map(|c| c.name).filter(|n| !cell_status(n).is_ok()).collect();
        failing.sort();
        // AD1940-only cells (`-1_` hardware-slew coeffs), coefficient-RAM writers (no Sigma100
        // store form), the reverbs (> 2048 words of data RAM, refused by SigmaStudio too), and two
        // cells whose own code breaks a pipeline rule (`hazard`), which SigmaStudio refuses with the
        // same "Insert nop …" errors.
        let expected = [
            "AdjGain1940Alg",
            "Dynamic_Proc_Interpolator_wFbckGUI_Alg",
            "FullLoudnessAlg",
            "Gain1940Alg",
            "HWGain1940Alg",
            "Loudness1940",
            "LoudnessLH1940",
            "LoudnessVol1940",
            "MonoEnvelopeAccuratePeakExtDecayAlg",
            "MultiEnvelopeDetectAlg",
            "Reverb1940",
            "Reverb3rdGen",
            "Reverb_3rdGen",
            "SoftClipTanAlg",
            "midnight_modeAlg1940",
        ];
        let mut expected: Vec<String> = expected.iter().map(|s| s.to_string()).collect();
        expected.sort();
        assert_eq!(failing, expected);
    }
}
