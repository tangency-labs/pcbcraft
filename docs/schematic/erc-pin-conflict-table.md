# ERC Pin-Type Conflict Table

This reference defines the symmetric default pin-type and hierarchical-interface
conflict table in `crates/engine/src/erc/conflict_table.rs`. It covers all 11
component pin electrical types from the [symbol library format](../libraries/symbol-library.md)
plus the 5 hierarchical sheet interface directions from
[hierarchical sheets](hierarchical-sheets.md) (16 connection kinds, 136 unordered
pairs).

> **Scope and status:** This document defines the default conflict table data
> model, its documented rationale, and the per-net `pin_conflict` ERC rule in
> `crates/engine/src/erc/pin_conflict.rs` (evaluated by `schematic.run_erc`).
> `multiply_driven` separately summarizes driver conflicts once per resolved net.
> `boundary_direction` uses the defaults to check pins on each distinct side of a
> placed interface. If the sides remain connected after cutting the interface,
> [one check covers the shared net](hierarchical-sheets.md).
> Project-file storage and editing commands, the per-pin "electrical type not
> set" warning for connected `unspecified` pins and the GUI grid editor remain
> follow-up work under [#47](https://github.com/tangency-labs/pcbcraft/issues/47).

## Axes and orientation

Each row and column is one [`ConnectionKind`](../../crates/engine/src/erc/conflict_table.rs):

- **Component pin types (11):** `passive`, `input`, `output`, `bidirectional`,
  `power_in`, `power_out`, `unspecified`, `tri_state`, `open_collector`,
  `open_emitter`, `no_connect`.
- **Hierarchical interface directions (5):** `interface_input`,
  `interface_output`, `interface_bidirectional`, `interface_tri_state`,
  `interface_passive`.

Interface directions are evaluated from the net on the parent side of a sheet
symbol (the sheet pin):

- `interface_input` receives a signal into the child sheet, so an `output` pin
  driving an `interface_input` sheet pin is `ok`.
- `interface_output` drives the parent net out of the child sheet, so two
  `interface_output` sheet pins on one net (or an `output` pin with an
  `interface_output` sheet pin) are an `error`.
- When checking a child-side hierarchical label locally, `ConnectionKind::from_hierarchical_label`
  inverts `input` and `output` to reflect the net-facing role on the child sheet
  (`input` feeds the child net; `output` drains it) while keeping
  `bidirectional`, `tri_state` and `passive` unchanged.

## Severities and symmetry

Every cell holds one of three severities:

- `.` (`ok`) — allowed connection; produces no ERC finding.
- `W` (`warning`) — suspicious connection that warrants review.
- `E` (`error`) — invalid electrical connection or direct contention risk.

The severity type encodes and decodes only the exact JSON strings `"ok"`,
`"warning"`, and `"error"`. Object forms such as `{"warning":null}` are invalid.

The table is strictly symmetric (`get(a, b) == get(b, a)`). Canonical cell keys
use `<first>:<second>` with `first <= second` in the table order below. Resetting
to defaults restores this exact matrix.

## Default conflict matrix

Abbreviations: `PAS` passive, `IN` input, `OUT` output, `IO` bidirectional,
`PIN` power_in, `POU` power_out, `UNS` unspecified, `HIZ` tri_state, `OC`
open_collector, `OE` open_emitter, `NC` no_connect, `iIN` interface_input,
`iOU` interface_output, `iIO` interface_bidirectional, `iHZ` interface_tri_state,
`iPA` interface_passive.

| | PAS | IN | OUT | IO | PIN | POU | UNS | HIZ | OC | OE | NC | iIN | iOU | iIO | iHZ | iPA |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| **PAS** | . | . | . | . | . | . | . | . | . | . | E | . | . | . | . | . |
| **IN** | . | . | . | . | . | . | . | . | . | . | E | . | . | . | . | . |
| **OUT** | . | . | E | . | . | E | . | W | E | E | E | . | E | . | W | . |
| **IO** | . | . | . | . | . | W | . | . | . | W | E | . | . | . | . | . |
| **PIN** | . | . | . | . | . | . | . | W | . | . | E | . | . | . | W | . |
| **POU** | . | . | E | W | . | E | . | E | E | E | E | . | E | W | E | . |
| **UNS** | . | . | . | . | . | . | . | . | . | . | E | . | . | . | . | . |
| **HIZ** | . | . | W | . | W | E | . | . | W | W | E | . | W | . | . | . |
| **OC** | . | . | E | . | . | E | . | W | . | . | E | . | E | . | W | . |
| **OE** | . | . | E | W | . | E | . | W | . | . | E | . | E | W | W | . |
| **NC** | E | E | E | E | E | E | E | E | E | E | E | E | E | E | E | E |
| **iIN** | . | . | . | . | . | . | . | . | . | . | E | . | . | . | . | . |
| **iOU** | . | . | E | . | . | E | . | W | E | E | E | . | E | . | W | . |
| **iIO** | . | . | . | . | . | W | . | . | . | W | E | . | . | . | . | . |
| **iHZ** | . | . | W | . | W | E | . | . | W | W | E | . | W | . | . | . |
| **iPA** | . | . | . | . | . | . | . | . | . | . | E | . | . | . | . | . |

Counts across all 136 unordered cells: 92 `ok`, 14 `warning`, 30 `error`.

## Documented reasons for every non-ok cell

### Passive pins and passive interfaces

`passive` and `interface_passive` are `ok` against every ordinary connection
kind, except wiring them to a `no_connect` pin (which is an `error`, listed
under [No-connect pins](#no-connect-pins-no_connect)). Passive terminals
(resistors, capacitors, inductors, connectors, jumpers) do not drive or
constrain a net by themselves.

### Push-pull outputs and output interfaces (`output`, `interface_output`)

| Pair | Severity | Reason |
| --- | --- | --- |
| `output:output` | `error` | Two push-pull output pins driving the same net cause driver contention. |
| `output:interface_output` | `error` | Output pin connected to an output-direction sheet interface causes driver contention on the net. |
| `interface_output:interface_output` | `error` | Two output-direction sheet interfaces driving the same net cause driver contention. |
| `output:open_collector`, `open_collector:interface_output` | `error` | Push-pull output or output interface driving high contends with an open-collector pin pulling low. |
| `output:open_emitter`, `open_emitter:interface_output` | `error` | Push-pull output or output interface driving low contends with an open-emitter pin pulling high. |
| `output:power_out`, `power_out:interface_output` | `error` | Connecting a push-pull output or output interface to a power output shorts the driver to the supply rail. |
| `output:tri_state`, `tri_state:interface_output`, `output:interface_tri_state`, `interface_output:interface_tri_state` | `warning` | Risks contention whenever the tri-state driver is enabled alongside the push-pull output. |

### Power outputs and power inputs (`power_out`, `power_in`)

| Pair | Severity | Reason |
| --- | --- | --- |
| `power_out:power_out` | `error` | Two power outputs connected together short two supply drivers on the same net. |
| `power_out:tri_state`, `power_out:interface_tri_state` | `error` | Tri-state driver connected to a power output shorts the driver to the supply rail when enabled. |
| `power_out:open_collector` | `error` | Open-collector pin connected to a power output shorts the supply rail when the transistor turns on. |
| `power_out:open_emitter` | `error` | Open-emitter pin connected to a power output risks shorting the driver against the supply rail. |
| `bidirectional:power_out`, `power_out:interface_bidirectional` | `warning` | Bidirectional pin or interface connected to a power output risks shorting the driver to the supply rail if it drives the net. |
| `power_in:tri_state`, `power_in:interface_tri_state` | `warning` | Tri-state driver on a power input rail; verify this is not an unintended connection to a supply net. |

### Bidirectional, tri-state, open-collector and open-emitter combinations

| Pair | Severity | Reason |
| --- | --- | --- |
| `bidirectional:open_emitter`, `open_emitter:interface_bidirectional` | `warning` | Risks contention if the bidirectional pin or child sheet drives low while the open-emitter pulls high. |
| `tri_state:open_collector`, `open_collector:interface_tri_state` | `warning` | Risks contention if the tri-state driver drives high while the open-collector pulls low. |
| `tri_state:open_emitter`, `open_emitter:interface_tri_state` | `warning` | Risks contention if the tri-state driver drives low while the open-emitter pulls high. |

### Unspecified pins (`unspecified`)

`unspecified` carries no pairwise warnings in the default matrix and is `ok`
against every connection kind except `no_connect` (wiring a `no_connect` pin is
an `error`, listed below). Connected `unspecified` pins instead receive one
"electrical type not set" warning per pin from a separate ERC rule.

### No-connect pins (`no_connect`)

| Pair | Severity | Reason |
| --- | --- | --- |
| `no_connect` with `passive`, `input`, `output`, `bidirectional`, `power_in`, `power_out`, `unspecified`, `tri_state`, `open_collector`, `open_emitter`, `no_connect`, `interface_input`, `interface_output`, `interface_bidirectional`, `interface_tri_state`, `interface_passive` | `error` | A pin declared `no_connect` in its symbol library is reserved or internally connected and must not be wired to any pin, sheet interface or other `no_connect` pin. |

## Per-net evaluation (`pin_conflict`)

The `pin_conflict` rule in `crates/engine/src/erc/pin_conflict.rs` runs as part
of `schematic.run_erc` using the default table:

- **Type counts, never pin pairs:** at most `66` symmetric `pin x pin` cells
  are evaluated per whole-project net and at most `70` interface-involving cells
  per sheet-local electrical group (`11` pin types and `5` interface kinds).
  Large nets (for example, hundreds of `passive` pins with one `output` pin)
  never enumerate pin pairs.
- **Whole-project pin pairs and sheet-side interfaces:** `pin x pin` cells are
  evaluated on whole-project electrical nets (deduplicating logical terminals
  drawn across multiple units of a part). Ordinary power symbols (such as `GND`
  or `+3V3`, whose symbol definition declares a power-behavior terminal) act as
  net labels rather than `power_in` component pins. Each component terminal
  uses the name and electrical type of its selected pin function, or its
  primary function if no alternate is selected. `pin x interface` and
  `interface x interface` cells use only connectivity on their own sheet
  (`from_sheet_pin` on parent sheets, `from_hierarchical_label` on child
  sheets). A remote-only join does not combine separate local groups.
- **Bounded findings with exact totals:** each non-`ok` cell in the corresponding
  group produces one finding naming the table cell, severity, exact per-kind
  counts and a deterministic bounded sample of participating pins/interfaces
  with navigable appearances. If the complete ERC reply would exceed the live
  16 MiB frame limit, the shared report keeps the first appearance of each
  sampled conflict pin and, if still necessary, omits trailing detail rows
  starting with the last rule. Affected rules and their results set `truncated`
  to `true`. Counts stay exact, and `schematic.erc_report` returns the same
  details as `schematic.run_erc` while the revision is current.

## What a pairwise table does not check

A pairwise conflict table evaluates only whether two connection kinds may share
one net. It cannot express per-pin or net-level invariants, which belong to
separate ERC rules:

- **Unset pin electrical types:** `unspecified` has no pairwise warnings;
  reporting one "electrical type not set" warning per connected `unspecified`
  pin is a separate per-pin rule.
- **Undriven nets:** multiple `input` pins on a net are `ok` pairwise; whether
  the net has at least one driving source is a net-level rule.
- **Pull-up / pull-down presence:** `open_collector:open_collector` and
  `open_emitter:open_emitter` are `ok` pairwise for wired-AND/wired-OR buses;
  checking for a pull resistor is the net-level `missing_pull` rule, described
  in the [ERC command reference](../automation/board-commands.md).
- **Unpowered supply rails:** `power_in:power_in` is `ok` pairwise; checking
  that a `power_in` net is supplied by a `power_out` pin or an explicit external
  supply declaration is a net-level rule.
- **Intentional unused pins:** user-placed no-connect markers on unused pins and
  dangling wires are checked by the existing
  [no-connect markers check](no-connect-markers.md).
