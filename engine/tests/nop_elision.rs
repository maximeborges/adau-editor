//! NOP elision (`optimise::Options::elide_nops`, `compile::compile_ic_elide_nops`) over every
//! SigmaStudio oracle available as a schematic (per-cell, grown, unwired and fan-out topologies,
//! the `.dspproj` imports) in both compiler modes, and over every oracle program file at word
//! level (the chains and the reference EEPROM image included):
//!
//! - the elided program breaks no pipeline rule, is no longer, and has exactly the same
//!   instructions apart from NOPs (so the data / parameter layout is the same too);
//! - in the simulator (which, like the rules, gives a NOP no effect) both programs give the same
//!   outputs on noise and steps: this checks nothing but NOPs went.
//!
//! The NOP counts before / after are committed (`tests/snapshots/nop_elision.txt`); rerun with
//! `ADAU_UPDATE_SNAPSHOTS=1` to rewrite it after a deliberate change.

use sigma100::compile::{self, CompiledProgram};
use sigma100::download::{addr, decode_blocks};
use sigma100::hazard::{check, redundant_nops, NOP};
use sigma100::optimise::{self, CompilerMode, Options};
use sigma100::schematic::{Boundary, Ic};
use sigma100::sim::Sim;
use sigma100::word::{mux, reg_dest, Word};
use std::path::Path;

#[path = "common/re_testdata.rs"]
mod re_testdata;
#[path = "common/topology.rs"]
mod topology;

fn instructions(p: &CompiledProgram) -> usize {
    p.cell_cost.iter().map(|c| c.instructions as usize).sum()
}

fn nops(words: &[u64]) -> usize {
    words.iter().filter(|&&w| w == NOP).count()
}

fn real(words: &[u64]) -> Vec<u64> {
    words.iter().copied().filter(|&w| w != NOP).collect()
}

/// Noise on every input, with a full-scale step every 64 samples on channel 0.
fn input(n: usize, channels: usize) -> Vec<i64> {
    let mut x = (n as u64 + 1).wrapping_mul(6364136223846793005);
    (0..channels)
        .map(|ch| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            if ch == 0 && (n / 64) % 2 == 1 {
                (1 << 23) - 1
            } else {
                ((x >> 11) as i64 % (1 << 22)) - (1 << 21) + ch as i64
            }
        })
        .collect()
}

fn same_outputs(name: &str, a: &CompiledProgram, b: &CompiledProgram, channels: usize) {
    let (mut sa, mut sb) = (Sim::new(a), Sim::new(b));
    for n in 0..256 {
        let i = input(n, channels);
        sa.inputs = i.clone();
        sb.inputs = i;
        sa.step();
        sb.step();
        assert_eq!((sa.digout, sa.regout), (sb.digout, sb.regout), "{name}: sample {n}");
    }
}

/// Elided vs plain program of one design: the module-level checks. Returns the NOPs before and
/// after, and how many of them are the IC input's.
fn compare(
    name: &str,
    ic: &Ic,
    a: &CompiledProgram,
    b: &CompiledProgram,
    removed: usize,
) -> (usize, usize, usize) {
    let (la, lb) = (instructions(a), instructions(b));
    assert_eq!(la - lb, removed, "{name}: removed count");
    assert!(b.program[lb..].iter().all(|&w| w == NOP), "{name}: padding");
    let v = check(&b.program[..lb]);
    assert!(v.is_empty(), "{name}: {}", sigma100::hazard::describe(&v));
    assert_eq!(real(&a.program), real(&b.program), "{name}: instructions");
    assert_eq!((&a.spi_map, &a.params, a.data_used), (&b.spi_map, &b.params, b.data_used), "{name}");
    let channels = ic
        .cells
        .iter()
        .filter_map(|c| match c.boundary {
            Some(Boundary::In { in_channels }) => Some(in_channels as usize),
            _ => None,
        })
        .max()
        .unwrap_or(0)
        .max(1);
    same_outputs(name, a, b, channels);
    // `nop; data[a] = ser_port` per channel.
    let input: usize = ic
        .cells
        .iter()
        .zip(&b.cell_cost)
        .filter(|(c, _)| matches!(c.boundary, Some(Boundary::In { .. })))
        .map(|(_, cost)| cost.instructions as usize / 2)
        .sum();
    (nops(&a.program[..la]), nops(&b.program[..lb]), input)
}

#[derive(Default)]
struct Tally {
    designs: usize,
    words: usize,
    before: usize,
    after: usize,
    input: usize,
}

impl Tally {
    fn add(&mut self, words: usize, (before, after, input): (usize, usize, usize)) {
        self.designs += 1;
        self.input += input;
        self.words += words;
        self.before += before;
        self.after += after;
    }
    fn line(&self, what: &str) -> String {
        format!(
            "{what}: {} programs | {} instructions | NOPs {} → {} ({} removed; {} are IC input NOPs)\n",
            self.designs,
            self.words,
            self.before,
            self.after,
            self.before - self.after,
            self.input
        )
    }
}

/// Every oracle schematic: per-cell, grown, unwired and fan-out topologies, then the imports.
fn schematics() -> Vec<(String, Ic)> {
    let mut out = Vec::new();
    for (group, min) in
        [("cells", 246), ("cells_grown", 32), ("cells_grown_unwired", 1), ("cells_fanout", 10)]
    {
        for d in re_testdata::entries(group, min, |p| p.join("topology.json").exists()) {
            let json = std::fs::read_to_string(d.join("topology.json")).unwrap();
            let name = format!("{group}/{}", d.file_name().unwrap().to_string_lossy());
            out.push((name, topology::topology_ic(&json)));
        }
    }
    for d in re_testdata::entries("dspproj", 5, |p| p.extension().is_some_and(|x| x == "dspproj")) {
        let p = sigma100::dspproj::import(&std::fs::read(&d).unwrap()).unwrap();
        out.push((format!("dspproj/{}", d.file_name().unwrap().to_string_lossy()), p.ic()));
    }
    out
}

/// The instructions of an oracle program file: up to the last word that isn't a padding NOP.
fn used(words: &[u64]) -> &[u64] {
    let end = words.iter().rposition(|&w| w != NOP && w != 0).map_or(0, |i| i + 1);
    &words[..end]
}

/// Program files at the top of `testdata/` (the chains and imports' SigmaStudio programs) and the
/// reference EEPROM image's program.
fn program_files() -> Vec<(String, Vec<u64>)> {
    let mut out: Vec<(String, Vec<u64>)> = re_testdata::entries("", 1, |p| {
        p.extension().is_some_and(|x| x == "dat")
            && std::fs::read_to_string(p).is_ok_and(|t| {
                t.lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .all(|l| l.len() == 40 && l.bytes().all(|b| b == b'0' || b == b'1'))
            })
    })
    .into_iter()
    .map(|p| {
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        (name.clone(), re_testdata::program_words(&name))
    })
    .collect();
    let blocks = decode_blocks(&re_testdata::read("e2prom.bin")).unwrap();
    let b = blocks.iter().find(|b| b.address == addr::PROGRAM_RAM).expect("program block");
    out.push((
        "e2prom.bin".into(),
        b.data.chunks(5).map(|c| c.iter().fold(0u64, |a, &x| a << 8 | x as u64)).collect(),
    ));
    out
}

/// The IC input's NOP: a `nop` straight before `data[a] = ser_port` (kept, as the compiler does).
fn input_nop(words: &[u64], i: usize) -> bool {
    words.get(i + 1).is_some_and(|&w| {
        let w = Word::decode(w);
        w.reg_dest == reg_dest::DATA && w.mux == mux::SER_PORT
    })
}

#[test]
#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
fn elision_over_the_oracle_corpus() {
    let (mut compatible, mut optimised) = (Tally::default(), Tally::default());
    let (mut files, mut files_all) = (Tally::default(), Tally::default());
    for (name, ic) in schematics() {
        // SigmaStudio's own code (the oracle program), elided.
        if let Ok(a) = compile::compile_ic(&ic) {
            let (b, removed) = compile::compile_ic_elide_nops(&ic).unwrap_or_else(|e| panic!("{name}: {e}"));
            compatible.add(instructions(&a), compare(&name, &ic, &a, &b, removed));
        }
        // The Optimised mode, with and without the option.
        if let Ok((a, ra)) = optimise::compile(&ic, CompilerMode::Optimised) {
            let opts = Options { elide_nops: true };
            let (b, rb) = optimise::compile_with(&ic, CompilerMode::Optimised, opts).unwrap();
            assert_eq!(ra.nops_removed, 0);
            assert_eq!(ra, sigma100::optimise::OptReport { nops_removed: 0, ..rb.clone() }, "{name}");
            optimised.add(instructions(&a), compare(&name, &ic, &a, &b, rb.nops_removed));
        }
        // Compatible ignores the option.
        let opts = Options { elide_nops: true };
        if let Ok((p, r)) = optimise::compile_with(&ic, CompilerMode::Compatible, opts) {
            assert_eq!(p.program, compile::compile_ic(&ic).unwrap().program, "{name}");
            assert_eq!(r.nops_removed, 0);
        }
    }
    for (name, words) in program_files() {
        let w = used(&words);
        let gone = redundant_nops(w, |i| input_nop(w, i));
        let kept: Vec<u64> =
            w.iter().enumerate().filter(|(i, _)| gone.binary_search(i).is_err()).map(|(_, &x)| x).collect();
        assert!(check(&kept).is_empty(), "{name}");
        assert_eq!(real(w), real(&kept), "{name}");
        let input = (0..w.len()).filter(|&i| w[i] == NOP && input_nop(w, i)).count();
        files.add(w.len(), (nops(w), nops(&kept), input));
        // For comparison only: what the IC input's NOPs would add (not done, see compile.rs).
        let all = redundant_nops(w, |_| false);
        files_all.add(w.len(), (nops(w), nops(w) - all.len(), input));
    }
    assert!(compatible.designs > 280 && optimised.designs > 280 && files.designs > 15);
    let mut out = String::from(
        "# NOP elision over the oracle corpus (engine/tests/nop_elision.rs): instructions and NOPs\n\
         # in the programs before elision, NOPs left after (the IC input's NOPs are always kept).\n",
    );
    out.push_str(&compatible.line("schematics, SigmaStudio's code (compile_ic_elide_nops)"));
    out.push_str(&optimised.line("schematics, Optimised mode"));
    out.push_str(&files.line("SigmaStudio program files (chains, imports, EEPROM), word level"));
    out.push_str(&files_all.line("the same, IC input NOPs elided too (not done; comparison only)"));
    eprint!("{out}");
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/nop_elision.txt");
    if std::env::var_os("ADAU_UPDATE_SNAPSHOTS").is_some() {
        std::fs::write(&path, &out).unwrap();
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_default().replace("\r\n", "\n");
    assert_eq!(
        committed, out,
        "NOP-elision snapshot changed; rerun with ADAU_UPDATE_SNAPSHOTS=1 if intended"
    );
}

/// Elision frees instruction slots: a design one NOP-heavy cell over the 1016-instruction limit
/// compiles with elision on (the limit applies after elision), and not without.
#[test]
fn the_instruction_limit_applies_after_elision() {
    use sigma100::schematic::PinRef;
    // Gain1940AlgNS (`accum0 = …; data[out] = accum0; nop`): 3 words, its NOP needed by no rule.
    let build = |n: usize| {
        let mut ic = Ic::new();
        let i = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
        let mut from = PinRef { cell: i, pin: 1 };
        for _ in 0..n {
            let c = ic.add("Gain1940AlgNS", vec![0.5]);
            ic.connect(from, PinRef { cell: c, pin: 1 });
            from = PinRef { cell: c, pin: 2 };
        }
        let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
        ic.connect(from, PinRef { cell: o, pin: 1 });
        ic
    };
    let per = instructions(&compile::compile_ic(&build(2)).unwrap())
        - instructions(&compile::compile_ic(&build(1)).unwrap());
    let (_, saved) = compile::compile_ic_elide_nops(&build(1)).unwrap();
    assert_eq!((per, saved), (3, 1));
    // The smallest chain that no longer fits plainly.
    let base = instructions(&compile::compile_ic(&build(1)).unwrap()) - per;
    let n = (1016 - base) / per + 1;
    assert!(compile::compile_ic(&build(n - 1)).is_ok() && compile::compile_ic(&build(n)).is_err());
    let opts = Options { elide_nops: true };
    let (p, r) = optimise::compile_with(&build(n), CompilerMode::Optimised, opts).unwrap();
    assert!(r.nops_removed >= n && instructions(&p) <= 1016, "{} NOPs removed", r.nops_removed);
    assert!(optimise::compile(&build(n), CompilerMode::Optimised).is_err());
}
