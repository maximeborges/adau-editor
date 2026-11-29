//! Template-library maintenance for the `.dspproj` exporter.
//!
//!     cargo run -p sigma100 --example dspproj_library -- stats library.dspproj
//!     cargo run -p sigma100 --example dspproj_library -- pack library.dspproj engine/data/dspproj_library.bin
//!     cargo run -p sigma100 --example dspproj_library -- graft engine/data/dspproj_library.bin donor.dspproj Class
use sigma100::dspproj::export;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("stats") => {
            let bytes = std::fs::read(&args[1]).unwrap();
            let stats = export::library_stats(&bytes).unwrap();
            let total: usize = stats.iter().map(|s| s.4).sum();
            for (class, ins, outs, recs, len, overlap) in stats {
                println!("{class}\t{ins}\t{outs}\t{recs}\t{len}\t{overlap}");
            }
            println!("total\t{total}");
        }
        Some("pack") => {
            let bytes = std::fs::read(&args[1]).unwrap();
            let (packed, len) = export::pack_library(&bytes).unwrap();
            std::fs::write(&args[2], &packed).unwrap();
            println!("{} → {len} bytes, {} compressed", bytes.len(), packed.len());
        }
        Some("graft") => {
            // graft LIBRARY.bin DONOR.dspproj CLASS: CLASS's template replaced by DONOR's cell.
            let lib = std::fs::read(&args[1]).unwrap();
            let packed = export::graft_library(&lib, &std::fs::read(&args[2]).unwrap(), &args[3]).unwrap();
            std::fs::write(&args[1], &packed).unwrap();
            println!("{} → {} bytes compressed", lib.len(), packed.len());
        }
        Some("check") => {
            // Every referenced object is defined exactly once.
            use sigma100::dspproj::raw;
            let s = raw::parse(&std::fs::read(&args[1]).unwrap()).unwrap();
            let (mut defs, mut refs) = (std::collections::HashMap::new(), std::collections::HashSet::new());
            for r in &s.records {
                raw::visit(r, &mut |r| {
                    if let Some(id) = raw::rec_id(r) {
                        *defs.entry(id).or_insert(0) += 1;
                    }
                    if let raw::Rec::Ref(id) = r {
                        refs.insert(*id);
                    }
                });
            }
            let missing: Vec<_> = refs.iter().filter(|r| !defs.contains_key(r)).collect();
            let dups: Vec<_> = defs.iter().filter(|(_, &n)| n > 1).collect();
            println!("{} objects, missing {missing:?}, duplicated {dups:?}", defs.len());
        }
        _ => eprintln!(
            "usage: dspproj_library stats FILE | pack FILE OUT | graft LIB DONOR CLASS | check FILE"
        ),
    }
}
