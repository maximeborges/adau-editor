//! Simulation input sources: test signals, audio files (decoded once and resampled to the DSP's
//! rate) and the system audio input.

use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What feeds one DSP input channel.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Source {
    Silence,
    Sine {
        freq: f32,
        level_db: f32,
    },
    /// Logarithmic sweep from `f0` to `f1` over `seconds`, repeated.
    Sweep {
        f0: f32,
        f1: f32,
        seconds: f32,
        level_db: f32,
    },
    White {
        level_db: f32,
    },
    Pink {
        level_db: f32,
    },
    /// One full-level sample every `period_s` seconds.
    Impulse {
        period_s: f32,
        level_db: f32,
    },
    /// Channel `channel` of an audio file (WAV, FLAC, MP3, Ogg Vorbis).
    File {
        path: PathBuf,
        channel: usize,
    },
    /// Channel `channel` of the system audio input.
    SystemIn {
        channel: usize,
    },
}

impl Source {
    pub(crate) const KINDS: [&'static str; 8] =
        ["Silence", "Sine", "Sweep", "White noise", "Pink noise", "Impulse", "Audio file", "System input"];

    pub(crate) fn kind(&self) -> usize {
        match self {
            Source::Silence => 0,
            Source::Sine { .. } => 1,
            Source::Sweep { .. } => 2,
            Source::White { .. } => 3,
            Source::Pink { .. } => 4,
            Source::Impulse { .. } => 5,
            Source::File { .. } => 6,
            Source::SystemIn { .. } => 7,
        }
    }

    /// The default source of kind `k` (index into [`Source::KINDS`]).
    pub(crate) fn of_kind(k: usize) -> Source {
        match k {
            1 => Source::Sine { freq: 1000.0, level_db: -12.0 },
            2 => Source::Sweep { f0: 20.0, f1: 20_000.0, seconds: 10.0, level_db: -12.0 },
            3 => Source::White { level_db: -20.0 },
            4 => Source::Pink { level_db: -20.0 },
            5 => Source::Impulse { period_s: 1.0, level_db: 0.0 },
            6 => Source::File { path: PathBuf::new(), channel: 0 },
            7 => Source::SystemIn { channel: 0 },
            _ => Source::Silence,
        }
    }
}

fn db_to_amp(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// A decoded audio file at the simulation rate.
pub(crate) struct Clip {
    /// Samples per channel (all channels the same length).
    pub(crate) channels: Vec<Vec<f32>>,
}

impl Clip {
    pub(crate) fn frames(&self) -> usize {
        self.channels.first().map_or(0, Vec::len)
    }
}

/// Linear-interpolation resampling of `x` from `from` Hz to `to` Hz. Good enough to audition a
/// design; it attenuates near Nyquist and aliases a little when downsampling (no anti-alias filter).
pub(crate) fn resample(x: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || x.is_empty() {
        return x.to_vec();
    }
    let ratio = from as f64 / to as f64;
    let n = ((x.len() as f64) / ratio).floor() as usize;
    (0..n)
        .map(|i| {
            let t = i as f64 * ratio;
            let k = t as usize;
            let f = (t - k as f64) as f32;
            let a = x[k];
            let b = x.get(k + 1).copied().unwrap_or(a);
            a + (b - a) * f
        })
        .collect()
}

/// Decode an audio file into per-channel samples at `rate` Hz.
pub(crate) fn load_clip(path: &Path, rate: u32) -> Result<Clip, String> {
    let (channels, file_rate) = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav")) {
        decode_wav(path)?
    } else {
        decode_symphonia(path)?
    };
    if channels.is_empty() || channels[0].is_empty() {
        return Err(format!("{}: no audio", path.display()));
    }
    Ok(Clip { channels: channels.iter().map(|c| resample(c, file_rate, rate)).collect() })
}

fn decode_wav(path: &Path) -> Result<(Vec<Vec<f32>>, u32), String> {
    let mut r = hound::WavReader::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let spec = r.spec();
    let nch = spec.channels.max(1) as usize;
    let interleaved: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().collect::<Result<_, _>>(),
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1i64 << (spec.bits_per_sample.clamp(1, 32) - 1)) as f32;
            r.samples::<i32>().map(|s| s.map(|v| v as f32 * scale)).collect::<Result<_, _>>()
        }
    }
    .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((deinterleave(&interleaved, nch), spec.sample_rate))
}

fn deinterleave(x: &[f32], nch: usize) -> Vec<Vec<f32>> {
    (0..nch).map(|c| x.iter().skip(c).step_by(nch).copied().collect()).collect()
}

fn decode_symphonia(path: &Path) -> Result<(Vec<Vec<f32>>, u32), String> {
    use symphonia::core::codecs::audio::AudioDecoderOptions;
    use symphonia::core::formats::probe::Hint;
    use symphonia::core::formats::{FormatOptions, TrackType};
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    let err = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let file = std::fs::File::open(path).map_err(|e| err(&e))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let mut format = symphonia::default::get_probe()
        .probe(&hint, mss, FormatOptions::default(), MetadataOptions::default())
        .map_err(|e| err(&e))?;
    let track = format.default_track(TrackType::Audio).ok_or_else(|| err(&"no audio track"))?;
    let track_id = track.id;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .cloned()
        .ok_or_else(|| err(&"no audio parameters"))?;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&params, &AudioDecoderOptions::default())
        .map_err(|e| err(&e))?;
    let mut rate = params.sample_rate.unwrap_or(48_000);
    let mut out: Vec<Vec<f32>> = Vec::new();
    let mut planar: Vec<Vec<f32>> = Vec::new();
    while let Ok(Some(packet)) = format.next_packet() {
        if packet.track_id != track_id {
            continue;
        }
        let Ok(buf) = decoder.decode(&packet) else { continue };
        rate = buf.spec().rate();
        buf.copy_to_vecs_planar::<f32>(&mut planar);
        if out.len() < planar.len() {
            out.resize(planar.len(), Vec::new());
        }
        for (o, p) in out.iter_mut().zip(&planar) {
            o.extend_from_slice(p);
        }
    }
    Ok((out, rate))
}

/// A running source: produces one sample per call.
pub(crate) struct Gen {
    src: Source,
    rate: f32,
    n: u64,
    phase: f64,
    rng: u64,
    pink: [f32; 7],
    clip: Option<Arc<Clip>>,
    /// Restart a file at its end (else silence after it).
    pub(crate) looping: bool,
}

impl Gen {
    pub(crate) fn new(src: Source, rate: u32, clip: Option<Arc<Clip>>, looping: bool, seed: u64) -> Gen {
        Gen {
            src,
            rate: rate as f32,
            n: 0,
            phase: 0.0,
            rng: 0x9E37_79B9_7F4A_7C15 ^ seed.wrapping_mul(0x2545_F491_4F6C_DD1D),
            pink: [0.0; 7],
            clip,
            looping,
        }
    }

    /// The source plays an audio file.
    pub(crate) fn is_file(&self) -> bool {
        matches!(self.src, Source::File { .. })
    }

    /// The source is an audio file that has played to its end (and doesn't loop).
    pub(crate) fn finished(&self) -> bool {
        matches!(self.src, Source::File { .. })
            && !self.looping
            && self.clip.as_ref().is_none_or(|c| self.n as usize >= c.frames())
    }

    fn white(&mut self) -> f32 {
        // xorshift64*
        self.rng ^= self.rng >> 12;
        self.rng ^= self.rng << 25;
        self.rng ^= self.rng >> 27;
        let r = self.rng.wrapping_mul(0x2545_F491_4F6C_DD1D);
        // 24 random bits → [-1, 1).
        (r >> 40) as f32 / (1u64 << 23) as f32 - 1.0
    }

    /// The next sample; `sys_in` is this frame's system-input sample for the source's channel.
    pub(crate) fn next(&mut self, sys_in: &[f32]) -> f32 {
        let n = self.n;
        self.n += 1;
        match self.src.clone() {
            Source::Silence => 0.0,
            Source::Sine { freq, level_db } => {
                let v = (self.phase * std::f64::consts::TAU).sin() as f32;
                self.phase = (self.phase + freq as f64 / self.rate as f64).fract();
                v * db_to_amp(level_db)
            }
            Source::Sweep { f0, f1, seconds, level_db } => {
                let len = (seconds.max(0.1) * self.rate) as u64;
                let t = (n % len) as f64 / len as f64;
                let (f0, f1) = (f0.max(1.0) as f64, f1.max(1.0) as f64);
                let f = f0 * (f1 / f0).powf(t);
                if n.is_multiple_of(len) {
                    self.phase = 0.0;
                }
                let v = (self.phase * std::f64::consts::TAU).sin() as f32;
                self.phase = (self.phase + f / self.rate as f64).fract();
                v * db_to_amp(level_db)
            }
            Source::White { level_db } => self.white() * db_to_amp(level_db),
            Source::Pink { level_db } => {
                // Paul Kellet's refined pink filter over white noise.
                let w = self.white();
                let b = &mut self.pink;
                b[0] = 0.99886 * b[0] + w * 0.0555179;
                b[1] = 0.99332 * b[1] + w * 0.0750759;
                b[2] = 0.96900 * b[2] + w * 0.153852;
                b[3] = 0.86650 * b[3] + w * 0.3104856;
                b[4] = 0.55000 * b[4] + w * 0.5329522;
                b[5] = -0.7616 * b[5] - w * 0.0168980;
                let out = b[0] + b[1] + b[2] + b[3] + b[4] + b[5] + b[6] + w * 0.5362;
                b[6] = w * 0.115926;
                out * 0.11 * db_to_amp(level_db)
            }
            Source::Impulse { period_s, level_db } => {
                let p = ((period_s.max(0.001) * self.rate) as u64).max(1);
                if n.is_multiple_of(p) {
                    db_to_amp(level_db)
                } else {
                    0.0
                }
            }
            Source::File { channel, .. } => {
                let Some(c) = &self.clip else { return 0.0 };
                let len = c.frames();
                if len == 0 {
                    return 0.0;
                }
                let k = if self.looping { n as usize % len } else { n as usize };
                c.channels
                    .get(channel.min(c.channels.len() - 1))
                    .and_then(|ch| ch.get(k))
                    .copied()
                    .unwrap_or(0.0)
            }
            Source::SystemIn { channel } => sys_in.get(channel).copied().unwrap_or(0.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generators_have_their_level_and_frequency() {
        let rate = 48_000;
        let mut g = Gen::new(Source::Sine { freq: 1000.0, level_db: -6.0 }, rate, None, false, 0);
        let x: Vec<f32> = (0..4800).map(|_| g.next(&[])).collect();
        let peak = x.iter().fold(0f32, |m, v| m.max(v.abs()));
        assert!((peak - 0.501).abs() < 0.01, "{peak}");
        // 1 kHz: 10 cycles in 10 ms = 20 zero crossings.
        let zc = x[..480].windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
        assert!((9..=11).contains(&zc), "{zc}");
        let mut w = Gen::new(Source::White { level_db: 0.0 }, rate, None, false, 1);
        let n: Vec<f32> = (0..10_000).map(|_| w.next(&[])).collect();
        assert!(n.iter().all(|v| v.abs() <= 1.0));
        assert!(n.iter().map(|v| v.abs()).sum::<f32>() / 10_000.0 > 0.3, "white noise is not silence");
        let mut imp = Gen::new(Source::Impulse { period_s: 0.01, level_db: 0.0 }, rate, None, false, 0);
        let i: Vec<f32> = (0..1000).map(|_| imp.next(&[])).collect();
        assert_eq!(i.iter().filter(|&&v| v > 0.5).count(), 3, "every 480 samples: 0, 480, 960");
    }

    #[test]
    fn resampling_keeps_duration() {
        let x: Vec<f32> = (0..44_100).map(|i| (i as f32 / 100.0).sin()).collect();
        assert_eq!(resample(&x, 44_100, 48_000).len(), 48_000);
        assert_eq!(resample(&x, 48_000, 48_000).len(), 44_100);
    }

    #[test]
    fn wav_files_load_and_play() {
        let dir = std::env::temp_dir().join(format!("adau-sim-src-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.wav");
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 24_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(&path, spec).unwrap();
        for i in 0..2400 {
            w.write_sample((i % 100) as i16 * 100).unwrap();
            w.write_sample(-1000i16).unwrap();
        }
        w.finalize().unwrap();
        let clip = Arc::new(load_clip(&path, 48_000).unwrap());
        assert_eq!(clip.channels.len(), 2);
        assert_eq!(clip.frames(), 4800, "resampled to 48 kHz");
        let mut g = Gen::new(Source::File { path, channel: 1 }, 48_000, Some(clip), false, 0);
        assert!((g.next(&[]) + 1000.0 / 32768.0).abs() < 1e-6);
        for _ in 0..4800 {
            g.next(&[]);
        }
        assert!(g.finished());
        assert_eq!(g.next(&[]), 0.0);
        let _ = std::fs::remove_dir_all(dir);
    }
}
