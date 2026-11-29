//! Check that `.dspproj` files survive a lossless NRBF parse + write byte-for-byte.
//!
//!     cargo run -p sigma100 --example dspproj_roundtrip -- a.dspproj b.dspproj …
use sigma100::dspproj::raw;

fn main() {
    let (mut ok, mut bad) = (0, 0);
    let mut paths: Vec<String> = Vec::new();
    for a in std::env::args().skip(1) {
        match a.strip_prefix('@') {
            Some(list) => {
                paths.extend(std::fs::read_to_string(list).unwrap_or_default().lines().map(str::to_string))
            }
            None => paths.push(a),
        }
    }
    for p in paths {
        let Ok(b) = std::fs::read(&p) else {
            println!("UNREADABLE {p}");
            bad += 1;
            continue;
        };
        match raw::parse(&b) {
            Ok(s) if raw::write(&s) == b => ok += 1,
            Ok(_) => {
                bad += 1;
                println!("DIFF {p}");
            }
            Err(e) => {
                bad += 1;
                println!("ERR {p}: {e}");
            }
        }
    }
    println!("ok={ok} bad={bad}");
}
