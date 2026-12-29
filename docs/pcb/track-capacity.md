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
[#305](https://github.com/tangency-labs/pcbcraft/issues/305) will join as a
later input mode.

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
