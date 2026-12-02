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
> Project-file storage and editing commands, unspecified-pin library warnings
> and the GUI grid editor remain follow-up work under
> [#47](https://github.com/tangency-labs/pcbcraft/issues/47).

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
| **PAS** | . | . | . | . | . | . | . | . | . | . | . | . | . | . | . | . |
| **IN** | . | . | . | . | . | . | W | . | . | . | E | . | . | . | . | . |
| **OUT** | . | . | E | W | W | E | W | W | E | E | E | . | E | W | W | . |
| **IO** | . | . | W | . | W | E | W | . | . | . | E | . | W | . | . | . |
| **PIN** | . | . | W | W | . | . | W | W | W | W | E | . | W | W | W | . |
| **POU** | . | . | E | E | . | E | W | E | E | E | E | . | E | E | E | . |
| **UNS** | . | W | W | W | W | W | W | W | W | W | E | W | W | W | W | . |
| **HIZ** | . | . | W | . | W | E | W | . | W | W | E | . | W | . | . | . |
| **OC** | . | . | E | . | W | E | W | W | . | W | E | . | E | . | W | . |
| **OE** | . | . | E | . | W | E | W | W | W | . | E | . | E | . | W | . |
| **NC** | . | E | E | E | E | E | E | E | E | E | E | E | E | E | E | . |
| **iIN** | . | . | . | . | . | . | W | . | . | . | E | . | . | . | . | . |
| **iOU** | . | . | E | W | W | E | W | W | E | E | E | . | E | W | W | . |
| **iIO** | . | . | W | . | W | E | W | . | . | . | E | . | W | . | . | . |
| **iHZ** | . | . | W | . | W | E | W | . | W | W | E | . | W | . | . | . |
| **iPA** | . | . | . | . | . | . | . | . | . | . | . | . | . | . | . | . |

Counts across all 136 unordered cells: 72 `ok`, 34 `warning`, 30 `error`.

## Documented reasons for every non-ok cell

### Passive pins and passive interfaces

`passive` and `interface_passive` are `ok` against every other connection kind.
Passive terminals (resistors, capacitors, inductors, connectors, jumpers) do not
drive or constrain a net by themselves.

### Push-pull outputs and output interfaces (`output`, `interface_output`)

| Pair | Severity | Reason |
| --- | --- | --- |
| `output:output` | `error` | Two push-pull output pins driving the same net cause driver contention. |
| `output:interface_output` | `error` | Output pin connected to an output-direction sheet interface causes driver contention on the net. |
| `interface_output:interface_output` | `error` | Two output-direction sheet interfaces driving the same net cause driver contention. |
| `output:open_collector`, `open_collector:interface_output` | `error` | Push-pull output or output interface driving high contends with an open-collector pin pulling low. |
| `output:open_emitter`, `open_emitter:interface_output` | `error` | Push-pull output or output interface driving low contends with an open-emitter pin pulling high. |
| `output:power_out`, `power_out:interface_output` | `error` | Connecting a push-pull output or output interface to a power output shorts the driver to the supply rail. |
| `output:bidirectional`, `bidirectional:interface_output`, `output:interface_bidirectional`, `interface_output:interface_bidirectional` | `warning` | Risks contention if the bidirectional pin or child sheet drives the net while the push-pull output is active. |
| `output:tri_state`, `tri_state:interface_output`, `output:interface_tri_state`, `interface_output:interface_tri_state` | `warning` | Risks contention whenever the tri-state driver is enabled alongside the push-pull output. |
| `output:power_in`, `power_in:interface_output` | `warning` | Signal output driving a power input rail; verify this is an intentional low-power switched supply and not a shorted rail. |

### Power outputs and power inputs (`power_out`, `power_in`)

| Pair | Severity | Reason |
| --- | --- | --- |
| `power_out:power_out` | `error` | Two power outputs connected together short two supply drivers on the same net. |
| `bidirectional:power_out`, `power_out:interface_bidirectional` | `error` | Bidirectional pin or interface connected to a power output risks shorting the driver to the supply rail. |
| `power_out:tri_state`, `power_out:interface_tri_state` | `error` | Tri-state driver connected to a power output shorts the driver to the supply rail when enabled. |
| `power_out:open_collector` | `error` | Open-collector pin connected to a power output shorts the supply rail when the transistor turns on. |
| `power_out:open_emitter` | `error` | Open-emitter pin connected to a power output risks shorting the driver against the supply rail. |
| `bidirectional:power_in`, `power_in:interface_bidirectional` | `warning` | Bidirectional pin or interface on a power input rail; verify it is never configured to drive the rail. |
| `power_in:tri_state`, `power_in:interface_tri_state` | `warning` | Tri-state driver on a power input rail; verify this is not an unintended connection to a supply net. |
| `power_in:open_collector` | `warning` | Open-collector pin on a power input rail; verify this is an intentional load-switch connection. |
| `power_in:open_emitter` | `warning` | Open-emitter pin on a power input rail; verify this is an intentional high-side switch connection. |

### Tri-state, open-collector and open-emitter combinations

| Pair | Severity | Reason |
| --- | --- | --- |
| `tri_state:open_collector`, `open_collector:interface_tri_state` | `warning` | Risks contention if the tri-state driver drives high while the open-collector pulls low. |
| `tri_state:open_emitter`, `open_emitter:interface_tri_state` | `warning` | Risks contention if the tri-state driver drives low while the open-emitter pulls high. |
| `open_collector:open_emitter` | `warning` | Shorts the rail if the open-collector and open-emitter drivers turn on together. |

### Unspecified pins (`unspecified`)

| Pair | Severity | Reason |
| --- | --- | --- |
| `unspecified` with `input`, `output`, `bidirectional`, `power_in`, `power_out`, `unspecified`, `tri_state`, `open_collector`, `open_emitter`, `interface_input`, `interface_output`, `interface_bidirectional`, `interface_tri_state` | `warning` | Pin electrical type is unspecified in its library definition, so driver/load compatibility cannot be verified until the type is set. |

### No-connect pins (`no_connect`)

| Pair | Severity | Reason |
| --- | --- | --- |
| `no_connect` with `input`, `output`, `bidirectional`, `power_in`, `power_out`, `unspecified`, `tri_state`, `open_collector`, `open_emitter`, `no_connect`, `interface_input`, `interface_output`, `interface_bidirectional`, `interface_tri_state` | `error` | A pin declared `no_connect` in its symbol library is reserved or internally connected and must not be wired to active signals, supplies, interfaces or other `no_connect` pins. |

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
  drawn across multiple units of a part). Each terminal uses the name and
  electrical type of its selected pin function, or its primary function if no
  alternate is selected. `pin x interface` and
  `interface x interface` cells use only connectivity on their own sheet
  (`from_sheet_pin` on parent sheets, `from_hierarchical_label` on child
  sheets). A remote-only join does not combine separate local groups.
- **Bounded findings with exact totals:** each non-`ok` cell in the corresponding
  group produces one finding naming the table cell, severity, exact per-kind
  counts and a deterministic bounded sample of participating pins/interfaces
  with navigable appearances.

## What a pairwise table does not check

A pairwise conflict table evaluates only whether two connection kinds may share
one net. It cannot express net-level invariants, which belong to separate ERC
rules:

- **Undriven nets:** multiple `input` pins on a net are `ok` pairwise; whether
  the net has at least one driving source is a net-level rule.
- **Pull-up / pull-down presence:** `open_collector:open_collector` and
  `open_emitter:open_emitter` are `ok` pairwise for wired-AND/wired-OR buses;
  checking for a pull resistor is a net-level rule.
- **Unpowered supply rails:** `power_in:power_in` is `ok` pairwise; checking
  that a `power_in` net is supplied by a `power_out` pin or an explicit external
  supply declaration is a net-level rule.
- **Intentional unused pins:** user-placed no-connect markers on unused pins and
  dangling wires are checked by the existing
  [no-connect markers check](no-connect-markers.md).
