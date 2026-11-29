//! The USBi through Cypress **CyUSB.sys**, the Windows driver SigmaStudio installs.
//!
//! With SigmaStudio's driver bound to the USBi, WinUSB-based stacks (nusb) can't open it. This
//! module talks to CyUSB.sys the way Cypress's own `CyUSB.dll` does (determined by analysing it for
//! interoperability; SigmaStudio's
//! `ADIUSBi.dll` drives the USBi through it), so users don't have to rebind the device with Zadig
//! and SigmaStudio keeps working. Only the host transport differs; the vendor requests
//! (`0xB2`/`0xB3`/`0xB4`, see [`crate::usbi`]) are the same bytes on the wire.
//!
//! * Discovery: SetupDi over the interface GUID CyUSB.inf registers,
//!   `{AE18AA60-7F6A-11D4-97DD-00010229B959}`. VID/PID come from the interface path
//!   (`\\?\usb#vid_0456&pid_7031#…`), then the device descriptor confirms them on open. The same GUID
//!   is registered for the bootloader PID `0x7030`, whose firmware the driver loads itself.
//! * One control transfer = one `DeviceIoControl(IOCTL_ADAPT_SEND_EP0_CONTROL_TRANSFER)` whose
//!   buffer is a packed 38-byte `SINGLE_TRANSFER` header followed by the data phase; the same
//!   buffer goes in and comes back, with the driver's status fields filled in.
//! * The handle is opened overlapped, every transfer waits on an event with a timeout, and a
//!   timeout aborts EP0 with `IOCTL_ADAPT_ABORT_PIPE`, all as CyUSB.dll does.
//!
//! The byte-level parts (header encoding and decoding, IOCTL codes, path parsing) are plain
//! functions, compiled and unit-tested on every platform; only the Win32 calls are
//! `cfg(windows)`. **Experimental: not yet run against a real USBi.**

// The pure helpers are only called from the Windows transport; elsewhere they exist for the tests.
#![cfg_attr(not(windows), allow(dead_code))]

use std::time::Duration;

/// `CTL_CODE(FILE_DEVICE_UNKNOWN, IOCTL_ADAPT_INDEX + n, METHOD_BUFFERED, FILE_ANY_ACCESS)`, the
/// form of every CyUSB.sys control code (`CyConst.cs`).
pub const fn adapt_ioctl(n: u32) -> u32 {
    const FILE_DEVICE_UNKNOWN: u32 = 0x22;
    const METHOD_BUFFERED: u32 = 0;
    const FILE_ANY_ACCESS: u32 = 0;
    (FILE_DEVICE_UNKNOWN << 16) | (FILE_ANY_ACCESS << 14) | (n << 2) | METHOD_BUFFERED
}

/// Send one EP0 control transfer (`0x220020`).
pub const IOCTL_ADAPT_SEND_EP0_CONTROL_TRANSFER: u32 = adapt_ioctl(8);
/// Abort the pending transfers of one endpoint; input = the 1-byte endpoint address (`0x220044`).
pub const IOCTL_ADAPT_ABORT_PIPE: u32 = adapt_ioctl(17);

/// Size of the packed `SINGLE_TRANSFER` header (`CyConst.SINGLE_XFER_LEN`); the data phase follows.
pub const SINGLE_XFER_LEN: usize = 38;

/// CyUSB.sys's device interface GUID, `{AE18AA60-7F6A-11D4-97DD-00010229B959}`, as
/// `(data1, data2, data3, data4)`.
pub const CYUSB_GUID_PARTS: (u32, u16, u16, [u8; 8]) =
    (0xAE18_AA60, 0x7F6A, 0x11D4, [0x97, 0xDD, 0x00, 0x01, 0x02, 0x29, 0xB9, 0x59]);

/// USBi bootloader (unprogrammed FX2) product id; the driver loads the firmware, then the device
/// re-enumerates as the runtime id.
pub const USBI_BOOTLOADER: (u16, u16) = (0x0456, 0x7030);

// Header field offsets (`SINGLE_TRANSFER` / `SETUP_PACKET`, both `Pack = 1`).
const OFF_BM_REQUEST: usize = 0;
const OFF_REQUEST: usize = 1;
const OFF_VALUE: usize = 2;
const OFF_INDEX: usize = 4;
const OFF_LENGTH: usize = 6;
const OFF_TIMEOUT: usize = 8;
const OFF_WAIT_FOREVER: usize = 12;
const OFF_ENDPOINT: usize = 13;
const OFF_NT_STATUS: usize = 14;
const OFF_USBD_STATUS: usize = 18;
const OFF_BUFFER_OFFSET: usize = 30;
const OFF_BUFFER_LENGTH: usize = 34;

/// A control request's setup packet. `bm_request` carries the direction (bit 7 set = IN).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Setup {
    pub bm_request: u8,
    pub request: u8,
    pub value: u16,
    pub index: u16,
    pub length: u16,
}

impl Setup {
    /// Vendor request to the device, host → device (`bmRequestType 0x40`).
    pub fn vendor_out(request: u8, value: u16, index: u16, length: u16) -> Self {
        Setup { bm_request: 0x40, request, value, index, length }
    }

    /// Vendor request to the device, device → host (`bmRequestType 0xC0`).
    pub fn vendor_in(request: u8, value: u16, index: u16, length: u16) -> Self {
        Setup { bm_request: 0xC0, request, value, index, length }
    }

    /// Standard GET_DESCRIPTOR(DEVICE), 18 bytes, as `CyUSBDevice.GetDevDescriptor` sends it.
    pub fn device_descriptor() -> Self {
        Setup { bm_request: 0x80, request: 6, value: 0x0100, index: 0, length: 18 }
    }

    /// Whether the data phase goes device → host.
    pub fn is_in(&self) -> bool {
        self.bm_request & 0x80 != 0
    }
}

/// The driver-side timeout in **seconds**, computed like CyUSB.dll: under a second (but not zero)
/// rounds up to 1, otherwise whole seconds, truncated.
pub fn driver_timeout_secs(timeout: Duration) -> u32 {
    let ms = timeout.as_millis().min(u32::MAX as u128) as u32;
    if ms != 0 && ms < 1000 {
        1
    } else {
        ms / 1000
    }
}

/// Build the `DeviceIoControl` buffer for one EP0 transfer: the 38-byte header, then
/// `setup.length` data bytes (`out` copied in for an OUT transfer, zeros for IN, which the driver
/// fills). `out` must be `setup.length` bytes long for an OUT transfer.
pub fn encode_transfer(setup: &Setup, timeout: Duration, out: &[u8]) -> Vec<u8> {
    let n = setup.length as usize;
    let mut b = vec![0u8; SINGLE_XFER_LEN + n];
    b[OFF_BM_REQUEST] = setup.bm_request;
    b[OFF_REQUEST] = setup.request;
    b[OFF_VALUE..OFF_VALUE + 2].copy_from_slice(&setup.value.to_le_bytes());
    b[OFF_INDEX..OFF_INDEX + 2].copy_from_slice(&setup.index.to_le_bytes());
    b[OFF_LENGTH..OFF_LENGTH + 2].copy_from_slice(&setup.length.to_le_bytes());
    b[OFF_TIMEOUT..OFF_TIMEOUT + 4].copy_from_slice(&driver_timeout_secs(timeout).to_le_bytes());
    b[OFF_WAIT_FOREVER] = 0;
    // EP0. NtStatus, UsbdStatus, IsoPacketOffset and IsoPacketLength stay 0.
    b[OFF_ENDPOINT] = 0;
    b[OFF_BUFFER_OFFSET..OFF_BUFFER_OFFSET + 4].copy_from_slice(&(SINGLE_XFER_LEN as u32).to_le_bytes());
    b[OFF_BUFFER_LENGTH..OFF_BUFFER_LENGTH + 4].copy_from_slice(&(n as u32).to_le_bytes());
    if !setup.is_in() {
        let k = out.len().min(n);
        b[SINGLE_XFER_LEN..SINGLE_XFER_LEN + k].copy_from_slice(&out[..k]);
    }
    b
}

/// What the driver wrote back into a transfer buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Completion {
    /// NTSTATUS of the request (0 = success).
    pub nt_status: u32,
    /// USBD_STATUS of the request (0 = success).
    pub usbd_status: u32,
    /// Data bytes moved; for IN they sit at `buf[SINGLE_XFER_LEN..][..moved]`.
    pub moved: usize,
}

impl Completion {
    /// Success as CyUSB.dll defines it: both statuses zero.
    pub fn ok(&self) -> bool {
        self.nt_status == 0 && self.usbd_status == 0
    }

    /// The failure in words, e.g. "USBD status 0xc0000004 (STALL_PID), NTSTATUS 0xc0000001".
    pub fn describe(&self) -> String {
        let name = |s: u32, f: fn(u32) -> Option<&'static str>| match f(s) {
            Some(n) => format!("{s:#010x} ({n})"),
            None => format!("{s:#010x}"),
        };
        format!(
            "USBD status {}, NTSTATUS {}",
            name(self.usbd_status, usbd_status_name),
            name(self.nt_status, nt_status_name)
        )
    }
}

fn u32_at(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

/// Read the driver's answer from a returned buffer, given the byte count `DeviceIoControl` /
/// `GetOverlappedResult` reported. As in CyUSB.dll, that count includes the header, so the data
/// moved is `returned - BufferOffset` (0 when no more than the header came back), here also capped
/// at the buffer actually there. `None` when the buffer is shorter than a header.
pub fn decode_transfer(buf: &[u8], returned: u32) -> Option<Completion> {
    if buf.len() < SINGLE_XFER_LEN {
        return None;
    }
    let offset = u32_at(buf, OFF_BUFFER_OFFSET) as usize;
    let length = u32_at(buf, OFF_BUFFER_LENGTH) as usize;
    let returned = returned as usize;
    let moved = if returned > SINGLE_XFER_LEN { returned.saturating_sub(offset) } else { 0 };
    let room = buf.len().saturating_sub(offset);
    Some(Completion {
        nt_status: u32_at(buf, OFF_NT_STATUS),
        usbd_status: u32_at(buf, OFF_USBD_STATUS),
        moved: moved.min(length).min(room),
    })
}

/// Names of the USBD_STATUS values a control transfer typically ends with (`usb.h`).
fn usbd_status_name(s: u32) -> Option<&'static str> {
    Some(match s {
        0xC000_0001 => "CRC",
        0xC000_0003 => "DATA_TOGGLE_MISMATCH",
        0xC000_0004 => "STALL_PID",
        0xC000_0005 => "DEV_NOT_RESPONDING",
        0xC000_0006 => "PID_CHECK_FAILURE",
        0xC000_0008 => "DATA_OVERRUN",
        0xC000_0009 => "DATA_UNDERRUN",
        0xC000_0030 => "ENDPOINT_HALTED",
        0x8000_0300 => "INVALID_PARAMETER",
        0xC000_6000 => "TIMEOUT",
        0xC001_0000 => "CANCELED",
        _ => return None,
    })
}

/// Names of the NTSTATUS values seen on failed transfers.
fn nt_status_name(s: u32) -> Option<&'static str> {
    Some(match s {
        0xC000_0001 => "UNSUCCESSFUL",
        0xC000_000D => "INVALID_PARAMETER",
        0xC000_009D => "DEVICE_NOT_CONNECTED",
        0xC000_00B5 => "IO_TIMEOUT",
        0xC000_0120 => "CANCELLED",
        _ => return None,
    })
}

/// `(vid, pid)` from a device interface path such as
/// `\\?\usb#vid_0456&pid_7031#6&2a1b3c4d&0&2#{ae18aa60-7f6a-11d4-97dd-00010229b959}`
/// (case-insensitive). No I/O, so it is cheap enough for presence polling.
pub fn ids_from_path(path: &str) -> Option<(u16, u16)> {
    let lower = path.to_ascii_lowercase();
    let hex = |key: &str| {
        let i = lower.find(key)? + key.len();
        let digits = lower.get(i..i + 4)?;
        if !digits.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        u16::from_str_radix(digits, 16).ok()
    };
    Some((hex("vid_")?, hex("pid_")?))
}

/// `(idVendor, idProduct)` from a standard 18-byte device descriptor.
pub fn ids_from_descriptor(d: &[u8]) -> Option<(u16, u16)> {
    if d.len() < 12 || d[1] != 1 {
        return None;
    }
    Some((u16::from_le_bytes([d[8], d[9]]), u16::from_le_bytes([d[10], d[11]])))
}

/// Which USBi states the CyUSB interfaces show, for presence and open.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scan {
    /// Interface paths of the programmed USBi (`vid:pid` as configured), in enumeration order.
    pub programmed: Vec<String>,
    /// A bootloader-state USBi was seen (its firmware is being loaded by the driver).
    pub bootloader: bool,
}

/// Sort interface paths into a [`Scan`] for the runtime id `(vid, pid)`.
pub fn classify<I: IntoIterator<Item = String>>(paths: I, vid: u16, pid: u16) -> Scan {
    let mut scan = Scan::default();
    for p in paths {
        match ids_from_path(&p) {
            Some(ids) if ids == (vid, pid) => scan.programmed.push(p),
            Some(ids) if ids == USBI_BOOTLOADER => scan.bootloader = true,
            _ => {}
        }
    }
    scan
}

#[cfg(windows)]
pub(crate) use win::{open, scan};

#[cfg(windows)]
mod win {
    //! The Win32 side: SetupDi enumeration, CreateFileW, overlapped DeviceIoControl.

    use super::*;
    use crate::usbi::{Backend, Ep0, UsbiError};
    use std::ffi::c_void;
    use std::{mem, ptr};
    use windows_sys::core::GUID;
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
        SetupDiGetDeviceInterfaceDetailW, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA,
        SP_DEVICE_INTERFACE_DETAIL_DATA_W,
    };
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_IO_PENDING, ERROR_SHARING_VIOLATION, HANDLE,
        INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
    use windows_sys::Win32::System::IO::{CancelIoEx, DeviceIoControl, GetOverlappedResult, OVERLAPPED};

    const GUID_CYUSB: GUID = GUID {
        data1: CYUSB_GUID_PARTS.0,
        data2: CYUSB_GUID_PARTS.1,
        data3: CYUSB_GUID_PARTS.2,
        data4: CYUSB_GUID_PARTS.3,
    };

    /// How long the host waits beyond the driver's own timeout before aborting the pipe. The
    /// driver's timer (whole seconds) normally ends a stuck transfer first, with a status the
    /// caller sees; the abort is the escape hatch if it doesn't.
    const HOST_GRACE: Duration = Duration::from_millis(1000);
    /// How long to wait for a request to finish once aborted / cancelled.
    const ABORT_WAIT_MS: u32 = 5000;

    /// An owned Win32 handle, closed on drop.
    struct Owned(HANDLE);

    // SAFETY: a kernel handle may be used from any thread; the editor serialises access to the
    // device behind one mutex anyway.
    unsafe impl Send for Owned {}

    impl Drop for Owned {
        fn drop(&mut self) {
            // SAFETY: we own the handle and close it once.
            unsafe { CloseHandle(self.0) };
        }
    }

    /// Every present CyUSB.sys interface path (the same SetupDi walk as `CyUSB.PInvoke`).
    fn list_paths() -> Vec<String> {
        let mut out = Vec::new();
        // SAFETY: plain SetupDi calls; the detail buffer is u32-aligned and `need` bytes long, and
        // the device path is read up to its NUL inside that buffer.
        unsafe {
            let set = SetupDiGetClassDevsW(
                &GUID_CYUSB,
                ptr::null(),
                ptr::null_mut(),
                DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
            );
            if set == INVALID_HANDLE_VALUE as isize {
                return out;
            }
            for index in 0.. {
                let mut ifd: SP_DEVICE_INTERFACE_DATA = mem::zeroed();
                ifd.cbSize = mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
                if SetupDiEnumDeviceInterfaces(set, ptr::null(), &GUID_CYUSB, index, &mut ifd) == 0 {
                    break; // ERROR_NO_MORE_ITEMS
                }
                let mut need = 0u32;
                SetupDiGetDeviceInterfaceDetailW(set, &ifd, ptr::null_mut(), 0, &mut need, ptr::null_mut());
                let fixed = mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
                if (need as usize) < fixed {
                    continue;
                }
                let mut buf = vec![0u32; (need as usize).div_ceil(4)];
                let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
                // cbSize = the FIXED part (8 on x64, 6 on x86), not the whole buffer.
                (*detail).cbSize = fixed as u32;
                if SetupDiGetDeviceInterfaceDetailW(set, &ifd, detail, need, ptr::null_mut(), ptr::null_mut())
                    == 0
                {
                    continue;
                }
                let p = ptr::addr_of!((*detail).DevicePath) as *const u16;
                let max =
                    (need as usize - mem::offset_of!(SP_DEVICE_INTERFACE_DETAIL_DATA_W, DevicePath)) / 2;
                let mut n = 0;
                while n < max && *p.add(n) != 0 {
                    n += 1;
                }
                out.push(String::from_utf16_lossy(std::slice::from_raw_parts(p, n)));
            }
            SetupDiDestroyDeviceInfoList(set);
        }
        out
    }

    /// Path-only scan (no open, no I/O): what [`crate::usbi::presence`] polls.
    pub(crate) fn scan(vid: u16, pid: u16) -> Scan {
        classify(list_paths(), vid, pid)
    }

    /// Open the first CyUSB-bound USBi with runtime id `vid:pid`. `NotFound` when the driver shows
    /// none (the caller then tries nusb / WinUSB), `Bootloader` while only the unprogrammed id is
    /// there.
    pub(crate) fn open(vid: u16, pid: u16) -> Result<CyUsb, UsbiError> {
        let found = scan(vid, pid);
        let mut last_err = None;
        for path in &found.programmed {
            match CyUsb::open(path) {
                Ok(dev) => match dev.descriptor_ids() {
                    Ok(ids) if ids == (vid, pid) => return Ok(dev),
                    Ok((v, p)) => {
                        last_err = Some(UsbiError::Usb(format!(
                            "{path}: device descriptor says {v:04x}:{p:04x}, expected {vid:04x}:{pid:04x}"
                        )))
                    }
                    Err(e) => last_err = Some(e),
                },
                Err(e) => last_err = Some(e),
            }
        }
        if let Some(e) = last_err {
            return Err(e);
        }
        if found.bootloader {
            let (vid, pid) = USBI_BOOTLOADER;
            return Err(UsbiError::Bootloader { vid, pid, backend: Backend::CyUsb });
        }
        Err(UsbiError::NotFound { vid, pid })
    }

    /// An open CyUSB.sys device handle (overlapped).
    pub(crate) struct CyUsb {
        h: Owned,
    }

    /// One in-flight request: the buffer and OVERLAPPED the driver writes into must outlive it.
    struct Request {
        buf: Vec<u8>,
        ov: OVERLAPPED,
        event: Owned,
    }

    impl CyUsb {
        fn open(path: &str) -> Result<CyUsb, UsbiError> {
            let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
            // CyUSB.dll's order: FILE_READ_DATA|FILE_WRITE_DATA with share read|write, then read
            // only, then no access (the EP0 IOCTL is FILE_ANY_ACCESS, so even that one works).
            const READ: u32 = 1; // FILE_READ_DATA
            const WRITE: u32 = 2; // FILE_WRITE_DATA
            let tries = [
                (READ | WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE),
                (READ, FILE_SHARE_READ),
                (0, FILE_SHARE_READ | FILE_SHARE_WRITE),
            ];
            let mut err = 0;
            for (access, share) in tries {
                // SAFETY: `wide` is NUL-terminated and outlives the call.
                let h = unsafe {
                    CreateFileW(
                        wide.as_ptr(),
                        access,
                        share,
                        ptr::null(),
                        OPEN_EXISTING,
                        FILE_FLAG_OVERLAPPED,
                        ptr::null_mut(),
                    )
                };
                if h != INVALID_HANDLE_VALUE {
                    return Ok(CyUsb { h: Owned(h) });
                }
                // SAFETY: no other call in between.
                err = unsafe { GetLastError() };
            }
            Err(match err {
                ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION => UsbiError::Usb(
                    "the USBi is in use by another program (close SigmaStudio and retry)".into(),
                ),
                e => UsbiError::Usb(format!("opening the USBi through CyUSB.sys failed (Win32 error {e})")),
            })
        }

        /// VID/PID from the device descriptor (a standard request through the EP0 IOCTL).
        fn descriptor_ids(&self) -> Result<(u16, u16), UsbiError> {
            let d = self.transfer(&Setup::device_descriptor(), &[], Duration::from_secs(5))?;
            ids_from_descriptor(&d)
                .ok_or_else(|| UsbiError::Usb(format!("bad device descriptor ({} bytes)", d.len())))
        }

        /// One EP0 transfer, as `CyControlEndPoint.XferData` does it: overlapped
        /// `DeviceIoControl`, wait, abort the pipe on timeout, then `GetOverlappedResult`.
        /// Returns the data moved (IN: the bytes read).
        fn transfer(&self, setup: &Setup, out: &[u8], timeout: Duration) -> Result<Vec<u8>, UsbiError> {
            // SAFETY: an unnamed auto-reset event (CyUSB.dll's CreateEvent(0, 0, 0, 0)).
            let event = unsafe { CreateEventW(ptr::null(), 0, 0, ptr::null()) };
            if event.is_null() {
                return Err(UsbiError::Usb("CreateEventW failed".into()));
            }
            // Boxed so the buffer and OVERLAPPED have a stable address while the driver owns them.
            let mut req = Box::new(Request {
                buf: encode_transfer(setup, timeout, out),
                // SAFETY: OVERLAPPED is plain data; all-zero is its documented initial state.
                ov: unsafe { mem::zeroed() },
                event: Owned(event),
            });
            req.ov.hEvent = req.event.0;
            let n = req.buf.len() as u32;
            let wait_ms = (timeout + HOST_GRACE).as_millis().min(u32::MAX as u128 - 1) as u32;
            let mut got = 0u32;
            // SAFETY: `req` (buffer, OVERLAPPED, event) stays alive until the request has
            // completed: every early return below happens after it finished, or leaks `req`.
            unsafe {
                let p = req.buf.as_mut_ptr() as *mut c_void;
                let ok = DeviceIoControl(
                    self.h.0,
                    IOCTL_ADAPT_SEND_EP0_CONTROL_TRANSFER,
                    p,
                    n,
                    p,
                    n,
                    &mut got,
                    &mut req.ov,
                );
                if ok == 0 {
                    let e = GetLastError();
                    if e != ERROR_IO_PENDING {
                        return Err(UsbiError::Usb(format!("DeviceIoControl failed (Win32 error {e})")));
                    }
                    if WaitForSingleObject(req.event.0, wait_ms) != WAIT_OBJECT_0 {
                        self.abort(req);
                        return Err(UsbiError::Usb(format!(
                            "control transfer {:#04x} timed out (EP0 aborted)",
                            setup.request
                        )));
                    }
                }
                if GetOverlappedResult(self.h.0, &req.ov, &mut got, 0) == 0 {
                    let e = GetLastError();
                    // The driver's status fields may still say why.
                    let why = decode_transfer(&req.buf, 0).filter(|c| !c.ok()).map(|c| c.describe());
                    return Err(UsbiError::Usb(match why {
                        Some(w) => format!("control transfer {:#04x} failed: {w}", setup.request),
                        None => format!("control transfer {:#04x} failed (Win32 error {e})", setup.request),
                    }));
                }
            }
            let done =
                decode_transfer(&req.buf, got).ok_or_else(|| UsbiError::Usb("short CyUSB reply".into()))?;
            if !done.ok() {
                return Err(UsbiError::Usb(format!(
                    "control transfer {:#04x} failed: {}",
                    setup.request,
                    done.describe()
                )));
            }
            if setup.is_in() {
                Ok(req.buf[SINGLE_XFER_LEN..SINGLE_XFER_LEN + done.moved].to_vec())
            } else {
                Ok(Vec::new())
            }
        }

        /// A transfer outlived its wait: abort EP0 (what CyUSB.dll does), then wait for the request
        /// to finish. CyUSB.dll then waits forever; we bound it, cancel the I/O as a last resort, and
        /// if it STILL hasn't finished leak the request rather than free memory the driver may yet
        /// write.
        fn abort(&self, req: Box<Request>) {
            let ep = [0u8; 1];
            let mut x = 0u32;
            // SAFETY: the abort IOCTL is synchronous on its own (null OVERLAPPED is accepted by the
            // driver; CyUSB.dll calls it the same way); `req` stays alive while we wait on it.
            unsafe {
                DeviceIoControl(
                    self.h.0,
                    IOCTL_ADAPT_ABORT_PIPE,
                    ep.as_ptr() as *const c_void,
                    1,
                    ptr::null_mut(),
                    0,
                    &mut x,
                    ptr::null_mut(),
                );
                if WaitForSingleObject(req.event.0, ABORT_WAIT_MS) == WAIT_OBJECT_0 {
                    return;
                }
                CancelIoEx(self.h.0, &req.ov);
                if WaitForSingleObject(req.event.0, ABORT_WAIT_MS) == WAIT_OBJECT_0 {
                    return;
                }
            }
            mem::forget(req);
        }
    }

    impl Ep0 for CyUsb {
        fn control_out(
            &self,
            request: u8,
            value: u16,
            index: u16,
            data: &[u8],
            timeout: Duration,
        ) -> Result<(), UsbiError> {
            let len = u16::try_from(data.len()).map_err(|_| UsbiError::PayloadTooLarge(data.len()))?;
            // CyUSB.dll doesn't check how many OUT bytes the driver reports; neither do we.
            self.transfer(&Setup::vendor_out(request, value, index, len), data, timeout).map(|_| ())
        }

        fn control_in(
            &self,
            request: u8,
            value: u16,
            index: u16,
            len: u16,
            timeout: Duration,
        ) -> Result<Vec<u8>, UsbiError> {
            self.transfer(&Setup::vendor_in(request, value, index, len), &[], timeout)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ioctl_codes_match_cyconst() {
        assert_eq!(IOCTL_ADAPT_SEND_EP0_CONTROL_TRANSFER, 0x0022_0020);
        assert_eq!(IOCTL_ADAPT_SEND_EP0_CONTROL_TRANSFER, 2_228_256); // as CyUSB.dll passes it
        assert_eq!(IOCTL_ADAPT_ABORT_PIPE, 0x0022_0044);
        assert_eq!(adapt_ioctl(0), 0x0022_0000); // GET_DRIVER_VERSION
        assert_eq!(adapt_ioctl(11), 0x0022_002C); // RESET_PIPE
    }

    #[test]
    fn driver_timeout_is_whole_seconds_with_a_one_second_floor() {
        assert_eq!(driver_timeout_secs(Duration::ZERO), 0);
        assert_eq!(driver_timeout_secs(Duration::from_millis(1)), 1);
        assert_eq!(driver_timeout_secs(Duration::from_millis(999)), 1);
        assert_eq!(driver_timeout_secs(Duration::from_secs(1)), 1);
        assert_eq!(driver_timeout_secs(Duration::from_millis(2500)), 2);
        assert_eq!(driver_timeout_secs(Duration::from_secs(10)), 10);
    }

    #[test]
    fn out_transfer_header_is_byte_exact() {
        // A 0xB2 write of [0x08, 0x1C, 0x00, 0x1C] (core control) to the DSP at 0x34, 1 s.
        let data = [0x08, 0x1C, 0x00, 0x1C];
        let b = encode_transfer(&Setup::vendor_out(0xB2, 0x34, 0x0100, 4), Duration::from_secs(1), &data);
        #[rustfmt::skip]
        let want: [u8; 42] = [
            0x40, 0xB2, 0x34, 0x00, 0x00, 0x01, 0x04, 0x00, // setup: bm, req, wValue, wIndex, wLength
            0x01, 0x00, 0x00, 0x00,                         // dwTimeOut = 1 s
            0x00, 0x00,                                     // WaitForever, ucEndpointAddress
            0, 0, 0, 0,  0, 0, 0, 0,                        // NtStatus, UsbdStatus
            0, 0, 0, 0,  0, 0, 0, 0,                        // IsoPacketOffset, IsoPacketLength
            38, 0, 0, 0,                                    // BufferOffset
            4, 0, 0, 0,                                     // BufferLength
            0x08, 0x1C, 0x00, 0x1C,                         // data phase
        ];
        assert_eq!(b, want);
    }

    #[test]
    fn in_transfer_reserves_zeroed_data() {
        let b = encode_transfer(&Setup::vendor_in(0xB4, 0x34, 0, 2), Duration::from_millis(500), &[0xFF; 2]);
        assert_eq!(b.len(), SINGLE_XFER_LEN + 2);
        assert_eq!(&b[..8], &[0xC0, 0xB4, 0x34, 0, 0, 0, 2, 0]);
        assert_eq!(&b[8..12], &1u32.to_le_bytes());
        assert_eq!(&b[34..38], &2u32.to_le_bytes());
        assert_eq!(&b[38..], &[0, 0], "IN data must not carry caller bytes");
    }

    #[test]
    fn descriptor_request_matches_cyusb_dll() {
        let b = encode_transfer(&Setup::device_descriptor(), Duration::from_secs(5), &[]);
        assert_eq!(b.len(), 56); // CyUSB.dll's 56-byte buffer
        assert_eq!(&b[..12], &[0x80, 6, 0x00, 0x01, 0, 0, 18, 0, 5, 0, 0, 0]);
    }

    fn reply(mut b: Vec<u8>, nt: u32, usbd: u32, data: &[u8]) -> Vec<u8> {
        b[14..18].copy_from_slice(&nt.to_le_bytes());
        b[18..22].copy_from_slice(&usbd.to_le_bytes());
        b[38..38 + data.len()].copy_from_slice(data);
        b
    }

    #[test]
    fn decode_reads_status_and_count() {
        let req = encode_transfer(&Setup::vendor_in(0xB4, 0x34, 0, 4), Duration::from_secs(1), &[]);
        let ok = reply(req.clone(), 0, 0, &[1, 2]);
        let c = decode_transfer(&ok, 38 + 2).unwrap();
        assert!(c.ok());
        assert_eq!(c.moved, 2);
        // Header only / nothing reported: no data, like CyUSB.dll's `bytes > 38` test.
        assert_eq!(decode_transfer(&ok, 38).unwrap().moved, 0);
        assert_eq!(decode_transfer(&ok, 0).unwrap().moved, 0);
        // A count past the buffer is capped at BufferLength.
        assert_eq!(decode_transfer(&ok, 38 + 99).unwrap().moved, 4);
        // A stall.
        let stall = reply(req, 0xC000_0001, 0xC000_0004, &[]);
        let c = decode_transfer(&stall, 38).unwrap();
        assert!(!c.ok());
        assert_eq!(c.describe(), "USBD status 0xc0000004 (STALL_PID), NTSTATUS 0xc0000001 (UNSUCCESSFUL)");
        assert!(decode_transfer(&[0u8; 10], 10).is_none());
    }

    #[test]
    fn ids_from_interface_paths() {
        let p = r"\\?\usb#vid_0456&pid_7031#6&2a1b3c4d&0&2#{ae18aa60-7f6a-11d4-97dd-00010229b959}";
        assert_eq!(ids_from_path(p), Some((0x0456, 0x7031)));
        assert_eq!(ids_from_path(&p.to_uppercase()), Some((0x0456, 0x7031)));
        assert_eq!(ids_from_path(r"\\?\usb#vid_0456&pid_7030#5&1#{x}"), Some((0x0456, 0x7030)));
        assert_eq!(ids_from_path(r"\\?\usb#vid_04b4&pid_zz12#x"), None);
        assert_eq!(ids_from_path(r"\\?\usb#vid_04"), None);
        assert_eq!(ids_from_path(r"\\?\hid#something"), None);
    }

    #[test]
    fn ids_from_device_descriptor() {
        let d = [18, 1, 0x00, 0x02, 0xFF, 0xFF, 0xFF, 64, 0x56, 0x04, 0x31, 0x70, 0, 0, 1, 2, 3, 1];
        assert_eq!(ids_from_descriptor(&d), Some((0x0456, 0x7031)));
        assert_eq!(ids_from_descriptor(&d[..8]), None);
    }

    #[test]
    fn classify_separates_runtime_and_bootloader() {
        let paths = vec![
            r"\\?\usb#vid_04b4&pid_1004#1#{g}".to_string(),
            r"\\?\usb#vid_0456&pid_7030#2#{g}".to_string(),
            r"\\?\usb#vid_0456&pid_7031#3#{g}".to_string(),
        ];
        let s = classify(paths.clone(), 0x0456, 0x7031);
        assert_eq!(s.programmed, vec![paths[2].clone()]);
        assert!(s.bootloader);
        let s = classify(paths[..2].to_vec(), 0x0456, 0x7031);
        assert!(s.programmed.is_empty() && s.bootloader);
        assert_eq!(classify(Vec::new(), 0x0456, 0x7031), Scan::default());
    }

    #[test]
    fn guid_matches_the_inf() {
        let (a, b, c, d) = CYUSB_GUID_PARTS;
        let s = format!(
            "{a:08X}-{b:04X}-{c:04X}-{:02X}{:02X}-{}",
            d[0],
            d[1],
            d[2..].iter().map(|x| format!("{x:02X}")).collect::<String>()
        );
        assert_eq!(s, "AE18AA60-7F6A-11D4-97DD-00010229B959");
    }
}
