# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/).

The release workflow uses the section whose heading matches the tag (`## [0.1.0]` for `v0.1.0`) as
the GitHub release notes.

## [Unreleased]

## [0.1.0] - 2026-12-14

First public release.

### Added

- **Schematic editor** (egui): SigmaStudio's cell library (original names, toolbox tree, pin
  labels) curated to ADAU1701 cells, variant-heavy cells as one entry with selectors, undo/redo,
  clipboard, favorites, search, multi-corner wire routes
- **Native blocks**: gain (volume, mute, polarity), parametric EQ, first-order filters, crossover
  (2 to 6 ways, optionally phase-aligned), mixer / router with matrix editor (replaces mixers,
  crossfades, muxes, demuxes), delay (0 samples a true pass-through),
  compressor / limiter / gate with curve editor, signal generators, control and I/O blocks
- Native blocks: any channel count, simulator-checked against the SigmaStudio cells they replace,
  compiled to those cells when keeping SigmaStudio's parameter addresses
- **Settings panels for every cell**: SigmaStudio's controls, units, ranges and formulas; raw
  coefficients under "Advanced"
- **Filter design** with live plots (magnitude, optional phase, crossover sum): crossovers
  (Linkwitz-Riley, Butterworth, Bessel; single or double precision; 1 to 8 channels per design)
  and parametric EQ bit-identical to SigmaStudio, first-order filters, standard and free-form
  compressor/limiter curves
- **Growable cells** (adders, mixers, splitters, multi-channel gain/mute, delays) at every unit
  count SigmaStudio supports
- **Sub-diagrams and Switch / Case**: selected from the panel, a pin, GPIO pins or a pot; ports
  added, removed, named and reordered from Properties
- **Compiler**: 1024-word program, parameter RAM, `spi_map`; byte-exact with SigmaStudio on all
  246 single-cell oracles and the reference projects; `.dat` exports; checked against
  SigmaStudio's pipeline rules
- **Small programs by default**: native blocks, shared crossfades, dead-code removal, optional NOP
  removal; sound-identical in the simulator to SigmaStudio's program
- **Keep SigmaStudio's parameter addresses** (Tools ▸ Compiler): exactly SigmaStudio's program, for
  boards tuned by a microcontroller; on for imported `.dspproj` projects
- **Hardware** over an ADI USBi or clone, or SigmaStudio's TCP/IP protocol: live download, live
  tuning (safeload), EEPROM writing, register setup
- **Device ▸ Connection**: EEPROM size, page size and address width
- **Per-project hardware configuration**: File ▸ New and examples start from your default
  (**Set as default** / **Reset to default** in the Hardware panel)
- **USBi on Windows**: SigmaStudio's driver used directly (SigmaStudio keeps working); otherwise
  **Device ▸ USBi Driver** binds WinUSB and back (driver switch tested on real Windows)
- **I2C status**: a board that doesn't answer reported at once ("no I2C device answered at
  0x34"), not as a timeout
- **Help ▸ About**: build, OS, USBi backend and Windows driver, with **Copy** for bug reports
- **Simulation mode**: test signals or audio files, scope, spectrum, WAV render, PipeWire / JACK
  ports on Linux
- **Recovery tools**: *Analyze* (a board's program back to a cell graph, native blocks included),
  *Monitor* (a schematic from a board's own parameter writes)
- **`.dspproj` import** (ADAU1701): T-junctions, hierarchical boards, cell settings,
  crossovers/EQ, hardware registers
- **Self-boot EEPROM image** in SigmaStudio's layout (trimmed program, page-aligned interface
  registers, end message), byte-identical to SigmaStudio's for a reference project
- **EEPROM writes**: capacity check, full read-back verify, progress, cancel; armed Write button
  disarms after a timeout; closing mid-transfer asks first
- TCP transfers resynchronise after an error
- **File ▸ Examples**: 2-way active crossover, 3-way active speaker (native blocks only), 2.1 with
  subwoofer pot, tone control + volume pot, test signal generator, GPIO switch and source select
- Named cells and outputs; delays in ms, metres or samples
- **`.adauproj` project files** (format v1, frozen, later changes additive), recent files
- Linux desktop integration; udev rule (`packaging/linux/70-adau-usbi.rules`) for the USBi
  without root
- **Release builds**: Linux (x86-64), Windows (x86-64), macOS (Apple Silicon, unsigned, untested)
- CI: rustfmt, clippy, rustdoc, tests, licence check; same lint gate locally via `.githooks/`
- `THIRD-PARTY-LICENSES.md` (cargo-about) in the release archives
- [Hardware test plan](docs/HARDWARE-TEST-PLAN.md) for everything not yet confirmed on a board

### Experimental

Tested against mocks and the simulator, not yet confirmed on real hardware:

- Live tuning through safeload
- Program read-back
- Writing the EEPROM with our image
- TCP bridge
- USB transfers on Windows (the driver switch is tested on real Windows, the CyUSB path is not)

### Hardened

- `.dspproj` import: count and size validation, BinaryFormatter walk bounded by input size, fuzzed
- Data RAM and parameter RAM overflow reported, not wrapped
- Compressor curve generation terminates on non-finite breakpoints
- Atomic project and export writes (no truncated project after a crash)
- Unsaved-changes marker no longer re-encodes the document every frame
- Windows: no console window; start-up retries without multisampling when no matching OpenGL
  configuration exists

[Unreleased]: https://github.com/maximeborges/adau-editor/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/maximeborges/adau-editor/releases/tag/v0.1.0
