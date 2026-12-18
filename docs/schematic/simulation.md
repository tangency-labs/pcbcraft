# Simulate a schematic

The desktop **Simulation** workspace runs an analysis on the open schematic sheet and shows
the result on the drawing: moving markers for current flow, probe readouts at chosen pins and
wires, and a waveform chart. It supports a DC operating point, a DC sweep, an AC response and a
transient analysis. The browser app does not include Simulation.

[![Simulation workspace playing a transient result of a two-transistor multivibrator, with current markers on the conducting branch, two voltage readouts and the collector waveform below.](../book/images/simulation-transient.png)](../book/images/simulation-transient.png)

## Prepare the circuit

Every part on the sheet needs a simulation model, or must be excluded from simulation:

- **Sources:** place a **Voltage source** or **Current source** from the **Simulation**
  collection in the Parts Catalog.
- **Semiconductors:** the same collection has a **Diode**, an **NPN** and a **PNP** transistor
  with starter SPICE parameters. See the [Simulation library](../../libraries/simulation/README.md)
  for their parameters and for editing a model in the Symbol Editor.
- **Resistors and capacitors** from Basic components are modelled from their **Value**, such as
  `470`, `47k` or `22n`: **Resistor**, **Resistor (rectangle)** and **Capacitor**.
  **Capacitor (polarized)** has no model yet.
- **Power symbols** join their nets even when **Exclude from simulation** is enabled.
- **Anything else**, such as a connector, makes the run stop with a message like
  `J1 needs a simulation model.` Select the part and set **Exclude from simulation** in
  Properties. Its model is left out, while its wires still define their nets.

Connect a **Ground** symbol to the reference node, or name the reference net `GND` or `0`. A
circuit with one source can instead use that source's return terminal as the reference.

## Set up a source

Select a source on the schematic and open **Properties → Simulation source**:

| Setting | Use |
| --- | --- |
| **DC** | The level for a DC operating point and a DC sweep |
| **AC magnitude**, **AC phase (°)** | The stimulus for an AC response |
| **Waveform** | **DC**, **Pulse** or **Sine** for a transient analysis |
| **Pulse settings** | Low, High, Delay, Rise, Fall, Width and Period |
| **Sine settings** | Offset, Amplitude, Frequency, Delay, Damping and Phase |
| **SPICE parameters** | The same settings typed as a SPICE source clause, such as `DC 5 AC 1` |

The form displays voltage in volts, current in milliamps and time in the units beside each field.
The SPICE parameters use volts, amps and seconds. **Apply source parameters** replaces the source
settings in the form, so include any DC or AC stimulus you want to keep. For example, use
`DC 5 AC 1 PULSE(0 5 0 1u 1u 2m 10m)` for a voltage source with a 5 V DC level, a 1 V AC
magnitude and a 2 ms transient pulse width. On a current source, `DC 2m` sets a constant 2 mA
with no AC stimulus.

Settings saved with a source instance always apply. A source without them gets a fallback: with
a fresh setup, the first enabled source gets the default stimulus. If it is a voltage source, its
transient waveform is a 0–5 V pulse that is high for 2 ms of every 10 ms. Other unconfigured
sources start at zero. Choose **Apply changes** to save the settings with that
source instance.

## Run an analysis

Choose **Simulation** from the workspace picker. The Simulation panel sits beside the
schematic. **Simulation setup** on the ribbon shows or hides the panel, and **Run analysis**
solves the circuit.

| Analysis | Settings |
| --- | --- |
| **DC operating point** | None |
| **DC sweep** | **Sweep source**, then **Start**, **Stop** and **Step** in that source's unit |
| **AC response** | **Spacing** (Decade, Octave or Linear), **Start (Hz)**, **Stop (Hz)** and points per decade, per octave or in total |
| **Transient** | **Start (ms)**, **Stop (ms)**, **Output step (µs)** and **Max step (µs)** |

To run a directive written in a text note on the sheet, choose the matching analysis under
**Type** before enabling **Use schematic directives**. A fresh setup defaults to **Transient**
and looks for `.tran`. For an `.ac` note, choose **AC response**.

**SPICE directive** shows the resolved directive as a read-only line. To apply a directive to
the setup directly, paste or type it into the field below and choose **Apply directive**. This
clears **Use schematic directives**, so later edits to the sheet's note no longer drive the
analysis.

## Read the results

The results controls depend on the analysis:

- **Transient:**
  - **Time (ms)** and the slider choose an instant.
  - **Play** steps through the whole run in about eight seconds at **Playback speed** 1×. The
    speed ranges from 0.01× to 8×.
  - **Replay** starts again from the beginning.
  - **Jump to fall** appears when the earliest first falling edge among the pulse sources lies
    inside the run. It moves the cursor 2.5% of the run past that edge, stopping at the end of
    the run, so with a long run and a short pulse period the cursor can land several pulses
    later.
- **DC sweep** and **AC response:** the slider chooses a sample and shows its source level or
  frequency. An AC result also animates the phase, one cycle every three seconds at 1×.
- **DC operating point:** **Pause flow** and **Resume flow** stop and restart the current
  markers.

Markers move along the wires in the direction of current flow. They follow power symbols and
net labels wherever the current in a drawn branch can be worked out from the solved terminals.

## Probes and waveforms

| Probe | How to place it |
| --- | --- |
| **Voltage** | Select **Voltage** in the probe controls, pick a pin or wire, then place the readout |
| **Differential** | Select **Differential**, pick the positive pin or wire followed by the negative one, then place the readout |
| **Current** | Select **Current**, pick a pin, part or wire, then place the readout |
| Expression | Type `V(net)`, `V(positive, negative)`, `I(reference)` or `I(reference, pin)`, choose **Add expression**, then place the readout |

Readouts show the value at the chosen instant or sample. **Clear probes** removes them all. For
expression syntax, including quoting, see the
[Simulation library](../../libraries/simulation/README.md).

Component references in expressions ignore ASCII case. If two participating parts are
both named `R1` (or `R1` and `r1`), `I(R1)` and pin expressions for that reference
show no sample. Pick the part or pin directly on the canvas, or give the parts distinct
references and run again. A textual `.dc` directive likewise needs a unique source name.

**Waveforms** opens a chart of one probe in a split pane, and **Detach waveforms** opens it in a
separate window. Choose the probe from the list above the chart. For a transient result,
**FFT** shows the spectrum instead. Outside the FFT view, a click or drag on the chart moves the
cursor. It can land between solved samples, and the schematic then shows the last sample at or
before the cursor.

## Save and share the setup

**Save Project** stores each sheet's analysis settings, playback speed and probes in the
project folder (`simulation.json`) or `.pc` archive. Reopen the project and enter Simulation to
restore them and run the analysis again. **Open setup** and **Save setup** import and export a
separate `.pcsim` file. Open the matching project and sheet before importing that file, since the
saved probes refer to objects on that sheet.

Through MCP, `simulation.set_setup` replaces a sheet's settings, probes and playback speed as
one undoable edit. `schematic.set_symbol_fields` sets a source's `simulation_source`.

## Not yet

- SPICE subcircuit models, such as a vendor op-amp model, are planned.
- Only the parts listed in [Prepare the circuit](#prepare-the-circuit) have models.
- Simulation runs only in the desktop app.
