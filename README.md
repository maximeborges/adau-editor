# adau-editor

A native, cross-platform schematic editor and DSP compiler for the Analog Devices **ADAU1701**
(Sigma100 core), written in Rust. Draw a signal chain, compile it to a DSP program, tune it live,
and flash a self-boot EEPROM. No Windows, Wine, or .NET required.

It reimplements SigmaStudio's ADAU1701 compiler and cell library behaviour, determined by analysing
SigmaStudio for interoperability, and checks its output **byte-for-byte** against SigmaStudio's own
(see [Validation](#validation)). It opens SigmaStudio `.dspproj` projects.

> **Early release.** This is the first public version. The compiler is well tested against SigmaStudio, but
> several hardware features have only been tested against mocks and the simulator so far (marked
> *experimental* below; see the [hardware test plan](docs/HARDWARE-TEST-PLAN.md)). Do a
> **Download (live)** before the first **Write EEPROM** on any board, and please report what works
> and what doesn't.

![adau-editor with a 2-way crossover project](docs/img/overview.png)

New here? Read the **[user guide](docs/USER-GUIDE.md)**; all documentation is indexed in
[docs/README.md](docs/README.md).

## Features

- **Schematic editor** (egui): drag-and-drop placement, wiring, zoom/pan, favorites, search.
- **Native blocks**: the editor's own gain, EQ, crossover, mixer / router, delay, dynamics,
  generator, detection and I/O blocks, any channel count in one block, each checked in the
  simulator against the SigmaStudio cells it replaces and usually smaller.
- **SigmaStudio's cell library** with its original names and pin labels, curated to the cells
  that work on the ADAU1701 (the ones a native block replaces, and legacy ones, behind a toggle).
- **Editing**: undo/redo, cut/copy/paste/duplicate (also between windows via the clipboard),
  select all, keyboard shortcuts.
- **Settings panels for every cell** using SigmaStudio's own controls, units, ranges and conversion
  formulas (dB gains, time constants, switches…), with the raw coefficients under "Advanced".
- **Graphical filter design**: crossovers (2 to 6 ways, optionally phase-aligned; per edge
  Linkwitz-Riley 12–48, Butterworth 12–24 or Bessel 12–24; single or double precision;
  coefficients bit-identical to SigmaStudio),
  parametric EQ (peaking, shelves, LP/HP/BP/notch), first-order filters, limiter — each with a live
  response plot.
- **Growable cells**: adders, mixers, splitters and per-channel gain/mute cells with N inputs/outputs.
- **Compiler**: schematic → 1024-word ADAU1701 program + parameter RAM + `spi_map`, plus
  SigmaStudio-compatible `.dat` exports and a self-boot EEPROM image. **Compatible** mode builds
  exactly what SigmaStudio would; **Optimised** builds the same sound in fewer instructions.
- **Hardware** over an ADI USBi (or compatible clone), or over the network with SigmaStudio's
  TCP/IP protocol (e.g. an ESP32 Wi-Fi bridge). Items marked *experimental* are not yet confirmed
  on a real board ([hardware test plan](docs/HARDWARE-TEST-PLAN.md)):
  - *Download (live)*: load and run the program in DSP RAM.
  - *Live tuning* (experimental): parameter edits stream to the running DSP through the ADAU1701's
    safeload registers as you drag.
  - *Meters* (Simulation only for now): live readback values (levels, limiter state) on the
    schematic. They are turned off with a real board for now: the ADAU1701's data RAM isn't
    readable from the control port ([plan](docs/internals/LIVE-READBACK-PLAN.md)).
  - *Program read-back* (experimental): recognise the program already running on the DSP.
  - *Write EEPROM* (experimental): persistent self-boot image. The image is byte-identical to
    SigmaStudio's for a reference project, but writing it with adau-editor hasn't been confirmed on
    a board yet.
  - *TCP bridge* (experimental): the SigmaStudio TCP/IP protocol is tested against a mock server
    only.
  - Hardware register setup (serial format, core control, raw registers).
- **Simulation mode**: run the compiled program on a built-in model of the DSP core and listen to
  it, with test signals or audio files, scope, spectrum and WAV render (PipeWire / JACK ports on
  Linux).
- **Recovery tools** SigmaStudio doesn't have:
  - *Analyze*: disassemble the program running on a board back into a cell graph.
  - *Monitor*: reconstruct a schematic from the parameter writes of a board's own microcontroller,
    for devices whose program you don't have (see [docs/RECOVERY.md](docs/RECOVERY.md)).
- **Projects** saved as `.adauproj` files (see [Project files](#project-files)); unsaved-changes
  prompts, recent files, open from the command line.
- **Import SigmaStudio projects** (`.dspproj`, ADAU1701): cells, wiring (incl. T-junctions and
  hierarchical boards), positions, parameter values, crossover/EQ settings and hardware registers.
  Imported projects compile to SigmaStudio's own program byte-for-byte where every cell is
  supported; anything that isn't is listed in an import report.
- **Cross-platform**: Linux, Windows and macOS (Apple Silicon) builds; the macOS build is unsigned
  and not yet tested on a Mac. USB on Windows is experimental (see [Connecting hardware](#connecting-hardware)): the USBi driver
  switch is confirmed on real Windows, the transfers through SigmaStudio's driver are not yet.

## Getting started

Requires Rust 1.95 or newer (<https://rustup.rs>). On Linux, the audio backend (ALSA, used by
Simulation mode) also needs its development headers and pkg-config:

```sh
sudo apt install libasound2-dev pkg-config     # Debian / Ubuntu
sudo dnf install alsa-lib-devel pkgconf        # Fedora
sudo pacman -S alsa-lib pkgconf                # Arch / Manjaro
```

Windows and macOS need nothing beyond the Rust toolchain. Then:

```sh
cargo run --release -p adau-editor
```

At run time on Linux the binary links only `libasound.so.2` (and glibc). Everything else is loaded
when needed and comes with any desktop install: the display libraries (Wayland:
`libwayland-client`, `libwayland-egl`, `libxkbcommon`; X11: `libX11`, `libXcursor`, `libXi`,
`libxkbcommon-x11`), OpenGL/EGL from the graphics driver, `libjack` for the optional
PipeWire / JACK ports, and the XDG desktop portal (over D-Bus) for file dialogs.

The editor opens with an empty project: drag cells from the toolbox, wire output pins to input
pins, and press **Compile**. **File ▸ Examples** opens ready-made designs (crossover, 2.1 + pot,
tone control, test generator, GPIO), also in [`examples/`](examples/). The
[user guide](docs/USER-GUIDE.md) walks through a full session.

Prebuilt binaries for Linux (x86-64, glibc 2.35 or newer), Windows (x86-64) and macOS (Apple
Silicon, macOS 11 or newer) are attached to each version on the
[GitHub Releases](https://github.com/maximeborges/adau-editor/releases) page, with a `SHA256SUMS`
file. Versions follow [semver](https://semver.org/).

The macOS app is not signed with an Apple developer ID nor notarised, and hasn't been tried on a Mac
yet: please report what works. macOS blocks it on first launch; after extracting the archive,
either open it once, then allow it under **System Settings ▸ Privacy & Security ▸ Open Anyway**, or
clear the download flag:

```sh
xattr -dr com.apple.quarantine adau-editor.app
```

To cut a release, set `version` in `editor/Cargo.toml` (e.g. `0.1.1`), add a matching
`## [0.1.1]` section to [CHANGELOG.md](CHANGELOG.md), then push the tag `v` + that version:
`git tag v0.1.1 && git push origin v0.1.1`. The release workflow refuses a tag that doesn't match
the editor version, builds the three archives and publishes the release with the changelog section
as notes (GitHub's generated notes when there is none).

### Linux desktop integration (optional)

From a source checkout (paths below) or an unpacked release archive (same files, flat):

```sh
install -Dm755 target/release/adau-editor ~/.local/bin/adau-editor
install -Dm644 packaging/linux/adau-editor.desktop ~/.local/share/applications/adau-editor.desktop
install -Dm644 packaging/adau-editor.svg ~/.local/share/icons/hicolor/scalable/apps/adau-editor.svg
install -Dm644 packaging/linux/adau-editor-mime.xml ~/.local/share/mime/packages/adau-editor.xml
update-mime-database ~/.local/share/mime
```

To use a USBi without root, install the udev rule once (details in
[docs/FLASHING.md](docs/FLASHING.md#linux-setup-nusb-permissions)), then re-plug the programmer:

```sh
sudo install -Dm644 packaging/linux/70-adau-usbi.rules /etc/udev/rules.d/70-adau-usbi.rules
sudo udevadm control --reload && sudo udevadm trigger
```

### Connecting hardware

Plug in the USBi (USB ID `0456:7031`). On Linux, unprivileged USB access needs a udev rule — see
[docs/FLASHING.md](docs/FLASHING.md#linux-setup-nusb-permissions). On Windows, the driver SigmaStudio
installs is used directly (SigmaStudio keeps working); without SigmaStudio, **Device ▸ USBi Driver ▸
Use WinUSB** binds Windows' own WinUSB driver (experimental, see
[docs/FLASHING.md](docs/FLASHING.md#windows-setup)). The device indicator in the top bar turns green
once the USBi is found.

For a board reached over the network, use **Device ▸ Connection…** and enter its host and port
(SigmaStudio's TCP/IP protocol, default port 8086; see
[docs/FLASHING.md](docs/FLASHING.md#tcpip-sigmatcp-transport)).

Recommended order: **Download (live)** first and confirm the board behaves, then **Write EEPROM**
(two clicks to confirm) to make it persistent.

## Project files

Projects are saved as `.adauproj`: [MessagePack](https://msgpack.org) with named fields, so they can
be read and modified from any language. In Python:

```python
import msgpack

with open("speaker.adauproj", "rb") as f:
    project = msgpack.unpackb(f.read())

for node in project["nodes"]:
    print(node["id"], node["kind"], node["params"])

project["nodes"][1]["params"][0] = 0.5
with open("speaker.adauproj", "wb") as f:
    f.write(msgpack.packb(project))
```

Top-level keys: `format` (`"adau-editor-project"`), `version`, `nodes`, `wires` (endpoints reference
node `id`s), and `hardware`; see `editor/src/project.rs` for the exact schema.

**Stability.** Format version 1 is frozen: new fields are only ever added, with defaults, so your
files keep opening in later versions. A breaking change would bump `version` and ship a converter
from the previous one.

## Validation

Every compiler change is checked against real SigmaStudio output (kept in a separate, private
repository; see [Development](#development)):

| Reference project | What is checked |
|---|---|
| `biq`, `dk_filter`, `dk_mult_dc`, `gain_biquad` | program words byte-exact, `spi_map` byte-exact |
| A commercial 2.1 amplifier's factory project (72 DC sources, two double-precision 2-way crossovers, adder, inverter) | full program byte-exact, `spi_map`, RAM usage, parameter RAM and the self-boot EEPROM image vs the board's own EEPROM |
| Every catalog cell | SigmaStudio's own compile of `In → cell → Out` for the 246 cells it can build on an ADAU1701 (of 269): **all 246** compile byte-exact (program and `spi_map`), enforced by `engine/tests/oracle_cells.rs` |
| Crossover coefficients | all 10 SigmaStudio filter families vs its own coefficient code, 748 sections bit-for-bit |
| EQ coefficients, compressor curves | SigmaStudio's own design code, bit-for-bit (1440 EQ rows, 520 curve cases) |
| `.dspproj` import | reference projects compile to SigmaStudio's program byte-exact |
| 5.23 coefficient codec | byte-exact vs a real EEPROM image |

Features without a real reference (e.g. single-precision crossovers, multi-band EQ) are validated
functionally: well-formed programs, parameter layout and values, and disassembly round-trips.

## Repository layout

| Path | Contents |
|---|---|
| `engine/` | `sigma100` crate: assembler, cell catalog, compiler, filter design, EEPROM writer, USBi driver, program reconstruction |
| `editor/` | `adau-editor` GUI |
| `docs/` | user documentation; `docs/internals/` explains how the compiler and editor work ([index](docs/README.md)) |
| `examples/` | example projects (also under File ▸ Examples) |
| `packaging/` | Linux desktop file, icon, MIME type and udev rule |

## Development

```sh
cargo test --workspace
```

All tests run offline. The byte-exact comparisons against SigmaStudio's own output (and the
tools that regenerate the cell catalog) live in a separate private repository, `adau-editor-re`;
without it those tests are reported as ignored. See [CONTRIBUTING.md](CONTRIBUTING.md).

## Status and limitations

- Single-IC projects (one ADAU1701).
- About 30 cells only have partial settings panels (the rest of their coefficients are under
  "Advanced"); some lookup tables are seeded with SigmaStudio's defaults rather than edited.
- Single-precision and 3-way crossovers, the multi-band EQ, the optimising compiler and the native
  blocks SigmaStudio has no equivalent for (4+ way and phase-aligned crossovers, among others) have
  no SigmaStudio reference program; they are checked functionally (simulator, responses, round
  trips).
- The USB protocol matches a capture of SigmaStudio driving a USBi, but always do a
  **Download (live)** before the first **Write EEPROM** on new hardware.
- Experimental features (see [Features](#features)) still need confirming on real boards: the
  [hardware test plan](docs/HARDWARE-TEST-PLAN.md) lists the steps, and results are very welcome.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT)
at your option. Unless you explicitly state otherwise, any contribution intentionally submitted for
inclusion in this project, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.

## Disclaimer

Independent project, not affiliated with or endorsed by Analog Devices. SigmaStudio and ADAU1701 are
trademarks of Analog Devices, Inc.
