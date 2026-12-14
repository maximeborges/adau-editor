//! Sub-diagrams: a container node (`Kind::Group`) holds a nested diagram — the nodes whose `parent`
//! is its id — and that diagram's port nodes (`Kind::PortIn` / `Kind::PortOut`) are the container's
//! pins: input pin `k` is the `k`-th smallest distinct port slot (likewise outputs). Several port
//! nodes may share a slot (one per case of a multi-case container), so a slot is the port's
//! identity and the container's pin list is shared by all its cases.
//!
//! Containers and ports emit no code: [`App::flat_wires`] follows every wire into a code-emitting
//! input back through ports and containers to the code-emitting output driving it, and `build_ic`
//! compiles that flat netlist. Nodes keep their place in the one global node list wherever they
//! live, so the compile order (= netlist order) doesn't depend on how the diagram is grouped.

use super::*;
use std::collections::{BTreeMap, HashMap, HashSet};

/// Clear parent links that don't name an existing container (or form a cycle), so every node has a
/// well-formed ancestry. Run after loading or pasting documents.
pub(crate) fn sanitize_hierarchy(nodes: &mut [Node]) {
    let groups: HashMap<u32, usize> = nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| matches!(n.kind, Kind::Group))
        .map(|(i, n)| (n.id, i))
        .collect();
    for n in nodes.iter_mut() {
        if n.parent.is_some_and(|p| p == n.id || !groups.contains_key(&p)) {
            n.parent = None;
        }
    }
    for i in 0..nodes.len() {
        let mut cur = nodes[i].parent;
        let mut steps = 0;
        while let Some(p) = cur {
            steps += 1;
            if steps > nodes.len() {
                nodes[i].parent = None; // a cycle: cut it here
                break;
            }
            cur = nodes[groups[&p]].parent;
        }
    }
    // Cases exist only in switches (and only as many as the switch has).
    let cases: HashMap<u32, u16> = nodes
        .iter()
        .filter(|n| matches!(n.kind, Kind::Group))
        .map(|n| (n.id, n.switch.as_ref().map_or(1, |d| d.cases.len() as u16)))
        .collect();
    for n in nodes.iter_mut() {
        let max = n.parent.and_then(|p| cases.get(&p).copied()).unwrap_or(1);
        if n.case >= max {
            n.case = 0;
        }
    }
}

impl App {
    /// Id of the container whose diagram the canvas shows (`None` = the top-level diagram).
    pub(crate) fn scope_parent(&self) -> Option<u32> {
        self.scope.last().map(|s| s.0)
    }

    /// The case of that container being shown.
    pub(crate) fn scope_case(&self) -> u16 {
        self.scope.last().map_or(0, |s| s.1)
    }

    /// Whether node `i` lives in the diagram the canvas shows.
    pub(crate) fn in_scope(&self, i: usize) -> bool {
        self.nodes.get(i).is_some_and(|n| {
            n.parent == self.scope_parent() && (n.parent.is_none() || n.case == self.scope_case())
        })
    }

    pub(crate) fn node_index(&self, id: u32) -> Option<usize> {
        self.nodes.iter().position(|n| n.id == id)
    }

    /// Drop scope levels whose container no longer exists (after undo, delete, load).
    pub(crate) fn fix_scope(&mut self) {
        let keep = self
            .scope
            .iter()
            .position(|&(id, _)| {
                !self.node_index(id).is_some_and(|i| matches!(self.nodes[i].kind, Kind::Group))
            })
            .unwrap_or(self.scope.len());
        if keep < self.scope.len() {
            self.scope.truncate(keep);
            self.needs_fit = true;
        }
    }

    /// The slot for a new input (or output) port in `parent`'s diagram: one past the highest in use.
    pub(crate) fn next_port_slot(&self, parent: Option<u32>, input: bool) -> u16 {
        self.nodes
            .iter()
            .filter(|n| n.parent == parent)
            .filter_map(|n| match n.kind {
                Kind::PortIn { slot } if input => Some(slot + 1),
                Kind::PortOut { slot } if !input => Some(slot + 1),
                _ => None,
            })
            .max()
            .unwrap_or(0)
    }

    /// Node `i` and everything nested in it (when it's a container), `i` first.
    pub(crate) fn with_descendants(&self, i: usize) -> Vec<usize> {
        let mut out = vec![i];
        let mut k = 0;
        while k < out.len() {
            let n = &self.nodes[out[k]];
            if matches!(n.kind, Kind::Group) {
                let id = n.id;
                out.extend(
                    self.nodes.iter().enumerate().filter(|(_, c)| c.parent == Some(id)).map(|(j, _)| j),
                );
            }
            k += 1;
        }
        out
    }

    /// Recompute every container's pins from its ports. When a container's port set changed since
    /// the last call, the wires on its pins move with their port (a wire to a removed port is dropped).
    pub(crate) fn refresh_groups(&mut self) {
        type Ports = (BTreeMap<u16, String>, BTreeMap<u16, String>);
        self.sync_switch_ports();
        let mut ports: HashMap<u32, Ports> = HashMap::new();
        for n in &self.nodes {
            let Some(p) = n.parent else { continue };
            let side = match n.kind {
                Kind::PortIn { slot } => Some((true, slot)),
                Kind::PortOut { slot } => Some((false, slot)),
                _ => None,
            };
            if let Some((input, slot)) = side {
                let e = ports.entry(p).or_default();
                let map = if input { &mut e.0 } else { &mut e.1 };
                map.entry(slot).or_insert_with(|| n.title());
            }
        }
        for i in 0..self.nodes.len() {
            if !matches!(self.nodes[i].kind, Kind::Group) {
                continue;
            }
            let (ins, outs) = ports.remove(&self.nodes[i].id).unwrap_or_default();
            let slots = (ins.keys().copied().collect::<Vec<_>>(), outs.keys().copied().collect::<Vec<_>>());
            // A switch's selector pin sits before its port pins.
            let off = self.nodes[i].switch.as_ref().map_or(0, |d| d.in_offset());
            if let Some(old) = self.nodes[i].port_slots.as_ref().filter(|old| **old != slots) {
                let moved = |old: &[u16], new: &[u16], p: usize| -> Option<usize> {
                    old.get(p).and_then(|s| new.iter().position(|n| n == s))
                };
                let old = old.clone();
                self.wires.retain_mut(|w| {
                    if w.to.0 == i && w.to.1 >= off {
                        let Some(p) = moved(&old.0, &slots.0, w.to.1 - off) else { return false };
                        w.to.1 = p + off;
                    }
                    if w.from.0 == i {
                        let Some(p) = moved(&old.1, &slots.1, w.from.1) else { return false };
                        w.from.1 = p;
                    }
                    true
                });
            }
            let n = &mut self.nodes[i];
            n.ins = off + slots.0.len();
            n.outs = slots.1.len();
            n.port_labels = (ins.into_values().collect(), outs.into_values().collect());
            n.port_slots = Some(slots);
        }
        let nodes = &self.nodes;
        self.wires.retain(|w| {
            w.from.0 < nodes.len()
                && w.to.0 < nodes.len()
                && w.from.1 < nodes[w.from.0].outs
                && w.to.1 < nodes[w.to.0].ins
        });
    }

    /// The node indices of a container's port nodes for `slot` (input ports when `input`).
    fn ports_of(&self, group: usize, input: bool, slot: u16) -> impl Iterator<Item = usize> + '_ {
        let id = self.nodes[group].id;
        self.nodes.iter().enumerate().filter_map(move |(j, n)| {
            let is = match n.kind {
                Kind::PortIn { slot: s } => input && s == slot,
                Kind::PortOut { slot: s } => !input && s == slot,
                _ => false,
            };
            (is && n.parent == Some(id)).then_some(j)
        })
    }

    /// The code-emitting output that drives output pin `from`, followed back through containers and
    /// ports (`None` if nothing does, e.g. an unconnected port).
    pub(crate) fn real_source(&self, from: PinAddr, seen: &mut HashSet<PinAddr>) -> Option<PinAddr> {
        if !seen.insert(from) {
            return None;
        }
        let n = self.nodes.get(from.0)?;
        let driver = |at: PinAddr| self.wires.iter().find(|w| w.to == at).map(|w| w.from);
        match n.kind {
            _ if n.kind.is_real() => Some(from),
            // A switch's outputs are its muxes' outputs.
            Kind::Group if n.switch.is_some() => (from.1 < n.outs).then_some(from),
            Kind::Group => {
                let slot = *n.port_slots.as_ref()?.1.get(from.1)?;
                let ports: Vec<usize> = self.ports_of(from.0, false, slot).collect();
                ports.into_iter().find_map(|p| driver((p, 0)).and_then(|d| self.real_source(d, seen)))
            }
            Kind::PortIn { slot } => {
                let g = self.node_index(n.parent?)?;
                let off = self.nodes[g].switch.as_ref().map_or(0, |d| d.in_offset());
                let pin = self.nodes[g].port_slots.as_ref()?.0.iter().position(|&s| s == slot)? + off;
                self.real_source(driver((g, pin))?, seen)
            }
            _ => None,
        }
    }

    /// The whole hierarchy's connections between code-emitting pins, as (output, input) pairs: one
    /// per wire into a code-emitting input, in wire order, traced back to its real driver. For a
    /// diagram without containers this is exactly the wire list.
    ///
    /// Switch / Case containers add their muxes' inputs (see [`App::switch_flat_wires`]), as
    /// pins of the switch node beyond its canvas pins.
    pub(crate) fn flat_wires(&self) -> Vec<(PinAddr, PinAddr)> {
        let source = |p: PinAddr| self.real_source(p, &mut HashSet::new());
        let mut out: Vec<(PinAddr, PinAddr)> = self
            .wires
            .iter()
            .filter(|w| self.nodes.get(w.to.0).is_some_and(|n| n.kind.is_real()))
            .filter_map(|w| Some((source(w.from)?, w.to)))
            .collect();
        for s in (0..self.nodes.len()).filter(|&i| self.is_switch(i)) {
            out.extend(self.switch_flat_wires(s, &source));
        }
        out
    }

    /// Engine cell id of each node (`None` for containers and ports, which emit no code, and for
    /// switches, whose cells [`App::cell_owners`] lists). Matches the ids `build_ic` hands out, in
    /// [`App::emission_order`].
    pub(crate) fn engine_ids(&self) -> Vec<Option<u32>> {
        let mut ids = vec![None; self.nodes.len()];
        for (cell, &i) in self.cell_owners().iter().enumerate() {
            if self.nodes.get(i).is_some_and(|n| n.kind.is_real()) {
                ids[i] = Some(cell as u32);
            }
        }
        ids
    }

    /// The node index of engine cell `id` (a switch for its muxes), whichever compiler built it
    /// (see [`App::compiled_cell_owners`]).
    pub(crate) fn node_of_cell(&self, id: u32) -> Option<usize> {
        self.compiled_cell_owners().get(id as usize).copied().filter(|&i| i < self.nodes.len())
    }

    /// The node owning each cell id of the compiled program: [`App::cell_owners`], plus, in
    /// Compatible mode, the extra SigmaStudio cells native blocks are lowered to
    /// (`sigma100::native::lower`). The first reference cell keeps the native node's id; the others
    /// take fresh ids after every `build_ic` id (which are `0..cell_owners().len()`), in emission
    /// order, so they are appended here in the same order.
    pub(crate) fn compiled_cell_owners(&self) -> Vec<usize> {
        let mut owners = self.cell_owners();
        if self.compiler != CompilerMode::Compatible {
            return owners;
        }
        let mut seen = std::collections::HashSet::new();
        let mut extra = Vec::new();
        for &i in &owners {
            let Some(b) = self.nodes.get(i).and_then(|n| n.native.as_ref()) else { continue };
            if seen.insert(i) {
                let n = b.generator().reference().ic.cells.len().saturating_sub(1);
                extra.extend(std::iter::repeat_n(i, n));
            }
        }
        owners.extend(extra);
        owners
    }

    /// Show the diagram holding node `i` (e.g. to point at a compile error inside a sub-diagram).
    pub(crate) fn reveal_node(&mut self, i: usize) {
        let mut path = Vec::new();
        let mut cur = self.nodes.get(i).map(|n| (n.parent, n.case));
        while let Some((Some(p), case)) = cur {
            path.push((p, case));
            cur = self.node_index(p).map(|g| (self.nodes[g].parent, self.nodes[g].case));
        }
        path.reverse();
        if path != self.scope {
            self.scope = path;
            self.needs_fit = true;
        }
    }

    /// Open container `i`'s diagram on the canvas.
    pub(crate) fn enter_group(&mut self, i: usize) {
        if !matches!(self.nodes.get(i).map(|n| &n.kind), Some(Kind::Group)) {
            return;
        }
        self.reveal_node(i);
        // A switch opens on its active case.
        let case = self.nodes[i].switch.as_ref().map_or(0, |d| d.active());
        self.scope.push((self.nodes[i].id, case));
        self.sel_nodes.clear();
        self.sel_wires.clear();
        self.drag_wire = None;
        self.marquee = None;
        self.needs_fit = true;
    }

    /// Go up `levels` diagrams (selecting the container that was left).
    pub(crate) fn leave_group(&mut self, levels: usize) {
        let mut left = None;
        for _ in 0..levels.min(self.scope.len()) {
            left = self.scope.pop();
        }
        if let Some((id, _)) = left {
            self.sel_nodes = self.node_index(id).into_iter().collect();
            self.sel_wires.clear();
            self.drag_wire = None;
            self.marquee = None;
            self.needs_fit = true;
        }
    }

    /// Remove the nodes in `del` (indices) and every wire touching them, re-indexing the rest.
    pub(crate) fn remove_nodes(&mut self, del: &HashSet<usize>) {
        let mut remap = vec![None; self.nodes.len()];
        let mut ni = 0;
        for (old, slot) in remap.iter_mut().enumerate() {
            if !del.contains(&old) {
                *slot = Some(ni);
                ni += 1;
            }
        }
        let old_wires = std::mem::take(&mut self.wires);
        for w in old_wires {
            if let (Some(f), Some(t)) = (remap[w.from.0], remap[w.to.0]) {
                self.wires.push(Wire { from: (f, w.from.1), to: (t, w.to.1), ..w });
            }
        }
        let mut i = 0;
        self.nodes.retain(|_| {
            let keep = !del.contains(&i);
            i += 1;
            keep
        });
        self.sel_nodes = self.sel_nodes.iter().filter_map(|&i| remap.get(i).copied().flatten()).collect();
        self.sel_wires.clear();
        self.drag_wire = None;
    }

    /// Wrap the selected nodes of the current diagram in a new sub-diagram. Every wire crossing the
    /// selection's boundary is split at a new port; each outside signal gets one port however many
    /// nodes inside it feeds (likewise outputs). The compile is unchanged. Returns the container.
    pub(crate) fn group_selection(&mut self) -> Option<usize> {
        let sel: Vec<usize> = self.sel_nodes.iter().copied().filter(|&i| self.in_scope(i)).collect();
        if sel.is_empty() {
            self.set_status("Select the nodes to group first.");
            return None;
        }
        let inside: HashSet<usize> = sel.iter().copied().collect();
        let bb = sel.iter().map(|&i| self.nodes[i].rect()).reduce(|a, b| a.union(b)).unwrap_or(Rect::NOTHING);
        let n_groups = self.nodes.iter().filter(|n| matches!(n.kind, Kind::Group)).count();
        self.add_node_at(Kind::Group, bb.center());
        let g = self.nodes.len() - 1;
        let gid = self.nodes[g].id;
        self.nodes[g].label = format!("Group {}", n_groups + 1);
        for &i in &sel {
            self.nodes[i].parent = Some(gid);
            self.nodes[i].case = 0;
        }
        // A port node inside the new container, placed beside the grouped nodes.
        let add_port = |app: &mut App, input: bool, y: f32| -> usize {
            let kind = if input { Kind::PortIn { slot: 0 } } else { Kind::PortOut { slot: 0 } };
            let x = if input { bb.left() - 200.0 } else { bb.right() + 80.0 };
            app.scope.push((gid, 0));
            app.add_node_at(kind, Pos2::new(x, y - 34.0));
            app.scope.pop();
            app.nodes.len() - 1
        };
        // Split crossing wires. The half ending on a code-emitting input stays at the wire's index
        // so the flattened netlist keeps its order; the other half is added once per signal.
        let mut in_ports: HashMap<PinAddr, usize> = HashMap::new();
        let mut out_ports: HashMap<PinAddr, usize> = HashMap::new();
        let mut extra = Vec::new();
        for wi in 0..self.wires.len() {
            let (from, to) = (self.wires[wi].from, self.wires[wi].to);
            match (inside.contains(&from.0), inside.contains(&to.0)) {
                (false, true) => {
                    let port = match in_ports.get(&from) {
                        Some(&p) => p,
                        None => {
                            let y = self.nodes[to.0].in_pin_pos(to.1).y;
                            let p = add_port(self, true, y);
                            in_ports.insert(from, p);
                            extra.push((from, (g, in_ports.len() - 1)));
                            p
                        }
                    };
                    self.wires[wi].from = (port, 0);
                }
                (true, false) => {
                    let k = match out_ports.get(&from) {
                        Some(&p) => p,
                        None => {
                            let y = self.nodes[from.0].out_pin_pos(from.1).y;
                            let p = add_port(self, false, y);
                            out_ports.insert(from, p);
                            extra.push((from, (p, 0)));
                            p
                        }
                    };
                    let pin = self.port_pin(g, k);
                    self.wires[wi].from = (g, pin);
                }
                _ => {}
            }
        }
        // Container pins come from its ports: lay them out before wiring the container.
        self.refresh_groups();
        for (from, to) in extra {
            self.wires.push(Wire { from, to, elbow: true, bend: None, route: Vec::new() });
        }
        self.sel_nodes = vec![g];
        self.sel_wires.clear();
        let size = self.nodes[g].size();
        self.nodes[g].pos = bb.center() - size / 2.0;
        self.compile();
        self.set_status(format!(
            "Grouped {} node(s) into a sub-diagram (double-click it to open).",
            sel.len()
        ));
        Some(g)
    }

    /// Output pin of container `g` for its port node `port` (its position among the new output ports;
    /// the ports are created in slot order, so it's the count of output ports before it).
    fn port_pin(&self, g: usize, port: usize) -> usize {
        let gid = self.nodes[g].id;
        self.nodes[..port]
            .iter()
            .filter(|n| n.parent == Some(gid) && matches!(n.kind, Kind::PortOut { .. }))
            .count()
    }

    /// Dissolve the selected containers of the current diagram: their nodes move up into it and the
    /// wires through their ports are joined again. The compile is unchanged.
    pub(crate) fn ungroup_selection(&mut self) {
        let groups: Vec<usize> = self
            .sel_nodes
            .iter()
            .copied()
            .filter(|&i| self.in_scope(i) && matches!(self.nodes[i].kind, Kind::Group))
            .collect();
        if groups.iter().any(|&g| self.is_switch(g)) {
            self.set_status(
                "A Switch / Case can't be ungrouped (its cases would land on top of each other).",
            );
            return;
        }
        if groups.is_empty() {
            self.set_status("Select a sub-diagram to ungroup.");
            return;
        }
        let mut del = HashSet::new();
        let mut moved = Vec::new();
        for &g in &groups {
            let gid = self.nodes[g].id;
            let (parent, case) = (self.nodes[g].parent, self.nodes[g].case);
            let slots = self.nodes[g].port_slots.clone().unwrap_or_default();
            let driver = |app: &App, at: PinAddr| app.wires.iter().find(|w| w.to == at).map(|w| w.from);
            // Inside wires leaving an input port now start at that port's outside driver.
            for (k, &slot) in slots.0.iter().enumerate() {
                let outer = driver(self, (g, k));
                for p in self.ports_of(g, true, slot).collect::<Vec<_>>() {
                    del.insert(p);
                    for w in self.wires.iter_mut().filter(|w| w.from == (p, 0)) {
                        w.from = outer.unwrap_or((usize::MAX, 0));
                    }
                }
            }
            // Outside wires leaving an output pin now start at the port's inside driver.
            for (k, &slot) in slots.1.iter().enumerate() {
                let ports: Vec<usize> = self.ports_of(g, false, slot).collect();
                let inner = ports.iter().find_map(|&p| driver(self, (p, 0)));
                del.extend(ports);
                for w in self.wires.iter_mut().filter(|w| w.from == (g, k)) {
                    w.from = inner.unwrap_or((usize::MAX, 0));
                }
            }
            del.insert(g);
            for (j, n) in self.nodes.iter_mut().enumerate() {
                if n.parent == Some(gid) && !del.contains(&j) {
                    n.parent = parent;
                    n.case = case;
                    moved.push(n.id);
                }
            }
        }
        // Wires left dangling (an unconnected port) are dropped with the removed nodes.
        let n = self.nodes.len();
        self.wires.retain(|w| w.from.0 < n);
        self.remove_nodes(&del);
        self.refresh_groups();
        self.sel_nodes =
            self.nodes.iter().enumerate().filter(|(_, n)| moved.contains(&n.id)).map(|(i, _)| i).collect();
        self.compile();
        self.set_status(format!("Ungrouped {} sub-diagram(s).", groups.len()));
    }

    /// The breadcrumb bar over the canvas while a sub-diagram is open: Top › Group 1 › …, each crumb
    /// leading back up, plus a Back button (Esc).
    pub(crate) fn breadcrumb_bar(&mut self, ui: &mut egui::Ui) {
        if self.scope.is_empty() {
            return;
        }
        let mut up = None;
        let (mut show, mut activate) = (None, None);
        egui::Panel::top("breadcrumbs").show(ui, |ui| {
            ui.horizontal(|ui| {
                if ui.button("⬅ Back").on_hover_text("Leave this sub-diagram (Esc)").clicked() {
                    up = Some(1);
                }
                ui.separator();
                let depth = self.scope.len();
                if ui.link("Top level").clicked() {
                    up = Some(depth);
                }
                for (k, &(id, case)) in self.scope.iter().enumerate() {
                    ui.label("›");
                    let i = self.node_index(id);
                    let mut name = i.map(|i| self.nodes[i].title()).unwrap_or_default();
                    // The open switch's case is shown by the case selector next to the crumbs; an
                    // enclosing switch's isn't, so its crumb names the case.
                    if let Some(d) = i.and_then(|i| self.nodes[i].switch.as_ref()).filter(|_| k + 1 < depth) {
                        name = format!("{name} [{}]", d.case_name(case as usize));
                    }
                    if k + 1 == depth {
                        ui.strong(name);
                    } else if ui.link(name).clicked() {
                        up = Some(depth - k - 1);
                    }
                }
                // Inside a switch: step through its cases.
                if let Some((s, d)) = self
                    .scope
                    .last()
                    .and_then(|&(id, _)| self.switch_by_id(id))
                    .and_then(|s| self.nodes[s].switch.clone().map(|d| (s, d)))
                {
                    let shown = self.scope_case() as usize;
                    let n = d.cases.len();
                    ui.separator();
                    if ui.small_button("◀").on_hover_text("Previous case").clicked() {
                        show = Some((shown + n - 1) % n);
                    }
                    egui::ComboBox::from_id_salt("bc_case").selected_text(d.case_name(shown)).show_ui(
                        ui,
                        |ui| {
                            for c in 0..n {
                                let tag =
                                    if d.panel() && c == d.active() as usize { " (active)" } else { "" };
                                if ui
                                    .selectable_label(c == shown, format!("{}{tag}", d.case_name(c)))
                                    .clicked()
                                {
                                    show = Some(c);
                                }
                            }
                        },
                    );
                    if ui.small_button("▶").on_hover_text("Next case").clicked() {
                        show = Some((shown + 1) % n);
                    }
                    if !d.panel() {
                        ui.weak(format!("case {}", d.chooser()));
                    } else if shown == d.active() as usize {
                        ui.weak("active");
                    } else if ui
                        .button("Make active")
                        .on_hover_text("Pass this case to the outputs")
                        .clicked()
                    {
                        activate = Some((s, shown));
                    }
                }
            });
        });
        if show.is_some() || activate.is_some() {
            ui.ctx().request_repaint(); // the canvas below was drawn for the old case
        }
        if let Some(c) = show {
            self.show_case(c);
        }
        if let Some((s, c)) = activate {
            self.set_active_case(s, c);
        }
        let esc = !ui.ctx().egui_wants_keyboard_input()
            && self.drag_wire.is_none()
            && ui.input(|i| i.key_pressed(egui::Key::Escape));
        if let Some(n) = up.or(esc.then_some(1)) {
            self.leave_group(n);
        }
    }

    /// Properties of a container: its name and ports (renamed / reordered from here).
    pub(crate) fn group_properties(&mut self, ui: &mut egui::Ui, i: usize) {
        ui.horizontal(|ui| {
            ui.label("Name");
            ui.text_edit_singleline(&mut self.nodes[i].label);
        });
        if ui.button("Open sub-diagram").on_hover_text("Or double-click it on the canvas").clicked() {
            self.enter_group(i);
            return;
        }
        let Some(slots) = self.nodes[i].port_slots.clone() else { return };
        let mut swap = None;
        let mut add = None;
        let mut remove = None;
        for (input, list) in [(true, &slots.0), (false, &slots.1)] {
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(if input { "Inputs" } else { "Outputs" });
                let (text, tip) = if input {
                    ("+ Add input", "Add an input pin (a Port In inside the diagram)")
                } else {
                    ("+ Add output", "Add an output pin (a Port Out inside the diagram)")
                };
                if ui.small_button(text).on_hover_text(tip).clicked() {
                    add = Some(input);
                }
            });
            for (k, &slot) in list.iter().enumerate() {
                let ports: Vec<usize> = self.ports_of(i, input, slot).collect();
                ui.horizontal(|ui| {
                    ui.label(format!("{}", k + 1));
                    let mut name = ports.first().map(|&p| self.nodes[p].label.clone()).unwrap_or_default();
                    let hint = ports.first().map(|&p| self.nodes[p].title()).unwrap_or_default();
                    if ui
                        .add(egui::TextEdit::singleline(&mut name).hint_text(hint).desired_width(120.0))
                        .changed()
                    {
                        for &p in &ports {
                            self.nodes[p].label = name.clone();
                        }
                    }
                    if ui.add_enabled(k > 0, egui::Button::new("⬆")).on_hover_text("Move up").clicked() {
                        swap = Some((input, k - 1, k));
                    }
                    if ui
                        .add_enabled(k + 1 < list.len(), egui::Button::new("⬇"))
                        .on_hover_text("Move down")
                        .clicked()
                    {
                        swap = Some((input, k, k + 1));
                    }
                    let tip = if input {
                        "Remove this input, in every case (its wires go with it)"
                    } else {
                        "Remove this output, in every case (its wires go with it)"
                    };
                    if ui.small_button("×").on_hover_text(tip).clicked() {
                        remove = Some((input, k));
                    }
                });
            }
        }
        if let Some((input, a, b)) = swap {
            self.swap_ports(i, input, a, b);
        }
        if let Some(input) = add {
            self.add_port(i, input);
        }
        if let Some((input, k)) = remove {
            self.remove_port(i, input, k);
        }
    }

    /// Remove container `g`'s `k`-th input (or output) pin: its port node in every case and the
    /// wires on both sides. The remaining pins keep their wires. The container keeps the selection.
    pub(crate) fn remove_port(&mut self, g: usize, input: bool, k: usize) {
        let Some(slots) = self.nodes[g].port_slots.as_ref() else { return };
        let Some(&slot) = (if input { &slots.0 } else { &slots.1 }).get(k) else { return };
        let gid = self.nodes[g].id;
        let del: HashSet<usize> = self.ports_of(g, input, slot).collect();
        self.remove_nodes(&del);
        // The container's pins follow the remaining ports; the wires on the removed pin go.
        self.refresh_groups();
        self.sel_nodes = self.node_index(gid).into_iter().collect();
        self.sel_wires.clear();
        self.compile();
    }

    /// Add a port to container `g`'s diagram, below the last port on its side (in a switch, the
    /// port appears in every case). The container keeps the selection.
    pub(crate) fn add_port(&mut self, g: usize, input: bool) {
        let gid = self.nodes[g].id;
        let side: Vec<Pos2> = self
            .nodes
            .iter()
            .filter(|n| n.parent == Some(gid) && n.case == 0)
            .filter(|n| {
                if input {
                    matches!(n.kind, Kind::PortIn { .. })
                } else {
                    matches!(n.kind, Kind::PortOut { .. })
                }
            })
            .map(|n| n.pos)
            .collect();
        let pos = match side.iter().copied().reduce(|a, b| if b.y > a.y { b } else { a }) {
            Some(last) => last + egui::vec2(0.0, 80.0),
            None => Pos2::new(if input { 0.0 } else { 420.0 }, 0.0),
        };
        let kind = if input { Kind::PortIn { slot: 0 } } else { Kind::PortOut { slot: 0 } };
        self.scope.push((gid, 0));
        self.add_node_at(kind, pos);
        self.scope.pop();
        self.refresh_groups();
        self.sel_nodes = vec![g];
        self.sel_wires.clear();
        self.compile();
    }

    /// Swap container `g`'s pins `a` and `b` on one side: their ports trade slots and the outside
    /// wires follow their port.
    pub(crate) fn swap_ports(&mut self, g: usize, input: bool, a: usize, b: usize) {
        let Some(slots) = self.nodes[g].port_slots.clone() else { return };
        let list = if input { &slots.0 } else { &slots.1 };
        let (Some(&sa), Some(&sb)) = (list.get(a), list.get(b)) else { return };
        let (pa, pb): (Vec<usize>, Vec<usize>) =
            (self.ports_of(g, input, sa).collect(), self.ports_of(g, input, sb).collect());
        for (ports, slot) in [(pa, sb), (pb, sa)] {
            for p in ports {
                if let Kind::PortIn { slot: s } | Kind::PortOut { slot: s } = &mut self.nodes[p].kind {
                    *s = slot;
                }
            }
        }
        let off = if input { self.nodes[g].switch.as_ref().map_or(0, |d| d.in_offset()) } else { 0 };
        let (a, b) = (a + off, b + off);
        for w in &mut self.wires {
            let end = if input { &mut w.to } else { &mut w.from };
            if end.0 == g && (end.1 == a || end.1 == b) {
                end.1 = a + b - end.1;
            }
        }
        self.refresh_groups();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_app(tag: &str) -> (App, std::path::PathBuf) {
        let cfg = std::env::temp_dir().join(format!("adau-editor-test-group-{tag}-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &cfg);
        (App::new(), cfg)
    }

    /// In → Gain → EQ → Out, plus a second EQ fed by the gain (a fan-out that crosses the boundary).
    fn chain(app: &mut App) {
        app.add_node_at(Kind::In { mode: InMode::I2s }, Pos2::new(0.0, 0.0));
        app.add_node_at(Kind::Cell("Gain1940AlgNS".into()), Pos2::new(200.0, 0.0));
        app.add_node_at(Kind::Cell("EQ1940Single".into()), Pos2::new(400.0, 0.0));
        app.add_node_at(Kind::Cell("EQ1940Single".into()), Pos2::new(400.0, 150.0));
        app.add_node_at(Kind::Out { digout: 8 }, Pos2::new(600.0, 0.0));
        app.add_node_at(Kind::Out { digout: 9 }, Pos2::new(600.0, 150.0));
        app.nodes[2].params = vec![0.9, -1.8, 1.79, 0.81, -0.8];
        for (from, to) in
            [((0, 0), (1, 0)), ((1, 0), (2, 0)), ((2, 0), (4, 0)), ((1, 0), (3, 0)), ((3, 0), (5, 0))]
        {
            app.wires.push(Wire { from, to, elbow: true, bend: None, route: Vec::new() });
        }
    }

    fn program(app: &App) -> compile::CompiledProgram {
        compile::compile_ic(&app.build_ic()).expect("compiles")
    }

    #[test]
    fn grouping_and_ungrouping_keep_the_program() {
        let (mut app, cfg) = test_app("roundtrip");
        chain(&mut app);
        let flat = program(&app);
        // Group the gain + first EQ: one input port (In), two output ports (to Out and to EQ 2).
        app.sel_nodes = vec![1, 2];
        app.group_selection();
        let g = app.nodes.iter().position(|n| matches!(n.kind, Kind::Group)).unwrap();
        assert_eq!((app.nodes[g].ins, app.nodes[g].outs), (1, 2));
        let grouped = program(&app);
        assert_eq!(grouped.program, flat.program);
        assert_eq!(grouped.spi_map, flat.spi_map);
        assert_eq!(grouped.params, flat.params);
        // Nest: group the container with the second EQ.
        let eq2 = 3;
        app.sel_nodes = vec![g, eq2];
        app.group_selection();
        assert_eq!(program(&app).program, flat.program, "nested");
        // Save / load keeps it.
        let bytes = app.to_doc().to_bytes();
        app.restore_snapshot(&bytes);
        assert_eq!(program(&app).program, flat.program, "reloaded");
        // Ungroup both levels.
        let outer = app.nodes.iter().rposition(|n| matches!(n.kind, Kind::Group)).unwrap();
        app.sel_nodes = vec![outer];
        app.ungroup_selection();
        let inner = app.nodes.iter().position(|n| matches!(n.kind, Kind::Group)).unwrap();
        app.sel_nodes = vec![inner];
        app.ungroup_selection();
        assert!(app.nodes.iter().all(|n| n.kind.is_real() && n.parent.is_none()));
        assert_eq!(app.nodes.len(), 6);
        assert_eq!(program(&app).program, flat.program, "ungrouped");
        let _ = std::fs::remove_dir_all(cfg);
    }

    #[test]
    fn ports_rename_reorder_and_unconnected_ports_are_open() {
        let (mut app, cfg) = test_app("ports");
        chain(&mut app);
        app.sel_nodes = vec![1, 2];
        app.group_selection();
        let g = app.nodes.iter().position(|n| matches!(n.kind, Kind::Group)).unwrap();
        let flat = program(&app);
        app.swap_ports(g, false, 0, 1);
        assert_eq!(program(&app).program, flat.program, "outside wires follow their port");
        // Name a port: the container pin shows it.
        let port = app.nodes.iter().position(|n| matches!(n.kind, Kind::PortIn { .. })).unwrap();
        app.nodes[port].label = "Music".into();
        app.refresh_groups();
        assert_eq!(app.nodes[g].pin_meta(true, 0).0, "Music");
        // Unwire the container's input: the gain inside reads an open input, like an unwired one.
        app.wires.retain(|w| w.to != (g, 0));
        let open = program(&app);
        app.sel_nodes = vec![g];
        app.ungroup_selection();
        assert_eq!(program(&app).program, open.program);
        let _ = std::fs::remove_dir_all(cfg);
    }

    #[test]
    fn deleting_a_container_deletes_its_diagram_and_ports_drive_pins() {
        let (mut app, cfg) = test_app("delete");
        chain(&mut app);
        app.sel_nodes = vec![1, 2];
        app.group_selection();
        let g = app.nodes.iter().position(|n| matches!(n.kind, Kind::Group)).unwrap();
        // Adding a port inside adds a container pin; removing it takes the pin's wires with it.
        app.enter_group(g);
        app.add_node_at(Kind::PortIn { slot: 0 }, Pos2::ZERO);
        app.refresh_groups();
        assert_eq!(app.nodes[g].ins, 2);
        app.leave_group(1);
        app.sel_nodes = vec![g];
        app.delete_selection();
        assert_eq!(app.nodes.len(), 4, "In, EQ 2 and both Outs remain");
        assert!(app.nodes.iter().all(|n| n.kind.is_real()));
        let _ = std::fs::remove_dir_all(cfg);
    }
}
