//! Pipeline-hazard checker for assembled ADAU1701 programs.
//!
//! SigmaStudio's ADAU1701 compiler never reorders instructions or inserts NOPs (see
//! `docs/internals/SCHEDULER.md`): the NOPs in a compiled program come from the cell code, and the
//! compiler's `PipeLineViolations` routine only *rejects* a program whose instruction stream breaks
//! one of the core's pipeline rules ("Insert nop between …"). [`check`] re-expresses those rules
//! over decoded 40-bit words (rule behaviour determined by analysing SigmaStudio for
//! interoperability), so code we generate ourselves can be held to the same contract.
//!
//! What SigmaStudio checks, and how it maps onto words:
//!
//! - It classifies each instruction by its destination (the encoded `Reg_Destination` field:
//!   1–4 = MAC into an accumulator / `dbreg`, 5 = `xreg` load, 6 = `yreg` load, 7 = data-RAM
//!   write, 0 = NOP / `digout` / `regout`) and reads every other fact it uses straight from the
//!   word it encodes (data address, mux, offset enables, condition bits), so a word-level check is
//!   the same check.
//! - It runs over the whole concatenated program in emission order, across cell boundaries and the
//!   IC input/output code, before NOP padding.
//! - `update_slew` is a textual flag in SigmaStudio; its encoding is the MAC's coefficient address
//!   moved 64 words up into the slew-coefficient window (`#define_spi_slew_coeff` allocates from
//!   1536), which is what [`is_slew_update`] recognises. No ADAU1701 cell uses it (the slew gains
//!   are AD1940-only), so the rule exists for completeness.
//!
//! The checker is slightly stricter than SigmaStudio at the edges, never weaker: SigmaStudio only
//! starts checking once three instructions are in its window, so it never applies the two-word
//! [`Rule::MacThenAbs`] to the program's last instruction; [`check`] looks at every adjacent pair.
//! SigmaStudio also checks before padding, so pass only the assembled instructions to match it
//! exactly (`compile_ic` does); with the padding included, the only extra finding possible is a
//! conditional write to data address 0 as the last instruction (the padding NOP has address 0).
//!
//! SigmaStudio's `ArchecturalViolations` (operand-form rules such as "xreg can only be loaded from
//! coefficient memory") are checked on the IR text by the assembler (`asm::encode_line`); they
//! describe forms an assembled word cannot express, so they have no word-level counterpart here.
//!
//! [`redundant_nops`] uses the same rules the other way round: which NOPs a program can lose (the
//! Optimised mode's opt-in NOP elision, `docs/internals/OPTIMISER.md`).
//!
//! The minimal distances below are SigmaStudio's; whether the silicon needs exactly these gaps (no
//! more, no fewer) is not yet confirmed on a board (see `docs/HARDWARE-TEST-PLAN.md`).

use crate::word::{mux, reg_dest, Word};
use std::fmt;

/// One of SigmaStudio's pipeline rules (all from its `PipeLineViolations` routine).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Rule {
    /// A MAC followed by data-RAM writes in *both* of the next two slots. One write straight after
    /// a MAC (`accum0 = …; data[x] = accum0`) is the normal store pattern and is fine; a second
    /// back-to-back write needs a NOP between the MAC and the writes.
    MacThenTwoRamWrites,
    /// Two `update_slew` MACs exactly two words apart. SigmaStudio only checks this distance
    /// (adjacent slew updates are not flagged).
    SlewUpdates,
    /// An `xreg = coeff[…]` load directly followed by an instruction addressing
    /// `data[… + xreg]`.
    XregLoadThenOffset,
    /// A `yreg = data[…]` load directly followed by an instruction addressing
    /// `coeff[… + yreg]`.
    YregLoadThenOffset,
    /// A conditional data-RAM write (skip / swap / a condition other than the default) directly
    /// followed by an instruction with the same data address.
    ConditionalWriteThenSameAddress,
    /// A MAC that updates the condition flags (`ucr`) directly followed by a conditional
    /// (`skip` / `swap`) data-RAM write.
    UcrMacThenConditionalWrite,
    /// A MAC directly followed by an instruction whose mux selects `accum0_abs`.
    MacThenAbs,
}

impl Rule {
    /// Every rule, in [`Ord`] order.
    pub const ALL: [Rule; 7] = [
        Rule::MacThenTwoRamWrites,
        Rule::SlewUpdates,
        Rule::XregLoadThenOffset,
        Rule::YregLoadThenOffset,
        Rule::ConditionalWriteThenSameAddress,
        Rule::UcrMacThenConditionalWrite,
        Rule::MacThenAbs,
    ];

    /// The smallest distance, in words, from the earlier instruction ([`Violation::earlier`]) to
    /// the flagged one ([`Violation::index`]) that satisfies the rule.
    pub fn min_distance(self) -> usize {
        match self {
            Rule::SlewUpdates => 3,
            _ => 2,
        }
    }

    /// Short stable identifier (used in snapshots and `dis` annotations).
    pub fn id(self) -> &'static str {
        match self {
            Rule::MacThenTwoRamWrites => "mac-write-write",
            Rule::SlewUpdates => "slew-slew",
            Rule::XregLoadThenOffset => "xreg-load-offset",
            Rule::YregLoadThenOffset => "yreg-load-offset",
            Rule::ConditionalWriteThenSameAddress => "cond-write-same-addr",
            Rule::UcrMacThenConditionalWrite => "ucr-mac-cond-write",
            Rule::MacThenAbs => "mac-abs",
        }
    }

    /// What the fix is, in the words of SigmaStudio's error message.
    pub fn advice(self) -> &'static str {
        match self {
            Rule::MacThenTwoRamWrites => "insert a nop between the MAC and the RAM writes",
            Rule::SlewUpdates => "insert another nop between the two slew updates",
            Rule::XregLoadThenOffset => "insert a nop between the xreg load and the xreg-offset access",
            Rule::YregLoadThenOffset => "insert a nop between the yreg load and the yreg-offset access",
            Rule::ConditionalWriteThenSameAddress => {
                "insert a nop between the conditional data-RAM write and the next access to that address"
            }
            Rule::UcrMacThenConditionalWrite => {
                "insert a nop between the condition-updating MAC and the conditional RAM write"
            }
            Rule::MacThenAbs => "insert a nop between the MAC and the accum0_abs read",
        }
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.id())
    }
}

/// One pipeline-rule violation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    /// The flagged word: a NOP inserted directly before it clears the violation.
    pub index: usize,
    /// The earlier word it conflicts with (the MAC, load or write that is still in flight).
    pub earlier: usize,
    /// Which rule.
    pub rule: Rule,
    /// Required distance `index - earlier` ([`Rule::min_distance`]); the program has less.
    pub min_distance: usize,
    /// Human-readable description.
    pub message: String,
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "word {}: {}", self.index, self.message)
    }
}

/// The SigmaStudio instruction classes the rules talk about.
#[derive(Copy, Clone)]
struct Class {
    w: Word,
}

impl Class {
    fn new(word: u64) -> Class {
        Class { w: Word::decode(word) }
    }
    /// `accumN = …` / `dbreg = …` (SigmaStudio's `macInst`).
    fn mac(self) -> bool {
        (reg_dest::ACCUM0..=reg_dest::DBREG).contains(&self.w.reg_dest)
    }
    /// `data[…] = …` (SigmaStudio's `ramWrite`).
    fn ram_write(self) -> bool {
        self.w.reg_dest == reg_dest::DATA
    }
    /// `data[… + xreg]`. SigmaStudio's encoder writes this flag into the bit our `Word` calls
    /// `coeff_off_en` (its `Coeff_Address_Offset_Enable` slot).
    fn xreg_offset(self) -> bool {
        self.w.coeff_off_en == 1
    }
    /// `coeff[… + yreg]`, in the bit our `Word` calls `data_off_en`.
    fn yreg_offset(self) -> bool {
        self.w.data_off_en == 1
    }
    /// SigmaStudio reads the low six bits (skip, swap, ucr, condition select) as a *decimal*
    /// string and tests `> 1`: so anything but `000000` / `000001` (no flags, condition 0 or the
    /// default 1) counts as conditional.
    fn conditional(self) -> bool {
        (self.w.encode() & 0x3F) > 1
    }
    fn skip_or_swap(self) -> bool {
        self.w.skip_on_cond == 1 || self.w.swap_on_cond == 1
    }
    fn ucr(self) -> bool {
        self.w.update_cond == 1
    }
    fn abs(self) -> bool {
        self.w.mux == mux::ACCUM0_ABS
    }
}

/// First coefficient address of an `update_slew` MAC: the slew-coefficient window (1536) plus the
/// 64 that SigmaStudio's `Mult_Accum` adds for `update_slew`.
const SLEW_UPDATE_BASE: u16 = 1536 + 64;
/// `coeff[yreg]`: the yreg-indirect address, not a slew coefficient.
const COEFF_YREG: u16 = 2047;

/// Whether `word` is an `update_slew` MAC (see the module docs).
pub fn is_slew_update(word: u64) -> bool {
    let c = Class::new(word);
    c.mac() && (SLEW_UPDATE_BASE..COEFF_YREG).contains(&c.w.coeff_addr)
}

/// Check a program (assembled 40-bit words, in execution order, padding included or not) against
/// SigmaStudio's pipeline rules. Returns every violation, ordered by flagged word then rule.
pub fn check(program: &[u64]) -> Vec<Violation> {
    let cls: Vec<Class> = program.iter().map(|&w| Class::new(w)).collect();
    let mut out = Vec::new();
    let mut flag = |earlier: usize, index: usize, rule: Rule| {
        let message = format!("{} (word {earlier} → word {index}): {}", rule.id(), rule.advice());
        out.push(Violation { index, earlier, rule, min_distance: rule.min_distance(), message });
    };
    for i in 0..cls.len() {
        let a = cls[i];
        // Three-word window (`PipeLineViolations` on its sliding block).
        if let (Some(&b), Some(&c)) = (cls.get(i + 1), cls.get(i + 2)) {
            if a.mac() && b.ram_write() && c.ram_write() {
                flag(i, i + 1, Rule::MacThenTwoRamWrites);
            }
            if is_slew_update(program[i]) && is_slew_update(program[i + 2]) {
                flag(i, i + 2, Rule::SlewUpdates);
            }
        }
        let Some(&b) = cls.get(i + 1) else { continue };
        if a.w.reg_dest == reg_dest::XREG && b.xreg_offset() {
            flag(i, i + 1, Rule::XregLoadThenOffset);
        }
        if a.w.reg_dest == reg_dest::YREG && b.yreg_offset() {
            flag(i, i + 1, Rule::YregLoadThenOffset);
        }
        if a.ram_write() && a.conditional() && a.w.data_addr == b.w.data_addr {
            flag(i, i + 1, Rule::ConditionalWriteThenSameAddress);
        }
        if a.ucr() && a.mac() && b.skip_or_swap() && b.ram_write() {
            flag(i, i + 1, Rule::UcrMacThenConditionalWrite);
        }
        if a.mac() && b.abs() {
            flag(i, i + 1, Rule::MacThenAbs);
        }
    }
    out.sort_by_key(|v| (v.index, v.rule));
    out
}

/// The NOP word (`nop`: condition select 1, everything else 0), as the assembler emits it.
pub const NOP: u64 = 0x00_0000_0001;

/// The NOPs of `program` that can all be deleted without breaking a rule: indices into `program`,
/// ascending. `keep(i)` pins NOP `i` (it is never offered for deletion).
///
/// One greedy pass in program order. The program built so far (the kept prefix followed by the
/// untouched rest) stays clean at every step: a NOP is dropped only when the words that become
/// neighbours across the gap (the two kept words before it, the two original words after it)
/// break no rule. Every rule spans at most three consecutive words, so any violation the deletion
/// could create lies inside that window; and a violation inside the window that does not cross
/// the gap was already in the program. So when `program` is clean the result is clean, and when
/// it is not, no deletion adds a violation (an existing one only makes the pass more cautious).
/// Linear time, deterministic. Within a run of NOPs it keeps as few as the rules need; across runs
/// it is first-come (a NOP kept earlier is never revisited), which is not proven minimal.
pub fn redundant_nops(program: &[u64], keep: impl Fn(usize) -> bool) -> Vec<usize> {
    let mut kept: Vec<u64> = Vec::with_capacity(program.len());
    let mut removed = Vec::new();
    for (i, &w) in program.iter().enumerate() {
        if w == NOP && !keep(i) {
            let window: Vec<u64> = kept[kept.len().saturating_sub(2)..]
                .iter()
                .chain(program[i + 1..].iter().take(2))
                .copied()
                .collect();
            if check(&window).is_empty() {
                removed.push(i);
                continue;
            }
        }
        kept.push(w);
    }
    removed
}

/// A compile error listing `violations` (empty string when there are none), as the compiler
/// reports it.
pub fn describe(violations: &[Violation]) -> String {
    let mut s = String::new();
    for v in violations {
        if !s.is_empty() {
            s.push('\n');
        }
        s.push_str(&v.to_string());
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asm::{encode_line, SymTab};

    fn prog(lines: &[&str]) -> Vec<u64> {
        let s = SymTab::with_constants();
        lines.iter().map(|l| encode_line(l, &s).unwrap_or_else(|e| panic!("`{l}`: {e}"))).collect()
    }

    fn rules(lines: &[&str]) -> Vec<(usize, Rule)> {
        check(&prog(lines)).into_iter().map(|v| (v.index, v.rule)).collect()
    }

    const MAC: &str = "accum0 = 0 + coeff[2_POW_P0]*data[3]";
    const NOP: &str = "nop";

    #[test]
    fn mac_then_two_writes() {
        assert_eq!(rules(&[MAC, "data[5] = accum0", "data[6] = accum0"]), [(1, Rule::MacThenTwoRamWrites)]);
        // One NOP between MAC and the writes, or between the writes, clears it.
        assert!(rules(&[MAC, NOP, "data[5] = accum0", "data[6] = accum0"]).is_empty());
        assert!(rules(&[MAC, "data[5] = accum0", NOP, "data[6] = accum0"]).is_empty());
        // A single store after a MAC is the normal pattern.
        assert!(rules(&[MAC, "data[5] = accum0", MAC, "data[6] = accum0"]).is_empty());
        // Outputs aren't data-RAM writes.
        assert!(rules(&[MAC, "data[5] = accum0", "digout[8] = accum0"]).is_empty());
    }

    #[test]
    fn slew_updates_two_apart() {
        // update_slew lands in the slew window: coeff 1536 + 64.
        let slew = "accum0 = 0 + coeff[1536]*data[3], update_slew";
        assert!(is_slew_update(prog(&[slew])[0]));
        assert!(!is_slew_update(prog(&["accum0 = 0 + coeff[yreg]*data[3]"])[0]));
        assert_eq!(rules(&[slew, "data[4] = accum0", slew]), [(2, Rule::SlewUpdates)]);
        assert!(rules(&[slew, "data[4] = accum0", NOP, slew]).is_empty());
        // SigmaStudio only looks at distance 2.
        assert!(rules(&[slew, slew]).is_empty());
    }

    #[test]
    fn xreg_load_then_offset() {
        let load = "xreg = coeff[600]";
        for user in
            ["accum0 = 0 + coeff[600]*data[10 + xreg]", "data[10 + xreg] = accum0", "yreg = data[10 + xreg]"]
        {
            assert_eq!(rules(&[load, user]), [(1, Rule::XregLoadThenOffset)], "{user}");
            assert!(rules(&[load, NOP, user]).is_empty(), "{user}");
        }
        // `data[xreg]` is the fixed xreg address (8188), not an offset access.
        assert!(rules(&[load, "accum0 = 0 + coeff[600]*data[xreg]"]).is_empty());
    }

    #[test]
    fn yreg_load_then_offset() {
        let load = "yreg = data[7]";
        let user = "accum0 = 0 + coeff[600 + yreg]*data[3]";
        assert_eq!(rules(&[load, user]), [(1, Rule::YregLoadThenOffset)]);
        assert!(rules(&[load, NOP, user]).is_empty());
        // Plain `coeff[yreg]` straight after the load is allowed (the cell templates rely on it).
        assert!(rules(&[load, "accum0 = 0 + coeff[yreg]*data[3]"]).is_empty());
        assert!(rules(&["xreg = coeff[600]", user]).is_empty());
    }

    #[test]
    fn conditional_write_then_same_address() {
        for w in ["data[9] = accum0, skip", "data[9] = accum0, swap", "data[9] = accum0, acc0_gt_0"] {
            assert_eq!(
                rules(&[w, "accum0 = 0 + coeff[600]*data[9]"]),
                [(1, Rule::ConditionalWriteThenSameAddress)]
            );
            assert!(rules(&[w, NOP, "accum0 = 0 + coeff[600]*data[9]"]).is_empty());
            assert!(rules(&[w, "accum0 = 0 + coeff[600]*data[8]"]).is_empty());
        }
        // Unconditional (default condition 1, or condition 0 without flags) is fine.
        assert!(rules(&["data[9] = accum0", "accum0 = 0 + coeff[600]*data[9]"]).is_empty());
        assert!(rules(&["data[9] = accum0, acc0_gte_0", "accum0 = 0 + coeff[600]*data[9]"]).is_empty());
    }

    #[test]
    fn ucr_mac_then_conditional_write() {
        let ucr = "accum0 = 0 + coeff[600]*data[3], ucr";
        assert_eq!(rules(&[ucr, "data[9] = accum0, skip"]), [(1, Rule::UcrMacThenConditionalWrite)]);
        assert_eq!(rules(&[ucr, "data[9] = accum1, swap"]), [(1, Rule::UcrMacThenConditionalWrite)]);
        assert!(rules(&[ucr, NOP, "data[9] = accum0, skip"]).is_empty());
        assert!(rules(&[ucr, "data[9] = accum0"]).is_empty());
        assert!(rules(&[MAC, "data[9] = accum0, skip"]).is_empty());
    }

    #[test]
    fn mac_then_abs() {
        assert_eq!(rules(&[MAC, "data[9] = accum0_abs"]), [(1, Rule::MacThenAbs)]);
        assert_eq!(rules(&[MAC, "digout[8] = accum0_abs"]), [(1, Rule::MacThenAbs)]);
        assert_eq!(rules(&[MAC, "accum0 = accum0_abs + coeff[600]*data[3]"]), [(1, Rule::MacThenAbs)]);
        assert!(rules(&[MAC, NOP, "data[9] = accum0_abs"]).is_empty());
        assert!(rules(&["data[8] = accum0", "data[9] = accum0_abs"]).is_empty());
    }

    #[test]
    fn violation_fields() {
        let v = &check(&prog(&["xreg = coeff[600]", "data[10 + xreg] = accum0"]))[0];
        assert_eq!((v.earlier, v.index, v.min_distance), (0, 1, 2));
        assert!(v.message.contains("xreg"));
        assert!(describe(std::slice::from_ref(v)).starts_with("word 1:"));
        assert!(check(&[]).is_empty() && check(&prog(&[MAC])).is_empty());
    }

    /// `lines` with the redundant NOPs deleted (and checked clean), as IR text.
    fn elided(lines: &[&str]) -> Vec<String> {
        let words = prog(lines);
        let gone = redundant_nops(&words, |_| false);
        let out: Vec<u64> =
            words.iter().enumerate().filter(|(i, _)| !gone.contains(i)).map(|(_, &w)| w).collect();
        assert!(check(&out).is_empty(), "{lines:?}");
        out.iter().map(|&w| crate::asm::disassemble_word(w)).collect()
    }

    fn ir(lines: &[&str]) -> Vec<String> {
        prog(lines).iter().map(|&w| crate::asm::disassemble_word(w)).collect()
    }

    /// At each rule's boundary: the NOP the rule needs stays, a NOP it doesn't need goes.
    #[test]
    fn elision_keeps_exactly_the_load_bearing_nops() {
        let (w1, w2) = ("data[5] = accum0", "data[6] = accum0");
        let slew = "accum0 = 0 + coeff[1536]*data[3], update_slew";
        let cases: &[(&[&str], &[&str])] = &[
            // mac-write-write: kept before two writes; one of two NOPs, or before a single write, goes.
            (&[MAC, NOP, w1, w2], &[MAC, NOP, w1, w2]),
            (&[MAC, NOP, NOP, w1, w2], &[MAC, NOP, w1, w2]),
            (&[MAC, NOP, w1, MAC], &[MAC, w1, MAC]),
            // Across runs: the first NOP goes, so the second becomes the load-bearing one.
            (&[MAC, NOP, w1, NOP, w2], &[MAC, w1, NOP, w2]),
            // slew-slew: distance 3 needed, distance 2 is the violation.
            (&[slew, w1, NOP, slew], &[slew, w1, NOP, slew]),
            (&[slew, w1, NOP, NOP, slew], &[slew, w1, NOP, slew]),
            // xreg / yreg load then offset access.
            (
                &["xreg = coeff[600]", NOP, "data[10 + xreg] = accum0"],
                &["xreg = coeff[600]", NOP, "data[10 + xreg] = accum0"],
            ),
            (&["xreg = coeff[600]", NOP, "data[10] = accum0"], &["xreg = coeff[600]", "data[10] = accum0"]),
            (
                &["yreg = data[7]", NOP, "accum0 = 0 + coeff[600 + yreg]*data[3]"],
                &["yreg = data[7]", NOP, "accum0 = 0 + coeff[600 + yreg]*data[3]"],
            ),
            (
                &["yreg = data[7]", NOP, "accum0 = 0 + coeff[yreg]*data[3]"],
                &["yreg = data[7]", "accum0 = 0 + coeff[yreg]*data[3]"],
            ),
            // Conditional write then the same / another address.
            (
                &["data[9] = accum0, skip", NOP, "accum0 = 0 + coeff[600]*data[9]"],
                &["data[9] = accum0, skip", NOP, "accum0 = 0 + coeff[600]*data[9]"],
            ),
            (
                &["data[9] = accum0, skip", NOP, "accum0 = 0 + coeff[600]*data[8]"],
                &["data[9] = accum0, skip", "accum0 = 0 + coeff[600]*data[8]"],
            ),
            // ucr MAC then a conditional / plain write.
            (
                &["accum0 = 0 + coeff[600]*data[3], ucr", NOP, "data[9] = accum0, skip"],
                &["accum0 = 0 + coeff[600]*data[3], ucr", NOP, "data[9] = accum0, skip"],
            ),
            (
                &["accum0 = 0 + coeff[600]*data[3], ucr", NOP, "data[9] = accum0"],
                &["accum0 = 0 + coeff[600]*data[3], ucr", "data[9] = accum0"],
            ),
            // MAC then accum0_abs; a store then accum0_abs is fine.
            (&[MAC, NOP, "data[9] = accum0_abs"], &[MAC, NOP, "data[9] = accum0_abs"]),
            (&[w1, NOP, "data[9] = accum0_abs"], &[w1, "data[9] = accum0_abs"]),
            // Leading / trailing NOPs.
            (&[NOP, MAC, NOP], &[MAC]),
        ];
        for (input, want) in cases {
            assert_eq!(elided(input), ir(want), "{input:?}");
        }
    }

    #[test]
    fn elision_respects_pinned_nops_and_never_adds_a_violation() {
        let words = prog(&[NOP, "data[5] = ser_port", NOP, MAC]);
        assert_eq!(redundant_nops(&words, |i| i == 0), [2]);
        // A program that is already broken stays no worse: a NOP whose window sees the break is kept.
        let broken =
            prog(&["data[9] = accum0, skip", "accum0 = 0 + coeff[600]*data[9]", NOP, "data[7] = accum0"]);
        assert_eq!(redundant_nops(&broken, |_| false), Vec::<usize>::new());
        assert!(redundant_nops(&[], |_| false).is_empty());
    }
}

#[cfg(test)]
mod own_code {
    use crate::support::{initial_repeat, probe_schematic_at, MULTIBAND_EQ_CLASS};
    use crate::{catalog, compile, optimise};

    /// Every cell our compiler builds, alone between the IC input and outputs, at several unit
    /// counts, in both compiler modes: the generated bodies (crossovers, multi-band EQ, delays,
    /// grown cells, aux-ADC / GPIO inputs) and the optimiser's rewrites must never break a pipeline
    /// rule. The only programs that do are the two whose SigmaStudio code SigmaStudio itself refuses
    /// in this wiring (its `error.dat` in the oracle corpus says "Insert nop …"):
    /// - `MonoEnvelopeAccuratePeakExtDecayAlg`: a MAC followed by two data writes, inside the cell;
    /// - `SoftClipTanAlg`: its last word is a conditional write to its output, and the output read
    ///   comes straight after (`SoftClipTanAlgFullRange` is the same code plus the fixing `nop`).
    #[test]
    fn generated_code_is_hazard_free() {
        let mut classes: Vec<String> = catalog::all().map(|c| c.name).collect();
        classes.extend(
            [MULTIBAND_EQ_CLASS, compile::AUX_ADC_INPUT_CLASS, compile::GPIO_INPUT_CLASS].map(String::from),
        );
        let (mut compiled, mut refused) = (0, std::collections::BTreeSet::new());
        for c in &classes {
            let repeats: Vec<u16> = match compile::repeat_bounds(c) {
                Some((lo, hi)) => {
                    let mut v: Vec<u16> = (lo..=hi.min(lo + 3)).chain([hi]).collect();
                    v.dedup();
                    v
                }
                None => vec![initial_repeat(c)],
            };
            for r in repeats {
                let ic = probe_schematic_at(c, r);
                for ic in [ic.clone(), optimise::optimise(&ic).0] {
                    match compile::compile_ic(&ic) {
                        Ok(p) => {
                            compiled += 1;
                            assert!(super::check(&p.program).is_empty(), "{c}@{r}");
                        }
                        Err(e) if e.contains("pipeline rules") => {
                            refused.insert(c.as_str());
                        }
                        Err(_) => {}
                    }
                }
            }
        }
        assert!(compiled > 1000, "{compiled} programs");
        assert_eq!(
            refused.into_iter().collect::<Vec<_>>(),
            ["MonoEnvelopeAccuratePeakExtDecayAlg", "SoftClipTanAlg"]
        );
    }
}

#[cfg(test)]
mod elision {
    use super::{check, NOP};
    use crate::schematic::Boundary;
    use crate::support::{initial_repeat, probe_schematic_at};
    use crate::{catalog, compile, optimise};

    /// Every cell alone between the IC input and outputs, as in `own_code`, compiled plain and with
    /// NOPs elided (SigmaStudio's code and the Optimised schematic): the elided program is clean,
    /// no longer, has the same instructions apart from NOPs, the same data / parameter layout and
    /// per-cell counts that add up; the IC input keeps its NOPs.
    #[test]
    fn elided_programs_keep_every_instruction_and_stay_clean() {
        let (mut programs, mut before, mut after) = (0, 0, 0);
        for c in catalog::all().map(|c| c.name) {
            let r = compile::repeat_bounds(&c).map_or_else(|| initial_repeat(&c), |(lo, _)| lo);
            let ic = probe_schematic_at(&c, r);
            for ic in [ic.clone(), optimise::optimise(&ic).0] {
                let Ok(a) = compile::compile_ic(&ic) else { continue };
                let (b, removed) = compile::compile_ic_elide_nops(&ic).unwrap();
                let len = |p: &compile::CompiledProgram| -> usize {
                    p.cell_cost.iter().map(|c| c.instructions as usize).sum()
                };
                let (la, lb) = (len(&a), len(&b));
                assert_eq!(la - lb, removed, "{c}");
                assert!(check(&b.program[..lb]).is_empty(), "{c}");
                assert!(b.program[lb..].iter().all(|&w| w == NOP), "{c}");
                let real = |p: &[u64]| p.iter().copied().filter(|&w| w != NOP).collect::<Vec<_>>();
                assert_eq!(real(&a.program), real(&b.program), "{c}");
                assert_eq!((&a.spi_map, &a.params, a.data_used), (&b.spi_map, &b.params, b.data_used), "{c}");
                // The input framing (`nop; data[a] = ser_port` per channel) is untouched.
                for (k, cell) in ic.cells.iter().enumerate() {
                    if matches!(cell.boundary, Some(Boundary::In { .. })) {
                        assert_eq!(a.cell_cost[k], b.cell_cost[k], "{c}");
                    }
                }
                programs += 1;
                before += a.program[..la].iter().filter(|&&w| w == NOP).count();
                after += b.program[..lb].iter().filter(|&&w| w == NOP).count();
            }
        }
        assert!(programs > 400, "{programs} programs");
        assert!(after < before, "{before} → {after} NOPs");
    }
}
