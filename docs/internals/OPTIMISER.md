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

Not done: **peephole** store → load elimination and constant folding. A store floors and saturates
to 28 bits while the accumulator keeps full precision, so dropping a reload changes results unless
the accumulator semantics are confirmed; unity multiplies are the template's copy idiom.

## Savings

| Design | Compatible | Optimised | What |
|---|---|---|---|
| `examples/gpio_2way_switch.adauproj` | 299 instr, 132 data | 188 instr, 94 data | 3 output muxes share 1 crossfade, GPIO chain fused, identity lookup bypassed |
| `examples/gpio_source_select.adauproj` | 171 instr, 60 data | 113 instr, 40 data | stereo clickless Mux shares 1 crossfade, GPIO chain fused |
| A commercial 2.1 amplifier's factory design (SigmaStudio import) | 266 instr, 144 data | 122 instr, 72 data | 72 DC sources nothing reads |

## Consequences

- Parameter addresses differ between modes: an external controller (MCU, ESP32) writing
  parameters by address must use the Optimised program's map. The 2.1 design above, for instance, has an
  MCU that writes the 72 DC sources the optimiser drops.
- Switching modes changes the program, so Live does a full download (the layout check sees it).
- SigmaStudio export always writes the Compatible design, with a note.
- Meters on cells that get merged or dropped disappear in Optimised mode.
- One deliberate difference in sound: a whole-sample Delay of 0 is a wire in Optimised and stale
  data in Compatible (rewrite 4). The differential tests use delays ≥ 1 there; the editor notes a
  0 in Compatible mode and in the SigmaStudio export.
