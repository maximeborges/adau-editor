# Flashing the ADAU1701 over the ADI "USBi" (and clones)

adau-editor can push a compiled program to a real ADAU1701 board through the Analog Devices
**USBi** programmer (or a clone) — both a **live download** (into DSP RAM, runs immediately) and a
**self-boot EEPROM** write (persistent, boots on power-up). Pure Rust, no Wine, no ADI toolchain:
USB access is via [`nusb`](https://docs.rs/nusb) (no C USB lib needed on Linux).

Engine module: `engine/src/usbi.rs`. Editor buttons: top-bar **Device** area (right side).

The same actions also work over the network with SigmaStudio's TCP/IP protocol, for boards with a
Wi-Fi/Ethernet bridge (e.g. an ESP32): see [TCP/IP (SigmaTCP) transport](#tcpip-sigmatcp-transport).
Both transports implement `sigma100::device::Device`; the editor picks one in **Device ▸ Connection…**.

## Live parameter tuning (interactive coefficient streaming)

A **Live** toggle (top bar, between the device indicator and **Download (live)**) turns on
SigmaStudio-style live tuning: while it is on **and a USBi + ADAU1701 is present**, editing any
control pushes just the changed coefficients to the RUNNING DSP's param RAM immediately — no full
re-download, no audio stop.

**Live streams COEFFICIENTS only; it never changes topology.** This split is deliberate:

- **Download (live)** is the only action that loads a *program* (topology) onto the device. It always
  recompiles the current graph first (never ships a stale last-good image); on success it records the
  loaded program as the Live baseline and marks its nodes as on-device (green border + corner dot).
- **Live** may be enabled **only when the current graph is already the one loaded on the device** —
  either you just Downloaded it, or the connect-time read-back (below) found it already running. If it
  isn't, the toggle refuses with *"Press Download (live) first."*
- **Any topology change while Live is on** (add / remove / rewire a node, grow a repeater, …) makes
  the compiled layout differ from the baseline, so Live **disconnects itself** (toggles off) with
  *"Live disabled — topology changed. Download the new program, then re-enable Live."* A mid-edit
  compile error disconnects it the same way. You must Download the new program before Live resumes.

How it works (editor `App::live_tick` + `spawn_live_push`, engine `CompiledProgram::param_diff` /
`Usbi::write_param_words`):

- **Change detection.** Each frame while Live is on the editor recompiles the schematic (compile is
  sub-millisecond for these graphs) and hashes the result (program opcodes + encoded params). A
  changed hash marks a pending push and starts a debounce clock.
- **Debounce.** The push fires only after **50 ms** of quiet (`LIVE_DEBOUNCE`), so dragging a slider
  coalesces its many intermediate values into one write. `request_repaint_after` keeps the UI
  ticking so the push still fires when the drag stops without further input.
- **Param-diff push.** The new compile always has the SAME program image and spi_map layout as the
  baseline (Live can't be on otherwise — topology changes drop it), so the editor computes
  `param_diff(prev)` (the param-RAM words whose 5.23 encoding differs) and writes only those via
  `Usbi::write_param_words`. Consecutive param addresses are coalesced into one auto-incrementing
  WriteRegister burst. Edits made while Live was *off* are pushed on the first tick after enabling
  (the signature is seeded from the baseline, not the current candidate).
- **Topology guard.** If the program opcodes or spi_map layout ever differ from the baseline,
  `live_tick` sets `self.live = false` and returns — Live never issues a full download itself.
- **Threading.** The USB work runs on a worker thread (`live_job` channel), so the UI never blocks.
  If the design changes again while a push is in flight, the new value is held and pushed when the
  current push finishes (coalesce). Push errors surface in the status line without spamming.
- **Gating.** Live pushes happen only when the device is `Present` and no explicit full flash
  (Download/EEPROM) is running. If the device is unplugged the baseline is dropped and Live is forced
  off, so a fresh Download is required after re-plug. The device indicator shows `connected … · live`
  (and `· live ●` while a push is on the wire).

### Detecting what's already flashed (program read-back)

So you don't have to blindly re-download every session, the editor reads the DSP's **program RAM**
back once per connection and checks whether it already matches the current graph:

- On connect a worker calls `Usbi::read_program_words(1024)` (chunked `0xB3/0xB4` reads from
  `PROGRAM_RAM` 0x0400), off the UI thread; the connection-lifecycle lock is `try_lock` so the burst
  never stalls the UI.
- `CompiledProgram::matches_device_program(&words)` compares the read-back against the current
  compile's 5-byte opcode image. The match is re-evaluated only when the graph *topology* changes
  (`App::graph_topo_sig`), not every frame.
- On a match the editor adopts the running program as the Live baseline (`live_pushed`) and marks the
  nodes on-device — so **Live is immediately available with no re-download**, and *"Device is already
  running this program"* shows in the status line. Load your project after connecting and it lights up
  by itself.
- **Caveat — UNVERIFIED on hardware.** DSP *param*-RAM reads are proven (the Monitor uses them on a board), but
  *program*-RAM read-back over the USBi clones here is not yet confirmed. If a clone can't do it the
  short-read guard surfaces cleanly (*"clone may not support program read-back … Download to be
  sure"*) and nothing else is affected — you just fall back to an explicit Download.

### Safeload (glitch-free) vs direct writes

Live tuning pushes changed coefficients through the ADAU1701 **safeload** registers by default
(**Device ▸ Glitch-free live tuning (safeload)**, persisted as `live.direct_writes` in `ui.txt`).
A direct param-RAM write lands word by word while the program runs, so for a frame or two a biquad
can run with a mix of old and new coefficients (a click, or a short instability). Safeload stages up
to five words and has the DSP copy them into parameter RAM together, between program passes, within
one audio frame. A full download (topology change) is unaffected.

Registers and sequence (`engine/src/safeload.rs`, `Device::safeload_param_words`):

| Register | Address | Bytes | Written as |
|---|---|---|---|
| Safeload data 0–4 | `0x0810`–`0x0814` | 5 | `[00, w3, w2, w1, w0]`: the 4-byte 5.23 word, zero-extended |
| Safeload address 0–4 | `0x0815`–`0x0819` | 2 | target parameter RAM address, big-endian |
| DSP core control | `0x081C` | 2 | the running core value with **IST** (`0x0020`) set |

Per batch of ≤ 5 words: slot `i` data, slot `i` address, …, then one core-control write with IST.
The core value is the one the last download set (`HardwareConfig::core_control`, `0x001C` by
default, i.e. `0x003C` with IST): every other bit is kept.

**Batches never split a filter.** The DSP keeps running between two transfers (a batch takes
~0.4 ms over 400 kHz I2C, longer over a network bridge), so a biquad whose coefficients straddled
two batches would run meanwhile with new feedback coefficients next to old ones, which can be
unstable: full-scale noise until the second batch lands and the filter recovers. The editor groups
the changed words by the program itself (`safeload::Groups`): the coefficients multiplied into one
accumulator chain, such as a biquad's B0…A2 or a crossover stage, go in the same transfer, and
groups are packed up to five words a transfer. Only a group with more than five changed words (a
wide mixer's gains, say) is split, in address order. `engine/tests/safeload_batches.rs` plays a
gain change plus a low-pass moved from 5 kHz to 50 Hz through the simulator, one transfer at a time:
cut in address order the output clips at full scale; grouped, it stays at the signal level. Only the slots written since the last transfer are
copied, so a short batch leaves the other slots alone; IST clears itself. No wait is inserted
between batches (SigmaStudio inserts none either): the transfer completes within one LRCLK (21 µs at
48 kHz), and the next batch's first register write takes longer than that on any control-port
transport.

Sources:
- **SigmaStudio's own ADAU1701 driver** (`Sigma100.dll`), analysed for interoperability:
  `SpiSpecMap100` (`SafeLoadDataRegisters` 2064–2068 × 5 bytes,
  `SafeLoadAddressRegisters` 2069–2073 × 2 bytes, `CoreRegister` 2076), `Sigma100EB_USBi.WriteSafeLoad`
  (data slot, then address slot, batches of 5, `[0, w…]` for 4-byte params) and
  `CoreForceSafeloadBit` (last core value with `0x20` ORed into its low byte).
- **ADAU1701 datasheet** (Rev. C): Table 38 (slot ↔ register mapping), the core-control IST bit
  ("only those registers that have been written since the last safeload event are transferred",
  "guaranteed to occur within one LRCLK period"), and the 1019-cycle program limit that leaves the
  safeload logic its 5 cycles (our compiler already stops at 1016).

Verification: the register plan is unit-tested; over TCP an in-process mock that emulates the
safeload slots (`engine/tests/tcp_transport.rs`) checks the exact frames and that parameter RAM ends
up with the new words (one transfer per batch); the USBi payloads are checked against the
capture-verified `WriteRegister` framing; and the editor was driven end to end against a mock
SigmaTCP board (a Live gain drag sent one 5-slot batch + `0x081C = 003C`; with the toggle off, the
original direct write). **Not yet run on a real ADAU1701**: whether a given USBi clone or board
behaves needs hardware — if live edits misbehave, switch the toggle off to fall back to direct
writes.

## Live readback / meters (Simulation only for now)

A top-bar **📊 Meters** toggle (next to **🔴 Live**) turns on live readback: while it is on **and a
device is present**, a background thread polls the running DSP's *readback points* at ~25 Hz,
decodes them, and shows live values on the schematic (a level/ratio bar + number on the relevant
output pins, and a live ratio + active flag in the limiter editor).

**Meters don't work on a real board yet; they work in Simulation only.** See
[internals/LIVE-READBACK-PLAN.md](internals/LIVE-READBACK-PLAN.md) for the findings and the plan.

### What's polled, and why it doesn't work on the 1701

Each readback point is the address of a cell's **data** slot, and the meter reads **parameter RAM**
(`0x0000..0x03FF`) at that address over the `0xB3`/`0xB4` control-port read. That assumes the DSP's
data RAM is the control-port-readable parameter RAM, and it isn't:

- The datasheet's RAM map lists only parameter RAM (`0x0000..0x03FF`) and program RAM
  (`0x0400..0x07FF`) as readable; the 2k-word data RAM can't be addressed from the control port.
- Data RAM is addressed circularly (its base moves every sample), so even a readable fixed address
  wouldn't hold a stable value.
- On a board, each meter therefore shows whatever **coefficient** has the same number.
- The simulator hides this: `SimDevice::read_words` serves **data** RAM at the address
  (`Sim::read_data`), so meters look right in Simulation and in the tests.

The chip's way, which SigmaStudio uses, is the two **data-capture registers** (`0x081A`, `0x081B`):
the host writes a program step and a core register (MAC output, accumulator feedback, multiplier
inputs), the DSP latches that value every sample, and the host reads it back (5.19). The
`#write_trap_file` directive some detector templates carry is how SigmaStudio's readback cells mark
the instruction to capture. Moving the meters to the capture registers is planned, not implemented.

### Readback points (engine)

`CompiledProgram` carries a `readback: Vec<ReadbackPoint>`, populated during `compile_ic` for the
readback-capable cells present. Each `ReadbackPoint { label, cell_id, cell_type, pin, addr, kind }`
records the param-RAM `addr` (0..1023) to poll and a `ReadbackKind` (`Signal` = level, `Ratio`,
`Flag`). The k-th readable output pin's value lands in that cell's k-th `_out` data slot, which the
compiler resolves to `addr`. Accessors: `readback_points()`, `readback_addrs()` (the batch for
`Usbi::read_words`), and `decode_readback(word) -> f64` (5.23 → real; flags are 0.0 / non-zero).

Currently modelled readback cells (deliberately explicit — only confirmed semantics):

| Cell | Readable output pin(s) | Kind |
|------|------------------------|------|
| `limiterAlg` | pin 2 "Limiter Ratio", pin 3 "Limiter Active Flag" | Ratio, Flag |
| `ReadBackAlg` | pin 1 (input pass-through tap) | Signal |

Detector families (`SingleBandLevelDet`, `MonoEnvelope*`, RMS/Peak, …) also store readable dB/level
values in **named** data slots (not a plain `_out` pin), and are not yet placeable/wired in the
editor, so they are intentionally not listed — they would simply produce no readback points, never a
wrong one. Adding a tap for them is a table entry in `compile::readback_out_pins` once they're wired.

### Poll rate + read framing

The poll runs at ~25 Hz (`METER_INTERVAL` = 40 ms) — smooth for a level/ratio indicator without
hammering the bus or starving live pushes. Reads use `Usbi::read_words(&[u16]) -> Vec<[u8;4]>`, which
issues one 4-byte `0xB3`/`0xB4` read per address (readback taps are non-contiguous param slots in
general), reusing the verified `read_register` framing.

### Shared-handle serialization (one USBi, three consumers)

Live-tuning **writes**, one-shot flashes, and readback **reads** all drive the one USBi. Opening /
claiming it from two threads at once fails, so **all** device access is serialized through a single
persistent, mutex-guarded handle: `Arc<Mutex<Option<Usbi>>>` (editor `SharedUsbi` / `with_device`).
It is opened lazily on first use, reused by every path, and dropped when the hotplug watcher reports
the device Absent (so the next access re-opens on re-plug). `with_device` also drops the handle on
any error that may mean the link is gone (`DeviceError::keeps_link` is false: not a read-back
mismatch, a cancel or an oversized EEPROM image), so a transient failure self-heals. Each meter poll iteration locks the handle only for its short read
batch and releases it (sleeping between iterations), so live-tuning pushes still get the bus. Meters
polling is gated on **Present + Meters on** and is paused while an explicit full flash owns the bus;
read errors surface once (not spammed) with a longer back-off.

USB is not exercisable in CI: the engine `readback_points`/decode logic is unit-tested (a compiled
In → limiterAlg → Out program exposes the Ratio + Active taps at distinct in-range param addresses;
decode round-trips 5.23), and the meter values are checked end to end only against the simulator.
On hardware the values are wrong for the reason above.

## The two actions

- **Download (live)** — replays the self-boot image as DSP control-port register writes: param RAM,
  program RAM, then the config/core-control registers that start the core. Non-persistent (lost on
  power-cycle). This is the **confirmed-useful** path.
- **Write EEPROM** — writes the self-boot image (`CompiledProgram::eeprom_image`, SigmaStudio's own
  layout, below) to the external self-boot EEPROM so the DSP boots the program on power-up.
  Persistent. Two-step in the UI (click **Write EEPROM**, then **Confirm EEPROM ⚠** within 5 s; any
  document edit also disarms it). Framing verified from a SigmaStudio USB capture (see "Framing"
  below).

Both compile the current schematic first. While one runs, the Device area shows a progress bar and
that action's button becomes **Cancel**; Live, Meters, the other action and the Monitor's device
reads wait for it.

- Cancelling a **download** stops before the next block (status *"Download cancelled — DSP stopped;
  download again"*; the Live baseline is dropped). With the hardware registers left out of the
  download the core isn't stopped first, so a cancel partway leaves it running on partly
  overwritten RAM, and the status says so. A cancel before the first block leaves the previous
  program running.
- Cancelling an **EEPROM write** asks first (*"Stop writing? The EEPROM will be left incomplete and
  the board won't self-boot until it is rewritten."*) and stops before the next page.
- An EEPROM write that fails or is cancelled after its first byte leaves **⚠ EEPROM incomplete** in
  the Device area (hover for the advice: rewrite before a power cycle) until the next successful
  write. A refusal before writing (image too large) leaves the EEPROM as it was.
- Closing the window during a transfer is refused with *"A transfer is in progress"*: **Close when
  finished** (then the unsaved-changes prompt as usual; if the transfer fails, the window stays
  open to show why), **Stop and close** (for an EEPROM write, with the warning above), **Keep
  working**.

Engine side, `device::Transfer` carries a `progress(done, total)` callback and a cancel flag into
`Device::download_live_tracked` / `write_eeprom_tracked` (USBi, SigmaTCP, simulator; the `*_with`
forms pass none). A cancel returns a distinct `Cancelled` error. Download progress counts written
bytes; EEPROM progress counts written then read-back bytes (total = 2 × image).

## Self-boot image layout (same as SigmaStudio)

`CompiledProgram::eeprom_image` / `download::eeprom_image` reproduce a reference board's EEPROM
image written by SigmaStudio (`testdata/e2prom.bin` in the adau-editor-re repo) **byte for byte**
(`engine/tests/eeprom_image.rs` compiles the imported reference 2.1 project). Offsets below are that
image's:

| Offset | Message | Meaning |
|---|---|---|
| `0x0000` | write `0x081C` = `0x0058` | core control: stopped (CR = 0), bit 6 set; = running value without CR/IST, plus bit 6 |
| `0x0008` | 18 × `0x03` | no-ops: pad so the next block's data starts on a 32-byte page |
| `0x001A` | write `0x0800`, 32 bytes | interface registers 0–7 (zero unless set in the Hardware panel) |
| `0x0040` | write `0x0000`, `coeff_used` words | parameter RAM |
| `0x0212` | write `0x0400`, `program_len()` words | program RAM, **trimmed** to the used words (266 in the reference image) |
| `0x074A` | 12 writes `0x081C..0x0827`, then `0x081C` | control registers one by one, then core run |
| `0x07B2` | `0x06` | end, wait for write-back |

Message types are SigmaStudio's own (`ADICtrls.E2PromMessage`: End 0, Nop 3, MultiWriteBack 4,
FallingEdge 5, WaitWriteBack 6; write 1, delay 2), which match the ADAU1701 datasheet's self-boot
message table. Why the 32-byte alignment: the DSP's write-back feature writes the interface
registers back into the EEPROM at that block, and an EEPROM page write can't cross a page.
`program_len()` = the instructions the cells emitted (and at least up to the last non-NOP word);
for the reference image both are 266. `download::decode_blocks` skips no-ops and stops at any end message, so
verification and replay read these images (and a full EEPROM dump) too.

The **live download keeps writing all 1024 program words**: there is no reset in between, and a
shorter program must overwrite the tail of a longer one still in RAM. A self-boot starts from a
reset chip, which is what SigmaStudio's trimmed image relies on. The EEPROM image always configures
and starts the chip; the Hardware panel's "emit registers" toggle only affects the live download.

**Write safety.** An image larger than the configured EEPROM (`eeprom_size`, default 8 KB = 24C64;
**Device ▸ Connection… ▸ Self-boot EEPROM ▸ Size**, saved as `device.eeprom_size`) is refused
before anything is written (the address used to wrap and overwrite the start). Choosing a size fills
in the usual **Page size** and **Address** width for that 24Cxx chip (below); both can be changed to
match the actual part's datasheet (`device.eeprom_page_size`, `device.eeprom_addr_bytes`). A page
size bigger than the chip's corrupts the image; a smaller one always works, only slower, so 16 bytes
is the safe choice when the part is unknown. Over the network only the page size applies: the
bridge sends the address itself. The 24C16's 1-byte addressing, with the block in the I2C address,
is checked against an emulated chip only, not yet on hardware. After writing, the WHOLE
image is read back: a difference is an error naming the first differing byte offset; a programmer
that can't read the EEPROM at all (the first read fails) gives "written, unverified".

## The protocol

The USBi enumerates at USB **VID `0x0456`, PID `0x7031`** (vendor class `0xFF`, interface 0). It is
driven entirely by USB **control transfers** on EP0 (no bulk). Vendor requests (`bRequest`):

| bRequest    | Name                 | Dir | bmRequestType | Data phase |
|-------------|----------------------|-----|---------------|------------|
| `178` 0xB2  | WriteRegister        | OUT | `0x40`        | `[i2c_addr]?, reg_hi, reg_lo, data…` |
| `179` 0xB3  | ReadRegister         | OUT | `0x40`        | `[i2c_addr]?, reg_hi, reg_lo` (select) |
| `180` 0xB4  | ReadRegisterResponse | IN  | `0xC0`        | returns N bytes read |
| `181` 0xB5  | ack / I2C status (after 0xB2, 0xB3) | IN | `0xC0` | 1 byte: `0x01` = ACK, `3` = nobody answered |
| `182` 0xB6  | ack (after 0xB4)     | IN  | `0xC0`        | 1 byte, same status |

**The ack byte is the I2C status (MEASURED).** In the SigmaStudio capture (board attached) it's
`0x01`. A real dongle with **nothing on its bus** answers `3`, and then: writes of ≤ 64 bytes
complete normally, larger writes stall until the timeout (the firmware stops taking EP0 packets),
and an `0xB4` response never comes (timeout). So every write and read-select checks it: any status
other than `0x01` → `UsbiError::Nack` ("USBi works, but no I2C device answered at 0x34 …"),
immediately, even when the write itself timed out (otherwise a board-less Download times out and a
board-less EEPROM write reports "written, unverified"). The check lives in the shared protocol code,
so it applies over every transport (nusb and, on Windows, CyUSB.sys). A clone that doesn't implement
the request is tolerated, and the SPI framing (`include_i2c_addr`) isn't checked. Measured on a
genuine-looking dongle (`Analog Devices` / `USBi`, comes up directly as `0456:7031`, firmware in its
own EEPROM) without a board. `cargo run --example usbi_probe` prints the raw transfers and status
bytes (nusb only). Whether a NACK *with* a board (e.g. a wrong address) is also `3` hasn't been
checked.

`reg` is the 16-bit ADAU1701 control-port sub-address, **big-endian**; the DSP auto-increments per
word as data streams. Word sizes: param RAM = 4 bytes (addresses `< 0x0400`), program RAM = 5 bytes
(`0x0400..0x0800`), registers = 1 byte. Large payloads are chunked on word boundaries (< 1 KiB per
transfer) and `reg` is advanced by the number of words written.

No FX2 firmware download is performed for a device already at `0x7031`. If the device is instead in
a bootloader / raw-Cypress state (`0x0456:0x7030` or `0x04b4:0x8613`), the tool surfaces a clear
"device in bootloader state — firmware download not implemented" error rather than attempting it.

(The target I2C device address is carried in `wValue`, not the data phase — see the capture-verified
"Framing" section below. The `[i2c_addr]?` in the table above is the optional in-payload form used
only by SPI-clone framing, `include_i2c_addr = true`.)

## Configuration (`UsbiConfig`)

| Field | Default | Meaning |
|-------|---------|---------|
| `vid` / `pid` | `0x0456` / `0x7031` | USBi USB ids (clones may differ) |
| `i2c_addr_dsp` | `0x34` | ADAU1701 control-port 7-bit I2C address (in `wValue`; live-download target) |
| `i2c_addr_eeprom` | `0x50` | self-boot EEPROM 7-bit I2C address (`0xA0 >> 1`, the usual 24LCxx) |
| `include_i2c_addr` | `false` | prepend the addr byte to the DATA phase (Kezii SPI clones). Default false — our USBi carries the address in `wValue` (per capture) |
| `eeprom_addr_bytes` | `2` | EEPROM internal-address width (24LC16 = 1, the block going in the I2C address; 24LC32/64/128/256 = 2) |
| `eeprom_page_size` | `64` | EEPROM page size for chunked writes (62 data + 2 addr per transfer) |
| `eeprom_write_delay` | `6 ms` | delay after each EEPROM page (24LCxx tWR ≈ 5 ms) |
| `timeout` | `1 s` | control-transfer timeout |
| `eeprom_size` | `8192` | EEPROM capacity in bytes (24C64); a larger image is refused |

`UsbiConfig::with_eeprom_size` (and `TcpConfig::with_eeprom_size` for the page size) sets the
address width and page size from the capacity, as choosing a size in the editor does: 2 KB (24C16)
= 1 byte and 16-byte pages, 4 KB (24C32) = 2 bytes and 32-byte pages, 8 KB and up = 2 bytes and
64-byte pages. Many 24C64 parts have 32-byte pages: set the page size to match.

## Linux setup (nusb, permissions)

`nusb` talks to the kernel usbfs directly — no `libusb`, no build-time system dependency. But
unprivileged access to a raw USB device needs a udev rule. The repository (and the Linux release
archive) ships one, [`packaging/linux/70-adau-usbi.rules`](../packaging/linux/70-adau-usbi.rules),
covering `0456:7030` (genuine USBi before its firmware is loaded) and `0456:7031` (after the
firmware load, and most clones). It uses `TAG+="uaccess"`, so only the user logged in at the seat
gets access, rather than a world-writable `MODE="0666"`. Install it once:

```sh
sudo install -Dm644 packaging/linux/70-adau-usbi.rules /etc/udev/rules.d/70-adau-usbi.rules
sudo udevadm control --reload && sudo udevadm trigger
```

Then re-plug the device. (The `70-` prefix matters: `uaccess` tags must be set before systemd's
`73-seat-late.rules`.)

Without this, `find()` returns a `Permission` error and the editor shows a udev hint. For a clone
with a different VID/PID, copy a line of the rule with its IDs and set `UsbiConfig::vid/pid`
accordingly.

## Windows setup

> **Experimental.** The Windows transports are built for `x86_64-pc-windows-gnu` and their logic is
> unit-tested. The **Device ▸ USBi Driver** switch (WinUSB ⇄ SigmaStudio's driver) has been
> tested on real Windows; the CyUSB.sys direct path
> and the transfers themselves are not yet tested on real Windows.

The editor reaches the USBi through one of two Windows drivers. It tries them in this order:

1. **SigmaStudio's driver (Cypress CyUSB.sys).** If SigmaStudio is installed, its driver is
   already bound to the USBi and nothing else is needed: no driver switch, and SigmaStudio keeps
   working. The editor talks to CyUSB.sys the way SigmaStudio's own `CyUSB.dll` does
   (`engine/src/cyusb.rs`):
   - It finds the device through the driver's interface GUID
     `{AE18AA60-7F6A-11D4-97DD-00010229B959}`.
   - It sends each control transfer as an `IOCTL_ADAPT_SEND_EP0_CONTROL_TRANSFER`.
   - The vendor requests on the wire, including the I2C status check, are the ones in
     [The protocol](#the-protocol).

   The top bar shows **USBi (SigmaStudio driver)**.
2. **WinUSB.** Without SigmaStudio's driver, bind Windows' own WinUSB driver once with
   **Device ▸ USBi Driver ▸ Use WinUSB** (below). The top bar then shows **USBi (WinUSB)**, and
   SigmaStudio can't use the USBi until you switch back.

The USBi doesn't ask Windows for WinUSB itself: it has no Microsoft OS descriptors (checked on a
real dongle: string `0xEE` is invalid and there's no BOS), so with SigmaStudio installed it gets
ADI's driver, and without it no driver at all.

If the USBi is visible but neither driver can open it, the error hint depends on what's found
(`usb_driver::open_hint`): no driver and SigmaStudio's installed → **Use SigmaStudio's driver**; no
driver and SigmaStudio's not installed → install SigmaStudio or **Use WinUSB**; SigmaStudio's driver
bound but unreachable → close SigmaStudio, else **Use WinUSB**; WinUSB bound → replug.

### Device ▸ USBi Driver

Shows what's bound to the USBi and whether SigmaStudio's driver is installed, and switches between
the two (`editor/src/usb_driver.rs`). With SigmaStudio's driver bound the menu says so: switching is
unnecessary.

- **Use WinUSB**: the program equivalent of Device Manager ▸ Update driver ▸ Browse ▸ Let me pick ▸
  Universal Serial Bus devices ▸ *WinUsb Device*. The device's setup class is set to USBDevice,
  Windows' own Microsoft-signed `%WINDIR%\INF\winusb.inf` is offered as a class driver
  (`DI_ENUMSINGLEINF` + `DI_FLAGSEX_ALLOWEXCLUDEDDRVS`), and `DiInstallDevice` installs it. No
  self-signed driver package is involved.
- **Use SigmaStudio's driver**: installs the best compatible driver for `USB\VID_0456&PID_7031` from
  the driver store that isn't Microsoft's or a libwdi WinUSB package (Analog Devices preferred, then
  the newest). Disabled when SigmaStudio's driver isn't installed.

Both need administrator rights: the editor relaunches itself elevated (`runas`, the UAC prompt is
the confirmation) as `adau-editor.exe --usbi-driver winusb|vendor <result file>`, which switches
the driver, writes its result and exits without a window. The editor releases the dongle first.
`adau-editor.exe --usbi-driver status` prints what's bound (no admin needed), useful for diagnostics.

Like Device Manager's "Let me pick", the WinUSB choice applies to the USBi's device instance, i.e.
the USB port it's in (the dongle has no serial number). On another port Windows picks its default
again, so switch again there. Only `7031` is switched, so a genuine USBi's firmware loader (`7030`)
stays on ADI's driver.

The switch is tested on real Windows. Under Wine (which
passes a real USBi through) enumeration, `status`, the class change and the driver-list search run,
and both directions fail cleanly (Wine has no `winusb.inf` or ADI driver). If the switch fails on
your Windows PC, [Zadig](https://zadig.akeo.ie/) does the same job: **Options ▸
List All Devices**, pick the USBi (`0456:7031`), choose **WinUSB** and click **Replace Driver**.
Device Manager ▸ Roll Back Driver undoes it.

### Sharing with SigmaStudio

With SigmaStudio's driver, both programs can be installed and used, but **not at the same time**:
one program at a time should own the USBi. CyUSB.sys lets two programs open it, and their request
pairs (select register, then read) would interleave and corrupt each other's reads. Close
SigmaStudio (or at least its link to the board) before you press Download, Live or Meters, and the
other way round. The editor releases the device whenever Live, Meters and transfers are all off.

### Genuine USBi vs clones

- A genuine ADI USBi first enumerates as `0456:7030`, an unprogrammed Cypress FX2. CyUSB.sys
  loads its firmware, and it comes back as `0456:7031`. Meanwhile the top bar says **loading
  firmware…**. If it stays there, plug the USBi in once while SigmaStudio is running.
- Most clones boot straight into `0456:7031` from their own EEPROM. They work with either driver.
- A clone with other USB IDs needs `UsbiConfig::vid/pid` set; the driver switch only handles
  `0456:7031`, so use Zadig for other IDs.

## Framing — VERIFIED from a SigmaStudio USB capture

A `usbmon` capture of SigmaStudio driving an I2C USBi into an ADAU1701 board pinned the
exact on-wire framing for both a live DSP download and an EEPROM write:

- **WriteRegister `0xB2`**: control-OUT, `bmRequestType=0x40`, `wValue` = the target **7-bit** I2C
  address, `wIndex` = `0x0100` (constant), data phase = `[reg_hi, reg_lo, data…]` (the I2C address
  is in `wValue`, **not** in the data). DSP control port = **`0x34`**; boot EEPROM = **`0x50`**
  (`0xA0 >> 1`).
- **Ack `0xB5`**: after *every* write, a control-IN read of 1 byte (`bmRequestType=0xC0`,
  `wValue` = address, `wIndex` = 0). Its byte is the I2C status (see [The protocol](#the-protocol)).
- **DSP live download**: registers auto-increment by whole words per burst (param RAM 4-byte words
  `<0x0400`, program RAM 5-byte words `0x0400..0x0800`); we replay `boot_image()`'s `(addr, data)`
  blocks in order.
- **EEPROM write**: 2-byte big-endian internal address, **64-byte pages**, ≤62 data bytes per
  transfer (a 64-byte data phase minus 2 address bytes) — a full page goes out as **62 + 2** bytes,
  with a short delay between pages.

These are encoded in `UsbiConfig`'s defaults and in the two isolated payload builders
`build_write_payload` / `build_eeprom_payload`. `include_i2c_addr` (default `false`) can instead
prepend the address byte in-band for a Kezii-style single-device SPI clone.

## What still needs on-hardware confirmation

- The clone enumerates at `0456:7031` (else set `UsbiConfig::vid/pid`, or it is in a bootloader
  state, which we deliberately don't firmware-download).
- First-run sanity: `download_live()` read-back-verifies the first word of each block; `write_eeprom()`
  reads the whole image back (32-byte `0xB3`/`0xB4` reads with the 2-byte EEPROM address — that read
  framing is NOT capture-verified, so a clone that reads differently shows a verify error or
  "unverified"). Do a live download first and confirm audio/behaviour before relying on a
  persistent EEPROM flash.
- Our EEPROM image is byte-identical to SigmaStudio's for a reference project, but has not been written by this
  tool to a board and power-cycled yet. Also unconfirmed: SigmaStudio's handling of a non-default
  core-control value in the first write (we keep the running value's rate/mute bits), and of
  non-zero interface registers.

### Re-capturing (if a different clone/board differs)

`sudo modprobe usbmon`, capture the USBi's bus (`sudo tshark -i usbmonN -w cap.pcapng`), drive a
SigmaStudio download/EEPROM-write, and compare the `0xB2` `SETUP`+`DATA` stages to what
`build_write_payload` / `build_eeprom_payload` produce; adjust those two functions if needed.

## TCP/IP (SigmaTCP) transport

Engine module: `engine/src/tcp.rs` (client), `engine/src/device.rs` (`Device` trait over USBi + TCP,
`Connection`). Editor: **Device ▸ Connection…** (USBi, or host + port + framing), remembered in
`ui.txt` (`device.transport/host/port/framing`). The indicator shows `TCP host:port: connected /
ready / unreachable / not connected`.

The protocol is SigmaStudio 4.7's own "TCPIP" channel, as implemented by its `TCPIP.dll` (analysed
for interoperability): the `TCPIP1701`
channel and its `ADAU1701EB_TCPIP` driver, and the `ADAU145xEB_TCPIP` drivers. SigmaStudio is the
**client**; the board runs the server. Default port **8086**. All integers big-endian.

### Frames

Two framings exist; pick the one your server speaks (**Framing** in the connection window).

| | Classic (SigmaStudio ADAU1701 driver) | Extended (SigmaStudio ADAU145x driver, HiFiBerry SigmaTCP) |
|---|---|---|
| Write | `09 SL CH LL LL CA NN NN AA AA` + data | `09 SL CH LL LL LL LL CA NN NN NN NN AA AA` + data |
| Read request | `0A 00 08 CA NN NN AA AA` | `0A 00 00 00 0E CA NN NN NN NN AA AA 00 00` |
| Read reply | `0B xx xx ST` + data | `0B xx xx xx 0E CA NN NN NN NN AA AA ST xx` + data |
| Delay | `04 µs` | `04 µs` |

`SL` safeload flag (0 = direct write; 1 = "safeload this", see below), `CH` channel (the IC's
position on SigmaStudio's channel, 0), `LL` total frame length (header + data), `CA` chip address,
`NN` data length, `AA` start address (control-port register, auto-incrementing per word: 4-byte
param words, 5-byte program words), `ST` status (0 = OK). Writes are split so a frame stays within
the buffer size (SigmaStudio default 1500 bytes) on whole words.

On connect, SigmaStudio sends an 11-byte packet `1B 00 40 06 00 01 01 01 00 00 01`
(`RegisterASAPConnection`). The editor sends it in Classic mode only: HiFiBerry's server reads at
least 14 bytes before parsing, so it would swallow it together with the next frame.

What was verified, and against what:
- **Classic write / read request / delay / registration** — byte-for-byte from SigmaStudio's
  `ADAU1701EB_TCPIP` (`WriteData`, `ReadData`, `WriteWait`) and `TCPIP1701.RegisterASAPConnection`.
- **Classic read reply** — SigmaStudio's 1701 driver never actually receives it (its `Read` checks an
  unfilled buffer: `[0] == 0x0B`, status at `[3]`, data from `[4]`); we implement exactly that layout.
- **Extended frames and reply** — from SigmaStudio's `ADAU1452EB_TCPIP` (`Flush` receives
  `14 + len` bytes; status at `[12]`, data from `[14]`) and cross-checked against HiFiBerry's
  open-source server/client (`hifiberrydsp/server/sigmatcp.py`: `HEADER_SIZE = 14`, read request
  length at `[1..5]`, data length `[6..10]`, address `[10..12]`; `_response_packet`).
- Unit tests pin every frame (`engine/src/tcp.rs`); `engine/tests/tcp_transport.rs` runs Download,
  live pushes, read-back and an EEPROM write against an in-process mock server (both framings).
  Not yet run against real bridge firmware.

### Chip addresses

The chip address byte is the 8-bit I²C write address, as SigmaStudio shows it: **`0x68`** for the
ADAU1701 (7-bit `0x34`), **`0xA0`** for the self-boot EEPROM (7-bit `0x50`). (The USBi path uses
the 7-bit forms in `wValue`.)

### What the editor sends

- **Download (live)**: the boot image replayed as DSP writes (`CA = 0x68`): core stop, parameter
  RAM, program RAM, the hardware register block, core run — then one read per RAM block to verify
  (skipped if the server doesn't answer reads). Same sequence as over the USBi.
- **Live**: changed parameter words only. With safeload on (default) they go out as plain writes to
  the safeload registers (`0x0810`–`0x0819`, then `0x081C`; see "Safeload" above), which works
  through any server that forwards writes. With **Board performs safeload** ticked in the connection
  window they go out instead as SigmaStudio's TCP drivers send them: writes to the parameter
  addresses with `SL = 1`, leaving the safeload to the board, one frame per safeload batch (so a
  board that safeloads each frame never splits a filter); a batch whose addresses aren't
  consecutive can't be one frame and goes through the safeload registers instead. With safeload
  off: direct writes, consecutive addresses coalesced into one frame.
- **Re-opened connections**: a bridge may reset the DSP when its client disconnects (reloading its
  stored image, say). Each stream has its own id (`SigmaTcp::link_id`); when Live finds the
  connection was re-opened since its baseline was set, it downloads the design again instead of
  sending a difference against RAM contents it can no longer vouch for.
- **Meters / Analyze / Monitor**: reads (`0x0A`) of parameter / program RAM.
- **Write EEPROM**: the self-boot image as writes to `CA = 0xA0`, where `AA` is the EEPROM byte
  address; frames never cross a 64-byte page. Then a read-back of the whole image (≤ 256-byte reads).
- After any I/O error or timeout (or a malformed reply) the client drops the connection and
  reconnects on the next request, so a reply that arrives late is never taken as the answer to the
  next read (`engine/tests/tcp_transport.rs`, `late_reply_does_not_desync_the_stream`).
- SigmaStudio's TCP "halt" writes register `0x1052`, which isn't an ADAU1701 register (it looks
  copied from another part); the editor stops/starts the core through `0x081C` inside the boot
  image instead.

### Recommended bridge firmware pattern

- Accept one client on port 8086; parse frames by command byte and length.
- `CA = 0x68` writes/reads → I²C to the DSP (7-bit `0x34`), register address first, then data.
- `CA = 0xA0` writes → **persist**: either forward to a real EEPROM (honouring its page write time),
  or keep the bytes as the boot image in the bridge's own flash and replay them to the DSP at
  power-up (the image is the ADAU1701 self-boot format; `download::decode_blocks` documents it).
  Answer `CA = 0xA0` reads from the stored copy so the editor can verify.
- Reply to every read with the framing's reply header, status 0 on success.
- Writes with `SL = 1` (only sent if the user ticks **Board performs safeload**): parameter words to
  load glitch-free, at most five per frame, each frame one batch that must be applied in one
  transfer. Either do the safeload yourself (the frame's words through `0x0810`–`0x0819`, then the
  IST bit of `0x081C`, as above; don't re-split the frame) or simply write them directly.
