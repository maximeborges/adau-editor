# adau-editor user guide

adau-editor designs signal chains for the Analog Devices **ADAU1701** DSP, compiles them and loads
them onto a board over an ADI **USBi** programmer (or a compatible clone). The
[README](../README.md) covers installation.

![The editor with a 2-way crossover project](img/overview.png)

| Area | What it holds |
|---|---|
| **Toolbox** (left) | Every cell you can place, by category, with a search box and Favorites (☆) |
| **Canvas** (centre) | Your schematic |
| **Properties** (right) | Settings of the selected cell (Ctrl+P shows / hides it) |
| **Status bar** (bottom) | Result of the last action; flashes on change, red for errors |

## First ten minutes

1. **Open an example**: File ▸ Examples ▸ *2-way active crossover (stereo)*. It opens untitled;
   Save asks where to keep it.
2. **Look around**: click a cell for its settings; right-drag pans, the wheel zooms, **Fit**
   frames everything.
3. **Compile**: the status bar shows the RAM used, or the error and the cell at fault.
4. **Hear it without a board**: tick Device ▸ Simulation (no board), open Device ▸ Simulation
   Panel…, press **Download (live)**, then **Play**. Pick an audio file as an input source.
5. **Tune it**: turn on **Live**, drag a crossover corner or a gain, and hear it at once.
6. **On a real board**: untick Simulation, connect the USBi (see [Hardware](#working-with-hardware)),
   press **Download (live)**. **Write EEPROM** makes it permanent.

## Building a schematic

1. **File ▸ New** (Ctrl+N).
2. **+ Input** and **+ Output** at the top of the Toolbox: the Input block has all 10 input
   channels (ADC0/1, serial inputs), each Output the next unused DAC (change it in Properties).
3. **Place cells**: drag a Toolbox entry onto the canvas, or click it to drop it near the centre
   (search: `crossover`, `limiter`, `mute`…).
4. **Wire**: drag from an output pin (right edge, blue) to an input pin (left edge, green); an
   output feeds many inputs, an input takes one wire.
5. **Compile**. An error selects the cell at fault.

Give any cell or output a name in Properties; it becomes its title.

<details><summary>Wires, selection and routing</summary>

- **Select a wire**: click it; Del removes it.
- **Straight / 90° routing**: double-click the wire.
- **Move a segment**: drag it on a selected 90° wire (next to a pin: adds two corners; onto a
  parallel segment: merges them).
- **Reset route** (Properties): back to one centred bend.
- **Box-select**: left-drag on empty canvas; Ctrl+drag adds to the selection, Ctrl+click toggles
  one item.

</details>

**Placement order doesn't matter.** Code is emitted in signal-flow order, each cell after its
drivers. A **feedback loop** is allowed: the cell closing it reads the previous sample's value and
gets a "!" note.

### Which cells the Toolbox offers

- **Native blocks**: adau-editor's own, listed first in each category, any channel count.
- **SigmaStudio cells**: SigmaStudio's own, compiled byte for byte as SigmaStudio does.

| Category | Native blocks |
|---|---|
| Filters & EQ | **Parametric EQ** (5 bands), **Filter** (one band), **Tone**, **First-order filter**, **DC blocker**, **Crossover** (2 to 6 ways, 1 to 8 channels) |
| Dynamics | **Compressor**, **Limiter**, **Noise gate**, **Clipper** |
| Gain & Mute | **Gain**, **Volume (clickless)** (also the mute and polarity inverter) |
| Mixing & Routing | **Mixer**, **Source select**, **Crossfade**, **Router** (all one block, see [Mixing and routing](#mixing-and-routing)) |
| Delay | **Delay** |
| Generators | **DC**, **Sine**, **Quadrature sine**, **Square**, **Triangle**, **Saw**, **Pulse**, **White noise**, **Pink noise**, **Sweep** |
| Meters & Detection | **Signal detect** (1.0 when silent), **Envelope (RMS)**, **Envelope (peak)** |
| Math & Logic | **Compare**, **Compare (hysteresis)**, **Crossing detect**, **Max**, **Min**, **Abs max**, **Abs** |
| Inputs & Outputs | **Aux ADC**, **Volume pot**, **GPIO input**, **GPIO code**, **GPIO output** (its pin must be a GPIO output in the hardware settings) |

Several entries are one block with different starting settings: a Filter is a one-band Parametric
EQ and can grow more bands; Limiter and Noise gate are compressors. More native blocks are planned
([internals/NATIVE-PLAN.md](internals/NATIVE-PLAN.md)).

Example: `examples/active_speaker_3way.adauproj` (File ▸ Examples ▸ *3-way active speaker
(stereo)*), native blocks only: EQ, 3-way crossover, delays and a limiter per way on 6 outputs.

**Hidden cells.** The Toolbox hides SigmaStudio cells a native block replaces (hover one to see
which), legacy cells, duplicates and cells this version can't build yet. Tick **Show SigmaStudio
cells** to list them, greyed, with the reason on hover. Projects using them still load and compile.
Cells for other Analog Devices chips are never listed.

**Unsupported blocks.** A project from a newer adau-editor may hold a native block this version
doesn't know. It opens as "*Name* (unsupported)", keeps its wires and settings, and blocks
compiling until you remove it or update.

### One entry, many variants

Cells SigmaStudio ships in many near-identical versions appear once: **Limiter / Compressor**
(every RMS, peak and peak+RMS variant), **Gain (SigmaStudio)**, **Splitter**, the oscillators and
others.

Pick the variant in Properties (Detector, Channels, Curve, Precision…); only existing combinations
are offered. The cell is replaced in place, keeping position, curve, shared settings and wires.
Pins the new variant lacks lose their wires; Ctrl+Z undoes it.

**Open inputs get silence** from one shared DC source at 0 (2 instructions), instead of stale
samples as in SigmaStudio. A soft "!" note still flags them, so a forgotten wire is easy to spot.

## Tuning parameters

Select a cell to edit it in **Properties**. Controls use SigmaStudio's units, ranges and formulas
(dB, dB/s, Hz).

- **Pop out**: settings in their own window; keep several open.
- **Advanced (raw coefficients)**: values with no dedicated control.
- **Add / Remove**: inputs, outputs or channels of growable cells.

### Native block settings

Native blocks show their settings first (menus and checkboxes), then their sliders.

| Setting | Effect |
|---|---|
| **Linked** (Gain) | One gain for every channel; untick for one per channel |
| **Clickless** | Every change ramps instead of switching |
| **Muted**, **Invert** | Folded into the gain, at no extra cost (a linked gain has one Invert for all channels) |
| **On** (noise, sweeps) | Off at first; sources start at -20 dB |
| **Channels** | Wires of the remaining channels are kept |

With Live on, **structural** settings (channel count, linking, precision, band count…) need a new
Download. Sliders and the Muted / Invert / Soft knee / On / Selected settings are tuned live.

### Filters and crossovers

![Crossover settings](img/crossover.png)

- **Parametric EQ**: a response plot with one draggable point per band; per band type, design
  (General, Butterworth, Bessel, 1st order), frequency, boost, width (double-click the unit: Q or
  slope / octaves), gain, bypass.
- **First-order filter**: its curve with a draggable corner.
- **Show phase** (above every plot): adds the phase of the whole filter, or of a crossover's sum
  (remembered for every plot).

**Crossover** (native block):

- **Ways**: 2 to 6 bands per channel (Low, Mid A, Mid B…, High); new bands go at the top.
- **Corners**: each with its own type (Linkwitz-Riley 12/24/36/48, Butterworth 12/18/24, Bessel
  12/18/24) and frequency, draggable on the plot.
- **Per band**: gain and **Invert**.
- **Link corners** (on by default): bands meeting at a split share one frequency.
- **Channels** (1 to 8): several signals sharing one design and one coefficient set; outputs
  grouped by channel (Low 1, High 1, Low 2, High 2).
- **Sum** (white curve): what the bands add up to, with gains, Invert and phase.
- **Phase-aligned** (3+ ways, Linkwitz-Riley only): a flat sum (within 0.05 dB), at a little
  more DSP time; on when you go past 2 ways.

<details><summary>Phase-aligned details and instruction costs</summary>

Without phase alignment, a 3+ way Linkwitz-Riley sum dips between close corners (-4.7 dB around
150 Hz for a 4-way at 80 Hz, 200 Hz, 1.2 kHz). Phase-aligned, the lower bands get extra phase shift
to line up with the higher ones. It needs the same Linkwitz-Riley slope on both sides of every
corner; with LR12 or LR36, invert every other band as on a 2-way. Bands above the second one are
slightly steeper below their low corner: under 0.1 dB with corners two octaves apart, up to 0.6 dB
at one octave.

| Ways | Instructions per channel, LR24 (single / double precision) | Phase-aligned | LR48 |
|---|---|---|---|
| 2 | 30 / 42 | (same) | 58 / 82 |
| 3 | 59 / 83 | 66 / 93 | 115 / 163 |
| 4 | 88 / 124 | 109 / 154 | 172 / 244 |
| 5 | 117 / 165 | 159 / 225 | 229 / 325 |
| 6 | 146 / 206 | 216 / 306 | 286 / 406 |

The program holds 1016 instructions. A phase-aligned stereo 6-way, LR48 everywhere, double
precision, doesn't fit (single precision or 5 ways do).

</details>

**Crossover (SigmaStudio)** (under Show SigmaStudio cells): SigmaStudio's 2- and 3-way crossovers,
with a Sum plot, **Link Enable** for neighbouring corners and 1 to 8 channels. Crossover and EQ
coefficients match SigmaStudio's own calculation bit for bit.

**Compressor**: threshold, ratio, gate and gate ratio (Standard), or breakpoints dragged on the
transfer-curve plot; hard or soft knee. **Delay**: in ms, metres or samples (double-click the label
to switch).

### Mixing and routing

The native **Mixer** is one matrix: a row per input, a column per output. Its toolbox entries
(Mixer, Source select, Crossfade, Router) are starting points.

- **Channels**: 2 makes every input and output a stereo pair.
- **Inputs**, **Outputs**: matrix size; removing some drops only their wires.
- **Column mode**:

| Mode | What it does |
|---|---|
| **Mix** / **Mix (clickless)** | A gain per input: drag or type dB, "off" or drag to the bottom to cut (right-click: 0 dB / off) |
| **Select** / **Select (clickless)** | One input, by radio button (a mux); **Slew** sets the crossfade speed |
| **Crossfade** | Inputs **A** and **B**, then **Position** (0 = A, 1 = B) and **Slew** |
| **Route** | Route columns share one input and carry it to one of them (a demux) |

- **Pin** (Select, Crossfade, first Route column): take the selection or position from a control
  pin instead of the panel (0 = first input; positions 0..1).
- **Live**: gains, selections, positions, slew rates and the routed output are tuned live; modes,
  sizes, Channels, A / B, the routed input and pins need a Download.

Each output compiles to the code of the matching SigmaStudio cell, sample-identical to it.

## Sub-diagrams, Switch / Case and Mux

### Sub-diagrams

A block holding its own diagram, to keep large designs readable.

- **Create**: select cells, **Ctrl+G** (Edit ▸ Group into Sub-diagram); wires crossing the edge
  become Port In / Port Out nodes, the block's pins.
- **Open**: double-click (the bar above the canvas shows the path); **Back** or **Esc** goes up.
- **Pins**: **+ Add input** / **+ Add output**, **×** to remove, arrows to reorder; or **+ Port In**
  / **+ Port Out** in the Toolbox inside.
- **Ungroup**: **Ctrl+Shift+G**.

Grouping never changes the compiled program. Sub-diagrams nest, and SigmaStudio hierarchy boards
import as sub-diagrams.

### Switch / Case

A block holding 2 to 15 alternative diagrams (**cases**), like LabVIEW's case structure. All cases
share the block's ports; the outputs come from the **active case**.

- **Create**: **+ Switch / Case** in the Toolbox, or select cells and **Ctrl+Alt+G** (Edit ▸ Make
  Switch / Case; they become case 1).
- **Pick the active case**: click a tab at the bottom of the block (with the Panel selector; with
  Live on it switches on the DSP).
- **Open a case**: double-click the block; ◀ ▶, a list and **Make active** in the bar above.
- **Manage cases** in Properties: rename, reorder (⬆ ⬇), remove (×), **+ Add case**.
- **Selector**: **Panel (live)** (default), **Input pin**, **GPIO pins**, **Pot (aux ADC)**; see
  [Selectors](#selectors).
- **Transition**: **Slewed (clickless)** (default) crossfades; **Instant** is much cheaper.

The DSP can't branch, so **every case runs all the time**: the block costs the sum of its cases
plus the selection logic. The panel's **DSP budget** shows the cost of each case; hover a tab for
one case. A case that doesn't drive an output gives silence on it.

Example: `examples/gpio_2way_switch.adauproj` switches a stereo output between full range (MP2
low) and a 2-way system (MP2 high).

### Multiplexers (Mux)

The **Mux** passes one of its inputs to its output(s).

- **Inputs**: named in Properties; names show on the block.
- **Channels**: mono or stereo.
- **Clickless**: crossfade on change.
- **Selector**: as for Switch / Case ([Selectors](#selectors)); **Input pin** adds a **Select**
  pin, Panel marks the selected input ▶.

Older projects and SigmaStudio imports load into this block. A slewed index mux whose **SW Slew
Rate** isn't SigmaStudio's default (12) stays that cell.

Example: `examples/gpio_source_select.adauproj`, one clickless stereo Mux picking ADC0/1, SDIN0 or
SDIN1 from MP2 and MP3.

### Selectors

Switches and Muxes choose their case or input the same ways:

| Selector | How it picks |
|---|---|
| **Panel (live)** | Radio buttons; one parameter word, so Live switches it without reloading |
| **Input pin** | A first pin with the index (28.0 integer, 0 = first; out-of-range values undefined) |
| **GPIO pins** | Up to 3 MP pins form a code (first pin = bit 0); a **mapping table** turns codes into cases |
| **Pot (aux ADC)** | An aux-ADC channel cut into equal zones, one per case; no hysteresis |

- **GPIO encoding** (fills the table): **Binary**, **One pin per case**, **First high pin wins**;
  edit a row for a **Custom table** (parameters only).
- **Pin setup**: picking a GPIO pin sets it to GPIO input (debounced) in Device ▸ Hardware
  Configuration…; picking a pot channel sets its pin to Aux ADC and enables the control ADC
  (0 = MP9, 1 = MP2, 2 = MP3, 3 = MP8), in one undo step with the pick.
- **Pin picker**: each pin shows its hardware role, its serial use (amber) and other blocks
  reading it.
- **Hardware warnings**: an amber **!** after Compile on blocks reading a pin that clashes with
  its serial role, with another block, or with the hardware configuration (hover for details).
- **Simulate**: tick it under the GPIO / pot settings and toggle pins or drag the pot; the case or
  input selected is outlined in **amber**. Not saved.

<details><summary>What a Switch, a Mux and a selector compile to, and their cost</summary>

**Switch / Case** keeping SigmaStudio's addresses: each output is one SigmaStudio cell.

| Selector | Slewed | Instant |
|---|---|---|
| Panel | Mono SW Slew mux (`monoMuxSwSlew`) | DC source → Mux (`DCinputmuxAlg`) |
| Input pin | slewed index mux (`DCinputmuxAlgSlew`) | Mux (`DCinputmuxAlg`) |
| GPIO pins / Pot | the selector's cells → slewed index mux | the selector's cells → Mux |

A slewed mux takes about 57 instructions per output; instant, a few plus one per case. By default
all outputs are one native Mixer, computing the selection once: a slewed 4-output panel switch
takes 124 instructions instead of 268, with the same sound.

**Mux** keeping SigmaStudio's addresses:

| Selector | Clickless | Instant |
|---|---|---|
| Panel | Mux Switch (`monoMuxSwSlew` / `StMuxSwSlew`) | DC source → index mux (`DCinputmuxAlg` / `DCinputmux_stereo_Alg`) |
| Input pin / GPIO pins / Pot | slewed index mux (`DCinputmuxAlgSlew`); stereo = two sharing the select | index mux (`DCinputmuxAlg` / `DCinputmux_stereo_Alg`) |

Instructions for 2 / 3 inputs: instant mono 9 / 11, instant stereo 17 / 21, clickless mono 57 / 59,
clickless stereo 66 / 70 (Panel) or 114 / 118 (other selectors). By default it's a native Mixer
Select: a clickless stereo Mux on GPIO pins or a pot takes 96 / 93 instead of
113 / 143; an instant mono one on a pot 25 instead of 76.

**Selectors** keeping SigmaStudio's addresses:

| Selector | Cells | Instructions (about) |
|---|---|---|
| Panel (instant mux) | one DC source | 2 |
| GPIO, 1 / 2 / 3 pins | per pin a GPIO read + LBuffer, an adder, an index-mux lookup | 19 / 37 / 60 |
| Pot, 2 / 3 / 5 zones | an aux-ADC read, per edge a threshold, an adder, the lookup | 33 / 57 / 99 |

By default, one native block: GPIO 4 / 6 / 8 instructions for 1 / 2 / 3 pins (4 more for
irregular tables such as one-hot), pot 5 / 7 / 11 for 2 / 3 / 5 zones, panel none. A table edit
that moves between those two kinds makes Live reload the program.

</details>

## Projects and files

- **Save / Open**: File ▸ Save (Ctrl+S), Save As (Ctrl+Shift+S), Open (Ctrl+O), Open Recent;
  `•` in the title for unsaved changes.
- **Command line**: `adau-editor speaker.adauproj` (or a `.dspproj`).
- **Edit**: Undo / Redo, Cut / Copy / Paste / Duplicate, Select All (pastes into another editor
  window too).
- **File ▸ Import SigmaStudio Project…**: an ADAU1701 `.dspproj` as a new unsaved document.

Import brings cells, wiring, positions, parameters, EQ / crossover settings and control registers,
in SigmaStudio's compile order: a project of supported cells compiles to exactly SigmaStudio's
program. The **import report** lists what didn't map; cells this version can't build stay as
placeholders to delete or replace.
- **File ▸ Export .dat + EEPROM…**: `program_data.dat`, `spi_map.dat` (SigmaStudio-compatible) and
  `adau_boot.bin` (self-boot EEPROM image) into a folder.

<details><summary>Reading a project from a script</summary>

`.adauproj` files are [MessagePack](https://msgpack.org) with named fields:

```python
import msgpack

with open("speaker.adauproj", "rb") as f:
    project = msgpack.unpackb(f.read())

for node in project["nodes"]:
    print(node["id"], node["kind"], node["params"])
```

</details>

## Compiler

Designs compile to a small program by default: native blocks, shared selection logic, unused cells
dropped. Native parameters are named `Gain1_gain`, `Gain2_gain_ch3` and so on (see
[internals/NATIVE.md](internals/NATIVE.md)).

**Tools ▸ Compiler ▸ Keep SigmaStudio's parameter addresses** (saved with the project) builds
exactly SigmaStudio's program instead, native blocks becoming the SigmaStudio cells they replace.

- **When**: a microcontroller on the board (volume knob, app) writes parameters at SigmaStudio's
  addresses; or as a fallback if a design misbehaves on a board.
- **Imported `.dspproj` projects**: on; untick it if no microcontroller tunes the board.
- **Cost**: a larger program.
- **Delay at 0**: plays stale data with it on (a ⚠ marks it); use 1 sample.
- **Same sound**: the two programs are checked against each other in the simulator, sample for
  sample.

**Remove redundant NOPs (unconfirmed on hardware)**: shortens the default program further, off by
default.
Deletes the `nop`s SigmaStudio's pipeline rules don't need, freeing 1 to 9 instructions in the
shipped examples. Parameters and addresses don't change. The rules are not yet confirmed on a board,
and the simulator can't tell the difference: listen on your hardware before relying on it, and
[report back](HARDWARE-TEST-PLAN.md#9-pipeline-rules).

More: [internals/OPTIMISER.md](internals/OPTIMISER.md).

## Simulation

**Device ▸ Simulation (no board)** runs the design on a model of the ADAU1701 core instead of a
board. **Download (live)** and **Live** work on it; Write EEPROM doesn't. Untick it
to return to your real connection.

The **Simulation** window (Device ▸ Simulation Panel…) keeps running while the main window is
hidden.

| Part | What it does |
|---|---|
| **Play / Stop** | Real-time run (after a Download) |
| **Inputs** | Per DSP input: silence, sine, log sweep, white / pink noise, impulses, an **audio file** (WAV, FLAC, MP3, Ogg Vorbis) or the **system audio input**. **Loop audio files** restarts them. |
| **Audio** | **System device** or **PipeWire / JACK ports** (Linux) |
| **Outputs** | Route each DAC / digital output to a device channel; **Rec** marks it for recording |
| **Record while playing** | Recorded outputs to a 32-bit float WAV, Play to Stop |
| **Virtual board** | MP pin levels and the four aux-ADC pots |
| **Scope** | Waveform or spectrum of one output |
| **Render to WAV…** | Offline, faster than real time |

With **System device**, press **Scan devices** and pick an output (and optional input). Audio
files are resampled by linear interpolation, slightly rolled off near 20 kHz.

<details><summary>PipeWire / JACK ports</summary>

Play registers a JACK client (default name `adau-editor`) with one port per DSP input (`ADC0`,
`ADC1`, `SDIN0 L` … `SDIN3 R`) and output (`DIG0` … `DIG7`, `DAC0` … `DAC3`). Route them with
qpwgraph, Helvum, `pw-link` or `jack_connect`:

```sh
pw-link -o | grep adau-editor          # the outputs
pw-link "adau-editor:DAC0" "alsa_output.usb-…:playback_FL"
```

- **Connect DAC0 / DAC1 to the system playback**: auto-connects them when Play starts.
- **Port** as an input source reads its port; **All used inputs from ports** sets every used input.
- **Sample rate**: the graph's; if it isn't the design's (48 kHz by default), the status line says
  so and filter corners and times scale by the ratio.
- **Needs libjack** at run time (`pipewire-jack` on most distributions); otherwise greyed out.

</details>

**Limits**: rounding, saturation, GPIO level encoding and pipeline timing are modelled from
analysis, not measured on a chip. Analog behaviour (converter filters, levels, noise) isn't
modelled: 0 dBFS in is 0 dBFS out. See [internals/SIMULATOR.md](internals/SIMULATOR.md).

## Working with hardware

### Connecting

The indicator at the top right turns from grey (**USBi: not found**) to amber / green once the
programmer is found.

- **Linux**: needs a udev rule for access without root ([FLASHING.md](FLASHING.md#linux-setup-nusb-permissions)).
- **Windows with SigmaStudio**: nothing to do; uses SigmaStudio's USBi driver, one program at a
  time (not yet confirmed on real Windows).
- **Windows without SigmaStudio**: Device ▸ USBi Driver ▸ Use WinUSB, once, with admin rights;
  **Use SigmaStudio's driver** switches back (experimental, see
  [FLASHING.md](FLASHING.md#windows-setup)).
- **Network** (e.g. an ESP32 "SigmaTCP" bridge): Device ▸ Connection… ▸ **Network**, host, port
  (8086 by default), framing (**Classic** for ADAU1701, **Extended** for the ADAU145x / HiFiBerry
  variant), **Apply**.

Everything works over the network; Write EEPROM sends the image to the EEPROM address for the
bridge to store. See [FLASHING.md](FLASHING.md#tcpip-sigmatcp-transport).

### Hardware configuration

**Device ▸ Hardware Configuration…**: serial formats, sample rate, ADC / DAC power, multipurpose
pins. Saved with the project.

- **Configure + start the chip**: send these registers with every download and EEPROM write;
  unticked, the board keeps its own setup.
- **Set as default**: what File ▸ New and the examples start from.
- **Reset to default**: load your default into the project (undoable).
- **Reset to baseline**: SigmaStudio's default register values.

![Hardware configuration](img/hardware.png)

### Download and Live

- **Download (live)**: compile, load into the DSP's RAM and run; not stored, so a power cycle
  restores what the board boots from.
- **Live**: streams your edits to the running DSP (a fader drag within ~50 ms) through safeload
  (not yet confirmed on hardware).
  - **Needs** the board running exactly the current program: Download first.
  - **A board already running it** is adopted, its current values read back.
  - **Typed values** apply on Enter or when leaving the field.
  - **Schematic changes** (adding, removing, rewiring cells) turn Live off until the next Download.
  - **Network bridge reconnects**: the next change re-downloads the whole design.

### Write EEPROM

Stores the program in the board's self-boot EEPROM. The first click arms it, a second within 5 s
writes; the editor reads it back to check. Always try the project with **Download (live)** first.
Writing our EEPROM image is not yet confirmed on hardware. See [FLASHING.md](FLASHING.md) and
[HARDWARE.md](HARDWARE.md).

## Recovering a board's design

For boards whose SigmaStudio project you don't have. Full method, including the shared-bus caution:
[RECOVERY.md](RECOVERY.md).

**Analyze** (Tools ▸ Analyze Program…): reads the running program (or your current compile with no
device), matches it against the cell library and maps parameter-RAM addresses to cells.

![Analyze window](img/analyze.png)

**Monitor** (Tools ▸ Parameter Monitor…): watches parameter RAM while the board's microcontroller
writes to it, e.g. when you turn its volume knob. Needs a USBi.

- **Watch**: polls about 4 times a second, highlights changes.
- **Map a control**: **1. Capture A**, move one control, **2. Diff vs A**. On a shared I²C bus,
  disconnect the USBi while moving the control.
- **Recover schematic**: groups values into likely cells (five values = biquad, one = gain);
  **Build nodes** puts them on the canvas.

![Monitor window](img/monitor.png)

## Keyboard and mouse shortcuts

Also in **Help ▸ Keyboard & Mouse Shortcuts**. On macOS, Cmd replaces Ctrl.

| Shortcut | Action |
|---|---|
| Ctrl+N / Ctrl+O | New / Open project |
| Ctrl+S / Ctrl+Shift+S | Save / Save As |
| Ctrl+Z | Undo |
| Ctrl+Shift+Z or Ctrl+Y | Redo |
| Ctrl+X / Ctrl+C / Ctrl+V | Cut / Copy / Paste |
| Ctrl+D | Duplicate selection |
| Ctrl+A | Select all |
| Ctrl+G / Ctrl+Shift+G | Group into a sub-diagram / Ungroup |
| Ctrl+Alt+G | Make a Switch / Case from the selection |
| Ctrl+P | Show / hide Properties |
| Double-click a sub-diagram, Esc | Open it, leave it |
| Del | Delete selection |
| Drag output pin → input pin | Wire two cells |
| Double-click a wire | Straight / 90° routing |
| Drag a selected wire's segment | Move it (next to a pin: add two corners) |
| Left-drag on empty canvas | Box-select |
| Ctrl+click / Ctrl+drag | Add to / remove from the selection |
| Right-drag | Pan |
| Mouse wheel | Zoom |

## Troubleshooting

For a bug report: **Help ▸ About adau-editor**, **Copy**, paste into the report (version, build,
OS, display, USBi state and driver).

| Symptom | What to do |
|---|---|
| `USBi not found (looked for 0456:7031)` | Check the cable; on Linux install the udev rule ([FLASHING.md](FLASHING.md#linux-setup-nusb-permissions)). Some clones use other USB IDs. |
| A permission error when connecting | udev rule missing, or the device was plugged in before it was installed: re-plug it. |
| `The USBi has no driver adau-editor can use` (Windows) | Follow the hint under Device ▸ Connection…: plug the USBi in once with SigmaStudio running, else Device ▸ USBi Driver ▸ Use WinUSB. |
| `no I2C device answered at 0x34` | The USBi works but the board doesn't answer: check the control-port cable and board power. |
| **Live** won't switch on | The board isn't running the current program: **Download (live)** first. |
| A "!" note: "input … unconnected, fed silence" | A forgotten wire, or intended: the input plays silence. |
| A cell you need isn't in the Toolbox | Tick **Show SigmaStudio cells** and hover it to see why it's hidden. |
| A file dialog doesn't appear (Linux) | Install `xdg-desktop-portal` or `zenity`. |
| "format version … not supported" | The file was saved by a different version of adau-editor. |
| An old project needs a new Download | Projects whose cells weren't in signal-flow order now compile to a corrected program. |
