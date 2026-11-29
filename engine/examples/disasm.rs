use sigma100::asm::disassemble_word;
use std::io::Read;
fn main() {
    let path = std::env::args().nth(1).expect("path");
    let mut s = String::new();
    std::fs::File::open(&path).unwrap().read_to_string(&mut s).unwrap();
    let words: Vec<u64> = s
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| u64::from_str_radix(l.trim(), 2).unwrap())
        .collect();
    for (i, w) in words.iter().enumerate() {
        if *w == 0 {
            continue;
        }
        let ir = disassemble_word(*w);
        if ir == "nop" && i > 0 && words[i - 1] == 1 {
            continue;
        } // skip padding run
        println!("{:3} {:010X}  {}", i, w, ir);
    }
}
