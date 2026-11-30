//! Case / input selection shared by Switch / Case containers and the index multiplexers.
//!
//! A [`Selector`] says where a block's case index (an integer in 28.0 format, 0 = the first case,
//! as SigmaStudio's index muxes take it) comes from:
//!
//! - **Panel**: a value set in the editor. It is one parameter-RAM word, so Live / safeload change
//!   it without reloading the program.
//! - **Pin**: the block's first input pin, wired like any other signal.
//! - **Hardware**: GPIO pins, generated as hidden cells at compile time (the user sees one block).
//! - **Pot**: a pot / control voltage on an auxiliary ADC, cut into equal zones, one per case.
//!
//! The hardware chain, all real catalog cells (plus the synthetic GPIO read, SigmaStudio's
//! `MPIAlgLP1`):
//!
//! ```text
//! GPIOInput(MPa) ─► BufferAlg (out 1 when high) ─┐
//! GPIOInput(MPb) ─► BufferAlg (out 2 when high) ─┼─► AdderAlg ─► DCinputmuxAlg select ─► case index
//! GPIOInput(MPc) ─► BufferAlg (out 4 when high) ─┘              data k ◄─ DCInpAlg (case for code k)
//! ```
//!
//! The buffers make the pins a binary code whatever level a high pin reads as (anything non-zero
//! counts as high). The code then goes through a **lookup**: an instant index mux choosing among one
//! DC source per code, each holding that code's case. Every encoding (binary, one-hot, priority, or
//! any custom table, out-of-range codes included) is just the lookup's DC values, so editing the
//! table never changes the program. Codes are at most 2^3: the index mux takes 15 data inputs.
//!
//! A pot (aux ADC, 0..1.0 full scale) is cut into N equal zones by N−1 thresholds `k/N`; each
//! threshold adds 1 when the pot is above it, so the zone number goes into the same lookup:
//!
//! ```text
//! AuxADCInput ─► SubAlg (− DC k/N) ─► MaxAlg (with DC 0) ─► BufferAlg (1 when above) ─► AdderAlg ─► lookup
//! ```
//!
//! No hysteresis: a pot resting right on a threshold may toggle between two neighbouring cases.
//! (A push button stepping through the cases isn't offered: no catalog counter wraps around —
//! `CountAlg` is a coefficient-driven free-running count saturating at Max, and `PulseCount` counts
//! samples up while its input is high, with no modulo.)

use super::*;

/// `2^-23`: a 28.0 integer word carried in the 5.23 param domain.
pub(crate) const LSB: f64 = 1.0 / 8_388_608.0;

/// Up to 3 pins: 8 codes, within the lookup mux's 15 data inputs.
pub(crate) const MAX_HW_PINS: usize = 3;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum SelectorMode {
    #[default]
    Panel,
    Pin,
    Hardware,
    Pot,
}

impl SelectorMode {
    pub(crate) fn label(self) -> &'static str {
        match self {
            SelectorMode::Panel => "Panel (live)",
            SelectorMode::Pin => "Input pin",
            SelectorMode::Hardware => "GPIO pins",
            SelectorMode::Pot => "Pot (aux ADC)",
        }
    }
}

/// How the GPIO pins' states map to cases (a preset filling the mapping table; `Custom` = edited).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Encoding {
    /// The pins are a binary number (first pin = bit 0): case = that number.
    #[default]
    Binary,
    /// Pin k high (and no other) → case k; anything else → the fallback case.
    OneHot,
    /// The first high pin k → case k; none high → the fallback case.
    Priority,
    /// A hand-edited table.
    Custom,
}

impl Encoding {
    pub(crate) const ALL: [Encoding; 4] =
        [Encoding::Binary, Encoding::OneHot, Encoding::Priority, Encoding::Custom];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Encoding::Binary => "Binary",
            Encoding::OneHot => "One pin per case",
            Encoding::Priority => "First high pin wins",
            Encoding::Custom => "Custom table",
        }
    }
}

/// The hardware (GPIO) selector's settings.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct HwSelect {
    /// MP pin numbers (0..11); pin k is bit k of the code.
    pub(crate) pins: Vec<u8>,
    pub(crate) encoding: Encoding,
    /// The case for each code (2^pins entries).
    #[serde(default)]
    pub(crate) map: Vec<u16>,
    /// One-hot / priority: the case when no pin (or, one-hot, several) is high.
    #[serde(default)]
    pub(crate) fallback: u16,
}

impl Default for HwSelect {
    fn default() -> Self {
        // MP2: a (debounced) GPIO input in the default hardware configuration, and unused by the
        // serial ports the default routing reads.
        HwSelect { pins: vec![2], encoding: Encoding::Binary, map: Vec::new(), fallback: 0 }
    }
}

impl HwSelect {
    pub(crate) fn codes(&self) -> usize {
        1 << self.pins.len()
    }

    /// The table a preset encoding gives for `cases` cases.
    fn preset(&self, cases: usize) -> Vec<u16> {
        let last = cases.saturating_sub(1) as u16;
        let fb = self.fallback.min(last);
        (0..self.codes())
            .map(|code| match self.encoding {
                Encoding::Binary | Encoding::Custom => (code as u16).min(last),
                Encoding::OneHot if code.count_ones() == 1 => (code.trailing_zeros() as u16).min(last),
                Encoding::OneHot => fb,
                Encoding::Priority if code == 0 => fb,
                Encoding::Priority => (code.trailing_zeros() as u16).min(last),
            })
            .collect()
    }

    /// Bring into range for `cases` cases: ≤ 3 distinct valid pins (at least one), a table entry per
    /// code (a preset's own; a custom table keeps its entries, new codes → the last case).
    pub(crate) fn sanitize(&mut self, cases: usize) {
        let mut seen = Vec::new();
        self.pins.retain(|&p| {
            p < 12 && !seen.contains(&p) && {
                seen.push(p);
                true
            }
        });
        self.pins.truncate(MAX_HW_PINS);
        if self.pins.is_empty() {
            self.pins.push(2);
        }
        let last = cases.saturating_sub(1) as u16;
        self.fallback = self.fallback.min(last);
        if self.encoding == Encoding::Custom {
            self.map.resize(self.codes(), last);
            for c in &mut self.map {
                *c = (*c).min(last);
            }
        } else {
            self.map = self.preset(cases);
        }
    }

    /// The pins' states for `code` as text, last pin first ("MP3 MP2" → "1 0").
    pub(crate) fn code_text(&self, code: usize) -> String {
        (0..self.pins.len())
            .rev()
            .map(|k| if code >> k & 1 == 1 { "H" } else { "L" })
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// The pot (aux-ADC) selector's settings: equal zones, one per case.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct PotSelect {
    /// Auxiliary ADC channel 0..3.
    pub(crate) channel: u8,
    /// The case for each zone (lowest first); as many zones as cases.
    #[serde(default)]
    pub(crate) map: Vec<u16>,
}

impl PotSelect {
    pub(crate) fn sanitize(&mut self, cases: usize) {
        self.channel = self.channel.min(3);
        let last = cases.saturating_sub(1) as u16;
        let n = self.map.len();
        self.map.truncate(cases);
        self.map.extend((n..cases).map(|z| z as u16));
        for c in &mut self.map {
            *c = (*c).min(last);
        }
    }
}

/// Where a block's case index comes from (see the module docs).
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Selector {
    pub(crate) mode: SelectorMode,
    /// The case passed on (Panel mode), 0-based.
    #[serde(default)]
    pub(crate) active: u16,
    #[serde(default)]
    pub(crate) hw: HwSelect,
    #[serde(default)]
    pub(crate) pot: PotSelect,
}

impl Selector {
    pub(crate) fn pin() -> Self {
        Selector { mode: SelectorMode::Pin, ..Default::default() }
    }

    pub(crate) fn sanitize(&mut self, cases: usize) {
        if self.active as usize >= cases {
            self.active = 0;
        }
        self.hw.sanitize(cases);
        self.pot.sanitize(cases);
    }

    /// Case `c` was removed: later cases move down one (references to `c` go to its successor).
    pub(crate) fn case_removed(&mut self, c: usize) {
        let fix = |x: &mut u16| {
            if *x as usize > c {
                *x -= 1;
            }
        };
        self.hw.map.iter_mut().for_each(fix);
        fix(&mut self.hw.fallback);
        self.pot.map.iter_mut().for_each(fix);
    }

    /// Cases `a` and `b` swapped places: the GPIO table follows them.
    pub(crate) fn cases_swapped(&mut self, a: usize, b: usize) {
        let swap = |x: &mut u16| {
            if *x as usize == a {
                *x = b as u16;
            } else if *x as usize == b {
                *x = a as u16;
            }
        };
        self.hw.map.iter_mut().for_each(swap);
        swap(&mut self.hw.fallback);
        self.pot.map.iter_mut().for_each(swap);
    }

    /// The panel's case as a 28.0 word carried in the 5.23 param domain.
    pub(crate) fn active_word(&self) -> f64 {
        self.active as f64 * LSB
    }

    /// The case the selector picks for simulated inputs: GPIO pin `k` high when bit `k` of `pins`
    /// is set, the pot at `pot` (0..1 of full scale). Mirrors the generated chain: the pins' code
    /// (any high pin adds its bit) through the table; the pot's zone = the thresholds `k/N` it is
    /// strictly above (`max(pot − k/N, 0)` non-zero). `None` in Pin mode (the wire decides).
    pub(crate) fn simulate(&self, pins: u8, pot: f32) -> Option<usize> {
        match self.mode {
            SelectorMode::Panel => Some(self.active as usize),
            SelectorMode::Pin => None,
            SelectorMode::Hardware => {
                let code = (pins as usize) & (self.hw.codes() - 1);
                self.hw.map.get(code).map(|&c| c as usize)
            }
            SelectorMode::Pot => {
                let zones = self.pot.map.len();
                let zone = (1..zones).filter(|&k| pot as f64 > k as f64 / zones as f64).count();
                self.pot.map.get(zone).map(|&c| c as usize)
            }
        }
    }

    /// Whether [`Selector::add_source`] ends in a lookup whose output reads back the case played.
    pub(crate) fn has_lookup(&self) -> bool {
        matches!(self.mode, SelectorMode::Hardware | SelectorMode::Pot)
    }

    /// Engine cells [`Selector::add_source`] adds for `cases` cases (none in Pin mode).
    pub(crate) fn source_cells(&self) -> usize {
        match self.mode {
            SelectorMode::Pin => 0,
            SelectorMode::Panel => 1,
            SelectorMode::Hardware => {
                let n = self.hw.pins.len();
                2 * n + (n > 1) as usize + self.hw.codes() + 1
            }
            SelectorMode::Pot => {
                let zones = self.pot.map.len();
                let t = zones.saturating_sub(1);
                2 + 4 * t + (t > 1) as usize + zones + 1
            }
        }
    }

    /// Add the hidden cells producing the case index (Panel: a DC source; Hardware: the GPIO
    /// chain + lookup) and return their output, or `None` in Pin mode.
    pub(crate) fn add_source(&self, ic: &mut Ic) -> Option<PinRef> {
        let out = |cell, class: &str, rep| PinRef {
            cell,
            pin: sigma100::support::schematic_pin(class, rep, false, 0),
        };
        let link = |ic: &mut Ic, from: PinRef, cell, class: &str, rep, ordinal| {
            ic.connect(
                from,
                PinRef { cell, pin: sigma100::support::schematic_pin(class, rep, true, ordinal) },
            );
        };
        match self.mode {
            SelectorMode::Pin => None,
            SelectorMode::Panel => Some(out(ic.add("DCInpAlg", vec![self.active_word()]), "DCInpAlg", 0)),
            SelectorMode::Hardware | SelectorMode::Pot => {
                let (bits, map): (Vec<PinRef>, &[u16]) = if self.mode == SelectorMode::Hardware {
                    let bits = self
                        .hw
                        .pins
                        .iter()
                        .enumerate()
                        .map(|(k, &pin)| {
                            let gpio = ic.add(sigma100::compile::GPIO_INPUT_CLASS, vec![pin as f64]);
                            let buf = ic.add("BufferAlg", vec![(1u32 << k) as f64 * LSB]);
                            link(
                                ic,
                                out(gpio, sigma100::compile::GPIO_INPUT_CLASS, 0),
                                buf,
                                "BufferAlg",
                                0,
                                0,
                            );
                            out(buf, "BufferAlg", 0)
                        })
                        .collect();
                    (bits, &self.hw.map)
                } else {
                    // Zone = how many of the thresholds k/N the pot is above.
                    let aux = ic.add(sigma100::compile::AUX_ADC_INPUT_CLASS, vec![self.pot.channel as f64]);
                    let pot = out(aux, sigma100::compile::AUX_ADC_INPUT_CLASS, 0);
                    let zero = out(ic.add("DCInpAlg", vec![0.0]), "DCInpAlg", 0);
                    let zones = self.pot.map.len();
                    let bits = (1..zones)
                        .map(|k| {
                            let t = out(ic.add("DCInpAlg", vec![k as f64 / zones as f64]), "DCInpAlg", 0);
                            let sub = ic.add_repeated("SubAlg", Vec::new(), 2);
                            link(ic, pot, sub, "SubAlg", 2, 0);
                            link(ic, t, sub, "SubAlg", 2, 1);
                            let max = ic.add_repeated("MaxAlg", Vec::new(), 2);
                            link(ic, out(sub, "SubAlg", 2), max, "MaxAlg", 2, 0);
                            link(ic, zero, max, "MaxAlg", 2, 1);
                            let buf = ic.add("BufferAlg", vec![LSB]);
                            link(ic, out(max, "MaxAlg", 2), buf, "BufferAlg", 0, 0);
                            out(buf, "BufferAlg", 0)
                        })
                        .collect();
                    (bits, &self.pot.map)
                };
                let code = if bits.len() > 1 {
                    let rep = bits.len() as u16;
                    let add = ic.add_repeated("AdderAlg", Vec::new(), rep);
                    for (k, &b) in bits.iter().enumerate() {
                        link(ic, b, add, "AdderAlg", rep, k);
                    }
                    out(add, "AdderAlg", rep)
                } else {
                    bits[0]
                };
                let rep = map.len() as u16 + 1;
                let dcs: Vec<PinRef> = map
                    .iter()
                    .map(|&c| out(ic.add("DCInpAlg", vec![c as f64 * LSB]), "DCInpAlg", 0))
                    .collect();
                let lookup = ic.add_repeated("DCinputmuxAlg", Vec::new(), rep);
                // Its output is the case being played: a readback tap for the live-lit tabs.
                ic.cells[lookup as usize].tap = true;
                link(ic, code, lookup, "DCinputmuxAlg", rep, 0);
                for (k, &dc) in dcs.iter().enumerate() {
                    link(ic, dc, lookup, "DCinputmuxAlg", rep, k + 1);
                }
                Some(out(lookup, "DCinputmuxAlg", rep))
            }
        }
    }
}

/// The SigmaStudio cell(s) a multiplexer compiles to: the editor's Mux (and each output of a Switch /
/// Case) is mono or stereo, clickless or instant, and its selection comes from the panel or from a
/// signal (a pin, or generated GPIO / pot cells). The two clickless cells run the same crossfade:
/// the Mux Switch takes its selection as a parameter (no pin), the slewed index mux from a select
/// pin. There is no stereo slewed index mux, so a signal-selected clickless stereo mux is two mono
/// ones (L and R) sharing the select.
///
/// | selection | clickless                        | instant                                |
/// |-----------|----------------------------------|----------------------------------------|
/// | panel     | `monoMuxSwSlew` / `StMuxSwSlew`  | DC source → `DCinputmuxAlg` / `…_stereo_Alg` |
/// | signal    | `DCinputmuxAlgSlew` (×2 stereo)  | `DCinputmuxAlg` / `DCinputmux_stereo_Alg` |
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MuxCell {
    pub(crate) class: &'static str,
    pub(crate) repeat: u16,
    /// Cells emitted: 2 for the L / R pair of mono slewed muxes, else 1.
    pub(crate) cells: usize,
    /// Whether the cell takes its selection on a select pin (its input 0).
    pub(crate) select: bool,
    /// Channels per cell input (2 for the stereo cells).
    pub(crate) width: usize,
}

impl MuxCell {
    pub(crate) fn new(stereo: bool, clickless: bool, panel: bool, cases: usize) -> MuxCell {
        let n = cases as u16;
        let (class, repeat, cells, select, width) = match (clickless, panel, stereo) {
            (true, true, false) => ("monoMuxSwSlew", n, 1, false, 1),
            (true, true, true) => ("StMuxSwSlew", n, 1, false, 2),
            (true, false, false) => ("DCinputmuxAlgSlew", n + 1, 1, true, 1),
            (true, false, true) => ("DCinputmuxAlgSlew", n + 1, 2, true, 1),
            (false, _, false) => ("DCinputmuxAlg", n + 1, 1, true, 1),
            (false, _, true) => ("DCinputmux_stereo_Alg", n, 1, true, 2),
        };
        MuxCell { class, repeat, cells, select, width }
    }

    /// The cell (index into the emitted cells) and input ordinal carrying channel `ch` of input `k`.
    pub(crate) fn data(&self, k: usize, ch: usize) -> (usize, usize) {
        if self.cells == 2 {
            (ch, k + 1)
        } else {
            (0, self.select as usize + k * self.width + ch)
        }
    }

    /// The cell and output ordinal of output channel `ch`.
    pub(crate) fn output(&self, ch: usize) -> (usize, usize) {
        if self.cells == 2 {
            (ch, 0)
        } else {
            (0, ch)
        }
    }

    /// The cell's parameters: SigmaStudio's defaults, with the panel's choice `active` (a 28.0
    /// word in the 5.23 domain) as the Mux Switch's selection.
    pub(crate) fn params(&self, active: f64) -> Vec<f64> {
        let layout = sigma100::support::param_layout(self.class, self.repeat);
        let mut p = vec![0.0; layout.names.len()];
        layout.apply(&layout.defaults(), params::Ctx::new(FS, self.repeat), &mut p, true);
        if !self.select {
            if let Some(w) = p.first_mut() {
                *w = active;
            }
        }
        p
    }

    /// Engine pin of input ordinal `ordinal` / output ordinal `ordinal`.
    pub(crate) fn pin(&self, is_input: bool, ordinal: usize) -> u16 {
        sigma100::support::schematic_pin(self.class, self.repeat, is_input, ordinal)
    }
}

/// The selector settings UI shared by switches and index muxes: mode, then (Hardware) the pins,
/// encoding and mapping table. Edits `sel` in place; returns whether anything changed. The Panel
/// mode's case choice is the caller's (its case list).
pub(crate) fn selector_ui(
    ui: &mut egui::Ui,
    salt: u32,
    sel: &mut Selector,
    cases: usize,
    case_name: &dyn Fn(usize) -> String,
    pins: &PinCtx,
) -> bool {
    let before = sel.clone();
    egui::Grid::new(("sel_mode", salt)).num_columns(2).show(ui, |ui| {
        ui.label("Selector");
        egui::ComboBox::from_id_salt(("sel_mode_cb", salt)).selected_text(sel.mode.label()).show_ui(ui, |ui| {
            ui.selectable_value(&mut sel.mode, SelectorMode::Panel, SelectorMode::Panel.label()).on_hover_text(
                "Chosen here; a parameter, so Live / safeload switch it on the running DSP without reloading",
            );
            ui.selectable_value(&mut sel.mode, SelectorMode::Pin, SelectorMode::Pin.label()).on_hover_text(
                "A first input pin: the index as an integer in 28.0 format (0 = the first), e.g. from a DC \
                 source or your own logic",
            );
            ui.selectable_value(&mut sel.mode, SelectorMode::Hardware, SelectorMode::Hardware.label())
                .on_hover_text(
                    "Read from up to 3 GPIO (MP) pins through a mapping table; the cells reading them are \
                     generated when compiling",
                );
            ui.selectable_value(&mut sel.mode, SelectorMode::Pot, SelectorMode::Pot.label()).on_hover_text(
                "A pot / control voltage on an auxiliary ADC, cut into equal zones (one per case); the cells \
                 reading it are generated when compiling",
            );
        });
        ui.end_row();
    });
    match sel.mode {
        SelectorMode::Hardware => hardware_ui(ui, salt, &mut sel.hw, cases, case_name, pins),
        SelectorMode::Pot => pot_ui(ui, salt, &mut sel.pot, cases, case_name, pins),
        _ => {}
    }
    sel.sanitize(cases);
    *sel != before
}

/// A GPIO pin drop-down whose entries show each MP pin's configured role, the serial role the
/// design uses on it and the other blocks reading it (`taken` = pins this block already uses).
pub(crate) fn gpio_pin_picker(
    ui: &mut egui::Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    pin: &mut u8,
    taken: &[u8],
    pins: &PinCtx,
) {
    egui::ComboBox::from_id_salt(salt)
        .selected_text(format!("MP{pin}"))
        .width(70.0)
        .truncate()
        .show_ui(ui, |ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            for q in 0..12u8 {
                let busy = pins.pins.get(q as usize).is_some_and(|c| c.serial_busy.is_some());
                let text = egui::RichText::new(pins.describe(q));
                let text = if busy { text.color(Color32::from_rgb(235, 175, 60)) } else { text };
                ui.add_enabled_ui(!taken.contains(&q), |ui| ui.selectable_value(pin, q, text));
            }
        })
        .response
        .on_hover_text(pins.describe(*pin));
}

/// An aux-ADC channel drop-down; each entry names the channel's MP pin and its role.
pub(crate) fn aux_channel_picker(
    ui: &mut egui::Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    ch: &mut u8,
    pins: &PinCtx,
) {
    let entry = |c: u8| format!("Channel {c} — {}", pins.describe(AUX_ADC_PINS[c as usize]));
    egui::ComboBox::from_id_salt(salt)
        .selected_text(format!("Channel {ch} (MP{})", AUX_ADC_PINS[(*ch).min(3) as usize]))
        .width(130.0)
        .truncate()
        .show_ui(ui, |ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            for c in 0..4u8 {
                ui.selectable_value(ch, c, entry(c));
            }
        })
        .response
        .on_hover_text(format!("{}\nChannel → pin per the ADAU1701 datasheet.", entry((*ch).min(3))));
}

/// Say so when the pin settings a picker makes won't reach the board.
fn emit_warning(ui: &mut egui::Ui, pins: &PinCtx) {
    if !pins.emit {
        ui.label(
            egui::RichText::new(
                "⚠ Hardware registers aren't emitted (Device › Hardware Configuration): the board keeps its \
                 own pin setup.",
            )
            .color(Color32::from_rgb(235, 175, 60))
            .small(),
        );
    }
}

fn pot_ui(
    ui: &mut egui::Ui,
    salt: u32,
    pot: &mut PotSelect,
    cases: usize,
    case_name: &dyn Fn(usize) -> String,
    pins: &PinCtx,
) {
    egui::Grid::new(("sel_pot", salt)).num_columns(2).show(ui, |ui| {
        ui.label("Aux ADC");
        aux_channel_picker(ui, ("sel_pot_ch", salt), &mut pot.channel, pins);
        ui.end_row();
    });
    ui.label(
        egui::RichText::new(
            "Picking a channel sets its pin to Aux ADC and enables the control ADC (Device › Hardware \
             Configuration). No hysteresis: a pot resting on a zone edge may flip between two cases.",
        )
        .weak()
        .small(),
    );
    emit_warning(ui, pins);
    pot.sanitize(cases);
    ui.label(egui::RichText::new("Zones (pot position)").small());
    egui::Grid::new(("sel_pot_map", salt)).num_columns(2).striped(true).show(ui, |ui| {
        let n = pot.map.len().max(1);
        for z in 0..pot.map.len() {
            let (lo, hi) = (100 * z / n, 100 * (z + 1) / n);
            ui.label(egui::RichText::new(format!("{lo:>3}–{hi}%")).monospace());
            let mut c = pot.map[z] as usize;
            egui::ComboBox::from_id_salt(("sel_pot_cb", salt, z)).selected_text(case_name(c)).show_ui(
                ui,
                |ui| {
                    for k in 0..cases {
                        ui.selectable_value(&mut c, k, case_name(k));
                    }
                },
            );
            pot.map[z] = c as u16;
            ui.end_row();
        }
    });
}

fn hardware_ui(
    ui: &mut egui::Ui,
    salt: u32,
    hw: &mut HwSelect,
    cases: usize,
    case_name: &dyn Fn(usize) -> String,
    pins: &PinCtx,
) {
    let mut remove = None;
    egui::Grid::new(("sel_pins", salt)).num_columns(3).show(ui, |ui| {
        for k in 0..hw.pins.len() {
            ui.label(format!("Bit {k}"));
            let mut p = hw.pins[k];
            let taken: Vec<u8> =
                hw.pins.iter().enumerate().filter(|&(j, _)| j != k).map(|(_, &x)| x).collect();
            gpio_pin_picker(ui, ("sel_pin", salt, k), &mut p, &taken, pins);
            hw.pins[k] = p;
            if ui
                .add_enabled(hw.pins.len() > 1, egui::Button::new("×").small())
                .on_hover_text("Remove this pin")
                .clicked()
            {
                remove = Some(k);
            }
            ui.end_row();
        }
    });
    if let Some(k) = remove {
        hw.pins.remove(k);
    }
    if hw.pins.len() < MAX_HW_PINS
        && ui.small_button("+ Add pin").on_hover_text("Up to 3 pins (8 codes)").clicked()
    {
        let free = (0..12u8).find(|q| !hw.pins.contains(q) && ![0, 1, 4, 5].contains(q)).unwrap_or(0);
        hw.pins.push(free);
    }
    ui.label(
        egui::RichText::new(
            "Picking a pin sets it to GPIO input (debounced) in Device › Hardware Configuration. Any \
             non-zero level counts as high.",
        )
        .weak()
        .small(),
    );
    emit_warning(ui, pins);
    egui::Grid::new(("sel_enc", salt)).num_columns(2).show(ui, |ui| {
        ui.label("Encoding");
        let mut enc = hw.encoding;
        egui::ComboBox::from_id_salt(("sel_enc_cb", salt)).selected_text(enc.label()).show_ui(ui, |ui| {
            for e in Encoding::ALL {
                ui.selectable_value(&mut enc, e, e.label());
            }
        });
        if enc != hw.encoding {
            hw.encoding = enc;
            hw.map.clear(); // re-derived from the preset (Custom starts from binary)
        }
        ui.end_row();
        if matches!(hw.encoding, Encoding::OneHot | Encoding::Priority) {
            ui.label(if hw.encoding == Encoding::OneHot { "Otherwise" } else { "No pin high" });
            let mut fb = hw.fallback as usize;
            egui::ComboBox::from_id_salt(("sel_fb", salt)).selected_text(case_name(fb)).show_ui(ui, |ui| {
                for c in 0..cases {
                    ui.selectable_value(&mut fb, c, case_name(c));
                }
            });
            hw.fallback = fb as u16;
            ui.end_row();
        }
    });
    if hw.map.len() != hw.codes() {
        hw.sanitize(cases);
    }
    ui.label(egui::RichText::new("Mapping (H = high, L = low)").small());
    egui::Grid::new(("sel_map", salt)).num_columns(2).striped(true).show(ui, |ui| {
        let head: Vec<String> = hw.pins.iter().rev().map(|p| format!("MP{p}")).collect();
        ui.label(egui::RichText::new(head.join(" ")).small().monospace());
        ui.label(egui::RichText::new("Selects").small());
        ui.end_row();
        for code in 0..hw.codes() {
            ui.label(egui::RichText::new(hw.code_text(code)).monospace());
            let mut c = hw.map[code] as usize;
            egui::ComboBox::from_id_salt(("sel_map_cb", salt, code)).selected_text(case_name(c)).show_ui(
                ui,
                |ui| {
                    for k in 0..cases {
                        ui.selectable_value(&mut c, k, case_name(k));
                    }
                },
            );
            if c != hw.map[code] as usize {
                hw.map[code] = c as u16;
                hw.encoding = Encoding::Custom;
            }
            ui.end_row();
        }
    });
}

impl App {
    /// Set index mux `i`'s selector. Hiding its select pin (Panel / GPIO) drops the wire on it and
    /// moves the other inputs' wires down one pin; showing it moves them back up.
    pub(crate) fn set_mux_selector(&mut self, i: usize, sel: Selector) {
        let node = &mut self.nodes[i];
        if node.index_mux().is_none() || node.selector.as_ref() == Some(&sel) {
            return;
        }
        let was = node.select_shown();
        node.selector = Some(sel);
        node.sanitize_selector();
        let now = node.select_shown();
        if now < was {
            self.wires.retain(|w| w.to != (i, 0));
            for w in self.wires.iter_mut().filter(|w| w.to.0 == i) {
                w.to.1 -= 1;
            }
        } else if now > was {
            for w in self.wires.iter_mut().filter(|w| w.to.0 == i) {
                w.to.1 += 1;
            }
        }
        self.compile();
    }

    /// An index mux's inputs (named; in Panel mode, the selected one) and its selector.
    pub(crate) fn mux_selector_properties(&mut self, ui: &mut egui::Ui, i: usize) {
        let node = &self.nodes[i];
        let cases = node.mux_cases();
        let mut sel =
            node.selector.clone().unwrap_or_else(|| Selector { mode: node.mux_mode(), ..Default::default() });
        sel.sanitize(cases.max(1)); // compare like with like: the UI sanitizes its copy
        let panel = sel.mode == SelectorMode::Panel;
        ui.strong("Inputs");
        let mut pick = None;
        for k in 0..cases {
            ui.horizontal(|ui| {
                let on = panel && sel.active as usize == k;
                let tip = match sel.mode {
                    SelectorMode::Panel => {
                        "Pass this input to the output (a parameter: Live switches it without reloading)"
                    }
                    SelectorMode::Pin => "The Select pin chooses the input",
                    SelectorMode::Hardware => "The GPIO pins choose the input",
                    SelectorMode::Pot => "The pot chooses the input",
                };
                if ui
                    .add_enabled(panel, egui::RadioButton::new(on, ""))
                    .on_hover_text(tip)
                    .on_disabled_hover_text(tip)
                    .clicked()
                {
                    pick = Some(k);
                }
                let node = &mut self.nodes[i];
                let mut name = node.input_labels.get(k).cloned().unwrap_or_default();
                let edit = egui::TextEdit::singleline(&mut name)
                    .hint_text(format!("Input {}", k + 1))
                    .desired_width(ui.available_width());
                if ui.add(edit).changed() {
                    if node.input_labels.len() <= k {
                        node.input_labels.resize(k + 1, String::new());
                    }
                    node.input_labels[k] = name;
                }
            });
        }
        let mut new = sel.clone();
        if let Some(k) = pick {
            new.active = k as u16;
        }
        let names: Vec<String> = (0..cases).map(|k| self.nodes[i].mux_input_name(k)).collect();
        let name = |k: usize| names.get(k).cloned().unwrap_or_else(|| format!("Input {}", k + 1));
        let pins = self.pin_ctx(i);
        selector_ui(ui, self.nodes[i].id, &mut new, cases.max(1), &name, &pins);
        if new != sel {
            self.set_mux_selector(i, new);
            self.configure_pins_for(i);
        }
        self.simulate_ui(ui, i, &name);
        self.hw_notes_ui(ui, i);
        let extra = match self.nodes[i].selector.as_ref().map(|s| s.mode) {
            Some(SelectorMode::Panel) if self.nodes[i].hidden_source_cells() == 0 => {
                " The choice is the cell's own parameter (SigmaStudio's Mux Switch).".to_string()
            }
            Some(SelectorMode::Panel) => " A DC source (the selected input) drives its select.".to_string(),
            Some(SelectorMode::Hardware) => format!(
                " {} generated cells (GPIO reads, buffers, lookup) drive its select.",
                self.nodes[i].hidden_source_cells()
            ),
            Some(SelectorMode::Pot) => format!(
                " {} generated cells (aux-ADC read, zone thresholds, lookup) drive its select.",
                self.nodes[i].hidden_source_cells()
            ),
            _ => String::new(),
        };
        ui.label(egui::RichText::new(format!("Index 0 = the first input.{extra}")).weak().small());
        ui.separator();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hw(pins: &[u8], encoding: Encoding, cases: usize) -> HwSelect {
        let mut h = HwSelect { pins: pins.to_vec(), encoding, map: Vec::new(), fallback: 0 };
        h.sanitize(cases);
        h
    }

    #[test]
    fn presets_fill_the_mapping_table() {
        assert_eq!(hw(&[2, 3], Encoding::Binary, 3).map, vec![0, 1, 2, 2], "out of range → last case");
        assert_eq!(hw(&[2, 3, 6], Encoding::OneHot, 4).map, vec![0, 0, 1, 0, 2, 0, 0, 0]);
        let mut p = hw(&[2, 3, 6], Encoding::Priority, 4);
        p.fallback = 3;
        p.sanitize(4);
        assert_eq!(p.map, vec![3, 0, 1, 0, 2, 0, 1, 0]);
        // A custom table keeps its entries when cases or pins change.
        let mut c = hw(&[2], Encoding::Custom, 2);
        c.map = vec![1, 0];
        c.pins.push(3);
        c.sanitize(2);
        assert_eq!(c.map, vec![1, 0, 1, 1]);
        // Bad pins are dropped; never none.
        assert_eq!(hw(&[2, 2, 40, 3, 6, 7], Encoding::Binary, 2).pins, vec![2, 3, 6]);
        assert_eq!(hw(&[], Encoding::Binary, 2).pins, vec![2]);
    }

    fn test_app(tag: &str) -> (App, std::path::PathBuf) {
        let cfg = std::env::temp_dir().join(format!("adau-editor-test-sel-{tag}-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &cfg);
        (App::new(), cfg)
    }

    fn add(app: &mut App, kind: Kind, x: f32) -> usize {
        app.add_node_at(kind, Pos2::new(x, 0.0));
        app.nodes.len() - 1
    }

    fn program(app: &App) -> sigma100::compile::CompiledProgram {
        sigma100::compile::compile_ic(&app.build_ic()).expect("compiles")
    }

    /// In ch0..2 → index mux (3 inputs) → Out, through every selector mode.
    #[test]
    fn index_mux_selector_modes() {
        let (mut app, cfg) = test_app("mux");
        let inp = add(&mut app, Kind::In { mode: InMode::I2s }, 0.0);
        let mux = add(&mut app, Kind::Cell("DCinputmuxAlg".into()), 200.0);
        app.apply_repeat(mux, 4); // select + 3 inputs
        let out = add(&mut app, Kind::Out { digout: 8 }, 400.0);
        let dc = add(&mut app, Kind::Cell("DCInpAlg".into()), -200.0);
        let w = |app: &mut App, from, to| {
            app.wires.push(Wire { from, to, elbow: true, bend: None, route: Vec::new() })
        };
        w(&mut app, (dc, 0), (mux, 0));
        for k in 0..3 {
            w(&mut app, (inp, k), (mux, k + 1));
        }
        w(&mut app, (mux, 0), (out, 0));
        assert_eq!((app.nodes[mux].ins, app.nodes[mux].mux_cases()), (4, 3));
        // Whether input channel k drives the mux's data input k (its pins 3..5; 2 = select).
        let ic_drivers = |app: &App| {
            let ic = app.build_ic();
            let m = app.engine_ids()[mux].unwrap();
            assert_eq!(ic.cells[m as usize].cell_type, "DCinputmuxAlg");
            let input = app.engine_ids()[inp].unwrap();
            (1..=3u16)
                .map(|k| {
                    ic.nets
                        .iter()
                        .any(|n| n.from.cell == input && n.to.contains(&PinRef { cell: m, pin: k + 2 }))
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(ic_drivers(&app), vec![true; 3]);
        // Panel: the select pin goes (with its wire), the inputs keep their sources.
        app.set_mux_selector(mux, Selector { mode: SelectorMode::Panel, active: 1, ..Default::default() });
        assert_eq!(app.nodes[mux].ins, 3);
        assert!(!app.wires.iter().any(|w| w.from.0 == dc));
        assert_eq!(ic_drivers(&app), vec![true; 3]);
        let a = program(&app);
        let mut sel = app.nodes[mux].selector.clone().unwrap();
        sel.active = 2;
        app.set_mux_selector(mux, sel.clone());
        let b = program(&app);
        assert_eq!(a.program, b.program, "the panel choice is a parameter");
        assert_ne!(a.params, b.params);
        assert!(app.nodes[mux].pin_meta(true, 2).0.starts_with('▶'), "the selected input is marked");
        // GPIO: still no select pin; the table is parameters only.
        sel.mode = SelectorMode::Hardware;
        sel.hw.pins = vec![2, 3];
        app.set_mux_selector(mux, sel.clone());
        assert_eq!(app.nodes[mux].ins, 3);
        assert_eq!(ic_drivers(&app), vec![true; 3]);
        let c = program(&app);
        let mut sel = app.nodes[mux].selector.clone().unwrap();
        sel.hw.encoding = Encoding::OneHot;
        app.set_mux_selector(mux, sel);
        assert_eq!(program(&app).program, c.program);
        // Named inputs show on the block; save / reload keeps everything.
        app.nodes[mux].input_labels = vec!["ADC".into()];
        assert_eq!(app.nodes[mux].pin_meta(true, 0).0, "ADC");
        let id = app.nodes[mux].id;
        let bytes = app.to_doc().to_bytes();
        app.restore_snapshot(&bytes);
        let mux = app.node_index(id).unwrap();
        assert_eq!(app.nodes[mux].ins, 3);
        assert_eq!(app.nodes[mux].input_labels, vec!["ADC".to_string()]);
        assert_eq!(app.nodes[mux].selector.as_ref().unwrap().hw.encoding, Encoding::OneHot);
        // Back to the pin: the inputs move up again, the select pin is free.
        let mut sel = app.nodes[mux].selector.clone().unwrap();
        sel.mode = SelectorMode::Pin;
        app.set_mux_selector(mux, sel);
        assert_eq!(app.nodes[mux].ins, 4);
        assert!(!app.wires.iter().any(|w| w.to == (mux, 0)));
        assert_eq!(ic_drivers(&app), vec![true; 3]);
        // Mono ↔ stereo keeps the selector.
        let mut sel = app.nodes[mux].selector.clone().unwrap();
        sel.mode = SelectorMode::Panel;
        app.set_mux_selector(mux, sel);
        app.swap_class(mux, "DCinputmux_stereo_Alg");
        assert_eq!(app.nodes[mux].selector.as_ref().unwrap().mode, SelectorMode::Panel);
        program(&app);
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// SigmaStudio export flattens the generated cells. A panel selector exports whole (and imports
    /// back to the same program); the GPIO read has no SigmaStudio template yet, so it is left out
    /// with a note and the rest (buffers, lookup, mux) still exports and compiles.
    #[test]
    fn selectors_export_flattened() {
        use sigma100::dspproj;
        let (mut app, cfg) = test_app("export");
        let inp = add(&mut app, Kind::In { mode: InMode::I2s }, 0.0);
        let mux = add(&mut app, Kind::Cell("DCinputmuxAlgSlew".into()), 200.0);
        let out = add(&mut app, Kind::Out { digout: 8 }, 400.0);
        app.set_mux_selector(mux, Selector { mode: SelectorMode::Panel, active: 1, ..Default::default() });
        for k in 0..2 {
            app.wires.push(Wire { from: (inp, k), to: (mux, k), elbow: true, bend: None, route: Vec::new() });
        }
        app.wires.push(Wire { from: (mux, 0), to: (out, 0), elbow: true, bend: None, route: Vec::new() });
        let p = app.dspproj_project();
        let e = dspproj::export(&p, "panel").unwrap();
        assert!(!e.warnings.iter().any(|w| w.contains("left out")), "{:?}", e.warnings);
        let back = dspproj::import(&e.bytes).unwrap();
        let (a, b) = (
            sigma100::compile::compile_ic(&p.ic()).unwrap(),
            sigma100::compile::compile_ic(&back.ic()).unwrap(),
        );
        assert_eq!(a.program, b.program);
        assert_eq!(a.params, b.params);
        let mut sel = app.nodes[mux].selector.clone().unwrap();
        sel.mode = SelectorMode::Hardware;
        app.set_mux_selector(mux, sel);
        let e = dspproj::export(&app.dspproj_project(), "gpio").unwrap();
        assert!(
            e.warnings.iter().any(|w| w.contains(sigma100::compile::GPIO_INPUT_CLASS)),
            "{:?}",
            e.warnings
        );
        let back = dspproj::import(&e.bytes).unwrap();
        sigma100::compile::compile_ic(&back.ic()).expect("the exported rest compiles");
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// The selector's generated cells feeding a DAC, compiled.
    fn sel_program(sel: &Selector) -> sigma100::compile::CompiledProgram {
        let mut ic = Ic::new();
        let src = sel.add_source(&mut ic).expect("a source");
        assert_eq!(ic.cells.len(), sel.source_cells());
        let out = ic.add_boundary("ICSigma100Out", sigma100::schematic::Boundary::Out { digout: 8 });
        ic.connect(src, PinRef { cell: out, pin: 1 });
        sigma100::compile::compile_ic(&ic).expect("compiles")
    }

    #[test]
    fn every_encoding_compiles_and_the_table_is_parameters_only() {
        for (pins, enc) in [
            (&[2u8][..], Encoding::Binary),
            (&[2, 3][..], Encoding::Binary),
            (&[2, 3, 6][..], Encoding::OneHot),
            (&[2, 3, 6][..], Encoding::Priority),
        ] {
            let program = |sel: &Selector| {
                let mut ic = Ic::new();
                let src = sel.add_source(&mut ic).expect("a source");
                assert_eq!(ic.cells.len(), sel.source_cells());
                let out = ic.add_boundary("ICSigma100Out", sigma100::schematic::Boundary::Out { digout: 8 });
                ic.connect(src, PinRef { cell: out, pin: 1 });
                sigma100::compile::compile_ic(&ic).expect("compiles")
            };
            let mut sel = Selector {
                mode: SelectorMode::Hardware,
                active: 0,
                hw: hw(pins, enc, 4),
                ..Default::default()
            };
            let a = program(&sel);
            sel.hw.map.iter_mut().for_each(|c| *c = 3 - *c);
            sel.hw.encoding = Encoding::Custom;
            let b = program(&sel);
            assert_eq!(a.program, b.program, "{pins:?} {enc:?}");
            assert_ne!(a.params, b.params);
            let cost: usize = a.cell_cost.iter().map(|c| c.instructions as usize).sum();
            eprintln!(
                "GPIO {} pin(s) {enc:?}: {} cells, {cost} instructions incl. the DAC route",
                pins.len(),
                sel.source_cells()
            );
        }
        // A pot in 2..5 zones: thresholds and the zone table are parameters only.
        for zones in [2usize, 3, 5] {
            let mut sel = Selector { mode: SelectorMode::Pot, ..Default::default() };
            sel.pot.channel = 1;
            sel.sanitize(zones);
            assert_eq!(sel.pot.map, (0..zones as u16).collect::<Vec<_>>());
            let a = sel_program(&sel);
            sel.pot.map.reverse();
            let b = sel_program(&sel);
            assert_eq!(a.program, b.program, "{zones} zones");
            assert_ne!(a.params, b.params);
            let cost: usize = a.cell_cost.iter().map(|c| c.instructions as usize).sum();
            eprintln!(
                "pot {zones} zones: {} cells, {cost} instructions incl. the DAC route",
                sel.source_cells()
            );
        }
        // Panel: one DC source.
        let sel = Selector::default();
        let p = sel_program(&sel);
        eprintln!(
            "panel: 1 cell, {} instructions incl. the DAC route",
            p.cell_cost.iter().map(|c| c.instructions as usize).sum::<usize>()
        );
    }

    /// In → Mux (`class`, 3 inputs, `sel`) → one DAC per output; the mux node.
    fn mux_project(app: &mut App, class: &str, sel: Selector) -> usize {
        let inp = add(app, Kind::In { mode: InMode::I2s }, 0.0);
        // A pin selector's source first (SigmaStudio compiles sources before what they feed).
        let dc = (sel.mode == SelectorMode::Pin).then(|| {
            let dc = add(app, Kind::Cell("DCInpAlg".into()), -200.0);
            app.nodes[dc].params = vec![LSB];
            dc
        });
        let mux = add(app, Kind::Cell(class.into()), 200.0);
        app.apply_repeat(mux, mux_repeat_for(class, 3));
        app.set_mux_selector(mux, sel);
        let shown = app.nodes[mux].select_shown();
        if let Some(dc) = dc {
            app.wires.push(Wire { from: (dc, 0), to: (mux, 0), elbow: true, bend: None, route: Vec::new() });
        }
        let width = mux_width(class);
        for p in 0..3 * width {
            app.wires.push(Wire {
                from: (inp, p),
                to: (mux, p + shown),
                elbow: true,
                bend: None,
                route: Vec::new(),
            });
        }
        for ch in 0..width {
            let out = add(app, Kind::Out { digout: 8 + ch as u16 }, 400.0);
            app.wires.push(Wire {
                from: (mux, ch),
                to: (out, 0),
                elbow: true,
                bend: None,
                route: Vec::new(),
            });
        }
        mux
    }

    /// One Mux in the toolbox: mono / stereo × clickless or not × every selector mode compiles to
    /// the SigmaStudio cell(s) `MuxCell` names, with every input channel wired to its data input.
    #[test]
    fn mux_combinations_compile_to_the_expected_cells() {
        let modes = [
            Selector { mode: SelectorMode::Panel, active: 1, ..Default::default() },
            Selector::pin(),
            Selector {
                mode: SelectorMode::Hardware,
                hw: HwSelect { pins: vec![2], ..Default::default() },
                ..Default::default()
            },
            Selector { mode: SelectorMode::Pot, ..Default::default() },
        ];
        for class in ["DCinputmuxAlg", "monoMuxSwSlew", "DCinputmux_stereo_Alg", "StMuxSwSlew"] {
            for sel in &modes {
                let (mut app, cfg) = test_app("combo");
                let mux = mux_project(&mut app, class, sel.clone());
                let node = &app.nodes[mux];
                assert_eq!(node.mux_cases(), 3, "{class} {:?}", sel.mode);
                let (m, _) = node.mux_emit().unwrap();
                let want = MuxCell::new(
                    is_stereo_mux(class),
                    is_clickless_mux(class),
                    sel.mode == SelectorMode::Panel,
                    3,
                );
                assert_eq!(m, want);
                let ic = app.build_ic();
                let cells: Vec<_> =
                    ic.cells.iter().filter(|c| c.cell_type == m.class && c.id as usize >= 1).collect();
                // (The pot / GPIO lookup is an instant index mux too: count the ones the node owns.)
                let owners = app.cell_owners();
                let own: Vec<u32> = cells
                    .iter()
                    .filter(|c| owners[c.id as usize] == mux && c.repeat == m.repeat)
                    .map(|c| c.id)
                    .collect();
                assert!(own.len() >= m.cells, "{class} {:?}: {own:?}", sel.mode);
                let own = &own[own.len() - m.cells..];
                // Panel + clickless: the Mux Switch selects by parameter, nothing generated.
                let dc_sources = ic.cells.iter().filter(|c| c.cell_type == "DCInpAlg").count();
                if sel.mode == SelectorMode::Panel {
                    assert_eq!(dc_sources, !is_clickless_mux(class) as usize, "{class}");
                }
                // Every input channel reaches its data input.
                let input = app.engine_ids()[0].unwrap();
                for k in 0..3 {
                    for ch in 0..mux_width(class) {
                        let (c, o) = m.data(k, ch);
                        let to = PinRef { cell: own[c], pin: m.pin(true, o) };
                        let from = (k * mux_width(class) + ch) as u16 + 1;
                        assert!(
                            ic.nets
                                .iter()
                                .any(|n| n.from == PinRef { cell: input, pin: from } && n.to.contains(&to)),
                            "{class} {:?}: input {k} ch {ch}",
                            sel.mode
                        );
                    }
                }
                // Signal selectors reach every cell's select pin.
                if m.select {
                    for &c in own {
                        let to = PinRef { cell: c, pin: m.pin(true, 0) };
                        assert!(ic.nets.iter().any(|n| n.to.contains(&to)), "{class} {:?}: select", sel.mode);
                    }
                }
                let a = program(&app);
                // The panel choice is one parameter word: no reload.
                if sel.mode == SelectorMode::Panel {
                    let mut s = app.nodes[mux].selector.clone().unwrap();
                    s.active = 2;
                    app.set_mux_selector(mux, s);
                    let b = program(&app);
                    assert_eq!(a.program, b.program, "{class}");
                    assert_eq!(a.params.iter().zip(&b.params).filter(|(x, y)| x != y).count(), 1, "{class}");
                }
                let _ = std::fs::remove_dir_all(cfg);
            }
        }
    }

    /// Clickless on / off and mono / stereo are class swaps: inputs, wires and selector stay.
    #[test]
    fn toggling_clickless_and_channels_keeps_wires_and_selector() {
        let (mut app, cfg) = test_app("swap");
        let sel = Selector {
            mode: SelectorMode::Hardware,
            hw: HwSelect { pins: vec![2, 3], ..Default::default() },
            ..Default::default()
        };
        let mux = mux_project(&mut app, "DCinputmuxAlg", sel.clone());
        let wires = app.wires.len();
        for class in
            ["monoMuxSwSlew", "StMuxSwSlew", "DCinputmux_stereo_Alg", "monoMuxSwSlew", "DCinputmuxAlg"]
        {
            app.swap_class(mux, class);
            let n = &app.nodes[mux];
            assert_eq!(n.mux_cases(), 3, "{class}");
            assert_eq!(
                n.selector.as_ref().map(|s| (s.mode, s.hw.pins.clone())),
                Some((sel.mode, sel.hw.pins.clone()))
            );
            // Mono → stereo keeps every wire (the R pins start unwired); stereo → mono drops none of the L ones.
            assert!(app.wires.len() >= wires - 1, "{class}: {} wires", app.wires.len());
            program(&app);
        }
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// Projects with the slewed index mux load as a clickless Mux and compile the same; one whose
    /// slew rate was changed keeps it. A Mux Switch with no saved selector selects by its parameter.
    #[test]
    fn slewed_index_mux_and_mux_switch_load_as_muxes() {
        let (mut app, cfg) = test_app("fold");
        let mux = mux_project(&mut app, "DCinputmuxAlg", Selector::pin());
        app.swap_class(mux, "monoMuxSwSlew");
        let before = program(&app);
        // The same project as an older file would have it: a DCinputmuxAlgSlew node.
        let mut doc = app.to_doc();
        let d = doc.nodes.iter_mut().find(|n| n.id == app.nodes[mux].id).unwrap();
        let (m, params) = app.nodes[mux].mux_emit().unwrap();
        d.kind = project::KindDoc::Cell { class: m.class.into() };
        d.repeat = m.repeat;
        d.params = params;
        d.selector = None;
        let id = d.id;
        app.restore_snapshot(&doc.to_bytes());
        let i = app.node_index(id).unwrap();
        assert_eq!(app.nodes[i].index_mux(), Some("monoMuxSwSlew"), "folded");
        assert_eq!(app.nodes[i].mux_mode(), SelectorMode::Pin);
        let after = program(&app);
        assert_eq!(before.program, after.program);
        assert_eq!(before.params, after.params);
        // A changed slew rate keeps the slewed index mux.
        let d = doc.nodes.iter_mut().find(|n| n.id == id).unwrap();
        let layout = sigma100::support::param_layout("DCinputmuxAlgSlew", d.repeat);
        layout.apply(&[16.0], params::Ctx::new(FS, d.repeat), &mut d.params, true);
        app.restore_snapshot(&doc.to_bytes());
        let i = app.node_index(id).unwrap();
        assert_eq!(app.nodes[i].index_mux(), Some("DCinputmuxAlgSlew"));
        assert_ne!(program(&app).params, before.params, "its own rate");
        // A Mux Switch saved without a selector: the panel, at its own Select word.
        let d = doc.nodes.iter_mut().find(|n| n.id == id).unwrap();
        d.kind = project::KindDoc::Cell { class: "StMuxSwSlew".into() };
        d.repeat = 3;
        d.params = vec![2.0 * LSB];
        d.controls = Vec::new();
        doc.wires.retain(|w| w.to.node != id);
        app.restore_snapshot(&doc.to_bytes());
        let i = app.node_index(id).unwrap();
        assert_eq!(app.nodes[i].mux_mode(), SelectorMode::Panel);
        assert_eq!(app.nodes[i].selector.as_ref().unwrap().active, 2);
        assert_eq!((app.nodes[i].ins, app.nodes[i].outs), (6, 2));
        program(&app);
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// A clickless stereo Mux on a signal selector exports as two mono slewed muxes and imports
    /// back to the same program; the panel one exports as SigmaStudio's stereo Mux Switch.
    #[test]
    fn clickless_stereo_mux_exports() {
        use sigma100::dspproj;
        for sel in [Selector::pin(), Selector { mode: SelectorMode::Panel, active: 1, ..Default::default() }]
        {
            let (mut app, cfg) = test_app("stexport");
            mux_project(&mut app, "StMuxSwSlew", sel.clone());
            let p = app.dspproj_project();
            let e = dspproj::export(&p, "stmux").unwrap();
            assert!(!e.warnings.iter().any(|w| w.contains("left out")), "{:?}", e.warnings);
            let back = dspproj::import(&e.bytes).unwrap();
            let (a, b) = (
                sigma100::compile::compile_ic(&p.ic()).unwrap(),
                sigma100::compile::compile_ic(&back.ic()).unwrap(),
            );
            assert_eq!(a.program, b.program, "{:?}", sel.mode);
            assert_eq!(a.params, b.params, "{:?}: {:?}", sel.mode, e.warnings);
            // And through the editor's importer: the same program again.
            let (doc, _) = crate::import::document_from_import(&back, false);
            let (mut re, cfg2) = test_app("stexport-re");
            re.apply_doc(doc);
            assert_eq!(program(&re).program, a.program, "{:?}", sel.mode);
            let _ = std::fs::remove_dir_all(cfg);
            let _ = std::fs::remove_dir_all(cfg2);
        }
    }
}
