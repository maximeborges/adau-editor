//! Native project file (`.adauproj`): the editor document encoded as MessagePack with named
//! fields (`rmp_serde::to_vec_named`), so any language can read it as plain maps — e.g. Python:
//! `msgpack.unpackb(open(p, "rb").read())`.
//!
//! Layout (v1): `{format, version, nodes: [NodeDoc], wires: [WireDoc], hardware: HardwareDoc}`.
//! Wires reference nodes by stable `id` (not by list index). Derived UI state (pin counts, block
//! widths, input framing) is recomputed on load, so it is not stored.
//!
//! Stability policy: format v1 is frozen. New fields are additive and carry serde defaults, so
//! older files keep loading and older editors ignore what they don't know. A breaking change
//! bumps `FORMAT_VERSION` and ships a converter from the previous version. `version` is checked
//! on load; a file from a newer, unknown version is refused rather than misread.

use crate::{CrossoverDesign, EqDesign, FoDesign, LimiterDesign, Selector, SwitchDesign};
use serde::{Deserialize, Serialize};

pub const FORMAT_MAGIC: &str = "adau-editor-project";
pub const FORMAT_VERSION: u32 = 1;
pub const EXTENSION: &str = "adauproj";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectFile {
    pub format: String,
    pub version: u32,
    pub nodes: Vec<NodeDoc>,
    pub wires: Vec<WireDoc>,
    pub hardware: HardwareDoc,
    /// Which compiler builds the program (default and older files: Optimised).
    #[serde(default)]
    pub compiler: CompilerDoc,
    /// Optimised mode: remove the NOPs the pipeline rules don't need (default and older files: off).
    #[serde(default)]
    pub elide_nops: bool,
}

/// The project's compiler: SigmaStudio-exact, or the optimising one (see docs/internals/OPTIMISER.md).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CompilerDoc {
    Compatible,
    #[default]
    Optimised,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum KindDoc {
    Input,
    Output {
        digout: u16,
    },
    Cell {
        class: String,
    },
    /// A sub-diagram container (its children name it as `parent`).
    Group,
    /// A sub-diagram input port; `slot` orders the container's input pins.
    PortIn {
        slot: u16,
    },
    /// A sub-diagram output port; `slot` orders the container's output pins.
    PortOut {
        slot: u16,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeDoc {
    pub id: u32,
    pub kind: KindDoc,
    pub pos: [f32; 2],
    pub params: Vec<f64>,
    pub repeat: u16,
    pub crossover: Option<CrossoverDesign>,
    pub eq: Option<EqDesign>,
    pub first_order: Option<FoDesign>,
    pub multiband_eq: Option<EqDesign>,
    pub limiter: Option<LimiterDesign>,
    /// User-facing control values, per control and per instance in the cell's actual coefficient
    /// layout (see `sigma100::params::Layout`); `params` is derived from them. Absent in older
    /// files: recovered from `params` on load.
    #[serde(default)]
    pub controls: Vec<f64>,
    /// Contents of the cell's reserved table blocks (e.g. a compressor curve's tail), in template
    /// order. Empty = SigmaStudio's default tables.
    #[serde(default)]
    pub tables: Vec<Vec<f64>>,
    /// Delay-line length in samples per channel (delay cells only); `None` = SigmaStudio's default.
    #[serde(default)]
    pub max_delay: Option<u32>,
    /// Curve settings (threshold / ratio / expander / knee) for the standard compressor cells.
    #[serde(default)]
    pub curve: Option<sigma100::curves::StdCompressorCurve>,
    /// Free-form curve (breakpoints + soft knee) for the general / peak / combo / full-range /
    /// hi-res compressor cells.
    #[serde(default)]
    pub general_curve: Option<sigma100::curves::GeneralCurve>,
    /// Edit `general_curve` as free-form breakpoints (true) or by threshold / ratio / knee (false).
    /// Missing in older files: inferred from the curve's shape.
    #[serde(default)]
    pub curve_breakpoints: Option<bool>,
    /// Id of the sub-diagram container holding this node (absent = top level).
    #[serde(default)]
    pub parent: Option<u32>,
    /// The container's case (alternative diagram) this node belongs to; 0 for plain sub-diagrams.
    #[serde(default)]
    pub case: u16,
    /// User-given name (container title, port label); empty = default.
    #[serde(default)]
    pub label: String,
    /// A Switch / Case container's cases and selector (absent for everything else).
    #[serde(default)]
    pub switch: Option<SwitchDesign>,
    /// An index multiplexer's selector, when not its plain select pin (absent = the select pin).
    #[serde(default)]
    pub selector: Option<Selector>,
    /// Names of an index multiplexer's inputs (empty = default).
    #[serde(default)]
    pub input_labels: Vec<String>,
    /// A native block's settings (`Native.*` cells only; see [`NativeDoc`]).
    #[serde(default)]
    pub native: Option<NativeDoc>,
}

/// A native block's settings as stored: `sigma100::native::NativeBlock`'s own encoding
/// (`{"Gain": {...}}`), or, when this build can't read it (a block or a settings shape from a
/// newer version), the value exactly as it was in the file. The node then loads as an unsupported
/// placeholder and saving writes the value back unchanged, so opening and saving a newer project
/// never loses its blocks. Untagged: decoding tries the known blocks first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum NativeDoc {
    Known(sigma100::native::NativeBlock),
    Unknown(RawValue),
}

/// Any MessagePack value, kept as decoded so it re-encodes to the same bytes (integer signs and
/// float widths are preserved; `rmp_serde` writes every integer in its shortest form, as it did
/// when the file was written). Used for data this build can't interpret but must not lose.
#[derive(Debug, Clone, PartialEq)]
pub enum RawValue {
    Nil,
    Bool(bool),
    /// Non-negative integers (MessagePack `uint` and positive fixints).
    U64(u64),
    /// Negative integers.
    I64(i64),
    F32(f32),
    F64(f64),
    Str(String),
    Bin(Vec<u8>),
    Seq(Vec<RawValue>),
    Map(Vec<(RawValue, RawValue)>),
}

impl Serialize for RawValue {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::{SerializeMap, SerializeSeq};
        match self {
            RawValue::Nil => s.serialize_unit(),
            RawValue::Bool(b) => s.serialize_bool(*b),
            RawValue::U64(v) => s.serialize_u64(*v),
            RawValue::I64(v) => s.serialize_i64(*v),
            RawValue::F32(v) => s.serialize_f32(*v),
            RawValue::F64(v) => s.serialize_f64(*v),
            RawValue::Str(v) => s.serialize_str(v),
            RawValue::Bin(v) => s.serialize_bytes(v),
            RawValue::Seq(v) => {
                let mut seq = s.serialize_seq(Some(v.len()))?;
                for x in v {
                    seq.serialize_element(x)?;
                }
                seq.end()
            }
            RawValue::Map(v) => {
                let mut map = s.serialize_map(Some(v.len()))?;
                for (k, x) in v {
                    map.serialize_entry(k, x)?;
                }
                map.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for RawValue {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<RawValue, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = RawValue;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("any MessagePack value")
            }
            fn visit_unit<E>(self) -> Result<RawValue, E> {
                Ok(RawValue::Nil)
            }
            fn visit_none<E>(self) -> Result<RawValue, E> {
                Ok(RawValue::Nil)
            }
            fn visit_some<D: serde::Deserializer<'de>>(self, d: D) -> Result<RawValue, D::Error> {
                RawValue::deserialize(d)
            }
            fn visit_bool<E>(self, v: bool) -> Result<RawValue, E> {
                Ok(RawValue::Bool(v))
            }
            fn visit_u64<E>(self, v: u64) -> Result<RawValue, E> {
                Ok(RawValue::U64(v))
            }
            fn visit_i64<E>(self, v: i64) -> Result<RawValue, E> {
                Ok(if v >= 0 { RawValue::U64(v as u64) } else { RawValue::I64(v) })
            }
            fn visit_f32<E>(self, v: f32) -> Result<RawValue, E> {
                Ok(RawValue::F32(v))
            }
            fn visit_f64<E>(self, v: f64) -> Result<RawValue, E> {
                Ok(RawValue::F64(v))
            }
            fn visit_str<E>(self, v: &str) -> Result<RawValue, E> {
                Ok(RawValue::Str(v.to_string()))
            }
            fn visit_string<E>(self, v: String) -> Result<RawValue, E> {
                Ok(RawValue::Str(v))
            }
            fn visit_bytes<E>(self, v: &[u8]) -> Result<RawValue, E> {
                Ok(RawValue::Bin(v.to_vec()))
            }
            fn visit_byte_buf<E>(self, v: Vec<u8>) -> Result<RawValue, E> {
                Ok(RawValue::Bin(v))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut a: A) -> Result<RawValue, A::Error> {
                let mut v = Vec::new();
                while let Some(x) = a.next_element()? {
                    v.push(x);
                }
                Ok(RawValue::Seq(v))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut a: A) -> Result<RawValue, A::Error> {
                let mut v = Vec::new();
                while let Some(kv) = a.next_entry()? {
                    v.push(kv);
                }
                Ok(RawValue::Map(v))
            }
        }
        d.deserialize_any(V)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinDoc {
    pub node: u32,
    pub pin: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireDoc {
    pub from: PinDoc,
    pub to: PinDoc,
    pub elbow: bool,
    pub bend: Option<f32>,
    /// A 90° wire's explicit route in world coordinates (see `Wire::route`); empty = the single
    /// vertical placed by `bend`.
    #[serde(default)]
    pub route: Vec<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterDoc {
    pub addr: u16,
    pub value: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardwareDoc {
    pub emit_registers: bool,
    pub registers: Vec<RegisterDoc>,
}

#[derive(Debug)]
pub enum LoadError {
    Io(std::io::Error),
    Decode(rmp_serde::decode::Error),
    NotAProject,
    UnsupportedVersion(u32),
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadError::Io(e) => write!(f, "{e}"),
            LoadError::Decode(e) => write!(f, "not a valid project file ({e})"),
            LoadError::NotAProject => write!(f, "not an adau-editor project file"),
            LoadError::UnsupportedVersion(v) => write!(
                f,
                "project format version {v} is not supported (this build reads version {FORMAT_VERSION})"
            ),
        }
    }
}

impl ProjectFile {
    pub fn new(nodes: Vec<NodeDoc>, wires: Vec<WireDoc>, hardware: HardwareDoc) -> Self {
        ProjectFile {
            format: FORMAT_MAGIC.into(),
            version: FORMAT_VERSION,
            nodes,
            wires,
            hardware,
            compiler: CompilerDoc::Optimised,
            elide_nops: false,
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        rmp_serde::to_vec_named(self).expect("project document is always serializable")
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, LoadError> {
        // Check the header on its own first, so a future-version file reports its version instead of
        // a field-mismatch decode error.
        #[derive(Deserialize)]
        struct Header {
            format: String,
            version: u32,
        }
        let h: Header = rmp_serde::from_slice(bytes).map_err(|_| LoadError::NotAProject)?;
        if h.format != FORMAT_MAGIC {
            return Err(LoadError::NotAProject);
        }
        if h.version != FORMAT_VERSION {
            return Err(LoadError::UnsupportedVersion(h.version));
        }
        rmp_serde::from_slice(bytes).map_err(LoadError::Decode)
    }

    pub fn save(&self, path: &std::path::Path) -> std::io::Result<()> {
        write_atomic(path, &self.to_bytes())
    }

    pub fn load(path: &std::path::Path) -> Result<Self, LoadError> {
        let bytes = std::fs::read(path).map_err(LoadError::Io)?;
        Self::from_bytes(&bytes)
    }
}

/// Write `bytes` to `path` so that a crash or a full disk mid-write never leaves a truncated file:
/// write a temp file next to it (same directory, so the rename stays on one file system), flush it
/// to disk, then rename it over `path` (atomic on POSIX; replaces the target on Windows too). On any
/// failure the temp file is removed and `path` is untouched.
pub(crate) fn write_atomic(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let name = path.file_name().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{} is not a file path", path.display()),
        )
    })?;
    let mut tmp_name = std::ffi::OsString::from(".");
    tmp_name.push(name);
    tmp_name.push(format!(".{}.tmp", std::process::id()));
    let tmp = path.with_file_name(tmp_name);
    let result = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_atomic_replaces_the_file_and_leaves_no_temp() {
        let dir = std::env::temp_dir().join(format!("adau-write-atomic-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.dspproj");
        write_atomic(&path, b"first").unwrap();
        write_atomic(&path, b"second").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"second");
        let names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, [std::ffi::OsString::from("a.dspproj")]);
        // A failed write (missing directory) reports the error and creates nothing.
        assert!(write_atomic(&dir.join("missing").join("b.dat"), b"x").is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn sample() -> ProjectFile {
        ProjectFile::new(
            vec![
                NodeDoc {
                    id: 0,
                    kind: KindDoc::Input,
                    pos: [300.0, 150.0],
                    params: vec![],
                    repeat: 0,
                    crossover: None,
                    eq: None,
                    first_order: None,
                    multiband_eq: None,
                    limiter: None,
                    controls: vec![],
                    tables: vec![],
                    max_delay: None,
                    curve: None,
                    general_curve: None,
                    curve_breakpoints: None,
                    parent: None,
                    case: 0,
                    label: String::new(),
                    switch: None,
                    selector: None,
                    input_labels: Vec::new(),
                    native: None,
                },
                NodeDoc {
                    id: 1,
                    kind: KindDoc::Cell { class: "EQ1940Single".into() },
                    pos: [620.0, 170.0],
                    params: vec![0.986212, -1.972424, 1.972234, 1.0, -1.0],
                    repeat: 0,
                    crossover: None,
                    eq: Some(EqDesign::new(1)),
                    first_order: None,
                    multiband_eq: None,
                    limiter: None,
                    controls: vec![],
                    tables: vec![],
                    max_delay: None,
                    curve: None,
                    general_curve: None,
                    curve_breakpoints: None,
                    parent: None,
                    case: 0,
                    label: String::new(),
                    switch: None,
                    selector: None,
                    input_labels: Vec::new(),
                    native: None,
                },
                NodeDoc {
                    id: 2,
                    kind: KindDoc::Output { digout: 9 },
                    pos: [840.0, 170.0],
                    params: vec![],
                    repeat: 0,
                    crossover: Some(CrossoverDesign::new(true)),
                    eq: None,
                    first_order: Some(FoDesign::new()),
                    multiband_eq: None,
                    limiter: Some(LimiterDesign::new()),
                    controls: vec![],
                    tables: vec![],
                    max_delay: None,
                    curve: None,
                    general_curve: None,
                    curve_breakpoints: None,
                    parent: None,
                    case: 0,
                    label: String::new(),
                    switch: None,
                    selector: None,
                    input_labels: Vec::new(),
                    native: None,
                },
            ],
            vec![
                WireDoc {
                    from: PinDoc { node: 0, pin: 4 },
                    to: PinDoc { node: 1, pin: 0 },
                    elbow: true,
                    bend: None,
                    route: Vec::new(),
                },
                WireDoc {
                    from: PinDoc { node: 1, pin: 0 },
                    to: PinDoc { node: 2, pin: 0 },
                    elbow: false,
                    bend: Some(0.3),
                    route: vec![10.0, 20.0, 30.0],
                },
            ],
            HardwareDoc { emit_registers: true, registers: vec![RegisterDoc { addr: 0x081C, value: 0x1C }] },
        )
    }

    #[test]
    fn round_trip() {
        let p = sample();
        let back = ProjectFile::from_bytes(&p.to_bytes()).unwrap();
        // Re-encoding the decoded document must give identical bytes.
        assert_eq!(back.to_bytes(), p.to_bytes());
        assert_eq!(back.nodes.len(), 3);
        assert_eq!(back.wires[1].bend, Some(0.3));
        assert_eq!(back.wires[1].route, [10.0, 20.0, 30.0]);
        assert!(matches!(&back.nodes[1].kind, KindDoc::Cell { class } if class == "EQ1940Single"));
    }

    #[test]
    fn rejects_other_version() {
        let mut p = sample();
        p.version = FORMAT_VERSION + 1;
        let err = ProjectFile::from_bytes(&p.to_bytes()).unwrap_err();
        assert!(matches!(err, LoadError::UnsupportedVersion(v) if v == FORMAT_VERSION + 1));
    }

    #[test]
    fn rejects_foreign_data() {
        let err = ProjectFile::from_bytes(&rmp_serde::to_vec_named(&vec![1, 2, 3]).unwrap()).unwrap_err();
        assert!(matches!(err, LoadError::NotAProject));
        assert!(matches!(ProjectFile::from_bytes(b"garbage").unwrap_err(), LoadError::NotAProject));
    }

    #[test]
    fn fields_are_named_for_other_languages() {
        // Named encoding: the top level is a map whose keys a Python reader can index directly.
        let v: std::collections::BTreeMap<String, serde::de::IgnoredAny> =
            rmp_serde::from_slice(&sample().to_bytes()).unwrap();
        for key in ["format", "version", "nodes", "wires", "hardware"] {
            assert!(v.contains_key(key), "missing top-level key {key}");
        }
    }
}
