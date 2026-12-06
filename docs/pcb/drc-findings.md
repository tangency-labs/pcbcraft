# Board DRC finding metadata

`pcb.check_design` and the incremental checker return the same read-only report.
Each listed violation includes its `kind`, `message`, `at`, `items` and, for
shorts (and unconnected findings with a known net), `nets`. The `schema: "finding/1"`, `rule_id`, `rule_source`, `measured`
and `required` fields describe the current board checks without parsing message
text. The output-only [JSON Schema](../schemas/drc-finding-v1.schema.json) describes
this metadata subset. It is not a project file format or the complete future
cross-domain finding record. Command parameters and saved documents are unchanged.

## Identifiers and sources

For dimensional checks, `rule_id` is the existing resolver property name, not a
new rule UUID. `rule_source.baseline` is the matching entry in the containing
report's `sources`: `{"kind":"builtin"}`, `{"kind":"request"}`, or
`{"kind":"board","rule":"<existing board-rule UUID>"}`.
`rule_source.class_policies`, when present, contains sorted unique indices into
that report's `class_rules.policies`, selected through the involved copper
objects. These are all applicable policies, not just the winning contribution.
Their resolutions contain class UUIDs/revisions, bound values, contributions and
original assignment bindings. The reported required value is the effective limit,
which can differ from the baseline because of those policies. Pair clearance uses
the larger object's minimum. See [class consumers](../formats/net-class-consumers.md).

Implicit checks use the symbolic constraint names below; no persisted rule record
exists for them. Their source has no `baseline`. Applicable class-policy indices
can still explain the objects or a hard contradiction. An empty source object
means no class-policy reference is available; for `net_class_capture`, capture
failed and the message explains why. That diagnostic is an incomplete check, not
a successful fallback to board defaults.

| Kind | `rule_id` | Numeric operands |
| --- | --- | --- |
| `clearance` | `clearance_nm` | Signed contour gap; effective minimum (zone fill: minimum only) |
| `track_width` | `min_track_width_nm` | Authored straight or circular track width; effective minimum |
| `via_diameter` | `min_via_diameter_nm` or `max_via_diameter_nm` | Authored diameter; violated bound |
| `via_drill` | `min_via_drill_nm` or `max_via_drill_nm` | Authored drill; violated bound |
| `annular_ring` | `min_annular_ring_nm` | Existing integer via ring calculation, or floored plated-slot/pad ring; effective minimum |
| `edge_clearance` | `edge_clearance_nm` | Signed contour-to-edge gap; effective minimum (zone fill: minimum only) |
| `silkscreen_clearance` | `silkscreen_pad_clearance` | Signed ink-to-mask-opening gap; board silkscreen pad clearance minimum |
| `short` | `intended_net_isolation` | Absent |
| `unconnected` | `routed_connection` | Absent |
| `no_outline` | `closed_outline` | Absent |
| `outside_board` | `copper_inside_outline` | Absent |
| `ambiguous_outline` | `outline_nesting` | Absent |
| `courtyard_overlap` | `courtyard_separation` | Absent |
| `rule_area` | `rule_area_restriction` | Absent |
| `net_class_conflict` | `net_class_consistency` | Absent |
| `via_net_unresolved` | `via_net_resolution` | Absent |
| `unsupported_net_classes` | `net_class_capture` | Absent |
| `unsupported_geometry` | `linear_copper_support` | Absent |
| `zone_net_unavailable` | `zone_net_resolution` | Absent |
| `zone_disconnected` | `zone_pad_connectivity` | Absent |
| `zone_fill_unavailable` | `zone_fill_completion` | Absent |
| `zone_fabrication` | `zone_fabrication_export` | Absent |
| `silkscreen_unavailable` | `silkscreen_clearance_support` | Absent |

Zone fill reports clearance and board-edge problems from exact region tests that
run only when a request asks for more than the fill already guaranteed. These
findings list the zone UUID first and carry `bound_basis: "zone_region"` and
`required` (the request bound, with its `request` baseline) but no `measured`:
the test establishes that the filled copper enters the required band, not by
how much. Ordinary clearance and edge-clearance findings always carry both
quantities, even with a request baseline, and omit `bound_basis`. `zone_disconnected` lists the
zone and the pads detached when an island below the zone's minimum area is
removed; the area is not a nanometre quantity and is not reported. Plated-slot
and layer-specific plated-pad annular rings use the floor of the ring computed
from the resolved land contour.

The low-level board check emits `unsupported_geometry` as its only finding on a
board with teardrops or invalid circular copper, and the incremental job emits
the same finding if an arc track fails geometry construction. It lists the arc
and teardrop UUIDs and has no rule source. The command and incremental job still
refuse teardrop boards before starting a check.

Short findings include the existing `nets` memberships (at least two nets),
including an empty `terminals` array for a membership supplied only by explicit
via intent. Unconnected findings include the single intended net in `nets` when
resolved. Copper items still identify the involved vias. A `via_net_unresolved`
finding reports retired, missing, foreign or ambiguous assignment intent through
its existing message; it has no numeric operands. See [explicit via nets](via-net-assignments.md).

## Quantities

Numeric findings carry `measured: {"value": <signed integer>, "unit":"nm"}`
and `required: {"value": <signed integer>, "unit":"nm",
"comparator":"min"|"max"}`, except zone-fill `clearance` and `edge_clearance`
findings, which carry only `required` (see above). Neither field is present for
nonnumeric findings;
unknown values are not zero. Lower and upper via failures name the particular
violated bound. If contradictory bounds both fail, the existing single diagnostic
selects the lower bound first; `net_class_conflict` separately exposes the policy
contradiction. Equality at a dimensional threshold passes. Command overrides
are validated as nonnegative. The low-level `BoardView::check_design` also
accepts raw rule values; a finding reports the actual bound even when negative.

Track widths (for both straight and circular tracks), diameters and drills are
the exact authored integers. Via annular ring retains the checker's existing
`(diameter - drill) / 2` integer division: an odd difference loses its half
nanometre. Contour distances and plated-slot/pad rings use the existing floating
geometry predicates. Their reported integer is the floor of the signed gap, a
lower nanometre bound rather than a claim of exact integer geometry. Flooring a
positive fractional gap cannot hide a sub-nanometre shortfall. Negative gaps retain
penetration; they are not clamped like some display messages. The predicates and
messages themselves are unchanged.

Board-edge penetration remains an edge-clearance finding even at a zero rule.
For a contour containing an outline segment, the existing geometry can report a
zero gap while the penetration predicate is true. Numeric fields alone therefore
do not replace the finding kind and its diagnostic message.

The schema bounds signed quantities and points to i64, and snapshot indices and
component handles to u64. JSON Schema integers are mathematical integers: `1.0`,
`1e0` and `-0` validate as integral numbers. This is a serialized output contract,
not an integer input parser; no new deserializer or command input accepts these
fields. Unknown fields are refused by this schema version.

## Lifetime and extension boundary

The enclosing command response supplies the checked revision. The report's object
addresses, accepted net indices and policy indices belong to that captured result;
they are not new persistent identities or keys. Existing board-rule/class UUIDs
and class revisions retain their native meaning. Authored changes still use the
ordinary revision-checked shared commands, and invalidate captured check authority.
The incremental checker budgets class-policy lookups per item and emission per
unique policy, including when a single finding lists a whole copper island.
Cancellation discards incomplete work; the checker publishes only a complete
report. A report does not authorize an edit, save findings or add an undo step.

This subset adds no severity registry, stable finding key, fingerprint, object-role
record, layer list, bounding shape, paging, suggested edit or waiver. The existing
1,000-listed-finding limit and exact counts remain. Schematic/ERC and other check
domains do not yet emit this metadata. Those extensions can version the output
schema without changing saved project files; consumers should use the published
schema version rather than treating a display string as a durable identity.

Live MCP and headless MCP consume the same engine report. The typed quantities and
native source references leave an output boundary for plugins, live
Solidcraft/Fieldcraft exchange and external parametric updates, including outline
changes through the existing shared commands. No simulation protocol, plugin
runtime, external update transport or cross-application exchange is implemented
or tested here.
