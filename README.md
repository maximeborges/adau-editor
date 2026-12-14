# adau-editor

A cross-platform schematic editor and DSP compiler for the Analog Devices **ADAU1701** (Sigma100
core), written in Rust. Draw a signal chain, compile it, tune it live and flash a self-boot EEPROM.
No Windows, Wine or .NET needed.

It reimplements SigmaStudio's ADAU1701 compiler and cell library, determined by analysing
SigmaStudio for interoperability, checks its output **byte-for-byte** against SigmaStudio's own
([Validation](#validation)) and opens SigmaStudio `.dspproj` projects.

> **Early release.** Several hardware features are tested only against mocks and the simulator
> (marked *experimental*, see the [hardware test plan](docs/HARDWARE-TEST-PLAN.md)). Always do a
> **Download (live)** before the first **Write EEPROM** on a board, and please report what works.

![Opening the 3-way speaker example, shaping its EQ, tuning the crossover, time-aligning the tweeter and compiling](docs/img/demo.gif)

## Install

Prebuilt binaries are on [GitHub Releases](https://github.com/maximeborges/adau-editor/releases),
with a `SHA256SUMS` file. Versions follow [semver](https://semver.org/).

| Platform | Build | Notes |
|---|---|---|
| Linux | x86-64, glibc 2.35+ | [desktop integration and udev rule](#linux-desktop-integration-optional) |
| Windows | x86-64 | USB transfers experimental ([Connecting hardware](#connecting-hardware)) |
| macOS | Apple Silicon, macOS 11+ | unsigned, not notarised, not yet tested on a Mac |

macOS blocks the app on first launch. After extracting, open it once and allow it under
**System Settings ▸ Privacy & Security ▸ Open Anyway**, or clear the download flag:

```sh
xattr -dr com.apple.quarantine adau-editor.app
```

### Build from source

Rust 1.95+ (<https://rustup.rs>). Linux also needs the ALSA and JACK headers and pkg-config
(Simulation audio); Windows and macOS need nothing else.

```sh
sudo apt install libasound2-dev libjack-jackd2-dev pkg-config        # Debian / Ubuntu
sudo dnf install alsa-lib-devel pipewire-jack-audio-connection-kit-devel pkgconf   # Fedora
sudo pacman -S alsa-lib pipewire-jack pkgconf                         # Arch / Manjaro

cargo run --release -p adau-editor
```

At run time the Linux binary links only `libasound.so.2` and glibc; display (Wayland or X11),
OpenGL/EGL, `libjack` (PipeWire / JACK ports) and the XDG desktop portal (file dialogs) load when
needed.

### First steps

Drag cells from the toolbox, wire output pins to input pins, press **Compile**. **File ▸ Examples**
opens ready-made designs (crossover, 3-way speaker from native blocks, 2.1 + pot, tone control, test
generator, GPIO), also in [`examples/`](examples/). The [user guide](docs/USER-GUIDE.md) walks
through a full session; all docs are indexed in [docs/README.md](docs/README.md).

### Linux desktop integration (optional)

From a source checkout (paths below) or an unpacked release archive (same files, flat):

```sh
install -Dm755 target/release/adau-editor ~/.local/bin/adau-editor
install -Dm644 packaging/linux/adau-editor.desktop ~/.local/share/applications/adau-editor.desktop
install -Dm644 packaging/adau-editor.svg ~/.local/share/icons/hicolor/scalable/apps/adau-editor.svg
install -Dm644 packaging/linux/adau-editor-mime.xml ~/.local/share/mime/packages/adau-editor.xml
update-mime-database ~/.local/share/mime
```

USBi without root: install the udev rule once, then re-plug the programmer
([details](docs/FLASHING.md#linux-setup-nusb-permissions)).

```sh
sudo install -Dm644 packaging/linux/70-adau-usbi.rules /etc/udev/rules.d/70-adau-usbi.rules
sudo udevadm control --reload && sudo udevadm trigger
```

### Connecting hardware

| Connection | Setup |
|---|---|
| USBi (`0456:7031`), Linux | udev rule above |
| USBi, Windows | SigmaStudio's driver used directly (SigmaStudio keeps working); without it, **Device ▸ USBi Driver ▸ Use WinUSB** (experimental, [details](docs/FLASHING.md#windows-setup)) |
| Network | **Device ▸ Connection…**, host and port (SigmaStudio's TCP/IP protocol, default port 8086, [details](docs/FLASHING.md#tcpip-sigmatcp-transport)) |

The device indicator in the top bar turns green once the USBi is found. Do a **Download (live)**
first and check the board, then **Write EEPROM** (two clicks to confirm) to make it persistent.
More in [FLASHING.md](docs/FLASHING.md) and [HARDWARE.md](docs/HARDWARE.md).

## Features

- **Schematic editor**: drag-and-drop, wiring, zoom/pan, favorites, search, undo/redo,
  cut/copy/paste/duplicate (also between windows), keyboard shortcuts
- **Native blocks**: gain, EQ, crossover, mixer / router, delay, dynamics, generators, detection,
  I/O; any channel count per block; checked in the simulator against the SigmaStudio cells they
  replace, usually smaller
- **SigmaStudio's cell library**: original names and pin labels, curated to the cells that work on
  the ADAU1701 (replaced and legacy cells behind a toggle); growable adders, mixers, splitters and
  gain/mute cells with N inputs/outputs
- **Settings panels for every cell**: SigmaStudio's controls, units, ranges and formulas; raw
  coefficients under "Advanced"
- **Filter design** with live response plots: crossovers (2 to 6 ways, optionally phase-aligned;
  Linkwitz-Riley 12–48, Butterworth 12–24, Bessel 12–24; single or double precision; bit-identical
  to SigmaStudio), parametric EQ, first-order filters, limiter
- **Compiler**: 1024-word program, parameter RAM, `spi_map`, SigmaStudio-compatible `.dat`
  exports, self-boot EEPROM image; small programs by default, or exactly SigmaStudio's (keeps its
  parameter addresses for boards tuned by a microcontroller; on for imported projects)
- **Hardware** over an ADI USBi (or clone) or SigmaStudio's TCP/IP protocol (e.g. an ESP32 Wi-Fi
  bridge), with register setup (serial format, core control, raw registers):
  - **Download (live)**: run the program from DSP RAM
  - **Live tuning** (experimental): edits streamed through the safeload registers as you drag
  - **Write EEPROM** (experimental): image byte-identical to SigmaStudio's for a reference
    project, writing not yet confirmed on a board
  - **Program read-back** (experimental): recognise the program running on the DSP
  - **TCP bridge** (experimental): tested against a mock server only
- **Simulation mode**: built-in DSP model, test signals or audio files, scope, spectrum, WAV
  render, PipeWire / JACK ports on Linux
- **Recovery tools** ([RECOVERY.md](docs/RECOVERY.md)):
  - **Analyze**: a board's program back to a cell graph
  - **Monitor**: a schematic from a board microcontroller's parameter writes
- **Projects**: `.adauproj` files ([Project files](#project-files)), unsaved-changes prompts,
  recent files, open from the command line
- **`.dspproj` import** (ADAU1701): cells, wiring (T-junctions, hierarchical boards), positions,
  parameter values, crossover/EQ settings, hardware registers; byte-exact program when every cell
  is supported, an import report otherwise

## Project files

`.adauproj` is [MessagePack](https://msgpack.org) with named fields, so any language can read and
edit it (e.g. Python's `msgpack`). Top-level keys: `format` (`"adau-editor-project"`), `version`,
`nodes`, `wires` (endpoints are node `id`s), `hardware`; exact schema in `editor/src/project.rs`.
Format version 1 is frozen: fields are only added, with defaults; a breaking change would bump
`version` and ship a converter.

## Validation

Compiler changes are checked against real SigmaStudio output, kept in a private repository
([Development](#development)):

| Reference | Checked |
|---|---|
| `biq`, `dk_filter`, `dk_mult_dc`, `gain_biquad` | program words and `spi_map` byte-exact |
| A commercial 2.1 amplifier's factory project (72 DC sources, two double-precision 2-way crossovers, adder, inverter) | full program, `spi_map`, RAM usage, parameter RAM byte-exact; self-boot EEPROM image vs the board's own |
| Every catalog cell | `In → cell → Out` for the 246 of 269 cells SigmaStudio builds on an ADAU1701: **all 246** byte-exact (program and `spi_map`), `engine/tests/oracle_cells.rs` |
| Design math | bit-for-bit vs SigmaStudio's own code: crossovers (all 10 filter families, 748 sections), EQ (1440 rows), compressor curves (520 cases) |
| `.dspproj` import | reference projects compile to SigmaStudio's program byte-exact |
| 5.23 coefficient codec | byte-exact vs a real EEPROM image |

Features with no reference (e.g. single-precision crossovers, multi-band EQ) are checked
functionally: well-formed programs, parameter layout and values, disassembly round trips.

## Development

`engine/` is the `sigma100` crate (compiler, catalog, filter design, devices, simulator), `editor/`
the GUI, `docs/internals/` explains how they work ([index](docs/README.md)).

```sh
cargo test --workspace
```

Tests run offline. The byte-exact SigmaStudio comparisons and the catalog generators live in a
private repository, `adau-editor-re`; without it those tests show as ignored. Building, hooks and
pull requests: [CONTRIBUTING.md](CONTRIBUTING.md).

## Status and limitations

- Single IC (one ADAU1701) per project
- No live level meters yet: a board's data RAM isn't control-port readable
  ([plan](docs/internals/LIVE-READBACK-PLAN.md))
- ~30 cells with partial settings panels (other coefficients under "Advanced"); some lookup tables
  seeded with SigmaStudio's defaults, not editable
- No SigmaStudio reference program for single-precision and 3-way crossovers, the multi-band EQ,
  the default (smaller) program's own code or native blocks without a SigmaStudio equivalent (4+
  way and phase-aligned crossovers, among others): checked functionally (simulator, responses,
  round trips)
- USB protocol matches a capture of SigmaStudio driving a USBi; *experimental* features
  ([Features](#features)) still unconfirmed on real boards ([test plan](docs/HARDWARE-TEST-PLAN.md))

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT)
at your option. Unless you explicitly state otherwise, any contribution intentionally submitted for
inclusion in this project, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.

## Disclaimer

Independent project, not affiliated with or endorsed by Analog Devices. SigmaStudio and ADAU1701 are
trademarks of Analog Devices, Inc.
