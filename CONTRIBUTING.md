# Contributing

Bug reports (with a project file), hardware test results and pull requests are welcome. Hardware
results help most right now: the [hardware test plan](docs/HARDWARE-TEST-PLAN.md) lists what still
needs confirming on a board.

Developer guide (layout, architecture, compile rules, conventions): [CLAUDE.md](CLAUDE.md), for
humans and coding agents alike. Docs index: [docs/README.md](docs/README.md).

## Building

Rust 1.95+ (<https://rustup.rs>). Linux also needs the ALSA and JACK headers and pkg-config
(cpal, jack); Windows and macOS need nothing else.

| Distribution  | Packages                                                     |
| ------------- | ------------------------------------------------------------ |
| Debian/Ubuntu | `libasound2-dev libjack-jackd2-dev pkg-config`               |
| Fedora        | `alsa-lib-devel pipewire-jack-audio-connection-kit-devel pkgconf` |
| Arch/Manjaro  | `alsa-lib pipewire-jack pkgconf`                             |

```sh
cargo run --release -p adau-editor        # the editor
cargo run --profile fast -p adau-editor   # optimised, much quicker to rebuild
```

## Tests

```sh
cargo test --workspace
```

Offline; no test opens a USB or audio device.

### The RE repository (`adau-editor-re`)

A separate, private repository holds SigmaStudio's own output (reference programs, `spi_map`s,
`.dspproj` projects, a reference board's factory EEPROM, per-cell compiles, design-math outputs)
and the tools that produce it. This repository keeps only the generated cell catalog
(`engine/templates/*.ir`, `engine/src/catalog_*.rs`, `engine/data/*`).

Needed for:

- **Oracle tests**: every byte-exact comparison with SigmaStudio (`engine/tests/oracle_cells.rs`,
  `dspproj_import.rs`, `eeprom_image.rs`, `reconstruct.rs`, `*_matches_sigmastudio*` unit tests)
- **Regenerating** the catalog (`gen_catalog.py`, `gen_pinmap.py`, `gen_grown.py`, ...) and
  parameter semantics, and new SigmaStudio references (oracle harness); see its README

`engine/build.rs` and `editor/build.rs` look for `$ADAU_RE_DIR/testdata`, else
`../adau-editor-re/testdata`. Found: `cfg(oracles)` is set and the oracle tests run. Not found:
they show as ignored ("needs the private adau-editor-re repo (ADAU_RE_DIR)").

```sh
git clone <adau-editor-re> ../adau-editor-re                  # sibling checkout: found automatically
ADAU_RE_DIR=/path/to/adau-editor-re cargo test --workspace   # anywhere else
touch engine/build.rs editor/build.rs                         # once, if cloned next to an existing build
```

Changing `ADAU_RE_DIR` triggers a rebuild. Public CI runs without the RE repo (the `.dspproj`
fuzzing uses the synthetic projects in `engine/tests/data/dspproj/`), so it can't catch a
byte-exact regression.

**Maintainers: before merging any compiler change, run the full suite locally** with the RE repo
found: every oracle test passing, none ignored apart from the diagnostics.

## Lint gate (git hooks)

CI rejects unformatted code and clippy warnings. Enable the same checks locally, once per clone:

```sh
git config core.hooksPath .githooks
```

| Hook | Runs | When |
|---|---|---|
| `pre-commit` | `cargo fmt --check` | `.rs` files staged |
| `pre-push` | `cargo fmt --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings` | pushed commits touch Rust or Cargo files |
| `pre-push` | `cargo test --workspace` (full oracle suite) | also `ADAU_PREPUSH_TESTS=1` and the RE repo found |

Skip a hook for one command with `--no-verify`.

## Pull requests

- One topic per PR; commits that make sense on their own
- Passing: `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo test --workspace` (CI also runs `cargo doc` with warnings as errors)
- Compiler changes: byte-exact oracle tests still passing (run locally with the RE repo)
- New cell support: a SigmaStudio reference (RE repo `testdata/cells/`) or a note on how it was
  validated
- What you tested on hardware (board, programmer), if anything
- Dependency changes: regenerate the licence list with
  `cargo about generate --locked --fail -o THIRD-PARTY-LICENSES.md about.hbs` (cargo-about 0.9.3)
- User-visible changes: a line in `CHANGELOG.md` under *Unreleased*
- No breaking `.adauproj` changes (below)

## Project file compatibility

`.adauproj` format version 1 is frozen. New fields are additive with `#[serde(default)]`, so older
files keep loading unchanged. Anything else bumps `FORMAT_VERSION` in `editor/src/project.rs` and
ships a converter from the previous version, with a test loading an old file (policy also at the
top of `editor/src/project.rs`).

## Releases

1. Set `version` in `editor/Cargo.toml` (e.g. `0.1.1`).
2. Add a matching `## [0.1.1]` section to [CHANGELOG.md](CHANGELOG.md).
3. `git tag v0.1.1 && git push origin v0.1.1`

The release workflow refuses a tag that doesn't match the editor version, builds the three
archives and publishes the release with the changelog section as notes (GitHub's generated notes
if there is none).

## License

By contributing you agree that your work is licensed under MIT OR Apache-2.0, like the rest of the
project.
