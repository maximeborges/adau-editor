//! Build + system info for Help ▸ About, copied as text into bug reports. Build fields come from
//! `build.rs`; the rest is read at run time.

/// `(label, value)` rows: the build, then the system it runs on.
pub(crate) fn rows() -> Vec<(&'static str, String)> {
    vec![
        ("Version", env!("CARGO_PKG_VERSION").to_string()),
        ("Commit", format!("{} ({})", env!("ADAU_BUILD_COMMIT"), env!("ADAU_BUILD_COMMIT_DATE"))),
        ("Build", format!("{} {}", env!("ADAU_BUILD_TARGET"), env!("ADAU_BUILD_PROFILE"))),
        ("Compiler", env!("ADAU_BUILD_RUSTC").to_string()),
        ("OS", os_version()),
        ("Display", display()),
    ]
}

/// Rows as plain text, one `Label: value` per line (what Copy puts on the clipboard).
pub(crate) fn text(rows: &[(&str, String)]) -> String {
    rows.iter().map(|(k, v)| format!("{k}: {v}\n")).collect()
}

/// The windowing backend the editor uses (winit takes Wayland when `WAYLAND_DISPLAY` is set, else
/// X11), then the desktop session it runs in.
fn display() -> String {
    if !cfg!(target_os = "linux") {
        return std::env::consts::OS.to_string();
    }
    let backend = if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        "wayland"
    } else if std::env::var_os("DISPLAY").is_some() {
        "x11"
    } else {
        "none"
    };
    let session = [std::env::var("XDG_SESSION_TYPE"), std::env::var("XDG_CURRENT_DESKTOP")]
        .into_iter()
        .filter_map(Result::ok)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    if session.is_empty() {
        backend.to_string()
    } else {
        format!("{backend} (session: {})", session.join(", "))
    }
}

#[cfg(target_os = "linux")]
fn os_version() -> String {
    let pretty = std::fs::read_to_string("/etc/os-release").ok().and_then(|s| {
        s.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=")).map(|v| v.trim_matches('"').to_string())
    });
    let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    format!(
        "{}, Linux {} {}",
        pretty.unwrap_or_else(|| "Linux".into()),
        kernel.trim(),
        std::env::consts::ARCH
    )
}

#[cfg(windows)]
fn os_version() -> String {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let key = wide("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion");
    let get = |name: &str| -> String {
        let mut buf = [0u16; 256];
        let mut size = (buf.len() * 2) as u32;
        let name = wide(name);
        let r = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if r != 0 {
            return String::new();
        }
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..n])
    };
    // ProductName still says "Windows 10" on Windows 11; build ≥ 22000 is 11.
    let build = get("CurrentBuild");
    let mut product = get("ProductName");
    if build.parse::<u32>().is_ok_and(|b| b >= 22000) {
        product = product.replace("Windows 10", "Windows 11");
    }
    let display = get("DisplayVersion");
    let mut s = if product.is_empty() { "Windows".to_string() } else { product };
    if !display.is_empty() {
        s += &format!(" {display}");
    }
    if !build.is_empty() {
        s += &format!(" (build {build})");
    }
    format!("{s}, {}", std::env::consts::ARCH)
}

#[cfg(target_os = "macos")]
fn os_version() -> String {
    let v = std::process::Command::new("sw_vers")
        .arg("-productVersion")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .unwrap_or_default();
    format!("macOS {}, {}", v.trim(), std::env::consts::ARCH)
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
fn os_version() -> String {
    format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_row_has_a_value() {
        let rows = super::rows();
        assert!(rows.iter().all(|(_, v)| !v.trim().is_empty()), "{rows:?}");
        let t = super::text(&rows);
        assert!(t.starts_with(&format!("Version: {}\n", env!("CARGO_PKG_VERSION"))), "{t}");
        assert!(t.contains("Commit: ") && t.contains("Build: "));
    }
}
