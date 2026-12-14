# Flashing the ADAU1701 over the ADI "USBi" (and clones)

adau-editor sends a compiled program to an ADAU1701 board through the Analog Devices **USBi**
programmer or a clone, in pure Rust (no Wine, no ADI toolchain). USB access is through
[`nusb`](https://docs.rs/nusb), so Linux needs no C USB library.

- **Engine**: `engine/src/usbi.rs`; both transports implement `sigma100::device::Device`.
- **Editor**: the **Device** area on the right of the top bar; **Device ▸ Connection…** picks the
  transport.
- **Network**: the same actions over SigmaStudio's TCP/IP protocol, for boards with a Wi-Fi or
  Ethernet bridge (e.g. an ESP32): see [TCP/IP (SigmaTCP) transport](#tcpip-sigmatcp-transport).

## The two actions

| Action | What it does | Persistent |
|---|---|---|
| **Download (live)** | Replays the boot image as control-port writes: param RAM, program RAM, then the config / core-control registers that start the core | No (lost at power-off) |
| **Write EEPROM** | Writes the self-boot image (`CompiledProgram::eeprom_image`, [SigmaStudio's layout](#self-boot-image-layout-same-as-sigmastudio)) to the self-boot EEPROM | Yes |

- **Both**: compile the current schematic first.
- **Write EEPROM**: two steps, **Write EEPROM** then **Confirm EEPROM ⚠** within 5 s; any document
  edit disarms it.
- **While one runs**: a progress bar; its button becomes **Cancel**; Live, the other action and
  the Monitor's reads wait.

Cancelling and closing:

- **Cancel a download**: stops before the next block ("Download cancelled, DSP stopped"), Live
  baseline dropped.
  - With the hardware registers left out of the download, the core isn't stopped first: a cancel
    partway leaves it running on partly overwritten RAM (the status says so).
  - Before the first block: the previous program keeps running.
- **Cancel an EEPROM write**: asks first (the board won't self-boot until rewritten), stops before the
  next page.
- **⚠ EEPROM incomplete**: shown in the Device area after a write that failed or was cancelled after
  its first byte, until the next successful write. A refusal before writing (image too large) leaves
  the EEPROM untouched.
- **Closing the window mid-transfer**: "A transfer is in progress" with **Close when finished** (window
  stays open if the transfer fails), **Stop and close** (with the EEPROM warning), **Keep working**.

Engine: `device::Transfer` carries a `progress(done, total)` callback and a cancel flag into
`Device::download_live_tracked` / `write_eeprom_tracked`; a cancel returns `Cancelled`. Download
progress counts written bytes; EEPROM progress counts written then read-back bytes (total = 2 ×
image).

## Live tuning

The top-bar **Live** toggle pushes only the changed coefficients to the running DSP's parameter RAM:
no re-download, no audio stop. **Live never changes topology.**

- **Download (live)** is the only way to load a program. It always recompiles first and, on
  success, becomes the Live baseline (nodes get a green border and corner dot).
- **Enabling Live**: only when the current graph is the one on the device (just downloaded, or found
  by [program read-back](#detecting-whats-already-flashed-program-read-back)); otherwise *"Press
  Download (live) first."*
- **Topology change while Live is on** (add, remove or rewire a node, grow a repeater) or a compile
  error: Live switches itself off ("topology changed"); download the new program, then re-enable.
- **Unplugging the device**: drops the baseline and turns Live off.

How a push works (editor `App::live_tick`, engine `CompiledProgram::param_diff`):

- **Detection**: each frame the editor recompiles (sub-millisecond) and hashes program + encoded
  params.
- **Debounce**: pushes after 50 ms of quiet (`LIVE_DEBOUNCE`), so a slider drag is one write.
- **Diff**: only the parameter words whose 5.23 encoding changed; consecutive addresses go as one
  burst. Edits made while Live was off go out on the first tick after enabling.
- **Topology guard**: different opcodes or `spi_map` layout turns Live off; Live never downloads.
- **Threading**: a worker thread; a change during a push is held and sent after it.
- **Gating**: device `Present` and no Download / EEPROM write running. Indicator: `connected … ·
  live` (`· live ●` while a push is on the wire).

### Detecting what's already flashed (program read-back)

Once per connection the editor reads the DSP's program RAM back and compares it with the current
compile, so a matching board needs no re-download.

- **Read**: `Usbi::read_program_words(1024)`, chunked `0xB3`/`0xB4` reads from `PROGRAM_RAM` `0x0400`,
  off the UI thread.
- **Compare**: `CompiledProgram::matches_device_program`, re-checked only when the topology changes.
- **On a match**: the running program becomes the Live baseline, so Live is available at once
  ("Device is already running this program").
- **Not yet confirmed on hardware**: param-RAM reads work on a board (Monitor), program-RAM read-back
  over USBi clones doesn't yet. A clone that can't do it gets a clean "clone may not support program
  read-back … Download to be sure"; just Download.

### Safeload (glitch-free) vs direct writes

Live uses the ADAU1701 **safeload** registers by default (**Device ▸ Glitch-free live tuning
(safeload)**, saved as `live.direct_writes` in `ui.txt`). A direct write lands word by word while
the program runs, so a biquad can briefly mix old and new coefficients (a click or short
instability). Safeload stages up to five words, which the DSP copies together between program
passes, within one audio frame. Full downloads are unaffected.

Registers (`engine/src/safeload.rs`, `Device::safeload_param_words`):

| Register | Address | Bytes | Written as |
|---|---|---|---|
| Safeload data 0–4 | `0x0810`–`0x0814` | 5 | `[00, w3, w2, w1, w0]`: the 4-byte 5.23 word, zero-extended |
| Safeload address 0–4 | `0x0815`–`0x0819` | 2 | target parameter RAM address, big-endian |
| DSP core control | `0x081C` | 2 | the running core value with **IST** (`0x0020`) set |

- **Sequence per batch of ≤ 5 words**: slot `i` data, slot `i` address, …, then one core-control
  write with IST.
- **Core value**: the last download's (`HardwareConfig::core_control`, default `0x001C`, so `0x003C`
  with IST); other bits kept.
- **Batches never split a filter** (`safeload::Groups`): coefficients of one accumulator chain (a
  biquad's B0…A2, a crossover stage) go in one transfer; only a group of more than five changed
  words (a wide mixer) is split, in address order. A split biquad can run unstable (full-scale noise)
  between two transfers (~0.4 ms each over 400 kHz I2C).
- **Test**: `engine/tests/safeload_batches.rs` (gain change + low-pass 5 kHz → 50 Hz in the
  simulator: clips when cut in address order, clean when grouped).
- **Slots**: only those written since the last transfer are copied; IST clears itself.
- **No wait between batches** (SigmaStudio inserts none): a transfer completes within one LRCLK (21 µs
  at 48 kHz), shorter than any control-port write.

Sources:

- **SigmaStudio's ADAU1701 driver** (`Sigma100.dll`), analysed for interoperability: `SpiSpecMap100`
  (`SafeLoadDataRegisters` 2064–2068 × 5 bytes, `SafeLoadAddressRegisters` 2069–2073 × 2 bytes,
  `CoreRegister` 2076); `Sigma100EB_USBi.WriteSafeLoad` (data slot then address slot, batches of 5,
  `[0, w…]`); `CoreForceSafeloadBit` (last core value with `0x20` ORed into its low byte).
- **ADAU1701 datasheet** (Rev. C): Table 38 (slot ↔ register), the IST bit ("only those registers that
  have been written since the last safeload event are transferred", "guaranteed to occur within one
  LRCLK period"), the 1019-cycle program limit leaving safeload 5 cycles (our compiler stops at
  1016).

Verification:

- **Unit tests**: the register plan.
- **TCP mock** (`engine/tests/tcp_transport.rs`): emulates the slots; checks frames and final param
  RAM, one transfer per batch.
- **USBi**: payloads checked against the capture-verified `WriteRegister` framing.
- **Editor against a mock SigmaTCP board**: a Live gain drag sent one 5-slot batch + `0x081C = 003C`;
  toggle off, a direct write.
- **Not yet run on a real ADAU1701.** If live edits misbehave, turn the toggle off (direct writes).

## Live readback / meters (not available yet)

Live meters (level / ratio bars on output pins, the limiter's ratio and active flag) are built but
have no toggle in this release: they can't read a real board yet. Findings and plan:
[internals/LIVE-READBACK-PLAN.md](internals/LIVE-READBACK-PLAN.md).

### Why it doesn't work on the 1701

Each readback point is a cell's **data** slot address, but the meter reads **parameter RAM**
(`0x0000..0x03FF`) at that address (`0xB3`/`0xB4` read).

- **Not readable**: the datasheet lists only parameter RAM (`0x0000..0x03FF`) and program RAM
  (`0x0400..0x07FF`) as readable; data RAM (2k words) isn't on the control port.
- **Not stable**: data RAM is circular (its base moves every sample).
- **Result on a board**: each meter shows the **coefficient** with the same number.
- **Simulator hides it**: `SimDevice::read_words` serves data RAM (`Sim::read_data`).

The fix is the chip's two **data-capture registers** (`0x081A`, `0x081B`), as SigmaStudio uses: the
host selects a program step and core register, the DSP latches it every sample, the host reads it
(5.19). SigmaStudio's readback cells mark the instruction with `#write_trap_file`. Planned, not
implemented.

### Readback points (engine)

`CompiledProgram::readback` (`Vec<ReadbackPoint>`, filled by `compile_ic`):
`ReadbackPoint { label, cell_id, cell_type, pin, addr, kind }`, `kind` = `Signal` (level), `Ratio` or
`Flag`. The k-th readable output pin is the cell's k-th `_out` data slot. Accessors:
`readback_points()`, `readback_addrs()`, `decode_readback(word) -> f64` (5.23; flags 0.0 / non-zero).

| Cell | Readable output pin(s) | Kind |
|------|------------------------|------|
| `limiterAlg` | pin 2 "Limiter Ratio", pin 3 "Limiter Active Flag" | Ratio, Flag |
| `ReadBackAlg` | pin 1 (input pass-through tap) | Signal |

Only confirmed semantics are listed. Detector families (`SingleBandLevelDet`, `MonoEnvelope*`,
RMS / Peak) keep values in named slots and aren't placeable yet, so they produce no readback point
(never a wrong one); adding one is an entry in `compile::readback_out_pins`.

- **Poll**: `METER_INTERVAL` = 40 ms; `Usbi::read_words(&[u16])`, one 4-byte read per address (taps
  aren't contiguous).
- **Shared handle**: Live writes, transfers and meter reads share one lazily opened, mutex-guarded
  device handle (`with_device`). It is dropped when the device goes absent, or on any error that may
  mean the link is gone (`DeviceError::keeps_link` false), and re-opened on next use.
- **Meter polling**: locks the handle only per read batch, so Live pushes still get the bus; paused
  during a transfer; read errors shown once, with a longer back-off.
- **Tests**: decode and readback addresses unit-tested; values checked end to end only against the
  simulator.

## Self-boot image layout (same as SigmaStudio)

`CompiledProgram::eeprom_image` / `download::eeprom_image` reproduce a reference board's EEPROM image
written by SigmaStudio (`testdata/e2prom.bin` in the adau-editor-re repo) **byte for byte**
(`engine/tests/eeprom_image.rs`). Offsets are that image's:

| Offset | Message | Meaning |
|---|---|---|
| `0x0000` | write `0x081C` = `0x0058` | core control: stopped (CR = 0), bit 6 set; = running value without CR/IST, plus bit 6 |
| `0x0008` | 18 × `0x03` | no-ops: pad so the next block's data starts on a 32-byte page |
| `0x001A` | write `0x0800`, 32 bytes | interface registers 0–7 (zero unless set in the Hardware panel) |
| `0x0040` | write `0x0000`, `coeff_used` words | parameter RAM |
| `0x0212` | write `0x0400`, `program_len()` words | program RAM, **trimmed** to the used words (266 in the reference image) |
| `0x074A` | 12 writes `0x081C..0x0827`, then `0x081C` | control registers one by one, then core run |
| `0x07B2` | `0x06` | end, wait for write-back |

- **Message types**: SigmaStudio's `ADICtrls.E2PromMessage` (End 0, write 1, delay 2, Nop 3,
  MultiWriteBack 4, FallingEdge 5, WaitWriteBack 6), matching the datasheet's self-boot table.
- **32-byte alignment**: write-back writes the interface registers back into that block, and an
  EEPROM page write can't cross a page.
- **`program_len()`**: the instructions the cells emitted (at least up to the last non-NOP word).
- **`download::decode_blocks`**: skips no-ops, stops at an end message; reads these images and full
  EEPROM dumps.
- **Live download writes all 1024 program words**: no reset in between, so a shorter program must
  overwrite a longer one's tail. A self-boot starts from reset, which the trimmed image relies on.
- **"Emit registers"** (Hardware panel): affects the live download only; the EEPROM image always
  configures and starts the chip.

Write safety:

- **Size**: an image larger than the EEPROM (`eeprom_size`, default 8 KB = 24C64; **Device ▸
  Connection… ▸ Self-boot EEPROM ▸ Size**, saved as `device.eeprom_size`) is refused before anything
  is written.
- **Page size and address width**: filled in from the size ([table](#configuration-usbiconfig)),
  editable (`device.eeprom_page_size`, `device.eeprom_addr_bytes`). Too big a page corrupts the image;
  smaller is only slower, so 16 bytes is safe for an unknown part. Over the network only the page size
  applies.
- **24C16** (1-byte addressing, block in the I2C address): checked against an emulated chip only, not
  yet on hardware.
- **Verify**: the whole image is read back; a difference names the first differing offset; a
  programmer that can't read at all gives "written, unverified".

## The protocol

The USBi enumerates as **VID `0x0456`, PID `0x7031`** (vendor class `0xFF`, interface 0) and uses only
EP0 **control transfers** (no bulk). Vendor requests:

| bRequest    | Name                 | Dir | bmRequestType | Data phase |
|-------------|----------------------|-----|---------------|------------|
| `178` 0xB2  | WriteRegister        | OUT | `0x40`        | `[i2c_addr]?, reg_hi, reg_lo, data…` |
| `179` 0xB3  | ReadRegister         | OUT | `0x40`        | `[i2c_addr]?, reg_hi, reg_lo` (select) |
| `180` 0xB4  | ReadRegisterResponse | IN  | `0xC0`        | returns N bytes read |
| `181` 0xB5  | ack / I2C status (after 0xB2, 0xB3) | IN | `0xC0` | 1 byte: `0x01` = ACK, `3` = nobody answered |
| `182` 0xB6  | ack (after 0xB4)     | IN  | `0xC0`        | 1 byte, same status |

The target I2C address goes in `wValue` ([Framing](#framing-verified-from-a-sigmastudio-usb-capture));
`[i2c_addr]?` is the in-payload form used only by SPI clones (`include_i2c_addr = true`).

**The ack byte is the I2C status (measured).**

- **Board attached** (SigmaStudio capture): `0x01`.
- **Nothing on the bus** (real dongle, `Analog Devices` / `USBi`, boots directly as `0456:7031`):
  `3`. Writes ≤ 64 bytes complete, larger ones stall until timeout, `0xB4` never answers.
- **Handling**: any status other than `0x01` → `UsbiError::Nack` ("USBi works, but no I2C device
  answered at 0x34 …") at once, even if the write timed out. Shared protocol code, so every transport
  (nusb, CyUSB.sys).
- **Tolerated**: clones without the request; the SPI framing isn't checked.
- **Not yet checked**: whether a NACK *with* a board (e.g. wrong address) is also `3`.
- **Probe**: `cargo run --example usbi_probe` prints the raw transfers and status bytes (nusb only).

Addressing:

- **`reg`**: 16-bit control-port sub-address, **big-endian**; the DSP auto-increments per word.
- **Word sizes**: param RAM 4 bytes (`< 0x0400`), program RAM 5 bytes (`0x0400..0x0800`), registers
  1 byte.
- **Chunking**: on word boundaries, < 1 KiB per transfer, `reg` advanced by the words written.
- **Firmware**: none downloaded. A device in bootloader / raw-Cypress state (`0x0456:0x7030` or
  `0x04b4:0x8613`) gets "device in bootloader state, firmware download not implemented".

## Framing (verified from a SigmaStudio USB capture)

From a `usbmon` capture of SigmaStudio driving an I2C USBi into an ADAU1701 board (live download and
EEPROM write):

- **WriteRegister `0xB2`**: control-OUT, `bmRequestType=0x40`, `wValue` = target **7-bit** I2C
  address, `wIndex` = `0x0100` (constant), data = `[reg_hi, reg_lo, data…]` (address **not** in the
  data). DSP = **`0x34`**, boot EEPROM = **`0x50`** (`0xA0 >> 1`).
- **Ack `0xB5`**: after *every* write, a 1-byte control-IN (`bmRequestType=0xC0`, `wValue` =
  address, `wIndex` = 0), the [I2C status](#the-protocol).
- **DSP live download**: whole-word auto-increment bursts (param 4-byte words `<0x0400`, program
  5-byte words `0x0400..0x0800`); `boot_image()`'s `(addr, data)` blocks replayed in order.
- **EEPROM write**: 2-byte big-endian internal address, **64-byte pages**, ≤ 62 data bytes per
  transfer (a full page goes as **62 + 2**), short delay between pages.

Encoded in `UsbiConfig`'s defaults and the payload builders `build_write_payload` /
`build_eeprom_payload`. `include_i2c_addr` prepends the address in-band for a Kezii-style SPI clone.

## Configuration (`UsbiConfig`)

| Field | Default | Meaning |
|-------|---------|---------|
| `vid` / `pid` | `0x0456` / `0x7031` | USBi USB ids (clones may differ) |
| `i2c_addr_dsp` | `0x34` | ADAU1701 control-port 7-bit I2C address (in `wValue`; live-download target) |
| `i2c_addr_eeprom` | `0x50` | self-boot EEPROM 7-bit I2C address (`0xA0 >> 1`, the usual 24LCxx) |
| `include_i2c_addr` | `false` | prepend the address byte to the data phase (Kezii SPI clones); the USBi uses `wValue` (per capture) |
| `eeprom_addr_bytes` | `2` | EEPROM internal-address width (24LC16 = 1, the block going in the I2C address; 24LC32/64/128/256 = 2) |
| `eeprom_page_size` | `64` | EEPROM page size for chunked writes (62 data + 2 addr per transfer) |
| `eeprom_write_delay` | `6 ms` | delay after each EEPROM page (24LCxx tWR ≈ 5 ms) |
| `timeout` | `1 s` | control-transfer timeout |
| `eeprom_size` | `8192` | EEPROM capacity in bytes (24C64); a larger image is refused |

`UsbiConfig::with_eeprom_size` (and `TcpConfig::with_eeprom_size`, page size only) derive the rest
from the capacity, as the editor does:

| Capacity | Address bytes | Page size |
|---|---|---|
| 2 KB (24C16) | 1 | 16 |
| 4 KB (24C32) | 2 | 32 |
| 8 KB and up | 2 | 64 |

Many 24C64 parts have 32-byte pages: set the page size to match.

## Linux setup (nusb, permissions)

`nusb` uses the kernel's usbfs directly (no `libusb`, no build-time dependency), but unprivileged
access needs a udev rule. The repository and the Linux release archive ship
[`packaging/linux/70-adau-usbi.rules`](../packaging/linux/70-adau-usbi.rules):

- **Covers**: `0456:7030` (genuine USBi before its firmware loads) and `0456:7031` (after, and most
  clones).
- **Access**: `TAG+="uaccess"` (the user at the seat only), not a world-writable `MODE="0666"`.

```sh
sudo install -Dm644 packaging/linux/70-adau-usbi.rules /etc/udev/rules.d/70-adau-usbi.rules
sudo udevadm control --reload && sudo udevadm trigger
```

Then re-plug the device. Keep the `70-` prefix: `uaccess` tags must come before systemd's
`73-seat-late.rules`.

- **Without the rule**: `find()` returns a `Permission` error and the editor shows a udev hint.
- **Clone with other IDs**: copy a rule line with its IDs and set `UsbiConfig::vid/pid`.

## Windows setup

> **Experimental.** Built for `x86_64-pc-windows-gnu` and unit-tested. The **Device ▸ USBi Driver**
> switch is tested on real Windows; the CyUSB.sys path and the transfers themselves are not yet.

The editor tries two drivers, in order:

| | Driver | When | Top bar |
|---|---|---|---|
| 1 | **SigmaStudio's** (Cypress CyUSB.sys) | SigmaStudio installed: already bound, nothing to do, SigmaStudio keeps working | **USBi (SigmaStudio driver)** |
| 2 | **WinUSB** | Without SigmaStudio's driver: bind once with **Device ▸ USBi Driver ▸ Use WinUSB**; SigmaStudio can't use the USBi until you switch back | **USBi (WinUSB)** |

CyUSB.sys is driven as SigmaStudio's `CyUSB.dll` does (`engine/src/cyusb.rs`): device found by the
interface GUID `{AE18AA60-7F6A-11D4-97DD-00010229B959}`, each control transfer sent as an
`IOCTL_ADAPT_SEND_EP0_CONTROL_TRANSFER`, the same [vendor requests](#the-protocol) and I2C status
check.

The USBi never asks Windows for WinUSB: it has no Microsoft OS descriptors (checked on a real dongle:
string `0xEE` invalid, no BOS). With SigmaStudio installed it gets ADI's driver, otherwise none.

If the USBi is visible but neither driver opens it, the hint (`usb_driver::open_hint`) depends on
what's found:

| Bound | SigmaStudio installed | Hint |
|---|---|---|
| nothing | yes | **Use SigmaStudio's driver** |
| nothing | no | install SigmaStudio or **Use WinUSB** |
| SigmaStudio's driver, unreachable | yes | close SigmaStudio, else **Use WinUSB** |
| WinUSB | | replug |

### Device ▸ USBi Driver

Shows what's bound and whether SigmaStudio's driver is installed, and switches
(`editor/src/usb_driver.rs`). With SigmaStudio's driver bound, it says no switch is needed.

- **Use WinUSB**: as Device Manager ▸ Update driver ▸ Browse ▸ Let me pick ▸ Universal Serial Bus
  devices ▸ *WinUsb Device*. Setup class set to USBDevice, Windows' signed `%WINDIR%\INF\winusb.inf`
  offered as a class driver (`DI_ENUMSINGLEINF` + `DI_FLAGSEX_ALLOWEXCLUDEDDRVS`), installed with
  `DiInstallDevice`. No self-signed package.
- **Use SigmaStudio's driver**: the best compatible driver for `USB\VID_0456&PID_7031` in the driver
  store that isn't Microsoft's or a libwdi WinUSB package (Analog Devices first, then newest).
  Disabled when SigmaStudio's driver isn't installed.
- **Elevation**: the editor releases the dongle and relaunches itself elevated (`runas`; the UAC
  prompt is the confirmation) as `adau-editor.exe --usbi-driver winusb|vendor <result file>`, which
  switches, writes its result and exits without a window.
- **Diagnostics**: `adau-editor.exe --usbi-driver status` prints what's bound (no admin).
- **Per port**: the choice applies to the USBi's device instance, i.e. its USB port (the dongle has no
  serial number); switch again on another port.
- **Firmware loader untouched**: only `7031` is switched; a genuine USBi's `7030` stays on ADI's
  driver.
- **Tested**: on real Windows. Under Wine (real USBi passed through) enumeration, `status`, the class
  change and the driver search run, and both directions fail cleanly (no `winusb.inf` or ADI driver).
- **Fallback**: [Zadig](https://zadig.akeo.ie/): **Options ▸ List All Devices**, pick the USBi
  (`0456:7031`), **WinUSB**, **Replace Driver**. Device Manager ▸ Roll Back Driver undoes it.

### Sharing with SigmaStudio

With SigmaStudio's driver both programs can be installed, but only **one at a time** may use the
USBi: CyUSB.sys lets both open it, and their select-then-read pairs would interleave and corrupt
reads. Close SigmaStudio (or its board link) before Download or Live, and vice versa. The editor
releases the device whenever Live and transfers are both off.

### Genuine USBi vs clones

- **Genuine ADI USBi**: enumerates as `0456:7030` (unprogrammed Cypress FX2); CyUSB.sys loads its
  firmware and it returns as `0456:7031`. The top bar shows **loading firmware…**; if it stays
  there, plug the USBi in once while SigmaStudio is running.
- **Most clones**: boot straight into `0456:7031` from their own EEPROM; either driver works.
- **Other USB IDs**: set `UsbiConfig::vid/pid`; the driver switch only handles `0456:7031`, so use
  Zadig.

## What still needs on-hardware confirmation

- **Enumeration**: the clone at `0456:7031` (else set `UsbiConfig::vid/pid`; bootloader state isn't
  firmware-downloaded, deliberately).
- **Verification reads**: `download_live()` verifies the first word of each block; `write_eeprom()`
  reads the whole image back (32-byte `0xB3`/`0xB4` reads with the 2-byte EEPROM address). That read
  framing is **not** capture-verified: a clone that reads differently gives a verify error or
  "unverified".
- **Do a live download first** and check the audio before relying on an EEPROM write.
- **EEPROM image**: byte-identical to SigmaStudio's for a reference project, but never yet written by
  this tool to a board and power-cycled.
- **Also unconfirmed**: SigmaStudio's handling of a non-default core-control value in the first write
  (we keep the running value's rate / mute bits), and of non-zero interface registers.

### Re-capturing (if a different clone/board differs)

`sudo modprobe usbmon`, capture the USBi's bus (`sudo tshark -i usbmonN -w cap.pcapng`), drive a
SigmaStudio download or EEPROM write, and compare the `0xB2` `SETUP`+`DATA` stages with what
`build_write_payload` / `build_eeprom_payload` produce; adjust those two functions if needed.

## TCP/IP (SigmaTCP) transport

- **Engine**: `engine/src/tcp.rs` (client), `engine/src/device.rs` (`Device` trait, `Connection`).
- **Editor**: **Device ▸ Connection…** (USBi, or host + port + framing), saved in `ui.txt`
  (`device.transport/host/port/framing`). Indicator: `TCP host:port: connected / ready / unreachable
  / not connected`.
- **Protocol**: SigmaStudio 4.7's "TCPIP" channel, as implemented by its `TCPIP.dll` (analysed for
  interoperability): the `TCPIP1701` channel, its `ADAU1701EB_TCPIP` driver and the
  `ADAU145xEB_TCPIP` drivers. SigmaStudio is the **client**, the board the server. Default port
  **8086**, integers big-endian.

### Frames

Pick the framing your server speaks (**Framing** in the connection window):

| | Classic (SigmaStudio ADAU1701 driver) | Extended (SigmaStudio ADAU145x driver, HiFiBerry SigmaTCP) |
|---|---|---|
| Write | `09 SL CH LL LL CA NN NN AA AA` + data | `09 SL CH LL LL LL LL CA NN NN NN NN AA AA` + data |
| Read request | `0A 00 08 CA NN NN AA AA` | `0A 00 00 00 0E CA NN NN NN NN AA AA 00 00` |
| Read reply | `0B xx xx ST` + data | `0B xx xx xx 0E CA NN NN NN NN AA AA ST xx` + data |
| Delay | `04 µs` | `04 µs` |

| Field | Meaning |
|---|---|
| `SL` | safeload flag: 0 = direct write, 1 = "safeload this" (see [below](#what-the-editor-sends)) |
| `CH` | channel (the IC's position on SigmaStudio's channel, 0) |
| `LL` | total frame length (header + data) |
| `CA` | [chip address](#chip-addresses) |
| `NN` | data length |
| `AA` | start address (control-port register, auto-incrementing per word: 4-byte param, 5-byte program words) |
| `ST` | status (0 = OK) |

- **Splitting**: writes split on whole words to stay within the buffer size (SigmaStudio default
  1500 bytes).
- **Registration**: on connect SigmaStudio sends `1B 00 40 06 00 01 01 01 00 00 01`
  (`RegisterASAPConnection`). The editor sends it in Classic mode only: HiFiBerry's server reads at
  least 14 bytes before parsing and would swallow it with the next frame.

What was verified, and against what:

- **Classic write / read request / delay / registration**: byte for byte from SigmaStudio's
  `ADAU1701EB_TCPIP` (`WriteData`, `ReadData`, `WriteWait`) and `TCPIP1701.RegisterASAPConnection`.
- **Classic read reply**: SigmaStudio's 1701 driver never really receives it (its `Read` checks an
  unfilled buffer: `[0] == 0x0B`, status at `[3]`, data from `[4]`); we implement that layout.
- **Extended frames and reply**: SigmaStudio's `ADAU1452EB_TCPIP` (`Flush` receives `14 + len` bytes;
  status at `[12]`, data from `[14]`), cross-checked with HiFiBerry's open-source
  `hifiberrydsp/server/sigmatcp.py` (`HEADER_SIZE = 14`, read length at `[1..5]`, data length
  `[6..10]`, address `[10..12]`; `_response_packet`).
- **Tests**: every frame pinned in `engine/src/tcp.rs`; `engine/tests/tcp_transport.rs` runs Download,
  Live, read-back and an EEPROM write against an in-process mock server (both framings). **Not yet
  run against real bridge firmware.**

### Chip addresses

`CA` is the 8-bit I²C write address, as SigmaStudio shows it: **`0x68`** for the ADAU1701 (7-bit
`0x34`), **`0xA0`** for the self-boot EEPROM (7-bit `0x50`). The USBi uses the 7-bit forms in
`wValue`.

### What the editor sends

- **Download (live)**: the boot image as DSP writes (`CA = 0x68`): core stop, param RAM, program RAM,
  hardware registers, core run; then one read per RAM block to verify (skipped if the server doesn't
  answer reads). Same sequence as the USBi.
- **Live, safeload on (default)**: plain writes to the safeload registers (`0x0810`–`0x0819`, then
  `0x081C`; see [Safeload](#safeload-glitch-free-vs-direct-writes)); works through any server that
  forwards writes.
- **Live, Board performs safeload** (connection window): writes to the parameter addresses with
  `SL = 1`, as SigmaStudio's TCP drivers do, one frame per batch (so filters aren't split). A batch
  with non-consecutive addresses goes through the safeload registers instead.
- **Live, safeload off**: direct writes, consecutive addresses in one frame.
- **Re-opened connections**: a bridge may reset the DSP when its client disconnects. Each stream has
  an id (`SigmaTcp::link_id`); if Live finds the connection re-opened since its baseline, it downloads
  again instead of sending a diff.
- **Meters / Analyze / Monitor**: reads (`0x0A`) of parameter / program RAM.
- **Write EEPROM**: the self-boot image as writes to `CA = 0xA0`, `AA` = EEPROM byte address, never
  crossing a 64-byte page; then a read-back of the whole image (≤ 256-byte reads).
- **Errors**: after an I/O error, timeout or malformed reply the client drops and reconnects on the
  next request, so a late reply is never taken for the next read
  (`late_reply_does_not_desync_the_stream`).
- **No TCP "halt"**: SigmaStudio's writes register `0x1052`, which isn't an ADAU1701 register; the
  editor stops / starts the core through `0x081C` in the boot image.

### Recommended bridge firmware pattern

- **Server**: one client on port 8086; parse frames by command byte and length.
- **`CA = 0x68` writes / reads**: I²C to the DSP (7-bit `0x34`), register address first, then data.
- **`CA = 0xA0` writes**: persist them, either to a real EEPROM (honour its page write time) or as
  the boot image in the bridge's flash, replayed to the DSP at power-up (ADAU1701 self-boot format;
  see `download::decode_blocks`).
- **`CA = 0xA0` reads**: answer from the stored copy so the editor can verify.
- **Replies**: every read gets the framing's reply header, status 0 on success.
- **`SL = 1` writes** (only with **Board performs safeload**): at most five parameter words per frame,
  each frame one batch applied in one transfer. Safeload them yourself (`0x0810`–`0x0819`, then IST in
  `0x081C`; don't re-split) or write them directly.
