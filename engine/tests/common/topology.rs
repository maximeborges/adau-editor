//! Rebuild an oracle's schematic from its `topology.json` (adau-editor-re `testdata/cells*/`),
//! exactly as adau-editor-re's `tools/oracle/check` does (keep them in sync).

use sigma100::catalog_repeat::RepeatDir;
use sigma100::schematic::{Boundary, Ic, PinRef};
use sigma100::{catalog, filter};

/// The schematic an oracle's `topology.json` describes.
pub fn topology_ic(json: &str) -> Ic {
    let v: serde_json::Value = serde_json::from_str(json).unwrap();
    let mut ic = Ic::new();
    let mut ids = std::collections::HashMap::new();
    for c in v["cells"].as_array().unwrap() {
        let ty = c["type"].as_str().unwrap();
        let id = match ty {
            "ICSigma100In" => ic.add_boundary(
                ty,
                Boundary::In { in_channels: c["boundary"]["in_channels"].as_u64().unwrap() as u16 },
            ),
            "ICSigma100Out" => ic
                .add_boundary(ty, Boundary::Out { digout: c["boundary"]["digout"].as_u64().unwrap() as u16 }),
            _ if ty.starts_with("CrossoverFilter") => {
                ic.add_crossover(ty, filter::CrossoverDesign::two_way_lr4(800.0, 48000.0))
            }
            _ => {
                let pins = |k: &str| c[k].as_u64().unwrap_or(0) as usize;
                let np = catalog::params(ty).map_or(0, |p| p.len());
                match catalog::repeat(ty) {
                    Some(r) => {
                        // The unit count whose real layout has the oracle's pin counts (a unit
                        // can carry several pins, e.g. a stereo pair). Not SigmaStudio's
                        // RepeatCount (`ss_repeat_count` in grown oracles): a placed oscillator
                        // with RepeatCount N has N-1 outputs.
                        let n = catalog::units_for_pins(ty, pins("pins_in"), pins("pins_out"))
                            .or_else(|| catalog::default_repeat(ty))
                            .unwrap_or(match r.dir {
                                RepeatDir::Inputs => pins("pins_in"),
                                RepeatDir::Outputs => pins("pins_out"),
                                RepeatDir::Channels => pins("pins_in").max(pins("pins_out")),
                            } as u16);
                        ic.add_repeated(ty, vec![0.0; np * n.max(1) as usize], n)
                    }
                    None => ic.add(ty, vec![0.0; np]),
                }
            }
        };
        ids.insert(c["id"].as_u64().unwrap(), id);
    }
    for n in v["nets"].as_array().unwrap() {
        let f = n["from"].as_array().unwrap();
        let from = PinRef { cell: ids[&f[0].as_u64().unwrap()], pin: f[1].as_u64().unwrap() as u16 };
        for t in n["to"].as_array().unwrap() {
            let t = t.as_array().unwrap();
            ic.connect(
                from,
                PinRef { cell: ids[&t[0].as_u64().unwrap()], pin: t[1].as_u64().unwrap() as u16 },
            );
        }
    }
    ic
}
