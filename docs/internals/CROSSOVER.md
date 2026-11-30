# Crossover filters: cell behaviour, design math and compilation

How SigmaStudio's `CrossoverFilter{2,3}WayAlg{SP,DP}` cells behave (determined by analysing
SigmaStudio for interoperability) and how `engine/src/filter.rs` reproduces them. Validated
byte-exact against a reference 2.1 project compiled by SigmaStudio (two double-precision 2-way
crossovers): the whole program including both crossover bodies, the `spi_map`, and the crossover
parameter words in the board's EEPROM.

## 1. Cell behaviour

### The cell templates are stubs
The catalog `get_Code()` dumps for the crossover cells are only an **input-tap stub** — the biquad
sections and their coefficients are generated **dynamically** at compile time from the crossover
control UI, not from a static template. The captured template of `CrossoverFilter2WayAlgSP`:

```
START_CELL
#define_data _in auto
#define_data _out auto
#define_data _out auto
#define_spi_coeff LowInvert_@inst @auto_coeff
accum0 = 0 + coeff[LowInvert_@inst] * data[_in];
nop
data[biquad_in_zm0_0_@inst] = accum0
...
```

`3Way` variants add a `HighInvert_@inst` coeff and a third `_out`. `SP` = single-precision,
`DP` = double-precision (the DP variant is what appears in real projects).

### Coefficient layout (from the reference project's spi_map + EEPROM)
The 2.1 reference project contains two 2-way DP crossovers. The `spi_map.dat` names, and the decoded
5.23 values from the board's EEPROM (`testdata/e2prom.bin` in the adau-editor-re repo, param RAM
base = byte offset 70, 4 bytes/word), for `CrossoverFilter2WayAlgDP1` (param addrs 72..92):

| name        | value        | role                              |
|-------------|--------------|-----------------------------------|
| LowInvert   |  1.00000000  | low-output polarity (±1.0)        |
| B0_0 B1_0 A1_0 B2_0 A2_0 | 9.501e-5, 1.9014e-4, 1.97223, 9.501e-5, -0.97261 | LP section 0 |
| B0_1 … A2_1 | (identical to section 0) | LP section 1 |
| B0_2 B1_2 A1_2 B2_2 A2_2 | 0.98621, -1.97242, 1.97223, 0.98621, -0.97261 | HP section 2 |
| B0_3 … A2_3 | (identical to section 2) | HP section 3 |

Key structural facts:

- **Per-section coefficient order in param RAM is `[B0, B1, A1, B2, A2]`** — B and A interleaved,
  *not* the usual `b0 b1 b2 a1 a2`.
- The 2-way **DP cell always emits 4 sections**: sections 0,1 = the LOW (low-pass) band, sections
  2,3 = the HIGH (high-pass) band.
- `A1`/`A2` are shared (identical) across all 4 sections → same denominator → same corner freq.
- `LowInvert` (and `HighInvert` for 3-way) is a polarity multiplier: `+1.0` normal, `-1.0` inverted.

### The design that produced those numbers
Solved exactly (to 5.23 quantization noise, ~1e-7): the reference crossover is a **2-way
Linkwitz-Riley 4th-order @ fc = 150 Hz, fs = 48 kHz**. Each biquad uses the standard **RBJ
bilinear-transform** low-pass / high-pass formulas with **Q = 1/√2** (Butterworth). LR4 is realized
as **two cascaded identical 2nd-order Butterworth sections** — which is exactly why sections 0 and 1
(and 2 and 3) are identical.

RBJ formulas (`w0 = 2π·fc/fs`, `alpha = sin(w0)/(2Q)`, `a0 = 1+alpha`):

```
LP: b0 = b2 = (1-cos w0)/2 / a0 ; b1 = (1-cos w0)/a0
HP: b0 = b2 = (1+cos w0)/2 / a0 ; b1 = -(1+cos w0)/a0
both: A1 = 2cos(w0)/a0 ; A2 = -(1-alpha)/a0   (ADAU-stored = negated TF denom)
```

**ADAU sign convention:** the DSP computes `y = b0·x + b1·x1 + b2·x2 + A1·y1 + A2·y2`, so the
stored `A1,A2` are the *negated* transfer-function denominator coefficients (`A1 = -a1`, `A2 = -a2`).

### Coefficient generator (`GetCoeffs` + `FilterMath`)
SigmaStudio's `ADICtrls.Filters.CrossoverFilterBaseAlg.GetCoeffs(type, freq, gainDb, FS)` builds
each band; the designs live in `CustomADIControls.FilterMath` (`CustomControls.dll`), and
`filter::crossover_sections` is a port of both. `type` is the band dropdown index
(`CrossOverEditor` combo, identical for every band); high-pass adds 10. The 3-way mid band is
`GetCoeffs(midLowType+10, f1, gain)` (MIDLOW) then `GetCoeffs(midHighType, f2, 0)` (MIDHIGH),
written LOW, MIDLOW, MIDHIGH, HIGH.

| idx | dropdown label | sections (gain on the FIRST section only) |
|---|---|---|
| 0 | Linkwitz-Riley 12 | 1st, 1st |
| 1 | Linkwitz-Riley 24 | BW2, BW2 |
| 2 | Linkwitz-Riley 36 | BW3(Q=1), 1st, BW3(Q=1), 1st |
| 3 | Linkwitz-Riley 48 | BW4₀, BW4₁, BW4₀, BW4₁ |
| 4 | Butterworth 12 | BW2 |
| 5 | Butterworth 18 | BW3(Q=1), 1st |
| 6 | Butterworth 24 | BW4₀, BW4₁ |
| 7 | Bessel 12 | Bessel2 |
| 8 | Bessel 18 | Bessel2, 1st (via `ButterFirstOrderFilters`, filter 2 inactive) |
| 9 | Bessel 24 | Bessel2, Bessel2 (two IDENTICAL sections — not a true 4th-order Bessel) |

- 2nd-order sections: RBJ LP/HP, `alpha = sin(w)/(2Q)`, `w = π·2·f/Fs`, band gain
  `10^(g/20)` folded into the B coefficients. BW2 `Q = 1/√2`; Bessel2 `Q = 1/√3` at the **nominal**
  corner (no group-delay normalisation); BW-N section `i`: `Q = 1/(2·sin(π/N·(i+½)))`, so the
  high-Q pair comes FIRST (BW4: 1.307 then 0.541).
- 1st-order (`ButterFirstOrderFilter`): `A1 = (s−c−1)/(s+c+1)`, LP `B0 = B1 = g·s/(s+c+1)`,
  HP `B0 = −B1 = g(1+c)/(s+c+1)` — the bilinear 1st-order filter. There is no 1st-order-only
  crossover slope; our `FilterType::Butterworth1` has no SigmaStudio counterpart.
- SigmaStudio has no Chebyshev/elliptic crossover options (those `FilterMath` designs serve other cells).

## 2. Implemented (`engine/src/filter.rs`)

Pure Rust, no new dependencies. Public API the compiler AND the UI can call:

```rust
pub struct Biquad { pub b0, b1, b2, a1, a2: f64 }   // TF form (a0 = 1)
impl Biquad {
    pub fn to_adau(&self) -> [f64; 5];               // [B0, B1, A1, B2, A2], A = -a
    pub fn adau_a1(&self) / adau_a2(&self) -> f64;
    pub fn response_db(&self, freq, fs) -> f64;
}

pub enum Pass { Low, High }

// SigmaStudio's 10 crossover families, discriminant = GetCoeffs dropdown index
pub enum CrossoverType { LinkwitzRiley12, LinkwitzRiley24, LinkwitzRiley36, LinkwitzRiley48,
                         Butterworth12, Butterworth18, Butterworth24, Bessel12, Bessel18, Bessel24 }
impl CrossoverType { pub const ALL; pub fn index/from_index/label/num_sections; }  // Default = LR24
pub fn crossover_sections(ty, pass, freq, gain_db, fs) -> Vec<Biquad>;  // port of GetCoeffs

// The crossover exactly as SigmaStudio's cell stores it (`ReceiveData`), see §4
pub struct CrossoverEdge { ty: CrossoverType, freq: f64 }
pub struct Crossover {
    ways, low, low_gain_db, low_invert,
    mid_low, mid_high, mid_gain_db,          // 3-way MID: HP edge then LP edge
    high, high_gain_db, high_invert, fs,     // high_invert: 3-way only
}
impl Crossover {
    pub fn two_way(ty, freq, fs) / three_way(ty, f_low, f_high, fs) -> Self;  // uniform shorthands
    pub fn bands(&self) -> Vec<Vec<Biquad>>;          // per-output cascades, writeFilterData order
    pub fn band_response_db(&self, band, freq) -> f64;
    pub fn coeff_layout(&self, inst: Option<u32>) -> Vec<(String, f64)>;  // spi_map order+values
}

// Uniform shorthand (one FilterType for every edge, unity band gain); `Crossover: From<Self>`
pub enum FilterType { Butterworth2, Butterworth4, LinkwitzRiley2, LinkwitzRiley4, Bessel2, Bessel4 }
pub enum Polarity { Normal, Inverted }
pub enum Ways { Two, Three }
pub struct CrossoverDesign { ways, ftype, fc_low, fc_high, low_polarity, high_polarity, fs }
impl CrossoverDesign { pub fn two_way_lr4(fc, fs) -> Self; bands(); coeff_layout(); }

pub fn design(pass, ftype, fc, fs) -> Vec<Biquad>;   // = crossover_sections(ftype→type, gain 0)
pub fn response_db(cascade: &[Biquad], freq, fs) -> f64;   // cascade magnitude
pub fn crossover_ir_body(x: &Crossover) -> Vec<String>;     // dynamic IR body (see §3)
pub fn crossover_ir_body_dp(x: &Crossover) -> Vec<String>;
```

### Tests
- LP/HP section coefficients vs the reference board's decoded EEPROM (LR4 @ 150 Hz), tol 3e-5.
- The full 21-entry `(name, value)` layout vs the reference `spi_map.dat` + EEPROM (names *and*
  values byte-exact).
- `crossover_sections_match_sigmastudio_getcoeffs` — all 10 families × LP/HP × 17 points
  (corners 40 Hz–12 kHz, band gains 0/−3.5/+6/−1 dB, Fs 44.1/48/96 kHz; 748 sections) against
  `testdata/crossover_getcoeffs.txt` in the adau-editor-re repo: SigmaStudio's own `GetCoeffs`
  output for those settings (generated on Linux by that repo's `tools/crossover_getcoeffs/`).
  Bit-identical f64 on linux-gnu (same glibc libm); ≤4 ULP elsewhere; the 5.23 param words
  must match everywhere.
- DC gain, −3 dB Butterworth corner, −6 dB Linkwitz-Riley corner, 6/12/24 dB-per-octave slopes,
  HP DC rejection, ADAU sign convention, 3-way layout shape, IR-body structure, band gain on the
  first section only, Bessel24 = 2× Bessel12, BW24 high-Q-first.

Slope tests deliberately probe well below Nyquist: digital biquads warp toward Nyquist (bilinear
transform), so the ideal analog dB/oct slope only holds for f ≪ fs/2.

## 3. Compile wiring: SP + DP, byte-exact vs the reference project

### The generator (SigmaStudio's `Code` getter)

`filter::crossover_body(design, dp)` reproduces the code SigmaStudio's
`CrossoverFilter{2,3}WayAlg{SP,DP}` cells generate (with `CrossoverFilterBaseAlg`) line for line; `crossover_ir_body` (SP) and
`crossover_ir_body_dp` (DP) are thin wrappers, and `compile::cell_template` picks DP for any
`…AlgDP` class. Per output band (sections numbered globally, LOW → [MID →] HIGH):

```
#define_spi_coeff B0_n, B1_n, A1_n [, B2_n, A2_n]            ; per section
#define_data biquad_in_zm{[2],1,0}_first                     ; band's first section only
#set_shiftreg_len 2 / biquad_zm{2,1,0}_n / #end_set_shiftreg  ; every section
#define_data biquad_zm{[2],1,0}_lo_n                         ; DP only
accum0 = 0 + coeff[T] * data[_in];  nop;  data[biquad_in_zm0_first] = accum0
  ; T = LowInvert (LOW band), HighInvert (3-way HIGH band), else 2_POW_P0
per section n (DP):
  accum0 = 0 + A1*zm1_lo [; + A2*zm2_lo]
  accum0 = accum0_shiftright23 + A1*zm1 [; + A2*zm2]
  + B0*x0 + B1*x1 [+ B2*x2]   ; x = biquad_in_zm* (first section) or the PREVIOUS section's biquad_zm*
  nop;  data[biquad_zm0_n] = accum0;  [data[_out] = accum0 (band's last section)]
  data[biquad_zm0_lo_n] = accum0_shiftleft23
SP: the same without the _lo slots, the lo MACs and the shiftleft23 store (feedback starts at A1*zm1).
```

Facts this pinned down:

- Each band taps `_in` **directly** (the old SP body latched it into an `xover_in` slot — an
  invention). `compile::subst_io` now maps every `_in` reference to the one input pin when a cell
  has a single `_in` (SigmaStudio names refs by pin, `P1_in`); this also fixes single-pin catalog
  cells that reference `_in`/`_out` more than once (e.g. `limiterAlg`, grown splitters), which
  previously resolved the 2nd+ reference to `data[0]`.
- Section `j>0` reads section `j-1`'s output shift register as its input — no copy instruction.
- A **1st-order section** (`B2 == 0 && A2 == 0`, e.g. LR2 = 2× 1st-order Butterworth) drops
  `B2`/`A2` coeffs, the `biquad_in_zm2`/`zm2_lo` slots and the zm2 MACs; `coeff_layout` follows.
- Coefficient VALUES for every SigmaStudio crossover type come from `filter::crossover_sections`
  (port of `GetCoeffs`, see §1); `FilterType` maps onto it via `crossover_type()`.

### Validation

- **Byte-exact program:** a `compile::tests` test rebuilds the whole 2.1 reference schematic
  (in the adau-editor-re repo) from its `net_list.cir2` (In 6ch → 72× DCInpAlg → 2×
  `CrossoverFilter2WayAlgDP` LR4@150 Hz → AdderAlg(2) → EQ1940Invert, 4 DACs) and matches the real
  `program_data.dat` word for word (266 instructions, both DP crossover bodies at words 156–251),
  the real `spi_map.dat`, and the `compiler_output.txt` RAM usage (144 data / 115 param).
- **Byte-exact params:** the 42 crossover param words equal the board's `e2prom.bin` byte for byte.
- **SP / 3-way:** same generator code path as the DP oracle (SigmaStudio's SP and 3-way getters
  differ only as modeled), but no SP or 3-way program oracle exists — functional only.

### Wiring into `compile_ic`

`In → CrossoverFilter2WayAlg{SP,DP} → Out (×2 DAC)` compiles end-to-end. Entry points:

- **`schematic::CellInstance`** gained an optional `design: Option<filter::Crossover>`, plus
  `Ic::add_crossover(cell_type, impl Into<Crossover>)` (a `CrossoverDesign` shorthand also works).
  A crossover cell carries its design; its `params` vec is left empty (coeff values come from the
  design, not the netlist).
- **`compile::cell_template(cell)`** returns the cell's `Template` from *either* the static catalog
  *or*, when `cell.design` is set, from `crossover_ir_body(design)` (parsed via the new
  `parse_template_lines`). Every allocation/emission path in `compile_ic` now goes through
  `cell_template`, so crossover cells reuse the exact same net-linking, address allocation, and
  assembly machinery as catalog cells — no bespoke path.
- **Coeff → param RAM:** in pass 1, a crossover cell's coeff VALUES come from
  `design.coeff_layout(None)` (in the same order the `#define_spi_coeff` lines are emitted), encoded
  5.23 into `params` at the cell's `spi_map` coeff addresses — exactly the EQ/Route-A flow.

The two output bands wire to separate consumers (`ICSigma100Out` DACs, or e.g. an `AdderAlg` in
the reference project); a bare-`_in` consumer references the crossover's locally allocated `_out` slot.

### Remaining gaps

- **SP and 3-way programs** have no oracle (functional only, see above). A SigmaStudio compile of
  `In → CrossoverFilter{2WayAlgSP,3WayAlgDP} → Out` (the oracle harness in the adau-editor-re repo)
  would lock them.
- **Multi-`_in` catalog cells** whose dumps reference `_in` more often than they declare it (e.g.
  `MaxHoldAlg`, `TwoChannelSingleDetect*`) still map references positionally — the dumps lost the
  pin names, so those bodies can mis-wire. Unrelated to crossovers; noted here because the
  `subst_io` fix only covers the single-pin case.

## 4. Per-band model (what SigmaStudio stores)

SigmaStudio's `CrossoverFilter{2,3}WayAlg{SP,DP}.ReceiveData` defines the cell's persisted state:

| | stored values | coefficients |
|---|---|---|
| 2-way | `[lowType, lowFreq, lowGain, highType, highFreq, highGain, lowInvert]` | LOW `GetCoeffs(lowType, lowFreq, lowGain)`, HIGH `GetCoeffs(highType+10, highFreq, highGain)` |
| 3-way | the 2-way fields, then `[midLowType, midLowFreq, midGain, midHighType, midHighFreq, highInvert]` | MID = `GetCoeffs(midLowType+10, midLowFreq, midGain)` then `GetCoeffs(midHighType, midHighFreq, 0)` |

So every band edge picks its own type (all 10 families) and corner, every band its own gain, and
the MID gain lands on its high-pass edge only. Only LOW (and 3-way HIGH) can be inverted: the 2-way
cell has no `HighInvert` coeff (`ReceiveHiInvert` is a no-op there), and the MID band has none at
all. `filter::Crossover` mirrors this one-to-one.

The editor's `CrossOverEditor` (CustomControls) adds UI-only state: gains are limited to ±10 dB,
corners to 0.1–96000 Hz, every type combo starts at "Linkwitz-Riley 24", and two "Link Enable"
boxes tie corners together — "Low-Mid" (LOW corner ↔ MID high-pass edge; labelled "Low-High" and
tying LOW ↔ HIGH on a 2-way) and "Mid-High" (HIGH corner ↔ MID low-pass edge). The editor stores
them next to the `Crossover` (`editor/src/designs.rs`).

Validation (`engine/tests/crossover_types.rs`): every family on every band edge, mixed per edge,
in 2-way and 3-way crossovers, compiled through `compile_ic` as both SP and DP cells — the param
RAM words equal SigmaStudio's executed `GetCoeffs` output (adau-editor-re `testdata/crossover_getcoeffs.txt`)
5.23-exact, the spi_map follows the layout, and a uniform 3-way of each family (up to 16 sections
for LR48) compiles. The DP/SP instruction schedules for these mixes are functional only: the only
program oracle is the reference project's 2-way LR24.

## 5. Multi-channel crossovers (no SigmaStudio equivalent)

SigmaStudio's crossover cells are mono: a stereo 2-way takes two cells, each with its own copy of
the coefficients. The editor's **Channels** selector (1–8, on the Crossover family) instead splits
N signals with **one** cell, one design and one coefficient set. The channel count is the engine
cell's `repeat` (`Ic::add_crossover_channels`; `< 2` = SigmaStudio's mono cell, compiled exactly as
before, so every oracle above is untouched).

**Body** (`filter::crossover_ir_body_channels`): one mono body (§3) per channel, generated by the
same `crossover_channel` routine, with three differences:

- Pins are named, because every band re-reads its channel's input (`parse_named` instead of the
  positional `_in` / `_out` mapping): inputs `I{ch}_in`, outputs `O{ch·bands + band}_out`.
  Schematic pins are therefore the inputs (P1..PN), then the outputs **by channel**: stereo 2-way is
  `[In 1, In 2, Low 1, High 1, Low 2, High 2]`, stereo 3-way `[In 1, In 2, Low 1, Mid 1, High 1,
  Low 2, …]`.
- Only channel 0 declares the coefficients (`LowInvert`, `HighInvert`, `B0_n … A2_n`, same names and
  order as the mono cell); the other channels' MACs read the same ones. Parameter RAM, the
  `spi_map` and `Crossover::coeff_layout` are identical to a mono crossover of the same design, so
  live tuning writes one set whatever the channel count.
- Channel `c ≥ 1` tags its state words `biquad_…_{n}_c{c}` so each channel keeps its own delay
  lines (data RAM grows per channel; program size is N × the mono body).

**Validation** is functional (`engine/tests/crossover_channels.rs`): for SP/DP and 2/3-way, every
channel count whose outputs fit the 12 DAC/digital outputs, each channel's outputs are bit-identical
in the simulator to a separate mono crossover of the same design fed the same noise; a signal on one
channel never reaches another's outputs; param RAM holds exactly one coefficient set (N mono cells
take N); pin numbering is by channel up to 8 channels; one channel is the mono cell's program, params
and `spi_map`. The editor side (`multi_channel_crossover_shares_one_design` in
`editor/src/families.rs`) checks the pin labels, a stereo node compiling to one cell, the channel
count surviving a 2-way ↔ 3-way swap (wires follow their band) and a save/load round trip.

The `.dspproj` import only meets mono cells, which it imports unchanged.

The native block `Native.Crossover` ([NATIVE.md](NATIVE.md#crossover-nativecrossover-nativecrossoverrs))
wraps this body with an explicit channel count and, by default, folds each band's polarity into its
first section so the per-band input taps go (`filter::crossover_ir_body_folded`); the SigmaStudio
cells above compile unchanged.

## 6. N-way crossovers (native block, no SigmaStudio equivalent)

`Native.Crossover` takes 2 to 6 ways. It extends §4's per-band model with one split per band
boundary: split `k` has the low-pass edge ending band `k` and the high-pass edge starting band
`k + 1`, each with its own type and corner (SigmaStudio's 3-way: split 0 = `low` / `mid_low`,
split 1 = `mid_high` / `high`). Band `k` is split `k − 1`'s high-pass (with the band gain) followed
by split `k`'s low-pass (gain 0), exactly as the 3-way MID band; the LOW band is split 0's
low-pass, the HIGH band the last split's high-pass. Sections are numbered across the bands in
order, so the coefficient names continue SigmaStudio's scheme (`B0_n … A2_n`).

The folded body is generic over the bands (`filter::crossover_bands_ir_body_folded`,
`filter::crossover_coeff_layout_folded`): every band's first section reads the channel's input
history, the next ones the previous section's output, through the same `crossover_channel`
routine as §3 and §5. For 2 and 3 ways the bands are SigmaStudio's design's (`filter::Crossover::
bands`) and the program is the one validated above; past 3 ways nothing changes but the band list.

Each extra way adds one low-pass and one high-pass edge per channel and one output store (+41
instructions per channel with Linkwitz-Riley 24 in double precision; the table is in NATIVE.md).
Validation is functional (class C): NATIVE.md, "Validation, 4 to 6 ways".

### Why a parallel N-way doesn't sum flat, and the phase-aligned layout

A Linkwitz-Riley split sums to an all-pass: with `B` the Butterworth denominator both of its edges
share, `LP = 1/B²` and `HP = s²ⁿ/B²` (as `sⁿ·sⁿ`), so `LP + HP = B(−s)/B(s)` for an even
Butterworth order `n` (LR24, LR48), and `LP − HP = B(−s)/B(s)` for an odd one (LR12, LR36, whose
2-ways sum flat with one band inverted). A 2-way is therefore flat in magnitude.

Past 2 ways, SigmaStudio's 3-way structure (kept for N ways: band `k` = split `k − 1`'s high-pass
then split `k`'s low-pass, every band reading the input) is not: the LOW band never sees the upper
splits and the HIGH band never sees the lower ones, so near a corner the farther bands add in a
phase the neighbouring pair doesn't account for. Computed from the compiled coefficients
(`native::crossover::Crossover::sum_response`): 0.08 dB off for SigmaStudio's default 3-way
(250 Hz / 3 kHz), 3.9 dB for a 3-way at 80 / 200 Hz, −4.7 dB at 153 Hz for a 4-way Linkwitz-Riley
24 at 80 / 200 / 1200 Hz, 1.3 / 2.8 / 3.8 dB at the 4 / 5 / 6-way default corners. All-passes on
the parallel bands alone leave 0.4–0.9 dB.

**Phase aligned** (`Native.Crossover`'s `phase_aligned`, no SigmaStudio equivalent): the splits
are chained, split `k` running on split `k − 1`'s high-pass output (computed once, so no more edge
sections than in parallel), and every band below a split also goes through that split's all-pass
(`filter::linkwitz_riley_allpass`: one all-pass section, `(a2 + a1 z⁻¹ + z⁻²)/(1 + a1 z⁻¹ + a2 z⁻²)`
or its first-order form, per distinct Butterworth section of the split's low-pass edge; the
bilinear transform keeps `B(−s)/B(s)` exact). So

```
band k = HP₀ · … · HPₖ₋₁ · LPₖ · APₖ₊₁ · … · AP_{N−2}      (the HIGH band: HP₀ · … · HP_{N−2})
```

and from the top split down, `LPₖ·A + HPₖ·(sum above) = (LPₖ ± HPₖ)·A`: the bands sum to
`AP₀ · … · AP_{N−2}`, flat. The cost is `(N − 1)(N − 2)/2` all-passes per channel (+10, +30, +60,
+100 instructions per channel for 3 to 6 ways, LR24 double precision). Butterworth and Bessel
splits have no all-pass sum, so alignment applies only when every split is Linkwitz-Riley of one
order. Computed and measured in the simulator, the aligned sums are flat within 0.032 dB (3 to 6
ways, LR12 / 24 / 48, SP and DP, three corner spacings); the residue is the 5.23 rounding of the
lowest-corner sections. The full numbers, cost table and the band-magnitude side effect (bands
above the second also carry the lower splits' high-passes) are in NATIVE.md.
