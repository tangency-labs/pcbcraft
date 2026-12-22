# Pull resistor presence and range

The `pull_resistor` electrical rules check verifies that wired or named nets
containing `open_collector` or `open_emitter` pins have a pull resistor to a
power or reference rail, and that the resistor's value falls within the default
pull range.

## What is checked

- **Presence (`missing_pull_resistor`, warning):** Every wired or named net with
  at least one `open_collector` or `open_emitter` pin must have at least one
  two-terminal passive resistor whose other terminal connects to a power or
  reference rail. Unwired, unnamed pins stay with the
  [no-connect check](no-connect-markers.md); wiring a no-connect-marked pin
  still produces a pull-resistor finding.
- **Rail resolution:** A net counts as a power or reference rail only from
  declared electrical types (`power_out`, `power_in`, or an explicit power
  symbol terminal) or a declared working voltage (`electrical_intent.set`).
  Net display names such as `VCC` or `GND` do not by themselves make a net a
  rail, and a series resistor to an ordinary signal net does not satisfy pull
  presence.
- **Resistance range (`pull_resistor_out_of_range`, warning):** Each pull
  resistor's exact canonical resistance (from its pinned part specification,
  fixed parameter, exact requirement, or symbol value) is compared against
  **1 kΩ to 100 kΩ** inclusive without floating-point rounding. Values below
  1 kΩ report `kind: "too_low"` and values above 100 kΩ report `kind: "too_high"`.
- **Not checked (`unknown_resistance`):** A pull resistor whose resistance value
  is missing or cannot be parsed as a resistance quantity (for example, the
  placeholder `R`) is listed under `not_checked` rather than passing silently.

## Waivers

Both `missing_pull_resistor` and `pull_resistor_out_of_range` findings can be
[waived](erc-waivers.md). A missing-pull waiver tracks the net names and pins on
the net; an out-of-range waiver tracks the resistor identity, signal net, rail
net, resistance value, and range bounds.