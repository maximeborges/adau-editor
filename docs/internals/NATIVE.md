# Native blocks (`engine/src/native/`)

Native blocks are cells with their own code generators, free to be more efficient than
SigmaStudio's cell code. Each one is checked against the SigmaStudio cells it replaces. The plan
and milestones are in [NATIVE-PLAN.md](NATIVE-PLAN.md).

## Model

- **Class**: `"Native.<Name>"` (`native::PREFIX`), e.g. `"Native.Gain"`. Everything keyed by class
  name (per-class instance ordinals, `spi_map` names, the cost report, later the editor's
  `Kind::Cell`) works unchanged.
- **Settings**: `CellInstance.native: Option<NativeBlock>` (serde default, so older files load
  with `None`). `NativeBlock` is an externally tagged enum (`{"Gain": {...}}`), one settings struct
  per block. Every struct is `#[serde(default)]`: fields added later load from older files with
  their defaults, unknown fields from newer files are ignored. Blocks with channels have an
  explicit `channels: u16`. `Ic::add_native(block)` places one.
- **Generator**: the `NativeGen` trait, reached through `NativeBlock::generator()`:

  | Method | What |
  |---|---|
  | `class` | the class name |
  | `pins` | pin labels (inputs, outputs) |
  | `body` | IR lines + pin layout (`native::Body`), or why the settings can't be built |
  | `coeff_values` | coefficient values in declaration order |
  | `structure_key` | names everything the program depends on |
  | `controls`, `control_value`, `set_control` | user-facing controls (`NativeControl`, the sibling of `params::Control`), each naming the coefficients it writes |
  | `reference` | the equivalent SigmaStudio cell graph (`native::Reference`) |

- **Registry**: `native::REGISTRY` maps each class to a default-settings constructor
  (`NativeBlock::default_for(class, channels)`, `native::classes()`).

## How it compiles

- `compile::cell_template` asks `native::cell_body` first: a native cell's body is parsed with
  `parse_named` and then linked, allocated and assembled like every other cell. A class that
  doesn't match its settings, or a `Native.*` cell without settings, is a compile error.
- Coefficient values come from `coeff_values()` (in `compile_ic`, next to the crossover's and the
  multi-band EQ's design values); `CellInstance.params` is ignored.
- **Pins**: named `I{k}_in` / `O{k}_out` (0-based `k`), and every native block numbers its inputs
  first, then its outputs (`P1..Pn` inputs, `Pn+1..` outputs), like the multi-channel crossover.
  `native::lower` relies on this.
- **Compiler modes** (`optimise::compile`):
  - **Compatible** compiles `native::lower(ic)`: every native cell replaced by its
    `reference()` cells, so a Compatible program only ever holds SigmaStudio's own, hardware-proven
    code. The reference cells take the native cell's place in emission order; the first keeps the
    native cell's id, the others get fresh ids above every existing one. Nets keep their order: a
    net from a native output starts at the reference pin that drives it, a native input fans out to
    the reference pins it feeds, then the references' internal nets follow. A design without native
    blocks is passed through untouched (no copy), so every oracle ratchet is unaffected.
  - **Optimised** compiles the generators; the existing rewrites keep applying to SigmaStudio cells
    and leave native cells alone (dead-code removal treats them like any cell).
- **`support`**: `pin_counts`, `coeff_names`, `schematic_pin` and `cell_status` take a native class
  with the channel count passed as `repeat` (as for multi-channel crossovers) and use the block's
  default settings. Settings other than `channels` change coefficient names (a linked gain has one
  coefficient), so callers that have the settings should use `compile::coeff_names(&cell)`.
- **Readback taps**: none yet. The first block with a tap (Meter tap, N10) adds a generator method
  and its hook in `compile::readback_out_pins`.

## Coefficient names (`spi_map`)

Coefficient names are an API (MCU code, `retune`), so the scheme is fixed
and snapshot-tested (`engine/tests/native_gain.rs::spi_map_names_are_stable`):

```
{Block}{ord}_{coeff}
```

- `Block` is the class without `Native.` (`Gain`); `ord` is the 1-based per-class ordinal in
  emission order, as SigmaStudio's `Text` (`Gain1940AlgNS1`); `coeff` is the name the generator
  declares.
- No instance number: generators declare names without `@inst` (the compiler still makes them
  instance-local internally), so a name doesn't change when a cell is added elsewhere in the design,
  only when another block of the same class is added before it.
- Per-channel coefficients end in `_ch{n}`, 1-based: `Gain2_gain_ch3`.
- Names are plain identifiers (letters, digits, `_`), usable as C macro suffixes.
- In Compatible mode the program holds the reference cells, so the names (and addresses) are
  SigmaStudio's (`Gain1940AlgNS1_2`). An MCU must use the map of the mode it was built against, as
  for the optimiser's rewrites.

## Validation classes

Every block is compared with `reference()` in the simulator:

- **A**: bit-identical outputs, every word of every sample;
- **B**: within a stated tolerance derived from the math that intentionally differs (folded gains:
  ≤ 1 LSB per removed rounding);
- **C**: no SigmaStudio equivalent; functional checks (curves, time constants, responses).

## Gain (`Native.Gain`, `native/gain.rs`)

| Setting | Kind | Meaning |
|---|---|---|
| `channels` (1..=8) | structural | inputs = outputs = channels |
| `linked` | structural | one coefficient `gain` for every channel, or `gain_ch1..N` |
| `gain_db` | tunable | the gain when linked; the default for channels without their own entry |
| `channel_gains_db` | tunable | per-channel gains when not linked |

- **Body**: per channel, `Gain1940AlgNS`'s code verbatim: `accum0 = 0 + coeff[g]*data[I_in];
  data[O_out] = accum0; nop;`. The NOP stays until the hazard checker (H1) says which can go.
  Pins are declared in, out per channel, as N reference cells declare them, so an unlinked gain's
  program is word-for-word the reference's.
- **Coefficient value**: SigmaStudio's own `Gain1940AlgNS` control formula (`params::apply`:
  `db_to_lin`, clamped just under +24.08 dB), so the 5.23 words are the reference cell's.
- **Reference**: one `Gain1940AlgNS` per channel (the catalog has it as a single-channel cell, with no grown
  form), each with its channel's gain.
- **Cost**: same instructions and data; parameter words 1 (linked) instead of N.
- **Tests** (`engine/tests/native_gain.rs`): class A at 1, 2 and 8 channels, linked and unlinked,
  over noise and steps (with +dB gains that saturate), including a mid-run gain change written as a
  `param_diff`; one parameter word when linked; tunables keep `same_layout` and only touch the
  block's words, equal structure keys ⇔ same layout; the `spi_map` snapshot; JSON and MessagePack
  round trips, missing and unknown fields, cells saved before `native` existed; Compatible lowering
  = the hand-built SigmaStudio design (program, parameter RAM, `spi_map`); cost ratchet; `support`
  lookups; control metadata.

## Adding a block: checklist

1. `engine/src/native/<name>.rs`: a settings struct (`#[derive(Debug, Clone, PartialEq,
   Serialize, Deserialize)]`, `#[serde(default)]`, a `Default`, `channels: u16` if it has
   channels) and its `CLASS` constant.
2. Implement `NativeGen`. The body declares coefficients with `#define_spi_coeff <name>
   @auto_coeff` (no `@inst`; `_ch{n}` for per-channel ones), pins `I{k}_in` / `O{k}_out` with the
   layout inputs-then-outputs. Validate structural settings in `body()` (out-of-range channel
   counts are errors, not clamps).
3. Decide what is structural and what is tunable; `structure_key` names everything structural.
   Coefficient values must depend on tunables only.
4. Reuse SigmaStudio's math for coefficients (`params::apply` on the reference class, `filter`,
   `curves`) so reference and native words match.
5. `reference()`: the SigmaStudio cells (local ids from 0), their internal nets, and where every
   native input and output lands.
6. Register it: a `NativeBlock` variant, the `generator` / `generator_mut` arms and a `REGISTRY`
   entry.
7. Tests in `engine/tests/native_<name>.rs`: simulator comparison with `reference()` (class A, B or
   C, stated), a mid-run `param_diff`, structure vs tunable, the `spi_map` snapshot, serde round trip
   and tolerance, Compatible lowering, the cost ratchet.
8. Document it here (settings table, body, reference, cost, tests) and update the status in
   [NATIVE-PLAN.md](NATIVE-PLAN.md).
