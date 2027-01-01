# Reading a board design check

A narrow track can pass the board minimum but fail its net class. To see why, read
`rule_id` and `rule_source` on the finding, then compare `measure.value` with
`measure.limit`. For example, `min_track_width_nm`, `class_rules` and
`{"value":250000,"limit":400000}` mean the track needs another 150,000 nm of
width, even if the board minimum is only 150,000 nm. No message parsing is needed.

Validate a `pcb.check_design` result (`revision` and `design_check`) against the
[version 1 schema](../schemas/drc-report-v1.schema.json) when `severities`, `kinds`
and `nets` were omitted. Its `counts` and `total` cover the whole board. Supplying
any list selects the [version 2 schema](../schemas/drc-report-v2.schema.json):
`filter` echoes the criteria, `counts` and `total` describe matches, and `overall`
reports the board-wide counts and pass status. Send `{"kinds":[]}` to get this
summary without restricting the results. For saved reports, use v2 when `filter`
is present and v1 otherwise. Use the corresponding `#/$defs/report` for the inner
report returned by a completed check job. Both `violations[]` and
`waived[].finding` use `#/$defs/finding`. The rule identifier describes a check,
not a finding key, object address or saved rule UUID. Display `message` as text;
`kind`, `at` (board nanometres), `items` and optional `nets` still refer to the
checked snapshot. A net index is local to that snapshot, not a persistent net ID.

## Which rule applied?

For a `rule_source` of `sources`, look up `design_check.sources[rule_id]`:
`builtin`, `board` (with its `rule` UUID), `request`, or `fabrication_profile`
(with its `profile` UUID, `revision`, and `entry`). The corresponding values
live in `rules`, `hole_spacing` or `solder_mask`. A request can have the same
value as the board. Use the source, not value equality, to distinguish those two.

- `class_rules`: the effective limit differs from the baseline. For each copper
  address in `items` present in `class_rules.objects`, use its index into
  `class_rules.policies` and inspect `resolution.contributions[rule_id]` for
  class IDs and revisions. Pair spacing can also come from a class-to-class
  minimum or bridge member classes; those are not necessarily unary contributions.
  The actual compared limit is always `measure.limit`, not a reconstructed maximum.
- `pad`: the local pad clearance supplies the copper gap requirement. Where
  limits tie, a matching baseline from `sources` takes precedence in attribution,
  then a matching pad, then class policy. Tied policies remain in the report.
- `zone_region`: a stricter request or fabrication profile tested filled copper by exact
  region operations.
  Read the minimum at `rules[rule_id]` and its source at `sources[rule_id]`.
  There is no measured gap, no `measure` and no waiver for that comparison.
- `silkscreen`: the board's legend-to-opening `pad_clearance_nm`.
- `parallel_runs`: `rule_index` is the zero-based index in this report's
  `parallel_runs`, including when an earlier rule could not resolve a class.
  `parallel_class_resolution` names that failure, not a measured length.
- `tie` or `project`: the capacitor's own `max_distance_nm` or the project's
  decoupling default, respectively.
- `matching_groups`: the [matching group](../formats/matching-groups.md#design-check-findings)
  named, with its UUID, in the message. `tolerance` is its length tolerance and
  `max_pair_skew_nm` its pair skew limit; `measure.value` is the member's absolute
  deviation or skew.
- `implicit`: a built-in predicate rather than an authored dimension. The table
  below and the schema give the symbolic IDs.

## Comparisons

Values and limits are integer nanometres except for `min_thermal_spokes`, where
both are counts on `measure.layer` (the copper layer UUID). The checker compares
geometry before rounding measured lengths to the nearest nanometre. A fractional
shortfall may **display as equality**. A signed gap can represent penetration.
Do not floor it or use the rounded pair to rerun the decision.

| Rule ID | Requirement |
| --- | --- |
| `clearance_nm`, `hole_to_hole_nm`, `hole_to_copper_nm`, `pad_clearance_nm`, `min_mask_sliver_nm` | Minimum gap or strip width; the checker's contact and overlap predicates still apply. |
| `edge_clearance_nm` | Minimum gap; `measure.crosses: true` also fails independently of the gap. Omitted means false. |
| `min_track_width_nm`, `min_annular_ring_nm` | Minimum width (including hatch lines) or radial copper. |
| `min_via_diameter_nm`, `min_via_drill_nm` | Lower bound: value must be at least the limit. |
| `max_via_diameter_nm`, `max_via_drill_nm`, `max_distance_nm`, `tolerance`, `max_pair_skew_nm` | Upper bound: value must be at most the limit. |
| `min_plated_drill_nm`, `min_plated_slot_width_nm`, `min_non_plated_drill_nm`, `min_non_plated_slot_width_nm` | Minimum hole diameter or slot width, not slot length. |
| `max_plated_drill_nm`, `max_plated_slot_width_nm`, `max_non_plated_drill_nm`, `max_non_plated_slot_width_nm` | Maximum hole diameter or slot width. Only plated holes and slots can use `class_rules`; non-plated limits use `sources`. |
| `length_nm` | Maximum parallel run length where spacing is below `measure.gap_limit` (nm). |
| `min_thermal_spokes` | Minimum number of connecting spokes on this layer. |

Other implicit checks have no numeric pair:

| Kinds | Rule IDs in the same order |
| --- | --- |
| `zone_net_unavailable`, `zone_disconnected`, `zone_fill_unavailable`, `zone_fabrication` | `zone_net_resolution`, `zone_pad_connectivity`, `zone_fill_completion`, `zone_fabrication` |
| `net_class_conflict`, `via_net_unresolved`, `unsupported_net_classes`, `unsupported_geometry` | `class_consistency`, `via_net_resolution`, `class_resolution`, `geometry_support` |
| `short`, `unconnected`, `unconnected_unavailable` | `island_net_consistency`, `net_connectivity`, `connectivity_availability` |
| `no_outline`, `ambiguous_outline`, `outside_board`, `courtyard_overlap` | `outline_presence`, `outline_nesting`, `board_containment`, `courtyard_separation` |
| `silkscreen_unavailable`, `solder_mask_bridge`, `mask_sliver_unavailable` | `silkscreen_availability`, `mask_net_separation`, `sliver_availability` |
| `decoupling_unavailable`, `rule_area`, `jumper_nets` | `decoupling_availability`, `rule_area_restriction`, `jumper_net_consistency` |
| `matching_group_unchecked`, `rule_below_profile` | `matching_group_measurement`, `fabrication_profile_minimum` |

`design_check.below_profile` lists [board minimums](board-rules.md) below a supplied
`fabrication_profile`, with the schema `field`, looser `rule_nm`, its `rule_source`, stricter
`profile_nm`, and the profile's `profile` UUID, `revision` and `entry`. Each comparison gives
one `rule_below_profile` finding (not waivable). It describes the rule, not which limit won
for an object. A request that tightens a saved minimum does not hide that comparison.

Pass an eligible finding back unchanged to [waive a finding](waivers.md). The
waiver input schema is not the output schema: incomplete checks are not eligible,
and the rule metadata is neither part of `measure` nor stored in a waiver.

## Paging through a report

`total` and `counts` exclude waived findings. Each page lists up to 1,000
violations and repeats waived findings separately. To continue, pass `next` as
`after` with the same rules, filter lists and `fingerprint`. Cursors have their own
format version independent of the report schema. An incompatible `after` returns
`invalid_params`; restart without the old cursor or fingerprint.

Compare each page's `revision` with the first page, and restart from page one
if `revision` changes, if `stale` is true, or after any session change
(including reconnecting to the same build or a different build). Within a
session, resetting authored board rules whose values equal the built-in
defaults advances `revision` and changes `sources` from `board` to `builtin`
without changing the findings, so `fingerprint` can match, `stale` can stay
`false`, and both pages can validate while a combined report attributes
findings to the wrong source. Across sessions, even on the same build, a newly
opened session can reuse the previous session's `revision` after saved rules
change between explicitly authored defaults and built-in defaults, leaving
`fingerprint` unchanged, `stale` `false`, and schema validation passing while
`sources` differs. Likewise, reconnecting to an older build can return the same
`fingerprint` and `stale: false` while omitting `rule_id` and `rule_source`.
Validate each page, including the first, against the output schema you expect
before adding it to the report.
