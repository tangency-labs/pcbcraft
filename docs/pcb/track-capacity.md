# Track current capacity

`pcb.analyze_track_capacity` checks every routed track of one addressed net
against a requested current and an allowed temperature rise. It answers the
first-order power question — is this width enough for this current? — without
waiting for a fabrication round, and is designed for agents and reviewers
iterating on routed power.

The analysis is request-local: the current and temperature rise are the
caller's hypothesis for that run, carried with `request` provenance like the
[request-local diagnostic baselines](../formats/net-class-consumers.md), and
never presented as authored intent. Authored declarations from
[#305](https://github.com/tangency-labs/pcbcraft/issues/305) drive the
separate [current-neck report](#current-necks), which scans every net with
authored current intent instead of one requested current.

## Method

Omit `method` or pass `{"name":"ipc2221_v1"}` to use the published IPC-2221 relationship
`I = k · ΔT^0.44 · A^0.725`, where `A` is the cross-section in square mils and
`k` is `0.048` for outer copper layers and `0.024` for inner layers. The chart
behind this relationship is published as figure 6-4 of IPC-2221B and reproduced
in independent public derivations, for example the
[smps.us PCB calculator page](https://www.smps.us/pcb-calculator.html) and the
[projectslearner.com worked example](https://projectslearner.com/pcb-design/trace-width-current-ipc2221).
IPC-2152 later superseded these charts for conservative sizing; this method
does not claim IPC-2152 equivalence, and the reply names the method so callers
can see that.

Straight and arc track segments are both evaluated, because capacity depends
only on the cross-section: the segment's width and its layer's finished copper
thickness, with the specified thickness basis honored (`minimum` is the
conservative value; `nominal` is used and named). Outer and inner
classification follows the stackup's physical order, matching layer groups.

Coverage limits are explicit, never silent:

- Vias, pads and zone copper are **not checked** and are listed as such in the
  reply's method block. A via is often the limiting element of a power path.
- A layer whose finished copper thickness is unspecified reports
  `unknown_thickness` for its segments, never a guessed value.
- Branch currents are not resolved: every segment is checked against the full
  requested current, which is conservative on branched nets and is named as an
  assumption in the method block.
- A request exactly equal to the calculated capacity is within it, matching the
  clearance convention that an exact match passes.

## Current necks

`pcb.analyze_current_necks` scans every active net whose authored intent gives
a maximum continuous current and an allowed temperature rise. It takes only an
optional `board`; there is no request-local current. For each such net it
derives the IPC-2221A minimum width on every copper layer, inverting the
[relationship above](#method), and reports routed copper narrower than that
width. Report version 2 also compares parallel via counts at individual layer
changes. It does not add an authored rule or change the project format.

The requirement follows the same single-owner rule as the
`min_track_width_nm` resolution in `rules.inspect`: the net's own intent wins
over its classes' intent, equal class targets agree, and different class
targets are reported as `conflicting_classes`, never tie-broken. The thickness
is the layer's finished copper, else its stated base foil, and each layer row
names which one was used. The authored `min_track_width_nm` design rule is not
mixed in, so each finding names one method.

The board's straight and arc tracks are walked once through the shared power
segment walker, and applicable current filled zone copper is checked by net and
layer. A zone's persistent net ID is sufficient even if a label-only net has
no projected pads or assigned vias. A pending board update still blocks the
comparison. A single snapshot of the completed fill determines both pad
connectivity and pour measurements, even if a new fill finishes during the scan:

- A segment of a scanned net narrower than its layer's requirement is a
  `current_neck` finding. It reports `actual_width_nm`, `required_width_nm`,
  the segment identifier, its layer and class, and its location (`start` and
  `end`, plus `center` for an arc). A segment exactly as wide as the
  requirement passes. A contact group containing tracks or arcs but no unique
  owner cannot be sized. Each known net in that group counts one `route_conflicts`
  entry for competing memberships or one `routes_unresolved` entry for an
  inactive via target. The totals sum these per-net counts, not distinct shorts.
  Other resolved routes are still checked.
- A pad on a copper island the net is routed on is compared on the layers
  that island is routed on. A land whose narrowest dimension is below the
  requirement is a `pad_entry` finding carrying `actual_width_nm` (also as
  `pad_min_dimension_nm`) and `required_width_nm`. This compares the land only;
  it does not model the track-to-pad junction. The dimension is the smaller
  of the unrotated width and height for rectangles, rounded rectangles, circles
  and ovals without added copper artwork. Complex lands and successfully
  projected pad artwork are not measured from their envelopes and count once
  in `pads_unchecked` rather than `pads_checked`, as do entered lands without a
  usable requirement. If pad artwork cannot be projected, the check refuses
  with that error instead of measuring the bare land. Center-only legacy markers
  also count as unchecked by logical net membership, without connecting copper.
- A filled pour island of a scanned net whose connecting throat (or whole
  island) is narrower than its layer's requirement is a `pour_neck` finding
  carrying the zone identifier, `actual_width_nm`, `required_width_nm`, layer
  and class, and estimated throat `location`. The check probes inward offsets
  at opposing boundary contacts in increasing order, up to `((required_nm - 2) / 2).max(0)`
  so an exact odd-width pour is never falsely flagged (a pour 1 nm below an odd
  requirement can pass). This catches a split even
  when one lobe disappears at a larger offset. Erosion estimates widths in 2 nm
  steps; changes between whole-nanometre probes can be missed. A split needs
  a disappearing bridge between survivors (or, for sharp point-pinch splits,
  the midpoint between the closest survivors or a boundary vertex where they
  touch), a collapse uses the last surviving
  core, and contacting same-net pads that extend outside the island are united
  with it before erosion so narrow thermal spokes and partial corner overlaps
  are checked across the combined copper (and count as unchecked when the
  measurement fails) without mistaking wide shallow edge
  overlaps for narrow necks, with all locations checked against the copper. If
  the outside part of a contacting pad, or the pour itself outside external
  pads, vanishes under erosion while other copper survives unsplit, the island
  counts toward `zones_unchecked` rather than
  returning `ok` or reporting a fabricated width. A wide pad with only a tiny
  overhang outside a wide pour still passes. A narrow finger that ends on a
  same-net pad it fully covers also erodes away without a split. When no neck
  is found, the center of each covered pad's envelope must therefore lie in
  pour copper about as wide as the requirement, and a covered pad that is not
  convex must itself touch such copper; otherwise the island counts toward
  `zones_unchecked`. A small pad tight in a corner of a wide pour can also
  count this way. For a concentric circular
  ring with no contacting external same-net pads, the check rounds the
  difference of the radii to the nearest nm and verifies a point on the
  centerline instead of eroding it. A parallel path can keep a local
  constriction from separating the island, and a narrow pour branch ending on
  a via or track, rather than a pad, without splitting can also be missed.
  Unavailable fill, unsupported geometry, exceeded measurement budgets (including more than 64 distinct
  contact radii per part), or a missing location witness count toward
  `zones_unchecked` rather than passing cleanly.

### Via counts at layer changes

`via_transitions` lists both `within` and `shortfall` estimates. A shortfall
also produces a `via_count` finding. `detail` identifies the net, intent source,
`from_layer` and `to_layer` in stack order, a representative via location,
`actual_vias`, `required_vias`, `required_current_a` and the combined thin- and
thick-wall `capacity_a` estimates. The report lists up to 500 transitions
separately from the findings and nets (`via_transitions_omitted` counts the
rest). Each group lists up to 64 via IDs in UUID order, with `items_omitted`.

The [voltage-drop](voltage-drop.md) contact graph groups barrels connecting
the same two non-barrel copper components across the same layers. Sharing
only one side is not enough. Uncontacted layers and vias touching fewer than
two layers do not create transitions. An intermediate contact that leads only
to a stub does not split a barrel; a pad or another barrel there can take
current and splits the transition. The model uses the current fill snapshot,
not zone outlines. Missing dielectric heights do not prevent counting.

For finished hole diameter *d* and wall thickness *t*, the annular area is
π·t·(d + t) (Infineon AN52209, equation 17). The existing via-barrel model
uses that area in square mils in the [open formula above](#method) with the
external coefficient and the authored rise. The assumed plating bounds are
reported as `method.via_barrel.plating_bounds_nm`, not measured board data.
The estimate assumes ideal sharing proportional to capacity, without thermal
coupling. For equal drills the count is the net current divided by one
thin-wall capacity, rounded up. For mixed drills take the largest first until
their summed thin-wall capacity meets the target (equality suffices). If short,
keep the installed set and add copies of its smallest drill (`additional_drill_nm`).
This estimates count, not placement feasibility or actual branch currents.

A graph refusal (including over 4096 copper objects on a net), unsupported
inputs or unrepresentable counts leave `vias_unchecked_reason` on the row.
Missing fill leaves via counts unchecked only if the net owns an authored
zone. Nets without zones can be sized without a fill snapshot.

The graph assumes intact copper, so a net with vias is also left
unchecked when any of its copper meets a non-plated drill, slot or recess on
that layer, crosses a closed board outline or cut-out, or lies off the board. This
includes edge-plated pads. An unsupported post-machined recess anywhere on the
board leaves every net with vias unchecked. `via_transitions_checked` and `via_shortfalls` count only sized
changes, including when another status takes priority.

Each listed net row has a `status`:

| Status | Meaning |
|---|---|
| `ok` | Every routed segment, applicable pad land, filled zone island and layer change was compared, and no neck or via shortfall was found within the limits above. |
| `necks` | At least one `current_neck`, `pad_entry`, `pour_neck` or `via_count` finding. |
| `vias_unchecked` | The layer-change count could not be fully assessed; see `vias_unchecked_reason`. |
| `unknown_thickness`, `out_of_range` | A routed segment or filled zone island sits on a layer without a usable requirement. |
| `zones_unchecked` | The net owns authored zones whose current fill is unavailable or could not be checked. |
| `routes_unchecked` | A routed group touches this net but has conflicting or unresolved ownership. |
| `pads_unchecked` | An entered land could not be compared, or a marker has no manufactured copper. |
| `unrouted` | The net has intent but no routed segments, filled zone islands or checked layer changes. |
| `conflicting_classes`, `incomplete_intent`, `needs_review` | The intent gives no single usable requirement: classes disagree, only the current or only the rise is authored, or the net was split since its intent was reviewed. Its copper is not compared. |
| `no_board_counterpart`, `pending_update` | The net has no board copper to compare, or a board update must be reviewed first; `reason` explains. |

Two nets with intent that resolve to the same board membership are both reported
as `needs_review` with a reason. This differs from a short between distinct
memberships, where only the ambiguous routes are skipped. Findings take
precedence over unchecked statuses; coverage counts remain visible in the row.
Nets without any current intent are counted in
`totals.nets_without_intent` and not listed. A net whose split left its identity
ambiguous or retired is not scanned, listed or counted; use
`electrical_intent.inspect` to review its intent.

The method block names the formula, constants and sources. It lists tracks,
arc tracks, pad entry, filled zones and vias as checked. It assumes each
segment, entered pad, filled zone island and layer change carries the net's
full authored current. A width, via count or current target does not
establish ampacity: the report is an estimate for review, not a thermal or
compliance certification. Findings
are listed first from half of the shared listing budget and net rows fill the
rest, with totals and omitted counts as in the capacity report.

```json
{
  "command": "pcb.analyze_current_necks",
  "params": {}
}
```

The command is read-only, returns the same result headless and live, keeps
its report when MCP suppresses ordinary project inspection, and refuses boards
with teardrops or invalid pad copper/net-tie geometry.

## Using your own IPC-2152 chart

To use a chart instead of the formula, add the following `method` object to
`params`. Read your JSON file on the client and place its parsed contents in
`chart_file`, not a path. These rows are invented to show the format; **do not
use them for design**. No chart is bundled. Selecting `ipc2152_v1` without a
file returns an error, never an IPC-2221 fallback.

```json
{
  "name": "ipc2152_v1",
  "chart_file": {
    "source": "fictional-example-only",
    "rise_k": "10",
    "rows": [
      {"layer_class":"outer", "thickness_nm":35000, "width_nm":190000, "capacity_a":"1"},
      {"layer_class":"outer", "thickness_nm":35000, "width_nm":210000, "capacity_a":"2.123"}
    ]
  }
}
```

Identify the chart and conditions in `source` (1–128 characters). Supply
1–4096 rows at one `rise_k` matching the request exactly. Use positive
canonical decimal strings for kelvin and amperes and positive integer
nanometres for dimensions. For each `inner` or `outer` class and finished
thickness, widths must be unique and capacity must not decrease with width.

The lookup matches class and thickness exactly. At a listed width it uses
that row; between widths it uses the narrower row. Missing curves and widths
outside the supplied range return `outside_chart` with null capacity, not a
pass. The report names the supplied source. The caller must choose data
appropriate to the board and cooling conditions. This comparison neither
verifies ampacity nor certifies compliance, and it does not change authored
targets or the IPC-2221A minimum-width rule.

Over live MCP, the complete request — including the envelope and token — must
fit the 64 KiB (65,536-byte) first control frame. A larger chart (up to the
4,096-row limit) is refused before reaching the editor with
`connection_failed`, reporting the request size and the 65,536-byte limit. For
larger charts, run headless analysis on a saved copy of the project instead of
splitting the chart, because splitting changes the lookup (rows outside a
subset become `outside_chart` or change bounding widths).

## Commands

The request takes an addressed board, one scoped net target — persistent or
derived, as the [net-class chooser](../formats/net-class-assignments.md)
accepts — a current in exact amperes and a temperature rise in exact kelvin.
Use the same [canonical quantity input](voltage-drop.md#commands) as for voltage
drop; `library.parse_quantity` converts padded or SI-prefixed input before use.

```json
{
  "command": "pcb.analyze_track_capacity",
  "params": {
    "target": {"kind": "persistent", "project": "…", "scope": {"kind": "board", "id": "…"}, "net": "…"},
    "current": {"value": "2", "unit": "A"},
    "temperature_rise": {"value": "10", "unit": "K"}
  }
}
```

The reply is versioned and carries the source revision, the net's display
name, the requested current and rise with explicit `request` provenance, the
method block with its named sources, one row per routed segment — identifier,
layer, layer class, width, thickness with basis, typed capacity and status —
and command-local findings naming segments whose capacity the requested
current exceeds. Segment and finding rows share one bounded listing budget:
totals and omitted counts are reported, so a very large net stays reviewable
within the reply limit.

The net resolves through current whole-net counterparts when its terminals are
placed, or through its explicit via assignment when its board presence is a
via ([via net assignments](via-net-assignments.md)). A net with a pending board
update is refused until the update is reviewed, and a net with no board
presence is refused rather than approximated.

The command is read-only: it changes no document, revision, dirty state or
history, returns the same result headless and live when the request fits live
MCP's 64 KiB first frame (use headless analysis on a saved copy for larger
charts), and keeps its report when
MCP suppresses ordinary project inspection. Boards with stored circular arcs
are analyzed like any other board; boards with teardrops are refused, because
the copper presentation does not resolve them. A graphical results view is not
part of this slice.
