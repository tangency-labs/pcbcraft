# Power rail current budget and consumer input-voltage range

Two read-only electrical rules build on the [power tree](power-tree.md) to check
each unambiguous supply rail's current budget and each consumer's input-voltage
range. Both rules compare entered values without simulating the circuit, and
neither edits the project or adds an undo step.

## Authoring typed part fields

Both rules use PCBcraft's existing typed part-category fields (no new persisted
file format version is required):

| Field ID | Quantity / unit | Applies to | Meaning |
| --- | --- | --- | --- |
| `pcbcraft:rated-output-current` | Current (`A`), `> 0` | Regulator / source (`power_out`) | Rated output current of the single rail driver |
| `pcbcraft:load-current` | Current (`A`), `>= 0` | Consumer (`power_in`, including downstream converters) | Stated load current drawn from its input rail |
| `pcbcraft:uvlo` | Voltage (`V`) | Consumer (`power_in`, optional) | Input undervoltage lockout threshold |

### Provenance and fallback

- When a **manufacturer part (MPN)** is selected on an instance, the rule reads
  the field from that MPN's `specifications`.
- When **no MPN is selected**, the rule falls back to the generic part's
  `fixed_parameters`.
- Instance requirements and unverified net
  [electrical-intent](../formats/electrical-intent.md) `current_a` targets are
  never used as ERC drivers.
- Per-input `supply_min` and `supply_max` bounds come from the pinned library
  part's `terminal_ratings`.

### Ground returns

Give the ground net a [working voltage](../formats/electrical-intent.md) of 0 V DC to Earth.
A ground pin on that net then does not count as a second supply rail, so a part with one
supply pin and one ground pin has its load current and UVLO checked on its supply rail.
Without that declaration the net is not assumed to be ground, whatever its name, and such
parts are listed as not checked. A 0 V net with a populated source or a populated input rated
with `supply_min` or `supply_max` still counts as a rail. Ratings on parts marked **Do Not
Populate** do not change which nets count as ground returns.

## Rail current budget (`power_budget`)

For each rail in the power tree:

- Each populated consumer (loads and downstream converter inputs) is counted
  **once per unambiguous rail**, regardless of how many `power_in` pins it
  connects to that rail.
- Parts marked **Do Not Populate (DNP)** are excluded from the sum and recorded
  in `dnp_excluded`.
- **Exact decimal comparison**:
  - `load_sum <= margin%` of `rated_output`: passes (`total_within_budget`).
  - `margin% < load_sum <= 100%`: **warning** (default `margin` is `80%`,
    configurable via `power_budget_margin_percent` in `schematic.run_erc`,
    `1..=100`, or **Power budget warning margin** in the ERC dialog).
  - `load_sum > 100%`: **error** (e.g. `0.3 A + 0.3 A` on a `0.5 A` LDO reports
    `120%` error listing both contributors).
- **Explicit `not_checked` reporting**: missing `pcbcraft:rated-output-current`
  or `pcbcraft:load-current`, invalid values, missing source, multiple sources
  on one rail, multi-rail sources, or multi-rail consumers whose draw cannot be
  allocated per rail are reported in `not_checked` and never treated as `0 A`
  or silently passed.

## Consumer input-voltage range (`supply_range`)

For each populated consumer `power_in` terminal connected to a rail:

- Requires a current DC working voltage referenced to Earth or to a net with
  no stated voltage or a current `0 V` DC declaration to Earth. Conflicting
  declarations on the reference net are not the same as no declaration: the
  input is `not_checked` with reason `conflicting_reference_voltage`. Missing,
  stale (`needs_review`), AC, conflicting or unreferenced rail voltages are
  also reported in `not_checked`.
- Compares the rail voltage against inclusive per-terminal `supply_min` and
  `supply_max` bounds and optional `pcbcraft:uvlo`:
  - `rail_voltage > supply_max` → `supply_above_max` **error** naming both values.
  - `rail_voltage < supply_min` → `supply_below_min` **error** naming both values.
  - `rail_voltage < pcbcraft:uvlo` → `supply_below_uvlo` **error** naming both values.
  - Boundary equality (`rail_voltage == supply_min`, `supply_max`, or `uvlo`) passes.
- Multi-rail consumers with a part-level `pcbcraft:uvlo` cannot assign UVLO to a
  single rail and are reported as `ambiguous_multi_rail_uvlo` in `not_checked`
  while still checking any per-terminal `supply_min`/`supply_max`.

## GUI, MCP, and waivers

- Both rules run as part of **Analyze → ERC** (`schematic.run_erc`) and return
  identical reports through `schematic.erc_report` over MCP.
- Findings include navigable sheet/symbol/pin appearances and support
  [ERC waivers](erc-waivers.md). Changing a load current, the rated current, a rail
  voltage or a limit makes the finding count again. The margin is not part of the
  circuit: a waived budget finding stays waived at every margin that reports it, and
  a run at a margin that does not report it leaves the waiver out of the report.
- The ERC dialog keeps the margin of the report it shows when you run the check again,
  change **Strict**, waive a finding, remove a waiver or edit the voltage rating rules.
  **Analyze → ERC** starts again at 80%.
- [`pcbcraft-cli check`](../automation/command-line-checks.md) uses the 80% margin. Its
  summary prints the findings of both rules and notes how many items were not checked.
- Protection and back-feed analysis are separate follow-up work.
