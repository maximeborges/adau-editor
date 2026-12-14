//! Simulation mode (Device ▸ Simulation): the design runs on the instruction-level simulator
//! (`sigma100::sim`) instead of a board, and you hear it. The simulated board is a regular device
//! (`Connection::Sim`), so Download, Live tuning, safeload, Meters and the live-lit selector cases
//! work exactly as with hardware. This module adds the audio side: sources per DSP input (test
//! signals, audio files, the system input), the outputs played on the system output / recorded to
//! WAV / shown on a scope and spectrum, a virtual board (GPIO pins, aux ADCs), and offline
//! rendering to WAV.

#[cfg(target_os = "linux")]
pub(crate) mod jack_io;
pub(crate) mod runtime;
pub(crate) mod sources;

use super::*;
use runtime::{AudioIo, ClipCache, Runtime, Shared, SimConfig};
use sigma100::simdev::{SimBoard, GPIO_HIGH, INPUTS, OUTPUTS};
use sources::Source;
use std::sync::atomic::Ordering;

/// Labels of the DSP's input channels (the order `ser_port` reads them).
pub(crate) const INPUT_NAMES: [&str; INPUTS] = [
    "ADC0 (L)", "ADC1 (R)", "SDIN0 L", "SDIN0 R", "SDIN1 L", "SDIN1 R", "SDIN2 L", "SDIN2 R", "SDIN3 L",
    "SDIN3 R",
];
/// Labels of the `digout` channels.
pub(crate) const OUTPUT_NAMES: [&str; OUTPUTS] =
    ["DIG0", "DIG1", "DIG2", "DIG3", "DIG4", "DIG5", "DIG6", "DIG7", "DAC0", "DAC1", "DAC2", "DAC3"];

/// Where the simulation's audio goes and comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Backend {
    /// A system audio device (cpal): the panel maps outputs onto the device's channels.
    System,
    /// Named PipeWire / JACK ports, one per DSP input and output, routed outside the app.
    Jack,
}

/// The running JACK client, as shown in the panel.
#[derive(Clone, Debug)]
pub(crate) struct JackInfo {
    pub(crate) name: String,
    pub(crate) rate: u32,
    pub(crate) period: u32,
    pub(crate) connected: Vec<(String, String)>,
}

/// An audio device as offered in the panel: its stable id (what is stored and opened) and a label
/// (the device's name, made unique when several devices share it).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DeviceEntry {
    pub(crate) id: String,
    pub(crate) label: String,
}

/// A request from the Simulation window that needs the editor (the document, the connection):
/// carried out by `App::simulation_logic`, which runs even while the main window is hidden.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum SimCmd {
    TurnOn,
    Play,
    Stop,
    Download,
    Render,
}

/// What the Simulation window shows and edits. The window is its own OS window drawn independently
/// of the main window (a deferred viewport: it keeps running while the main window is hidden), so
/// this state is shared with it.
pub(crate) struct Panel {
    /// The Simulation window is open.
    pub(crate) open: bool,
    /// Mirrors of the editor's state, refreshed by `App::simulation_logic`.
    enabled: bool,
    playing: bool,
    jack: Option<JackInfo>,
    used_inputs: Vec<usize>,
    status: String,
    /// Virtual board: MP pin levels and aux-ADC positions (0..1).
    pub(crate) gpio: [bool; 12],
    pub(crate) aux: [f32; 4],
    /// System audio devices (None = not used), and the devices found by the last scan.
    out_dev: Option<DeviceEntry>,
    in_dev: Option<DeviceEntry>,
    out_devs: Vec<DeviceEntry>,
    in_devs: Vec<DeviceEntry>,
    /// System audio vs. PipeWire / JACK ports, the JACK client name, and whether DAC0 / DAC1 are
    /// connected to the system playback when playing (off by default: routing is the user's).
    pub(crate) backend: Backend,
    pub(crate) jack_client: String,
    pub(crate) jack_connect: bool,
    /// Record the outputs to this file while playing.
    record_to: Option<std::path::PathBuf>,
    /// Scope / spectrum: which output, spectrum view.
    scope_ch: usize,
    spectrum: bool,
    /// Offline render length when no audio file sets it.
    pub(crate) render_secs: f32,
    /// Displayed levels (decaying).
    in_level: [f32; INPUTS],
    out_level: [f32; OUTPUTS],
    /// Requests for the editor.
    cmds: Vec<SimCmd>,
    /// The Simulation window's open file dialog (run off the UI thread).
    dialog: Option<crate::file_dialog::Pending<SimPick>>,
}

/// What a Simulation-window file dialog was opened for.
enum SimPick {
    /// The WAV file to record to while playing.
    Record,
    /// The audio file feeding input channel `ch`.
    Source(usize),
}

impl Default for Panel {
    fn default() -> Self {
        Panel {
            open: false,
            enabled: false,
            playing: false,
            jack: None,
            used_inputs: Vec::new(),
            status: String::new(),
            gpio: [false; 12],
            aux: [0.0; 4],
            out_dev: None,
            in_dev: None,
            out_devs: Vec::new(),
            in_devs: Vec::new(),
            backend: Backend::System,
            jack_client: "adau-editor".into(),
            jack_connect: false,
            record_to: None,
            scope_ch: 8,
            spectrum: false,
            render_secs: 5.0,
            in_level: [0.0; INPUTS],
            out_level: [0.0; OUTPUTS],
            cmds: Vec::new(),
            dialog: None,
        }
    }
}

impl Panel {
    /// The audio settings saved in `ui.txt` (backend, JACK client name, playback connection).
    fn load_prefs(&mut self) {
        let (jack, client, connect) = load_sim_audio();
        self.backend = if jack && jack_supported() { Backend::Jack } else { Backend::System };
        if !client.trim().is_empty() {
            self.jack_client = client;
        }
        self.jack_connect = connect;
    }

    fn save_prefs(&self) {
        let _ = save_sim_audio(self.backend == Backend::Jack, &self.jack_client, self.jack_connect);
    }
}

/// Push virtual pin levels / pot positions into the simulated board.
fn apply_board(board: &SimBoard, gpio: &[bool; 12], aux: &[f32; 4]) {
    for (k, &h) in gpio.iter().enumerate() {
        board.set_gpio(k, if h { GPIO_HIGH } else { 0 });
    }
    for (k, &a) in aux.iter().enumerate() {
        board.set_aux_adc(k, (a.clamp(0.0, 1.0) as f64 * 8_388_608.0).round() as i64);
    }
}

/// The editor's simulation state.
pub(crate) struct Simulation {
    /// Simulation mode is on (the connection is the simulated board).
    pub(crate) enabled: bool,
    pub(crate) board: SimBoard,
    /// The real connection to restore when simulation mode ends.
    prev_conn: Option<Connection>,
    pub(crate) shared: Arc<Shared>,
    runtime: Option<Runtime>,
    clips: Arc<Mutex<ClipCache>>,
    /// The JACK client while playing on ports.
    pub(crate) jack: Option<JackInfo>,
    /// The Simulation window's state (shared with that window).
    pub(crate) panel: Arc<Mutex<Panel>>,
    /// When the panel's "inputs the design reads" were last refreshed.
    used_at: Option<std::time::Instant>,
}

impl Default for Simulation {
    fn default() -> Self {
        Simulation {
            enabled: false,
            board: SimBoard::new(),
            prev_conn: None,
            shared: Arc::new(Shared::default()),
            runtime: None,
            clips: Arc::new(Mutex::new(ClipCache::default())),
            jack: None,
            panel: Arc::new(Mutex::new(Panel::default())),
            used_at: None,
        }
    }
}

impl Simulation {
    /// The Simulation window's state (a poisoned lock is recovered: plain data).
    pub(crate) fn panel(&self) -> std::sync::MutexGuard<'_, Panel> {
        self.panel.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Push the virtual board's pins / pots into the simulated board.
    pub(crate) fn apply_board(&self) {
        let (gpio, aux) = {
            let p = self.panel();
            (p.gpio, p.aux)
        };
        apply_board(&self.board, &gpio, &aux);
    }

    fn cfg(&self) -> SimConfig {
        self.shared.cfg.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    #[cfg(test)]
    fn set_cfg(&self, cfg: SimConfig) {
        *self.shared.cfg.lock().unwrap_or_else(|p| p.into_inner()) = cfg;
    }
}

impl App {
    /// Turn simulation mode on (the simulated board becomes the device, the program is downloaded
    /// to it) or off (back to the previous connection).
    pub(crate) fn set_simulation(&mut self, on: bool) {
        if on == self.simulation.enabled {
            return;
        }
        if on {
            self.simulation.prev_conn =
                Some(std::mem::replace(&mut self.connection, Connection::Sim(self.simulation.board.clone())));
            self.forget_device_session();
            self.simulation.enabled = true;
            {
                let mut p = self.simulation.panel();
                p.open = true;
                p.load_prefs();
            }
            self.simulation.apply_board();
            self.download_live();
            self.set_status(
                "Simulation mode: the design runs on the built-in DSP simulator (Device › Simulation).",
            );
        } else {
            self.simulation.runtime = None;
            self.simulation.enabled = false;
            self.connection = self.simulation.prev_conn.take().unwrap_or_else(load_connection);
            self.forget_device_session();
            self.set_status(format!("Simulation mode off. Connection: {}.", self.connection.label()));
        }
    }

    /// Start playing (real time): sources → simulated board → outputs.
    pub(crate) fn simulation_play(&mut self) {
        if !self.simulation.board.lock().loaded {
            self.set_status("Download (live) first: the simulator has no program yet.");
            return;
        }
        let (backend, out_dev, in_dev, record_to) = {
            let p = self.simulation.panel();
            (p.backend, p.out_dev.clone(), p.in_dev.clone(), p.record_to.clone())
        };
        let design_rate = self.simulation.board.lock().sample_rate;
        let mut rate = design_rate;
        let mut streams: Vec<Box<dyn std::any::Any>> = Vec::new();
        let mut io = AudioIo::none();
        self.simulation.jack = None;
        let system = backend == Backend::System;
        if !system {
            match self.open_jack() {
                Ok((client, jio, info)) => {
                    streams.push(client);
                    io = jio;
                    rate = info.rate;
                    self.simulation.jack = Some(info);
                }
                Err(e) => {
                    self.set_status(format!("PipeWire / JACK: {e}"));
                    return;
                }
            }
        }
        if let Some(dev) = out_dev.as_ref().filter(|_| system) {
            match runtime::open_output(&dev.id, rate, self.simulation.shared.underruns_counter()) {
                Ok((s, out)) => {
                    streams.push(Box::new(s));
                    io.out = Some(out);
                }
                Err(e) => {
                    self.set_status(format!("Audio output: {e}"));
                    return;
                }
            }
        }
        if let Some(dev) = in_dev.as_ref().filter(|_| system) {
            match runtime::open_input(&dev.id, rate) {
                Ok((s, c, ch)) => {
                    streams.push(Box::new(s));
                    io.input = Some((c, ch));
                }
                Err(e) => {
                    self.set_status(format!("Audio input: {e}"));
                    return;
                }
            }
        }
        *self.simulation.shared.error.lock().unwrap_or_else(|p| p.into_inner()) = None;
        self.simulation.runtime = Some(Runtime::start(
            self.simulation.board.clone(),
            self.simulation.shared.clone(),
            rate,
            io,
            streams,
            record_to,
            self.simulation.clips.clone(),
        ));
        let to = match &self.simulation.jack {
            Some(j) => format!("ports of client \"{}\": route them with qpwgraph, Helvum or pw-link", j.name),
            None => out_dev.map_or("no audio output: scope and meters only".into(), |d| d.label),
        };
        let mut msg = format!("Simulation playing at {} kHz ({to}).", rate as f32 / 1000.0);
        if rate != design_rate {
            msg.push_str(&format!(
                " Note: the audio graph runs at {} kHz, not the design's {} kHz: the simulator follows \
                 the graph, so filter corners and times scale by {:.3}.",
                rate as f32 / 1000.0,
                design_rate as f32 / 1000.0,
                rate as f64 / design_rate as f64
            ));
        }
        self.set_status(msg);
    }

    /// Open the PipeWire / JACK client for playing (Linux).
    #[cfg(target_os = "linux")]
    fn open_jack(&mut self) -> Result<(Box<dyn std::any::Any>, AudioIo, JackInfo), String> {
        let (name, connect) = {
            let p = self.simulation.panel();
            (p.jack_client.clone(), p.jack_connect)
        };
        let (client, io) = jack_io::open(&name, connect, self.simulation.shared.underruns_counter())?;
        let info = JackInfo {
            name: client.name.clone(),
            rate: client.rate,
            period: client.period,
            connected: client.connected.clone(),
        };
        Ok((Box::new(client), io, info))
    }

    #[cfg(not(target_os = "linux"))]
    fn open_jack(&mut self) -> Result<(Box<dyn std::any::Any>, AudioIo, JackInfo), String> {
        Err("named PipeWire / JACK ports are only available on Linux".into())
    }

    pub(crate) fn simulation_stop(&mut self) {
        self.simulation.jack = None;
        if self.simulation.runtime.take().is_some() {
            let saved =
                self.simulation.panel().record_to.as_ref().map(|p| format!(" Recorded to {}.", p.display()));
            self.set_status(format!("Simulation stopped.{}", saved.unwrap_or_default()));
        }
    }

    /// Render the current program offline (faster than real time) to a WAV file: the recorded
    /// outputs, for the length of the longest audio-file source (else the set duration).
    pub(crate) fn simulation_render(&mut self) {
        self.compile();
        if self.last.is_none() {
            return;
        }
        self.ask_path(crate::document::FileFor::Render, || {
            rfd::FileDialog::new()
                .set_title("Render simulation to WAV")
                .add_filter("WAV audio", &["wav"])
                .set_file_name("simulation.wav")
                .save_file()
        });
    }

    /// Render the current program offline to `path` (chosen in [`App::simulation_render`]).
    pub(crate) fn render_to_file(&mut self, mut path: std::path::PathBuf) {
        // The design may have been edited while the dialog was open: render what it is now.
        self.compile();
        let Some(prog) = self.last.clone() else { return };
        if path.extension().is_none() {
            path.set_extension("wav");
        }
        match self.render_simulation_to(&prog, &path) {
            Ok((secs, chans)) => self.set_status(format!(
                "Rendered {secs:.1} s of {} to {}.",
                chans.iter().map(|&c| OUTPUT_NAMES[c]).collect::<Vec<_>>().join(", "),
                path.display()
            )),
            Err(e) => self.set_status(format!("Render failed: {e}")),
        }
    }

    /// Offline render of `prog` with the current sources / virtual board to `path`; returns the
    /// duration and the rendered outputs.
    pub(crate) fn render_simulation_to(
        &self,
        prog: &compile::CompiledProgram,
        path: &std::path::Path,
    ) -> Result<(f64, Vec<usize>), String> {
        let board = SimBoard::new();
        board.download(prog, &self.hw);
        let (gpio, aux, secs) = {
            let p = self.simulation.panel();
            (p.gpio, p.aux, p.render_secs)
        };
        apply_board(&board, &gpio, &aux);
        let rate = board.lock().sample_rate;
        let cfg = self.simulation.cfg();
        let frames = match runtime::files_length(&cfg, rate)? {
            Some(n) if !cfg.loop_files => n,
            _ => (secs.max(0.1) * rate as f32) as usize,
        };
        let data = runtime::render(&board, &cfg, rate, frames)?;
        let mut chans: Vec<usize> = (0..OUTPUTS).filter(|&c| cfg.record[c]).collect();
        if chans.is_empty() {
            chans = vec![8, 9];
        }
        runtime::write_wav(path, rate, &data, &chans)?;
        Ok((frames as f64 / rate as f64, chans))
    }

    /// A selector's simulated pins / pot (its panel's "Simulate") also drive the virtual board in
    /// simulation mode.
    pub(crate) fn simulation_follow_selector(&mut self, sel: &Selector, s: &SimState) {
        if !self.simulation.enabled || !s.on {
            return;
        }
        {
            let mut p = self.simulation.panel();
            match sel.mode {
                SelectorMode::Hardware => {
                    for (k, &pin) in sel.hw.pins.iter().enumerate() {
                        if let Some(g) = p.gpio.get_mut(pin as usize) {
                            *g = s.pins >> k & 1 == 1;
                        }
                    }
                }
                SelectorMode::Pot => {
                    if let Some(a) = p.aux.get_mut(sel.pot.channel as usize) {
                        *a = s.pot;
                    }
                }
                _ => return,
            }
        }
        self.simulation.apply_board();
    }

    /// The editor's side of the Simulation window, run from `App::logic` (every frame, and also
    /// while the main window is hidden): carry out the window's requests and refresh what it shows.
    pub(crate) fn simulation_logic(&mut self) {
        let cmds = std::mem::take(&mut self.simulation.panel().cmds);
        for c in cmds {
            match c {
                SimCmd::TurnOn => self.set_simulation(true),
                SimCmd::Play => self.simulation_play(),
                SimCmd::Stop => self.simulation_stop(),
                SimCmd::Download => self.download_live(),
                SimCmd::Render => self.simulation_render(),
            }
        }
        // The background download finishes while the main window may be hidden: poll it here too.
        self.poll_flash();
        let refresh_used =
            self.simulation.used_at.is_none_or(|t| t.elapsed() >= std::time::Duration::from_millis(500));
        let used = refresh_used.then(|| self.used_input_channels());
        if refresh_used {
            self.simulation.used_at = Some(std::time::Instant::now());
        }
        let mut p = self.simulation.panel();
        p.enabled = self.simulation.enabled;
        p.playing = self.simulation.runtime.is_some();
        p.jack = self.simulation.jack.clone();
        if let Some(u) = used {
            p.used_inputs = u;
        }
        if p.status != self.status {
            p.status = self.status.clone();
        }
    }

    /// The Simulation window: its own OS window (a deferred viewport), drawn on its own schedule so
    /// it stays live — meters, scope, transport — while the main window is minimised or hidden.
    /// Registered every frame the main window runs; when it doesn't (hidden), the window lives on.
    pub(crate) fn simulation_window(&mut self, ctx: &egui::Context) {
        if !self.simulation.panel().open {
            return;
        }
        let panel = self.simulation.panel.clone();
        let board = self.simulation.board.clone();
        let shared = self.simulation.shared.clone();
        ctx.show_viewport_deferred(
            egui::ViewportId::from_hash_of("simulation"),
            egui::ViewportBuilder::default().with_title("Simulation").with_inner_size([560.0, 640.0]),
            move |ui, _class| {
                let mut p = panel.lock().unwrap_or_else(|e| e.into_inner());
                if p.playing {
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
                }
                egui::CentralPanel::default().show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| panel_ui(ui, &mut p, &board, &shared));
                });
                if ui.input(|i| i.viewport().close_requested()) {
                    p.open = false;
                }
                // The editor carries requests out (and the window closes) on its next logic pass.
                if !p.cmds.is_empty() || !p.open {
                    ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
                }
            },
        );
    }

    /// Input channels the design reads (the Input node's enabled channels, as compiled).
    fn used_input_channels(&self) -> Vec<usize> {
        let ic = self.build_ic();
        let n = ic
            .cells
            .iter()
            .filter_map(|c| match c.boundary {
                Some(Boundary::In { in_channels }) => Some(in_channels as usize),
                _ => None,
            })
            .max()
            .unwrap_or(0);
        (0..n.min(INPUTS)).collect()
    }
}

/// The Simulation window's contents. Requests that need the editor go to `p.cmds`.
fn panel_ui(ui: &mut egui::Ui, p: &mut Panel, board: &SimBoard, sh: &Shared) {
    if !p.enabled {
        ui.label("Simulation mode is off.");
        if ui.button("Turn on simulation mode").clicked() {
            p.cmds.push(SimCmd::TurnOn);
        }
        return;
    }
    // Levels: take the thread's peaks, decay the display.
    {
        let mut m = sh.meters.lock().unwrap_or_else(|e| e.into_inner());
        for c in 0..INPUTS {
            p.in_level[c] = (p.in_level[c] * 0.85).max(m.in_peak[c]);
            m.in_peak[c] = 0.0;
        }
        for c in 0..OUTPUTS {
            p.out_level[c] = (p.out_level[c] * 0.85).max(m.out_peak[c]);
            m.out_peak[c] = 0.0;
        }
        // Stopped: nothing repaints to let the bars decay, so they read silence right away.
        if !p.playing {
            p.in_level = [0.0; INPUTS];
            p.out_level = [0.0; OUTPUTS];
        }
    }
    // ---- status + transport ----
    let (loaded, rate, samples) = {
        let b = board.lock();
        (b.loaded, b.sample_rate, b.samples)
    };
    let playing = p.playing;
    ui.horizontal_wrapped(|ui| {
        if playing {
            if ui.button("⏹ Stop").clicked() {
                p.cmds.push(SimCmd::Stop);
            }
        } else if ui
            .add_enabled(loaded, egui::Button::new("▶ Play"))
            .on_disabled_hover_text("Download (live) first: the simulator has no program yet.")
            .clicked()
        {
            p.cmds.push(SimCmd::Play);
        }
        if ui.button("Download (live)").on_hover_text("Load the current design into the simulator").clicked()
        {
            p.cmds.push(SimCmd::Download);
        }
        if ui
            .button("Render to WAV…")
            .on_hover_text(
                "Run the current design offline, faster than real time, and save the recorded outputs: \
                 for the length of the longest audio file (not looping), else the duration below.",
            )
            .clicked()
        {
            p.cmds.push(SimCmd::Render);
        }
        ui.add(
            egui::DragValue::new(&mut p.render_secs)
                .update_while_editing(false)
                .range(0.1..=600.0)
                .suffix(" s")
                .speed(0.5),
        )
        .on_hover_text("Offline render length (when no audio file sets it)");
    });
    let mut cfg = sh.cfg.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let before = cfg.clone();
    // A file chosen in this window's dialog (it runs off the UI thread, see `file_dialog`).
    match crate::file_dialog::take_answer(&mut p.dialog) {
        Some((SimPick::Record, path)) => p.record_to = path,
        Some((SimPick::Source(ch), Some(picked))) => {
            if let Some(Source::File { path, .. }) = cfg.sources.get_mut(ch) {
                *path = picked;
            }
        }
        Some((SimPick::Source(_), None)) | None => {}
    }
    // Open `pick`'s dialog, unless one is already open.
    let ctx = ui.ctx().clone();
    let ask = |p: &mut Panel, pick: SimPick, dialog: fn() -> Option<std::path::PathBuf>| {
        if p.dialog.is_none() {
            let ctx = ctx.clone();
            let id = ctx.viewport_id();
            p.dialog = Some(crate::file_dialog::Pending::spawn(pick, Some(ctx), id, dialog));
        }
    };
    ui.horizontal_wrapped(|ui| {
        ui.checkbox(&mut cfg.loop_files, "Loop audio files");
        let mut rec = p.record_to.is_some();
        if ui
            .add_enabled(!playing, egui::Checkbox::new(&mut rec, "Record while playing"))
            .on_hover_text("Write the outputs ticked \"Rec\" to a WAV file from Play to Stop")
            .changed()
        {
            p.record_to = None;
            if rec {
                ask(p, SimPick::Record, || {
                    rfd::FileDialog::new()
                        .set_title("Record simulation to WAV")
                        .add_filter("WAV audio", &["wav"])
                        .set_file_name("recording.wav")
                        .save_file()
                });
            }
        }
        if let Some(path) = &p.record_to {
            ui.weak(path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
        }
    });
    let load = sh.load_milli.load(Ordering::Relaxed) as f32 / 10.0;
    let mut info = format!(
        "{} kHz · {} · {:.1} s run",
        rate as f32 / 1000.0,
        if loaded { "program loaded" } else { "no program (Download first)" },
        samples as f64 / rate as f64
    );
    if playing {
        info.push_str(&format!(" · CPU {load:.0} % of real time"));
        let under = sh.underruns.load(Ordering::Relaxed);
        if under > 0 {
            info.push_str(&format!(" · {under} samples dropped"));
        }
        if sh.files_done.load(Ordering::Relaxed) {
            info.push_str(" · audio files ended");
        }
    }
    ui.weak(info);
    if let Some(e) = sh.error.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        ui.colored_label(Color32::from_rgb(230, 110, 90), e);
    }
    if !p.status.is_empty() {
        ui.weak(&p.status);
    }
    ui.separator();

    // ---- audio backend ----
    let jack_ok = jack_supported();
    ui.horizontal(|ui| {
        ui.strong("Audio");
        ui.add_enabled_ui(!playing, |ui| {
            let prev = p.backend;
            ui.selectable_value(&mut p.backend, Backend::System, "System device")
                .on_hover_text("Play / capture through one system audio device (cpal).");
            ui.add_enabled(
                jack_ok,
                egui::Button::selectable(p.backend == Backend::Jack, "PipeWire / JACK ports"),
            )
            .on_hover_text(
                "Register the simulator as a PipeWire / JACK client with one named port per DSP \
                     input and output (ADC0 … SDIN3 R, DIG0 … DAC3), and route them freely with \
                     qpwgraph, Helvum or pw-link.",
            )
            .on_disabled_hover_text(if cfg!(target_os = "linux") {
                "No JACK library found: install pipewire-jack (or JACK)."
            } else {
                "Named PipeWire / JACK ports are available on Linux."
            })
            .clicked()
            .then(|| p.backend = Backend::Jack);
            if p.backend != prev {
                p.save_prefs();
            }
        });
    });
    if p.backend == Backend::Jack {
        jack_ui(ui, p, playing);
    } else {
        system_audio_ui(ui, p, playing);
    }
    ui.separator();

    // ---- sources ----
    ui.strong("Inputs");
    let jack = p.backend == Backend::Jack;
    if jack {
        ui.horizontal_wrapped(|ui| {
            ui.weak("Inputs set to \"Port\" read their own input port.");
            if ui
                .small_button("All used inputs from ports")
                .on_hover_text("Set every input channel the design reads to its PipeWire / JACK port")
                .clicked()
            {
                for &ch in &p.used_inputs {
                    cfg.sources[ch] = Source::SystemIn { channel: ch };
                }
            }
        });
    }
    egui::Grid::new("sim_sources").num_columns(3).striped(true).show(ui, |ui| {
        for (ch, name) in INPUT_NAMES.iter().enumerate() {
            let used = p.used_inputs.contains(&ch);
            let label = if used { egui::RichText::new(*name) } else { egui::RichText::new(*name).weak() };
            ui.label(label).on_hover_text(if used {
                "Read by the design"
            } else {
                "Not read by the design (enable it on the Input node)"
            });
            if ui.horizontal(|ui| source_ui(ui, ch, &mut cfg.sources[ch], jack)).inner {
                ask(p, SimPick::Source(ch), || {
                    rfd::FileDialog::new()
                        .set_title("Audio file")
                        .add_filter("Audio", &["wav", "flac", "mp3", "ogg"])
                        .pick_file()
                });
            }
            level_bar(ui, p.in_level[ch]);
            ui.end_row();
        }
    });
    ui.separator();

    // ---- outputs ----
    ui.strong("Outputs");
    let out_ch = 8u16;
    egui::Grid::new("sim_outputs").num_columns(4).striped(true).show(ui, |ui| {
        for k in (8..OUTPUTS).chain(0..8) {
            ui.label(OUTPUT_NAMES[k]);
            if jack {
                ui.weak(format!("port {}", OUTPUT_NAMES[k])).on_hover_text(
                    "Every output has its own port: route it with qpwgraph, Helvum or pw-link",
                );
            } else {
                let sel = match cfg.play[k] {
                    Some(c) => format!("to out {}", c + 1),
                    None => "not played".into(),
                };
                egui::ComboBox::from_id_salt(("sim_play", k)).selected_text(sel).width(90.0).show_ui(
                    ui,
                    |ui| {
                        ui.selectable_value(&mut cfg.play[k], None, "not played");
                        for c in 0..out_ch {
                            ui.selectable_value(&mut cfg.play[k], Some(c), format!("to out {}", c + 1));
                        }
                    },
                );
            }
            ui.checkbox(&mut cfg.record[k], "Rec");
            level_bar(ui, p.out_level[k]);
            ui.end_row();
        }
    });
    if cfg != before {
        *sh.cfg.lock().unwrap_or_else(|e| e.into_inner()) = cfg;
    }
    ui.separator();

    // ---- virtual board ----
    ui.strong("Virtual board");
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.label("GPIO");
        for (k, g) in p.gpio.iter_mut().enumerate() {
            if ui
                .selectable_label(*g, format!("MP{k} {}", if *g { "H" } else { "L" }))
                .on_hover_text("Simulated pin level (what a GPIO input reads)")
                .clicked()
            {
                *g = !*g;
                changed = true;
            }
        }
    });
    egui::Grid::new("sim_aux").num_columns(2).show(ui, |ui| {
        for (k, a) in p.aux.iter_mut().enumerate() {
            ui.label(format!("Aux ADC {k}"));
            let mut pct = *a * 100.0;
            if ui
                .add(
                    egui::Slider::new(&mut pct, 0.0..=100.0)
                        .update_while_editing(false)
                        .suffix(" %")
                        .fixed_decimals(0),
                )
                .changed()
            {
                *a = pct / 100.0;
                changed = true;
            }
            ui.end_row();
        }
    });
    if changed {
        apply_board(board, &p.gpio, &p.aux);
    }
    ui.separator();

    // ---- scope / spectrum ----
    ui.horizontal(|ui| {
        ui.strong("Scope");
        egui::ComboBox::from_id_salt("sim_scope_ch")
            .selected_text(OUTPUT_NAMES[p.scope_ch])
            .width(70.0)
            .show_ui(ui, |ui| {
                for k in (8..OUTPUTS).chain(0..8) {
                    ui.selectable_value(&mut p.scope_ch, k, OUTPUT_NAMES[k]);
                }
            });
        ui.selectable_value(&mut p.spectrum, false, "Waveform");
        ui.selectable_value(&mut p.spectrum, true, "Spectrum");
    });
    let hist = sh.meters.lock().unwrap_or_else(|e| e.into_inner()).history(p.scope_ch);
    if p.spectrum {
        spectrum_plot(ui, &hist, rate);
    } else {
        scope_plot(ui, &hist);
    }
}

/// A system audio device for the outputs / input (cpal).
fn system_audio_ui(ui: &mut egui::Ui, p: &mut Panel, playing: bool) {
    if ui.small_button("Scan devices").clicked() {
        p.out_devs = runtime::devices(false);
        p.in_devs = runtime::devices(true);
    }
    ui.add_enabled_ui(!playing, |ui| {
        egui::Grid::new("sim_devices").num_columns(2).show(ui, |ui| {
            ui.label("Output");
            device_combo(ui, "sim_out_dev", &mut p.out_dev, &p.out_devs, "None (scope only)");
            ui.end_row();
            ui.label("Input");
            device_combo(ui, "sim_in_dev", &mut p.in_dev, &p.in_devs, "None");
            ui.end_row();
        });
    });
    if p.out_devs.is_empty() && p.out_dev.is_none() {
        ui.weak("Press \"Scan devices\" to list the system's audio devices.");
    }
}

/// Named PipeWire / JACK ports: client name, the playback convenience, and the running client.
fn jack_ui(ui: &mut egui::Ui, p: &mut Panel, playing: bool) {
    let mut changed = false;
    ui.add_enabled_ui(!playing, |ui| {
        ui.horizontal(|ui| {
            ui.label("Client name");
            changed |= ui
                .add(egui::TextEdit::singleline(&mut p.jack_client).desired_width(160.0))
                .on_hover_text("The name the ports appear under in qpwgraph / Helvum / pw-link")
                .changed();
        });
        changed |= ui
            .checkbox(&mut p.jack_connect, "Connect DAC0 / DAC1 to the system playback")
            .on_hover_text(
                "When playing starts, connect the DAC0 / DAC1 ports to the first two physical \
                 playback ports. Off: nothing is connected, route the ports yourself.",
            )
            .changed();
    });
    if changed {
        p.save_prefs();
    }
    match &p.jack {
        Some(j) => {
            ui.weak(format!(
                "Client \"{n}\" at {} kHz, {} frames per period: ports {n}:ADC0 … {n}:SDIN3 R \
                 (inputs), {n}:DIG0 … {n}:DAC3 (outputs).",
                j.rate as f32 / 1000.0,
                j.period,
                n = j.name,
            ));
            for (a, b) in &j.connected {
                ui.weak(format!("{a} → {b}"));
            }
        }
        None => {
            ui.weak(
                "Play registers the ports; route them with qpwgraph, Helvum or pw-link (e.g. a music \
                 player into SDIN0 L / R, DAC2 to an interface channel). The simulator runs at the \
                 audio graph's sample rate.",
            );
        }
    }
}

fn device_combo(
    ui: &mut egui::Ui,
    id: &str,
    sel: &mut Option<DeviceEntry>,
    devs: &[DeviceEntry],
    none: &str,
) {
    egui::ComboBox::from_id_salt(id)
        .selected_text(sel.as_ref().map_or(none.to_string(), |d| d.label.clone()))
        .width(280.0)
        .truncate()
        .show_ui(ui, |ui| {
            ui.selectable_value(sel, None, none);
            for d in devs {
                ui.selectable_value(sel, Some(d.clone()), &d.label).on_hover_text(&d.id);
            }
        });
}

/// A source picker and its settings, inline.
/// With `ports` (PipeWire / JACK), "System input" is the channel's own port.
/// One input's source row. Returns true when its audio file is to be chosen (the caller opens the
/// dialog: it must not block this window).
fn source_ui(ui: &mut egui::Ui, ch: usize, s: &mut Source, ports: bool) -> bool {
    let mut pick = false;
    let mut kind = s.kind();
    let name = |k: usize| if ports && k == 7 { "Port" } else { Source::KINDS[k] };
    egui::ComboBox::from_id_salt(("sim_src", ch)).selected_text(name(kind)).width(100.0).show_ui(ui, |ui| {
        for k in 0..Source::KINDS.len() {
            ui.selectable_value(&mut kind, k, name(k));
        }
    });
    if kind != s.kind() {
        *s = Source::of_kind(kind);
    }
    if ports {
        if let Source::SystemIn { channel } = s {
            *channel = ch;
            ui.weak(format!("port {}", jack_port_name(ch)));
            return false;
        }
    }
    let level = |ui: &mut egui::Ui, db: &mut f32| {
        ui.add(
            egui::DragValue::new(db)
                .update_while_editing(false)
                .range(-120.0..=0.0)
                .suffix(" dBFS")
                .speed(0.5),
        );
    };
    let hz = |ui: &mut egui::Ui, f: &mut f32| {
        ui.add(
            egui::DragValue::new(f)
                .update_while_editing(false)
                .range(1.0..=24_000.0)
                .suffix(" Hz")
                .speed(5.0),
        );
    };
    match s {
        Source::Silence => {}
        Source::Sine { freq, level_db } => {
            hz(ui, freq);
            level(ui, level_db);
        }
        Source::Sweep { f0, f1, seconds, level_db } => {
            hz(ui, f0);
            ui.label("to");
            hz(ui, f1);
            ui.add(
                egui::DragValue::new(seconds)
                    .update_while_editing(false)
                    .range(0.1..=600.0)
                    .suffix(" s")
                    .speed(0.2),
            );
            level(ui, level_db);
        }
        Source::White { level_db } | Source::Pink { level_db } => level(ui, level_db),
        Source::Impulse { period_s, level_db } => {
            ui.add(
                egui::DragValue::new(period_s)
                    .update_while_editing(false)
                    .range(0.001..=60.0)
                    .prefix("every ")
                    .suffix(" s")
                    .speed(0.01),
            );
            level(ui, level_db);
        }
        Source::File { path, channel } => {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
            if ui
                .button(name.as_deref().unwrap_or("Choose file…"))
                .on_hover_text(path.display().to_string())
                .clicked()
            {
                pick = true;
            }
            ui.add(egui::DragValue::new(channel).update_while_editing(false).range(0..=7).prefix("ch "));
        }
        Source::SystemIn { channel } => {
            ui.add(egui::DragValue::new(channel).update_while_editing(false).range(0..=31).prefix("ch "));
        }
    }
    pick
}

/// The PipeWire / JACK input port of DSP input channel `ch`.
fn jack_port_name(ch: usize) -> &'static str {
    JACK_IN_PORTS.get(ch).copied().unwrap_or("?")
}

/// PipeWire / JACK input port names, in `ser_port` channel order (no ':' or brackets).
pub(crate) const JACK_IN_PORTS: [&str; INPUTS] =
    ["ADC0", "ADC1", "SDIN0 L", "SDIN0 R", "SDIN1 L", "SDIN1 R", "SDIN2 L", "SDIN2 R", "SDIN3 L", "SDIN3 R"];

/// A horizontal peak meter (0 dBFS at the right).
fn level_bar(ui: &mut egui::Ui, peak: f32) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(90.0, 10.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, 2.0, ui.visuals().extreme_bg_color);
    let db = 20.0 * peak.max(1e-6).log10();
    let frac = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
    let col = if peak >= 1.0 {
        Color32::from_rgb(230, 80, 60)
    } else if db > -6.0 {
        Color32::from_rgb(230, 200, 60)
    } else {
        Color32::from_rgb(90, 200, 110)
    };
    let mut fill = r;
    fill.set_width(r.width() * frac);
    p.rect_filled(fill, 2.0, col);
}

fn plot_frame(ui: &mut egui::Ui) -> (Rect, egui::Painter) {
    let w = ui.available_width().max(200.0);
    let (r, _) = ui.allocate_exact_size(Vec2::new(w, 140.0), Sense::hover());
    let p = ui.painter_at(r);
    p.rect_filled(r, 3.0, ui.visuals().extreme_bg_color);
    (r, p)
}

/// The last samples of an output as a waveform (±1 FS).
fn scope_plot(ui: &mut egui::Ui, hist: &[f32]) {
    let (r, p) = plot_frame(ui);
    p.line_segment([r.left_center(), r.right_center()], Stroke::new(1.0, ui.visuals().weak_text_color()));
    // The last ~1024 samples (~21 ms at 48 kHz), min/max per pixel column.
    let x = &hist[hist.len().saturating_sub(1024)..];
    let cols = r.width().max(1.0) as usize;
    let col = Color32::from_rgb(100, 180, 255);
    for c in 0..cols {
        let a = c * x.len() / cols;
        let b = ((c + 1) * x.len() / cols).max(a + 1).min(x.len());
        let (lo, hi) = x[a..b].iter().fold((f32::MAX, f32::MIN), |(l, h), &v| (l.min(v), h.max(v)));
        let y = |v: f32| r.center().y - v.clamp(-1.0, 1.0) * r.height() * 0.48;
        let px = r.left() + c as f32;
        p.line_segment([Pos2::new(px, y(hi)), Pos2::new(px, y(lo) + 0.5)], Stroke::new(1.0, col));
    }
}

/// Magnitude spectrum (Hann-windowed FFT of the scope history), log frequency, dBFS.
fn spectrum_plot(ui: &mut egui::Ui, hist: &[f32], rate: u32) {
    let (r, p) = plot_frame(ui);
    let n = hist.len();
    if n < 64 {
        return;
    }
    let mut buf: Vec<rustfft::num_complex::Complex<f32>> = hist
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            let w = 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / (n - 1) as f32).cos();
            rustfft::num_complex::Complex::new(v * w, 0.0)
        })
        .collect();
    rustfft::FftPlanner::new().plan_fft_forward(n).process(&mut buf);
    // Hann coherent gain 0.5: a full-scale sine reads 0 dBFS.
    let mag: Vec<f32> =
        buf[..n / 2].iter().map(|c| 20.0 * (c.norm() * 4.0 / n as f32).max(1e-7).log10()).collect();
    let (f_lo, f_hi) = (20f32, rate as f32 / 2.0);
    let x_of = |f: f32| r.left() + (f / f_lo).ln() / (f_hi / f_lo).ln() * r.width();
    let y_of = |db: f32| r.top() + (-db / 120.0).clamp(0.0, 1.0) * r.height();
    let grid = ui.visuals().weak_text_color().gamma_multiply(0.4);
    for f in [100.0, 1000.0, 10_000.0] {
        p.line_segment([Pos2::new(x_of(f), r.top()), Pos2::new(x_of(f), r.bottom())], Stroke::new(1.0, grid));
    }
    for db in [-20.0, -40.0, -60.0, -80.0, -100.0] {
        p.line_segment(
            [Pos2::new(r.left(), y_of(db)), Pos2::new(r.right(), y_of(db))],
            Stroke::new(1.0, grid),
        );
    }
    let bin = rate as f32 / n as f32;
    let pts: Vec<Pos2> = mag
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(i, _)| *i as f32 * bin >= f_lo)
        .map(|(i, &m)| Pos2::new(x_of(i as f32 * bin), y_of(m)))
        .collect();
    p.add(egui::Shape::line(pts, Stroke::new(1.2, Color32::from_rgb(100, 180, 255))));
    let txt = ui.visuals().weak_text_color();
    for (f, l) in [(100.0, "100"), (1000.0, "1k"), (10_000.0, "10k")] {
        p.text(
            Pos2::new(x_of(f) + 2.0, r.bottom() - 2.0),
            egui::Align2::LEFT_BOTTOM,
            l,
            egui::FontId::proportional(10.0),
            txt,
        );
    }
}

#[cfg(test)]
mod tests;
