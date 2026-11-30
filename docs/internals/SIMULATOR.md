# Sigma100 interpreter (`engine/src/sim.rs`)

An instruction-level interpreter of the ADAU1701 core. Two uses:

- **Test infrastructure**: the optimising compiler is checked by running the Compatible and the
  Optimised program side by side on the same inputs and requiring bit-identical outputs (see
  [OPTIMISER.md](OPTIMISER.md)).
- **Simulation mode** in the editor (Device ▸ Simulation, see the [user guide](../USER-GUIDE.md)): the design runs
  on the interpreter and you hear it. `engine/src/simdev.rs` wraps it as a `Device`
  (`Connection::Sim(SimBoard)`), so Download, Live, safeload, Meters and the program read-back go
  through the same code as with a board.

It is not a model of the analog side (ADC/DAC filters, levels), the serial ports' timing or the
control port's timing.

## Speed

`Sim::load` decodes the program once into a compact op list: NOPs are dropped, plain MACs / stores
(no condition, no offset, RAM data — the bulk of a program) take a fast path, MACs over the RAM
constants (`data[one]`, `data[zero]`) use the constant directly, and every coefficient read is one
load from a flat 2048-word coefficient memory (ROM + parameter RAM + hardware registers, refreshed
each sample). `cargo run --release -p sigma100 --example sim_bench` (this machine):

| Program | Instructions | Speed |
|---|---|---|
| A factory 2.1 amplifier design (two DP crossovers) | 247 | ~19× real time at 48 kHz |
| Full program (that design tiled to 1016 instructions) | 1016 | ~4.9× real time |

The engine is built optimised even in debug builds (`[profile.dev.package.sigma100]`), so the
editor's own debug build keeps up too (the GPIO 2-way example plays at ~9 % of real time in a debug
editor).

The editor never runs the simulator inside an audio callback (cpal or the PipeWire / JACK process
callback): the board sits behind a mutex shared with the device path (Download, Live, Meters), and a
full program has only ~5× headroom in release, so a lock or a slow block would cause xruns. The
`dsp-simulation` thread runs 256-frame blocks and the callbacks only move samples through lock-free
rings, in **whole frames only** (a partial frame would shift every later frame's channels). The
output ring holds about a second; the thread keeps a few of the device's callbacks queued
(`OutSink::target`: 3 × the largest callback seen, at least 2 periods), so callbacks of any size
are served without gaps and the latency stays a few periods: a system device is asked for 512-frame
periods where it allows a choice (else its own), PipeWire / JACK runs at the graph's period. A
device callback starts playing only once a whole callback is queued, outputs silence for frames not
yet delivered and counts them as dropped (shown in the panel). System devices are opened by their
stable id (several ALSA devices share one name) in their own sample format (i8 … f64, converted).
The audio never depends on the UI: `simulation::tests::live_path_plays_what_the_offline_render_does`
pulls 256- and 4800-frame callbacks from a plain thread and checks they play the offline render
sample for sample.

`Sim::new(&CompiledProgram)` / `Sim::load` load the program and parameter RAM (zeroed data RAM and
registers; GPIO / aux-ADC inputs kept). Per sample,
`step()` runs every program word once, then advances the circular data base. Inputs: `inputs`
(serial channels, 5.23 words), `gpio` / `aux_adc` / `intface` (read as coefficients). Outputs:
`digout[0..12]` (DIG0–7, DAC0–3) and `regout`. `read_data(a)` is a readback: the word the last
sample stored at `a` (the circular base has advanced since, so it is one word behind what the next
sample reads at `a`).
`SimDevice::read_words` serves this data RAM, which a real ADAU1701 can't do (only parameter and
program RAM are control-port readable), so Meters work here but not yet on a board; see
[LIVE-READBACK-PLAN.md](LIVE-READBACK-PLAN.md).

## Semantics

Confirmed by structure (assembler/word map, templates) and by the self-checks below:

- One MAC per word: `dest = src ± coeff × data`. Sources: `0`, `accum0/1/2`, `ser_port`,
  `accum0 and/or/xor xreg`, `|accum0|`, `accum0 << 23`, `accum0 >> 23`, `db`.
- Coefficient address 512+N = parameter N; 1536–1560 = interface / GPIO / aux-ADC registers;
  2047 = `yreg`; ROM `2_pow_*` constants. Data 8188 = `xreg`, 8189 = zero, 8190 = one (1.0), 8191 =
  one LSB.
- Indexing: the word's bit 8 adds `yreg` to the coefficient address, bit 7 adds `xreg` to the data
  address (the assembler's field names are swapped relative to their meaning).
- `xreg = coeff[..]`, `yreg = data[..]` load raw 28-bit words; as offsets they are integers.
- `ucr` latches (accum0, accum1); `skip` drops the word's write when the selected condition holds on
  the latched values; `swap` on a store stores `accum1` instead of `accum0`.
- Data RAM below 2048 is circular: the base moves one word per sample, so a word written at address
  a+1 is read at address a one sample later (`x_zm1` is declared before `x`). The single- and
  double-precision biquad self-checks only pass with this direction.

**ASSUMED** (plausible, consistent, not confirmed on hardware):

- Accumulators are exact (no width limit, no saturation); stores floor to a 28-bit word and
  saturate.
- `accum0_shiftleft23` stored = the 23 bits below the 5.23 LSB (positive), as the DP biquads use it.
  The DP biquad's response matches its design, which supports this.
- Bitwise ops work on the 28-bit word view of `accum0`.
- `db` / `dbreg`: `dbreg` is a fourth accumulator; `db` reads it as a level, `1 + log2(v) / 32`
  (0 for `v` ≤ 2^-32). The cells use `floor(32 · db)` as a table index, so one word is a factor of
  2 in `v`. SigmaStudio's own tables agree: `DivisionAlgDB`'s reciprocal table halves per word,
  and the compressors' 3 dB-per-word gain curves put +6 dB peak / +3 dB RMS at word 32, so a
  compressor's static curve in the simulator follows its designed curve (tested in
  `engine/tests/native_dynamics.rs`). Whether the core's log is exact or a piecewise-linear
  mantissa is not confirmed.
- `update_slew`: the hardware coefficient slew is not modelled; the word reads the coefficient at
  its encoded address.
- ROM `sin_*`: one sine period over 256 entries.
- GPIO input level: a high pin reads `1 << 23` (1.0 in 5.23) at `GPIO_n` (`simdev::GPIO_HIGH`), a
  low pin 0. The editor's GPIO selectors go through LBuffer cells (any non-zero level → the pin's
  bit weight), so they select the same case whichever encoding the real core uses.
- Aux ADC: a pot at position p (0..1) reads `p` in 5.23.
- No pipeline hazards: every word sees the previous word's results. The real core needs the
  templates' `nop`s around register writes; the optimiser never removes or reorders them, and the
  compiler refuses any program that breaks SigmaStudio's pipeline rules
  ([SCHEDULER.md](SCHEDULER.md#pipeline-hazards)), so a simulated program never depends on this.
- Every data address below 2048 rotates (non-modulo data, used by 2 catalog templates, is treated
  as modulo).

## Self-checks (`cargo test -p sigma100 --lib sim::`)

- a wire passes samples through unchanged;
- a single-precision biquad (multi-band EQ) and the catalog's double-precision `EQ1940Single`
  match their designed magnitude response within 0.1 dB at three frequencies;
- reloading resets the core, NOPs are not executed;
- a readback tap reads what the last sample stored.

Simulation-mode checks (`cargo test -p adau-editor simulation`, `cargo test -p sigma100 simdev`):
a WAV file rendered through an EQ matches the EQ's designed response (3 frequencies, ±0.15 dB); a
Live (safeload) coefficient change through the regular device path changes the output by the
designed 6 dB; the GPIO-switched 2-way example plays full range with MP2 low and the 100 Hz split
with MP2 high; Meters read back the selector's case and light it.

## A finding: unwired inputs read stale data

A cell input left unconnected compiles, as in SigmaStudio, to a fresh data slot that nothing
writes. With circular data RAM, that slot reads whatever the neighbouring address held one sample
earlier, so its value depends on the layout. In SigmaStudio's layouts it is often a self-feeding
copy that stays zero, but not always. A Switch case that doesn't drive an output relies on this
being silence; check on hardware. The optimiser's shared mux reads a true zero for unwired inputs.
