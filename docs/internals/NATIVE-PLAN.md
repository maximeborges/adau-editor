# Native blocks: plan

Plan for replacing SigmaStudio's cells in the default toolbox with **native blocks**: blocks with
their own code generators, free to be more efficient than SigmaStudio's cell code. How they work is
in [NATIVE.md](NATIVE.md). SigmaStudio `.dspproj` **import stays 1:1** (Compatible mode
byte-exact, oracle ratchets untouched); there is no `.dspproj` export. SigmaStudio's cells stay
available behind the **Show SigmaStudio cells** toolbox checkbox, and imported projects keep
showing them.

Status markers: ✅ done · ⏳ open · ✖ dropped.

## Principles

- **One generator per block**, emitting IR with named pins (`I{k}_in` / `O{k}_out`) that goes
  through `compile::parse_named` and the normal link / allocate / assemble path.
- **Multi-channel by design**: one block, N channels, coefficients declared once and shared.
- **Structure vs tunables**: anything that changes the program is a structural setting; everything
  else only changes parameter words, so Live tuning keeps using safeload (`same_layout` /
  `param_diff`). A test per block enforces it.
- **Coefficient names are an API** (`spi_map`, `retune`, MCU code): `{Block}{ord}_{coeff}`,
  snapshot-tested ([NATIVE.md](NATIVE.md#coefficient-names-spi_map)).
- **Validation**: every block is compared in the simulator with its SigmaStudio cell graph (class
  A bit-identical, B stated tolerance, C functional), is pipeline-hazard clean, round-trips through
  the project file and has a cost ratchet ([NATIVE.md](NATIVE.md#validation-classes)).
- **NOPs**: SigmaStudio's compiler never inserts NOPs and only reports pipeline violations; the
  hazard checker (`hazard.rs`) encodes those rules, so NOP-free generators are checked before
  hardware. The minimal distances still need confirming on a board.

## Done

| # | Milestone | Status |
|---|---|---|
| M0 | Multi-corner wires; multi-channel crossover; `.dspproj` export removed | ✅ |
| H1 | Pipeline-hazard checker (`engine/src/hazard.rs`), corpus ratchet, NOP-mutation snapshot, `dis` annotations | ✅ |
| N1 | Engine framework (`native/`, `NativeGen`, hooks, `reference()` lowering) | ✅ |
| N2 | Editor framework (node / project fields, generic panel, native toolbox + checkbox, `build_ic`) | ✅ |
| N3 | Gain (gain, clickless volume, mute and polarity in one block), Clipper, DC | ✅ |
| N4 | Parametric EQ (presets Filter, Tone), First-order filter, DC blocker; band editor and first-order plot | ✅ |
| N5 | Crossover: 2 to 6 ways, multi-channel, polarity folding, phase-aligned option (3+ ways, Linkwitz-Riley); N-way designer with the sum and its phase | ✅ |
| N6 | Mixer / router: one block, per output Mix, Select, Crossfade or Route; matrix view | ✅ |
| N7 | Delay (write-first; ms / m / samples in the panel) | ✅ |
| N8 | Sources: Sine (+ phase outputs), Oscillator (square / triangle / saw / pulse), Noise (white / pink), Sweep | ✅ |
| N9 | Compressor (RMS / peak, linked N-channel detection; presets Limiter, Noise gate) with the curve editor | ✅ |
| N10 | GPIO in / out, Aux ADC (taper, smoothing), Signal detect, Envelope, Compare, Min / Max | ✅ |
| N11 | Switch / Case and multiplexers build native mixers and GPIO / aux-ADC selectors in Optimised mode | ✅ |
| S1 | Hazard-aware NOP elision in Optimised mode ([OPTIMISER.md](OPTIMISER.md#nop-elision-opt-in)) | ✅ opt-in |
| R1 | Analyze support for native blocks ([RECOVERY.md](../RECOVERY.md#native-blocks)); Monitor needs nothing | ✅ engine |
| C1 | Convert SigmaStudio cells to native blocks | ✖ dropped: SigmaStudio cells stay as they are; native blocks are placed from the toolbox |

## Open

- **Hardware confirmations** ([HARDWARE-TEST-PLAN.md](../HARDWARE-TEST-PLAN.md)): the pipeline-rule
  distances (§9), then NOP elision on whole designs (§9.8, which would make it the default); the
  native blocks' simulator assumptions (§10: the compressor's `db` scale, the Clipper's compare,
  GPIO output level and timing, GPIO input levels, the aux-ADC range).
- **Meter tap** (a 0-instruction readback block) and readback taps on the native inputs: wait for
  [LIVE-READBACK-PLAN.md](LIVE-READBACK-PLAN.md) (meters on a board read the wrong memory).
- **Fractional delay**: the code is ported, but what SigmaStudio's Delay control means isn't
  settled ([NATIVE.md](NATIVE.md#fractional-delay-not-yet)).
- **S2, cross-block folding**: gain / polarity / DC / trim folded into neighbouring blocks (an EQ's
  output gain into its last band, a gain into a mixer's crosspoints).
- **S3**: optional simulator hazard model (stale reads).
- **Recovery**: Analyze of programs compiled with NOP elision (words where NOPs went); the editor
  display of native readings.
- **Block gaps**: Input / Output blocks with folded trim, mute and polarity; a pin-controlled
  clickless gain (`ExtSWGainDB` is still offered as a SigmaStudio cell); compressor side-chain,
  attack smoothing, gain-output pins, N-channel detection modes SigmaStudio lacks, full-range /
  hi-res tables, lookahead.
- **User-assigned coefficient names** (a block named "Woofer trim" exporting `Woofer_trim_gain`)
  instead of the per-class ordinal (`Gain1_gain`) that shifts when a block of the same class is
  added before it.

Checkbox-only (SigmaStudio cells, until native versions exist): obsolete cells, logic, counters,
state machines, interpolators, look-up tables, VCOs, chimes, synthesis, effects, surround,
transforms, dynamic mixers, state variable / tracking filters, external-gain dynamics variants,
loudness and dynamic bass.

## Risks

- Hazard rules: until a board confirms them, generators keep SigmaStudio-style gaps and NOP
  elision stays opt-in.
- Coefficient names and addresses are an API; Compatible mode uses SigmaStudio's names, so an MCU
  must use the `spi_map` of the mode it was built against.
- Folding changes rounding: Optimised only, with stated tolerances (class B).
- Meters on hardware are blocked on [LIVE-READBACK-PLAN.md](LIVE-READBACK-PLAN.md).
