//! Project / schematic data model (see docs/internals/ARCHITECTURE.md).
//! Our own editable, serde-serializable document — NOT the .dspproj BinaryFormatter blob.

use serde::{Deserialize, Serialize};

/// A whole project: one or more ICs (each an ADAU1701 in the signal path).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Project {
    pub ics: Vec<Ic>,
}

/// One IC's schematic: a set of cell instances and the wires (nets) between their pins.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Ic {
    pub cells: Vec<CellInstance>,
    pub nets: Vec<Net>,
}

/// An instance of a catalog cell placed on the schematic.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CellInstance {
    /// Unique instance id within the IC.
    pub id: u32,
    /// Catalog cell class name (e.g. "EQ1940Single", "Gain1940AlgNS"); see `catalog`.
    /// The two synthetic IC-boundary classes `ICSigma100In` / `ICSigma100Out` are not in the
    /// catalog — the compiler emits their ADC/DAC code directly (see `compile::compile_ic`).
    pub cell_type: String,
    /// Coefficient parameter values, in the cell's param order (see `catalog::params`).
    pub params: Vec<f64>,
    /// Boundary config, present only for the synthetic IC-in / IC-out cells.
    pub boundary: Option<Boundary>,
    /// Crossover filter design, present only for `CrossoverFilter{2,3}WayAlg{SP,DP}` cells.
    /// The crossover cell body + coeffs are generated dynamically from this design (its catalog
    /// template is only an input-tap stub); see `compile::cell_template` and `filter`.
    pub design: Option<crate::filter::Crossover>,
    /// Multi-band parametric-EQ design: N cascaded biquad sections on one channel. Present only
    /// for a synthetic `"MultiBandEQ"` cell (need not be in the catalog — `compile` keys off this).
    /// The cell body + coeffs are generated from these bands via `filter::eq_ir_body` /
    /// `eq_coeff_layout`; see `compile::cell_template`. Mutually exclusive with `design`.
    pub eq_design: Option<Vec<crate::filter::Biquad>>,
    /// Repeat-unit count for a "repeater" cell (adders/mixers grow inputs, splitters grow outputs,
    /// per-channel gain/mute/delay grow channels). `0` (or `1`) means the base/un-grown cell — the
    /// static catalog template as-is. `>= 2` grows the body to N repeat units; see
    /// `compile::cell_template` and `catalog::repeat`. For a crossover cell (`design` set) it is the
    /// channel count sharing the design (`< 2` = SigmaStudio's mono cell). Ignored for other
    /// non-repeater cells.
    pub repeat: u16,
    /// Contents of the cell's reserved coefficient blocks (`#increment_autocoeff N` in its
    /// template), in template order: the tail of a multi-word table (e.g. the 32 words of a
    /// compressor curve after its two named head words). A missing block gets SigmaStudio's default
    /// table (see `params::default_tail`).
    #[serde(default)]
    pub tables: Vec<Vec<f64>>,
    /// Delay-line length in samples per channel for the delay cells (`delay::is_delay`) — the
    /// "max delay" a SigmaStudio delay cell reserves in data RAM. `None` = SigmaStudio's default.
    #[serde(default)]
    pub max_delay: Option<u32>,
    /// Read back the cell's first output as a 28.0 index ([`crate::compile::ReadbackKind::Index`]),
    /// e.g. a generated selector lookup whose value says which case is playing.
    #[serde(default)]
    pub tap: bool,
    /// Settings of a native block (class `"Native.<Name>"`): its body, coefficients and pins come
    /// from the block's generator, not from the catalog. See [`crate::native`].
    #[serde(default)]
    pub native: Option<crate::native::NativeBlock>,
}

/// Configuration for the synthetic IC-boundary cells (ADC input / DAC output). These values
/// come from the IC's serial-port / DAC register config in SigmaStudio, not from the netlist.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Boundary {
    /// ADC serial-port input: emits `in_channels` `data[..] = ser_port` reads (each preceded by
    /// a NOP). Output pin `n` (1-based, matches `O_..P{n}_out`) carries serial channel `n`.
    In { in_channels: u16 },
    /// DAC output: routes each connected input to `digout[digout]` (the physical DAC channel).
    Out { digout: u16 },
}

/// A pin reference: (cell id, pin index).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinRef {
    pub cell: u32,
    pub pin: u16,
}

/// A wire: one source output pin feeding one or more destination input pins.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Net {
    pub from: PinRef,
    pub to: Vec<PinRef>,
}

impl Ic {
    pub fn new() -> Ic {
        Ic::default()
    }

    /// Add a catalog cell instance; returns its id.
    pub fn add(&mut self, cell_type: &str, params: Vec<f64>) -> u32 {
        let id = self.cells.len() as u32;
        self.cells.push(CellInstance {
            id,
            cell_type: cell_type.to_string(),
            params,
            boundary: None,
            design: None,
            eq_design: None,
            repeat: 0,
            ..Default::default()
        });
        id
    }

    /// Add a growable "repeater" cell with `repeat` repeat units (inputs / outputs / channels,
    /// per `catalog::repeat`); returns its id. `repeat < 2` behaves like `add` (base cell). For a
    /// grown cell the body is generated at compile time (see `compile::cell_template`); pass one
    /// coeff value per generated named coeff in the grown order (the UI supplies these).
    pub fn add_repeated(&mut self, cell_type: &str, params: Vec<f64>, repeat: u16) -> u32 {
        let id = self.cells.len() as u32;
        self.cells.push(CellInstance {
            id,
            cell_type: cell_type.to_string(),
            params,
            boundary: None,
            design: None,
            eq_design: None,
            repeat,
            ..Default::default()
        });
        id
    }

    /// Add a synthetic IC-boundary cell (`ICSigma100In` / `ICSigma100Out`); returns its id.
    pub fn add_boundary(&mut self, cell_type: &str, boundary: Boundary) -> u32 {
        let id = self.cells.len() as u32;
        self.cells.push(CellInstance {
            id,
            cell_type: cell_type.to_string(),
            params: vec![],
            boundary: Some(boundary),
            design: None,
            eq_design: None,
            repeat: 0,
            ..Default::default()
        });
        id
    }

    /// Add a crossover-filter cell (`CrossoverFilter{2,3}WayAlg{SP,DP}`) whose body and
    /// coefficients are generated from `design`; returns its id. `params` is left empty — the
    /// coeff values come from `design.coeff_layout()` at compile time.
    pub fn add_crossover(&mut self, cell_type: &str, design: impl Into<crate::filter::Crossover>) -> u32 {
        self.add_crossover_channels(cell_type, design, 1)
    }

    /// Add a crossover cell splitting `channels` signals with ONE design: inputs P1..P`channels`,
    /// then the outputs by channel (channel 0's LOW, MID if 3-way and HIGH, then channel 1's, …). Every
    /// channel reads the same coefficients, so the cell takes one set of parameter RAM. `channels`
    /// ≤ 1 is SigmaStudio's mono cell, exactly as [`Ic::add_crossover`]. See
    /// [`crate::filter::crossover_ir_body_channels`].
    pub fn add_crossover_channels(
        &mut self,
        cell_type: &str,
        design: impl Into<crate::filter::Crossover>,
        channels: u16,
    ) -> u32 {
        let id = self.cells.len() as u32;
        self.cells.push(CellInstance {
            id,
            cell_type: cell_type.to_string(),
            params: vec![],
            boundary: None,
            design: Some(design.into()),
            eq_design: None,
            repeat: if channels >= 2 { channels } else { 0 },
            ..Default::default()
        });
        id
    }

    /// Add a multi-band parametric-EQ cell whose body + coeffs are generated from `bands` (N
    /// cascaded biquad sections on one channel); returns its id. `params` is left empty — the coeff
    /// values come from `filter::eq_coeff_layout(&bands)` at compile time. `cell_type` is usually
    /// the synthetic `"MultiBandEQ"` (it need not be a catalog cell; compile keys off `eq_design`).
    pub fn add_multiband_eq(&mut self, cell_type: &str, bands: Vec<crate::filter::Biquad>) -> u32 {
        let id = self.cells.len() as u32;
        self.cells.push(CellInstance {
            id,
            cell_type: cell_type.to_string(),
            params: vec![],
            boundary: None,
            design: None,
            eq_design: Some(bands),
            repeat: 0,
            ..Default::default()
        });
        id
    }

    /// Add a native block (class [`crate::native::NativeBlock::class`]); returns its id. Its
    /// coefficient values come from the block's settings at compile time.
    pub fn add_native(&mut self, block: crate::native::NativeBlock) -> u32 {
        let id = self.cells.len() as u32;
        self.cells.push(CellInstance {
            id,
            cell_type: block.class().to_string(),
            native: Some(block),
            ..Default::default()
        });
        id
    }

    /// Wire an output pin to an input pin (creates or extends a net).
    pub fn connect(&mut self, from: PinRef, to: PinRef) {
        if let Some(n) = self.nets.iter_mut().find(|n| n.from == from) {
            n.to.push(to);
        } else {
            self.nets.push(Net { from, to: vec![to] });
        }
    }

    pub fn cell(&self, id: u32) -> Option<&CellInstance> {
        self.cells.iter().find(|c| c.id == id)
    }

    /// Serialize this IC to a compact JSON document consumed by the `.dspproj` construction
    /// harness (the Rust↔SigmaStudio bridge). Hand-rolled (no serde dep). Shape:
    /// `{"cells":[{"id","type","boundary"?,"params":[..]}], "nets":[{"from":[c,p],"to":[[c,p],..]}]}`.
    pub fn to_json(&self) -> String {
        let mut s = String::from("{\n  \"cells\": [\n");
        for (i, c) in self.cells.iter().enumerate() {
            s.push_str("    {");
            s.push_str(&format!("\"id\": {}, \"type\": {:?}", c.id, c.cell_type));
            match &c.boundary {
                Some(Boundary::In { in_channels }) => {
                    s.push_str(&format!(", \"boundary\": {{\"in_channels\": {in_channels}}}"))
                }
                Some(Boundary::Out { digout }) => {
                    s.push_str(&format!(", \"boundary\": {{\"digout\": {digout}}}"))
                }
                None => {}
            }
            s.push_str(", \"params\": [");
            for (j, p) in c.params.iter().enumerate() {
                if j > 0 {
                    s.push_str(", ");
                }
                s.push_str(&format_f64(*p));
            }
            s.push(']');
            s.push('}');
            s.push_str(if i + 1 < self.cells.len() { ",\n" } else { "\n" });
        }
        s.push_str("  ],\n  \"nets\": [\n");
        for (i, n) in self.nets.iter().enumerate() {
            s.push_str(&format!("    {{\"from\": [{}, {}], \"to\": [", n.from.cell, n.from.pin));
            for (j, t) in n.to.iter().enumerate() {
                if j > 0 {
                    s.push_str(", ");
                }
                s.push_str(&format!("[{}, {}]", t.cell, t.pin));
            }
            s.push_str("]}");
            s.push_str(if i + 1 < self.nets.len() { ",\n" } else { "\n" });
        }
        s.push_str("  ]\n}\n");
        s
    }
}

/// Format an f64 for JSON: finite decimal, no trailing exponent noise, keeps integers clean.
fn format_f64(x: f64) -> String {
    if x == x.trunc() && x.abs() < 1e15 {
        format!("{:.1}", x)
    } else {
        format!("{x}")
    }
}
