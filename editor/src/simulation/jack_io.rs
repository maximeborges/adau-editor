//! The simulation's audio as named PipeWire / JACK ports (Linux). The editor registers one JACK
//! client (PipeWire runs JACK clients natively through pipewire-jack) with an input port per DSP
//! input channel and an output port per `digout` channel, so any source or sink can be routed in
//! and out with qpwgraph, Helvum, `pw-link` or `jack_connect`.
//!
//! libjack is loaded at run time (the `jack` crate's `dynamic_loading`): nothing is needed at build
//! time and the editor still runs where neither JACK nor pipewire-jack is installed.
//!
//! The process callback only moves samples between the ports and two lock-free ring buffers (no
//! locks, no allocation); the simulator itself runs on the simulation thread, paced by the output
//! ring as with the system-audio backend.

use super::runtime::{AudioIo, OutSink};
use sigma100::simdev::{INPUTS, OUTPUTS};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

/// Input port names, in `ser_port` channel order.
pub(crate) const IN_PORTS: [&str; INPUTS] = super::JACK_IN_PORTS;
/// Output port names, in `digout` channel order.
pub(crate) const OUT_PORTS: [&str; OUTPUTS] = super::OUTPUT_NAMES;

/// The JACK client name used unless the user picks another.
pub(crate) const DEFAULT_CLIENT: &str = "adau-editor";

/// Whether a JACK library (real JACK, or PipeWire's libjack) can be loaded.
pub(crate) fn available() -> bool {
    jack::jack_sys::library().is_ok()
}

/// A registered, running JACK client. Dropping it unregisters the ports and closes the client.
pub(crate) struct JackIo {
    _client: jack::AsyncClient<(), Process>,
    /// The name JACK gave the client (it adds a suffix if the requested one is taken).
    pub(crate) name: String,
    /// The graph's sample rate and period (frames).
    pub(crate) rate: u32,
    pub(crate) period: u32,
    /// Ports connected by the "connect to system playback" convenience.
    pub(crate) connected: Vec<(String, String)>,
}

/// The process callback's state.
pub(crate) struct Process {
    ins: Vec<jack::Port<jack::AudioIn>>,
    outs: Vec<jack::Port<jack::AudioOut>>,
    to_sim: rtrb::Producer<f32>,
    from_sim: rtrb::Consumer<f32>,
    underruns: Arc<AtomicU64>,
    /// Output underruns count only once the simulator has delivered its first block.
    primed: bool,
}

impl jack::ProcessHandler for Process {
    fn process(&mut self, _: &jack::Client, ps: &jack::ProcessScope) -> jack::Control {
        // Fixed-size arrays of port buffers: built on the stack, no allocation.
        let ins: [&[f32]; INPUTS] = std::array::from_fn(|k| self.ins[k].as_slice(ps));
        let mut it = self.outs.iter_mut();
        let mut outs: [&mut [f32]; OUTPUTS] = std::array::from_fn(|_| match it.next() {
            Some(p) => p.as_mut_slice(ps),
            None => &mut [],
        });
        let missing = pump(&ins, &mut outs, &mut self.to_sim, &mut self.from_sim, &mut self.primed);
        if missing > 0 {
            self.underruns.fetch_add(missing, Ordering::Relaxed);
        }
        jack::Control::Continue
    }
}

/// One period: the input ports' frames go (interleaved, whole frames only) to the simulator, and
/// whole interleaved output frames come back onto the output ports (silence where the simulator
/// hasn't delivered yet). Returns the output samples that were missing. Real-time safe.
pub(crate) fn pump(
    ins: &[&[f32]; INPUTS],
    outs: &mut [&mut [f32]; OUTPUTS],
    to_sim: &mut rtrb::Producer<f32>,
    from_sim: &mut rtrb::Consumer<f32>,
    primed: &mut bool,
) -> u64 {
    let n = ins.iter().map(|s| s.len()).chain(outs.iter().map(|s| s.len())).min().unwrap_or(0);
    for i in 0..n {
        if to_sim.slots() < INPUTS {
            break; // the simulator is behind: drop the rest of this period's input
        }
        for s in ins {
            let _ = to_sim.push(s[i]);
        }
    }
    let ready = (from_sim.slots() / OUTPUTS).min(n);
    for i in 0..n {
        for o in outs.iter_mut() {
            o[i] = if i < ready { from_sim.pop().unwrap_or(0.0) } else { 0.0 };
        }
    }
    if ready > 0 {
        *primed = true;
    }
    if *primed {
        ((n - ready) * OUTPUTS) as u64
    } else {
        0
    }
}

/// Register client `name` with the named ports and start it. `connect_playback` connects DAC0 /
/// DAC1 to the first two physical playback ports (off by default: routing is the user's). Returns
/// the client and the [`AudioIo`] the simulation thread uses (output channel k = `digout` k, input
/// channel k = DSP input k).
pub(crate) fn open(
    name: &str,
    connect_playback: bool,
    underruns: Arc<AtomicU64>,
) -> Result<(JackIo, AudioIo), String> {
    if !available() {
        return Err("no JACK library found: install pipewire-jack (or JACK)".into());
    }
    let name = if name.trim().is_empty() { DEFAULT_CLIENT } else { name.trim() };
    // A libjack missing a symbol makes jack-sys panic on first use: report it instead.
    let opened = std::panic::catch_unwind(|| jack::Client::new(name, jack::ClientOptions::NO_START_SERVER))
        .map_err(|_| "the JACK library couldn't be loaded".to_string())?;
    let (client, _status) = opened.map_err(|e| format!("couldn't open JACK client \"{name}\": {e}"))?;
    let reg_in = |c: &jack::Client, n: &str| {
        c.register_port(n, jack::AudioIn::default()).map_err(|e| format!("port {n}: {e}"))
    };
    let reg_out = |c: &jack::Client, n: &str| {
        c.register_port(n, jack::AudioOut::default()).map_err(|e| format!("port {n}: {e}"))
    };
    let ins = IN_PORTS.iter().map(|n| reg_in(&client, n)).collect::<Result<Vec<_>, _>>()?;
    let outs = OUT_PORTS.iter().map(|n| reg_out(&client, n)).collect::<Result<Vec<_>, _>>()?;
    let rate = client.sample_rate();
    let period = client.buffer_size();
    // A few periods of slack (and at least a few simulation blocks): latency vs. robustness.
    let frames = (4 * period as usize).max(2048);
    let (to_sim, sim_in) = rtrb::RingBuffer::<f32>::new(frames * INPUTS);
    let (sim_out, from_sim) = rtrb::RingBuffer::<f32>::new(frames * OUTPUTS);
    let process = Process { ins, outs, to_sim, from_sim, underruns, primed: false };
    let client =
        client.activate_async((), process).map_err(|e| format!("couldn't start JACK client: {e}"))?;
    let actual = client.as_client().name().to_string();
    let mut connected = Vec::new();
    if connect_playback {
        let c = client.as_client();
        let playback = c.ports(None, Some("audio"), jack::PortFlags::IS_PHYSICAL | jack::PortFlags::IS_INPUT);
        for (ours, theirs) in ["DAC0", "DAC1"].iter().zip(&playback) {
            let ours = format!("{actual}:{ours}");
            if c.connect_ports_by_name(&ours, theirs).is_ok() {
                connected.push((ours, theirs.clone()));
            }
        }
    }
    // The period is fixed by the graph: keep two of them queued (plus a block's slack).
    let out = OutSink {
        ring: sim_out,
        channels: OUTPUTS,
        callback_frames: Arc::new(AtomicUsize::new(period as usize)),
        min_fill: 2 * period as usize,
    };
    let io = AudioIo { out: Some(out), input: Some((sim_in, INPUTS)), direct: true };
    Ok((JackIo { _client: client, name: actual, rate, period, connected }, io))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rings() -> (rtrb::Producer<f32>, rtrb::Consumer<f32>, rtrb::Producer<f32>, rtrb::Consumer<f32>) {
        let (a, b) = rtrb::RingBuffer::new(64 * INPUTS);
        let (c, d) = rtrb::RingBuffer::new(64 * OUTPUTS);
        (a, b, c, d)
    }

    /// Input ports go to the simulator interleaved, its frames come back onto the output ports.
    #[test]
    fn pump_interleaves_whole_frames() {
        let (mut to_sim, mut sim_in, mut sim_out, mut from_sim) = rings();
        let bufs: Vec<Vec<f32>> =
            (0..INPUTS).map(|k| (0..4).map(|i| (k * 10 + i) as f32).collect()).collect();
        let ins: [&[f32]; INPUTS] = std::array::from_fn(|k| bufs[k].as_slice());
        // The simulator has delivered 2 of the 4 frames: output k of frame i = 100·i + k.
        for i in 0..2 {
            for k in 0..OUTPUTS {
                sim_out.push((100 * i + k) as f32).unwrap();
            }
        }
        let mut storage = vec![vec![9.0f32; 4]; OUTPUTS];
        let mut it = storage.iter_mut();
        let mut outs: [&mut [f32]; OUTPUTS] = std::array::from_fn(|_| it.next().unwrap().as_mut_slice());
        let mut primed = false;
        let missing = pump(&ins, &mut outs, &mut to_sim, &mut from_sim, &mut primed);
        assert_eq!(missing, (2 * OUTPUTS) as u64, "two frames short");
        assert!(primed);
        for (k, o) in storage.iter().enumerate() {
            assert_eq!(o, &vec![k as f32, (100 + k) as f32, 0.0, 0.0], "output {k}");
        }
        let got: Vec<f32> = std::iter::from_fn(|| sim_in.pop().ok()).collect();
        assert_eq!(got.len(), 4 * INPUTS);
        for (n, &x) in got.iter().enumerate() {
            let (i, k) = (n / INPUTS, n % INPUTS);
            assert_eq!(x, (k * 10 + i) as f32);
        }
    }

    /// Before the simulator's first block, missing output isn't an underrun; a full input ring drops
    /// whole frames.
    #[test]
    fn pump_startup_and_overflow() {
        let (_, mut sim_in, _, mut from_sim) = rings();
        let (mut small, _keep) = rtrb::RingBuffer::<f32>::new(INPUTS + INPUTS / 2); // room for 1 frame
        let bufs = vec![vec![1.0f32; 3]; INPUTS];
        let ins: [&[f32]; INPUTS] = std::array::from_fn(|k| bufs[k].as_slice());
        let mut storage = vec![vec![0.0f32; 3]; OUTPUTS];
        let mut it = storage.iter_mut();
        let mut outs: [&mut [f32]; OUTPUTS] = std::array::from_fn(|_| it.next().unwrap().as_mut_slice());
        let mut primed = false;
        assert_eq!(pump(&ins, &mut outs, &mut small, &mut from_sim, &mut primed), 0);
        assert!(!primed);
        assert_eq!(small.slots(), INPUTS / 2, "exactly one whole frame was queued");
        assert!(sim_in.pop().is_err());
    }

    /// Port names are unique, JACK-legal (no ':') and cover every channel.
    #[test]
    fn port_names() {
        let all: Vec<&str> = IN_PORTS.iter().chain(&OUT_PORTS).copied().collect();
        assert_eq!(all.len(), INPUTS + OUTPUTS);
        let set: std::collections::HashSet<_> = all.iter().collect();
        assert_eq!(set.len(), all.len());
        assert!(all.iter().all(|n| !n.contains(':') && !n.is_empty()));
    }

    /// Opt-in (`ADAU_TEST_JACK=1`, needs a running PipeWire / JACK): a throwaway client registers
    /// the named ports, connects nothing, and is gone after drop.
    #[test]
    fn registers_named_ports_live() {
        if std::env::var_os("ADAU_TEST_JACK").is_none() {
            return;
        }
        let name = format!("adau-editor-test-{}", std::process::id());
        let (io, audio) = open(&name, false, Arc::new(AtomicU64::new(0))).expect("JACK client");
        assert!(io.rate > 0 && io.period > 0);
        assert!(io.connected.is_empty());
        // The process callback runs: the (silent, unconnected) input ports reach the simulator.
        std::thread::sleep(std::time::Duration::from_millis(300));
        let (from_ports, ch) = audio.input.as_ref().unwrap();
        assert_eq!(*ch, INPUTS);
        assert!(from_ports.slots() >= INPUTS, "no input frames: the process callback never ran");
        assert_eq!(from_ports.slots() % INPUTS, 0, "whole frames only");
        let (probe, _) =
            jack::Client::new(&format!("{name}-probe"), jack::ClientOptions::NO_START_SERVER).unwrap();
        let ours = probe.ports(Some(&format!("^{}:", io.name)), None, jack::PortFlags::empty());
        assert_eq!(ours.len(), INPUTS + OUTPUTS, "{ours:?}");
        assert!(ours.contains(&format!("{}:SDIN0 L", io.name)));
        assert!(ours.contains(&format!("{}:DAC2", io.name)));
        for p in &ours {
            let port = probe.port_by_name(p).unwrap();
            assert_eq!(port.connected_count().unwrap_or(0), 0, "{p} is connected");
        }
        let full = io.name.clone();
        drop(io);
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(probe.ports(Some(&format!("^{full}:")), None, jack::PortFlags::empty()).is_empty());
    }
}
