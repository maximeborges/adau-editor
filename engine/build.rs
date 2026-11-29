//! Finds the private `adau-editor-re` repository (SigmaStudio reference outputs) for the oracle
//! tests. Nothing in the library depends on it: without it the crate and its tests build, and the
//! oracle tests are reported as ignored.
//!
//! Lookup: `$ADAU_RE_DIR` (the RE repo's root), else `<workspace root>/../adau-editor-re`. When
//! `<dir>/testdata` exists this sets `cfg(oracles)` and `ADAU_RE_TESTDATA=<absolute path>` (read
//! by `tests/common/re_testdata.rs`). `editor/build.rs` is the same logic; keep them in sync.

use std::path::PathBuf;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(oracles)");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=ADAU_RE_DIR");
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("set by cargo"));
    let root = match std::env::var_os("ADAU_RE_DIR") {
        Some(d) if !d.is_empty() => PathBuf::from(d),
        _ => manifest.join("..").join("..").join("adau-editor-re"),
    };
    let testdata = root.join("testdata");
    // Watched only when it exists: a missing rerun-if-changed path makes cargo rerun this script
    // (and rebuild the crate) on every build. Clone the RE repo later? Set ADAU_RE_DIR or touch
    // this file once.
    if testdata.is_dir() {
        let abs = testdata.canonicalize().unwrap_or(testdata);
        println!("cargo:rerun-if-changed={}", abs.display());
        println!("cargo:rustc-cfg=oracles");
        println!("cargo:rustc-env=ADAU_RE_TESTDATA={}", abs.display());
    }
}
