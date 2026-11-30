//! The native mixing blocks the mixer replaced (`Native.Crossfade`, `Native.Mux`, `Native.Demux`),
//! as they were stored, and their conversion to [`Mixer`] settings. Their pins become the mixer's
//! in the same order (the control pin first, then the inputs by source and channel, the outputs by
//! destination and channel), so a converted block keeps its wires.

use super::{Mixer, Mode, Output, Route};
use serde::Deserialize;

/// Class names of the replaced blocks.
pub const CLASSES: &[&str] = &["Native.Crossfade", "Native.Mux", "Native.Demux"];

/// A replaced block's settings, externally tagged as `NativeBlock` stored them
/// (`{"Mux": {...}}`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub enum Legacy {
    /// `Native.Crossfade`.
    Crossfade(Crossfade),
    /// `Native.Mux`.
    Mux(Mux),
    /// `Native.Demux`.
    Demux(Demux),
}

/// `Native.Crossfade`: N channels crossfading from A to B.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Crossfade {
    pub channels: u16,
    pub position: f64,
    pub slew: u8,
    pub position_pin: bool,
}

impl Default for Crossfade {
    fn default() -> Crossfade {
        Crossfade { channels: 1, position: 0.0, slew: 12, position_pin: false }
    }
}

/// `Native.Mux`: one of N sources on K channels.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Mux {
    pub channels: u16,
    pub inputs: u16,
    pub clickless: bool,
    pub select_pin: bool,
    pub select: u16,
    pub slew: u8,
}

impl Default for Mux {
    fn default() -> Mux {
        Mux { channels: 1, inputs: 2, clickless: false, select_pin: false, select: 0, slew: 12 }
    }
}

/// `Native.Demux`: one input per channel to one of N destinations.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct Demux {
    pub channels: u16,
    pub outputs: u16,
    pub select_pin: bool,
    pub select: u16,
}

impl Default for Demux {
    fn default() -> Demux {
        Demux { channels: 1, outputs: 2, select_pin: false, select: 0 }
    }
}

impl Legacy {
    /// The replaced block's default settings for `class` (one of [`CLASSES`]).
    pub fn default_for(class: &str) -> Option<Legacy> {
        match class {
            "Native.Crossfade" => Some(Legacy::Crossfade(Crossfade::default())),
            "Native.Mux" => Some(Legacy::Mux(Mux::default())),
            "Native.Demux" => Some(Legacy::Demux(Demux::default())),
            _ => None,
        }
    }

    /// Decode stored settings (MessagePack with named fields, as the project file holds them).
    pub fn from_msgpack(bytes: &[u8]) -> Option<Legacy> {
        rmp_serde::from_slice(bytes).ok()
    }

    /// The class the settings were stored under.
    pub fn class(&self) -> &'static str {
        match self {
            Legacy::Crossfade(_) => CLASSES[0],
            Legacy::Mux(_) => CLASSES[1],
            Legacy::Demux(_) => CLASSES[2],
        }
    }

    /// The equivalent mixer (sanitized: sizes beyond the mixer's ranges are clamped).
    pub fn into_mixer(self) -> Mixer {
        use crate::native::NativeGen;
        let mut m = match self {
            Legacy::Crossfade(x) => {
                let out = Output {
                    mode: Mode::Crossfade,
                    pin: x.position_pin,
                    position: x.position,
                    slew: x.slew,
                    ..Output::default()
                };
                Mixer { outs: vec![out], ..Mixer::mix(x.channels, 2, 1) }
            }
            Legacy::Mux(x) => {
                let out = Output {
                    mode: Mode::Select,
                    clickless: x.clickless,
                    pin: x.select_pin,
                    select: x.select,
                    slew: x.slew,
                    ..Output::default()
                };
                Mixer { outs: vec![out], ..Mixer::mix(x.channels, x.inputs, 1) }
            }
            Legacy::Demux(x) => Mixer {
                route: Route { input: 0, pin: x.select_pin, select: x.select },
                ..Mixer::demux(x.channels, x.outputs)
            },
        };
        m.sanitize();
        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::NativeGen;

    /// Each replaced block converts to a mixer with the same pins in the same order and the same
    /// coefficient values.
    #[test]
    fn replaced_blocks_convert_with_their_pins() {
        let x: Legacy = serde_json::from_str(
            r#"{"Crossfade": {"channels": 2, "position": 0.3, "slew": 9, "position_pin": true}}"#,
        )
        .unwrap();
        let m = x.into_mixer();
        assert_eq!(m.pins().0, ["Position", "Input 1 L", "Input 1 R", "Input 2 L", "Input 2 R"]);
        assert_eq!(m.coeff_values(), [2f64.powi(-9)]);
        let x: Legacy =
            serde_json::from_str(r#"{"Mux": {"channels": 1, "inputs": 3, "select": 2}}"#).unwrap();
        let m = x.into_mixer();
        assert_eq!((m.pins().0.len(), m.coeff_values()), (3, vec![super::super::index_word(2)]));
        let x: Legacy =
            serde_json::from_str(r#"{"Demux": {"channels": 2, "outputs": 3, "select_pin": true}}"#).unwrap();
        let m = x.into_mixer();
        assert_eq!(m.pins().0, ["Route", "Input 1 L", "Input 1 R"]);
        assert_eq!(m.pins().1.len(), 6);
        assert!(m.coeff_values().is_empty());
        assert_eq!(Legacy::default_for("Native.Mux").unwrap().class(), "Native.Mux");
        assert!(Legacy::default_for("Native.Gain").is_none());
    }
}
