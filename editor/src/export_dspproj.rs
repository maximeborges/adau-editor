//! Exporting the document as a SigmaStudio `.dspproj` (File ▸ Export SigmaStudio Project…).

use super::*;
use sigma100::dspproj;

/// Inverse of the import's position spread (`import::POS_SCALE`): SigmaStudio's blocks are narrower.
const POS_SCALE: (f32, f32) = (2.5, 1.8);

/// An EQ design's bands as SigmaStudio filter rows (the exporter keeps a row only when SigmaStudio
/// recomputes it to the cell's coefficients; Q-parameterised shelves and band-pass/stop — adau-editor
/// additions — go out as custom coefficients).
fn eq_sections(d: &EqDesign) -> Vec<dspproj::EqSection> {
    d.bands
        .iter()
        .map(|b| {
            let [b0, b1, b2, a1, a2] = eq_biquad(b);
            let width = b.width_mode();
            let (f, w) = (b.freq_hz, b.q);
            let mut row: Vec<(&str, f64)> = match b.kind {
                EqType::Peaking => vec![("Type", 0.0), ("Boost1", b.gain_db), ("Q", w)],
                EqType::LowShelf | EqType::HighShelf if width == Some(EqWidth::Slope) => vec![
                    ("Type", 1.0),
                    ("ShelvingType", (b.kind == EqType::HighShelf) as u8 as f64),
                    ("Boost1", b.gain_db),
                    ("Slope", w),
                ],
                EqType::LowPass => vec![("Type", 2.0), ("GeneralType", 0.0), ("Q", w)],
                EqType::HighPass => vec![("Type", 2.0), ("GeneralType", 1.0), ("Q", w)],
                EqType::Bandpass if width == Some(EqWidth::Octaves) => {
                    vec![("Type", 2.0), ("GeneralType", 2.0), ("Q", w)]
                }
                EqType::BandStop if width == Some(EqWidth::Octaves) => {
                    vec![("Type", 2.0), ("GeneralType", 3.0), ("Q", w)]
                }
                EqType::BesselLowPass => vec![("Type", 3.0), ("BandPassType", 0.0)],
                EqType::BesselHighPass => vec![("Type", 3.0), ("BandPassType", 1.0)],
                EqType::ButterworthLowPass => vec![("Type", 3.0), ("BandPassType", 2.0)],
                EqType::ButterworthHighPass => vec![("Type", 3.0), ("BandPassType", 3.0)],
                EqType::AllPass => vec![("Type", 7.0), ("Q", w)],
                EqType::PeakingBandPass => vec![("Type", 8.0), ("Q", w)],
                EqType::Notch => vec![("Type", 9.0), ("Q", w)],
                _ => vec![],
            };
            if !row.is_empty() {
                row.extend([
                    ("Frequency1", f),
                    ("Gain", b.level_db),
                    ("FilterEnable", (!b.bypass) as u8 as f64),
                    ("PhaseShifted", 0.0),
                ]);
            }
            dspproj::EqSection {
                band: None,
                gain_db: b.level_db,
                biquad: sigma100::filter::Biquad { b0, b1, b2, a1, a2 },
                row: row.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
            }
        })
        .collect()
}

impl App {
    /// The document as an engine-level SigmaStudio project: cells in node order (the compile
    /// order), their canvas positions, wires and the hardware registers.
    pub(crate) fn dspproj_project(&self) -> dspproj::Project {
        let ic = self.build_ic();
        // Sub-diagrams go out flattened: each engine cell comes from a code-emitting node, or from
        // a Switch / Case container (its selector + muxes, placed at the container).
        let node_of = self.cell_owners();
        let cells = ic
            .cells
            .iter()
            .enumerate()
            .map(|(i, cell)| {
                let node = node_of.get(i).and_then(|&n| self.nodes.get(n));
                // A switch's cells stack down from the container's place.
                let nth =
                    node_of[..i.min(node_of.len())].iter().filter(|&&o| Some(&o) == node_of.get(i)).count();
                let pos = node.map_or((0.0, 0.0), |n| {
                    (n.pos.x / POS_SCALE.0, (n.pos.y + 90.0 * nth as f32) / POS_SCALE.1)
                });
                let links =
                    node.and_then(|n| n.xover.as_ref()).map_or((true, false), |x| (x.link_low, x.link_high));
                dspproj::ImportedCell {
                    cell: cell.clone(),
                    name: cell.cell_type.clone(),
                    pos: (pos.0.round(), pos.1.round()),
                    supported: true,
                    eq: node.and_then(|n| n.eq.as_ref()).map(eq_sections).unwrap_or_default(),
                    crossover_links: links,
                    std_curve: node.and_then(|n| n.curve),
                    general_curve: node.and_then(|n| n.gcurve.clone()),
                    first_order: None,
                }
            })
            .collect();
        let wires = ic.nets.iter().flat_map(|n| n.to.iter().map(move |t| (n.from, *t))).collect();
        let registers = self.hw.all_regs().iter().map(|r| (r.addr, r.value)).collect();
        dspproj::Project { cells, wires, registers, ..Default::default() }
    }

    /// Ask for a file name and write the document as a SigmaStudio project.
    pub(crate) fn export_dspproj(&mut self) {
        let mut dlg = rfd::FileDialog::new()
            .set_title("Export SigmaStudio project")
            .add_filter("SigmaStudio project", &["dspproj"]);
        if let Some(p) = &self.project_path {
            if let Some(dir) = p.parent() {
                dlg = dlg.set_directory(dir);
            }
            if let Some(stem) = p.file_stem() {
                dlg = dlg.set_file_name(format!("{}.dspproj", stem.to_string_lossy()));
            }
        }
        let Some(path) = dlg.save_file() else {
            self.set_status("Export cancelled (no file chosen).");
            return;
        };
        let path = with_dspproj_extension(path);
        let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let result = dspproj::export(&self.dspproj_project(), &name)
            .and_then(|e| {
                crate::project::write_atomic(&path, &e.bytes).map(|_| e).map_err(|err| err.to_string())
            })
            .map(|mut e| {
                // SigmaStudio has no optimised cells: the export is the design as Compatible builds it.
                if self.compiler == CompilerMode::Optimised {
                    e.warnings.insert(
                        0,
                        "the project uses the Optimised compiler; SigmaStudio gets the Compatible \
                         (SigmaStudio-exact) design, which takes more instructions"
                            .into(),
                    );
                }
                // SigmaStudio's own delay can't do 0 (it reads its line before writing it).
                if self.nodes.iter().any(|n| n.has_zero_delay()) {
                    e.warnings.push(
                        "a Delay is set to 0 samples, which SigmaStudio's delay doesn't pass straight \
                         through (it plays stale data); set it to 1 sample there or remove it"
                            .into(),
                    );
                }
                e
            });
        match result {
            Ok(e) if e.warnings.is_empty() => self.set_status(format!("Exported {}", path.display())),
            Ok(e) => self.set_status(format!(
                "Exported {} with {} note(s): {}",
                path.display(),
                e.warnings.len(),
                e.warnings.join("; ")
            )),
            Err(err) => self.set_status(format!("Couldn't export {}: {err}", path.display())),
        }
    }
}

/// The export always gets a `.dspproj` extension: any other one is kept and `.dspproj` appended, so
/// typing `speaker.adauproj` can never overwrite the native project with SigmaStudio data.
fn with_dspproj_extension(path: std::path::PathBuf) -> std::path::PathBuf {
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("dspproj")) {
        return path;
    }
    let mut s = path.into_os_string();
    s.push(".dspproj");
    s.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_path_always_ends_in_dspproj() {
        use std::path::PathBuf;
        let ext = |p: &str| with_dspproj_extension(PathBuf::from(p));
        assert_eq!(ext("/d/speaker"), PathBuf::from("/d/speaker.dspproj"));
        assert_eq!(ext("/d/speaker.dspproj"), PathBuf::from("/d/speaker.dspproj"));
        assert_eq!(ext("/d/speaker.DSPPROJ"), PathBuf::from("/d/speaker.DSPPROJ"));
        assert_eq!(ext("/d/speaker.adauproj"), PathBuf::from("/d/speaker.adauproj.dspproj"));
        assert_eq!(ext("/d/v1.2"), PathBuf::from("/d/v1.2.dspproj"));
    }

    /// The demo document exports to a project that imports back to the same schematic.
    #[test]
    fn demo_exports_and_imports_back() {
        let app = App::new_demo(); // In -> EQ -> Out
        let p = app.dspproj_project();
        let e = dspproj::export(&p, "demo").unwrap();
        assert!(e.warnings.is_empty(), "{:?}", e.warnings);
        let back = dspproj::import(&e.bytes).unwrap();
        let (a, b) = (
            sigma100::compile::compile_ic(&p.ic()).unwrap(),
            sigma100::compile::compile_ic(&back.ic()).unwrap(),
        );
        assert_eq!(a.program, b.program);
        assert_eq!(a.spi_map, b.spi_map);
        assert_eq!(a.params, b.params, "settings survive the round trip");
    }

    /// Every EQ type of the editor exports to a SigmaStudio row (or custom coefficients) that
    /// SigmaStudio's own math turns back into the same coefficients.
    #[test]
    fn eq_bands_export_value_exact() {
        let mut app = App::new_demo();
        let i = app.nodes.iter().position(|n| n.eq.is_some()).expect("demo has an EQ");
        for kind in crate::designs::EQ_TYPES.iter().copied() {
            let mut band = EqBand::new(kind, 1500.0, 3.0);
            band.level_db = -1.0;
            let mut d = app.nodes[i].eq.clone().unwrap();
            d.bands[0] = band;
            app.nodes[i].eq = Some(d);
            let d = app.nodes[i].eq.clone().unwrap();
            App::write_eq_params(&mut app.nodes[i].params, &d);
            let p = app.dspproj_project();
            let e = dspproj::export(&p, "eq").unwrap();
            let back = dspproj::import(&e.bytes).unwrap();
            let (a, b) = (
                sigma100::compile::compile_ic(&p.ic()).unwrap(),
                sigma100::compile::compile_ic(&back.ic()).unwrap(),
            );
            assert_eq!(a.params, b.params, "{kind:?}");
        }
    }
}
