# Recovering a design from a running board

Many ADAU1701 products ship without their SigmaStudio project, and some (amplifiers and car-audio
DSPs with a microcontroller) don't keep a readable program either. Two top-bar tools help:

- **Analyze**: a *program* (read back from the DSP, or the current compile) → a cell graph.
- **Monitor**: the *parameter values* alone → likely nodes, by watching what the board's
  microcontroller writes into parameter RAM.

Together they usually give the signal chain, where each control lives in parameter RAM and the filter
settings. Read the [I2C bus caution](#shared-i2c-bus-caution) before connecting a programmer to such a
board.

## Analyze: from a program to a cell graph

![Analyze window](img/analyze.png)

Analyze disassembles the program and matches every cell body the compiler can produce, modulo
address renaming: all catalog cells, every unit count of growable cells, oscillators, multi-band EQs,
aux-ADC inputs and crossover bands (single and double precision).

- **A match**: same instruction fields, same ROM constants, a one-to-one address mapping.
- **Wiring**: from the data addresses cells share.
- **Crossovers**: bands regroup into 2- and 3-way crossovers (native: up to 6 ways, below).

The result lists:

- **Identified cells**.
- **Unexplained words**.
- **Controllable params**: per parameter-RAM address, the cell and coefficient it drives. This is
  what the board's microcontroller writes to, so it's your map to drive the board.

Programs SigmaStudio compiled are explained completely in our tests (every single-cell reference
program; full reference projects round-trip to their schematic). Structural twins (cells with
identical code) may come back as a sibling class with the same behaviour.

### Native blocks

Programs from native blocks (Optimised mode) are recognised too. Each native class is probed at
representative settings: 1 to 8 channels, EQs of 1 to 10 bands in both precisions, crossovers of 2
to 6 ways (folded or not), mixers with Mix, Select, Crossfade and Route outputs up to 8 × 8, every
compressor, envelope, comparator and source variant.

- **One node per block**: e.g. `Native.EQ [channels=2 precision=Double bands=5 …]` with its
  structural settings; tunables (gains, frequencies) at the listed parameter addresses. GPIO pins,
  aux-ADC channel and a delay's maximum length are read from the program too.
- **Crossovers**: a 2- to 6-way `Native.Crossover` comes back with way count, channels, precision
  and each edge's section structure. Edge types with the same sections (e.g. Linkwitz-Riley 24 and
  Butterworth 24) share code; the coefficients tell them apart.
- **Phase-aligned crossovers** (3+ ways, see
  [CROSSOVER.md §6](internals/CROSSOVER.md#6-n-way-crossovers-native-block-no-sigmastudio-equivalent)):
  recognised, with `phase_aligned` on and each split's Linkwitz-Riley type. Their band code depends on
  every split above, so bands are generated from the program's section runs rather than probed ahead.
- **SigmaStudio first**: many blocks compile at one channel to exactly a SigmaStudio cell (a native
  gain *is* `Gain1940AlgNS`, a 4-channel linked volume a 4-unit `SWGain1940DBAlg`).
  - Such code reads as the SigmaStudio cell, with the native equivalent alongside (`≡ Native.Gain
    channels=1 …`).
  - A run of cells forming one native block (five chained EQ cells = a 5-band EQ) is listed under
    **Native readings**.
  - Native shapes are tried only when SigmaStudio's cells leave words unexplained or two cells share
    a parameter address (only a native block's channels do).
- **Parameter names**: as in the compiler's `spi_map` (`Gain1_gain`, `EQ1_band2_b0`,
  `Crossover1_B0_3`); the number is the block's rank among its class in the program, a SigmaStudio
  cell sharing a native block's code counting as that block.
- **Limits**:
  - EQs over 10 bands: several native readings of up to 10 bands.
  - Mixers beyond 8 × 8: only as SigmaStudio cells where the code coincides.
  - NOP elision (Optimised, opt-in): words around removed NOPs are unexplained. Crossovers keep all
    their NOPs, so they still read back.

Monitor needs nothing special for native blocks: a multi-channel block declares each coefficient once
for all channels, so an EQ band or crossover section is one biquad run in the orders Monitor already
tries.

Implementation: `engine/src/reconstruct.rs`.

## Monitor: from parameter writes to likely nodes

![Monitor window](img/monitor.png)

A board's microcontroller usually writes the live settings (volume, tone, crossover, EQ) into
parameter RAM at power-up and whenever a knob or encoder moves. Monitor reads parameter RAM back
over the programmer:

- **Watch**: polls (~4 Hz) and highlights recently changed addresses; turn a control to see which
  coefficients move.
- **Recover schematic**: groups the values into contiguous runs and finds stable biquads (shape,
  corner frequency, gain) and single gains. Works on the dense RAM, zeros included, so flat or unity
  biquads still group; a window with a zero `b0` is unused RAM. **Build nodes** puts the result on
  the canvas.
- **Capture A / Diff vs A**: maps one control at a time with a single-shot A/B diff (below).

Biquad coefficient order can't be proven from values alone: `[b0, b1, a1, b2, a2]` and
`[b0, b1, b2, a1, a2]` are both tried, and a run is flagged ambiguous when both parse as stable. The
recovered frequency response is right either way.

Implementation: `engine/src/recover.rs`.

### Shared I2C bus caution

On most such boards the programmer and the microcontroller are **both masters on the same I2C bus**.
Continuous polling collides with the MCU's writes: controls misbehave mid-turn (a volume encoder
skipping) and settings can be written wrongly. Use the single-shot **A/B diff**:

1. Capture A.
2. Physically disconnect the programmer.
3. Move exactly one control.
4. Reconnect and click **Diff vs A**.

The changed addresses belong to that control. Never poll continuously while turning a knob the MCU
handles.

### Potentiometers on the auxiliary ADC

Aux-ADC pots never appear as parameter writes: the program reads them from coefficient addresses
`AUX_ADC_0..3` (1557–1560), outside the control port's readable range. Find them through Analyze
(the program's Aux ADC cells) instead.

## A typical session

1. Connect the programmer with the board powered; read the program back if possible (Analyze,
   Re-read). With a program, Analyze gives the topology and parameter map.
2. Without one: Monitor, read parameter RAM once, **Recover schematic** for the filters and gains
   set at power-up.
3. Map each control with A/B diffs; check Analyze for aux-ADC pots, which never show up there.
4. Rebuild the design, compare by ear or in the Simulation window, and only then consider writing
   your own EEPROM image (see [FLASHING.md](FLASHING.md)).
