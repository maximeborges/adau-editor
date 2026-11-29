//! Ratchet over the per-cell SigmaStudio oracles (`testdata/cells/<Class>/` in the private
//! adau-editor-re repo): every cell listed in `testdata/oracle_byte_exact.txt` must keep compiling
//! to SigmaStudio's program words AND spi_map exactly. Cells that become byte-exact are reported so
//! the list can grow; nothing on it may regress. Each topology is rebuilt exactly as
//! adau-editor-re's `tools/oracle/check` does (keep them in sync).

use sigma100::catalog_repeat::RepeatDir;
use sigma100::schematic::{Boundary, Ic, PinRef};
use sigma100::{catalog, compile, filter};
use std::path::Path;

#[path = "common/re_testdata.rs"]
mod re_testdata;

fn words(p: &Path) -> Option<Vec<u64>> {
    let t = std::fs::read_to_string(p).ok()?;
    Some(
        t.lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| u64::from_str_radix(l.trim(), 2).unwrap())
            .collect(),
    )
}

fn spi_map(p: &Path) -> Option<Vec<(String, u16)>> {
    let t = std::fs::read_to_string(p).ok()?;
    Some(
        t.lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| {
                let mut it = l.trim().rsplitn(2, ' ');
                let a = it.next().unwrap();
                (it.next().unwrap_or("").to_string(), a.parse().unwrap_or(0))
            })
            .collect(),
    )
}

fn topology_ic(json: &str) -> Ic {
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

/// `Ok(())` when the cell compiles to the oracle's program + spi_map, else why not.
fn check(dir: &Path) -> Result<(), String> {
    let json = std::fs::read_to_string(dir.join("topology.json")).map_err(|e| e.to_string())?;
    let want = words(&dir.join("program_data.dat")).ok_or("no oracle program")?;
    let got = compile::compile_ic(&topology_ic(&json))?;
    if let Some(i) = got.program.iter().zip(&want).position(|(a, b)| a != b) {
        return Err(format!("program differs at word {i}"));
    }
    if got.program.len() != want.len() {
        return Err("program length differs".into());
    }
    match spi_map(&dir.join("spi_map.dat")) {
        Some(s) if s != got.spi_map => Err("spi_map differs".into()),
        _ => Ok(()),
    }
}

/// How many cells `oracle_byte_exact.txt` lists today (every oracle): the ratchet must see at least
/// that many, so a wrong path can't pass it vacuously.
const MIN_BYTE_EXACT: usize = 246;

#[test]
#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
fn oracle_byte_exact_cells_stay_byte_exact() {
    let listed: Vec<String> = re_testdata::read_string("oracle_byte_exact.txt")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(String::from)
        .collect();
    assert!(listed.len() >= MIN_BYTE_EXACT, "only {} cells listed as byte-exact", listed.len());
    let dirs = re_testdata::entries("cells", MIN_BYTE_EXACT, |p| p.join("program_data.dat").exists());
    let (mut regressed, mut improved) = (Vec::new(), Vec::new());
    for d in &dirs {
        let name = d.file_name().unwrap().to_string_lossy().to_string();
        let result = check(d);
        match (listed.contains(&name), result) {
            (true, Err(e)) => regressed.push(format!("{name}: {e}")),
            (false, Ok(())) => improved.push(name),
            _ => {}
        }
    }
    for n in &listed {
        assert!(dirs.iter().any(|d| d.ends_with(n)), "{n} is listed but has no oracle in testdata/cells");
    }
    if !improved.is_empty() {
        eprintln!("newly byte-exact (add to testdata/oracle_byte_exact.txt):\n  {}", improved.join("\n  "));
    }
    assert!(regressed.is_empty(), "oracle cells no longer byte-exact:\n  {}", regressed.join("\n  "));
}

/// SigmaStudio compiles cells with inputs left open (`testdata/cells_grown_unwired/`, e.g. an
/// 8-input stereo mixer with 6 inputs unconnected): every one must be byte-exact.
#[test]
#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
fn unwired_oracles_are_byte_exact() {
    let dirs = re_testdata::entries("cells_grown_unwired", 1, |p| p.join("program_data.dat").exists());
    let failed: Vec<String> = dirs
        .iter()
        .filter_map(|d| check(d).err().map(|e| format!("{}: {e}", d.file_name().unwrap().to_string_lossy())))
        .collect();
    assert!(failed.is_empty(), "unwired oracles not byte-exact:\n  {}", failed.join("\n  "));
}

/// SigmaStudio's own compile of repeaters grown well past their default size
/// (`testdata/cells_grown/<Class>@<units>/`, adau-editor-re `tools/oracle/run_oracle.py Class@N`): every one must
/// be byte-exact.
#[test]
#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
fn grown_oracles_are_byte_exact() {
    let dirs = re_testdata::entries("cells_grown", 32, |p| p.join("program_data.dat").exists());
    let failed: Vec<String> = dirs
        .iter()
        .filter_map(|d| check(d).err().map(|e| format!("{}: {e}", d.file_name().unwrap().to_string_lossy())))
        .collect();
    assert!(failed.is_empty(), "grown oracles not byte-exact:\n  {}", failed.join("\n  "));
}

/// One net feeding several cells (`testdata/cells_fanout/`, topologies in
/// `tools/oracle/topologies/fanout/`): In → 2× EQ, In → EQ + Mult, In → EQ + DAC, EQ → 2× EQ,
/// In → 3× first-order. Several delay-line inputs on one net share ONE delay line (the assembler's
/// duplicate removal keeps the longest block); every one must be byte-exact.
#[test]
#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
fn fanout_oracles_are_byte_exact() {
    let dirs = re_testdata::entries("cells_fanout", 10, |p| p.join("program_data.dat").exists());
    let failed: Vec<String> = dirs
        .iter()
        .filter_map(|d| check(d).err().map(|e| format!("{}: {e}", d.file_name().unwrap().to_string_lossy())))
        .collect();
    assert!(failed.is_empty(), "fan-out oracles not byte-exact:\n  {}", failed.join("\n  "));
}
