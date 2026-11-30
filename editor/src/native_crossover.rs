//! The native crossover in the editor (engine side: `sigma100::native::crossover`): its designer
//! (response plot with draggable corners, then a column per band with its edges, gain and polarity,
//! and a link per split) and way-count changes that keep each wire on the same channel and band.
//!
//! Corners, gains, polarity, links and edge types of the same section shape only write parameters;
//! an edge type of another shape rebuilds the program, as do the channel, way and precision settings
//! (the generic settings above the designer).

use super::*;
use crate::properties::{crossover_plot, xo_band_color, XoPlotBand};
use sigma100::filter::{self, CrossoverType, FS_DEFAULT};
use sigma100::native::crossover::{self, Crossover};
use sigma100::native::NativeBlock;

/// Where each pin of crossover `old` lands on crossover `new` (inputs, outputs): an input stays on
/// its channel, an output on its (channel, band); `None` where that channel or band is gone.
pub(crate) fn pin_moves(old: &Crossover, new: &Crossover) -> (Vec<Option<usize>>, Vec<Option<usize>>) {
    let (ch, nb) = (old.channels as usize, old.ways());
    let (new_ch, new_nb) = (new.channels as usize, new.ways());
    let ins = (0..ch).map(|c| (c < new_ch).then_some(c)).collect();
    let outs = (0..ch * nb)
        .map(|o| {
            let (c, b) = (o / nb, o % nb);
            (c < new_ch && b < new_nb).then_some(c * new_nb + b)
        })
        .collect();
    (ins, outs)
}

/// The Phase-aligned option of a crossover of 3 ways or more: available when every corner has
/// Linkwitz-Riley slopes, the same on both sides.
fn phase_aligned_checkbox(ui: &mut egui::Ui, x: &mut Crossover) {
    let can = x.can_phase_align();
    let mut help = String::from(
        "The bands add up to a flat response: the lower bands get a little extra phase shift so \
         they line up with the higher ones. Uses a little more DSP time.",
    );
    if x.splits.iter().any(|s| s.low_pass.ty.allpass_is_difference()) {
        help += "\n\nWith Linkwitz-Riley 12 or 36 slopes, invert every other band.";
    }
    let mut on = x.phase_aligned && can;
    let r = ui
        .add_enabled(can, egui::Checkbox::new(&mut on, "Phase-aligned"))
        .on_hover_text(help)
        .on_disabled_hover_text("Needs Linkwitz-Riley slopes, the same on both sides of every corner.");
    if r.changed() {
        x.phase_aligned = on;
    }
}

impl App {
    /// Replace crossover node `i`'s settings with `x`. Pins are re-derived; outputs are numbered by
    /// channel, then band, so a change of way count moves them: each wire follows its (channel,
    /// band) and wires of removed channels or bands go.
    pub(crate) fn set_native_crossover(&mut self, i: usize, x: Crossover) {
        let Some(NativeBlock::Crossover(old)) = self.nodes.get(i).and_then(|n| n.native.as_ref()) else {
            return;
        };
        let (ins, outs) = pin_moves(old, &x);
        self.nodes[i].native = Some(NativeBlock::Crossover(x));
        self.nodes[i].refresh_native();
        self.wires.retain_mut(|w| {
            if w.to.0 == i {
                match ins.get(w.to.1).copied().flatten() {
                    Some(p) => w.to.1 = p,
                    None => return false,
                }
            }
            if w.from.0 == i {
                match outs.get(w.from.1).copied().flatten() {
                    Some(p) => w.from.1 = p,
                    None => return false,
                }
            }
            true
        });
        self.sel_wires.clear();
    }

    /// A native crossover's designer (see the module docs).
    pub(crate) fn native_crossover_editor(&mut self, ui: &mut egui::Ui, i: usize) {
        let Some(NativeBlock::Crossover(x)) = self.nodes[i].native.clone() else { return };
        let id = self.nodes[i].id;
        let nb = x.ways();
        if x.splits.len() + 1 != nb {
            return;
        }
        let names = x.band_names();
        let corner = |k: usize, high: bool| {
            let s = &x.splits[k];
            if s.linked || !high {
                s.low_pass.freq
            } else {
                s.high_pass.freq
            }
        };
        // The plot: a handle per split (two when its edges have their own corners).
        let bands: Vec<XoPlotBand> = (0..nb)
            .map(|b| XoPlotBand {
                color: xo_band_color(b, nb),
                lo: b.checked_sub(1).map(|k| corner(k, true)),
                hi: (b + 1 < nb).then(|| corner(b, false)),
            })
            .collect();
        let mut handles = Vec::new();
        let mut handle_of = Vec::new();
        for (k, s) in x.splits.iter().enumerate() {
            handles.push((corner(k, false), xo_band_color(k, nb)));
            handle_of.push((k, false));
            if !s.linked {
                handles.push((corner(k, true), xo_band_color(k + 1, nb)));
                handle_of.push((k, true));
            }
        }
        let mut edited = x.clone();
        let chains = x.chains();
        let show_phase = self.phase_toggle(ui, None);
        if let Some((h, hz)) = crossover_plot(
            ui,
            ("native_xover_handle", id),
            &bands,
            &|f| filter::crossover_chain_responses(&chains, f, FS_DEFAULT),
            &handles,
            show_phase,
        ) {
            let (k, high) = handle_of[h];
            edited.set_corner(k, high, hz);
        }
        ui.add_space(4.0);

        let caption = |ui: &mut egui::Ui, s: &str| {
            ui.label(egui::RichText::new(s).small().weak());
        };
        // Links, one per split.
        ui.horizontal_wrapped(|ui| {
            caption(ui, "Link corners");
            for k in 0..nb - 1 {
                let mut on = edited.splits[k].linked;
                if ui
                    .checkbox(&mut on, format!("{}–{}", names[k], names[k + 1]))
                    .on_hover_text("One corner for both bands, so they meet.")
                    .changed()
                {
                    edited.splits[k].linked = on;
                    // The two edges meet again at the lower band's corner.
                    let f = edited.splits[k].low_pass.freq;
                    edited.set_corner(k, false, f);
                }
            }
        });
        if nb > 2 {
            phase_aligned_checkbox(ui, &mut edited);
        }
        let freq = |ui: &mut egui::Ui, d: &mut Crossover, k: usize, high: bool| {
            let s = &d.splits[k];
            let mut hz = if s.linked || !high { s.low_pass.freq } else { s.high_pass.freq };
            let r = ui.add(
                egui::DragValue::new(&mut hz)
                    .update_while_editing(false)
                    .speed(1.0)
                    .range(1.0..=FS_DEFAULT / 2.0 - 1.0)
                    .max_decimals(1)
                    .suffix(" Hz"),
            );
            if r.changed() {
                d.set_corner(k, high, hz);
            }
        };
        let type_combo = |ui: &mut egui::Ui, salt: (usize, bool), ty: &mut CrossoverType| {
            egui::ComboBox::from_id_salt(("native_xover_ty", id, salt))
                .selected_text(ty.label())
                .width(ui.available_width() - 4.0)
                .show_ui(ui, |ui| {
                    for t in CrossoverType::ALL {
                        ui.selectable_value(ty, t, t.label());
                    }
                });
        };
        // Band columns split the panel's width (ui.columns), wrapping when it is too narrow.
        const MIN_COL_W: f32 = 110.0;
        let fits =
            ((ui.available_width() / (MIN_COL_W + ui.spacing().item_spacing.x)).floor() as usize).max(1);
        let per_row = nb.clamp(1, fits);
        for row_start in (0..nb).step_by(per_row) {
            if row_start > 0 {
                ui.separator();
            }
            ui.columns(per_row, |cols| {
                for (c, ui) in cols.iter_mut().enumerate() {
                    let b = row_start + c;
                    if b >= nb {
                        break;
                    }
                    ui.label(egui::RichText::new(&names[b]).color(xo_band_color(b, nb)).strong().small());
                    if b > 0 {
                        caption(ui, "Low corner");
                        freq(ui, &mut edited, b - 1, true);
                        type_combo(ui, (b - 1, true), &mut edited.splits[b - 1].high_pass.ty);
                    }
                    if b + 1 < nb {
                        caption(ui, "High corner");
                        freq(ui, &mut edited, b, false);
                        type_combo(ui, (b, false), &mut edited.splits[b].low_pass.ty);
                    }
                    caption(ui, "Gain");
                    ui.add(
                        egui::DragValue::new(&mut edited.bands[b].gain_db)
                            .update_while_editing(false)
                            .speed(0.05)
                            .range(crossover::GAIN_RANGE_DB.0..=crossover::GAIN_RANGE_DB.1)
                            .max_decimals(2)
                            .suffix(" dB"),
                    );
                    ui.checkbox(&mut edited.bands[b].invert, "Invert");
                }
            });
        }
        if edited != x {
            // Same pins: corners, gains, polarity, links and types (a type of another section shape
            // rebuilds the program).
            self.set_native_block(i, NativeBlock::Crossover(edited));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sigma100::native::NativeGen;

    fn test_app(tag: &str) -> (App, std::path::PathBuf) {
        let cfg = std::env::temp_dir().join(format!("adau-editor-test-xover-{tag}-{}", std::process::id()));
        std::env::set_var("XDG_CONFIG_HOME", &cfg);
        (App::new(), cfg)
    }

    fn crossover_of(app: &App, i: usize) -> &Crossover {
        match app.nodes[i].native.as_ref() {
            Some(NativeBlock::Crossover(x)) => x,
            other => panic!("not a crossover: {other:?}"),
        }
    }

    /// In → a stereo crossover → one Output per output pin; returns the crossover's node.
    fn crossover_doc(app: &mut App, x: Crossover) -> usize {
        app.reset_document();
        app.add_node_at(Kind::In { mode: InMode::I2s }, Pos2::ZERO);
        app.add_node_at(Kind::Cell(crossover::CLASS.into()), Pos2::new(200.0, 0.0));
        let g = app.nodes.len() - 1;
        app.nodes[g].native = Some(NativeBlock::Crossover(x));
        app.nodes[g].refresh_native();
        for p in 0..app.nodes[g].ins {
            app.wires.push(Wire { from: (0, p), to: (g, p), elbow: false, bend: None, route: Vec::new() });
        }
        for (p, &(_, digout)) in DIGOUTS.iter().enumerate().take(app.nodes[g].outs) {
            app.add_node_at(Kind::Out { digout }, Pos2::new(400.0, 40.0 * p as f32));
            let out = app.nodes.len() - 1;
            app.wires.push(Wire { from: (g, p), to: (out, 0), elbow: false, bend: None, route: Vec::new() });
        }
        g
    }

    /// The (channel, band) → output node of every output wire of crossover node `g`.
    fn band_wires(app: &App, g: usize) -> Vec<((usize, usize), usize)> {
        let nb = crossover_of(app, g).ways();
        let mut v: Vec<_> = app
            .wires
            .iter()
            .filter(|w| w.from.0 == g)
            .map(|w| ((w.from.1 / nb, w.from.1 % nb), w.to.0))
            .collect();
        v.sort();
        v
    }

    /// Changing the way count (the Ways setting) keeps every wire on its (channel, band), drops
    /// the wires of removed bands and keeps the inputs; the pins follow.
    #[test]
    fn way_changes_keep_wires_on_their_channel_and_band() {
        let (mut app, cfg) = test_app("ways");
        let g = crossover_doc(&mut app, Crossover::three_way(2));
        let before = band_wires(&app, g);
        assert_eq!(before.len(), 6);
        // 3 → 5 ways: outputs renumber (Low 2 was pin 3, now 5), wires follow.
        app.set_native_setting(g, 1, 5);
        assert_eq!(crossover_of(&app, g).ways(), 5);
        assert_eq!(app.nodes[g].outs, 10);
        assert_eq!(band_wires(&app, g), before);
        assert_eq!(app.wires.iter().filter(|w| w.to.0 == g).count(), 2);
        // 5 → 2 ways: the MID and the old HIGH bands' wires go.
        app.set_native_setting(g, 1, 2);
        let after: Vec<_> = before.iter().filter(|((_, b), _)| *b < 2).cloned().collect();
        assert_eq!(band_wires(&app, g), after);
        assert!(app.build_ic().cells.iter().any(|c| c.cell_type == crossover::CLASS));
        // Channels: the second channel's wires go, the first's stay.
        app.set_native_setting(g, 0, 1);
        let mono: Vec<_> = after.iter().filter(|((c, _), _)| *c == 0).cloned().collect();
        assert_eq!(band_wires(&app, g), mono);
        assert_eq!(app.wires.iter().filter(|w| w.to.0 == g).count(), 1);
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// Raising a 2-way crossover to more ways turns phase alignment on, so its bands add up flat;
    /// the plotted sum (the bands' complex sum) follows polarity, gain and the alignment.
    #[test]
    fn raised_crossovers_are_phase_aligned_and_the_sum_shows_it() {
        let (mut app, cfg) = test_app("aligned");
        let g = crossover_doc(&mut app, Crossover::two_way(1));
        app.set_native_setting(g, 1, 4);
        let x = crossover_of(&app, g).clone();
        assert!(x.phase_aligned && x.aligned());
        assert!(app.build_ic().cells.iter().any(|c| c.cell_type == crossover::CLASS));
        let corner = x.splits[0].low_pass.freq;
        for f in [30.0, corner, 2000.0, 5000.0, 15_000.0] {
            assert!(x.sum_response(f).db().abs() < 0.05, "{f} Hz");
        }
        let mut t = x.clone();
        t.bands[1].invert = true;
        assert!(t.sum_response(corner).db() < -10.0, "an inverted band notches the sum");
        let mut t = x.clone();
        t.bands[3].gain_db = 6.0;
        assert!((t.sum_response(15_000.0).db() - 6.0).abs() < 0.2);
        let parallel = Crossover { phase_aligned: false, ..x.clone() };
        let dip = (1..400).map(|k| parallel.sum_response(20.0 * 1.02f64.powi(k)).db()).fold(0.0, f64::min);
        assert!(dip < -1.0, "parallel sum dips {dip} dB");
        let _ = std::fs::remove_dir_all(cfg);
    }

    #[test]
    fn pin_moves_follow_channel_and_band() {
        let (two, four) = (Crossover::two_way(2), Crossover::with_ways(2, 4));
        let (ins, outs) = pin_moves(&two, &four);
        assert_eq!(ins, [Some(0), Some(1)]);
        assert_eq!(outs, [Some(0), Some(1), Some(4), Some(5)]);
        let (_, back) = pin_moves(&four, &two);
        assert_eq!(back, [Some(0), Some(1), None, None, Some(2), Some(3), None, None]);
        // A tunable edit moves nothing.
        let mut t = four.clone();
        t.bands[2].gain_db = -3.0;
        let (ins, outs) = pin_moves(&four, &t);
        assert!(ins.iter().enumerate().all(|(k, p)| *p == Some(k)));
        assert!(outs.iter().enumerate().all(|(k, p)| *p == Some(k)));
        assert_eq!(t.pins(), four.pins());
    }

    /// A project saved with the 2/3-way crossover settings (`ways: Three`, the fixed LOW / MID /
    /// HIGH fields, the two links) loads as the same crossover: same settings, wires and program,
    /// and saves in the current form.
    #[test]
    fn crossovers_saved_before_n_ways_load_with_the_same_program() {
        use sigma100::filter::{CrossoverEdge, Ways};
        use sigma100::native::crossover::Split;
        use sigma100::native::eq::Precision;
        #[derive(serde::Serialize)]
        struct Old {
            channels: u16,
            ways: Ways,
            precision: Precision,
            fold: bool,
            low: CrossoverEdge,
            mid_low: CrossoverEdge,
            mid_high: CrossoverEdge,
            high: CrossoverEdge,
            low_gain_db: f64,
            mid_gain_db: f64,
            high_gain_db: f64,
            invert_low: bool,
            invert_mid: bool,
            invert_high: bool,
            link_low: bool,
            link_high: bool,
        }
        #[derive(serde::Serialize)]
        enum OldBlock {
            Crossover(Old),
        }
        let edge = |ty, f| CrossoverEdge::new(ty, f);
        let old = OldBlock::Crossover(Old {
            channels: 2,
            ways: Ways::Three,
            precision: Precision::Double,
            fold: true,
            low: edge(CrossoverType::LinkwitzRiley24, 300.0),
            mid_low: edge(CrossoverType::LinkwitzRiley24, 310.0),
            mid_high: edge(CrossoverType::Bessel18, 2000.0),
            high: edge(CrossoverType::Butterworth18, 2500.0),
            low_gain_db: -1.0,
            mid_gain_db: 2.0,
            high_gain_db: 0.5,
            invert_low: false,
            invert_mid: true,
            invert_high: false,
            link_low: true,
            link_high: false,
        });
        let mut want = Crossover::three_way(2);
        want.splits[0] = Split::new(CrossoverType::LinkwitzRiley24, 300.0);
        want.splits[1] = Split {
            low_pass: edge(CrossoverType::Bessel18, 2000.0),
            high_pass: edge(CrossoverType::Butterworth18, 2500.0),
            linked: false,
        };
        for (b, g) in want.bands.iter_mut().zip([-1.0, 2.0, 0.5]) {
            b.gain_db = g;
        }
        want.bands[1].invert = true;

        let (mut app, cfg) = test_app("older");
        let g = crossover_doc(&mut app, want.clone());
        let program = |app: &App| {
            sigma100::optimise::compile(&app.build_ic(), sigma100::optimise::CompilerMode::Optimised)
                .unwrap()
                .0
                .program
        };
        let expected = program(&app);
        let mut doc = app.to_doc();
        let stored: project::NativeDoc =
            rmp_serde::from_slice(&rmp_serde::to_vec_named(&old).unwrap()).unwrap();
        assert!(matches!(stored, project::NativeDoc::Known(_)), "the old settings read as a crossover");
        doc.nodes[g].native = Some(stored);
        let bytes = doc.to_bytes();
        app.apply_doc(project::ProjectFile::from_bytes(&bytes).unwrap());
        assert_eq!(crossover_of(&app, g), &want);
        assert_eq!(app.wires.len(), 2 + 6, "every wire kept");
        assert_eq!(program(&app), expected);
        let saved = app.to_doc();
        let again = project::ProjectFile::from_bytes(&saved.to_bytes()).unwrap();
        app.apply_doc(again);
        assert_eq!(crossover_of(&app, g), &want);
        let _ = std::fs::remove_dir_all(cfg);
    }
}
