//! Disassemble a `program_data.dat` (one binary program word per line, as SigmaStudio writes it)
//! into the assembler's canonical IR.
//!
//! ```text
//! dis <program_data.dat>
//! ```
//!
//! Prints every word up to two past the last one that isn't a NOP.

use sigma100::asm::disassemble_word;
use std::process::ExitCode;

const USAGE: &str = "usage: dis <program_data.dat>";

/// The program words of a `program_data.dat`, or which line isn't a 40-bit binary word.
fn parse(text: &str) -> Result<Vec<u64>, String> {
    text.lines()
        .enumerate()
        .map(|(n, l)| (n, l.trim()))
        .filter(|(_, l)| !l.is_empty())
        .map(|(n, l)| {
            u64::from_str_radix(l, 2)
                .ok()
                .filter(|&w| w < 1 << 40)
                .ok_or_else(|| format!("line {}: `{l}` is not a 40-bit binary word", n + 1))
        })
        .collect()
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let path = match &args[..] {
        [h] if h == "-h" || h == "--help" => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        [p] if !p.starts_with('-') => p,
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    let words = match std::fs::read_to_string(path).map_err(|e| e.to_string()).and_then(|t| parse(&t)) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("dis: {path}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let last = words.iter().rposition(|&w| w != 1 && w != 0).unwrap_or(0);
    for (i, &w) in words.iter().enumerate().take(last + 3) {
        println!("{i:3} {w:010X}  {}", disassemble_word(w));
    }
    println!("... last non-NOP word: {last}");
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn parses_program_words_and_reports_bad_lines() {
        let text =
            "0000000000000000000000000000000000000001\r\n\r\n0000000000000000000000000000000011101000\n";
        assert_eq!(parse(text).unwrap(), vec![1, 0xE8]);
        assert!(parse("01\nxyz\n").unwrap_err().contains("line 2"));
        assert!(parse(&"1".repeat(41)).is_err());
    }
}
