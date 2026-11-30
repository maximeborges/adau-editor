# Recovering a design from a running board

Many ADAU1701 products ship without the SigmaStudio project, and some (amplifiers and car-audio
DSPs with an on-board microcontroller) don't even keep a readable program image you can start from.
adau-editor has two tools for these boards, both on the top bar:

- **Analyze** turns a *program* (read back from the DSP, or the current compile) into a cell graph.
- **Monitor** works from the *parameter values* alone, for boards whose program you can't get, by
  watching what the board's own microcontroller writes into the DSP's parameter RAM.

Neither replaces the original project, but together they usually tell you what the signal chain
is, where every control lives in parameter RAM, and what the filters are set to. Read the
[I2C bus caution](#shared-i2c-bus-caution) below before connecting a programmer to such a board.

## Analyze: from a program to a cell graph

![Analyze window](img/analyze.png)

Analyze disassembles the program and matches every cell body the compiler can produce against it,
modulo address renaming: all catalog cells, every unit count of growable cells, oscillators,
multi-band EQs, aux-ADC inputs and crossover bands (single and double precision). A match needs the
same instruction fields, the same ROM constants and a one-to-one address mapping; wiring is
recovered from the data addresses cells share. Bands regroup into 2- and 3-way crossovers (and
native crossovers of up to 6 ways, see below).

The result lists the identified cells, the words it couldn't explain, and **Controllable params**:
for each parameter-RAM address, the cell and coefficient it drives. That last list is what a
board's microcontroller writes to, so it is the map you need to drive the board yourself.

Programs SigmaStudio compiled are explained completely in our tests (every single-cell reference
program, plus full reference projects round-tripping to their schematic). Some cells compile to
identical code (structural twins), so Analyze may name a sibling class with the same behaviour.

### Native blocks

Programs built from native blocks (Optimised mode) are recognised too. Every native class is
probed at representative settings: 1 to 8 channels, EQs of 1 to 10 bands in both precisions,
crossovers of every band structure (2- and 3-way, folded or not), mixers, muxes and demuxes up to
8 × 8, every compressor, envelope, comparator and source variant. A multi-channel block comes back
as **one node** (`Native.EQ [channels=2 precision=Double bands=5 …]`) with its structural settings;
the tunables (gains, frequencies) are in parameter RAM, at the addresses listed. The GPIO pins and
aux-ADC channel a block uses and a delay's maximum length are read from the program as well.

- **Crossovers.** A `Native.Crossover` of 2 to 6 ways comes back as one node with its way count,
  channels, precision and each edge's section structure (edge types with the same sections, such
  as Linkwitz-Riley 24 and Butterworth 24, compile to the same code; their coefficients tell them
  apart). Its bands are matched one by one, every section structure in both precisions, and
  regrouped: a channel's bands follow each other and every channel reuses the first one's
  coefficients. **Phase-aligned** crossovers (3 ways and more, see
  [CROSSOVER.md §6](internals/CROSSOVER.md#6-n-way-crossovers-native-block-no-sigmastudio-equivalent))
  are recognised too and come back with `phase_aligned` on and each split's Linkwitz-Riley type.
  Their splits are chained (each split runs on the previous split's high-pass) and every band
  carries the all-passes of the splits above it, so a band's code depends on every split type
  above it: these bands aren't probed ahead but generated for the section runs the program holds,
  then regrouped by how each reads the previous one's high-pass.

- **SigmaStudio first.** Many native blocks compile, at one channel, to exactly a SigmaStudio cell's
  code (a native gain *is* `Gain1940AlgNS`, a 4-channel linked volume *is* a 4-unit
  `SWGain1940DBAlg`). A program SigmaStudio could have compiled reads as SigmaStudio cells, and the
  native block with the same code is shown next to the cell (`≡ Native.Gain channels=1 …`). A run
  of cells that is one native block's code (a 5-band EQ is five chained EQ cells) is listed under
  **Native readings**. Native shapes are tried only when SigmaStudio's cells leave words
  unexplained or two cells share a parameter address, which no two SigmaStudio cells do but the
  channels of a native block do.
- **Parameter names.** Native coefficients are named as the compiler names them in the
  `spi_map` (`Gain1_gain`, `EQ1_band2_b0`, `Crossover1_B0_3`): the number is the block's rank
  among the blocks of its class in the program, counting a SigmaStudio cell whose code a native
  block shares as that block.
- **Limits.** EQs of more than 10 bands read as several native readings of up to 10 bands;
  mixers, muxes and demuxes beyond 8 × 8 only as SigmaStudio cells where their code coincides.
  Programs whose NOPs were removed (Optimised mode's opt-in NOP elision) aren't recognised where
  NOPs went: those words are listed as unexplained. A crossover keeps all its NOPs (each one
  separates a section's MACs from its result's store), so crossovers still read back.

Monitor needs nothing special for native blocks: a multi-channel block declares each coefficient
once for all its channels, so an EQ band or crossover section is one biquad run whatever the
channel count, in the coefficient orders Monitor already tries.

Implementation: `engine/src/reconstruct.rs`.

## Monitor: from parameter writes to likely nodes

![Monitor window](img/monitor.png)

On a board with a microcontroller, the MCU usually writes the "live" settings (volume, tone,
crossover, EQ) into parameter RAM at power-up and whenever a knob or encoder moves. Monitor reads
parameter RAM back over the programmer and turns what it sees into likely nodes:

- **Watch** polls parameter RAM (~4 Hz) and highlights the addresses that changed recently: turn a
  control and see which coefficients move.
- **Recover schematic** groups the observed values into contiguous runs and scans them for stable
  biquads (each reported with its shape, corner frequency and gain) and single gain coefficients.
  It works on the dense parameter RAM, zeros included, so flat or unity biquads still group
  correctly; windows with a zero `b0` are treated as unused RAM, not filters. **Build nodes** puts
  the result on the canvas.
- **Capture A / Diff vs A** maps one control at a time with a single-shot A/B diff (see below).
- **Load aux-ADC pot probe** handles potentiometers wired to the DSP's auxiliary ADC (see below).

The biquad coefficient order can't be proven from values alone: both `[b0, b1, a1, b2, a2]` and
`[b0, b1, b2, a1, a2]` are tried, and a run is flagged ambiguous when both parse as stable. The
recovered frequency response is right either way.

Implementation: `engine/src/recover.rs`.

### Shared I2C bus caution

On most such boards the programmer and the board's microcontroller are **both masters on the same
I2C bus**. Continuous polling collides with the MCU's own writes: controls can misbehave mid-turn
(a volume encoder skipping, for example) and settings can be written wrongly. Use the single-shot
**A/B diff** instead:

1. Capture A.
2. Physically disconnect the programmer.
3. Move exactly one control.
4. Reconnect and click **Diff vs A**.

The addresses that changed belong to that control. Never poll continuously while you're turning a
knob the MCU handles.

### Potentiometers on the auxiliary ADC

Pots that go to the DSP's auxiliary ADC never appear as parameter writes: the program reads them
from coefficient addresses `AUX_ADC_0..3` (1557–1560), above the parameter-RAM range the control
port can read (0–1023). Watching parameter RAM shows "nothing changed" even while you turn them.

**Load aux-ADC pot probe** downloads a tiny program, `accum0 = 0 + coeff[AUX_ADC_n]*data[one];
data[n] = accum0`, that copies the four aux-ADC channels into readable slots 0–3, then reads them.
It needs the relevant MP pins set to Aux ADC and the aux ADC enabled; the Hardware panel's "All
GPIO-input pins to Aux ADC (+ enable)" button does both. It **replaces the running program**, so note the
board's state first. If a pot still doesn't move any probed slot, it is analog-only and not
connected to the DSP.

## A typical session

1. Connect the programmer with the board powered, and read the program back if the board allows it
   (Analyze, Re-read). If you get a program, Analyze gives the topology and the parameter map.
2. Without a program, open Monitor, read parameter RAM once, and **Recover schematic** for the
   filters and gains the MCU set at power-up.
3. Map each control with A/B diffs.
4. Probe the aux ADC for pots that didn't show up.
5. Rebuild the design in the editor from what you found, compare by ear or in the Simulation
   window, and only then consider writing your own EEPROM image (see [FLASHING.md](FLASHING.md)).
