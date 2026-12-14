# adau-editor user guide

adau-editor designs signal chains for the Analog Devices **ADAU1701** DSP, compiles them to a DSP
program, and loads them onto a board over an ADI **USBi** programmer (or a compatible clone). This
guide walks through a typical session; the [README](../README.md) covers installation and building.

![The editor with a 2-way crossover project](img/overview.png)

The window has four areas:

- **Toolbox** (left): every cell you can place, grouped by what it does (Inputs & Outputs,
  Filters & EQ (crossovers included), Dynamics, Gain & Mute, Mixing & Routing, Delay, Effects, Meters &
  Detection, Generators, Math & Logic), with a search box and a Favorites group at the top.
- **Canvas** (centre): your schematic.
- **Properties** (right): the settings of the selected cell.
- **Status bar** (bottom): the result of the last action (compile result, errors, device messages).
  It flashes when its message changes; errors are red.

## 1. Building a signal chain

1. **File ▸ New** (Ctrl+N) starts an empty project. **File ▸ Examples** instead opens a
   ready-made design (2-way active crossover, 2.1 with a sub-level pot, tone control with pot
   volume, test signal generator, GPIO switching) as an untitled project to start from; Save asks
   where to keep it. A cell or output can be given a name in Properties, shown as its title.
2. Click **+ Input** and **+ Output** at the top of the Toolbox. The Input block exposes the
   ADAU1701's 10 input channels (ADC0/1 and the serial inputs); each Output routes to one DAC or
   digital output. Each new Output takes the next unused DAC; change it in Properties.
3. Place processing cells: drag an entry from the Toolbox onto the canvas (it lands where you drop
   it), or click it to place it in a free spot near the middle of the view. Type in the search box
   to filter, e.g. `crossover`, `limiter`, `mute`.
4. **Wire** by dragging from an output pin (right edge of a cell, blue) to an input pin (left edge,
   green). An output can feed several inputs; an input takes one wire (wiring into an input that already has
   one replaces it). Click a wire to select it
   (Del removes it). Double-click a wire to switch it between straight and 90° routing. Drag any
   segment of a selected 90° wire to move it; dragging the segment next to a pin adds two corners
   there, so a wire can take as many bends as it needs. Dragging a segment onto a parallel one merges
   them away; **Reset route** in Properties goes back to a single centred bend.
5. Press **Compile**. The status bar shows the data/coefficient RAM used, or an error such as
   `Multiplication (#7): input 1 ("Input") is not connected`; the cell at fault is selected.

The order you place cells in doesn't matter: code is emitted in **signal-flow order**, every cell
after the cells driving it, so each reads what its drivers produced in the same sample. (The
ADAU1701's data RAM shifts by one word every sample, so a cell computed before its driver would
read an unrelated word.) Where the canvas order already follows the signal, as in an imported
SigmaStudio project, that order is kept exactly. A **feedback loop** (an output wired back into an
earlier cell) is legal: the cell closing the loop reads the previous sample's value, a one-sample
delay, and gets a "!" note ("feedback loop: … reads …'s output from the previous sample").

Moving around: right-drag pans, the mouse wheel zooms, **Fit** (or View ▸ Fit to Window) frames
everything. Left-drag on empty canvas draws a selection box; drag a cell by its title to move it.

### Which cells are offered

The Toolbox mixes two kinds of blocks:

- **Native blocks** are adau-editor's own, with their own code generators: one block takes any
  channel count and shares its settings across channels where that makes sense. They are listed
  first in their category:

  | Category | Entries |
  |---|---|
  | Filters & EQ | **Parametric EQ** (5 bands), **Filter** (one band), **Tone** (bass and treble shelves), **First-order filter**, **DC blocker**, **Crossover** (2 to 6 ways, 1 to 8 channels sharing one design) |
  | Dynamics | **Compressor**, **Limiter**, **Noise gate**, **Clipper** |
  | Gain & Mute | **Gain**, **Volume (clickless)**: one block that is also the mute (**Muted**) and the polarity inverter (**Invert**), at no extra cost |
  | Mixing & Routing | **Mixer**, **Source select**, **Crossfade**, **Router** (one Mixer block; see [Mixing and routing](#mixing-and-routing)) |
  | Delay | **Delay** |
  | Generators | **DC**, **Sine**, **Quadrature sine**, **Square**, **Triangle**, **Saw**, **Pulse**, **White noise**, **Pink noise**, **Sweep** |
  | Meters & Detection | **Signal detect** (1.0 when the input is silent), **Envelope (RMS)**, **Envelope (peak)** |
  | Math & Logic | **Compare**, **Compare (hysteresis)**, **Crossing detect**, **Max**, **Min**, **Abs max**, **Abs** |
  | Inputs & Outputs | **Aux ADC**, **Volume pot**, **GPIO input**, **GPIO code**, **GPIO output** (its pin must be a GPIO output in the hardware settings; the panel says if it isn't) |

  Several entries are the same block with different starting settings (Parametric EQ, Filter and
  Tone are all parametric EQs; Limiter and Noise gate are compressors; Volume (clickless) is a
  Gain with Clickless ticked), so a Filter can grow more bands later. A **Gain** has one gain for
  every channel (**Linked**) or one per channel; **Clickless** makes every change ramp (gain,
  mute, polarity) instead of switching at once; **Muted** and **Invert** are folded into the gain
  itself, so they cost nothing (a linked gain has one Invert for all channels: untick Linked to
  invert channels separately). Properties show the block's settings, then its sliders: counts and
  choices (Channels, Bands, Precision, Detector) as menus, on / off settings (Linked, Clickless,
  Muted, Invert, Soft knee, On) as checkboxes. Sources start at -20 dB, and noise and sweeps start
  off: tick **On**. With Live on, settings that change the block's structure (channel count,
  linking, precision, band count…) mean a re-download, while sliders and the Muted / Invert / Soft
  knee / On / Selected settings are tuned live. Changing the channel count keeps the wires of the channels that remain. A parametric
  EQ edits its bands like SigmaStudio's EQ cells: a response plot with one draggable point per
  band, then per band its type (and design: General, Butterworth, Bessel or 1st order), frequency,
  boost, width (double-click the unit to switch between Q and slope / octaves), gain and bypass. A
  first-order filter shows its curve with a draggable corner, and a crossover has a designer with
  one column per band (see [Filters and crossovers](#filters-and-crossovers)). A compressor edits
  its gain curve like SigmaStudio's compressor cells: threshold, ratio, gate and gate ratio (Standard) or
  free-form breakpoints dragged on the transfer-curve plot, with a hard or soft knee; its time
  constants stay sliders. A delay shows its Max delay and delays in ms, metres or samples
  (double-click the label to switch), like SigmaStudio's delay cells. More native blocks will
  follow (see [internals/NATIVE-PLAN.md](internals/NATIVE-PLAN.md)).
- **SigmaStudio cells**: SigmaStudio's own cells, compiled byte for byte as SigmaStudio does.

By default the Toolbox only lists blocks that compile on the ADAU1701, and hides the SigmaStudio
cells a native block fully replaces (Gain (no slew) → Gain, the 2nd-order filters → Parametric EQ,
the mixers, the adder, the crossfade, the index muxes and demuxes → Mixer, the crossover cells →
Crossover, …; hover one to see which), cells SigmaStudio keeps only for old projects, duplicates of another cell, and cells this version cannot build yet. Tick
**Show SigmaStudio cells** to list them, greyed; hovering one explains why it is hidden. Projects
using them (yours, or imported from SigmaStudio, which always keep their SigmaStudio cells) load
and compile either way. Cells written for other Analog Devices chips (e.g. AD1940 hardware-volume
gains, the reverbs) are never listed.

A project saved by a newer adau-editor may contain a native block this version doesn't know. It
still opens: the block shows as "*Name* (unsupported)" with a "!" note, keeps its wires, and is
saved back unchanged, but the project can't be compiled until you remove it or update.

Star (☆) an entry to add it to Favorites.

### One entry, many variants

Cells that SigmaStudio ships in many near-identical versions appear once. **Limiter / Compressor**
covers every RMS, peak and peak+RMS limiter/compressor, and **Gain (SigmaStudio)** (the
pin-controlled gain; its other variants are native Gain and Volume), **Splitter**,
the oscillators and others work the same way (with **Show SigmaStudio cells**, also **Mute
(SigmaStudio)**, **Filter - 2nd order**, **Crossover (SigmaStudio)** and the SigmaStudio mixers
and muxes). The entry places a sensible default (for Limiter / Compressor: stereo RMS, 3:1 above -10 dB). Pick
the exact variant in Properties: Detector, Channels, Curve, Range and so on for a limiter,
Channels and Precision for a filter. Only combinations that exist can be chosen. When a choice
forces others, the hover text tells you, for example "Also changes: External detector input No → Yes".

Changing a variant replaces the cell in place. It keeps its position, its curve
(threshold/ratio/knee or breakpoints), the settings both variants share, and its wires; pins the
new variant lacks lose their wires, and the status bar says so. Ctrl+Z undoes the switch in one
step. Searching still finds a cell by its SigmaStudio name and folder. In Properties, the link
under the cell's class reveals its toolbox entry, and hovering it shows SigmaStudio's folder.

### Sub-diagrams

A sub-diagram is a block that holds its own diagram, to keep a large design readable. Select some
cells and press **Ctrl+G** (Edit ▸ Group into Sub-diagram): they move into a new block, and every
wire crossing the selection's edge is cut at a **port**: a Port In node inside for each signal
coming in, a Port Out node for each signal going out. The ports are the block's pins, in order.
Double-click the block to open it; the bar above the canvas shows where you are
(Top level › Group 1 › …), and **Back** or **Esc** goes up a level. Inside, the toolbox also offers
**+ Port In** / **+ Port Out** for adding pins. Sub-diagrams can be nested.

The block's Properties list its inputs and outputs: **+ Add input** / **+ Add output** add a pin,
**×** removes one (with its wires, inside and out), the arrows reorder them, and the names label
the pins. Ports can also be placed and deleted inside the block like any node.
**Ctrl+Shift+G** (Ungroup) puts the contents back in the surrounding diagram. Grouping, ungrouping
or moving ports never changes the compiled program: the compiler works on the flattened design.
A port with nothing wired to it behaves like an unwired input. Copy, paste and delete take a
block's contents with it. SigmaStudio projects with hierarchy boards import as sub-diagrams.

### Switch / Case

A Switch / Case block (toolbox **+ Switch / Case**, or select cells and press **Ctrl+Alt+G**, Edit ▸
Make Switch / Case, which makes them case 1) holds 2–15 alternative diagrams, its **cases**, like
LabVIEW's case structure. All cases share the block's ports: a port added in one case appears in
every case, and deleting it removes it everywhere. Every case receives the block's inputs, and
each output comes from the **active case**. A case that doesn't drive an output gives silence on
it (see "Unconnected inputs" below).

### Unconnected inputs

Every input nothing drives — a cell's, a DAC output's, a pin-selected Switch's Case pin, or a
Switch output a case leaves undriven — is fed **silence**: the editor adds one shared DC source
at 0 (`DCInpAlg`, the program's first cell, 2 instructions in all) and wires every open input to
it. Without it, an open input would read a never-written data slot, and on the ADAU1701's
circular data RAM that slot holds a neighbouring cell's samples from earlier (SigmaStudio compiles
it that way; e.g. a mux selecting an open input plays its neighbour input's signal). Delay-line
inputs (EQ, filters) fed this way share one all-zero history. Your own unconnected inputs still get
a soft "!" note on the block ("input N of … is unconnected — fed silence") so you can spot a
forgotten wire; a Switch's intentionally undriven outputs and hidden selector pins don't.

The tabs along the bottom of the block show the cases, with the active one lit. Click a tab to make
that case active (with the Panel selector; with Live on it switches on the running DSP);
double-clicking the block opens the active case. While a case is open, the bar
above the canvas shows `Top level › Switch 1` with ◀ ▶ and a list to step through the cases, plus
**Make active**. The Properties panel lists the cases: rename them, reorder them (⬆ ⬇), open
them, remove one (×, with its contents), or **+ Add case**. The panel also has these settings:

- **Selector** (see [Selectors](#selectors) below): **Panel (live)**, the default (the active case
  is the radio button in the list), **Input pin** (a first pin, **Case**), **GPIO pins** or **Pot
  (aux ADC)**.

  Example: `examples/gpio_2way_switch.adauproj` switches a stereo output between full range (case
  1, MP2 low) and a 2-way system (case 2, MP2 high: LR24 crossovers at 100 Hz, highs on DAC0/DAC1,
  the two lows mixed at −6 dB each on DAC2), with the switch's own GPIO selector on MP2.
- **Transition: Slewed (clickless)**, the default, crossfades between cases.
- **Transition: Instant** switches on the next sample. It is much cheaper: a few instructions per output
  plus one for each case, where the slewed mux takes about 57 per output.

The DSP can't branch, so **every case runs all the time**: the block costs the sum of its cases
plus one multiplexer per output. The panel's **DSP budget** shows the instructions and data/coeff
words of each case and of the multiplexers, from the last compile; hover a tab for its case's
cost. Each output compiles to one real SigmaStudio cell:

| Selector | Slewed | Instant |
|---|---|---|
| Panel | Mono SW Slew mux (`monoMuxSwSlew`) | DC source → Mux (`DCinputmuxAlg`) |
| Input pin | slewed index mux (`DCinputmuxAlgSlew`) | Mux (`DCinputmuxAlg`) |
| GPIO pins / Pot | the selector's cells → slewed index mux | the selector's cells → Mux |

(The same choice a [Mux](#multiplexers-mux) makes, mono, one per output.) That is what
**Compatible** builds. **Optimised** (the default, see [Compiler](#compiler-compatible-or-optimised))
builds all the outputs as one native Mixer selecting among the cases, its channels being the
switch's outputs: the index (or the crossfade) is computed once for every output instead of once
per output, and the GPIO / pot selector becomes a native GPIO or aux-ADC block a few instructions
long. A slewed 4-output switch on the panel takes 124 instructions instead of 268, a pot-selected
one 129 instead of 157; a one-output slewed switch on the panel stays the Mono SW Slew mux, which is
already as small. The panel choice is still one parameter (Live switches it without reloading), and
the switch sounds the same in both modes.

### Multiplexers (Mux)

The **Mux** passes one of its inputs to its output(s). Its Properties name each input (the names
show on the block), set **Channels** (mono / stereo) and **Clickless**, and choose where the
selection comes from with the same [selectors](#selectors) as a Switch / Case. With **Input pin**
the block has a **Select** pin taking the input index (28.0, 0 = the first input); with **Panel**,
**GPIO pins** or **Pot** there is no Select pin, and in Panel mode the selected input is marked ▶
on the block.

SigmaStudio has two families of multiplexer, the index muxes (selected by a pin) and the Mux Switch
(selected by a parameter); both clickless ones run the same crossfade. Here they are one block:
the editor compiles each Mux to the SigmaStudio cell that fits its settings.

| Selector | Clickless | Instant |
|---|---|---|
| Panel | Mux Switch (`monoMuxSwSlew` / `StMuxSwSlew`): the choice is its parameter | DC source → index mux (`DCinputmuxAlg` / `DCinputmux_stereo_Alg`) |
| Input pin / GPIO pins / Pot | slewed index mux (`DCinputmuxAlgSlew`); stereo = two of them (L, R) sharing the select | index mux (`DCinputmuxAlg` / `DCinputmux_stereo_Alg`) |

Cost, in instructions for 2 / 3 inputs (plus a selector's generated cells): instant mono 9 / 11,
instant stereo 17 / 21; clickless mono 57 / 59; clickless stereo 66 / 70 with the Panel selector
(one Mux Switch), 114 / 118 otherwise (two mono slewed muxes, as SigmaStudio has no stereo slewed
index mux). In every mode the Panel choice is one parameter: Live switches it without reloading.
Optimised builds a Mux as a native Mixer Select (a clickless one on the panel stays the Mux Switch,
already as small): a clickless stereo Mux on GPIO pins or a pot takes 96 / 93 instructions instead
of 113 / 143, an instant mono one on a pot 25 instead of 76.

Older projects and imported SigmaStudio projects load into the same block: a Mux Switch is a
clickless Mux with the Panel selector; a slewed index mux is a clickless mono Mux with the Input
pin selector, unless its **SW Slew Rate** was changed from SigmaStudio's default (12): that setting
only exists on that cell, so such a block stays the slewed index mux (shown with its rate).

Example: `examples/gpio_source_select.adauproj` is ONE clickless stereo Mux picking ADC0/1, SDIN0
L/R or SDIN1 L/R for DAC0/DAC1 from MP2 (bit 0) and MP3 (bit 1), its mapping table sending "both
high" to SDIN1.

### Selectors

Switches and Muxes choose their case / input the same ways:

- **Panel (live)**: the radio buttons. It is one parameter word, so changing it never changes the
  program: with **Live** on, the switch happens on the running DSP through safeload.
- **Input pin**: a first pin takes the index as SigmaStudio's index multiplexers expect it, an
  integer in 28.0 format, 0 for the first. Values outside the range are undefined.
- **GPIO pins**: up to 3 MP pins. Picking a pin sets it to GPIO input (debounced) in Device ›
  Hardware Configuration if it isn't one already (MP2, MP3 and MP6–MP11 are by default); the status
  line says what changed, and it is one undo step with the pick. Any non-zero level counts as high. The pins form a code (the first
  pin is bit 0) and a **mapping table** says which case each code selects; the **Encoding** fills
  it: **Binary** (the code is the case; codes past the last case → the last case), **One pin per
  case** (pin k alone high → case k, anything else → the "Otherwise" case), **First high pin wins**
  (none high → the chosen case). Editing a row makes it a **Custom table**. The table is parameters
  only: editing it (or the panel choice) never changes the program.
- **Pot (aux ADC)**: a pot / control voltage on an aux-ADC channel is cut into equal zones, one per
  case, each mapped to a case. Picking a channel sets its pin to Aux ADC and enables the control
  ADC (channel → pin per the ADAU1701 datasheet: 0 = MP9, 1 = MP2, 2 = MP3, 3 = MP8). There is no hysteresis: a pot resting on a zone edge may flip between two
  neighbouring cases.

The GPIO and pot selectors compile to hidden cells placed before the block in the program. In
Compatible mode they are SigmaStudio cells plus the GPIO / aux-ADC reads:

| Selector | Cells | Instructions (about) |
|---|---|---|
| Panel (instant mux) | one DC source | 2 |
| GPIO, 1 / 2 / 3 pins | per pin a GPIO read + LBuffer, an adder, the lookup (an index mux over one DC source per code) | 19 / 37 / 60 |
| Pot, 2 / 3 / 5 zones | an aux-ADC read, per zone edge a threshold (Subtract, Max with 0, LBuffer), an adder, the lookup | 33 / 57 / 99 |

In Optimised mode they are one native block each: the GPIO pins' code turned into the case (4 / 6 /
8 instructions for 1 / 2 / 3 pins, 4 more when the table isn't a first case plus a step per high
pin, e.g. one-hot, or binary with codes past the last case), the pot's zone found by comparing the reading with each zone edge (5 / 7 / 11
instructions for 2 / 3 / 5 zones), and none for the panel (the choice is the block's own
parameter). Editing the table stays a parameter change, except when an edit moves it between those
two kinds (Live then reloads the program).

**Pin picker.** Each entry of the pin (and aux-channel) drop-downs shows the pin's role in the
hardware configuration, the serial role the design uses it for (amber: e.g. "in use: Input channel
2" when SDIN0 is wired), and the other blocks reading it. The standalone **GPIO input** and
**Auxiliary ADC input** cells use the same pickers and configure their pin the same way. When the
hardware registers aren't emitted (Device › Hardware Configuration), the picker says so: the board
then keeps its own pin setup.

**Hardware warnings.** Compiling checks the MP pins the design reads and puts an amber **!** on the
blocks concerned (hover it; the panel and status line list them too):

- a pin read as GPIO / aux ADC that the design also uses for its serial role (an SDIN pin wired on
  the Input node, LRCLK_IN / BCLK_IN when any serial input is wired, an SDATA_OUT pin or the output
  clocks when a DIG output is used);
- one pin claimed as a GPIO input by one block and as an aux-ADC input by another;
- a pin whose hardware function doesn't match (e.g. still a serial port), or an aux-ADC read with
  the control ADC disabled;
- pins read while the hardware registers aren't emitted.

**Simulate.** Under the GPIO / pot settings, tick **Simulate** and toggle the pins (or drag the pot):
the case or input they select is outlined in **amber** on the canvas (the switch's tab, the mux's
input pins), and the panel names it. It is a what-if view only, not saved in the project.

**On the board.** With **📊 Meters** on and the program downloaded, the generated lookup's output
(the case index actually playing) is read back like any meter, and that tab / input is outlined in
**green**; it wins over the simulation. (Simulation only for now: Meters are turned off with a real
board.)

A push button stepping through the cases isn't offered: none of SigmaStudio's counters wraps around
(the Counter cell counts by itself, coefficient-driven, and stops at Max; Pulse Count counts up
while its input is high).

## 2. Editing parameters

Select a cell to edit it in **Properties**. Controls use SigmaStudio's own units, ranges and
formulas: gains in dB, time constants in dB/s, frequencies in Hz, switches as checkboxes. Values
that have no dedicated control (or tables) are under **Advanced (raw coefficients)**.

**Pop out** opens a cell's settings in a separate window so you can keep several open at once.

Growable cells (adders, mixers, splitters, multi-channel gains and mutes) have **Add / Remove**
buttons to change their number of inputs, outputs or channels.

### Filters and crossovers

![Crossover settings](img/crossover.png)

Every response plot (crossovers, EQs, first-order filters) has a **Show phase** checkbox above it.
Ticked, a phase panel opens under the plot, on the same frequency axis, from −180° to +180°: the
phase of the whole EQ or filter (every band that isn't bypassed, and the output gain), or for a
crossover the phase of the sum. It is computed from the coefficients the DSP actually runs. The
choice is remembered and applies to every plot; it starts unticked.

- **Crossover** (the native block, in Filters & EQ): **Ways** sets 2 to 6 bands per channel: Low,
  High; Low, Mid, High; past 3 ways the middle bands are Mid A, Mid B, … Band k sits between two
  corners: its low corner is a high-pass, its high corner a low-pass (the Low band has only the
  low-pass, the High band only the high-pass). Each corner has its own filter type
  (Linkwitz-Riley 12/24/36/48, Butterworth 12/18/24, Bessel 12/18/24) and frequency, each band its
  own gain and **Invert**. **Link corners** (on by default) gives the two bands meeting at a split
  one corner frequency; untick it to set them apart. Drag the dots on the plot to move corners.
  Adding ways adds bands at the top (the old High band becomes a middle band with a new corner
  above it); removing ways drops the top bands and their wires. **Channels** (1–8) splits several
  signals, e.g. left and right, with one block: all channels share its settings and one set of
  coefficients on the DSP. Its outputs are grouped by channel (stereo 2-way: Low 1, High 1, Low 2,
  High 2), so changing the way count renumbers them; wires stay on their channel and band. A
  stereo 6-way crossover fills all 12 outputs of the ADAU1701; see the instruction budget below.

  The plot shows each band in its colour and, in white, the **Sum**: what the bands add up to when
  the speaker's drivers play together (ignoring the drivers themselves), with every band's gain,
  Invert and phase taken into account. With **Show phase** ticked, the phase of the sum is drawn
  below it. An inverted band, a gain or a corner moved apart shows up there at once.

  **Phase-aligned** (3 ways and more): the bands add up to a flat sum. Without it, Linkwitz-Riley
  bands still meet at −6 dB at each corner, but with three or more ways the bands further away
  add in a different phase and the sum dips between close corners (−4.7 dB around 150 Hz for a
  4-way at 80 Hz, 200 Hz and 1.2 kHz; about 1.3 dB at the 4-way's starting corners, 120 Hz,
  600 Hz and 3.5 kHz). Phase-aligned, the lower bands get a little extra phase shift so they line
  up with the higher ones: the sum is flat (within 0.05 dB) and only its phase turns, like a
  2-way's. It is on when you raise a crossover from 2 ways to more. It needs Linkwitz-Riley slopes, the same on both sides of
  every corner (otherwise it is greyed out); with Linkwitz-Riley 12 or 36, invert every other
  band, as you would on a 2-way. The bands above the second one are very slightly steeper below
  their low corner (they also pass through the lower corners' high-passes): typically under
  0.1 dB down to their −6 dB point with corners two octaves apart, up to 0.6 dB with corners an
  octave apart. It takes a little more DSP time (below).

  | Ways | Instructions per channel, Linkwitz-Riley 24 (single / double precision) | Phase-aligned | Linkwitz-Riley 48 |
  |---|---|---|---|
  | 2 | 30 / 42 | (same) | 58 / 82 |
  | 3 | 59 / 83 | 66 / 93 | 115 / 163 |
  | 4 | 88 / 124 | 109 / 154 | 172 / 244 |
  | 5 | 117 / 165 | 159 / 225 | 229 / 325 |
  | 6 | 146 / 206 | 216 / 306 | 286 / 406 |

  The program holds 1016 instructions in all. A phase-aligned stereo 6-way with Linkwitz-Riley 48
  everywhere in double precision doesn't fit (single precision or 5 ways do).
- **Crossover (SigmaStudio)** cells (under **Show SigmaStudio cells**): SigmaStudio's 2-way and
  3-way crossovers, each edge with its own type, corner and gain, plus Invert where SigmaStudio
  offers it; the plot shows the Sum too, and its phase with **Show phase**. **Link Enable** ties
  neighbouring corners together. **Channels** (1–8) splits several signals with one cell, all
  channels sharing its settings; 1 channel is SigmaStudio's own crossover.
- **EQ cells** and the **Parametric EQ (multi-band)**: per band choose peaking, shelves, low/high
  pass, band pass or notch, then set frequency, gain and Q (or drag the band's handle on the plot).
- **Limiter**: threshold (dB), RMS time constant (dB/s) and decay, with the transfer curve.

Crossover coefficients match SigmaStudio's own calculation bit for bit.

### Mixing and routing

The native **Mixer** does every mixing and routing job in one block; its toolbox entries (Mixer,
Source select, Crossfade, Router) are starting points. Its Properties show a matrix: a row per
input, a column per output.

- **Channels** above the matrix makes every input and output a group: with 2 (stereo), "In 1
  (L/R)" is a left / right pair and one crosspoint, selection or crossfade handles both channels.
  **Inputs** and **Outputs** set the matrix size; removing some drops only their wires, and every
  other wire stays on its pin even when pins move.
- Each output column has a **mode**:
  - **Mix**: a gain per input. Drag a field or type a level in dB; drag to the bottom or type
    "off" to switch the crosspoint off (right-click: 0 dB / off). **Mix (clickless)** ramps every
    gain change.
  - **Select**: one input, picked with the radio buttons (a mux). **Select (clickless)** crossfades
    to the newly selected input; its **Slew** row sets how fast.
  - **Crossfade**: pick input **A** and input **B** in the column, then set **Position** (0 = A,
    1 = B) and **Slew**.
  - **Route**: the Route columns share one input (the row with radio buttons) and carry it to one
    of them, the others silent (a demux). Click a radio in that row to pick the output; a radio in
    another row routes that input instead.
- **Pin** (Select, Crossfade, the first Route column): the selection or position comes from a
  control input pin added at the top of the block (wire a DC source, a GPIO code or a pot to it;
  selections are 0 = the first input, positions 0..1) instead of the panel.
- Gains, selections, positions, slew rates and the routed output only write parameters, so they
  are tuned live; modes, sizes, Channels, A / B, the routed input and pins change the program
  (a re-download when Live).

The block compiles each output to the code of the SigmaStudio cell that does the same job (its
matrix mixer, crossfade, index mux or demux), sample-identical to it, and shares work between
outputs where it can: a router's Select outputs read one copy of the inputs, and a stereo
clickless mix ramps each gain once for both channels.

## 3. Projects

- **File ▸ Save** (Ctrl+S), **Save As** (Ctrl+Shift+S), **Open** (Ctrl+O) and **Open Recent**.
  The window title shows the file name, with a `•` while there are unsaved changes; closing the
  window, New or Open ask before discarding them.
- You can also open a project from the command line: `adau-editor speaker.adauproj`.
- **Edit** has Undo/Redo (Ctrl+Z, Ctrl+Shift+Z or Ctrl+Y), Cut/Copy/Paste/Duplicate
  (Ctrl+X/C/V/D) and Select All (Ctrl+A). Copied cells also go to the system clipboard, so you can
  paste them into another editor window.
- **File ▸ Import SigmaStudio Project…** (or Open, or `adau-editor project.dspproj`) reads an
  ADAU1701 SigmaStudio project into a new, unsaved document — save it as `.adauproj` to keep it.
  Cells, wiring (T-junctions and hierarchical boards are flattened), positions, parameter values,
  crossover/EQ settings and the IC's control registers come across, and cells are placed in
  SigmaStudio's own compile order, so a project made only of supported cells compiles to exactly the
  program SigmaStudio builds. An **import report** lists anything that didn't come across exactly:
  cells this compiler can't build yet (kept as placeholders — delete or replace them to compile) and
  settings that couldn't be mapped. EQ sections are computed with SigmaStudio's own filter math, bit
  for bit.
- **File ▸ Export .dat + EEPROM…** compiles the project and writes `program_data.dat`,
  `spi_map.dat` (SigmaStudio-compatible) and `adau_boot.bin` (a self-boot EEPROM image) into a
  folder you choose.

Project files (`.adauproj`) are [MessagePack](https://msgpack.org) with named fields, so scripts
can read and change them. In Python:

```python
import msgpack

with open("speaker.adauproj", "rb") as f:
    project = msgpack.unpackb(f.read())

for node in project["nodes"]:
    print(node["id"], node["kind"], node["params"])
```

### Compiler: Compatible or Optimised

**Tools ▸ Compiler** is saved with the project (and undoable):

- **Optimised** (the default) builds the same sound with fewer instructions and RAM words: a
  Switch's outputs and a Mux are one native Mixer sharing one selection (and one crossfade), GPIO
  and pot selectors become a few instructions, and cells nothing reads are dropped. The status line
  shows both counts, e.g. "Optimised: 190 instr (Compatible 301)". The shipped 2-way switch example
  goes from 301 to 190 instructions. The whole design is still checked: an error in a cell the
  optimiser drops is still reported. A **Delay** set to 0 samples (0 ms, 0 m) is a true pass-through
  here, whatever its reserved length, so you can sweep it down to 0 during Live tuning as a
  parameter-only change (one extra instruction per Delay block).
- **Compatible** builds exactly what SigmaStudio would, byte for byte (pick it to compare with a
  SigmaStudio build). Native blocks are built as the SigmaStudio cells they replace (a 2-channel
  Gain as two Gain (no slew) cells), so every parameter name and address is SigmaStudio's.
  SigmaStudio's whole-sample Delay can't do 0: it reads its line before writing it, so at 0 it plays
  stale data (another cell's samples, or its own input ~43 ms late). The block gets a "!" note and a
  ⚠ next to the field; use 1 sample or Optimised. The Fractional Delay is a wire at 0 in both modes.

**Remove redundant NOPs (unconfirmed on hardware)**, under the two choices, is an extra for
Optimised mode, off by default and saved with the project. It deletes every `nop` that
SigmaStudio's own pipeline rules don't need, which frees instruction slots (the DSP runs at most
1016 per sample, so a design just over the limit can fit). Nothing else changes: same
instructions, addresses and parameters, so Live tuning and MCU parameter maps are unaffected. The
status line adds the count, e.g. "Optimised: 118 instr (Compatible 122; 4 NOPs removed)"; the
shipped examples save 1 to 9 instructions each. The rules are SigmaStudio's and haven't been
verified on a board yet: listen to the result on your hardware before relying on it (and report
back, see [HARDWARE-TEST-PLAN.md](HARDWARE-TEST-PLAN.md#9-pipeline-rules)). The simulator can't
tell the difference (it gives a NOP no effect either way).

Optimised output has no SigmaStudio reference; it is checked against Compatible in a DSP simulator
(same output, sample for sample). Native blocks use their own code here, with their own parameter
names (`Gain1_gain`, `Gain2_gain_ch3`, see [internals/NATIVE.md](internals/NATIVE.md)). Things to
know: parameter addresses differ from Compatible (an MCU
or ESP32 writing parameters by address must use the Optimised program's map), and meters on merged
or dropped cells go away. Details: [internals/OPTIMISER.md](internals/OPTIMISER.md).

## 4. Working with hardware

### Setup

Connect the USBi to the board's control port and to your computer. The indicator at the top right
turns from grey (**USBi: not found**) to amber/green once the programmer is found. On Linux you need
a udev rule for USB access without root; see [FLASHING.md](FLASHING.md#linux-setup-nusb-permissions).
On Windows with SigmaStudio installed there's nothing to do: the editor uses SigmaStudio's USBi
driver directly and SigmaStudio keeps working (use one program at a time). Without SigmaStudio, pick
**Device ▸ USBi Driver ▸ Use WinUSB** once (Windows asks for administrator rights); **Use
SigmaStudio's driver** in the same menu switches back (this switch is confirmed working on real
Windows; using SigmaStudio's driver directly isn't confirmed yet). Windows support is experimental; see
[FLASHING.md](FLASHING.md#windows-setup).

#### Over the network (Wi-Fi bridge)

A board with a network bridge (for example an ESP32 running a SigmaStudio-compatible "SigmaTCP"
server) works the same way. Open **Device ▸ Connection…**, choose **Network**, enter the board's
host and port (8086 by default) and the framing its server speaks (**Classic** for SigmaStudio's
ADAU1701 protocol, **Extended** for the ADAU145x / HiFiBerry variant), then **Apply**. The
indicator shows `TCP host:port` with *ready*, *connected* or *unreachable*. Download, Live,
Meters, Analyze and Monitor all go over the network; **Write EEPROM** sends the boot image to the
EEPROM address, which a bridge can store and replay at power-up. See
[FLASHING.md](FLASHING.md#tcpip-sigmatcp-transport) for the wire format.

**Device ▸ Hardware Configuration…** opens the ADAU1701 register setup (serial input/output formats, sample rate, ADC/DAC
power, multipurpose pins). Tick **Configure + start the chip** to send these registers with every
download and EEPROM write; otherwise the board keeps its own configuration.
The configuration is saved with the project. **Set as default** makes it what File ▸ New and the
examples start from; **Reset to default** loads your default into the project (undoable), and the
panel says when the project differs from it. Opening a project never changes your default.

![Hardware configuration](img/hardware.png)

### Download, Live and Meters

- **Download (live)** compiles and loads the program into the DSP's RAM and starts it. Nothing is
  stored permanently: a power cycle restores whatever the board boots from.
- **Live** streams parameter changes to the running DSP as you edit (a fader drag is sent within
  ~50 ms). A value you type into a number field is applied only when you press Enter or leave
  the field, so typing -30 over -20 never sends -3 on the way. It only turns on when the board is
  running exactly the current program, so press Download first; when you connect to a board
  already running it, the editor reads its current values back and starts from those. Each
  filter's coefficients are always updated together, so a change never leaves a filter
  half-updated. Changing the schematic itself (adding, removing or rewiring cells) turns Live
  off until you Download again. If the connection to a network bridge drops and comes back, the
  next change downloads the whole design again, since the bridge may have reset the DSP. A project saved by an older version whose cells weren't placed in
  signal-flow order compiles to a different (corrected) program now, so it also needs one
  Download.
- **Meters** shows live readback values (levels, the limiter's ratio and active flag) on the cells'
  output pins. Same requirement: Download first. **Meters work in Simulation only for now**: with a
  real board the button is greyed out, because the ADAU1701's data RAM can't be read from the
  control port (see [the plan](internals/LIVE-READBACK-PLAN.md)).

### Making it permanent: Write EEPROM

**Write EEPROM** stores the program in the board's self-boot EEPROM. The first click arms it, the
second writes. The editor reads the EEPROM back to check it. Always try a project with
**Download (live)** first.

### Simulation (no board)

**Device ▸ Simulation (no board)** runs the design on a built-in model of the ADAU1701's core
instead of a board, so you can hear it offline. The simulated board takes the place of the USBi /
network board: the status shows **Simulator**, **Download (live)** loads it, **Live** tuning and
safeload work as with hardware, and **Meters** work here (including the green "playing" case of a
Switch or Mux), unlike on a real board for now. Turning it off returns to your real connection. Write EEPROM doesn't apply.

The **Simulation** window (Device ▸ Simulation Panel…) is its own window: it keeps playing,
metering and taking Play / Stop / Download while the main window is minimised or hidden, and shows
the editor's last status line itself.

- **Play / Stop** runs the simulation in real time. It plays only after a Download.
- **Inputs**: a source per DSP input (ADC0/1, SDIN0–3 left/right; the ones the design reads are
  shown bright): silence, sine, logarithmic sweep, white or pink noise, impulses, an **audio file**
  (WAV, FLAC, MP3, Ogg Vorbis; resampled to the DSP's rate with simple linear interpolation, which
  rolls off a little near 20 kHz) or a channel of the **system audio input**. **Loop audio files**
  restarts files at their end.
- **Audio**: **System device** or **PipeWire / JACK ports** (Linux).
  - **System device**: press **Scan devices**, then choose an output device (and optionally an
    input device). Devices sharing a name are told apart by their ALSA id (hover shows it). With no
    output device the simulation still runs, for the meters and the scope. The panel counts samples
    dropped if the device ever runs dry.
  - **PipeWire / JACK ports**: Play registers the simulator as a JACK client (PipeWire runs it
    natively through pipewire-jack; real JACK works too) with one port per DSP input — `ADC0`,
    `ADC1`, `SDIN0 L` … `SDIN3 R` — and per output — `DIG0` … `DIG7`, `DAC0` … `DAC3` — under the
    **Client name** (default `adau-editor`). Route them with qpwgraph, Helvum, `pw-link` or
    `jack_connect`, e.g. a music player into `SDIN0 L`/`SDIN0 R`, `DAC0`/`DAC1` to your speakers and
    `DAC2` to an interface channel for the sub:

    ```sh
    pw-link -o | grep adau-editor          # the outputs
    pw-link "adau-editor:DAC0" "alsa_output.usb-…:playback_FL"
    ```

    Nothing is connected unless you tick **Connect DAC0 / DAC1 to the system playback** (connects
    them to the first two physical playback ports when Play starts). An input reads its port when
    its source is **Port** (**All used inputs from ports** sets every input the design reads). The
    ports exist while playing; Stop removes them. The simulator runs at the audio graph's sample
    rate: if that isn't the design's rate (48 kHz unless the hardware configuration says otherwise),
    the status line says so — filter corners and times then scale by the ratio. Needs libjack at run
    time (the `pipewire-jack` package on most distributions); without it the option is greyed out.
- **Outputs**: with a system device, each DAC / digital output can play on a channel of the output
  device (DAC0 and DAC1 go to outputs 1 and 2 by default; several outputs on one channel are mixed);
  with PipeWire / JACK every output is its own port. Any output can be recorded (**Rec**). **Record while playing** writes the recorded outputs to a WAV file (32-bit float) from
  Play to Stop.
- **Virtual board**: the level of every MP pin (what a GPIO input reads) and the four aux-ADC
  inputs (pots). A selector's **Simulate** row drives these too while simulating.
- **Scope**: the waveform or the spectrum of one output.
- **Render to WAV…** runs the current design offline, much faster than real time, and saves the
  recorded outputs: for the length of the longest audio file (when files don't loop), otherwise for
  the duration next to the button.

The simulation follows the core's instructions exactly as the compiler emits them, but some details
of the real chip are modelled from analysis rather than measured on a chip (rounding and
saturation, the GPIO level encoding, pipeline timing; see
[internals/SIMULATOR.md](internals/SIMULATOR.md)). Analog behaviour —
converter filters, levels, noise — is not modelled: 0 dBFS in is 0 dBFS out.

## 5. Analyze and Monitor: recovering a board's design

These tools help with boards whose original SigmaStudio project you don't have.

- **Analyze** (Tools ▸ Analyze Program…) reads the program running on the DSP (or uses your current compile when no device is
  connected), matches each part against the cell library, and lists which parameter-RAM address
  belongs to which cell.

  ![Analyze window](img/analyze.png)

- **Monitor** (Tools ▸ Parameter Monitor…) watches parameter RAM while the board's own microcontroller writes to it (e.g. when
  you turn the board's volume knob):
  - **Watch** polls about 4 times a second and highlights addresses that change.
  - **Map a control** works when the microcontroller shares the I²C bus with the USBi: press
    **1. Capture A**, move one control (disconnect the USBi first if the bus is shared, then
    reconnect), then press **2. Diff vs A**. The addresses that changed belong to that control.
  - **Recover schematic** groups the values into likely cells (runs of five values become a biquad
    filter, single values a gain); **Build nodes** puts them on the canvas.
  - **Load aux-ADC pot probe** reads potentiometers wired to the DSP's auxiliary ADC.

  ![Monitor window](img/monitor.png)

  The read/write buttons are disabled until a USBi is connected. See [RECOVERY.md](RECOVERY.md) for the
  whole method, including the shared-bus caution.

## 6. Keyboard and mouse shortcuts

Also available in **Help ▸ Keyboard & Mouse Shortcuts** (on macOS, Cmd replaces Ctrl).

| Shortcut | Action |
|---|---|
| Ctrl+N / Ctrl+O | New / Open project |
| Ctrl+S / Ctrl+Shift+S | Save / Save As |
| Ctrl+Z | Undo |
| Ctrl+Shift+Z or Ctrl+Y | Redo |
| Ctrl+X / Ctrl+C / Ctrl+V | Cut / Copy / Paste |
| Ctrl+D | Duplicate selection |
| Ctrl+A | Select all |
| Ctrl+G / Ctrl+Shift+G | Group selection into a sub-diagram / Ungroup |
| Ctrl+Alt+G | Make a Switch / Case from the selection (it becomes case 1) |
| Double-click a sub-diagram, Esc | Open it, leave it |
| Del | Delete selection |
| Drag output pin → input pin | Wire two cells |
| Double-click a wire | Straight / 90° routing |
| Drag a selected wire's segment | Move it (next to a pin: add two corners) |
| Left-drag on empty canvas | Box-select |
| Right-drag | Pan |
| Mouse wheel | Zoom |

## 7. Troubleshooting

When you report a problem, open **Help ▸ About adau-editor**, click **Copy** and paste the text
into the report. It lists the version and commit, the build, your OS and display, and the USBi's
state (on Windows, also which driver it uses).

| Symptom | What to do |
|---|---|
| `USBi not found (looked for 0456:7031)` | Check the cable; on Linux install the udev rule (see FLASHING.md). Some clones use other USB IDs. |
| A permission error when connecting | The udev rule is missing or the device was plugged in before it was installed: re-plug it. |
| `The USBi has no driver adau-editor can use` (Windows) | Follow the hint under Device ▸ Connection…: plug the USBi in once with SigmaStudio running if it's installed, else Device ▸ USBi Driver ▸ Use WinUSB. |
| `no I2C device answered at 0x34` | The USBi works, but the board doesn't answer: check the cable to the board's control port and the board's power. |
| **Live** or **Meters** won't switch on | The board isn't running the current program. Press **Download (live)** first. |
| `Compile error: … is not connected` | Every input of a cell needs a wire; the cell at fault is selected. |
| A cell you need isn't in the Toolbox | Tick **Show SigmaStudio cells** and hover it to see why it's hidden. |
| A file dialog doesn't appear (Linux) | The dialogs use the desktop portal (`xdg-desktop-portal`) or `zenity`; install one of them. |
| Project won't open: "format version … not supported" | The file was saved by a different version of adau-editor. |
