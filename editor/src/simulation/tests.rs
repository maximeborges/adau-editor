//! Simulation-mode tests: rendering, the device path in simulation mode, GPIO switching, speed.

use super::*;
use sigma100::filter::{Biquad, FS_DEFAULT};

#[path = "diag.rs"]
mod diag;

fn test_app(tag: &str) -> (App, std::path::PathBuf) {
    let cfg = std::env::temp_dir().join(format!("adau-editor-test-sim-{tag}-{}", std::process::id()));
    std::env::set_var("XDG_CONFIG_HOME", &cfg);
    (App::new(), cfg)
}

fn add(app: &mut App, kind: Kind, x: f32) -> usize {
    app.add_node_at(kind, Pos2::new(x, 0.0));
    app.nodes.len() - 1
}

fn wire(app: &mut App, from: PinAddr, to: PinAddr) {
    app.wires.push(Wire { from, to, elbow: false, bend: None, route: Vec::new() });
}

/// In ch0 → EQ1940Single (`b`) → DAC0; returns the EQ node.
fn eq_chain(app: &mut App, b: &Biquad) -> usize {
    let i = add(app, Kind::In { mode: InMode::I2s }, 0.0);
    let e = add(app, Kind::Cell("EQ1940Single".into()), 200.0);
    let a = b.to_adau(); // [b0, b1, A1, b2, A2] → EQ1940Single's 0B1, 1B1, 2B1, 1A1, 2A1
    app.nodes[e].params = vec![a[0], a[1], a[3], a[2], a[4]];
    app.nodes[e].infer_controls();
    let o = add(app, Kind::Out { digout: 8 }, 400.0);
    wire(app, (i, 0), (e, 0));
    wire(app, (e, 0), (o, 0));
    e
}

/// A mono WAV of a sine at `f` Hz, -12 dBFS, 0.5 s, 48 kHz, 16-bit.
fn sine_wav(dir: &std::path::Path, f: f64) -> std::path::PathBuf {
    let path = dir.join(format!("sine{f}.wav"));
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(&path, spec).unwrap();
    for n in 0..24_000 {
        let x = 0.25 * (std::f64::consts::TAU * f * n as f64 / 48_000.0).sin();
        w.write_sample((x * 32767.0).round() as i16).unwrap();
    }
    w.finalize().unwrap();
    path
}

/// Peak of channel `ch` of a WAV over its second half.
fn wav_peak(path: &std::path::Path, ch: usize) -> f32 {
    let mut r = hound::WavReader::open(path).unwrap();
    let n = r.spec().channels as usize;
    let s: Vec<f32> = r.samples::<f32>().map(|x| x.unwrap()).collect();
    let frames = s.len() / n;
    (frames / 2..frames).map(|f| s[f * n + ch].abs()).fold(0.0, f32::max)
}

#[test]
fn file_through_an_eq_renders_its_frequency_response() {
    let (mut app, cfg) = test_app("eq");
    let b = Biquad::peaking(1000.0, 6.0, 1.0, FS_DEFAULT);
    eq_chain(&mut app, &b);
    app.compile();
    let prog = app.last.clone().expect("compiles");
    let dir = cfg.join("wav");
    std::fs::create_dir_all(&dir).unwrap();
    for f in [100.0, 1000.0, 5000.0] {
        let src = sine_wav(&dir, f);
        let mut c = SimConfig { loop_files: false, ..Default::default() };
        c.sources[0] = Source::File { path: src, channel: 0 };
        c.record = (0..OUTPUTS).map(|k| k == 8).collect();
        app.simulation.set_cfg(c);
        let out = dir.join(format!("out{f}.wav"));
        let (secs, chans) = app.render_simulation_to(&prog, &out).unwrap();
        assert!((secs - 0.5).abs() < 1e-3, "the file's length");
        assert_eq!(chans, vec![8]);
        let got = 20.0 * (wav_peak(&out, 0) as f64 / 0.25).log10();
        let want = sigma100::filter::response_db(&[b], f, FS_DEFAULT);
        assert!((got - want).abs() < 0.15, "{f} Hz: rendered {got:.2} dB, design {want:.2} dB");
    }
    let _ = std::fs::remove_dir_all(cfg);
}

/// Wait for the background download / flash job.
fn wait_flash(app: &mut App) {
    let t = std::time::Instant::now();
    while app.poll_flash() {
        assert!(t.elapsed().as_secs() < 20, "flash job timed out");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// DAC0's steady-state peak for a 1 kHz, 0.25 FS sine on input 0, run on the live board.
fn live_peak(app: &App) -> f64 {
    let board = &app.simulation.board;
    let mut n = 0usize;
    let mut peak = 0i64;
    board.process(
        9600,
        |_, ins| {
            ins[0] = sigma100::sim::word(0.25 * (std::f64::consts::TAU * 1000.0 * n as f64 / 48_000.0).sin());
            n += 1;
        },
        |k, out| {
            if k >= 4800 {
                peak = peak.max(out[8].abs());
            }
        },
    );
    peak as f64 / 8_388_608.0
}

/// Simulation mode: the download, a Live (safeload) parameter change and the program read-back
/// all go through the regular device path.
#[test]
fn simulation_mode_downloads_and_live_tunes_through_the_device_path() {
    let (mut app, cfg) = test_app("live");
    let e = eq_chain(&mut app, &Biquad::peaking(1000.0, 0.0, 1.0, FS_DEFAULT));
    app.set_simulation(true);
    assert!(matches!(app.connection, Connection::Sim(_)));
    assert!(app.meters_readable(), "the simulator serves data RAM to Meters");
    wait_flash(&mut app);
    assert!(app.simulation.board.lock().loaded, "{}", app.status);
    let base = app.live_pushed.clone().expect("download sets the Live baseline");
    let flat = live_peak(&app);
    assert!((flat - 0.25).abs() < 0.005, "{flat}");
    // A coefficient edit, pushed as Live does (param diff → safeload).
    let a = Biquad::peaking(1000.0, 6.0, 1.0, FS_DEFAULT).to_adau();
    app.nodes[e].params = vec![a[0], a[1], a[3], a[2], a[4]];
    app.compile();
    let cand = app.last.clone().unwrap();
    assert!(cand.same_layout(&base), "a coefficient-only change");
    let diff = cand.param_diff(&base);
    let core = app.hw.core_control() as u16;
    with_device(&app.dev, &app.connection, |d| d.safeload_param_words(&cand.safeload_batches(&diff), core))
        .unwrap();
    let boosted = live_peak(&app);
    assert!((20.0 * (boosted / flat).log10() - 6.0).abs() < 0.2, "{flat} → {boosted}");
    // The connect-time program read-back recognises the running program.
    let words = with_device(&app.dev, &app.connection, |d| d.read_program_words(1024)).unwrap();
    let w0 = cand.program[0].to_be_bytes();
    assert_eq!(words[0], [w0[3], w0[4], w0[5], w0[6], w0[7]]);
    app.set_simulation(false);
    assert!(!matches!(app.connection, Connection::Sim(_)));
    assert!(!app.meters_readable(), "a board's data RAM isn't readable: no Meters");
    let _ = std::fs::remove_dir_all(cfg);
}

/// The GPIO-switched example: MP2 low plays full range (no sub), MP2 high the 2-way split.
#[test]
fn a_gpio_pin_switches_the_cases_in_the_rendered_output() {
    let (mut app, cfg) = test_app("gpio");
    crate::demos::gpio_two_way_switch(&mut app);
    app.compile();
    let prog = app.last.clone().expect("compiles");
    let mut c = SimConfig { loop_files: false, ..Default::default() };
    c.sources[0] = Source::Sine { freq: 50.0, level_db: -12.0 };
    c.sources[1] = Source::Sine { freq: 50.0, level_db: -12.0 };
    c.record = (0..OUTPUTS).map(|k| k == 8 || k == 10).collect();
    app.simulation.set_cfg(c);
    app.simulation.panel().render_secs = 1.0;
    let dir = cfg.join("wav");
    std::fs::create_dir_all(&dir).unwrap();
    let mut peaks = Vec::new();
    for high in [false, true] {
        app.simulation.panel().gpio[2] = high;
        let out = dir.join(format!("mp2_{high}.wav"));
        app.render_simulation_to(&prog, &out).unwrap();
        peaks.push((wav_peak(&out, 0), wav_peak(&out, 1)));
    }
    let ((l_full, sub_full), (l_2way, sub_2way)) = (peaks[0], peaks[1]);
    assert!((l_full - 0.25).abs() < 0.01, "full range: L passes the 50 Hz sine ({l_full})");
    assert!(sub_full < 1e-4, "full range: the sub is silent ({sub_full})");
    assert!(l_2way < 0.05, "2-way: L is high-passed at 100 Hz ({l_2way})");
    assert!(sub_2way > 0.15, "2-way: the sub carries the lows ({sub_2way})");
    let _ = std::fs::remove_dir_all(cfg);
}

/// Real-time factor of the simulation thread's work on the shipped examples (printed, never
/// fails on speed: CI machines vary).
#[test]
fn real_time_factor() {
    let (mut app, cfg) = test_app("rtf");
    crate::demos::gpio_two_way_switch(&mut app);
    app.compile();
    let prog = app.last.clone().unwrap();
    let board = SimBoard::new();
    board.download(&prog, &app.hw);
    let c = SimConfig { sources: vec![Source::White { level_db: -20.0 }; INPUTS], ..Default::default() };
    let t = std::time::Instant::now();
    let frames = 48_000;
    runtime::render(&board, &c, 48_000, frames).unwrap();
    let rtf = 1.0 / t.elapsed().as_secs_f64();
    println!("gpio_2way_switch ({} instructions): {rtf:.1}x real time", board.lock().sim.instructions());
    let _ = std::fs::remove_dir_all(cfg);
}

/// Meters in simulation mode: the switch's generated lookup tap reads back the case the
/// simulated GPIO pin selects, and lights it as Live (as a board's readback would).
#[test]
fn meters_light_the_case_the_simulated_pin_selects() {
    let (mut app, cfg) = test_app("meters");
    crate::demos::gpio_two_way_switch(&mut app);
    let s = app.nodes.iter().position(|n| n.switch.is_some()).expect("a switch");
    app.set_simulation(true);
    wait_flash(&mut app);
    for (high, case) in [(true, 1usize), (false, 0)] {
        app.simulation.panel().gpio[2] = high;
        app.simulation.apply_board();
        app.simulation.board.process(64, |_, _| {}, |_, _| {});
        let prog = app.last.clone().unwrap();
        let pts = prog.readback_points().to_vec();
        let addrs: Vec<u16> = pts.iter().map(|p| p.addr).collect();
        let words = with_device(&app.dev, &app.connection, |d| d.read_words(&addrs)).unwrap();
        app.meter_vals.clear();
        for (p, w) in pts.iter().zip(words) {
            app.meter_vals.insert((p.cell_id, p.pin), compile::CompiledProgram::decode_readback(w));
        }
        assert_eq!(app.lit_case(s), Some((case, Lit::Live)), "MP2 high = {high}");
    }
    let _ = std::fs::remove_dir_all(cfg);
}

/// What a device playing `prog` for `seconds` hears through the live path (simulation thread →
/// output ring → the device callback a cpal stream runs), pulling `period`-frame callbacks in real
/// time from a plain thread: no UI frame runs at all. Returns the interleaved stereo frames and
/// the samples dropped.
fn live_play(
    prog: &compile::CompiledProgram,
    hw: &HardwareConfig,
    cfg: SimConfig,
    period: usize,
    seconds: f64,
) -> (Vec<f32>, u64) {
    let board = SimBoard::new();
    board.download(prog, hw);
    let shared = Arc::new(runtime::Shared::default());
    *shared.cfg.lock().unwrap() = cfg;
    let (sink, mut feed) = runtime::out_ring(48_000, 2, 1024, shared.underruns_counter());
    let io = AudioIo { out: Some(sink), input: None, direct: false };
    let rt = Runtime::start(
        board,
        shared.clone(),
        48_000,
        io,
        Vec::new(),
        None,
        Arc::new(Mutex::new(ClipCache::default())),
    );
    let start = std::time::Instant::now();
    let mut got = Vec::new();
    let mut played = 0usize;
    while (played as f64) < seconds * 48_000.0 {
        let mut buf = vec![0f32; period * 2];
        feed.fill(&mut buf);
        got.extend_from_slice(&buf);
        played += period;
        let due = start + std::time::Duration::from_secs_f64(played as f64 / 48_000.0);
        if let Some(d) = due.checked_duration_since(std::time::Instant::now()) {
            std::thread::sleep(d);
        }
    }
    drop(rt);
    let dropped = shared.underruns.load(std::sync::atomic::Ordering::Relaxed);
    (got, dropped)
}

/// The live path plays exactly what the offline render computes (sample for sample, both
/// channels, nothing dropped), for a small device period and for a large one (some ALSA /
/// PipeWire devices hand out callbacks of thousands of frames) — the 2-way example, 1 kHz in.
#[test]
#[ignore = "real time against the wall clock: drops samples on loaded machines (shared CI runners); \
            the pre-push hook runs it"]
fn live_path_plays_what_the_offline_render_does() {
    let (mut app, cfg) = test_app("livepath");
    crate::demos::gpio_two_way_switch(&mut app);
    let prog = app.compile_program().unwrap();
    let mut c = SimConfig::default();
    c.sources[0] = Source::Sine { freq: 1000.0, level_db: -12.0 };
    c.sources[1] = Source::Sine { freq: 1000.0, level_db: -12.0 };
    let board = SimBoard::new();
    board.download(&prog, &app.hw);
    let off = runtime::render(&board, &c, 48_000, 48_000).unwrap();
    for period in [256usize, 4800] {
        let (live, dropped) = live_play(&prog, &app.hw, c.clone(), period, 0.6);
        assert_eq!(dropped, 0, "period {period}: nothing dropped");
        // Playback opens with silence until the first whole callback is queued, then the
        // simulation's frames follow without a gap.
        let lead = (0..live.len() / 2).find(|&f| live[2 * f] != 0.0).expect("sound") - 1;
        let frames = live.len() / 2 - lead;
        for f in 1..frames.min(off.len()) {
            let (l, r) = (live[2 * (lead + f)], live[2 * (lead + f) + 1]);
            assert_eq!((l, r), (off[f][8], off[f][9]), "period {period}: frame {f}");
        }
        let x: Vec<f32> = (lead + 4800..live.len() / 2).map(|f| live[2 * f]).collect();
        let (amp, res) = diag::tone_quality(&x, 1000.0, 48_000.0);
        assert!((amp - 0.2512).abs() < 1e-3 && res < 1e-4, "period {period}: {amp} / {res}");
    }
    let _ = std::fs::remove_dir_all(cfg);
}

/// The PipeWire / JACK path without a server: the input ring carries one sample per DSP input
/// channel (as the process callback writes it) and the output ring returns every `digout` channel
/// on its own port (`AudioIo::direct`). In ch0 → EQ (flat) → DAC0: DAC0's port carries input 0,
/// every other port is silent.
#[test]
fn port_rings_carry_each_channel_on_its_own_port() {
    let (mut app, cfg) = test_app("ports");
    eq_chain(&mut app, &Biquad::peaking(1000.0, 0.0, 1.0, FS_DEFAULT));
    app.set_simulation(true);
    wait_flash(&mut app);
    let mut c = app.simulation.cfg();
    c.sources[0] = Source::SystemIn { channel: 0 };
    app.simulation.set_cfg(c);
    let frames = 4096;
    let (mut to_sim, sim_in) = rtrb::RingBuffer::<f32>::new(frames * INPUTS);
    let (sim_out, mut from_sim) = rtrb::RingBuffer::<f32>::new(frames * OUTPUTS);
    for i in 0..frames {
        for k in 0..INPUTS {
            let x = if k == 0 { 0.25 * (i as f32 * 0.05).sin() } else { 0.5 };
            to_sim.push(x).unwrap();
        }
    }
    // Nothing drains the output here: let the simulation queue (almost) the whole ring.
    let out = runtime::OutSink {
        ring: sim_out,
        channels: OUTPUTS,
        callback_frames: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        min_fill: frames,
    };
    let io = AudioIo { out: Some(out), input: Some((sim_in, INPUTS)), direct: true };
    let rt = Runtime::start(
        app.simulation.board.clone(),
        app.simulation.shared.clone(),
        48_000,
        io,
        Vec::new(),
        None,
        app.simulation.clips.clone(),
    );
    let t0 = std::time::Instant::now();
    while from_sim.slots() < 2048 * OUTPUTS && t0.elapsed() < std::time::Duration::from_secs(10) {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    drop(rt);
    let got: Vec<f32> = std::iter::from_fn(|| from_sim.pop().ok()).collect();
    assert!(got.len() >= 2048 * OUTPUTS && got.len().is_multiple_of(OUTPUTS), "{}", got.len());
    let peak = |k: usize| got.chunks(OUTPUTS).skip(256).map(|f| f[k].abs()).fold(0.0, f32::max);
    assert!((peak(8) - 0.25).abs() < 0.01, "DAC0 port = input 0 through the flat EQ: {}", peak(8));
    for k in (0..OUTPUTS).filter(|&k| k != 8) {
        assert_eq!(peak(k), 0.0, "{} port is silent", OUTPUT_NAMES[k]);
    }
    app.set_simulation(false);
    let _ = std::fs::remove_dir_all(cfg);
}

/// Audio handles stay on the thread that opened them and go when their key is dropped there.
#[test]
fn kept_audio_lives_until_its_key_drops_on_its_thread() {
    struct Flag(Arc<std::sync::atomic::AtomicBool>);
    impl Drop for Flag {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let kept = runtime::KeptAudio::keep(vec![Box::new(Flag(dropped.clone()))]);
    assert!(kept.alive());
    assert!(!dropped.load(Ordering::SeqCst));
    drop(kept);
    assert!(dropped.load(Ordering::SeqCst));
}
