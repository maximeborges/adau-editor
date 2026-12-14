//! Driving an ADAU1701 over TCP/IP with SigmaStudio's "TCPIP" channel protocol (a.k.a. SigmaTCP),
//! e.g. through a Wi-Fi bridge (an ESP32 that turns the frames into I2C transactions).
//!
//! The wire format matches SigmaStudio 4.7's own `TCPIP.dll`, determined by analysing SigmaStudio
//! for interoperability (see docs/FLASHING.md "TCP/IP (SigmaTCP) transport"). SigmaStudio has two framings:
//!
//! * [`Framing::Classic`] — its ADAU1701 driver (`ADAU1701EB_TCPIP`):
//!   write `[0x09][safeload][channel][total_len u16][chip][data_len u16][addr u16] + data`,
//!   read `[0x0A][total_len u16 = 8][chip][len u16][addr u16]`. SigmaStudio never actually receives
//!   the read reply on this path; it expects `[0x0B][..][..][status] + data`, which is what we read.
//! * [`Framing::Extended`] — its ADAU145x drivers and HiFiBerry's open-source SigmaTCP server:
//!   the same fields with 32-bit lengths and a 14-byte header; read
//!   `[0x0A][total_len u32 = 14][chip][len u32][addr u16][0][0]`, reply
//!   `[0x0B][..4][chip][len u32][addr u16][status][0] + data`.
//!
//! All integers are big-endian. Default port 8086. The DSP is addressed by its 8-bit I2C write
//! address as SigmaStudio's I2C chip address (`0x68` for the ADAU1701 at 7-bit `0x34`); writes to
//! the self-boot EEPROM's address (`0xA0`) carry the EEPROM's internal byte address in `addr`.

use crate::compile::CompiledProgram;
use crate::device::Transfer;
use crate::download;
use crate::hardware::HardwareConfig;
use crate::usbi::coalesce_param_bursts;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Mutex;
use std::time::Duration;

/// SigmaStudio's default SigmaTCP port.
pub const DEFAULT_PORT: u16 = 8086;

/// Packet sent by SigmaStudio right after connecting (`RegisterASAPConnection`).
pub const REGISTRATION: [u8; 11] = [27, 0, 64, 6, 0, 1, 1, 1, 0, 0, 1];

const CMD_DELAY: u8 = 0x04;
const CMD_WRITE: u8 = 0x09;
const CMD_READ: u8 = 0x0A;
const CMD_READ_REPLY: u8 = 0x0B;

/// Which SigmaStudio TCP framing the server speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Framing {
    /// SigmaStudio's ADAU1701 driver: 10-byte write / 8-byte read headers, 16-bit lengths.
    Classic,
    /// SigmaStudio's ADAU145x driver and HiFiBerry SigmaTCP: 14-byte headers, 32-bit lengths.
    Extended,
}

impl Framing {
    fn write_header_len(self) -> usize {
        match self {
            Framing::Classic => 10,
            Framing::Extended => 14,
        }
    }
}

/// Connection + target settings for a SigmaTCP server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TcpConfig {
    pub host: String,
    pub port: u16,
    pub framing: Framing,
    /// SigmaStudio "channel" byte (the IC's position on the channel; 0 for a single DSP).
    pub channel: u8,
    /// Chip address used for DSP writes/reads (8-bit I2C write address, SigmaStudio convention).
    pub chip_addr_dsp: u8,
    /// Chip address used for self-boot EEPROM writes/reads (8-bit I2C write address).
    pub chip_addr_eeprom: u8,
    /// Largest frame (header + data) sent in one write; SigmaStudio's default is 1500.
    pub buffer_size: usize,
    /// EEPROM page size: one write frame never crosses a page boundary (24LCxx: 32 or 64).
    pub eeprom_page_size: usize,
    /// Pause after each EEPROM page write, for bridges that forward without waiting for the write
    /// cycle themselves. 0 by default (the bridge owns the I2C timing).
    pub eeprom_write_delay: Duration,
    /// Send SigmaStudio's connect packet ([`REGISTRATION`]) after connecting.
    pub send_registration: bool,
    /// Safeload by sending a write with the frame's safeload byte set (what SigmaStudio's TCP
    /// drivers do: the board-side server performs the safeload) instead of writing the safeload
    /// registers explicitly. Off by default: explicit register writes work through any server that
    /// simply forwards writes to the DSP.
    pub server_safeload: bool,
    pub connect_timeout: Duration,
    pub io_timeout: Duration,
    /// Self-boot EEPROM capacity in bytes: a larger image is refused before anything is sent.
    /// Default 8192 (24C64).
    pub eeprom_size: usize,
}

impl TcpConfig {
    pub fn new(host: impl Into<String>, port: u16, framing: Framing) -> Self {
        TcpConfig {
            host: host.into(),
            port,
            framing,
            channel: 0,
            chip_addr_dsp: 0x68,
            chip_addr_eeprom: 0xA0,
            buffer_size: 1500,
            eeprom_page_size: 64,
            eeprom_write_delay: Duration::ZERO,
            // HiFiBerry's server would swallow it together with the next frame.
            send_registration: framing == Framing::Classic,
            server_safeload: false,
            connect_timeout: Duration::from_secs(3),
            io_timeout: Duration::from_secs(2),
            eeprom_size: crate::usbi::DEFAULT_EEPROM_SIZE,
        }
    }

    /// Set the EEPROM capacity and the page size of a 24Cxx chip that size
    /// ([`download::eeprom_geometry`]). The internal-address width is the bridge's business: the
    /// frame carries a 16-bit address.
    pub fn with_eeprom_size(mut self, size: usize) -> Self {
        self.eeprom_page_size = download::eeprom_geometry(size).1;
        self.eeprom_size = size;
        self
    }

    /// `host:port` for display.
    pub fn endpoint(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

/// Errors from a SigmaTCP connection.
#[derive(Debug)]
pub enum TcpError {
    /// Couldn't resolve or connect to `endpoint`.
    Connect { endpoint: String, reason: String },
    /// The connection failed or timed out mid-transfer.
    Io(std::io::Error),
    /// The server's reply didn't follow the protocol.
    Protocol(String),
    /// The server reported a failed read.
    Status { addr: u16, status: u8 },
    /// Read-back after a download didn't match what was written.
    Verify { address: u32, expected: Vec<u8>, got: Vec<u8> },
    /// The transfer was cancelled (between frames / pages).
    Cancelled,
    /// The self-boot image doesn't fit the configured EEPROM; nothing was written.
    TooLarge { len: usize, capacity: usize },
    /// The EEPROM read back differently from what was written, first at byte `offset`.
    EepromMismatch { offset: usize, expected: u8, got: Option<u8> },
}

impl TcpError {
    /// Whether the stream may be out of step with the server after this error (a timeout can leave
    /// a late reply in flight; a broken frame leaves the rest of it): the connection is dropped and
    /// re-opened on the next use.
    fn breaks_stream(&self) -> bool {
        matches!(self, TcpError::Io(_) | TcpError::Protocol(_))
    }
}

impl std::fmt::Display for TcpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TcpError::Connect { endpoint, reason } => write!(f, "can't connect to {endpoint}: {reason}"),
            TcpError::Io(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                write!(f, "timed out waiting for the board")
            }
            TcpError::Io(e) if e.kind() == std::io::ErrorKind::TimedOut => {
                write!(f, "timed out waiting for the board")
            }
            TcpError::Io(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                write!(f, "the board closed the connection")
            }
            TcpError::Io(e) => write!(f, "network error: {e}"),
            TcpError::Protocol(m) => write!(f, "unexpected reply from the board: {m}"),
            TcpError::Status { addr, status } => {
                write!(f, "the board reported read error {status} at {addr:#06x}")
            }
            TcpError::Verify { address, expected, got } => write!(
                f,
                "read-back mismatch at {address:#06x} (expected {:02x?}, got {:02x?})",
                &expected[..expected.len().min(8)],
                &got[..got.len().min(8)]
            ),
            TcpError::Cancelled => write!(f, "cancelled"),
            TcpError::TooLarge { len, capacity } => {
                f.write_str(&download::check_eeprom_capacity(*len, *capacity).unwrap_err())
            }
            TcpError::EepromMismatch { offset, expected, got } => {
                f.write_str(&download::eeprom_mismatch_message(*offset, *expected, *got))
            }
        }
    }
}

impl std::error::Error for TcpError {}

impl From<std::io::Error> for TcpError {
    fn from(e: std::io::Error) -> Self {
        TcpError::Io(e)
    }
}

/// Encode one write frame.
pub fn encode_write(
    framing: Framing,
    safeload: bool,
    channel: u8,
    chip: u8,
    addr: u16,
    data: &[u8],
) -> Vec<u8> {
    let mut p = Vec::with_capacity(framing.write_header_len() + data.len());
    p.extend([CMD_WRITE, safeload as u8, channel]);
    let total = framing.write_header_len() + data.len();
    match framing {
        Framing::Classic => {
            p.extend((total as u16).to_be_bytes());
            p.push(chip);
            p.extend((data.len() as u16).to_be_bytes());
        }
        Framing::Extended => {
            p.extend((total as u32).to_be_bytes());
            p.push(chip);
            p.extend((data.len() as u32).to_be_bytes());
        }
    }
    p.extend(addr.to_be_bytes());
    p.extend_from_slice(data);
    p
}

/// Encode one read request.
pub fn encode_read(framing: Framing, chip: u8, addr: u16, len: usize) -> Vec<u8> {
    let mut p = vec![CMD_READ];
    match framing {
        Framing::Classic => {
            p.extend(8u16.to_be_bytes());
            p.push(chip);
            p.extend((len as u16).to_be_bytes());
            p.extend(addr.to_be_bytes());
        }
        Framing::Extended => {
            p.extend(14u32.to_be_bytes());
            p.push(chip);
            p.extend((len as u32).to_be_bytes());
            p.extend(addr.to_be_bytes());
            p.extend([0, 0]);
        }
    }
    p
}

/// Encode a delay frame (`[0x04][µs]`, as SigmaStudio's `WriteWait`).
pub fn encode_delay(micros: u8) -> Vec<u8> {
    vec![CMD_DELAY, micros]
}

/// Word size of a control-port address (bytes per auto-increment step).
fn word_size(addr: u16) -> usize {
    if (addr as u32) < download::addr::PROGRAM_RAM {
        4
    } else if (addr as u32) < download::addr::REGISTERS {
        5
    } else {
        1
    }
}

/// A connected SigmaTCP client.
///
/// Every request goes through `SigmaTcp::io`: on an I/O error or timeout (or a reply that doesn't
/// follow the protocol) the stream is dropped, because a late reply would otherwise be read as the
/// answer to the next request. The next use connects again.
pub struct SigmaTcp {
    stream: Mutex<Option<TcpStream>>,
    cfg: TcpConfig,
    /// Id of the stream now open (a new one each time it is opened; see [`SigmaTcp::link_id`]).
    link: std::sync::atomic::AtomicU64,
}

/// Source of stream ids, unique for the whole process.
static NEXT_LINK: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn new_link_id() -> u64 {
    NEXT_LINK.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Open a stream to the server described by `cfg` (and send the registration packet if set).
fn open_stream(cfg: &TcpConfig) -> Result<TcpStream, TcpError> {
    let endpoint = cfg.endpoint();
    let fail = |reason: String| TcpError::Connect { endpoint: endpoint.clone(), reason };
    let addrs: Vec<_> =
        (cfg.host.as_str(), cfg.port).to_socket_addrs().map_err(|e| fail(e.to_string()))?.collect();
    let mut last = "no address".to_string();
    for a in addrs {
        match TcpStream::connect_timeout(&a, cfg.connect_timeout) {
            Ok(stream) => {
                stream.set_read_timeout(Some(cfg.io_timeout))?;
                stream.set_write_timeout(Some(cfg.io_timeout))?;
                stream.set_nodelay(true)?;
                if cfg.send_registration {
                    (&stream).write_all(&REGISTRATION)?;
                }
                return Ok(stream);
            }
            Err(e) => last = e.to_string(),
        }
    }
    Err(fail(last))
}

/// Connect to the server described by `cfg`.
pub fn connect(cfg: TcpConfig) -> Result<SigmaTcp, TcpError> {
    let stream = open_stream(&cfg)?;
    Ok(SigmaTcp { stream: Mutex::new(Some(stream)), cfg, link: new_link_id().into() })
}

impl SigmaTcp {
    pub fn config(&self) -> &TcpConfig {
        &self.cfg
    }

    /// Id of the current connection: it changes whenever the stream is re-opened (after an I/O
    /// error). A server may reset the DSP when a client goes away (an ESP32 bridge reloads its
    /// stored image, say), so what the DSP holds is only known for the connection it was written on.
    pub fn link_id(&self) -> u64 {
        self.link.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Whether the stream is open (it is dropped after an I/O error and re-opened on the next use).
    pub fn is_connected(&self) -> bool {
        self.stream.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    /// Run one request/response exchange on the stream, (re)connecting first if it was dropped.
    /// An error that may leave the stream out of step drops it ([`TcpError::breaks_stream`]).
    fn io<T>(&self, f: impl FnOnce(&TcpStream) -> Result<T, TcpError>) -> Result<T, TcpError> {
        let mut guard = self.stream.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(open_stream(&self.cfg)?);
            self.link.store(new_link_id(), std::sync::atomic::Ordering::Relaxed);
        }
        let res = f(guard.as_ref().expect("just opened"));
        if res.as_ref().is_err_and(TcpError::breaks_stream) {
            if let Some(s) = guard.take() {
                let _ = s.shutdown(std::net::Shutdown::Both);
            }
        }
        res
    }

    fn send(&self, frame: &[u8]) -> Result<(), TcpError> {
        self.io(|mut s| Ok(s.write_all(frame)?))
    }

    /// Send a delay frame.
    pub fn delay(&self, micros: u8) -> Result<(), TcpError> {
        self.send(&encode_delay(micros))
    }

    /// Write `data` starting at `addr` on `chip`, split into frames of at most `buffer_size` bytes
    /// on whole control-port words; the address advances by words per frame.
    fn write_to(&self, chip: u8, addr: u16, data: &[u8]) -> Result<(), TcpError> {
        self.write_to_hooked(chip, addr, data, &mut |_| Ok(()))
    }

    /// As [`Self::write_to`], calling `before(bytes_done)` ahead of every frame (progress +
    /// cancellation; an error stops before that frame).
    fn write_to_hooked(
        &self,
        chip: u8,
        mut addr: u16,
        data: &[u8],
        before: &mut dyn FnMut(usize) -> Result<(), TcpError>,
    ) -> Result<(), TcpError> {
        let ws = word_size(addr);
        let room = self.cfg.buffer_size.saturating_sub(self.cfg.framing.write_header_len());
        let per_frame = (room / ws).max(1) * ws;
        for (i, chunk) in data.chunks(per_frame).enumerate() {
            before(i * per_frame)?;
            self.send(&encode_write(self.cfg.framing, false, self.cfg.channel, chip, addr, chunk))?;
            addr = addr.wrapping_add(chunk.len().div_ceil(ws) as u16);
        }
        Ok(())
    }

    /// Write `data` to the DSP's control port at `reg`.
    pub fn write_register(&self, reg: u16, data: &[u8]) -> Result<(), TcpError> {
        self.write_to(self.cfg.chip_addr_dsp, reg, data)
    }

    /// One read request + reply, as one exchange (see [`Self::io`]).
    fn read_from(&self, chip: u8, addr: u16, len: usize) -> Result<Vec<u8>, TcpError> {
        let (header_len, status_at) = match self.cfg.framing {
            Framing::Classic => (4, 3),
            Framing::Extended => (14, 12),
        };
        self.io(|mut s| {
            s.write_all(&encode_read(self.cfg.framing, chip, addr, len))?;
            let mut header = vec![0u8; header_len];
            s.read_exact(&mut header)?;
            if header[0] != CMD_READ_REPLY {
                return Err(TcpError::Protocol(format!(
                    "expected a read reply (0x0B), got {:#04x}",
                    header[0]
                )));
            }
            let mut data = vec![0u8; len];
            s.read_exact(&mut data)?;
            if header[status_at] != 0 {
                return Err(TcpError::Status { addr, status: header[status_at] });
            }
            Ok(data)
        })
    }

    /// Read `len` bytes from the DSP's control port at `reg`.
    pub fn read_register(&self, reg: u16, len: usize) -> Result<Vec<u8>, TcpError> {
        self.read_from(self.cfg.chip_addr_dsp, reg, len)
    }

    /// Safeload changed param-RAM words by sending them with the frame's safeload byte set
    /// (consecutive addresses coalesced; the server performs the safeload — see
    /// [`TcpConfig::server_safeload`]).
    pub fn write_param_words_server_safeload(&self, words: &[(u16, [u8; 4])]) -> Result<(), TcpError> {
        let chip = self.cfg.chip_addr_dsp;
        let room = self.cfg.buffer_size.saturating_sub(self.cfg.framing.write_header_len());
        let per_frame = (room / 4).max(1) * 4;
        for (start, data) in coalesce_param_bursts(words) {
            let mut addr = start;
            for chunk in data.chunks(per_frame) {
                self.send(&encode_write(self.cfg.framing, true, self.cfg.channel, chip, addr, chunk))?;
                addr = addr.wrapping_add((chunk.len() / 4) as u16);
            }
        }
        Ok(())
    }

    /// Write changed param-RAM words (consecutive addresses coalesced into one frame).
    pub fn write_param_words(&self, words: &[(u16, [u8; 4])]) -> Result<(), TcpError> {
        for (start, data) in coalesce_param_bursts(words) {
            self.write_register(start, &data)?;
        }
        Ok(())
    }

    /// Read one 4-byte param-RAM word per address.
    pub fn read_words(&self, addrs: &[u16]) -> Result<Vec<[u8; 4]>, TcpError> {
        addrs.iter().map(|&a| self.read_register(a, 4).map(|w| [w[0], w[1], w[2], w[3]])).collect()
    }

    /// Read `count` consecutive words of `size` bytes from `base`, in bursts that fit the buffer.
    fn read_burst(&self, base: u16, count: usize, size: usize) -> Result<Vec<u8>, TcpError> {
        let per = (self.cfg.buffer_size / size).clamp(1, 64);
        let mut out = Vec::with_capacity(count * size);
        let mut done = 0;
        while done < count {
            let n = per.min(count - done);
            out.extend(self.read_register(base + done as u16, n * size)?);
            done += n;
        }
        Ok(out)
    }

    /// Read back `count` program-RAM words.
    pub fn read_program_words(&self, count: usize) -> Result<Vec<[u8; 5]>, TcpError> {
        let b = self.read_burst(download::addr::PROGRAM_RAM as u16, count, 5)?;
        Ok(b.as_chunks::<5>().0.to_vec())
    }

    /// Read back `count` param-RAM words.
    pub fn read_param_words(&self, count: usize) -> Result<Vec<[u8; 4]>, TcpError> {
        let b = self.read_burst(download::addr::PARAM_RAM as u16, count, 4)?;
        Ok(b.as_chunks::<4>().0.to_vec())
    }

    /// Load and run `prog` in the DSP's RAM: replay the boot image's blocks as control-port writes,
    /// then read back the first word of each RAM block. A server without read support skips the
    /// check (as on the USBi); a read that times out also drops the connection, so a late reply
    /// can't be taken for a later request's.
    pub fn download_live_with(&self, prog: &CompiledProgram, hw: &HardwareConfig) -> Result<(), TcpError> {
        self.download_live_tracked(prog, hw, &Transfer::none())
    }

    /// As [`Self::download_live_with`], reporting progress (bytes written) and checking `t`'s
    /// cancel flag before every frame ([`TcpError::Cancelled`]; the core is left stopped).
    pub fn download_live_tracked(
        &self,
        prog: &CompiledProgram,
        hw: &HardwareConfig,
        t: &Transfer,
    ) -> Result<(), TcpError> {
        let image = prog.boot_image_with(prog.coeff_used.max(1) as usize, hw);
        let blocks = download::decode_blocks(&image).map_err(TcpError::Protocol)?;
        let total: usize = blocks.iter().map(|b| b.data.len()).sum();
        let mut base = 0usize;
        t.report(0, total);
        for b in &blocks {
            self.write_to_hooked(self.cfg.chip_addr_dsp, b.address as u16, &b.data, &mut |done| {
                t.report(base + done, total);
                if t.cancelled() {
                    Err(TcpError::Cancelled)
                } else {
                    Ok(())
                }
            })?;
            base += b.data.len();
            t.report(base, total);
        }
        for b in blocks.iter().filter(|b| b.address < download::addr::REGISTERS) {
            let n = b.data.len().min(word_size(b.address as u16));
            match self.read_register(b.address as u16, n) {
                Ok(got) if got != b.data[..n] => {
                    return Err(TcpError::Verify { address: b.address, expected: b.data[..n].to_vec(), got });
                }
                Ok(_) => {}
                // No read support (or no answer): skip the check. A timeout has dropped the stream.
                Err(_) => break,
            }
        }
        Ok(())
    }

    /// Write the self-boot image ([`CompiledProgram::eeprom_image`]) to the EEPROM chip address in
    /// page-aligned frames (the frame's address field is the EEPROM byte address), then read all of
    /// it back. `Ok(true)` = verified, `Ok(false)` = written but the server doesn't answer EEPROM
    /// reads; a difference is [`TcpError::EepromMismatch`]. An image larger than
    /// [`TcpConfig::eeprom_size`] is refused before anything is sent.
    pub fn write_eeprom_with(&self, prog: &CompiledProgram, hw: &HardwareConfig) -> Result<bool, TcpError> {
        self.write_eeprom_tracked(prog, hw, &Transfer::none())
    }

    /// As [`Self::write_eeprom_with`], reporting progress (bytes written, then read back; the total
    /// is twice the image) and checking `t`'s cancel flag before every page frame.
    pub fn write_eeprom_tracked(
        &self,
        prog: &CompiledProgram,
        hw: &HardwareConfig,
        t: &Transfer,
    ) -> Result<bool, TcpError> {
        self.write_eeprom_image(&prog.eeprom_image(hw), t)
    }

    /// Write a ready-made self-boot `image` to the EEPROM (see [`Self::write_eeprom_tracked`]).
    pub fn write_eeprom_image(&self, image: &[u8], t: &Transfer) -> Result<bool, TcpError> {
        if download::check_eeprom_capacity(image.len(), self.cfg.eeprom_size).is_err() {
            return Err(TcpError::TooLarge { len: image.len(), capacity: self.cfg.eeprom_size });
        }
        let chip = self.cfg.chip_addr_eeprom;
        let total = image.len() * 2;
        t.report(0, total);
        let room = self.cfg.buffer_size.saturating_sub(self.cfg.framing.write_header_len()).max(1);
        for (off, n) in download::eeprom_write_chunks(image.len(), self.cfg.eeprom_page_size, room) {
            if t.cancelled() {
                return Err(TcpError::Cancelled);
            }
            let f = encode_write(
                self.cfg.framing,
                false,
                self.cfg.channel,
                chip,
                off as u16,
                &image[off..off + n],
            );
            self.send(&f)?;
            if !self.cfg.eeprom_write_delay.is_zero() {
                std::thread::sleep(self.cfg.eeprom_write_delay);
            }
            t.report(off + n, total);
        }
        // Read everything back. A first read that fails = the server can't read the EEPROM
        // ("written, unverified"); a later failure is a link error.
        let chunk = self.cfg.buffer_size.clamp(1, 256);
        let mut read = Vec::with_capacity(image.len());
        while read.len() < image.len() {
            let off = read.len();
            let n = chunk.min(image.len() - off);
            match self.read_from(chip, off as u16, n) {
                Ok(got) => read.extend(got),
                Err(_) if off == 0 => return Ok(false),
                Err(e) => return Err(e),
            }
            t.report(image.len() + read.len(), total);
        }
        match download::first_mismatch(image, &read) {
            Some(offset) => Err(TcpError::EepromMismatch {
                offset,
                expected: image[offset],
                got: read.get(offset).copied(),
            }),
            None => Ok(true),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classic_write_frame_matches_sigmastudio_1701_driver() {
        // ADAU1701EB_TCPIP.WriteData: [9][0][ch][len16 of header+data][chip][n16][addr16] + data.
        let f = encode_write(Framing::Classic, false, 0, 0x68, 0x0400, &[1, 2, 3, 4, 5]);
        assert_eq!(f, [9, 0, 0, 0, 15, 0x68, 0, 5, 0x04, 0x00, 1, 2, 3, 4, 5]);
        let s = encode_write(Framing::Classic, true, 2, 0x68, 0x0010, &[0xAA; 4]);
        assert_eq!(&s[..10], &[9, 1, 2, 0, 14, 0x68, 0, 4, 0x00, 0x10]);
    }

    #[test]
    fn extended_frames_match_sigmastudio_145x_and_hifiberry() {
        let f = encode_write(Framing::Extended, false, 0, 1, 0x1234, &[9, 8]);
        assert_eq!(f, [9, 0, 0, 0, 0, 0, 16, 1, 0, 0, 0, 2, 0x12, 0x34, 9, 8]);
        // HiFiBerry client read_request: [4] = 14, len at 8..10, addr at 10..12, 14 bytes total.
        let r = encode_read(Framing::Extended, 0, 0x0102, 20);
        assert_eq!(r, [10, 0, 0, 0, 14, 0, 0, 0, 0, 20, 0x01, 0x02, 0, 0]);
    }

    #[test]
    fn classic_read_and_delay_frames() {
        assert_eq!(encode_read(Framing::Classic, 0x68, 0x0005, 4), [10, 0, 8, 0x68, 0, 4, 0, 5]);
        assert_eq!(encode_delay(200), [4, 200]);
    }
}
