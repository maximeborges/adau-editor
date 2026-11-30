//! `sigma100`: a DSP compiler and toolkit for the Analog Devices ADAU1701 ("Sigma100" core).
//!
//! It turns a schematic of SigmaStudio cells into a 1024-word program, parameter RAM, `spi_map`
//! and self-boot EEPROM image, and talks to the chip. SigmaStudio's compiler and cell-library
//! behaviour was determined by analysing SigmaStudio for interoperability; output is checked
//! byte-for-byte against SigmaStudio's own where a reference exists.
//!
//! Main entry points:
//! - [`compile::compile_ic`]: a [`schematic::Ic`] → [`compile::CompiledProgram`] (program words,
//!   parameter RAM, `spi_map`, exporters such as `eeprom_image`).
//! - [`optimise::compile`]: the same with a [`optimise::CompilerMode`] (SigmaStudio-identical or
//!   optimised).
//! - [`dspproj`]: import SigmaStudio `.dspproj` projects.
//! - [`device`]: the [`device::Device`] trait over USBi, TCP/IP and the simulator.
//! - [`sim`]: an instruction-level interpreter of the core.
//!
//! See `docs/internals/` in the repository for how it works.

pub mod asm;
pub mod catalog;
pub mod catalog_data;
pub mod catalog_grown;
pub mod catalog_names;
pub mod catalog_repeat;
pub mod compile;
pub mod curves;
pub mod cyusb;
pub mod delay;
pub mod device;
pub mod download;
pub mod dspproj;
pub mod filter;
pub mod fixed;
pub mod hardware;
pub mod hazard;
pub mod native;
pub mod optimise;
pub mod params;
pub mod reconstruct;
pub mod recover;
pub mod safeload;
pub mod schematic;
pub mod sigma_defaults;
pub mod sim;
pub mod simdev;
pub mod support;
pub mod tcp;
pub mod usbi;
pub mod word;

/// SigmaStudio reference files from the private adau-editor-re repo (tests only; see build.rs).
#[cfg(test)]
#[path = "../tests/common/re_testdata.rs"]
mod re_testdata;

pub use fixed::Q5_23;
