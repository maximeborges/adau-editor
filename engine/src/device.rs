//! One interface over every way of reaching a board: the USBi ([`crate::usbi`]), SigmaStudio's
//! TCP/IP protocol ([`crate::tcp`], e.g. through a Wi-Fi bridge), and the simulator
//! ([`crate::simdev`], a board run offline).

use crate::compile::CompiledProgram;
use crate::hardware::HardwareConfig;
use crate::safeload;
use crate::simdev::{SimBoard, SimDevice};
use crate::tcp::{SigmaTcp, TcpConfig, TcpError};
use crate::usbi::{Usbi, UsbiConfig, UsbiError};
use std::sync::atomic::{AtomicBool, Ordering};

/// Progress reporting and cooperative cancellation for a long transfer (a live download or an
/// EEPROM write). The transport calls [`Transfer::report`] as bytes go out and checks
/// [`Transfer::cancelled`] between blocks / pages; a cancel stops at the next check with a
/// `Cancelled` error. The callback runs on the transfer's thread.
pub struct Transfer<'a> {
    progress: &'a (dyn Fn(usize, usize) + Sync),
    cancel: &'a AtomicBool,
}

fn no_progress(_: usize, _: usize) {}
static NEVER: AtomicBool = AtomicBool::new(false);

impl<'a> Transfer<'a> {
    /// `progress(done, total)` (bytes) and a cancel flag the caller may set from another thread.
    pub fn new(progress: &'a (dyn Fn(usize, usize) + Sync), cancel: &'a AtomicBool) -> Self {
        Transfer { progress, cancel }
    }

    /// No progress reporting, never cancelled.
    pub fn none() -> Transfer<'static> {
        Transfer { progress: &no_progress, cancel: &NEVER }
    }

    /// Report `done` of `total` bytes.
    pub fn report(&self, done: usize, total: usize) {
        (self.progress)(done.min(total), total);
    }

    /// Whether the caller asked to stop.
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

/// Where the board is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Connection {
    Usbi(UsbiConfig),
    Tcp(TcpConfig),
    /// The simulated board (shared with the editor's audio thread).
    Sim(SimBoard),
}

impl Default for Connection {
    fn default() -> Self {
        Connection::Usbi(UsbiConfig::default())
    }
}

impl Connection {
    /// Short label for status text, e.g. "USBi" or "TCP 192.168.1.20:8086".
    pub fn label(&self) -> String {
        match self {
            Connection::Usbi(_) => "USBi".into(),
            Connection::Tcp(c) => format!("TCP {}", c.endpoint()),
            Connection::Sim(_) => "Simulator".into(),
        }
    }

    /// Open a connection to the board.
    pub fn open(&self) -> Result<Box<dyn Device>, DeviceError> {
        Ok(match self {
            Connection::Usbi(c) => Box::new(crate::usbi::find(c.clone())?),
            Connection::Tcp(c) => Box::new(crate::tcp::connect(c.clone())?),
            Connection::Sim(b) => Box::new(SimDevice(b.clone())),
        })
    }
}

/// An error from either transport.
#[derive(Debug)]
pub enum DeviceError {
    Usbi(UsbiError),
    Tcp(TcpError),
    /// A request the device can't carry out as asked (e.g. safeload outside parameter RAM).
    Invalid(String),
    /// Stopped through the [`Transfer`] cancel flag (devices without their own cancel error).
    Cancelled,
}

impl DeviceError {
    /// A read-back mismatch: the link is fine, the data differed.
    pub fn is_verify(&self) -> bool {
        matches!(
            self,
            DeviceError::Usbi(UsbiError::Verify { .. } | UsbiError::EepromMismatch { .. })
                | DeviceError::Tcp(TcpError::Verify { .. } | TcpError::EepromMismatch { .. })
        )
    }

    /// The transfer was stopped through its [`Transfer`] cancel flag.
    pub fn is_cancelled(&self) -> bool {
        matches!(
            self,
            DeviceError::Usbi(UsbiError::Cancelled)
                | DeviceError::Tcp(TcpError::Cancelled)
                | DeviceError::Cancelled
        )
    }

    /// The EEPROM image didn't fit, so nothing was written.
    pub fn is_too_large(&self) -> bool {
        matches!(
            self,
            DeviceError::Usbi(UsbiError::TooLarge { .. }) | DeviceError::Tcp(TcpError::TooLarge { .. })
        )
    }

    /// The error says nothing about the link (a data mismatch, a cancel, an image too large), so an
    /// open connection can stay open.
    pub fn keeps_link(&self) -> bool {
        self.is_verify()
            || self.is_cancelled()
            || self.is_too_large()
            || matches!(self, DeviceError::Invalid(_))
    }
}

impl std::fmt::Display for DeviceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DeviceError::Usbi(e) => e.fmt(f),
            DeviceError::Tcp(e) => e.fmt(f),
            DeviceError::Invalid(m) => f.write_str(m),
            DeviceError::Cancelled => f.write_str("cancelled"),
        }
    }
}

impl std::error::Error for DeviceError {}

impl From<UsbiError> for DeviceError {
    fn from(e: UsbiError) -> Self {
        DeviceError::Usbi(e)
    }
}

impl From<TcpError> for DeviceError {
    fn from(e: TcpError) -> Self {
        DeviceError::Tcp(e)
    }
}

/// Everything the editor does with a connected board.
pub trait Device: Send {
    /// Load `prog` (+ the hardware register setup) into the DSP's RAM and run it.
    fn download_live_with(&self, prog: &CompiledProgram, hw: &HardwareConfig) -> Result<(), DeviceError> {
        self.download_live_tracked(prog, hw, &Transfer::none())
    }
    /// As [`Device::download_live_with`], reporting progress and stopping at the next block when
    /// `t` is cancelled (the core is then left stopped).
    fn download_live_tracked(
        &self,
        prog: &CompiledProgram,
        hw: &HardwareConfig,
        t: &Transfer,
    ) -> Result<(), DeviceError>;
    /// Write the self-boot image ([`CompiledProgram::eeprom_image`]) to the EEPROM and read all of it
    /// back. `Ok(true)` = verified; `Ok(false)` = written, but the EEPROM can't be read back here; a
    /// read-back that differs is an error naming the first differing offset.
    fn write_eeprom_with(&self, prog: &CompiledProgram, hw: &HardwareConfig) -> Result<bool, DeviceError> {
        self.write_eeprom_tracked(prog, hw, &Transfer::none())
    }
    /// As [`Device::write_eeprom_with`], reporting progress (written + read-back bytes) and stopping
    /// at the next page when `t` is cancelled (the EEPROM is then left incomplete).
    fn write_eeprom_tracked(
        &self,
        prog: &CompiledProgram,
        hw: &HardwareConfig,
        t: &Transfer,
    ) -> Result<bool, DeviceError>;
    /// Write changed param-RAM words (live tuning), directly.
    fn write_param_words(&self, words: &[(u16, [u8; 4])]) -> Result<(), DeviceError>;
    /// Write `data` to the DSP control-port register `reg`.
    fn write_register(&self, reg: u16, data: &[u8]) -> Result<(), DeviceError>;
    /// Write changed param-RAM words through the ADAU1701 safeload registers, one transfer per
    /// batch (each ≤ 5 words, landing in one audio frame; build them with
    /// [`crate::safeload::Groups::batches`] so no filter is split). `core` is the core-control
    /// value the DSP is running with; it is rewritten with only the IST bit added. See
    /// [`crate::safeload`].
    fn safeload_param_words(&self, batches: &[safeload::Batch], core: u16) -> Result<(), DeviceError> {
        for w in safeload::plan(batches, core).map_err(DeviceError::Invalid)? {
            self.write_register(w.reg, &w.data)?;
        }
        Ok(())
    }
    /// Read one param-RAM word per address (meters / readback).
    fn read_words(&self, addrs: &[u16]) -> Result<Vec<[u8; 4]>, DeviceError>;
    /// Read back the first `count` program-RAM words.
    fn read_program_words(&self, count: usize) -> Result<Vec<[u8; 5]>, DeviceError>;
    /// Read back the first `count` param-RAM words.
    fn read_param_words(&self, count: usize) -> Result<Vec<[u8; 4]>, DeviceError>;
    /// Id of the link to the DSP. When it changes, whatever was known about the DSP's RAM may be
    /// stale (the board may have been reset in between). Constant for links whose re-opening
    /// can't reset the DSP; SigmaTCP gives each stream its own ([`SigmaTcp::link_id`]).
    fn link_id(&self) -> u64 {
        0
    }
}

impl Device for Usbi {
    fn download_live_tracked(
        &self,
        prog: &CompiledProgram,
        hw: &HardwareConfig,
        t: &Transfer,
    ) -> Result<(), DeviceError> {
        Ok(Usbi::download_live_tracked(self, prog, hw, t)?)
    }
    fn write_eeprom_tracked(
        &self,
        prog: &CompiledProgram,
        hw: &HardwareConfig,
        t: &Transfer,
    ) -> Result<bool, DeviceError> {
        Ok(Usbi::write_eeprom_tracked(self, prog, hw, t)?)
    }
    fn write_param_words(&self, words: &[(u16, [u8; 4])]) -> Result<(), DeviceError> {
        Ok(Usbi::write_param_words(self, words)?)
    }
    fn write_register(&self, reg: u16, data: &[u8]) -> Result<(), DeviceError> {
        Ok(Usbi::write_register(self, reg, data)?)
    }
    fn read_words(&self, addrs: &[u16]) -> Result<Vec<[u8; 4]>, DeviceError> {
        Ok(Usbi::read_words(self, addrs)?)
    }
    fn read_program_words(&self, count: usize) -> Result<Vec<[u8; 5]>, DeviceError> {
        Ok(Usbi::read_program_words(self, count)?)
    }
    fn read_param_words(&self, count: usize) -> Result<Vec<[u8; 4]>, DeviceError> {
        Ok(Usbi::read_param_words(self, count)?)
    }
}

impl Device for SigmaTcp {
    fn download_live_tracked(
        &self,
        prog: &CompiledProgram,
        hw: &HardwareConfig,
        t: &Transfer,
    ) -> Result<(), DeviceError> {
        Ok(SigmaTcp::download_live_tracked(self, prog, hw, t)?)
    }
    fn write_eeprom_tracked(
        &self,
        prog: &CompiledProgram,
        hw: &HardwareConfig,
        t: &Transfer,
    ) -> Result<bool, DeviceError> {
        Ok(SigmaTcp::write_eeprom_tracked(self, prog, hw, t)?)
    }
    fn write_param_words(&self, words: &[(u16, [u8; 4])]) -> Result<(), DeviceError> {
        Ok(SigmaTcp::write_param_words(self, words)?)
    }
    fn write_register(&self, reg: u16, data: &[u8]) -> Result<(), DeviceError> {
        Ok(SigmaTcp::write_register(self, reg, data)?)
    }
    fn safeload_param_words(&self, batches: &[safeload::Batch], core: u16) -> Result<(), DeviceError> {
        let plan = |b: &[safeload::Batch]| safeload::plan(b, core).map_err(DeviceError::Invalid);
        if !self.config().server_safeload {
            for w in plan(batches)? {
                self.write_register(w.reg, &w.data)?;
            }
            return Ok(());
        }
        // The server safeloads each frame on its own, so one frame carries one batch. A frame
        // holds consecutive addresses only: a batch that isn't one run is safeloaded from here.
        plan(batches)?; // validates every batch first
        for batch in batches.iter().filter(|b| !b.is_empty()) {
            if crate::usbi::coalesce_param_bursts(batch).len() == 1 {
                self.write_param_words_server_safeload(batch)?;
            } else {
                for w in plan(std::slice::from_ref(batch))? {
                    self.write_register(w.reg, &w.data)?;
                }
            }
        }
        Ok(())
    }
    fn read_words(&self, addrs: &[u16]) -> Result<Vec<[u8; 4]>, DeviceError> {
        Ok(SigmaTcp::read_words(self, addrs)?)
    }
    fn read_program_words(&self, count: usize) -> Result<Vec<[u8; 5]>, DeviceError> {
        Ok(SigmaTcp::read_program_words(self, count)?)
    }
    fn read_param_words(&self, count: usize) -> Result<Vec<[u8; 4]>, DeviceError> {
        Ok(SigmaTcp::read_param_words(self, count)?)
    }
    fn link_id(&self) -> u64 {
        SigmaTcp::link_id(self)
    }
}
