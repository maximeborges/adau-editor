//! Import SigmaStudio `.dspproj` projects (ADAU1701 / Sigma100).
//!
//! A `.dspproj` is a .NET `BinaryFormatter` graph ([`nrbf`]). Every schematic block is a host cell
//! (`ADICtrls.Filter`, `ICInput`, …) holding one or more algorithms (`EQ1940Single`, …) whose pins
//! are named `{I|O}_C{cell}_A{alg}_P{n}` — `n` is SigmaStudio's own pin number, the same numbering
//! as our [`PinRef::pin`]. Links join two pins by id; T-junctions (`TConectionAlg`) are dissolved
//! into their fan-out; board graphics are skipped.
//!
//! Cells come out in SigmaStudio's emission order (topological level from the sources, then cell
//! id), which the compiler relies on for byte-exact output. Parameters are recovered from the
//! cells' stored UI values: the simple control families map onto [`crate::params`] controls,
//! crossovers onto [`filter::Crossover`], EQ sections onto biquads. Cells this compiler can't build
//! import as placeholders (`supported == false`) with a warning.

pub mod nrbf;
pub mod raw;

use crate::curves::{CurveFamily, GeneralCurve, StdCompressorCurve};
use crate::filter::{self, Biquad, CrossoverEdge, CrossoverType, EqBand};
use crate::schematic::{Boundary, CellInstance, Ic, PinRef};
use crate::{params, support};
use nrbf::{num, Graph, Val};
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, HashSet};

/// An imported project.
#[derive(Debug, Clone, Default)]
pub struct Project {
    /// Every imported algorithm, in SigmaStudio's emission order. `cell.id` == index.
    pub cells: Vec<ImportedCell>,
    /// Wires: source (cell index, SigmaStudio pin) → destination (cell index, pin).
    pub wires: Vec<(PinRef, PinRef)>,
    /// ADAU1701 control registers from the IC's snapshot, as `(address, value)`.
    pub registers: Vec<(u16, u32)>,
    /// Anything that didn't import exactly.
    pub warnings: Vec<String>,
    /// SigmaStudio's hierarchy boards (sub-schematics). Their port junctions are already dissolved
    /// into `wires`; this only says which cells were drawn inside which board.
    pub boards: Vec<Board>,
}

/// A hierarchy board (`BaseBoardCell`): a block holding its own schematic.
#[derive(Debug, Clone, Default)]
pub struct Board {
    /// The board's name as shown on its block.
    pub name: String,
    /// Position of the board's block on the schematic it sits in.
    pub pos: (f32, f32),
    /// The board this one is drawn inside (index into [`Project::boards`]).
    pub parent: Option<usize>,
    /// Cells drawn directly inside it (indices into [`Project::cells`]).
    pub cells: Vec<u32>,
}

/// One imported algorithm (a schematic node).
#[derive(Debug, Clone, Default)]
pub struct ImportedCell {
    /// The engine cell (class, params, repeat, boundary, crossover design, delay length).
    pub cell: CellInstance,
    /// SigmaStudio's instance name (e.g. `EQ1940Single1`).
    pub name: String,
    /// Position on SigmaStudio's canvas.
    pub pos: (f32, f32),
    /// False for a cell this compiler can't build (kept as a placeholder).
    pub supported: bool,
    /// EQ sections as stored by SigmaStudio (EQ-family cells), one per section.
    pub eq: Vec<EqSection>,
    /// SigmaStudio's crossover "Link Enable" boxes (Low-Mid / Low-High, Mid-High).
    pub crossover_links: (bool, bool),
    /// A "Standard" compressor's curve settings (`StdCompressorCell`), when known.
    pub std_curve: Option<StdCompressorCurve>,
    /// A free-form compressor's curve (general / peak / combo / full-range / hi-res), when known.
    pub general_curve: Option<GeneralCurve>,
    /// A first-order filter's settings (`GenFirstOrder`), when known.
    pub first_order: Option<FirstOrder>,
}

/// SigmaStudio's "General (1st order)" filter settings (`GenFirstOrder` → `FistOrderSingle`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FirstOrder {
    pub kind: FirstOrderKind,
    pub freq: f64,
    /// Gain, dB (a plain multiplier on the section).
    pub gain_db: f64,
    /// SigmaStudio's "phase shifted" (inverting) toggle.
    pub invert: bool,
    /// Filter enable: off = pass-through.
    pub enabled: bool,
}

/// The first-order filter's type, in SigmaStudio's UI order (`Type` 0, 1, 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirstOrderKind {
    LowPass,
    HighPass,
    AllPass,
}

impl FirstOrder {
    /// The cell's `[B0, B1, A1]` coefficients as `FistOrderSingle.ReceiveData` computes them (its
    /// pole `p = 2.7^(-2π·f/fs)` — 2.7, not e — and the type's numerator, scaled by the gain;
    /// inverted for "phase shifted"; `[1, 0, 0]` when disabled).
    pub fn coeffs(&self, fs: f64) -> [f64; 3] {
        if !self.enabled {
            return [1.0, 0.0, 0.0];
        }
        let g = 10f64.powf(self.gain_db / 20.0);
        let p = 2.7f64.powf(std::f64::consts::PI * -2.0 * self.freq / fs);
        let (b0, b1) = match self.kind {
            FirstOrderKind::AllPass => (-g * p, g),
            FirstOrderKind::LowPass => (g * (1.0 - p), 0.0),
            FirstOrderKind::HighPass => {
                let b1 = -(1.0 + p) * 0.5 * g;
                (-b1, b1)
            }
        };
        let s = if self.invert { -1.0 } else { 1.0 };
        [s * b0, s * b1, p]
    }
}

/// The compressor-curve packing of `class`: its table formula id and how to compute the words.
fn curve_formula(class: &str) -> Option<(&'static str, Option<CurveFamily>)> {
    params::schema(class)?.coeffs.iter().find_map(|c| match c.formula.as_deref()? {
        "comp_table_std" => Some(("comp_table_std", None)),
        f => CurveFamily::from_formula(f).map(|fam| {
            let id: &'static str = match fam {
                CurveFamily::NoDup => "comp_table_nodup",
                CurveFamily::Dup => "comp_table_dup",
                CurveFamily::DupExt => "comp_table_dup_ext",
                CurveFamily::FullRange => "comp_table_fullrange",
                CurveFamily::HiRes => "comp_table_hires",
            };
            (id, Some(fam))
        }),
    })
}

/// Write a compressor curve's packed gain table into a cell: the words go to the curve's named
/// head coefficients (instance 0, in order), the rest to the first reserved table block — as the
/// host cell's `PackData` sends them. `input_gain_db` = the standard compressor's Input Gain.
/// Returns false when the cell has no such curve or SigmaStudio would reject it.
pub fn write_curve(
    cell: &mut CellInstance,
    std_curve: Option<&StdCompressorCurve>,
    general: Option<&GeneralCurve>,
    input_gain_db: f64,
) -> bool {
    let Some((formula, family)) = curve_formula(&cell.cell_type) else { return false };
    let words = match (family, std_curve, general) {
        (None, Some(c), _) => c.table(input_gain_db),
        (Some(fam), _, Some(c)) => match c.table(fam) {
            Some(w) => w,
            None => return false,
        },
        _ => return false,
    };
    let Some(s) = params::schema(&cell.cell_type) else { return false };
    let layout = support::param_layout(&cell.cell_type, cell.repeat);
    if cell.params.len() != layout.names.len() {
        return false;
    }
    let head: Vec<usize> = (0..layout.names.len())
        .filter(|&p| {
            layout.slots[p]
                .is_some_and(|(k, inst)| inst == 0 && s.coeffs[k].formula.as_deref() == Some(formula))
        })
        .collect();
    for (w, &p) in head.iter().enumerate() {
        if let Some(&v) = words.get(w) {
            cell.params[p] = v;
        }
    }
    let tail = words.get(head.len()..).unwrap_or(&[]).to_vec();
    if cell.tables.is_empty() {
        cell.tables.push(tail);
    } else {
        cell.tables[0] = tail;
    }
    true
}

/// One EQ section of a filter cell.
#[derive(Debug, Clone, PartialEq)]
pub struct EqSection {
    /// The band shape, when it maps onto one of ours (`None`: flat / unsupported type).
    pub band: Option<EqBand>,
    /// Output gain in dB applied on top of the band (SigmaStudio's per-section "Gain").
    pub gain_db: f64,
    /// The biquad written to param RAM (transfer-function form).
    pub biquad: Biquad,
}

/// Parse a `.dspproj` file's bytes.
pub fn import(bytes: &[u8]) -> Result<Project, String> {
    let g = nrbf::parse(bytes)?;
    let work = Cell::new(work_budget(bytes.len()));
    Importer { g: &g, warnings: Vec::new(), work }.run()
}

/// Work an import of a `len`-byte file may do (algorithms, pins, link steps, UI entries visited).
/// Object references let a small file point many cells at one huge table or list, so the import
/// walk is budgeted like the parse ([`nrbf::value_budget`]); real projects use well under 1%.
fn work_budget(len: usize) -> usize {
    len.saturating_mul(64).saturating_add(1 << 22)
}

/// The import error when [`work_budget`] runs out.
const TOO_COMPLEX: &str = "the project is too large or too deeply cross-linked to import";

/// ADAU1701 serial inputs an `ICSigma100In` can read: ADC0/1 + SDATA_IN0–3 left/right.
pub const MAX_IN_CHANNELS: u16 = 10;
/// EQ rows (`R{n}`) read per filter cell; more sections than parameter RAM could hold (5 words
/// each) are ignored.
const MAX_EQ_ROWS: usize = 1024 / 5;

impl Project {
    /// The compilable schematic: supported cells and the wires between them.
    pub fn ic(&self) -> Ic {
        let mut ic = Ic::new();
        let mut map = HashMap::new();
        for (i, c) in self.cells.iter().enumerate().filter(|(_, c)| c.supported) {
            let mut cell = c.cell.clone();
            cell.id = ic.cells.len() as u32;
            map.insert(i as u32, cell.id);
            ic.cells.push(cell);
        }
        for (from, to) in &self.wires {
            if let (Some(&f), Some(&t)) = (map.get(&from.cell), map.get(&to.cell)) {
                ic.connect(PinRef { cell: f, pin: from.pin }, PinRef { cell: t, pin: to.pin });
            }
        }
        ic
    }
}

/// A parsed pin name `{I|O}_C{cell}_A{alg}_P{n}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct PinName {
    input: bool,
    cell: i64,
    alg: i64,
    n: u16,
}

fn parse_pin_name(s: &str) -> Option<PinName> {
    let (dir, rest) = s.split_once("_C")?;
    let input = match dir {
        "I" => true,
        "O" => false,
        _ => return None,
    };
    let (cell, rest) = rest.split_once("_A")?;
    let (alg, n) = rest.split_once("_P")?;
    let n = n.split('_').next()?;
    Some(PinName { input, cell: cell.parse().ok()?, alg: alg.parse().ok()?, n: n.parse().ok()? })
}

/// One algorithm found in the graph, before ordering.
struct Alg {
    host: Val,
    alg: Val,
    host_type: String,
    class: String,
    cell_nid: i64,
    alg_idx: i64,
    /// Position of the host cell in the document's layer list (SigmaStudio's object order).
    layer_pos: usize,
    name: String,
    pos: (f32, f32),
    /// `(pin object id, pin)`.
    pins: Vec<(i64, PinName)>,
    /// A hierarchical board port's partner port (`BioAlgText`).
    partner: Option<String>,
}

/// The ADAU1701 control registers named in an IC snapshot, in address order from 0x081C (widths
/// 2,1,2,1,3,3,2,2,2,2,2,2 — see `hardware.rs`).
const SNAPSHOT_REGISTERS: [&str; 12] = [
    "CoreRegister",
    "RAMRegister",
    "SerialOutRegister1",
    "SerialInputRegister",
    "MpCfg0",
    "MpCfg1",
    "AnalogPowerDownRegister",
    "TestRegister",
    "AnalogInterfaceRegister0",
    "AnalogInterfaceRegister1",
    "AnalogInterfaceRegister2",
    "AnalogInterfaceRegister3",
];

/// Algorithms that only route signals in SigmaStudio's GUI (dissolved into the wiring): T-junctions,
/// and the ports of hierarchical boards — a board's outer port (`BoardAlg`) and the matching port
/// inside it (`BoardIOAlg`, named by `BioAlgText`) act as one junction.
const JUNCTIONS: [&str; 3] = ["TConectionAlg", "BoardAlg", "BoardIOAlg"];

struct Importer<'g> {
    g: &'g Graph,
    warnings: Vec<String>,
    /// Remaining [`work_budget`]; 0 = exhausted (the import then fails with [`TOO_COMPLEX`]).
    work: Cell<usize>,
}

impl<'g> Importer<'g> {
    /// Spend `n` units of the work budget; false (and the budget stays exhausted) when it runs out.
    fn charge(&self, n: usize) -> bool {
        match self.work.get().checked_sub(n) {
            Some(left) if left > 0 => {
                self.work.set(left);
                true
            }
            _ => {
                self.work.set(0);
                false
            }
        }
    }

    fn check_budget(&self) -> Result<(), String> {
        if self.work.get() == 0 {
            Err(TOO_COMPLEX.into())
        } else {
            Ok(())
        }
    }

    fn run(mut self) -> Result<Project, String> {
        let g = self.g;
        // The ADAU1701 IC and its name (algorithms target it by name).
        let ic_name = g
            .objs
            .keys()
            .map(|&id| Val::Ref(id))
            .find(|v| g.type_name(v) == Some("DSPSigma100"))
            .and_then(|v| g.member(&v, "name").and_then(|n| g.str(n)).map(str::to_string))
            .ok_or("not an ADAU1701 (Sigma100) project")?;
        let registers = self.registers();

        let mut algs = self.algorithms(&ic_name);
        self.check_budget()?;
        algs.sort_by_key(|a| (a.layer_pos, a.cell_nid, a.alg_idx));
        let raw_links = self.raw_links();
        let wires_raw = self.links(&algs, &raw_links);

        // Pin identity → algorithm index.
        let by_cell: HashMap<(i64, i64), usize> =
            algs.iter().enumerate().map(|(i, a)| ((a.cell_nid, a.alg_idx), i)).collect();
        let junction: Vec<bool> = algs.iter().map(|a| JUNCTIONS.contains(&a.class.as_str())).collect();
        // A board's outer port and its inner port pass the signal between each other.
        let by_name: HashMap<&str, usize> =
            algs.iter().enumerate().map(|(i, a)| (a.name.as_str(), i)).collect();
        let mut partner: HashMap<usize, usize> = HashMap::new();
        for (i, a) in algs.iter().enumerate() {
            if let Some(&j) = a.partner.as_deref().and_then(|p| by_name.get(p)) {
                partner.insert(i, j);
                partner.insert(j, i);
            }
        }

        // Dissolve junctions: a wire into a junction's input feeds everything its outputs feed.
        let mut edges: Vec<(usize, u16, usize, u16)> = Vec::new();
        for (from, to) in &wires_raw {
            let (Some(&fa), Some(&ta)) =
                (by_cell.get(&(from.cell, from.alg)), by_cell.get(&(to.cell, to.alg)))
            else {
                continue;
            };
            edges.push((fa, from.n, ta, to.n));
        }
        // Edges out of each algorithm, by index into `edges` (document order).
        let mut edges_from: HashMap<usize, Vec<usize>> = HashMap::new();
        for (k, &(f, ..)) in edges.iter().enumerate() {
            edges_from.entry(f).or_default().push(k);
        }
        let mut resolved = Vec::new();
        'edges: for &(fa, fp, ta, tp) in &edges {
            if junction[fa] {
                continue; // reached through the junction's own input below
            }
            let mut stack = vec![(ta, tp)];
            let mut seen = HashSet::new();
            while let Some((a, p)) = stack.pop() {
                if !self.charge(1) {
                    break 'edges;
                }
                if !junction[a] {
                    resolved.push((fa, fp, a, p));
                    continue;
                }
                if !seen.insert(a) {
                    continue;
                }
                // Everything the junction (or its board partner) feeds, in document order.
                let mut next: Vec<usize> = edges_from.get(&a).into_iter().flatten().copied().collect();
                if let Some(b) = partner.get(&a).filter(|&&b| b != a) {
                    next.extend(edges_from.get(b).into_iter().flatten());
                    next.sort_unstable();
                }
                stack.extend(next.iter().map(|&k| (edges[k].2, edges[k].3)));
            }
        }
        self.check_budget()?;

        // Emission order: SigmaStudio's own link pass.
        let (order, unreached) = emission_order(&algs, &raw_links, &junction, &partner, &|n| self.charge(n));
        self.check_budget()?;
        if !unreached.is_empty() {
            let names: Vec<&str> = unreached.iter().map(|&i| algs[i].name.as_str()).collect();
            self.warnings.push(format!(
                "{} cell(s) are not reachable from any source and were placed last: {}",
                names.len(),
                names.join(", ")
            ));
        }
        let index: HashMap<usize, u32> = order.iter().enumerate().map(|(k, &i)| (i, k as u32)).collect();

        // Wired pins per algorithm (for unit counts and the IC input channel count).
        let mut wired_out: HashMap<usize, Vec<u16>> = HashMap::new();
        for &(fa, fp, _, _) in &resolved {
            wired_out.entry(fa).or_default().push(fp);
        }

        // Which board each cell is drawn in.
        let (mut boards, board_of_host) = self.boards();
        for (k, &i) in order.iter().enumerate() {
            let host = match algs[i].host {
                Val::Ref(h) => Some(h),
                _ => None,
            };
            if let Some(&b) = host.and_then(|h| board_of_host.get(&h)) {
                boards[b].cells.push(k as u32);
            }
        }

        let mut cells = Vec::new();
        for (k, &i) in order.iter().enumerate() {
            let a = &algs[i];
            let cell = self.cell(a, k as u32, wired_out.get(&i).map(Vec::as_slice).unwrap_or(&[]));
            cells.push(cell);
        }
        self.check_budget()?;
        let wires = resolved
            .iter()
            .filter_map(|&(fa, fp, ta, tp)| {
                Some((PinRef { cell: *index.get(&fa)?, pin: fp }, PinRef { cell: *index.get(&ta)?, pin: tp }))
            })
            .collect();
        let unsupported: Vec<String> = cells
            .iter()
            .filter(|c| !c.supported)
            .map(|c| format!("{} ({})", c.name, c.cell.cell_type))
            .collect();
        if !unsupported.is_empty() {
            self.warnings.insert(
                0,
                format!(
                    "{} cell(s) can't be built by this compiler yet and were imported as placeholders: {}",
                    unsupported.len(),
                    unsupported.join(", ")
                ),
            );
        }
        Ok(Project { cells, wires, registers, warnings: self.warnings, boards })
    }

    /// The document's hierarchy boards, and the board each host object (by object id) is drawn in.
    /// A board's inner schematic is a document layer whose `layerID{L}` is the board's `InstanceID`.
    fn boards(&self) -> (Vec<Board>, HashMap<i32, usize>) {
        let g = self.g;
        let root = g.class(&Val::Ref(g.root)).map(|(_, m)| m).unwrap_or(&[]);
        // A layer id / board instance id is a `Guid` (11 integer fields): key it by their values.
        let key = |v: &Val| -> Option<Vec<Option<u64>>> {
            let (_, m) = g.class(v)?;
            (m.len() <= 16).then(|| m.iter().map(|(_, v)| num(v).map(f64::to_bits)).collect())
        };
        let mut layer_of: HashMap<i32, u32> = HashMap::new();
        let mut layer_id: HashMap<Vec<Option<u64>>, u32> = HashMap::new();
        for (name, v) in root {
            if let Some((l, _)) = name.strip_prefix("lyr").and_then(|r| r.split_once("node")) {
                if let (Ok(l), Val::Ref(id)) = (l.parse(), v) {
                    layer_of.insert(*id, l);
                }
            } else if let Some(l) = name.strip_prefix("layerID").and_then(|l| l.parse().ok()) {
                if let Some(k) = key(v) {
                    layer_id.insert(k, l);
                }
            }
        }
        // (inner layer, layer the block sits in, board)
        let mut found: Vec<(u32, Option<u32>, Board)> = Vec::new();
        let mut ids: Vec<i32> = g.objs.keys().copied().collect();
        ids.sort();
        for id in ids {
            let v = Val::Ref(id);
            if g.type_name(&v) != Some("BaseBoardCell") {
                continue;
            }
            let Some(inner) =
                g.member(&v, "InstanceID").and_then(key).and_then(|k| layer_id.get(&k).copied())
            else {
                continue;
            };
            let name = g.member(&v, "name").and_then(|n| g.str(n)).unwrap_or("Board").to_string();
            let x = g.member(&v, "x").and_then(num).unwrap_or(0.0) as f32;
            let y = g.member(&v, "y").and_then(num).unwrap_or(0.0) as f32;
            found.push((
                inner,
                layer_of.get(&id).copied(),
                Board { name, pos: (x, y), ..Default::default() },
            ));
        }
        let board_of_layer: HashMap<u32, usize> = found.iter().enumerate().map(|(b, f)| (f.0, b)).collect();
        let mut boards = Vec::new();
        for (b, (_, outer, mut board)) in found.into_iter().enumerate() {
            board.parent = outer.and_then(|l| board_of_layer.get(&l).copied()).filter(|&p| p != b);
            boards.push(board);
        }
        let board_of_host =
            layer_of.into_iter().filter_map(|(id, l)| Some((id, *board_of_layer.get(&l)?))).collect();
        (boards, board_of_host)
    }

    fn registers(&self) -> Vec<(u16, u32)> {
        let g = self.g;
        let mut out = Vec::new();
        for v in g.objs.keys().map(|&id| Val::Ref(id)) {
            if g.type_name(&v) != Some("RegisterSnapShot") {
                continue;
            }
            let label = g.member(&v, "Info").and_then(|i| g.member(i, "LabelName")).and_then(|l| g.str(l));
            let value = g.member(&v, "Value").and_then(num);
            if let (Some(label), Some(value)) = (label, value) {
                if let Some(k) = SNAPSHOT_REGISTERS.iter().position(|r| *r == label) {
                    out.push((0x081C + k as u16, value as u32));
                }
            }
        }
        out.sort();
        out.dedup_by_key(|r| r.0);
        out
    }

    /// Every algorithm targeting the IC `ic_name`.
    /// Position of every document object (cells, links) in SigmaStudio's object order: the document
    /// lists them as `lyr{L}node{N}`, layer by layer.
    fn layer_positions(&self) -> HashMap<i32, usize> {
        let g = self.g;
        let mut layer: Vec<((u32, u32), i32)> = g
            .class(&Val::Ref(g.root))
            .map(|(_, m)| m)
            .unwrap_or(&[])
            .iter()
            .filter_map(|(name, v)| {
                let (l, n) = name.strip_prefix("lyr")?.split_once("node")?;
                let Val::Ref(id) = v else { return None };
                Some(((l.parse().ok()?, n.parse().ok()?), *id))
            })
            .collect();
        layer.sort();
        layer.iter().enumerate().map(|(k, (_, id))| (*id, k)).collect()
    }

    fn algorithms(&self, ic_name: &str) -> Vec<Alg> {
        let g = self.g;
        let layer_pos = self.layer_positions();
        let mut out = Vec::new();
        for (&id, obj) in &g.objs {
            let nrbf::Obj::Class { members, .. } = obj else { continue };
            let has = |n: &str| members.iter().any(|(m, _)| m == n);
            if !(has("algs") && has("nid") && has("x") && has("y")) {
                continue;
            }
            let host_val = &Val::Ref(id);
            let host_type = g.type_name(host_val).unwrap_or("").to_string();
            let m = |n: &str| g.member(host_val, n);
            let nid = m("nid").and_then(num).unwrap_or(-1.0) as i64;
            let x = m("x").and_then(num).unwrap_or(0.0) as f32;
            let y = m("y").and_then(num).unwrap_or(0.0) as f32;
            let Some(algs) = m("algs") else { continue };
            for alg in g.items(algs) {
                if !self.charge(1) {
                    return out;
                }
                let Some(class) = g.type_name(alg) else { continue };
                if g.member(alg, "dspname").and_then(|d| g.str(d)) != Some(ic_name) {
                    continue;
                }
                let alg_idx = g.member(alg, "algcellidx").and_then(num).unwrap_or(0.0) as i64;
                let name = g.member(alg, "text").and_then(|t| g.str(t)).unwrap_or(class).to_string();
                // Pins are named `{I|O}_C{cell}_A{alg}_P{n}`; junction pins are unnamed, so fall back
                // to the pin's direction and index.
                let pins = g.member(alg, "pins").map(|p| g.items(p)).unwrap_or(&[]);
                if !self.charge(pins.len()) {
                    return out;
                }
                let pins = pins
                    .iter()
                    .filter_map(|p| {
                        let pid = g.member(p, "nid").and_then(num)? as i64;
                        let named = g.member(p, "name").and_then(|n| g.str(n)).and_then(parse_pin_name);
                        let pin = named.or_else(|| {
                            let dir =
                                g.member(p, "dir").and_then(|d| g.member(d, "value__")).and_then(num)?;
                            let pai = g.member(p, "pai").and_then(num)?;
                            Some(PinName { input: dir == 0.0, cell: nid, alg: alg_idx, n: pai as u16 + 1 })
                        })?;
                        Some((pid, pin))
                    })
                    .collect();
                out.push(Alg {
                    host: host_val.clone(),
                    alg: alg.clone(),
                    host_type: host_type.clone(),
                    class: class.to_string(),
                    cell_nid: nid,
                    alg_idx,
                    layer_pos: layer_pos.get(&id).copied().unwrap_or(usize::MAX),
                    partner: g.member(alg, "BioAlgText").and_then(|t| g.str(t)).map(str::to_string),
                    name,
                    pos: (x, y + 40.0 * alg_idx as f32),
                    pins,
                });
            }
        }
        out
    }

    /// Every schematic link as its stored `(from pin id, to pin id)`, in document order.
    fn raw_links(&self) -> Vec<(i64, i64)> {
        let g = self.g;
        let pos = self.layer_positions();
        let mut ids: Vec<i32> =
            g.objs.keys().copied().filter(|id| g.type_name(&Val::Ref(*id)) == Some("BaseLink")).collect();
        ids.sort_by_key(|id| (pos.get(id).copied().unwrap_or(usize::MAX), *id));
        ids.into_iter()
            .filter_map(|id| {
                let v = Val::Ref(id);
                let pin = |key: &str| g.member(&v, key).and_then(num).map(|n| n as i64);
                Some((pin("from")?, pin("to")?))
            })
            .collect()
    }

    /// The links between the algorithms' pins, as (source pin, destination pin).
    fn links(&self, algs: &[Alg], raw: &[(i64, i64)]) -> Vec<(PinName, PinName)> {
        let by_nid: HashMap<i64, PinName> = algs.iter().flat_map(|a| a.pins.iter().copied()).collect();
        let mut out = Vec::new();
        for (f, t) in raw {
            let (Some(&from), Some(&to)) = (by_nid.get(f), by_nid.get(t)) else { continue };
            // Normalise direction: output → input.
            match (from.input, to.input) {
                (false, true) => out.push((from, to)),
                (true, false) => out.push((to, from)),
                _ => {}
            }
        }
        out
    }

    fn cell(&mut self, a: &Alg, id: u32, wired_out: &[u16]) -> ImportedCell {
        let g = self.g;
        let fs = g.member(&a.alg, "fs").and_then(num).filter(|f| *f > 0.0).unwrap_or(filter::FS_DEFAULT);
        let mut out = ImportedCell {
            cell: CellInstance { id, cell_type: a.class.clone(), ..Default::default() },
            name: a.name.clone(),
            pos: a.pos,
            supported: true,
            eq: Vec::new(),
            crossover_links: (false, false),
            std_curve: None,
            general_curve: None,
            first_order: None,
        };
        match a.class.as_str() {
            "ICSigma100In" => {
                let checked = self.host_items(a, "ins").iter().filter_map(num).fold(0.0f64, f64::max);
                let has_checked = !self.host_items(a, "ins").is_empty();
                let highest_wired = wired_out.iter().copied().max().unwrap_or(0);
                let channels =
                    (if has_checked { (checked as u16).saturating_add(1) } else { 0 }).max(highest_wired);
                if channels > MAX_IN_CHANNELS {
                    self.warnings.push(format!(
                        "{}: {channels} input channels requested; the ADAU1701 has {MAX_IN_CHANNELS}, the rest are dropped",
                        a.name
                    ));
                }
                out.cell.boundary = Some(Boundary::In { in_channels: channels.min(MAX_IN_CHANNELS) });
                return out;
            }
            "ICSigma100Out" => {
                let item = self
                    .host_items(a, "ItemList")
                    .first()
                    .and_then(|v| g.str(v))
                    .or_else(|| g.member(&a.host, "Item").and_then(|v| g.str(v)))
                    .unwrap_or("DAC0");
                let digout = digout_of(item).unwrap_or_else(|| {
                    self.warnings.push(format!("{}: unknown output channel {item:?}, using DAC0", a.name));
                    8
                });
                out.cell.boundary = Some(Boundary::Out { digout });
                return out;
            }
            // SigmaStudio's aux-ADC read = our synthetic aux-ADC input (channel in params[0]).
            "RegReadAlgADCIn" => {
                let item = g.member(&a.host, "Item").and_then(|v| g.str(v)).unwrap_or("AUX_ADC_0");
                let ch = item.strip_prefix("AUX_ADC_").and_then(|c| c.parse::<u16>().ok()).filter(|c| *c < 4);
                let ch = ch.unwrap_or_else(|| {
                    self.warnings.push(format!("{}: unknown aux-ADC channel {item:?}, using 0", a.name));
                    0
                });
                out.cell.cell_type = crate::compile::AUX_ADC_INPUT_CLASS.to_string();
                out.cell.params = vec![ch as f64];
                return out;
            }
            _ => {}
        }
        if !support::cell_status(&a.class).is_ok() {
            out.supported = false;
            return out;
        }

        // Unit count: the one whose real pin layout has the algorithm's pins.
        let ins = a.pins.iter().filter(|(_, p)| p.input).count();
        let outs = a.pins.len() - ins;
        let rep = g.member(&a.alg, "rep").and_then(num).unwrap_or(1.0) as u16;
        let repeat = if crate::catalog::repeat(&a.class).is_some() {
            crate::catalog::units_for_pins(&a.class, ins, outs)
                .or_else(|| crate::catalog::default_repeat(&a.class))
                .unwrap_or(rep)
        } else {
            0
        };
        out.cell.repeat = repeat;

        // Crossovers carry a design instead of params.
        if a.class.starts_with("CrossoverFilter") {
            let ui = self.ui(a);
            let (xo, links) = crossover(&ui, a.class.contains("3Way"), fs);
            out.cell.design = Some(xo);
            out.crossover_links = links;
            return out;
        }

        // Defaults, then the stored UI values.
        // The delay-line length, capped at data RAM as SigmaStudio's (and the editor's) control is.
        let ram = u32::from(crate::asm::DATA_RAM_SIZE);
        let max_delay = g.member(&a.host, "CtrlMax0").and_then(num).filter(|v| *v >= 1.0).map(|v| {
            if v > f64::from(ram) {
                self.warnings.push(format!(
                    "{}: max delay {v} samples exceeds the {ram} words of data RAM; capped at {ram}",
                    a.name
                ));
            }
            v.min(f64::from(ram)) as u32
        });
        out.cell.max_delay = max_delay;
        let layout = support::param_layout(&a.class, repeat);
        let ctx = params::Ctx::new(fs, repeat).with_max_delay(max_delay);
        let mut values = layout.defaults();
        let mut set = |label: &str, instance: Option<usize>, v: f64| {
            let ctrls = params::controls(&a.class);
            let Some(k) = ctrls.iter().position(|c| c.label.eq_ignore_ascii_case(label)) else { return };
            let n = layout.counts.get(k).copied().unwrap_or(0);
            for j in 0..n {
                if instance.is_none_or(|i| i == j) {
                    let idx = layout.value_index(k, j);
                    if let Some(slot) = values.get_mut(idx) {
                        *slot = v;
                    }
                }
            }
        };
        let field = |n: &str| g.member(&a.host, n).and_then(num);
        let mut std_curve: Option<(StdCompressorCurve, f64)> = None;
        match a.host_type.as_str() {
            "SingleSliderMed" | "MultiSliderMed" => {
                if let Some(v) = field("gain") {
                    let linear = g.member(&a.host, "linear").and_then(num) == Some(1.0);
                    set("Gain", None, if linear { 20.0 * v.abs().max(1e-12).log10() } else { v });
                }
            }
            "LinGain" => {
                if let Some(v) = field("GainIndB") {
                    set("Gain", None, v);
                }
            }
            "SingleSWSlider" => {
                if let Some(v) = field("gain") {
                    set("Gain", None, v);
                }
                if let Some(v) = field("step") {
                    set("Step", None, v);
                }
            }
            "SingleSWExtVol" => {
                if let Some(v) = field("step") {
                    set("Step", None, v);
                }
            }
            "MuteCell" => {
                if let Some(v) = field("mute") {
                    set("Mute", None, v);
                }
            }
            "Invert" => {
                if let Some(v) = field("checked") {
                    set("Invert", None, v);
                }
            }
            "limiter" => {
                for (f, l) in [("threshold", "Threshold"), ("rmsvalue", "RMS TC"), ("decay", "Decay")] {
                    if let Some(v) = field(f) {
                        set(l, None, v);
                    }
                }
            }
            "MultipleCtrlDelay" => {
                if let Some(v) = field("Value0") {
                    set("Delay", None, v);
                }
            }
            "SingleCntrlMixerNEWCell"
            | "MergingCell"
            | "SingleCntrlMixerCell"
            | "MultipleCtrlMixer"
            | "MultipleCtrlSplitter"
            | "SingleCtrlSplitter"
            | "StereoMixerCell" => {
                for k in 0..64 {
                    if let Some(v) = field(&format!("knobval{k}")) {
                        set("Gain", Some(k), v);
                    }
                }
            }
            "sin_look" | "sawlook_cell" | "square_look" | "tri_look" | "SineLookUpWithPhaseAmpCell" => {
                if let Some(v) = field("freq") {
                    set("Frequency", None, v);
                }
                if let Some(v) = field("ison") {
                    set("On", None, v);
                }
            }
            "GeneralCompressor"
            | "GeneralCompressor2"
            | "GeneralCompressorNoGain"
            | "N_CH_GeneralCompressor"
            | "HiResolutionCompressor"
            | "CompressorPeak"
            | "CompressorPeakNoPost"
            | "MonoCompressorPeakNoPost"
            | "Peaking_NoPost_FullRange_CELL"
            | "CompNoHoldNoDecayNoPost"
            | "ComboCompressorNoGain"
            | "StdCompressorCell" => {
                for (f, l) in [
                    ("decay", "Decay"),
                    ("gain", "Post Gain"),
                    ("hold", "Hold"),
                    ("timeconstant", "RMS TC"),
                    ("peakdecay", "Peak Decay"),
                    ("peakhold", "Peak Hold"),
                ] {
                    if let Some(v) = field(f) {
                        set(l, None, v);
                    }
                }
                let ui = self.ui(a);
                for (k, l) in [
                    ("Attack", "Attack"),
                    ("Hold", "Hold"),
                    ("Release", "Release"),
                    ("InputGain", "Input Gain"),
                ] {
                    if let Some(v) = f(&ui, &format!("R0.{k}")) {
                        set(l, None, v);
                    }
                }
                // The curve: the breakpoints the host packs (the UI snapshot's copy wins, as on load).
                let ui = self.ui(a);
                // (More breakpoints than any curve has points are rejected by `SoftCurve` anyway.)
                let points = |v: &Val| -> Vec<(f32, f32)> {
                    g.items(v)
                        .iter()
                        .take(256)
                        .filter_map(|p| {
                            Some((num(g.member(p, "x")?)? as f32, num(g.member(p, "y")?)? as f32))
                        })
                        .collect()
                };
                let bpts = ui
                    .get("R0.BreakPoints")
                    .map(points)
                    .filter(|p| !p.is_empty())
                    .or_else(|| g.member(&a.host, "breakpoints").map(points))
                    .unwrap_or_default();
                if a.host_type == "StdCompressorCell" {
                    let d = StdCompressorCurve::default();
                    let curve = StdCompressorCurve {
                        threshold_db: f(&ui, "R0.Threshold").unwrap_or(d.threshold_db),
                        ratio: f(&ui, "R0.CompressorRatio").unwrap_or(d.ratio),
                        expander_ratio: f(&ui, "R0.ExpanderRatio").unwrap_or(d.expander_ratio),
                        knee: f(&ui, "R0.Knee").unwrap_or(d.knee),
                    };
                    let gain = f(&ui, "R0.InputGain").unwrap_or(0.0);
                    let want: Vec<(f32, f32)> =
                        curve.breakpoints(gain).iter().map(|&(x, y)| (x as f32, y as f32)).collect();
                    if !bpts.is_empty() && bpts != want {
                        self.warnings.push(format!(
                            "{}: compressor breakpoints don't follow its threshold/ratio settings; the settings are kept",
                            a.name
                        ));
                    }
                    std_curve = Some((curve, gain));
                } else if bpts.len() >= 3 {
                    let soft = ui
                        .get("R0.SoftKnee")
                        .or_else(|| g.member(&a.host, "softknee"))
                        .and_then(num)
                        .is_some_and(|v| v != 0.0);
                    out.general_curve = Some(GeneralCurve { points: bpts, soft_knee: soft });
                }
            }
            // The Mux Switch cells: the checked radio button.
            "Mux" | "StereoMux" => {
                if let Some(c) = field("checked") {
                    set("Select", None, c);
                }
            }
            "DC" | "DCHex" => {
                let hex = g
                    .member(&a.host, "dchex")
                    .and_then(|v| g.str(v))
                    .and_then(|s| i64::from_str_radix(s, 16).ok());
                let v = match hex {
                    Some(h) => (if h >= 1 << 27 { h - (1 << 28) } else { h }) as f64 / (1u64 << 23) as f64,
                    None => field("textvalue").unwrap_or(1.0),
                };
                set("DC value", None, v);
            }
            _ => {}
        }
        let mut p = vec![0.0; layout.names.len()];
        layout.apply(&values, ctx, &mut p, true);

        // EQ sections write their biquads straight into the section coefficients.
        if matches!(a.host_type.as_str(), "Filter" | "Equalizer" | "ParametricEQ") {
            let ui = self.ui(a);
            out.eq = eq_sections(&ui, fs, &a.name, &mut self.warnings);
            for (r, s) in out.eq.iter().enumerate() {
                write_section(&layout.names, &mut p, r + 1, &s.biquad);
            }
        }
        if a.host_type == "GenFirstOrder" {
            let ui = self.ui(a);
            // One `[B0, B1, A1]` section per unit: never more than the cell's layout holds.
            let count = field("Count").unwrap_or(1.0).max(0.0);
            let units = p.len() / 3;
            if count > units as f64 {
                self.warnings.push(format!(
                    "{}: {count} first-order sections stored, the cell has {units}; the rest are ignored",
                    a.name
                ));
            }
            for u in 0..(count as usize).min(units) {
                let (Some(ty), Some(freq), Some(gain_db)) = (
                    field(&format!("firstorder_type{u}")),
                    field(&format!("firstorder_freq{u}")),
                    field(&format!("firstorder_gain{u}")),
                ) else {
                    continue;
                };
                let fo = FirstOrder {
                    kind: match ty as i64 {
                        0 => FirstOrderKind::LowPass,
                        1 => FirstOrderKind::HighPass,
                        _ => FirstOrderKind::AllPass,
                    },
                    freq,
                    gain_db,
                    invert: f(&ui, &format!("R{u}.PhaseShifted")).is_some_and(|v| v != 0.0),
                    enabled: f(&ui, &format!("R{u}.FilterEnable")).is_none_or(|v| v != 0.0),
                };
                if let Some(slot) = p.get_mut(3 * u..3 * u + 3) {
                    slot.copy_from_slice(&fo.coeffs(fs));
                }
                if u == 0 {
                    out.first_order = Some(fo);
                }
            }
        } else if a.class == "FistOrderSingle" {
            self.warnings.push(format!(
                "{}: first-order filter settings not imported (SigmaStudio's defaults kept)",
                a.name
            ));
        }
        out.cell.params = p;
        out.std_curve = std_curve.map(|c| c.0);
        if out.std_curve.is_some() || out.general_curve.is_some() {
            let gain = std_curve.map_or(0.0, |c| c.1);
            let (sc, gc) = (out.std_curve, out.general_curve.clone());
            if !write_curve(&mut out.cell, sc.as_ref(), gc.as_ref(), gain) {
                self.warnings
                    .push(format!("{}: compressor curve not imported (SigmaStudio's default kept)", a.name));
            }
        }
        out
    }

    fn host_items(&self, a: &Alg, name: &str) -> &'g [Val] {
        self.g.member(&a.host, name).map(|v| self.g.items(v)).unwrap_or(&[])
    }

    /// The host cell's stored UI values (`S{s}.R{r}.Name` → value).
    fn ui(&self, a: &Alg) -> BTreeMap<String, Val> {
        let g = self.g;
        let mut out = BTreeMap::new();
        let Some(dict) = g.member(&a.host, "UICellSnapShot").and_then(|s| g.member(s, "_localUIs")) else {
            return out;
        };
        if let Some(ht) = g.member(dict, "hashtable").filter(|v| matches!(v, Val::Ref(_))) {
            let keys = g.member(ht, "Keys").map(|k| g.items(k)).unwrap_or(&[]);
            let vals = g.member(ht, "Values").map(|k| g.items(k)).unwrap_or(&[]);
            if !self.charge(keys.len().min(vals.len())) {
                return out;
            }
            for (k, v) in keys.iter().zip(vals) {
                if let (Some(k), Some(d)) = (g.str(k), g.member(v, "data")) {
                    out.insert(k.to_string(), d.clone());
                }
            }
        }
        // Small dictionaries are a linked list of (key, value, next) nodes.
        let mut node = g.member(dict, "list").and_then(|l| g.member(l, "head")).cloned();
        let mut guard = 0;
        while let Some(n) = node.filter(|n| matches!(n, Val::Ref(_))) {
            guard += 1;
            if guard > 10_000 || !self.charge(1) {
                break;
            }
            if let (Some(k), Some(d)) = (
                g.member(&n, "key").and_then(|k| g.str(k)),
                g.member(&n, "value").and_then(|v| g.member(v, "data")),
            ) {
                out.insert(k.to_string(), d.clone());
            }
            node = g.member(&n, "next").cloned();
        }
        // Keys are stored per algorithm (`S{alg}`) or once for the host (`S0`).
        let own = format!("S{}.", a.alg_idx);
        let mut mine: BTreeMap<String, Val> = BTreeMap::new();
        for (k, v) in &out {
            if let Some(rest) = k.strip_prefix(&own) {
                mine.insert(rest.to_string(), v.clone());
            }
        }
        if mine.is_empty() {
            for (k, v) in &out {
                if let Some(rest) = k.strip_prefix("S0.") {
                    mine.insert(rest.to_string(), v.clone());
                }
            }
        }
        mine
    }
}

/// Algorithms SigmaStudio treats as signal sources (they implement `IInput`), restricted to the
/// catalog. Anything else with no input pins is treated as a source too.
const SOURCES: [&str; 34] = [
    "BeepAlg",
    "CountAlg",
    "DCInpAlg",
    "DCInputAlg",
    "ExtIntInAlg",
    "GPIAlg",
    "ICSigma100In",
    "LinearSweepAlg",
    "LinearSweepAlgBurst",
    "LinearSweepExTrigAlg",
    "LinearSweepExTrigAlgBurst",
    "LogSweepAlg",
    "LogSweepAlgBurst",
    "LogSweepExTrigAlg",
    "LogSweepExTrigAlgBurst",
    "PulseAlg",
    "RegReadAlgADCIn",
    "SPIParam21940",
    "SawAlg",
    "SawAlgWithPhase",
    "SquareAlg",
    "SquareAlgWithPhase",
    "SwitchAlg",
    "SwitchAlg28",
    "TriAlg",
    "TriAlgWithPhase",
    "WhiteNAlg",
    "WhiteNAlgNew",
    "WhiteNAlgNew2",
    "WhiteNAlgNew2Fix",
    "WhiteNAlgNewFix",
    "sin_lookupAlg1940",
    "sin_lookupPhase",
    "sweep_lookup_Alg",
];

/// The order SigmaStudio emits algorithms in: a port of its link pass (`LinkWnd.DoLinking` —
/// `FindPinsFromInputAlg`, then rounds of `FillArrayWithCode` + `FillOutPinHelpOutArray`). Sources
/// come first in document order; each round follows every link (in document order) out of the
/// pins reached in the previous round, and emits each algorithm whose input pins are all reached or
/// unconnected, in the order its pins were reached. Junctions (T-junctions, board ports) are
/// reached but not emitted, so a signal crossing one arrives a round later. Returns the emitted
/// algorithm indices and the ones never reached (appended last).
fn emission_order(
    algs: &[Alg],
    links: &[(i64, i64)],
    junction: &[bool],
    partner: &HashMap<usize, usize>,
    charge: &dyn Fn(usize) -> bool,
) -> (Vec<usize>, Vec<usize>) {
    // Pin id → (algorithm, is input).
    let mut owner: HashMap<i64, (usize, bool)> = HashMap::new();
    for (i, a) in algs.iter().enumerate() {
        for (pid, p) in &a.pins {
            owner.insert(*pid, (i, p.input));
        }
    }
    let mut link_count: HashMap<i64, usize> = HashMap::new();
    // The links touching each pin, by index (document order).
    let mut links_of: HashMap<i64, Vec<usize>> = HashMap::new();
    for (k, (f, t)) in links.iter().enumerate() {
        *link_count.entry(*f).or_default() += 1;
        *link_count.entry(*t).or_default() += 1;
        links_of.entry(*f).or_default().push(k);
        if t != f {
            links_of.entry(*t).or_default().push(k);
        }
    }
    let is_output = |pid: &i64| owner.get(pid).is_some_and(|(_, input)| !input);
    let inputs: Vec<Vec<i64>> =
        algs.iter().map(|a| a.pins.iter().filter(|(_, p)| p.input).map(|(id, _)| *id).collect()).collect();
    let mut marked_alg = vec![false; algs.len()];
    let mut marked_pin: HashSet<i64> = HashSet::new();
    let mut ordered = Vec::new();
    let mut out_pins: Vec<i64> = Vec::new();
    for (i, a) in algs.iter().enumerate() {
        let source =
            SOURCES.contains(&a.class.as_str()) || (!junction[i] && a.pins.iter().all(|(_, p)| !p.input));
        if source {
            marked_alg[i] = true;
            for (pid, _) in &a.pins {
                marked_pin.insert(*pid);
                out_pins.push(*pid);
            }
            ordered.push(i);
        }
    }
    let mut in_pins: Vec<i64> = Vec::new();
    // The round each algorithm's readiness was last checked in (it can't change within a round).
    let mut checked = vec![usize::MAX; algs.len()];
    'rounds: for round in 0..400 {
        if marked_alg.iter().all(|m| *m) {
            break;
        }
        // Follow every link (in document order) out of each reached output pin (in reach order).
        // Every pin in `out_pins` is already marked, so "a marked output" is just an output pin.
        let mut at: HashMap<i64, Vec<usize>> = HashMap::new();
        for (j, pid) in out_pins.iter().enumerate() {
            if is_output(pid) {
                at.entry(*pid).or_default().push(j);
            }
        }
        let mut touched: Vec<usize> =
            at.keys().filter_map(|pid| links_of.get(pid)).flatten().copied().collect();
        touched.sort_unstable();
        touched.dedup();
        if !charge(touched.len() + out_pins.len() + in_pins.len() + algs.len()) {
            break;
        }
        let none = Vec::new();
        for k in touched {
            let (f, t) = links[k];
            let (pf, pt) = (at.get(&f).unwrap_or(&none), at.get(&t).unwrap_or(&none));
            if !charge(pf.len() + pt.len()) {
                break 'rounds;
            }
            // Each occurrence of `f` in `out_pins` reaches `t` and each of `t` reaches `f`, in
            // `out_pins` order (a self-link reaches its pin twice per occurrence).
            let (mut i, mut j) = (0, 0);
            while i < pf.len() || j < pt.len() {
                let reached = if f == t {
                    in_pins.push(t);
                    i += 1;
                    j += 1;
                    f
                } else if j >= pt.len() || (i < pf.len() && pf[i] < pt[j]) {
                    i += 1;
                    t
                } else {
                    j += 1;
                    f
                };
                marked_pin.insert(reached);
                in_pins.push(reached);
            }
        }
        let mut progressed = false;
        for pid in &in_pins {
            let Some(&(a, _)) = owner.get(pid) else { continue };
            if marked_alg[a] || checked[a] == round {
                continue;
            }
            checked[a] = round;
            if !charge(inputs[a].len()) {
                break 'rounds;
            }
            let ready = inputs[a]
                .iter()
                .all(|id| marked_pin.contains(id) || link_count.get(id).copied().unwrap_or(0) == 0);
            if !ready {
                continue;
            }
            marked_alg[a] = true;
            progressed = true;
            if let Some(&b) = partner.get(&a) {
                marked_alg[b] = true;
            }
            if !junction[a] {
                ordered.push(a);
            }
        }
        // Next round: every not-yet-reached pin of the marked algorithms, in document order.
        out_pins.clear();
        for (i, a) in algs.iter().enumerate() {
            if !marked_alg[i] {
                continue;
            }
            for (pid, _) in &a.pins {
                if marked_pin.insert(*pid) {
                    out_pins.push(*pid);
                }
            }
        }
        if !progressed && out_pins.is_empty() {
            break;
        }
    }
    let unreached: Vec<usize> = (0..algs.len()).filter(|&i| !marked_alg[i] && !junction[i]).collect();
    ordered.retain(|&i| !junction[i]);
    ordered.extend(&unreached);
    (ordered, unreached)
}

/// `digout` channel of an output selection (`DAC0`..`DAC3` → 8..11, `DIG0`..`DIG7` → 0..7).
fn digout_of(item: &str) -> Option<u16> {
    let n: u16 = item.get(3..)?.parse().ok()?;
    match &item[..3] {
        "DAC" if n < 4 => Some(8 + n),
        "DIG" if n < 8 => Some(n),
        _ => None,
    }
}

fn f(ui: &BTreeMap<String, Val>, key: &str) -> Option<f64> {
    ui.get(key).and_then(num)
}

/// A crossover cell's stored state (`ADICtrls.Filters.CrossoverFilter`): LOW = Type1 /
/// FrequencyLow / Gain1, HIGH = Type4 / FrequencyHigh / Gain3, MID high-pass edge = Type2 /
/// FrequencyMidLow / Gain2, MID low-pass edge = Type3 / FrequencyMidHigh; Link1/Link2 = the Link
/// Enable boxes.
fn crossover(ui: &BTreeMap<String, Val>, three_way: bool, fs: f64) -> (filter::Crossover, (bool, bool)) {
    let key = |k: &str| format!("R0.{k}");
    let ty = |k: &str| f(ui, &key(k)).and_then(|v| CrossoverType::from_index(v as u8)).unwrap_or_default();
    let hz = |k: &str, d: f64| f(ui, &key(k)).unwrap_or(d);
    let mut xo = if three_way {
        filter::Crossover::three_way(CrossoverType::default(), 250.0, 3000.0, fs)
    } else {
        filter::Crossover::two_way(CrossoverType::default(), 250.0, fs)
    };
    xo.low = CrossoverEdge::new(ty("Type1"), hz("FrequencyLow", 250.0));
    xo.high = CrossoverEdge::new(ty("Type4"), hz("FrequencyHigh", 3000.0));
    xo.mid_low = CrossoverEdge::new(ty("Type2"), hz("FrequencyMidLow", 250.0));
    xo.mid_high = CrossoverEdge::new(ty("Type3"), hz("FrequencyMidHigh", 3000.0));
    xo.low_gain_db = hz("Gain1", 0.0);
    xo.mid_gain_db = hz("Gain2", 0.0);
    xo.high_gain_db = hz("Gain3", 0.0);
    xo.low_invert = f(ui, &key("InvertLow")) == Some(1.0);
    xo.high_invert = three_way && f(ui, &key("InvertHigh")) == Some(1.0);
    let links = (f(ui, &key("Link1")) == Some(1.0), f(ui, &key("Link2")) == Some(1.0));
    (xo, links)
}

/// The EQ sections (`R0`, `R1`, …) of a filter / equalizer cell, computed with SigmaStudio's own
/// math ([`sigma_section`]) — so the coefficients are SigmaStudio's to the bit.
fn eq_sections(
    ui: &BTreeMap<String, Val>,
    fs: f64,
    name: &str,
    warnings: &mut Vec<String>,
) -> Vec<EqSection> {
    let mut rows: std::collections::BTreeSet<usize> =
        ui.keys().filter_map(|k| k.strip_prefix('R')?.split('.').next()?.parse().ok()).collect();
    if rows.last().is_some_and(|&r| r >= MAX_EQ_ROWS) {
        rows.retain(|&r| r < MAX_EQ_ROWS);
        warnings.push(format!("{name}: EQ sections past {MAX_EQ_ROWS} ignored"));
    }
    let mut out = Vec::new();
    for r in rows {
        let prefix = format!("R{r}.");
        let row: Vec<(String, f64)> = ui
            .range(prefix.clone()..)
            .take_while(|(k, _)| k.starts_with(&prefix))
            .filter_map(|(k, v)| Some((k.strip_prefix(&prefix)?.to_string(), num(v)?)))
            .filter(|(k, _)| EQ_ROW_KEYS.contains(&k.as_str()))
            .collect();
        let get = |k: &str| row.iter().find(|(n, _)| n == k).map(|(_, v)| *v);
        let biquad = sigma_section(&get, fs).unwrap_or_else(|| {
            warnings.push(format!(
                "{name}: EQ section {} uses filter type {}, not imported (flat)",
                r + 1,
                get("Type").unwrap_or(0.0)
            ));
            Biquad::IDENTITY
        });
        let enabled = get("FilterEnable").is_none_or(|v| v != 0.0);
        let gain_db = get("Gain").unwrap_or(0.0);
        let freq = get("Frequency1").unwrap_or(1000.0);
        let q = get("Q").unwrap_or(1.41).max(1e-3);
        let boost = get("Boost1").unwrap_or(0.0);
        let band = if !enabled {
            None
        } else {
            match get("Type").unwrap_or(0.0) as i64 {
                0 => Some(EqBand::Peaking { freq, gain_db: boost, q }),
                1 => {
                    let slope = get("Slope").unwrap_or(1.0);
                    let q = filter::sigma_eq::shelf_slope_to_q(boost, slope)
                        .unwrap_or(std::f64::consts::FRAC_1_SQRT_2);
                    Some(if get("ShelvingType").unwrap_or(0.0) as i64 == 1 {
                        EqBand::HighShelf { freq, gain_db: boost, q }
                    } else {
                        EqBand::LowShelf { freq, gain_db: boost, q }
                    })
                }
                2 => match get("GeneralType").unwrap_or(0.0) as i64 {
                    0 => Some(EqBand::LowPass { freq, q }),
                    1 => Some(EqBand::HighPass { freq, q }),
                    // Band-pass / stop: SigmaStudio's "Q" field holds a bandwidth in octaves.
                    g => {
                        let q = filter::sigma_eq::octaves_to_q(freq, q, fs);
                        Some(if g == 2 { EqBand::BandPass { freq, q } } else { EqBand::Notch { freq, q } })
                    }
                },
                3 => {
                    let (lp, q) = match get("BandPassType").unwrap_or(0.0) as i64 {
                        0 => (true, 1.0 / 3f64.sqrt()),
                        1 => (false, 1.0 / 3f64.sqrt()),
                        2 => (true, std::f64::consts::FRAC_1_SQRT_2),
                        _ => (false, std::f64::consts::FRAC_1_SQRT_2),
                    };
                    Some(if lp { EqBand::LowPass { freq, q } } else { EqBand::HighPass { freq, q } })
                }
                7 => Some(EqBand::AllPass { freq, q }),
                8 => Some(EqBand::BandPass { freq, q }),
                9 => Some(EqBand::Notch { freq, q }),
                _ => None,
            }
        };
        out.push(EqSection { band, gain_db, biquad });
    }
    out
}

/// The EQ row fields [`sigma_section`] reads.
const EQ_ROW_KEYS: [&str; 16] = [
    "Type",
    "FilterEnable",
    "PhaseShifted",
    "Boost1",
    "Frequency1",
    "Q",
    "Gain",
    "ShelvingType",
    "Slope",
    "GeneralType",
    "BandPassType",
    "Coefficients.B0",
    "Coefficients.B1",
    "Coefficients.B2",
    "Coefficients.A1",
    "Coefficients.A2",
];

/// One EQ section's transfer-function biquad from its SigmaStudio row (`get(field)`), exactly as
/// SigmaStudio computes it: `ADICtrls.Filter.PackData` (row → `EQAlg.GetCoef` arguments; a disabled
/// row is a pass-through) + `filter::sigma_eq` (GetCoef, bit-exact), then "PhaseShifted" negates
/// the numerator. `None` for a filter type adau-editor doesn't implement.
fn sigma_section(get: &dyn Fn(&str) -> Option<f64>, fs: f64) -> Option<Biquad> {
    use filter::sigma_eq as s;
    if get("FilterEnable").is_some_and(|v| v == 0.0) {
        return Some(Biquad::IDENTITY);
    }
    let v = |k: &str, d: f64| get(k).unwrap_or(d);
    let (f, q, gain) = (v("Frequency1", 1000.0), v("Q", 1.41), v("Gain", 0.0));
    let mut b = match v("Type", 0.0) as i64 {
        0 => s::parametric(v("Boost1", 0.0), f, q, gain, fs),
        1 if v("ShelvingType", 0.0) as i64 == 1 => {
            s::high_shelf(v("Boost1", 0.0), f, v("Slope", 1.0), gain, fs)
        }
        1 => s::low_shelf(v("Boost1", 0.0), f, v("Slope", 1.0), gain, fs),
        2 => match v("GeneralType", 0.0) as i64 {
            0 => s::general_low_pass(f, q, gain, fs),
            1 => s::general_high_pass(f, q, gain, fs),
            2 => s::general_band_pass(f, q, gain, fs),
            _ => s::general_band_stop(f, q, gain, fs),
        },
        3 => match v("BandPassType", 0.0) as i64 {
            0 => s::bessel_low_pass(f, gain, fs),
            1 => s::bessel_high_pass(f, gain, fs),
            2 => s::butterworth_low_pass(f, gain, fs),
            _ => s::butterworth_high_pass(f, gain, fs),
        },
        5 => Biquad {
            b0: v("Coefficients.B0", 1.0),
            b1: v("Coefficients.B1", 0.0),
            b2: v("Coefficients.B2", 0.0),
            a1: v("Coefficients.A1", 0.0),
            a2: v("Coefficients.A2", 0.0),
        },
        7 => s::all_pass(f, q, gain, fs),
        8 => s::peaking_band_pass(f, q, gain, fs),
        9 => s::notch(f, q, gain, fs),
        _ => return None,
    };
    if get("PhaseShifted") == Some(1.0) {
        b.b0 = -b.b0;
        b.b1 = -b.b1;
        b.b2 = -b.b2;
    }
    Some(b)
}

/// Write biquad `bq` into section `sec` (1-based) of an EQ cell's coefficients (`0B{sec}`,
/// `1B{sec}`, `2B{sec}`, `1A{sec}`, `2A{sec}`; the A's are stored negated).
fn write_section(names: &[String], params: &mut [f64], sec: usize, bq: &Biquad) {
    let [b0, b1, a1, b2, a2] = bq.to_adau();
    for (key, v) in [("0B", b0), ("1B", b1), ("2B", b2), ("1A", a1), ("2A", a2)] {
        let want = format!("{key}{sec}");
        if let Some(i) = names.iter().position(|n| *n == want) {
            params[i] = v;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_names_parse() {
        assert_eq!(parse_pin_name("O_C14_A0_P5"), Some(PinName { input: false, cell: 14, alg: 0, n: 5 }));
        assert_eq!(parse_pin_name("I_C64_A1_P2"), Some(PinName { input: true, cell: 64, alg: 1, n: 2 }));
        assert_eq!(parse_pin_name("X_C1_A0_P1"), None);
        assert_eq!(parse_pin_name("I_Cx_A0_P1"), None);
    }

    #[test]
    fn output_channels() {
        assert_eq!(digout_of("DAC0"), Some(8));
        assert_eq!(digout_of("DAC3"), Some(11));
        assert_eq!(digout_of("DIG7"), Some(7));
        assert_eq!(digout_of("DAC9"), None);
        assert_eq!(digout_of("x"), None);
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(import(b"not a project").is_err());
        assert!(import(&[]).is_err());
    }

    /// Every SigmaStudio EQ row type imports through its own `sigma_eq` routine (SigmaStudio's
    /// `EQAlg.GetCoef`, checked bit-exact elsewhere) and shows as the matching band; the band-pass /
    /// stop width is in octaves, a disabled row is a pass-through and "PhaseShifted" negates the
    /// numerator.
    #[test]
    fn eq_rows_import_with_sigmastudio_math() {
        use filter::sigma_eq as s;
        let (fs, f, g, gain) = (48000.0, 1500.0, 3.0, -1.0);
        let q = 2.0;
        let oct_q = s::octaves_to_q(f, q, fs);
        // (stored row, SigmaStudio's biquad for it, the band it shows as when checked)
        type Row = (Vec<(&'static str, f64)>, Biquad, Option<EqBand>);
        let rows: Vec<Row> = vec![
            (
                vec![("Type", 0.0), ("Boost1", g), ("Q", q)],
                s::parametric(g, f, q, gain, fs),
                Some(EqBand::Peaking { freq: f, gain_db: g, q }),
            ),
            (
                vec![("Type", 1.0), ("ShelvingType", 0.0), ("Boost1", g), ("Slope", 1.0)],
                s::low_shelf(g, f, 1.0, gain, fs),
                None,
            ),
            (
                vec![("Type", 1.0), ("ShelvingType", 1.0), ("Boost1", g), ("Slope", 1.0)],
                s::high_shelf(g, f, 1.0, gain, fs),
                None,
            ),
            (
                vec![("Type", 2.0), ("GeneralType", 0.0), ("Q", q)],
                s::general_low_pass(f, q, gain, fs),
                Some(EqBand::LowPass { freq: f, q }),
            ),
            (
                vec![("Type", 2.0), ("GeneralType", 1.0), ("Q", q)],
                s::general_high_pass(f, q, gain, fs),
                Some(EqBand::HighPass { freq: f, q }),
            ),
            (
                vec![("Type", 2.0), ("GeneralType", 2.0), ("Q", q)],
                s::general_band_pass(f, q, gain, fs),
                Some(EqBand::BandPass { freq: f, q: oct_q }),
            ),
            (
                vec![("Type", 2.0), ("GeneralType", 3.0), ("Q", q)],
                s::general_band_stop(f, q, gain, fs),
                Some(EqBand::Notch { freq: f, q: oct_q }),
            ),
            (vec![("Type", 3.0), ("BandPassType", 0.0)], s::bessel_low_pass(f, gain, fs), None),
            (vec![("Type", 3.0), ("BandPassType", 1.0)], s::bessel_high_pass(f, gain, fs), None),
            (vec![("Type", 3.0), ("BandPassType", 2.0)], s::butterworth_low_pass(f, gain, fs), None),
            (vec![("Type", 3.0), ("BandPassType", 3.0)], s::butterworth_high_pass(f, gain, fs), None),
            (
                vec![("Type", 7.0), ("Q", q)],
                s::all_pass(f, q, gain, fs),
                Some(EqBand::AllPass { freq: f, q }),
            ),
            (
                vec![("Type", 8.0), ("Q", q)],
                s::peaking_band_pass(f, q, gain, fs),
                Some(EqBand::BandPass { freq: f, q }),
            ),
            (vec![("Type", 9.0), ("Q", q)], s::notch(f, q, gain, fs), Some(EqBand::Notch { freq: f, q })),
            (vec![("Type", 0.0), ("Boost1", g), ("FilterEnable", 0.0)], Biquad::IDENTITY, None),
        ];
        let mut ui = BTreeMap::new();
        for (r, (row, _, _)) in rows.iter().enumerate() {
            for (k, v) in row.iter().chain(&[("Frequency1", f), ("Gain", gain)]) {
                ui.insert(format!("R{r}.{k}"), Val::Float(*v));
            }
        }
        // One more row, phase shifted.
        let n = rows.len();
        for (k, v) in [("Type", 0.0), ("Boost1", g), ("Q", q), ("Frequency1", f), ("PhaseShifted", 1.0)] {
            ui.insert(format!("R{n}.{k}"), Val::Float(v));
        }
        let mut warnings = Vec::new();
        let got = eq_sections(&ui, fs, "eq", &mut warnings);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(got.len(), rows.len() + 1);
        for (r, ((row, biquad, band), sec)) in rows.iter().zip(&got).enumerate() {
            assert_eq!(sec.biquad, *biquad, "row {r} {row:?}");
            if band.is_some() {
                assert_eq!(sec.band, *band, "row {r} {row:?}");
            }
            assert_eq!(sec.gain_db, gain, "row {r}");
        }
        let b = s::parametric(g, f, q, 0.0, fs);
        assert_eq!(got[n].biquad, Biquad { b0: -b.b0, b1: -b.b1, b2: -b.b2, ..b });
    }

    /// A synthetic project in SigmaStudio's format (`tests/data/dspproj/`).
    fn fixture(name: &str) -> Vec<u8> {
        let path = format!("{}/tests/data/dspproj/{name}.dspproj", env!("CARGO_MANIFEST_DIR"));
        std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    /// Compressor curves (standard + free-form) and first-order filters stored in the host fields
    /// / snapshot SigmaStudio packs from import to the coefficients of the schematic built here
    /// (the curve SigmaStudio packs, the first-order settings through `FistOrderSingle`'s own
    /// math). The fixture holds exactly this schematic.
    #[test]
    fn curves_and_first_order_import() {
        use crate::compile::compile_ic;
        use crate::params::Ctx;
        use crate::schematic::{Ic, PinRef};
        let mut ic = Ic::new();
        let input = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 1 });
        let mut extra = Vec::new();
        for class in ["MonoAlg", "PeakRMSCombo", "TwoChannelSingleDetect", "StdRMSCompressorAlg_2ndGen"] {
            let layout = crate::support::param_layout(class, 0);
            let mut p = vec![0.0; layout.names.len()];
            layout.apply(&layout.defaults(), Ctx::new(48000.0, 0), &mut p, true);
            let id = ic.add(class, p);
            let c = &mut ic.cells[id as usize];
            let (std, general) = if class.starts_with("Std") {
                (
                    Some(StdCompressorCurve {
                        threshold_db: -12.0,
                        ratio: 4.0,
                        expander_ratio: 1.0,
                        knee: 10.0,
                    }),
                    None,
                )
            } else {
                let g = GeneralCurve {
                    points: vec![(-90.0, -90.0), (-40.0, -40.0), (-20.0, -22.5), (6.0, -12.0)],
                    soft_knee: true,
                };
                (None, Some(g))
            };
            assert!(write_curve(c, std.as_ref(), general.as_ref(), 0.0), "{class}");
            extra.push((id, std, general));
        }
        for (kind, freq, gain_db, invert, enabled) in [
            (FirstOrderKind::HighPass, 250.0, 2.0, true, true),
            (FirstOrderKind::AllPass, 3000.0, 0.0, false, true),
            (FirstOrderKind::LowPass, 800.0, -3.0, false, false),
        ] {
            let fo = FirstOrder { kind, freq, gain_db, invert, enabled };
            ic.add("FistOrderSingle", fo.coeffs(48000.0).to_vec());
        }
        for id in 1..ic.cells.len() as u32 {
            let class = ic.cells[id as usize].cell_type.clone();
            for k in 0..crate::support::pin_counts(&class, 0).0 {
                let to = PinRef { cell: id, pin: crate::support::schematic_pin(&class, 0, true, k) };
                ic.connect(PinRef { cell: input, pin: 1 }, to);
            }
        }
        let cells = ic
            .cells
            .iter()
            .map(|c| {
                let e = extra.iter().find(|e| e.0 == c.id);
                ImportedCell {
                    cell: c.clone(),
                    name: c.cell_type.clone(),
                    supported: true,
                    std_curve: e.and_then(|e| e.1),
                    general_curve: e.and_then(|e| e.2.clone()),
                    ..Default::default()
                }
            })
            .collect();
        let wires = ic.nets.iter().flat_map(|n| n.to.iter().map(move |t| (n.from, *t))).collect();
        let p = Project { cells, wires, ..Default::default() };
        let back = import(&fixture("curves")).unwrap();
        assert!(back.warnings.is_empty(), "{:?}", back.warnings);
        let (a, b) = (compile_ic(&p.ic()).unwrap(), compile_ic(&back.ic()).unwrap());
        assert_eq!(a.program, b.program);
        assert_eq!(a.params, b.params);
        let fo: Vec<_> = back.cells.iter().filter_map(|c| c.first_order).collect();
        assert_eq!(fo.len(), 3);
        assert!(fo[0].invert && fo[0].kind == FirstOrderKind::HighPass && !fo[2].enabled);
    }

    /// Cell settings import: every family with a stored-settings mapping, at non-default control
    /// values (a pick inside each control's range), plus EQ rows (SigmaStudio types and custom
    /// coefficients), a crossover design and its Link boxes. The fixture holds exactly the
    /// schematic built here, with those settings in SigmaStudio's host fields.
    #[test]
    fn settings_import() {
        use crate::compile::compile_ic;
        use crate::filter::{sigma_eq, Crossover, CrossoverType as T};
        use crate::params::{self, Ctx, Kind};
        use crate::schematic::{Ic, PinRef};
        let mut ic = Ic::new();
        let input = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 1 });
        let classes: &[(&str, u16)] = &[
            ("sin_lookupAlg1940", 0),
            ("SquareAlg", 0),
            ("DCInpAlg", 0),
            ("Gain1940AlgNS", 0),
            ("SWGain1940DBAlg", 1),
            ("ExtSWGainDB", 1),
            ("MuteNoSlewAlg", 1),
            ("EQ1940Invert", 0),
            ("limiterAlg", 0),
            ("MultCtrlDelGrowAlg", 1),
            ("MultCtrlMixer1940Alg", 2),
            ("SingleCtrlMixer1940", 2),
            ("MultiCtrlSplitter", 2),
            ("SingleCtrlSplit", 2),
            ("StereoMixerAlg", 2),
            ("MonoAlg", 0),
            ("StdRMSCompressorAlg_2ndGen", 0),
        ];
        for &(class, repeat) in classes {
            let id = if repeat > 0 { ic.add_repeated(class, vec![], repeat) } else { ic.add(class, vec![]) };
            let c = &mut ic.cells[id as usize];
            if class == "MultCtrlDelGrowAlg" {
                c.max_delay = Some(480);
            }
            let layout = crate::support::param_layout(class, c.repeat);
            let mut values = layout.defaults();
            for (k, ctrl) in params::controls(class).iter().enumerate() {
                for j in 0..layout.counts[k] {
                    values[layout.value_index(k, j)] = match ctrl.kind {
                        Kind::Boolean => 1.0 - ctrl.default,
                        _ => {
                            let x = ctrl.min + (ctrl.max - ctrl.min) * (0.6 + 0.1 * j as f64);
                            // Values SigmaStudio's controls can hold: whole-number spin boxes, a
                            // limiter threshold above -24 dB.
                            let whole = ctrl.step.is_some_and(|s| s >= 1.0)
                                || matches!(ctrl.unit.as_deref(), Some("ms" | "dB/s"));
                            if class == "limiterAlg" && ctrl.label == "Threshold" {
                                -12.0
                            } else if ctrl.kind.is_integer() || whole {
                                x.round()
                            } else {
                                (x * 100.0).round() / 100.0
                            }
                        }
                    };
                }
            }
            c.params = vec![0.0; layout.names.len()];
            layout.apply(
                &values,
                Ctx::new(48000.0, c.repeat).with_max_delay(c.max_delay),
                &mut c.params,
                true,
            );
        }
        let mut eq = HashMap::new();
        let bell = sigma_eq::parametric(4.5, 1234.0, 2.0, -1.5, 48000.0);
        let custom = Biquad { b0: 0.5, b1: 0.25, b2: 0.125, a1: -0.5, a2: 0.25 };
        for (class, bq, band) in [
            ("EQ1940Single", bell, Some(EqBand::Peaking { freq: 1234.0, gain_db: 4.5, q: 2.0 })),
            ("EQ1940Single", custom, None),
        ] {
            let id = ic.add(class, vec![bq.b0, bq.b1, bq.b2, -bq.a1, -bq.a2]);
            eq.insert(id, (band, bq));
        }
        let mut xo = Crossover::three_way(T::LinkwitzRiley48, 300.0, 2500.0, 48000.0);
        xo.low = CrossoverEdge::new(T::Butterworth18, 320.0);
        xo.mid_high = CrossoverEdge::new(T::Bessel12, 2600.0);
        xo.mid_gain_db = -3.0;
        xo.high_invert = true;
        ic.add_crossover("CrossoverFilter3WayAlgDP", xo);
        // Everything fed from the input (sources have no inputs).
        for id in 1..ic.cells.len() as u32 {
            let (class, repeat) = (ic.cells[id as usize].cell_type.clone(), ic.cells[id as usize].repeat);
            for k in 0..crate::support::pin_counts(&class, repeat).0 {
                let to = PinRef { cell: id, pin: crate::support::schematic_pin(&class, repeat, true, k) };
                ic.connect(PinRef { cell: input, pin: 1 }, to);
            }
        }
        let cells = ic
            .cells
            .iter()
            .enumerate()
            .map(|(i, c)| ImportedCell {
                cell: c.clone(),
                name: format!("{}{i}", c.cell_type),
                pos: (100.0 * i as f32, 100.0),
                supported: true,
                eq: eq
                    .get(&c.id)
                    .map(|&(band, biquad)| vec![EqSection { band, gain_db: -1.5, biquad }])
                    .unwrap_or_default(),
                crossover_links: (false, true),
                ..Default::default()
            })
            .collect();
        let wires = ic.nets.iter().flat_map(|n| n.to.iter().map(move |t| (n.from, *t))).collect();
        let p = Project { cells, wires, ..Default::default() };
        let back = import(&fixture("settings")).unwrap();
        let (a, b) = (compile_ic(&p.ic()).unwrap(), compile_ic(&back.ic()).unwrap());
        assert_eq!(a.program, b.program);
        for (x, y) in a.params.iter().zip(&b.params) {
            let name =
                a.spi_map.iter().filter(|s| s.1 <= x.0).max_by_key(|s| s.1).map_or("?", |s| s.0.as_str());
            assert_eq!(x, y, "{name}: {} built, {} imported", x.1.to_f64(), y.1.to_f64());
        }
        let xo_back = back.cells.iter().find_map(|c| c.cell.design).unwrap();
        assert_eq!(xo_back, xo);
        assert_eq!(back.cells.last().unwrap().crossover_links, (false, true));
    }
}
