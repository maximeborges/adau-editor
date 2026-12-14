//! The simulation's audio side: a thread that runs the simulated board in blocks, feeding its inputs
//! from the sources and sending its outputs to the system audio output (cpal, through a lock-free
//! ring buffer), a WAV recording, the meters and the scope. Also the offline renderer.

use super::sources::{load_clip, Clip, Gen, Source};
use sigma100::simdev::{SimBoard, INPUTS, OUTPUTS};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Frames per simulation block.
const BLOCK: usize = 256;
/// Samples kept per output for the scope / spectrum.
pub(crate) const SCOPE_LEN: usize = 4096;
const FS: f32 = 8_388_608.0;

/// How the simulation is wired (edited in the panel; the thread picks changes up between blocks).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SimConfig {
    /// Per serial / ADC input channel.
    pub(crate) sources: Vec<Source>,
    /// Per `digout` channel: the system-output channel it plays on (None = not played).
    pub(crate) play: Vec<Option<u16>>,
    /// Per `digout` channel: recorded into the WAV file while recording.
    pub(crate) record: Vec<bool>,
    /// Audio files restart at their end.
    pub(crate) loop_files: bool,
}

impl Default for SimConfig {
    fn default() -> Self {
        let mut play = vec![None; OUTPUTS];
        play[8] = Some(0); // DAC0 → left
        play[9] = Some(1); // DAC1 → right
        let mut record = vec![false; OUTPUTS];
        record[8] = true;
        record[9] = true;
        SimConfig { sources: vec![Source::Silence; INPUTS], play, record, loop_files: true }
    }
}

/// Levels and the scope history, written by the simulation thread.
pub(crate) struct Meters {
    /// Peak |x| per input / output since the UI last read it.
    pub(crate) in_peak: [f32; INPUTS],
    pub(crate) out_peak: [f32; OUTPUTS],
    /// The last [`SCOPE_LEN`] samples of every output (ring, `scope_pos` = next write).
    pub(crate) scope: Vec<Vec<f32>>,
    pub(crate) scope_pos: usize,
}

impl Default for Meters {
    fn default() -> Self {
        Meters {
            in_peak: [0.0; INPUTS],
            out_peak: [0.0; OUTPUTS],
            scope: vec![vec![0.0; SCOPE_LEN]; OUTPUTS],
            scope_pos: 0,
        }
    }
}

impl Meters {
    /// Output `ch`'s scope history, oldest first.
    pub(crate) fn history(&self, ch: usize) -> Vec<f32> {
        let s = &self.scope[ch];
        s[self.scope_pos..].iter().chain(&s[..self.scope_pos]).copied().collect()
    }
}

/// State shared between the UI and the simulation thread.
#[derive(Default)]
pub(crate) struct Shared {
    pub(crate) cfg: Mutex<SimConfig>,
    pub(crate) meters: Mutex<Meters>,
    /// Frames simulated since Play.
    pub(crate) frames: AtomicU64,
    /// Processing time / real time, ×1000.
    pub(crate) load_milli: AtomicU32,
    /// Every audio-file source has ended (non-looping).
    pub(crate) files_done: AtomicBool,
    /// Output samples dropped because the audio device didn't keep up (or vice versa).
    pub(crate) underruns: Arc<AtomicU64>,
    pub(crate) error: Mutex<Option<String>>,
    stop: AtomicBool,
}

impl Shared {
    fn set_error(&self, e: String) {
        *self.error.lock().unwrap_or_else(|p| p.into_inner()) = Some(e);
    }

    /// The dropped-sample counter, shared with an audio callback.
    pub(crate) fn underruns_counter(&self) -> Arc<AtomicU64> {
        self.underruns.clone()
    }
}

/// Decoded audio files, by path and rate (kept across Play / Stop).
#[derive(Default)]
pub(crate) struct ClipCache(HashMap<(PathBuf, u32), Arc<Clip>>);

impl ClipCache {
    pub(crate) fn get(&mut self, path: &Path, rate: u32) -> Result<Arc<Clip>, String> {
        if let Some(c) = self.0.get(&(path.to_path_buf(), rate)) {
            return Ok(c.clone());
        }
        let c = Arc::new(load_clip(path, rate)?);
        self.0.insert((path.to_path_buf(), rate), c.clone());
        Ok(c)
    }
}

/// The generators for `cfg` (files decoded through `cache`; a file that can't load is silent and
/// reported).
pub(crate) fn build_gens(cfg: &SimConfig, rate: u32, cache: &mut ClipCache) -> (Vec<Gen>, Vec<String>) {
    let mut errors = Vec::new();
    let gens = cfg
        .sources
        .iter()
        .enumerate()
        .map(|(ch, s)| {
            let clip = match s {
                Source::File { path, .. } if !path.as_os_str().is_empty() => match cache.get(path, rate) {
                    Ok(c) => Some(c),
                    Err(e) => {
                        errors.push(e);
                        None
                    }
                },
                _ => None,
            };
            Gen::new(s.clone(), rate, clip, cfg.loop_files, ch as u64 + 1)
        })
        .collect();
    (gens, errors)
}

/// One frame: words for the DSP inputs from the generators.
fn fill_inputs(gens: &mut [Gen], sys: &[f32], ins: &mut [i64; INPUTS], peaks: &mut [f32; INPUTS]) {
    for (ch, g) in gens.iter_mut().enumerate().take(INPUTS) {
        let x = g.next(sys).clamp(-16.0, 16.0);
        peaks[ch] = peaks[ch].max(x.abs());
        ins[ch] = (x * FS).round() as i64;
    }
}

/// The output side of an audio device / client, as the simulation thread fills it.
pub(crate) struct OutSink {
    /// Interleaved frames for the device.
    pub(crate) ring: rtrb::Producer<f32>,
    /// The device's channel count.
    pub(crate) channels: usize,
    /// The largest number of frames the device has asked for in one callback (written by the
    /// callback): the simulation keeps a few of those queued, whatever the device's period is.
    pub(crate) callback_frames: Arc<AtomicUsize>,
    /// Frames kept queued at least (the latency floor).
    pub(crate) min_fill: usize,
}

impl OutSink {
    /// Frames to keep queued: a few device callbacks' worth (at least `min_fill`), within the ring.
    fn target(&self) -> usize {
        let cap = self.ring.buffer().capacity() / self.channels.max(1);
        (3 * self.callback_frames.load(Ordering::Relaxed)).max(self.min_fill).min(cap.saturating_sub(BLOCK))
    }

    /// Frames queued for the device right now.
    fn queued(&self) -> usize {
        (self.ring.buffer().capacity() - self.ring.slots()) / self.channels.max(1)
    }
}

/// Where the system audio goes / comes from.
pub(crate) struct AudioIo {
    /// The output device / client.
    pub(crate) out: Option<OutSink>,
    /// Interleaved frames from the input device, its channel count.
    pub(crate) input: Option<(rtrb::Consumer<f32>, usize)>,
    /// Output channel k carries `digout` k (named PipeWire / JACK ports), instead of the panel's
    /// "to out N" mapping onto a device's channels.
    pub(crate) direct: bool,
}

impl AudioIo {
    /// No audio device: the simulation follows the wall clock (scope, meters, recording).
    pub(crate) fn none() -> AudioIo {
        AudioIo { out: None, input: None, direct: false }
    }
}

/// Audio streams / a JACK client kept alive on the thread that opened them.
///
/// cpal streams are `!Send`, but the editor state that owns the [`Runtime`] is shared with the
/// pop-out windows (`Arc<Mutex<App>>`, see `popout.rs`) and so must be `Send`. The handles therefore
/// stay in a thread-local table of the opening thread (the UI thread: eframe runs every pass there)
/// and this is only a key into it. Dropping it on that thread drops the handles; dropped on another
/// thread it can't reach them, and they live until the opening thread ends (never the case in the
/// editor, where all editor state is used on the UI thread).
pub(crate) struct KeptAudio {
    key: u64,
    thread: std::thread::ThreadId,
}

thread_local! {
    static KEPT_AUDIO: std::cell::RefCell<HashMap<u64, Vec<Box<dyn std::any::Any>>>> =
        std::cell::RefCell::new(HashMap::new());
}

impl KeptAudio {
    /// Keep `audio` alive on this thread until the returned key is dropped.
    pub(crate) fn keep(audio: Vec<Box<dyn std::any::Any>>) -> KeptAudio {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let key = NEXT.fetch_add(1, Ordering::Relaxed);
        KEPT_AUDIO.with(|k| k.borrow_mut().insert(key, audio));
        KeptAudio { key, thread: std::thread::current().id() }
    }

    /// Whether this thread still holds the handles.
    #[cfg(test)]
    pub(crate) fn alive(&self) -> bool {
        KEPT_AUDIO.with(|k| k.borrow().contains_key(&self.key))
    }
}

impl Drop for KeptAudio {
    fn drop(&mut self) {
        if std::thread::current().id() != self.thread {
            return;
        }
        // Take the handles out first: dropping a stream must not run inside the table's borrow.
        // `try_with`: the table may already be gone while the thread is exiting.
        let audio = KEPT_AUDIO.try_with(|k| k.borrow_mut().remove(&self.key)).ok().flatten();
        drop(audio);
    }
}

/// A running real-time simulation (thread + audio streams). Dropping it stops everything.
pub(crate) struct Runtime {
    pub(crate) shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// The audio streams / JACK client feeding the rings: alive while playing, dropped after the
    /// thread has stopped (fields drop after `Drop::drop` has joined it).
    _audio: KeptAudio,
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Runtime {
    /// Start the simulation thread on `board` at `rate` Hz. `io` connects the system audio
    /// (streams or JACK client already running, kept alive here); `record` writes the recorded
    /// outputs to a WAV file.
    pub(crate) fn start(
        board: SimBoard,
        shared: Arc<Shared>,
        rate: u32,
        io: AudioIo,
        audio: Vec<Box<dyn std::any::Any>>,
        record: Option<PathBuf>,
        clips: Arc<Mutex<ClipCache>>,
    ) -> Runtime {
        shared.stop.store(false, Ordering::SeqCst);
        shared.frames.store(0, Ordering::SeqCst);
        shared.underruns.store(0, Ordering::SeqCst);
        shared.files_done.store(false, Ordering::SeqCst);
        let sh = shared.clone();
        let thread = std::thread::Builder::new()
            .name("dsp-simulation".into())
            .spawn(move || run(board, sh, rate, io, record, clips))
            .ok();
        Runtime { shared, thread, _audio: KeptAudio::keep(audio) }
    }
}

/// A WAV writer for the outputs marked for recording.
struct Recorder {
    w: hound::WavWriter<std::io::BufWriter<std::fs::File>>,
    chans: Vec<usize>,
}

impl Recorder {
    fn create(path: &Path, rate: u32, chans: Vec<usize>) -> Result<Recorder, String> {
        let spec = hound::WavSpec {
            channels: chans.len().max(1) as u16,
            sample_rate: rate,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let w = hound::WavWriter::create(path, spec).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Recorder { w, chans })
    }

    fn frame(&mut self, out: &[i64; OUTPUTS]) -> Result<(), String> {
        for &c in &self.chans {
            self.w.write_sample(out[c] as f32 / FS).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

fn recorded(cfg: &SimConfig) -> Vec<usize> {
    let v: Vec<usize> = (0..OUTPUTS).filter(|&c| cfg.record.get(c).copied().unwrap_or(false)).collect();
    if v.is_empty() {
        vec![8]
    } else {
        v
    }
}

fn run(
    board: SimBoard,
    sh: Arc<Shared>,
    rate: u32,
    mut io: AudioIo,
    record: Option<PathBuf>,
    clips: Arc<Mutex<ClipCache>>,
) {
    let mut cfg = sh.cfg.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let mut gens = {
        let mut cache = clips.lock().unwrap_or_else(|p| p.into_inner());
        let (g, errs) = build_gens(&cfg, rate, &mut cache);
        if let Some(e) = errs.first() {
            sh.set_error(e.clone());
        }
        g
    };
    let mut rec = match record.as_deref().map(|p| Recorder::create(p, rate, recorded(&cfg))) {
        Some(Ok(r)) => Some(r),
        Some(Err(e)) => {
            sh.set_error(e);
            None
        }
        None => None,
    };
    let start = Instant::now();
    let mut frames: u64 = 0;
    let mut sys = vec![0f32; io.input.as_ref().map_or(0, |(_, c)| *c)];
    let mut dev = vec![0f32; io.out.as_ref().map_or(0, |o| o.channels)];
    let mut block_out = vec![[0i64; OUTPUTS]; BLOCK];
    let block_dur = BLOCK as f64 / rate as f64;
    while !sh.stop.load(Ordering::Relaxed) {
        // Pace: keep the output device a few of its callbacks ahead (it pulls in whole periods,
        // whatever their size); without one, follow the wall clock.
        if let Some(out) = &io.out {
            if out.queued() + BLOCK > out.target() || out.ring.slots() < BLOCK * out.channels {
                std::thread::sleep(Duration::from_millis(1));
                continue;
            }
        } else {
            let due = start + Duration::from_secs_f64(frames as f64 / rate as f64);
            let now = Instant::now();
            if due > now + Duration::from_millis(2) {
                std::thread::sleep(due - now);
                continue;
            }
        }
        // Configuration edits from the panel.
        {
            let now = sh.cfg.lock().unwrap_or_else(|p| p.into_inner()).clone();
            if now != cfg {
                if now.sources != cfg.sources || now.loop_files != cfg.loop_files {
                    let mut cache = clips.lock().unwrap_or_else(|p| p.into_inner());
                    let (g, errs) = build_gens(&now, rate, &mut cache);
                    gens = g;
                    if let Some(e) = errs.first() {
                        sh.set_error(e.clone());
                    }
                }
                cfg = now;
            }
        }
        let t0 = Instant::now();
        let mut in_peak = [0f32; INPUTS];
        let input = &mut io.input;
        board.process(
            BLOCK,
            |_, ins| {
                // Whole frames only, so the channels never slip against each other.
                if let Some((cons, ch)) = input.as_mut() {
                    let whole = cons.slots() >= *ch;
                    for s in sys.iter_mut().take(*ch) {
                        *s = if whole { cons.pop().unwrap_or(0.0) } else { 0.0 };
                    }
                }
                fill_inputs(&mut gens, &sys, ins, &mut in_peak);
            },
            |n, out| block_out[n] = *out,
        );
        // Outputs: device, recording, meters.
        if let Some(out) = io.out.as_mut() {
            let ch = out.channels;
            let mut dropped = 0;
            for o in &block_out {
                dev.iter_mut().for_each(|d| *d = 0.0);
                if io.direct {
                    for (d, &w) in dev.iter_mut().zip(o) {
                        *d = w as f32 / FS;
                    }
                } else {
                    for (k, p) in cfg.play.iter().enumerate() {
                        if let Some(c) = p.map(|c| c as usize).filter(|&c| c < ch) {
                            dev[c] += o[k] as f32 / FS;
                        }
                    }
                }
                // Whole frames only: a partial frame would shift every later frame's channels.
                match out.ring.write_chunk_uninit(ch) {
                    Ok(chunk) => {
                        chunk.fill_from_iter(dev.iter().map(|d| d.clamp(-1.0, 1.0)));
                    }
                    Err(_) => dropped += ch as u64,
                }
            }
            if dropped > 0 {
                sh.underruns.fetch_add(dropped, Ordering::Relaxed);
            }
        }
        if let Some(r) = rec.as_mut() {
            for o in &block_out {
                if let Err(e) = r.frame(o) {
                    sh.set_error(format!("recording: {e}"));
                    rec = None;
                    break;
                }
            }
        }
        {
            let mut m = sh.meters.lock().unwrap_or_else(|p| p.into_inner());
            for (p, &x) in m.in_peak.iter_mut().zip(&in_peak) {
                *p = p.max(x);
            }
            let mut pos = m.scope_pos;
            let Meters { out_peak, scope, .. } = &mut *m;
            for o in &block_out {
                for ((&w, peak), hist) in o.iter().zip(out_peak.iter_mut()).zip(scope.iter_mut()) {
                    let x = w as f32 / FS;
                    *peak = peak.max(x.abs());
                    hist[pos] = x;
                }
                pos = (pos + 1) % SCOPE_LEN;
            }
            m.scope_pos = pos;
        }
        frames += BLOCK as u64;
        sh.frames.store(frames, Ordering::Relaxed);
        let load = t0.elapsed().as_secs_f64() / block_dur;
        sh.load_milli.store((load * 1000.0) as u32, Ordering::Relaxed);
        let files: Vec<&Gen> = gens.iter().filter(|g| g.is_file()).collect();
        sh.files_done.store(!files.is_empty() && files.iter().all(|g| g.finished()), Ordering::Relaxed);
    }
    if let Some(r) = rec {
        if let Err(e) = r.w.finalize() {
            sh.set_error(format!("recording: {e}"));
        }
    }
}

/// Run `board` (already loaded) offline for `frames` frames with `cfg`'s sources and return every
/// output (as 5.23 words → f32). Faster than real time; no audio device.
pub(crate) fn render(
    board: &SimBoard,
    cfg: &SimConfig,
    rate: u32,
    frames: usize,
) -> Result<Vec<[f32; OUTPUTS]>, String> {
    let mut cache = ClipCache::default();
    let (mut gens, errs) = build_gens(cfg, rate, &mut cache);
    if let Some(e) = errs.into_iter().next() {
        return Err(e);
    }
    let mut out = Vec::with_capacity(frames);
    let mut peaks = [0f32; INPUTS];
    let mut left = frames;
    while left > 0 {
        let n = left.min(4096);
        board.process(
            n,
            |_, ins| fill_inputs(&mut gens, &[], ins, &mut peaks),
            |_, o| {
                let mut f = [0f32; OUTPUTS];
                for (d, &w) in f.iter_mut().zip(o) {
                    *d = w as f32 / FS;
                }
                out.push(f);
            },
        );
        left -= n;
    }
    Ok(out)
}

/// The length (frames at `rate`) of the longest audio file among `cfg`'s sources, if any.
pub(crate) fn files_length(cfg: &SimConfig, rate: u32) -> Result<Option<usize>, String> {
    let mut cache = ClipCache::default();
    let mut longest = None;
    for s in &cfg.sources {
        if let Source::File { path, .. } = s {
            if !path.as_os_str().is_empty() {
                let n = cache.get(path, rate)?.frames();
                longest = Some(longest.map_or(n, |m: usize| m.max(n)));
            }
        }
    }
    Ok(longest)
}

/// Write rendered outputs `chans` to a 32-bit float WAV.
pub(crate) fn write_wav(
    path: &Path,
    rate: u32,
    data: &[[f32; OUTPUTS]],
    chans: &[usize],
) -> Result<(), String> {
    let spec = hound::WavSpec {
        channels: chans.len().max(1) as u16,
        sample_rate: rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(path, spec).map_err(|e| format!("{}: {e}", path.display()))?;
    for f in data {
        for &c in chans {
            w.write_sample(f[c]).map_err(|e| e.to_string())?;
        }
    }
    w.finalize().map_err(|e| e.to_string())
}

// ---- system audio (cpal) ----

/// Frames per device callback we ask for (≈ 10.7 ms at 48 kHz) when the device lets us choose;
/// the simulation keeps a few callbacks' worth queued, so this sets the latency.
const DEVICE_PERIOD: u32 = 512;

/// The system's audio devices (`input` = capture devices): a stable id (what's stored and opened —
/// several ALSA devices share one name) and a label, made unique when names collide.
pub(crate) fn devices(input: bool) -> Vec<super::DeviceEntry> {
    use cpal::traits::{DeviceTrait, HostTrait};
    let host = cpal::default_host();
    let devs = match if input { host.input_devices() } else { host.output_devices() } {
        Ok(d) => d.collect::<Vec<_>>(),
        Err(_) => return Vec::new(),
    };
    let mut out: Vec<super::DeviceEntry> = devs
        .iter()
        .map(|d| {
            let label = d.to_string();
            let id = d.id().map(|i| i.to_string()).unwrap_or_else(|_| label.clone());
            super::DeviceEntry { id, label }
        })
        .collect();
    let names: Vec<String> = out.iter().map(|d| d.label.clone()).collect();
    for d in &mut out {
        if names.iter().filter(|n| **n == d.label).count() > 1 {
            let short = d.id.split_once(':').map_or(d.id.as_str(), |(_, rest)| rest).to_string();
            d.label = format!("{} ({short})", d.label);
        }
    }
    out
}

/// The device with id `id` (as listed by [`devices`]); a plain device name is accepted too.
fn find_device(id: &str, input: bool) -> Result<cpal::Device, String> {
    use cpal::traits::{DeviceTrait, HostTrait};
    let host = cpal::default_host();
    if let Ok(parsed) = id.parse::<cpal::DeviceId>() {
        if let Some(d) = host.device_by_id(&parsed) {
            return Ok(d);
        }
    }
    let mut devs =
        if input { host.input_devices() } else { host.output_devices() }.map_err(|e| e.to_string())?;
    devs.find(|d| d.id().is_ok_and(|i| i.to_string() == id) || d.to_string() == id)
        .ok_or_else(|| format!("audio device \"{id}\" not found"))
}

/// The buffer size to ask for: [`DEVICE_PERIOD`] within what the device supports.
fn buffer_size(supported: &cpal::SupportedBufferSize) -> cpal::BufferSize {
    match supported {
        cpal::SupportedBufferSize::Range { min, max } => {
            cpal::BufferSize::Fixed(DEVICE_PERIOD.clamp(*min, (*max).max(*min)))
        }
        _ => cpal::BufferSize::Default,
    }
}

/// The device callback's side of an output ring: fills a device buffer of `T` samples with whole
/// frames (silence for frames the simulation hasn't delivered, counted as dropped once it has
/// started), and records the largest callback size. Real-time safe.
pub(crate) struct OutFeed {
    cons: rtrb::Consumer<f32>,
    ch: usize,
    callback_frames: Arc<AtomicUsize>,
    underruns: Arc<AtomicU64>,
    primed: bool,
}

/// A ring of about a second for a `ch`-channel device at `rate` Hz: the sink the simulation fills
/// (keeping at least `min_fill` frames queued) and the feed the device callback drains.
pub(crate) fn out_ring(
    rate: u32,
    ch: usize,
    min_fill: usize,
    underruns: Arc<AtomicU64>,
) -> (OutSink, OutFeed) {
    let (prod, cons) = rtrb::RingBuffer::<f32>::new((rate as usize).max(8192) * ch);
    let callback_frames = Arc::new(AtomicUsize::new(0));
    let feed = OutFeed { cons, ch, callback_frames: callback_frames.clone(), underruns, primed: false };
    (OutSink { ring: prod, channels: ch, callback_frames, min_fill }, feed)
}

impl OutFeed {
    pub(crate) fn fill<T: cpal::SizedSample + cpal::FromSample<f32>>(&mut self, data: &mut [T]) {
        let frames = data.len() / self.ch.max(1);
        self.callback_frames.fetch_max(frames, Ordering::Relaxed);
        let mut ready = (self.cons.slots() / self.ch.max(1)).min(frames);
        // Start only once a whole callback is queued (the simulation now knows the device's period),
        // so playback doesn't open with a gap.
        if !self.primed && ready < frames {
            ready = 0;
        }
        let n = ready * self.ch;
        if let Ok(chunk) = self.cons.read_chunk(n) {
            for (d, s) in data.iter_mut().zip(chunk) {
                *d = T::from_sample(s);
            }
        }
        for d in &mut data[n..] {
            *d = T::EQUILIBRIUM;
        }
        if ready > 0 {
            self.primed = true;
        }
        if self.primed && ready < frames {
            self.underruns.fetch_add(((frames - ready) * self.ch) as u64, Ordering::Relaxed);
        }
    }
}

/// Build an output stream of sample type `T` feeding from `feed`.
fn out_stream<T: cpal::SizedSample + cpal::FromSample<f32> + Send + 'static>(
    dev: &cpal::Device,
    config: cpal::StreamConfig,
    mut feed: OutFeed,
) -> Result<cpal::Stream, cpal::Error> {
    use cpal::traits::DeviceTrait;
    dev.build_output_stream(
        config,
        move |data: &mut [T], _: &cpal::OutputCallbackInfo| feed.fill(data),
        |e: cpal::Error| eprintln!("audio output: {e}"),
        None,
    )
}

/// Open output device `id` at `rate` Hz in its own sample format: the stream (playing) and the sink
/// the simulation fills. `underruns` counts samples the device asked for before they were ready.
pub(crate) fn open_output(
    id: &str,
    rate: u32,
    underruns: Arc<AtomicU64>,
) -> Result<(cpal::Stream, OutSink), String> {
    use cpal::traits::{DeviceTrait, StreamTrait};
    let dev = find_device(id, false)?;
    let def = dev.default_output_config().map_err(|e| e.to_string())?;
    let ch = def.channels().max(1) as usize;
    let fmt = def.sample_format();
    let mut last_err = String::new();
    // A fixed period where the device allows one (bounded latency, steady callbacks), else its own.
    for buffer_size in [buffer_size(def.buffer_size()), cpal::BufferSize::Default] {
        let min_fill = match buffer_size {
            cpal::BufferSize::Fixed(n) => 2 * n as usize,
            _ => 2048,
        };
        // About a second of room: callbacks of any size fit, the pacing keeps the latency down.
        let (sink, feed) = out_ring(rate, ch, min_fill, underruns.clone());
        let config = cpal::StreamConfig { channels: ch as u16, sample_rate: rate, buffer_size };
        use cpal::SampleFormat as F;
        let built = match fmt {
            F::I8 => out_stream::<i8>(&dev, config, feed),
            F::I16 => out_stream::<i16>(&dev, config, feed),
            F::I24 => out_stream::<cpal::I24>(&dev, config, feed),
            F::I32 => out_stream::<i32>(&dev, config, feed),
            F::I64 => out_stream::<i64>(&dev, config, feed),
            F::U8 => out_stream::<u8>(&dev, config, feed),
            F::U16 => out_stream::<u16>(&dev, config, feed),
            F::U24 => out_stream::<cpal::U24>(&dev, config, feed),
            F::U32 => out_stream::<u32>(&dev, config, feed),
            F::U64 => out_stream::<u64>(&dev, config, feed),
            F::F32 => out_stream::<f32>(&dev, config, feed),
            F::F64 => out_stream::<f64>(&dev, config, feed),
            other => return Err(format!("{dev}: sample format {other:?} isn't supported")),
        };
        match built {
            Ok(stream) => {
                stream.play().map_err(|e| e.to_string())?;
                return Ok((stream, sink));
            }
            Err(e) => last_err = format!("{dev} at {rate} Hz: {e}"),
        }
    }
    Err(last_err)
}

/// The device callback's side of an input ring: whole frames converted to f32 (a frame that
/// doesn't fit is dropped whole, so channels never slip).
fn in_stream<T: cpal::SizedSample + Send + 'static>(
    dev: &cpal::Device,
    config: cpal::StreamConfig,
    mut prod: rtrb::Producer<f32>,
    ch: usize,
) -> Result<cpal::Stream, cpal::Error>
where
    f32: cpal::FromSample<T>,
{
    use cpal::traits::DeviceTrait;
    dev.build_input_stream(
        config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            let frames = (prod.slots() / ch.max(1)).min(data.len() / ch.max(1));
            if let Ok(chunk) = prod.write_chunk_uninit(frames * ch) {
                chunk.fill_from_iter(data.iter().map(|&s| s.to_sample::<f32>()));
            }
        },
        |e: cpal::Error| eprintln!("audio input: {e}"),
        None,
    )
}

/// Open input device `id` at `rate` Hz in its own sample format: the stream (running) and the
/// consumer the simulation reads, with the device's channel count.
pub(crate) fn open_input(id: &str, rate: u32) -> Result<(cpal::Stream, rtrb::Consumer<f32>, usize), String> {
    use cpal::traits::{DeviceTrait, StreamTrait};
    let dev = find_device(id, true)?;
    let def = dev.default_input_config().map_err(|e| e.to_string())?;
    let ch = def.channels().max(1) as usize;
    let fmt = def.sample_format();
    let mut last_err = String::new();
    for buffer_size in [buffer_size(def.buffer_size()), cpal::BufferSize::Default] {
        let (prod, cons) = rtrb::RingBuffer::<f32>::new((rate as usize).max(8192) * ch);
        let config = cpal::StreamConfig { channels: ch as u16, sample_rate: rate, buffer_size };
        use cpal::SampleFormat as F;
        let built = match fmt {
            F::I8 => in_stream::<i8>(&dev, config, prod, ch),
            F::I16 => in_stream::<i16>(&dev, config, prod, ch),
            F::I24 => in_stream::<cpal::I24>(&dev, config, prod, ch),
            F::I32 => in_stream::<i32>(&dev, config, prod, ch),
            F::I64 => in_stream::<i64>(&dev, config, prod, ch),
            F::U8 => in_stream::<u8>(&dev, config, prod, ch),
            F::U16 => in_stream::<u16>(&dev, config, prod, ch),
            F::U24 => in_stream::<cpal::U24>(&dev, config, prod, ch),
            F::U32 => in_stream::<u32>(&dev, config, prod, ch),
            F::U64 => in_stream::<u64>(&dev, config, prod, ch),
            F::F32 => in_stream::<f32>(&dev, config, prod, ch),
            F::F64 => in_stream::<f64>(&dev, config, prod, ch),
            other => return Err(format!("{dev}: sample format {other:?} isn't supported")),
        };
        match built {
            Ok(stream) => {
                stream.play().map_err(|e| e.to_string())?;
                return Ok((stream, cons, ch));
            }
            Err(e) => last_err = format!("{dev} at {rate} Hz: {e}"),
        }
    }
    Err(last_err)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(cap_frames: usize, ch: usize) -> (rtrb::Producer<f32>, OutFeed) {
        let (prod, cons) = rtrb::RingBuffer::<f32>::new(cap_frames * ch);
        let f = OutFeed {
            cons,
            ch,
            callback_frames: Arc::new(AtomicUsize::new(0)),
            underruns: Arc::new(AtomicU64::new(0)),
            primed: false,
        };
        (prod, f)
    }

    /// A device callback takes whole frames only: when the ring runs short mid-callback the rest
    /// is silence, and the next callback starts on a frame boundary (channels never slip).
    #[test]
    fn device_callbacks_take_whole_frames() {
        let (mut prod, mut f) = feed(64, 2);
        f.primed = true; // (priming is covered below)
                         // 3 frames (L = 1, R = -1) and half a frame (L only, as the producer is mid-push).
        for _ in 0..3 {
            prod.push(1.0).unwrap();
            prod.push(-1.0).unwrap();
        }
        prod.push(1.0).unwrap();
        let mut out = [9.0f32; 10]; // 5 frames
        f.fill(&mut out);
        assert_eq!(out, [1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(f.underruns.load(Ordering::Relaxed), 4, "2 frames short");
        assert_eq!(f.callback_frames.load(Ordering::Relaxed), 5);
        // The half frame completes: the next callback reads it as a whole frame, L first.
        prod.push(-1.0).unwrap();
        let mut out = [9.0f32; 2];
        f.fill(&mut out);
        assert_eq!(out, [1.0, -1.0]);
    }

    /// Playback starts once a whole callback is queued: earlier callbacks get silence and consume
    /// nothing (not counted as dropped).
    #[test]
    fn playback_starts_with_a_whole_callback() {
        let (mut prod, mut f) = feed(64, 1);
        prod.push(0.5).unwrap();
        let mut out = [9.0f32; 4];
        f.fill(&mut out);
        assert_eq!(out, [0.0; 4]);
        assert_eq!(f.underruns.load(Ordering::Relaxed), 0);
        for x in [0.25, 0.125, 0.0625] {
            prod.push(x).unwrap();
        }
        f.fill(&mut out);
        assert_eq!(out, [0.5, 0.25, 0.125, 0.0625], "nothing was lost while priming");
    }

    /// Integer device formats get full-scale integers.
    #[test]
    fn device_callbacks_convert_the_sample_format() {
        let (mut prod, mut f) = feed(8, 1);
        for x in [0.5f32, -0.5, 0.0] {
            prod.push(x).unwrap();
        }
        let mut out = [7i32; 3];
        f.fill(&mut out);
        assert_eq!(out, [i32::MAX / 2 + 1, i32::MIN / 2, 0]);
        let (mut prod, mut f) = feed(8, 1);
        f.primed = true;
        prod.push(0.25).unwrap();
        let mut out = [7i16; 2];
        f.fill(&mut out);
        assert_eq!(out, [8192, 0]);
    }

    /// The pacing target follows the device's largest callback, within the ring.
    #[test]
    fn the_queue_follows_the_device_period() {
        let (prod, cons) = rtrb::RingBuffer::<f32>::new(48_000 * 2);
        let sink = OutSink {
            ring: prod,
            channels: 2,
            callback_frames: Arc::new(AtomicUsize::new(0)),
            min_fill: 1024,
        };
        assert_eq!(sink.target(), 1024, "the floor before the first callback");
        sink.callback_frames.store(4096, Ordering::Relaxed);
        assert_eq!(sink.target(), 3 * 4096, "three of the device's callbacks");
        sink.callback_frames.store(40_000, Ordering::Relaxed);
        assert_eq!(sink.target(), 48_000 - BLOCK, "never more than the ring holds");
        drop(cons);
    }
}
