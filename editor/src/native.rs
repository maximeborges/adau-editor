//! Native blocks in the editor (engine side: `sigma100::native`, docs/internals/NATIVE.md).
//!
//! A native block is a `Kind::Cell("Native.<Name>")` node whose typed settings sit in
//! [`Node::native`]. Its pins come from the generator, its panel is generic (the block's structural
//! settings and tunable controls), and `build_ic` hands the settings to `Ic::add_native`. A block
//! this build doesn't know (a file from a newer version) loads as an unsupported placeholder: its
//! settings are kept verbatim in [`Node::native_raw`] and saved back unchanged, its pins follow the
//! wires saved with it, and compiling reports it on the node.

use super::*;
use crate::properties::{band_grid, response_plot, PlotHandle};
use sigma100::filter::Ways;
use sigma100::native::eq::{BandType, Width};
use sigma100::native::first_order::FirstOrderType;
use sigma100::native::{self as nat, NativeBlock, SettingKind};

/// Most pins a placeholder takes from its saved wires (a corrupt file can name any pin number).
const PLACEHOLDER_MAX_PINS: usize = 64;

/// A native block's canvas title: its registry name, except a first-order block set to the DC
/// blocker, which is that preset.
pub(crate) fn native_title(b: &NativeBlock) -> String {
    match b {
        NativeBlock::FirstOrder(f) if f.kind == nat::first_order::FirstOrderType::DcBlock => {
            "DC blocker".to_string()
        }
        NativeBlock::Mixer(m) => crate::native_mixer::mixer_title(m).to_string(),
        _ => nat::info(b.class()).map_or_else(|| b.class().to_string(), |i| i.name.to_string()),
    }
}

/// Convert a node saved as one of the native blocks merged into `Native.Gain`
/// (`Native.Volume`, `Native.Mute`, `Native.Polarity`; `sigma100::native::gain::Legacy`): its
/// class becomes `Native.Gain` and its settings the equivalent gain's, which compiles to the same
/// output. This build no longer reads those settings as a native block, so they arrive verbatim
/// (`NativeDoc::Unknown`). Settings that aren't the old block's load as its defaults, as a class
/// mismatch always has; settings that can't be read are left alone (the node stays an unknown
/// block, saved back unchanged).
pub(crate) fn migrate_merged_block(class: &mut String, doc: &mut Option<project::NativeDoc>) {
    use nat::gain::Legacy;
    // The mixing blocks merged into `Native.Mixer` convert the same way.
    crate::native_mixer::migrate_mixing_block(class, doc);
    if !nat::gain::LEGACY_CLASSES.contains(&class.as_str()) {
        return;
    }
    let legacy = match doc {
        Some(project::NativeDoc::Unknown(raw)) => {
            match rmp_serde::to_vec_named(raw).ok().and_then(|b| rmp_serde::from_slice::<Legacy>(&b).ok()) {
                Some(l) if l.class() == class => Some(l),
                Some(_) => Legacy::default_for(class),
                None => None,
            }
        }
        _ => Legacy::default_for(class),
    };
    if let Some(l) = legacy {
        *class = nat::gain::CLASS.to_string();
        *doc = Some(project::NativeDoc::Known(NativeBlock::Gain(l.into_gain())));
    }
}

impl Node {
    /// A native-class node without settings this build can use (made by a newer version).
    pub(crate) fn is_native_placeholder(&self) -> bool {
        matches!(&self.kind, Kind::Cell(c) if nat::is_native(c)) && self.native.is_none()
    }

    /// Take a native block's stored settings (see `project::NativeDoc`). Settings on a node that
    /// isn't native are dropped; a registered class without usable settings (none, or another
    /// block's) starts from its defaults; unreadable settings are kept verbatim (a placeholder).
    pub(crate) fn load_native(&mut self, doc: Option<project::NativeDoc>) {
        self.native = None;
        self.native_raw = None;
        let Kind::Cell(class) = &self.kind else { return };
        if !nat::is_native(class) {
            return;
        }
        match doc {
            Some(project::NativeDoc::Known(mut b)) if b.class() == class => {
                b.generator_mut().sanitize();
                self.native = Some(b);
            }
            Some(project::NativeDoc::Unknown(raw)) => self.native_raw = Some(raw),
            _ => self.native = NativeBlock::default_for(class, 1),
        }
        self.refresh_native();
    }

    /// Re-derive a native node's pins and parameters from its settings (no-op for other nodes).
    /// `params` mirror the generator's coefficient values, so the saved file and the raw view show
    /// what compiles; the engine itself reads the settings. A placeholder starts with no pins
    /// ([`fit_placeholder_pins`] gives it its wires' pins).
    pub(crate) fn refresh_native(&mut self) {
        let Kind::Cell(class) = &self.kind else { return };
        if !nat::is_native(class) {
            return;
        }
        self.repeat = 0;
        match &self.native {
            Some(b) => {
                let (ins, outs) = b.generator().pins();
                (self.ins, self.outs) = (ins.len(), outs.len());
                self.params = b.generator().coeff_values();
            }
            None => (self.ins, self.outs) = (0, 0),
        }
    }

    /// The base names of the coefficients this native block declares with its actual settings
    /// (`compile::coeff_names`), in parameter order: `gain` or `gain_ch1..N`.
    pub(crate) fn native_coeff_names(&self) -> Vec<String> {
        let Some(b) = &self.native else { return Vec::new() };
        let cell = sigma100::schematic::CellInstance {
            cell_type: b.class().to_string(),
            native: Some(b.clone()),
            ..Default::default()
        };
        compile::coeff_names(&cell).unwrap_or_default()
    }
}

/// Give each unsupported placeholder among `nodes` the pins its saved `wires` use (growing only,
/// so pasting next to an existing placeholder never takes pins away), so those wires survive a
/// load / save round trip.
pub(crate) fn fit_placeholder_pins(
    nodes: &mut [Node],
    index: &std::collections::HashMap<u32, usize>,
    wires: &[project::WireDoc],
) {
    for w in wires {
        for (end, input) in [(&w.from, false), (&w.to, true)] {
            let Some(n) = index.get(&end.node).and_then(|&i| nodes.get_mut(i)) else { continue };
            if !n.is_native_placeholder() || end.pin as usize >= PLACEHOLDER_MAX_PINS {
                continue;
            }
            let count = if input { &mut n.ins } else { &mut n.outs };
            *count = (*count).max(end.pin as usize + 1);
        }
    }
}

impl App {
    /// Set structural setting `k` of native node `i` (a program change: Live re-downloads). Pins
    /// are re-derived; channels keep their pin indices (inputs, then outputs, by channel), so only
    /// wires on removed pins go.
    pub(crate) fn set_native_setting(&mut self, i: usize, k: usize, value: u32) {
        // The mixer's pins move with its settings: its wires follow them (`set_native_mixer`).
        if let Some(NativeBlock::Mixer(m)) = self.nodes.get(i).and_then(|n| n.native.as_ref()) {
            let mut m = m.clone();
            if nat::NativeGen::set_setting(&mut m, k, value) {
                self.set_native_mixer(i, m);
            }
            return;
        }
        let Some(b) = self.nodes.get_mut(i).and_then(|n| n.native.as_mut()) else { return };
        if !b.generator_mut().set_setting(k, value) {
            return;
        }
        self.nodes[i].refresh_native();
        let (ins, outs) = (self.nodes[i].ins, self.nodes[i].outs);
        self.wires.retain(|w| !((w.to.0 == i && w.to.1 >= ins) || (w.from.0 == i && w.from.1 >= outs)));
        self.sel_wires.clear();
    }

    /// Set tunable control `k` of native node `i`: only parameter words change, so Live tuning
    /// writes them (safeload) without a re-download.
    pub(crate) fn set_native_control(&mut self, i: usize, k: usize, value: f64) {
        let Some(b) = self.nodes.get_mut(i).and_then(|n| n.native.as_mut()) else { return };
        if b.generator_mut().set_control(k, value) {
            self.nodes[i].refresh_native();
        }
    }

    /// Replace native node `i`'s settings with `block` after a tunable edit (same pins, so its
    /// wires stay): parameter words only.
    pub(crate) fn set_native_block(&mut self, i: usize, block: NativeBlock) {
        let Some(n) = self.nodes.get_mut(i) else { return };
        if n.native.as_ref().is_some_and(|b| b.class() == block.class()) {
            n.native = Some(block);
            n.refresh_native();
        }
    }

    /// For blocks using multipurpose pins, whether the hardware configuration sets each pin to what
    /// the block needs (a GPIO output stays silent otherwise).
    fn native_pin_hint(&self, ui: &mut egui::Ui, block: &NativeBlock) {
        use sigma100::hardware::MpFunction;
        let (pins, output): (Vec<u8>, bool) = match block {
            NativeBlock::GpioOut(g) => (vec![g.pin], true),
            NativeBlock::SignalDetect(d) => (d.gpio.into_iter().collect(), true),
            NativeBlock::GpioIn(g) => (g.pins.clone(), false),
            _ => return,
        };
        for pin in pins {
            let func = self.hw.mp_pin(pin as usize).map(|c| c.func);
            let ok = match func {
                Some(MpFunction::GpioOutput) => output,
                Some(MpFunction::GpioInput | MpFunction::GpioInputDebounced) => !output,
                _ => false,
            };
            let want = if output { "a GPIO output" } else { "a GPIO input" };
            if ok {
                ui.label(
                    egui::RichText::new(format!("MP{pin} is {want} in the hardware settings."))
                        .weak()
                        .small(),
                );
            } else {
                let now = func
                    .map(|f| crate::hardware_panel::mp_func_label_pin(pin as usize, f))
                    .unwrap_or_default();
                ui.label(
                    egui::RichText::new(format!(
                        "⚠ MP{pin} is set to {now} in the hardware settings: set it to {want} \
                         (Hardware ▸ multipurpose pins), or this block won't reach the pin."
                    ))
                    .color(Color32::from_rgb(235, 175, 60)),
                );
            }
        }
    }

    /// A native EQ's band editor: the response plot with one draggable point per band, then one
    /// column per band (type, frequency, boost, width, gain, bypass), as for SigmaStudio's EQ
    /// cells. Every edit is a tunable (parameter words only).
    fn native_eq_editor(&mut self, ui: &mut egui::Ui, i: usize) {
        let Some(NativeBlock::Eq(eq)) = self.nodes[i].native.clone() else { return };
        let id = self.nodes[i].id;
        let fs = sigma100::filter::FS_DEFAULT;
        let bq: Vec<_> = eq.bands.iter().map(|b| b.biquad(fs)).collect();
        let handles: Vec<PlotHandle> = eq
            .bands
            .iter()
            .map(|b| PlotHandle {
                freq_hz: b.freq_hz,
                gain_db: b.gain_db,
                uses_gain: b.kind.uses_boost(),
                bypass: b.bypass,
            })
            .collect();
        let mut edited = eq.clone();
        for (bi, f, g) in
            response_plot(ui, ("native_eq_handle", id), &handles, &|bi, f| bq[bi].response_db(f, fs), &|f| {
                bq.iter().map(|b| b.response_db(f, fs)).sum()
            })
        {
            edited.bands[bi].freq_hz = f;
            edited.bands[bi].gain_db = g;
        }
        ui.add_space(4.0);
        let nb = edited.bands.len();
        band_grid(
            ui,
            "native_eq",
            id,
            &mut edited.bands,
            false,
            |bi| if nb > 1 { format!("Band {}", bi + 1) } else { "Filter".to_string() },
            |b| &mut b.bypass,
            native_band_controls,
        );
        if edited != eq {
            self.set_native_block(i, NativeBlock::Eq(edited));
        }
    }

    /// A native crossover's designer: the SigmaStudio crossover cells' editor (response plot with
    /// draggable corners, per edge type and corner, per band gain, LOW / 3-way HIGH invert, Link
    /// Enable), run on the block's design. An edge type change of another section shape rebuilds
    /// the program; everything else writes parameters.
    fn native_crossover_editor(&mut self, ui: &mut egui::Ui, i: usize) {
        let Some(NativeBlock::Crossover(x)) = self.nodes[i].native.clone() else { return };
        let design = CrossoverDesign { xo: x.design(), link_low: x.link_low, link_high: x.link_high };
        // The editor works on the node's own `xover` (unused by a native node): lend it the design.
        let lent = self.nodes[i].xover.replace(design.clone());
        self.crossover_editor(ui, i);
        let edited = std::mem::replace(&mut self.nodes[i].xover, lent).unwrap_or(design.clone());
        if edited != design {
            let d = edited.xo;
            let mut y = x.clone();
            (y.low, y.mid_low, y.mid_high, y.high) = (d.low, d.mid_low, d.mid_high, d.high);
            (y.low_gain_db, y.mid_gain_db, y.high_gain_db) = (d.low_gain_db, d.mid_gain_db, d.high_gain_db);
            y.invert_low = d.low_invert;
            if x.ways == Ways::Three {
                y.invert_high = d.high_invert;
            }
            (y.link_low, y.link_high) = (edited.link_low, edited.link_high);
            self.set_native_block(i, NativeBlock::Crossover(y));
        }
    }

    /// A first-order block's response with its corner as a draggable point (gain too for a
    /// shelf). The type and the sliders are the generic settings and controls.
    fn native_first_order_plot(&mut self, ui: &mut egui::Ui, i: usize) {
        let Some(NativeBlock::FirstOrder(f)) = self.nodes[i].native.clone() else { return };
        let fs = sigma100::filter::FS_DEFAULT;
        let bq = f.biquad(fs);
        let shelf = matches!(f.kind, FirstOrderType::LowShelf | FirstOrderType::HighShelf);
        let handle = PlotHandle { freq_hz: f.freq_hz, gain_db: f.gain_db, uses_gain: shelf, bypass: false };
        let edits = response_plot(
            ui,
            ("native_fo_handle", self.nodes[i].id),
            &[handle],
            &|_, x| bq.response_db(x, fs),
            &|x| bq.response_db(x, fs),
        );
        if let Some(&(_, hz, db)) = edits.last() {
            let mut edited = f.clone();
            edited.freq_hz = hz;
            edited.gain_db = db;
            self.set_native_block(i, NativeBlock::FirstOrder(edited));
        }
        ui.add_space(4.0);
    }

    /// A native compressor's curve editor, as SigmaStudio's compressor cells have it: Standard
    /// (threshold, ratio, gate, gate ratio) or Breakpoints (free-form, draggable on the plot and
    /// listed), a Hard / Soft knee, and the transfer-curve plot. Every edit rewrites the gain table:
    /// parameter words only. Switching to Breakpoints starts from the current curve's points;
    /// back to Standard returns to the threshold / ratio / gate settings, which are kept.
    fn native_compressor_curve(&mut self, ui: &mut egui::Ui, i: usize) {
        let Some(NativeBlock::Compressor(x)) = self.nodes[i].native.clone() else { return };
        let id = self.nodes[i].id;
        let family = x.curve_family();
        let mut y = x.clone();
        ui.label(egui::RichText::new("Gain curve").strong()).on_hover_text(
            "Output level vs input level, as SigmaStudio's curve editor. The detected level is looked up \
             on this curve; the gain applied is (output − input).",
        );
        let mut bp = x.uses_breakpoints();
        ui.horizontal(|ui| {
            ui.label("Mode");
            ui.selectable_value(&mut bp, false, "Standard")
                .on_hover_text("Threshold / ratio above it, gate / expansion ratio below it.");
            ui.selectable_value(&mut bp, true, "Breakpoints").on_hover_text(
                "Draw the curve point by point (drag the points on the plot or edit the list).",
            );
        });
        if bp != x.uses_breakpoints() {
            y.breakpoints = if bp { x.curve().points } else { Vec::new() };
        }
        let value =
            |ui: &mut egui::Ui, v: &mut f64, range: std::ops::RangeInclusive<f64>, fix: (&str, &str)| {
                let d = egui::DragValue::new(v).update_while_editing(false).range(range).speed(0.2);
                ui.add(d.prefix(fix.0).suffix(fix.1));
            };
        egui::Grid::new(("native_curve", id)).num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
            if !bp {
                ui.label("Threshold").on_hover_text("Level above which the gain is reduced.");
                value(ui, &mut y.threshold_db, -89.0..=5.0, ("", " dB"));
                ui.end_row();
                ui.label("Ratio").on_hover_text("Compression above the threshold (N:1); 100:1 is a limiter.");
                value(ui, &mut y.ratio, 1.0..=100.0, ("", " : 1"));
                ui.end_row();
                ui.label("Gate").on_hover_text("Level below which the signal is expanded; -90 dB = off.");
                let top = y.threshold_db.min(5.0);
                value(ui, &mut y.gate_db, -90.0..=top, ("", " dB"));
                ui.end_row();
                ui.label("Gate ratio")
                    .on_hover_text("Expansion below the gate (1:N): 1 = none, 10 or more ≈ a gate.");
                value(ui, &mut y.gate_ratio, 1.0..=100.0, ("1 : ", ""));
                ui.end_row();
            }
            ui.label("Knee").on_hover_text(
                "Soft rounds every corner over 75 % of its segments, hard over 1 %, as SigmaStudio.",
            );
            ui.horizontal(|ui| {
                ui.radio_value(&mut y.soft_knee, false, "Hard");
                ui.radio_value(&mut y.soft_knee, true, "Soft");
            });
            ui.end_row();
        });
        if ui.small_button("Reset 1:1").on_hover_text("No gain change: ratio 1:1, no gate.").clicked() {
            (y.ratio, y.gate_ratio, y.gate_db) = (1.0, 1.0, -90.0);
            y.breakpoints.clear();
        }
        let mut curve = y.curve();
        if crate::properties::curve_plot_editor(ui, id, &mut curve, family, bp) && bp {
            y.breakpoints = curve.points;
        }
        if y != x {
            self.set_native_block(i, NativeBlock::Compressor(y));
        }
        ui.add_space(4.0);
    }

    /// A native delay's line length and delays in ms, metres or samples, as the SigmaStudio delay
    /// cells' panel shows them (double-click a label to switch the unit, a preference shared with
    /// those cells), each with what it is in samples. Max delay is structural (a re-download when
    /// Live); the delays are parameter words.
    fn native_delay_editor(&mut self, ui: &mut egui::Ui, i: usize) {
        use crate::properties::{delay_alt_label, delay_unit_label};
        let Some(NativeBlock::Delay(d)) = self.nodes[i].native.clone() else { return };
        let id = self.nodes[i].id;
        let unit = self.delay_unit;
        let mut next_unit = unit;
        let longest = nat::delay::Delay::longest_line(d.channels);
        let mut new_max = None;
        let mut new_delays = Vec::new();
        egui::Grid::new(("native_delay", id)).num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
            if delay_unit_label(ui, "Max delay", unit).double_clicked() {
                next_unit = unit.next();
            }
            ui.horizontal(|ui| {
                let (r, n) = native_delay_field(ui, d.max_delay, 1, longest, unit);
                r.on_hover_text(format!(
                    "The longest delay (SigmaStudio's \"max delay\"): each channel reserves this many \
                     words of data RAM, plus one; at {} channel(s) at most {longest} samples fit in the \
                     2048 words. Changes the program (a full download when Live).",
                    d.channels
                ));
                delay_alt_label(ui, f64::from(n), unit);
                if n != d.max_delay {
                    new_max = Some(n);
                }
            });
            ui.end_row();
            for (k, c) in nat::NativeGen::controls(&d).iter().enumerate() {
                let cur = nat::NativeGen::control_value(&d, k).unwrap_or(0.0) as u32;
                if delay_unit_label(ui, &c.label, unit).double_clicked() {
                    next_unit = unit.next();
                }
                ui.horizontal(|ui| {
                    let (r, n) = native_delay_field(ui, cur, 0, d.max_delay, unit);
                    r.on_hover_text("Live-tunable: only a parameter word changes.");
                    delay_alt_label(ui, f64::from(n), unit);
                    if n != cur {
                        new_delays.push((k, n));
                    }
                });
                ui.end_row();
            }
        });
        let words = u32::from(d.channels) * (d.max_delay + 1);
        ui.label(
            egui::RichText::new(format!(
                "Reserves {words} of the {} words of data RAM.",
                sigma100::asm::DATA_RAM_SIZE
            ))
            .weak()
            .small(),
        );
        if next_unit != unit {
            self.set_delay_unit(next_unit);
        }
        for (k, n) in new_delays {
            self.set_native_control(i, k, f64::from(n));
        }
        if let Some(n) = new_max {
            self.set_native_setting(i, 1, n);
        }
        ui.add_space(4.0);
    }

    /// Why native node `i` can't be used, for its "!" badge and panel (`None` when it can).
    pub(crate) fn native_note(&self, i: usize) -> Option<String> {
        let n = self.nodes.get(i)?;
        if !n.is_native_placeholder() {
            return None;
        }
        let Kind::Cell(class) = &n.kind else { return None };
        Some(format!(
            "{class} is a native block this version of adau-editor can't read (saved by a newer \
             version?). It can't be compiled here; its settings are kept unchanged when you save."
        ))
    }

    /// The Properties panel of native node `i`: what it is, its structural settings, its controls,
    /// how the compiler mode builds it, and the coefficients it declares.
    pub(crate) fn native_props(&mut self, ui: &mut egui::Ui, i: usize) {
        if let Some(note) = self.native_note(i) {
            ui.label(egui::RichText::new(format!("⚠ {note}")).color(Color32::from_rgb(235, 175, 60)));
            return;
        }
        let Some(block) = self.nodes[i].native.clone() else { return };
        let g = block.generator();
        if let Some(info) = nat::info(g.class()) {
            ui.label(egui::RichText::new(info.description).weak());
            ui.add_space(4.0);
        }
        self.native_pin_hint(ui, &block);
        let id = self.nodes[i].id;
        // Settings: structural ones (rebuilding the program) and on / off switches (mute, invert:
        // parameter words only).
        // The mixer edits its settings in its matrix.
        let settings = if matches!(block, NativeBlock::Mixer(_)) { Vec::new() } else { g.settings() };
        for (k, s) in settings.iter().enumerate() {
            let Some(cur) = g.setting_value(k) else { continue };
            // The crossover designer has its own LOW (and 3-way HIGH) Invert boxes, the compressor's
            // curve editor its knee.
            if let NativeBlock::Crossover(x) = &block {
                let designer =
                    (s.label == "Low Invert") || (s.label == "High Invert" && x.ways == Ways::Three);
                if designer {
                    continue;
                }
            }
            if matches!(block, NativeBlock::Compressor(_)) && s.label == "Soft knee" {
                continue;
            }
            // A delay's line length is edited with its delays, in the chosen unit.
            if matches!(block, NativeBlock::Delay(_)) && k == 1 {
                continue;
            }
            let mut v = cur;
            ui.horizontal(|ui| {
                let resp = match &s.kind {
                    SettingKind::Flag => {
                        let mut on = cur != 0;
                        let r = ui.checkbox(&mut on, &s.label);
                        v = on as u32;
                        r
                    }
                    // Long ranges (a delay line's length) as a number field.
                    SettingKind::Count { min, max } if max - min > 32 => {
                        ui.label(&s.label);
                        ui.add(egui::DragValue::new(&mut v).range(*min..=*max).update_while_editing(false))
                    }
                    SettingKind::Count { min, max } => {
                        ui.label(&s.label);
                        egui::ComboBox::from_id_salt(("native_setting", id, k))
                            .selected_text(cur.to_string())
                            .show_ui(ui, |ui| {
                                for n in *min..=*max {
                                    ui.selectable_value(&mut v, n, n.to_string());
                                }
                            })
                            .response
                    }
                    SettingKind::Choice(options) => {
                        ui.label(&s.label);
                        egui::ComboBox::from_id_salt(("native_setting", id, k))
                            .selected_text(options.get(cur as usize).map_or("?", String::as_str))
                            .show_ui(ui, |ui| {
                                for (n, o) in options.iter().enumerate() {
                                    ui.selectable_value(&mut v, n as u32, o);
                                }
                            })
                            .response
                    }
                };
                let how = if s.structural {
                    "Changes the program (a full download when Live)."
                } else {
                    "Live-tunable: only parameter words change."
                };
                resp.on_hover_text(format!("{}\n{how}", s.help));
            });
            if v != cur {
                self.set_native_setting(i, k, v);
                // The panel follows the new settings next frame.
                return;
            }
        }
        ui.separator();
        // Response editors: the EQ's bands (plot + band columns), a first-order block's curve.
        let skip = match &block {
            NativeBlock::Eq(eq) => {
                self.native_eq_editor(ui, i);
                // The band sliders are the band columns.
                4 * eq.bands.len()
            }
            // A DC blocker's sub-hertz cutoff is off the plot: its slider is enough.
            NativeBlock::FirstOrder(f) if f.kind != FirstOrderType::DcBlock => {
                self.native_first_order_plot(ui, i);
                0
            }
            // Corners, edge types, gains, LOW / 3-way HIGH polarity and the links: the
            // SigmaStudio crossover designer, so no slider.
            NativeBlock::Crossover(_) => {
                self.native_crossover_editor(ui, i);
                usize::MAX
            }
            // Threshold, Ratio, Gate and Gate ratio: the curve editor. The time constants (and post
            // gain) stay sliders.
            NativeBlock::Compressor(_) => {
                self.native_compressor_curve(ui, i);
                4
            }
            // Max delay and the delays, in ms / m / samples.
            NativeBlock::Delay(_) => {
                self.native_delay_editor(ui, i);
                usize::MAX
            }
            // Gains, selections, positions and ramps are in the matrix.
            NativeBlock::Mixer(_) => {
                self.mixer_matrix(ui, i);
                usize::MAX
            }
            _ => 0,
        };
        // Tunable controls (parameter words only: live-tunable).
        for (k, c) in g.controls().iter().enumerate().skip(skip) {
            let Some(cur) = g.control_value(k) else { continue };
            let mut v = cur;
            ui.horizontal(|ui| {
                ui.label(&c.label);
                let unit = c.unit.map(|u| format!(" {u}")).unwrap_or_default();
                ui.add(
                    egui::Slider::new(&mut v, c.min..=c.max)
                        .update_while_editing(false)
                        .clamping(egui::SliderClamping::Never)
                        .suffix(unit),
                )
                .on_hover_text(format!(
                    "{} … {} (the coefficient holds {} … {})",
                    c.min, c.max, c.hard_min, c.hard_max
                ));
            });
            let v = if v.is_finite() { v.clamp(c.hard_min, c.hard_max) } else { cur };
            if v != cur {
                self.set_native_control(i, k, v);
            }
        }
        ui.add_space(4.0);
        // MCU code depends on parameter names and addresses: say which ones this mode produces.
        let r = g.reference();
        let mut classes: Vec<(&str, usize)> = Vec::new();
        for c in &r.ic.cells {
            match classes.iter_mut().find(|(n, _)| *n == c.cell_type) {
                Some((_, count)) => *count += 1,
                None => classes.push((&c.cell_type, 1)),
            }
        }
        let cells: Vec<String> = classes.iter().map(|(c, n)| format!("{n} × {}", cell_title(c))).collect();
        let note = match self.compiler {
            CompilerMode::Compatible => format!(
                "Compatible compiler: built as SigmaStudio cells ({}), so its parameter names and \
                 addresses are SigmaStudio's. Switch to Optimised (Tools › Compiler) to build it from \
                 its own, leaner code.",
                cells.join(", ")
            ),
            CompilerMode::Optimised => format!(
                "Optimised compiler: built from its own code. In Compatible mode it is built as \
                 SigmaStudio cells ({}), with SigmaStudio's parameter names and addresses: an MCU \
                 must use the map of the mode it was built against.",
                cells.join(", ")
            ),
        };
        ui.label(egui::RichText::new(note).weak().small());
        egui::CollapsingHeader::new("Advanced (coefficients)").id_salt(("native_coeffs", id)).show(
            ui,
            |ui| {
                let names = self.nodes[i].native_coeff_names();
                for (name, v) in names.iter().zip(&self.nodes[i].params) {
                    ui.label(egui::RichText::new(format!("{name}: {v:.6}")).monospace().small().weak())
                        .on_hover_text("Computed from the controls above");
                }
            },
        );
    }
}

/// The band type menu of the native EQ: response shapes, each with the designs it offers (picked
/// with a second "Algorithm" menu when there are several). Every `BandType` appears exactly once.
const BAND_MENU: &[(&str, &[(&str, BandType)])] = &[
    ("Parametric", &[("", BandType::Peaking)]),
    ("Low Shelf", &[("2nd order", BandType::LowShelf), ("1st order", BandType::LowShelfFirst)]),
    ("High Shelf", &[("2nd order", BandType::HighShelf), ("1st order", BandType::HighShelfFirst)]),
    (
        "Low Pass",
        &[
            ("General (Q)", BandType::LowPass),
            ("Butterworth", BandType::ButterworthLowPass),
            ("Bessel", BandType::BesselLowPass),
            ("1st order", BandType::LowPassFirst),
        ],
    ),
    (
        "High Pass",
        &[
            ("General (Q)", BandType::HighPass),
            ("Butterworth", BandType::ButterworthHighPass),
            ("Bessel", BandType::BesselHighPass),
            ("1st order", BandType::HighPassFirst),
        ],
    ),
    ("Band Pass", &[("", BandType::Bandpass)]),
    ("Band Stop", &[("", BandType::BandStop)]),
    ("Peaking (band-pass)", &[("", BandType::PeakingBandPass)]),
    ("Notch", &[("", BandType::Notch)]),
    ("All Pass", &[("2nd order (Q)", BandType::AllPass), ("1st order", BandType::AllPassFirst)]),
];

/// `(shape, design)` indices of `t` in [`BAND_MENU`].
fn band_menu_pos(t: BandType) -> (usize, usize) {
    for (s, (_, designs)) in BAND_MENU.iter().enumerate() {
        if let Some(d) = designs.iter().position(|(_, x)| *x == t) {
            return (s, d);
        }
    }
    (0, 0)
}

/// Unit label of a native EQ band's width.
fn width_label(w: Width) -> &'static str {
    match w {
        Width::Q => "Q",
        Width::Slope => "Slope",
        Width::Octaves => "Bandwidth (oct)",
    }
}

/// One native EQ band's controls (type, algorithm, frequency, boost, width, gain), laid out like
/// the SigmaStudio EQ cells' band columns. The width label toggles between SigmaStudio's parameter
/// and Q (double-click), keeping the response.
fn native_band_controls(ui: &mut egui::Ui, salt: (&str, u32, usize), band: &mut nat::eq::Band, col_w: f32) {
    let small = |ui: &mut egui::Ui, t: &str| {
        ui.label(egui::RichText::new(t).small().weak());
    };
    small(ui, "Filter Type");
    let (mut shape, mut design) = band_menu_pos(band.kind);
    let before = shape;
    egui::ComboBox::from_id_salt(salt).selected_text(BAND_MENU[shape].0).width(col_w - 12.0).show_ui(
        ui,
        |ui| {
            for (k, (label, _)) in BAND_MENU.iter().enumerate() {
                ui.selectable_value(&mut shape, k, *label);
            }
        },
    );
    if shape != before {
        design = 0;
    }
    let designs = BAND_MENU[shape].1;
    if designs.len() > 1 {
        small(ui, "Algorithm");
        egui::ComboBox::from_id_salt((salt, "algo"))
            .selected_text(designs[design].0)
            .width(col_w - 12.0)
            .show_ui(ui, |ui| {
                for (k, (label, _)) in designs.iter().enumerate() {
                    ui.selectable_value(&mut design, k, *label);
                }
            });
    }
    band.set_kind(designs[design].1);
    small(ui, "Frequency");
    ui.add(
        egui::DragValue::new(&mut band.freq_hz)
            .update_while_editing(false)
            .speed(1.0)
            .range(20.0..=20_000.0)
            .suffix(" Hz"),
    );
    if band.kind.uses_boost() {
        ui.label(egui::RichText::new("Boost").small().weak()).on_hover_text("Bell / shelf amount");
        ui.add(
            egui::DragValue::new(&mut band.gain_db)
                .update_while_editing(false)
                .speed(0.1)
                .range(-24.0..=24.0)
                .suffix(" dB"),
        );
    }
    if let Some(mode) = band.width_mode() {
        match band.alt_width() {
            Some(alt) => {
                let resp = ui
                    .add(
                        egui::Button::new(egui::RichText::new(width_label(mode)).small().underline())
                            .frame_when_inactive(false),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(format!("Double-click to switch to {}", width_label(alt)));
                if resp.double_clicked() && !band.toggle_width() {
                    resp.on_hover_text(format!("No {} equivalent at this boost", width_label(alt)));
                }
            }
            None => small(ui, width_label(mode)),
        }
        let range = band.width_range();
        ui.add(egui::DragValue::new(&mut band.q).update_while_editing(false).speed(0.01).range(range));
    }
    ui.label(egui::RichText::new("Gain").small().weak())
        .on_hover_text("Flat level applied to the whole band");
    ui.add(
        egui::DragValue::new(&mut band.level_db)
            .update_while_editing(false)
            .speed(0.1)
            .range(-24.0..=24.0)
            .suffix(" dB"),
    );
}

/// A native delay of `samples` (in `min..=max`) edited in `unit`; returns the field and the new
/// value. Typed ms and metres convert as SigmaStudio's delay cells convert their ms field, rounding
/// up (`delay::samples_for_ms`, `samples_for_metres`); a value already on a sample stays on it.
fn native_delay_field(
    ui: &mut egui::Ui,
    samples: u32,
    min: u32,
    max: u32,
    unit: crate::properties::DelayUnit,
) -> (egui::Response, u32) {
    let k = unit.per_sample();
    let mut shown = f64::from(samples) * k;
    let r = ui.add(
        egui::DragValue::new(&mut shown)
            .update_while_editing(false)
            .speed(0.1 * k)
            .range(f64::from(min) * k..=f64::from(max) * k)
            .fixed_decimals(unit.decimals(true))
            .suffix(format!(" {}", unit.suffix())),
    );
    if !r.changed() {
        return (r, samples);
    }
    (r, typed_delay_samples(shown, unit).clamp(min, max))
}

/// Samples for a delay of `shown` in `unit`: ms and metres round up as SigmaStudio's delay cells
/// convert their ms field (`delay::samples_for_ms`, `samples_for_metres`), except a value that
/// already is a whole number of samples (what the field shows for one), which stays on it.
fn typed_delay_samples(shown: f64, unit: crate::properties::DelayUnit) -> u32 {
    use crate::properties::DelayUnit;
    use sigma100::native::delay::{samples_for_metres, samples_for_ms};
    let exact = shown / unit.per_sample();
    if unit == DelayUnit::Samples || (exact - exact.round()).abs() < 1e-6 {
        return exact.round().max(0.0) as u32;
    }
    match unit {
        DelayUnit::Meters => samples_for_metres(shown, FS),
        _ => samples_for_ms(shown, FS),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sigma100::native::Gain;

    fn test_app(tag: &str) -> (App, std::path::PathBuf) {
        let cfg = std::env::temp_dir().join(format!("adau-editor-test-native-{tag}-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &cfg);
        (App::new(), cfg)
    }

    fn wire(app: &mut App, from: PinAddr, to: PinAddr) {
        app.wires.push(Wire { from, to, elbow: false, bend: None, route: Vec::new() });
    }

    /// In → Native.Gain (`channels`, `linked`) → one output per channel, every channel wired.
    fn gain_doc(app: &mut App, channels: u16, linked: bool) -> usize {
        app.reset_document();
        app.add_node_at(Kind::In { mode: InMode::I2s }, Pos2::ZERO);
        app.add_node_at(Kind::Cell(nat::gain::CLASS.into()), Pos2::new(200.0, 0.0));
        let g = app.nodes.len() - 1;
        app.set_native_setting(g, 0, channels as u32);
        app.set_native_setting(g, 1, linked as u32);
        for (ch, &(_, digout)) in DIGOUTS.iter().enumerate().take(channels as usize) {
            wire(app, (0, ch), (g, ch));
            app.add_node_at(Kind::Out { digout }, Pos2::new(400.0, 40.0 * ch as f32));
            let out = app.nodes.len() - 1;
            wire(app, (g, ch), (out, 0));
        }
        g
    }

    fn gain_of(app: &App, i: usize) -> &Gain {
        match app.nodes[i].native.as_ref() {
            Some(NativeBlock::Gain(g)) => g,
            other => panic!("not a gain: {other:?}"),
        }
    }

    #[test]
    fn a_placed_gain_has_its_settings_pins_and_parameters() {
        let (mut app, cfg) = test_app("place");
        let g = gain_doc(&mut app, 1, true);
        let n = &app.nodes[g];
        assert_eq!((n.ins, n.outs), (1, 1));
        assert_eq!(n.params, [1.0], "0 dB");
        assert_eq!(n.title(), "Gain");
        assert_eq!(n.pin_meta(true, 0).0, "Input");
        app.set_native_setting(g, 0, 3);
        let n = &app.nodes[g];
        assert_eq!((n.ins, n.outs), (3, 3));
        assert_eq!(n.pin_meta(false, 2).0, "Output 3");
        assert_eq!(n.native_coeff_names(), ["gain"]);
        app.set_native_setting(g, 1, 0);
        assert_eq!(app.nodes[g].native_coeff_names(), ["gain_ch1", "gain_ch2", "gain_ch3"]);
        assert_eq!(app.nodes[g].params.len(), 3);
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// Project round trip at 1, 2 and 8 channels, linked and unlinked: settings, pins and wires come
    /// back, and re-saving gives identical bytes.
    #[test]
    fn native_gain_round_trips_through_the_project_file() {
        let (mut app, cfg) = test_app("roundtrip");
        for channels in [1u16, 2, 8] {
            for linked in [true, false] {
                let g = gain_doc(&mut app, channels, linked);
                for k in 0..app.nodes[g].native.as_ref().unwrap().generator().controls().len() {
                    app.set_native_control(g, k, -1.5 * (k + 1) as f64);
                }
                let want = gain_of(&app, g).clone();
                let bytes = app.to_doc().to_bytes();
                let (mut back, cfg2) = test_app("roundtrip-load");
                back.apply_doc(project::ProjectFile::from_bytes(&bytes).unwrap());
                assert_eq!(gain_of(&back, g), &want, "{channels} ch linked={linked}");
                assert_eq!((back.nodes[g].ins, back.nodes[g].outs), (channels as usize, channels as usize));
                assert_eq!(back.wires.len(), 2 * channels as usize, "every wire kept");
                assert_eq!(back.to_doc().to_bytes(), bytes, "{channels} ch linked={linked}");
                let _ = std::fs::remove_dir_all(cfg2);
            }
        }
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// A block from a newer version: the project still loads, the node is a placeholder keeping its
    /// wires, compiling names it, and saving writes its settings back byte for byte.
    #[test]
    fn unknown_native_block_loads_as_a_placeholder_and_round_trips() {
        let (mut app, cfg) = test_app("unknown");
        gain_doc(&mut app, 1, true);
        let mut doc = app.to_doc();
        // A future block: unknown variant, nested values of every kind MessagePack has.
        #[derive(serde::Serialize)]
        struct Reverb {
            channels: u16,
            room: f64,
            damp: f32,
            taps: Vec<i32>,
            name: String,
            flags: (bool, Option<u8>),
            big: u64,
        }
        #[derive(serde::Serialize)]
        enum Future {
            Reverb(Reverb),
        }
        let future = Future::Reverb(Reverb {
            channels: 2,
            room: 0.75,
            damp: 0.5,
            taps: vec![-300, 5, 70000, -2],
            name: "hall".into(),
            flags: (true, None),
            big: u64::MAX,
        });
        let raw = rmp_serde::to_vec_named(&future).unwrap();
        let stored: project::NativeDoc = rmp_serde::from_slice(&raw).unwrap();
        assert!(matches!(stored, project::NativeDoc::Unknown(_)));
        assert_eq!(rmp_serde::to_vec_named(&stored).unwrap(), raw, "the raw value re-encodes identically");
        let g = &mut doc.nodes[1];
        g.kind = project::KindDoc::Cell { class: "Native.Reverb".into() };
        g.native = Some(stored.clone());
        let bytes = doc.to_bytes();

        app.apply_doc(project::ProjectFile::from_bytes(&bytes).unwrap());
        let n = &app.nodes[1];
        assert!(n.is_native_placeholder());
        assert_eq!((n.ins, n.outs), (1, 1), "pins from its saved wires");
        assert_eq!(app.wires.len(), 2, "its wires survive");
        assert!(app.native_note(1).is_some());
        assert!(app.node_hw_notes(1).iter().any(|t| t.contains("newer")));
        assert_eq!(n.title(), "Reverb (unsupported)");
        let err = sigma100::optimise::compile(&app.build_ic(), app.compiler).unwrap_err();
        assert!(err.contains("Native.Reverb") && err.contains("newer"), "{err}");
        assert!(app.status.contains("Compile error"), "{}", app.status);
        assert!(app.status.contains("Reverb (unsupported)"), "the error names the node: {}", app.status);

        let saved = app.to_doc();
        assert_eq!(saved.nodes[1].native, Some(stored));
        assert_eq!(saved.to_bytes(), bytes, "the whole file round-trips unchanged");
        // Undo snapshots take the same path.
        app.restore_snapshot(&bytes);
        assert_eq!(app.to_doc().to_bytes(), bytes);
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// Settings on a non-native node are dropped; a native class without usable settings starts
    /// from its defaults; out-of-range settings are clamped.
    #[test]
    fn stray_or_broken_native_settings_are_repaired_on_load() {
        let (mut app, cfg) = test_app("repair");
        let g = gain_doc(&mut app, 2, true);
        let mut doc = app.to_doc();
        let bad = Gain { channels: 500, gain_db: f64::NAN, ..Gain::default() };
        doc.nodes[g].native = Some(project::NativeDoc::Known(NativeBlock::Gain(bad)));
        doc.nodes[0].native = doc.nodes[g].native.clone();
        app.apply_doc(doc.clone());
        assert_eq!(gain_of(&app, g).channels, nat::gain::MAX_CHANNELS);
        assert!(gain_of(&app, g).gain_db.is_finite());
        assert!(app.nodes[0].native.is_none());
        doc.nodes[g].native = None;
        app.apply_doc(doc);
        assert_eq!(gain_of(&app, g), &Gain::default());
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// A project saved with the native Volume, Mute and Polarity blocks (merged into Gain) opens with
    /// each as the equivalent `Native.Gain`: wires kept, the same parameter words, and a file saved
    /// with them for SigmaStudio's own classes or with unreadable settings left as it was.
    #[test]
    fn merged_blocks_load_as_gain() {
        #[derive(serde::Serialize)]
        struct Volume {
            channels: u16,
            gain_db: f64,
            linked: bool,
            channel_gains_db: Vec<f64>,
            slew_step: f64,
            muted: bool,
        }
        #[derive(serde::Serialize)]
        struct Mute {
            channels: u16,
            muted: bool,
            clickless: bool,
        }
        #[derive(serde::Serialize)]
        struct Polarity {
            channels: u16,
            inverted: Vec<bool>,
        }
        #[derive(serde::Serialize)]
        enum Old {
            Volume(Volume),
            Mute(Mute),
            Polarity(Polarity),
        }
        let raw = |b: Old| -> project::NativeDoc {
            rmp_serde::from_slice(&rmp_serde::to_vec_named(&b).unwrap()).unwrap()
        };
        let volume = Volume {
            channels: 2,
            gain_db: -6.0,
            linked: false,
            channel_gains_db: vec![-3.0, -9.0],
            slew_step: 8.0,
            muted: true,
        };
        let cases = [
            (
                "Native.Volume",
                Some(raw(Old::Volume(volume))),
                Gain {
                    gain_db: -6.0,
                    linked: false,
                    channel_gains_db: vec![-3.0, -9.0],
                    slew_step: 8.0,
                    muted: true,
                    ..Gain::volume(2)
                },
            ),
            (
                "Native.Mute",
                Some(raw(Old::Mute(Mute { channels: 2, muted: true, clickless: false }))),
                Gain { channels: 2, muted: true, slew_step: nat::gain::MUTE_SLEW_STEP, ..Gain::default() },
            ),
            (
                "Native.Polarity",
                Some(raw(Old::Polarity(Polarity { channels: 2, inverted: vec![false, true] }))),
                Gain { channels: 2, linked: false, channel_invert: vec![false, true], ..Gain::default() },
            ),
            // No settings, or another block's: the old block's defaults.
            ("Native.Mute", None, Gain { slew_step: nat::gain::MUTE_SLEW_STEP, ..Gain::volume(1) }),
            (
                "Native.Polarity",
                Some(raw(Old::Mute(Mute { channels: 2, muted: true, clickless: true }))),
                Gain { linked: false, ..Gain::default() },
            ),
        ];
        let (mut app, cfg) = test_app("merged");
        for (class, settings, expect) in cases {
            let g = gain_doc(&mut app, 2, true);
            let mut doc = app.to_doc();
            doc.nodes[g].kind = project::KindDoc::Cell { class: class.into() };
            doc.nodes[g].native = settings;
            app.apply_doc(project::ProjectFile::from_bytes(&doc.to_bytes()).unwrap());
            assert!(matches!(&app.nodes[g].kind, Kind::Cell(c) if c == nat::gain::CLASS), "{class}");
            assert_eq!(gain_of(&app, g), &expect, "{class}");
            assert_eq!(app.nodes[g].params, nat::NativeGen::coeff_values(&expect), "{class}");
            let ch = expect.channels as usize;
            assert_eq!(app.wires.len(), 2 * ch, "{class}: wires on kept pins");
            sigma100::optimise::compile(&app.build_ic(), app.compiler).unwrap();
            let saved = app.to_doc();
            assert!(
                matches!(&saved.nodes[g].kind, project::KindDoc::Cell { class } if class == nat::gain::CLASS)
            );
        }
        // Unreadable settings: kept verbatim on the old class (an unknown block).
        let g = gain_doc(&mut app, 1, true);
        let mut doc = app.to_doc();
        let junk: project::NativeDoc =
            rmp_serde::from_slice(&rmp_serde::to_vec_named(&("x", 3)).unwrap()).unwrap();
        doc.nodes[g].kind = project::KindDoc::Cell { class: "Native.Volume".into() };
        doc.nodes[g].native = Some(junk.clone());
        let bytes = doc.to_bytes();
        app.apply_doc(project::ProjectFile::from_bytes(&bytes).unwrap());
        assert!(app.nodes[g].is_native_placeholder());
        assert_eq!(app.to_doc().to_bytes(), bytes);
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// Typed delays: ms and metres round up to the next sample as SigmaStudio's delay cells do;
    /// a value shown for a whole sample count stays on it, in every unit.
    #[test]
    fn typed_delays_convert_like_sigmastudio() {
        use crate::properties::DelayUnit;
        assert_eq!(typed_delay_samples(1.0, DelayUnit::Ms), 48);
        assert_eq!(typed_delay_samples(0.01, DelayUnit::Ms), 1, "rounded up");
        assert_eq!(typed_delay_samples(1.01, DelayUnit::Ms), 49);
        assert_eq!(typed_delay_samples(0.343, DelayUnit::Meters), 48);
        assert_eq!(typed_delay_samples(1.0, DelayUnit::Meters), 140, "ceil(139.94)");
        assert_eq!(typed_delay_samples(12.4, DelayUnit::Samples), 12);
        for unit in [DelayUnit::Ms, DelayUnit::Meters, DelayUnit::Samples] {
            for n in [0u32, 1, 7, 100, 239, 2047] {
                assert_eq!(typed_delay_samples(f64::from(n) * unit.per_sample(), unit), n, "{unit:?} {n}");
            }
        }
    }

    /// The compressor's curve editor and the delay's unit fields draw for every preset and mode
    /// without changing the block (only an edit does), and switching the compressor to
    /// breakpoints starts from the same curve: the same table words.
    #[test]
    fn compressor_and_delay_panels_draw_without_editing() {
        use crate::properties::DelayUnit;
        let (mut app, cfg) = test_app("panels");
        app.reset_document();
        let labels = ["Compressor", "Limiter", "Noise gate", "Delay"];
        for label in labels {
            let p = nat::PRESETS.iter().position(|p| p.label == label).unwrap();
            app.spawn_at(crate::toolbox::Spawn::Native(p), Pos2::new(0.0, 0.0));
            let i = app.nodes.len() - 1;
            app.set_native_setting(i, 0, 2);
        }
        // A compressor drawn point by point, and a delay with per-channel delays.
        let Some(NativeBlock::Compressor(c)) = app.nodes[0].native.clone() else { panic!() };
        let drawn = nat::Compressor { breakpoints: c.curve().points, ..c.clone() };
        assert!(drawn.uses_breakpoints());
        assert_eq!(nat::NativeGen::coeff_values(&drawn), nat::NativeGen::coeff_values(&c));
        let mut c2 = drawn.clone();
        c2.breakpoints.clear();
        assert_eq!(c2, c, "back to Standard keeps the threshold / ratio / gate");
        app.spawn_at(
            crate::toolbox::Spawn::Native(nat::PRESETS.iter().position(|p| p.label == "Compressor").unwrap()),
            Pos2::ZERO,
        );
        let k = app.nodes.len() - 1;
        app.set_native_block(k, NativeBlock::Compressor(drawn));
        app.set_native_setting(3, 2, 0);
        app.set_native_control(3, 1, 17.0);
        let ctx = egui::Context::default();
        for unit in [DelayUnit::Ms, DelayUnit::Meters, DelayUnit::Samples] {
            app.delay_unit = unit;
            for i in 0..app.nodes.len() {
                let before = app.nodes[i].native.clone();
                app.sel_nodes = vec![i];
                for _ in 0..2 {
                    let input = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            Pos2::ZERO,
                            egui::Vec2::new(1200.0, 800.0),
                        )),
                        ..Default::default()
                    };
                    let mut out = ctx.run_ui(input, |root| app.properties_panel(root));
                    out.textures_delta.clear();
                }
                assert_eq!(app.nodes[i].native, before, "{unit:?}: node {i} changed by drawing");
            }
        }
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// Fewer channels drop only the removed channels' wires; the others keep their pins.
    #[test]
    fn removing_channels_prunes_only_their_wires() {
        let (mut app, cfg) = test_app("prune");
        let g = gain_doc(&mut app, 4, false);
        assert_eq!(app.wires.len(), 8);
        app.set_native_control(g, 1, -9.0);
        app.set_native_setting(g, 0, 2);
        assert_eq!((app.nodes[g].ins, app.nodes[g].outs), (2, 2));
        let mut kept: Vec<(PinAddr, PinAddr)> = app.wires.iter().map(|w| (w.from, w.to)).collect();
        kept.sort();
        assert_eq!(kept, [((0, 0), (g, 0)), ((0, 1), (g, 1)), ((g, 0), (2, 0)), ((g, 1), (3, 0))]);
        assert_eq!(gain_of(&app, g).channel_gain_db(1), -9.0, "remaining channels keep their gains");
        app.set_native_setting(g, 0, 3);
        assert_eq!(app.wires.len(), 4, "growing adds open pins only");
        compile::compile_ic(&app.build_ic()).expect("compiles");
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// The same document with `Gain1940AlgNS` cells in place of the native block, for comparison.
    fn sigma_equivalent(app: &App, g: usize) -> App {
        let (mut sig, _) = test_app("equiv");
        sig.apply_doc(app.to_doc());
        let gain = gain_of(app, g).clone();
        let n = gain.channels as usize;
        let wires: Vec<(PinAddr, PinAddr)> = sig.wires.iter().map(|w| (w.from, w.to)).collect();
        sig.wires.retain(|w| w.from.0 != g && w.to.0 != g);
        for ch in 0..n {
            sig.add_node_at(Kind::Cell("Gain1940AlgNS".into()), Pos2::new(200.0, 40.0 * ch as f32));
            let c = sig.nodes.len() - 1;
            sig.nodes[c].controls = vec![gain.channel_gain_db(ch)];
            sig.nodes[c].apply_controls();
            for &(from, to) in &wires {
                if to == (g, ch) {
                    wire(&mut sig, from, (c, 0));
                }
                if from == (g, ch) {
                    wire(&mut sig, (c, 0), to);
                }
            }
        }
        sig.sel_nodes = vec![g];
        sig.delete_selection();
        sig
    }

    /// `build_ic` compiles native nodes in both compiler modes; the simulator output equals the
    /// document built from SigmaStudio's own gain cells, sample for sample. Compatible compiles to
    /// that document's program exactly.
    #[test]
    fn native_gain_compiles_in_both_modes_like_sigmastudio_cells() {
        let (mut app, cfg) = test_app("modes");
        for (channels, linked) in [(1u16, true), (2, false), (8, true), (8, false)] {
            let g = gain_doc(&mut app, channels, linked);
            let k = app.nodes[g].native.as_ref().unwrap().generator().controls().len();
            for c in 0..k {
                app.set_native_control(g, c, [-6.0, 3.0, -20.0, 0.0, 12.0, -1.0, -40.0, 6.0][c]);
            }
            let sig = sigma_equivalent(&app, g);
            let reference = compile::compile_ic(&sig.build_ic()).unwrap();
            let input = |n: usize| -> Vec<i64> {
                (0..channels as i64)
                    .map(|c| ((n as i64 * 7919 + c * 104729) % 2_000_000) - 1_000_000)
                    .collect()
            };
            let want = sigma100::sim::Sim::new(&reference).run(300, input);
            assert!(want.iter().any(|o| o[8] != 0), "the reference passes audio");
            for mode in [CompilerMode::Compatible, CompilerMode::Optimised] {
                let (p, _) = sigma100::optimise::compile(&app.build_ic(), mode).unwrap();
                let got = sigma100::sim::Sim::new(&p).run(300, input);
                assert_eq!(got, want, "{channels} ch linked={linked} {mode:?}");
                // One channel emits in the same order as the hand-built document: same program.
                if mode == CompilerMode::Compatible && channels == 1 {
                    assert_eq!(p.program, reference.program, "{channels} ch linked={linked}");
                    assert_eq!(p.spi_map, reference.spi_map, "SigmaStudio's names in Compatible");
                }
            }
        }
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// Compatible lowering turns one native node into several engine cells: every one of them maps
    /// back to the node (compile errors, cost, meters), and the node's own id is the first.
    #[test]
    fn lowered_cells_map_back_to_their_node() {
        let (mut app, cfg) = test_app("owners");
        let g = gain_doc(&mut app, 3, false);
        app.add_node_at(Kind::Cell("Gain1940AlgNS".into()), Pos2::new(600.0, 0.0));
        let tail = app.nodes.len() - 1;
        wire(&mut app, (g, 2), (tail, 0));
        for mode in [CompilerMode::Compatible, CompilerMode::Optimised] {
            app.compiler = mode;
            let ic = app.build_ic();
            let lowered = sigma100::native::lower(&ic).unwrap();
            let compiled = if mode == CompilerMode::Compatible { lowered.into_owned() } else { ic.clone() };
            let ids = app.engine_ids();
            for c in &compiled.cells {
                let owner = app.node_of_cell(c.id);
                match c.boundary {
                    Some(_) => assert!(owner.is_some()),
                    None if c.cell_type == "DCInpAlg" => {}
                    None => assert!(
                        owner == Some(g) || owner == Some(tail),
                        "{mode:?}: cell {} ({}) → {owner:?}",
                        c.id,
                        c.cell_type
                    ),
                }
            }
            let gain_cells = compiled.cells.iter().filter(|c| app.node_of_cell(c.id) == Some(g)).count();
            assert_eq!(gain_cells, if mode == CompilerMode::Compatible { 3 } else { 1 }, "{mode:?}");
            assert_eq!(app.node_of_cell(ids[g].unwrap()), Some(g));
            assert_eq!(app.node_of_cell(ids[tail].unwrap()), Some(tail));
            // A compile error on a lowered cell names the native node.
            let (msg, at) = app.friendly_compile_error(&format!(
                "Gain1940AlgNS (cell {}): broken",
                compiled.cells.iter().map(|c| c.id).max().unwrap()
            ));
            if mode == CompilerMode::Compatible {
                assert_eq!(at, Some(g), "{msg}");
            }
        }
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// Live tuning: moving a gain changes parameter words only, and only the block's own.
    #[test]
    fn changing_a_gain_is_a_parameter_only_diff() {
        let (mut app, cfg) = test_app("live");
        for (mode, linked) in [
            (CompilerMode::Optimised, true),
            (CompilerMode::Optimised, false),
            (CompilerMode::Compatible, false),
        ] {
            let g = gain_doc(&mut app, 2, linked);
            app.compiler = mode;
            let before = app.compile_program().unwrap();
            app.set_native_control(g, 0, -12.0);
            let after = app.compile_program().unwrap();
            assert!(after.same_layout(&before), "{mode:?} linked={linked}");
            let diff = after.param_diff(&before);
            assert_eq!(diff.len(), 1, "{mode:?} linked={linked}: {diff:?}");
            // A structural change is not.
            app.set_native_setting(g, 0, 3);
            assert!(!app.compile_program().unwrap().same_layout(&after));
        }
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// Every preset at 1 and 2 channels, plus one variant per setting (each flag flipped, each
    /// choice moved on, counts other than Channels at 3), with every control moved off its default:
    /// the blocks the editor-side tests run over.
    fn variants() -> Vec<(String, NativeBlock)> {
        let mut out = Vec::new();
        for p in nat::PRESETS {
            for ch in [1u16, 2] {
                let base = (p.build)(ch);
                let mut all = vec![(format!("{} {ch}ch", p.label), base.clone())];
                for (k, s) in base.generator().settings().iter().enumerate().skip(1) {
                    let cur = base.generator().setting_value(k).unwrap();
                    let v = match s.kind {
                        SettingKind::Flag => 1 - cur.min(1),
                        SettingKind::Choice(ref o) => (cur + 1) % o.len() as u32,
                        SettingKind::Count { .. } => 3,
                    };
                    let mut b = base.clone();
                    b.generator_mut().set_setting(k, v);
                    all.push((format!("{} {ch}ch {}={v}", p.label, s.label), b));
                }
                for (_, b) in &mut all {
                    let g = b.generator_mut();
                    for (k, c) in g.controls().iter().enumerate() {
                        let t = [0.3, 0.8, 0.55, 0.15][k % 4];
                        g.set_control(k, c.min + t * (c.max - c.min));
                    }
                }
                out.extend(all);
            }
        }
        out
    }

    /// In → `block` → one Output per output; every pin wired. Returns the block's node.
    fn block_doc(app: &mut App, block: &NativeBlock) -> usize {
        app.reset_document();
        app.add_node_at(Kind::In { mode: InMode::I2s }, Pos2::ZERO);
        app.add_node_at(Kind::Cell(block.class().into()), Pos2::new(200.0, 0.0));
        let g = app.nodes.len() - 1;
        // Any settings, structural ones included: pins follow.
        app.nodes[g].native = Some(block.clone());
        app.nodes[g].refresh_native();
        for ch in 0..app.nodes[g].ins {
            wire(app, (0, ch), (g, ch));
        }
        for (ch, &(_, digout)) in DIGOUTS.iter().enumerate().take(app.nodes[g].outs) {
            app.add_node_at(Kind::Out { digout }, Pos2::new(400.0, 40.0 * ch as f32));
            let out = app.nodes.len() - 1;
            wire(app, (g, ch), (out, 0));
        }
        g
    }

    /// The (input?, index) of schematic pin `pin` (1-based `P{n}`) on node `i`.
    fn side_of(app: &App, i: usize, pin: u16) -> PinAddr {
        let n = &app.nodes[i];
        (0..n.outs)
            .find(|&p| App::engine_pin(n, false, p) == pin)
            .map(|p| (i, p))
            .unwrap_or_else(|| (i, (0..n.ins).find(|&p| App::engine_pin(n, true, p) == pin).unwrap()))
    }

    /// The same document as [`block_doc`] built in the editor from the block's SigmaStudio
    /// reference cells (`NativeGen::reference`), wired as the reference says.
    fn reference_doc(sig: &mut App, block: &NativeBlock) {
        sig.reset_document();
        sig.add_node_at(Kind::In { mode: InMode::I2s }, Pos2::ZERO);
        let r = block.generator().reference();
        // Per reference cell: its first and last node. The editor's EQ1940 cells hold one section
        // (it doesn't grow them), so a grown EQ cell is its sections chained: the same arithmetic,
        // each section reading the previous one's output.
        let mut node = std::collections::HashMap::new();
        for (k, c) in r.ic.cells.iter().enumerate() {
            let pos = Pos2::new(200.0, 60.0 * k as f32);
            let split =
                c.repeat > 0 && c.cell_type.starts_with("EQ1940") && grow_info(&c.cell_type).is_none();
            let sections = if split { c.repeat.max(1) as usize } else { 1 };
            let first = sig.nodes.len();
            for u in 0..sections {
                sig.add_node_at(Kind::Cell(c.cell_type.clone()), pos);
                let i = sig.nodes.len() - 1;
                if !split && c.repeat > 0 {
                    sig.apply_repeat(i, c.repeat);
                }
                sig.nodes[i].params =
                    if split { c.params[5 * u..5 * u + 5].to_vec() } else { c.params.clone() };
                sig.nodes[i].max_delay = c.max_delay;
                sig.nodes[i].tables = c.tables.clone();
                // A block with no SigmaStudio equivalent is its own reference.
                if c.native.is_some() {
                    sig.nodes[i].native = c.native.clone();
                    sig.nodes[i].refresh_native();
                }
                if let Some(xo) = c.design {
                    sig.nodes[i].xover = Some(CrossoverDesign { xo, link_low: false, link_high: false });
                }
                if u > 0 {
                    for ch in 0..sig.nodes[i].ins {
                        wire(sig, (i - 1, ch), (i, ch));
                    }
                }
            }
            node.insert(c.id, (first, sig.nodes.len() - 1));
        }
        // Outputs are the last section's, inputs the first's.
        let at = |sig: &App, p: PinRef| {
            let (first, last) = node[&p.cell];
            let n = &sig.nodes[last];
            let output = (0..n.outs).any(|k| App::engine_pin(n, false, k) == p.pin);
            side_of(sig, if output { last } else { first }, p.pin)
        };
        for (k, pins) in r.inputs.iter().enumerate() {
            for &p in pins {
                let to = at(sig, p);
                wire(sig, (0, k), to);
            }
        }
        for (k, &p) in r.outputs.iter().enumerate() {
            sig.add_node_at(Kind::Out { digout: DIGOUTS[k].1 }, Pos2::new(400.0, 40.0 * k as f32));
            let out = sig.nodes.len() - 1;
            let from = at(sig, p);
            wire(sig, from, (out, 0));
        }
        for n in &r.ic.nets {
            let from = at(sig, n.from);
            for &t in &n.to {
                let to = at(sig, t);
                wire(sig, from, to);
            }
        }
    }

    /// Every native block, through the editor (`build_ic`), compiles in both compiler modes and
    /// plays exactly what the document built from its SigmaStudio reference cells plays, sample
    /// for sample (noise loud enough to clip).
    #[test]
    fn every_native_block_compiles_in_both_modes_like_its_sigmastudio_cells() {
        let (mut app, cfg) = test_app("all-modes");
        let (mut sig, cfg2) = test_app("all-modes-ref");
        for (what, block) in variants() {
            let g = block_doc(&mut app, &block);
            assert_eq!(app.nodes[g].native.as_ref(), Some(&block), "{what}");
            reference_doc(&mut sig, &block);
            let reference = compile::compile_ic(&sig.build_ic()).unwrap_or_else(|e| panic!("{what}: {e}"));
            let ins = app.nodes[g].ins.max(1) as i64;
            // A select or position pin (input 0) gets values it is meant for: an index that steps
            // through the sources, a position sweeping 0..1 (5.23).
            let controls: Vec<nat::mixer::Control> = match &block {
                NativeBlock::Mixer(m) => m.control_pins(),
                _ => Vec::new(),
            };
            let (sources, routes) = match &block {
                NativeBlock::Mixer(m) => (m.inputs as i64, m.routed().len().max(1) as i64),
                _ => (1, 1),
            };
            let input = |n: usize| -> Vec<i64> {
                (0..ins)
                    .map(|c| match controls.get(c as usize) {
                        Some(nat::mixer::Control::Select(_)) => (n as i64 / 50) % sources,
                        Some(nat::mixer::Control::Route) => (n as i64 / 50) % routes,
                        Some(nat::mixer::Control::Position(_)) => (n as i64 * 40_000) % (1 << 23),
                        None => ((n as i64 * 7919 + c * 104729) % 12_000_000) - 6_000_000,
                    })
                    .collect()
            };
            let want = sigma100::sim::Sim::new(&reference).run(400, input);
            // Muted, or a source switched off (noise and sweeps start off).
            let g = block.generator();
            let flag =
                |l: &str| g.settings().iter().position(|s| s.label == l).and_then(|k| g.setting_value(k));
            // Control and I/O blocks read registers the simulator leaves at 0, or only drive a pin;
            // a silence detector or an "is zero" compare fed noise outputs 0.
            let control = matches!(
                block,
                NativeBlock::SignalDetect(_)
                    | NativeBlock::Compare(_)
                    | NativeBlock::AuxAdc(_)
                    | NativeBlock::GpioIn(_)
                    | NativeBlock::GpioOut(_)
            );
            let silent = control || flag("Muted") == Some(1) || flag("On") == Some(0);
            assert!(silent || want.iter().any(|o| o.iter().any(|&v| v != 0)), "{what}: the reference plays");
            for mode in [CompilerMode::Compatible, CompilerMode::Optimised] {
                let (p, _) = sigma100::optimise::compile(&app.build_ic(), mode)
                    .unwrap_or_else(|e| panic!("{what} {mode:?}: {e}"));
                let got = sigma100::sim::Sim::new(&p).run(400, input);
                // Class B: a folded crossover inverts a MID (3-way) or 2-way HIGH band at its input,
                // where SigmaStudio's design inverts after the band (engine/tests/native_crossover.rs
                // derives the bound; a few LSB here).
                let class_b = mode == CompilerMode::Optimised
                    && matches!(&block, NativeBlock::Crossover(x) if x.fold
                        && (x.invert_mid && x.ways == Ways::Three || x.invert_high && x.ways == Ways::Two));
                if class_b {
                    let worst = got
                        .iter()
                        .zip(&want)
                        .flat_map(|(a, b)| a.iter().zip(b).map(|(p, q)| (p - q).abs()))
                        .max()
                        .unwrap_or(0);
                    assert!(worst <= 64, "{what} {mode:?}: {worst} LSB from the SigmaStudio cells");
                    continue;
                }
                assert!(got == want, "{what} {mode:?}: differs from the SigmaStudio cells");
            }
        }
        let _ = std::fs::remove_dir_all(cfg);
        let _ = std::fs::remove_dir_all(cfg2);
    }

    /// Every block's settings survive the project file (and undo snapshots) unchanged, pins and
    /// wires included, and re-saving gives identical bytes.
    #[test]
    fn every_native_block_round_trips_through_the_project_file() {
        let (mut app, cfg) = test_app("all-roundtrip");
        let (mut back, cfg2) = test_app("all-roundtrip-load");
        for (what, block) in variants() {
            let g = block_doc(&mut app, &block);
            let bytes = app.to_doc().to_bytes();
            back.apply_doc(project::ProjectFile::from_bytes(&bytes).unwrap());
            assert_eq!(back.nodes[g].native.as_ref(), Some(&block), "{what}");
            assert_eq!((back.nodes[g].ins, back.nodes[g].outs), (app.nodes[g].ins, app.nodes[g].outs));
            assert_eq!(back.nodes[g].params, app.nodes[g].params, "{what}");
            assert_eq!(back.wires.len(), app.wires.len(), "{what}");
            assert_eq!(back.to_doc().to_bytes(), bytes, "{what}");
            assert_eq!(back.nodes[g].title(), app.nodes[g].title());
        }
        let _ = std::fs::remove_dir_all(cfg);
        let _ = std::fs::remove_dir_all(cfg2);
    }

    /// Out-of-range settings in a file (any block) are brought back in range on load: the block
    /// builds, and its pins follow the repaired settings.
    #[test]
    fn broken_settings_of_every_block_are_repaired_on_load() {
        use sigma100::native::*;
        let (mut app, cfg) = test_app("all-repair");
        let broken = [
            NativeBlock::Eq(Equalizer {
                channels: 0,
                bands: Vec::new(),
                output_gain_db: f64::INFINITY,
                ..Equalizer::default()
            }),
            NativeBlock::FirstOrder(FirstOrder { channels: 99, freq_hz: f64::NAN, ..FirstOrder::default() }),
            NativeBlock::Gain(Gain {
                channels: 0,
                gain_db: f64::NAN,
                slew_step: f64::NAN,
                linked: false,
                channel_invert: vec![true; 20],
                ..Gain::volume(1)
            }),
            NativeBlock::Clipper(Clipper { channels: 0, threshold_db: f64::NEG_INFINITY }),
            NativeBlock::Dc(Dc { value: f64::NAN }),
            NativeBlock::Mixer(Mixer {
                channels: 30,
                inputs: 0,
                outputs: 40,
                gains_db: vec![vec![Some(f64::NAN); 50]; 50],
                outs: vec![
                    mixer::Output {
                        mode: mixer::Mode::Crossfade,
                        a: 9,
                        b: 70,
                        position: f64::NAN,
                        slew: 99,
                        ..Default::default()
                    };
                    60
                ],
                route: mixer::Route { input: 40, pin: false, select: 500 },
            }),
            NativeBlock::Delay(Delay {
                channels: 8,
                max_delay: 100_000,
                delay: 9_999_999,
                linked: false,
                channel_delays: vec![u32::MAX; 12],
            }),
            NativeBlock::Compressor(Compressor {
                channels: 0,
                ratio: f64::NAN,
                hold_ms: f64::INFINITY,
                breakpoints: vec![(0.0, 0.0), (f32::NAN, 1.0), (-90.0, -90.0), (-30.0, -40.0), (500.0, 0.0)],
                ..Compressor::default()
            }),
            NativeBlock::Crossover(Crossover {
                channels: 200,
                low_gain_db: f64::NAN,
                high: sigma100::filter::CrossoverEdge { freq: f64::INFINITY, ..Crossover::default().high },
                ..Crossover::default()
            }),
            NativeBlock::Sine(Sine {
                outputs: 40,
                freq_hz: f64::NAN,
                phases_deg: vec![f64::NAN; 50],
                ..Sine::default()
            }),
            NativeBlock::Oscillator(Oscillator {
                level_db: f64::INFINITY,
                duty_pct: f64::NAN,
                ..Oscillator::default()
            }),
            NativeBlock::Noise(Noise { channels: 0, level_db: f64::NAN, ..Noise::default() }),
            NativeBlock::Sweep(Sweep {
                steps: 0,
                cycles_per_step: u32::MAX,
                start_hz: f64::NAN,
                ..Sweep::default()
            }),
            NativeBlock::SignalDetect(SignalDetect {
                channels: 0,
                gpio: Some(99),
                duration_ms: -1.0,
                ..SignalDetect::default()
            }),
            NativeBlock::Envelope(Envelope { channels: 99, hold_ms: f64::NAN, ..Envelope::default() }),
            NativeBlock::Compare(Compare {
                channels: 0,
                threshold: f64::NAN,
                bit: 200,
                ..Compare::default()
            }),
            NativeBlock::MinMax(MinMax { op: MinMaxOp::Min, inputs: 99 }),
            NativeBlock::AuxAdc(AuxAdc { channel: 9, smoothing_ms: -5.0, ..AuxAdc::default() }),
            NativeBlock::GpioIn(GpioIn { pins: vec![3, 3, 40], ..GpioIn::default() }),
            NativeBlock::GpioOut(GpioOut { pin: 77, threshold: f64::NAN, ..GpioOut::default() }),
        ];
        assert_eq!(broken.len(), classes().count(), "one per class");
        for b in broken {
            let g = block_doc(&mut app, &NativeBlock::default_for(b.class(), 1).unwrap());
            let mut doc = app.to_doc();
            doc.nodes[g].native = Some(project::NativeDoc::Known(b.clone()));
            app.apply_doc(doc);
            let n = &app.nodes[g];
            let fixed = n.native.as_ref().unwrap();
            assert!(fixed.generator().body().is_ok(), "{}", b.class());
            assert!(fixed.generator().coeff_values().iter().all(|v| v.is_finite()), "{}", b.class());
            let (ins, outs) = fixed.generator().pins();
            assert_eq!((n.ins, n.outs), (ins.len(), outs.len()), "{}", b.class());
            // The repaired block fits data RAM on its own (a full-length delay line leaves no room
            // for the rest of a design, which the compiler reports).
            if !matches!(b, NativeBlock::Delay(_)) {
                compile::compile_ic(&app.build_ic()).unwrap_or_else(|e| panic!("{}: {e}", b.class()));
            }
        }
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// Live tuning: toggling an on / off setting (mute, invert) through the panel changes only
    /// parameter words, only the block's, in both compiler modes; a structural setting doesn't.
    #[test]
    fn flag_settings_are_parameter_only_changes() {
        let (mut app, cfg) = test_app("flags");
        let mut seen = 0;
        for p in nat::PRESETS {
            let block = (p.build)(3);
            let tunable: Vec<usize> = block
                .generator()
                .settings()
                .iter()
                .enumerate()
                .filter(|(_, s)| !s.structural)
                .map(|(k, _)| k)
                .collect();
            for mode in [CompilerMode::Compatible, CompilerMode::Optimised] {
                for &k in &tunable {
                    let g = block_doc(&mut app, &block);
                    let wires = app.wires.len();
                    app.compiler = mode;
                    let before = app.compile_program().unwrap();
                    let v = block.generator().setting_value(k).unwrap();
                    app.set_native_setting(g, k, (v == 0) as u32);
                    let after = app.compile_program().unwrap();
                    assert!(after.same_layout(&before), "{} {mode:?} setting {k}", p.label);
                    let diff = after.param_diff(&before);
                    assert!(!diff.is_empty(), "{} {mode:?} setting {k} writes something", p.label);
                    // Its own words; Compatible's SigmaStudio cells may each hold a copy (one per
                    // channel at most).
                    let words = block.generator().settings()[k].coeffs.len();
                    assert!(diff.len() <= 3 * words, "{} {mode:?} setting {k}: {diff:?}", p.label);
                    assert_eq!(app.wires.len(), wires, "{}: wires kept", p.label);
                    seen += 1;
                }
            }
            // Structural settings rebuild the program.
            if let Some(k) =
                block.generator().settings().iter().position(|s| s.structural && s.label != "Channels")
            {
                let g = block_doc(&mut app, &block);
                let before = app.compile_program().unwrap();
                // The far end of a flag or choice (a first-order filter becomes a DC blocker); one
                // more for a count (a delay line one sample longer).
                let v = block.generator().setting_value(k).unwrap();
                let s = &block.generator().settings()[k];
                let max = s.max();
                let to = match s.kind {
                    SettingKind::Count { .. } => (v + 1).min(max),
                    _ if v == max => 0,
                    _ => max,
                };
                app.set_native_setting(g, k, to);
                assert!(!app.compile_program().unwrap().same_layout(&before), "{}", p.label);
            }
        }
        assert!(seen >= 2 * (1 + 1 + 3), "Volume and Mute's mute, Polarity's three inverts");
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// The EQ band menu reaches every band type exactly once.
    #[test]
    fn band_menu_offers_every_type_once() {
        let listed: Vec<BandType> = BAND_MENU.iter().flat_map(|(_, d)| d.iter().map(|(_, t)| *t)).collect();
        assert_eq!(listed.len(), BandType::ALL.len());
        for t in BandType::ALL {
            assert!(listed.contains(&t), "{t:?}");
            let (s, d) = band_menu_pos(t);
            assert_eq!(BAND_MENU[s].1[d].1, t);
        }
    }

    /// A native Delay at 0 samples gets the Compatible-mode note SigmaStudio's delay cell gets (its
    /// reference reads the line before writing it); Optimised builds it write-first, a wire.
    #[test]
    fn zero_native_delay_is_noted_in_compatible() {
        let (mut app, cfg) = test_app("native-delay-zero");
        let g = block_doc(&mut app, &NativeBlock::Delay(nat::Delay::default()));
        app.compiler = CompilerMode::Compatible;
        app.refresh_hw_notes();
        assert!(app.node_hw_notes(g).iter().any(|t| t.contains("0 samples")));
        app.compiler = CompilerMode::Optimised;
        app.refresh_hw_notes();
        assert!(app.node_hw_notes(g).is_empty());
        app.compiler = CompilerMode::Compatible;
        app.set_native_control(g, 0, 5.0);
        app.refresh_hw_notes();
        assert!(app.node_hw_notes(g).is_empty());
        let _ = std::fs::remove_dir_all(cfg);
    }
}
