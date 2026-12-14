//! The SigmaTCP transport against an in-process mock server that emulates an ADAU1701 (param /
//! program RAM, control registers) and a self-boot EEPROM behind SigmaStudio's TCP/IP framing.

use sigma100::compile::{compile_ic, CompiledProgram};
use sigma100::device::{Connection, Device, DeviceError, Transfer};
use sigma100::download;
use sigma100::hardware::HardwareConfig;
use sigma100::schematic::{Boundary, Ic, PinRef};
use sigma100::tcp::{self, Framing, TcpConfig, TcpError};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const DSP: u8 = 0x68;
const EEPROM: u8 = 0xA0;

/// How the mock answers reads.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Reply {
    Normal,
    BadStatus,
    WrongCommand,
    Silent,
    /// EEPROM reads come back with the byte at this offset flipped.
    CorruptEeprom(u16),
}

#[derive(Default)]
struct Mock {
    /// Every frame received, verbatim.
    frames: Vec<Vec<u8>>,
    /// (chip, address) → stored word bytes.
    mem: HashMap<(u8, u16), Vec<u8>>,
    /// Safeload slots (datasheet behaviour): staged 5-byte data, staged target address, and whether
    /// the slot was written since the last transfer.
    sl_data: [Option<Vec<u8>>; 5],
    sl_addr: [u16; 5],
    /// Number of safeload transfers performed (IST writes).
    safeloads: usize,
}

fn word_size(chip: u8, addr: u16) -> usize {
    if chip == EEPROM || addr >= 0x0800 {
        1
    } else if addr >= 0x0400 {
        5
    } else {
        4
    }
}

impl Mock {
    fn store(&mut self, chip: u8, addr: u16, data: &[u8]) {
        if chip == DSP {
            match (addr, data.len()) {
                (0x0810..=0x0814, 5) => self.sl_data[(addr - 0x0810) as usize] = Some(data.to_vec()),
                (0x0815..=0x0819, 2) => self.sl_addr[(addr - 0x0815) as usize] = be(data) as u16,
                (0x081C, 2) if data[1] & 0x20 != 0 => {
                    // IST: copy only the slots written since the last transfer, then clear them.
                    for i in 0..5 {
                        if let Some(d) = self.sl_data[i].take() {
                            self.mem.insert((DSP, self.sl_addr[i]), d[1..].to_vec());
                        }
                    }
                    self.safeloads += 1;
                }
                _ => {}
            }
        }
        let ws = word_size(chip, addr);
        for (i, w) in data.chunks(ws).enumerate() {
            self.mem.insert((chip, addr + i as u16), w.to_vec());
        }
    }

    fn load(&self, chip: u8, addr: u16, len: usize) -> Vec<u8> {
        let ws = word_size(chip, addr);
        let mut out = Vec::new();
        let mut a = addr;
        while out.len() < len {
            out.extend(self.mem.get(&(chip, a)).cloned().unwrap_or_else(|| vec![0; ws]));
            a += 1;
        }
        out.truncate(len);
        out
    }
}

fn be(b: &[u8]) -> usize {
    b.iter().fold(0, |acc, &x| (acc << 8) | x as usize)
}

/// Serve one connection; returns the port and the shared mock state.
fn spawn_mock(framing: Framing, reply: Reply) -> (u16, Arc<Mutex<Mock>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let state = Arc::new(Mutex::new(Mock::default()));
    let st = state.clone();
    std::thread::spawn(move || {
        let Ok((mut s, _)) = listener.accept() else { return };
        let _ = serve(&mut s, framing, reply, &st);
    });
    (port, state)
}

fn serve(s: &mut TcpStream, framing: Framing, reply: Reply, st: &Mutex<Mock>) -> std::io::Result<()> {
    loop {
        let mut cmd = [0u8; 1];
        if s.read(&mut cmd)? == 0 {
            return Ok(());
        }
        let mut frame = vec![cmd[0]];
        let mut take = |n: usize, frame: &mut Vec<u8>| -> std::io::Result<Vec<u8>> {
            let mut b = vec![0u8; n];
            s.read_exact(&mut b)?;
            frame.extend(&b);
            Ok(b)
        };
        match cmd[0] {
            27 => {
                take(10, &mut frame)?;
                st.lock().unwrap().frames.push(frame);
            }
            0x04 => {
                take(1, &mut frame)?;
                st.lock().unwrap().frames.push(frame);
            }
            0x09 => {
                let (chip, len, addr) = match framing {
                    Framing::Classic => {
                        let h = take(9, &mut frame)?;
                        (h[4], be(&h[5..7]), be(&h[7..9]) as u16)
                    }
                    Framing::Extended => {
                        let h = take(13, &mut frame)?;
                        (h[6], be(&h[7..11]), be(&h[11..13]) as u16)
                    }
                };
                let data = take(len, &mut frame)?;
                let mut m = st.lock().unwrap();
                m.store(chip, addr, &data);
                m.frames.push(frame);
            }
            0x0A => {
                let (chip, len, addr) = match framing {
                    Framing::Classic => {
                        let h = take(7, &mut frame)?;
                        (h[2], be(&h[3..5]), be(&h[5..7]) as u16)
                    }
                    Framing::Extended => {
                        let h = take(13, &mut frame)?;
                        (h[4], be(&h[5..9]), be(&h[9..11]) as u16)
                    }
                };
                let mut data = {
                    let mut m = st.lock().unwrap();
                    m.frames.push(frame);
                    m.load(chip, addr, len)
                };
                if let Reply::CorruptEeprom(at) = reply {
                    if chip == EEPROM && (addr..addr + len as u16).contains(&at) {
                        data[(at - addr) as usize] ^= 0xFF;
                    }
                }
                let status = if reply == Reply::BadStatus { 3 } else { 0 };
                let first = if reply == Reply::WrongCommand { 0x0C } else { 0x0B };
                let mut out = match framing {
                    Framing::Classic => vec![first, 0, 0, status],
                    Framing::Extended => {
                        // HiFiBerry `_response_packet`: [4] = 14, [5] = chip, len at 6..10, addr 10..12.
                        let mut h = vec![first, 0, 0, 0, 14, chip];
                        h.extend((len as u32).to_be_bytes());
                        h.extend(addr.to_be_bytes());
                        h.extend([status, 0]);
                        h
                    }
                };
                out.extend(data);
                if reply != Reply::Silent {
                    s.write_all(&out)?;
                }
            }
            other => panic!("mock: unknown command {other:#04x}"),
        }
    }
}

fn cfg(port: u16, framing: Framing) -> TcpConfig {
    let mut c = TcpConfig::new("127.0.0.1", port, framing);
    c.io_timeout = Duration::from_millis(400);
    c
}

/// In → EQ1940Single → DAC1.
fn program() -> CompiledProgram {
    let mut ic = Ic::new();
    let inp = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 1 });
    let eq = ic.add("EQ1940Single", vec![0.986212, -1.972424, 1.972234, 1.0, -1.0]);
    let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 9 });
    ic.connect(PinRef { cell: inp, pin: 1 }, PinRef { cell: eq, pin: 1 });
    ic.connect(PinRef { cell: eq, pin: 2 }, PinRef { cell: out, pin: 1 });
    compile_ic(&ic).unwrap()
}

/// Give the server thread a moment to record frames sent without a reply.
fn settle() {
    std::thread::sleep(Duration::from_millis(50));
}

#[test]
fn classic_sends_registration_and_extended_does_not() {
    let (port, st) = spawn_mock(Framing::Classic, Reply::Normal);
    let dev = tcp::connect(cfg(port, Framing::Classic)).unwrap();
    dev.delay(200).unwrap();
    settle();
    assert_eq!(st.lock().unwrap().frames, vec![tcp::REGISTRATION.to_vec(), vec![4, 200]]);

    let (port, st) = spawn_mock(Framing::Extended, Reply::Normal);
    let dev = tcp::connect(cfg(port, Framing::Extended)).unwrap();
    dev.delay(1).unwrap();
    settle();
    assert_eq!(st.lock().unwrap().frames, vec![vec![4, 1]]);
}

#[test]
fn writes_are_split_on_word_boundaries_within_the_buffer() {
    let (port, st) = spawn_mock(Framing::Classic, Reply::Normal);
    let mut c = cfg(port, Framing::Classic);
    c.send_registration = false;
    c.buffer_size = 30; // 10-byte header + 20 bytes = 5 param words per frame
    let dev = tcp::connect(c).unwrap();
    let data: Vec<u8> = (0..48).collect(); // 12 words
    dev.write_register(0x0010, &data).unwrap();
    settle();
    let m = st.lock().unwrap();
    let heads: Vec<(usize, u16)> = m.frames.iter().map(|f| (be(&f[6..8]), be(&f[8..10]) as u16)).collect();
    assert_eq!(heads, vec![(20, 0x10), (20, 0x15), (8, 0x1A)]);
    assert_eq!(m.frames[0], tcp::encode_write(Framing::Classic, false, 0, DSP, 0x10, &data[..20]));
    assert_eq!(m.load(DSP, 0x10, 48), data);
}

fn download_round_trip(framing: Framing) {
    let (port, st) = spawn_mock(framing, Reply::Normal);
    let dev: Box<dyn Device> = Connection::Tcp(cfg(port, framing)).open().unwrap();
    let prog = program();
    let hw = HardwareConfig::default();
    dev.download_live_with(&prog, &hw).unwrap();
    let image = prog.boot_image_with(prog.coeff_used.max(1) as usize, &hw);
    let blocks = download::decode_blocks(&image).unwrap();
    let m = st.lock().unwrap();
    for b in blocks.iter().filter(|b| b.address < download::addr::REGISTERS) {
        assert_eq!(m.load(DSP, b.address as u16, b.data.len()), b.data, "block at {:#06x}", b.address);
    }
    // The core-control register is written twice (stop, then run); the last write must stick.
    let last_core = blocks.iter().rev().find(|b| b.address == 0x081C).unwrap();
    assert_eq!(m.load(DSP, 0x081C, last_core.data.len()), last_core.data);
    drop(m);
    // Read-back APIs see what was loaded.
    assert_eq!(dev.read_program_words(prog.program.len()).unwrap(), prog.program_words_5b());
    let params = prog.param_ram_words(prog.coeff_used as usize);
    assert_eq!(dev.read_param_words(params.len()).unwrap(), params);
    let addrs: Vec<u16> = (0..params.len() as u16).collect();
    assert_eq!(dev.read_words(&addrs).unwrap(), params);
}

#[test]
fn download_live_round_trip_classic() {
    download_round_trip(Framing::Classic);
}

#[test]
fn download_live_round_trip_extended() {
    download_round_trip(Framing::Extended);
}

#[test]
fn live_param_push_coalesces_consecutive_words() {
    let (port, st) = spawn_mock(Framing::Classic, Reply::Normal);
    let mut c = cfg(port, Framing::Classic);
    c.send_registration = false;
    let dev = tcp::connect(c).unwrap();
    dev.write_param_words(&[(3, [0, 0, 0, 3]), (1, [0, 0, 0, 1]), (2, [0, 0, 0, 2]), (9, [0, 0, 0, 9])])
        .unwrap();
    settle();
    let m = st.lock().unwrap();
    let heads: Vec<(usize, u16)> = m.frames.iter().map(|f| (be(&f[6..8]), be(&f[8..10]) as u16)).collect();
    assert_eq!(heads, vec![(12, 1), (4, 9)]);
}

#[test]
fn eeprom_write_is_page_aligned_and_verified() {
    let (port, st) = spawn_mock(Framing::Classic, Reply::Normal);
    let mut c = cfg(port, Framing::Classic);
    c.send_registration = false;
    c.eeprom_page_size = 32;
    let dev = tcp::connect(c).unwrap();
    let prog = program();
    let hw = HardwareConfig::default();
    assert!(dev.write_eeprom_with(&prog, &hw).unwrap(), "read-back should confirm");
    let image = prog.eeprom_image(&hw);
    let m = st.lock().unwrap();
    assert_eq!(m.load(EEPROM, 0, image.len()), image);
    for f in m.frames.iter().filter(|f| f[0] == 9) {
        assert_eq!(f[5], EEPROM);
        let (len, addr) = (be(&f[6..8]), be(&f[8..10]));
        assert!(len <= 32 && addr / 32 == (addr + len - 1) / 32, "frame crosses a page: {addr}+{len}");
    }
    // The WHOLE image was read back (reads covering every byte).
    let read: usize = m.frames.iter().filter(|f| f[0] == 0x0A && f[3] == EEPROM).map(|f| be(&f[4..6])).sum();
    assert_eq!(read, image.len());
}

/// The EEPROM image ends with SigmaStudio's end message and is decodable for replay.
#[test]
fn eeprom_image_is_the_sigmastudio_layout() {
    let prog = program();
    let img = prog.eeprom_image(&HardwareConfig::default());
    assert_eq!(*img.last().unwrap(), download::msg::END_WAIT_WRITEBACK);
    let blocks = download::decode_blocks(&img).unwrap();
    let progr = blocks.iter().find(|b| b.address == download::addr::PROGRAM_RAM).unwrap();
    assert_eq!(progr.data.len(), prog.program_len() * 5, "program trimmed");
    assert!(prog.program_len() < 1024);
}

/// A read-back that differs is an error naming the first differing offset (not "unverified").
#[test]
fn eeprom_verify_mismatch_is_an_error() {
    let (port, _) = spawn_mock(Framing::Classic, Reply::CorruptEeprom(100));
    let mut c = cfg(port, Framing::Classic);
    c.send_registration = false;
    let dev: Box<dyn Device> = Connection::Tcp(c).open().unwrap();
    let err = dev.write_eeprom_with(&program(), &HardwareConfig::default()).unwrap_err();
    assert!(err.is_verify(), "{err}");
    assert!(matches!(err, DeviceError::Tcp(TcpError::EepromMismatch { offset: 100, .. })), "{err}");
    assert!(err.to_string().contains("byte 100"), "{err}");
}

/// A server that doesn't answer EEPROM reads: written, unverified (`Ok(false)`), not an error.
#[test]
fn eeprom_without_read_support_is_unverified() {
    let (port, st) = spawn_mock(Framing::Classic, Reply::Silent);
    let mut c = cfg(port, Framing::Classic);
    c.send_registration = false;
    let dev = tcp::connect(c).unwrap();
    let prog = program();
    assert!(!dev.write_eeprom_with(&prog, &HardwareConfig::default()).unwrap());
    let image = prog.eeprom_image(&HardwareConfig::default());
    assert_eq!(st.lock().unwrap().load(EEPROM, 0, image.len()), image);
}

/// An image larger than the EEPROM is refused before a single byte is sent.
#[test]
fn eeprom_too_large_is_refused_before_writing() {
    let (port, st) = spawn_mock(Framing::Classic, Reply::Normal);
    let mut c = cfg(port, Framing::Classic);
    c.send_registration = false;
    c.eeprom_size = 128;
    let dev: Box<dyn Device> = Connection::Tcp(c).open().unwrap();
    let err = dev.write_eeprom_with(&program(), &HardwareConfig::default()).unwrap_err();
    assert!(err.is_too_large(), "{err}");
    assert!(err.to_string().contains("128 bytes"), "{err}");
    settle();
    assert!(st.lock().unwrap().frames.is_empty(), "nothing sent");
}

/// Progress counts written then read-back bytes up to twice the image, monotonically.
#[test]
fn eeprom_progress_counts_written_and_verified_bytes() {
    let (port, _) = spawn_mock(Framing::Classic, Reply::Normal);
    let mut c = cfg(port, Framing::Classic);
    c.send_registration = false;
    let dev: Box<dyn Device> = Connection::Tcp(c).open().unwrap();
    let prog = program();
    let len = prog.eeprom_image(&HardwareConfig::default()).len();
    let seen = Mutex::new(Vec::new());
    let progress = |d: usize, t: usize| seen.lock().unwrap().push((d, t));
    let cancel = AtomicBool::new(false);
    let t = Transfer::new(&progress, &cancel);
    assert!(dev.write_eeprom_tracked(&prog, &HardwareConfig::default(), &t).unwrap());
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.first(), Some(&(0, 2 * len)));
    assert_eq!(seen.last(), Some(&(2 * len, 2 * len)));
    assert!(seen.windows(2).all(|w| w[0].0 <= w[1].0 && w[0].1 == w[1].1), "monotonic, fixed total");
    assert!(seen.iter().any(|&(d, _)| d == len), "write phase ends at the image length");
}

/// Cancelling mid-write stops at the next page: a distinct error, and the rest is never sent.
#[test]
fn eeprom_cancel_mid_write() {
    let (port, st) = spawn_mock(Framing::Classic, Reply::Normal);
    let mut c = cfg(port, Framing::Classic);
    c.send_registration = false;
    c.eeprom_page_size = 32;
    let dev: Box<dyn Device> = Connection::Tcp(c).open().unwrap();
    let cancel = AtomicBool::new(false);
    let progress = |d: usize, _: usize| {
        if d >= 64 {
            cancel.store(true, Ordering::Relaxed);
        }
    };
    let t = Transfer::new(&progress, &cancel);
    let err = dev.write_eeprom_tracked(&program(), &HardwareConfig::default(), &t).unwrap_err();
    assert!(err.is_cancelled(), "{err}");
    settle();
    let m = st.lock().unwrap();
    let writes = m.frames.iter().filter(|f| f[0] == 9).count();
    assert_eq!(writes, 2, "two 32-byte pages, then stop");
    assert!(m.frames.iter().all(|f| f[0] != 0x0A), "no read-back after a cancel");
}

/// A live download reports progress over every block and can be cancelled between frames.
#[test]
fn download_progress_and_cancel() {
    let (port, _st) = spawn_mock(Framing::Classic, Reply::Normal);
    let mut c = cfg(port, Framing::Classic);
    c.send_registration = false;
    let dev: Box<dyn Device> = Connection::Tcp(c.clone()).open().unwrap();
    let prog = program();
    let hw = HardwareConfig::default();
    let total: usize = download::decode_blocks(&prog.boot_image_with(prog.coeff_used.max(1) as usize, &hw))
        .unwrap()
        .iter()
        .map(|b| b.data.len())
        .sum();
    let last = Mutex::new((0, 0));
    let progress = |d: usize, t: usize| *last.lock().unwrap() = (d, t);
    let cancel = AtomicBool::new(false);
    dev.download_live_tracked(&prog, &hw, &Transfer::new(&progress, &cancel)).unwrap();
    assert_eq!(*last.lock().unwrap(), (total, total));
    drop(dev);

    // Cancel once the program block is under way: the register block and core run never go out.
    let (port, st) = spawn_mock(Framing::Classic, Reply::Normal);
    c.port = port;
    let dev: Box<dyn Device> = Connection::Tcp(c).open().unwrap();
    let cancel = AtomicBool::new(false);
    let progress = |d: usize, _: usize| {
        if d > 1000 {
            cancel.store(true, Ordering::Relaxed);
        }
    };
    let err = dev.download_live_tracked(&prog, &hw, &Transfer::new(&progress, &cancel)).unwrap_err();
    assert!(err.is_cancelled(), "{err}");
    settle();
    let m = st.lock().unwrap();
    let core: Vec<_> = m.frames.iter().filter(|f| f[0] == 9 && be(&f[8..10]) == 0x081C).collect();
    assert_eq!(core.len(), 1, "only the stop went out");
    assert_eq!(&core[0][10..], &[0x00, 0x18]);
}

/// A reply that arrives after the read timed out must not be taken as the answer to the next
/// request: the stream is dropped on the timeout and the next request reconnects.
#[test]
fn late_reply_does_not_desync_the_stream() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let conns = Arc::new(Mutex::new(0usize));
    let n = conns.clone();
    std::thread::spawn(move || {
        for (k, s) in listener.incoming().enumerate() {
            let Ok(mut s) = s else { return };
            *n.lock().unwrap() += 1;
            std::thread::spawn(move || {
                let mut req = [0u8; 8];
                while s.read_exact(&mut req).is_ok() {
                    // First connection: answer late, with a stale marker. Later ones: promptly.
                    let (delay, byte) = if k == 0 { (600, 0xAA) } else { (0, 0x11) };
                    std::thread::sleep(Duration::from_millis(delay));
                    let mut out = vec![0x0B, 0, 0, 0];
                    out.extend([byte; 4]);
                    if s.write_all(&out).is_err() {
                        return;
                    }
                }
            });
        }
    });
    let mut c = cfg(port, Framing::Classic);
    c.send_registration = false;
    c.io_timeout = Duration::from_millis(200);
    let dev = tcp::connect(c).unwrap();
    let first = dev.link_id();
    let err = dev.read_words(&[0]).unwrap_err();
    assert!(err.to_string().contains("timed out"), "{err}");
    assert!(!dev.is_connected(), "a timed-out stream is dropped");
    std::thread::sleep(Duration::from_millis(600)); // the late reply has been sent by now
    assert_eq!(dev.read_words(&[0]).unwrap(), vec![[0x11; 4]], "fresh connection, fresh reply");
    assert_eq!(*conns.lock().unwrap(), 2);
    // The server may have reset the DSP in between: the new stream is a new link.
    assert_ne!(dev.link_id(), first);
}

#[test]
fn read_errors_are_reported() {
    for (reply, check) in [
        (
            Reply::BadStatus,
            (|e: &TcpError| matches!(e, TcpError::Status { status: 3, .. })) as fn(&TcpError) -> bool,
        ),
        (Reply::WrongCommand, |e| matches!(e, TcpError::Protocol(_))),
        (Reply::Silent, |e| matches!(e, TcpError::Io(_)) && e.to_string().contains("timed out")),
    ] {
        let (port, _) = spawn_mock(Framing::Classic, reply);
        let dev = tcp::connect(cfg(port, Framing::Classic)).unwrap();
        let err = dev.read_words(&[0]).unwrap_err();
        assert!(check(&err), "unexpected error: {err}");
    }
}

#[test]
fn unreachable_board_is_a_connect_error() {
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    match tcp::connect(cfg(port, Framing::Classic)) {
        Err(TcpError::Connect { endpoint, .. }) => assert_eq!(endpoint, format!("127.0.0.1:{port}")),
        Err(e) => panic!("unexpected error: {e}"),
        Ok(_) => panic!("connected to a closed port"),
    }
}

#[test]
fn closed_connection_is_reported() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let (s, _) = listener.accept().unwrap();
        drop(s);
    });
    let mut c = cfg(port, Framing::Classic);
    c.send_registration = false;
    let dev = tcp::connect(c).unwrap();
    let err = dev.read_words(&[0]).unwrap_err();
    assert!(matches!(err, TcpError::Io(_)), "{err}");
}

/// Safeload through the registers: the frames are exactly the safeload plan (data slot, address
/// slot, …, then the core-control write with IST), and the emulated DSP ends up with the new words
/// in parameter RAM, one transfer per batch of ≤ 5.
fn explicit_safeload(framing: Framing) {
    let (port, st) = spawn_mock(framing, Reply::Normal);
    let mut c = cfg(port, framing);
    c.send_registration = false;
    let dev: Box<dyn Device> = Connection::Tcp(c).open().unwrap();
    let words: Vec<(u16, [u8; 4])> =
        (0..7u16).map(|i| (0x20 + i, (0x0080_0000 + i as u32).to_be_bytes())).collect();
    let batches: Vec<_> = words.chunks(5).map(<[_]>::to_vec).collect();
    dev.safeload_param_words(&batches, 0x001C).unwrap();
    settle();
    let m = st.lock().unwrap();
    let expected: Vec<Vec<u8>> = sigma100::safeload::plan(&batches, 0x001C)
        .unwrap()
        .iter()
        .map(|w| tcp::encode_write(framing, false, 0, DSP, w.reg, &w.data))
        .collect();
    assert_eq!(m.frames, expected);
    assert_eq!(m.safeloads, 2, "7 words = one batch of 5 + one of 2");
    for (a, w) in &words {
        assert_eq!(m.load(DSP, *a, 4), w.to_vec(), "param {a:#06x}");
    }
}

#[test]
fn safeload_through_registers_classic() {
    explicit_safeload(Framing::Classic);
}

#[test]
fn safeload_through_registers_extended() {
    explicit_safeload(Framing::Extended);
}

/// SigmaStudio's own TCP safeload: a param write with the frame's safeload byte set (the server
/// does the safeload), one frame per batch. A batch whose words aren't consecutive can't be one
/// frame, so it is safeloaded through the registers instead (one IST), never split across frames.
#[test]
fn server_safeload_sets_the_frame_flag() {
    let (port, st) = spawn_mock(Framing::Classic, Reply::Normal);
    let mut c = cfg(port, Framing::Classic);
    c.send_registration = false;
    c.server_safeload = true;
    let dev: Box<dyn Device> = Connection::Tcp(c).open().unwrap();
    let split = vec![(4, [0, 0, 0, 4]), (6, [0, 0, 0, 6])];
    dev.safeload_param_words(
        &[vec![(1, [0, 0, 0, 1]), (2, [0, 0, 0, 2])], vec![(9, [0, 0, 0, 9])], split.clone()],
        0x001C,
    )
    .unwrap();
    settle();
    let m = st.lock().unwrap();
    let mut want = vec![
        tcp::encode_write(Framing::Classic, true, 0, DSP, 1, &[0, 0, 0, 1, 0, 0, 0, 2]),
        tcp::encode_write(Framing::Classic, true, 0, DSP, 9, &[0, 0, 0, 9]),
    ];
    want.extend(
        sigma100::safeload::plan(&[split], 0x001C)
            .unwrap()
            .iter()
            .map(|w| tcp::encode_write(Framing::Classic, false, 0, DSP, w.reg, &w.data)),
    );
    assert_eq!(m.frames, want);
    assert_eq!(m.frames[0][1], 1, "safeload byte");
    assert_eq!(m.safeloads, 1, "the non-consecutive batch: one register safeload");
}

#[test]
fn safeload_outside_parameter_ram_is_rejected_before_sending() {
    let (port, st) = spawn_mock(Framing::Classic, Reply::Normal);
    let mut c = cfg(port, Framing::Classic);
    c.send_registration = false;
    let dev: Box<dyn Device> = Connection::Tcp(c).open().unwrap();
    assert!(dev.safeload_param_words(&[vec![(0x0400, [0; 4])]], 0x001C).is_err());
    settle();
    assert!(st.lock().unwrap().frames.is_empty());
}

/// The USBi carries the same register writes: each one is a single control write whose data phase
/// is `[reg_hi, reg_lo, data…]`, the framing verified from SigmaStudio's USB capture.
#[test]
fn usbi_safeload_payloads() {
    let cfg = sigma100::usbi::UsbiConfig::default();
    let plan = sigma100::safeload::plan(&[vec![(0x0005, [0x00, 0x80, 0x00, 0x00])]], 0x001C).unwrap();
    let payloads: Vec<Vec<u8>> = plan
        .iter()
        .map(|w| sigma100::usbi::build_write_payload(&cfg, cfg.i2c_addr_dsp, w.reg, &w.data))
        .collect();
    assert_eq!(
        payloads,
        vec![
            vec![0x08, 0x10, 0x00, 0x00, 0x80, 0x00, 0x00],
            vec![0x08, 0x15, 0x00, 0x05],
            vec![0x08, 0x1C, 0x00, 0x3C],
        ]
    );
}
