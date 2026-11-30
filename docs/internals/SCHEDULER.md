# The Sigma100 compiler: an assembler and a bump allocator

SigmaStudio's ADAU1701 compiler (`Sigma100Compiler`) was analysed for interoperability; this page
describes the behaviour `engine/src/asm.rs` and `engine/src/compile.rs` reproduce. The instruction
word itself is described in [ISA.md](ISA.md).

## The compiler does not schedule

It is a deterministic two-pass **assembler + linear bump allocator**. It never reorders
instructions and never inserts NOPs: lines are emitted in input order, one 40-bit word each, and the
program is padded with NOPs to 1024 words. The pipeline checks ("Insert nop between MAC and RAM
write" and similar) only report errors; a violating program fails to compile rather than being
fixed.

So the interleaving and NOP placement visible in compiled programs come from upstream: each cell's
code generator (its `get_Code`) and the order cells are concatenated in. Reproducing SigmaStudio
byte-for-byte therefore means reproducing the cell templates (`engine/templates/*.ir`,
`engine/src/catalog*.rs`) and the cell order, which is what `compile::compile_ic` does.

## Pipeline

1. **Reformat**: strip comments (including `/*` lines), tabs and `;`; map net ports to shared
   variable names (an output and the inputs it feeds get one linked address); expand `@inst`
   (per-cell ordinal), `@param` and `@auto_coeff`.
2. **Classify** each line as executable (kept in order), a data declaration (`#define_data`,
   `#define_nonmodulo_data`, `#set_shiftreg_len`, `#auto = auto + N`) or a coefficient declaration
   (`#define_spi_coeff`, `#increment_autocoeff N`).
3. **Merge nets** (`RemoveDuplicates_Opt`): every declaration of the same net competes for
   ownership; see "Net ownership" in [ARCHITECTURE.md](ARCHITECTURE.md#full-ic-compile-rules).
4. **Allocate** coefficient and data addresses, then **encode** each executable line.

## Address allocation

Three independent linear bump allocators, in declaration order (= cell emission order):

- **Coefficients / parameter RAM**: counter from 0; `#define_spi_coeff NAME` gives
  `NAME = 512 + n` and increments; `#increment_autocoeff N` reserves N words (the tail of the
  preceding coefficient's table). `spi_map.dat` lists `address − 512`. Named coefficients are
  therefore packed contiguously per cell, in emission order.
- **Data RAM, modulo** (`#define_data … auto`) and **non-modulo** (`#define_nonmodulo_data`): two
  counters; `#auto = auto + N` / `#set_shiftreg_len` reserve runs (delay lines, shift registers).
  Total data use = modulo + non-modulo; more than 2048 words is an error.

`asm::alloc_coeffs` and `asm::alloc_data` implement these; `asm::assemble` pads to 1024 words.

## Cell order

SigmaStudio's link pass (`LinkWnd.DoLinking`) decides the order cells reach the compiler:
input-less sources in document order, then rounds following links in document order (junctions
consume a round). `engine/src/dspproj/mod.rs` (`emission_order`) ports it for `.dspproj` import.

The editor's native projects use a **stable topological sort** of the document
(`App::emission_order`, `editor/src/switch.rs`): of the cells whose drivers are all emitted, the
earliest in document order goes next (a Switch / Case's selector and muxes come after everything
nested in it). A document already in flow order, such as every imported project, compiles in its own
order; an out-of-order one (cells added after their readers) no longer reads a net before its
producer writes it this sample. This is deliberately not SigmaStudio's round-by-round pass, which
reorders valid documents.

Feedback loops are broken at the earliest step, in document order, whose drivers outside the loop
are all emitted (Tarjan SCCs); every wire that then reads the previous sample is reported
(`App::flow_order().1`, a note on the block).

## Pipeline hazards

The core is pipelined: some results are not visible to the very next instruction. SigmaStudio
does not schedule around this; its `PipeLineViolations` routine checks the assembled stream and
fails the compile ("Insert nop between …"), and the cell code carries the NOPs that keep it legal.
`engine/src/hazard.rs` re-expresses those rules over decoded words (`hazard::check`), so code the
editor generates is held to the same contract. The rules were determined by analysing SigmaStudio
for interoperability.

How SigmaStudio applies them, and therefore how `check` does:

- Over the whole program in emission order, across cell boundaries and the IC input/output code,
  before the NOP padding.
- Instructions are classified by destination: MAC (`accum0..2`, `dbreg`), `xreg` / `yreg` load,
  data-RAM write (`data[…] = …`), or neither (NOP, `digout`, `regout`). Every other fact comes from
  the word itself, so a word-level check is the same check.
- "Conditional" is SigmaStudio's own test: the low six bits (skip, swap, ucr, condition select),
  read as a decimal string, are greater than 1, i.e. any flag, or a condition other than
  `acc0_gte_0` / the default `acc0_gte_acc1`.

| Rule (`hazard::Rule`) | Flags | Clears with | What it protects (inferred) |
|---|---|---|---|
| `MacThenTwoRamWrites` | a MAC, then data-RAM writes in both of the next two words | a NOP before either write | the store path after a MAC: one store right after it is the normal pattern, two are not |
| `SlewUpdates` | two `update_slew` MACs exactly 2 words apart (distance 1 is not checked) | distance ≥ 3 | the coefficient-slew update hardware (AD1940 cells only; never on an ADAU1701) |
| `XregLoadThenOffset` | `xreg = coeff[…]`, then `data[… + xreg]` in the next word | distance ≥ 2 | address generation reading `xreg` before the load lands |
| `YregLoadThenOffset` | `yreg = data[…]`, then `coeff[… + yreg]` in the next word | distance ≥ 2 | the same for `yreg` (a plain `coeff[yreg]` right after the load is allowed and common) |
| `ConditionalWriteThenSameAddress` | a conditional data-RAM write, then any instruction with the same data address | distance ≥ 2 | a read of a word whose conditional write hasn't committed |
| `UcrMacThenConditionalWrite` | a MAC with `ucr`, then a `skip` / `swap` data-RAM write | distance ≥ 2 | condition flags not yet updated |
| `MacThenAbs` | a MAC, then any instruction whose mux selects `accum0_abs` | distance ≥ 2 | `accum0_abs` derived from an accumulator not yet updated |

`update_slew` is a text flag in SigmaStudio; in a word it shows as the MAC's coefficient address
moved 64 up into the slew-coefficient window (allocated from 1536), which `hazard::is_slew_update`
recognises.

`check` is never weaker than SigmaStudio and only slightly stricter at the edges: SigmaStudio's
three-word window never applies `MacThenAbs` to the last real instruction. Its other check,
`ArchecturalViolations`, is about operand forms that an assembled word cannot express (`xreg`
loaded from data RAM, `yreg` from coefficients, `coeff[… + xreg]`, `data[… + yreg]`, data-to-data
moves, coefficient writes); `asm::encode_line` refuses the same forms.

**Where it's enforced.** `compile::compile_ic` (and so the optimiser, which compiles through it)
returns an error naming the cell(s) when the program breaks a rule, as SigmaStudio fails the
compile. This never changes a program SigmaStudio accepts:

- every program SigmaStudio compiled in the oracle corpus (306 programs: every per-cell, grown,
  unwired and fan-out oracle, the chains, the `.dspproj` imports, the reference EEPROM image) is
  clean (`engine/tests/hazards.rs`);
- everything this compiler and the optimiser generate around the cell code (crossovers, multi-band
  EQ, delays, grown cells, aux-ADC / GPIO inputs, the editor's examples) is clean
  (`hazard::own_code` test; the editor's example and demo tests compile through the check);
- the only cells it refuses alone between input and output are the two SigmaStudio refuses there
  with the same messages: `MonoEnvelopeAccuratePeakExtDecayAlg` (a MAC then two writes inside the
  cell) and `SoftClipTanAlg` (its last word is a conditional write to its output, which the output
  read straight after breaks; `SoftClipTanAlgFullRange` is the same code with the fixing `nop`).
  `SoftClipTanAlg` still compiles where the next instruction doesn't touch its output.

`bin/dis` marks violating words with `!!`.

**Which NOPs are load-bearing.** Deleting each NOP of each oracle program in turn (and padding the
end) shows which ones the rules need: 794 of the 1837 NOPs in the 306 programs. The snapshot,
per program and rule, is `engine/tests/snapshots/nop_deletion.txt`; `MacThenTwoRamWrites` accounts
for most of them (482), then `ConditionalWriteThenSameAddress` (128) and `YregLoadThenOffset` (127).

**Removing the others.** Optimised mode can delete every NOP the rules don't need (opt-in,
`hazard::redundant_nops`, [OPTIMISER.md](OPTIMISER.md#nop-elision-opt-in)). Applied to a whole
program at once, which is stricter than deleting each NOP alone: over the oracle schematics it
removes 279 of the 1037 cell-code NOPs (`engine/tests/snapshots/nop_elision.txt`).

**Not yet confirmed on hardware.** These are SigmaStudio's rules; whether the silicon needs
exactly these gaps (and no others) has not been measured. The simulator does not model hazards
([SIMULATOR.md](SIMULATOR.md)). The board tests that would confirm each rule are in
[HARDWARE-TEST-PLAN.md](../HARDWARE-TEST-PLAN.md#9-pipeline-rules).
