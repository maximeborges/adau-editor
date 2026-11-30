//! Seeded fuzz tests for the editor: any `.adauproj` content — random bytes, bit-flipped valid
//! projects, structurally valid but nonsensical documents — must load without panicking, leave a
//! usable document, and render (canvas, toolbox, every node's properties) in a headless frame.

use crate::*;
use eframe::egui::{RawInput, Rect};
use std::panic::{catch_unwind, AssertUnwindSafe};

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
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
    fn value(&mut self) -> f64 {
        match self.below(10) {
            0 => f64::NAN,
            1 => f64::INFINITY,
            2 => -1e300,
            3 => 0.0,
            _ => (self.next() as i64 as f64) / i64::MAX as f64 * 50.0,
        }
    }
}

fn iters(default: usize) -> usize {
    std::env::var("ROBUSTNESS_ITERS").ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

fn test_app(tag: &str) -> App {
    let cfg = std::env::temp_dir().join(format!("adau-editor-fuzz-{tag}-{}", std::process::id()));
    std::env::set_var("XDG_CONFIG_HOME", &cfg);
    App::new()
}

/// A project exercising every node flavour the format stores (designs, growth, boundaries). `big`
/// places every native preset at two channels, which exceeds the instruction limit (loading reports
/// a compile error); otherwise one channel and one preset per block, which fits and compiles.
fn rich_doc_with(big: bool) -> project::ProjectFile {
    let mut app = test_app("rich");
    let channels: u16 = if big { 2 } else { 1 };
    let classes = [
        "CrossoverFilter3WayAlgDP",
        MULTIBAND_EQ_CLASS,
        AUX_ADC_INPUT_CLASS,
        GPIO_INPUT_CLASS,
        "EQ1940Single",
        "FistOrderSingle",
        "limiterAlg",
        "AdderAlg",
        "MuteNoSlewAlg",
        "StereoMixerAlg",
        "DCInpAlg",
        "DCinputmux_stereo_Alg",
        sigma100::native::gain::CLASS,
    ];
    for (k, c) in classes.iter().enumerate() {
        app.add_node_at(Kind::Cell(c.to_string()), Pos2::new(40.0 * k as f32, 30.0 * k as f32));
    }
    // A stereo crossover (channel count stored in `repeat`).
    app.set_crossover_channels(0, channels);
    // A 3-channel native gain with per-channel gains (its panel shows one slider per channel).
    let gain = classes.len() - 1;
    app.set_native_setting(gain, 0, 3);
    app.set_native_setting(gain, 1, 0);
    app.set_native_control(gain, 2, -7.5);
    // One of every native preset (each panel: generic settings, the EQ band editor, the first-order
    // plot), `channels` channels where the block has channels, the Tone EQ with an output gain.
    // The fitting document places only the first preset of each class, plus Tone and Router.
    let mut placed = vec![];
    for (p, preset) in sigma100::native::PRESETS.iter().enumerate() {
        if !big && placed.contains(&preset.class) && !["Tone", "Router"].contains(&preset.label) {
            continue;
        }
        placed.push(preset.class);
        app.spawn_at(Spawn::Native(p), Pos2::new(60.0 * p as f32, 400.0));
        let i = app.nodes.len() - 1;
        if app.nodes[i]
            .native
            .as_ref()
            .unwrap()
            .generator()
            .settings()
            .first()
            .is_some_and(|s| s.label == "Channels")
        {
            app.set_native_setting(i, 0, channels.into());
        }
        // The crossover as a phase-aligned 4-way (raising the ways from 2 turns it on): its plot
        // draws the bands, their sum and its phase.
        if preset.label == "Crossover" {
            app.set_native_setting(i, 1, 4);
            let Some(sigma100::native::NativeBlock::Crossover(x)) = &app.nodes[i].native else { panic!() };
            assert!(x.aligned());
        }
        if preset.label == "Tone" {
            app.set_native_setting(i, 3, 1);
        }
        // The router with every output mode: Mix, Select, Crossfade on a control pin, Route.
        if let (Some(sigma100::native::NativeBlock::Mixer(m)), "Router") =
            (app.nodes[i].native.clone(), preset.label)
        {
            use sigma100::native::mixer::{Mode, Output};
            let mut m = m;
            *m.out_mut(0) = Output::new(Mode::Mix);
            *m.out_mut(2) = Output { mode: Mode::Crossfade, pin: true, ..Output::default() };
            *m.out_mut(3) = Output::new(Mode::Route);
            m.outputs = 5;
            *m.out_mut(4) = Output::new(Mode::Route);
            app.set_native_mixer(i, m);
        }
    }
    app.add_node_at(Kind::In { mode: InMode::I2s }, Pos2::ZERO);
    app.add_node_at(Kind::Out { digout: 8 }, Pos2::ZERO);
    let last = app.nodes.len();
    app.wires.push(Wire { from: (last - 2, 0), to: (0, 0), elbow: true, bend: Some(0.3), route: Vec::new() });
    app.wires.push(Wire { from: (0, 0), to: (last - 1, 0), elbow: false, bend: None, route: Vec::new() });
    // A sub-diagram nested in another, with ports (parent links, slots, labels).
    app.sel_nodes = vec![0, 3];
    app.group_selection();
    app.sel_nodes = vec![app.nodes.iter().position(|n| matches!(n.kind, Kind::Group)).unwrap(), 4];
    app.group_selection();
    // A Switch / Case with a selector pin and three cases (shared ports in every case).
    app.sel_nodes =
        vec![app.nodes.iter().position(|n| matches!(n.kind, Kind::Cell(ref c) if c == "AdderAlg")).unwrap()];
    let s = app.switch_selection().unwrap();
    app.add_case(s);
    app.set_selector_pin(s, true);
    app.set_active_case(s, 2);
    // A second switch and an index mux selected by GPIO pins (custom table, named inputs).
    app.sel_nodes = vec![app
        .nodes
        .iter()
        .position(|n| matches!(n.kind, Kind::Cell(ref c) if c == "MuteNoSlewAlg"))
        .unwrap()];
    let s2 = app.switch_selection().unwrap();
    let mut sel = Selector { mode: SelectorMode::Hardware, ..Default::default() };
    sel.hw.pins = vec![2, 3, 6];
    sel.hw.encoding = Encoding::Custom;
    sel.hw.map = vec![1, 0, 1, 0, 1, 0, 1, 0];
    app.set_switch_selector(s2, sel.clone());
    let mux = app.nodes.iter().position(|n| n.index_mux().is_some()).unwrap();
    sel.hw.encoding = Encoding::Priority;
    app.set_mux_selector(mux, sel);
    app.nodes[mux].input_labels = vec!["A".into(), "B".into()];
    app.to_doc()
}

/// The rich document over the instruction limit: every load takes the compile-error path.
fn rich_doc() -> project::ProjectFile {
    rich_doc_with(true)
}

/// The rich document at one channel per block: it fits, so every load compiles a program.
fn fitting_doc() -> project::ProjectFile {
    rich_doc_with(false)
}

/// Which nodes' properties panels a fuzz case renders.
enum Panels {
    /// Every node's, each in a full frame (canvas and toolbox included, with it selected).
    AllFull,
    /// These nodes' (out-of-range indices are skipped), each in a properties-only frame.
    Only(Vec<usize>),
}

/// Load `doc`, then check the document is usable: it re-serialises, compiles with both compilers
/// (Ok or Err), a headless frame renders the canvas, toolbox and nothing-selected properties, and
/// the properties of the nodes `panels` names render too.
fn load_and_render(app: &mut App, ctx: &egui::Context, doc: project::ProjectFile, panels: Panels) {
    // Loading compiles with the document's compiler; Compatible is that same `compile_ic`.
    app.apply_doc(doc);
    let bytes = app.to_doc().to_bytes();
    project::ProjectFile::from_bytes(&bytes).expect("a loaded document must re-serialise loadably");
    if app.compiler != CompilerMode::Compatible {
        let _ = compile::compile_ic(&app.build_ic());
    }
    match panels {
        Panels::AllFull => {
            for sel in std::iter::once(None).chain((0..app.nodes.len()).map(Some)) {
                app.sel_nodes = sel.into_iter().collect();
                render(app, ctx, true);
            }
        }
        Panels::Only(nodes) => {
            app.sel_nodes.clear();
            render(app, ctx, true);
            let n = app.nodes.len();
            for i in nodes.into_iter().filter(|&i| i < n) {
                app.sel_nodes = vec![i];
                render(app, ctx, false);
            }
        }
    }
}

/// One headless frame: the properties panel, plus the toolbox and canvas when `full`.
fn render(app: &mut App, ctx: &egui::Context, full: bool) {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0))),
        ..Default::default()
    };
    // Headless: no renderer consumes the frame's texture updates, so drop them explicitly.
    let mut out = ctx.run_ui(input, |root| {
        if full {
            app.toolbox_panel(root);
        }
        app.properties_panel(root);
        if full {
            egui::CentralPanel::default().show(root, |ui| app.draw_canvas(ui));
        }
    });
    out.textures_delta.clear();
}

/// The nodes of `doc` (by index; loading keeps the order) whose panels a corruption of `orig` can
/// change: nodes whose stored form differs, the endpoints of changed wires, and the containers and
/// children of changed nodes. `None` when the corruption reaches beyond nodes and wires (node
/// count, hardware, compiler), where any panel may change.
fn touched_nodes(orig: &project::ProjectFile, doc: &project::ProjectFile) -> Option<Vec<usize>> {
    let rest = |d: &project::ProjectFile| {
        let mut d = d.clone();
        d.nodes.clear();
        d.wires.clear();
        d.to_bytes()
    };
    if orig.nodes.len() != doc.nodes.len() || rest(orig) != rest(doc) {
        return None;
    }
    let mut ids: Vec<u32> = vec![];
    for (a, b) in orig.nodes.iter().zip(&doc.nodes) {
        if enc(a) != enc(b) {
            ids.extend([a.id, b.id]);
            ids.extend(a.parent.into_iter().chain(b.parent));
        }
    }
    let changed_ids = ids.clone();
    for k in 0..orig.wires.len().max(doc.wires.len()) {
        let (a, b) = (orig.wires.get(k), doc.wires.get(k));
        if a.map(enc) != b.map(enc) {
            ids.extend(a.into_iter().chain(b).flat_map(|w| [w.from.node, w.to.node]));
        }
    }
    let touched = (0..doc.nodes.len()).filter(|&i| {
        let (a, b) = (&orig.nodes[i], &doc.nodes[i]);
        [a.id, b.id].iter().any(|id| ids.contains(id))
            || [a.parent, b.parent].iter().flatten().any(|p| changed_ids.contains(p))
    });
    Some(touched.collect())
}

/// MessagePack bytes of one stored item, to compare documents field for field (NaN-safe).
fn enc<T: serde::Serialize>(v: &T) -> Vec<u8> {
    rmp_serde::to_vec_named(v).expect("project items always serialise")
}

fn panic_text(p: Box<dyn std::any::Any + Send>) -> String {
    p.downcast_ref::<String>()
        .cloned()
        .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_default()
}

#[test]
fn random_and_corrupted_bytes_never_panic() {
    let valid = rich_doc().to_bytes();
    let mut r = Rng::new(3);
    for _ in 0..iters(3000) {
        let bytes: Vec<u8> = if r.chance(30) {
            (0..r.below(400)).map(|_| r.next() as u8).collect()
        } else {
            let mut b = valid.clone();
            for _ in 0..1 + r.below(6) {
                let i = r.below(b.len() as u64) as usize;
                b[i] = r.next() as u8;
            }
            if r.chance(20) {
                b.truncate(r.below(b.len() as u64) as usize);
            }
            b
        };
        let _ = project::ProjectFile::from_bytes(&bytes);
    }
}

/// The undamaged rich documents render every node's panel in a full frame (canvas and toolbox
/// with that node selected), so every block's panel is drawn headlessly at least once, both with a
/// compiled program and after a compile error.
#[test]
fn rich_documents_render_every_panel() {
    let mut app = test_app("rich-render");
    let ctx = egui::Context::default();
    load_and_render(&mut app, &ctx, rich_doc(), Panels::AllFull);
    assert!(app.nodes.iter().filter(|n| n.native.is_some()).count() >= sigma100::native::PRESETS.len());
    assert!(app.last.is_none(), "the big rich document must exceed the instruction limit");
    // The response plots' phase panels too (properties only).
    app.show_phase = true;
    let all = Panels::Only((0..app.nodes.len()).collect());
    load_and_render(&mut app, &ctx, rich_doc(), all);
    app.show_phase = false;
    load_and_render(&mut app, &ctx, fitting_doc(), Panels::AllFull);
    assert!(app.last.is_some(), "the fitting rich document must compile: {}", app.status);
}

/// Bit-flipped projects (of both rich documents, alternately) that still decode carry arbitrary values in every field (designs
/// included); loading and rendering them must not panic. Each case renders the canvas, the
/// toolbox and the panels the flip can reach (see [`touched_nodes`]), plus a rotating few more so
/// that every node's panel is drawn over many corrupted documents.
#[test]
fn decodable_corrupted_projects_load_and_render() {
    let bases = [rich_doc(), fitting_doc()];
    let valid = bases.each_ref().map(|d| d.to_bytes());
    let mut app = test_app("flip");
    let ctx = egui::Context::default();
    let (mut r, mut decoded, mut panics) = (Rng::new(11), 0, vec![]);
    for seed in 0..iters(1500) {
        let (base, mut b) = (&bases[seed % 2], valid[seed % 2].clone());
        for _ in 0..1 + r.below(4) {
            let i = r.below(b.len() as u64) as usize;
            b[i] = r.next() as u8;
        }
        let Ok(doc) = project::ProjectFile::from_bytes(&b) else { continue };
        decoded += 1;
        let n = doc.nodes.len();
        let mut nodes = touched_nodes(base, &doc).unwrap_or_else(|| (0..n).collect());
        nodes.extend((0..ROTATE).map(|k| (decoded * ROTATE + k) % n.max(1)));
        // Every other case with the response plots' phase panels shown.
        app.show_phase = decoded % 2 == 1;
        if let Err(p) =
            catch_unwind(AssertUnwindSafe(|| load_and_render(&mut app, &ctx, doc, Panels::Only(nodes))))
        {
            panics.push(format!("seed {seed}: {}", panic_text(p)));
            app = test_app("flip");
        }
    }
    assert!(panics.is_empty(), "{} panics:\n{}", panics.len(), panics.join("\n"));
    assert!(decoded > 100, "only {decoded} mutated projects decoded; the fuzz is not reaching apply_doc");
}

/// Untouched nodes whose panels each corrupted case renders as well, cycling through the document.
const ROTATE: usize = 2;

/// Structurally valid documents (both rich documents, alternately) with hostile contents: duplicate / extreme ids, unknown classes,
/// absurd repeat counts, wrong param/control lengths, non-finite positions and values, wires to
/// missing nodes or pins, junk hardware registers.
#[test]
fn hostile_documents_load_and_render() {
    let bases = [rich_doc(), fitting_doc()];
    let classes: Vec<String> = catalog::all().map(|c| c.name).collect();
    let mut app = test_app("hostile");
    let ctx = egui::Context::default();
    let mut r = Rng::new(17);
    let mut panics = vec![];
    // ROBUSTNESS_SEED=<n> replays one seed with the normal panic output.
    let only: Option<usize> = std::env::var("ROBUSTNESS_SEED").ok().and_then(|s| s.parse().ok());
    for seed in 0..only.map_or(iters(300), |s| s + 1) {
        let mut doc = bases[seed % 2].clone();
        for n in &mut doc.nodes {
            if r.chance(20) {
                n.id = match r.below(3) {
                    0 => u32::MAX,
                    1 => 0,
                    _ => r.next() as u32,
                };
            }
            if r.chance(15) {
                n.kind = project::KindDoc::Cell {
                    class: if r.chance(50) {
                        "NoSuchCell".into()
                    } else {
                        classes[r.below(classes.len() as u64) as usize].clone()
                    },
                };
            }
            if r.chance(15) {
                n.repeat = if r.chance(50) { u16::MAX } else { r.below(40) as u16 };
            }
            if r.chance(25) {
                n.params = (0..r.below(60)).map(|_| r.value()).collect();
            }
            if r.chance(25) {
                n.controls = (0..r.below(60)).map(|_| r.value()).collect();
            }
            if r.chance(15) {
                n.pos = [f32::NAN, f32::INFINITY];
            }
            if r.chance(10) {
                n.kind = project::KindDoc::Output { digout: r.next() as u16 };
            }
        }
        for _ in 0..r.below(6) {
            let pin = |r: &mut Rng| project::PinDoc { node: r.below(20) as u32, pin: r.next() as u16 };
            let (from, to) = (pin(&mut r), pin(&mut r));
            doc.wires.push(project::WireDoc {
                from,
                to,
                elbow: r.chance(50),
                bend: Some(r.value() as f32),
                route: Vec::new(),
            });
        }
        for _ in 0..r.below(4) {
            doc.hardware
                .registers
                .push(project::RegisterDoc { addr: r.next() as u16, value: r.next() as u32 });
        }
        let all = Panels::Only((0..doc.nodes.len()).collect());
        app.show_phase = seed % 2 == 1;
        match only {
            Some(s) if s == seed => load_and_render(&mut app, &ctx, doc, all),
            Some(_) => {}
            None => {
                if let Err(p) = catch_unwind(AssertUnwindSafe(|| load_and_render(&mut app, &ctx, doc, all))) {
                    panics.push(format!("seed {seed}: {}", panic_text(p)));
                    app = test_app("hostile");
                }
            }
        }
    }
    assert!(panics.is_empty(), "{} panics:\n{}", panics.len(), panics.join("\n"));
}

/// Clipboard text is untrusted (another app may have put anything there): decoding and pasting
/// corrupted fragments must not panic, and repeated pastes keep ids unique.
#[test]
fn corrupted_clipboard_fragments_paste_safely() {
    let mut app = test_app("paste");
    let text = crate::edit::encode_fragment(&rich_doc());
    let mut r = Rng::new(23);
    let alphabet = b"0123456789abcdefxyz:-";
    for _ in 0..iters(400) {
        let mut t: Vec<u8> = text.clone().into_bytes();
        for _ in 0..1 + r.below(4) {
            let i = r.below(t.len() as u64) as usize;
            t[i] = alphabet[r.below(alphabet.len() as u64) as usize];
        }
        let t = String::from_utf8_lossy(&t).into_owned();
        if let Some(frag) = crate::edit::decode_fragment(&t) {
            app.paste_fragment(frag, Vec2::new(r.value() as f32, 24.0));
        }
        if app.nodes.len() > 400 {
            app.reset_document();
        }
    }
    let mut ids: Vec<u32> = app.nodes.iter().map(|n| n.id).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), app.nodes.len(), "pasted node ids must stay unique");
}
