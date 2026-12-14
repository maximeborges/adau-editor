//! adau-editor — a cross-platform egui front-end for the `sigma100` engine.
//! Place catalog cells on a canvas, wire pins into nets, edit params, and compile the
//! schematic to an ADAU1701 program via `sigma100::compile::compile_ic`.

// Release builds on Windows are GUI-subsystem apps (no console window behind the editor); dev
// builds keep the console so stderr stays visible.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, Vec2};
use sigma100::device::{Connection, Device, DeviceError};
use sigma100::filter::{self, FilterType};
use sigma100::hardware::{
    HardwareConfig, MpConfig, MpFunction, MsbPosition, SampleRate, SerialInMode, WordLength,
};
use sigma100::optimise::CompilerMode;
use sigma100::schematic::{Boundary, Ic, PinRef};
use sigma100::tcp::{Framing, TcpConfig};
use sigma100::{catalog, compile, params};
use std::sync::{Arc, Mutex};

mod build_info;
mod canvas;
mod demos;
mod designs;
mod device;
mod document;
mod edit;
mod families;
mod file_dialog;
#[cfg(test)]
mod fuzz_tests;
mod group;
mod hardware_panel;
mod history;
mod import;
mod monitor;
mod native;
mod native_crossover;
mod native_mixer;
mod node;
mod pins;
mod popout;
mod project;
mod properties;
/// SigmaStudio reference files from the private adau-editor-re repo (tests only; see build.rs).
#[cfg(test)]
#[path = "../../engine/tests/common/re_testdata.rs"]
mod re_testdata;
mod route;
mod selector;
mod settings;
mod simulation;
mod switch;
mod switch_native;
mod toolbox;
mod usb_driver;

use canvas::*;
use designs::*;
use device::*;
use document::*;
use families::*;
use group::*;
use hardware_panel::*;
use monitor::*;
use node::*;
use pins::*;
use popout::SharedApp;
use properties::*;
use selector::*;
use settings::*;
use switch::*;
use switch_native::*;
use toolbox::*;

fn main() -> eframe::Result<()> {
    use std::sync::atomic::{AtomicBool, Ordering};
    // The elevated helper run behind Device ▸ USBi driver (Windows): switch, report, exit.
    if let Some(code) = usb_driver::run_from_args() {
        std::process::exit(code);
    }
    let open = std::env::args_os().nth(1).map(std::path::PathBuf::from);
    // eframe builds the app in the creator closure, which runs only once the window and GL
    // context exist; `started` records that, so a failure AFTER start-up is never retried (that
    // would silently restart the editor and drop its state).
    let started = Arc::new(AtomicBool::new(false));
    // GPU MSAA for smoother wire/box edges (text AA comes from the glyph atlas).
    match run(4, open.clone(), started.clone()) {
        // Some VMs / drivers offer no GL config with multisampling: glutin then fails before the
        // app exists. eframe's default `run_and_return` keeps its (thread-local) winit event loop,
        // so a second `run_native` in the same process is allowed. Retry once without MSAA.
        Err(e) if !started.load(Ordering::SeqCst) && is_gl_setup_error(&e) => {
            eprintln!("adau-editor: graphics setup with 4x MSAA failed ({e}); retrying without MSAA");
            run(0, open, started)
        }
        r => r,
    }
}

/// Whether `run_native` failed while creating the window / GL context (worth retrying with
/// simpler GL settings), rather than in the app itself.
fn is_gl_setup_error(e: &eframe::Error) -> bool {
    matches!(
        e,
        eframe::Error::Glutin(_)
            | eframe::Error::NoGlutinConfigs(..)
            | eframe::Error::OpenGL(_)
            | eframe::Error::Winit(_)
    )
}

/// Run the editor with `multisampling` MSAA samples (0 = off; depth/stencil stay eframe's
/// defaults). `started` is set when eframe calls the app creator.
fn run(
    multisampling: u16,
    open: Option<std::path::PathBuf>,
    started: Arc<std::sync::atomic::AtomicBool>,
) -> eframe::Result<()> {
    let mut viewport =
        egui::ViewportBuilder::default().with_inner_size([1200.0, 800.0]).with_app_id("adau-editor");
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")) {
        viewport = viewport.with_icon(icon);
    }
    let opts = eframe::NativeOptions { viewport, multisampling, ..Default::default() };
    eframe::run_native(
        "adau-editor",
        opts,
        Box::new(move |cc| {
            started.store(true, std::sync::atomic::Ordering::SeqCst);
            // Keep egui 0.31's compact control density (0.32+ defaults to roomier buttons); the
            // toolbox, Favorites and fader strips are laid out around it.
            cc.egui_ctx.all_styles_mut(|s| {
                s.spacing.button_padding = egui::vec2(4.0, 1.0);
                s.spacing.interact_size.y = 18.0;
            });
            let mut app = App::new();
            if let Some(path) = open {
                app.open_path(path);
            }
            Ok(Box::new(Shell { app: Arc::new(Mutex::new(app)) }))
        }),
    )
}

/// Audio sample rate the ADAU1701 runs at (used for filter design).
const FS: f64 = 48000.0;

/// Whether a status message reads as an error / blocked action (drives the red colour AND the
/// re-flash-even-if-identical behaviour in [`App::set_status`]).
fn status_is_error(s: &str) -> bool {
    let l = s.to_lowercase();
    l.contains("error")
        || l.contains("failed")
        || l.contains("couldn't")
        || l.contains("disabled")
        || l.contains("not found")
        || l.contains("press download")
        || l.contains("can't go live")
}

/// Classify a status message into `(text colour, flash-tint colour)` by severity, inferred from
/// keywords (the status is a plain string set in many places, so we sniff rather than thread a level
/// through every call site). Red-ish = error/blocked, amber = warning/unverified/armed, green =
/// success, neutral grey = plain info.
fn status_colors(s: &str) -> (Color32, Color32) {
    let l = s.to_lowercase();
    let has = |kw: &str| l.contains(kw);
    if status_is_error(s) {
        (Color32::from_rgb(255, 120, 110), Color32::from_rgb(200, 60, 50)) // red
    } else if has("⚠")
        || has("unverified")
        || has("armed")
        || has("first")
        || has("re-download")
        || has("power-cycle")
    {
        (Color32::from_rgb(240, 200, 90), Color32::from_rgb(190, 150, 40)) // amber
    } else if l.starts_with("ok")
        || has("pushed")
        || has("available (no")
        || has("running this program")
        || has("verified")
        || has("download ok")
        || has("live tuning on")
        || has("meters on")
    {
        (Color32::from_rgb(120, 220, 130), Color32::from_rgb(60, 170, 80)) // green
    } else {
        (Color32::from_gray(210), Color32::from_gray(120)) // neutral info
    }
}

/// Param-RAM polling worker: snapshot channel + stop flag.
type MonitorJob = (std::sync::mpsc::Receiver<Result<Vec<f64>, String>>, Arc<std::sync::atomic::AtomicBool>);

struct App {
    nodes: Vec<Node>,
    wires: Vec<Wire>,
    /// The sub-diagram shown on the canvas, as the path of (container id, case) from the top level
    /// (empty = top level). See `group.rs`.
    scope: Vec<(u32, u16)>,
    next_id: u32,
    sel_nodes: Vec<usize>,                   // selected node indices
    sel_wires: Vec<usize>,                   // selected wire indices
    marquee: Option<(Pos2, Pos2)>,           // active left-drag selection box (screen coords)
    drag_wire: Option<(usize, usize, bool)>, // in-progress wire drag: (node, pin, is_output)
    route_drag: Option<route::RouteDrag>,    // a selected wire's segment being dragged
    filter: String,
    status: String,
    /// The status string last rendered — compared each frame to detect a change (→ flash the bar).
    status_shown: String,
    /// When the status message last changed, for the fade-out highlight in the bottom status bar.
    status_flash: Option<std::time::Instant>,
    catalog: Vec<CatEntry>,
    last: Option<compile::CompiledProgram>,
    pan: Vec2,
    zoom: f32,        // current (eased) zoom; text is supersampled so it scales continuously
    zoom_target: f32, // zoom eases toward this (smooth wheel zoom)
    anchor_s: Pos2,   // screen point kept fixed while zooming
    anchor_w: Pos2,   // world point under the anchor
    needs_fit: bool,  // fit view to content on the next frame (canvas size known only at draw time)
    /// Pinned "Favorites" toolbox group: catalog class names (+ the synthetic `MultiBandEQ`),
    /// rendered at the top of the toolbox. Seeded with a default set, overridden by (and persisted
    /// to) `favorites.txt` — see `favorites_path` / `load_favorites` / `save_favorites`.
    favorites: Vec<String>,
    /// Toolbox shows legacy (`[Obsolete]`) and not-yet-compilable cells, greyed (persisted).
    show_unsupported: bool,
    /// Properties panel collapsed to its right-edge strip (persisted in `ui.txt`).
    props_hidden: bool,
    /// Unit delay fields are shown in (double-click a delay label to switch; persisted in `ui.txt`).
    delay_unit: properties::DelayUnit,
    /// Response plots show their phase panel (the "Show phase" checkbox; persisted in `ui.txt`).
    show_phase: bool,
    /// Toolbox entry being revealed from a node's settings panel (see `reveal_key`).
    reveal: Option<toolbox::Reveal>,
    /// Screen rect of the canvas as of the last frame, so click-to-add can place near its centre.
    canvas_view: Option<Rect>,
    /// The UI context as of the last frame (a cheap handle), for text measurement outside `update`.
    egui_ctx: Option<egui::Context>,
    /// Node ids whose properties are shown in a floating pop-out window (for viewing/editing
    /// several nodes in parallel). Resolved to indices each frame; stale ids are dropped.
    popups: Vec<u32>,
    /// File the document was loaded from / last saved to (`None` = untitled).
    project_path: Option<std::path::PathBuf>,
    /// `doc_sig()` as of the last save/load — differs from the live value when there are unsaved edits.
    saved_sig: u64,
    /// Recently opened/saved projects, most recent first (persisted to `recent.txt`).
    recent: Vec<std::path::PathBuf>,
    /// A document-replacing action awaiting the "save changes?" confirmation.
    confirm: Option<DocAction>,
    /// The main window's open file dialog (run off the UI thread) and what its answer is for.
    file_dialog: Option<file_dialog::Pending<document::FileFor>>,
    /// Set once quitting was confirmed, so the close request is no longer intercepted.
    allow_close: bool,
    /// Quit was chosen from the File menu; the window is closed on the next frame.
    quit_requested: bool,
    /// Window title last sent, so it's only re-sent on change.
    title_shown: String,
    /// Undo/redo snapshots of the document.
    history: history::History,
    /// Cells last copied/cut (also mirrored to the system clipboard as text).
    clipboard: Option<project::ProjectFile>,
    /// How many times the clipboard was pasted since the copy, to offset each paste further.
    paste_count: u32,
    /// A requested zoom level from the View menu, applied about the canvas centre.
    zoom_cmd: Option<f32>,
    /// True while the About window is open.
    about_open: bool,
    /// Help ▸ About's build + system rows, read when it opens.
    about_info: Vec<(&'static str, String)>,
    /// True while the Help ▸ shortcuts window is open.
    shortcuts_open: bool,
    /// The last SigmaStudio import's report (file name, warnings), shown until dismissed.
    import_report: Option<(String, Vec<String>)>,
    /// Pop-out viewports with a pointer held or a text field active as of their last pass, so the
    /// undo recorder doesn't commit a half-finished interaction happening outside the main window.
    busy_viewports: std::collections::HashSet<egui::ViewportId>,
    /// `ctx.input().time` as of the last `logic` call: unchanged at the next call means no ui pass
    /// ran in between, i.e. the main window isn't being drawn (see [`popout::same_pass`]).
    logic_time: Option<f64>,
    /// The one shared, mutex-guarded device handle (USBi or TCP) used by ALL device paths (flash,
    /// live push, meters), opened lazily and dropped on disconnect (see [`SharedDevice`] /
    /// [`with_device`]).
    dev: SharedDevice,
    /// How the board is reached (USBi or SigmaTCP host:port); persisted in `connection.txt`.
    connection: Connection,
    /// The last failed connection attempt (TCP), shown in the device indicator until one succeeds.
    dev_error: Option<String>,
    /// The selected board has answered since the connection was chosen (TCP indicator: "ready").
    dev_reached: bool,
    /// True while the Device ▸ Connection window is open, with the form being edited.
    conn_open: bool,
    conn_form: device::ConnForm,
    /// Current USBi presence, updated by a background hotplug watcher (no polling).
    dev_present: sigma100::usbi::Presence,
    /// True once we've successfully opened/talked to the USBi this session (→ "connected").
    dev_comms_ok: bool,
    /// Hotplug-watch channel (spawned lazily on first frame once we have an egui Context to wake).
    dev_watch: Option<std::sync::mpsc::Receiver<sigma100::usbi::Presence>>,
    /// Device ▸ USBi driver (Windows): the last driver status read (and when), and an in-flight
    /// elevated switch.
    usbi_driver: Option<(std::time::Instant, usb_driver::Status)>,
    usbi_driver_job: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
    /// In-flight Download / Write EEPROM job (result channel, progress, cancel flag). `Some` = busy.
    flash: Option<device::TransferJob>,
    /// Transfer UI state: the armed EEPROM button, the "EEPROM incomplete" warning, the stop / close
    /// prompts.
    xfer: device::TransferUi,
    /// ADAU1701 control-register setup folded into every download/EEPROM/boot image (see
    /// `sigma100::hardware`). Part of the document; starts from the user's default (`hardware.txt`, else SigmaStudio's
    /// baseline).
    hw: HardwareConfig,
    /// Which compiler builds the program (project setting, Tools ▸ Compiler).
    compiler: CompilerMode,
    /// Optimised mode: remove the NOPs the pipeline rules don't need (project setting, Tools ▸
    /// Compiler; off by default until the rules are confirmed on a board).
    elide_nops: bool,
    /// Hardware warnings about the MP pins the design reads (recomputed by `compile`).
    hw_notes: Vec<HwNote>,
    /// Selectors' simulated pin levels / pot positions, by node id (editor-only, not saved).
    sim: std::collections::HashMap<u32, SimState>,
    /// Simulation mode (Device ▸ Simulation): the simulated board, its audio and its panel.
    simulation: simulation::Simulation,
    /// True while the Hardware-config pop-out window is open.
    hw_open: bool,
    /// True while the "Analyze program" pop-out is open (reconstructed cell graph of what's running
    /// on the device / the current compile).
    analyze_open: bool,
    /// Cached reconstruction text + its source label, recomputed when the window opens.
    analysis: Option<(String, String)>,
    /// True while the "Param monitor" pop-out is open (watch what an MCU writes into param RAM +
    /// recover a schematic from the values — for boards with no program dump).
    monitor_open: bool,
    /// Polling worker: reads the full param RAM (~4 Hz) and posts decoded snapshots.
    monitor_job: Option<MonitorJob>,
    /// Latest decoded param-RAM snapshot (index = param address; 5.23 value).
    mon_snapshot: Vec<f64>,
    /// Per-address time of last observed change, for the "recently written" highlight.
    mon_changed: std::collections::HashMap<u16, std::time::Instant>,
    /// Cached recovery report (from `recover::describe`).
    mon_recover: Option<String>,
    /// One-shot "zero param RAM" write worker result channel.
    mon_write_job: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
    /// Baseline snapshot A for the single-shot A/B diff (disconnect-safe: no continuous polling, so
    /// it doesn't fight the MCU for the I2C bus while you move an encoder).
    mon_snap_a: Option<Vec<f64>>,
    /// One-shot param-RAM read worker + what to do with its result.
    mon_read_job: Option<std::sync::mpsc::Receiver<Result<Vec<f64>, String>>>,
    mon_read_pending: Option<ReadAction>,
    /// Rendered A→B diff (which addresses changed, old→new), for the control-mapping workflow.
    mon_diff: Option<String>,
    /// Aux-ADC pot-probe worker: downloads a probe program that copies AUX_ADC_0..3 into readable
    /// slots, then reads them. Result = the 4 channel values (pot positions).
    mon_pot_job: Option<std::sync::mpsc::Receiver<Result<Vec<f64>, String>>>,
    mon_pots: Option<Vec<f64>>,

    // ---- Live parameter tuning (see `live_tick`) ----
    /// "Live" toggle: while on + a device is present, coefficient edits stream to the running DSP's
    /// param RAM immediately (no full re-download). Only meaningful when `dev_present` is Present.
    live: bool,
    /// Live tuning writes changed coefficients through the safeload registers (glitch-free) rather
    /// than directly; persisted in `ui.txt`.
    live_safeload: bool,
    /// The program currently believed to be ON the device (from the last successful live push or
    /// full download while Live). `param_diff`/`same_layout` are computed against this. `None` until
    /// the first push in a Live session (or after a device drop) — that first push is a full download.
    live_pushed: Option<compile::CompiledProgram>,
    /// The device link `live_pushed` was established on ([`sigma100::device::Device::link_id`]):
    /// once the link changes, the DSP may have been reset, so the next push is a full download.
    live_link: u64,
    /// The core-control value the DSP runs with, when known (set by a download); the safeload IST
    /// write rewrites it. `None` = the document's.
    live_core: Option<u16>,
    /// The most recent freshly-compiled candidate awaiting a push (set when the design changes).
    live_pending: Option<compile::CompiledProgram>,
    /// Compile signature (hash of program + params) of the last candidate we noticed — so we only
    /// react when a compile actually changes the bits, and coalesce a drag into one push.
    live_sig: u64,
    /// When the pending change was first seen; the push fires after a short debounce so dragging a
    /// slider coalesces into one write. `None` = nothing pending.
    live_dirty_since: Option<std::time::Instant>,
    /// In-flight live-push result channel: `Ok(Some(pushed))` on success (the program now on the
    /// device, to diff future edits against), `Ok(None)` shouldn't occur, `Err(msg)` on failure.
    /// Separate from `flash` so a full explicit Download/EEPROM and a live push never alias.
    live_job: Option<std::sync::mpsc::Receiver<Result<device::LivePushed, String>>>,
    /// Node IDs whose program+params are actually loaded in the device's RAM right now (updated on
    /// each successful RAM write: the one-shot Download, or a Live full-download / param-diff push).
    /// A node not in this set (e.g. just added) is NOT "live" until the next download completes.
    /// Cleared when the device drops. Only RAM writes touch this — EEPROM writes don't.
    on_device: std::collections::HashSet<u32>,
    /// Node IDs captured when a RAM-writing job was spawned, applied to `on_device` on its success.
    /// `flash_dl_ids` is set only for the one-shot Download (not EEPROM); `live_ids` for a live push.
    flash_dl_ids: Option<Vec<u32>>,
    live_ids: Vec<u32>,
    /// The program a one-shot Download is loading; on success it becomes the Live baseline
    /// (`live_pushed`) so subsequent param edits stream as diffs against it. `None` for EEPROM.
    flash_dl_prog: Option<compile::CompiledProgram>,
    /// The core-control value that download sets (becomes `live_core`).
    flash_dl_core: Option<u16>,
    /// Program RAM read back from the DSP once per connection (a worker reads it via
    /// `read_program_words`). Used to detect whether the device is ALREADY running the current graph
    /// — if so we adopt it as the Live baseline with no re-download. `None` = not read / read failed.
    dev_program: Option<Vec<[u8; 5]>>,
    /// The parameter RAM read back with `dev_program` (`None` if it couldn't be read), and the link
    /// both were read on: adopting the running program as the Live baseline needs both.
    dev_params: Option<Vec<[u8; 4]>>,
    dev_link: u64,
    /// The in-flight program-RAM read-back worker.
    probe_job: Option<std::sync::mpsc::Receiver<Result<device::ProbeResult, String>>>,
    /// Whether a read-back has been attempted for the current connection (so we probe once, not every
    /// frame — even if it failed). Reset when the device drops.
    probe_done: bool,
    /// Structural (topology) signature last checked against `dev_program`, so the match is recomputed
    /// only when the graph structure changes — not every frame.
    probe_topo_sig: u64,

    // ---- Live readback / meters (see `meters_tick`) ----
    /// "Meters" toggle: while on + a device is Present, a background thread polls the current
    /// program's readback points (limiter ratio/active, ReadBackAlg) ~25×/s and posts decoded
    /// values. Subtle + zero-cost when off (no thread, no polling).
    meters: bool,
    /// The readback tap list the poll thread reads, shared so the UI can swap it when the program's
    /// readback layout changes (addresses/points differ) without respawning the thread.
    meter_points: Arc<Mutex<Vec<compile::ReadbackPoint>>>,
    /// Latest decoded meter values, keyed by `(cell_id, output pin)`; updated from the poll channel.
    meter_vals: std::collections::HashMap<(u32, u16), f64>,
    /// How to render each meter tap, keyed the same way (set when the tap layout changes).
    meter_kinds: std::collections::HashMap<(u32, u16), compile::ReadbackKind>,
    /// Poll-thread control: results channel + a stop flag the UI sets to end the thread.
    meter_job: Option<(std::sync::mpsc::Receiver<MeterMsg>, Arc<std::sync::atomic::AtomicBool>)>,
    /// The readback-layout signature the poll thread was last given, so we only swap `meter_points`
    /// when the taps actually change (not on every coeff edit).
    meter_layout_sig: u64,
}

impl App {
    fn new() -> Self {
        let catalog = build_catalog();
        let ncells = catalog.iter().filter(|e| e.available()).count();
        let app = App {
            nodes: Vec::new(),
            wires: Vec::new(),
            scope: Vec::new(),
            next_id: 0,
            sel_nodes: Vec::new(),
            sel_wires: Vec::new(),
            marquee: None,
            drag_wire: None,
            route_drag: None,
            filter: String::new(),
            status: format!("{} cells available. Drop cells, wire pins, Compile.", ncells),
            status_shown: String::new(),
            status_flash: None,
            catalog,
            last: None,
            pan: Vec2::new(-260.0, -70.0),
            zoom: 1.0,
            zoom_target: 1.0,
            anchor_s: Pos2::ZERO,
            anchor_w: Pos2::ZERO,
            needs_fit: true,
            favorites: load_favorites(),
            show_unsupported: load_show_unsupported(),
            props_hidden: load_props_hidden(),
            delay_unit: load_delay_unit(),
            show_phase: load_show_phase(),
            reveal: None,
            canvas_view: None,
            egui_ctx: None,
            popups: Vec::new(),
            project_path: None,
            saved_sig: 0,
            recent: load_recent(),
            confirm: None,
            file_dialog: None,
            allow_close: false,
            quit_requested: false,
            title_shown: String::new(),
            history: history::History::default(),
            clipboard: None,
            paste_count: 0,
            zoom_cmd: None,
            about_open: false,
            about_info: Vec::new(),
            shortcuts_open: false,
            import_report: None,
            busy_viewports: std::collections::HashSet::new(),
            logic_time: None,
            dev: Arc::new(Mutex::new(None)),
            connection: load_connection(),
            dev_error: None,
            dev_reached: false,
            conn_open: false,
            conn_form: device::ConnForm::default(),
            dev_present: sigma100::usbi::Presence::Absent,
            dev_comms_ok: false,
            dev_watch: None,
            usbi_driver: None,
            usbi_driver_job: None,
            flash: None,
            xfer: device::TransferUi::default(),
            hw: load_default_hardware(),
            compiler: CompilerMode::Optimised,
            elide_nops: false,
            hw_notes: Vec::new(),
            sim: std::collections::HashMap::new(),
            simulation: simulation::Simulation::default(),
            hw_open: false,
            analyze_open: false,
            analysis: None,
            monitor_open: false,
            monitor_job: None,
            mon_snapshot: Vec::new(),
            mon_changed: std::collections::HashMap::new(),
            mon_recover: None,
            mon_write_job: None,
            mon_snap_a: None,
            mon_read_job: None,
            mon_read_pending: None,
            mon_diff: None,
            mon_pot_job: None,
            mon_pots: None,
            live: false,
            live_safeload: load_live_safeload(),
            live_pushed: None,
            live_link: 0,
            live_core: None,
            live_pending: None,
            live_sig: 0,
            live_dirty_since: None,
            on_device: std::collections::HashSet::new(),
            flash_dl_ids: None,
            live_ids: Vec::new(),
            flash_dl_prog: None,
            flash_dl_core: None,
            dev_program: None,
            dev_params: None,
            dev_link: 0,
            probe_job: None,
            probe_done: false,
            probe_topo_sig: 0,
            live_job: None,
            meters: false,
            meter_points: Arc::new(Mutex::new(Vec::new())),
            meter_vals: std::collections::HashMap::new(),
            meter_kinds: std::collections::HashMap::new(),
            meter_job: None,
            meter_layout_sig: 0,
        };
        let mut app = app;
        app.saved_sig = app.doc_sig();
        app.reset_history();
        app
    }

    /// A fresh app holding the biq demo (In → EQ → Out), File ▸ Examples ▸ "Minimal: one filter".
    #[cfg(test)]
    pub(crate) fn new_demo() -> Self {
        let mut app = App::new();
        app.demo_biq();
        app.saved_sig = app.doc_sig();
        app.reset_history();
        app
    }

    /// Build the biq reference graph (`In[5ch]` → EQ1940Single → `Out[DAC1]`) with biq's coeffs,
    /// wire it, and compile — a one-click end-to-end demo / smoke test.
    fn demo_biq(&mut self) {
        self.nodes.clear();
        self.wires.clear();
        self.add_node(Kind::In { mode: InMode::I2s });
        self.add_node(Kind::Cell("EQ1940Single".into()));
        self.add_node(Kind::Out { digout: 9 });
        self.nodes[0].pos = Pos2::new(300.0, 150.0);
        self.nodes[1].pos = Pos2::new(620.0, 170.0);
        self.nodes[2].pos = Pos2::new(840.0, 170.0);
        self.nodes[1].params = vec![0.986212, -1.972424, 1.972234, 1.0, -1.0];
        self.wires.push(Wire { from: (0, 4), to: (1, 0), elbow: true, bend: None, route: Vec::new() }); // In P5 → EQ in
        self.wires.push(Wire { from: (1, 0), to: (2, 0), elbow: true, bend: None, route: Vec::new() }); // EQ out → Out in
        self.sel_nodes = vec![2];
        self.needs_fit = true;
        self.compile();
    }

    /// Set the status-bar message and (re)trigger the flash highlight. The bar flashes whenever the
    /// message CHANGES, and additionally re-flashes for ERROR messages even when the text is
    /// identical — so a repeated blocked action (e.g. pressing Live again while a different project
    /// is on the device) still draws the eye instead of sitting silent.
    fn set_status(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        if msg != self.status_shown || status_is_error(&msg) {
            self.status_flash = Some(std::time::Instant::now());
        }
        self.status_shown = msg.clone();
        self.status = msg;
    }

    /// The program for the current schematic, built by the project's compiler (Tools ▸ Compiler).
    /// Every download / Live / Analyze path goes through this.
    fn compile_program(&self) -> Result<compile::CompiledProgram, String> {
        sigma100::optimise::compile_with(&self.build_ic(), self.compiler, self.compile_options())
            .map(|(p, _)| p)
    }

    /// The project's Optimised-mode options (Tools ▸ Compiler).
    fn compile_options(&self) -> sigma100::optimise::Options {
        sigma100::optimise::Options { elide_nops: self.elide_nops }
    }

    fn compile(&mut self) {
        let ic = self.build_ic();
        self.refresh_hw_notes();
        match sigma100::optimise::compile_with(&ic, self.compiler, self.compile_options()) {
            Ok((p, report)) => {
                let notes = match self.hw_notes.as_slice() {
                    [] => String::new(),
                    [n] => format!(" ⚠ {}.", n.text),
                    [n, rest @ ..] => {
                        format!(" ⚠ {} (+{} more hardware note(s) on the blocks).", n.text, rest.len())
                    }
                };
                let instr = |p: &compile::CompiledProgram| -> usize {
                    p.cell_cost.iter().map(|c| c.instructions as usize).sum()
                };
                // How much of the DSP the design uses: program length, memory, parameters.
                let pct = |used: usize, size: usize| (used * 100).div_ceil(size.max(1));
                let program = |p: &compile::CompiledProgram| pct(instr(p), sigma100::asm::MAX_INSTRUCTIONS);
                let memory = |p: &compile::CompiledProgram| {
                    pct(p.data_used as usize, sigma100::asm::DATA_RAM_SIZE as usize)
                };
                // Optimised: say what Compatible would take, for comparison.
                let (mode, was_program, was_memory) = match self.compiler {
                    CompilerMode::Compatible => ("", String::new(), String::new()),
                    CompilerMode::Optimised => match sigma100::optimise::compile(
                        &self.build_ic_in(CompilerMode::Compatible),
                        CompilerMode::Compatible,
                    )
                    .map(|(c, _)| c)
                    {
                        Ok(c) => (
                            " (Optimised)",
                            match report.nops_removed {
                                0 => format!(" (Compatible {}%)", program(&c)),
                                n => format!(" (Compatible {}%; {n} NOPs removed)", program(&c)),
                            },
                            format!(" (Compatible {}%)", memory(&c)),
                        ),
                        Err(_) => (" (Optimised)", String::new(), String::new()),
                    },
                };
                self.set_status(format!(
                    "Compiled{mode}: program {}% of the DSP{was_program}, memory {}%{was_memory}, \
                     parameters {}%.{notes}",
                    program(&p),
                    memory(&p),
                    pct(p.coeff_used as usize, sigma100::asm::PARAM_RAM_SIZE as usize),
                ));
                self.last = Some(p);
            }
            Err(e) => {
                let (msg, culprit) = self.friendly_compile_error(&e);
                if let Some(i) = culprit {
                    self.reveal_node(i);
                    self.sel_nodes = vec![i];
                    self.sel_wires.clear();
                }
                self.set_status(format!("Compile error: {msg}"));
                self.last = None;
            }
        }
    }

    /// Rewrite an engine error that names `"<Class> (cell N)"` and `P<n>` pins into the names the
    /// user sees (cell title + `#id`, pin number + label), returning the node index to select.
    /// Engine cell ids follow the code-emitting nodes in order (see [`App::engine_ids`]).
    fn friendly_compile_error(&self, e: &str) -> (String, Option<usize>) {
        let Some(open) = e.find(" (cell ") else { return (e.to_string(), None) };
        let rest = &e[open + 7..];
        let Some(close) = rest.find(')') else { return (e.to_string(), None) };
        let Ok(cell) = rest[..close].parse::<u32>() else { return (e.to_string(), None) };
        let Some(i) = self.node_of_cell(cell) else { return (e.to_string(), None) };
        let node = &self.nodes[i];
        let class_start = e[..open].rfind(|c: char| c.is_whitespace()).map_or(0, |p| p + 1);
        let mut msg = format!("{}{} (#{}){}", &e[..class_start], node.title(), node.id, &rest[close + 1..]);
        // "P<n>" → "<k> (“label”)" for the k-th input/output as drawn on the cell.
        if let Some(at) = msg.find(" P") {
            let digits: String = msg[at + 2..].chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(n) = digits.parse::<u16>() {
                let pin = (0..node.ins)
                    .map(|k| (true, k))
                    .chain((0..node.outs).map(|k| (false, k)))
                    .find(|&(inp, k)| Self::engine_pin(node, inp, k) == n);
                if let Some((inp, k)) = pin {
                    let label = node.pin_meta(inp, k).0;
                    msg.replace_range(
                        at + 1..at + 2 + digits.len(),
                        &format!("{} (\u{201c}{label}\u{201d})", k + 1),
                    );
                }
            }
        }
        (msg, Some(i))
    }

    /// Build the engine `Ic` for the current schematic (node kinds, designs, params, wires). Shared
    /// by `compile` (one-shot) and the live-tuning path (`live_tick`), so both see identical topology.
    fn build_ic(&self) -> Ic {
        self.build_ic_in(self.compiler)
    }

    /// [`App::build_ic`] for compiler `mode`: in Optimised mode, multiplexers and Switch / Case
    /// outputs are native mixers driven by native selector sources (see `switch_native.rs`);
    /// Compatible mode emits SigmaStudio's cells.
    fn build_ic_in(&self, mode: CompilerMode) -> Ic {
        let native = Self::native_selects(mode);
        let mut ic = Ic::new();
        // Sub-diagrams are flattened: containers and ports emit nothing, and each wire into a cell
        // is traced back to the cell output driving it (see `group.rs`).
        let wires = self.flat_wires();
        // For each Input node, the number of ser_port reads = highest wired channel + 1.
        let in_reads = |node_i: usize| -> u16 {
            wires.iter().filter(|w| w.0 .0 == node_i).map(|w| w.0 .1 as u16 + 1).max().unwrap_or(0)
        };
        // node index -> engine cell id (None if the node was NOT emitted, e.g. the multi-band EQ
        // when its engine wiring isn't available yet — wires to/from it are then skipped).
        let mut ids: Vec<Option<u32>> = vec![None; self.nodes.len()];
        // Per switch node: its mux cells (one per output) and their class / repeat.
        let mut muxes: std::collections::HashMap<usize, (Vec<u32>, &'static str, u16)> = Default::default();
        // Per multiplexer node: its mux cell(s) (a signal-selected clickless stereo Mux is two).
        let mut mux_cells: std::collections::HashMap<usize, Vec<u32>> = Default::default();
        // Optimised mode, per switch or multiplexer node: its native selection.
        let mut selects: std::collections::HashMap<usize, switch_native::NativeSelect> = Default::default();
        // Every input nothing drives reads a true zero (an open input reads stale data on
        // hardware): one shared DC 0, first in the program so it's written before anything reads
        // it. Wired to the open inputs at the end, see `feed_open_inputs`.
        let zero = self.needs_zero_source().then(|| ic.add("DCInpAlg", vec![0.0]));
        for step in self.emission_order() {
            let i = match step {
                Emit::Node(i) => i,
                Emit::Switch(s) => {
                    let node = &self.nodes[s];
                    let Some(d) = &node.switch else { continue };
                    if native && d.native(node.outs) {
                        let cases = d.cases.len();
                        let sel = add_native_select(&mut ic, &d.selector, node.outs, cases, d.slewed, SLEW);
                        selects.insert(s, sel);
                        continue;
                    }
                    let (class, repeat) = d.mux();
                    // The generated select source (panel DC / GPIO chain) comes before the muxes.
                    let src = if d.has_source() { d.selector.add_source(&mut ic) } else { None };
                    let cells: Vec<u32> =
                        (0..node.outs).map(|_| ic.add_repeated(class, d.mux_params(), repeat)).collect();
                    if let Some(from) = src {
                        for &m in &cells {
                            let to = PinRef {
                                cell: m,
                                pin: sigma100::support::schematic_pin(class, repeat, true, 0),
                            };
                            ic.connect(from, to);
                        }
                    }
                    muxes.insert(s, (cells, class, repeat));
                    continue;
                }
            };
            let node = &self.nodes[i];
            // Optimised: a multiplexer is a native selection (see `switch_native.rs`).
            if let Some((channels, inputs, clickless, slew)) = node.native_mux().filter(|_| native) {
                let sel = add_native_select(&mut ic, &node.mux_selector(), channels, inputs, clickless, slew);
                ids[i] = sel.output(0).map(|p| p.cell);
                selects.insert(i, sel);
                continue;
            }
            // A multiplexer: its selection's generated cells (panel DC / GPIO / pot), then its mux
            // cell(s), see `MuxCell`.
            if let Some((m, params)) = node.mux_emit() {
                let src = match &node.selector {
                    Some(s) if node.hidden_source_cells() > 0 => s.add_source(&mut ic),
                    _ => None,
                };
                let cells: Vec<u32> =
                    (0..m.cells).map(|_| ic.add_repeated(m.class, params.clone(), m.repeat)).collect();
                if let Some(from) = src {
                    for &c in &cells {
                        ic.connect(from, PinRef { cell: c, pin: m.pin(true, 0) });
                    }
                }
                ids[i] = cells.first().copied();
                mux_cells.insert(i, cells);
                continue;
            }
            ids[i] = match &node.kind {
                Kind::In { .. } => {
                    Some(ic.add_boundary("ICSigma100In", Boundary::In { in_channels: in_reads(i) }))
                }
                Kind::Out { digout } => {
                    Some(ic.add_boundary("ICSigma100Out", Boundary::Out { digout: *digout }))
                }
                Kind::Group | Kind::PortIn { .. } | Kind::PortOut { .. } => None,
                // Synthetic multi-band EQ: the engine generates N cascaded biquad sections from the
                // design. Convert the UI design's bands to engine biquads (eq_biquad returns the
                // transfer-function [b0,b1,b2,a1,a2]; filter::Biquad is also TF form, negating in
                // to_adau), then hand them to Ic::add_multiband_eq.
                Kind::Cell(n) if is_multiband_eq(n) => {
                    let bands: Vec<filter::Biquad> = node
                        .mbeq
                        .as_ref()
                        .map(|d| {
                            d.bands
                                .iter()
                                .map(|b| {
                                    let [b0, b1, b2, a1, a2] = eq_biquad(b);
                                    filter::Biquad { b0, b1, b2, a1, a2 }
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    Some(ic.add_multiband_eq(n, bands))
                }
                // Synthetic aux-ADC input: a source cell carrying its channel in params[0]; the
                // engine's cell_template generates the `coeff[AUX_ADC_ch]` read body.
                Kind::Cell(n) if is_hw_input(n) => Some(ic.add(n, node.params.clone())),
                // Native blocks compile from their settings (the engine lowers them to SigmaStudio
                // cells in Compatible mode). An unsupported placeholder goes in without settings,
                // so the compile reports it on this node instead of silently dropping it.
                Kind::Cell(n) if sigma100::native::is_native(n) => Some(match &node.native {
                    Some(b) => ic.add_native(b.clone()),
                    None => ic.add(n, Vec::new()),
                }),
                // crossover cells carry a design (engine generates their biquad body from it);
                // all other cells (incl. EQ + first-order, whose coeffs are already baked into
                // params) use add.
                Kind::Cell(n) => match &node.xover {
                    // `repeat` is the channel count sharing the design (0 = SigmaStudio's mono cell).
                    Some(x) => Some(ic.add_crossover_channels(n, x.to_engine(), node.repeat)),
                    // Growable "repeater" cells: pass the repeat-unit count so the engine generates
                    // the grown body (fan-in/out/paired channels). `Ic::add_repeated` treats
                    // `repeat < 2` as the base cell, so a cell left at its min still compiles as add.
                    // TODO(engine): if `add_repeated`'s grown-body generation lands incomplete for a
                    // given class, this still degrades to the base cell (repeat<2) rather than error.
                    None if grow_info(n).is_some() => {
                        Some(ic.add_repeated(n, node.params.clone(), node.repeat))
                    }
                    None => Some(ic.add(n, node.params.clone())),
                },
            };
            if let Some(cell) = ids[i].and_then(|id| ic.cells.iter_mut().find(|c| c.id == id)) {
                cell.tables = node.tables.clone();
                cell.max_delay = match node.kind {
                    Kind::Cell(ref n) if sigma100::delay::is_delay(n) => Some(node.delay_reserve()),
                    _ => node.max_delay,
                };
            }
        }
        // A native selection's pins: a switch's output k / a multiplexer's output channel, a
        // switch's flat mux inputs, a multiplexer's shown select pin and data inputs.
        let select_from = |n: usize, p: usize| -> Option<Vec<PinRef>> {
            Some(selects.get(&n)?.output(p).into_iter().collect())
        };
        let select_to = |n: usize, p: usize| -> Option<Vec<PinRef>> {
            let sel = selects.get(&n)?;
            let node = &self.nodes[n];
            Some(match (node.switch.is_some(), decode_pin(p)) {
                (true, Some(MuxPin::Data { out, case })) => sel.input(case, out).into_iter().collect(),
                // Every output's select wire lands on the same control pins: connect them once.
                (true, Some(MuxPin::Select { out: 0 })) => sel.control(),
                (true, _) => Vec::new(),
                (false, _) => {
                    let shown = node.select_shown();
                    let w = node.index_mux().map_or(1, mux_width);
                    if p < shown {
                        sel.control()
                    } else {
                        sel.input((p - shown) / w, (p - shown) % w).into_iter().collect()
                    }
                }
            })
        };
        for &((fn_, fp), (tn_, tp)) in &wires {
            // A multiplexer node's pins are its mux cells' (a shown select pin reaches each of them).
            let mux_ends = |n: usize, is_input: bool, p: usize| -> Option<Vec<PinRef>> {
                let cells = mux_cells.get(&n)?;
                Some(
                    Self::mux_pins(&self.nodes[n], is_input, p)
                        .into_iter()
                        .filter_map(|(c, pin)| cells.get(c).map(|&cell| PinRef { cell, pin }))
                        .collect(),
                )
            };
            // A switch's output pin is its mux's output; its flat input pins are mux inputs.
            let froms: Vec<PinRef> = match (mux_ends(fn_, false, fp), muxes.get(&fn_)) {
                _ if selects.contains_key(&fn_) => select_from(fn_, fp).unwrap_or_default(),
                (Some(ends), _) => ends,
                (None, Some((cells, class, rep))) => cells
                    .get(fp)
                    .map(|&c| PinRef {
                        cell: c,
                        pin: sigma100::support::schematic_pin(class, *rep, false, 0),
                    })
                    .into_iter()
                    .collect(),
                (None, None) => ids[fn_]
                    .map(|c| PinRef { cell: c, pin: Self::engine_pin(&self.nodes[fn_], false, fp) })
                    .into_iter()
                    .collect(),
            };
            let tos: Vec<PinRef> = match (mux_ends(tn_, true, tp), muxes.get(&tn_), decode_pin(tp)) {
                _ if selects.contains_key(&tn_) => select_to(tn_, tp).unwrap_or_default(),
                (Some(ends), _, _) => ends,
                (None, Some((cells, class, rep)), Some(mp)) => {
                    let d = self.nodes[tn_].switch.as_ref();
                    let (out, ordinal) = match mp {
                        MuxPin::Data { out, case } => (out, d.map_or(case, |d| d.data_ordinal(case))),
                        MuxPin::Select { out } => (out, 0),
                    };
                    cells
                        .get(out)
                        .map(|&c| PinRef {
                            cell: c,
                            pin: sigma100::support::schematic_pin(class, *rep, true, ordinal),
                        })
                        .into_iter()
                        .collect()
                }
                (None, Some(_), None) => Vec::new(),
                (None, None, _) => ids[tn_]
                    .map(|c| PinRef { cell: c, pin: Self::engine_pin(&self.nodes[tn_], true, tp) })
                    .into_iter()
                    .collect(),
            };
            for &from in &froms {
                for &to in &tos {
                    ic.connect(from, to);
                }
            }
        }
        if let Some(z) = zero {
            pins::feed_open_inputs(&mut ic, z);
        }
        ic
    }

    // ---- top bar ----
    fn tools_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("Compiler", |ui| {
            let mut mode = self.compiler;
            ui.radio_value(&mut mode, CompilerMode::Compatible, "Compatible (SigmaStudio-exact)")
                .on_hover_text(
                    "Builds exactly the program SigmaStudio would build for this design. The safe default.",
                );
            ui.radio_value(&mut mode, CompilerMode::Optimised, "Optimised").on_hover_text(
                "Builds a smaller program with the same sound, leaving room for more processing. A \
                 microcontroller that tunes the board must use this program's parameter map.",
            );
            if mode != self.compiler {
                self.compiler = mode;
                ui.close();
                self.compile();
            }
            ui.separator();
            let optimised = self.compiler == CompilerMode::Optimised;
            let mut elide = self.elide_nops;
            let toggle = ui
                .add_enabled(
                    optimised,
                    egui::Checkbox::new(&mut elide, "Remove redundant NOPs (unconfirmed on hardware)"),
                )
                .on_hover_text(
                    "Makes the program shorter still, leaving room for more processing. Not yet confirmed \
                     on a board: test the result on your hardware before relying on it.",
                )
                .on_disabled_hover_text("Only in Optimised mode.");
            if toggle.changed() {
                self.elide_nops = elide;
                self.compile();
            }
        });
        ui.separator();
        if ui
            .button("Analyze Program…")
            .on_hover_text(
                "Reconstruct the program the DSP is running (read back over the device) into a cell \
                 graph: names each node and which param-RAM address is which knob. Falls back to the \
                 current compile if no device read is available.",
            )
            .clicked()
        {
            ui.close();
            self.run_analysis();
            self.analyze_open = true;
        }
        if ui
            .button("Parameter Monitor…")
            .on_hover_text(
                "Watch what an on-board MCU writes into param RAM (factory live updates) and recover a \
                 schematic from the values, for boards whose program you don't have.",
            )
            .clicked()
        {
            ui.close();
            self.monitor_open = true;
        }
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let ctx = &ctx;
        egui::Panel::top("top").show(ui, |ui| {
            // One row, ImHex-style: flat menu-bar titles on the left, framed action buttons after.
            egui::MenuBar::new().ui(ui, |ui| {
                ui.menu_button("File", |ui| self.file_menu(ui));
                ui.menu_button("Edit", |ui| self.edit_menu(ui));
                ui.menu_button("View", |ui| self.view_menu(ui));
                ui.menu_button("Device", |ui| self.device_menu(ui));
                ui.menu_button("Tools", |ui| self.tools_menu(ui));
                ui.menu_button("Help", |ui| self.help_menu(ui));
                ui.separator();
                // `MenuBar` flattens every button in the row; restore the normal style for the toolbar.
                *ui.style_mut() = (*ui.ctx().global_style()).clone();
                if ui.button("Compile").clicked() {
                    self.compile();
                }
                if ui.button("Fit").clicked() {
                    self.needs_fit = true;
                }
                ui.separator();

                self.device_controls(ui, ctx);
            });
        });
    }

    // ---- status bar (bottom): the latest status message, truncated. Rendered after the ticks
    // so it reflects this frame's live/meter updates. Colour-coded by severity, and the whole
    // bar flashes (a fading tint) when the message changes so a status update in the corner isn't
    // missed — e.g. pressing Live while a different project is on the device. ----
    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let (fg, tint) = status_colors(&self.status);
        egui::Panel::bottom("status").show(ui, |ui| {
            // Fading highlight for ~1.1 s after the message changes.
            if let Some(t0) = self.status_flash {
                let e = t0.elapsed().as_secs_f32();
                const DUR: f32 = 1.1;
                if e < DUR {
                    // A single flash: full tint on change, easing out to nothing.
                    let a = (1.0 - e / DUR).powi(2) * 0.55;
                    let c = Color32::from_rgba_unmultiplied(tint.r(), tint.g(), tint.b(), (a * 255.0) as u8);
                    ui.painter().rect_filled(ui.max_rect(), 0.0, c);
                    ui.ctx().request_repaint(); // animate the fade
                } else {
                    self.status_flash = None;
                }
            }
            ui.add(egui::Label::new(egui::RichText::new(&self.status).color(fg)).truncate());
        });
    }
}

/// The eframe app: a shell over the editor state, which it shares with the pop-out windows (see
/// `popout.rs`: they are deferred viewports, drawn even while the main window isn't).
struct Shell {
    app: SharedApp,
}

impl eframe::App for Shell {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        popout::lock(&self.app).logic(ctx);
    }

    fn ui(&mut self, root: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let shared = self.app.clone();
        popout::lock(&shared).ui(root, &shared);
    }
}

impl App {
    /// Runs before every `ui`, and also while the main window is hidden (eframe then runs no ui
    /// pass): the Simulation and pop-out windows live on their own, and what the main window's pass
    /// would do for them is done here.
    fn logic(&mut self, ctx: &egui::Context) {
        self.poll_file_dialog();
        self.simulation_logic();
        if popout::same_pass(&mut self.logic_time, ctx.input(|i| i.time)) {
            self.hidden_tick(ctx);
        }
    }

    /// The main window's pass. `shared` is this state, for the pop-out windows' callbacks.
    fn ui(&mut self, root: &mut egui::Ui, shared: &SharedApp) {
        let ctx = root.ctx().clone();
        let ctx = &ctx;
        // Input framing (I2S/TDM labelling) is driven by the Hardware config's serial-input format,
        // not a per-node parameter — keep every Input node in sync with it each frame.
        let in_mode = if self.hw.serial_in_mode() == SerialInMode::Tdm { InMode::Tdm } else { InMode::I2s };
        for n in &mut self.nodes {
            if let Kind::In { mode } = &mut n.kind {
                *mode = in_mode;
            }
        }
        self.egui_ctx = Some(ctx.clone());
        // Containers' pins follow their ports (added, removed or renamed since the last frame).
        self.refresh_groups();
        self.fix_scope();
        self.relayout_widths(ctx);

        // Closing the window during a Download / EEPROM write waits or asks first; then, with unsaved
        // changes, asks to save (same dialog as New/Open).
        if ctx.input(|i| i.viewport().close_requested()) && self.transfer_blocks_close() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        } else if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close && self.is_dirty() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm = Some(DocAction::Quit);
        }
        if self.quit_requested {
            self.quit_requested = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        self.file_shortcuts(ctx);
        self.edit_shortcuts(ctx);
        self.confirm_window(ctx);
        self.about_window(ctx);
        self.shortcuts_window(ctx);
        self.import_report_window(ctx);
        self.update_title(ctx);

        // Del removes the selection (unless a text field is focused, so Del still edits text).
        if !ctx.egui_wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::Delete)) {
            self.delete_selection();
        }

        self.top_bar(root);

        // ---- Live parameter tuning: after the top bar so `dev_present` is fresh (device_indicator
        // drains the hotplug watcher there). Streams coefficient edits to the running DSP. ----
        self.live_tick(ctx);
        if self.live_job.is_some() {
            ctx.request_repaint();
        } // keep polling the live push worker

        // ---- Live readback / meters: poll the current program's readback points on a worker
        // thread while Meters is on + a device is present (shares the one USBi handle). ----
        self.meters_tick(ctx);

        self.status_bar(root);

        self.toolbox_panel(root);

        self.dnd_preview(ctx);

        self.properties_panel(root);

        self.connection_window(ctx);
        self.simulation_window(ctx);

        self.monitor_tick();
        self.monitor_stop_if_closed();

        // ---- canvas: manual pan (drag empty space) + zoom (scroll), crisply re-rasterized ----
        egui::CentralPanel::default().show(root, |ui| {
            self.breadcrumb_bar(ui);
            self.draw_canvas(ui);
        });

        // Last, so pop-outs opened or closed in this pass are (un)registered now.
        self.popout_windows(ctx, shared);

        // After every edit of the frame: commit a settled change as one undo step.
        self.history_tick(ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compile_errors_name_cells_and_pins_as_shown_and_select_the_culprit() {
        let cfg = std::env::temp_dir().join(format!("adau-editor-test-cerr-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &cfg);
        let mut app = App::new_demo(); // node 0 = the demo's Input
        app.add_node_at(Kind::Cell("MultAlg".into()), Pos2::new(0.0, 0.0));
        let culprit = app.nodes.len() - 1;
        // Two wires driving the same input (an open input is fine: it compiles as SigmaStudio does).
        app.wires.push(Wire { from: (0, 0), to: (culprit, 0), elbow: false, bend: None, route: Vec::new() });
        app.wires.push(Wire { from: (0, 1), to: (culprit, 0), elbow: false, bend: None, route: Vec::new() });
        app.sel_nodes.clear();
        app.compile();
        assert!(app.status.starts_with("Compile error:"), "{}", app.status);
        assert!(app.status.contains(&format!("(#{})", app.nodes[culprit].id)), "{}", app.status);
        assert!(app.status.contains("input 1"), "{}", app.status);
        assert!(!app.status.contains("MultAlg") && !app.status.contains(" P1"), "{}", app.status);
        assert_eq!(app.sel_nodes, vec![culprit]);
        let _ = std::fs::remove_dir_all(cfg);
    }
}
