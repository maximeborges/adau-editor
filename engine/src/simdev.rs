//! A simulated ADAU1701 board: the [`Sim`] interpreter behind the [`Device`] interface, so
//! everything the editor does with a real board (Download, Live tuning, safeload, Meters, the
//! program read-back) works offline. The audio side — feeding the serial / ADC inputs and taking
//! the DAC / serial outputs — runs on its own thread in the editor and calls [`SimBoard::process`].
//!
//! The board is shared (`Arc<Mutex<…>>`): the audio thread runs blocks of samples, device calls
//! (downloads, parameter writes, readback) lock it briefly between blocks.

use crate::compile::CompiledProgram;
use crate::device::{Device, DeviceError, Transfer};
use crate::fixed::Q5_23;
use crate::hardware::{HardwareConfig, SampleRate};
use crate::sim::Sim;
use std::sync::{Arc, Mutex, MutexGuard};

/// Serial / ADC input channels the program can read (`ser_port` reads, in order): ADC0, ADC1, then
/// SDATA_IN0–3 left/right.
pub const INPUTS: usize = 10;
/// `digout` channels: DIG0–7 (serial out) then DAC0–3.
pub const OUTPUTS: usize = 12;

/// What the simulated board holds.
pub struct SimState {
    pub sim: Sim,
    /// A program has been downloaded.
    pub loaded: bool,
    /// The core runs (a download's register block sets it; nothing loaded = silent).
    pub running: bool,
    /// Control registers as last written (`addr`, bytes).
    pub registers: Vec<(u16, Vec<u8>)>,
    /// Sample rate (Hz) from the last download's hardware configuration.
    pub sample_rate: u32,
    /// Bumped on every download (lets the audio side notice a new program).
    pub generation: u64,
    /// Samples run since the last download.
    pub samples: u64,
}

/// A simulated board, cheap to clone (shared state).
#[derive(Clone)]
pub struct SimBoard(Arc<Mutex<SimState>>);

impl Default for SimBoard {
    fn default() -> Self {
        SimBoard::new()
    }
}

impl std::fmt::Debug for SimBoard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SimBoard")
    }
}

/// Two handles are the same board when they share state.
impl PartialEq for SimBoard {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for SimBoard {}

/// Sample rate (Hz) for the core's rate setting (the 1701's 1×/2×/4× modes of a 48 kHz clock).
pub fn sample_rate_hz(hw: &HardwareConfig) -> u32 {
    match hw.sample_rate() {
        SampleRate::Fs48k => 48_000,
        SampleRate::Fs96k => 96_000,
        SampleRate::Fs192k => 192_000,
    }
}

impl SimBoard {
    pub fn new() -> SimBoard {
        SimBoard(Arc::new(Mutex::new(SimState {
            sim: Sim::empty(),
            loaded: false,
            running: false,
            registers: Vec::new(),
            sample_rate: 48_000,
            generation: 0,
            samples: 0,
        })))
    }

    /// Lock the board (a poisoned lock is recovered: the state is plain data).
    pub fn lock(&self) -> MutexGuard<'_, SimState> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Load a program as a download does.
    pub fn download(&self, prog: &CompiledProgram, hw: &HardwareConfig) {
        let mut s = self.lock();
        s.sim.load(prog);
        s.loaded = true;
        s.running = true;
        s.sample_rate = sample_rate_hz(hw);
        s.registers = hw
            .all_regs()
            .iter()
            .map(|r| (r.addr, r.value.to_be_bytes()[4 - (r.width as usize).min(4)..].to_vec()))
            .collect();
        s.generation += 1;
        s.samples = 0;
    }

    /// Run `frames` samples: `input(n, ch)` gives the serial input word (5.23) of channel `ch` for
    /// frame `n`, `output(n, digout)` receives the 12 `digout` words after it. A board with nothing
    /// loaded (or stopped) outputs silence.
    pub fn process(
        &self,
        frames: usize,
        mut input: impl FnMut(usize, &mut [i64; INPUTS]),
        mut output: impl FnMut(usize, &[i64; OUTPUTS]),
    ) {
        let mut s = self.lock();
        let live = s.loaded && s.running;
        let mut ins = [0i64; INPUTS];
        for n in 0..frames {
            if live {
                input(n, &mut ins);
                s.sim.inputs.clear();
                s.sim.inputs.extend_from_slice(&ins);
                s.sim.step();
                output(n, &s.sim.digout);
            } else {
                output(n, &[0; OUTPUTS]);
            }
        }
        if live {
            s.samples += frames as u64;
        }
    }

    /// Set a GPIO pin's raw level (`GPIO_n`, the word the program reads; see docs/internals/SIMULATOR.md).
    pub fn set_gpio(&self, pin: usize, word: i64) {
        if let Some(g) = self.lock().sim.gpio.get_mut(pin) {
            *g = word;
        }
    }

    /// Set an aux-ADC channel's value (5.23 word).
    pub fn set_aux_adc(&self, ch: usize, word: i64) {
        if let Some(a) = self.lock().sim.aux_adc.get_mut(ch) {
            *a = word;
        }
    }

    fn write_params(&self, words: &[(u16, [u8; 4])]) -> Result<(), DeviceError> {
        let mut s = self.lock();
        for &(addr, w) in words {
            let slot = s.sim.params.get_mut(addr as usize).ok_or_else(|| {
                DeviceError::Invalid(format!("parameter address {addr} is outside parameter RAM"))
            })?;
            *slot = Q5_23::from_be_bytes(w).0 as i64;
        }
        Ok(())
    }
}

/// The simulated board as a device (open = a handle on the shared board).
pub struct SimDevice(pub SimBoard);

/// The raw high bits the GPIO word for a HIGH pin carries — ASSUMED (not confirmed on hardware;
/// see docs/internals/SIMULATOR.md): 1.0 in 5.23. The editor's selectors go through LBuffer cells, which
/// map any non-zero level to their bit weight, so either encoding selects the same case.
pub const GPIO_HIGH: i64 = 1 << 23;

impl Device for SimDevice {
    fn download_live_tracked(
        &self,
        prog: &CompiledProgram,
        hw: &HardwareConfig,
        t: &Transfer,
    ) -> Result<(), DeviceError> {
        if t.cancelled() {
            return Err(DeviceError::Cancelled);
        }
        self.0.download(prog, hw);
        t.report(1, 1);
        Ok(())
    }

    fn write_eeprom_tracked(
        &self,
        _prog: &CompiledProgram,
        _hw: &HardwareConfig,
        _t: &Transfer,
    ) -> Result<bool, DeviceError> {
        Err(DeviceError::Invalid(
            "the simulator has no self-boot EEPROM: use Download (live) to load the program".into(),
        ))
    }

    fn write_param_words(&self, words: &[(u16, [u8; 4])]) -> Result<(), DeviceError> {
        self.0.write_params(words)
    }

    fn write_register(&self, reg: u16, data: &[u8]) -> Result<(), DeviceError> {
        let mut s = self.0.lock();
        // Core control: RUN / STOP (bit 2, `0x001C` running vs `0x0018` stopped).
        if reg == 0x081C && data.len() >= 2 {
            let v = u16::from_be_bytes([data[0], data[1]]);
            s.running = v & 0x0004 != 0;
        }
        match s.registers.iter_mut().find(|(a, _)| *a == reg) {
            Some((_, d)) => *d = data.to_vec(),
            None => s.registers.push((reg, data.to_vec())),
        }
        Ok(())
    }

    /// Safeload = an atomic parameter update; the simulator applies writes between samples anyway.
    fn safeload_param_words(
        &self,
        batches: &[crate::safeload::Batch],
        _core: u16,
    ) -> Result<(), DeviceError> {
        let words: Vec<(u16, [u8; 4])> = batches.iter().flatten().copied().collect();
        self.0.write_params(&words)
    }

    fn read_words(&self, addrs: &[u16]) -> Result<Vec<[u8; 4]>, DeviceError> {
        let s = self.0.lock();
        Ok(addrs.iter().map(|&a| Q5_23(s.sim.read_data(a) as i32).to_be_bytes()).collect())
    }

    fn read_program_words(&self, count: usize) -> Result<Vec<[u8; 5]>, DeviceError> {
        let s = self.0.lock();
        let words = s.sim.program_words();
        Ok((0..count)
            .map(|i| {
                let w = words.get(i).copied().unwrap_or(0).to_be_bytes();
                [w[3], w[4], w[5], w[6], w[7]]
            })
            .collect())
    }

    fn read_param_words(&self, count: usize) -> Result<Vec<[u8; 4]>, DeviceError> {
        let s = self.0.lock();
        Ok((0..count)
            .map(|i| Q5_23(s.sim.params.get(i).copied().unwrap_or(0) as i32).to_be_bytes())
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schematic::{Boundary, Ic, PinRef};
    use crate::sim::word;

    /// In ch0 → Gain → DAC0.
    fn gain_program(g: f64) -> CompiledProgram {
        let mut ic = Ic::new();
        let i = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
        let c = ic.add("Gain1940AlgNS", vec![g]);
        let o = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
        ic.connect(PinRef { cell: i, pin: 1 }, PinRef { cell: c, pin: 1 });
        ic.connect(PinRef { cell: c, pin: 2 }, PinRef { cell: o, pin: 1 });
        crate::compile::compile_ic(&ic).unwrap()
    }

    fn dac0(board: &SimBoard, frames: usize, x: f64) -> i64 {
        let mut last = 0;
        board.process(frames, |_, ins| ins[0] = word(x), |_, o| last = o[8]);
        last
    }

    #[test]
    fn download_runs_and_live_writes_change_the_output() {
        let board = SimBoard::new();
        assert_eq!(dac0(&board, 4, 0.5), 0, "nothing loaded: silent");
        let dev = SimDevice(board.clone());
        let p = gain_program(0.5);
        dev.download_live_with(&p, &HardwareConfig::default()).unwrap();
        assert_eq!(dac0(&board, 4, 0.5), word(0.25));
        // Live: the gain's parameter word.
        let q = gain_program(0.25);
        assert!(q.same_layout(&p));
        dev.safeload_param_words(&q.safeload_batches(&q.param_diff(&p)), 0x001C).unwrap();
        assert_eq!(dac0(&board, 4, 0.5), word(0.125));
        // Read-backs mirror the loaded program and parameter RAM.
        let prog = dev.read_program_words(1024).unwrap();
        assert_eq!(prog.len(), 1024);
        let w0 = p.program[0].to_be_bytes();
        assert_eq!(prog[0], [w0[3], w0[4], w0[5], w0[6], w0[7]]);
        let params = dev.read_param_words(q.coeff_used as usize).unwrap();
        assert_eq!(params[q.params[0].0 as usize], q.params[0].1.to_be_bytes());
        // Stop / run through the core control register.
        dev.write_register(0x081C, &[0x00, 0x18]).unwrap();
        assert_eq!(dac0(&board, 4, 0.5), 0, "stopped");
        dev.write_register(0x081C, &[0x00, 0x1C]).unwrap();
        assert_ne!(dac0(&board, 4, 0.5), 0);
        assert!(dev.write_eeprom_with(&p, &HardwareConfig::default()).is_err());
    }
}
