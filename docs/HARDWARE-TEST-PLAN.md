# Hardware test plan

Checks that need a real ADAU1701 board: everything here is tested only against mocks, or assumed in
the simulator. Run the sections in order; the risky one (writing the EEPROM) comes after the RAM-only
ones.

Record each step's result in [Results](#results) (or an issue) with the editor version (**Help ▸
About adau-editor**), the programmer and the board.

## What you need

| | |
|---|---|
| **Board** | ADAU1701 with a self-boot EEPROM and an I2C/SPI header: ADI EVAL-ADAU1701, a generic "ADAU1701 DSP" module, or an amplifier built on it |
| **Programmer** | ADI USBi or a clone; optional: an ESP32 (or similar) SigmaTCP bridge for §7 |
| **Audio** | source + analyser: PC sound card with REW or Audacity, or a phone generator + scope or multimeter; headphones or a small speaker at low volume |
| **Optional** | a second board or spare EEPROMs (24C16 = 2 KB, 24C64 = 8 KB) for capacity checks; `usbmon` + Wireshark/tshark for captures |
| **Linux** | the udev rule ([FLASHING.md](FLASHING.md#linux-setup-nusb-permissions)) |

**Before starting**, back up the board's EEPROM (SigmaStudio or an EEPROM programmer) so you can
restore the original program.

## 1. Connection and identification

| # | Action | Expect |
|---|---|---|
| 1 | Plug in the USBi, board powered | Device area shows the programmer (genuine USBi: `0456:7031` after its firmware loads) |
| 2 | Unplug and re-plug while the editor runs | Status follows within a second or two; no error dialogs, no hang |
| 3 | Linux, without the udev rule | A permission error naming the rule to install |

## 2. Live download (RAM only)

| # | Action | Expect |
|---|---|---|
| 1 | **File ▸ Examples ▸ Minimal: one filter**; set the Input and DAC channels for your board; **Download (live)** | Success, progress to 100 %; audio passes with the filter's response (sweep it) |
| 2 | **2-way active crossover**, download | Lows only on the woofer DACs, highs only on the tweeter DACs; tweeter delay (10 samples) visible on an impulse |
| 3 | **Cancel** during a download | "Download cancelled, DSP stopped"; a new download works |
| 4 | Pull the USB cable during a download | An error, no hang; after reconnecting, a download works |
| 5 | Program read-back: after a download, re-open the project and connect | Editor sees the DSP already runs it (Live without re-download). A clone that can't read program RAM: falls back to "unknown → Download", not an error |

## 3. Live tuning (safeload and direct writes)

| # | Action | Expect |
|---|---|---|
| 1 | Crossover running, **Live** on, 1 kHz sine; drag a band gain slowly and quickly | Level follows smoothly; no clicks, pops or dropouts (safeload, the default) |
| 2 | **Device ▸ Glitch-free live tuning (safeload)** off, repeat | Level still follows; small clicks while dragging OK (direct writes), wrong levels or noise not |
| 3 | Change a crossover frequency on pink noise | Response changes, no instability |
| 4 | Music playing, **Live** off: change a gain, move a filter 5 kHz → 50 Hz, then **Live** on (all at once) | No burst of noise |
| 5 | Change the program (add a cell) with Live on | Falls back to a full download; audio resumes with the new program |
| 6 | After several minutes of tuning, **Download (live)** again; compare by ear / measurement | Identical (no stale coefficients) |
| 7 | In → Delay (Reserve more: 480 samples) → DAC, default compiler, Live on, dry input on another DAC; sweep 10 ms → 0 → back on a click track | At 0 the output lines up with the dry signal (a wire), no re-download |
| 7b | Same at Delay 0 keeping SigmaStudio's parameter addresses (or a SigmaStudio build) | **From the simulator, unconfirmed:** not the input, but a neighbouring cell's samples or the input ~43 ms (2045 samples) late, depending on layout |

## 4. Meters (readback)

**Known not to work yet**: meters read parameter RAM at a data-RAM address, and data RAM isn't
control-port readable, so a board shows unrelated coefficients
([internals/LIVE-READBACK-PLAN.md](internals/LIVE-READBACK-PLAN.md)). This release has no Meters
toggle; skip until meters use the data-capture registers.

| # | Action | Expect |
|---|---|---|
| 1 | DC source (e.g. 0.5) into a ReadBack cell (or a level meter on a pin), download, **Meters** on; change the DC with Live on | Reads 0.5 (5.23), follows the change |
| 2 | Limiter fed a sine above threshold, then below | Live ratio and active flag react, then return to idle |
| 3 | Meters on for 10 minutes | No USB errors, no growing UI lag |

## 5. GPIO and aux ADC (selectors, pots)

| # | Action | Expect |
|---|---|---|
| 1 | **GPIO 2-way switch** example; switch or jumper on MP2 (with the pull-up / pull-down your board needs) | Toggling the pin changes case. Confirms the GPIO level encoding (simulator: high = 1.0 in 5.23) |
| 2 | **GPIO source select**: MP2 + MP3, all four codes | Each code selects its source, clickless |
| 3 | **2.1 system + pot**, pot on aux ADC 0 | Sub level follows the pot, zero at one end. Note the physical pin: the assumed datasheet mapping `AUX_ADC_PINS = [9, 2, 3, 8]` is unconfirmed; check the other channels if you can |
| 4 | **Tone control + volume**, same pot as master volume | Shelves change the response as shown |

## 6. Writing the EEPROM

Only after §1–5 pass. Keep the backup at hand.

| # | Action | Expect |
|---|---|---|
| 1 | **Device ▸ Connection**: EEPROM **Size** = your chip's, **Page size** and **Address** from its datasheet | (Record the part number and page size) |
| 2 | **Write EEPROM** (arm, confirm within 5 s) | Progress through write then read-back, "written and verified". "Written, unverified": note it (the programmer can't read back our way; read framing not capture-verified) |
| 3 | Power-cycle with the USBi unplugged | Boots into the program, sounds like the live download. First real test of our self-boot image |
| 4 | 24C16, size 2048: write a program > 2 KB; then one that fits but is > 256 bytes (spans several 24C16 blocks) | Too big: refused before writing. Fits: step 2 verifies, step 3 passes |
| 5 | Cancel mid-write, confirm the warning | "Partially written" warning stays in the Device area; power-cycle does **not** boot; a full rewrite boots again |
| 6 | Close the window during a write | Transfer-in-progress dialog; "Close when finished" closes after the write and the board boots. Write fails (pull the cable): window stays open with the error |
| 7 | Change serial input format or sample rate in the Hardware panel, write, power-cycle | Boots with the new setting (each friendly control is datasheet-grounded, not byte-verified against SigmaStudio) |
| 8 | Optional, with SigmaStudio: import a project (**File ▸ Import SigmaStudio Project…**), write the EEPROM from both tools, read both back | Identical bytes |

## 7. TCP bridge

Needs a SigmaTCP bridge ([FLASHING.md](FLASHING.md#tcpip-sigmatcp-transport)).

| # | Action | Expect |
|---|---|---|
| 1 | **Device ▸ Connection ▸ TCP**, bridge address | Connects; Download (live) works (repeat 2.1) |
| 2 | Live tuning over TCP (3.1) | Same behaviour; more latency is fine |
| 3 | Cut the bridge's network with Live on, then restore and change a value | Errors while gone, then reconnects by itself and downloads the whole design again (status says so) |
| 4 | EEPROM over TCP, if supported: write, read back, power-cycle (6.2–6.3) | As §6 |

## 8. Windows

| # | Action | Expect |
|---|---|---|
| 1 | Install the release build | No console window behind the editor |
| 2 | SigmaStudio installed, its driver (CyUSB) untouched: §1–2 | Top bar **USBi (SigmaStudio driver)**; Device ▸ USBi Driver says no switch needed; SigmaStudio still works afterwards |
| 3 | Board unplugged from the USBi (USBi on USB), either driver: Download (live) | At once "no I2C device answered at 0x34" (the I2C status), not a timeout |
| 4 | **Device ▸ USBi Driver ▸ Use WinUSB**, accept the admin prompt; §1–2; then **Use SigmaStudio's driver** | **USBi (WinUSB)** and §1–2 work; then back to **USBi (SigmaStudio driver)**, SigmaStudio works. (Switch itself confirmed on real Windows; §1–2 through each driver and the CyUSB path still need a run) |
| 5 | PC without SigmaStudio: **Use WinUSB**, then §1–2 | §1–2 pass |
| 6 | Simulation audio output and input (WASAPI) | Works |

## 9. Pipeline rules

The compiler refuses programs that break SigmaStudio's pipeline rules
([SCHEDULER.md](internals/SCHEDULER.md#pipeline-hazards)), using SigmaStudio's minimal distances, not
measured ones. Confirm each rule with two tiny programs downloaded as raw words: one with the hazard,
one with the NOP that clears it.

- **Building them**: no builder in the repository yet; a few hand-assembled lines each
  (`asm::encode_line`).
- **Reading them**: DC-driven, so a multimeter or the analyser's DC reading on a DAC is enough. Use
  distinct levels (e.g. 0.1, 0.2, 0.4) to tell which value was read.
- **"If the rule is real"**: what the hazardous variant (without the NOP) outputs.

| # | Rule | Program | With the NOP | Without, if the rule is real |
|---|---|---|---|---|
| 1 | **xreg load → `data[… + xreg]`** | `data[a]`, `data[a+1]` at two levels; `xreg` = 0 early; then `xreg = coeff[k]` (k = 1) directly followed by `accum0 = 0 + coeff[2_POW_P0]*data[a + xreg]` and a DAC store | `data[a+1]`'s level | `data[a]`'s (old `xreg`) |
| 1b | indexed *store* two words after the load | `xreg = …; accum0 = …; data[a + xreg] = accum0`, read both words back to DACs | Allowed by the rule; SigmaStudio's delay templates always leave three words, and NOP elision produces exactly this in a Delay | |
| 2 | **yreg load → `coeff[… + yreg]`** | As 1 with `yreg = data[…]` and two coefficients | the second coefficient | the first |
| 3 | **Conditional write → same address** | `data[x] = accum0, skip, acc0_gt_acc1` (condition takes the write), directly followed by `accum0 = 0 + coeff[2_POW_P0]*data[x]` to a DAC; stored value changes every sample (ramp or input) | this sample's value | the previous one |
| 4 | **ucr MAC → skip/swap write** | A MAC with `ucr` whose condition flips every sample, directly followed by a `skip` write | write follows this sample's condition | previous flags |
| 5 | **MAC → `accum0_abs`** | `accum0 = 0 - coeff[…]*data[one]` (negative), directly followed by `data[y] = accum0_abs` | the magnitude | the previous accumulator's |
| 6 | **MAC → two writes** | A MAC directly followed by two `data[…] = accum0` stores to two DACs | both carry the result | the second doesn't |

7. **Record** per rule whether the hazardous variant misbehaves. A rule found unnecessary stays
   enforced (SigmaStudio enforces it), but it matters for code the editor generates. The slew rule
   (AD1940 cells only) can't be tested on an ADAU1701.
8. **Whole designs with NOPs removed** (**Tools ▸ Compiler ▸ Remove redundant NOPs**,
   [OPTIMISER.md](internals/OPTIMISER.md#nop-elision-opt-in)). This decides whether the option goes
   on by default. For each shipped example, download the elided and the plain default program in
   turn (the status line shows the NOP count) and compare the DAC outputs on the same input:

   | Example | NOPs removed |
   |---|---|
   | `examples/active_crossover_2way.adauproj` | 9 |
   | `examples/gpio_2way_switch.adauproj` | 5 |
   | `examples/system_2_1_sub_pot.adauproj` | 4 |
   | `examples/test_signal_generator.adauproj` | 3 |
   | `examples/tone_control_volume_pot.adauproj` | 2 |
   | `examples/gpio_source_select.adauproj` | 1 |

   - **Listen**: sine sweep and music through every output, every selector position, pot turned; a
     click, buzz, dropout or channel swap the plain program lacks = failure.
   - **Measure**: frequency response and THD+N per output (sweep or multitone) agree to the noise
     floor; 1 kHz at −20 dBFS reads the same level. Step the input (DC or square) and compare the
     first samples on a scope: a stale read is a one-sample glitch at the edge.
   - **Check**: GPIO selectors, pots and dynamics switch at the same points, thresholds and levels.
   - **Record** per design in [Results](#results), with the NOP counts. A difference means a rule
     needs a larger gap, or a NOP no rule covers.

## 10. Native blocks: simulator assumptions

Behaviours only modelled in the simulator. Default compiler, the native block alone between an input
and a DAC.

| # | Assumption | Action | Expect / record |
|---|---|---|---|
| 1 | **`db` register scale** (Compressor / Limiter / Noise gate): `1 + log2(v) / 32` (3 dB per curve word, +6 dB peak / +3 dB RMS at word 32) | 1 kHz sine at −30, −20, −10, 0 dBFS into a Compressor preset (4:1 at −20 dB) and a Limiter preset | Output follows the panel's curve within 0.5 dB |
| 2 | **Clipper comparison** (`Native.Clipper`, `HardClipNewAlg`'s code): signed compare, positive half only | Full-scale sine, threshold −6 dB, both halves on a scope | Record whether the negative half is clipped too |
| 3 | **Fractional delay control** (`MultCtrlFracDelGrow*`, not yet native): `x` on an `N`-sample line ≈ `x·N/100` samples | Setting 2.0 on a short line, measure a click's delay | Record the delay in samples |
| 4 | **Write-first Delay at 0** (`Native.Delay`, 0 samples) | Null test against a direct connection | A wire |
| 5 | **GPIO output** (`Native.GpioOut`, `Native.SignalDetect` with a GPIO): no catalog cell writes `regout[GPIO_n]`, so instruction and meaning are ours; 1.0 (`0x0800000`) = high, 0 = low | MP4 = **GPIO output** (hardware settings); GpioOut on MP4, **compare** on (threshold 0.5), fed by a DC block; download (either compiler setting, both compile the block); meter or LED on MP4 | High at DC 1.0, low at 0, toggling live past 0.5 |
| 5b | (same) | Compare off: DC words 1 LSB (`0x0000001`), 0.25, −1.0, 15.99; scope a 1 kHz square through the block | Record which drive the pin high (bits the core uses), and whether the pin follows within one sample or latches later |
| 6 | **Signal detect on a GPIO**: `Native.SignalDetect` (−60 dB, Duration 0.05) driving MP4 | Music, then stop | Low with music; high after ~`4.33 · 0.05 · fs / 2` samples (≈ 0.11 s at 48 kHz); low again at once on sound |
| 7 | **GPIO input levels and codes** (`Native.GpioIn`): high pin = 1.0, block tests non-zero only (as SigmaStudio's LBuffer) | GpioIn **code** on MP2 + MP3 feeding a Mux select pin | Each switch combination selects its source (as 5.2, without the SigmaStudio chain) |
| 8 | **Aux ADC range** (`Native.AuxAdc`): reading in 0..1 | Plain Aux ADC on channel 0 straight to DAC0, pot end to end; measure DAC0's DC level | Record lowest and highest readings (exactly 1.0 or below 0 is clamped by the taper; any other range spoils it) |
| 8b | **Taper and smoothing**: relies on `accum0_and_xreg` and a `yreg`-indexed coefficient read (used by SigmaStudio's cells, not by any verified audio path of ours) | **Volume pot** preset into the gain pin of a **Gain (SigmaStudio)** cell (pin-controlled gain) or a multiplier | Smooth level change (no zipper noise), ~30 dB down at mid travel |

## Results

| Step | Board | Programmer | OS | Result | Notes |
|------|-------|------------|----|--------|-------|
| 8.4 (switch only) | n/a | USBi | Windows | Pass | Device ▸ USBi Driver switch confirmed; transfers not part of the report |

When a step fails, attach a `usbmon` capture of SigmaStudio doing the same action (see
[FLASHING.md](FLASHING.md#re-capturing-if-a-different-cloneboard-differs)).
