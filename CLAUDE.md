# adau-editor: developer guide

Guide for contributors and coding agents. User documentation lives in [docs/](docs/README.md);
[CONTRIBUTING.md](CONTRIBUTING.md) has the PR checklist.

## What this is

A cross-platform schematic editor and DSP compiler for the Analog Devices ADAU1701 (Sigma100 core):
schematic → DSP program → parameter RAM → self-boot EEPROM, natively in Rust, plus live tuning,
a simulator and SigmaStudio `.dspproj` import. The compiler reimplements
SigmaStudio's ADAU1701 compiler and cell library behaviour, determined by analysing SigmaStudio for
interoperability, and is checked byte-for-byte against SigmaStudio's own output.

When describing how behaviour was established, say "determined by analysing SigmaStudio for
interoperability" or "ported from SigmaStudio's X routine". Naming the SigmaStudio class or routine
whose behaviour is matched is fine; describing how it was extracted is not.

## Repositories

- **This repo** (public): `engine/` (crate `sigma100`), `editor/` (crate `adau-editor`), `docs/`,
  `examples/`, `packaging/`. It contains everything needed to build, including the generated cell
  catalog.
- **`adau-editor-re`** (private, optional): SigmaStudio's own output used as test oracles
  (`testdata/`), the tools that regenerate the catalog and parameter semantics, the oracle harness,
  and research notes. Check it out next to this repo (`../adau-editor-re`) or point `ADAU_RE_DIR`
  at it. Without it, everything builds and the oracle tests are reported as ignored.

```
engine/src/        compiler, assembler, catalog, native blocks, filters, devices, simulator, .dspproj
engine/templates/  generated: SigmaStudio's code for each of the 269 catalog cells (*.ir)
engine/data/       generated: grown-cell code (grown.bin), parameter semantics (JSON),
                   SigmaStudio's per-cell defaults (sigma_defaults.txt)
engine/tests/      integration tests (oracle ratchets, round trips, fuzzing, transports);
                   data/dspproj/ = synthetic .dspproj fixtures for import tests and fuzzing
editor/src/        egui app: canvas, document, panels, devices, simulation
docs/              user docs; docs/internals/ = how it works
```

Generated, never edit by hand: `engine/templates/*.ir`, `engine/src/catalog_{data,names,pins,
repeat,grown}.rs`, `engine/data/grown.bin`, `engine/data/param_semantics.json`,
`engine/data/sigma_defaults.txt`, `docs/internals/PARAM-SEMANTICS.md`. Their generators are in the RE
repo; fix the generator.

## Build, test, lint

```sh
cargo run --release -p adau-editor          # the editor
cargo run --profile fast -p adau-editor     # optimised, much quicker to rebuild
cargo test --workspace --locked             # all tests, offline; no USB or audio device opened
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
```

- Linux needs `libasound2-dev`, `libjack-jackd2-dev` (jack-sys checks for it at build time, though
  libjack is only loaded at run time) + `pkg-config`. Rust 1.95+. rustfmt: `max_width = 110`.
- **Oracles.** `engine/build.rs` and `editor/build.rs` (keep them in sync) look for
  `$ADAU_RE_DIR/testdata`, else `../adau-editor-re/testdata`. When found they set `cfg(oracles)`
  and `ADAU_RE_TESTDATA`; tests read fixtures through `tests/common/re_testdata.rs` /
  `crate::re_testdata`. Oracle tests use `#[re_oracle::test]` (crate `re-oracle/`) in place of
  `#[test]`: still compiled without the RE repo, reported as ignored with the reason. After cloning the RE repo next to an existing build,
  `touch engine/build.rs editor/build.rs` once. `editor/build.rs` also generates the Help ▸ About
  build info (git describe + commit date, `CI_COMMIT_SHA` fallback, target, profile, rustc).
- **Hooks**: `git config core.hooksPath .githooks`. `pre-commit` runs `cargo fmt --check` when
  `.rs` files are staged; `pre-push` runs fmt + clippy when Rust/Cargo files changed, and the full
  test suite with `ADAU_PREPUSH_TESTS=1` when the RE repo is found.
- CI (GitHub Actions) runs fmt, clippy, rustdoc, tests (without the RE repo), `cargo deny` and a
  `THIRD-PARTY-LICENSES.md` freshness check. After a dependency change:
  `cargo about generate --locked --fail -o THIRD-PARTY-LICENSES.md about.hbs`.
- Simulation diagnostics, the live JACK test (`ADAU_TEST_JACK=1`) and the real-time playback test
  (`live_path_plays_what_the_offline_render_does`, flaky on shared CI runners; the pre-push hook
  runs it) are opt-in (`#[ignore]`).
- **Examples**: `examples/*.adauproj` are hand-edited (layout, wire routes) and embedded; File ▸
  Examples opens them. Each has a builder in `editor/src/demos.rs` and the tests check the file
  compiles to exactly what its builder makes, so a design change goes in both.
  `ADAU_WRITE_EXAMPLES=1 cargo test -p adau-editor demos` writes only missing files.

## Validation philosophy

- **Byte-exact against SigmaStudio wherever a reference exists**: program words, `spi_map`,
  parameter RAM, EEPROM images, coefficient math. The ratchets (`engine/tests/oracle_cells.rs`:
  every cell listed in the RE repo's `oracle_byte_exact.txt`; grown, unwired and fan-out oracles;
  `.dspproj` imports; the EEPROM image; reconstruction round trips) must stay green.
- **Never weaken a ratchet** to make a change pass: no removing cells from the list, loosening a
  comparison or adding `#[ignore]`. If an oracle disagrees, the engine is wrong until proven
  otherwise.
- **Functional otherwise**: features with no SigmaStudio reference (optimiser, NOP elision,
  single-precision / 3-way crossovers, multi-band EQ, editor-only cells) are checked in the
  simulator (bit-identical outputs between Compatible and Optimised, designed filter responses),
  by round trips and by structural checks.
- **Native blocks** are checked in the simulator against the SigmaStudio cells they replace: class
  A bit-identical, B within a stated, derived tolerance, C (no SigmaStudio equivalent) functional;
  see [NATIVE.md](docs/internals/NATIVE.md#validation-classes).
- Hardware behaviour not yet confirmed on a board is labelled as such (code comments, docs,
  [docs/HARDWARE-TEST-PLAN.md](docs/HARDWARE-TEST-PLAN.md)). Don't claim a hardware result you
  only saw against a mock.

## Architecture

Full overview with diagrams: [docs/internals/ARCHITECTURE.md](docs/internals/ARCHITECTURE.md).

- **Assembler** (`word.rs`, `asm.rs`): IR line → 40-bit word, linear coefficient/data allocators,
  disassembler. SigmaStudio's compiler is a deterministic two-pass assembler + bump allocator: it
  never reorders or inserts NOPs; interleaving comes from the cell code. See
  [ISA.md](docs/internals/ISA.md), [SCHEDULER.md](docs/internals/SCHEDULER.md).
- **Catalog** (`catalog.rs` + generated files): 269 cell templates, coefficient layouts, names,
  toolbox paths, pin labels, pin identity, repeat ranges and grown-cell code.
- **Compiler** (`compile.rs`): `compile_ic(&Ic)` → `CompiledProgram`. Every cell, including
  generated bodies (crossovers, multi-band EQ, delays, grown cells, aux-ADC / GPIO inputs), goes
  through `cell_template` and the same linking/allocation/assembly path.
- **Optimiser** (`optimise.rs`): `CompilerMode::{Compatible, Optimised}`; Optimised rewrites the
  schematic (fused GPIO selectors, shared crossfades, dead code) before `compile_ic`, then, opt-in,
  removes the NOPs no pipeline rule needs (see *Pipeline hazards* below). See
  [OPTIMISER.md](docs/internals/OPTIMISER.md). The editor defaults to Optimised and never says
  "Compatible": it is **Tools ▸ Compiler ▸ Keep SigmaStudio's parameter addresses**, for boards
  whose microcontroller writes SigmaStudio's addresses, and imported `.dspproj` projects turn it on.
- **Native blocks** (`native/`): `Native.*` cells with their own code generators (`NativeGen`:
  pins, IR body, coefficient values, structure key, settings / controls, and `reference()`, the
  equivalent SigmaStudio cell graph), listed in `native::REGISTRY` with toolbox `PRESETS`. Optimised
  compiles the generators; Compatible lowers every block to its reference (`native::lower`), so a
  Compatible program holds only SigmaStudio's own code. Settings are structural (change the
  program) or tunable (parameter words only, so Live stays a safeload). Coefficient names
  (`{Block}{ord}_{coeff}`) are an API, snapshot-tested. See
  [NATIVE.md](docs/internals/NATIVE.md); open items in
  [NATIVE-PLAN.md](docs/internals/NATIVE-PLAN.md).
- **Design math** (`filter.rs`, `curves.rs`, `params.rs`): crossovers, EQ, compressor curves and
  cell controls, ported from SigmaStudio's math and checked bit-for-bit against its output. See
  [CROSSOVER.md](docs/internals/CROSSOVER.md), [FILTERS.md](docs/internals/FILTERS.md),
  [PARAM-SEMANTICS.md](docs/internals/PARAM-SEMANTICS.md), [REPEATERS.md](docs/internals/REPEATERS.md).
- **SigmaStudio defaults** (`sigma_defaults.rs`, `engine/data/sigma_defaults.txt`): SigmaStudio's
  own parameter RAM for each freshly dropped cell (211 cells, captured by the RE repo's oracle
  harness). Coefficients no formula computes (`ParamRole::Raw`) are seeded from it
  (`Layout::seed_captured`), the compiler falls back to its table blocks, and control defaults come
  from it when a control value reproduces the captured word (`params::default_values`).
  `engine/tests/sigma_defaults.rs` ratchets the computed coefficients that still differ.
- **Images and devices** (`download.rs`, `hardware.rs`, `safeload.rs`, `device.rs`, `usbi.rs`,
  `tcp.rs`, `simdev.rs`): boot and EEPROM images, control registers, the `Device` trait over USBi,
  SigmaTCP and the simulator. See [FLASHING.md](docs/FLASHING.md), [HARDWARE.md](docs/HARDWARE.md).
- **USBi transports** (`usbi.rs`, `cyusb.rs`): the protocol needs only EP0 vendor requests (private
  `Ep0` trait). On Windows CyUSB.sys (SigmaStudio's driver) is tried first, then nusb over WinUSB;
  elsewhere nusb. The `0xB5`/`0xB6` byte is the I2C status (`0x01` = ACK, `3` = nothing answered,
  measured): the shared protocol code turns anything else into `UsbiError::Nack`, on every
  transport. `engine/examples/usbi_probe.rs` prints the raw transfers (nusb only).
- **Simulator** (`sim.rs`): instruction-level interpreter, fast enough for real-time playback. See
  [SIMULATOR.md](docs/internals/SIMULATOR.md).
- **Recovery** (`reconstruct.rs`, `recover.rs`): program → cell graph (Analyze), parameter writes →
  likely nodes (Monitor). See [RECOVERY.md](docs/RECOVERY.md).
- **`.dspproj`** (`dspproj/`): MS-NRBF reader and import (cells, links, junctions, boards,
  settings, registers, SigmaStudio's emission order); `raw.rs` is a lossless record model the
  import fuzzing uses to damage single values. Export to SigmaStudio is not supported.
- **Tools** (`src/bin/`): `dis` disassembles a `program_data.dat`; `retune` rewrites coefficients
  in an EEPROM image by `spi_map` name.

## Compile rules worth knowing

The details and rationale are in [ARCHITECTURE.md](docs/internals/ARCHITECTURE.md#full-ic-compile-rules).

- **40-bit word**, MSB → LSB: `[Data_Address:13][Coeff_Address:11][Reg_Destination:3][Mux:4]
  [DataOffEn][CoeffOffEn][Subtract][SkipOnCond][SwapOnCond][UpdateCond][Condition_Select:3]`.
  Named coefficient N is stored as 512 + N; every real instruction has `Condition_Select` = 1.
  `xreg = coeff[..]` (reg_dest 5) indexes data RAM; `yreg = data[..]` (reg_dest 6) indexes
  coefficients.
- **Concatenation**: cells are emitted in emission order, each cell's code verbatim, with no
  inter-cell NOPs. At most 1016 instructions, 2048 data words, 1024 parameter words.
- **Pipeline hazards** (`hazard.rs`, SigmaStudio's `PipeLineViolations`): the whole program,
  across cell boundaries, must keep the minimal distances (e.g. a MAC then data writes in both of
  the next two words; `xreg`/`yreg` load then an offset access next word). `compile_ic` refuses a
  violating program, as SigmaStudio does; generated code must place or fill its own NOPs. The
  distances are SigmaStudio's, not yet confirmed on a board, so removing the NOPs no rule needs
  (`hazard::redundant_nops`, `optimise::Options::elide_nops`) is opt-in, Optimised mode only.
- **IC input**: per enabled serial channel, `nop` then `data[a] = ser_port` (wired → the net's
  address, unwired → a fresh slot). **IC output**: `accum0 = 0 + coeff[2_POW_P0]*data[src];
  digout[M] = accum0`, DAC0..3 → M 8..11, DIG0..7 → 0..7.
- **Net ownership** (`compile::net_owners` = SigmaStudio's `RemoveDuplicates_Opt`): all
  declarations of a net compete in emission order. A shift-register block beats a plain
  declaration; the longer block wins (tie: first) and the loser aliases it aligned at the net end
  (zm1 → zm1), so fanned-out delay-line inputs share one delay line; among plain declarations the
  first wins. The owner allocates; others link to it, forward if needed.
- **Pin identity**: each `_in` / `_out` operand belongs to a specific pin, in any order;
  `catalog_pins.rs` restores which. An output written but never declared is allocated after the
  cell's declared data.
- **Pin numbering** (`PinRef.pin`, 1-based) = SigmaStudio's `_P{n}`: non-repeaters inputs then
  outputs; repeaters static side first, then per unit (AdderAlg(2): out P1, in P2/P3).
- **Emission order**: `.dspproj` import ports SigmaStudio's link pass; native projects use a stable
  topological sort of document order (`App::emission_order`), so any document already in flow
  order compiles in its own order. Feedback wires are reported.
- **An open input is not silence**: data RAM is circular, so a never-written slot reads a
  neighbour's old samples. The engine compiles unconnected inputs as SigmaStudio does; the editor
  feeds every open input from one `DCInpAlg` 0 emitted first.

## Editor architecture

- **Document**: one global node list (stable ids, class, `params` = exactly
  `compile::coeff_names`, `controls`, repeat, designs, curves) plus wires by node id; hardware
  registers are part of the document, so they're undoable. Derived state (pins, widths) is
  recomputed on load. `build_ic` turns the document into a `schematic::Ic`.
- **Project format** (`editor/src/project.rs`): MessagePack with named fields. v1 is frozen: new
  fields are additive with `#[serde(default)]`; a breaking change bumps `FORMAT_VERSION` and ships
  a converter with a test. Saves are atomic.
- **Groups and Switch / Case** (`group.rs`, `switch.rs`, `selector.rs`): containers are nodes with
  children (`parent`, `case`) and port nodes. `flat_wires()` traces every wire to its real driver,
  so grouping never changes the program; a Switch compiles all cases plus one mux per output (in
  Optimised mode one native mixer, `switch_native.rs`), and the active case is a parameter word.
  Selector sources (panel, pin, GPIO, pot) are hidden cells generated before the block;
  `cell_owners()` maps engine cells back to nodes.
- **Cell families** (`families.rs`): variant-heavy cells are one toolbox entry with selectors;
  `App::swap_class` swaps in place keeping controls, designs and wires. Cells that compile to the
  same program as another, and level detectors whose level only feeds SigmaStudio's own display,
  are hidden like legacy cells (with a note naming the alternative) but still load and import.
- **Native blocks** (`native.rs`, `native_mixer.rs`, `native_crossover.rs`): `Node.native` holds
  the settings; the panel is generic (the block's settings and controls) plus the mixer matrix and
  the EQ / crossover / compressor / delay editors. A block from a newer build loads as a placeholder
  that keeps its settings verbatim. SigmaStudio cells a native block fully replaces are hidden
  unless **Show SigmaStudio cells** is ticked; imported projects keep their cells.
- **Devices**: all access (download, EEPROM, Live, meters, Monitor) goes through one
  `Arc<Mutex<Option<Box<dyn Device>>>>`, opened lazily; transfers run on worker threads and report
  progress / accept cancel.
- **Windows USBi driver** (`usb_driver.rs`): Device ▸ USBi Driver binds WinUSB (inbox
  `winusb.inf` as a class driver) or SigmaStudio's driver from the driver store, through SetupAPI
  in an elevated relaunch (`--usbi-driver winusb|vendor|status`). Only needed without SigmaStudio's
  driver; with it the editor uses CyUSB.sys directly. `open_hint` picks the error hint from what's
  bound and installed.
- **File dialogs** (`file_dialog.rs`): rfd dialogs block, so they run on a worker thread and the
  window polls the answer (`App::ask_path` / `poll_file_dialog`; the Simulation window has its own
  slot). Never call rfd on the UI thread: GNOME flags a window that stops answering as not
  responding.
- **Help ▸ About** (`build_info.rs`): build, OS and display rows plus connection, USBi backend and
  Windows driver; **Copy** puts them on the clipboard for bug reports.
- **Pop-out windows** (`popout.rs`): node properties, Hardware configuration, Analyze and the
  Param-RAM monitor are deferred viewports, like the Simulation window. An immediate viewport is
  drawn inside the main window's pass, and Wayland withholds frame callbacks from a hidden main
  window (minimised, other workspace, covered), so eframe then runs only `logic` and immediate
  pop-outs freeze. The eframe app is a thin `Shell` over `Arc<Mutex<App>>` (`SharedApp`) that each
  pop-out callback locks; eframe runs every pass on the UI thread, one at a time, so the lock never
  contends, and `App` must stay `Send` (tested; cpal streams live in a thread-local, `KeptAudio`).
  A main-window pass registers the open pop-outs and repaints them; a pop-out edit repaints the
  main window and the other pop-outs. While no ui pass runs, `App::logic` does the main window's
  ticks (Live, meters, Monitor, undo) itself (`hidden_tick`). Closing a pop-out while the main
  window is hidden takes effect when it is shown again (egui drops a viewport only in its parent's
  pass).
- **Simulation** (`editor/src/simulation/`): a `dsp-simulation` thread runs 256-frame blocks;
  audio callbacks (cpal, JACK/PipeWire) only move whole frames through lock-free `rtrb` rings. The
  window is a deferred viewport driven by a command queue drained in `App::logic` (Wayland runs
  only the logic pass for a hidden root).

## Conventions

- **Style**: rustfmt (`max_width = 110`), clippy clean with `-D warnings`, rustdoc clean.
- **Comments** explain *why* and cite the SigmaStudio behaviour being matched (class/routine name),
  not the history of the change. Doc comments on public items; no commented-out code.
- **Tests** live next to the code (`#[cfg(test)]`) or in `engine/tests/`. A compiler change comes
  with an oracle (RE repo `testdata/`) or a functional test that says how it was validated. Tests
  never touch real USB or audio devices; use the mock transports and `SimBoard`.
- **Docs**: user-facing behaviour in `docs/`, internals in `docs/internals/`; update the relevant
  page with the code. User-visible changes get a line in `CHANGELOG.md` under *Unreleased*.
- **Commits**: one logical change each, imperative subject line (`Area: what changed`), body
  explaining why; keep the tree building and tests passing at every commit.
- Keep private material out of this repo: SigmaStudio binaries or their extracted contents,
  SigmaStudio projects you don't own, local paths, personal hardware details.

## Known gaps

- Single IC per project.
- **No Meters in the UI**: they read parameter RAM at a data-RAM address, but data RAM isn't
  control-port readable; only the simulator (which serves data RAM) shows right values. The
  plumbing (`meters_tick`, readback points) stays, tested in the simulator, with no toggle until
  the data-capture registers fix lands ([LIVE-READBACK-PLAN.md](docs/internals/LIVE-READBACK-PLAN.md)).
- Not yet confirmed on hardware: safeload live tuning, writing our EEPROM image, program
  read-back, the TCP bridge, USB transfers on Windows (the CyUSB backend is built for
  `x86_64-pc-windows-gnu` and unit-tested, not yet run on real Windows; the Device ▸ USBi Driver
  switch is tested on real Windows), the I2C status when a
  board is attached but NACKs (only the board-less `3` is measured).
- `.dspproj` import doesn't keep SigmaStudio's saved instance names; `GPIOInput` has no import
  mapping; for a few (generated) projects SigmaStudio compiles in a slightly different order than
  our link-pass port predicts.
- No SigmaStudio reference programs for single-precision / 3-way crossovers or the multi-band EQ;
  native blocks SigmaStudio has no cell for (4+ way and phase-aligned crossovers, hysteresis
  compare, aux-ADC taper, GPIO output) are validated functionally only.
- Analyze lists the code around removed NOPs (NOP elision) as unexplained, except crossovers.
- ~30 cells have partial settings panels (raw coefficients under "Advanced").
