//! The schematic canvas: drawing, pan/zoom, selection, wiring and deletion.

use super::*;

/// Maximum zoom-in factor (shared by the zoom clamp and text reference size).
pub(crate) const ZOOM_MAX: f32 = 3.0;

/// Perpendicular distance from point `p` to segment `a`-`b`.
pub(crate) fn dist_point_segment(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let len2 = ab.length_sq();
    let t = if len2 <= f32::EPSILON { 0.0 } else { ((p - a).dot(ab) / len2).clamp(0.0, 1.0) };
    p.distance(a + ab * t)
}

/// Compact a pin label for on-node display: a two-word `"<X> In"`/`"<X> Out"` drops its prefix
/// ("Filter In" -> "In", "Filter Out" -> "Out"). Multi-word labels (e.g. "Low Pass Out") are
/// left intact so distinct pins stay distinguishable.
pub(crate) fn short_pin(label: &str) -> String {
    let toks: Vec<&str> = label.split_whitespace().collect();
    if toks.len() == 2 && (toks[1] == "In" || toks[1] == "Out") {
        return toks[1].to_string();
    }
    label.to_string()
}

/// Draw a compact live-readback meter at `tl` (top-left, screen coords), `w` px wide, for value `v`
/// interpreted per `kind`, scaled by `zoom`. Subtle, reusing the canvas' dark palette:
///   • `Signal`: a level bar in dBFS (−60..0), green→amber→red, with a "-xx.x dB" number.
///   • `Ratio`:  a 0..1 gain-reduction bar (full = no reduction), with the linear value.
///   • `Flag`:   a lit/unlit indicator dot with "ON"/"off".
pub(crate) fn draw_meter(
    p: &egui::Painter,
    tl: Pos2,
    w: f32,
    v: f64,
    kind: compile::ReadbackKind,
    zoom: f32,
) {
    use compile::ReadbackKind;
    let h = 7.0 * zoom;
    let bar = Rect::from_min_size(tl, Vec2::new(w, h));
    match kind {
        ReadbackKind::Flag => {
            let on = v.abs() > 1e-6;
            let col = if on { Color32::from_rgb(230, 90, 70) } else { Color32::from_gray(70) };
            p.circle_filled(tl + Vec2::new(3.0 * zoom, h * 0.5), 3.5 * zoom, col);
            draw_text(
                p,
                tl + Vec2::new(10.0 * zoom, -zoom),
                egui::Align2::LEFT_TOP,
                if on { "ON".into() } else { "off".into() },
                9.0,
                zoom,
                if on { Color32::from_rgb(255, 150, 120) } else { Color32::from_gray(130) },
                true,
            );
        }
        ReadbackKind::Index => {
            draw_text(
                p,
                tl + Vec2::new(0.0, -zoom),
                egui::Align2::LEFT_TOP,
                format!("#{}", compile::CompiledProgram::decode_index(v)),
                9.0,
                zoom,
                Color32::from_gray(190),
                true,
            );
        }
        ReadbackKind::Ratio => {
            // Gain multiplier ≤ 1; show the bar as fraction of unity, and the number.
            let frac = (v.clamp(0.0, 1.0)) as f32;
            p.rect_filled(bar, 1.5 * zoom, Color32::from_gray(38));
            let fill = Rect::from_min_size(bar.min, Vec2::new(bar.width() * frac, h));
            // more reduction (smaller ratio) → warmer colour
            let col = gain_color((v.max(1e-4)).log10() * 20.0, -60.0, 0.0);
            p.rect_filled(fill, 1.5 * zoom, col);
            p.rect(
                bar,
                1.5 * zoom,
                Color32::TRANSPARENT,
                Stroke::new(1.0_f32, Color32::from_gray(70)),
                egui::StrokeKind::Inside,
            );
            draw_text(
                p,
                bar.right_top() + Vec2::new(3.0 * zoom, -zoom),
                egui::Align2::LEFT_TOP,
                format!("{v:.2}×"),
                9.0,
                zoom,
                Color32::from_gray(190),
                true,
            );
        }
        ReadbackKind::Signal => {
            // Level in dBFS from the linear 5.23 sample magnitude.
            let mag = v.abs().max(1e-9);
            let db = 20.0 * mag.log10();
            let t = ((db + 60.0) / 60.0).clamp(0.0, 1.0) as f32;
            p.rect_filled(bar, 1.5 * zoom, Color32::from_gray(38));
            let fill = Rect::from_min_size(bar.min, Vec2::new(bar.width() * t, h));
            p.rect_filled(fill, 1.5 * zoom, gain_color(db, -60.0, 0.0));
            p.rect(
                bar,
                1.5 * zoom,
                Color32::TRANSPARENT,
                Stroke::new(1.0_f32, Color32::from_gray(70)),
                egui::StrokeKind::Inside,
            );
            draw_text(
                p,
                bar.right_top() + Vec2::new(3.0 * zoom, -zoom),
                egui::Align2::LEFT_TOP,
                format!("{db:.0} dB"),
                9.0,
                zoom,
                Color32::from_gray(190),
                true,
            );
        }
    }
}

/// Draw canvas text that scales *smoothly* with zoom, stays sharp, and never hitches. epaint quantizes
/// both a glyph's raster bitmap AND its layout advance to the integer raster size (font.rs:311), so
/// laying text out at `base*zoom` per frame both (a) snaps positions to the pixel grid (stepping) and
/// (b) re-rasterizes a new glyph set every frame while zooming (atlas churn -> freezes). Instead we lay
/// each label out ONCE at a fixed reference size `base*ZOOM_MAX` (independent of the current zoom, so
/// glyphs are rasterized once and cached), then uniformly scale that fixed galley by `zoom/ZOOM_MAX`.
/// A fixed layout scaled continuously = zero stepping; reference == the max size = always downsampled
/// (never blurry-upscaled within the zoom range).
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_text(
    p: &egui::Painter,
    pos: Pos2,
    align: egui::Align2,
    text: String,
    base_px: f32,
    zoom: f32,
    color: Color32,
    mono: bool,
) {
    let ref_size = base_px * ZOOM_MAX;
    let font = if mono { egui::FontId::monospace(ref_size) } else { egui::FontId::proportional(ref_size) };
    let galley = p.layout_no_wrap(text, font, color);
    let scale = zoom / ZOOM_MAX;
    let disp = galley.size() * scale;
    let ox = match align.x() {
        egui::Align::Min => 0.0,
        egui::Align::Center => disp.x * 0.5,
        egui::Align::Max => disp.x,
    };
    let oy = match align.y() {
        egui::Align::Min => 0.0,
        egui::Align::Center => disp.y * 0.5,
        egui::Align::Max => disp.y,
    };
    let tl = pos - Vec2::new(ox, oy);
    let mut shape = egui::Shape::Text(egui::epaint::TextShape::new(tl, galley, color));
    shape.transform(egui::emath::TSTransform::new(tl.to_vec2() * (1.0 - scale), scale)); // scale about tl
    p.add(shape);
}

/// Screen-space points describing a wire from output `a` to input `b`. Straight wires are the two
/// endpoints; elbow wires add a vertical mid-segment (a → midX·a.y → midX·b.y → b) for 90° routing.
/// `midx` is the vertical segment's screen X (None → midpoint between the pins).
pub(crate) fn wire_points(a: Pos2, b: Pos2, elbow: bool, midx: Option<f32>) -> Vec<Pos2> {
    if elbow && (a.y - b.y).abs() > 0.5 {
        let mx = midx.unwrap_or((a.x + b.x) * 0.5);
        vec![a, Pos2::new(mx, a.y), Pos2::new(mx, b.y), b]
    } else {
        vec![a, b]
    }
}

impl App {
    /// Delete all selected nodes and wires (plus any wire touching a deleted node), then re-index.
    pub(crate) fn delete_selection(&mut self) {
        use std::collections::HashSet;
        // A container goes with everything inside it.
        let del_n: HashSet<usize> = self
            .sel_nodes
            .iter()
            .filter(|&&i| i < self.nodes.len())
            .flat_map(|&i| self.with_descendants(i))
            // A switch's ports are shared by its cases: deleting one deletes it everywhere.
            .flat_map(|i| std::iter::once(i).chain(self.port_siblings(i)))
            .collect();
        let del_w: HashSet<usize> = self.sel_wires.iter().copied().collect();
        if del_n.is_empty() && del_w.is_empty() {
            return;
        }
        let mut wi = 0;
        self.wires.retain(|_| {
            wi += 1;
            !del_w.contains(&(wi - 1))
        });
        self.remove_nodes(&del_n);
        self.sel_nodes.clear();
        self.refresh_groups();
        self.fix_scope();
    }

    /// Closest wire index to a screen point within `w2s`, if within `tol` px.
    pub(crate) fn wire_at(&self, p: Pos2, w2s: &impl Fn(Pos2) -> Pos2, tol: f32) -> Option<usize> {
        let mut best: Option<(usize, f32)> = None;
        for (wi, w) in self.wires.iter().enumerate() {
            if w.from.0 >= self.nodes.len() || w.to.0 >= self.nodes.len() || !self.in_scope(w.to.0) {
                continue;
            }
            let a = w2s(self.nodes[w.from.0].out_pin_pos(w.from.1));
            let b = w2s(self.nodes[w.to.0].in_pin_pos(w.to.1));
            let midx = w.bend.map(|t| a.x + t * (b.x - a.x));
            let pts = wire_points(a, b, w.elbow, midx);
            let d = pts.windows(2).map(|s| dist_point_segment(p, s[0], s[1])).fold(f32::MAX, f32::min);
            if d <= tol && best.is_none_or(|(_, bd)| d < bd) {
                best = Some((wi, d));
            }
        }
        best.map(|(wi, _)| wi)
    }

    /// Draw + interact with the node graph. Single world->screen transform
    /// (`screen = canvas.min + pan + world*zoom`); zoom eases toward a target for smooth motion. Boxes
    /// scale continuously (vector) and text scales continuously via `draw_text` (super-sampled), so the
    /// whole canvas zooms smoothly without the glyph-size "stepping".
    pub(crate) fn draw_canvas(&mut self, ui: &mut egui::Ui) {
        // What the breadcrumb bar (when a sub-diagram is open) leaves: it must keep its clicks.
        let canvas = ui.available_rect_before_wrap();
        self.canvas_view = Some(canvas);
        let cmin = canvas.min;
        let painter = ui.painter_at(canvas);

        // Only the diagram being shown (the top level or an open sub-diagram) is drawn.
        let visible: Vec<usize> = (0..self.nodes.len()).filter(|&i| self.in_scope(i)).collect();
        // Fit view to content (first frame after load / on request).
        if self.needs_fit && visible.is_empty() {
            // Nothing to fit: reset to 100% so the first placed cell isn't fitted to fill the view.
            self.zoom = 1.0;
            self.zoom_target = 1.0;
            self.pan = Vec2::ZERO;
            self.needs_fit = false;
        }
        if visible.is_empty() {
            let text = if self.scope.is_empty() {
                "Empty project\n\n\
                 Drag cells from the Toolbox (or click them) to place them.\n\
                 Add an Input and an Output, then wire by dragging\n\
                 from an output pin (right side) to an input pin (left side)."
            } else {
                "Empty sub-diagram\n\n\
                 Place cells here, plus Port In / Port Out nodes (Toolbox) for the\n\
                 signals entering and leaving it: they become the container's pins."
            };
            painter.text(
                canvas.center(),
                egui::Align2::CENTER_CENTER,
                text,
                egui::FontId::proportional(15.0),
                Color32::from_gray(120),
            );
        }
        if self.needs_fit && !visible.is_empty() {
            let (mut mnx, mut mny, mut mxx, mut mxy) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
            for &i in &visible {
                let r = self.nodes[i].rect();
                mnx = mnx.min(r.min.x);
                mny = mny.min(r.min.y);
                mxx = mxx.max(r.max.x);
                mxy = mxy.max(r.max.y);
            }
            let bb = Rect::from_min_max(Pos2::new(mnx, mny), Pos2::new(mxx, mxy)).expand(40.0);
            let z = ((canvas.width() / bb.width()).min(canvas.height() / bb.height()) * 0.9).clamp(0.3, 1.5);
            self.zoom = z;
            self.zoom_target = z;
            self.pan = (canvas.center() - cmin) - bb.center().to_vec2() * z;
            self.needs_fit = false;
        }

        let cursor = ui.input(|i| i.pointer.hover_pos());

        // ---- input: RIGHT-drag = pan; scroll/pinch over canvas = zoom (feeds a target) ----
        let bg = ui.interact(canvas, ui.scope_id().with("canvas_bg"), Sense::click_and_drag());
        // drop a toolbox item onto the canvas -> spawn at the drop position (world coords)
        if let Some(sp) = bg.dnd_release_payload::<Spawn>() {
            if let Some(c) = cursor {
                let world = ((c - (cmin + self.pan)) / self.zoom).to_pos2();
                let digout = self.next_free_digout();
                self.add_node_at((*sp).clone().into_kind(digout), world);
                if matches!(*sp, Spawn::Switch) {
                    self.make_switch(self.nodes.len() - 1);
                }
            }
        }
        // Only when the canvas itself is under the pointer (not a window floating over it).
        let over = ui.rect_contains_pointer(canvas);
        if let Some(c) = cursor {
            if over
                && canvas.contains(c)
                && ui.input(|i| i.pointer.button_down(egui::PointerButton::Secondary))
            {
                self.pan += ui.input(|i| i.pointer.delta());
            }
        }
        if let Some(c) = cursor {
            if over && canvas.contains(c) {
                let (zd, scroll) = ui.input(|i| (i.zoom_delta(), i.smooth_scroll_delta.y));
                let factor = zd * (scroll * 0.0015).exp();
                if factor != 1.0 {
                    self.zoom_target = (self.zoom_target * factor).clamp(0.3, ZOOM_MAX);
                    self.anchor_s = c;
                    self.anchor_w = ((c - (cmin + self.pan)) / self.zoom).to_pos2();
                }
            }
        }

        // View-menu zoom: ease toward the requested level about the canvas centre.
        if let Some(z) = self.zoom_cmd.take() {
            self.zoom_target = z.clamp(0.3, ZOOM_MAX);
            self.anchor_s = canvas.center();
            self.anchor_w = ((canvas.center() - (cmin + self.pan)) / self.zoom).to_pos2();
        }

        // ---- ease zoom toward target, pinning the anchor world-point under the cursor ----
        let animating = (self.zoom - self.zoom_target).abs() > 1e-4;
        // While zooming, don't snap text/line positions to the pixel grid — that per-frame rounding is
        // what makes moving text jitter. Re-enable at rest so the static view is pixel-crisp.
        ui.ctx().tessellation_options_mut(|o| {
            o.round_text_to_pixels = !animating;
            o.round_line_segments_to_pixels = !animating;
        });
        if animating {
            let dt = ui.input(|i| i.stable_dt).clamp(0.0, 0.05);
            let t = 1.0 - (-dt * 16.0).exp();
            self.zoom += (self.zoom_target - self.zoom) * t;
            if (self.zoom - self.zoom_target).abs() < 1e-3 {
                self.zoom = self.zoom_target;
            }
            self.pan = (self.anchor_s - cmin) - self.anchor_w.to_vec2() * self.zoom;
            ui.ctx().request_repaint();
        }

        let z = self.zoom;
        let origin = cmin + self.pan;
        let w2s = |w: Pos2| origin + w.to_vec2() * z;

        // wires (under nodes) — selected ones highlighted; 90° wires get a draggable elbow handle
        for (wi, w) in self.wires.iter().enumerate() {
            if w.from.0 >= self.nodes.len() || w.to.0 >= self.nodes.len() || !self.in_scope(w.to.0) {
                continue;
            }
            let a = w2s(self.nodes[w.from.0].out_pin_pos(w.from.1));
            let b = w2s(self.nodes[w.to.0].in_pin_pos(w.to.1));
            let selected = self.sel_wires.contains(&wi);
            let (col, wdt) = if selected {
                (Color32::from_rgb(120, 200, 255), 3.5 * z)
            } else {
                (Color32::from_rgb(230, 200, 60), 2.0 * z)
            };
            let midx = w.bend.map(|t| a.x + t * (b.x - a.x));
            let pts = wire_points(a, b, w.elbow, midx);
            for seg in pts.windows(2) {
                painter.line_segment([seg[0], seg[1]], Stroke::new(wdt, col));
            }
            // Elbow grab handle — drawn ONLY on the selected wire (dragging is handled via `bg`
            // below, not a widget, so it doesn't intercept clicks/double-clicks on the segment).
            if selected && w.elbow && (a.y - b.y).abs() > 0.5 {
                let mx = midx.unwrap_or((a.x + b.x) * 0.5);
                let (y0, y1) = (a.y.min(b.y), a.y.max(b.y));
                painter.circle_filled(
                    Pos2::new(mx, (y0 + y1) * 0.5),
                    (3.0 * z).clamp(3.0, 5.0),
                    Color32::from_rgb(120, 200, 255),
                );
                if let Some(c) = cursor {
                    if (c.x - mx).abs() <= 6.0 && c.y >= y0 && c.y <= y1 {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                    }
                }
            }
        }

        let engine_ids = self.engine_ids();
        let mut enter: Option<usize> = None; // a container double-clicked open
        let mut tab_click: Option<(usize, usize)> = None; // a switch's case tab clicked: make it active
        let mut pins: Vec<(usize, usize, bool, Pos2)> = Vec::new(); // (node, pin, is_output, screen pos)
        let mut wire_started: Option<(usize, usize, bool)> = None;
        let mut wire_released = false;
        let mut group_delta: Option<Vec2> = None; // world-space delta to apply to all selected nodes
                                                  // Ctrl (⌘ on macOS) + click / marquee adds to or toggles the selection instead of replacing it.
        let additive = ui.input(|i| i.modifiers.command);
        for &i in &visible {
            let srect = Rect::from_min_size(w2s(self.nodes[i].pos), self.nodes[i].size() * z);
            let selected = self.sel_nodes.contains(&i);
            let resp =
                ui.interact(srect, egui::Id::unique(("node", self.nodes[i].id)), Sense::click_and_drag());
            // Dragging MOVES the node but does NOT change the property selection — so the Properties
            // panel / pop-out only open on a clean click release, never mid-drag. A drag on a node
            // that's part of the selection moves the whole group; a drag on any other node moves just
            // that node, leaving the current selection (and shown properties) untouched.
            if resp.dragged_by(egui::PointerButton::Primary) {
                let d = resp.drag_delta() / z;
                if self.sel_nodes.contains(&i) {
                    group_delta = Some(d);
                } else {
                    self.nodes[i].pos += d;
                }
            }
            // click release selects the node → opens its properties in the side panel
            if resp.clicked() {
                if additive {
                    toggle(&mut self.sel_nodes, i);
                } else {
                    self.sel_nodes = vec![i];
                    self.sel_wires.clear();
                }
            }
            // double-click opens a sub-diagram, or pops the node's properties out into a window
            if resp.double_clicked() && matches!(self.nodes[i].kind, Kind::Group) {
                enter = Some(i);
            } else if resp.double_clicked() {
                let id = self.nodes[i].id;
                if !self.popups.contains(&id) {
                    self.popups.push(id);
                }
            }

            let selected = selected || self.sel_nodes.contains(&i);
            // Live-state colour code: green border = THIS node is actually loaded in the device's
            // RAM right now (in `on_device`, i.e. covered by the last download / live push) and we're
            // connected. A node you just added is NOT green until the next download completes. Cyan =
            // it's loaded AND has a live readback meter being polled.
            let on_dev = self.dev_comms_ok && self.on_device.contains(&self.nodes[i].id);
            let is_live = on_dev;
            let cell = engine_ids[i];
            let is_metered =
                on_dev && self.meters && cell.is_some_and(|e| self.meter_kinds.keys().any(|(c, _)| *c == e));
            let fill = match (selected, &self.nodes[i].kind) {
                (true, _) => Color32::from_rgb(60, 70, 95),
                (false, Kind::Group) => Color32::from_rgb(52, 46, 66),
                (false, Kind::PortIn { .. } | Kind::PortOut { .. }) => Color32::from_rgb(40, 54, 56),
                _ => Color32::from_rgb(45, 48, 58),
            };
            let (border_col, border_w) = if selected {
                (Color32::from_rgb(120, 200, 255), 2.0 * z)
            } else if is_metered {
                (Color32::from_rgb(90, 200, 255), 1.6 * z) // cyan — metered live
            } else if is_live {
                (Color32::from_rgb(90, 210, 110), 1.6 * z) // green — downloaded / live on device
            } else {
                (Color32::from_gray(150), 1.0 * z)
            };
            // A container reads as a stack of diagrams (a second frame peeking out behind it).
            if matches!(self.nodes[i].kind, Kind::Group) {
                let back = srect.translate(Vec2::splat(4.0 * z));
                painter.rect(
                    back,
                    4.0 * z,
                    Color32::from_rgb(40, 36, 52),
                    Stroke::new(1.0 * z, Color32::from_rgb(150, 130, 190)),
                    egui::StrokeKind::Inside,
                );
            }
            painter.rect(srect, 4.0 * z, fill, Stroke::new(border_w, border_col), egui::StrokeKind::Inside);
            draw_text(
                &painter,
                srect.left_top() + Vec2::new(8.0, 6.0) * z,
                egui::Align2::LEFT_TOP,
                self.nodes[i].title(),
                15.0,
                z,
                Color32::WHITE,
                false,
            );
            // Hardware warnings (MP pin conflicts) on this block: a badge with the notes on hover.
            let hw_notes = self.node_hw_notes(i);
            if !hw_notes.is_empty() {
                // Just above the block's top-right corner, clear of the title.
                let at = srect.right_top() + Vec2::new(-8.0 * z, -9.0 * z);
                painter.circle_filled(at, 6.5 * z, Color32::from_rgb(235, 175, 60));
                draw_text(
                    &painter,
                    at,
                    egui::Align2::CENTER_CENTER,
                    "!".into(),
                    11.0,
                    z,
                    Color32::from_rgb(40, 30, 10),
                    false,
                );
                ui.interact(
                    Rect::from_center_size(at, Vec2::splat(14.0 * z)),
                    egui::Id::unique(("hw_note", self.nodes[i].id)),
                    Sense::hover(),
                )
                .on_hover_text(hw_notes.join("\n"));
            }
            // The case / input the selector picks: read back from the board, or simulated.
            let lit = if self.node_selector(i).is_some() { self.lit_case(i) } else { None };
            // Corner badge (top-right) so the live/metered state shows even when selected.
            if is_metered || is_live {
                let dcol = if is_metered {
                    Color32::from_rgb(90, 200, 255)
                } else {
                    Color32::from_rgb(90, 210, 110)
                };
                painter.circle_filled(srect.right_top() + Vec2::new(-7.0 * z, 7.0 * z), 3.2 * z, dcol);
            }
            // A switch's case tabs along its bottom edge: the active case is lit; click one to make it
            // active. Double-clicking the block opens the active case.
            if let Some(d) = self.nodes[i].switch.clone() {
                let budget = self.switch_budget(i);
                let row = Rect::from_min_max(
                    Pos2::new(srect.left() + 4.0 * z, srect.bottom() - SWITCH_TABS_H * z),
                    Pos2::new(srect.right() - 4.0 * z, srect.bottom() - 3.0 * z),
                );
                let n = d.cases.len();
                let w = row.width() / n as f32;
                for c in 0..n {
                    let r = Rect::from_min_size(
                        row.min + Vec2::new(w * c as f32, 0.0),
                        Vec2::new(w, row.height()),
                    )
                    .shrink2(Vec2::new(1.0 * z, 0.0));
                    // With a Case pin, the pin chooses at run time: no case is lit.
                    let active = d.panel() && c == d.active() as usize;
                    let tr =
                        ui.interact(r, egui::Id::unique(("case_tab", self.nodes[i].id, c)), Sense::click());
                    let col = if active {
                        Color32::from_rgb(120, 96, 170)
                    } else if tr.hovered() {
                        Color32::from_rgb(70, 62, 92)
                    } else {
                        Color32::from_rgb(56, 50, 72)
                    };
                    painter.rect_filled(r, 3.0 * z, col);
                    let lit_here = lit.filter(|&(k, _)| k == c).map(|(_, how)| how);
                    if let Some(how) = lit_here {
                        painter.rect_stroke(
                            r,
                            3.0 * z,
                            Stroke::new(2.0 * z, how.color()),
                            egui::StrokeKind::Inside,
                        );
                    }
                    let name = d.case_name(c);
                    let label = if name.chars().count() * 7 > (w / z) as usize {
                        format!("{}", c + 1)
                    } else {
                        name.clone()
                    };
                    draw_text(
                        &painter,
                        r.center(),
                        egui::Align2::CENTER_CENTER,
                        label,
                        11.0,
                        z,
                        Color32::WHITE,
                        false,
                    );
                    let cost = budget
                        .as_ref()
                        .and_then(|(cases, _)| cases.get(c))
                        .map(|w| format!("\n{} instructions, {} data, {} coeff words", w[0], w[1], w[2]))
                        .unwrap_or_default();
                    let state = if active {
                        "active; double-click the block to open it"
                    } else if !d.panel() {
                        d.chooser()
                    } else {
                        "click to make it active"
                    };
                    let lit_text = match lit_here {
                        Some(Lit::Live) => "\nPlaying on the board (read back)",
                        Some(Lit::Sim) => "\nSelected by the simulated pins / pot",
                        None => "",
                    };
                    let tr = tr.on_hover_text(format!("{name} ({state}){cost}{lit_text}"));
                    if tr.clicked() || tr.double_clicked() {
                        tab_click = Some((i, c));
                    }
                }
            }

            let (ins, outs) = (self.nodes[i].ins, self.nodes[i].outs);
            for p in 0..ins {
                let c = w2s(self.nodes[i].in_pin_pos(p));
                pins.push((i, p, false, c));
                let (lbl, tip) = self.nodes[i].pin_meta(true, p);
                let pr = ui
                    .interact(
                        Rect::from_center_size(c, Vec2::splat(14.0 * z)),
                        egui::Id::unique(("in", self.nodes[i].id, p)),
                        Sense::click_and_drag(),
                    )
                    .on_hover_text(tip);
                if pr.drag_started() {
                    wire_started = Some((i, p, false));
                }
                if pr.drag_stopped() {
                    wire_released = true;
                }
                let col = if pr.hovered() { Color32::LIGHT_GREEN } else { Color32::from_rgb(120, 200, 120) };
                painter.circle_filled(c, 4.0 * z, col);
                // An index mux's input the selector picks (board / simulation): ringed and coloured.
                let lit_pin = lit.filter(|&(k, _)| self.nodes[i].mux_input_of_pin(p) == Some(k)).map(|l| l.1);
                if let Some(how) = lit_pin {
                    painter.circle_stroke(c, 6.5 * z, Stroke::new(1.6 * z, how.color()));
                }
                draw_text(
                    &painter,
                    c + Vec2::new(7.0 * z, 0.0),
                    egui::Align2::LEFT_CENTER,
                    lbl,
                    11.0,
                    z,
                    lit_pin.map_or(Color32::from_gray(170), Lit::color),
                    true,
                );
            }
            for p in 0..outs {
                let c = w2s(self.nodes[i].out_pin_pos(p));
                pins.push((i, p, true, c));
                let (lbl, tip) = self.nodes[i].pin_meta(false, p);
                let pr = ui
                    .interact(
                        Rect::from_center_size(c, Vec2::splat(14.0 * z)),
                        egui::Id::unique(("out", self.nodes[i].id, p)),
                        Sense::click_and_drag(),
                    )
                    .on_hover_text(tip);
                if pr.drag_started() {
                    wire_started = Some((i, p, true));
                }
                if pr.drag_stopped() {
                    wire_released = true;
                }
                let col = if pr.hovered() { Color32::LIGHT_BLUE } else { Color32::from_rgb(120, 160, 220) };
                painter.circle_filled(c, 4.0 * z, col);
                draw_text(
                    &painter,
                    c + Vec2::new(-7.0 * z, 0.0),
                    egui::Align2::RIGHT_CENTER,
                    lbl,
                    11.0,
                    z,
                    Color32::from_gray(170),
                    true,
                );
                // Live meter on this output pin (only when Meters is on and this pin is a readback
                // tap). Keyed by (engine cell id, output-pin ordinal) — see `App::engine_ids` — and
                // readback taps use 1-based `pins_out` order.
                if self.meters {
                    if let Some((e, &v)) =
                        cell.and_then(|e| Some((e, self.meter_vals.get(&(e, (p + 1) as u16))?)))
                    {
                        let kind = self.readback_kind(e, (p + 1) as u16);
                        // Draw just to the RIGHT of the output pin, OUTSIDE the node body, so it never
                        // overlaps the pin labels / title (readback pins are usually unwired).
                        let bar_tl = c + Vec2::new(9.0 * z, -5.0 * z);
                        draw_meter(&painter, bar_tl, 48.0 * z, v, kind, z);
                    }
                }
            }
        }

        // move the whole selection when a selected node is dragged
        if let Some(d) = group_delta {
            for n in self.sel_nodes.clone() {
                if n < self.nodes.len() {
                    self.nodes[n].pos += d;
                }
            }
        }

        // ---- LEFT-drag on empty space: drag the selected wire's elbow if the press lands on its
        //      vertical segment, else marquee-select ----
        if bg.drag_started_by(egui::PointerButton::Primary) {
            self.elbow_drag = None;
            // does the drag start on the selected wire's elbow vertical segment?
            if let (Some(c), 1) = (cursor, self.sel_wires.len()) {
                let wi = self.sel_wires[0];
                if let Some(w) = self.wires.get(wi) {
                    if w.elbow && w.from.0 < self.nodes.len() && w.to.0 < self.nodes.len() {
                        let a = w2s(self.nodes[w.from.0].out_pin_pos(w.from.1));
                        let b = w2s(self.nodes[w.to.0].in_pin_pos(w.to.1));
                        if (a.y - b.y).abs() > 0.5 {
                            let mx = w.bend.map(|t| a.x + t * (b.x - a.x)).unwrap_or((a.x + b.x) * 0.5);
                            let (y0, y1) = (a.y.min(b.y), a.y.max(b.y));
                            if (c.x - mx).abs() <= 6.0 && c.y >= y0 - 2.0 && c.y <= y1 + 2.0 {
                                self.elbow_drag = Some(wi);
                            }
                        }
                    }
                }
            }
            if self.elbow_drag.is_none() {
                self.marquee = cursor.map(|c| (c, c));
            }
        }
        if bg.dragged_by(egui::PointerButton::Primary) {
            if let Some(wi) = self.elbow_drag {
                // slide the elbow, storing the position as a ratio between the pins
                if let (Some(c), Some(w)) = (cursor, self.wires.get(wi)) {
                    if w.from.0 < self.nodes.len() && w.to.0 < self.nodes.len() {
                        let a = w2s(self.nodes[w.from.0].out_pin_pos(w.from.1));
                        let b = w2s(self.nodes[w.to.0].in_pin_pos(w.to.1));
                        let span = b.x - a.x;
                        let t = if span.abs() > 1.0 { ((c.x - a.x) / span).clamp(0.0, 1.0) } else { 0.5 };
                        self.wires[wi].bend = Some(t);
                    }
                }
            } else if let (Some(m), Some(c)) = (self.marquee.as_mut(), cursor) {
                m.1 = c;
            }
        }
        if bg.drag_stopped_by(egui::PointerButton::Primary) {
            self.elbow_drag = None;
        }
        if let Some((a, b)) = self.marquee {
            let r = Rect::from_two_pos(a, b);
            painter.rect(
                r,
                0.0,
                Color32::from_rgba_unmultiplied(120, 200, 255, 30),
                Stroke::new(1.0_f32, Color32::from_rgb(120, 200, 255)),
                egui::StrokeKind::Inside,
            );
            if bg.drag_stopped_by(egui::PointerButton::Primary) {
                if !additive {
                    self.sel_nodes.clear();
                    self.sel_wires.clear();
                }
                for &i in &visible {
                    let nr = Rect::from_min_size(w2s(self.nodes[i].pos), self.nodes[i].size() * z);
                    if r.intersects(nr) && !self.sel_nodes.contains(&i) {
                        self.sel_nodes.push(i);
                    }
                }
                for (wi, w) in self.wires.iter().enumerate() {
                    if w.from.0 >= self.nodes.len() || w.to.0 >= self.nodes.len() || !self.in_scope(w.to.0) {
                        continue;
                    }
                    let mid = (w2s(self.nodes[w.from.0].out_pin_pos(w.from.1)).to_vec2()
                        + w2s(self.nodes[w.to.0].in_pin_pos(w.to.1)).to_vec2())
                        * 0.5;
                    if r.contains(mid.to_pos2()) && !self.sel_wires.contains(&wi) {
                        self.sel_wires.push(wi);
                    }
                }
                self.marquee = None;
            }
        }

        // ---- double-click a wire: toggle its routing between straight and 90° (elbow) ----
        if bg.double_clicked() {
            if let Some(c) = cursor {
                if let Some(wi) = self.wire_at(c, &w2s, 6.0) {
                    self.wires[wi].elbow = !self.wires[wi].elbow;
                    self.sel_wires = vec![wi];
                    self.sel_nodes.clear();
                }
            }
        }
        // ---- left-click on empty space: select a nearby wire, else clear selection ----
        else if bg.clicked() {
            if let Some(c) = cursor {
                match self.wire_at(c, &w2s, 6.0) {
                    Some(wi) if additive => toggle(&mut self.sel_wires, wi),
                    Some(wi) => {
                        self.sel_wires = vec![wi];
                        self.sel_nodes.clear();
                    }
                    None if additive => {}
                    None => {
                        self.sel_nodes.clear();
                        self.sel_wires.clear();
                    }
                }
            }
        }

        // ---- drag-to-connect: press a pin, drag, release on an opposite-direction pin ----
        if let Some(s) = wire_started {
            self.drag_wire = Some(s);
            self.marquee = None; // a pin drag isn't a marquee
        }
        if let Some((si, sp, s_out)) = self.drag_wire {
            let src =
                if s_out { w2s(self.nodes[si].out_pin_pos(sp)) } else { w2s(self.nodes[si].in_pin_pos(sp)) };
            // candidate target = nearest opposite-direction pin (different node) under the cursor
            let candidate = cursor.and_then(|c| {
                pins.iter()
                    .filter(|(ni, _, o, pos)| *o != s_out && *ni != si && pos.distance(c) <= 14.0 * z)
                    .min_by(|a, b| a.3.distance(c).total_cmp(&b.3.distance(c)))
                    .copied()
            });
            // preview line snaps to the candidate pin if hovering one, else follows the cursor
            let end = candidate.map(|(_, _, _, pos)| pos).or(cursor);
            if let Some(e) = end {
                painter.line_segment([src, e], Stroke::new(2.0 * z, Color32::from_rgb(200, 200, 210)));
            }
            // highlight the target dot
            if let Some((_, _, _, pos)) = candidate {
                painter.circle_filled(pos, 5.5 * z, Color32::WHITE);
                painter.circle_stroke(pos, 8.0 * z, Stroke::new(2.0 * z, Color32::WHITE));
            }
            if wire_released {
                if let Some((ti, tp, _, _)) = candidate {
                    let (from, to) = if s_out { ((si, sp), (ti, tp)) } else { ((ti, tp), (si, sp)) };
                    // An input takes exactly one signal (sum via an Adder/Mixer, not two wires):
                    // drop any existing wire into this input, then connect (i.e. replace).
                    self.wires.retain(|w| w.to != to);
                    self.wires.push(Wire { from, to, elbow: true, bend: None });
                }
                self.drag_wire = None;
            }
            ui.ctx().request_repaint(); // keep the preview following the cursor
        }
        if let Some((s, c)) = tab_click {
            self.sel_nodes = vec![s];
            self.sel_wires.clear();
            let d = self.nodes[s].switch.as_ref();
            if let Some(d) = d.filter(|d| !d.panel()) {
                self.set_status(format!(
                    "This switch's case is {}; switch the selector to Panel to pick it here.",
                    d.chooser()
                ));
            } else if d.is_some_and(|d| d.active() as usize != c) {
                self.set_active_case(s, c);
                let name = self.nodes[s].switch.as_ref().map(|d| d.case_name(c)).unwrap_or_default();
                self.set_status(format!("Active case: {name}"));
            }
        } else if let Some(i) = enter {
            self.enter_group(i);
        }
    }
}

/// Add `i` to `sel` if absent, else remove it.
fn toggle(sel: &mut Vec<usize>, i: usize) {
    match sel.iter().position(|&x| x == i) {
        Some(p) => {
            sel.remove(p);
        }
        None => sel.push(i),
    }
}
