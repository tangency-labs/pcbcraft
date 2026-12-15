# Via protection

A via can be left open, tented, plugged or filled. The choice tells the
fabricator how to treat the hole and decides whether the solder mask opens over
the via. Each via can have its own protection, and a board can have a default
for vias without one.

## Choose a protection

Select one or more vias and open **Properties**. **Protection** lists:

| Choice | Stored value | Solder mask over the via | IPC-4761 type |
| --- | --- | --- | --- |
| Board default | (omitted) | Follows the board default | — |
| Open | `open` | Opened on both faces | None |
| Tented top | `tented_top` | Covers the top face, opened on the bottom | I-a |
| Tented bottom | `tented_bottom` | Covers the bottom face, opened on the top | I-a |
| Tented | `tented` | Covers both faces | I-b |
| Plugged | `plugged` | Covers both faces over the plug | IV-b |
| Filled | `filled` | Covers both faces over the fill | VI-b |
| Filled and capped | `filled_capped` | Covers both faces; plated over the fill | VII |

Plugged and filled vias use the covered IPC-4761 types, because the mask
covers them. Use **Filled and capped** for vias inside SMD pads, such as thermal
vias in an exposed pad: the pad's own mask and paste openings still apply.

A selection with different values shows **Mixed**. Choosing a value sets every
selected via in one undo step. Locked vias accept the change, since protection
does not move or resize copper.

When neither the via nor the board has a protection, the via is *unspecified*.
It is exported as before. No via-specific mask opening is written for it, so
solder mask covers it on both faces unless a pad opening or authored mask
artwork exposes it. The fabrication package states no requirement.

The board default has no editor control yet; set it with the command below.

## Commands and inspection

`pcb.set_via_protection` takes an explicit `board` UUID, `expected_revision`,
`protection` and exactly one target:

- `vias`, a nonempty array of unique via UUIDs on that board, or
- `board_default: true`.

`protection` is one of the stored values above, or `null`. For vias, `null`
returns them to the board default; for the board, it removes the default. A
request that changes nothing leaves the revision and history unchanged. Unknown
values, duplicate or unknown vias, both or neither target, and a stale revision
are refused without a change. Like other board edits, it is refused on boards
with stored circular tracks or teardrops. The Properties control and live and
headless MCP use the same command.

`project.boards[].vias[]` reports `protection`, the via's own value or `null`,
and `effective_protection`, the value it is manufactured with or `null` when
unspecified. `project.boards[].via_protection.default` reports the board
default or `null`.

## Fabrication output

The mask Gerber files open a via at its pad diameter only on a face that its
effective protection leaves uncovered: both faces for `open`, the bottom for
`tented_top` and the top for `tented_bottom`. Copper, paste and drill files do
not change. Silkscreen clearance in Design Rule Check and the optional
[minimum solder mask sliver](board-rules.md#solder-mask-sliver) measure these same via
openings, so legend over an open via face is reported and a tented or plugged face is not.

When the drill files are selected and at least one via has an effective
protection, the package also contains `<stem>-Via-Protection.csv`:

```text
x_mm,y_mm,drill_mm,diameter_mm,protection,ipc_4761_type
0.000000,-20.000000,0.300,0.600,filled,VI
```

Each row is one via, in the plated drill file's frame and precision (exact
nanometre positions, 0.001 mm drill and diameter), sorted by protection and position. `ipc_4761_type` uses the spelling of the Gerber
`ViaDrill` aperture function. **Manufacture** review accepts the schedule only
when every row matches a hit of the plated drill file and its type matches its
protection. Boards without a stated protection write no schedule, so their
packages are unchanged. If two listed vias share the same position,
generation is refused with both via IDs instead of writing rows a fabricator
could not tell apart; move one of the vias.

## Storage

A via's `protection` field and the board's `via_protection` field require
[board format 68](../formats/native-project-storage.md#current-board-records),
or format 72 when the stackup also records a solder mask entry, or format 85
when a board drawing has circular-arc edges. Both are
omitted when absent, so boards without protection keep their format and bytes.
Changing one via's protection changes only that via's row and the format line.

The board clipboard formats do not carry protection yet: copied, duplicated and
pasted vias follow the destination's board default. **Cut** refuses a selection
with a via that has its own protection, because the cut would lose it; use
**Move** to relocate the via. Vias that only follow the board default can be cut.

## Not yet included

- A design check that requires `filled_capped` for vias inside SMD pads.
- Paste reduction over open vias in pads.
- Gerber X2 `ViaDrill` attributes in the drill file; the drill file keeps one
  tool table for vias and pad holes.
- Protection by net class, a control for the board default, and a protection
  choice when placing a via.
