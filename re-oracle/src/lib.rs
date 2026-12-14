//! `#[re_oracle::test]`: a test checked against SigmaStudio's own output from the private
//! `adau-editor-re` repo.
//!
//! It stands for `#[test]` plus
//! `#[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]`.
//! `cfg(oracles)` is evaluated in the crate using the attribute: each crate's `build.rs` sets it
//! when it finds the repo. Without it the test is still compiled (so CI type-checks it) and is
//! reported as ignored, with the reason.

use proc_macro::TokenStream;

/// Marks an oracle test: `#[test]`, ignored unless `cfg(oracles)` (see the crate docs).
#[proc_macro_attribute]
pub fn test(attr: TokenStream, item: TokenStream) -> TokenStream {
    if !attr.is_empty() {
        return r##"compile_error!("#[re_oracle::test] takes no arguments");"##.parse().unwrap();
    }
    let mut out: TokenStream = r#"
        #[test]
        #[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
    "#
    .parse()
    .unwrap();
    out.extend(item);
    out
}
