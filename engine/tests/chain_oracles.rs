//! Two-cell chains SigmaStudio compiled early on (`In → EQ1940Single → <cell> → Out` and
//! `In → Gain×n → EQ1940Single → Out`), checked against `compile_ic`.
//!
//! No `spi_map.dat` was kept for these captures, so only the program words are compared.

use sigma100::asm::disassemble_word;
use sigma100::compile::compile_ic;
use sigma100::schematic::{Boundary, Ic, PinRef};

#[path = "common/re_testdata.rs"]
mod re_testdata;

fn real(sample: &str) -> Vec<u64> {
    re_testdata::program_words(&format!("{sample}.dat"))
}

fn pin(cell: u32, pin: u16) -> PinRef {
    PinRef { cell, pin }
}

/// The whole 1024-word program equals the sample's, reporting the first differing word.
fn assert_byte_exact(prog: &[u64], sample: &str) {
    let want = real(sample);
    assert_eq!(prog.len(), want.len(), "{sample}: program length");
    if let Some(i) = prog.iter().zip(&want).position(|(a, b)| a != b) {
        panic!(
            "{sample}: first mismatch at word {i}\n got: {:010X} {}\nwant: {:010X} {}",
            prog[i],
            disassemble_word(prog[i]),
            want[i],
            disassemble_word(want[i])
        );
    }
}

/// `In → EQ1940Single → <cell> → Out (DAC1)`: `in_channels` serial channels, channel 5 into the
/// EQ, the EQ into the cell's pin `cell_in`, the cell's pin `cell_out` into the DAC. Returns the
/// IC, the input's id and the cell's id.
fn biq_then(in_channels: u16, cell: &str, repeat: u16, cell_in: u16, cell_out: u16) -> (Ic, u32, u32) {
    let mut ic = Ic::new();
    let ic_in = ic.add_boundary("ICSigma100In", Boundary::In { in_channels });
    let eq = ic.add("EQ1940Single", vec![]);
    let c = ic.add_repeated(cell, vec![], repeat);
    let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 9 });
    ic.connect(pin(ic_in, 5), pin(eq, 1));
    ic.connect(pin(eq, 2), pin(c, cell_in));
    ic.connect(pin(c, cell_out), pin(out, 1));
    (ic, ic_in, c)
}

/// `In → EQ1940Single → AbsAlg → Out`, five serial channels.
#[test]
#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
fn biq_abs() {
    let (ic, _, _) = biq_then(5, "AbsAlg", 0, 1, 2);
    assert_byte_exact(&compile_ic(&ic).unwrap().program, "ui_biq_abs");
}

/// `In → EQ1940Single → MuteNoSlewAlg → Out`, six serial channels (the sixth unwired).
#[test]
#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
fn biq_mute() {
    let (ic, _, _) = biq_then(6, "MuteNoSlewAlg", 0, 1, 2);
    assert_byte_exact(&compile_ic(&ic).unwrap().program, "ui_biq_mute");
}

/// `In ch 5 → EQ1940Single → AdderAlg(2) ← In ch 6`, the sum to the DAC. AdderAlg's output is
/// its pin 1, the inputs pins 2 and 3.
#[test]
#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
fn biq_adder() {
    let (mut ic, ic_in, add) = biq_then(6, "AdderAlg", 2, 2, 1);
    ic.connect(pin(ic_in, 6), pin(add, 3));
    assert_byte_exact(&compile_ic(&ic).unwrap().program, "ui_biq_adder");
}

/// `In → EQ1940Single → MultCtrlDelGrowAlg → Out` at SigmaStudio's default delay length (1).
#[test]
#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
fn biq_delay() {
    let (ic, _, _) = biq_then(5, "MultCtrlDelGrowAlg", 0, 1, 2);
    assert_byte_exact(&compile_ic(&ic).unwrap().program, "ui_biq_delay");
}

/// `In ch 5 → Gain1940AlgNS × n → EQ1940Single → Out` for n = 1, 2, 3 (five serial channels).
#[test]
#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
fn gains_then_biq() {
    for n in 1..=3u32 {
        let mut ic = Ic::new();
        let ic_in = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 5 });
        let gains: Vec<u32> = (0..n).map(|_| ic.add("Gain1940AlgNS", vec![])).collect();
        let eq = ic.add("EQ1940Single", vec![]);
        let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 9 });
        ic.connect(pin(ic_in, 5), pin(gains[0], 1));
        for w in gains.windows(2) {
            ic.connect(pin(w[0], 2), pin(w[1], 1));
        }
        ic.connect(pin(gains[n as usize - 1], 2), pin(eq, 1));
        ic.connect(pin(eq, 2), pin(out, 1));
        assert_byte_exact(&compile_ic(&ic).unwrap().program, &format!("ui_g{n}_biq"));
    }
}

/// `In (in_channels) → EQ1940Single → Out (DAC1)`, the EQ on serial channel 5.
fn biq(in_channels: u16) -> Ic {
    let mut ic = Ic::new();
    let ic_in = ic.add_boundary("ICSigma100In", Boundary::In { in_channels });
    let eq = ic.add("EQ1940Single", vec![]);
    let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 9 });
    ic.connect(pin(ic_in, 5), pin(eq, 1));
    ic.connect(pin(eq, 2), pin(out, 1));
    ic
}

/// `biquad_single` is a second capture of the `biq` design.
#[test]
#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
fn biquad_single() {
    assert_byte_exact(&compile_ic(&biq(5)).unwrap().program, "biquad_single");
}

/// `In → EQ1940Single → MultiTapGain → Out`. SigmaStudio's multi-tap gain cell
/// (`MulitTapGainAlg200`) isn't in the catalog, so the chain can't be built. What is compared is
/// everything before it: the six serial reads and the biquad (words 0..22, which `In →
/// EQ1940Single → Out` with the same six channels reproduces), followed in SigmaStudio's program
/// by the tap cell's 8 instructions and the DAC route, 32 words in all.
#[test]
#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
fn biq_multitapgain_prefix() {
    const PREFIX: usize = 22;
    let want = real("ui_biq_multitapgain");
    let used = want.iter().rposition(|&w| w > 1).unwrap() + 1;
    assert_eq!(used, 32, "multitapgain program length");
    // The biquad's last store closes the prefix; the tap cell starts after it.
    assert_eq!(disassemble_word(want[PREFIX - 1]), "data[13] = accum0_shiftleft23");

    let got = compile_ic(&biq(6)).unwrap().program;
    for i in 0..PREFIX {
        assert_eq!(
            got[i],
            want[i],
            "word {i}\n got: {}\nwant: {}",
            disassemble_word(got[i]),
            disassemble_word(want[i])
        );
    }
}
