//! Diagnostics for the simulation's sound (run on demand: `cargo test -p adau-editor diag -- --ignored --nocapture`).

use super::*;

/// Amplitude of the `f` Hz component of `x` and the RMS of what's left after removing it (least
/// squares fit of a sine + cosine): a SINAD-like quality measure.
pub(crate) fn tone_quality(x: &[f32], f: f64, rate: f64) -> (f64, f64) {
    let (mut sc, mut cc, mut ss, mut sx, mut cx) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (i, &v) in x.iter().enumerate() {
        let (s, c) = (std::f64::consts::TAU * f * i as f64 / rate).sin_cos();
        sc += s * c;
        cc += c * c;
        ss += s * s;
        sx += s * v as f64;
        cx += c * v as f64;
    }
    let det = ss * cc - sc * sc;
    let a = (sx * cc - cx * sc) / det;
    let b = (cx * ss - sx * sc) / det;
    let mut r = 0.0;
    for (i, &v) in x.iter().enumerate() {
        let (s, c) = (std::f64::consts::TAU * f * i as f64 / rate).sin_cos();
        let e = v as f64 - (a * s + b * c);
        r += e * e;
    }
    ((a * a + b * b).sqrt(), (r / x.len().max(1) as f64).sqrt())
}

#[test]
#[ignore]
fn diag_sound_quality() {
    use sigma100::optimise::CompilerMode;
    type Build = fn(&mut App);
    let builds: [(&str, Build); 4] = [
        ("gain", |app| {
            let i = add(app, Kind::In { mode: InMode::I2s }, 0.0);
            let g = add(app, Kind::Cell("Gain1940AlgNS".into()), 200.0);
            let o = add(app, Kind::Out { digout: 8 }, 400.0);
            wire(app, (i, 0), (g, 0));
            wire(app, (g, 0), (o, 0));
        }),
        ("eq", |app| {
            eq_chain(app, &Biquad::peaking(1000.0, 0.0, 1.0, FS_DEFAULT));
        }),
        ("2way", crate::demos::gpio_two_way_switch),
        ("srcsel", crate::demos::gpio_source_select),
    ];
    for (name, build) in builds {
        for mode in [CompilerMode::Compatible, CompilerMode::Optimised] {
            let (mut app, cfg) = test_app(&format!("diag-{name}"));
            build(&mut app);
            app.compiler = mode;
            app.compile();
            let prog = app.compile_program().expect("compiles");
            let board = SimBoard::new();
            board.download(&prog, &app.hw);
            let mut c = SimConfig::default();
            for src in c.sources.iter_mut().take(INPUTS) {
                *src = Source::Sine { freq: 1000.0, level_db: -12.0 };
            }
            let data = runtime::render(&board, &c, 48_000, 48_000).unwrap();
            for ch in [8usize, 9, 10] {
                let x: Vec<f32> = data[24_000..].iter().map(|f| f[ch]).collect();
                let (amp, res) = tone_quality(&x, 1000.0, 48_000.0);
                println!("{name:7} {mode:?} render {}: amp {amp:.4} residual {res:.6}", OUTPUT_NAMES[ch]);
            }
            let _ = std::fs::remove_dir_all(cfg);
        }
    }
}

#[test]
#[ignore]
fn diag_file_decoding() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/diag");
    for f in ["s.flac", "s.mp3", "s.ogg", "s24.wav"] {
        let p = dir.join(f);
        match sources::load_clip(&p, 48_000) {
            Ok(c) => {
                for (k, ch) in c.channels.iter().enumerate() {
                    let x = &ch[ch.len() / 4..ch.len() / 2];
                    let (amp, res) = tone_quality(x, 1000.0, 48_000.0);
                    println!("{f} ch{k}: {} frames, amp {amp:.4} residual {res:.6}", ch.len());
                }
            }
            Err(e) => println!("{f}: {e}"),
        }
    }
}

/// Callback sizes cpal's ALSA backend hands out on the null device ("Discard all samples": plays
/// nothing), with our fixed-period request and with the device's default.
#[test]
#[ignore]
fn diag_null_device_callbacks() {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    let host = cpal::default_host();
    let Some(dev) =
        host.output_devices().unwrap().find(|d| d.id().is_ok_and(|i| i.to_string() == "alsa:null"))
    else {
        println!("no alsa:null device");
        return;
    };
    for bs in [cpal::BufferSize::Fixed(512), cpal::BufferSize::Default] {
        let max = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let m = max.clone();
        let cfg = cpal::StreamConfig { channels: 2, sample_rate: 48_000, buffer_size: bs };
        let s = dev
            .build_output_stream(
                cfg,
                move |d: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    m.fetch_max(d.len() / 2, std::sync::atomic::Ordering::Relaxed);
                    d.fill(0.0);
                },
                |e| println!("err {e}"),
                None,
            )
            .unwrap();
        s.play().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(400));
        drop(s);
        println!("{bs:?}: largest callback {} frames", max.load(std::sync::atomic::Ordering::Relaxed));
    }
}

/// Real-time factor (this build's profile) of the 2-way example with every input on an audio file.
#[test]
#[ignore]
fn diag_file_source_speed() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/diag");
    let (mut app, cfg) = test_app("diag-speed");
    crate::demos::gpio_two_way_switch(&mut app);
    let prog = app.compile_program().unwrap();
    let board = SimBoard::new();
    board.download(&prog, &app.hw);
    let mut c = SimConfig::default();
    for (k, src) in c.sources.iter_mut().enumerate().take(INPUTS) {
        *src = Source::File { path: dir.join("s.flac"), channel: k % 2 };
    }
    runtime::render(&board, &c, 48_000, 4800).unwrap(); // decode once (cached per render? no: warm up)
    let t = std::time::Instant::now();
    runtime::render(&board, &c, 48_000, 96_000).unwrap();
    println!("files on all inputs: {:.1}x real time", 2.0 / t.elapsed().as_secs_f64());
    let _ = std::fs::remove_dir_all(cfg);
}

#[test]
#[ignore = "diagnostic; needs the private adau-editor-re repo (ADAU_RE_DIR)"]
fn diag_reference_2_1() {
    let (mut app, cfg) = test_app("diag-reference-2-1");
    app.import_dspproj(crate::re_testdata::path("dspproj/factory_board.dspproj"));
    for mode in [sigma100::optimise::CompilerMode::Compatible, sigma100::optimise::CompilerMode::Optimised] {
        app.compiler = mode;
        let prog = app.compile_program().unwrap();
        let board = SimBoard::new();
        board.download(&prog, &app.hw);
        let mut c = SimConfig::default();
        for src in c.sources.iter_mut().take(INPUTS) {
            *src = Source::Sine { freq: 1000.0, level_db: -12.0 };
        }
        let data = runtime::render(&board, &c, 48_000, 48_000).unwrap();
        for ch in [8usize, 9, 10, 11] {
            let x: Vec<f32> = data[24_000..].iter().map(|f| f[ch]).collect();
            let (amp, res) = tone_quality(&x, 1000.0, 48_000.0);
            let pk = x.iter().fold(0f32, |m, v| m.max(v.abs()));
            println!("ref2.1 {mode:?} {}: amp {amp:.4} residual {res:.6} peak {pk:.4}", OUTPUT_NAMES[ch]);
        }
    }
    let _ = std::fs::remove_dir_all(cfg);
}
