//! Multi-channel delay cells (`MultCtrlDelGrowAlg`, `MultCtrlFracDelGrow{,AllPass,Fixed}Alg`). Their
//! captured templates are empty stubs (get_Code reads a UI control a headless capture never builds),
//! so the body is generated here as a line-for-line port of SigmaStudio's ADICtrls `Code`
//! getters (behaviour determined by analysing SigmaStudio for interoperability). Operands carry real pin names (`I<k>_in` / `O<k>_out`); a unit is one channel, pins
//! `[I0, O0, I1, O1, …]`. Names are emitted with `Text` = "" as in the other captured templates
//! (the compiler re-inserts it into spi_map names).

/// SigmaStudio's default "max delay" combo selection for a freshly placed delay cell (samples of
/// buffer reserved per channel, `#auto = auto + N`) — oracle-confirmed.
pub const DEFAULT_MAX_DELAY: u32 = 1;

/// The whole-sample delay as the Optimised compiler builds it (`optimise.rs`): SigmaStudio's
/// `MultCtrlDelGrowAlg` with each channel's write moved before its read, so a Delay of 0 is a
/// wire. Same pins, coefficient and data layout; see [`delay_body`].
pub const WRITE_FIRST_DELAY: &str = "OptDelay";

/// The cells generated here.
pub fn is_delay(cell_type: &str) -> bool {
    matches!(
        cell_type,
        "MultCtrlDelGrowAlg"
            | WRITE_FIRST_DELAY
            | "MultCtrlFracDelGrowAlg"
            | "MultCtrlFracDelGrowAllPassAlg"
            | "MultCtrlFracDelGrowFixedAlg"
    )
}

/// `(get_Code text lines, pin layout)` for `units` channels with `max_delay` samples of buffer each,
/// or `None` if `cell_type` isn't a delay cell.
///
/// `MultCtrlDelGrowAlg` reads `buff` and then writes the input at `buff + Delay`. Data RAM is
/// circular (an address moves down one word per sample), so the word written at `buff + d` is
/// read at `buff` d samples later: Delay 1..=max works, but a Delay of 0 writes the word the cell
/// has just read, and the read gets whatever the circular RAM brings round to `buff` instead: the
/// nearest written address above the line (a neighbouring cell's data, a few samples old) or, with
/// nothing above it, the cell's own input almost a full 2048-sample cycle (~43 ms) late. That is
/// SigmaStudio's own code, byte-exact (oracles `MultCtrlDelGrowAlg`, `MultCtrlDelGrowAlg@8`), and
/// its UI offers 0 (the default). [`WRITE_FIRST_DELAY`] writes first, so 0 reads this sample's
/// input; 1..=max are unchanged. The fractional delays already write first: Delay 0 is a wire.
pub fn delay_body(cell_type: &str, units: u16, max_delay: u32) -> Option<(Vec<String>, String)> {
    let n = units.max(1) as usize;
    let mut l: Vec<String> = vec!["START_CELL".into()];
    let mut push = |s: String| l.push(s);
    let layout = (0..n).map(|k| format!("I{k} O{k}")).collect::<Vec<_>>().join(" ");
    match cell_type {
        "MultCtrlDelGrowAlg" | WRITE_FIRST_DELAY => {
            let write_first = cell_type == WRITE_FIRST_DELAY;
            push("#define_spi_coeff _@inst @auto_coeff".into());
            for k in 0..n {
                let i = 2 * k;
                push(format!("#define_data I{k}_in auto"));
                push(format!("#define_data O{k}_out auto"));
                push(format!("#define_data buff{i}_@inst auto"));
                push(format!("#auto = auto + {max_delay}"));
            }
            push("xreg = coeff[_@inst];".into());
            for k in 0..n {
                let i = 2 * k;
                let read = [
                    format!("accum0 = 0 + coeff[2_POW_P0]*data[buff{i}_@inst];"),
                    format!("data[O{k}_out] = accum0;"),
                ];
                let write = [
                    format!("accum0 = 0 + coeff[2_POW_P0]*data[I{k}_in];"),
                    format!("data[buff{i}_@inst + xreg] = accum0;"),
                ];
                if write_first {
                    push(write[0].clone());
                    if k == 0 {
                        // Keep two words between the `xreg` load and its first indexed use, as
                        // SigmaStudio's own fractional delays do (`xreg = …; accum0 = in; nop;`).
                        push("nop;".into());
                    }
                    push(write[1].clone());
                    read.into_iter().for_each(&mut push);
                } else {
                    read.into_iter().chain(write).for_each(&mut push);
                }
            }
        }
        "MultCtrlFracDelGrowAlg" | "MultCtrlFracDelGrowAllPassAlg" | "MultCtrlFracDelGrowFixedAlg" => {
            // Only the plain fractional delay has a separate interpolation scaling coeff.
            let scaled = cell_type == "MultCtrlFracDelGrowAlg";
            let scale = if scaled { "scalingfactor" } else { "Limit1buffersize" };
            push("#define_spi_coeff Limit1buffersize @auto_coeff".into());
            push("#define_spi_coeff _@inst @auto_coeff".into());
            if scaled {
                push("#define_spi_coeff scalingfactor @auto_coeff".into());
            }
            push("#define_data lowpointer_@inst auto".into());
            push("#define_data fractional_@inst auto".into());
            for k in 0..n {
                let i = 2 * k;
                push(format!("#define_data I{k}_in auto"));
                push(format!("#define_data O{k}_out auto"));
                push(format!("#define_data buff{i}_old_@inst auto"));
                push(format!("#define_data buff{i}_frac_@inst auto"));
                push(format!("#auto = auto + {max_delay}"));
                push("xreg = coeff[Limit1buffersize];".into());
                push(format!("accum0 = 0 + coeff[2_POW_P0]*data[I{k}_in];"));
                push("nop;".into());
                push(format!("data[buff{i}_old_@inst + xreg] = accum0;"));
            }
            push("xreg=coeff[_@inst];".into());
            push(format!("accum0 = 0 + coeff[{scale}]*data[one];"));
            push(format!("accum0 = accum0 - coeff[{scale}]*data[xreg];"));
            push("data[lowpointer_@inst]=accum0;".into());
            // `if (!(Dsp is IDspSigmaCode2ndto3rd))` — true for the ADAU1701 (oracle-confirmed).
            push("nop".into());
            push("data[fractional_@inst]=accum0_shiftleft23;".into());
            push("yreg = data[lowpointer_@inst];".into());
            push("xreg = coeff[yreg];".into());
            push("nop".into());
            push("yreg = data[fractional_@inst];".into());
            for k in 0..n {
                let i = 2 * k;
                if cell_type == "MultCtrlFracDelGrowAllPassAlg" {
                    push(format!("accum1 = 0 - coeff[yreg]*data[buff{i}_old_@inst + xreg];"));
                    push(format!("accum0 = accum1 + coeff[2_POW_P0]*data[buff{i}_old_@inst + xreg];"));
                    push(format!("accum0 = accum0 + coeff[yreg]*data[buff{i}_frac_@inst + xreg];"));
                    push(format!("data[O{k}_out]=accum0;"));
                    push(format!("accum0 = accum1 + coeff[2_POW_P0]*data[buff{i}_frac_@inst + xreg];"));
                    push(format!("data[buff{i}_frac_@inst + xreg] = accum0"));
                } else {
                    push(format!("accum0 = 0 + coeff[yreg]*data[buff{i}_frac_@inst + xreg];"));
                    push(format!("accum0 = accum0 + coeff[2_POW_P0]*data[buff{i}_old_@inst + xreg];"));
                    push(format!("accum0 = accum0 - coeff[yreg]*data[buff{i}_old_@inst + xreg];"));
                    push(format!("data[O{k}_out]=accum0;"));
                }
            }
        }
        _ => return None,
    }
    Some((l, layout))
}
