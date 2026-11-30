//! The Properties panel and per-node editors (crossover, EQ, first-order, limiter, repeaters).

use super::*;
use sigma100::curves::{CurveFamily, GeneralCurve};

/// Colour code for a gain level: green (cut) → amber (unity, 0 dB) → red (boost).
pub(crate) fn gain_color(db: f64, min_db: f64, max_db: f64) -> Color32 {
    let lerp = |a: Color32, b: Color32, t: f32| {
        let t = t.clamp(0.0, 1.0);
        let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t) as u8;
        Color32::from_rgb(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()))
    };
    let green = Color32::from_rgb(38, 110, 58);
    let amber = Color32::from_rgb(150, 128, 40);
    let red = Color32::from_rgb(165, 52, 46);
    if db >= 0.0 {
        lerp(amber, red, (db / max_db) as f32)
    } else {
        lerp(amber, green, (db / min_db) as f32)
    }
}

/// A vertical gain fader (linear-potentiometer style) with a colour-coded scale — green at the
/// bottom (cut), amber at 0 dB (unity), red at the top (boost) — a draggable knob, and dB ticks
/// on the right. Mutates `db` in place; returns true if the user moved it.
pub(crate) fn vertical_gain_fader(ui: &mut egui::Ui, db: &mut f64, min_db: f64, max_db: f64) -> bool {
    let size = Vec2::new(62.0, 200.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let p = ui.painter_at(rect);
    let track = Rect::from_min_max(
        Pos2::new(rect.left() + 8.0, rect.top() + 10.0),
        Pos2::new(rect.left() + 32.0, rect.bottom() - 10.0),
    );
    let span = (max_db - min_db) as f32;
    let y_of = |v: f64| track.bottom() - ((v - min_db) as f32 / span) * track.height();
    let db_of =
        |y: f32| min_db + ((track.bottom() - y) / track.height()).clamp(0.0, 1.0) as f64 * (max_db - min_db);

    // colour-coded gradient background (thin horizontal slices)
    let slices = 56;
    for k in 0..slices {
        let t0 = k as f32 / slices as f32;
        let t1 = (k + 1) as f32 / slices as f32;
        let vmid = min_db + ((t0 + t1) / 2.0) as f64 * (max_db - min_db);
        let c = gain_color(vmid, min_db, max_db);
        let y_top = track.bottom() - t1 * track.height();
        let y_bot = track.bottom() - t0 * track.height();
        p.rect_filled(
            Rect::from_min_max(Pos2::new(track.left(), y_top), Pos2::new(track.right(), y_bot)),
            0.0,
            c,
        );
    }
    p.rect(
        track,
        3.0,
        Color32::TRANSPARENT,
        Stroke::new(1.0_f32, Color32::from_gray(70)),
        egui::StrokeKind::Inside,
    );

    // dB ticks + labels on the right
    for &tick in &[max_db, 12.0, 6.0, 0.0, -12.0, -24.0, -48.0, min_db] {
        if tick > max_db || tick < min_db {
            continue;
        }
        let y = y_of(tick);
        let unity = tick == 0.0;
        p.line_segment(
            [Pos2::new(track.right(), y), Pos2::new(track.right() + if unity { 6.0 } else { 4.0 }, y)],
            Stroke::new(
                if unity { 1.5_f32 } else { 1.0_f32 },
                Color32::from_gray(if unity { 220 } else { 120 }),
            ),
        );
        if unity {
            // emphasise the 0 dB (unity) line across the track
            p.line_segment(
                [Pos2::new(track.left(), y), Pos2::new(track.right(), y)],
                Stroke::new(1.5_f32, Color32::from_gray(235)),
            );
        }
        p.text(
            Pos2::new(track.right() + 8.0, y),
            egui::Align2::LEFT_CENTER,
            format!("{:+.0}", tick),
            egui::FontId::proportional(9.0),
            Color32::from_gray(if unity { 210 } else { 150 }),
        );
    }

    // knob at the current level
    let yh = y_of((*db).clamp(min_db, max_db));
    let knob =
        Rect::from_min_max(Pos2::new(track.left() - 4.0, yh - 6.0), Pos2::new(track.right() + 4.0, yh + 6.0));
    p.rect(
        knob,
        3.0,
        Color32::from_gray(238),
        Stroke::new(1.0_f32, Color32::from_gray(30)),
        egui::StrokeKind::Inside,
    );
    p.line_segment(
        [Pos2::new(knob.left() + 2.0, yh), Pos2::new(knob.right() - 2.0, yh)],
        Stroke::new(1.0_f32, Color32::from_gray(90)),
    );

    // drag / click to set
    let mut changed = false;
    if resp.dragged() || resp.clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            let v = db_of(pos.y).clamp(min_db, max_db);
            if (v - *db).abs() > 1e-9 {
                *db = v;
                changed = true;
            }
        }
    }
    changed
}

/// Scrolling for the properties views: scroll bar + mouse wheel, never drag (dragging faders and
/// plot handles must not scroll the panel instead).
const WHEEL_AND_BAR: egui::scroll_area::ScrollSource = egui::scroll_area::ScrollSource {
    scroll_bar: true,
    mouse_wheel: true,
    ..egui::scroll_area::ScrollSource::NONE
};

/// A properties view's vertical scroll area. Its bar is solid, with room reserved beside the
/// content: egui's default floating bar is drawn over the content's right edge, where the plots,
/// the "Show phase" toggle and the band columns sit.
fn props_scroll(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    ui.scope(|ui| {
        ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
        egui::ScrollArea::vertical().auto_shrink([false, false]).scroll_source(WHEEL_AND_BAR).show(ui, add);
    });
}

impl App {
    /// The Properties side panel: the selected node's (or wire's) properties under a fixed header.
    pub(crate) fn properties_panel(&mut self, root: &mut egui::Ui) {
        // One panel id, so its width only changes when the user drags it: selecting another cell or
        // switching a family variant (e.g. to the fixed-curve limiter) must not resize the panel.
        // The plots and band grids adapt to whatever width it has.
        let (panel_id, panel_w) = ("params", 280.0);
        if self.props_hidden {
            self.props_reveal_strip(root);
            return;
        }
        egui::Panel::right(panel_id).resizable(true).default_size(panel_w).show(root, |ui| {
            let one = if self.sel_nodes.len() == 1 { Some(self.sel_nodes[0]) } else { None };
            let one = one.filter(|&i| i < self.nodes.len());
            ui.horizontal(|ui| {
                ui.heading("Properties");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let sc = ui.ctx().format_shortcut(&crate::edit::SC_TOGGLE_PROPS);
                    if ui.button("Hide ›").on_hover_text(format!("Hide this panel ({sc})")).clicked() {
                        self.set_props_hidden(true);
                    }
                    if let Some(i) = one {
                        if ui
                            .button("Pop out")
                            .on_hover_text(
                                "Open this node's properties in a floating window (view several nodes at once)",
                            )
                            .clicked()
                        {
                            let id = self.nodes[i].id;
                            if !self.popups.contains(&id) {
                                self.popups.push(id);
                            }
                        }
                    }
                });
            });
            // Everything under the header scrolls when it's taller than the window. No drag-to-scroll:
            // dragging faders / plot handles must never scroll the panel instead.
            props_scroll(ui, |ui| {
                // single selected wire → routing controls
                let one_wire = if self.sel_nodes.is_empty() && self.sel_wires.len() == 1 {
                    Some(self.sel_wires[0]).filter(|&wi| wi < self.wires.len())
                } else { None };
                if let Some(wi) = one_wire {
                    ui.label("Wire");
                    ui.separator();
                    let mut elbow = self.wires[wi].elbow;
                    if ui.checkbox(&mut elbow, "90° routing").on_hover_text("Right-angle wire (double-clicking the wire also toggles this)").changed() {
                        self.wires[wi].elbow = elbow;
                    }
                    if self.wires[wi].elbow {
                        let w = &mut self.wires[wi];
                        ui.add_enabled_ui(w.bend.is_some() || !w.route.is_empty(), |ui| {
                            if ui.button("Reset route").on_hover_text("Back to one centred vertical. On the canvas, drag a segment to move it; dragging the segment next to a pin adds two corners").clicked() {
                                (w.bend, w.route) = (None, Vec::new());
                            }
                        });
                    }
                    ui.separator();
                    if ui.button("Delete wire (Del)").clicked() { self.delete_selection(); }
                } else if self.sel_nodes.len() > 1 || !self.sel_wires.is_empty() {
                    ui.label(format!("{} cell(s), {} wire(s) selected.", self.sel_nodes.len(), self.sel_wires.len()));
                    ui.separator();
                    if ui.button("Delete selection (Del)").clicked() { self.delete_selection(); }
                }
                if let Some(i) = one {
                    self.node_props_body(ui, i);
                } else if self.sel_nodes.is_empty() && self.sel_wires.is_empty() {
                    ui.label("Select a cell to edit its parameters.\n\nLeft-drag: marquee select · Right-drag: pan · Scroll: zoom · Del: delete");
                }
            });
        });
    }

    /// The collapsed Properties panel: a slim full-height strip on the right edge with an arrow and a
    /// rotated label; it highlights on hover and a click brings the panel back.
    fn props_reveal_strip(&mut self, root: &mut egui::Ui) {
        let ctx = root.ctx().clone();
        let ctx = &ctx;
        egui::Panel::right("params_hidden").resizable(false).exact_size(22.0).show(root, |ui| {
            let rect = ui.max_rect().expand2(egui::vec2(ui.spacing().item_spacing.x, 0.0));
            let sc = ctx.format_shortcut(&crate::edit::SC_TOGGLE_PROPS);
            let resp = ui
                .interact(rect, egui::Id::unique("props_reveal_strip"), Sense::click())
                .on_hover_text(format!("Show the Properties panel ({sc})"))
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            let v = &ui.visuals().widgets;
            let (bg, fg) = if resp.hovered() {
                (v.hovered.weak_bg_fill, v.hovered.fg_stroke.color)
            } else {
                (Color32::TRANSPARENT, v.inactive.fg_stroke.color)
            };
            let p = ui.painter();
            p.rect_filled(rect, 0.0, bg);
            // "‹" chevron, drawn (not a glyph) so it renders in any font.
            let c = egui::pos2(rect.center().x, rect.top() + 24.0);
            let stroke = Stroke::new(2.0_f32, fg);
            p.line_segment([c + egui::vec2(3.0, -6.0), c + egui::vec2(-3.0, 0.0)], stroke);
            p.line_segment([c + egui::vec2(-3.0, 0.0), c + egui::vec2(3.0, 6.0)], stroke);
            // Vertical "Properties" label down the strip (rotated 90° clockwise about `pos`, so the text body
            // extends to the LEFT of `pos`: anchor half a line right of centre).
            let galley = p.layout_no_wrap("Properties".into(), egui::FontId::proportional(13.0), fg);
            let pos = egui::pos2(rect.center().x + galley.size().y / 2.0, rect.top() + 44.0);
            p.add(
                egui::epaint::TextShape::new(pos, galley, fg)
                    .with_angle(std::f32::consts::FRAC_PI_2)
                    .with_override_text_color(fg),
            );
            if resp.clicked() {
                self.set_props_hidden(false);
            }
        });
    }

    // ---- pop-out property windows: each is a real OS window (its own eframe viewport), so it
    // can be moved anywhere, incl. off the main window / onto another monitor. Take the list out
    // so `node_props_body(&mut self, …)` can borrow self freely; rebuild from those still open.
    pub(crate) fn popup_windows(&mut self, ctx: &egui::Context) {
        let popup_ids = std::mem::take(&mut self.popups);
        let mut still_open = Vec::new();
        for id in popup_ids {
            let Some(idx) = self.nodes.iter().position(|n| n.id == id) else {
                continue;
            };
            let title = format!("{}  (#{})", self.nodes[idx].title(), id);
            let mut keep = true;
            ctx.show_viewport_immediate(
                egui::ViewportId::from_hash_of(("nodeprops", id)),
                egui::ViewportBuilder::default().with_title(&title).with_inner_size([380.0, 560.0]),
                |vctx, _class| {
                    egui::CentralPanel::default().show(vctx, |ui| {
                        props_scroll(ui, |ui| self.node_props_body(ui, idx));
                    });
                    self.note_viewport_interaction(vctx);
                    // the user closed the OS window (title-bar X / Alt-F4)
                    if vctx.input(|i| i.viewport().close_requested()) {
                        keep = false;
                    }
                },
            );
            // keep it unless closed or its backing node was deleted from inside the window
            if keep && self.nodes.iter().any(|n| n.id == id) {
                still_open.push(id);
            }
        }
        self.popups = still_open;
    }

    /// A cell's or output's user-given name, shown as its title on the canvas (empty = the
    /// default title, shown as the hint).
    fn name_field(&mut self, ui: &mut egui::Ui, i: usize) {
        let label = std::mem::take(&mut self.nodes[i].label);
        let hint = self.nodes[i].title();
        self.nodes[i].label = label;
        ui.horizontal(|ui| {
            ui.label("Name");
            ui.add(egui::TextEdit::singleline(&mut self.nodes[i].label).hint_text(hint));
        });
    }

    /// Render the full property UI for node `i` — title, per-kind controls/editors, and the delete
    /// button. Shared by the side panel and the pop-out windows so several nodes can be viewed and
    /// edited in parallel.
    pub(crate) fn node_props_body(&mut self, ui: &mut egui::Ui, i: usize) {
        if i >= self.nodes.len() {
            return;
        }
        ui.label(egui::RichText::new(format!("{}  (#{})", self.nodes[i].title(), self.nodes[i].id)).strong());
        ui.separator();
        match self.nodes[i].kind.clone() {
            Kind::In { .. } => {
                // The serial framing is NOT a per-node parameter — it's the Hardware
                // config's Serial Input format (register 0x081F). The pin labels follow it.
                ui.label(
                    egui::RichText::new(format!(
                        "Serial input format: {}",
                        serial_in_mode_label(self.hw.serial_in_mode())
                    ))
                    .strong(),
                );
                ui.label(
                    egui::RichText::new("Set in Hardware configuration (0x081F); all Input nodes follow it.")
                        .weak(),
                );
                if ui.button("Open Hardware config").clicked() {
                    self.hw_open = true;
                }
                ui.label("All 10 core inputs shown (ch0/1 = ADC L/R, rest serial).\nReads used = highest wired channel + 1.");
            }
            Kind::Out { digout } => {
                let mut d = digout;
                egui::ComboBox::from_label("output route")
                    .selected_text(format!("{} (digout {})", digout_name(d), d))
                    .show_ui(ui, |ui| {
                        for (name, val) in DIGOUTS {
                            ui.selectable_value(&mut d, *val, format!("{name}  (digout {val})"));
                        }
                    });
                self.name_field(ui, i);
                if d != digout {
                    self.nodes[i].kind = Kind::Out { digout: d };
                }
            }
            Kind::Group if self.nodes[i].switch.is_some() => self.switch_properties(ui, i),
            Kind::Group => self.group_properties(ui, i),
            Kind::PortIn { .. } | Kind::PortOut { .. } => {
                let input = matches!(self.nodes[i].kind, Kind::PortIn { .. });
                ui.label(if input {
                    "Brings a signal into this sub-diagram: wire the container's matching input outside."
                } else {
                    "Takes a signal out of this sub-diagram: the container's matching output carries it."
                });
                let hint = self.nodes[i].title();
                ui.horizontal(|ui| {
                    ui.label("Pin label");
                    ui.add(egui::TextEdit::singleline(&mut self.nodes[i].label).hint_text(hint));
                });
            }
            Kind::Cell(n) => {
                // Favorite toggle for the selected cell (mirrors the toolbox star; a family
                // member favorites its family entry).
                ui.horizontal(|ui| {
                    let key = toolbox_key(&n);
                    let is_fav = self.is_favorite(&key);
                    let star = if is_fav { "★ Favorited" } else { "☆ Add to Favorites" };
                    let col = if is_fav { Color32::from_rgb(240, 200, 90) } else { Color32::from_gray(180) };
                    if ui.button(egui::RichText::new(star).color(col)).clicked() {
                        self.toggle_favorite(&key);
                    }
                });
                self.name_field(ui, i);
                // node title shows the friendly name; surface the class + the cell's toolbox path
                ui.label(egui::RichText::new(&n).monospace().small());
                if is_multiband_eq(&n) {
                    ui.label(
                        egui::RichText::new("Synthetic multi-band parametric EQ (not a SigmaStudio cell)")
                            .weak()
                            .small(),
                    );
                } else if is_gpio_input(&n) {
                    ui.label(
                        egui::RichText::new("GPIO input — the level of one multipurpose (MP) pin")
                            .weak()
                            .small(),
                    );
                } else if is_aux_adc_input(&n) {
                    ui.label(
                        egui::RichText::new(
                            "Auxiliary ADC input — reads a pot / control voltage (aux-ADC channel)",
                        )
                        .weak()
                        .small(),
                    );
                } else if let Some(text) = self
                    .catalog
                    .iter()
                    .find(|e| e.key() == self.node_toolbox_key(i))
                    .map(|e| format!("{} › {}", e.path.join(" › "), e.friendly))
                {
                    // Where this cell lives in the toolbox; clicking reveals it there.
                    let origin = if sigma100::native::is_native(&n) {
                        "Native block (its own code generator; see the compiler note below)".to_string()
                    } else {
                        format!("SigmaStudio: {}", catalog::tree_path(&n).replace('.', " › "))
                    };
                    let link = ui
                        .add(egui::Link::new(egui::RichText::new(text).small()))
                        .on_hover_text(format!("Show in the toolbox\n{origin}"));
                    if link.clicked() {
                        self.reveal_key(self.node_toolbox_key(i));
                    }
                }
                ui.separator();
                // Variant selectors for a family member (detector, channels, slew, …).
                if self.family_selectors(ui, i, &n) {
                    // The node is now another class: the rest of the panel follows next frame.
                    return;
                }
                // Add/Remove pins on a growable "repeater" cell (e.g. Signal Mix).
                self.repeat_controls(ui, i, &n);
                // Index muxes: named inputs + where the selection comes from.
                if is_index_mux(&n) {
                    self.mux_selector_properties(ui, i);
                }
                // GPIO input: pin selector (params[0] = MP pin 0..11).
                if is_gpio_input(&n) {
                    let cur = (self.nodes[i].params.first().copied().unwrap_or(0.0).max(0.0) as u8) % 12;
                    let mut pin = cur;
                    let pins = self.pin_ctx(i);
                    ui.horizontal(|ui| {
                        ui.label("Pin");
                        crate::selector::gpio_pin_picker(ui, ("gpio_in_pin", i), &mut pin, &[], &pins);
                    });
                    if pin != cur {
                        self.nodes[i].params = vec![pin as f64];
                        self.configure_pins_for(i);
                    }
                    ui.label(
                        egui::RichText::new(
                            "Reads this pin's level (as SigmaStudio's GPIO input cell does). Picking a \
                             pin sets it to GPIO input (debounced) in Device › Hardware Configuration. To \
                             drive an index (e.g. a Switch's Case pin), go through a Logic › LBuffer (bit \
                             0): it outputs 1 when the pin is high, 0 when low.",
                        )
                        .weak()
                        .small(),
                    );
                    self.hw_notes_ui(ui, i);
                }
                // Aux-ADC input: channel selector (params[0] = channel 0..3).
                if is_aux_adc_input(&n) {
                    let cur = (self.nodes[i].params.first().copied().unwrap_or(0.0).max(0.0) as u8).min(3);
                    let mut ch = cur;
                    let pins = self.pin_ctx(i);
                    ui.horizontal(|ui| {
                        ui.label("Aux-ADC channel");
                        crate::selector::aux_channel_picker(ui, ("aux_in_ch", i), &mut ch, &pins);
                    });
                    if ch != cur {
                        self.nodes[i].params = vec![ch as f64];
                        self.configure_pins_for(i);
                    }
                    ui.label(
                        egui::RichText::new(
                            "Reads a pot / control voltage on this aux-ADC channel. Its output \
                                     is a readback tap — Download, then enable 📊 Meters to see the \
                                     live value. Picking a channel sets its pin to Aux ADC and enables \
                                     the control ADC (Hardware panel).",
                        )
                        .weak()
                        .small(),
                    );
                    self.hw_notes_ui(ui, i);
                }
                // What the cell does (every cell, whichever editor it gets below).
                if let Some(desc) = params::schema(&n).and_then(|s| s.description.as_deref()) {
                    ui.label(egui::RichText::new(desc).weak());
                    ui.add_space(4.0);
                }
                // Native blocks: one generic panel driven by the block's settings and controls.
                if sigma100::native::is_native(&n) {
                    self.native_props(ui, i);
                } else if self.nodes[i].mbeq.is_some() {
                    // Multi-band parametric EQ editor (synthetic cell).
                    self.mbeq_editor(ui, i);
                } else if self.nodes[i].lim.is_some() {
                    // Limiter-with-Indicator editor (writes the 15 coeffs live).
                    self.limiter_editor(ui, i);
                    ui.separator();
                    self.raw_params(ui, i, &n);
                } else if self.nodes[i].fo.is_some() {
                    // First-order filter editor (writes params live).
                    self.fo_editor(ui, i);
                    ui.separator();
                    ui.collapsing("Raw parameters (computed)", |ui| {
                        let pnames = catalog::params(&n).unwrap_or_default();
                        for (k, v) in self.nodes[i].params.iter_mut().enumerate() {
                            let lbl = pnames.get(k).map(|s| s.as_str()).unwrap_or("param");
                            ui.add(
                                egui::DragValue::new(v)
                                    .update_while_editing(false)
                                    .speed(0.001)
                                    .prefix(format!("{lbl}: ")),
                            );
                        }
                    });
                }
                // Crossover cells get a graphical filter-response editor.
                else if self.nodes[i].xover.is_some() {
                    self.crossover_editor(ui, i);
                    ui.separator();
                    ui.collapsing("Raw parameters", |ui| {
                        let pnames = catalog::params(&n).unwrap_or_default();
                        for (k, v) in self.nodes[i].params.iter_mut().enumerate() {
                            let lbl = pnames.get(k).map(|s| s.as_str()).unwrap_or("param");
                            ui.add(
                                egui::DragValue::new(v)
                                    .update_while_editing(false)
                                    .speed(0.001)
                                    .prefix(format!("{lbl}: ")),
                            );
                        }
                    });
                } else if self.nodes[i].eq.is_some() {
                    // EQ-family cells get a graphical parametric-EQ editor that writes
                    // its biquads straight into `params` (compiles live).
                    self.eq_editor(ui, i);
                    ui.separator();
                    ui.collapsing("Raw parameters (computed)", |ui| {
                        let pnames = catalog::params(&n).unwrap_or_default();
                        for (k, v) in self.nodes[i].params.iter_mut().enumerate() {
                            let lbl = pnames.get(k).map(|s| s.as_str()).unwrap_or("param");
                            ui.add(
                                egui::DragValue::new(v)
                                    .update_while_editing(false)
                                    .speed(0.001)
                                    .prefix(format!("{lbl}: ")),
                            );
                        }
                    });
                } else if is_index_mux(&n) && n != "DCinputmuxAlgSlew" {
                    // A Mux's settings are its inputs + selector (above); the cell it compiles to
                    // gets its parameters from them.
                } else {
                    // Semantic controls for the common favorites (gain/DC/mute/mixer/
                    // combiners); raw DragValues for everything else.
                    self.cell_props(ui, i, &n);
                }
            }
        }
        ui.separator();
        if ui.button("Delete cell (Del)").clicked() {
            self.sel_nodes = vec![i];
            self.delete_selection();
        }
    }

    /// Add/Remove-pins control for a growable "repeater" cell (`catalog::repeat` is Some). Shows the
    /// current unit count and +/- buttons (clamped to `[min, max]`), labelled by grow direction
    /// ("inputs" / "outputs" / "channels"). Editing calls `apply_repeat`, which re-derives the pins
    /// and prunes wires to removed pins. No-op for non-growable cells.
    pub(crate) fn repeat_controls(&mut self, ui: &mut egui::Ui, i: usize, class: &str) {
        let Some(r) = grow_info(class) else {
            return;
        };
        let (unit, count) = match r.dir {
            // A Mux's selectable inputs (a stereo pair counts once; the select pin doesn't).
            _ if is_index_mux(class) => ("inputs", self.nodes[i].mux_cases()),
            catalog::RepeatDir::Inputs => ("inputs", self.nodes[i].ins),
            catalog::RepeatDir::Outputs => ("outputs", self.nodes[i].outs),
            catalog::RepeatDir::Channels => ("channels", self.nodes[i].ins),
        };
        let cur = self.nodes[i].repeat;
        let (lo, hi) = compile::repeat_bounds(class).unwrap_or((r.min, r.max));
        ui.horizontal(|ui| {
            let unit = if count == 1 { unit.trim_end_matches('s') } else { unit };
            ui.label(egui::RichText::new(format!("{count} {unit}")).strong());
            if ui
                .add_enabled(cur < hi, egui::Button::new("+ Add"))
                .on_hover_text(format!("Add one ({lo} … {hi} units)"))
                .clicked()
            {
                self.apply_repeat(i, cur + 1);
            }
            if ui
                .add_enabled(cur > lo, egui::Button::new("- Remove"))
                .on_hover_text("Remove the last (drops any wires attached to it)")
                .clicked()
            {
                self.apply_repeat(i, cur.saturating_sub(1));
            }
        });
        ui.separator();
    }

    /// Properties of a cell without a dedicated editor: SigmaStudio's own controls for it (from the
    /// param-semantics schema), one group per repeat unit, plus every raw coefficient under
    /// "Advanced". All edits write straight into `params`, so they compile live.
    pub(crate) fn cell_props(&mut self, ui: &mut egui::Ui, i: usize, class: &str) {
        if self.nodes[i].params.is_empty() {
            ui.label(egui::RichText::new("No parameters: wire signals in.").weak().small());
            if let Some(notes) = params::schema(class).and_then(|s| s.notes.as_deref()) {
                ui.label(egui::RichText::new(notes).weak().small());
            }
            return;
        }
        let mut changed = false;
        let delay = sigma100::delay::is_delay(class);
        let auto_reserve = delay && auto_delay_reserve(class);
        if delay && !auto_reserve {
            changed |= self.delay_length(ui, i);
        }
        if self.nodes[i].curve.is_some() {
            changed |= self.std_curve_editor(ui, i);
        }
        if let Some((family, _)) = general_curve_family(class) {
            changed |= self.general_curve_editor(ui, i, family);
        }
        let ctrls = params::controls(class);
        let layout = self.nodes[i].layout();
        if let Some(layout) = layout.as_ref().filter(|l| l.value_count() > 0) {
            if self.nodes[i].controls.len() == layout.value_count() {
                changed |= self.schema_controls(ui, i, class, layout);
            }
        } else if self.nodes[i].schema_class().is_some() && ctrls.is_empty() {
            ui.label(
                egui::RichText::new("No editable controls — see Advanced for the raw coefficients.").weak(),
            );
        }
        if auto_reserve {
            changed |= self.delay_reserve(ui, i);
        }
        if changed {
            self.nodes[i].apply_controls();
        }
        ui.add_space(4.0);
        self.raw_params(ui, i, class);
    }

    /// The schema controls of node `i`, laid out as SigmaStudio's coefficients are: a control with
    /// one coefficient in a multi-unit cell is shared by every unit; the others get one group (or
    /// fader) per unit. Returns true when a value changed.
    fn schema_controls(&mut self, ui: &mut egui::Ui, i: usize, class: &str, layout: &params::Layout) -> bool {
        let ctrls = params::controls(class);
        let units = layout.counts.iter().copied().max().unwrap_or(1).max(1);
        let unit_name = |u: usize| -> String {
            match grow_info(class).map(|r| r.dir) {
                Some(catalog::RepeatDir::Inputs) => format!("Input {}", u + 1),
                Some(catalog::RepeatDir::Outputs) => format!("Output {}", u + 1),
                _ => format!("Channel {}", u + 1),
            }
        };
        let all_units = match grow_info(class).map(|r| r.dir) {
            Some(catalog::RepeatDir::Inputs) => "all inputs",
            Some(catalog::RepeatDir::Outputs) => "all outputs",
            _ => "all channels",
        };
        let unit = std::cell::Cell::new(self.delay_unit);
        // A fractional delay's value is a percentage of its line (simulated: line 200, value 50 =
        // 100 samples); shown converted to time like the whole-sample Delay.
        let line = f64::from(self.nodes[i].delay_reserve());
        let id = self.nodes[i].id;
        // SigmaStudio's whole-sample delay at 0 (see `Node::has_zero_delay`).
        let zero_is_stale = class == crate::node::WHOLE_SAMPLE_DELAY
            && self.compiler == sigma100::optimise::CompilerMode::Compatible;
        let values = &mut self.nodes[i].controls;
        let present: Vec<usize> = (0..ctrls.len()).filter(|&k| layout.counts[k] > 0).collect();
        let shared = |k: usize| units > 1 && layout.counts[k] == 1;
        let mut changed = false;
        if present.iter().all(|&k| ctrls[k].kind == params::Kind::GainDb) {
            // Gains, mixers, splitters: a fader strip, one fader per control and unit.
            // Faders in rows that split the panel's width exactly (ui.columns): as many per row as
            // fit, the rest wrap below, so they never widen the panel or need a sideways scroll.
            let items: Vec<(usize, usize)> =
                present.iter().flat_map(|&k| (0..layout.counts[k]).map(move |j| (k, j))).collect();
            const FADER_W: f32 = 64.0;
            let fits =
                ((ui.available_width() / (FADER_W + ui.spacing().item_spacing.x)).floor() as usize).max(1);
            let per_row = items.len().clamp(1, fits);
            for row in items.chunks(per_row) {
                ui.columns(per_row, |cols| {
                    for (ui, &(k, j)) in cols.iter_mut().zip(row) {
                        let c = &ctrls[k];
                        let v = &mut values[layout.value_index(k, j)];
                        let caption = match (shared(k), layout.counts[k] > 1, present.len() > 1) {
                            (true, _, _) => format!("{} ({all_units})", c.label),
                            (_, true, true) => format!("{} {}", unit_name(j), c.label),
                            (_, true, false) => unit_name(j),
                            _ => c.label.clone(),
                        };
                        ui.add(egui::Label::new(egui::RichText::new(caption).small()).truncate());
                        changed |= vertical_gain_fader(ui, v, c.min, c.max);
                        // Typed values may go past the fader up to what the coeff holds.
                        changed |= ui
                            .add(
                                egui::DragValue::new(v)
                                    .update_while_editing(false)
                                    .speed(0.2)
                                    .range(c.hard_min..=c.hard_max)
                                    .suffix(" dB"),
                            )
                            .changed();
                    }
                });
            }
            return changed;
        }
        let widget = |ui: &mut egui::Ui, k: usize, j: usize, values: &mut Vec<f64>| -> bool {
            let c = &ctrls[k];
            let is_delay = matches!(c.kind, params::Kind::DelaySamples | params::Kind::DelayFrac);
            let lbl = if is_delay {
                let r = delay_unit_label(ui, &c.label, unit.get());
                if r.double_clicked() {
                    unit.set(unit.get().next());
                }
                r
            } else {
                ui.label(&c.label)
            };
            let hover = match (&c.note, shared(k)) {
                (Some(n), true) => format!("{n}\nOne control for {all_units} (as in SigmaStudio)."),
                (None, true) => format!("One control for {all_units} (as in SigmaStudio)."),
                (Some(n), false) => n.clone(),
                (None, false) => String::new(),
            };
            if !hover.is_empty() {
                lbl.on_hover_text(hover);
            }
            let v = &mut values[layout.value_index(k, j)];
            let ch = if is_delay {
                // Samples per unit of the stored value, and the longest delay in samples: a
                // whole-sample delay may use all of data RAM (its line grows to fit).
                let (per, max) = match c.kind {
                    params::Kind::DelaySamples => (1.0, sigma100::asm::DATA_RAM_SIZE as f64),
                    _ => (line / 100.0, line),
                };
                let integer = c.kind.is_integer();
                ui.horizontal(|ui| {
                    let mut samples = *v * per;
                    let r = delay_value(ui, &mut samples, c.hard_min * per, max, unit.get(), integer);
                    let r = match &c.note {
                        Some(n) => r.on_hover_text(n),
                        None => r,
                    };
                    if r.changed() && per > 0.0 {
                        *v = samples / per;
                    }
                    delay_alt_label(ui, *v * per, unit.get());
                    if zero_is_stale && c.kind == params::Kind::DelaySamples && v.round() <= 0.0 {
                        ui.colored_label(ui.visuals().warn_fg_color, "⚠").on_hover_text(
                            "With the Compatible compiler a delay of 0 isn't a pass-through: \
                             SigmaStudio's delay reads its line before writing it, so it plays stale \
                             data. The Optimised compiler makes 0 a wire; or use at least 1 sample.",
                        );
                    }
                    r.changed()
                })
                .inner
            } else {
                control_widget(ui, c, v)
            };
            ui.end_row();
            ch
        };
        // Controls that apply to the whole cell come first, then one group per unit.
        let whole: Vec<usize> = present.iter().copied().filter(|&k| units == 1 || shared(k)).collect();
        if !whole.is_empty() {
            egui::Grid::new(("cell_ctrls", id)).num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
                for &k in &whole {
                    changed |= widget(ui, k, 0, values);
                }
            });
        }
        if units > 1 {
            for j in 0..units {
                let per: Vec<usize> =
                    present.iter().copied().filter(|&k| !shared(k) && j < layout.counts[k]).collect();
                if per.is_empty() {
                    continue;
                }
                egui::CollapsingHeader::new(unit_name(j))
                    .id_salt(("cell_unit", id, j))
                    .default_open(j < 4)
                    .show(ui, |ui| {
                        egui::Grid::new(("cell_unit_ctrls", id, j)).num_columns(2).spacing([8.0, 6.0]).show(
                            ui,
                            |ui| {
                                for &k in &per {
                                    changed |= widget(ui, k, j, values);
                                }
                            },
                        );
                    });
            }
        }
        if unit.get() != self.delay_unit {
            self.set_delay_unit(unit.get());
        }
        changed
    }

    /// What a whole-sample delay cell reserves in data RAM: by default exactly its longest Delay
    /// (see [`Node::delay_reserve`]); "Reserve more" keeps a fixed, larger line so the Delay can be
    /// swept live without re-downloading the program. Returns true when it changed.
    fn delay_reserve(&mut self, ui: &mut egui::Ui, i: usize) -> bool {
        let node = &self.nodes[i];
        let reserve = node.delay_reserve();
        let channels = u32::from(node.repeat.max(1));
        let unit = self.delay_unit;
        let k = unit.per_sample();
        let shown = |n: u32| match unit {
            DelayUnit::Samples => format!("{n} samples"),
            _ => format!("{:.*} {}", unit.decimals(true), f64::from(n) * k, unit.suffix()),
        };
        let per_channel = if channels > 1 { " per channel" } else { "" };
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(format!(
                "Reserves {}{per_channel}: {} of the {} words of data RAM.",
                shown(reserve),
                reserve * channels,
                sigma100::asm::DATA_RAM_SIZE
            ))
            .weak()
            .small(),
        )
        .on_hover_text(
            "The delay line grows with the Delay. The ADAU1701 has 2048 words of data RAM for the \
             whole design; a compile error says when it no longer fits.",
        );
        let mut changed = false;
        egui::CollapsingHeader::new("Reserve more (live tuning)")
            .id_salt(("delay_reserve", node.id))
            .default_open(node.max_delay.is_some_and(|n| n > node.longest_delay()))
            .show(ui, |ui| {
                ui.label(
                    egui::RichText::new(
                        "A longer line lets the Delay change on a running board without a \
                         re-download (only a parameter is written). Going past it still works, \
                         but re-downloads the program.",
                    )
                    .weak()
                    .small(),
                );
                let mut fixed = self.nodes[i].max_delay.is_some();
                ui.horizontal(|ui| {
                    changed |= ui.checkbox(&mut fixed, "Reserve up to").changed();
                    let mut samples = f64::from(self.nodes[i].max_delay.unwrap_or(reserve));
                    let r = ui.add_enabled_ui(fixed, |ui| {
                        delay_value(ui, &mut samples, 1.0, sigma100::asm::DATA_RAM_SIZE as f64, unit, true)
                    });
                    if fixed {
                        let n = samples.round().max(1.0) as u32;
                        changed |= r.inner.changed() || self.nodes[i].max_delay != Some(n);
                        self.nodes[i].max_delay = Some(n);
                    } else {
                        self.nodes[i].max_delay = None;
                    }
                });
            });
        changed
    }

    /// The delay-line length of a delay cell (SigmaStudio's "max delay"): reserved in data RAM per
    /// channel, and the upper bound of the Delay control. Returns true when it changed.
    fn delay_length(&mut self, ui: &mut egui::Ui, i: usize) -> bool {
        let n = self.nodes[i].max_delay.unwrap_or(sigma100::delay::DEFAULT_MAX_DELAY);
        let unit = self.delay_unit;
        let max = sigma100::asm::DATA_RAM_SIZE as f64;
        let mut samples = f64::from(n);
        let mut changed = false;
        ui.horizontal(|ui| {
            if delay_unit_label(ui, "Max delay", unit).double_clicked() {
                self.set_delay_unit(unit.next());
            }
            changed = delay_value(ui, &mut samples, 1.0, max, unit, true)
                .on_hover_text(
                    "Delay-line length reserved in data RAM for each channel (SigmaStudio's \"max \
                     delay\"); the Delay below is a fraction of it. The ADAU1701 has 2048 words \
                     of data RAM in total.",
                )
                .changed();
            delay_alt_label(ui, samples, unit);
        });
        let samples = samples.round().clamp(1.0, max) as u32;
        if changed && samples != n {
            self.nodes[i].max_delay = Some(samples);
            return true;
        }
        false
    }

    /// Threshold / ratio / expander / knee of a "Standard" compressor and its transfer curve, as in
    /// SigmaStudio's curve editor. The cell's 34-word gain table is generated from these.
    fn std_curve_editor(&mut self, ui: &mut egui::Ui, i: usize) -> bool {
        let Some(mut curve) = self.nodes[i].curve else { return false };
        let mut changed = false;
        ui.label(egui::RichText::new("Compression curve").strong());
        egui::Grid::new(("std_curve", self.nodes[i].id)).num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
            ui.label("Threshold");
            changed |= ui
                .add(
                    egui::DragValue::new(&mut curve.threshold_db)
                        .update_while_editing(false)
                        .range(-90.0..=6.0)
                        .speed(0.2)
                        .suffix(" dB"),
                )
                .changed();
            ui.end_row();
            ui.label("Ratio").on_hover_text("Compression above the threshold (N:1); 100 ≈ limiter.");
            changed |= ui
                .add(
                    egui::DragValue::new(&mut curve.ratio)
                        .update_while_editing(false)
                        .range(1.0..=100.0)
                        .speed(0.1)
                        .prefix("1 : "),
                )
                .changed();
            ui.end_row();
            ui.label("Expander ratio").on_hover_text("Expansion below the threshold (1:N); 1 = none.");
            changed |= ui
                .add(
                    egui::DragValue::new(&mut curve.expander_ratio)
                        .update_while_editing(false)
                        .range(1.0..=100.0)
                        .speed(0.1)
                        .prefix("1 : "),
                )
                .changed();
            ui.end_row();
            ui.label("Knee")
                .on_hover_text("Rounding of the corner at the threshold, % of the curve segments.");
            changed |= ui
                .add(
                    egui::DragValue::new(&mut curve.knee)
                        .update_while_editing(false)
                        .range(1.0..=100.0)
                        .speed(0.2)
                        .suffix(" %"),
                )
                .changed();
            ui.end_row();
        });
        curve.knee = curve.knee.round();
        // The transfer curve (output vs input level), with the 1:1 diagonal for reference.
        let gain_db = self.nodes[i]
            .layout()
            .and_then(|l| {
                let ctrls = params::controls(&l.class);
                let s = params::schema(&l.class)?;
                let k = ctrls.iter().position(|c| s.coeffs[c.coeff].name == "attenuation")?;
                self.nodes[i].controls.get(l.value_index(k, 0)).copied()
            })
            .unwrap_or(0.0);
        let pts = curve.points(gain_db);
        let size = egui::vec2(ui.available_width().min(260.0), 160.0);
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 3.0, Color32::from_gray(24));
        let (lo, hi) = (-90.0, 6.0 + gain_db.max(0.0));
        let map = |x: f64, y: f64| {
            let fx = ((x - lo) / (hi - lo)) as f32;
            let fy = ((y - lo) / (hi - lo)) as f32;
            Pos2::new(rect.left() + fx * rect.width(), rect.bottom() - fy * rect.height())
        };
        p.line_segment([map(lo, lo), map(hi, hi)], Stroke::new(1.0_f32, Color32::from_gray(70)));
        let line: Vec<Pos2> = pts.iter().map(|&(x, y)| map(x, y.max(lo))).collect();
        p.add(egui::Shape::line(line, Stroke::new(2.0_f32, Color32::from_rgb(120, 200, 255))));
        ui.label(
            egui::RichText::new(format!(
                "Threshold {:.1} dB · {:.1}:1 above · 1:{:.1} below",
                curve.threshold_db, curve.ratio, curve.expander_ratio
            ))
            .weak()
            .small(),
        );
        if changed {
            self.nodes[i].curve = Some(curve);
        }
        changed
    }

    /// The free-form gain curve of a general / peak / combo / full-range / hi-res compressor, as in
    /// SigmaStudio's curve editor: draggable breakpoints over the transfer curve, a Soft Knee
    /// checkbox, a breakpoint list, and a threshold/ratio preset. Returns true when it changed.
    fn general_curve_editor(&mut self, ui: &mut egui::Ui, i: usize, family: CurveFamily) -> bool {
        let id = self.nodes[i].id;
        let Some(mut curve) = self.nodes[i].gcurve.clone() else {
            // Documents saved before curves were editable: keep their raw table until asked.
            ui.label(egui::RichText::new("Gain curve").strong());
            let mut changed = false;
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("The curve table is edited raw (Advanced).").weak().small());
                if ui
                    .button("Edit as curve")
                    .on_hover_text("Replace the table with SigmaStudio's default 1:1 curve and edit it here.")
                    .clicked()
                {
                    self.nodes[i].gcurve = Some(GeneralCurve::default_for(family));
                    changed = true;
                }
            });
            return changed;
        };
        let mut changed = false;
        let top = family.top_db();
        ui.label(egui::RichText::new("Gain curve").strong()).on_hover_text(
            "Output level vs input level, as SigmaStudio's curve editor. The detector level is              compared against this curve; the gain applied is (output − input). A new cell starts              at SigmaStudio's default: 1:1, i.e. no gain change.",
        );
        // ---- Threshold / Ratio / Knee: applied live; read back from a compressor-shaped curve ----
        let shape = curve.as_compressor(family);
        let mem_id = egui::Id::unique(("gcurve_tr", id));
        // SigmaStudio's default curve is 1:1 (no gain change): show it as ratio 1:1, not as a limiter.
        let unity = curve == GeneralCurve::default_for(family);
        let (mut t, mut r): (f64, f64) = shape
            .or_else(|| unity.then_some((-10.0, 1.0)))
            .or_else(|| ui.ctx().data(|d| d.get_temp(mem_id)))
            .unwrap_or((-10.0, 100.0));
        // Two ways to author the same gain table: SigmaStudio-style threshold / ratio, or free-form
        // breakpoints. The DSP only ever sees the resulting table.
        let mut bp = self.nodes[i].curve_breakpoints;
        ui.horizontal(|ui| {
            ui.label("Mode");
            ui.selectable_value(&mut bp, false, "Standard").on_hover_text(
                "Threshold / ratio / knee. Switching here replaces a hand-drawn curve with the \
                 equivalent threshold / ratio one.",
            );
            ui.selectable_value(&mut bp, true, "Breakpoints").on_hover_text(
                "Draw the curve point by point (drag the points on the plot or edit the list).",
            );
        });
        if bp != self.nodes[i].curve_breakpoints {
            self.nodes[i].curve_breakpoints = bp;
            if !bp && shape.is_none() {
                curve = GeneralCurve::compressor(family, t, r, curve.soft_knee);
                changed = true;
            }
        }
        egui::Grid::new(("gcurve_tr_grid", id)).num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
            let (mut th_changed, mut ra_changed) = (false, false);
            if !bp {
                ui.label("Threshold").on_hover_text("Level above which the gain is reduced.");
                th_changed = ui
                    .add(
                        egui::DragValue::new(&mut t)
                            .update_while_editing(false)
                            .range(-89.0..=top - 1.0)
                            .speed(0.2)
                            .suffix(" dB"),
                    )
                    .changed();
                ui.end_row();
                ui.label("Ratio").on_hover_text("Compression above the threshold (N:1); 100:1 is a limiter.");
                ra_changed = ui
                    .add(
                        egui::DragValue::new(&mut r)
                            .update_while_editing(false)
                            .range(1.0..=100.0)
                            .speed(0.1)
                            .suffix(" : 1"),
                    )
                    .changed();
                ui.end_row();
            }
            ui.label("Knee").on_hover_text(
                "Soft rounds every corner over 75 % of its segments, hard over 1 %, as SigmaStudio.",
            );
            ui.horizontal(|ui| {
                changed |= ui.radio_value(&mut curve.soft_knee, false, "Hard").changed();
                changed |= ui.radio_value(&mut curve.soft_knee, true, "Soft").changed();
            });
            ui.end_row();
            if th_changed || ra_changed {
                curve = GeneralCurve::compressor(family, t, r, curve.soft_knee);
                changed = true;
            }
        });
        ui.ctx().data_mut(|d| d.insert_temp(mem_id, (t, r)));
        ui.horizontal(|ui| {
            if ui.small_button("Reset 1:1").on_hover_text("SigmaStudio's default: no gain change.").clicked()
            {
                curve = GeneralCurve::default_for(family);
                changed = true;
            }
        });
        changed |= curve_plot_editor(ui, id, &mut curve, family, bp);
        if changed {
            self.nodes[i].gcurve = Some(curve);
        }
        changed
    }

    /// Every coefficient node `i` actually compiles to (SigmaStudio's own names, grown cells
    /// included): values set by a control or computed are shown read-only; tables and coefficients
    /// the schema can't compute are editable.
    pub(crate) fn raw_params(&mut self, ui: &mut egui::Ui, i: usize, class: &str) {
        let layout = self.nodes[i].layout();
        let names = match &layout {
            Some(l) => l.names.clone(),
            None => sigma100::support::coeff_names(class, self.nodes[i].repeat),
        };
        let roles = layout.as_ref().map(|l| l.roles()).unwrap_or_default();
        egui::CollapsingHeader::new("Advanced (raw coefficients)")
            .id_salt(("raw_params", self.nodes[i].id))
            .default_open(params::controls(class).is_empty() && self.nodes[i].schema_class().is_some())
            .show(ui, |ui| {
                let mut seen = std::collections::HashMap::<&str, usize>::new();
                for (p, v) in self.nodes[i].params.iter_mut().enumerate() {
                    let name =
                        names.get(p).map(|s| if s.is_empty() { "·" } else { s.as_str() }).unwrap_or("param");
                    let occ = seen.entry(name).or_insert(0);
                    *occ += 1;
                    let repeated = names
                        .iter()
                        .filter(|n| (if n.is_empty() { "·" } else { n.as_str() }) == name)
                        .count()
                        > 1;
                    let label = if repeated { format!("{name} #{occ}") } else { name.to_string() };
                    let role = roles.get(p).copied().unwrap_or(params::ParamRole::Raw);
                    ui.horizontal(|ui| match role {
                        params::ParamRole::Control(_) | params::ParamRole::Computed => {
                            ui.label(
                                egui::RichText::new(format!("{label}: {v:.6}")).monospace().small().weak(),
                            )
                            .on_hover_text(
                                if matches!(role, params::ParamRole::Computed) {
                                    "Computed from the controls"
                                } else {
                                    "Set by its control above"
                                },
                            );
                        }
                        _ => {
                            ui.add(
                                egui::DragValue::new(v)
                                    .update_while_editing(false)
                                    .speed(0.001)
                                    .prefix(format!("{label}: ")),
                            );
                        }
                    });
                }
            });
    }
}

/// Whether `class`'s delay line is sized from its Delay control (a whole number of samples). The
/// fractional delays keep SigmaStudio's explicit "max delay": their Delay is scaled by the line.
fn auto_delay_reserve(class: &str) -> bool {
    params::controls(class).iter().any(|c| c.kind == params::Kind::DelaySamples)
}

/// Speed of sound in air at 20 °C, for delays shown as a distance.
const SPEED_OF_SOUND: f64 = 343.0;

/// How delay times are shown and typed in the Properties panel (a UI preference persisted in
/// `ui.txt`); the stored control value is always in samples.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum DelayUnit {
    #[default]
    Ms,
    Meters,
    Samples,
}

impl DelayUnit {
    /// The unit a double-click on a delay label switches to.
    pub(crate) fn next(self) -> Self {
        match self {
            DelayUnit::Ms => DelayUnit::Meters,
            DelayUnit::Meters => DelayUnit::Samples,
            DelayUnit::Samples => DelayUnit::Ms,
        }
    }

    pub(crate) fn suffix(self) -> &'static str {
        match self {
            DelayUnit::Ms => "ms",
            DelayUnit::Meters => "m",
            DelayUnit::Samples => "samples",
        }
    }

    /// The `ui.txt` value.
    pub(crate) fn key(self) -> &'static str {
        match self {
            DelayUnit::Ms => "ms",
            DelayUnit::Meters => "m",
            DelayUnit::Samples => "samples",
        }
    }

    pub(crate) fn from_key(key: &str) -> Option<Self> {
        [DelayUnit::Ms, DelayUnit::Meters, DelayUnit::Samples].into_iter().find(|u| u.key() == key)
    }

    /// This unit's size of one sample at the design rate.
    pub(crate) fn per_sample(self) -> f64 {
        match self {
            DelayUnit::Ms => 1000.0 / FS,
            DelayUnit::Meters => SPEED_OF_SOUND / FS,
            DelayUnit::Samples => 1.0,
        }
    }

    /// Decimals that resolve one sample (20.8 µs, 7.1 mm at 48 kHz).
    pub(crate) fn decimals(self, integer: bool) -> usize {
        match self {
            DelayUnit::Ms => 3,
            DelayUnit::Meters => 4,
            DelayUnit::Samples if integer => 0,
            DelayUnit::Samples => 2,
        }
    }
}

/// The label of a delay field, underlined: a double-click switches the unit (see
/// [`DelayUnit::next`]).
pub(crate) fn delay_unit_label(ui: &mut egui::Ui, label: &str, unit: DelayUnit) -> egui::Response {
    ui.add(egui::Button::new(egui::RichText::new(label).underline()).frame_when_inactive(false))
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(format!("Double-click to show in {}", unit.next().suffix()))
}

/// A delay of `samples` (in `min..=max` samples) edited in `unit`; a whole number of samples when
/// `integer`. The value typed is converted back and rounded to what the cell can hold.
fn delay_value(
    ui: &mut egui::Ui,
    samples: &mut f64,
    min: f64,
    max: f64,
    unit: DelayUnit,
    integer: bool,
) -> egui::Response {
    let k = unit.per_sample();
    let mut shown = *samples * k;
    let resp = ui.add(
        egui::DragValue::new(&mut shown)
            .update_while_editing(false)
            .speed(0.1 * k)
            .range(min * k..=max * k)
            .fixed_decimals(unit.decimals(integer))
            .suffix(format!(" {}", unit.suffix())),
    );
    if resp.changed() {
        let s = (shown / k).clamp(min, max);
        *samples = if integer { s.round() } else { s };
    }
    resp
}

/// The delay in samples (or, when shown in samples, in ms), weak, next to its field: what the
/// value is quantised to.
pub(crate) fn delay_alt_label(ui: &mut egui::Ui, samples: f64, unit: DelayUnit) {
    let text = match unit {
        DelayUnit::Samples => format!("= {:.2} ms", samples * DelayUnit::Ms.per_sample()),
        _ if samples.fract() == 0.0 => format!("= {samples} samples"),
        _ => format!("= {samples:.2} samples"),
    };
    ui.label(egui::RichText::new(text).weak());
}

/// The widget for one schema control, by kind. Returns true when the value changed.
pub(crate) fn control_widget(ui: &mut egui::Ui, c: &params::Control, v: &mut f64) -> bool {
    use params::Kind as K;
    let unit = c.unit.as_deref().map(|u| format!(" {u}")).unwrap_or_default();
    let before = *v;
    let resp = match c.kind {
        K::Boolean => {
            let mut b = *v >= 0.5;
            let r = ui.checkbox(&mut b, "");
            *v = if b { 1.0 } else { 0.0 };
            r
        }
        K::Integer | K::Index | K::SlewStep | K::DelaySamples => ui.add(
            egui::DragValue::new(v)
                .update_while_editing(false)
                .speed(0.1)
                .range(c.hard_min..=c.hard_max)
                .fixed_decimals(0)
                .suffix(unit),
        ),
        K::Frequency | K::RateDbps if c.min > 0.0 => ui.add(
            egui::Slider::new(v, c.min..=c.max)
                .update_while_editing(false)
                .logarithmic(true)
                .clamping(egui::SliderClamping::Never)
                .suffix(unit),
        ),
        K::GainDb | K::LevelDb | K::Linear | K::PhaseDeg | K::Percent | K::DelayFrac => ui.add(
            egui::Slider::new(v, c.min..=c.max)
                .update_while_editing(false)
                .clamping(egui::SliderClamping::Never)
                .suffix(unit),
        ),
        _ => ui.add(
            egui::DragValue::new(v)
                .update_while_editing(false)
                .speed(0.01 * (c.max - c.min).abs().max(1.0))
                .suffix(unit),
        ),
    };
    let resp = match &c.note {
        Some(n) => resp.on_hover_text(n),
        None => resp,
    };
    *v = v.clamp(c.hard_min, c.hard_max);
    if c.kind.is_integer() {
        *v = v.round();
    }
    resp.changed() || *v != before
}

impl App {
    /// Render the graphical crossover editor for node `i` (a crossover cell) into the Properties
    /// panel: a log-frequency / dB response plot with draggable corner points, plus the controls
    /// SigmaStudio's crossover offers — per band edge a type (all 10 families) and corner, per band
    /// a gain, LOW (and 3-way HIGH) invert, and Link Enable. The plotted curves are the exact
    /// sections that compile.
    pub(crate) fn crossover_editor(&mut self, ui: &mut egui::Ui, i: usize) {
        let show_phase = self.phase_toggle(ui, Some("Crossover filter design"));

        let design = self.nodes[i].xover.as_ref().unwrap().clone();
        let nb = design.xo.band_count();
        let bands: Vec<XoPlotBand> = (0..nb)
            .map(|bi| {
                let (lo, hi) = design.band_range(bi);
                XoPlotBand { color: xo_band_color(bi, nb), lo, hi }
            })
            .collect();
        let corners = design.corners();
        let handles: Vec<(f64, Color32)> =
            corners.iter().map(|&(c, band)| (design.corner_hz(c), xo_band_color(band, nb))).collect();
        let dragged = crossover_plot(
            ui,
            ("xover_handle", self.nodes[i].id),
            &bands,
            &|f| design.xo.band_responses(f),
            &handles,
            show_phase,
        )
        .map(|(k, hz)| (corners[k].0, hz));
        let mut edited = design.clone();
        if let Some((corner, hz)) = dragged {
            edited.set_corner(corner, hz);
        }

        ui.add_space(4.0);

        // ---- per-band controls, one column per output band ----
        let node_id = self.nodes[i].id;
        let three = edited.three_way();
        let f_max = edited.xo.fs * 0.49;
        let freq = |ui: &mut egui::Ui, d: &mut CrossoverDesign, c: XoCorner| {
            let mut hz = d.corner_hz(c);
            let r = ui.add(
                egui::DragValue::new(&mut hz)
                    .update_while_editing(false)
                    .speed(1.0)
                    .range(1.0..=f_max)
                    .max_decimals(1)
                    .suffix(" Hz"),
            );
            if r.changed() {
                d.set_corner(c, hz);
            }
        };
        let type_combo = |ui: &mut egui::Ui, salt: &str, ty: &mut filter::CrossoverType| {
            egui::ComboBox::from_id_salt(("xover_ty", node_id, salt))
                .selected_text(ty.label())
                .width(ui.available_width() - 4.0)
                .show_ui(ui, |ui| {
                    for t in filter::CrossoverType::ALL {
                        ui.selectable_value(ty, t, t.label());
                    }
                });
        };
        let gain = |ui: &mut egui::Ui, db: &mut f64| {
            ui.add(
                egui::DragValue::new(db)
                    .update_while_editing(false)
                    .speed(0.05)
                    .range(-10.0..=10.0)
                    .max_decimals(2)
                    .suffix(" dB"),
            );
        };
        let caption = |ui: &mut egui::Ui, s: &str| {
            ui.label(egui::RichText::new(s).small().weak());
        };
        ui.horizontal(|ui| {
            caption(ui, "Link Enable");
            let (low_label, low_tip) = if three {
                ("Low-Mid", "Tie the low band's corner to the mid band's high-pass edge.")
            } else {
                ("Low-High", "Tie the low and high corners together.")
            };
            let mut relink = ui.checkbox(&mut edited.link_low, low_label).on_hover_text(low_tip).changed();
            if three {
                relink |= ui
                    .checkbox(&mut edited.link_high, "Mid-High")
                    .on_hover_text("Tie the high band's corner to the mid band's low-pass edge.")
                    .changed();
            }
            if relink {
                edited.sync_links();
            }
        });
        // Band columns split the panel's width exactly (ui.columns), wrapping when it is too narrow,
        // so they never force a horizontal scroll bar.
        const MIN_COL_W: f32 = 110.0;
        let fits =
            ((ui.available_width() / (MIN_COL_W + ui.spacing().item_spacing.x)).floor() as usize).max(1);
        let per_row = nb.clamp(1, fits);
        for row_start in (0..nb).step_by(per_row) {
            if row_start > 0 {
                ui.separator();
            }
            ui.columns(per_row, |cols| {
                for (k, ui) in cols.iter_mut().enumerate() {
                    let bi = row_start + k;
                    if bi >= nb {
                        break;
                    }
                    let is_mid = three && bi == 1;
                    let is_high = bi == nb - 1;
                    let title = if is_mid {
                        "Mid Band"
                    } else if is_high {
                        "High Pass"
                    } else {
                        "Low Pass"
                    };
                    let col = xo_band_color(bi, nb);
                    ui.label(egui::RichText::new(title).color(col).strong().small());
                    if is_mid {
                        caption(ui, "High-pass edge");
                        freq(ui, &mut edited, XoCorner::MidLow);
                        type_combo(ui, "mid_low", &mut edited.xo.mid_low.ty);
                        caption(ui, "Low-pass edge");
                        freq(ui, &mut edited, XoCorner::MidHigh);
                        type_combo(ui, "mid_high", &mut edited.xo.mid_high.ty);
                        caption(ui, "Gain");
                        gain(ui, &mut edited.xo.mid_gain_db);
                    } else if is_high {
                        caption(ui, "Corner Freq");
                        freq(ui, &mut edited, XoCorner::High);
                        caption(ui, "Filter Type");
                        type_combo(ui, "high", &mut edited.xo.high.ty);
                        caption(ui, "Gain");
                        gain(ui, &mut edited.xo.high_gain_db);
                        ui.horizontal(|ui| {
                            ui.add_enabled(three, egui::Checkbox::new(&mut edited.xo.high_invert, "Invert"))
                                .on_disabled_hover_text(
                                    "SigmaStudio's 2-way crossover cell has no high-band invert \
                                 coefficient (only the low band can be inverted). Use a \
                                 3-way crossover, or an inverter cell after this output.",
                                );
                            if !three {
                                ui.label(egui::RichText::new("(not on 2-way)").weak().small());
                            }
                        });
                    } else {
                        caption(ui, "Corner Freq");
                        freq(ui, &mut edited, XoCorner::Low);
                        caption(ui, "Filter Type");
                        type_combo(ui, "low", &mut edited.xo.low.ty);
                        caption(ui, "Gain");
                        gain(ui, &mut edited.xo.low_gain_db);
                        ui.checkbox(&mut edited.xo.low_invert, "Invert");
                    }
                }
            });
        }

        if edited != design {
            self.nodes[i].xover = Some(edited);
        }
    }

    /// Render the graphical parametric-EQ editor for node `i` (an EQ-family cell) into the
    /// Properties panel: a log-frequency / dB response plot with one draggable point per band
    /// (X = centre freq, Y = gain), plus per-band controls (type, freq, gain, Q). Reuses the
    /// crossover editor's plot-drawing style. Every edit recomputes biquads and writes them into
    /// the node's `params` (see `write_eq_params`), so the tuned response compiles live.
    pub(crate) fn eq_editor(&mut self, ui: &mut egui::Ui, i: usize) {
        let show_phase = self.phase_toggle(ui, Some("Second-order filter"));
        // These EQ1940 cells are multi-CHANNEL, not multi-band: N in/out channels all run the same
        // single biquad (one shared coefficient set). Make that explicit.
        let channels = self.nodes[i].ins.max(1);
        let note = if channels > 1 {
            format!("Live — one filter applied to all {channels} channels; coefficients written to param RAM")
        } else {
            "Live — coefficients written to param RAM".to_string()
        };
        ui.label(egui::RichText::new(note).weak().small());

        let design = self.nodes[i].eq.as_ref().unwrap().clone();
        let handles: Vec<PlotHandle> = design
            .bands
            .iter()
            .map(|b| PlotHandle {
                freq_hz: b.freq_hz,
                gain_db: b.gain_db,
                uses_gain: eq_uses_gain(b.kind),
                bypass: b.bypass,
            })
            .collect();
        let nb = design.bands.len();
        let edits = response_plot(
            ui,
            ("eq_handle", self.nodes[i].id),
            &handles,
            &|bi, f| eq_band_db(&design.bands[bi], f),
            &|f| design.mag_db(f),
            show_phase.then_some(&|f| design.response(f)),
        );
        if !edits.is_empty() {
            let d = self.nodes[i].eq.as_mut().unwrap();
            for (bi, f, g) in edits {
                d.bands[bi].freq_hz = f;
                d.bands[bi].gain_db = g;
            }
            let design = d.clone();
            Self::write_eq_params(&mut self.nodes[i].params, &design);
        }

        ui.add_space(4.0);

        // ---- per-band controls laid out in columns ----
        let design = self.nodes[i].eq.as_ref().unwrap().clone();
        let mut edited = design.clone();
        let id = self.nodes[i].id;
        eq_band_grid(ui, "eq_ft", id, &mut edited.bands, false, |bi| {
            if nb > 1 {
                format!("Section {}", bi + 1)
            } else {
                "Filter".to_string()
            }
        });

        // apply control edits back onto the node + recompute the compiled params.
        if !eq_bands_eq(&edited.bands, &design.bands) {
            Self::write_eq_params(&mut self.nodes[i].params, &edited);
            self.nodes[i].eq = Some(edited);
        }
    }

    /// Render the graphical first-order-filter editor for node `i` (a `FistOrderSingle` cell): a
    /// log-frequency / dB response plot with a single draggable corner point (X = freq, Y = gain
    /// for shelves), plus Filter Type / Frequency / Gain controls. Every edit recomputes the
    /// first-order biquad and writes `[b0,b1,-a1_tf]` into `params` (see `write_fo_params`), so it
    /// compiles live.
    pub(crate) fn fo_editor(&mut self, ui: &mut egui::Ui, i: usize) {
        const F_MIN: f64 = 20.0;
        const F_MAX: f64 = 20_000.0;
        const DB_MIN: f64 = -24.0;
        const DB_MAX: f64 = 24.0;
        let curve_col = Color32::from_rgb(90, 170, 255);

        let show_phase = self.phase_toggle(ui, Some("First-order filter"));
        ui.label(egui::RichText::new("Live — coefficients written to param RAM").weak().small());

        let avail_w = ui.available_width();
        let plot_h = 180.0;
        let (rect, _resp) = ui.allocate_exact_size(Vec2::new(avail_w, plot_h), Sense::hover());
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 3.0, Color32::from_rgb(24, 26, 32));

        let lf_min = F_MIN.log10();
        let lf_max = F_MAX.log10();
        let x_of = |f: f64| -> f32 {
            let t = (f.log10() - lf_min) / (lf_max - lf_min);
            rect.left() + t as f32 * rect.width()
        };
        let f_of = |x: f32| -> f64 {
            let t = ((x - rect.left()) / rect.width()).clamp(0.0, 1.0) as f64;
            10f64.powf(lf_min + t * (lf_max - lf_min))
        };
        let y_of = |db: f64| -> f32 {
            let t = (db - DB_MIN) / (DB_MAX - DB_MIN);
            rect.bottom() - t as f32 * rect.height()
        };
        let db_of = |y: f32| -> f64 {
            let t = 1.0 - ((y - rect.top()) / rect.height()).clamp(0.0, 1.0) as f64;
            DB_MIN + t * (DB_MAX - DB_MIN)
        };

        let grid = Color32::from_gray(60);
        let grid_lbl = Color32::from_gray(130);
        for &f in &[20.0, 50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10000.0, 20000.0] {
            let x = x_of(f);
            p.line_segment(
                [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())],
                Stroke::new(1.0_f32, grid),
            );
            let lbl = if f >= 1000.0 { format!("{}k", (f / 1000.0) as i32) } else { format!("{}", f as i32) };
            draw_text(
                &p,
                Pos2::new(x + 1.0, rect.bottom() - 1.0),
                egui::Align2::LEFT_BOTTOM,
                lbl,
                9.0,
                1.0,
                grid_lbl,
                true,
            );
        }
        let mut db = DB_MIN;
        while db <= DB_MAX + 0.1 {
            let y = y_of(db);
            let col = if db.abs() < 0.01 { Color32::from_gray(90) } else { grid };
            p.line_segment(
                [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
                Stroke::new(1.0_f32, col),
            );
            draw_text(
                &p,
                Pos2::new(rect.left() + 2.0, y - 1.0),
                egui::Align2::LEFT_BOTTOM,
                // The bottom edge carries the frequency labels; don't stack a dB label on them.
                if db > DB_MIN + 0.1 { format!("{} dB", db as i32) } else { String::new() },
                9.0,
                1.0,
                grid_lbl,
                true,
            );
            db += 6.0;
        }

        let design = self.nodes[i].fo.as_ref().unwrap().clone();

        // response curve
        const SAMPLES: usize = 240;
        let clampdb = |v: f64| v.clamp(DB_MIN - 5.0, DB_MAX + 5.0);
        let mut pts: Vec<Pos2> = Vec::with_capacity(SAMPLES + 1);
        for s in 0..=SAMPLES {
            let t = s as f64 / SAMPLES as f64;
            let f = 10f64.powf(lf_min + t * (lf_max - lf_min));
            pts.push(Pos2::new(x_of(f), y_of(clampdb(design.mag_db(f)))));
        }
        for w in pts.windows(2) {
            p.line_segment([w[0], w[1]], Stroke::new(2.0_f32, curve_col));
        }

        // ---- single draggable corner point (X = freq, Y = gain for shelves) ----
        let gy = if fo_uses_gain(design.kind) { design.gain_db } else { 0.0 };
        let center = Pos2::new(x_of(design.freq_hz), y_of(gy));
        let hit = Rect::from_center_size(center, Vec2::splat(16.0));
        let hr = ui.interact(hit, ui.scope_id().with(("fo_handle", self.nodes[i].id)), Sense::drag());
        let r = if hr.hovered() || hr.dragged() { 7.0 } else { 5.0 };
        p.circle_filled(center, r, curve_col);
        p.circle_stroke(center, r, Stroke::new(1.5_f32, Color32::WHITE));
        if hr.dragged() {
            if let Some(pos) = hr.interact_pointer_pos() {
                let d = self.nodes[i].fo.as_mut().unwrap();
                d.freq_hz = f_of(pos.x).clamp(F_MIN, F_MAX);
                if fo_uses_gain(d.kind) {
                    d.gain_db = db_of(pos.y).clamp(DB_MIN, DB_MAX);
                }
                let d = d.clone();
                Self::write_fo_params(&mut self.nodes[i].params, &d);
            }
        }
        if show_phase {
            phase_plot_of(ui, (F_MIN, F_MAX), "Phase", curve_col, &|f| design.response(f));
        }

        ui.add_space(4.0);

        // ---- controls ----
        let design = self.nodes[i].fo.as_ref().unwrap().clone();
        let mut edited = design.clone();
        ui.label(egui::RichText::new("Filter Type").small().weak());
        // NORMAL font for the combo text (do NOT use .small()).
        egui::ComboBox::from_id_salt(("fo_ft", self.nodes[i].id))
            .selected_text(fo_label(edited.kind))
            .show_ui(ui, |ui| {
                for &t in FO_TYPES {
                    ui.selectable_value(&mut edited.kind, t, fo_label(t));
                }
            });
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Frequency").small().weak());
            ui.add(
                egui::DragValue::new(&mut edited.freq_hz)
                    .update_while_editing(false)
                    .speed(1.0)
                    .range(20.0..=20_000.0)
                    .suffix(" Hz"),
            );
        });
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Gain").small().weak());
            ui.add_enabled(
                fo_uses_gain(edited.kind),
                egui::DragValue::new(&mut edited.gain_db)
                    .update_while_editing(false)
                    .speed(0.1)
                    .range(-24.0..=24.0)
                    .suffix(" dB"),
            );
        });

        if !fo_eq(&edited, &design) {
            Self::write_fo_params(&mut self.nodes[i].params, &edited);
            self.nodes[i].fo = Some(edited);
        }
    }

    /// Render the graphical Limiter-with-Indicator editor for node `i` (a `limiterAlg` cell): a
    /// static transfer-curve plot (input level dB on X, output level dB on Y) with a draggable
    /// threshold knee, plus SigmaStudio's own controls (Threshold dB, RMS TC dB/s, integer Decay)
    /// and a display-only plot ratio. Edits go to the node's `controls`; the 15 coeffs are
    /// recomputed from them (`sigma100::params`), so the limiter compiles live.
    pub(crate) fn limiter_editor(&mut self, ui: &mut egui::Ui, i: usize) {
        let ctrls = params::controls("limiterAlg");
        let Some(t_idx) = ctrls.iter().position(|c| c.label == "Threshold") else { return };
        if self.nodes[i].controls.len() != ctrls.len() {
            self.nodes[i].infer_controls();
        }
        // Level axes: input dB (X) and output dB (Y), both −60..0 dBFS.
        const DB_MIN: f64 = -60.0;
        const DB_MAX: f64 = 0.0;
        let curve_col = Color32::from_rgb(255, 150, 90); // characteristic
        let unity_col = Color32::from_gray(110); // 1:1 reference line

        ui.label(egui::RichText::new("Limiter with Indicator").strong());
        ui.label(egui::RichText::new("Live — coefficients written to param RAM").weak().small());
        ui.label(egui::RichText::new("Threshold / RMS TC / Decay drive the coeffs; the above-threshold curve is a fixed built-in characteristic (ratio shapes the plot only).").weak().small());

        // Live readback: the limiter's Ratio + Active-Flag indicator pins (output ordinals 2 & 3),
        // polled from the running DSP when Meters is on. Shows a bar + number / lit flag.
        if self.meters {
            let cell = self.engine_ids().get(i).copied().flatten().unwrap_or(u32::MAX);
            let ratio = self.meter_vals.get(&(cell, 2)).copied();
            let active = self.meter_vals.get(&(cell, 3)).copied();
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Live:").small().strong());
                match ratio {
                    Some(v) => {
                        let (rect, _) = ui.allocate_exact_size(Vec2::new(80.0, 12.0), Sense::hover());
                        draw_meter(
                            &ui.painter_at(rect),
                            rect.left_top(),
                            56.0,
                            v,
                            compile::ReadbackKind::Ratio,
                            1.0,
                        );
                        ui.label(egui::RichText::new("ratio").small().weak());
                    }
                    None => {
                        ui.label(egui::RichText::new("ratio —").small().weak());
                    }
                }
                ui.separator();
                let on = active.map(|v| v.abs() > 1e-6).unwrap_or(false);
                let (dot, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                ui.painter().circle_filled(
                    dot.center(),
                    5.0,
                    if on { Color32::from_rgb(230, 90, 70) } else { Color32::from_gray(70) },
                );
                ui.label(
                    egui::RichText::new(if on { "limiting" } else { "active flag" }).small().color(if on {
                        Color32::from_rgb(255, 150, 120)
                    } else {
                        Color32::from_gray(130)
                    }),
                );
            });
        } else {
            ui.label(
                egui::RichText::new("Enable Meters (top bar) to see live ratio + active flag.")
                    .weak()
                    .small(),
            );
        }

        let avail_w = ui.available_width();
        let plot_h = 200.0;
        // Square-ish plot so the 1:1 line reads at 45°.
        let side = avail_w.min(plot_h + 20.0);
        // The plot, plus a strip below it for the axis caption (outside the tick labels).
        let (outer, _resp) = ui.allocate_exact_size(Vec2::new(side, side + 14.0), Sense::hover());
        let rect = Rect::from_min_size(outer.min, Vec2::new(side, side));
        let p = ui.painter_at(outer);
        p.rect_filled(rect, 3.0, Color32::from_rgb(24, 26, 32));

        // dB → screen mappings (X = input, Y = output).
        let x_of = |db: f64| -> f32 {
            let t = (db - DB_MIN) / (DB_MAX - DB_MIN);
            rect.left() + t as f32 * rect.width()
        };
        let y_of = |db: f64| -> f32 {
            let t = (db - DB_MIN) / (DB_MAX - DB_MIN);
            rect.bottom() - t as f32 * rect.height()
        };
        let x_db_of = |x: f32| -> f64 {
            let t = ((x - rect.left()) / rect.width()).clamp(0.0, 1.0) as f64;
            DB_MIN + t * (DB_MAX - DB_MIN)
        };

        let grid = Color32::from_gray(60);
        let grid_lbl = Color32::from_gray(130);
        // grid every 12 dB on both axes, with axis labels
        let mut g = DB_MIN;
        while g <= DB_MAX + 0.1 {
            let x = x_of(g);
            let y = y_of(g);
            p.line_segment(
                [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())],
                Stroke::new(1.0_f32, grid),
            );
            p.line_segment(
                [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
                Stroke::new(1.0_f32, grid),
            );
            // X axis label (bottom) + Y axis label (left)
            draw_text(
                &p,
                Pos2::new(x + 1.0, rect.bottom() - 1.0),
                egui::Align2::LEFT_BOTTOM,
                format!("{}", g as i32),
                9.0,
                1.0,
                grid_lbl,
                true,
            );
            if g > DB_MIN + 0.1 {
                draw_text(
                    &p,
                    Pos2::new(rect.left() + 2.0, y - 1.0),
                    egui::Align2::LEFT_BOTTOM,
                    format!("{}", g as i32),
                    9.0,
                    1.0,
                    grid_lbl,
                    true,
                );
            }
            g += 12.0;
        }
        // axis captions
        draw_text(
            &p,
            Pos2::new(rect.center().x, outer.bottom()),
            egui::Align2::CENTER_BOTTOM,
            "Input (dB)".into(),
            10.0,
            1.0,
            grid_lbl,
            false,
        );
        draw_text(
            &p,
            Pos2::new(rect.left() + 4.0, rect.top() + 2.0),
            egui::Align2::LEFT_TOP,
            "Output (dB)".into(),
            10.0,
            1.0,
            grid_lbl,
            false,
        );

        let design = self.nodes[i].lim.as_ref().unwrap().clone();
        // Plot position only: a non-finite value (corrupted file) must not reach the widgets.
        let threshold_db = Some(self.nodes[i].controls[t_idx]).filter(|v| v.is_finite()).unwrap_or(0.0);

        // 1:1 unity reference line (dashed).
        {
            const N: usize = 40;
            let mut prev: Option<Pos2> = None;
            for s in 0..=N {
                let db = DB_MIN + (s as f64 / N as f64) * (DB_MAX - DB_MIN);
                let pt = Pos2::new(x_of(db), y_of(db));
                if let Some(a) = prev {
                    if s % 2 == 0 {
                        p.line_segment([a, pt], Stroke::new(1.0_f32, unity_col));
                    }
                }
                prev = Some(pt);
            }
        }

        // transfer characteristic (out vs in).
        const SAMPLES: usize = 220;
        let mut pts: Vec<Pos2> = Vec::with_capacity(SAMPLES + 1);
        for s in 0..=SAMPLES {
            let in_db = DB_MIN + (s as f64 / SAMPLES as f64) * (DB_MAX - DB_MIN);
            let out_db = design.out_db(threshold_db, in_db).clamp(DB_MIN, DB_MAX);
            pts.push(Pos2::new(x_of(in_db), y_of(out_db)));
        }
        for w in pts.windows(2) {
            p.line_segment([w[0], w[1]], Stroke::new(2.0_f32, curve_col));
        }

        // ---- draggable threshold knee (on the characteristic, at (T, T)) ----
        let knee = Pos2::new(x_of(threshold_db), y_of(threshold_db));
        let hit = Rect::from_center_size(knee, Vec2::splat(16.0));
        let hr = ui.interact(hit, ui.scope_id().with(("lim_knee", self.nodes[i].id)), Sense::drag());
        let r = if hr.hovered() || hr.dragged() { 7.0 } else { 5.0 };
        p.circle_filled(knee, r, curve_col);
        p.circle_stroke(knee, r, Stroke::new(1.5_f32, Color32::WHITE));
        if hr.dragged() {
            if let Some(pos) = hr.interact_pointer_pos() {
                self.nodes[i].controls[t_idx] = (x_db_of(pos.x) * 10.0).round() / 10.0;
                self.nodes[i].apply_controls();
            }
        }
        // threshold marker line
        p.line_segment(
            [Pos2::new(x_of(threshold_db), rect.top()), Pos2::new(x_of(threshold_db), rect.bottom())],
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 150, 90, 90)),
        );

        ui.add_space(6.0);

        // ---- SigmaStudio's controls (+ the display-only plot ratio) ----
        let mut ratio = design.ratio;
        let mut changed = false;
        let id = self.nodes[i].id;
        let values = &mut self.nodes[i].controls;
        egui::Grid::new(("lim_ctrls", id)).num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
            for (k, c) in ctrls.iter().enumerate() {
                ui.label(&c.label);
                changed |= control_widget(ui, c, &mut values[k]);
                ui.end_row();
            }
            ui.label("Ratio (plot)");
            ui.add(
                egui::DragValue::new(&mut ratio)
                    .update_while_editing(false)
                    .speed(0.1)
                    .range(1.0..=100.0)
                    .suffix(" :1"),
            )
            .on_hover_text("Display only — shapes the plotted knee. The compiled curve is fixed.");
            ui.end_row();
        });
        if changed {
            self.nodes[i].apply_controls();
        }
        if (ratio - design.ratio).abs() > f64::EPSILON {
            self.nodes[i].lim = Some(LimiterDesign { ratio });
        }
    }

    /// Render the multi-band parametric-EQ editor for the synthetic `MultiBandEQ` node `i`: a
    /// graphic-EQ plot with one draggable point per band (X = freq, Y = gain), Add/Remove-band
    /// buttons, and per-band Type/Freq/Gain/Q controls. The design (a `Vec<EqBand>` in `mbeq`) is
    /// front-end + a defensive compile hook (see `App::compile`). Reuses the EQ plot/RBJ code.
    pub(crate) fn mbeq_editor(&mut self, ui: &mut egui::Ui, i: usize) {
        const F_MIN: f64 = 20.0;
        const F_MAX: f64 = 20_000.0;
        const DB_MIN: f64 = -24.0;
        const DB_MAX: f64 = 24.0;

        let show_phase = self.phase_toggle(ui, Some("Parametric EQ (multi-band)"));
        ui.label(egui::RichText::new("Live — N cascaded biquads generated at compile").weak().small());

        // ---- Add / Remove band ----
        ui.horizontal(|ui| {
            if ui.button("+ Add band").clicked() {
                let d = self.nodes[i].mbeq.as_mut().unwrap();
                d.bands.push(EqBand::new(EqType::Peaking, 1000.0, 0.0));
            }
            let nb_now = self.nodes[i].mbeq.as_ref().unwrap().bands.len();
            if ui.add_enabled(nb_now > 1, egui::Button::new("- Remove last band")).clicked() {
                self.nodes[i].mbeq.as_mut().unwrap().bands.pop();
            }
            ui.label(egui::RichText::new(format!("{nb_now} band(s)")).weak().small());
        });

        let avail_w = ui.available_width();
        let plot_h = 180.0;
        let (rect, _resp) = ui.allocate_exact_size(Vec2::new(avail_w, plot_h), Sense::hover());
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 3.0, Color32::from_rgb(24, 26, 32));

        let lf_min = F_MIN.log10();
        let lf_max = F_MAX.log10();
        let x_of = |f: f64| -> f32 {
            let t = (f.log10() - lf_min) / (lf_max - lf_min);
            rect.left() + t as f32 * rect.width()
        };
        let f_of = |x: f32| -> f64 {
            let t = ((x - rect.left()) / rect.width()).clamp(0.0, 1.0) as f64;
            10f64.powf(lf_min + t * (lf_max - lf_min))
        };
        let y_of = |db: f64| -> f32 {
            let t = (db - DB_MIN) / (DB_MAX - DB_MIN);
            rect.bottom() - t as f32 * rect.height()
        };
        let db_of = |y: f32| -> f64 {
            let t = 1.0 - ((y - rect.top()) / rect.height()).clamp(0.0, 1.0) as f64;
            DB_MIN + t * (DB_MAX - DB_MIN)
        };

        let grid = Color32::from_gray(60);
        let grid_lbl = Color32::from_gray(130);
        for &f in &[20.0, 50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10000.0, 20000.0] {
            let x = x_of(f);
            p.line_segment(
                [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())],
                Stroke::new(1.0_f32, grid),
            );
            let lbl = if f >= 1000.0 { format!("{}k", (f / 1000.0) as i32) } else { format!("{}", f as i32) };
            draw_text(
                &p,
                Pos2::new(x + 1.0, rect.bottom() - 1.0),
                egui::Align2::LEFT_BOTTOM,
                lbl,
                9.0,
                1.0,
                grid_lbl,
                true,
            );
        }
        let mut db = DB_MIN;
        while db <= DB_MAX + 0.1 {
            let y = y_of(db);
            let col = if db.abs() < 0.01 { Color32::from_gray(90) } else { grid };
            p.line_segment(
                [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
                Stroke::new(1.0_f32, col),
            );
            draw_text(
                &p,
                Pos2::new(rect.left() + 2.0, y - 1.0),
                egui::Align2::LEFT_BOTTOM,
                // The bottom edge carries the frequency labels; don't stack a dB label on them.
                if db > DB_MIN + 0.1 { format!("{} dB", db as i32) } else { String::new() },
                9.0,
                1.0,
                grid_lbl,
                true,
            );
            db += 6.0;
        }

        let design = self.nodes[i].mbeq.as_ref().unwrap().clone();
        let nb = design.bands.len();

        // per-band (dashed) + combined (thick) response curves
        const SAMPLES: usize = 240;
        let clampdb = |v: f64| v.clamp(DB_MIN - 5.0, DB_MAX + 5.0);
        for bi in 0..nb {
            let col = eq_band_col(bi);
            let mut prev: Option<Pos2> = None;
            for s in 0..=SAMPLES {
                let t = s as f64 / SAMPLES as f64;
                let f = 10f64.powf(lf_min + t * (lf_max - lf_min));
                let pt = Pos2::new(x_of(f), y_of(clampdb(eq_band_db(&design.bands[bi], f))));
                if let Some(a) = prev {
                    if s % 2 == 0 {
                        p.line_segment([a, pt], Stroke::new(1.0_f32, col));
                    }
                }
                prev = Some(pt);
            }
        }
        let mut pts: Vec<Pos2> = Vec::with_capacity(SAMPLES + 1);
        for s in 0..=SAMPLES {
            let t = s as f64 / SAMPLES as f64;
            let f = 10f64.powf(lf_min + t * (lf_max - lf_min));
            pts.push(Pos2::new(x_of(f), y_of(clampdb(design.mag_db(f)))));
        }
        for w in pts.windows(2) {
            p.line_segment([w[0], w[1]], Stroke::new(2.0_f32, Color32::from_rgb(230, 230, 240)));
        }

        // ---- one draggable point per band ----
        let mut edits: Vec<(usize, f64, f64)> = Vec::new();
        for bi in 0..nb {
            let band = &design.bands[bi];
            let gy = if eq_uses_gain(band.kind) { band.gain_db } else { 0.0 };
            // A damaged project can carry non-finite values; keep the handle on the plot.
            let fin = |v: f64, d: f64| if v.is_finite() { v } else { d };
            let center = Pos2::new(x_of(fin(band.freq_hz, 1000.0).clamp(F_MIN, F_MAX)), y_of(fin(gy, 0.0)));
            let col = eq_band_col(bi);
            let hit = Rect::from_center_size(center, Vec2::splat(16.0));
            let hr =
                ui.interact(hit, ui.scope_id().with(("mbeq_handle", self.nodes[i].id, bi)), Sense::drag());
            let r = if hr.hovered() || hr.dragged() { 7.0 } else { 5.0 };
            if band.bypass {
                p.circle_stroke(center, r, Stroke::new(1.5_f32, Color32::from_gray(130)));
            } else {
                p.circle_filled(center, r, col);
                p.circle_stroke(center, r, Stroke::new(1.5_f32, Color32::WHITE));
            }
            if hr.dragged() {
                if let Some(pos) = hr.interact_pointer_pos() {
                    let f = f_of(pos.x).clamp(F_MIN, F_MAX);
                    let g = if eq_uses_gain(band.kind) {
                        db_of(pos.y).clamp(DB_MIN, DB_MAX)
                    } else {
                        band.gain_db
                    };
                    edits.push((bi, f, g));
                }
            }
        }
        if show_phase {
            phase_plot_of(ui, (F_MIN, F_MAX), "Phase", EQ_TOTAL_COLOR, &|f| design.response(f));
        }
        if !edits.is_empty() {
            let d = self.nodes[i].mbeq.as_mut().unwrap();
            for (bi, f, g) in edits {
                d.bands[bi].freq_hz = f;
                d.bands[bi].gain_db = g;
            }
        }

        ui.add_space(4.0);

        // ---- per-band controls ----
        let design = self.nodes[i].mbeq.as_ref().unwrap().clone();
        let mut edited = design.clone();
        let id = self.nodes[i].id;
        if let Some(bi) =
            eq_band_grid(ui, "mbeq_ft", id, &mut edited.bands, true, |bi| format!("Band {}", bi + 1))
        {
            edited.bands.remove(bi);
        }

        if !eq_bands_eq(&edited.bands, &design.bands) {
            self.nodes[i].mbeq = Some(edited);
        }
    }
}
/// One draggable point of [`response_plot`]: a band at (frequency, gain).
pub(crate) struct PlotHandle {
    pub(crate) freq_hz: f64,
    pub(crate) gain_db: f64,
    /// The band has a gain (bell / shelf): the point moves vertically too; else it sits on 0 dB.
    pub(crate) uses_gain: bool,
    /// Drawn hollow.
    pub(crate) bypass: bool,
}

/// The EQ editors' response plot (log frequency 20 Hz–20 kHz, ±24 dB): one dashed curve per band
/// (`band_db(band, f)`), the combined response (`total_db(f)`) and one
/// draggable point per handle; below it, given the whole block's complex response `phase`, its
/// phase ([`phase_plot`]). Returns the dragged points' new (band, frequency, gain); a band
/// without gain keeps its gain. `salt` (a name and the node id) keeps the points' ids apart.
pub(crate) fn response_plot(
    ui: &mut egui::Ui,
    salt: (&str, u32),
    handles: &[PlotHandle],
    band_db: &dyn Fn(usize, f64) -> f64,
    total_db: &dyn Fn(f64) -> f64,
    phase: Option<&dyn Fn(f64) -> filter::Complex>,
) -> Vec<(usize, f64, f64)> {
    // Frequency axis (log, 20 Hz–20 kHz) and dB axis, mirroring the crossover view.
    const F_MIN: f64 = 20.0;
    const F_MAX: f64 = 20_000.0;
    const DB_MIN: f64 = -24.0;
    const DB_MAX: f64 = 24.0;

    // Reserve a plot area and paint into it.
    let avail_w = ui.available_width();
    let plot_h = 180.0;
    let (rect, _resp) = ui.allocate_exact_size(Vec2::new(avail_w, plot_h), Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 3.0, Color32::from_rgb(24, 26, 32));

    // log-frequency X mapping and dB Y mapping over the plot rect.
    let lf_min = F_MIN.log10();
    let lf_max = F_MAX.log10();
    let x_of = |f: f64| -> f32 {
        let t = (f.log10() - lf_min) / (lf_max - lf_min);
        rect.left() + t as f32 * rect.width()
    };
    let f_of = |x: f32| -> f64 {
        let t = ((x - rect.left()) / rect.width()).clamp(0.0, 1.0) as f64;
        10f64.powf(lf_min + t * (lf_max - lf_min))
    };
    let y_of = |db: f64| -> f32 {
        let t = (db - DB_MIN) / (DB_MAX - DB_MIN);
        rect.bottom() - t as f32 * rect.height()
    };
    let db_of = |y: f32| -> f64 {
        let t = 1.0 - ((y - rect.top()) / rect.height()).clamp(0.0, 1.0) as f64;
        DB_MIN + t * (DB_MAX - DB_MIN)
    };

    let grid = Color32::from_gray(60);
    let grid_lbl = Color32::from_gray(130);
    // vertical frequency grid at decade + 1-2-5 steps
    for &f in &[20.0, 50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10000.0, 20000.0] {
        let x = x_of(f);
        p.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())], Stroke::new(1.0_f32, grid));
        let lbl = if f >= 1000.0 { format!("{}k", (f / 1000.0) as i32) } else { format!("{}", f as i32) };
        draw_text(
            &p,
            Pos2::new(x + 1.0, rect.bottom() - 1.0),
            egui::Align2::LEFT_BOTTOM,
            lbl,
            9.0,
            1.0,
            grid_lbl,
            true,
        );
    }
    // horizontal dB grid every 6 dB
    let mut db = DB_MIN;
    while db <= DB_MAX + 0.1 {
        let y = y_of(db);
        let col = if db.abs() < 0.01 { Color32::from_gray(90) } else { grid };
        p.line_segment([Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)], Stroke::new(1.0_f32, col));
        draw_text(
            &p,
            Pos2::new(rect.left() + 2.0, y - 1.0),
            egui::Align2::LEFT_BOTTOM,
            // The bottom edge carries the frequency labels; don't stack a dB label on them.
            if db > DB_MIN + 0.1 { format!("{} dB", db as i32) } else { String::new() },
            9.0,
            1.0,
            grid_lbl,
            true,
        );
        db += 6.0;
    }

    let nb = handles.len();

    // per-band dashed response curves (thin), then the combined response (thick white).
    const SAMPLES: usize = 240;
    let clampdb = |v: f64| v.clamp(DB_MIN - 5.0, DB_MAX + 5.0);
    for bi in 0..nb {
        let col = eq_band_col(bi);
        let mut prev: Option<Pos2> = None;
        for s in 0..=SAMPLES {
            let t = s as f64 / SAMPLES as f64;
            let f = 10f64.powf(lf_min + t * (lf_max - lf_min));
            let pt = Pos2::new(x_of(f), y_of(clampdb(band_db(bi, f))));
            if let Some(a) = prev {
                if s % 2 == 0 {
                    p.line_segment([a, pt], Stroke::new(1.0_f32, col));
                } // dashed
            }
            prev = Some(pt);
        }
    }
    // combined response
    let mut pts: Vec<Pos2> = Vec::with_capacity(SAMPLES + 1);
    for s in 0..=SAMPLES {
        let t = s as f64 / SAMPLES as f64;
        let f = 10f64.powf(lf_min + t * (lf_max - lf_min));
        pts.push(Pos2::new(x_of(f), y_of(clampdb(total_db(f)))));
    }
    for w in pts.windows(2) {
        p.line_segment([w[0], w[1]], Stroke::new(2.0_f32, Color32::from_rgb(230, 230, 240)));
    }

    // ---- draggable per-band point at (freq, gain) ----
    // Dragging X sets the band's frequency (log map); dragging Y its gain. For non-gain types
    // (LP/HP/BP/notch) the point sits on the 0 dB line and only X is meaningful.
    let mut edits: Vec<(usize, f64, f64)> = Vec::new(); // (band, new freq, new gain)
    for (bi, band) in handles.iter().enumerate() {
        let gy = if band.uses_gain { band.gain_db } else { 0.0 };
        // A damaged project can carry non-finite values; keep the handle on the plot.
        let fin = |v: f64, d: f64| if v.is_finite() { v } else { d };
        let center = Pos2::new(x_of(fin(band.freq_hz, 1000.0).clamp(F_MIN, F_MAX)), y_of(fin(gy, 0.0)));
        let col = eq_band_col(bi);
        let hit = Rect::from_center_size(center, Vec2::splat(16.0));
        let hr = ui.interact(hit, ui.scope_id().with((salt.0, salt.1, bi)), Sense::drag());
        let r = if hr.hovered() || hr.dragged() { 7.0 } else { 5.0 };
        if band.bypass {
            p.circle_stroke(center, r, Stroke::new(1.5_f32, Color32::from_gray(130)));
        } else {
            p.circle_filled(center, r, col);
            p.circle_stroke(center, r, Stroke::new(1.5_f32, Color32::WHITE));
        }
        if hr.dragged() {
            if let Some(pos) = hr.interact_pointer_pos() {
                let f = f_of(pos.x).clamp(F_MIN, F_MAX);
                let g = if band.uses_gain { db_of(pos.y).clamp(DB_MIN, DB_MAX) } else { band.gain_db };
                edits.push((bi, f, g));
            }
        }
    }
    if let Some(resp) = phase {
        phase_plot_of(ui, (F_MIN, F_MAX), "Phase", EQ_TOTAL_COLOR, resp);
    }
    edits
}

/// The colour of an EQ plot's combined response.
const EQ_TOTAL_COLOR: Color32 = Color32::from_rgb(230, 230, 240);

/// Colour of EQ band `bi` (plot curve, handle and column header).
fn eq_band_col(bi: usize) -> Color32 {
    const COLORS: [Color32; 6] = [
        Color32::from_rgb(90, 170, 255),  // blue
        Color32::from_rgb(120, 220, 120), // green
        Color32::from_rgb(255, 150, 90),  // orange
        Color32::from_rgb(220, 120, 220), // magenta
        Color32::from_rgb(240, 220, 90),  // yellow
        Color32::from_rgb(120, 220, 220), // cyan
    ];
    COLORS[bi % COLORS.len()]
}

/// The EQ panels' per-band controls: as many narrow columns per row as the panel's width fits (the
/// rest wrap below), each headed by its (colour-coded) name and a Bypass toggle; a bypassed band's
/// controls are greyed.
fn eq_band_grid(
    ui: &mut egui::Ui,
    salt: &str,
    id: u32,
    bands: &mut [EqBand],
    removable: bool,
    header: impl Fn(usize) -> String,
) -> Option<usize> {
    band_grid(ui, salt, id, bands, removable, header, |b| &mut b.bypass, eq_band_controls)
}

/// [`eq_band_grid`] for any band type: `bypass` reaches a band's bypass flag (the toggle in its
/// header), `controls` draws the rest of its column (salt, band, column width).
#[allow(clippy::too_many_arguments)]
pub(crate) fn band_grid<B>(
    ui: &mut egui::Ui,
    salt: &str,
    id: u32,
    bands: &mut [B],
    removable: bool,
    header: impl Fn(usize) -> String,
    bypass: impl Fn(&mut B) -> &mut bool,
    controls: impl Fn(&mut egui::Ui, (&str, u32, usize), &mut B, f32),
) -> Option<usize> {
    // `ui.columns` splits the panel's current width exactly, so the grid never widens the panel;
    // widening the panel shows more bands per row, narrowing it wraps them.
    const MIN_W: f32 = 88.0;
    let avail = ui.available_width();
    let fits = ((avail / (MIN_W + ui.spacing().item_spacing.x)).floor() as usize).max(1);
    let per_row = bands.len().max(1).min(fits);
    let can_remove = removable && bands.len() > 1;
    let mut removed = None;
    for (r, row) in bands.chunks_mut(per_row).enumerate() {
        if r > 0 {
            ui.separator();
        }
        ui.columns(per_row, |cols| {
            for (k, band) in row.iter_mut().enumerate() {
                let bi = r * per_row + k;
                let ui = &mut cols[k];
                if k > 0 {
                    // thin divider in the gap left of this column
                    let x = ui.max_rect().left() - ui.spacing().item_spacing.x / 2.0;
                    let y = ui.max_rect().top();
                    ui.painter().vline(x, y..=y + 150.0, ui.visuals().widgets.noninteractive.bg_stroke);
                }
                let col_w = ui.available_width();
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(header(bi)).color(eq_band_col(bi)).strong().small());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if can_remove
                            && ui.small_button("×").on_hover_text(format!("Delete {}", header(bi))).clicked()
                        {
                            removed = Some(bi);
                        }
                        ui.toggle_value(bypass(band), egui::RichText::new("Bypass").small())
                            .on_hover_text("Pass this band through unchanged");
                    });
                });
                let on = !*bypass(band);
                ui.add_enabled_ui(on, |ui| {
                    controls(ui, (salt, id, bi), band, col_w);
                });
            }
        });
    }
    removed
}

/// One EQ band's controls (type, frequency, boost, width, gain) for the EQ panels. The width label
/// ("Q" / "Slope" / "Bandwidth (oct)") is a link-style toggle where the type has an alternative
/// parameterisation: double-click switches it, converting the value so the response is unchanged.
fn eq_band_controls(ui: &mut egui::Ui, salt: (&str, u32, usize), band: &mut EqBand, col_w: f32) {
    ui.label(egui::RichText::new("Filter Type").small().weak());
    // NORMAL font for the combo text (do NOT use .small() — it made the dropdown tiny in a prior bug).
    // Low/high-pass designs share one dropdown entry; their algorithm is picked separately. Only the
    // fields the chosen type uses are shown.
    let mut family = EqFamily::of(band.kind);
    let mut algo = EqAlgo::of(band.kind);
    egui::ComboBox::from_id_salt(salt).selected_text(family.label()).width(col_w - 12.0).show_ui(ui, |ui| {
        for &f in EQ_FAMILIES {
            ui.selectable_value(&mut family, f, f.label());
        }
    });
    if family.has_algo() {
        ui.label(egui::RichText::new("Algorithm").small().weak());
        egui::ComboBox::from_id_salt((salt, "algo")).selected_text(algo.label()).width(col_w - 12.0).show_ui(
            ui,
            |ui| {
                for &a in EQ_ALGOS {
                    ui.selectable_value(&mut algo, a, a.label());
                }
            },
        );
    }
    band.set_kind(family.with_algo(algo));
    ui.label(egui::RichText::new("Frequency").small().weak());
    ui.add(
        egui::DragValue::new(&mut band.freq_hz)
            .update_while_editing(false)
            .speed(1.0)
            .range(20.0..=20_000.0)
            .suffix(" Hz"),
    );
    if eq_uses_gain(band.kind) {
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
                        egui::Button::new(egui::RichText::new(mode.label()).small().underline())
                            .frame_when_inactive(false),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(format!("Double-click to switch to {}", alt.label()));
                if resp.double_clicked() && !band.toggle_width() {
                    resp.on_hover_text(format!("No {} equivalent at this boost", alt.label()));
                }
            }
            None => {
                ui.label(egui::RichText::new(mode.label()).small().weak());
            }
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

/// The transfer-curve plot of a general compressor curve (output vs input level, 1:1 diagonal for
/// reference), as SigmaStudio's curve editor draws it. With `breakpoints`, the points are draggable
/// and listed below (add / remove); otherwise the knee of a threshold / ratio curve is marked.
/// Shared by the SigmaStudio compressor cells and the native compressor. Returns true when it
/// changed `curve`.
pub(crate) fn curve_plot_editor(
    ui: &mut egui::Ui,
    id: u32,
    curve: &mut GeneralCurve,
    family: CurveFamily,
    breakpoints: bool,
) -> bool {
    let bp = breakpoints;
    let mut changed = false;
    let (lo, hi) = (-90.0_f64, family.top_db());
    // ---- plot with draggable breakpoints ----
    let size = egui::vec2(ui.available_width().min(300.0), 204.0);
    let (outer, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let rect = egui::Rect::from_min_max(outer.min + egui::vec2(30.0, 4.0), outer.max - egui::vec2(4.0, 30.0));
    let p = ui.painter_at(outer);
    p.rect_filled(rect, 3.0, Color32::from_gray(24));
    let map = |x: f64, y: f64| {
        let fx = ((x - lo) / (hi - lo)) as f32;
        let fy = ((y.clamp(lo, hi) - lo) / (hi - lo)) as f32;
        Pos2::new(rect.left() + fx * rect.width(), rect.bottom() - fy * rect.height())
    };
    let unmap = |q: Pos2| {
        let x = lo + f64::from((q.x - rect.left()) / rect.width()) * (hi - lo);
        let y = lo + f64::from((rect.bottom() - q.y) / rect.height()) * (hi - lo);
        (x, y)
    };
    let grid = Stroke::new(1.0_f32, Color32::from_gray(45));
    let mut db = lo;
    while db <= hi + 1e-9 {
        p.line_segment([map(db, lo), map(db, hi)], grid);
        p.line_segment([map(lo, db), map(hi, db)], grid);
        let font = egui::FontId::monospace(9.0);
        p.text(
            map(lo, db) - egui::vec2(3.0, 0.0),
            egui::Align2::RIGHT_CENTER,
            format!("{db:.0}"),
            font.clone(),
            Color32::GRAY,
        );
        p.text(
            map(db, lo) + egui::vec2(0.0, 3.0),
            egui::Align2::CENTER_TOP,
            format!("{db:.0}"),
            font,
            Color32::GRAY,
        );
        db += 30.0;
    }
    p.line_segment([map(lo, lo), map(hi, hi)], Stroke::new(1.0_f32, Color32::from_gray(80)));
    if let Some(pts) = curve.curve(family) {
        let line: Vec<Pos2> = pts.iter().map(|&(x, y)| map(x, y)).collect();
        p.add(egui::Shape::line(line, Stroke::new(2.0_f32, Color32::from_rgb(120, 200, 255))));
    }
    let drag_id = egui::Id::unique(("gcurve_drag", id));
    let mut dragging: Option<usize> = ui.ctx().data(|d| d.get_temp(drag_id));
    if bp && resp.drag_started() {
        dragging = resp.interact_pointer_pos().and_then(|q| {
            curve
                .points
                .iter()
                .enumerate()
                .map(|(k, &(x, y))| (k, map(f64::from(x), f64::from(y)).distance(q)))
                .filter(|&(_, d)| d < 10.0)
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(k, _)| k)
        });
    }
    if let (Some(k), Some(q)) = (dragging, resp.interact_pointer_pos().filter(|_| resp.dragged())) {
        let (x, y) = unmap(q);
        let n = curve.points.len();
        // The end points stay at the ends of the axis; inner points stay between neighbours.
        let x = if k == 0 {
            lo
        } else if k == n - 1 {
            hi
        } else {
            x.clamp(f64::from(curve.points[k - 1].0) + 0.5, f64::from(curve.points[k + 1].0) - 0.5)
        };
        let y = y.clamp(lo - 30.0, hi);
        let new = ((x * 10.0).round() / 10.0, (y * 10.0).round() / 10.0);
        if (new.0 as f32, new.1 as f32) != curve.points[k] {
            curve.points[k] = (new.0 as f32, new.1 as f32);
            changed = true;
        }
    }
    if resp.drag_stopped() {
        dragging = None;
    }
    ui.ctx().data_mut(|d| d.insert_temp(drag_id, dragging));
    if bp {
        for (k, &(x, y)) in curve.points.iter().enumerate() {
            let c = if dragging == Some(k) { Color32::from_rgb(255, 210, 90) } else { Color32::WHITE };
            p.circle_filled(map(f64::from(x), f64::from(y)), 3.5, c);
        }
    } else if let Some((knee_db, _)) = curve.as_compressor(family) {
        // Standard mode: mark the knee, where the curve leaves 1:1 (input = output = threshold).
        p.circle_filled(map(knee_db, knee_db), 4.0, Color32::WHITE);
    }
    p.text(
        egui::pos2(rect.center().x, outer.bottom()),
        egui::Align2::CENTER_BOTTOM,
        "Input (dB)",
        egui::FontId::proportional(10.0),
        Color32::GRAY,
    );
    match curve.curve(family) {
        Some(pts) => {
            let (x, y) = pts[pts.len() - 1];
            ui.label(egui::RichText::new(format!("At {x:+.0} dB in: {:+.1} dB gain", y - x)).weak().small());
        }
        None => {
            ui.label(
                egui::RichText::new("Invalid curve: breakpoints must ascend in input level.")
                    .color(Color32::from_rgb(230, 120, 100)),
            );
        }
    }
    // ---- breakpoint list ----
    if bp {
        egui::CollapsingHeader::new("Breakpoints").id_salt(("gcurve_points", id)).default_open(true).show(
            ui,
            |ui| {
                let n = curve.points.len();
                let mut remove = None;
                egui::Grid::new(("gcurve_grid", id)).num_columns(3).spacing([8.0, 4.0]).show(ui, |ui| {
                    for k in 0..n {
                        let (mut x, mut y) = (f64::from(curve.points[k].0), f64::from(curve.points[k].1));
                        let x_range = if k == 0 {
                            lo..=lo
                        } else if k == n - 1 {
                            hi..=hi
                        } else {
                            f64::from(curve.points[k - 1].0) + 0.5..=f64::from(curve.points[k + 1].0) - 0.5
                        };
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut x)
                                    .update_while_editing(false)
                                    .range(x_range)
                                    .speed(0.2)
                                    .prefix("in ")
                                    .suffix(" dB"),
                            )
                            .changed();
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut y)
                                    .update_while_editing(false)
                                    .range(lo - 30.0..=hi)
                                    .speed(0.2)
                                    .prefix("out ")
                                    .suffix(" dB"),
                            )
                            .changed();
                        if k > 0 && k < n - 1 && n > 3 && ui.small_button("Remove").clicked() {
                            remove = Some(k);
                        }
                        ui.end_row();
                        curve.points[k] = (x as f32, y as f32);
                    }
                });
                if let Some(k) = remove {
                    curve.points.remove(k);
                    changed = true;
                }
                if ui.button("Add point").on_hover_text("Split the widest segment").clicked() {
                    if let Some(k) = (0..n - 1).max_by(|&a, &b| {
                        (curve.points[a + 1].0 - curve.points[a].0)
                            .total_cmp(&(curve.points[b + 1].0 - curve.points[b].0))
                    }) {
                        let (a, b) = (curve.points[k], curve.points[k + 1]);
                        curve.points.insert(k + 1, ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0));
                        changed = true;
                    }
                }
            },
        );
    }
    changed
}

/// Curve colours of crossover bands, LOW to HIGH ([`xo_band_color`]): blue, teal, green, yellow,
/// pink, orange.
pub(crate) const XO_COLORS: [Color32; 6] = [
    Color32::from_rgb(90, 170, 255),
    Color32::from_rgb(80, 210, 200),
    Color32::from_rgb(120, 220, 120),
    Color32::from_rgb(230, 210, 90),
    Color32::from_rgb(240, 120, 170),
    Color32::from_rgb(255, 150, 90),
];

/// The curve colour of band `b` of `nb`: LOW blue, HIGH orange, a 3-way's MID green, more bands
/// spread over [`XO_COLORS`].
pub(crate) fn xo_band_color(b: usize, nb: usize) -> Color32 {
    let last = XO_COLORS.len() - 1;
    match nb {
        0 | 1 => return XO_COLORS[0],
        3 => return [XO_COLORS[0], XO_COLORS[2], XO_COLORS[5]][b.min(2)],
        _ => {}
    }
    XO_COLORS[((b * last) as f64 / (nb - 1) as f64).round() as usize]
}

/// One band of [`crossover_plot`]: its colour and the passband shaded (`None` = open-ended).
pub(crate) struct XoPlotBand {
    pub(crate) color: Color32,
    pub(crate) lo: Option<f64>,
    pub(crate) hi: Option<f64>,
}

/// The colour of a crossover plot's summed response.
const XO_SUM_COLOR: Color32 = Color32::from_gray(235);

/// A crossover's response plot: log frequency (10 Hz..20 kHz) by dB (−30..+20), each band's
/// shaded passband and magnitude, the bands' sum (from their complex responses, so gains,
/// polarity and phase all show), and the corner `handles` (frequency, colour) on the 0 dB line;
/// below it, when `show_phase`, the sum's phase ([`phase_plot`]). `resp(f)` gives every band's
/// complex response at `f` Hz. Returns the handle being dragged and the frequency it is dragged to.
pub(crate) fn crossover_plot(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash + std::fmt::Debug + Copy,
    bands: &[XoPlotBand],
    resp: &dyn Fn(f64) -> Vec<filter::Complex>,
    handles: &[(f64, Color32)],
    show_phase: bool,
) -> Option<(usize, f64)> {
    // Frequency axis (log) and dB axis bounds, matching SigmaStudio's crossover view.
    const F_MIN: f64 = 10.0;
    const F_MAX: f64 = 20_000.0;
    const DB_MIN: f64 = -30.0;
    const DB_MAX: f64 = 20.0;
    const SAMPLES: usize = 220;
    // Reserve the magnitude area and paint into it.
    let avail_w = ui.available_width();
    let (rect, _resp) = ui.allocate_exact_size(Vec2::new(avail_w, 180.0), Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 3.0, PLOT_BG);

    // log-frequency X mapping and dB Y mapping over the plot rect.
    let lf_min = F_MIN.log10();
    let lf_max = F_MAX.log10();
    let x_of = |f: f64| -> f32 {
        let t = (f.log10() - lf_min) / (lf_max - lf_min);
        rect.left() + t as f32 * rect.width()
    };
    let f_of = |x: f32| -> f64 {
        let t = ((x - rect.left()) / rect.width()).clamp(0.0, 1.0) as f64;
        10f64.powf(lf_min + t * (lf_max - lf_min))
    };
    let y_of = |db: f64| -> f32 {
        let t = (db - DB_MIN) / (DB_MAX - DB_MIN);
        rect.bottom() - t as f32 * rect.height()
    };

    let grid = Color32::from_gray(60);
    let grid_lbl = Color32::from_gray(130);
    let label = |p: &egui::Painter, pos: Pos2, align: egui::Align2, text: String, color: Color32| {
        draw_text(p, pos, align, text, 9.0, 1.0, color, true);
    };
    // vertical frequency grid at decade + 1-2-5 steps
    for &f in &[10.0, 20.0, 50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10000.0, 20000.0] {
        let x = x_of(f);
        p.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())], Stroke::new(1.0_f32, grid));
        let lbl = if f >= 1000.0 { format!("{}k", (f / 1000.0) as i32) } else { format!("{}", f as i32) };
        label(&p, Pos2::new(x + 1.0, rect.bottom() - 1.0), egui::Align2::LEFT_BOTTOM, lbl, grid_lbl);
    }
    // horizontal dB grid every 10 dB
    let mut db = DB_MIN;
    while db <= DB_MAX + 0.1 {
        let y = y_of(db);
        let col = if (db).abs() < 0.01 { Color32::from_gray(90) } else { grid };
        p.line_segment([Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)], Stroke::new(1.0_f32, col));
        // The bottom edge carries the frequency labels; don't stack a dB label on them.
        if db > DB_MIN + 0.1 {
            label(
                &p,
                Pos2::new(rect.left() + 2.0, y - 1.0),
                egui::Align2::LEFT_BOTTOM,
                format!("{} dB", db as i32),
                grid_lbl,
            );
        }
        db += 10.0;
    }
    // Every band's response at each plotted frequency, once.
    let freqs: Vec<f64> =
        (0..=SAMPLES).map(|s| 10f64.powf(lf_min + s as f64 / SAMPLES as f64 * (lf_max - lf_min))).collect();
    let resps: Vec<Vec<filter::Complex>> = freqs.iter().map(|&f| resp(f)).collect();
    let clamp_db = |db: f64| if db.is_finite() { db } else { DB_MIN - 5.0 }.clamp(DB_MIN - 5.0, DB_MAX + 5.0);

    // shaded passband + magnitude per band
    for (bi, band) in bands.iter().enumerate() {
        let (col, lo, hi) = (band.color, band.lo, band.hi);
        let shade = Rect::from_min_max(
            Pos2::new(x_of(lo.unwrap_or(F_MIN).clamp(F_MIN, F_MAX)), y_of(DB_MAX)),
            Pos2::new(x_of(hi.unwrap_or(F_MAX).clamp(F_MIN, F_MAX)), y_of(0.0)),
        );
        p.rect_filled(shade, 0.0, Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 22));
        let pts: Vec<Pos2> = freqs
            .iter()
            .zip(&resps)
            .map(|(&f, r)| {
                Pos2::new(x_of(f), y_of(clamp_db(r.get(bi).map_or(f64::NEG_INFINITY, |h| h.db()))))
            })
            .collect();
        p.add(egui::Shape::line(pts, Stroke::new(1.6_f32, col)));
    }
    // The sum, over the bands.
    let sums: Vec<filter::Complex> = resps.iter().map(|r| r.iter().copied().sum()).collect();
    let pts: Vec<Pos2> =
        freqs.iter().zip(&sums).map(|(&f, h)| Pos2::new(x_of(f), y_of(clamp_db(h.db())))).collect();
    p.add(egui::Shape::line(pts, Stroke::new(2.0_f32, XO_SUM_COLOR)));
    // Legend: the sum's line and name in the top-right corner.
    let lx = rect.right() - 8.0;
    let ly = rect.top() + 9.0;
    p.line_segment([Pos2::new(lx - 46.0, ly), Pos2::new(lx - 30.0, ly)], Stroke::new(2.0_f32, XO_SUM_COLOR));
    label(&p, Pos2::new(lx - 26.0, ly), egui::Align2::LEFT_CENTER, "Sum".into(), XO_SUM_COLOR);

    // ---- draggable corner-frequency handles on the 0 dB line (Link Enable moves the partner) ----
    let y0 = y_of(0.0);
    let mut dragged = None;
    for (k, &(hz, col)) in handles.iter().enumerate() {
        let center = Pos2::new(x_of(hz.clamp(F_MIN, F_MAX)), y0);
        let hit = Rect::from_center_size(center, Vec2::splat(16.0));
        let hr = ui.interact(hit, ui.scope_id().with((id, k)), Sense::drag());
        let r = if hr.hovered() || hr.dragged() { 7.0 } else { 5.0 };
        p.circle_filled(center, r, col);
        p.circle_stroke(center, r, Stroke::new(1.5_f32, Color32::WHITE));
        if hr.dragged() {
            if let Some(pos) = hr.interact_pointer_pos() {
                dragged = Some((k, f_of(pos.x).clamp(F_MIN, F_MAX)));
            }
        }
    }
    if show_phase {
        phase_plot(ui, (F_MIN, F_MAX), "Phase of the sum", XO_SUM_COLOR, &freqs, &sums);
    }
    dragged
}

/// The background of the response plots.
const PLOT_BG: Color32 = Color32::from_rgb(24, 26, 32);

impl App {
    /// The "Show phase" checkbox of a response plot, on a row with the panel's `title` (if any) on
    /// the left; returns whether the phase is shown. The choice is a per-user preference, shared by
    /// every plot that offers it.
    pub(crate) fn phase_toggle(&mut self, ui: &mut egui::Ui, title: Option<&str>) -> bool {
        let mut show = self.show_phase;
        ui.horizontal(|ui| {
            if let Some(t) = title {
                ui.label(egui::RichText::new(t).strong());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.checkbox(&mut show, "Show phase")
                    .on_hover_text("Show the phase of the response under the plot.");
            });
        });
        if show != self.show_phase {
            self.set_show_phase(show);
        }
        show
    }
}

/// The phase panel under a response plot (same width and log-frequency axis, `f_min..f_max`):
/// the phase of `values` at `freqs` in `color`, wrapped to ±180° with the line broken at each
/// wrap, a 0 / ±90° grid and `title` in the top-right corner. Points where the response vanishes
/// (deep in a stop band's null) are skipped: their phase means nothing.
pub(crate) fn phase_plot(
    ui: &mut egui::Ui,
    (f_min, f_max): (f64, f64),
    title: &str,
    color: Color32,
    freqs: &[f64],
    values: &[filter::Complex],
) {
    let avail_w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, 64.0), Sense::hover());
    let pp = ui.painter_at(rect);
    pp.rect_filled(rect, 3.0, PLOT_BG);
    let (lf_min, lf_max) = (f_min.log10(), f_max.log10());
    let x_of = |f: f64| rect.left() + ((f.log10() - lf_min) / (lf_max - lf_min)) as f32 * rect.width();
    let py_of = |deg: f64| rect.center().y - (deg / 180.0) as f32 * (rect.height() / 2.0 - 3.0);
    let grid = Color32::from_gray(60);
    let grid_lbl = Color32::from_gray(130);
    for &f in &[10.0, 20.0, 50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10000.0, 20000.0] {
        if (f_min..=f_max).contains(&f) {
            let x = x_of(f);
            pp.line_segment(
                [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())],
                Stroke::new(1.0_f32, grid),
            );
        }
    }
    // 0 and ±90°, labelled; ±180° are the edges.
    for deg in [-90.0, 0.0, 90.0] {
        let y = py_of(deg);
        let col = if deg == 0.0 { Color32::from_gray(90) } else { grid };
        pp.line_segment([Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)], Stroke::new(1.0_f32, col));
        draw_text(
            &pp,
            Pos2::new(rect.left() + 2.0, y - 1.0),
            egui::Align2::LEFT_BOTTOM,
            format!("{deg:+}°").replace("+0", "0"),
            9.0,
            1.0,
            grid_lbl,
            true,
        );
    }
    let mut run: Vec<Pos2> = Vec::new();
    let mut last = None;
    for (&f, h) in freqs.iter().zip(values) {
        let deg = h.phase_deg();
        if last.is_some_and(|l: f64| (deg - l).abs() > 180.0) {
            pp.add(egui::Shape::line(std::mem::take(&mut run), Stroke::new(1.6_f32, color)));
        }
        if h.abs() > 1e-6 && deg.is_finite() {
            run.push(Pos2::new(x_of(f), py_of(deg)));
            last = Some(deg);
        }
    }
    pp.add(egui::Shape::line(run, Stroke::new(1.6_f32, color)));
    // The title last, on a backing so the curve never hides it.
    let galley = pp.layout_no_wrap(title.into(), egui::FontId::proportional(10.0), grid_lbl);
    let pos = Pos2::new(rect.right() - 5.0 - galley.size().x, rect.top() + 2.0);
    let back = Color32::from_rgba_unmultiplied(24, 26, 32, 230);
    pp.rect_filled(Rect::from_min_size(pos, galley.size()).expand(2.0), 2.0, back);
    pp.galley(pos, galley, grid_lbl);
}

/// [`phase_plot`] of `resp(f)` sampled over `f_min..f_max` (log-spaced, as the plots draw).
pub(crate) fn phase_plot_of(
    ui: &mut egui::Ui,
    range: (f64, f64),
    title: &str,
    color: Color32,
    resp: &dyn Fn(f64) -> filter::Complex,
) {
    const SAMPLES: usize = 240;
    let (lf_min, lf_max) = (range.0.log10(), range.1.log10());
    let freqs: Vec<f64> =
        (0..=SAMPLES).map(|s| 10f64.powf(lf_min + s as f64 / SAMPLES as f64 * (lf_max - lf_min))).collect();
    let values: Vec<filter::Complex> = freqs.iter().map(|&f| resp(f)).collect();
    phase_plot(ui, range, title, color, &freqs, &values);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every text a frame painted.
    fn painted_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
        fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        shapes.iter().for_each(|c| walk(&c.shape, &mut out));
        out
    }

    /// The phase view is a per-user preference, off by default and remembered; with it off no
    /// phase panel is drawn, with it on every response plot (native and SigmaStudio crossovers,
    /// EQs and first-order filters, the tone preset, the multi-band EQ) draws its own under the
    /// plot, and every one offers the checkbox.
    #[test]
    fn phase_panel_follows_the_preference() {
        let cfg = std::env::temp_dir().join(format!("adau-editor-test-phase-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&cfg);
        crate::settings::TEST_CONFIG_DIR.with(|d| *d.borrow_mut() = Some(cfg.clone()));
        let mut app = App::new();
        assert!(!app.show_phase, "hidden by default");
        assert!(!load_show_phase());
        app.reset_document();
        let preset = |label: &str| {
            crate::toolbox::Spawn::Native(
                sigma100::native::PRESETS.iter().position(|p| p.label == label).unwrap(),
            )
        };
        // (what to add, the phase panel's title)
        let blocks = [
            (preset("Crossover"), "Phase of the sum"),
            (preset("Parametric EQ"), "Phase"),
            (preset("Tone"), "Phase"),
            (preset("First-order filter"), "Phase"),
            (crate::toolbox::Spawn::Cell("CrossoverFilter3WayAlgDP".into()), "Phase of the sum"),
            (crate::toolbox::Spawn::Cell("EQ1940Dual".into()), "Phase"),
            (crate::toolbox::Spawn::Cell("FistOrderSingle".into()), "Phase"),
            (crate::toolbox::Spawn::Cell(MULTIBAND_EQ_CLASS.into()), "Phase"),
        ];
        for (sp, _) in &blocks {
            app.spawn_at(sp.clone(), Pos2::ZERO);
        }
        let ctx = egui::Context::default();
        let frame = |app: &mut App, i: usize| {
            app.sel_nodes = vec![i];
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 900.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |root| app.properties_panel(root));
            out.textures_delta.clear();
            painted_texts(&out.shapes)
        };
        for show in [false, true] {
            app.show_phase = show;
            for (i, (_, title)) in blocks.iter().enumerate() {
                let what = match &app.nodes[i].kind {
                    Kind::Cell(c) => c.clone(),
                    _ => String::new(),
                };
                frame(&mut app, i);
                let texts = frame(&mut app, i);
                assert!(texts.iter().any(|t| t == "Show phase"), "{what}: no checkbox");
                let panel = texts.iter().any(|t| t == "Phase" || t == "Phase of the sum");
                assert_eq!(panel, show, "{what}: phase panel drawn = {panel}");
                if show {
                    assert!(texts.iter().any(|t| t == title), "{what}: no \"{title}\"");
                }
            }
        }
        // The choice is remembered.
        app.set_show_phase(true);
        assert!(load_show_phase() && App::new().show_phase);
        app.set_show_phase(false);
        assert!(!load_show_phase() && !App::new().show_phase);
        crate::settings::TEST_CONFIG_DIR.with(|d| *d.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// Delays default to milliseconds, cycle ms → m → samples, and survive `ui.txt`.
    #[test]
    fn delay_units_convert_and_cycle() {
        assert_eq!(DelayUnit::default(), DelayUnit::Ms);
        let mut u = DelayUnit::Ms;
        for want in [DelayUnit::Meters, DelayUnit::Samples, DelayUnit::Ms] {
            u = u.next();
            assert_eq!(u, want);
            assert_eq!(DelayUnit::from_key(u.key()), Some(u));
        }
        // 10 ms at 48 kHz = 480 samples; 480 samples ≈ 3.43 m of air.
        assert!((10.0 / DelayUnit::Ms.per_sample() - 480.0).abs() < 1e-9);
        assert!((480.0 * DelayUnit::Meters.per_sample() - 3.43).abs() < 1e-9);
        assert_eq!(DelayUnit::Samples.per_sample(), 1.0);
    }
}
