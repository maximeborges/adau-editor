//! Switch / Case containers (LabVIEW-style): a sub-diagram container (`Kind::Group` carrying a
//! [`SwitchDesign`]) holding N alternative diagrams — its cases — that share one set of ports.
//! Every case gets the container's inputs; each container output is picked from the active case.
//!
//! The DSP can't branch, so every case runs all the time and the switch costs the sum of its
//! cases. What it compiles to is plain SigmaStudio cells, one index multiplexer per container
//! output whose data inputs are the cases' outputs (a case that doesn't drive an output feeds the
//! mux an open input, i.e. silence):
//!
//! | selector      | transition | cells                                                    |
//! |---------------|------------|----------------------------------------------------------|
//! | panel value   | slewed     | `monoMuxSwSlew` (its *Select* coefficient = the case)    |
//! | panel value   | instant    | `DCInpAlg` (value = the case) → `DCinputmuxAlg` select   |
//! | selector pin  | slewed     | `DCinputmuxAlgSlew` (select pin = the container's pin 1) |
//! | selector pin  | instant    | `DCinputmuxAlg`                                          |
//! | GPIO pins     | either     | as for a selector pin, the select from the generated GPIO chain ([`Selector`]) |
//!
//! With a panel selector the active case is a parameter-RAM word, so switching cases (Live,
//! safeload) never changes the program. The selector pin carries the case index as SigmaStudio's
//! index muxes expect it: an integer in 28.0 format (0 = the first case), e.g. from a DC source in
//! 28.0, a GPIO/aux-ADC → index conversion or a level detector feeding an integer.
//!
//! That is Compatible mode; Optimised mode builds the outputs as one native mixer and the
//! selector as a native source instead (`switch_native.rs`).
//!
//! The mux cells are emitted after everything inside the switch (so they read this sample's case
//! outputs), and the whole program in signal-flow order; see [`App::emission_order`].

use super::*;
use std::collections::HashSet;

/// Height of a switch's case-tab row on the canvas.
pub(crate) const SWITCH_TABS_H: f32 = 22.0;

pub(crate) const MIN_CASES: usize = 2;
/// The index muxes grow to 16 inputs, one of which is the select pin.
pub(crate) const MAX_CASES: usize = 15;

/// Flat-netlist input pins of a switch node (see [`App::flat_wires`]): its muxes' data and select
/// inputs, which have no pin of their own on the canvas.
const DATA_PIN: usize = 1 << 28;
const SELECT_PIN: usize = 1 << 29;

/// The owner [`App::cell_owners`] gives the shared zero source: no node.
pub(crate) const NO_NODE: usize = usize::MAX;

pub(crate) fn data_pin(out: usize, case: usize) -> usize {
    DATA_PIN | (out << 8) | case
}

pub(crate) fn select_pin(out: usize) -> usize {
    SELECT_PIN | out
}

/// A synthesized mux input: data input `case` of output `out`'s mux, or its select input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MuxPin {
    Data { out: usize, case: usize },
    Select { out: usize },
}

pub(crate) fn decode_pin(p: usize) -> Option<MuxPin> {
    if p & SELECT_PIN != 0 {
        Some(MuxPin::Select { out: p & 0xffff })
    } else if p & DATA_PIN != 0 {
        Some(MuxPin::Data { out: (p & !DATA_PIN) >> 8, case: p & 0xff })
    } else {
        None
    }
}

fn yes() -> bool {
    true
}

/// What a Switch / Case container stores (saved in the project as `NodeDoc::switch`).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(from = "SwitchDoc")]
pub(crate) struct SwitchDesign {
    /// The cases' names (empty = "Case k"); its length is the case count.
    pub(crate) cases: Vec<String>,
    /// Where the case comes from (panel value, the container's first input pin, GPIO pins).
    pub(crate) selector: Selector,
    /// Crossfade between cases (clickless) instead of switching at once.
    pub(crate) slewed: bool,
}

/// A saved [`SwitchDesign`], including the fields of files from before the shared [`Selector`]
/// (`active` + `selector_pin`).
#[derive(serde::Deserialize)]
struct SwitchDoc {
    cases: Vec<String>,
    #[serde(default)]
    selector: Option<Selector>,
    #[serde(default)]
    active: u16,
    #[serde(default)]
    selector_pin: bool,
    #[serde(default = "yes")]
    slewed: bool,
}

impl From<SwitchDoc> for SwitchDesign {
    fn from(d: SwitchDoc) -> Self {
        let selector = d.selector.unwrap_or(Selector {
            mode: if d.selector_pin { SelectorMode::Pin } else { SelectorMode::Panel },
            active: d.active,
            ..Default::default()
        });
        SwitchDesign { cases: d.cases, selector, slewed: d.slewed }
    }
}

impl SwitchDesign {
    pub(crate) fn new() -> Self {
        let mut d =
            SwitchDesign { cases: vec![String::new(); 2], selector: Selector::default(), slewed: true };
        d.sanitize();
        d
    }

    /// Bring a design from a file into range (case count, active case, GPIO table).
    pub(crate) fn sanitize(&mut self) {
        self.cases.truncate(MAX_CASES);
        while self.cases.len() < MIN_CASES {
            self.cases.push(String::new());
        }
        self.selector.sanitize(self.cases.len());
    }

    /// The case chosen in the panel (meaningful in Panel mode).
    pub(crate) fn active(&self) -> u16 {
        self.selector.active
    }

    /// Whether the case is chosen in the editor (and so can be switched from the panel / tabs).
    pub(crate) fn panel(&self) -> bool {
        self.selector.mode == SelectorMode::Panel
    }

    /// Who chooses the case when it isn't the panel ("chosen by the Case pin").
    pub(crate) fn chooser(&self) -> &'static str {
        match self.selector.mode {
            SelectorMode::Pin => "chosen by the Case pin",
            SelectorMode::Hardware => "chosen by the GPIO pins",
            SelectorMode::Pot => "chosen by the pot",
            SelectorMode::Panel => "chosen in the panel",
        }
    }

    /// Whether the container has a "Case" input pin.
    pub(crate) fn has_pin(&self) -> bool {
        self.selector.mode == SelectorMode::Pin
    }

    pub(crate) fn case_name(&self, c: usize) -> String {
        match self.cases.get(c) {
            Some(n) if !n.trim().is_empty() => n.clone(),
            _ => format!("Case {}", c + 1),
        }
    }

    /// Input pins before the port pins: the selector pin, when used.
    pub(crate) fn in_offset(&self) -> usize {
        self.has_pin() as usize
    }

    /// The mux cell for each output (mono; see [`MuxCell`]).
    pub(crate) fn mux_cell(&self) -> MuxCell {
        MuxCell::new(false, self.slewed, self.panel(), self.cases.len())
    }

    /// The mux cell class and repeat count for each output.
    pub(crate) fn mux(&self) -> (&'static str, u16) {
        let m = self.mux_cell();
        (m.class, m.repeat)
    }

    /// The input ordinal of the mux's data input for `case`.
    pub(crate) fn data_ordinal(&self, case: usize) -> usize {
        self.mux_cell().data(case, 0).1
    }

    /// Whether the muxes' select comes from generated cells (a panel DC source for the instant
    /// muxes, or the GPIO chain) rather than from the container's pin or the mux itself.
    pub(crate) fn has_source(&self) -> bool {
        self.mux_cell().select && !self.has_pin()
    }

    /// The parameters of one output's mux.
    pub(crate) fn mux_params(&self) -> Vec<f64> {
        self.mux_cell().params(self.selector.active_word())
    }

    /// Engine cells per switch: the generated selector source (if any) plus one mux per output.
    pub(crate) fn cell_count(&self, outs: usize) -> usize {
        outs + if self.has_source() { self.selector.source_cells() } else { 0 }
    }
}

/// One step of the compile order (see [`App::emission_order`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Emit {
    /// A code-emitting node.
    Node(usize),
    /// A switch's selector + muxes.
    Switch(usize),
}

impl App {
    /// Whether node `i` is a Switch / Case container.
    pub(crate) fn is_switch(&self, i: usize) -> bool {
        self.nodes.get(i).is_some_and(|n| n.switch.is_some())
    }

    /// The switch with node id `id`, if it is one.
    pub(crate) fn switch_by_id(&self, id: u32) -> Option<usize> {
        self.node_index(id).filter(|&i| self.is_switch(i))
    }

    /// The order the document lists its code-emitting steps in: code-emitting nodes in node order,
    /// each switch's cells right after the last code-emitting node nested in it (inner switches
    /// before outer ones). The tie-break of [`App::emission_order`].
    fn document_order(&self) -> Vec<Emit> {
        let depth = |i: usize| {
            let mut d = 0;
            let mut cur = self.nodes[i].parent;
            while let Some(p) = cur {
                d += 1;
                cur = self.node_index(p).and_then(|g| self.nodes[g].parent);
                if d > self.nodes.len() {
                    break;
                }
            }
            d
        };
        let mut after: Vec<Vec<usize>> = vec![Vec::new(); self.nodes.len()];
        for s in (0..self.nodes.len()).filter(|&i| self.is_switch(i)) {
            let emits = |j: usize| j == s || self.nodes[j].kind.is_real() || self.is_switch(j);
            let last = self.with_descendants(s).into_iter().filter(|&j| emits(j)).max().unwrap_or(s);
            after[last].push(s);
        }
        let mut out = Vec::new();
        for (i, sw) in after.iter_mut().enumerate() {
            if self.nodes[i].kind.is_real() {
                out.push(Emit::Node(i));
            }
            sw.sort_by_key(|&s| std::cmp::Reverse(depth(s)));
            out.extend(sw.iter().map(|&s| Emit::Switch(s)));
        }
        out
    }

    /// The compile order: signal-flow order, so every cell reads what its drivers wrote THIS sample
    /// (the 1701's data RAM shifts by one word per sample, so a read before the write gets an
    /// unrelated word). A stable topological sort of [`App::document_order`]: of the steps whose
    /// drivers have all been emitted, the earliest in document order goes next, so a document
    /// already in flow order (e.g. an imported SigmaStudio project) compiles in exactly that order.
    /// A switch's selector + muxes come after everything nested in it (inner switches first).
    pub(crate) fn emission_order(&self) -> Vec<Emit> {
        self.flow_order().0
    }

    /// [`App::emission_order`] and the wires a feedback loop makes read last sample's value, as
    /// (driver, reader) node indices (a switch for its muxes). A loop is legal on the Sigma100 (a
    /// one-sample delay); it is broken deterministically at its earliest step in document order
    /// whose drivers outside the loop are all emitted.
    pub(crate) fn flow_order(&self) -> (Vec<Emit>, Vec<(usize, usize)>) {
        let base = self.document_order();
        let mut step_of: Vec<Option<usize>> = vec![None; self.nodes.len()];
        for (k, e) in base.iter().enumerate() {
            let (Emit::Node(i) | Emit::Switch(i)) = *e;
            step_of[i] = Some(k);
        }
        // Edges between steps: wires (driver → reader) and, per switch, everything nested in it →
        // the switch. Only wires are reported as feedback.
        let mut wired: Vec<(usize, usize)> = Vec::new();
        for (from, to) in self.flat_wires() {
            if let (Some(a), Some(b)) = (step_of[from.0], step_of[to.0]) {
                if !wired.contains(&(a, b)) {
                    wired.push((a, b));
                }
            }
        }
        let mut edges = wired.clone();
        for (k, e) in base.iter().enumerate() {
            if let Emit::Switch(s) = *e {
                for j in self.with_descendants(s) {
                    if let Some(a) = step_of[j].filter(|&a| a != k) {
                        edges.push((a, k));
                    }
                }
            }
        }
        let n = base.len();
        let mut succ: Vec<Vec<usize>> = vec![Vec::new(); n];
        let mut pred: Vec<Vec<usize>> = vec![Vec::new(); n];
        for &(a, b) in edges.iter().filter(|(a, b)| a != b) {
            succ[a].push(b);
            pred[b].push(a);
        }
        let scc = strongly_connected(&succ);
        let mut waiting: Vec<usize> = pred.iter().map(Vec::len).collect();
        let mut ready: std::collections::BTreeSet<usize> = (0..n).filter(|&k| waiting[k] == 0).collect();
        let mut done = vec![false; n];
        let mut order: Vec<usize> = Vec::with_capacity(n);
        while order.len() < n {
            let k = match ready.pop_first() {
                Some(k) => k,
                // Only loops left: break the earliest one whose outside drivers are all emitted.
                None => (0..n)
                    .find(|&k| !done[k] && pred[k].iter().all(|&p| done[p] || scc[p] == scc[k]))
                    .expect("a source component exists"),
            };
            if done[k] {
                continue;
            }
            done[k] = true;
            order.push(k);
            for &b in &succ[k] {
                waiting[b] -= 1;
                if waiting[b] == 0 && !done[b] {
                    ready.insert(b);
                }
            }
        }
        let mut at = vec![0; n];
        for (pos, &k) in order.iter().enumerate() {
            at[k] = pos;
        }
        let node = |k: usize| match base[k] {
            Emit::Node(i) | Emit::Switch(i) => i,
        };
        let feedback =
            wired.iter().filter(|&&(a, b)| at[b] <= at[a]).map(|&(a, b)| (node(a), node(b))).collect();
        (order.into_iter().map(|k| base[k]).collect(), feedback)
    }

    /// The node owning each engine cell, in engine-cell order (a switch owns its selector + muxes),
    /// as [`App::build_ic`] builds the program for the project's compiler.
    pub(crate) fn cell_owners(&self) -> Vec<usize> {
        self.cell_owners_in(self.compiler)
    }

    /// [`App::cell_owners`] for compiler `mode` (Optimised builds multiplexers and switch outputs
    /// as native selections, see `switch_native.rs`).
    pub(crate) fn cell_owners_in(&self, mode: CompilerMode) -> Vec<usize> {
        let native = Self::native_selects(mode);
        // The shared zero source for open inputs comes first and belongs to no node (`NO_NODE`),
        // see `needs_zero_source`.
        let mut out: Vec<usize> = if self.needs_zero_source() { vec![NO_NODE] } else { Vec::new() };
        for e in self.emission_order() {
            match e {
                Emit::Node(i) if native && self.nodes[i].native_mux().is_some() => {
                    let n = &self.nodes[i];
                    let (channels, ..) = n.native_mux().unwrap_or_default();
                    out.extend(std::iter::repeat_n(i, native_select_cells(&n.mux_selector(), channels)));
                }
                Emit::Switch(s) if native => {
                    let n = &self.nodes[s];
                    let count = n.switch.as_ref().map_or(0, |d| d.native_cell_count(n.outs));
                    out.extend(std::iter::repeat_n(s, count));
                }
                Emit::Node(i) => {
                    // An index mux's generated select source comes first, then the mux itself.
                    out.extend(std::iter::repeat_n(i, self.nodes[i].hidden_source_cells()));
                    out.extend(std::iter::repeat_n(i, self.nodes[i].engine_cells()));
                }
                Emit::Switch(s) => {
                    let n = &self.nodes[s];
                    let count = n.switch.as_ref().map_or(0, |d| d.cell_count(n.outs));
                    out.extend(std::iter::repeat_n(s, count));
                }
            }
        }
        out
    }

    /// The case of switch `s` that node `i` sits in (through any nesting), if inside it.
    pub(crate) fn case_within(&self, s: usize, i: usize) -> Option<usize> {
        let sid = self.nodes[s].id;
        let mut cur = i;
        for _ in 0..=self.nodes.len() {
            let n = &self.nodes[cur];
            if n.parent == Some(sid) {
                return Some(n.case as usize);
            }
            cur = self.node_index(n.parent?)?;
        }
        None
    }

    /// The connections a switch adds to the flat netlist: each case's driver of every output port
    /// into that output's mux, and the selector pin's driver into every mux's select.
    pub(crate) fn switch_flat_wires(
        &self,
        s: usize,
        source: &dyn Fn(PinAddr) -> Option<PinAddr>,
    ) -> Vec<(PinAddr, PinAddr)> {
        let n = &self.nodes[s];
        let Some(d) = &n.switch else { return Vec::new() };
        let Some(slots) = &n.port_slots else { return Vec::new() };
        let mut out = Vec::new();
        let driver = |at: PinAddr| self.wires.iter().find(|w| w.to == at).map(|w| w.from);
        for (k, &slot) in slots.1.iter().enumerate() {
            for c in 0..d.cases.len() {
                let port = self.nodes.iter().position(|p| {
                    p.parent == Some(n.id)
                        && p.case as usize == c
                        && matches!(p.kind, Kind::PortOut { slot: q } if q == slot)
                });
                if let Some(src) = port.and_then(|p| driver((p, 0))).and_then(source) {
                    out.push((src, (s, data_pin(k, c))));
                }
            }
        }
        if d.has_pin() {
            if let Some(src) = driver((s, 0)).and_then(source) {
                out.extend((0..slots.1.len()).map(|k| (src, (s, select_pin(k)))));
            }
        }
        out
    }

    /// The mux data inputs of switch `s` that no case drives, as `(output, case)`. An open cell
    /// input reads a never-written data slot, which on the 1701's circular data RAM holds other
    /// cells' stale samples, not silence: [`App::build_ic`] feeds these from a zero source.
    pub(crate) fn switch_open_inputs(&self, s: usize) -> Vec<(usize, usize)> {
        let n = &self.nodes[s];
        let (Some(d), Some(slots)) = (&n.switch, &n.port_slots) else { return Vec::new() };
        let source = |p: PinAddr| self.real_source(p, &mut HashSet::new());
        let driven: HashSet<(usize, usize)> = self
            .switch_flat_wires(s, &source)
            .into_iter()
            .filter_map(|(_, (_, p))| match decode_pin(p) {
                Some(MuxPin::Data { out, case }) => Some((out, case)),
                _ => None,
            })
            .collect();
        (0..slots.1.len())
            .flat_map(|k| (0..d.cases.len()).map(move |c| (k, c)))
            .filter(|kc| !driven.contains(kc))
            .collect()
    }

    /// Whether the program needs the shared zero source: some cell / DAC input on the canvas, a
    /// pin-selected switch's Case pin, or a switch output in some case is driven by nothing.
    /// [`App::build_ic`] then emits one `DCInpAlg` 0 as the program's FIRST cell (written before
    /// anything reads it; SigmaStudio's link pass also puts input-less DC sources first) and feeds
    /// every open input from it.
    pub(crate) fn needs_zero_source(&self) -> bool {
        !self.open_inputs().is_empty()
            || (0..self.nodes.len()).any(|s| self.is_switch(s) && !self.switch_open_inputs(s).is_empty())
    }

    /// Give every case of every switch a port node for each of its port slots (a port added in one
    /// case appears in all of them, at the same place, with the same name).
    pub(crate) fn sync_switch_ports(&mut self) {
        let switches: Vec<usize> = (0..self.nodes.len()).filter(|&i| self.is_switch(i)).collect();
        for s in switches {
            let sid = self.nodes[s].id;
            let cases = self.nodes[s].switch.as_ref().map_or(0, |d| d.cases.len());
            let ports: Vec<usize> = (0..self.nodes.len())
                .filter(|&j| {
                    self.nodes[j].parent == Some(sid)
                        && matches!(self.nodes[j].kind, Kind::PortIn { .. } | Kind::PortOut { .. })
                })
                .collect();
            let key = |k: &Kind| match k {
                Kind::PortIn { slot } => (true, *slot),
                Kind::PortOut { slot } => (false, *slot),
                _ => unreachable!(),
            };
            let mut have: HashSet<(bool, u16, usize)> = HashSet::new();
            let mut first: Vec<((bool, u16), usize)> = Vec::new();
            for &j in &ports {
                let k = key(&self.nodes[j].kind);
                have.insert((k.0, k.1, self.nodes[j].case as usize));
                if !first.iter().any(|(f, _)| *f == k) {
                    first.push((k, j));
                }
            }
            for (k, j) in first {
                for c in 0..cases {
                    if have.contains(&(k.0, k.1, c)) {
                        continue;
                    }
                    let src = &self.nodes[j];
                    let mut node = Node::new_bare(self.next_id, src.kind.clone(), src.pos);
                    node.parent = Some(sid);
                    node.case = c as u16;
                    node.label = src.label.clone();
                    self.nodes.push(node);
                    self.next_id += 1;
                }
            }
        }
    }

    /// The port nodes sharing node `i`'s slot in the other cases of its switch (deleting a port of
    /// a switch removes it from every case).
    pub(crate) fn port_siblings(&self, i: usize) -> Vec<usize> {
        let n = &self.nodes[i];
        let Some(p) = n.parent.filter(|&p| self.switch_by_id(p).is_some()) else { return Vec::new() };
        let same = |k: &Kind| match (&n.kind, k) {
            (Kind::PortIn { slot: a }, Kind::PortIn { slot: b }) => a == b,
            (Kind::PortOut { slot: a }, Kind::PortOut { slot: b }) => a == b,
            _ => false,
        };
        (0..self.nodes.len())
            .filter(|&j| j != i && self.nodes[j].parent == Some(p) && same(&self.nodes[j].kind))
            .collect()
    }

    /// Place a new Switch / Case container (two cases, one input and one output port).
    pub(crate) fn add_switch(&mut self) {
        self.add_node(Kind::Group);
        self.make_switch(self.nodes.len() - 1);
    }

    /// Turn the freshly placed, empty container `g` into a switch with one input and one output
    /// port in each of its two cases.
    pub(crate) fn make_switch(&mut self, g: usize) {
        let n = self.nodes.iter().filter(|n| n.switch.is_some()).count();
        self.nodes[g].switch = Some(SwitchDesign::new());
        self.nodes[g].label = format!("Switch {}", n + 1);
        let gid = self.nodes[g].id;
        self.scope.push((gid, 0));
        self.add_node_at(Kind::PortIn { slot: 0 }, Pos2::new(0.0, 0.0));
        self.add_node_at(Kind::PortOut { slot: 0 }, Pos2::new(420.0, 0.0));
        self.scope.pop();
        self.refresh_groups();
        self.sel_nodes = vec![g];
        self.compile();
    }

    /// Wrap the selection in a new Switch / Case container (Ctrl+G's switch sibling): the selection
    /// becomes case 1, case 2 starts with the same ports and nothing else (silence).
    pub(crate) fn switch_selection(&mut self) -> Option<usize> {
        let g = self.group_selection()?;
        let mut d = SwitchDesign::new();
        d.sanitize();
        self.nodes[g].switch = Some(d);
        let n = self.nodes.iter().filter(|n| n.switch.is_some()).count();
        self.nodes[g].label = format!("Switch {n}");
        self.sync_switch_ports();
        self.refresh_groups();
        self.compile();
        self.set_status("Made a Switch / Case from the selection: it is case 1; open case 2 to fill it.");
        Some(g)
    }

    /// Set switch `s`'s active case (a parameter change: Live pushes it without reloading).
    pub(crate) fn set_active_case(&mut self, s: usize, case: usize) {
        if let Some(d) = self.nodes[s].switch.as_mut() {
            if case < d.cases.len() && d.selector.active as usize != case {
                d.selector.active = case as u16;
                self.compile();
            }
        }
    }

    /// Add a case (with the switch's ports, nothing else) after the last one.
    pub(crate) fn add_case(&mut self, s: usize) {
        let Some(d) = self.nodes[s].switch.as_mut() else { return };
        if d.cases.len() >= MAX_CASES {
            return;
        }
        d.cases.push(String::new());
        d.sanitize();
        self.sync_switch_ports();
        self.refresh_groups();
        self.compile();
    }

    /// Remove case `c` and everything in it.
    pub(crate) fn remove_case(&mut self, s: usize, c: usize) {
        let sid = self.nodes[s].id;
        let Some(d) = self.nodes[s].switch.as_mut() else { return };
        if d.cases.len() <= MIN_CASES || c >= d.cases.len() {
            return;
        }
        d.cases.remove(c);
        let left = d.cases.len();
        let act = &mut d.selector.active;
        if *act as usize > c || *act as usize >= left {
            *act = act.saturating_sub(1);
        }
        d.selector.case_removed(c);
        d.sanitize();
        let del: HashSet<usize> = (0..self.nodes.len())
            .filter(|&j| self.nodes[j].parent == Some(sid) && self.nodes[j].case as usize == c)
            .flat_map(|j| self.with_descendants(j))
            .collect();
        for n in self.nodes.iter_mut().filter(|n| n.parent == Some(sid) && n.case as usize > c) {
            n.case -= 1;
        }
        self.remove_nodes(&del);
        // A level showing the removed case shows its neighbour; deeper levels inside it are gone.
        if let Some(k) = self.scope.iter().position(|l| l.0 == sid) {
            let shown = self.scope[k].1 as usize;
            if shown == c {
                self.scope.truncate(k + 1);
                self.needs_fit = true;
            }
            self.scope[k].1 = if shown > c { shown - 1 } else { shown.min(left - 1) } as u16;
        }
        self.fix_scope();
        self.refresh_groups();
        self.compile();
    }

    /// Swap cases `a` and `b` (names, contents; the active case follows its contents).
    pub(crate) fn swap_cases(&mut self, s: usize, a: usize, b: usize) {
        let sid = self.nodes[s].id;
        let Some(d) = self.nodes[s].switch.as_mut() else { return };
        if a >= d.cases.len() || b >= d.cases.len() {
            return;
        }
        d.cases.swap(a, b);
        let act = d.selector.active as usize;
        if act == a {
            d.selector.active = b as u16;
        } else if act == b {
            d.selector.active = a as u16;
        }
        d.selector.cases_swapped(a, b);
        for n in self.nodes.iter_mut().filter(|n| n.parent == Some(sid)) {
            if n.case as usize == a {
                n.case = b as u16;
            } else if n.case as usize == b {
                n.case = a as u16;
            }
        }
        self.compile();
    }

    /// Switch the selector between the panel value and the container's first input pin (tests).
    #[cfg(test)]
    pub(crate) fn set_selector_pin(&mut self, s: usize, on: bool) {
        let Some(mut sel) = self.nodes[s].switch.as_ref().map(|d| d.selector.clone()) else { return };
        sel.mode = if on { SelectorMode::Pin } else { SelectorMode::Panel };
        self.set_switch_selector(s, sel);
    }

    /// Set switch `s`'s selector. When the "Case" input pin comes or goes, the wires on the port
    /// pins move with them; the selector's wire goes with its pin.
    pub(crate) fn set_switch_selector(&mut self, s: usize, sel: Selector) {
        let Some(d) = self.nodes[s].switch.as_mut() else { return };
        if d.selector == sel {
            return;
        }
        let (was, on) = (d.has_pin(), sel.mode == SelectorMode::Pin);
        d.selector = sel;
        d.sanitize();
        if was == on {
            self.compile();
            return;
        }
        if on {
            for w in self.wires.iter_mut().filter(|w| w.to.0 == s) {
                w.to.1 += 1;
            }
        } else {
            self.wires.retain(|w| w.to != (s, 0));
            for w in self.wires.iter_mut().filter(|w| w.to.0 == s) {
                w.to.1 -= 1;
            }
        }
        self.refresh_groups();
        self.compile();
    }

    /// Show case `c` of the switch whose diagram is open.
    pub(crate) fn show_case(&mut self, c: usize) {
        if let Some(last) = self.scope.last_mut() {
            if last.1 as usize != c {
                last.1 = c as u16;
                self.sel_nodes.clear();
                self.sel_wires.clear();
                self.drag_wire = None;
                self.needs_fit = true;
            }
        }
    }

    /// Program / RAM words per case of switch `s` and for its muxes, from the last compile:
    /// `(per case, muxes)`, each `(instructions, data, coeffs)`.
    pub(crate) fn switch_budget(&self, s: usize) -> Option<(Vec<[u32; 3]>, [u32; 3])> {
        let d = self.nodes[s].switch.as_ref()?;
        let last = self.last.as_ref()?;
        let owners = self.compiled_cell_owners();
        let mut cases = vec![[0u32; 3]; d.cases.len()];
        let mut mux = [0u32; 3];
        // By cell id, not position: the optimiser drops cells and Compatible lowering of native
        // blocks adds some, so the program's cells don't line up with `cell_owners`.
        for cost in &last.cell_cost {
            let Some(&i) = owners.get(cost.cell as usize).filter(|&&i| i != NO_NODE) else { continue };
            let words = [cost.instructions as u32, cost.data as u32, cost.coeffs as u32];
            let slot =
                if i == s { Some(&mut mux) } else { self.case_within(s, i).and_then(|c| cases.get_mut(c)) };
            if let Some(t) = slot {
                for (a, b) in t.iter_mut().zip(words) {
                    *a += b;
                }
            }
        }
        Some((cases, mux))
    }
}

/// The DSP's instruction budget per sample (SigmaStudio's "Run out of MIPS" limit).
const MAX_INSTRUCTIONS: u32 = 1016;

impl App {
    /// Properties of a Switch / Case container: cases, active case, selector, transition,
    /// resource budget, then the name and ports (as for any sub-diagram).
    pub(crate) fn switch_properties(&mut self, ui: &mut egui::Ui, s: usize) {
        let Some(d) = self.nodes[s].switch.clone() else { return };
        ui.label(
            egui::RichText::new(
                "Alternative diagrams sharing these ports. Every case runs on the DSP; the active one \
                 reaches the outputs.",
            )
            .weak()
            .small(),
        );
        ui.add_space(4.0);
        ui.strong("Cases");
        let n = d.cases.len();
        let (mut activate, mut open, mut swap, mut remove) = (None, None, None, None);
        for c in 0..n {
            ui.horizontal(|ui| {
                let active = d.panel() && c == d.active() as usize;
                let radio = ui
                    .add_enabled(d.panel(), egui::RadioButton::new(active, ""))
                    .on_hover_text(
                        "Pass this case to the outputs (a parameter change: Live switches without reloading)",
                    )
                    .on_disabled_hover_text(if d.has_pin() {
                        "The Case pin chooses the case"
                    } else {
                        "The GPIO pins choose the case"
                    });
                if radio.clicked() {
                    activate = Some(c);
                }
                // Buttons right-aligned first, the name field takes what's left (a fixed-width row:
                // nothing here may push the panel wider).
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_enabled(n > MIN_CASES, egui::Button::new("×").small())
                        .on_hover_text("Remove this case and everything in it")
                        .clicked()
                    {
                        remove = Some(c);
                    }
                    if ui
                        .add_enabled(c + 1 < n, egui::Button::new("⬇").small())
                        .on_hover_text("Move down")
                        .clicked()
                    {
                        swap = Some((c, c + 1));
                    }
                    if ui
                        .add_enabled(c > 0, egui::Button::new("⬆").small())
                        .on_hover_text("Move up")
                        .clicked()
                    {
                        swap = Some((c - 1, c));
                    }
                    if ui.small_button("Open").on_hover_text("Open this case").clicked() {
                        open = Some(c);
                    }
                    let mut name = d.cases[c].clone();
                    let edit = egui::TextEdit::singleline(&mut name)
                        .hint_text(format!("Case {}", c + 1))
                        .desired_width(ui.available_width());
                    if ui.add(edit).changed() {
                        if let Some(sd) = self.nodes[s].switch.as_mut() {
                            sd.cases[c] = name;
                        }
                    }
                });
            });
        }
        if ui
            .add_enabled(n < MAX_CASES, egui::Button::new("+ Add case"))
            .on_hover_text(format!("Up to {MAX_CASES} cases"))
            .clicked()
        {
            self.add_case(s);
        }
        if let Some(c) = activate {
            self.set_active_case(s, c);
        }
        if let Some((a, b)) = swap {
            self.swap_cases(s, a, b);
        }
        if let Some(c) = remove {
            self.remove_case(s, c);
        }
        if let Some(c) = open {
            self.enter_group(s);
            self.show_case(c);
            return;
        }

        ui.add_space(4.0);
        let Some(d) = self.nodes[s].switch.clone() else { return };
        let mut sel = d.selector.clone();
        sel.sanitize(d.cases.len());
        let names = |c: usize| d.case_name(c);
        let pins = self.pin_ctx(s);
        if selector_ui(ui, self.nodes[s].id, &mut sel, d.cases.len(), &names, &pins) {
            self.set_switch_selector(s, sel);
            self.configure_pins_for(s);
        }
        self.simulate_ui(ui, s, &names);
        self.hw_notes_ui(ui, s);
        let Some(d) = self.nodes[s].switch.clone() else { return };
        egui::Grid::new(("switch_modes", s)).num_columns(2).show(ui, |ui| {
            ui.label("Transition");
            let mut slewed = d.slewed;
            egui::ComboBox::from_id_salt(("switch_slew", s))
                .selected_text(if slewed { "Slewed (clickless)" } else { "Instant" })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut slewed, true, "Slewed (clickless)")
                        .on_hover_text("Crossfade between cases");
                    ui.selectable_value(&mut slewed, false, "Instant")
                        .on_hover_text("Switch on the next sample (may click on audio)");
                });
            if slewed != d.slewed {
                if let Some(sd) = self.nodes[s].switch.as_mut() {
                    sd.slewed = slewed;
                }
                self.compile();
            }
            ui.end_row();
        });
        ui.add_space(4.0);
        ui.strong("DSP budget");
        match self.switch_budget(s) {
            Some((cases, mux)) => {
                let d = self.nodes[s].switch.clone().unwrap_or_else(SwitchDesign::new);
                egui::Grid::new(("switch_budget", s)).num_columns(4).striped(true).show(ui, |ui| {
                    ui.label("");
                    ui.label("Program");
                    ui.label("Memory");
                    ui.label("Parameters");
                    ui.end_row();
                    // Share of the DSP's program, memory and parameter space.
                    let sizes = [
                        MAX_INSTRUCTIONS as f64,
                        f64::from(sigma100::asm::DATA_RAM_SIZE),
                        f64::from(sigma100::asm::PARAM_RAM_SIZE),
                    ];
                    let pct = |k: usize, v: u32| format!("{:.1}%", f64::from(v) * 100.0 / sizes[k]);
                    let row = |ui: &mut egui::Ui, name: String, w: [u32; 3]| {
                        ui.label(name);
                        for (k, v) in w.into_iter().enumerate() {
                            ui.label(pct(k, v));
                        }
                        ui.end_row();
                    };
                    for (c, w) in cases.iter().enumerate() {
                        row(ui, d.case_name(c), *w);
                    }
                    row(ui, "Switching".into(), mux);
                    let total = cases.iter().chain(std::iter::once(&mux)).fold([0; 3], |mut t, w| {
                        for k in 0..3 {
                            t[k] += w[k];
                        }
                        t
                    });
                    ui.strong("Total");
                    for (k, v) in total.into_iter().enumerate() {
                        ui.strong(pct(k, v));
                    }
                    ui.end_row();
                });
                if let Some(p) = &self.last {
                    let used: u32 = p.cell_cost.iter().map(|c| c.instructions as u32).sum();
                    ui.label(
                        egui::RichText::new(format!(
                            "Whole design: {:.1}% of the DSP program. Every case runs all the time.",
                            f64::from(used) * 100.0 / MAX_INSTRUCTIONS as f64
                        ))
                        .weak()
                        .small(),
                    );
                }
            }
            None => {
                ui.weak("Compile to see what each case costs.");
            }
        }
        ui.separator();
        self.group_properties(ui, s);
    }
}

/// The strongly connected component of each vertex of the graph `succ` (iterative Tarjan); two
/// vertices share an id iff each reaches the other.
fn strongly_connected(succ: &[Vec<usize>]) -> Vec<usize> {
    const NONE: usize = usize::MAX;
    let n = succ.len();
    let (mut index, mut low, mut comp) = (vec![NONE; n], vec![0; n], vec![NONE; n]);
    let (mut on_stack, mut stack) = (vec![false; n], Vec::new());
    let (mut next, mut comps) = (0, 0);
    for root in 0..n {
        if index[root] != NONE {
            continue;
        }
        let mut call: Vec<(usize, usize)> = vec![(root, 0)];
        while let Some(&(v, e)) = call.last() {
            if e == 0 && index[v] == NONE {
                index[v] = next;
                low[v] = next;
                next += 1;
                stack.push(v);
                on_stack[v] = true;
            }
            if let Some(&w) = succ[v].get(e) {
                call.last_mut().expect("v is on the call stack").1 += 1;
                if index[w] == NONE {
                    call.push((w, 0));
                } else if on_stack[w] {
                    low[v] = low[v].min(index[w]);
                }
                continue;
            }
            call.pop();
            if let Some(&(u, _)) = call.last() {
                low[u] = low[u].min(low[v]);
            }
            if low[v] == index[v] {
                while let Some(w) = stack.pop() {
                    on_stack[w] = false;
                    comp[w] = comps;
                    if w == v {
                        break;
                    }
                }
                comps += 1;
            }
        }
    }
    comp
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_app(tag: &str) -> (App, std::path::PathBuf) {
        let cfg = std::env::temp_dir().join(format!("adau-editor-test-switch-{tag}-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &cfg);
        (App::new(), cfg)
    }

    fn wire(app: &mut App, from: PinAddr, to: PinAddr) {
        app.wires.push(Wire { from, to, elbow: true, bend: None, route: Vec::new() });
    }

    /// The node just added.
    fn add(app: &mut App, kind: Kind, x: f32) -> usize {
        app.add_node_at(kind, Pos2::new(x, 0.0));
        app.nodes.len() - 1
    }

    /// Port node of switch `s` (input or output side, the first slot) in case `c`.
    fn port(app: &App, s: usize, input: bool, c: u16) -> usize {
        let sid = app.nodes[s].id;
        app.nodes
            .iter()
            .position(|n| {
                n.parent == Some(sid)
                    && n.case == c
                    && if input {
                        matches!(n.kind, Kind::PortIn { .. })
                    } else {
                        matches!(n.kind, Kind::PortOut { .. })
                    }
            })
            .expect("port")
    }

    /// In → Switch { case 1: Gain, case 2: EQ, further cases: nothing } → Out. Returns the switch
    /// and the cells of cases 1 and 2.
    fn switch_project(app: &mut App, cases: usize) -> (usize, usize, usize) {
        let inp = add(app, Kind::In { mode: InMode::I2s }, 0.0);
        let s = add(app, Kind::Group, 400.0);
        let mut d = SwitchDesign::new();
        d.cases.resize(cases, String::new());
        app.nodes[s].switch = Some(d);
        app.enter_group(s);
        add(app, Kind::PortIn { slot: 0 }, 0.0);
        add(app, Kind::PortOut { slot: 0 }, 600.0);
        app.refresh_groups();
        let gain = add(app, Kind::Cell("Gain1940AlgNS".into()), 300.0);
        wire(app, (port(app, s, true, 0), 0), (gain, 0));
        wire(app, (gain, 0), (port(app, s, false, 0), 0));
        app.show_case(1);
        let eq = add(app, Kind::Cell("EQ1940Single".into()), 300.0);
        app.nodes[eq].params = vec![0.9, -1.8, 1.79, 0.81, -0.8];
        wire(app, (port(app, s, true, 1), 0), (eq, 0));
        wire(app, (eq, 0), (port(app, s, false, 1), 0));
        app.leave_group(1);
        // Placed last, so it is compiled after the switch (as SigmaStudio orders it on import).
        let out = add(app, Kind::Out { digout: 8 }, 800.0);
        wire(app, (inp, 0), (s, 0));
        wire(app, (s, 0), (out, 0));
        app.refresh_groups();
        (s, gain, eq)
    }

    fn program(app: &App) -> compile::CompiledProgram {
        compile::compile_ic(&app.build_ic()).expect("compiles")
    }

    /// The engine output driving `pin` of `cell`.
    fn driver(ic: &Ic, cell: u32, pin: u16) -> Option<PinRef> {
        ic.nets.iter().find(|n| n.to.contains(&PinRef { cell, pin })).map(|n| n.from)
    }

    #[test]
    fn every_case_feeds_its_mux_input_and_the_active_case_is_a_parameter() {
        let (mut app, cfg) = test_app("basic");
        let (s, gain, eq) = switch_project(&mut app, 2);
        assert_eq!((app.nodes[s].ins, app.nodes[s].outs), (1, 1));
        let a = program(&app);
        // Routing: mux data input c is driven by case c's cell; the DAC reads the mux.
        let ic = app.build_ic();
        let ids = app.engine_ids();
        let mux = ic.cells.iter().find(|c| c.cell_type == "monoMuxSwSlew").expect("a mux").id;
        let (class, rep) = app.nodes[s].switch.as_ref().unwrap().mux();
        let pin = |o| sigma100::support::schematic_pin(class, rep, true, o);
        assert_eq!(driver(&ic, mux, pin(0)).map(|p| p.cell), ids[gain]);
        assert_eq!(driver(&ic, mux, pin(1)).map(|p| p.cell), ids[eq]);
        let dac = ic.cells.iter().find(|c| c.cell_type == "ICSigma100Out").unwrap().id;
        assert_eq!(driver(&ic, dac, 1).map(|p| p.cell), Some(mux));
        // The mux comes after both cases in the program.
        let pos = |id| ic.cells.iter().position(|c| c.id == id).unwrap();
        assert!(pos(mux) > pos(ids[gain].unwrap()) && pos(mux) > pos(ids[eq].unwrap()));
        assert_eq!(app.node_of_cell(mux), Some(s));
        // Switching cases changes only the select word in param RAM.
        app.set_active_case(s, 1);
        let b = program(&app);
        assert_eq!(a.program, b.program);
        assert_eq!(a.spi_map, b.spi_map);
        let diff: Vec<_> = a.params.iter().zip(&b.params).filter(|(x, y)| x != y).collect();
        assert_eq!(diff.len(), 1, "one word changes");
        let (addr, word) = *diff[0].1;
        let name = &b.spi_map.iter().find(|(_, a)| *a == addr).unwrap().0;
        assert!(name.contains("coeffname"), "{name}");
        assert_eq!(word.0, 1, "case index 1 as a 28.0 word");
        assert!(b.same_layout(&a), "a live parameter push, not a reload");
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// A case that doesn't drive an output feeds its mux input from a DC 0 (an open input would
    /// read stale data on hardware); fully driven switches get no extra cell.
    #[test]
    fn undriven_case_outputs_read_zero() {
        let (mut app, cfg) = test_app("zero");
        // SigmaStudio's cells (Optimised mode: `switch_native.rs`).
        app.compiler = CompilerMode::Compatible;
        let (s, _, _) = switch_project(&mut app, 2);
        assert!(app.switch_open_inputs(s).is_empty());
        let zeros = |ic: &Ic| ic.cells.iter().filter(|c| c.cell_type == "DCInpAlg").count();
        assert_eq!(zeros(&app.build_ic()), 0, "every case drives the output");
        app.add_case(s); // case 3: ports only, nothing wired
        assert_eq!(app.switch_open_inputs(s), vec![(0, 2)]);
        for (pin, slewed) in [(false, true), (false, false), (true, true), (true, false)] {
            app.set_selector_pin(s, pin);
            app.nodes[s].switch.as_mut().unwrap().slewed = slewed;
            if pin && !app.wires.iter().any(|w| w.to == (s, 0)) {
                let dc = add(&mut app, Kind::Cell("DCInpAlg".into()), -200.0);
                app.nodes[dc].params = vec![1.0 / 8_388_608.0];
                wire(&mut app, (dc, 0), (s, 0));
            }
            app.refresh_groups();
            let ic = app.build_ic();
            let d = app.nodes[s].switch.clone().unwrap();
            let (class, rep) = d.mux();
            let mux = ic.cells.iter().find(|c| c.cell_type == class).expect("mux").id;
            let from =
                driver(&ic, mux, sigma100::support::schematic_pin(class, rep, true, d.data_ordinal(2)))
                    .unwrap_or_else(|| panic!("case 3's input is driven ({pin}, {slewed})"));
            let z = ic.cells.iter().find(|c| c.id == from.cell).unwrap();
            assert_eq!((z.cell_type.as_str(), z.params.as_slice()), ("DCInpAlg", &[0.0][..]));
            // The zero source is the program's first cell (written before anything reads it) and
            // belongs to no node; the switch keeps its own cells.
            assert_eq!(from.cell, 0);
            assert_eq!(app.node_of_cell(from.cell), None);
            assert_eq!(app.node_of_cell(mux), Some(s));
            assert_eq!(app.cell_owners().len(), ic.cells.len());
            // An intentionally undriven switch output isn't flagged as unconnected.
            app.refresh_hw_notes();
            assert!(app.node_hw_notes(s).iter().all(|n| !n.contains("unconnected")));
            program(&app);
        }
        let _ = std::fs::remove_dir_all(cfg);
    }

    #[test]
    fn all_selector_and_transition_modes_compile() {
        let (mut app, cfg) = test_app("modes");
        // SigmaStudio's cells (Optimised mode: `switch_native.rs`).
        app.compiler = CompilerMode::Compatible;
        let (s, _, _) = switch_project(&mut app, 3);
        // The third case has its ports but nothing wired: its mux input is open (silence).
        for (pin, slewed) in [(false, true), (false, false), (true, true), (true, false)] {
            app.set_selector_pin(s, pin);
            app.nodes[s].switch.as_mut().unwrap().slewed = slewed;
            if pin && !app.wires.iter().any(|w| w.to == (s, 0)) {
                let dc = add(&mut app, Kind::Cell("DCInpAlg".into()), -200.0);
                app.nodes[dc].params = vec![2.0 / 8_388_608.0];
                wire(&mut app, (dc, 0), (s, 0));
            }
            app.refresh_groups();
            assert_eq!(app.nodes[s].ins, 1 + pin as usize, "selector pin {pin}");
            let ic = app.build_ic();
            let (class, rep) = app.nodes[s].switch.as_ref().unwrap().mux();
            let mux = ic.cells.iter().find(|c| c.cell_type == class).expect("mux").id;
            assert_eq!(rep as usize, 3 + (class != "monoMuxSwSlew") as usize);
            if class != "monoMuxSwSlew" {
                let sel = driver(&ic, mux, sigma100::support::schematic_pin(class, rep, true, 0));
                assert!(sel.is_some(), "the mux's select is driven ({pin}, {slewed})");
            }
            let a = program(&app);
            if !pin {
                // Panel selector: switching is still a parameter change only.
                app.set_active_case(s, 2);
                let b = program(&app);
                assert_eq!(a.program, b.program, "slewed {slewed}");
                assert_ne!(a.params, b.params);
                app.set_active_case(s, 0);
            }
        }
        // The input wire followed its port pin through the selector-pin toggles.
        assert!(app
            .wires
            .iter()
            .any(|w| w.to == (s, 1) && matches!(app.nodes[w.from.0].kind, Kind::In { .. })));
        let _ = std::fs::remove_dir_all(cfg);
    }

    #[test]
    fn cases_add_remove_swap_and_save() {
        let (mut app, cfg) = test_app("edit");
        let (s, _, eq) = switch_project(&mut app, 2);
        let sid = app.nodes[s].id;
        app.add_case(s);
        assert_eq!(app.nodes[s].switch.as_ref().unwrap().cases.len(), 3);
        // The new case got the switch's ports.
        assert_eq!(app.nodes.iter().filter(|n| n.parent == Some(sid) && n.case == 2).count(), 2);
        app.set_active_case(s, 1);
        let before = program(&app);
        // Save / reload.
        let bytes = app.to_doc().to_bytes();
        app.restore_snapshot(&bytes);
        let s = app.switch_by_id(sid).unwrap();
        let re = program(&app);
        assert_eq!(re.program, before.program);
        assert_eq!(re.params, before.params);
        assert_eq!(app.nodes[s].switch.as_ref().unwrap().active(), 1);
        // Swapping cases 1 and 2 keeps the active (EQ) case active.
        let eq_id = app.nodes[eq].id;
        app.swap_cases(s, 0, 1);
        assert_eq!(app.nodes[s].switch.as_ref().unwrap().active(), 0);
        assert_eq!(app.nodes[app.node_index(eq_id).unwrap()].case, 0);
        // Remove the (empty) third case, then the EQ case: never fewer than two.
        app.remove_case(s, 2);
        app.remove_case(s, 0);
        assert_eq!(app.nodes[s].switch.as_ref().unwrap().cases.len(), 2, "never below two cases");
        assert!(app.node_index(eq_id).is_some(), "refused: the EQ case stays");
        app.add_case(s);
        app.remove_case(s, 0);
        assert!(app.node_index(eq_id).is_none(), "the EQ case and its contents are gone");
        assert_eq!(app.nodes[s].switch.as_ref().unwrap().active(), 0);
        program(&app);
        // Delete the switch: everything inside goes.
        app.sel_nodes = vec![s];
        app.delete_selection();
        assert!(app.nodes.iter().all(|n| n.parent.is_none()));
        let _ = std::fs::remove_dir_all(cfg);
    }

    #[test]
    fn ports_added_from_the_panel_appear_in_every_case() {
        let (mut app, cfg) = test_app("addport");
        app.add_switch();
        let s = (0..app.nodes.len()).find(|&i| app.is_switch(i)).unwrap();
        app.add_port(s, true);
        app.add_port(s, false);
        app.add_port(s, false);
        assert_eq!((app.nodes[s].ins, app.nodes[s].outs), (2, 3));
        let sid = app.nodes[s].id;
        for c in 0..2 {
            let n = app.nodes.iter().filter(|n| n.parent == Some(sid) && n.case == c).count();
            assert_eq!(n, 5, "case {c} has every port");
        }
        assert_eq!(app.sel_nodes, vec![s], "the switch stays selected");
        let _ = std::fs::remove_dir_all(cfg);
    }

    #[test]
    fn removing_a_port_from_the_panel_removes_it_everywhere_and_keeps_the_other_wires() {
        let (mut app, cfg) = test_app("rmport");
        let (s, gain, _) = switch_project(&mut app, 2);
        app.add_port(s, true);
        let src = app.nodes.iter().position(|n| matches!(n.kind, Kind::In { .. })).unwrap();
        wire(&mut app, (src, 1), (s, 1));
        let before = program(&app);
        let sid = app.nodes[s].id;
        let gain_id = app.nodes[gain].id;
        // Remove the new, unused input: the program doesn't change.
        app.remove_port(s, true, 1);
        let s = app.node_index(sid).unwrap();
        assert_eq!(app.nodes[s].ins, 1);
        assert!(!app.wires.iter().any(|w| w.to == (s, 1)), "its outside wire went");
        assert_eq!(
            app.nodes.iter().filter(|n| n.parent == Some(sid)).count(),
            6,
            "2 ports + 1 cell, 2 cases"
        );
        assert_eq!(program(&app).program, before.program);
        // Remove the used input: case 1's gain loses its driver, in every case.
        app.remove_port(s, true, 0);
        let s = app.node_index(sid).unwrap();
        assert_eq!(app.nodes[s].ins, 0);
        let gain = app.node_index(gain_id).unwrap();
        assert!(!app.wires.iter().any(|w| w.to == (gain, 0)));
        assert!(app.nodes.iter().all(|n| !matches!(n.kind, Kind::PortIn { .. })));
        assert_eq!(app.sel_nodes, vec![s]);
        let _ = std::fs::remove_dir_all(cfg);
    }

    #[test]
    fn switch_selection_wraps_the_selection_as_case_one() {
        let (mut app, cfg) = test_app("wrap");
        let inp = add(&mut app, Kind::In { mode: InMode::I2s }, 0.0);
        let gain = add(&mut app, Kind::Cell("Gain1940AlgNS".into()), 200.0);
        let out = add(&mut app, Kind::Out { digout: 8 }, 400.0);
        wire(&mut app, (inp, 0), (gain, 0));
        wire(&mut app, (gain, 0), (out, 0));
        app.sel_nodes = vec![gain];
        let s = app.switch_selection().unwrap();
        let sid = app.nodes[s].id;
        assert_eq!((app.nodes[s].ins, app.nodes[s].outs), (1, 1));
        // Case 2 has the same two ports, unwired.
        assert_eq!(app.nodes.iter().filter(|n| n.parent == Some(sid) && n.case == 1).count(), 2);
        let ic = app.build_ic();
        assert!(ic.cells.iter().any(|c| c.cell_type == "monoMuxSwSlew"));
        program(&app);
        // Deleting a port in one case removes it from every case.
        let p = port(&app, s, false, 1);
        app.sel_nodes = vec![p];
        app.delete_selection();
        let s = app.switch_by_id(sid).unwrap();
        assert_eq!(app.nodes[s].outs, 0);
        assert!(app.nodes.iter().all(|n| !matches!(n.kind, Kind::PortOut { .. })));
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// GPIO selector: the muxes' select is the generated lookup's output; editing the mapping
    /// table is a parameter change only; switching back to the panel restores the panel program.
    #[test]
    fn gpio_selector_drives_the_muxes_through_the_lookup() {
        let (mut app, cfg) = test_app("gpio");
        // SigmaStudio's cells (Optimised mode: `switch_native.rs`).
        app.compiler = CompilerMode::Compatible;
        let (s, _, _) = switch_project(&mut app, 3);
        let panel = program(&app);
        let mut sel = app.nodes[s].switch.as_ref().unwrap().selector.clone();
        sel.mode = SelectorMode::Hardware;
        sel.hw.pins = vec![2, 3];
        app.set_switch_selector(s, sel);
        assert_eq!(app.nodes[s].ins, 1, "no Case pin in GPIO mode");
        let ic = app.build_ic();
        let (class, rep) = app.nodes[s].switch.as_ref().unwrap().mux();
        assert_eq!(class, "DCinputmuxAlgSlew");
        let mux = ic.cells.iter().find(|c| c.cell_type == class).unwrap().id;
        let lookup = ic.cells.iter().find(|c| c.cell_type == "DCinputmuxAlg").unwrap().id;
        assert_eq!(
            driver(&ic, mux, sigma100::support::schematic_pin(class, rep, true, 0)).map(|p| p.cell),
            Some(lookup)
        );
        assert_eq!(ic.cells.iter().filter(|c| c.cell_type == sigma100::compile::GPIO_INPUT_CLASS).count(), 2);
        // Every generated cell belongs to the switch.
        let owners = app.cell_owners();
        assert_eq!(owners.len(), ic.cells.len());
        assert!(ic.cells.iter().filter(|c| c.cell_type == "BufferAlg").all(|c| owners[c.id as usize] == s));
        let a = program(&app);
        // 2 pins, 3 cases: binary with "both high" → the last case.
        assert_eq!(app.nodes[s].switch.as_ref().unwrap().selector.hw.map, vec![0, 1, 2, 2]);
        let mut sel = app.nodes[s].switch.as_ref().unwrap().selector.clone();
        sel.hw.map = vec![2, 1, 0, 0];
        sel.hw.encoding = Encoding::Custom;
        app.set_switch_selector(s, sel);
        let b = program(&app);
        assert_eq!(a.program, b.program, "the table is parameters only");
        assert_ne!(a.params, b.params);
        // Save / reload keeps it.
        let sid = app.nodes[s].id;
        let bytes = app.to_doc().to_bytes();
        app.restore_snapshot(&bytes);
        let s = app.switch_by_id(sid).unwrap();
        assert_eq!(app.nodes[s].switch.as_ref().unwrap().selector.hw.map, vec![2, 1, 0, 0]);
        assert_eq!(program(&app).params, b.params);
        // Back to the panel.
        let mut sel = app.nodes[s].switch.as_ref().unwrap().selector.clone();
        sel.mode = SelectorMode::Panel;
        app.set_switch_selector(s, sel);
        assert_eq!(program(&app).program, panel.program);
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// Files from before the shared selector (`active` + `selector_pin`) still load.
    #[test]
    fn switch_designs_from_older_files_load() {
        #[derive(serde::Serialize)]
        struct Old {
            cases: Vec<String>,
            active: u16,
            selector_pin: bool,
            slewed: bool,
        }
        let old = |pin| {
            let bytes = rmp_serde::to_vec_named(&Old {
                cases: vec!["A".into(), "B".into()],
                active: 1,
                selector_pin: pin,
                slewed: false,
            })
            .unwrap();
            rmp_serde::from_slice::<SwitchDesign>(&bytes).unwrap()
        };
        let d = old(false);
        assert_eq!((d.selector.mode, d.active(), d.slewed), (SelectorMode::Panel, 1, false));
        assert_eq!(old(true).selector.mode, SelectorMode::Pin);
        // And the new form round-trips.
        let mut n = SwitchDesign::new();
        n.selector.mode = SelectorMode::Hardware;
        n.selector.hw.pins = vec![6];
        let back: SwitchDesign = rmp_serde::from_slice(&rmp_serde::to_vec_named(&n).unwrap()).unwrap();
        assert_eq!(back, n);
    }

    /// The emission order as node indices (a switch for its muxes).
    fn order(app: &App) -> Vec<usize> {
        app.emission_order().into_iter().map(|(Emit::Node(i) | Emit::Switch(i))| i).collect()
    }

    /// Nodes added against the signal flow still compile in it, with no feedback noted.
    #[test]
    fn out_of_order_nodes_compile_in_signal_flow_order() {
        let (mut app, cfg) = test_app("flow");
        let out = add(&mut app, Kind::Out { digout: 8 }, 600.0);
        let gain = add(&mut app, Kind::Cell("Gain1940AlgNS".into()), 300.0);
        let inp = add(&mut app, Kind::In { mode: InMode::I2s }, 0.0);
        wire(&mut app, (gain, 0), (out, 0));
        wire(&mut app, (inp, 0), (gain, 0));
        assert_eq!(order(&app), vec![inp, gain, out]);
        assert!(app.flow_order().1.is_empty());
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// A document already in flow order compiles in exactly that order, even where SigmaStudio's
    /// round-by-round link pass would emit C before B (imported projects keep their order).
    #[test]
    fn a_valid_document_order_is_kept() {
        let (mut app, cfg) = test_app("keep");
        let inp = add(&mut app, Kind::In { mode: InMode::I2s }, 0.0);
        let a = add(&mut app, Kind::Cell("Gain1940AlgNS".into()), 200.0);
        let b = add(&mut app, Kind::Out { digout: 8 }, 400.0);
        let c = add(&mut app, Kind::Out { digout: 9 }, 400.0);
        wire(&mut app, (inp, 0), (a, 0));
        wire(&mut app, (a, 0), (b, 0));
        wire(&mut app, (inp, 0), (c, 0));
        assert_eq!(order(&app), vec![inp, a, b, c]);
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// A switch's muxes come after everything nested in it and before what reads the switch, even
    /// when that reader was placed first.
    #[test]
    fn a_switch_is_placed_in_flow_order() {
        let (mut app, cfg) = test_app("flowsw");
        let early = add(&mut app, Kind::Out { digout: 9 }, 900.0);
        let (s, gain, eq) = switch_project(&mut app, 2);
        wire(&mut app, (s, 0), (early, 0));
        let o = order(&app);
        let pos = |i: usize| o.iter().position(|&j| j == i).unwrap();
        assert!(pos(gain) < pos(s) && pos(eq) < pos(s), "{o:?}");
        assert!(pos(s) < pos(early), "{o:?}");
        assert!(app.flow_order().1.is_empty());
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// A feedback loop is broken deterministically at its earliest node in document order, what it
    /// feeds still comes after it, and the compile report names the wire that reads last sample.
    #[test]
    fn a_feedback_loop_is_ordered_and_noted() {
        let (mut app, cfg) = test_app("loop");
        let out = add(&mut app, Kind::Out { digout: 8 }, 600.0);
        let gain = add(&mut app, Kind::Cell("Gain1940AlgNS".into()), 300.0);
        let sum = add(&mut app, Kind::Cell("AdderAlg".into()), 300.0);
        let inp = add(&mut app, Kind::In { mode: InMode::I2s }, 0.0);
        wire(&mut app, (inp, 0), (sum, 0));
        wire(&mut app, (gain, 0), (sum, 1));
        wire(&mut app, (sum, 0), (gain, 0));
        wire(&mut app, (sum, 0), (out, 0));
        assert_eq!(order(&app), vec![inp, gain, sum, out]);
        assert_eq!(app.flow_order().1, vec![(sum, gain)]);
        app.refresh_hw_notes();
        let notes = app.node_hw_notes(gain);
        assert!(
            notes.iter().any(|t| t.contains("feedback loop") && t.contains("previous sample")),
            "{notes:?}"
        );
        program(&app);
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// A 2.1 crossover whose mixer and sub sum were added after the crossovers and outputs (a real
    /// project): it compiles to the same program as the hand-ordered document, and in the simulator
    /// a 50 Hz tone comes out on the sub (DIG0) only, a 2 kHz tone on the tops (DIG2/3) only.
    #[test]
    fn out_of_order_crossover_project_sounds_right() {
        use sigma100::sim::{word, Sim};
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/out_of_order_2_1.adauproj");
        let doc = project::ProjectFile::load(&path).unwrap();
        let (mut app, cfg) = test_app("xo21");
        app.apply_doc(doc.clone());
        let p = sigma100::optimise::compile(&app.build_ic(), app.compiler).unwrap().0;
        // Input, mixer, gain, crossover L + its top, crossover R + its top, sub sum + sub.
        let mut sorted = doc;
        let rank = [0, 7, 13, 2, 3, 8, 4, 9, 1];
        sorted.nodes.sort_by_key(|n| rank.iter().position(|&r| r == n.id));
        let (mut hand, cfg2) = test_app("xo21-hand");
        hand.apply_doc(sorted);
        let q = sigma100::optimise::compile(&hand.build_ic(), hand.compiler).unwrap().0;
        assert!(
            p.program == q.program && p.spi_map == q.spi_map,
            "same program as the document in flow order"
        );
        let level = |hz: f64| -> [f64; 3] {
            let mut sim = Sim::new(&p);
            let (n, fs) = (9600, 48_000.0);
            let mut acc = [0.0; 3];
            for k in 0..n {
                let x = word(0.25 * (2.0 * std::f64::consts::PI * hz * k as f64 / fs).sin());
                sim.inputs = vec![x; 8];
                sim.step();
                if k >= n / 2 {
                    for (a, ch) in acc.iter_mut().zip([0, 2, 3]) {
                        *a += (sim.digout[ch] as f64 / 8_388_608.0).powi(2);
                    }
                }
            }
            acc.map(|a| 10.0 * (a / (n / 2) as f64).log10())
        };
        let (low, high) = (level(50.0), level(2000.0));
        eprintln!("50 Hz: {low:?} dB, 2 kHz: {high:?} dB");
        assert!(low[0] > low[1] + 30.0 && low[0] > low[2] + 30.0, "50 Hz on the sub only: {low:?}");
        assert!(high[1] > high[0] + 30.0 && high[2] > high[0] + 30.0, "2 kHz on the tops only: {high:?}");
        let _ = std::fs::remove_dir_all(cfg);
        let _ = std::fs::remove_dir_all(cfg2);
    }
}
