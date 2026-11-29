//! Importing real SigmaStudio `.dspproj` projects and compiling them reproduces SigmaStudio's own
//! compile byte-exact (program words + spi_map), and the 2.1 reference project's parameter RAM
//! equals its board's EEPROM.

use sigma100::compile::compile_ic;
use sigma100::dspproj::{import, Project};
use sigma100::hardware::HardwareConfig;
use sigma100::schematic::{Boundary, Ic, PinRef};

#[path = "common/re_testdata.rs"]
mod re_testdata;

fn project(name: &str) -> Project {
    import(&re_testdata::read(&format!("dspproj/{name}.dspproj"))).unwrap()
}

fn program(path: &str) -> Vec<u64> {
    re_testdata::program_words(path)
}

fn spi_map(sample: &str) -> Vec<(String, u16)> {
    re_testdata::spi_map(&format!("spi_map/{sample}.dat"))
}

fn assert_exact(name: &str, program_file: &str, spi: &str) {
    let p = project(name);
    assert!(p.cells.iter().all(|c| c.supported), "{name}: unsupported cells {:?}", p.warnings);
    let c = compile_ic(&p.ic()).unwrap_or_else(|e| panic!("{name}: {e}"));
    let want = program(program_file);
    assert_eq!(c.program.len(), want.len(), "{name}: program length");
    if let Some(i) = c.program.iter().zip(&want).position(|(a, b)| a != b) {
        panic!(
            "{name}: first mismatch at word {i}: ours `{}` want `{}`",
            sigma100::asm::disassemble_word(c.program[i]),
            sigma100::asm::disassemble_word(want[i])
        );
    }
    assert_eq!(c.spi_map, spi_map(spi), "{name}: spi_map");
}

#[test]
#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
fn biq_imports_byte_exact() {
    assert_exact("biq", "biq.dat", "biq");
}

#[test]
#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
fn dk_filter_imports_byte_exact() {
    assert_exact("dk_filter", "dk_filter.dat", "dk_filter");
}

#[test]
#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
fn dk_mult_dc_imports_byte_exact() {
    assert_exact("dk_mult_dc", "dk_mult_dc.dat", "dk_mult_dc");
}

#[test]
#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
fn dk_vlm_mixer_imports_byte_exact() {
    assert_exact("dk_vlm_mixer", "dk_vlm_mixer.dat", "dk_vlm_mixer");
}

/// The 2.1 reference factory project: 72 DC sources, two DP crossovers in one host cell, a T-junction,
/// adder, inverter, 4 DACs. Program + spi_map byte-exact, and every parameter word equals the
/// board's EEPROM (DC values, crossover coefficients, inverter).
#[test]
#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
fn reference_2_1_imports_byte_exact_with_its_eeprom_params() {
    assert_exact("factory_board", "program_data.dat", "factory_board_full");
    let p = project("factory_board");
    let c = compile_ic(&p.ic()).unwrap();
    let ram = c.param_ram_words(1024);
    let eeprom = re_testdata::read("e2prom.bin");
    for (name, addr) in &c.spi_map {
        let a = *addr as usize;
        assert_eq!(&ram[a][..], &eeprom[70 + 4 * a..74 + 4 * a], "param {name} @ {a}");
    }
    // The crossover kept SigmaStudio's design (LR24 at 150 Hz) and the Link boxes.
    let xo = p.cells.iter().find(|c| c.cell.cell_type.starts_with("CrossoverFilter")).unwrap();
    let d = xo.cell.design.unwrap();
    assert_eq!((d.low.freq, d.high.freq), (150.0, 150.0));
    // The control registers are the board's captured baseline.
    let base = HardwareConfig::default();
    for (addr, value) in &p.registers {
        assert_eq!(base.reg(*addr), Some(*value), "register {addr:#06x}");
    }
}

#[test]
#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
fn boundaries_and_positions_import() {
    let p = project("biq");
    let input = p.cells.iter().find(|c| c.cell.cell_type == "ICSigma100In").unwrap();
    assert!(matches!(input.cell.boundary, Some(Boundary::In { in_channels: 5 })));
    let out = p.cells.iter().find(|c| c.cell.cell_type == "ICSigma100Out").unwrap();
    assert!(matches!(out.cell.boundary, Some(Boundary::Out { digout: 9 })), "DAC1 → digout 9");
    let eq = p.cells.iter().find(|c| c.cell.cell_type == "EQ1940Single").unwrap();
    assert_eq!(eq.pos, (367.0, 130.0));
    assert_eq!(eq.name, "EQ1940Single1");
    assert_eq!(p.wires.len(), 2);
}

/// In → EQ → Out, written by our own exporter.
fn exported_biq_like() -> Vec<u8> {
    let mut ic = Ic::new();
    let input = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 5 });
    let eq = ic.add("EQ1940Single", vec![0.986212, -1.972424, 1.972234, 1.0, -1.0]);
    let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 9 });
    ic.connect(PinRef { cell: input, pin: 5 }, PinRef { cell: eq, pin: 1 });
    ic.connect(PinRef { cell: eq, pin: 2 }, PinRef { cell: out, pin: 1 });
    let cells = ic
        .cells
        .iter()
        .map(|c| sigma100::dspproj::ImportedCell {
            cell: c.clone(),
            name: c.cell_type.clone(),
            supported: true,
            ..Default::default()
        })
        .collect();
    let wires = ic.nets.iter().flat_map(|n| n.to.iter().map(move |t| (n.from, *t))).collect();
    sigma100::dspproj::export(&Project { cells, wires, ..Default::default() }, "biq_like").unwrap().bytes
}

/// Truncated / corrupted project bytes never panic (a project from our own exporter).
#[test]
fn damaged_projects_are_errors() {
    assert_damaged_are_errors(&exported_biq_like());
}

/// The same on SigmaStudio's own biq project.
#[test]
#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
fn damaged_real_projects_are_errors() {
    assert_damaged_are_errors(&re_testdata::read("dspproj/biq.dspproj"));
}

fn assert_damaged_are_errors(bytes: &[u8]) {
    for cut in [0, 1, 17, 100, bytes.len() / 2, bytes.len() - 1] {
        assert!(import(&bytes[..cut]).is_err(), "truncated at {cut}");
    }
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    for _ in 0..200 {
        let mut b = bytes.to_vec();
        for _ in 0..8 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let i = (seed as usize) % b.len();
            b[i] = (seed >> 32) as u8;
        }
        let _ = import(&b); // Ok or Err, never a panic
    }
}

/// SigmaStudio sample schematics (ADI's files, not vendored): checked when the local SigmaStudio
/// projects folder exists and `SIGMA_RE` points at a folder holding SigmaStudio's compiles of them
/// (`samples/<name>/net_list.cir2`). Emission order follows SigmaStudio's link pass exactly, incl.
/// hierarchical boards and T-junctions; aux-ADC reads map onto our aux-ADC input cell.
#[test]
fn sigmastudio_samples_when_available() {
    let Some(home) = std::env::var_os("HOME") else { return };
    let base = std::path::Path::new(&home)
        .join("Documents/Analog Devices/SigmaStudio 4.7/Projects/Sample Schematics/ADAU170x");
    let Some(re) = std::env::var_os("SIGMA_RE") else { return };
    let samples = std::path::Path::new(&re).join("samples");
    if !base.exists() || !samples.exists() {
        return;
    }
    let order_of = |sample: &str| -> Vec<String> {
        std::fs::read_to_string(samples.join(sample).join("net_list.cir2"))
            .unwrap()
            .lines()
            .filter_map(|l| l.split_whitespace().nth(1).map(str::to_string))
            .collect()
    };
    for (file, sample) in [
        ("Signal Flows/Basic_Stereo_InOut.dspproj", "Basic_Stereo_InOut"),
        ("GPIO Examples/AuxADC_FilterSelect.dspproj", "AuxADC_FilterSelect"),
        ("GPIO Examples/Volume_AuxADC_170x.dspproj", "Volume_AuxADC_170x"),
    ] {
        let p = import(&std::fs::read(base.join(file)).unwrap()).unwrap();
        let ours: Vec<String> = p.cells.iter().map(|c| c.name.clone()).collect();
        assert_eq!(ours, order_of(sample), "{sample}: emission order");
    }
    // Volume_AuxADC is fully supported: byte-exact.
    let p = import(&std::fs::read(base.join("GPIO Examples/Volume_AuxADC_170x.dspproj")).unwrap()).unwrap();
    let c = compile_ic(&p.ic()).unwrap();
    let want: Vec<u64> = std::fs::read_to_string(samples.join("Volume_AuxADC_170x/program_data.dat"))
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| u64::from_str_radix(l.trim(), 2).unwrap())
        .collect();
    assert_eq!(c.program, want, "Volume_AuxADC_170x program");
}
