# ADAU1701 Hardware Configuration

Parameter and program RAM aren't enough to run the chip: SigmaStudio's boot image also writes the
ADAU1701 **control registers** (`0x08xx`) and toggles **DSP core control `0x081C`** around the RAM
load. This page covers the register map, SigmaStudio's defaults, the friendly controls and what stays
raw.

- **Engine**: `engine/src/hardware.rs` (`HardwareConfig`), folded into the boot image by
  `CompiledProgram::boot_image_with` (`engine/src/compile.rs`).
- **Editor**: the **Hardware** panel.

## Ground truth: two USB captures of SigmaStudio

Two `usbmon` captures of SigmaStudio driving a USBi, decoded with tshark
(`-Y "usb.setup.bRequest==178" -e usb.data_fragment`, `[reg_hi,reg_lo,data]`, reg ≥ `0x0800`).

**Live download:**

1. `0x081C = 0x0018`: **core stop**, before the RAM load.
2. A **24-byte burst** from `0x081C`: `0018 0800 0000 4400 4400 0000 0000 0000 8000 0000 0000 0001`
   (the true-width registers `0x081C..=0x0827`, concatenated by auto-increment).
3. `0x081C = 0x001C`: **core run**, after the RAM load.

**Self-boot EEPROM image:** the same registers as separate per-register blocks, which gives the
datasheet byte widths:

| addr   | width | live-download value | self-boot value | notes |
|--------|-------|---------------------|-----------------|-------|
| 0x081C | 2     | `00 18` (stop)      | `00 1C` (run)   | DSP core control: friendly |
| 0x081D | 1     | `08`                | `08`            | raw |
| 0x081E | 2     | `00 00`             | `00 00`         | raw (serial-input params) |
| 0x081F | 1     | `00`                | `00`            | raw |
| 0x0820 | 3     | `44 00 44`          | `44 00 44`      | raw (multipurpose / DAC-ish) |
| 0x0821 | 3     | `00 00 00`          | `00 00 00`      | raw |
| 0x0822 | 2     | `00 00`             | `00 00`         | raw |
| 0x0823 | 2     | `00 00`             | `00 00`         | raw |
| 0x0824 | 2     | `80 00`             | `80 00`         | raw |
| 0x0825 | 2     | `00 00`             | `00 00`         | raw |
| 0x0826 | 2     | `00 00`             | `00 00`         | raw |
| 0x0827 | 2     | `00 01`             | `00 01`         | raw |

- **Widths**: `2+1+2+1+3+3+2+2+2+2+2+2 = 24` bytes, the live burst length; the concatenated self-boot
  bytes equal the burst except `0x081C`.
- **Pre-load core stop**: `0x0018` in the live download, `0x0058` (bit 6 set) in the EEPROM image
  (`HardwareConfig::eeprom_core_stop`), as SigmaStudio does.
- **Full EEPROM layout**: [FLASHING.md](FLASHING.md#self-boot-image-layout-same-as-sigmastudio).

## The captured baseline (`HardwareConfig::default()`)

SigmaStudio's default register values from the capture above, with `0x081C` at the run value
`0x001C` (the boot image does the stop / run sequencing). These values and widths are the
correctness anchor.

## Register map: names, addresses, widths

- **Names ↔ addresses**: SigmaStudio's Hardware Config screen.
- **Bit definitions**: ADAU1701 datasheet register tables (Rev. 0, cross-checked with Rev. C and the
  Linux `sound/soc/codecs/adau1701.c` driver, no discrepancy), checked against our captures.
- **Widths**: the datasheet's "No. of Bytes", matching the self-boot capture.

| addr | name | width | friendly? |
|------|------|-------|-----------|
| 0x0800–0x0807 | Interface Register 0–7 (`Reg0..7`, "Force By SPI") | 4 | RAW (extended, emitted only if changed) |
| 0x0808 | GPIO pin setting register (`GpioAll`) | 2 | RAW (extended, emitted only if changed) |
| 0x081C | DSP Core Control (`Core`) | 2 | FRIENDLY (mutes, sample rate, GPIO debounce; run/stop automatic) |
| 0x081D | Reserved (`RAM` in the SS UI) | 1 | RAW (baseline `0x08` is an opaque ADI bit) |
| 0x081E | Serial Output Control (`SerialOut1`) | 2 | FRIENDLY |
| 0x081F | Serial Input Control (`SerialInput`) | 1 | FRIENDLY |
| 0x0820 | Multipurpose Pin Config 0 (`MpCfg0`, MP0–MP5) | 3 | FRIENDLY (per-nibble) |
| 0x0821 | Multipurpose Pin Config 1 (`MpCfg1`, MP6–MP11) | 3 | FRIENDLY (per-nibble) |
| 0x0822 | Auxiliary ADC and Power Control (`AnalogPower`) | 2 | FRIENDLY |
| 0x0823 | Reserved | 2 | RAW |
| 0x0824 | Auxiliary ADC Enable (`AnalogInterface0`) | 2 | FRIENDLY (AAEN only) |
| 0x0825 | Reserved (`AnalogInterface1`) | 2 | RAW |
| 0x0826 | Oscillator Power-Down | 2 | RAW (single OPD bit; not surfaced) |
| 0x0827 | DAC Setup (`DS[1:0]`) | 2 | RAW (baseline `0x0001` = "initialize DACs") |

## Friendly ↔ register bit map (and what stayed raw)

Rule: a raw register with its baseline beats a possibly wrong friendly control. Each friendly
control encodes / decodes one bitfield of its raw register, which stays the source of truth. All
bits are read straight from the datasheet tables (high confidence). Encoders and round-trip tests:
`engine/src/hardware.rs`.

**0x081C DSP Core Control** (Tables 46/47; `hardware::CORE_RUN` / `CORE_STOP`):

| Bits | Field | Control |
|---|---|---|
| D13:D12 | GD[1:0] GPIO debounce: 00 = 20 ms, 01 = 40 ms, 10 = 10 ms, 11 = 5 ms | `gpio_debounce` |
| D5 | IST, initiate safeload | read-only accessor |
| D4 | ADM, ADC un-mute (active high) | `adc_muted` |
| D3 | DAM, DAC un-mute | `dac_muted` |
| D2 | CR, "clear internal registers": the effective run bit | automatic |
| D1:D0 | SR[1:0] sample rate: 00 = 48k, 01 = 96k, 10 = 192k | `sample_rate` |

`0x001C` = ADM + DAM + CR (running, unmuted); `0x0018` = CR clear (stopped for load). There's no
"zero in/out registers" pair; CR is the closest field.

**0x081E Serial Output Control** (Tables 48/49), all friendly:

| Bits | Field |
|---|---|
| D13 | OLRP, LRCLK polarity |
| D12 | OBP, BCLK edge |
| D11 | M/S, master |
| D6 | FST, frame-sync pulse vs 50 % duty |
| D5 | TDM |
| D4:D2 | MSB[2:0], MSB position ("delay by N"): 000 = 1, 001 = 0, 010 = 8, 011 = 12, 100 = 16 |
| D1:D0 | OWL[1:0], word length: 00 = 24, 01 = 20, 10 = 16 |

**0x081F Serial Input Control** (Tables 50/51): D4 ILP (LRCLK polarity), D3 IBP (BCLK edge),
D2:D0 M[2:0] format (000 = I2S, 001 = LJ, 010 = TDM, 011 = RJ24, 100 = RJ20, 101 = RJ18,
110 = RJ16). `serial_in_mode` encodes into it and sets the Input node's channel labels (I2S / TDM).
Baseline `0x00` = I2S, normal polarity.

**0x0820 / 0x0821 Multipurpose Pin Config** (Tables 52/53/54; `mp_pin` / `set_mp_pin`):

- **Packing**: 4 bits per pin, LSB → MSB, MP0..MP5 (`0x0820`), MP6..MP11 (`0x0821`).
- **Codes**: 0000 GPIO in, debounced; 0001 GPIO in; 0010 GPIO out; 0011 open collector; 0100 serial
  data port; 1111 aux ADC input; nibble MSB = invert.
- **Unknown codes**: kept as `MpFunction::Raw`.
- **Baseline** `0x0820 = 0x00440044`: MP0 / MP1 / MP4 / MP5 serial data port, the rest GPIO in,
  debounced.

**0x0822 Auxiliary ADC and Power Control** (Tables 55/56), all active high, baseline `0x0000` = all
on:

| Bits | Field | Control |
|---|---|---|
| D9:D8 | FIL[1:0] control-ADC input filter: 00 = 4-bit hyst, 01 = 5-bit hyst, 10 = filter + hyst bypassed, 11 = LPF bypassed | `control_adc_filter` |
| D7 | AAPD, both ADCs power-down (no per-ADC bit) | `adc_power_down` |
| D6 | VBPD, reference buffer power-down | |
| D5 | VRPD, reference power-down | |
| D3:D0 | D0PD..D3PD, per-DAC power-down | `dac_power_down(n)` |

**0x0824 Auxiliary ADC Enable** (Table 57): **D15 AAEN** only → `control_adc_enabled`; baseline
`0x8000` = set. The per-channel "Control ADC → Adc0..3" routing isn't here: it's the `1111` code in
the matching MP-pin nibble (Table 63).

### What stayed RAW (never guess a bitfield)

- **0x081D**: datasheet Reserved; baseline `0x08` is an undocumented ADI bit, replayed verbatim.
- **0x0823 / 0x0825**: Reserved.
- **0x0826**: Oscillator Power-Down (single OPD bit), not surfaced.
- **0x0827**: DAC Setup `DS[1:0]`, baseline `0x0001` ("initialize DACs") replayed verbatim.
- **0x0800–0x0808** (interface registers + GpioAll): raw grid ("Force By SPI"), emitted only when
  changed.
- **Per-MP-pin serial signal**: which SDATA / BCLK / LRCLK a serial-port pin carries is a fixed
  mapping (Table 65), not fully extracted; we set the nibble only.

Every register is also editable as hex in the **Interface / Raw registers** grid, with its baseline
and a `*` where it differs.

## Boot-image sequence (`boot_image_with`)

With `HardwareConfig::emit_registers` on (default):

1. `0x081C = CORE_STOP` (stop the core before loading RAM).
2. Param RAM block, then program RAM block.
3. Extended registers `0x0800..=0x0808` that differ from reset, ascending (none by default, so the
   default image is byte-identical).
4. Config block `0x081C..=0x0827` (per-register blocks, true widths).
5. `0x081C = CORE_RUN` **last** (start the core).

- **`emit_registers` off**: RAM only, byte-identical to the plain `boot_image` (byte-exact tests use
  this).
- **Live download**: replays this image as control-port writes (`download_live_with`); its read-back
  check skips register blocks (≥ `0x0800`), since core control reads back its run state.
- **Self-boot EEPROM**: always `CompiledProgram::eeprom_image` instead, the same registers in
  SigmaStudio's layout (core stop `0x0058`, interface registers, trimmed program, `0x06` end; see
  [FLASHING.md](FLASHING.md#self-boot-image-layout-same-as-sigmastudio)), whatever `emit_registers`
  says.

## Editor

The top-bar **Hardware** button opens a pop-out window laid out like SigmaStudio's:

| Section | Controls |
|---|---|
| (top) | "emit registers" (configure + start vs RAM only) |
| Audio ADCs | mute, power-down |
| Audio DACs | mute, per-DAC power-down |
| Voltage reference | power-down, buffer power-down |
| Serial Input | format (wired to the Input node), LRCLK / BCLK polarity |
| DSP Core | sample rate |
| Serial Output 1 | master, TDM, polarity, frame sync, MSB position, word length |
| GPIO | MP0–MP11 function + invert |
| Control ADC | enable, input filter |
| Interface / Raw registers (0x0800–0x0827) | current value, baseline, `*` if different |

- **Friendly controls**: write through the same raw register the grid shows.
- **Saved**: in the project (`.adauproj`).
- **User default**: `$XDG_CONFIG_HOME/adau-editor/hardware.txt` (next to `favorites.txt`; one
  `reg.<ADDR>=<HEX>` line per modelled register plus `emit_registers=`), else the baseline. File ▸
  New, the examples and startup begin from it.
  - **Set as default** writes it; **Reset to default** loads it into the project.
  - Opening, importing and undo never touch it.

## Needs hardware to confirm

- **Bitfields**: datasheet-grounded (Rev. 0, cross-checked with Rev. C and the Linux driver), but no
  SigmaStudio re-capture with each friendly control toggled yet. High confidence, not byte-verified
  on a board.
- **Raw registers** `0x081D` and `0x0823`/`0x0825`/`0x0826`/`0x0827`: replayed verbatim from the
  capture; the `0x081D = 0x08` bit is undocumented.
- **Per-MP-pin serial signal** (Table 65): not extracted.
- **Our self-boot image on an EEPROM**: not yet confirmed on a board (byte-identical to SigmaStudio's
  for a reference project); see [HARDWARE-TEST-PLAN.md](HARDWARE-TEST-PLAN.md#6-writing-the-eeprom).
