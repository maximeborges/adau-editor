//! ADAU1701 self-boot / download image format.
//!
//! The self-boot EEPROM holds a sequence of **messages**, read by the ADAU1701 from address 0 at
//! power-up until an end message. The first byte of each message is its type; the opcodes are
//! SigmaStudio's own (`ADICtrls.E2PromMessage`: `End` 0, `Nop` 3, `MultiWriteBack` 4,
//! `FallingEdge` 5, `WaitWriteBack` 6; write = 1, delay = 2) and match the ADAU1701 datasheet's
//! self-boot message table:
//!
//! * `0x01` **write**: `[0x01] [length: u16 BE] [address: u24 BE] [data: length-3 bytes]` where
//!   `length = 3 + data.len()`. The first address byte is the chip-address byte (always 0 here), the
//!   other two the ADAU1701 control-port sub-address (0x0000 = param RAM, 0x0400 = program RAM,
//!   0x0800+ = registers). Writes auto-increment through consecutive addresses.
//! * `0x03` **no operation**: one byte. SigmaStudio pads with these so that the interface-register
//!   block's data starts on an EEPROM page boundary (the DSP writes that block back into the EEPROM
//!   on a write-back, and a page write can't cross a page).
//! * `0x00` **end**, and the "end and wait for write-back" variants `0x04` (multiple write-backs),
//!   `0x05` (write-back on a falling edge) and `0x06` (wait for a write-back): the DSP stops reading
//!   the EEPROM. SigmaStudio ends its images with `0x06`.
//! * `0x02` **delay** (not emitted by SigmaStudio for the 1701, nor by us).
//!
//! [`write_block`]/[`decode_blocks`] handle the write messages; [`eeprom_image`] lays a whole
//! self-boot image out the way SigmaStudio does.

/// Self-boot message types (first byte of each message).
pub mod msg {
    /// End of the image.
    pub const END: u8 = 0x00;
    /// Write data to a control-port address.
    pub const WRITE: u8 = 0x01;
    /// Delay (not emitted).
    pub const DELAY: u8 = 0x02;
    /// No operation (1 byte, padding).
    pub const NOP: u8 = 0x03;
    /// End, then wait for multiple write-backs.
    pub const END_MULTI_WRITEBACK: u8 = 0x04;
    /// End, then write back on a falling edge.
    pub const END_FALLING_EDGE: u8 = 0x05;
    /// End, then wait for a write-back. SigmaStudio's terminator.
    pub const END_WAIT_WRITEBACK: u8 = 0x06;
}

/// The page size SigmaStudio aligns the interface-register block to (the NOP padding). 32 bytes
/// reproduces SigmaStudio's 18 NOPs after the 8-byte core-control write.
pub const WRITEBACK_PAGE: usize = 32;

/// ADAU1701 memory-map base addresses (control-port sub-addresses).
pub mod addr {
    pub const PARAM_RAM: u32 = 0x000000; // 1024 words × 4 bytes
    pub const PROGRAM_RAM: u32 = 0x000400; // 1024 words × 5 bytes
    pub const REGISTERS: u32 = 0x000800; // control/interface/DAC/ADC/PLL registers
}

/// Emit one self-boot block into `out`.
pub fn write_block(out: &mut Vec<u8>, address: u32, data: &[u8]) {
    let length = (data.len() + 3) as u16; // 3 address bytes + data
    out.push(0x01);
    out.extend_from_slice(&length.to_be_bytes());
    out.push((address >> 16) as u8);
    out.push((address >> 8) as u8);
    out.push(address as u8);
    out.extend_from_slice(data);
}

/// Build a param-RAM block from consecutive 4-byte param words starting at `start_addr`.
pub fn param_block(out: &mut Vec<u8>, start_word: u32, params: &[[u8; 4]]) {
    let mut data = Vec::with_capacity(params.len() * 4);
    for p in params {
        data.extend_from_slice(p);
    }
    write_block(out, addr::PARAM_RAM + start_word, &data);
}

/// Build a program-RAM block from consecutive 5-byte program words.
pub fn program_block(out: &mut Vec<u8>, start_word: u32, words: &[[u8; 5]]) {
    let mut data = Vec::with_capacity(words.len() * 5);
    for w in words {
        data.extend_from_slice(w);
    }
    // program RAM word address; on ADAU1701 the program area sub-address base is 0x400.
    write_block(out, addr::PROGRAM_RAM + start_word, &data);
}

/// One self-boot block, decoded: the control-port sub-address it starts at, and its data bytes.
/// The DSP auto-increments through consecutive addresses as the data is written.
#[derive(Debug, Clone, PartialEq)]
pub struct BootBlock {
    /// Control-port sub-address (u24) where this block's data begins.
    pub address: u32,
    /// Data bytes written starting at `address`.
    pub data: Vec<u8>,
}

/// Decode a self-boot image (the byte stream `write_block`/`boot_image`/[`eeprom_image`] emit) back
/// into its write messages as [`BootBlock`]s. This is the inverse of `write_block`, so live-download
/// can replay the SAME blocks the EEPROM would contain as control-port register writes without
/// re-deriving them.
///
/// No-op messages are skipped; an end message (`0x00`, `0x04`, `0x05`, `0x06`) stops decoding and
/// whatever follows it (an EEPROM's unused tail) is ignored. An image without an end message
/// decodes to its last byte. A delay or unknown message is an error.
pub fn decode_blocks(image: &[u8]) -> Result<Vec<BootBlock>, String> {
    Ok(decode_blocks_at(image)?.into_iter().map(|(_, b)| b).collect())
}

/// [`decode_blocks`], with the byte offset in `image` where each block's data starts, so a tool can
/// patch a block in place (e.g. retune parameter words) and leave the rest of the image as it is.
pub fn decode_blocks_at(image: &[u8]) -> Result<Vec<(usize, BootBlock)>, String> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < image.len() {
        match image[i] {
            msg::NOP => {
                i += 1;
                continue;
            }
            msg::END | msg::END_MULTI_WRITEBACK | msg::END_FALLING_EDGE | msg::END_WAIT_WRITEBACK => break,
            msg::WRITE => {}
            other => {
                return Err(format!(
                    "boot image: unsupported message type {other:#04x} at offset {i} (expected a \
                     write, a no-op or an end)"
                ))
            }
        }
        if i + 6 > image.len() {
            return Err(format!("boot image: truncated header at offset {i}"));
        }
        let length = u16::from_be_bytes([image[i + 1], image[i + 2]]) as usize; // 3 addr + data
        if length < 3 {
            return Err(format!("boot image: block length {length} < 3 at offset {i}"));
        }
        let data_len = length - 3;
        let address = u32::from_be_bytes([0, image[i + 3], image[i + 4], image[i + 5]]);
        let data_start = i + 6;
        let data_end = data_start + data_len;
        if data_end > image.len() {
            return Err(format!("boot image: truncated data at offset {data_start}"));
        }
        out.push((data_start, BootBlock { address, data: image[data_start..data_end].to_vec() }));
        i = data_end;
    }
    Ok(out)
}

/// Lay out a complete **self-boot EEPROM image** exactly as SigmaStudio does (reproduces the 2.1
/// reference board's `e2prom.bin` byte for byte):
///
/// 1. core control `0x081C` = [`HardwareConfig::eeprom_core_stop`] (core stopped, `0x0058` by
///    default),
/// 2. no-ops until the next write's data starts on a [`WRITEBACK_PAGE`] boundary,
/// 3. the interface registers `0x0800..=0x0807` (32 bytes, zero by default),
/// 4. parameter RAM from address 0 (`params`),
/// 5. program RAM from address 0 (`program`, already trimmed to the used length by the caller),
/// 6. the control registers `0x081C..=0x0827` one by one, then `0x081C` = run (see
///    [`HardwareConfig::emit_config_and_run`]),
/// 7. the end message `0x06` (end, wait for write-back).
///
/// Unlike the live download, which writes all 1024 program words because the DSP may still hold a
/// longer previous program, a self-boot starts from a reset chip, so the program stops at its last
/// used word as in SigmaStudio.
///
/// [`HardwareConfig::eeprom_core_stop`]: crate::hardware::HardwareConfig::eeprom_core_stop
/// [`HardwareConfig::emit_config_and_run`]: crate::hardware::HardwareConfig::emit_config_and_run
pub fn eeprom_image(
    hw: &crate::hardware::HardwareConfig,
    params: &[[u8; 4]],
    program: &[[u8; 5]],
) -> Vec<u8> {
    let mut out = Vec::new();
    write_block(&mut out, 0x081C, &(hw.eeprom_core_stop() as u16).to_be_bytes());
    // Pad so the interface block's DATA (after its 6-byte header) begins on a page boundary.
    while !(out.len() + 6).is_multiple_of(WRITEBACK_PAGE) {
        out.push(msg::NOP);
    }
    write_block(&mut out, addr::REGISTERS, &hw.interface_bytes());
    param_block(&mut out, 0, params);
    program_block(&mut out, 0, program);
    hw.emit_config_and_run_eeprom(&mut out);
    out.push(msg::END_WAIT_WRITEBACK);
    out
}

/// Check that a self-boot image of `len` bytes fits an EEPROM of `capacity` bytes.
pub fn check_eeprom_capacity(len: usize, capacity: usize) -> Result<(), String> {
    if len > capacity {
        Err(format!(
            "the self-boot image is {len} bytes but the EEPROM holds {capacity} bytes ({} kbit), so \
             nothing was written. Set the EEPROM size in Device ▸ Connection if the board has a \
             bigger one, or make the design smaller.",
            capacity * 8 / 1024
        ))
    } else {
        Ok(())
    }
}

/// The internal-address width (bytes) and page size of the 24Cxx serial EEPROM holding `size`
/// bytes. Up to 2 KB (24C01..24C16) the address is one byte, with the 256-byte block in the I2C
/// address's low bits, and pages are 8 (≤ 256 bytes) or 16 bytes; a 24C32 takes a 2-byte address
/// and 32-byte pages. From 8 KB up: a 2-byte address and the 64-byte pages SigmaStudio writes.
pub fn eeprom_geometry(size: usize) -> (u8, usize) {
    match size {
        0..=256 => (1, 8),
        257..=2048 => (1, 16),
        2049..=4096 => (2, 32),
        _ => (2, 64),
    }
}

/// Split an EEPROM write of `len` bytes into `(offset, length)` writes that never cross a `page`
/// boundary (a page write wraps inside its page otherwise) and carry at most `max_data` bytes.
pub fn eeprom_write_chunks(len: usize, page: usize, max_data: usize) -> Vec<(usize, usize)> {
    let (page, max_data) = (page.max(1), max_data.max(1));
    let mut out = Vec::new();
    let mut off = 0;
    while off < len {
        let n = (page - off % page).min(max_data).min(len - off);
        out.push((off, n));
        off += n;
    }
    out
}

/// The message for an EEPROM read-back that differs from the image, first at `offset` (`got` is
/// `None` when the read-back ended there).
pub fn eeprom_mismatch_message(offset: usize, expected: u8, got: Option<u8>) -> String {
    let read = match got {
        Some(b) => format!("read back {b:#04x}"),
        None => "the read-back ended there".into(),
    };
    format!(
        "EEPROM verify failed: byte {offset} ({offset:#06x}) was written as {expected:#04x} but {read}. \
         The EEPROM may be partially written and the board may not self-boot: write it again before \
         a power cycle."
    )
}

/// The byte offset of the first difference between what was written and what was read back
/// (`None` when they are equal; a short read differs where it ends).
pub fn first_mismatch(written: &[u8], read: &[u8]) -> Option<usize> {
    written
        .iter()
        .zip(read)
        .position(|(a, b)| a != b)
        .or_else(|| (read.len() != written.len()).then_some(written.len().min(read.len())))
}

#[cfg(test)]
mod tests {
    use super::*;

    // The 2.1 reference board's real EEPROM for byte-exact block validation.
    fn eeprom() -> Vec<u8> {
        crate::re_testdata::read("e2prom.bin")
    }

    #[test]
    #[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
    fn param_block_matches_real_eeprom() {
        let eeprom = eeprom();
        // Real param block: header at offset 64, data at 70, 115 params × 4 = 460 bytes.
        let mut params = Vec::new();
        for a in 0..115u32 {
            let off = 70 + a as usize * 4;
            params.push([eeprom[off], eeprom[off + 1], eeprom[off + 2], eeprom[off + 3]]);
        }
        let mut out = Vec::new();
        param_block(&mut out, 0, &params);
        // Compare against real header+data at offset 64..(64+6+460)
        assert_eq!(&out[..], &eeprom[64..64 + 6 + 460], "param block not byte-exact");
        // sanity: header
        assert_eq!(out[0], 0x01);
        assert_eq!(u16::from_be_bytes([out[1], out[2]]), (460 + 3) as u16);
    }

    #[test]
    #[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
    fn program_block_header_matches_real_eeprom() {
        let eeprom = eeprom();
        // Real program block: header at offset 530, data at 536.
        let mut out = Vec::new();
        // reuse the real program words straight from EEPROM for the header/format check
        let mut words = Vec::new();
        for i in 0..266usize {
            let off = 536 + i * 5;
            let mut w = [0u8; 5];
            w.copy_from_slice(&eeprom[off..off + 5]);
            words.push(w);
        }
        program_block(&mut out, 0, &words);
        assert_eq!(&out[..], &eeprom[530..530 + 6 + 1330], "program block not byte-exact");
        assert_eq!(u32::from_be_bytes([0, out[3], out[4], out[5]]), addr::PROGRAM_RAM);
    }

    #[test]
    fn decode_blocks_round_trips_write_block() {
        let mut img = Vec::new();
        write_block(&mut img, addr::PARAM_RAM + 5, &[0xAA, 0xBB, 0xCC, 0xDD]);
        write_block(&mut img, addr::PROGRAM_RAM, &[1, 2, 3, 4, 5]);
        let blocks = decode_blocks(&img).unwrap();
        assert_eq!(
            blocks,
            vec![
                BootBlock { address: addr::PARAM_RAM + 5, data: vec![0xAA, 0xBB, 0xCC, 0xDD] },
                BootBlock { address: addr::PROGRAM_RAM, data: vec![1, 2, 3, 4, 5] },
            ]
        );
    }

    #[test]
    #[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
    fn decode_blocks_matches_real_eeprom_param_block() {
        let eeprom = eeprom();
        // The real EEPROM begins its param block at offset 64; decoding from there yields a
        // block addressed at param RAM 0 whose data is the 460 param bytes.
        let blocks = decode_blocks(&eeprom[64..64 + 6 + 460]).unwrap();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].address, addr::PARAM_RAM);
        assert_eq!(blocks[0].data.len(), 460);
        assert_eq!(&blocks[0].data[..], &eeprom[70..70 + 460]);
    }

    #[test]
    fn decode_skips_nops_and_stops_at_any_end_message() {
        for end in [msg::END, msg::END_MULTI_WRITEBACK, msg::END_FALLING_EDGE, msg::END_WAIT_WRITEBACK] {
            let mut img = Vec::new();
            write_block(&mut img, 0x081C, &[0, 0x58]);
            img.extend([msg::NOP; 5]);
            write_block(&mut img, addr::PARAM_RAM, &[1, 2, 3, 4]);
            img.push(end);
            img.extend([0xFF; 7]); // whatever follows the end is not part of the image
            let blocks = decode_blocks(&img).unwrap();
            assert_eq!(blocks.len(), 2, "end {end:#04x}");
            assert_eq!(blocks[1].data, vec![1, 2, 3, 4]);
        }
        assert!(decode_blocks(&[msg::DELAY, 0, 1]).is_err(), "delay is not supported");
        assert!(decode_blocks(&[0x07]).is_err());
    }

    #[test]
    #[cfg_attr(not(oracles), ignore = "needs the private adau-editor-re repo (ADAU_RE_DIR)")]
    fn real_eeprom_decodes_to_its_seventeen_writes() {
        let eeprom = eeprom();
        let blocks = decode_blocks(&eeprom).unwrap();
        assert_eq!(blocks.len(), 17); // stop, interface, params, program, 12 registers, run
        assert_eq!(blocks[0], BootBlock { address: 0x081C, data: vec![0x00, 0x58] });
        assert_eq!(blocks[1], BootBlock { address: 0x0800, data: vec![0; 32] });
        assert_eq!(eeprom[0x7B2], msg::END_WAIT_WRITEBACK);
    }

    #[test]
    fn eeprom_chunks_never_cross_a_page() {
        let chunks = eeprom_write_chunks(200, 64, 62);
        assert_eq!(chunks, vec![(0, 62), (62, 2), (64, 62), (126, 2), (128, 62), (190, 2), (192, 8)]);
        assert_eq!(chunks.iter().map(|c| c.1).sum::<usize>(), 200);
        assert_eq!(eeprom_write_chunks(70, 32, 1000), vec![(0, 32), (32, 32), (64, 6)]);
        assert!(eeprom_write_chunks(0, 32, 32).is_empty());
    }
}
