# Cell param-map reference

A snapshot of the 269 catalog cell templates (`engine/templates/*.ir`, SigmaStudio's own cell code
for each cell at its default size); the authoritative data is `engine/src/catalog_data.rs`. Grown
cells have more coefficients per unit, see [REPEATERS.md](REPEATERS.md).

269 cells. Params/slew = coeff order (matches spi_map.dat). data/ops = size hints.

| cell | #params | params (ordered) | #slew | #data | #ops |
|---|--:|---|--:|--:|--:|
| AbsAlg | 0 | — | 0 | 2 | 1 |
| AbsMaxAlg | 0 | — | 0 | 5 | 13 |
| AbsMaxHoldAlg | 0 | — | 0 | 8 | 15 |
| AdderAlg | 0 | — | 0 | 2 | 1 |
| AdjGain1940Alg | 0 | — | 1 | 2 | 1 |
| BassBAlg | 9 | freq_varq, iir_coeff_0_biq, iir_coeff_1_biq, iir_coeff_2_biq, iir_coeff_3_biq, iir_coeff_4_biq, compbase_table1_comp, compbase_table1_p1_comp, TCONST_comp | 0 | 24 | 24 |
| BassBAlg_stereo | 9 | freq_varq, iir_coeff_0_biq, iir_coeff_1_biq, iir_coeff_2_biq, iir_coeff_3_biq, iir_coeff_4_biq, compbase_table1_comp, compbase_table1_p1_comp, TCONST_comp | 0 | 31 | 32 |
| BeepAlg | 3 | enable, kick, beep_freq | 0 | 6 | 7 |
| BufferAlg | 1 | output1 | 0 | 2 | 3 |
| ChimeAlg | 5 | numberofpoints, timingtable, freqincrement, startfreq, lowestfreq | 0 | 13 | 28 |
| Chorus1940 | 77 | vox_level, src_64, src_63, src_62, src_61, src_60, src_59, src_58, src_57, src_56, src_55, src_54, src_53, src_52, src_51, src_50, src_49, src_48, src_47, sr… | 0 | 181 | 182 |
| ClipAlg | 1 | up | 0 | 2 | 3 |
| CondAlg | 0 | — | 0 | 3 | 3 |
| CondAlg2 | 0 | — | 0 | 5 | 4 |
| CountAlg | 5 | step, running, initialval, reset, maxval | 0 | 3 | 9 |
| CrossoverFilter2WayAlgDP | 1 | LowInvert | 0 | 3 | 2 |
| CrossoverFilter2WayAlgSP | 1 | LowInvert | 0 | 3 | 2 |
| CrossoverFilter3WayAlgDP | 2 | LowInvert, HighInvert | 0 | 4 | 3 |
| CrossoverFilter3WayAlgSP | 2 | LowInvert, HighInvert | 0 | 4 | 3 |
| DCBlockAlg | 1 | pole | 0 | 5 | 3 |
| DCBlockAlgDoublePrec | 1 | pole | 0 | 7 | 4 |
| DCInpAlg | 1 | · | 0 | 1 | 1 |
| DCInputAlg | 1 | · | 0 | 1 | 1 |
| DCinputmuxAlg | 0 | — | 0 | 2 | 1 |
| DCinputmuxAlgSlew | 2 | step, stepcomplement | 0 | 18 | 30 |
| DCinputmux_stereo_Alg | 0 | — | 0 | 8 | 5 |
| DataClipAlg | 0 | — | 0 | 4 | 4 |
| Deemphasis | 3 | 01, 11, 21 | 0 | 6 | 4 |
| DivisionAlgDB | 2 | ·, _p1 | 0 | 11 | 21 |
| Dynamic_Proc_Interpolator_Alg | 2 | ·, _p1 | 0 | 6 | 6 |
| Dynamic_Proc_Interpolator_wFbckGUI_Alg | 5 | ·, _p1, X, X_lo, Y | 0 | 6 | 6 |
| DynamicsMixer1940Alg | 6 | ONE, ONE_p1, TWO, TWO_p1, RMS, step | 0 | 22 | 26 |
| DynamicsMixer1940AlgSingle | 4 | ONE, ONE_p1, RMS, step | 0 | 20 | 19 |
| EQ1940Dual | 5 | 0B1, 1B1, 2B1, 1A1, 2A1 | 0 | 18 | 14 |
| EQ1940DualS | 5 | 0B1, 1B1, 2B1, 1A1, 2A1 | 0 | 12 | 10 |
| EQ1940Hexa | 5 | 0B1, 1B1, 2B1, 1A1, 2A1 | 0 | 54 | 42 |
| EQ1940HexaS | 5 | 0B1, 1B1, 2B1, 1A1, 2A1 | 0 | 36 | 30 |
| EQ1940Invert | 1 | gain | 0 | 2 | 1 |
| EQ1940Penta | 5 | 0B1, 1B1, 2B1, 1A1, 2A1 | 0 | 45 | 35 |
| EQ1940PentaS | 5 | 0B1, 1B1, 2B1, 1A1, 2A1 | 0 | 30 | 25 |
| EQ1940Quad | 5 | 0B1, 1B1, 2B1, 1A1, 2A1 | 0 | 36 | 28 |
| EQ1940QuadS | 5 | 0B1, 1B1, 2B1, 1A1, 2A1 | 0 | 24 | 20 |
| EQ1940Single | 5 | 0B1, 1B1, 2B1, 1A1, 2A1 | 0 | 9 | 7 |
| EQ1940SingleS | 5 | 0B1, 1B1, 2B1, 1A1, 2A1 | 0 | 6 | 5 |
| EQ1940Triple | 5 | 0B1, 1B1, 2B1, 1A1, 2A1 | 0 | 27 | 21 |
| EQ1940TripleS | 5 | 0B1, 1B1, 2B1, 1A1, 2A1 | 0 | 18 | 15 |
| EightChanXMixer1940Alg | 8 | 00, 10, 20, 30, 40, 50, 60, 70 | 0 | 9 | 8 |
| EnhanceAlg1940 | 9 | freq_varq, iir_coeff_0_biq, iir_coeff_1_biq, iir_coeff_2_biq, iir_coeff_3_biq, iir_coeff_4_biq, TCONST_comp, compthresh, lowlevel_boost | 0 | 25 | 25 |
| EnhanceAlg_st | 9 | freq_varq, iir_coeff_0_biq, iir_coeff_1_biq, iir_coeff_2_biq, iir_coeff_3_biq, iir_coeff_4_biq, TCONST_comp, compthresh, lowlevel_boost | 0 | 31 | 32 |
| ExtSWGainDB | 1 | step | 0 | 8 | 6 |
| FistOrderSingle | 3 | 01, 11, 21 | 0 | 6 | 4 |
| FlangeAlg | 6 | buffersize, maxdel, lfo, wdmix, mask, fs | 0 | 10 | 10 |
| FullLoudnessAlg | 8 | level, iir_coeff_b0, iir_coeff_a1, freq, oneoverq, lowpassgain, highpassgain, bandpassgain | 1 | 25 | 39 |
| GPIOmuxAlg | 0 | — | 0 | 4 | 1 |
| GPIOmux_st_Alg | 0 | — | 0 | 5 | 3 |
| Gain1940Alg | 0 | — | 1 | 2 | 1 |
| Gain1940AlgNS | 1 | · | 0 | 2 | 1 |
| HWGain1940Alg | 0 | — | 1 | 2 | 1 |
| HardClipAlg | 1 | up | 0 | 2 | 3 |
| HardClipNewAlg | 1 | up | 0 | 2 | 3 |
| HilbertAlg | 26 | ap1a_, ap2a_, ap3a_, ap4a_, ap5a_, ap6a_, ap7a_, ap8a_a1_, ap8a_a2_, ap9a_a1_, ap9a_a2_, ap10a_a1_, ap10a_a2_, ap1b_, ap2b_, ap3b_, ap4b_, ap5b_, ap6b_, ap7b… | 0 | 61 | 73 |
| IndexDemuxAlg | 0 | — | 0 | 4 | 3 |
| LevelDetGrow | 7 | TCONST, decay, F0_b0, F0_b1, F0_b2, F0_a1, F0_a2 | 0 | 22 | 28 |
| LevelDetGrowPinOut | 7 | TCONST, decay, F0_b0, F0_b1, F0_b2, F0_a1, F0_a2 | 0 | 22 | 27 |
| LevelDetGrowPinOutSimp | 8 | TCONST, decay, mask0, F0_b0, F0_b1, F0_b2, F0_a1, F0_a2 | 0 | 23 | 33 |
| LevelDetGrowPinOutSimpDouble | 8 | TCONST, decay, mask0, F0_b0, F0_b1, F0_b2, F0_a1, F0_a2 | 0 | 32 | 39 |
| LinearSweepAlg | 7 | start_freq, stop_freq, numcycles_per_step, freq_increment, mask, numsteps, ison | 0 | 19 | 46 |
| LinearSweepAlgBurst | 7 | start_freq, stop_freq, numcycles_per_step, freq_increment, mask, numsteps, ison | 0 | 19 | 42 |
| LinearSweepExTrigAlg | 6 | start_freq, stop_freq, numcycles_per_step, freq_increment, mask, numsteps | 0 | 20 | 46 |
| LinearSweepExTrigAlgBurst | 6 | start_freq, stop_freq, numcycles_per_step, freq_increment, mask, numsteps | 0 | 20 | 42 |
| LogSweepAlg | 7 | start_freq, stop_freq, numcycles_per_step, freq_increment, mask, numsteps, ison | 0 | 19 | 46 |
| LogSweepAlgBurst | 7 | start_freq, stop_freq, numcycles_per_step, freq_increment, mask, numsteps, ison | 0 | 19 | 42 |
| LogSweepExTrigAlg | 6 | start_freq, stop_freq, numcycles_per_step, freq_increment, mask, numsteps | 0 | 20 | 46 |
| LogSweepExTrigAlgBurst | 6 | start_freq, stop_freq, numcycles_per_step, freq_increment, mask, numsteps | 0 | 20 | 42 |
| LogicAlg | 0 | — | 0 | 3 | 2 |
| LogicAlgst | 0 | — | 0 | 4 | 7 |
| Loudness1940 | 3 | level, iir_coeff_b0, iir_coeff_a1 | 1 | 13 | 19 |
| LoudnessLH100 | 8 | level_low, level_hi, iir_coeff_b0_hi, iir_coeff_b1_hi, iir_coeff_a1_hi, iir_coeff_b0_low, iir_coeff_a1_low, target | 0 | 29 | 38 |
| LoudnessLH1940 | 7 | level_low, level_hi, iir_coeff_b0_hi, iir_coeff_b1_hi, iir_coeff_a1_hi, iir_coeff_b0_low, iir_coeff_a1_low | 1 | 24 | 33 |
| LoudnessLHExtAlg | 8 | level_low, level_hi, iir_coeff_b0_hi, iir_coeff_b1_hi, iir_coeff_a1_hi, iir_coeff_b0_low, iir_coeff_a1_low, step | 0 | 21 | 25 |
| LoudnessVol1940 | 3 | level, iir_coeff_b0, iir_coeff_a1 | 1 | 15 | 21 |
| MaxAlg | 0 | — | 0 | 3 | 0 |
| MaxHoldAlg | 0 | — | 0 | 6 | 9 |
| MaxHoldAlg_Rev2 | 0 | — | 0 | 8 | 15 |
| MinAlg | 0 | — | 0 | 4 | 10 |
| MinHoldAlg | 0 | — | 0 | 5 | 9 |
| MinHoldAlg_Rev2 | 0 | — | 0 | 7 | 16 |
| MonoAlg | 6 | ·, _p1, RMS, post_gain, hold, decay | 0 | 18 | 23 |
| MonoAlgDetectIn | 6 | ·, _p1, RMS, post_gain, hold, decay | 0 | 19 | 23 |
| MonoAlgDetectInNoPost | 6 | BugFix, ·, _p1, RMS, hold, decay | 0 | 19 | 21 |
| MonoAlgDetectInNoPostExpGain | 6 | BugFix, ·, _p1, RMS, hold, decay | 0 | 20 | 21 |
| MonoAlgDetectInNoPostExpGainNoHoldNoDelay | 4 | BugFix, ·, _p1, RMS | 0 | 16 | 13 |
| MonoAlgDetectInNoPostNoHoldNoDelay | 4 | BugFix, ·, _p1, RMS | 0 | 15 | 13 |
| MonoChannelSeparateDetectNoPost2prec | 4 | ·, _p1, hold, decay | 0 | 15 | 17 |
| MonoChannelSeparateDetectNoPost2precExpGain | 4 | ·, _p1, hold, decay | 0 | 16 | 17 |
| MonoChannelSeparateDetectNoPost2precFastRelease | 4 | ·, _p1, hold, decay | 0 | 19 | 23 |
| MonoChannelSeparateDetectNoPost2precFastReleaseExpGain | 4 | ·, _p1, hold, decay | 0 | 20 | 23 |
| MonoChannelSingleDetectNoPost2prec | 4 | ·, _p1, hold, decay | 0 | 14 | 17 |
| MonoChannelSingleDetectNoPost2precExpGain | 4 | ·, _p1, hold, decay | 0 | 15 | 17 |
| MonoEnvelopeAccuratePeakAlg | 11 | hold, decay, f1_b0, f1_b1, f1_a1, f2_b0, f2_b1, f2_a1, f3_b0, f3_b1, f3_a1 | 0 | 15 | 21 |
| MonoEnvelopeAccuratePeakExtDecayAlg | 10 | hold, f1_b0, f1_b1, f1_a1, f2_b0, f2_b1, f2_a1, f3_b0, f3_b1, f3_a1 | 0 | 16 | 21 |
| MonoEnvelopeDetectAlg | 3 | RMS, hold, decay | 0 | 13 | 16 |
| MonoEnvelopePeakAlg | 2 | hold, decay | 0 | 7 | 10 |
| MonoEnvelopePeakExtDecayAlg | 1 | hold | 0 | 8 | 10 |
| MonoExtraDetectAttackHoldDecay_B | 7 | table, table_p1, hold0, decay, gainlpcoeff, gainlpcoeffminusone, extdetgain | 0 | 18 | 23 |
| MonoNoPostGain | 5 | ·, _p1, RMS, hold, decay | 0 | 18 | 21 |
| MonoNoPostGain3dBFix | 6 | ·, _p1, RMS, hold, decay, level | 0 | 22 | 31 |
| MonoNoPostGain3dBFixExpGain | 6 | ·, _p1, RMS, hold, decay, level | 0 | 23 | 31 |
| MonoNoPostGainExpGain | 5 | ·, _p1, RMS, hold, decay | 0 | 19 | 21 |
| MonoNoPostGainExpGainNoHoldNoDelay | 3 | ·, _p1, RMS | 0 | 15 | 13 |
| MonoNoPostGainNoHoldNoDelay | 3 | ·, _p1, RMS | 0 | 14 | 13 |
| MonoPeak_StResHiRange_NoExtDet_NoPos_2ndGen | 4 | ·, _p1, hold, decay | 0 | 21 | 30 |
| MonoPeak_StResHiRange_NoExtDet_NoPos_2ndGenExpGain | 4 | ·, _p1, hold, decay | 0 | 22 | 30 |
| MonoPeak_StResHiRange_NoExt_NoPos_2ndGen | 4 | ·, _p1, hold, decay | 0 | 22 | 30 |
| MonoRunAvgDetectAlg | 3 | RMS, hold, decay | 0 | 12 | 14 |
| MonoSingleDetectAlg | 7 | ·, _p1, RMS_disp, RMS, post_gain, hold, decay | 0 | 28 | 39 |
| MonoVisualExtOutAlg | 7 | ·, _p1, RMS_disp, RMS, post_gain, hold, decay | 0 | 26 | 36 |
| MonoVisualExtOutAlgNew | 7 | ·, _p1, RMS_disp, RMS, post_gain, hold, decay | 0 | 26 | 35 |
| MultAlg | 0 | — | 0 | 4 | 2 |
| MultCtrlDelGrowAlg | 1 | · | 0 | 0 | 0 |
| MultCtrlFracDelGrowAlg | 3 | Limit1buffersize, ·, scalingfactor | 0 | 2 | 2 |
| MultCtrlFracDelGrowAllPassAlg | 2 | Limit1buffersize, · | 0 | 2 | 2 |
| MultCtrlFracDelGrowFixedAlg | 2 | Limit1buffersize, · | 0 | 2 | 2 |
| MultCtrlMixer1940Alg | 1 | _1 | 0 | 2 | 1 |
| MultCtrlMixerSlewAlg | 1 | _1 | 0 | 7 | 6 |
| MultiCtrlSplitter | 1 | 1 | 0 | 2 | 1 |
| MultiCtrlSplitterSLEW | 1 | 1 | 0 | 7 | 6 |
| MultiEnvelopeDetectAlg | 7 | RMS, hold, decay, counter, looping, in0, temp_out0 | 0 | 15 | 23 |
| MuteNoSlewAlg | 1 | mute | 0 | 2 | 1 |
| MuteSWSlewAlg | 2 | mute, step | 0 | 7 | 6 |
| N_ChannelStereoDetectInNoGainB | 5 | ·, _p1, RMS, hold, decay | 0 | 19 | 21 |
| N_ChannelStereoDetectInNoGainBExpGain | 5 | ·, _p1, RMS, hold, decay | 0 | 21 | 21 |
| NxNMixer1940Alg | 1 | _00_00 | 0 | 2 | 1 |
| NxNMixerCtrls1940Alg | 1 | _0_0 | 0 | 2 | 1 |
| OneShotFallAlg | 1 | output1 | 0 | 4 | 4 |
| OneShotResetFallAlg | 1 | output1 | 0 | 5 | 7 |
| OneShotRiseAlg | 1 | output1 | 0 | 4 | 4 |
| OneShotRiseResetAlg | 1 | output1 | 0 | 5 | 7 |
| OneShotRiseResetFixedAlg | 1 | output1 | 0 | 7 | 7 |
| Optimized2ChimeAlgWGain | 9 | numberofpoints, table, freqincrement, startfreq, lowestfreq, gainincrementtable, startgain, lowestgain, mask | 0 | 20 | 42 |
| OptimizedChimeAlg | 5 | numberofpoints, timingtable, freqincrement, startfreq, lowestfreq | 0 | 10 | 23 |
| OptimizedChimeAlgWGain | 11 | numberofpoints, numberofpoints2, table, freqincrement, startfreq, lowestfreq, table2, gainincrementtable, startgain, lowestgain, mask | 0 | 22 | 53 |
| ParamToneIndexAlg | 5 | b0, b1, b2, a1, a2 | 0 | 10 | 7 |
| ParamToneIndexAlgFix | 21 | five, _0b0, _0b1, _0b2, _0a1, _0a2, _1b0, _1b1, _1b2, _1a1, _1a2, _2b0, _2b1, _2b2, _2a1, _2a2, _3b0, _3b1, _3b2, _3a1, _3a2 | 0 | 11 | 8 |
| ParamToneIndexwStepAlg | 7 | step, stepcomplement, b0, b1, b2, a1, a2 | 0 | 37 | 48 |
| ParamToneIndexwStepAlg1stOrder | 15 | three, 0b0, 0b1, 0a1, 1b0, 1b1, 1a1, 2b0, 2b1, 2a1, 3b0, 3b1, 3a1, step, stepcomplement | 0 | 33 | 41 |
| ParamToneIndexwStepAlgFix | 23 | five, _0b0, _0b1, _0b2, _0a1, _0a2, _1b0, _1b1, _1b2, _1a1, _1a2, _2b0, _2b1, _2b2, _2a1, _2a2, _3b0, _3b1, _3b2, _3a1, _3a2, step, stepcomplement | 0 | 39 | 47 |
| PeakRMSCombo | 7 | ·, _p1, RMS, hold, decay, holdAll, decayAll | 0 | 27 | 34 |
| PeakRMSComboExpGain | 7 | ·, _p1, RMS, hold, decay, holdAll, decayAll | 0 | 28 | 34 |
| PeakRMSComboMon | 7 | ·, _p1, RMS, hold, decay, holdAll, decayAll | 0 | 25 | 33 |
| PeakRMSComboMonExpGain | 7 | ·, _p1, RMS, hold, decay, holdAll, decayAll | 0 | 26 | 33 |
| PhatStereoAlg1940 | 2 | spread_level, alpha_spread | 0 | 7 | 9 |
| PinkFAlg | 16 | coeff0a, coeff0b, coeff1a, coeff1b, coeff2a, coeff2b, coeff3a, coeff3b, coeff4a, coeff4b, coeff5a, coeff5b, coeff6, coeff7, input_gain, output_gain | 0 | 19 | 22 |
| PlugStringAlg | 4 | feedbackgain, FistOrderSingle101, FistOrderSingle121, pbuffer | 0 | 14 | 8 |
| PulseAlg | 4 | freq_step, freq_th, ison, isRounded | 0 | 4 | 11 |
| PulseAlg_withInputPin | 1 | isRounded | 0 | 5 | 10 |
| PulseCount | 0 | — | 0 | 7 | 7 |
| QuadOutAlg | 1 | mask | 0 | 12 | 13 |
| RMSTableAlg | 5 | ·, _p1, RMS, hold, decay | 0 | 17 | 20 |
| RMSTableAlgExtRange | 7 | ·, _p1, RMS, hold, decay, level, low_limit | 0 | 21 | 33 |
| RMSTableExtRangeFixAlg | 7 | ·, _p1, RMS, hold, decay, level, low_limit | 0 | 21 | 33 |
| ReadBackAlg | 0 | — | 0 | 2 | 1 |
| Reverb1940 | 81 | input_level, dsoffset, src_64, src_63, src_62, src_61, src_60, src_59, src_58, src_57, src_56, src_55, src_54, src_53, src_52, src_51, src_50, src_49, src_48… | 0 | 357 | 239 |
| Reverb3rdGen | 81 | input_level, dsoffset, src_64, src_63, src_62, src_61, src_60, src_59, src_58, src_57, src_56, src_55, src_54, src_53, src_52, src_51, src_50, src_49, src_48… | 0 | 357 | 239 |
| Reverb_3rdGen | 81 | input_level, dsoffset, src_64, src_63, src_62, src_61, src_60, src_59, src_58, src_57, src_56, src_55, src_54, src_53, src_52, src_51, src_50, src_49, src_48… | 0 | 357 | 239 |
| SPIParam21940 | 1 | · | 0 | 1 | 1 |
| SWGain1940DBAlg | 2 | target, step | 0 | 7 | 6 |
| SawAlg | 3 | mask, freq, ison | 0 | 6 | 6 |
| SawAlgWithPhase | 7 | Gain_0, Phase_HI0, Phase_LO0, Gain_1, Phase_HI1, Phase_LO1, increment | 0 | 13 | 16 |
| SevenBandLevelDet | 37 | TCONST, decay, F0_b0, F0_b1, F0_b2, F0_a1, F0_a2, F1_b0, F1_b1, F1_b2, F1_a1, F1_a2, F2_b0, F2_b1, F2_b2, F2_a1, F2_a2, F3_b0, F3_b1, F3_b2, F3_a1, F3_a2, F4… | 0 | 112 | 190 |
| SignalDetectAlg | 3 | time_constant, counterdown, threshold | 0 | 5 | 7 |
| SingleBandLevelDet | 3 | TCONST, hold, decay | 0 | 13 | 17 |
| SingleBandLevelDetwOutDisplay2ndGen | 3 | TCONST, hold, decay | 0 | 10 | 14 |
| SingleBand_noRMS_2ndGen | 0 | — | 0 | 5 | 4 |
| SingleCtrlMixer1940 | 1 | · | 0 | 2 | 1 |
| SingleCtrlMixerNEW1940 | 1 | · | 0 | 2 | 1 |
| SingleCtrlMixerSLEW | 1 | · | 0 | 7 | 6 |
| SingleCtrlSplit | 1 | · | 0 | 2 | 1 |
| SingleCtrlSplitSlew | 1 | · | 0 | 7 | 6 |
| SoftClipAlgG2 | 4 | alpha, alpham1, onethird, twothird | 0 | 4 | 11 |
| SoftClipTanAlg | 7 | tau, tauinv, onemtau, taylor1, taylor2, taylor3, taylor4 | 0 | 10 | 21 |
| SoftClipTanAlgFullRange | 6 | mask, tau, scale, onemtau, tabpts, tabptsp1 | 0 | 9 | 24 |
| SquareAlg | 3 | mask, freq, ison | 0 | 7 | 10 |
| SquareAlgWithPhase | 8 | mask, increment, Gain_0, Phase_HI0, Phase_LO0, Gain_1, Phase_HI1, Phase_LO1 | 0 | 14 | 24 |
| SquareRootAlg | 0 | — | 0 | 4 | 66 |
| SquareRootApproximationAlg | 1 | gainCtrl | 0 | 7 | 6 |
| SquareRootHighPrecision | 0 | — | 0 | 4 | 116 |
| StMuxSwSlew | 1 | coeffname | 0 | 22 | 35 |
| StateMachAlg | 2 | 1start, 1stop | 0 | 4 | 10 |
| StateVarAlg | 2 | freq, oneoverq | 0 | 6 | 7 |
| StateVarQAlg | 1 | freq | 0 | 7 | 7 |
| StateVarQVarFAlg | 0 | — | 0 | 8 | 7 |
| StdRMSCompressorAlgIndp_SecondGen | 7 | ·, _p1, RMS, hold, decay, attenuation, linked | 0 | 43 | 67 |
| StdRMSCompressorAlg_2ndGen | 7 | ·, _p1, RMS, hold, decay, attenuation, RMS_disp | 0 | 23 | 30 |
| StdRMSCompressorExtDetAlg_SecondGen | 7 | ·, _p1, RMS, hold, decay, attenuation, RMS_disp | 0 | 24 | 27 |
| StereoDetectIn | 6 | ·, _p1, RMS, post_gain, hold, decay | 0 | 22 | 26 |
| StereoDetectInFix | 6 | ·, _p1, RMS, post_gain, hold, decay | 0 | 22 | 26 |
| StereoDetectInNoGain | 5 | ·, _p1, RMS, hold, decay | 0 | 22 | 22 |
| StereoDetectInNoGainExpGainFix | 5 | ·, _p1, RMS, hold, decay | 0 | 23 | 22 |
| StereoDetectInNoGainExpGainNoHoldNoDelay | 3 | ·, _p1, RMS | 0 | 19 | 14 |
| StereoDetectInNoGainFix | 5 | ·, _p1, RMS, hold, decay | 0 | 22 | 22 |
| StereoDetectInNoGainNoHoldNoDelay | 3 | ·, _p1, RMS | 0 | 18 | 14 |
| StereoIndexDemuxAlg | 0 | — | 0 | 7 | 7 |
| StereoMixerAlg | 1 | 0 | 0 | 4 | 2 |
| StereoMixerAlgSlew | 1 | 0 | 0 | 9 | 7 |
| StereoPeak_StResHiRange_NoExt_NoPos_2ndGen | 4 | ·, _p1, hold, decay | 0 | 23 | 36 |
| StopWatchAlg | 0 | — | 0 | 6 | 11 |
| StopWatchAlgReset | 1 | enable | 0 | 5 | 11 |
| SubAlg | 0 | — | 0 | 2 | 1 |
| SuperPhatAlg | 20 | B0lo, B1lo, B2lo, A1lo, A2lo, B0hi, B1hi, B2hi, A1hi, A2hi, gainHi, gainLo, gainInv, comp_base, comp_basep1, RMS, decay, hold, spread1, spread2 | 0 | 92 | 103 |
| SurroundAlg1940 | 1 | 0 | 0 | 2 | 1 |
| SwitchAlg | 1 | ison | 0 | 1 | 1 |
| SwitchAlg28 | 1 | ison | 0 | 1 | 1 |
| ThreeChanXMixer1940Alg | 3 | 00, 10, 20 | 0 | 4 | 3 |
| TimerAlgExt | 0 | — | 0 | 5 | 9 |
| TolAlg | 2 | 0lower, 0higher | 0 | 3 | 10 |
| TrackFiltAlg | 16 | slope_1, inter_1, slope_2, inter_2, slope_3, inter_3, slope_4, inter_4, comp1, comp2, comp3, mask, gainLin, A, Ainv, Qtwo | 0 | 27 | 58 |
| TriAlg | 5 | ·, _p1, mask, freq, ison | 0 | 7 | 8 |
| TriAlgWithPhase | 10 | ·, _p1, Gain_0, Phase_HI0, Phase_LO0, Gain_1, Phase_HI1, Phase_LO1, mask, increment | 0 | 14 | 20 |
| TwoChanXMixer1940Alg | 2 | 00, 10 | 0 | 3 | 2 |
| TwoChannelExtDetectAlgNoGain6dBFix | 6 | ·, _p1, RMS, hold, decay, level | 0 | 27 | 33 |
| TwoChannelExtDetectExpGainAlgNoGain6dBFix | 6 | ·, _p1, RMS, hold, decay, level | 0 | 28 | 33 |
| TwoChannelSeparateDetect | 5 | ·, _p1, post_gain, hold, decay | 0 | 17 | 22 |
| TwoChannelSeparateDetect2prec | 5 | ·, _p1, post_gain, hold, decay | 0 | 18 | 24 |
| TwoChannelSeparateDetectNoPost | 4 | ·, _p1, hold, decay | 0 | 17 | 18 |
| TwoChannelSeparateDetectNoPost2prec | 4 | ·, _p1, hold, decay | 0 | 18 | 20 |
| TwoChannelSeparateDetectNoPost2precExpGain | 4 | ·, _p1, hold, decay | 0 | 19 | 20 |
| TwoChannelSeparateDetectNoPost2precFastRelease | 4 | ·, _p1, hold, decay | 0 | 22 | 26 |
| TwoChannelSeparateDetectNoPost2precFastReleaseExpGain | 4 | ·, _p1, hold, decay | 0 | 23 | 26 |
| TwoChannelSingleDetect | 5 | ·, _p1, post_gain, hold, decay | 0 | 15 | 22 |
| TwoChannelSingleDetect2prec | 5 | ·, _p1, post_gain, hold, decay | 0 | 17 | 24 |
| TwoChannelSingleDetectAlg | 6 | ·, _p1, RMS, post_gain, hold, decay | 0 | 21 | 28 |
| TwoChannelSingleDetectAlg2 | 7 | ·, _p1, RMS_disp, RMS, post_gain, hold, decay | 0 | 31 | 43 |
| TwoChannelSingleDetectAlg3 | 7 | ·, _p1, RMS_disp, RMS, post_gain, hold, decay | 0 | 31 | 43 |
| TwoChannelSingleDetectAlg4 | 7 | ·, _p1, RMS_disp, RMS, post_gain, hold, decay | 0 | 29 | 40 |
| TwoChannelSingleDetectAlg5 | 7 | ·, _p1, RMS_disp, RMS, post_gain, hold, decay | 0 | 29 | 39 |
| TwoChannelSingleDetectAlgFix | 6 | ·, _p1, RMS, post_gain, hold, decay | 0 | 21 | 28 |
| TwoChannelSingleDetectAlgNoGain | 5 | ·, _p1, RMS, hold, decay | 0 | 21 | 24 |
| TwoChannelSingleDetectAlgNoGain6dBFix | 6 | ·, _p1, RMS, hold, decay, level | 0 | 26 | 34 |
| TwoChannelSingleDetectAlgNoGainDelayHold | 3 | ·, _p1, RMS | 0 | 17 | 16 |
| TwoChannelSingleDetectAlgNoGainDelayHoldFix | 3 | ·, _p1, RMS | 0 | 18 | 17 |
| TwoChannelSingleDetectAlgNoGainExpGain6dBFix | 6 | ·, _p1, RMS, hold, decay, level | 0 | 27 | 34 |
| TwoChannelSingleDetectAlgNoGainExpGainDelayHoldFix | 3 | ·, _p1, RMS | 0 | 19 | 17 |
| TwoChannelSingleDetectAlgNoGainFix | 5 | ·, _p1, RMS, hold, decay | 0 | 21 | 24 |
| TwoChannelSingleDetectAlg_Hi_Res | 5 | ·, _p1, RMS, hold, decay | 0 | 21 | 24 |
| TwoChannelSingleDetectExpGainAlgNoGainFix | 5 | ·, _p1, RMS, hold, decay | 0 | 22 | 24 |
| TwoChannelSingleDetectExpGainAlg_Hi_Res | 5 | ·, _p1, RMS, hold, decay | 0 | 22 | 24 |
| TwoChannelSingleDetectNoPost | 4 | ·, _p1, hold, decay | 0 | 15 | 18 |
| TwoChannelSingleDetectNoPost2prec | 4 | ·, _p1, hold, decay | 0 | 16 | 20 |
| TwoChannelSingleDetectNoPost2precExpGain | 4 | ·, _p1, hold, decay | 0 | 17 | 20 |
| VCOAlg | 1 | mask | 0 | 8 | 7 |
| VCOAlgReset | 1 | mask | 0 | 9 | 9 |
| VCOFPAlg_100 | 1 | mask | 0 | 7 | 8 |
| ValueCrossAlg | 1 | Cross | 0 | 4 | 11 |
| ValueHAlg | 0 | — | 0 | 5 | 4 |
| ValueHAlgGrowable | 0 | — | 0 | 5 | 4 |
| WhiteNAlg | 2 | seed, gate | 0 | 8 | 11 |
| WhiteNAlgNew | 2 | enable, mxx | 0 | 3 | 5 |
| WhiteNAlgNew2 | 3 | enable, seed, mxx | 0 | 5 | 8 |
| WhiteNAlgNew2Fix | 3 | enable, seed, mxx | 0 | 6 | 9 |
| WhiteNAlgNewFix | 2 | enable, mxx | 0 | 4 | 6 |
| XFadeAlg | 1 | step | 0 | 10 | 9 |
| ZeroCompareAlg | 1 | output1 | 0 | 2 | 3 |
| limiterAlg | 15 | slope_1, inter_1, slope_2, inter_2, slope_3, inter_3, slope_4, inter_4, comp1, comp2, comp3, threshold, RMS_MONO_TCONST, decay, decaycomplement | 0 | 14 | 44 |
| midnight_modeAlg1940 | 20 | iir_coeff_b0_HPF, iir_coeff_b1_HPF, iir_coeff_b2_HPF, iir_coeff_a1_HPF, iir_coeff_a2_HPF, iir_coeff_b0_LPF, iir_coeff_b1_LPF, iir_coeff_b2_LPF, iir_coeff_a1_… | 3 | 92 | 118 |
| monoMuxSwSlew | 1 | coeffname | 0 | 19 | 31 |
| sin_lookupAlg1940 | 3 | mask, increment, ison | 0 | 8 | 8 |
| sin_lookupPhase | 8 | increment, mask, Gain_0, Phase_HI0, Phase_LOW0, Gain_1, Phase_HI1, Phase_LOW1 | 0 | 14 | 20 |
| sweep_lookup_Alg | 6 | mask, increment1, increment2, ison, step, slope | 0 | 11 | 18 |
