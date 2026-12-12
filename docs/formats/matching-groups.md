# Length-matching groups

A matching group records that a set of nets on one board should have matched
routed lengths: for example the six RGMII receive lines and their clock, with
the clock as the reference and ±1 mm allowed. This covers the first two slices of
[#306](https://github.com/tangency-labs/pcbcraft/issues/306): authoring,
storage and inspection, and a read-only
[evaluation against routed lengths](#evaluating-groups). DRC, the router and
tuning do not read groups. There is no editor panel; groups are authored through
the shared commands below, from headless or live MCP.

## The record

Each group belongs to one board and has:

- `id`: an independent UUID, kept through renames and member edits.
- `name`: display text, trimmed, nonempty, without control characters and at
  most 200 characters. It is not an identity, and two groups may share a name.
- `members`: 2 to 128 distinct members. A member is one of:
  - `{"kind":"net","net":"<persistent net UUID>"}`: a whole net, using the
    board's [persistent net registry](net-registry-storage.md) identity, the
    same one [differential pair records](net-registry-storage.md#differential-pair-records)
    use;
  - `{"kind":"path","from":<pad>,"to":<pad>}`: a signal path from one pad to
    another through two-terminal series parts such as termination resistors
    ([#909](https://github.com/tangency-labs/pcbcraft/issues/909)). Each pad is
    `{"footprint":"footprint-N","pad":"<number>"}`, the placed footprint ID and
    pad number that [`pcb.measure_signal_path`](../pcb/route-length.md#signal-paths-through-series-parts)
    takes. The footprint ID is the placement's identity, kept through moves and
    re-annotation; reference designators are not used. `from` and `to` must
    differ, and their order is kept, so a path and its reverse are different
    members.

  Members are never matched by net name or position. They are kept in
  canonical order: net members by UUID first, then path members by `from` and
  `to`.
- `reference`: optional. When present it must be one of the members.
- `tolerance`: one of
  - `{"kind":"absolute","length_nm":N}`: the longest and shortest members may
    differ by at most N nanometres;
  - `{"kind":"relative_to_reference","length_nm":N}`: every member may differ
    from the reference by at most N nanometres. The group must have a
    reference.

  N is a whole number from 1 nm to 1 m.

Every record, member and tolerance is a JSON object with named fields;
positional arrays, unknown fields and an explicit null `reference` in a saved
file are refused.

**A net may belong to several groups.** Each group is a separate requirement on
the lengths of its own members, so overlapping groups are not ambiguous: a data
line can be matched within its byte lane and, in another group, against a
strobe. Within one group a net appears at most once.

A member whose net later retires or becomes ambiguous keeps its exact UUID; the
group does not follow successors and is not changed automatically, as with
differential pairs. Inspection lists such members under `historical_members`.
An edit can keep them, but cannot add a net that is not current.

A path member is checked against the board only when an edit adds it: both
pads must be placed and on a net, and one chain of two-pad series parts must
join their nets, chosen as `pcb.measure_signal_path` chooses it without
`through`. Unrouted copper is allowed. A path whose footprint is later removed,
or whose chain later becomes ambiguous, stays in the group and is reported as
unmeasured.

## Commands

All four commands take an optional `board` UUID; omitting it uses the single
board, and a project without a board refuses them as `unavailable`. They go
through the shared engine command path, so GUI, headless MCP, live MCP and
future plugins get the same revision checks and Undo/Redo.

| Command | Parameters | Result |
| --- | --- | --- |
| `matching_groups.create` | `expected_revision`, `name`, `members`, optional `reference`, `tolerance`, optional `dry_run` | One Undo step. Reports the new group with its UUID. |
| `matching_groups.update` | as create, plus `group` | Replaces the whole record and keeps its UUID. An update equal to the stored group publishes nothing. |
| `matching_groups.remove` | `expected_revision`, `group`, optional `dry_run` | One Undo step. Reports the removed group. |
| `matching_groups.inspect` | optional `group` | Every group on the board as `matching_groups`, or one as `matching_group`. Read-only, allowed in read-only sessions. |

Edits return `revision`, `board`, `dry_run` and `matching_group`, also when the
request sets `inspect: false`. `dry_run: true` validates the same edit and
reports it without changing the project, its revision or Undo; a dry-run create
reports a provisional UUID that a later create does not reuse. Members may be
given in any order. An omitted or null `reference` means none.

```json
{"command": "matching_groups.create", "params": {
  "expected_revision": 41,
  "name": "RGMII RX",
  "members": [{"kind": "net", "net": "…RXD0…"}, {"kind": "net", "net": "…RX_CLK…"}],
  "reference": {"kind": "net", "net": "…RX_CLK…"},
  "tolerance": {"kind": "relative_to_reference", "length_nm": 1000000}
}}
```

Use `project.inspect` (`project.net_registry`) to find persistent net UUIDs,
and the footprint IDs and pad numbers of `boards[].footprints` for path members.
Project inspection also lists a board's groups under
`boards[].matching_groups`, only when the board has any.

### Refusals

A refused edit changes nothing. Validation refusals use the code
`invalid_params` and name the rule in `details.reason`:

| `details.reason` | Rule |
| --- | --- |
| `invalid_name` | The name is empty, padded, longer than 200 characters or has control characters. |
| `too_few_members` | Fewer than two members. |
| `too_many_members` | More than 128 members. |
| `duplicate_member` | The same member is listed twice. |
| `unknown_net` | A member is not a persistent net of the board's registry. |
| `inactive_net` | A member the edit adds is a retired or ambiguous net. |
| `same_pad` | A path member starts and ends at the same pad. |
| `unknown_pad` | A path member the edit adds names a pad that is not placed on the board. |
| `pad_without_net` | A path member the edit adds names a pad on no net. |
| `no_series_chain` | A path member the edit adds has no single chain of two-pad series parts between its pads: none, or a tie. The message carries the measurement's reasons. |
| `reference_not_member` | The reference is not one of the members. |
| `reference_required` | `relative_to_reference` without a reference. |
| `non_positive_tolerance` | `length_nm` is zero or negative. |
| `tolerance_too_large` | `length_nm` is above 1 m. |

A malformed parameter shape is `invalid_params` without a reason. An unknown
`group` or `board` is `not_found`, a 257th group on a board is `cap_exceeded`,
and a stale `expected_revision` is `stale_revision`. An edit whose saved board
document would exceed the 16 MiB native limit is `invalid_params`; a dry run
runs the same exact size check and reports the same refusal.

### Live editor

When the live editor receives create, update or remove (dry runs included)
from MCP or the Assistant, it prepares the edit on the same background worker
as copper edits. The exact board size check walks the whole board through the
Save writer's steps, so it runs on that worker and not in the editor frame.
Command search still runs these commands inline, as it does copper edits.

The job works on the snapshot captured when the request was admitted. If the
project changes before it finishes, the request is refused as `stale_revision`
with `details.current_revision` and nothing is published. An explicit zone
pour or fill removal while the edit is pending counts as a change too, as it
does for copper edits, even though the revision stays the same; retrying at
that revision succeeds. A request that expires or disconnects first is
`cancelled`. The worker prepares one edit at a time, copper edits included; a
request arriving meanwhile is `busy`. Dry runs and updates equal to the stored
group publish nothing.

Inspection runs inline: it resolves each member by binary search in the
registry's UUID order.

## Evaluating groups

`pcb.matching_group_report` compares each group with the routed copper. It is
read-only: it changes no revision, history or saved bytes, works headless and
in the live editor, is allowed in read-only sessions, and keeps its report with
`inspect: false`.

```json
{"command": "pcb.matching_group_report", "params": {"board": "<board uuid>", "group": "<group uuid>"}}
```

Both parameters are optional. Without `group` every group on the board is
evaluated; an unknown `group` is `not_found`. A board without groups reports an
empty list. One request shares the board's copper geometry and schematic-to-board
net correspondence across groups. It measures each distinct member net once,
including a scan for zones on that net.

To bring a short member to the target, give the group and member to
[`pcb.tune_track_length`](../pcb/length-tuning.md#tuning-to-a-matching-group); it
reads the target from this same evaluation.

The reply carries `revision` and `matching_group_report` with `version` 1,
`board`, `groups` and `conventions`. Each entry of `groups` has:

| Field | Meaning |
| --- | --- |
| `group`, `name`, `tolerance`, `reference` | The stored group. |
| `status` | `pass`, `fail` or `incomplete`; see below. |
| `target` | `basis` (`longest_member` or `reference`) and `length_nm`, `null` when no member it depends on is measured. |
| `spread_nm` | Longest minus shortest measured member, `null` when none is measured. |
| `unmeasured` | Number of members without a length. |
| `members` | One row per member, in stored order. |

Each member row has `member`, `reference` (whether it is the reference),
`net_name` (`null` for a path), `status`, `reasons`, `pads`, `length_nm`,
`with_vias_nm`, `stubs`, `series_parts` (footprint IDs a path crosses, in
order; empty for a net), `deviation_nm` and `within_tolerance`.

**Member length.** A net member is measured between the net's only two pads,
exactly as [`pcb.measure_routes`](../pcb/route-length.md#report) measures
`path`, with the same conventions for pad entry, arcs, junctions and stubs. The
compared length is the routed track and arc `length_nm`; `with_vias_nm` adds
the via barrels crossed and is reported but not compared.

A path member is measured exactly as `pcb.measure_signal_path` measures it
without `through`: each net crossed between the pads the path enters and leaves
it by, plus the straight pad-centre span of each series part. `stubs` counts
the stubs of every segment.

A member's `status` is `measured`, or one of:

- `not_connected`: no routed copper joins the two pads and the two sides do not
  both touch filled zones of this net, or a path segment is unrouted.
- `ambiguous`: parallel copper or a filled same-net zone makes the length uncertain.
  This includes pads with no routed path between them when both sides touch filled zones.
- `unsupported`: the net has other than two pads, a path's series chain cannot
  be followed, or the copper model refuses a contact;
- `unavailable`: the net is retired or ambiguous in the registry, has no board
  counterpart, or a board update is pending; or a path's pad is no longer
  placed or on a net.

A path whose chain is tied between two candidates is `ambiguous`.

Zone contacts come from the board's current zone fill, as in
`pcb.measure_routes`: the report does not fill zones itself. While a board's
zones are unfilled, a member whose copper touches a same-net pour can report
`measured` rather than `ambiguous`. Before relying on a `pass` for a board with
pours, check that `pcb.inspect_zone_fill` reports `ready`. If it does not, run
`pcb.refill_zones` from an edit session (read-only sessions refuse it); in the
live editor the refill can return `pending`, so wait until
`pcb.inspect_zone_fill` reports `ready` before running the report. Removing or
refilling pours does not change the revision, so make no fill change between
that check and the report; reporting the fill state the report used is tracked
in #1167.

An unmeasured member has `reasons` and `null` lengths, deviation and verdict.

**Target and deviation.** `deviation_nm` is the member's length minus the
target.

- `absolute`: the target is the longest measured member, so deviations are zero
  or negative. A member further below the target than the tolerance is out
  (`within_tolerance: false`), whether or not every member is measured. It is
  within (`true`) only when every member is measured; otherwise its verdict is
  `null`.
- `relative_to_reference`: the target is the reference's length and deviations
  are signed. Each measured member is within or out on its own. When the
  reference is unmeasured, no member is judged.

**Group status.** `fail` when any member is out of tolerance, `incomplete` when
any member is unmeasured or cannot be judged and none is out, and `pass`
otherwise. A group can fail while some members are unmeasured, because the
measured members already exceed the tolerance.

Each member is measured once per request, even when several groups share it.

## Storage

A board with groups saves as `pcbcraft-board/71`, as `pcbcraft-board/72` when
its stackup also records a solder mask entry, as `pcbcraft-board/79` when it
also has a [zone on several copper layers](native-project-storage.md#current-board-records),
and as `pcbcraft-board/75` when a zone also sets a fill minimum width. A zone's
unconnected-island area limit moves it to `pcbcraft-board/73`, to
`pcbcraft-board/81` with a multi-layer zone, or to `pcbcraft-board/82` with a
zone fill minimum width or a driving relation. A board drawing with circular-arc
edges keeps it in `pcbcraft-board/85`, which accepts all of these records. It stores a nonempty
`matching_groups` array in `board.json`, one group per line in UUID order.
A board that also has [via stitch groups](../pcb/stitch-groups.md) saves as
`pcbcraft-board/86`. Boards without groups keep their earlier format and bytes. Removing the last
group restores the format required by the board’s other records. Older builds
identify a board saved with groups as a newer board format. Path members use
the same array and formats. The reader applies the same rules as the commands,
apart from those that check what an edit adds (`inactive_net`, `unknown_pad`,
`pad_without_net` and `no_series_chain`), and also requires canonical member
and group order. See
[native project storage](native-project-storage.md#matching-groups).

## Next steps

Members measured between chosen pads of a branched net, path members with
explicitly named series parts, DRC findings, tuning
([#85](https://github.com/tangency-labs/pcbcraft/issues/85)), pair classes and
an editor panel are separate work.
