//! Raw USBi probe: open the dongle and print every vendor transfer's result, incl. the 0xB5/0xB6
//! status bytes (0x01 = the I2C target acknowledged, 3 = nothing answered). Harmless with or without
//! a board attached (the only write is param RAM word 0 = 0). `cargo run --example usbi_probe`.
use nusb::transfer::{ControlIn, ControlOut, ControlType, Recipient};
use nusb::MaybeFuture;
use std::time::Duration;

fn main() {
    let t = Duration::from_millis(1000);
    let info = nusb::list_devices()
        .wait()
        .unwrap()
        .find(|d| d.vendor_id() == 0x0456 && d.product_id() == 0x7031)
        .expect("no 0456:7031");
    println!("found {:?} {:?}", info.manufacturer_string(), info.product_string());
    let dev = info.open().wait().expect("open");
    let iface = dev.claim_interface(0).wait().expect("claim");
    println!("opened + claimed interface 0");
    let ack = |addr: u16, req: u8| {
        iface
            .control_in(
                ControlIn {
                    control_type: ControlType::Vendor,
                    recipient: Recipient::Device,
                    request: req,
                    value: addr,
                    index: 0,
                    length: 1,
                },
                t,
            )
            .wait()
    };
    let out = |req: u8, addr: u16, data: &[u8]| {
        iface
            .control_out(
                ControlOut {
                    control_type: ControlType::Vendor,
                    recipient: Recipient::Device,
                    request: req,
                    value: addr,
                    index: 0x0100,
                    data,
                },
                t,
            )
            .wait()
    };
    let inn = |addr: u16, len: u16| {
        iface
            .control_in(
                ControlIn {
                    control_type: ControlType::Vendor,
                    recipient: Recipient::Device,
                    request: 0xB4,
                    value: addr,
                    index: 0,
                    length: len,
                },
                t,
            )
            .wait()
    };
    for &addr in &[0x34u16, 0x68, 0xA0, 0x50] {
        println!("--- I2C addr {addr:#04x}");
        // read core control register 0x081C (2 B)
        println!("  B3 select 081C : {:?}", out(0xB3, addr, &[0x08, 0x1C]));
        println!("  B5 ack         : {:?}", ack(addr, 0xB5));
        println!("  B4 read 2      : {:?}", inn(addr, 2));
        println!("  B6 ack         : {:?}", ack(addr, 0xB6));
        // a harmless write: param RAM word 0 = 0 (nothing on the bus anyway)
        println!("  B2 write 0000  : {:?}", out(0xB2, addr, &[0x00, 0x00, 0, 0, 0, 0]));
        println!("  B5 ack         : {:?}", ack(addr, 0xB5));
    }
}
