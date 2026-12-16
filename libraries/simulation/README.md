# Simulation library

For running analyses, probes and waveforms, see
[Simulate a schematic](../../docs/schematic/simulation.md).

In the Symbol picker, choose **Simulation** alongside **Basic components** and
**Power**. Place a **Voltage source** or **Current source** and connect it to the circuit. PCBcraft saves
the placed symbol definition with the project. To remove the collection from the
catalog, clear **Enabled** on the **Simulation** row in **Preferences → Libraries**.
Projects can still use simulation sources already placed on their schematics.

The desktop Simulation workspace supports independent voltage and current sources, diodes,
NPN and PNP transistors, and the Basic-components **Resistor**, **Resistor (rectangle)** and
**Capacitor**. **Capacitor (polarized)** has no model yet.
The generic diode and transistor symbols provide starter parameters. Both transistor
models set the zero-bias junction capacitances to 8 pF at the base–emitter
junction (`CJE`) and 4 pF at the base–collector junction (`CJC`). For a specific
device, open a local copy in the Symbol Editor and choose **Library → Simulation model**.
Edit, add or remove SPICE parameters, then choose **Apply**. Use **Publish** to
save the edited symbol as a library revision. Placed symbols retain their pinned revision.

Select a source on the schematic and
open **Properties → Simulation source** to set its DC level, AC magnitude and
phase, or transient waveform. **Apply changes** saves the settings with that
source instance. For a
multi-source circuit, connect a **Ground** symbol to the reference node, or name
the reference net `GND` or `0`. Single-source circuits can use the source’s
return terminal as the reference. For DC Sweep, select the source to sweep.
The controls use volts for voltage sources and milliamps for current sources.
Wire current probes and flow markers follow power symbols and net labels when
the current in the drawn branch can be determined from the solved terminals.
With **Exclude from simulation** set on a component, its model is omitted
while its schematic wires still define their nets.

**Save Project** stores the analysis settings, playback speed and probes for each
sheet in the project folder or `.pc` archive. Reopen the project and enter
Simulation to restore them and rerun the analysis. **Open setup** and **Save setup**
can still import and export a separate `.pcsim` file.

Expression probes accept `V(net)`, `V(positive, negative)`, and `I(reference)`.
Use `I(reference, pin)` to specify a terminal explicitly, including when the
reference or pin contains a period. A target can be double-quoted to include
punctuation such as commas or parentheses. Inside quotes, use `\"` for a
literal quote and `\\` for a literal backslash.

To try a DC analysis, connect a voltage source across two 1 kΩ resistors
in series and set the source to 5 V. In **Simulation → Run**, select
**DC operating point** and run the analysis. A voltage probe at the resistor
junction reads 2.5 V relative to the source return.

Simulation sources are excluded from PCB and manufacturing outputs. The
shipped definitions use the [native simulation binding](../../docs/libraries/symbol-schema.md#simulation-bindings),
which can also be authored in other native libraries.

SPICE subcircuit bindings are planned. A reusable library symbol could carry a
model dependency and a mapping from its logical pin IDs to the ordered
`.SUBCKT` ports. Placing that symbol would pin the exact model and pin mapping in
the project when the model permits embedding. Simulation would then use the
pinned copy when the project is reopened offline.
