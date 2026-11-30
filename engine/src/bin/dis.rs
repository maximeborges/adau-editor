//! Disassemble a `program_data.dat` (one binary program word per line, as SigmaStudio writes it)
//! into the assembler's canonical IR.
//!
//! ```text
//! dis <program_data.dat>
//! ```
//!
//! Prints every word up to two past the last one that isn't a NOP, and marks each word that breaks
//! one of SigmaStudio's pipeline rules (`sigma100::hazard`) with `!!` and the rule.

use sigma100::asm::disassemble_word;
use sigma100::hazard;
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
    print!("{}", listing(&words, last));
    println!("... last non-NOP word: {last}");
    ExitCode::SUCCESS
}

/// The disassembly of `words` up to two past `last`, each word that breaks a pipeline rule (checked
/// over the instructions up to `last`, as SigmaStudio checks the program before padding) annotated.
fn listing(words: &[u64], last: usize) -> String {
    let hazards = hazard::check(&words[..(last + 1).min(words.len())]);
    let mut out = String::new();
    for (i, &w) in words.iter().enumerate().take(last + 3) {
        out.push_str(&format!("{i:3} {w:010X}  {}", disassemble_word(w)));
        for v in hazards.iter().filter(|v| v.index == i) {
            out.push_str(&format!("    !! {} after word {}: {}", v.rule, v.earlier, v.rule.advice()));
        }
        out.push('\n');
    }
    if !hazards.is_empty() {
        out.push_str(&format!("!! {} pipeline-rule violation(s)\n", hazards.len()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{listing, parse};

    #[test]
    fn marks_pipeline_violations() {
        // xreg = coeff[600]; data[10 + xreg] = accum0: the store needs a NOP before it.
        let s = sigma100::asm::SymTab::with_constants();
        let w: Vec<u64> = ["xreg = coeff[600]", "data[10 + xreg] = accum0", "nop"]
            .iter()
            .map(|l| sigma100::asm::encode_line(l, &s).unwrap())
            .collect();
        let out = listing(&w, 1);
        let lines: Vec<&str> = out.lines().collect();
        assert!(!lines[0].contains("!!"));
        assert!(lines[1].contains("!! xreg-load-offset after word 0"), "{out}");
        assert!(out.ends_with("!! 1 pipeline-rule violation(s)\n"));
        assert!(!listing(&w[..1], 0).contains("!!"));
    }

    #[test]
    fn parses_program_words_and_reports_bad_lines() {
        let text =
            "0000000000000000000000000000000000000001\r\n\r\n0000000000000000000000000000000011101000\n";
        assert_eq!(parse(text).unwrap(), vec![1, 0xE8]);
        assert!(parse("01\nxyz\n").unwrap_err().contains("line 2"));
        assert!(parse(&"1".repeat(41)).is_err());
    }
}
