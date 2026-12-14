# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/) (pre-releases as `0.1.0-alpha.N`).

The release workflow uses the section whose heading matches the tag (`## [0.1.0-alpha.1]` for
`v0.1.0-alpha.1`) as the GitHub release notes.

## [Unreleased]

## [0.1.0-alpha.1]

First public alpha.

### Added

- **Schematic editor** (egui) with SigmaStudio's cell library (original names, toolbox tree, pin
  labels), curated to the cells that work on the ADAU1701; variant-heavy cells folded into one
  toolbox entry with selectors; undo/redo, clipboard, favorites, search; wires with multi-corner
  routes.
- **Native blocks**: the editor's own gain (volume, mute, polarity), parametric EQ, first-order
  filters, crossover (2 to 6 ways, optionally phase-aligned), mixer / router (replacing mixers,
  crossfades, muxes and demuxes, with a matrix editor), delay (0 samples is a true pass-through
  in Optimised mode), compressor / limiter / gate with a curve editor, signal generators, and
  control and I/O blocks. Any channel count in one block; each is checked in the simulator against
  the SigmaStudio cells it replaces. In Compatible mode they compile to those cells.
- **Settings panels for every cell** using SigmaStudio's controls, units, ranges and formulas, with
  the raw coefficients under "Advanced".
- **Filter design** with live response plots (magnitude, optional phase, crossover sum):
  crossovers (Linkwitz-Riley, Butterworth, Bessel; single or double precision; 1 to 8 channels
  sharing one design) and parametric EQ, both bit-identical to SigmaStudio; first-order filters;
  standard and free-form compressor/limiter curves.
- **Growable cells** (adders, mixers, splitters, multi-channel gain/mute, delays) at every unit
  count SigmaStudio supports.
- **Sub-diagrams and Switch / Case** containers, selected from the panel, a pin, GPIO pins or a
  potentiometer. Their inputs and outputs are added, removed, named and reordered from the block's
  Properties.
- **Compiler**: schematic → 1024-word program + parameter RAM + `spi_map`, byte-exact with
  SigmaStudio on all 246 single-cell oracles and the reference projects; SigmaStudio-compatible
  `.dat` exports and a self-boot EEPROM image. Programs are checked against SigmaStudio's pipeline
  rules. An **Optimised** mode builds smaller programs (native blocks, shared crossfades, dead-code
  removal, optionally fewer NOPs), checked sound-identical in the simulator.
- **Hardware** over an ADI USBi or clone, or SigmaStudio's TCP/IP protocol: live download, live
  tuning through safeload, EEPROM writing, hardware register setup. **Device ▸ Connection** sets the
  EEPROM's size, page size and address width to match the chip on the board.
- **Hardware configuration is per project**; File ▸ New and the examples start from your default,
  set with **Set as default** / **Reset to default** in the Hardware panel.
- **USBi on Windows**: SigmaStudio's own USBi driver is used directly (SigmaStudio keeps working);
  without it, **Device ▸ USBi Driver** binds Windows' WinUSB driver (and switches back). The driver
  switch is tested on real Windows.
- A board that doesn't answer on I2C is reported at once ("no I2C device answered at 0x34")
  instead of a timeout, from the USBi's own I2C status.
- **Help ▸ About** lists the build, OS and USBi state (backend and Windows driver), with a Copy
  button for bug reports.
- **Simulation mode**: run the compiled program offline on test signals or audio files, with scope,
  spectrum, WAV render, and PipeWire / JACK ports on Linux. **Meters** show live readback values
  (levels, limiter state, the playing case of a switch) in Simulation.
- **Recovery tools**: *Analyze* (disassemble a board's program back into a cell graph, native
  blocks included) and *Monitor* (reconstruct a schematic from a board's own parameter writes).
- **SigmaStudio `.dspproj` import** (ADAU1701), including T-junctions, hierarchical boards, cell
  settings, crossovers/EQ and hardware registers.
- **Self-boot EEPROM image in SigmaStudio's own layout**, byte-identical to the image SigmaStudio
  wrote for a reference project (trimmed program, page-aligned interface registers, end message).
  EEPROM writes check the image against the EEPROM's capacity, read the whole image back to verify
  it, show progress and can be cancelled; an armed Write button disarms after a timeout, and closing
  the window mid-transfer asks first. TCP transfers resynchronise after an error.
- **File ▸ Examples** with built-in designs (2-way active crossover, 2.1 system with a subwoofer
  pot, tone control + volume pot, test signal generator, GPIO switch and source select).
- Cells and outputs can be named; delays are set in ms, metres or samples.
- Native `.adauproj` project files (format v1, frozen: later changes are additive), recent files,
  Linux desktop integration and a udev rule (`packaging/linux/70-adau-usbi.rules`) for using the
  USBi without root.
- Linux (x86-64) and Windows release builds from GitHub Actions; CI runs rustfmt, clippy, rustdoc,
  the tests and a licence check, and versioned hooks (`.githooks/`) run the same lint gate locally.
- `THIRD-PARTY-LICENSES.md` (generated with cargo-about) ships with the release archives.
- A [hardware test plan](docs/HARDWARE-TEST-PLAN.md) for everything not yet confirmed on a board.

### Experimental

Implemented and tested against mocks and the simulator, not yet confirmed on real hardware: live
tuning through safeload, program read-back, writing the EEPROM with our image, the TCP
bridge, and USB transfers on Windows (the USBi driver switch itself is tested on real Windows;
the SigmaStudio-driver (CyUSB) path is not). Meters are off with a real board for now (a board's
data RAM isn't readable from the control port); they work in Simulation.

### Hardened

- `.dspproj` import validates counts and sizes, bounds the BinaryFormatter walk by the input size,
  and is fuzzed.
- The compiler reports data RAM and parameter RAM overflow instead of wrapping.
- Compressor curve generation terminates on non-finite breakpoints.
- Project and export files are written atomically, so a crash mid-save can't truncate a project.
- The unsaved-changes marker no longer re-encodes the document every frame.
- Windows release builds don't open a console window; start-up retries without multisampling when
  no matching OpenGL configuration exists.

[Unreleased]: https://github.com/maximeborges/adau-editor/compare/v0.1.0-alpha.1...HEAD
[0.1.0-alpha.1]: https://github.com/maximeborges/adau-editor/releases/tag/v0.1.0-alpha.1
