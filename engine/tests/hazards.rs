//! Pipeline-hazard ratchets over SigmaStudio's own output (`testdata/` in the private
//! adau-editor-re repo):
//!
//! - every program SigmaStudio compiled is clean under `hazard::check` (if one isn't, the rule is
//!   wrong, not the oracle);
//! - every cell SigmaStudio refused with a pipeline error (`error.dat`) is refused by us too, for
//!   the same rule;
//! - NOP deletion: removing each NOP of each oracle program in turn shows which NOPs the rules make
//!   load-bearing. The summary is committed (`tests/snapshots/nop_deletion.txt`); rerun with
//!   `ADAU_UPDATE_SNAPSHOTS=1` to rewrite it after a deliberate rule change.

use sigma100::download::{addr, decode_blocks};
use sigma100::hazard::{check, Rule};
use sigma100::schematic::{Boundary, Ic, PinRef};
use sigma100::{compile, support};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[path = "common/re_testdata.rs"]
mod re_testdata;

const NOP: u64 = 1;

/// Every `*.dat` under `testdata/` whose lines are all 40-bit binary words (program files; the
/// `spi_map.dat`s don't parse), keyed by path relative to `testdata/`.
fn oracle_programs() -> BTreeMap<String, Vec<u64>> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap().map(Result::unwrap) {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "dat") {
                out.push(p);
            }
        }
    }
    let root = re_testdata::dir();
    let mut files = vec![];
    walk(&root, &mut files);
    let mut out = BTreeMap::new();
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap();
        let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        if lines.is_empty()
            || !lines.iter().all(|l| l.len() == 40 && l.bytes().all(|b| b == b'0' || b == b'1'))
        {
            continue;
        }
        let words = lines.iter().map(|l| u64::from_str_radix(l, 2).unwrap()).collect();
        out.insert(f.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/"), words);
    }
    out
}

/// The program words of the reference board's self-boot EEPROM image.
fn eeprom_program() -> Vec<u64> {
    let blocks = decode_blocks(&re_testdata::read("e2prom.bin")).unwrap();
    let b = blocks.iter().find(|b| b.address == addr::PROGRAM_RAM).expect("program block");
    b.data.chunks(5).map(|c| c.iter().fold(0u64, |a, &x| a << 8 | x as u64)).collect()
}

/// The instructions SigmaStudio assembled: up to the last word that isn't a padding NOP.
fn used(words: &[u64]) -> &[u64] {
    let end = words.iter().rposition(|&w| w != NOP && w != 0).map_or(0, |i| i + 1);
    &words[..end]
}

#[test]
#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
fn every_sigmastudio_program_is_hazard_free() {
    let mut programs = oracle_programs();
    programs.insert("e2prom.bin".into(), eeprom_program());
    assert!(programs.len() > 280, "found only {} oracle programs", programs.len());
    let bad: Vec<String> = programs
        .iter()
        .filter_map(|(name, w)| {
            let v = check(w);
            (!v.is_empty()).then(|| format!("{name}: {}", sigma100::hazard::describe(&v)))
        })
        .collect();
    assert!(bad.is_empty(), "SigmaStudio programs flagged (the rule is wrong):\n{}", bad.join("\n"));
}

/// The cell alone between the IC input and outputs, as SigmaStudio's oracle topologies wire it.
fn probe(class: &str) -> Result<compile::CompiledProgram, String> {
    let r = support::initial_repeat(class);
    let (ins, outs) = support::pin_counts(class, r);
    let mut ic = Ic::new();
    let inp = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: ins.clamp(1, 10) as u16 });
    let np = sigma100::catalog::params(class).map_or(0, |p| p.len());
    let cell = if r > 0 {
        ic.add_repeated(class, vec![0.5; np * r as usize], r)
    } else {
        ic.add(class, vec![0.5; np])
    };
    for i in 0..ins {
        let pin = support::schematic_pin(class, r, true, i);
        ic.connect(PinRef { cell: inp, pin: (i % 10 + 1) as u16 }, PinRef { cell, pin });
    }
    for o in 0..outs.min(12) {
        let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: o as u16 });
        ic.connect(
            PinRef { cell, pin: support::schematic_pin(class, r, false, o) },
            PinRef { cell: out, pin: 1 },
        );
    }
    compile::compile_ic(&ic)
}

/// SigmaStudio's pipeline error messages, and the rule each one is.
const SIGMASTUDIO_MESSAGES: &[(&str, Rule)] = &[
    ("Insert nop between MAC instruction and RAM Write Instruction", Rule::MacThenTwoRamWrites),
    ("Insert another NOP between the two slew RAM instructions", Rule::SlewUpdates),
    ("Insert nop between xreg load and xreg offset instruction", Rule::XregLoadThenOffset),
    ("Insert nop between yreg load and yreg offset instruction", Rule::YregLoadThenOffset),
    (
        "Insert nop between condition data RAM write and the instruction that uses data RAM",
        Rule::ConditionalWriteThenSameAddress,
    ),
    ("Insert nop between MAC-update and conditional RAM write", Rule::UcrMacThenConditionalWrite),
    ("Insert another NOP between MAC and the storing accum0_abs", Rule::MacThenAbs),
];

#[test]
#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
fn cells_sigmastudio_refuses_for_a_pipeline_rule_are_refused() {
    let cells = re_testdata::path("cells");
    let mut seen = 0;
    for e in std::fs::read_dir(&cells).unwrap().map(Result::unwrap) {
        let Ok(err) = std::fs::read_to_string(e.path().join("error.dat")) else { continue };
        let rules: Vec<Rule> =
            SIGMASTUDIO_MESSAGES.iter().filter(|(m, _)| err.contains(m)).map(|&(_, r)| r).collect();
        if rules.is_empty() {
            continue;
        }
        let class = e.file_name().to_string_lossy().into_owned();
        let ours = probe(&class).map(|_| ()).expect_err(&class);
        // A cell SigmaStudio also refuses for a syntax error may fail earlier in our compiler.
        if err.contains("Syntax Error") {
            continue;
        }
        seen += 1;
        for r in rules {
            assert!(ours.contains(r.id()), "{class}: SigmaStudio says {r:?}, we say: {ours}");
        }
    }
    assert_eq!(seen, 2, "MonoEnvelopeAccuratePeakExtDecayAlg and SoftClipTanAlg");
}

/// Delete each NOP of `words` (padding excluded), keep the length by appending a NOP, and count
/// which rules each deletion breaks.
fn nop_deletions(words: &[u64]) -> (usize, usize, BTreeMap<Rule, usize>) {
    let words = used(words);
    let (mut nops, mut load_bearing, mut by_rule) = (0, 0, BTreeMap::new());
    for i in (0..words.len()).filter(|&i| words[i] == NOP) {
        nops += 1;
        let mut m = words.to_vec();
        m.remove(i);
        m.push(NOP);
        let v = check(&m);
        if !v.is_empty() {
            load_bearing += 1;
        }
        let mut rules: Vec<Rule> = v.iter().map(|v| v.rule).collect();
        rules.dedup();
        for r in rules {
            *by_rule.entry(r).or_insert(0) += 1;
        }
    }
    (nops, load_bearing, by_rule)
}

#[test]
#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
fn nop_deletion_snapshot() {
    let mut programs = oracle_programs();
    programs.insert("e2prom.bin".into(), eeprom_program());
    let mut lines = vec![];
    let (mut total_nops, mut total_lb, mut totals, mut with_lb) = (0, 0, BTreeMap::new(), 0);
    for (name, words) in &programs {
        let (nops, lb, by_rule) = nop_deletions(words);
        total_nops += nops;
        total_lb += lb;
        for (r, n) in &by_rule {
            *totals.entry(*r).or_insert(0) += n;
        }
        if lb > 0 {
            with_lb += 1;
            let rules: Vec<String> = by_rule.iter().map(|(r, n)| format!("{r}={n}")).collect();
            let name = name.trim_end_matches("/program_data.dat");
            lines.push(format!("{name}: {lb}/{nops} {}", rules.join(" ")));
        }
    }
    let mut out = String::from(
        "# NOP deletion over SigmaStudio's oracle programs (engine/tests/hazards.rs).\n\
         # Each NOP before the program's last instruction is deleted on its own; a deletion is\n\
         # load-bearing when hazard::check then flags the program. Per program:\n\
         # `<program>: <load-bearing>/<NOPs> <rule>=<deletions that break it> …`; programs\n\
         # with no load-bearing NOP are only counted.\n",
    );
    out.push_str(&format!(
        "programs {} | with a load-bearing NOP {with_lb} | NOPs {total_nops} | load-bearing {total_lb}\n",
        programs.len()
    ));
    for r in Rule::ALL {
        out.push_str(&format!("rule {r}: {}\n", totals.get(&r).copied().unwrap_or(0)));
    }
    for l in lines {
        out.push_str(&l);
        out.push('\n');
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/nop_deletion.txt");
    if std::env::var_os("ADAU_UPDATE_SNAPSHOTS").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &out).unwrap();
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_default().replace("\r\n", "\n");
    assert_eq!(
        committed, out,
        "NOP-deletion snapshot changed; rerun with ADAU_UPDATE_SNAPSHOTS=1 if intended"
    );
}

#[test]
fn nop_deletion_counts_a_load_bearing_nop() {
    // `xreg = …; nop; data[… + xreg] = …`: the NOP is load-bearing; a trailing one isn't counted.
    let s = sigma100::asm::SymTab::with_constants();
    let w: Vec<u64> = ["nop", "xreg = coeff[600]", "nop", "data[10 + xreg] = accum0", "nop"]
        .iter()
        .map(|l| sigma100::asm::encode_line(l, &s).unwrap())
        .collect();
    let (nops, lb, by_rule) = nop_deletions(&w);
    assert_eq!((nops, lb), (2, 1));
    assert_eq!(by_rule.into_iter().collect::<Vec<_>>(), [(Rule::XregLoadThenOffset, 1)]);
}
