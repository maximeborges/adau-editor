# adau-editor documentation

## Using adau-editor

| Document | What it covers |
|---|---|
| [User guide](USER-GUIDE.md) | A full session: building a schematic, cell settings, filters, Switch / Case, projects, hardware, simulation, shortcuts, troubleshooting. |
| [Flashing and live tuning](FLASHING.md) | USBi and TCP connections, Download, Write EEPROM, live tuning, meters, setup per OS, the on-wire protocols. |
| [Hardware configuration](HARDWARE.md) | The ADAU1701 control registers and the Hardware panel. |
| [Recovering a design from a running board](RECOVERY.md) | Analyze and Monitor, the A/B-diff method, the shared I2C bus caution, aux-ADC pots. |
| [Hardware test plan](HARDWARE-TEST-PLAN.md) | What still needs confirming on a real board, step by step. Results welcome. |

## How it works

For contributors. Start with the architecture overview; the project's
[CONTRIBUTING.md](../CONTRIBUTING.md) and [CLAUDE.md](../CLAUDE.md) cover building, testing and
conventions.

| Document | What it covers |
|---|---|
| [Architecture](internals/ARCHITECTURE.md) | Modules, the compile pipeline, the full-IC compile rules (net ownership, pin identity and numbering), devices, the editor's design. |
| [Program words](internals/ISA.md) | The 40-bit instruction word, instruction forms, memory map and constants. |
| [Compiler: assembler and allocator](internals/SCHEDULER.md) | Why the compiler doesn't schedule, address allocation, cell emission order. |
| [Crossovers](internals/CROSSOVER.md) | Crossover cells: coefficient layout, design math, generated code, per-band model; N-way and phase-aligned crossovers. |
| [Filters and EQ](internals/FILTERS.md) | RBJ biquads, multi-band EQ, SigmaStudio's EQ designs. |
| [Repeater cells](internals/REPEATERS.md) | Growable cells: unit counts, pin order, how their code is produced. |
| [Optimising compiler](internals/OPTIMISER.md) | The Optimised mode's rewrites, NOP elision, and how they're checked. |
| [Native blocks](internals/NATIVE.md) | Blocks with their own code generators: model, compile hooks, coefficient names, validation, every block, the editor side, how to add one. |
| [Native blocks: plan](internals/NATIVE-PLAN.md) | What is done and what is still open. |
| [Live readback plan](internals/LIVE-READBACK-PLAN.md) | How meters will read data RAM on a board. |
| [Simulator](internals/SIMULATOR.md) | The instruction-level interpreter behind Simulation mode and the optimiser tests. |
| [Cell parameter semantics](internals/PARAM-SEMANTICS.md) | Generated: what every cell coefficient means (control, unit, range, formula). |
| [Cell parameter map](internals/CELL-PARAM-MAP.md) | Every catalog cell's coefficients in order, with data and instruction counts (a snapshot of the templates). |
