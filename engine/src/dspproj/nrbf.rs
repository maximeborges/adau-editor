//! A minimal reader for .NET `BinaryFormatter` streams (MS-NRBF), as SigmaStudio writes `.dspproj`.
//!
//! Only what the format needs to be walked as an object graph: class records (with and without
//! member type info), strings, arrays, primitives, references and null runs. Every read is
//! bounds-checked and recursion / allocation are capped, so a damaged or hostile file yields an
//! error, never a panic.

use std::collections::HashMap;

/// A member or array element value.
#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    Float(f64),
    Char(char),
    Str(String),
    /// Reference to an object in [`Graph::objs`].
    Ref(i32),
}

/// A deserialized object.
#[derive(Debug, Clone)]
pub enum Obj {
    Class { name: String, members: Vec<(String, Val)> },
    Str(String),
    Array(Vec<Val>),
}

/// The whole object graph of one stream.
#[derive(Debug, Default)]
pub struct Graph {
    pub objs: HashMap<i32, Obj>,
    pub root: i32,
}

const MAX_DEPTH: usize = 256;
/// Upper bound on the elements of one array (a 64 KB project holds a few thousand objects).
const MAX_ELEMENTS: usize = 1 << 22;

/// Budget of member + element values a stream of `len` bytes may expand to. Nearly every value
/// costs at least one byte, but a `Null` primitive costs none, a null run one byte for up to 255
/// (or 2^31) elements, and a `ClassWithId` re-instantiates any earlier class for 9 bytes — without
/// a budget a few KB expand to gigabytes. Real projects use about one value per 10 bytes.
pub(crate) fn value_budget(len: usize) -> usize {
    len.saturating_mul(16).saturating_add(1 << 16)
}

#[derive(Clone)]
struct ClassMeta {
    name: String,
    members: Vec<String>,
    types: Vec<(u8, TypeInfo)>,
}

#[derive(Clone)]
enum TypeInfo {
    None,
    Prim(u8),
}

struct Reader<'a> {
    b: &'a [u8],
    p: usize,
    classes: HashMap<i32, ClassMeta>,
    graph: Graph,
    /// Values still allowed ([`value_budget`]).
    budget: usize,
}

pub fn parse(bytes: &[u8]) -> Result<Graph, String> {
    let mut r = Reader {
        b: bytes,
        p: 0,
        classes: HashMap::new(),
        graph: Graph::default(),
        budget: value_budget(bytes.len()),
    };
    if r.u8()? != 0 {
        return Err("not a .NET BinaryFormatter stream".into());
    }
    r.graph.root = r.i32()?;
    r.skip(12)?; // header id, major, minor
    loop {
        if r.p >= r.b.len() {
            return Err("truncated stream (no MessageEnd)".into());
        }
        match r.record(0)? {
            Rec::End => break,
            Rec::Val(_) => {}
        }
    }
    if !r.graph.objs.contains_key(&r.graph.root) {
        return Err("root object missing".into());
    }
    Ok(r.graph)
}

enum Rec {
    Val(Val),
    End,
}

impl<'a> Reader<'a> {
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
    fn skip(&mut self, n: usize) -> Result<(), String> {
        self.take(n).map(|_| ())
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn arr<const N: usize>(&mut self) -> Result<[u8; N], String> {
        let mut a = [0u8; N];
        a.copy_from_slice(self.take(N)?);
        Ok(a)
    }
    fn i32(&mut self) -> Result<i32, String> {
        Ok(i32::from_le_bytes(self.arr()?))
    }
    fn len(&mut self) -> Result<usize, String> {
        let n = self.i32()?;
        usize::try_from(n).map_err(|_| format!("negative length {n}"))
    }
    /// A length-prefixed (7-bit varint) UTF-8 string.
    fn string(&mut self) -> Result<String, String> {
        let mut n: usize = 0;
        for shift in (0..35).step_by(7) {
            let b = self.u8()?;
            n |= ((b & 0x7f) as usize) << shift;
            if b & 0x80 == 0 {
                return Ok(String::from_utf8_lossy(self.take(n)?).into_owned());
            }
        }
        Err("bad string length".into())
    }

    fn prim(&mut self, t: u8) -> Result<Val, String> {
        Ok(match t {
            1 => Val::Bool(self.u8()? != 0),
            2 => Val::UInt(self.u8()? as u64),
            3 => {
                // One UTF-8 encoded char.
                let first = self.u8()?;
                let len = match first {
                    0x00..=0x7f => 1,
                    0xc0..=0xdf => 2,
                    0xe0..=0xef => 3,
                    _ => 4,
                };
                let mut bytes = vec![first];
                bytes.extend_from_slice(self.take(len - 1)?);
                Val::Char(String::from_utf8_lossy(&bytes).chars().next().unwrap_or('?'))
            }
            5 | 18 => Val::Str(self.string()?),
            6 => Val::Float(f64::from_le_bytes(self.arr()?)),
            7 => Val::Int(i16::from_le_bytes(self.arr()?) as i64),
            8 => Val::Int(self.i32()? as i64),
            9 | 12 | 13 => Val::Int(i64::from_le_bytes(self.arr()?)),
            10 => Val::Int(self.u8()? as i8 as i64),
            11 => Val::Float(f32::from_le_bytes(self.arr()?) as f64),
            14 => Val::UInt(u16::from_le_bytes(self.arr()?) as u64),
            15 => Val::UInt(u32::from_le_bytes(self.arr()?) as u64),
            16 => Val::UInt(u64::from_le_bytes(self.arr()?)),
            17 => Val::Null,
            t => return Err(format!("unknown primitive type {t}")),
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

    fn type_infos(&mut self, n: usize) -> Result<Vec<(u8, TypeInfo)>, String> {
        let kinds = self.take(n)?.to_vec();
        kinds
            .into_iter()
            .map(|k| {
                let info = match k {
                    0 | 7 => TypeInfo::Prim(self.u8()?),
                    3 => {
                        self.string()?;
                        TypeInfo::None
                    }
                    4 => {
                        self.string()?;
                        self.i32()?;
                        TypeInfo::None
                    }
                    1 | 2 | 5 | 6 => TypeInfo::None,
                    k => return Err(format!("unknown member type {k}")),
                };
                Ok((k, info))
            })
            .collect()
    }

    fn members(&mut self, id: i32, meta: ClassMeta, depth: usize) -> Result<Val, String> {
        self.spend(meta.members.len())?;
        let mut members = Vec::with_capacity(meta.members.len());
        for (name, (kind, info)) in meta.members.iter().zip(&meta.types) {
            let v = match (kind, info) {
                (0, TypeInfo::Prim(t)) => self.prim(*t)?,
                _ => self.value(depth + 1)?,
            };
            members.push((name.clone(), v));
        }
        self.graph.objs.insert(id, Obj::Class { name: meta.name, members });
        Ok(Val::Ref(id))
    }

    /// A record in a value position (a member or an array element).
    fn value(&mut self, depth: usize) -> Result<Val, String> {
        match self.record(depth)? {
            Rec::Val(v) => Ok(v),
            Rec::End => Err("unexpected MessageEnd".into()),
        }
    }

    fn record(&mut self, depth: usize) -> Result<Rec, String> {
        if depth > MAX_DEPTH {
            return Err("object graph nested too deeply".into());
        }
        let rt = self.u8()?;
        let v = match rt {
            // ClassWithId: an object reusing earlier class metadata.
            1 => {
                let id = self.i32()?;
                let meta_id = self.i32()?;
                let meta = self.classes.get(&meta_id).cloned().ok_or("unknown class metadata")?;
                self.members(id, meta, depth)?
            }
            // (System)ClassWithMembers: no type info, every member is a record.
            2 | 3 => {
                let (id, name, members) = self.class_info()?;
                if rt == 3 {
                    self.i32()?;
                }
                let types = vec![(2u8, TypeInfo::None); members.len()];
                let meta = ClassMeta { name, members, types };
                self.classes.insert(id, meta.clone());
                self.members(id, meta, depth)?
            }
            // (System)ClassWithMembersAndTypes.
            4 | 5 => {
                let (id, name, members) = self.class_info()?;
                let types = self.type_infos(members.len())?;
                if rt == 5 {
                    self.i32()?;
                }
                let meta = ClassMeta { name, members, types };
                self.classes.insert(id, meta.clone());
                self.members(id, meta, depth)?
            }
            6 => {
                let id = self.i32()?;
                let s = self.string()?;
                self.graph.objs.insert(id, Obj::Str(s));
                Val::Ref(id)
            }
            7 => {
                let id = self.i32()?;
                let kind = self.u8()?;
                let rank = self.len()?;
                if rank == 0 || rank > 32 {
                    return Err("bad array rank".into());
                }
                let mut total: usize = 1;
                for _ in 0..rank {
                    total = total.checked_mul(self.len()?).ok_or("array too large")?;
                }
                if matches!(kind, 3..=5) {
                    self.skip(4 * rank)?;
                }
                let et = self.u8()?;
                let info = match et {
                    0 | 7 => TypeInfo::Prim(self.u8()?),
                    3 => {
                        self.string()?;
                        TypeInfo::None
                    }
                    4 => {
                        self.string()?;
                        self.i32()?;
                        TypeInfo::None
                    }
                    _ => TypeInfo::None,
                };
                let elems = self.elements(total, et, &info, depth)?;
                self.graph.objs.insert(id, Obj::Array(elems));
                Val::Ref(id)
            }
            8 => {
                let t = self.u8()?;
                self.prim(t)?
            }
            9 => Val::Ref(self.i32()?),
            10 => Val::Null,
            11 => return Ok(Rec::End),
            // BinaryLibrary: a prefix to the record that follows.
            12 => {
                self.i32()?;
                self.string()?;
                return self.record(depth + 1);
            }
            15 => {
                let id = self.i32()?;
                let n = self.len()?;
                let t = self.u8()?;
                let elems = self.elements(n, 0, &TypeInfo::Prim(t), depth)?;
                self.graph.objs.insert(id, Obj::Array(elems));
                Val::Ref(id)
            }
            16 | 17 => {
                let id = self.i32()?;
                let n = self.len()?;
                let elems = self.elements(n, if rt == 17 { 1 } else { 2 }, &TypeInfo::None, depth)?;
                self.graph.objs.insert(id, Obj::Array(elems));
                Val::Ref(id)
            }
            rt => return Err(format!("unsupported record type {rt} at byte {}", self.p - 1)),
        };
        Ok(Rec::Val(v))
    }

    fn elements(&mut self, count: usize, et: u8, info: &TypeInfo, depth: usize) -> Result<Vec<Val>, String> {
        if count > MAX_ELEMENTS {
            return Err("array too large".into());
        }
        let mut out = Vec::with_capacity(count.min(self.b.len() - self.p));
        while out.len() < count {
            if let (0 | 7, TypeInfo::Prim(t)) = (et, info) {
                self.spend(1)?;
                out.push(self.prim(*t)?);
                continue;
            }
            // Null runs compress several elements into one record.
            match self.b.get(self.p) {
                Some(13) => {
                    self.p += 1;
                    let n = (self.u8()? as usize).min(count - out.len());
                    self.spend(n)?;
                    out.extend(std::iter::repeat_n(Val::Null, n));
                }
                Some(14) => {
                    self.p += 1;
                    let n = self.len()?.min(count - out.len());
                    self.spend(n)?;
                    out.extend(std::iter::repeat_n(Val::Null, n));
                }
                _ => {
                    self.spend(1)?;
                    out.push(self.value(depth + 1)?)
                }
            }
        }
        Ok(out)
    }
}

impl Graph {
    /// The object a value refers to.
    pub fn get(&self, v: &Val) -> Option<&Obj> {
        match v {
            Val::Ref(id) => self.objs.get(id),
            _ => None,
        }
    }

    /// Class name and members of the object `v` refers to.
    pub fn class<'a>(&'a self, v: &Val) -> Option<(&'a str, &'a [(String, Val)])> {
        match self.get(v)? {
            Obj::Class { name, members } => Some((name.as_str(), members.as_slice())),
            _ => None,
        }
    }

    /// Member `name` of the class object `v` refers to.
    pub fn member<'a>(&'a self, v: &Val, name: &str) -> Option<&'a Val> {
        self.class(v)?.1.iter().find(|(n, _)| n == name).map(|(_, v)| v)
    }

    /// `v` as text (an inline string or a string object).
    pub fn str<'a>(&'a self, v: &'a Val) -> Option<&'a str> {
        match v {
            Val::Str(s) => Some(s),
            Val::Ref(_) => match self.get(v)? {
                Obj::Str(s) => Some(s),
                _ => None,
            },
            _ => None,
        }
    }

    /// The elements of an array object, or of a `System.Collections.ArrayList` (up to its `_size`).
    pub fn items<'a>(&'a self, v: &Val) -> &'a [Val] {
        match self.get(v) {
            Some(Obj::Array(a)) => a,
            Some(Obj::Class { .. }) => {
                let Some(Obj::Array(a)) = self.member(v, "_items").and_then(|i| self.get(i)) else {
                    return &[];
                };
                let size = self.member(v, "_size").and_then(num).map_or(a.len(), |n| n.max(0.0) as usize);
                &a[..size.min(a.len())]
            }
            _ => &[],
        }
    }

    /// Short type name of the class object `v` refers to (`ADICtrls.EQ1940Single, …` → `EQ1940Single`).
    pub fn type_name<'a>(&'a self, v: &Val) -> Option<&'a str> {
        let full = self.class(v)?.0;
        let full = full.split(',').next().unwrap_or(full);
        Some(full.rsplit('.').next().unwrap_or(full))
    }
}

/// A numeric value (ints, floats and bools as 0/1).
pub fn num(v: &Val) -> Option<f64> {
    match v {
        Val::Int(i) => Some(*i as f64),
        Val::UInt(u) => Some(*u as f64),
        Val::Float(f) => Some(*f),
        Val::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_garbage_without_panicking() {
        assert!(parse(b"").is_err());
        assert!(parse(b"garbage").is_err());
        assert!(parse(&[0, 1, 0, 0, 0]).is_err());
        // Header then a class record claiming a huge member count.
        let mut b = vec![0, 1, 0, 0, 0, 255, 255, 255, 255, 1, 0, 0, 0, 0, 0, 0, 0, 5, 1, 0, 0, 0, 1, b'X'];
        b.extend_from_slice(&i32::MAX.to_le_bytes());
        assert!(parse(&b).is_err());
    }

    const HEADER: [u8; 17] = [0, 1, 0, 0, 0, 255, 255, 255, 255, 1, 0, 0, 0, 0, 0, 0, 0];

    /// Regression: `Null` primitives occupy no bytes, so a 10-byte `ArraySinglePrimitive` claimed
    /// millions of them (and null runs / `ClassWithId` re-instantiation amplify the same way).
    #[test]
    fn zero_byte_values_cannot_explode() {
        // ArraySinglePrimitive of 4M Nulls.
        let mut b = HEADER.to_vec();
        b.extend_from_slice(&[15, 1, 0, 0, 0]);
        b.extend_from_slice(&4_000_000i32.to_le_bytes());
        b.extend_from_slice(&[17, 11]);
        let e = parse(&b).unwrap_err();
        assert!(e.contains("too large"), "{e}");

        // A 60k-member class of Null primitives, then thousands of 9-byte `ClassWithId` copies.
        let n = 60_000usize;
        let mut b = HEADER.to_vec();
        b.push(4); // SystemClassWithMembersAndTypes
        b.extend_from_slice(&1i32.to_le_bytes());
        b.extend_from_slice(&[1, b'C']);
        b.extend_from_slice(&(n as i32).to_le_bytes());
        for _ in 0..n {
            b.extend_from_slice(&[1, b'm']);
        }
        b.extend(std::iter::repeat_n(0u8, n)); // all primitive members…
        b.extend(std::iter::repeat_n(17u8, n)); // …of type Null
        for id in 2..5000i32 {
            b.push(1);
            b.extend_from_slice(&id.to_le_bytes());
            b.extend_from_slice(&1i32.to_le_bytes());
        }
        b.push(11);
        let e = parse(&b).unwrap_err();
        assert!(e.contains("too large"), "{e}");

        // An object array made of null runs.
        let mut b = HEADER.to_vec();
        for id in 1..2000i32 {
            b.push(16);
            b.extend_from_slice(&id.to_le_bytes());
            b.extend_from_slice(&4_000_000i32.to_le_bytes());
            b.push(14);
            b.extend_from_slice(&4_000_000i32.to_le_bytes());
        }
        b.push(11);
        assert!(parse(&b).is_err());
    }

    /// The value budget leaves real projects plenty of headroom.
    #[test]
    #[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
    fn real_projects_fit_the_value_budget() {
        let projects =
            crate::re_testdata::entries("dspproj", 5, |p| p.extension().is_some_and(|e| e == "dspproj"));
        for path in projects {
            let bytes = std::fs::read(path).unwrap();
            let mut r = Reader {
                b: &bytes,
                p: 0,
                classes: HashMap::new(),
                graph: Graph::default(),
                budget: usize::MAX,
            };
            r.u8().unwrap();
            r.skip(16).unwrap();
            while let Ok(Rec::Val(_)) = r.record(0) {}
            let used = usize::MAX - r.budget;
            assert!(used * 8 < value_budget(bytes.len()), "{used} values for {} bytes", bytes.len());
        }
    }

    #[test]
    fn deep_nesting_is_an_error() {
        // A chain of BinaryLibrary prefixes deeper than the limit.
        let mut b = vec![0, 1, 0, 0, 0, 255, 255, 255, 255, 1, 0, 0, 0, 0, 0, 0, 0];
        for _ in 0..1000 {
            b.extend_from_slice(&[12, 2, 0, 0, 0, 1, b'L']);
        }
        assert!(parse(&b).is_err());
    }
}
