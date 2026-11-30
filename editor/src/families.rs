//! Cell families: catalog classes that differ only by variant attributes (detector, channel count,
//! slew, precision, …) shown as ONE toolbox entry. A placed member's panel offers one selector per
//! attribute; changing one swaps the node's class in place ([`App::swap_class`]), carrying over
//! position, id, wiring (by pin role) and every setting that maps. Project files keep storing the
//! concrete class, so families are purely a presentation layer.

use super::*;

/// A variant attribute and its values, in display order. `["No", "Yes"]` renders as a checkbox.
pub(crate) struct Attr {
    pub(crate) name: &'static str,
    pub(crate) values: &'static [&'static str],
}

impl Attr {
    pub(crate) fn is_flag(&self) -> bool {
        self.values == NO_YES
    }
}

const NO_YES: &[&str] = &["No", "Yes"];

/// One family: its toolbox title, curated category, attributes, and members (class + one value per
/// attribute, in `attrs` order). `default` is what placing the family entry inserts.
pub(crate) struct Family {
    pub(crate) id: &'static str,
    pub(crate) title: &'static str,
    pub(crate) category: &'static str,
    pub(crate) attrs: Vec<Attr>,
    pub(crate) members: Vec<(String, Vec<&'static str>)>,
    pub(crate) default: String,
}

impl Family {
    /// Favorites / reveal key of the family's toolbox entry.
    pub(crate) fn key(&self) -> String {
        format!("{FAMILY_KEY}{}", self.id)
    }

    pub(crate) fn attrs_of(&self, class: &str) -> Option<&[&'static str]> {
        self.members.iter().find(|(c, _)| c == class).map(|(_, v)| v.as_slice())
    }

    /// The member to switch to when attribute `a` of `current` becomes `value`: among the members
    /// `usable` accepts that have that value, the one agreeing with `current` on the most other
    /// attributes (earlier attributes weigh more, then catalog order).
    pub(crate) fn best_match(
        &self,
        current: &[&str],
        a: usize,
        value: &str,
        usable: &dyn Fn(&str) -> bool,
    ) -> Option<&str> {
        let n = self.attrs.len();
        self.members
            .iter()
            .filter(|(c, v)| v[a] == value && usable(c))
            // `max_by_key` keeps the last maximum: iterate in reverse so the first one wins ties.
            .rev()
            .max_by_key(|(_, v)| {
                (0..n).filter(|&k| k != a && v[k] == current[k]).map(|k| 1usize << (n - k)).sum::<usize>()
            })
            .map(|(c, _)| c.as_str())
    }
}

/// Favorites / reveal key prefix of a family entry (`family:<id>`).
pub(crate) const FAMILY_KEY: &str = "family:";

/// Every family, built once.
pub(crate) fn families() -> &'static [Family] {
    static ALL: std::sync::OnceLock<Vec<Family>> = std::sync::OnceLock::new();
    ALL.get_or_init(build_families)
}

/// The family `class` belongs to, if any.
pub(crate) fn family_of(class: &str) -> Option<&'static Family> {
    families().iter().find(|f| f.attrs_of(class).is_some())
}

// ---- Limiter / Compressor: derived from the catalog (59+ variants) ----

const DETECTOR: &[&str] = &["RMS", "Peak", "Peak+RMS"];
const CHANNELS: &[&str] = &["Mono", "Stereo", "Multi-channel"];
const CURVE: &[&str] = &["General", "Standard", "Fixed"];
const RANGE: &[&str] = &["Standard (-90…+6 dB)", "Full (-90…+24 dB)"];
const RESOLUTION: &[&str] = &["Standard", "Hi-res"];

/// The limiter / compressor variant attributes of `class` (see [`dyn_attrs()`] order), if it is one:
/// every curve-table dynamics cell, the standard-curve RMS cells and the fixed-curve limiter.
pub(crate) fn dynamics_attrs(class: &str) -> Option<Vec<&'static str>> {
    let yes = |b: bool| if b { "Yes" } else { "No" };
    if class == "limiterAlg" {
        return Some(vec![
            "RMS",
            "Mono",
            "Fixed",
            RANGE[0],
            RESOLUTION[0],
            "No",
            "No",
            "No",
            "No",
            "No",
            "Yes",
            "No",
            "No",
            "Yes",
        ]);
    }
    let std = uses_std_curve(class);
    if !std && general_curve_family(class).is_none() {
        return None;
    }
    let tree = catalog::tree_path(class);
    let friendly = catalog::friendly(class);
    let segs: Vec<&str> = tree.split('.').collect();
    // Only SigmaStudio's compressor folders: the dynamic-processing interpolators carry curve
    // tables too but aren't limiters.
    if !matches!(segs[0], "RMS" | "Peak" | "Combo: RMS + Peak" | "External Gain Output") {
        return None;
    }
    let has = |s: &str| segs.contains(&s);
    let detector = if segs.iter().any(|s| s.starts_with("Combo")) {
        "Peak+RMS"
    } else if has("Peak") {
        "Peak"
    } else {
        "RMS"
    };
    let channels = if has("Mono") || friendly.starts_with("Mono") {
        "Mono"
    } else if has("N-Channel") {
        "Multi-channel"
    } else {
        "Stereo"
    };
    Some(vec![
        detector,
        channels,
        if std { "Standard" } else { "General" },
        if segs.iter().any(|s| s.starts_with("Full Range")) { RANGE[1] } else { RANGE[0] },
        if has("High Resolution") { RESOLUTION[1] } else { RESOLUTION[0] },
        yes(has("Ext Detector Input") || has("Ext Detect") || friendly.contains("Ext. Detect")),
        yes(has("External Gain Output")),
        yes(has("Post Gain")),
        yes(has("Fast Release")),
        yes(has("Attack")),
        yes(!friendly.contains("Hold and Decay")),
        yes(friendly.starts_with("Independent")),
        yes(friendly.contains("(Display)")),
        "No",
    ])
}

fn dyn_attrs() -> Vec<Attr> {
    vec![
        Attr { name: "Detector", values: DETECTOR },
        Attr { name: "Channels", values: CHANNELS },
        Attr { name: "Curve", values: CURVE },
        Attr { name: "Range", values: RANGE },
        Attr { name: "Resolution", values: RESOLUTION },
        Attr { name: "External detector input", values: NO_YES },
        Attr { name: "Gain output", values: NO_YES },
        Attr { name: "Post gain", values: NO_YES },
        Attr { name: "Fast release", values: NO_YES },
        Attr { name: "Attack-hold-decay", values: NO_YES },
        Attr { name: "Hold & decay", values: NO_YES },
        Attr { name: "Independent channels", values: NO_YES },
        Attr { name: "Compression display", values: NO_YES },
        Attr { name: "Limit indicator", values: NO_YES },
    ]
}

// ---- The other families: written out as data ----

/// `(id, title, category, attributes, members, default)`; each member = class + one value per
/// attribute (`"N"`/`"Y"` stand for No/Yes on flag attributes).
type StaticFamily = (
    &'static str,
    &'static str,
    &'static str,
    &'static [(&'static str, &'static [&'static str])],
    &'static [(&'static str, &'static [&'static str])],
    &'static str,
);

const STATIC_FAMILIES: &[StaticFamily] = &[
    (
        "eq2",
        "Filter - 2nd order",
        CAT_FILTERS,
        &[("Channels", &["1", "2", "3", "4", "5", "6"]), ("Precision", &["Double", "Single"])],
        &[
            ("EQ1940Single", &["1", "Double"]),
            ("EQ1940Dual", &["2", "Double"]),
            ("EQ1940Triple", &["3", "Double"]),
            ("EQ1940Quad", &["4", "Double"]),
            ("EQ1940Penta", &["5", "Double"]),
            ("EQ1940Hexa", &["6", "Double"]),
            ("EQ1940SingleS", &["1", "Single"]),
            ("EQ1940DualS", &["2", "Single"]),
            ("EQ1940TripleS", &["3", "Single"]),
            ("EQ1940QuadS", &["4", "Single"]),
            ("EQ1940PentaS", &["5", "Single"]),
            ("EQ1940HexaS", &["6", "Single"]),
        ],
        "EQ1940Single",
    ),
    (
        "xover",
        "Crossover",
        CAT_CROSSOVERS,
        &[("Ways", &["2", "3"]), ("Precision", &["Single", "Double"])],
        &[
            ("CrossoverFilter2WayAlgSP", &["2", "Single"]),
            ("CrossoverFilter3WayAlgSP", &["3", "Single"]),
            ("CrossoverFilter2WayAlgDP", &["2", "Double"]),
            ("CrossoverFilter3WayAlgDP", &["3", "Double"]),
        ],
        "CrossoverFilter2WayAlgSP",
    ),
    (
        // SigmaStudio's gains. The native Gain and Volume replace the slider ones (and take the
        // titles "Gain" / "Volume"); what the toolbox still offers by default is the gain controlled
        // by an input pin, the rest is under "Show SigmaStudio cells".
        "gain",
        "Gain (SigmaStudio)",
        CAT_GAIN,
        &[("Slew", &["None", "Clickless (RC)"]), ("Control", &["Slider", "External input"])],
        &[
            ("Gain1940AlgNS", &["None", "Slider"]),
            ("SWGain1940DBAlg", &["Clickless (RC)", "Slider"]),
            ("ExtSWGainDB", &["Clickless (RC)", "External input"]),
        ],
        "Gain1940AlgNS",
    ),
    (
        // Both replaced by the native Mute (which takes the title): hidden like its members.
        "mute",
        "Mute (SigmaStudio)",
        CAT_GAIN,
        &[("Slew", &["None", "Clickless (RC)"])],
        &[("MuteNoSlewAlg", &["None"]), ("MuteSWSlewAlg", &["Clickless (RC)"])],
        "MuteNoSlewAlg",
    ),
    (
        "loudness",
        "Loudness",
        CAT_GAIN,
        &[("Volume", &["Slider", "External input"])],
        &[("LoudnessLH100", &["Slider"]), ("LoudnessLHExtAlg", &["External input"])],
        "LoudnessLH100",
    ),
    (
        "mixer",
        "Mixer",
        CAT_MIXING,
        &[("Type", &["Single control", "Multiple controls", "Stereo"]), ("Slew", &["None", "Clickless"])],
        &[
            ("SingleCtrlMixerNEW1940", &["Single control", "None"]),
            ("SingleCtrlMixerSLEW", &["Single control", "Clickless"]),
            ("MultCtrlMixer1940Alg", &["Multiple controls", "None"]),
            ("MultCtrlMixerSlewAlg", &["Multiple controls", "Clickless"]),
            ("StereoMixerAlg", &["Stereo", "None"]),
            ("StereoMixerAlgSlew", &["Stereo", "Clickless"]),
        ],
        "SingleCtrlMixerNEW1940",
    ),
    (
        "xmixer",
        "X Mixer",
        CAT_MIXING,
        &[("Channels", &["2", "3", "8"])],
        &[
            ("TwoChanXMixer1940Alg", &["2"]),
            ("ThreeChanXMixer1940Alg", &["3"]),
            ("EightChanXMixer1940Alg", &["8"]),
        ],
        "TwoChanXMixer1940Alg",
    ),
    (
        "dynmixer",
        "Dynamic Mixer",
        CAT_MIXING,
        &[("Graph", &["Single", "Dual"])],
        &[("DynamicsMixer1940AlgSingle", &["Single"]), ("DynamicsMixer1940Alg", &["Dual"])],
        "DynamicsMixer1940AlgSingle",
    ),
    (
        "splitter",
        "Splitter",
        CAT_MIXING,
        &[("Control", &["Single", "Multiple"]), ("Slew", &["None", "Clickless"])],
        &[
            ("SingleCtrlSplit", &["Single", "None"]),
            ("SingleCtrlSplitSlew", &["Single", "Clickless"]),
            ("MultiCtrlSplitter", &["Multiple", "None"]),
            ("MultiCtrlSplitterSLEW", &["Multiple", "Clickless"]),
        ],
        "SingleCtrlSplit",
    ),
    (
        "indexmux",
        "Mux",
        CAT_MIXING,
        // A clickless Mux is SigmaStudio's Mux Switch cell; with a signal selector it compiles to
        // the slewed index mux(es) instead (same crossfade, see `MuxCell`). `DCinputmuxAlgSlew`
        // itself is folded into it on load (`fold_mux_doc`).
        &[("Channels", &["Mono", "Stereo"]), ("Clickless", NO_YES)],
        &[
            ("DCinputmuxAlg", &["Mono", "No"]),
            ("monoMuxSwSlew", &["Mono", "Yes"]),
            ("DCinputmux_stereo_Alg", &["Stereo", "No"]),
            ("StMuxSwSlew", &["Stereo", "Yes"]),
        ],
        "DCinputmuxAlg",
    ),
    (
        "demux",
        "Demux",
        CAT_MIXING,
        &[("Channels", &["Mono", "Stereo"])],
        &[("IndexDemuxAlg", &["Mono"]), ("StereoIndexDemuxAlg", &["Stereo"])],
        "IndexDemuxAlg",
    ),
    (
        "osc",
        "Oscillator",
        CAT_GENERATORS,
        &[("Waveform", &["Sine", "Square", "Triangle", "Sawtooth", "Pulse"]), ("Phase & gain", NO_YES)],
        &[
            ("sin_lookupAlg1940", &["Sine", "No"]),
            ("PulseAlg", &["Pulse", "No"]),
            ("SquareAlg", &["Square", "No"]),
            ("TriAlg", &["Triangle", "No"]),
            ("SawAlg", &["Sawtooth", "No"]),
            ("sin_lookupPhase", &["Sine", "Yes"]),
            ("SquareAlgWithPhase", &["Square", "Yes"]),
            ("TriAlgWithPhase", &["Triangle", "Yes"]),
            ("SawAlgWithPhase", &["Sawtooth", "Yes"]),
        ],
        "sin_lookupAlg1940",
    ),
    (
        "vco",
        "Voltage Controlled Oscillator",
        CAT_GENERATORS,
        &[(
            "Variant",
            &["Standard", "Quadrature", "Flexible phase", "Reset phase", "Pulse (frequency + duty pins)"],
        )],
        &[
            ("VCOAlg", &["Standard"]),
            ("QuadOutAlg", &["Quadrature"]),
            ("VCOFPAlg_100", &["Flexible phase"]),
            ("VCOAlgReset", &["Reset phase"]),
            ("PulseAlg_withInputPin", &["Pulse (frequency + duty pins)"]),
        ],
        "VCOAlg",
    ),
    (
        "sweep",
        "Sweep",
        CAT_GENERATORS,
        &[
            ("Scale", &["Linear", "Logarithmic"]),
            ("Fstart = Fstop gives", &["Continuous tone", "Tone burst"]),
            ("External trigger", NO_YES),
        ],
        &[
            ("LinearSweepAlg", &["Linear", "Continuous tone", "No"]),
            ("LinearSweepAlgBurst", &["Linear", "Tone burst", "No"]),
            ("LinearSweepExTrigAlg", &["Linear", "Continuous tone", "Yes"]),
            ("LinearSweepExTrigAlgBurst", &["Linear", "Tone burst", "Yes"]),
            ("LogSweepAlg", &["Logarithmic", "Continuous tone", "No"]),
            ("LogSweepAlgBurst", &["Logarithmic", "Tone burst", "No"]),
            ("LogSweepExTrigAlg", &["Logarithmic", "Continuous tone", "Yes"]),
            ("LogSweepExTrigAlgBurst", &["Logarithmic", "Tone burst", "Yes"]),
        ],
        "LinearSweepAlg",
    ),
    (
        "noise",
        "White Noise",
        CAT_GENERATORS,
        &[("Seed", NO_YES)],
        &[("WhiteNAlgNew", &["No"]), ("WhiteNAlgNew2", &["Yes"])],
        "WhiteNAlgNew",
    ),
    (
        // id kept from when this was "Envelope Peak" (favorites store it).
        "envpeak",
        "Envelope",
        CAT_METERS,
        &[
            ("Detector", &["Peak", "RMS", "Average"]),
            ("Accuracy", &["Standard", "Accurate"]),
            ("External decay", NO_YES),
        ],
        &[
            ("MonoEnvelopePeakAlg", &["Peak", "Standard", "No"]),
            ("MonoEnvelopePeakExtDecayAlg", &["Peak", "Standard", "Yes"]),
            ("MonoEnvelopeAccuratePeakAlg", &["Peak", "Accurate", "No"]),
            ("MonoEnvelopeAccuratePeakExtDecayAlg", &["Peak", "Accurate", "Yes"]),
            ("MonoEnvelopeDetectAlg", &["RMS", "Standard", "No"]),
            ("MonoRunAvgDetectAlg", &["Average", "Standard", "No"]),
        ],
        "MonoEnvelopePeakAlg",
    ),
    (
        "statevar",
        "State Variable Filter",
        CAT_FILTERS,
        &[("Frequency & Q", &["Panel (low-frequency design)", "Q from a pin", "Q and frequency from pins"])],
        &[
            ("StateVarAlg", &["Panel (low-frequency design)"]),
            ("StateVarQAlg", &["Q from a pin"]),
            ("StateVarQVarFAlg", &["Q and frequency from pins"]),
        ],
        "StateVarAlg",
    ),
    (
        "lookupfilter",
        "Filter (index lookup)",
        CAT_FILTERS,
        &[("Order", &["2nd", "1st"]), ("Slew between entries", NO_YES)],
        &[
            ("ParamToneIndexAlgFix", &["2nd", "No"]),
            ("ParamToneIndexwStepAlgFix", &["2nd", "Yes"]),
            ("ParamToneIndexwStepAlg1stOrder", &["1st", "Yes"]),
        ],
        "ParamToneIndexAlgFix",
    ),
    (
        "dynbass",
        "Dynamic Bass",
        CAT_EFFECTS,
        &[("Type", &["Boost", "Enhancement"]), ("Channels", &["Mono", "Stereo"])],
        &[
            ("BassBAlg", &["Boost", "Mono"]),
            ("BassBAlg_stereo", &["Boost", "Stereo"]),
            ("EnhanceAlg1940", &["Enhancement", "Mono"]),
            ("EnhanceAlg_st", &["Enhancement", "Stereo"]),
        ],
        "BassBAlg",
    ),
    (
        "sqrt",
        "Square Root",
        CAT_MATH,
        &[("Precision", &["Standard", "Approximation", "Ultra"])],
        &[
            ("SquareRootAlg", &["Standard"]),
            ("SquareRootApproximationAlg", &["Approximation"]),
            ("SquareRootHighPrecision", &["Ultra"]),
        ],
        "SquareRootAlg",
    ),
    (
        "minmax",
        "Min / Max",
        CAT_MATH,
        &[("Function", &["Max", "Min"]), ("Absolute value", NO_YES), ("Hold", NO_YES)],
        &[
            ("MaxAlg", &["Max", "No", "No"]),
            ("MaxHoldAlg_Rev2", &["Max", "No", "Yes"]),
            ("AbsMaxAlg", &["Max", "Yes", "No"]),
            ("AbsMaxHoldAlg", &["Max", "Yes", "Yes"]),
            ("MinAlg", &["Min", "No", "No"]),
            ("MinHoldAlg_Rev2", &["Min", "No", "Yes"]),
        ],
        "MaxAlg",
    ),
    (
        "oneshot",
        "One Shot",
        CAT_MATH,
        &[("Edge", &["Rise", "Fall"]), ("Reset input", NO_YES)],
        &[
            ("OneShotRiseAlg", &["Rise", "No"]),
            ("OneShotFallAlg", &["Fall", "No"]),
            ("OneShotRiseResetFixedAlg", &["Rise", "Yes"]),
            ("OneShotResetFallAlg", &["Fall", "Yes"]),
        ],
        "OneShotRiseAlg",
    ),
    (
        "cond",
        "Condition",
        CAT_MATH,
        &[("Inputs", &["2", "4"])],
        &[("CondAlg", &["2"]), ("CondAlg2", &["4"])],
        "CondAlg",
    ),
    (
        "stopwatch",
        "Stop Watch",
        CAT_MATH,
        &[("Reset input", NO_YES)],
        &[("StopWatchAlg", &["No"]), ("StopWatchAlgReset", &["Yes"])],
        "StopWatchAlg",
    ),
    (
        "onoff",
        "On/Off Switch",
        CAT_MATH,
        &[("Output format", &["5.23", "28.0"])],
        &[("SwitchAlg", &["5.23"]), ("SwitchAlg28", &["28.0"])],
        "SwitchAlg",
    ),
];

fn build_families() -> Vec<Family> {
    let mut out = Vec::new();
    // Limiter / Compressor: every catalog cell `dynamics_attrs` recognises.
    // Legacy (obsolete) cells stay out of families: they duplicate current variants.
    let legacy = |c: &str| sigma100::catalog_names::CELL_NAMES.iter().any(|(n, x)| *n == c && x.obsolete);
    let mut members: Vec<(String, Vec<&'static str>)> = catalog::all()
        .filter(|c| !legacy(&c.name) && sigma100::support::for_adau1701(&c.name))
        .filter_map(|c| dynamics_attrs(&c.name).map(|a| (c.name, a)))
        .collect();
    members.sort_by(|a, b| a.1.cmp(&b.1));
    out.push(Family {
        id: "limiter",
        title: "Limiter / Compressor",
        category: CAT_DYNAMICS,
        attrs: dyn_attrs(),
        members,
        default: "TwoChannelSingleDetectAlgNoGainFix".into(),
    });
    for &(id, title, category, attrs, members, default) in STATIC_FAMILIES {
        let flag = |v: &'static str, vals: &'static [&'static str]| match (vals == NO_YES, v) {
            (true, "N") => "No",
            (true, "Y") => "Yes",
            _ => v,
        };
        out.push(Family {
            id,
            title,
            category,
            attrs: attrs.iter().map(|&(name, values)| Attr { name, values }).collect(),
            members: members
                .iter()
                .map(|&(c, v)| (c.to_string(), v.iter().zip(attrs).map(|(&x, a)| flag(x, a.1)).collect()))
                .collect(),
            default: default.into(),
        });
    }
    out
}

// ---- Curated toolbox categories ----

pub(crate) const CAT_IO: &str = "Inputs & Outputs";
pub(crate) const CAT_FILTERS: &str = "Filters & EQ";
pub(crate) const CAT_CROSSOVERS: &str = "Crossovers";
pub(crate) const CAT_DYNAMICS: &str = "Dynamics";
pub(crate) const CAT_GAIN: &str = "Gain & Mute";
pub(crate) const CAT_MIXING: &str = "Mixing & Routing";
pub(crate) const CAT_DELAY: &str = "Delay";
pub(crate) const CAT_EFFECTS: &str = "Effects";
pub(crate) const CAT_METERS: &str = "Meters & Detection";
pub(crate) const CAT_GENERATORS: &str = "Generators";
pub(crate) const CAT_MATH: &str = "Math & Logic";
pub(crate) const CAT_MISC: &str = "Miscellaneous";

/// Toolbox categories, in display order.
pub(crate) const CATEGORIES: &[&str] = &[
    CAT_IO,
    CAT_FILTERS,
    CAT_CROSSOVERS,
    CAT_DYNAMICS,
    CAT_GAIN,
    CAT_MIXING,
    CAT_DELAY,
    CAT_EFFECTS,
    CAT_METERS,
    CAT_GENERATORS,
    CAT_MATH,
    CAT_MISC,
];

/// Our toolbox category for a catalog class (SigmaStudio's own tree only feeds the rules). Family
/// members inherit their family's category.
pub(crate) fn category(class: &str) -> &'static str {
    if let Some(f) = family_of(class) {
        return f.category;
    }
    let tree = catalog::tree_path(class);
    let top = tree.split('.').next().unwrap_or("");
    let c = class;
    // Class-specific placements first (where SigmaStudio's folder is misleading).
    match c {
        // Native blocks (sigma100::native), by what they do.
        sigma100::native::gain::CLASS
        | sigma100::native::volume::CLASS
        | sigma100::native::mute::CLASS
        | sigma100::native::polarity::CLASS => return CAT_GAIN,
        sigma100::native::eq::CLASS | sigma100::native::first_order::CLASS => return CAT_FILTERS,
        sigma100::native::clipper::CLASS | sigma100::native::compressor::CLASS => return CAT_DYNAMICS,
        sigma100::native::mixer::CLASS
        | sigma100::native::crossfade::CLASS
        | sigma100::native::mux::MUX_CLASS
        | sigma100::native::mux::DEMUX_CLASS => return CAT_MIXING,
        sigma100::native::delay::CLASS => return CAT_DELAY,
        sigma100::native::crossover::CLASS => return CAT_CROSSOVERS,
        sigma100::native::signal_detect::CLASS | sigma100::native::envelope::CLASS => return CAT_METERS,
        sigma100::native::compare::CLASS | sigma100::native::minmax::CLASS => return CAT_MATH,
        sigma100::native::aux_adc::CLASS
        | sigma100::native::gpio::IN_CLASS
        | sigma100::native::gpio::OUT_CLASS => return CAT_IO,
        sigma100::native::dc::CLASS
        | sigma100::native::sine::CLASS
        | sigma100::native::oscillator::CLASS
        | sigma100::native::noise::CLASS
        | sigma100::native::sweep::CLASS => return CAT_GENERATORS,
        "AuxADCInput" | "GPIOInput" | "ReadBackAlg" => return CAT_IO,
        "AdderAlg" | "XFadeAlg" => return CAT_MIXING,
        // SigmaStudio files it under Logic, but it multiplies the signal by ±1 (audio polarity).
        "EQ1940Invert" => return CAT_GAIN,
        "MultiBandEQ"
        | "DCBlockAlg"
        | "DCBlockAlgDoublePrec"
        | "Deemphasis"
        | "StateVarAlg"
        | "StateVarQAlg"
        | "StateVarQVarFAlg"
        | "PinkFAlg"
        | "TrackFiltAlg" => return CAT_FILTERS,
        "DCInpAlg" | "DCInputAlg" | "PulseAlg_withInputPin" | "PlugStringAlg" | "sweep_lookup_Alg" => {
            return CAT_GENERATORS
        }
        "ValueHAlgGrowable" | "RMSTableExtRangeFixAlg" | "RMSTableAlgExtRange" => return CAT_METERS,
        _ => {}
    }
    match top {
        "Second Order" | "First Order" => CAT_FILTERS,
        "Crossover" => CAT_CROSSOVERS,
        "RMS" | "Peak" | "Combo: RMS + Peak" | "External Gain Output" | "Dynamic Processing" | "Clippers" => {
            CAT_DYNAMICS
        }
        "Adjustable Gain" | "Mute" | "Loudness" => CAT_GAIN,
        "Mixers" | "Dynamic Mixers" | "Splitters" | "Multiplexers" | "Demultiplexers" | "Cross Fade" => {
            CAT_MIXING
        }
        "Effects" | "Dynamic Bass" | "Surround" | "Surround & 3D Audio" | "Transforms" => CAT_EFFECTS,
        "Envelope" | "Level Detectors" | "Signal Detect" | "Look Up Tables" => CAT_METERS,
        "Oscillators"
        | "White Noise"
        | "Chime"
        | "Chime with Gain"
        | "DC"
        | "Linear Sweep"
        | "Logarithmic Sweep"
        | "String Sound Synthesis"
        | "Voltage Controlled" => CAT_GENERATORS,
        "Arithmetic Operations"
        | "Logic"
        | "Counters"
        | "Stop Watches"
        | "State Machine"
        | "Switch (0,1)"
        | "Interpolator" => CAT_MATH,
        "DSP Functions" if tree.contains("Delay") => CAT_DELAY,
        _ if c.contains("Delay") || c.contains("Del") && c.contains("Grow") => CAT_DELAY,
        _ if c.contains("Mixer") => CAT_MIXING,
        _ if c.contains("Detect") || c.contains("RMS") || c.contains("Peak") || c.contains("Envelope") => {
            CAT_METERS
        }
        _ if c.starts_with("DC") => CAT_GENERATORS,
        _ if c.contains("GPIO") || c.contains("mux") => CAT_MIXING,
        _ => CAT_MISC,
    }
}

// ---- Swapping a node's class ----

/// What a pin carries, for matching pins across variants.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PinRole {
    Audio,
    Detector,
    Control,
    Monitor,
}

fn pin_role(label: &str, is_input: bool) -> PinRole {
    let l = label.to_lowercase();
    if l.contains("detect") {
        PinRole::Detector
    } else if is_input && (l.contains("control") || l.contains("volume")) {
        PinRole::Control
    } else if !is_input
        && (l == "gain" || l.contains("compression amount") || l.contains("ratio") || l.contains("flag"))
    {
        PinRole::Monitor
    } else {
        PinRole::Audio
    }
}

/// Map pin ordinals of a node with labels `old` onto one with labels `new`: the same label first,
/// else the same role at the same position among that role's pins.
fn map_pins(old: &[String], new: &[String], is_input: bool) -> Vec<Option<usize>> {
    let mut used = vec![false; new.len()];
    let mut out = vec![None; old.len()];
    for (p, l) in old.iter().enumerate() {
        if let Some(q) = (0..new.len()).find(|&q| !used[q] && new[q].eq_ignore_ascii_case(l) && !l.is_empty())
        {
            used[q] = true;
            out[p] = Some(q);
        }
    }
    for (p, l) in old.iter().enumerate() {
        if out[p].is_some() {
            continue;
        }
        let role = pin_role(l, is_input);
        let ord = old[..p].iter().filter(|x| pin_role(x, is_input) == role).count();
        if let Some(q) =
            (0..new.len()).filter(|&q| pin_role(&new[q], is_input) == role).nth(ord).filter(|&q| !used[q])
        {
            used[q] = true;
            out[p] = Some(q);
        }
    }
    out
}

/// A compressor's threshold / ratio, from whichever curve model the node carries.
fn compressor_shape(n: &Node) -> Option<(f64, f64, bool)> {
    let Kind::Cell(class) = &n.kind else { return None };
    if let (Some(c), Some((fam, _))) = (&n.gcurve, general_curve_family(class)) {
        return c.as_compressor(fam).map(|(t, r)| (t, r, c.soft_knee));
    }
    if let Some(c) = n.curve {
        return Some((c.threshold_db, c.ratio, c.knee > 1.0));
    }
    if is_limiter(class) {
        return control_value(n, "Threshold").map(|t| (t, 100.0, false));
    }
    None
}

/// First instance of the control labelled `label` (case-insensitive).
fn control_value(n: &Node, label: &str) -> Option<f64> {
    let Kind::Cell(class) = &n.kind else { return None };
    let layout = n.layout()?;
    let k = params::controls(class).iter().position(|c| c.label.eq_ignore_ascii_case(label))?;
    (layout.counts.get(k).copied().unwrap_or(0) > 0)
        .then(|| n.controls.get(layout.value_index(k, 0)).copied())?
}

impl App {
    /// Replace node `i`'s cell class with `class` (another member of its family), keeping its id,
    /// position, the settings that map (same-labelled controls, compressor curve, filter designs,
    /// delay length, repeat count) and its wiring (by pin label, else by role and order). Wires to
    /// pins the new variant doesn't have are dropped. Returns a note on what didn't carry over.
    pub(crate) fn swap_class(&mut self, i: usize, class: &str) -> Option<String> {
        let Kind::Cell(old_class) = self.nodes.get(i)?.kind.clone() else { return None };
        if old_class == class {
            return None;
        }
        // Build the new node exactly as placing it would, then move it into place.
        let (pos, id) = (self.nodes[i].pos, self.nodes[i].id);
        let saved = (self.next_id, self.sel_nodes.clone(), self.sel_wires.clone());
        self.add_node_at(Kind::Cell(class.to_string()), pos);
        let mut new = self.nodes.pop()?;
        (self.next_id, self.sel_nodes, self.sel_wires) = saved;
        new.id = id;
        let old = &self.nodes[i];
        let mut lost: Vec<String> = Vec::new();

        // Repeat count (channel / input count of growable variants). Multiplexers count it
        // differently per class (with or without the select pin): keep their number of inputs.
        if is_index_mux(&old_class) && is_index_mux(class) {
            let want = mux_repeat_for(class, old.mux_cases());
            if want != new.repeat {
                let l = new.layout();
                new.repeat = want;
                (new.ins, new.outs) = sigma100::support::pin_counts(class, want);
                new.relayout(l);
            }
        } else if old.repeat > 0 && new.repeat > 0 {
            if let Some((lo, hi)) = compile::repeat_bounds(class) {
                let want = old.repeat.clamp(lo, hi);
                if want != new.repeat {
                    let l = new.layout();
                    new.repeat = want;
                    (new.ins, new.outs) = sigma100::support::pin_counts(class, want);
                    new.relayout(l);
                }
            }
        } else if old.xover.is_some() && new.xover.is_some() && old.repeat >= 2 {
            // A multi-channel crossover keeps its channel count across ways / precision.
            new.repeat = old.repeat;
            (new.ins, new.outs) = sigma100::support::pin_counts(class, new.repeat);
        }
        // Controls with the same label (and unit) keep their values, clamped to the new range.
        if let (Some(ol), Some(nl)) = (old.layout(), new.layout()) {
            let (oc, nc) = (params::controls(&old_class), params::controls(class));
            for (k, c) in nc.iter().enumerate() {
                let Some(j) =
                    oc.iter().position(|o| o.label.eq_ignore_ascii_case(&c.label) && o.unit == c.unit)
                else {
                    continue;
                };
                for inst in 0..nl.counts[k] {
                    let src = inst.min(ol.counts[j].saturating_sub(1));
                    if ol.counts[j] == 0 {
                        break;
                    }
                    if let Some(&v) = old.controls.get(ol.value_index(j, src)) {
                        new.controls[nl.value_index(k, inst)] = v.clamp(c.hard_min, c.hard_max);
                    }
                }
            }
        }
        // Compressor curve: carry threshold / ratio / knee across curve models; breakpoints across
        // general-curve families when they fit the new range.
        if let Some((t, r, soft)) = compressor_shape(old) {
            if let Some((fam, _)) = general_curve_family(class) {
                let custom = old.gcurve.as_ref().filter(|_| old.curve_breakpoints);
                new.gcurve = Some(match custom {
                    Some(c) => {
                        let mut c = c.clone();
                        let top = fam.top_db() as f32;
                        // End points sit at the ends of the new family's axis.
                        if let Some(first) = c.points.first_mut() {
                            first.0 = -90.0;
                        }
                        if let Some(last) = c.points.last_mut() {
                            last.0 = top;
                        }
                        if c.table(fam).is_some() {
                            c
                        } else {
                            sigma100::curves::GeneralCurve::compressor(fam, t, r, soft)
                        }
                    }
                    None => sigma100::curves::GeneralCurve::compressor(fam, t, r, soft),
                });
                new.curve_breakpoints = old.curve_breakpoints;
            } else if let Some(c) = new.curve.as_mut() {
                c.threshold_db = t.min(5.0);
                c.ratio = r;
                c.knee = if soft { 75.0 } else { 1.0 };
            } else if is_limiter(class) {
                if let (Some(nl), Some(k)) =
                    (new.layout(), params::controls(class).iter().position(|c| c.label == "Threshold"))
                {
                    if nl.counts[k] > 0 {
                        let c = &params::controls(class)[k];
                        new.controls[nl.value_index(k, 0)] = t.clamp(c.hard_min, c.hard_max);
                    }
                }
                if r < 20.0 {
                    lost.push(format!("ratio {r:.1}:1 (this limiter's curve is fixed)"));
                }
            }
        }
        // Filter designs of the same kind carry over.
        if let (Some(od), Some(nd)) = (&old.eq, new.eq.as_mut()) {
            for (dst, src) in nd.bands.iter_mut().zip(&od.bands) {
                *dst = src.clone();
            }
        }
        if let (Some(od), Some(nd)) = (&old.xover, new.xover.as_mut()) {
            if is_three_way(&old_class) == is_three_way(class) {
                *nd = od.clone();
            } else {
                lost.push("crossover corners (2-way ↔ 3-way reset to defaults)".into());
            }
        }
        if new.max_delay.is_none() {
            new.max_delay = old.max_delay;
        }
        // An index mux keeps its selector and input names (mono ↔ stereo, slew or not).
        if is_index_mux(class) {
            // The selection keeps coming from where it did (the Mux Switch cells would default
            // to their panel parameter).
            new.selector = Some(
                old.selector
                    .clone()
                    .unwrap_or_else(|| Selector { mode: old.mux_mode(), ..Default::default() }),
            );
            new.input_labels = old.input_labels.clone();
            new.sanitize_selector();
        }
        new.lim = new.lim.take().or_else(|| old.lim.clone()).filter(|_| is_limiter(class));
        new.apply_controls();
        if let Some(d) = new.eq.clone() {
            Self::write_eq_params(&mut new.params, &d);
        }

        // Wiring: match pins by label, else by role and order.
        let labels = |n: &Node, input: bool| -> Vec<String> {
            (0..if input { n.ins } else { n.outs }).map(|p| n.pin_meta(input, p).0).collect()
        };
        let in_map = map_pins(&labels(old, true), &labels(&new, true), true);
        let out_map = map_pins(&labels(old, false), &labels(&new, false), false);
        let mut dropped = 0;
        self.wires.retain_mut(|w| {
            if w.to.0 == i {
                match in_map.get(w.to.1).copied().flatten() {
                    Some(q) => w.to.1 = q,
                    None => {
                        dropped += 1;
                        return false;
                    }
                }
            }
            if w.from.0 == i {
                match out_map.get(w.from.1).copied().flatten() {
                    Some(q) => w.from.1 = q,
                    None => {
                        dropped += 1;
                        return false;
                    }
                }
            }
            true
        });
        if dropped > 0 {
            lost.push(format!("{dropped} wire(s) on pins this variant doesn't have"));
        }
        new.w = self.nodes[i].w;
        self.nodes[i] = new;
        self.sel_wires.clear();
        (!lost.is_empty()).then(|| format!("Not carried over: {}.", lost.join("; ")))
    }

    /// Whether a family's variant selectors offer `class`: every variant with "Show SigmaStudio
    /// cells" ticked, else only those the toolbox offers (not legacy, duplicate, replaced by a
    /// native block or failing to compile).
    pub(crate) fn variant_offered(&self, class: &str) -> bool {
        self.show_unsupported
            || self.catalog.iter().any(|e| e.family.is_none() && e.class == class && e.available())
    }

    /// The variant selectors of node `i`'s family, shown at the top of its panel (plus a crossover's
    /// channel count). True when the node was just switched to another variant or channel count.
    pub(crate) fn family_selectors(&mut self, ui: &mut egui::Ui, i: usize, class: &str) -> bool {
        let Some(fam) = family_of(class) else { return false };
        let Some(current) = fam.attrs_of(class).map(|v| v.to_vec()) else { return false };
        let usable = |c: &str| self.variant_offered(c);
        let mut target: Option<(String, Vec<&'static str>)> = None;
        ui.label(egui::RichText::new(fam.title).strong());
        // Rows sized from the panel's width (a Grid sizes to its widest cell and would widen the panel).
        // The label column is FIXED (a share of the width would feed back: wider content -> wider
        // panel -> wider labels) and long labels / options truncate instead of pushing outwards.
        let avail = ui.available_width();
        let label_w = 120.0_f32.min(avail * 0.5);
        let ctl_w = (avail - label_w - ui.spacing().item_spacing.x).max(60.0);
        ui.vertical(|ui| {
            for (a, attr) in fam.attrs.iter().enumerate() {
                // Only attributes whose value differs between usable members are worth a selector.
                let options: Vec<&str> = attr
                    .values
                    .iter()
                    .copied()
                    .filter(|v| fam.members.iter().any(|(c, m)| m[a] == *v && usable(c)))
                    .collect();
                if options.len() < 2 {
                    continue;
                }
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [label_w, ui.spacing().interact_size.y],
                        egui::Label::new(attr.name).truncate(),
                    );
                    let reach = |v: &str| fam.best_match(&current, a, v, &usable).map(|c| c.to_string());
                    let hover = |v: &str| -> Option<String> {
                        let c = reach(v)?;
                        let changes: Vec<String> = fam
                            .attrs_of(&c)?
                            .iter()
                            .zip(&current)
                            .enumerate()
                            .filter(|&(k, (n, o))| k != a && n != o)
                            .map(|(k, (n, _))| format!("{} → {n}", fam.attrs[k].name))
                            .collect();
                        (!changes.is_empty()).then(|| format!("Also changes: {}", changes.join(", ")))
                    };
                    if attr.is_flag() {
                        let mut on = current[a] == "Yes";
                        let other = if on { "No" } else { "Yes" };
                        let mut resp =
                            ui.add_enabled(reach(other).is_some(), egui::Checkbox::without_text(&mut on));
                        if let Some(h) = hover(other) {
                            resp = resp.on_hover_text(h);
                        }
                        if resp.changed() {
                            target = reach(other).map(|c| (c, current.clone()));
                        }
                    } else {
                        let mut pick = current[a];
                        egui::ComboBox::from_id_salt(("family_attr", self.nodes[i].id, a))
                            .selected_text(pick)
                            .width(ctl_w)
                            .truncate()
                            .show_ui(ui, |ui| {
                                for &v in attr.values {
                                    let ok = reach(v).is_some();
                                    let mut r = ui.add_enabled(ok, egui::Button::selectable(pick == v, v));
                                    if let Some(h) = hover(v) {
                                        r = r.on_hover_text(h);
                                    }
                                    if !ok {
                                        r = r.on_disabled_hover_text("No variant has this.");
                                    }
                                    if r.clicked() {
                                        pick = v;
                                    }
                                }
                            });
                        if pick != current[a] {
                            target = reach(pick).map(|c| (c, current.clone()));
                        }
                    }
                });
            }
        });
        // A crossover's channel count is not a class but the node's repeat count: N channels share
        // the one design and its coefficients (see `App::set_crossover_channels`).
        let mut channels_pick = None;
        if self.nodes[i].xover.is_some() {
            let cur = self.nodes[i].repeat.max(1);
            ui.horizontal(|ui| {
                ui.add_sized(
                    [label_w, ui.spacing().interact_size.y],
                    egui::Label::new("Channels").truncate(),
                )
                .on_hover_text("Signals split by this one design, sharing its coefficients");
                egui::ComboBox::from_id_salt(("xover_channels", self.nodes[i].id))
                    .selected_text(cur.to_string())
                    .width(ctl_w)
                    .show_ui(ui, |ui| {
                        for v in 1..=filter::CROSSOVER_MAX_CHANNELS {
                            if ui.add(egui::Button::selectable(cur == v, v.to_string())).clicked() && v != cur
                            {
                                channels_pick = Some(v);
                            }
                        }
                    });
            });
        }
        ui.separator();
        if let Some(v) = channels_pick {
            self.set_crossover_channels(i, v);
            let what = if v == 1 { "1 channel".to_string() } else { format!("{v} channels") };
            self.set_status(format!("Crossover now splits {what} with one shared design."));
            return true;
        }
        let Some((c, _)) = target else { return false };
        let note = self.swap_class(i, &c);
        let title = cell_title(&c);
        self.set_status(match note {
            Some(n) => format!("Switched to {title}. {n}"),
            None => format!("Switched to {title}."),
        });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};

    #[test]
    fn every_member_is_in_one_family_with_a_unique_variant() {
        let mut seen: HashMap<&str, &str> = HashMap::new();
        let known: HashSet<String> = catalog::all().map(|c| c.name).collect();
        for f in families() {
            assert!(f.attrs_of(&f.default).is_some(), "{}: default {} isn't a member", f.id, f.default);
            let mut combos = HashSet::new();
            for (c, v) in &f.members {
                assert!(known.contains(c), "{}: unknown class {c}", f.id);
                assert_eq!(v.len(), f.attrs.len(), "{}: {c}", f.id);
                for (k, x) in v.iter().enumerate() {
                    assert!(f.attrs[k].values.contains(x), "{}: {c} has {} = {x}", f.id, f.attrs[k].name);
                }
                assert!(combos.insert(v.clone()), "{}: {c} duplicates another variant", f.id);
                if let Some(prev) = seen.insert(c, f.id) {
                    panic!("{c} is in both {prev} and {}", f.id);
                }
            }
        }
    }

    #[test]
    fn every_supported_dynamics_cell_is_a_limiter_variant() {
        let lim = families().iter().find(|f| f.id == "limiter").unwrap();
        let cells: Vec<&CatEntry> = catalog_entries()
            .iter()
            .filter(|e| e.family.is_none() && !e.legacy && dynamics_title(&e.class).is_some())
            .collect();
        assert!(cells.len() > 40, "{} dynamics cells", cells.len());
        for e in cells {
            assert!(lim.attrs_of(&e.class).is_some(), "{} isn't a Limiter / Compressor variant", e.class);
            assert_eq!(e.member_of, Some("limiter"), "{}", e.class);
        }
    }

    #[test]
    fn best_match_keeps_as_many_attributes_as_possible() {
        let lim = families().iter().find(|f| f.id == "limiter").unwrap();
        let cur = lim.attrs_of(&lim.default).unwrap().to_vec();
        let peak = lim.best_match(&cur, 0, "Peak", &|_| true).unwrap();
        let got = lim.attrs_of(peak).unwrap();
        assert_eq!(got[0], "Peak");
        assert_eq!(got[1], "Stereo", "channels kept");
    }

    /// Switching a placed limiter's detector keeps its id, curve and wiring; switching it to mono
    /// keeps the left channel's wires and drops the right one's.
    #[test]
    fn swapping_a_limiter_keeps_curve_and_wiring() {
        let cfg = std::env::temp_dir().join(format!("adau-editor-test-fam-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &cfg);
        let mut app = App::new();
        app.reset_document();
        let lim = families().iter().find(|f| f.id == "limiter").unwrap();
        app.add_node_at(Kind::In { mode: InMode::I2s }, Pos2::ZERO);
        app.add_node_at(Kind::Cell(lim.default.clone()), Pos2::new(200.0, 0.0));
        app.add_node_at(Kind::Out { digout: 8 }, Pos2::new(400.0, 0.0));
        app.add_node_at(Kind::Out { digout: 9 }, Pos2::new(400.0, 80.0));
        assert_eq!((app.nodes[1].ins, app.nodes[1].outs), (2, 2));
        for (from, to) in [((0, 0), (1, 0)), ((0, 1), (1, 1)), ((1, 0), (2, 0)), ((1, 1), (3, 0))] {
            app.wires.push(Wire { from, to, elbow: false, bend: None, route: Vec::new() });
        }
        let (fam, _) = general_curve_family(&lim.default).unwrap();
        app.nodes[1].gcurve = Some(sigma100::curves::GeneralCurve::compressor(fam, -20.0, 4.0, false));
        app.nodes[1].apply_controls();
        let id = app.nodes[1].id;

        let cur = lim.attrs_of(&lim.default).unwrap().to_vec();
        let peak = lim.best_match(&cur, 0, "Peak", &|_| true).unwrap().to_string();
        assert_eq!(app.swap_class(1, &peak), None, "nothing lost going RMS → Peak");
        let n = &app.nodes[1];
        assert!(matches!(&n.kind, Kind::Cell(c) if *c == peak));
        assert_eq!(n.id, id);
        assert_eq!(n.pos, Pos2::new(200.0, 0.0));
        assert_eq!(app.wires.len(), 4);
        let (pfam, _) = general_curve_family(&peak).unwrap();
        let (t, r) = n.gcurve.as_ref().unwrap().as_compressor(pfam).unwrap();
        assert!((t + 20.0).abs() < 0.5 && (r - 4.0).abs() < 0.2, "curve kept: {t} dB {r}:1");
        compile::compile_ic(&app.build_ic()).expect("peak variant compiles wired");

        let cur = lim.attrs_of(&peak).unwrap().to_vec();
        let mono = lim.best_match(&cur, 1, "Mono", &|_| true).unwrap().to_string();
        let note = app.swap_class(1, &mono);
        assert!(note.is_some_and(|n| n.contains("2 wire")), "right channel's wires reported dropped");
        assert_eq!(app.wires.len(), 2, "left in + left out kept");
        assert!(app.wires.iter().any(|w| w.from == (0, 0) && w.to == (1, 0)));
        compile::compile_ic(&app.build_ic()).expect("mono variant compiles wired");
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// Every static family's members swap into each other on a wired node, which still compiles
    /// (pins that don't exist on the new variant drop their wires, open inputs are fed silence).
    #[test]
    fn every_static_family_member_swaps_into_every_other() {
        let cfg = std::env::temp_dir().join(format!("adau-editor-test-famswap-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &cfg);
        let mut app = App::new();
        let usable = |c: &str| matches!(sigma100::support::cell_status(c), sigma100::support::Status::Ok);
        for &(id, ..) in STATIC_FAMILIES {
            let f = families().iter().find(|f| f.id == id).unwrap();
            let members: Vec<&str> =
                f.members.iter().map(|(c, _)| c.as_str()).filter(|c| usable(c)).collect();
            for &from in &members {
                for &to in members.iter().filter(|&&c| c != from) {
                    app.reset_document();
                    app.add_node_at(Kind::In { mode: InMode::I2s }, Pos2::ZERO);
                    app.add_node_at(Kind::Cell(from.to_string()), Pos2::new(200.0, 0.0));
                    app.add_node_at(Kind::Out { digout: 8 }, Pos2::new(400.0, 0.0));
                    if app.nodes[1].ins > 0 {
                        app.wires.push(Wire {
                            from: (0, 0),
                            to: (1, 0),
                            elbow: false,
                            bend: None,
                            route: Vec::new(),
                        });
                    }
                    if app.nodes[1].outs > 0 {
                        app.wires.push(Wire {
                            from: (1, 0),
                            to: (2, 0),
                            elbow: false,
                            bend: None,
                            route: Vec::new(),
                        });
                    }
                    app.swap_class(1, to);
                    assert!(matches!(&app.nodes[1].kind, Kind::Cell(c) if c == to), "{id}: {from} → {to}");
                    if let Err(e) = compile::compile_ic(&app.build_ic()) {
                        panic!("{id}: {from} → {to} doesn't compile: {e}");
                    }
                }
            }
        }
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// A stereo crossover is one node: one design, one coefficient set, pins by channel; its channel
    /// count survives a 2-way ↔ 3-way swap (wires follow their band by label) and lowering it drops
    /// only the removed channel's wires.
    #[test]
    fn multi_channel_crossover_shares_one_design() {
        let cfg = std::env::temp_dir().join(format!("adau-editor-test-xoch-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &cfg);
        let mut app = App::new();
        app.add_node_at(Kind::In { mode: InMode::I2s }, Pos2::ZERO);
        app.add_node_at(Kind::Cell("CrossoverFilter2WayAlgDP".into()), Pos2::new(200.0, 0.0));
        for k in 0..4 {
            app.add_node_at(Kind::Out { digout: 8 + k }, Pos2::new(400.0, 60.0 * k as f32));
        }
        app.set_crossover_channels(1, 2);
        let labels = |app: &App, input: bool| -> Vec<String> {
            let n = &app.nodes[1];
            (0..if input { n.ins } else { n.outs }).map(|p| n.pin_meta(input, p).0).collect()
        };
        assert_eq!(labels(&app, true), ["Input Signal 1", "Input Signal 2"]);
        assert_eq!(
            labels(&app, false),
            ["Low Pass Out 1", "High Pass Out 1", "Low Pass Out 2", "High Pass Out 2"]
        );
        let wire = |from, to| Wire { from, to, elbow: false, bend: None, route: Vec::new() };
        app.wires.push(wire((0, 0), (1, 0)));
        app.wires.push(wire((0, 1), (1, 1)));
        for k in 0..4 {
            app.wires.push(wire((1, k), (2 + k, 0)));
        }

        let ic = app.build_ic();
        let xo: Vec<_> = ic.cells.iter().filter(|c| c.design.is_some()).collect();
        assert_eq!(xo.len(), 1, "one crossover cell");
        assert_eq!(xo[0].repeat, 2);
        let prog = compile::compile_ic(&ic).expect("stereo crossover compiles");
        let one_set = app.nodes[1].xover.as_ref().unwrap().to_engine().coeff_layout(None).len();
        assert_eq!(prog.spi_map.len(), one_set, "one coefficient set in parameter RAM");
        // Left only: the left bands (DAC0/1) carry it, the right bands (DAC2/3) stay silent.
        let mut sim = sigma100::sim::Sim::new(&prog);
        let out = sim.run(500, |n| vec![if n % 50 < 25 { 1 << 20 } else { -(1 << 20) }, 0]);
        let heard = |d: usize| out.iter().any(|o| o[d] != 0);
        assert!(heard(8) && heard(9) && !heard(10) && !heard(11));

        app.swap_class(1, "CrossoverFilter3WayAlgDP");
        assert_eq!((app.nodes[1].repeat, app.nodes[1].ins, app.nodes[1].outs), (2, 2, 6));
        assert_eq!(labels(&app, false)[1], "Mid-Band Out 1");
        let mut outs: Vec<(usize, usize)> =
            app.wires.iter().filter(|w| w.from.0 == 1).map(|w| (w.from.1, w.to.0)).collect();
        outs.sort();
        assert_eq!(outs, [(0, 2), (2, 3), (3, 4), (5, 5)], "each band wire kept on its band");
        compile::compile_ic(&app.build_ic()).expect("stereo 3-way compiles");

        app.set_crossover_channels(1, 1);
        assert_eq!((app.nodes[1].repeat, app.nodes[1].ins, app.nodes[1].outs), (0, 1, 3));
        assert_eq!(labels(&app, false)[0], "Low Pass Out", "mono pins are the SigmaStudio cell's");
        assert_eq!(app.wires.len(), 3, "channel 0's input, low and high wires kept");
        compile::compile_ic(&app.build_ic()).expect("mono compiles");
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// Every listed toolbox entry sits in one of our categories, and each family appears once.
    #[test]
    fn curated_tree_covers_every_entry_and_lists_families_once() {
        for e in catalog_entries() {
            assert_eq!(e.path.len(), 1, "{}: {:?}", e.class, e.path);
            assert!(CATEGORIES.contains(&e.path[0].as_str()), "{}: {:?}", e.class, e.path);
        }
        for f in families() {
            let n = catalog_entries().iter().filter(|e| e.family == Some(f.id)).count();
            assert_eq!(n, 1, "{} listed {n} times", f.id);
            for (c, _) in &f.members {
                assert!(
                    catalog_entries()
                        .iter()
                        .filter(|e| e.class == *c && e.family.is_none())
                        .all(|e| !e.listed()),
                    "{c} should be reached through {}",
                    f.id
                );
            }
        }
        let used: HashSet<&str> = catalog_entries()
            .iter()
            .filter(|e| e.listed() && e.available())
            .map(|e| e.path[0].as_str())
            .collect();
        for c in CATEGORIES.iter().filter(|c| **c != CAT_IO && **c != CAT_MISC) {
            assert!(used.contains(c), "category {c} is empty");
        }
    }
}
