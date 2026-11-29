# Live readback: findings and plan (not implemented)

Status: **plan only**, parked until a board is available to test on. Written 2026-11-29.

## Finding: today's meters can't work on hardware

The Meters feature (`compile::readback_out_pins`, `CompiledProgram::readback_points`,
`Device::read_words`) polls **parameter RAM** at the address of a cell's **data** slot, on the
assumption (formerly stated in [FLASHING.md](../FLASHING.md#live-readback--meters-simulation-only-for-now))
that the DSP's data RAM *is* the control-port-readable parameter RAM. That assumption is wrong:

- ADAU1701 datasheet (Rev. C), Table 20 "RAM Map": only parameter RAM (0x0000–0x03FF) and program
  RAM (0x0400–0x07FF) are readable. Section "Data RAM": the 2k-word data RAM is a space the user
  "cannot address … directly from the control port".
- Data RAM is also addressed circularly (the base moves every sample), so even a readable fixed
  address would not hold a stable value.
- On a board, each meter would therefore show whatever **coefficient** shares that number.
- The simulator hides it: `SimDevice::read_words` (engine/src/simdev.rs) returns **data** RAM at the
  address (`Sim::read_data`), so meters look right in simulation and in tests.

## How the chip and SigmaStudio do it

- Two **data-capture registers**, 0x081A and 0x081B (datasheet Tables 27, 28, 43, 44). Write 2 bytes:
  `PC[9:0] << 2 | RS[1:0]`, the program step and which core register to latch when the program
  counter reaches that step. RS: 00 multiplier X input, 01 multiplier Y input, 10 MAC output
  (`MAC_out`), 11 accumulator feedback (`Accum_fback`). Reading the register returns 3 bytes, 5.19
  two's complement (the 5.23 word with 4 LSBs dropped). The value is refreshed every sample.
- SigmaStudio: readback cells mark one instruction with `#write_trap_file @inst _ MAC_out`; the
  compiler writes `trap.dat` ("… trap value 8 register MAC_out" = program step 8, MAC output), and
  the device layer (`Sigma100.dll` `DataCapturePacking`, `TrapMap`, `TrapRegisterControlPort`) sets
  a capture register from it and reads it back.
- Limits: two points at a time, each an **instantaneous sample**; an audio level only reads sensibly
  behind a level-detector cell.

## Plan: better than SigmaStudio

Our compiler knows every instruction's program step, so no trap files are needed.

1. **Meter any wire** (right-click a wire → Meter).
   - Control signals (DC levels, flags, mux index, limiter ratio, GPIO / aux ADC): capture the
     instruction that stores the net (`MAC_out` at that step). Costs no DSP instructions.
   - Audio: the compiler adds a small **peak follower** on the metered wire (abs + max with a decay,
     about 4–6 instructions and 1–2 data words) and captures its output, so the meter shows a steady
     dBFS level; RMS as a per-meter option. Shown in the instruction budget.
2. **Many points.** The host round-robins every meter point through both capture registers,
   pipelined (reprogram one while reading the other). Rough budget at USBi speeds: 10–20 points at
   ~25 Hz; visible meters first.
3. **Existing meters** (limiter ratio/flag, Readback cell, Aux ADC, GPIO input, index taps of the
   selectors) move to the same mechanism; `ReadbackPoint.addr` becomes a program step + register.
4. **Simulator**: model the capture registers in `sim.rs` / `SimDevice` exactly as the datasheet
   says (latch the selected register at the program step), and stop serving data RAM through
   `read_words`, so meters are tested end to end in CI.
5. **Docs**: the user docs already say Meters work in Simulation only; once this lands, rewrite
   FLASHING.md "Live readback / meters" and replace section 4 of
   [HARDWARE-TEST-PLAN.md](../HARDWARE-TEST-PLAN.md#4-meters-readback) (capture a DC input of known
   value, then a sine's peak follower).

### Decision to make

Peak followers change the program, so turning Meters on means a re-download, and in Compatible mode
the program no longer matches SigmaStudio while meters are on. The proposal: add them only while
Meters is on. The alternative, capturing raw samples only (no added code) and computing levels on
the host, gives poor audio levels at ~25 Hz sampling.

### To confirm on hardware first

- Capture register write/read framing over the USBi (2-byte write, 3-byte read) and the 5.19 decode.
- Which register holds the stored value at a `data[x] = accum0` step (expected: `MAC_out` at the MAC
  step before it, as SigmaStudio's traps use; check against `Accum_fback`).
- Read rate achievable while live tuning shares the bus.
