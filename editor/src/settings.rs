//! Per-user config files (favorites, recent projects, hardware) under the XDG config dir.

use super::*;

/// The default Favorites set — a curated selection of genuinely-useful cells, all verified to exist
/// in the catalog, plus the synthetic multi-band EQ. Native blocks are keyed by preset label
/// (`native:<label>`, see `toolbox::preset_key`).
pub(crate) const DEFAULT_FAVORITES: &[&str] = &[
    "native:Gain",
    "native:Parametric EQ",
    "native:First-order filter",
    MULTIBAND_EQ_CLASS,
    "native:Crossover",
    "MultAlg",
    "native:Mixer",
    "native:DC",
    "native:Volume (clickless)",
    "family:limiter",
];
/// Path to the persisted UI preferences (`key=value` lines), alongside `favorites.txt`.
pub(crate) fn ui_prefs_path() -> Option<std::path::PathBuf> {
    favorites_path().map(|p| p.with_file_name("ui.txt"))
}

const SHOW_UNSUPPORTED_KEY: &str = "toolbox.show_unsupported";
const PROPS_HIDDEN_KEY: &str = "properties.hidden";
const DELAY_UNIT_KEY: &str = "properties.delay_unit";
const SHOW_PHASE_KEY: &str = "properties.show_phase";

const DEVICE_TRANSPORT_KEY: &str = "device.transport";
const DEVICE_EEPROM_SIZE_KEY: &str = "device.eeprom_size";
const DEVICE_EEPROM_PAGE_KEY: &str = "device.eeprom_page_size";
const DEVICE_EEPROM_ADDR_KEY: &str = "device.eeprom_addr_bytes";
const DEVICE_HOST_KEY: &str = "device.host";
const DEVICE_PORT_KEY: &str = "device.port";
const DEVICE_FRAMING_KEY: &str = "device.framing";
const DEVICE_SERVER_SAFELOAD_KEY: &str = "device.server_safeload";
const LIVE_DIRECT_KEY: &str = "live.direct_writes";

/// A UI preference from `ui.txt` (`key=value`); None if unset or unreadable.
fn load_ui_value(key: &str) -> Option<String> {
    let text = ui_prefs_path().and_then(|p| std::fs::read_to_string(p).ok())?;
    text.lines()
        .filter_map(|l| l.split_once('='))
        .find(|(k, _)| k.trim() == key)
        .map(|(_, v)| v.trim().to_string())
}

/// Set UI preferences in `ui.txt`, keeping the other keys.
fn save_ui_values(entries: &[(&str, String)]) -> std::io::Result<()> {
    let Some(path) = ui_prefs_path() else {
        return Ok(());
    };
    let mut lines: Vec<String> = std::fs::read_to_string(&path)
        .unwrap_or_default()
        .lines()
        .filter(|l| l.split_once('=').is_none_or(|(k, _)| entries.iter().all(|(key, _)| k.trim() != *key)))
        .map(str::to_string)
        .collect();
    lines.extend(entries.iter().map(|(k, v)| format!("{k}={v}")));
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, lines.join("\n") + "\n")
}

/// A boolean UI preference from `ui.txt` (`key=1`); false if unset or unreadable.
fn load_ui_flag(key: &str) -> bool {
    load_ui_value(key).as_deref() == Some("1")
}

/// Set a boolean UI preference in `ui.txt`, keeping the other keys.
fn save_ui_flag(key: &str, on: bool) -> std::io::Result<()> {
    save_ui_values(&[(key, if on { "1" } else { "0" }.to_string())])
}

/// The device connection from `ui.txt` (`device.transport=usbi|tcp`, `device.host`, `device.port`,
/// `device.framing=classic|extended`); the USBi if unset or incomplete.
pub(crate) fn load_connection() -> Connection {
    connection_from(load_ui_value)
}

/// The last TCP board stored in `ui.txt`, even when the USBi is the selected connection.
pub(crate) fn load_last_tcp() -> Option<TcpConfig> {
    tcp_from(load_ui_value)
}

fn connection_from(get: impl Fn(&str) -> Option<String>) -> Connection {
    let usbi = Connection::Usbi(eeprom_from(&get).usbi(sigma100::usbi::UsbiConfig::default()));
    if get(DEVICE_TRANSPORT_KEY).as_deref() != Some("tcp") {
        return usbi;
    }
    tcp_from(get).map(Connection::Tcp).unwrap_or(usbi)
}

/// The self-boot EEPROM: `device.eeprom_size` (bytes; 8 KB if unset), then
/// `device.eeprom_page_size` and `device.eeprom_addr_bytes` (the usual ones for the size if unset
/// or invalid).
fn eeprom_from(get: &impl Fn(&str) -> Option<String>) -> EepromSetup {
    let size = get(DEVICE_EEPROM_SIZE_KEY)
        .and_then(|v| v.parse().ok())
        .filter(|&n: &usize| n > 0)
        .unwrap_or(sigma100::usbi::DEFAULT_EEPROM_SIZE);
    let mut ee = EepromSetup::for_size(size);
    if let Some(p) =
        get(DEVICE_EEPROM_PAGE_KEY).and_then(|v| v.parse().ok()).filter(|p| EEPROM_PAGES.contains(p))
    {
        ee.page = p;
    }
    if let Some(a) = get(DEVICE_EEPROM_ADDR_KEY).and_then(|v| v.parse().ok()).filter(|a| matches!(a, 1 | 2)) {
        ee.addr_bytes = a;
    }
    ee
}

fn tcp_from(get: impl Fn(&str) -> Option<String>) -> Option<TcpConfig> {
    let host = get(DEVICE_HOST_KEY).filter(|h| !h.is_empty())?;
    let port = get(DEVICE_PORT_KEY).and_then(|p| p.parse().ok()).unwrap_or(sigma100::tcp::DEFAULT_PORT);
    let framing = if get(DEVICE_FRAMING_KEY).as_deref() == Some("extended") {
        Framing::Extended
    } else {
        Framing::Classic
    };
    let mut c = eeprom_from(&get).tcp(TcpConfig::new(host, port, framing));
    c.server_safeload = get(DEVICE_SERVER_SAFELOAD_KEY).as_deref() == Some("1");
    Some(c)
}

fn connection_entries(conn: &Connection) -> Vec<(&'static str, String)> {
    match conn {
        Connection::Usbi(c) => vec![
            (DEVICE_TRANSPORT_KEY, "usbi".into()),
            (DEVICE_EEPROM_SIZE_KEY, c.eeprom_size.to_string()),
            (DEVICE_EEPROM_PAGE_KEY, c.eeprom_page_size.to_string()),
            (DEVICE_EEPROM_ADDR_KEY, c.eeprom_addr_bytes.to_string()),
        ],
        Connection::Tcp(c) => vec![
            (DEVICE_TRANSPORT_KEY, "tcp".into()),
            (DEVICE_EEPROM_SIZE_KEY, c.eeprom_size.to_string()),
            (DEVICE_EEPROM_PAGE_KEY, c.eeprom_page_size.to_string()),
            (DEVICE_HOST_KEY, c.host.clone()),
            (DEVICE_PORT_KEY, c.port.to_string()),
            (DEVICE_FRAMING_KEY, if c.framing == Framing::Extended { "extended" } else { "classic" }.into()),
            (DEVICE_SERVER_SAFELOAD_KEY, if c.server_safeload { "1" } else { "0" }.into()),
        ],
        // The simulator is a session mode, not a saved connection.
        Connection::Sim(_) => Vec::new(),
    }
}

/// Whether the toolbox shows legacy / not-yet-compilable cells (default: hidden).
pub(crate) fn load_show_unsupported() -> bool {
    load_ui_flag(SHOW_UNSUPPORTED_KEY)
}

/// Whether the Properties panel is collapsed to its edge strip (default: shown).
pub(crate) fn load_props_hidden() -> bool {
    load_ui_flag(PROPS_HIDDEN_KEY)
}

/// The unit delays are shown in (default: milliseconds).
pub(crate) fn load_delay_unit() -> DelayUnit {
    load_ui_value(DELAY_UNIT_KEY).and_then(|k| DelayUnit::from_key(&k)).unwrap_or_default()
}

/// Whether the response plots show their phase panel (default: hidden).
pub(crate) fn load_show_phase() -> bool {
    load_ui_flag(SHOW_PHASE_KEY)
}

/// Whether live tuning pushes coefficients through the DSP's safeload registers (default: yes; the
/// stored key records the opt-out to direct writes).
const SIM_BACKEND_KEY: &str = "sim.backend";
const SIM_JACK_CLIENT_KEY: &str = "sim.jack_client";
const SIM_JACK_CONNECT_KEY: &str = "sim.jack_connect";

/// The simulation's audio settings from `ui.txt`: (PipeWire / JACK ports instead of a system
/// device, JACK client name, connect DAC0/DAC1 to the system playback).
pub(crate) fn load_sim_audio() -> (bool, String, bool) {
    (
        load_ui_value(SIM_BACKEND_KEY).as_deref() == Some("jack"),
        load_ui_value(SIM_JACK_CLIENT_KEY).unwrap_or_default(),
        load_ui_flag(SIM_JACK_CONNECT_KEY),
    )
}

pub(crate) fn save_sim_audio(jack: bool, client: &str, connect: bool) -> std::io::Result<()> {
    save_ui_values(&[
        (SIM_BACKEND_KEY, if jack { "jack" } else { "system" }.to_string()),
        (SIM_JACK_CLIENT_KEY, client.trim().to_string()),
        (SIM_JACK_CONNECT_KEY, if connect { "1" } else { "0" }.to_string()),
    ])
}

/// Whether this build can offer named PipeWire / JACK ports (Linux, and a libjack is installed).
pub(crate) fn jack_supported() -> bool {
    #[cfg(target_os = "linux")]
    {
        crate::simulation::jack_io::available()
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

pub(crate) fn load_live_safeload() -> bool {
    !load_ui_flag(LIVE_DIRECT_KEY)
}

/// Path to the persisted favorites file, `<config dir>/adau-editor/favorites.txt`; every other
/// settings file lives next to it. The config dir is `$XDG_CONFIG_HOME`, else `%APPDATA%` (Windows,
/// where HOME is usually unset), else `$HOME/.config`. None if none of those is set.
pub(crate) fn favorites_path() -> Option<std::path::PathBuf> {
    #[cfg(test)]
    if let Some(dir) = TEST_CONFIG_DIR.with(|d| d.borrow().clone()) {
        return Some(dir.join("adau-editor").join("favorites.txt"));
    }
    let var =
        |k: &str| std::env::var_os(k).map(std::path::PathBuf::from).filter(|p| !p.as_os_str().is_empty());
    let base = var("XDG_CONFIG_HOME")
        .or_else(|| if cfg!(windows) { var("APPDATA") } else { None })
        .or_else(|| var("HOME").map(|h| h.join(".config")))?;
    Some(base.join("adau-editor").join("favorites.txt"))
}

#[cfg(test)]
thread_local! {
    /// Per-thread config dir for tests, overriding the environment: `XDG_CONFIG_HOME` is
    /// process-wide, so tests that check what lands in the config dir can't rely on it while other
    /// tests run in parallel.
    pub(crate) static TEST_CONFIG_DIR: std::cell::RefCell<Option<std::path::PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// Path to the user's default hardware config (`hardware.txt`, alongside `favorites.txt`): what
/// File ▸ New, the examples and startup begin from. Only **Set as default** writes it.
pub(crate) fn hardware_path() -> Option<std::path::PathBuf> {
    favorites_path().map(|p| p.with_file_name("hardware.txt"))
}

/// Path to the persisted recent-projects list, alongside `favorites.txt`.
pub(crate) fn recent_path() -> Option<std::path::PathBuf> {
    favorites_path().map(|p| p.with_file_name("recent.txt"))
}

pub(crate) const MAX_RECENT: usize = 10;

/// Load the recent-projects list (one path per line, most recent first); empty if missing.
pub(crate) fn load_recent() -> Vec<std::path::PathBuf> {
    let Some(path) = recent_path() else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(std::path::PathBuf::from)
        .take(MAX_RECENT)
        .collect()
}

/// Load favorites from `favorites.txt` (one class name or `family:<id>` per line). If the file
/// exists it OVERRIDES the defaults; if it is missing/unreadable, the defaults are returned. Handled
/// gracefully.
pub(crate) fn load_favorites() -> Vec<String> {
    let defaults = || DEFAULT_FAVORITES.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let Some(path) = favorites_path() else {
        return defaults();
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => favorites_from(&text),
        Err(_) => defaults(),
    }
}

/// Parse `favorites.txt`; a favorited family member (from before families existed) becomes its
/// family entry, and a native class name (from before presets existed) its default preset, listed
/// once.
fn favorites_from(text: &str) -> Vec<String> {
    let mut favs: Vec<String> = Vec::new();
    for key in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(toolbox_key) {
        if !favs.contains(&key) {
            favs.push(key);
        }
    }
    favs
}

impl App {
    /// Persist the favorites list to `favorites.txt`, creating the config dir if missing. Errors
    /// are surfaced in the status line but never panic.
    pub(crate) fn save_favorites(&mut self) {
        let Some(path) = favorites_path() else {
            self.set_status("Favorites not persisted (no XDG_CONFIG_HOME / HOME).");
            return;
        };
        if let Some(dir) = path.parent() {
            if let Err(e) = std::fs::create_dir_all(dir) {
                self.set_status(format!("Favorites save failed: {e}"));
                return;
            }
        }
        let body = self.favorites.join("\n") + "\n";
        if let Err(e) = std::fs::write(&path, body) {
            self.set_status(format!("Favorites save failed: {e}"));
        }
    }

    pub(crate) fn save_show_unsupported(&mut self) {
        if let Err(e) = save_ui_flag(SHOW_UNSUPPORTED_KEY, self.show_unsupported) {
            self.set_status(format!("Couldn't save toolbox preference: {e}"));
        }
    }

    /// Remember the device connection.
    pub(crate) fn save_connection(&mut self) {
        if let Err(e) = save_ui_values(&connection_entries(&self.connection)) {
            self.set_status(format!("Couldn't save the connection setting: {e}"));
        }
    }

    /// Choose safeload vs direct writes for live tuning and remember the choice.
    pub(crate) fn set_live_safeload(&mut self, on: bool) {
        self.live_safeload = on;
        if let Err(e) = save_ui_flag(LIVE_DIRECT_KEY, !on) {
            self.set_status(format!("Couldn't save the live-tuning preference: {e}"));
        }
    }

    /// Show or hide the Properties panel and remember the choice.
    pub(crate) fn set_props_hidden(&mut self, hidden: bool) {
        self.props_hidden = hidden;
        if let Err(e) = save_ui_flag(PROPS_HIDDEN_KEY, hidden) {
            self.set_status(format!("Couldn't save panel preference: {e}"));
        }
    }

    /// Show delays in `unit` and remember the choice.
    pub(crate) fn set_delay_unit(&mut self, unit: DelayUnit) {
        self.delay_unit = unit;
        if let Err(e) = save_ui_values(&[(DELAY_UNIT_KEY, unit.key().to_string())]) {
            self.set_status(format!("Couldn't save the delay unit: {e}"));
        }
    }

    /// Show or hide the response plots' phase panel and remember the choice.
    pub(crate) fn set_show_phase(&mut self, on: bool) {
        self.show_phase = on;
        if let Err(e) = save_ui_flag(SHOW_PHASE_KEY, on) {
            self.set_status(format!("Couldn't save the phase-view preference: {e}"));
        }
    }

    /// Write the recent-files list. On failure, returns a sentence to append to the status line
    /// (callers set their own status right after, so this doesn't set it itself).
    pub(crate) fn save_recent(&mut self) -> Result<(), String> {
        let Some(path) = recent_path() else {
            return Ok(());
        };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let body: String = self.recent.iter().map(|p| format!("{}\n", p.display())).collect();
        crate::project::write_atomic(&path, body.as_bytes())
            .map_err(|e| format!(" ⚠ The recent-files list wasn't updated ({}: {e}).", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn favorited_family_members_become_their_family() {
        let favs =
            favorites_from("Gain1940AlgNS\nSWGain1940DBAlg\nMultAlg\n# note\nfamily:mute\nMuteNoSlewAlg\n");
        assert_eq!(favs, ["family:gain", "MultAlg", "family:mute"]);
        // A native class saved by a build without presets becomes its default preset.
        let favs = favorites_from("Native.Gain\nnative:Gain\nNative.EQ\nnative:Tone\n");
        assert_eq!(favs, ["native:Gain", "native:Parametric EQ", "native:Tone"]);
        // The blocks merged into Native.Gain become the Gain preset doing their job.
        let favs = favorites_from("native:Volume\nnative:Mute\nNative.Polarity\nnative:Polarity\n");
        assert_eq!(favs, ["native:Volume (clickless)", "native:Gain"]);
        // The blocks and presets merged into Native.Mixer become the mixer preset doing their job.
        let favs = favorites_from(
            "native:Mixer 2→1\nnative:Stereo mixer 4→2\nnative:Mux\nNative.Mux\nnative:Mux (clickless)\n\
             native:Demux\nNative.Demux\nNative.Crossfade\nnative:Crossfade\n",
        );
        assert_eq!(favs, ["native:Mixer", "native:Source select", "native:Router", "native:Crossfade"]);
        // The 2- and 3-way crossover presets are the one crossover.
        let favs = favorites_from(
            "native:Crossover 2-way
native:Crossover 3-way
Native.Crossover
",
        );
        assert_eq!(favs, ["native:Crossover"]);
        // Every key the old favorites map to is a toolbox entry.
        let keys: Vec<String> = catalog_entries().iter().map(|e| e.key()).collect();
        for k in favorites_from(
            "native:Volume\nNative.Polarity\nnative:Mux\nNative.Demux\nnative:Mixer 2→1\n\
                 native:Crossover 3-way\n",
        ) {
            assert!(keys.contains(&k), "{k}");
        }
    }

    #[test]
    fn connection_round_trips_through_ui_prefs_entries() {
        for conn in [
            Connection::default(),
            Connection::Tcp(TcpConfig::new("192.168.1.50", 8086, Framing::Classic)),
            Connection::Tcp(TcpConfig::new("dsp.local", 9000, Framing::Extended)),
            Connection::Usbi(sigma100::usbi::UsbiConfig::default().with_eeprom_size(32768)),
            Connection::Usbi(sigma100::usbi::UsbiConfig::default().with_eeprom_size(2048)),
            Connection::Tcp(TcpConfig::new("b", 1, Framing::Classic).with_eeprom_size(2048)),
            // The page size and address width the user chose over the usual ones for the size.
            Connection::Usbi(sigma100::usbi::UsbiConfig {
                eeprom_page_size: 32,
                eeprom_addr_bytes: 1,
                ..Default::default()
            }),
            Connection::Tcp(TcpConfig { eeprom_page_size: 16, ..TcpConfig::new("c", 2, Framing::Extended) }),
        ] {
            let entries = connection_entries(&conn);
            let back = connection_from(|k| entries.iter().find(|(key, _)| *key == k).map(|(_, v)| v.clone()));
            assert_eq!(back, conn);
        }
        // A page size or address width that isn't offered falls back to the usual one for the size.
        let bad = |k: &str| match k {
            DEVICE_EEPROM_SIZE_KEY => Some("4096".to_string()),
            DEVICE_EEPROM_PAGE_KEY => Some("33".to_string()),
            DEVICE_EEPROM_ADDR_KEY => Some("3".to_string()),
            _ => None,
        };
        assert_eq!(eeprom_from(&bad), EepromSetup::for_size(4096));
        // A TCP setting without a host falls back to the USBi.
        assert_eq!(
            connection_from(|k| (k == DEVICE_TRANSPORT_KEY).then(|| "tcp".to_string())),
            Connection::default()
        );
    }
}
