//! The self-boot EEPROM image follows SigmaStudio's layout: the 2.1 reference factory project compiles to
//! the board's own `e2prom.bin` byte for byte.

use sigma100::compile::{compile_ic, CompiledProgram};
use sigma100::download::{self, msg};
use sigma100::dspproj::import;
use sigma100::filter::CrossoverDesign;
use sigma100::hardware::HardwareConfig;
use sigma100::schematic::{Boundary, Ic, PinRef};

#[path = "common/re_testdata.rs"]
mod re_testdata;

fn eeprom() -> Vec<u8> {
    re_testdata::read("e2prom.bin")
}

fn reference_2_1() -> CompiledProgram {
    let p = import(&re_testdata::read("dspproj/factory_board.dspproj")).unwrap();
    compile_ic(&p.ic()).unwrap()
}

/// A self-contained design in the 2.1 reference project's spirit: a DC source and a 2-way DP crossover to two DACs.
fn sample() -> CompiledProgram {
    let mut ic = Ic::new();
    let input = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
    let dc = ic.add("DCInpAlg", vec![0.25]);
    let xo = ic.add_crossover("CrossoverFilter2WayAlgDP", CrossoverDesign::two_way_lr4(150.0, 48000.0));
    let (low, high, dac) = (
        ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 }),
        ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 9 }),
        ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 10 }),
    );
    ic.connect(PinRef { cell: input, pin: 1 }, PinRef { cell: xo, pin: 1 });
    ic.connect(PinRef { cell: xo, pin: 2 }, PinRef { cell: low, pin: 1 });
    ic.connect(PinRef { cell: xo, pin: 3 }, PinRef { cell: high, pin: 1 });
    ic.connect(PinRef { cell: dc, pin: 1 }, PinRef { cell: dac, pin: 1 });
    compile_ic(&ic).unwrap()
}

/// The whole image equals SigmaStudio's, and what follows it in the 2 KB dump is unused (zero).
#[test]
#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
fn reference_2_1_eeprom_image_is_byte_exact() {
    let real = eeprom();
    let c = reference_2_1();
    assert_eq!(c.program_len(), 266, "SigmaStudio writes 266 program words");
    let ours = c.eeprom_image(&HardwareConfig::default());
    assert_eq!(ours.len(), 0x7B3, "image length");
    if let Some(i) = download::first_mismatch(&ours, &real[..ours.len()]) {
        panic!("first difference at offset {i:#06x}: ours {:#04x}, SigmaStudio {:#04x}", ours[i], real[i]);
    }
    assert!(real[ours.len()..].iter().all(|&b| b == 0), "unused tail");
    // The registers flag doesn't change the self-boot image (it always configures + starts).
    assert_eq!(c.eeprom_image(&HardwareConfig::default().with_emit_registers(false)), ours);
}

/// The image's messages, in order: stop, NOPs, interface registers, params, program, registers,
/// run, end-and-wait-for-write-back.
#[test]
fn eeprom_image_layout() {
    let c = sample();
    let img = c.eeprom_image(&HardwareConfig::default());
    assert_eq!(&img[..8], &[1, 0, 5, 0, 0x08, 0x1C, 0x00, 0x58], "core stop 0x0058");
    assert!(img[8..0x1A].iter().all(|&b| b == msg::NOP), "18 no-ops");
    assert_eq!(*img.last().unwrap(), msg::END_WAIT_WRITEBACK);
    let blocks = download::decode_blocks(&img).unwrap();
    let addrs: Vec<u32> = blocks.iter().map(|b| b.address).collect();
    let mut want = vec![0x081C, 0x0800, 0x0000, 0x0400];
    want.extend(0x081C..=0x0827);
    want.push(0x081C);
    assert_eq!(addrs, want);
    assert_eq!(blocks[1].data, vec![0; 32], "interface registers cleared");
    assert_eq!(blocks[2].data.len(), c.coeff_used as usize * 4, "coeff_used param words");
    assert_eq!(blocks[3].data.len(), c.program_len() * 5, "trimmed program");
    assert_eq!(blocks.last().unwrap().data, vec![0x00, 0x1C], "core run last");
}

/// The same layout on the 2.1 reference factory project, with SigmaStudio's own sizes, and decoding the
/// board's real 2 KB dump gives the same blocks.
#[test]
#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
fn eeprom_image_layout_reference_2_1() {
    let c = reference_2_1();
    let img = c.eeprom_image(&HardwareConfig::default());
    assert_eq!(&img[..8], &[1, 0, 5, 0, 0x08, 0x1C, 0x00, 0x58], "core stop 0x0058");
    assert!(img[8..0x1A].iter().all(|&b| b == msg::NOP), "18 no-ops");
    assert_eq!(0x20 % download::WRITEBACK_PAGE, 0, "interface data starts on a page");
    assert_eq!(*img.last().unwrap(), msg::END_WAIT_WRITEBACK);
    let blocks = download::decode_blocks(&img).unwrap();
    let addrs: Vec<u32> = blocks.iter().map(|b| b.address).collect();
    let mut want = vec![0x081C, 0x0800, 0x0000, 0x0400];
    want.extend(0x081C..=0x0827);
    want.push(0x081C);
    assert_eq!(addrs, want);
    assert_eq!(blocks[1].data, vec![0; 32], "interface registers cleared");
    assert_eq!(blocks[2].data.len(), 115 * 4, "coeff_used param words");
    assert_eq!(blocks[3].data.len(), 266 * 5, "trimmed program");
    assert_eq!(blocks.last().unwrap().data, vec![0x00, 0x1C], "core run last");
    // Decoding the real 2 KB dump (trailing zeros after the end message) gives the same blocks.
    assert_eq!(download::decode_blocks(&eeprom()).unwrap(), blocks);
}

/// Non-default registers: a changed core value carries into the stop write, interface registers
/// are written once at the head (not again at the tail), a changed GPIO register before the block.
#[test]
fn eeprom_image_with_changed_registers() {
    let c = sample();
    let mut hw = HardwareConfig::default();
    hw.set_reg(0x081C, 0x001D); // 96 kHz
    hw.set_reg(0x0801, 0x0102_0304);
    hw.set_reg(0x0808, 0x0004);
    let blocks = download::decode_blocks(&c.eeprom_image(&hw)).unwrap();
    assert_eq!(blocks[0].data, vec![0x00, 0x59]);
    assert_eq!(&blocks[1].data[4..8], &[1, 2, 3, 4]);
    assert_eq!(blocks.iter().filter(|b| b.address == 0x0801 || b.address == 0x0800).count(), 1);
    let gpio = blocks.iter().position(|b| b.address == 0x0808).unwrap();
    assert_eq!(blocks[gpio + 1].address, 0x081C, "GPIO register right before the config block");
    assert_eq!(blocks[gpio + 1].data, vec![0x00, 0x1D]);
}

/// The live-download image keeps writing all 1024 program words (RAM may hold a longer previous
/// program), while the EEPROM image is trimmed.
#[test]
fn live_image_keeps_the_full_program() {
    let c = sample();
    let live = download::decode_blocks(&c.boot_image_with(c.coeff_used as usize, &HardwareConfig::default()))
        .unwrap();
    let prog = live.iter().find(|b| b.address == download::addr::PROGRAM_RAM).unwrap();
    assert_eq!(prog.data.len(), 1024 * 5);
}

#[test]
fn capacity_check() {
    assert!(download::check_eeprom_capacity(2048, 2048).is_ok());
    let e = download::check_eeprom_capacity(2049, 2048).unwrap_err();
    assert!(e.contains("2049") && e.contains("2048") && e.contains("16 kbit"), "{e}");
}

#[test]
fn first_mismatch_names_the_offset() {
    assert_eq!(download::first_mismatch(&[1, 2, 3], &[1, 2, 3]), None);
    assert_eq!(download::first_mismatch(&[1, 2, 3], &[1, 9, 3]), Some(1));
    assert_eq!(download::first_mismatch(&[1, 2, 3], &[1, 2]), Some(2));
}
