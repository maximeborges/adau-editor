# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/) (pre-releases as `0.1.0-alpha.N`).

The release workflow uses the section whose heading matches the tag (`## [0.1.0-alpha.1]` for
`v0.1.0-alpha.1`) as the GitHub release notes.

## [Unreleased]

### Added

- **Device ▸ Connection** sets the self-boot EEPROM's **Page size** and **Address** width next to its
  size, so they can match the chip on the board (from its datasheet). Choosing a size fills in the
  usual values for it.
- A sub-diagram's or Switch / Case's Properties add (**+ Add input** / **+ Add output**) and remove
  (**×**) its pins without opening the block; on a switch, in every case.

### Changed

- **Hardware configuration is per project.** Opening or importing a project and undo no longer
  overwrite your default hardware configuration; File ▸ New and the examples start from it. The
  Hardware panel gets **Set as default** / **Reset to default** and shows when the project differs.
  Upgrading: your saved default is whatever project you last opened with an earlier version; open
  the configuration you want and press **Set as default** to fix it.

### Fixed

- **Meters** are turned off when connected to a real board, where they showed wrong values (the
  ADAU1701's data RAM isn't readable from the control port). They keep working in Simulation.
- **Write EEPROM** on a 2 KB (24C16) or 4 KB (24C32) EEPROM wrote with the 8 KB chip's address
  width and page size, corrupting the image. The EEPROM size setting now also sets both.
- **Close when finished** no longer closes the window when the transfer fails; the error (and the
  incomplete-EEPROM warning) stays on screen.
- Cancelling a **Download** no longer always says the DSP is stopped: it says when nothing was
  written yet, or when the core keeps running because the hardware registers are left out of the
  download.
- A **Delay** set to 0 samples is now a true pass-through with the Optimised compiler, at any
  reserved length, so it can be swept to 0 live as a parameter-only change. SigmaStudio's own delay
  (Compatible mode, SigmaStudio export) plays stale data at 0; the editor now says so on the block,
  next to the field and in the export notes.

## [0.1.0-alpha.1]

First public alpha.

### Added

- **Schematic editor** (egui) with SigmaStudio's cell library (original names, toolbox tree, pin
  labels), curated to the cells that work on the ADAU1701; variant-heavy cells folded into one
  toolbox entry with selectors; undo/redo, clipboard, favorites, search.
- **Settings panels for every cell** using SigmaStudio's controls, units, ranges and formulas, with
  the raw coefficients under "Advanced".
- **Filter design** with live response plots: 2/3-way crossovers (Linkwitz-Riley, Butterworth,
  Bessel; single or double precision) and parametric EQ, both bit-identical to SigmaStudio;
  first-order filters; standard and free-form compressor/limiter curves.
- **Growable cells** (adders, mixers, splitters, multi-channel gain/mute, delays) at every unit
  count SigmaStudio supports.
- **Sub-diagrams and Switch / Case** containers, selected from the panel, a pin, GPIO pins or a
  potentiometer.
- **Compiler**: schematic → 1024-word program + parameter RAM + `spi_map`, byte-exact with
  SigmaStudio on all 246 single-cell oracles and the reference projects; SigmaStudio-compatible
  `.dat` exports and a self-boot EEPROM image. Optional optimising mode (smaller programs, checked
  sound-identical in the simulator).
- **Hardware** over an ADI USBi or clone, or SigmaStudio's TCP/IP protocol: live download, live
  tuning through safeload, EEPROM writing, hardware register setup. Live meters work in
  Simulation only for now (on a board the ADAU1701's data RAM isn't readable).
- **USBi on Windows**: SigmaStudio's own USBi driver is used directly (SigmaStudio keeps working);
  without it, **Device ▸ USBi Driver** binds Windows' WinUSB driver (and switches back). The driver
  switch is tested on real Windows.
- A board that doesn't answer on I2C is reported at once ("no I2C device answered at 0x34")
  instead of a timeout, from the USBi's own I2C status.
- **Help ▸ About** lists the build, OS and USBi state (backend and Windows driver), with a Copy
  button for bug reports.
- **Simulation mode**: run the compiled program offline on test signals or audio files, with scope,
  spectrum, WAV render, and PipeWire / JACK ports on Linux.
- **Recovery tools**: *Analyze* (disassemble a board's program back into a cell graph) and
  *Monitor* (reconstruct a schematic from a board's own parameter writes).
- **SigmaStudio `.dspproj` import and export** (ADAU1701), including T-junctions, hierarchical
  boards, cell settings, crossovers/EQ and hardware registers.
- **Self-boot EEPROM image in SigmaStudio's own layout**, byte-identical to the image SigmaStudio
  wrote for a reference project (trimmed program, page-aligned interface registers, end message).
  EEPROM writes check the image against the EEPROM's capacity, read the whole image back to verify
  it, show progress and can be cancelled; an armed Write button disarms after a timeout, and closing the
  window mid-transfer asks first. TCP transfers resynchronise after an error.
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
the SigmaStudio-driver (CyUSB) path is not). Meters are known not to work on a board yet (they read parameter RAM at
data-RAM addresses); they work in Simulation.

### Hardened

- `.dspproj` import validates counts and sizes, bounds the BinaryFormatter walk by the input size,
  and is fuzzed (corpus from our own exporter).
- The compiler reports data RAM and parameter RAM overflow instead of wrapping.
- Compressor curve generation terminates on non-finite breakpoints.
- Project and export files are written atomically, so a crash mid-save can't truncate a project.
- The unsaved-changes marker no longer re-encodes the document every frame.
- Windows release builds don't open a console window; start-up retries without multisampling when
  no matching OpenGL configuration exists.

[Unreleased]: https://github.com/maximeborges/adau-editor/compare/v0.1.0-alpha.1...HEAD
[0.1.0-alpha.1]: https://github.com/maximeborges/adau-editor/releases/tag/v0.1.0-alpha.1
