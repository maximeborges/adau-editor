//! Recover a schematic from **observed parameter-RAM values** — for when there is NO program to
//! disassemble (lost the dump), but an on-board MCU still streams "factory" live-property updates
//! into the DSP's param RAM at boot and on control changes.
//!
//! We can read param RAM back over the control port (proven — the meter path), so we can watch what
//! the MCU writes. This module interprets a set of `(param-RAM address, value)` observations:
//!
//! - **Consecutive-address grouping.** The compiler bump-allocates coeff slots in cell/netlist order,
//!   so contiguous runs of written addresses belong to the same (or adjacent) cells.
//! - **Value shape → node type.** A run of 5 whose values form a stable biquad → a filter/EQ section;
//!   we invert the coefficients back to a transfer function and summarise the frequency response
//!   (shape + corner/centre frequency + gain). A lone coefficient in gain range → a gain/volume.
//!
//! This is heuristic — the exact cell type and coefficient ordering aren't knowable from values
//! alone — so each finding carries the raw values and a confidence note. Combined with *which*
//! addresses move when you turn a physical knob (the editor's param monitor), it reconstructs the
//! controllable structure of the original schematic.

use crate::filter::Biquad;

/// Default ADAU1701 sample rate used for frequency-response interpretation.
pub const FS: f64 = 48000.0;

/// One observed parameter write / snapshot entry.
#[derive(Debug, Clone, Copy)]
pub struct Param {
    pub addr: u16,
    pub value: f64,
}

/// Interpretation of a recovered biquad section.
#[derive(Debug, Clone)]
pub struct BiquadInfo {
    /// The recovered transfer-function biquad (exact coefficients) — use `to_adau()` to write it
    /// straight into an EQ cell's param RAM when rebuilding the schematic.
    pub bq: Biquad,
    /// Which coefficient ordering fit best: `"[b0,b1,A1,b2,A2]"` (crossover) or `"[b0,b1,b2,A1,A2]"`
    /// (EQ1940Single). Both are tried; the stable, best-behaved one wins.
    pub order: &'static str,
    /// Human shape: "peaking +5.1 dB", "low-pass", "high-shelf −3 dB", "all-pass / flat", …
    pub shape: String,
    /// Estimated corner/centre frequency in Hz (peak/dip freq, −3 dB point, or shelf mid), if any.
    pub fc_hz: Option<f64>,
    /// Gain at DC and near Nyquist (dB) — the shelf/branch levels.
    pub gain_dc_db: f64,
    pub gain_nyquist_db: f64,
    /// Whether the OTHER ordering was also stable (→ the interpretation is ambiguous).
    pub ambiguous: bool,
}

/// What a recovered run of addresses looks like.
#[derive(Debug, Clone)]
pub enum NodeKind {
    /// A 2nd-order biquad section (EQ band / crossover / tone).
    Biquad(BiquadInfo),
    /// A single coefficient multiplying the signal → gain / volume.
    Gain { linear: f64, db: f64 },
}

/// One recovered node: a contiguous span of param addresses + an interpretation.
#[derive(Debug, Clone)]
pub struct RecoveredNode {
    pub start_addr: u16,
    /// The raw `(addr, value)` observations covered.
    pub params: Vec<Param>,
    pub kind: NodeKind,
}

impl RecoveredNode {
    pub fn addrs(&self) -> String {
        match self.params.len() {
            0 => String::new(),
            1 => format!("{}", self.start_addr),
            n => format!("{}..={}", self.start_addr, self.start_addr + n as u16 - 1),
        }
    }
}

/// Group observations into contiguous address runs, then interpret each run.
pub fn recover(params: &[Param]) -> Vec<RecoveredNode> {
    let mut ps: Vec<Param> = params.to_vec();
    ps.sort_by_key(|p| p.addr);
    ps.dedup_by_key(|p| p.addr);

    // Split into maximal runs of consecutive addresses.
    let mut runs: Vec<Vec<Param>> = Vec::new();
    for p in ps {
        match runs.last_mut() {
            Some(run) if run.last().unwrap().addr + 1 == p.addr => run.push(p),
            _ => runs.push(vec![p]),
        }
    }

    let mut out = Vec::new();
    for run in runs {
        interpret_run(&run, &mut out);
    }
    out
}

/// Interpret one contiguous run by scanning left-to-right: at each position, prefer a 5-coeff biquad
/// if the values form a stable filter, else consume one value as a gain. This self-aligns past a
/// leading gain / interspersed singletons (coeff slots are packed contiguously across cells, so a
/// gain before an EQ shifts biquad alignment off multiples of 5).
fn interpret_run(run: &[Param], out: &mut Vec<RecoveredNode>) {
    let mut i = 0;
    while i < run.len() {
        if i + 5 <= run.len() {
            let vals = [run[i].value, run[i + 1].value, run[i + 2].value, run[i + 3].value, run[i + 4].value];
            if let Some(info) = analyze_biquad(vals) {
                out.push(RecoveredNode {
                    start_addr: run[i].addr,
                    params: run[i..i + 5].to_vec(),
                    kind: NodeKind::Biquad(info),
                });
                i += 5;
                continue;
            }
        }
        // Not the start of a biquad → a single coefficient, most likely a gain / level. Skip exact
        // zeros: with a DENSE snapshot (zeros included, so biquad 5-runs group correctly) the gaps
        // between structures are just unused slots, not controls.
        let v = run[i].value;
        if v.abs() >= 1e-9 {
            out.push(RecoveredNode {
                start_addr: run[i].addr,
                params: vec![run[i]],
                kind: NodeKind::Gain { linear: v, db: lin_to_db(v) },
            });
        }
        i += 1;
    }
}

/// Try to interpret 5 values as a biquad under both common coefficient orderings, keep the stable,
/// best-behaved one, and summarise its frequency response. Returns None if neither is a plausible
/// (stable, bounded) filter.
fn analyze_biquad(v: [f64; 5]) -> Option<BiquadInfo> {
    // Reject empty/unused RAM: a real biquad always has a non-zero `b0` (LP/HP/shelf/peaking all do;
    // a flat/bypass band is `[1,0,0,0,0]`). `b0` is the first value under BOTH orderings, so a
    // near-zero v[0] means this 5-window is just zeroed param RAM, not a filter.
    if v[0].abs() < 1e-6 {
        return None;
    }
    // Candidate orderings: (label, ADAU-coeff array [b0,b1,A1,b2,A2]).
    let candidates = [
        ("[b0,b1,A1,b2,A2]", [v[0], v[1], v[2], v[3], v[4]]), // crossover / to_adau order
        ("[b0,b1,b2,A1,A2]", [v[0], v[1], v[3], v[2], v[4]]), // EQ1940Single order
    ];
    let mut best: Option<(&'static str, Biquad, f64)> = None; // (label, biquad, max +gain dB)
    let mut stable_count = 0;
    for (label, adau) in candidates {
        let bq = Biquad::from_adau(adau);
        if !bq.is_stable() {
            continue;
        }
        // A real filter may ATTENUATE heavily (LP/HP/notch → deep negative dB), but rarely BOOSTS by
        // much. Score by max *positive* gain: reject absurd boosts, and prefer the tamer ordering.
        let peak_boost = sweep(&bq).iter().map(|(_, g)| *g).fold(0.0_f64, f64::max);
        if peak_boost > 48.0 {
            continue;
        }
        stable_count += 1;
        if best.as_ref().is_none_or(|(_, _, p)| peak_boost < *p) {
            best = Some((label, bq, peak_boost));
        }
    }
    let (order, bq, _) = best?;
    let (shape, fc) = describe_response(&bq);
    Some(BiquadInfo {
        bq,
        order,
        shape,
        fc_hz: fc,
        gain_dc_db: bq.response_db(FS * 0.0005, FS), // ~24 Hz
        gain_nyquist_db: bq.response_db(FS * 0.49, FS),
        ambiguous: stable_count > 1,
    })
}

/// Log-spaced magnitude sweep `(freq, dB)` from ~20 Hz to ~0.49·fs.
fn sweep(bq: &Biquad) -> Vec<(f64, f64)> {
    let (f_lo, f_hi) = (20.0_f64, FS * 0.49);
    let n = 96;
    (0..n)
        .map(|k| {
            let f = f_lo * (f_hi / f_lo).powf(k as f64 / (n - 1) as f64);
            (f, bq.response_db(f, FS))
        })
        .collect()
}

/// Classify a biquad's magnitude response into a human shape + a characteristic frequency.
fn describe_response(bq: &Biquad) -> (String, Option<f64>) {
    let s = sweep(bq);
    let g_lo = s.first().unwrap().1;
    let g_hi = s.last().unwrap().1;
    // Interior extrema (skip the very edges).
    let (mut pk_f, mut pk_g) = (0.0, f64::NEG_INFINITY);
    let (mut dp_f, mut dp_g) = (0.0, f64::INFINITY);
    for &(f, g) in &s[3..s.len() - 3] {
        if g > pk_g {
            pk_g = g;
            pk_f = f;
        }
        if g < dp_g {
            dp_g = g;
            dp_f = f;
        }
    }
    let edge = g_lo.max(g_hi);
    let bump = pk_g - edge; // positive → interior boost
    let notch = dp_g - g_lo.min(g_hi); // negative → interior cut

    // Roll-offs (LP/HP): one edge far below the other.
    if g_lo - g_hi > 6.0 {
        return ("low-pass".into(), minus3_crossing(&s, g_lo, true));
    }
    if g_hi - g_lo > 6.0 {
        return ("high-pass".into(), minus3_crossing(&s, g_hi, false));
    }
    // Shelf: both ends flat-ish but at different levels.
    if (g_lo - g_hi).abs() > 1.5 && bump < 1.0 && notch > -1.0 {
        let (kind, gain) = if g_lo > g_hi { ("low-shelf", g_lo) } else { ("high-shelf", g_hi) };
        let mid = (g_lo + g_hi) / 2.0;
        return (format!("{kind} {:+.1} dB", gain), level_crossing(&s, mid));
    }
    // Peaking boost / cut.
    if bump > 1.0 {
        return (format!("peaking {:+.1} dB", pk_g), Some(pk_f));
    }
    if notch < -1.0 {
        return (format!("peaking {:+.1} dB", dp_g), Some(dp_f));
    }
    // Essentially flat / all-pass / pass-through.
    (format!("flat ({:+.1} dB)", (g_lo + g_hi) / 2.0), None)
}

/// Frequency where the response falls 3 dB below the passband level `ref_db`.
/// `from_low`=true scans upward (low-pass corner); false scans downward (high-pass corner).
fn minus3_crossing(s: &[(f64, f64)], ref_db: f64, from_low: bool) -> Option<f64> {
    let target = ref_db - 3.0;
    let iter: Vec<&(f64, f64)> = if from_low { s.iter().collect() } else { s.iter().rev().collect() };
    for w in iter.windows(2) {
        let (f0, g0) = *w[0];
        let (f1, g1) = *w[1];
        if (g0 - target) * (g1 - target) <= 0.0 && (g0 - g1).abs() > 1e-9 {
            let t = (target - g0) / (g1 - g0);
            return Some(f0 + t * (f1 - f0));
        }
    }
    None
}

/// Frequency where the response crosses a given level (for a shelf midpoint).
fn level_crossing(s: &[(f64, f64)], level: f64) -> Option<f64> {
    for w in s.windows(2) {
        let (f0, g0) = w[0];
        let (f1, g1) = w[1];
        if (g0 - level) * (g1 - level) <= 0.0 && (g0 - g1).abs() > 1e-9 {
            let t = (level - g0) / (g1 - g0);
            return Some(f0 + t * (f1 - f0));
        }
    }
    None
}

fn lin_to_db(v: f64) -> f64 {
    if v.abs() < 1e-12 {
        f64::NEG_INFINITY
    } else {
        20.0 * v.abs().log10()
    }
}

/// Build a tiny **aux-ADC probe program**: for each of the `channels` auxiliary-ADC channels, copy
/// its value into a low, control-port-READABLE param slot, so pot positions can be read back.
///
/// Why this is needed: the ADAU1701 exposes the aux-ADC results at DSP addresses `AUX_ADC_0..3`
/// (1557..1560 — confirmed from the RE'd compiler symbol table), which are ABOVE the readable param
/// RAM (0..1023). So a plain param read can't see them; a running program must relocate them. Each
/// channel becomes `accum0 = 0 + coeff[AUX_ADC_n]*data[one]; data[n] = accum0` (a unity copy), and
/// the returned addresses (`0..channels-1`) are then read over the control port.
///
/// Download this (with the aux ADC enabled + the pot pins set to Aux-ADC in the hardware config),
/// then read the returned addresses to see live pot positions. Returns `(program_words, addrs)`.
pub fn aux_adc_probe_program(channels: u16) -> Result<(Vec<u64>, Vec<u16>), String> {
    let n = channels.clamp(1, 4);
    let mut lines: Vec<String> = Vec::new();
    let mut addrs: Vec<u16> = Vec::new();
    for ch in 0..n {
        lines.push(format!("accum0 = 0 + coeff[AUX_ADC_{ch}]*data[one]"));
        lines.push(format!("data[{ch}] = accum0"));
        addrs.push(ch);
    }
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    let words = crate::asm::assemble(&refs, &crate::asm::SymTab::with_constants())?;
    Ok((words, addrs))
}

/// Human-readable summary of a recovery.
pub fn describe(nodes: &[RecoveredNode]) -> String {
    let mut s = String::new();
    s.push_str(&format!("Recovered {} node(s) from observed param writes:\n", nodes.len()));
    for (i, n) in nodes.iter().enumerate() {
        match &n.kind {
            NodeKind::Biquad(b) => {
                let fc = b.fc_hz.map(|f| format!(" @ ~{}", fmt_hz(f))).unwrap_or_default();
                s.push_str(&format!(
                    "  #{i} addr {:<8} BIQUAD (filter/EQ) — {}{}  [DC {:+.1} dB, HF {:+.1} dB, order {}{}]\n",
                    n.addrs(),
                    b.shape,
                    fc,
                    b.gain_dc_db,
                    b.gain_nyquist_db,
                    b.order,
                    if b.ambiguous { ", AMBIGUOUS" } else { "" },
                ));
            }
            NodeKind::Gain { linear, db } => {
                s.push_str(&format!(
                    "  #{i} addr {:<8} GAIN/volume — {:.4}× ({:+.1} dB)\n",
                    n.addrs(),
                    linear,
                    db
                ));
            }
        }
    }
    s
}

fn fmt_hz(f: f64) -> String {
    if f >= 1000.0 {
        format!("{:.2} kHz", f / 1000.0)
    } else {
        format!("{:.0} Hz", f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filter::Biquad;

    fn params_from(coeffs: &[[f64; 5]], base: u16) -> Vec<Param> {
        let mut v = Vec::new();
        let mut a = base;
        for c in coeffs {
            for &x in c {
                v.push(Param { addr: a, value: x });
                a += 1;
            }
        }
        v
    }

    #[test]
    fn recovers_peaking_eq() {
        // A +6 dB peak at 1 kHz, Q=1.4 → to_adau → observe as 5 param writes → recover.
        let bq = Biquad::peaking(1000.0, 6.0, 1.4, FS);
        let ps = params_from(&[bq.to_adau()], 0);
        let nodes = recover(&ps);
        assert_eq!(nodes.len(), 1);
        match &nodes[0].kind {
            NodeKind::Biquad(info) => {
                assert!(info.shape.contains("peaking"), "shape={}", info.shape);
                let fc = info.fc_hz.expect("fc");
                assert!((fc - 1000.0).abs() < 250.0, "fc≈1kHz, got {fc}");
                assert!((info_peak_gain(&info.shape) - 6.0).abs() < 1.5, "gain≈6dB from {}", info.shape);
            }
            k => panic!("expected biquad, got {k:?}"),
        }
    }

    fn info_peak_gain(shape: &str) -> f64 {
        shape.trim_start_matches("peaking").trim().trim_end_matches(" dB").parse().unwrap_or(0.0)
    }

    #[test]
    fn recovers_lowpass_and_gain() {
        // A low-pass @ 500 Hz, then a lone gain coeff at a non-adjacent address.
        let lp = Biquad::lowpass(500.0, 0.707, FS);
        let mut ps = params_from(&[lp.to_adau()], 10); // addrs 10..=14
        ps.push(Param { addr: 20, value: 0.5 }); // a gain (−6 dB)
        let nodes = recover(&ps);
        assert_eq!(nodes.len(), 2, "one biquad + one gain");
        assert!(matches!(nodes[0].kind, NodeKind::Biquad(ref b) if b.shape.contains("low-pass")));
        match nodes[1].kind {
            NodeKind::Gain { db, .. } => assert!((db - (-6.02)).abs() < 0.2, "−6 dB, got {db}"),
            ref k => panic!("expected gain, got {k:?}"),
        }
    }

    /// Native multi-channel blocks declare each coefficient once for every channel, so Monitor
    /// sees one biquad per EQ band / crossover section whatever the channel count, in the order
    /// it already reads (`[b0,b1,b2,A1,A2]` for the EQ, `[b0,b1,A1,b2,A2]` for the crossover).
    #[test]
    fn native_multichannel_blocks_show_one_biquad_per_section() {
        use crate::native::{eq::Band, eq::BandType, Crossover, Equalizer, NativeBlock};
        use crate::schematic::{Boundary, Ic, PinRef};
        let eq = Equalizer {
            channels: 2,
            bands: vec![
                Band::new(BandType::Peaking, 1000.0, 6.0),
                Band::new(BandType::LowShelf, 100.0, -4.0),
                Band::new(BandType::ButterworthLowPass, 5000.0, 0.0),
            ],
            ..Equalizer::default()
        };
        let mut ic = Ic::new();
        let input = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
        let e = ic.add_native(NativeBlock::Eq(eq));
        let x = ic.add_native(NativeBlock::Crossover(Crossover::two_way(2)));
        for k in 1..=2 {
            ic.connect(PinRef { cell: input, pin: k }, PinRef { cell: e, pin: k });
            ic.connect(PinRef { cell: e, pin: k + 2 }, PinRef { cell: x, pin: k });
        }
        for k in 0..4 {
            let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: k });
            ic.connect(PinRef { cell: x, pin: k + 3 }, PinRef { cell: out, pin: 1 });
        }
        let p = crate::compile::compile_ic(&ic).unwrap();
        let ps: Vec<Param> = p.params.iter().map(|&(addr, v)| Param { addr, value: v.to_f64() }).collect();
        let nodes = recover(&ps);
        let shapes: Vec<String> = nodes
            .iter()
            .map(|n| match &n.kind {
                NodeKind::Biquad(b) => b.shape.clone(),
                NodeKind::Gain { db, .. } => format!("gain {db:.1} dB"),
            })
            .collect();
        // 3 EQ bands, then 2 + 2 Linkwitz-Riley sections.
        assert_eq!(shapes.len(), 7, "{shapes:?}");
        assert!(shapes[0].contains("peaking"), "{shapes:?}");
        assert!(shapes[2].contains("low-pass") && shapes[3].contains("low-pass"), "{shapes:?}");
        assert!(shapes[5].contains("high-pass") && shapes[6].contains("high-pass"), "{shapes:?}");
    }

    #[test]
    fn aux_adc_probe_assembles() {
        use crate::word::{mux, reg_dest, Word};
        let (prog, addrs) = aux_adc_probe_program(4).unwrap();
        assert_eq!(prog.len(), 1024, "padded to full program");
        assert_eq!(addrs, vec![0, 1, 2, 3]);
        // First instruction: accum0 = 0 + coeff[AUX_ADC_0 = 1557] * data[one = 8190].
        let w0 = Word::decode(prog[0]);
        assert_eq!(w0.reg_dest, reg_dest::ACCUM0);
        assert_eq!(w0.mux, mux::ZERO);
        assert_eq!(w0.coeff_addr, 1557, "AUX_ADC_0 coeff address");
        // Second: data[0] = accum0.
        let w1 = Word::decode(prog[1]);
        assert_eq!(w1.reg_dest, reg_dest::DATA);
        assert_eq!(w1.data_addr, 0);
        assert_eq!(w1.mux, mux::ACCUM0);
    }

    #[test]
    fn three_band_eq_cascade() {
        // Three stacked peaking bands in one contiguous run → three biquad sections.
        let bands = [
            Biquad::peaking(120.0, 4.0, 1.0, FS).to_adau(),
            Biquad::peaking(1000.0, -3.0, 2.0, FS).to_adau(),
            Biquad::high_shelf(8000.0, 5.0, 0.707, FS).to_adau(),
        ];
        let ps = params_from(&bands, 0);
        let nodes = recover(&ps);
        assert_eq!(nodes.len(), 3, "three biquad sections");
        assert!(nodes.iter().all(|n| matches!(n.kind, NodeKind::Biquad(_))));
    }
}
