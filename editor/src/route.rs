//! 90° wire routes: geometry, rounded drawing, segment dragging and clean-up.
//!
//! A route is a list of coordinates alternating x, y, x, … with an odd count. The wire leaves output
//! pin `a` horizontally to `x0`, runs vertically to `y1`, horizontally to `x2`, … and vertically to
//! `b.y` at the last x, then horizontally into input pin `b`. So it always leaves and enters its
//! pins horizontally and stays orthogonal wherever the pins are; `n` coordinates give `n + 1`
//! corners.

use super::*;

/// World-space length of the jog added next to a pin when its segment is dragged sideways.
const STUB: f32 = 16.0;
/// Corner radius in world units (scaled with the zoom, limited to half of each adjacent segment).
pub(crate) const CORNER_RADIUS: f32 = 8.0;
/// Screen distance (px) within which a press grabs a segment and a dragged segment snaps to a
/// parallel one (so it can be lined up and merged away).
const GRAB_PX: f32 = 6.0;

/// The polyline of a route from `a` to `b` (see the module docs). Empty `coords` = straight wire.
pub(crate) fn ortho_points(a: Pos2, b: Pos2, coords: &[f32]) -> Vec<Pos2> {
    let Some(&last_x) = coords.last() else { return vec![a, b] };
    let mut pts = vec![a];
    let mut y = a.y;
    for (i, &c) in coords.iter().enumerate() {
        if i.is_multiple_of(2) {
            pts.push(Pos2::new(c, y));
        } else {
            y = c;
            pts.push(Pos2::new(coords[i - 1], y));
        }
    }
    pts.push(Pos2::new(last_x, b.y));
    pts.push(b);
    pts
}

/// Drop repeated points and points in the middle of a straight run, so corners are real corners.
fn simplify(pts: &[Pos2]) -> Vec<Pos2> {
    let mut out: Vec<Pos2> = Vec::with_capacity(pts.len());
    for &p in pts {
        if out.last().is_some_and(|q| q.distance(p) < 0.01) {
            continue;
        }
        if let [.., p0, p1] = out[..] {
            let (d0, d1) = (p1 - p0, p - p1);
            if d0.x * d1.y - d0.y * d1.x == 0.0 && d0.dot(d1) > 0.0 {
                out.pop();
            }
        }
        out.push(p);
    }
    out
}

/// `pts` with each corner replaced by a quadratic curve of radius up to `r` (never more than half
/// of either adjacent segment, so neighbouring curves don't overlap).
pub(crate) fn rounded(pts: &[Pos2], r: f32) -> Vec<Pos2> {
    let pts = simplify(pts);
    if pts.len() < 3 || r <= 0.0 {
        return pts;
    }
    const STEPS: usize = 6;
    let mut out = vec![pts[0]];
    for w in pts.windows(3) {
        let (q, p, s) = (w[0], w[1], w[2]);
        let rr = r.min(q.distance(p) * 0.5).min(p.distance(s) * 0.5);
        let p_in = p + (q - p).normalized() * rr;
        let p_out = p + (s - p).normalized() * rr;
        for k in 0..=STEPS {
            let t = k as f32 / STEPS as f32;
            let u = 1.0 - t;
            out.push(
                (p_in.to_vec2() * (u * u) + p.to_vec2() * (2.0 * u * t) + p_out.to_vec2() * (t * t))
                    .to_pos2(),
            );
        }
    }
    out.push(pts[pts.len() - 1]);
    out
}

/// Remove zero-length segments (left by dragging a segment onto a parallel neighbour), keeping at
/// least the one vertical. `ay` / `by` are the pins' heights.
pub(crate) fn normalize(ay: f32, by: f32, coords: &[f32]) -> Vec<f32> {
    // The full alternating sequence y, x, y, …, x, y with the fixed pin heights at both ends:
    // segment E[j+1] has zero length when E[j] == E[j+2].
    let mut e: Vec<f32> = std::iter::once(ay).chain(coords.iter().copied()).chain([by]).collect();
    'again: while e.len() > 3 {
        for j in 0..e.len() - 2 {
            if (e[j] - e[j + 2]).abs() < 0.5 {
                // Keep the pin heights: drop the zero-length segment and the run it splits.
                let k = if j + 2 == e.len() - 1 { j } else { j + 1 };
                e.drain(k..k + 2);
                continue 'again;
            }
        }
        break;
    }
    e[1..e.len() - 1].to_vec()
}

/// An in-progress drag of one segment of a wire's route.
#[derive(Clone, Copy)]
pub(crate) struct RouteDrag {
    pub(crate) wire: usize,
    /// The route coordinate being moved (even = a vertical's x, odd = a horizontal's y).
    pub(crate) coord: usize,
}

impl App {
    /// A wire's pins and route in world coordinates (`coords` empty for a straight wire), or None
    /// for a wire to a missing node.
    pub(crate) fn wire_route(&self, w: &Wire) -> Option<(Pos2, Pos2, Vec<f32>)> {
        let a = self.nodes.get(w.from.0)?.out_pin_pos(w.from.1);
        let b = self.nodes.get(w.to.0)?.in_pin_pos(w.to.1);
        let coords = if !w.elbow {
            Vec::new()
        } else if w.route.is_empty() {
            vec![a.x + w.bend.unwrap_or(0.5) * (b.x - a.x)]
        } else {
            w.route.clone()
        };
        Some((a, b, coords))
    }

    /// A wire's polyline in world coordinates.
    pub(crate) fn wire_points(&self, w: &Wire) -> Option<Vec<Pos2>> {
        self.wire_route(w).map(|(a, b, c)| ortho_points(a, b, &c))
    }

    /// The segment of selected 90° wire `wi` under screen point `p`: its index in the wire's
    /// polyline and whether it is horizontal.
    pub(crate) fn route_segment_at(
        &self,
        wi: usize,
        p: Pos2,
        w2s: &impl Fn(Pos2) -> Pos2,
    ) -> Option<(usize, bool)> {
        let w = self.wires.get(wi).filter(|w| w.elbow)?;
        let pts: Vec<Pos2> = self.wire_points(w)?.into_iter().map(w2s).collect();
        pts.windows(2)
            .enumerate()
            .filter(|(_, s)| s[0].distance(s[1]) > 1.0)
            .map(|(k, s)| (k, dist_point_segment(p, s[0], s[1])))
            .filter(|&(_, d)| d <= GRAB_PX)
            .min_by(|x, y| x.1.total_cmp(&y.1))
            .map(|(k, _)| (k, k.is_multiple_of(2)))
    }

    /// Start dragging segment `seg` of wire `wi`: make its route explicit and, for a segment
    /// attached to a pin, add a short jog next to the pin so the rest of the segment can move.
    pub(crate) fn begin_route_drag(&mut self, wi: usize, seg: usize) -> Option<RouteDrag> {
        let (a, b, mut coords) = self.wire_route(&self.wires[wi])?;
        let n = coords.len();
        let toward = |from: f32, to: f32| (to - from).signum() * STUB.min((to - from).abs() * 0.5);
        let coord = if seg == 0 {
            let s = a.x + toward(a.x, coords[0]);
            coords.splice(0..0, [s, a.y]);
            1
        } else if seg == n + 1 {
            let s = b.x - toward(coords[n - 1], b.x);
            coords.extend([b.y, s]);
            n
        } else {
            seg - 1
        };
        self.wires[wi].route = coords;
        Some(RouteDrag { wire: wi, coord })
    }

    /// Move the dragged segment to world point `c`, snapping onto a parallel neighbour within a
    /// few pixels so the two can merge on release.
    pub(crate) fn drag_route(&mut self, d: RouteDrag, c: Pos2, zoom: f32) {
        let Some((a, b, _)) = self.wire_route(&self.wires[d.wire]) else { return };
        let route = &mut self.wires[d.wire].route;
        let v = if d.coord.is_multiple_of(2) { c.x } else { c.y };
        // Parallel neighbours: two coordinates away, or the pin heights for the outer horizontals.
        let before = match d.coord.checked_sub(2) {
            Some(i) => Some(route[i]),
            None => (d.coord == 1).then_some(a.y),
        };
        let after = match route.get(d.coord + 2) {
            Some(&x) => Some(x),
            None => (!d.coord.is_multiple_of(2)).then_some(b.y),
        };
        let tol = GRAB_PX / zoom;
        route[d.coord] = [before, after].into_iter().flatten().find(|&n| (n - v).abs() <= tol).unwrap_or(v);
    }

    /// Finish a route drag: merge away zero-length segments and, when a single vertical between
    /// the pins is left, store it as a ratio again so it keeps its place when a node moves.
    pub(crate) fn end_route_drag(&mut self, d: RouteDrag) {
        let Some((a, b, _)) = self.wire_route(&self.wires[d.wire]) else { return };
        let w = &mut self.wires[d.wire];
        w.route = normalize(a.y, b.y, &w.route);
        if let [x] = w.route[..] {
            let span = b.x - a.x;
            let t = if span.abs() > 1.0 { (x - a.x) / span } else { 0.5 };
            if (0.0..=1.0).contains(&t) {
                w.bend = Some(t);
                w.route.clear();
            }
        }
    }

    /// Move the explicit routes of wires whose both ends are in `moved` along with them.
    pub(crate) fn translate_routes(&mut self, moved: &[usize], d: Vec2) {
        for w in &mut self.wires {
            if moved.contains(&w.from.0) && moved.contains(&w.to.0) {
                translate_route(&mut w.route, d);
            }
        }
    }
}

/// Shift a route's coordinates by `d`.
pub(crate) fn translate_route(route: &mut [f32], d: Vec2) {
    for (i, c) in route.iter_mut().enumerate() {
        *c += if i.is_multiple_of(2) { d.x } else { d.y };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_vertical_is_the_classic_elbow() {
        let (a, b) = (Pos2::new(0.0, 0.0), Pos2::new(100.0, 50.0));
        let pts = ortho_points(a, b, &[40.0]);
        assert_eq!(pts, [a, Pos2::new(40.0, 0.0), Pos2::new(40.0, 50.0), b]);
    }

    #[test]
    fn three_coords_give_four_corners() {
        let (a, b) = (Pos2::new(0.0, 0.0), Pos2::new(100.0, 50.0));
        let pts = ortho_points(a, b, &[20.0, 80.0, 60.0]);
        assert_eq!(
            pts,
            [a, Pos2::new(20.0, 0.0), Pos2::new(20.0, 80.0), Pos2::new(60.0, 80.0), Pos2::new(60.0, 50.0), b]
        );
        assert!(pts.windows(2).all(|s| s[0].x == s[1].x || s[0].y == s[1].y), "orthogonal");
    }

    #[test]
    fn normalize_merges_zero_length_segments() {
        // A jog dragged back onto the pin height collapses to the plain elbow.
        assert_eq!(normalize(0.0, 50.0, &[16.0, 0.0, 40.0]), [40.0]);
        // ... and at the input end.
        assert_eq!(normalize(0.0, 50.0, &[40.0, 50.0, 84.0]), [40.0]);
        // A middle horizontal lined up with its neighbour merges two verticals into one.
        assert_eq!(normalize(0.0, 50.0, &[20.0, 80.0, 20.0]), [20.0]);
        // Real corners are kept, and the last vertical always survives.
        assert_eq!(normalize(0.0, 50.0, &[20.0, 80.0, 60.0]), [20.0, 80.0, 60.0]);
        assert_eq!(normalize(10.0, 10.0, &[40.0]), [40.0]);
    }

    #[test]
    fn rounded_corners_stay_within_the_segments() {
        let pts = [Pos2::new(0.0, 0.0), Pos2::new(10.0, 0.0), Pos2::new(10.0, 100.0), Pos2::new(50.0, 100.0)];
        let r = rounded(&pts, 8.0);
        assert_eq!(r.first(), pts.first());
        assert_eq!(r.last(), pts.last());
        // The first corner's radius is limited to half the 10-unit lead-in.
        assert!(r.iter().all(|p| p.x >= 0.0 && p.x <= 50.0 && p.y >= 0.0 && p.y <= 100.0));
        assert!(r.contains(&Pos2::new(5.0, 0.0)));
        // Collinear and repeated points aren't corners.
        let flat = rounded(&[Pos2::ZERO, Pos2::new(5.0, 0.0), Pos2::new(5.0, 0.0), Pos2::new(9.0, 0.0)], 8.0);
        assert_eq!(flat, [Pos2::ZERO, Pos2::new(9.0, 0.0)]);
    }

    #[test]
    fn dragging_a_pin_segment_adds_a_jog() {
        let mut app = App::new_demo(); // In -> EQ -> Out
        let wi = 0;
        app.wires[wi].elbow = true;
        let (a, b, _) = app.wire_route(&app.wires[wi]).unwrap();
        let d = app.begin_route_drag(wi, 0).unwrap();
        assert_eq!(app.wires[wi].route.len(), 3);
        app.drag_route(d, Pos2::new(0.0, a.y + 100.0), 1.0);
        let pts = app.wire_points(&app.wires[wi]).unwrap();
        assert_eq!(pts.len(), 6, "four corners");
        assert_eq!((pts[0], pts[5]), (a, b));
        // Dragging it back merges the jog away and restores the ratio form.
        app.drag_route(d, Pos2::new(0.0, a.y + 2.0), 1.0);
        app.end_route_drag(d);
        assert!(app.wires[wi].route.is_empty());
        assert!(app.wires[wi].bend.is_some());
    }

    #[test]
    fn moving_both_ends_moves_the_route() {
        let mut app = App::new_demo();
        app.wires[0].elbow = true;
        app.wires[0].route = vec![10.0, 20.0, 30.0];
        let (from, to) = (app.wires[0].from.0, app.wires[0].to.0);
        app.translate_routes(&[from, to], Vec2::new(5.0, 7.0));
        assert_eq!(app.wires[0].route, [15.0, 27.0, 35.0]);
        app.translate_routes(&[from], Vec2::new(5.0, 7.0));
        assert_eq!(app.wires[0].route, [15.0, 27.0, 35.0], "one end moving leaves it");
    }
}
