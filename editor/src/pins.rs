//! The ADAU1701's multipurpose (MP) pins as the design uses them: which blocks read which pin
//! (GPIO selectors, pot selectors, GPIO / aux-ADC input cells), which serial roles the design
//! needs, the hardware-configuration changes a pick implies, and the conflicts between them.
//!
//! Also the selector's what-if state: simulated pin levels / pot position (editor-only, never
//! saved: it describes a bench, not the design) and the case the running board reports.

use super::*;
use crate::hardware_panel::mp_serial_signal;
use sigma100::hardware::{MpConfig, MpFunction};

/// The MP pin carrying each auxiliary-ADC channel (ADAU1701 datasheet pin table: MP9/ADC0,
/// MP2/ADC1, MP3/ADC2, MP8/ADC3). From the datasheet, not confirmed on hardware.
pub(crate) const AUX_ADC_PINS: [u8; 4] = [9, 2, 3, 8];

/// What a block needs an MP pin to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PinUse {
    /// A GPIO input (read as `GPIO_n`).
    Gpio,
    /// An auxiliary-ADC input on this channel (read as `AUX_ADC_ch`).
    Aux(u8),
}

impl PinUse {
    fn label(self) -> String {
        match self {
            PinUse::Gpio => "GPIO input".into(),
            PinUse::Aux(ch) => format!("aux ADC {ch}"),
        }
    }

    /// Whether pin function `f` serves this use.
    fn served_by(self, f: MpFunction) -> bool {
        match self {
            PinUse::Gpio => matches!(f, MpFunction::GpioInput | MpFunction::GpioInputDebounced),
            PinUse::Aux(_) => f == MpFunction::AuxAdc,
        }
    }
}

/// One block reading one MP pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Claim {
    pub(crate) node: usize,
    pub(crate) pin: u8,
    pub(crate) what: PinUse,
}

/// A hardware warning about the pins (shown after a compile and as a badge on the blocks).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct HwNote {
    pub(crate) nodes: Vec<usize>,
    pub(crate) text: String,
}

/// How an MP pin looks to a picker: its configured role and who else uses it.
#[derive(Clone, Debug, Default)]
pub(crate) struct PinChoice {
    /// "GPIO input (debounced)", "Serial data port: SDATA_IN2", …
    pub(crate) role: String,
    /// The design uses its serial role (an SDIN / SDOUT / clock pin in use).
    pub(crate) serial_busy: Option<String>,
    /// Other blocks reading it.
    pub(crate) used_by: Vec<String>,
}

/// What a selector / GPIO-input picker shows about the 12 MP pins.
#[derive(Clone, Debug, Default)]
pub(crate) struct PinCtx {
    pub(crate) pins: Vec<PinChoice>,
    /// The hardware registers go into downloads / the EEPROM (`HardwareConfig::emit_registers`).
    pub(crate) emit: bool,
}

impl PinCtx {
    /// "MP2 · GPIO input (debounced) · used by Switch 1" (for a picker entry).
    pub(crate) fn describe(&self, pin: u8) -> String {
        let Some(c) = self.pins.get(pin as usize) else { return format!("MP{pin}") };
        let mut s = format!("MP{pin} · {}", c.role);
        if let Some(busy) = &c.serial_busy {
            // "SDATA_IN0 (Input channel 2)" → "in use: Input channel 2" (the role names the signal).
            let why = busy.split_once(" (").map_or(busy.as_str(), |(_, r)| r.trim_end_matches(')'));
            s += &format!(" · in use: {why}");
        }
        if !c.used_by.is_empty() {
            s += &format!(" · used by {}", c.used_by.join(", "));
        }
        s
    }
}

/// A selector's what-if inputs (editor-only).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct SimState {
    /// Light the simulated case on the canvas.
    pub(crate) on: bool,
    /// GPIO pin k high ⇔ bit k.
    pub(crate) pins: u8,
    /// Pot position, 0..1 of full scale.
    pub(crate) pot: f32,
}

/// Where a lit case comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lit {
    /// Read back from the running DSP.
    Live,
    /// The simulated pins / pot.
    Sim,
}

impl Lit {
    pub(crate) fn color(self) -> Color32 {
        match self {
            Lit::Live => Color32::from_rgb(90, 210, 110),
            Lit::Sim => Color32::from_rgb(235, 175, 60),
        }
    }
}

impl App {
    /// The generated selector of node `i` (a switch or an index mux whose case comes from hidden
    /// cells), if any.
    pub(crate) fn node_selector(&self, i: usize) -> Option<&Selector> {
        let n = &self.nodes[i];
        if let Some(d) = &n.switch {
            return d.has_source().then_some(&d.selector);
        }
        n.selector.as_ref().filter(|s| n.index_mux().is_some() && s.mode != SelectorMode::Pin)
    }

    /// The MP pins node `i` reads (GPIO / pot selectors, GPIO / aux-ADC input cells).
    pub(crate) fn node_claims(&self, i: usize) -> Vec<Claim> {
        let node = &self.nodes[i];
        let first = node.params.first().copied().unwrap_or(0.0).max(0.0) as u8;
        let aux = |ch: u8| {
            let ch = ch.min(3);
            Claim { node: i, pin: AUX_ADC_PINS[ch as usize], what: PinUse::Aux(ch) }
        };
        match &node.kind {
            Kind::Cell(n) if is_gpio_input(n) => vec![Claim { node: i, pin: first % 12, what: PinUse::Gpio }],
            Kind::Cell(n) if is_aux_adc_input(n) => vec![aux(first)],
            _ => match self.node_selector(i) {
                Some(s) if s.mode == SelectorMode::Hardware => {
                    s.hw.pins.iter().map(|&pin| Claim { node: i, pin, what: PinUse::Gpio }).collect()
                }
                Some(s) if s.mode == SelectorMode::Pot => vec![aux(s.pot.channel)],
                _ => Vec::new(),
            },
        }
    }

    /// Every MP pin claim in the design.
    pub(crate) fn pin_claims(&self) -> Vec<Claim> {
        (0..self.nodes.len()).flat_map(|i| self.node_claims(i)).collect()
    }

    /// For each MP pin, the serial role the design uses on it ("SDIN2 wired on Input", …).
    pub(crate) fn serial_in_use(&self) -> Vec<Option<String>> {
        let mut busy: Vec<Option<String>> = vec![None; 12];
        let mut set = |pin: usize, why: String| {
            if busy[pin].is_none() {
                busy[pin] = Some(why);
            }
        };
        let wires = self.flat_wires();
        let (mut serial_in, mut serial_out) = (false, false);
        for &((from, ch), (to, _)) in &wires {
            if let Kind::In { mode } = self.nodes[from].kind {
                if ch >= 2 {
                    let sdin = match mode {
                        InMode::I2s => (ch - 2) / 2,
                        InMode::Tdm => 0,
                    };
                    if sdin < 4 {
                        set(sdin, format!("{} (Input channel {ch})", mp_serial_signal(sdin)));
                    }
                    serial_in = true;
                }
            }
            if let Kind::Out { digout } = self.nodes[to].kind {
                if digout < 8 {
                    let pin = 6 + digout as usize / 2;
                    set(pin, format!("{} (output {})", mp_serial_signal(pin), digout_name(digout)));
                    serial_out = true;
                }
            }
        }
        if serial_in {
            set(4, "LRCLK_IN (serial inputs used)".into());
            set(5, "BCLK_IN (serial inputs used)".into());
        }
        if serial_out {
            set(10, "LRCLK_OUT (serial outputs used)".into());
            set(11, "BCLK_OUT (serial outputs used)".into());
        }
        busy
    }

    /// What a picker for node `me` shows about each MP pin.
    pub(crate) fn pin_ctx(&self, me: usize) -> PinCtx {
        let busy = self.serial_in_use();
        let claims = self.pin_claims();
        let pins = (0..12usize)
            .map(|p| PinChoice {
                role: self
                    .hw
                    .mp_pin(p)
                    .map(|c| crate::hardware_panel::mp_func_label_pin(p, c.func))
                    .unwrap_or_default(),
                serial_busy: busy[p].clone(),
                used_by: claims
                    .iter()
                    .filter(|c| c.pin as usize == p && c.node != me)
                    .map(|c| self.nodes[c.node].title())
                    .collect::<std::collections::BTreeSet<_>>()
                    .into_iter()
                    .collect(),
            })
            .collect();
        PinCtx { pins, emit: self.hw.emit_registers }
    }

    /// The hardware warnings for the current design's pin use.
    pub(crate) fn hw_notes(&self) -> Vec<HwNote> {
        let claims = self.pin_claims();
        let busy = self.serial_in_use();
        let mut notes = Vec::new();
        let name = |i: usize| format!("{} (#{})", self.nodes[i].title(), self.nodes[i].id);
        let mut pins: Vec<u8> = claims.iter().map(|c| c.pin).collect();
        pins.sort_unstable();
        pins.dedup();
        for pin in pins {
            let here: Vec<&Claim> = claims.iter().filter(|c| c.pin == pin).collect();
            let mut nodes: Vec<usize> = here.iter().map(|c| c.node).collect();
            nodes.dedup();
            let who = nodes.iter().map(|&i| name(i)).collect::<Vec<_>>().join(", ");
            if let Some(role) = &busy[pin as usize] {
                notes.push(HwNote {
                    nodes: nodes.clone(),
                    text: format!("MP{pin} is read by {who}, but the design also uses it as {role}"),
                });
            }
            let first = here[0].what;
            if here.iter().any(|c| c.what != first) {
                let uses = here
                    .iter()
                    .map(|c| format!("{} as {}", name(c.node), c.what.label()))
                    .collect::<Vec<_>>()
                    .join(", ");
                notes
                    .push(HwNote { nodes: nodes.clone(), text: format!("MP{pin} is claimed twice: {uses}") });
                continue;
            }
            let func = self.hw.mp_pin(pin as usize).map(|c| c.func);
            if !func.is_some_and(|f| first.served_by(f)) {
                let now = func
                    .map(|f| crate::hardware_panel::mp_func_label_pin(pin as usize, f))
                    .unwrap_or_default();
                notes.push(HwNote {
                    nodes: nodes.clone(),
                    text: format!(
                        "MP{pin} is read by {who} as {}, but the hardware configuration sets it to {now}",
                        first.label()
                    ),
                });
            } else if matches!(first, PinUse::Aux(_)) && !self.hw.control_adc_enabled() {
                notes.push(HwNote {
                    nodes: nodes.clone(),
                    text: format!("{who} read(s) the aux ADC on MP{pin}, but the control ADC is disabled"),
                });
            }
        }
        if !claims.is_empty() && !self.hw.emit_registers {
            let mut nodes: Vec<usize> = claims.iter().map(|c| c.node).collect();
            nodes.sort_unstable();
            nodes.dedup();
            notes.push(HwNote {
                nodes,
                text:
                    "hardware registers aren't emitted (Device › Hardware Configuration), so the board keeps \
                       its own MP pin setup"
                        .into(),
            });
        }
        notes.extend(self.open_input_notes());
        notes.extend(self.feedback_notes());
        notes.extend(self.zero_delay_notes());
        notes
    }

    /// In Compatible mode, a note per whole-sample delay set to 0: SigmaStudio's delay code reads
    /// its line before writing it, so 0 plays another data word instead of the input (see
    /// `sigma100::delay::delay_body`). Optimised builds it write-first, a true pass-through.
    fn zero_delay_notes(&self) -> Vec<HwNote> {
        if self.compiler != sigma100::optimise::CompilerMode::Compatible {
            return Vec::new();
        }
        (0..self.nodes.len())
            .filter(|&i| self.nodes[i].has_zero_delay())
            .map(|i| HwNote {
                nodes: vec![i],
                text: format!(
                    "{} (#{}) is set to 0 samples, which isn't a pass-through with the Compatible \
                     compiler (SigmaStudio's delay reads its line before writing it, so it plays stale \
                     data); use the Optimised compiler or a delay of at least 1 sample",
                    self.nodes[i].title(),
                    self.nodes[i].id
                ),
            })
            .collect()
    }

    /// The canvas inputs nothing drives, per node: cell and DAC inputs, and a pin-selected
    /// switch's Case pin. (Switch outputs a case leaves undriven aren't listed: that's by design,
    /// see [`App::switch_open_inputs`].) [`App::build_ic`] feeds them all from the shared zero
    /// source, since an open input would read a never-written data slot, which on the 1701's
    /// circular data RAM holds other cells' stale samples, not silence.
    pub(crate) fn open_inputs(&self) -> Vec<(usize, Vec<String>)> {
        let driven: std::collections::HashSet<PinAddr> =
            self.flat_wires().into_iter().map(|(_, to)| to).collect();
        let traced = |to: PinAddr| {
            self.wires.iter().any(|w| {
                w.to == to && self.real_source(w.from, &mut std::collections::HashSet::new()).is_some()
            })
        };
        let mut out = Vec::new();
        for (i, n) in self.nodes.iter().enumerate() {
            let open: Vec<String> = match &n.kind {
                Kind::Cell(_) | Kind::Out { .. } => {
                    (0..n.ins).filter(|&p| !driven.contains(&(i, p))).map(|p| (p + 1).to_string()).collect()
                }
                Kind::Group if n.switch.as_ref().is_some_and(|d| d.has_pin()) && !traced((i, 0)) => {
                    vec!["Case".into()]
                }
                _ => Vec::new(),
            };
            if !open.is_empty() {
                out.push((i, open));
            }
        }
        out
    }

    /// A note per wire a feedback loop makes read the previous sample's value (legal on the
    /// Sigma100, a one-sample delay; see [`App::flow_order`]).
    fn feedback_notes(&self) -> Vec<HwNote> {
        let name = |i: usize| format!("{} (#{})", self.nodes[i].title(), self.nodes[i].id);
        self.flow_order()
            .1
            .into_iter()
            .map(|(from, to)| HwNote {
                nodes: if from == to { vec![to] } else { vec![to, from] },
                text: format!(
                    "feedback loop: {} reads {} from the previous sample",
                    name(to),
                    if from == to { "its own output".into() } else { format!("{}'s output", name(from)) }
                ),
            })
            .collect()
    }

    /// A soft note per block with unconnected inputs (they're fed silence).
    fn open_input_notes(&self) -> Vec<HwNote> {
        self.open_inputs()
            .into_iter()
            .map(|(i, open)| {
                let n = &self.nodes[i];
                let (s, list, verb) =
                    if open.len() == 1 { ("", open[0].clone(), "is") } else { ("s", open.join(", "), "are") };
                HwNote {
                    nodes: vec![i],
                    text: format!(
                        "input{s} {list} of {} (#{}) {verb} unconnected — fed silence",
                        n.title(),
                        n.id
                    ),
                }
            })
            .collect()
    }

    /// The hardware warnings involving node `i`.
    pub(crate) fn node_hw_notes(&self, i: usize) -> Vec<String> {
        let mut notes: Vec<String> =
            self.hw_notes.iter().filter(|n| n.nodes.contains(&i)).map(|n| n.text.clone()).collect();
        // An unsupported native block (from a newer version) gets the same "!" badge.
        notes.extend(self.native_note(i));
        notes
    }

    /// Configure the MP pins node `i` reads for that use (GPIO input, debounced / aux ADC + the
    /// control ADC), leaving pins already right alone. Returns what changed (also the status line);
    /// persisted like an edit in the hardware panel.
    pub(crate) fn configure_pins_for(&mut self, i: usize) -> Vec<String> {
        let mut changed = Vec::new();
        for c in self.node_claims(i) {
            let p = c.pin as usize;
            let Some(cur) = self.hw.mp_pin(p) else { continue };
            if !c.what.served_by(cur.func) {
                let new = match c.what {
                    PinUse::Gpio => MpFunction::GpioInputDebounced,
                    PinUse::Aux(_) => MpFunction::AuxAdc,
                };
                self.hw.set_mp_pin(p, MpConfig { func: new, invert: false });
                changed.push(format!(
                    "MP{p}: {} -> {}",
                    crate::hardware_panel::mp_func_label_pin(p, cur.func),
                    crate::hardware_panel::mp_func_label_pin(p, new)
                ));
            }
            if matches!(c.what, PinUse::Aux(_)) && !self.hw.control_adc_enabled() {
                self.hw.set_control_adc_enabled(true);
                changed.push("control ADC enabled".into());
            }
        }
        if !changed.is_empty() {
            self.refresh_hw_notes();
            let tail = if self.hw.emit_registers {
                "Download to apply."
            } else {
                "Hardware registers aren't emitted (Device › Hardware Configuration): the board won't get this."
            };
            self.set_status(format!("Hardware configuration: {}. {tail}", changed.join(", ")));
        }
        changed
    }

    /// Recompute the hardware notes (after a compile).
    pub(crate) fn refresh_hw_notes(&mut self) {
        self.hw_notes = self.hw_notes();
    }

    /// The case (or mux input) node `i` shows as playing: read back from the board when meters are
    /// on, else the simulated pins / pot when simulation is on.
    pub(crate) fn lit_case(&self, i: usize) -> Option<(usize, Lit)> {
        let sel = self.node_selector(i)?;
        let cases = match &self.nodes[i].switch {
            Some(d) => d.cases.len(),
            None => self.nodes[i].mux_cases(),
        };
        if let Some(cell) = self.lookup_cell(i) {
            if let Some(&v) = self.meter_vals.get(&(cell, 1)) {
                let k = compile::CompiledProgram::decode_index(v);
                if (0..cases as i64).contains(&k) {
                    return Some((k as usize, Lit::Live));
                }
            }
        }
        let sim = self.sim.get(&self.nodes[i].id).filter(|s| s.on)?;
        sel.simulate(sim.pins, sim.pot).filter(|&c| c < cases).map(|c| (c, Lit::Sim))
    }

    /// The engine cell of node `i`'s generated lookup (its output = the case played), if any. The
    /// selector's cells come first among the node's cells, the lookup last of them; in Optimised
    /// mode the native source (GPIO case map, pot zones) is the node's first cell.
    pub(crate) fn lookup_cell(&self, i: usize) -> Option<u32> {
        let sel = self.node_selector(i)?;
        if !sel.has_lookup() {
            return None;
        }
        let first = self.cell_owners().iter().position(|&o| o == i)?;
        let native = Self::native_selects(self.compiler)
            && match &self.nodes[i].switch {
                Some(d) => d.native(self.nodes[i].outs),
                None => self.nodes[i].native_mux().is_some(),
            };
        Some(if native { first as u32 } else { (first + sel.source_cells() - 1) as u32 })
    }

    /// The "Simulate" row of a selector's panel: toggle the pins (or drag the pot) to see which case
    /// they pick; lit on the canvas while on.
    pub(crate) fn simulate_ui(&mut self, ui: &mut egui::Ui, i: usize, case_name: &dyn Fn(usize) -> String) {
        let Some(sel) = self.node_selector(i).cloned() else { return };
        if !matches!(sel.mode, SelectorMode::Hardware | SelectorMode::Pot) {
            return;
        }
        let id = self.nodes[i].id;
        let mut s = self.sim.get(&id).copied().unwrap_or_default();
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut s.on, "Simulate").on_hover_text(
                "Try pin levels / a pot position without hardware: the case they select is outlined on \
                 the canvas (amber). Not saved.",
            );
            if sel.mode == SelectorMode::Hardware {
                for (k, &pin) in sel.hw.pins.iter().enumerate() {
                    let high = s.pins >> k & 1 == 1;
                    if ui
                        .selectable_label(high, format!("MP{pin} {}", if high { "H" } else { "L" }))
                        .on_hover_text("Toggle this pin's simulated level")
                        .clicked()
                    {
                        s.pins ^= 1 << k;
                        s.on = true;
                    }
                }
            } else {
                let mut pct = s.pot * 100.0;
                if ui
                    .add(
                        egui::Slider::new(&mut pct, 0.0..=100.0)
                            .update_while_editing(false)
                            .suffix(" %")
                            .fixed_decimals(0),
                    )
                    .changed()
                {
                    s.pot = pct / 100.0;
                    s.on = true;
                }
            }
        });
        if s.on {
            if let Some(c) = sel.simulate(s.pins, s.pot) {
                ui.label(
                    egui::RichText::new(format!("Selects {}", case_name(c))).color(Lit::Sim.color()).small(),
                );
            }
        }
        if self.sim.get(&id) != Some(&s) {
            self.sim.insert(id, s);
            // In simulation mode the simulated pins / pot also drive the virtual board.
            self.simulation_follow_selector(&sel, &s);
        }
    }

    /// The selector's hardware warnings, as a small list in its panel.
    pub(crate) fn hw_notes_ui(&self, ui: &mut egui::Ui, i: usize) {
        for n in self.node_hw_notes(i) {
            ui.label(egui::RichText::new(format!("⚠ {n}")).color(Color32::from_rgb(235, 175, 60)).small());
        }
    }
}

/// Connect every engine-cell input of `ic` that no net drives (DAC routes included) to the shared
/// zero source `zero` (a `DCInpAlg` 0, the program's first cell). Several delay-line inputs on that
/// one net share a delay line by the usual net-ownership rule, which then only ever holds zeros.
pub(crate) fn feed_open_inputs(ic: &mut Ic, zero: u32) {
    let from = PinRef { cell: zero, pin: sigma100::support::schematic_pin("DCInpAlg", 0, false, 0) };
    let mut open = Vec::new();
    for c in ic.cells.iter().filter(|c| c.id != zero) {
        let pins: Vec<u16> = match c.boundary {
            Some(Boundary::Out { .. }) => vec![1],
            Some(Boundary::In { .. }) => Vec::new(),
            // One template build per cell: `cell_pins` / `schematic_pin` would each build it
            // again, per input, which dominated `build_ic` for documents of native blocks.
            None => {
                let layout = compile::pin_layout(c).unwrap_or_default();
                let ins = layout.iter().filter(|p| matches!(p, compile::PinId::In(_))).count() as u16;
                (0..ins)
                    .filter_map(|k| layout.iter().position(|&p| p == compile::PinId::In(k)))
                    .map(|i| i as u16 + 1)
                    .collect()
            }
        };
        for pin in pins {
            let to = PinRef { cell: c.id, pin };
            if !ic.nets.iter().any(|n| n.to.contains(&to)) {
                open.push(to);
            }
        }
    }
    for to in open {
        ic.connect(from, to);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_app(tag: &str) -> (App, std::path::PathBuf) {
        let cfg = std::env::temp_dir().join(format!("adau-editor-test-pins-{tag}-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &cfg);
        (App::new(), cfg)
    }

    fn add(app: &mut App, kind: Kind, x: f32) -> usize {
        app.add_node_at(kind, Pos2::new(x, 0.0));
        app.nodes.len() - 1
    }

    fn wire(app: &mut App, from: PinAddr, to: PinAddr) {
        app.wires.push(Wire { from, to, elbow: true, bend: None, route: Vec::new() });
    }

    /// In → index mux (2 inputs, GPIO selector) → DAC0.
    fn gpio_mux(app: &mut App, pins: &[u8]) -> usize {
        let inp = add(app, Kind::In { mode: InMode::I2s }, 0.0);
        let mux = add(app, Kind::Cell("DCinputmuxAlg".into()), 200.0);
        let out = add(app, Kind::Out { digout: 8 }, 400.0);
        let mut sel = Selector { mode: SelectorMode::Hardware, ..Default::default() };
        sel.hw.pins = pins.to_vec();
        app.set_mux_selector(mux, sel);
        for k in 0..2 {
            wire(app, (inp, k), (mux, k));
        }
        wire(app, (mux, 0), (out, 0));
        mux
    }

    /// A cell input nothing drives gets a note (it reads leftover data on hardware); wiring it
    /// clears the note.
    #[test]
    fn unconnected_inputs_are_noted() {
        let (mut app, cfg) = test_app("open");
        let inp = add(&mut app, Kind::In { mode: InMode::I2s }, 0.0);
        let mult = add(&mut app, Kind::Cell("MultAlg".into()), 200.0);
        let out = add(&mut app, Kind::Out { digout: 8 }, 400.0);
        wire(&mut app, (inp, 0), (mult, 0));
        wire(&mut app, (mult, 0), (out, 0));
        app.refresh_hw_notes();
        let notes = app.node_hw_notes(mult);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(
            notes[0].contains("input 2 of") && notes[0].contains("unconnected — fed silence"),
            "{}",
            notes[0]
        );
        // The open input is fed from the shared zero source, the program's first cell; the other
        // cells keep their node mapping.
        let ic = app.build_ic();
        assert_eq!((ic.cells[0].cell_type.as_str(), ic.cells[0].params.as_slice()), ("DCInpAlg", &[0.0][..]));
        let ids = app.engine_ids();
        let to = PinRef { cell: ids[mult].unwrap(), pin: App::engine_pin(&app.nodes[mult], true, 1) };
        let from = ic.nets.iter().find(|n| n.to.contains(&to)).map(|n| n.from.cell);
        assert_eq!(from, Some(0));
        assert_eq!(ic.cells[ids[mult].unwrap() as usize].cell_type, "MultAlg");
        compile::compile_ic(&ic).unwrap();
        // Wired: no note, no zero source.
        wire(&mut app, (inp, 1), (mult, 1));
        app.refresh_hw_notes();
        assert!(app.node_hw_notes(mult).is_empty());
        assert!(app.build_ic().cells.iter().all(|c| c.cell_type != "DCInpAlg"));
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// A Delay at 0 samples, line reserved for live tuning (480): with the Optimised compiler the
    /// output is the input sample for sample and 0 ↔ 10 is a parameter-only change; with Compatible
    /// it gets a note (SigmaStudio's delay plays stale data at 0).
    #[test]
    fn zero_delay_is_a_wire_and_noted_in_compatible() {
        let (mut app, cfg) = test_app("zero-delay");
        let inp = add(&mut app, Kind::In { mode: InMode::I2s }, 0.0);
        let del = add(&mut app, Kind::Cell(crate::node::WHOLE_SAMPLE_DELAY.into()), 200.0);
        let out = add(&mut app, Kind::Out { digout: 8 }, 400.0);
        wire(&mut app, (inp, 0), (del, 0));
        wire(&mut app, (del, 0), (out, 0));
        app.nodes[del].max_delay = Some(480);
        let set = |app: &mut App, d: f64| {
            app.nodes[del].controls = vec![d];
            app.nodes[del].apply_controls();
        };
        set(&mut app, 0.0);
        assert!(app.nodes[del].has_zero_delay());
        assert_eq!(app.compiler, CompilerMode::Optimised);
        app.refresh_hw_notes();
        assert!(app.node_hw_notes(del).is_empty());
        let zero = app.compile_program().unwrap();
        let mut sim = sigma100::sim::Sim::new(&zero);
        for n in 0..200i64 {
            let x = (n * 7919 % 4001 - 2000) << 10;
            sim.inputs = vec![x, 0];
            sim.step();
            assert_eq!(sim.digout[8], x, "sample {n}");
        }
        set(&mut app, 10.0);
        let ten = app.compile_program().unwrap();
        assert!(ten.same_layout(&zero));
        assert_eq!(ten.param_diff(&zero).len(), 1);
        set(&mut app, 0.0);
        app.compiler = CompilerMode::Compatible;
        app.refresh_hw_notes();
        let notes = app.node_hw_notes(del);
        assert!(notes.len() == 1 && notes[0].contains("isn't a pass-through"), "{notes:?}");
        set(&mut app, 1.0);
        app.refresh_hw_notes();
        assert!(app.node_hw_notes(del).is_empty());
        let _ = std::fs::remove_dir_all(cfg);
    }

    #[test]
    fn picking_pins_configures_the_hardware() {
        let (mut app, cfg) = test_app("pick");
        app.hw = sigma100::hardware::HardwareConfig::default();
        // MP0 is a serial pin in the baseline; MP2 is already a GPIO input.
        let mux = gpio_mux(&mut app, &[2, 0]);
        let before = app.hw.reg(0x0820);
        let changed = app.configure_pins_for(mux);
        assert_eq!(changed.len(), 1, "{changed:?}");
        assert!(changed[0].starts_with("MP0: Serial data port"), "{changed:?}");
        assert_eq!(app.hw.mp_pin(0).unwrap().func, MpFunction::GpioInputDebounced);
        assert_eq!(app.hw.mp_pin(2).unwrap().func, MpFunction::GpioInputDebounced);
        assert_ne!(app.hw.reg(0x0820), before);
        assert!(app.status.contains("MP0"), "{}", app.status);
        // Already right: nothing to do.
        assert!(app.configure_pins_for(mux).is_empty());
        // A pot on aux channel 1 (MP2): the pin becomes aux ADC and the control ADC is enabled.
        let mut sel = app.nodes[mux].selector.clone().unwrap();
        sel.mode = SelectorMode::Pot;
        sel.pot.channel = 1;
        app.set_mux_selector(mux, sel);
        app.hw.set_control_adc_enabled(false);
        let changed = app.configure_pins_for(mux);
        assert_eq!(app.hw.mp_pin(2).unwrap().func, MpFunction::AuxAdc, "{changed:?}");
        assert!(app.hw.control_adc_enabled());
        // The change is part of the document (undo / save carry it).
        let doc = app.to_doc();
        let reg = doc.hardware.registers.iter().find(|r| r.addr == 0x0820).unwrap().value;
        assert_eq!(Some(reg), app.hw.reg(0x0820));
        let _ = std::fs::remove_dir_all(cfg);
    }

    #[test]
    fn conflicts_are_reported() {
        let (mut app, cfg) = test_app("conflict");
        app.hw = sigma100::hardware::HardwareConfig::default();
        let mux = gpio_mux(&mut app, &[2]);
        app.refresh_hw_notes();
        assert!(app.hw_notes.is_empty(), "{:?}", app.hw_notes);
        // SDIN2 wired (Input channel 6 = SDATA_IN2 L) while MP2 is a selector pin.
        let inp = 0;
        let out = add(&mut app, Kind::Out { digout: 9 }, 400.0);
        wire(&mut app, (inp, 6), (out, 0));
        app.refresh_hw_notes();
        let n = app.node_hw_notes(mux);
        assert!(n.iter().any(|t| t.contains("SDATA_IN2")), "{n:?}");
        // MP4 (LRCLK_IN) as a GPIO input while a serial input is wired.
        let g = add(&mut app, Kind::Cell(GPIO_INPUT_CLASS.into()), 0.0);
        app.nodes[g].params = vec![4.0];
        app.configure_pins_for(g);
        app.refresh_hw_notes();
        assert!(app.node_hw_notes(g).iter().any(|t| t.contains("LRCLK_IN")), "{:?}", app.hw_notes);
        // The same pin as GPIO and as aux ADC 1 (MP2).
        let aux = add(&mut app, Kind::Cell(AUX_ADC_INPUT_CLASS.into()), 0.0);
        app.nodes[aux].params = vec![1.0];
        app.refresh_hw_notes();
        assert!(app.node_hw_notes(aux).iter().any(|t| t.contains("claimed twice")), "{:?}", app.hw_notes);
        app.nodes.truncate(aux);
        // A selector pin the hardware config doesn't set as a GPIO input (MP0 = serial).
        let mut sel = app.nodes[mux].selector.clone().unwrap();
        sel.hw.pins = vec![0];
        app.nodes[mux].selector = Some(sel);
        app.refresh_hw_notes();
        assert!(
            app.node_hw_notes(mux).iter().any(|t| t.contains("MP0") && t.contains("Serial data port")),
            "{:?}",
            app.hw_notes
        );
        // Registers not emitted: said once for every reader.
        app.hw.emit_registers = false;
        app.refresh_hw_notes();
        assert!(app.node_hw_notes(mux).iter().any(|t| t.contains("aren't emitted")));
        let _ = std::fs::remove_dir_all(cfg);
    }

    #[test]
    fn simulation_follows_the_table() {
        let mut sel = Selector { mode: SelectorMode::Hardware, ..Default::default() };
        sel.hw.pins = vec![2, 3];
        sel.sanitize(3); // binary: 0, 1, 2, 2
        assert_eq!((0..4).map(|b| sel.simulate(b, 0.0)).collect::<Vec<_>>(), [0, 1, 2, 2].map(Some));
        sel.hw.encoding = Encoding::OneHot;
        sel.hw.fallback = 2;
        sel.hw.map.clear();
        sel.sanitize(3); // 00 → 2, 01 → 0, 10 → 1, 11 → 2
        assert_eq!((0..4).map(|b| sel.simulate(b, 0.0)).collect::<Vec<_>>(), [2, 0, 1, 2].map(Some));
        sel.hw.encoding = Encoding::Priority;
        sel.hw.map.clear();
        sel.sanitize(3); // 00 → 2, x1 → 0, 10 → 1
        assert_eq!((0..4).map(|b| sel.simulate(b, 0.0)).collect::<Vec<_>>(), [2, 0, 1, 0].map(Some));
        // A pot in 3 zones (thresholds 1/3, 2/3; strictly above), reversed table.
        let mut pot = Selector { mode: SelectorMode::Pot, ..Default::default() };
        pot.sanitize(3);
        pot.pot.map = vec![2, 1, 0];
        let zones: Vec<_> = [0.0, 0.3, 0.34, 0.66, 0.67, 1.0].iter().map(|&p| pot.simulate(0, p)).collect();
        assert_eq!(zones, [2, 2, 1, 1, 0, 0].map(Some));
        // Panel = its choice; a wired pin can't be simulated.
        assert_eq!(Selector { active: 1, ..Default::default() }.simulate(0, 0.0), Some(1));
        assert_eq!(Selector::pin().simulate(0, 0.0), None);
    }

    /// The generated lookup is a readback tap: its engine cell is the one `lookup_cell` names, and a
    /// reading there lights that case (over a simulation).
    #[test]
    fn the_lookup_reads_back_the_case_played() {
        let (mut app, cfg) = test_app("live");
        let mux = gpio_mux(&mut app, &[2, 3]);
        // Compatible: the lookup index mux; Optimised: the native GPIO case map.
        for (mode, class) in [
            (CompilerMode::Compatible, "DCinputmuxAlg"),
            (CompilerMode::Optimised, sigma100::native::gpio::IN_CLASS),
        ] {
            app.compiler = mode;
            let prog = app.compile_program().unwrap();
            let cell = app.lookup_cell(mux).expect("a lookup");
            let ic = app.build_ic();
            assert_eq!(ic.cells[cell as usize].cell_type, class);
            assert!(ic.cells[cell as usize].tap);
            let tap = prog.readback_points().iter().find(|p| p.cell_id == cell).expect("a tap");
            assert_eq!((tap.pin, tap.kind), (1, compile::ReadbackKind::Index));
            // The tap reads the case: run the program with MP3 high, MP2 low (code 2 → case 1).
            let mut sim = sigma100::sim::Sim::new(&prog);
            sim.gpio[3] = 1 << 23;
            sim.step();
            sim.step();
            assert_eq!(sim.read_data(tap.addr), 1, "{mode:?}");
        }
        let cell = app.lookup_cell(mux).expect("a lookup");
        assert_eq!(app.lit_case(mux), None, "nothing to show yet");
        let id = app.nodes[mux].id;
        app.sim.insert(id, SimState { on: true, pins: 0b01, pot: 0.0 });
        assert_eq!(app.lit_case(mux), Some((1, Lit::Sim)));
        app.meter_vals.insert((cell, 1), 0.0);
        assert_eq!(app.lit_case(mux), Some((0, Lit::Live)), "the board wins over the simulation");
        // A switch's lookup: after its selector's cells, before the muxes.
        let (mut app2, cfg2) = test_app("live-sw");
        crate::demos::gpio_two_way_switch(&mut app2);
        let s = app2.nodes.iter().position(|n| n.switch.is_some()).unwrap();
        let cell = app2.lookup_cell(s).expect("a lookup");
        assert!(app2.build_ic().cells[cell as usize].tap);
        let _ = std::fs::remove_dir_all(cfg);
        let _ = std::fs::remove_dir_all(cfg2);
    }
}
