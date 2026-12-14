# Hardware test plan

Checks that need a real ADAU1701 board. Everything here is either unit-tested against mocks only,
or ASSUMED in the simulator. Run the steps in order: each one relies on the previous ones, and the
risky step (writing the EEPROM) comes after the safe ones (RAM only, gone at power-off).

Record the result of each step in the table at the end (or in an issue), with the editor version
(**Help ▸ About adau-editor**), the programmer and the board.

## What you need

- An ADAU1701 board with a self-boot EEPROM and an I2C/SPI header, e.g. the ADI EVAL-ADAU1701, a
  generic "ADAU1701 DSP" module, or a commercial amplifier built on the ADAU1701.
- An ADI USBi or a clone. Optional: an ESP32 (or similar) running a SigmaTCP bridge, for the TCP
  steps.
- An audio source and analyser: a PC sound card with REW or Audacity, or a phone signal generator
  plus a scope or multimeter. Headphones or a small speaker for listening checks, at low volume.
- Optional: a second board or spare EEPROMs (24C16 = 2 KB and 24C64 = 8 KB) for the capacity
  checks; `usbmon` + Wireshark/tshark to capture traffic if something misbehaves.
- Linux: the udev rule installed (see [FLASHING.md](FLASHING.md#linux-setup-nusb-permissions)).

Before starting, back up whatever the board runs now: read its EEPROM with SigmaStudio or an
EEPROM programmer, so you can always restore the original program.

## 1. Connection and identification

1. Plug in the USBi with the board powered. **Expect:** the Device area shows the programmer as
   present (genuine USBi: after its firmware loads, `0456:7031`).
2. Unplug and re-plug while the editor runs. **Expect:** the status follows within a second or two,
   no error dialogs, no hang.
3. Without the udev rule (Linux): **expect** a permission error that names the rule to install.

## 2. Live download (RAM only)

1. Open **File ▸ Examples ▸ Minimal: one filter** (input → filter → DAC). Configure the Input and
   DAC channels for your board. **Download (live)**.
   **Expect:** success, progress bar to 100 %, audio passes through with the filter's response
   (sweep it).
2. Open **2-way active crossover**, download. **Expect:** low frequencies only on the woofer DACs,
   highs only on the tweeter DACs; the tweeter delay is audible on an impulse (10 samples).
3. Press **Cancel** during a download. **Expect:** "Download cancelled — DSP stopped"; a new
   download then works.
4. Pull the USB cable during a download. **Expect:** an error, no hang; reconnect and download
   again works.
5. Program read-back: after a download, re-open the same project and connect. **Expect:** the editor
   recognises that the DSP already runs this program (Live can start without a re-download). If
   your clone can't read program RAM, it should fall back to "unknown → Download", not to an error.

## 3. Live tuning (safeload and direct writes)

1. With the crossover running and **Live** on, feed a 1 kHz sine and drag a band gain slowly and
   quickly. **Expect:** the level follows smoothly with no clicks, pops or dropouts (safeload, the
   default).
2. Turn **Device ▸ Glitch-free live tuning (safeload)** off and repeat. **Expect:** the level still follows; small clicks
   while dragging are acceptable (direct writes), wrong levels or noise are not.
3. Change a crossover frequency while playing pink noise. **Expect:** the response changes, no
   instability.
4. With music playing and **Live** off, change a gain and move a filter from 5 kHz to 50 Hz, then
   turn **Live** on (all the changes go out at once). **Expect:** no burst of noise.
5. Make a change that alters the program (add a cell) while Live is on. **Expect:** the editor falls
   back to a full download, audio resumes with the new program.
6. Watch the RAM state: after several minutes of tuning, **Download (live)** again and compare by ear
   / by measurement. **Expect:** identical behaviour (no stale coefficients).
7. Delay at 0: In → Delay (Reserve more: 480 samples) → DAC, Optimised compiler, Live on. Sweep
   the Delay from 10 ms down to 0 and back while playing a click track, with the dry input on
   another DAC. **Expect:** at 0 the output lines up with the dry signal (a wire), no re-download.
   Then switch to Compatible (or download a SigmaStudio build) at Delay 0. **Expected from the
   simulator, unconfirmed:** not the input, but a neighbouring cell's samples or the input about
   43 ms (2045 samples) late, depending on the layout.

## 4. Meters (readback)

**Known not to work yet.** Meters read parameter RAM at a data-RAM address, and the ADAU1701's data
RAM isn't readable from the control port, so on a board they show unrelated coefficients (see
[internals/LIVE-READBACK-PLAN.md](internals/LIVE-READBACK-PLAN.md)). Skip this section until meters
move to the data-capture registers; then run these steps.

1. Add a DC source (e.g. 0.5) into a ReadBack cell (or a level meter on a pin), download, turn
   **Meters** on. **Expect:** the meter reads 0.5 (5.23); change the DC value with Live on and the
   meter follows.
2. Limiter: feed a sine above the limiter threshold. **Expect:** the live ratio and active flag
   react; below the threshold they return to idle.
3. Leave Meters on for 10 minutes. **Expect:** no USB errors, no growing lag in the UI.

## 5. GPIO and aux ADC (selectors, pots)

1. **GPIO 2-way switch** example: wire a switch or jumper to MP2 (with the pull-up/pull-down your
   board needs). **Expect:** toggling the pin changes case; with Meters on, the case lights green.
   This confirms the GPIO input level encoding (simulator assumes a high pin reads 1.0 in 5.23).
2. **GPIO source select**: MP2 + MP3, all four codes. **Expect:** each code selects its source,
   clickless.
3. **2.1 system + pot**: a pot on aux ADC 0. **Expect:** the sub level follows the pot, zero at one
   end. Note which physical pin aux ADC 0 is on: the editor assumes the datasheet mapping
   `AUX_ADC_PINS = [9, 2, 3, 8]`, which isn't confirmed. Check the other channels too if you can.
4. **Tone control + volume**: same pot as master volume; shelves change the response as shown.

## 6. Writing the EEPROM

Only after steps 1–5 pass. Keep your backup from the start at hand.

1. Device ▸ Connection: set the EEPROM **Size** to your chip's real size, and its **Page size** and
   **Address** to its datasheet's (note the part number and page size in the results).
2. **Write EEPROM** (arm, then confirm within 5 s). **Expect:** progress bar through write then
   read-back, "written and verified". If the result is "written, unverified", note it: your
   programmer can't read the EEPROM back the way we ask (read framing not capture-verified).
3. Power-cycle the board with the USBi unplugged. **Expect:** the board boots into the program and
   sounds exactly like the live download. This is the first real test of our self-boot image.
4. Capacity: on a 2 KB EEPROM (24C16) with the size set to 2048, write a program bigger than 2 KB.
   **Expect:** refused before anything is written. With a program that fits (over 256 bytes, so
   it spans several 24C16 blocks), step 2 verifies and step 3 passes.
5. Cancel mid-write and confirm the warning. **Expect:** the "partially written" warning stays in
   the Device area; power-cycling does NOT boot the program; a full rewrite then boots again.
6. Close the window during a write. **Expect:** the transfer-in-progress dialog; "Close when
   finished" closes after the write and the board boots. If the write fails (pull the cable),
   the window stays open with the error.
7. Hardware registers: change the serial input format or the sample rate in the Hardware panel,
   write the EEPROM, power-cycle. **Expect:** the board boots with the new setting (each friendly
   control is datasheet-grounded but not byte-verified against SigmaStudio).
8. Compare with SigmaStudio (optional, if you have it): open a SigmaStudio project with
   File ▸ Import SigmaStudio Project…, write the EEPROM from both SigmaStudio and adau-editor, read
   both EEPROMs back. **Expect:** identical bytes.

## 7. TCP bridge

Requires a SigmaTCP-speaking bridge (see [FLASHING.md](FLASHING.md#tcpip-sigmatcp-transport)).

1. Device ▸ Connection ▸ TCP, the bridge's address. **Expect:** connects; Download (live) works
   (repeat step 2.1).
2. Live tuning and meters over TCP (steps 3.1 and 4.1). **Expect:** same behaviour, more latency is
   fine.
3. Unplug the bridge's network during Meters, then reconnect. **Expect:** errors while it's gone,
   then the editor reconnects by itself (no stale or shifted meter values).
4. EEPROM over TCP, if your bridge supports it: write, read back, power-cycle (step 6.2–6.3).

## 8. Windows

1. Install the release build on Windows. **Expect:** no console window behind the editor.
2. USBi through SigmaStudio's own driver (CyUSB): steps 1–2 with SigmaStudio installed and its
   driver untouched. **Expect:** the top bar shows **USBi (SigmaStudio driver)**, Device ▸ USBi
   Driver says no switch is needed, and SigmaStudio still works afterwards.
3. Board unplugged from the USBi (USBi still on USB), through either driver: Download (live).
   **Expect:** at once "no I2C device answered at 0x34" (the USBi's I2C status), not a timeout.
4. Device ▸ USBi Driver ▸ Use WinUSB, accept the administrator prompt. **Expect:** the top bar
   shows **USBi (WinUSB)** and steps 1–2 work. Then **Use SigmaStudio's driver**. **Expect:**
   back to **USBi (SigmaStudio driver)**, SigmaStudio works again. (The driver switch itself is
   tested on real Windows; steps 1–2 through each
   driver and step 2's CyUSB path still need a run.)
5. On a PC without SigmaStudio: **Use WinUSB**, then steps 1–2.
6. Simulation audio output and input on Windows (WASAPI).

## 9. Pipeline rules

The compiler refuses programs that break SigmaStudio's pipeline rules
([SCHEDULER.md](internals/SCHEDULER.md#pipeline-hazards)), with SigmaStudio's minimal distances.
Those distances come from SigmaStudio, not from a measurement. Each rule can be confirmed with a
pair of tiny programs downloaded as raw words: one with the hazard, one with the NOP that clears
it. A builder for these programs isn't in the repository yet; each is a few hand-assembled lines
(`asm::encode_line`), DC-driven so a multimeter or the analyser's DC reading on a DAC is enough.
Use distinct DC levels so it's clear which value was read (e.g. 0.1, 0.2, 0.4).

1. **xreg load → `data[… + xreg]`.** Fill `data[a]`, `data[a+1]` with two levels; load `xreg` with
   0 early in the program, then `xreg = coeff[k]` (k holds 1) directly followed by
   `accum0 = 0 + coeff[2_POW_P0]*data[a + xreg]` and a DAC store. **Expect** with the NOP: the
   level of `data[a+1]`. Without it, if the rule is real: `data[a]` (the old `xreg`). Also try an
   indexed *store* two words after the load (`xreg = …; accum0 = …; data[a + xreg] = accum0`, then
   read both words back to DACs): the rule allows it, but SigmaStudio's delay templates always
   leave three words there, and NOP elision produces exactly this pattern in a Delay.
2. **yreg load → `coeff[… + yreg]`.** The same with `yreg = data[…]` and two coefficients.
3. **Conditional write → same address.** `data[x] = accum0, skip, acc0_gt_acc1` with a condition
   that takes the write, directly followed by `accum0 = 0 + coeff[2_POW_P0]*data[x]` to a DAC, with
   the stored value changing every sample (from a ramp or the input). **Expect** with the NOP: this
   sample's value. Without it, if the rule is real: the previous one.
4. **ucr MAC → skip/swap write.** A MAC with `ucr` whose condition flips every sample, directly
   followed by a `skip` write. **Expect** with the NOP: the write follows this sample's condition.
   Without it, if the rule is real: the previous flags.
5. **MAC → `accum0_abs`.** `accum0 = 0 - coeff[…]*data[one]` (a negative value), directly followed
   by `data[y] = accum0_abs`. **Expect** with the NOP: the magnitude. Without it, if the rule is
   real: the previous accumulator's.
6. **MAC → two writes.** A MAC directly followed by two `data[…] = accum0` stores to two DACs.
   **Expect** with the NOP: both carry the MAC result. Without it, if the rule is real: the second
   doesn't.
7. Record per rule whether the hazardous variant misbehaves. A rule found unnecessary stays
   enforced (SigmaStudio enforces it), but the result matters for code the editor generates itself.
   The slew rule (AD1940 cells only) can't be tested on an ADAU1701.
8. **Whole designs with NOPs removed** (Tools ▸ Compiler ▸ Optimised + Remove redundant NOPs,
   [OPTIMISER.md](internals/OPTIMISER.md#nop-elision-opt-in)). This is what turns the option on by
   default, so use the shipped examples, which between them cover filters, crossovers, selectors,
   a pot, dynamics and generators: `examples/active_crossover_2way.adauproj` (9 NOPs removed),
   `examples/gpio_2way_switch.adauproj` (5), `examples/system_2_1_sub_pot.adauproj` (4),
   `examples/test_signal_generator.adauproj` (3), `examples/tone_control_volume_pot.adauproj` (2),
   `examples/gpio_source_select.adauproj` (1). For each, download the elided and the plain
   Optimised program in turn (the status line shows the NOP count) and compare at the DAC outputs
   with the same input:
   - **Listen**: a sine sweep and music through every output, switching every selector position and
     turning the pot; any click, buzz, dropout or channel swap the plain program doesn't have is a
     failure.
   - **Measure**: frequency response and THD+N of each output with the analyser (sweep or
     multitone): the two programs should agree to the measurement's noise floor; a 1 kHz tone at
     −20 dBFS should read the same level. Step the input (DC or a square) and compare the outputs'
     first samples on a scope: a stale read shows as a one-sample glitch at the edge.
   - **Check** the GPIO selectors, pots and any dynamics in both programs (same switching points,
     thresholds and levels).
   Record the result per design in **Results** (with the NOP counts); a difference points to a rule
   that needs a larger gap or a NOP that isn't covered by any rule.

## 10. Native blocks: simulator assumptions

Native blocks reuse SigmaStudio's instruction sequences, but a few behaviours are only modelled in
the simulator. Confirm each on a board (Optimised mode, the native block alone between an input
and a DAC):

1. **`db` register scale** (Compressor / Limiter / Noise gate). The simulator models the register
   as `1 + log2(v) / 32` (3 dB per curve word, +6 dB peak / +3 dB RMS at word 32). Play a 1 kHz
   sine at −30, −20, −10 and 0 dBFS into a Compressor preset (4:1 at −20 dB) and a Limiter preset;
   the output levels should follow the curve shown in the block's panel within 0.5 dB.
2. **Clipper comparison** (`Native.Clipper`, `HardClipNewAlg`'s code). The simulator treats the
   accumulator compare as signed, so it clips the positive half only. Feed a full-scale sine with
   the threshold at −6 dB and look at both halves on a scope: record whether the negative half is
   clipped too.
3. **Fractional delay control** (`MultCtrlFracDelGrow*`, not yet a native block). In the
   simulator a setting of `x` on an `N`-sample line delays by about `x·N/100` samples. Set 2.0 on a
   short line and measure the delay of a click; record the actual delay in samples.
4. **Write-first Delay at 0**. A `Native.Delay` at 0 samples in Optimised mode should be a wire:
   compare its output with a direct connection (null test).
5. **GPIO output** (`Native.GpioOut`, and `Native.SignalDetect` with a GPIO). No SigmaStudio cell
   in the catalog writes `regout[GPIO_n]`, so both the instruction and the word's meaning are
   ours: the blocks write 1.0 (`0x0800000`) for high and 0 for low. Set MP4 to **GPIO output** in
   the hardware settings, place a GpioOut on MP4 with **compare** on (threshold 0.5) fed by a DC
   block, download (Compatible and Optimised both compile the block itself), and measure MP4 with
   a meter or LED. **Expect:** high with the DC at 1.0, low at 0, toggling live as the DC value
   moves past 0.5. Then, with compare off, try DC words 1 LSB (`0x0000001`), 0.25, −1.0 and 15.99
   and record which ones drive the pin high (which bits the core uses). Also note whether the pin
   follows within one sample (scope a 1 kHz square through the block) or is latched later.
6. **Signal detect on a GPIO**. A `Native.SignalDetect` (−60 dB, Duration 0.05) driving MP4:
   with music playing the pin is low; stop the music and it goes high after about
   `4.33 · 0.05 · fs / 2` samples (≈ 0.11 s at 48 kHz); any sound brings it low at once.
7. **GPIO input levels and codes** (`Native.GpioIn`). The simulator reads a high pin as 1.0;
   the block only tests non-zero, as SigmaStudio's LBuffer does. A GpioIn **code** on MP2 + MP3
   feeding a Mux select pin: each switch combination selects its source (as §5.2, without the
   SigmaStudio chain).
8. **Aux ADC range, taper and smoothing** (`Native.AuxAdc`). The simulator assumes a reading in
   0..1. Place an Aux ADC (plain) on channel 0 with Meters on (through a ReadBack cell) and turn
   the pot end to end: record the lowest and highest readings (a reading of exactly 1.0 or below
   0 is clamped by the taper, any other range spoils it). Then the **Volume pot** preset into the
   gain pin of a **Gain (SigmaStudio)** cell (the pin-controlled gain) or a multiplier: the level should change smoothly (no zipper noise) and by
   about 30 dB at mid travel. The taper relies on `accum0_and_xreg` and a `yreg`-indexed
   coefficient read, both used by SigmaStudio's own cells but not by any audio path we have
   verified.

## Results

| Step | Board | Programmer | OS | Result | Notes |
|------|-------|------------|----|--------|-------|
| 8.4 (switch only) | — | USBi | Windows | Pass | Device ▸ USBi Driver switch confirmed; transfers not part of the report |

When a step fails, a `usbmon` capture of the same action done by SigmaStudio is the most useful
thing to attach (see [FLASHING.md](FLASHING.md#re-capturing-if-a-different-cloneboard-differs)).
