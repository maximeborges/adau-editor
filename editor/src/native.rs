//! Native blocks in the editor (engine side: `sigma100::native`, docs/internals/NATIVE.md).
//!
//! A native block is a `Kind::Cell("Native.<Name>")` node whose typed settings sit in
//! [`Node::native`]. Its pins come from the generator, its panel is generic (the block's structural
//! settings and tunable controls), and `build_ic` hands the settings to `Ic::add_native`. A block
//! this build doesn't know (a file from a newer version) loads as an unsupported placeholder: its
//! settings are kept verbatim in [`Node::native_raw`] and saved back unchanged, its pins follow the
//! wires saved with it, and compiling reports it on the node.

use super::*;
use sigma100::native::{self as nat, NativeBlock, SettingKind};

/// Most pins a placeholder takes from its saved wires (a corrupt file can name any pin number).
const PLACEHOLDER_MAX_PINS: usize = 64;

/// A native block's canvas title: its registry name, except a first-order block set to the DC
/// blocker, which is that preset.
pub(crate) fn native_title(b: &NativeBlock) -> String {
    match b {
        NativeBlock::FirstOrder(f) if f.kind == nat::first_order::FirstOrderType::DcBlock => {
            "DC blocker".to_string()
        }
        _ => nat::info(b.class()).map_or_else(|| b.class().to_string(), |i| i.name.to_string()),
    }
}

impl Node {
    /// A native-class node without settings this build can use (made by a newer version).
    pub(crate) fn is_native_placeholder(&self) -> bool {
        matches!(&self.kind, Kind::Cell(c) if nat::is_native(c)) && self.native.is_none()
    }

    /// Take a native block's stored settings (see `project::NativeDoc`). Settings on a node that
    /// isn't native are dropped; a registered class without usable settings (none, or another
    /// block's) starts from its defaults; unreadable settings are kept verbatim (a placeholder).
    pub(crate) fn load_native(&mut self, doc: Option<project::NativeDoc>) {
        self.native = None;
        self.native_raw = None;
        let Kind::Cell(class) = &self.kind else { return };
        if !nat::is_native(class) {
            return;
        }
        match doc {
            Some(project::NativeDoc::Known(mut b)) if b.class() == class => {
                b.generator_mut().sanitize();
                self.native = Some(b);
            }
            Some(project::NativeDoc::Unknown(raw)) => self.native_raw = Some(raw),
            _ => self.native = NativeBlock::default_for(class, 1),
        }
        self.refresh_native();
    }

    /// Re-derive a native node's pins and parameters from its settings (no-op for other nodes).
    /// `params` mirror the generator's coefficient values, so the saved file and the raw view show
    /// what compiles; the engine itself reads the settings. A placeholder starts with no pins
    /// ([`fit_placeholder_pins`] gives it its wires' pins).
    pub(crate) fn refresh_native(&mut self) {
        let Kind::Cell(class) = &self.kind else { return };
        if !nat::is_native(class) {
            return;
        }
        self.repeat = 0;
        match &self.native {
            Some(b) => {
                let (ins, outs) = b.generator().pins();
                (self.ins, self.outs) = (ins.len(), outs.len());
                self.params = b.generator().coeff_values();
            }
            None => (self.ins, self.outs) = (0, 0),
        }
    }

    /// The base names of the coefficients this native block declares with its actual settings
    /// (`compile::coeff_names`), in parameter order: `gain` or `gain_ch1..N`.
    pub(crate) fn native_coeff_names(&self) -> Vec<String> {
        let Some(b) = &self.native else { return Vec::new() };
        let cell = sigma100::schematic::CellInstance {
            cell_type: b.class().to_string(),
            native: Some(b.clone()),
            ..Default::default()
        };
        compile::coeff_names(&cell).unwrap_or_default()
    }
}

/// Give each unsupported placeholder among `nodes` the pins its saved `wires` use (growing only,
/// so pasting next to an existing placeholder never takes pins away), so those wires survive a
/// load / save round trip.
pub(crate) fn fit_placeholder_pins(
    nodes: &mut [Node],
    index: &std::collections::HashMap<u32, usize>,
    wires: &[project::WireDoc],
) {
    for w in wires {
        for (end, input) in [(&w.from, false), (&w.to, true)] {
            let Some(n) = index.get(&end.node).and_then(|&i| nodes.get_mut(i)) else { continue };
            if !n.is_native_placeholder() || end.pin as usize >= PLACEHOLDER_MAX_PINS {
                continue;
            }
            let count = if input { &mut n.ins } else { &mut n.outs };
            *count = (*count).max(end.pin as usize + 1);
        }
    }
}

impl App {
    /// Set structural setting `k` of native node `i` (a program change: Live re-downloads). Pins
    /// are re-derived; channels keep their pin indices (inputs, then outputs, by channel), so only
    /// wires on removed pins go.
    pub(crate) fn set_native_setting(&mut self, i: usize, k: usize, value: u32) {
        let Some(b) = self.nodes.get_mut(i).and_then(|n| n.native.as_mut()) else { return };
        if !b.generator_mut().set_setting(k, value) {
            return;
        }
        self.nodes[i].refresh_native();
        let (ins, outs) = (self.nodes[i].ins, self.nodes[i].outs);
        self.wires.retain(|w| !((w.to.0 == i && w.to.1 >= ins) || (w.from.0 == i && w.from.1 >= outs)));
        self.sel_wires.clear();
    }

    /// Set tunable control `k` of native node `i`: only parameter words change, so Live tuning
    /// writes them (safeload) without a re-download.
    pub(crate) fn set_native_control(&mut self, i: usize, k: usize, value: f64) {
        let Some(b) = self.nodes.get_mut(i).and_then(|n| n.native.as_mut()) else { return };
        if b.generator_mut().set_control(k, value) {
            self.nodes[i].refresh_native();
        }
    }

    /// Why native node `i` can't be used, for its "!" badge and panel (`None` when it can).
    pub(crate) fn native_note(&self, i: usize) -> Option<String> {
        let n = self.nodes.get(i)?;
        if !n.is_native_placeholder() {
            return None;
        }
        let Kind::Cell(class) = &n.kind else { return None };
        Some(format!(
            "{class} is a native block this version of adau-editor can't read (saved by a newer \
             version?). It can't be compiled here; its settings are kept unchanged when you save."
        ))
    }

    /// The Properties panel of native node `i`: what it is, its structural settings, its controls,
    /// how the compiler mode builds it, and the coefficients it declares.
    pub(crate) fn native_props(&mut self, ui: &mut egui::Ui, i: usize) {
        if let Some(note) = self.native_note(i) {
            ui.label(egui::RichText::new(format!("⚠ {note}")).color(Color32::from_rgb(235, 175, 60)));
            return;
        }
        let Some(block) = self.nodes[i].native.clone() else { return };
        let g = block.generator();
        if let Some(info) = nat::info(g.class()) {
            ui.label(egui::RichText::new(info.description).weak());
            ui.add_space(4.0);
        }
        let id = self.nodes[i].id;
        // Structural settings (each change rebuilds the program).
        for (k, s) in g.settings().iter().enumerate() {
            let Some(cur) = g.setting_value(k) else { continue };
            let mut v = cur;
            ui.horizontal(|ui| {
                let resp = match &s.kind {
                    SettingKind::Flag => {
                        let mut on = cur != 0;
                        let r = ui.checkbox(&mut on, &s.label);
                        v = on as u32;
                        r
                    }
                    // Long ranges (a delay line's length) as a number field.
                    SettingKind::Count { min, max } if max - min > 32 => {
                        ui.label(&s.label);
                        ui.add(egui::DragValue::new(&mut v).range(*min..=*max).update_while_editing(false))
                    }
                    SettingKind::Count { min, max } => {
                        ui.label(&s.label);
                        egui::ComboBox::from_id_salt(("native_setting", id, k))
                            .selected_text(cur.to_string())
                            .show_ui(ui, |ui| {
                                for n in *min..=*max {
                                    ui.selectable_value(&mut v, n, n.to_string());
                                }
                            })
                            .response
                    }
                    SettingKind::Choice(options) => {
                        ui.label(&s.label);
                        egui::ComboBox::from_id_salt(("native_setting", id, k))
                            .selected_text(options.get(cur as usize).map_or("?", String::as_str))
                            .show_ui(ui, |ui| {
                                for (n, o) in options.iter().enumerate() {
                                    ui.selectable_value(&mut v, n as u32, o);
                                }
                            })
                            .response
                    }
                };
                resp.on_hover_text(s.help);
            });
            if v != cur {
                self.set_native_setting(i, k, v);
                // The panel follows the new settings next frame.
                return;
            }
        }
        ui.separator();
        // Tunable controls (parameter words only: live-tunable).
        for (k, c) in g.controls().iter().enumerate() {
            let Some(cur) = g.control_value(k) else { continue };
            let mut v = cur;
            ui.horizontal(|ui| {
                ui.label(&c.label);
                let unit = c.unit.map(|u| format!(" {u}")).unwrap_or_default();
                ui.add(
                    egui::Slider::new(&mut v, c.min..=c.max)
                        .update_while_editing(false)
                        .clamping(egui::SliderClamping::Never)
                        .suffix(unit),
                )
                .on_hover_text(format!(
                    "{} … {} (the coefficient holds {} … {})",
                    c.min, c.max, c.hard_min, c.hard_max
                ));
            });
            let v = if v.is_finite() { v.clamp(c.hard_min, c.hard_max) } else { cur };
            if v != cur {
                self.set_native_control(i, k, v);
            }
        }
        ui.add_space(4.0);
        // MCU code depends on parameter names and addresses: say which ones this mode produces.
        let r = g.reference();
        let mut classes: Vec<(&str, usize)> = Vec::new();
        for c in &r.ic.cells {
            match classes.iter_mut().find(|(n, _)| *n == c.cell_type) {
                Some((_, count)) => *count += 1,
                None => classes.push((&c.cell_type, 1)),
            }
        }
        let cells: Vec<String> = classes.iter().map(|(c, n)| format!("{n} × {}", cell_title(c))).collect();
        let note = match self.compiler {
            CompilerMode::Compatible => format!(
                "Compatible compiler: built as SigmaStudio cells ({}), so its parameter names and \
                 addresses are SigmaStudio's. Switch to Optimised (Tools › Compiler) to build it from \
                 its own, leaner code.",
                cells.join(", ")
            ),
            CompilerMode::Optimised => format!(
                "Optimised compiler: built from its own code. In Compatible mode it is built as \
                 SigmaStudio cells ({}), with SigmaStudio's parameter names and addresses: an MCU \
                 must use the map of the mode it was built against.",
                cells.join(", ")
            ),
        };
        ui.label(egui::RichText::new(note).weak().small());
        egui::CollapsingHeader::new("Advanced (coefficients)").id_salt(("native_coeffs", id)).show(
            ui,
            |ui| {
                let names = self.nodes[i].native_coeff_names();
                for (name, v) in names.iter().zip(&self.nodes[i].params) {
                    ui.label(egui::RichText::new(format!("{name}: {v:.6}")).monospace().small().weak())
                        .on_hover_text("Computed from the controls above");
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sigma100::native::Gain;

    fn test_app(tag: &str) -> (App, std::path::PathBuf) {
        let cfg = std::env::temp_dir().join(format!("adau-editor-test-native-{tag}-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &cfg);
        (App::new(), cfg)
    }

    fn wire(app: &mut App, from: PinAddr, to: PinAddr) {
        app.wires.push(Wire { from, to, elbow: false, bend: None, route: Vec::new() });
    }

    /// In → Native.Gain (`channels`, `linked`) → one output per channel, every channel wired.
    fn gain_doc(app: &mut App, channels: u16, linked: bool) -> usize {
        app.reset_document();
        app.add_node_at(Kind::In { mode: InMode::I2s }, Pos2::ZERO);
        app.add_node_at(Kind::Cell(nat::gain::CLASS.into()), Pos2::new(200.0, 0.0));
        let g = app.nodes.len() - 1;
        app.set_native_setting(g, 0, channels as u32);
        app.set_native_setting(g, 1, linked as u32);
        for (ch, &(_, digout)) in DIGOUTS.iter().enumerate().take(channels as usize) {
            wire(app, (0, ch), (g, ch));
            app.add_node_at(Kind::Out { digout }, Pos2::new(400.0, 40.0 * ch as f32));
            let out = app.nodes.len() - 1;
            wire(app, (g, ch), (out, 0));
        }
        g
    }

    fn gain_of(app: &App, i: usize) -> &Gain {
        match app.nodes[i].native.as_ref() {
            Some(NativeBlock::Gain(g)) => g,
            other => panic!("not a gain: {other:?}"),
        }
    }

    #[test]
    fn a_placed_gain_has_its_settings_pins_and_parameters() {
        let (mut app, cfg) = test_app("place");
        let g = gain_doc(&mut app, 1, true);
        let n = &app.nodes[g];
        assert_eq!((n.ins, n.outs), (1, 1));
        assert_eq!(n.params, [1.0], "0 dB");
        assert_eq!(n.title(), "Gain");
        assert_eq!(n.pin_meta(true, 0).0, "Input");
        app.set_native_setting(g, 0, 3);
        let n = &app.nodes[g];
        assert_eq!((n.ins, n.outs), (3, 3));
        assert_eq!(n.pin_meta(false, 2).0, "Output 3");
        assert_eq!(n.native_coeff_names(), ["gain"]);
        app.set_native_setting(g, 1, 0);
        assert_eq!(app.nodes[g].native_coeff_names(), ["gain_ch1", "gain_ch2", "gain_ch3"]);
        assert_eq!(app.nodes[g].params.len(), 3);
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// Project round trip at 1, 2 and 8 channels, linked and unlinked: settings, pins and wires come
    /// back, and re-saving gives identical bytes.
    #[test]
    fn native_gain_round_trips_through_the_project_file() {
        let (mut app, cfg) = test_app("roundtrip");
        for channels in [1u16, 2, 8] {
            for linked in [true, false] {
                let g = gain_doc(&mut app, channels, linked);
                for k in 0..app.nodes[g].native.as_ref().unwrap().generator().controls().len() {
                    app.set_native_control(g, k, -1.5 * (k + 1) as f64);
                }
                let want = gain_of(&app, g).clone();
                let bytes = app.to_doc().to_bytes();
                let (mut back, cfg2) = test_app("roundtrip-load");
                back.apply_doc(project::ProjectFile::from_bytes(&bytes).unwrap());
                assert_eq!(gain_of(&back, g), &want, "{channels} ch linked={linked}");
                assert_eq!((back.nodes[g].ins, back.nodes[g].outs), (channels as usize, channels as usize));
                assert_eq!(back.wires.len(), 2 * channels as usize, "every wire kept");
                assert_eq!(back.to_doc().to_bytes(), bytes, "{channels} ch linked={linked}");
                let _ = std::fs::remove_dir_all(cfg2);
            }
        }
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// A block from a newer version: the project still loads, the node is a placeholder keeping its
    /// wires, compiling names it, and saving writes its settings back byte for byte.
    #[test]
    fn unknown_native_block_loads_as_a_placeholder_and_round_trips() {
        let (mut app, cfg) = test_app("unknown");
        gain_doc(&mut app, 1, true);
        let mut doc = app.to_doc();
        // A future block: unknown variant, nested values of every kind MessagePack has.
        #[derive(serde::Serialize)]
        struct Reverb {
            channels: u16,
            room: f64,
            damp: f32,
            taps: Vec<i32>,
            name: String,
            flags: (bool, Option<u8>),
            big: u64,
        }
        #[derive(serde::Serialize)]
        enum Future {
            Reverb(Reverb),
        }
        let future = Future::Reverb(Reverb {
            channels: 2,
            room: 0.75,
            damp: 0.5,
            taps: vec![-300, 5, 70000, -2],
            name: "hall".into(),
            flags: (true, None),
            big: u64::MAX,
        });
        let raw = rmp_serde::to_vec_named(&future).unwrap();
        let stored: project::NativeDoc = rmp_serde::from_slice(&raw).unwrap();
        assert!(matches!(stored, project::NativeDoc::Unknown(_)));
        assert_eq!(rmp_serde::to_vec_named(&stored).unwrap(), raw, "the raw value re-encodes identically");
        let g = &mut doc.nodes[1];
        g.kind = project::KindDoc::Cell { class: "Native.Reverb".into() };
        g.native = Some(stored.clone());
        let bytes = doc.to_bytes();

        app.apply_doc(project::ProjectFile::from_bytes(&bytes).unwrap());
        let n = &app.nodes[1];
        assert!(n.is_native_placeholder());
        assert_eq!((n.ins, n.outs), (1, 1), "pins from its saved wires");
        assert_eq!(app.wires.len(), 2, "its wires survive");
        assert!(app.native_note(1).is_some());
        assert!(app.node_hw_notes(1).iter().any(|t| t.contains("newer")));
        assert_eq!(n.title(), "Reverb (unsupported)");
        let err = sigma100::optimise::compile(&app.build_ic(), app.compiler).unwrap_err();
        assert!(err.contains("Native.Reverb") && err.contains("newer"), "{err}");
        assert!(app.status.contains("Compile error"), "{}", app.status);
        assert!(app.status.contains("Reverb (unsupported)"), "the error names the node: {}", app.status);

        let saved = app.to_doc();
        assert_eq!(saved.nodes[1].native, Some(stored));
        assert_eq!(saved.to_bytes(), bytes, "the whole file round-trips unchanged");
        // Undo snapshots take the same path.
        app.restore_snapshot(&bytes);
        assert_eq!(app.to_doc().to_bytes(), bytes);
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// Settings on a non-native node are dropped; a native class without usable settings starts
    /// from its defaults; out-of-range settings are clamped.
    #[test]
    fn stray_or_broken_native_settings_are_repaired_on_load() {
        let (mut app, cfg) = test_app("repair");
        let g = gain_doc(&mut app, 2, true);
        let mut doc = app.to_doc();
        let bad = Gain { channels: 500, gain_db: f64::NAN, ..Gain::default() };
        doc.nodes[g].native = Some(project::NativeDoc::Known(NativeBlock::Gain(bad)));
        doc.nodes[0].native = doc.nodes[g].native.clone();
        app.apply_doc(doc.clone());
        assert_eq!(gain_of(&app, g).channels, nat::gain::MAX_CHANNELS);
        assert!(gain_of(&app, g).gain_db.is_finite());
        assert!(app.nodes[0].native.is_none());
        doc.nodes[g].native = None;
        app.apply_doc(doc);
        assert_eq!(gain_of(&app, g), &Gain::default());
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// Fewer channels drop only the removed channels' wires; the others keep their pins.
    #[test]
    fn removing_channels_prunes_only_their_wires() {
        let (mut app, cfg) = test_app("prune");
        let g = gain_doc(&mut app, 4, false);
        assert_eq!(app.wires.len(), 8);
        app.set_native_control(g, 1, -9.0);
        app.set_native_setting(g, 0, 2);
        assert_eq!((app.nodes[g].ins, app.nodes[g].outs), (2, 2));
        let mut kept: Vec<(PinAddr, PinAddr)> = app.wires.iter().map(|w| (w.from, w.to)).collect();
        kept.sort();
        assert_eq!(kept, [((0, 0), (g, 0)), ((0, 1), (g, 1)), ((g, 0), (2, 0)), ((g, 1), (3, 0))]);
        assert_eq!(gain_of(&app, g).channel_gain_db(1), -9.0, "remaining channels keep their gains");
        app.set_native_setting(g, 0, 3);
        assert_eq!(app.wires.len(), 4, "growing adds open pins only");
        compile::compile_ic(&app.build_ic()).expect("compiles");
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// The same document with `Gain1940AlgNS` cells in place of the native block, for comparison.
    fn sigma_equivalent(app: &App, g: usize) -> App {
        let (mut sig, _) = test_app("equiv");
        sig.apply_doc(app.to_doc());
        let gain = gain_of(app, g).clone();
        let n = gain.channels as usize;
        let wires: Vec<(PinAddr, PinAddr)> = sig.wires.iter().map(|w| (w.from, w.to)).collect();
        sig.wires.retain(|w| w.from.0 != g && w.to.0 != g);
        for ch in 0..n {
            sig.add_node_at(Kind::Cell("Gain1940AlgNS".into()), Pos2::new(200.0, 40.0 * ch as f32));
            let c = sig.nodes.len() - 1;
            sig.nodes[c].controls = vec![gain.channel_gain_db(ch)];
            sig.nodes[c].apply_controls();
            for &(from, to) in &wires {
                if to == (g, ch) {
                    wire(&mut sig, from, (c, 0));
                }
                if from == (g, ch) {
                    wire(&mut sig, (c, 0), to);
                }
            }
        }
        sig.sel_nodes = vec![g];
        sig.delete_selection();
        sig
    }

    /// `build_ic` compiles native nodes in both compiler modes; the simulator output equals the
    /// document built from SigmaStudio's own gain cells, sample for sample. Compatible compiles to
    /// that document's program exactly.
    #[test]
    fn native_gain_compiles_in_both_modes_like_sigmastudio_cells() {
        let (mut app, cfg) = test_app("modes");
        for (channels, linked) in [(1u16, true), (2, false), (8, true), (8, false)] {
            let g = gain_doc(&mut app, channels, linked);
            let k = app.nodes[g].native.as_ref().unwrap().generator().controls().len();
            for c in 0..k {
                app.set_native_control(g, c, [-6.0, 3.0, -20.0, 0.0, 12.0, -1.0, -40.0, 6.0][c]);
            }
            let sig = sigma_equivalent(&app, g);
            let reference = compile::compile_ic(&sig.build_ic()).unwrap();
            let input = |n: usize| -> Vec<i64> {
                (0..channels as i64)
                    .map(|c| ((n as i64 * 7919 + c * 104729) % 2_000_000) - 1_000_000)
                    .collect()
            };
            let want = sigma100::sim::Sim::new(&reference).run(300, input);
            assert!(want.iter().any(|o| o[8] != 0), "the reference passes audio");
            for mode in [CompilerMode::Compatible, CompilerMode::Optimised] {
                let (p, _) = sigma100::optimise::compile(&app.build_ic(), mode).unwrap();
                let got = sigma100::sim::Sim::new(&p).run(300, input);
                assert_eq!(got, want, "{channels} ch linked={linked} {mode:?}");
                // One channel emits in the same order as the hand-built document: same program.
                if mode == CompilerMode::Compatible && channels == 1 {
                    assert_eq!(p.program, reference.program, "{channels} ch linked={linked}");
                    assert_eq!(p.spi_map, reference.spi_map, "SigmaStudio's names in Compatible");
                }
            }
        }
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// Compatible lowering turns one native node into several engine cells: every one of them maps
    /// back to the node (compile errors, cost, meters), and the node's own id is the first.
    #[test]
    fn lowered_cells_map_back_to_their_node() {
        let (mut app, cfg) = test_app("owners");
        let g = gain_doc(&mut app, 3, false);
        app.add_node_at(Kind::Cell("Gain1940AlgNS".into()), Pos2::new(600.0, 0.0));
        let tail = app.nodes.len() - 1;
        wire(&mut app, (g, 2), (tail, 0));
        for mode in [CompilerMode::Compatible, CompilerMode::Optimised] {
            app.compiler = mode;
            let ic = app.build_ic();
            let lowered = sigma100::native::lower(&ic).unwrap();
            let compiled = if mode == CompilerMode::Compatible { lowered.into_owned() } else { ic.clone() };
            let ids = app.engine_ids();
            for c in &compiled.cells {
                let owner = app.node_of_cell(c.id);
                match c.boundary {
                    Some(_) => assert!(owner.is_some()),
                    None if c.cell_type == "DCInpAlg" => {}
                    None => assert!(
                        owner == Some(g) || owner == Some(tail),
                        "{mode:?}: cell {} ({}) → {owner:?}",
                        c.id,
                        c.cell_type
                    ),
                }
            }
            let gain_cells = compiled.cells.iter().filter(|c| app.node_of_cell(c.id) == Some(g)).count();
            assert_eq!(gain_cells, if mode == CompilerMode::Compatible { 3 } else { 1 }, "{mode:?}");
            assert_eq!(app.node_of_cell(ids[g].unwrap()), Some(g));
            assert_eq!(app.node_of_cell(ids[tail].unwrap()), Some(tail));
            // A compile error on a lowered cell names the native node.
            let (msg, at) = app.friendly_compile_error(&format!(
                "Gain1940AlgNS (cell {}): broken",
                compiled.cells.iter().map(|c| c.id).max().unwrap()
            ));
            if mode == CompilerMode::Compatible {
                assert_eq!(at, Some(g), "{msg}");
            }
        }
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// Live tuning: moving a gain changes parameter words only, and only the block's own.
    #[test]
    fn changing_a_gain_is_a_parameter_only_diff() {
        let (mut app, cfg) = test_app("live");
        for (mode, linked) in [
            (CompilerMode::Optimised, true),
            (CompilerMode::Optimised, false),
            (CompilerMode::Compatible, false),
        ] {
            let g = gain_doc(&mut app, 2, linked);
            app.compiler = mode;
            let before = app.compile_program().unwrap();
            app.set_native_control(g, 0, -12.0);
            let after = app.compile_program().unwrap();
            assert!(after.same_layout(&before), "{mode:?} linked={linked}");
            let diff = after.param_diff(&before);
            assert_eq!(diff.len(), 1, "{mode:?} linked={linked}: {diff:?}");
            // A structural change is not.
            app.set_native_setting(g, 0, 3);
            assert!(!app.compile_program().unwrap().same_layout(&after));
        }
        let _ = std::fs::remove_dir_all(cfg);
    }
}
