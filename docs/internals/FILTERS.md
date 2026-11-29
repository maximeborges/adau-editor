# RBJ filter-design library + multi-band parametric EQ

Extends `engine/src/filter.rs` (which already holds the crossover design flow, see [CROSSOVER.md](CROSSOVER.md))
with (a) the full RBJ "Audio EQ Cookbook" biquad constructors and (b) a multi-band parametric EQ:
N independent biquad sections cascaded on a single channel, each an arbitrary band. This is the
math + carrier the graphic-EQ UI calls.

## 1. RBJ design library (`Biquad` constructors)

All at sample rate `fs` (use `filter::FS_DEFAULT` = 48 kHz). Each returns a `Biquad` in
transfer-function form (`a0` normalized to 1); call `Biquad::to_adau()` for the ADAU param-RAM
`[B0, B1, A1, B2, A2]` (with `A = -a`).

### 2nd-order (standard RBJ cookbook)

```rust
Biquad::lowpass(f0, q, fs)              // -3 dB at f0 for Q = 1/√2; unity DC
Biquad::highpass(f0, q, fs)
Biquad::bandpass(f0, q, fs)             // 0 dB peak at center
Biquad::notch(f0, q, fs)               // deep null at center
Biquad::allpass(f0, q, fs)             // flat magnitude
Biquad::peaking(f0, gain_db, q, fs)    // bell; ±gain_db at center, unity DC/Nyquist
Biquad::low_shelf(f0, gain_db, q, fs)  // gain_db below f0, unity above
Biquad::high_shelf(f0, gain_db, q, fs) // gain_db above f0, unity below
```

Peaking/shelf use the RBJ amplitude `A = 10^(gainDb/40)` (so `A²` is the shelf/peak gain).

### 1st-order (6 dB/oct; return `Biquad` with `b2 = a2 = 0`)

```rust
Biquad::lowpass_first(f0, fs)
Biquad::highpass_first(f0, fs)
Biquad::low_shelf_first(f0, gain_db, fs)   // DC gain 10^(dB/20), Nyquist unity
Biquad::high_shelf_first(f0, gain_db, fs)  // DC unity, Nyquist 10^(dB/20)
Biquad::allpass_first(f0, fs)
```

The 1st-order shelves use the voltage gain `g = 10^(dB/20)` directly, so the shelf's asymptotic
magnitude is exactly `gain_db`.

## 2. UI-facing band spec

```rust
pub enum EqBand {
    Peaking   { freq, gain_db, q },
    LowShelf  { freq, gain_db, q },
    HighShelf { freq, gain_db, q },
    LowPass   { freq, q },  HighPass { freq, q },
    BandPass  { freq, q },  Notch    { freq, q },  AllPass { freq, q },
    LowShelfFirst  { freq, gain_db }, HighShelfFirst { freq, gain_db },
    LowPassFirst   { freq }, HighPassFirst { freq }, AllPassFirst { freq },
}

pub fn eq_band_biquad(band: EqBand, fs: f64) -> Biquad;      // design one band
pub fn eq_design(bands: &[EqBand], fs: f64) -> Vec<Biquad>;  // design a whole EQ
```

The UI describes each graphic-EQ node as an `EqBand`; `eq_design` turns a slice of them into the
biquad cascade the compiler carrier accepts.

## 3. Multi-band EQ body + coeff layout

```rust
pub fn eq_ir_body(bands: &[Biquad]) -> Vec<String>;
pub fn eq_coeff_layout(bands: &[Biquad], inst: Option<u32>) -> Vec<(String, f64)>;
```

* `eq_ir_body` — modeled on `crossover_ir_body` but SINGLE channel, N sections, ONE `_out`. It
  emits `START_CELL`, one `_in`/`_out` data decl, the per-section `#define_spi_coeff`
  (`B0_k B1_k A1_k B2_k A2_k`, k = 0..N), latches the shared input once (single `_in` reference,
  the same trick the crossover uses), then cascades `biquad_section_ir` (the validated EQ1940Single
  single-precision DF-I pattern); the last section writes `_out`. An empty `bands` slice is a unity
  pass-through.
* `eq_coeff_layout` — the ordered `(name, value)` list written to param RAM: 5 entries per section
  in `[B0, B1, A1, B2, A2]` order, values from `Biquad::to_adau()` (ADAU-negated `A`), ready for
  5.23 encoding. Length `5·N`, matching the `#define_spi_coeff` lines.

## 4. Compile carrier — how a multi-band EQ reaches param RAM

Mirrors the crossover carrier exactly:

* `schematic::CellInstance` gained `eq_design: Option<Vec<Biquad>>` (parallel to the crossover
  `design`, mutually exclusive). Builder: `Ic::add_multiband_eq(cell_type, bands)` — usually
  `cell_type = "MultiBandEQ"`, a synthetic name that need NOT be in the catalog because `compile`
  keys off `eq_design`.
* `compile::cell_template` checks `design` (crossover) then `eq_design` (EQ) then the static
  catalog. When `eq_design` is set it builds the `Template` from `eq_ir_body(bands)` via the same
  `parse_template_lines` path, so the EQ cell reuses ALL the existing net-linking, address
  allocation, and assembly machinery.
* Coeff VALUES: in pass 1, an EQ cell's values come from `eq_coeff_layout(bands, None)` (same order
  as the emitted `#define_spi_coeff` lines), encoded 5.23 into `params` at the cell's `spi_map`
  coeff addresses — identical Route-A flow to the crossover / EQ path.

`In → MultiBandEQ(bands) → Out` compiles end-to-end to a 1024-word program; the coeffs flow into
param RAM at addresses `0..5N-1`.

## 5. Validation

`filter.rs` unit tests (functional — no hardware oracle for these arbitrary bands): peaking peak
gain at center + symmetric cut, low/high-shelf DC/Nyquist asymptotes + corner midpoint, band-pass
0 dB peak, notch null, all-pass flat magnitude, 2nd-order LP/HP −3 dB corner + DC, 1st-order LP/HP
6 dB/oct slope + `b2=a2=0`, 1st-order shelf asymptotes, `eq_band_biquad` dispatch, cascade dB ==
sum-of-bands, `eq_coeff_layout` names/values, `eq_ir_body` structure + empty pass-through.

`compile.rs` tests: `In → MultiBandEQ(3 bands: low shelf + peaking + high shelf) → Out` compiles to
a well-formed 1024-word program; `spi_map` has exactly `5·N` coeffs in `[B0,B1,A1,B2,A2]` order;
each encoded param value == the band's 5.23-quantized `to_adau()`; every word disassembles.
Single-band case also covered.

## Remaining gap

Same as the crossover SP path: `eq_ir_body` emits the SINGLE-PRECISION per-section DF-I body. It is
functionally validated (well-formed program, disassembly round-trip, coeff layout/values), not
byte-exact against a SigmaStudio oracle: there is no isolated multi-band-EQ reference program to
diff, and the DP section schedule (double-precision accumulator handling) is the same open item
noted in [CROSSOVER.md](CROSSOVER.md).

## 6. SigmaStudio EQ designs (`filter::sigma_eq`) — bit-exact

The EQ cells (EQ1940 family, multi-band EQ) are designed with `filter::sigma_eq`, an
expression-for-expression port of SigmaStudio's own EQ code: `ADICtrls.EQAlg.GetCoef(rarr, FS)`
dispatching to `CustomADIControls.FilterMath` (`CustomControls.dll`). Validated against SigmaStudio's
own `GetCoef` output (generated by the adau-editor-re repo's `tools/eq_getcoeffs/`,
output in its `testdata/eq_getcoeffs.txt`):
1440 rows (every type below × 5 frequencies × boosts/widths/gains × 44.1/48/96 kHz); every coefficient
matches **bit-for-bit** (`filter::tests::sigma_eq_matches_sigmastudio_bit_for_bit`). Operation order
and `0.0 − x` (not `−x`, which flips the sign of zero) are kept verbatim for that.

| SigmaStudio type (`GetCoef` code) | `sigma_eq` | params |
|---|---|---|
| Parametric (0) | `parametric` | boost dB, f, Q, gain dB — **0 dB boost = bypass**: `b0 = 10^(gain/20)`, rest 0 |
| Shelving low/high (1/2, sub 0/1) | `low_shelf` / `high_shelf` | boost, f, **slope S**, gain — width `sin w·√|(A²+1)/S − (A−1)²|` |
| General LP/HP (3, sub 0/1) | `general_low_pass` / `general_high_pass` | f, Q, gain |
| General BP/BS (3, sub 2/3) | `general_band_pass` / `general_band_stop` | f, **bandwidth (octaves)**, gain — `α = sin w·sinh(0.3465735905·BW·w/sin w)` |
| Bessel/Butterworth LP/HP (4, sub 0–3) | `bessel_*` / `butterworth_*` | f, gain (Q 1/√3, 1/√2) |
| All Pass (7) | `all_pass` | f, Q, gain |
| Peaking (9) | `peaking_band_pass` | f, Q, gain — a tan-based **0 dB-peak band-pass**, not a bell |
| Notch (10) | `notch` | f, Q, gain (tan-based) |

"Gain" is SigmaStudio's flat per-band level (scales the B coefficients); "Boost" is the bell/shelf
amount. Not exposed (yet): Tone control (5), raw IIR (6), first-order (8/13), Chebyshev (11), Zsys
(12); `Disable-Boost-Bypass` is not set in SigmaStudio's shipped config, so the bypass is active.

**Q / slope / octaves.** SigmaStudio parameterises shelves by slope and General BP/BS by octaves.
adau-editor also offers Q for those (`low_shelf_q`, `high_shelf_q`, `band_pass_q`, `band_stop_q`:
the same formulas with the width term from Q, `α = sin w / 2Q`). Conversions keep the response
(`shelf_slope_to_q`/`shelf_q_to_slope` via `1/Q² = (A + 1/A)(1/S − 1) + 2`, so they depend on the
boost; `octaves_to_q`/`q_to_octaves` via `Q = 1 / 2·sinh(ln2/2 · BW · w/sin w)`, so they depend on the
frequency). Editor: the width label in an EQ band ("Slope" / "Bandwidth (oct)" / "Q") is underlined
and highlights on hover where an alternative exists; **double-click** switches it, converting the
value (response unchanged). Saved per band (`EqBand.width`, serde-defaulted: files without it read
every `q` as a Q, which is what they meant).

Remaining divergence: the 1st-order `FistOrderSingle` editor still uses our own design
(SigmaStudio's `FirstOrderFilter` uses `a1 = 2.7^(−2πf/Fs)`, sic).
