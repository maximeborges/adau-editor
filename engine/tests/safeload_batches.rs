//! Live tuning's safeload transfers never split a filter's coefficients.
//!
//! Between two safeload transfers the DSP runs for many samples (a 5-word batch takes ~0.4 ms over
//! 400 kHz I2C, more over a network bridge). A biquad whose coefficients straddle two transfers
//! runs meanwhile with new feedback coefficients next to old ones, which can be unstable. These
//! tests play that out in the simulator, one transfer at a time with samples in between.

use sigma100::compile::{compile_ic, CompiledProgram};
use sigma100::device::Device;
use sigma100::filter::{Biquad, FS_DEFAULT};
use sigma100::hardware::HardwareConfig;
use sigma100::safeload::{Batch, Groups, SLOTS};
use sigma100::schematic::{Boundary, Ic, PinRef};
use sigma100::sim::word;
use sigma100::simdev::{SimBoard, SimDevice};

#[path = "common/re_testdata.rs"]
mod re_testdata;

/// `EQ1940Single` coefficients (B0, B1, B2, A1, A2) of `b`, with its feed-forward part scaled.
fn eq(b: &Biquad, gain: f64) -> Vec<f64> {
    let a = b.to_adau(); // [b0, b1, A1, b2, A2]
    vec![a[0] * gain, a[1] * gain, a[3] * gain, a[2], a[4]]
}

/// Input → EQ x → EQ y → DAC0.
fn two_eqs(x: Vec<f64>, y: Vec<f64>) -> CompiledProgram {
    let mut ic = Ic::new();
    let i = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
    let cx = ic.add("EQ1940Single", x);
    let cy = ic.add("EQ1940Single", y);
    let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
    ic.connect(PinRef { cell: i, pin: 1 }, PinRef { cell: cx, pin: 1 });
    ic.connect(PinRef { cell: cx, pin: 2 }, PinRef { cell: cy, pin: 1 });
    ic.connect(PinRef { cell: cy, pin: 2 }, PinRef { cell: o, pin: 1 });
    compile_ic(&ic).unwrap()
}

/// Run `n` samples of a 100 Hz sine at 0.1 into the board; the peak of DAC0 (1.0 = full scale).
fn run(b: &SimBoard, n: usize, t: &mut usize) -> f64 {
    let w = std::f64::consts::TAU * 100.0 / 48000.0;
    let start = *t;
    let mut peak = 0i64;
    b.process(
        n,
        |k, ins| ins[0] = word(0.1 * (w * (start + k) as f64).sin()),
        |_, o| peak = peak.max(o[8].abs()),
    );
    *t += n;
    peak as f64 / 8_388_608.0
}

/// Load `prev`, let it settle, then apply `batches` one transfer at a time, `gap` samples apart.
/// Returns the output's peak from the first transfer until 100 ms after the last.
fn play(prev: &CompiledProgram, batches: &[Batch], gap: usize) -> f64 {
    let b = SimBoard::new();
    b.download(prev, &HardwareConfig::default());
    let dev = SimDevice(b.clone());
    let mut t = 0;
    run(&b, 48000, &mut t);
    let mut peak: f64 = 0.0;
    for batch in batches {
        dev.write_param_words(batch).unwrap();
        peak = peak.max(run(&b, gap, &mut t));
    }
    peak.max(run(&b, 4800, &mut t))
}

/// A gain tweak on the first EQ and a low-pass moved from 5 kHz to 50 Hz on the second: six
/// changed words, so cutting them in address order puts the second EQ's A2 in its own transfer.
fn gain_and_lowpass_edit() -> (CompiledProgram, CompiledProgram) {
    let x = Biquad::IDENTITY;
    let prev = two_eqs(eq(&x, 1.0), eq(&Biquad::lowpass(5000.0, 0.707, FS_DEFAULT), 1.0));
    let cand = two_eqs(eq(&x, 0.9), eq(&Biquad::lowpass(50.0, 0.707, FS_DEFAULT), 1.0));
    assert!(cand.same_layout(&prev));
    (prev, cand)
}

#[test]
fn splitting_a_biquad_across_transfers_blows_up() {
    // The hazard the batching avoids: address-order chunks of five.
    let (prev, cand) = gain_and_lowpass_edit();
    let diff = cand.param_diff(&prev);
    assert_eq!(diff.len(), 6);
    let naive: Vec<Batch> = diff.chunks(SLOTS).map(<[_]>::to_vec).collect();
    let peak = play(&prev, &naive, 20);
    assert!(peak > 1.0, "a half-updated biquad should clip, peak {peak:.3}");
}

#[test]
fn filter_aware_batches_stay_quiet() {
    let (prev, cand) = gain_and_lowpass_edit();
    let batches = cand.safeload_batches(&cand.param_diff(&prev));
    assert_eq!(batches.iter().map(Vec::len).collect::<Vec<_>>(), vec![1, 5], "gain, then the whole biquad");
    for gap in [1, 4, 20, 480] {
        let peak = play(&prev, &batches, gap);
        assert!(peak < 0.2, "gap {gap}: peak {peak:.3} (the input is a 0.1 sine)");
    }
}

/// Every word of a group lands in one transfer, transfers hold at most five words, and every
/// changed word is sent exactly once.
fn assert_batches_keep_groups(groups: &Groups, words: &[(u16, [u8; 4])], batches: &[Batch]) {
    let mut sent: Vec<u16> = batches.iter().flatten().map(|w| w.0).collect();
    sent.sort_unstable();
    let mut want: Vec<u16> = words.iter().map(|w| w.0).collect();
    want.sort_unstable();
    assert_eq!(sent, want);
    for b in batches {
        assert!(b.len() <= SLOTS);
    }
    for (k, b) in batches.iter().enumerate() {
        for &(a, _) in b {
            let Some(g) = groups.group(a) else { continue };
            let same: Vec<u16> = words.iter().map(|w| w.0).filter(|&o| groups.group(o) == Some(g)).collect();
            if same.len() > SLOTS {
                continue; // a group too big for one transfer is necessarily split
            }
            for o in same {
                assert!(b.iter().any(|w| w.0 == o), "word {o} of {a}'s group is not in transfer {k}");
            }
        }
    }
}

#[test]
fn batches_keep_every_filter_whole_for_any_set_of_changes() {
    let (_, cand) = gain_and_lowpass_edit();
    let groups = Groups::from_program(&cand.program);
    let words = cand.param_words();
    // Every subset of the 10 coefficients (bitmask), in every packing order the sort produces.
    for mask in 0u32..(1 << words.len()) {
        let pick: Vec<_> =
            words.iter().enumerate().filter(|(i, _)| mask >> i & 1 == 1).map(|(_, w)| *w).collect();
        assert_batches_keep_groups(&groups, &pick, &groups.batches(&pick));
    }
}

/// The reference board's double-precision crossovers: each of their biquad stages is one group of
/// five, and changing every coefficient at once still never splits one.
#[test]
#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
fn reference_crossover_stages_are_groups_of_five() {
    let p = sigma100::dspproj::import(&re_testdata::read("dspproj/factory_board.dspproj")).unwrap();
    let c = compile_ic(&p.ic()).unwrap();
    let groups = Groups::from_program(&c.program);
    let stage = |inst: &str, k: usize| -> Vec<u16> {
        ["B0", "B1", "A1", "B2", "A2"]
            .iter()
            .map(|co| {
                let name = format!("CrossoverFilter2WayAlgDP{inst}{co}_{k}_");
                c.spi_map.iter().find(|(n, _)| n.starts_with(&name)).map(|(_, a)| *a).unwrap()
            })
            .collect()
    };
    for inst in ["1", "2"] {
        for k in 0..4 {
            let addrs = stage(inst, k);
            let g = groups.group(addrs[0]).expect("a crossover coefficient is in a chain");
            assert!(addrs.iter().all(|&a| groups.group(a) == Some(g)), "stage {inst}/{k}");
        }
    }
    let words = c.param_words();
    assert_batches_keep_groups(&groups, &words, &groups.batches(&words));
}
