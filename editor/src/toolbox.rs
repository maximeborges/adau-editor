//! The cell toolbox: catalog tree, search, favorites, and drag-to-place.

use super::*;

/// Drag-and-drop payload: what to spawn when a toolbox item is dropped on the canvas.
#[derive(Clone)]
pub(crate) enum Spawn {
    In,
    Out,
    Cell(String),
    /// A native block preset (index into `sigma100::native::PRESETS`): its class with the
    /// preset's settings.
    Native(usize),
    Group,
    Switch,
    PortIn,
    PortOut,
}

impl Spawn {
    /// The node to create; a new Output routes to `digout` (see [`App::next_free_digout`]).
    pub(crate) fn into_kind(self, digout: u16) -> Kind {
        match self {
            Spawn::In => Kind::In { mode: InMode::I2s },
            Spawn::Out => Kind::Out { digout },
            Spawn::Cell(n) => Kind::Cell(n),
            Spawn::Native(p) => Kind::Cell(sigma100::native::PRESETS[p].class.to_string()),
            Spawn::Group | Spawn::Switch => Kind::Group,
            // the slot is assigned on creation (`App::add_node_at`)
            Spawn::PortIn => Kind::PortIn { slot: 0 },
            Spawn::PortOut => Kind::PortOut { slot: 0 },
        }
    }
}

/// Favorites / reveal key prefix of a native preset entry (`native:<preset label>`).
pub(crate) const NATIVE_KEY: &str = "native:";

/// The toolbox key of native preset `p`.
pub(crate) fn preset_key(p: usize) -> String {
    format!("{NATIVE_KEY}{}", sigma100::native::PRESETS[p].label)
}

/// The preset a native class is listed under by default: its first (the registry default).
fn default_preset(class: &str) -> Option<usize> {
    sigma100::native::PRESETS.iter().position(|p| p.class == class)
}

impl App {
    /// Place `sp` at `pos` (world coords): the node, a Switch's cases, a native preset's settings.
    pub(crate) fn spawn_at(&mut self, sp: Spawn, pos: Pos2) {
        let digout = self.next_free_digout();
        self.add_node_at(sp.clone().into_kind(digout), pos);
        self.spawned(sp);
    }

    /// Place `sp` near the centre of the view (a toolbox click).
    pub(crate) fn spawn(&mut self, sp: Spawn) {
        let digout = self.next_free_digout();
        self.add_node(sp.clone().into_kind(digout));
        self.spawned(sp);
    }

    /// What placing `sp` adds after the node itself (the node just added is the last one).
    fn spawned(&mut self, sp: Spawn) {
        let i = self.nodes.len() - 1;
        match sp {
            Spawn::Switch => self.make_switch(i),
            Spawn::Native(p) => self.apply_preset(i, p),
            _ => {}
        }
    }

    /// Give native node `i` preset `p`'s settings (one channel). Only for a node just placed: its
    /// pins are re-derived, and it has no wires yet.
    pub(crate) fn apply_preset(&mut self, i: usize, p: usize) {
        let Some(preset) = sigma100::native::PRESETS.get(p) else { return };
        let Some(n) = self.nodes.get_mut(i) else { return };
        if !matches!(&n.kind, Kind::Cell(c) if c == preset.class) {
            return;
        }
        n.native = Some((preset.build)(1));
        n.refresh_native();
    }

    /// The first output (DAC0..3, then DIG0..7) no Output node uses yet, so placing several
    /// outputs doesn't route them all to the same DAC.
    pub(crate) fn next_free_digout(&self) -> u16 {
        let used = |d: u16| self.nodes.iter().any(|n| matches!(n.kind, Kind::Out { digout } if digout == d));
        DIGOUTS.iter().map(|&(_, d)| d).find(|&d| !used(d)).unwrap_or(DIGOUTS[0].1)
    }
}

/// Compact a cell's friendly name for the node header: "1 Channel - Double Precision" -> "1ch - Double Precision".
pub(crate) fn abbrev(name: &str) -> String {
    name.replace(" Channel", "ch").replace(" channel", "ch")
}

/// A clearer, *coherent* display name than SigmaStudio's cryptic `AlgFriendlyName` for cells whose
/// harvested name doesn't say what they are. Naming convention:
///   • Filters (parametric-EQ family + first-order): `Filter [Nch ]- {1st|2nd} order`
///     — the `Nch` qualifier appears only when there is more than one channel.
///   • Crossovers: `{N}-Way Crossover`.
///   • Precision (shared across all of the above): double precision is flagged ` (2x prec.)`;
///     single precision is the unmarked base name.
/// Anything not matched keeps its harvested friendly name.
pub(crate) fn display_name(class: &str) -> String {
    let tree = catalog::tree_path(class);
    // Precision suffix — the one convention shared by every renamed family.
    let prec = if tree.contains("Double Precision") { " (2x prec.)" } else { "" };

    // Crossovers: "{N}-Way Crossover".
    if class.starts_with("CrossoverFilter") {
        let ways = if class.contains("3Way") { "3-Way" } else { "2-Way" };
        return format!("{ways} Crossover{prec}");
    }
    // Order filters — the EQ1940 family and the first-order filter (but NOT the `*.Lookup.*`
    // tone-lookup cells that also live under those trees).
    let is_order_filter = (tree.starts_with("First Order") || tree.starts_with("Second Order"))
        && !tree.contains("Lookup")
        && (class.starts_with("EQ1940") || class == "FistOrderSingle");
    if is_order_filter {
        let order = if tree.starts_with("First Order") { "1st order" } else { "2nd order" };
        let ch = catalog::pins(class).map(|(i, _)| i).unwrap_or(1);
        let ch_part = if ch > 1 { format!("{ch}ch ") } else { String::new() };
        return format!("Filter {ch_part}- {order}{prec}");
    }
    match class {
        // SigmaStudio names that are typos, code identifiers or lower-case fragments.
        "MultCtrlDelGrowAlg" => "Delay".into(),
        "DCInpAlg" => "DC input".into(),
        "DivisionAlgDB" => "Division (dB)".into(),
        "ValueCrossAlg" => "Value Cross Detect".into(),
        "SignalDetectAlg" => "Signal Detection".into(),
        "StateVarQAlg" => "State Variable Filter".into(),
        "StateVarQVarFAlg" => "State Variable Filter (variable freq)".into(),
        "StateVarAlg" => "State Variable Filter (low freq)".into(),
        "BufferAlg" => "Logic Buffer".into(),
        "TrackFiltAlg" => "Tracking Filter".into(),
        // Names that hide what the cell does (behaviour checked in the simulator).
        "LogicAlgst" => "Logic AND".into(), // 1.0 when both inputs are non-zero
        "ZeroCompareAlg" => "Is Zero".into(), // its flag when the input is exactly 0
        "EQ1940Invert" => "Invert (polarity)".into(), // the signal × ±1, not a logic NOT
        "AdderAlg" => "Adder".into(),
        "ReadBackAlg" => "Readback".into(),
        "TimerAlgExt" => "Timer (external count)".into(),
        "SevenBandLevelDet" => "Level Detector — 7 bands".into(),
        "LevelDetGrowPinOutSimp" => "Level Detector — minimal".into(),
        "LevelDetGrowPinOutSimpDouble" => "Level Detector — minimal (2x prec.)".into(),
        "SingleBandLevelDetwOutDisplay2ndGen" => "Level Detector — Single Band, readout".into(),
        "SingleBand_noRMS_2ndGen" => "Level Detector — Single Band, readout (low cost)".into(),
        _ => catalog::friendly(class).trim().to_string(),
    }
}

/// Curated top-level toolbox grouping.
///
/// SigmaStudio's per-cell `TreeToolBoxAtt` (e.g. "Second Order.Double Precision.1 Ch") omits the
/// GUI's real top-level folder — that root ("Filters", "Dynamics Processors", …) is built by the
/// IC control, which we haven't reversed. Without it, categories like "First Order"/"Second Order"
/// don't read as filters. So we synthesize a clear top-level parent from the original category (or,
/// for cells with no category, from the class name).
///
/// The ORIGINAL SigmaStudio path is preserved verbatim: it's the `tree` field in
/// `engine/src/catalog_names.rs` and is shown as-is in the Properties panel. This function only
/// adds a parent for navigation — it never rewrites the original leaves.
///
/// Mapping (original category -> our top group):
///   Filters            <- Second Order, First Order, Crossover, DCBlock*
///   Dynamics Processors <- RMS, Peak, Level Detectors, Envelope, Combo: RMS + Peak,
///                          Dynamic Processing, Signal Detect, *Detect*/*RMS*/*Peak* (uncategorized)
///   Mixers             <- Mixers, Dynamic Mixers, *Mixer* (uncategorized)
///   Volume Controls    <- Adjustable Gain, External Gain Output, Loudness, Mute
///   Sources            <- Oscillators, White Noise, Chime, Chime with Gain, DC, Linear Sweep,
///                          Logarithmic Sweep, String Sound Synthesis
///   Non-Linear         <- Clippers
///   Effects            <- Effects, Surround, Surround & 3D Audio, Transforms, Dynamic Bass
///   Routing            <- Multiplexers, Demultiplexers, Splitters, Switch (0,1), Cross Fade, GPIO*
///   Look Up Tables     <- Look Up Tables, ParamToneIndex* (uncategorized)
///   Logic & Control    <- Logic, Counters, Stop Watches, State Machine, Interpolator, Voltage Controlled
///   Basic DSP          <- Arithmetic Operations
///   DSP Functions      <- DSP Functions
///   Miscellaneous      <- Miscellaneous + anything unmatched
pub(crate) fn top_group(category: &str, class: &str) -> &'static str {
    match category {
        "Second Order" | "First Order" | "Crossover" => "Filters",
        "RMS" | "Peak" | "Level Detectors" | "Envelope" | "Combo: RMS + Peak" | "Dynamic Processing"
        | "Signal Detect" => "Dynamics Processors",
        "Mixers" | "Dynamic Mixers" => "Mixers",
        "Adjustable Gain" | "External Gain Output" | "Loudness" | "Mute" => "Volume Controls",
        "Oscillators"
        | "White Noise"
        | "Chime"
        | "Chime with Gain"
        | "DC"
        | "Linear Sweep"
        | "Logarithmic Sweep"
        | "String Sound Synthesis" => "Sources",
        "Clippers" => "Non-Linear",
        "Effects" | "Surround" | "Surround & 3D Audio" | "Transforms" | "Dynamic Bass" => "Effects",
        "Multiplexers" | "Demultiplexers" | "Splitters" | "Switch (0,1)" | "Cross Fade" => "Routing",
        "Look Up Tables" => "Look Up Tables",
        "Logic" | "Counters" | "Stop Watches" | "State Machine" | "Interpolator" | "Voltage Controlled" => {
            "Logic & Control"
        }
        "Arithmetic Operations" => "Basic DSP",
        "DSP Functions" => "DSP Functions",
        "Miscellaneous" => "Miscellaneous",
        // cells with no SigmaStudio category ("Uncategorized"): classify by class name
        _ => {
            let c = class;
            if c.contains("Mixer") {
                "Mixers"
            } else if c.contains("Detect")
                || c.contains("RMS")
                || c.contains("Peak")
                || c.contains("Envelope")
                || c.contains("NoPostGain")
            {
                "Dynamics Processors"
            } else if c.contains("DCBlock") {
                "Filters"
            } else if c.contains("DCInput") || c.starts_with("DC") {
                "Sources"
            } else if c.contains("GPIO") {
                "Routing"
            } else if c.contains("ParamToneIndex") {
                "Look Up Tables"
            } else {
                "Miscellaneous"
            }
        }
    }
}

/// One toolbox catalog entry: class name + display metadata + availability.
#[derive(Clone)]
pub(crate) struct CatEntry {
    pub(crate) class: String,     // catalog class name (e.g. "EQ1940Single")
    pub(crate) friendly: String,  // toolbox leaf label, unique within its folder
    pub(crate) title: String,     // standalone name (canvas title, Favorites, search hits)
    pub(crate) path: Vec<String>, // toolbox tree folders (TreeToolBoxAtt split on '.')
    pub(crate) search: String,    // lowercased class+names+path for filtering
    /// Marked `[Obsolete]` in SigmaStudio (kept only so old projects load).
    pub(crate) legacy: bool,
    /// SigmaStudio keeps the cell out of its own toolbox (no hosting control), if so — and why.
    pub(crate) not_in_toolbox: bool,
    /// Compiles to the same program as this other toolbox entry (its title): hidden like a legacy
    /// cell, still loaded from projects and imports.
    pub(crate) duplicate_of: Option<&'static str>,
    /// Why the cell can't be used yet (it doesn't compile), if so.
    pub(crate) problem: Option<String>,
    /// A SigmaStudio cell a native block fully covers (that block's name): hidden like a legacy
    /// cell, still loaded from projects and imports (see `sigma100::native::NativeInfo::replaces`).
    pub(crate) replaced_by: Option<&'static str>,
    /// A native block (our own code generator), listed first in its category.
    pub(crate) native: bool,
    /// The native preset this entry places (index into `sigma100::native::PRESETS`); several
    /// entries can share a native class.
    pub(crate) preset: Option<usize>,
    /// This entry stands for a whole family (see `families`); `class` is the variant it places.
    pub(crate) family: Option<&'static str>,
    /// The family this class is a variant of: the class is then reached through the family's entry
    /// and its panel selectors, not listed on its own.
    pub(crate) member_of: Option<&'static str>,
}

impl CatEntry {
    /// Favorites / reveal key: `family:<id>` for a family entry, `native:<label>` for a native
    /// preset, else the class.
    pub(crate) fn key(&self) -> String {
        match (self.family, self.preset) {
            (Some(id), _) => format!("{FAMILY_KEY}{id}"),
            (None, Some(p)) => preset_key(p),
            (None, None) => self.class.clone(),
        }
    }

    /// What dragging or clicking this entry places.
    pub(crate) fn spawn(&self) -> Spawn {
        match self.preset {
            Some(p) => Spawn::Native(p),
            None => Spawn::Cell(self.class.clone()),
        }
    }

    /// Listed in the toolbox tree and search (family members are reached through their family).
    pub(crate) fn listed(&self) -> bool {
        self.member_of.is_none()
    }

    /// Offered in the toolbox by default.
    pub(crate) fn available(&self) -> bool {
        !self.legacy
            && !self.not_in_toolbox
            && self.duplicate_of.is_none()
            && self.replaced_by.is_none()
            && !DISPLAY_ONLY.contains(&self.class.as_str())
            && self.problem.is_none()
    }

    /// Why the entry is hidden by default, for its hover text.
    pub(crate) fn note(&self) -> Option<String> {
        if let Some(p) = &self.problem {
            return Some(format!("Not supported yet — doesn't compile:\n{p}"));
        }
        if let Some(native) = self.replaced_by {
            return Some(format!(
                "SigmaStudio cell, replaced by the native block {native}, which does the same and more: \
                 use that instead (kept for imported projects; in Compatible mode {native} compiles to \
                 SigmaStudio's own cells)."
            ));
        }
        if self.legacy {
            return Some("Legacy cell (marked obsolete in SigmaStudio; kept for old projects).".into());
        }
        if let Some(other) = self.duplicate_of {
            return Some(format!("Same program as {other}: use that instead (kept for imported projects)."));
        }
        if DISPLAY_ONLY.contains(&self.class.as_str()) {
            return Some(
                "Only passes the audio through: its level shows in SigmaStudio's own window, which this \
                 editor doesn't have yet. Use Level Detector — RTA to output (levels on pins) with a \
                 Readback cell."
                    .into(),
            );
        }
        if self.not_in_toolbox {
            return Some(
                "Not offered in SigmaStudio's own toolbox (no control hosts it; it only appears in \
                 imported projects)."
                    .into(),
            );
        }
        None
    }
}

/// Level meters whose only output is the audio passed through: the level they measure is read by
/// SigmaStudio's display, not by any pin, and our Meters don't read their internal words yet.
const DISPLAY_ONLY: &[&str] = &[
    "LevelDetGrow",
    "LevelDetGrowPinOutSimp",
    "LevelDetGrowPinOutSimpDouble",
    "SevenBandLevelDet",
    "SingleBandLevelDet",
    "SingleBandLevelDetwOutDisplay2ndGen",
    "SingleBand_noRMS_2ndGen",
];

/// Cells that compile to exactly the same program as another toolbox cell: `(duplicate, original,
/// how the original is found in the toolbox)`. Checked by `duplicates_compile_identically`.
const DUPLICATES: &[(&str, &str, &str)] = &[
    // SigmaStudio's older single-control mixer.
    ("SingleCtrlMixer1940", "SingleCtrlMixerNEW1940", "Mixer (Type: Single control)"),
    // Only its inputs grow here, into one output.
    ("NxNMixer1940Alg", "MultCtrlMixer1940Alg", "Mixer (Type: Multiple controls)"),
];

fn duplicate_of(class: &str) -> Option<&'static str> {
    DUPLICATES.iter().find(|d| d.0 == class).map(|d| d.2)
}

/// The toolbox catalog: every placeable catalog cell plus the synthetic cells, with unique labels,
/// sorted by folder then label. Computed once (it probe-compiles every cell).
pub(crate) fn catalog_entries() -> &'static [CatEntry] {
    static ENTRIES: std::sync::OnceLock<Vec<CatEntry>> = std::sync::OnceLock::new();
    ENTRIES.get_or_init(compute_catalog)
}

pub(crate) fn build_catalog() -> Vec<CatEntry> {
    catalog_entries().to_vec()
}

/// Standalone display name of a cell class (canvas node title, drag preview).
pub(crate) fn cell_title(class: &str) -> String {
    entry_for(class).map(|e| e.title.clone()).unwrap_or_else(|| display_name(class))
}

/// The catalog entry of a concrete class (never a family entry, which shares its default's class;
/// for a native class, its default preset's entry).
pub(crate) fn entry_for(class: &str) -> Option<&'static CatEntry> {
    let preset = default_preset(class);
    catalog_entries().iter().find(|e| e.family.is_none() && e.class == class && e.preset == preset)
}

/// The toolbox key that leads to `class`: its family's entry for a family variant, a native class's
/// default preset, else itself. Also maps a key saved by an older build: a native class name
/// (`Native.Gain`) becomes its default preset's key, a block merged into `Native.Gain`
/// (`Native.Volume`, `Native.Mute`, `Native.Polarity`, by class or preset key) the Gain preset
/// that does its job, and a block or preset merged into `Native.Mixer` (`Native.Mux`,
/// `Native.Demux`, `Native.Crossfade`; the presets "Mixer 2→1", "Stereo mixer 4→2", "Mux",
/// "Mux (clickless)", "Demux") the mixer preset that does its job; the "Crossover 2-way" and
/// "Crossover 3-way" presets are the one "Crossover".
pub(crate) fn toolbox_key(class: &str) -> String {
    let preset = |label: &str| format!("{NATIVE_KEY}{label}");
    match class.strip_prefix(NATIVE_KEY).or_else(|| class.strip_prefix(sigma100::native::PREFIX)) {
        Some("Volume" | "Mute") => return preset("Volume (clickless)"),
        Some("Polarity") => return preset("Gain"),
        Some("Mixer 2→1" | "Stereo mixer 4→2") => return preset("Mixer"),
        Some("Mux" | "Mux (clickless)") => return preset("Source select"),
        Some("Demux") => return preset("Router"),
        Some("Crossfade") => return preset("Crossfade"),
        Some("Crossover 2-way" | "Crossover 3-way") => return preset("Crossover"),
        _ => {}
    }
    if let Some(p) = default_preset(class) {
        return preset_key(p);
    }
    match family_of(class) {
        Some(f) => f.key(),
        None => class.to_string(),
    }
}

/// SigmaStudio's own folders for a catalog class (kept for labels that need their context).
fn toolbox_path(class: &str) -> Vec<String> {
    let tree = catalog::tree_path(class);
    let orig: Vec<String> = tree.split('.').map(|s| s.to_string()).collect();
    let group = top_group(&orig[0], class);
    if orig[0] == "Uncategorized" {
        vec![group.to_string()] // drop the meaningless "Uncategorized" word
    } else if group == orig[0] {
        orig // category already is its own top group
    } else {
        std::iter::once(group.to_string()).chain(orig).collect()
    }
}

/// Words that say nothing about what a cell does on their own ("Mono", "No Slew (Standard)", …).
const GENERIC_WORDS: &[&str] = &[
    "mono",
    "stereo",
    "slew",
    "sw",
    "hw",
    "no",
    "standard",
    "rctype",
    "rc",
    "type",
    "clickless",
    "ch",
    "channel",
    "channels",
    "single",
    "double",
    "precision",
    "prec",
    "x",
    "w",
    "with",
    "multiple",
    "control",
    "ctrl",
];

fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(|w| w.to_lowercase()).collect()
}

/// A name that doesn't read meaningfully without its toolbox folder around it.
pub(crate) fn is_weak_name(name: &str) -> bool {
    let w = words(name);
    w.is_empty()
        || w.iter().all(|w| GENERIC_WORDS.contains(&w.as_str()) || w.chars().all(|c| c.is_ascii_digit()))
}

/// The cell family a weak name gets prefixed with on the canvas ("Mute — No Slew (Standard)").
fn family(class: &str) -> String {
    let tree = catalog::tree_path(class);
    let segs: Vec<&str> = tree.split('.').collect();
    match (segs[0], segs.get(1).copied()) {
        ("Uncategorized", _) if class.starts_with("GPIOmux") => "GPIO Mux".into(),
        ("Uncategorized", _) => top_group(segs[0], class).into(),
        // Index muxes and the Mux Switch cells are one Mux (families.rs).
        ("Multiplexers", Some("Index Selectable" | "Switch")) => "Mux".into(),
        ("Demultiplexers", _) => "Demux".into(),
        ("Splitters", _) => "Splitter".into(),
        ("Mixers", _) => "Mixer".into(),
        ("Clippers", _) => "Clipper".into(),
        ("Level Detectors", _) => "Level Detector".into(),
        ("Adjustable Gain", _) => "Gain".into(),
        ("Oscillators", _) => "Oscillator".into(),
        ("DSP Functions", Some("Delay")) => "Delay".into(),
        (s, _) => s.into(),
    }
}

/// Does `name` already mention `fam` (so prefixing it would be redundant)?
fn mentions(name: &str, fam: &str) -> bool {
    let nw = words(name);
    words(fam).iter().any(|f| {
        let f = f.trim_end_matches('s');
        f.len() > 2 && nw.iter().any(|n| n.starts_with(f) || f.starts_with(n.as_str()) && n.len() > 2)
    })
}

/// Standalone name for a cell whose toolbox label is `label`: weak labels, and labels that merely
/// repeat their tree leaf, get their family prefixed.
/// Standalone title for a limiter / compressor (curve-table dynamics cells and the fixed-curve
/// limiter): `"<Detector> Limiter/Compressor — <tags>"`, e.g. "Peak Limiter/Compressor — Stereo,
/// Full range". SigmaStudio's names hide what these cells are ("Stereo Peak Full Range(No Post
/// Gain)"); the tags keep only what sets a variant apart, dropping its defaults (standard
/// resolution, lower range, no post gain, internal detector). None for every other cell.
pub(crate) fn dynamics_title(class: &str) -> Option<String> {
    if class == "limiterAlg" {
        return Some("RMS Limiter — Fixed curve, Indicator".into());
    }
    // Same set as the Limiter / Compressor family (compressor folders only).
    dynamics_attrs(class)?;
    let std = uses_std_curve(class);
    let tree = catalog::tree_path(class);
    let friendly = catalog::friendly(class);
    let segs: Vec<&str> = tree.split('.').collect();
    let has = |s: &str| segs.contains(&s);
    let detector = if segs.iter().any(|s| s.starts_with("Combo")) {
        "Peak+RMS"
    } else if has("Peak") {
        "Peak"
    } else {
        "RMS"
    };
    let mut tags: Vec<&str> = Vec::new();
    if has("Mono") || friendly.starts_with("Mono") {
        tags.push("Mono");
    } else if has("Stereo") || friendly.contains("Stereo") {
        tags.push("Stereo");
    } else if has("N-Channel") {
        tags.push("Multi-channel");
    }
    if std {
        tags.push("Standard curve");
    }
    if friendly.starts_with("Independent") {
        tags.push("Independent");
    }
    if segs.iter().any(|s| s.starts_with("Full Range")) {
        tags.push("Full range");
    }
    if has("High Resolution") {
        tags.push("Hi-res");
    }
    if has("Ext Detector Input") || has("Ext Detect") || friendly.contains("Ext. Detect") {
        tags.push("Ext. detect");
    }
    if has("External Gain Output") {
        tags.push("Gain out");
    }
    if has("Post Gain") {
        tags.push("Post gain");
    }
    if has("Fast Release") {
        tags.push("Fast release");
    }
    if has("Attack") {
        tags.push("Attack-hold-decay");
    }
    if friendly.contains("Hold and Decay") {
        tags.push("No hold/decay");
    }
    if friendly.contains("(Display)") {
        tags.push("Display");
    }
    let base = format!("{detector} Limiter/Compressor");
    Some(if tags.is_empty() { base } else { format!("{base} — {}", tags.join(", ")) })
}

fn standalone(class: &str, base: &str, label: &str) -> String {
    let tree = catalog::tree_path(class);
    let segs: Vec<&str> = tree.split('.').collect();
    let repeats_leaf = segs.len() >= 2 && segs.last().is_some_and(|l| l.eq_ignore_ascii_case(base));
    if !is_weak_name(base) && !repeats_leaf {
        return label.to_string();
    }
    let fam = family(class);
    if mentions(base, &fam) {
        label.to_string()
    } else {
        format!("{fam} — {label}")
    }
}

/// Split a class name into words at case, digit and `_` boundaries, keeping acronyms ("VCOAlg" →
/// VCO, Alg) and ordinals ("3rdGen" → 3rd, Gen) together.
fn class_tokens(class: &str) -> Vec<String> {
    let cs: Vec<char> = class.chars().collect();
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    for (i, &c) in cs.iter().enumerate() {
        if c == '_' {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            continue;
        }
        let boundary = i > 0 && cs[i - 1] != '_' && {
            let p = cs[i - 1];
            let next_lower = cs.get(i + 1).is_some_and(|n| n.is_lowercase());
            (c.is_uppercase() && (p.is_lowercase() || p.is_ascii_digit() || (p.is_uppercase() && next_lower)))
                || (c.is_ascii_digit() && !p.is_ascii_digit())
        };
        if boundary && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
        cur.push(c);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Readable forms of class-name fragments that distinguish otherwise identically named cells.
const TOKEN_HINTS: &[(&str, &str)] =
    &[("Ex Trig", "ext. trigger"), ("F", "variable freq"), ("Quad Out", "quadrature"), ("VCO", "")];

/// Class-name fragments that carry no meaning for a user (versions, suffixes).
const NOISE_TOKENS: &[&str] = &["Alg", "New", "Fix", "Rev", "Gen", "rd", "nd", "B"];

/// Distinguishing hints for a group of entries sharing one name, in order of preference: the first
/// differing toolbox folder; a meaningful class-name difference ("Reset", "ext. trigger"); input or
/// output counts; finally whatever class-name tokens differ.
fn hints(
    members: &[usize],
    classes: &[String],
    paths: &[Vec<String>],
    pins: &[(usize, usize)],
) -> Vec<String> {
    let distinct = |vals: Vec<String>| {
        let mut sorted = vals.clone();
        sorted.sort();
        sorted.dedup();
        (sorted.len() == vals.len()).then_some(vals)
    };
    let depth = members.iter().map(|&i| paths[i].len()).max().unwrap_or(0);
    for k in 0..depth {
        if let Some(v) =
            distinct(members.iter().map(|&i| paths[i].get(k).cloned().unwrap_or_default()).collect())
        {
            return v;
        }
    }
    let toks: Vec<Vec<String>> = members.iter().map(|&i| class_tokens(&classes[i])).collect();
    let common: Vec<&String> = toks[0].iter().filter(|t| toks.iter().all(|ts| ts.contains(t))).collect();
    let diffs: Vec<String> = toks
        .iter()
        .map(|ts| ts.iter().filter(|t| !common.contains(t)).cloned().collect::<Vec<_>>().join(" "))
        .collect();
    let meaningful =
        |d: &str| d.split(' ').any(|t| t.chars().any(|c| c.is_alphabetic()) && !NOISE_TOKENS.contains(&t));
    let readable: Vec<String> = diffs
        .iter()
        .map(|d| match TOKEN_HINTS.iter().find(|(k, _)| k == d) {
            Some((_, v)) => v.to_string(),
            None if d.chars().all(|c| !c.is_lowercase()) => d.clone(), // acronym: keep as-is
            None => d.to_lowercase(),
        })
        .collect();
    let empties = readable.iter().filter(|d| d.is_empty()).count();
    if empties <= 1 && diffs.iter().filter(|d| !d.is_empty()).all(|d| meaningful(d)) {
        if let Some(v) = distinct(readable) {
            return v;
        }
    }
    let count = |n: usize, what: &str| match n {
        0 => format!("no {what}"),
        n => format!("{n} {what}"),
    };
    if let Some(v) = distinct(members.iter().map(|&i| count(pins[i].0, "in")).collect()) {
        return v;
    }
    if let Some(v) = distinct(members.iter().map(|&i| count(pins[i].1, "out")).collect()) {
        return v;
    }
    diffs
}

/// Make names unique under `key(i, names)` (the name plus whatever scope it must be unique in),
/// keeping the current (non-legacy) cell's name clean where possible and tagging legacy cells.
fn disambiguate(
    names: &mut [String],
    key: &dyn Fn(usize, &[String]) -> String,
    classes: &[String],
    paths: &[Vec<String>],
    pins: &[(usize, usize)],
    legacy: &[bool],
) {
    let mut groups: std::collections::BTreeMap<String, Vec<usize>> = Default::default();
    for i in 0..names.len() {
        groups.entry(key(i, names)).or_default().push(i);
    }
    for members in groups.into_values().filter(|m| m.len() > 1) {
        let (old, cur): (Vec<usize>, Vec<usize>) = members.iter().partition(|&&i| legacy[i]);
        let mut suffix: Vec<Vec<String>> = vec![Vec::new(); names.len()];
        for set in [&cur, &old] {
            if set.len() > 1 {
                for (&i, h) in set.iter().zip(hints(set, classes, paths, pins)) {
                    if !h.is_empty() {
                        suffix[i].push(h);
                    }
                }
            }
        }
        for &i in &old {
            suffix[i].push("legacy".into());
        }
        for &i in &members {
            if !suffix[i].is_empty() {
                names[i] = format!("{} ({})", names[i], suffix[i].join(", "));
            }
        }
    }
    // Last resort: anything still colliding gets its class name.
    let mut seen: std::collections::HashMap<String, usize> = Default::default();
    for i in 0..names.len() {
        *seen.entry(key(i, names)).or_default() += 1;
    }
    let dup: Vec<usize> = (0..names.len()).filter(|&i| seen[&key(i, names)] > 1).collect();
    for i in dup {
        names[i] = format!("{} [{}]", names[i], classes[i]);
    }
}

fn compute_catalog() -> Vec<CatEntry> {
    let mut classes: Vec<String> = Vec::new();
    let mut bases: Vec<String> = Vec::new();
    let mut paths: Vec<Vec<String>> = Vec::new();
    for c in catalog::all() {
        let (i, o) = sigma100::support::pin_counts(&c.name, sigma100::support::initial_repeat(&c.name));
        // cells with neither inputs nor outputs can't be wired into a signal chain
        if i == 0 && o == 0 {
            continue;
        }
        // AD1940-only cells: SigmaStudio refuses to place them on an ADAU1701, so they're never
        // offered — not even greyed under "Show SigmaStudio cells".
        if !sigma100::support::for_adau1701(&c.name) {
            continue;
        }
        bases.push(display_name(&c.name));
        paths.push(toolbox_path(&c.name));
        classes.push(c.name);
    }
    // Synthetic cells (not in the SigmaStudio catalog).
    classes.push(MULTIBAND_EQ_CLASS.into());
    bases.push("Parametric EQ (multi-band)".into());
    paths.push(vec!["Filters".into(), "Parametric EQ".into()]);
    classes.push(AUX_ADC_INPUT_CLASS.into());
    bases.push("Auxiliary ADC input".into());
    paths.push(vec!["Sources".into()]);
    classes.push(GPIO_INPUT_CLASS.into());
    // "GPIO input" is the native block that replaces it.
    bases.push("GPIO input (single pin)".into());
    paths.push(vec!["Sources".into()]);

    let legacy: Vec<bool> = classes
        .iter()
        .map(|c| sigma100::catalog_names::CELL_NAMES.iter().any(|(n, names)| n == c && names.obsolete))
        .collect();
    let pins: Vec<(usize, usize)> = classes
        .iter()
        .map(|c| sigma100::support::pin_counts(c, sigma100::support::initial_repeat(c)))
        .collect();

    // Toolbox labels: unique within each folder.
    let mut labels = bases.clone();
    let folder_key = |i: usize, names: &[String]| format!("{}\u{0}{}", paths[i].join("."), names[i]);
    disambiguate(&mut labels, &folder_key, &classes, &paths, &pins, &legacy);

    // Standalone titles: meaningful outside their folder, unique across the whole catalog.
    let mut titles: Vec<String> = (0..classes.len())
        .map(|i| {
            dynamics_title(&classes[i])
                .unwrap_or_else(|| abbrev(&standalone(&classes[i], &bases[i], &labels[i])))
        })
        .collect();
    disambiguate(&mut titles, &|i, names| names[i].clone(), &classes, &paths, &pins, &legacy);

    let mut out: Vec<CatEntry> = (0..classes.len())
        .map(|i| {
            let class = &classes[i];
            let problem = match sigma100::support::cell_status(class) {
                sigma100::support::Status::Ok => None,
                sigma100::support::Status::CompileError(e) => Some(e),
            };
            // The description is searched too: it names what a cell does even when its SigmaStudio
            // name doesn't (e.g. the Peak cells are compressor/limiters).
            let description =
                sigma100::params::schema(class).and_then(|s| s.description.clone()).unwrap_or_default();
            let fam = family_of(class);
            let search = format!(
                "{} {} {} {} {} {} {}",
                class,
                labels[i],
                titles[i],
                catalog::friendly(class),
                catalog::tree_path(class).replace('.', " "),
                description,
                fam.map_or("", |f| f.title),
            )
            .to_lowercase();
            CatEntry {
                class: class.clone(),
                // Titles are unique catalog-wide, so they label the (flat) curated folders too.
                friendly: titles[i].clone(),
                title: titles[i].clone(),
                path: vec![category(class).to_string()],
                search,
                legacy: legacy[i],
                not_in_toolbox: sigma100::support::toolbox_hidden(class).is_some() && !legacy[i],
                duplicate_of: duplicate_of(class),
                problem,
                replaced_by: sigma100::native::replaced_by(class).map(|n| n.name),
                native: false,
                preset: None,
                family: None,
                // The slewed index mux is a clickless Mux (folded into it on load), not an entry of its own.
                member_of: fam.map(|f| f.id).or((class == "DCinputmuxAlgSlew").then_some("indexmux")),
            }
        })
        .collect();
    // One entry per family, placing its default variant (or, when a native block replaced it, the
    // first variant that's still offered); searchable by every variant's words. A family whose every
    // variant is replaced is hidden like them (still reachable with "Show SigmaStudio cells").
    for f in families() {
        let offered = |c: &str| sigma100::native::replaced_by(c).is_none();
        let class = if offered(&f.default) {
            f.default.as_str()
        } else {
            f.members.iter().map(|(c, _)| c.as_str()).find(|c| offered(c)).unwrap_or(&f.default)
        };
        let replaced_by =
            (!offered(class)).then(|| sigma100::native::replaced_by(class).map(|n| n.name)).flatten();
        let Some(default) = out.iter().find(|e| e.class == class).cloned() else { continue };
        let mut search = f.title.to_lowercase();
        for e in out.iter().filter(|e| e.member_of == Some(f.id)) {
            search.push(' ');
            search.push_str(&e.search);
        }
        out.push(CatEntry {
            title: f.title.to_string(),
            friendly: f.title.to_string(),
            path: vec![f.category.to_string()],
            search,
            legacy: false,
            not_in_toolbox: false,
            duplicate_of: None,
            replaced_by,
            family: Some(f.id),
            member_of: None,
            ..default
        });
    }
    // Native blocks: our own generators, no SigmaStudio counterpart in the catalog. One entry per
    // preset; several presets can place the same class.
    for (k, preset) in sigma100::native::PRESETS.iter().enumerate() {
        let Some(info) = sigma100::native::info(preset.class) else { continue };
        let replaced: Vec<String> = info.replaces.iter().map(|c| display_name(c)).collect();
        out.push(CatEntry {
            class: info.class.to_string(),
            friendly: preset.label.to_string(),
            title: preset.label.to_string(),
            path: vec![category(info.class).to_string()],
            search: format!(
                "{} {} {} {} native {}",
                preset.label,
                info.class,
                info.name,
                preset.help(),
                replaced.join(" ")
            )
            .to_lowercase(),
            legacy: false,
            not_in_toolbox: false,
            duplicate_of: None,
            problem: (preset.build)(1).generator().body().err(),
            replaced_by: None,
            native: true,
            preset: Some(k),
            family: None,
            member_of: None,
        });
    }
    // A SigmaStudio cell or family named like a native preset (Delay, Mixer, Clipper) says where it
    // comes from, so titles and folder labels stay unique.
    let taken = |t: &str| sigma100::native::PRESETS.iter().any(|p| p.label == t);
    for e in out.iter_mut().filter(|e| !e.native) {
        for name in [&mut e.title, &mut e.friendly] {
            if taken(name) {
                name.push_str(" (SigmaStudio)");
            }
        }
    }
    // By folder, then by name: the tree and the search results read alphabetically.
    out.sort_by_cached_key(|e| (e.path[0].to_lowercase(), e.friendly.to_lowercase()));
    out
}

/// A folder in the toolbox tree: named subfolders + leaf entries (indices into the catalog).
#[derive(Default)]
pub(crate) struct TreeNode {
    pub(crate) children: std::collections::BTreeMap<String, TreeNode>,
    pub(crate) leaves: Vec<usize>,
}

/// Build the toolbox folder tree from the entries `show` accepts (empty folders are omitted).
pub(crate) fn build_tree(catalog: &[CatEntry], show: impl Fn(&CatEntry) -> bool) -> TreeNode {
    let mut root = TreeNode::default();
    for (i, e) in catalog.iter().enumerate().filter(|(_, e)| show(e) && e.listed()) {
        let mut node = &mut root;
        for seg in &e.path {
            node = node.children.entry(seg.clone()).or_default();
        }
        node.leaves.push(i);
    }
    root
}

/// A toolbox entry: a button that is also a drag source carrying a `Spawn` payload.
/// Returns true on click (adds near the centre of the view).
pub(crate) fn tool_item(ui: &mut egui::Ui, label: &str, spawn: Spawn, hover: Option<&str>) -> bool {
    tool_item_rich(ui, egui::RichText::new(label), spawn, hover)
}

fn tool_item_rich(ui: &mut egui::Ui, label: egui::RichText, spawn: Spawn, hover: Option<&str>) -> bool {
    let mut resp = ui.add(egui::Button::new(label).wrap().sense(Sense::click_and_drag()));
    if let Some(h) = hover {
        resp = resp.on_hover_text(h);
    }
    if resp.dragged() || resp.drag_started() {
        resp.dnd_set_drag_payload(spawn);
    }
    resp.clicked()
}

/// One catalog leaf as a row: a ☆/★ favorite toggle followed by the draggable/clickable item,
/// greyed (with the reason on hover) when the cell is legacy or not supported yet.
/// On click of the item, sets `pending`; on click of the star, sets `toggle` to the class name.
pub(crate) fn tool_leaf(
    ui: &mut egui::Ui,
    e: &CatEntry,
    label: &str,
    is_fav: bool,
    pending: &mut Option<Spawn>,
    toggle: &mut Option<String>,
) {
    ui.horizontal(|ui| {
        let star = if is_fav { "★" } else { "☆" };
        let star_col = if is_fav { Color32::from_rgb(240, 200, 90) } else { Color32::from_gray(140) };
        if ui
            .add(egui::Button::new(egui::RichText::new(star).color(star_col)).frame(false))
            .on_hover_text(if is_fav { "Remove from Favorites" } else { "Add to Favorites" })
            .clicked()
        {
            *toggle = Some(e.key());
        }
        let mut hover = format!("{}\n{}\n{}", e.title, e.class, e.path.join(" › "));
        if let Some(p) = e.preset {
            hover = format!("{}\n\n{hover}", sigma100::native::PRESETS[p].help());
        }
        let mut text = egui::RichText::new(label);
        if let Some(note) = e.note() {
            hover = format!("{note}\n\n{hover}");
            text = text.color(Color32::from_gray(115)).italics();
        }
        if tool_item_rich(ui, text, e.spawn(), Some(&hover)) {
            *pending = Some(e.spawn());
        }
    });
}

/// A toolbox entry being revealed (from a node's settings panel): its folders are opened, it is
/// scrolled into view and highlighted for a moment.
pub(crate) struct Reveal {
    pub(crate) class: String,
    pub(crate) since: std::time::Instant,
}

/// How long a revealed toolbox entry stays highlighted, and how long its folders are held open and
/// it is kept scrolled into view (covers the folders' opening animation).
const REVEAL_HIGHLIGHT_SECS: f32 = 2.0;
const REVEAL_SETTLE_SECS: f32 = 0.35;

/// Per-frame view of an active [`Reveal`] for [`render_tree`].
pub(crate) struct RevealView<'a> {
    class: &'a str,
    path: &'a [String],
    settling: bool,
    alpha: f32,
}

/// Render the toolbox tree recursively: folders as collapsing headers, leaves as drag/click items
/// with a favorite-toggle star.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_tree(
    ui: &mut egui::Ui,
    node: &TreeNode,
    catalog: &[CatEntry],
    favorites: &[String],
    pending: &mut Option<Spawn>,
    toggle: &mut Option<String>,
    reveal: Option<&RevealView>,
    depth: usize,
) {
    // Folders by name.
    let mut children: Vec<(&String, &TreeNode)> = node.children.iter().collect();
    children.sort_by_key(|(n, _)| n.to_lowercase());
    for (name, child) in children {
        let mut header = egui::CollapsingHeader::new(name);
        if reveal.is_some_and(|r| r.settling && r.path.get(depth) == Some(name)) {
            header = header.open(Some(true));
        }
        header.show(ui, |ui| {
            render_tree(ui, child, catalog, favorites, pending, toggle, reveal, depth + 1);
        });
    }
    for &i in &node.leaves {
        let e = &catalog[i];
        let key = e.key();
        let is_fav = favorites.contains(&key);
        let rect = ui.scope(|ui| tool_leaf(ui, e, &e.friendly, is_fav, pending, toggle)).response.rect;
        if let Some(r) = reveal.filter(|r| r.class == key) {
            if r.settling {
                ui.scroll_to_rect(rect, Some(egui::Align::Center));
            }
            let a = (r.alpha * 255.0) as u8;
            ui.painter().rect(
                rect.expand(2.0),
                3.0,
                Color32::from_rgba_unmultiplied(240, 200, 90, a / 6),
                egui::Stroke::new(1.5_f32, Color32::from_rgba_unmultiplied(240, 200, 90, a)),
                egui::StrokeKind::Outside,
            );
        }
    }
}

impl App {
    /// Open the toolbox on the entry keyed `key` (see [`CatEntry::key`]; a family variant lives
    /// behind its family's entry, see [`App::node_toolbox_key`]): clear the search, show the
    /// SigmaStudio cells if that's where it lives, expand its folders, scroll to it and highlight
    /// it briefly.
    pub(crate) fn reveal_key(&mut self, key: String) {
        self.filter.clear();
        if self.catalog.iter().any(|e| e.key() == key && !e.available()) {
            self.show_unsupported = true;
        }
        self.reveal = Some(Reveal { class: key, since: std::time::Instant::now() });
    }

    /// The toolbox entry node `i` comes from: for a native block, the preset its title names (a
    /// first-order block set to DC blocker is the DC blocker preset), else its class's entry.
    pub(crate) fn node_toolbox_key(&self, i: usize) -> String {
        let n = &self.nodes[i];
        if let (Kind::Cell(class), Some(b)) = (&n.kind, &n.native) {
            let title = crate::native::native_title(b);
            if let Some(p) =
                sigma100::native::PRESETS.iter().position(|p| p.class == class && p.label == title)
            {
                return preset_key(p);
            }
        }
        match &n.kind {
            Kind::Cell(class) => toolbox_key(class),
            _ => String::new(),
        }
    }

    /// True if `class` is currently a favorite.
    pub(crate) fn is_favorite(&self, class: &str) -> bool {
        self.favorites.iter().any(|f| f == class)
    }

    /// Add or remove `class` from favorites (live) and persist.
    pub(crate) fn toggle_favorite(&mut self, class: &str) {
        if let Some(pos) = self.favorites.iter().position(|f| f == class) {
            self.favorites.remove(pos);
        } else {
            self.favorites.push(class.to_string());
        }
        self.save_favorites();
    }

    // ---- toolbox (drag an item onto the canvas to place it; click adds near the view centre) ----
    // Display names + tree hierarchy are harvested from SigmaStudio's ADICtrls metadata
    // (AlgFriendlyName / TreeToolBoxAtt); see engine `catalog_names.rs`.
    pub(crate) fn toolbox_panel(&mut self, root: &mut egui::Ui) {
        let ctx = root.ctx().clone();
        let ctx = &ctx;
        egui::Panel::left("toolbox").default_size(230.0).size_range(200.0..=800.0).show(root, |ui| {
            ui.heading("Toolbox");
            ui.horizontal(|ui| {
                if tool_item(ui, "+ Input", Spawn::In, None) {
                    self.add_node(Kind::In { mode: InMode::I2s });
                }
                if tool_item(ui, "+ Output", Spawn::Out, None) {
                    let digout = self.next_free_digout();
                    self.add_node(Kind::Out { digout });
                }
            });
            ui.horizontal(|ui| {
                let tip = "A container holding its own diagram (double-click to open it). Ports placed \
                           inside become its pins. Or select nodes and press Ctrl+G to group them.";
                if tool_item(ui, "+ Sub-diagram", Spawn::Group, Some(tip)) {
                    self.add_node(Kind::Group);
                }
                let tip = "Alternative diagrams (cases) sharing one set of ports; the active case reaches \
                           the outputs, chosen in its panel (live) or by a selector pin. All cases run on the \
                           DSP. Or select nodes and press Ctrl+Alt+G.";
                if tool_item(ui, "+ Switch / Case", Spawn::Switch, Some(tip)) {
                    self.add_switch();
                }
            });
            if !self.scope.is_empty() {
                ui.horizontal(|ui| {
                    if tool_item(ui, "+ Port In", Spawn::PortIn, Some("A signal entering this sub-diagram")) {
                        self.add_node(Kind::PortIn { slot: 0 });
                    }
                    if tool_item(ui, "+ Port Out", Spawn::PortOut, Some("A signal leaving this sub-diagram"))
                    {
                        self.add_node(Kind::PortOut { slot: 0 });
                    }
                });
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.label("🔎");
                ui.text_edit_singleline(&mut self.filter);
            });
            let hidden = self.catalog.iter().filter(|e| e.listed() && !e.available()).count();
            if ui
                .checkbox(&mut self.show_unsupported, format!("Show SigmaStudio cells ({hidden})"))
                .on_hover_text(
                    "Also list the SigmaStudio cells kept out of the toolbox (shown greyed; hover one for \
                     the reason): those a native block replaces, legacy cells SigmaStudio marks obsolete, \
                     duplicates of another cell, and cells this compiler can't build yet. Projects using \
                     them load and compile either way.",
                )
                .changed()
            {
                self.save_show_unsupported();
            }
            let show_all = self.show_unsupported;
            let show = |e: &CatEntry| show_all || e.available();
            let filt = self.filter.to_lowercase();
            let mut pending: Option<Spawn> = None;
            let mut toggle: Option<String> = None;
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                // ---- pinned Favorites group (always at the top). A favorite that isn't usable is
                // still listed (greyed, reason on hover) rather than silently dropped. ----
                egui::CollapsingHeader::new(egui::RichText::new("★ Favorites").strong())
                    .default_open(true)
                    .show(ui, |ui| {
                        if self.favorites.is_empty() {
                            ui.label(
                                egui::RichText::new("No favorites — click ☆ on any cell.").weak().small(),
                            );
                        }
                        for key in &self.favorites {
                            // resolve the favorite (a class or a family key) to its catalog entry;
                            // skip stale names.
                            if let Some(e) = self.catalog.iter().find(|c| c.key() == *key) {
                                tool_leaf(ui, e, &e.title, true, &mut pending, &mut toggle);
                            }
                        }
                    });
                ui.separator();
                if filt.is_empty() {
                    // full tree: our curated categories, leaves = unique titles (families once)
                    let root = build_tree(&self.catalog, show);
                    let view = self.reveal.as_ref().and_then(|r| {
                        let t = r.since.elapsed().as_secs_f32();
                        let e = self.catalog.iter().find(|e| e.key() == r.class)?;
                        Some(RevealView {
                            class: &r.class,
                            path: &e.path,
                            settling: t < REVEAL_SETTLE_SECS,
                            alpha: (1.0 - t / REVEAL_HIGHLIGHT_SECS).clamp(0.0, 1.0),
                        })
                    });
                    render_tree(
                        ui,
                        &root,
                        &self.catalog,
                        &self.favorites,
                        &mut pending,
                        &mut toggle,
                        view.as_ref(),
                        0,
                    );
                } else {
                    // filtered: flat matching list — standalone name (draggable) + category breadcrumb
                    // beneath it, so it's clear what each hit is (e.g. searching "eq" -> the Filters tree).
                    for e in self.catalog.iter().filter(|e| e.listed() && show(e) && e.search.contains(&filt))
                    {
                        let key = e.key();
                        let is_fav = self.favorites.contains(&key);
                        tool_leaf(ui, e, &e.title, is_fav, &mut pending, &mut toggle);
                        ui.add(
                            egui::Label::new(egui::RichText::new(e.path.join(" › ")).weak().small()).wrap(),
                        );
                        ui.add_space(3.0);
                    }
                }
            });
            if let Some(r) = &self.reveal {
                if r.since.elapsed().as_secs_f32() < REVEAL_HIGHLIGHT_SECS {
                    ctx.request_repaint();
                } else {
                    self.reveal = None;
                }
            }
            if let Some(c) = toggle {
                self.toggle_favorite(&c);
            }
            if let Some(sp) = pending {
                self.spawn(sp);
            }
        });
    }

    // Floating preview of the item being dragged from the toolbox.
    pub(crate) fn dnd_preview(&self, ctx: &egui::Context) {
        if let Some(sp) = egui::DragAndDrop::payload::<Spawn>(ctx) {
            if let Some(p) = ctx.pointer_latest_pos() {
                let label = match &*sp {
                    Spawn::In => "Input".to_string(),
                    Spawn::Out => "Output".to_string(),
                    Spawn::Cell(n) => cell_title(n),
                    Spawn::Native(p) => sigma100::native::PRESETS[*p].label.to_string(),
                    Spawn::Group => "Sub-diagram".to_string(),
                    Spawn::Switch => "Switch / Case".to_string(),
                    Spawn::PortIn => "Port In".to_string(),
                    Spawn::PortOut => "Port Out".to_string(),
                };
                let painter = ctx
                    .layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("dnd_preview")));
                let at = p + Vec2::new(12.0, 8.0);
                let galley = painter.layout_no_wrap(label, egui::FontId::proportional(13.0), Color32::WHITE);
                let r = Rect::from_min_size(at, galley.size()).expand(4.0);
                painter.rect(
                    r,
                    4.0,
                    Color32::from_rgb(60, 70, 95),
                    Stroke::new(1.0_f32, Color32::from_gray(150)),
                    egui::StrokeKind::Inside,
                );
                painter.galley(at, galley, Color32::WHITE);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};

    /// Every limiter / compressor gets a convention title, they are all distinct, and searching
    /// "limiter" finds each of them.
    #[test]
    fn dynamics_cells_follow_the_limiter_naming_convention() {
        let cat = catalog_entries();
        let dyn_entries: Vec<&CatEntry> =
            cat.iter().filter(|e| dynamics_title(&e.class).is_some() && e.available()).collect();
        assert!(dyn_entries.len() > 40, "only {} dynamics cells", dyn_entries.len());
        let mut seen = HashSet::new();
        for e in &dyn_entries {
            assert!(e.title.contains("Limiter"), "{}: {}", e.class, e.title);
            assert!(seen.insert(e.title.clone()), "duplicate title {}", e.title);
            assert!(e.search.contains("limiter"), "{} not found by \"limiter\"", e.class);
        }
        let peak = cat.iter().find(|e| e.class == "StereoPeak_StResHiRange_NoExt_NoPos_2ndGen").unwrap();
        assert_eq!(peak.title, "Peak Limiter/Compressor — Stereo, Full range");
    }

    #[test]
    fn labels_are_unique_within_each_folder() {
        let mut seen: HashMap<(Vec<String>, String), &str> = HashMap::new();
        for e in catalog_entries().iter().filter(|e| e.listed()) {
            if let Some(other) = seen.insert((e.path.clone(), e.friendly.clone()), &e.class) {
                panic!("`{}` and `{}` share label {:?} in {:?}", other, e.class, e.friendly, e.path);
            }
        }
    }

    #[test]
    fn titles_are_unique_and_meaningful_standalone() {
        // Listed entries (family members hide behind their family entry) and every concrete cell
        // (canvas titles) must each be unique.
        for set in [
            catalog_entries().iter().filter(|e| e.listed()).collect::<Vec<_>>(),
            catalog_entries().iter().filter(|e| e.family.is_none()).collect(),
        ] {
            let mut seen = HashSet::new();
            for e in set {
                assert!(seen.insert(e.title.clone()), "duplicate title {:?} ({})", e.title, e.class);
                assert!(!is_weak_name(&e.title), "title {:?} ({}) says nothing standalone", e.title, e.class);
            }
        }
        let title = |c: &str| entry_for(c).unwrap().title.clone();
        assert_eq!(title("MuteNoSlewAlg"), "Mute — No Slew (Standard)");
        assert_eq!(title("DCinputmux_stereo_Alg"), "Mux — Stereo");
        assert_eq!(title("EQ1940Single"), "Filter - 2nd order (2x prec.)");
        assert_eq!(title("MultCtrlDelGrowAlg"), "Delay (SigmaStudio)", "the native Delay is \"Delay\"");
        assert_eq!(title("ClipAlg"), "Clipper (SigmaStudio)");
        assert_eq!(title("DCInpAlg"), "DC input");
    }

    #[test]
    fn availability_tracks_obsolete_flag_and_compile_status() {
        let entry = |c: &str| catalog_entries().iter().find(|e| e.class == c).unwrap();
        assert!(entry("MultAlg").available());
        assert!(entry("EQ1940Single").replaced_by.is_some() && !entry("EQ1940Single").available());
        assert!(entry("TwoChannelSingleDetectAlg").legacy);
        assert!(!entry("TwoChannelSingleDetectAlg").available());
        assert!(
            entry("StereoMixerAlg").problem.is_some()
                != sigma100::support::cell_status("StereoMixerAlg").is_ok()
        );
        assert!(entry(MULTIBAND_EQ_CLASS).available());
        assert!(entry(AUX_ADC_INPUT_CLASS).replaced_by == Some("Aux ADC"), "the native Aux ADC replaces it");
        assert!(entry(GPIO_INPUT_CLASS).replaced_by == Some("GPIO input"));
    }

    #[test]
    fn ad1940_only_cells_are_never_offered() {
        for class in ["Gain1940Alg", "HWGain1940Alg", "Loudness1940", "Reverb3rdGen", "midnight_modeAlg1940"]
        {
            assert!(!sigma100::support::for_adau1701(class), "{class}");
            assert!(catalog_entries().iter().all(|e| e.class != class), "{class} must not be listed at all");
        }
    }

    #[test]
    fn cells_missing_from_sigmastudio_toolbox_are_hidden_with_a_reason() {
        let hidden: Vec<&CatEntry> = catalog_entries().iter().filter(|e| e.not_in_toolbox).collect();
        assert!(!hidden.is_empty());
        for e in hidden {
            assert!(!e.available(), "{}", e.class);
            assert!(e.note().is_some(), "{}", e.class);
        }
    }

    /// A hidden duplicate compiles to its original's program at every unit count both allow.
    #[test]
    fn duplicates_compile_identically() {
        use sigma100::schematic::{Boundary, Ic, PinRef};
        use sigma100::support::{coeff_names, pin_counts, schematic_pin};
        let program = |class: &str, repeat: u16| {
            let mut ic = Ic::new();
            let (ni, no) = pin_counts(class, repeat);
            let i = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 8 });
            let c = ic.add_repeated(class, vec![0.5; coeff_names(class, repeat).len()], repeat);
            for k in 0..ni {
                let to = PinRef { cell: c, pin: schematic_pin(class, repeat, true, k) };
                ic.connect(PinRef { cell: i, pin: (k % 8 + 1) as u16 }, to);
            }
            for k in 0..no {
                let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: k as u16 });
                ic.connect(
                    PinRef { cell: c, pin: schematic_pin(class, repeat, false, k) },
                    PinRef { cell: o, pin: 1 },
                );
            }
            sigma100::compile::compile_ic(&ic).unwrap().program
        };
        for &(dup, orig, _) in DUPLICATES {
            let (a, b) = (grow_info(dup).unwrap(), grow_info(orig).unwrap());
            for n in a.min.max(b.min)..=a.max.min(b.max) {
                assert_eq!(program(dup, n), program(orig, n), "{dup} vs {orig} at {n}");
            }
            let e = catalog_entries().iter().find(|e| e.class == dup).unwrap();
            assert!(!e.available() && e.note().is_some(), "{dup}");
        }
    }

    #[test]
    fn default_favorites_are_all_available() {
        for f in crate::settings::DEFAULT_FAVORITES {
            let e = catalog_entries().iter().find(|e| e.key() == *f).unwrap_or_else(|| panic!("{f} missing"));
            assert!(e.available(), "default favorite {f} is not available: {:?}", e.note());
        }
    }

    /// Native blocks are offered first in their category, one entry per preset; every SigmaStudio
    /// cell a block replaces is hidden by default (with a note naming the block), reachable again
    /// with "Show SigmaStudio cells", and still loads; a SigmaStudio family keeps an entry only while
    /// one of its variants is still offered.
    #[test]
    fn native_blocks_hide_the_sigmastudio_cells_they_replace() {
        let cat = catalog_entries();
        let native = cat.iter().find(|e| e.key() == "native:Gain").unwrap();
        assert!(native.native && native.available() && native.listed());
        assert_eq!(native.class, sigma100::native::gain::CLASS);
        assert_eq!((native.title.as_str(), native.path.as_slice()), ("Gain", &[CAT_GAIN.to_string()][..]));
        assert!(native.search.contains("gain (no slew)"), "found by the name of the cell it replaces");
        let tree = build_tree(cat, |e| e.available());
        for (cat_name, leaves) in tree.children.iter().map(|(n, t)| (n, &t.leaves)) {
            let names: Vec<String> = leaves.iter().map(|&i| cat[i].friendly.to_lowercase()).collect();
            assert!(names.windows(2).all(|w| w[0] <= w[1]), "{cat_name}: sorted by name: {names:?}");
        }

        for info in sigma100::native::infos() {
            for &class in info.replaces {
                let replaced = entry_for(class).unwrap();
                assert_eq!(replaced.replaced_by, Some(info.name), "{class}");
                assert!(!replaced.available(), "{class}");
                assert!(replaced.note().unwrap().contains(&format!("native block {}", info.name)));
            }
        }
        assert!(entry_for("ExtSWGainDB").unwrap().available(), "a pin-controlled gain has no native block");
        // The gain family still offers its pin-controlled variant; the mute and 2nd-order filter
        // families have nothing left and are hidden with their members.
        let family = |id: &str| cat.iter().find(|e| e.family == Some(id)).unwrap();
        assert!(family("gain").available() && family("gain").class == "ExtSWGainDB");
        for id in ["mute", "eq2"] {
            assert!(!family(id).available() && family(id).note().unwrap().contains("native block"), "{id}");
        }

        let cfg = std::env::temp_dir().join(format!("adau-editor-test-replaced-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &cfg);
        let mut app = App::new();
        app.show_unsupported = false;
        assert!(!app.variant_offered("Gain1940AlgNS") && !app.variant_offered("SWGain1940DBAlg"));
        assert!(app.variant_offered("ExtSWGainDB"));
        app.show_unsupported = true;
        assert!(app.variant_offered("Gain1940AlgNS"), "shown with Show SigmaStudio cells");
        let shown = build_tree(cat, |e| app.show_unsupported || e.available());
        assert!(shown.children[CAT_GAIN].leaves.iter().any(|&i| cat[i].family == Some("mute")));
        // Projects keep loading and compiling them.
        for class in ["Gain1940AlgNS", "EQ1940Dual", "DCInpAlg"] {
            app.add_node_at(Kind::Cell(class.into()), Pos2::ZERO);
            assert_eq!(app.nodes.last().unwrap().title(), entry_for(class).unwrap().title);
        }
        compile::compile_ic(&app.build_ic()).expect("replaced cells still compile");
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// Every preset is one toolbox entry keyed `native:<label>`, and placing it (drag or click)
    /// gives a node of its class with the preset's settings.
    #[test]
    fn native_presets_place_their_class_with_their_settings() {
        use sigma100::native::PRESETS;
        let cat = catalog_entries();
        let cfg = std::env::temp_dir().join(format!("adau-editor-test-presets-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &cfg);
        let mut app = App::new();
        for (k, p) in PRESETS.iter().enumerate() {
            let e = cat.iter().find(|e| e.key() == format!("native:{}", p.label)).unwrap();
            assert_eq!((e.preset, e.class.as_str(), e.title.as_str()), (Some(k), p.class, p.label));
            assert!(e.available() && e.listed(), "{}", p.label);
            assert!(matches!(e.spawn(), Spawn::Native(q) if q == k));
            for drop in [false, true] {
                if drop {
                    app.spawn_at(e.spawn(), Pos2::new(10.0, 10.0));
                } else {
                    app.spawn(e.spawn());
                }
                let n = app.nodes.last().unwrap();
                assert!(matches!(&n.kind, Kind::Cell(c) if c == p.class), "{}", p.label);
                assert_eq!(n.native.as_ref(), Some(&(p.build)(1)), "{}", p.label);
                let (ins, outs) = (p.build)(1).generator().pins();
                assert_eq!((n.ins, n.outs), (ins.len(), outs.len()), "{}", p.label);
                assert_eq!(n.params, (p.build)(1).generator().coeff_values(), "{}", p.label);
            }
        }
        // Several presets share a class: the class's own entry (canvas title, reveal) is its first.
        assert_eq!(entry_for(sigma100::native::eq::CLASS).unwrap().title, "Parametric EQ");
        assert_eq!(toolbox_key(sigma100::native::first_order::CLASS), "native:First-order filter");
        // A favorite saved as a native class name (before presets) maps to its default preset.
        assert_eq!(toolbox_key(sigma100::native::gain::CLASS), "native:Gain");
        assert_eq!(toolbox_key("family:gain"), "family:gain", "other keys are kept");
        // The DC blocker preset titles its node after itself.
        let dc = PRESETS.iter().position(|p| p.label == "DC blocker").unwrap();
        app.spawn(Spawn::Native(dc));
        assert_eq!(app.nodes.last().unwrap().title(), "DC blocker");
        let _ = std::fs::remove_dir_all(cfg);
    }

    #[test]
    fn class_tokens_split_at_case_digit_and_underscore() {
        assert_eq!(
            class_tokens("TwoChannelSingleDetectAlg2"),
            ["Two", "Channel", "Single", "Detect", "Alg", "2"]
        );
        assert_eq!(class_tokens("MaxHoldAlg_Rev2"), ["Max", "Hold", "Alg", "Rev", "2"]);
        assert_eq!(class_tokens("VCOAlg"), ["VCO", "Alg"]);
        assert_eq!(class_tokens("StateVarQVarFAlg"), ["State", "Var", "Q", "Var", "F", "Alg"]);
        assert_eq!(class_tokens("Reverb_3rdGen"), ["Reverb", "3rd", "Gen"]);
        assert_eq!(class_tokens("Gain1940AlgNS"), ["Gain", "1940", "Alg", "NS"]);
    }
}
