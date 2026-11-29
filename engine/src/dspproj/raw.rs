//! A lossless MS-NRBF (`BinaryFormatter`) record model: parse a `.dspproj` into its records and
//! write them back byte-for-byte. Where [`super::nrbf`] reads a stream as an object graph for
//! import, this keeps every record's exact form (inline vs referenced objects, class metadata,
//! library prefixes, null runs) so a project can be edited and re-serialized the way SigmaStudio
//! itself writes it.
//!
//! The writer normalises class and library records: an object's class metadata is written in full
//! the first time it occurs in the stream and referenced (`ClassWithId`) afterwards, and a library
//! is declared right before its first use — exactly `BinaryFormatter`'s own rules, so an unedited
//! stream round-trips unchanged, and edited / copied records are always valid wherever they land.

use std::collections::HashMap;
use std::rc::Rc;

/// Additional type info of a class member (MS-NRBF `BinaryTypeEnum` + payload).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TypeInfo {
    /// Primitive (0) / primitive array (7): the `PrimitiveTypeEnum`.
    Prim(u8, u8),
    /// String (1), Object (2), String[] (5), Object[] (6): no payload.
    Plain(u8),
    /// System class (3).
    System(String),
    /// Class (4) in a library, by library NAME (ids are stream-local).
    Class(String, String),
}

/// Class metadata: name, members and (for the "...AndTypes" forms) member types.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Meta {
    pub name: String,
    pub members: Vec<String>,
    /// `None` for the untyped forms (record types 2/3).
    pub types: Option<Vec<TypeInfo>>,
    /// Library name, `None` for system classes.
    pub library: Option<String>,
}

/// One record (with an optional `BinaryLibrary` prefix kept for byte-exact output).
#[derive(Debug, Clone)]
pub enum Rec {
    /// `meta_ref` = the object id whose metadata this record reuses (`ClassWithId`), or `None` when
    /// it was written with full metadata. The writer keeps that form while it stays valid.
    Class {
        id: i32,
        meta: Rc<Meta>,
        values: Vec<Member>,
        meta_ref: Option<i32>,
    },
    Str {
        id: i32,
        s: String,
    },
    Ref(i32),
    Null,
    /// `ObjectNullMultiple256` (13) / `ObjectNullMultiple` (14): a run of null array elements.
    NullRun {
        n: i32,
        wide: bool,
    },
    /// `MemberPrimitiveTyped` (8).
    Prim {
        t: u8,
        raw: Vec<u8>,
    },
    /// `ArraySinglePrimitive` (15).
    PrimArray {
        id: i32,
        t: u8,
        raw: Vec<Vec<u8>>,
    },
    /// `ArraySingleObject` (16) / `ArraySingleString` (17).
    Array {
        id: i32,
        strings: bool,
        elems: Vec<Rec>,
    },
    /// `BinaryArray` (7).
    BinArray {
        id: i32,
        kind: u8,
        lens: Vec<i32>,
        lower: Vec<i32>,
        et: TypeInfo,
        elems: Vec<Elem>,
    },
}

/// A class member value.
#[derive(Debug, Clone)]
pub enum Member {
    /// An inline primitive of a primitive-typed member: (`PrimitiveTypeEnum`, raw bytes).
    Prim(u8, Vec<u8>),
    Rec(Rec),
}

/// A `BinaryArray` element.
#[derive(Debug, Clone)]
pub enum Elem {
    Prim(u8, Vec<u8>),
    Rec(Rec),
}

/// A whole stream: header + top-level records (the trailing `MessageEnd` is implicit).
#[derive(Debug, Clone)]
pub struct Stream {
    pub root: i32,
    pub header_id: i32,
    pub major: i32,
    pub minor: i32,
    pub records: Vec<Rec>,
    /// Library ids as they appeared (name → id), reused by the writer for byte-exact output.
    pub libraries: Vec<(String, i32)>,
}

const MAX_DEPTH: usize = 256;
const MAX_ELEMENTS: usize = 1 << 22;

// ---------------------------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------------------------

struct Parser<'a> {
    b: &'a [u8],
    p: usize,
    metas: HashMap<i32, Rc<Meta>>,
    libs: HashMap<i32, String>,
    lib_order: Vec<(String, i32)>,
    /// Values still allowed (see [`super::nrbf::value_budget`]).
    budget: usize,
}

pub fn parse(bytes: &[u8]) -> Result<Stream, String> {
    let mut r = Parser {
        b: bytes,
        p: 0,
        metas: HashMap::new(),
        libs: HashMap::new(),
        lib_order: vec![],
        budget: super::nrbf::value_budget(bytes.len()),
    };
    if r.u8()? != 0 {
        return Err("not a .NET BinaryFormatter stream".into());
    }
    let root = r.i32()?;
    let header_id = r.i32()?;
    let major = r.i32()?;
    let minor = r.i32()?;
    let mut records = Vec::new();
    loop {
        if r.p >= r.b.len() {
            return Err("truncated stream (no MessageEnd)".into());
        }
        if r.b[r.p] == 11 {
            r.p += 1;
            break;
        }
        records.push(r.record(0)?);
    }
    Ok(Stream { root, header_id, major, minor, records, libraries: r.lib_order })
}

impl<'a> Parser<'a> {
    /// Account for `n` more values; an error once the stream expands past its budget.
    fn spend(&mut self, n: usize) -> Result<(), String> {
        self.budget = self.budget.checked_sub(n).ok_or("object graph too large for the file size")?;
        Ok(())
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.p.checked_add(n).filter(|&e| e <= self.b.len()).ok_or("unexpected end of file")?;
        let s = &self.b[self.p..end];
        self.p = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn i32(&mut self) -> Result<i32, String> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn len(&mut self) -> Result<usize, String> {
        let n = self.i32()?;
        usize::try_from(n).map_err(|_| format!("negative length {n}"))
    }
    fn string(&mut self) -> Result<String, String> {
        let mut n: usize = 0;
        for shift in (0..35).step_by(7) {
            let b = self.u8()?;
            n |= ((b & 0x7f) as usize) << shift;
            if b & 0x80 == 0 {
                return String::from_utf8(self.take(n)?.to_vec()).map_err(|_| "non-UTF-8 string".into());
            }
        }
        Err("bad string length".into())
    }

    /// Raw bytes of one primitive of type `t`.
    fn prim_raw(&mut self, t: u8) -> Result<Vec<u8>, String> {
        let n = match t {
            1 | 2 | 10 => 1,
            3 => {
                let first = *self.b.get(self.p).ok_or("unexpected end of file")?;
                match first {
                    0x00..=0x7f => 1,
                    0xc0..=0xdf => 2,
                    0xe0..=0xef => 3,
                    _ => 4,
                }
            }
            7 | 14 => 2,
            8 | 11 | 15 => 4,
            6 | 9 | 12 | 13 | 16 => 8,
            17 => 0,
            5 | 18 => {
                // Decimal / String primitives are length-prefixed strings.
                let start = self.p;
                self.string()?;
                return Ok(self.b[start..self.p].to_vec());
            }
            t => return Err(format!("unknown primitive type {t}")),
        };
        Ok(self.take(n)?.to_vec())
    }

    fn lib_name(&self, id: i32) -> Result<String, String> {
        self.libs.get(&id).cloned().ok_or_else(|| format!("unknown library id {id}"))
    }

    fn type_info(&mut self, kind: u8) -> Result<TypeInfo, String> {
        Ok(match kind {
            0 | 7 => TypeInfo::Prim(kind, self.u8()?),
            1 | 2 | 5 | 6 => TypeInfo::Plain(kind),
            3 => TypeInfo::System(self.string()?),
            4 => {
                let name = self.string()?;
                let lib = self.i32()?;
                let lib = self.lib_name(lib)?;
                TypeInfo::Class(name, lib)
            }
            k => return Err(format!("unknown member type {k}")),
        })
    }

    fn class_info(&mut self) -> Result<(i32, String, Vec<String>), String> {
        let id = self.i32()?;
        let name = self.string()?;
        let n = self.len()?;
        if n > self.b.len() - self.p {
            return Err("bad member count".into());
        }
        let members = (0..n).map(|_| self.string()).collect::<Result<_, _>>()?;
        Ok((id, name, members))
    }

    fn members(&mut self, meta: &Meta, depth: usize) -> Result<Vec<Member>, String> {
        self.spend(meta.members.len())?;
        let mut out = Vec::with_capacity(meta.members.len());
        for i in 0..meta.members.len() {
            let prim = match &meta.types {
                Some(t) => match t[i] {
                    TypeInfo::Prim(0, pt) => Some(pt),
                    _ => None,
                },
                None => None,
            };
            out.push(match prim {
                Some(pt) => Member::Prim(pt, self.prim_raw(pt)?),
                None => Member::Rec(self.record(depth + 1)?),
            });
        }
        Ok(out)
    }

    fn record(&mut self, depth: usize) -> Result<Rec, String> {
        if depth > MAX_DEPTH {
            return Err("object graph nested too deeply".into());
        }
        let rt = self.u8()?;
        Ok(match rt {
            1 => {
                let id = self.i32()?;
                let meta_id = self.i32()?;
                let meta = self.metas.get(&meta_id).cloned().ok_or("unknown class metadata")?;
                let values = self.members(&meta, depth)?;
                Rec::Class { id, meta, values, meta_ref: Some(meta_id) }
            }
            2..=5 => {
                let (id, name, members) = self.class_info()?;
                let types = if rt >= 4 {
                    let kinds = self.take(members.len())?.to_vec();
                    Some(kinds.into_iter().map(|k| self.type_info(k)).collect::<Result<Vec<_>, _>>()?)
                } else {
                    None
                };
                let library = if rt == 3 || rt == 5 {
                    let lid = self.i32()?;
                    Some(self.lib_name(lid)?)
                } else {
                    None
                };
                let meta = Rc::new(Meta { name, members, types, library });
                self.metas.insert(id, meta.clone());
                let values = self.members(&meta, depth)?;
                Rec::Class { id, meta, values, meta_ref: None }
            }
            6 => {
                let id = self.i32()?;
                Rec::Str { id, s: self.string()? }
            }
            7 => {
                let id = self.i32()?;
                let kind = self.u8()?;
                let rank = self.len()?;
                if rank == 0 || rank > 32 {
                    return Err("bad array rank".into());
                }
                let lens: Vec<i32> = (0..rank).map(|_| self.i32()).collect::<Result<_, _>>()?;
                let lower: Vec<i32> = if matches!(kind, 3..=5) {
                    (0..rank).map(|_| self.i32()).collect::<Result<_, _>>()?
                } else {
                    vec![]
                };
                let et_kind = self.u8()?;
                let et = self.type_info(et_kind)?;
                let mut total: usize = 1;
                for &l in &lens {
                    total = total
                        .checked_mul(usize::try_from(l).map_err(|_| "negative length")?)
                        .ok_or("array too large")?;
                }
                if total > MAX_ELEMENTS {
                    return Err("array too large".into());
                }
                let mut elems = Vec::new();
                let mut got = 0usize;
                while got < total {
                    self.spend(1)?;
                    if let TypeInfo::Prim(_, pt) = et {
                        elems.push(Elem::Prim(pt, self.prim_raw(pt)?));
                        got += 1;
                    } else {
                        let r = self.record(depth + 1)?;
                        got += match &r {
                            Rec::NullRun { n, .. } => (*n).max(1) as usize,
                            _ => 1,
                        };
                        elems.push(Elem::Rec(r));
                    }
                }
                Rec::BinArray { id, kind, lens, lower, et, elems }
            }
            8 => {
                let t = self.u8()?;
                Rec::Prim { t, raw: self.prim_raw(t)? }
            }
            9 => Rec::Ref(self.i32()?),
            10 => Rec::Null,
            12 => {
                let id = self.i32()?;
                let name = self.string()?;
                if !self.libs.contains_key(&id) {
                    self.lib_order.push((name.clone(), id));
                }
                self.libs.insert(id, name);
                return self.record(depth + 1);
            }
            13 => Rec::NullRun { n: self.u8()? as i32, wide: false },
            14 => Rec::NullRun { n: self.i32()?, wide: true },
            15 => {
                let id = self.i32()?;
                let n = self.len()?;
                if n > MAX_ELEMENTS {
                    return Err("array too large".into());
                }
                let t = self.u8()?;
                self.spend(n)?;
                let raw = (0..n).map(|_| self.prim_raw(t)).collect::<Result<_, _>>()?;
                Rec::PrimArray { id, t, raw }
            }
            16 | 17 => {
                let id = self.i32()?;
                let n = self.len()?;
                if n > MAX_ELEMENTS {
                    return Err("array too large".into());
                }
                let mut elems = Vec::new();
                let mut got = 0usize;
                while got < n {
                    self.spend(1)?;
                    let r = self.record(depth + 1)?;
                    got += match &r {
                        Rec::NullRun { n, .. } => (*n).max(1) as usize,
                        _ => 1,
                    };
                    elems.push(r);
                }
                Rec::Array { id, strings: rt == 17, elems }
            }
            rt => return Err(format!("unsupported record type {rt} at byte {}", self.p - 1)),
        })
    }
}

// ---------------------------------------------------------------------------------------------
// Writer
// ---------------------------------------------------------------------------------------------

struct Writer {
    out: Vec<u8>,
    /// Object id → metadata written in full with it; and metadata → some id it was written with.
    written: HashMap<i32, Rc<Meta>>,
    metas: HashMap<Rc<Meta>, i32>,
    /// Library name → id, and which libraries have been declared so far.
    lib_ids: HashMap<String, i32>,
    declared: std::collections::HashSet<String>,
    next_lib: i32,
}

pub fn write(s: &Stream) -> Vec<u8> {
    let max_id = max_object_id(s);
    let mut w = Writer {
        out: Vec::new(),
        written: HashMap::new(),
        metas: HashMap::new(),
        lib_ids: s.libraries.iter().cloned().collect(),
        declared: Default::default(),
        next_lib: max_id.max(s.libraries.iter().map(|l| l.1).max().unwrap_or(0)) + 1,
    };
    w.out.push(0);
    w.i32(s.root);
    w.i32(s.header_id);
    w.i32(s.major);
    w.i32(s.minor);
    for r in &s.records {
        w.record(r);
    }
    w.out.push(11);
    w.out
}

impl Writer {
    fn i32(&mut self, v: i32) {
        self.out.extend_from_slice(&v.to_le_bytes());
    }
    fn string(&mut self, s: &str) {
        let mut n = s.len();
        loop {
            let b = (n & 0x7f) as u8;
            n >>= 7;
            if n == 0 {
                self.out.push(b);
                break;
            }
            self.out.push(b | 0x80);
        }
        self.out.extend_from_slice(s.as_bytes());
    }
    fn lib(&mut self, name: &str) -> i32 {
        let id = *self.lib_ids.entry(name.to_string()).or_insert_with(|| {
            let id = self.next_lib;
            self.next_lib += 1;
            id
        });
        if self.declared.insert(name.to_string()) {
            self.out.push(12);
            self.i32(id);
            self.string(name);
        }
        id
    }
    /// Declare every library `meta` needs (before the record that uses them).
    fn libs_of(&mut self, meta: &Meta) {
        if let Some(l) = &meta.library {
            self.lib(l);
        }
        for t in meta.types.iter().flatten() {
            if let TypeInfo::Class(_, l) = t {
                self.lib(l);
            }
        }
    }
    fn type_kind(t: &TypeInfo) -> u8 {
        match t {
            TypeInfo::Prim(k, _) | TypeInfo::Plain(k) => *k,
            TypeInfo::System(_) => 3,
            TypeInfo::Class(..) => 4,
        }
    }
    fn type_payload(&mut self, t: &TypeInfo) {
        match t {
            TypeInfo::Prim(_, p) => self.out.push(*p),
            TypeInfo::Plain(_) => {}
            TypeInfo::System(n) => self.string(n),
            TypeInfo::Class(n, l) => {
                self.string(n);
                let id = self.lib_ids[l];
                self.i32(id);
            }
        }
    }

    fn record(&mut self, r: &Rec) {
        match r {
            Rec::Class { id, meta, values, meta_ref } => {
                // Reuse metadata the way the record did if that's still valid here; a copied or new
                // record whose metadata isn't written yet falls back to any equal written metadata,
                // else writes it in full.
                let reuse = match meta_ref {
                    Some(r) if self.written.get(r).is_some_and(|m| m == meta) => Some(*r),
                    Some(_) => self.metas.get(meta).copied(),
                    None => None,
                };
                if let Some(meta_id) = reuse {
                    self.out.push(1);
                    self.i32(*id);
                    self.i32(meta_id);
                } else {
                    self.libs_of(meta);
                    let rt = match (meta.types.is_some(), meta.library.is_some()) {
                        (false, false) => 2,
                        (false, true) => 3,
                        (true, false) => 4,
                        (true, true) => 5,
                    };
                    self.out.push(rt);
                    self.i32(*id);
                    self.string(&meta.name);
                    self.i32(meta.members.len() as i32);
                    for m in &meta.members {
                        self.string(m);
                    }
                    if let Some(types) = &meta.types {
                        for t in types {
                            self.out.push(Self::type_kind(t));
                        }
                        for t in types {
                            self.type_payload(t);
                        }
                    }
                    if let Some(l) = &meta.library {
                        let lid = self.lib_ids[l];
                        self.i32(lid);
                    }
                    self.written.insert(*id, meta.clone());
                    self.metas.entry(meta.clone()).or_insert(*id);
                }
                for v in values {
                    match v {
                        Member::Prim(_, raw) => self.out.extend_from_slice(raw),
                        Member::Rec(r) => self.record(r),
                    }
                }
            }
            Rec::Str { id, s } => {
                self.out.push(6);
                self.i32(*id);
                self.string(s);
            }
            Rec::Ref(id) => {
                self.out.push(9);
                self.i32(*id);
            }
            Rec::Null => self.out.push(10),
            Rec::NullRun { n, wide } => {
                if *wide {
                    self.out.push(14);
                    self.i32(*n);
                } else {
                    self.out.push(13);
                    self.out.push(*n as u8);
                }
            }
            Rec::Prim { t, raw } => {
                self.out.push(8);
                self.out.push(*t);
                self.out.extend_from_slice(raw);
            }
            Rec::PrimArray { id, t, raw } => {
                self.out.push(15);
                self.i32(*id);
                self.i32(raw.len() as i32);
                self.out.push(*t);
                for e in raw {
                    self.out.extend_from_slice(e);
                }
            }
            Rec::Array { id, strings, elems } => {
                self.out.push(if *strings { 17 } else { 16 });
                self.i32(*id);
                let n: i32 = elems.iter().map(|e| if let Rec::NullRun { n, .. } = e { *n } else { 1 }).sum();
                self.i32(n);
                for e in elems {
                    self.record(e);
                }
            }
            Rec::BinArray { id, kind, lens, lower, et, elems } => {
                if let TypeInfo::Class(_, l) = et {
                    self.lib(l);
                }
                self.out.push(7);
                self.i32(*id);
                self.out.push(*kind);
                self.i32(lens.len() as i32);
                for l in lens {
                    self.i32(*l);
                }
                for l in lower {
                    self.i32(*l);
                }
                self.out.push(Self::type_kind(et));
                self.type_payload(et);
                for e in elems {
                    match e {
                        Elem::Prim(_, raw) => self.out.extend_from_slice(raw),
                        Elem::Rec(r) => self.record(r),
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Navigation / editing helpers
// ---------------------------------------------------------------------------------------------

/// The object id a record defines, if any.
pub fn rec_id(r: &Rec) -> Option<i32> {
    match r {
        Rec::Class { id, .. }
        | Rec::Str { id, .. }
        | Rec::PrimArray { id, .. }
        | Rec::Array { id, .. }
        | Rec::BinArray { id, .. } => Some(*id),
        _ => None,
    }
}

/// Visit every record (depth-first, in stream order), nested ones included.
pub fn visit<'a>(r: &'a Rec, f: &mut dyn FnMut(&'a Rec)) {
    f(r);
    match r {
        Rec::Class { values, .. } => {
            for v in values {
                if let Member::Rec(c) = v {
                    visit(c, f);
                }
            }
        }
        Rec::Array { elems, .. } => {
            for e in elems {
                visit(e, f);
            }
        }
        Rec::BinArray { elems, .. } => {
            for e in elems {
                if let Elem::Rec(c) = e {
                    visit(c, f);
                }
            }
        }
        _ => {}
    }
}

/// Mutable depth-first visit.
pub fn visit_mut(r: &mut Rec, f: &mut dyn FnMut(&mut Rec)) {
    f(r);
    match r {
        Rec::Class { values, .. } => {
            for v in values {
                if let Member::Rec(c) = v {
                    visit_mut(c, f);
                }
            }
        }
        Rec::Array { elems, .. } => {
            for e in elems {
                visit_mut(e, f);
            }
        }
        Rec::BinArray { elems, .. } => {
            for e in elems {
                if let Elem::Rec(c) = e {
                    visit_mut(c, f);
                }
            }
        }
        _ => {}
    }
}

/// Largest absolute object id used in the stream.
pub fn max_object_id(s: &Stream) -> i32 {
    let mut m = s.root.abs();
    for r in &s.records {
        visit(r, &mut |r| {
            if let Some(id) = rec_id(r) {
                m = m.max(id.abs());
            }
        });
    }
    m
}

impl Stream {
    /// The record defining object `id`.
    pub fn find(&self, id: i32) -> Option<&Rec> {
        fn go(r: &Rec, id: i32) -> Option<&Rec> {
            if rec_id(r) == Some(id) {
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
        self.records.iter().find_map(|r| go(r, id))
    }

    /// Mutable access to the record defining object `id`.
    pub fn find_mut(&mut self, id: i32) -> Option<&mut Rec> {
        fn go(r: &mut Rec, id: i32) -> Option<&mut Rec> {
            if rec_id(r) == Some(id) {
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
        self.records.iter_mut().find_map(|r| go(r, id))
    }
}

/// Index of member `name` in class record `r`.
pub fn member_index(r: &Rec, name: &str) -> Option<usize> {
    match r {
        Rec::Class { meta, .. } => meta.members.iter().position(|m| m == name),
        _ => None,
    }
}

/// Member `name` of class record `r`.
pub fn member<'a>(r: &'a Rec, name: &str) -> Option<&'a Member> {
    let i = member_index(r, name)?;
    match r {
        Rec::Class { values, .. } => values.get(i),
        _ => None,
    }
}

/// Mutable member `name` of class record `r`.
pub fn member_mut<'a>(r: &'a mut Rec, name: &str) -> Option<&'a mut Member> {
    let i = member_index(r, name)?;
    match r {
        Rec::Class { values, .. } => values.get_mut(i),
        _ => None,
    }
}

/// An `Int32` member's value.
pub fn get_i32(r: &Rec, name: &str) -> Option<i32> {
    match member(r, name)? {
        Member::Prim(8, raw) => Some(i32::from_le_bytes(raw[..4].try_into().ok()?)),
        _ => None,
    }
}

/// Set a primitive member, keeping its type (`Int32` / `Single` / `Double` / `Boolean`).
pub fn set_num(r: &mut Rec, name: &str, v: f64) -> bool {
    match member_mut(r, name) {
        Some(Member::Prim(t, raw)) => {
            *raw = match *t {
                1 => vec![(v != 0.0) as u8],
                6 => v.to_le_bytes().to_vec(),
                8 => (v as i32).to_le_bytes().to_vec(),
                11 => (v as f32).to_le_bytes().to_vec(),
                9 => (v as i64).to_le_bytes().to_vec(),
                _ => return false,
            };
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(path: &str) {
        let bytes = std::fs::read(path).unwrap();
        let s = parse(&bytes).unwrap_or_else(|e| panic!("{path}: {e}"));
        let out = write(&s);
        if out != bytes {
            let i = out.iter().zip(&bytes).position(|(a, b)| a != b).unwrap_or(out.len().min(bytes.len()));
            let lo = i.saturating_sub(24);
            panic!(
                "{path}: re-written bytes differ at {i} (len {} vs {})\n got {:?}\nwant {:?}",
                out.len(),
                bytes.len(),
                &out[lo..(i + 24).min(out.len())],
                &bytes[lo..(i + 24).min(bytes.len())]
            );
        }
    }

    #[test]
    #[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
    fn real_projects_round_trip_byte_exact() {
        for p in crate::re_testdata::entries("dspproj", 5, |p| p.extension().is_some_and(|e| e == "dspproj"))
        {
            round_trip(p.to_str().unwrap());
        }
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(parse(b"").is_err());
        assert!(parse(b"garbage").is_err());
        assert!(parse(&[0, 1, 0, 0, 0]).is_err());
    }
}
