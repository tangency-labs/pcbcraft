# DC voltage drop

`pcb.analyze_voltage_drop` accumulates the DC drop from one source pad to load
pads over one addressed net's routed copper. It answers the second-order power
question — how much voltage does the routing eat before the current arrives? —
and is designed for agents and reviewers iterating on routed power alongside
the [track current capacity](track-capacity.md) check.

The analysis is request-local like the capacity check: the load currents, the
temperature rise that scales copper resistivity and the optional drop limit are
the caller's hypothesis for that run, carried with `request` provenance, and
never presented as authored intent.

Enter **Source (V)** in Layout or pass `"source_voltage": {"value":"5","unit":"V"}`
for a signed DC supply. Leave it blank to use the addressed net's authored DC
working voltage, relative to its authored reference. If the declaration needs
review (for example, the net split or its reference was removed), the trial
reports drops only unless you enter a supply. A peak AC value or a class
requirement is not a DC supply. The report's `source_voltage.provenance` is
`request` for an override or `net_intent` for the fallback. With neither, the
report omits both `source_voltage` and the pin voltages.

Each calculated load shows **Pin** beside its drop, including on parallel-via
paths. Each `sink_voltage_v` endpoint is the supply minus the corresponding
`drop_v` endpoint: a 5 V source and 0.12 V drop give 4.88 V at that pin.
The optimistic drop gives the higher pin voltage. Layout lists voltages low to
high; on loops these are scenario results, not guaranteed limits.

## Check a routed net in PCB Layout

Select one editable straight track and open **Analyze → Checks → Voltage Drop**.
A new trial takes the board and net from the selection. Reopening a trial keeps
its net. The trial has its own panel: it opens on the right beside Properties, and its
Position menu docks it left or right or floats it at a size you choose. It keeps that
place when you close and reopen it. To try a different net, select one of its tracks and click **Change
trial from selection**. Check the net shown on the card before choosing the
source and load pads and entering the operating currents. A pad on the net is
a candidate, not proof that it sources or draws current. Board copper thickness
is read from setup, not entered again.

Use existing design or manufacturer information for the operating conditions.
A component rating is not a load current, and a total supply current does not
specify how it divides among branches. A trial temperature rise is an explicit
resistivity assumption, not a thermal prediction. The voltage budget is
optional; without one the check does not make a pass/fail judgment.

Some model refusals or missing facts can stop the trial before it checks
reachability. For example, if a track’s copper thickness is unspecified and
there are no model refusals, the trial returns **Unknown** without listing
islands. Resolve the reported issues and run the trial again.

If the reachability check finds a load that cannot reach the source, the trial
is **Unsupported**. The card lists every island, starting with the one marked
**(source)** and including islands with no requested load. Match the legend
colors to visible tracks, via rings and pin rings on Layout. Hover over an
island to see its pins. Closing the card or changing the board removes the
highlight; run again after an edit.

When the trial refuses to solve because a load is unreachable,
`voltage_drop.islands` contains one entry per connected component: `source`
(true only for the first entry, which contains the source pad), `pins`
(footprint:pad names), `objects` (unique track, arc, via and
zone UUIDs), and `fills` (zone UUID, layer UUID and zero-based retained island
index triples). A zone can contribute separate pieces to different components.
Other outcomes return an empty array.

Start with the per-load results and the **Via current** table. On a tree, a drop
interval that crosses the budget is inconclusive. On a network with loops, the
card shows two uniform plating scenarios without a budget verdict. When the net changes layers through vias, the **Via current** table lists each via's solved current, share of parallel layer-change vias, IPC-2221 barrel capacity range, utilization, and status (a limit verdict for trees or observed overloads for loops), and lets you sort by utilization or by current. If more than 1,000 vias qualify,
**Sort listed vias** sorts only the 1,000 highest-utilization rows. The via
carrying the most current may be omitted. Choose a
listed straight track to center and select it, edit **Properties → Width**, then
run the same conditions again. Track contributions describe the listed solver
edges, not the improvement a particular load is guaranteed to see. Run DRC
separately for geometric constraints. The layout workflow refuses target nets
with authored zones, placed net ties, or unsupported pad copper. This includes
pad copper that failed to compile and analytic pad outlines whose track
junctions the resistive model cannot locate. The workflow also refuses a board
when the shared post-machining checks find an unsupported recess, such as one
that can disconnect a pad from its plated barrel. It also refuses a target net
whose modeled copper touches a projected non-plated drill, slot, or recess on
any of its copper layers: the solver assumes intact copper and cannot estimate
partial material removal. This check is not a substitute for DRC or fabrication
review. The explicit query below retains its existing behavior and limitations.

## Method

Copper resistance follows `R = ρ(T) · L / (w · t)` per segment, with
`ρ(T) = ρ20 · (1 + α · ΔT)` scaled by the requested rise, `ρ20 = 1.724e-8 Ω·m`
and `α = 0.00393/K` for standard annealed copper (NBS Circular 31, reproduced
in the [smps.us PCB calculator page](https://www.smps.us/pcb-calculator.html)
and the [a2z.tools via calculator](https://a2z.tools/pcb-via-current-calculator)).
Straight tracks contribute their exact segment lengths; arc tracks contribute
their true swept length.

Via barrels use the board's finished hole diameter `d` (`via.drill_nm`, matching
the plated drill file, via protection schedule and capability checks). Plating
of wall thickness `t` extends outward from radius `d/2` to `d/2 + t`, giving
annular copper cross-sectional area `A = π · t · (d + t)` (mean diameter
`d + t`, as in [Infineon AN52209 equation 17](https://www.infineon.com/assets/row/public/documents/30/42/infineon-an52209-cy8cled0xx0x-powerpsoc-hardware-design-guidelines-applicationnotes-en.pdf#page=44))
and resistance `R = ρ · h / (π · t · (d + t))`. The hole wall plating `t` spans
the published fabrication range of 20–35 µm, so every barrel has resistance
bounds. The solver runs once with all barrels at 20 µm and once with all at
35 µm. On a tree, branch currents are fixed, so these runs bound each load's
drop. In a loop, mixed plating can redistribute current and move a load's drop
outside both results. Check `voltage_drop.version` before reading a `calculated`
result: version 1 retains the tree bounds contract. Solved loops alone use
version 2, which sets `uniform_plating_scenarios_only` to `true`: load
`drop_v.optimistic` and `drop_v.pessimistic` are the lower and higher scenario
results, not bounds. There is no `voltage_drop` finding or budget verdict in
this case.

Each via barrel's solved current in each run is also checked
against the IPC-2221 external-layer ampacity relationship
`I = 0.048 · ΔT^0.44 · A_mil^0.725` over the same finished-hole annular copper
cross-section `A = π · t · (d + t)` at that run's plating thickness. A
`via_current` finding identifies an overload observed in either run. On trees,
zero, one or two runs above capacity mean `within`, `straddles` or `exceeded`,
respectively. On loops the corresponding statuses are `no_observed_overload`,
`over_one_scenario` and `over_both_scenarios`. These describe only the two
uniform runs. Current, share and utilization are scenario values, not bounds.
Mixed plating can overload a via even when neither run produces a finding for it.

For a via with
intermediate contacts, each run uses its own highest-current segment and that
segment's share of its transition. For shares, consecutive segments count as
one transition if the intervening copper connects only those two ends and has
no source or positive-current load. A 0 A probe on an unloaded stub still
reports voltage drop without splitting the transition.
`from_layer`, `to_layer` and `parallel_vias`
describe the thin-wall peak. If the thick-wall peak moves, `optimistic_transition`
gives its corresponding layers and count, and the table labels the shares separately.
On individual edges, `optimistic` (thick) and `pessimistic` (thin) identify runs,
not magnitude order: a branch can carry more current and drop more voltage with
thicker plating. The card sums segment drops by run before ordering object totals.
Because `d` is the finished hole diameter after plating, plating sits outside
the bore and never plugs a positive finished hole — small holes down to the
board's 50 µm minimum are modeled across the full 20–35 µm range, while only a
non-positive finished hole diameter or layer span reports an unsupported barrel.
The plating range follows published fabrication norms such as the
[poe-pcba plating overview](https://www.poe-pcba.com/blogs-detail/pcb-knowledge-blog/pcb-via-plating-thickness)
and the [JLCPCB capability page](https://jlcpcb.com/blog/pcb-plating-thickness).

Branch currents are resolved, unlike the capacity check: tree-shaped nets accumulate
load currents directly back through the shared trunk, and nets with parallel via
arrays (multiple vias sharing a layer transition, stitched by zones, pads, or
track trees) are solved by exact resistive nodal analysis under both plating
scenarios, reporting each via's current share of its parallel transition in the
`vias` table sorted worst-utilization-first. The model's boundaries are explicit,
never silent:

- **Copper loops without via barrels** are `unsupported`. These include
  parallel routes on one layer and tracks on different layers joined by
  through-hole pads. Overlapping fan-outs, collinear tracks that overlap over a
  length and arcs overlapping along one circle can also create parallel paths.
  Parallel layer-change vias are solved when removing the via barrels leaves
  no copper loops in the source's connected component.
- **Zone copper** joins as an ideal equipotential node through the fill's
  contact lists; fill the zones before analyzing — authored zones without a
  current fill are named as a reason rather than reported as unreachable pads.
  A track crossing a zone without an endpoint inside it is `unsupported`,
  because the zone parallels only part of the track.
- **Mid-span contacts** split the resistance exactly where the track centerlines
  meet, whether a tap landing on or a straight crossing another's centerline: an
  arc involved in the junction splits at that angle into its true swept
  sub-lengths. Width-only overlaps on straight tracks are approximated with a
  shift bounded by the overlap length; width-only overlaps on arcs are
  `unsupported` as ambiguous.
- **Track ends inside a pad or via** join the land at the track's own end,
  wherever inside the land it lies; the land's copper is ideal and shorts track
  pieces drawn wholly inside it. An end just outside the land counts as inside
  when the track's copper around it reaches the land. The same copper connectivity, without
  resistances, backs [route length](route-length.md), which counts those
  pieces as drawn track length.
- **Pad and pin barrels are not modeled**; vias are.
- **Recesses are not removed from routed copper in the model.** It can return a
  drop for an intact modeled track even where machining would cut the actual
  track. It does not estimate the resistance of partially removed copper.
- A layer whose finished copper thickness or stackup distance is unspecified
  leaves the net's drops `unknown` with that reason, never a guessed value.
- A net with more than 4096 copper objects refuses. This bounds the pairwise
  contact walk on the target net, not the cost of preparing the whole board.

## Commands

In a live editor, start with `inspect_editor` and read the addressed Layout
view's `board.target.board`, `board.selected_straight_track`, and
`history_root_revision`. `pcb.voltage_drop_context` accepts the explicit board
UUID and `track` UUID and returns the current revision, the scoped `net.target`,
and pads with exact addresses and readable designators. It is a read-only
lookup, also available headless, and does not choose a source, load, or current.
Pass those addresses unchanged to `pcb.analyze_voltage_drop`. Gather any
operating inputs from the design and available references before asking for
missing information.

To locate a listed straight `object` in Layout, call `view.locate_track` with
the view ID, `board`, `track`, the report's `expected_revision`, and the pane's
`history_root_revision`. It selects and centers this track without changing
the project or certifying the report. Use the existing width command for an
explicit edit, then refresh the context if the board revision changed before
reusing the same analysis conditions. Do not reuse source/load bindings if the
network or pin mapping changed.

The analysis request takes an addressed board, one scoped net target — persistent or
derived — a source pad, one to sixty-four load pads with their currents, the
allowed temperature rise, and an optional `max_drop` limit in volts.

Send the `value` as a [canonical decimal string](../libraries/part-schema.md#canonical-quantities)
with its exact base `unit`: `A` for load current, `K` for temperature rise and
`V` for the drop limit. For example, send `"0.3"`, not `"0.300"` or the JSON
number `0.3`. To convert padded or SI-prefixed text, call `library.parse_quantity`
with `{"quantity":"voltage","value":"20 mV"}` (use `"current"` for `"300 mA"`).
Copy only the returned `value` and `unit` into the analysis request, not `type`.

```json
{
  "command": "pcb.analyze_voltage_drop",
  "inspect": false,
  "params": {
    "target": { "kind": "persistent", "project": "…", "scope": { "kind": "board", "id": "…" }, "net": "…" },
    "source": { "footprint": "footprint-5", "pad": "2" },
    "loads": [
      { "target": { "footprint": "footprint-7", "pad": "2" },
        "current": { "value": "0.5", "unit": "A" } }
    ],
    "temperature_rise": { "value": "10", "unit": "K" },
    "max_drop": { "value": "0.01", "unit": "V" }
  }
}
```

The reply is a versioned report: the resolved net, the request inputs with
their provenance, a method block naming formulas, constants, sources and the
assumption boundaries above, per-load drops for the two plating scenarios,
per-segment currents and voltage contributions for both runs — so the
biggest drop segment is directly readable — a `vias` table sorted by
utilization (then current) with each via's solved current, share of parallel
layer-change vias, barrel ampacity range, utilization and status, and findings
when a tree's **optimistic** drop bound exceeds `max_drop` (`voltage_drop`) or a via
exceeds its barrel current limit in a simulated run (`via_current`). Segment rows and findings share
one listing budget with totals and omitted counts, matching the capacity
report's truncation contract, and `vias` carries its own `via_total` and
`vias_omitted` counts. The command is read-only: it changes no revision, history
or saved bytes, and is available to agents through MCP with the same contract
as the editor.
