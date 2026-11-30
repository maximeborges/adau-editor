//! Windows: switch the USBi between **WinUSB** (what adau-editor's `nusb` transport opens) and
//! **SigmaStudio's ADI driver** (what SigmaStudio needs), from Device ▸ USBi driver.
//!
//! With SigmaStudio's driver bound no switch is needed: adau-editor talks to it directly
//! (`sigma100::cyusb`, tried first) and SigmaStudio keeps working. The switch is for PCs without
//! SigmaStudio's driver (bind WinUSB), for going back, and as a fallback if the direct path fails.
//!
//! Neither direction needs a self-signed driver package (Zadig's route):
//! - WinUSB = Device Manager's "Update driver ▸ Let me pick ▸ Universal Serial Bus devices ▸ WinUsb
//!   Device", done with SetupAPI: the inbox, Microsoft-signed `%WINDIR%\INF\winusb.inf` is offered as
//!   a class driver for the device (`DI_ENUMSINGLEINF` + `DI_FLAGSEX_ALLOWEXCLUDEDDRVS`, its setup
//!   class switched to USBDevice first) and installed with `DiInstallDevice`.
//! - ADI = the best compatible driver for `USB\VID_0456&PID_7031` already in the driver store (left
//!   there by SigmaStudio's installer), neither Microsoft's nor a Zadig/libwdi package.
//!
//! Like Device Manager's "Let me pick", the WinUSB choice applies to the USBi's device instance,
//! i.e. the USB port it's plugged into (the dongle has no serial number); on another port Windows
//! binds its default (ADI's driver, if installed) again.
//!
//! Installing a driver needs administrator rights, so the editor relaunches itself elevated
//! (`runas`) with [`ARG`] and waits for it; that run does the switch, writes its result to a file
//! and exits without opening a window ([`run_from_args`] in `main`).
//!
//! UNVERIFIED on Windows hardware: built and type-checked for `x86_64-pc-windows-gnu` only. The
//! choice logic ([`pick_vendor`], argument handling) is unit-tested on every platform.

/// Command-line switch of the elevated helper run: `--usbi-driver winusb|vendor <result file>`.
pub(crate) const ARG: &str = "--usbi-driver";

/// Which driver to bind to the USBi.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    /// Microsoft's WinUSB — adau-editor (nusb) can open the dongle.
    WinUsb,
    /// SigmaStudio's own ADI driver — SigmaStudio can use the dongle.
    Vendor,
}

impl Target {
    fn arg(self) -> &'static str {
        match self {
            Target::WinUsb => "winusb",
            Target::Vendor => "vendor",
        }
    }

    fn parse(s: &str) -> Option<Target> {
        match s {
            "winusb" => Some(Target::WinUsb),
            "vendor" => Some(Target::Vendor),
            _ => None,
        }
    }
}

/// The driver bound to one plugged-in USBi.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Bound {
    /// Driver service (`WinUSB`, ADI's service name, or empty = no driver).
    pub service: String,
    /// Driver description + provider as Device Manager shows them.
    pub description: String,
    pub provider: String,
}

impl Bound {
    pub(crate) fn is_winusb(&self) -> bool {
        self.service.eq_ignore_ascii_case("winusb")
    }

    /// A driver that is neither WinUSB nor missing: SigmaStudio's (or another vendor's).
    pub(crate) fn is_vendor(&self) -> bool {
        !self.service.is_empty() && !self.is_winusb()
    }

    pub(crate) fn label(&self) -> String {
        if self.service.is_empty() {
            "no driver".into()
        } else if self.is_winusb() {
            "WinUSB".into()
        } else if self.provider.is_empty() {
            format!("{} ({})", self.description, self.service)
        } else {
            format!("{} — {}", self.description, self.provider)
        }
    }
}

/// What the Device ▸ USBi driver menu shows.
#[derive(Clone, Debug, Default)]
pub(crate) struct Status {
    /// One entry per plugged-in USBi (`0456:7031`).
    pub devices: Vec<Bound>,
    /// The ADI driver found in the driver store for the USBi ("description — provider, version"),
    /// `None` when SigmaStudio's driver isn't installed (or no USBi is plugged in to ask for).
    pub vendor: Option<String>,
}

/// What to do when the USBi is plugged in but adau-editor couldn't open it (neither through
/// SigmaStudio's driver directly nor through WinUSB), from what is bound and installed. `None`
/// when no USBi is plugged in.
pub(crate) fn open_hint(st: &Status) -> Option<String> {
    let d = st.devices.first()?;
    Some(if d.is_winusb() {
        "WinUSB is bound but the USBi didn't open: close other programs using it, then unplug and \
         replug it."
            .into()
    } else if d.is_vendor() {
        format!(
            "{} is bound, but adau-editor couldn't reach the USBi through it. Close SigmaStudio and \
             retry; if that doesn't help, use Device › USBi Driver › Use WinUSB.",
            d.label()
        )
    } else if st.vendor.is_some() {
        "The USBi has no driver. SigmaStudio's driver is installed: use Device › USBi Driver › Use \
         SigmaStudio's driver (adau-editor uses it directly, SigmaStudio keeps working)."
            .into()
    } else {
        "The USBi has no driver. Install SigmaStudio (adau-editor uses its driver directly), or use \
         Device › USBi Driver › Use WinUSB."
            .into()
    })
}

/// A compatible driver offered for the USBi (from the driver store).
#[cfg_attr(not(windows), allow(dead_code))] // used by the Windows backend
#[derive(Clone, Debug)]
pub(crate) struct Candidate {
    pub description: String,
    pub provider: String,
    pub manufacturer: String,
    /// INF file name (`oem12.inf`, `winusb.inf`, …).
    pub inf: String,
    /// Packed driver version (`DriverVersion`), newest wins.
    pub version: u64,
}

/// SigmaStudio's driver among the compatible ones: not Microsoft's (inbox WinUSB/generic) and not
/// a Zadig/libwdi WinUSB package; an "Analog Devices" provider/manufacturer is preferred, then the
/// newest version.
#[cfg_attr(not(windows), allow(dead_code))] // used by the Windows backend
pub(crate) fn pick_vendor(cands: &[Candidate]) -> Option<usize> {
    let lower = |s: &str| s.to_ascii_lowercase();
    cands
        .iter()
        .enumerate()
        .filter(|(_, c)| {
            let p = lower(&c.provider);
            let inf = lower(&c.inf);
            !p.contains("microsoft") && !p.contains("libwdi") && inf != "winusb.inf"
        })
        .max_by_key(|(_, c)| {
            let adi = lower(&c.provider).contains("analog") || lower(&c.manufacturer).contains("analog");
            (adi, c.version)
        })
        .map(|(i, _)| i)
}

/// Human-readable driver version from the packed `DriverVersion` (`a.b.c.d`).
#[cfg_attr(not(windows), allow(dead_code))] // used by the Windows backend
pub(crate) fn version_string(v: u64) -> String {
    format!("{}.{}.{}.{}", v >> 48, (v >> 32) & 0xffff, (v >> 16) & 0xffff, v & 0xffff)
}

/// The elevated helper run: when the command line is `ARG <target> <result file>`, switch the
/// driver, write `ok\n<message>` / `error\n<message>` to the result file and return the exit code
/// for `main` to exit with. `None` = a normal editor launch.
pub(crate) fn run_from_args() -> Option<i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (target, out) = parse_args(&args)?;
    // `--usbi-driver status`: print what's bound (diagnostics; no admin rights needed).
    if args.get(1).map(String::as_str) == Some("status") {
        let st = status();
        let mut text = match st.devices.as_slice() {
            [] => "no USBi (0456:7031) plugged in\n".to_string(),
            ds => ds.iter().map(|d| format!("USBi: {} [service {:?}]\n", d.label(), d.service)).collect(),
        };
        text += &format!("SigmaStudio's driver: {}\n", st.vendor.as_deref().unwrap_or("not found"));
        print!("{text}");
        if let Some(out) = out {
            let _ = std::fs::write(out, text);
        }
        return Some(0);
    }
    let res = match target {
        Some(t) => switch(t),
        None => Err(format!("unknown driver target (expected `winusb` or `vendor`): {args:?}")),
    };
    let (code, text) = match &res {
        Ok(m) => (0, format!("ok\n{m}")),
        Err(e) => (1, format!("error\n{e}")),
    };
    if let Some(out) = out {
        let _ = std::fs::write(out, text);
    }
    Some(code)
}

/// `[ARG, target, result-file]` → `(target, result file)`; `None` if `ARG` isn't the first argument.
fn parse_args(args: &[String]) -> Option<(Option<Target>, Option<&str>)> {
    if args.first().map(String::as_str) != Some(ARG) {
        return None;
    }
    Some((args.get(1).and_then(|s| Target::parse(s)), args.get(2).map(String::as_str)))
}

/// Switch from the (unelevated) editor: relaunch this executable elevated with [`ARG`], wait for
/// it, and return its message. Blocks — call it from a worker thread. The UAC prompt is the user's
/// confirmation; declining it is an error ("cancelled").
pub(crate) fn switch_elevated(target: Target) -> Result<String, String> {
    let out = std::env::temp_dir().join(format!("adau-editor-usbi-driver-{}.txt", std::process::id()));
    let _ = std::fs::remove_file(&out);
    let exe = std::env::current_exe().map_err(|e| format!("can't locate adau-editor.exe: {e}"))?;
    let params = format!("{ARG} {} \"{}\"", target.arg(), out.display());
    platform::run_elevated_and_wait(&exe, &params)?;
    let text =
        std::fs::read_to_string(&out).map_err(|e| format!("the driver switch didn't report back ({e})"))?;
    let _ = std::fs::remove_file(&out);
    match text.split_once('\n') {
        Some(("ok", m)) => Ok(m.to_string()),
        Some((_, m)) => Err(m.to_string()),
        None => Err(text),
    }
}

/// Bind `target` to every plugged-in USBi (needs administrator rights).
pub(crate) fn switch(target: Target) -> Result<String, String> {
    platform::switch(target)
}

/// What's bound to the plugged-in USBi(s), and whether SigmaStudio's driver is installed.
pub(crate) fn status() -> Status {
    platform::status()
}

#[cfg(not(windows))]
mod platform {
    use super::*;

    pub(super) fn status() -> Status {
        Status::default()
    }

    pub(super) fn switch(_: Target) -> Result<String, String> {
        Err("switching the USBi driver is only needed (and possible) on Windows".into())
    }

    pub(super) fn run_elevated_and_wait(_: &std::path::Path, _: &str) -> Result<(), String> {
        Err("switching the USBi driver is only needed (and possible) on Windows".into())
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    use windows_sys::core::GUID;
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::*;
    use windows_sys::Win32::Devices::Properties::{
        DEVPKEY_Device_DriverDesc, DEVPKEY_Device_DriverProvider, DEVPROPTYPE,
    };
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, DEVPROPKEY, ERROR_CANCELLED};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    /// The USBi's hardware id (runtime firmware).
    const HWID: &str = "USB\\VID_0456&PID_7031";
    /// Setup class "Universal Serial Bus devices" (`USBDevice`), winusb.inf's class.
    const USBDEVICE_CLASS: GUID = GUID::from_u128(0x88bae032_5a81_49f0_bc3d_a4ff138216d6);
    const USBDEVICE_CLASS_STR: &str = "{88BAE032-5A81-49F0-BC3D-A4FF138216D6}";
    const INVALID: HDEVINFO = -1;

    fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
        s.as_ref().encode_wide().chain(Some(0)).collect()
    }

    fn from_wide(s: &[u16]) -> String {
        let n = s.iter().position(|&c| c == 0).unwrap_or(s.len());
        String::from_utf16_lossy(&s[..n])
    }

    fn last_error(what: &str) -> String {
        let e = unsafe { GetLastError() };
        format!("{what} failed ({})", std::io::Error::from_raw_os_error(e as i32))
    }

    /// A device-information set, destroyed on drop.
    struct DevSet(HDEVINFO);

    impl Drop for DevSet {
        fn drop(&mut self) {
            unsafe { SetupDiDestroyDeviceInfoList(self.0) };
        }
    }

    fn new_devinfo() -> SP_DEVINFO_DATA {
        SP_DEVINFO_DATA { cbSize: size_of::<SP_DEVINFO_DATA>() as u32, ..unsafe { std::mem::zeroed() } }
    }

    fn new_drvinfo() -> SP_DRVINFO_DATA_V2_W {
        SP_DRVINFO_DATA_V2_W {
            cbSize: size_of::<SP_DRVINFO_DATA_V2_W>() as u32,
            ..unsafe { std::mem::zeroed() }
        }
    }

    /// A registry property as UTF-16 code units (REG_SZ / REG_MULTI_SZ).
    fn reg_prop(set: &DevSet, dev: &SP_DEVINFO_DATA, prop: u32) -> Vec<u16> {
        let mut need = 0u32;
        unsafe { SetupDiGetDeviceRegistryPropertyW(set.0, dev, prop, null_mut(), null_mut(), 0, &mut need) };
        if need == 0 {
            return Vec::new();
        }
        let mut buf = vec![0u16; need as usize / 2 + 1];
        let ok = unsafe {
            SetupDiGetDeviceRegistryPropertyW(
                set.0,
                dev,
                prop,
                null_mut(),
                buf.as_mut_ptr().cast(),
                (buf.len() * 2) as u32,
                null_mut(),
            )
        };
        if ok == 0 {
            Vec::new()
        } else {
            buf
        }
    }

    fn dev_prop(set: &DevSet, dev: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> String {
        let mut ty: DEVPROPTYPE = 0;
        let mut buf = [0u16; 512];
        let ok = unsafe {
            SetupDiGetDevicePropertyW(
                set.0,
                dev,
                key,
                &mut ty,
                buf.as_mut_ptr().cast(),
                (buf.len() * 2) as u32,
                null_mut(),
                0,
            )
        };
        if ok == 0 {
            String::new()
        } else {
            from_wide(&buf)
        }
    }

    fn instance_id(set: &DevSet, dev: &SP_DEVINFO_DATA) -> Result<Vec<u16>, String> {
        let mut buf = [0u16; 512];
        let ok = unsafe {
            SetupDiGetDeviceInstanceIdW(set.0, dev, buf.as_mut_ptr(), buf.len() as u32, null_mut())
        };
        if ok == 0 {
            return Err(last_error("SetupDiGetDeviceInstanceId"));
        }
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Ok(buf[..=n.min(buf.len() - 1)].to_vec())
    }

    /// Every present USB device whose hardware ids include the USBi's.
    fn usbi_devices() -> Result<(DevSet, Vec<SP_DEVINFO_DATA>), String> {
        let enumerator = wide("USB");
        let h = unsafe {
            SetupDiGetClassDevsW(null(), enumerator.as_ptr(), null_mut(), DIGCF_ALLCLASSES | DIGCF_PRESENT)
        };
        if h == INVALID {
            return Err(last_error("SetupDiGetClassDevs"));
        }
        let set = DevSet(h);
        let mut found = Vec::new();
        for i in 0.. {
            let mut dev = new_devinfo();
            if unsafe { SetupDiEnumDeviceInfo(set.0, i, &mut dev) } == 0 {
                break;
            }
            let ids = String::from_utf16_lossy(&reg_prop(&set, &dev, SPDRP_HARDWAREID)).to_ascii_uppercase();
            if ids.split('\0').any(|id| id == HWID || id.starts_with(&format!("{HWID}&"))) {
                found.push(dev);
            }
        }
        Ok((set, found))
    }

    fn bound(set: &DevSet, dev: &SP_DEVINFO_DATA) -> Bound {
        Bound {
            service: from_wide(&reg_prop(set, dev, SPDRP_SERVICE)),
            description: dev_prop(set, dev, &DEVPKEY_Device_DriverDesc),
            provider: dev_prop(set, dev, &DEVPKEY_Device_DriverProvider),
        }
    }

    /// The driver list of `kind` built for `dev`, with each entry's INF name.
    fn drivers(set: &DevSet, dev: &mut SP_DEVINFO_DATA, kind: u32) -> Vec<(SP_DRVINFO_DATA_V2_W, Candidate)> {
        if unsafe { SetupDiBuildDriverInfoList(set.0, dev, kind) } == 0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        for i in 0.. {
            let mut drv = new_drvinfo();
            if unsafe { SetupDiEnumDriverInfoW(set.0, dev, kind, i, &mut drv) } == 0 {
                break;
            }
            // The fixed part (incl. InfFileName) is filled even when the variable HardwareID tail
            // doesn't fit (ERROR_INSUFFICIENT_BUFFER), so a plain struct is enough.
            let mut detail: SP_DRVINFO_DETAIL_DATA_W = unsafe { std::mem::zeroed() };
            detail.cbSize = size_of::<SP_DRVINFO_DETAIL_DATA_W>() as u32;
            unsafe { SetupDiGetDriverInfoDetailW(set.0, dev, &drv, &mut detail, detail.cbSize, null_mut()) };
            let inf = from_wide(&detail.InfFileName);
            let inf = inf.rsplit(['\\', '/']).next().unwrap_or("").to_string();
            let cand = Candidate {
                description: from_wide(&drv.Description),
                provider: from_wide(&drv.ProviderName),
                manufacturer: from_wide(&drv.MfgName),
                inf,
                version: drv.DriverVersion,
            };
            out.push((drv, cand));
        }
        out
    }

    fn vendor_driver(set: &DevSet, dev: &mut SP_DEVINFO_DATA) -> Option<(SP_DRVINFO_DATA_V2_W, Candidate)> {
        let list = drivers(set, dev, SPDIT_COMPATDRIVER);
        let cands: Vec<Candidate> = list.iter().map(|(_, c)| c.clone()).collect();
        pick_vendor(&cands).map(|i| list[i].clone())
    }

    pub(super) fn status() -> Status {
        let Ok((set, devs)) = usbi_devices() else { return Status::default() };
        let devices = devs.iter().map(|d| bound(&set, d)).collect();
        let vendor = devs.first().and_then(|d| {
            let mut d = *d;
            vendor_driver(&set, &mut d)
                .map(|(_, c)| format!("{} — {}, {}", c.description, c.provider, version_string(c.version)))
        });
        Status { devices, vendor }
    }

    fn install(
        set: &DevSet,
        dev: &mut SP_DEVINFO_DATA,
        drv: &mut SP_DRVINFO_DATA_V2_W,
    ) -> Result<bool, String> {
        if unsafe { SetupDiSetSelectedDriverW(set.0, dev, drv) } == 0 {
            return Err(last_error("SetupDiSetSelectedDriver"));
        }
        let mut reboot = 0;
        if unsafe { DiInstallDevice(null_mut(), set.0, dev, drv, 0, &mut reboot) } == 0 {
            return Err(last_error("DiInstallDevice"));
        }
        Ok(reboot != 0)
    }

    /// Bind the inbox WinUSB driver to one device (see the module docs).
    fn install_winusb(set: &DevSet, dev: &mut SP_DEVINFO_DATA) -> Result<bool, String> {
        // winusb.inf is a USBDevice-class INF, and a class driver list only offers drivers of the
        // device's own setup class: move the device to that class, then reopen it so the element
        // carries the new class.
        let class = wide(USBDEVICE_CLASS_STR);
        let ok = unsafe {
            SetupDiSetDeviceRegistryPropertyW(
                set.0,
                dev,
                SPDRP_CLASSGUID,
                class.as_ptr().cast(),
                (class.len() * 2) as u32,
            )
        };
        if ok == 0 {
            return Err(last_error("setting the USBi's setup class"));
        }
        let id = instance_id(set, dev)?;
        let h = unsafe { SetupDiCreateDeviceInfoList(&USBDEVICE_CLASS, null_mut()) };
        if h == INVALID {
            return Err(last_error("SetupDiCreateDeviceInfoList"));
        }
        let set = DevSet(h);
        let mut dev = new_devinfo();
        if unsafe { SetupDiOpenDeviceInfoW(set.0, id.as_ptr(), null_mut(), 0, &mut dev) } == 0 {
            return Err(last_error("SetupDiOpenDeviceInfo"));
        }

        let mut params = SP_DEVINSTALL_PARAMS_W {
            cbSize: size_of::<SP_DEVINSTALL_PARAMS_W>() as u32,
            ..unsafe { std::mem::zeroed() }
        };
        if unsafe { SetupDiGetDeviceInstallParamsW(set.0, &dev, &mut params) } == 0 {
            return Err(last_error("SetupDiGetDeviceInstallParams"));
        }
        let windir = std::env::var_os("SystemRoot")
            .or_else(|| std::env::var_os("windir"))
            .unwrap_or_else(|| "C:\\Windows".into());
        let inf = wide(std::path::Path::new(&windir).join("INF").join("winusb.inf"));
        if inf.len() > params.DriverPath.len() {
            return Err("the Windows directory path is too long".into());
        }
        params.DriverPath = [0; 260];
        params.DriverPath[..inf.len()].copy_from_slice(&inf);
        params.Flags |= DI_ENUMSINGLEINF;
        params.FlagsEx |= DI_FLAGSEX_ALLOWEXCLUDEDDRVS;
        if unsafe { SetupDiSetDeviceInstallParamsW(set.0, &dev, &params) } == 0 {
            return Err(last_error("SetupDiSetDeviceInstallParams"));
        }
        let mut list = drivers(&set, &mut dev, SPDIT_CLASSDRIVER);
        let Some((drv, _)) = list.iter_mut().find(|(_, c)| c.inf.eq_ignore_ascii_case("winusb.inf")) else {
            return Err("Windows' WinUSB driver (winusb.inf) wasn't offered for the USBi".into());
        };
        install(&set, &mut dev, drv)
    }

    pub(super) fn switch(target: Target) -> Result<String, String> {
        let (set, devs) = usbi_devices()?;
        if devs.is_empty() {
            return Err("no USBi (0456:7031) is plugged in".into());
        }
        let mut reboot = false;
        let mut done = 0;
        for mut dev in devs {
            match target {
                Target::WinUsb => {
                    if bound(&set, &dev).is_winusb() {
                        continue;
                    }
                    reboot |= install_winusb(&set, &mut dev)?;
                }
                Target::Vendor => {
                    let Some((mut drv, _)) = vendor_driver(&set, &mut dev) else {
                        return Err("SigmaStudio's USBi driver isn't installed on this PC (install \
                                    SigmaStudio, then try again)"
                            .into());
                    };
                    reboot |= install(&set, &mut dev, &mut drv)?;
                }
            }
            done += 1;
        }
        let what = match target {
            Target::WinUsb => "The USBi now uses WinUSB: adau-editor can use it (SigmaStudio can't until you switch back)",
            Target::Vendor => "The USBi now uses SigmaStudio's driver: SigmaStudio and adau-editor can both use it (one at a time)",
        };
        Ok(match (done, reboot) {
            (0, _) => "The USBi already uses WinUSB.".into(),
            (_, true) => format!("{what}. Windows asks for a restart to finish."),
            (_, false) => format!("{what}."),
        })
    }

    pub(super) fn run_elevated_and_wait(exe: &std::path::Path, params: &str) -> Result<(), String> {
        let verb = wide("runas");
        let file = wide(exe);
        let params = wide(params);
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS,
            lpVerb: verb.as_ptr(),
            lpFile: file.as_ptr(),
            lpParameters: params.as_ptr(),
            nShow: SW_HIDE,
            ..unsafe { std::mem::zeroed() }
        };
        if unsafe { ShellExecuteExW(&mut info) } == 0 {
            return Err(if unsafe { GetLastError() } == ERROR_CANCELLED {
                "cancelled (administrator rights are needed to change a driver)".into()
            } else {
                last_error("starting the elevated driver switch")
            });
        }
        if info.hProcess.is_null() {
            return Err("the elevated driver switch didn't start".into());
        }
        unsafe {
            WaitForSingleObject(info.hProcess, INFINITE);
            let mut code = 0u32;
            GetExitCodeProcess(info.hProcess, &mut code);
            CloseHandle(info.hProcess);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(provider: &str, mfg: &str, inf: &str, version: u64) -> Candidate {
        Candidate {
            description: format!("{provider} USBi"),
            provider: provider.into(),
            manufacturer: mfg.into(),
            inf: inf.into(),
            version,
        }
    }

    #[test]
    fn vendor_is_never_winusb_or_zadig() {
        let c =
            [cand("Microsoft", "WinUsb Device", "winusb.inf", 10), cand("libwdi", "libwdi", "oem3.inf", 99)];
        assert_eq!(pick_vendor(&c), None);
    }

    #[test]
    fn vendor_prefers_analog_devices_then_newest() {
        let c = [
            cand("Cypress", "Cypress", "oem4.inf", 50),
            cand("Analog Devices", "Analog Devices", "oem7.inf", 1),
            cand("Analog Devices, Inc.", "Analog Devices", "oem8.inf", 2),
            cand("Microsoft", "WinUsb Device", "winusb.inf", 100),
        ];
        assert_eq!(pick_vendor(&c), Some(2));
        assert_eq!(pick_vendor(&c[..1]), Some(0), "an unknown third-party driver is still SigmaStudio's");
    }

    #[test]
    fn helper_run_is_recognised_only_by_its_switch() {
        let s = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(parse_args(&s(&["project.adauproj"])).is_none());
        assert!(parse_args(&s(&[])).is_none());
        let a = s(&[ARG, "winusb", "C:\\t\\r.txt"]);
        assert_eq!(parse_args(&a), Some((Some(Target::WinUsb), Some("C:\\t\\r.txt"))));
        let a = s(&[ARG, "vendor"]);
        assert_eq!(parse_args(&a), Some((Some(Target::Vendor), None)));
        let a = s(&[ARG, "bogus", "x"]);
        assert_eq!(parse_args(&a), Some((None, Some("x"))));
        for t in [Target::WinUsb, Target::Vendor] {
            assert_eq!(Target::parse(t.arg()), Some(t));
        }
    }

    #[test]
    fn labels() {
        assert_eq!(Bound::default().label(), "no driver");
        let w = Bound { service: "WinUSB".into(), ..Default::default() };
        assert!(w.is_winusb() && w.label().contains("WinUSB"));
        let adi = Bound {
            service: "ADIUSB".into(),
            description: "ADI USBi".into(),
            provider: "Analog Devices".into(),
        };
        assert_eq!(adi.label(), "ADI USBi — Analog Devices");
        assert_eq!(version_string(0x0001_0002_0003_0004), "1.2.3.4");
    }

    #[test]
    fn open_hint_points_to_the_right_action() {
        let st = |service: &str, vendor: bool| Status {
            devices: vec![Bound { service: service.into(), ..Default::default() }],
            vendor: vendor.then(|| "ADI USBi — Analog Devices, 1.0.0.0".into()),
        };
        assert_eq!(open_hint(&Status::default()), None);
        assert!(open_hint(&st("", true)).unwrap().contains("Use SigmaStudio's driver"));
        assert!(open_hint(&st("", false)).unwrap().contains("Use WinUSB"));
        assert!(open_hint(&st("", false)).unwrap().contains("Install SigmaStudio"));
        assert!(open_hint(&st("ADIUSB", true)).unwrap().contains("Close SigmaStudio"));
        assert!(open_hint(&st("WinUSB", true)).unwrap().contains("replug"));
    }
}
