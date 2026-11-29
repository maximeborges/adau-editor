# ADAU1701 Hardware Configuration

The DSP program (param RAM + program RAM) is not enough to make a chip run. SigmaStudio's boot
image also writes the ADAU1701 **control registers** (`0x08xx`) and toggles the **DSP core-control
register `0x081C`** around the RAM load. This document covers the register map, SigmaStudio's
default register values, the friendly↔register mapping, and what stayed raw.

Implemented in `engine/src/hardware.rs` (`HardwareConfig`), folded into the boot image by
`CompiledProgram::boot_image_with` (`engine/src/compile.rs`), and edited via the **Hardware** panel
in the editor (`editor/src/main.rs`).

## Ground truth: two USB captures of SigmaStudio

Two `usbmon` captures of SigmaStudio driving a USBi, decoded with tshark
(`-Y "usb.setup.bRequest==178" -e usb.data_fragment`, `[reg_hi,reg_lo,data]`, filtered to
reg ≥ 0x0800):

### Live download
1. `0x081C = 0x0018` — **core STOP** (before the RAM load).
2. A **24-byte burst** starting at `0x081C`: `0018 0800 0000 4400 4400 0000 0000 0000 8000 0000 0000 0001`.
   The DSP auto-increments through registers of differing width, so the 24 bytes are the
   concatenation of the true-width registers `0x081C..=0x0827`.
3. `0x081C = 0x001C` — **core RUN** (after the RAM load).

### Self-boot EEPROM image
The SAME registers, but written as **individual per-register blocks** with the ADAU1701's true
datasheet byte widths. This is what proves the per-register widths:

| addr   | width | live-download value | self-boot value | notes |
|--------|-------|---------------------|-----------------|-------|
| 0x081C | 2     | `00 18` (stop)      | `00 1C` (run)   | DSP core control — FRIENDLY |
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

Widths sum to `2+1+2+1+3+3+2+2+2+2+2+2 = 24` bytes — exactly the live burst length. Concatenating
the self-boot per-register bytes reproduces the live burst byte-for-byte, EXCEPT the `0x081C` value
(the burst carries the stopped/loading variant; a separate final `0x081C = 0x001C` starts the core).
The self-boot EEPROM's pre-load `0x081C` value was `0x0058` (another "stopped" variant, bit 6 set):
the live download writes `0x0018` before RAM, the EEPROM image `0x0058`
(`HardwareConfig::eeprom_core_stop`), each as SigmaStudio does. The full EEPROM layout is in
[FLASHING.md](FLASHING.md#self-boot-image-layout-same-as-sigmastudio).

## The captured baseline (`HardwareConfig::default()`)

The `Default` impl is SigmaStudio's default control-register values as captured from a SigmaStudio
download (the table above), with `0x081C` set to the steady-state RUN
value `0x001C` (the boot image handles the stop-before / run-after sequencing). These values and
widths are the correctness anchor.

## Register map — names, addresses, widths

The SigmaStudio Hardware-Config screenshot gave us the register **names↔addresses**; the **bit
definitions** below come from the ADAU1701 datasheet register tables (Rev. 0 PDF, cross-checked
against the Rev. C page renders on radiolocman and the Linux `sound/soc/codecs/adau1701.c` driver —
no discrepancy in this block), and were verified against our own captures. Widths are the datasheet
"No. of Bytes" column and match the self-boot capture.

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

Per the project rule — **raw-register-with-baseline over a possibly-wrong friendly control** — every
friendly control below encodes/decodes a specific bitfield of the underlying raw register; the raw
value stays the source of truth. All bits are **high confidence** (read directly from the datasheet
register tables) unless noted. `engine/src/hardware.rs` holds the encoders + round-trip tests.

**0x081C — DSP Core Control** (Table 46/47):
- D5 IST (initiate safeload, read-only accessor); **D4 ADM** = ADC un-mute (active-high) →
  `adc_muted`; **D3 DAM** = DAC un-mute → `dac_muted`; **D2 CR** = "clear internal registers"
  gate = the effective run bit (driven automatically, not user-edited); **D1:D0 SR[1:0]** =
  sample rate (00=48k, 01=96k, 10=192k) → `sample_rate`; **D13:D12 GD[1:0]** = GPIO debounce time
  (00=20ms/01=40ms/10=10ms/11=5ms) → `gpio_debounce`. `0x001C` = ADM+DAM+CR set (running, unmuted);
  `0x0018` = CR clear (stopped for load). No dedicated "zero in/out registers" pair exists — CR is
  the closest field. Constants `hardware::CORE_RUN` / `CORE_STOP`.

**0x081E — Serial Output Control** (Table 48/49): D13 OLRP (LRCLK pol), D12 OBP (BCLK edge),
D11 M/S (master), D6 FST (frame-sync pulse vs 50%-duty), D5 TDM, D4:D2 MSB[2:0] (MSB position /
"delay by N": 000=1, 001=0, 010=8, 011=12, 100=16), D1:D0 OWL[1:0] (word length: 00=24, 01=20,
10=16). All friendly.

**0x081F — Serial Input Control** (Table 50/51): D4 ILP (LRCLK pol), D3 IBP (BCLK edge),
D2:D0 M[2:0] (format: 000=I2S, 001=LJ, 010=TDM, 011=RJ24, 100=RJ20, 101=RJ18, 110=RJ16).
`serial_in_mode` now **does** encode into this register (previously advisory-only); it also drives
the Input node's channel labelling (I2S/TDM). Baseline `0x00` = I2S, normal polarity.

**0x0820 / 0x0821 — Multipurpose Pin Config** (Table 52/53/54): 4 bits per pin, packed LSB→MSB as
MP0..MP5 (0x0820) / MP6..MP11 (0x0821). Nibble codes: 0000 GPIO-in-debounced, 0001 GPIO-in,
0010 GPIO-out, 0011 open-collector, 0100 serial data port, 1111 aux-ADC input; nibble MSB = invert.
Reserved/unknown codes are preserved as `MpFunction::Raw`. `mp_pin` / `set_mp_pin`. Baseline
`0x0820=0x00440044` decodes to MP0/MP1/MP4/MP5 = serial data port, rest GPIO-in-debounced.

**0x0822 — Auxiliary ADC and Power Control** (Table 55/56): D9:D8 FIL[1:0] (control-ADC input
filter: 00=4-bit hyst, 01=5-bit hyst, 10=filter+hyst bypassed, 11=LPF bypassed) → `control_adc_filter`;
**D7 AAPD** = both-ADCs power-down (there is NO per-ADC bit) → `adc_power_down`; **D6 VBPD** =
reference-buffer power-down; **D5 VRPD** = reference power-down; **D3:D0 D0PD..D3PD** = per-DAC
power-down → `dac_power_down(n)`. All active-high; baseline `0x0000` = everything on.

**0x0824 — Auxiliary ADC Enable** (Table 57): **D15 AAEN** only → `control_adc_enabled`. The
individual "Control ADC → Adc0..3" channels are NOT bits here — they are enabled by writing `1111`
into the matching MP-pin nibble (datasheet Table 63), so we expose the MP pins friendly and leave
the per-channel routing to the raw nibble. Baseline `0x8000` = AAEN set.

### What stayed RAW (never guess a bitfield)

- **0x081D** — datasheet Reserved; our captured baseline `0x08` is an undocumented ADI-internal bit.
  Replayed verbatim; no friendly meaning attributed.
- **0x0823 / 0x0825** — Reserved.
- **0x0826** — Oscillator Power-Down (single OPD bit); not surfaced as a control.
- **0x0827** — DAC Setup `DS[1:0]`; baseline `0x0001` ("initialize DACs") replayed verbatim.
- **0x0800–0x0808** (Interface Regs + GpioAll) — surfaced in the raw grid ("Force By SPI"), emitted
  only when changed (see below).
- **Per-MP-pin serial-signal role** — once a pin is "serial data port", *which* SDATA/BCLK/LRCLK
  signal it carries is a fixed pin-mapping (datasheet Table 65) we did not fully extract; we set the
  nibble but do not claim the specific signal per pin.

All of this is editable as raw hex in the collapsible "Interface / Raw registers" grid, with the
baseline value and a `*` on any register that differs.

## Boot-image sequence (`boot_image_with`)

When `HardwareConfig::emit_registers` is true (default), the image is, in order:

1. `0x081C = CORE_STOP` (stop the core before loading RAM),
2. param-RAM block, then program-RAM block,
3. any **extended** registers `0x0800..=0x0808` that differ from their reset default, in ascending
   address order (skipped entirely when unchanged — this is why the default image is byte-identical),
4. the control-register config block `0x081C..=0x0827` (per-register blocks, true widths),
5. `0x081C = CORE_RUN` **last** (start the core).

When `emit_registers` is false, `boot_image_with` is **byte-identical to the historical
`boot_image`** (RAM only) — so the byte-exact tests and callers that need the old image opt out. This
image is what the live download replays as DSP control-port writes (`download_live_with`). The
self-boot EEPROM gets `CompiledProgram::eeprom_image` instead: the same registers in SigmaStudio's
EEPROM layout (core stop `0x0058`, interface registers, trimmed program, `0x06` end message; see
[FLASHING.md](FLASHING.md#self-boot-image-layout-same-as-sigmastudio)), whatever `emit_registers` says. The
`download_live` read-back verification skips register blocks (≥ 0x0800), since the core-control
register legitimately reads back its run state, not the value written.

## Editor

Top-bar **Hardware** button opens a pop-out viewport window (wrapped in a `ScrollArea`) with grouped
friendly sections mirroring the SigmaStudio layout: an "emit registers" toggle (configure+start vs
RAM-only), **Audio ADCs** (mute / power-down), **Audio DACs** (mute / per-DAC power-down),
**Voltage reference** (power-down / buffer power-down), **Serial Input** (format combo wired to the
Input node, LRCLK/BCLK polarity), **DSP Core** (sample-rate combo), **Serial Output 1**
(master/TDM/polarity/frame-sync/MSB-position/word-length), **GPIO** (a compact MP0–MP11 function +
invert table), **Control ADC** (enable + input-filter), and a collapsible **Interface / Raw
registers (0x0800–0x0827)** grid with the current value, the baseline value, and a `*` marker on any
register that differs. Every friendly control writes through the same raw register the grid shows.
The config is saved in the project (`.adauproj`). The user's default, which File ▸ New, the
examples and startup begin from, is `$XDG_CONFIG_HOME/adau-editor/hardware.txt` (alongside
`favorites.txt`; one `reg.<ADDR>=<HEX>` line per modelled register plus `emit_registers=`), else
the baseline. Only the panel's **Set as default** writes it; **Reset to default** loads it into the
project. Opening, importing and undo never touch it.

## Needs hardware to confirm

- The bitfields are datasheet-grounded (Rev. 0, cross-checked vs Rev. C renders + the Linux driver),
  but we have not yet re-captured a SigmaStudio download with each friendly control toggled to
  confirm SS emits the identical bytes. High confidence, not yet byte-verified end-to-end on a board.
- `0x081D` (Reserved, baseline `0x08`) and `0x0823/0x0825/0x0826/0x0827` stay raw — replayed
  verbatim from the capture; the meaning of the `0x081D=0x08` bit is undocumented.
- The per-MP-pin serial-signal role (datasheet Table 65) was not fully extracted; we set the pin
  function nibble but do not surface which SDATA/BCLK/LRCLK signal each pin carries.
- Writing our own self-boot image to an EEPROM is not yet confirmed on a board (the image is
  byte-identical to SigmaStudio's for a reference project); see
  [HARDWARE-TEST-PLAN.md](HARDWARE-TEST-PLAN.md).
