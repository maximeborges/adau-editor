# Examples

Open them from **File ▸ Examples** (or open the `.adauproj` file); an example opens untitled, so
Save asks where to keep your copy.

## 2-way active crossover (stereo)

- ADC L/R → Linkwitz-Riley 24 crossover at 2.5 kHz per channel → per band gain and linked limiter,
  a delay on the tweeters
- Woofers on DAC0/1, tweeters on DAC2/3; tweeters 3 dB down and 10 samples (0.21 ms) late
- SigmaStudio cells only

Project: [active_crossover_2way.adauproj](active_crossover_2way.adauproj)

![2-way active crossover schematic](../docs/img/examples/active_crossover_2way.png)

## 3-way active speaker (stereo)

- ADC L/R → parametric EQ → 3-way Linkwitz-Riley 24 crossover at 300 Hz / 3 kHz, phase aligned
- Mid and tweeter delays for time alignment (4 and 10 samples), a linked limiter per way
- Woofers on DAC0/1, mids on DAC2/3, tweeters on DIG0/1
- Native blocks only

Project: [active_speaker_3way.adauproj](active_speaker_3way.adauproj)

![3-way active speaker schematic](../docs/img/examples/active_speaker_3way.png)

## 2.1 system with sub level pot

- Stereo mains high-passed at 80 Hz (Linkwitz-Riley 24) → DAC0/1
- L+R low-passed at 80 Hz → sub level from a pot on aux ADC 0 (MP9) → DAC2
- SigmaStudio cells only

Project: [system_2_1_sub_pot.adauproj](system_2_1_sub_pot.adauproj)

![2.1 system schematic](../docs/img/examples/system_2_1_sub_pot.png)

## Tone control + pot volume

- Stereo bass (low shelf 120 Hz) and treble (high shelf 8 kHz) → 3-band parametric EQ per channel
- Master volume from a pot on aux ADC 0 (MP9) → linked limiter → DAC0/1
- SigmaStudio cells plus the editor's multi-band EQ

Project: [tone_control_volume_pot.adauproj](tone_control_volume_pot.adauproj)

![Tone control schematic](../docs/img/examples/tone_control_volume_pot.png)

## Test signal generator

- 1 kHz sine, 20 Hz–20 kHz log sweep or pink noise, picked by a clickless Mux in its Properties
- Level at -20 dB → all four DACs; for board bring-up and speaker checks
- SigmaStudio cells only

Project: [test_signal_generator.adauproj](test_signal_generator.adauproj)

![Test signal generator schematic](../docs/img/examples/test_signal_generator.png)

## GPIO: full range / 2-way switch

- A Switch / Case on GPIO MP2 (a debounced GPIO input in the default hardware configuration)
- MP2 low: stereo full range on DAC0/1, sub silent
- MP2 high: stereo tops + a mono sub (L+R lows) at 100 Hz, sub on DAC2
- SigmaStudio cells inside the Switch

Project: [gpio_2way_switch.adauproj](gpio_2way_switch.adauproj)

![GPIO 2-way switch schematic, top level](../docs/img/examples/gpio_2way_switch.png)

## GPIO: stereo source select

- One clickless stereo Mux picking ADC, SDIN0 or SDIN1 → DAC0/1
- Selector reads MP2 (bit 0) and MP3 (bit 1), GPIO inputs in the default hardware configuration;
  both high also picks SDIN1
- SigmaStudio cells only

Project: [gpio_source_select.adauproj](gpio_source_select.adauproj)

![GPIO source select schematic](../docs/img/examples/gpio_source_select.png)

## Minimal: one filter

- Input (SDIN1 L) → 2nd-order filter → DAC1: the smallest complete design
- SigmaStudio cells only

Project: [minimal_filter.adauproj](minimal_filter.adauproj)

![Minimal filter schematic](../docs/img/examples/minimal_filter.png)
