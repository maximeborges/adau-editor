# ADAU1701 (Sigma100) program words

The ADAU1701 runs one 40-bit instruction per program word, 1024 words per sample (at most 1016
instructions; SigmaStudio reports "Run out of MIPS" beyond that, and so do we). The field layout and
the instruction forms below were determined by analysing SigmaStudio's compiler for
interoperability and are implemented in `engine/src/word.rs` (field map) and `engine/src/asm.rs`
(assembler, allocators, disassembler). Both are checked byte-exact against SigmaStudio's own
programs.

## Field map

MSB (bit 39) to LSB (bit 0):

```text
[Data_Address:13][Coeff_Address:11][Reg_Destination:3][Mux_Control:4]
[Data_Addr_Offset_En:1][Coeff_Addr_Offset_En:1][Subtract:1]
[SkipOnCond:1][SwapOnCond:1][UpdateCond:1][Condition_Select:3]
```

| Field | Bits | Notes |
|---|---|---|
| `Data_Address` | 39..27 | data RAM address, or a special target (`digout`, `regout`, RAM constants) |
| `Coeff_Address` | 26..16 | coefficient address; named (parameter RAM) coefficient N is `512 + N` |
| `Reg_Destination` | 15..13 | `out`=0, `accum0`=1, `accum1`=2, `accum2`=3, `dbreg`=4, `xreg`=5, `yreg`=6, `data`=7 |
| `Mux_Control` | 12..9 | `0` (fresh accumulate)=0, `accum0`=1, `accum1`=2, `accum2`=3, `ser_port`=4, `acc0_and_xreg`=5, `acc0_or_xreg`=6, `acc0_xor_xreg`=7, `accum0_abs`=8, `accum0_shiftleft23`=9, `accum0_shiftright23`=10, `db`=11 |
| `Data_Addr_Offset_En` | 8 | set by `use_yreg_offset` |
| `Coeff_Addr_Offset_En` | 7 | set by `use_xreg_offset` |
| `Subtract` | 6 | `-` instead of `+` in a MAC |
| `SkipOnCond`, `SwapOnCond`, `UpdateCond` | 5, 4, 3 | `skip`, `swap`, `ucr` options |
| `Condition_Select` | 2..0 | 1 on every real instruction (a NOP is all zeros except this field) |

The "sub-op bytes" that show up when you look at raw program words in hex (`E8`, `E2`, `22`, `34`,
`20`, …) are not opcodes: they are combinations of `Reg_Destination`, `Mux_Control` and the flag bits.
For example `000000E801` is `data[0] = ser_port` (`Reg_Destination` 7, `Mux_Control` 4).

## Instruction forms

The assembler tokenizes an IR line around `+ - * =` and dispatches on its shape:

- **MAC**: `dest = [0|accN] ± coeff[C] * data[D] [, options]`. `update_slew` adds 64 to the
  coefficient address (slew coefficients live 64 words above their target); `ucr`, `skip`, `swap`
  and the `acc0_*` options set the condition bits.
- **Store**: `data[D] = src [skip|swap] [cond]`: `Reg_Destination` 7, `Mux_Control` = `src`.
- **NOP**: `nop`.
- **Outputs**: `digout[n] = src` targets data address `8165 + n`; `regout[NAME] = src` targets
  `INTFACE_0..7` = 8144..8151, `GPIO_0..11` = 8152..8163, `GPIO_ALL` = 8164.
- **Index registers**: `xreg = coeff[..]` (`Reg_Destination` 5) and `yreg = data[..]`
  (`Reg_Destination` 6). `xreg` indexes data RAM and `yreg` indexes coefficient memory; the
  crossed forms are errors in SigmaStudio and in our assembler.
- `coeff[..] = …` stores have no Sigma100 form and are rejected.

## Memory map and constants

- Program: 1024 words. Data RAM: 2048 words (circular: the base moves by one word every sample).
  Coefficient memory: ROM + 1024 words of parameter RAM at coefficient addresses 512..1535.
- RAM constants (data addresses): `one` = 8190, `zero` = 8189, `xreg` = 8188, `2m23` = 8191,
  `ext_mem` = 8187.
- ROM constants (coefficient addresses): `sin_0..259` = 0..259, `2_pow_p4..p0` = 260..264,
  `2_pow_m1..m23` = 265..287 (plus the upper `2_pow_*` / `sin_*` tables), `INTFACE_0..7` =
  1536..1543, `GPIO_0..11` = 1544..1555, `GPIO_ALL` = 1556, `AUX_ADC_0..3` = 1557..1560,
  `yreg` = 2047.
- The control port reads parameter RAM at addresses `0x0000..0x03FF`; `AUX_ADC_n` and `GPIO_n`
  sit above that range and can't be read directly (see [RECOVERY.md](../RECOVERY.md)).

`asm::SymTab::with_constants` holds the full tables.
