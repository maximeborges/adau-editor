//! The built-in examples (File ▸ Examples). Each is a project committed under `examples/` and
//! embedded in the binary: the file is the source of truth for the layout (positions, wire routes,
//! which are hand-edited), while a builder here describes the same design in code. The tests check
//! that every file still loads and compiles to exactly what its builder makes, so a file can't
//! drift from the design it documents. `ADAU_WRITE_EXAMPLES=1 cargo test -p adau-editor demos`
//! writes a file only when it is missing (a new example); it never overwrites an edited one.

use super::*;
use crate::designs::CrossoverDesign;
use crate::switch::SwitchDesign;
use sigma100::native::NativeBlock;

/// One built-in example: its menu title, hover text, file under `examples/` with its embedded
/// bytes (what File ▸ Examples opens; `None` = built from code only), and builder (the same design
/// in code, checked against the file).
pub(crate) struct Example {
    pub(crate) title: &'static str,
    pub(crate) about: &'static str,
    pub(crate) file: Option<ExampleFile>,
    pub(crate) build: fn(&mut App),
}

/// A committed example project: its name under `examples/` and its bytes.
#[derive(Clone, Copy)]
pub(crate) struct ExampleFile {
    pub(crate) name: &'static str,
    pub(crate) data: &'static [u8],
}

/// `examples/<name>`, embedded.
macro_rules! example_file {
    ($name:literal) => {
        Some(ExampleFile { name: $name, data: include_bytes!(concat!("../../examples/", $name)) })
    };
}

/// File ▸ Examples, in menu order.
pub(crate) const EXAMPLES: &[Example] = &[
    Example {
        title: "2-way active crossover (stereo)",
        about: "ADC L/R → LR24 crossover at 2.5 kHz per channel → per band gain, delay (tweeter \
                alignment) and limiter → woofers on DAC0/1, tweeters on DAC2/3.",
        file: example_file!("active_crossover_2way.adauproj"),
        build: active_crossover_2way,
    },
    Example {
        title: "3-way active speaker (stereo)",
        about: "ADC L/R → parametric EQ → LR24 crossover at 300 Hz / 3 kHz → mid and tweeter delays \
                (time alignment) → a linked limiter per way → woofers on DAC0/1, mids on DAC2/3, \
                tweeters on DIG0/1. Built only from native blocks.",
        file: example_file!("active_speaker_3way.adauproj"),
        build: active_speaker_3way,
    },
    Example {
        title: "2.1 system with sub level pot",
        about: "Stereo mains high-passed at 80 Hz (LR24) → DAC0/1; L+R low-passed at 80 Hz → sub \
                level from a pot on aux ADC 0 (MP9) → DAC2.",
        file: example_file!("system_2_1_sub_pot.adauproj"),
        build: system_2_1_sub_pot,
    },
    Example {
        title: "Tone control + pot volume",
        about: "Stereo bass and treble shelves → 3-band parametric EQ → master volume from a pot on \
                aux ADC 0 (MP9) → limiter → DAC0/1.",
        file: example_file!("tone_control_volume_pot.adauproj"),
        build: tone_control_volume_pot,
    },
    Example {
        title: "Test signal generator",
        about: "1 kHz sine, 20 Hz–20 kHz log sweep or pink noise (a clickless Mux: pick the signal \
                in its Properties) → level → all four DACs. For board bring-up and speaker checks.",
        file: example_file!("test_signal_generator.adauproj"),
        build: test_signal_generator,
    },
    Example {
        title: "GPIO: full range / 2-way switch",
        about: "A Switch / Case on GPIO MP2: stereo full range, or stereo tops + a mono sub at 100 Hz.",
        file: example_file!("gpio_2way_switch.adauproj"),
        build: gpio_two_way_switch,
    },
    Example {
        title: "GPIO: stereo source select",
        about: "One clickless stereo Mux picking ADC / SDIN0 / SDIN1 from GPIO pins MP2 + MP3.",
        file: example_file!("gpio_source_select.adauproj"),
        build: gpio_source_select,
    },
    Example {
        title: "Minimal: one filter",
        about: "Input → 2nd-order filter → DAC1: the smallest complete design.",
        file: example_file!("minimal_filter.adauproj"),
        build: App::demo_biq,
    },
];

impl App {
    /// Replace the document with built-in example `k`: untitled and unsaved, like an import (Save
    /// asks where to put it). The hardware configuration starts from the user's default (as File ▸
    /// New does), so the example's pin setup doesn't depend on the previous document.
    pub(crate) fn open_example(&mut self, k: usize) {
        let Some(ex) = EXAMPLES.get(k) else { return };
        self.reset_document();
        match ex.file.and_then(|f| project::ProjectFile::from_bytes(f.data).ok()) {
            Some(doc) => {
                self.apply_doc(doc);
            }
            None => (ex.build)(self),
        }
        // The pin setup starts from the user's default, as File ▸ New does, not from whatever the
        // example file was saved with; then the pins its blocks read (a pot's aux ADC, a switch's
        // GPIO) are set up for them, as picking the pin in the block's panel does, so an example
        // opens without hardware warnings.
        self.hw = crate::hardware_panel::load_default_hardware();
        let mut pins = Vec::new();
        for i in 0..self.nodes.len() {
            pins.extend(self.configure_pins_for(i));
        }
        self.compile();
        self.sel_nodes.clear();
        self.project_path = None;
        // Not saved yet: the title shows the unsaved marker until it is saved somewhere.
        self.saved_sig = 0;
        self.reset_history();
        self.needs_fit = true;
        let compiled = std::mem::take(&mut self.status);
        let pins =
            if pins.is_empty() { String::new() } else { format!(" Pins set up: {}.", pins.join(", ")) };
        self.set_status(format!("Opened example “{}” (save it to keep changes). {compiled}{pins}", ex.title));
    }
}

/// Set every instance of control `label` of node `i` (a schema-driven cell) to `v`.
fn set_control(app: &mut App, i: usize, label: &str, v: f64) {
    let node = &mut app.nodes[i];
    let (Some(class), Some(layout)) = (node.schema_class(), node.layout()) else {
        panic!("{} has no controls", node.title())
    };
    let Some(k) = params::controls(class).iter().position(|c| c.label == label) else {
        panic!("{class} has no control {label:?}")
    };
    for j in 0..layout.counts[k] {
        node.controls[layout.value_index(k, j)] = v;
    }
    node.apply_controls();
}

/// A growable cell of `class` with `units` repeat units (channels / inputs).
fn add_units(app: &mut App, class: &str, units: u16, x: f32, y: f32) -> usize {
    let i = add(app, Kind::Cell(class.into()), x, y);
    app.apply_repeat(i, units);
    i
}

/// An output to `digout` named `name`.
fn output(app: &mut App, digout: u16, name: &str, x: f32, y: f32) -> usize {
    let o = add(app, Kind::Out { digout }, x, y);
    app.nodes[o].label = name.into();
    o
}

/// A stereo, linked RMS limiter (the toolbox's Limiter / Compressor default cell) with a hard
/// limiting curve: 20:1 above `threshold_db`.
fn stereo_limiter(app: &mut App, threshold_db: f64, x: f32, y: f32) -> usize {
    const CLASS: &str = "TwoChannelSingleDetectAlgNoGainFix";
    let i = add(app, Kind::Cell(CLASS.into()), x, y);
    let (family, _) = general_curve_family(CLASS).expect("a general-curve compressor");
    app.nodes[i].gcurve = Some(sigma100::curves::GeneralCurve::compressor(family, threshold_db, 20.0, false));
    app.nodes[i].apply_controls();
    i
}

/// A 2-way Linkwitz-Riley 24 dB/oct crossover cell of `class` (SP / DP) at `hz`.
fn lr24_crossover(app: &mut App, class: &str, hz: f64, x: f32, y: f32) -> usize {
    let xo = add(app, Kind::Cell(class.into()), x, y);
    app.nodes[xo].xover = Some(CrossoverDesign {
        xo: sigma100::filter::CrossoverDesign::two_way_lr4(hz, sigma100::filter::FS_DEFAULT).into(),
        link_low: true,
        link_high: false,
    });
    xo
}

/// An aux-ADC input on `channel` named `name`, with its MP pin configured the way the pin picker
/// does it (aux ADC function, control ADC enabled).
fn pot(app: &mut App, channel: u8, name: &str, x: f32, y: f32) -> usize {
    let i = add(app, Kind::Cell(AUX_ADC_INPUT_CLASS.into()), x, y);
    app.nodes[i].params = vec![channel as f64];
    app.nodes[i].label = name.into();
    app.configure_pins_for(i);
    i
}

#[cfg(test)]
fn examples_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../examples")
}

fn add(app: &mut App, kind: Kind, x: f32, y: f32) -> usize {
    app.add_node_at(kind, Pos2::new(x, y));
    app.nodes.len() - 1
}

fn wire(app: &mut App, from: PinAddr, to: PinAddr) {
    app.wires.push(Wire { from, to, elbow: true, bend: None, route: Vec::new() });
}

/// The port node of switch `s` on `input` side, `slot`, in `case`.
fn port(app: &App, s: usize, input: bool, slot: u16, case: u16) -> usize {
    let sid = app.nodes[s].id;
    app.nodes
        .iter()
        .position(|n| {
            n.parent == Some(sid)
                && n.case == case
                && match n.kind {
                    Kind::PortIn { slot: k } => input && k == slot,
                    Kind::PortOut { slot: k } => !input && k == slot,
                    _ => false,
                }
        })
        .expect("port")
}

/// A Switch / Case at `pos` with selector `sel` (slewed), named `cases` and named ports (`ins`,
/// `outs`) in every case. Returns the switch, still open on case 1.
fn switch(
    app: &mut App,
    pos: (f32, f32),
    label: &str,
    sel: Selector,
    cases: &[&str],
    ins: &[&str],
    outs: &[&str],
) -> usize {
    let s = add(app, Kind::Group, pos.0, pos.1);
    let mut d = SwitchDesign::new();
    d.cases = cases.iter().map(|c| c.to_string()).collect();
    d.selector = sel;
    d.sanitize();
    app.nodes[s].switch = Some(d);
    app.nodes[s].label = label.into();
    app.enter_group(s);
    for (k, name) in ins.iter().enumerate() {
        let p = add(app, Kind::PortIn { slot: k as u16 }, 0.0, 160.0 * k as f32);
        app.nodes[p].label = (*name).into();
    }
    for (k, name) in outs.iter().enumerate() {
        let p = add(app, Kind::PortOut { slot: k as u16 }, 900.0, 200.0 * k as f32);
        app.nodes[p].label = (*name).into();
    }
    app.refresh_groups();
    // Every case got the ports: give its copies the same names.
    let sid = app.nodes[s].id;
    let side = |k: &Kind| match *k {
        Kind::PortIn { slot } => Some((true, slot)),
        Kind::PortOut { slot } => Some((false, slot)),
        _ => None,
    };
    let names: Vec<_> = app
        .nodes
        .iter()
        .filter(|n| n.parent == Some(sid) && n.case == 0)
        .filter_map(|n| side(&n.kind).map(|k| (k, n.label.clone())))
        .collect();
    for n in app.nodes.iter_mut().filter(|n| n.parent == Some(sid)) {
        if let Some((_, l)) = names.iter().find(|(k, _)| Some(*k) == side(&n.kind)) {
            n.label = l.clone();
        }
    }
    s
}

/// A selector reading GPIO pins `pins` (first = bit 0) as a binary number.
fn gpio_binary(pins: &[u8]) -> Selector {
    let mut sel = Selector { mode: SelectorMode::Hardware, ..Default::default() };
    sel.hw.pins = pins.to_vec();
    sel.hw.encoding = Encoding::Binary;
    sel
}

/// Stereo full range ↔ 2-way (stereo tops + mono sub at 100 Hz), selected by GPIO pin MP2 (a
/// debounced GPIO input in the default hardware configuration) — the Switch's own GPIO selector.
///
/// ```text
/// In L/R ──► Switch "Full range / 2-way" (selector: GPIO MP2) ──► DAC0 (L), DAC1 (R), DAC2 (Sub)
///   MP2 low  → case 1 "Full range": L → L, R → R, Sub silent
///   MP2 high → case 2 "2-way":      L/R → LR24 crossover @ 100 Hz each; highs → L/R,
///                                   (low L + low R)·½ → Sub
/// ```
pub(crate) fn gpio_two_way_switch(app: &mut App) {
    const XO_HZ: f64 = 100.0;
    let inp = add(app, Kind::In { mode: InMode::I2s }, 0.0, 0.0);
    let s = switch(
        app,
        (480.0, 60.0),
        "Full range / 2-way",
        gpio_binary(&[2]),
        &["Full range", "2-way"],
        &["L", "R"],
        &["L", "R", "Sub"],
    );

    // Case 1: full range, straight through; Sub left undriven (silence).
    for ch in 0..2 {
        wire(app, (port(app, s, true, ch, 0), 0), (port(app, s, false, ch, 0), 0));
    }

    // Case 2: one stereo 2-way LR24 crossover (outputs by channel: L low, L high, R low, R high),
    // the lows summed at -6 dB each into the sub.
    app.show_case(1);
    let xo = add(app, Kind::Cell("CrossoverFilter2WayAlgDP".into()), 300.0, 0.0);
    app.nodes[xo].xover = Some(CrossoverDesign {
        xo: sigma100::filter::CrossoverDesign::two_way_lr4(XO_HZ, sigma100::filter::FS_DEFAULT).into(),
        link_low: true,
        link_high: false,
    });
    app.set_crossover_channels(xo, 2);
    for ch in 0..2u16 {
        wire(app, (port(app, s, true, ch, 1), 0), (xo, ch as usize));
        wire(app, (xo, 2 * ch as usize + 1), (port(app, s, false, ch, 1), 0)); // high-pass → L / R
    }
    let mix = add(app, Kind::Cell("TwoChanXMixer1940Alg".into()), 600.0, 420.0);
    app.nodes[mix].controls = vec![-6.0, -6.0];
    app.nodes[mix].apply_controls();
    wire(app, (xo, 0), (mix, 0));
    wire(app, (xo, 2), (mix, 1));
    wire(app, (mix, 0), (port(app, s, false, 2, 1), 0));
    app.leave_group(1);
    app.refresh_groups();

    wire(app, (inp, 0), (s, 0));
    wire(app, (inp, 1), (s, 1));
    // Outputs placed last, so they compile after the switch's muxes.
    for (k, digout) in [8u16, 9, 10].into_iter().enumerate() {
        let out = add(app, Kind::Out { digout }, 1000.0, 60.0 + 140.0 * k as f32);
        wire(app, (s, k), (out, 0));
    }
    app.refresh_groups();
    app.compile();
}

/// Stereo source select (ADC / SDIN0 / SDIN1 → DAC0/DAC1): ONE clickless stereo Mux whose selector
/// reads MP2 (bit 0) and MP3 (bit 1) as a binary number. It compiles to two mono slewed index muxes
/// (L, R) sharing the generated select: SigmaStudio has no stereo slewed one. MP2/MP3 are SDATA_IN2/3 (unused here)
/// and GPIO inputs in the default hardware configuration.
///
/// ```text
/// MP3 MP2  code  input
///  L   L     0   "ADC"    ADC0/ADC1
///  L   H     1   "SDIN0"  SDATA_IN0 L/R
///  H   L     2   "SDIN1"  SDATA_IN1 L/R
///  H   H     3   "SDIN1"  (the mapping table: past the last input → the last input)
/// ```
pub(crate) fn gpio_source_select(app: &mut App) {
    let inp = add(app, Kind::In { mode: InMode::I2s }, 0.0, 0.0);
    let mux = add(app, Kind::Cell("StMuxSwSlew".into()), 400.0, 0.0);
    app.apply_repeat(mux, 3); // three stereo inputs
    app.nodes[mux].input_labels = vec!["ADC".into(), "SDIN0".into(), "SDIN1".into()];
    let mut sel = gpio_binary(&[2, 3]);
    sel.hw.encoding = Encoding::Custom;
    sel.hw.map = vec![0, 1, 2, 2];
    app.set_mux_selector(mux, sel);
    // Input channels 0..5 (ADC0, ADC1, SDIN0 L/R, SDIN1 L/R) = the mux's inputs (L, R per source).
    for k in 0..6 {
        wire(app, (inp, k), (mux, k));
    }
    for (k, digout) in [8u16, 9].into_iter().enumerate() {
        let out = add(app, Kind::Out { digout }, 800.0, 140.0 * k as f32);
        wire(app, (mux, k), (out, 0));
    }
    app.compile();
}

/// Stereo 2-way active crossover: per channel a Linkwitz-Riley 24 dB/oct split at 2.5 kHz, then
/// per band (both channels in one stereo cell each) a gain and a linked limiter, with a delay on
/// the tweeters to line them up with the woofers.
///
/// ```text
/// ADC0 (L) ─► Crossover L ─ low ──┬► Woofer gain ─────────────────► Woofer limiter ─► DAC0, DAC1
/// ADC1 (R) ─► Crossover R ─ low ──┘
///                         ─ high ──► Tweeter gain ─► Tweeter delay ─► Tweeter limiter ─► DAC2, DAC3
/// ```
///
/// The tweeters are 3 dB down and 10 samples (0.21 ms, ~7 cm) late, a typical offset for a tweeter
/// whose acoustic centre is ahead of the woofer's on a flat baffle. No woofer delay: a 0-sample
/// delay is a wire with the Optimised compiler, but SigmaStudio's own delay (Compatible mode) plays
/// stale data at 0, so the band that needs no delay gets no cell.
pub(crate) fn active_crossover_2way(app: &mut App) {
    const XO_HZ: f64 = 2500.0;
    let inp = add(app, Kind::In { mode: InMode::I2s }, 0.0, 140.0);
    let xo_l = lr24_crossover(app, "CrossoverFilter2WayAlgSP", XO_HZ, 220.0, 40.0);
    let xo_r = lr24_crossover(app, "CrossoverFilter2WayAlgSP", XO_HZ, 220.0, 260.0);
    wire(app, (inp, 0), (xo_l, 0));
    wire(app, (inp, 1), (xo_r, 0));
    // Per band: gain → [delay →] limiter, stereo (L = channel 1, R = channel 2).
    let bands =
        [("Woofer", 0usize, 0.0, None, 0.0f32, [8u16, 9]), ("Tweeter", 1, -3.0, Some(10.0), 260.0, [10, 11])];
    for (name, band, gain_db, delay, y, dacs) in bands {
        let gain = add_units(app, "SWGain1940DBAlg", 2, 500.0, y);
        app.nodes[gain].label = format!("{name} gain");
        set_control(app, gain, "Gain", gain_db);
        let del = delay.map(|samples| {
            let del = add_units(app, "MultCtrlDelGrowAlg", 2, 760.0, y);
            app.nodes[del].label = format!("{name} delay");
            set_control(app, del, "Delay", samples);
            del
        });
        let lim = stereo_limiter(app, -3.0, 1020.0, y);
        app.nodes[lim].label = format!("{name} limiter");
        for (ch, xo) in [xo_l, xo_r].into_iter().enumerate() {
            wire(app, (xo, band), (gain, ch));
            match del {
                Some(del) => {
                    wire(app, (gain, ch), (del, ch));
                    wire(app, (del, ch), (lim, ch));
                }
                None => wire(app, (gain, ch), (lim, ch)),
            }
            let side = if ch == 0 { "L" } else { "R" };
            let out = output(app, dacs[ch], &format!("{name} {side}"), 1340.0, y + 80.0 * ch as f32);
            wire(app, (lim, ch), (out, 0));
        }
    }
    app.compile();
}

/// A native block of `block`'s class with its settings, named `name`.
fn native(app: &mut App, block: NativeBlock, name: &str, x: f32, y: f32) -> usize {
    let i = add(app, Kind::Cell(block.class().into()), x, y);
    app.nodes[i].native = Some(block);
    app.nodes[i].refresh_native();
    app.nodes[i].label = name.into();
    i
}

/// A wire whose vertical segment sits at `bend` (0..1) of the way between its pins, so the wires
/// fanning out of one block don't share a vertical.
fn wire_at(app: &mut App, from: PinAddr, to: PinAddr, bend: f32) {
    app.wires.push(Wire { from, to, elbow: true, bend: Some(bend), route: Vec::new() });
}

/// Stereo 3-way active speaker built only from native blocks: a parametric EQ, one stereo 3-way
/// crossover, a time-alignment delay on the mids and tweeters, and a linked limiter per way.
///
/// ```text
/// ADC0/1 ─► Parametric EQ ─► Crossover (2 ch, ─ Low ────────────────► Woofer limiter ──► DAC0, DAC1
///           (2 ch, 3 bands)   LR24 300 Hz,    ─ Mid ──► Mid delay ──► Mid limiter ─────► DAC2, DAC3
///                             3 kHz)          ─ High ─► Tweeter delay ► Tweeter limiter ► DIG0, DIG1
/// ```
///
/// The EQ lifts the bass (low shelf 80 Hz, +3 dB), dips 2.5 kHz by 2 dB and adds 1.5 dB of air
/// (high shelf 10 kHz). The crossover's one design splits both channels; the tweeter band is 2 dB
/// down (tweeters are usually the most sensitive driver). The mids are 4 samples (0.08 ms,
/// ~3 cm) late and the tweeters 10 (0.21 ms, ~7 cm), typical offsets for drivers whose acoustic
/// centres are ahead of the woofer's on a flat baffle; the woofers get no delay block. Each way's
/// limiter is linked across L and R, so limiting never shifts the stereo image; the tweeters limit
/// lower.
pub(crate) fn active_speaker_3way(app: &mut App) {
    use sigma100::native::eq::{Band, BandType};
    use sigma100::native::{compressor, Crossover, Delay, Equalizer};
    const ROW: f32 = 170.0; // one way per row: woofer, mid, tweeter
    const Y: f32 = 135.0; // the input, EQ and crossover, centred on the three rows
    let inp = add(app, Kind::In { mode: InMode::I2s }, 0.0, Y);
    let mut eq = Equalizer::parametric(2, 3);
    eq.bands = vec![
        Band::new(BandType::LowShelf, 80.0, 3.0),
        Band::new(BandType::Peaking, 2500.0, -2.0),
        Band::new(BandType::HighShelf, 10_000.0, 1.5),
    ];
    let eq = native(app, NativeBlock::Eq(eq), "Parametric EQ", 180.0, Y);
    let mut x = Crossover::three_way(2);
    x.set_corner(0, false, 300.0);
    x.set_corner(1, false, 3000.0);
    x.bands[2].gain_db = -2.0;
    // As a crossover grown to 3 ways in the panel: phase aligned, so the bands add up flat.
    x.phase_aligned = true;
    let xo = native(app, NativeBlock::Crossover(x), "Crossover", 400.0, Y);
    for ch in 0..2 {
        wire(app, (inp, ch), (eq, ch));
        wire(app, (eq, ch), (xo, ch));
    }
    // Per way (crossover band): name, delay in samples, limiter threshold, outputs (L, R). The
    // crossover's outputs are by channel, then band (Low 1, Mid 1, High 1, Low 2, …); `bends` places
    // each fan-out wire's vertical (L, R) so that no two share one and they cross as little as the
    // reordering allows.
    let ways = [
        ("Woofer", None, -3.0, [8u16, 9], [0.05, 0.13]),
        ("Mid", Some(4), -3.0, [10, 11], [0.6, 0.8]),
        ("Tweeter", Some(10), -6.0, [0, 1], [0.4, 0.2]),
    ];
    for (band, (name, delay, threshold_db, outs, bends)) in ways.into_iter().enumerate() {
        let y = ROW * band as f32;
        let mut lim = compressor::limiter_preset(2);
        if let NativeBlock::Compressor(c) = &mut lim {
            c.threshold_db = threshold_db;
        }
        let lim = native(app, lim, &format!("{name} limiter"), 940.0, y);
        let first = match delay {
            Some(samples) => {
                let d = Delay { channels: 2, max_delay: 48, delay: samples, ..Delay::default() };
                let d = native(app, NativeBlock::Delay(d), &format!("{name} delay"), 720.0, y);
                for ch in 0..2 {
                    wire(app, (d, ch), (lim, ch));
                }
                d
            }
            None => lim,
        };
        for ch in 0..2 {
            wire_at(app, (xo, 3 * ch + band), (first, ch), bends[ch]);
            let side = if ch == 0 { "L" } else { "R" };
            let out = output(app, outs[ch], &format!("{name} {side}"), 1180.0, y + 76.0 * ch as f32);
            wire(app, (lim, ch), (out, 0));
        }
    }
    app.compile();
}

/// 2.1: stereo mains high-passed at 80 Hz, a mono sub low-passed at 80 Hz whose level is a pot on
/// aux ADC 0 (pin MP9, configured as an aux-ADC input with the control ADC on).
///
/// ```text
/// ADC0 (L) ─► Stereo crossover ─ L high ─► DAC0 "Main L"
/// ADC1 (R) ─► (LR24, 80 Hz)     ─ R high ─► DAC1 "Main R"
///                               ─ L low ──┬► L+R mix (−6 dB each) ─► Sub level ─► DAC2 "Sub"
///                               ─ R low ──┘                              ▲
/// Aux ADC 0 (pot) ───────────────────────────────────────────────────────┘ (0 = off, 1 = 0 dB)
/// ```
///
/// One crossover splits both channels with one design (one set of coefficients). Each channel's
/// 80 Hz low-pass comes from it, so summing the two low bands is the
/// L+R sum low-passed at 80 Hz, without a third filter. The pot sets the sub gain linearly through
/// SigmaStudio's external-volume cell (as its `Volume_AuxADC` sample), clickless.
pub(crate) fn system_2_1_sub_pot(app: &mut App) {
    const XO_HZ: f64 = 80.0;
    let inp = add(app, Kind::In { mode: InMode::I2s }, 0.0, 120.0);
    // One stereo crossover: outputs by channel (L low, L high, R low, R high).
    let xo = lr24_crossover(app, "CrossoverFilter2WayAlgDP", XO_HZ, 220.0, 20.0);
    app.set_crossover_channels(xo, 2);
    wire(app, (inp, 0), (xo, 0));
    wire(app, (inp, 1), (xo, 1));
    let mix = add(app, Kind::Cell("TwoChanXMixer1940Alg".into()), 520.0, 380.0);
    app.nodes[mix].label = "L+R to mono".into();
    app.nodes[mix].controls = vec![-6.0, -6.0];
    app.nodes[mix].apply_controls();
    wire(app, (xo, 0), (mix, 0));
    wire(app, (xo, 2), (mix, 1));
    let level = pot(app, 0, "Sub level pot", 520.0, 520.0);
    let sub = add(app, Kind::Cell("ExtSWGainDB".into()), 800.0, 420.0);
    app.nodes[sub].label = "Sub level".into();
    wire(app, (level, 0), (sub, 0));
    wire(app, (mix, 0), (sub, 1));
    for (k, name) in ["Main L", "Main R"].into_iter().enumerate() {
        let out = output(app, 8 + k as u16, name, 1080.0, 40.0 + 200.0 * k as f32);
        wire(app, (xo, 2 * k + 1), (out, 0));
    }
    let out = output(app, 10, "Sub", 1080.0, 430.0);
    wire(app, (sub, 0), (out, 0));
    app.compile();
}

/// Tone control: stereo bass / treble shelves, a 3-band parametric EQ per channel, master volume
/// on a pot (aux ADC 0, pin MP9) and a linked output limiter.
///
/// ```text
/// ADC0/1 ─► Bass (low shelf 120 Hz) ─► Treble (high shelf 8 kHz) ─► Parametric EQ L / R (3 bands)
///        ─► Volume (stereo, from the pot) ─► Limiter ─► DAC0 "Left", DAC1 "Right"
/// ```
pub(crate) fn tone_control_volume_pot(app: &mut App) {
    let inp = add(app, Kind::In { mode: InMode::I2s }, 0.0, 100.0);
    let shelf = |app: &mut App, kind: EqType, hz: f64, db: f64, name: &str, x: f32| {
        let i = add(app, Kind::Cell("EQ1940Dual".into()), x, 80.0);
        let design = EqDesign { bands: vec![EqBand::new(kind, hz, db)] };
        App::write_eq_params(&mut app.nodes[i].params, &design);
        app.nodes[i].eq = Some(design);
        app.nodes[i].label = name.into();
        i
    };
    let bass = shelf(app, EqType::LowShelf, 120.0, 4.0, "Bass", 220.0);
    let treble = shelf(app, EqType::HighShelf, 8000.0, 2.0, "Treble", 480.0);
    let peq = |app: &mut App, side: &str, y: f32| {
        let i = add(app, Kind::Cell(MULTIBAND_EQ_CLASS.into()), 740.0, y);
        let mut bands = vec![
            EqBand::new(EqType::Peaking, 250.0, -2.0),
            EqBand::new(EqType::Peaking, 1000.0, 1.0),
            EqBand::new(EqType::Peaking, 3500.0, -1.5),
        ];
        bands[0].q = 1.0;
        app.nodes[i].mbeq = Some(EqDesign { bands });
        app.nodes[i].label = format!("Parametric EQ {side}");
        i
    };
    let peq_l = peq(app, "L", 20.0);
    let peq_r = peq(app, "R", 160.0);
    let knob = pot(app, 0, "Volume pot", 740.0, 320.0);
    let vol = add_units(app, "ExtSWGainDB", 2, 1000.0, 80.0);
    app.nodes[vol].label = "Volume".into();
    let lim = stereo_limiter(app, -1.0, 1260.0, 80.0);
    app.nodes[lim].label = "Output limiter".into();
    wire(app, (knob, 0), (vol, 0));
    for (ch, peq) in [peq_l, peq_r].into_iter().enumerate() {
        wire(app, (inp, ch), (bass, ch));
        wire(app, (bass, ch), (treble, ch));
        wire(app, (treble, ch), (peq, 0));
        wire(app, (peq, 0), (vol, ch + 1));
        wire(app, (vol, ch), (lim, ch));
        let name = if ch == 0 { "Left" } else { "Right" };
        let out = output(app, 8 + ch as u16, name, 1560.0, 60.0 + 80.0 * ch as f32);
        wire(app, (lim, ch), (out, 0));
    }
    app.compile();
}

/// Test signal generator for board bring-up: a 1 kHz sine, a 20 Hz – 20 kHz log sweep or pink
/// noise, picked by a clickless Mux (Panel selector: choose in its Properties, param-only so it
/// switches live), at -20 dBFS on all four DACs.
///
/// ```text
/// Sine 1 kHz ─────────────────┐
/// Log sweep 20 Hz–20 kHz ─────┼► Signal (clickless Mux) ─► Level (−20 dB) ─► DAC0, DAC1, DAC2, DAC3
/// White noise ─► Pink filter ─┘
/// ```
pub(crate) fn test_signal_generator(app: &mut App) {
    let sine = add(app, Kind::Cell("sin_lookupAlg1940".into()), 0.0, 0.0);
    app.nodes[sine].label = "Sine 1 kHz".into();
    set_control(app, sine, "Frequency", 1000.0);
    let sweep = add(app, Kind::Cell("LogSweepAlg".into()), 0.0, 120.0);
    app.nodes[sweep].label = "Log sweep 20 Hz–20 kHz".into();
    for (label, v) in
        [("Start", 20.0), ("Stop", 20000.0), ("Steps", 100.0), ("Cycles per step", 4.0), ("On", 1.0)]
    {
        set_control(app, sweep, label, v);
    }
    let noise = add(app, Kind::Cell("WhiteNAlgNew".into()), 0.0, 260.0);
    set_control(app, noise, "On", 1.0);
    let pink = add(app, Kind::Cell("PinkFAlg".into()), 260.0, 260.0);
    wire(app, (noise, 0), (pink, 0));
    let mux = add_units(app, "monoMuxSwSlew", 3, 560.0, 100.0);
    app.nodes[mux].label = "Signal".into();
    app.nodes[mux].input_labels = vec!["Sine 1 kHz".into(), "Sweep".into(), "Pink noise".into()];
    app.set_mux_selector(mux, Selector { mode: SelectorMode::Panel, ..Default::default() });
    for (k, src) in [(sine, 0), (sweep, 0), (pink, 0)].into_iter().enumerate() {
        wire(app, src, (mux, k));
    }
    let level = add(app, Kind::Cell("SWGain1940DBAlg".into()), 820.0, 100.0);
    app.nodes[level].label = "Level".into();
    set_control(app, level, "Gain", -20.0);
    wire(app, (mux, 0), (level, 0));
    for k in 0..4u16 {
        let out = add(app, Kind::Out { digout: 8 + k }, 1080.0, 80.0 * k as f32);
        wire(app, (level, 0), (out, 0));
    }
    app.compile();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_app(tag: &str) -> (App, std::path::PathBuf) {
        let cfg = std::env::temp_dir().join(format!("adau-editor-test-demos-{tag}-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &cfg);
        (App::new(), cfg)
    }

    fn program(app: &App) -> sigma100::compile::CompiledProgram {
        sigma100::compile::compile_ic(&app.build_ic()).expect("compiles")
    }

    /// The engine output driving `pin` of `cell`.
    fn driver(ic: &Ic, cell: u32, pin: u16) -> Option<PinRef> {
        ic.nets.iter().find(|n| n.to.contains(&PinRef { cell, pin })).map(|n| n.from)
    }

    /// Writes `name` under `ADAU_WRITE_EXAMPLES` when it doesn't exist yet, and checks the committed
    /// file compiles to the same program and parameters as the builder's document.
    fn check_example(name: &str, app: &App) {
        let path = examples_dir().join(name);
        if std::env::var_os("ADAU_WRITE_EXAMPLES").is_some() && !path.exists() {
            std::fs::create_dir_all(examples_dir()).unwrap();
            std::fs::write(&path, app.to_doc().to_bytes()).unwrap();
        }
        let (mut loaded, cfg) = test_app(&format!("load-{name}"));
        let doc = project::ProjectFile::load(&path).unwrap_or_else(|e| panic!("examples/{name}: {e:?}"));
        assert_eq!(loaded.apply_doc(doc), 0);
        for mode in [CompilerMode::Compatible, CompilerMode::Optimised] {
            let compile = |a: &App| sigma100::optimise::compile(&a.build_ic_in(mode), mode).unwrap().0;
            let (built, re) = (compile(app), compile(&loaded));
            assert_eq!(re.program, built.program, "examples/{name} is up to date ({mode:?})");
            assert_eq!(re.params, built.params);
        }
        let _ = std::fs::remove_dir_all(cfg);
    }

    #[test]
    fn gpio_two_way_switch_example() {
        let (mut app, cfg) = test_app("gpio2way");
        gpio_two_way_switch(&mut app);
        let ic = app.build_ic_in(CompilerMode::Compatible);
        let class = |c: &str| ic.cells.iter().filter(|x| x.cell_type == c).count();
        assert_eq!(class("DCinputmuxAlgSlew"), 3, "one slewed mux per output");
        assert_eq!(class("DCinputmuxAlg"), 1, "the GPIO lookup");
        assert_eq!(class("CrossoverFilter2WayAlgDP"), 1, "one stereo crossover");
        assert_eq!(class(sigma100::compile::GPIO_INPUT_CLASS), 1);
        assert_eq!(class("ICSigma100Out"), 3);
        // The GPIO read is MP2 (coeff[GPIO_2]); every mux's select is the lookup's output.
        let gpio = ic.cells.iter().find(|c| c.cell_type == sigma100::compile::GPIO_INPUT_CLASS).unwrap();
        assert_eq!(gpio.params, vec![2.0]);
        let lookup = ic.cells.iter().find(|c| c.cell_type == "DCinputmuxAlg").unwrap().id;
        for m in ic.cells.iter().filter(|c| c.cell_type == "DCinputmuxAlgSlew") {
            let sel = sigma100::support::schematic_pin("DCinputmuxAlgSlew", 3, true, 0);
            assert_eq!(driver(&ic, m.id, sel).map(|p| p.cell), Some(lookup));
        }
        check_example("gpio_2way_switch.adauproj", &app);
        // Optimised: one 3-channel clickless mixer driven by the GPIO case map.
        let native = app.build_ic_in(CompilerMode::Optimised);
        let class = |c: &str| native.cells.iter().filter(|x| x.cell_type == c).count();
        assert_eq!((class(sigma100::native::mixer::CLASS), class(sigma100::native::gpio::IN_CLASS)), (1, 1));
        // Swapping what the pin selects is a parameter change only (a one-pin map is additive).
        let s = app.nodes.iter().position(|n| n.switch.is_some()).unwrap();
        let before = [CompilerMode::Compatible, CompilerMode::Optimised].map(|m| {
            app.compiler = m;
            program(&app)
        });
        let mut sel = app.nodes[s].switch.as_ref().unwrap().selector.clone();
        sel.hw.encoding = Encoding::Custom;
        sel.hw.map = vec![1, 0];
        app.set_switch_selector(s, sel);
        for (k, m) in [CompilerMode::Compatible, CompilerMode::Optimised].into_iter().enumerate() {
            app.compiler = m;
            let after = program(&app);
            assert_eq!(before[k].program, after.program, "{m:?}");
            assert_ne!(before[k].params, after.params, "{m:?}");
        }
        let _ = std::fs::remove_dir_all(cfg);
    }

    #[test]
    fn gpio_source_select_example() {
        let (mut app, cfg) = test_app("srcsel");
        gpio_source_select(&mut app);
        let ic = app.build_ic_in(CompilerMode::Compatible);
        let class = |c: &str| ic.cells.iter().filter(|x| x.cell_type == c).count();
        assert_eq!(class("DCinputmuxAlgSlew"), 2, "a slewed mono mux per channel: clickless");
        assert_eq!(class("DCinputmuxAlg"), 1, "the GPIO lookup");
        assert_eq!(class(sigma100::compile::GPIO_INPUT_CLASS), 2);
        let mux = app.nodes.iter().position(|n| n.index_mux().is_some()).unwrap();
        assert_eq!(app.nodes[mux].ins, 6, "the select pin is hidden");
        assert_eq!(app.nodes[mux].selector.as_ref().unwrap().hw.map, vec![0, 1, 2, 2]);
        assert_eq!(app.nodes[mux].pin_meta(true, 2).0, "SDIN0 L");
        // Input channel 2k (+1) drives the left (right) mux's data input k; both read the lookup.
        let input = ic.cells.iter().find(|c| c.boundary.is_some()).unwrap().id;
        let lr: Vec<u32> =
            ic.cells.iter().filter(|c| c.cell_type == "DCinputmuxAlgSlew").map(|c| c.id).collect();
        let lookup = ic.cells.iter().find(|c| c.cell_type == "DCinputmuxAlg").unwrap().id;
        for (ch, &m) in lr.iter().enumerate() {
            for k in 0..3 {
                let pin = sigma100::support::schematic_pin("DCinputmuxAlgSlew", 4, true, k + 1);
                let from = PinRef { cell: input, pin: (2 * k + ch) as u16 + 1 };
                assert_eq!(driver(&ic, m, pin), Some(from), "input {k} ch {ch}");
            }
            let sel = sigma100::support::schematic_pin("DCinputmuxAlgSlew", 4, true, 0);
            assert_eq!(driver(&ic, m, sel).map(|p| p.cell), Some(lookup));
        }
        assert!(matches!(
            ic.cells.iter().find(|c| c.id == input).unwrap().boundary,
            Some(sigma100::schematic::Boundary::In { in_channels: 6 })
        ));
        check_example("gpio_source_select.adauproj", &app);
        // Optimised: one stereo clickless mixer driven by the GPIO case map (a table).
        let native = app.build_ic_in(CompilerMode::Optimised);
        let class = |c: &str| native.cells.iter().filter(|x| x.cell_type == c).count();
        assert_eq!((class(sigma100::native::mixer::CLASS), class(sigma100::native::gpio::IN_CLASS)), (1, 1));
        // "Both high" → ADC instead: parameters only (the table stays a table).
        let before = [CompilerMode::Compatible, CompilerMode::Optimised].map(|m| {
            app.compiler = m;
            program(&app)
        });
        let mut sel = app.nodes[mux].selector.clone().unwrap();
        sel.hw.map = vec![0, 1, 2, 0];
        app.set_mux_selector(mux, sel);
        for (k, m) in [CompilerMode::Compatible, CompilerMode::Optimised].into_iter().enumerate() {
            app.compiler = m;
            let after = program(&app);
            assert_eq!(before[k].program, after.program, "{m:?}");
            assert_ne!(before[k].params, after.params, "{m:?}");
        }
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// Every shipped example in Optimised mode: no more instructions (fewer where there is
    /// something to optimise; a delay's write-first nop aside), and the same output as Compatible in the DSP simulator for every
    /// GPIO state (high pin read as 1.0), a pot at 0.7 and a noisy input. With NOP elision too: the
    /// same instructions apart from NOPs, hazard-clean, and the same output.
    #[test]
    fn examples_optimise_without_changing_the_sound() {
        use sigma100::optimise::{compile, CompilerMode};
        use sigma100::sim::Sim;
        for name in EXAMPLES.iter().filter_map(|e| e.file.map(|f| f.name)) {
            let (mut app, cfg) = test_app(&format!("opt-{name}"));
            let doc = project::ProjectFile::load(&examples_dir().join(name)).unwrap();
            app.apply_doc(doc);
            let ic = app.build_ic_in(CompilerMode::Optimised);
            let (a, _) =
                compile(&app.build_ic_in(CompilerMode::Compatible), CompilerMode::Compatible).unwrap();
            let (b, r) = compile(&ic, CompilerMode::Optimised).unwrap();
            let opts = sigma100::optimise::Options { elide_nops: true };
            let (c, rc) = sigma100::optimise::compile_with(&ic, CompilerMode::Optimised, opts).unwrap();
            eprintln!(
                "{name}: {} → {} instructions ({} with {} NOPs removed), data {} → {}; {r:?}",
                instructions(&a),
                instructions(&b),
                instructions(&c),
                rc.nops_removed,
                a.data_used,
                b.data_used
            );
            let nop = sigma100::hazard::NOP;
            let real = |p: &[u64]| p.iter().copied().filter(|&w| w != nop).collect::<Vec<_>>();
            assert_eq!(real(&b.program), real(&c.program), "{name}");
            assert_eq!(instructions(&b) - instructions(&c), rc.nops_removed as u32, "{name}");
            assert!(sigma100::hazard::check(&c.program[..instructions(&c) as usize]).is_empty(), "{name}");
            // A write-first delay costs one nop (it makes a Delay of 0 a wire).
            assert!(instructions(&b) <= instructions(&a) + r.write_first_delays as u32, "{name}");
            if name.starts_with("gpio_") {
                assert!(instructions(&b) < instructions(&a), "{name}: the GPIO selector is fused");
            }
            let (mut sa, mut sb, mut sc) = (Sim::new(&a), Sim::new(&b), Sim::new(&c));
            let mut x: i64 = 12345;
            for n in 0..4 * 2000 {
                x = (x * 1103515245 + 12345) & 0x7fff_ffff;
                let input: Vec<i64> = (0..8).map(|c| ((x >> c) & 0xfffff) - 0x80000).collect();
                let state = n / 2000; // MP2 / MP3 low/high combinations, each held for a while
                let mut g = [0i64; 13];
                g[2] = if state & 1 == 1 { 1 << 23 } else { 0 };
                g[3] = if state & 2 == 2 { 1 << 23 } else { 0 };
                for s in [&mut sa, &mut sb, &mut sc] {
                    s.inputs = input.clone();
                    s.gpio = g;
                    s.aux_adc = [sigma100::sim::word(0.7); 4];
                    s.step();
                }
                assert_eq!(sa.digout, sb.digout, "{name}: sample {n}");
                assert_eq!(sb.digout, sc.digout, "{name}: sample {n}, NOPs elided");
            }
            let _ = std::fs::remove_dir_all(cfg);
        }
    }

    /// Tools ▸ Compiler ▸ Remove redundant NOPs: off by default, saved with the project, reported
    /// in the status bar, ignored in Compatible mode.
    #[test]
    fn nop_elision_is_a_project_setting_shown_in_the_status() {
        use sigma100::optimise::CompilerMode;
        let (mut app, cfg) = test_app("elide-nops");
        app.apply_doc(
            project::ProjectFile::load(&examples_dir().join("system_2_1_sub_pot.adauproj")).unwrap(),
        );
        assert!(!app.elide_nops && !app.status.contains("NOPs removed"), "{}", app.status);
        app.elide_nops = true;
        app.compile();
        assert!(app.status.contains("(4 NOPs removed)"), "{}", app.status);
        let back = project::ProjectFile::from_bytes(&app.to_doc().to_bytes()).unwrap();
        assert!(back.elide_nops);
        app.compiler = CompilerMode::Compatible;
        app.compile();
        assert!(!app.status.contains("NOPs removed"), "{}", app.status);
        app.apply_doc(back);
        assert!(app.elide_nops && app.status.contains("NOPs removed"), "{}", app.status);
        let _ = std::fs::remove_dir_all(cfg);
    }

    fn instructions(p: &sigma100::compile::CompiledProgram) -> u32 {
        p.cell_cost.iter().map(|c| c.instructions as u32).sum()
    }

    /// File ▸ Examples, on the default pin setup: every example opens without hardware notes (a
    /// pot's or switch's pin gets set up for it), and the status says which pins changed.
    #[test]
    fn examples_open_without_hardware_notes() {
        for (k, ex) in EXAMPLES.iter().enumerate() {
            let (mut app, cfg) = test_app(&format!("open-{k}"));
            app.open_example(k);
            app.refresh_hw_notes();
            let notes: Vec<&str> = app.hw_notes.iter().map(|n| n.text.as_str()).collect();
            assert!(notes.is_empty(), "{}: {notes:?}", ex.title);
            let _ = std::fs::remove_dir_all(cfg);
        }
        let (mut app, cfg) = test_app("open-pot");
        let pot =
            EXAMPLES.iter().position(|e| e.file.is_some_and(|f| f.name == "system_2_1_sub_pot.adauproj"));
        app.open_example(pot.unwrap());
        assert!(app.status.contains("Pins set up: MP9"), "{}", app.status);
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// Every example, as File ▸ Examples builds it: compiles in both modes within the program and
    /// data-RAM budgets, with no hardware notes (no open inputs, no pin conflicts), and matches its
    /// file under `examples/`.
    #[test]
    fn examples_compile_cleanly() {
        use sigma100::optimise::{compile, CompilerMode};
        for ex in EXAMPLES {
            let (mut app, cfg) = test_app(&format!("clean-{}", ex.file.map_or("minimal", |f| f.name)));
            (ex.build)(&mut app);
            app.refresh_hw_notes();
            let notes: Vec<&str> = app.hw_notes.iter().map(|n| n.text.as_str()).collect();
            assert!(notes.is_empty(), "{}: {notes:?}", ex.title);
            // (The 2-way switch's full-range case leaves its Sub output undriven on purpose.)
            if ex.file.map(|f| f.name) != Some("gpio_2way_switch.adauproj") {
                assert!(!app.needs_zero_source(), "{}: an input is open", ex.title);
            }
            for mode in [CompilerMode::Compatible, CompilerMode::Optimised] {
                let (p, _) = compile(&app.build_ic(), mode).unwrap_or_else(|e| panic!("{}: {e}", ex.title));
                eprintln!("{} ({mode:?}): {} instructions, data {}", ex.title, instructions(&p), p.data_used);
                assert!(instructions(&p) <= 1016 && p.data_used <= 2048, "{}", ex.title);
            }
            if let Some(file) = ex.file.map(|f| f.name) {
                check_example(file, &app);
            }
            let _ = std::fs::remove_dir_all(cfg);
        }
    }

    /// File ▸ Examples opens an untitled, unsaved document (Save asks where to put it).
    #[test]
    fn opening_an_example_gives_an_untitled_unsaved_document() {
        let (mut app, cfg) = test_app("open-example");
        app.project_path = Some("/somewhere/else.adauproj".into());
        app.perform(DocAction::Example(0));
        assert!(app.project_path.is_none());
        assert!(app.is_dirty());
        assert_eq!(app.doc_name(), "Untitled");
        assert!(app.nodes.iter().any(|n| n.xover.is_some()));
        assert!(app.status.contains(EXAMPLES[0].title), "{}", app.status);
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// Runs `p` in the simulator for `n` samples with `x(t)` (t in samples) on ADC0 and ADC1 and the
    /// pot (aux ADC 0) at `pot`; the RMS of every DSP output over the last quarter.
    fn rms(
        p: &sigma100::compile::CompiledProgram,
        pot: f64,
        n: usize,
        x: impl Fn(usize) -> f64,
    ) -> [f64; 12] {
        let mut s = sigma100::sim::Sim::new(p);
        s.aux_adc[0] = sigma100::sim::word(pot);
        let mut acc = [0f64; 12];
        let from = n - n / 4;
        for t in 0..n {
            s.inputs = vec![sigma100::sim::word(x(t)); 2];
            s.step();
            if t >= from {
                for (a, &d) in acc.iter_mut().zip(&s.digout) {
                    let v = d as f64 / f64::from(1u32 << 23);
                    *a += v * v;
                }
            }
        }
        acc.map(|a| (a / (n - from) as f64).sqrt())
    }

    fn tone(hz: f64, amp: f64) -> impl Fn(usize) -> f64 {
        move |t| amp * (std::f64::consts::TAU * hz * t as f64 / sigma100::filter::FS_DEFAULT).sin()
    }

    /// The crossover splits at 2.5 kHz: the woofers (DAC0/1) pass 200 Hz and not 10 kHz, the
    /// tweeters (DAC2/3) the reverse.
    #[test]
    fn active_crossover_splits_the_bands() {
        let (mut app, cfg) = test_app("xo-functional");
        active_crossover_2way(&mut app);
        let p = app.compile_program().unwrap();
        let low = rms(&p, 0.0, 4800, tone(200.0, 0.25));
        let high = rms(&p, 0.0, 4800, tone(10_000.0, 0.25));
        for ch in 0..2 {
            let (woofer, tweeter) = (8 + ch, 10 + ch);
            assert!(low[woofer] > 0.1 && low[woofer] > 30.0 * high[woofer], "woofer {ch}: {low:?} {high:?}");
            assert!(
                high[tweeter] > 0.07 && high[tweeter] > 30.0 * low[tweeter],
                "tweeter {ch}: {low:?} {high:?}"
            );
        }
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// The 3-way speaker is native blocks only (Compatible lowers them to SigmaStudio cells), and
    /// each way carries its band: 80 Hz on the woofers (DAC0/1), 1 kHz on the mids (DAC2/3), 10 kHz
    /// on the tweeters (DIG0/1), in both compiler modes.
    #[test]
    fn three_way_speaker_splits_the_bands() {
        let (mut app, cfg) = test_app("3way-functional");
        active_speaker_3way(&mut app);
        for n in &app.nodes {
            match &n.kind {
                Kind::In { .. } | Kind::Out { .. } => {}
                Kind::Cell(c) => assert!(sigma100::native::is_native(c) && n.native.is_some(), "{c}"),
                _ => panic!("{}: not a native block", n.title()),
            }
        }
        check_example("active_speaker_3way.adauproj", &app);
        for mode in [CompilerMode::Compatible, CompilerMode::Optimised] {
            let ic = app.build_ic_in(mode);
            let (p, _) = sigma100::optimise::compile(&ic, mode).unwrap();
            let [low, mid, high] = [80.0, 1000.0, 10_000.0].map(|hz| rms(&p, 0.0, 4800, tone(hz, 0.1)));
            for (way, outs, own, others) in [
                ("woofer", [8, 9], &low, [&mid, &high]),
                ("mid", [10, 11], &mid, [&low, &high]),
                ("tweeter", [0, 1], &high, [&low, &mid]),
            ] {
                for o in outs {
                    assert!(own[o] > 0.04, "{mode:?} {way} {o}: {}", own[o]);
                    for other in others {
                        assert!(own[o] > 10.0 * other[o], "{mode:?} {way} {o}: {} vs {}", own[o], other[o]);
                    }
                }
            }
        }
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// 2.1: the sub (DAC2) passes 40 Hz but not 1 kHz and follows the pot; the mains (DAC0/1) the
    /// reverse of the band split.
    #[test]
    fn sub_follows_the_band_split_and_the_pot() {
        let (mut app, cfg) = test_app("21-functional");
        system_2_1_sub_pot(&mut app);
        let p = app.compile_program().unwrap();
        const N: usize = 24_000; // 0.5 s: the clickless sub gain settles from 0
        let bass = rms(&p, 1.0, N, tone(40.0, 0.25));
        let mid = rms(&p, 1.0, N, tone(1000.0, 0.25));
        assert!(bass[10] > 0.1 && bass[10] > 100.0 * mid[10], "sub: {bass:?} {mid:?}");
        assert!(mid[8] > 0.15 && mid[8] > 5.0 * bass[8], "main L: {bass:?} {mid:?}");
        assert!(mid[9] > 0.15 && mid[9] > 5.0 * bass[9], "main R: {bass:?} {mid:?}");
        let quarter = rms(&p, 0.25, N, tone(40.0, 0.25));
        let ratio = bass[10] / quarter[10];
        assert!((3.5..4.5).contains(&ratio), "the pot sets the sub gain linearly: {ratio}");
        assert!(rms(&p, 0.0, N, tone(40.0, 0.25))[10] < 1e-3, "pot at 0 = sub off");
        assert_eq!(quarter[8], bass[8], "the pot leaves the mains alone");
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// The bass (+4 dB) and treble (+2 dB) shelves lift the ends of the band against flat shelves;
    /// the pot scales the output.
    #[test]
    fn tone_shelves_change_the_response() {
        let (mut app, cfg) = test_app("tone-functional");
        tone_control_volume_pot(&mut app);
        let shipped = app.compile_program().unwrap();
        for n in app.nodes.iter_mut().filter(|n| n.eq.is_some()) {
            let mut d = n.eq.clone().unwrap();
            d.bands[0].gain_db = 0.0;
            App::write_eq_params(&mut n.params, &d);
            n.eq = Some(d);
        }
        let flat = app.compile_program().unwrap();
        assert_eq!(shipped.program, flat.program, "the shelves are parameters only");
        const N: usize = 9600;
        let db = |a: f64, b: f64| 20.0 * (a / b).log10();
        let bass = db(rms(&shipped, 1.0, N, tone(40.0, 0.1))[8], rms(&flat, 1.0, N, tone(40.0, 0.1))[8]);
        let treble =
            db(rms(&shipped, 1.0, N, tone(16_000.0, 0.1))[9], rms(&flat, 1.0, N, tone(16_000.0, 0.1))[9]);
        assert!((3.5..4.5).contains(&bass), "bass shelf: {bass} dB");
        assert!((1.5..2.5).contains(&treble), "treble shelf: {treble} dB");
        let full = rms(&shipped, 1.0, N, tone(1000.0, 0.1))[8];
        let half = rms(&shipped, 0.5, N, tone(1000.0, 0.1))[8];
        assert!((-6.5..-5.5).contains(&db(half, full)), "volume pot: {} dB", db(half, full));
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// Each generator setting reaches all four DACs, not silent and not the same signal; the sine is
    /// 1 kHz.
    #[test]
    fn generator_plays_every_signal() {
        let (mut app, cfg) = test_app("gen-functional");
        test_signal_generator(&mut app);
        let mux = app.nodes.iter().position(|n| n.index_mux().is_some()).unwrap();
        let mut seen: Vec<Vec<i64>> = Vec::new();
        for k in 0..3u16 {
            app.set_mux_selector(
                mux,
                Selector { mode: SelectorMode::Panel, active: k, ..Default::default() },
            );
            let p = app.compile_program().unwrap();
            let mut s = sigma100::sim::Sim::new(&p);
            let mut out = Vec::new();
            for t in 0..9600 {
                s.step();
                if t >= 4800 {
                    assert!(s.digout[8..12].iter().all(|&d| d == s.digout[8]), "the same on all DACs");
                    out.push(s.digout[8]);
                }
            }
            let rms = (out.iter().map(|&d| (d as f64 / f64::from(1u32 << 23)).powi(2)).sum::<f64>()
                / out.len() as f64)
                .sqrt();
            assert!(rms > 1e-3 && rms < 0.15, "input {k}: rms {rms}");
            if k == 0 {
                let crossings = out.windows(2).filter(|w| (w[0] < 0) != (w[1] < 0)).count();
                assert!((195..=205).contains(&crossings), "1 kHz over 0.1 s: {crossings} crossings");
            }
            assert!(!seen.contains(&out), "input {k} plays something new");
            seen.push(out);
        }
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// The compiler choice is saved with the project and restored (default and older files: Optimised).
    #[test]
    fn compiler_setting_round_trips() {
        let (mut app, cfg) = test_app("compiler-setting");
        gpio_source_select(&mut app);
        assert_eq!(app.compiler, sigma100::optimise::CompilerMode::Optimised);
        let bytes = app.to_doc().to_bytes();
        let (mut back, _) = test_app("compiler-setting-load");
        back.apply_doc(project::ProjectFile::from_bytes(&bytes).unwrap());
        assert_eq!(back.compiler, sigma100::optimise::CompilerMode::Optimised);
        let ours = back.compile_program().unwrap();
        let compatible = sigma100::optimise::compile(
            &back.build_ic_in(CompilerMode::Compatible),
            CompilerMode::Compatible,
        )
        .unwrap()
        .0;
        assert_ne!(ours.program, compatible.program, "the Optimised program is used");
        let _ = std::fs::remove_dir_all(cfg);
    }
}
