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
- **Presets**: `native::PRESETS` lists toolbox entries (label, class, settings for a channel count).
  Several entries share a class, so variants that only differ in settings (Filter and Tone are
  parametric EQs, the DC blocker is a first-order block) don't need classes of their own.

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

## Parametric EQ (`Native.EQ`, `native/eq.rs`)

Presets: **Parametric EQ** (5 flat bells), **Filter** (one Butterworth low-pass), **Tone** (bass and
treble shelves). Settings type `native::Equalizer` (serde tag `EQ`).

| Setting | Kind | Meaning |
|---|---|---|
| `channels` (1..=8) | structural | inputs = outputs = channels |
| `precision` (`Single` / `Double`) | structural | `EQ1940…S` or `EQ1940…` section code |
| `bands` (1..=32) | count structural | the cascade, first band first |
| band `kind`, `freq_hz`, `gain_db` (boost), `q`, `width` (Q / slope / octaves), `level_db`, `bypass` | tunable | one biquad section each |
| `output_gain` | structural | a gain stage after the last band |
| `output_gain_db` | tunable | its gain |

- **Band types**: SigmaStudio's `EQAlg.GetCoef` types through `filter::sigma_eq` (bit-exact):
  Parametric, low/high shelf (slope or Q), General low/high-pass, band-pass / band-stop (octaves or
  Q), notch, Butterworth / Bessel low/high-pass, all-pass, Peaking band-pass; plus first-order
  low/high-pass, shelves and all-pass (bilinear, `b2 = a2 = 0`). Every type is a biquad section,
  so changing a band's type is a parameter write. `level_db` is SigmaStudio's per-band "Gain"
  (scales the B coefficients). Designs use `filter::FS_DEFAULT` (48 kHz).
- **Bypass**: the identity section `[1, 0, 0, 0, 0]`, a parameter write (SigmaStudio's disabled
  band).
- **Body**: SigmaStudio's grown `EQ1940` code, declared and emitted in its order (sections outer,
  channels inner): every channel's input shift register, then per section and channel the output
  shift register (+ three low words in double precision); section `k` reads section `k − 1`'s
  output shift register as its input history. Double precision keeps the low-word feedback and the
  NOP before the store. With ≤ 6 channels, ≤ 15 bands and no output gain the program **is** the
  reference cell's, word for word (tested). There is no cheaper form to pick: SigmaStudio's grown
  code already reads each channel's input history once and chains sections through their output
  shift registers.
- **Output gain**: not folded yet (that's S2). When `output_gain` is on, `Gain1940AlgNS`'s code per
  channel (NOP included) with one shared coefficient (`gain`, SigmaStudio's gain formula); off, it
  costs nothing.
- **Coefficients**: `band{k}_b0, band{k}_b1, band{k}_b2, band{k}_a1, band{k}_a2` per band (`EQ1940`'s
  `0Bk 1Bk 2Bk 1Ak 2Ak` order; `a1` / `a2` are the stored, negated transfer-function values), then
  `gain`. One set for every channel: `EQ1_band2_a1`, `EQ1_gain`.
- **Controls**: per band Frequency, Boost, Width, Gain (each writes the band's 5 words), then Output
  Gain. Type, width unit and bypass are settings (tunable, not sliders).
- **Reference**: channels in groups of ≤ 6, each one `EQ1940{Single…Hexa}{,S}` grown to the band
  count; more than 15 bands chain cells of ≤ 15 sections (the next cell's input shift register
  aliases the previous output shift register, so the cascade is unchanged); then one
  `Gain1940AlgNS` per channel if `output_gain`.
- **Replaces**: `EQ1940Single`, `EQ1940Dual`, `EQ1940Triple`, `EQ1940Quad`, `EQ1940Penta`,
  `EQ1940Hexa` and their `…S` single-precision twins.
- **Cost**: same instructions and data; parameter words `5·bands (+1)` instead of one copy per
  reference cell (7–8 channels need two) and one gain word per channel.
- **Tests** (`engine/tests/native_eq.rs`): class A at 1, 2 and 8 channels, SP and DP, 1 / 3 / 17
  mixed bands (every type, bypassed bands, output gain), with a mid-run edit of every tunable (type
  changes, bypass toggles, width units) as a `param_diff`; the `EQ1940` program word for word
  (1–6 channels × 1 / 4 / 15 bands × SP / DP); designed responses (bell height, shelf plateaus,
  −3 dB corners, flat all-pass, notch null, cascades) measured in the simulator within ±0.1 dB;
  one coefficient set for N channels; tunables keep `same_layout` and touch only the block's
  words, a bypass toggle only its band's; the `spi_map` snapshot; serde round trips and tolerance;
  Compatible lowering = the hand-built SigmaStudio design; cost ratchet.

## First-order filter and DC blocker (`Native.FirstOrder`, `native/first_order.rs`)

Presets: **First-order filter**, **DC blocker**. Double precision only (SigmaStudio's current cells
are; `DCBlockAlg`, the single-precision DC blocker, is obsolete).

| Setting | Kind | Meaning |
|---|---|---|
| `channels` (1..=8) | structural | inputs = outputs = channels |
| `kind` | `DcBlock` vs the rest structural | low/high-pass, low/high shelf, all-pass, DC blocker |
| `freq_hz` | tunable | corner; the DC blocker's cutoff |
| `gain_db` | tunable | shelf gain |

- **Body**: filters: `FistOrderSingle`'s code per channel, verbatim, sharing `b0, b1, a1` (`a1`
  stored negated). DC blocker: `DCBlockAlgDoublePrec`'s code per channel sharing `pole`, minus the
  `temp` data word that cell declares and never uses; its ±1 taps read the `2_POW_P0` ROM constant.
- **Design**: bilinear first-order designs (`Biquad::lowpass_first`, …), not SigmaStudio's
  `FirstOrderFilter` math (which approximates e by 2.7); the DC pole is `exp(−2π·f/fs)`, and the
  preset's cutoff (`DC_DEFAULT_HZ` ≈ 0.764 Hz) gives SigmaStudio's fixed 0.9999.
- **Reference**: one `FistOrderSingle` or `DCBlockAlgDoublePrec` per channel.
- **Replaces**: `FistOrderSingle`, `DCBlockAlgDoublePrec` (and functionally the obsolete
  `DCBlockAlg`).
- **Cost**: same instructions; data the same (filters) or one word less per channel (DC blocker);
  parameter words 3 (or 1) instead of per channel.
- **Tests**: class A at 1, 2 and 8 channels (shelf, all-pass, DC blocker) with a mid-run change
  (a filter type change is tunable); the 1-channel filter program is `FistOrderSingle`'s; filter
  ⇄ DC blocker is structural; −3 dB corners, shelf plateaus, flat all-pass and DC removal
  measured in the simulator; cost ratchet; `spi_map` names `FirstOrder1_b0`, `FirstOrder2_pole`.

## Gain family (N3)

`native/volume.rs`, `mute.rs`, `polarity.rs`, `clipper.rs`, `dc.rs`; shared helpers (channel
checks, pin labels and layouts, SigmaStudio's control formulas) in `native/channels.rs`. All class
A. Channel counts are 1..=8; coefficient values come from the reference cell's own control formula
(`params::apply`, at the default sample rate), so native and reference words match.

| Block | Settings (S = structural, T = tunable) | Coefficients | Replaces |
|---|---|---|---|
| `Native.Volume` | `channels` S, `linked` S, `gain_db` T, `channel_gains_db` T, `slew_step` T (1..23), `muted` T | `target` or `target_ch1..N`, then `step` | `SWGain1940DBAlg` (grown) |
| `Native.Mute` | `channels` S, `clickless` S, `muted` T | `mute` (+ `step` when clickless) | `MuteSWSlewAlg`, `MuteNoSlewAlg` (grown) |
| `Native.Polarity` | `channels` S, `inverted` T (per channel) | `sign_ch1..N` (±1) | `EQ1940Invert` |
| `Native.Clipper` | `channels` S, `threshold_db` T | `threshold` | `HardClipNewAlg` (grown); same code as `HardClipAlg`, `ClipAlg` |
| `Native.DC` | `value` T (no channels) | `value` | `DCInpAlg` |

- **Volume**: SigmaStudio's grown `SWGain1940DBAlg` already shares one ramp (one `target`, one
  `step`, one ramp state, then `coeff[yreg]*data[in]` per channel), so a linked volume is its code
  verbatim. Unlinked, each channel has its own ramp (as N single cells) but one shared `step`:
  N + 1 parameter words instead of 2N. **Mute folds into the targets**: muted, every target word is
  0, so the volume ramps down and back up along the same RC curve with no extra cell and the same
  program (SigmaStudio's slider stops at -100 dB but the word holds 0, so the reference is still
  `SWGain1940DBAlg` alone). `slew_step` is SigmaStudio's Step: the gain moves `2^-step` of the
  remaining distance per sample (time constant ≈ `2^step` samples). Controls: Volume (1 or N),
  Slew, Mute.
- **Mute**: the grown `MuteSWSlewAlg` / `MuteNoSlewAlg` code verbatim (they already share their
  coefficients), NOPs included. The clickless `step` is SigmaStudio's sample-rate-derived
  `2^-(floor(log2 fs) - 5)` (2^-10 at 48 kHz), not a control.
- **Polarity**: `EQ1940Invert`'s code per channel, one ±1 word each; word-for-word the reference.
  Unset channels pass, like a freshly placed `EQ1940Invert`.
- **Clipper**: the grown `HardClipNewAlg` code verbatim (one shared `up` word, here `threshold`,
  the linear level of `threshold_db`). How the core compares the latched accumulators is not
  confirmed on hardware (the simulator models a signed compare, an upper clip); the code is
  SigmaStudio's, so the block clips as `HardClipNewAlg` does.
- **DC**: `DCInpAlg`'s code; default 1.0 as SigmaStudio sets a dropped `DCInpAlg`. Serialized as
  `{"DC": {...}}`.
- **NOPs**: SigmaStudio's placement is kept (Mute clickless and Clipper have them, the others none)
  until the hazard checker (H1) says which can go.
- **Cost**: equal to the reference everywhere except unlinked Volume (N − 1 fewer parameter
  words). Except for unlinked Volume, the Optimised program and parameter RAM are word-for-word
  the reference's.
- **Tests** (`engine/tests/native_gain_family.rs`): class A at 1, 2 and 8 channels for every
  structural variant, over noise and steps (clipping), across three Live edits each written as a
  `param_diff` (Volume: mute, unmute, new gains and slew); a functional ramp check (a DC level
  through a volume rises, ramps to silence on mute and back on unmute, monotonically, reference
  identical); coefficient words; tunables and every control keep `same_layout` and only touch the
  block's words, equal structure keys ⇔ same layout; the `spi_map` snapshot; JSON / MessagePack
  round trips and missing / unknown fields; Compatible lowering = the hand-built SigmaStudio design;
  cost ratchet; `support` lookups and channel limits; control metadata.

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
6. Register it: a `NativeBlock` variant, the `generator` / `generator_mut` arms, a `REGISTRY`
   entry and its `PRESETS` entries.
7. Tests in `engine/tests/native_<name>.rs`: simulator comparison with `reference()` (class A, B or
   C, stated), a mid-run `param_diff`, structure vs tunable, the `spi_map` snapshot, serde round trip
   and tolerance, Compatible lowering, the cost ratchet.
8. Document it here (settings table, body, reference, cost, tests) and update the status in
   [NATIVE-PLAN.md](NATIVE-PLAN.md).
