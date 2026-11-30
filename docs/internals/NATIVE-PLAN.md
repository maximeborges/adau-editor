# Native blocks: plan

Working plan for replacing SigmaStudio's cells in the default toolbox with **native blocks**: blocks
with their own code generators, free to be more efficient than SigmaStudio's cell code. SigmaStudio
`.dspproj` **export is dropped**; **import stays 1:1** (Compatible mode byte-exact, oracle
ratchets untouched). SigmaStudio's cells stay available behind a toolbox checkbox, and imported
projects keep showing them.

Status markers: ✅ done · 🚧 in progress · ⏳ not started.

## Principles

- **One generator per block**, emitting IR with named pins (`I{k}_in` / `O{k}_out`) that goes
  through `compile::parse_named` and the normal link / allocate / assemble path, like the crossover,
  multi-band EQ, delay and optimiser bodies already do.
- **Multi-channel by design**: one block, N channels, coefficients declared once and shared.
- **Structure vs tunables**: anything that changes the program is a structural setting; everything
  else only changes parameter words, so Live tuning keeps using safeload (`same_layout` /
  `param_diff`). A test per block enforces it.
- **Coefficient names are an API** (`spi_map`, `retune`, MCU code): fixed scheme, snapshot-tested.
- **Validation** (CLAUDE.md philosophy): every block is compared in the simulator with the matching
  SigmaStudio cell graph:
  - **A**: bit-identical;
  - **B**: within a stated, derived tolerance where the math intentionally differs (folded gains:
    ≤ 1 LSB per removed rounding);
  - **C**: no SigmaStudio equivalent, functional checks (curves, time constants, responses).
  Every block is also pipeline-hazard clean, round-trips through the project file, and has a cost
  ratchet (instructions / data / parameter words ≤ the SigmaStudio equivalent).
- **NOPs**: SigmaStudio's compiler never inserts NOPs and only reports pipeline violations. Our
  checker encodes those rules (H1), so NOP-free generators are checked before hardware. The minimal
  distances still need confirming on a board (docs/HARDWARE-TEST-PLAN.md).

## Architecture (summary)

- **Engine**: `engine/src/native/` with a registry and one file per block. `CellInstance.native:
  Option<NativeBlock>` (typed settings, `channels`, serde defaults). A `NativeGen` trait: pins,
  body + layout, coefficient values in declaration order, structure key, controls, readback taps,
  and `reference()`, the equivalent SigmaStudio cell graph used for validation (and for lowering in
  Compatible mode). Hooks: `compile::cell_template`, the coefficient-value source in `compile_ic`,
  `readback_out_pins`, `support::add_cell`.
- **Editor**: `Kind::Cell("Native.X")` plus `Node.native` / `NodeDoc.native` (additive, serde
  default); a generic controls panel driven by the block's controls, reusing the existing EQ,
  crossover and curve editors; a native toolbox tree, with "Show SigmaStudio cells" replacing
  "Show legacy & unsupported". (A **Convert to native** command was planned, C1, and dropped.)
  The toolbox migrates gradually: each block names the SigmaStudio classes it fully replaces
  (`NativeInfo::replaces`), and only those are hidden by default.
- **Later idea**: user-assigned coefficient names (a block named "Woofer trim" exporting
  `Woofer_trim_gain`), instead of the per-class ordinal (`Gain1_gain`) that shifts when a block of
  the same class is added before it.
- **Compiler modes**: Compatible lowers native blocks to their SigmaStudio reference (exact,
  hardware-proven code); Optimised uses the generators, then the existing rewrites (which keep
  applying to SigmaStudio cells).
- **Recovery**: native shapes for Analyze, probed at representative structure keys.

## Block inventory (target)

| Group | Blocks |
|---|---|
| I/O | Input, Output (trim / mute / polarity folded), Aux ADC / pot (taper), GPIO in, GPIO out, Meter tap (0 instructions) |
| Gain | Gain (N-ch, linked or per channel, optionally clickless; mute and polarity folded into the gain words: one block for SigmaStudio's gain, volume, mute and invert cells), Clipper |
| Mixing | Mixer / router (M×K groups of N channels; per output mix, select, crossfade or route) |
| Filters | Parametric EQ (N-ch, SP/DP, shared coefficients), Filter, First-order, DC blocker, Tone, Crossover (✅ 2 to 6 ways, multi-channel, shared coefficients) |
| Delay | Delay (write-first, per-channel), Fractional delay |
| Dynamics | Compressor / limiter (linked N-ch detector, shared curve), Gate / expander, Peak limiter |
| Sources | DC, Sine (+ phase outputs), Square / triangle / saw, Noise (white / pink), Sweep |
| Control | Signal detect, Envelope / level detector, Compare / threshold, Min / Max / Abs |

Checkbox-only (SigmaStudio cells): obsolete cells, logic, counters, state machines, interpolators,
look-up tables, VCOs, chimes, synthesis, effects, surround, transforms, dynamic mixers, state
variable / tracking filters, external-gain dynamics variants, loudness and dynamic bass (until
native versions exist).

## Milestones

| # | Milestone | Depends on | Status |
|---|---|---|---|
| M0 | Multi-corner wires; multi-channel crossover; export removal | – | ✅ |
| H1 | Pipeline-hazard checker (`engine/src/hazard.rs`), corpus ratchet, NOP-mutation snapshot, `dis` annotations | – | ✅ |
| N1 | Engine framework (`native/`, `NativeGen`, hooks, `reference()` lowering) + first block: Gain ([NATIVE.md](NATIVE.md)) | M0 | ✅ |
| N2 | Editor framework (node / project fields, generic panel, native toolbox + checkbox, `build_ic`) ([NATIVE.md](NATIVE.md#editor-side-editorsrcnativers)) | N1 | ✅ |
| N3 | Gain family: Gain with Volume, Mute and Polarity merged in as options ([NATIVE.md](NATIVE.md#gain-nativegain-nativegainrs)), DC, Clipper ([NATIVE.md](NATIVE.md#gain-family-n3)), Output trim | N2 | engine ✅ · editor ✅ (Output trim ⏳) |
| N4 | EQ family: Parametric EQ, Filter, First-order, DC blocker, Tone (`Native.EQ` + presets, `Native.FirstOrder`) | N2 | engine ✅ / editor ✅ (band editor, first-order plot) |
| N5 | Crossover as a native block (`Native.Crossover`: explicit `channels`, polarity folding, no input taps; one block for 2 to 6 ways, 4+ ways class C; filed under Filters & EQ; [NATIVE.md](NATIVE.md#crossover-nativecrossover-nativecrossoverrs)) | N2 | engine ✅ / editor ✅ (N-way designer) · ⏳ phase-aligned (flat-sum) topology past 2 ways |
| N6 | Mixer / router: one `Native.Mixer` (channel groups; per output Mix, Select, Crossfade or Route) replacing the separate Mixer, Crossfade, Mux and Demux blocks, which load as mixers ([NATIVE.md](NATIVE.md#mixer--router-nativemixer-nativemixerrs)) | N2 | engine ✅ / editor ✅ (matrix view) |
| N7 | Delay ([NATIVE.md](NATIVE.md#delay-nativedelay-nativedelayrs)), Fractional delay | N2 | Delay: engine ✅ / editor ✅ (ms / m / samples, as the SigmaStudio delay panel) · Fractional delay ⏳ (control semantics unconfirmed) |
| N8 | Sources: Sine (+ phase outputs), Oscillator (square / triangle / saw / pulse), Noise (white / pink, N ch), Sweep ([NATIVE.md](NATIVE.md#sources-n8)) | N2 | engine ✅ / editor ✅ (generic panel) |
| N9 | Dynamics: `Native.Compressor` (RMS / peak, linked N-ch, gate via the curve; [NATIVE.md](NATIVE.md#compressor-limiter-noise-gate-nativecompressor-nativecompressorrs)); next: side-chain, attack, other N-ch detection | N2 | engine step 1 ✅ / editor ✅ (the SigmaStudio compressor cells' curve editor) |
| N10 | GPIO in/out, Aux ADC, Meter tap, Signal detect, Envelope, Compare, Min/Max ([NATIVE.md](NATIVE.md#control-and-io-blocks-n10)) | N2 | engine ✅ (Meter tap ⏳, waits for [LIVE-READBACK-PLAN.md](LIVE-READBACK-PLAN.md); GPIO out hardware-unverified) / editor ✅ (generic panel) |
| N11 | Switch / Case and selectors emit native mixer (Select output) / GPIO code, driving the mixer's control pins ([NATIVE.md](NATIVE.md#switch--case-and-multiplexers-n11)) | N6, N10 | ✅ (Optimised mode; GPIO case maps and pot zones as `GpioIn` / `AuxAdc` settings; clickless panel muxes keep their Mux Switch cell) |
| S1 | Hazard-aware NOP elision in Optimised mode, opt-in until hardware tests pass ([OPTIMISER.md](OPTIMISER.md#nop-elision-opt-in)) | H1 | ✅ (default on after HARDWARE-TEST-PLAN §9.8) |
| S2 | Cross-block folding (gain / polarity / DC / trim into neighbours) | N3, N4, N6 | ⏳ |
| S3 | Optional simulator hazard model (stale reads) | H1 | ⏳ |
| R1 | Analyze / Monitor support for native blocks ([RECOVERY.md](../RECOVERY.md#native-blocks)) | N3–N10 | engine ✅ (Monitor needs nothing; editor display of native readings ⏳) |
| C1 | Convert to native | N3–N7 | dropped (user decision: SigmaStudio cells stay as they are; native blocks are placed from the toolbox) |

## Risks

- Hazard rules: until a board confirms them, generators keep SigmaStudio-style gaps by default.
- Coefficient naming and addresses become an API: frozen in N1 (`{Block}{ord}_{coeff}`, see
  [NATIVE.md](NATIVE.md#coefficient-names-spi_map)).
- Folding changes rounding: Optimised only, with stated tolerances.
- SigmaStudio crossover cells keep their channel count in `repeat`; `Native.Crossover` has an
  explicit `channels`. Existing projects are not converted (C1 was dropped);
  `native::Crossover::from_design` maps a design if needed.
- Meters on hardware are blocked on [LIVE-READBACK-PLAN.md](LIVE-READBACK-PLAN.md).
