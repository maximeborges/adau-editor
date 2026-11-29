# Cell parameter semantics (what each coefficient means in SigmaStudio)

> Generated file: do not edit by hand. The JSON and this page are produced by the
> `tools/param_semantics/` generator in the private adau-editor-re repository (see
> [CONTRIBUTING.md](../../CONTRIBUTING.md)); fixes go into that generator.

What every cell coefficient means in SigmaStudio's UI, determined by analysing SigmaStudio 4.7 for
interoperability, so the editor can show real controls (dB, Hz, ms, on/off, curves) instead of raw
coefficient words. Machine-readable form:
[`engine/data/param_semantics.json`](../../engine/data/param_semantics.json); this page is generated
from it plus the notes below.

**Scope.** SigmaStudio's cell library `ADICtrls` (cells = "hosts", algorithms = "algs"),
`CustomControls` (control defaults/ranges, `GeneralCompressor`, `MathCurves`, `FilterMath`), and
the Sigma100 core (`DSPSigma100`). Every entry is validated against the catalog templates: coefficient
names, order and reserved table spans match `engine/templates/*.ir` exactly.

## How a value reaches param RAM

```
UI control ──PackData (host cell)──▶ ArrayList ──SendData──▶ alg.ReceiveData ──FixInt32Package──▶ param RAM
           (dB→linear, ms→samples,                      (picks indices, applies the
            curve → 33-point table …)                    final formula + number format)
```

- **Host vs. alg.** A toolbox cell is a *host* (UI) paired with an *alg* (DSP code). The host is chosen
  through `[RequiredAlgIntf]`; several algs share one host and several hosts can drive one alg
  (`host` lists all of them, first = the usual one).
- **Number formats.** `5.23` (signed fractional, the default), `28.0` / `32.0` (integers: delay lengths,
  indexes, masks, hold counts), and user-selectable `MSB.LSB` for DC Input / clippers. Writing an
  integer coefficient as 5.23 silently produces a wrong value — always honour `format`.
- **Table blocks.** A coefficient with `table_len` starts a block write of that many words (e.g. the
  33/34/40/45/67-word compressor curves, the 512-word tanh table). The following `…_p1` coefficient and
  the reserved `#increment_autocoeff` words belong to the same block. All 93 table spans in the
  catalog match the array lengths the algs write.
- **Repeat units.** Growable cells name their per-unit coefficients by index at runtime (e.g. stereo
  mixer `Text+(2k+2)`, multi-ctrl mixer `Text+"_"+(k+2)`, NxM `Text+"_"+i:D2+"_"+j:D2`, EQ bands
  `0B<k>`…). `repeat` describes the pattern; the catalog shows the base unit only.
- **Structural options.** Some UI choices change the generated *code*, not a coefficient: logic
  operation, condition type, clipper mode, delay/flange maximum length (reserves data memory),
  number of chime points / tone steps. These are called out in the cell notes.

## JSON schema (`schema_version` 1)

```jsonc
{
  "schema_version": 1,
  "formulas": { "<id>": { "expr": "...", "desc": "...", "source": "..." } },
  "cells": {
    "<CatalogClass>": {
      "friendly": "Gain (no slew)",            // SigmaStudio toolbox label
      "tree": "Adjustable Gain.Single/…",       // SigmaStudio toolbox path
      "family": "Gains, mutes & mixers",
      "host": ["SingleSliderMed", …],           // UI cell classes (first = usual)
      "adau1701": true,                         // false = AD1940/Sigma200-only alg
      "obsolete": false,                        // [Obsolete] in ADICtrls
      "status": "ok" | "not-for-adau1701" | "not-in-toolbox",
      "toolbox": "show" | "hide:obsolete" | "hide:no-sigmastudio-toolbox-entry" | "hide:not-for-adau1701",
      "confidence": "exact" | "partial" | "inferred",
      "user_controls": 1,                       // non-internal coeffs
      "repeat": "...", "notes": "...",
      "coeffs": [                               // catalog order
        { "name": "", "control_label": "Gain", "kind": "gain_db", "unit": "dB",
          "min": -80, "max": 0, "default": 0, "step": null,
          "format": "5.23", "formula": "db_to_lin",   // formula id, or an inline expression
          "internal": false, "confidence": "exact",
          "table_len": 34, "note": "..." }
      ]
    }
  }
}
```

`kind` values: `gain_db`, `linear`, `boolean`, `index`, `integer`, `percent`, `frequency`, `q`,
`time_ms`, `rate_dbps`, `slew_step`, `delay_samples`, `delay_frac`, `phase_deg`, `biquad`,
`biquad_table`, `first_order`, `first_order_table`, `curve_table`, `table`, `internal-derived`.

## Key findings

**Toolbox clean-up.**
- **11 catalog cells are not ADAU1701 cells at all.** They don't implement `IDspSigma100`, so
  SigmaStudio never offers them for this chip:
  - `Gain1940Alg`, `HWGain1940Alg`, `AdjGain1940Alg`
  - the 4 Loudness cells
  - `midnight_modeAlg1940`
  - the 3 Reverbs

  The gains write through `IHWVolsIC.WriteToTarget` (AD1940 hardware slew RAM), which `DSPSigma100`
  doesn't implement. Their templates name a coefficient `Text+(selectedvolume-1)`, which is the
  `coeff[-1_…]` compile error. Every one of the 11 fails to compile today; they should simply be hidden.
- 17 cells have no SigmaStudio toolbox entry and 27 more are `[Obsolete]`; both groups should be
  hidden too (see the list below).

**Engine gaps found along the way.** These are for the compiler work, not the UI.
- **StereoMixer and Multiple-Ctrl mixer templates were capture artifacts** (fixed by
  `gen_pinmap.py --fix-templates` in the adau-editor-re repo). The base coeff is `2` (`StereoMixerAlg(Slew)`) / `_2`
  (`MultCtrlMixer*`), named after the pin index; `get_Code` declares one coeff per input pair /
  input, so growing these cells means generating the body, not copying it.
- **Delay templates are pin-less stubs.** This covers `MultCtrlDelGrowAlg` and the 3 fractional delays.
  Their maximum length is reserved at compile time (`ReserveResources(N)`), so the delay cells need
  `get_Code` reproduction plus buffer allocation.
- **Assembler gaps.** `data[x + xreg]` indexed addressing is used by the index muxes and GPIO muxes.
  Several cells use coefficient-memory MAC destinations (`coeff[counter] = accum`): the multi-channel
  envelope, the dynamic-processor interpolator with feedback, and `Reverb`. The `ucr` flag is used by
  `SoftClipAlgG2`.
- **Lower-case constant.** Some templates write the ROM constant as `coeff[2_pow_p0]` rather than
  `2_POW_P0` (`HilbertAlg`, `SoftClipAlgG2`, `Reverb*`). The assembler only recognizes the upper-case
  spelling today.

**Quirks to replicate exactly.**
- **e ≈ 2.7.** SigmaStudio computes several one-pole coefficients with `Math.Pow(2.7, …)`, sometimes
  with `6.28` for 2π. That covers `FistOrderSingle`, the enhancer time constant, Phat Stereo and Super
  Phat.
- **Legacy hardcoded sample rates.** `TwoChannelSingleDetectAlg2/3` and `MonoSingleDetectAlg` divide
  by 441000 or 48000 instead of using `fs`.
- **Legacy off-by-one.** Non-"Fix" compressor variants write a 33-word table from the host's 34-entry
  array and then read their scalars one index early. SigmaStudio itself mis-programs them; the "Fix"
  variants exist for that reason.
- **Leading readback marker.** Some hosts prefix the data array with a 0 readback marker that is
  stripped before `ReceiveData`: `GeneralCompressor2`, the full-range peak cell and the standard
  compressors.
- **Values never written.** `SawAlg.mask` and `MonoAlgDetectInNoPost.BugFix` are never written and
  stay 0.
- **Non-deterministic value.** The legacy `WhiteNAlg` seed is random on every write.

**Units differ from what the editor assumes.**
- **Limiter.** RMS TC is in dB/s (1…10000, default 50). Decay is an integer exponent 5…23 (default 12,
  coeff `2^-D`) even though SigmaStudio labels it "dB/s". The editor's `LimiterDesign` uses ms and a
  fractional decay; it compiles, but it doesn't match SigmaStudio's controls.
- **Compressors.** RMS TC and Decay are in dB/s, with `ms = 20000/(dBps·ln 10)` as an alternative
  display. Hold is in ms (`int(fs·ms/1000)`, 28.0). Post gain is `sqrt(10^(G/20))` for the
  RMS-detect families.
- **Slew "Step".** Software-slewed gains, crossfade and external volume use an integer 1…23
  (default 12) stored as `2^-step`. Index-mux slew stores a 2-word `[2^-x, 2^(x-23)]`.

## Coverage

- 269/269 catalog cells specified; 1154 coefficients, 1055 exact.
- Cell confidence: 235 exact, 30 partial, 4 inferred.
- Toolbox recommendation: 214 show, 27 hide (obsolete), 17 hide (no SigmaStudio toolbox entry), 11 hide (not available on the ADAU1701).

## Toolbox recommendation

**Not available on the ADAU1701 (AD1940 / Sigma200 only)** (11): `AdjGain1940Alg`, `FullLoudnessAlg`, `Gain1940Alg`, `HWGain1940Alg`, `Loudness1940`, `LoudnessLH1940`, `LoudnessVol1940`, `Reverb1940`, `Reverb3rdGen`, `Reverb_3rdGen`, `midnight_modeAlg1940`

**No SigmaStudio toolbox entry** (17): `DCInputAlg`, `GPIOmuxAlg`, `GPIOmux_st_Alg`, `ParamToneIndexAlg`, `ParamToneIndexwStepAlg`, `SPIParam21940`, `StereoDetectIn`, `StereoDetectInNoGain`, `TwoChannelSeparateDetect`, `TwoChannelSeparateDetectNoPost`, `TwoChannelSingleDetect`, `TwoChannelSingleDetectAlg`, `TwoChannelSingleDetectAlg2`, `TwoChannelSingleDetectAlg3`, `TwoChannelSingleDetectAlgNoGain`, `TwoChannelSingleDetectAlgNoGainDelayHold`, `TwoChannelSingleDetectNoPost`

**Obsolete (`[Obsolete]` in ADICtrls; kept only to load old projects)** (27): `ChimeAlg`, `ClipAlg`, `DCBlockAlg`, `Dynamic_Proc_Interpolator_Alg`, `Dynamic_Proc_Interpolator_wFbckGUI_Alg`, `HardClipAlg`, `LogicAlg`, `MaxHoldAlg`, `MinHoldAlg`, `MonoSingleDetectAlg`, `MonoVisualExtOutAlg`, `MultCtrlFracDelGrowAlg`, `MultCtrlFracDelGrowAllPassAlg`, `NxNMixerCtrls1940Alg`, `OneShotRiseResetAlg`, `Optimized2ChimeAlgWGain`, `OptimizedChimeAlg`, `OptimizedChimeAlgWGain`, `RMSTableAlg`, `RMSTableAlgExtRange`, `SoftClipTanAlg`, `SoftClipTanAlgFullRange`, `TwoChannelSingleDetectAlg4`, `ValueHAlg`, `WhiteNAlg`, `WhiteNAlgNew2Fix`, `WhiteNAlgNewFix`

**Shown, but the engine cannot compile them yet** (In→cell→Out audit, 2026-11-07; 0): . See "Engine gaps" above for causes.

## Formula reference

`x` is the control value, `fs` the sample rate. Sources are SigmaStudio's ADICtrls unless prefixed CustomControls.

| id | expression | meaning | source |
|---|---|---|---|
| `attack_lp` | `1 - A/fs` | Attack low-pass coefficient (A = attack in dB/s). | MonoExtraDetectAttackHoldDecay_B.ReceiveData |
| `attack_lp_m1` | `A/fs` | Complement of attack_lp. | MonoExtraDetectAttackHoldDecay_B.ReceiveData |
| `band_biquad` | `[B0, B1, B2, -A1, -A2] from FilterMath.General{LowPass,HighPass,BandPass}(f, Q\|BW, 0 dB, fs)` | Per-band analysis filter (type 0 LP / 1 HP / 2 BP) from the level-detector design window. | SevenBandDetectorG.settingswindow_ParametersChanged |
| `beep_freq` | `2 - 2*cos(6.283185308*f/fs)` | Beep resonator frequency coefficient. | BeepAlg.ReceiveData |
| `bit_mask` | `2^bit  (28.0)` | Bit-select comparators: the chosen bit index → integer mask. | ZeroComparatorCell/BufferCell/OneShot*Cell.PackData |
| `buffer_size` | `N  (28.0 integer, N = selected max delay in samples)` | Delay-line length chosen in the "max" combo; also reserves N data words at compile time. | ADICtrls MultCtrlFracDelGrow*Alg.ReceiveData, MultipleCtrlFracDelay.MaximumChanged |
| `chime_freq_inc` | `exp(ln(f_{k+1}/f_k) / (t_k * fs/1000)), last = 1` | Per-sample frequency ratio for each chime segment. | ChimeCell(New).PackData |
| `chime_start` | `2 * f_0 / fs` | Chime start frequency. | ChimeCell.PackData |
| `chime_timing` | `cumulative sum of segment times (ms) * fs / 1000  (28.0 table, one entry per point)` | Chime timing table. | ChimeCell(New).PackData |
| `clip_level` | `state 0: up; state 1: down; state 2: [up, down] as a 2-word array; encoded in the user-chosen MSB.LSB format` | Clipper thresholds. The clip mode (upper / lower / both) is STRUCTURAL: it changes the generated code (alg.state) and, for "both", the coeff count. | Clipper/HClipper.PackData + t_BackgroundImageChanged, ClipAlg/HardClipAlg.ReceiveData |
| `comp_ext` | `ext_k = g_32 / 2^(0.5*k), k = 1..6` | Six extrapolated points above the top of the curve (-3 dB per step). | GeneralCompressor/GeneralCompressorNoGain/CompressorPeakNoPost/... PackData |
| `comp_gain_point` | `g_i = 10^((Y_i - X_i)/20)` | Gain at curve point i: Y_i = curve output (dB) at input X_i. 33-point curves sample X evenly from the first to the last breakpoint (default -90..+6 dB, 3 dB step); Y is piecewise-linear through the breakpoints (hard knee, MathCurves.SoftCurve deltaX 1) or smoothed (soft knee, deltaX 75). Default breakpoints (-90,-90)(-72,-72)(-45,-45)(-20,-20)(6,6) = flat. | CustomControls GeneralCompressor.SetAllPoints/CurveInit, MathCurves.SoftCurve; hosts PackData |
| `comp_table_dup` | `[g_0, g_0, g_1, ..., g_32]  (34 words)` | Curve table with point 0 duplicated, no extrapolation. | CompNoHoldNoDecayNoPost/N_CH_GeneralCompressor/GeneralCompressor2.PackData |
| `comp_table_dup_ext` | `first L words of [g_0, g_0, g_1, ..., g_32, ext_1..ext_6]` | Curve table with point 0 duplicated, then the 6 extrapolation points. "Fix" algs write L=34 (or 40 for "6dBFix/3dBFix" incl. extrapolation); legacy non-Fix algs write L=33 and are off by one (they then read their scalars from the wrong indices). | GeneralCompressor(NoGain)/ComboCompressorNoGain.PackData + alg ReceiveData |
| `comp_table_fullrange` | `[g_0, ..., g_38, ext_1..ext_6]  (45 words)` | 39-point full-range curve (-90..+24 dB) plus extrapolation. | Peaking_NoPost_FullRange_CELL.PackData (CurveInit 39 pts) |
| `comp_table_hires` | `[g_0, g_0, g_1, g_1, g_2, ..., g_64]  (67 words)` | 65-point hi-resolution curve, points 0 and 1 duplicated. | HiResolutionCompressor.PackData |
| `comp_table_nodup` | `[g_0, ..., g_32]  (33 words)` | Plain 33-point curve table (peak processors). | CompressorPeak(NoPost)/MonoCompressorPeakNoPost/AttackHoldDecayPeakingCompCell_B.PackData |
| `comp_table_std` | `[h_0, h_0, h_1, ..., h_32], h_i = 10^((Y_i - (X_i - InputGain))/20)` | Standard compressor: breakpoint curve softened by Knee (MathCurves.SoftCurve(bpts, knee)), padded to 33 points from -90 dB, and shifted by the input gain. | StdCompressorCell/StdCompressorIndependentInCell.PackData |
| `counter_block` | `[Step*2^-23, On?1:0, InitVal*2^-23, 1 (reset pulse), Max*2^-23] then reset := 0` | Counter parameters as one 5-word write starting at "step"; integer values are stored as LSB counts of 5.23. | CountAlg.ReceiveData, CounterCell.PackData |
| `crossover_invert` | `inverted ? -1 : 1` | Crossover band polarity. | ADICtrls CrossoverFilter*Alg.ReceiveLoInvert/ReceiveHiInvert |
| `db_to_lin` | `min(10^(x/20), 15.999999)` | dB control → linear 5.23 gain; Sigma100/200 clamp the top at 15.999999 (just under +24.08 dB). | ADICtrls SingleSliderMed/MultiSliderMed/SingleSWSlider.PackData |
| `db_to_lin_noclamp` | `10^(x/20)` | dB control → linear gain (no explicit clamp in the host; the 5.23 encoder saturates). | ADICtrls StereoMixerCell/SingleCntrlMixerNEWCell/SingleCntrlMixerCell/MultipleCtrlMixer/TwoChannelXMixer/NxMMixer.PackData |
| `dc_value` | `min(x, 2^(MSB-1) - 2^-LSB) encoded in MSB.LSB fixed point` | DC Input: value clamped to the chosen format's max, then encoded with the user-chosen format (default 5.23; MSB+LSB = 28 data bits on Sigma100). | ADICtrls DC/DCHex.PackData, DCInpAlg.ReceiveData |
| `decay_ms` | `(20000/(ms*ln10)) / (96*fs)` | Release given in ms (standard compressors). | StdRMSCompressor*_2ndGen.ReceiveData |
| `decay_rate` | `D / (96 * fs)` | Decay / release rate in dB/s → per-sample step (96 dB full scale). UI also offers ms: D_dBps = 20000 / (ms * ln 10). | compressor algs ReceiveData |
| `deemphasis` | `fs=32k: [0.5188145637512207, -0.039397239685058594, 0.5205817222595215]; 44.1k: [0.4615898132324219, -0.08933162689208984, 0.6277413368225098]; 48k: [0.44921064376831055, -0.10370159149169922, 0.6544899940490723]  ([b0, b1, a1])` | Fixed CD de-emphasis (50/15 µs) per sample rate; other rates write zeros. | ADICtrls Deemphasis.ReceiveData |
| `delay_samples` | `round(x)  (28.0 integer)` | Delay in whole samples. The UI also offers milliseconds: samples = ceil(ms * fs / 1000). | ADICtrls MultipleCtrlDelay.CalcDelayValue/PackData, MultCtrlDelGrowAlg.ReceiveData |
| `division_table` | `[15.999 x19, 8, 4, 2, ... (halving) up to index 32]` | Fixed 33-entry reciprocal table. | DivisionAlgDB.ReceiveData |
| `dynmix_curve` | `[10^(Y_i/20) for 33 points]` | Dynamics-mixer curve: 33 output levels (dB) → linear gains (not Y-X like the compressors). | DynamicsMixerGraph.PackDataEditor1/2 |
| `eq_biquad` | `FilterMath(type, params, fs) → [B0, B1, B2, -A1, -A2]; PhaseShifted negates B0..B2` | EQ section coefficients from EQAlg.GetCoef(rarr, fs). rarr[0] = type: 0 Peaking(f, boost, Q, gain); 1/2 Shelving low\|high (f, boost, slope, gain); 3 General LP/HP/BP/BandStop (f, Q, gain); 4 Bessel LP/HP, Butterworth LP/HP (f, gain); 5 TrebleBass; 6 raw coefficients [A1, A2, B0, B1, B2]; 7 AllPass(f, Q, gain); 8 legacy first-order pair; 9 PeakingFilter; 10 Notch(f, Q, gain); 11 Chebyshev LP/HP (f, ripple, gain); 12 Zsys; 13 first-order low/high shelf. Disabled band (FilterEnable=false) → type 6 with B0=1 (pass-through). Stored A1/A2 are the NEGATED transfer-function coefficients. | ADICtrls EQAlg.GetCoef, EQ1940Single.ReceiveData, Equalizer/Filter.PackData; CustomControls FilterMath.* |
| `first_order` | `p = 2.7^(-2*pi*f/fs); g = 10^(gain/20); type 0: [b0,b1,a1] = [g, -g*p, p] (shelf/HP-ish), type 1: [g*(1-p), 0, p] (LP), type 2: [-(1+p)*g/2 negated → b0 = (1+p)*g/2, b1 = -(1+p)*g/2, p] (HP); disabled → [1, 0, 0]` | First-order section. NOTE SigmaStudio approximates e by 2.7 (Math.Pow(2.7, ...)); replicate it for byte-exact coefficients. Stored order is [b0 ("0x"), b1 ("1x"), a1 ("2x")], a1 NOT negated in the stored word (algDataStructure.a1 = -stored). GenFirstOrder maps UI type 0→1 (LP), 1→2 (HP), else 0. | ADICtrls FistOrderSingle.ReceiveData, FistOrder/GenFirstOrder.PackData |
| `flange_delay` | `ms / 2 * 1e-3` | Flange depth from the Delay control. | FlangeCell.PackData |
| `frac_delay` | `x / 100` | Fractional delay amount (UI value, 2 decimals) divided by 100, written 5.23. | ADICtrls MultCtrlFracDelGrow*Alg.WriteNewFractionalDelay |
| `half_buffer` | `floor(N / 2)  (28.0 integer)` | Scaling factor = buffer size / 2. | ADICtrls MultCtrlFracDelGrowAlg.ReceiveData |
| `hold_samples` | `int(fs * ms / 1000)  (28.0)` | Hold time in ms → samples. | compressor algs ReceiveData |
| `invert` | `checked ? -1 : 1` | Invert checkbox → -1 / +1. | ADICtrls Invert.PackData |
| `limiter_decay` | `2^-D` | Decay exponent D (integer 5..23) → per-sample release factor. | limiter.limctrl_DecayChanged + limiterAlg.ReceiveData |
| `limiter_decay_c` | `1 - 2^-(23 - D)` | Complement of limiter_decay. | limiterAlg.ReceiveData |
| `limiter_thresh` | `10^(T/20)` | Limiter threshold dB → linear. | limiter.limctrl_ThreshChanged |
| `lin_clamped` | `clamp(x, -16, 15.999999)` | Linear-gain entry (SingleSliderMed "Linear" mode, LinGain "Lin" mode) written as-is. | ADICtrls SingleSliderMed.PackData, LinGain.PackData |
| `merge_avg` | `1 / N` | Merger host: fixed 1/N (N = repeat count). | ADICtrls MergingCell.PackData |
| `mute` | `checked ? 0 : 1` | Mute checkbox → 0 (muted) / 1 (pass). | ADICtrls MuteCell.PackData |
| `mute_slew_step` | `2^-(floor(log2(fs)) - 5)` | Fixed mute ramp step derived from the sample rate (48 kHz → 2^-10). Not user-editable. | ADICtrls MuteSWSlewAlg.ReceiveData |
| `mux_slew_step` | `[2^-x, 2^(x-23)]` | Index-mux slew: step = 2^-x and its complement 2^(x-23), written as a 2-word array (x = "SW Slew Rate" 6..22, default 12). | ADICtrls DCinputmuxAlgSlew.ReceiveData |
| `neg_db_to_lin` | `10^(-x/20)` | Inverse dB. | EnhanceAlg1940.ReceiveData |
| `noise_seed` | `sqrt(2 - 2*cos(2*pi*r/fs)), r = random(1000..13000)` | Legacy white-noise seed: RANDOM on every write (non-reproducible). | WhiteNAlg.ReceiveData |
| `norm_freq` | `f / (fs/2)` | Frequency normalized to Nyquist. | sweep hosts |
| `one_over_q` | `1/Q` | Damping. | ADICtrls StateVarAlg.ReceiveData |
| `one_pole_e27` | `1 - 2.7^(-6.28*f/fs)` | One-pole smoothing coefficient. SigmaStudio uses 2.7 for e (and 6.28 for 2*pi). | PhatStereoAlg1940/SuperPhatAlg.ReceiveData |
| `osc_gain` | `on ? 10^(G/20) : 0` | Per-output amplitude (dB) gated by its on checkbox. | SineLookUpWithPhaseAmpCell.PackData |
| `osc_increment` | `f / (fs/2)` | Phase increment for 256-entry lookup oscillators. | sin_look/square_look/tri_look/SineLookUpWithPhaseAmpCell.PackData |
| `osc_phase` | `[w, frac(w)*2^23] with w = phase_deg * K / 360  (2-word 28.0 array)` | Per-output phase offset split into integer and fractional words. K = 256 (sine/square), 4 (triangle), 1 (sawtooth). | sin_lookupPhase/SquareAlgWithPhase/TriAlgWithPhase/SawAlgWithPhase.ReceiveData |
| `post_gain_sqrt` | `sqrt(10^(G/20))` | Post gain (dB) → linear, square-rooted (applied twice in the body). | MonoAlg/StereoDetectIn/TwoChannelSingleDetect*.ReceiveData (Math.Sqrt) |
| `radio_index` | `index of the checked radio button  (28.0 integer)` | Mux selector: zero-based index of the selected input. | ADICtrls Mux/StereoMux.PackData, monoMuxSwSlew/StMuxSwSlew.ReceiveData |
| `res_freq` | `2 - 2*cos(6.283185308*f/fs)` | Resonator / variable-Q frequency coefficient. | BassBAlg/EnhanceAlg1940.ReceiveData |
| `rms_disp` | `\|1 - 10^(100/(10*fs))\|` | Fixed RMS time constant of the level-display tap (100 dB/s). | TwoChannelSingleDetectAlg4/5, MonoVisualExtOutAlg(New) |
| `rms_disp_legacy` | `\|1 - 10^0.00022675736961451248\|` | Legacy constant (100 dB/s at a hardcoded 44.1 kHz). | TwoChannelSingleDetectAlg2/3, MonoSingleDetectAlg |
| `rms_table` | `table values as entered (33 words; RMSTableLimit: [v0, v0, v1..v32, v32 x7] = 41)` | RMS look-up table values from the RMSTable editor. | RMSTable/RMSTableLimit.PackData |
| `rms_tc` | `\|1 - 10^(TC / (10*fs))\|` | RMS averaging time constant from "RMS TC" in dB/s. UI also offers ms: TC_dBps = 20000 / (ms * ln 10). | compressor algs ReceiveData; GeneralCompressor TC<->ms conversion |
| `rms_tc_ms` | `\|1 - 10^((20000/(ms*ln10)) / (10*fs))\|` | Standard (2nd-gen) compressors take Attack in ms. | StdRMSCompressor*_2ndGen.ReceiveData |
| `saw_increment` | `f / fs` | Sawtooth phase increment. | sawlook_cell.PackData |
| `signal_detect_tc` | `10^(-log10(15.9999) / (T_ms * fs / 2))` | Signal-detect envelope coefficient from the "Duration" control (ms). | SignalDetectAlg.ReceiveData |
| `slew_step` | `2^(-x)` | Software slew step from the integer "Step" control (1..23). Larger step number = slower ramp. | ADICtrls SWGain1940DBAlg/ExtSWGainDB/XFadeAlg.ReceiveData |
| `softclip_alpha_inv` | `1/alpha` | Soft-clip G2. | SoftClipAlgG2.ReceiveData |
| `softclip_tan_inv` | `1/(1 - tau)` | Soft-clip tanh knee inverse. | SoftClipTanAlg.ReceiveData |
| `softclip_tan_scale` | `1/(1 - tau) / pi` | Full-range soft clip scale. | SoftClipTanAlgFullRange.ReceiveData |
| `statevar_freq` | `sqrt(2 - 2*cos(2*pi*f/fs))` | State-variable filter frequency coefficient. | ADICtrls StateVarAlg.ReceiveData |
| `statevarq_freq` | `2 - 2*cos(2*pi*f/fs)` | StateVarQAlg frequency coefficient (no sqrt). | ADICtrls StateVarQAlg.ReceiveData |
| `sweep_lin_inc` | `(f_stop - f_start)/(fs/2) / (N - 1)` | Linear sweep frequency increment per step (N = number of steps). | linear_sweep.sc_ValuesChanged |
| `sweep_log_inc` | `10^((log10(f_stop/(fs/2)) - log10(f_start/(fs/2))) / (N - 1)); stop clamped so the ratio fits the 5.23 range` | Log sweep multiplicative increment per step. | log_sweep.sc_ValuesChanged |
| `switch_on` | `on ? 1 : 0` | Switch on/off. | ADICtrls SwitchAlg(28).ONOFF |
| `tanh_table` | `tanh(i/511 * 2*pi), i = 0..511` | 512-point tanh table. | SoftClipTanAlgFullRange.ReceiveData |
| `tc_e27_ms` | `1 - 2.7^(-1/(fs * ms * 0.001))` | Time constant (ms) → one-pole, e approximated 2.7. | EnhanceAlg1940.ReceiveData |
| `thresh_80` | `10^(-x/80)` | Enhancer compression threshold mapping. | EnhanceAlg1940.ReceiveData |
| `tone_index_first_order` | `for each step: first-order filter (FilterType) at f_i log-spaced FreqMin..FreqMax, Gain` | Index-selectable first-order tone table (3 coeffs per step). | ADICtrls ParamToneIndexwStepAlg1stOrder.ReceiveData |
| `tone_index_table` | `for i in 0..Steps-1: f_i log-spaced between FrequencyLow and FrequencyHigh, boost_i linear between Boost`min and Boost`max; section_i = EQ filter(Type/FilterType, f_i, Q, boost_i, gain, ripple)` | Index-selectable parametric tone: a table of Steps biquads selected at runtime by a control pin. | ADICtrls ParamToneIndex*Alg.ReceiveData |

## DC, delays, splitters, muxes & switches

### `DCInpAlg` — dc Input

toolbox: **show** · confidence: exact · path: DC · host: `DC`, `DCHex`

Host sets DCValue = 1.0 on creation.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | DC value | linear | FS | -16 | 16 | 1 | MSB.LSB (default 5.23) | dc_value | Format (MSB/LSB integer boxes, default 5/23) is user-selectable and changes the encoding. DCHex host additionally accepts hex or dB entry. |

### `MultCtrlDelGrowAlg` — Del_Grow

toolbox: **show** · confidence: exact · path: DSP Functions.Delay · host: `MultipleCtrlDelay`

Max delay is STRUCTURAL: it reserves data memory at compile time (ReserveResources). The captured catalog template is a pin-less stub (no _in/_out/buffer), so this cell needs get_Code reproduction in the engine before it is usable.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Delay | delay_samples | samples | 0 | max | 0 | 28.0 | delay_samples | "max" = the buffer length chosen in the DelaySamples`max combo (1..N); also shown in ms (ms = samples*1000/fs, 4 decimals). |

### `MultCtrlFracDelGrowAlg` — Fractional Delay

toolbox: **hide:obsolete** · confidence: exact · path: DSP Functions.Delay.Fractional · host: `MultipleCtrlFracDelay`

Stub template in the catalog (no pins/buffer) — needs get_Code reproduction.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `Limit1buffersize` | *(internal)* | integer | samples | 1 |  | 1 | 28.0 | buffer_size | Set from the max-delay combo. |
| `""` | Delay | delay_frac | samples | 0 | max | 10.01 | 5.23 | frac_delay |  |
| `scalingfactor` | *(internal)* | integer |  |  |  |  | 28.0 | half_buffer |  |

### `MultCtrlFracDelGrowFixedAlg` — Fractional Delay

toolbox: **show** · confidence: exact · path: DSP Functions.Delay.Fractional · host: `MultipleCtrlFracDelay`

Stub template in the catalog.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `Limit1buffersize` | *(internal)* | integer | samples | 1 |  | 1 | 28.0 | buffer_size |  |
| `""` | Delay | delay_frac | samples | 0 | max | 10.01 | 5.23 | frac_delay |  |

### `MultCtrlFracDelGrowAllPassAlg` — All Pass Fractional Delay

toolbox: **hide:obsolete** · confidence: exact · path: DSP Functions.Delay.Fractional.All Pass · host: `MultipleCtrlFracDelay`

All-pass interpolated variant. Stub template in the catalog.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `Limit1buffersize` | *(internal)* | integer | samples | 1 |  | 1 | 28.0 | buffer_size |  |
| `""` | Delay | delay_frac | samples | 0 | max | 10.01 | 5.23 | frac_delay |  |

### `IndexDemuxAlg` — Mono Demux (unselected outputs 0)

toolbox: **show** · confidence: exact · path: Demultiplexers.Index Selectable.Mono · host: `IndexDemux`

Index from a control pin; no parameters.

*No coefficients.*

### `StereoIndexDemuxAlg` — Stereo Demux (unselected outputs 0)

toolbox: **show** · confidence: exact · path: Demultiplexers.Index Selectable.Stereo · host: `IndexDemux`

Index from a control pin; no parameters.

*No coefficients.*

### `ThreeChanXMixer1940Alg` — 3 Channel X Mixer

toolbox: **show** · confidence: partial · path: Mixers.3 Ch · host: `GClass81 (ThreeChannelXMixer)` · repeat: channels; coeff name Text+knob+rep

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `00` | Gain 1 | gain_db | dB | -30 | 6 | -30 | 5.23 | db_to_lin_noclamp | *inferred* Range/default inferred from TwoChanXMixerCtrl. |
| `10` | Gain 2 | gain_db | dB | -30 | 6 | -30 | 5.23 | db_to_lin_noclamp | *inferred*  |
| `20` | Gain 3 | gain_db | dB | -30 | 6 | -30 | 5.23 | db_to_lin_noclamp | *inferred*  |

### `EightChanXMixer1940Alg` — 8 Channel X Mixer

toolbox: **show** · confidence: partial · path: Mixers.8 Ch · host: `GClass80 (EightChannelXMixer)` · repeat: channels; coeff name Text+knob+rep

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `00` | Gain 1 | gain_db | dB | -30 | 6 | -30 | 5.23 | db_to_lin_noclamp | *inferred*  |
| `10` | Gain 2 | gain_db | dB | -30 | 6 | -30 | 5.23 | db_to_lin_noclamp | *inferred*  |
| `20` | Gain 3 | gain_db | dB | -30 | 6 | -30 | 5.23 | db_to_lin_noclamp | *inferred*  |
| `30` | Gain 4 | gain_db | dB | -30 | 6 | -30 | 5.23 | db_to_lin_noclamp | *inferred*  |
| `40` | Gain 5 | gain_db | dB | -30 | 6 | -30 | 5.23 | db_to_lin_noclamp | *inferred*  |
| `50` | Gain 6 | gain_db | dB | -30 | 6 | -30 | 5.23 | db_to_lin_noclamp | *inferred*  |
| `60` | Gain 7 | gain_db | dB | -30 | 6 | -30 | 5.23 | db_to_lin_noclamp | *inferred*  |
| `70` | Gain 8 | gain_db | dB | -30 | 6 | -30 | 5.23 | db_to_lin_noclamp | *inferred*  |

### `DCinputmuxAlgSlew` — Mono Slew

toolbox: **show** · confidence: exact · path: Multiplexers.Index Selectable.Clickless SW Slew.Mono · host: `IndexMuxSlew`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `step` | SW Slew Rate | slew_step |  | 6 | 22 | 12 | 5.23 | mux_slew_step | Written as a 2-word array together with stepcomplement. |
| `stepcomplement` | *(internal)* | internal-derived |  |  |  |  | 5.23 | mux_slew_step | 2^(x-23), second word of the same write. |

### `DCinputmuxAlg` — Mono

toolbox: **show** · confidence: exact · path: Multiplexers.Index Selectable.No Slew (Standard).Mono · host: `IndexMux`

Index-selectable mux: the select index comes from a control PIN; no parameters. Compiles to indexed addressing (data[x + xreg]) which the engine assembler does not support yet.

*No coefficients.*

### `DCinputmux_stereo_Alg` — Stereo

toolbox: **show** · confidence: exact · path: Multiplexers.Index Selectable.No Slew (Standard).Stereo · host: `IndexMux`

Stereo index mux; select from a pin; no parameters.

*No coefficients.*

### `monoMuxSwSlew` — Mono SW Slew

toolbox: **show** · confidence: exact · path: Multiplexers.Switch.Clickless SW Slew.1 Ch · host: `Mux` · repeat: inputs

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `coeffname` | Select | index |  | 0 | N-1 | 0 | 28.0 | radio_index |  |

### `StMuxSwSlew` — Stereo SW Slew

toolbox: **show** · confidence: exact · path: Multiplexers.Switch.Clickless SW Slew.2 Ch · host: `StereoMux` · repeat: inputs

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `coeffname` | Select | index |  | 0 | N-1 | 0 | 28.0 | radio_index | Radio buttons, one per stereo input pair; first is checked by default. |

### `MultiCtrlSplitterSLEW` — Splitter Multiple w/ SW Slew

toolbox: **show** · confidence: exact · path: Splitters.Multiple Control.Clickless SW Slew · host: `MultipleCtrlSplitter` · repeat: outputs

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `1` | Gain | gain_db | dB | -36 | 6 | 0 | 5.23 | db_to_lin_noclamp |  |

### `MultiCtrlSplitter` — Splitter Multiple

toolbox: **show** · confidence: exact · path: Splitters.Multiple Control.No Slew (Standard) · host: `MultipleCtrlSplitter` · repeat: outputs, one gain per output

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `1` | Gain | gain_db | dB | -36 | 6 | 0 | 5.23 | db_to_lin_noclamp | One knob per output k (1-based); coeff name Text+k. |

### `SingleCtrlSplitSlew` — Splitter Single SW Slew

toolbox: **show** · confidence: exact · path: Splitters.Single Control.Clickless SW Slew · host: `SingleCtrlSplitter` · repeat: outputs

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Gain | gain_db | dB | -40 | 8 | 0 | 5.23 | db_to_lin_noclamp |  |

### `SingleCtrlSplit` — Splitter Single

toolbox: **show** · confidence: exact · path: Splitters.Single Control.No Slew (Standard) · host: `SingleCtrlSplitter` · repeat: outputs

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Gain | gain_db | dB | -40 | 8 | 0 | 5.23 | db_to_lin_noclamp | One knob shared by all outputs. |

### `SwitchAlg28` — OnOff 28_0 Output

toolbox: **show** · confidence: partial · path: Switch (0,1).28_0 Format · host: `Switch_cell`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `ison` | On/Off | boolean |  | 0 | 1 | 0 | 28.0 | switch_on | *inferred* Integer (28.0) variant of SwitchAlg. |

### `SwitchAlg` — OnOff 5_23 Output

toolbox: **show** · confidence: partial · path: Switch (0,1).5_23 Format · host: `Switch_cell`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `ison` | On/Off | boolean |  | 0 | 1 | 0 | 5.23 | switch_on | *inferred* Value exact (1/0, 5.23); default-off inferred from the Switch control. |

### `DCInputAlg` — DC Input

toolbox: **hide:no-sigmastudio-toolbox-entry** · confidence: exact · path: Uncategorized · host: `DC`, `DCHex`

Obsolete twin of DCInpAlg.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | DC value | linear | FS | -16 | 16 | 1 | MSB.LSB (default 5.23) | dc_value |  |

## Dynamics processors (compressors, RMS/peak curves)

### `PeakRMSComboMon` — Mono Peak RMS Combo with Ext. Detect (No Post Gain)

toolbox: **show** · confidence: exact · path: Combo: RMS + Peak.Mono · host: `ComboCompressorNoGain`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup_ext | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup_ext | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 1000 | 5.23 | rms_tc |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 2 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 500 | 5.23 | decay_rate |  |
| `holdAll` | Peak Hold | time_ms | ms | 0 | 2000 | 2 | 28.0 | fs * ms / 1000 |  |
| `decayAll` | Peak Decay | rate_dbps | dB/s | 1 | 10000 | 9000 | 5.23 | decay_rate |  |

### `PeakRMSCombo` — Stereo Peak RMS Combo with Ext. Detect (No Post Gain)

toolbox: **show** · confidence: exact · path: Combo: RMS + Peak.Stereo · host: `ComboCompressorNoGain`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup_ext | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup_ext | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 1000 | 5.23 | rms_tc |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 2 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 500 | 5.23 | decay_rate |  |
| `holdAll` | Peak Hold | time_ms | ms | 0 | 2000 | 2 | 28.0 | fs * ms / 1000 |  |
| `decayAll` | Peak Decay | rate_dbps | dB/s | 1 | 10000 | 9000 | 5.23 | decay_rate |  |

### `PeakRMSComboMonExpGain` — Mono Peak RMS Combo with Ext. Detect and Gain Output (No Post Gain)

toolbox: **show** · confidence: exact · path: External Gain Output.Combo: RMS + Peak.Mono · host: `ComboCompressorNoGain`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup_ext | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup_ext | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 1000 | 5.23 | rms_tc |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 2 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 500 | 5.23 | decay_rate |  |
| `holdAll` | Peak Hold | time_ms | ms | 0 | 2000 | 2 | 28.0 | fs * ms / 1000 |  |
| `decayAll` | Peak Decay | rate_dbps | dB/s | 1 | 10000 | 9000 | 5.23 | decay_rate |  |

### `PeakRMSComboExpGain` — Stereo Peak RMS Combo with Ext. Detect and Gain Output (No Post Gain)

toolbox: **show** · confidence: exact · path: External Gain Output.Combo: RMS + Peak.Stereo · host: `ComboCompressorNoGain`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup_ext | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup_ext | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 1000 | 5.23 | rms_tc |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 2 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 500 | 5.23 | decay_rate |  |
| `holdAll` | Peak Hold | time_ms | ms | 0 | 2000 | 2 | 28.0 | fs * ms / 1000 |  |
| `decayAll` | Peak Decay | rate_dbps | dB/s | 1 | 10000 | 9000 | 5.23 | decay_rate |  |

### `MonoPeak_StResHiRange_NoExtDet_NoPos_2ndGenExpGain` — Mono Peak Full Range with Gain Output (No Post Gain)

toolbox: **show** · confidence: exact · path: External Gain Output.Peak.Standard Resolution.Full Range (-90 to +24 dB).No Post Gain.Mono.No Ext Detector Input · host: `Peaking_NoPost_FullRange_CELL`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff. Host prefixes its data array with a 0 readback marker; indices above assume it is stripped before ReceiveData (inferred from index consistency).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_fullrange | table 45 words. 45-word table block (this coeff + "_p1" + 43 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_fullrange | table 44 words. Word 1 of the curve table (written by the table block write). |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `MonoChannelSeparateDetectNoPost2precExpGain` — Mono Peak with Ext. Detect and Gain Output (No Post Gain)

toolbox: **show** · confidence: exact · path: External Gain Output.Peak.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.Mono.Ext Detector Input · host: `CompressorPeakNoPost`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_nodup | table 33 words. 33-word table block (this coeff + "_p1" + 31 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_nodup | table 32 words. Word 1 of the curve table (written by the table block write). |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 8686 | 5.23 | decay_rate |  |

### `MonoChannelSeparateDetectNoPost2precFastReleaseExpGain` — Fast Release Mono Peak with Ext. Detect and Gain Output (No Post Gain)

toolbox: **show** · confidence: exact · path: External Gain Output.Peak.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.Mono.Ext Detector Input.Fast Release · host: `CompressorPeakNoPost`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_nodup | table 33 words. 33-word table block (this coeff + "_p1" + 31 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_nodup | table 32 words. Word 1 of the curve table (written by the table block write). |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 8686 | 5.23 | decay_rate |  |

### `MonoChannelSingleDetectNoPost2precExpGain` — Mono Peak with Gain Output (No Post Gain)

toolbox: **show** · confidence: exact · path: External Gain Output.Peak.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.Mono.No Ext Detector Input · host: `MonoCompressorPeakNoPost`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_nodup | table 33 words. 33-word table block (this coeff + "_p1" + 31 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_nodup | table 32 words. Word 1 of the curve table (written by the table block write). |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 8686 | 5.23 | decay_rate |  |

### `TwoChannelSeparateDetectNoPost2precExpGain` — Stereo Peak with Ext. Detect and Gain Output (No Post Gain)

toolbox: **show** · confidence: exact · path: External Gain Output.Peak.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.Stereo.Ext Detector Input · host: `CompressorPeakNoPost`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_nodup | table 33 words. 33-word table block (this coeff + "_p1" + 31 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_nodup | table 32 words. Word 1 of the curve table (written by the table block write). |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 8686 | 5.23 | decay_rate |  |

### `TwoChannelSeparateDetectNoPost2precFastReleaseExpGain` — Fast Release Stereo Peak with Ext. Detect and Gain Output (No Post Gain)

toolbox: **show** · confidence: exact · path: External Gain Output.Peak.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.Stereo.Ext Detector Input.Fast Release · host: `CompressorPeakNoPost`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_nodup | table 33 words. 33-word table block (this coeff + "_p1" + 31 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_nodup | table 32 words. Word 1 of the curve table (written by the table block write). |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 8686 | 5.23 | decay_rate |  |

### `TwoChannelSingleDetectNoPost2precExpGain` — Stereo Peak with Gain Output (No Post Gain) 

toolbox: **show** · confidence: exact · path: External Gain Output.Peak.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.Stereo.No Ext Detector Input · host: `CompressorPeakNoPost`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_nodup | table 33 words. 33-word table block (this coeff + "_p1" + 31 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_nodup | table 32 words. Word 1 of the curve table (written by the table block write). |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 8686 | 5.23 | decay_rate |  |

### `TwoChannelSingleDetectExpGainAlg_Hi_Res` — Stereo Hi Resolution RMS with Gain Output (No Post Gain)

toolbox: **show** · confidence: exact · path: External Gain Output.RMS.High Resolution.Lower Range (-90 to +6 dB).No Post Gain.Stereo.No Ext Detector Input · host: `HiResolutionCompressor`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_hires | table 67 words. 67-word table block (this coeff + "_p1" + 65 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_hires | table 66 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `MonoNoPostGain3dBFixExpGain` — Mono RMS Full Range with Gain Output (No Post Gain)

toolbox: **show** · confidence: exact · path: External Gain Output.RMS.Standard Resolution.Full Range (-90 to +24 dB).No Post Gain.Mono.No Ext Detector Input · host: `GeneralCompressorNoGain`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup_ext | table 40 words. 40-word table block (this coeff + "_p1" + 38 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup_ext | table 39 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |
| `level` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 0.0025 | Constant written by ReceiveData. |

### `TwoChannelExtDetectExpGainAlgNoGain6dBFix` — Stereo RMS Full Range with Ext. Detect and Gain Output (No Post Gain)

toolbox: **show** · confidence: exact · path: External Gain Output.RMS.Standard Resolution.Full Range (-90 to +24 dB).No Post Gain.Stereo.Ext Detector Input · host: `GeneralCompressorNoGain`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup_ext | table 40 words. 40-word table block (this coeff + "_p1" + 38 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup_ext | table 39 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |
| `level` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 0.0025 | Constant written by ReceiveData. |

### `TwoChannelSingleDetectAlgNoGainExpGain6dBFix` — Stereo RMS Full Range with Gain Output (No Post Gain) 

toolbox: **show** · confidence: exact · path: External Gain Output.RMS.Standard Resolution.Full Range (-90 to +24 dB).No Post Gain.Stereo.No Ext Detector Input · host: `GeneralCompressorNoGain`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup_ext | table 40 words. 40-word table block (this coeff + "_p1" + 38 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup_ext | table 39 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |
| `level` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 0.0025 | Constant written by ReceiveData. |

### `MonoAlgDetectInNoPostExpGain` — Mono RMS with Ext. Detect and Gain Output (No Post Gain)

toolbox: **show** · confidence: exact · path: External Gain Output.RMS.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.Mono.Ext Detector Input · host: `GeneralCompressorNoGain`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `BugFix` | *(internal)* | internal-derived |  |  |  | 0 | 5.23 |  | Declared but never written by SigmaStudio (stays 0). |
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup_ext | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup_ext | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `MonoAlgDetectInNoPostExpGainNoHoldNoDelay` — Mono RMS with Ext. Detect and Gain Output (No Post Gain, Hold and Decay)

toolbox: **show** · confidence: exact · path: External Gain Output.RMS.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.Mono.Ext Detector Input · host: `CompNoHoldNoDecayNoPost`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `BugFix` | *(internal)* | internal-derived |  |  |  | 0 | 5.23 |  | Declared but never written by SigmaStudio (stays 0). |
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |

### `MonoNoPostGainExpGain` — Mono RMS with Gain Output (No Post Gain)

toolbox: **show** · confidence: exact · path: External Gain Output.RMS.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.Mono.No Ext Detector Input · host: `GeneralCompressorNoGain`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup_ext | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup_ext | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `MonoNoPostGainExpGainNoHoldNoDelay` — Mono RMS with Gain Output (No Post Gain, Hold and Decay)

toolbox: **show** · confidence: exact · path: External Gain Output.RMS.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.Mono.No Ext Detector Input · host: `CompNoHoldNoDecayNoPost`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |

### `N_ChannelStereoDetectInNoGainBExpGain` — Multi Channel RMS with Ext. Detect and Gain Output (No Post Gain)

toolbox: **show** · confidence: exact · path: External Gain Output.RMS.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.N-Channel.Ext Detector Input · host: `N_CH_GeneralCompressor`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 121 | 5.23 | rms_tc |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `StereoDetectInNoGainExpGainFix` — Stereo RMS with Ext. Detect and Gain Output (No Post Gain)

toolbox: **show** · confidence: exact · path: External Gain Output.RMS.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.Stereo.Ext Detector Input · host: `GeneralCompressorNoGain`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup_ext | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup_ext | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `StereoDetectInNoGainExpGainNoHoldNoDelay` — Stereo RMS with Ext. Detect and Gain Output (No Post Gain, Hold and Decay)

toolbox: **show** · confidence: exact · path: External Gain Output.RMS.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.Stereo.Ext Detector Input · host: `CompNoHoldNoDecayNoPost`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |

### `TwoChannelSingleDetectAlgNoGainExpGainDelayHoldFix` — Stereo RMS with Gain Output (No Post Gain, Hold and Decay)

toolbox: **show** · confidence: exact · path: External Gain Output.RMS.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.Stereo.No Ext Detector Input · host: `CompNoHoldNoDecayNoPost`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |

### `TwoChannelSingleDetectExpGainAlgNoGainFix` — Stereo RMS with Gain Output (No Post Gain)

toolbox: **show** · confidence: exact · path: External Gain Output.RMS.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.Stereo.No Ext Detector Input · host: `GeneralCompressorNoGain`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup_ext | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup_ext | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `RMSTableAlg` — Mono RMS Table (-93 to 0 dB)

toolbox: **hide:obsolete** · confidence: exact · path: Look Up Tables.RMS Table.Lower Range (-93 to +0 dB) · host: `RMSTable+RMSTableLimit`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | rms_table | table 33 words. 33-word table block (this coeff + "_p1" + 31 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | rms_table | table 32 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 70 | 5.23 | rms_tc |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 4 | 5.23 | decay_rate |  |

### `RMSTableAlgExtRange` — Mono RMS Table (-93 to 3 dB)

toolbox: **hide:obsolete** · confidence: exact · path: Look Up Tables.RMS Table.Range (-93 to +3 dB) · host: `RMSTable+RMSTableLimit`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | rms_table | table 41 words. 41-word table block (this coeff + "_p1" + 39 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | rms_table | table 40 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 70 | 5.23 | rms_tc |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 4 | 5.23 | decay_rate |  |
| `level` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 0.0025 | Constant written by ReceiveData. |
| `low_limit` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 1 | Constant written by ReceiveData. |

### `RMSTableExtRangeFixAlg` — Mono RMS Table (-93 to 3 dB)

toolbox: **show** · confidence: exact · path: Look Up Tables.RMS Table.Range (-93 to +3 dB) · host: `RMSTable+RMSTableLimit`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | rms_table | table 41 words. 41-word table block (this coeff + "_p1" + 39 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | rms_table | table 40 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 70 | 5.23 | rms_tc |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 4 | 5.23 | decay_rate |  |
| `level` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 0.0025 | Constant written by ReceiveData. |
| `low_limit` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 0 | Constant written by ReceiveData. |

### `MonoPeak_StResHiRange_NoExt_NoPos_2ndGen` — Mono Peak Full Range with Ext. Detect(No Post Gain)

toolbox: **show** · confidence: exact · path: Peak.Standard Resolution.Full Range (-90 to +24 dB).No Post Gain.Mono.Ext Detector Input · host: `Peaking_NoPost_FullRange_CELL`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff. Host prefixes its data array with a 0 readback marker; indices above assume it is stripped before ReceiveData (inferred from index consistency).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_fullrange | table 45 words. 45-word table block (this coeff + "_p1" + 43 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_fullrange | table 44 words. Word 1 of the curve table (written by the table block write). |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `MonoPeak_StResHiRange_NoExtDet_NoPos_2ndGen` — Mono Peak Full Range(No Post Gain)

toolbox: **show** · confidence: exact · path: Peak.Standard Resolution.Full Range (-90 to +24 dB).No Post Gain.Mono.No Ext Detector Input · host: `Peaking_NoPost_FullRange_CELL`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff. Host prefixes its data array with a 0 readback marker; indices above assume it is stripped before ReceiveData (inferred from index consistency).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_fullrange | table 45 words. 45-word table block (this coeff + "_p1" + 43 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_fullrange | table 44 words. Word 1 of the curve table (written by the table block write). |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `StereoPeak_StResHiRange_NoExt_NoPos_2ndGen` — Stereo Peak Full Range(No Post Gain)

toolbox: **show** · confidence: exact · path: Peak.Standard Resolution.Full Range (-90 to +24 dB).No Post Gain.Stereo.No Ext Detector Input · host: `Peaking_NoPost_FullRange_CELL`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff. Host prefixes its data array with a 0 readback marker; indices above assume it is stripped before ReceiveData (inferred from index consistency).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_fullrange | table 45 words. 45-word table block (this coeff + "_p1" + 43 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_fullrange | table 44 words. Word 1 of the curve table (written by the table block write). |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `MonoExtraDetectAttackHoldDecay_B` — Mono Peak (Attack-Hold-Decay)

toolbox: **show** · confidence: exact · path: Peak.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.Attack.Mono.Ext Detect · host: `AttackHoldDecayPeakingCompCell_B`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `table` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_nodup | table 33 words. 33-word table block (this coeff + "table_p1" + 31 reserved words). |
| `table_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_nodup | table 32 words. Word 1 of the curve table (written by the table block write). |
| `hold0` | Hold | time_ms | ms | 0 | 2000 | 2 | 28.0 | fs * ms / 1000  (28.0, not truncated first) |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 500 | 5.23 | decay_rate |  |
| `gainlpcoeff` | Attack | rate_dbps | dB/s | 1 | 10000 | 1000 | 5.23 | attack_lp | Shares the Attack control with gainlpcoeffminusone. |
| `gainlpcoeffminusone` | *(internal)* | internal-derived |  |  |  |  | 5.23 | attack_lp_m1 |  |
| `extdetgain` | Gain | gain_db | dB | -24 | 24 | 0 | 5.23 | db_to_lin_noclamp |  |

### `MonoChannelSeparateDetectNoPost2prec` — Mono Peak with Ext. Detect (No Post Gain)

toolbox: **show** · confidence: exact · path: Peak.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.Mono.Ext Detector Input · host: `CompressorPeakNoPost`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_nodup | table 33 words. 33-word table block (this coeff + "_p1" + 31 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_nodup | table 32 words. Word 1 of the curve table (written by the table block write). |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 8686 | 5.23 | decay_rate |  |

### `MonoChannelSeparateDetectNoPost2precFastRelease` — Fast Release Mono Peak with Ext. Detect (No Post Gain)

toolbox: **show** · confidence: exact · path: Peak.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.Mono.Ext Detector Input.Fast Release · host: `CompressorPeakNoPost`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_nodup | table 33 words. 33-word table block (this coeff + "_p1" + 31 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_nodup | table 32 words. Word 1 of the curve table (written by the table block write). |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 8686 | 5.23 | decay_rate |  |

### `MonoChannelSingleDetectNoPost2prec` — Mono Peak (No Post Gain)

toolbox: **show** · confidence: exact · path: Peak.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.Mono.No Ext Detector Input · host: `MonoCompressorPeakNoPost`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_nodup | table 33 words. 33-word table block (this coeff + "_p1" + 31 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_nodup | table 32 words. Word 1 of the curve table (written by the table block write). |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 8686 | 5.23 | decay_rate |  |

### `TwoChannelSeparateDetectNoPost2prec` — Stereo Peak with Ext. Detect (No Post Gain)

toolbox: **show** · confidence: exact · path: Peak.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.Stereo.Ext Detector Input · host: `CompressorPeakNoPost`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_nodup | table 33 words. 33-word table block (this coeff + "_p1" + 31 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_nodup | table 32 words. Word 1 of the curve table (written by the table block write). |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 8686 | 5.23 | decay_rate |  |

### `TwoChannelSeparateDetectNoPost2precFastRelease` — Fast Release Stereo Peak with Ext. Detect (No Post Gain)

toolbox: **show** · confidence: exact · path: Peak.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.Stereo.Ext Detector Input.Fast Release · host: `CompressorPeakNoPost`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_nodup | table 33 words. 33-word table block (this coeff + "_p1" + 31 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_nodup | table 32 words. Word 1 of the curve table (written by the table block write). |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 8686 | 5.23 | decay_rate |  |

### `TwoChannelSingleDetectNoPost2prec` — Stereo Peak (No Post Gain)

toolbox: **show** · confidence: exact · path: Peak.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.Stereo.No Ext Detector Input · host: `CompressorPeakNoPost`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_nodup | table 33 words. 33-word table block (this coeff + "_p1" + 31 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_nodup | table 32 words. Word 1 of the curve table (written by the table block write). |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 8686 | 5.23 | decay_rate |  |

### `TwoChannelSeparateDetect2prec` — Stereo Peak with Ext. Detect (Post Gain)

toolbox: **show** · confidence: exact · path: Peak.Standard Resolution.Lower Range (-90 to +6 dB).Post Gain.Stereo.Ext Detector Input · host: `CompressorPeak`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_nodup | table 33 words. 33-word table block (this coeff + "_p1" + 31 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_nodup | table 32 words. Word 1 of the curve table (written by the table block write). |
| `post_gain` | Post Gain | gain_db | dB | -30 | 30 | 0 | 5.23 | post_gain_sqrt |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 8686 | 5.23 | decay_rate |  |

### `TwoChannelSingleDetect2prec` — Stereo Peak (Post Gain)

toolbox: **show** · confidence: exact · path: Peak.Standard Resolution.Lower Range (-90 to +6 dB).Post Gain.Stereo.No Ext Detector Input · host: `CompressorPeak`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_nodup | table 33 words. 33-word table block (this coeff + "_p1" + 31 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_nodup | table 32 words. Word 1 of the curve table (written by the table block write). |
| `post_gain` | Post Gain | gain_db | dB | -30 | 30 | 0 | 5.23 | post_gain_sqrt |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 8686 | 5.23 | decay_rate |  |

### `TwoChannelSingleDetectAlg_Hi_Res` — Stereo Hi Resolution RMS (No Post Gain)

toolbox: **show** · confidence: exact · path: RMS.High Resolution.Lower Range (-90 to +6 dB).No Post Gain.Stereo.No Ext Detector Input · host: `HiResolutionCompressor`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_hires | table 67 words. 67-word table block (this coeff + "_p1" + 65 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_hires | table 66 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `MonoNoPostGain3dBFix` — Mono RMS Full Range (No Post Gain)

toolbox: **show** · confidence: exact · path: RMS.Standard Resolution.Full Range (-90 to +24 dB).No Post Gain.Mono.No Ext Detector Input · host: `GeneralCompressorNoGain`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup_ext | table 40 words. 40-word table block (this coeff + "_p1" + 38 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup_ext | table 39 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |
| `level` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 0.0025 | Constant written by ReceiveData. |

### `TwoChannelExtDetectAlgNoGain6dBFix` — Stereo RMS Full Range with Ext. Detect (No Post Gain)

toolbox: **show** · confidence: exact · path: RMS.Standard Resolution.Full Range (-90 to +24 dB).No Post Gain.Stereo.Ext Detector Input · host: `GeneralCompressorNoGain`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup_ext | table 40 words. 40-word table block (this coeff + "_p1" + 38 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup_ext | table 39 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |
| `level` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 0.0025 | Constant written by ReceiveData. |

### `TwoChannelSingleDetectAlgNoGain6dBFix` — Stereo RMS Full Range (No Post Gain) 

toolbox: **show** · confidence: exact · path: RMS.Standard Resolution.Full Range (-90 to +24 dB).No Post Gain.Stereo.No Ext Detector Input · host: `GeneralCompressorNoGain`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup_ext | table 40 words. 40-word table block (this coeff + "_p1" + 38 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup_ext | table 39 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |
| `level` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 0.0025 | Constant written by ReceiveData. |

### `StdRMSCompressorAlgIndp_SecondGen` — Independent Standard Stereo RMS Second Gen

toolbox: **show** · confidence: partial · path: RMS.Standard Resolution.Lower Range (-90 to +6 dB) · host: `StdCompressorIndependentInCell`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff. Host prefixes its data array with a 0 readback marker; indices above assume it is stripped before ReceiveData (inferred from index consistency).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_std | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_std | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | Attack | time_ms | ms | 1 | 10000 | 72 | 5.23 | rms_tc_ms |  |
| `hold` | Hold | time_ms | ms | 0 | 5000 | 0 | 28.0 | hold_samples | Std compressor UI shows hold in seconds (0.022..5 s); value is ms here. |
| `decay` | Release | time_ms | ms | 1 | 10000 | 868 | 5.23 | decay_ms |  |
| `attenuation` | Input Gain | gain_db | dB | -30 | 30 | 0 | 5.23 | db_to_lin_noclamp | *inferred* 10^(InputGain/20); also shifts the curve (comp_table_std). Range inferred. |
| `linked` | Linked | boolean |  | 0 | 1 | 0 | 5.23 | checked ? 1 : 0 |  |

### `StdRMSCompressorAlg_2ndGen` — Standard Stereo RMS Second Gen

toolbox: **show** · confidence: partial · path: RMS.Standard Resolution.Lower Range (-90 to +6 dB) · host: `StdCompressorCell`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff. Host prefixes its data array with a 0 readback marker; indices above assume it is stripped before ReceiveData (inferred from index consistency).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_std | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_std | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | Attack | time_ms | ms | 1 | 10000 | 72 | 5.23 | rms_tc_ms |  |
| `hold` | Hold | time_ms | ms | 0 | 5000 | 0 | 28.0 | hold_samples | Std compressor UI shows hold in seconds (0.022..5 s); value is ms here. |
| `decay` | Release | time_ms | ms | 1 | 10000 | 868 | 5.23 | decay_ms |  |
| `attenuation` | Input Gain | gain_db | dB | -30 | 30 | 0 | 5.23 | db_to_lin_noclamp | *inferred* 10^(InputGain/20); also shifts the curve (comp_table_std). Range inferred. |
| `RMS_disp` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 0 | Declared but never written by ReceiveData: stays 0. |

### `StdRMSCompressorExtDetAlg_SecondGen` — Standard Stereo RMS with Ext. Detect Second Gen

toolbox: **show** · confidence: partial · path: RMS.Standard Resolution.Lower Range (-90 to +6 dB).Ext Detector Input · host: `StdCompressorCell`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff. Host prefixes its data array with a 0 readback marker; indices above assume it is stripped before ReceiveData (inferred from index consistency).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_std | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_std | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | Attack | time_ms | ms | 1 | 10000 | 72 | 5.23 | rms_tc_ms |  |
| `hold` | Hold | time_ms | ms | 0 | 5000 | 0 | 28.0 | hold_samples | Std compressor UI shows hold in seconds (0.022..5 s); value is ms here. |
| `decay` | Release | time_ms | ms | 1 | 10000 | 868 | 5.23 | decay_ms |  |
| `attenuation` | Input Gain | gain_db | dB | -30 | 30 | 0 | 5.23 | db_to_lin_noclamp | *inferred* 10^(InputGain/20); also shifts the curve (comp_table_std). Range inferred. |
| `RMS_disp` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 0 | Declared but never written by ReceiveData: stays 0. |

### `MonoAlgDetectInNoPost` — Mono RMS with Ext. Detect (No Post Gain)

toolbox: **show** · confidence: exact · path: RMS.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.Mono.Ext Detector Input · host: `GeneralCompressorNoGain`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `BugFix` | *(internal)* | internal-derived |  |  |  | 0 | 5.23 |  | Declared but never written by SigmaStudio (stays 0). |
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup_ext | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup_ext | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `MonoAlgDetectInNoPostNoHoldNoDelay` — Mono RMS with Ext. Detect (No Post Gain, Hold and Decay)

toolbox: **show** · confidence: exact · path: RMS.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.Mono.Ext Detector Input · host: `CompNoHoldNoDecayNoPost`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `BugFix` | *(internal)* | internal-derived |  |  |  | 0 | 5.23 |  | Declared but never written by SigmaStudio (stays 0). |
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |

### `MonoNoPostGain` — Mono RMS (No Post Gain)

toolbox: **show** · confidence: exact · path: RMS.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.Mono.No Ext Detector Input · host: `GeneralCompressorNoGain`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup_ext | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup_ext | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `MonoNoPostGainNoHoldNoDelay` — Mono RMS (No Post Gain, Hold and Decay)

toolbox: **show** · confidence: exact · path: RMS.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.Mono.No Ext Detector Input · host: `CompNoHoldNoDecayNoPost`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |

### `N_ChannelStereoDetectInNoGainB` — Multi Channel RMS with Ext. Detect (No Post Gain)

toolbox: **show** · confidence: exact · path: RMS.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.N-Channel.Ext Detector Input · host: `N_CH_GeneralCompressor`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 121 | 5.23 | rms_tc |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `StereoDetectInNoGainFix` — Stereo RMS with Ext. Detect (No Post Gain)

toolbox: **show** · confidence: exact · path: RMS.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.Stereo.Ext Detector Input · host: `GeneralCompressorNoGain`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup_ext | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup_ext | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `StereoDetectInNoGainNoHoldNoDelay` — Stereo RMS with Ext. Detect (No Post Gain, Hold and Decay)

toolbox: **show** · confidence: exact · path: RMS.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.Stereo.Ext Detector Input · host: `CompNoHoldNoDecayNoPost`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |

### `TwoChannelSingleDetectAlgNoGainDelayHoldFix` — Stereo RMS (No Post Gain, Hold and Decay)

toolbox: **show** · confidence: exact · path: RMS.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.Stereo.No Ext Detector Input · host: `CompNoHoldNoDecayNoPost`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |

### `TwoChannelSingleDetectAlgNoGainFix` — Stereo RMS (No Post Gain)

toolbox: **show** · confidence: exact · path: RMS.Standard Resolution.Lower Range (-90 to +6 dB).No Post Gain.Stereo.No Ext Detector Input · host: `GeneralCompressorNoGain`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup_ext | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup_ext | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `MonoAlgDetectIn` — Mono RMS Ext. Detect (Post Gain)

toolbox: **show** · confidence: exact · path: RMS.Standard Resolution.Lower Range (-90 to +6 dB).Post Gain.Mono.Ext Detector Input · host: `GeneralCompressor`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup_ext | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup_ext | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `post_gain` | Post Gain | gain_db | dB | -30 | 30 | 0 | 5.23 | post_gain_sqrt |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `MonoAlg` — Mono RMS (Post Gain)

toolbox: **show** · confidence: exact · path: RMS.Standard Resolution.Lower Range (-90 to +6 dB).Post Gain.Mono.No Ext Detector Input · host: `GeneralCompressor`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup_ext | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup_ext | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `post_gain` | Post Gain | gain_db | dB | -30 | 30 | 0 | 5.23 | post_gain_sqrt |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `MonoSingleDetectAlg` — Mono 1 RMS

toolbox: **hide:obsolete** · confidence: exact · path: RMS.Standard Resolution.Lower Range (-90 to +6 dB).Post Gain.Mono.No Ext Detector Input · host: `GeneralCompressor2`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff. Host prefixes its data array with a 0 readback marker; indices above assume it is stripped before ReceiveData (inferred from index consistency).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS_disp` | *(internal)* | internal-derived |  |  |  |  | 5.23 | rms_disp_legacy |  |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `post_gain` | Post Gain | gain_db | dB | -30 | 30 | 0 | 5.23 | post_gain_sqrt |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `MonoVisualExtOutAlg` — Mono Visual_Out Second_Gen

toolbox: **hide:obsolete** · confidence: exact · path: RMS.Standard Resolution.Lower Range (-90 to +6 dB).Post Gain.Mono.No Ext Detector Input · host: `GeneralCompressor2`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff. Host prefixes its data array with a 0 readback marker; indices above assume it is stripped before ReceiveData (inferred from index consistency).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS_disp` | *(internal)* | internal-derived |  |  |  |  | 5.23 | rms_disp |  |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `post_gain` | Post Gain | gain_db | dB | -30 | 30 | 0 | 5.23 | post_gain_sqrt |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `MonoVisualExtOutAlgNew` — Mono RMS (Post Gain) (Display) Second Gen

toolbox: **show** · confidence: exact · path: RMS.Standard Resolution.Lower Range (-90 to +6 dB).Post Gain.Mono.No Ext Detector Input · host: `GeneralCompressor2`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff. Host prefixes its data array with a 0 readback marker; indices above assume it is stripped before ReceiveData (inferred from index consistency).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS_disp` | *(internal)* | internal-derived |  |  |  |  | 5.23 | rms_disp |  |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `post_gain` | Post Gain | gain_db | dB | -30 | 30 | 0 | 5.23 | post_gain_sqrt |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `StereoDetectInFix` — Stereo RMS Ext. Detect (Post Gain)

toolbox: **show** · confidence: exact · path: RMS.Standard Resolution.Lower Range (-90 to +6 dB).Post Gain.Stereo.Ext Detector Input · host: `GeneralCompressor`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup_ext | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup_ext | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `post_gain` | Post Gain | gain_db | dB | -30 | 30 | 0 | 5.23 | post_gain_sqrt |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `TwoChannelSingleDetectAlg4` — Stereo 1 RMS

toolbox: **hide:obsolete** · confidence: exact · path: RMS.Standard Resolution.Lower Range (-90 to +6 dB).Post Gain.Stereo.No Ext Detector Input · host: `GeneralCompressor2`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff. Host prefixes its data array with a 0 readback marker; indices above assume it is stripped before ReceiveData (inferred from index consistency).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS_disp` | *(internal)* | internal-derived |  |  |  |  | 5.23 | rms_disp |  |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `post_gain` | Post Gain | gain_db | dB | -30 | 30 | 0 | 5.23 | post_gain_sqrt |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `TwoChannelSingleDetectAlg5` — Stereo RMS (Post Gain) (Display)

toolbox: **show** · confidence: exact · path: RMS.Standard Resolution.Lower Range (-90 to +6 dB).Post Gain.Stereo.No Ext Detector Input · host: `GeneralCompressor2`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff. Host prefixes its data array with a 0 readback marker; indices above assume it is stripped before ReceiveData (inferred from index consistency).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS_disp` | *(internal)* | internal-derived |  |  |  |  | 5.23 | rms_disp |  |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `post_gain` | Post Gain | gain_db | dB | -30 | 30 | 0 | 5.23 | post_gain_sqrt |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `TwoChannelSingleDetectAlgFix` — Stereo RMS (Post Gain)

toolbox: **show** · confidence: exact · path: RMS.Standard Resolution.Lower Range (-90 to +6 dB).Post Gain.Stereo.No Ext Detector Input · host: `GeneralCompressor`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup_ext | table 34 words. 34-word table block (this coeff + "_p1" + 32 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup_ext | table 33 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `post_gain` | Post Gain | gain_db | dB | -30 | 30 | 0 | 5.23 | post_gain_sqrt |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `StereoDetectIn` — Stereo RMS/Detect

toolbox: **hide:no-sigmastudio-toolbox-entry** · confidence: exact · path: Uncategorized · host: `GeneralCompressor`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff. Legacy (non-"Fix") variant: writes a 33-word table from a 34-entry host array and reads its scalars one index early — SigmaStudio itself mis-programs it; prefer the Fix variant.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup_ext | table 33 words. 33-word table block (this coeff + "_p1" + 31 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup_ext | table 32 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `post_gain` | Post Gain | gain_db | dB | -30 | 30 | 0 | 5.23 | post_gain_sqrt |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `StereoDetectInNoGain` — Stereo RMS/Detect (no post gain)

toolbox: **hide:no-sigmastudio-toolbox-entry** · confidence: exact · path: Uncategorized · host: `GeneralCompressorNoGain`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff. Legacy (non-"Fix") variant: writes a 33-word table from a 34-entry host array and reads its scalars one index early — SigmaStudio itself mis-programs it; prefer the Fix variant.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup_ext | table 33 words. 33-word table block (this coeff + "_p1" + 31 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup_ext | table 32 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `TwoChannelSeparateDetect` — Stereo Separate Detect w / gain

toolbox: **hide:no-sigmastudio-toolbox-entry** · confidence: exact · path: Uncategorized · host: `CompressorPeak`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_nodup | table 33 words. 33-word table block (this coeff + "_p1" + 31 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_nodup | table 32 words. Word 1 of the curve table (written by the table block write). |
| `post_gain` | Post Gain | gain_db | dB | -30 | 30 | 0 | 5.23 | post_gain_sqrt |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 8686 | 5.23 | decay_rate |  |

### `TwoChannelSeparateDetectNoPost` — Stereo Separate Detect (no gain)

toolbox: **hide:no-sigmastudio-toolbox-entry** · confidence: exact · path: Uncategorized · host: `CompressorPeakNoPost`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_nodup | table 33 words. 33-word table block (this coeff + "_p1" + 31 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_nodup | table 32 words. Word 1 of the curve table (written by the table block write). |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 8686 | 5.23 | decay_rate |  |

### `TwoChannelSingleDetect` — Stereo 1 Peak w / gain

toolbox: **hide:no-sigmastudio-toolbox-entry** · confidence: exact · path: Uncategorized · host: `CompressorPeak`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_nodup | table 33 words. 33-word table block (this coeff + "_p1" + 31 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_nodup | table 32 words. Word 1 of the curve table (written by the table block write). |
| `post_gain` | Post Gain | gain_db | dB | -30 | 30 | 0 | 5.23 | post_gain_sqrt |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 8686 | 5.23 | decay_rate |  |

### `TwoChannelSingleDetectAlg` — Stereo 1 RMS

toolbox: **hide:no-sigmastudio-toolbox-entry** · confidence: exact · path: Uncategorized · host: `GeneralCompressor`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff. Legacy (non-"Fix") variant: writes a 33-word table from a 34-entry host array and reads its scalars one index early — SigmaStudio itself mis-programs it; prefer the Fix variant.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup_ext | table 33 words. 33-word table block (this coeff + "_p1" + 31 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup_ext | table 32 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `post_gain` | Post Gain | gain_db | dB | -30 | 30 | 0 | 5.23 | post_gain_sqrt |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `TwoChannelSingleDetectAlg2` — Stereo 1 RMS

toolbox: **hide:no-sigmastudio-toolbox-entry** · confidence: exact · path: Uncategorized · host: `GeneralCompressor2`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff. Host prefixes its data array with a 0 readback marker; indices above assume it is stripped before ReceiveData (inferred from index consistency).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup | table 33 words. 33-word table block (this coeff + "_p1" + 31 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup | table 32 words. Word 1 of the curve table (written by the table block write). |
| `RMS_disp` | *(internal)* | internal-derived |  |  |  |  | 5.23 | rms_disp_legacy |  |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | abs(1 - 10^(TC/441000)) | Legacy alg: hardcoded 44.1 kHz. |
| `post_gain` | Post Gain | gain_db | dB | -30 | 30 | 0 | 5.23 | post_gain_sqrt |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `TwoChannelSingleDetectAlg3` — Stereo 1 RMS

toolbox: **hide:no-sigmastudio-toolbox-entry** · confidence: exact · path: Uncategorized · host: `GeneralCompressor2`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff. Host prefixes its data array with a 0 readback marker; indices above assume it is stripped before ReceiveData (inferred from index consistency).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup | table 33 words. 33-word table block (this coeff + "_p1" + 31 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup | table 32 words. Word 1 of the curve table (written by the table block write). |
| `RMS_disp` | *(internal)* | internal-derived |  |  |  |  | 5.23 | rms_disp_legacy |  |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | abs(1 - 10^(TC/441000)) | Legacy alg: hardcoded 44.1 kHz. |
| `post_gain` | Post Gain | gain_db | dB | -30 | 30 | 0 | 5.23 | post_gain_sqrt |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `TwoChannelSingleDetectAlgNoGain` — Stereo 1 RMS (no post gain)

toolbox: **hide:no-sigmastudio-toolbox-entry** · confidence: exact · path: Uncategorized · host: `GeneralCompressorNoGain`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff. Legacy (non-"Fix") variant: writes a 33-word table from a 34-entry host array and reads its scalars one index early — SigmaStudio itself mis-programs it; prefer the Fix variant.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup_ext | table 33 words. 33-word table block (this coeff + "_p1" + 31 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup_ext | table 32 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `TwoChannelSingleDetectAlgNoGainDelayHold` — Stereo 1 RMS (NO: gain,hold,decay)

toolbox: **hide:no-sigmastudio-toolbox-entry** · confidence: exact · path: Uncategorized · host: `CompNoHoldNoDecayNoPost`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff. Legacy (non-"Fix") variant: writes a 33-word table from a 34-entry host array and reads its scalars one index early — SigmaStudio itself mis-programs it; prefer the Fix variant.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup | table 33 words. 33-word table block (this coeff + "_p1" + 31 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup | table 32 words. Word 1 of the curve table (written by the table block write). |
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |

### `TwoChannelSingleDetectNoPost` — Stereo 1 Peak (no gain)

toolbox: **hide:no-sigmastudio-toolbox-entry** · confidence: exact · path: Uncategorized · host: `CompressorPeakNoPost`

Dynamics processor. The editor should present a curve editor (breakpoints → table) plus the scalar controls; all table words are written as one block starting at the first table coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_nodup | table 33 words. 33-word table block (this coeff + "_p1" + 31 reserved words). |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_nodup | table 32 words. Word 1 of the curve table (written by the table block write). |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 8686 | 5.23 | decay_rate |  |

## Effects & psychoacoustics

### `BassBAlg` — Mono Dynamic Bass Boost

toolbox: **show** · confidence: partial · path: Dynamic Bass.Mono · host: `BassBoost`

Dynamic bass boost; controls: LowPassFrequency, MinimumGain, TimeConstant, Threshold, CompressionRatio, BassBoostFrequency, BassBoostBoost. Table/biquad derivations not fully transcribed.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `freq_varq` | Boost frequency | frequency | Hz |  |  |  | 5.23 | res_freq |  |
| `iir_coeff_0_biq` | Low-pass frequency | biquad |  |  |  |  | 5.23 | low-pass biquad from LowPassFrequency → B0 | *inferred*  |
| `iir_coeff_1_biq` | Low-pass frequency | biquad |  |  |  |  | 5.23 | low-pass biquad from LowPassFrequency → B1 | *inferred*  |
| `iir_coeff_2_biq` | Low-pass frequency | biquad |  |  |  |  | 5.23 | low-pass biquad from LowPassFrequency → B2 | *inferred*  |
| `iir_coeff_3_biq` | Low-pass frequency | biquad |  |  |  |  | 5.23 | low-pass biquad from LowPassFrequency → -A1 | *inferred*  |
| `iir_coeff_4_biq` | Low-pass frequency | biquad |  |  |  |  | 5.23 | low-pass biquad from LowPassFrequency → -A2 | *inferred*  |
| `compbase_table1_comp` | Dynamics | curve_table | dB |  |  |  | 5.23 | 33-pt linear-gain table from Threshold, CompressionRatio, MinimumGain, BoostGain | *inferred* table 33 words. MinimumGain default -5 dB. |
| `compbase_table1_p1_comp` | *(internal)* | curve_table |  |  |  |  | 5.23 | see compbase_table1_comp | *inferred* table 32 words.  |
| `TCONST_comp` | Time constant | time |  |  |  |  | 5.23 | 1 - timeconstant | *inferred*  |

### `EnhanceAlg1940` — Mono Dynamic Bass Enhancement

toolbox: **show** · confidence: partial · path: Dynamic Bass.Mono · host: `BassEnhance`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `freq_varq` | Boost frequency | frequency | Hz |  |  |  | 5.23 | res_freq |  |
| `iir_coeff_0_biq` | Boost filter | biquad |  |  |  |  | 5.23 | boost biquad → B0 | *inferred*  |
| `iir_coeff_1_biq` | Boost filter | biquad |  |  |  |  | 5.23 | boost biquad → B1 | *inferred*  |
| `iir_coeff_2_biq` | Boost filter | biquad |  |  |  |  | 5.23 | boost biquad → B2 | *inferred*  |
| `iir_coeff_3_biq` | Boost filter | biquad |  |  |  |  | 5.23 | boost biquad → -A1 | *inferred*  |
| `iir_coeff_4_biq` | Boost filter | biquad |  |  |  |  | 5.23 | boost biquad → -A2 | *inferred*  |
| `TCONST_comp` | Time constant | time_ms | ms |  |  |  | 5.23 | tc_e27_ms |  |
| `compthresh` | Threshold | gain_db | dB | -24 | 20 | -15 | 5.23 | thresh_80 | Shown as "Threshold"; it is the MinimumGain control relabelled. |
| `lowlevel_boost` | Boost | gain_db | dB |  | 20 |  | 5.23 | neg_db_to_lin |  |

### `BassBAlg_stereo` — Stereo Dynamic Bass Boost

toolbox: **show** · confidence: partial · path: Dynamic Bass.Stereo · host: `BassBoost`

Dynamic bass boost; controls: LowPassFrequency, MinimumGain, TimeConstant, Threshold, CompressionRatio, BassBoostFrequency, BassBoostBoost. Table/biquad derivations not fully transcribed.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `freq_varq` | Boost frequency | frequency | Hz |  |  |  | 5.23 | res_freq |  |
| `iir_coeff_0_biq` | Low-pass frequency | biquad |  |  |  |  | 5.23 | low-pass biquad from LowPassFrequency → B0 | *inferred*  |
| `iir_coeff_1_biq` | Low-pass frequency | biquad |  |  |  |  | 5.23 | low-pass biquad from LowPassFrequency → B1 | *inferred*  |
| `iir_coeff_2_biq` | Low-pass frequency | biquad |  |  |  |  | 5.23 | low-pass biquad from LowPassFrequency → B2 | *inferred*  |
| `iir_coeff_3_biq` | Low-pass frequency | biquad |  |  |  |  | 5.23 | low-pass biquad from LowPassFrequency → -A1 | *inferred*  |
| `iir_coeff_4_biq` | Low-pass frequency | biquad |  |  |  |  | 5.23 | low-pass biquad from LowPassFrequency → -A2 | *inferred*  |
| `compbase_table1_comp` | Dynamics | curve_table | dB |  |  |  | 5.23 | 33-pt linear-gain table from Threshold, CompressionRatio, MinimumGain, BoostGain | *inferred* table 33 words. MinimumGain default -5 dB. |
| `compbase_table1_p1_comp` | *(internal)* | curve_table |  |  |  |  | 5.23 | see compbase_table1_comp | *inferred* table 32 words.  |
| `TCONST_comp` | Time constant | time |  |  |  |  | 5.23 | 1 - timeconstant | *inferred*  |

### `EnhanceAlg_st` — Stereo Dynamic Bass Enhancement

toolbox: **show** · confidence: partial · path: Dynamic Bass.Stereo · host: `BassEnhance`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `freq_varq` | Boost frequency | frequency | Hz |  |  |  | 5.23 | res_freq |  |
| `iir_coeff_0_biq` | Boost filter | biquad |  |  |  |  | 5.23 | boost biquad → B0 | *inferred*  |
| `iir_coeff_1_biq` | Boost filter | biquad |  |  |  |  | 5.23 | boost biquad → B1 | *inferred*  |
| `iir_coeff_2_biq` | Boost filter | biquad |  |  |  |  | 5.23 | boost biquad → B2 | *inferred*  |
| `iir_coeff_3_biq` | Boost filter | biquad |  |  |  |  | 5.23 | boost biquad → -A1 | *inferred*  |
| `iir_coeff_4_biq` | Boost filter | biquad |  |  |  |  | 5.23 | boost biquad → -A2 | *inferred*  |
| `TCONST_comp` | Time constant | time_ms | ms |  |  |  | 5.23 | tc_e27_ms |  |
| `compthresh` | Threshold | gain_db | dB | -24 | 20 | -15 | 5.23 | thresh_80 | Shown as "Threshold"; it is the MinimumGain control relabelled. |
| `lowlevel_boost` | Boost | gain_db | dB |  | 20 |  | 5.23 | neg_db_to_lin |  |

### `midnight_modeAlg1940` — Midnight_Mode

toolbox: **hide:not-for-adau1701** · confidence: exact · path: Dynamic Processing

AD1940-only midnight mode.

*No coefficients.*

### `Chorus1940` — Chorus

toolbox: **show** · confidence: partial · path: Effects · host: `Chorus`

Obsolete-era chorus; almost everything is a fixed constant.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `vox_level` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 1.0 |  |
| `src_64` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_63` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_62` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_61` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_60` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_59` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_58` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_57` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_56` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_55` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_54` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_53` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_52` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_51` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_50` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_49` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_48` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_47` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_46` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_45` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_44` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_43` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_42` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_41` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_40` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_39` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_38` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_37` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_36` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_35` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_34` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_33` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_32` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_31` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_30` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_29` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_28` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_27` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_26` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_25` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_24` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_23` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_22` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_21` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_20` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_19` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_18` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_17` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_16` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_15` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_14` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_13` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_12` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_11` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_10` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_9` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_8` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_7` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_6` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_5` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_4` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_3` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_2` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_1` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `src_0` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed 65-tap source table (one array write from src_64). |
| `ch_hp` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 0.9 |  |
| `ch_lp` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 0.2 |  |
| `ch_lfo_inc` | LFO rate | integer |  |  |  | 63 | 28.0 | x | *inferred*  |
| `ch_loop_gain` | Feedback | linear | × |  |  | 0.625 | 5.23 | x | *inferred*  |
| `ch_half_excurs` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 393216 |  |
| `offset_s` | *(internal)* | table |  |  |  |  | 28.0 |  | table 3 words. Fixed 3-word offset array. |
| `mask` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 8388607 |  |
| `tscale` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 2^-15 |  |
| `c707` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 0.707107 |  |
| `ch_pan_same` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 0.866 |  |
| `ch_pan_dif` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 0.5 |  |

### `FlangeAlg` — Flanger

toolbox: **show** · confidence: exact · path: Effects · host: `FlangeCell`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `buffersize` | Max delay | integer | samples |  |  | 500 | 28.0 | x | STRUCTURAL: reserves the delay buffer (combo, default 500). |
| `maxdel` | Delay | time_ms | ms |  |  |  | 5.23 | flange_delay |  |
| `lfo` | LFO | frequency | Hz |  |  |  | 5.23 | osc_increment |  |
| `wdmix` | Wet/dry | percent | % | 0 | 100 | 50 | 5.23 | x/100 |  |
| `mask` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 255 |  |
| `fs` | *(internal)* | internal-derived |  |  |  |  | 28.0 | round(fs) | Sample rate as an integer. |

### `Reverb1940` — Reverb

toolbox: **hide:not-for-adau1701** · confidence: exact · path: Effects

AD1940/Sigma200 reverb (no IDspSigma100).

*No coefficients.*

### `Reverb3rdGen` — Reverb

toolbox: **hide:not-for-adau1701** · confidence: exact · path: Effects

AD1940/Sigma200 reverb (no IDspSigma100).

*No coefficients.*

### `Reverb_3rdGen` — Reverb

toolbox: **hide:not-for-adau1701** · confidence: exact · path: Effects

AD1940/Sigma200 reverb (no IDspSigma100).

*No coefficients.*

### `FullLoudnessAlg` — Full Loudness

toolbox: **hide:not-for-adau1701** · confidence: exact · path: Loudness.Full Freq

AD1940-only (does not declare IDspSigma100); no SigmaStudio toolbox host.

*No coefficients.*

### `LoudnessLH100` — L&H Freq Loudness Slew

toolbox: **show** · confidence: inferred · path: Loudness.Full Freq.Clickless SW Slew · host: `LoudnessLowHigh`

Filters written as one 5-word block [b0_hi, b1_hi, a1_hi, b0_low, a1_low].

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `level_low` | Low level | gain_db | dB |  |  |  | 5.23 | db_to_lin_noclamp | *inferred*  |
| `level_hi` | High level | gain_db | dB |  |  |  | 5.23 | db_to_lin_noclamp | *inferred*  |
| `iir_coeff_b0_hi` | High frequency | first_order |  |  |  |  | 5.23 | first-order HP from frequency (5-word block) | *inferred*  |
| `iir_coeff_b1_hi` | High frequency | first_order |  |  |  |  | 5.23 | see iir_coeff_b0_hi | *inferred*  |
| `iir_coeff_a1_hi` | High frequency | first_order |  |  |  |  | 5.23 | see iir_coeff_b0_hi | *inferred*  |
| `iir_coeff_b0_low` | Low frequency | first_order |  |  |  |  | 5.23 | first-order LP from frequency | *inferred*  |
| `iir_coeff_a1_low` | Low frequency | first_order |  |  |  |  | 5.23 | see iir_coeff_b0_low | *inferred*  |
| `target` | Volume | gain_db | dB |  |  |  | 5.23 | db_to_lin_noclamp | *inferred*  |

### `LoudnessLHExtAlg` — L&H Loudness w/Ext Vol Ctrl

toolbox: **show** · confidence: partial · path: Loudness.Full Freq.Clickless SW Slew · host: `LoudLoHiSWExtCell`

Filters written as one 5-word block [b0_hi, b1_hi, a1_hi, b0_low, a1_low].

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `level_low` | Low level | gain_db | dB |  |  |  | 5.23 | db_to_lin_noclamp | *inferred*  |
| `level_hi` | High level | gain_db | dB |  |  |  | 5.23 | db_to_lin_noclamp | *inferred*  |
| `iir_coeff_b0_hi` | High frequency | first_order |  |  |  |  | 5.23 | first-order HP from frequency (5-word block) | *inferred*  |
| `iir_coeff_b1_hi` | High frequency | first_order |  |  |  |  | 5.23 | see iir_coeff_b0_hi | *inferred*  |
| `iir_coeff_a1_hi` | High frequency | first_order |  |  |  |  | 5.23 | see iir_coeff_b0_hi | *inferred*  |
| `iir_coeff_b0_low` | Low frequency | first_order |  |  |  |  | 5.23 | first-order LP from frequency | *inferred*  |
| `iir_coeff_a1_low` | Low frequency | first_order |  |  |  |  | 5.23 | see iir_coeff_b0_low | *inferred*  |
| `step` | SW slew | slew_step |  | 1 | 23 |  | 5.23 | slew_step |  |

### `LoudnessLH1940` — L&H Freq Loudness

toolbox: **hide:not-for-adau1701** · confidence: exact · path: Loudness.Full Freq.No Slew (Standard)

AD1940-only loudness (hardware-slew volume).

*No coefficients.*

### `Loudness1940` — LF Loudness

toolbox: **hide:not-for-adau1701** · confidence: exact · path: Loudness.Low Freq

AD1940-only loudness (hardware-slew volume via IHWVolsIC).

*No coefficients.*

### `LoudnessVol1940` — LF Loudness Control w/2 bypassed outputs

toolbox: **hide:not-for-adau1701** · confidence: exact · path: Loudness.Low Freq.Bypassed Outputs

AD1940-only loudness + volume (hardware-slew).

*No coefficients.*

### `TrackFiltAlg` — TrackFilt

toolbox: **show** · confidence: partial · path: Miscellaneous · host: `TrackingFilter`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `slope_1` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed limiter-curve constant (same values as limiterAlg). |
| `inter_1` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed limiter-curve constant (same values as limiterAlg). |
| `slope_2` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed limiter-curve constant (same values as limiterAlg). |
| `inter_2` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed limiter-curve constant (same values as limiterAlg). |
| `slope_3` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed limiter-curve constant (same values as limiterAlg). |
| `inter_3` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed limiter-curve constant (same values as limiterAlg). |
| `slope_4` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed limiter-curve constant (same values as limiterAlg). |
| `inter_4` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed limiter-curve constant (same values as limiterAlg). |
| `comp1` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed limiter-curve constant (same values as limiterAlg). |
| `comp2` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed limiter-curve constant (same values as limiterAlg). |
| `comp3` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed limiter-curve constant (same values as limiterAlg). |
| `mask` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 255 |  |
| `gainLin` | Gain | linear |  |  |  |  | 5.23 | from Gain/Peak/Q controls (PackMovingData) | *inferred*  |
| `A` | Peak | linear |  |  |  |  | 5.23 | from Gain/Peak/Q controls (PackMovingData) | *inferred*  |
| `Ainv` | Peak | linear |  |  |  |  | 5.23 | from Gain/Peak/Q controls (PackMovingData) | *inferred*  |
| `Qtwo` | Q | linear |  |  |  |  | 5.23 | from Gain/Peak/Q controls (PackMovingData) | *inferred*  |

### `PlugStringAlg` — Karplus-Strong

toolbox: **show** · confidence: inferred · path: String Sound Synthesis · host: `PlugString`

Karplus-Strong plucked string; SigmaStudio's write order is ambiguous.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `feedbackgain` | Feedback | percent | % |  | 100 | 99 | 5.23 | x / 100 | *inferred* Mapping not determined; x/100 at 99 % reproduces SigmaStudio's default param RAM (0.99). The old guess, x*3.5, made the loop gain > 1. |
| `FistOrderSingle101` | Tone | first_order |  |  |  |  | 5.23 | first-order a1 from tone | *inferred*  |
| `FistOrderSingle121` | Tone | first_order |  |  |  |  | 5.23 | first-order b0 from tone | *inferred*  |
| `pbuffer` | Frequency | integer | samples |  |  |  | 28.0 | string length from frequency | *inferred*  |

### `SurroundAlg1940` — Surround SW Gain

toolbox: **show** · confidence: inferred · path: Surround · host: `Surround` · repeat: sources

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `0` | Source gain | gain_db | dB |  |  |  | 5.23 | db_to_lin_noclamp | *inferred* One gain per virtual source position. |

### `PhatStereoAlg1940` — Phat Stereo

toolbox: **show** · confidence: exact · path: Surround & 3D Audio · host: `PhatStereo`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `spread_level` | Level | gain_db | dB |  |  | -70 | 5.23 | db_to_lin_noclamp |  |
| `alpha_spread` | Cutoff | frequency | Hz |  |  |  | 5.23 | one_pole_e27 |  |

### `SuperPhatAlg` — Super Bass

toolbox: **show** · confidence: partial · path: Surround & 3D Audio · host: `SuperPhatCell`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `B0lo` | Crossover | biquad |  |  |  |  | 5.23 | LP/HP biquads at the crossover frequency (10-word write [B0,B1,B2,-A1,-A2] lo then hi) | *inferred*  |
| `B1lo` | Crossover | biquad |  |  |  |  | 5.23 | LP/HP biquads at the crossover frequency (10-word write [B0,B1,B2,-A1,-A2] lo then hi) | *inferred*  |
| `B2lo` | Crossover | biquad |  |  |  |  | 5.23 | LP/HP biquads at the crossover frequency (10-word write [B0,B1,B2,-A1,-A2] lo then hi) | *inferred*  |
| `A1lo` | Crossover | biquad |  |  |  |  | 5.23 | LP/HP biquads at the crossover frequency (10-word write [B0,B1,B2,-A1,-A2] lo then hi) | *inferred*  |
| `A2lo` | Crossover | biquad |  |  |  |  | 5.23 | LP/HP biquads at the crossover frequency (10-word write [B0,B1,B2,-A1,-A2] lo then hi) | *inferred*  |
| `B0hi` | Crossover | biquad |  |  |  |  | 5.23 | LP/HP biquads at the crossover frequency (10-word write [B0,B1,B2,-A1,-A2] lo then hi) | *inferred*  |
| `B1hi` | Crossover | biquad |  |  |  |  | 5.23 | LP/HP biquads at the crossover frequency (10-word write [B0,B1,B2,-A1,-A2] lo then hi) | *inferred*  |
| `B2hi` | Crossover | biquad |  |  |  |  | 5.23 | LP/HP biquads at the crossover frequency (10-word write [B0,B1,B2,-A1,-A2] lo then hi) | *inferred*  |
| `A1hi` | Crossover | biquad |  |  |  |  | 5.23 | LP/HP biquads at the crossover frequency (10-word write [B0,B1,B2,-A1,-A2] lo then hi) | *inferred*  |
| `A2hi` | Crossover | biquad |  |  |  |  | 5.23 | LP/HP biquads at the crossover frequency (10-word write [B0,B1,B2,-A1,-A2] lo then hi) | *inferred*  |
| `gainHi` | Effect | linear |  |  |  |  | 5.23 | effect amount | *inferred*  |
| `gainLo` | Effect | linear |  |  |  |  | 5.23 | effect * 0.692307692308 |  |
| `gainInv` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 1/(gainHi*gainLo) |  |
| `comp_base` | *(internal)* | table |  |  |  |  | 5.23 | fixed 34-entry gain table (1.0 x28, then 0.917.. 0.251..) | table 34 words.  |
| `comp_basep1` | *(internal)* | table |  |  |  |  | 5.23 | see comp_base | table 33 words.  |
| `RMS` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 10^(10000/(10*fs)) - 1 |  |
| `decay` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 200/(96*fs) |  |
| `hold` | *(internal)* | internal-derived |  |  |  |  | 28.0 | fs * 0.5 |  |
| `spread1` | Spread frequency | frequency | Hz |  |  |  | 5.23 | one_pole_e27 | *inferred*  |
| `spread2` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 1 - 2.7^(-942/fs) |  |

### `HilbertAlg` — Hilbert

toolbox: **show** · confidence: exact · path: Transforms · host: `HilbertTransform`

No user parameters.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `ap1a_` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed all-pass coefficient (26-value array written from ap1a_). |
| `ap2a_` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed all-pass coefficient (26-value array written from ap1a_). |
| `ap3a_` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed all-pass coefficient (26-value array written from ap1a_). |
| `ap4a_` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed all-pass coefficient (26-value array written from ap1a_). |
| `ap5a_` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed all-pass coefficient (26-value array written from ap1a_). |
| `ap6a_` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed all-pass coefficient (26-value array written from ap1a_). |
| `ap7a_` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed all-pass coefficient (26-value array written from ap1a_). |
| `ap8a_a1_` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed all-pass coefficient (26-value array written from ap1a_). |
| `ap8a_a2_` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed all-pass coefficient (26-value array written from ap1a_). |
| `ap9a_a1_` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed all-pass coefficient (26-value array written from ap1a_). |
| `ap9a_a2_` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed all-pass coefficient (26-value array written from ap1a_). |
| `ap10a_a1_` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed all-pass coefficient (26-value array written from ap1a_). |
| `ap10a_a2_` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed all-pass coefficient (26-value array written from ap1a_). |
| `ap1b_` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed all-pass coefficient (26-value array written from ap1a_). |
| `ap2b_` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed all-pass coefficient (26-value array written from ap1a_). |
| `ap3b_` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed all-pass coefficient (26-value array written from ap1a_). |
| `ap4b_` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed all-pass coefficient (26-value array written from ap1a_). |
| `ap5b_` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed all-pass coefficient (26-value array written from ap1a_). |
| `ap6b_` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed all-pass coefficient (26-value array written from ap1a_). |
| `ap7b_` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed all-pass coefficient (26-value array written from ap1a_). |
| `ap8b_a1_` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed all-pass coefficient (26-value array written from ap1a_). |
| `ap8b_a2_` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed all-pass coefficient (26-value array written from ap1a_). |
| `ap9b_a1_` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed all-pass coefficient (26-value array written from ap1a_). |
| `ap9b_a2_` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed all-pass coefficient (26-value array written from ap1a_). |
| `ap10b_a1_` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed all-pass coefficient (26-value array written from ap1a_). |
| `ap10b_a2_` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed all-pass coefficient (26-value array written from ap1a_). |

## Filters & crossovers

### `CrossoverFilter2WayAlgDP` — 2-Way Crossover Filter - Double Precision

toolbox: **show** · confidence: exact · path: Crossover.Double Precision.2-Way · host: `CrossoverFilter`

See CrossoverFilter2WayAlgSP.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `LowInvert` | Low band invert | boolean |  | -1 | 1 | 1 | 5.23 | crossover_invert |  |

### `CrossoverFilter3WayAlgDP` — 3-Way Crossover Filter - Double Precision

toolbox: **show** · confidence: exact · path: Crossover.Double Precision.3-Way · host: `CrossoverFilter`

See CrossoverFilter2WayAlgSP.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `LowInvert` | Low band invert | boolean |  | -1 | 1 | 1 | 5.23 | crossover_invert |  |
| `HighInvert` | High band invert | boolean |  | -1 | 1 | 1 | 5.23 | crossover_invert |  |

### `CrossoverFilter2WayAlgSP` — 2-Way Crossover Filter - Single Precision

toolbox: **show** · confidence: exact · path: Crossover.Single Precision.2-Way · host: `CrossoverFilter`

Band biquads are generated from the crossover design (see docs/internals/CROSSOVER.md, filter::crossover_*); only the polarity words are catalog coeffs.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `LowInvert` | Low band invert | boolean |  | -1 | 1 | 1 | 5.23 | crossover_invert |  |

### `CrossoverFilter3WayAlgSP` — 3-Way Crossover Filter - Single Precision

toolbox: **show** · confidence: exact · path: Crossover.Single Precision.3-Way · host: `CrossoverFilter`

See CrossoverFilter2WayAlgSP.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `LowInvert` | Low band invert | boolean |  | -1 | 1 | 1 | 5.23 | crossover_invert |  |
| `HighInvert` | High band invert | boolean |  | -1 | 1 | 1 | 5.23 | crossover_invert |  |

### `FistOrderSingle` — 1st order filter

toolbox: **show** · confidence: exact · path: First Order · host: `GenFirstOrder`, `FistOrder` · repeat: channels

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `01` | Filter | first_order |  |  |  |  | 5.23 | first_order | b0; UI: Type (LP/HP/...), Frequency, Gain dB, Enable |
| `11` | Filter | first_order |  |  |  |  | 5.23 | first_order | b1 |
| `21` | Filter | first_order |  |  |  |  | 5.23 | first_order | a1 (pole p) |

### `ParamToneIndexwStepAlg1stOrder` — 1st Order Lookup/Slew/Table

toolbox: **show** · confidence: exact · path: First Order.Lookup.Double Precision · host: `ParamToneIndexwStep1stOrder`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `three` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 3.0 |  |
| `0b0` | Tone table | first_order_table |  |  |  |  | 5.23 | tone_index_first_order | Step 0 b0 |
| `0b1` | Tone table | first_order_table |  |  |  |  | 5.23 | tone_index_first_order | Step 0 b1 |
| `0a1` | Tone table | first_order_table |  |  |  |  | 5.23 | tone_index_first_order | Step 0 a1 |
| `1b0` | Tone table | first_order_table |  |  |  |  | 5.23 | tone_index_first_order | Step 1 b0 |
| `1b1` | Tone table | first_order_table |  |  |  |  | 5.23 | tone_index_first_order | Step 1 b1 |
| `1a1` | Tone table | first_order_table |  |  |  |  | 5.23 | tone_index_first_order | Step 1 a1 |
| `2b0` | Tone table | first_order_table |  |  |  |  | 5.23 | tone_index_first_order | Step 2 b0 |
| `2b1` | Tone table | first_order_table |  |  |  |  | 5.23 | tone_index_first_order | Step 2 b1 |
| `2a1` | Tone table | first_order_table |  |  |  |  | 5.23 | tone_index_first_order | Step 2 a1 |
| `3b0` | Tone table | first_order_table |  |  |  |  | 5.23 | tone_index_first_order | Step 3 b0 |
| `3b1` | Tone table | first_order_table |  |  |  |  | 5.23 | tone_index_first_order | Step 3 b1 |
| `3a1` | Tone table | first_order_table |  |  |  |  | 5.23 | tone_index_first_order | Step 3 a1 |
| `step` | Slew | slew_step |  |  |  |  | 5.23 | mux_slew_step |  |
| `stepcomplement` | *(internal)* | internal-derived |  |  |  |  | 5.23 | mux_slew_step |  |

### `DCBlockAlg` — DC Blocking

toolbox: **hide:obsolete** · confidence: exact · path: Miscellaneous · host: `DCBlock`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `pole` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 0.9999 | y = x[n] - x[n-1] + pole*y[n-1] |

### `DCBlockAlgDoublePrec` — DC Blocking

toolbox: **show** · confidence: exact · path: Miscellaneous · host: `DCBlock`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `pole` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 0.9999 |  |

### `Deemphasis` — Deemphasis

toolbox: **show** · confidence: exact · path: Miscellaneous · host: `DeEmphasisFilt`

Only the sample rate matters; no user parameter.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `01` | *(internal)* | internal-derived |  |  |  |  | 5.23 | deemphasis | b0 |
| `11` | *(internal)* | internal-derived |  |  |  |  | 5.23 | deemphasis | b1 |
| `21` | *(internal)* | internal-derived |  |  |  |  | 5.23 | deemphasis | a1 |

### `StateVarAlg` — Low Freq State Varible

toolbox: **show** · confidence: partial · path: Miscellaneous · host: `StateVarFilter`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `freq` | Frequency | frequency | Hz |  |  | 73 | 5.23 | statevar_freq |  |
| `oneoverq` | Q | q |  |  |  |  | 5.23 | one_over_q | *inferred* Q default not extracted (StateFilterCTRLwQ). |

### `StateVarQAlg` — state var filter

toolbox: **show** · confidence: exact · path: Miscellaneous · host: `StateVarQ`

Q comes from a control pin.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `freq` | Frequency | frequency | Hz |  |  | 73 | 5.23 | statevarq_freq |  |

### `StateVarQVarFAlg` — state var filter

toolbox: **show** · confidence: exact · path: Miscellaneous · host: `StateVarQVarF`

Frequency and Q from control pins; no parameters.

*No coefficients.*

### `EQ1940Single` — 1 Channel - Double Precision

toolbox: **show** · confidence: exact · path: Second Order.Double Precision.1 Ch · host: `Filter`, `Equalizer`, `MiniEqualizer`, `TextFilter`, `TextFilterSingleC`, `AllPass` · repeat: bands (biquads)

Per-band parametric/graphic EQ; one 5-coeff biquad per repeat unit (band), coeff names Text+"0B"+k, "1B"+k, "2B"+k, "1A"+k, "2A"+k. Hosts: Filter (single), Equalizer (EQPlus graph), MiniEqualizer, TextFilter(SingleC) (raw text entry), AllPass. Defaults (Filter host): Type 0 Peaking, f 1000 Hz, boost 0 dB (-10..+10), Q 1.41, gain 0 dB, enabled, not phase-shifted. Double-precision body ("S" suffix = single precision).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `0B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B0 |
| `1B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B1 |
| `2B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B2 |
| `1A1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | -A1 (negated transfer-function a1) |
| `2A1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | -A2 |

### `EQ1940Dual` — 2 Channel - Double Precision

toolbox: **show** · confidence: exact · path: Second Order.Double Precision.2 Ch · host: `Filter`, `Equalizer`, `MiniEqualizer`, `TextFilter`, `TextFilterSingleC`, `AllPass` · repeat: bands (biquads)

Per-band parametric/graphic EQ; one 5-coeff biquad per repeat unit (band), coeff names Text+"0B"+k, "1B"+k, "2B"+k, "1A"+k, "2A"+k. Hosts: Filter (single), Equalizer (EQPlus graph), MiniEqualizer, TextFilter(SingleC) (raw text entry), AllPass. Defaults (Filter host): Type 0 Peaking, f 1000 Hz, boost 0 dB (-10..+10), Q 1.41, gain 0 dB, enabled, not phase-shifted. Double-precision body ("S" suffix = single precision).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `0B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B0 |
| `1B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B1 |
| `2B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B2 |
| `1A1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | -A1 (negated transfer-function a1) |
| `2A1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | -A2 |

### `EQ1940Triple` — 3 Channel - Double Precision

toolbox: **show** · confidence: exact · path: Second Order.Double Precision.3 Ch · host: `Filter`, `Equalizer`, `MiniEqualizer`, `TextFilter`, `TextFilterSingleC`, `AllPass` · repeat: bands (biquads)

Per-band parametric/graphic EQ; one 5-coeff biquad per repeat unit (band), coeff names Text+"0B"+k, "1B"+k, "2B"+k, "1A"+k, "2A"+k. Hosts: Filter (single), Equalizer (EQPlus graph), MiniEqualizer, TextFilter(SingleC) (raw text entry), AllPass. Defaults (Filter host): Type 0 Peaking, f 1000 Hz, boost 0 dB (-10..+10), Q 1.41, gain 0 dB, enabled, not phase-shifted. Double-precision body ("S" suffix = single precision).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `0B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B0 |
| `1B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B1 |
| `2B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B2 |
| `1A1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | -A1 (negated transfer-function a1) |
| `2A1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | -A2 |

### `EQ1940Quad` — 4 Channel - Double Precision

toolbox: **show** · confidence: exact · path: Second Order.Double Precision.4 Ch · host: `Filter`, `Equalizer`, `MiniEqualizer`, `TextFilter`, `TextFilterSingleC`, `AllPass` · repeat: bands (biquads)

Per-band parametric/graphic EQ; one 5-coeff biquad per repeat unit (band), coeff names Text+"0B"+k, "1B"+k, "2B"+k, "1A"+k, "2A"+k. Hosts: Filter (single), Equalizer (EQPlus graph), MiniEqualizer, TextFilter(SingleC) (raw text entry), AllPass. Defaults (Filter host): Type 0 Peaking, f 1000 Hz, boost 0 dB (-10..+10), Q 1.41, gain 0 dB, enabled, not phase-shifted. Double-precision body ("S" suffix = single precision).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `0B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B0 |
| `1B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B1 |
| `2B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B2 |
| `1A1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | -A1 (negated transfer-function a1) |
| `2A1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | -A2 |

### `EQ1940Penta` — 5 Channel - Double Precision

toolbox: **show** · confidence: exact · path: Second Order.Double Precision.5 Ch · host: `Filter`, `Equalizer`, `MiniEqualizer`, `TextFilter`, `TextFilterSingleC`, `AllPass` · repeat: bands (biquads)

Per-band parametric/graphic EQ; one 5-coeff biquad per repeat unit (band), coeff names Text+"0B"+k, "1B"+k, "2B"+k, "1A"+k, "2A"+k. Hosts: Filter (single), Equalizer (EQPlus graph), MiniEqualizer, TextFilter(SingleC) (raw text entry), AllPass. Defaults (Filter host): Type 0 Peaking, f 1000 Hz, boost 0 dB (-10..+10), Q 1.41, gain 0 dB, enabled, not phase-shifted. Double-precision body ("S" suffix = single precision).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `0B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B0 |
| `1B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B1 |
| `2B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B2 |
| `1A1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | -A1 (negated transfer-function a1) |
| `2A1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | -A2 |

### `EQ1940Hexa` — 6 Channel - Double Precision

toolbox: **show** · confidence: exact · path: Second Order.Double Precision.6 Ch · host: `Filter`, `Equalizer`, `MiniEqualizer`, `TextFilter`, `TextFilterSingleC`, `AllPass` · repeat: bands (biquads)

Per-band parametric/graphic EQ; one 5-coeff biquad per repeat unit (band), coeff names Text+"0B"+k, "1B"+k, "2B"+k, "1A"+k, "2A"+k. Hosts: Filter (single), Equalizer (EQPlus graph), MiniEqualizer, TextFilter(SingleC) (raw text entry), AllPass. Defaults (Filter host): Type 0 Peaking, f 1000 Hz, boost 0 dB (-10..+10), Q 1.41, gain 0 dB, enabled, not phase-shifted. Double-precision body ("S" suffix = single precision).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `0B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B0 |
| `1B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B1 |
| `2B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B2 |
| `1A1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | -A1 (negated transfer-function a1) |
| `2A1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | -A2 |

### `ParamToneIndexAlgFix` — Parameter Tone with Index Lookup Tables Fix

toolbox: **show** · confidence: exact · path: Second Order.Lookup.Double Precision · host: `ParamToneIndex`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `five` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 5.0 | Constant. |
| `_0b0` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 0 b0 |
| `_0b1` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 0 b1 |
| `_0b2` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 0 b2 |
| `_0a1` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 0 a1 |
| `_0a2` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 0 a2 |
| `_1b0` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 1 b0 |
| `_1b1` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 1 b1 |
| `_1b2` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 1 b2 |
| `_1a1` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 1 a1 |
| `_1a2` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 1 a2 |
| `_2b0` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 2 b0 |
| `_2b1` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 2 b1 |
| `_2b2` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 2 b2 |
| `_2a1` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 2 a1 |
| `_2a2` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 2 a2 |
| `_3b0` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 3 b0 |
| `_3b1` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 3 b1 |
| `_3b2` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 3 b2 |
| `_3a1` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 3 a1 |
| `_3a2` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 3 a2 |

### `ParamToneIndexwStepAlgFix` — 2nd Order Lookup/Slew/Table

toolbox: **show** · confidence: exact · path: Second Order.Lookup.Double Precision · host: `ParamToneIndexwStep`, `ParamToneIndexwStepUIable`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `five` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 5.0 |  |
| `_0b0` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 0 b0 |
| `_0b1` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 0 b1 |
| `_0b2` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 0 b2 |
| `_0a1` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 0 a1 |
| `_0a2` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 0 a2 |
| `_1b0` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 1 b0 |
| `_1b1` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 1 b1 |
| `_1b2` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 1 b2 |
| `_1a1` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 1 a1 |
| `_1a2` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 1 a2 |
| `_2b0` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 2 b0 |
| `_2b1` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 2 b1 |
| `_2b2` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 2 b2 |
| `_2a1` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 2 a1 |
| `_2a2` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 2 a2 |
| `_3b0` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 3 b0 |
| `_3b1` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 3 b1 |
| `_3b2` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 3 b2 |
| `_3a1` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 3 a1 |
| `_3a2` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | Step 3 a2 |
| `step` | Slew | slew_step |  |  |  |  | 5.23 | mux_slew_step |  |
| `stepcomplement` | *(internal)* | internal-derived |  |  |  |  | 5.23 | mux_slew_step |  |

### `EQ1940SingleS` — 1 Channel - Single Precision

toolbox: **show** · confidence: exact · path: Second Order.Single Precision.1 Ch · host: `Filter`, `Equalizer`, `MiniEqualizer`, `TextFilter`, `TextFilterSingleC`, `AllPass` · repeat: bands (biquads)

Per-band parametric/graphic EQ; one 5-coeff biquad per repeat unit (band), coeff names Text+"0B"+k, "1B"+k, "2B"+k, "1A"+k, "2A"+k. Hosts: Filter (single), Equalizer (EQPlus graph), MiniEqualizer, TextFilter(SingleC) (raw text entry), AllPass. Defaults (Filter host): Type 0 Peaking, f 1000 Hz, boost 0 dB (-10..+10), Q 1.41, gain 0 dB, enabled, not phase-shifted.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `0B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B0 |
| `1B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B1 |
| `2B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B2 |
| `1A1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | -A1 (negated transfer-function a1) |
| `2A1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | -A2 |

### `EQ1940DualS` — 2 Channel - Single Precision

toolbox: **show** · confidence: exact · path: Second Order.Single Precision.2 Ch · host: `Filter`, `Equalizer`, `MiniEqualizer`, `TextFilter`, `TextFilterSingleC`, `AllPass` · repeat: bands (biquads)

Per-band parametric/graphic EQ; one 5-coeff biquad per repeat unit (band), coeff names Text+"0B"+k, "1B"+k, "2B"+k, "1A"+k, "2A"+k. Hosts: Filter (single), Equalizer (EQPlus graph), MiniEqualizer, TextFilter(SingleC) (raw text entry), AllPass. Defaults (Filter host): Type 0 Peaking, f 1000 Hz, boost 0 dB (-10..+10), Q 1.41, gain 0 dB, enabled, not phase-shifted.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `0B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B0 |
| `1B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B1 |
| `2B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B2 |
| `1A1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | -A1 (negated transfer-function a1) |
| `2A1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | -A2 |

### `EQ1940TripleS` — 3 Channel - Single Precision

toolbox: **show** · confidence: exact · path: Second Order.Single Precision.3 Ch · host: `Filter`, `Equalizer`, `MiniEqualizer`, `TextFilter`, `TextFilterSingleC`, `AllPass` · repeat: bands (biquads)

Per-band parametric/graphic EQ; one 5-coeff biquad per repeat unit (band), coeff names Text+"0B"+k, "1B"+k, "2B"+k, "1A"+k, "2A"+k. Hosts: Filter (single), Equalizer (EQPlus graph), MiniEqualizer, TextFilter(SingleC) (raw text entry), AllPass. Defaults (Filter host): Type 0 Peaking, f 1000 Hz, boost 0 dB (-10..+10), Q 1.41, gain 0 dB, enabled, not phase-shifted.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `0B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B0 |
| `1B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B1 |
| `2B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B2 |
| `1A1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | -A1 (negated transfer-function a1) |
| `2A1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | -A2 |

### `EQ1940QuadS` — 4 Channel - Single Precision

toolbox: **show** · confidence: exact · path: Second Order.Single Precision.4 Ch · host: `Filter`, `Equalizer`, `MiniEqualizer`, `TextFilter`, `TextFilterSingleC`, `AllPass` · repeat: bands (biquads)

Per-band parametric/graphic EQ; one 5-coeff biquad per repeat unit (band), coeff names Text+"0B"+k, "1B"+k, "2B"+k, "1A"+k, "2A"+k. Hosts: Filter (single), Equalizer (EQPlus graph), MiniEqualizer, TextFilter(SingleC) (raw text entry), AllPass. Defaults (Filter host): Type 0 Peaking, f 1000 Hz, boost 0 dB (-10..+10), Q 1.41, gain 0 dB, enabled, not phase-shifted.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `0B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B0 |
| `1B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B1 |
| `2B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B2 |
| `1A1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | -A1 (negated transfer-function a1) |
| `2A1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | -A2 |

### `EQ1940PentaS` — 5 Channel - Single Precision

toolbox: **show** · confidence: exact · path: Second Order.Single Precision.5 Ch · host: `Filter`, `Equalizer`, `MiniEqualizer`, `TextFilter`, `TextFilterSingleC`, `AllPass` · repeat: bands (biquads)

Per-band parametric/graphic EQ; one 5-coeff biquad per repeat unit (band), coeff names Text+"0B"+k, "1B"+k, "2B"+k, "1A"+k, "2A"+k. Hosts: Filter (single), Equalizer (EQPlus graph), MiniEqualizer, TextFilter(SingleC) (raw text entry), AllPass. Defaults (Filter host): Type 0 Peaking, f 1000 Hz, boost 0 dB (-10..+10), Q 1.41, gain 0 dB, enabled, not phase-shifted.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `0B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B0 |
| `1B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B1 |
| `2B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B2 |
| `1A1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | -A1 (negated transfer-function a1) |
| `2A1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | -A2 |

### `EQ1940HexaS` — 6 Channel - Single Precision

toolbox: **show** · confidence: exact · path: Second Order.Single Precision.6 Ch · host: `Filter`, `Equalizer`, `MiniEqualizer`, `TextFilter`, `TextFilterSingleC`, `AllPass` · repeat: bands (biquads)

Per-band parametric/graphic EQ; one 5-coeff biquad per repeat unit (band), coeff names Text+"0B"+k, "1B"+k, "2B"+k, "1A"+k, "2A"+k. Hosts: Filter (single), Equalizer (EQPlus graph), MiniEqualizer, TextFilter(SingleC) (raw text entry), AllPass. Defaults (Filter host): Type 0 Peaking, f 1000 Hz, boost 0 dB (-10..+10), Q 1.41, gain 0 dB, enabled, not phase-shifted.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `0B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B0 |
| `1B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B1 |
| `2B1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | B2 |
| `1A1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | -A1 (negated transfer-function a1) |
| `2A1` | Band filter | biquad |  |  |  |  | 5.23 | eq_biquad | -A2 |

### `ParamToneIndexAlg` — Parameter Tone with Index Lookup Tables

toolbox: **hide:no-sigmastudio-toolbox-entry** · confidence: exact · path: Uncategorized · host: `ParamToneIndex`

Each named coeff is followed by 3 reserved words (one per step; catalog +3) — the 4-step default. Obsolete: superseded by ParamToneIndexAlgFix.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `b0` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | table 4 words. Table of Steps biquads; defaults Steps 4, FrequencyLow 100 Hz, FrequencyHigh 300 Hz, Gain -5 dB, Q 0.7071, Boost -10..+10 dB, Ripple 0.5, Type 0, FilterType 0. |
| `b1` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | table 4 words. Table of Steps biquads; defaults Steps 4, FrequencyLow 100 Hz, FrequencyHigh 300 Hz, Gain -5 dB, Q 0.7071, Boost -10..+10 dB, Ripple 0.5, Type 0, FilterType 0. |
| `b2` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | table 4 words. Table of Steps biquads; defaults Steps 4, FrequencyLow 100 Hz, FrequencyHigh 300 Hz, Gain -5 dB, Q 0.7071, Boost -10..+10 dB, Ripple 0.5, Type 0, FilterType 0. |
| `a1` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | table 4 words. Table of Steps biquads; defaults Steps 4, FrequencyLow 100 Hz, FrequencyHigh 300 Hz, Gain -5 dB, Q 0.7071, Boost -10..+10 dB, Ripple 0.5, Type 0, FilterType 0. |
| `a2` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | table 4 words. Table of Steps biquads; defaults Steps 4, FrequencyLow 100 Hz, FrequencyHigh 300 Hz, Gain -5 dB, Q 0.7071, Boost -10..+10 dB, Ripple 0.5, Type 0, FilterType 0. |

### `ParamToneIndexwStepAlg` — 2nd Order Lookup/Slew/Table

toolbox: **hide:no-sigmastudio-toolbox-entry** · confidence: exact · path: Uncategorized · host: `ParamToneIndexwStep`, `ParamToneIndexwStepUIable`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `step` | Slew | slew_step |  |  |  |  | 5.23 | mux_slew_step | One array write: [2^-x, 2^(x-23)] followed by Steps x 5 biquad words. |
| `stepcomplement` | *(internal)* | internal-derived |  |  |  |  | 5.23 | mux_slew_step |  |
| `b0` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | table 4 words.  |
| `b1` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | table 4 words.  |
| `b2` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | table 4 words.  |
| `a1` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | table 4 words.  |
| `a2` | Tone table | biquad_table |  |  |  |  | 5.23 | tone_index_table | table 4 words.  |

## Gains, mutes & mixers

### `ExtSWGainDB` — Ext vol (SW slew)

toolbox: **show** · confidence: exact · path: Adjustable Gain.Ext Control.Clickless SW Slew · host: `SingleSWExtVol`

External-control slewed gain: the target gain comes from a signal pin; only the slew step is a parameter.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `step` | Step | slew_step |  | 1 | 23 | 12 | 5.23 | slew_step |  |

### `HWGain1940Alg` — Single Gain 194x (slew)

toolbox: **hide:not-for-adau1701** · confidence: exact · path: Adjustable Gain.Shared Slider.Clickless (RC Type) HW Slew · host: `SingleHWSlider`

AD1940 hardware-slew gain (IHWVolsIC); see Gain1940Alg. Slider -80..0 dB default -5 dB, slew type Exponential1, time constant 7.

*No coefficients.*

### `SWGain1940DBAlg` — Gain (RC Slew)

toolbox: **show** · confidence: exact · path: Adjustable Gain.Shared Slider.Clickless SW Slew (RC) · host: `SingleSWSlider`

Software-slewed (clickless) gain. Channels-growable.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `target` | Gain | gain_db | dB | -80 | 0 | 0 | 5.23 | db_to_lin | Ramp target. Slider bounds adjustable (-100..+100 dB hard limits). |
| `step` | Step | slew_step |  | 1 | 23 | 12 | 5.23 | slew_step | Integer slew-rate index; coeff = 2^-step. |

### `AdjGain1940Alg` — HW Gain 194x

toolbox: **hide:not-for-adau1701** · confidence: exact · path: Adjustable Gain.Single/Multiple Controls.Clickless (RC Type) HW Slew · host: `AdjustableVolume`

AD1940 hardware-slew gain with curve-type + time-constant combos (IHWVolsIC); see Gain1940Alg.

*No coefficients.*

### `Gain1940Alg` — Gain (slew)

toolbox: **hide:not-for-adau1701** · confidence: exact · path: Adjustable Gain.Single/Multiple Controls.Clickless (RC Type) HW Slew · host: `SingleSliderMed`, `MultiSliderMed`, `LinGain`

AD1940 hardware-slew gain: ReceiveData casts the DSP to IHWVolsIC (DSP1940 only; DSPSigma100 does not implement it) and writes a 5-byte slew-RAM target [slewtype, 5.23 value] named Text+(selectedvolume-1). Alg does not declare IDspSigma100, so SigmaStudio never offers it for the ADAU1701. Its template references coeff "-1_…".

*No coefficients.*

### `Gain1940AlgNS` — Gain (no slew)

toolbox: **show** · confidence: exact · path: Adjustable Gain.Single/Multiple Controls.No Slew (Standard) · host: `SingleSliderMed`, `MultiSliderMed`, `LinGain`

Channels-growable (one coeff per channel).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Gain | gain_db | dB | -80 | 0 | 0 | 5.23 | db_to_lin | Slider bounds are user-adjustable (Gain`min/`max/`res); SingleSliderMed also offers a "Linear" mode (value written via lin_clamped). LinGain host: linear box [-16,15.999999] default 1.0 or dB box [-138.473, 24.082]. |

### `XFadeAlg` — Externally Controlled XFade

toolbox: **show** · confidence: exact · path: Cross Fade.External Control · host: `Xfade`

Crossfade position comes from a control pin; only the ramp step is a parameter.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `step` | Step | slew_step |  | 1 | 23 | 12 | 5.23 | slew_step |  |

### `EQ1940Invert` — Invert

toolbox: **show** · confidence: exact · path: Logic.Invert · host: `Invert`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `gain` | Invert | boolean |  | -1 | 1 | 1 | 5.23 | invert | Coeff +1 = normal, -1 = inverted (checkbox). |

### `TwoChanXMixer1940Alg` — 2 Channel X Mixer

toolbox: **show** · confidence: exact · path: Mixers.2 Ch · host: `TwoChannelXMixer` · repeat: channels

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `00` | Gain 1 | gain_db | dB | -30 | 6 | -30 | 5.23 | db_to_lin_noclamp | Coeff name Text+0+rep. Control default is -30 dB (host does not override). |
| `10` | Gain 2 | gain_db | dB | -30 | 6 | -30 | 5.23 | db_to_lin_noclamp | Coeff name Text+1+rep. |

### `MultCtrlMixerSlewAlg` — Multiple Ctrl Mixer SW SLEW

toolbox: **show** · confidence: exact · path: Mixers.Multiple Control.Clickless SW Slew · host: `MultipleCtrlMixer` · repeat: inputs

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `_2` | Gain | gain_db | dB | -30 | 6 | 0 | 5.23 | db_to_lin_noclamp | Same naming as MultCtrlMixer1940Alg. |

### `MultCtrlMixer1940Alg` — Multiple Ctrl Mixer

toolbox: **show** · confidence: exact · path: Mixers.Multiple Control.No Slew (Standard) · host: `MultipleCtrlMixer` · repeat: inputs, one gain per input

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `_2` | Gain | gain_db | dB | -30 | 6 | 0 | 5.23 | db_to_lin_noclamp | One knob per input k; coeff name Text+"_"+(k+2), so the base input is "_2". |

### `NxNMixer1940Alg` — NxM Ctrl Mixer

toolbox: **show** · confidence: exact · path: Mixers.NxM Control.No Slew (Standard) · host: `NxMMixer`, `LinearNxMMixer` · repeat: N × M crosspoints, written all at once

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `_00_00` | Gain | gain_db | dB | -30 | 6 | 0 | 5.23 | db_to_lin_noclamp | Crosspoint gain; coeff name Text+"_"+i:D2+"_"+j:D2 (row = output i, col = input j). NxMMixer host: dB grid -30..+6 default 0 dB. LinearNxMMixer host: linear grid [-16, 15.999] default 1.0. |

### `NxNMixerCtrls1940Alg` — NxM Ctrl Mixer

toolbox: **hide:obsolete** · confidence: exact · path: Mixers.NxM Control.No Slew (Standard) · host: `MultipleCtrlMixer` · repeat: N inputs × M outputs (MultiRepeaterAlgorithm)

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `_0_0` | Gain | gain_db | dB | -30 | 6 | 0 | 5.23 | db_to_lin_noclamp | Gain from input i to output j; coeff name Text+"_"+i+"_"+j. |

### `SingleCtrlMixerSLEW` — Signal Mix SW Slew

toolbox: **show** · confidence: exact · path: Mixers.Single Control.Clickless SW Slew · host: `SingleCntrlMixerNEWCell` · repeat: inputs

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Gain | gain_db | dB | -30 | 6 | 0 | 5.23 | db_to_lin_noclamp |  |

### `SingleCtrlMixer1940` — Signal MixerC

toolbox: **show** · confidence: exact · path: Mixers.Single Control.No Slew (Standard) · host: `SingleCntrlMixerCell`, `AdderCell`, `MergingCell` · repeat: inputs

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Gain | gain_db | dB | -30 | 6 | 0 | 5.23 | db_to_lin_noclamp | SingleCntrlMixerCell host: knob. AdderCell host: fixed 1.0 (no control). MergingCell host: fixed 1/N (merge_avg). |

### `SingleCtrlMixerNEW1940` — Signal Mix

toolbox: **show** · confidence: exact · path: Mixers.Single Control.No Slew (Standard) · host: `SingleCntrlMixerNEWCell` · repeat: inputs

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Gain | gain_db | dB | -30 | 6 | 0 | 5.23 | db_to_lin_noclamp | Single knob applied to every input (one shared coeff). |

### `StereoMixerAlgSlew` — Stereo Mixer SW Slew

toolbox: **show** · confidence: exact · path: Mixers.Stereo Mixer.Clickless SW Slew · host: `StereoMixerCell` · repeat: inputs (stereo pairs)

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `2` | Gain | gain_db | dB | -30 | 6 | 0 | 5.23 | db_to_lin_noclamp | Same naming as StereoMixerAlg. |

### `StereoMixerAlg` — Stereo Mixer

toolbox: **show** · confidence: exact · path: Mixers.Stereo Mixer.No Slew (Standard) · host: `StereoMixerCell` · repeat: inputs (stereo pairs), one gain per pair

Both channels of a pair share one coeff.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `2` | Gain | gain_db | dB | -30 | 6 | 0 | 5.23 | db_to_lin_noclamp | One knob per stereo input pair. Coeff naming is Text+(2*k+2) for pair k (pins are [outL,outR,inL0,inR0,inL1,...]), so the base pair is "2". |

### `MuteSWSlewAlg` — SW (RCtype Slew)

toolbox: **show** · confidence: exact · path: Mute.Clickless SW Slew · host: `MuteCell`

Clickless mute (software slew).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `mute` | Mute | boolean |  | 0 | 1 | 1 | 5.23 | mute |  |
| `step` | *(internal)* | internal-derived |  |  |  |  | 5.23 | mute_slew_step | Recomputed on every mute write. |

### `MuteNoSlewAlg` — No Slew (Standard)

toolbox: **show** · confidence: exact · path: Mute.No Slew (Standard) · host: `MuteCell`

Channels-growable (one mute coeff per channel, all driven by one checkbox).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `mute` | Mute | boolean |  | 0 | 1 | 1 | 5.23 | mute | Coeff 1 = pass (unchecked), 0 = muted. |

## Limiter, envelopes & level detectors

### `DynamicsMixer1940Alg` — Dynamic Mixer (dual)

toolbox: **show** · confidence: exact · path: Dynamic Mixers.Dual Graph · host: `DynamicsMixerGraph`, `DynamicsMixerGraph_UIable`

Two-input dynamics mixer: two gain-vs-level curves crossfaded by RMS level.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `ONE` | Curve 1 | curve_table | dB |  |  |  | 5.23 | dynmix_curve | table 33 words.  |
| `ONE_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | dynmix_curve | table 32 words.  |
| `TWO` | Curve 2 | curve_table | dB |  |  |  | 5.23 | dynmix_curve | table 33 words.  |
| `TWO_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | dynmix_curve | table 32 words.  |
| `RMS` | Time Constant | rate_dbps | dB/s | 1 | 10000 |  | 5.23 | rms_tc |  |
| `step` | Step | slew_step |  | 1 | 23 |  | 5.23 | slew_step |  |

### `DynamicsMixer1940AlgSingle` — Dynamic Mixer (single)

toolbox: **show** · confidence: exact · path: Dynamic Mixers.Single Graph · host: `DynamicsMixerGraphSingle`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `ONE` | Curve | curve_table | dB |  |  |  | 5.23 | dynmix_curve | table 33 words.  |
| `ONE_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | dynmix_curve | table 32 words.  |
| `RMS` | Time Constant | rate_dbps | dB/s | 1 | 10000 |  | 5.23 | rms_tc |  |
| `step` | Step | slew_step |  | 1 | 23 |  | 5.23 | slew_step |  |

### `MonoEnvelopeDetectAlg` — Mono RMS Envelope

toolbox: **show** · confidence: exact · path: Envelope · host: `Envelope`

Host defaults: TC 120 dB/s, decay 10 dB/s, hold 0 ms.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `MonoRunAvgDetectAlg` — Average Envelope

toolbox: **show** · confidence: partial · path: Envelope · host: `RMSAvgEnv`

Same formulas as MonoEnvelopeDetectAlg (ported); host defaults inferred.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `MultiEnvelopeDetectAlg` — Multi Channel RMS Envelope

toolbox: **show** · confidence: partial · path: Envelope.Multi Channel · host: `Envelope_MultiChan` · repeat: channels (per-channel TC/hold/decay)

Writes to coeff[counter] at runtime (MAC destination in coeff space) — engine assembler gap.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `RMS` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 120 | 5.23 | rms_tc |  |
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |
| `counter` | *(internal)* | internal-derived |  |  |  |  | 28.0 |  | *inferred* Runtime state; not written by the UI. |
| `looping` | *(internal)* | internal-derived |  |  |  |  | 28.0 | N  (channel count) | Number of channels. |
| `in0` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | *inferred* Runtime state. |
| `temp_out0` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | *inferred* Runtime state. |

### `MonoEnvelopePeakAlg` — Mono Envelope Peak

toolbox: **show** · confidence: exact · path: Envelope.Peak · host: `EnvelopePeak`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |

### `MonoEnvelopePeakExtDecayAlg` — Envelope Peak External Decay

toolbox: **show** · confidence: exact · path: Envelope.Peak · host: `EnvelopePeakExtDecay`

Decay comes from a control pin.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |

### `MonoEnvelopeAccuratePeakAlg` — Mono Envelope Peak (Accurate)

toolbox: **show** · confidence: exact · path: Envelope.Peak Accurate · host: `EnvelopePeak`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 | 10 | 5.23 | decay_rate |  |
| `f1_b0` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 0.775 | Fixed all-pass/interpolation constant. |
| `f1_b1` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 1.0 | Fixed all-pass/interpolation constant. |
| `f1_a1` | *(internal)* | internal-derived |  |  |  |  | 5.23 | -0.775 | Fixed all-pass/interpolation constant. |
| `f2_b0` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 0.577 | Fixed all-pass/interpolation constant. |
| `f2_b1` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 1.0 | Fixed all-pass/interpolation constant. |
| `f2_a1` | *(internal)* | internal-derived |  |  |  |  | 5.23 | -0.577 | Fixed all-pass/interpolation constant. |
| `f3_b0` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 0.378 | Fixed all-pass/interpolation constant. |
| `f3_b1` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 1.0 | Fixed all-pass/interpolation constant. |
| `f3_a1` | *(internal)* | internal-derived |  |  |  |  | 5.23 | -0.378 | Fixed all-pass/interpolation constant. |

### `MonoEnvelopeAccuratePeakExtDecayAlg` — Envelope Peak External Decay (Accurate)

toolbox: **show** · confidence: exact · path: Envelope.Peak Accurate · host: `EnvelopePeakExtDecay`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `hold` | Hold | time_ms | ms | 0 | 2000 | 0 | 28.0 | hold_samples |  |
| `f1_b0` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 0.775 | Fixed constant. |
| `f1_b1` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 1.0 | Fixed constant. |
| `f1_a1` | *(internal)* | internal-derived |  |  |  |  | 5.23 | -0.775 | Fixed constant. |
| `f2_b0` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 0.577 | Fixed constant. |
| `f2_b1` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 1.0 | Fixed constant. |
| `f2_a1` | *(internal)* | internal-derived |  |  |  |  | 5.23 | -0.577 | Fixed constant. |
| `f3_b0` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 0.378 | Fixed constant. |
| `f3_b1` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 1.0 | Fixed constant. |
| `f3_a1` | *(internal)* | internal-derived |  |  |  |  | 5.23 | -0.378 | Fixed constant. |

### `SevenBandLevelDet` — Fixed Seven Bands

toolbox: **show** · confidence: exact · path: Level Detectors.Multiple Bands · host: `SevenBandDetector`

7-band spectrum meter; all coefficients are hardcoded constants.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `TCONST` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 10^(100/(10*fs)) - 1 |  |
| `decay` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 500 / (96*fs) |  |
| `F0_b0` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F0_b1` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F0_b2` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F0_a1` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F0_a2` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F1_b0` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F1_b1` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F1_b2` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F1_a1` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F1_a2` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F2_b0` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F2_b1` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F2_b2` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F2_a1` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F2_a2` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F3_b0` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F3_b1` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F3_b2` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F3_a1` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F3_a2` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F4_b0` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F4_b1` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F4_b2` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F4_a1` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F4_a2` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F5_b0` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F5_b1` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F5_b2` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F5_a1` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F5_a2` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F6_b0` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F6_b1` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F6_b2` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F6_a1` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |
| `F6_a2` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed analysis-filter constant (hardcoded table in SendInitData). |

### `LevelDetGrow` — Pass thru

toolbox: **show** · confidence: partial · path: Level Detectors.Multiple Bands.Pass Thru · host: `SevenBandDetectorG` · repeat: bands (5 filter coeffs per band)

Formulas ported from SigmaStudio; TC/decay defaults come from LevelDetectorDesignWnd (not determined).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `TCONST` | Time Constant | rate_dbps | dB/s | 1 | 10000 |  | 5.23 | rms_tc |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 |  | 5.23 | decay_rate |  |
| `F0_b0` | Band filter | biquad |  |  |  |  | 5.23 | band_biquad | Per band (repeat): type LP/HP/BP, frequency, Q or bandwidth, set in the design window. |
| `F0_b1` | Band filter | biquad |  |  |  |  | 5.23 | band_biquad | Per band (repeat): type LP/HP/BP, frequency, Q or bandwidth, set in the design window. |
| `F0_b2` | Band filter | biquad |  |  |  |  | 5.23 | band_biquad | Per band (repeat): type LP/HP/BP, frequency, Q or bandwidth, set in the design window. |
| `F0_a1` | Band filter | biquad |  |  |  |  | 5.23 | band_biquad | Per band (repeat): type LP/HP/BP, frequency, Q or bandwidth, set in the design window. |
| `F0_a2` | Band filter | biquad |  |  |  |  | 5.23 | band_biquad | Per band (repeat): type LP/HP/BP, frequency, Q or bandwidth, set in the design window. |

### `LevelDetGrowPinOutSimpDouble` — Pass thru / minimal reading. Double precision

toolbox: **show** · confidence: partial · path: Level Detectors.Multiple Bands.Pass Thru.Double Precision · host: `SevenBandDetectorG` · repeat: bands (5 filter coeffs per band)

Formulas ported from SigmaStudio; TC/decay defaults come from LevelDetectorDesignWnd (not determined).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `TCONST` | Time Constant | rate_dbps | dB/s | 1 | 10000 |  | 5.23 | rms_tc |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 |  | 5.23 | decay_rate |  |
| `mask0` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 255/256 |  |
| `F0_b0` | Band filter | biquad |  |  |  |  | 5.23 | band_biquad | Per band (repeat): type LP/HP/BP, frequency, Q or bandwidth, set in the design window. |
| `F0_b1` | Band filter | biquad |  |  |  |  | 5.23 | band_biquad | Per band (repeat): type LP/HP/BP, frequency, Q or bandwidth, set in the design window. |
| `F0_b2` | Band filter | biquad |  |  |  |  | 5.23 | band_biquad | Per band (repeat): type LP/HP/BP, frequency, Q or bandwidth, set in the design window. |
| `F0_a1` | Band filter | biquad |  |  |  |  | 5.23 | band_biquad | Per band (repeat): type LP/HP/BP, frequency, Q or bandwidth, set in the design window. |
| `F0_a2` | Band filter | biquad |  |  |  |  | 5.23 | band_biquad | Per band (repeat): type LP/HP/BP, frequency, Q or bandwidth, set in the design window. |

### `LevelDetGrowPinOutSimp` — Pass thru / minimal reading. Single precision

toolbox: **show** · confidence: partial · path: Level Detectors.Multiple Bands.Pass Thru.Single Precision · host: `SevenBandDetectorG` · repeat: bands (5 filter coeffs per band)

Formulas ported from SigmaStudio; TC/decay defaults come from LevelDetectorDesignWnd (not determined).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `TCONST` | Time Constant | rate_dbps | dB/s | 1 | 10000 |  | 5.23 | rms_tc |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 |  | 5.23 | decay_rate |  |
| `mask0` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 255/256 |  |
| `F0_b0` | Band filter | biquad |  |  |  |  | 5.23 | band_biquad | Per band (repeat): type LP/HP/BP, frequency, Q or bandwidth, set in the design window. |
| `F0_b1` | Band filter | biquad |  |  |  |  | 5.23 | band_biquad | Per band (repeat): type LP/HP/BP, frequency, Q or bandwidth, set in the design window. |
| `F0_b2` | Band filter | biquad |  |  |  |  | 5.23 | band_biquad | Per band (repeat): type LP/HP/BP, frequency, Q or bandwidth, set in the design window. |
| `F0_a1` | Band filter | biquad |  |  |  |  | 5.23 | band_biquad | Per band (repeat): type LP/HP/BP, frequency, Q or bandwidth, set in the design window. |
| `F0_a2` | Band filter | biquad |  |  |  |  | 5.23 | band_biquad | Per band (repeat): type LP/HP/BP, frequency, Q or bandwidth, set in the design window. |

### `LevelDetGrowPinOut` — RTA to output

toolbox: **show** · confidence: partial · path: Level Detectors.Multiple Bands.RTA to Output · host: `SevenBandDetectorG` · repeat: bands (5 filter coeffs per band)

Formulas ported from SigmaStudio; TC/decay defaults come from LevelDetectorDesignWnd (not determined).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `TCONST` | Time Constant | rate_dbps | dB/s | 1 | 10000 |  | 5.23 | rms_tc |  |
| `decay` | Decay | rate_dbps | dB/s | 1 | 10000 |  | 5.23 | decay_rate |  |
| `F0_b0` | Band filter | biquad |  |  |  |  | 5.23 | band_biquad | Per band (repeat): type LP/HP/BP, frequency, Q or bandwidth, set in the design window. |
| `F0_b1` | Band filter | biquad |  |  |  |  | 5.23 | band_biquad | Per band (repeat): type LP/HP/BP, frequency, Q or bandwidth, set in the design window. |
| `F0_b2` | Band filter | biquad |  |  |  |  | 5.23 | band_biquad | Per band (repeat): type LP/HP/BP, frequency, Q or bandwidth, set in the design window. |
| `F0_a1` | Band filter | biquad |  |  |  |  | 5.23 | band_biquad | Per band (repeat): type LP/HP/BP, frequency, Q or bandwidth, set in the design window. |
| `F0_a2` | Band filter | biquad |  |  |  |  | 5.23 | band_biquad | Per band (repeat): type LP/HP/BP, frequency, Q or bandwidth, set in the design window. |

### `SingleBandLevelDet` — Single Band

toolbox: **show** · confidence: exact · path: Level Detectors.Single Band · host: `SingleBandDetector`

Display-only level meter; no user parameters.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `TCONST` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 10^(500/(10*fs)) - 1 | Fixed (500 dB/s). |
| `hold` | *(internal)* | internal-derived |  |  |  |  | 28.0 | int(fs * 0.01) | Fixed 10 ms. |
| `decay` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 1000 / (96*fs) | Fixed 1000 dB/s. |

### `SingleBandLevelDetwOutDisplay2ndGen` — Single Band w Output Display 2ndGen

toolbox: **show** · confidence: exact · path: Level Detectors.Single Band · host: `SingleBandDetector_Enhanced`

Level meter with output pin; display range settings are UI-only.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `TCONST` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 10^(500/(10*fs)) - 1 |  |
| `hold` | *(internal)* | internal-derived |  |  |  |  | 28.0 | int(fs * 0.01) |  |
| `decay` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 1000 / (96*fs) |  |

### `limiterAlg` — Limiter with Indicator

toolbox: **show** · confidence: exact · path: RMS · host: `limiter`

The editor's LimiterDesign uses ms + a fractional decay with an approximate calibration; SigmaStudio's real controls are dB/s (RMS TC) and an integer decay exponent.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `slope_1` | *(internal)* | internal-derived |  |  |  |  | 5.23 | -0.01428571428571 | Fixed limiter-curve constant. |
| `inter_1` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 0.27142857142857 | Fixed limiter-curve constant. |
| `slope_2` | *(internal)* | internal-derived |  |  |  |  | 5.23 | -0.16666666666667 | Fixed limiter-curve constant. |
| `inter_2` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 0.8333333333333 | Fixed limiter-curve constant. |
| `slope_3` | *(internal)* | internal-derived |  |  |  |  | 5.23 | -0.79365079365079 | Fixed limiter-curve constant. |
| `inter_3` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 1.98412698412698 | Fixed limiter-curve constant. |
| `slope_4` | *(internal)* | internal-derived |  |  |  |  | 5.23 | -15.527950310559 | Fixed limiter-curve constant. |
| `inter_4` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 7.91925465838509 | Fixed limiter-curve constant. |
| `comp1` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 3.0 | Fixed limiter-curve constant. |
| `comp2` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 2.0 | Fixed limiter-curve constant. |
| `comp3` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 0.4 | Fixed limiter-curve constant. |
| `threshold` | Threshold | gain_db | dB | -100 | 24 | 0 | 5.23 | limiter_thresh |  |
| `RMS_MONO_TCONST` | RMS TC | rate_dbps | dB/s | 1 | 10000 | 50 | 5.23 | rms_tc |  |
| `decay` | Decay | integer |  | 5 | 23 | 12 | 5.23 | limiter_decay | Labelled "Decay (db/s)" in SigmaStudio but it is an integer exponent. |
| `decaycomplement` | *(internal)* | internal-derived |  |  |  |  | 5.23 | limiter_decay_c |  |

### `SignalDetectAlg` — Signal Detection Algorihm

toolbox: **show** · confidence: exact · path: Signal Detect · host: `SignalDetectCell`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `time_constant` | Duration | time_ms | ms | 0 |  | 120 | 5.23 | signal_detect_tc |  |
| `counterdown` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 0.0001 |  |
| `threshold` | Threshold | gain_db | dB |  |  | -60 | 5.23 | db_to_lin_noclamp |  |

## Logic, math, clippers & counters

### `AbsAlg` — Absolute Value

toolbox: **show** · confidence: exact · path: Arithmetic Operations

No coefficients.

*No coefficients.*

### `AdderAlg` — Signal Mix

toolbox: **show** · confidence: exact · path: Arithmetic Operations

No coefficients. Inputs-growable.

*No coefficients.*

### `DivisionAlgDB` — Div_dbreg

toolbox: **show** · confidence: exact · path: Arithmetic Operations · host: `Division`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | *(internal)* | table |  |  |  |  | 5.23 | division_table | table 33 words.  |
| `_p1` | *(internal)* | table |  |  |  |  | 5.23 | division_table | table 32 words.  |

### `MultAlg` — Multiplication

toolbox: **show** · confidence: exact · path: Arithmetic Operations

No coefficients.

*No coefficients.*

### `SubAlg` — Subtract

toolbox: **show** · confidence: exact · path: Arithmetic Operations

No coefficients. Inputs-growable.

*No coefficients.*

### `SquareRootAlg` — SquareRoot

toolbox: **show** · confidence: exact · path: Arithmetic Operations.Square Root

No coefficients.

*No coefficients.*

### `SquareRootApproximationAlg` — SquareRoot Approximation

toolbox: **show** · confidence: partial · path: Arithmetic Operations.Square Root.Approximation · host: `SquareRootApprox`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `gainCtrl` | Gain | linear | × |  |  |  | 5.23 | x | *inferred*  |

### `SquareRootHighPrecision` — SquareRoot HighPrecision

toolbox: **show** · confidence: exact · path: Arithmetic Operations.Square Root.Ultra Precision

No coefficients.

*No coefficients.*

### `DataClipAlg` — Data-Controlled Hard Clip

toolbox: **show** · confidence: exact · path: Clippers.Hard Clip

No coefficients.

*No coefficients.*

### `HardClipAlg` — Hard Clip

toolbox: **hide:obsolete** · confidence: exact · path: Clippers.Hard Clip · host: `HClipper`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `up` | Clip level | linear | FS | -16 | 16 | 1 | MSB.LSB (user format) | clip_level | Upper clip threshold in the 5.23 signal format; 1.0 = digital full scale (0 dBFS). ClipperCtrl defaults: Hi 1, Low -1 (boxes accept -16 and up). |

### `HardClipNewAlg` — Hard Clip

toolbox: **show** · confidence: exact · path: Clippers.Hard Clip · host: `HClipper`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `up` | Clip level | level_db | dB | -60 | 24 | 0 | 5.23 | db_to_lin | Clip threshold in dBFS (0 dB = digital full scale); stored as the linear 5.23 level 10^(dB/20). SigmaStudio shows the linear value (ClipperCtrl Hi box, default 1). |

### `SoftClipAlgG2` — Soft Clip

toolbox: **show** · confidence: exact · path: Clippers.Soft Clip · host: `SoftClipCell`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `alpha` | Alpha | linear |  | 0.1 | 10 | 1 | 5.23 | x |  |
| `alpham1` | *(internal)* | internal-derived |  |  |  |  | 5.23 | softclip_alpha_inv |  |
| `onethird` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 1/3 |  |
| `twothird` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 2/3 |  |

### `SoftClipTanAlg` — AdvClip

toolbox: **hide:obsolete** · confidence: exact · path: Clippers.Soft Clip · host: `SoftClipTanCell`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `tau` | Knee | linear |  | 0.1 | 0.9 | 0.5 | 5.23 | x |  |
| `tauinv` | *(internal)* | internal-derived |  |  |  |  | 5.23 | softclip_tan_inv |  |
| `onemtau` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 1 - tau |  |
| `taylor1` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 1/3 | 4-word array write [1/3, 2/15, 17/315, 0.021869488536155203]. |
| `taylor2` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 2/15 |  |
| `taylor3` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 17/315 |  |
| `taylor4` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 0.021869488536155203 |  |

### `SoftClipTanAlgFullRange` — AdvClipFull

toolbox: **hide:obsolete** · confidence: exact · path: Clippers.Soft Clip.Extended Range · host: `SoftClipTanCell`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `mask` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 511 |  |
| `tau` | Knee | linear |  | 0.1 | 0.9 | 0.5 | 5.23 | x |  |
| `scale` | *(internal)* | internal-derived |  |  |  |  | 5.23 | softclip_tan_scale |  |
| `onemtau` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 1 - tau |  |
| `tabpts` | *(internal)* | table |  |  |  |  | 5.23 | tanh_table | table 512 words.  |
| `tabptsp1` | *(internal)* | table |  |  |  |  | 5.23 | tanh_table | table 511 words.  |

### `CountAlg` — Counter

toolbox: **show** · confidence: exact · path: Counters · host: `CounterCell`, `CounterCell_UI`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `step` | Step | integer | counts |  |  |  | 5.23 | counter_block |  |
| `running` | On | boolean |  | 0 | 1 |  | 5.23 | counter_block |  |
| `initialval` | Initial value | integer | counts |  |  |  | 5.23 | counter_block |  |
| `reset` | *(internal)* | internal-derived |  |  |  |  | 5.23 | counter_block | Pulsed 1 then 0 on each write / Reset button. |
| `maxval` | Max | integer | counts |  |  |  | 5.23 | counter_block |  |

### `PulseCount` — Pulse Count

toolbox: **show** · confidence: exact · path: Counters

No coefficients.

*No coefficients.*

### `ReadBackAlg` — Data Capture Register Readback

toolbox: **show** · confidence: exact · path: DSP Functions

No coefficients. Readback tap; host UI (bit format MSB/LSB, hex/dec, continuous read) is display-only.

*No coefficients.*

### `ValueHAlg` — Value Hold

toolbox: **hide:obsolete** · confidence: exact · path: DSP Functions

No coefficients.

*No coefficients.*

### `ValueHAlgGrowable` — Value Hold 

toolbox: **show** · confidence: exact · path: DSP Functions

No coefficients. Channels-growable.

*No coefficients.*

### `Dynamic_Proc_Interpolator_Alg` — Mono RMS (No Post Gain)

toolbox: **hide:obsolete** · confidence: exact · path: Interpolator · host: `Dynamic_Proc_Interpolator_CELL`, `Dynamic_Proc_Interpolator_FB_CELL`

Curve-only interpolator (host also computes 6 extrapolation points that are not written).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup | table 34 words.  |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup | table 33 words.  |

### `Dynamic_Proc_Interpolator_wFbckGUI_Alg` — Mono RMS with Feedback (No Post Gain)

toolbox: **hide:obsolete** · confidence: exact · path: Interpolator · host: `Dynamic_Proc_Interpolator_wFeedback_CELL`

Obsolete. Writes into coefficient memory at runtime — engine assembler gap.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | Curve | curve_table | dB |  |  |  | 5.23 | comp_table_dup | table 34 words.  |
| `_p1` | *(internal)* | curve_table |  |  |  |  | 5.23 | comp_table_dup | table 33 words.  |
| `X` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Runtime readback/feedback state (written by the DSP: coeff[X] = accum0). |
| `X_lo` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Runtime state. |
| `Y` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Runtime state. |

### `SingleBand_noRMS_2ndGen` — Single Band w Output Display 2ndGen Low MIPS

toolbox: **show** · confidence: exact · path: Level Detectors.Single Band.Low Data Instructions

No coefficients. Level display only.

*No coefficients.*

### `ClipAlg` — Clipper

toolbox: **hide:obsolete** · confidence: exact · path: Logic · host: `Clipper`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `up` | Clip level | linear | FS | -16 | 16 | 1 | MSB.LSB (user format) | clip_level | Upper clip threshold in the 5.23 signal format; 1.0 = digital full scale (0 dBFS). ClipperCtrl defaults: Hi 1, Low -1 (boxes accept -16 and up). |

### `CondAlg` — Condition

toolbox: **show** · confidence: exact · path: Logic

No coefficients. STRUCTURAL option: condition type (ConditionalCtrl.OperationType → alg.State).

*No coefficients.*

### `CondAlg2` — Condition

toolbox: **show** · confidence: exact · path: Logic

No coefficients. STRUCTURAL option: condition type (ConditionalCtrl2.OperationType → alg.State).

*No coefficients.*

### `LogicAlg` — LOGIC

toolbox: **hide:obsolete** · confidence: exact · path: Logic

No coefficients. STRUCTURAL option: logic operation (LogicCtrl.OperationType → alg.state) selects the generated code.

*No coefficients.*

### `LogicAlgst` — LOGICst

toolbox: **show** · confidence: exact · path: Logic

No coefficients. STRUCTURAL option: logic operation (LogicCtrl.OperationType → alg.state).

*No coefficients.*

### `TolAlg` — Tolerance

toolbox: **show** · confidence: exact · path: Logic · host: `Tol` · repeat: ranges

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `0lower` | Lower | integer |  |  |  |  | 28.0 | x | 2-word write [lower, higher]. |
| `0higher` | Higher | integer |  |  |  |  | 28.0 | x |  |

### `ValueCrossAlg` — ValXDetect

toolbox: **show** · confidence: exact · path: Logic · host: `ValueCrossCell`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `Cross` | Threshold | linear | FS | -15 | 15 | 0 | 5.23 | x | 1.0 = digital full scale (0 dBFS). |

### `BufferAlg` — LBuffer

toolbox: **show** · confidence: exact · path: Logic.Invert

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `output1` | Bit | index |  | 0 | 27 |  | 28.0 | bit_mask | Bit index chosen from a drop-down. |

### `ZeroCompareAlg` — ZeroCompare

toolbox: **show** · confidence: exact · path: Logic.Invert

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `output1` | Bit | index |  | 0 | 27 |  | 28.0 | bit_mask | Bit index chosen from a drop-down. |

### `MaxAlg` — MaxAlg

toolbox: **show** · confidence: exact · path: Logic.Max Value.Max

No coefficients.

*No coefficients.*

### `AbsMaxAlg` — Abs Max Alg

toolbox: **show** · confidence: exact · path: Logic.Max Value.Max Abs

No coefficients.

*No coefficients.*

### `AbsMaxHoldAlg` — Abs Max and hold Alg

toolbox: **show** · confidence: exact · path: Logic.Max Value.Max Abs and Hold

No coefficients.

*No coefficients.*

### `MaxHoldAlg` — MaxHoldAlg

toolbox: **hide:obsolete** · confidence: exact · path: Logic.Max Value.Max and Hold

No coefficients.

*No coefficients.*

### `MaxHoldAlg_Rev2` — MaxHoldAlg

toolbox: **show** · confidence: exact · path: Logic.Max Value.Max and Hold

No coefficients.

*No coefficients.*

### `MinAlg` — MinAlg

toolbox: **show** · confidence: exact · path: Logic.Min Value.Min

No coefficients.

*No coefficients.*

### `MinHoldAlg` — MinHoldAlg

toolbox: **hide:obsolete** · confidence: exact · path: Logic.Min Value.Min and Hold

No coefficients.

*No coefficients.*

### `MinHoldAlg_Rev2` — MinHoldAlg

toolbox: **show** · confidence: exact · path: Logic.Min Value.Min and Hold

No coefficients.

*No coefficients.*

### `OneShotFallAlg` — OneShot, Fall Edge

toolbox: **show** · confidence: exact · path: Logic.Toggle

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `output1` | Bit | index |  | 0 | 27 |  | 28.0 | bit_mask | Bit index chosen from a drop-down. |

### `OneShotResetFallAlg` — OneShotReset, Fall Edge

toolbox: **show** · confidence: exact · path: Logic.Toggle

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `output1` | Bit | index |  | 0 | 27 |  | 28.0 | bit_mask | Bit index chosen from a drop-down. |

### `OneShotRiseAlg` — OneShot, Rise Edge

toolbox: **show** · confidence: exact · path: Logic.Toggle

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `output1` | Bit | index |  | 0 | 27 |  | 28.0 | bit_mask | Bit index chosen from a drop-down. |

### `OneShotRiseResetAlg` — OneShotReset, Rise Edge

toolbox: **hide:obsolete** · confidence: exact · path: Logic.Toggle

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `output1` | Bit | index |  | 0 | 27 |  | 28.0 | bit_mask | Bit index chosen from a drop-down. |

### `OneShotRiseResetFixedAlg` — OneShotReset, Rise Edge

toolbox: **show** · confidence: exact · path: Logic.Toggle

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `output1` | Bit | index |  | 0 | 27 |  | 28.0 | bit_mask | Bit index chosen from a drop-down. |

### `StateMachAlg` — State Machine

toolbox: **show** · confidence: exact · path: State Machine · host: `StateMachineCell` · repeat: states

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `1start` | Start | integer |  |  |  |  | 28.0 | x | 2-word write [start, stop]. |
| `1stop` | Stop | integer |  |  |  |  | 28.0 | x |  |

### `StopWatchAlg` — Stop Watch

toolbox: **show** · confidence: exact · path: Stop Watches

No coefficients.

*No coefficients.*

### `StopWatchAlgReset` — Stop Watch

toolbox: **show** · confidence: exact · path: Stop Watches · host: `StopWatchReset`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `enable` | Reset button | boolean |  | 0 | 1 | 0 | 5.23 | pressed ? 1 : 0 | Momentary. |

### `TimerAlgExt` — Timer, count as input w/ external reset

toolbox: **show** · confidence: exact · path: Stop Watches

No coefficients.

*No coefficients.*

### `GPIOmuxAlg` — Mono

toolbox: **hide:no-sigmastudio-toolbox-entry** · confidence: exact · path: Uncategorized

No toolbox host in SigmaStudio (no RequiredAlgIntf match); hide from the toolbox.

*No coefficients.*

### `GPIOmux_st_Alg` — Stereo

toolbox: **hide:no-sigmastudio-toolbox-entry** · confidence: exact · path: Uncategorized

No toolbox host in SigmaStudio; hide from the toolbox.

*No coefficients.*

### `SPIParam21940` — SPIParam2

toolbox: **hide:no-sigmastudio-toolbox-entry** · confidence: inferred · path: Uncategorized

No toolbox host in SigmaStudio; hide from the toolbox.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` |  | unknown |  |  |  |  | 5.23 |  | *inferred* No host; never written by a UI. |

## Oscillators, sweeps & noise

### `ChimeAlg` — Chime

toolbox: **hide:obsolete** · confidence: exact · path: Chime · host: `ChimeCell`, `ChimeCellNew` · repeat: chime points

Chime: per-point (repeat) frequency + elapsed time; timing/increment tables grow with the point count (the captured template has 1-entry tables).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `numberofpoints` | *(internal)* | internal-derived |  |  |  |  | 28.0 | N - 1 |  |
| `timingtable` | Times | table | ms |  |  |  | 28.0 | chime_timing |  |
| `freqincrement` | Frequencies | table | Hz |  |  |  | 5.23 | chime_freq_inc |  |
| `startfreq` | Frequency 0 | frequency | Hz |  |  |  | 5.23 | chime_start |  |
| `lowestfreq` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 40/fs |  |

### `OptimizedChimeAlg` — 0ptimized Chime

toolbox: **hide:obsolete** · confidence: exact · path: Chime · host: `ChimeCell`, `ChimeCellNew` · repeat: chime points

Chime: per-point (repeat) frequency + elapsed time; timing/increment tables grow with the point count (the captured template has 1-entry tables).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `numberofpoints` | *(internal)* | internal-derived |  |  |  |  | 28.0 | N - 1 |  |
| `timingtable` | Times | table | ms |  |  |  | 28.0 | chime_timing |  |
| `freqincrement` | Frequencies | table | Hz |  |  |  | 5.23 | chime_freq_inc |  |
| `startfreq` | Frequency 0 | frequency | Hz |  |  |  | 5.23 | chime_start |  |
| `lowestfreq` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 40/fs |  |

### `Optimized2ChimeAlgWGain` — 0ptimized Chime w/gain

toolbox: **hide:obsolete** · confidence: partial · path: Chime with Gain · host: `ChimeCellWithGain`, `ChimeCellWithGainGui` · repeat: chime points

Chime: per-point (repeat) frequency + elapsed time; timing/increment tables grow with the point count (the captured template has 1-entry tables).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `numberofpoints` | *(internal)* | internal-derived |  |  |  |  | 28.0 | N - 1 |  |
| `table` | Times | table | ms |  |  |  | 28.0 | chime_timing |  |
| `freqincrement` | Frequencies | table | Hz |  |  |  | 5.23 | chime_freq_inc |  |
| `startfreq` | Frequency 0 | frequency | Hz |  |  |  | 5.23 | chime_start |  |
| `lowestfreq` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 40/fs |  |
| `gainincrementtable` | Gains | table | dB |  |  |  | 5.23 | per-segment gain ratio (like chime_freq_inc) | *inferred*  |
| `startgain` | Gain 0 | gain_db | dB |  |  |  | 5.23 | db_to_lin_noclamp | *inferred*  |
| `lowestgain` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 1e-05 |  |
| `mask` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 255 |  |

### `OptimizedChimeAlgWGain` — Chime w/gain

toolbox: **hide:obsolete** · confidence: partial · path: Chime with Gain · host: `ChimeCellWithGain`, `ChimeCellWithGainGui` · repeat: chime points

Chime: per-point (repeat) frequency + elapsed time; timing/increment tables grow with the point count (the captured template has 1-entry tables).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `numberofpoints` | *(internal)* | internal-derived |  |  |  |  | 28.0 | N - 1 |  |
| `numberofpoints2` | *(internal)* | internal-derived |  |  |  |  | 28.0 | N - 1 |  |
| `table` | Times | table | ms |  |  |  | 28.0 | chime_timing |  |
| `freqincrement` | Frequencies | table | Hz |  |  |  | 5.23 | chime_freq_inc |  |
| `startfreq` | Frequency 0 | frequency | Hz |  |  |  | 5.23 | chime_start |  |
| `lowestfreq` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 40/fs |  |
| `table2` | Gain times | table | ms |  |  |  | 28.0 | chime_timing |  |
| `gainincrementtable` | Gains | table | dB |  |  |  | 5.23 | per-segment gain ratio (like chime_freq_inc) | *inferred*  |
| `startgain` | Gain 0 | gain_db | dB |  |  |  | 5.23 | db_to_lin_noclamp | *inferred*  |
| `lowestgain` | *(internal)* | internal-derived |  |  |  |  | 5.23 | 1e-05 |  |
| `mask` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 255 |  |

### `LinearSweepAlg` — Linear Sweep w/ continuous tone

toolbox: **show** · confidence: exact · path: Linear Sweep.Continuous Tone if Fstart = Fstop · host: `linear_sweep`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `start_freq` | Start | frequency | Hz |  |  |  | 5.23 | norm_freq |  |
| `stop_freq` | Stop | frequency | Hz |  |  |  | 5.23 | norm_freq |  |
| `numcycles_per_step` | Cycles per step | integer | cycles | 1 |  |  | 28.0 | x |  |
| `freq_increment` | *(internal)* | internal-derived |  |  |  |  | 5.23 | sweep_lin_inc |  |
| `mask` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 255 |  |
| `numsteps` | Steps | integer | steps | 2 |  |  | 28.0 | x |  |
| `ison` | On | boolean |  | 0 | 1 | 0 | 5.23 | on ? 1 : 0 |  |

### `LinearSweepExTrigAlg` — Linear Sweep w/ continuous tone

toolbox: **show** · confidence: exact · path: Linear Sweep.Continuous Tone if Fstart = Fstop · host: `linear_sweep_ExTrig`

ExTrig variants are triggered from a pin (no on/off).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `start_freq` | Start | frequency | Hz |  |  |  | 5.23 | norm_freq |  |
| `stop_freq` | Stop | frequency | Hz |  |  |  | 5.23 | norm_freq |  |
| `numcycles_per_step` | Cycles per step | integer | cycles | 1 |  |  | 28.0 | x |  |
| `freq_increment` | *(internal)* | internal-derived |  |  |  |  | 5.23 | sweep_lin_inc |  |
| `mask` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 255 |  |
| `numsteps` | Steps | integer | steps | 2 |  |  | 28.0 | x |  |

### `LinearSweepAlgBurst` — Linear Sweep w/ tone burst

toolbox: **show** · confidence: exact · path: Linear Sweep.Tone Burst if Fstart = Fstop · host: `linear_sweep`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `start_freq` | Start | frequency | Hz |  |  |  | 5.23 | norm_freq |  |
| `stop_freq` | Stop | frequency | Hz |  |  |  | 5.23 | norm_freq |  |
| `numcycles_per_step` | Cycles per step | integer | cycles | 1 |  |  | 28.0 | x |  |
| `freq_increment` | *(internal)* | internal-derived |  |  |  |  | 5.23 | sweep_lin_inc |  |
| `mask` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 255 |  |
| `numsteps` | Steps | integer | steps | 2 |  |  | 28.0 | x |  |
| `ison` | On | boolean |  | 0 | 1 | 0 | 5.23 | on ? 1 : 0 |  |

### `LinearSweepExTrigAlgBurst` — Linear Sweep w/ tone burst

toolbox: **show** · confidence: exact · path: Linear Sweep.Tone Burst if Fstart = Fstop · host: `linear_sweep_ExTrig`

ExTrig variants are triggered from a pin (no on/off).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `start_freq` | Start | frequency | Hz |  |  |  | 5.23 | norm_freq |  |
| `stop_freq` | Stop | frequency | Hz |  |  |  | 5.23 | norm_freq |  |
| `numcycles_per_step` | Cycles per step | integer | cycles | 1 |  |  | 28.0 | x |  |
| `freq_increment` | *(internal)* | internal-derived |  |  |  |  | 5.23 | sweep_lin_inc |  |
| `mask` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 255 |  |
| `numsteps` | Steps | integer | steps | 2 |  |  | 28.0 | x |  |

### `sweep_lookup_Alg` — Frequency Sweep (lookup)

toolbox: **show** · confidence: partial · path: Logarithmic Sweep · host: `sweep_look`

Host packs [f_start/(fs/2), f_end/(fs/2), step, slope^2*2^(step-23)]; mapping onto the named coeffs inferred from order.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `mask` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 255 |  |
| `increment1` | Start frequency | frequency | Hz |  |  |  | 5.23 | norm_freq | *inferred*  |
| `increment2` | End frequency | frequency | Hz |  |  |  | 5.23 | norm_freq | *inferred*  |
| `ison` | On | boolean |  | 0 | 1 |  | 5.23 | on ? 1 : 0 | *inferred*  |
| `step` | Sweep step | integer |  |  |  |  | 5.23 | x | *inferred*  |
| `slope` | Slope | linear |  |  |  |  | 5.23 | min(slope^2 * 2^(step-23), 15.9999) |  |

### `LogSweepAlg` — Log Sweep w/ continuous tone

toolbox: **show** · confidence: exact · path: Logarithmic Sweep.Continuous Tone if Fstart = Fstop · host: `log_sweep`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `start_freq` | Start | frequency | Hz |  |  |  | 5.23 | norm_freq |  |
| `stop_freq` | Stop | frequency | Hz |  |  |  | 5.23 | norm_freq |  |
| `numcycles_per_step` | Cycles per step | integer | cycles | 1 |  |  | 28.0 | x |  |
| `freq_increment` | *(internal)* | internal-derived |  |  |  |  | 5.23 | sweep_log_inc |  |
| `mask` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 255 |  |
| `numsteps` | Steps | integer | steps | 2 |  |  | 28.0 | x |  |
| `ison` | On | boolean |  | 0 | 1 | 0 | 5.23 | on ? 1 : 0 |  |

### `LogSweepExTrigAlg` — Log Sweep w/ continuous tone

toolbox: **show** · confidence: exact · path: Logarithmic Sweep.Continuous Tone if Fstart = Fstop · host: `log_sweep_ExTrig`

ExTrig variants are triggered from a pin (no on/off).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `start_freq` | Start | frequency | Hz |  |  |  | 5.23 | norm_freq |  |
| `stop_freq` | Stop | frequency | Hz |  |  |  | 5.23 | norm_freq |  |
| `numcycles_per_step` | Cycles per step | integer | cycles | 1 |  |  | 28.0 | x |  |
| `freq_increment` | *(internal)* | internal-derived |  |  |  |  | 5.23 | sweep_log_inc |  |
| `mask` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 255 |  |
| `numsteps` | Steps | integer | steps | 2 |  |  | 28.0 | x |  |

### `LogSweepAlgBurst` — Log Sweep w/ tone burst

toolbox: **show** · confidence: exact · path: Logarithmic Sweep.Tone Burst if Fstart = Fstop · host: `log_sweep`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `start_freq` | Start | frequency | Hz |  |  |  | 5.23 | norm_freq |  |
| `stop_freq` | Stop | frequency | Hz |  |  |  | 5.23 | norm_freq |  |
| `numcycles_per_step` | Cycles per step | integer | cycles | 1 |  |  | 28.0 | x |  |
| `freq_increment` | *(internal)* | internal-derived |  |  |  |  | 5.23 | sweep_log_inc |  |
| `mask` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 255 |  |
| `numsteps` | Steps | integer | steps | 2 |  |  | 28.0 | x |  |
| `ison` | On | boolean |  | 0 | 1 | 0 | 5.23 | on ? 1 : 0 |  |

### `LogSweepExTrigAlgBurst` — Log Sweep w/ tone burst

toolbox: **show** · confidence: exact · path: Logarithmic Sweep.Tone Burst if Fstart = Fstop · host: `log_sweep_ExTrig`

ExTrig variants are triggered from a pin (no on/off).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `start_freq` | Start | frequency | Hz |  |  |  | 5.23 | norm_freq |  |
| `stop_freq` | Stop | frequency | Hz |  |  |  | 5.23 | norm_freq |  |
| `numcycles_per_step` | Cycles per step | integer | cycles | 1 |  |  | 28.0 | x |  |
| `freq_increment` | *(internal)* | internal-derived |  |  |  |  | 5.23 | sweep_log_inc |  |
| `mask` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 255 |  |
| `numsteps` | Steps | integer | steps | 2 |  |  | 28.0 | x |  |

### `PinkFAlg` — Pink Noise Filter

toolbox: **show** · confidence: exact · path: Miscellaneous · host: `PinkF`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `coeff0a` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed pink-filter constant (14-value array in PinkFAlg.Initialize). |
| `coeff0b` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed pink-filter constant (14-value array in PinkFAlg.Initialize). |
| `coeff1a` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed pink-filter constant (14-value array in PinkFAlg.Initialize). |
| `coeff1b` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed pink-filter constant (14-value array in PinkFAlg.Initialize). |
| `coeff2a` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed pink-filter constant (14-value array in PinkFAlg.Initialize). |
| `coeff2b` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed pink-filter constant (14-value array in PinkFAlg.Initialize). |
| `coeff3a` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed pink-filter constant (14-value array in PinkFAlg.Initialize). |
| `coeff3b` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed pink-filter constant (14-value array in PinkFAlg.Initialize). |
| `coeff4a` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed pink-filter constant (14-value array in PinkFAlg.Initialize). |
| `coeff4b` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed pink-filter constant (14-value array in PinkFAlg.Initialize). |
| `coeff5a` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed pink-filter constant (14-value array in PinkFAlg.Initialize). |
| `coeff5b` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed pink-filter constant (14-value array in PinkFAlg.Initialize). |
| `coeff6` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed pink-filter constant (14-value array in PinkFAlg.Initialize). |
| `coeff7` | *(internal)* | internal-derived |  |  |  |  | 5.23 |  | Fixed pink-filter constant (14-value array in PinkFAlg.Initialize). |
| `input_gain` | Input | gain_db | dB | -50 | 0 | -10 | 5.23 | db_to_lin_noclamp |  |
| `output_gain` | Output | gain_db | dB | -50 | 0 | 0 | 5.23 | db_to_lin_noclamp |  |

### `BeepAlg` — Beep - variable gain

toolbox: **show** · confidence: partial · path: Oscillators · host: `Beep`

Momentary: button-down writes 1/1, button-up 0/0 (order of enable/kick inferred).

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `enable` | Beep (enable) | boolean |  | 0 | 1 | 0 | 5.23 | pressed ? 1 : 0 | *inferred* SigmaStudio's Beep button sets this and Beep (trigger) together: tick both to beep. |
| `kick` | Beep (trigger) | boolean |  | 0 | 1 | 0 | 5.23 | pressed ? 1 : 0 | *inferred* SigmaStudio's Beep button sets this and Beep (enable) together: tick both to beep. |
| `beep_freq` | Frequency | frequency | Hz |  |  | 1000 | 5.23 | beep_freq |  |

### `PulseAlg` — Pulse Generator

toolbox: **show** · confidence: exact · path: Oscillators · host: `pulse_look`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `freq_step` | Frequency | frequency | Hz |  |  |  | 5.23 | f/fs (+ round-loss delta when Rounded) |  |
| `freq_th` | Duty cycle | percent | % | 0 | 100 |  | 5.23 | duty/100 |  |
| `ison` | On | boolean |  | 0 | 1 |  | 5.23 | on ? 1 : 0 |  |
| `isRounded` | Round | boolean |  | 0 | 1 | 0 | 5.23 | rounded ? 1 : 0 | Rounds to an fs/N Hz pulse. |

### `SawAlg` — Sawtooth Wave

toolbox: **show** · confidence: exact · path: Oscillators · host: `sawlook_cell`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `mask` | *(internal)* | internal-derived |  |  |  | 0 | 28.0 |  | Declared but never written (stays 0). |
| `freq` | Frequency | frequency | Hz | 0.01 | 96000 | 500.01 | 5.23 | saw_increment |  |
| `ison` | On | boolean |  | 0 | 1 | 1 | 5.23 | on ? 1 : 0 |  |

### `SquareAlg` — Square Wave

toolbox: **show** · confidence: exact · path: Oscillators · host: `square_look`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `mask` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 255 |  |
| `freq` | Frequency | frequency | Hz | 0.01 | 96000 | 500.01 | 5.23 | osc_increment |  |
| `ison` | On | boolean |  | 0 | 1 | 1 | 5.23 | on ? 1 : 0 |  |

### `TriAlg` — Triangle Wave

toolbox: **show** · confidence: exact · path: Oscillators · host: `tri_look`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | *(internal)* | internal-derived |  |  |  |  | 5.23 | [0, 1, 0, -1] | table 4 words. Fixed 4-point triangle table. |
| `_p1` | *(internal)* | table |  |  |  |  | 5.23 | [0, 1, 0, -1] | table 3 words.  |
| `mask` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 3 |  |
| `freq` | Frequency | frequency | Hz | 0.01 | 96000 | 500.01 | 5.23 | osc_increment |  |
| `ison` | On | boolean |  | 0 | 1 | 1 | 5.23 | on ? 1 : 0 |  |

### `sin_lookupAlg1940` — Tone Synthesis (lookup/sine)

toolbox: **show** · confidence: exact · path: Oscillators · host: `sin_look`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `mask` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 255 |  |
| `increment` | Frequency | frequency | Hz | 0.01 | 96000 | 500.01 | 5.23 | osc_increment |  |
| `ison` | On | boolean |  | 0 | 1 | 1 | 5.23 | on ? 1 : 0 |  |

### `SawAlgWithPhase` — Sawtooth Wave with phase and gain

toolbox: **show** · confidence: exact · path: Oscillators.With Phase · host: `SawToothWithPhaseGain`, `SawToothWithPhaseGainNew` · repeat: outputs (Gain_k/Phase_HIk/Phase_LOk per output)

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `Gain_0` | Output 0 gain | gain_db | dB |  |  | 0 | 5.23 | osc_gain | Default gain 0 dB but output OFF (ison false) → coeff 0. |
| `Phase_HI0` | Output 0 phase | phase_deg | deg | 0 | 360 | 0 | 28.0 | osc_phase | Word 0 of a 2-word write (K = 1). |
| `Phase_LO0` | *(internal)* | internal-derived |  |  |  |  | 28.0 | osc_phase | Word 1 (fraction * 2^23) of the phase write. |
| `Gain_1` | Output 1 gain | gain_db | dB |  |  | 0 | 5.23 | osc_gain | Default gain 0 dB but output OFF (ison false) → coeff 0. |
| `Phase_HI1` | Output 1 phase | phase_deg | deg | 0 | 360 | 0 | 28.0 | osc_phase | Word 0 of a 2-word write (K = 1). |
| `Phase_LO1` | *(internal)* | internal-derived |  |  |  |  | 28.0 | osc_phase | Word 1 (fraction * 2^23) of the phase write. |
| `increment` | Frequency | frequency | Hz | 0.01 | 96000 | 500.01 | 5.23 | saw_increment |  |

### `SquareAlgWithPhase` — Square Oscillator with Phase and Gain

toolbox: **show** · confidence: partial · path: Oscillators.With Phase · host: `SquareWithPhaseGain`, `SquareWithPhaseGainNew` · repeat: outputs (Gain_k/Phase_HIk/Phase_LOk per output)

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `mask` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 255 | *inferred*  |
| `increment` | Frequency | frequency | Hz | 0.01 | 96000 | 500.01 | 5.23 | osc_increment |  |
| `Gain_0` | Output 0 gain | gain_db | dB |  |  | 0 | 5.23 | osc_gain | Default gain 0 dB but output OFF (ison false) → coeff 0. |
| `Phase_HI0` | Output 0 phase | phase_deg | deg | 0 | 360 | 0 | 28.0 | osc_phase | Word 0 of a 2-word write (K = 256). |
| `Phase_LO0` | *(internal)* | internal-derived |  |  |  |  | 28.0 | osc_phase | Word 1 (fraction * 2^23) of the phase write. |
| `Gain_1` | Output 1 gain | gain_db | dB |  |  | 0 | 5.23 | osc_gain | Default gain 0 dB but output OFF (ison false) → coeff 0. |
| `Phase_HI1` | Output 1 phase | phase_deg | deg | 0 | 360 | 0 | 28.0 | osc_phase | Word 0 of a 2-word write (K = 256). |
| `Phase_LO1` | *(internal)* | internal-derived |  |  |  |  | 28.0 | osc_phase | Word 1 (fraction * 2^23) of the phase write. |

### `TriAlgWithPhase` — Triangle Wave with Phase and Gain

toolbox: **show** · confidence: partial · path: Oscillators.With Phase · host: `TriangleWithPhaseGain`, `TriangleWithPhaseGainNew` · repeat: outputs (Gain_k/Phase_HIk/Phase_LOk per output)

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `""` | *(internal)* | table |  |  |  |  | 5.23 | [0, 1, 0, -1, 0] | table 5 words. Fixed triangle table. |
| `_p1` | *(internal)* | table |  |  |  |  | 5.23 | [0, 1, 0, -1, 0] | table 4 words. Fixed triangle table. |
| `Gain_0` | Output 0 gain | gain_db | dB |  |  | 0 | 5.23 | osc_gain | Default gain 0 dB but output OFF (ison false) → coeff 0. |
| `Phase_HI0` | Output 0 phase | phase_deg | deg | 0 | 360 | 0 | 28.0 | osc_phase | Word 0 of a 2-word write (K = 4). |
| `Phase_LO0` | *(internal)* | internal-derived |  |  |  |  | 28.0 | osc_phase | Word 1 (fraction * 2^23) of the phase write. |
| `Gain_1` | Output 1 gain | gain_db | dB |  |  | 0 | 5.23 | osc_gain | Default gain 0 dB but output OFF (ison false) → coeff 0. |
| `Phase_HI1` | Output 1 phase | phase_deg | deg | 0 | 360 | 0 | 28.0 | osc_phase | Word 0 of a 2-word write (K = 4). |
| `Phase_LO1` | *(internal)* | internal-derived |  |  |  |  | 28.0 | osc_phase | Word 1 (fraction * 2^23) of the phase write. |
| `mask` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 3 | *inferred*  |
| `increment` | Frequency | frequency | Hz | 0.01 | 96000 | 500.01 | 5.23 | osc_increment |  |

### `sin_lookupPhase` — Sine Tone with Phase and Gain

toolbox: **show** · confidence: partial · path: Oscillators.With Phase · host: `SineLookUpWithPhaseAmpCell`, `SineLookUpWithPhaseAmpCellNew` · repeat: outputs (Gain_k/Phase_HIk/Phase_LOk per output)

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `increment` | Frequency | frequency | Hz | 0.01 | 96000 | 500.01 | 5.23 | osc_increment |  |
| `mask` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 255 | *inferred*  |
| `Gain_0` | Output 0 gain | gain_db | dB |  |  | 0 | 5.23 | osc_gain | Default gain 0 dB but output OFF (ison false) → coeff 0. |
| `Phase_HI0` | Output 0 phase | phase_deg | deg | 0 | 360 | 0 | 28.0 | osc_phase | Word 0 of a 2-word write (K = 256). |
| `Phase_LOW0` | *(internal)* | internal-derived |  |  |  |  | 28.0 | osc_phase | Word 1 (fraction * 2^23) of the phase write. |
| `Gain_1` | Output 1 gain | gain_db | dB |  |  | 0 | 5.23 | osc_gain | Default gain 0 dB but output OFF (ison false) → coeff 0. |
| `Phase_HI1` | Output 1 phase | phase_deg | deg | 0 | 360 | 0 | 28.0 | osc_phase | Word 0 of a 2-word write (K = 256). |
| `Phase_LOW1` | *(internal)* | internal-derived |  |  |  |  | 28.0 | osc_phase | Word 1 (fraction * 2^23) of the phase write. |

### `PulseAlg_withInputPin` — Pulse with Inputs

toolbox: **show** · confidence: exact · path: Voltage Controlled · host: `pulse_withInputPin`

Frequency/duty from control pins.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `isRounded` | Round | boolean |  | 0 | 1 | 0 | 5.23 | rounded ? 1 : 0 |  |

### `QuadOutAlg` — Voltage Controlled Oscillator

toolbox: **show** · confidence: exact · path: Voltage Controlled · host: `VCO_with_Quad_outputs`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `mask` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 255 |  |

### `VCOAlg` — Voltage Controlled Oscillator

toolbox: **show** · confidence: exact · path: Voltage Controlled · host: `VCO`

Frequency from a control pin.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `mask` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 255 |  |

### `VCOFPAlg_100` — Voltage Controlled Oscillator with Flexible Phase Offset

toolbox: **show** · confidence: exact · path: Voltage Controlled · host: `VCO_with_flexible_phase`

Per-output "offset" combo writes coeff "offset"+rep (28.0, index) — not in the captured template.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `mask` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 255 |  |

### `VCOAlgReset` — Voltage Controlled Oscillator Reset Phase

toolbox: **show** · confidence: exact · path: Voltage Controlled.Reset Phase · host: `VCO`

Frequency from a control pin.

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `mask` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 255 |  |

### `WhiteNAlg` — White Noise

toolbox: **hide:obsolete** · confidence: exact · path: White Noise · host: `WhiteN`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `seed` | *(internal)* | internal-derived |  |  |  |  | 5.23 | noise_seed | Random per write — not reproducible; pick a fixed value. |
| `gate` | On | boolean |  | 0 | 1 | 0 | 5.23 | on ? 1 : 0 |  |

### `WhiteNAlgNew` — White Noise

toolbox: **show** · confidence: exact · path: White Noise.Simple · host: `WhiteNNew`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `enable` | On | boolean |  | 0 | 1 | 0 | 5.23 | on ? 1 : 0 |  |
| `mxx` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 345675 | Fixed LFSR seed. |

### `WhiteNAlgNewFix` — WNOutput1

toolbox: **hide:obsolete** · confidence: exact · path: White Noise.Simple · host: `WhiteNNew`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `enable` | On | boolean |  | 0 | 1 | 0 | 5.23 | on ? 1 : 0 |  |
| `mxx` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 345675 | Fixed LFSR seed. |

### `WhiteNAlgNew2` — White Noise w/seed

toolbox: **show** · confidence: exact · path: White Noise.With Seed · host: `WhiteNNew`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `enable` | On | boolean |  | 0 | 1 | 0 | 5.23 | on ? 1 : 0 |  |
| `seed` | *(internal)* | internal-derived |  |  |  |  | 5.23 | noise_seed |  |
| `mxx` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 345675 |  |

### `WhiteNAlgNew2Fix` — WNOut w/seed

toolbox: **hide:obsolete** · confidence: exact · path: White Noise.With Seed · host: `WhiteNNew`

| coeff | control | kind | unit | min | max | default | format | formula | notes |
|---|---|---|---|---|---|---|---|---|---|
| `enable` | On | boolean |  | 0 | 1 | 0 | 5.23 | on ? 1 : 0 |  |
| `seed` | *(internal)* | internal-derived |  |  |  |  | 5.23 | noise_seed |  |
| `mxx` | *(internal)* | internal-derived |  |  |  |  | 28.0 | 345675 |  |
