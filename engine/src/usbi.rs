//! Flashing the ADAU1701 over the Analog Devices **USBi** programmer (and clones), in pure Rust.
//!
//! The USBi is a Cypress FX2-based USB→(I2C/SPI) bridge. Once it has enumerated at its runtime
//! VID/PID `0x0456:0x7031` it is driven entirely by USB **control transfers** on EP0 (no bulk):
//!
//!   * `0xB2` **WriteRegister** — control OUT, `bmRequestType 0x40` (host→device, Vendor, Device).
//!     Data phase = `[reg_hi, reg_lo, <payload…>]` — a 16-bit ADAU1701 control-port register
//!     (BIG-ENDIAN) followed by the bytes to write starting there (the DSP auto-increments per
//!     word). Over I2C the target device address byte is prepended (see [`UsbiConfig`]).
//!   * `0xB3` **ReadRegister** — control OUT, data = `[reg_hi, reg_lo]` (selects the register to
//!     read next).
//!   * `0xB4` **ReadRegisterResponse** — control IN, `bmRequestType 0xC0`, `wLength = N` → returns
//!     N bytes read from that register.
//!   * `0xB5`/`0xB6` (181/182) — single-byte I2C status, read on control IN after 0xB2/0xB3 /
//!     0xB4 respectively: `0x01` = the target acknowledged, `3` = nothing answered (MEASURED on a
//!     USBi with and without a board). A NACKed write or read-select fails fast with
//!     [`UsbiError::Nack`], over every transport.
//!
//! ## Transport framing (VERIFIED via USB capture of SigmaStudio + a real USBi)
//!
//! A `usbmon` capture of SigmaStudio driving an I2C USBi into an ADAU1701 board pinned
//! the exact framing (both a live DSP download and an EEPROM write):
//!   * `0xB2` WriteRegister: control-OUT, `wValue` = the target **7-bit** I2C address, `wIndex` =
//!     `0x0100` (constant), data phase = `[reg_hi, reg_lo, data…]` (the address is NOT in the data).
//!     The DSP control port is `0x34`; the boot EEPROM is `0x50` (= `0xA0 >> 1`).
//!   * After EVERY write, a `0xB5` single-byte ack read (`wValue` = address, `wIndex` = 0, 1 byte).
//!   * EEPROM writes use a 2-byte big-endian internal address, 64-byte pages, and ≤62 data bytes per
//!     transfer (64-byte data phase − 2 address bytes) — a full page is written as 62 + 2.
//!
//! The on-wire byte layout lives in ONE place, [`build_write_payload`]/[`build_eeprom_payload`].
//! [`UsbiConfig::include_i2c_addr`] (default `false`, matching the capture) can prepend the address
//! byte in-band instead, for the Kezii SPI-style single-device clone.
//!
//! ## Transports
//!
//! The protocol only needs EP0 vendor requests (the private `Ep0` trait). They go through
//! [`nusb`] everywhere; on Windows, through Cypress CyUSB.sys ([`crate::cyusb`], the driver
//! SigmaStudio installs) first when it has the device, then nusb (WinUSB). [`Presence`] and
//! [`Usbi::backend`] say which one is in use.
//!
//! USB calls cannot be exercised in CI here; the byte-layout helpers are unit-tested instead.

use crate::compile::CompiledProgram;
use crate::device::Transfer;
use crate::download;
use nusb::MaybeFuture; // brings `.wait()` (blocking) into scope for nusb's MaybeFuture returns
use std::time::Duration;

/// USBi programmer connection + target configuration.
///
/// Defaults target an I2C USBi clone → ADAU1701 board. `include_i2c_addr = false` reproduces
/// the Kezii SPI framing (no device-address byte) for a single-device SPI USBi.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbiConfig {
    /// USB vendor id (ADI USBi runtime = `0x0456`). Configurable for clones.
    pub vid: u16,
    /// USB product id (ADI USBi runtime = `0x7031`). Configurable for clones.
    pub pid: u16,
    /// I2C device address of the ADAU1701 control port (default `0x34`). Live download targets this.
    pub i2c_addr_dsp: u8,
    /// I2C device address of the external self-boot EEPROM (default `0xA0`, a 24LCxx). EEPROM
    /// writes target this.
    pub i2c_addr_eeprom: u8,
    /// Prepend the target I2C device-address byte to each control-port payload (I2C USBi). Set
    /// `false` for a single-device SPI USBi (Kezii reference framing: `[reg_hi, reg_lo, data…]`).
    pub include_i2c_addr: bool,
    /// EEPROM internal-address width in bytes (24LC16 = 1, 24LC32/64/128/256 = 2). Default 2.
    /// With 1, bits 8..10 of the address select the 256-byte block through the I2C address's low
    /// bits (24C04..24C16). [`Self::with_eeprom_size`] sets it from the capacity.
    pub eeprom_addr_bytes: u8,
    /// EEPROM page size in bytes for chunked writes (24LCxx: 16 to 128). Default 64.
    pub eeprom_page_size: usize,
    /// Delay after each EEPROM page write to allow the internal write cycle to finish (24LCxx
    /// tWR ≈ 5 ms). Default 6 ms.
    pub eeprom_write_delay: Duration,
    /// Control-transfer timeout. Default 1 s.
    pub timeout: Duration,
    /// EEPROM capacity in bytes; a larger self-boot image is refused before anything is written
    /// (the address would wrap and overwrite the start). Default 8192 (24C64, 64 kbit).
    pub eeprom_size: usize,
}

/// Default self-boot EEPROM capacity: 8 KB (a 24C64 / 24LC64, 64 kbit).
pub const DEFAULT_EEPROM_SIZE: usize = 8192;

impl Default for UsbiConfig {
    fn default() -> Self {
        UsbiConfig {
            vid: 0x0456,
            pid: 0x7031,
            i2c_addr_dsp: 0x34,
            // 7-bit I2C address (goes in wValue), like the DSP's 0x34. Confirmed by capture: the
            // The boot EEPROM is 0x50 (= 0xA0 >> 1), NOT the 8-bit 0xA0.
            i2c_addr_eeprom: 0x50,
            // The genuine FX2 USBi (and the Kezii rp2040 reimpl that "works with SigmaStudio the
            // same way") take the WriteRegister payload as just [reg_hi, reg_lo, data] — SigmaStudio
            // does NOT prepend the DSP's I2C address; the USBi firmware handles it. So default OFF.
            // (Set true only if a USB capture of your unit shows a leading device-address byte.)
            include_i2c_addr: false,
            eeprom_addr_bytes: 2,
            eeprom_page_size: 64,
            eeprom_write_delay: Duration::from_millis(6),
            timeout: Duration::from_secs(1),
            eeprom_size: DEFAULT_EEPROM_SIZE,
        }
    }
}

impl UsbiConfig {
    /// Set the EEPROM capacity and the address width and page size of a 24Cxx chip that size
    /// ([`download::eeprom_geometry`]).
    pub fn with_eeprom_size(mut self, size: usize) -> Self {
        (self.eeprom_addr_bytes, self.eeprom_page_size) = download::eeprom_geometry(size);
        self.eeprom_size = size;
        self
    }
}

/// Errors from opening or driving the USBi.
#[derive(Debug)]
pub enum UsbiError {
    /// No device with the configured VID/PID was found.
    NotFound { vid: u16, pid: u16 },
    /// The device is in a Cypress bootloader / raw-FX2 state that needs a firmware download we do
    /// not implement (`0x04b4:0x8613` raw Cypress, or `0x0456:0x7030` USBi bootloader).
    Bootloader { vid: u16, pid: u16, backend: Backend },
    /// Access denied — almost always a missing udev rule on Linux (on Windows: no usable
    /// driver). Carries a hint.
    Permission(String),
    /// A read-back verification mismatch (address, expected, got).
    Verify { address: u32, expected: Vec<u8>, got: Vec<u8> },
    /// A control payload exceeded a safe transfer size (should not happen; internal guard).
    PayloadTooLarge(usize),
    /// The I2C target did not acknowledge: the USBi answered the `0xB5` ack read with `status`
    /// instead of `0x01` (a dongle with nothing on its bus answers `3`). Board unplugged / unpowered,
    /// or wrong I2C address.
    Nack { addr: u8, status: u8 },
    /// Any underlying USB / transfer error.
    Usb(String),
    /// The transfer was cancelled (between blocks / pages).
    Cancelled,
    /// The self-boot image doesn't fit the configured EEPROM; nothing was written.
    TooLarge { len: usize, capacity: usize },
    /// The EEPROM read back differently from what was written, first at byte `offset`.
    EepromMismatch { offset: usize, expected: u8, got: Option<u8> },
}

impl std::fmt::Display for UsbiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UsbiError::NotFound { vid, pid } => {
                write!(f, "USBi not found (looked for {vid:04x}:{pid:04x}). Is it plugged in?")
            }
            UsbiError::Bootloader { vid, pid, backend: Backend::CyUsb } => write!(
                f,
                "the USBi ({vid:04x}:{pid:04x}) is still loading its firmware (SigmaStudio's driver \
                 does this); it re-appears as 0456:7031 within a few seconds. If it stays like this, \
                 plug it in once with SigmaStudio running."
            ),
            UsbiError::Bootloader { vid, pid, backend: Backend::Nusb } => write!(
                f,
                "device {vid:04x}:{pid:04x} is in a Cypress bootloader state — FX2 firmware download \
                 is not implemented. Load the USBi firmware (e.g. via SigmaStudio / fxload) so it \
                 re-enumerates as 0456:7031, then retry."
            ),
            UsbiError::Permission(hint) => write!(f, "USB permission denied. {hint}"),
            UsbiError::Verify { address, expected, got } => write!(
                f,
                "read-back mismatch at {address:#08x}: wrote {} bytes, read back differs \
                 (expected {:02x?}…, got {:02x?}…)",
                expected.len(),
                &expected[..expected.len().min(8)],
                &got[..got.len().min(8)]
            ),
            UsbiError::PayloadTooLarge(n) => write!(f, "control payload too large ({n} bytes)"),
            UsbiError::Nack { addr, status } => write!(
                f,
                "USBi works, but no I2C device answered at {addr:#04x} (status {status}). Is the \
                 board connected and powered, and is the I2C address right?"
            ),
            UsbiError::Usb(e) => write!(f, "USB error: {e}"),
            UsbiError::Cancelled => write!(f, "cancelled"),
            UsbiError::TooLarge { len, capacity } => {
                f.write_str(&download::check_eeprom_capacity(*len, *capacity).unwrap_err())
            }
            UsbiError::EepromMismatch { offset, expected, got } => {
                f.write_str(&download::eeprom_mismatch_message(*offset, *expected, *got))
            }
        }
    }
}

impl std::error::Error for UsbiError {}

/// Vendor request codes.
const REQ_WRITE_REGISTER: u8 = 0xB2; // 178
const REQ_READ_REGISTER: u8 = 0xB3; // 179 — set register to read
const REQ_READ_RESPONSE: u8 = 0xB4; // 180 — read the response bytes
const REQ_ACK_AFTER_READREG: u8 = 0xB5; // 181 — ack read on control IN after 0xB3
const REQ_ACK_AFTER_RESPONSE: u8 = 0xB6; // 182 — ack read on control IN after 0xB4

/// Constant `wIndex` SigmaStudio sends on every WriteRegister/ReadRegister (confirmed by capture).
const WINDEX_WRITE: u16 = 0x0100;

/// Bytes per EEPROM read-back transfer (a conservative control-IN size).
const EEPROM_READ_CHUNK: usize = 32;

/// Max data-phase size for a single control transfer. EP0 is small; chunk well under the reference's
/// 1 KiB so no single transfer's data phase is oversized. We further chunk on word boundaries.
const MAX_CHUNK: usize = 1024;

/// Build the `0xB2`/`0xB3` control-port payload byte-for-byte. **This is the ONE place the on-wire
/// framing lives** — adjust it here after a real USB capture (see module docs).
///
/// Layout: `[i2c_addr]? , reg_hi, reg_lo, data…` — the target I2C device address byte is prepended
/// iff `cfg.include_i2c_addr`; `reg` is the 16-bit control-port register in BIG-ENDIAN; `data` is
/// the payload written starting at `reg` (empty for the `0xB3` read-select path).
pub fn build_write_payload(cfg: &UsbiConfig, target_addr: u8, reg: u16, data: &[u8]) -> Vec<u8> {
    let mut p = Vec::with_capacity(3 + data.len());
    if cfg.include_i2c_addr {
        p.push(target_addr);
    }
    p.push((reg >> 8) as u8);
    p.push(reg as u8);
    p.extend_from_slice(data);
    p
}

/// Word size (bytes) of a control-port register, so a burst can advance `reg` by whole words:
/// param RAM words are 4 bytes (addresses `< 0x0400`), program RAM words are 5 bytes
/// (`0x0400..0x0800`); everything else (registers) is treated as 1 byte.
fn word_size(reg: u16) -> usize {
    if (reg as u32) < download::addr::PROGRAM_RAM {
        4
    } else if (reg as u32) < download::addr::REGISTERS {
        5
    } else {
        1
    }
}

/// Which host driver stack reaches the USBi.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Backend {
    /// [`nusb`]: usbfs on Linux, IOKit on macOS, WinUSB on Windows.
    #[default]
    Nusb,
    /// Windows only: Cypress CyUSB.sys, the driver SigmaStudio installs ([`crate::cyusb`]).
    CyUsb,
}

impl Backend {
    /// The driver, for status text: "SigmaStudio driver" or "WinUSB" on Windows; `None` where
    /// there is only one USB stack to pick from.
    pub fn driver_label(self) -> Option<&'static str> {
        match self {
            Backend::CyUsb => Some("SigmaStudio driver"),
            Backend::Nusb if cfg!(windows) => Some("WinUSB"),
            Backend::Nusb => None,
        }
    }
}

/// Raw EP0 vendor requests to the device (`bmRequestType` 0x40 / 0xC0): the only thing the USBi
/// protocol needs from a USB stack. Implemented over nusb (every OS) and CyUSB.sys (Windows).
pub(crate) trait Ep0: Send {
    /// Control OUT with `data` as the data phase.
    fn control_out(
        &self,
        request: u8,
        value: u16,
        index: u16,
        data: &[u8],
        timeout: Duration,
    ) -> Result<(), UsbiError>;
    /// Control IN asking for `len` bytes; returns what the device sent.
    fn control_in(
        &self,
        request: u8,
        value: u16,
        index: u16,
        len: u16,
        timeout: Duration,
    ) -> Result<Vec<u8>, UsbiError>;
}

/// The nusb transport: an opened device with interface 0 claimed.
struct NusbEp0(nusb::Interface);

impl Ep0 for NusbEp0 {
    fn control_out(
        &self,
        request: u8,
        value: u16,
        index: u16,
        data: &[u8],
        timeout: Duration,
    ) -> Result<(), UsbiError> {
        self.0
            .control_out(
                nusb::transfer::ControlOut {
                    control_type: nusb::transfer::ControlType::Vendor,
                    recipient: nusb::transfer::Recipient::Device,
                    request,
                    value,
                    index,
                    data,
                },
                timeout,
            )
            .wait()
            .map_err(|e| UsbiError::Usb(e.to_string()))
    }

    fn control_in(
        &self,
        request: u8,
        value: u16,
        index: u16,
        len: u16,
        timeout: Duration,
    ) -> Result<Vec<u8>, UsbiError> {
        self.0
            .control_in(
                nusb::transfer::ControlIn {
                    control_type: nusb::transfer::ControlType::Vendor,
                    recipient: nusb::transfer::Recipient::Device,
                    request,
                    value,
                    index,
                    length: len,
                },
                timeout,
            )
            .wait()
            .map_err(|e| UsbiError::Usb(e.to_string()))
    }
}

/// An opened USBi.
pub struct Usbi {
    ep0: Box<dyn Ep0>,
    backend: Backend,
    cfg: UsbiConfig,
}

/// Map a nusb open/claim error into a rich [`UsbiError`], detecting the permission case.
fn map_usb_err<E: std::fmt::Display>(e: E) -> UsbiError {
    let s = e.to_string();
    let low = s.to_lowercase();
    if low.contains("permission") || low.contains("access") || low.contains("denied") {
        UsbiError::Permission(permission_hint())
    } else if cfg!(windows) {
        // On Windows nusb can only open a WinUSB-bound device; anything else is a driver problem.
        UsbiError::Usb(format!("{s}. {WINDOWS_DRIVER_HINT}"))
    } else {
        UsbiError::Usb(s)
    }
}

/// The hint surfaced on a permission error: the udev rule on Linux, the driver on Windows.
fn permission_hint() -> String {
    if cfg!(windows) {
        return WINDOWS_DRIVER_HINT.to_string();
    }
    "On Linux, install the udev rule shipped with adau-editor (packaging/linux/70-adau-usbi.rules):\n  \
     sudo install -Dm644 70-adau-usbi.rules /etc/udev/rules.d/70-adau-usbi.rules\n  \
     sudo udevadm control --reload && sudo udevadm trigger\n\
     then re-plug the device. See docs/FLASHING.md."
        .to_string()
}

/// Windows: the USBi is visible but neither SigmaStudio's driver (used directly) nor WinUSB is
/// bound to it.
pub const WINDOWS_DRIVER_HINT: &str = "The USBi has no driver adau-editor can use. With SigmaStudio \
     installed, plug the USBi in once with SigmaStudio running (adau-editor then uses its driver \
     directly); without it, use Device > USBi Driver > Use WinUSB. See \"Windows setup\" in \
     docs/FLASHING.md.";

/// USBi presence, from a lightweight USB enumeration (no open/claim) — for UI polling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    /// The configured USBi (`cfg.vid:cfg.pid`) is plugged in; `backend` is the stack that sees it
    /// (and will open it).
    Present { vid: u16, pid: u16, backend: Backend },
    /// A device in a Cypress bootloader / raw-FX2 state. Through CyUSB.sys (Windows) the driver is
    /// loading the firmware itself and the USBi re-appears as `Present` shortly; through nusb it
    /// needs a firmware download we don't do.
    Bootloader { vid: u16, pid: u16, backend: Backend },
    /// No USBi found.
    Absent,
}

/// Check whether the USBi is plugged in WITHOUT opening or claiming it (safe to poll frequently,
/// and won't disturb another app that has it open). Returns quickly. On Windows, CyUSB.sys (from
/// the interface paths alone) is asked first, then nusb.
pub fn presence(cfg: &UsbiConfig) -> Presence {
    #[cfg(windows)]
    let cy = crate::cyusb::scan(cfg.vid, cfg.pid);
    #[cfg(windows)]
    if !cy.programmed.is_empty() {
        return Presence::Present { vid: cfg.vid, pid: cfg.pid, backend: Backend::CyUsb };
    }
    let nusb = presence_nusb(cfg);
    #[cfg(windows)]
    if cy.bootloader && !matches!(nusb, Presence::Present { .. }) {
        let (vid, pid) = crate::cyusb::USBI_BOOTLOADER;
        return Presence::Bootloader { vid, pid, backend: Backend::CyUsb };
    }
    nusb
}

fn presence_nusb(cfg: &UsbiConfig) -> Presence {
    let Ok(devices) = nusb::list_devices().wait() else { return Presence::Absent };
    let mut boot = None;
    for dev in devices {
        let (v, p) = (dev.vendor_id(), dev.product_id());
        if v == cfg.vid && p == cfg.pid {
            return Presence::Present { vid: v, pid: p, backend: Backend::Nusb };
        }
        if (v == 0x0456 && p == 0x7030) || (v == 0x04b4 && p == 0x8613) {
            boot = Some((v, p));
        }
    }
    match boot {
        Some((vid, pid)) => Presence::Bootloader { vid, pid, backend: Backend::Nusb },
        None => Presence::Absent,
    }
}

/// Watch USB hotplug events (via nusb's netlink/udev-backed `watch_devices`) on a background thread
/// and report USBi [`Presence`] whenever a device is added or removed — no polling. Returns a
/// channel receiver that yields the current presence immediately and on every change; `wake` is
/// called after each send (use it to request a UI repaint, since the change arrives off-thread).
/// The thread runs until the receiver is dropped.
pub fn watch<W: Fn() + Send + 'static>(cfg: UsbiConfig, wake: W) -> std::sync::mpsc::Receiver<Presence> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // Report the initial state right away.
        if tx.send(presence(&cfg)).is_err() {
            return;
        }
        wake();
        let watch = match nusb::watch_devices() {
            Ok(w) => w,
            Err(_) => return, // hotplug unsupported here; the initial state stands
        };
        futures_lite::future::block_on(async move {
            use futures_lite::StreamExt;
            let mut watch = Box::pin(watch);
            while watch.next().await.is_some() {
                // Any add/remove → re-derive presence (cheap enumerate) and notify.
                if tx.send(presence(&cfg)).is_err() {
                    break;
                }
                wake();
            }
        });
    });
    rx
}

/// Find and open the USBi described by `cfg`. On Windows, through CyUSB.sys (SigmaStudio's
/// driver) when it has the device, else through nusb (WinUSB); elsewhere through nusb, claiming
/// interface 0.
pub fn find(cfg: UsbiConfig) -> Result<Usbi, UsbiError> {
    #[cfg(windows)]
    match crate::cyusb::open(cfg.vid, cfg.pid) {
        Ok(dev) => return Ok(Usbi { ep0: Box::new(dev), backend: Backend::CyUsb, cfg }),
        // CyUSB.sys doesn't have it: try WinUSB.
        Err(UsbiError::NotFound { .. }) => {}
        // A bootloader-state USBi under CyUSB.sys is the driver loading its firmware, unless
        // WinUSB has a programmed one.
        Err(e @ UsbiError::Bootloader { .. }) => {
            return find_nusb(cfg).map_err(|n| if matches!(n, UsbiError::NotFound { .. }) { e } else { n });
        }
        // CyUSB.sys has it but it can't be used (busy, transfer error): WinUSB can't open a
        // CyUSB-bound device either, so this is the error to show.
        Err(e) => return Err(e),
    }
    find_nusb(cfg)
}

fn find_nusb(cfg: UsbiConfig) -> Result<Usbi, UsbiError> {
    let devices = nusb::list_devices().wait().map_err(map_usb_err)?;
    let mut bootloader_seen: Option<(u16, u16)> = None;
    let mut target = None;
    for dev in devices {
        let (v, p) = (dev.vendor_id(), dev.product_id());
        if v == cfg.vid && p == cfg.pid {
            target = Some(dev);
            break;
        }
        // Known "needs firmware download" states we deliberately do not handle.
        if (v == 0x0456 && p == 0x7030) || (v == 0x04b4 && p == 0x8613) {
            bootloader_seen = Some((v, p));
        }
    }
    let Some(info) = target else {
        if let Some((v, p)) = bootloader_seen {
            return Err(UsbiError::Bootloader { vid: v, pid: p, backend: Backend::Nusb });
        }
        return Err(UsbiError::NotFound { vid: cfg.vid, pid: cfg.pid });
    };
    let device = info.open().wait().map_err(map_usb_err)?;
    let interface = device.claim_interface(0).wait().map_err(map_usb_err)?;
    Ok(Usbi { ep0: Box::new(NusbEp0(interface)), backend: Backend::Nusb, cfg })
}

impl Usbi {
    /// The active configuration.
    pub fn config(&self) -> &UsbiConfig {
        &self.cfg
    }

    /// The USB stack this USBi was opened through.
    pub fn backend(&self) -> Backend {
        self.backend
    }

    /// A vendor control OUT on EP0 with the configured timeout.
    fn out(&self, request: u8, value: u16, index: u16, data: &[u8]) -> Result<(), UsbiError> {
        self.ep0.control_out(request, value, index, data, self.cfg.timeout)
    }

    /// A vendor control IN on EP0 with the configured timeout.
    fn input(&self, request: u8, value: u16, index: u16, len: u16) -> Result<Vec<u8>, UsbiError> {
        self.ep0.control_in(request, value, index, len, self.cfg.timeout)
    }

    /// One `0xB2` WriteRegister control-OUT transfer with a pre-built payload, then the `0xB5`
    /// single-byte ack read that SigmaStudio issues after every write. Confirmed by USB capture:
    /// `wValue` = the target I2C device address, `wIndex` = 0x0100 (constant); payload =
    /// `[reg_hi, reg_lo, data…]`. The ack read is issued (and drained) after each write.
    fn control_write(&self, target: u8, payload: &[u8]) -> Result<(), UsbiError> {
        if payload.len() > MAX_CHUNK + 8 {
            return Err(UsbiError::PayloadTooLarge(payload.len()));
        }
        let sent = self.out(REQ_WRITE_REGISTER, target as u16, WINDEX_WRITE, payload);
        // Post-write ack read (0xB5, wValue=addr, 1 byte) — SigmaStudio does this after each write.
        // It carries the I2C status, so check it even when the write itself failed: with no target
        // on the bus a write over 64 bytes stalls until the timeout (the firmware stops taking EP0
        // packets after the NACK), and the ack says why.
        let ack = self.check_ack(target, REQ_ACK_AFTER_READREG);
        sent?;
        ack
    }

    /// Read the 1-byte status the USBi returns for `0xB5`/`0xB6`: `0x01` = the I2C target
    /// acknowledged (SigmaStudio capture with a board), anything else = [`UsbiError::Nack`] (`3`
    /// with nothing on the bus). Clones that don't implement the request are tolerated, and the
    /// SPI framing (`include_i2c_addr`) has no ACK to report, so it isn't checked there. Shared by
    /// every transport (nusb and CyUSB.sys).
    fn check_ack(&self, target: u8, request: u8) -> Result<(), UsbiError> {
        match self.control_ack(target, request) {
            Ok(b) if !self.cfg.include_i2c_addr && b.first().is_some_and(|&s| s != 0x01) => {
                Err(UsbiError::Nack { addr: target, status: b[0] })
            }
            _ => Ok(()),
        }
    }

    /// Write `data` to control-port register `reg` on the DSP (I2C addr `i2c_addr_dsp`), chunked on
    /// word boundaries so no transfer's data phase is oversized; `reg` advances by whole words.
    pub fn write_register(&self, reg: u16, data: &[u8]) -> Result<(), UsbiError> {
        self.write_register_to(self.cfg.i2c_addr_dsp, reg, data)
    }

    /// As [`write_register`], but to an explicit I2C target address (used for the DSP vs EEPROM
    /// distinction). The control-port register auto-increments by words across chunks.
    fn write_register_to(&self, target: u8, reg: u16, data: &[u8]) -> Result<(), UsbiError> {
        self.write_register_hooked(target, reg, data, &mut |_| Ok(()))
    }

    /// As [`Self::write_register_to`], calling `before(bytes_done)` ahead of every chunk (progress
    /// + cancellation for a live download; an error stops before that chunk).
    fn write_register_hooked(
        &self,
        target: u8,
        mut reg: u16,
        data: &[u8],
        before: &mut dyn FnMut(usize) -> Result<(), UsbiError>,
    ) -> Result<(), UsbiError> {
        // Reserve room for the header bytes so header+data stays under MAX_CHUNK.
        let header = if self.cfg.include_i2c_addr { 3 } else { 2 };
        let ws = word_size(reg).max(1);
        // Largest whole number of words whose bytes + header fit in a chunk.
        let words_per_chunk = ((MAX_CHUNK - header) / ws).max(1);
        let bytes_per_chunk = words_per_chunk * ws;

        let mut off = 0usize;
        while off < data.len() {
            before(off)?;
            let end = (off + bytes_per_chunk).min(data.len());
            let chunk = &data[off..end];
            let payload = build_write_payload(&self.cfg, target, reg, chunk);
            self.control_write(target, &payload)?;
            // Advance reg by the number of WHOLE words written (partial trailing bytes, if any, are
            // a caller error for word-structured RAM; guard with ceil so reg never stalls).
            let words = chunk.len().div_ceil(ws);
            reg = reg.wrapping_add(words as u16);
            off = end;
        }
        Ok(())
    }

    /// **Live parameter push** (direct param-RAM write): write each changed `(addr, word)` entry to
    /// the DSP's parameter RAM while the core keeps running — the basis of live tuning. Each `word`
    /// is a 4-byte big-endian 5.23 coefficient at param-RAM address `addr` (`< 0x0400`); see
    /// [`crate::compile::CompiledProgram::param_diff`] for producing the diff.
    ///
    /// Runs of CONSECUTIVE addresses are coalesced into a single auto-incrementing `write_register`
    /// burst (the DSP advances `reg` by one 4-byte word per word written), so a block of adjacent
    /// coeffs goes out in one transfer; gaps start a new burst. Entries may be in any order.
    ///
    /// This is a DIRECT write; for glitch-free updates use the safeload path
    /// ([`crate::device::Device::safeload_param_words`], [`crate::safeload`]).
    pub fn write_param_words(&self, words: &[(u16, [u8; 4])]) -> Result<(), UsbiError> {
        for (start, data) in coalesce_param_bursts(words) {
            self.write_register(start, &data)?;
        }
        Ok(())
    }

    /// Read `len` bytes from control-port register `reg` on the DSP: `0xB3` (select) then `0xB4`
    /// (response), mirroring the reference's acks in between.
    pub fn read_register(&self, reg: u16, len: usize) -> Result<Vec<u8>, UsbiError> {
        self.read_register_from(self.cfg.i2c_addr_dsp, reg, len)
    }

    /// **Batch-read parameter-RAM words** for live readback / meters: read one 4-byte big-endian
    /// 5.23 word from each control-port address in `addrs`, returning them in the same order. Each
    /// address must be in the param-RAM region (`< 0x0400`), which the ADAU1701 control port can
    /// read back via `0xB3`/`0xB4` (the same verified framing the download read-back verify uses).
    ///
    /// Reads are issued one address at a time (each readback point is a distinct, non-contiguous
    /// param slot in general), reusing [`read_register`]. A short read for any address is an error
    /// (`Usb`), so a clone that doesn't support control-port reads surfaces cleanly rather than
    /// returning garbage. See docs/FLASHING.md "Live readback / meters".
    ///
    /// [`read_register`]: Self::read_register
    pub fn read_words(&self, addrs: &[u16]) -> Result<Vec<[u8; 4]>, UsbiError> {
        let mut out = Vec::with_capacity(addrs.len());
        for &a in addrs {
            let got = self.read_register(a, 4)?;
            if got.len() != 4 {
                return Err(UsbiError::Usb(format!(
                    "short read at {a:#06x}: expected 4 bytes, got {}",
                    got.len()
                )));
            }
            out.push([got[0], got[1], got[2], got[3]]);
        }
        Ok(out)
    }

    /// **Read back program RAM** — `count` consecutive 40-bit words (5 big-endian bytes each) from
    /// `PROGRAM_RAM` (0x0400). Used to identify what the DSP is actually running so the editor can
    /// tell whether the current graph is already loaded (→ Live without a re-download). Reads in
    /// modest chunks (the control port auto-increments within a burst) to stay within control-transfer
    /// limits.
    ///
    /// NOTE: DSP program-RAM read-back is UNVERIFIED on the USBi clones here (param-RAM reads ARE
    /// proven — that's the meter path). If a clone doesn't support it, the short-read guard surfaces
    /// a clean `Usb` error rather than returning garbage. See docs/FLASHING.md.
    pub fn read_program_words(&self, count: usize) -> Result<Vec<[u8; 5]>, UsbiError> {
        const CHUNK: usize = 64; // words per burst (64 × 5 = 320 bytes)
        let base = download::addr::PROGRAM_RAM as u16;
        let mut out: Vec<[u8; 5]> = Vec::with_capacity(count);
        let mut done = 0;
        while done < count {
            let n = CHUNK.min(count - done);
            let bytes = self.read_register(base + done as u16, n * 5)?;
            if bytes.len() != n * 5 {
                return Err(UsbiError::Usb(format!(
                    "short program-RAM read at word {}: expected {} bytes, got {}",
                    done,
                    n * 5,
                    bytes.len()
                )));
            }
            for w in bytes.as_chunks::<5>().0 {
                out.push([w[0], w[1], w[2], w[3], w[4]]);
            }
            done += n;
        }
        Ok(out)
    }

    /// **Read back parameter RAM** — `count` consecutive 4-byte (5.23) words from `PARAM_RAM`
    /// (0x0000). Unlike [`read_words`] (one control read per address, for scattered meter taps), this
    /// bursts contiguous chunks. Used to snapshot the whole param RAM and watch what an on-board MCU
    /// writes into it — the basis for recovering a schematic from observed live-property updates when
    /// no program dump exists. Reads on the 1701's param RAM are proven (same framing as the meters).
    ///
    /// [`read_words`]: Self::read_words
    pub fn read_param_words(&self, count: usize) -> Result<Vec<[u8; 4]>, UsbiError> {
        const CHUNK: usize = 80; // words per burst (80 × 4 = 320 bytes)
        let base = download::addr::PARAM_RAM as u16;
        let mut out: Vec<[u8; 4]> = Vec::with_capacity(count);
        let mut done = 0;
        while done < count {
            let n = CHUNK.min(count - done);
            let bytes = self.read_register(base + done as u16, n * 4)?;
            if bytes.len() != n * 4 {
                return Err(UsbiError::Usb(format!(
                    "short param-RAM read at word {}: expected {} bytes, got {}",
                    done,
                    n * 4,
                    bytes.len()
                )));
            }
            for w in bytes.as_chunks::<4>().0 {
                out.push([w[0], w[1], w[2], w[3]]);
            }
            done += n;
        }
        Ok(out)
    }

    fn read_register_from(&self, target: u8, reg: u16, len: usize) -> Result<Vec<u8>, UsbiError> {
        self.read_selected(target, &build_write_payload(&self.cfg, target, reg, &[]), len)
    }

    /// `0xB3` select with `sel` (register / EEPROM address bytes), then `0xB4` for `len` bytes,
    /// with the reference's `0xB5`/`0xB6` acks in between. A NACKed select fails fast instead of
    /// waiting out the `0xB4` timeout (no response ever comes).
    fn read_selected(&self, target: u8, sel: &[u8], len: usize) -> Result<Vec<u8>, UsbiError> {
        self.out(REQ_READ_REGISTER, target as u16, WINDEX_WRITE, sel)?;
        self.check_ack(target, REQ_ACK_AFTER_READREG)?;
        // 0xB4: read the response bytes (control IN).
        let data = self.input(REQ_READ_RESPONSE, target as u16, 0, len as u16)?;
        // 0xB6: ack the response, mirrored from the reference.
        let _ = self.control_ack(target, REQ_ACK_AFTER_RESPONSE);
        Ok(data)
    }

    /// The single-byte control-IN I2C status (`0x01` = ACK) for target `addr`. Clones may not
    /// implement it. Confirmed by capture: `wValue` = the target address, `wIndex` = 0.
    fn control_ack(&self, addr: u8, request: u8) -> Result<Vec<u8>, UsbiError> {
        self.input(request, addr as u16, 0, 1)
    }

    /// **Live download**: replay the self-boot image as control-port register writes to the DSP.
    ///
    /// The boot image already encodes the full sequence (param RAM, program RAM, and — when present
    /// — the config/core-control registers that start the core), so we simply decode it into its
    /// `(address, data)` blocks and `write_register` each in order. This is the confirmed-useful
    /// path (the Kezii reference demonstrates exactly these DSP control-port writes). All 1024
    /// program words are written: there is no reset in between, so a shorter program must also
    /// overwrite the tail of a longer one still in RAM.
    ///
    /// After writing, a couple of blocks are read back and compared; a mismatch returns
    /// [`UsbiError::Verify`]. Verification is best-effort — if the clone doesn't support reads it
    /// is skipped rather than failing the download.
    pub fn download_live(&self, prog: &CompiledProgram) -> Result<(), UsbiError> {
        self.download_live_with(prog, &crate::hardware::HardwareConfig::default())
    }

    /// As [`download_live`], but with an explicit [`HardwareConfig`] so the boot image includes the
    /// control-register setup + core stop/run toggle (see `hardware`). This is the full "configure
    /// + start the chip" path.
    ///
    /// [`download_live`]: Self::download_live
    /// [`HardwareConfig`]: crate::hardware::HardwareConfig
    pub fn download_live_with(
        &self,
        prog: &CompiledProgram,
        hw: &crate::hardware::HardwareConfig,
    ) -> Result<(), UsbiError> {
        self.download_live_tracked(prog, hw, &Transfer::none())
    }

    /// As [`Self::download_live_with`], reporting progress (bytes written) and checking `t`'s
    /// cancel flag before every transfer: a cancel returns [`UsbiError::Cancelled`] with the core
    /// left stopped when the image starts with the core-stop block (`hw.emit_registers`). Without
    /// it the core keeps running on partly overwritten RAM.
    pub fn download_live_tracked(
        &self,
        prog: &CompiledProgram,
        hw: &crate::hardware::HardwareConfig,
        t: &Transfer,
    ) -> Result<(), UsbiError> {
        // Use a tight param RAM (coeff_used) but at least 1 word, matching the exporter.
        let image = prog.boot_image_with(prog.coeff_used.max(1) as usize, hw);
        let blocks = download::decode_blocks(&image).map_err(UsbiError::Usb)?;
        let total: usize = blocks.iter().map(|b| b.data.len()).sum();
        let mut base = 0usize;
        t.report(0, total);
        for b in &blocks {
            let reg = b.address as u16; // control-port sub-addresses fit in 16 bits (< 0x0800)
            self.write_register_hooked(self.cfg.i2c_addr_dsp, reg, &b.data, &mut |done| {
                t.report(base + done, total);
                if t.cancelled() {
                    Err(UsbiError::Cancelled)
                } else {
                    Ok(())
                }
            })?;
            base += b.data.len();
            t.report(base, total);
        }

        // Best-effort read-back verification of the first data word of each block. Skip control
        // registers (>= 0x0800): they are stop/run toggles and config that legitimately read back
        // differently from what we wrote (e.g. the core-control register reflects run state), so
        // verifying them would false-positive. Only RAM (param/program) is verified.
        for b in &blocks {
            if b.address >= download::addr::REGISTERS {
                continue;
            }
            let reg = b.address as u16;
            let n = b.data.len().min(word_size(reg));
            match self.read_register(reg, n) {
                Ok(got) if got.len() == n => {
                    if got != b.data[..n] {
                        return Err(UsbiError::Verify {
                            address: b.address,
                            expected: b.data[..n].to_vec(),
                            got,
                        });
                    }
                }
                _ => break, // read unsupported / short — skip verification
            }
        }
        Ok(())
    }

    /// **Write the self-boot EEPROM** (7-bit I2C addr `i2c_addr_eeprom`, default `0x50`).
    ///
    /// Writes [`CompiledProgram::eeprom_image`] (SigmaStudio's self-boot layout) to the EEPROM's OWN
    /// memory, page-aligned (`eeprom_page_size`, 64 by default), ≤62 data bytes per transfer, with a
    /// write delay between pages. The EEPROM internal address is `eeprom_addr_bytes` wide (default 2,
    /// big-endian; with 1, the block goes in the I2C address) and
    /// precedes the data in each write — the same `0xB2` transport as the DSP, but `wValue` = the
    /// EEPROM's I2C address. Framing verified against a SigmaStudio USB capture (see module docs).
    ///
    /// An image larger than `eeprom_size` is refused ([`UsbiError::TooLarge`]) before anything is
    /// written. Afterwards the WHOLE image is read back: `Ok(true)` = verified, `Ok(false)` = written
    /// but the EEPROM can't be read back through this programmer, and a difference is
    /// [`UsbiError::EepromMismatch`] (first differing offset).
    pub fn write_eeprom(&self, prog: &CompiledProgram) -> Result<bool, UsbiError> {
        self.write_eeprom_with(prog, &crate::hardware::HardwareConfig::default())
    }

    /// As [`write_eeprom`], with an explicit [`HardwareConfig`] (the image's register block).
    ///
    /// [`write_eeprom`]: Self::write_eeprom
    /// [`HardwareConfig`]: crate::hardware::HardwareConfig
    pub fn write_eeprom_with(
        &self,
        prog: &CompiledProgram,
        hw: &crate::hardware::HardwareConfig,
    ) -> Result<bool, UsbiError> {
        self.write_eeprom_tracked(prog, hw, &Transfer::none())
    }

    /// As [`Self::write_eeprom_with`], reporting progress (bytes written, then bytes read back; the
    /// total is twice the image) and checking `t`'s cancel flag before every page write: a cancel
    /// returns [`UsbiError::Cancelled`] and leaves the EEPROM incomplete.
    pub fn write_eeprom_tracked(
        &self,
        prog: &CompiledProgram,
        hw: &crate::hardware::HardwareConfig,
        t: &Transfer,
    ) -> Result<bool, UsbiError> {
        self.write_eeprom_image(&prog.eeprom_image(hw), t)
    }

    /// Write a ready-made self-boot `image` to the EEPROM (see [`Self::write_eeprom_tracked`]).
    pub fn write_eeprom_image(&self, image: &[u8], t: &Transfer) -> Result<bool, UsbiError> {
        if download::check_eeprom_capacity(image.len(), self.cfg.eeprom_size).is_err() {
            return Err(UsbiError::TooLarge { len: image.len(), capacity: self.cfg.eeprom_size });
        }
        let total = image.len() * 2;
        t.report(0, total);

        // A control transfer's data phase caps at 64 bytes, of which 2 are the internal address, so
        // at most 62 data bytes per transfer. SigmaStudio writes a 64-byte page as 62 + 2 for this
        // reason (confirmed by capture); we reproduce that by capping each chunk at both the page
        // remainder and this per-transfer max.
        let max_data = (64usize).saturating_sub(self.cfg.eeprom_addr_bytes as usize).max(1);
        // With a 1-byte address a write must also stay inside its 256-byte block.
        let page = match self.cfg.eeprom_addr_bytes {
            1 => self.cfg.eeprom_page_size.min(256),
            _ => self.cfg.eeprom_page_size,
        };
        for (off, n) in download::eeprom_write_chunks(image.len(), page, max_data) {
            if t.cancelled() {
                return Err(UsbiError::Cancelled);
            }
            let target = self.eeprom_target(off as u32);
            let payload = build_eeprom_payload(&self.cfg, target, off as u32, &image[off..off + n]);
            self.control_write(target, &payload)?;
            std::thread::sleep(self.cfg.eeprom_write_delay);
            t.report(off + n, total);
        }

        // Read the whole image back. If the very first read fails or comes back short, this
        // programmer can't read the EEPROM: "written, unverified". After that, a failed read is a
        // link error and a difference is a verify error.
        let mut read = Vec::with_capacity(image.len());
        while read.len() < image.len() {
            let off = read.len();
            let mut n = EEPROM_READ_CHUNK.min(image.len() - off);
            if self.cfg.eeprom_addr_bytes == 1 {
                n = n.min(256 - off % 256); // the next block is another I2C address
            }
            match self.read_eeprom(off as u32, n) {
                Ok(got) if got.len() == n => read.extend(got),
                Ok(_) | Err(_) if off == 0 => return Ok(false),
                Ok(got) => {
                    read.extend(got);
                    break;
                }
                Err(e) => return Err(e),
            }
            t.report(image.len() + read.len(), total);
        }
        match download::first_mismatch(image, &read) {
            Some(offset) => Err(UsbiError::EepromMismatch {
                offset,
                expected: image[offset],
                got: read.get(offset).copied(),
            }),
            None => Ok(true),
        }
    }

    /// Read `len` bytes from the EEPROM starting at internal address `ee_addr` (best-effort;
    /// framing UNVERIFIED like the write path).
    fn read_eeprom(&self, ee_addr: u32, len: usize) -> Result<Vec<u8>, UsbiError> {
        let target = self.eeprom_target(ee_addr);
        self.read_selected(target, &build_eeprom_payload(&self.cfg, target, ee_addr, &[]), len)
    }

    /// The I2C address that reaches EEPROM byte `ee_addr`: with a 1-byte internal address
    /// (24C04..24C16) the 256-byte block is the device address's low three bits.
    fn eeprom_target(&self, ee_addr: u32) -> u8 {
        match self.cfg.eeprom_addr_bytes {
            1 => self.cfg.i2c_addr_eeprom | ((ee_addr >> 8) & 0x07) as u8,
            _ => self.cfg.i2c_addr_eeprom,
        }
    }
}

/// Build an EEPROM page-write/select payload: `[i2c_addr]?, ee_addr(big-endian, N bytes), data…`.
/// `N = cfg.eeprom_addr_bytes`. Isolated (like [`build_write_payload`]) so it's one place to fix
/// after a capture.
pub fn build_eeprom_payload(cfg: &UsbiConfig, target_addr: u8, ee_addr: u32, data: &[u8]) -> Vec<u8> {
    let n = cfg.eeprom_addr_bytes.clamp(1, 4) as usize;
    let mut p = Vec::with_capacity(1 + n + data.len());
    if cfg.include_i2c_addr {
        p.push(target_addr);
    }
    // Big-endian address, low `n` bytes.
    for i in (0..n).rev() {
        p.push((ee_addr >> (8 * i)) as u8);
    }
    p.extend_from_slice(data);
    p
}

/// Group a set of `(param-RAM addr, 4-byte word)` entries into auto-incrementing write bursts:
/// each returned `(start_addr, data)` is a run of CONSECUTIVE param slots concatenated into one
/// buffer (the DSP advances the control-port register by one 4-byte word per word written), so a
/// block of adjacent coeffs is one transfer; address gaps start a new burst. Input may be unsorted
/// and is sorted here; exact-duplicate addresses collapse into the run (last value in `data`
/// position wins by order). Pure (no USB) so it is unit-tested directly.
pub fn coalesce_param_bursts(words: &[(u16, [u8; 4])]) -> Vec<(u16, Vec<u8>)> {
    if words.is_empty() {
        return Vec::new();
    }
    let mut sorted: Vec<(u16, [u8; 4])> = words.to_vec();
    sorted.sort_by_key(|&(a, _)| a);

    let mut out: Vec<(u16, Vec<u8>)> = Vec::new();
    let mut start = sorted[0].0;
    let mut data: Vec<u8> = sorted[0].1.to_vec();
    let mut expect = start.wrapping_add(1); // next consecutive address
    for &(addr, word) in &sorted[1..] {
        if addr == expect {
            data.extend_from_slice(&word);
            expect = expect.wrapping_add(1);
        } else {
            out.push((start, std::mem::take(&mut data)));
            start = addr;
            data = word.to_vec();
            expect = addr.wrapping_add(1);
        }
    }
    out.push((start, data));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesce_merges_consecutive_and_splits_gaps() {
        // Addrs 0,1,2 are consecutive → one 12-byte burst at 0; addr 5 is a separate burst.
        let words =
            vec![(2u16, [0, 0, 0, 2]), (0u16, [0, 0, 0, 0]), (1u16, [0, 0, 0, 1]), (5u16, [0, 0, 0, 5])];
        let bursts = coalesce_param_bursts(&words);
        assert_eq!(bursts.len(), 2);
        assert_eq!(bursts[0], (0u16, vec![0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 2]));
        assert_eq!(bursts[1], (5u16, vec![0, 0, 0, 5]));
    }

    #[test]
    fn coalesce_empty_is_empty() {
        assert!(coalesce_param_bursts(&[]).is_empty());
    }

    #[test]
    fn coalesce_single_word() {
        let bursts = coalesce_param_bursts(&[(7u16, [1, 2, 3, 4])]);
        assert_eq!(bursts, vec![(7u16, vec![1, 2, 3, 4])]);
    }

    #[test]
    fn write_payload_default_is_reg_be_then_data() {
        // Confirmed by USB capture: the I2C address goes in wValue, NOT the payload; the payload is
        // just [reg_hi, reg_lo, data…]. This is the default (include_i2c_addr = false).
        let cfg = UsbiConfig::default();
        let p = build_write_payload(&cfg, cfg.i2c_addr_dsp, 0x0402, &[0xDE, 0xAD]);
        assert_eq!(p, vec![0x04, 0x02, 0xDE, 0xAD]);
    }

    #[test]
    fn write_payload_opt_in_prepends_addr() {
        // The (non-default) prepend variant, kept for clones that expect it in-band.
        let cfg = UsbiConfig { include_i2c_addr: true, ..UsbiConfig::default() };
        let p = build_write_payload(&cfg, cfg.i2c_addr_dsp, 0x0402, &[0xDE, 0xAD]);
        assert_eq!(p, vec![0x34, 0x04, 0x02, 0xDE, 0xAD]);
    }

    #[test]
    fn write_payload_spi_omits_addr() {
        let cfg = UsbiConfig { include_i2c_addr: false, ..UsbiConfig::default() };
        let p = build_write_payload(&cfg, cfg.i2c_addr_dsp, 0x0402, &[0xDE, 0xAD]);
        // Kezii SPI framing: [reg_hi, reg_lo, data…], no device-address byte.
        assert_eq!(p, vec![0x04, 0x02, 0xDE, 0xAD]);
    }

    #[test]
    fn read_select_payload_has_no_data() {
        let cfg = UsbiConfig::default();
        let p = build_write_payload(&cfg, cfg.i2c_addr_dsp, 0x0000, &[]);
        assert_eq!(p, vec![0x00, 0x00]);
    }

    #[test]
    fn eeprom_payload_16bit_address() {
        let cfg = UsbiConfig::default(); // 2 addr bytes; addr in wValue, not payload
        let p = build_eeprom_payload(&cfg, cfg.i2c_addr_eeprom, 0x1234, &[1, 2, 3]);
        assert_eq!(p, vec![0x12, 0x34, 1, 2, 3]);
    }

    #[test]
    fn eeprom_payload_8bit_address_no_i2c() {
        let cfg = UsbiConfig { eeprom_addr_bytes: 1, include_i2c_addr: false, ..UsbiConfig::default() };
        let p = build_eeprom_payload(&cfg, cfg.i2c_addr_eeprom, 0x05, &[9]);
        assert_eq!(p, vec![0x05, 9]);
    }

    #[test]
    fn word_size_by_region() {
        assert_eq!(word_size(0x0000), 4); // param RAM
        assert_eq!(word_size(0x03FF), 4);
        assert_eq!(word_size(0x0400), 5); // program RAM
        assert_eq!(word_size(0x07FF), 5);
        assert_eq!(word_size(0x0800), 1); // registers
    }

    /// Records every EP0 request; IN requests answer `len` bytes of 0x01.
    /// `(bmRequestType, request, wValue, wIndex, OUT data or [IN length])`.
    type Request = (u8, u8, u16, u16, Vec<u8>);

    #[derive(Default)]
    struct Recorder(std::sync::Arc<std::sync::Mutex<Vec<Request>>>);

    impl Ep0 for Recorder {
        fn control_out(
            &self,
            req: u8,
            value: u16,
            index: u16,
            data: &[u8],
            _: Duration,
        ) -> Result<(), UsbiError> {
            self.0.lock().unwrap().push((0x40, req, value, index, data.to_vec()));
            Ok(())
        }
        fn control_in(
            &self,
            req: u8,
            value: u16,
            index: u16,
            len: u16,
            _: Duration,
        ) -> Result<Vec<u8>, UsbiError> {
            self.0.lock().unwrap().push((0xC0, req, value, index, vec![len as u8]));
            Ok(vec![1; len as usize])
        }
    }

    #[test]
    fn protocol_requests_are_transport_independent() {
        let rec = Recorder::default();
        let log = rec.0.clone();
        let u = Usbi { ep0: Box::new(rec), backend: Backend::Nusb, cfg: UsbiConfig::default() };
        u.write_register(0x081C, &[0x00, 0x1C]).unwrap();
        assert_eq!(u.read_register(0x081C, 2).unwrap(), vec![1, 1]);
        let got = log.lock().unwrap().clone();
        let want = vec![
            (0x40, 0xB2, 0x34, 0x0100, vec![0x08, 0x1C, 0x00, 0x1C]), // write
            (0xC0, 0xB5, 0x34, 0, vec![1]),                           // its ack
            (0x40, 0xB3, 0x34, 0x0100, vec![0x08, 0x1C]),             // select
            (0xC0, 0xB5, 0x34, 0, vec![1]),
            (0xC0, 0xB4, 0x34, 0, vec![2]), // read 2 bytes
            (0xC0, 0xB6, 0x34, 0, vec![1]),
        ];
        assert_eq!(got, want);
    }

    /// A USBi with nothing on its I2C bus: every transfer goes through, the `0xB5`/`0xB6` status
    /// says 3 (measured), and `0xB4` would time out (here: an error).
    struct NoTarget;

    impl Ep0 for NoTarget {
        fn control_out(&self, _: u8, _: u16, _: u16, _: &[u8], _: Duration) -> Result<(), UsbiError> {
            Ok(())
        }
        fn control_in(&self, req: u8, _: u16, _: u16, len: u16, _: Duration) -> Result<Vec<u8>, UsbiError> {
            match req {
                REQ_ACK_AFTER_READREG | REQ_ACK_AFTER_RESPONSE => Ok(vec![3]),
                _ => Err(UsbiError::Usb(format!("timed out reading {len} bytes"))),
            }
        }
    }

    #[test]
    fn i2c_nack_fails_fast_on_every_transport() {
        let u = Usbi { ep0: Box::new(NoTarget), backend: Backend::CyUsb, cfg: UsbiConfig::default() };
        let nack = |r: Result<_, UsbiError>| matches!(r, Err(UsbiError::Nack { addr: 0x34, status: 3 }));
        assert!(nack(u.write_register(0x081C, &[0x00, 0x1C]).map(|_| ())));
        assert!(nack(u.read_register(0x081C, 2).map(|_| ())));
        // SPI framing has no I2C ACK to report: the status isn't checked.
        let spi = UsbiConfig { include_i2c_addr: true, ..UsbiConfig::default() };
        let u = Usbi { ep0: Box::new(NoTarget), backend: Backend::Nusb, cfg: spi };
        assert!(u.write_register(0x081C, &[0x00, 0x1C]).is_ok());
    }

    /// A 24Cxx EEPROM on the USBi's bus at 7-bit address `0x50`: `addr_bytes` internal-address
    /// bytes (with 1, the block is the device address's low bits), page writes wrapping inside
    /// their `page`, sequential reads.
    struct Eeprom24 {
        mem: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
        addr_bytes: usize,
        page: usize,
        ptr: std::sync::Mutex<usize>,
    }

    impl Eeprom24 {
        fn new(size: usize, addr_bytes: usize, page: usize) -> Self {
            let mem = std::sync::Arc::new(std::sync::Mutex::new(vec![0xFF; size]));
            Eeprom24 { mem, addr_bytes, page, ptr: std::sync::Mutex::new(0) }
        }

        /// Latch the address the chip sees from device address `dev` and the payload's first
        /// bytes; returns the rest (the data).
        fn select<'a>(&self, dev: u16, data: &'a [u8]) -> &'a [u8] {
            let size = self.mem.lock().unwrap().len();
            let (sel, rest) = data.split_at(self.addr_bytes);
            let word = sel.iter().fold(0usize, |a, &b| a << 8 | b as usize);
            let block = if self.addr_bytes == 1 { (dev as usize & 0x07) << 8 } else { 0 };
            *self.ptr.lock().unwrap() = (block | word) % size;
            rest
        }
    }

    impl Ep0 for Eeprom24 {
        fn control_out(
            &self,
            req: u8,
            value: u16,
            _: u16,
            data: &[u8],
            _: Duration,
        ) -> Result<(), UsbiError> {
            assert_eq!(value & !0x07, 0x50, "EEPROM address");
            let rest = self.select(value, data);
            if req == REQ_WRITE_REGISTER {
                let start = *self.ptr.lock().unwrap();
                let base = start - start % self.page;
                let mut mem = self.mem.lock().unwrap();
                for (i, &b) in rest.iter().enumerate() {
                    mem[base + (start - base + i) % self.page] = b;
                }
            }
            Ok(())
        }
        fn control_in(&self, req: u8, _: u16, _: u16, len: u16, _: Duration) -> Result<Vec<u8>, UsbiError> {
            if req != REQ_READ_RESPONSE {
                return Ok(vec![1]); // ACK
            }
            let mem = self.mem.lock().unwrap();
            let mut ptr = self.ptr.lock().unwrap();
            let out = (0..len as usize).map(|i| mem[(*ptr + i) % mem.len()]).collect();
            *ptr = (*ptr + len as usize) % mem.len();
            Ok(out)
        }
    }

    #[test]
    fn eeprom_writes_follow_the_chip_size() {
        let image: Vec<u8> = (0..1700u32).map(|i| (i * 7 + i / 256) as u8).collect();
        for (size, addr_bytes, page) in [(2048, 1, 16), (4096, 2, 32), (8192, 2, 64), (32768, 2, 64)] {
            let chip = Eeprom24::new(size, addr_bytes, page);
            let mem = chip.mem.clone();
            let cfg = UsbiConfig { eeprom_write_delay: Duration::ZERO, ..UsbiConfig::default() }
                .with_eeprom_size(size);
            let u = Usbi { ep0: Box::new(chip), backend: Backend::Nusb, cfg };
            assert!(u.write_eeprom_image(&image, &Transfer::none()).unwrap(), "{size}: verified");
            assert_eq!(mem.lock().unwrap()[..image.len()], image[..], "{size}");
        }
        // The 24C64 framing on a 24C16 writes its low address byte as data: the read-back catches it.
        let cfg =
            UsbiConfig { eeprom_size: 2048, eeprom_write_delay: Duration::ZERO, ..UsbiConfig::default() };
        let u = Usbi { ep0: Box::new(Eeprom24::new(2048, 1, 16)), backend: Backend::Nusb, cfg };
        assert!(matches!(
            u.write_eeprom_image(&image, &Transfer::none()),
            Err(UsbiError::EepromMismatch { .. })
        ));
    }

    #[test]
    fn backend_labels() {
        assert_eq!(Backend::CyUsb.driver_label(), Some("SigmaStudio driver"));
        assert_eq!(Backend::Nusb.driver_label(), cfg!(windows).then_some("WinUSB"));
    }
}
