//! Test-only access to the SigmaStudio reference files in the private `adau-editor-re` repository
//! (`testdata/`), found by `build.rs` (`ADAU_RE_DIR`, else the sibling `../adau-editor-re`).
//!
//! Shared by the engine's unit tests, its integration tests and the editor's tests (`#[path]`
//! includes). Files are read at run time, so everything builds without the RE repo; tests that call
//! these carry
//! `#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]`.
#![allow(dead_code)]

use std::path::PathBuf;

/// The RE repo's `testdata/` directory. Panics when it wasn't found at build time.
pub fn dir() -> PathBuf {
    match option_env!("ADAU_RE_TESTDATA") {
        Some(d) => PathBuf::from(d),
        None => panic!(
            "this test needs the private adau-editor-re repo: clone it next to adau-editor or set \
             ADAU_RE_DIR to its root, then rebuild"
        ),
    }
}

/// `testdata/<rel>`.
pub fn path(rel: &str) -> PathBuf {
    dir().join(rel)
}

pub fn read(rel: &str) -> Vec<u8> {
    let p = path(rel);
    std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

pub fn read_string(rel: &str) -> String {
    let p = path(rel);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// A `program_data.dat`-style file: one binary word per non-empty line.
pub fn program_words(rel: &str) -> Vec<u64> {
    read_string(rel)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| u64::from_str_radix(l, 2).unwrap_or_else(|e| panic!("{rel}: `{l}`: {e}")))
        .collect()
}

/// A `spi_map.dat`-style file as ordered `(name, address)` pairs.
pub fn spi_map(rel: &str) -> Vec<(String, u16)> {
    read_string(rel)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| {
            let (n, a) = l.rsplit_once(' ').unwrap_or_else(|| panic!("{rel}: `{l}`"));
            (n.to_string(), a.parse().unwrap_or_else(|e| panic!("{rel}: `{l}`: {e}")))
        })
        .collect()
}

/// The entries of `testdata/<rel>` (sorted), asserting there are at least `min`, so a wrong path
/// can't make a loop over them pass vacuously.
pub fn entries(rel: &str, min: usize, keep: impl Fn(&std::path::Path) -> bool) -> Vec<PathBuf> {
    let d = path(rel);
    let mut v: Vec<PathBuf> = std::fs::read_dir(&d)
        .unwrap_or_else(|e| panic!("{}: {e}", d.display()))
        .map(|e| e.unwrap().path())
        .filter(|p| keep(p))
        .collect();
    v.sort();
    assert!(v.len() >= min, "{}: expected at least {min} entries, found {}", d.display(), v.len());
    v
}
