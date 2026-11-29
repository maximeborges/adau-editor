# Repeater cells — growing a cell to N repeat units

"Repeater" cells in SigmaStudio grow when you add an *algorithm* (a repeat unit): adders and
mixers grow inputs, splitters and demuxes grow outputs, per-channel gain/mute/delay grow channels.
Which cells grow, and in which direction, comes from each SigmaStudio cell's `RepeaterAttribute`,
generated into `engine/src/catalog_repeat.rs` by `tools/gen_repeat.py` in the adau-editor-re repo.

A **unit is not always one pin**: a stereo mixer unit is an L/R input pair, a cross-fade unit has
two inputs plus a control, an oscillator unit is one output with no input. The real pin order
(`_P1.._Pn`) is SigmaStudio's: static side first, then each unit's dynamic pins
(`BaseRepeater.RepeatCount`).

## API

- `schematic::CellInstance.repeat: u16` — repeat-unit count (`0` = the cell as SigmaStudio places
  it). `Ic::add_repeated(cell_type, params, repeat)` places a grown repeater.
- `compile::repeat_bounds(class) -> Option<(min, max)>` — the unit counts the compiler can build
  (the editor's add/remove range). `compile::supports_grow(class)` = more than one count.
- `support::pin_counts(class, repeat)` / `compile::cell_pins` — the real `(inputs, outputs)` at that
  count; the editor sizes nodes from this (never one-pin-per-unit arithmetic).
- `catalog::grown_body(class, units)`, `catalog::grown_units(class)`, `catalog::units_for_pins(class,
  ins, outs)`, `catalog::default_repeat(class)` — the captured emissions below.

## How a repeater's body is produced (`compile::cell_template`, in priority order)

1. **SigmaStudio's own emission** for exactly that unit count: `engine/data/grown.bin` (per-class
   zlib chunks, 286 KB for 9.7 MB of IR text) + the index `engine/src/catalog_grown.rs`, generated
   by `tools/gen_grown.py` (adau-editor-re repo) from SigmaStudio's own cell code captured at every
   `RepeatCount = N` (pins named `I<j>`/`O<j>`, layout headers carrying the runtime
   `RepeaterAttribute` min/max) and at the default count. Every count in a class's [MinGrowth, MaxGrowth] is stored verbatim (89 classes, 1272
   bodies); counts below MinGrowth only when self-consistent. `catalog::grown_body` inflates a class
   once on first use. Operands become pin markers directly — no reconstruction.
2. **Delay cells** (`MultCtrlDelGrowAlg`, `MultCtrlFracDelGrow{,AllPass,Fixed}Alg`): their captured
   template is an empty stub, so `engine/src/delay.rs` ports SigmaStudio's `Code` getter line for
   line, for any channel count. Max-delay buffer = SigmaStudio's default (1 sample); see below.
3. **Reconstructed growers** (`grown_template_lines`) for counts not captured: additive fan-in
   (AdderAlg/SubAlg), coeff-scaled fan-out (MultiCtrlSplitter/SingleCtrlSplit), and whole-body
   channel duplication. These cover arbitrary N.
4. Otherwise, for a class with captured emissions, an explicit error (`N repeat units is not
   supported yet (supported: [...])`) — never a silent mis-wire.

Fixed-pin cells whose `get_Code` still loops over `RepeatCount` (chime point tables:
`ChimeAlg`, `OptimizedChime*`; the EQ1940 family and LevelDetGrow at 1) compile with SigmaStudio's
default count when `repeat == 0`.

### SigmaStudio shares one control across channels

The captured multi-channel emissions show that SigmaStudio's per-channel gain/mute cells do NOT
duplicate the control per channel: a 2-channel `MuteNoSlewAlg` has ONE `mute` coeff applied to both
channels, and `SWGain1940DBAlg` runs one slew ramp (shared `target`/`step` + state) and applies it
to every channel via `yreg`. The reconstructed channel grower (3) duplicates the whole body instead;
it is only used beyond the captured counts. (Editor follow-up: per-channel controls for these cells
should collapse to one.)

## Validation

Byte-exact against SigmaStudio's own compile of every catalog cell at its toolbox-default size
(adau-editor-re `testdata/cells/`, `engine/tests/oracle_cells.rs` ratchet): all 246 oracle cells, including every
repeater with an oracle (muxes, stereo/multi-control/NxN mixers, demuxes, splitters, oscillators,
min/max ladders, delays, chimes). Grown well past the default — 32 SigmaStudio compiles of cells
grown through its own Add-button path (`BaseCell.ModifyRepeater`, the oracle harness's
`run_oracle.py Class@N` in the adau-editor-re repo): adders, min/max, every mixer family (NxN at 10), muxes/demuxes, splitters at their max
(15), oscillators, per-channel gain/mute/clip, delays at 8 channels — all byte-exact
(adau-editor-re `testdata/cells_grown/`, `grown_oracles_are_byte_exact`). `tests/grown_ranges.rs` compiles
every repeater at every count in its range (71/74; exceptions below).

Gotcha: a *placed* oscillator with SigmaStudio `RepeatCount` N has N-1 outputs (the dumper's units
are pins); oracle topologies derive our unit count from pin counts, not from `ss_repeat_count`.

## Known gaps

- **Delay length**: done — `CellInstance.max_delay` (samples per channel; SigmaStudio's default 1,
  its UI caps it at the free data RAM: `MultipleCtrlDelay.MaximumChanged` →
  `GetAvailableResources`). `delay::delay_body` reserves it per channel; the fractional delays'
  `Limit1buffersize` / `scalingfactor` follow it (`params::Ctx::max_delay`); a design over 2048 words
  of data RAM (reservations included) is a compile error. Editor: the whole-sample Delay sizes its
  own line (`Node::delay_reserve` = the "Reserve more" override `Node.max_delay`, else
  SigmaStudio's default, grown to the longest Delay), so imports keep their reserve byte-exact and a
  Delay within it stays param-only for live tuning; the fractional delays keep an explicit "Max
  delay" field (their Delay is scaled by the line). Delay fields show ms / m / samples (double-click
  the label).
- **Delay 0**: SigmaStudio's `MultCtrlDelGrowAlg` reads `buff` and then writes the input at
  `buff + Delay`. Data RAM is circular (a word written at a+1 is read at a one sample later), so
  1..=max delays by exactly that many samples, but 0 writes the word just read: the read gets the
  nearest written address above the line instead (in the simulator: a following cell's input net a
  few samples old, or with nothing above, the cell's own input 2045 samples ≈ 43 ms late). Our body
  is byte-exact with SigmaStudio's (oracles `MultCtrlDelGrowAlg`, `@8`) and its UI offers 0 (the
  default), so this is SigmaStudio's own behaviour; not yet confirmed on hardware. **Optimised**
  builds the cell write-first (`delay::WRITE_FIRST_DELAY`, rewrite 4 in
  [OPTIMISER.md](OPTIMISER.md)): 0 = a wire at any line length, the Delay stays a parameter word.
  Compatible keeps SigmaStudio's code and the editor flags a 0 (block note, ⚠ by the field, export
  note). The fractional delays (`…Fixed`, `…AllPass`) write before they read and are wires at 0;
  the obsolete `MultCtrlFracDelGrowAlg` (byte-exact code, legacy toolbox only) spans half the line
  to the full line in the simulator (0 % = max/2), which the editor's ms / samples display doesn't
  account for. Tests: `engine/tests/delays.rs`.
- **Parameter layout of grown cells**: values follow SigmaStudio's own coefficient names per unit
  count (`params::Layout`), not "base params × units"; cells whose grown code has ONE coefficient for
  all units (multi-channel mute / SW gain / hard clip / delays) get one shared control.
- `FlangeAlg`: no capture (SigmaStudio's compiler crashes on it) and no port yet.
- `HWGain1940Alg` (AD1940-only) and `MultiEnvelopeDetectAlg` (coefficient-memory stores) can't be
  built on a Sigma100 — SigmaStudio refuses them too.
- Unconnected repeater inputs: done — compiled as SigmaStudio does (fresh slot per open input);
  adau-editor-re `testdata/cells_grown_unwired/StereoMixerAlg@8` (inputs 11–16 open) is byte-exact.
