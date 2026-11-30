# Native blocks (`engine/src/native/`)

Native blocks are cells with their own code generators, free to be more efficient than
SigmaStudio's cell code. Each one is checked against the SigmaStudio cells it replaces. Open items
are in [NATIVE-PLAN.md](NATIVE-PLAN.md).

This page covers the model, how a block compiles, its coefficient names, how blocks are validated,
then every block in toolbox order, the editor side, and how to add a block.

## Model

- **Class**: `"Native.<Name>"` (`native::PREFIX`), e.g. `"Native.Gain"`. Everything keyed by class
  name (per-class instance ordinals, `spi_map` names, the cost report, the editor's `Kind::Cell`)
  works unchanged.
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
  | `settings`, `setting_value`, `set_setting` | settings shown as counts, flags or choices (`NativeSetting`), for the editor's generic panel: structural ones, and tunable on / off or pick-one switches, each naming the coefficients it writes |
  | `sanitize` | clamp settings from a corrupt or hand-edited file (a valid block is unchanged) |

- **Registry**: `native::REGISTRY` lists every block (`NativeInfo`): class, display name,
  description and the SigmaStudio classes it fully replaces in the toolbox (`replaces`,
  `native::replaced_by`; `native::classes()`, `native::info`). Default settings come from the
  class's first preset (`NativeBlock::default_for(class, channels)`); blocks without a channel
  count (the sources) ignore it.
- **Presets**: `native::PRESETS` lists toolbox entries (label, class, optional description, settings
  for a channel count; `native::preset_by_label`), each naming its class and building its settings
  directly (no registry indices). A class's first preset is its default
  (`NativeBlock::default_for`). Several entries share a class, so variants that
  only differ in settings (Filter and Tone are parametric EQs, the DC blocker is a first-order
  block, the limiter and noise gate are compressors) don't need classes of their own. Each
  registered class's default is a preset; labels are unique (the editor keys favorites on them).
- **Settings vs controls**: a `NativeControl` is a slider (a level, a frequency, a time); a
  `NativeSetting` is a count, flag or choice. A **structural** setting can change the program
  (channels, linking, precision, band count, topology); a **tunable** one only changes the
  coefficients it names (`NativeSetting::coeffs`), so on / off and pick-one choices (mute, invert,
  soft knee, a mux's selected input) stay a safeload. `native::tests` checks that every tunable
  setting keeps the structure key and only writes its words.

### Registry, presets and settings

| Class | Presets | Settings: structural | Settings: tunable | Replaces |
|---|---|---|---|---|
| `Native.Delay` | Delay | Channels, Max delay (count, fits data RAM), Linked | – | `MultCtrlDelGrowAlg` |
| `Native.Clipper` | Clipper | Channels | – | `HardClipNewAlg`, `HardClipAlg`, `ClipAlg` |
| `Native.Compressor` | Compressor, Limiter, Noise gate | Channels, Detector (RMS / Peak), Linked, Post gain | Soft knee | the RMS "Lower Range" and double-precision peak compressors (see below) |
| `Native.EQ` | Parametric EQ, Filter, Tone | Channels, Precision, Bands (1..32), Output gain | – (bands: the band editor) | `EQ1940Single…Hexa`, `EQ1940Single…HexaS` |
| `Native.FirstOrder` | First-order filter, DC blocker | Channels, Type (to / from DC blocker rebuilds) | – | `FistOrderSingle`, `DCBlockAlgDoublePrec` |
| `Native.Crossover` | Crossover | Channels, Ways (2..6), Precision, Fold polarity, Phase-aligned (designer), 2/3-way MID and 2-way HIGH Invert | every other band's Invert | `CrossoverFilter{2,3}WayAlg{SP,DP}` |
| `Native.Gain` | Gain, Volume (clickless) | Channels, Linked, Clickless | Muted, Invert (one, or per channel) | `Gain1940AlgNS`, `SWGain1940DBAlg`, `MuteSWSlewAlg`, `MuteNoSlewAlg`, `EQ1940Invert` |
| `Native.DC` | DC | – | – | `DCInpAlg` |
| `Native.Sine` | Sine, Quadrature sine | Outputs | On | `sin_lookupAlg1940`, `sin_lookupPhase` |
| `Native.Oscillator` | Square, Triangle, Saw, Pulse | Shape | On, Round (pulse) | `SquareAlg`, `TriAlg`, `SawAlg`, `PulseAlg` |
| `Native.Noise` | White noise, Pink noise | Color, Channels | On | `WhiteNAlgNew`, `WhiteNAlgNew2`, `PinkFAlg` |
| `Native.Sweep` | Sweep | Scale, Burst, Trigger pin | On | the sweep cells (`sweep::REPLACES`) |
| `Native.AuxAdc` | Aux ADC, Volume pot | Channel, Taper, Smoothing | – | the editor's `AuxADCInput` |
| `Native.GpioIn` | GPIO input, GPIO code | Pins (count), Pin k (MP0..11, a repeat swaps), Output | – | the editor's `GPIOInput` |
| `Native.GpioOut` | GPIO output | Pin, Compare | – | – |
| `Native.Compare` | Compare, Compare (hysteresis), Crossing detect | Channels, Mode, Hysteresis | – | `ZeroCompareAlg`, its non-zero sibling, `ValueCrossAlg` |
| `Native.MinMax` | Max, Min, Abs max, Abs | Operation, Inputs (range per operation) | – | `MaxAlg`, `MinAlg`, `AbsMaxAlg`, `AbsAlg` |
| `Native.SignalDetect` | Signal detect | Channels, Combine, GPIO | – | `SignalDetectAlg` |
| `Native.Envelope` | Envelope (RMS), Envelope (peak) | Channels, Detector | – | the mono envelope cells (`envelope::REPLACES`) |
| `Native.Mixer` | Mixer, Source select, Crossfade, Router | Channels, Inputs, Outputs; per output Mode (Mix, Mix clickless, Select, Select clickless, Crossfade, Route), control pin, Crossfade A / B; Route input, Route pin | Selected (per Select output), Routed to | the mixers and `AdderAlg`, `XFadeAlg`, the index muxes and Mux Switches, the index demuxes (see [Mixer / router](#mixer--router-nativemixer-nativemixerrs)) |

Everything else tunable is a control (slider); the EQ's bands and the crossover's edges, gains
and links are edited in their graphical editors. A 3-way crossover's MID or a 2-way's HIGH Invert
is structural even when folded: Compatible mode builds SigmaStudio's cell, which has no word for
it, plus an `EQ1940Invert`. Decisions behind the `replaces` lists:

- `ExtSWGainDB` (a clickless gain controlled by a pin) has no native block yet, so the SigmaStudio
  gain family keeps offering it.
- The obsolete `HardClipAlg` and `ClipAlg` run `HardClipNewAlg`'s code with a linear level; a dB
  threshold reaches every positive level they take, so the Clipper covers them.
- Signal detect's Duration is SigmaStudio's own unit (about 2.2 s each), labelled so; its output
  is 1.0 when the input is **silent**. GPIO blocks (and a signal detect driving a pin) show in
  their panel whether the hardware configuration sets the pin to what they need.
- The mux, demux and DC cells the editor generates itself (Switch / Case outputs, selector
  sources, the zero source for open inputs) are unaffected: hidden from the toolbox is not
  unsupported, and imported projects keep compiling them. (In Optimised mode the Switch / Case
  outputs and multiplexers are native mixers: [Switch / Case and multiplexers](#switch--case-and-multiplexers).)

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
  - A block, or a structural setting of one, that SigmaStudio has no equivalent for (a comparator
    with hysteresis, the aux-ADC taper, GPIO outputs) puts **itself** in its reference
    (`native::own_reference`): `lower` keeps a native cell it finds in a reference as it is, so
    Compatible mode compiles that generator. Such blocks are class C.
  - **Optimised** compiles the generators; the existing rewrites keep applying to SigmaStudio cells
    and leave native cells alone (dead-code removal treats them like any cell).
- **`support`**: `pin_counts`, `coeff_names`, `schematic_pin` and `cell_status` take a native class
  with the channel count passed as `repeat` (as for multi-channel crossovers) and use the block's
  default settings. Settings other than `channels` change coefficient names (a linked gain has one
  coefficient), so callers that have the settings should use `compile::coeff_names(&cell)`.
- **Readback taps**: none yet. The first block with a tap (Meter tap, waiting for
  [LIVE-READBACK-PLAN.md](LIVE-READBACK-PLAN.md)) adds a generator method and its hook in
  `compile::readback_out_pins`.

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

Every block is also checked for:

- pipeline hazards (`hazard.rs`: every program a block emits is hazard-clean);
- structure vs tunables: tunable settings and controls keep `same_layout` and write only the
  block's own words (`param_diff`, so Live tuning stays a safeload), equal structure keys ⇔ same
  layout;
- the `spi_map` snapshot, serde round trips and tolerance (missing and unknown fields);
- Compatible lowering against the hand-built SigmaStudio design;
- a cost ratchet: instructions, data and parameter words ≤ the SigmaStudio equivalent.

The per-block *Tests* paragraphs below list what each block adds.

## Blocks

In toolbox order: categories as the toolbox lists them, a category's native presets first.

### Delay (`Native.Delay`, `native/delay.rs`)

Preset: **Delay**. A whole-sample delay, write-first, so a delay of 0 is a wire.

| Setting | Kind | Meaning |
|---|---|---|
| `channels` (1..=8) | structural | inputs = outputs = channels |
| `max_delay` (samples, ≥ 1) | structural | line length per channel: `max_delay + 1` data words each, `channels · (max_delay + 1)` ≤ 2048 |
| `linked` | structural | one delay (`offset`) for every channel, or `offset_ch1..N` |
| `delay` | tunable | samples, when linked; the default for channels without their own entry |
| `channel_delays` | tunable | per-channel samples when not linked; above `max_delay` plays as `max_delay` |

- **Body**: the line is turned round. Each channel stores its input at the line's **head**
  (`line + max_delay`, a fixed address) and then reads `line + xreg`, with `xreg` = the read
  offset `max_delay − delay`. Data RAM is circular (a word written at `a` is at `a − d` d samples
  later), so the read sees the input from `delay` samples ago, and this sample's input at 0.
  SigmaStudio's `MultCtrlDelGrowAlg` reads `buff` and then stores at `buff + Delay`, so its
  indexed access is the store; turned round, it is the read, which comes after the store anyway,
  and the `xreg` load's spacing is filled with stores instead of NOPs.
- **`xreg` spacing**: three words between each `xreg` load and its first indexed access
  (`delay::XREG_GAP`), as SigmaStudio's `MultCtrlDelGrowAlg` leaves, although the pipeline rule
  asks for one (HARDWARE-TEST-PLAN §9.1). Linked: one load, then the stores of channels 1 and 2
  fill it, so ≥ 2 channels need no NOP. Per channel: one load per channel, filled by the previous
  channel's output store and this channel's input store; the first channel has no previous one and
  takes one NOP. NOP elision (opt-in) removes it.
- **Coefficients** (28.0 integers): `offset` or `offset_ch{n}` = `max_delay − delay`, so the word
  is not the delay itself (an MCU writes `max_delay − delay`): `Delay1_offset`,
  `Delay2_offset_ch3`. Any delay 0..=max is a parameter write (safeload), at any line length.
- **Live changes**: the whole line always holds the last `max_delay + 1` inputs, so a new delay
  plays at once. SigmaStudio's cell plays out what it had queued (shorter delay) or stale words
  (longer delay) for up to the new delay first.
- **Self-feedback**: every channel stores its input before it writes its output (and a linked
  block stores its first two inputs before any output), so an input wired straight to this block's
  own output can see it one sample late. The optimiser's rewrite 4 keeps SigmaStudio's order for
  such a delay; here, route the feedback through another block or use the SigmaStudio cell.
- **Units**: `delay::samples_for_ms` (SigmaStudio's `ceil(ms · fs / 1000)`) and
  `samples_for_metres` (343 m/s) for the UI; settings stay in samples.
- **Reference**: linked, one `MultCtrlDelGrowAlg` grown to N channels; per channel, one
  single-channel `MultCtrlDelGrowAlg` each; `max_delay` on every cell, delay words from its own
  `delay_samples` formula. **Compatible mode lowers to these SigmaStudio cells as they are**
  (read-first): exactly SigmaStudio's program and behaviour, so a delay of 0 there is SigmaStudio's
  stale word (the nearest written word above the line, or the input ~2048 samples late; see
  `delay::delay_body`), not a wire. Optimised compiles the generator (a wire at 0). The editor
  notes a 0 in Compatible mode, as it does for `MultCtrlDelGrowAlg`.
- **Replaces**: `MultCtrlDelGrowAlg` (grown and single). Not the fractional delays (below).
- **Cost**: data the reference's (line `max_delay + 1` words per channel, plus the output words);
  parameter words 1 (linked) or N, the reference's. Instructions: linked with ≥ 2 channels
  `1 + 4N`, the same as SigmaStudio's read-first cell; one channel or per channel, one NOP more
  than SigmaStudio's cells (`5N + 1`). Always ≤ the reference's Optimised (write-first `OptDelay`)
  program, the only reference that also plays 0, which takes one NOP per cell.
- **Validation**: class A at every fixed delay against the reference's Optimised program, delays
  0 and max included, and against its Compatible program at delays ≥ 1; every output is also the
  input shifted by exactly the delay. Across a Live change, class A again once the reference's
  transition is over (≤ `max_delay` samples), and the native output is the exactly shifted input
  throughout.
- **Tests** (`engine/tests/native_delay.rs`): the above at 1, 2 and 8 channels, linked and per
  channel, lines of 1, 64, 200 and 300 samples, with a mid-run `param_diff` that lengthens and
  shortens every channel; hazard-clean and the `xreg` spacing; tunables (0 ⇄ max) keep
  `same_layout` and touch only the block's words, equal structure keys ⇔ same layout; data RAM =
  the reference's; the `spi_map` snapshot and its words; serde round trips and tolerance;
  Compatible lowering = the hand-built SigmaStudio design; cost ratchet; `support` lookups, the
  preset, data-RAM overflow.

#### Fractional delay (not yet)

`MultCtrlFracDelGrow{,AllPass,Fixed}Alg` are left for later. Their code is ported
(`delay::delay_body`) and Delay 0 is a wire, but what the control means isn't settled: the word is
`Delay / 100` (`frac_delay`), and in the simulator a Delay of `x` on a line of `N` samples gives a
delay of about `x · N / 100` samples (an interpolated `0.84 / 0.16` split for `x = 2`, `N = 8`),
not `x` samples; the obsolete `MultCtrlFracDelGrowAlg` adds a few samples on top (4 with
`N = 8`). A native block
needs that semantics confirmed (SigmaStudio's own output or a board) before it can say what its
`delay` setting means.

### Clipper (`Native.Clipper`, `native/clipper.rs`)

Preset: **Clipper**. Class A.

| Setting | Kind | Meaning |
|---|---|---|
| `channels` (1..=8) | structural | inputs = outputs = channels |
| `threshold_db` | tunable | the clip level |

- **Body**: the grown `HardClipNewAlg` code verbatim, NOPs included (one shared `up` word, here
  `threshold`, the linear level of `threshold_db`, from the cell's own control formula). How the
  core compares the latched accumulators is not confirmed on hardware (the simulator models a
  signed compare, an upper clip); the code is SigmaStudio's, so the block clips as
  `HardClipNewAlg` does.
- **Reference**: the grown `HardClipNewAlg`. **Replaces** it and the obsolete `HardClipAlg` and
  `ClipAlg`, which run the same code with a linear level.
- **Coefficients**: `threshold` (`Clipper1_threshold`).
- **Cost**: equal to the reference; the Optimised program and parameter RAM are word for word the
  reference's.
- **Tests** (`engine/tests/native_gain_family.rs`, with DC): class A at 1, 2 and 8 channels, over
  noise and steps (clipping), across three Live edits each written as a `param_diff`; coefficient
  words; control metadata; `support` lookups and channel limits; the common checks.

### Compressor, limiter, noise gate (`Native.Compressor`, `native/compressor.rs`)

Presets: **Compressor** (RMS, 4:1 above -20 dB, soft knee), **Limiter** (peak, 100:1 above -1 dB,
200 dB/s recovery), **Noise gate** (peak, 1:10 expansion below -60 dB, 50 ms hold). All class A.

| Setting | Kind | Meaning |
|---|---|---|
| `channels` (1..=8) | structural | inputs = outputs = channels |
| `detector` (`Rms` / `Peak`) | structural | SigmaStudio's RMS or peak detector code |
| `linked` | structural | one detector for every channel, or one per channel (ignored at 1 channel) |
| `post_gain` | structural | SigmaStudio's post-gain stage (4 instructions per channel) |
| `threshold_db`, `ratio`, `soft_knee`, `gate_db`, `gate_ratio` | tunable | the curve: 1:1, `ratio`:1 above the threshold, 1:`gate_ratio` below the gate |
| `breakpoints` | tunable | 3+ free-form `(in dB, out dB)` points replace the parametric curve |
| `rms_tc_dbps`, `hold_ms`, `decay_dbps` | tunable | SigmaStudio's RMS TC (RMS only), Hold and Decay |
| `post_gain_db` | tunable | the post gain |

- **Which SigmaStudio cells**: the "Lower Range, Standard Resolution" family, the cells every
  other dynamics cell varies on:
  - RMS: `MonoNoPostGain`, `MonoAlg` (post gain), `TwoChannelSingleDetectAlgNoGainFix`,
    `TwoChannelSingleDetectAlgFix` (post gain);
  - peak: `MonoChannelSingleDetectNoPost2prec`, `TwoChannelSingleDetectNoPost2prec`,
    `TwoChannelSingleDetect2prec` (post gain).

  Left out (checkbox-only): external detector / gain-output variants, full range (-90…+24 dB),
  hi-resolution, combo, fast release, attack-hold-decay, the "Standard" three-breakpoint curve and
  `limiterAlg`'s fixed curve; they are other cells, not settings of these.
- **Body**: SigmaStudio's code verbatim per detector (RMS: double-precision one-pole mean square,
  `db`; peak: `x²/4`, `db`; then hold, decay and the interpolated table lookup), then per channel
  `gain × input` (and twice `√post gain`). **Linked** detection is SigmaStudio's stereo rule
  extended to N: RMS detects the channels' mean (`2_POW_M1` at two channels, a ROM `2^-k` at 2^k,
  else a `link` = 1/N coefficient), peak the largest `x²` (the stereo cell's compare-and-skip,
  chained). Per-channel detectors are N copies of the mono code. With one channel, or two linked,
  the program and parameter RAM are the SigmaStudio cell's word for word (tested); a mono peak
  with post gain has no SigmaStudio cell.
- **Curve**: `curves::GeneralCurve` (SigmaStudio's general compressor control, `SoftCurve` with a
  75 % or 1 % knee) from the breakpoints or from threshold / ratio / gate, packed in the
  detector's layout: RMS `[g0, g0, g1..g32]` (34 words, `GeneralCompressor`), peak `[g0..g32]` (33,
  `CompressorPeak`). Scalars: SigmaStudio's own `rms_tc`, `post_gain_sqrt`, `hold_samples`,
  `decay_rate` formulas.
- **Shared words**: one table and one set of time constants for every detector, where N
  SigmaStudio cells carry N copies (34 + 3 words instead of 37·N for N per-channel RMS detectors).
- **Coefficients**: `curve_0..curve_33` (RMS) / `curve_0..curve_32` (peak), then `rms_tc` (RMS),
  `post_gain`, `hold`, `decay`, `link`: `Compressor1_curve_0`, `Compressor2_decay`.
- **Controls**: Threshold, Ratio, Gate, Gate ratio (each rewrites the table; setting one drops
  free-form breakpoints), RMS TC (RMS), Hold, Decay, Post Gain (with a post gain). Soft knee is a
  tunable flag setting (it also drops free-form breakpoints). `sanitize` drops non-finite
  breakpoints, clamps them to the curve's input range, sorts them and drops the set if the curve
  still can't be built.
- **Reference**: one channel or per channel: `MonoNoPostGain` / `MonoAlg` /
  `MonoChannelSingleDetectNoPost2prec` per channel; linked stereo: the stereo cell; linked beyond
  two channels (no SigmaStudio cell): RMS `SingleCtrlMixer1940` (1/N) →
  `N_ChannelStereoDetectInNoGainB`, peak `AbsMaxAlg` → `MonoChannelSeparateDetectNoPost2prec` per
  channel. A post gain the cell lacks is two `Gain1940AlgNS` at `√gain` per channel.
- **Replaces**: `MonoNoPostGain`, `MonoAlg`, `TwoChannelSingleDetectAlgNoGainFix`,
  `TwoChannelSingleDetectAlgFix`, `MonoChannelSingleDetectNoPost2prec`,
  `TwoChannelSingleDetectNoPost2prec`, `TwoChannelSingleDetect2prec`; functionally (linked N
  channels) `N_ChannelStereoDetectInNoGainB` and `MonoChannelSeparateDetectNoPost2prec` fed by a
  mixer / abs-max.
- **Simulator**: the static curve depends on the simulator's `db` model (`1 + log2(v)/32`,
  [SIMULATOR.md](SIMULATOR.md)); a sine of amplitude A sits at `6·log2(A)` ≈ dBFS peak on the
  curve's axis for both detectors.
- **Cost**: the reference cells' instructions and data (fewer where the reference needs a mixer,
  an abs-max or post-gain cells); parameter words one cell's worth whatever the channel count.
- **Tests** (`engine/tests/native_dynamics.rs`): class A at 1, 2, 3 and 8 channels × RMS / peak ×
  linked / per channel × post gain, over bursts that attack, hold and decay, across three Live
  edits (threshold, ratio, hold, decay; free-form breakpoints, knee, RMS TC, post gain; gate) as
  `param_diff`s; the SigmaStudio cells word for word; hazard-clean; the static curve measured in
  the simulator against `curves.rs` (RMS and peak, compressor / limiter / gate curves, ±0.05 dB);
  hold and decay from a step response, linked ducking; one table for N channels; tunables keep
  `same_layout`; the `spi_map` snapshot; serde; Compatible lowering = the hand-built SigmaStudio
  design; cost ratchet; bad settings are errors.
- **Not covered yet**: N-channel detection modes SigmaStudio doesn't have (class C: sum / max of RMS,
  per-channel RMS then max), attack smoothing (`MonoExtraDetectAttackHoldDecay_B`), external
  detector input (side-chain) and gain output pins, full-range / hi-res tables, lookahead.

### Parametric EQ (`Native.EQ`, `native/eq.rs`)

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
- **Output gain**: when `output_gain` is on, `Gain1940AlgNS`'s code per channel (NOP included)
  with one shared coefficient (`gain`, SigmaStudio's gain formula); off, it costs nothing. It is not
  folded into the last band (cross-block folding is open, [NATIVE-PLAN.md](NATIVE-PLAN.md)).
- **Coefficients**: `band{k}_b0, band{k}_b1, band{k}_b2, band{k}_a1, band{k}_a2` per band (`EQ1940`'s
  `0Bk 1Bk 2Bk 1Ak 2Ak` order; `a1` / `a2` are the stored, negated transfer-function values), then
  `gain`. One set for every channel: `EQ1_band2_a1`, `EQ1_gain`.
- **Controls**: per band Frequency, Boost, Width, Gain (each writes the band's 5 words), then Output
  Gain. A band's type, width unit and bypass are tunable too, but per band, so they are edited with
  the band (the editor's band editor) rather than listed as settings; `Band::set_kind` /
  `toggle_width` (SigmaStudio's parameter ⇄ Q, response unchanged) follow the editor's EQ cells.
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

### First-order filter and DC blocker (`Native.FirstOrder`, `native/first_order.rs`)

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

### Crossover (`Native.Crossover`, `native/crossover.rs`)

Preset: **Crossover**, a 2-way Linkwitz-Riley 24 at 800 Hz (SigmaStudio's crossover editor default,
linked), on the toolbox's channel count; the Ways setting makes it 3 to 6 ways. The settings
default (`Crossover::default()`, also what a project with a missing field loads) is **stereo**,
since a speaker is usually split in pairs. Double precision, folded. One preset rather than one
per way count: the way count is the first thing the panel offers. It is filed under Filters & EQ,
with the SigmaStudio crossover cells. Raising the Ways setting
from 2 turns **phase alignment** on (below); the constructors (`two_way`, `three_way`, `with_ways`,
`from_design`) and files without the field are parallel.

**Model.** `ways` bands, LOW first, and `ways − 1` splits. Split `k` is the boundary between band
`k` and band `k + 1` and has two edges, as SigmaStudio's cells do: the low-pass ending band `k`
(`low_pass`) and the high-pass starting band `k + 1` (`high_pass`), each with its own type and
corner, and a `linked` flag. So the LOW band is split 0's low-pass, band `k` split `k − 1`'s
high-pass then split `k`'s low-pass, the HIGH band the last split's high-pass
(`Crossover::band_sections`); a band's gain is on its first section (a middle band's high-pass,
as SigmaStudio's 3-way MID). Band names: Low, High; Low, Mid, High; past 3 ways Low, Mid A, Mid B,
…, High (`crossover::band_names`); pins `Low 1, Mid A 1, …` per channel.

| Setting | Kind | Meaning |
|---|---|---|
| `channels` (1..=8) | structural | inputs 1..N; outputs by channel, then band (`Low 1, High 1, Low 2, …`) |
| ways (`bands.len()`, 2..=6) | structural | bands per channel (`set_ways`: added and removed at the top) |
| `precision` (`Single` / `Double`) | structural | `…AlgSP` or `…AlgDP` section code |
| `fold` (default on) | structural (2 and 3 ways) | polarity folded into the first sections, no input taps (below) |
| `splits[k].low_pass` / `.high_pass` `ty` | structural **by section shape only** | SigmaStudio's 10 crossover types |
| `splits[k].…freq` | tunable | corner, clamped to 1 Hz..fs/2 − 1 Hz |
| `splits[k].linked` | tunable | one corner for both edges: the low-pass edge's |
| `bands[b].gain_db` | tunable | band gain on the band's first section, −60..+12 dB (SigmaStudio's editor: ±10) |
| `bands[b].invert` | tunable (see below) | band polarity |
| `phase_aligned` | structural where it applies (`Crossover::aligned`: 3+ ways, every split Linkwitz-Riley of one order on both edges) | chained splits plus all-passes, so the bands sum flat (below); a checkbox in the designer, greyed out where it can't apply |

- **Max ways: 6.** A stereo 6-way uses all 12 outputs of the ADAU1701 (4 DACs, 8 serial outputs),
  and the steepest type everywhere (Linkwitz-Riley 48) in double precision still fits the program
  in stereo (2 × 406 of 1016 instructions). Each extra way adds a split: one low-pass and one
  high-pass edge per channel, and one output store. Instructions per channel (folded; a section is
  7 instructions in single precision, 10 in double, plus one store per band; checked by
  `n_way_instruction_budget`):

  | Ways | LR24 SP | LR24 DP | LR48 SP | LR48 DP |
  |---|---|---|---|---|
  | 2 | 30 | 42 | 58 | 82 |
  | 3 | 59 | 83 | 115 | 163 |
  | 4 | 88 | 124 | 172 | 244 |
  | 5 | 117 | 165 | 229 | 325 |
  | 6 | 146 | 206 | 286 | 406 |

  So +29 (LR24 SP), +41 (LR24 DP), +57 (LR48 SP), +81 (LR48 DP) per channel per extra way; the
  data words follow the same shape (6 per DP biquad section, 3 per SP one, plus the input history
  and the outputs).
- **Links**: SigmaStudio's Link Enable boxes tie a follower corner to a leader (Low-Mid: the MID
  high-pass follows LOW; Mid-High: the MID low-pass follows HIGH). Generalised as one flag per
  split: a linked split has one corner, stored on both edges and taken from the low-pass edge when
  they disagree (`Crossover::edges_used`); dragging or typing either corner moves both
  (`Crossover::set_corner`). Corners are not otherwise kept in order: crossing them is allowed, as
  in SigmaStudio.
- **Older files** (`ways: "Two" | "Three"` and the fixed `low`, `mid_low`, `mid_high`, `high`,
  gains, `invert_*`, `link_low`, `link_high` fields) load through a serde `from` conversion
  (`crossover::Saved`): LOW / MID / HIGH become the bands, the edges the splits, and a linked split
  takes its old leader's corner on both edges (Mid-High: HIGH's), so the design and the program are
  unchanged (`two_and_three_way_settings_from_older_files_load_unchanged`, and in the editor
  `crossovers_saved_before_n_ways_load_with_the_same_program`). Settings are written with `ways` as a
  number, which a build without N-way crossovers reads as an unsupported block (kept verbatim)
  rather than loading another crossover.
- **Section shapes** (`crossover::section_shape`): an edge type's sections and which of them are
  first order (3 coefficients, no `zm2`). The shape sets the code and the coefficient names, so it
  is in the structure key; a type change between types of equal shape is a parameter write:
  Linkwitz-Riley 24 ⇄ Butterworth 24 ⇄ Bessel 24 (2 biquads), Butterworth 12 ⇄ Bessel 12 (1),
  Butterworth 18 ⇄ Bessel 18 (biquad + first order). Linkwitz-Riley 12 (2 first order), 36 and 48
  each have their own shape. Values can't change a shape: the design keeps corners and gains in
  ranges where a biquad's `b2` / `a2` never reach 0 (unit-tested over every type, corner and gain
  extreme).
- **Design**: SigmaStudio's own (`filter::crossover_sections`, bit-exact `GetCoeffs`) at 48 kHz for
  every edge, one design for every channel. For 2 and 3 ways it is exactly SigmaStudio's
  `filter::Crossover` (`Crossover::design()`, links applied; `band_sections` equals its `bands()`).
- **Body, unfolded** (`fold: false`, 2 and 3 ways): `filter::crossover_ir_body_channels`,
  SigmaStudio's cell code per channel reading one coefficient set (CROSSOVER.md §5), names without
  `@inst`. One channel is the mono cell's program and parameter RAM word for word. Past 3 ways
  there is no SigmaStudio code to run: `fold` is ignored (`Crossover::folded`).
- **Body, folded** (default, `filter::crossover_bands_ir_body_folded` on `band_sections`):
  SigmaStudio's code copies the input into each band's own history through a polarity tap
  (`LowInvert`, `HighInvert` or the ROM 1.0), a NOP and a store. Folded, each channel's input pin is
  declared as a shift register (`#set_shiftreg_len 2`, the `EQ1940` idiom; length 1 when every band
  starts with a first-order section) and every band's first section reads it directly; the band's
  polarity is multiplied into that section's `B0`, `B1`, `B2`
  (`filter::crossover_coeff_layout_folded`). **Exact**: the 5.23 encoder rounds half away from
  zero, so `−B` encodes to exactly the negated word, and products and sums are exact, so `(−B)·x`
  adds exactly what `B·(−x)` does. The one exception is the most negative input word (−16.0),
  which SigmaStudio's tap saturates and the folded block doesn't. Saves 3 instructions and 2–3 data
  words per band and channel (less the input shift register's 1–2 words per channel) and the
  `LowInvert` / `HighInvert` words. Any band count goes through the same section code.
- **Band gain**: nothing to fold. SigmaStudio's design already puts it in the band's first section.
- **Polarity on every band**: SigmaStudio's cell can only invert LOW, and HIGH on a 3-way. Folded,
  every band's polarity is a parameter write. A SigmaStudio user inverts a MID band or a 2-way HIGH
  band with an `EQ1940Invert` after it, so that is the reference; the unfolded block emits the same
  `EQ1940Invert` code (a `MidInvert` / `HighInvert` word after the sections), which makes such an
  inversion **structural when unfolded** (and in Compatible mode), tunable when folded. Past 3
  ways every Invert is tunable (the block is its own reference, below).
- **Coefficients**: SigmaStudio's crossover names: `B0_n, B1_n, A1_n [, B2_n, A2_n]` per section,
  `n` counted across bands (LOW, MID…, HIGH): `Crossover1_B0_0`, `Crossover1_A2_3`. Unfolded adds
  `LowInvert` [`HighInvert`] first, and `MidInvert` / 2-way `HighInvert` last when such a band is
  inverted. One set for every channel.
- **Controls**: per split its two corners, the lower band's then the upper band's (2-way: Low,
  High Frequency; 3-way: Low, Mid Low, Mid High, High Frequency; past 3 ways "Mid A Low Frequency",
  …; a linked split moves both), then band gains. Types, links, precision and folding are settings;
  the Invert switches are settings, tunable where the polarity is.
- **Reference**: 2 and 3 ways (parallel): one mono `CrossoverFilter{2,3}WayAlg{SP,DP}` per channel
  with the same design, plus an `EQ1940Invert` per channel after an inverted MID / 2-way HIGH band.
  Past 3 ways, or phase aligned, SigmaStudio has no cell: the block is its own reference
  (`native::own_reference`), so Compatible mode compiles the native code, as for `Native.GpioOut`
  (class C).
- **Validation, 2 and 3 ways**: class A, folded and unfolded, against the reference at 1, 2 and 8
  channels, 2/3-way, SP/DP and mixed edge types across a mid-run Live edit (corners, gains,
  same-shape type changes). A Live **polarity flip** is class A unfolded; folded, the flip applies
  to the whole input history at once while SigmaStudio's band history still holds two old-polarity
  samples, so the outputs differ during the transient (a click either way); then double precision
  returns to the same words (within ~450 samples, 10 ms, in the tests) and single precision stays
  within the quantisation bound below. **Class B** for an inverted MID / 2-way HIGH band (input
  inversion instead of output inversion, so every store rounds the other way, `⌊−s⌋ = −⌈s⌉`): the
  band output differs by `Σₖ gₖ * δₖ`, `|δₖ| < 1` LSB, where `gₖ` is the response from section
  `k`'s store to the band output: `(1/Aₖ)·Πⱼ>ₖ Hⱼ` in single precision (the stored word feeds back),
  `Πⱼ>ₖ Hⱼ` in double precision (the low word keeps the section's own state exact, plus a 2⁻²³ LSB
  term for the `accum0_shiftright23` floor). Bound `1 + Σₖ ‖gₖ‖₁` LSB, computed per design in the
  test. Measured: DP 2–4 LSB (bounds 4–11), SP 12 LSB (LR12, bound 18) to 4499 LSB (LR48 at
  120 Hz, bound 14315: single-precision low-frequency sections are that noisy on their own).
- **Validation, 4 to 6 ways** (class C, `n_way_*` in `engine/tests/native_crossover.rs`), at 1 and 2
  channels, SP and DP, Linkwitz-Riley 24 at the default corners, in the simulator (sine fits after
  settling): every band's magnitude is its design's (5.23 coefficients) within 0.05 dB wherever it
  is above −40 dB (−30 dB in single precision), and the bands' sum is the designed sum in magnitude
  and phase (error 44 dB below it, i.e. within 0.05 dB); both bands of a split are −6 dB at its
  corner (±0.15 dB, the other splits two octaves away); at each band's centre the band is within 1.5
  dB of unity, its neighbours below −15 dB and every other band below −30 dB; the channels are
  identical. Compatible and Optimised compile the same program (`fold: false` too); tunables
  (corners, gains, every polarity, links, same-shape types) keep the layout, equal structure keys ⇔
  same layout across way counts; every Invert is a tunable setting.
- **The parallel sum is not flat past 2 ways.** Each band is only its own two edges
  (SigmaStudio's 3-way structure, kept for N ways), so near a corner the bands further away still
  add a little, in another phase: the plain sum deviates from 0 dB by 0.08 dB for SigmaStudio's
  default 3-way (250 Hz / 3 kHz), 1.30 / 2.79 / 3.79 dB for the 4 / 5 / 6-way default corners
  (about two octaves apart) and dips −4.7 dB at 153 Hz for a 4-way Linkwitz-Riley 24 at 80 / 200 /
  1200 Hz. Delaying each parallel band by the all-pass of the splits above it is not enough
  (0.36 / 0.69 / 0.90 dB left at the default corners): band `k` also has to go through the
  high-passes of every split below it. A 2-way sums flat (within 0.05 dB, tested).
- **Phase aligned** (`phase_aligned`, `Crossover::aligned`): the splits are **chained**. Split `k`
  runs on split `k − 1`'s high-pass output: band `k` is split `k`'s low-pass reading that output,
  and split `k`'s high-pass feeds split `k + 1` (the last one is the HIGH band). The shared
  high-pass is computed once (a chain reads the previous chain's output history directly, as a
  band's next section does: `filter::XoChain`, `filter::crossover_chains_ir_body`), so the edge
  sections are the parallel layout's, no more. Every band below a split then goes through that
  split's **all-pass**: for a Linkwitz-Riley split, `LP + HP` (`LP − HP` for Linkwitz-Riley 12 / 36,
  built on odd-order Butterworths) is `B(−s)/B(s)` with `B` the Butterworth denominator both edges
  share, which the bilinear transform keeps: one all-pass section per distinct Butterworth section
  (`filter::linkwitz_riley_allpass`, `Biquad::allpass_of`; one biquad for LR24, two for LR48, a
  biquad and a first-order section for LR36, one first-order section for LR12). From the top split
  down, the bands above split `k` add up to the product of the all-passes of splits `k..`, so the
  whole sum is the product of every split's all-pass: flat. Program order per channel: band 0
  (LP0, then the all-passes of splits 1..), HP0, band 1, HP1, …, band N − 2, HP N − 2 (= HIGH), so
  every chain follows the one it reads. Band gain and polarity go on the band's first own section
  (its low-pass; the HIGH band's high-pass), folded as for the parallel block.
  - **Non-Linkwitz-Riley types** (Butterworth, Bessel) have no all-pass sum (Butterworth 12 / 24
    peak +3 dB or notch, Bessel neither), and a split with different orders on its two edges
    neither; there's no clean equivalent, so phase alignment applies only when every split is
    Linkwitz-Riley of one order on both edges (`Crossover::can_phase_align`). Otherwise the flag
    stays stored but the block compiles parallel, and the designer greys the checkbox out with a
    short reason. So a same-shape type change (Linkwitz-Riley 24 ⇄ Butterworth 24) that turns
    alignment on or off rebuilds the program (it is in the structure key). Unlinked corners keep
    alignment (the all-pass follows the low-pass edge); the sum is then only as flat as the
    corners agree.
  - **Linkwitz-Riley 12 / 36** sum flat with every other band inverted, as their 2-ways do; the
    hover help says so, the Sum curve shows it.
  - **Band magnitudes**: LOW and the first middle band are the parallel ones exactly (the
    all-passes change no magnitude, checked to 10⁻⁴ dB); bands above also carry the high-passes of
    the splits below their own low corner, a little below their pass band: −0.09 dB at most above
    −3 dB (0.24 dB down to their −6 dB point) for LR24 at 80 / 200 / 1200 Hz, 0.6 dB down to −6 dB
    with corners an octave apart, 0.04 dB or less for LR48; LR12 most (up to 2.7 dB at −6 dB an
    octave apart).
  - **Cost**: one all-pass per (band, split above it), `(N − 1)(N − 2) / 2` per channel
    (`phase_aligned_cost` asserts it and prints the table). Instructions, data, parameters per
    channel, Linkwitz-Riley 24:

    | Ways | SP parallel | SP aligned | DP parallel | DP aligned |
    |---|---|---|---|---|
    | 3 | 59, 30, 40 | 66, 33, 45 | 83, 54, 40 | 93, 60, 45 |
    | 4 | 88, 43, 60 | 109, 52, 75 | 124, 79, 60 | 154, 97, 75 |
    | 5 | 117, 56, 80 | 159, 74, 110 | 165, 104, 80 | 225, 140, 110 |
    | 6 | 146, 69, 100 | 216, 99, 150 | 206, 129, 100 | 306, 189, 150 |

    Linkwitz-Riley 48 in stereo: a phase-aligned 6-way fits in single precision (426 per
    channel) and a 5-way in double (445), a 6-way in double doesn't (606).
  - **Reference**: none in SigmaStudio, at any way count: the block is its own reference
    (`native::own_reference`), so Compatible mode compiles it too (class C), and `fold` doesn't
    apply (there is no unfolded code). The parameters are shared across channels as for the
    parallel block, the all-passes' included. Analyze (`reconstruct.rs`) recognises the chained
    layout from instruction signatures (see [RECOVERY.md](../RECOVERY.md)).
  - **Validation** (class C, `phase_aligned_*` in `engine/tests/native_crossover.rs`): 3 to 6 ways,
    Linkwitz-Riley 12 / 24 / 48, SP and DP, three corner spacings (the defaults, an octave apart,
    80 / 200 / 1200 Hz …), stereo for one spacing: the computed sum
    (`Crossover::sum_response`, the 5.23 coefficients in the compiled topology) is flat within
    0.05 dB (worst 0.032 dB, LR48 at a 60 Hz corner at 20 Hz: the 5.23 rounding of that section);
    measured in the simulator with a multitone (every sixth octave from 20 Hz to 20 kHz plus the
    corners, whole hertz, one second after settling, so the tones and any DC offset are orthogonal)
    the sum is flat within 0.05 dB in both precisions (worst 0.032 dB both) and every band is its
    computed complex response within −60 dB (SP, worst −74.6 dB) / −120 dB (DP, worst −148.7 dB)
    of the input; a sine fit at 7 frequencies agrees for the 80 / 200 / 1200 Hz 4-way, whose
    parallel sum dips; hazard-clean programs; channels identical. Corners, gains, every polarity
    and unlinked corners are parameter writes (`same_layout`, non-empty `param_diff`); equal
    structure keys ⇔ same layout across on / off, ways, precision, LR24 ⇄ LR48 and
    LR24 ⇄ Butterworth 24; every control lists the coefficients it writes (unit test); files
    without the field load off with the same program (`phase_alignment_is_off_in_older_files`, and
    the editor's older-project test). Impulse responses are not used: a single-precision
    low-frequency section holds a DC offset after an impulse (its rounding dead band), which a
    step-free multitone measurement ignores.
- **Responses** (`Crossover::band_responses`, `sum_response`; `filter::crossover_chain_responses`;
  `filter::Crossover::band_responses` for the SigmaStudio cells): every band's complex response as
  compiled (5.23 coefficients, gain, polarity, the topology), which the designer plots with the
  sum and its phase.
- **Replaces**: `CrossoverFilter2WayAlgSP`, `CrossoverFilter2WayAlgDP`, `CrossoverFilter3WayAlgSP`,
  `CrossoverFilter3WayAlgDP` (`crossover::REPLACES`), plus the `EQ1940Invert` after a band.
- **Cost** (instructions, data, parameters; folded vs reference): 1-ch 2-way LR24 DP 42, 29, 20 vs
  48, 32, 21; stereo 2-way LR24 DP 84, 58, 20 vs 96, 64, 42; stereo 3-way LR24 DP 166, 108, 40 vs
  184, 120, 84; 8-ch 2-way LR24 DP 336, 232, 20 vs 384, 256, 168. Unfolded: the reference's
  instructions and data, one parameter set.
- **Analyze** (`reconstruct.rs`): folded crossovers are matched band by band against single-channel
  probes of every band structure (a LOW / HIGH band is one edge's sections, a middle band two
  edges'), which covers any way count, so no probe per way count is needed. Grouping
  (`group_native_crossovers`) reads the way count from the coefficient period across channels (2..6),
  else (one channel) takes the most bands on one input that form a crossover (outer bands one edge,
  middle bands two; `native_crossover_seqs`). `crossovers_of_every_way_count_are_recognised`
  (`engine/tests/reconstruct_native.rs`) checks 2..6 ways, 1 and 2 channels, SP and DP, mixed types.
  Two mono crossovers back to back on one input compile to the same words as one wider crossover
  of matching edges, so Analyze may read them as one.
- **SigmaStudio crossover cells** keep their channel count in `repeat` (CROSSOVER.md §5) and
  compile as they are. `Crossover::from_design(design, repeat.max(1), precision)` maps such a
  design to the block (unlinked, corners as stored); the pins match (inputs, then outputs by
  channel and band).
- **Tests** (`engine/tests/native_crossover.rs`): the above; the unfolded mono program word for
  word; responses in the simulator (Linkwitz-Riley 24 / 48 / 12-with-HIGH-inverted bands −6 dB at
  the corner and summing flat within 0.05 dB, Butterworth 12 −3 dB, 3-way pass and stop bands);
  hazard-clean programs; one coefficient set for N channels; tunables keep `same_layout` and touch
  only the block's words, equal structure keys ⇔ same layout, every pair of edge types structural
  exactly when the shapes differ; the `spi_map` snapshot (with a 4-way); serde round trips,
  tolerance and 2 / 3-way settings from older files; Compatible lowering = the hand-built SigmaStudio design;
  cost ratchet (folded saves exactly 3 instructions per band and channel); presets, controls,
  `support` lookups; the instruction budget. Editor (`editor/src/native_crossover.rs`): a way change
  keeps wires per (channel, band), a channel change drops the removed channel's wires, older
  projects load with the same program.

### Gain (`Native.Gain`, `native/gain.rs`)

One block for SigmaStudio's plain gain, clickless volume, mute and polarity cells. Presets:
**Gain** (plain) and **Volume (clickless)**. A mute is the Muted switch, a polarity inverter the
Invert switch(es) of either.

| Setting | Kind | Meaning |
|---|---|---|
| `channels` (1..=8) | structural | inputs = outputs = channels |
| `linked` | structural | one gain word for every channel, or one per channel |
| `clickless` | structural | ramp to every change (`SWGain1940DBAlg`'s RC slew), or switch at once |
| `gain_db` | tunable | the gain when linked; the default for channels without their own entry |
| `channel_gains_db` | tunable | per-channel gains when not linked |
| `slew_step` (1..23) | tunable | clickless: the gain moves `2^-step` of the remaining distance per sample (time constant ≈ `2^step` samples); SigmaStudio's Step |
| `muted` | tunable | every gain word 0 |
| `invert` | tunable | linked: every channel's polarity (the default for channels without their own entry) |
| `channel_invert` | tunable | per-channel polarity when not linked |

- **Mute and polarity cost nothing**: they fold into the gain words (muted: 0; inverted: the word
  negated), so they are parameter writes on the same program. A linked block has one word, so one
  Invert for all channels; inverting channels separately needs per-channel words (untick Linked).
  Clickless, a mute or polarity flip ramps too (through zero for a flip).
- **Body**, the cheapest code for the structural options, each SigmaStudio's own code:
  - plain: `accum0 = 0 + coeff[g]*data[I_in]; data[O_out] = accum0;` per channel (2 instructions;
    `Gain1940AlgNS` without its trailing NOP, which none of SigmaStudio's pipeline rules needs:
    `EQ1940Invert` and the grown `MuteNoSlewAlg` are the same two lines), one shared or one
    per-channel word;
  - clickless, linked: the grown `SWGain1940DBAlg` verbatim (one ramp: a double-precision one-pole
    step of the state towards the target, left in `yreg`; then `coeff[yreg]*data[in]` per channel);
  - clickless, unlinked: one ramp per channel, as N single `SWGain1940DBAlg`, sharing one `step`.
  Pins are declared in, out per channel, as N reference cells declare them.
- **Coefficient values**: the reference cell's own control formula (`params::apply`: `db_to_lin`,
  clamped just under +24.08 dB; `2^-step`), then the folds.
- **Reference** (and Compatible mode): SigmaStudio's cells with the folded words: one
  `Gain1940AlgNS` per channel (the catalog has no grown form; linked, each gets the shared word);
  clickless, one grown `SWGain1940DBAlg` (linked) or one per channel. Their sliders can't reach 0 or
  a negative word, but the words hold them. The reference's shape depends only on structural
  settings, so Live tuning stays a safeload in Compatible mode too.
- **Exactness of the folds** against SigmaStudio's chains of separate cells (a store floors to
  5.23): mute is exact against Gain → Mute. The folded invert is exact against Polarity → Gain
  (`floor(g·(−x)) = floor(−g·x)`; only a full-scale negative input differs, which the invert cell
  saturates) and 0 or 1 LSB below Gain → Polarity (`floor(−p) = −floor(p) − 1` when `p` isn't a
  whole LSB; at 0 dB it is, so a pure polarity block equals `EQ1940Invert` exactly). Clickless, the
  same holds once the ramp has settled; while it ramps towards a negated target it tracks the
  negated ramp to within 2 LSBs of output (Polarity → Volume) or 3 (Volume → Polarity), measured,
  from the low word's floors. A clickless mute is one ramp to 0, not a ramp times a ramp (Volume →
  clickless Mute).
- **Coefficient names** (`spi_map`): `{Gain}{ord}_gain` (linked) or `_gain_ch1..N`, the word to
  write for the gain (the ramp target when clickless), then `_step` when clickless.
- **Cost**: plain saves one NOP per channel against `Gain1940AlgNS`, and linked takes one word
  instead of N; clickless linked equals the grown cell; clickless unlinked takes N + 1 words where
  N cells take 2N. Against the chains it replaces (printed by the cost test):

  | Chain of SigmaStudio cells | Merged | 2 ch: chain → merged (instructions, data, parameters) | 8 ch |
  |---|---|---|---|
  | Gain → Mute → Polarity (per channel) | one plain unlinked Gain | (14, 6, 5) → (4, 2, 2) | (56, 24, 17) → (16, 8, 8) |
  | Volume → clickless Mute → Polarity (shared) | one clickless linked Gain | (32, 16, 6) → (13, 7, 2) | (68, 34, 12) → (25, 13, 2) |
  | Volume (per channel) → Polarity (per channel) | one clickless unlinked Gain | (26, 14, 6) → (22, 12, 3) | (104, 56, 24) → (88, 48, 9) |
  | Volume (linked) → Polarity (per channel) | clickless linked Gain → plain unlinked Gain | (17, 9, 4) → (17, 9, 4) | (41, 21, 10) → (41, 21, 10) |

  A shared ramp can't carry per-channel signs, so a linked clickless volume with per-channel
  polarity stays two blocks (and costs what the two cells did).
- **Tests** (`engine/tests/native_gain.rs`): class A for every option at 1, 2 and 8 channels across
  three Live edits each (mute; unmute and flip every polarity; new gains and slew) written as
  `param_diff`s; class A of the settings of older files (`gain::Legacy`) against their SigmaStudio
  cells across their edits; the folds against the Gain / Mute / Polarity and Volume / Polarity
  chains (bounds above, reached); a functional ramp check (rise, mute, unmute, a clickless polarity
  flip through zero); hazard-clean chains of every option after every other; coefficient sharing;
  tunables and every control keep `same_layout` and only touch the block's words, equal structure
  keys ⇔ same layout; the `spi_map` snapshot; serde round trips and older files; Compatible lowering
  = the hand-built SigmaStudio design; both cost ratchets; `support` lookups and channel limits;
  control metadata. The editor's `native::tests::merged_blocks_load_as_gain` opens a project saved
  with them (see [Loading older files](#loading-older-files)).

### DC (`Native.DC`, `native/dc.rs`)

Preset: **DC**. Class A.

- **Settings**: `value` (tunable; no channels). Coefficient `value` (`DC1_value`).
- **Body**: `DCInpAlg`'s code; default 1.0, as SigmaStudio sets a dropped `DCInpAlg`. Serialized as
  `{"DC": {...}}`. **Replaces** `DCInpAlg`; cost equal.
- **Tests** (`engine/tests/native_gain_family.rs`, with the Clipper): class A across Live edits;
  the common checks.

### Sine, oscillators, noise and sweep

**Defaults**: a placed source starts at −20 dB (`source::DEFAULT_LEVEL_DB`), not SigmaStudio's
0 dB, so a block dropped onto a live speaker system doesn't play at full scale; noise and sweeps
also start off, as SigmaStudio's cells do. The class-A comparisons are made at 0 dB, on.

`native/sine.rs`, `oscillator.rs`, `noise.rs`, `sweep.rs`; shared helpers (level word, frequency
word, controls) in `native/source.rs`. Presets: **Sine**, **Quadrature sine**, **Square**,
**Triangle**, **Saw**, **Pulse**, **White noise**, **Pink noise**, **Sweep**. All class A. Every
source has a tunable `level_db` and `on`: the output multiplier is `on ? 10^(dB/20) : 0`
(SigmaStudio's `osc_gain`), and the generator keeps running while off. Frequency words use
SigmaStudio's formulas at the default 48 kHz. Every block's module has a `REPLACES` list.

| Block | Settings (S = structural, T = tunable) | Coefficients | Replaces |
|---|---|---|---|
| `Native.Sine` | `outputs` S (1..=15), `freq_hz` T, `level_db` T, `on` T, `phases_deg` T (per output, ≥ 2 outputs) | 1 output: `mask`, `increment`, `level`; N: `increment`, `mask`, `level`, `phase_hi_out{k}`, `phase_lo_out{k}` | `sin_lookupAlg1940`, `sin_lookupPhase` |
| `Native.Oscillator` | `shape` S (`Square` / `Triangle` / `Saw` / `Pulse`), `freq_hz` T, `level_db` T, `on` T, `duty_pct` T, `rounded` T (pulse) | square `mask`, `increment`, `level`; triangle `table`, `table_p1..p3`, `mask`, `increment`, `level`; saw `increment`, `level`; pulse `step`, `duty`, `level`, `rounded` | `SquareAlg`, `TriAlg`, `SawAlg`, `PulseAlg` |
| `Native.Noise` | `color` S (`White` / `Pink`), `channels` S (1..=8), `level_db` T, `on` T | `mxx`, `level`, `seed_ch2..N`; pink: `pole1..6`, `feed1..6`, `tap_zm1`, `tap`, `input_gain` | `WhiteNAlgNew`, `WhiteNAlgNew2`, `PinkFAlg` (with its white source) |
| `Native.Sweep` | `scale` S (`Linear` / `Log`), `burst` S, `trigger_pin` S, `start_hz` / `stop_hz` T, `steps` T (2..), `cycles_per_step` T (1..), `level_db` T, `on` T | `start`, `stop`, `cycles`, `increment`, `mask`, `steps`, `on` (unless `trigger_pin`), `level` | `LinearSweepAlg`, `LogSweepAlg` and their `…Burst`, `…ExTrigAlg`, `…ExTrigAlgBurst` variants (8 cells) |

- **Sine**: one output is `sin_lookupAlg1940`'s code verbatim (phase accumulator, 256-entry ROM
  table, linear interpolation, NOP included), its `ison` word holding the level (SigmaStudio's
  checkbox writes 0 / 1; the word is a plain multiplier), minus the `one_minus_ison` data word it
  never uses. With N outputs `sin_lookupPhase` runs one accumulator per output, all identical; the
  block runs it once and each further output re-reads it (2 MACs + the mask load) before adding
  its phase (`osc_phase`: `deg·256/360` as integer + fraction·2^23 words) and doing the lookup
  as `sin_lookupPhase` does: per extra output 4 instructions, 4 data words and 1 parameter word
  less (one shared `level` instead of `Gain_k`). Reference: `sin_lookupAlg1940`, or
  `sin_lookupPhase` grown to N with every `Gain_k` = the level.
- **Oscillator**: each shape is its cell's code verbatim, the final `ison` multiplier holding the
  level. Square, triangle and pulse keep the cell's declarations, so the program and parameter
  RAM are the cell's word for word. The triangle's 4-point table is 4 named words (`TriAlg` reads
  one word past its table, which is `mask`, 3 LSB; the block keeps that order). The saw drops
  `SawAlg`'s never-read `mask` word. The pulse is unipolar (0 / level). `rounded`: the wrap
  restarts at exactly 1, so the period is `N = round(fs/f)` samples; the step is `1/N` rounded up
  to the next LSB (SigmaStudio adds an uncaptured "round-loss delta" there; the block's choice
  gives exactly N samples, checked in the simulator).
- **Noise**: `WhiteNAlgNew`'s generator (`x ← 345675·x + 1 mod 2^23`, period 2^22 samples, output
  `x·2^-23 − 0.5`). Its `enable` gate (a `ucr` latch and a conditional zero) is replaced by
  `level · output` (two instructions for two); its NOP after the output store stays where it
  was, before the store is read. Channels 2..N start
  from seeds written on the first sample as `WhiteNAlgNew2` does, with one first-sample flag for the
  block. Seed k is the generator's state `(2^19 − 1)·(k − 1)` samples on: power-of-two spacings
  correlate (the jumped generator is close to the identity modulo 2^23; 2^20 gives ρ = −0.13),
  this one keeps every pair below 0.01 at any lag. Pink fuses `PinkFAlg` (Kellet's six-pole filter,
  SigmaStudio's own constant words and −10.1 dB input gain) onto the generator; its output gain is
  the level; the unused seventh pole state is dropped. Reference per channel: `WhiteNAlgNew` (or
  `WhiteNAlgNew2` with the seed), enabled, into a `Gain1940AlgNS` (white) or `PinkFAlg` (pink).
- **Sweep**: SigmaStudio's sweep code verbatim, NOPs included. Linear vs log is one instruction,
  burst drops the six instructions that hold a continuous tone when start = stop, the trigger pin
  replaces `ison` by the pin (restart on its rising edge, output gated by its value). The sweep
  plays `steps` frequencies for `cycles_per_step` cycles each (`Sweep::duration_s`), then stops;
  a rising edge of `on` restarts it. SigmaStudio's sweeps have no level (and `ison` is also the
  restart trigger), so the final multiply reads a separate `level` word (trigger pin: two more
  instructions scale the gated output); a level change never restarts the sweep. Reference: the
  matching cell + a `Gain1940AlgNS` holding the level.
- **Not covered**: the `…WithPhase` square / triangle / saw cells, the VCOs, `PulseAlg_withInputPin`,
  `sweep_lookup_Alg`, the legacy `WhiteNAlg` and the `…Fix` noise variants (−24 dB fixed gain) stay
  SigmaStudio cells.
- **Cost** (instructions, data, parameters): sine 1 output 19, 7, 3 vs 19, 8, 3; quadrature 40, 10,
  7 vs 44, 14, 8; 12 outputs 220, 20, 27 vs 264, 64, 38; oscillators equal (saw one parameter
  less); white 1 ch 8, 4, 2 vs 11, 4, 3; white 8 ch 81, 27, 9 vs 123, 46, 31; pink 1 ch 37, 18, 17
  vs 39, 21, 18; pink 8 ch 313, 139, 24 vs 347, 182, 151; sweep 81, 19, 8 vs 84, 20, 8 (trigger
  pin 84 vs 85).
- **Tests** (`engine/tests/native_sources.rs`): class A against `reference()` for every structural
  variant (sine 1 / 2 / 3 / 12 / 15 outputs, every shape and a rounded pulse, white and pink at 1 /
  2 / 8 channels, all 8 sweep variants) across a run of Live changes written as `param_diff`s
  (frequency, level, on / off, phases, duty, rounding, sweep range, steps and restarts, trigger
  edges); the folded level = SigmaStudio's cell at 0 dB + a gain cell, sample for sample; white
  noise at 0 dB = `WhiteNAlgNew`; square, triangle and pulse programs word for word; measured in the
  simulator: frequency (±0.05 Hz), level, 90° / 120° / 240° phase offsets, square / triangle / saw
  shapes, pulse duty and whole-sample periods, noise range, mean, RMS and channel decorrelation,
  white (+12 dB from 250–500 Hz to 4–8 kHz) and pink (0 dB, −3 dB per octave) spectra, the sweep's
  step frequencies, duration, silence after the end, continuous tone vs burst, restart; hazard-clean;
  tunables and every control keep `same_layout` and touch only the block's words, equal structure
  keys ⇔ same layout; the `spi_map` snapshot; serde round trips and tolerance; Compatible lowering;
  presets; controls; the cost ratchet.

### Aux ADC and GPIO (`Native.AuxAdc`, `Native.GpioIn`, `Native.GpioOut`; `native/aux_adc.rs`, `gpio.rs`)

Presets: **Aux ADC**, **Volume pot** (log taper, 20 ms smoothing), **GPIO input**, **GPIO code**
(MP0 + MP1 as an integer index), **GPIO output**. Each module lists the SigmaStudio cells it
covers in `REPLACES`.

| Block | Settings (S = structural, T = tunable) | Coefficients | Replaces | Class |
|---|---|---|---|---|
| `Native.AuxAdc` | `channel` (0..=3) S, `taper` (`Linear` / `Log`) S, `smoothing` S, `log_range_db` T, `smoothing_ms` T; `zones` (count S, cases T) | `taper_0..17`, `mask` (log), `smoothing`; zones: `case_base`, `threshold_{k}`, `step_{k}` | `AuxADCInput` (the editor's synthetic cell) | A plain and zones, C otherwise |
| `Native.GpioIn` | `pins` (1..=12 of MP0..=11, distinct) S, `output` (`Levels` / `Code`) S, `bit` (0..=27) T; `map` (code, ≤ 3 pins: form S, cases T) | `high` (levels) or `weight_mp{p}` (code); map: `base` (additive) or `case_{j}` (table) | `GPIOInput` | A |
| `Native.GpioOut` | `pin` (MP0..=11) S, `compare` S, `threshold` T | `threshold` (compare) | none | C, hardware-unverified |

- **Aux ADC**: plain, `AuxADCInput`'s code (word for word). **Log taper**: 17-point table
  `10^(−range·(1 − x)/20)` (0 at x = 0; `taper_17` repeats `taper_16` so a reading of exactly 1.0
  stays in range), interpolated: segment `i = x >> 19` (`2_POW_M19`, loaded into `yreg`),
  fraction `16·(x & (2^19 − 1))` (`accum0_and_xreg` with the `mask` word), `t[i]·(1 − f) +
  t[i+1]·f` through `coeff[taper_0 + yreg]` / `coeff[taper_1 + yreg]`; a negative reading is
  taken as 0. **Smoothing**: `MonoEnvelopeDetectAlg`'s double-precision one-pole average with
  `k = 1 − e^(−1/(τ·fs))`. The Volume pot takes 24 instructions. Taper and smoothing are class
  C (table interpolation within 4 LSB, 63 % at τ, exact settling, monotonic) and rest on
  simulator models of `accum0_and_xreg`, `yreg`-indexed coefficients and the low-word shifts.
- **GPIO in**: levels, per pin `accum0 = GPIO_p · 1, ucr; accum0 = high · 1, skip, acc0_eq_0;
  store` (3 instructions instead of `GPIOInput` + `BufferAlg`'s 6); reference: `GPIOInput` per pin
  into one grown `BufferAlg`. Code: `optimise::gpio_code_lines` (the fused selector code), the
  weights renamed `weight_mp{p}`; reference: `GPIOInput` → `BufferAlg` per pin → `AdderAlg`, which
  Optimised mode fuses into the very same program (tested).
- **Case maps and zones** (what the editor generates for a Switch / Case or multiplexer selector,
  see [Switch / Case and multiplexers](#switch--case-and-multiplexers); no panel setting):
  `GpioIn.map` (Code output, at most 3 pins) makes the output `map[code]`, a 28.0 case index, for
  the binary code of the pins. A map that is a base plus a step per high pin (`map[b] =
  map[0] + Σ (map[2^k] − map[0])`: always with one pin, any binary count, reversed or offset) is the
  fused code with `base` as its starting word and the steps as the pin weights (2 + 2 per pin
  instructions); any other map is a table, `case_{j}` read through `yreg` after the code (`yreg =
  data[code]; nop; accum0 = coeff[case_0 + yreg]·1`, 4 more). Which form is structural; the entries
  are tunable within it. `AuxAdc.zones` cuts the plain reading into N equal zones (edges `k/N`, a
  zone starts strictly above its edge) and outputs the zone's case: `accum1` holds the reading,
  `accum2` starts at `case_base` and adds `step_k = case_k − case_{k−1}` unless `reading −
  threshold_k ≤ 0` (`ucr` then `skip, acc0_lte_0`), 2N + 1 instructions, exact integer words; taper
  and smoothing don't apply. References: the editor's chains (`GPIOInput` → `BufferAlg` →
  `AdderAlg` → a lookup `DCinputmuxAlg` over one `DCInpAlg` per code; `AuxADCInput`, per edge
  `DCInpAlg` → `SubAlg` → `MaxAlg` with 0 → `BufferAlg`, `AdderAlg`, the lookup): class A, tested
  with Live edits of the entries.
- **GPIO out**: `regout[GPIO_n] = input` (2 instructions), or with `compare` 1.0 / 0 against
  `threshold` (5). No catalog cell writes a GPIO output: its own reference. The high level (1.0)
  and the timing are hardware-unverified (HARDWARE-TEST-PLAN §10.5).
- **Readback**: unlike `AuxADCInput` / `GPIOInput`, the native inputs have no readback tap yet
  (the Meter tap waits for [LIVE-READBACK-PLAN.md](LIVE-READBACK-PLAN.md)).
- **Cost** (instructions, data, parameters; native vs reference): 3-pin GPIO code 8, 1, 3 vs
  23, 7, 3; 12 GPIO levels 36, 12, 1 vs 72, 24, 1.
- **Tests** (`engine/tests/native_io.rs`, shared with the math and detection blocks below): class A
  at 1, 2, 3 and 8 channels (2 to 16 inputs for MinMax, 1 to 12 pins for GPIO in) over bursts of
  noise, exact silence, quiet noise and slow sines, toggling pins and ramping aux-ADC readings,
  comparing every `digout` and GPIO `regout` word, across Live edits of every tunable written as
  `param_diff`s (control outputs must switch both ways); SigmaStudio's code word for word where
  emitted; the silence flag's timing and GPIO word; envelope hold, decay and mean square; the
  hysteresis comparator against a model; the taper, smoothing and GPIO outputs functionally; GPIO
  codes against the optimiser; hazard-clean; tunables keep `same_layout` and touch only the block's
  words, equal structure keys ⇔ same layout; the `spi_map` snapshot; serde; Compatible lowering
  (spot-checked against hand-built designs); cost ratchet; bad settings are errors.

### Compare and Min / Max (`Native.Compare`, `Native.MinMax`; `native/compare.rs`, `minmax.rs`)

Presets: **Compare**, **Compare (hysteresis)**, **Crossing detect**, **Max**, **Min**, **Abs max**,
**Abs**. Tests in `engine/tests/native_io.rs` (see above).

| Block | Settings (S = structural, T = tunable) | Coefficients | Replaces | Class |
|---|---|---|---|---|
| `Native.Compare` | `channels` (1..=8) S, `mode` (`Above` / `Crossing` / `Zero` / `NonZero`) S, `hysteresis` S, `threshold`, `hysteresis_width`, `bit` (0..=27) T | `threshold`, `release`, `high` (as the mode uses them) | `ZeroCompareAlg`, `BufferAlg`, `ValueCrossAlg` | A (hysteresis: C) |
| `Native.MinMax` | `op` (`Max` / `Min` / `AbsMax` / `Abs`) S, `inputs` (2..=16 / 2..=15 / 2..=15 / 1..=8) S | none | `MaxAlg`, `MinAlg`, `AbsMaxAlg`, `AbsAlg` | A |

- **Compare**: `Above` latches `in − threshold` and loads `high` (2^bit, SigmaStudio's bit-select
  word; 23 = 1.0) when positive: 5 instructions per channel, class A against the SigmaStudio chain
  `DCInpAlg` → `SubAlg` → `MaxAlg` (with a 0 DC) → `BufferAlg` (18 instructions, 6 data words for
  one channel). With **hysteresis** each channel keeps its previous output (a `state_zm1` /
  `state` pair): cleared at or below `release = threshold − width`, set above `threshold`, else
  held; checked against a model on every sample. `Crossing` is `ValueCrossAlg`'s template per
  channel (a 1.0 pulse on the sample the input crosses, either way); `Zero` / `NonZero` are the grown
  `ZeroCompareAlg` / `BufferAlg` code. `CondAlg` / `CondAlg2` are not covered: their comparison is
  a per-instance structural `State` whose variants aren't captured.
- **MinMax**: the running result stays in `accum1`; each further input is latched against it and
  loaded only when it wins (2 instructions per input; `AbsMax` stores `|in|` once, after the NOP
  `accum0_abs` needs). Max of 16: 32 instructions, 1 data word instead of 77 and 2; min of 15: 30
  instead of 93. `Abs` is `AbsAlg` per channel.
- **Cost**: 8-channel crossing 104, 25, 1 vs 104, 32, 8 (instructions, data, parameters).

### Signal detect and envelope (`Native.SignalDetect`, `Native.Envelope`; `native/signal_detect.rs`, `envelope.rs`)

Presets: **Signal detect**, **Envelope (RMS)**, **Envelope (peak)**. Tests in
`engine/tests/native_io.rs` (see above).

| Block | Settings (S = structural, T = tunable) | Coefficients | Replaces | Class |
|---|---|---|---|---|
| `Native.SignalDetect` | `channels` (1..=8) S, `combine` (`Max` / `Sum`) S, `gpio` (MP0..=11 or none) S, `threshold_db` T, `duration_ms` T | `time_constant`, `floor`, `threshold` | `SignalDetectAlg` | A (the GPIO write: C) |
| `Native.Envelope` | `channels` (1..=8) S, `detector` (`Rms` / `Average` / `Peak` / `AccuratePeak`) S, `rms_tc_dbps`, `hold_ms`, `decay_dbps` T | `rms_tc` (RMS, average), `hold`, `decay` (+ `f1_b0..f3_a1` accurate peak) | `MonoEnvelopeDetectAlg`, `MonoRunAvgDetectAlg`, `MonoEnvelopePeakAlg`, `MonoEnvelopeAccuratePeakAlg` | A |

- **Signal detect**: SigmaStudio's code: the level is `|in|` (grown: the **sum** of the inputs'
  `|in|`); above the threshold an accumulator reloads to 16, otherwise it decays by
  `time_constant` per sample, and the output is **1.0 once it has decayed to 0.0001** (the level
  stayed at or below the threshold), 0 while there is signal: a silence / auto-standby flag.
  `Sum` is SigmaStudio's grown code verbatim (word for word); `Max` (default) detects the loudest
  channel, a running maximum in `accum1` (5 instructions per extra channel), class A against
  `AbsMaxAlg` → `SignalDetectAlg`. Duration uses SigmaStudio's `signal_detect_tc` formula; the flag
  rises `ln(160000)/ln(16) · duration · fs/2` samples after the signal stops (tested), i.e. ≈ 2.2 s
  per unit at 48 kHz, so SigmaStudio's default 120 is about 4 minutes. With `gpio`, the flag also
  goes to `regout[GPIO_n]` (one instruction; the reference ends in a `Native.GpioOut`).
- **Envelope**: every channel runs its SigmaStudio cell's template verbatim, generated from the
  catalog by `channels::template_channel` (pins and per-channel state renamed, coefficients
  declared once, scratch words `val`, `x_sq_hi`, `x_sq_lo` shared), so one channel is the cell
  word for word. Outputs are the cells' own: the RMS follower outputs the **mean square** (A²/2
  for a sine of amplitude A), the others a linear level; then hold for `hold` samples and a linear
  fall of `decay` per sample (tested). Not covered: `MonoEnvelopePeakExtDecayAlg` (decay from a
  pin), `MonoEnvelopeAccuratePeakExtDecayAlg` (SigmaStudio refuses its code), `MultiEnvelopeDetectAlg`
  (one channel per sample through coefficient-RAM stores, which the Sigma100 compiler has no form
  for) and the display-only level detectors (`LevelDet*`, `SingleBandLevelDet`, …).
- **Cost** (instructions, data, parameters): 8-channel max signal detect 47, 4, 3 vs 79, 7, 3;
  8-channel RMS envelope 248, 75, 3 vs 248, 96, 24.

### Mixer / router (`Native.Mixer`, `native/mixer.rs`)

One block for every mixing and routing job: M inputs × K outputs, each **N channels** wide, and
each output with its own **mode**. The generator emits, per output, the code of the SigmaStudio
cell that mode replaces (or cheaper code with bit-identical output), so every mode is class A
against that cell.

Presets: **Mixer** (2 → 1, 0 dB, the preset's channel count, so 2 channels mix two stereo pairs
into one), **Source select** (a clickless Select between two inputs), **Crossfade** (A = input 1,
B = input 2), **Router** (4 × 4, output k selects input k).

| Setting | Kind | Meaning |
|---|---|---|
| `channels` (1..=8) | structural | channels per input and output group: one crosspoint, selection or crossfade carries all of them |
| `inputs` (1..=15), `outputs` (1..=16) | structural | the matrix size, in groups |
| `outs[o].mode` | structural | `Mix`, `Select`, `Crossfade` or `Route` (missing entries are plain Mix) |
| `outs[o].clickless` | structural | Mix: every crosspoint ramps; Select: crossfade to a newly selected input |
| `outs[o].pin` | structural | Select / Crossfade: the index / position comes from a control input pin |
| `outs[o].a`, `outs[o].b` | structural | Crossfade: inputs A (position 0) and B (position 1) |
| `gains_db[o][i]` | tunable | Mix crosspoint gain in dB; `null` = off; missing = 0 dB |
| `outs[o].select` | tunable | Select: the input (0-based, clamped) |
| `outs[o].position` (0..=1) | tunable | Crossfade target |
| `outs[o].slew` | tunable | Select clickless: "SW Slew Rate" 6..=22; Crossfade: "Step" 1..=23 (2^-slew of the way per sample, default 12) |
| `route.input`, `route.pin` | structural | the input the Route outputs share; its index from a control pin |
| `route.select` | tunable | which Route output (in output order) carries the input; the others are 0 |

- **Pins**: control pins first (per output in order: `Select` / `Position` pins, the `Route` pin at
  the first Route output), then the inputs group-major (`Input 1 L`, `Input 1 R`, `Input 2 L`, …;
  mono `Input 1`, more than 2 channels `ch c`), the outputs the same way. `Mixer::pin_keys` names
  each pin (control / input group and channel / output group and channel): the editor keeps wires
  on the same key when a structural edit moves pins. A Select output has no control pin with one
  input, and the Route pin needs two Route outputs.
- **Body**, output by output (coefficients first, in output order, then the pins, the outputs'
  state, the outputs' code):
  - **Mix**: per channel `NxNMixer1940Alg`'s code grown to M inputs (M MACs into `accum0`, the
    cell's NOP, one store), the channels sharing the gains. **Clickless**: `MultCtrlMixerSlewAlg`'s
    code (a double-precision ramp per crosspoint stepping 2^-12 of the remaining distance, the
    ramped gain loaded into `yreg`, the mix in `accum1`); the ramps run once per group: channel 1
    accumulates in `accum2` next to channel 0, later channel pairs reload each ramped gain
    (`yreg = data[cv]; nop; MAC`). Equal ramps evolve identically, so this is a cell per channel
    sample for sample. One `mix_dif` scratch word for the block.
  - **Select**: `DCinputmuxAlg`'s code. Every non-clickless Select output of a block shares **one**
    copy of the inputs (a buffer per channel); the first index is loaded into `xreg` before the
    copies (which cover the load, so the cell's NOP goes), each next one between the previous
    output's last read and its store (never right before a `buffer + xreg` read). Parameter index:
    `xreg = coeff[select_out{o}]`; pin: `yreg = data[pin]; xreg = coeff[yreg]`. **Clickless**: the
    optimiser's shared crossfade (`optimise::shared_mux_lines`, the `OptMuxSlew` body:
    `DCinputmuxAlgSlew`'s code with its crossfade control run once for the group); with a parameter
    index its select read becomes `coeff[select]·1`. One input: a copy.
  - **Crossfade**: `XFadeAlg` grown to the group: one double-precision ramp, then per channel
    `position·B + (1 − position)·A` through `yreg`; a parameter position is read as
    `coeff[position]·1` instead of a DC cell and the pin.
  - **Route**: the Route outputs form one group: `IndexDemuxAlg`'s code over them (per channel a
    buffer of zeros, the input stored at `buffer + xreg`, the buffer copied to the Route outputs;
    `xreg` loaded once, one NOP before the reads, SigmaStudio's gap). One Route output: a copy.
  - Code that comes from a whole-cell generator (crossfade, clickless select, route) is moved into
    place by `mixer::code::section`: pins renamed to the block's, state prefixed with the output,
    coefficients given their block names.
- **Coefficients** (`spi_map` `Mixer{ord}_…`, output order): `gain_out{o}_in{i}`;
  `select_out{o}` (unless on a pin), `step_out{o}`, `stepcomplement_out{o}` (clickless,
  `DCinputmuxAlgSlew`'s `mux_slew_step` pair); `position_out{o}` (unless on a pin), `step_out{o}`
  (`2^-slew`); `route` (unless on a pin). Index words are SigmaStudio's 28.0 "radio index" (k LSBs
  of a 5.23 word), as its Mux Switch writes it; on a pin, the value SigmaStudio's
  index-selectable cells read. Gains: SigmaStudio's mixer formula `10^(dB/20)`.
- **Controls**: per Mix crosspoint (−30..+6 dB knob range; −∞ or below −138 dB is off), per
  clickless Select its slew rate, per Crossfade its position (unless on a pin) and slew. Tunable
  settings: Selected (per Select output), Routed to.
- **Reference** (Compatible mode), output by output: per channel an `NxNMixer1940Alg` row
  (clickless `MultCtrlMixerSlewAlg`), a `DCinputmuxAlg` (clickless `DCinputmuxAlgSlew`) grown to
  M + 1 inputs, or (≤ 10 channels per cell) an `XFadeAlg`; per channel of the Route group an
  `IndexDemuxAlg` grown to its size; a `DCInpAlg` holding each parameter index / position; a 0 dB
  one-input `NxNMixer1940Alg` where an output only copies an input. **Class A** for every mode and
  for mixed blocks. Word for word: a mono Mix output and its matrix-mixer row; a Crossfade with a
  position pin and `XFadeAlg`; a clickless Select with a pin and the optimiser's Optimised program
  of its reference (`OptMuxSlew`).
- **Also matched sample for sample**: `monoMuxSwSlew` / `StMuxSwSlew` (a clickless Select with a
  parameter index, default slew rate); `DCinputmux_stereo_Alg` and `StereoIndexDemuxAlg` (stereo
  Select / Route, whose interleaved buffers and doubled index give the same samples);
  `MultCtrlMixer1940Alg`, `SingleCtrlMixer1940`, `SingleCtrlMixerNEW1940`, `SingleCtrlMixerSLEW`
  (equal crosspoint gains, equal ramps) and `AdderAlg` (all crosspoints 0 dB) as one Mix output.
- **Class B** against the generic way to mix in SigmaStudio, a `Gain1940AlgNS` per crosspoint and
  an `AdderAlg` per output: the gain cells floor every product to 28 bits on their store, the mixer
  floors the exact sum once, so the mixer's output is 0..=M−1 LSB **above** the gain-and-adder
  output (Σ⌊pᵢ⌋ ≤ ⌊Σpᵢ⌋ < Σ⌊pᵢ⌋ + M), with no saturation. Measured: 4→1 within 0..1 LSB, 5→3
  within 0..4, 8→2 within 0..6.
- **Replaces**: `NxNMixer1940Alg`, `MultCtrlMixer1940Alg`, `MultCtrlMixerSlewAlg`,
  `SingleCtrlMixer1940`, `SingleCtrlMixerNEW1940`, `SingleCtrlMixerSLEW`, `AdderAlg`, `XFadeAlg`,
  `DCinputmuxAlg`, `DCinputmux_stereo_Alg`, `DCinputmuxAlgSlew`, `monoMuxSwSlew`, `StMuxSwSlew`,
  `IndexDemuxAlg`, `StereoIndexDemuxAlg`.
- **Cost** (instructions, data, parameters; never more than the reference): Mix rows as the
  reference (4→2: 12, 2, 8), gains shared across channels (stereo 3→2: 6 parameters instead of 12);
  clickless stereo 3→2 72, 29, 6 instead of 128, 56, 12; Select 1×2 7, 3, 1 instead of 11, 4, 1,
  clickless stereo 3-input 70, 24, 3 instead of 120, 41, 5, clickless 8-channel 2-input 120, 40, 3
  instead of 458, 153, 17; Crossfade 16, 7, 2 instead of 18, 8, 2; Route 1→2 12, 4, 1 instead of
  15, 5, 1. Against separate one-output blocks: a 4 × 4 router (Select per output) 20, 8, 4
  instead of 44, 20, 4 (stereo 36, 16, 4 instead of 84, 40, 4); a Select and a Mix output in one
  block cost what they cost apart. Against gains + adders: 4→1 6 instructions and 1 data word
  instead of 18 and 5, 8→8 80 and 8 instead of 272 and 72.
- **Demux**: Route outputs keep one index word for the group and can take it from a pin. The same
  routing as Mix outputs (one input, crosspoints 0 dB / off) takes fewer instructions and data
  (1→2: 6, 2, 2 instead of 12, 4, 1; 1→8: 24, 8, 8 instead of 36, 16, 1) but a word per output, and
  a destination change writes two words.
- **Settling**: a settled clickless Select still sums two rounded voices, so its output can sit 1
  LSB off the selected input (SigmaStudio's cells do the same).
#### Tests

`engine/tests/native_mix.rs`: class A against `reference()` per mode at several sizes and channel
counts (Mix 1×1 to 15×3, 2×12 and 2 / 3 / 5 channels, clickless or not; Crossfade 1 to 8
channels, position on a pin or not; Select 1×2 to 8×2 and 1×15, clickless or not, on a pin or not;
Route 1×2 to 3×4 and 1×12), and blocks mixing every mode (with and without control pins), routers
sharing one input copy, degenerate groups (one-input Select, one-output Route, a crossfade of one
input), each with mid-run `param_diff` changes of every tunable (gains on and off, selections,
positions, slew rates, the route), so clickless ramps match sample for sample; functional checks
(a selection switches at once or crossfades and settles, a crossfade settles on
`position·B + (1 − position)·A`, a route zeroes the other outputs, a router carries its inputs);
word-for-word programs; sample for sample against every cell listed under *Replaces*; the class B
bound; every program hazard-clean; channels sharing coefficients; tunables keeping `same_layout`
and touching only the block's words, equal structure keys ⇔ same layout; the `spi_map` snapshot;
serde round trips and settings from older files; Compatible
lowering; the cost ratchet and the savings against separate blocks (printed with `--nocapture`);
presets; controls. `editor/src/native_mixer.rs`: structural edits keep every wire on its pin key,
tunable matrix edits are parameter-only in both modes, projects with the replaced blocks load as
mixers that compile to the same program, the matrix renders headlessly.

## Editor side (`editor/src/native.rs`)

- **Node**: a native block is a `Kind::Cell("Native.<Name>")` node with `Node.native:
  Option<NativeBlock>`. Its pins come from `pins()` (`Node::refresh_native`; inputs first, then
  outputs, so `App::engine_pin` numbers them `P1..` without a class lookup) and its `params` mirror
  `coeff_values()` (informational: the engine compiles from the settings). Coefficient names, where
  the editor shows them, come from `compile::coeff_names` on a cell carrying the real settings
  (`Node::native_coeff_names`), not from the class-wide `support::coeff_names`.
- **Project file**: `NodeDoc.native: Option<NativeDoc>` (`#[serde(default)]`, so format v1 is
  unchanged for older files). `NativeDoc` is untagged: `Known(NativeBlock)` in the block's own
  encoding (`{"Gain": {...}}`), else `Unknown(RawValue)`, any MessagePack value kept exactly as
  decoded (integer signs and float widths preserved, so it re-encodes to the same bytes). A block
  this build can't read (a newer version's block, or a settings shape it can't parse) loads as an
  **unsupported placeholder**: `Node.native = None`, the raw value in `Node.native_raw`, pins taken
  from the wires saved with it (`fit_placeholder_pins`, growing only, at most 64), title
  "*Name* (unsupported)" and a "!" note (`App::native_note`). `build_ic` adds it without settings,
  so the compile fails on that node with "a native block this version doesn't know" instead of
  dropping it; saving (and undo snapshots) write the raw value back unchanged. Known settings are
  `sanitize()`d on load; settings on a non-native node are dropped, and a registered class without
  usable settings starts from its defaults.
- **`build_ic`**: `ic.add_native(settings)`. Compatible mode lowers it in the engine.
- **Cell → node mapping**: `build_ic` ids are `0..cell_owners().len()`. Lowering keeps the native
  cell's id for its first reference cell and gives the others fresh ids after that, in emission
  order; `App::compiled_cell_owners` appends them (Compatible only), so `node_of_cell` (compile
  errors, the switch budget, meters) maps every lowered cell back to its native node. The switch
  budget reads costs by cell id.
- **Panel** (`App::native_props`): generic, from the generator's metadata. Settings
  (`NativeGen::settings`): counts as combos (as a number field past 32 values), choices as combos,
  flags as checkboxes, each with its help as hover text; a change goes through
  `App::set_native_setting`, which re-derives the pins and drops wires on removed pins (tunable
  ones change no pin). Controls (`NativeControl`): sliders with unit and range, through
  `App::set_native_control`. Live tuning sees a parameter-only diff for both. The collapsed
  "Advanced" section lists the coefficients. The canvas title is the block's name (`native_title`:
  "DC blocker" for a first-order block set to it). Response editors replace the generic view:
  - **Native.EQ** reuses the SigmaStudio EQ cells' editor: its response plot with draggable band
    points (`properties::response_plot`) and its band columns (`properties::band_grid`, generic over
    the band type) with the native band controls (type menu grouping the 19 band types by shape
    with a design / order sub-menu, frequency, boost, width with its unit toggle, gain, bypass).
    The columns are the band sliders, so only Output Gain stays a slider.
  - **Native.Crossover** has its own designer (`editor/src/native_crossover.rs`,
    `App::native_crossover_editor`) for any way count: the crossover plot shared with the
    SigmaStudio crossover cells' designer (`properties::crossover_plot`: each band's magnitude, the
    **Sum** of the bands' complex responses in white, so gains, polarity and phase show, and
    optionally the sum's wrapped phase below) with a draggable handle per split (two when the
    split is unlinked), a Link checkbox per split, the Phase-aligned checkbox (3+ ways; greyed out
    with a reason unless every split is Linkwitz-Riley of one order), and a column per band with
    its low corner (high-pass edge: frequency, type), high corner (low-pass edge), gain and Invert.
    Channels, Ways and Precision stay generic settings; there are no sliders. A way or channel
    change goes through `App::set_native_crossover`, which moves each output wire to the pin of the
    same (channel, band) (`native_crossover::pin_moves`: outputs are numbered by channel, then
    band, so a way change renumbers them) and drops the wires of removed channels or bands.
  - **Native.FirstOrder** shows its curve with a draggable corner (not for the DC blocker, whose
    cutoff is below the plot).
  - **Native.Compressor** has the SigmaStudio compressor cells' curve editor
    (`App::native_compressor_curve`, the plot shared as `properties::curve_plot_editor`): Mode
    Standard (Threshold, Ratio, Gate, Gate ratio) or Breakpoints (draggable on the transfer-curve
    plot and listed, add / remove), Hard / Soft knee, Reset 1:1. Switching to Breakpoints starts
    from the current curve's points (the same table words); back to Standard drops them and the
    kept threshold / ratio / gate apply again. The time constants (RMS TC, Hold, Decay) and Post
    Gain stay sliders.
  - **Native.Delay** shows Max delay and each Delay as the SigmaStudio delay cells do
    (`App::native_delay_editor`): in ms, metres or samples (double-click a label to switch; the
    unit preference is shared with those cells), each with what it is in samples, and the memory it
    reserves. Typed ms and metres round up to the next sample as SigmaStudio's delay cells convert
    their ms field (`delay::samples_for_ms`, `samples_for_metres`); a value shown for a whole
    sample stays on it.
- **Mixer matrix** (`editor/src/native_mixer.rs`): the mixer replaces the generic settings and
  sliders with a matrix, a row per input and a column per output (groups labelled "In 1 (L/R)"),
  the channel count, input and output counts above it. Per column: a mode menu (Mix, Mix
  clickless, Select, Select clickless, Crossfade, Route); in each input row a dB field (Mix: drag
  to the bottom or type "off" for off, right-click for 0 dB / off), a radio (Select), A / B buttons
  (Crossfade) or, for the Route columns, one shared radio row (the routed input: a radio in another
  row moves it, a structural edit); below, the control-pin checkboxes, crossfade positions and slew
  rates. Structural edits go through `App::set_native_mixer`, which re-derives the pins and moves
  each wire to the pin with the same `mixer::PinKey` (control, input group and channel, output group
  and channel), dropping only wires of removed pins; `App::set_native_setting` takes the same path
  for the mixer. Tunable edits (gains, selections, positions, slew rates, the route destination)
  only write parameters. The canvas title follows the routing (`native_mixer::mixer_title`:
  Source select, Crossfade, Router, Demux, else Mixer), so the toolbox reveals the matching preset.
- **Toolbox**: one entry per **preset** (`CatEntry.preset`, key `native:<label>`), placed by
  `Spawn::Native(preset)` with the preset's settings (`App::spawn` / `spawn_at` →
  `App::apply_preset`), listed first in its class's category (`families::category`).
  `entry_for(class)` is the class's first preset's entry; a node reveals the preset its title names
  (`App::node_toolbox_key`). `NativeInfo::replaces` names the SigmaStudio classes a block fully
  covers; those are hidden by default like legacy and duplicate cells, with a note naming the block
  (shown before the legacy note). A SigmaStudio family with nothing left offered is hidden with its
  members (mute, 2nd-order filter, mux…), else its entry places the first variant still offered (the
  gain family, **Gain (SigmaStudio)**, places `ExtSWGainDB`). A SigmaStudio cell or family titled
  like a preset gets " (SigmaStudio)" (Delay, Mixer, Clipper), so titles stay unique. The **Show
  SigmaStudio cells** checkbox lists all of them. Imported SigmaStudio projects keep their
  SigmaStudio cells. A native Delay at 0 samples gets the Compatible-mode note SigmaStudio's delay
  cell gets.
- **Tests** (`editor/src/native.rs`, `toolbox.rs`): every preset at 1 and 2 channels plus one
  variant per setting (each flag flipped, each choice moved on, counts at 3) with every control
  moved, built through `build_ic`, simulates sample-identical in both compiler modes to the
  document built in the editor from its SigmaStudio reference cells (a grown EQ cell as chained
  single-section cells, the editor's EQ cells holding one section; select / position pins fed
  valid indices; a folded 2/3-way crossover's inverted MID / 2-way HIGH band, class B, within a few
  LSB); every variant round-trips through the project file byte for byte; broken
  settings of every class are repaired on load; tunable settings are parameter-only in both modes
  and keep the wires, a structural one rebuilds; Gain's channel / link edits, the unknown-block
  placeholder, lowered cells mapping back to their node; each preset places its class with its
  settings (drag and click); every replaced cell is hidden with a note and still compiles; the
  band menu reaches every type once. The fuzz documents carry one of every preset at 2 channels
  (over the instruction limit) and one per class at 1 channel (compiles), so every panel renders
  headlessly, with and without a compiled program.

### Switch / Case and multiplexers

In Optimised mode the editor builds a Switch / Case's outputs and a multiplexer node
(`editor/src/switch_native.rs`) as native blocks instead of SigmaStudio's index muxes and the
selector's generated chains (Compatible mode keeps those exactly):

- **One `Native.Mixer`** with one Select output whose channel groups are the switch's outputs (a
  multiplexer's L / R): inputs are the cases, so one index load (instant) or one crossfade control
  (clickless) serves every output, and the instant Select copies the inputs once. More than 8
  outputs take a mixer per 8. Clickless = the switch's Slewed (step 12, SigmaStudio's default; a
  slewed index mux node keeps its own SW Slew Rate).
- **Selection**: Panel = the Select's own `select_out1` word (no source cell; a panel switch is a
  parameter write, Live does a safeload); Pin = the Select's control pin; GPIO = `Native.GpioIn`
  with `map` (the selector's mapping table); Pot = `Native.AuxAdc` with `zones`. The source's output
  is the case index, so it is the readback tap the Compatible lookup was (`App::lookup_cell`: the
  node's first cell in Optimised mode).
- **Kept as SigmaStudio cells**: a clickless Mux on the panel (the Mux Switch, mono or stereo) and a
  clickless one-output switch on the panel run the same code as the Select with two parameter words
  fewer (their step is built in); a slewed index mux node whose rate isn't a Select rate.
- **Mapping**: `App::build_ic_in(mode)` and `App::cell_owners_in(mode)` build the same cells in the
  same order (source, then mixers), so `engine_ids`, `compiled_cell_owners`, `node_of_cell`, the
  switch budget and meters follow the mode. Compatible lowering is not involved: Compatible mode
  never sees these native blocks.
- **Validation**: class A. `switch_native::tests` run every selector (panel, pin, GPIO, pot) ×
  clickless on / off, switches of 1, 2, 3 and 9 outputs and mono / stereo multiplexers, in both
  modes in the simulator with the case changed mid-run (panel and pin as Live parameter writes, the
  GPIO / pot tables edited, pins toggling and the pot ramping): every output word of every sample
  equal. Also: undriven cases read the zero source, Analyze explains every word of the Optimised
  programs, the readback tap reads the case, and the cost table (below) never takes more
  instructions or data than the SigmaStudio cells' Optimised program.
- **Cost** (instructions / data / parameter words of the whole test design, `switch_and_mux_costs`
  with `--nocapture`; Compatible → Optimised with SigmaStudio cells → Optimised native):

  | Design | Compatible | Optimised, SigmaStudio cells | Optimised, native |
  |---|---|---|---|
  | `examples/gpio_2way_switch` (3 out, GPIO, clickless) | 301 / 132 / 33 | 190 / 94 / 27 | 190 / 94 / 28 |
  | `examples/gpio_source_select` (stereo Mux, 2-pin table) | 171 / 60 / 10 | 113 / 40 / 8 | 96 / 31 / 8 |
  | switch 2 cases × 4 out, panel, clickless | 268 / 88 / 12 | 268 / 88 / 12 | 124 / 40 / 11 |
  | switch 4 cases × 4 out, panel, instant | 118 / 41 / 17 | 118 / 41 / 17 | 105 / 40 / 17 |
  | switch 4 cases × 4 out, pin, instant | 118 / 41 / 17 | 118 / 41 / 17 | 108 / 41 / 17 |
  | switch 4 cases × 4 out, pin, clickless | 310 / 105 / 25 | 166 / 57 / 19 | 166 / 57 / 19 |
  | switch 4 cases × 4 out, GPIO, instant | 153 / 54 / 22 | 122 / 41 / 18 | 112 / 41 / 18 |
  | switch 4 cases × 1 out, pot, instant | 107 / 37 / 15 | 107 / 37 / 15 | 37 / 11 / 11 |
  | switch 4 cases × 4 out, pot, clickless | 386 / 131 / 35 | 242 / 83 / 29 | 173 / 57 / 25 |
  | mux mono instant × 3, pot | 76 / 27 / 8 | 76 / 27 / 8 | 25 / 8 / 5 |
  | mux stereo clickless × 3, panel | 86 / 30 / 1 | 86 / 30 / 1 | 86 / 30 / 1 (kept) |

  Where nothing is won: a clickless switch or Mux on a pin or on GPIO pins whose table is a binary
  count (the optimiser's shared crossfade and fused GPIO code were already this code; the GPIO
  case map adds one `base` word so that table edits stay parameter writes), and the clickless
  panel cases kept as Mux Switch cells. The instant Select saves 1 to 4 instructions per output,
  the panel's DC source and the GPIO lookup go, and pots gain the most (their chain was about 14
  instructions per zone edge, against 2).

### Loading older files

Settings and toolbox keys saved by earlier builds load as the current blocks. The settings
conversions live in the engine (`gain::Legacy`, `mixer::legacy`, `crossover::Saved`); the editor
applies the block conversions when a node is read (`native::migrate_merged_block`, which also runs
`native_mixer::migrate_mixing_block`), keeping the wires. Each conversion is tested to give the same
output as before.

- **Gain**: `Native.Volume`, `Native.Mute` and `Native.Polarity` open as the equivalent Gain:
  Volume → clickless; Mute → linked 0 dB, clickless with `slew_step` 10 (`MuteSWSlewAlg`'s step at
  48 kHz, `2^-10`) or plain; Polarity → unlinked 0 dB with the same flags. Their `spi_map` names
  change (`Volume1_target` → `Gain1_gain`, `Mute1_mute` → `Gain1_gain`, `Polarity1_sign_ch2` →
  `Gain1_gain_ch2`, the ordinals counting every Gain), and a clickless Mute drops `MuteSWSlewAlg`'s
  two NOPs.
- **Mixer**: `Native.Crossfade` → one Crossfade output over two inputs, `Native.Mux` → one Select
  output, `Native.Demux` → one input and Route outputs, with the same pins in the same order; a
  mixer without `outs` whose `clickless` was set → every output a clickless Mix (`MixerRepr`).
  `NativeBlock` has no variants for them, so the editor reads them as an unknown block and converts
  them; their channel counts are clamped to 8.
- **Crossover**: 2 / 3-way settings with fixed band fields, see
  [Crossover](#crossover-nativecrossover-nativecrossoverrs).
- **Toolbox favourites** (`toolbox::toolbox_key`): a class name (`Native.Gain`) maps to the class's
  first preset; the merged blocks' classes and presets, and the "Crossover 2-way" / "Crossover
  3-way" presets, map to the preset doing their job.

## Adding a block: checklist

1. `engine/src/native/<name>.rs`: a settings struct (`#[derive(Debug, Clone, PartialEq,
   Serialize, Deserialize)]`, `#[serde(default)]`, a `Default`, `channels: u16` if it has
   channels) and its `CLASS` constant. Shared helpers (channel checks, pin labels and layouts, SigmaStudio's
   control formulas) are in `native/channels.rs`.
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
   entry (name, description, `replaces`: only SigmaStudio classes whose behaviour the block fully
   covers) and its `PRESETS` entries, plus its toolbox category in the editor's
   `families::category`.
7. Tests in `engine/tests/native_<name>.rs`: simulator comparison with `reference()` (class A, B or
   C, stated), a mid-run `param_diff`, structure vs tunable, the `spi_map` snapshot, serde round trip
   and tolerance, Compatible lowering, the cost ratchet.
8. Document it here, in its toolbox place (settings table, body, reference, cost, tests), and
   update [NATIVE-PLAN.md](NATIVE-PLAN.md).
