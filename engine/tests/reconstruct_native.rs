//! Analyze (`reconstruct`) on programs built from native blocks (Optimised mode): every toolbox
//! preset, alone and in a mixed design, must be fully explained, identified (class + structural
//! settings, or the SigmaStudio cell its code coincides with) and its coefficients named as the
//! compiler's `spi_map` names them.

use std::collections::BTreeSet;

use sigma100::compile::CompiledProgram;
use sigma100::native::{self, NativeBlock};
use sigma100::optimise::{self, CompilerMode};
use sigma100::reconstruct::{reconstruct, Category, Reconstruction};
use sigma100::schematic::{Boundary, Ic, PinRef};

/// In → `block` → Out: input k from IC input k (DC sources past the 8 serial inputs), output j to
/// digout j (the first 12).
fn design(block: &NativeBlock) -> Ic {
    let (ins, outs) = block.generator().pins();
    let mut ic = Ic::new();
    let input = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 8 });
    let sources: Vec<PinRef> = (0..ins.len())
        .map(|k| match k {
            0..8 => PinRef { cell: input, pin: k as u16 + 1 },
            _ => PinRef { cell: ic.add("DCInpAlg", vec![0.25]), pin: 1 },
        })
        .collect();
    let cell = ic.add_native(block.clone());
    for (k, &src) in sources.iter().enumerate() {
        ic.connect(src, PinRef { cell, pin: k as u16 + 1 });
    }
    for j in 0..outs.len().min(12) {
        let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: j as u16 });
        ic.connect(PinRef { cell, pin: (ins.len() + j) as u16 + 1 }, PinRef { cell: out, pin: 1 });
    }
    ic
}

fn optimised(ic: &Ic) -> CompiledProgram {
    optimise::compile(ic, CompilerMode::Optimised).expect("compiles").0
}

/// The identified cells (indices into `r.cells`).
fn blocks_of(r: &Reconstruction) -> Vec<usize> {
    (0..r.cells.len())
        .filter(|&k| {
            !matches!(r.cells[k].category, Category::InputRead | Category::OutputStore | Category::Unmatched)
        })
        .collect()
}

/// Every native coefficient Analyze names (native cells and groups) is the compiler's name for
/// that address.
fn names_match(r: &Reconstruction, p: &CompiledProgram) -> Result<(), String> {
    let named = r
        .controls
        .iter()
        .filter(|c| r.cells[c.cell].native.is_some())
        .map(|c| (&c.coeff, c.addr))
        .chain(r.native_groups.iter().flat_map(|g| g.params.iter().map(|(n, a)| (n, *a))));
    for (name, addr) in named {
        if !p.spi_map.iter().any(|(n, a)| n == name && *a == addr) {
            return Err(format!("{name} at {addr} is not in the spi_map"));
        }
    }
    Ok(())
}

/// How `block` was identified among the cells `found` (indices into `r.cells`): as one native
/// cell, as the SigmaStudio cell its code is, or as a native group of SigmaStudio cells.
fn identified(r: &Reconstruction, found: &[usize], block: &NativeBlock) -> Option<&'static str> {
    let key = block.generator().structure_key();
    let same = |b: &NativeBlock| b.generator().structure_key() == key;
    if let [k] = found {
        let cell = &r.cells[*k];
        if cell.native.as_ref().is_some_and(same) {
            return Some("native");
        }
        if cell.native.is_none() && cell.native_twins.contains(&key) {
            return Some("twin");
        }
    }
    let (first, last) = (*found.first()?, *found.last()?);
    r.native_groups
        .iter()
        .any(|g| same(&g.block) && g.cells.start <= first && last < g.cells.end)
        .then_some("group")
}

#[test]
fn every_preset_is_recognised() {
    let mut failures = vec![];
    let (mut native, mut twins, mut groups) = (0, 0, 0);
    for preset in native::PRESETS {
        for channels in [1, 2] {
            let block = (preset.build)(channels);
            let tag = format!("{} ×{channels} ({})", preset.label, block.generator().structure_key());
            let ic = design(&block);
            let p = optimised(&ic);
            let r = reconstruct(&p.program);
            if r.matched_words != r.total_nonnop_words {
                failures.push(format!("{tag}: {}/{} words", r.matched_words, r.total_nonnop_words));
                continue;
            }
            let sources = block.generator().pins().0.len().saturating_sub(8);
            let found: Vec<usize> = blocks_of(&r).into_iter().skip(sources).collect();
            match identified(&r, &found, &block) {
                Some("native") => native += 1,
                Some("twin") => twins += 1,
                Some(_) => groups += 1,
                None => {
                    let names: Vec<String> = found
                        .iter()
                        .map(|&k| format!("{} {:?}", r.cells[k].name(), r.cells[k].native_twins))
                        .collect();
                    failures.push(format!("{tag}: read as {names:?}, groups {:?}", r.native_groups));
                    continue;
                }
            }
            if let Err(e) = names_match(&r, &p) {
                failures.push(format!("{tag}: {e}"));
            }
        }
    }
    eprintln!(
        "presets: {native} recognised as native blocks, {twins} as their SigmaStudio twin, {groups} as \
         a native group of SigmaStudio cells"
    );
    assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));
}

/// A design mixing several native blocks round-trips: every word explained, every block
/// identified in order, the wiring between native blocks and the IC boundaries recovered, and
/// every native coefficient named as the compiler names it.
#[test]
fn mixed_native_design_round_trips() {
    use native::{Compressor, Crossover, Delay, Equalizer, Gain, Mixer, Sine};
    let mut ic = Ic::new();
    let input = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 4 });
    let blocks: Vec<NativeBlock> = vec![
        NativeBlock::Eq(Equalizer::parametric(2, 5)),
        NativeBlock::Crossover(Crossover::two_way(2)),
        NativeBlock::Gain(Gain::volume(4)),
        NativeBlock::Delay(Delay { channels: 4, linked: false, max_delay: 100, ..Delay::default() }),
        NativeBlock::Compressor(Compressor { channels: 4, ..Compressor::default() }),
        NativeBlock::Mixer(Mixer::default()),
        NativeBlock::Gain(Gain { channels: 1, ..Gain::default() }),
        NativeBlock::Sine(Sine::quadrature()),
    ];
    let ids: Vec<u32> = blocks.iter().map(|b| ic.add_native(b.clone())).collect();
    let pin = |b: usize, input: bool, k: usize| {
        let ins = blocks[b].generator().pins().0.len();
        PinRef { cell: ids[b], pin: (if input { k } else { ins + k }) as u16 + 1 }
    };
    // In 1/2 → EQ → crossover (L: low/high, R: low/high) → volume → delay → compressor → DAC 0..3.
    for k in 0..2 {
        ic.connect(PinRef { cell: input, pin: k as u16 + 1 }, pin(0, true, k));
        ic.connect(pin(0, false, k), pin(1, true, k));
    }
    for k in 0..4 {
        ic.connect(pin(1, false, k), pin(2, true, k));
        ic.connect(pin(2, false, k), pin(3, true, k));
        ic.connect(pin(3, false, k), pin(4, true, k));
        let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 + k as u16 });
        ic.connect(pin(4, false, k), PinRef { cell: out, pin: 1 });
    }
    // In 3 + 4 → mixer → gain → DIG0; sine (quadrature) → DIG1, DIG2.
    for k in 0..2 {
        ic.connect(PinRef { cell: input, pin: k as u16 + 3 }, pin(5, true, k));
    }
    ic.connect(pin(5, false, 0), pin(6, true, 0));
    for (d, (b, k)) in [(6, 0), (7, 0), (7, 1)].into_iter().enumerate() {
        let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: d as u16 });
        ic.connect(pin(b, false, k), PinRef { cell: out, pin: 1 });
    }

    // These share coefficients across channels in a way no SigmaStudio cell does (a 4-channel
    // linked volume is SigmaStudio's 4-unit `SWGain1940DBAlg`, so it reads as that).
    round_trips(&ic, input, &ids, &blocks, &[0, 1, 3, 4]);
}

/// A design with phase-aligned crossovers between other native blocks round-trips: In 1/2 → EQ
/// → stereo 4-way aligned crossover → 8-channel volume → DIG0..7, In 3 → mono 3-way aligned
/// crossover (splits of different orders) → DAC0..2.
#[test]
fn mixed_design_with_aligned_crossovers_round_trips() {
    use native::{Crossover, Equalizer, Gain};
    use sigma100::filter::CrossoverType::*;
    use sigma100::native::eq::Precision;
    let mut ic = Ic::new();
    let input = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 3 });
    let mut four = Crossover { phase_aligned: true, ..Crossover::with_ways(2, 4) };
    four.precision = Precision::Double;
    let mut three = Crossover { phase_aligned: true, ..Crossover::with_ways(1, 3) };
    three.precision = Precision::Single;
    for (s, ty) in three.splits.iter_mut().zip([LinkwitzRiley12, LinkwitzRiley48]) {
        s.low_pass.ty = ty;
        s.high_pass.ty = ty;
    }
    assert!(four.aligned() && three.aligned());
    let blocks: Vec<NativeBlock> = vec![
        NativeBlock::Eq(Equalizer::parametric(2, 3)),
        NativeBlock::Crossover(four),
        NativeBlock::Gain(Gain::volume(8)),
        NativeBlock::Crossover(three),
    ];
    let ids: Vec<u32> = blocks.iter().map(|b| ic.add_native(b.clone())).collect();
    let pin = |b: usize, input: bool, k: usize| {
        let ins = blocks[b].generator().pins().0.len();
        PinRef { cell: ids[b], pin: (if input { k } else { ins + k }) as u16 + 1 }
    };
    for k in 0..2 {
        ic.connect(PinRef { cell: input, pin: k as u16 + 1 }, pin(0, true, k));
        ic.connect(pin(0, false, k), pin(1, true, k));
    }
    for k in 0..8 {
        ic.connect(pin(1, false, k), pin(2, true, k));
        let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: k as u16 });
        ic.connect(pin(2, false, k), PinRef { cell: out, pin: 1 });
    }
    ic.connect(PinRef { cell: input, pin: 3 }, pin(3, true, 0));
    for k in 0..3 {
        let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 + k as u16 });
        ic.connect(pin(3, false, k), PinRef { cell: out, pin: 1 });
    }
    round_trips(&ic, input, &ids, &blocks, &[0, 1, 3]);
}

/// Programs whose NOPs were removed (Optimised mode's opt-in NOP elision) aren't required to be
/// recognised, but Analyze reads them without failing. A crossover's NOPs are all needed (each
/// separates a section's last MAC from the store of its result), so its runs stay intact and the
/// aligned crossover is still found.
#[test]
fn nop_elided_programs_read_without_failing() {
    use native::{Crossover, Gain, Mixer};
    let blocks = [
        NativeBlock::Crossover(Crossover { phase_aligned: true, ..Crossover::with_ways(2, 5) }),
        NativeBlock::Gain(Gain::volume(4)),
        NativeBlock::Mixer(Mixer::mix(1, 4, 2)),
    ];
    let opts = optimise::Options { elide_nops: true };
    let mut partial = false;
    for block in blocks {
        let key = block.generator().structure_key();
        let (p, report) =
            optimise::compile_with(&design(&block), CompilerMode::Optimised, opts).expect("compiles");
        let r = reconstruct(&p.program);
        eprintln!(
            "{key}: {} NOPs removed, {}/{} words",
            report.nops_removed, r.matched_words, r.total_nonnop_words
        );
        assert!(r.matched_words <= r.total_nonnop_words, "{key}");
        partial |= report.nops_removed > 0 && r.matched_words < r.total_nonnop_words;
        if matches!(block, NativeBlock::Crossover(_)) {
            assert_eq!(identified(&r, &blocks_of(&r), &block), Some("native"), "{key}");
        }
    }
    assert!(partial, "no NOP-elided program left words unexplained");
}

/// `ic` (IC input `input`, native `blocks` placed as `ids`) round-trips through Analyze: every
/// word explained, every block identified in order (`native`: those that must read as native
/// cells), the wiring between the IC boundaries and the blocks read as native cells recovered,
/// and every native coefficient named as the compiler names it.
fn round_trips(ic: &Ic, input: u32, ids: &[u32], blocks: &[NativeBlock], native: &[usize]) {
    let p = optimised(ic);
    let r = reconstruct(&p.program);
    assert_eq!(r.matched_words, r.total_nonnop_words, "every word explained");
    let found = blocks_of(&r);
    let names: Vec<String> = found.iter().map(|&k| r.cells[k].name()).collect();
    assert_eq!(found.len(), blocks.len(), "{names:?}");
    let mut native_at = vec![None; r.cells.len()];
    for (b, (&k, block)) in found.iter().zip(blocks).enumerate() {
        let how = identified(&r, &[k], block);
        assert!(how.is_some(), "block {b} ({}) read as {}", block.generator().structure_key(), names[b]);
        if how == Some("native") {
            native_at[k] = Some(b);
        }
    }
    assert!(native.iter().all(|&b| native_at[found[b]].is_some()), "{names:?}");
    names_match(&r, &p).unwrap();

    // Wiring between the IC boundaries and the blocks read as native cells.
    let end_ic = |cell: u32, pin: u16| -> Option<String> {
        if cell == input {
            return Some(format!("in.{pin}"));
        }
        match &ic.cell(cell)?.boundary {
            Some(Boundary::Out { digout }) => Some(format!("out{digout}")),
            _ => {
                let b = ids.iter().position(|&id| id == cell)?;
                found.get(b).and_then(|&k| native_at[k]).map(|b| format!("b{b}.{pin}"))
            }
        }
    };
    let end_rc = |ci: usize, pin: u16| -> Option<String> {
        let c = &r.cells[ci];
        match c.category {
            Category::InputRead => Some(format!("in.{pin}")),
            Category::OutputStore => Some(format!("out{}", c.digout?)),
            _ => native_at[ci].map(|b| format!("b{b}.{pin}")),
        }
    };
    let want: BTreeSet<String> = ic
        .nets
        .iter()
        .flat_map(|n| n.to.iter().map(move |t| (n.from, *t)))
        .filter_map(|(f, t)| Some(format!("{}->{}", end_ic(f.cell, f.pin)?, end_ic(t.cell, t.pin)?)))
        .collect();
    let got: BTreeSet<String> = r
        .nets
        .iter()
        .flat_map(|n| n.to.iter().map(move |&t| (n.from, t)))
        .filter_map(|(f, t)| Some(format!("{}->{}", end_rc(f.0, f.1)?, end_rc(t.0, t.1)?)))
        .collect();
    assert_eq!(got, want);
}

/// Settings that only move addresses are read back from the program: the GPIO pins and aux-ADC
/// channel a block uses (probes use pin / channel 0) and a delay's line length.
#[test]
fn pins_channels_and_delay_lengths_are_read_back() {
    use native::{AuxAdc, Delay, GpioIn, GpioOut, GpioOutput, SignalDetect, Taper};
    let blocks = [
        NativeBlock::GpioIn(GpioIn { pins: vec![3, 5], output: GpioOutput::Levels, ..GpioIn::default() }),
        NativeBlock::GpioIn(GpioIn {
            pins: vec![9, 2, 4],
            output: GpioOutput::Code,
            bit: 0,
            ..GpioIn::default()
        }),
        NativeBlock::GpioOut(GpioOut { pin: 7, compare: true, ..GpioOut::default() }),
        NativeBlock::AuxAdc(AuxAdc { channel: 2, taper: Taper::Log, smoothing: true, ..AuxAdc::default() }),
        NativeBlock::AuxAdc(AuxAdc { channel: 3, ..AuxAdc::default() }),
        NativeBlock::SignalDetect(SignalDetect { channels: 2, gpio: Some(10), ..SignalDetect::default() }),
        NativeBlock::Delay(Delay { channels: 2, max_delay: 37, ..Delay::default() }),
    ];
    for block in blocks {
        let p = optimised(&design(&block));
        let r = reconstruct(&p.program);
        let key = block.generator().structure_key();
        assert_eq!(r.matched_words, r.total_nonnop_words, "{key}");
        let found = blocks_of(&r);
        let names: Vec<String> = found.iter().map(|&k| r.cells[k].name()).collect();
        assert!(identified(&r, &found, &block).is_some(), "{key}: read as {names:?}");
    }
}

/// A 1-channel EQ is a chain of SigmaStudio EQ cells, so it reads as those, with native readings
/// next to them; one longer than the probed band counts reads as several, not overlapping.
#[test]
fn long_eq_reads_as_consecutive_native_readings() {
    let block = NativeBlock::Eq(native::Equalizer::parametric(1, 13));
    let p = optimised(&design(&block));
    let r = reconstruct(&p.program);
    assert_eq!(r.matched_words, r.total_nonnop_words);
    let found = blocks_of(&r);
    assert_eq!(found.len(), 13, "one SigmaStudio EQ cell per band");
    let bands: Vec<(usize, String)> =
        r.native_groups.iter().map(|g| (g.cells.len(), g.block.generator().structure_key())).collect();
    let eq = |n| format!("Native.EQ channels=1 precision=Double bands={n} output_gain=false");
    assert_eq!(bands, [(10, eq(10)), (3, eq(3))]);
    assert_eq!(r.native_groups[0].cells.start, found[0]);
    assert_eq!(r.native_groups[1].cells.end, found[12] + 1);
}

/// Crossovers of every way count (2..=6), 1 and 2 channels, both precisions, with mixed edge
/// types, read back as one `Native.Crossover` with their structure (ways, channels, precision and
/// section shapes) and the compiler's coefficient names.
#[test]
fn crossovers_of_every_way_count_are_recognised() {
    use sigma100::filter::CrossoverType::*;
    use sigma100::native::eq::Precision;
    use sigma100::native::Crossover;
    let mut failures = vec![];
    for ways in 2..=native::crossover::MAX_WAYS {
        for channels in [1u16, 2] {
            for precision in [Precision::Single, Precision::Double] {
                let mut x = Crossover { precision, ..Crossover::with_ways(channels, ways) };
                // A first-order section in a middle band and a steeper top band.
                x.splits[(ways - 1) / 2].low_pass.ty = Butterworth18;
                x.splits[ways - 2].high_pass.ty = LinkwitzRiley48;
                let block = NativeBlock::Crossover(x);
                let tag = block.generator().structure_key();
                let p = optimised(&design(&block));
                let r = reconstruct(&p.program);
                if r.matched_words != r.total_nonnop_words {
                    failures.push(format!("{tag}: {}/{} words", r.matched_words, r.total_nonnop_words));
                    continue;
                }
                let found = blocks_of(&r);
                if identified(&r, &found, &block) != Some("native") {
                    let names: Vec<String> = found.iter().map(|&k| r.cells[k].name()).collect();
                    failures.push(format!("{tag}: read as {names:?}"));
                    continue;
                }
                if let Err(e) = names_match(&r, &p) {
                    failures.push(format!("{tag}: {e}"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));
}

/// Phase-aligned crossovers (chained splits plus all-passes) of 3..=6 ways, Linkwitz-Riley 12 / 24
/// / 48, both precisions, 1 and 2 channels, read back as one phase-aligned `Native.Crossover`.
#[test]
fn phase_aligned_crossovers_are_recognised() {
    use sigma100::filter::CrossoverType::{self, *};
    use sigma100::native::eq::Precision;
    use sigma100::native::Crossover;
    let mut failures = vec![];
    let (mut checked, mut skipped) = (0, 0);
    let started = std::time::Instant::now();
    let aligned = |channels: u16, ways: usize, precision: Precision, types: &[CrossoverType]| {
        let mut x = Crossover { precision, phase_aligned: true, ..Crossover::with_ways(channels, ways) };
        for (k, s) in x.splits.iter_mut().enumerate() {
            s.low_pass.ty = types[k % types.len()];
            s.high_pass.ty = types[k % types.len()];
        }
        assert!(x.aligned());
        x
    };
    let mut designs = vec![];
    for ways in 3..=native::crossover::MAX_WAYS {
        for channels in [1u16, 2] {
            for precision in [Precision::Single, Precision::Double] {
                for ty in [LinkwitzRiley12, LinkwitzRiley24, LinkwitzRiley48] {
                    designs.push(aligned(channels, ways, precision, &[ty]));
                }
                // Splits of different orders.
                designs.push(aligned(
                    channels,
                    ways,
                    precision,
                    &[LinkwitzRiley48, LinkwitzRiley12, LinkwitzRiley36],
                ));
            }
        }
    }
    for x in designs {
        let block = NativeBlock::Crossover(x.clone());
        let tag = block.generator().structure_key();
        // The steepest stereo designs don't fit the program memory.
        let Ok((p, _)) = optimise::compile(&design(&block), CompilerMode::Optimised) else {
            skipped += 1;
            continue;
        };
        let r = reconstruct(&p.program);
        checked += 1;
        if r.matched_words != r.total_nonnop_words {
            failures.push(format!("{tag}: {}/{} words", r.matched_words, r.total_nonnop_words));
            continue;
        }
        let found = blocks_of(&r);
        let names: Vec<String> = found.iter().map(|&k| r.cells[k].name()).collect();
        if identified(&r, &found, &block) != Some("native") {
            failures.push(format!("{tag}: read as {names:?}"));
            continue;
        }
        let Some(NativeBlock::Crossover(got)) = &r.cells[found[0]].native else { unreachable!() };
        if !got.phase_aligned
            || got.ways() != x.ways()
            || got.channels != x.channels
            || got.precision != x.precision
            || got
                .splits
                .iter()
                .zip(&x.splits)
                .any(|(a, b)| a.low_pass.ty != b.low_pass.ty || a.high_pass.ty != b.high_pass.ty)
        {
            failures.push(format!("{tag}: read as {got:?}"));
            continue;
        }
        if let Err(e) = names_match(&r, &p) {
            failures.push(format!("{tag}: {e}"));
        }
    }
    eprintln!("{checked} phase-aligned crossovers in {:?} ({skipped} too large)", started.elapsed());
    assert!(skipped < checked / 4, "{skipped} designs don't compile");
    assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));
}
