//! Edit/View/Help menus: undo/redo, clipboard (cut/copy/paste/duplicate), select all, zoom, About.

use super::*;

pub(crate) const SC_UNDO: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Z);
pub(crate) const SC_REDO: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND.plus(egui::Modifiers::SHIFT), egui::Key::Z);
pub(crate) const SC_REDO_Y: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Y);
pub(crate) const SC_CUT: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::X);
pub(crate) const SC_COPY: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::C);
pub(crate) const SC_PASTE: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::V);
pub(crate) const SC_DUPLICATE: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::D);
pub(crate) const SC_SELECT_ALL: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::A);
pub(crate) const SC_GROUP: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::G);
pub(crate) const SC_UNGROUP: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND.plus(egui::Modifiers::SHIFT), egui::Key::G);
pub(crate) const SC_SWITCH: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND.plus(egui::Modifiers::ALT), egui::Key::G);
pub(crate) const SC_TOGGLE_PROPS: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::P);

/// Prefix of a node fragment placed on the system clipboard (followed by hex-encoded MessagePack),
/// so nodes can be pasted into another editor window.
const FRAGMENT_PREFIX: &str = "adau-editor-fragment:";

/// World-space offset between successive pastes, so copies don't stack on the original.
const PASTE_STEP: f32 = 24.0;

pub(crate) fn encode_fragment(frag: &project::ProjectFile) -> String {
    let bytes = frag.to_bytes();
    let mut s = String::with_capacity(FRAGMENT_PREFIX.len() + bytes.len() * 2);
    s.push_str(FRAGMENT_PREFIX);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

pub(crate) fn decode_fragment(text: &str) -> Option<project::ProjectFile> {
    let hex = text.trim().strip_prefix(FRAGMENT_PREFIX)?;
    if hex.len() % 2 != 0 {
        return None;
    }
    let bytes: Option<Vec<u8>> =
        (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok()).collect();
    project::ProjectFile::from_bytes(&bytes?).ok()
}

/// Whether `ctx`'s viewport has an interaction in progress: a pointer button held (e.g. mid-drag)
/// or a text field accepting keystrokes.
pub(crate) fn interaction_active(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.pointer.any_down()) || ctx.egui_wants_keyboard_input()
}

/// Whether `ctx`'s viewport got input this frame that can edit the document: anything but plain
/// pointer movement (hovering edits nothing; a drag ends with a button event).
pub(crate) fn edit_input(ctx: &egui::Context) -> bool {
    ctx.input(|i| {
        i.events.iter().any(|e| {
            !matches!(e, egui::Event::PointerMoved(_) | egui::Event::MouseMoved(_) | egui::Event::PointerGone)
        })
    })
}

impl App {
    pub(crate) fn reset_history(&mut self) {
        let doc = self.to_doc().to_bytes();
        self.history.reset(doc);
    }

    /// Note whether a pop-out viewport has an interaction in progress (pointer held / text field
    /// active). Called at the end of each pop-out pass with that viewport's context; the state is
    /// kept until the pop-out's next pass, since pop-outs draw on their own schedule.
    pub(crate) fn note_viewport_interaction(&mut self, vctx: &egui::Context) {
        if interaction_active(vctx) {
            self.busy_viewports.insert(vctx.viewport_id());
        } else {
            self.busy_viewports.remove(&vctx.viewport_id());
        }
        if edit_input(vctx) {
            self.history.poke();
        }
    }

    /// Record a settled document change as an undo step. Called once per frame after all edits.
    /// Encoding the document is the expensive part, so it runs on frames with input and otherwise
    /// at most every `history::IDLE_CHECK` (see `History::check_due`).
    pub(crate) fn history_tick(&mut self, ctx: &egui::Context) {
        if interaction_active(ctx) || !self.busy_viewports.is_empty() {
            return;
        }
        match self.history.check_due(edit_input(ctx), std::time::Instant::now()) {
            Ok(()) => {
                let doc = self.to_doc().to_bytes();
                self.history.observe(doc, true);
            }
            // An edit no input explains still gets recorded (and the title updated) soon.
            Err(wait) => ctx.request_repaint_after(wait),
        }
    }

    pub(crate) fn undo(&mut self) {
        let live = self.to_doc().to_bytes();
        match self.history.undo(live) {
            Some(doc) => {
                self.restore_snapshot(&doc);
                self.set_status("Undo.");
            }
            None => self.set_status("Nothing to undo."),
        }
    }

    pub(crate) fn redo(&mut self) {
        let live = self.to_doc().to_bytes();
        match self.history.redo(live) {
            Some(doc) => {
                self.restore_snapshot(&doc);
                self.set_status("Redo.");
            }
            None => self.set_status("Nothing to redo."),
        }
    }

    /// The selected nodes (with everything inside selected sub-diagrams) plus the wires running
    /// between them, as a document fragment.
    fn selection_fragment(&self) -> Option<project::ProjectFile> {
        if self.sel_nodes.is_empty() {
            return None;
        }
        let ids: std::collections::HashSet<u32> = self
            .sel_nodes
            .iter()
            .filter(|&&i| i < self.nodes.len())
            .flat_map(|&i| self.with_descendants(i))
            .map(|i| self.nodes[i].id)
            .collect();
        let mut doc = self.to_doc();
        doc.nodes.retain(|n| ids.contains(&n.id));
        doc.wires.retain(|w| ids.contains(&w.from.node) && ids.contains(&w.to.node));
        doc.hardware.registers.clear();
        Some(doc)
    }

    pub(crate) fn copy_selection(&mut self, ctx: &egui::Context) {
        let Some(frag) = self.selection_fragment() else {
            return;
        };
        ctx.copy_text(encode_fragment(&frag));
        self.set_status(format!("Copied {} cell(s).", frag.nodes.len()));
        self.clipboard = Some(frag);
        self.paste_count = 0;
    }

    pub(crate) fn cut_selection(&mut self, ctx: &egui::Context) {
        if self.sel_nodes.is_empty() {
            return;
        }
        self.copy_selection(ctx);
        self.delete_selection();
    }

    pub(crate) fn paste_clipboard(&mut self) {
        let Some(frag) = self.clipboard.clone() else {
            return;
        };
        self.paste_count += 1;
        let off = PASTE_STEP * self.paste_count as f32;
        self.paste_fragment(frag, Vec2::splat(off));
    }

    pub(crate) fn duplicate_selection(&mut self) {
        if let Some(frag) = self.selection_fragment() {
            self.paste_fragment(frag, Vec2::splat(PASTE_STEP));
        }
    }

    /// Select everything in the diagram being shown.
    pub(crate) fn select_all(&mut self) {
        self.sel_nodes = (0..self.nodes.len()).filter(|&i| self.in_scope(i)).collect();
        self.sel_wires = (0..self.wires.len()).filter(|&w| self.in_scope(self.wires[w].to.0)).collect();
    }

    /// Add a fragment's nodes with fresh ids (offset by `offset`) plus its internal wires, and
    /// select what was added. Returns the number of nodes pasted.
    pub(crate) fn paste_fragment(&mut self, frag: project::ProjectFile, offset: Vec2) -> usize {
        // Every pasted node gets its own fresh id; references (parents, wires) go to the first
        // node carrying an id (a corrupted fragment may repeat one).
        let mut id_map = std::collections::HashMap::new();
        let first = self.nodes.len();
        let fresh: Vec<u32> = (0..frag.nodes.len() as u32).map(|k| self.next_id + k).collect();
        for (d, &id) in frag.nodes.iter().zip(&fresh) {
            id_map.entry(d.id).or_insert(id);
        }
        self.next_id += fresh.len() as u32;
        let mut tops = 0;
        for (mut d, id) in frag.nodes.into_iter().zip(fresh) {
            d.id = id;
            // Pasted nodes land in the diagram being shown; a pasted container keeps its own.
            match d.parent.and_then(|p| id_map.get(&p)) {
                Some(&p) => d.parent = Some(p),
                None => {
                    (d.parent, d.case) = (self.scope_parent(), self.scope_case());
                    tops += 1;
                }
            }
            d.pos = [d.pos[0] + offset.x, d.pos[1] + offset.y];
            self.nodes.push(node_from_doc(d));
        }
        sanitize_hierarchy(&mut self.nodes);
        self.refresh_groups();
        let wires: Vec<project::WireDoc> = frag
            .wires
            .into_iter()
            .filter_map(|mut w| {
                w.from.node = *id_map.get(&w.from.node)?;
                w.to.node = *id_map.get(&w.to.node)?;
                crate::route::translate_route(&mut w.route, offset);
                Some(w)
            })
            .collect();
        let index: std::collections::HashMap<u32, usize> =
            self.nodes.iter().enumerate().map(|(i, n)| (n.id, i)).collect();
        crate::native::fit_placeholder_pins(&mut self.nodes, &index, &wires);
        let (new_wires, _) = resolve_wires(&self.nodes, &index, wires);
        let first_wire = self.wires.len();
        self.wires.extend(new_wires);
        self.sel_nodes = (first..self.nodes.len()).filter(|&i| self.in_scope(i)).collect();
        self.sel_wires =
            (first_wire..self.wires.len()).filter(|&w| self.in_scope(self.wires[w].to.0)).collect();
        if tops > 0 {
            self.compile();
            self.set_status(format!("Pasted {tops} cell(s)."));
        }
        tops
    }

    /// Edit shortcuts. Skipped while a text field has keyboard focus so they keep their usual
    /// text-editing meaning there. Copy/cut/paste arrive as clipboard events, not key presses.
    pub(crate) fn edit_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        // Shift variant first: Ctrl+Z also matches Ctrl+Shift+Z logically.
        if ctx.input_mut(|i| i.consume_shortcut(&SC_REDO) || i.consume_shortcut(&SC_REDO_Y)) {
            self.redo();
        }
        if ctx.input_mut(|i| i.consume_shortcut(&SC_UNDO)) {
            self.undo();
        }
        if ctx.input_mut(|i| i.consume_shortcut(&SC_DUPLICATE)) {
            self.duplicate_selection();
        }
        if ctx.input_mut(|i| i.consume_shortcut(&SC_SWITCH)) {
            self.switch_selection();
        }
        if ctx.input_mut(|i| i.consume_shortcut(&SC_UNGROUP)) {
            self.ungroup_selection();
        }
        if ctx.input_mut(|i| i.consume_shortcut(&SC_GROUP)) {
            self.group_selection();
        }
        if ctx.input_mut(|i| i.consume_shortcut(&SC_SELECT_ALL)) {
            self.select_all();
        }
        if ctx.input_mut(|i| i.consume_shortcut(&SC_TOGGLE_PROPS)) {
            self.set_props_hidden(!self.props_hidden);
        }
        let events = ctx.input(|i| i.events.clone());
        for e in events {
            match e {
                egui::Event::Copy => self.copy_selection(ctx),
                egui::Event::Cut => self.cut_selection(ctx),
                egui::Event::Paste(text) => {
                    if let Some(frag) = decode_fragment(&text) {
                        if self.clipboard.as_ref().map(|c| c.to_bytes()) != Some(frag.to_bytes()) {
                            self.clipboard = Some(frag);
                            self.paste_count = 0;
                        }
                        self.paste_clipboard();
                    }
                }
                _ => {}
            }
        }
    }

    pub(crate) fn edit_menu(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let has_sel = !self.sel_nodes.is_empty();
        let has_any_sel = has_sel || !self.sel_wires.is_empty();
        let item = |ui: &mut egui::Ui, label: &str, sc: &egui::KeyboardShortcut, enabled: bool| {
            ui.add_enabled(enabled, egui::Button::new(label).shortcut_text(ctx.format_shortcut(sc))).clicked()
        };
        if item(ui, "Undo", &SC_UNDO, self.history.can_undo()) {
            ui.close();
            self.undo();
        }
        if item(ui, "Redo", &SC_REDO, self.history.can_redo()) {
            ui.close();
            self.redo();
        }
        ui.separator();
        if item(ui, "Cut", &SC_CUT, has_sel) {
            ui.close();
            self.cut_selection(&ctx);
        }
        if item(ui, "Copy", &SC_COPY, has_sel) {
            ui.close();
            self.copy_selection(&ctx);
        }
        if item(ui, "Paste", &SC_PASTE, self.clipboard.is_some()) {
            ui.close();
            self.paste_clipboard();
        }
        if item(ui, "Duplicate", &SC_DUPLICATE, has_sel) {
            ui.close();
            self.duplicate_selection();
        }
        if ui.add_enabled(has_any_sel, egui::Button::new("Delete").shortcut_text("Del")).clicked() {
            ui.close();
            self.delete_selection();
        }
        ui.separator();
        if item(ui, "Group into Sub-diagram", &SC_GROUP, has_sel) {
            ui.close();
            self.group_selection();
        }
        if item(ui, "Make Switch / Case", &SC_SWITCH, has_sel) {
            ui.close();
            self.switch_selection();
        }
        let has_group =
            self.sel_nodes.iter().any(|&i| matches!(self.nodes.get(i).map(|n| &n.kind), Some(Kind::Group)));
        if item(ui, "Ungroup", &SC_UNGROUP, has_group) {
            ui.close();
            self.ungroup_selection();
        }
        ui.separator();
        if item(ui, "Select All", &SC_SELECT_ALL, !self.nodes.is_empty()) {
            ui.close();
            self.select_all();
        }
    }

    pub(crate) fn view_menu(&mut self, ui: &mut egui::Ui) {
        if ui.button("Fit to Window").clicked() {
            ui.close();
            self.needs_fit = true;
        }
        ui.separator();
        if ui.button("Zoom In").clicked() {
            ui.close();
            self.zoom_cmd = Some(self.zoom_target * 1.25);
        }
        if ui.button("Zoom Out").clicked() {
            ui.close();
            self.zoom_cmd = Some(self.zoom_target / 1.25);
        }
        if ui.button("Actual Size (100%)").clicked() {
            ui.close();
            self.zoom_cmd = Some(1.0);
        }
        ui.separator();
        let label = if self.props_hidden { "Show Properties Panel" } else { "Hide Properties Panel" };
        let sc = ui.ctx().format_shortcut(&SC_TOGGLE_PROPS);
        if ui.add(egui::Button::new(label).shortcut_text(sc)).clicked() {
            ui.close();
            self.set_props_hidden(!self.props_hidden);
        }
    }

    pub(crate) fn help_menu(&mut self, ui: &mut egui::Ui) {
        if ui.button("Keyboard & Mouse Shortcuts").clicked() {
            ui.close();
            self.shortcuts_open = true;
        }
        if ui.button("About adau-editor").clicked() {
            ui.close();
            self.about_info = self.about_rows();
            self.about_open = true;
        }
    }

    /// Build + system info, then the device side (what a bug report about the board needs).
    fn about_rows(&self) -> Vec<(&'static str, String)> {
        use sigma100::usbi::{Backend, Presence};
        // The USB stack that reaches (or would open) the USBi.
        let backend = |b: Backend| match b {
            Backend::CyUsb => "CyUSB (SigmaStudio's driver)",
            Backend::Nusb if cfg!(windows) => "WinUSB (nusb)",
            Backend::Nusb => "nusb",
        };
        let mut rows = crate::build_info::rows();
        rows.push(("Connection", self.connection.label()));
        rows.push((
            "USBi",
            match self.dev_present {
                Presence::Present { vid, pid, .. } => format!("present {vid:04x}:{pid:04x}"),
                Presence::Bootloader { vid, pid, .. } => format!("bootloader {vid:04x}:{pid:04x}"),
                Presence::Absent => "not found".into(),
            },
        ));
        if let Presence::Present { backend: b, .. } | Presence::Bootloader { backend: b, .. } =
            self.dev_present
        {
            rows.push(("USBi backend", backend(b).into()));
        }
        if cfg!(windows) {
            let st = crate::usb_driver::status();
            let bound = st.devices.iter().map(crate::usb_driver::Bound::label).collect::<Vec<_>>();
            rows.push(("USBi driver", if bound.is_empty() { "-".into() } else { bound.join(", ") }));
            rows.push(("SigmaStudio driver", st.vendor.unwrap_or_else(|| "not found".into())));
        }
        let nops =
            if self.elide_nops && self.compiler == CompilerMode::Optimised { ", NOPs removed" } else { "" };
        rows.push(("Compiler mode", format!("{:?}{nops}", self.compiler)));
        rows
    }

    pub(crate) fn about_window(&mut self, ctx: &egui::Context) {
        let mut open = self.about_open;
        egui::Window::new("About adau-editor")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.heading(format!("adau-editor {}", env!("CARGO_PKG_VERSION")));
                ui.label(
                    "Schematic editor, compiler and flasher for the Analog Devices ADAU1701 (Sigma100) DSP.",
                );
                ui.add_space(6.0);
                egui::Grid::new("about_info").num_columns(2).spacing([12.0, 2.0]).show(ui, |ui| {
                    for (k, v) in &self.about_info {
                        ui.weak(*k);
                        ui.monospace(v);
                        ui.end_row();
                    }
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui
                        .button("📋 Copy")
                        .on_hover_text("Copy this information, to paste into a bug report.")
                        .clicked()
                    {
                        ui.ctx().copy_text(crate::build_info::text(&self.about_info));
                        self.set_status("Build information copied to the clipboard.");
                    }
                    ui.weak("Please include this when you report a problem.");
                });
                ui.add_space(6.0);
                ui.small(
                    "Independent project, not affiliated with or endorsed by Analog Devices. \
                     SigmaStudio and ADAU1701 are trademarks of Analog Devices, Inc.",
                );
            });
        self.about_open = open;
    }

    pub(crate) fn shortcuts_window(&mut self, ctx: &egui::Context) {
        use crate::document::{SC_NEW, SC_OPEN, SC_SAVE, SC_SAVE_AS};
        let keys = |sc: &egui::KeyboardShortcut| ctx.format_shortcut(sc);
        let rows: Vec<(String, &str)> = vec![
            (keys(&SC_NEW), "New project"),
            (keys(&SC_OPEN), "Open project"),
            (keys(&SC_SAVE), "Save"),
            (keys(&SC_SAVE_AS), "Save As"),
            (keys(&SC_UNDO), "Undo"),
            (format!("{} / {}", keys(&SC_REDO), keys(&SC_REDO_Y)), "Redo"),
            (keys(&SC_CUT), "Cut selection"),
            (keys(&SC_COPY), "Copy selection"),
            (keys(&SC_PASTE), "Paste"),
            (keys(&SC_DUPLICATE), "Duplicate selection"),
            (keys(&SC_SELECT_ALL), "Select all"),
            (keys(&SC_GROUP), "Group selection into a sub-diagram"),
            (keys(&SC_UNGROUP), "Ungroup the selected sub-diagram"),
            (keys(&SC_SWITCH), "Make a Switch / Case from the selection (it becomes case 1)"),
            ("Double-click a sub-diagram".into(), "Open it"),
            ("Esc".into(), "Leave the open sub-diagram"),
            (keys(&SC_TOGGLE_PROPS), "Show / hide the Properties panel"),
            ("Del".into(), "Delete selection"),
            ("Drag output pin to input pin".into(), "Wire two cells"),
            ("Click a wire, then Del".into(), "Remove a wire"),
            ("Left-drag on empty canvas".into(), "Box-select"),
            (format!("{}+click a cell or wire", ctrl_label()), "Add to / remove from selection"),
            (format!("{}+drag on empty canvas", ctrl_label()), "Add a box to the selection"),
            ("Right-drag".into(), "Pan the canvas"),
            ("Mouse wheel".into(), "Zoom"),
            ("Drag a toolbox entry".into(), "Place a cell where you drop it"),
        ];
        let mut open = self.shortcuts_open;
        egui::Window::new("Keyboard & Mouse Shortcuts")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                egui::Grid::new("shortcuts").num_columns(2).spacing([24.0, 4.0]).striped(true).show(
                    ui,
                    |ui| {
                        for (k, what) in &rows {
                            ui.label(egui::RichText::new(k).monospace());
                            ui.label(*what);
                            ui.end_row();
                        }
                    },
                );
            });
        self.shortcuts_open = open;
    }
}

/// The platform's selection modifier as shown to the user (egui's "command": ⌘ on macOS).
fn ctrl_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘"
    } else {
        "Ctrl"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        let cfg = std::env::temp_dir().join(format!("adau-editor-edit-test-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &cfg);
        App::new_demo() // In(0) -> EQ(1) -> Out(2), two wires
    }

    #[test]
    fn add_node_undo_redo() {
        let mut a = app();
        let base = a.to_doc().to_bytes();
        a.add_node(Kind::Cell("Gain1940AlgNS".into()));
        a.history.observe(a.to_doc().to_bytes(), true);
        assert_eq!(a.nodes.len(), 4);
        a.undo();
        assert_eq!(a.nodes.len(), 3);
        assert_eq!(a.to_doc().to_bytes(), base);
        assert!(!a.is_dirty(), "undo back to the saved state is clean");
        a.redo();
        assert_eq!(a.nodes.len(), 4);
        assert!(a.is_dirty());
    }

    /// Each kind of edit shows the unsaved marker once it settles (the cheap per-frame check AND the
    /// exact one), and undoing it reads as clean again.
    #[test]
    fn edits_mark_dirty_and_undo_cleans() {
        let mut a = app();
        a.add_switch(); // a saved document with a switch in it
        a.saved_sig = a.doc_sig();
        a.reset_history();
        let sw = a.nodes.iter().position(|n| n.switch.is_some()).unwrap();
        type Edit = Box<dyn Fn(&mut App)>;
        let edits: Vec<(&str, Edit)> = vec![
            ("move a node", Box::new(|a| a.nodes[1].pos += Vec2::new(40.0, 0.0))),
            ("edit a parameter", Box::new(|a| a.nodes[1].params[0] += 0.25)),
            (
                "delete a wire",
                Box::new(|a| {
                    a.wires.remove(0);
                }),
            ),
            ("change the hardware", Box::new(|a| a.hw.emit_registers = !a.hw.emit_registers)),
            ("switch the compiler", Box::new(|a| a.compiler = CompilerMode::Compatible)),
            (
                "change the switch's selector",
                Box::new(move |a| {
                    let mut sel = a.nodes[sw].switch.as_ref().unwrap().selector.clone();
                    sel.active = 1;
                    a.set_switch_selector(sw, sel);
                }),
            ),
            ("rename the switch", Box::new(move |a| a.nodes[sw].label = "Renamed".into())),
        ];
        let ctx = egui::Context::default();
        ctx.run_ui(Default::default(), |_| {}).textures_delta.clear();
        for (what, edit) in edits {
            assert!(!a.is_dirty() && !a.title_dirty(), "{what}: clean before");
            edit(&mut a);
            assert!(a.is_dirty(), "{what}: the exact check sees an unsettled edit");
            // Settle as a frame does; `poke` = the input that made the edit.
            a.history.poke();
            a.history_tick(&ctx);
            assert!(a.title_dirty(), "{what}: the title marks it");
            a.undo();
            assert!(!a.is_dirty() && !a.title_dirty(), "{what}: undo back to the saved state is clean");
        }
        // An edit with no input behind it (e.g. a worker's result) is still picked up by the idle
        // check, at most `IDLE_CHECK` later.
        a.nodes[1].params[0] += 0.5;
        a.history_tick(&ctx);
        std::thread::sleep(crate::history::IDLE_CHECK);
        a.history_tick(&ctx);
        assert!(a.title_dirty());
        // Saving makes it clean.
        a.saved_sig = a.doc_sig();
        assert!(!a.title_dirty() && !a.is_dirty());
    }

    #[test]
    fn undo_keeps_view_state() {
        let mut a = app();
        a.zoom = 2.0;
        a.zoom_target = 2.0;
        a.pan = Vec2::new(12.0, -7.0);
        a.needs_fit = false;
        a.add_node(Kind::Cell("Gain1940AlgNS".into()));
        a.history.observe(a.to_doc().to_bytes(), true);
        a.undo();
        assert_eq!((a.zoom, a.pan, a.needs_fit), (2.0, Vec2::new(12.0, -7.0), false));
    }

    #[test]
    fn duplicate_remaps_ids_and_internal_wires() {
        let mut a = app();
        a.sel_nodes = vec![1, 2]; // EQ + Out, wired EQ -> Out; the In -> EQ wire is external
        a.duplicate_selection();
        assert_eq!(a.nodes.len(), 5);
        let new_ids: Vec<u32> = a.nodes[3..].iter().map(|n| n.id).collect();
        assert_eq!(new_ids, vec![3, 4]);
        assert_eq!(a.next_id, 5);
        assert_eq!(a.wires.len(), 3, "only the internal EQ -> Out wire is copied");
        let w = &a.wires[2];
        assert_eq!((w.from.0, w.to.0), (3, 4));
        assert_eq!(a.sel_nodes, vec![3, 4]);
        assert_eq!(a.nodes[3].pos, a.nodes[1].pos + Vec2::splat(PASTE_STEP));
        assert_eq!(a.nodes[3].params, a.nodes[1].params);
    }

    #[test]
    fn clipboard_fragment_round_trips_as_text() {
        let mut a = app();
        a.sel_nodes = vec![0, 1];
        let frag = a.selection_fragment().unwrap();
        let text = encode_fragment(&frag);
        let back = decode_fragment(&text).unwrap();
        assert_eq!(back.to_bytes(), frag.to_bytes());
        assert!(decode_fragment("hello").is_none());
        assert!(decode_fragment("adau-editor-fragment:zz").is_none());
    }

    #[test]
    fn successive_pastes_offset_further() {
        let mut a = app();
        a.sel_nodes = vec![1];
        a.clipboard = a.selection_fragment();
        a.paste_clipboard();
        a.paste_clipboard();
        let p = a.nodes[1].pos;
        assert_eq!(a.nodes[3].pos, p + Vec2::splat(PASTE_STEP));
        assert_eq!(a.nodes[4].pos, p + Vec2::splat(2.0 * PASTE_STEP));
    }

    #[test]
    fn busy_popout_viewport_defers_the_undo_step() {
        let mut a = app();
        let ctx = egui::Context::default();
        ctx.run_ui(Default::default(), |_| {}).textures_delta.clear();
        let before = a.to_doc().to_bytes();
        // A fader drag in a pop-out: several edits while the pop-out reports a held pointer.
        for v in [0.1, 0.2, 0.3] {
            a.busy_viewports.insert(egui::ViewportId::from_hash_of("pop-out"));
            a.nodes[1].params[0] = v;
            a.history_tick(&ctx);
        }
        assert!(!a.history.can_undo(), "nothing recorded while the pop-out is busy");
        a.busy_viewports.clear(); // released
        a.history_tick(&ctx);
        a.undo();
        assert_eq!(a.to_doc().to_bytes(), before, "one undo restores the pre-drag value");
        assert!(!a.history.can_undo());
    }

    #[test]
    fn new_document_clears_history() {
        let mut a = app();
        a.add_node(Kind::Cell("Gain1940AlgNS".into()));
        a.history.observe(a.to_doc().to_bytes(), true);
        a.perform(DocAction::New);
        assert!(!a.history.can_undo());
    }
}
