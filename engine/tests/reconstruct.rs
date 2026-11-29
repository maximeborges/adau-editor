//! Analyze (`reconstruct`): every SigmaStudio oracle program must be fully explained and identify
//! its one cell (class + unit count) and wiring; the 2.1 reference factory program must come back as its
//! known schematic; and random compiled schematics must round-trip.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use sigma100::catalog;
use sigma100::compile;
use sigma100::filter::{Crossover, CrossoverEdge, CrossoverType};
use sigma100::reconstruct::{reconstruct, Category, ReconCell, Reconstruction};
use sigma100::schematic::{Boundary, Ic, PinRef};
use sigma100::support;

#[path = "common/re_testdata.rs"]
mod re_testdata;

fn words(path: &Path) -> Option<Vec<u64>> {
    let text = std::fs::read_to_string(path).ok()?;
    Some(
        text.lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(|l| u64::from_str_radix(l, 2).expect("binary word"))
            .collect(),
    )
}

fn oracle_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![];
    for (set, min) in [("cells", 246), ("cells_grown", 32), ("cells_grown_unwired", 1)] {
        dirs.extend(re_testdata::entries(set, min, |p| {
            p.join("program_data.dat").exists() && p.join("topology.json").exists()
        }));
    }
    dirs.sort();
    dirs
}

/// A wiring endpoint, independent of cell numbering.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum End {
    In(u16),
    Out(u16),
    Cell(u16),
}

struct Expected {
    class: String,
    units: Option<u16>,
    edges: BTreeSet<(End, End)>,
}

fn expected(json: &str) -> Expected {
    let v: serde_json::Value = serde_json::from_str(json).unwrap();
    let mut ends = std::collections::HashMap::new();
    let mut class = String::new();
    let mut units = None;
    for c in v["cells"].as_array().unwrap() {
        let id = c["id"].as_u64().unwrap();
        let ty = c["type"].as_str().unwrap();
        let kind = match ty {
            "ICSigma100In" => 0,
            "ICSigma100Out" => 1 + c["boundary"]["digout"].as_u64().unwrap() as u16,
            _ => {
                class = ty.to_string();
                let pins = |k: &str| c[k].as_u64().unwrap_or(0) as usize;
                if catalog::repeat(ty).is_some() && sigma100::compile::supports_grow(ty) {
                    units = catalog::units_for_pins(ty, pins("pins_in"), pins("pins_out"))
                        .or_else(|| catalog::default_repeat(ty));
                }
                u16::MAX
            }
        };
        ends.insert(id, kind);
    }
    let end = |id: u64, pin: u16| match ends[&id] {
        0 => End::In(pin),
        u16::MAX => End::Cell(pin),
        d => End::Out(d - 1),
    };
    let mut edges = BTreeSet::new();
    for n in v["nets"].as_array().unwrap() {
        let f = n["from"].as_array().unwrap();
        let from = end(f[0].as_u64().unwrap(), f[1].as_u64().unwrap() as u16);
        for t in n["to"].as_array().unwrap() {
            let t = t.as_array().unwrap();
            edges.insert((from.clone(), end(t[0].as_u64().unwrap(), t[1].as_u64().unwrap() as u16)));
        }
    }
    Expected { class, units, edges }
}

fn recovered_edges(r: &Reconstruction) -> BTreeSet<(End, End)> {
    let end = |ci: usize, pin: u16| {
        let c = &r.cells[ci];
        match c.category {
            Category::InputRead => End::In(pin),
            Category::OutputStore => End::Out(c.digout.unwrap_or(u16::MAX)),
            _ => End::Cell(pin),
        }
    };
    r.nets.iter().flat_map(|n| n.to.iter().map(move |&(c, p)| (end(n.from.0, n.from.1), end(c, p)))).collect()
}

/// Outcome of checking one oracle program.
enum Outcome {
    Wired,
    Twin,
    Failed(String),
}

fn check(dir: &Path) -> Outcome {
    let name = dir.strip_prefix(re_testdata::dir()).unwrap_or(dir).display().to_string();
    let prog = words(&dir.join("program_data.dat")).unwrap();
    let want = expected(&std::fs::read_to_string(dir.join("topology.json")).unwrap());
    let r = reconstruct(&prog);
    if r.matched_words != r.total_nonnop_words {
        return Outcome::Failed(format!(
            "{name}: {}/{} words explained",
            r.matched_words, r.total_nonnop_words
        ));
    }
    let found: Vec<_> = r
        .cells
        .iter()
        .filter(|c| !matches!(c.category, Category::InputRead | Category::OutputStore | Category::Unmatched))
        .collect();
    let [cell] = found.as_slice() else {
        let names: Vec<String> = found.iter().map(|c| c.name()).collect();
        return Outcome::Failed(format!("{name}: expected one cell, found {names:?}"));
    };
    if !cell.candidates.contains(&want.class) {
        return Outcome::Failed(format!("{name}: {} not among {:?}", want.class, cell.candidates));
    }
    // A structural twin's pins/units are its own; only the class itself can be checked further.
    if cell.candidates[0] != want.class {
        return Outcome::Twin;
    }
    if let Some(units) = want.units {
        if cell.repeat != units {
            return Outcome::Failed(format!("{name}: {} units, expected {units}", cell.repeat));
        }
    }
    let got = recovered_edges(&r);
    if got != want.edges {
        let missing: Vec<_> = want.edges.difference(&got).collect();
        let extra: Vec<_> = got.difference(&want.edges).collect();
        return Outcome::Failed(format!("{name}: wiring missing {missing:?} extra {extra:?}"));
    }
    Outcome::Wired
}

#[test]
#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
fn every_oracle_program_reconstructs_to_its_cell_and_wiring() {
    let dirs = oracle_dirs();
    assert!(dirs.len() > 250, "expected the oracle sets, found {}", dirs.len());
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let outcomes: Vec<Outcome> = std::thread::scope(|sc| {
        let parts: Vec<_> = dirs
            .chunks(dirs.len().div_ceil(threads))
            .map(|part| sc.spawn(move || part.iter().map(|d| check(d)).collect::<Vec<_>>()))
            .collect();
        parts.into_iter().flat_map(|p| p.join().unwrap()).collect()
    });
    let wired = outcomes.iter().filter(|o| matches!(o, Outcome::Wired)).count();
    let twins = outcomes.iter().filter(|o| matches!(o, Outcome::Twin)).count();
    let failures: Vec<&String> = outcomes
        .iter()
        .filter_map(|o| match o {
            Outcome::Failed(f) => Some(f),
            _ => None,
        })
        .collect();
    eprintln!(
        "{} oracle programs: {wired} with class, units and wiring verified, {twins} identified among \
         structural twins, {} failures",
        dirs.len(),
        failures.len()
    );
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.iter().map(|f| f.as_str()).collect::<Vec<_>>().join("\n")
    );
}

fn is_cell(c: &ReconCell) -> bool {
    !matches!(c.category, Category::InputRead | Category::OutputStore | Category::Unmatched)
}

/// The 2.1 reference factory program (adau-editor-re `testdata/program_data.dat`) comes back as
/// its known schematic:
/// In → 72 DC sources, two 2-way DP crossovers (LR24 family), an Adder of the two low bands → an
/// inverter, four DAC routes.
#[test]
#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
fn reference_2_1_reconstructs_to_its_schematic() {
    let prog = re_testdata::program_words("program_data.dat");
    let r = reconstruct(&prog);
    assert_eq!(r.matched_words, r.total_nonnop_words, "every word explained");

    let cells: Vec<&ReconCell> = r.cells.iter().filter(|c| is_cell(c)).collect();
    let dc = cells.iter().filter(|c| c.candidates[0] == "DCInpAlg").count();
    assert_eq!(dc, 72);
    let xo: Vec<&&ReconCell> = cells.iter().filter(|c| c.category == Category::Crossover).collect();
    assert_eq!(xo.len(), 2);
    for x in &xo {
        assert_eq!(x.candidates, ["CrossoverFilter2WayAlgDP"]);
        assert!(x.detail.as_deref().unwrap().starts_with("low[2, 2] high[2, 2]"), "{:?}", x.detail);
        assert_eq!(x.params.len(), 21, "LowInvert + 4 biquads");
    }
    let names: Vec<String> =
        cells.iter().filter(|c| c.category != Category::Crossover).map(|c| c.name()).collect();
    assert!(names.contains(&"AdderAlg ×2".to_string()), "{names:?}");
    assert!(cells.iter().any(|c| c.candidates[0] == "EQ1940Invert"), "{names:?}");

    // Wiring, by role: in.<channel>, xo1/xo2, adder, inv, out<digout>.
    let label = |ci: usize| -> String {
        let c = &r.cells[ci];
        match c.category {
            Category::InputRead => "in".into(),
            Category::OutputStore => format!("out{}", c.digout.unwrap()),
            Category::Crossover => format!("xo{}", 1 + xo.iter().position(|x| x.start == c.start).unwrap()),
            _ if c.candidates[0] == "AdderAlg" => "adder".into(),
            _ => "inv".into(),
        }
    };
    let got: BTreeSet<String> = r
        .nets
        .iter()
        .flat_map(|n| n.to.iter().map(move |&(c, p)| (n.from, c, p)))
        .map(|((fc, fp), c, p)| format!("{}.{fp}->{}.{p}", label(fc), label(c)))
        .collect();
    let want: BTreeSet<String> = [
        "in.5->xo1.1",
        "in.6->xo2.1",
        "xo1.2->adder.2",
        "xo2.2->adder.3",
        "xo1.3->out10.1",
        "xo2.3->out11.1",
        "adder.1->inv.1",
        "adder.1->out8.1",
        "inv.2->out9.1",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(got, want);
}

/// Deterministic xorshift for the round-trip property test.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// Cells the generator can place: plain classes, and growable `(class, min units, max units)`.
type Pool = (Vec<String>, Vec<(String, u16, u16)>);

fn cell_pool() -> Pool {
    let mut plain = vec![];
    let mut grown = vec![];
    for c in catalog::all() {
        let class = c.name;
        // GPIOmux{,_st}_Alg read inputs past the first through an undeclared index base, so
        // Analyze can't tell which of those inputs a source drives (true with or without fan-out);
        // SigmaStudio's toolbox has no cell for them either.
        if class.starts_with("CrossoverFilter")
            || class.starts_with("GPIOmux")
            || !support::cell_status(&class).is_ok()
        {
            continue;
        }
        match compile::repeat_bounds(&class).filter(|_| compile::supports_grow(&class)) {
            Some((lo, hi)) => grown.push((class, lo.max(1), hi.min(lo.max(1) + 5))),
            None => plain.push(class),
        }
    }
    (plain, grown)
}

fn random_crossover(rng: &mut Rng) -> (String, Crossover) {
    let ty = |rng: &mut Rng| CrossoverType::ALL[rng.below(CrossoverType::ALL.len())];
    let three = rng.below(2) == 0;
    let dp = rng.below(2) == 0;
    let mut x = if three {
        Crossover::three_way(ty(rng), 250.0, 3000.0, 48_000.0)
    } else {
        Crossover::two_way(ty(rng), 800.0, 48_000.0)
    };
    x.low = CrossoverEdge::new(ty(rng), 250.0);
    x.mid_low = CrossoverEdge::new(ty(rng), 250.0);
    x.mid_high = CrossoverEdge::new(ty(rng), 3000.0);
    x.high = CrossoverEdge::new(ty(rng), 3000.0);
    let class = format!("CrossoverFilter{}WayAlg{}", if three { 3 } else { 2 }, if dp { "DP" } else { "SP" });
    (class, x)
}

/// A random In → cells → Out schematic, and the class of each non-boundary cell in netlist order.
fn random_schematic(rng: &mut Rng, pool: &Pool) -> (Ic, Vec<String>) {
    let mut ic = Ic::new();
    let channels = 2 + rng.below(7) as u16;
    let input = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: channels });
    let mut producers: Vec<PinRef> = (1..=channels).map(|pin| PinRef { cell: input, pin }).collect();
    let mut cell_outs: Vec<PinRef> = vec![];
    let mut classes = vec![];
    for _ in 0..1 + rng.below(5) {
        let pick = rng.below(20);
        let (class, repeat, id) = if pick < 3 {
            let (class, x) = random_crossover(rng);
            let id = ic.add_crossover(&class, x);
            (class, 0, id)
        } else if pick < 5 {
            let bands = 1 + rng.below(6);
            let eq = vec![sigma100::filter::Biquad::IDENTITY; bands];
            let id = ic.add_multiband_eq(support::MULTIBAND_EQ_CLASS, eq);
            (support::MULTIBAND_EQ_CLASS.to_string(), 0, id)
        } else if pick < 9 {
            let (class, lo, hi) = pool.1[rng.below(pool.1.len())].clone();
            let n = lo + rng.below((hi - lo + 1) as usize) as u16;
            let params = vec![0.5; support::coeff_names(&class, n).len()];
            let id = ic.add_repeated(&class, params, n);
            (class, n, id)
        } else {
            let class = pool.0[rng.below(pool.0.len())].clone();
            let params = vec![0.5; catalog::params(&class).map_or(0, |p| p.len())];
            let id = ic.add(&class, params);
            (class, 0, id)
        };
        let (ins, outs) = if class.starts_with("CrossoverFilter") {
            (1, if class.contains("3Way") { 3 } else { 2 })
        } else if class == support::MULTIBAND_EQ_CLASS {
            (1, 1)
        } else {
            support::pin_counts(&class, repeat)
        };
        // Sources may fan out to several cells, delay-line inputs included (they then share one
        // delay line, as SigmaStudio compiles it). Not into two inputs of the SAME cell: SigmaStudio
        // keeps one slot for both, so in an index-addressed mux the second pin leaves no trace
        // (oracle-confirmed: adau-editor-re testdata/cells_fanout/FanInMuxBothData, FanInMultSquare).
        let mut fed: Vec<PinRef> = vec![];
        for k in 0..ins {
            let free: Vec<PinRef> = producers.iter().copied().filter(|p| !fed.contains(p)).collect();
            if free.is_empty() {
                break;
            }
            let from = free[rng.below(free.len())];
            fed.push(from);
            ic.connect(from, PinRef { cell: id, pin: support::schematic_pin(&class, repeat, true, k) });
        }
        for k in 0..outs {
            let p = PinRef { cell: id, pin: support::schematic_pin(&class, repeat, false, k) };
            producers.push(p);
            cell_outs.push(p);
        }
        classes.push(class);
    }
    for (d, &p) in cell_outs.iter().take(12).enumerate() {
        if rng.below(3) > 0 {
            let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: d as u16 });
            ic.connect(p, PinRef { cell: out, pin: 1 });
        }
    }
    (ic, classes)
}

/// Compiled random schematics reconstruct to the same cells (in order) and — wherever both ends
/// are identified as their own class rather than a structural twin — the same wiring.
#[test]
fn random_schematics_round_trip() {
    let pool = cell_pool();
    let mut rng = Rng(0x5eed_ada0_1701);
    let (mut programs, mut cells_checked, mut edges_checked) = (0, 0, 0);
    let mut failures = vec![];
    while programs < 60 {
        let (ic, classes) = random_schematic(&mut rng, &pool);
        let Ok(compiled) = compile::compile_ic(&ic) else { continue };
        programs += 1;
        let r = reconstruct(&compiled.program);
        let tag = format!("program {programs} {classes:?}");
        if r.matched_words != r.total_nonnop_words {
            failures.push(format!("{tag}: {}/{} words", r.matched_words, r.total_nonnop_words));
            continue;
        }
        let found: Vec<usize> = (0..r.cells.len()).filter(|&k| is_cell(&r.cells[k])).collect();
        if found.len() != classes.len() {
            let names: Vec<String> = found.iter().map(|&k| r.cells[k].name()).collect();
            failures.push(format!("{tag}: found {names:?}"));
            continue;
        }
        let mut trusted = vec![false; classes.len()];
        let mut bad = false;
        for (k, (&ci, class)) in found.iter().zip(&classes).enumerate() {
            let c = &r.cells[ci];
            if !c.candidates.contains(class) {
                failures.push(format!("{tag}: cell {k} {class} not among {:?}", c.candidates));
                bad = true;
            }
            trusted[k] = c.candidates[0] == *class;
            cells_checked += 1;
        }
        if bad {
            continue;
        }
        // Edges between boundaries and trusted cells, in both views.
        let ic_order: Vec<u32> = ic.cells.iter().filter(|c| c.boundary.is_none()).map(|c| c.id).collect();
        let end_ic = |cell: u32, pin: u16| -> Option<String> {
            let c = ic.cell(cell)?;
            match &c.boundary {
                Some(Boundary::In { .. }) => Some(format!("in.{pin}")),
                Some(Boundary::Out { digout }) => Some(format!("out{digout}")),
                None => {
                    let k = ic_order.iter().position(|&id| id == cell)?;
                    trusted[k].then(|| format!("c{k}.{pin}"))
                }
            }
        };
        let end_rc = |ci: usize, pin: u16| -> Option<String> {
            let c = &r.cells[ci];
            match c.category {
                Category::InputRead => Some(format!("in.{pin}")),
                Category::OutputStore => Some(format!("out{}", c.digout?)),
                _ => {
                    let k = found.iter().position(|&f| f == ci)?;
                    trusted[k].then(|| format!("c{k}.{pin}"))
                }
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
        if got != want {
            let missing: Vec<_> = want.difference(&got).collect();
            let extra: Vec<_> = got.difference(&want).collect();
            failures.push(format!("{tag}: wiring missing {missing:?} extra {extra:?}"));
            continue;
        }
        edges_checked += want.len();
    }
    eprintln!("round trip: {programs} programs, {cells_checked} cells, {edges_checked} edges verified");
    assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));
}
