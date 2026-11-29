//! The ADAU1701 hardware-configuration window and its persistence.

use super::*;

/// Short label for a control register in the Hardware panel. Only 0x081C is named confidently (the
/// DSP core-control register, proven by the captures); the rest are shown as raw baseline registers
/// with a neutral label — we never invent a bitfield name we're unsure of. See docs/HARDWARE.md.
pub(crate) fn reg_short_name(addr: u16) -> &'static str {
    match addr {
        0x0800..=0x0807 => "Interface Reg",
        0x0808 => "GpioAll",
        0x081C => "DSP Core",
        0x081D => "Reserved",
        0x081E => "SerialOut1",
        0x081F => "SerialInput",
        0x0820 => "MpCfg0",
        0x0821 => "MpCfg1",
        0x0822 => "AnalogPower",
        0x0824 => "AuxADC En",
        0x0826 => "OscPwrDn",
        0x0827 => "DAC Setup",
        _ => "Reserved",
    }
}

/// Menu label for a serial-input framing mode (0x081F `M[2:0]`).
pub(crate) fn serial_in_mode_label(m: SerialInMode) -> &'static str {
    match m {
        SerialInMode::I2s => "I2S (L/R per pin)",
        SerialInMode::LeftJustified => "Left-justified",
        SerialInMode::Tdm => "TDM (slots on SDATA_IN0)",
        SerialInMode::RightJustified24 => "Right-justified 24-bit",
        SerialInMode::RightJustified20 => "Right-justified 20-bit",
        SerialInMode::RightJustified18 => "Right-justified 18-bit",
        SerialInMode::RightJustified16 => "Right-justified 16-bit",
    }
}

/// Menu label for a serial-output MSB position (0x081E `MSB[2:0]`).
pub(crate) fn msb_label(m: MsbPosition) -> &'static str {
    match m {
        MsbPosition::Delay1 => "delay by 1 (I2S)",
        MsbPosition::Delay0 => "delay by 0",
        MsbPosition::Delay8 => "delay by 8",
        MsbPosition::Delay12 => "delay by 12",
        MsbPosition::Delay16 => "delay by 16",
    }
}

/// Menu label for an MP-pin function nibble.
pub(crate) fn mp_func_label(f: MpFunction) -> String {
    match f {
        MpFunction::GpioInputDebounced => "GPIO input (debounced)".into(),
        MpFunction::GpioInput => "GPIO input".into(),
        MpFunction::GpioOutput => "GPIO output".into(),
        MpFunction::OpenCollector => "Open-collector output".into(),
        MpFunction::SerialPort => "Serial data port".into(),
        MpFunction::AuxAdc => "Aux ADC input".into(),
        MpFunction::Raw(n) => format!("Raw 0b{n:04b}"),
    }
}

/// The fixed serial signal an MP pin carries when set to "serial data port" (ADAU1701 datasheet:
/// MP0-3 = SDATA_IN0-3, MP4/5 = LRCLK_IN/BCLK_IN, MP6-9 = SDATA_OUT0-3, MP10/11 = LRCLK_OUT/BCLK_OUT).
pub(crate) fn mp_serial_signal(pin: usize) -> &'static str {
    match pin {
        0 => "SDATA_IN0",
        1 => "SDATA_IN1",
        2 => "SDATA_IN2",
        3 => "SDATA_IN3",
        4 => "LRCLK_IN",
        5 => "BCLK_IN",
        6 => "SDATA_OUT0",
        7 => "SDATA_OUT1",
        8 => "SDATA_OUT2",
        9 => "SDATA_OUT3",
        10 => "LRCLK_OUT",
        11 => "BCLK_OUT",
        _ => "?",
    }
}

/// Like [`mp_func_label`] but pin-aware: a "serial data port" pin shows its fixed signal role
/// (e.g. MP4 → "Serial data port: LRCLK_IN"), matching how SigmaStudio labels the GPIO table.
pub(crate) fn mp_func_label_pin(pin: usize, f: MpFunction) -> String {
    match f {
        MpFunction::SerialPort => format!("Serial data port: {}", mp_serial_signal(pin)),
        other => mp_func_label(other),
    }
}

/// Menu label for the control-ADC input filter code (0x0822 `FIL[1:0]`).
pub(crate) fn control_adc_filter_label(c: u32) -> &'static str {
    match c & 0b11 {
        0 => "4-bit hysteresis",
        1 => "5-bit hysteresis",
        2 => "Filter + hysteresis bypassed",
        _ => "LPF bypassed",
    }
}

/// The user's default hardware config: `hardware.txt` if present, else SigmaStudio's baseline
/// ([`HardwareConfig::default`]). File ▸ New, the examples and startup begin from it; opening a
/// project never changes it (only **Set as default** does).
pub(crate) fn load_default_hardware() -> HardwareConfig {
    hardware_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map_or_else(HardwareConfig::default, |t| parse_hardware(&t))
}

/// Parse `hardware.txt`: one `KEY=VALUE` per line — `reg.081C=001C` (hex), `emit_registers=0|1`
/// — over the baseline. Unknown/malformed lines are ignored (graceful).
pub(crate) fn parse_hardware(text: &str) -> HardwareConfig {
    let mut hw = HardwareConfig::default();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        if let Some(addr_hex) = k.strip_prefix("reg.") {
            if let (Ok(addr), Ok(val)) = (u16::from_str_radix(addr_hex, 16), u32::from_str_radix(v, 16)) {
                hw.set_reg(addr, val);
            }
        } else if k == "emit_registers" {
            hw.emit_registers = v != "0" && !v.eq_ignore_ascii_case("false");
        }
    }
    hw
}

/// `hw` in `hardware.txt` form (see [`parse_hardware`]).
pub(crate) fn hardware_text(hw: &HardwareConfig) -> String {
    let mut body = String::from("# adau-editor default ADAU1701 hardware config (see docs/HARDWARE.md)\n");
    body += &format!("emit_registers={}\n", if hw.emit_registers { 1 } else { 0 });
    // All modelled registers (extended 0x0800.. + the 0x081C..=0x0827 block) as raw hex; the
    // friendly controls are all derived from these, so this is a complete, lossless snapshot.
    for r in hw.all_regs() {
        body += &format!("reg.{:04X}={:0width$X}\n", r.addr, r.value, width = r.width as usize * 2);
    }
    body
}

/// Write `hw` as the user's default (`hardware.txt`).
fn save_default_hardware(hw: &HardwareConfig) -> Result<(), String> {
    let path = hardware_path().ok_or("no XDG_CONFIG_HOME / HOME")?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, hardware_text(hw)).map_err(|e| e.to_string())
}

impl App {
    /// **Set as default**: the current document's hardware config becomes the user's default
    /// (`hardware.txt`), for File ▸ New and the examples. The only place that writes the file.
    pub(crate) fn set_hardware_default(&mut self) {
        match save_default_hardware(&self.hw) {
            Ok(()) => self.set_status("Hardware configuration saved as the default for new projects."),
            Err(e) => self.set_status(format!("Couldn't save the default hardware configuration: {e}")),
        }
    }

    /// **Reset to default**: load the user's default hardware config into the current document (one
    /// undo step, like any panel edit).
    pub(crate) fn reset_hardware_to_default(&mut self) {
        self.hw = load_default_hardware();
        self.hardware_changed();
    }

    /// After an edit of the document's hardware config: drop the device-loaded marker so the next
    /// download picks up the new registers, and recheck the pin notes.
    fn hardware_changed(&mut self) {
        self.last = None; // force a recompile-aware re-flash to pick up new registers
        self.refresh_hw_notes();
    }

    // ---- Hardware-config pop-out (its own OS window / eframe viewport) ----
    pub(crate) fn hardware_window(&mut self, ctx: &egui::Context) {
        if self.hw_open {
            let mut keep = true;
            ctx.show_viewport_immediate(
                egui::ViewportId::from_hash_of("hardware-config"),
                egui::ViewportBuilder::default()
                    .with_title("Hardware configuration (ADAU1701)")
                    .with_inner_size([460.0, 760.0]),
                |vctx, _class| {
                    egui::CentralPanel::default().show(vctx, |ui| {
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            self.hardware_panel(ui);
                        });
                    });
                    self.note_viewport_interaction(vctx);
                    if vctx.input(|i| i.viewport().close_requested()) {
                        keep = false;
                    }
                },
            );
            self.hw_open = keep;
        }
    }

    pub(crate) fn hardware_panel(&mut self, ui: &mut egui::Ui) {
        let mut dirty = false;
        ui.heading("Hardware configuration");
        ui.label(egui::RichText::new(
            "ADAU1701 control registers included in every Download / Write EEPROM / Export. \
             Defaults are the values captured from a working ADAU1701 board; the controls below \
             edit specific register bits (datasheet-mapped). See docs/HARDWARE.md.",
        ));
        ui.separator();

        // --- Boot sequence (automatic, informational) ---
        ui.label(egui::RichText::new("Boot sequence").strong());
        let mut emit = self.hw.emit_registers;
        if ui
            .checkbox(&mut emit, "Configure + start the chip (emit registers)")
            .on_hover_text(
                "When on, the boot image writes 0x081C=STOP, then RAM, then the register \
                            block, then 0x081C=RUN — matching SigmaStudio. When off, RAM only (the \
                            historical byte-exact image).",
            )
            .changed()
        {
            self.hw.emit_registers = emit;
            dirty = true;
        }
        ui.label(egui::RichText::new(
            "Order: core STOP (0x0018) -> param RAM -> program RAM -> config block -> core RUN (0x001C).",
        ));

        // --- Audio ADCs (0x081C mute / 0x0822 power) ---
        ui.separator();
        ui.label(egui::RichText::new("Audio ADCs (ADC_IN0/1)").strong());
        ui.horizontal(|ui| {
            let mut m = self.hw.adc_muted();
            if ui.checkbox(&mut m, "Mute").on_hover_text("0x081C ADM (both ADCs)").changed() {
                self.hw.set_adc_muted(m);
                dirty = true;
            }
            let mut pd = self.hw.adc_power_down();
            if ui.checkbox(&mut pd, "Power down").on_hover_text("0x0822 AAPD (both ADCs)").changed() {
                self.hw.set_adc_power_down(pd);
                dirty = true;
            }
        });

        // --- Audio DACs (0x081C mute / 0x0822 per-DAC power) ---
        ui.separator();
        ui.label(egui::RichText::new("Audio DACs (DAC0..3)").strong());
        let mut dm = self.hw.dac_muted();
        if ui.checkbox(&mut dm, "Mute (all DACs)").on_hover_text("0x081C DAM").changed() {
            self.hw.set_dac_muted(dm);
            dirty = true;
        }
        ui.horizontal(|ui| {
            ui.label("Power down:");
            for n in 0..4 {
                let mut pd = self.hw.dac_power_down(n);
                if ui.checkbox(&mut pd, format!("DAC{n}")).on_hover_text("0x0822 D0PD..D3PD").changed() {
                    self.hw.set_dac_power_down(n, pd);
                    dirty = true;
                }
            }
        });

        // --- Reference (0x0822 VRPD / VBPD) ---
        ui.separator();
        ui.label(egui::RichText::new("Voltage reference").strong());
        ui.horizontal(|ui| {
            let mut r = self.hw.reference_power_down();
            if ui.checkbox(&mut r, "Power down").on_hover_text("0x0822 VRPD").changed() {
                self.hw.set_reference_power_down(r);
                dirty = true;
            }
            let mut b = self.hw.reference_buffer_power_down();
            if ui.checkbox(&mut b, "Power down buffer").on_hover_text("0x0822 VBPD").changed() {
                self.hw.set_reference_buffer_power_down(b);
                dirty = true;
            }
        });

        // --- Serial Input (0x081F) ---
        ui.separator();
        ui.label(egui::RichText::new("Serial Input (0x081F)").strong());
        let mut mode = self.hw.serial_in_mode();
        egui::ComboBox::from_label("Format").selected_text(serial_in_mode_label(mode)).show_ui(ui, |ui| {
            for m in [
                SerialInMode::I2s,
                SerialInMode::LeftJustified,
                SerialInMode::Tdm,
                SerialInMode::RightJustified24,
                SerialInMode::RightJustified20,
                SerialInMode::RightJustified18,
                SerialInMode::RightJustified16,
            ] {
                ui.selectable_value(&mut mode, m, serial_in_mode_label(m));
            }
        });
        if mode != self.hw.serial_in_mode() {
            self.hw.set_serial_in_mode(mode);
            // Reflect I2S/TDM into every Input node's channel labelling (other modes → I2S labels).
            let node_mode = if mode == SerialInMode::Tdm { InMode::Tdm } else { InMode::I2s };
            for n in &mut self.nodes {
                if let Kind::In { .. } = n.kind {
                    n.kind = Kind::In { mode: node_mode };
                }
            }
            dirty = true;
        }
        ui.horizontal(|ui| {
            let mut lp = self.hw.serial_in_lrclk_inverted();
            if ui.checkbox(&mut lp, "LRCLK inverted").on_hover_text("0x081F ILP").changed() {
                self.hw.set_serial_in_lrclk_inverted(lp);
                dirty = true;
            }
            let mut be = self.hw.serial_in_bclk_rising();
            if ui
                .checkbox(&mut be, "BCLK data change on rising edge")
                .on_hover_text("0x081F IBP (0 = falling, 1 = rising)")
                .changed()
            {
                self.hw.set_serial_in_bclk_rising(be);
                dirty = true;
            }
        });

        // --- DSP Core (0x081C + 0x081D) ---
        ui.separator();
        ui.label(egui::RichText::new("DSP Core (0x081C)").strong());
        let mut sr = self.hw.sample_rate();
        egui::ComboBox::from_label("Sample rate")
            .selected_text(match sr {
                SampleRate::Fs48k => "48 kHz (1x)",
                SampleRate::Fs96k => "96 kHz (2x)",
                SampleRate::Fs192k => "192 kHz (4x)",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut sr, SampleRate::Fs48k, "48 kHz (1x, 1024 instr)");
                ui.selectable_value(&mut sr, SampleRate::Fs96k, "96 kHz (2x, 512 instr)");
                ui.selectable_value(&mut sr, SampleRate::Fs192k, "192 kHz (4x, 256 instr)");
            });
        if sr != self.hw.sample_rate() {
            self.hw.set_sample_rate(sr);
            dirty = true;
        }
        ui.label(egui::RichText::new(
            "Program length / RAM modulo are allocated by the compiler. 0x081C run/stop (CR gate) and \
             the STOP/RUN toggle are driven automatically around the RAM load. 0x081D is a datasheet \
             Reserved register (baseline 0x08 replayed verbatim) — see the raw grid.",
        ));

        // --- Serial Output 1 (0x081E) ---
        ui.separator();
        ui.label(egui::RichText::new("Serial Output 1 / channels 0-7 (0x081E)").strong());
        ui.horizontal(|ui| {
            let mut ms = self.hw.serial_out_master();
            if ui.checkbox(&mut ms, "Master mode").on_hover_text("0x081E M/S").changed() {
                self.hw.set_serial_out_master(ms);
                dirty = true;
            }
            let mut tdm = self.hw.serial_out_tdm();
            if ui.checkbox(&mut tdm, "TDM enable").on_hover_text("0x081E TDM").changed() {
                self.hw.set_serial_out_tdm(tdm);
                dirty = true;
            }
        });
        ui.horizontal(|ui| {
            let mut lp = self.hw.serial_out_lrclk_inverted();
            if ui.checkbox(&mut lp, "LRCLK inverted").on_hover_text("0x081E OLRP").changed() {
                self.hw.set_serial_out_lrclk_inverted(lp);
                dirty = true;
            }
            let mut bp = self.hw.serial_out_bclk_rising();
            if ui.checkbox(&mut bp, "BCLK rising edge").on_hover_text("0x081E OBP").changed() {
                self.hw.set_serial_out_bclk_rising(bp);
                dirty = true;
            }
            let mut fs = self.hw.serial_out_framesync_pulse();
            if ui
                .checkbox(&mut fs, "Frame-sync pulse")
                .on_hover_text("0x081E FST (off = 50%-duty word clock, on = one-BCLK pulse)")
                .changed()
            {
                self.hw.set_serial_out_framesync_pulse(fs);
                dirty = true;
            }
        });
        let mut msb = self.hw.serial_out_msb_position();
        egui::ComboBox::from_label("MSB position").selected_text(msb_label(msb)).show_ui(ui, |ui| {
            for m in [
                MsbPosition::Delay1,
                MsbPosition::Delay0,
                MsbPosition::Delay8,
                MsbPosition::Delay12,
                MsbPosition::Delay16,
            ] {
                ui.selectable_value(&mut msb, m, msb_label(m));
            }
        });
        if msb != self.hw.serial_out_msb_position() {
            self.hw.set_serial_out_msb_position(msb);
            dirty = true;
        }
        let mut wl = self.hw.serial_out_word_length();
        egui::ComboBox::from_label("Word length")
            .selected_text(match wl {
                WordLength::Bits24 => "24-bit",
                WordLength::Bits20 => "20-bit",
                WordLength::Bits16 => "16-bit",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut wl, WordLength::Bits24, "24-bit");
                ui.selectable_value(&mut wl, WordLength::Bits20, "20-bit");
                ui.selectable_value(&mut wl, WordLength::Bits16, "16-bit");
            });
        if wl != self.hw.serial_out_word_length() {
            self.hw.set_serial_out_word_length(wl);
            dirty = true;
        }

        // --- GPIO / Multipurpose pins (0x0820 / 0x0821) ---
        ui.separator();
        ui.label(egui::RichText::new("GPIO / Multipurpose pins MP0-MP11 (0x0820/0x0821)").strong());
        if ui
            .button("All GPIO-input pins to Aux ADC (+ enable)")
            .on_hover_text(
                "Set every MP pin currently a GPIO input to Aux-ADC mode and enable the \
                            control ADC, so pots wired to those pins become readable. Leaves serial \
                            (SDATA) and output pins alone. Apply with Download (live), then in the \
                            Param Monitor use Watch and turn a pot — the address that moves is that \
                            pot (no MCU on that path, so polling is safe).",
            )
            .clicked()
        {
            let mut n = 0;
            for p in 0..12usize {
                if let Some(cfg) = self.hw.mp_pin(p) {
                    if matches!(cfg.func, MpFunction::GpioInputDebounced | MpFunction::GpioInput) {
                        self.hw.set_mp_pin(p, MpConfig { func: MpFunction::AuxAdc, invert: false });
                        n += 1;
                    }
                }
            }
            self.hw.set_control_adc_enabled(true);
            dirty = true;
            self.set_status(format!(
                "Set {n} GPIO-input MP pin(s) to Aux ADC + enabled control ADC — \
                                     Download (live) to apply, then Monitor→Watch to find pots."
            ));
        }
        if ui
            .button("All non-serial pins to Aux ADC (+ enable)")
            .on_hover_text(
                "More aggressive: set every MP pin that isn't a serial-data-port pin to \
                            Aux-ADC (covers pot pins that weren't in GPIO-input mode). Only 4 ADC \
                            channels exist, mapped to fixed pins, so extra pins are harmless.",
            )
            .clicked()
        {
            let mut n = 0;
            for p in 0..12usize {
                if let Some(cfg) = self.hw.mp_pin(p) {
                    if !matches!(cfg.func, MpFunction::SerialPort | MpFunction::AuxAdc) {
                        self.hw.set_mp_pin(p, MpConfig { func: MpFunction::AuxAdc, invert: false });
                        n += 1;
                    }
                }
            }
            self.hw.set_control_adc_enabled(true);
            dirty = true;
            self.set_status(format!(
                "Set {n} non-serial MP pin(s) to Aux ADC — Download (live), then \
                                     re-run the pot probe."
            ));
        }
        egui::CollapsingHeader::new("MP0-MP11 table").default_open(true).show(ui, |ui| {
            egui::Grid::new("hw-mp").num_columns(3).spacing([12.0, 4.0]).striped(true).show(ui, |ui| {
                ui.label(egui::RichText::new("Pin").strong());
                ui.label(egui::RichText::new("Function").strong());
                ui.label(egui::RichText::new("Invert").strong());
                ui.end_row();
                for p in 0..12usize {
                    let Some(cfg) = self.hw.mp_pin(p) else {
                        continue;
                    };
                    ui.label(format!("MP{p}"));
                    let mut func = cfg.func;
                    egui::ComboBox::from_id_salt(("mp-func", p))
                        .selected_text(mp_func_label_pin(p, func))
                        .width(220.0)
                        .show_ui(ui, |ui| {
                            for f in [
                                MpFunction::GpioInputDebounced,
                                MpFunction::GpioInput,
                                MpFunction::GpioOutput,
                                MpFunction::OpenCollector,
                                MpFunction::SerialPort,
                                MpFunction::AuxAdc,
                            ] {
                                ui.selectable_value(&mut func, f, mp_func_label_pin(p, f));
                            }
                            if let MpFunction::Raw(n) = cfg.func {
                                ui.selectable_value(
                                    &mut func,
                                    MpFunction::Raw(n),
                                    mp_func_label(MpFunction::Raw(n)),
                                );
                            }
                        });
                    // Invert is meaningful only for the direction/output functions.
                    let invertable = !matches!(func, MpFunction::AuxAdc | MpFunction::Raw(_));
                    let mut inv = cfg.invert && invertable;
                    let inv_resp = ui.add_enabled(invertable, egui::Checkbox::new(&mut inv, ""));
                    if func != cfg.func || (inv_resp.changed()) {
                        self.hw.set_mp_pin(p, MpConfig { func, invert: inv });
                        dirty = true;
                    }
                    ui.end_row();
                }
            });
            ui.label(egui::RichText::new(
                "Nibble per pin (0x0820=MP0..5, 0x0821=MP6..11). 'Aux ADC' (1111) also selects a \
                     pin as a control-ADC channel. GpioAll (0x0808) output/value bits and per-pin \
                     debounce time (0x081C GD) stay in the raw grid.",
            ));
        });

        // --- Control ADC (0x0824 enable + 0x0822 filter) ---
        ui.separator();
        ui.label(egui::RichText::new("Control ADC (0x0824 / 0x0822)").strong());
        let mut en = self.hw.control_adc_enabled();
        if ui.checkbox(&mut en, "Enable").on_hover_text("0x0824 AAEN").changed() {
            self.hw.set_control_adc_enabled(en);
            dirty = true;
        }
        let mut fil = self.hw.control_adc_filter();
        egui::ComboBox::from_label("Input filter").selected_text(control_adc_filter_label(fil)).show_ui(
            ui,
            |ui| {
                for c in 0..4u32 {
                    ui.selectable_value(&mut fil, c, control_adc_filter_label(c));
                }
            },
        );
        if fil != self.hw.control_adc_filter() {
            self.hw.set_control_adc_filter(fil);
            dirty = true;
        }
        ui.label(egui::RichText::new(
            "Individual Adc0..3 channels are selected by setting the matching MP pin to 'Aux ADC' \
             (0x0824 has only the master AAEN bit).",
        ));

        // --- Interface / Raw registers (full modelled set) ---
        ui.separator();
        egui::CollapsingHeader::new("Interface / Raw registers (0x0800 - 0x0827)").default_open(false).show(
            ui,
            |ui| {
                ui.label(egui::RichText::new(
                    "Interface Registers Reg0..7 (0x0800-0x0807, 'Force By SPI') + GpioAll (0x0808) + \
                     the config block 0x081C-0x0827. Value / baseline / * = differs from baseline. \
                     The friendly controls above edit these same bits; edit raw hex for anything unmapped.",
                ));
                let baseline = HardwareConfig::baseline();
                egui::Grid::new("hw-regs").num_columns(3).spacing([12.0, 4.0]).striped(true).show(ui, |ui| {
                    ui.label(egui::RichText::new("Register").strong());
                    ui.label(egui::RichText::new("Value (hex)").strong());
                    ui.label(egui::RichText::new("Baseline").strong());
                    ui.end_row();
                    // Collect (addr,width,value) first to avoid borrowing self.hw while mutating.
                    let rows: Vec<(u16, u8, u32)> =
                        self.hw.all_regs().iter().map(|r| (r.addr, r.width, r.value)).collect();
                    for (addr, width, value) in rows {
                        let nibbles = width as usize * 2;
                        let name = reg_short_name(addr);
                        ui.label(format!("{name} 0x{addr:04X}"));
                        let max = if width >= 4 { u32::MAX } else { (1u32 << (width as u32 * 8)) - 1 };
                        // Commit on Enter / focus loss only: a half-typed value must never reach
                        // the running DSP (Live) as an intermediate register setting.
                        let mut v = value;
                        let resp = ui.add(
                            egui::DragValue::new(&mut v)
                                .hexadecimal(nibbles, false, true)
                                .range(0..=max)
                                .speed(0.0)
                                .update_while_editing(false),
                        );
                        if resp.changed() && v != value {
                            self.hw.set_reg(addr, v);
                            dirty = true;
                        }
                        let base = baseline.reg(addr).unwrap_or(0);
                        if value != base {
                            ui.label(
                                egui::RichText::new(format!("{base:0nibbles$X} *"))
                                    .color(Color32::from_rgb(240, 170, 90)),
                            )
                            .on_hover_text("Differs from the captured baseline / reset default.");
                        } else {
                            ui.label(egui::RichText::new(format!("{base:0nibbles$X}")).weak());
                        }
                        ui.end_row();
                    }
                });
                ui.label(egui::RichText::new(
                    "* = modified. Extended regs 0x0800-0x0808 are emitted only when changed, so an \
                     unmodified config stays byte-identical to the captured image.",
                ));
            },
        );

        ui.add_space(8.0);
        ui.separator();
        // The config belongs to this project; the default (`hardware.txt`) is what new projects
        // and the examples start from.
        let default = load_default_hardware();
        let mut reset_default = false;
        ui.horizontal(|ui| {
            if ui
                .button("Set as default")
                .on_hover_text("Use this configuration for new projects and the examples.")
                .clicked()
            {
                self.set_hardware_default();
            }
            if ui
                .add_enabled(self.hw != default, egui::Button::new("Reset to default"))
                .on_hover_text("Replace this project's configuration with your default.")
                .clicked()
            {
                reset_default = true;
            }
            if ui
                .button("Reset to baseline")
                .on_hover_text("SigmaStudio's default register values.")
                .clicked()
            {
                self.hw = HardwareConfig::baseline();
                dirty = true;
            }
            if ui.button("Close").clicked() {
                self.hw_open = false;
            }
        });
        if self.hw != default {
            ui.label(
                egui::RichText::new("Differs from your default.").color(Color32::from_rgb(240, 170, 90)),
            )
            .on_hover_text("Set as default to make new projects start from this configuration.");
        }

        if reset_default {
            self.reset_hardware_to_default();
        } else if dirty {
            self.hardware_changed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::DocAction;

    /// An app whose config dir is a fresh temp dir for this thread only (never the user's, and not
    /// shared with tests running in parallel), and that dir.
    fn test_app(tag: &str) -> (App, std::path::PathBuf) {
        let cfg =
            std::env::temp_dir().join(format!("adau-editor-test-hwdefault-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&cfg);
        crate::settings::TEST_CONFIG_DIR.with(|d| *d.borrow_mut() = Some(cfg.clone()));
        (App::new_demo(), cfg)
    }

    fn done(cfg: std::path::PathBuf) {
        crate::settings::TEST_CONFIG_DIR.with(|d| *d.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(cfg);
    }

    /// A non-default config: MP0 as a GPIO output, registers not emitted.
    fn custom() -> HardwareConfig {
        let mut hw = HardwareConfig::default();
        hw.set_mp_pin(0, MpConfig { func: MpFunction::GpioOutput, invert: false });
        hw.emit_registers = false;
        assert_ne!(hw, HardwareConfig::default());
        hw
    }

    #[test]
    fn opening_a_project_leaves_the_default_alone() {
        let (mut app, cfg) = test_app("open");
        app.hw = custom();
        app.set_hardware_default();
        let path = hardware_path().unwrap();
        let before = std::fs::read(&path).unwrap();

        let mut other = custom();
        other.set_mp_pin(1, MpConfig { func: MpFunction::AuxAdc, invert: false });
        other.emit_registers = true;
        app.hw = other.clone();
        let proj = cfg.join("other.adauproj");
        std::fs::write(&proj, app.to_doc().to_bytes()).unwrap();
        app.hw = HardwareConfig::default();

        app.perform(DocAction::Open(Some(proj)));
        assert_eq!(app.hw, other, "the project's own registers are loaded");
        assert_eq!(std::fs::read(&path).unwrap(), before, "hardware.txt is unchanged");
        assert_eq!(load_default_hardware(), custom());
        done(cfg);
    }

    #[test]
    fn new_starts_from_the_default() {
        let (mut app, cfg) = test_app("new");
        app.hw = custom();
        app.perform(DocAction::New);
        assert_eq!(app.hw, HardwareConfig::default(), "no hardware.txt: SigmaStudio's baseline");
        assert!(!hardware_path().unwrap().exists());
        assert!(!app.is_dirty());
        done(cfg);
    }

    #[test]
    fn set_as_default_then_new_and_examples_use_it() {
        let (mut app, cfg) = test_app("set");
        app.hw = custom();
        app.set_hardware_default();
        assert!(app.status.contains("default"), "{}", app.status);
        app.hw = HardwareConfig::default();
        app.perform(DocAction::New);
        assert_eq!(app.hw, custom());

        // An example starts from the same default, emit flag included.
        app.hw = HardwareConfig::default();
        app.perform(DocAction::Example(crate::demos::EXAMPLES.len() - 1));
        assert_eq!(app.hw, custom());

        // Reset to default loads it back into the document, as one undo step.
        app.hw = HardwareConfig::default();
        app.saved_sig = app.doc_sig();
        app.reset_history();
        app.reset_hardware_to_default();
        assert_eq!(app.hw, custom());
        app.history.observe(app.to_doc().to_bytes(), true);
        assert!(app.is_dirty());
        app.undo();
        assert_eq!(app.hw, HardwareConfig::default());
        done(cfg);
    }

    #[test]
    fn undo_and_redo_of_a_hardware_edit_dont_write_the_default() {
        let (mut app, cfg) = test_app("undo");
        app.saved_sig = app.doc_sig();
        app.reset_history();
        app.hw.set_mp_pin(3, MpConfig { func: MpFunction::GpioOutput, invert: true });
        let edited = app.hw.clone();
        app.history.observe(app.to_doc().to_bytes(), true);
        app.undo();
        assert_eq!(app.hw, HardwareConfig::default());
        app.redo();
        assert_eq!(app.hw, edited);
        assert!(!hardware_path().unwrap().exists(), "undo/redo never write hardware.txt");
        done(cfg);
    }

    #[test]
    fn default_file_round_trips() {
        let hw = custom();
        assert_eq!(parse_hardware(&hardware_text(&hw)), hw);
    }
}
