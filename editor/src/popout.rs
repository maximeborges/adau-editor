//! Pop-out windows: node properties, Hardware configuration, Analyze and the Param-RAM monitor.
//!
//! Each is its own OS window, an eframe *deferred* viewport drawn on its own schedule. An immediate
//! viewport is drawn inside the main window's pass, so input in it asks the main window to redraw;
//! a compositor that withholds frame callbacks from a hidden window (Wayland, with the main window
//! minimised, on another workspace or covered) then never lets it, eframe runs only `App::logic`,
//! and the pop-outs freeze. Deferred viewports don't depend on the main window being drawn.
//!
//! Their callbacks must be `Send + Sync + 'static`, so the editor state lives in a
//! [`SharedApp`] that the eframe app ([`Shell`]) and every pop-out callback lock.
//! eframe (0.37, native) runs every viewport's pass on the event-loop thread, one at a time:
//! `run_ui_and_paint` calls `EpiIntegration::update`, which runs either `App::logic` + `App::ui`
//! (root) or the deferred callback (child), never one inside the other, and egui's
//! `show_viewport_deferred` only stores the callback (it calls it in place only when viewports are
//! embedded, which [`App::popout_windows`] handles without the lock). So the lock never contends.

use super::*;
use edit::edit_input;

/// The editor state shared between the main window and the pop-out windows.
pub(crate) type SharedApp = Arc<Mutex<App>>;

/// Lock the editor state (a poisoned lock is recovered, as elsewhere: the state is plain data).
pub(crate) fn lock(app: &SharedApp) -> std::sync::MutexGuard<'_, App> {
    app.lock().unwrap_or_else(|e| e.into_inner())
}

/// One pop-out window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Popout {
    /// The properties of the node with this id.
    Node(u32),
    Hardware,
    Analyze,
    Monitor,
}

impl Popout {
    pub(crate) fn viewport_id(self) -> egui::ViewportId {
        match self {
            Popout::Node(id) => egui::ViewportId::from_hash_of(("nodeprops", id)),
            Popout::Hardware => egui::ViewportId::from_hash_of("hardware-config"),
            Popout::Analyze => egui::ViewportId::from_hash_of("analyze-program"),
            Popout::Monitor => egui::ViewportId::from_hash_of("param-monitor"),
        }
    }
}

/// The viewports to redraw after a pass of pop-out `from` (None = the main window) changed
/// something: the main window (which also draws the canvas and the status bar) and every other open
/// pop-out.
pub(crate) fn repaint_targets(open: &[Popout], from: Option<Popout>) -> Vec<egui::ViewportId> {
    let root = from.is_some().then_some(egui::ViewportId::ROOT);
    root.into_iter().chain(open.iter().filter(|&&p| Some(p) != from).map(|p| p.viewport_id())).collect()
}

/// Whether a `logic` call saw the same input time as the previous one: no ui pass began in
/// between (a ui pass sets the time before `App::logic` runs), so the main window isn't being drawn
/// and eframe is running its logic only.
pub(crate) fn same_pass(last: &mut Option<f64>, time: f64) -> bool {
    let same = *last == Some(time);
    *last = Some(time);
    same
}

impl App {
    /// The pop-outs open now, in drawing order. Node pop-outs whose node is gone are not listed.
    pub(crate) fn open_popouts(&self) -> Vec<Popout> {
        let nodes = self.popups.iter().filter(|&&id| self.nodes.iter().any(|n| n.id == id));
        let mut v: Vec<Popout> = nodes.map(|&id| Popout::Node(id)).collect();
        v.extend(
            [
                (self.hw_open, Popout::Hardware),
                (self.analyze_open, Popout::Analyze),
                (self.monitor_open, Popout::Monitor),
            ]
            .into_iter()
            .filter_map(|(open, p)| open.then_some(p)),
        );
        v
    }

    fn popout_is_open(&self, p: Popout) -> bool {
        match p {
            Popout::Node(id) => self.popups.contains(&id) && self.nodes.iter().any(|n| n.id == id),
            Popout::Hardware => self.hw_open,
            Popout::Analyze => self.analyze_open,
            Popout::Monitor => self.monitor_open,
        }
    }

    pub(crate) fn close_popout(&mut self, p: Popout) {
        match p {
            Popout::Node(id) => self.popups.retain(|&x| x != id),
            Popout::Hardware => self.hw_open = false,
            Popout::Analyze => self.analyze_open = false,
            Popout::Monitor => self.monitor_open = false,
        }
    }

    fn popout_builder(&self, p: Popout) -> egui::ViewportBuilder {
        let (title, size) = match p {
            Popout::Node(id) => {
                let title = self.nodes.iter().find(|n| n.id == id).map_or(String::new(), |n| n.title());
                (format!("{title}  (#{id})"), [380.0, 560.0])
            }
            Popout::Hardware => ("Hardware configuration (ADAU1701)".into(), [460.0, 760.0]),
            Popout::Analyze => ("Analyze program (reconstructed cell graph)".into(), [560.0, 720.0]),
            Popout::Monitor => {
                ("Param-RAM monitor (recover schematic from MCU writes)".into(), [620.0, 760.0])
            }
        };
        egui::ViewportBuilder::default().with_title(title).with_inner_size(size)
    }

    /// Register every open pop-out (each main-window pass, as egui requires to keep them), and redraw
    /// them so they show what changed in this pass. A node pop-out goes when its node is deleted.
    pub(crate) fn popout_windows(&mut self, ctx: &egui::Context, shared: &SharedApp) {
        let nodes: std::collections::HashSet<u32> = self.nodes.iter().map(|n| n.id).collect();
        self.popups.retain(|id| nodes.contains(id));
        let open = self.open_popouts();
        // A pop-out closed while busy must not hold the undo recorder back.
        let ids: Vec<egui::ViewportId> = open.iter().map(|p| p.viewport_id()).collect();
        self.busy_viewports.retain(|id| ids.contains(id));
        for &p in &open {
            let builder = self.popout_builder(p);
            if ctx.embed_viewports() {
                // Embedded (no native multi-window): egui calls the callback in place, inside this
                // pass, where the state is already borrowed.
                ctx.show_viewport_immediate(p.viewport_id(), builder, |ui, _class| self.popout_pass(ui, p));
            } else {
                let shared = shared.clone();
                ctx.show_viewport_deferred(p.viewport_id(), builder, move |ui, _class| {
                    lock(&shared).popout_pass(ui, p);
                });
            }
        }
        for id in repaint_targets(&open, None) {
            ctx.request_repaint_of(id);
        }
    }

    /// Redraw the open pop-outs (from `App::logic` while the main window isn't drawn).
    pub(crate) fn repaint_popouts(&self, ctx: &egui::Context) {
        for id in repaint_targets(&self.open_popouts(), None) {
            ctx.request_repaint_of(id);
        }
    }

    /// One pass of pop-out `p`'s window.
    fn popout_pass(&mut self, ui: &mut egui::Ui, p: Popout) {
        let vctx = ui.ctx().clone();
        if !self.popout_is_open(p) {
            // Closed (or its node deleted) since the main window's last pass: the window goes when
            // that registers it no more, which waits for the main window to be drawn.
            egui::CentralPanel::default().show(ui, |ui| {
                ui.weak("Closed.");
            });
            return;
        }
        let status = self.status.clone();
        egui::CentralPanel::default().show(ui, |ui| match p {
            Popout::Node(id) => {
                props_scroll(ui, |ui| {
                    if let Some(idx) = self.nodes.iter().position(|n| n.id == id) {
                        self.node_props_body(ui, idx);
                    }
                });
            }
            Popout::Hardware => {
                egui::ScrollArea::vertical().show(ui, |ui| self.hardware_panel(ui));
            }
            Popout::Analyze => self.analyze_panel(ui),
            Popout::Monitor => {
                // Poll the workers here too: the main window may not be drawn.
                self.monitor_tick();
                self.monitor_panel(ui);
                if self.monitor_busy() {
                    vctx.request_repaint();
                }
            }
        });
        self.note_viewport_interaction(&vctx);
        // The user closed the OS window (title-bar X / Alt-F4).
        let closed = vctx.input(|i| i.viewport().close_requested());
        if closed {
            self.close_popout(p);
        }
        // Anything done here may show elsewhere (the canvas, the status bar, another pop-out).
        if closed || self.status != status || edit_input(&vctx) {
            for id in repaint_targets(&self.open_popouts(), Some(p)) {
                vctx.request_repaint_of(id);
            }
        }
    }

    /// Work the main window normally does in its pass, run from `App::logic` while it isn't drawn
    /// so the pop-outs keep working: Live tuning, meters, the monitor, undo steps, and redrawing the
    /// pop-outs with the result.
    pub(crate) fn hidden_tick(&mut self, ctx: &egui::Context) {
        self.live_tick(ctx);
        if self.live_job.is_some() {
            ctx.request_repaint();
        }
        self.meters_tick(ctx);
        self.monitor_tick();
        self.history_tick(ctx);
        self.repaint_popouts(ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The editor state is shared with the pop-outs' deferred callbacks, which must be `Send`.
    #[test]
    fn editor_state_is_send() {
        fn is_send<T: Send>() {}
        is_send::<App>();
        fn is_send_sync<T: Send + Sync>() {}
        is_send_sync::<SharedApp>();
    }

    #[test]
    fn a_popout_edit_repaints_the_main_window_and_the_other_popouts() {
        let open = [Popout::Node(3), Popout::Hardware, Popout::Monitor];
        let from_hw = repaint_targets(&open, Some(Popout::Hardware));
        assert_eq!(
            from_hw,
            vec![egui::ViewportId::ROOT, Popout::Node(3).viewport_id(), Popout::Monitor.viewport_id()]
        );
        // A main-window pass redraws every pop-out (not itself).
        let from_root = repaint_targets(&open, None);
        assert_eq!(from_root, open.iter().map(|p| p.viewport_id()).collect::<Vec<_>>());
    }

    #[test]
    fn same_input_time_means_no_ui_pass_ran() {
        let mut last = None;
        assert!(!same_pass(&mut last, 1.0)); // first logic call
        assert!(!same_pass(&mut last, 1.5)); // a ui pass began in between
        assert!(same_pass(&mut last, 1.5)); // logic only
        assert!(same_pass(&mut last, 1.5));
        assert!(!same_pass(&mut last, 2.0)); // drawn again
    }

    #[test]
    fn closing_and_deleting_close_the_popouts() {
        let mut app = App::new_demo();
        let (a, b) = (app.nodes[0].id, app.nodes[1].id);
        app.popups = vec![a, b];
        app.hw_open = true;
        app.monitor_open = true;
        assert_eq!(
            app.open_popouts(),
            vec![Popout::Node(a), Popout::Node(b), Popout::Hardware, Popout::Monitor]
        );
        app.close_popout(Popout::Node(a));
        app.close_popout(Popout::Monitor);
        assert_eq!(app.open_popouts(), vec![Popout::Node(b), Popout::Hardware]);
        assert_eq!(app.popups, vec![b], "the list keeps only open pop-outs");
        // A deleted node's pop-out is no longer open (and is dropped from the list next pass).
        app.sel_nodes = vec![1];
        app.delete_selection();
        assert!(!app.popout_is_open(Popout::Node(b)));
        assert_eq!(app.open_popouts(), vec![Popout::Hardware]);
    }

    #[test]
    fn a_closed_busy_popout_no_longer_holds_back_undo() {
        let shared: SharedApp = Arc::new(Mutex::new(App::new_demo()));
        let ctx = egui::Context::default();
        let mut app = lock(&shared);
        let b = app.nodes[1].id;
        app.popups = vec![b];
        app.busy_viewports.insert(Popout::Node(b).viewport_id());
        app.close_popout(Popout::Node(b));
        ctx.run_ui(Default::default(), |ui| app.popout_windows(ui.ctx(), &shared)).textures_delta.clear();
        assert!(app.busy_viewports.is_empty());
    }
}
