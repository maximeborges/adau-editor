//! The Analyze and param-RAM Monitor windows (schematic recovery from a running board).

use super::*;

/// What a one-shot param-RAM read in the Monitor should do with its result.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum ReadAction {
    /// Store as the A/B-diff baseline (snapshot A).
    CaptureA,
    /// Diff against snapshot A (snapshot B).
    DiffVsA,
    /// Just refresh the snapshot (single read, no polling).
    Refresh,
}

/// Pack program-RAM read-back (5 big-endian bytes per 40-bit word) into `u64`s for the reconstructor.
pub(crate) fn words5_to_u64(words: &[[u8; 5]]) -> Vec<u64> {
    words
        .iter()
        .map(|w| {
            (w[0] as u64) << 32 | (w[1] as u64) << 24 | (w[2] as u64) << 16 | (w[3] as u64) << 8 | w[4] as u64
        })
        .collect()
}

impl App {
    pub(crate) fn analyze_window(&mut self, ctx: &egui::Context) {
        if self.analyze_open {
            let mut keep = true;
            ctx.show_viewport_immediate(
                egui::ViewportId::from_hash_of("analyze-program"),
                egui::ViewportBuilder::default()
                    .with_title("Analyze program (reconstructed cell graph)")
                    .with_inner_size([560.0, 720.0]),
                |vctx, _class| {
                    egui::CentralPanel::default().show(vctx, |ui| {
                        self.analyze_panel(ui);
                    });
                    self.note_viewport_interaction(vctx);
                    if vctx.input(|i| i.viewport().close_requested()) {
                        keep = false;
                    }
                },
            );
            self.analyze_open = keep;
        }
    }

    pub(crate) fn monitor_window(&mut self, ctx: &egui::Context) {
        if self.monitor_open {
            let mut keep = true;
            ctx.show_viewport_immediate(
                egui::ViewportId::from_hash_of("param-monitor"),
                egui::ViewportBuilder::default()
                    .with_title("Param-RAM monitor (recover schematic from MCU writes)")
                    .with_inner_size([620.0, 760.0]),
                |vctx, _class| {
                    egui::CentralPanel::default().show(vctx, |ui| {
                        self.monitor_panel(ui);
                    });
                    self.note_viewport_interaction(vctx);
                    if vctx.input(|i| i.viewport().close_requested()) {
                        keep = false;
                    }
                },
            );
            self.monitor_open = keep;
            if self.monitor_job.is_some()
                || self.mon_read_job.is_some()
                || self.mon_write_job.is_some()
                || self.mon_pot_job.is_some()
            {
                ctx.request_repaint();
            }
        } else if self.monitor_job.is_some() {
            // Window closed → stop watching.
            if let Some((_, stop)) = self.monitor_job.take() {
                stop.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }

    /// Render the Hardware-configuration panel: grouped friendly controls mirroring SigmaStudio's
    /// Hardware-Config tab (Audio ADCs/DACs, Reference, Serial Input, DSP Core, Serial Output, GPIO,
    /// Control ADC), each encoding a specific ADAU1701 register bitfield, plus a collapsible raw grid
    /// covering the full modelled register set. See `docs/HARDWARE.md` for the register/bit map and
    /// what stayed raw. All controls write through the underlying raw registers, so the default boot
    /// image is byte-identical to the historical capture.
    /// Reconstruct a cell graph from the program the device is running (the connect-time program-RAM
    /// read-back in `dev_program`), or — if no device read is available — from the current compile,
    /// so the machinery is demonstrable offline. Caches the rendered report in `self.analysis`.
    pub(crate) fn run_analysis(&mut self) {
        use sigma100::reconstruct::{describe, reconstruct, Category};
        let (program, source) = if let Some(words) = &self.dev_program {
            (words5_to_u64(words), format!("device program RAM ({} words read back)", words.len()))
        } else if let Some(p) = &self.last {
            (p.program.clone(), "current compile (no device read-back available)".to_string())
        } else {
            match self.compile_program() {
                Ok(p) => (p.program, "current compile".to_string()),
                Err(e) => {
                    self.set_status(format!("Analyze: nothing to analyze — {e}"));
                    self.analysis = None;
                    return;
                }
            }
        };
        let r = reconstruct(&program);
        let identified = r.cells.iter().filter(|c| !matches!(c.category, Category::Unmatched)).count();
        self.set_status(format!(
            "Analyzed: {identified} cell(s) identified, {}/{} words matched ({source}).",
            r.matched_words, r.total_nonnop_words
        ));
        self.analysis = Some((describe_compact(&r, &describe(&r)), source));
    }

    /// Drain param-RAM snapshots from the monitor poll worker, updating `mon_snapshot` and marking
    /// which addresses just changed (the MCU's writes) for the recently-written highlight.
    pub(crate) fn monitor_tick(&mut self) {
        let snaps: Vec<Result<Vec<f64>, String>> =
            self.monitor_job.as_ref().map(|(rx, _)| rx.try_iter().collect()).unwrap_or_default();
        for snap in snaps {
            match snap {
                Ok(values) => {
                    self.device_ok();
                    if self.mon_snapshot.len() == values.len() {
                        let now = std::time::Instant::now();
                        for (a, (old, new)) in self.mon_snapshot.iter().zip(&values).enumerate() {
                            if (old - new).abs() > 1e-7 {
                                self.mon_changed.insert(a as u16, now);
                            }
                        }
                    }
                    self.mon_snapshot = values;
                }
                Err(e) => self.set_status(format!("Monitor: param read failed: {e}")),
            }
        }
        // Drain the one-shot read worker (Capture A / Diff / Refresh).
        let read = self.mon_read_job.as_ref().map(|rx| rx.try_recv());
        match read {
            Some(Ok(res)) => {
                self.mon_read_job = None;
                let action = self.mon_read_pending.take();
                match res {
                    Ok(vals) => {
                        self.device_ok();
                        self.mon_snapshot = vals.clone();
                        match action {
                            Some(ReadAction::CaptureA) => {
                                self.mon_snap_a = Some(vals);
                                self.mon_diff = None;
                                self.set_status(
                                    "Baseline A captured — now move ONE control, then Diff vs A.",
                                );
                            }
                            Some(ReadAction::DiffVsA) => {
                                self.monitor_compute_diff();
                                self.set_status("Diff computed (see the A/B diff panel).");
                            }
                            _ => self.set_status("Param RAM read."),
                        }
                    }
                    Err(e) => self.set_status(format!("Monitor: read failed: {e}")),
                }
            }
            Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                self.mon_read_job = None;
                self.set_status("Monitor: read failed: the device worker stopped unexpectedly.");
            }
            _ => {}
        }
        // Drain the aux-ADC pot-probe worker.
        let pots = self.mon_pot_job.as_ref().map(|rx| rx.try_recv());
        match pots {
            Some(Ok(res)) => {
                self.mon_pot_job = None;
                match res {
                    Ok(vals) => {
                        self.device_ok();
                        self.mon_pots = Some(vals);
                        self.set_status(
                            "Pot probe loaded — aux-ADC channels read. Turn a pot and \
                                         re-read (or Watch addr 0..3).",
                        );
                    }
                    Err(e) => self.set_status(format!("Pot probe failed: {e}")),
                }
            }
            Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                self.mon_pot_job = None;
                self.set_status("Pot probe failed: the device worker stopped unexpectedly.");
            }
            _ => {}
        }
        // Drain the one-shot zero-write worker.
        let zeroed = self.mon_write_job.as_ref().map(|rx| rx.try_recv());
        match zeroed {
            Some(Ok(res)) => {
                self.mon_write_job = None;
                match res {
                    Ok(m) | Err(m) => self.set_status(m),
                }
            }
            Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                self.mon_write_job = None;
                self.set_status("Monitor: write failed: the device worker stopped unexpectedly.");
            }
            _ => {}
        }
    }

    /// Start/stop the background param-RAM poll worker (~4 Hz full-RAM reads).
    pub(crate) fn monitor_set_watch(&mut self, on: bool) {
        if on && self.transfer_busy() {
            return;
        }
        if on && self.monitor_job.is_none() {
            let (tx, rx) = std::sync::mpsc::channel();
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            self.monitor_job = Some((rx, stop.clone()));
            let dev = self.dev.clone();
            let conn = self.connection.clone();
            std::thread::spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let res = with_device(&dev, &conn, |d| d.read_param_words(1024));
                    let decoded = res
                        .map(|words| {
                            words.into_iter().map(compile::CompiledProgram::decode_readback).collect()
                        })
                        .map_err(|e| format!("{e}"));
                    let stop_now = decoded.is_err();
                    if tx.send(decoded).is_err() {
                        break;
                    }
                    if stop_now {
                        break;
                    } // a read error dropped the handle; stop and let user retry
                    std::thread::sleep(std::time::Duration::from_millis(250));
                }
            });
        } else if !on {
            if let Some((_, stop)) = self.monitor_job.take() {
                stop.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }

    /// Write zeros to the entire param RAM (all 1024 words) on a worker thread. Handy for the
    /// recovery workflow: zero everything, then whatever the MCU re-writes stands out against zero.
    pub(crate) fn monitor_zero(&mut self) {
        if self.mon_write_job.is_some() || self.transfer_busy() {
            return;
        } // already in flight
        let (tx, rx) = std::sync::mpsc::channel();
        self.mon_write_job = Some(rx);
        let dev = self.dev.clone();
        let conn = self.connection.clone();
        std::thread::spawn(move || {
            let words: Vec<(u16, [u8; 4])> = (0..1024u16).map(|a| (a, [0u8; 4])).collect();
            let res = with_device(&dev, &conn, |d| d.write_param_words(&words))
                .map(|_| "Param RAM zeroed (all 1024 words).".to_string())
                .map_err(|e| format!("Zero param RAM failed: {e}"));
            let _ = tx.send(res);
        });
        self.set_status("Zeroing param RAM…");
    }

    /// Single-shot param-RAM read (NO continuous polling), so it doesn't hold the I2C bus and fight
    /// an MCU that writes on encoder/knob events. `action` decides what happens with the result.
    pub(crate) fn monitor_read_once(&mut self, action: ReadAction) {
        if self.mon_read_job.is_some() || self.transfer_busy() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.mon_read_job = Some(rx);
        self.mon_read_pending = Some(action);
        let dev = self.dev.clone();
        let conn = self.connection.clone();
        std::thread::spawn(move || {
            let res = with_device(&dev, &conn, |d| d.read_param_words(1024))
                .map(|w| w.into_iter().map(compile::CompiledProgram::decode_readback).collect())
                .map_err(|e| format!("{e}"));
            let _ = tx.send(res);
        });
        self.set_status("Reading param RAM (one shot)…");
    }

    /// Download the aux-ADC pot probe (copies AUX_ADC_0..3 into readable slots 0..3) with the current
    /// hardware config (which must have the pot pins set to Aux-ADC + the control ADC enabled — the
    /// Hardware panel's "All GPIO-input pins → Aux ADC" button does that), then read the 4 slots.
    /// Replaces the running program with the probe. After this, plain reads / Watch of addr 0..3 show
    /// live pot positions.
    pub(crate) fn monitor_probe_pots(&mut self) {
        if self.mon_pot_job.is_some() || self.transfer_busy() {
            return;
        }
        let (words, addrs) = match sigma100::recover::aux_adc_probe_program(4) {
            Ok(v) => v,
            Err(e) => {
                self.set_status(format!("Pot probe build failed: {e}"));
                return;
            }
        };
        // Minimal CompiledProgram carrying just the probe words (no coeffs/params).
        let prog = compile::CompiledProgram {
            program: words,
            spi_map: vec![],
            params: vec![],
            data_used: addrs.len() as u16,
            coeff_used: 0,
            readback: vec![],
            cell_cost: vec![],
        };
        // Ensure the aux ADC is actually on for the probe, regardless of the saved config.
        let mut hw = self.hw.clone();
        hw.set_control_adc_enabled(true);
        let (tx, rx) = std::sync::mpsc::channel();
        self.mon_pot_job = Some(rx);
        let dev = self.dev.clone();
        let conn = self.connection.clone();
        std::thread::spawn(move || {
            let res = with_device(&dev, &conn, |d| {
                d.download_live_with(&prog, &hw)?;
                d.read_words(&addrs)
            })
            .map(|w| w.into_iter().map(compile::CompiledProgram::decode_readback).collect())
            .map_err(|e| format!("{e}"));
            let _ = tx.send(res);
        });
        self.set_status("Loading aux-ADC pot probe + reading channels…");
    }

    /// Build the A→B diff report: which addresses changed between snapshot A and the current
    /// snapshot, old→new (value + dB). This is how a control gets mapped to its param addresses —
    /// e.g. rotating the master-volume encoder changed only addr 7.
    pub(crate) fn monitor_compute_diff(&mut self) {
        let Some(a) = &self.mon_snap_a else {
            self.mon_diff = Some("No baseline — press “Capture A” first.".into());
            return;
        };
        let b = &self.mon_snapshot;
        if a.len() != b.len() {
            self.mon_diff = Some("Snapshot sizes differ — recapture A.".into());
            return;
        }
        let db = |v: f64| {
            if v.abs() > 1e-9 {
                format!("{:+.1} dB", 20.0 * v.abs().log10())
            } else {
                "-inf".into()
            }
        };
        let mut changed: Vec<String> = Vec::new();
        for (addr, (&x, &y)) in a.iter().zip(b).enumerate() {
            if (x - y).abs() > 1e-7 {
                changed.push(format!("  addr {addr:>4}: {x:.6} ({}) -> {y:.6} ({})", db(x), db(y)));
            }
        }
        self.mon_diff = Some(if changed.is_empty() {
            "No addresses changed between A and B.".into()
        } else {
            format!(
                "{} address(es) changed from A to B (that's the control you moved):\n{}",
                changed.len(),
                changed.join("\n")
            )
        });
    }

    /// Dense param snapshot: addresses `0..=last-non-zero`, INCLUDING zeros, so flat biquads
    /// (`[1,0,0,0,0]`) group as 5-runs instead of collapsing to phantom unity gains.
    pub(crate) fn mon_dense_params(&self) -> Vec<sigma100::recover::Param> {
        use sigma100::recover::Param;
        let last = self.mon_snapshot.iter().rposition(|v| v.abs() > 1e-6);
        match last {
            Some(n) => (0..=n).map(|a| Param { addr: a as u16, value: self.mon_snapshot[a] }).collect(),
            None => Vec::new(),
        }
    }

    /// Recover a candidate schematic from the current param-RAM snapshot.
    pub(crate) fn run_recovery(&mut self) {
        use sigma100::recover::{describe, recover};
        let params = self.mon_dense_params();
        if params.is_empty() {
            self.mon_recover = Some(
                "No non-zero param values yet — read the RAM first (with the \
                                     board powered so its MCU has written the factory values)."
                    .into(),
            );
            return;
        }
        let nodes = recover(&params);
        self.mon_recover = Some(describe(&nodes));
    }

    /// Materialise the recovered schematic as actual editor nodes + wiring: In → (one cell per
    /// recovered node, in address order) → Out, connected as a LINEAR chain. Gains become
    /// `Gain1940AlgNS` cells; biquads become `EQ1940Single` cells carrying the exact recovered
    /// coefficients (so the compiled program matches the observed filter). Topology beyond a straight
    /// chain (parallel crossover branches, taps) can't be inferred from param addresses — the user
    /// rewires those. Replaces the current canvas.
    pub(crate) fn build_recovered_schematic(&mut self) {
        use sigma100::recover::{recover, NodeKind};
        let params = self.mon_dense_params();
        if params.is_empty() {
            self.set_status("Nothing to build — read the param RAM first (Watch, board powered).");
            return;
        }
        let rnodes = recover(&params);
        if rnodes.is_empty() {
            self.set_status("Recovery produced no nodes.");
            return;
        }

        self.nodes.clear();
        self.wires.clear();
        self.sel_nodes.clear();
        self.sel_wires.clear();
        self.popups.clear();

        let (x0, y, dx) = (120.0_f32, 260.0_f32, 210.0_f32);
        self.add_node_at(Kind::In { mode: InMode::I2s }, Pos2::new(x0, y));
        let mut prev = 0usize; // producer node index (output pin 0)
        let mut x = x0 + dx;
        for rn in &rnodes {
            let idx = self.nodes.len();
            match &rn.kind {
                NodeKind::Gain { linear, .. } => {
                    self.add_node_at(Kind::Cell("Gain1940AlgNS".into()), Pos2::new(x, y));
                    self.nodes[idx].params = vec![*linear];
                }
                NodeKind::Biquad(info) => {
                    self.add_node_at(Kind::Cell("EQ1940Single".into()), Pos2::new(x, y));
                    let b = info.bq;
                    // EQ1940Single param order = [0B1,1B1,2B1,1A1,2A1] = [b0,b1,b2,A1,A2].
                    self.nodes[idx].params = vec![b.b0, b.b1, b.b2, b.adau_a1(), b.adau_a2()];
                }
            }
            self.wires.push(Wire {
                from: (prev, 0),
                to: (idx, 0),
                elbow: true,
                bend: None,
                route: Vec::new(),
            });
            prev = idx;
            x += dx;
        }
        let out = self.nodes.len();
        self.add_node_at(Kind::Out { digout: 8 }, Pos2::new(x, y));
        self.wires.push(Wire { from: (prev, 0), to: (out, 0), elbow: true, bend: None, route: Vec::new() });

        self.sel_nodes.clear();
        self.needs_fit = true;
        self.compile();
        self.set_status(format!(
            "Built a {}-cell linear chain from recovery — rewire any parallel branches \
             (e.g. crossovers) by hand.",
            rnodes.len()
        ));
    }

    /// Render the reconstruction report: source + the monospace cell/param listing.
    pub(crate) fn analyze_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Reconstructed cell graph");
        let source = self.analysis.as_ref().map(|(_, s)| s.clone()).unwrap_or_default();
        ui.label(
            egui::RichText::new(format!(
                "Source: {source}. Each program instruction is matched against the 269 catalog cell \
             templates (modulo address renaming). The “Controllable params” list maps each \
             param-RAM address an MCU could write to the node it drives."
            ))
            .weak(),
        );
        ui.horizontal(|ui| {
            if ui.button("Re-read + re-analyze").clicked() {
                self.run_analysis();
            }
            if ui.button("Copy").clicked() {
                if let Some((txt, _)) = &self.analysis {
                    ui.ctx().copy_text(txt.clone());
                }
            }
        });
        ui.separator();
        egui::ScrollArea::both().show(ui, |ui| match &self.analysis {
            Some((txt, _)) => {
                ui.add(egui::Label::new(egui::RichText::new(txt).monospace()).wrap());
            }
            None => {
                ui.label("Nothing analyzed yet.");
            }
        });
    }

    /// Render the param-RAM monitor: watch what the MCU writes, and recover a schematic from it.
    pub(crate) fn monitor_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Param-RAM monitor");
        ui.label(
            egui::RichText::new(
                "For a board whose program you don't have: with the board powered so its MCU streams the \
             factory live-property updates, this reads param RAM back over the USBi. Addresses that \
             just changed are highlighted (turn a knob to see which coeffs it drives). “Recover” \
             groups the values into likely nodes: runs of 5 become a biquad/EQ (with its response), single values a gain.",
            )
            .weak(),
        );
        ui.separator();

        let present = self.device_available();
        const NEED_DEVICE: &str = "Connect a USBi (with the board powered) to use this.";
        if !present {
            ui.label(
                egui::RichText::new("No USBi connected — the read/write controls below are disabled.")
                    .color(Color32::from_rgb(230, 180, 90)),
            );
        }
        let watching = self.monitor_job.is_some();
        let has_data = !self.mon_snapshot.is_empty();
        const NEED_DATA: &str = "Read param RAM first (Watch or Read once).";
        ui.horizontal(|ui| {
            let mut w = watching;
            if ui
                .add_enabled(present || watching, egui::Checkbox::new(&mut w, "Watch (poll ~4 Hz)"))
                .on_disabled_hover_text(NEED_DEVICE)
                .changed()
            {
                self.monitor_set_watch(w);
            }
            if ui
                .add_enabled(has_data, egui::Button::new("Recover schematic"))
                .on_disabled_hover_text(NEED_DATA)
                .clicked()
            {
                self.run_recovery();
            }
            if ui
                .add_enabled(has_data, egui::Button::new("Build nodes"))
                .on_disabled_hover_text(NEED_DATA)
                .on_hover_text(
                    "Create the recovered nodes on the canvas, wired from In to Out as a \
                                linear chain (gains + EQ cells with the exact coefficients). \
                                Replaces the current schematic; rewire parallel branches by hand.",
                )
                .clicked()
            {
                self.build_recovered_schematic();
            }
            if ui.button("Clear changes").clicked() {
                self.mon_changed.clear();
            }
            let writing = self.mon_write_job.is_some();
            if ui
                .add_enabled(present && !writing, egui::Button::new("Zero param RAM"))
                .on_disabled_hover_text(NEED_DEVICE)
                .on_hover_text(
                    "Write 0 to all 1024 param words. Tip: zero, then watch which \
                                addresses the MCU re-writes — those are the live-updated properties.",
                )
                .clicked()
            {
                self.monitor_zero();
            }
        });
        let nonzero = self.mon_snapshot.iter().filter(|v| v.abs() > 1e-6).count();
        ui.label(format!(
            "{} param words read · {nonzero} non-zero{}",
            self.mon_snapshot.len(),
            if watching { " · watching" } else { "" },
        ));
        ui.separator();

        // --- Map a control (single-shot A/B diff) — for MCU controls that share the I2C bus (an
        // encoder / knob whose MCU writes collide with continuous polling). No polling here: read
        // once for A, physically move ONE control (disconnect the USBi data lines if the MCU needs
        // the bus, then reconnect), read once for B → the changed addresses ARE that control. ---
        ui.label(egui::RichText::new("Map a control (bus-safe A/B diff)").strong());
        ui.label(
            egui::RichText::new(
                "1) Capture A · 2) move ONE control (disconnect USBi if it shares I2C, then reconnect) · \
             3) Diff vs A: the changed addresses are that control.",
            )
            .weak(),
        );
        let reading = self.mon_read_job.is_some();
        ui.horizontal(|ui| {
            let has_a = self.mon_snap_a.is_some();
            if ui
                .add_enabled(present && !reading, egui::Button::new("1. Capture A"))
                .on_disabled_hover_text(NEED_DEVICE)
                .clicked()
            {
                self.monitor_read_once(ReadAction::CaptureA);
            }
            if ui
                .add_enabled(present && !reading && has_a, egui::Button::new("2. Diff vs A"))
                .on_hover_text(if has_a { "Read now + compare to baseline A." } else { "Capture A first." })
                .clicked()
            {
                self.monitor_read_once(ReadAction::DiffVsA);
            }
            if ui
                .add_enabled(present && !reading, egui::Button::new("Read once"))
                .on_disabled_hover_text(NEED_DEVICE)
                .clicked()
            {
                self.monitor_read_once(ReadAction::Refresh);
            }
            ui.label(if self.mon_snap_a.is_some() { "A: captured" } else { "A: not captured" });
        });
        if let Some(diff) = &self.mon_diff {
            egui::CollapsingHeader::new("A/B diff").default_open(true).show(ui, |ui| {
                if ui.button("Copy").clicked() {
                    ui.ctx().copy_text(diff.clone());
                }
                ui.add(egui::Label::new(egui::RichText::new(diff).monospace()).wrap());
            });
        }
        ui.separator();

        // --- Aux-ADC pots (potentiometers wired to the ADAU aux ADC, not the MCU) ---
        // The aux-ADC results live at DSP addresses 1557..1560 — ABOVE readable param RAM — so a
        // plain read can't see them. This loads a tiny probe program that copies them into readable
        // slots 0..3. Requires the pot pins set to Aux-ADC + control ADC enabled (Hardware panel).
        ui.label(egui::RichText::new("Pots via aux ADC").strong());
        ui.label(
            egui::RichText::new(
                "Pots don't hit the MCU — they go DSP-internal via the aux ADC (addr 1557–1560, not \
             directly readable). First set the pins to Aux-ADC (Hardware panel), then load this probe \
             (copies the 4 channels into readable slots 0–3). Replaces the running program.",
            )
            .weak(),
        );
        let probing = self.mon_pot_job.is_some();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(present && !probing, egui::Button::new("Load aux-ADC pot probe"))
                .on_disabled_hover_text(NEED_DEVICE)
                .clicked()
            {
                self.monitor_probe_pots();
            }
            if let Some(pots) = &self.mon_pots {
                let s: Vec<String> = pots.iter().enumerate().map(|(i, v)| format!("ch{i}={v:.4}")).collect();
                ui.label(egui::RichText::new(s.join("  ")).monospace());
            }
        });
        if self.mon_pots.is_some() {
            ui.label(
                egui::RichText::new(
                    "Now turn a pot and press “Read once” (or Watch) — addr 0–3 track the pots. If they \
                 stay put, the pot isn't on that aux-ADC channel (or is analog / not DSP-connected).",
                )
                .weak(),
            );
        }
        ui.separator();

        // Recovery report (if any).
        if let Some(rep) = &self.mon_recover {
            egui::CollapsingHeader::new("Recovered schematic").default_open(true).show(ui, |ui| {
                if ui.button("Copy").clicked() {
                    ui.ctx().copy_text(rep.clone());
                }
                ui.add(egui::Label::new(egui::RichText::new(rep).monospace()).wrap());
            });
            ui.separator();
        }

        // Non-zero / recently-changed param table.
        let now = std::time::Instant::now();
        egui::ScrollArea::vertical().show(ui, |ui| {
            egui::Grid::new("mon-grid").num_columns(3).striped(true).show(ui, |ui| {
                ui.label(egui::RichText::new("addr").strong());
                ui.label(egui::RichText::new("value (5.23)").strong());
                ui.label(egui::RichText::new("dB").strong());
                ui.end_row();
                for (a, &v) in self.mon_snapshot.iter().enumerate() {
                    let recent = self
                        .mon_changed
                        .get(&(a as u16))
                        .map(|t| now.duration_since(*t).as_secs_f32() < 3.0)
                        .unwrap_or(false);
                    if v.abs() <= 1e-6 && !recent {
                        continue;
                    }
                    // Highlight rows the MCU just wrote.
                    let col = if recent { Color32::from_rgb(255, 210, 90) } else { Color32::from_gray(210) };
                    ui.label(egui::RichText::new(format!("{a}")).color(col).monospace());
                    ui.label(egui::RichText::new(format!("{v:.6}")).color(col).monospace());
                    let db = if v.abs() > 1e-9 {
                        format!("{:+.1}", 20.0 * v.abs().log10())
                    } else {
                        "-∞".into()
                    };
                    ui.label(egui::RichText::new(db).color(col).monospace());
                    ui.end_row();
                }
            });
        });
    }
}

/// The reconstruction as text, with each run of unmatched words collapsed into one line (the engine's
/// `describe` lists every unmatched word separately, which buries the identified cells). `full` is
/// `describe`'s output, whose "Controllable params" section is kept verbatim.
fn describe_compact(r: &sigma100::reconstruct::Reconstruction, full: &str) -> String {
    use sigma100::reconstruct::Category;
    use std::fmt::Write;
    let identified = r.cells.iter().filter(|c| !matches!(c.category, Category::Unmatched)).count();
    let mut s = format!(
        "Identified {identified} cell(s); {}/{} non-NOP words matched.\n",
        r.matched_words, r.total_nonnop_words
    );
    let mut i = 0;
    while i < r.cells.len() {
        let c = &r.cells[i];
        if matches!(c.category, Category::Unmatched) {
            let mut j = i;
            while j + 1 < r.cells.len() && matches!(r.cells[j + 1].category, Category::Unmatched) {
                j += 1;
            }
            let last = &r.cells[j];
            let words: usize = r.cells[i..=j].iter().map(|c| c.len).sum();
            let _ = writeln!(
                s,
                "  @w{:<4} · {words} unmatched word(s) (to w{})",
                c.start,
                last.start + last.len - 1
            );
            i = j + 1;
            continue;
        }
        let _ = write!(s, "  @w{:<4} {:<28} {:?}", c.start, c.name(), c.category);
        if !c.params.is_empty() {
            let ps: Vec<String> = c
                .params
                .iter()
                .map(|(n, a)| format!("{}→{a}", if n.is_empty() { "coeff" } else { n }))
                .collect();
            let _ = write!(s, "  params: {}", ps.join(", "));
        }
        s.push('\n');
        i += 1;
    }
    if let Some(at) = full.find("Controllable params") {
        s.push_str(&full[at..]);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_analysis_collapses_unmatched_runs() {
        let cfg = std::env::temp_dir().join(format!("adau-editor-test-analyze-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &cfg);
        let app = App::new_demo();
        let prog = compile::compile_ic(&app.build_ic()).unwrap();
        let r = sigma100::reconstruct::reconstruct(&prog.program);
        let text = describe_compact(&r, &sigma100::reconstruct::describe(&r));
        let lines: Vec<&str> = text.lines().collect();
        assert!(
            lines.windows(2).all(|w| !(w[0].contains("unmatched word") && w[1].contains("unmatched word"))),
            "{text}"
        );
        assert!(text.contains("input (ser_port read)"), "{text}");
        let _ = std::fs::remove_dir_all(cfg);
    }
}
