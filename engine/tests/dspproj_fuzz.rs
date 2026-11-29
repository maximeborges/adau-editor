//! Structure-aware fuzzing of `.dspproj` import: projects are parsed into their records, one or a
//! few primitive values are replaced by extremes or random values, the stream is written back and
//! imported, and the result is compiled in both compiler modes. A damaged or hostile file must give
//! an import error or warnings, never a panic, a hang or an allocation blow-up. Deterministic
//! (fixed seed); set `ROBUSTNESS_ITERS` (cases per project) to run longer locally.
//!
//! Corpus: projects written by our own exporter (several cell kinds; always), plus SigmaStudio's own
//! projects from the private adau-editor-re repo when it is present (`cfg(oracles)`).

use sigma100::dspproj::{self, raw, ImportedCell, Project};
use sigma100::filter::CrossoverDesign;
use sigma100::optimise::{self, CompilerMode};
use sigma100::schematic::{Boundary, Ic, PinRef};
use sigma100::support;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant};

#[cfg(oracles)]
#[path = "common/re_testdata.rs"]
mod re_testdata;

/// Wall-clock budget of one import + two compiles (generous: debug builds, loaded CI machines).
const CASE_BUDGET: Duration = Duration::from_secs(3);

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: u64) -> u64 {
        if n == 0 {
            0
        } else {
            self.next() % n
        }
    }
}

fn iters(default: usize) -> usize {
    std::env::var("ROBUSTNESS_ITERS").ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// A hostile replacement for a primitive of type `t` (same width, so the stream stays well-formed).
fn mutate_prim(r: &mut Rng, t: u8, raw: &mut Vec<u8>) {
    let ints: [i64; 9] = [i64::MAX, i64::MIN, 0, -1, 65_535, 65_536, 14_745_601, 2048, 70_000];
    let pick_int = |r: &mut Rng| if r.below(3) == 0 { r.next() as i64 } else { ints[r.below(9) as usize] };
    let floats = [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 1e300, -1e300, 0.0, -1.0, 65_535.0, 1e9, 4.3e9];
    let pick_float = |r: &mut Rng| {
        if r.below(3) == 0 {
            (r.next() as i64 as f64) / 1e12
        } else {
            floats[r.below(floats.len() as u64) as usize]
        }
    };
    *raw = match t {
        1 | 2 | 10 => vec![r.next() as u8],
        7 => (pick_int(r).clamp(i16::MIN as i64, i16::MAX as i64) as i16).to_le_bytes().to_vec(),
        14 => (pick_int(r) as u16).to_le_bytes().to_vec(),
        8 => (pick_int(r).clamp(i32::MIN as i64, i32::MAX as i64) as i32).to_le_bytes().to_vec(),
        15 => (pick_int(r) as u32).to_le_bytes().to_vec(),
        9 | 12 | 13 | 16 => pick_int(r).to_le_bytes().to_vec(),
        6 => pick_float(r).to_le_bytes().to_vec(),
        11 => (pick_float(r) as f32).to_le_bytes().to_vec(),
        5 | 18 => {
            // A length-prefixed string.
            let s = hostile_str(r);
            let mut v = vec![s.len() as u8];
            v.extend_from_slice(s.as_bytes());
            v
        }
        _ => return,
    };
}

fn hostile_str(r: &mut Rng) -> String {
    let opts = [
        "",
        "FFFFFFFF",
        "7FFFFFF",
        "-1",
        "NaN",
        "1e308",
        "65535",
        "I_C0_A0_P65535",
        "O_C0_A0_P65535",
        "I_C99999999999_A0_P1",
        "AUX_ADC_9",
        "DAC9",
        "DIG65535",
        "R4294967295.Type",
        "S0.R999999.Q",
    ];
    opts[r.below(opts.len() as u64) as usize].to_string()
}

/// Mutate the `target`-th primitive slot of the stream (strings included); returns how many slots
/// there are (so a first call with `usize::MAX` counts them).
fn mutate_slot(s: &mut raw::Stream, target: usize, r: &mut Rng) -> usize {
    let mut k = 0usize;
    for rec in &mut s.records {
        raw::visit_mut(rec, &mut |rec| {
            let mut hit = || {
                k += 1;
                k - 1 == target
            };
            match rec {
                raw::Rec::Class { values, .. } => {
                    for v in values {
                        if let raw::Member::Prim(t, bytes) = v {
                            if hit() {
                                mutate_prim(r, *t, bytes);
                            }
                        }
                    }
                }
                raw::Rec::BinArray { elems, .. } => {
                    for e in elems {
                        if let raw::Elem::Prim(t, bytes) = e {
                            if hit() {
                                mutate_prim(r, *t, bytes);
                            }
                        }
                    }
                }
                raw::Rec::PrimArray { t, raw, .. } => {
                    for bytes in raw {
                        if hit() {
                            mutate_prim(r, *t, bytes);
                        }
                    }
                }
                raw::Rec::Prim { t, raw } if hit() => mutate_prim(r, *t, raw),
                raw::Rec::Str { s, .. } if hit() => *s = hostile_str(r),
                _ => {}
            }
        });
    }
    k
}

/// Import `bytes` and compile the result in both modes; panics are caught and reported.
fn exercise(bytes: &[u8]) -> Result<(), String> {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let Ok(p) = dspproj::import(bytes) else { return };
        let ic = p.ic();
        for mode in [CompilerMode::Compatible, CompilerMode::Optimised] {
            if let Ok((prog, _)) = optimise::compile(&ic, mode) {
                assert!(prog.data_used <= 2048, "data RAM overflow went unreported");
                let _ = prog.program_data_dat();
                let _ = prog.spi_map_dat();
                let _ = prog.param_ram_words(1024);
            }
        }
    }));
    outcome.map_err(|p| {
        p.downcast_ref::<String>()
            .cloned()
            .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
            .unwrap_or_default()
    })
}

/// A project exercising host fields SigmaStudio's sample files lack (delay length `CtrlMax0`,
/// first-order `Count`, compressor curves, mixer knobs), made by our own exporter.
fn synthetic_project() -> Vec<u8> {
    exported_chain(
        "fuzz",
        &[
            ("MultCtrlDelGrowAlg", 1u16),
            ("FistOrderSingle", 0),
            ("EQ1940Single", 0),
            ("StdRMSCompressorAlg_2ndGen", 0),
            ("SingleCtrlMixer1940", 2),
            ("limiterAlg", 0),
        ],
    )
}

/// More exported projects, covering other cell kinds: crossover + adder + inverter (the 2.1 reference
/// project's shape), gains / mutes / mixers, muxes and DC-controlled cells, detectors and clippers.
fn exported_corpus() -> Vec<(String, Vec<u8>)> {
    let chains: [(&str, &[(&str, u16)]); 4] = [
        (
            "crossover",
            &[("CrossoverFilter2WayAlgDP", 0), ("AdderAlg", 2), ("EQ1940Invert", 0), ("EQ1940Dual", 0)],
        ),
        (
            "gains",
            &[
                ("Gain1940AlgNS", 0),
                ("SWGain1940DBAlg", 0),
                ("MuteSWSlewAlg", 0),
                ("MultCtrlMixer1940Alg", 2),
                ("StereoMixerAlg", 0),
            ],
        ),
        (
            "routing",
            &[("DCBlockAlg", 0), ("monoMuxSwSlew", 2), ("DCinputmuxAlg", 2), ("MultAlg", 0), ("SubAlg", 2)],
        ),
        (
            "dynamics",
            &[
                ("AbsAlg", 0),
                ("HardClipAlg", 0),
                ("MonoNoPostGain", 0),
                ("LevelDetGrow", 1),
                ("ReadBackAlg", 0),
            ],
        ),
    ];
    let mut out = vec![("synthetic".to_string(), synthetic_project())];
    out.extend(chains.iter().map(|(name, chain)| (format!("exported {name}"), exported_chain(name, chain))));
    out
}

/// In → each `(class, repeat)` in turn (every input of a cell driven by the previous cell's first
/// output) → DAC0, exported as a `.dspproj` by our own exporter.
fn exported_chain(name: &str, chain: &[(&str, u16)]) -> Vec<u8> {
    let mut ic = Ic::new();
    let input = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
    let mut prev = (input, 1u16);
    for &(class, repeat) in chain {
        let id = if class.starts_with("CrossoverFilter") {
            ic.add_crossover(class, CrossoverDesign::two_way_lr4(150.0, 48000.0))
        } else {
            ic.add_repeated(class, vec![], repeat)
        };
        let cell = &mut ic.cells[id as usize];
        cell.params = vec![0.0; support::param_layout(class, cell.repeat).names.len()];
        if class == "MultCtrlDelGrowAlg" {
            cell.max_delay = Some(100);
        }
        let (ins, outs) = support::pin_counts(class, repeat);
        for k in 0..ins {
            ic.connect(
                PinRef { cell: prev.0, pin: prev.1 },
                PinRef { cell: id, pin: support::schematic_pin(class, repeat, true, k) },
            );
        }
        if outs > 0 {
            prev = (id, support::schematic_pin(class, repeat, false, 0));
        }
    }
    let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
    ic.connect(PinRef { cell: prev.0, pin: prev.1 }, PinRef { cell: out, pin: 1 });
    let cells = ic
        .cells
        .iter()
        .map(|c| ImportedCell {
            cell: c.clone(),
            name: c.cell_type.clone(),
            supported: true,
            ..Default::default()
        })
        .collect();
    let wires = ic.nets.iter().flat_map(|n| n.to.iter().map(move |t| (n.from, *t))).collect();
    let p = Project { cells, wires, ..Default::default() };
    let e =
        dspproj::export(&p, name).unwrap_or_else(|e| panic!("{name}: synthetic project doesn't export: {e}"));
    e.bytes
}

fn corpus() -> Vec<(String, Vec<u8>)> {
    #[allow(unused_mut)]
    let mut out = exported_corpus();
    #[cfg(oracles)]
    for p in re_testdata::entries("dspproj", 5, |p| p.extension().is_some_and(|e| e == "dspproj")) {
        out.push((p.display().to_string(), std::fs::read(&p).unwrap()));
    }
    out
}

/// Every exported corpus project imports cleanly and compiles, so the fuzz starts from valid files.
#[test]
fn exported_corpus_imports_and_compiles() {
    let corpus = exported_corpus();
    assert!(corpus.len() >= 5);
    for (name, bytes) in corpus {
        let p = dspproj::import(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(p.cells.iter().all(|c| c.supported), "{name}: {:?}", p.warnings);
        sigma100::compile::compile_ic(&p.ic()).unwrap_or_else(|e| panic!("{name}: {e}"));
    }
}

#[test]
fn mutated_projects_never_panic_or_hang() {
    let mut failures = vec![];
    for (name, bytes) in corpus() {
        let stream = raw::parse(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        let slots = mutate_slot(&mut stream.clone(), usize::MAX, &mut Rng(1));
        let mut r = Rng(0x5EED_0000 ^ bytes.len() as u64);
        for case in 0..iters(12) {
            let mut s = stream.clone();
            for _ in 0..1 + r.below(3) {
                let target = r.below(slots as u64) as usize;
                mutate_slot(&mut s, target, &mut r);
            }
            let mutated = raw::write(&s);
            let t = Instant::now();
            if let Err(msg) = exercise(&mutated) {
                failures.push(format!("{name} case {case}: panic: {msg}"));
            }
            if t.elapsed() > CASE_BUDGET {
                failures.push(format!("{name} case {case}: took {:?}", t.elapsed()));
            }
        }
    }
    assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));
}

/// Byte-level damage (flips, truncation) on the same corpus.
#[test]
fn damaged_bytes_never_panic_or_hang() {
    let mut failures = vec![];
    let mut r = Rng(0xB17E5);
    for (name, bytes) in corpus() {
        for case in 0..iters(12) {
            let mut b = bytes.clone();
            if r.below(4) == 0 {
                b.truncate(r.below(b.len() as u64) as usize);
            } else {
                for _ in 0..1 + r.below(4) {
                    let i = r.below(b.len() as u64) as usize;
                    b[i] = r.next() as u8;
                }
            }
            let t = Instant::now();
            if let Err(msg) = exercise(&b) {
                failures.push(format!("{name} case {case}: panic: {msg}"));
            }
            if t.elapsed() > CASE_BUDGET {
                failures.push(format!("{name} case {case}: took {:?}", t.elapsed()));
            }
        }
    }
    assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));
}

/// Set primitive member `field` of every class record that has it.
fn set_field(bytes: &[u8], field: &str, v: f64) -> Vec<u8> {
    let mut s = raw::parse(bytes).unwrap();
    let mut n = 0;
    for rec in &mut s.records {
        raw::visit_mut(rec, &mut |rec| {
            if raw::set_num(rec, field, v) {
                n += 1;
            }
        });
    }
    assert!(n > 0, "no `{field}` member");
    raw::write(&s)
}

fn timed_import(bytes: &[u8]) -> Result<Project, String> {
    let t = Instant::now();
    let p = dspproj::import(bytes);
    assert!(t.elapsed() < Duration::from_secs(1), "import took {:?}", t.elapsed());
    p
}

/// Projects with a first-order filter and an IC input list: our exported one, plus SigmaStudio's
/// dk_filter when the RE repo is present.
fn first_order_projects() -> Vec<Vec<u8>> {
    #[allow(unused_mut)]
    let mut v = vec![synthetic_project()];
    #[cfg(oracles)]
    v.push(re_testdata::read("dspproj/dk_filter.dspproj"));
    v
}

/// Regression: a first-order filter's stored `Count` (1 → 14,745,601 by a one-byte change) drove an
/// unbounded loop (6.5 s; `i32::MAX` ≈ 15 min).
#[test]
fn absurd_first_order_count_is_bounded() {
    for bytes in first_order_projects() {
        absurd_first_order_count(&bytes);
    }
}

fn absurd_first_order_count(bytes: &[u8]) {
    for count in [14_745_601.0, i32::MAX as f64] {
        let p = timed_import(&set_field(bytes, "Count", count)).unwrap();
        assert!(p.warnings.iter().any(|w| w.contains("first-order sections")), "{:?}", p.warnings);
        assert!(p.cells.iter().any(|c| c.first_order.is_some()));
    }
}

/// Regression: an IC input whose `ins` list holds 65535 overflowed `checked + 1`.
#[test]
fn absurd_input_channel_is_clamped() {
    for bytes in first_order_projects() {
        absurd_input_channel(&bytes);
    }
}

fn absurd_input_channel(bytes: &[u8]) {
    let mut s = raw::parse(bytes).unwrap();
    // `ins` is an ArrayList: set every Int32 under it (items, size) to 65535.
    let ins = s
        .records
        .iter()
        .find_map(|r| {
            let mut id = None;
            raw::visit(r, &mut |r| {
                if let Some(raw::Member::Rec(raw::Rec::Ref(i))) = raw::member(r, "ins") {
                    id = Some(*i);
                }
            });
            id
        })
        .expect("the project has an input list");
    let mut ids = vec![ins];
    while let Some(id) = ids.pop() {
        let Some(rec) = s.find_mut(id) else { continue };
        raw::visit_mut(rec, &mut |r| match r {
            raw::Rec::Class { values, .. } => {
                for v in values {
                    match v {
                        raw::Member::Prim(8, b) => *b = 65_535i32.to_le_bytes().to_vec(),
                        raw::Member::Rec(raw::Rec::Ref(i)) => ids.push(*i),
                        _ => {}
                    }
                }
            }
            raw::Rec::Prim { t: 8, raw } => *raw = 65_535i32.to_le_bytes().to_vec(),
            raw::Rec::PrimArray { t: 8, raw, .. } => {
                for b in raw {
                    *b = 65_535i32.to_le_bytes().to_vec();
                }
            }
            _ => {}
        });
    }
    let p = timed_import(&raw::write(&s)).unwrap();
    let ch = p.cells.iter().find_map(|c| match c.cell.boundary {
        Some(Boundary::In { in_channels }) => Some(in_channels),
        _ => None,
    });
    assert_eq!(ch, Some(dspproj::MAX_IN_CHANNELS), "{:?}", p.warnings);
    assert!(p.warnings.iter().any(|w| w.contains("input channels")), "{:?}", p.warnings);
    assert!(exercise(&raw::write(&s)).is_ok());
}

/// A delay length past data RAM is capped on import (as SigmaStudio's and the editor's control
/// is); the capped design then fails to compile with the data-RAM error, not a panic.
#[test]
fn absurd_delay_length_is_capped_on_import() {
    let bytes = synthetic_project();
    for v in [70_000.0, u32::MAX as f64, 1e300, f64::INFINITY] {
        let p = timed_import(&set_field(&bytes, "CtrlMax0", v)).unwrap();
        let delay = p.cells.iter().find(|c| c.cell.cell_type == "MultCtrlDelGrowAlg").unwrap();
        assert_eq!(delay.cell.max_delay, Some(2048), "{v}");
        assert!(p.warnings.iter().any(|w| w.contains("max delay")), "{:?}", p.warnings);
        let e = sigma100::compile::compile_ic(&p.ic()).unwrap_err();
        assert!(e.contains("words of data RAM"), "{e}");
    }
}
