# Contributing

Thanks for your interest! Bug reports (with a project file), test results on real hardware, and
pull requests are all welcome. Hardware results are especially useful right now: the
[hardware test plan](docs/HARDWARE-TEST-PLAN.md) lists what still needs confirming on a board.

[CLAUDE.md](CLAUDE.md) is the developer guide (layout, architecture, the compile rules, conventions;
written for human contributors and coding agents alike), and [docs/README.md](docs/README.md)
indexes the user and internals documentation.

## Building

Rust 1.95 or newer (<https://rustup.rs>). On Linux the editor's audio (cpal) needs the ALSA
headers and pkg-config:

| Distribution  | Packages                      |
| ------------- | ----------------------------- |
| Debian/Ubuntu | `libasound2-dev pkg-config`   |
| Fedora        | `alsa-lib-devel pkgconf`      |
| Arch/Manjaro  | `alsa-lib pkgconf`            |

Windows and macOS need nothing beyond the Rust toolchain.

```sh
cargo run --release -p adau-editor    # the editor
cargo run --profile fast -p adau-editor      # optimised, much quicker to rebuild than --release
```

## Tests

```sh
cargo test --workspace
```

Everything runs offline. No test opens a USB or audio device.

### The RE repository (`adau-editor-re`)

SigmaStudio's own output (reference programs, `spi_map`s, `.dspproj` projects, a reference board's
factory EEPROM, per-cell compiles, reference outputs of SigmaStudio's design math) and the tools that produced it are
kept in a separate, private repository, `adau-editor-re`. This repository keeps only what it needs
to build: the generated cell catalog (`engine/templates/*.ir`, `engine/src/catalog_*.rs`,
`engine/data/*`).

What needs it:

- the **oracle tests**: every byte-exact comparison with SigmaStudio (`engine/tests/oracle_cells.rs`,
  `dspproj_import.rs`, `eeprom_image.rs`, `reconstruct.rs`, the `*_matches_sigmastudio*` unit
  tests, …);
- **regenerating the catalog** (`gen_catalog.py`, `gen_pinmap.py`, `gen_grown.py`, …) and the
  parameter semantics, and producing new SigmaStudio references (the oracle harness). Its
  README explains how.

How it is found: `engine/build.rs` and `editor/build.rs` look for `$ADAU_RE_DIR/testdata`, else
`../adau-editor-re/testdata` next to this checkout. When found, they enable `cfg(oracles)` and the
oracle tests run; otherwise those tests are listed as ignored with the reason
"needs the private adau-editor-re repo (ADAU_RE_DIR)". Changing `ADAU_RE_DIR` triggers a rebuild;
if you clone the RE repo next to an existing build, `touch engine/build.rs editor/build.rs` once.

```sh
git clone <adau-editor-re> ../adau-editor-re   # sibling checkout: found automatically
ADAU_RE_DIR=/path/to/adau-editor-re cargo test --workspace   # anywhere else
```

Public CI runs without it: everything builds, the self-contained tests run (the `.dspproj` fuzzing
uses the synthetic projects in `engine/tests/data/dspproj/`), the oracle tests are skipped. **Maintainers must run the
full suite (`cargo test --workspace` with the RE repo found, every oracle test passing, none
ignored apart from the diagnostics) locally before merging any compiler change**, since CI can't
catch a byte-exact regression.

## Lint gate (git hooks)

CI rejects code that isn't `rustfmt`-formatted or has clippy warnings. Versioned hooks in
`.githooks/` run the same checks locally; enable them once per clone:

```sh
git config core.hooksPath .githooks
```

- `pre-commit`: `cargo fmt --check`, only when `.rs` files are staged (well under a second).
- `pre-push`: `cargo fmt --check` and `cargo clippy --workspace --all-targets --locked -- -D warnings`,
  skipped when the pushed commits touch no Rust or Cargo files. With `ADAU_PREPUSH_TESTS=1` and the
  RE repository found, it also runs `cargo test --workspace` (the full oracle suite).

Skip either one for a single command with `--no-verify`.

## Pull requests

- Keep each PR to one topic, with commits that make sense on their own.
- `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings` and
  `cargo test --workspace` pass (CI also runs `cargo doc` with warnings as errors).
- Compiler changes must keep the byte-exact oracle tests passing (run locally with the RE
  repository, see above); new cell support should come with a SigmaStudio reference (in the RE
  repository's `testdata/cells/`) or say how it was validated.
- Say what you tested on hardware (board, programmer), if anything.
- If you change dependencies, regenerate the licence list:
  `cargo about generate --locked --fail -o THIRD-PARTY-LICENSES.md about.hbs` (cargo-about 0.9.3).
- Add a line to `CHANGELOG.md` under *Unreleased* for user-visible changes.
- Don't break `.adauproj` files (see below).

## Project file compatibility

`.adauproj` format version 1 is frozen. New fields are additive and carry serde defaults
(`#[serde(default)]`), so older files keep loading and nothing already saved changes meaning. A
change that can't be expressed that way bumps `FORMAT_VERSION` in `editor/src/project.rs` and
ships a converter from the previous version, with a test that loads an old file. The policy is
also stated at the top of `editor/src/project.rs`.

By contributing you agree that your work is licensed under MIT OR Apache-2.0, like the rest of the
project.
