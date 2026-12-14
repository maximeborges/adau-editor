//! Device access over the USBi or SigmaTCP (Wi-Fi bridge): flashing, live parameter tuning, meters,
//! presence/probe, and the connection setting.

use super::*;
use sigma100::device::Transfer;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// A single, mutex-guarded, persistent device handle (USBi or SigmaTCP) shared by every device path
/// (one-shot flash, live-tuning push, and readback/meter polling). The genuine FX2 USBi can only be
/// opened/claimed once, and a TCP bridge serves one client at a time, so ALL device work locks this
/// handle and reuses the open connection, opening it lazily on first use and re-opening after a
/// disconnect.
pub(crate) type SharedDevice = Arc<Mutex<Option<Box<dyn Device>>>>;

/// Lock the shared handle, ensure it is open (lazily if needed), then run `f` against it. On an
/// error that may mean the link is gone (anything but a read-back mismatch), the handle is dropped
/// so the next call re-opens — so an unplug / Wi-Fi drop recovers on its own.
pub(crate) fn with_device<T>(
    shared: &SharedDevice,
    conn: &Connection,
    f: impl FnOnce(&dyn Device) -> Result<T, DeviceError>,
) -> Result<T, DeviceError> {
    let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        *guard = Some(conn.open()?);
    }
    let dev = guard.as_deref().expect("just opened");
    match f(dev) {
        Ok(v) => Ok(v),
        Err(e) => {
            if !e.keeps_link() {
                *guard = None;
            }
            Err(e)
        }
    }
}

/// What the connect-time read-back found: program RAM, parameter RAM (`None` if it couldn't be
/// read) and the link they were read on.
pub(crate) struct ProbeResult {
    pub(crate) program: Vec<[u8; 5]>,
    pub(crate) params: Option<Vec<[u8; 4]>>,
    pub(crate) link: u64,
}

/// A finished Live push: the program now on the device, the link it was written on, and whether
/// it went as a full download (`Some(why)`) rather than a parameter diff.
pub(crate) struct LivePushed {
    pub(crate) prog: compile::CompiledProgram,
    pub(crate) link: u64,
    pub(crate) full: Option<&'static str>,
}

/// Which explicit transfer is running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TransferKind {
    Download,
    Eeprom,
}

/// How a transfer ended badly.
#[derive(Debug)]
pub(crate) struct TransferFail {
    pub(crate) msg: String,
    /// Stopped through the cancel flag.
    pub(crate) cancelled: bool,
    /// The message already says the EEPROM may be partially written (a verify mismatch).
    pub(crate) says_partial: bool,
}

/// An in-flight Download / Write EEPROM job on its worker thread.
pub(crate) struct TransferJob {
    pub(crate) rx: std::sync::mpsc::Receiver<Result<String, TransferFail>>,
    /// Short label, e.g. "Writing self-boot EEPROM over USBi".
    pub(crate) op: String,
    pub(crate) kind: TransferKind,
    /// Bytes done / total, updated by the worker.
    pub(crate) done: Arc<AtomicUsize>,
    pub(crate) total: Arc<AtomicUsize>,
    /// Set to stop the transfer at its next block / page.
    pub(crate) cancel: Arc<AtomicBool>,
    /// A Download's image starts by stopping the core (`HardwareConfig::emit_registers`), so one
    /// stopped partway leaves the DSP halted rather than running on half-written RAM.
    pub(crate) stops_core: bool,
}

impl TransferJob {
    /// Progress in 0..=1 (0 until the worker reports a total).
    pub(crate) fn fraction(&self) -> f32 {
        let total = self.total.load(Ordering::Relaxed);
        if total == 0 {
            0.0
        } else {
            (self.done.load(Ordering::Relaxed) as f32 / total as f32).clamp(0.0, 1.0)
        }
    }
}

/// A question about a running transfer, shown as a modal window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TransferPrompt {
    /// Cancel was pressed during an EEPROM write: really stop?
    StopEeprom,
    /// The window was closed during a transfer.
    Close,
}

/// How long an armed Write EEPROM button stays armed.
pub(crate) const EEPROM_ARM_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// The warning kept in the Device area after an EEPROM write stopped partway.
pub(crate) const EEPROM_PARTIAL: &str = "The EEPROM may be partially written and the board may not \
    self-boot. Write it again before power-cycling the board.";

/// What stopping an EEPROM write means, asked before doing it.
pub(crate) const EEPROM_STOP_WARNING: &str = "Stop writing? The EEPROM will be left incomplete and \
    the board won't self-boot until it is rewritten.";

/// Transfer UI state.
#[derive(Default)]
pub(crate) struct TransferUi {
    /// Write EEPROM was clicked once: when, and the document signature then. It disarms after
    /// [`EEPROM_ARM_TIMEOUT`] or on any document edit.
    pub(crate) armed: Option<(std::time::Instant, u64)>,
    /// Shown in the Device area until the next successful EEPROM write ([`EEPROM_PARTIAL`]).
    pub(crate) warning: Option<String>,
    pub(crate) prompt: Option<TransferPrompt>,
    /// Close the window once the running transfer ends (the unsaved-changes prompt still applies).
    pub(crate) close_when_done: bool,
}

/// The Device ▸ Connection form being edited (applied on "Connect").
pub(crate) struct ConnForm {
    tcp: bool,
    host: String,
    port: u16,
    extended: bool,
    server_safeload: bool,
    /// Self-boot EEPROM capacity, page size and address width (page size on both transports).
    eeprom: EepromSetup,
}

impl Default for ConnForm {
    fn default() -> Self {
        ConnForm {
            tcp: false,
            host: String::new(),
            port: sigma100::tcp::DEFAULT_PORT,
            extended: false,
            server_safeload: false,
            eeprom: EepromSetup::for_size(sigma100::usbi::DEFAULT_EEPROM_SIZE),
        }
    }
}

/// EEPROM sizes offered in the connection window: (bytes, label).
pub(crate) const EEPROM_SIZES: &[(usize, &str)] = &[
    (2048, "2 KB (24C16)"),
    (4096, "4 KB (24C32)"),
    (8192, "8 KB (24C64)"),
    (16384, "16 KB (24C128)"),
    (32768, "32 KB (24C256)"),
    (65536, "64 KB (24C512)"),
];

/// EEPROM page sizes offered in the connection window (bytes).
pub(crate) const EEPROM_PAGES: &[usize] = &[8, 16, 32, 64, 128];

/// The self-boot EEPROM as the user set it up: capacity, page size and internal-address width.
/// Choosing a size fills in the usual 24Cxx page and address width for it
/// ([`sigma100::download::eeprom_geometry`]); the user can change both to match the actual chip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EepromSetup {
    pub(crate) size: usize,
    pub(crate) page: usize,
    pub(crate) addr_bytes: u8,
}

impl EepromSetup {
    /// The usual 24Cxx chip of `size` bytes.
    pub(crate) fn for_size(size: usize) -> Self {
        let (addr_bytes, page) = sigma100::download::eeprom_geometry(size);
        EepromSetup { size, page, addr_bytes }
    }

    /// The EEPROM configured for a connection. A TCP bridge frames the address itself, so its
    /// address width is the usual one for the size.
    pub(crate) fn of(conn: &Connection) -> Self {
        match conn {
            Connection::Usbi(c) => {
                EepromSetup { size: c.eeprom_size, page: c.eeprom_page_size, addr_bytes: c.eeprom_addr_bytes }
            }
            Connection::Tcp(c) => EepromSetup { page: c.eeprom_page_size, ..Self::for_size(c.eeprom_size) },
            Connection::Sim(_) => Self::for_size(sigma100::usbi::DEFAULT_EEPROM_SIZE),
        }
    }

    pub(crate) fn usbi(self, mut c: sigma100::usbi::UsbiConfig) -> sigma100::usbi::UsbiConfig {
        c.eeprom_size = self.size;
        c.eeprom_page_size = self.page;
        c.eeprom_addr_bytes = self.addr_bytes;
        c
    }

    pub(crate) fn tcp(self, mut c: TcpConfig) -> TcpConfig {
        c.eeprom_size = self.size;
        c.eeprom_page_size = self.page;
        c
    }
}

/// "USBi", plus the driver on Windows: "USBi (SigmaStudio driver)" / "USBi (WinUSB)".
pub(crate) fn usbi_name(backend: sigma100::usbi::Backend) -> String {
    match backend.driver_label() {
        Some(d) => format!("USBi ({d})"),
        None => "USBi".into(),
    }
}

/// Why a live-device toggle (Live / Meters) can't be enabled — see `App::device_program_match`.
pub(crate) enum GateFail {
    /// The graph compiles but isn't the program loaded on the device (needs a Download).
    NotLoaded,
    /// The graph doesn't compile.
    Compile(String),
}

/// A message from the meter poll thread: either a fresh batch of `(cell_id, pin) → value` readings,
/// or a one-shot error string (surfaced once, not spammed).
pub(crate) enum MeterMsg {
    Values(Vec<((u32, u16), f64)>),
    Error(String),
}

/// Meter poll rate: ~25 Hz is smooth for a level/ratio indicator without hammering the USB bus or
/// starving live-tuning pushes (which share the one device handle).
pub(crate) const METER_INTERVAL: std::time::Duration = std::time::Duration::from_millis(40);

/// Debounce for a live push: dragging a slider coalesces edits within this window into one write.
pub(crate) const LIVE_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(50);

impl App {
    /// Gate for the live-device toggles (Live, Meters): both need the DSP to actually be running the
    /// current graph. Returns `Ok(cand)` (the fresh compile) only when the graph compiles AND is
    /// byte-layout-identical to the loaded baseline (`live_pushed`, set by a Download or the
    /// connect-time program read-back). Otherwise the caller shows a "Download first" / compile error.
    pub(crate) fn device_program_match(&self) -> Result<compile::CompiledProgram, GateFail> {
        match self.compile_program() {
            Ok(cand) if self.live_pushed.as_ref().is_some_and(|p| cand.same_layout(p)) => Ok(cand),
            Ok(_) => Err(GateFail::NotLoaded),
            Err(e) => Err(GateFail::Compile(e)),
        }
    }

    /// Whether Meters can read real values from the connection. They read data memory, which the
    /// ADAU1701's control port doesn't expose (it reads parameter RAM at that address instead), so
    /// only the simulator, which serves data memory, gives right values.
    pub(crate) fn meters_readable(&self) -> bool {
        matches!(self.connection, Connection::Sim(_))
    }

    /// Id of the open device link (see [`Device::link_id`]); 0 when none is open.
    pub(crate) fn device_link(&self) -> u64 {
        self.dev.lock().unwrap_or_else(|e| e.into_inner()).as_deref().map_or(0, |d| d.link_id())
    }

    /// True when device actions can be attempted: a USBi is plugged in, or a TCP board is configured
    /// (whether it answers is only known once we connect).
    pub(crate) fn device_available(&self) -> bool {
        match &self.connection {
            Connection::Usbi(_) => matches!(self.dev_present, sigma100::usbi::Presence::Present { .. }),
            Connection::Tcp(_) | Connection::Sim(_) => true,
        }
    }

    /// A device operation succeeded.
    pub(crate) fn device_ok(&mut self) {
        self.dev_comms_ok = true;
        self.dev_reached = true;
        self.dev_error = None;
    }

    /// A device operation failed with `e` (shown as "unreachable" for a TCP board until one works).
    pub(crate) fn device_failed(&mut self, e: &str) {
        if matches!(self.connection, Connection::Tcp(_)) {
            self.dev_reached = false;
            self.dev_error = Some(e.to_string());
        } else if e.contains(sigma100::usbi::WINDOWS_DRIVER_HINT) {
            // Kept for the Connection window's driver hint (the USBi indicator ignores dev_error).
            self.dev_error = Some(e.to_string());
        }
    }

    /// Poll the in-flight flash job's result channel (call each frame). Returns true while busy.
    pub(crate) fn poll_flash(&mut self) -> bool {
        // Read the channel into an owned value first so the `&self.flash` borrow ends before we
        // mutate self below.
        let got = self.flash.as_ref().map(|job| job.rx.try_recv());
        let res = match got {
            None => return false,
            Some(Err(std::sync::mpsc::TryRecvError::Empty)) => return true, // still running
            Some(Ok(res)) => res,
            Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => Err(TransferFail {
                // The worker ended without reporting (it panicked): nothing is known to be on
                // the device, so don't adopt the pending program as the Live baseline.
                msg: "the device worker stopped unexpectedly.".into(),
                cancelled: false,
                says_partial: false,
            }),
        };
        let job = self.flash.take().expect("polled above");
        let started = job.done.load(Ordering::Relaxed) > 0;
        // "Close when finished" doesn't close over a failure the user hasn't seen.
        let close_ok = match &res {
            Ok(_) => true,
            Err(fail) => fail.cancelled,
        };
        match res {
            Ok(msg) => {
                self.device_ok();
                self.set_status(msg);
                // A one-shot Download just loaded these node IDs into RAM. (EEPROM writes
                // leave `flash_dl_ids` None — they don't change what's running.)
                if let Some(ids) = self.flash_dl_ids.take() {
                    self.on_device = ids.into_iter().collect();
                }
                // The download established this exact program on the device → it's now the
                // Live baseline, so Live may be enabled to tune it (param-diff streaming).
                if let Some(p) = self.flash_dl_prog.take() {
                    self.live_sig = Self::live_signature(&p);
                    self.live_pushed = Some(p);
                    self.live_link = self.device_link();
                    self.live_core = self.flash_dl_core.take();
                }
                if job.kind == TransferKind::Eeprom {
                    self.xfer.warning = None;
                }
            }
            Err(fail) => {
                if !fail.cancelled {
                    self.device_failed(&fail.msg);
                }
                let status = match job.kind {
                    TransferKind::Download => {
                        if started {
                            // RAM is half loaded: what runs (if anything) is no known program.
                            self.on_device.clear();
                            self.live_pushed = None;
                            self.live = false;
                            self.meters = false;
                        }
                        match (fail.cancelled, started, job.stops_core) {
                            (true, false, _) => "Download cancelled before anything was written; the DSP \
                                                 still runs its previous program."
                                .into(),
                            (true, true, true) => "Download cancelled — DSP stopped; download again.".into(),
                            (true, true, false) => "Download cancelled partway — the DSP is still running \
                                                    on partly overwritten RAM and its outputs may be \
                                                    noisy; download again."
                                .into(),
                            (false, ..) => format!("{} failed: {}", job.op, fail.msg),
                        }
                    }
                    TransferKind::Eeprom => {
                        if started {
                            self.xfer.warning = Some(EEPROM_PARTIAL.into());
                        }
                        match (fail.cancelled, started) {
                            (true, true) => format!("EEPROM write cancelled. {EEPROM_PARTIAL}"),
                            (true, false) => "EEPROM write cancelled before anything was written.".into(),
                            (false, true) if !fail.says_partial => {
                                format!("EEPROM write failed: {} {EEPROM_PARTIAL}", fail.msg)
                            }
                            (false, _) => format!("EEPROM write failed: {}", fail.msg),
                        }
                    }
                };
                self.set_status(status);
            }
        }
        self.flash_dl_ids = None;
        self.flash_dl_prog = None;
        self.xfer.prompt = None;
        if std::mem::take(&mut self.xfer.close_when_done) {
            if close_ok {
                self.quit_requested = true;
            } else {
                let status = format!("{} The window stayed open so you can see this.", self.status);
                self.set_status(status);
            }
        }
        false
    }

    /// Spawn a flash job on a worker thread so the UI stays responsive (progress bar + Cancel) while
    /// the transfer runs. `op` labels the job; `run` does the blocking work, reporting progress and
    /// honouring cancellation through the [`Transfer`], and returns a success message.
    pub(crate) fn start_flash<F>(
        &mut self,
        op: &str,
        kind: TransferKind,
        prog: compile::CompiledProgram,
        run: F,
    ) where
        F: FnOnce(
                &dyn Device,
                compile::CompiledProgram,
                HardwareConfig,
                &Transfer,
            ) -> Result<String, DeviceError>
            + Send
            + 'static,
    {
        let (tx, rx) = std::sync::mpsc::channel();
        let done = Arc::new(AtomicUsize::new(0));
        let total = Arc::new(AtomicUsize::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        self.flash = Some(TransferJob {
            rx,
            op: op.to_string(),
            kind,
            done: done.clone(),
            total: total.clone(),
            cancel: cancel.clone(),
            stops_core: self.hw.emit_registers,
        });
        self.xfer.armed = None;
        self.set_status(format!("{op}…"));
        let hw = self.hw.clone();
        let conn = self.connection.clone();
        // Lock + reuse the ONE shared device handle (opened lazily / reopened on reconnect), so a
        // flash never races the live-push or meter threads for the device.
        let dev = self.dev.clone();
        let repaint = self.egui_ctx.clone();
        std::thread::spawn(move || {
            let progress = |d: usize, t: usize| {
                done.store(d, Ordering::Relaxed);
                total.store(t, Ordering::Relaxed);
                if let Some(c) = &repaint {
                    c.request_repaint();
                }
            };
            let t = Transfer::new(&progress, &cancel);
            let res = with_device(&dev, &conn, |d| run(d, prog, hw, &t));
            let _ = tx.send(res.map_err(|e| TransferFail {
                msg: format!("{e}"),
                cancelled: e.is_cancelled(),
                says_partial: e.is_verify(),
            }));
            if let Some(c) = &repaint {
                c.request_repaint();
            }
        });
    }

    /// Live-download the current program to the DSP (param + program RAM + run).
    pub(crate) fn download_live(&mut self) {
        if self.flash.is_some() {
            return;
        }
        // Always recompile the CURRENT graph — never ship a stale last-good program (e.g. after an
        // unwired node was added). On a compile error `compile()` clears `self.last` and sets the
        // status, so we abort here and DON'T mark anything as newly on-device.
        self.compile();
        let Some(prog) = self.last.clone() else {
            // compile() already put the error in self.status.
            return;
        };
        self.flash_dl_ids = Some(self.nodes.iter().map(|n| n.id).collect());
        self.flash_dl_prog = Some(prog.clone()); // becomes the Live baseline on success
        self.flash_dl_core = Some(self.hw.core_control() as u16);
        let op = format!("Downloading to DSP over {}", self.connection.label());
        self.start_flash(&op, TransferKind::Download, prog, |d, prog, hw, t| {
            d.download_live_tracked(&prog, &hw, t)?;
            Ok("Download OK: the DSP is running the design.".into())
        });
    }

    /// Write the current program to the self-boot EEPROM. Two-step (armed) because it is persistent.
    /// Over TCP the image goes to the EEPROM chip address; a bridge may keep it in its own flash and
    /// replay it at power-up instead (see docs/FLASHING.md).
    pub(crate) fn write_eeprom(&mut self) {
        self.xfer.armed = None;
        if self.flash.is_some() {
            return;
        }
        // Recompile the current graph fresh — don't burn a stale last-good image into EEPROM.
        self.compile();
        let Some(prog) = self.last.clone() else {
            // compile() already put the error in self.status.
            return;
        };
        self.flash_dl_ids = None; // EEPROM is persistent boot, not the running RAM — no live marking.
        self.flash_dl_prog = None;
        let op = format!("Writing self-boot EEPROM over {}", self.connection.label());
        self.start_flash(&op, TransferKind::Eeprom, prog, |d, prog, hw, t| {
            match d.write_eeprom_tracked(&prog, &hw, t)? {
                true => Ok("EEPROM written and read-back verified. Power-cycle to self-boot.".into()),
                false => Ok("EEPROM written, but this programmer can't read it back to check. \
                             Do a Download (live) and check the board before relying on self-boot."
                    .into()),
            }
        });
    }

    /// The action button of the running transfer was pressed: a download stops at its next block;
    /// an EEPROM write asks first.
    pub(crate) fn request_cancel(&mut self) {
        let Some(job) = &self.flash else { return };
        match job.kind {
            TransferKind::Download => {
                job.cancel.store(true, Ordering::Relaxed);
                self.set_status("Cancelling the download…");
            }
            TransferKind::Eeprom => self.xfer.prompt = Some(TransferPrompt::StopEeprom),
        }
    }

    /// True (and says so in the status line) while a Download / EEPROM write owns the device, so
    /// other device actions wait for it.
    pub(crate) fn transfer_busy(&mut self) -> bool {
        let busy = self.flash.is_some();
        if busy {
            self.set_status("Wait for the current transfer to finish (or cancel it).");
        }
        busy
    }

    /// Stop the running transfer at its next block / page.
    pub(crate) fn cancel_transfer(&mut self) {
        if let Some(job) = &self.flash {
            job.cancel.store(true, Ordering::Relaxed);
            self.set_status(match job.kind {
                TransferKind::Download => "Cancelling the download…",
                TransferKind::Eeprom => "Stopping the EEPROM write…",
            });
        }
    }

    /// Called when the window is asked to close: while a transfer runs, the close is refused and
    /// the "transfer in progress" prompt shown (unless already waiting to close when it ends).
    pub(crate) fn transfer_blocks_close(&mut self) -> bool {
        if self.flash.is_none() {
            return false;
        }
        if !self.xfer.close_when_done {
            self.xfer.prompt = Some(TransferPrompt::Close);
        }
        true
    }

    /// Disarm Write EEPROM after [`EEPROM_ARM_TIMEOUT`] or any document edit (call each frame).
    pub(crate) fn eeprom_arm_tick(&mut self, ctx: &egui::Context) {
        let Some((since, sig)) = self.xfer.armed else { return };
        if since.elapsed() >= EEPROM_ARM_TIMEOUT || self.doc_sig() != sig {
            self.xfer.armed = None;
            self.set_status("Write EEPROM disarmed.");
        } else {
            ctx.request_repaint_after(EEPROM_ARM_TIMEOUT.saturating_sub(since.elapsed()));
        }
    }

    /// The stop / close questions about a running transfer.
    pub(crate) fn transfer_prompt_window(&mut self, ctx: &egui::Context) {
        let Some(prompt) = self.xfer.prompt else { return };
        let Some(job) = &self.flash else {
            self.xfer.prompt = None;
            return;
        };
        let (kind, op, fraction) = (job.kind, job.op.clone(), job.fraction());
        let title = match prompt {
            TransferPrompt::StopEeprom => "Stop writing?",
            TransferPrompt::Close => "A transfer is in progress",
        };
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_max_width(380.0);
                match prompt {
                    TransferPrompt::StopEeprom => {
                        ui.label(EEPROM_STOP_WARNING);
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if ui.button("Stop").clicked() {
                                self.xfer.prompt = None;
                                self.cancel_transfer();
                            }
                            if ui.button("Continue").clicked() {
                                self.xfer.prompt = None;
                            }
                        });
                    }
                    TransferPrompt::Close => {
                        ui.label(format!("{op} ({:.0} %).", fraction * 100.0));
                        if kind == TransferKind::Eeprom {
                            ui.label(format!("Stopping now: {EEPROM_STOP_WARNING}"));
                        }
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if ui.button("Close when finished").clicked() {
                                self.xfer.prompt = None;
                                self.xfer.close_when_done = true;
                                self.set_status(format!("{op}… the window closes when it finishes."));
                            }
                            if ui.button("Stop and close").clicked() {
                                self.xfer.prompt = None;
                                self.xfer.close_when_done = true;
                                self.cancel_transfer();
                            }
                            if ui.button("Keep working").clicked() {
                                self.xfer.prompt = None;
                            }
                        });
                    }
                }
            });
    }

    // ---- Live parameter tuning ----
    //
    // While the Live toggle is on and a device is present, coefficient edits stream to the running
    // DSP's param RAM immediately — no full re-download. Called once per frame from `update`:
    //   1. compile a fresh candidate (compile is cheap for these small graphs);
    //   2. if it changed (program+params hash differs) → mark it pending + start the debounce clock;
    //   3. once the debounce elapses and no push is in flight → push:
    //        • first push of a session (or after a device drop / topology change) → full download;
    //        • otherwise → write ONLY the param words that differ vs what's on the device.
    // The USB work runs on a worker thread (`live_job` channel) so the UI never blocks; a change
    // arriving mid-push just re-arms the debounce and pushes again when the current push finishes.

    /// A cheap content signature of a compiled program: the opcodes + the encoded param values. Two
    /// compiles with the same signature are byte-identical on the device, so no push is needed.
    pub(crate) fn live_signature(prog: &compile::CompiledProgram) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        prog.program.hash(&mut h);
        // params are (u16, Q5_23); hash the 5.23 bytes so float NaN/-0 don't misbehave.
        for (addr, v) in &prog.params {
            addr.hash(&mut h);
            v.to_be_bytes().hash(&mut h);
        }
        h.finish()
    }

    /// Poll the in-flight live push (call each frame). On success, adopt the pushed program as the
    /// new device baseline for future diffs. On error, surface it once. Returns true while a push
    /// is in flight.
    pub(crate) fn poll_live_job(&mut self) -> bool {
        let got = self.live_job.as_ref().map(|rx| rx.try_recv());
        match got {
            None => false,
            Some(Err(std::sync::mpsc::TryRecvError::Empty)) => true, // still pushing
            Some(Ok(res)) => {
                match res {
                    Ok(pushed) => {
                        self.device_ok();
                        if pushed.full.is_some() {
                            self.live_core = Some(self.hw.core_control() as u16);
                        }
                        self.live_pushed = Some(pushed.prog);
                        self.live_link = pushed.link;
                        // These node IDs are now the ones running in RAM.
                        self.on_device = self.live_ids.iter().copied().collect();
                        self.set_status(match pushed.full {
                            Some(why) => format!("Live: pushed ({why})."),
                            None => "Live: pushed.".into(),
                        });
                    }
                    Err(e) => {
                        self.device_failed(&e);
                        self.set_status(format!("Live push failed: {e}"));
                    }
                }
                self.live_job = None;
                false
            }
            Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                // A push may have died mid-write: forget the baseline so the next push is a full
                // download rather than a diff against device contents we can no longer vouch for.
                self.live_job = None;
                self.live_pushed = None;
                self.set_status("Live push failed: the device worker stopped unexpectedly.");
                false
            }
        }
    }

    /// One live-tuning step. No-op unless Live is on, a device is Present, and no EXPLICIT flash
    /// (Download/EEPROM) is running (those own the bus and set their own baseline).
    pub(crate) fn live_tick(&mut self, ctx: &egui::Context) {
        // Always drain any in-flight push (even if Live was just toggled off / the device dropped),
        // so the channel is freed and the baseline updated.
        let pushing = self.poll_live_job();

        // Gate: Live on + device present + not doing an explicit full flash.
        if !self.live || !self.device_available() || self.flash.is_some() {
            // If the device went away, forget the on-device baseline so the next Live push is a full
            // download rather than a stale param-diff.
            if !self.device_available() {
                self.live_pushed = None;
                self.live_pending = None;
                self.live_dirty_since = None;
            }
            return;
        }

        // Compile a candidate and see whether it changed since we last looked.
        match self.compile_program() {
            Ok(cand) => {
                // Topology guard: Live only ever runs against the EXACT program a Download loaded.
                // Any structural change (add/remove/rewire a node) makes the layout differ from the
                // baseline → disconnect Live. The user must Download the new program before Live can
                // resume (streaming param diffs against a mismatched layout would corrupt RAM).
                let layout_ok = self.live_pushed.as_ref().is_some_and(|p| cand.same_layout(p));
                if !layout_ok {
                    self.live = false;
                    self.live_pending = None;
                    self.live_dirty_since = None;
                    self.set_status(
                        "Live disabled — topology changed. Download (live) the new \
                                   program, then re-enable Live.",
                    );
                    return;
                }
                let sig = Self::live_signature(&cand);
                if sig != self.live_sig {
                    self.live_sig = sig;
                    self.live_pending = Some(cand);
                    self.live_dirty_since = Some(std::time::Instant::now());
                }
            }
            Err(e) => {
                // The graph no longer compiles (e.g. a node was unwired mid-edit) — can't stream a
                // broken program. Disconnect Live; a fix + Download is required to resume.
                self.live = false;
                self.live_pending = None;
                self.live_dirty_since = None;
                self.set_status(format!("Live disabled — compile error: {e}. Fix + Download to resume."));
                return;
            }
        }

        // Fire a push once the debounce has elapsed and nothing is in flight.
        if !pushing {
            if let Some(since) = self.live_dirty_since {
                if since.elapsed() >= LIVE_DEBOUNCE {
                    if let Some(cand) = self.live_pending.take() {
                        self.live_dirty_since = None;
                        self.spawn_live_push(cand);
                    }
                } else {
                    // Not yet — keep the UI ticking so the debounce fires without further input.
                    ctx.request_repaint_after(LIVE_DEBOUNCE);
                }
            }
        }
    }

    /// Spawn the worker that pushes `cand` to the device: a full download if the layout changed vs
    /// what's on the device (topology edit) or there's no baseline yet, else a param-diff write.
    pub(crate) fn spawn_live_push(&mut self, cand: compile::CompiledProgram) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.live_job = Some(rx);
        // Capture the node set being pushed now; adopted into `on_device` when the push succeeds.
        self.live_ids = self.nodes.iter().map(|n| n.id).collect();
        let hw = self.hw.clone();
        let conn = self.connection.clone();
        let dev = self.dev.clone();
        let baseline = self.live_pushed.clone();
        let baseline_link = self.live_link;
        let core = self.live_core.unwrap_or(self.hw.core_control() as u16);
        let safeload = self.live_safeload;
        // Decide + message BEFORE moving into the thread so the status reads immediately.
        let full = match &baseline {
            Some(prev) => !cand.same_layout(prev),
            None => true,
        };
        self.set_status(if full {
            "Live: topology changed — full download…".into()
        } else {
            let n = baseline.as_ref().map(|p| cand.param_diff(p).len()).unwrap_or(0);
            format!("Live: sending {n} changed value(s)…")
        });
        std::thread::spawn(move || {
            // Lock + reuse the ONE shared USBi handle so the push never races a flash or a meter
            // read for the device (opening/claiming from two threads at once fails).
            let res = with_device(&dev, &conn, |d| {
                // A re-opened link may have reset the DSP (a network bridge reloading its stored
                // image): the baseline no longer describes it.
                let same_link = d.link_id() == baseline_link;
                let full = match &baseline {
                    Some(prev) if cand.same_layout(prev) && same_link => {
                        // Coefficients-only change → param-RAM diff, through the safeload
                        // registers unless the user chose direct writes: one transfer per batch,
                        // and no filter's coefficients split across two (see `safeload::Groups`).
                        // The core-control value is the one the download set.
                        let diff = cand.param_diff(prev);
                        if safeload {
                            d.safeload_param_words(&cand.safeload_batches(&diff), core)?;
                        } else {
                            d.write_param_words(&diff)?;
                        }
                        None
                    }
                    other => {
                        // First push / topology change / new link → full live download (stops
                        // core, loads RAM + registers, restarts).
                        d.download_live_with(&cand, &hw)?;
                        Some(match other {
                            Some(prev) if cand.same_layout(prev) => {
                                "the connection was re-opened, so the design was downloaded again"
                            }
                            _ => "full download",
                        })
                    }
                };
                Ok(LivePushed { prog: cand.clone(), link: d.link_id(), full })
            });
            let _ = tx.send(res.map_err(|e| format!("{e}")));
        });
    }

    // ---- Live readback / meters ----
    //
    // While the Meters toggle is on and a device is Present, a background thread polls the current
    // program's `readback_points` (limiter ratio/active, ReadBackAlg output — all param-RAM slots
    // that the control port can read on the 1701) at ~25 Hz, decodes each 5.23 word, and posts the
    // values over a channel. The UI stores them per (cell,pin) and draws small meter widgets. The
    // poll thread locks the SAME shared USBi handle as live-tuning + flashing (`with_device`), so a
    // read never races a write for the device. Gated on Present + Meters on; paused during a flash.

    /// A cheap signature of the readback tap LAYOUT (addresses + kinds, in order) — so we only swap
    /// the poll thread's tap list when the taps actually change, not on every coefficient edit.
    pub(crate) fn meter_layout_signature(pts: &[compile::ReadbackPoint]) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for p in pts {
            p.cell_id.hash(&mut h);
            p.pin.hash(&mut h);
            p.addr.hash(&mut h);
            (p.kind as u8).hash(&mut h);
        }
        h.finish()
    }

    /// One meters step, called each frame from `update` (after the top bar so `dev_present` is
    /// fresh). Manages the poll thread's lifecycle, keeps its tap list in sync with the current
    /// program, and drains readings into `meter_vals`.
    pub(crate) fn meters_tick(&mut self, ctx: &egui::Context) {
        let active = self.meters && self.meters_readable() && self.device_available() && self.flash.is_none();

        // Tear the thread down when meters are off / device gone / a full flash owns the bus.
        if !active {
            if let Some((_, stop)) = self.meter_job.take() {
                stop.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            self.meter_vals.clear();
            self.meter_kinds.clear();
            return;
        }

        // Topology guard (mirrors Live): meters read fixed readback addresses that only match the
        // RUNNING program. If the current graph no longer matches the loaded baseline — a topology
        // edit or a compile error — disconnect meters; a Download is needed to resume.
        let fresh = match self.compile_program() {
            Ok(prog) if self.live_pushed.as_ref().is_some_and(|p| prog.same_layout(p)) => Some(prog),
            _ => None,
        };
        let Some(prog) = fresh else {
            self.meters = false;
            if let Some((_, stop)) = self.meter_job.take() {
                stop.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            self.meter_vals.clear();
            self.meter_kinds.clear();
            self.set_status(
                "Meters disabled — topology changed. Download the new program, then \
                             re-enable Meters.",
            );
            return;
        };

        // Keep the poll thread's tap list current: recompute the readback points and, if their
        // LAYOUT changed, swap the shared list (cheap; compile is sub-ms).
        {
            let pts = prog.readback_points().to_vec();
            let sig = Self::meter_layout_signature(&pts);
            if sig != self.meter_layout_sig {
                self.meter_layout_sig = sig;
                // Record how each tap renders (keyed by cell_id + output-pin ordinal) for the UI.
                self.meter_kinds = pts.iter().map(|p| ((p.cell_id, p.pin), p.kind)).collect();
                *self.meter_points.lock().unwrap_or_else(|e| e.into_inner()) = pts;
                // Drop stale readings whose tap disappeared.
                self.meter_vals.clear();
            }
        }

        // Spawn the poll thread once (per active session).
        if self.meter_job.is_none() {
            let (tx, rx) = std::sync::mpsc::channel();
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            self.meter_job = Some((rx, stop.clone()));
            let dev = self.dev.clone();
            let points = self.meter_points.clone();
            let conn = self.connection.clone();
            let ctx2 = ctx.clone();
            std::thread::spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    // Snapshot the current taps (addresses + identity) under a short lock.
                    let taps: Vec<((u32, u16), u16)> = {
                        let g = points.lock().unwrap_or_else(|e| e.into_inner());
                        g.iter().map(|p| ((p.cell_id, p.pin), p.addr)).collect()
                    };
                    if !taps.is_empty() {
                        let addrs: Vec<u16> = taps.iter().map(|&(_, a)| a).collect();
                        let res = with_device(&dev, &conn, |d| d.read_words(&addrs));
                        match res {
                            Ok(words) => {
                                let vals: Vec<((u32, u16), f64)> = taps
                                    .iter()
                                    .zip(words)
                                    .map(|(&(key, _), w)| (key, compile::CompiledProgram::decode_readback(w)))
                                    .collect();
                                if tx.send(MeterMsg::Values(vals)).is_err() {
                                    break;
                                }
                            }
                            Err(e) => {
                                // Report once; on error the handle is dropped by with_device, so the
                                // next iteration re-opens. Sleep a beat longer to avoid error spam.
                                if tx.send(MeterMsg::Error(format!("{e}"))).is_err() {
                                    break;
                                }
                                std::thread::sleep(METER_INTERVAL * 4);
                            }
                        }
                        ctx2.request_repaint();
                    }
                    std::thread::sleep(METER_INTERVAL);
                }
            });
        }

        // Drain readings the thread posted.
        let msgs: Vec<MeterMsg> =
            self.meter_job.as_ref().map(|(rx, _)| rx.try_iter().collect()).unwrap_or_default();
        let mut err: Option<String> = None;
        for m in msgs {
            match m {
                MeterMsg::Values(vals) => {
                    self.device_ok();
                    for (key, v) in vals {
                        self.meter_vals.insert(key, v);
                    }
                }
                MeterMsg::Error(e) => err = Some(e),
            }
        }
        // Surface at most one meter error per frame, and only if a value drain didn't succeed.
        if let Some(e) = err {
            if self.meter_vals.is_empty() {
                self.set_status(format!("Meters: read failed: {e}"));
            }
        }
    }

    /// A cheap structural (topology) signature of the current graph: node kinds + their structural
    /// params (repeat / EQ band count / crossover presence / raw params) + wiring. Changes iff the
    /// compiled PROGRAM image could change — used to avoid recompiling every frame just to re-check
    /// the device match. (Coefficient VALUE edits don't change this; they don't change the program.)
    pub(crate) fn graph_topo_sig(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for n in &self.nodes {
            match &n.kind {
                Kind::In { .. } => 0u8.hash(&mut h),
                Kind::Out { digout } => {
                    1u8.hash(&mut h);
                    digout.hash(&mut h);
                }
                Kind::Cell(name) => {
                    2u8.hash(&mut h);
                    name.hash(&mut h);
                }
                // sub-diagram structure emits no code (the flattened wiring is hashed below)
                Kind::Group | Kind::PortIn { .. } | Kind::PortOut { .. } => continue,
            }
            n.repeat.hash(&mut h);
            n.xover.is_some().hash(&mut h);
            n.eq.is_some().hash(&mut h);
            n.fo.is_some().hash(&mut h);
            if let Some(m) = &n.mbeq {
                m.bands.len().hash(&mut h);
            }
            for p in &n.params {
                p.to_bits().hash(&mut h);
            }
        }
        self.flat_wires().hash(&mut h);
        h.finish()
    }

    /// Read back the DSP's program RAM once per connection and, when it matches the current graph,
    /// adopt it as the Live baseline (so Live is available without a re-download) and mark the nodes
    /// as on-device. Non-blocking: the read runs on a worker; the match is recomputed only when the
    /// graph topology changes (see [`Self::graph_topo_sig`]).
    pub(crate) fn probe_device(&mut self, ctx: &egui::Context, present: bool) {
        // 1. Spawn the read-back worker once per connection.
        let busy = self.flash.is_some() || self.live_job.is_some();
        if present && !self.probe_done && self.probe_job.is_none() && !busy {
            let (tx, rx) = std::sync::mpsc::channel();
            self.probe_job = Some(rx);
            let dev = self.dev.clone();
            let conn = self.connection.clone();
            let c = ctx.clone();
            std::thread::spawn(move || {
                let res = with_device(&dev, &conn, |d| {
                    let program = d.read_program_words(1024)?;
                    // The coefficients the DSP runs may not be the document's (it may have booted
                    // an image with other settings): Live diffs need the real ones.
                    let params = d.read_param_words(1024).ok();
                    Ok(ProbeResult { program, params, link: d.link_id() })
                });
                let _ = tx.send(res.map_err(|e| match e {
                    // No board answering is its own message, not a read-back limitation.
                    DeviceError::Usbi(sigma100::usbi::UsbiError::Nack { .. }) => e.to_string(),
                    // Program read-back is unverified on clones — note it once, don't retry.
                    _ => format!(
                        "Couldn't read the DSP program (clone may not support program read-back): \
                         {e}. Download (live) to be sure of what's running."
                    ),
                }));
                c.request_repaint();
            });
        }

        // 2. Drain the worker's result.
        let got = self.probe_job.as_ref().map(|rx| rx.try_recv());
        match got {
            Some(Ok(res)) => {
                self.probe_job = None;
                self.probe_done = true;
                self.probe_topo_sig = 0; // force a match check next
                match res {
                    Ok(r) => {
                        self.dev_program = Some(r.program);
                        self.dev_params = r.params;
                        self.dev_link = r.link;
                        self.device_ok();
                    }
                    Err(e) => {
                        self.dev_program = None;
                        self.dev_params = None;
                        self.set_status(e);
                    }
                }
            }
            Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                self.probe_job = None;
                self.set_status("Couldn't read the DSP program: the device worker stopped unexpectedly.");
            }
            _ => {}
        }

        // 3. When we have a read-back, re-check (only on topology change) whether the current graph
        //    is the one running on the device. If so, adopt it as the baseline + mark nodes live.
        if self.dev_program.is_some() {
            let sig = self.graph_topo_sig();
            if sig != self.probe_topo_sig {
                self.probe_topo_sig = sig;
                let devprog = self.dev_program.clone().unwrap();
                if let Ok(cand) = self.compile_program() {
                    if cand.matches_device_program(&devprog) {
                        // The DSP is already running exactly this graph.
                        self.on_device = self.nodes.iter().map(|n| n.id).collect();
                        if self.live_pushed.is_none() {
                            match &self.dev_params {
                                // Its coefficients are whatever it booted with: diff against
                                // those, so the first push writes every value that differs.
                                Some(params) => {
                                    let base = cand.with_param_words(params);
                                    self.live_sig = Self::live_signature(&base);
                                    self.live_pushed = Some(base);
                                    self.live_link = self.dev_link;
                                    self.live_core = None;
                                    self.set_status(
                                        "Device is already running this program — Live available \
                                         (no re-download needed).",
                                    );
                                }
                                None => self.set_status(
                                    "Device is running this program, but its parameters couldn't be \
                                     read back: Download (live) before going Live.",
                                ),
                            }
                        }
                    }
                }
            }
        }
    }

    /// Colour + label for the top-bar device indicator. For the USBi it is driven by the background
    /// hotplug watcher (event-based; no polling); a TCP board is reported from the last connection
    /// attempt. Also opens/releases the shared handle as Live/Meters need it.
    pub(crate) fn device_indicator(&mut self, ctx: &egui::Context) -> (Color32, String) {
        use sigma100::usbi::{Backend, Presence};
        let usbi = matches!(self.connection, Connection::Usbi(_));
        // Spawn the hotplug watcher once (now that we have a Context to wake the UI with).
        if self.dev_watch.is_none() {
            let c = ctx.clone();
            self.dev_watch = Some(sigma100::usbi::watch(sigma100::usbi::UsbiConfig::default(), move || {
                c.request_repaint()
            }));
        }
        // Drain any presence changes the watcher pushed (collect first to avoid a borrow clash). They
        // only affect the session while the USBi is the selected connection.
        let updates: Vec<Presence> =
            self.dev_watch.as_ref().map(|rx| rx.try_iter().collect()).unwrap_or_default();
        for p in updates {
            self.dev_present = p;
            self.usbi_driver = None; // plugged / unplugged: re-read the bound driver
            if usbi && !matches!(p, Presence::Present { .. }) {
                self.forget_device_session();
            }
        }

        // Connection lifecycle: hold the device open exactly while Live or Meters is active (and the
        // device is available) or a device job is running; release it otherwise so other apps can
        // use it. "connected" (green) = the shared handle is currently open.
        let present = self.device_available();
        {
            let want = present && (self.live || self.meters);
            let busy = self.flash.is_some()
                || self.live_job.is_some()
                || self.meter_job.is_some()
                || self.probe_job.is_some();
            let mut open_err: Option<String> = None;
            // try_lock (non-blocking): a background read-back holds the shared handle for the whole
            // burst; we must never block the UI thread waiting for it — just skip this frame's
            // bookkeeping if the device is busy under a worker.
            if let Ok(mut guard) = self.dev.try_lock() {
                if want && guard.is_none() {
                    match self.connection.open() {
                        Ok(d) => *guard = Some(d),
                        Err(e) => {
                            open_err = Some(format!("{}: {e}", self.connection.label()));
                            // Nothing to stream to: stop Live/Meters rather than retrying every frame.
                            self.live = false;
                            self.meters = false;
                        }
                    }
                } else if !want && !busy && guard.is_some() {
                    *guard = None; // nothing needs the device → disconnect
                }
                let was = self.dev_comms_ok;
                self.dev_comms_ok = guard.is_some();
                if self.dev_comms_ok && !was {
                    self.dev_error = None;
                    self.dev_reached = true;
                }
            }
            if let Some(e) = open_err {
                self.dev_error = Some(e.clone());
                self.set_status(e);
            }
        }

        // One-shot program-RAM read-back per connection: identify whether the DSP is already running
        // the current graph so Live can be offered without a re-download. Runs on a worker (the read
        // is a multi-chunk burst) that opens the shared handle itself via with_device. Over TCP it
        // only runs once a connection has been made, so an unreachable board isn't dialled at startup.
        self.probe_device(ctx, present && (usbi || self.dev_comms_ok));

        let name = self.connection.label();
        if let Some(job) = &self.flash {
            return (Color32::from_rgb(90, 170, 255), format!("{}…", job.op)); // BUSY — transfer (blue)
        }
        // Live-streaming: keep the connected-green but tag it "live" (● while a push is on the wire).
        let live_tag = match (self.live && present, self.live_job.is_some()) {
            (true, true) => " · live ●",
            (true, false) => " · live",
            _ => "",
        };
        let green = Color32::from_rgb(90, 210, 110);
        let amber = Color32::from_rgb(230, 200, 60);
        if !usbi {
            return if self.dev_comms_ok {
                (green, format!("{name}: connected{live_tag}"))
            } else if self.dev_error.is_some() {
                (Color32::from_rgb(230, 110, 90), format!("{name}: unreachable"))
            } else if self.dev_reached {
                (amber, format!("{name}: ready"))
            } else {
                (Color32::from_gray(150), format!("{name}: not connected"))
            };
        }
        match self.dev_present {
            Presence::Present { vid, pid, backend } if self.dev_comms_ok => {
                (green, format!("{}: connected {vid:04x}:{pid:04x}{live_tag}", usbi_name(backend)))
            }
            Presence::Present { vid, pid, backend } => {
                (amber, format!("{}: available {vid:04x}:{pid:04x}{live_tag}", usbi_name(backend)))
            }
            // CyUSB.sys loads the firmware of a bootloader-state USBi itself.
            Presence::Bootloader { backend: Backend::CyUsb, .. } => {
                (amber, format!("{}: loading firmware…", usbi_name(Backend::CyUsb)))
            }
            Presence::Bootloader { vid, pid, backend } => (
                Color32::from_rgb(230, 150, 60),
                format!("{}: bootloader {vid:04x}:{pid:04x} (needs firmware)", usbi_name(backend)),
            ),
            Presence::Absent => (Color32::from_gray(120), "USBi: not found".into()),
        }
    }

    /// The device went away or the connection setting changed: drop the shared handle and every
    /// piece of state that described what is running on it.
    pub(crate) fn forget_device_session(&mut self) {
        self.dev_comms_ok = false;
        self.dev_reached = false;
        *self.dev.lock().unwrap_or_else(|e| e.into_inner()) = None;
        // RAM state is unknown → nothing is "live" until the next download, and Live must not
        // resume without a fresh Download (clear the baseline too).
        self.on_device.clear();
        self.live_pushed = None;
        self.live = false;
        self.meters = false;
        // Re-probe (read back program RAM) on the next connection.
        self.dev_program = None;
        self.dev_params = None;
        self.probe_done = false;
        self.probe_topo_sig = 0;
    }

    /// The Device menu: connection setting.
    pub(crate) fn device_menu(&mut self, ui: &mut egui::Ui) {
        if ui.button("Connection…").clicked() {
            let tcp = matches!(self.connection, Connection::Tcp(_));
            // Pre-fill the network fields from the current or last-used TCP board.
            let last = match &self.connection {
                Connection::Tcp(c) => Some(c.clone()),
                Connection::Usbi(_) | Connection::Sim(_) => load_last_tcp(),
            };
            let eeprom = EepromSetup::of(&self.connection);
            self.conn_form = match last {
                Some(c) => ConnForm {
                    tcp,
                    host: c.host,
                    port: c.port,
                    extended: c.framing == Framing::Extended,
                    server_safeload: c.server_safeload,
                    eeprom,
                },
                None => ConnForm { eeprom, ..ConnForm::default() },
            };
            self.conn_open = true;
            ui.close();
        }
        if ui
            .button("Hardware Configuration…")
            .on_hover_text(
                "ADAU1701 control-register setup (sample rate, serial format, core run/stop, raw \
                 0x0800–0x0827 registers) folded into every download / EEPROM image.",
            )
            .clicked()
        {
            self.hw_open = true;
            ui.close();
        }
        ui.separator();
        let mut sim = self.simulation.enabled;
        if ui
            .checkbox(&mut sim, "Simulation (no board)")
            .on_hover_text(
                "Run the design on the built-in ADAU1701 simulator instead of a board, and hear it: \
                 audio files, test signals or the system input go in, the outputs play on the system \
                 output, record to WAV or show on a scope. Download, Live and Meters work as with a \
                 board.",
            )
            .changed()
        {
            self.set_simulation(sim);
            ui.close();
        }
        if ui.add_enabled(self.simulation.enabled, egui::Button::new("Simulation Panel…")).clicked() {
            self.simulation.panel().open = true;
            ui.close();
        }
        if cfg!(windows) {
            ui.menu_button("USBi Driver", |ui| self.usbi_driver_menu(ui));
        }
        ui.separator();
        let mut safeload = self.live_safeload;
        if ui
            .checkbox(&mut safeload, "Glitch-free live tuning (safeload)")
            .on_hover_text(
                "Live tuning updates a block's values together within one audio sample, so a filter \
                 never runs half-updated. Turn off to write each value directly (e.g. if a programmer \
                 clone misbehaves): a filter then runs briefly with some new and some old values, \
                 which can click or, for big changes, burst loudly.",
            )
            .changed()
        {
            self.set_live_safeload(safeload);
        }
    }

    /// The USBi line of the Connection window ("Found: USBi (SigmaStudio driver) 0456:7031"), and on
    /// Windows a driver hint when the USBi was seen but couldn't be opened: what to do depends on
    /// what is bound and whether SigmaStudio's driver is installed ([`usb_driver::open_hint`]).
    fn usbi_status_lines(&mut self) -> (String, Option<String>) {
        use sigma100::usbi::{Backend, Presence, WINDOWS_DRIVER_HINT};
        let line = match self.dev_present {
            Presence::Present { vid, pid, backend } => {
                format!("Found: {} {vid:04x}:{pid:04x}", usbi_name(backend))
            }
            Presence::Bootloader { backend: Backend::CyUsb, .. } => {
                format!("Found: {}, loading firmware…", usbi_name(Backend::CyUsb))
            }
            Presence::Bootloader { vid, pid, backend } => {
                format!("Found: {} bootloader {vid:04x}:{pid:04x} (needs firmware)", usbi_name(backend))
            }
            Presence::Absent => "No USBi found.".into(),
        };
        let cyusb = matches!(self.dev_present, Presence::Present { backend: Backend::CyUsb, .. });
        let failed = self.dev_error.as_deref().is_some_and(|e| e.contains(WINDOWS_DRIVER_HINT));
        let hint = (cfg!(windows) && !cyusb && failed).then(|| {
            usb_driver::open_hint(&self.usbi_driver_status()).unwrap_or_else(|| WINDOWS_DRIVER_HINT.into())
        });
        (line, hint)
    }

    /// What's bound to the USBi and whether SigmaStudio's driver is installed (Windows). Reading it
    /// walks the driver store, so it's cached for a few seconds.
    fn usbi_driver_status(&mut self) -> usb_driver::Status {
        if self.usbi_driver.as_ref().is_none_or(|(t, _)| t.elapsed().as_secs() >= 3) {
            self.usbi_driver = Some((std::time::Instant::now(), usb_driver::status()));
        }
        self.usbi_driver.as_ref().map(|(_, st)| st.clone()).unwrap_or_default()
    }

    /// Device ▸ USBi Driver (Windows only): which driver the USBi uses, and switching it between
    /// WinUSB and SigmaStudio's own driver. With SigmaStudio's driver bound nothing needs switching:
    /// adau-editor uses it directly (CyUSB.sys). See [`usb_driver`].
    fn usbi_driver_menu(&mut self, ui: &mut egui::Ui) {
        if self.usbi_driver_job.is_some() {
            ui.label("Switching the USBi driver…");
            return;
        }
        let st = self.usbi_driver_status();
        let plugged = !st.devices.is_empty();
        match st.devices.as_slice() {
            [] => ui.label("No USBi plugged in."),
            [d] => ui.label(format!("Now: {}", d.label())),
            ds => ui.label(format!(
                "Now: {}",
                ds.iter().map(usb_driver::Bound::label).collect::<Vec<_>>().join(", ")
            )),
        };
        let all_winusb = plugged && st.devices.iter().all(usb_driver::Bound::is_winusb);
        let all_vendor = plugged && st.devices.iter().all(usb_driver::Bound::is_vendor);
        if all_vendor {
            ui.weak("adau-editor uses SigmaStudio's driver directly: no switch needed.");
        }
        // Something other than SigmaStudio's driver is bound (WinUSB, or none at all).
        let not_vendor = st.devices.iter().any(|d| !d.is_vendor());
        let busy = self.flash.is_some() || self.live_job.is_some() || self.meter_job.is_some();
        ui.separator();
        let winusb_tip = if st.vendor.is_some() {
            "Not needed while SigmaStudio's driver is bound: adau-editor already uses it directly, and \
             SigmaStudio keeps working. Bind Windows' own WinUSB driver only as a fallback; SigmaStudio \
             then can't use the USBi until you switch back. Needs administrator rights (Windows asks). \
             Applies to the USB port the USBi is plugged into."
        } else {
            "SigmaStudio's driver isn't installed: bind Windows' own WinUSB driver to the USBi so \
             adau-editor can open it. Needs administrator rights (Windows asks). Applies to the USB \
             port the USBi is plugged into."
        };
        let winusb = ui
            .add_enabled(plugged && !all_winusb && !busy, egui::Button::new("Use WinUSB"))
            .on_hover_text(winusb_tip);
        let vendor_tip = match &st.vendor {
            Some(v) => format!(
                "Bind SigmaStudio's driver ({v}) to the USBi again: SigmaStudio and adau-editor can both \
                 use it (one at a time). Needs administrator rights (Windows asks)."
            ),
            None if plugged => "SigmaStudio's USBi driver isn't installed on this PC.".into(),
            None => "Plug in the USBi first.".into(),
        };
        let vendor = ui
            .add_enabled(
                plugged && not_vendor && st.vendor.is_some() && !busy,
                egui::Button::new("Use SigmaStudio's driver"),
            )
            .on_hover_text(vendor_tip);
        let target = if winusb.clicked() {
            Some(usb_driver::Target::WinUsb)
        } else if vendor.clicked() {
            Some(usb_driver::Target::Vendor)
        } else {
            None
        };
        if let Some(target) = target {
            // Release the dongle first: Windows restarts the device to change its driver.
            self.forget_device_session();
            let (tx, rx) = std::sync::mpsc::channel();
            let ctx = ui.ctx().clone();
            std::thread::spawn(move || {
                let _ = tx.send(usb_driver::switch_elevated(target));
                ctx.request_repaint();
            });
            self.usbi_driver_job = Some(rx);
            self.set_status("Switching the USBi driver (confirm the administrator prompt)…");
            ui.close();
        }
    }

    /// Collect the result of an elevated USBi driver switch (call each frame).
    fn poll_usbi_driver(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.usbi_driver_job else { return };
        match rx.try_recv() {
            Ok(res) => {
                self.usbi_driver_job = None;
                self.usbi_driver = None;
                self.forget_device_session();
                match res {
                    Ok(m) => self.set_status(m),
                    Err(e) => self.set_status(format!("USBi driver: {e}")),
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(200))
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.usbi_driver_job = None,
        }
    }

    /// The Device ▸ Connection window: USBi, or a SigmaTCP board (host, port, framing).
    pub(crate) fn connection_window(&mut self, ctx: &egui::Context) {
        if !self.conn_open {
            return;
        }
        let busy = self.flash.is_some() || self.live_job.is_some();
        let (usbi_line, driver_hint) = self.usbi_status_lines();
        let mut open = true;
        let mut apply = false;
        egui::Window::new("Connection")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .pivot(egui::Align2::CENTER_TOP)
            .default_pos(ctx.content_rect().center_top() + egui::vec2(0.0, 60.0))
            .show(ctx, |ui| {
                let f = &mut self.conn_form;
                ui.radio_value(&mut f.tcp, false, "USBi (USB programmer)");
                ui.indent("usbi_status", |ui| {
                    ui.label(egui::RichText::new(&usbi_line).weak().small());
                    if let Some(h) = driver_hint {
                        ui.label(egui::RichText::new(h).small().color(Color32::from_rgb(230, 200, 60)));
                    }
                });
                ui.radio_value(&mut f.tcp, true, "Network (SigmaStudio TCP/IP, e.g. a Wi-Fi bridge)");
                ui.add_enabled_ui(f.tcp, |ui| {
                    egui::Grid::new("conn_grid").num_columns(2).show(ui, |ui| {
                        ui.label("Host");
                        ui.add(
                            egui::TextEdit::singleline(&mut f.host).hint_text("192.168.1.50 or dsp.local"),
                        );
                        ui.end_row();
                        ui.label("Port");
                        ui.add(
                            egui::DragValue::new(&mut f.port).update_while_editing(false).range(1..=65535),
                        );
                        ui.end_row();
                        ui.label("Framing");
                        egui::ComboBox::from_id_salt("conn_framing")
                        .selected_text(if f.extended { "Extended (14-byte)" } else { "Classic (ADAU1701)" })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut f.extended, false, "Classic (ADAU1701)").on_hover_text(
                                "SigmaStudio's ADAU1701 TCP/IP driver: 10-byte write / 8-byte read headers.",
                            );
                            ui.selectable_value(&mut f.extended, true, "Extended (14-byte)").on_hover_text(
                                "SigmaStudio's ADAU145x TCP/IP driver and HiFiBerry's SigmaTCP server: \
                                 14-byte headers with 32-bit lengths.",
                            );
                        });
                        ui.end_row();
                    });
                    ui.checkbox(&mut f.server_safeload, "Board performs safeload").on_hover_text(
                        "Send glitch-free live updates as writes flagged \"safeload\" and let the board do \
                         the safeload, as SigmaStudio's TCP/IP drivers do. Off: the editor writes the \
                         DSP's safeload registers itself, which works with any server that forwards \
                         writes.",
                    );
                    ui.label(
                        egui::RichText::new(
                            "Write EEPROM sends the self-boot image to the EEPROM address (0xA0); a bridge \
                         can store it and load the DSP at power-up. See the user guide.",
                        )
                        .weak()
                        .small(),
                    );
                });
                ui.separator();
                ui.label("Self-boot EEPROM (see the part number printed on the chip)");
                egui::Grid::new("conn_eeprom").num_columns(2).show(ui, |ui| {
                    let ee = &mut f.eeprom;
                    ui.label("Size").on_hover_text(
                        "Capacity of the board's self-boot EEPROM. Write EEPROM refuses an image that \
                         doesn't fit instead of wrapping around and overwriting its start. The ADAU1701 \
                         boards we know use a 24C64 (8 KB) or bigger. Choosing a size sets the usual \
                         page size and address width for it.",
                    );
                    let label = EEPROM_SIZES
                        .iter()
                        .find(|(b, _)| *b == ee.size)
                        .map(|(_, l)| l.to_string())
                        .unwrap_or_else(|| format!("{} bytes", ee.size));
                    egui::ComboBox::from_id_salt("conn_eeprom_size").selected_text(label).show_ui(ui, |ui| {
                        for &(bytes, l) in EEPROM_SIZES {
                            if ui.selectable_label(ee.size == bytes, l).clicked() && ee.size != bytes {
                                *ee = EepromSetup::for_size(bytes);
                            }
                        }
                    });
                    ui.end_row();
                    ui.label("Page size").on_hover_text(
                        "The most bytes the chip takes in one write, from its datasheet (24C64 parts \
                         use 32 or 64 depending on the maker). Too big corrupts the image; smaller \
                         always works, only slower: 16 suits any 24Cxx from 2 KB up.",
                    );
                    egui::ComboBox::from_id_salt("conn_eeprom_page")
                        .selected_text(format!("{} bytes", ee.page))
                        .show_ui(ui, |ui| {
                            for &p in EEPROM_PAGES {
                                ui.selectable_value(&mut ee.page, p, format!("{p} bytes"));
                            }
                        });
                    ui.end_row();
                    ui.label("Address").on_hover_text(
                        "Internal-address width: 1 byte for 24C01..24C16 (2 KB and smaller), 2 bytes \
                         for 24C32 and bigger.",
                    );
                    ui.add_enabled_ui(!f.tcp, |ui| {
                        egui::ComboBox::from_id_salt("conn_eeprom_addr")
                            .selected_text(format!(
                                "{} byte{}",
                                ee.addr_bytes,
                                if ee.addr_bytes == 1 { "" } else { "s" }
                            ))
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut ee.addr_bytes, 1, "1 byte");
                                ui.selectable_value(&mut ee.addr_bytes, 2, "2 bytes");
                            })
                    })
                    .response
                    .on_disabled_hover_text("Over the network the bridge sends the address itself.");
                    ui.end_row();
                });
                if !f.tcp && f.eeprom.addr_bytes == 1 && f.eeprom.size > 2048 {
                    ui.label(
                        egui::RichText::new("A 1-byte address reaches 2 KB at most.")
                            .small()
                            .color(Color32::from_rgb(230, 200, 60)),
                    );
                }
                let valid = !f.tcp || !f.host.trim().is_empty();
                let resp = ui.add_enabled(valid && !busy, egui::Button::new("Apply"));
                if busy {
                    resp.on_disabled_hover_text("Wait for the current transfer to finish.");
                } else if resp.clicked() {
                    apply = true;
                }
            });
        if apply {
            let f = &self.conn_form;
            let conn = if f.tcp {
                let framing = if f.extended { Framing::Extended } else { Framing::Classic };
                let mut c = f.eeprom.tcp(TcpConfig::new(f.host.trim(), f.port, framing));
                c.server_safeload = f.server_safeload;
                Connection::Tcp(c)
            } else {
                Connection::Usbi(f.eeprom.usbi(sigma100::usbi::UsbiConfig::default()))
            };
            if conn != self.connection {
                self.forget_device_session();
                self.connection = conn;
                self.dev_error = None;
                self.save_connection();
            }
            self.set_status(format!("Connection: {}.", self.connection.label()));
            open = false;
        }
        self.conn_open = open;
    }

    // ---- Device controls — pinned to the right; status fills the gap ----
    // Poll the background flash job + presence, and derive the colour-coded indicator.
    pub(crate) fn device_controls(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let busy = self.poll_flash();
        self.poll_usbi_driver(ctx);
        let (dev_col, dev_label) = self.device_indicator(ctx);
        if busy {
            ctx.request_repaint();
        } // keep polling the worker while it runs
        self.eeprom_arm_tick(ctx);
        self.transfer_prompt_window(ctx);
        let running = self.flash.as_ref().map(|j| (j.kind, j.fraction()));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // Two-step EEPROM: the first click arms (turns red), the second flashes; it disarms
            // after 5 s or on any edit. While a transfer runs its own button becomes Cancel and the
            // other one is disabled.
            if running.map(|r| r.0) == Some(TransferKind::Eeprom) {
                if ui.button("Cancel").on_hover_text("Stop writing the EEPROM (asks first).").clicked() {
                    self.request_cancel();
                }
            } else {
                let ee_label = if self.xfer.armed.is_some() { "Confirm EEPROM ⚠" } else { "Write EEPROM" };
                let ee = ui.add_enabled(!busy, egui::Button::new(ee_label)).on_hover_text(
                    "Write the compiled program to the board's self-boot EEPROM (persistent). \
                     Click twice to confirm. Tip: Download (live) first to check it works.",
                );
                if ee.clicked() {
                    if self.xfer.armed.is_some() {
                        self.write_eeprom();
                    } else {
                        self.xfer.armed = Some((std::time::Instant::now(), self.doc_sig()));
                        self.set_status(
                            "Write EEPROM armed — click again within 5 s to overwrite the board's \
                             self-boot EEPROM (persistent).",
                        );
                    }
                }
            }
            if running.map(|r| r.0) == Some(TransferKind::Download) {
                if ui.button("Cancel").on_hover_text("Stop the download at the next block.").clicked() {
                    self.request_cancel();
                }
            } else if ui
                .add_enabled(!busy, egui::Button::new("Download (live)"))
                .on_hover_text("Load the program and parameters into the DSP's RAM and run it.")
                .clicked()
            {
                self.xfer.armed = None;
                self.download_live();
            }
            if let Some((_, fraction)) = running {
                ui.add(
                    egui::ProgressBar::new(fraction)
                        .desired_width(110.0)
                        .text(format!("{:.0} %", fraction * 100.0)),
                );
            }
            if let Some(w) = &self.xfer.warning {
                ui.label(egui::RichText::new("⚠ EEPROM incomplete").color(Color32::from_rgb(230, 110, 90)))
                    .on_hover_text(w.as_str());
            }
            // Live toggle: when on + a device is present, coefficient edits stream to the
            // running DSP immediately (param-diff push; topology edits fall back to a full
            // download). Only meaningful with a device present; disabled while an explicit
            // flash runs. Shown as a highlighted toggle button.
            let present = self.device_available();
            // State dot (a monochrome glyph from the bundled emoji font, coloured here): red only while
            // Live is actually on.
            let dot = if self.live { Color32::from_rgb(225, 70, 60) } else { ui.visuals().weak_text_color() };
            let mut live_label = egui::text::LayoutJob::default();
            live_label.append("🔴 ", 0.0, egui::TextFormat { color: dot, ..Default::default() });
            live_label.append(
                "Live",
                0.0,
                egui::TextFormat { color: ui.visuals().text_color(), ..Default::default() },
            );
            let live_resp = ui
                .add_enabled(present && !busy, egui::Button::selectable(self.live, live_label))
                .on_hover_text(if present {
                    "Live tuning: send your edits to the running DSP as you make them. \
                 Requires the current design to be Downloaded; adding, removing or rewiring a \
                 block disconnects Live until you Download again."
                } else {
                    "Live tuning (connect a USBi + ADAU1701 to enable): sends your edits to \
                 the running DSP."
                });
            if live_resp.clicked() {
                if self.live {
                    self.live = false;
                    self.set_status("Live tuning OFF.");
                } else {
                    // Enabling is allowed ONLY when the current graph is byte-layout-identical
                    // to what a Download last loaded — Live never changes topology itself.
                    match self.device_program_match() {
                        Ok(_) => {
                            self.live = true;
                            // Seed the signature from the DEVICE baseline (not the current
                            // candidate) so any coeff edits made while Live was off are
                            // detected and pushed on the first tick.
                            self.live_sig = self.live_pushed.as_ref().map(Self::live_signature).unwrap_or(0);
                            self.live_dirty_since = None;
                            self.set_status("Live tuning ON — edits go straight to the DSP.");
                        }
                        Err(GateFail::NotLoaded) => {
                            self.set_status(
                                "Press Download (live) first — this program isn't \
                                           loaded on the device yet.",
                            );
                        }
                        Err(GateFail::Compile(e)) => {
                            self.set_status(format!("Can't go Live — compile error: {e}"))
                        }
                    }
                }
            }
            // Meters toggle: when on + a device is present, poll the program's readback
            // points (limiter ratio/active, ReadBackAlg) and show live values on nodes /
            // in the limiter editor.
            let readable = self.meters_readable();
            let meters_resp = ui
                .add_enabled(present && !busy && readable, egui::Button::selectable(self.meters, "📊 Meters"))
                .on_hover_text(if !readable {
                    "Live meters work in Simulation only for now: a board's control port can't read \
                 the data memory the meters show."
                } else if present {
                    "Live meters: show values read from the running DSP (limiter ratio / active, \
                 Readback cells), about 25 times a second. Needs the current design Downloaded; \
                 adding, removing or rewiring a block disconnects it."
                } else {
                    "Live meters (connect a USBi + ADAU1701 to enable): show values read from \
                 the running DSP."
                });
            if meters_resp.clicked() {
                if self.meters {
                    self.meters = false;
                    self.meter_layout_sig = 0;
                    self.set_status("Meters OFF.");
                } else {
                    // Meters read specific readback addresses that only match the RUNNING
                    // program — same gate as Live: the current graph must be what's loaded.
                    match self.device_program_match() {
                        Ok(_) => {
                            self.meters = true;
                            self.meter_layout_sig = 0; // force a tap-list refresh next tick
                            self.set_status("Meters ON.");
                        }
                        Err(GateFail::NotLoaded) => {
                            self.set_status(
                                "Press Download (live) first — meters need the \
                                           running program to match this graph.",
                            );
                        }
                        Err(GateFail::Compile(e)) => {
                            self.set_status(format!("Can't enable meters — compile error: {e}"))
                        }
                    }
                }
            }
            // colour-coded state dot + label (grey=absent, amber=available, green=connected,
            // blue=busy/live transfer)
            ui.label(egui::RichText::new(dev_label).color(dev_col));
            let (dot, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
            ui.painter().circle_filled(dot.center(), 5.0, dev_col);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn test_app(tag: &str) -> App {
        let cfg = std::env::temp_dir().join(format!("adau-editor-test-device-{tag}-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &cfg);
        let mut app = App::new_demo();
        // A configured TCP board counts as available; the mock below stands in for it.
        app.connection = Connection::Tcp(TcpConfig::new("127.0.0.1", 1, Framing::Classic));
        app
    }

    /// A board whose transfers take `steps` steps of a few ms, reporting progress and honouring
    /// cancel between steps; they fail at step `fail_at` (a link error) when set.
    struct SlowBoard {
        steps: usize,
        fail_at: Option<usize>,
        pushes: Arc<AtomicUsize>,
    }

    impl SlowBoard {
        fn run(&self, t: &Transfer) -> Result<(), DeviceError> {
            for i in 0..self.steps {
                if t.cancelled() {
                    return Err(DeviceError::Cancelled);
                }
                if self.fail_at == Some(i) {
                    return Err(DeviceError::Invalid("link lost".into()));
                }
                std::thread::sleep(Duration::from_millis(5));
                t.report(i + 1, self.steps);
            }
            Ok(())
        }
    }

    impl Device for SlowBoard {
        fn download_live_tracked(
            &self,
            _: &compile::CompiledProgram,
            _: &HardwareConfig,
            t: &Transfer,
        ) -> Result<(), DeviceError> {
            self.run(t)
        }
        fn write_eeprom_tracked(
            &self,
            _: &compile::CompiledProgram,
            _: &HardwareConfig,
            t: &Transfer,
        ) -> Result<bool, DeviceError> {
            self.run(t).map(|_| true)
        }
        fn write_param_words(&self, _: &[(u16, [u8; 4])]) -> Result<(), DeviceError> {
            self.pushes.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
        fn write_register(&self, _: u16, _: &[u8]) -> Result<(), DeviceError> {
            self.pushes.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
        fn read_words(&self, a: &[u16]) -> Result<Vec<[u8; 4]>, DeviceError> {
            Ok(vec![[0; 4]; a.len()])
        }
        fn read_program_words(&self, n: usize) -> Result<Vec<[u8; 5]>, DeviceError> {
            Ok(vec![[0; 5]; n])
        }
        fn read_param_words(&self, n: usize) -> Result<Vec<[u8; 4]>, DeviceError> {
            Ok(vec![[0; 4]; n])
        }
    }

    fn attach(app: &mut App, steps: usize, fail_at: Option<usize>) -> Arc<AtomicUsize> {
        let pushes = Arc::new(AtomicUsize::new(0));
        *app.dev.lock().unwrap() = Some(Box::new(SlowBoard { steps, fail_at, pushes: pushes.clone() }));
        pushes
    }

    /// A board that records what reaches it, on link `link` (changed by a test to mimic a
    /// re-opened connection), whose RAM reads back as `program` / `params` (`None` = unreadable).
    struct LinkBoard {
        link: Arc<std::sync::atomic::AtomicU64>,
        log: Arc<Mutex<Vec<String>>>,
        program: Vec<[u8; 5]>,
        params: Option<Vec<[u8; 4]>>,
    }

    impl Device for LinkBoard {
        fn download_live_tracked(
            &self,
            _: &compile::CompiledProgram,
            _: &HardwareConfig,
            _: &Transfer,
        ) -> Result<(), DeviceError> {
            self.log.lock().unwrap().push("download".into());
            Ok(())
        }
        fn write_eeprom_tracked(
            &self,
            _: &compile::CompiledProgram,
            _: &HardwareConfig,
            _: &Transfer,
        ) -> Result<bool, DeviceError> {
            Ok(true)
        }
        fn write_param_words(&self, w: &[(u16, [u8; 4])]) -> Result<(), DeviceError> {
            self.log.lock().unwrap().push(format!("write {}", w.len()));
            Ok(())
        }
        fn write_register(&self, _: u16, _: &[u8]) -> Result<(), DeviceError> {
            Ok(())
        }
        fn safeload_param_words(
            &self,
            batches: &[sigma100::safeload::Batch],
            _: u16,
        ) -> Result<(), DeviceError> {
            let sizes: Vec<String> = batches.iter().map(|b| b.len().to_string()).collect();
            self.log.lock().unwrap().push(format!("safeload {}", sizes.join(",")));
            Ok(())
        }
        fn read_words(&self, a: &[u16]) -> Result<Vec<[u8; 4]>, DeviceError> {
            Ok(vec![[0; 4]; a.len()])
        }
        fn read_program_words(&self, n: usize) -> Result<Vec<[u8; 5]>, DeviceError> {
            let mut p = self.program.clone();
            p.resize(n, [0; 5]);
            Ok(p)
        }
        fn read_param_words(&self, n: usize) -> Result<Vec<[u8; 4]>, DeviceError> {
            let mut p = self.params.clone().ok_or_else(|| DeviceError::Invalid("no param read".into()))?;
            p.resize(n, [0; 4]);
            Ok(p)
        }
        fn link_id(&self) -> u64 {
            self.link.load(Ordering::Relaxed)
        }
    }

    /// Attach a [`LinkBoard`] on link 1 running `prog`'s program with all-zero parameters.
    fn attach_link_board(
        app: &mut App,
        prog: &compile::CompiledProgram,
        params: bool,
    ) -> (Arc<std::sync::atomic::AtomicU64>, Arc<Mutex<Vec<String>>>) {
        let link = Arc::new(std::sync::atomic::AtomicU64::new(1));
        let log = Arc::new(Mutex::new(Vec::new()));
        *app.dev.lock().unwrap() = Some(Box::new(LinkBoard {
            link: link.clone(),
            log: log.clone(),
            program: prog.program_words_5b(),
            params: params.then(|| vec![[0; 4]; 1024]),
        }));
        (link, log)
    }

    fn finish_push(app: &mut App) {
        let t0 = Instant::now();
        while app.poll_live_job() {
            assert!(t0.elapsed() < Duration::from_secs(10), "push never finished");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// A Live push sends filter-aware safeload batches; once the link has been re-opened (the
    /// board may have been reset), it downloads the whole design instead of a diff.
    #[test]
    fn live_push_keeps_filters_whole_and_redownloads_after_a_reconnect() {
        let mut app = test_app("live-link");
        let cand = app.compile_program().unwrap();
        let (link, log) = attach_link_board(&mut app, &cand, true);
        // The baseline holds zeros: every non-zero coefficient differs (the EQ's five among them).
        app.live_pushed = Some(cand.with_param_words(&[[0; 4]; 1024]));
        app.live_link = 1;
        app.spawn_live_push(cand.clone());
        finish_push(&mut app);
        let groups = sigma100::safeload::Groups::from_program(&cand.program);
        let diff = cand.param_diff(app.live_pushed.as_ref().unwrap());
        assert!(diff.is_empty(), "the pushed program is the new baseline");
        let sent = log.lock().unwrap().clone();
        assert_eq!(sent.len(), 1);
        let want = cand.safeload_batches(&cand.param_diff(&cand.with_param_words(&[[0; 4]; 1024])));
        let sizes: Vec<String> = want.iter().map(|b| b.len().to_string()).collect();
        assert_eq!(sent[0], format!("safeload {}", sizes.join(",")));
        // Each changed filter's words are in one transfer.
        let changed = cand.param_diff(&cand.with_param_words(&[[0; 4]; 1024]));
        for &(a, _) in &changed {
            let Some(g) = groups.group(a) else { continue };
            let batch = want.iter().position(|b| b.iter().any(|w| w.0 == a)).unwrap();
            for &(o, _) in changed.iter().filter(|w| groups.group(w.0) == Some(g)) {
                assert!(want[batch].iter().any(|w| w.0 == o), "{a} and {o} split");
            }
        }

        // The connection is re-opened: a change is now a full download, and the new link is kept.
        link.store(2, Ordering::Relaxed);
        app.live_pushed = Some(cand.with_param_words(&[[0; 4]; 1024]));
        app.spawn_live_push(cand.clone());
        finish_push(&mut app);
        assert_eq!(log.lock().unwrap().last().map(String::as_str), Some("download"));
        assert!(app.status.contains("re-opened"), "{}", app.status);
        assert_eq!(app.live_link, 2);
    }

    /// A board already running the design is adopted with the coefficients it reports, not the
    /// document's; without a parameter read-back it isn't adopted at all.
    #[test]
    fn a_running_program_is_adopted_with_the_boards_own_parameters() {
        let ctx = egui::Context::default();
        for readable in [true, false] {
            let mut app = test_app("live-adopt");
            let cand = app.compile_program().unwrap();
            let (_, _) = attach_link_board(&mut app, &cand, readable);
            let t0 = Instant::now();
            while !app.probe_done || app.probe_job.is_some() {
                app.probe_device(&ctx, true);
                assert!(t0.elapsed() < Duration::from_secs(10), "probe never finished");
                std::thread::sleep(Duration::from_millis(2));
            }
            app.probe_device(&ctx, true); // the match check
            if readable {
                let base = app.live_pushed.as_ref().expect("adopted");
                assert!(base.param_words().iter().all(|(_, w)| *w == [0; 4]), "the board's zeros");
                assert!(!cand.param_diff(base).is_empty(), "so the first push writes the design's values");
                assert_eq!(app.live_link, 1);
            } else {
                assert!(app.live_pushed.is_none());
                assert!(app.status.contains("couldn't be read back"), "{}", app.status);
            }
        }
    }

    /// Poll until the transfer finishes (bounded).
    fn finish(app: &mut App) {
        let t0 = Instant::now();
        while app.poll_flash() {
            assert!(t0.elapsed() < Duration::from_secs(10), "transfer never finished");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn wait_started(app: &App) {
        let t0 = Instant::now();
        while app.flash.as_ref().is_some_and(|j| j.done.load(Ordering::Relaxed) == 0) {
            assert!(t0.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn download_reports_progress_and_cancels_with_the_dsp_stopped() {
        let mut app = test_app("dl-cancel");
        attach(&mut app, 400, None);
        app.download_live();
        assert_eq!(app.flash.as_ref().map(|j| j.kind), Some(TransferKind::Download));
        wait_started(&app);
        assert!(app.flash.as_ref().unwrap().fraction() > 0.0);
        app.request_cancel(); // a download stops without asking
        assert!(app.xfer.prompt.is_none());
        finish(&mut app);
        assert!(app.status.contains("Download cancelled — DSP stopped; download again"), "{}", app.status);
        assert!(app.live_pushed.is_none() && app.on_device.is_empty(), "nothing is known to run");
        // A complete download adopts the program again.
        app.download_live();
        finish(&mut app);
        assert!(app.live_pushed.is_some(), "{}", app.status);
    }

    #[test]
    fn download_cancel_says_what_the_dsp_is_doing() {
        // Without the register blocks the image doesn't stop the core first.
        let mut app = test_app("dl-cancel-running");
        attach(&mut app, 400, None);
        app.hw.emit_registers = false;
        app.download_live();
        wait_started(&app);
        app.request_cancel();
        finish(&mut app);
        assert!(app.status.contains("still running on partly overwritten RAM"), "{}", app.status);
        assert!(app.live_pushed.is_none() && app.on_device.is_empty());

        // Cancelled before the first block: the previous program is untouched.
        let mut app = test_app("dl-cancel-early");
        attach(&mut app, 400, None);
        app.download_live();
        finish(&mut app);
        let before = app.live_pushed.clone().expect("downloaded");
        let dev = app.dev.clone();
        let guard = dev.lock().unwrap(); // the worker waits for the device
        app.download_live();
        app.request_cancel();
        drop(guard);
        finish(&mut app);
        assert!(app.status.contains("before anything was written"), "{}", app.status);
        assert!(app.live_pushed.is_some_and(|p| p.same_layout(&before)), "still the Live baseline");
    }

    #[test]
    fn eeprom_cancel_asks_first_and_leaves_a_lasting_warning() {
        let mut app = test_app("ee-cancel");
        attach(&mut app, 400, None);
        app.write_eeprom();
        wait_started(&app);
        app.request_cancel();
        assert_eq!(app.xfer.prompt, Some(TransferPrompt::StopEeprom), "asks before stopping");
        assert!(!app.flash.as_ref().unwrap().cancel.load(Ordering::Relaxed), "not stopped yet");
        app.cancel_transfer(); // [Stop]
        finish(&mut app);
        assert!(app.status.contains("partially written"), "{}", app.status);
        assert_eq!(app.xfer.warning.as_deref(), Some(EEPROM_PARTIAL));
        assert!(app.xfer.prompt.is_none());
        // The warning outlives other status messages and goes only with a successful write.
        attach(&mut app, 3, None);
        app.set_status("something else");
        app.download_live();
        finish(&mut app);
        assert!(app.xfer.warning.is_some(), "a download doesn't clear it");
        app.write_eeprom();
        finish(&mut app);
        assert!(app.xfer.warning.is_none(), "{}", app.status);
    }

    #[test]
    fn eeprom_failure_partway_warns_but_a_failure_before_writing_does_not() {
        let mut app = test_app("ee-fail");
        attach(&mut app, 50, Some(10));
        app.write_eeprom();
        finish(&mut app);
        assert!(app.status.starts_with("EEPROM write failed: link lost"), "{}", app.status);
        assert!(app.status.contains("partially written"), "{}", app.status);
        assert!(app.xfer.warning.is_some());
        app.xfer.warning = None;
        attach(&mut app, 50, Some(0)); // fails before the first byte
        app.write_eeprom();
        finish(&mut app);
        assert!(app.xfer.warning.is_none(), "{}", app.status);
    }

    #[test]
    fn closing_during_a_transfer_waits_then_closes() {
        let mut app = test_app("close");
        attach(&mut app, 200, None);
        app.write_eeprom();
        assert!(app.transfer_blocks_close(), "close refused while writing");
        assert_eq!(app.xfer.prompt, Some(TransferPrompt::Close));
        // [Close when finished]
        app.xfer.prompt = None;
        app.xfer.close_when_done = true;
        assert!(app.transfer_blocks_close(), "still refused, without asking again");
        assert!(app.xfer.prompt.is_none());
        assert!(!app.quit_requested);
        finish(&mut app);
        assert!(app.quit_requested, "closes once the write is done");
        assert!(!app.transfer_blocks_close());
        assert!(app.xfer.warning.is_none(), "it completed");
    }

    #[test]
    fn close_when_finished_stays_open_after_a_failure() {
        let mut app = test_app("close-fail");
        attach(&mut app, 50, Some(10));
        app.write_eeprom();
        assert!(app.transfer_blocks_close());
        // [Close when finished]
        app.xfer.prompt = None;
        app.xfer.close_when_done = true;
        finish(&mut app);
        assert!(!app.quit_requested, "the failure stays on screen");
        assert!(app.status.starts_with("EEPROM write failed: link lost"), "{}", app.status);
        assert!(app.status.contains("stayed open"), "{}", app.status);
        assert_eq!(app.xfer.warning.as_deref(), Some(EEPROM_PARTIAL));
        assert!(!app.xfer.close_when_done, "a later transfer doesn't close the window");
    }

    #[test]
    fn stop_and_close_cancels_then_closes() {
        let mut app = test_app("stop-close");
        attach(&mut app, 400, None);
        app.write_eeprom();
        wait_started(&app);
        assert!(app.transfer_blocks_close());
        // [Stop and close]
        app.xfer.prompt = None;
        app.xfer.close_when_done = true;
        app.cancel_transfer();
        finish(&mut app);
        assert!(app.quit_requested);
        assert!(app.xfer.warning.is_some(), "stopped partway");
    }

    #[test]
    fn armed_eeprom_disarms_after_timeout_and_on_edit() {
        let ctx = egui::Context::default();
        let mut app = test_app("arm");
        app.xfer.armed = Some((Instant::now(), app.doc_sig()));
        app.eeprom_arm_tick(&ctx);
        assert!(app.xfer.armed.is_some(), "still armed right away");
        app.xfer.armed = Some((Instant::now() - EEPROM_ARM_TIMEOUT, app.doc_sig()));
        app.eeprom_arm_tick(&ctx);
        assert!(app.xfer.armed.is_none(), "timed out");
        app.xfer.armed = Some((Instant::now(), app.doc_sig()));
        app.nodes[1].pos.x += 10.0; // any document edit
        app.eeprom_arm_tick(&ctx);
        assert!(app.xfer.armed.is_none(), "an edit disarms");
    }

    #[test]
    fn no_live_pushes_or_monitor_reads_while_writing_the_eeprom() {
        let ctx = egui::Context::default();
        let mut app = test_app("live");
        attach(&mut app, 3, None);
        app.download_live();
        finish(&mut app);
        let baseline = app.live_pushed.clone().expect("downloaded");
        app.live = true;
        app.live_sig = 0; // pretend a coefficient changed
        let pushes = attach(&mut app, 400, None);
        app.write_eeprom();
        for _ in 0..5 {
            app.live_tick(&ctx);
            std::thread::sleep(LIVE_DEBOUNCE);
        }
        assert!(app.live_job.is_none(), "no live push during the EEPROM write");
        assert_eq!(pushes.load(Ordering::Relaxed), 0);
        app.monitor_read_once(ReadAction::Refresh);
        assert!(app.mon_read_job.is_none(), "monitor reads wait for the transfer");
        app.cancel_transfer();
        finish(&mut app);
        assert!(app.live_pushed.is_some_and(|p| p.same_layout(&baseline)), "the RAM baseline is untouched");
    }
}
