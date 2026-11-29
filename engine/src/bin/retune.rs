//! Retune ADAU1701 coefficients by name in a self-boot EEPROM image, without recompiling.
//!
//! ```text
//! retune <eeprom.bin> <spi_map.dat> [name=value ...] [-o out.bin]
//! ```
//!
//! Each `name=value` sets the 5.23 parameter word at the address `spi_map.dat` gives for that
//! coefficient. The image's messages are walked with [`download::decode_blocks_at`]; every write
//! to parameter RAM that covers the address is patched in place, and every other byte (core-stop
//! write, NOP padding, interface registers, program, control registers, end message, an EEPROM
//! dump's unused tail) is kept as it is. With no overrides the output equals the input.

use sigma100::download::{self, addr};
use sigma100::fixed::Q5_23;
use std::collections::HashMap;
use std::process::ExitCode;

const USAGE: &str = "usage: retune <eeprom.bin> <spi_map.dat> [name=value ...] [-o out.bin]";
const DEFAULT_OUT: &str = "retuned.bin";

/// Parsed command line.
#[derive(Debug, PartialEq)]
struct Args {
    image: String,
    spi_map: String,
    overrides: Vec<(String, f64)>,
    out: String,
}

/// What a run of the tool should do.
#[derive(Debug, PartialEq)]
enum Command {
    Help,
    Retune(Args),
}

/// Parse the arguments after the program name. Errors are usage errors.
fn parse_args(args: &[String]) -> Result<Command, String> {
    let mut positional = Vec::new();
    let mut overrides = Vec::new();
    let mut out = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-h" | "--help" => return Ok(Command::Help),
            "-o" => match it.next() {
                Some(path) if out.is_none() => out = Some(path.clone()),
                Some(_) => return Err("-o given more than once".into()),
                None => return Err("-o needs an output path".into()),
            },
            _ if a.contains('=') => {
                let (name, value) = a.split_once('=').unwrap();
                overrides.push((name.to_string(), parse_value(name, value)?));
            }
            _ if a.starts_with('-') => return Err(format!("unknown option `{a}`")),
            _ => positional.push(a.clone()),
        }
    }
    match <[String; 2]>::try_from(positional) {
        Ok([image, spi_map]) => Ok(Command::Retune(Args {
            image,
            spi_map,
            overrides,
            out: out.unwrap_or_else(|| DEFAULT_OUT.to_string()),
        })),
        Err(p) if p.len() < 2 => Err("expected an EEPROM image and a spi_map.dat".into()),
        Err(p) => Err(format!("unexpected argument `{}`", p[2])),
    }
}

/// A coefficient value: a finite number inside the 5.23 range (no silent saturation).
fn parse_value(name: &str, value: &str) -> Result<f64, String> {
    if name.is_empty() {
        return Err(format!("`={value}`: missing coefficient name"));
    }
    let v: f64 = value.trim().parse().map_err(|_| format!("{name}: `{value}` is not a number"))?;
    let max = Q5_23(0x07FF_FFFF).to_f64();
    let min = Q5_23(-0x0800_0000).to_f64();
    if !v.is_finite() || v < min || v > max {
        return Err(format!("{name}: {value} is outside the 5.23 range [{min}, {max}]"));
    }
    Ok(v)
}

/// `spi_map.dat`: one `name address` pair per line (SigmaStudio's format).
fn parse_spi_map(text: &str) -> Result<HashMap<String, u16>, String> {
    let mut map = HashMap::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let entry = match line.split_whitespace().collect::<Vec<_>>()[..] {
            [name, a] => a.parse::<u16>().ok().filter(|&a| a < addr::PROGRAM_RAM as u16).map(|a| (name, a)),
            _ => None,
        };
        let (name, a) =
            entry.ok_or_else(|| format!("spi_map line {}: expected `name address`, got `{line}`", n + 1))?;
        map.insert(name.to_string(), a);
    }
    Ok(map)
}

/// One patched parameter word.
#[derive(Debug, PartialEq)]
struct Change {
    name: String,
    address: u16,
    /// Byte offset of the word in the image.
    offset: usize,
    old: [u8; 4],
    new: [u8; 4],
}

/// Set each named coefficient in `image` to its value; returns the patched image and what changed.
/// Every parameter-RAM write covering a coefficient's address is patched (the last one is what the
/// DSP keeps; patching all keeps them consistent).
fn retune(
    image: &[u8],
    map: &HashMap<String, u16>,
    overrides: &[(String, f64)],
) -> Result<(Vec<u8>, Vec<Change>), String> {
    let blocks = download::decode_blocks_at(image)?;
    let mut out = image.to_vec();
    let mut changes = Vec::new();
    for (name, value) in overrides {
        let &address =
            map.get(name).ok_or_else(|| format!("unknown coefficient `{name}` (not in spi_map)"))?;
        let new = Q5_23::from_f64(*value).to_be_bytes();
        let a = address as u32;
        let mut found = false;
        for (data_off, b) in &blocks {
            let words = b.data.len() as u32 / 4;
            if b.address < addr::PROGRAM_RAM && (b.address..b.address + words).contains(&a) {
                let offset = data_off + (a - b.address) as usize * 4;
                let old: [u8; 4] = out[offset..offset + 4].try_into().unwrap();
                out[offset..offset + 4].copy_from_slice(&new);
                changes.push(Change { name: name.clone(), address, offset, old, new });
                found = true;
            }
        }
        if !found {
            return Err(format!("`{name}` (address {address}) isn't written by any parameter-RAM block"));
        }
    }
    Ok((out, changes))
}

fn run(args: Args) -> Result<(), String> {
    let image = std::fs::read(&args.image).map_err(|e| format!("{}: {e}", args.image))?;
    let text = std::fs::read_to_string(&args.spi_map).map_err(|e| format!("{}: {e}", args.spi_map))?;
    let map = parse_spi_map(&text).map_err(|e| format!("{}: {e}", args.spi_map))?;
    let (out, changes) = retune(&image, &map, &args.overrides)?;
    for c in &changes {
        eprintln!(
            "set {} (address {}, byte {}): {:02X?} -> {:02X?} ({})",
            c.name,
            c.address,
            c.offset,
            c.old,
            c.new,
            Q5_23::from_be_bytes(c.new).to_f64()
        );
    }
    std::fs::write(&args.out, &out).map_err(|e| format!("{}: {e}", args.out))?;
    eprintln!("wrote {} ({} bytes)", args.out, out.len());
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse_args(&args) {
        Ok(Command::Help) => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Ok(Command::Retune(a)) => match run(a) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("retune: {e}");
                ExitCode::FAILURE
            }
        },
        Err(e) => {
            eprintln!("retune: {e}\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sigma100::compile::{compile_ic, CompiledProgram};
    use sigma100::hardware::HardwareConfig;
    use sigma100::schematic::{Boundary, Ic, PinRef};

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    /// `In → Gain → EQ1940Single → DAC0` with distinct coefficient values.
    fn design() -> CompiledProgram {
        let mut ic = Ic::new();
        let input = ic.add_boundary("ICSigma100In", Boundary::In { in_channels: 2 });
        let gain = ic.add("Gain1940AlgNS", vec![0.5]);
        let eq = ic.add("EQ1940Single", vec![0.9, -1.8, 0.95, 1.7, -0.75]);
        let out = ic.add_boundary("ICSigma100Out", Boundary::Out { digout: 8 });
        ic.connect(PinRef { cell: input, pin: 1 }, PinRef { cell: gain, pin: 1 });
        ic.connect(PinRef { cell: gain, pin: 2 }, PinRef { cell: eq, pin: 1 });
        ic.connect(PinRef { cell: eq, pin: 2 }, PinRef { cell: out, pin: 1 });
        compile_ic(&ic).unwrap()
    }

    #[test]
    fn retunes_one_word_of_an_eeprom_image() {
        let c = design();
        let image = c.eeprom_image(&HardwareConfig::default());
        let map = parse_spi_map(&c.spi_map_dat()).unwrap();
        let (name, address) = c.spi_map[3].clone();

        let (out, changes) = retune(&image, &map, &[(name.clone(), 0.25)]).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(out.len(), image.len());
        let differing: Vec<usize> = (0..out.len()).filter(|&i| out[i] != image[i]).collect();
        assert!(
            !differing.is_empty()
                && differing.iter().all(|i| (changes[0].offset..changes[0].offset + 4).contains(i))
        );

        // Decoded, only that parameter word differs.
        let before = download::decode_blocks(&image).unwrap();
        let after = download::decode_blocks(&out).unwrap();
        assert_eq!(before.len(), after.len());
        let mut patched = 0;
        for (b, a) in before.iter().zip(&after) {
            assert_eq!(b.address, a.address);
            if b.address == addr::PARAM_RAM {
                for (w, (bw, aw)) in b.data.chunks(4).zip(a.data.chunks(4)).enumerate() {
                    if w == address as usize {
                        assert_eq!(aw, Q5_23::from_f64(0.25).to_be_bytes());
                        assert_eq!(bw, c.param_ram_words(1024)[w]);
                        patched += 1;
                    } else {
                        assert_eq!(aw, bw, "param word {w}");
                    }
                }
            } else {
                assert_eq!(a, b);
            }
        }
        assert_eq!(patched, 1);

        // No overrides: byte-identical.
        assert_eq!(retune(&image, &map, &[]).unwrap().0, image);
    }

    #[test]
    fn errors_instead_of_panicking() {
        let c = design();
        let image = c.eeprom_image(&HardwareConfig::default());
        let map = parse_spi_map(&c.spi_map_dat()).unwrap();
        assert!(retune(&image, &map, &[("nope".into(), 1.0)]).unwrap_err().contains("unknown coefficient"));
        // An address the image doesn't write.
        let mut far = map.clone();
        far.insert("far".into(), 1000);
        assert!(retune(&image, &far, &[("far".into(), 1.0)]).unwrap_err().contains("isn't written"));
        // Not a boot image.
        assert!(retune(&[0x02, 0, 0], &map, &[]).is_err());

        assert!(parse_spi_map("a 1\nbroken\n").unwrap_err().contains("line 2"));
        assert!(parse_spi_map("a 1024\n").is_err());
        assert_eq!(parse_spi_map("a 1\r\n\r\nb 7\r\n").unwrap().len(), 2);

        assert!(parse_args(&args(&["img", "map", "-o"])).unwrap_err().contains("-o needs"));
        assert!(parse_args(&args(&["img"])).is_err());
        assert!(parse_args(&args(&["img", "map", "extra"])).unwrap_err().contains("extra"));
        assert!(parse_args(&args(&["img", "map", "-x"])).unwrap_err().contains("unknown option"));
        assert!(parse_args(&args(&["img", "map", "g=abc"])).unwrap_err().contains("not a number"));
        assert!(parse_args(&args(&["img", "map", "g=NaN"])).is_err());
        assert!(parse_args(&args(&["img", "map", "g=16"])).unwrap_err().contains("range"));
        assert!(parse_args(&args(&["img", "map", "=1"])).is_err());
        assert_eq!(parse_args(&args(&["--help"])).unwrap(), Command::Help);
        assert_eq!(
            parse_args(&args(&["img", "map", "g=-1.5", "-o", "x.bin"])).unwrap(),
            Command::Retune(Args {
                image: "img".into(),
                spi_map: "map".into(),
                overrides: vec![("g".into(), -1.5)],
                out: "x.bin".into(),
            })
        );
        // Unreadable input files.
        let missing = Args {
            image: "/nonexistent/e2prom.bin".into(),
            spi_map: "/nonexistent/spi_map.dat".into(),
            overrides: vec![],
            out: "/nonexistent/out.bin".into(),
        };
        assert!(run(missing).unwrap_err().contains("/nonexistent/e2prom.bin"));
    }
}
