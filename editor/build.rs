//! Two jobs:
//!
//! 1. **Oracle tests.** Finds the private `adau-editor-re` repository (SigmaStudio reference
//!    outputs). Nothing in the editor depends on it: without it the crate and its tests build, and
//!    the oracle tests are reported as ignored. Lookup: `$ADAU_RE_DIR` (the RE repo's root), else
//!    `<workspace root>/../adau-editor-re`. When `<dir>/testdata` exists this sets `cfg(oracles)`
//!    and `ADAU_RE_TESTDATA=<absolute path>` (read by `../engine/tests/common/re_testdata.rs`).
//!    Same logic as `engine/build.rs`; keep them in sync.
//! 2. **Build info** for Help ▸ About (and bug reports): git commit + date, target, profile,
//!    rustc. Git is optional — CI's `CI_COMMIT_SHA` is the fallback, then "unknown".

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    oracles();
    build_info();
}

fn oracles() {
    println!("cargo:rustc-check-cfg=cfg(oracles)");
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

fn run(cmd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd).args(args).output().ok()?;
    let s = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (out.status.success() && !s.is_empty()).then_some(s)
}

fn build_info() {
    // Re-run when the checked-out commit changes. The dirty flag is computed whenever the script
    // runs (not on every edit: watching the index would rebuild the editor on every `git status`).
    // Paths come from git so a worktree (where `.git` is a file) works too; only existing ones are
    // watched (see above).
    let mut watch = vec!["HEAD".to_string(), "packed-refs".to_string()];
    if let Some(r) = run("git", &["symbolic-ref", "-q", "HEAD"]) {
        watch.push(r);
    }
    for f in watch {
        if let Some(p) = run("git", &["rev-parse", "--git-path", &f]).filter(|p| Path::new(p).exists()) {
            println!("cargo:rerun-if-changed={p}");
        }
    }
    println!("cargo:rerun-if-env-changed=CI_COMMIT_SHA");

    let commit = run("git", &["describe", "--tags", "--always", "--dirty", "--abbrev=10"])
        .or_else(|| std::env::var("CI_COMMIT_SHA").ok().map(|s| s.chars().take(10).collect()))
        .unwrap_or_else(|| "unknown".into());
    let date = run("git", &["log", "-1", "--format=%cs"]).unwrap_or_else(|| "unknown".into());
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let rustc = run(&rustc, &["--version"]).unwrap_or_else(|| "unknown".into());

    println!("cargo:rustc-env=ADAU_BUILD_COMMIT={commit}");
    println!("cargo:rustc-env=ADAU_BUILD_COMMIT_DATE={date}");
    println!("cargo:rustc-env=ADAU_BUILD_TARGET={}", std::env::var("TARGET").unwrap_or_default());
    println!("cargo:rustc-env=ADAU_BUILD_PROFILE={}", std::env::var("PROFILE").unwrap_or_default());
    println!("cargo:rustc-env=ADAU_BUILD_RUSTC={rustc}");
}
