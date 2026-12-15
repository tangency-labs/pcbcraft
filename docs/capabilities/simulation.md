# Simulation capabilities

## Available

- A desktop [Simulation workspace](../schematic/simulation.md) for native schematic views, with
  DC operating point, DC sweep, AC response (decade, octave or linear spacing) and transient
  analyses. Each analysis can be set in the panel or from a schematic or typed SPICE directive.
- Models for voltage and current sources, diodes, NPN and PNP transistors from the bundled
  [Simulation library](../../libraries/simulation/README.md), and for the Basic-components
  **Resistor**, **Resistor (rectangle)** and **Capacitor** from their values. **Capacitor
  (polarized)** has no model yet. **Exclude from simulation** omits a part's model while its
  wiring still defines nets.
- Per-instance source settings in Properties: DC level, AC magnitude and phase, and a DC, pulse
  or sine transient waveform, also accepted as a SPICE source clause.
- Results on the schematic:
  - current-flow markers;
  - voltage, differential, current and expression probes with placed readouts;
  - transient playback from 0.01× to 8×, with a time slider and **Jump to fall**, which moves
    the cursor 2.5% of the run past the earliest pulse fall, stopping at the end of the run;
  - sample sliders for DC sweeps and AC responses, and an animated AC phase preview.
- A waveform chart in a split pane or a separate window, with an FFT view for transient results.
- Analysis settings, playback speed and probes saved per sheet with the project, plus `.pcsim`
  import and export. `simulation.set_setup` sets them through MCP.

## Remaining scope

- SPICE subcircuit bindings, which would pin a model and its pin mapping in the project.
- Models for other part kinds.
- Simulation in the browser app.
