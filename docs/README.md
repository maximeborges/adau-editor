# adau-editor documentation

## Using adau-editor

| Document | Covers |
|---|---|
| [User guide](USER-GUIDE.md) | A full session: schematic, cell settings, filters, Switch / Case, projects, hardware, simulation, shortcuts, troubleshooting |
| [Flashing and live tuning](FLASHING.md) | USBi and TCP connections, Download, Write EEPROM, live tuning, per-OS setup, protocols |
| [Hardware configuration](HARDWARE.md) | ADAU1701 control registers, the Hardware panel |
| [Recovering a design from a running board](RECOVERY.md) | Analyze, Monitor, A/B diffs, shared I2C bus caution, aux-ADC pots |
| [Hardware test plan](HARDWARE-TEST-PLAN.md) | What still needs confirming on a real board, step by step (results welcome) |

## How it works

For contributors: start with the architecture overview. Building, testing and conventions:
[CONTRIBUTING.md](../CONTRIBUTING.md), [CLAUDE.md](../CLAUDE.md).

| Document | Covers |
|---|---|
| [Architecture](internals/ARCHITECTURE.md) | Modules, compile pipeline, full-IC compile rules (net ownership, pin identity and numbering), devices, editor design |
| [Program words](internals/ISA.md) | 40-bit instruction word, instruction forms, memory map, constants |
| [Compiler: assembler and allocator](internals/SCHEDULER.md) | Why there's no scheduler, address allocation, cell emission order |
| [Crossovers](internals/CROSSOVER.md) | Coefficient layout, design math, generated code, per-band model, N-way and phase-aligned crossovers |
| [Filters and EQ](internals/FILTERS.md) | RBJ biquads, multi-band EQ, SigmaStudio's EQ designs |
| [Repeater cells](internals/REPEATERS.md) | Growable cells: unit counts, pin order, code generation |
| [Optimising compiler](internals/OPTIMISER.md) | Optimised mode rewrites, NOP elision, how they're checked |
| [Native blocks](internals/NATIVE.md) | Blocks with their own code generators: model, compile hooks, coefficient names, validation, block list, editor side, adding one |
| [Native blocks: plan](internals/NATIVE-PLAN.md) | Done and still open |
| [Live readback plan](internals/LIVE-READBACK-PLAN.md) | How meters will read data RAM on a board |
| [Simulator](internals/SIMULATOR.md) | Instruction-level interpreter behind Simulation mode and the optimiser tests |
| [Cell parameter semantics](internals/PARAM-SEMANTICS.md) | Generated: every cell coefficient's control, unit, range, formula |
| [Cell parameter map](internals/CELL-PARAM-MAP.md) | Every catalog cell's coefficients in order, data and instruction counts (template snapshot) |
