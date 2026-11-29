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
