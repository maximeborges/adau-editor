//! Seeded fuzz tests: no input reachable from the editor (schematics, parameter values, device
//! images) may panic the engine. Deterministic (fixed seeds) so failures reproduce; set
//! `ROBUSTNESS_ITERS` to run longer locally.

use sigma100::filter::{Biquad, Crossover, CrossoverEdge, CrossoverType, Ways};
use sigma100::hardware::HardwareConfig;
use sigma100::optimise::{self, CompilerMode};
use sigma100::schematic::{Boundary, Ic, PinRef};
use sigma100::{catalog, compile, download, params, reconstruct, recover, support};
use std::panic::{catch_unwind, AssertUnwindSafe};

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: u64) -> u64 {
        if n == 0 {
            0
        } else {
            self.next() % n
        }
    }
    fn chance(&mut self, pct: u64) -> bool {
        self.below(100) < pct
    }
    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len() as u64) as usize]
    }
    /// Mostly sane values, sometimes hostile ones.
    fn value(&mut self) -> f64 {
        match self.below(12) {
            0 => f64::NAN,
            1 => f64::INFINITY,
            2 => f64::NEG_INFINITY,
            3 => 1e300,
            4 => -1e300,
            5 => 0.0,
            6 => f64::MIN_POSITIVE,
            _ => (self.next() as i64 as f64) / i64::MAX as f64 * 20.0,
        }
    }
    fn freq(&mut self) -> f64 {
        match self.below(6) {
            0 => self.value(),
            1 => 0.0,
            2 => 1e9,
            _ => 20.0 + self.below(20_000) as f64,
        }
    }
}

fn iters(default: usize) -> usize {
    std::env::var("ROBUSTNESS_ITERS").ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

const TYPES: [CrossoverType; 10] = [
    CrossoverType::LinkwitzRiley12,
    CrossoverType::LinkwitzRiley24,
    CrossoverType::LinkwitzRiley36,
    CrossoverType::LinkwitzRiley48,
    CrossoverType::Butterworth12,
    CrossoverType::Butterworth18,
    CrossoverType::Butterworth24,
    CrossoverType::Bessel12,
    CrossoverType::Bessel18,
    CrossoverType::Bessel24,
];

fn edge(r: &mut Rng) -> CrossoverEdge {
    CrossoverEdge::new(*r.pick(&TYPES), r.freq())
}

fn random_crossover(r: &mut Rng) -> Crossover {
    Crossover {
        ways: if r.chance(50) { Ways::Two } else { Ways::Three },
        low: edge(r),
        low_gain_db: r.value(),
        low_invert: r.chance(50),
        mid_low: edge(r),
        mid_high: edge(r),
        mid_gain_db: r.value(),
        high: edge(r),
        high_gain_db: r.value(),
        high_invert: r.chance(50),
        fs: if r.chance(85) { 48_000.0 } else { r.value() },
    }
}

fn random_ic(r: &mut Rng, classes: &[String]) -> Ic {
    let mut ic = Ic::new();
    let ncells = 1 + r.below(8) as usize;
    for _ in 0..ncells {
        match r.below(10) {
            0 => {
                ic.add_boundary("ICSigma100In", Boundary::In { in_channels: r.below(14) as u16 });
            }
            1 => {
                ic.add_boundary("ICSigma100Out", Boundary::Out { digout: r.below(16) as u16 });
            }
            2 if r.chance(30) => {
                // The synthetic sources: a GPIO pin / aux-ADC channel, sometimes out of range.
                let class = *r.pick(&[compile::GPIO_INPUT_CLASS, compile::AUX_ADC_INPUT_CLASS]);
                let ch = if r.chance(80) { r.below(12) as f64 } else { r.value() };
                let id = ic.add(class, if r.chance(90) { vec![ch] } else { vec![] });
                hostile_extras(r, &mut ic.cells[id as usize]);
            }
            2 => {
                let class = *r.pick(&[
                    "CrossoverFilter2WayAlgSP",
                    "CrossoverFilter2WayAlgDP",
                    "CrossoverFilter3WayAlgSP",
                    "CrossoverFilter3WayAlgDP",
                ]);
                let x = random_crossover(r);
                ic.add_crossover(class, x);
            }
            3 => {
                let n = r.below(12) as usize;
                let bands = (0..n)
                    .map(|_| Biquad {
                        b0: r.value(),
                        b1: r.value(),
                        b2: r.value(),
                        a1: r.value(),
                        a2: r.value(),
                    })
                    .collect();
                ic.add_multiband_eq("MultiBandEQ", bands);
            }
            _ => {
                let class = r.pick(classes).clone();
                let want = catalog::params(&class).map_or(0, |p| p.len());
                let len = match r.below(4) {
                    0 => 0,
                    1 => want + r.below(5) as usize,
                    _ => want,
                };
                let ps = (0..len).map(|_| r.value()).collect();
                let repeat = match r.below(5) {
                    0 => r.below(40) as u16,
                    1 => u16::MAX,
                    _ => r.below(5) as u16,
                };
                let id = if r.chance(50) { ic.add_repeated(&class, ps, repeat) } else { ic.add(&class, ps) };
                hostile_extras(r, &mut ic.cells[id as usize]);
            }
        }
    }
    let nwires = r.below(14);
    for _ in 0..nwires {
        let cell =
            |r: &mut Rng| if r.chance(90) { r.below(ncells as u64) as u32 } else { r.below(1000) as u32 };
        let pin = |r: &mut Rng| if r.chance(90) { r.below(10) as u16 } else { r.next() as u16 };
        let from = PinRef { cell: cell(r), pin: pin(r) };
        let to = PinRef { cell: cell(r), pin: pin(r) };
        ic.connect(from, to);
    }
    ic
}

/// Sometimes give a cell a hostile delay length, reserved tables or a readback tap.
fn hostile_extras(r: &mut Rng, c: &mut sigma100::schematic::CellInstance) {
    if r.chance(15) {
        c.max_delay = Some(*r.pick(&[0, 1, 2048, 2049, 65_535, 65_536, 70_000, u32::MAX]));
    }
    if r.chance(10) {
        let n = r.below(4) as usize;
        c.tables = (0..n).map(|_| (0..r.below(80)).map(|_| r.value()).collect()).collect();
    }
    c.tap = r.chance(10);
}

/// Compile in both modes; whatever compiles must be a sound program.
fn compile_both(ic: &Ic) {
    if let Ok(prog) = compile::compile_ic(ic) {
        exercise_program(&prog);
    }
    if let Ok((prog, _)) = optimise::compile(ic, CompilerMode::Optimised) {
        exercise_program(&prog);
    }
}

fn exercise_program(prog: &compile::CompiledProgram) {
    assert_eq!(prog.program.len(), 1024, "program size");
    assert!(prog.data_used <= 2048, "data RAM overflow went unreported: {}", prog.data_used);
    let _ = prog.program_data_dat();
    let _ = prog.spi_map_dat();
    let _ = prog.program_words_5b();
    let _ = prog.param_words();
    for len in [0usize, 1, 1024] {
        let _ = prog.param_ram_words(len);
        let img = prog.boot_image(len);
        download::decode_blocks(&img).expect("our own boot image must decode");
        let img = prog.boot_image_with(len, &HardwareConfig::default());
        download::decode_blocks(&img).expect("our own boot image must decode");
    }
    let _ = prog.param_diff(prog);
    let _ = prog.readback_addrs();
    let _ = reconstruct::describe(&reconstruct::reconstruct(&prog.program));
}

#[test]
fn random_schematics_never_panic() {
    let classes: Vec<String> = catalog::all().map(|c| c.name).collect();
    let mut panics = vec![];
    // ROBUSTNESS_SEED=<n> replays one seed (with the normal panic output) to debug a failure.
    let seeds: Vec<u64> = match std::env::var("ROBUSTNESS_SEED").ok().and_then(|s| s.parse().ok()) {
        Some(s) => vec![s],
        None => (0..iters(300) as u64).collect(),
    };
    for seed in seeds {
        let mut r = Rng::new(seed + 1);
        let ic = random_ic(&mut r, &classes);
        let outcome = catch_unwind(AssertUnwindSafe(|| compile_both(&ic)));
        if let Err(p) = outcome {
            let msg = p
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default();
            panics.push(format!("seed {seed}: {msg}"));
        }
    }
    assert!(panics.is_empty(), "{} panics:\n{}", panics.len(), panics.join("\n"));
}

/// Correctly wired chains of random working cells (random growth, hostile params): these reach
/// allocation, net linking and assembly rather than failing early on bad wiring.
#[test]
fn well_formed_chains_never_panic() {
    let classes: Vec<String> =
        catalog::all().map(|c| c.name).filter(|n| support::cell_status(n).is_ok()).collect();
    let (mut ok, mut panics) = (0usize, vec![]);
    let n = iters(250);
    for seed in 0..n as u64 {
        let mut r = Rng::new(seed + 10_000);
        let mut ic = Ic::new();
        let input = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 8 });
        // Source of the next cell's inputs: (cell id, engine output pin).
        let mut sources: Vec<(u32, u16)> = (1..=8).map(|p| (input, p)).collect();
        for _ in 0..1 + r.below(5) {
            let class = r.pick(&classes).clone();
            let repeat = if r.chance(70) { support::initial_repeat(&class) } else { r.below(10) as u16 };
            let want = catalog::params(&class).map_or(0, |p| p.len()) * repeat.max(1) as usize;
            let ps = (0..want).map(|_| if r.chance(80) { 0.5 } else { r.value() }).collect();
            let id = ic.add_repeated(&class, ps, repeat);
            let (ins, outs) = support::pin_counts(&class, repeat);
            for i in 0..ins {
                let (c, p) = *r.pick(&sources);
                let to = support::schematic_pin(&class, repeat, true, i);
                ic.connect(PinRef { cell: c, pin: p }, PinRef { cell: id, pin: to });
            }
            let new: Vec<(u32, u16)> =
                (0..outs).map(|o| (id, support::schematic_pin(&class, repeat, false, o))).collect();
            if !new.is_empty() {
                sources = new;
            }
        }
        for (k, &(c, p)) in sources.iter().take(4).enumerate() {
            let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 + k as u16 });
            ic.connect(PinRef { cell: c, pin: p }, PinRef { cell: out, pin: 1 });
        }
        match catch_unwind(AssertUnwindSafe(|| {
            let ok = compile::compile_ic(&ic).map(|p| exercise_program(&p));
            if let Ok((p, _)) = optimise::compile(&ic, CompilerMode::Optimised) {
                exercise_program(&p);
            }
            ok
        })) {
            Ok(Ok(())) => ok += 1,
            Ok(Err(_)) => {}
            Err(_) => panics.push(format!("seed {seed}")),
        }
    }
    assert!(panics.is_empty(), "{} panics: {}", panics.len(), panics.join(", "));
    assert!(ok * 2 > n, "only {ok}/{n} well-formed chains compiled — generator is not reaching deep paths");
}

/// Every catalog cell, unwired and fully wired-to-nothing, at every repeat in a range, with hostile
/// params: compile must report errors, not panic.
#[test]
fn every_cell_with_hostile_params_never_panics() {
    let mut r = Rng::new(0xC0FFEE);
    let mut panics = vec![];
    for c in catalog::all() {
        for repeat in [0u16, 1, 2, 7, 64] {
            let want = catalog::params(&c.name).map_or(0, |p| p.len());
            let ps: Vec<f64> = (0..want * repeat.max(1) as usize).map(|_| r.value()).collect();
            let mut ic = Ic::new();
            ic.add_repeated(&c.name, ps, repeat);
            if catch_unwind(AssertUnwindSafe(|| {
                if let Ok(p) = compile::compile_ic(&ic) {
                    exercise_program(&p)
                }
            }))
            .is_err()
            {
                panics.push(format!("{} repeat {repeat}", c.name));
            }
        }
    }
    assert!(panics.is_empty(), "{} panics:\n{}", panics.len(), panics.join("\n"));
}

#[test]
fn device_images_never_panic() {
    let mut r = Rng::new(7);
    for _ in 0..iters(2000) {
        let len = r.below(600) as usize;
        let bytes: Vec<u8> = (0..len).map(|_| r.next() as u8).collect();
        let _ = download::decode_blocks(&bytes);
        let m = r.below(300) as usize;
        let observed: Vec<recover::Param> =
            (0..m).map(|_| recover::Param { addr: r.next() as u16, value: r.value() }).collect();
        let _ = recover::describe(&recover::recover(&observed));
        let _ = recover::aux_adc_probe_program(r.next() as u16);
    }
    // USB payload framing (pure; the live-tuning and EEPROM paths feed it).
    for _ in 0..iters(2000) {
        let cfg = sigma100::usbi::UsbiConfig {
            include_i2c_addr: r.chance(50),
            eeprom_addr_bytes: r.below(8) as u8,
            ..Default::default()
        };
        let data: Vec<u8> = (0..r.below(300)).map(|_| r.next() as u8).collect();
        let _ = sigma100::usbi::build_write_payload(&cfg, r.next() as u8, r.next() as u16, &data);
        let _ = sigma100::usbi::build_eeprom_payload(&cfg, r.next() as u8, r.next() as u32, &data);
        let words: Vec<(u16, [u8; 4])> =
            (0..r.below(200)).map(|_| (r.next() as u16, (r.next() as u32).to_be_bytes())).collect();
        let _ = sigma100::usbi::coalesce_param_bursts(&words);
    }
    // Template matching is the expensive part; fewer, larger programs.
    for _ in 0..iters(2000) / 20 {
        let n = r.below(1100) as usize;
        let program: Vec<u64> =
            (0..n).map(|_| if r.chance(50) { r.next() & 0xFF_FFFF_FFFF } else { r.next() }).collect();
        let rec = reconstruct::reconstruct(&program);
        let _ = reconstruct::describe(&rec);
        let _ = reconstruct::disassemble(&program);
    }
}

/// Regression (fuzz seed 5291): a repeater at `u16::MAX` units overflowed the pin-count arithmetic
/// in the error path and took ~90 s to fail. It must be rejected promptly with an error.
#[test]
fn absurd_repeat_count_is_a_prompt_error() {
    for class in ["AdderAlg", "MuteNoSlewAlg", "MultiCtrlSplitter", "StereoMixerAlg"] {
        let mut ic = Ic::new();
        let id = ic.add_repeated(class, vec![], u16::MAX);
        ic.connect(PinRef { cell: id, pin: 60_000 }, PinRef { cell: id, pin: 1 });
        let t = std::time::Instant::now();
        let r = catch_unwind(AssertUnwindSafe(|| compile::compile_ic(&ic)));
        assert!(matches!(r, Ok(Err(_))), "{class}: expected an error, not a panic or success");
        assert!(t.elapsed().as_secs() < 5, "{class}: took {:?}", t.elapsed());
    }
}

#[test]
fn parameter_formulas_never_panic() {
    let mut r = Rng::new(42);
    for c in catalog::all() {
        for _ in 0..4 {
            let ctx = params::Ctx::new(if r.chance(80) { 48_000.0 } else { r.value() }, r.below(9) as u16);
            let n = params::controls(&c.name).len() + r.below(3) as usize;
            let values: Vec<f64> = (0..n).map(|_| r.value()).collect();
            let plen = r.below(80) as usize;
            let mut ps: Vec<f64> = (0..plen).map(|_| r.value()).collect();
            let _ = params::apply(&c.name, &values, ctx, &mut ps);
            let _ = params::seed_params(&c.name, &values, ctx, &mut ps);
            let _ = params::infer_values(&c.name, &ps, ctx);
            let _ = params::default_values(&c.name);
            let _ = params::param_roles(&c.name);
        }
    }
}

#[test]
fn out_of_range_output_channel_is_an_error_not_a_panic() {
    use sigma100::schematic::{Boundary, Ic, PinRef};
    let mut ic = Ic::new();
    let inp = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 1 });
    let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: u16::MAX });
    ic.connect(PinRef { cell: inp, pin: 1 }, PinRef { cell: out, pin: 1 });
    let err = sigma100::compile::compile_ic(&ic).unwrap_err();
    assert!(err.contains("digout"), "{err}");
}

/// Regression: delay-line reservations were added up in `u16` — a delay length of 65.5k samples
/// (or several large ones) panicked in debug builds and wrapped in release into a program with
/// aliased data RAM that compiled `Ok`. Now it is the ordinary data-RAM overflow error.
#[test]
fn huge_delay_lines_are_a_data_ram_error() {
    for (units, max_delay) in [(1u16, 70_000u32), (1, u32::MAX), (4, 20_000), (8, u32::MAX), (2, 2048)] {
        let mut ic = Ic::new();
        let input = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
        let class = "MultCtrlDelGrowAlg";
        let d = ic.add_repeated(class, vec![], units);
        ic.cells[d as usize].max_delay = Some(max_delay);
        let to = support::schematic_pin(class, units, true, 0);
        ic.connect(PinRef { cell: input, pin: 1 }, PinRef { cell: d, pin: to });
        let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
        let from = support::schematic_pin(class, units, false, 0);
        ic.connect(PinRef { cell: d, pin: from }, PinRef { cell: out, pin: 1 });
        for mode in [CompilerMode::Compatible, CompilerMode::Optimised] {
            let r = catch_unwind(AssertUnwindSafe(|| optimise::compile(&ic, mode).map(|_| ())));
            let e = match r {
                Ok(Err(e)) => e,
                other => panic!("{units}x{max_delay} {mode:?}: expected an error, got {other:?}"),
            };
            assert!(e.contains("words of data RAM"), "{e}");
        }
    }
}

/// Parameter RAM is 1024 words: a multi-band EQ needing more is an error, not a wrapped address.
#[test]
fn parameter_ram_overflow_is_an_error() {
    let mut ic = Ic::new();
    ic.add_multiband_eq("MultiBandEQ", vec![Biquad::IDENTITY; 210]);
    let e = compile::compile_ic(&ic).unwrap_err();
    assert!(e.contains("parameter RAM"), "{e}");
}
