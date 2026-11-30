//! The native mixer / router in the editor (engine side: `sigma100::native::mixer`): its matrix
//! panel, structural edits that keep each wire on the same pin (`mixer::PinKey`) when pins move,
//! and loading the mixing blocks it replaced (`Native.Crossfade`, `Native.Mux`, `Native.Demux`).
//!
//! The matrix has a row per input and a column per output. Each column has a mode (Mix, Mix
//! clickless, Select, Select clickless, Crossfade, Route): a Mix column has a dB field per input
//! (drag to the bottom or type "off" for off), a Select column a radio per input, a Crossfade column
//! A / B buttons per input and a position slider, the Route columns share one radio row (the routed
//! input: clicking another row moves it). Gains, selections, positions, slew rates and the route
//! destination are tunable (a safeload when Live); everything else rebuilds the program.

use super::*;
use sigma100::native::mixer::{self, legacy::Legacy, Mode, PinKey, MODE_CHOICES};
use sigma100::native::{Mixer, NativeBlock, NativeGen};

/// The dB value a gain field shows as "off" (below SigmaStudio's −138 dB floor).
const OFF_DB: f64 = -140.0;

/// The highest crosspoint gain (the 5.23 range).
const MAX_DB: f64 = 24.08;

/// "In 2", "In 2 (L/R)", "In 2 (1-3)".
fn group_label(what: &str, k: usize, channels: u16) -> String {
    match channels {
        1 => format!("{what} {}", k + 1),
        2 => format!("{what} {} (L/R)", k + 1),
        n => format!("{what} {} (1-{n})", k + 1),
    }
}

/// A mixer's canvas title: what its outputs do ("Source select" for one Select output,
/// "Crossfade", "Router" when every output selects, "Demux" when every output routes, else
/// "Mixer"), so the toolbox reveals the preset it came from.
pub(crate) fn mixer_title(m: &Mixer) -> &'static str {
    let modes: Vec<Mode> = (0..m.outputs as usize).map(|o| m.mode(o)).collect();
    match modes.as_slice() {
        [Mode::Select] => "Source select",
        [Mode::Crossfade] => "Crossfade",
        [_, _, ..] if modes.iter().all(|&x| x == Mode::Select) => "Router",
        [_, _, ..] if modes.iter().all(|&x| x == Mode::Route) => "Demux",
        _ => "Mixer",
    }
}

/// Convert a node saved as one of the mixing blocks merged into `Native.Mixer`
/// (`Native.Crossfade`, `Native.Mux`, `Native.Demux`; `mixer::legacy`): its class becomes
/// `Native.Mixer` and its settings the equivalent mixer's, whose pins keep the old order (so its
/// wires stay) and which compiles to the same output. Called from `native::migrate_merged_block`,
/// with the same rules: settings that aren't the old block's load as its defaults; settings that
/// can't be read are left alone (the node stays an unknown block, saved back unchanged).
pub(crate) fn migrate_mixing_block(class: &mut String, doc: &mut Option<project::NativeDoc>) {
    if !mixer::legacy::CLASSES.contains(&class.as_str()) {
        return;
    }
    let legacy = match doc {
        Some(project::NativeDoc::Unknown(raw)) => {
            match rmp_serde::to_vec_named(raw).ok().and_then(|b| Legacy::from_msgpack(&b)) {
                Some(l) if l.class() == class => Some(l),
                Some(_) => Legacy::default_for(class),
                None => None,
            }
        }
        _ => Legacy::default_for(class),
    };
    if let Some(l) = legacy {
        *class = mixer::CLASS.to_string();
        *doc = Some(project::NativeDoc::Known(NativeBlock::Mixer(l.into_mixer())));
    }
}

impl App {
    /// Replace mixer node `i`'s settings with `m`. Pins are re-derived and each wire follows its
    /// pin (same control, same input or output group and channel) to its new index; wires on pins
    /// that no longer exist go. A change of structure rebuilds the program; a tunable-only change
    /// moves no pin.
    pub(crate) fn set_native_mixer(&mut self, i: usize, m: Mixer) {
        let Some(NativeBlock::Mixer(old)) = self.nodes.get(i).and_then(|n| n.native.as_ref()) else {
            return;
        };
        let (old_in, old_out) = old.pin_keys();
        let (new_in, new_out) = m.pin_keys();
        let moved = old_in != new_in || old_out != new_out;
        self.nodes[i].native = Some(NativeBlock::Mixer(m));
        self.nodes[i].refresh_native();
        if !moved {
            return;
        }
        let follow = |old: &[PinKey], new: &[PinKey], pin: usize| -> Option<usize> {
            let key = old.get(pin)?;
            new.iter().position(|k| k == key)
        };
        self.wires.retain_mut(|w| {
            if w.to.0 == i {
                match follow(&old_in, &new_in, w.to.1) {
                    Some(p) => w.to.1 = p,
                    None => return false,
                }
            }
            if w.from.0 == i {
                match follow(&old_out, &new_out, w.from.1) {
                    Some(p) => w.from.1 = p,
                    None => return false,
                }
            }
            true
        });
        self.sel_wires.clear();
    }

    /// The mixer's matrix panel (see the module docs).
    pub(crate) fn mixer_matrix(&mut self, ui: &mut egui::Ui, i: usize) {
        let Some(NativeBlock::Mixer(m)) = self.nodes[i].native.clone() else { return };
        let id = self.nodes[i].id;
        // Structural edits go to `s`, tunable ones to `t`; one widget changes per frame.
        let (mut s, mut t) = (m.clone(), m.clone());
        let structural = "Changes the program (a full download when Live).";
        ui.horizontal(|ui| {
            ui.label("Channels");
            egui::ComboBox::from_id_salt(("mixer_channels", id))
                .selected_text(match m.channels {
                    1 => "1 (mono)".to_string(),
                    2 => "2 (stereo)".to_string(),
                    n => n.to_string(),
                })
                .width(80.0)
                .show_ui(ui, |ui| {
                    for n in 1..=mixer::MAX_CHANNELS {
                        let label = if n == 2 { "2 (stereo)".to_string() } else { n.to_string() };
                        ui.selectable_value(&mut s.channels, n, label);
                    }
                })
                .response
                .on_hover_text(format!(
                    "Channels per input and output: 2 makes every input and output a stereo pair \
                     sharing one crosspoint. {structural}"
                ));
        });
        ui.horizontal(|ui| {
            ui.label("Inputs");
            ui.add(
                egui::DragValue::new(&mut s.inputs).range(1..=mixer::MAX_INPUTS).update_while_editing(false),
            )
            .on_hover_text(format!("Removing inputs drops their wires. {structural}"));
            ui.label("Outputs");
            ui.add(
                egui::DragValue::new(&mut s.outputs)
                    .range(1..=mixer::MAX_OUTPUTS)
                    .update_while_editing(false),
            )
            .on_hover_text(format!("Removing outputs drops their wires. {structural}"));
        });
        let (mi, k) = (m.inputs as usize, m.outputs as usize);
        let routed = m.routed();
        egui::ScrollArea::horizontal().id_salt(("mixer_scroll", id)).show(ui, |ui| {
            egui::Grid::new(("mixer_matrix", id)).spacing([6.0, 3.0]).show(ui, |ui| {
                ui.label("");
                for o in 0..k {
                    ui.label(egui::RichText::new(group_label("Out", o, m.channels)).strong());
                }
                ui.end_row();
                ui.label(egui::RichText::new("Mode").weak());
                for o in 0..k {
                    let cur = mixer::mode_choice(&m.out(o));
                    let mut v = cur;
                    egui::ComboBox::from_id_salt(("mixer_mode", id, o))
                        .selected_text(MODE_CHOICES[cur].0)
                        .width(96.0)
                        .show_ui(ui, |ui| {
                            for (n, (label, _, _)) in MODE_CHOICES.iter().enumerate() {
                                ui.selectable_value(&mut v, n, *label);
                            }
                        })
                        .response
                        .on_hover_text(format!(
                            "Mix: a gain per input. Select: one input. Crossfade: between two inputs. \
                             Route: the Route outputs share one input and carry it to one of them (a \
                             demux). Clickless ramps instead of jumping. {structural}"
                        ));
                    if v != cur {
                        let (_, mode, clickless) = MODE_CHOICES[v];
                        let x = s.out_mut(o);
                        (x.mode, x.clickless) = (mode, clickless);
                    }
                }
                ui.end_row();
                for d in 0..mi {
                    ui.label(group_label("In", d, m.channels));
                    for o in 0..k {
                        self.mixer_cell(ui, (id, o, d), &m, &mut s, &mut t, &routed);
                    }
                    ui.end_row();
                }
                // Per output: its control pin, its crossfade position and ramp, its clickless select
                // ramp.
                let pins: Vec<usize> = (0..k).filter(|&o| mixer_has_pin_option(&m, o, &routed)).collect();
                if !pins.is_empty() {
                    ui.label(egui::RichText::new("Pin").weak()).on_hover_text(
                        "Read the selection / position from a control input pin (GPIO, pot, another \
                         block) instead of this panel.",
                    );
                    for o in 0..k {
                        if !pins.contains(&o) {
                            ui.label("");
                            continue;
                        }
                        let mut on = if m.mode(o) == Mode::Route { m.route.pin } else { m.out(o).pin };
                        if ui.checkbox(&mut on, "").on_hover_text(structural).changed() {
                            if m.mode(o) == Mode::Route {
                                s.route.pin = on;
                            } else {
                                s.out_mut(o).pin = on;
                            }
                        }
                    }
                    ui.end_row();
                }
                if (0..k).any(|o| m.mode(o) == Mode::Crossfade && !m.out(o).pin) {
                    ui.label(egui::RichText::new("Position").weak());
                    for o in 0..k {
                        if m.mode(o) != Mode::Crossfade || m.out(o).pin {
                            ui.label("");
                            continue;
                        }
                        ui.add(
                            egui::DragValue::new(&mut t.out_mut(o).position)
                                .range(0.0..=1.0)
                                .speed(0.01)
                                .max_decimals(3)
                                .update_while_editing(false),
                        )
                        .on_hover_text("0 = only A, 1 = only B. Live-tunable.");
                    }
                    ui.end_row();
                }
                let ramps: Vec<usize> = (0..k)
                    .filter(|&o| match m.mode(o) {
                        Mode::Crossfade => true,
                        Mode::Select => m.out(o).clickless && mi >= 2,
                        _ => false,
                    })
                    .collect();
                if !ramps.is_empty() {
                    ui.label(egui::RichText::new("Slew").weak());
                    for o in 0..k {
                        if !ramps.contains(&o) {
                            ui.label("");
                            continue;
                        }
                        let (lo, hi) = if m.mode(o) == Mode::Crossfade {
                            mixer::CROSSFADE_SLEW
                        } else {
                            mixer::SELECT_SLEW
                        };
                        let x = t.out_mut(o);
                        x.slew = x.slew.clamp(lo, hi);
                        ui.add(egui::DragValue::new(&mut x.slew).range(lo..=hi).update_while_editing(false))
                            .on_hover_text(
                                "The ramp moves 2^-slew of the remaining way per sample: lower is faster. \
                                 Live-tunable.",
                            );
                    }
                    ui.end_row();
                }
            });
        });
        let note = if m.channels > 1 {
            format!(
                "Each input and output is {} channels; a crosspoint, selection or crossfade applies to \
                 all of them.",
                m.channels
            )
        } else {
            "Gains: drag, or type a level in dB; drag to the bottom or type \"off\" to switch a \
             crosspoint off (right-click: 0 dB / off)."
                .to_string()
        };
        ui.label(egui::RichText::new(note).weak().small());
        if s != m {
            s.sanitize();
            self.set_native_mixer(i, s);
        } else if t != m {
            t.sanitize();
            self.set_native_block(i, NativeBlock::Mixer(t));
        }
    }

    /// One matrix cell: output `o`'s column on input `d`'s row (salt = (node id, o, d)).
    fn mixer_cell(
        &self,
        ui: &mut egui::Ui,
        salt: (u32, usize, usize),
        m: &Mixer,
        s: &mut Mixer,
        t: &mut Mixer,
        routed: &[usize],
    ) {
        let (_, o, d) = salt;
        let x = m.out(o);
        match x.mode {
            Mode::Mix => {
                let cur = m.gain_db(o, d);
                if let Some(g) = gain_field(ui, salt, cur) {
                    t.set_gain_db(o, d, g);
                }
            }
            Mode::Select if m.inputs < 2 => {
                ui.label(egui::RichText::new("●").weak()).on_hover_text("The only input");
            }
            Mode::Select if x.pin => {
                ui.label(egui::RichText::new("pin").weak()).on_hover_text("Selected by the control pin");
            }
            Mode::Select => {
                let on = m.selected(o) as usize == d;
                if ui.radio(on, "").on_hover_text("Route this input (live-tunable)").clicked() && !on {
                    t.out_mut(o).select = d as u16;
                }
            }
            Mode::Crossfade => {
                let (a, b) = m.crossfade_inputs(o);
                ui.horizontal(|ui| {
                    let ra = ui.selectable_label(a as usize == d, "A").on_hover_text(
                        "Input A (position 0). Changes the program (a full download when Live).",
                    );
                    if ra.clicked() {
                        s.out_mut(o).a = d as u16;
                    }
                    let rb = ui.selectable_label(b as usize == d, "B").on_hover_text(
                        "Input B (position 1). Changes the program (a full download when Live).",
                    );
                    if rb.clicked() {
                        s.out_mut(o).b = d as u16;
                    }
                });
            }
            Mode::Route => {
                let at = routed.iter().position(|&r| r == o).unwrap_or(0);
                let source = m.route_input() as usize == d;
                let on = source && m.route_select() as usize == at;
                if m.route.pin && routed.len() >= 2 {
                    let text = if source { "pin" } else { "" };
                    ui.label(egui::RichText::new(text).weak()).on_hover_text("Routed by the control pin");
                    return;
                }
                let hint = if source {
                    "Carry the routed input on this output (live-tunable)"
                } else {
                    "Route this input instead (changes the program)"
                };
                if ui.radio(on, "").on_hover_text(hint).clicked() && !on {
                    if source {
                        t.route.select = at as u16;
                    } else {
                        s.route.input = d as u16;
                        s.route.select = at as u16;
                    }
                }
            }
        }
    }
}

/// Whether output `o`'s column offers a control-pin checkbox (Select with several inputs,
/// Crossfade, the first of two or more Route outputs).
fn mixer_has_pin_option(m: &Mixer, o: usize, routed: &[usize]) -> bool {
    match m.mode(o) {
        Mode::Select => m.inputs >= 2,
        Mode::Crossfade => true,
        Mode::Route => routed.len() >= 2 && routed[0] == o,
        Mode::Mix => false,
    }
}

/// A crosspoint gain field: dB, "off" at the bottom of its range. Returns the new gain when edited.
fn gain_field(ui: &mut egui::Ui, salt: (u32, usize, usize), cur: Option<f64>) -> Option<Option<f64>> {
    let mut v = cur.unwrap_or(OFF_DB).clamp(OFF_DB, MAX_DB);
    let before = v;
    let r = ui
        .push_id(("mixer_gain", salt), |ui| {
            ui.add(
                egui::DragValue::new(&mut v)
                    .range(OFF_DB..=MAX_DB)
                    .speed(0.2)
                    .update_while_editing(false)
                    .custom_formatter(|v, _| if v < -138.0 { "off".into() } else { format!("{v:.1} dB") })
                    .custom_parser(|s| {
                        let s = s.trim();
                        if s.eq_ignore_ascii_case("off") {
                            return Some(OFF_DB);
                        }
                        s.trim_end_matches("dB").trim().parse().ok()
                    }),
            )
        })
        .inner
        .on_hover_text("Crosspoint gain (live-tunable). Right-click for 0 dB / off.");
    let mut set = None;
    r.context_menu(|ui| {
        if ui.button("0 dB").clicked() {
            set = Some(Some(0.0));
            ui.close();
        }
        if ui.button("Off").clicked() {
            set = Some(None);
            ui.close();
        }
    });
    if set.is_some() {
        return set;
    }
    (v != before).then_some((v >= -138.0).then_some(v))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sigma100::native::mixer::{Output, Route};

    fn test_app(tag: &str) -> (App, std::path::PathBuf) {
        let cfg = std::env::temp_dir().join(format!("adau-editor-test-mixer-{tag}-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &cfg);
        (App::new(), cfg)
    }

    fn wire(app: &mut App, from: PinAddr, to: PinAddr) {
        app.wires.push(Wire { from, to, elbow: false, bend: None, route: Vec::new() });
    }

    fn mixer_of(app: &App, i: usize) -> &Mixer {
        match app.nodes[i].native.as_ref() {
            Some(NativeBlock::Mixer(m)) => m,
            other => panic!("not a mixer: {other:?}"),
        }
    }

    /// In → mixer `m` → one Output per output pin (the first 12); every input wired (serial k on
    /// input pin k). Returns the mixer's node.
    fn mixer_doc(app: &mut App, m: Mixer) -> usize {
        app.reset_document();
        app.add_node_at(Kind::In { mode: InMode::I2s }, Pos2::ZERO);
        app.add_node_at(Kind::Cell(mixer::CLASS.into()), Pos2::new(200.0, 0.0));
        let g = app.nodes.len() - 1;
        app.nodes[g].native = Some(NativeBlock::Mixer(m));
        app.nodes[g].refresh_native();
        for p in 0..app.nodes[g].ins.min(8) {
            wire(app, (0, p), (g, p));
        }
        for (p, &(_, digout)) in DIGOUTS.iter().enumerate().take(app.nodes[g].outs) {
            app.add_node_at(Kind::Out { digout }, Pos2::new(400.0, 40.0 * p as f32));
            let out = app.nodes.len() - 1;
            wire(app, (g, p), (out, 0));
        }
        g
    }

    /// The wires on node `g`, as (pin key, other end) pairs.
    fn keyed_wires(app: &App, g: usize) -> Vec<(PinKey, PinAddr)> {
        let (ins, outs) = mixer_of(app, g).pin_keys();
        let mut v: Vec<(PinKey, PinAddr)> = app
            .wires
            .iter()
            .filter_map(|w| match (w.to.0 == g, w.from.0 == g) {
                (true, _) => Some((ins[w.to.1], w.from)),
                (_, true) => Some((outs[w.from.1], w.to)),
                _ => None,
            })
            .collect();
        v.sort_by_key(|(k, a)| (format!("{k:?}"), *a));
        v
    }

    /// Structural edits keep every wire on the pin it was on (a control pin appearing in front moves
    /// every input pin; more channels, inputs or outputs move pins too), and drop only the wires of
    /// removed pins.
    #[test]
    fn structural_edits_keep_wires_on_their_pins() {
        let (mut app, cfg) = test_app("remap");
        let g = mixer_doc(&mut app, Mixer::mix(2, 3, 2));
        let before = keyed_wires(&app, g);
        assert_eq!(before.len(), 6 + 4);
        // A Select output with its index on a control pin: pins shift by one, wires follow.
        let mut m = mixer_of(&app, g).clone();
        *m.out_mut(1) = Output { mode: Mode::Select, pin: true, ..Output::default() };
        app.set_native_mixer(g, m);
        assert_eq!(app.nodes[g].ins, 7);
        assert_eq!(keyed_wires(&app, g), before, "every wire on its pin");
        assert!(app.wires.iter().all(|w| w.to != (g, 0)), "the new control pin is open");
        // Three channels: every pin moves, the existing channels keep their wires.
        let mut m = mixer_of(&app, g).clone();
        m.channels = 3;
        app.set_native_mixer(g, m);
        assert_eq!(keyed_wires(&app, g), before);
        // Back to mono, two inputs: the right channels and input 3 go.
        let mut m = mixer_of(&app, g).clone();
        (m.channels, m.inputs) = (1, 2);
        app.set_native_mixer(g, m);
        let after = keyed_wires(&app, g);
        let kept: Vec<_> = before
            .iter()
            .filter(|(k, _)| match k {
                PinKey::Input { group, channel } => *group < 2 && *channel == 0,
                PinKey::Output { channel, .. } => *channel == 0,
                PinKey::Control(_) => true,
            })
            .cloned()
            .collect();
        assert_eq!(after, kept);
        // The generic setting path (and the fuzz / tests driving it) remaps the same way.
        let k = mixer_of(&app, g).settings().iter().position(|s| s.label == "Output 2 control pin").unwrap();
        app.set_native_setting(g, k, 0);
        assert_eq!(keyed_wires(&app, g), kept);
        compile::compile_ic(&app.build_ic()).expect("compiles");
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// Live tuning: a selection, a crosspoint gain, a crossfade position and the route destination
    /// are parameter-only changes in both compiler modes; a mode change is not.
    #[test]
    fn tunable_matrix_edits_are_parameter_only() {
        let (mut app, cfg) = test_app("live");
        let mut m = Mixer::mix(2, 3, 5);
        *m.out_mut(1) = Output { mode: Mode::Select, clickless: true, ..Output::default() };
        *m.out_mut(2) = Output::new(Mode::Crossfade);
        *m.out_mut(3) = Output::new(Mode::Route);
        *m.out_mut(4) = Output::new(Mode::Route);
        type Edit = (&'static str, fn(&mut Mixer));
        let edits: [Edit; 5] = [
            ("selection", |m| m.out_mut(1).select = 2),
            ("gain", |m| m.set_gain_db(0, 1, Some(-12.0))),
            ("position", |m| m.out_mut(2).position = 0.7),
            ("route", |m| m.route.select = 1),
            ("slew", |m| m.out_mut(1).slew = 9),
        ];
        for mode in [CompilerMode::Compatible, CompilerMode::Optimised] {
            for (what, edit) in edits {
                let g = mixer_doc(&mut app, m.clone());
                app.compiler = mode;
                let before = app.compile_program().unwrap();
                let wires = app.wires.len();
                let mut t = m.clone();
                edit(&mut t);
                app.set_native_mixer(g, t);
                let after = app.compile_program().unwrap();
                assert!(after.same_layout(&before), "{what} {mode:?}");
                assert!(!after.param_diff(&before).is_empty(), "{what} {mode:?}");
                assert_eq!(app.wires.len(), wires, "{what}");
            }
            let g = mixer_doc(&mut app, m.clone());
            let before = app.compile_program().unwrap();
            let mut t = m.clone();
            t.out_mut(0).clickless = true;
            app.set_native_mixer(g, t);
            assert!(!app.compile_program().unwrap().same_layout(&before), "{mode:?}");
        }
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// A project saved with the replaced blocks (`Native.Mux`, `Native.Crossfade`, `Native.Demux`
    /// nodes, their settings in the old encoding) loads as mixers with their settings and wires, and
    /// plays what the same mixers built directly play.
    #[test]
    fn replaced_blocks_load_as_mixers() {
        let (mut app, cfg) = test_app("migrate");
        // The replaced blocks' settings as they were stored (externally tagged, named fields).
        #[derive(serde::Serialize)]
        enum Old {
            Mux { channels: u16, inputs: u16, clickless: bool, select: u16, slew: u8 },
            Crossfade { channels: u16, position: f64, position_pin: bool },
            Demux { channels: u16, outputs: u16, select: u16 },
        }
        let cases = [
            (
                "Native.Mux",
                Some(Old::Mux { channels: 2, inputs: 3, clickless: true, select: 2, slew: 9 }),
                Mixer {
                    outs: vec![Output {
                        mode: Mode::Select,
                        clickless: true,
                        select: 2,
                        slew: 9,
                        ..Output::default()
                    }],
                    ..Mixer::mix(2, 3, 1)
                },
            ),
            (
                "Native.Crossfade",
                Some(Old::Crossfade { channels: 1, position: 0.25, position_pin: true }),
                Mixer {
                    outs: vec![Output {
                        mode: Mode::Crossfade,
                        pin: true,
                        position: 0.25,
                        ..Output::default()
                    }],
                    ..Mixer::mix(1, 2, 1)
                },
            ),
            (
                "Native.Demux",
                Some(Old::Demux { channels: 1, outputs: 3, select: 1 }),
                Mixer { route: Route { select: 1, ..Route::default() }, ..Mixer::demux(1, 3) },
            ),
            ("Native.Mux", None, Mixer::select(1, 2, false)),
        ];
        for (class, stored, want) in cases {
            let g = mixer_doc(&mut app, want.clone());
            let wires = app.wires.len();
            let expected = app.compile_program().unwrap();
            let mut doc = app.to_doc();
            doc.nodes[g].kind = project::KindDoc::Cell { class: class.into() };
            doc.nodes[g].native = stored.map(|old| {
                let raw = rmp_serde::to_vec_named(&old).unwrap();
                rmp_serde::from_slice::<project::NativeDoc>(&raw).unwrap()
            });
            assert!(!matches!(doc.nodes[g].native, Some(project::NativeDoc::Known(_))), "{class}");
            let bytes = doc.to_bytes();
            app.apply_doc(project::ProjectFile::from_bytes(&bytes).unwrap());
            assert!(matches!(&app.nodes[g].kind, Kind::Cell(c) if c == mixer::CLASS), "{class}");
            assert_eq!(mixer_of(&app, g), &want, "{class}");
            assert_eq!(app.wires.len(), wires, "{class}: wires kept");
            let got = app.compile_program().unwrap();
            assert!(got.same_layout(&expected) && got.param_diff(&expected).is_empty(), "{class}");
            // Saved again, it is a mixer.
            let saved = app.to_doc();
            assert!(
                matches!(&saved.nodes[g].kind, project::KindDoc::Cell { class } if class == mixer::CLASS)
            );
        }
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// The matrix renders headlessly for every mode, and its title follows the routing.
    #[test]
    fn matrix_panel_renders() {
        let (mut app, cfg) = test_app("render");
        let mut mixed = Mixer::mix(2, 3, 5);
        *mixed.out_mut(1) = Output { mode: Mode::Select, clickless: true, ..Output::default() };
        *mixed.out_mut(2) = Output { mode: Mode::Crossfade, pin: true, ..Output::default() };
        *mixed.out_mut(3) = Output::new(Mode::Route);
        *mixed.out_mut(4) = Output::new(Mode::Route);
        let ctx = egui::Context::default();
        for (m, title) in [
            (mixed, "Mixer"),
            (Mixer::router(1, 4), "Router"),
            (Mixer::select(1, 1, false), "Source select"),
            (Mixer::crossfade(1), "Crossfade"),
            (Mixer::demux(1, 4), "Demux"),
        ] {
            let g = mixer_doc(&mut app, m);
            assert_eq!(app.nodes[g].title(), title);
            app.sel_nodes = vec![g];
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, egui::Vec2::new(1200.0, 800.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |root| app.properties_panel(root));
            out.textures_delta.clear();
        }
        let _ = std::fs::remove_dir_all(cfg);
    }
}
