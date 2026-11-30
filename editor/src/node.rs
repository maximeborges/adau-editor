//! The schematic node model: node kinds, cell-class helpers, pin layout, and wires.

use super::*;

/// Serial-input framing mode (the ADAU1701 serial-input register `input_mode` field). Only affects
/// how the serial channels are *labelled* — the DSP program reads `ser_port` sequentially either way.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum InMode {
    I2s, // 2 channels/pin (L/R) — SDATA_IN0..3 give 8 serial channels
    Tdm, // many slots on one pin (SDATA_IN0 slot 0..N)
}

/// The ADAU1701 input block always exposes all 10 core input channels (2 ADC + 8 serial). How many
/// `ser_port` reads the compiler emits is derived from wiring (highest wired channel + 1).
pub(crate) const IN_CHANNELS: usize = 10;

#[derive(Clone)]
pub(crate) enum Kind {
    In {
        mode: InMode,
    },
    Out {
        digout: u16,
    },
    Cell(String),
    /// A sub-diagram container: its children are the nodes whose `parent` is this node's id; its
    /// pins are the children's port nodes (see `group.rs`). Name in `Node::label`. Emits no code.
    Group,
    /// A sub-diagram's input port (one output pin inside the container): container input pin
    /// `k` is the `k`-th smallest distinct `slot` among its `PortIn` children.
    PortIn {
        slot: u16,
    },
    /// A sub-diagram's output port (one input pin inside the container), like `PortIn`.
    PortOut {
        slot: u16,
    },
}

impl Kind {
    /// A node that emits DSP code (an IC boundary or a cell), as opposed to sub-diagram structure.
    pub(crate) fn is_real(&self) -> bool {
        matches!(self, Kind::In { .. } | Kind::Out { .. } | Kind::Cell(_))
    }
}

/// The ADAU1701 output routing targets and their `digout[M]` channel numbers
/// (DAC0..3 → 8..11, DIG0..7 → 0..7), in the order SigmaStudio lists them.
pub(crate) const DIGOUTS: &[(&str, u16)] = &[
    ("DAC0", 8),
    ("DAC1", 9),
    ("DAC2", 10),
    ("DAC3", 11),
    ("DIG0", 0),
    ("DIG1", 1),
    ("DIG2", 2),
    ("DIG3", 3),
    ("DIG4", 4),
    ("DIG5", 5),
    ("DIG6", 6),
    ("DIG7", 7),
];

pub(crate) fn digout_name(d: u16) -> String {
    DIGOUTS.iter().find(|(_, v)| *v == d).map(|(n, _)| n.to_string()).unwrap_or_else(|| format!("?{d}"))
}

pub(crate) struct Node {
    pub(crate) id: u32,
    pub(crate) kind: Kind,
    pub(crate) pos: Pos2,
    pub(crate) params: Vec<f64>,
    pub(crate) ins: usize,
    pub(crate) outs: usize,
    pub(crate) w: f32, // block width; measured from title + pin labels each frame (see App::relayout_widths)
    /// Graphical crossover design — Some only for crossover cells (see `is_crossover`). Front-end
    /// only: drives the response plot/controls; not yet wired into `compile_ic`.
    pub(crate) xover: Option<CrossoverDesign>,
    /// Graphical parametric-EQ design — Some only for EQ-family cells (see `is_eq`). Unlike `xover`,
    /// this IS wired to compile: edits recompute biquads and write them into `params` (see
    /// `write_eq_params`), flowing straight into `compile_ic`.
    pub(crate) eq: Option<EqDesign>,
    /// Graphical first-order-filter design — Some only for `FistOrderSingle` cells. Wired to
    /// compile: edits recompute the first-order biquad and write `[b0,b1,-a1_tf]` into `params`
    /// (see `write_fo_params`).
    pub(crate) fo: Option<FoDesign>,
    /// Multi-band parametric-EQ design — Some only for the synthetic `MultiBandEQ` cell. A
    /// user-variable number of cascaded biquad bands. Front-end + compile hook (see `App::compile`);
    /// the engine body generator (`Ic::add_multiband_eq`) may not exist yet — the compile path is
    /// defensive.
    pub(crate) mbeq: Option<EqDesign>,
    /// Limiter plot settings — Some only for the `limiterAlg` cell (see `is_limiter`). Its real
    /// controls (threshold, RMS TC, decay) live in `controls` like every other schema-driven cell.
    pub(crate) lim: Option<LimiterDesign>,
    /// User-facing control values (see `sigma100::params::controls`), per control and per instance
    /// in the cell's actual coefficient layout ([`Node::layout`]). `params` is recomputed from
    /// these; empty for cells without schema controls.
    pub(crate) controls: Vec<f64>,
    /// Contents of the cell's reserved table blocks (e.g. the tail of a compressor curve), in
    /// template order; empty = SigmaStudio's default tables.
    pub(crate) tables: Vec<Vec<f64>>,
    /// Delay-line length in samples per channel (delay cells); `None` = SigmaStudio's default.
    pub(crate) max_delay: Option<u32>,
    /// Curve settings for the standard compressor cells (their table is generated from these).
    pub(crate) curve: Option<sigma100::curves::StdCompressorCurve>,
    /// Free-form curve of the general / peak / combo / full-range / hi-res compressor cells (their
    /// table is generated from it, see [`general_curve_family`]).
    pub(crate) gcurve: Option<sigma100::curves::GeneralCurve>,
    /// Edit `gcurve` as free-form breakpoints instead of threshold / ratio / knee.
    pub(crate) curve_breakpoints: bool,
    /// Repeat-unit count for a growable "repeater" cell (`catalog::repeat(class).is_some()`); for a
    /// crossover the number of channels sharing its design (0 = mono, else 2..=8, see
    /// [`App::set_crossover_channels`]); else 0 (not applicable). Seeded to `Repeat::min` on
    /// creation. The node's `ins`/`outs` are derived from this via `apply_repeat`, per the cell's
    /// `RepeatDir` (Inputs grow ins, Outputs grow outs, Channels grow both). Add/Remove controls in
    /// the Properties panel adjust it (clamped to `[min, max]`), re-deriving pins and pruning wires
    /// to now-removed pins.
    pub(crate) repeat: u16,
    /// Id of the sub-diagram container this node lives in (`None` = the top-level diagram).
    pub(crate) parent: Option<u32>,
    /// Which of the container's alternative diagrams (cases) this node belongs to; 0 for plain
    /// sub-diagrams.
    pub(crate) case: u16,
    /// User-given name: a container's title, a port's pin label. Empty = default.
    pub(crate) label: String,
    /// Container only (derived, not saved): the port slots its input / output pins currently stand
    /// for (`None` until first computed), so wires to its pins follow their port when ports are
    /// added or removed.
    pub(crate) port_slots: Option<(Vec<u16>, Vec<u16>)>,
    /// Container only (derived): the labels of those ports, drawn by its pins.
    pub(crate) port_labels: (Vec<String>, Vec<String>),
    /// A Switch / Case container's cases and selector (`None` for everything else).
    pub(crate) switch: Option<SwitchDesign>,
    /// An index multiplexer's selector (`None` = its own select pin, as SigmaStudio's cell). In
    /// Panel / GPIO mode the select pin is hidden: it is driven by generated cells.
    pub(crate) selector: Option<Selector>,
    /// Names of an index multiplexer's inputs (one per selectable input; empty = default).
    pub(crate) input_labels: Vec<String>,
    /// A native block's settings (`Native.*` cells, see `native.rs`); `None` for everything else
    /// and for an unsupported placeholder.
    pub(crate) native: Option<sigma100::native::NativeBlock>,
    /// An unsupported native block's settings exactly as loaded (a block from a newer version),
    /// written back unchanged on save.
    pub(crate) native_raw: Option<project::RawValue>,
}

impl Node {
    /// An index multiplexer's class, if this node is one.
    pub(crate) fn index_mux(&self) -> Option<&str> {
        match &self.kind {
            Kind::Cell(c) if is_index_mux(c) => Some(c.as_str()),
            _ => None,
        }
    }

    /// A multiplexer's selector mode: its selector's, else the class's own way of selecting (the
    /// Mux Switch cells' panel parameter, the index muxes' select pin).
    pub(crate) fn mux_mode(&self) -> SelectorMode {
        match (&self.selector, self.index_mux()) {
            (Some(s), _) => s.mode,
            (None, Some(c)) if is_param_mux(c) => SelectorMode::Panel,
            _ => SelectorMode::Pin,
        }
    }

    /// 1 when a multiplexer shows a select pin (its selector is the Pin), else 0: canvas input `p`
    /// is then data input `p - 1`.
    pub(crate) fn select_shown(&self) -> usize {
        (self.index_mux().is_some() && self.mux_mode() == SelectorMode::Pin) as usize
    }

    /// The SigmaStudio cell(s) a multiplexer node compiles to, and their parameters.
    pub(crate) fn mux_emit(&self) -> Option<(MuxCell, Vec<f64>)> {
        let class = self.index_mux()?;
        let cases = self.mux_cases();
        if class == "DCinputmuxAlgSlew" {
            // Kept for its own slew rate (see `fold_mux_doc`): it compiles as itself.
            let m =
                MuxCell { class: "DCinputmuxAlgSlew", repeat: self.repeat, cells: 1, select: true, width: 1 };
            return Some((m, self.params.clone()));
        }
        let panel = self.mux_mode() == SelectorMode::Panel;
        let m = MuxCell::new(is_stereo_mux(class), is_clickless_mux(class), panel, cases);
        let active = self.selector.as_ref().map_or(0.0, |s| s.active_word());
        Some((m, m.params(active)))
    }

    /// Engine cells generated for a multiplexer's selection when no pin carries it (panel DC
    /// source for the instant muxes, GPIO / pot chain).
    pub(crate) fn hidden_source_cells(&self) -> usize {
        match (&self.selector, self.mux_emit()) {
            (Some(s), Some((m, _))) if m.select && s.mode != SelectorMode::Pin => s.source_cells(),
            _ => 0,
        }
    }

    /// Engine cells a code-emitting node compiles to, besides its generated selector cells.
    pub(crate) fn engine_cells(&self) -> usize {
        self.mux_emit().map_or(1, |(m, _)| m.cells)
    }

    /// The multiplexer input (0-based, a stereo pair counting once) that visible input pin `p`
    /// feeds; `None` for the select pin and for other nodes.
    pub(crate) fn mux_input_of_pin(&self, p: usize) -> Option<usize> {
        let class = self.index_mux()?;
        let shown = self.select_shown();
        (p >= shown).then(|| (p - shown) / mux_width(class))
    }

    /// A multiplexer's selectable inputs (cases).
    pub(crate) fn mux_cases(&self) -> usize {
        self.index_mux().map_or(0, |class| mux_cases_of(class, self.repeat))
    }

    /// The name of an index multiplexer's input `k` ("Input k+1" by default).
    pub(crate) fn mux_input_name(&self, k: usize) -> String {
        match self.input_labels.get(k) {
            Some(l) if !l.trim().is_empty() => l.clone(),
            _ => format!("Input {}", k + 1),
        }
    }

    /// Bring an index multiplexer's selector in range of its inputs, and its pin count in line with
    /// a hidden select pin.
    pub(crate) fn sanitize_selector(&mut self) {
        let cases = self.mux_cases();
        let Some(class) = self.index_mux().map(str::to_string) else {
            self.selector = None;
            return;
        };
        // The Mux Switch cells select by parameter: their selector is the panel's (its choice from
        // the cell's own Select word when the node has none yet, e.g. imported).
        if self.selector.is_none() && is_param_mux(&class) {
            let word = self.params.first().copied().unwrap_or(0.0) / selector::LSB;
            let active = if word.is_finite() { word.round().clamp(0.0, 15.0) as u16 } else { 0 };
            self.selector = Some(Selector { active, ..Default::default() });
        }
        if let Some(s) = self.selector.as_mut() {
            s.sanitize(cases.max(1));
        }
        self.input_labels.truncate(cases);
        self.ins = cases * mux_width(&class) + self.select_shown();
        self.outs = mux_width(&class);
    }

    /// A node of `kind` with nothing set but its pins (structure nodes: ports, containers).
    pub(crate) fn new_bare(id: u32, kind: Kind, pos: Pos2) -> Node {
        let (ins, outs) = node_pins(&kind, 0);
        Node {
            id,
            kind,
            pos,
            params: Vec::new(),
            ins,
            outs,
            w: 150.0,
            xover: None,
            eq: None,
            fo: None,
            mbeq: None,
            lim: None,
            controls: Vec::new(),
            tables: Vec::new(),
            max_delay: None,
            curve: None,
            gcurve: None,
            curve_breakpoints: false,
            repeat: 0,
            parent: None,
            case: 0,
            label: String::new(),
            port_slots: None,
            port_labels: Default::default(),
            switch: None,
            selector: None,
            input_labels: Vec::new(),
            native: None,
            native_raw: None,
        }
    }

    /// Parameter context (sample rate, repeat units, delay-line length).
    pub(crate) fn param_ctx(&self) -> params::Ctx {
        params::Ctx::new(FS, self.repeat).with_max_delay(Some(self.delay_reserve()))
    }

    /// The delay-line length a delay cell compiles with (samples per channel): the manual reserve
    /// (`max_delay`, SigmaStudio's "max delay"; `None` = its default) grown to fit the longest
    /// Delay set on the cell, so a delay is never cut short. A reserve above the delay keeps later
    /// increases param-only (live tuning without a re-download).
    pub(crate) fn delay_reserve(&self) -> u32 {
        self.max_delay.unwrap_or(sigma100::delay::DEFAULT_MAX_DELAY).max(self.longest_delay())
    }

    /// The longest whole-sample Delay control value of this cell, 0 if it has none.
    pub(crate) fn longest_delay(&self) -> u32 {
        let (Some(class), Some(layout)) = (self.schema_class(), self.layout()) else { return 0 };
        let ctrls = params::controls(class);
        (0..ctrls.len())
            .filter(|&k| ctrls[k].kind == params::Kind::DelaySamples)
            .flat_map(|k| (0..layout.counts[k]).map(move |j| (k, j)))
            .filter_map(|(k, j)| self.controls.get(layout.value_index(k, j)))
            .map(|v| v.round().clamp(0.0, sigma100::asm::DATA_RAM_SIZE as f64) as u32)
            .max()
            .unwrap_or(0)
    }

    /// A whole-sample delay (`MultCtrlDelGrowAlg`) set to 0 samples. SigmaStudio's code for it reads
    /// the line before writing it, so 0 is only a pass-through when the Optimised compiler builds
    /// it write-first (see `sigma100::delay::delay_body`); the fractional delays are wires at 0.
    pub(crate) fn has_zero_delay(&self) -> bool {
        // The native delay is built as SigmaStudio's read-first cell in Compatible mode.
        if let Some(sigma100::native::NativeBlock::Delay(d)) = &self.native {
            return (0..d.channels as usize).any(|ch| d.effective_delay(ch) == 0);
        }
        let (Some(class), Some(layout)) = (self.schema_class(), self.layout()) else { return false };
        if class != WHOLE_SAMPLE_DELAY {
            return false;
        }
        let ctrls = params::controls(class);
        (0..ctrls.len())
            .filter(|&k| ctrls[k].kind == params::Kind::DelaySamples)
            .flat_map(|k| (0..layout.counts[k]).map(move |j| (k, j)))
            .filter_map(|(k, j)| self.controls.get(layout.value_index(k, j)))
            .any(|v| v.round() <= 0.0)
    }

    /// How this schema-driven cell's controls map onto its actual coefficients.
    pub(crate) fn layout(&self) -> Option<params::Layout> {
        self.schema_class().map(|c| sigma100::support::param_layout(c, self.repeat))
    }

    /// Catalog class whose `params`/`controls` follow the param-semantics schema, if any. Cells with
    /// a dedicated graphical editor that owns their params (EQ, crossover, first-order, synthetic
    /// cells) are excluded; the limiter is included (its editor writes `controls`).
    pub(crate) fn schema_class(&self) -> Option<&str> {
        let Kind::Cell(class) = &self.kind else { return None };
        if self.xover.is_some() || self.eq.is_some() || self.fo.is_some() || self.mbeq.is_some() {
            return None;
        }
        params::schema(class).map(|_| class.as_str())
    }

    /// Recompute this node's params from `controls`. Editable tables are left alone.
    pub(crate) fn apply_controls(&mut self) {
        let Some(layout) = self.layout() else { return };
        let ctx = self.param_ctx();
        layout.apply(&self.controls, ctx, &mut self.params, false);
        self.apply_curve();
    }

    /// Give a freshly placed (or re-laid-out) cell SigmaStudio's defaults: every control value and
    /// every coefficient, tables included.
    pub(crate) fn seed_defaults(&mut self) {
        let Some(layout) = self.layout() else { return };
        let ctx = self.param_ctx();
        self.params.resize(layout.names.len(), 0.0);
        // What no control computes starts at SigmaStudio's own values (else such cells are silent).
        layout.seed_captured(self.repeat, &mut self.params);
        self.controls = layout.defaults();
        layout.apply(&self.controls, ctx, &mut self.params, true);
        self.apply_curve();
    }

    /// Regenerate a standard compressor's curve table from its curve settings and Input Gain: the
    /// two named head words (`""`, `_p1`) into `params`, the 32-word tail into `tables`.
    pub(crate) fn apply_curve(&mut self) {
        self.apply_general_curve();
        let (Some(curve), Some(layout)) = (self.curve, self.layout()) else { return };
        let gain_db = params::controls(&layout.class)
            .iter()
            .position(|c| {
                params::schema(&layout.class).is_some_and(|s| s.coeffs[c.coeff].name == "attenuation")
            })
            .filter(|&k| layout.counts[k] > 0)
            .and_then(|k| self.controls.get(layout.value_index(k, 0)).copied())
            .unwrap_or(0.0);
        let table = curve.table(gain_db);
        for (name, word) in [("", 0), ("_p1", 1)] {
            if let Some(p) = layout.names.iter().position(|n| n == name) {
                if let Some(slot) = self.params.get_mut(p) {
                    *slot = table[word];
                }
            }
        }
        self.tables = vec![table[2..].to_vec()];
    }

    /// Regenerate a free-form compressor's curve table from its breakpoints: SigmaStudio's packed
    /// words go to the curve's named head coefficients (`""`, `_p1`) in order, the rest to the
    /// cell's first reserved table block. An invalid curve (SigmaStudio would reject it) leaves the
    /// current table alone.
    pub(crate) fn apply_general_curve(&mut self) {
        let Some(curve) = self.gcurve.as_ref() else { return };
        let Kind::Cell(class) = &self.kind else { return };
        let Some((family, formula)) = general_curve_family(class) else { return };
        let Some(layout) = self.layout() else { return };
        let Some(words) = curve.table(family) else { return };
        let Some(s) = params::schema(class) else { return };
        let head: Vec<usize> = (0..layout.names.len())
            .filter(|&p| {
                layout.slots[p]
                    .is_some_and(|(k, inst)| inst == 0 && s.coeffs[k].formula.as_deref() == Some(formula))
            })
            .collect();
        for (w, &p) in head.iter().enumerate() {
            if let (Some(slot), Some(&v)) = (self.params.get_mut(p), words.get(w)) {
                *slot = v;
            }
        }
        let tail = words.get(head.len()..).unwrap_or(&[]).to_vec();
        if self.tables.is_empty() {
            self.tables.push(tail);
        } else {
            self.tables[0] = tail;
        }
    }

    /// Derive `controls` from `params` (documents saved without control values).
    pub(crate) fn infer_controls(&mut self) {
        let Some(layout) = self.layout() else { return };
        self.controls = layout.infer(&self.params, self.param_ctx());
    }

    /// The node's repeat count is changing from `old` (with its `old_layout`): carry every control
    /// instance and coefficient that still exists over (by name and occurrence), default the rest.
    pub(crate) fn relayout(&mut self, old_layout: Option<params::Layout>) {
        let (Some(old), Some(new)) = (old_layout, self.layout()) else { return };
        let (old_params, old_controls) =
            (std::mem::take(&mut self.params), std::mem::take(&mut self.controls));
        self.params = vec![0.0; new.names.len()];
        self.controls = new.defaults();
        new.apply(&self.controls, self.param_ctx(), &mut self.params, true);
        for (k, &n) in new.counts.iter().enumerate() {
            for j in 0..n.min(old.counts.get(k).copied().unwrap_or(0)) {
                if let Some(&v) = old_controls.get(old.value_index(k, j)) {
                    self.controls[new.value_index(k, j)] = v;
                }
            }
        }
        let mut seen = std::collections::HashMap::<&str, usize>::new();
        for (p, name) in new.names.iter().enumerate() {
            let occ = seen.entry(name.as_str()).or_insert(0);
            let found = old.names.iter().enumerate().filter(|(_, n)| *n == name).nth(*occ).map(|(q, _)| q);
            *occ += 1;
            if let Some(&v) = found.and_then(|q| old_params.get(q)) {
                self.params[p] = v;
            }
        }
        self.apply_controls();
    }
}

/// Width (world units at zoom 1) that fits a node's title and pin-label rows.
pub(crate) fn node_width(ctx: &egui::Context, n: &Node) -> f32 {
    if matches!(n.kind, Kind::In { .. }) {
        return 108.0;
    }
    let measure = |text: String, font: egui::FontId| -> f32 {
        ctx.fonts_mut(|f| f.layout_no_wrap(text, font, Color32::WHITE).size().x)
    };
    // title needs 8px pad on each side
    let mut w = measure(n.title(), egui::FontId::proportional(15.0)) + 16.0;
    // each row: left pin label (+7 offset) and right pin label (-7 offset) must not collide
    let pin_font = || egui::FontId::monospace(11.0);
    for r in 0..n.ins.max(n.outs).max(1) {
        let li = if r < n.ins { measure(n.pin_meta(true, r).0, pin_font()) + 9.0 } else { 0.0 };
        let lo = if r < n.outs { measure(n.pin_meta(false, r).0, pin_font()) + 9.0 } else { 0.0 };
        w = w.max(li + lo + 12.0);
    }
    w.max(120.0).ceil()
}

/// Does `class` carry a "Standard" compressor curve (its table generated from threshold / ratio /
/// knee settings)?
pub(crate) fn uses_std_curve(class: &str) -> bool {
    params::schema(class)
        .is_some_and(|s| s.coeffs.iter().any(|c| c.formula.as_deref() == Some("comp_table_std")))
}

/// The curve settings a freshly placed cell starts with (SigmaStudio's defaults), if it has a curve.
pub(crate) fn default_curve(node: &Node) -> Option<sigma100::curves::StdCompressorCurve> {
    match &node.kind {
        Kind::Cell(class) if uses_std_curve(class) => Some(sigma100::curves::StdCompressorCurve {
            threshold_db: PLACED_THRESHOLD_DB,
            ratio: PLACED_RATIO,
            ..Default::default()
        }),
        _ => None,
    }
}

/// The curve a newly placed limiter / compressor starts with: 3:1 above -10 dB, so the curve
/// visibly does something. (SigmaStudio places them flat 1:1, or 100:1 at 0 dB for the standard
/// cells; imports and loaded projects keep whatever they hold.)
const PLACED_THRESHOLD_DB: f64 = -10.0;
const PLACED_RATIO: f64 = 3.0;

/// The free-form curve family of `class` (general / peak / combo / full-range / hi-res
/// compressors) and its `comp_table_*` formula id, if it has one.
pub(crate) fn general_curve_family(class: &str) -> Option<(sigma100::curves::CurveFamily, &'static str)> {
    params::schema(class)?.coeffs.iter().find_map(|c| {
        let f = c.formula.as_deref()?;
        sigma100::curves::CurveFamily::from_formula(f).map(|fam| (fam, f))
    })
}

/// SigmaStudio's default free-form curve (flat, hard knee) for a freshly placed cell, if it has one.
pub(crate) fn default_general_curve(node: &Node) -> Option<sigma100::curves::GeneralCurve> {
    match &node.kind {
        Kind::Cell(class) => general_curve_family(class).map(|(fam, _)| {
            sigma100::curves::GeneralCurve::compressor(fam, PLACED_THRESHOLD_DB, PLACED_RATIO, false)
        }),
        _ => None,
    }
}

/// Input/output pin counts for a node of `kind` with `repeat` repeat units.
pub(crate) fn node_pins(kind: &Kind, repeat: u16) -> (usize, usize) {
    match kind {
        Kind::In { .. } => (0, IN_CHANNELS),
        Kind::Out { .. } => (1, 0),
        Kind::PortIn { .. } => (0, 1),
        Kind::PortOut { .. } => (1, 0),
        // a container's pins follow its ports (set by `App::refresh_groups`)
        Kind::Group => (0, 0),
        // synthetic multi-band EQ: 1 in / 1 out (not in the catalog).
        Kind::Cell(n) if is_multiband_eq(n) => (1, 1),
        // synthetic aux-ADC / GPIO input: a source, 0 in / 1 out.
        Kind::Cell(n) if is_hw_input(n) => (0, 1),
        // The pin layout of SigmaStudio's real code for the cell at this repeat count (what the
        // compiler binds against) — a repeat unit can carry several pins (stereo pairs, x-fades).
        Kind::Cell(n) => sigma100::support::pin_counts(n, repeat),
    }
}

/// True if catalog class `class` is a crossover-filter cell.
pub(crate) fn is_crossover(class: &str) -> bool {
    class.starts_with("CrossoverFilter") || catalog::tree_path(class).starts_with("Crossover")
}

/// True if catalog class `class` is a parametric-EQ-family cell (EQ1940Single/Dual/…/Hexa).
pub(crate) fn is_eq(class: &str) -> bool {
    class.starts_with("EQ1940")
}

/// SigmaStudio's whole-sample delay ("Delay" in the toolbox).
pub(crate) const WHOLE_SAMPLE_DELAY: &str = "MultCtrlDelGrowAlg";

/// Synthetic class name for the multi-band parametric-EQ node (NOT in the catalog). It is a
/// single-channel EQ with a user-variable number of cascaded biquad bands. It is special-cased
/// everywhere the code would otherwise call `catalog::*` for a cell (pins/params/friendly/tree).
pub(crate) const MULTIBAND_EQ_CLASS: &str = "MultiBandEQ";

/// True if `class` is the synthetic multi-band parametric-EQ cell.
pub(crate) fn is_multiband_eq(class: &str) -> bool {
    class == MULTIBAND_EQ_CLASS
}

/// Synthetic "Auxiliary ADC input" source class (reads a pot on aux-ADC channel `params[0]`; 0 in,
/// 1 out; its output is a readback tap so it meters live). Matches `compile::AUX_ADC_INPUT_CLASS`.
pub(crate) const AUX_ADC_INPUT_CLASS: &str = "AuxADCInput";

/// True if `class` is the synthetic auxiliary-ADC-input source cell.
pub(crate) fn is_aux_adc_input(class: &str) -> bool {
    class == AUX_ADC_INPUT_CLASS
}

/// Synthetic "GPIO input" source class (the level of multipurpose pin MP`params[0]`; 0 in, 1 out).
/// Matches `compile::GPIO_INPUT_CLASS`.
pub(crate) const GPIO_INPUT_CLASS: &str = "GPIOInput";

/// True if `class` is the synthetic GPIO-input source cell.
pub(crate) fn is_gpio_input(class: &str) -> bool {
    class == GPIO_INPUT_CLASS
}

/// True for the synthetic hardware-input sources (aux ADC, GPIO): `params[0]` = channel / pin.
pub(crate) fn is_hw_input(class: &str) -> bool {
    is_aux_adc_input(class) || is_gpio_input(class)
}

/// The multiplexer classes a Mux node can hold. The node's class says mono / stereo and clickless
/// or instant: the instant index muxes, and SigmaStudio's clickless Mux Switch cells, which are what
/// a clickless Mux is whatever its selector (see [`MuxCell`] for the cells actually emitted).
/// `DCinputmuxAlgSlew` (the slewed index mux) only stays a node class in projects where its slew
/// rate was changed; otherwise it loads as a clickless Mux ([`fold_mux_doc`]).
pub(crate) const INDEX_MUXES: [&str; 5] =
    ["DCinputmuxAlg", "DCinputmuxAlgSlew", "DCinputmux_stereo_Alg", "monoMuxSwSlew", "StMuxSwSlew"];

/// True for the multiplexers, which take a [`Selector`].
pub(crate) fn is_index_mux(class: &str) -> bool {
    INDEX_MUXES.contains(&class)
}

/// Data pins per selectable input of a multiplexer (2 for the stereo ones).
pub(crate) fn mux_width(class: &str) -> usize {
    if is_stereo_mux(class) {
        2
    } else {
        1
    }
}

/// True for the stereo multiplexers.
pub(crate) fn is_stereo_mux(class: &str) -> bool {
    matches!(class, "DCinputmux_stereo_Alg" | "StMuxSwSlew")
}

/// True for the clickless (crossfading) multiplexers.
pub(crate) fn is_clickless_mux(class: &str) -> bool {
    matches!(class, "DCinputmuxAlgSlew" | "monoMuxSwSlew" | "StMuxSwSlew")
}

/// True for the multiplexers that take their selection as a parameter (no select pin).
pub(crate) fn is_param_mux(class: &str) -> bool {
    matches!(class, "monoMuxSwSlew" | "StMuxSwSlew")
}

/// A multiplexer's selectable inputs at `repeat` (its select pin, when it has one, aside).
pub(crate) fn mux_cases_of(class: &str, repeat: u16) -> usize {
    let (ins, _) = sigma100::support::pin_counts(class, repeat);
    ins.saturating_sub(!is_param_mux(class) as usize) / mux_width(class)
}

/// The repeat count giving multiplexer `class` `cases` selectable inputs (within its range).
pub(crate) fn mux_repeat_for(class: &str, cases: usize) -> u16 {
    let (lo, hi) = compile::repeat_bounds(class).unwrap_or((2, 16));
    (lo..=hi).find(|&r| mux_cases_of(class, r) >= cases).unwrap_or(hi)
}

/// The slewed index mux's default "SW Slew Rate": the rate the Mux Switch cells have built in
/// (`2^-11`), so a clickless Mux crossfades at the same speed whatever its selector.
const MUX_SLEW_DEFAULT: f64 = 12.0;

/// Fold a saved / imported `DCinputmuxAlgSlew` node into the clickless Mux it is: a
/// `monoMuxSwSlew` node keeping its selector (none = its select pin). Unless its slew rate was
/// changed: that setting only exists on the slewed index mux, so such a node stays as it is.
pub(crate) fn fold_mux_doc(d: &mut project::NodeDoc) {
    let project::KindDoc::Cell { class } = &d.kind else { return };
    if class != "DCinputmuxAlgSlew" {
        return;
    }
    let repeat = d.repeat.max(sigma100::support::initial_repeat(class));
    let layout = sigma100::support::param_layout(class, repeat);
    if layout.names.len() == d.params.len() {
        let rate = layout.infer(&d.params, params::Ctx::new(FS, repeat));
        if rate.first().is_some_and(|&r| (r - MUX_SLEW_DEFAULT).abs() > 1e-6) {
            return;
        }
    }
    let cases = mux_cases_of(class, repeat);
    d.kind = project::KindDoc::Cell { class: "monoMuxSwSlew".into() };
    d.repeat = mux_repeat_for("monoMuxSwSlew", cases);
    d.params = Vec::new();
    d.controls = Vec::new();
    if d.selector.is_none() {
        d.selector = Some(Selector::pin());
    }
}

/// True if catalog class `class` is the first-order-filter cell (`FistOrderSingle`).
pub(crate) fn is_first_order(class: &str) -> bool {
    class == "FistOrderSingle"
}

/// True if catalog class `class` is the Limiter-with-Indicator cell (`limiterAlg`).
pub(crate) fn is_limiter(class: &str) -> bool {
    class == "limiterAlg"
}

/// Band count for an EQ cell = its param count / 5 (5 biquad coeffs per band).
pub(crate) fn eq_band_count(class: &str) -> usize {
    catalog::params(class).map(|p| p.len() / 5).unwrap_or(0)
}

/// True if the crossover class is a 3-way (low/mid/high) variant, else 2-way.
pub(crate) fn is_three_way(class: &str) -> bool {
    class.contains("3Way")
}

/// A cell's repeat info, but ONLY when the engine can actually generate a grown body for it
/// (`compile::supports_grow`). This keeps the UI from growing cells the compiler would silently
/// fall back to a single unit for (which would leave the extra pins unwired / mis-compiled).
pub(crate) fn grow_info(class: &str) -> Option<&'static sigma100::catalog::Repeat> {
    catalog::repeat(class).filter(|_| compile::supports_grow(class))
}

/// Coeff-param count for a (possibly grown) cell: the engine generates one coeff set per grown unit,
/// so `base × repeat` for a supported growable cell, else the base count.
pub(crate) fn grown_param_len(class: &str, repeat: u16) -> usize {
    if is_crossover(class) {
        return catalog::params(class).map(|p| p.len()).unwrap_or(0);
    }
    sigma100::support::coeff_names(class, repeat).len()
}

/// Do this cell's coeffs default to unity (0 dB / passing) rather than 0?
pub(crate) fn param_unity_default(class: &str) -> bool {
    matches!(
        class,
        "Gain1940AlgNS"
            | "Gain1940Alg"
            | "HWGain1940Alg"
            | "AdjGain1940Alg"
            | "MuteNoSlewAlg"
            | "MuteSWSlewAlg"
            | "StereoMixerAlg"
            | "StereoMixerAlgSlew"
            | "SWGain1940DBAlg"
            | "MultiCtrlSplitter"
            | "MultiCtrlSplitterSLEW"
            | "SingleCtrlSplit"
    )
}

impl Node {
    pub(crate) fn title(&self) -> String {
        match &self.kind {
            Kind::In { mode } => format!(
                "Input ({})",
                match mode {
                    InMode::I2s => "I2S",
                    InMode::Tdm => "TDM",
                }
            ),
            // A named output / cell shows its name (Properties ▸ Name); the route / class stays
            // visible in the Properties panel.
            Kind::Out { digout } if !self.label.is_empty() => {
                format!("{}: {}", self.label, digout_name(*digout))
            }
            Kind::Out { digout } => format!("Output: {}", digout_name(*digout)),
            Kind::Group if self.label.is_empty() && self.switch.is_some() => "Switch / Case".to_string(),
            Kind::Group if self.label.is_empty() => "Sub-diagram".to_string(),
            Kind::Group => self.label.clone(),
            Kind::PortIn { slot } | Kind::PortOut { slot } if self.label.is_empty() => {
                let dir = if matches!(self.kind, Kind::PortIn { .. }) { "In" } else { "Out" };
                format!("{dir} {}", slot + 1)
            }
            Kind::PortIn { .. } | Kind::PortOut { .. } => self.label.clone(),
            Kind::Cell(_) if !self.label.is_empty() => self.label.clone(),
            Kind::Cell(n) if self.is_native_placeholder() => {
                format!("{} (unsupported)", n.strip_prefix(sigma100::native::PREFIX).unwrap_or(n))
            }
            Kind::Cell(_) if self.native.is_some() => {
                crate::native::native_title(self.native.as_ref().unwrap())
            }
            Kind::Cell(n) if is_multiband_eq(n) => "Parametric EQ".to_string(),
            Kind::Cell(n) if is_aux_adc_input(n) => {
                let ch = self.params.first().copied().unwrap_or(0.0) as u16;
                format!("Aux ADC in {ch}")
            }
            Kind::Cell(n) if is_gpio_input(n) => {
                let pin = self.params.first().copied().unwrap_or(0.0) as u16;
                format!("GPIO in MP{pin}")
            }
            Kind::Cell(n) => cell_title(n),
        }
    }
    pub(crate) fn size(&self) -> Vec2 {
        let rows = self.ins.max(self.outs).max(1);
        // A switch shows a row of case tabs under its pins.
        let tabs = if self.switch.is_some() { SWITCH_TABS_H } else { 0.0 };
        Vec2::new(self.w, 34.0 + 16.0 * rows as f32 + tabs)
    }
    pub(crate) fn rect(&self) -> Rect {
        Rect::from_min_size(self.pos, self.size())
    }
    pub(crate) fn in_pin_pos(&self, i: usize) -> Pos2 {
        let r = self.rect();
        Pos2::new(r.left(), r.top() + 34.0 + 16.0 * i as f32)
    }
    pub(crate) fn out_pin_pos(&self, i: usize) -> Pos2 {
        let r = self.rect();
        Pos2::new(r.right(), r.top() + 34.0 + 16.0 * i as f32)
    }

    /// (short label drawn by the pin, hover tooltip) describing what a pin carries.
    pub(crate) fn pin_meta(&self, is_input: bool, p: usize) -> (String, String) {
        match &self.kind {
            // Input outputs are the ADAU1701 serial-input read positions (ser_port), 0-indexed —
            // matching SigmaStudio's channel numbering. ch0/ch1 are the ADC stereo pair by default.
            // ADAU1701 core inputs (ser_port reads). I2S default routing: ch0/1 = the two analog
            // ADCs, then the 4 SDATA_IN serial pins as L/R pairs. (TDM/other routings differ — the
            // physical source per channel is ultimately set by the serial-input register.)
            Kind::In { mode } => {
                // Compact on-node label (block is narrow); full detail in the tooltip.
                let (name, sig) = match p {
                    0 => ("ADC0 L".to_string(), "ADC0 - left analog line-in".to_string()),
                    1 => ("ADC1 R".to_string(), "ADC1 - right analog line-in".to_string()),
                    _ => {
                        let s = p - 2; // serial channel index
                        match mode {
                            InMode::I2s => {
                                let (pin, lr, side) = (
                                    s / 2,
                                    if s.is_multiple_of(2) { "L" } else { "R" },
                                    if s.is_multiple_of(2) { "Left" } else { "Right" },
                                );
                                (
                                    format!("SDIN{pin} {lr}"),
                                    format!("SDATA_IN{pin} {side} - I2S serial audio input"),
                                )
                            }
                            InMode::Tdm => (
                                format!("SDIN0 s{s}"),
                                format!("SDATA_IN0 TDM slot {s} - time-multiplexed serial input"),
                            ),
                        }
                    }
                };
                let modestr = match mode {
                    InMode::I2s => "I2S (2 ch/pin, L/R)",
                    InMode::Tdm => "TDM (slots on one pin)",
                };
                (
                    name,
                    format!("Input channel {p} (ser_port read {p}).\n{sig}.\nMode: {modestr}. Physical source is set by the ADAU1701 serial-input register."),
                )
            }
            Kind::Out { digout } => {
                ("sig".into(), format!("Signal routed to {} (digout[{}])", digout_name(*digout), digout))
            }
            Kind::PortIn { .. } => ("".into(), "Signal entering the sub-diagram".into()),
            Kind::PortOut { .. } => ("".into(), "Signal leaving the sub-diagram".into()),
            Kind::Group if is_input && p < self.switch.as_ref().map_or(0, |d| d.in_offset()) => {
                let n = self.switch.as_ref().map_or(0, |d| d.cases.len());
                (
                    "Case".into(),
                    format!(
                        "Case selector: the case index as an integer in 28.0 format (0 = the first case, \
                         up to {}), as SigmaStudio's index multiplexers take it",
                        n.saturating_sub(1)
                    ),
                )
            }
            Kind::Group => {
                let p = if is_input { p - self.switch.as_ref().map_or(0, |d| d.in_offset()) } else { p };
                let labels = if is_input { &self.port_labels.0 } else { &self.port_labels.1 };
                let label = labels
                    .get(p)
                    .cloned()
                    .unwrap_or_else(|| format!("{} {}", if is_input { "In" } else { "Out" }, p + 1));
                let tip = format!("Sub-diagram {} port “{label}”", if is_input { "input" } else { "output" });
                (label, tip)
            }
            // Index muxes: the select pin, then the (named) inputs; the panel's choice is marked.
            Kind::Cell(n) if is_index_mux(n) && is_input => {
                let pn = App::engine_pin(self, is_input, p);
                if p < self.select_shown() {
                    return (
                        "Select".into(),
                        format!(
                            "Source select: the input index as an integer in 28.0 format (0 = the first \
                             input) (P{pn})"
                        ),
                    );
                }
                let q = p - self.select_shown();
                let (k, ch) = (q / mux_width(n), q % mux_width(n));
                let mut name = self.mux_input_name(k);
                if mux_width(n) == 2 {
                    name.push_str(if ch == 0 { " L" } else { " R" });
                }
                let sel = self.selector.as_ref().filter(|s| s.mode == SelectorMode::Panel);
                let active = sel.is_some_and(|s| s.active as usize == k);
                let label = if active { format!("▶ {name}") } else { name.clone() };
                let state = if active { ", the selected input" } else { "" };
                (label, format!("{n} input {} “{name}”{state} (P{pn})", k + 1))
            }
            Kind::Cell(n) if sigma100::native::is_native(n) => {
                let pn = App::engine_pin(self, is_input, p);
                let side = if is_input { "input" } else { "output" };
                let label = self
                    .native
                    .as_ref()
                    .and_then(|b| {
                        let (ins, outs) = b.generator().pins();
                        (if is_input { ins } else { outs }).get(p).cloned()
                    })
                    .unwrap_or_else(|| format!("{} {}", if is_input { "In" } else { "Out" }, p + 1));
                let title = self.title();
                (label.clone(), format!("{title} {side}: {label} (P{pn})"))
            }
            Kind::Cell(n) if is_multiband_eq(n) => {
                let pn = App::engine_pin(self, is_input, p);
                if is_input {
                    ("In".to_string(), format!("Parametric EQ input (P{pn})"))
                } else {
                    ("Out".to_string(), format!("Parametric EQ output (P{pn})"))
                }
            }
            Kind::Cell(n) => {
                let side = if is_input { "input" } else { "output" };
                let pn = App::engine_pin(self, is_input, p);
                let (ins, outs) = catalog::pin_names(n);
                let labels = if is_input { ins } else { outs };
                // real pin label from ADICtrls PinNameAtt where available, else P<n>
                let label = labels.get(p).filter(|s| !s.is_empty()).map(|s| s.to_string());
                // A multi-channel crossover repeats the mono cell's pins per channel (inputs, then
                // each channel's bands): its band label plus the channel number.
                if is_crossover(n) && self.repeat >= 2 && !labels.is_empty() {
                    let (ch, base) =
                        if is_input { (p, labels[0]) } else { (p / labels.len(), labels[p % labels.len()]) };
                    // The full band name: `short_pin` would cut "Mid-Band Out" to a bare "Out".
                    return (
                        format!("{base} {}", ch + 1),
                        format!("{n} {side}: {base}, channel {} (P{pn})", ch + 1),
                    );
                }
                // Growable cells fan out beyond their single template pin label: number the grown
                // side "In N"/"Out N" (reusing the base label where the catalog names just one pin).
                let grows_here = grow_info(n).is_some_and(|r| match r.dir {
                    catalog::RepeatDir::Inputs => is_input,
                    catalog::RepeatDir::Outputs => !is_input,
                    catalog::RepeatDir::Channels => true,
                });
                if grows_here {
                    let base = label.as_deref().map(short_pin).unwrap_or_else(|| {
                        if is_input {
                            "In".into()
                        } else {
                            "Out".into()
                        }
                    });
                    return (format!("{base} {}", p + 1), format!("{n} {side} {} (P{pn})", p + 1));
                }
                match label {
                    // on the node, drop a redundant single-word prefix on "<X> In/Out"
                    // (e.g. "Filter In" -> "In"); keep the full name in the tooltip.
                    Some(l) => (short_pin(&l), format!("{n} {side}: {l} (P{pn})")),
                    // no catalog label: number within this side ("In 2"), or just "In" if it's the only one
                    None => {
                        let base = if is_input { "In" } else { "Out" };
                        let count = if is_input { self.ins } else { self.outs };
                        let short = if count > 1 { format!("{base} {}", p + 1) } else { base.to_string() };
                        (short.clone(), format!("{n} {side} {short} (P{pn})"))
                    }
                }
            }
        }
    }
}

/// The free position closest to `want` (top-left) for a box of `size`: scans outward on a grid until
/// the box, padded by a margin, overlaps none of `others`.
pub(crate) fn free_spot(want: Pos2, size: Vec2, others: &[Rect]) -> Pos2 {
    const STEP: f32 = 24.0;
    const MARGIN: f32 = 16.0;
    let fits = |p: Pos2| {
        let r = Rect::from_min_size(p, size).expand(MARGIN);
        others.iter().all(|o| !o.intersects(r))
    };
    for ring in 0..60i32 {
        let mut best: Option<(f32, Pos2)> = None;
        for dx in -ring..=ring {
            for dy in -ring..=ring {
                if dx.abs() != ring && dy.abs() != ring {
                    continue; // only the ring's perimeter
                }
                let p = want + Vec2::new(dx as f32 * STEP, dy as f32 * STEP);
                let d = (p - want).length_sq();
                if fits(p) && best.is_none_or(|(bd, _)| d < bd) {
                    best = Some((d, p));
                }
            }
        }
        if let Some((_, p)) = best {
            return p;
        }
    }
    want
}

/// A pin address on the canvas: (node index, pin index within its side).
pub(crate) type PinAddr = (usize, usize);

pub(crate) struct Wire {
    pub(crate) from: PinAddr, // an OUTPUT pin
    pub(crate) to: PinAddr,   // an INPUT pin
    pub(crate) elbow: bool,   // false = straight diagonal; true = 90° right-angle routing
    // Elbow position as a RATIO (0..1) of the vertical segment's X between the two pins
    // (None = auto-centred at 0.5). Storing a ratio — not an absolute X — keeps the elbow
    // proportionally placed when either attached node moves. Draggable on the canvas.
    pub(crate) bend: Option<f32>,
    // Explicit 90° route in world coordinates, alternating x, y, x, … (odd count): see
    // `route::ortho_points`. Empty = one vertical placed by `bend`. Absolute rather than a ratio
    // because several corners have no natural span to be proportional to; moving both ends together
    // translates it (`App::translate_routes`).
    pub(crate) route: Vec<f32>,
}

impl App {
    /// Click-to-add: place the node at a free spot near the centre of the visible canvas (before the
    /// canvas has been drawn, fall back to a staggered default position).
    pub(crate) fn add_node(&mut self, kind: Kind) {
        let n = self.nodes.len() as f32;
        let fallback = Pos2::new(360.0 + 20.0 * (n % 6.0), 120.0 + 24.0 * (n % 6.0));
        let Some(view) = self.canvas_view else {
            self.add_node_at(kind, fallback);
            return;
        };
        let centre = ((view.center() - (view.min + self.pan)) / self.zoom).to_pos2();
        self.add_node_at(kind, centre);
        let i = self.nodes.len() - 1;
        // Measure the real width now (it's otherwise only measured next frame), so a wide block
        // doesn't land on a neighbour.
        if let Some(ctx) = self.egui_ctx.clone() {
            self.nodes[i].w = node_width(&ctx, &self.nodes[i]);
        }
        let size = self.nodes[i].size();
        let others: Vec<Rect> = self.nodes[..i].iter().map(|n| n.rect()).collect();
        self.nodes[i].pos = free_spot(centre - size / 2.0, size, &others);
    }

    /// Create a node with its top-left at `pos` (world coords); selects it.
    pub(crate) fn add_node_at(&mut self, kind: Kind, pos: Pos2) {
        // Growable cells start at their minimum repeat-unit count (e.g. AdderAlg = 2 inputs); others
        // carry repeat = 0 (not applicable). ins/outs are derived from it below (see `repeat_pins`).
        let repeat = match &kind {
            Kind::Cell(n) if !is_multiband_eq(n) => grow_info(n).map(|r| r.min).unwrap_or(0),
            _ => 0,
        };
        let (ins, outs) = node_pins(&kind, repeat);
        let params = match &kind {
            // synthetic cell has no catalog params (its coeffs are engine-generated at compile).
            Kind::Cell(n) if is_multiband_eq(n) => vec![],
            // aux-ADC input: params[0] = channel (0..3); default channel 0.
            // GPIO input: MP2 (a GPIO input in the default hardware configuration; MP0/MP1 are
            // serial inputs); aux ADC: channel 0.
            Kind::Cell(n) if is_gpio_input(n) => vec![2.0],
            Kind::Cell(n) if is_hw_input(n) => vec![0.0],
            // one coeff set per grown unit; gain/mute/mixer/splitter coeffs default to unity.
            Kind::Cell(n) => {
                let d = if param_unity_default(n) { 1.0 } else { 0.0 };
                vec![d; grown_param_len(n, repeat)]
            }
            _ => vec![],
        };
        let w = if matches!(kind, Kind::In { .. }) { 108.0 } else { 150.0 };
        // Crossover cells get a graphical design initialised from the class (2-way vs 3-way).
        let xover = match &kind {
            Kind::Cell(n) if is_crossover(n) => Some(CrossoverDesign::new(is_three_way(n))),
            _ => None,
        };
        // EQ-family cells get a parametric-EQ design (band count from the param layout).
        let eq = match &kind {
            Kind::Cell(n) if is_eq(n) => Some(EqDesign::new(eq_band_count(n))),
            _ => None,
        };
        // First-order cells get a first-order-filter design.
        let fo = match &kind {
            Kind::Cell(n) if is_first_order(n) => Some(FoDesign::new()),
            _ => None,
        };
        // Synthetic multi-band EQ starts with 3 flat bands.
        let mbeq = match &kind {
            Kind::Cell(n) if is_multiband_eq(n) => Some(EqDesign::new(3)),
            _ => None,
        };
        // Limiter cells get a real-unit design with working defaults (so it compiles + limits
        // sensibly instead of muting on all-zero coeffs).
        let lim = match &kind {
            Kind::Cell(n) if is_limiter(n) => Some(LimiterDesign::new()),
            _ => None,
        };
        let mut params = params;
        // Seed the param RAM from the default EQ design so the cell compiles with a sensible
        // (flat) response even before the user touches the editor.
        if let Some(d) = &eq {
            Self::write_eq_params(&mut params, d);
        }
        // Seed first-order params from its default (flat / passthrough-ish) design.
        if let Some(d) = &fo {
            Self::write_fo_params(&mut params, d);
        }
        let mut node = Node {
            id: self.next_id,
            kind,
            pos,
            params,
            ins,
            outs,
            w,
            xover,
            eq,
            fo,
            mbeq,
            lim,
            controls: Vec::new(),
            tables: Vec::new(),
            max_delay: None,
            curve: None,
            gcurve: None,
            curve_breakpoints: false,
            repeat,
            parent: self.scope_parent(),
            case: self.scope_case(),
            label: String::new(),
            port_slots: None,
            port_labels: Default::default(),
            switch: None,
            selector: None,
            input_labels: Vec::new(),
            native: None,
            native_raw: None,
        };
        // A native block starts with its default settings; its pins and parameters follow them.
        if let Kind::Cell(n) = &node.kind {
            node.native = sigma100::native::NativeBlock::default_for(n, 1);
        }
        node.refresh_native();
        let input = matches!(node.kind, Kind::PortIn { .. });
        if let Kind::PortIn { slot } | Kind::PortOut { slot } = &mut node.kind {
            *slot = self.next_port_slot(node.parent, input);
        }
        node.curve = default_curve(&node);
        node.gcurve = default_general_curve(&node);
        // SigmaStudio's defaults for schema-driven cells (unity gains, passing mutes, flat curves,
        // pass-through biquads, the limiter's fixed curve).
        node.seed_defaults();
        node.sanitize_selector();
        self.nodes.push(node);
        self.sel_nodes = vec![self.nodes.len() - 1];
        self.sel_wires.clear();
        self.next_id += 1;
    }

    /// Set crossover node `i`'s channel count to `channels` (clamped to 1 ..=
    /// [`filter::CROSSOVER_MAX_CHANNELS`]; 1 = SigmaStudio's mono cell, stored as repeat 0). The
    /// channels share the node's one design. Inputs are one per channel and outputs are grouped by
    /// channel, so a remaining channel's pins keep their index: only wires to dropped channels go.
    pub(crate) fn set_crossover_channels(&mut self, i: usize, channels: u16) {
        let Some(Kind::Cell(class)) = self.nodes.get(i).map(|n| n.kind.clone()) else { return };
        if self.nodes[i].xover.is_none() {
            return;
        }
        let channels = channels.clamp(1, filter::CROSSOVER_MAX_CHANNELS);
        let repeat = if channels >= 2 { channels } else { 0 };
        let (ins, outs) = sigma100::support::pin_counts(&class, repeat);
        let n = &mut self.nodes[i];
        (n.repeat, n.ins, n.outs) = (repeat, ins, outs);
        self.wires.retain(|w| !((w.to.0 == i && w.to.1 >= ins) || (w.from.0 == i && w.from.1 >= outs)));
        self.sel_wires.clear();
    }

    /// Set node `i`'s repeat count to `new` (clamped to the cell's `[min, max]`), re-derive its
    /// `ins`/`outs` from the count + direction, and prune any wires that now reference a removed pin
    /// on the grown side (an input pin >= new `ins`, or an output pin >= new `outs`). No-op if the
    /// node isn't a growable cell. Called by the Add/Remove controls in the Properties panel.
    pub(crate) fn apply_repeat(&mut self, i: usize, new: u16) {
        if i >= self.nodes.len() {
            return;
        }
        let Kind::Cell(class) = self.nodes[i].kind.clone() else {
            return;
        };
        let Some(r) = grow_info(&class) else {
            return;
        };
        let (lo, hi) = compile::repeat_bounds(&class).unwrap_or((r.min, r.max));
        let clamped = new.clamp(lo, hi);
        let (ins, outs) = sigma100::support::pin_counts(&class, clamped);
        let old_layout = self.nodes[i].layout();
        self.nodes[i].repeat = clamped;
        self.nodes[i].ins = ins;
        self.nodes[i].outs = outs;
        // Coefficients follow SigmaStudio's own layout for the new unit count (per-unit names, or
        // one coefficient shared by every unit): carry over what still exists, default the rest.
        if old_layout.is_some() {
            self.nodes[i].relayout(old_layout);
        } else {
            let want = grown_param_len(&class, clamped);
            let d = if param_unity_default(&class) { 1.0 } else { 0.0 };
            self.nodes[i].params.resize(want, d);
        }
        // An index mux's selector follows its input count (and its select pin may be hidden).
        self.nodes[i].sanitize_selector();
        let ins = self.nodes[i].ins;
        // Drop wires attached to now-removed pins on this node (grown side shrank).
        self.wires.retain(|w| !((w.to.0 == i && w.to.1 >= ins) || (w.from.0 == i && w.from.1 >= outs)));
    }

    /// Size each block to fit its (abbreviated) title and its pin-label rows, so long friendly
    /// names no longer overflow. Measured in world units at zoom 1 (draw scales it uniformly).
    pub(crate) fn relayout_widths(&mut self, ctx: &egui::Context) {
        for n in &mut self.nodes {
            n.w = node_width(ctx, n);
        }
    }

    /// The readback kind for an engine cell's output-pin ordinal (1-based `pins_out` order), if it's a
    /// live-meter tap. Falls back to `Signal` if the kind isn't recorded (shouldn't happen).
    pub(crate) fn readback_kind(&self, cell: u32, out_ordinal: u16) -> compile::ReadbackKind {
        self.meter_kinds.get(&(cell, out_ordinal)).copied().unwrap_or(compile::ReadbackKind::Signal)
    }

    /// Map a canvas node + side-pin index to the engine's 1-based running P-index.
    /// Engine pin number for the node's `pin`-th input or output. Catalog cells use SigmaStudio's
    /// own `_P{n}` layout (growable-input cells put the output first); boundary cells number
    /// inputs first.
    pub(crate) fn engine_pin(node: &Node, is_input: bool, pin: usize) -> u16 {
        if let Some(&(_, p)) = Self::mux_pins(node, is_input, pin).first() {
            return p;
        }
        match &node.kind {
            // Native blocks number their inputs first, then their outputs (`native::lower` relies on
            // it); their pin counts come from their settings, not a class-wide layout.
            Kind::Cell(class) if sigma100::native::is_native(class) && is_input => (pin + 1) as u16,
            Kind::Cell(class) if sigma100::native::is_native(class) => (node.ins + pin + 1) as u16,
            Kind::Cell(class) => sigma100::support::schematic_pin(class, node.repeat, is_input, pin),
            _ if is_input => (pin + 1) as u16,
            _ => (node.ins + pin + 1) as u16,
        }
    }

    /// The emitted cells' pins behind visible pin `pin` of a multiplexer node: (index among the
    /// node's mux cells, engine pin). A shown select pin reaches every cell; empty for other nodes.
    pub(crate) fn mux_pins(node: &Node, is_input: bool, pin: usize) -> Vec<(usize, u16)> {
        let (Some(class), Some((m, _))) = (node.index_mux(), node.mux_emit()) else { return Vec::new() };
        if !is_input {
            let (c, o) = m.output(pin);
            return vec![(c, m.pin(false, o))];
        }
        let shown = node.select_shown();
        if pin < shown {
            return if m.select { (0..m.cells).map(|c| (c, m.pin(true, 0))).collect() } else { Vec::new() };
        }
        let w = mux_width(class);
        let (c, o) = m.data((pin - shown) / w, (pin - shown) % w);
        vec![(c, m.pin(true, o))]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_cell_shows_raw_p_pin_labels() {
        let cfg = std::env::temp_dir().join(format!("adau-editor-test-pins-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &cfg);
        let mut app = App::new();
        for e in catalog_entries() {
            app.add_node_at(Kind::Cell(e.class.clone()), Pos2::ZERO);
            let n = app.nodes.last().unwrap();
            for (is_input, count) in [(true, n.ins), (false, n.outs)] {
                for p in 0..count {
                    let label = n.pin_meta(is_input, p).0;
                    let raw = label
                        .strip_prefix('P')
                        .is_some_and(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()));
                    assert!(!raw && !label.is_empty(), "{}: pin {p} label {label:?}", e.class);
                }
            }
        }
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// One input channel wired into two EQs: both EQs must hear it. Their delay-line inputs share
    /// one delay line (as SigmaStudio compiles it), so each EQ's x[n] tap reads the word the serial
    /// input writes — before the fix the first EQ read a word nothing wrote.
    #[test]
    fn one_input_feeding_two_eqs_reaches_both() {
        let cfg = std::env::temp_dir().join(format!("adau-editor-test-fanout-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &cfg);
        let mut app = App::new();
        app.reset_document();
        app.add_node_at(Kind::In { mode: InMode::I2s }, Pos2::ZERO);
        for d in [8u16, 9] {
            app.add_node_at(Kind::Cell("EQ1940Single".into()), Pos2::ZERO);
            let eq = app.nodes.len() - 1;
            app.add_node_at(Kind::Out { digout: d }, Pos2::ZERO);
            let out = app.nodes.len() - 1;
            app.wires.push(Wire { from: (0, 0), to: (eq, 0), elbow: false, bend: None, route: Vec::new() });
            app.wires.push(Wire { from: (eq, 0), to: (out, 0), elbow: false, bend: None, route: Vec::new() });
        }
        let prog = compile::compile_ic(&app.build_ic()).expect("compiles");
        let _ = std::fs::remove_dir_all(cfg);

        let words: Vec<sigma100::word::Word> =
            prog.program.iter().map(|&w| sigma100::word::Word::decode(w)).collect();
        let written: Vec<u16> = words
            .iter()
            .filter(|w| {
                w.reg_dest == sigma100::word::reg_dest::DATA && w.mux == sigma100::word::mux::SER_PORT
            })
            .map(|w| w.data_addr)
            .collect();
        // Each EQ's B0 coefficient multiplies its x[n] word.
        let b0: Vec<u16> =
            prog.spi_map.iter().filter(|(name, _)| name.contains("0B1")).map(|&(_, a)| a + 512).collect();
        assert_eq!(b0.len(), 2, "{:?}", prog.spi_map);
        for c in b0 {
            let tap = words.iter().find(|w| w.coeff_addr == c).expect("B0 tap");
            assert!(
                written.contains(&tap.data_addr),
                "EQ x[n] at data[{}] is not the input's word {written:?}",
                tap.data_addr
            );
        }
    }

    /// Every cell the toolbox offers as working must compile when fully wired through the editor's
    /// own pin mapping (guards the editor ↔ SigmaStudio `_P{n}` numbering contract).
    #[test]
    fn every_supported_cell_compiles_when_wired_in_the_editor() {
        let cfg = std::env::temp_dir().join(format!("adau-editor-test-wire-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &cfg);
        let mut app = App::new();
        let mut failures = vec![];
        for e in catalog_entries() {
            if !sigma100::support::cell_status(&e.class).is_ok() {
                continue;
            }
            app.reset_document();
            app.add_node_at(Kind::In { mode: InMode::I2s }, Pos2::ZERO);
            app.add_node_at(Kind::Cell(e.class.clone()), Pos2::ZERO);
            let (ins, outs) = (app.nodes[1].ins, app.nodes[1].outs);
            for i in 0..ins {
                app.wires.push(Wire {
                    from: (0, i % IN_CHANNELS),
                    to: (1, i),
                    elbow: false,
                    bend: None,
                    route: Vec::new(),
                });
            }
            for o in 0..outs.min(12) {
                app.add_node_at(Kind::Out { digout: o as u16 }, Pos2::ZERO);
                let out = app.nodes.len() - 1;
                app.wires.push(Wire {
                    from: (1, o),
                    to: (out, 0),
                    elbow: false,
                    bend: None,
                    route: Vec::new(),
                });
            }
            if let Err(err) = compile::compile_ic(&app.build_ic()) {
                failures.push(format!("{}: {err}", e.class));
            }
        }
        let _ = std::fs::remove_dir_all(cfg);
        assert!(failures.is_empty(), "{} cells fail when wired:\n{}", failures.len(), failures.join("\n"));
    }

    #[test]
    fn free_spot_avoids_existing_boxes() {
        let size = Vec2::new(150.0, 60.0);
        let want = Pos2::new(100.0, 100.0);
        assert_eq!(free_spot(want, size, &[]), want);
        let blocker = Rect::from_min_size(want, size);
        let p = free_spot(want, size, &[blocker]);
        assert!(!Rect::from_min_size(p, size).intersects(blocker));
        assert!((p - want).length() < 200.0, "should stay near the requested spot, got {p:?}");
    }

    fn test_app(tag: &str) -> (App, std::path::PathBuf) {
        let cfg = std::env::temp_dir().join(format!("adau-editor-test-{tag}-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &cfg);
        (App::new(), cfg)
    }

    #[test]
    fn new_cells_start_at_sigmastudio_defaults() {
        let (mut app, cfg) = test_app("defaults");
        app.add_node_at(Kind::Cell("Gain1940AlgNS".into()), Pos2::ZERO);
        let n = app.nodes.last().unwrap();
        assert_eq!(n.controls, vec![0.0], "0 dB");
        assert_eq!(n.params, vec![1.0]);

        app.add_node_at(Kind::Cell("limiterAlg".into()), Pos2::ZERO);
        let n = app.nodes.last().unwrap();
        assert_eq!(n.controls, vec![0.0, 50.0, 12.0], "threshold dB, RMS TC dB/s, decay");
        assert_eq!(n.params[13], 2f64.powi(-12), "decay = 2^-12");
        assert_eq!(n.params[8], 3.0, "fixed curve constant comp1");
        let _ = std::fs::remove_dir_all(cfg);
    }

    #[test]
    fn editing_a_control_recomputes_params() {
        let (mut app, cfg) = test_app("edit");
        app.add_node_at(Kind::Cell("SWGain1940DBAlg".into()), Pos2::ZERO);
        let i = app.nodes.len() - 1;
        app.nodes[i].controls = vec![-6.0, 10.0];
        app.nodes[i].apply_controls();
        let names = catalog::params("SWGain1940DBAlg").unwrap();
        let at = |n: &str| app.nodes[i].params[names.iter().position(|x| x == n).unwrap()];
        assert!((at("target") - 10f64.powf(-6.0 / 20.0)).abs() < 1e-12);
        assert_eq!(at("step"), 2f64.powi(-10));
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// SigmaStudio's multi-channel mute has ONE mute coefficient for every channel: one control.
    #[test]
    fn grown_mute_shares_one_control() {
        let (mut app, cfg) = test_app("grow");
        app.add_node_at(Kind::Cell("MuteNoSlewAlg".into()), Pos2::ZERO);
        let i = app.nodes.len() - 1;
        assert!(grow_info("MuteNoSlewAlg").is_some(), "mute is channel-growable");
        app.apply_repeat(i, 3);
        assert_eq!(app.nodes[i].controls, vec![0.0], "one control");
        assert_eq!(app.nodes[i].params, vec![1.0], "one coefficient, passing");
        app.nodes[i].controls[0] = 1.0;
        app.nodes[i].apply_controls();
        assert_eq!(app.nodes[i].params, vec![0.0], "all channels muted");
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// A multiple-control mixer has one gain per input, named per input by SigmaStudio (`_2`,
    /// `_3`, …): each fader lands on its own coefficient, and growing keeps existing gains.
    #[test]
    fn grown_mixer_gains_map_per_input_and_survive_regrowth() {
        let (mut app, cfg) = test_app("mixer");
        app.add_node_at(Kind::Cell("MultCtrlMixer1940Alg".into()), Pos2::ZERO);
        let i = app.nodes.len() - 1;
        app.apply_repeat(i, 3);
        let layout = app.nodes[i].layout().unwrap();
        assert_eq!(layout.names, ["_2", "_3", "_4"]);
        app.nodes[i].controls = vec![0.0, -6.0, -20.0];
        app.nodes[i].apply_controls();
        let db = |v: f64| 20.0 * v.log10();
        let p = app.nodes[i].params.clone();
        assert!(
            db(p[0]).abs() < 1e-9 && (db(p[1]) + 6.0).abs() < 1e-9 && (db(p[2]) + 20.0).abs() < 1e-9,
            "{p:?}"
        );
        app.apply_repeat(i, 4);
        assert_eq!(app.nodes[i].controls[..3], [0.0, -6.0, -20.0], "existing gains kept");
        assert_eq!(app.nodes[i].params.len(), 4);
        assert!((db(app.nodes[i].params[2]) + 20.0).abs() < 1e-9);
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// The 8-channel X mixer is named `{input}{output}`: growing outputs interleaves, so values must
    /// follow names, not positions.
    #[test]
    fn x_mixer_crosspoints_follow_sigmastudio_names() {
        let (mut app, cfg) = test_app("xmix");
        app.add_node_at(Kind::Cell("EightChanXMixer1940Alg".into()), Pos2::ZERO);
        let i = app.nodes.len() - 1;
        app.apply_repeat(i, 2);
        let layout = app.nodes[i].layout().unwrap();
        let ctrls = sigma100::params::controls("EightChanXMixer1940Alg");
        // Input 2 ("10"/"11") → output 2 is the second instance of the "10" control.
        let k = ctrls
            .iter()
            .position(|c| {
                sigma100::params::schema("EightChanXMixer1940Alg").unwrap().coeffs[c.coeff].name == "10"
            })
            .unwrap();
        let v = layout.value_index(k, 1);
        let before = app.nodes[i].params.clone();
        app.nodes[i].controls[v] = -12.0;
        app.nodes[i].apply_controls();
        let p = layout.names.iter().position(|n| n == "11").unwrap();
        assert!((20.0 * app.nodes[i].params[p].log10() + 12.0).abs() < 1e-9);
        for (q, (a, b)) in before.iter().zip(&app.nodes[i].params).enumerate() {
            if q != p {
                assert_eq!(a, b, "crosspoint {} untouched", layout.names[q]);
            }
        }
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// Delay cells carry their delay-line length into the compiled schematic.
    #[test]
    fn delay_length_reaches_the_compiler() {
        let (mut app, cfg) = test_app("delay");
        app.reset_document();
        app.add_node_at(Kind::In { mode: InMode::I2s }, Pos2::ZERO);
        app.add_node_at(Kind::Cell("MultCtrlDelGrowAlg".into()), Pos2::ZERO);
        app.add_node_at(Kind::Out { digout: 8 }, Pos2::ZERO);
        app.wires.push(Wire { from: (0, 0), to: (1, 0), elbow: false, bend: None, route: Vec::new() });
        app.wires.push(Wire { from: (1, 0), to: (2, 0), elbow: false, bend: None, route: Vec::new() });
        let short = compile::compile_ic(&app.build_ic()).unwrap().data_used;
        app.nodes[1].max_delay = Some(1000);
        let long = compile::compile_ic(&app.build_ic()).unwrap().data_used;
        assert_eq!(long - short, 999);
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// With no reserve set, the delay line grows to fit the Delay (a 10 ms delay is never cut
    /// short); a larger reserve is kept, a smaller one is grown, and only the Delay param differs
    /// while the Delay stays within the reserve (live tuning stays param-only).
    #[test]
    fn delay_line_follows_the_delay() {
        let (mut app, cfg) = test_app("delay_auto");
        app.reset_document();
        app.add_node_at(Kind::In { mode: InMode::I2s }, Pos2::ZERO);
        app.add_node_at(Kind::Cell("MultCtrlDelGrowAlg".into()), Pos2::ZERO);
        app.add_node_at(Kind::Out { digout: 8 }, Pos2::ZERO);
        app.wires.push(Wire { from: (0, 0), to: (1, 0), elbow: false, bend: None, route: Vec::new() });
        app.wires.push(Wire { from: (1, 0), to: (2, 0), elbow: false, bend: None, route: Vec::new() });
        let base = compile::compile_ic(&app.build_ic()).unwrap().data_used;
        let set_delay = |app: &mut App, samples: f64| {
            app.nodes[1].controls[0] = samples;
            app.nodes[1].apply_controls();
        };
        set_delay(&mut app, 480.0);
        assert_eq!(app.nodes[1].max_delay, None);
        assert_eq!(app.nodes[1].delay_reserve(), 480);
        assert_eq!(app.nodes[1].params[0] * f64::from(1u32 << 23), 480.0); // a 28.0 word
        assert_eq!(compile::compile_ic(&app.build_ic()).unwrap().data_used - base, 479);

        app.nodes[1].max_delay = Some(1000);
        let at_480 = compile::compile_ic(&app.build_ic()).unwrap();
        set_delay(&mut app, 900.0);
        let at_900 = compile::compile_ic(&app.build_ic()).unwrap();
        assert_eq!(at_900.data_used - base, 999);
        assert!(at_480.same_layout(&at_900), "a change within the reserve must be param-only");

        set_delay(&mut app, 1500.0);
        assert_eq!(app.nodes[1].delay_reserve(), 1500);
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// A standard compressor's curve settings regenerate its whole 34-word table.
    #[test]
    fn std_compressor_curve_drives_the_table() {
        let (mut app, cfg) = test_app("comp");
        app.add_node_at(Kind::Cell("StdRMSCompressorAlg_2ndGen".into()), Pos2::ZERO);
        let i = app.nodes.len() - 1;
        assert!(app.nodes[i].curve.is_some());
        let curve =
            sigma100::curves::StdCompressorCurve { threshold_db: -20.0, ratio: 4.0, ..Default::default() };
        app.nodes[i].curve = Some(curve);
        app.nodes[i].apply_controls();
        let want = curve.table(0.0);
        assert_eq!(app.nodes[i].params[0], want[0]);
        assert_eq!(app.nodes[i].params[1], want[1]);
        assert_eq!(app.nodes[i].tables, vec![want[2..].to_vec()]);
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// Every free-form compressor cell (peak, general, combo, full-range, hi-res) starts with
    /// SigmaStudio's default curve, and its curve settings regenerate the whole packed table:
    /// head words in the named coefficients, the rest in the first table block, and it compiles.
    #[test]
    fn general_compressor_curves_drive_their_tables() {
        use sigma100::curves::GeneralCurve;
        let (mut app, cfg) = test_app("gcurve");
        let classes: Vec<String> = catalog_entries()
            .iter()
            .map(|e| e.class.clone())
            .filter(|c| general_curve_family(c).is_some() && sigma100::support::cell_status(c).is_ok())
            .collect();
        assert!(classes.len() >= 30, "{} curve cells", classes.len());
        for class in &classes {
            app.reset_document();
            app.add_node_at(Kind::Cell(class.clone()), Pos2::ZERO);
            let i = app.nodes.len() - 1;
            let (family, _) = general_curve_family(class).unwrap();
            assert_eq!(
                app.nodes[i].gcurve,
                Some(GeneralCurve::compressor(family, PLACED_THRESHOLD_DB, PLACED_RATIO, false)),
                "{class}"
            );
            let curve = GeneralCurve::compressor(family, -12.0, 100.0, true);
            app.nodes[i].gcurve = Some(curve.clone());
            app.nodes[i].apply_controls();
            let want = curve.table(family).unwrap();
            let n = &app.nodes[i];
            let names = n.layout().unwrap().names;
            let (_, formula) = general_curve_family(class).unwrap();
            let head: Vec<f64> = sigma100::params::schema(class)
                .unwrap()
                .coeffs
                .iter()
                .filter(|c| c.formula.as_deref() == Some(formula))
                .map(|c| n.params[names.iter().position(|x| *x == c.name).unwrap()])
                .collect();
            assert_eq!(head, want[..2].to_vec(), "{class}: head words");
            assert_eq!(n.tables.first().map(|t| &t[..]), Some(&want[2..]), "{class}: table tail");
            // A limiter: well above the threshold the stored gain is far below unity.
            assert!(want.iter().any(|&g| g < 0.5), "{class}: {want:?}");
            app.add_node_at(Kind::In { mode: InMode::I2s }, Pos2::ZERO);
            let (ins, outs) = (app.nodes[i].ins, app.nodes[i].outs);
            let src = app.nodes.len() - 1;
            for k in 0..ins {
                app.wires.push(Wire {
                    from: (src, k % IN_CHANNELS),
                    to: (i, k),
                    elbow: false,
                    bend: None,
                    route: Vec::new(),
                });
            }
            for o in 0..outs {
                app.add_node_at(Kind::Out { digout: o as u16 }, Pos2::ZERO);
                let out = app.nodes.len() - 1;
                app.wires.push(Wire {
                    from: (i, o),
                    to: (out, 0),
                    elbow: false,
                    bend: None,
                    route: Vec::new(),
                });
            }
            compile::compile_ic(&app.build_ic()).unwrap_or_else(|e| panic!("{class}: {e}"));
        }
        let _ = std::fs::remove_dir_all(cfg);
    }

    #[test]
    fn documents_without_controls_recover_them_from_params() {
        let (mut app, cfg) = test_app("legacy");
        app.add_node_at(Kind::Cell("SWGain1940DBAlg".into()), Pos2::ZERO);
        let i = app.nodes.len() - 1;
        app.nodes[i].controls = vec![-12.0, 9.0];
        app.nodes[i].apply_controls();
        let mut doc = app.to_doc();
        let saved_params = doc.nodes.last().unwrap().params.clone();
        doc.nodes.last_mut().unwrap().controls.clear(); // as written before controls existed
        let node = crate::document::node_from_doc(doc.nodes.pop().unwrap());
        assert_eq!(node.params, saved_params, "params are never rewritten on load");
        assert!((node.controls[0] + 12.0).abs() < 1e-6, "{:?}", node.controls);
        assert_eq!(node.controls[1], 9.0);
        let _ = std::fs::remove_dir_all(cfg);
    }
}
