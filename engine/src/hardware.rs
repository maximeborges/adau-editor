//! ADAU1701 **hardware configuration** — the control-register setup that a flash must include
//! in addition to the DSP program (param RAM + program RAM).
//!
//! # Why this exists
//! Our [`crate::compile::CompiledProgram::boot_image`] historically emitted ONLY param RAM and
//! program RAM. SigmaStudio's boot image also writes the ADAU1701 `0x08xx` **control registers**
//! and toggles the DSP **core-control register `0x081C`** around the RAM load (STOP → load → RUN).
//! Without that, a chip that is not already running the right config won't start. This module
//! models exactly that register block, exposes SigmaStudio-style **friendly bitfield controls** on
//! top of the raw registers, and folds it into the boot image.
//!
//! # Ground truth (two USB captures, decoded with tshark)
//! - **Live download** (`usbi.pcapng`): `0x081C = 0x0018` (core stop) before the RAM load, then a
//!   24-byte burst starting at `0x081C` (the 12 registers `0x081C..=0x0827`), then `0x081C = 0x001C`
//!   (core RUN) after the load.
//! - **Self-boot EEPROM image** (`ours.pcapng`): the SAME registers, but written as **individual
//!   per-register blocks** with the ADAU1701's TRUE datasheet byte-widths (proven here):
//!
//!   | addr   | width | live-download value | self-boot value |
//!   |--------|-------|---------------------|-----------------|
//!   | 0x081C | 2     | `00 18` (stop)      | `00 1C` (run)   |
//!   | 0x081D | 1     | `08`                | `08`            |
//!   | 0x081E | 2     | `00 00`             | `00 00`         |
//!   | 0x081F | 1     | `00`                | `00`            |
//!   | 0x0820 | 3     | `44 00 44`          | `44 00 44`      |
//!   | 0x0821 | 3     | `00 00 00`          | `00 00 00`      |
//!   | 0x0822 | 2     | `00 00`             | `00 00`         |
//!   | 0x0823 | 2     | `00 00`             | `00 00`         |
//!   | 0x0824 | 2     | `80 00`             | `80 00`         |
//!   | 0x0825 | 2     | `00 00`             | `00 00`         |
//!   | 0x0826 | 2     | `00 00`             | `00 00`         |
//!   | 0x0827 | 2     | `00 01`             | `00 01`         |
//!
//!   Concatenating the self-boot per-register bytes reproduces the live 24-byte burst EXACTLY (only
//!   the `0x081C` core-control value differs: the burst carries the "stopped/loading" variant and a
//!   final separate `0x081C = 0x001C` starts the core). The widths sum to 24.
//!
//! # Friendly ↔ register bit map (datasheet-grounded)
//! The register NAMES↔addresses are now confirmed (SigmaStudio Hardware-Config screenshot + the
//! `ADICtrls` control names). The exact BIT definitions below come from the **ADAU1701 datasheet**
//! register tables (Rev. 0 PDF, cross-checked against the Rev. C page renders and the Linux
//! `sound/soc/codecs/adau1701.c` driver — no discrepancy in this block), and were verified against
//! our own captures. Every friendly control encodes/decodes a specific bitfield of the underlying
//! raw [`Register`] value; the raw value stays the source of truth, so anything we don't map stays
//! byte-exact. See `docs/HARDWARE.md` for the full table and per-field confidence.
//!
//! Per the project rule "raw-with-baseline over a possibly-wrong friendly control", these stayed
//! **RAW** (no friendly control): `0x081D` (datasheet Reserved; our baseline `0x08` is an opaque
//! ADI-internal bit), `0x0823`/`0x0825` (Reserved), `0x0826` (single OPD oscillator-power-down bit),
//! `0x0827` (DAC-setup `DS[1:0]`; baseline "initialize DACs"), and the per-MP-pin *serial-signal role*
//! (which SDATA/BCLK/LRCLK a pin carries once set to "serial data port" — datasheet Table 65, not
//! fully mapped). The "Control ADC → Adc0..3" enables are NOT bits in `0x0824` (only `AAEN` is):
//! they are selected by writing `1111` into MP-pin nibbles, so we expose the MP pins friendly and
//! leave the ADC-channel routing to the raw nibble.
//!
//! `Default` == SigmaStudio's default control-register values for `0x081C..=0x0827`, as captured
//! from a SigmaStudio download; the extended registers `0x0800..=0x0808` default to their datasheet
//! reset value and are only emitted when changed.

use crate::download;

/// A single control-port register in the config block: its address, its true byte width (from the
/// self-boot capture / datasheet), and its current value (big-endian, low `width` bytes significant).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Register {
    /// Control-port sub-address (e.g. `0x081C`).
    pub addr: u16,
    /// True datasheet byte width (1, 2, 3, or 4).
    pub width: u8,
    /// Raw value; only the low `width` bytes are emitted (big-endian).
    pub value: u32,
}

impl Register {
    /// The register value as its `width` big-endian bytes (what goes on the wire / into the EEPROM).
    pub fn bytes(&self) -> Vec<u8> {
        let w = self.width as usize;
        let mut v = Vec::with_capacity(w);
        for i in (0..w).rev() {
            v.push((self.value >> (8 * i)) as u8);
        }
        v
    }
}

// ---------------------------------------------------------------------------------------------
// Friendly bitfield enums (datasheet encodings)
// ---------------------------------------------------------------------------------------------

/// Serial-input framing mode — `0x081F` bits `M[2:0]` (datasheet Table 50/51). This also mirrors the
/// editor's `InMode` for channel labelling. Unlike before, it now **does** encode into `0x081F`
/// (the bit layout is confirmed from the datasheet and cross-checked vs the Linux driver).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SerialInMode {
    /// I2S (M=000). 2 channels (L/R) per SDATA_IN pin.
    I2s,
    /// Left-justified (M=001).
    LeftJustified,
    /// TDM (M=010): time-multiplexed slots on SDATA_IN0.
    Tdm,
    /// Right-justified 24-bit (M=011).
    RightJustified24,
    /// Right-justified 20-bit (M=100).
    RightJustified20,
    /// Right-justified 18-bit (M=101).
    RightJustified18,
    /// Right-justified 16-bit (M=110).
    RightJustified16,
}

impl SerialInMode {
    fn from_bits(m: u32) -> SerialInMode {
        match m & 0b111 {
            0 => SerialInMode::I2s,
            1 => SerialInMode::LeftJustified,
            2 => SerialInMode::Tdm,
            3 => SerialInMode::RightJustified24,
            4 => SerialInMode::RightJustified20,
            5 => SerialInMode::RightJustified18,
            _ => SerialInMode::RightJustified16, // 6; 7 reserved → clamp
        }
    }
    fn to_bits(self) -> u32 {
        match self {
            SerialInMode::I2s => 0,
            SerialInMode::LeftJustified => 1,
            SerialInMode::Tdm => 2,
            SerialInMode::RightJustified24 => 3,
            SerialInMode::RightJustified20 => 4,
            SerialInMode::RightJustified18 => 5,
            SerialInMode::RightJustified16 => 6,
        }
    }
}

/// Serial-output word length — `0x081E` `OWL[1:0]` (D1:D0). Datasheet Table 48/49.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WordLength {
    /// 24-bit (00).
    Bits24,
    /// 20-bit (01).
    Bits20,
    /// 16-bit (10).
    Bits16,
}

impl WordLength {
    fn from_bits(b: u32) -> WordLength {
        match b & 0b11 {
            0 => WordLength::Bits24,
            1 => WordLength::Bits20,
            _ => WordLength::Bits16, // 10; 11 reserved
        }
    }
    fn to_bits(self) -> u32 {
        match self {
            WordLength::Bits24 => 0,
            WordLength::Bits20 => 1,
            WordLength::Bits16 => 2,
        }
    }
}

/// Serial-output MSB position — `0x081E` `MSB[2:0]` (D4:D2). "delay by N" BCLK periods. Table 48/49.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MsbPosition {
    /// delay by 1 (000) — the I2S / default position.
    Delay1,
    /// delay by 0 (001).
    Delay0,
    /// delay by 8 (010).
    Delay8,
    /// delay by 12 (011).
    Delay12,
    /// delay by 16 (100).
    Delay16,
}

impl MsbPosition {
    fn from_bits(b: u32) -> MsbPosition {
        match b & 0b111 {
            0 => MsbPosition::Delay1,
            1 => MsbPosition::Delay0,
            2 => MsbPosition::Delay8,
            3 => MsbPosition::Delay12,
            _ => MsbPosition::Delay16, // 100; 101/111 reserved
        }
    }
    fn to_bits(self) -> u32 {
        match self {
            MsbPosition::Delay1 => 0,
            MsbPosition::Delay0 => 1,
            MsbPosition::Delay8 => 2,
            MsbPosition::Delay12 => 3,
            MsbPosition::Delay16 => 4,
        }
    }
}

/// DSP sample rate — `0x081C` `SR[1:0]` (D1:D0). Table 47.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleRate {
    /// 1× — 1024 instructions/sample (48 kHz) — 00.
    Fs48k,
    /// 2× — 512 instructions/sample (96 kHz) — 01.
    Fs96k,
    /// 4× — 256 instructions/sample (192 kHz) — 10.
    Fs192k,
}

impl SampleRate {
    fn from_bits(b: u32) -> SampleRate {
        match b & 0b11 {
            0 => SampleRate::Fs48k,
            1 => SampleRate::Fs96k,
            _ => SampleRate::Fs192k, // 10; 11 reserved
        }
    }
    fn to_bits(self) -> u32 {
        match self {
            SampleRate::Fs48k => 0,
            SampleRate::Fs96k => 1,
            SampleRate::Fs192k => 2,
        }
    }
}

/// A multipurpose (MP) pin function — the 4-bit nibble in `0x0820`/`0x0821` (datasheet Table 54).
/// The MSB of the nibble is the "invert" flag, modelled separately in [`MpConfig`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MpFunction {
    /// 0000/1000 — GPIO input, debounced.
    GpioInputDebounced,
    /// 0001/1001 — GPIO input, no debounce.
    GpioInput,
    /// 0010/1010 — GPIO output.
    GpioOutput,
    /// 0011/1011 — open-collector output.
    OpenCollector,
    /// 0100/1100 — serial data port (SDATA/BCLK/LRCLK; the specific role is a fixed per-pin table).
    SerialPort,
    /// 1111 — auxiliary (control) ADC input.
    AuxAdc,
    /// Any other/reserved code — kept raw so we never lose a value we can't name.
    Raw(u8),
}

/// One MP pin's decoded configuration: its function plus the invert (nibble MSB) flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MpConfig {
    /// The pin function (the low 3 bits of the nibble, interpreted).
    pub func: MpFunction,
    /// The invert flag (nibble bit 3). Ignored for `AuxAdc`/`Raw` which encode the full nibble.
    pub invert: bool,
}

impl MpConfig {
    /// Decode a 4-bit nibble into a friendly `MpConfig`.
    pub fn from_nibble(n: u8) -> MpConfig {
        let n = n & 0xF;
        if n == 0b1111 {
            return MpConfig { func: MpFunction::AuxAdc, invert: false };
        }
        let invert = n & 0b1000 != 0;
        let func = match n & 0b0111 {
            0b000 => MpFunction::GpioInputDebounced,
            0b001 => MpFunction::GpioInput,
            0b010 => MpFunction::GpioOutput,
            0b011 => MpFunction::OpenCollector,
            0b100 => MpFunction::SerialPort,
            _ => return MpConfig { func: MpFunction::Raw(n), invert: false }, // reserved codes
        };
        MpConfig { func, invert }
    }
    /// Encode back into a 4-bit nibble.
    pub fn to_nibble(self) -> u8 {
        match self.func {
            MpFunction::AuxAdc => 0b1111,
            MpFunction::Raw(n) => n & 0xF,
            f => {
                let base = match f {
                    MpFunction::GpioInputDebounced => 0b000,
                    MpFunction::GpioInput => 0b001,
                    MpFunction::GpioOutput => 0b010,
                    MpFunction::OpenCollector => 0b011,
                    MpFunction::SerialPort => 0b100,
                    _ => 0b000,
                };
                base | if self.invert { 0b1000 } else { 0 }
            }
        }
    }
}

/// The DSP core-control register (`0x081C`) value that RUNS the core (proven: final write in both
/// captures). Bits: ADM(4)=1, DAM(3)=1, CR(2)=1 — ADC/DAC unmuted, internal-registers gate open.
pub const CORE_RUN: u32 = 0x001C;
/// The core-control value that STOPS the core for a RAM load (CR=0). Matches the live download's
/// pre-load write `0x0018` (the live download uses it); SigmaStudio's EEPROM image uses `0x0058`
/// instead, which [`HardwareConfig::eeprom_core_stop`] reproduces.
pub const CORE_STOP: u32 = 0x0018;

// Core-control (0x081C) bit masks (datasheet Table 46/47).
const CC_IFCW: u32 = 1 << 6; // set in SigmaStudio's self-boot pre-load value 0x0058
const CC_IST: u32 = 1 << 5; // initiate safeload
const CC_CR: u32 = 1 << 2; // clear internal registers = the run gate
const CC_ADM: u32 = 1 << 4; // ADC un-mute (active high = pass)
const CC_DAM: u32 = 1 << 3; // DAC un-mute (active high = pass)
const CC_SR_MASK: u32 = 0b11; // sample rate SR[1:0]
const CC_GD_SHIFT: u32 = 12; // GPIO debounce GD[1:0]

// Serial-output (0x081E) bit masks (Table 48/49).
const SO_OLRP: u32 = 1 << 13;
const SO_OBP: u32 = 1 << 12;
const SO_MS: u32 = 1 << 11;
const SO_FST: u32 = 1 << 6;
const SO_TDM: u32 = 1 << 5;
const SO_MSB_SHIFT: u32 = 2; // MSB[2:0] at D4:D2
const SO_OWL_MASK: u32 = 0b11; // OWL[1:0] at D1:D0

// Serial-input (0x081F) bit masks (Table 50/51).
const SI_ILP: u32 = 1 << 4;
const SI_IBP: u32 = 1 << 3;
const SI_M_MASK: u32 = 0b111; // M[2:0] at D2:D0

// Aux-ADC-and-power-control (0x0822) bit masks (Table 55/56).
const AP_FIL_SHIFT: u32 = 8; // FIL[1:0] at D9:D8
const AP_AAPD: u32 = 1 << 7; // both ADCs power-down
const AP_VBPD: u32 = 1 << 6; // reference buffer power-down
const AP_VRPD: u32 = 1 << 5; // reference power-down
const AP_D0PD: u32 = 1 << 3;
const AP_D1PD: u32 = 1 << 2;
const AP_D2PD: u32 = 1 << 1;
const AP_D3PD: u32 = 1 << 0;

// Aux-ADC-enable (0x0824) bit (Table 57).
const AAEN: u32 = 1 << 15;

/// The ADAU1701 control-register configuration that a flash must apply.
///
/// `Default` is **SigmaStudio's default control-register values (as captured from a SigmaStudio download)** for the `0x081C..=0x0827` block, plus the
/// extended `0x0800..=0x0808` registers at their datasheet reset defaults (emitted only when
/// changed). Friendly bitfield accessors read/write specific bits of the raw [`Register`] values;
/// the raw value is the source of truth. See module docs for what is friendly vs raw.
#[derive(Debug, Clone, PartialEq)]
pub struct HardwareConfig {
    /// The full register set, in ascending-address write order (extended `0x0800..` first, then the
    /// captured `0x081C..=0x0827` block). Extended registers not different from their reset default
    /// are NOT emitted into the boot image (see [`HardwareConfig::emit_config_and_run`]).
    regs: Vec<Register>,
    /// When true, the boot image emits the register block + core run/stop toggle. When false the
    /// image is RAM-only (the historical behaviour), so callers that must stay byte-exact against
    /// the old `boot_image` can opt out. Default: true.
    pub emit_registers: bool,
}

/// SigmaStudio's default values for `0x081C..=0x0827` (captured from a SigmaStudio download): (addr, width, value). The `0x081C` value is
/// [`CORE_RUN`] — the steady-state "running" value; the boot image handles stop-before/run-after.
/// Values and WIDTHS are exactly the self-boot capture. This block is ALWAYS emitted.
const BASELINE: &[(u16, u8, u32)] = &[
    (0x081C, 2, CORE_RUN), // DSP core control (FRIENDLY: mutes/rate/run) — proven
    (0x081D, 1, 0x08),     // datasheet Reserved; opaque ADI bit — RAW
    (0x081E, 2, 0x0000),   // serial output control — FRIENDLY
    (0x081F, 1, 0x00),     // serial input control — FRIENDLY
    (0x0820, 3, 0x440044), // MP pin config 0 (MP0..MP5) — FRIENDLY (per-nibble)
    (0x0821, 3, 0x000000), // MP pin config 1 (MP6..MP11) — FRIENDLY (per-nibble)
    (0x0822, 2, 0x0000),   // aux ADC + power control — FRIENDLY
    (0x0823, 2, 0x0000),   // Reserved — RAW
    (0x0824, 2, 0x8000),   // aux (control) ADC enable — FRIENDLY (AAEN)
    (0x0825, 2, 0x0000),   // Reserved — RAW
    (0x0826, 2, 0x0000),   // oscillator power-down — RAW (single OPD bit; not surfaced)
    (0x0827, 2, 0x0001),   // DAC setup DS[1:0] — RAW (baseline "initialize DACs")
];

/// Extended registers `0x0800..=0x0808` at their datasheet reset defaults. These are emitted into
/// the boot image ONLY when they differ from these defaults, so the default image stays byte-exact.
/// (addr, width, reset-default-value).
const EXTENDED: &[(u16, u8, u32)] = &[
    (0x0800, 4, 0x00000000), // Interface Register 0 (IF[27:0]) — RAW "Force By SPI"
    (0x0801, 4, 0x00000000), // Interface Register 1
    (0x0802, 4, 0x00000000), // Interface Register 2
    (0x0803, 4, 0x00000000), // Interface Register 3
    (0x0804, 4, 0x00000000), // Interface Register 4
    (0x0805, 4, 0x00000000), // Interface Register 5
    (0x0806, 4, 0x00000000), // Interface Register 6
    (0x0807, 4, 0x00000000), // Interface Register 7
    (0x0808, 2, 0x00000000), // GPIO pin setting register (GpioAll) — MP11..MP0 output/value bits
];

impl Default for HardwareConfig {
    fn default() -> Self {
        let mut regs: Vec<Register> =
            EXTENDED.iter().map(|&(addr, width, value)| Register { addr, width, value }).collect();
        regs.extend(BASELINE.iter().map(|&(addr, width, value)| Register { addr, width, value }));
        HardwareConfig { regs, emit_registers: true }
    }
}

impl HardwareConfig {
    /// SigmaStudio's default register values (same as `Default`), named for clarity at call sites.
    pub fn baseline() -> Self {
        Self::default()
    }

    /// A copy with register emission toggled (RAM-only when `false` — the historical boot image).
    pub fn with_emit_registers(mut self, emit: bool) -> Self {
        self.emit_registers = emit;
        self
    }

    /// The `0x081C..=0x0827` config-block registers (steady-state values), in write order. This is
    /// the block that is ALWAYS emitted; the extended `0x0800..` registers are accessed via
    /// [`HardwareConfig::extended_regs`].
    pub fn regs(&self) -> impl Iterator<Item = &Register> {
        self.regs.iter().filter(|r| r.addr >= 0x081C)
    }

    /// The extended `0x0800..=0x0808` registers (Interface Regs + GpioAll), in write order.
    pub fn extended_regs(&self) -> impl Iterator<Item = &Register> {
        self.regs.iter().filter(|r| r.addr < 0x081C)
    }

    /// Every modelled register (extended first, then the config block), in ascending write order.
    pub fn all_regs(&self) -> &[Register] {
        &self.regs
    }

    /// Look up a register's current value by address, if modelled.
    pub fn reg(&self, addr: u16) -> Option<u32> {
        self.regs.iter().find(|r| r.addr == addr).map(|r| r.value)
    }

    /// Set a register's raw value by address. Returns false if the address is not modelled (we
    /// never invent addresses). Width is preserved.
    pub fn set_reg(&mut self, addr: u16, value: u32) -> bool {
        if let Some(r) = self.regs.iter_mut().find(|r| r.addr == addr) {
            r.value = value;
            true
        } else {
            false
        }
    }

    /// The reset/baseline value of an address (BASELINE for the config block, EXTENDED default for
    /// the extended registers).
    fn baseline_value(addr: u16) -> Option<u32> {
        BASELINE
            .iter()
            .find(|(a, _, _)| *a == addr)
            .map(|(_, _, v)| *v)
            .or_else(|| EXTENDED.iter().find(|(a, _, _)| *a == addr).map(|(_, _, v)| *v))
    }

    /// True if this register differs from the captured baseline / reset default.
    pub fn is_modified(&self, addr: u16) -> bool {
        match (self.reg(addr), Self::baseline_value(addr)) {
            (Some(v), Some(b)) => v != b,
            _ => false,
        }
    }

    /// The DSP core-control register `0x081C` steady-state value (should be [`CORE_RUN`]).
    pub fn core_control(&self) -> u32 {
        self.reg(0x081C).unwrap_or(CORE_RUN)
    }

    // -----------------------------------------------------------------------------------------
    // Friendly bitfield accessors. Each reads/writes specific bits of a raw register; the raw
    // value remains the source of truth (unmapped bits are preserved on write).
    // -----------------------------------------------------------------------------------------

    fn get_bit(&self, addr: u16, mask: u32) -> bool {
        self.reg(addr).map(|v| v & mask != 0).unwrap_or(false)
    }
    fn set_bit(&mut self, addr: u16, mask: u32, on: bool) {
        if let Some(v) = self.reg(addr) {
            let nv = if on { v | mask } else { v & !mask };
            self.set_reg(addr, nv);
        }
    }
    fn get_field(&self, addr: u16, shift: u32, mask: u32) -> u32 {
        self.reg(addr).map(|v| (v >> shift) & mask).unwrap_or(0)
    }
    fn set_field(&mut self, addr: u16, shift: u32, mask: u32, val: u32) {
        if let Some(v) = self.reg(addr) {
            let nv = (v & !(mask << shift)) | ((val & mask) << shift);
            self.set_reg(addr, nv);
        }
    }

    // --- Audio ADCs / DACs / reference power (0x081C mutes + 0x0822 power) ---

    /// ADCs muted? (`0x081C` ADM, active-low: bit clear = muted.)
    pub fn adc_muted(&self) -> bool {
        !self.get_bit(0x081C, CC_ADM)
    }
    /// Mute/unmute both audio ADCs (`0x081C` ADM).
    pub fn set_adc_muted(&mut self, muted: bool) {
        self.set_bit(0x081C, CC_ADM, !muted);
    }
    /// DACs muted? (`0x081C` DAM.)
    pub fn dac_muted(&self) -> bool {
        !self.get_bit(0x081C, CC_DAM)
    }
    /// Mute/unmute all audio DACs (`0x081C` DAM).
    pub fn set_dac_muted(&mut self, muted: bool) {
        self.set_bit(0x081C, CC_DAM, !muted);
    }

    /// Both audio ADCs powered down? (`0x0822` AAPD.)
    pub fn adc_power_down(&self) -> bool {
        self.get_bit(0x0822, AP_AAPD)
    }
    /// Power down both audio ADCs (`0x0822` AAPD).
    pub fn set_adc_power_down(&mut self, pd: bool) {
        self.set_bit(0x0822, AP_AAPD, pd);
    }
    /// DAC `n` (0..3) powered down? (`0x0822` D0PD..D3PD.)
    pub fn dac_power_down(&self, n: usize) -> bool {
        self.get_bit(0x0822, [AP_D0PD, AP_D1PD, AP_D2PD, AP_D3PD].get(n).copied().unwrap_or(0))
    }
    /// Power down DAC `n` (0..3) (`0x0822` D0PD..D3PD).
    pub fn set_dac_power_down(&mut self, n: usize, pd: bool) {
        if let Some(&m) = [AP_D0PD, AP_D1PD, AP_D2PD, AP_D3PD].get(n) {
            self.set_bit(0x0822, m, pd);
        }
    }
    /// Voltage reference powered down? (`0x0822` VRPD.)
    pub fn reference_power_down(&self) -> bool {
        self.get_bit(0x0822, AP_VRPD)
    }
    /// Power down the voltage reference (`0x0822` VRPD).
    pub fn set_reference_power_down(&mut self, pd: bool) {
        self.set_bit(0x0822, AP_VRPD, pd);
    }
    /// Reference buffer powered down? (`0x0822` VBPD.)
    pub fn reference_buffer_power_down(&self) -> bool {
        self.get_bit(0x0822, AP_VBPD)
    }
    /// Power down the voltage-reference buffer (`0x0822` VBPD).
    pub fn set_reference_buffer_power_down(&mut self, pd: bool) {
        self.set_bit(0x0822, AP_VBPD, pd);
    }

    // --- Serial input (0x081F) ---

    /// Serial input framing mode (`0x081F` `M[2:0]`).
    pub fn serial_in_mode(&self) -> SerialInMode {
        SerialInMode::from_bits(self.get_field(0x081F, 0, SI_M_MASK))
    }
    /// Set serial input framing mode (`0x081F` `M[2:0]`).
    pub fn set_serial_in_mode(&mut self, m: SerialInMode) {
        self.set_field(0x081F, 0, SI_M_MASK, m.to_bits());
    }
    /// Input LRCLK polarity inverted? (`0x081F` ILP.)
    pub fn serial_in_lrclk_inverted(&self) -> bool {
        self.get_bit(0x081F, SI_ILP)
    }
    /// Set input LRCLK polarity inverted (`0x081F` ILP).
    pub fn set_serial_in_lrclk_inverted(&mut self, inv: bool) {
        self.set_bit(0x081F, SI_ILP, inv);
    }
    /// Input BCLK: data changes on rising edge? (`0x081F` IBP; 0 = falling, 1 = rising.)
    pub fn serial_in_bclk_rising(&self) -> bool {
        self.get_bit(0x081F, SI_IBP)
    }
    /// Set input BCLK data-change edge to rising (`0x081F` IBP).
    pub fn set_serial_in_bclk_rising(&mut self, rising: bool) {
        self.set_bit(0x081F, SI_IBP, rising);
    }

    // --- Serial output 1 (0x081E) ---

    /// Serial output master mode? (`0x081E` M/S; 1 = master.)
    pub fn serial_out_master(&self) -> bool {
        self.get_bit(0x081E, SO_MS)
    }
    /// Set serial output master mode (`0x081E` M/S).
    pub fn set_serial_out_master(&mut self, master: bool) {
        self.set_bit(0x081E, SO_MS, master);
    }
    /// Output LRCLK polarity inverted? (`0x081E` OLRP.)
    pub fn serial_out_lrclk_inverted(&self) -> bool {
        self.get_bit(0x081E, SO_OLRP)
    }
    /// Set output LRCLK polarity inverted (`0x081E` OLRP).
    pub fn set_serial_out_lrclk_inverted(&mut self, inv: bool) {
        self.set_bit(0x081E, SO_OLRP, inv);
    }
    /// Output BCLK: data changes on rising edge? (`0x081E` OBP.)
    pub fn serial_out_bclk_rising(&self) -> bool {
        self.get_bit(0x081E, SO_OBP)
    }
    /// Set output BCLK data-change edge to rising (`0x081E` OBP).
    pub fn set_serial_out_bclk_rising(&mut self, rising: bool) {
        self.set_bit(0x081E, SO_OBP, rising);
    }
    /// Frame-sync is a one-BCLK pulse (vs 50%-duty word clock)? (`0x081E` FST.)
    pub fn serial_out_framesync_pulse(&self) -> bool {
        self.get_bit(0x081E, SO_FST)
    }
    /// Set frame-sync type to a one-BCLK pulse (`0x081E` FST).
    pub fn set_serial_out_framesync_pulse(&mut self, pulse: bool) {
        self.set_bit(0x081E, SO_FST, pulse);
    }
    /// TDM output enabled? (`0x081E` TDM.)
    pub fn serial_out_tdm(&self) -> bool {
        self.get_bit(0x081E, SO_TDM)
    }
    /// Enable TDM output (`0x081E` TDM).
    pub fn set_serial_out_tdm(&mut self, tdm: bool) {
        self.set_bit(0x081E, SO_TDM, tdm);
    }
    /// Output MSB position (`0x081E` `MSB[2:0]`).
    pub fn serial_out_msb_position(&self) -> MsbPosition {
        MsbPosition::from_bits(self.get_field(0x081E, SO_MSB_SHIFT, 0b111))
    }
    /// Set output MSB position (`0x081E` `MSB[2:0]`).
    pub fn set_serial_out_msb_position(&mut self, p: MsbPosition) {
        self.set_field(0x081E, SO_MSB_SHIFT, 0b111, p.to_bits());
    }
    /// Output word length (`0x081E` `OWL[1:0]`).
    pub fn serial_out_word_length(&self) -> WordLength {
        WordLength::from_bits(self.get_field(0x081E, 0, SO_OWL_MASK))
    }
    /// Set output word length (`0x081E` `OWL[1:0]`).
    pub fn set_serial_out_word_length(&mut self, w: WordLength) {
        self.set_field(0x081E, 0, SO_OWL_MASK, w.to_bits());
    }

    // --- DSP core (0x081C) ---

    /// DSP sample rate (`0x081C` `SR[1:0]`).
    pub fn sample_rate(&self) -> SampleRate {
        SampleRate::from_bits(self.get_field(0x081C, 0, CC_SR_MASK))
    }
    /// Set DSP sample rate (`0x081C` `SR[1:0]`).
    pub fn set_sample_rate(&mut self, sr: SampleRate) {
        self.set_field(0x081C, 0, CC_SR_MASK, sr.to_bits());
    }
    /// GPIO debounce time code (`0x081C` `GD[1:0]`): 00=20ms, 01=40ms, 10=10ms, 11=5ms.
    pub fn gpio_debounce(&self) -> u32 {
        self.get_field(0x081C, CC_GD_SHIFT, 0b11)
    }
    /// Set GPIO debounce time code (`0x081C` `GD[1:0]`).
    pub fn set_gpio_debounce(&mut self, code: u32) {
        self.set_field(0x081C, CC_GD_SHIFT, 0b11, code);
    }
    /// Initiate-safeload bit (`0x081C` IST).
    pub fn safeload_initiate(&self) -> bool {
        self.get_bit(0x081C, CC_IST)
    }

    // --- Control (auxiliary) ADC: enable (0x0824) + input filter (0x0822 FIL) ---

    /// Control (auxiliary) ADC enabled? (`0x0824` AAEN.)
    pub fn control_adc_enabled(&self) -> bool {
        self.get_bit(0x0824, AAEN)
    }
    /// Enable the control (auxiliary) ADC (`0x0824` AAEN).
    pub fn set_control_adc_enabled(&mut self, en: bool) {
        self.set_bit(0x0824, AAEN, en);
    }
    /// Control-ADC input filter code (`0x0822` `FIL[1:0]`): 00=4-bit hyst, 01=5-bit hyst,
    /// 10=filter+hyst bypassed, 11=LPF bypassed.
    pub fn control_adc_filter(&self) -> u32 {
        self.get_field(0x0822, AP_FIL_SHIFT, 0b11)
    }
    /// Set the control-ADC input filter code (`0x0822` `FIL[1:0]`).
    pub fn set_control_adc_filter(&mut self, code: u32) {
        self.set_field(0x0822, AP_FIL_SHIFT, 0b11, code);
    }

    // --- Multipurpose pins (0x0820 / 0x0821) ---

    /// The (register, nibble-index) that holds MP pin `p` (0..11). MP0..MP5 → 0x0820 nibbles 0..5,
    /// MP6..MP11 → 0x0821 nibbles 0..5.
    fn mp_loc(p: usize) -> Option<(u16, u32)> {
        match p {
            0..=5 => Some((0x0820, p as u32)),
            6..=11 => Some((0x0821, (p - 6) as u32)),
            _ => None,
        }
    }
    /// Decode MP pin `p` (0..11) configuration.
    pub fn mp_pin(&self, p: usize) -> Option<MpConfig> {
        let (addr, nib) = Self::mp_loc(p)?;
        let v = self.reg(addr)?;
        Some(MpConfig::from_nibble(((v >> (nib * 4)) & 0xF) as u8))
    }
    /// Set MP pin `p` (0..11) configuration.
    pub fn set_mp_pin(&mut self, p: usize, cfg: MpConfig) -> bool {
        let Some((addr, nib)) = Self::mp_loc(p) else {
            return false;
        };
        self.set_field(addr, nib * 4, 0xF, cfg.to_nibble() as u32);
        true
    }

    // -----------------------------------------------------------------------------------------

    /// Emit the register writes into a boot-image byte stream, matching SigmaStudio's SELF-BOOT
    /// framing (individual per-register blocks with true widths). Order:
    ///   1. any EXTENDED registers (`0x0800..=0x0808`) that DIFFER from their reset default, in
    ///      ascending address order (skipped entirely when all are at default — keeps the default
    ///      boot image byte-identical to the historical one),
    ///   2. the whole config block `0x081C..=0x0827` at steady-state values,
    ///   3. `0x081C = CORE_RUN` last, to start the core.
    ///
    /// This is the tail (post-RAM) register sequence. The pre-RAM STOP is emitted separately by
    /// [`crate::compile::CompiledProgram::boot_image_with`] so it lands BEFORE the RAM blocks.
    pub fn emit_config_and_run(&self, out: &mut Vec<u8>) {
        self.emit_config_and_run_from(out, 0x0800);
    }

    /// As [`HardwareConfig::emit_config_and_run`] for the self-boot EEPROM image, where the
    /// interface registers `0x0800..=0x0807` were already written at the head of the image (see
    /// [`crate::download::eeprom_image`]): only a changed GPIO register (`0x0808`) is re-emitted
    /// before the config block.
    pub fn emit_config_and_run_eeprom(&self, out: &mut Vec<u8>) {
        self.emit_config_and_run_from(out, 0x0808);
    }

    /// The core-control value the self-boot image writes FIRST, before loading RAM: the running
    /// value with CR (bit 2, the run gate) and IST cleared and bit 6 set. With the default
    /// `0x001C` this is `0x0058`, the value in SigmaStudio's own EEPROM image (`e2prom.bin`);
    /// SigmaStudio's live download writes `0x0018` instead ([`CORE_STOP`]). Bit 6 is IFCW in our
    /// register notes (interface registers written from the control port), which fits the
    /// interface-register write that follows it in the image.
    pub fn eeprom_core_stop(&self) -> u32 {
        (self.core_control() & !(CC_CR | CC_IST) & 0xFFFF) | CC_IFCW
    }

    /// The interface registers `0x0800..=0x0807` as the 32 bytes the self-boot image writes in one
    /// block (each 4 bytes, big-endian; zero by default).
    pub fn interface_bytes(&self) -> Vec<u8> {
        (0x0800u16..=0x0807).flat_map(|a| self.reg(a).unwrap_or(0).to_be_bytes()).collect()
    }

    fn emit_config_and_run_from(&self, out: &mut Vec<u8>, first_extended: u16) {
        // 1. Extended registers, only when modified from their reset default (ascending addr).
        for r in self.regs.iter().filter(|r| r.addr < 0x081C && r.addr >= first_extended) {
            if Self::baseline_value(r.addr) != Some(r.value) {
                download::write_block(out, r.addr as u32, &r.bytes());
            }
        }
        // 2. The steady-state config block (per-register blocks, true widths).
        for r in self.regs.iter().filter(|r| r.addr >= 0x081C) {
            download::write_block(out, r.addr as u32, &r.bytes());
        }
        // 3. Core RUN last (in case the block's 0x081C value was left non-run, force run to start).
        download::write_block(out, 0x081C, &(CORE_RUN as u16).to_be_bytes());
    }

    /// Emit ONLY the pre-RAM "core stop" register write (`0x081C = CORE_STOP`).
    pub fn emit_core_stop(&self, out: &mut Vec<u8>) {
        download::write_block(out, 0x081C, &(CORE_STOP as u16).to_be_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn baseline_matches_capture_values_and_widths() {
        let hw = HardwareConfig::default();
        // Config-block widths proven by the self-boot per-register blocks.
        let widths: Vec<(u16, u8)> = hw.regs().map(|r| (r.addr, r.width)).collect();
        assert_eq!(
            widths,
            vec![
                (0x081C, 2),
                (0x081D, 1),
                (0x081E, 2),
                (0x081F, 1),
                (0x0820, 3),
                (0x0821, 3),
                (0x0822, 2),
                (0x0823, 2),
                (0x0824, 2),
                (0x0825, 2),
                (0x0826, 2),
                (0x0827, 2),
            ]
        );
        // Concatenated steady-state bytes == the live 24-byte burst, EXCEPT 0x081C (run vs stop).
        let cat: Vec<u8> = hw.regs().flat_map(|r| r.bytes()).collect();
        let live_burst = hex("001808000000440044000000000000008000000000000001");
        assert_eq!(cat.len(), 24);
        assert_eq!(&cat[2..], &live_burst[2..], "config block != captured burst after core-control");
        assert_eq!(hw.core_control(), CORE_RUN);
        // Extended registers exist at reset default.
        assert_eq!(hw.reg(0x0808), Some(0));
        assert_eq!(hw.reg(0x0800), Some(0));
    }

    #[test]
    fn emit_config_and_run_produces_self_boot_register_blocks() {
        let hw = HardwareConfig::default();
        let mut out = Vec::new();
        hw.emit_config_and_run(&mut out);
        let blocks = download::decode_blocks(&out).unwrap();
        // Default: NO extended registers emitted (all at reset). 12 config + final core-run = 13.
        assert_eq!(blocks.len(), 13);
        let want: &[(u32, &[u8])] = &[
            (0x081C, &[0x00, 0x1C]),
            (0x081D, &[0x08]),
            (0x081E, &[0x00, 0x00]),
            (0x081F, &[0x00]),
            (0x0820, &[0x44, 0x00, 0x44]),
            (0x0821, &[0x00, 0x00, 0x00]),
            (0x0822, &[0x00, 0x00]),
            (0x0823, &[0x00, 0x00]),
            (0x0824, &[0x80, 0x00]),
            (0x0825, &[0x00, 0x00]),
            (0x0826, &[0x00, 0x00]),
            (0x0827, &[0x00, 0x01]),
            (0x081C, &[0x00, 0x1C]), // core RUN toggle
        ];
        for (b, (a, d)) in blocks.iter().zip(want) {
            assert_eq!(b.address, *a);
            assert_eq!(&b.data[..], *d, "reg {:#06x} bytes", a);
        }
    }

    #[test]
    fn extended_register_emitted_only_when_modified() {
        let mut hw = HardwareConfig::default();
        // GpioAll changed → it must appear FIRST (ascending addr, before the config block).
        assert!(hw.set_reg(0x0808, 0x0004));
        let mut out = Vec::new();
        hw.emit_config_and_run(&mut out);
        let blocks = download::decode_blocks(&out).unwrap();
        assert_eq!(blocks.len(), 14); // 1 extended + 12 config + core-run
        assert_eq!(blocks[0].address, 0x0808);
        assert_eq!(blocks[0].data, vec![0x00, 0x04]);
        assert_eq!(blocks[1].address, 0x081C);
    }

    #[test]
    fn set_reg_and_modified_tracking() {
        let mut hw = HardwareConfig::default();
        assert!(!hw.is_modified(0x0824));
        assert!(hw.set_reg(0x0824, 0x1234));
        assert!(hw.is_modified(0x0824));
        assert_eq!(hw.reg(0x0824), Some(0x1234));
        // Unknown address: not modelled, never invented.
        assert!(!hw.set_reg(0x0900, 1));
    }

    #[test]
    fn friendly_setters_round_trip_through_raw_bits() {
        let mut hw = HardwareConfig::default();

        // 0x081C: mutes, sample rate. Baseline 0x001C = both unmuted, running, 48k.
        assert!(!hw.adc_muted());
        assert!(!hw.dac_muted());
        assert_eq!(hw.sample_rate(), SampleRate::Fs48k);
        hw.set_adc_muted(true);
        assert!(hw.adc_muted());
        assert_eq!(hw.reg(0x081C), Some(0x001C & !CC_ADM)); // only ADM cleared
        hw.set_adc_muted(false);
        assert_eq!(hw.reg(0x081C), Some(0x001C)); // restored exactly
        hw.set_sample_rate(SampleRate::Fs96k);
        assert_eq!(hw.sample_rate(), SampleRate::Fs96k);
        assert_eq!(hw.reg(0x081C), Some(0x001C | 1)); // SR0 set, run bits intact
        hw.set_sample_rate(SampleRate::Fs48k);
        assert_eq!(hw.reg(0x081C), Some(0x001C));

        // 0x081F: serial input mode + polarities.
        assert_eq!(hw.serial_in_mode(), SerialInMode::I2s);
        hw.set_serial_in_mode(SerialInMode::Tdm);
        assert_eq!(hw.serial_in_mode(), SerialInMode::Tdm);
        assert_eq!(hw.reg(0x081F), Some(0x02));
        hw.set_serial_in_lrclk_inverted(true);
        assert!(hw.serial_in_lrclk_inverted());
        assert_eq!(hw.reg(0x081F), Some(0x12)); // ILP(bit4) + M=010
        hw.set_serial_in_mode(SerialInMode::I2s);
        hw.set_serial_in_lrclk_inverted(false);
        assert_eq!(hw.reg(0x081F), Some(0x00));

        // 0x081E: serial output fields, all independent.
        hw.set_serial_out_master(true);
        hw.set_serial_out_word_length(WordLength::Bits16);
        hw.set_serial_out_msb_position(MsbPosition::Delay0);
        hw.set_serial_out_tdm(true);
        assert!(hw.serial_out_master());
        assert_eq!(hw.serial_out_word_length(), WordLength::Bits16);
        assert_eq!(hw.serial_out_msb_position(), MsbPosition::Delay0);
        assert!(hw.serial_out_tdm());
        // M/S(11)=0x800, TDM(5)=0x20, MSB0(2)=0x04, OWL=0b10=0x2 → 0x826.
        assert_eq!(hw.reg(0x081E), Some(0x0800 | 0x0020 | 0x0004 | 0x0002));

        // 0x0822: power-down + filter.
        hw.set_adc_power_down(true);
        hw.set_dac_power_down(2, true);
        hw.set_reference_power_down(true);
        hw.set_control_adc_filter(0b10);
        assert!(hw.adc_power_down());
        assert!(hw.dac_power_down(2));
        assert!(!hw.dac_power_down(0));
        assert!(hw.reference_power_down());
        assert_eq!(hw.control_adc_filter(), 0b10);
        // AAPD(7)=0x80, D2PD(1)=0x02, VRPD(5)=0x20, FIL=10<<8=0x200 → 0x2A2.
        assert_eq!(hw.reg(0x0822), Some(0x0200 | 0x0080 | 0x0020 | 0x0002));

        // 0x0824: control-ADC enable (baseline already enabled).
        assert!(hw.control_adc_enabled());
        hw.set_control_adc_enabled(false);
        assert!(!hw.control_adc_enabled());
        assert_eq!(hw.reg(0x0824), Some(0x0000));
    }

    #[test]
    fn mp_pin_round_trip_and_baseline_decode() {
        let hw = HardwareConfig::default();
        // Baseline 0x0820 = 0x00440044 → nibbles MP0/MP1/MP4/MP5 = serial port (code 4), the rest
        // GPIO-input-debounced (code 0).
        assert_eq!(hw.mp_pin(0), Some(MpConfig { func: MpFunction::SerialPort, invert: false }));
        assert_eq!(hw.mp_pin(1), Some(MpConfig { func: MpFunction::SerialPort, invert: false }));
        assert_eq!(hw.mp_pin(2), Some(MpConfig { func: MpFunction::GpioInputDebounced, invert: false }));
        assert_eq!(hw.mp_pin(3), Some(MpConfig { func: MpFunction::GpioInputDebounced, invert: false }));
        assert_eq!(hw.mp_pin(4), Some(MpConfig { func: MpFunction::SerialPort, invert: false }));
        assert_eq!(hw.mp_pin(5), Some(MpConfig { func: MpFunction::SerialPort, invert: false }));
        assert_eq!(hw.mp_pin(6), Some(MpConfig { func: MpFunction::GpioInputDebounced, invert: false }));

        let mut hw = HardwareConfig::default();
        hw.set_mp_pin(3, MpConfig { func: MpFunction::AuxAdc, invert: false });
        assert_eq!(hw.mp_pin(3), Some(MpConfig { func: MpFunction::AuxAdc, invert: false }));
        // MP3 nibble (bits 12..15) set to 1111 → 0x44F044.
        assert_eq!(hw.reg(0x0820), Some(0x44F044));
        hw.set_mp_pin(7, MpConfig { func: MpFunction::GpioOutput, invert: true });
        assert_eq!(hw.mp_pin(7), Some(MpConfig { func: MpFunction::GpioOutput, invert: true }));
        // MP7 = nibble 1 of 0x0821 = bits 4..7 = 1010 = 0xA → 0x0000A0.
        assert_eq!(hw.reg(0x0821), Some(0x0000A0));
    }

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }
}
