//! Export projects through our `.dspproj` writer, for validation with SigmaStudio.
//!
//!     cargo run -p sigma100 --example dspproj_export -- OUT_DIR a.dspproj @chain @mixers …
//!
//! Each input is a SigmaStudio project (imported first) or `@name`, one of the synthetic schematics
//! below. It is exported to `OUT_DIR/<stem>.dspproj`, which is imported again and compiled with our
//! compiler → `OUT_DIR/<stem>.ours/{program_data.dat,spi_map.dat,param_data.dat}` (compare with SigmaStudio's
//! compile of the exported file, adau-editor-re's `tools/oracle/compile_dspproj.py`). Also checks that the re-import
//! compiles to the same program as the original.
use sigma100::compile::compile_ic;
use sigma100::dspproj::{export, import, ImportedCell, Project};
use sigma100::schematic::{Boundary, Ic, PinRef};
use sigma100::support::{pin_counts, schematic_pin};

fn main() {
    let mut args = std::env::args().skip(1);
    let out = args.next().expect("usage: dspproj_export OUT_DIR a.dspproj|@name …");
    std::fs::create_dir_all(&out).unwrap();
    for p in args {
        let (stem, orig) = match p.strip_prefix('@') {
            Some(name) => (name.to_string(), synthetic(name)),
            None => {
                let stem = std::path::Path::new(&p).file_stem().unwrap().to_string_lossy().to_string();
                (stem, import(&std::fs::read(&p).unwrap()).unwrap())
            }
        };
        let e = match export(&orig, &stem) {
            Ok(e) => e,
            Err(err) => {
                println!("{stem}: EXPORT ERROR {err}");
                continue;
            }
        };
        for w in &e.warnings {
            println!("{stem}: warning: {w}");
        }
        let path = format!("{out}/{stem}.dspproj");
        std::fs::write(&path, &e.bytes).unwrap();
        let back = match import(&e.bytes) {
            Ok(b) => b,
            Err(err) => {
                println!("{stem}: RE-IMPORT ERROR {err}");
                continue;
            }
        };
        let (a, b) = (compile_ic(&orig.ic()), compile_ic(&back.ic()));
        let same = match (&a, &b) {
            (Ok(a), Ok(b)) if a.program == b.program && a.spi_map == b.spi_map && a.params == b.params => {
                "SAME"
            }
            (Ok(a), Ok(b)) if a.program == b.program && a.spi_map == b.spi_map => {
                let n = a.params.iter().zip(&b.params).filter(|(x, y)| x != y).count();
                println!("{stem}: {n} of {} param words differ", a.params.len());
                for (x, y) in a.params.iter().zip(&b.params) {
                    if x != y {
                        let name = a.spi_map.iter().find(|s| s.1 == x.0).map_or("?", |s| s.0.as_str());
                        println!("    {name}@{}: {} vs re-imported {}", x.0, x.1.to_f64(), y.1.to_f64());
                    }
                }
                "SAME program + spi_map, params differ"
            }
            (Ok(a), Ok(b)) => {
                if let Some(i) = a.program.iter().zip(&b.program).position(|(x, y)| x != y) {
                    println!(
                        "{stem}: first program difference at word {i}: `{}` vs re-imported `{}`",
                        sigma100::asm::disassemble_word(a.program[i]),
                        sigma100::asm::disassemble_word(b.program[i])
                    );
                }
                if a.spi_map != b.spi_map {
                    println!("{stem}: spi_map {:?}\n   vs {:?}", a.spi_map, b.spi_map);
                }
                let (mut wa, mut wb) = (orig.wires.clone(), back.wires.clone());
                wa.sort_by_key(|(f, t)| (f.cell, f.pin, t.cell, t.pin));
                wb.sort_by_key(|(f, t)| (f.cell, f.pin, t.cell, t.pin));
                if wa != wb {
                    println!("{stem}: wires {wa:?}\n   vs {wb:?}");
                }
                for (x, y) in orig.cells.iter().zip(&back.cells) {
                    if (&x.cell.cell_type, x.cell.repeat, x.cell.max_delay, &x.cell.tables)
                        != (&y.cell.cell_type, y.cell.repeat, y.cell.max_delay, &y.cell.tables)
                    {
                        println!("{stem}: cell {} differs after re-import", x.cell.cell_type);
                    }
                }
                "DIFFERENT"
            }
            (Err(e), _) | (_, Err(e)) => {
                println!("{stem}: compile error {e}");
                "ERROR"
            }
        };
        if let Ok(b) = &b {
            write_ours(&format!("{out}/{stem}.ours"), b);
        }
        // A SigmaStudio source project is also copied as `<stem>_src.dspproj` with our compile of its
        // import, so one SigmaStudio run checks the importer too.
        if !p.starts_with('@') {
            if let Ok(a) = &a {
                std::fs::copy(&p, format!("{out}/{stem}_src.dspproj")).unwrap();
                write_ours(&format!("{out}/{stem}_src.ours"), a);
            }
        }
        println!(
            "{stem}: {} bytes, {} cells / {} wires → re-import {} cells / {} wires, compile {}",
            e.bytes.len(),
            orig.cells.len(),
            orig.wires.len(),
            back.cells.len(),
            back.wires.len(),
            same
        );
    }
}

/// Our compile's `program_data.dat`, `spi_map.dat` and `param_data.dat` (the parameter RAM, one
/// 4-byte big-endian word per line — the format of Rt2's dump of SigmaStudio's) into `dir`.
fn write_ours(dir: &str, c: &sigma100::compile::CompiledProgram) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(format!("{dir}/program_data.dat"), c.program_data_dat()).unwrap();
    std::fs::write(format!("{dir}/spi_map.dat"), c.spi_map_dat()).unwrap();
    let words: String = c
        .param_ram_words(1024)
        .iter()
        .map(|w| format!("{:02X}{:02X}{:02X}{:02X}\r\n", w[0], w[1], w[2], w[3]))
        .collect();
    std::fs::write(format!("{dir}/param_data.dat"), words).unwrap();
}

/// SigmaStudio pin number of a cell's `k`-th input / output.
fn pin(ic: &Ic, id: u32, input: bool, k: usize) -> u16 {
    let c = &ic.cells[id as usize];
    match c.boundary {
        Some(_) => k as u16 + 1,
        None => schematic_pin(&c.cell_type, c.repeat, input, k),
    }
}

/// Wire output `out` (ordinal) of `src` to every input of `dst`.
fn feed(ic: &mut Ic, src: u32, out: usize, dst: u32) {
    let from = PinRef { cell: src, pin: pin(ic, src, false, out) };
    let c = &ic.cells[dst as usize];
    let ins = match c.boundary {
        Some(_) => 1,
        None => pin_counts(&c.cell_type, c.repeat).0,
    };
    for k in 0..ins {
        let to = PinRef { cell: dst, pin: pin(ic, dst, true, k) };
        ic.connect(from, to);
    }
}

fn synthetic(name: &str) -> Project {
    let mut ic = Ic::new();
    let input = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
    match name {
        // In ch 1 → EQ → limiter → DAC0 (signal) + DAC1 (ratio); In ch 2 → first-order filter → DAC2.
        "chain" => {
            let eq = ic.add("EQ1940Single", vec![]);
            let fo = ic.add("FistOrderSingle", vec![]);
            let lim = ic.add("limiterAlg", vec![]);
            // Listed in SigmaStudio's compile order: its link pass reaches DAC2 with the limiter.
            let d2 = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 10 });
            let d0 = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
            let d1 = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 9 });
            feed(&mut ic, input, 0, eq);
            feed(&mut ic, input, 1, fo);
            feed(&mut ic, eq, 0, lim);
            feed(&mut ic, lim, 0, d0);
            feed(&mut ic, lim, 1, d1);
            feed(&mut ic, fo, 0, d2);
        }
        // Grown cells: adder of 4, 3-input single-control mixer, 4-way splitter → 4 DACs.
        "mixers" => {
            let add = ic.add_repeated("AdderAlg", vec![], 4);
            let mix = ic.add_repeated("SingleCtrlMixer1940", vec![], 3);
            let split = ic.add_repeated("MultiCtrlSplitter", vec![], 4);
            feed(&mut ic, input, 0, add);
            feed(&mut ic, add, 0, mix);
            feed(&mut ic, mix, 0, split);
            for k in 0..4 {
                let d = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 + k as u16 });
                feed(&mut ic, split, k, d);
            }
        }
        // One of every exported settings family, each at non-default settings, fed from input 1
        // (sources stand alone); outputs left open.
        "families" => {
            let mut eq = Vec::new();
            for (class, repeat) in FAMILIES {
                let id =
                    if *repeat > 0 { ic.add_repeated(class, vec![], *repeat) } else { ic.add(class, vec![]) };
                if class.starts_with("MultCtrl") && class.contains("Del") {
                    ic.cells[id as usize].max_delay = Some(480);
                }
                feed(&mut ic, input, 0, id);
            }
            // EQ: a parametric bell and a high shelf (SigmaStudio's own types), and a custom biquad.
            use sigma100::filter::{sigma_eq, Biquad, EqBand};
            let bands = [
                (
                    EqBand::Peaking { freq: 1234.0, gain_db: 4.5, q: 2.0 },
                    -1.5,
                    sigma_eq::parametric(4.5, 1234.0, 2.0, -1.5, 48000.0),
                ),
                (
                    EqBand::HighShelf { freq: 4000.0, gain_db: -6.0, q: 0.6 },
                    0.0,
                    sigma_eq::high_shelf(
                        -6.0,
                        4000.0,
                        sigma_eq::shelf_q_to_slope(-6.0, 0.6).unwrap(),
                        0.0,
                        48000.0,
                    ),
                ),
            ];
            for (band, gain_db, bq) in bands {
                let id = ic.add("EQ1940Single", vec![]);
                ic.cells[id as usize].params = eq_params(&bq);
                feed(&mut ic, input, 0, id);
                eq.push((id, band, gain_db, bq));
            }
            let custom = Biquad { b0: 0.5, b1: 0.25, b2: 0.125, a1: -0.5, a2: 0.25 };
            let id = ic.add("EQ1940SingleS", eq_params(&custom));
            feed(&mut ic, input, 0, id);
            // Crossovers: mixed families and gains/inverts.
            use sigma100::filter::{Crossover, CrossoverEdge, CrossoverType as T};
            let mut xo = Crossover::two_way(T::LinkwitzRiley24, 150.0, 48000.0);
            xo.low = CrossoverEdge::new(T::Butterworth18, 180.0);
            xo.high = CrossoverEdge::new(T::Bessel12, 140.0);
            xo.low_gain_db = -2.0;
            xo.high_gain_db = 1.5;
            xo.low_invert = true;
            let x = ic.add_crossover("CrossoverFilter2WayAlgDP", xo);
            feed(&mut ic, input, 0, x);
            let mut xo3 = Crossover::three_way(T::LinkwitzRiley48, 300.0, 2500.0, 48000.0);
            xo3.mid_high = CrossoverEdge::new(T::Butterworth24, 2600.0);
            xo3.mid_gain_db = -3.0;
            xo3.high_invert = true;
            let x = ic.add_crossover("CrossoverFilter3WayAlgSP", xo3);
            feed(&mut ic, input, 0, x);
            // First-order filters (SigmaStudio's math): high-pass +2 dB inverted, all-pass, disabled.
            use sigma100::dspproj::{FirstOrder, FirstOrderKind as F};
            for (kind, freq, gain_db, invert, enabled) in [
                (F::HighPass, 250.0, 2.0, true, true),
                (F::AllPass, 3000.0, 0.0, false, true),
                (F::LowPass, 800.0, -3.0, false, false),
            ] {
                let fo = FirstOrder { kind, freq, gain_db, invert, enabled };
                let id = ic.add("FistOrderSingle", fo.coeffs(48000.0).to_vec());
                feed(&mut ic, input, 0, id);
            }
            return seeded(ic, &eq);
        }
        // Limiters across the threshold range, each feeding a DAC.
        "limits" => {
            use sigma100::params::{self, Ctx};
            for th in [-10.0, -24.0, -24.5, -25.0, -30.0, -60.0] {
                let layout = sigma100::support::param_layout("limiterAlg", 0);
                let mut values = layout.defaults();
                let k = params::controls("limiterAlg").iter().position(|c| c.label == "Threshold").unwrap();
                values[layout.value_index(k, 0)] = th;
                let mut p = vec![0.0; layout.names.len()];
                layout.apply(&values, Ctx::new(48000.0, 0), &mut p, true);
                let id = ic.add("limiterAlg", p);
                feed(&mut ic, input, 0, id);
            }
        }
        _ => panic!("unknown synthetic schematic {name}"),
    }
    seeded(ic, &[])
}

/// An `EQ1940*` section's coefficients in param order (`0B`, `1B`, `2B`, `1A`, `2A`; A's negated).
fn eq_params(b: &sigma100::filter::Biquad) -> Vec<f64> {
    vec![b.b0, b.b1, b.b2, -b.a1, -b.a2]
}

/// The cells of `families` (class, repeat; 0 = not growable).
const FAMILIES: &[(&str, u16)] = &[
    // Sources first: SigmaStudio emits them before anything fed from the input.
    ("sin_lookupAlg1940", 0),
    ("SawAlg", 0),
    ("DCInpAlg", 0),
    ("Gain1940AlgNS", 0),
    ("SWGain1940DBAlg", 1),
    ("ExtSWGainDB", 1),
    ("MuteNoSlewAlg", 1),
    ("MuteSWSlewAlg", 1),
    ("EQ1940Invert", 0),
    ("limiterAlg", 0),
    ("MultCtrlDelGrowAlg", 1),
    ("MultCtrlMixer1940Alg", 2),
    ("SingleCtrlMixer1940", 2),
    ("MultiCtrlSplitter", 2),
    ("SingleCtrlSplit", 2),
    ("StereoMixerAlg", 2),
    ("MonoAlg", 0),
    ("PeakRMSCombo", 0),
    ("StdRMSCompressorAlg_2ndGen", 0),
    ("TwoChannelSingleDetect", 0),
    ("MonoSingleDetectAlg", 0),
    ("MonoAlgDetectInNoPostNoHoldNoDelay", 0),
    ("MonoPeak_StResHiRange_NoExt_NoPos_2ndGen", 0),
];

/// Every plain cell of `ic` at non-default control settings (a deterministic pick inside each
/// control's range), EQ cells `eq` with their band designs; as a project.
fn seeded(ic: Ic, eq: &[(u32, sigma100::filter::EqBand, f64, sigma100::filter::Biquad)]) -> Project {
    use sigma100::curves::{GeneralCurve, StdCompressorCurve};
    use sigma100::dspproj::write_curve;
    use sigma100::params::{self, Ctx, Kind};
    let cells = ic
        .cells
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let mut cell = c.clone();
            let (mut std_curve, mut general_curve) = (None, None);
            let layout = sigma100::support::param_layout(&c.cell_type, c.repeat);
            if c.boundary.is_none()
                && c.design.is_none()
                && cell.params.is_empty()
                && !layout.names.is_empty()
            {
                let ctrls = params::controls(&c.cell_type);
                let mut values = layout.defaults();
                for (k, ctrl) in ctrls.iter().enumerate() {
                    for j in 0..layout.counts.get(k).copied().unwrap_or(0) {
                        let v = match ctrl.kind {
                            Kind::Boolean => 1.0 - ctrl.default,
                            _ => {
                                // A quarter of the way from the default to the far end of its range
                                // (kept small: some of our ranges are wider than SigmaStudio's
                                // sliders, which clamp); a delay within the delay line.
                                let far = if ctrl.default - ctrl.min > ctrl.max - ctrl.default {
                                    ctrl.min
                                } else {
                                    ctrl.max
                                };
                                let x = ctrl.default + (far - ctrl.default) * (0.25 + 0.05 * j as f64);
                                let x = match (ctrl.kind, c.max_delay) {
                                    (Kind::DelaySamples, Some(m)) => x.min(m as f64),
                                    _ => x,
                                };
                                if ctrl.kind.is_integer() {
                                    x.round()
                                } else {
                                    (x * 100.0).round() / 100.0
                                }
                            }
                        };
                        values[layout.value_index(k, j)] = v;
                    }
                }
                let mut p = vec![0.0; layout.names.len()];
                let ctx = Ctx::new(48000.0, c.repeat).with_max_delay(c.max_delay);
                layout.apply(&values, ctx, &mut p, true);
                cell.params = p;
                // Compressor curves: a soft-knee hand-drawn curve / a 4:1 standard compressor.
                let gain = ctrls
                    .iter()
                    .position(|k| k.label.eq_ignore_ascii_case("input gain"))
                    .filter(|&k| layout.counts[k] > 0)
                    .map_or(0.0, |k| values[layout.value_index(k, 0)]);
                if sigma100::dspproj::curve_family(&c.cell_type).is_some() {
                    let g = GeneralCurve {
                        points: vec![(-90.0, -90.0), (-40.0, -40.0), (-20.0, -22.5), (6.0, -12.0)],
                        soft_knee: true,
                    };
                    if write_curve(&mut cell, None, Some(&g), gain) {
                        general_curve = Some(g);
                    }
                } else {
                    let sc = StdCompressorCurve {
                        threshold_db: -12.0,
                        ratio: 4.0,
                        expander_ratio: 1.0,
                        knee: 10.0,
                    };
                    if write_curve(&mut cell, Some(&sc), None, gain) {
                        std_curve = Some(sc);
                    }
                }
            }
            let sections = eq
                .iter()
                .filter(|e| e.0 == c.id)
                .map(|&(_, band, gain_db, biquad)| sigma100::dspproj::EqSection {
                    band: Some(band),
                    gain_db,
                    biquad,
                    row: vec![],
                })
                .collect();
            ImportedCell {
                cell,
                name: c.cell_type.clone(),
                pos: (100.0 + 160.0 * (i % 8) as f32, 100.0 + 120.0 * (i / 8) as f32),
                supported: true,
                eq: sections,
                crossover_links: (false, false),
                std_curve,
                general_curve,
                ..Default::default()
            }
        })
        .collect();
    let wires = ic.nets.iter().flat_map(|n| n.to.iter().map(move |t| (n.from, *t))).collect();
    Project { cells, wires, ..Default::default() }
}
