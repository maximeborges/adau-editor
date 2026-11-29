# Security policy

## Reporting a vulnerability

Please report security issues privately rather than in a public issue: use GitHub's
**[private vulnerability reporting](https://github.com/maximeborges/adau-editor/security/advisories/new)**
(Security ▸ Report a vulnerability), or e-mail the maintainer at contact@maximeborg.es.

Include what you found, how to reproduce it (a project file or `.dspproj` if relevant), and the
version (Help ▸ About, or the release tag). This is a spare-time project, so please allow a few
weeks before disclosing publicly. Only the latest release is supported.

## What the tool can touch

adau-editor is not a network service, but it drives hardware and parses files from elsewhere:

- **It writes EEPROMs.** *Write EEPROM* overwrites the board's self-boot EEPROM; a wrong or corrupt
  image can leave the DSP silent, or loud, at every power-up. *Download (live)* and *Live* tuning
  write DSP RAM and registers on a running board. Check what is connected, and the volume, first.
- **It drives USB devices directly.** On Linux it talks to the kernel usbfs (no libusb). The
  supplied udev rule (`packaging/linux/70-adau-usbi.rules`) gives the logged-in user access to the
  ADI USBi IDs only; avoid blanket `MODE="0666"` rules.
- **The TCP/IP transport** speaks SigmaStudio's unauthenticated protocol (port 8086). Anyone who can
  reach a bridge on the network can reprogram the DSP; use it only on networks you trust.
- **File parsers**: `.adauproj` (MessagePack) and SigmaStudio `.dspproj` (.NET BinaryFormatter, read
  by a bounds-checked pure-Rust parser that never instantiates .NET objects). A crash or hang on a
  crafted file is a bug worth reporting.
