# Optimising compiler (`engine/src/optimise.rs`)

Project setting **Tools ▸ Compiler**: **Optimised** (default) or **Compatible**.

- **Compatible** = `compile::compile_ic`: SigmaStudio's own cell code, byte-exact with SigmaStudio
  (all oracle ratchets).
- **Optimised** = a schematic → schematic rewrite (`optimise::optimise`) before the same compile.
  There is no SigmaStudio oracle for it, so every rewrite is tested **differentially**: Compatible
  and Optimised programs run in the interpreter ([SIMULATOR.md](SIMULATOR.md)) on the same inputs and GPIO states,
  and every output word of every sample must be equal (`engine/tests/optimiser.rs`,
  `editor/src/demos.rs::examples_optimise_without_changing_the_sound`).

`optimise::compile(ic, mode)` returns the program and an `OptReport`. Surviving cells keep their
ids, and a replacing cell takes the id of a replaced one, so the editor's cell → node mapping,
meters and the selector's live-lit tap keep working.

## Rewrites

The editor's Switch / Case outputs and multiplexer nodes don't reach these rewrites in Optimised
mode: the editor builds them as native mixers and selector sources itself
([NATIVE.md](NATIVE.md#switch--case-and-multiplexers-n11)). Rewrites 1 and 2 still apply to
SigmaStudio cells from imported projects and to the cells the editor keeps (a clickless panel Mux).

1. **Fused GPIO selector.** `GPIOInput → BufferAlg` bits summed by an `AdderAlg` (or one bit)
   become one `OptGpioCode_{pins}` cell:
   ```
   accum1 = 0
   per pin:  accum0 = GPIO_p · 1, ucr
             accum1 = accum1 + w_k · 1, skip, acc0_eq_0
   data[out] = accum1
   ```
   The weights are the buffers' parameters, so they stay editable. If the code feeds a lookup
   `DCinputmuxAlg` whose table is the identity (DC k on data input k), the lookup and its DC sources
   are bypassed; the code takes the lookup's id and its readback tap. A non-identity table is kept,
   so editing it stays a parameter-only change.
2. **Shared crossfade.** `DCinputmuxAlgSlew` cells with the same select source, size and parameters
   (a clickless stereo Mux on a signal selector, every output of a Switch) become one
   `OptMuxSlew{K}` cell. Its body is SigmaStudio's own `DCinputmuxAlgSlew` body for that size with
   K input-copy blocks and K outputs; the crossfade control and the `xreg`/`yreg` loads run once,
   and each extra channel only copies its inputs and does the two voices. Members are merged only
   when moving them to the last member's place changes no read/write order. Unwired data inputs
   read a true zero (`z{input}` in the class name; see [SIMULATOR.md](SIMULATOR.md) on stale slots).
3. **Dead code.** Cells none of whose results reach an output, a readback tap, a level detector
   or a cell without outputs are dropped.
4. **Write-first delays.** Every whole-sample delay (`MultCtrlDelGrowAlg`) becomes `OptDelay`
   (`delay::WRITE_FIRST_DELAY`): per channel, store the input at `buff + Delay` and then read
   `buff`, instead of SigmaStudio's read-then-store. Delays 1..=max are bit-identical to
   Compatible; a Delay of 0 now reads this sample's input (a wire) instead of a stale word (see
   [REPEATERS.md](REPEATERS.md), "Delay 0"). Pins, coefficient and data layout are unchanged, so
   the Delay stays a parameter-only change at any line length. Cost: one `nop` per cell, keeping
   two words between the `xreg` load and its first indexed store as SigmaStudio's fractional delays
   do (its templates never index a store sooner). The only rewrite that adds an instruction; a
   delay fed by its own output keeps the stock order (writing first would store last sample's
   output). Tests: `engine/tests/delays.rs`.

## NOP elision (opt-in)

`optimise::compile_with(ic, mode, Options { elide_nops: true })`, project setting **Tools ▸
Compiler ▸ Remove redundant NOPs** (off by default; Compatible ignores it). After the rewrites
above, `compile::compile_ic_elide_nops` compiles the schematic as usual (same allocation, same
`spi_map` and parameter RAM), then deletes from the emitted program every NOP that
`hazard::check` doesn't need, before assembly, so the 1016-instruction limit applies to what is
left (a design just over the limit compiles). `OptReport::nops_removed` counts them; per-cell
`cell_cost` instruction counts shrink with them. The pre-check that the whole (unoptimised)
design compiles uses the same option, so a design that only fits elided is not refused by it.

- **Algorithm** (`hazard::redundant_nops`): one greedy pass in program order over the whole
  concatenated program (the rules cross cell boundaries). A NOP is dropped when the two kept words
  before it and the two original words after it break no rule. Every rule spans at most three
  consecutive words, so that window holds every violation the deletion could create, and the
  program (kept prefix + untouched rest) stays clean at each step: clean by construction, linear,
  deterministic. Within a run of NOPs it keeps exactly as many as a rule needs; across runs it
  is first-come (not proven minimal). `compile_ic`'s pipeline check then re-checks the result.
- **Kept on purpose**: the IC input's `nop` before each `data[a] = ser_port`. No rule needs it, but
  it is SigmaStudio's fixed input framing (`ICSigma100In`), not cell code, and its purpose isn't
  known; it costs one word per input channel (at most 8 per design).
- **Not SigmaStudio's**: SigmaStudio never removes a NOP. The rules are its `PipeLineViolations`
  ([SCHEDULER.md](SCHEDULER.md#pipeline-hazards)), not yet measured on silicon, hence opt-in until
  [HARDWARE-TEST-PLAN.md §9](../HARDWARE-TEST-PLAN.md#9-pipeline-rules) passes. A NOP SigmaStudio's
  templates keep for a reason the rules don't express would go too (for example the write-first
  delay's extra `nop`, rewrite 4, which keeps a two-word gap where the rule asks for one).
- **Recovery**: Analyze matches cell shapes including their NOPs, so an elided program read back
  from a board reconstructs less well.

Tests: `hazard::tests` (at each rule's boundary, the load-bearing NOP stays and a redundant one
goes; pinned NOPs; an already broken program gets no worse), `hazard::elision` (every catalog cell,
both modes, no oracles needed), `engine/tests/nop_elision.rs` (every oracle schematic and import
in both modes: hazard-clean, no longer, identical non-NOP instruction sequence, identical layout
and simulator output on noise + steps; the oracle program files at word level; the instruction
limit applies after elision), `editor/src/demos.rs` (every example, simulated).

Savings (`engine/tests/snapshots/nop_elision.txt`): over the 296 oracle schematics, 279 of the
1037 NOPs in cell code go (the other 688 NOPs are the IC input's); the shipped examples lose 1–9
instructions each (`active_crossover_2way` 226 → 217, `system_2_1_sub_pot` 122 → 118,
`gpio_2way_switch` 190 → 185). SigmaStudio's cell code mostly carries NOPs a rule needs (the
NOP-deletion snapshot in SCHEDULER.md); the larger gain is for generated code (native blocks),
which can be written NOP-free and padded only where a rule asks.

Not done: **peephole** store → load elimination and constant folding. A store floors and saturates
to 28 bits while the accumulator keeps full precision, so dropping a reload changes results unless
the accumulator semantics are confirmed; unity multiplies are the template's copy idiom.

## Savings

| Design | Compatible | Optimised | What |
|---|---|---|---|
| `examples/gpio_2way_switch.adauproj` | 301 instr, 132 data | 190 instr, 94 data | one 3-channel clickless mixer (1 crossfade), GPIO case map (N11; the same code the rewrites gave) |
| `examples/gpio_source_select.adauproj` | 171 instr, 60 data | 96 instr, 31 data | one stereo clickless mixer, GPIO case map as a coefficient table (N11; 113 / 40 with the rewrites alone) |
| A commercial 2.1 amplifier's factory design (SigmaStudio import) | 266 instr, 144 data | 122 instr, 72 data | 72 DC sources nothing reads |

## Consequences

- Parameter addresses differ between modes: an external controller (MCU, ESP32) writing
  parameters by address must use the Optimised program's map. The 2.1 design above, for instance, has an
  MCU that writes the 72 DC sources the optimiser drops.
- Switching modes changes the program, so Live does a full download (the layout check sees it).
- Meters on cells that get merged or dropped disappear in Optimised mode.
- One deliberate difference in sound: a whole-sample Delay of 0 is a wire in Optimised and stale
  data in Compatible (rewrite 4). The differential tests use delays ≥ 1 there; the editor notes a
  0 in Compatible mode.
