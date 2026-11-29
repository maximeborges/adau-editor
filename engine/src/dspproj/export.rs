//! Export a schematic as a SigmaStudio `.dspproj` that SigmaStudio itself opens and compiles.
//!
//! SigmaStudio's project format is a `BinaryFormatter` dump of its whole object graph — cells,
//! algorithms, pins, UI snapshots, hardware view — so rather than reconstructing those objects
//! field by field, the exporter copies them from a template LIBRARY that SigmaStudio built itself:
//! one project holding one instance of every supported cell class (and some grown variants), plus
//! the IC / EEPROM / USBi hardware view and one link (adau-editor-re's `tools/oracle/build_library.py`, shipped
//! zlib-compressed as `data/dspproj_library.bin`). An export is that project's skeleton with the
//! library cells replaced by copies of the cells the schematic uses — every object id and SigmaStudio
//! part id (`nid`) renumbered, names, positions and pin names (`{I|O}_C{cell nid}_A0_P{n}`)
//! patched — and one copied link per wire. The IC input's checked channels (`ins`), each DAC output's
//! selection and the control registers are patched in place.
//!
//! Algorithm instance names are `{class}{n}` (n per class, in cell order) — the names this crate's
//! compiler uses for the spi_map — and the document lists cells in the schematic's order, so
//! SigmaStudio's compile of an export emits the same program as ours.

mod settings;

use super::raw::{self, Elem, Member, Meta, Rec, Stream};
use super::Project;
use crate::schematic::{Boundary, CellInstance};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

static LIBRARY: &[u8] = include_bytes!("../../data/dspproj_library.bin");

/// The register snapshot names of the control registers 0x081C.. (see the importer).
use super::SNAPSHOT_REGISTERS;

/// An exported project.
#[derive(Debug, Clone)]
pub struct Export {
    /// The `.dspproj` file contents.
    pub bytes: Vec<u8>,
    /// Anything that didn't export exactly (cells skipped, parameters left at defaults).
    pub warnings: Vec<String>,
}

/// Export `project` (cells in schematic order, wires, registers) as a `.dspproj` named `name`.
/// Unsupported (placeholder) cells and their wires are left out with a warning.
pub fn export(project: &Project, name: &str) -> Result<Export, String> {
    let lib = Library::load()?;
    let mut b = Builder::new(&lib);
    let mut warnings = Vec::new();

    // Cells.
    let mut ords: HashMap<String, u32> = HashMap::new();
    let mut host_ords: HashMap<String, u32> = HashMap::new();
    let mut placed: HashMap<u32, Placed> = HashMap::new();
    let mut texts = Vec::new();
    for (i, c) in project.cells.iter().enumerate() {
        if !c.supported {
            warnings.push(format!("{}: not supported here, left out", c.name));
            continue;
        }
        let Some(tmpl) = lib.template(&c.cell) else {
            warnings.push(format!(
                "{} ({}{}): no SigmaStudio template for this class, left out",
                c.name,
                c.cell.cell_type,
                if c.cell.repeat > 1 { format!(" × {}", c.cell.repeat) } else { String::new() }
            ));
            continue;
        };
        let ord = ords.entry(c.cell.cell_type.clone()).or_insert(0);
        *ord += 1;
        let text = format!("{}{}", c.cell.cell_type, ord);
        let p = b.place_cell(tmpl, c, &text, &mut host_ords, &mut warnings)?;
        placed.insert(i as u32, p);
        texts.push(text);
    }

    // Wires, ordered by destination: SigmaStudio emits the algorithms reached in one round of its link
    // pass in the document order of the links that reach them.
    let mut wires = project.wires.clone();
    wires.sort_by_key(|(_, to)| (to.cell, to.pin));
    for (from, to) in &wires {
        let (Some(f), Some(t)) = (placed.get(&from.cell), placed.get(&to.cell)) else { continue };
        let (Some(fp), Some(tp)) = (f.pin(false, from.pin), t.pin(true, to.pin)) else {
            warnings.push(format!(
                "wire {}:{} → {}:{}: pin not on the SigmaStudio cell",
                from.cell, from.pin, to.cell, to.pin
            ));
            continue;
        };
        b.place_link(fp, tp)?;
    }

    b.finish(name, &project.registers);
    let bytes = raw::write(&b.s);

    // SigmaStudio compiles in the order its link pass reaches the algorithms; say so when that isn't
    // the schematic's order (then its program differs from this crate's).
    let back = super::import(&bytes)?;
    if let Some(i) = texts.iter().zip(&back.cells).position(|(a, b)| *a != b.name) {
        warnings.push(format!(
            "SigmaStudio will compile the cells in another order (its #{} is {}, here {}), so its program differs",
            i + 1,
            back.cells[i].name,
            texts[i]
        ));
    }
    Ok(Export { bytes, warnings })
}

/// Per template cell: `(class, inputs, outputs, records, bytes, records shared with other templates)`.
pub type TemplateStats = (String, usize, usize, usize, usize, usize);

/// Template library maintenance: [`TemplateStats`] of every template of an uncompressed library
/// `.dspproj` (adau-editor-re's `tools/oracle/build_library.py`).
#[doc(hidden)]
pub fn library_stats(bytes: &[u8]) -> Result<Vec<TemplateStats>, String> {
    let lib = Library::parse(bytes)?;
    let closures: Vec<_> = lib
        .cells
        .iter()
        .map(|(k, &i)| {
            let mut set = BTreeSet::new();
            lib.closure(&[i], &lib.base, &mut set);
            (k, set)
        })
        .collect();
    let mut shared: HashMap<usize, usize> = HashMap::new();
    for (_, set) in &closures {
        for &k in set {
            *shared.entry(k).or_default() += 1;
        }
    }
    let mut out = Vec::new();
    for ((class, ins, outs), set) in closures {
        let s = Stream {
            records: set.iter().map(|&k| lib.s.records[k].clone()).collect(),
            ..lib.s.clone_header()
        };
        let overlap = set.iter().filter(|k| shared[k] > 1).count();
        out.push((class.clone(), *ins, *outs, set.len(), raw::write(&s).len(), overlap));
    }
    out.sort();
    Ok(out)
}

/// Template library maintenance: an uncompressed library `.dspproj` reduced to one template per
/// `(class, inputs, outputs)` plus a link, anonymized, zlib-compressed (`data/dspproj_library.bin`).
/// Also returns the uncompressed size.
#[doc(hidden)]
pub fn pack_library(bytes: &[u8]) -> Result<(Vec<u8>, usize), String> {
    let lib = Library::parse(bytes)?;
    let mut keep: Vec<usize> = lib.cells.values().copied().chain([lib.link]).collect();
    keep.sort();
    let nodes = keep.iter().filter_map(|&i| raw::rec_id(&lib.s.records[i])).collect();
    let mut b = Builder { lib: &lib, s: lib.s.clone(), nodes, next_pos: 0, next_nid: 0 };
    b.set_nodes();
    b.anonymize();
    b.gc();
    let out = raw::write(&b.s);
    Ok((miniz_oxide::deflate::compress_to_vec_zlib(&out, 10), out.len()))
}

/// Template library maintenance: replace the `class` template of a packed library
/// (`data/dspproj_library.bin`) by that class's cell in the SigmaStudio project `donor` — for a
/// class whose constructed template got a host control SigmaStudio's toolbox doesn't use (the
/// `FistOrderSingle` template came out with the all-pass `FistOrder` host, which can't drive it;
/// the toolbox's "General (1st order)" is `GenFirstOrder`). Returns the repacked library.
#[doc(hidden)]
pub fn graft_library(packed: &[u8], donor: &[u8], class: &str) -> Result<Vec<u8>, String> {
    let bytes =
        miniz_oxide::inflate::decompress_to_vec_zlib(packed).map_err(|e| format!("library: {e:?}"))?;
    let lib = Library::parse(&bytes)?;
    let d = Library::parse(donor)?;
    let (sig, &cell) = d.cells.iter().find(|(k, _)| k.0 == class).ok_or("donor has no such cell")?;
    let &old = lib.cells.get(sig).ok_or("library has no such template")?;
    let old_id = raw::rec_id(&lib.s.records[old]).ok_or("template without id")?;
    let mut set = BTreeSet::new();
    d.closure(&[cell], &d.base, &mut set);
    let mut s = lib.s.clone();
    let mut next = raw::max_object_id(&s) + 1;
    let mut map = HashMap::new();
    for &i in &set {
        raw::visit(&d.s.records[i], &mut |r| {
            if let Some(id) = raw::rec_id(r) {
                map.insert(id, if id < 0 { -next } else { next });
                next += 1;
            }
        });
    }
    // References into the donor's skeleton: strings (the IC name) are matched by value in the
    // library's skeleton; anything else can't be grafted.
    let mut extra = Vec::new();
    let mut out: Vec<Rec> = set.iter().map(|&i| d.s.records[i].clone()).collect();
    let mut err = None;
    for r in &mut out {
        raw::visit_mut(r, &mut |r| match r {
            Rec::Ref(id) => match map.get(id) {
                Some(&n) => *id = n,
                None => match d.obj(*id) {
                    Some(Rec::Str { s: text, .. }) => {
                        let found = lib.base.iter().find_map(|&b| {
                            let mut hit = None;
                            raw::visit(&lib.s.records[b], &mut |r| {
                                if let Rec::Str { id, s } = r {
                                    if s == text && hit.is_none() {
                                        hit = Some(*id);
                                    }
                                }
                            });
                            hit
                        });
                        let n = found.unwrap_or_else(|| {
                            next += 1;
                            extra.push(Rec::Str { id: next - 1, s: text.clone() });
                            next - 1
                        });
                        map.insert(*id, n);
                        *id = n;
                    }
                    _ => err = Some(format!("donor cell references skeleton object {id}")),
                },
            },
            Rec::Class { id, meta_ref, .. } => {
                *id = map[id];
                *meta_ref = meta_ref.and_then(|m| map.get(&m).copied());
            }
            Rec::Str { id, .. }
            | Rec::PrimArray { id, .. }
            | Rec::Array { id, .. }
            | Rec::BinArray { id, .. } => *id = map[id],
            _ => {}
        });
    }
    if let Some(e) = err {
        return Err(e);
    }
    let new_id = map[&raw::rec_id(&d.s.records[cell]).ok_or("donor cell without id")?];
    let root = s.root;
    if let Some(Rec::Class { values, .. }) = find_in_mut(&mut s.records, root) {
        for v in values {
            if let Member::Rec(Rec::Ref(id)) = v {
                if *id == old_id {
                    *id = new_id;
                }
            }
        }
    }
    s.records.extend(extra);
    s.records.extend(out);
    Ok(pack_library(&raw::write(&s))?.0)
}

/// A pin of a placed cell.
#[derive(Debug, Clone)]
struct PinInfo {
    input: bool,
    n: u16,
    nid: i32,
    pai: i32,
    name: String,
    /// `(dir, signal, data)` enum values.
    kinds: [i32; 3],
    /// Canvas position of the pin's tip (approximate).
    at: (f32, f32),
}

struct Placed {
    pins: Vec<PinInfo>,
}

impl Placed {
    fn pin(&self, input: bool, n: u16) -> Option<&PinInfo> {
        self.pins.iter().find(|p| p.input == input && p.n == n)
    }
}

/// The parsed template library.
struct Library {
    s: Stream,
    /// Object id → index of the top-level record that defines it.
    owner: HashMap<i32, usize>,
    /// Top-level records of the document skeleton (all but the schematic's cells and links).
    base: BTreeSet<usize>,
    /// `(algorithm class, inputs, outputs)` → the host cell's top-level record.
    cells: HashMap<(String, usize, usize), usize>,
    /// A `BaseLink`'s top-level record.
    link: usize,
}

impl Library {
    fn load() -> Result<Library, String> {
        let bytes = miniz_oxide::inflate::decompress_to_vec_zlib(LIBRARY)
            .map_err(|e| format!("template library: {e:?}"))?;
        Library::parse(&bytes)
    }

    fn parse(bytes: &[u8]) -> Result<Library, String> {
        let mut s = raw::parse(bytes)?;
        hoist_shared(&mut s);
        let mut owner = HashMap::new();
        for (i, r) in s.records.iter().enumerate() {
            raw::visit(r, &mut |r| {
                if let Some(id) = raw::rec_id(r) {
                    owner.insert(id, i);
                }
            });
        }
        let root = *owner.get(&s.root).ok_or("template library: no root")?;
        let mut lib = Library { s, owner, base: BTreeSet::new(), cells: HashMap::new(), link: usize::MAX };

        // The skeleton: everything the document reaches except through its schematic node list.
        let doc = &lib.s.records[root];
        let Rec::Class { meta, values, .. } = doc else { return Err("template library: bad root".into()) };
        let mut start = vec![root];
        let mut nodes = Vec::new();
        for (m, v) in meta.members.iter().zip(values) {
            let ids = refs_of_member(v);
            if m.starts_with("lyr") && m.contains("node") {
                nodes.extend(ids.into_iter().filter_map(|id| lib.owner.get(&id).copied()));
            } else {
                start.extend(ids.into_iter().filter_map(|id| lib.owner.get(&id).copied()));
            }
        }
        let mut base = BTreeSet::from([root]);
        lib.closure(&start[1..], &BTreeSet::new(), &mut base);
        lib.base = base;

        for &n in &nodes {
            let r = &lib.s.records[n];
            let Rec::Class { meta, .. } = r else { continue };
            if meta.name.ends_with(".BaseLink") {
                lib.link = n;
            } else if let Some((class, ins, outs)) = lib.cell_signature(r) {
                lib.cells.entry((class, ins, outs)).or_insert(n);
            }
        }
        if lib.link == usize::MAX {
            return Err("template library: no link".into());
        }
        Ok(lib)
    }

    fn obj(&self, id: i32) -> Option<&Rec> {
        find_in(std::slice::from_ref(&self.s.records[*self.owner.get(&id)?]), id)
    }

    fn deref<'a>(&'a self, m: &'a Member) -> Option<&'a Rec> {
        match m {
            Member::Rec(Rec::Ref(id)) => self.obj(*id),
            Member::Rec(r) => Some(r),
            Member::Prim(..) => None,
        }
    }

    /// `(class, inputs, outputs)` of a single-algorithm host cell.
    fn cell_signature(&self, host: &Rec) -> Option<(String, usize, usize)> {
        let algs = self.deref(raw::member(host, "algs")?)?;
        let items = self.list(algs);
        let [alg] = items.as_slice() else { return None };
        let Rec::Class { meta, .. } = alg else { return None };
        let class = meta.name.rsplit('.').next()?.to_string();
        let pins = self.list(self.deref(raw::member(alg, "pins")?)?);
        let mut io = (0, 0);
        for p in pins {
            let name = self.deref(raw::member(p, "name")?).and_then(|n| match n {
                Rec::Str { s, .. } => Some(s.as_str()),
                _ => None,
            })?;
            match &name[..2] {
                "I_" => io.0 += 1,
                "O_" => io.1 += 1,
                _ => return None,
            }
        }
        Some((class, io.0, io.1))
    }

    /// The items of an `ArrayList`.
    fn list<'a>(&'a self, list: &'a Rec) -> Vec<&'a Rec> {
        let size = raw::get_i32(list, "_size").unwrap_or(0).max(0) as usize;
        let Some(arr) = raw::member(list, "_items").and_then(|m| self.deref(m)) else { return vec![] };
        let Rec::Array { elems, .. } = arr else { return vec![] };
        elems
            .iter()
            .take(size)
            .filter_map(|e| match e {
                Rec::Ref(id) => self.obj(*id),
                r => Some(r),
            })
            .collect()
    }

    /// Every top-level record reachable from `start`, not crossing `stop`.
    fn closure(&self, start: &[usize], stop: &BTreeSet<usize>, set: &mut BTreeSet<usize>) {
        let mut work: Vec<usize> = start.iter().copied().filter(|i| !stop.contains(i)).collect();
        while let Some(i) = work.pop() {
            if !set.insert(i) {
                continue;
            }
            raw::visit(&self.s.records[i], &mut |r| {
                if let Rec::Ref(id) = r {
                    if let Some(&o) = self.owner.get(id) {
                        if !stop.contains(&o) && !set.contains(&o) {
                            work.push(o);
                        }
                    }
                }
            });
        }
    }

    /// The template cell for `cell`: its class with the same pin counts.
    fn template(&self, cell: &CellInstance) -> Option<usize> {
        let (ins, outs) = match &cell.boundary {
            Some(Boundary::In { .. }) => return self.by_class("ICSigma100In"),
            Some(Boundary::Out { .. }) => return self.by_class("ICSigma100Out"),
            None => crate::compile::cell_pins(cell)
                .unwrap_or_else(|_| crate::support::pin_counts(&cell.cell_type, cell.repeat)),
        };
        self.cells.get(&(cell.cell_type.clone(), ins, outs)).copied()
    }

    fn by_class(&self, class: &str) -> Option<usize> {
        self.cells.iter().find(|((c, ..), _)| c == class).map(|(_, &i)| i)
    }
}

/// Make every object that is written inline inside one top-level record but referenced from another
/// (e.g. the IC name string all algorithms share, first written inside the first algorithm) a
/// top-level record of its own, so a cell's copy takes just that object, not its first user.
fn hoist_shared(s: &mut Stream) {
    loop {
        let mut owner = HashMap::new();
        for (i, r) in s.records.iter().enumerate() {
            raw::visit(r, &mut |r| {
                if let Some(id) = raw::rec_id(r) {
                    owner.insert(id, i);
                }
            });
        }
        let mut hoist = HashSet::new();
        for (i, r) in s.records.iter().enumerate() {
            raw::visit(r, &mut |r| {
                if let Rec::Ref(id) = r {
                    if let Some(&o) = owner.get(id) {
                        if o != i && raw::rec_id(&s.records[o]) != Some(*id) {
                            hoist.insert(*id);
                        }
                    }
                }
            });
        }
        if hoist.is_empty() {
            return;
        }
        let mut out = Vec::with_capacity(s.records.len() + hoist.len());
        for mut r in std::mem::take(&mut s.records) {
            let mut taken = Vec::new();
            let top = raw::rec_id(&r);
            raw::visit_mut(&mut r, &mut |r| {
                if let Some(id) = raw::rec_id(r).filter(|id| Some(*id) != top && hoist.contains(id)) {
                    taken.push(std::mem::replace(r, Rec::Ref(id)));
                }
            });
            out.push(r);
            out.extend(taken);
        }
        s.records = out;
    }
}

/// Object ids a member references (directly, or inside an inline record).
fn refs_of_member(m: &Member) -> Vec<i32> {
    let mut out = Vec::new();
    if let Member::Rec(r) = m {
        raw::visit(r, &mut |r| {
            if let Rec::Ref(id) = r {
                out.push(*id);
            }
        });
    }
    out
}

fn find_in(recs: &[Rec], id: i32) -> Option<&Rec> {
    fn go(r: &Rec, id: i32) -> Option<&Rec> {
        if raw::rec_id(r) == Some(id) {
            return Some(r);
        }
        match r {
            Rec::Class { values, .. } => values.iter().find_map(|v| match v {
                Member::Rec(c) => go(c, id),
                _ => None,
            }),
            Rec::Array { elems, .. } => elems.iter().find_map(|e| go(e, id)),
            Rec::BinArray { elems, .. } => elems.iter().find_map(|e| match e {
                Elem::Rec(c) => go(c, id),
                _ => None,
            }),
            _ => None,
        }
    }
    recs.iter().find_map(|r| go(r, id))
}

fn find_in_mut(recs: &mut [Rec], id: i32) -> Option<&mut Rec> {
    fn go(r: &mut Rec, id: i32) -> Option<&mut Rec> {
        if raw::rec_id(r) == Some(id) {
            return Some(r);
        }
        match r {
            Rec::Class { values, .. } => values.iter_mut().find_map(|v| match v {
                Member::Rec(c) => go(c, id),
                _ => None,
            }),
            Rec::Array { elems, .. } => elems.iter_mut().find_map(|e| go(e, id)),
            Rec::BinArray { elems, .. } => elems.iter_mut().find_map(|e| match e {
                Elem::Rec(c) => go(c, id),
                _ => None,
            }),
            _ => None,
        }
    }
    recs.iter_mut().find_map(|r| go(r, id))
}

/// The object id behind member `name` (a reference, or an inline record's own id).
fn member_id(r: &Rec, name: &str) -> Option<i32> {
    match raw::member(r, name)? {
        Member::Rec(Rec::Ref(id)) => Some(*id),
        Member::Rec(r) => raw::rec_id(r),
        Member::Prim(..) => None,
    }
}

/// Ids of the first `_size` items of the `ArrayList` `list` (object items only).
fn list_ids(recs: &[Rec], list: i32) -> Vec<i32> {
    let Some(l) = find_in(recs, list) else { return vec![] };
    let size = raw::get_i32(l, "_size").unwrap_or(0).max(0) as usize;
    let Some(arr) = member_id(l, "_items").and_then(|a| find_in(recs, a)) else { return vec![] };
    let Rec::Array { elems, .. } = arr else { return vec![] };
    elems
        .iter()
        .take(size)
        .filter_map(|e| match e {
            Rec::Ref(id) => Some(*id),
            r => raw::rec_id(r),
        })
        .collect()
}

fn get_str(recs: &[Rec], owner: i32, name: &str) -> Option<String> {
    let id = member_id(find_in(recs, owner)?, name)?;
    match find_in(recs, id)? {
        Rec::Str { s, .. } => Some(s.clone()),
        _ => None,
    }
}

fn set_str(recs: &mut [Rec], owner: i32, name: &str, value: &str) -> bool {
    let Some(id) = find_in(recs, owner).and_then(|o| member_id(o, name)) else { return false };
    match find_in_mut(recs, id) {
        Some(Rec::Str { s, .. }) => {
            *s = value.to_string();
            true
        }
        _ => false,
    }
}

fn set_num(recs: &mut [Rec], owner: i32, name: &str, v: f64) -> bool {
    find_in_mut(recs, owner).is_some_and(|r| raw::set_num(r, name, v))
}

fn get_num(recs: &[Rec], owner: i32, name: &str) -> Option<f64> {
    match raw::member(find_in(recs, owner)?, name)? {
        Member::Prim(t, raw) => prim_value(*t, raw),
        _ => None,
    }
}

fn prim_value(t: u8, raw: &[u8]) -> Option<f64> {
    Some(match t {
        1 => raw.first().copied()? as f64,
        6 => f64::from_le_bytes(raw.get(..8)?.try_into().ok()?),
        8 => i32::from_le_bytes(raw.get(..4)?.try_into().ok()?) as f64,
        9 => i64::from_le_bytes(raw.get(..8)?.try_into().ok()?) as f64,
        11 => f32::from_le_bytes(raw.get(..4)?.try_into().ok()?) as f64,
        _ => return None,
    })
}

/// An enum value-type record's `value__`.
fn enum_value(recs: &[Rec], owner: i32, name: &str) -> i32 {
    find_in(recs, owner)
        .and_then(|o| member_id(o, name))
        .and_then(|e| get_num(recs, e, "value__"))
        .unwrap_or(0.0) as i32
}

fn set_enum(recs: &mut [Rec], owner: i32, name: &str, v: i32) {
    if let Some(e) = find_in(recs, owner).and_then(|o| member_id(o, name)) {
        set_num(recs, e, "value__", v as f64);
    }
}

/// Builds the exported stream.
struct Builder<'l> {
    lib: &'l Library,
    s: Stream,
    /// Cells and links, in document order.
    nodes: Vec<i32>,
    next_pos: i32,
    next_nid: i32,
}

impl<'l> Builder<'l> {
    fn new(lib: &'l Library) -> Self {
        let records: Vec<Rec> = lib.base.iter().map(|&i| lib.s.records[i].clone()).collect();
        let max = raw::max_object_id(&lib.s);
        // SigmaStudio part ids of the skeleton (IC, its pins, hardware view) stay as they are.
        let mut max_nid = 0;
        for r in &records {
            raw::visit(r, &mut |r| {
                if let Some(n) = raw::get_i32(r, "nid") {
                    max_nid = max_nid.max(n);
                }
            });
        }
        Builder {
            lib,
            s: Stream { records, ..lib.s.clone_header() },
            nodes: Vec::new(),
            next_pos: max + 1,
            next_nid: max_nid + 1,
        }
    }

    fn nid(&mut self) -> i32 {
        self.next_nid += 1;
        self.next_nid - 1
    }

    /// Copy library top-level records `set` with fresh object ids; returns the copies and the id map.
    fn clone_set(&mut self, set: &BTreeSet<usize>) -> (Vec<Rec>, HashMap<i32, i32>) {
        let mut map = HashMap::new();
        for &i in set {
            raw::visit(&self.lib.s.records[i], &mut |r| {
                if let Some(id) = raw::rec_id(r) {
                    // One counter for both: `BinaryFormatter` reads a value type's id -n as n.
                    self.next_pos += 1;
                    let new = if id < 0 { 1 - self.next_pos } else { self.next_pos - 1 };
                    map.insert(id, new);
                }
            });
        }
        let mut out: Vec<Rec> = set.iter().map(|&i| self.lib.s.records[i].clone()).collect();
        for r in &mut out {
            raw::visit_mut(r, &mut |r| match r {
                Rec::Ref(id) => {
                    if let Some(&n) = map.get(id) {
                        *id = n;
                    }
                }
                Rec::Class { id, meta_ref, .. } => {
                    if let Some(&n) = map.get(id) {
                        *id = n;
                    }
                    if let Some(m) = meta_ref {
                        if let Some(&n) = map.get(m) {
                            *m = n;
                        }
                    }
                }
                Rec::Str { id, .. }
                | Rec::PrimArray { id, .. }
                | Rec::Array { id, .. }
                | Rec::BinArray { id, .. } => {
                    if let Some(&n) = map.get(id) {
                        *id = n;
                    }
                }
                _ => {}
            });
        }
        (out, map)
    }

    fn place_cell(
        &mut self,
        tmpl: usize,
        imported: &super::ImportedCell,
        text: &str,
        host_ords: &mut HashMap<String, u32>,
        warnings: &mut Vec<String>,
    ) -> Result<Placed, String> {
        let (cell, pos) = (&imported.cell, imported.pos);
        let mut set = BTreeSet::new();
        self.lib.closure(&[tmpl], &self.lib.base, &mut set);
        let (mut c, map) = self.clone_set(&set);
        let host = map[&raw::rec_id(&self.lib.s.records[tmpl]).ok_or("template cell without id")?];
        let bad = || format!("{}: malformed template cell", cell.cell_type);

        // Part ids: the host first, then everything else that has one, in record order.
        let old_host_nid = find_in(&c, host).and_then(|h| raw::get_i32(h, "nid")).ok_or_else(bad)?;
        let host_nid = self.nid();
        set_num(&mut c, host, "nid", host_nid as f64);
        let mut nids = vec![];
        for r in &c {
            raw::visit(r, &mut |r| {
                if raw::rec_id(r) != Some(host) && raw::get_i32(r, "nid").is_some() {
                    nids.extend(raw::rec_id(r));
                }
            });
        }
        for id in nids {
            let n = self.nid();
            set_num(&mut c, id, "nid", n as f64);
        }

        // Name and position.
        let lib_name = get_str(&c, host, "name").unwrap_or_default();
        let prefix = lib_name.trim_end_matches(|ch: char| ch.is_ascii_digit()).to_string();
        let ord = host_ords.entry(prefix.clone()).or_insert(0);
        *ord += 1;
        set_str(&mut c, host, "name", &format!("{prefix}{ord}"));
        set_num(&mut c, host, "x", pos.0 as f64);
        set_num(&mut c, host, "y", pos.1 as f64);

        // The algorithm: owner cell, instance name, pins.
        let algs = find_in(&c, host).and_then(|h| member_id(h, "algs")).ok_or_else(bad)?;
        let alg = *list_ids(&c, algs).first().ok_or_else(bad)?;
        set_num(&mut c, alg, "cell", host_nid as f64);
        set_str(&mut c, alg, "text", text);
        let pins_list = find_in(&c, alg).and_then(|a| member_id(a, "pins")).ok_or_else(bad)?;
        let old_c = format!("_C{old_host_nid}_");
        let new_c = format!("_C{host_nid}_");
        let mut pins = Vec::new();
        let (mut nin, mut nout) = (0, 0);
        for pid in list_ids(&c, pins_list) {
            let name = get_str(&c, pid, "name").ok_or_else(bad)?.replace(&old_c, &new_c);
            set_str(&mut c, pid, "name", &name);
            let n: u16 = name.rsplit("_P").next().and_then(|n| n.parse().ok()).ok_or_else(bad)?;
            let input = name.starts_with("I_");
            let k = if input { &mut nin } else { &mut nout };
            *k += 1;
            let at = if input {
                (pos.0, pos.1 + 15.0 + 15.0 * (*k - 1) as f32)
            } else {
                (pos.0 + 60.0, pos.1 + 10.0 + 15.0 * (*k - 1) as f32)
            };
            pins.push(PinInfo {
                input,
                n,
                nid: get_num(&c, pid, "nid").ok_or_else(bad)? as i32,
                pai: get_num(&c, pid, "pai").unwrap_or(0.0) as i32,
                name,
                kinds: [
                    enum_value(&c, pid, "dir"),
                    enum_value(&c, pid, "signal"),
                    enum_value(&c, pid, "data"),
                ],
                at,
            });
        }

        // IC boundary configuration.
        match cell.boundary {
            Some(Boundary::In { in_channels }) => {
                let ins = find_in(&c, host).and_then(|h| member_id(h, "ins")).ok_or_else(bad)?;
                set_int_list(&mut c, ins, &(0..in_channels as i32).collect::<Vec<_>>());
            }
            Some(Boundary::Out { digout }) => {
                let items = find_in(&c, host).and_then(|h| member_id(h, "ItemList")).ok_or_else(bad)?;
                let sel = *list_ids(&c, items).first().ok_or_else(bad)?;
                let v = match digout {
                    8..=11 => format!("DAC{}", digout - 8),
                    d => format!("DIG{d}"),
                };
                if let Some(Rec::Str { s, .. }) = find_in_mut(&mut c, sel) {
                    *s = v;
                }
            }
            None => {
                let host_type = match find_in(&c, host) {
                    Some(Rec::Class { meta, .. }) => meta.name.rsplit('.').next().unwrap_or("").to_string(),
                    _ => String::new(),
                };
                let fs = get_num(&c, alg, "fs").filter(|f| *f > 0.0).unwrap_or(crate::filter::FS_DEFAULT);
                let mut t = settings::Target::new(&mut c, host, &mut self.next_pos, fs);
                warnings.extend(settings::write(&mut t, &host_type, imported));
            }
        }

        self.nodes.push(host);
        self.s.records.extend(c);
        Ok(Placed { pins })
    }

    fn place_link(&mut self, from: &PinInfo, to: &PinInfo) -> Result<(), String> {
        let mut set = BTreeSet::new();
        self.lib.closure(&[self.lib.link], &self.lib.base, &mut set);
        let (mut c, map) = self.clone_set(&set);
        let link = map[&raw::rec_id(&self.lib.s.records[self.lib.link]).ok_or("template link without id")?];
        let nid = self.nid();
        set_num(&mut c, link, "nid", nid as f64);
        set_num(&mut c, link, "to", to.nid as f64);
        set_num(&mut c, link, "from", from.nid as f64);
        for (port, p) in [("ToPort", to), ("FromPort", from)] {
            let id =
                find_in(&c, link).and_then(|l| member_id(l, port)).ok_or("template link without ports")?;
            set_num(&mut c, id, "nid", p.nid as f64);
            set_num(&mut c, id, "pai", p.pai as f64);
            set_str(&mut c, id, "name", &p.name);
            for (k, m) in ["dir", "signal", "data"].iter().enumerate() {
                set_enum(&mut c, id, m, p.kinds[k]);
            }
        }
        // Route: out of the source pin, across at the midpoint, into the destination pin.
        let (a, z) = (from.at, to.at);
        let mx = ((a.0 + z.0) / 2.0).round();
        let route = [(a.0, a.1), (a.0 + 5.0, a.1), (mx, a.1), (mx, z.1), (z.0 - 5.0, z.1), (z.0, z.1)];
        if let Some(pts) = find_in(&c, link).and_then(|l| member_id(l, "points")) {
            let ids: Vec<i32> = match find_in(&c, pts) {
                Some(Rec::Array { elems, .. }) => elems
                    .iter()
                    .filter_map(|e| match e {
                        Rec::Ref(id) => Some(*id),
                        r => raw::rec_id(r),
                    })
                    .collect(),
                _ => vec![],
            };
            for (id, (x, y)) in ids.into_iter().zip(route) {
                set_num(&mut c, id, "x", x as f64);
                set_num(&mut c, id, "y", y as f64);
            }
        }
        self.nodes.push(link);
        self.s.records.extend(c);
        Ok(())
    }

    /// Point the document's schematic layer at the placed nodes; name the project; registers.
    fn finish(&mut self, name: &str, registers: &[(u16, u32)]) {
        self.set_nodes();
        self.anonymize();
        let root = self.s.root;
        let file = format!("{name}.dspproj");
        set_str(&mut self.s.records, root, "name", &file);
        let mut snaps = Vec::new();
        for r in &self.s.records {
            raw::visit(r, &mut |r| {
                if let Rec::Class { id, meta, .. } = r {
                    match meta.name.rsplit('.').next() {
                        Some("UIProjectInfo") => snaps.push((*id, None)),
                        Some("RegisterSnapShot") => snaps.push((*id, Some(()))),
                        _ => {}
                    }
                }
            });
        }
        for (id, reg) in snaps {
            if reg.is_none() {
                set_str(&mut self.s.records, id, "UIProjectName", name);
                continue;
            }
            let label = find_in(&self.s.records, id)
                .and_then(|r| member_id(r, "Info"))
                .and_then(|i| get_str(&self.s.records, i, "LabelName"));
            let Some(k) = label.and_then(|l| SNAPSHOT_REGISTERS.iter().position(|r| *r == l)) else {
                continue;
            };
            if let Some(&(_, v)) = registers.iter().find(|r| r.0 == 0x081C + k as u16) {
                set_num(&mut self.s.records, id, "Value", v as f64);
            }
        }
        self.gc();
    }

    /// Blank the document's author and company.
    fn anonymize(&mut self) {
        // Emptied rather than nulled: other members may reference the same string object.
        let root = self.s.root;
        for m in ["Author", "Company"] {
            set_str(&mut self.s.records, root, m, "");
        }
    }

    /// Make the schematic layer list exactly `self.nodes`.
    fn set_nodes(&mut self) {
        let root = self.s.root;
        let nodes = std::mem::take(&mut self.nodes);
        if let Some(Rec::Class { meta, values, meta_ref, .. }) = find_in_mut(&mut self.s.records, root) {
            let mut members = Vec::new();
            let mut types = meta.types.as_ref().map(|_| Vec::new());
            let mut vals = Vec::new();
            let mut inserted = false;
            for (k, m) in meta.members.iter().enumerate() {
                if m.starts_with("lyr2node") {
                    if !inserted {
                        inserted = true;
                        for (n, id) in nodes.iter().enumerate() {
                            members.push(format!("lyr2node{n}"));
                            if let (Some(t), Some(src)) = (&mut types, &meta.types) {
                                t.push(src[k].clone());
                            }
                            vals.push(Member::Rec(Rec::Ref(*id)));
                        }
                    }
                    continue;
                }
                members.push(m.clone());
                if let (Some(t), Some(src)) = (&mut types, &meta.types) {
                    t.push(src[k].clone());
                }
                let mut v = values[k].clone();
                if m == "nodecount2" {
                    if let Member::Prim(8, raw) = &mut v {
                        *raw = (nodes.len() as i32).to_le_bytes().to_vec();
                    }
                }
                vals.push(v);
            }
            *meta = Rc::new(Meta { name: meta.name.clone(), members, types, library: meta.library.clone() });
            *values = vals;
            *meta_ref = None;
        }
    }

    /// Drop top-level records nothing references any more.
    fn gc(&mut self) {
        let mut owner = HashMap::new();
        for (i, r) in self.s.records.iter().enumerate() {
            raw::visit(r, &mut |r| {
                if let Some(id) = raw::rec_id(r) {
                    owner.insert(id, i);
                }
            });
        }
        let mut keep = HashSet::new();
        let mut work: Vec<usize> = owner.get(&self.s.root).copied().into_iter().collect();
        while let Some(i) = work.pop() {
            if !keep.insert(i) {
                continue;
            }
            raw::visit(&self.s.records[i], &mut |r| {
                if let Rec::Ref(id) = r {
                    if let Some(&o) = owner.get(id) {
                        if !keep.contains(&o) {
                            work.push(o);
                        }
                    }
                }
            });
        }
        let mut i = 0;
        self.s.records.retain(|_| {
            i += 1;
            keep.contains(&(i - 1))
        });
    }
}

/// Make `ArrayList` `list` hold the boxed `Int32`s `vals`.
fn set_int_list(recs: &mut [Rec], list: i32, vals: &[i32]) {
    let Some(arr) = find_in(recs, list).and_then(|l| member_id(l, "_items")) else { return };
    if let Some(Rec::Array { elems, .. }) = find_in_mut(recs, arr) {
        let cap = elems.len().max(vals.len()).max(4);
        *elems = vals.iter().map(|v| Rec::Prim { t: 8, raw: v.to_le_bytes().to_vec() }).collect();
        elems.resize(cap, Rec::Null);
    }
    set_num(recs, list, "_size", vals.len() as f64);
}

impl Stream {
    /// An empty stream with this one's header.
    fn clone_header(&self) -> Stream {
        Stream {
            root: self.root,
            header_id: self.header_id,
            major: self.major,
            minor: self.minor,
            records: Vec::new(),
            libraries: self.libraries.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_loads_with_every_oracle_class() {
        let lib = Library::load().unwrap();
        assert!(lib.cells.len() >= 240, "{} template cells", lib.cells.len());
        for i in lib.cells.values() {
            assert!(!lib.base.contains(i));
        }
        assert!(!lib.base.contains(&lib.link));
    }

    /// import → export → import compiles to the same program + spi_map (SigmaStudio's own compile
    /// of these exports was checked byte-exact with adau-editor-re's `tools/oracle/compile_dspproj.py`).
    #[test]
    #[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
    fn testdata_projects_round_trip_through_export() {
        use crate::compile::compile_ic;
        for name in ["biq", "dk_filter", "dk_mult_dc", "dk_vlm_mixer", "factory_board"] {
            let p =
                super::super::import(&crate::re_testdata::read(&format!("dspproj/{name}.dspproj"))).unwrap();
            let e = export(&p, name).unwrap();
            assert!(e.warnings.is_empty(), "{name}: {:?}", e.warnings);
            let back = super::super::import(&e.bytes).unwrap();
            let (a, b) = (compile_ic(&p.ic()).unwrap(), compile_ic(&back.ic()).unwrap());
            assert_eq!(a.program, b.program, "{name}");
            assert_eq!(a.spi_map, b.spi_map, "{name}");
            assert_eq!(a.params, b.params, "{name}");
        }
    }

    /// Cell settings survive export → import: every family with a stored-settings mapping, at
    /// non-default control values (a pick inside each control's range), plus EQ rows (SigmaStudio
    /// types and custom coefficients) and crossover designs.
    /// Compressor curves (standard + free-form) and first-order filters export into the host
    /// fields / snapshot SigmaStudio packs from, and import back to the same coefficients (the
    /// curve SigmaStudio packs, the first-order settings through `FistOrderSingle`'s own math).
    #[test]
    fn curves_and_first_order_round_trip() {
        use crate::compile::compile_ic;
        use crate::curves::{GeneralCurve, StdCompressorCurve};
        use crate::dspproj::{write_curve, FirstOrder, FirstOrderKind};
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
            let back = FirstOrder::infer(&fo.coeffs(48000.0), 48000.0).unwrap();
            assert_eq!(back.coeffs(48000.0), fo.coeffs(48000.0));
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
                super::super::ImportedCell {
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
        let e = export(&p, "curves").unwrap();
        assert!(e.warnings.is_empty(), "{:?}", e.warnings);
        let back = super::super::import(&e.bytes).unwrap();
        assert!(back.warnings.is_empty(), "{:?}", back.warnings);
        let (a, b) = (compile_ic(&p.ic()).unwrap(), compile_ic(&back.ic()).unwrap());
        assert_eq!(a.program, b.program);
        assert_eq!(a.params, b.params);
        let fo: Vec<_> = back.cells.iter().filter_map(|c| c.first_order).collect();
        assert_eq!(fo.len(), 3);
        assert!(fo[0].invert && fo[0].kind == FirstOrderKind::HighPass && !fo[2].enabled);
    }

    #[test]
    fn settings_round_trip_through_export() {
        use crate::compile::compile_ic;
        use crate::filter::{sigma_eq, Biquad, Crossover, CrossoverEdge, CrossoverType as T, EqBand};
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
            .map(|(i, c)| super::super::ImportedCell {
                cell: c.clone(),
                name: format!("{}{i}", c.cell_type),
                pos: (100.0 * i as f32, 100.0),
                supported: true,
                eq: eq
                    .get(&c.id)
                    .map(|&(band, biquad)| {
                        vec![super::super::EqSection { band, gain_db: -1.5, biquad, row: vec![] }]
                    })
                    .unwrap_or_default(),
                crossover_links: (false, true),
                ..Default::default()
            })
            .collect();
        let wires = ic.nets.iter().flat_map(|n| n.to.iter().map(move |t| (n.from, *t))).collect();
        let p = Project { cells, wires, ..Default::default() };
        let e = export(&p, "settings").unwrap();
        let notes: Vec<_> = e.warnings.iter().filter(|w| !w.contains("compressor curve")).collect();
        assert!(notes.is_empty(), "{notes:?}");
        let back = super::super::import(&e.bytes).unwrap();
        let (a, b) = (compile_ic(&p.ic()).unwrap(), compile_ic(&back.ic()).unwrap());
        assert_eq!(a.program, b.program);
        for (x, y) in a.params.iter().zip(&b.params) {
            let name =
                a.spi_map.iter().filter(|s| s.1 <= x.0).max_by_key(|s| s.1).map_or("?", |s| s.0.as_str());
            assert_eq!(x, y, "{name}: {} exported, {} re-imported", x.1.to_f64(), y.1.to_f64());
        }
        let xo_back = back.cells.iter().find_map(|c| c.cell.design).unwrap();
        assert_eq!(xo_back, xo);
        assert_eq!(back.cells.last().unwrap().crossover_links, (false, true));
    }

    /// Every object id is defined once (a value type's -n counts as n), and no library id doubles as an object id
    /// (`BinaryFormatter` refuses "an object registered twice").
    #[test]
    fn exported_ids_are_unique() {
        // In → Mult ← DC → Out (the dk_mult_dc schematic), built here.
        use crate::schematic::{Boundary, Ic, PinRef};
        let mut ic = Ic::new();
        let input = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
        let mult = ic.add("MultAlg", vec![]);
        let dc = ic.add("DCInpAlg", vec![0.5]);
        let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
        ic.connect(PinRef { cell: input, pin: 1 }, PinRef { cell: mult, pin: 1 });
        ic.connect(PinRef { cell: dc, pin: 1 }, PinRef { cell: mult, pin: 2 });
        ic.connect(PinRef { cell: mult, pin: 3 }, PinRef { cell: out, pin: 1 });
        let cells = ic
            .cells
            .iter()
            .map(|c| super::super::ImportedCell {
                cell: c.clone(),
                name: c.cell_type.clone(),
                supported: true,
                ..Default::default()
            })
            .collect();
        let wires = ic.nets.iter().flat_map(|n| n.to.iter().map(move |t| (n.from, *t))).collect();
        assert_ids_unique(&Project { cells, wires, ..Default::default() });
    }

    /// The same on SigmaStudio's own dk_mult_dc project.
    #[test]
    #[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
    fn exported_ids_are_unique_real_project() {
        let p = super::super::import(&crate::re_testdata::read("dspproj/dk_mult_dc.dspproj")).unwrap();
        assert_ids_unique(&p);
    }

    fn assert_ids_unique(p: &Project) {
        let e = export(p, "t").unwrap();
        let s = raw::parse(&e.bytes).unwrap();
        let mut seen = HashMap::new();
        let mut refs = HashSet::new();
        for r in &s.records {
            raw::visit(r, &mut |r| {
                if let Some(id) = raw::rec_id(r) {
                    *seen.entry(id.abs()).or_insert(0) += 1;
                }
                if let Rec::Ref(id) = r {
                    refs.insert(*id);
                }
            });
        }
        let missing: Vec<_> = refs.iter().filter(|r| !seen.contains_key(&r.abs())).collect();
        assert!(missing.is_empty(), "references to undefined objects {missing:?}");
        assert!(!String::from_utf8_lossy(&e.bytes).contains("mborges"));
        let dup: Vec<_> = seen.iter().filter(|(_, &n)| n > 1).collect();
        assert!(dup.is_empty(), "duplicate ids {dup:?}");
        for (name, id) in &s.libraries {
            assert!(!seen.contains_key(id), "library {name} id {id} is also an object id");
        }
    }
}
