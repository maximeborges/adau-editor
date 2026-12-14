//! Switch / Case outputs and multiplexer nodes in Optimised mode (milestone N11): instead of
//! SigmaStudio's index muxes and the selector's generated cell chains, ONE `Native.Mixer` with a
//! Select output whose channels are the switch's outputs (or the multiplexer's L / R), driven by a
//! native selector source:
//!
//! | selector | Compatible (SigmaStudio cells)                         | Optimised (native)                    |
//! |----------|--------------------------------------------------------|---------------------------------------|
//! | panel    | a Mux Switch per output, or a DC source → index muxes  | the mixer's own `select` word         |
//! | pin      | index muxes on the pin                                 | the mixer's control pin               |
//! | GPIO     | `GPIOInput` → `BufferAlg` → `AdderAlg` → lookup → muxes | `Native.GpioIn` case map → control pin |
//! | pot      | `AuxADCInput` → per zone Sub / Max / Buffer → lookup → muxes | `Native.AuxAdc` zones → control pin |
//!
//! The mixer's Select runs one index load (instant) or one crossfade control (clickless) for every
//! channel, where SigmaStudio's cells run one per output: a switch with K outputs is one mixer of
//! K channels (chunks of [`mixer::MAX_CHANNELS`]). The selection is the case index either way (a
//! 28.0 integer, 0 = the first case), so the panel's case stays one parameter word (Live
//! switches it with a safeload) and the GPIO / pot tables stay parameters within their form. Every
//! block is class A against the cells Compatible mode emits (`native_switch_sounds_like_compatible`
//! below), so a design sounds the same in both modes.
//!
//! The native source's output is the case played, a readback tap like the Compatible lookup's.

use super::*;
use sigma100::native::{mixer, AuxAdc, GpioIn, Mixer, NativeBlock};

/// The clickless Select's slew rate matching SigmaStudio's Mux Switch cells and the slewed index
/// mux's default "SW Slew Rate".
pub(crate) const SLEW: u8 = 12;

impl App {
    /// Whether multiplexers and Switch / Case outputs compile to native blocks in `mode`.
    pub(crate) fn native_selects(mode: CompilerMode) -> bool {
        mode == CompilerMode::Optimised
    }
}

impl Selector {
    /// The native block producing the case index (GPIO pins, a pot); none for the panel (the
    /// mixer's own word) and a pin (the wire).
    pub(crate) fn native_source(&self) -> Option<NativeBlock> {
        match self.mode {
            SelectorMode::Hardware => {
                Some(NativeBlock::GpioIn(GpioIn::case_map(self.hw.pins.clone(), self.hw.map.clone())))
            }
            SelectorMode::Pot => {
                Some(NativeBlock::AuxAdc(AuxAdc::zones(self.pot.channel, self.pot.map.clone())))
            }
            SelectorMode::Panel | SelectorMode::Pin => None,
        }
    }
}

/// The channel counts of the mixers carrying `channels` selected channels.
fn chunks(channels: usize) -> Vec<usize> {
    let max = mixer::MAX_CHANNELS as usize;
    (0..channels.div_ceil(max)).map(|k| (channels - k * max).min(max)).collect()
}

/// Engine cells [`add_native_select`] adds: the selector's source (GPIO / pot) and one mixer per
/// [`mixer::MAX_CHANNELS`] channels; nothing without channels.
pub(crate) fn native_select_cells(sel: &Selector, channels: usize) -> usize {
    if channels == 0 {
        return 0;
    }
    sel.native_source().is_some() as usize + chunks(channels).len()
}

/// A native selection as built: its mixers and where its pins are.
#[derive(Clone, Debug)]
pub(crate) struct NativeSelect {
    mixers: Vec<u32>,
    /// Whether the mixers have a control (Select) pin, their pin 1.
    control: bool,
    inputs: usize,
    channels: usize,
}

impl NativeSelect {
    fn chunk(&self, ch: usize) -> (u32, usize, usize) {
        let max = mixer::MAX_CHANNELS as usize;
        let k = ch / max;
        let n = (self.channels - k * max).min(max);
        (self.mixers[k], n, ch % max)
    }

    /// Channel `ch` of input (case) `input`.
    pub(crate) fn input(&self, input: usize, ch: usize) -> Option<PinRef> {
        if ch >= self.channels || input >= self.inputs {
            return None;
        }
        let (cell, n, c) = self.chunk(ch);
        Some(PinRef { cell, pin: (self.control as usize + input * n + c + 1) as u16 })
    }

    /// Output channel `ch`.
    pub(crate) fn output(&self, ch: usize) -> Option<PinRef> {
        if ch >= self.channels {
            return None;
        }
        let (cell, n, c) = self.chunk(ch);
        Some(PinRef { cell, pin: (self.control as usize + self.inputs * n + c + 1) as u16 })
    }

    /// The control pins (one per mixer), when the selection comes from a pin.
    pub(crate) fn control(&self) -> Vec<PinRef> {
        if !self.control {
            return Vec::new();
        }
        self.mixers.iter().map(|&cell| PinRef { cell, pin: 1 }).collect()
    }
}

/// Add the native selection of one of `inputs` inputs (cases), `channels` wide, by `sel`: the
/// selector's source (marked as a readback tap: its output is the case played), then the
/// mixer(s), the source driving their control pins. `slew` is the clickless Select's rate.
pub(crate) fn add_native_select(
    ic: &mut Ic,
    sel: &Selector,
    channels: usize,
    inputs: usize,
    clickless: bool,
    slew: u8,
) -> NativeSelect {
    let empty = NativeSelect { mixers: Vec::new(), control: false, inputs, channels: 0 };
    if channels == 0 {
        return empty;
    }
    let source = sel.native_source().map(|b| {
        let cell = ic.add_native(b);
        ic.cells[cell as usize].tap = true;
        PinRef { cell, pin: 1 }
    });
    let panel = sel.mode == SelectorMode::Panel;
    let mut control = false;
    let mixers = chunks(channels)
        .into_iter()
        .map(|n| {
            let mut m = Mixer::select(n as u16, inputs as u16, clickless);
            let o = m.out_mut(0);
            o.pin = !panel;
            o.select = if panel { sel.active } else { 0 };
            o.slew = slew;
            control = m.has_control_pin(0);
            ic.add_native(NativeBlock::Mixer(m))
        })
        .collect::<Vec<_>>();
    let s = NativeSelect { mixers, control, inputs, channels };
    if let Some(from) = source {
        for to in s.control() {
            ic.connect(from, to);
        }
    }
    s
}

/// The slew rate of a clickless multiplexer node: SigmaStudio's default, or a slewed index mux's
/// own "SW Slew Rate" (its step word `2^-rate`); `None` when its words aren't one the Select
/// takes (it then stays the SigmaStudio cell).
pub(crate) fn mux_slew(node: &Node) -> Option<u8> {
    if node.index_mux() != Some("DCinputmuxAlgSlew") {
        return Some(SLEW);
    }
    let step = *node.params.first()?;
    let rate = -step.log2();
    let r = rate.round();
    let (lo, hi) = mixer::SELECT_SLEW;
    ((rate - r).abs() < 1e-9 && (lo as f64..=hi as f64).contains(&r)).then_some(r as u8)
}

impl Node {
    /// How a multiplexer node compiles in Optimised mode: (channels, inputs, clickless, slew), or
    /// `None` when it isn't one or keeps its SigmaStudio cell.
    pub(crate) fn native_mux(&self) -> Option<(usize, usize, bool, u8)> {
        let class = self.index_mux()?;
        let inputs = self.mux_cases();
        let slew = mux_slew(self)?;
        let clickless = is_clickless_mux(class);
        // A clickless Mux on the panel is one Mux Switch cell (mono or stereo): the same code as
        // the Select, two parameter words fewer (its step words are built in).
        if clickless && self.mux_mode() == SelectorMode::Panel {
            return None;
        }
        (inputs >= 1).then_some((mux_width(class), inputs, clickless, slew))
    }

    /// The selector a multiplexer node's native selection follows (its own, else its class's).
    pub(crate) fn mux_selector(&self) -> Selector {
        self.selector.clone().unwrap_or_else(|| Selector { mode: self.mux_mode(), ..Default::default() })
    }
}

impl SwitchDesign {
    /// Whether the switch compiles to a native selection in Optimised mode: always, but for a
    /// clickless one-output switch on the panel, whose Mux Switch cell runs the same code with two
    /// parameter words fewer.
    pub(crate) fn native(&self, outs: usize) -> bool {
        !(self.slewed && self.panel() && outs == 1)
    }

    /// Engine cells of the switch in Optimised mode (see [`native_select_cells`]).
    pub(crate) fn native_cell_count(&self, outs: usize) -> usize {
        if self.native(outs) {
            native_select_cells(&self.selector, outs)
        } else {
            self.cell_count(outs)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use sigma100::optimise::{compile_with, Options};

    fn test_app(tag: &str) -> (App, std::path::PathBuf) {
        let cfg = std::env::temp_dir().join(format!("adau-editor-test-swn-{tag}-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &cfg);
        (App::new(), cfg)
    }

    fn add(app: &mut App, kind: Kind, x: f32) -> usize {
        app.add_node_at(kind, Pos2::new(x, 0.0));
        app.nodes.len() - 1
    }

    fn wire(app: &mut App, from: PinAddr, to: PinAddr) {
        app.wires.push(Wire { from, to, elbow: true, bend: None, route: Vec::new() });
    }

    fn port(app: &App, s: usize, input: bool, slot: u16, c: u16) -> usize {
        let sid = app.nodes[s].id;
        app.nodes
            .iter()
            .position(|n| {
                n.parent == Some(sid)
                    && n.case == c
                    && match n.kind {
                        Kind::PortIn { slot: k } => input && k == slot,
                        Kind::PortOut { slot: k } => !input && k == slot,
                        _ => false,
                    }
            })
            .expect("port")
    }

    /// The selector kinds measured.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub(crate) enum Sel {
        Panel,
        Pin,
        Gpio,
        Pot,
    }

    fn selector(sel: Sel, cases: usize) -> Selector {
        let mut s = match sel {
            Sel::Panel => Selector { active: 1, ..Default::default() },
            Sel::Pin => Selector::pin(),
            Sel::Gpio => {
                let bits = (usize::BITS - (cases - 1).leading_zeros()).max(1) as usize;
                let mut s = Selector { mode: SelectorMode::Hardware, ..Default::default() };
                s.hw.pins = [2u8, 3, 6][..bits].to_vec();
                s
            }
            Sel::Pot => Selector { mode: SelectorMode::Pot, ..Default::default() },
        };
        s.sanitize(cases);
        s
    }

    /// In → Switch (`cases` cases, `outs` outputs; case c: per output a gain of its own) → DACs.
    /// A Pin selector is fed by a DC source holding case 1.
    pub(crate) fn switch_design(
        app: &mut App,
        cases: usize,
        outs: usize,
        sel: Sel,
        clickless: bool,
    ) -> usize {
        let inp = add(app, Kind::In { mode: InMode::I2s }, 0.0);
        let dc = (sel == Sel::Pin).then(|| {
            let dc = add(app, Kind::Cell("DCInpAlg".into()), -200.0);
            app.nodes[dc].params = vec![selector::LSB];
            dc
        });
        let s = add(app, Kind::Group, 400.0);
        let mut d = SwitchDesign::new();
        d.cases.resize(cases, String::new());
        d.selector = selector(sel, cases);
        d.slewed = clickless;
        d.sanitize();
        app.nodes[s].switch = Some(d);
        app.enter_group(s);
        for k in 0..outs as u16 {
            add(app, Kind::PortIn { slot: k }, 0.0);
            add(app, Kind::PortOut { slot: k }, 600.0);
        }
        app.refresh_groups();
        for c in 0..cases as u16 {
            app.show_case(c as usize);
            for k in 0..outs as u16 {
                let g = add(app, Kind::Cell("Gain1940AlgNS".into()), 300.0);
                app.nodes[g].params = vec![0.5 + 0.1 * c as f64];
                wire(app, (port(app, s, true, k, c), 0), (g, 0));
                wire(app, (g, 0), (port(app, s, false, k, c), 0));
            }
        }
        app.leave_group(1);
        let off = app.nodes[s].switch.as_ref().unwrap().in_offset();
        if let Some(dc) = dc {
            wire(app, (dc, 0), (s, 0));
        }
        for k in 0..outs {
            wire(app, (inp, k % 8), (s, k + off));
            let out = add(app, Kind::Out { digout: k as u16 }, 800.0);
            wire(app, (s, k), (out, 0));
        }
        app.refresh_groups();
        s
    }

    /// In → multiplexer node (`class`, `inputs` inputs) → DACs.
    pub(crate) fn mux_design(app: &mut App, class: &str, inputs: usize, sel: Sel) -> usize {
        let inp = add(app, Kind::In { mode: InMode::I2s }, 0.0);
        let dc = (sel == Sel::Pin).then(|| {
            let dc = add(app, Kind::Cell("DCInpAlg".into()), -200.0);
            app.nodes[dc].params = vec![selector::LSB];
            dc
        });
        let mux = add(app, Kind::Cell(class.into()), 200.0);
        app.apply_repeat(mux, mux_repeat_for(class, inputs));
        app.set_mux_selector(mux, selector(sel, inputs));
        let shown = app.nodes[mux].select_shown();
        if let Some(dc) = dc {
            wire(app, (dc, 0), (mux, 0));
        }
        let width = mux_width(class);
        for p in 0..inputs * width {
            wire(app, (inp, p % 8), (mux, p + shown));
        }
        for ch in 0..width {
            let out = add(app, Kind::Out { digout: ch as u16 }, 400.0);
            wire(app, (mux, ch), (out, 0));
        }
        mux
    }

    /// Both modes' programs: Compatible (SigmaStudio cells) and Optimised (native selections).
    fn both(app: &App) -> [compile::CompiledProgram; 2] {
        [CompilerMode::Compatible, CompilerMode::Optimised]
            .map(|m| compile_with(&app.build_ic_in(m), m, Options::default()).unwrap().0)
    }

    /// Run `app`'s design in both modes for `segments` × `len` samples of noise, calling `edit`
    /// before each segment (a Live edit: both programs must keep their layout, the changed
    /// parameter words are written to the running simulators); GPIO pin k toggles every
    /// 37·(k+1) samples, the aux ADCs ramp. Every output word of every sample must match.
    fn same_sound(app: &mut App, what: &str, segments: usize, edit: &mut dyn FnMut(&mut App, usize) -> bool) {
        use sigma100::sim::Sim;
        let mut progs = both(app);
        for p in &progs {
            let n = p.cell_cost.iter().map(|c| c.instructions as usize).sum::<usize>();
            assert!(sigma100::hazard::check(&p.program[..n]).is_empty(), "{what}: hazards");
        }
        let mut sims = [Sim::new(&progs[0]), Sim::new(&progs[1])];
        let mut x: u64 = 0x2545_F491_4F6C_DD1D;
        let len = 700;
        let mut moved = false;
        for seg in 0..segments {
            if seg > 0 {
                let changes = edit(app, seg);
                let next = both(app);
                for k in 0..2 {
                    assert!(next[k].same_layout(&progs[k]), "{what}: edit {seg} rebuilt mode {k}");
                    assert_eq!(
                        !next[k].param_diff(&progs[k]).is_empty(),
                        changes,
                        "{what}: edit {seg}, mode {k}"
                    );
                    for (a, w) in next[k].param_diff(&progs[k]) {
                        sims[k].params[a as usize] = sigma100::Q5_23::from_be_bytes(w).0 as i64;
                    }
                }
                progs = next;
            }
            for n in seg * len..(seg + 1) * len {
                let input: Vec<i64> = (0..8)
                    .map(|_| {
                        x ^= x << 13;
                        x ^= x >> 7;
                        x ^= x << 17;
                        ((x >> 11) as i64 % (1 << 22)) - (1 << 21)
                    })
                    .collect();
                for sim in &mut sims {
                    for (p, pin) in sim.gpio.iter_mut().enumerate().take(12) {
                        *pin = if (n / (37 * (p % 4 + 1))) % 2 == 1 { 1 << 23 } else { 0 };
                    }
                    for (c, adc) in sim.aux_adc.iter_mut().enumerate() {
                        let t = (n + 131 * c) % 600;
                        *adc = (t.min(600 - t) as i64 * (1 << 23) / 300).min(1 << 23);
                    }
                    sim.inputs = input.clone();
                    sim.step();
                }
                assert_eq!(sims[0].digout, sims[1].digout, "{what}: sample {n}");
                moved |= sims[0].digout.iter().any(|&v| v != 0);
            }
        }
        assert!(moved, "{what}: silent");
    }

    /// Switch / Case designs sound the same in both modes, sample for sample, for every selector
    /// and transition, with the case changed mid-run: the panel's case (a Live parameter write),
    /// the pin's DC source, the GPIO / pot tables (parameter writes within their form), GPIO pins
    /// toggling and pots ramping throughout. Nine outputs take two mixers.
    #[test]
    fn native_switch_sounds_like_compatible() {
        for sel in [Sel::Panel, Sel::Pin, Sel::Gpio, Sel::Pot] {
            for (cases, outs) in [(2usize, 1usize), (3, 2), (4, 3), (2, 9)] {
                for clickless in [false, true] {
                    let what = format!("switch {cases}×{outs} {sel:?} clickless {clickless}");
                    let (mut app, cfg) = test_app("same");
                    let s = switch_design(&mut app, cases, outs, sel, clickless);
                    let dc =
                        app.nodes.iter().position(|n| matches!(&n.kind, Kind::Cell(c) if c == "DCInpAlg"));
                    let native = app.build_ic_in(CompilerMode::Optimised);
                    let mixers =
                        native.cells.iter().filter(|c| c.cell_type == sigma100::native::mixer::CLASS).count();
                    let kept = clickless && sel == Sel::Panel && outs == 1;
                    assert_eq!(mixers, if kept { 0 } else { outs.div_ceil(8) }, "{what}");
                    same_sound(&mut app, &what, 4, &mut |app, seg| match sel {
                        Sel::Panel => {
                            app.set_active_case(s, (seg + 1) % cases);
                            true
                        }
                        Sel::Pin => {
                            app.nodes[dc.unwrap()].params = vec![((seg + 1) % cases) as f64 * selector::LSB];
                            true
                        }
                        Sel::Gpio | Sel::Pot => {
                            let mut sel = app.nodes[s].switch.as_ref().unwrap().selector.clone();
                            // Rotate the table (cases ≥ 3 with 2 pins: a table either way).
                            let r =
                                |m: &mut Vec<u16>| m.iter_mut().for_each(|c| *c = (*c + 1) % cases as u16);
                            let changes = sel.mode == SelectorMode::Pot || cases == 3;
                            if sel.mode == SelectorMode::Pot {
                                r(&mut sel.pot.map);
                            } else if cases == 3 {
                                sel.hw.encoding = Encoding::Custom;
                                r(&mut sel.hw.map);
                            }
                            app.set_switch_selector(s, sel);
                            changes
                        }
                    });
                    let _ = std::fs::remove_dir_all(cfg);
                }
            }
        }
    }

    /// Multiplexer nodes too: mono / stereo, clickless or not, every selector.
    #[test]
    fn native_mux_sounds_like_compatible() {
        for class in ["DCinputmuxAlg", "monoMuxSwSlew", "DCinputmux_stereo_Alg", "StMuxSwSlew"] {
            for sel in [Sel::Panel, Sel::Pin, Sel::Gpio, Sel::Pot] {
                let what = format!("mux {class} {sel:?}");
                let (mut app, cfg) = test_app("same-mux");
                let mux = mux_design(&mut app, class, 3, sel);
                let dc = app.nodes.iter().position(|n| matches!(&n.kind, Kind::Cell(c) if c == "DCInpAlg"));
                same_sound(&mut app, &what, 4, &mut |app, seg| {
                    let mut s = app.nodes[mux].selector.clone().unwrap();
                    match sel {
                        Sel::Panel => s.active = ((seg + 1) % 3) as u16,
                        Sel::Pin => {
                            app.nodes[dc.unwrap()].params = vec![((seg + 1) % 3) as f64 * selector::LSB]
                        }
                        Sel::Gpio => {
                            s.hw.encoding = Encoding::Custom;
                            s.hw.map =
                                [vec![2, 1, 0, 0], vec![0, 0, 1, 2], vec![1, 2, 2, 0]][seg % 3].clone();
                        }
                        Sel::Pot => s.pot.map.rotate_left(1),
                    }
                    app.set_mux_selector(mux, s);
                    true
                });
                let _ = std::fs::remove_dir_all(cfg);
            }
        }
    }

    /// A case that drives nothing reads the shared zero source in Optimised mode too, and every
    /// native cell maps back to the switch.
    #[test]
    fn undriven_cases_read_zero() {
        for sel in [Sel::Panel, Sel::Pin, Sel::Gpio, Sel::Pot] {
            for clickless in [false, true] {
                let what = format!("{sel:?} clickless {clickless}");
                let (mut app, cfg) = test_app("undriven");
                let s = switch_design(&mut app, 2, 2, sel, clickless);
                app.add_case(s); // case 3: ports only
                let ic = app.build_ic_in(CompilerMode::Optimised);
                assert_eq!(app.cell_owners_in(CompilerMode::Optimised).len(), ic.cells.len(), "{what}");
                let m =
                    ic.cells.iter().find(|c| c.cell_type == sigma100::native::mixer::CLASS).expect("a mixer");
                assert_eq!(app.node_of_cell(m.id), Some(s), "{what}");
                // Mixer inputs: [select pin], case 0 L R, case 1 L R, case 2 L R.
                let ctl = (sel != Sel::Panel) as u16;
                for pin in [ctl + 5, ctl + 6] {
                    let from =
                        ic.nets.iter().find(|n| n.to.contains(&PinRef { cell: m.id, pin })).map(|n| n.from);
                    assert_eq!(from.map(|p| p.cell), Some(0), "{what}: pin {pin} reads the zero source");
                }
                assert_eq!(app.node_of_cell(0), None);
                same_sound(&mut app, &what, 1, &mut |_, _| false);
                let _ = std::fs::remove_dir_all(cfg);
            }
        }
    }

    /// Analyze explains the Optimised programs of switches and multiplexers: every word matched,
    /// the mixer and the selector sources identified as native blocks.
    #[test]
    fn analyze_explains_native_selections() {
        use sigma100::reconstruct::reconstruct;
        let mut designs: Vec<(String, App, std::path::PathBuf)> = Vec::new();
        for sel in [Sel::Panel, Sel::Pin, Sel::Gpio, Sel::Pot] {
            for clickless in [false, true] {
                let (mut app, cfg) = test_app("analyze");
                switch_design(&mut app, 3, 2, sel, clickless);
                designs.push((format!("switch {sel:?} {clickless}"), app, cfg));
                let (mut app, cfg) = test_app("analyze-mux");
                mux_design(&mut app, if clickless { "StMuxSwSlew" } else { "DCinputmuxAlg" }, 3, sel);
                designs.push((format!("mux {sel:?} {clickless}"), app, cfg));
            }
        }
        for (what, app, cfg) in designs {
            let p = compile_with(
                &app.build_ic_in(CompilerMode::Optimised),
                CompilerMode::Optimised,
                Options::default(),
            )
            .unwrap()
            .0;
            let r = reconstruct(&p.program);
            assert_eq!(r.matched_words, r.total_nonnop_words, "{what}: every word explained");
            let _ = std::fs::remove_dir_all(cfg);
        }
    }

    /// (instructions, data, parameter words) of a program.
    fn cost(p: &compile::CompiledProgram) -> [usize; 3] {
        let instr = p.cell_cost.iter().map(|c| c.instructions as usize).sum();
        [instr, p.data_used as usize, p.params.len()]
    }

    /// The cost of `app`'s design: Compatible; Optimised from SigmaStudio's cells (the optimiser's
    /// rewrites alone, before N11); Optimised with native selections; the same with NOPs elided.
    fn costs(app: &App) -> [[usize; 3]; 4] {
        let sigma = app.build_ic_in(CompilerMode::Compatible);
        let native = app.build_ic_in(CompilerMode::Optimised);
        let run =
            |ic: &Ic, mode, elide_nops| cost(&compile_with(ic, mode, Options { elide_nops }).unwrap().0);
        [
            run(&sigma, CompilerMode::Compatible, false),
            run(&sigma, CompilerMode::Optimised, false),
            run(&native, CompilerMode::Optimised, false),
            run(&native, CompilerMode::Optimised, true),
        ]
    }

    /// Builds a design into an app.
    type Build = Box<dyn Fn(&mut App)>;

    /// Every measured design, named.
    fn designs() -> Vec<(String, Build)> {
        let mut v: Vec<(String, Build)> = Vec::new();
        for name in ["gpio_2way_switch.adauproj", "gpio_source_select.adauproj"] {
            v.push((
                format!("examples/{name}"),
                Box::new(move |app: &mut App| {
                    let path =
                        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../examples").join(name);
                    app.apply_doc(project::ProjectFile::load(&path).unwrap());
                }),
            ));
        }
        for sel in [Sel::Panel, Sel::Pin, Sel::Gpio, Sel::Pot] {
            for cases in [2usize, 4] {
                for outs in [1usize, 2, 4] {
                    for clickless in [false, true] {
                        v.push((
                            format!(
                                "switch {cases} cases × {outs} out, {sel:?}{}",
                                if clickless { ", clickless" } else { "" }
                            ),
                            Box::new(move |app: &mut App| {
                                switch_design(app, cases, outs, sel, clickless);
                            }),
                        ));
                    }
                }
            }
        }
        for class in ["DCinputmuxAlg", "monoMuxSwSlew", "DCinputmux_stereo_Alg", "StMuxSwSlew"] {
            for sel in [Sel::Panel, Sel::Pin, Sel::Gpio, Sel::Pot] {
                v.push((
                    format!("mux {class} × 3 inputs, {sel:?}"),
                    Box::new(move |app: &mut App| {
                        mux_design(app, class, 3, sel);
                    }),
                ));
            }
        }
        v
    }

    /// The measurement table (instructions / data / parameter words), printed with `--nocapture`.
    /// Native selections never take more instructions or data than the SigmaStudio cells'
    /// Optimised program; a clickless Select's two step words can add parameter words where it
    /// replaces Mux Switch cells (their step is built in).
    #[test]
    fn switch_and_mux_costs() {
        let mut out = String::from(
            "| Design | Compatible | Optimised, SigmaStudio cells | Optimised, native | + NOPs elided |\n\
             |---|---|---|---|---|\n",
        );
        let f = |x: [usize; 3]| format!("{} / {} / {}", x[0], x[1], x[2]);
        for (name, build) in designs() {
            let (mut app, cfg) = test_app("cost");
            build(&mut app);
            let [c, before, after, elided] = costs(&app);
            out.push_str(&format!("| {name} | {} | {} | {} | {} |\n", f(c), f(before), f(after), f(elided)));
            assert!(
                after[0] <= before[0] && after[1] <= before[1] && after[2] <= before[2] + 2,
                "{name}: {after:?} vs {before:?}"
            );
            let _ = std::fs::remove_dir_all(cfg);
        }
        eprintln!("{out}");
    }
}
