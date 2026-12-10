# Length-matching groups

A matching group records that a set of nets on one board should have matched
routed lengths: for example the six RGMII receive lines and their clock, with
the clock as the reference and ±1 mm allowed. This is the first slice of
[#306](https://github.com/tangency-labs/pcbcraft/issues/306): authoring,
storage and inspection. Nothing measures routed copper against a group yet, so
a group is never reported as matched or mismatched, and DRC, the router and
tuning do not read it. There is no editor panel; groups are authored through
the shared commands below, from headless or live MCP.

## The record

Each group belongs to one board and has:

- `id`: an independent UUID, kept through renames and member edits.
- `name`: display text, trimmed, nonempty, without control characters and at
  most 200 characters. It is not an identity, and two groups may share a name.
- `members`: 2 to 128 distinct members. A member is
  `{"kind":"net","net":"<persistent net UUID>"}`, using the board's
  [persistent net registry](net-registry-storage.md) identity, the same one
  [differential pair records](net-registry-storage.md#differential-pair-records)
  use. Members are never matched by net name or position. Members are kept in
  canonical UUID order. Other member kinds, such as a stored signal path
  through series parts ([#909](https://github.com/tangency-labs/pcbcraft/issues/909)),
  can be added later as another `kind`.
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

Use `project.inspect` (`project.net_registry`) to find persistent net UUIDs.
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

## Storage

A board with groups saves as `pcbcraft-board/71`, as `pcbcraft-board/72` when
its stackup also records a solder mask entry, as `pcbcraft-board/79` when it
also has a [zone on several copper layers](native-project-storage.md#current-board-records),
and as `pcbcraft-board/75` when a zone also sets a fill minimum width. A zone's
unconnected-island area limit moves it to `pcbcraft-board/73`, to
`pcbcraft-board/81` with a multi-layer zone, or to `pcbcraft-board/82` with a
zone fill minimum width or a driving relation. It stores a nonempty
`matching_groups` array in `board.json`, one group per line in UUID order.
Boards without groups keep their earlier format and bytes. Removing the last
group restores the format required by the board’s other records. Older builds
identify a board saved with groups as a newer board format. The reader applies
the same rules as the commands, apart from
`inactive_net`, and also requires canonical member and group order. See
[native project storage](native-project-storage.md#matching-groups).

## Next steps

Evaluation against routed lengths is the next slice. It needs the route-length
measurement of [#948](https://github.com/tangency-labs/pcbcraft/issues/948) and
will report each member's length, its deviation from the reference or the group
spread, and pass or fail, read-only. Stored signal-path members (#909), DRC
findings, tuning ([#85](https://github.com/tangency-labs/pcbcraft/issues/85)),
pair classes and an editor panel are separate work.
