//! Every SigmaStudio crossover family, chosen independently per band edge, compiled end-to-end in
//! 2-way and 3-way crossovers (single and double precision). The coefficients that land in param
//! RAM are checked against SigmaStudio's own `GetCoeffs`, executed from the real assembly
//! (adau-editor-re `testdata/crossover_getcoeffs.txt`).

use sigma100::asm::PROGRAM_SIZE;
use sigma100::compile::compile_ic;
use sigma100::filter::{Crossover, CrossoverEdge, CrossoverType, Ways};
use sigma100::fixed::Q5_23;
use sigma100::schematic::{Boundary, Ic, PinRef};
use std::collections::HashMap;

#[path = "common/re_testdata.rs"]
mod re_testdata;

/// `(type index incl. +10 for high-pass, freq, gain, fs)` as written in the reference file.
type Key = (u8, &'static str, &'static str, &'static str);

/// Transfer-function sections `[b0, b1, b2, a1, a2]` per reference point.
fn oracle() -> HashMap<Key, Vec<[f64; 5]>> {
    let mut m: HashMap<Key, Vec<[f64; 5]>> = HashMap::new();
    // Leaked once per test: the keys borrow from it.
    let reference: &'static str =
        Box::leak(re_testdata::read_string("crossover_getcoeffs.txt").into_boxed_str());
    for line in reference.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()) {
        let t: Vec<&'static str> = line.split_whitespace().collect();
        let c: Vec<f64> = t[5..10]
            .iter()
            .map(|kv| f64::from_bits(u64::from_str_radix(kv.split_once('=').unwrap().1, 16).unwrap()))
            .collect();
        m.entry((t[0].parse().unwrap(), t[1], t[2], t[3])).or_default().push([c[0], c[1], c[2], c[3], c[4]]);
    }
    m
}

/// One band edge taken from a reference point.
struct Edge {
    ty: CrossoverType,
    freq: &'static str,
    gain: &'static str,
}

impl Edge {
    fn new(ty: usize, freq: &'static str, gain: &'static str) -> Edge {
        Edge { ty: CrossoverType::ALL[ty % 10], freq, gain }
    }
    fn edge(&self) -> CrossoverEdge {
        CrossoverEdge::new(self.ty, self.freq.parse().unwrap())
    }
    fn gain_db(&self) -> f64 {
        self.gain.parse().unwrap()
    }
    fn sections(&self, oracle: &HashMap<Key, Vec<[f64; 5]>>, high_pass: bool) -> Vec<[f64; 5]> {
        let ty = self.ty.index() + if high_pass { 10 } else { 0 };
        oracle[&(ty, self.freq, self.gain, "48000")].clone()
    }
}

/// Param-RAM values for a section list, in the crossover's `[B0, B1, A1 (, B2, A2)]` order.
fn adau(sections: &[[f64; 5]]) -> Vec<f64> {
    let mut v = Vec::new();
    for [b0, b1, b2, a1, a2] in sections.iter().copied() {
        v.extend([b0, b1, -a1]);
        if !(b2 == 0.0 && a2 == 0.0) {
            v.extend([b2, -a2]);
        }
    }
    v
}

/// Compile `In -> crossover -> one DAC per band` and check program shape + param RAM contents.
fn compile_and_check(cell: &str, x: Crossover, want: &[f64], what: &str) {
    let mut ic = Ic::new();
    let input = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 1 });
    let xo = ic.add_crossover(cell, x);
    ic.connect(PinRef { cell: input, pin: 1 }, PinRef { cell: xo, pin: 1 });
    for band in 0..x.band_count() as u16 {
        let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 + band });
        ic.connect(PinRef { cell: xo, pin: 2 + band }, PinRef { cell: out, pin: 1 });
    }
    let c = compile_ic(&ic).unwrap_or_else(|e| panic!("{what}: {e}"));
    assert_eq!(c.program.len(), PROGRAM_SIZE, "{what}: program size");

    let layout = x.coeff_layout(None);
    assert_eq!(c.spi_map.len(), layout.len(), "{what}: spi_map length");
    assert_eq!(layout.len(), want.len(), "{what}: layout length");
    for (i, ((name, addr), (base, _))) in c.spi_map.iter().zip(&layout).enumerate() {
        assert_eq!(*addr, i as u16, "{what}: coeff {i} address");
        assert!(name.contains(base.as_str()), "{what}: spi_map {name:?} vs layout {base:?}");
    }
    assert_eq!(c.params.len(), want.len(), "{what}: param count");
    for (i, w) in want.iter().enumerate() {
        assert_eq!(c.params[i], (i as u16, Q5_23::from_f64(*w)), "{what}: param {i} ({w})");
    }
}

#[test]
#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
fn every_type_per_band_two_way() {
    let oracle = oracle();
    for a in 0..10 {
        let low = Edge::new(a, "1000", "-3.5");
        let high = Edge::new(a + 5, "2500.5", "6");
        let x = Crossover {
            ways: Ways::Two,
            low: low.edge(),
            low_gain_db: low.gain_db(),
            low_invert: a % 2 == 0,
            high: high.edge(),
            high_gain_db: high.gain_db(),
            ..Crossover::two_way(CrossoverType::default(), 1000.0, 48_000.0)
        };
        let mut want = vec![if x.low_invert { -1.0 } else { 1.0 }];
        want.extend(adau(&low.sections(&oracle, false)));
        want.extend(adau(&high.sections(&oracle, true)));
        for cell in ["CrossoverFilter2WayAlgSP", "CrossoverFilter2WayAlgDP"] {
            let what = format!("{cell} low={:?} high={:?}", low.ty, high.ty);
            compile_and_check(cell, x, &want, &what);
        }
    }
}

#[test]
#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
fn every_type_per_band_three_way() {
    let oracle = oracle();
    for a in 0..10 {
        let low = Edge::new(a, "150", "-3.5");
        let mid_low = Edge::new(a + 3, "150", "6");
        // SigmaStudio designs the mid band's low-pass edge at 0 dB.
        let mid_high = Edge::new(a + 7, "2500.5", "0");
        let high = Edge::new(a + 5, "2500.5", "-3.5");
        let x = Crossover {
            ways: Ways::Three,
            low: low.edge(),
            low_gain_db: low.gain_db(),
            low_invert: a % 2 == 1,
            mid_low: mid_low.edge(),
            mid_high: mid_high.edge(),
            mid_gain_db: mid_low.gain_db(),
            high: high.edge(),
            high_gain_db: high.gain_db(),
            high_invert: a % 3 == 0,
            fs: 48_000.0,
        };
        let sign = |inv: bool| if inv { -1.0 } else { 1.0 };
        let mut want = vec![sign(x.low_invert), sign(x.high_invert)];
        want.extend(adau(&low.sections(&oracle, false)));
        want.extend(adau(&mid_low.sections(&oracle, true)));
        want.extend(adau(&mid_high.sections(&oracle, false)));
        want.extend(adau(&high.sections(&oracle, true)));
        for cell in ["CrossoverFilter3WayAlgSP", "CrossoverFilter3WayAlgDP"] {
            let what =
                format!("{cell} low={:?} mid={:?}/{:?} high={:?}", low.ty, mid_low.ty, mid_high.ty, high.ty);
            compile_and_check(cell, x, &want, &what);
        }
    }
}

#[test]
fn every_type_uniform_three_way_compiles() {
    // The deepest case per type: every edge of the same family, so a 3-way LR48 has 16 sections.
    for ty in CrossoverType::ALL {
        let x = Crossover::three_way(ty, 300.0, 3000.0, 48_000.0);
        let n: usize = x.bands().iter().map(Vec::len).sum();
        assert_eq!(n, 4 * ty.num_sections(), "{ty:?}: section count");
        let want: Vec<f64> = x.coeff_layout(None).into_iter().map(|(_, v)| v).collect();
        for cell in ["CrossoverFilter3WayAlgSP", "CrossoverFilter3WayAlgDP"] {
            compile_and_check(cell, x, &want, &format!("{cell} {ty:?}"));
        }
    }
}
