//! Importing SigmaStudio `.dspproj` projects into an editor document.

use super::*;
use sigma100::dspproj;

/// SigmaStudio's blocks are much narrower than ours: spread imported positions out (more across
/// than down) so blocks don't overlap.
const POS_SCALE: (f32, f32) = (2.5, 1.8);

/// The editor pin index of SigmaStudio pin `p` (its `_P{n}` number) on a node.
fn ordinal(kind: &project::KindDoc, repeat: u16, is_input: bool, p: u16) -> Option<u16> {
    match kind {
        project::KindDoc::Input | project::KindDoc::Output { .. } => p.checked_sub(1),
        project::KindDoc::Group | project::KindDoc::PortIn { .. } | project::KindDoc::PortOut { .. } => {
            p.checked_sub(1)
        }
        project::KindDoc::Cell { class } => {
            let (ins, outs) = sigma100::support::pin_counts(class, repeat);
            let n = if is_input { ins } else { outs };
            (0..n)
                .find(|&o| sigma100::support::schematic_pin(class, repeat, is_input, o) == p)
                .map(|o| o as u16)
        }
    }
}

/// The editor EQ band showing an imported section (flat when it has no editable shape).
fn eq_band(section: &dspproj::EqSection) -> EqBand {
    use sigma100::filter::EqBand as B;
    let flat = |freq_hz| EqBand::new(EqType::Peaking, freq_hz, 0.0);
    // The imported section is expressed as RBJ Q, whatever SigmaStudio's default width unit for the type.
    let band = |kind, freq_hz, gain_db, q| {
        let mut b = EqBand::new(kind, freq_hz, gain_db);
        if b.width.is_some() {
            b.width = Some(EqWidth::Q);
        }
        b.q = q;
        b
    };
    match section.band {
        Some(B::Peaking { freq, gain_db, q }) => band(EqType::Peaking, freq, gain_db, q),
        Some(B::LowShelf { freq, gain_db, q }) => band(EqType::LowShelf, freq, gain_db, q),
        Some(B::HighShelf { freq, gain_db, q }) => band(EqType::HighShelf, freq, gain_db, q),
        Some(B::LowPass { freq, q }) => band(EqType::LowPass, freq, 0.0, q),
        Some(B::HighPass { freq, q }) => band(EqType::HighPass, freq, 0.0, q),
        Some(B::BandPass { freq, q }) => band(EqType::Bandpass, freq, 0.0, q),
        Some(B::Notch { freq, q }) => band(EqType::Notch, freq, 0.0, q),
        Some(B::AllPass { freq, .. }) => flat(freq),
        _ => flat(1000.0),
    }
}

/// An editor document holding an imported SigmaStudio project. Also returns notes on anything the
/// editor itself couldn't represent.
pub(crate) fn document_from_import(
    p: &dspproj::Project,
    emit_registers: bool,
) -> (project::ProjectFile, Vec<String>) {
    use project::*;
    let mut notes = Vec::new();
    let nodes: Vec<NodeDoc> = p
        .cells
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let cell = &c.cell;
            let kind = match &cell.boundary {
                Some(sigma100::schematic::Boundary::In { .. }) => KindDoc::Input,
                Some(sigma100::schematic::Boundary::Out { digout }) => KindDoc::Output { digout: *digout },
                None => KindDoc::Cell { class: cell.cell_type.clone() },
            };
            let crossover = cell.design.map(|xo| CrossoverDesign {
                xo,
                link_low: c.crossover_links.0,
                link_high: c.crossover_links.1,
            });
            let eq = (!c.eq.is_empty() && is_eq(&cell.cell_type)).then(|| {
                let mut d = EqDesign::new(eq_band_count(&cell.cell_type).max(c.eq.len()));
                for (k, s) in c.eq.iter().enumerate() {
                    if let Some(slot) = d.bands.get_mut(k) {
                        *slot = eq_band(s);
                    }
                }
                d
            });
            if c.eq.iter().any(|s| matches!(s.band, Some(sigma100::filter::EqBand::AllPass { .. }))) {
                notes.push(format!(
                    "{}: all-pass sections are kept as imported but show as flat bands in the EQ editor",
                    c.name
                ));
            }
            NodeDoc {
                id: i as u32,
                kind,
                pos: [c.pos.0 * POS_SCALE.0, c.pos.1 * POS_SCALE.1],
                params: cell.params.clone(),
                repeat: cell.repeat,
                crossover,
                eq,
                first_order: None,
                multiband_eq: None,
                limiter: None,
                controls: Vec::new(),
                tables: cell.tables.clone(),
                max_delay: cell.max_delay,
                curve: None,
                general_curve: None,
                curve_breakpoints: None,
                parent: None,
                case: 0,
                label: String::new(),
                switch: None,
                selector: None,
                input_labels: Vec::new(),
                // SigmaStudio projects keep their SigmaStudio cells (no automatic conversion).
                native: None,
            }
        })
        .collect();
    let mut wires = Vec::new();
    for (from, to) in &p.wires {
        let (Some(f), Some(t)) = (nodes.get(from.cell as usize), nodes.get(to.cell as usize)) else {
            continue;
        };
        let (Some(fp), Some(tp)) =
            (ordinal(&f.kind, f.repeat, false, from.pin), ordinal(&t.kind, t.repeat, true, to.pin))
        else {
            continue;
        };
        wires.push(WireDoc {
            from: PinDoc { node: from.cell, pin: fp },
            to: PinDoc { node: to.cell, pin: tp },
            elbow: true,
            bend: None,
            route: Vec::new(),
        });
    }
    let mut hw = HardwareConfig::default();
    for &(addr, value) in &p.registers {
        hw.set_reg(addr, value);
    }
    let hardware = HardwareDoc {
        emit_registers,
        registers: hw.all_regs().iter().map(|r| RegisterDoc { addr: r.addr, value: r.value }).collect(),
    };
    // A board tuned by a microcontroller writes parameters at SigmaStudio's addresses: keep them
    // (SigmaStudio's own program) until the user says the board has none.
    let mut file = ProjectFile::new(nodes, wires, hardware);
    file.compiler = CompilerDoc::Compatible;
    (file, notes)
}

impl App {
    /// Rebuild SigmaStudio's hierarchy boards as sub-diagrams around the imported nodes (node `k` =
    /// imported cell `k`), innermost first, so each board's nodes and inner boards are grouped
    /// together. Grouping keeps the compile unchanged; a board with nothing in it is left out.
    pub(crate) fn apply_boards(&mut self, boards: &[dspproj::Board]) {
        let depth = |mut b: usize| {
            let mut d = 0;
            while let Some(p) = boards[b].parent.filter(|_| d < boards.len()) {
                b = p;
                d += 1;
            }
            d
        };
        let mut order: Vec<usize> = (0..boards.len()).collect();
        order.sort_by_key(|&b| std::cmp::Reverse(depth(b)));
        let mut group_of: std::collections::HashMap<usize, u32> = Default::default();
        let status = self.status.clone();
        for b in order {
            let board = &boards[b];
            let mut ids: Vec<u32> =
                board.cells.iter().filter_map(|&c| self.nodes.get(c as usize).map(|n| n.id)).collect();
            ids.extend(
                (0..boards.len()).filter(|&c| boards[c].parent == Some(b)).filter_map(|c| group_of.get(&c)),
            );
            self.sel_nodes =
                self.nodes.iter().enumerate().filter(|(_, n)| ids.contains(&n.id)).map(|(i, _)| i).collect();
            if self.sel_nodes.is_empty() {
                continue;
            }
            let Some(g) = self.group_selection() else { continue };
            self.nodes[g].label = board.name.clone();
            self.nodes[g].pos = Pos2::new(board.pos.0 * POS_SCALE.0, board.pos.1 * POS_SCALE.1);
            group_of.insert(b, self.nodes[g].id);
        }
        self.sel_nodes.clear();
        self.status = status;
    }

    /// Import a SigmaStudio project as a new, unsaved document.
    pub(crate) fn import_dspproj(&mut self, path: std::path::PathBuf) {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let imported = std::fs::read(&path).map_err(|e| e.to_string()).and_then(|b| dspproj::import(&b));
        let p = match imported {
            Ok(p) => p,
            Err(e) => {
                self.set_status(format!("Couldn't import {}: {e}", path.display()));
                return;
            }
        };
        let (doc, notes) = document_from_import(&p, self.hw.emit_registers);
        let cells = doc.nodes.len();
        let dropped = self.apply_doc(doc);
        self.apply_boards(&p.boards);
        self.project_path = None;
        // Imported = not saved yet: the title shows the unsaved marker until it's saved as .adauproj.
        self.saved_sig = 0;
        self.reset_history();
        let mut warnings = p.warnings;
        warnings.extend(notes);
        if dropped > 0 {
            warnings.push(format!("{dropped} wire(s) to unsupported placeholder cells were dropped"));
        }
        let report = if warnings.is_empty() { "" } else { " — see the import report" };
        self.set_status(format!(
            "Imported {name}: {cells} cell(s){report}. Keeping SigmaStudio's parameter addresses \
             (Tools ▸ Compiler; untick for a smaller program if no microcontroller tunes the board). \
             Save it to keep it as an adau-editor project."
        ));
        self.import_report = (!warnings.is_empty()).then_some((name, warnings));
    }

    /// The report of the last import's warnings, until dismissed.
    pub(crate) fn import_report_window(&mut self, ctx: &egui::Context) {
        let Some((name, warnings)) = self.import_report.clone() else { return };
        let mut open = true;
        let mut close = false;
        egui::Window::new("SigmaStudio import report")
            .open(&mut open)
            .collapsible(false)
            .default_width(460.0)
            .show(ctx, |ui| {
                ui.label(format!("{name} was imported with {} note(s):", warnings.len()));
                ui.separator();
                egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                    for w in &warnings {
                        ui.label(format!("• {w}"));
                    }
                });
                ui.separator();
                if ui.button("Close").clicked() {
                    close = true;
                }
            });
        if !open || close {
            self.import_report = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::re_testdata;

    /// Importing through the editor (positions, pin ordinals, designs) keeps the schematic exact:
    /// the editor's own schematic compiles to SigmaStudio's program for the 2.1 reference project.
    #[test]
    #[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
    fn reference_2_1_imports_through_the_editor_byte_exact() {
        let cfg = std::env::temp_dir().join(format!("adau-editor-test-import-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &cfg);
        let mut app = App::new();
        app.import_dspproj(re_testdata::path("dspproj/factory_board.dspproj"));
        assert_eq!(app.nodes.len(), 81);
        assert_eq!(app.wires.len(), 9);
        assert!(app.project_path.is_none() && app.is_dirty(), "imported projects start unsaved");
        let c = compile::compile_ic(&app.build_ic()).unwrap();
        let want = re_testdata::program_words("program_data.dat");
        assert_eq!(c.program, want);
        // What Download sends keeps SigmaStudio's addresses too: imports compile its own program.
        assert_eq!(app.compiler, CompilerMode::Compatible);
        let (sent, _) =
            sigma100::optimise::compile_with(&app.build_ic(), app.compiler, app.compile_options()).unwrap();
        assert_eq!(sent.program, want);
        assert!(app.nodes.iter().any(|n| n.xover.is_some()), "crossover design imported");
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// An imported project keeps SigmaStudio's parameter addresses (a microcontroller on the board
    /// may write them), in the editor and in the saved project; the user can untick it.
    #[test]
    fn imports_keep_sigmastudio_parameter_addresses() {
        let cfg = std::env::temp_dir().join(format!("adau-editor-test-import-mode-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &cfg);
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../engine/tests/data/dspproj/gains.dspproj");
        let mut app = App::new();
        assert_eq!(app.compiler, CompilerMode::Optimised, "new projects: the smaller program");
        app.import_dspproj(path);
        assert_eq!(app.compiler, CompilerMode::Compatible, "{}", app.status);
        assert_eq!(app.to_doc().compiler, project::CompilerDoc::Compatible, "saved with the project");
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// Hierarchy boards come in as sub-diagrams (nested too) and the program stays byte-exact.
    #[test]
    #[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
    fn boards_import_as_sub_diagrams() {
        let cfg = std::env::temp_dir().join(format!("adau-editor-test-import3-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &cfg);
        let mut p = dspproj::import(&re_testdata::read("dspproj/factory_board.dspproj")).unwrap();
        let flat = compile::compile_ic(&p.ic()).unwrap();
        // The 2.1 reference project has no boards: draw its crossovers + adder in one, the second crossover in another.
        let xo: Vec<u32> = (0..p.cells.len() as u32)
            .filter(|&i| p.cells[i as usize].cell.cell_type.starts_with("Crossover"))
            .collect();
        let adder = p.cells.iter().position(|c| c.cell.cell_type == "AdderAlg").unwrap() as u32;
        p.boards = vec![
            dspproj::Board {
                name: "Bass".into(),
                pos: (10.0, 20.0),
                parent: None,
                cells: vec![xo[0], adder],
            },
            dspproj::Board { name: "Inner".into(), pos: (0.0, 0.0), parent: Some(0), cells: vec![xo[1]] },
        ];
        let (doc, _) = document_from_import(&p, false);
        let mut app = App::new();
        app.apply_doc(doc);
        app.apply_boards(&p.boards);
        let groups: Vec<&Node> = app.nodes.iter().filter(|n| matches!(n.kind, Kind::Group)).collect();
        assert_eq!(groups.len(), 2);
        let bass = groups.iter().find(|g| g.label == "Bass").unwrap();
        let inner = groups.iter().find(|g| g.label == "Inner").unwrap();
        assert_eq!(inner.parent, Some(bass.id));
        let grouped = compile::compile_ic(&app.build_ic()).unwrap();
        assert_eq!(grouped.program, flat.program);
        assert_eq!(grouped.params, flat.params);
        let _ = std::fs::remove_dir_all(cfg);
    }

    #[test]
    fn import_errors_leave_the_document_alone() {
        let cfg = std::env::temp_dir().join(format!("adau-editor-test-import2-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &cfg);
        let mut app = App::new();
        let before = app.nodes.len();
        // Not a .dspproj (BinaryFormatter) stream.
        let junk = cfg.join("not-a-project.dspproj");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(&junk, b"\x01\x00\x05\x00\x08\x1c not a SigmaStudio project").unwrap();
        app.import_dspproj(junk);
        assert_eq!(app.nodes.len(), before);
        assert!(app.status.contains("Couldn't import"));
        let _ = std::fs::remove_dir_all(cfg);
    }
}
