# Edit the reference text of several footprints

Making the references of a row of small parts smaller, or hiding the ones under
a connector, is one edit for the whole selection.

Select two or more footprints on the board. **Properties** shows the number of
selected footprints and a **Reference text** section with one row per setting:

| Row | Values |
| --- | --- |
| Visibility | Shown or Hidden |
| Font | Technical or Legacy stroke |
| Height | Text height, in the display unit |
| Stroke | Stroke width, in the display unit |
| Rotation | Whole degrees, 0 through 359 |
| Alignment | Left, Center or Right |

A row shows the value when every selected footprint has the same one, and
**Mixed** when they differ. Choose a value, or type one and press **Enter**, to
set it on all of them. **Escape** in a field drops what was typed.

- Only the setting you change is written. Every other setting keeps its own
  value on each footprint, mixed or not.
- The reference position and custom printed text are not in this section, so a
  bulk edit never moves a reference or rewrites its words. Edit those on one
  footprint with **Edit silkscreen text**.
- Height and stroke change separately. A footprint keeps its own stroke
  width when you set the height, and its own height when you set the stroke width.
- Each change is one undo step for the whole selection.

## Reset

**Reset** on a row removes that override from every selected footprint, so the
text follows the board's silkscreen settings or the footprint's library
definition again. Height and stroke width are stored as one pair, so the
**Reset** on the Height row resets both.
The panel scrolls when the rows do not fit above the next panel. **Reset all** resets every row at once
and still keeps positions and custom text. A Reset is available only while some
selected footprint overrides that setting.

## When a footprint cannot take the change

The edit applies to every selected footprint or to none. If one of them cannot
take the result, nothing changes and the message names each such footprint with
its reason, for example a stroke width that is more than half the new height,
or a placement without a native footprint definition. Fix or deselect the named
footprints and repeat the edit. The message names every one of them, however
many there are. The status bar cuts a long message to its width; hold the
pointer over it to read all of it.

A footprint whose definition has no silkscreen reference lettering stays
without printed reference text when you change its font, size, rotation or
alignment. It gets printed text only when you set **Visibility** to Shown.

## Boards with via teardrops

A board with via teardrops refuses this edit, like the single-footprint
reference text edit and the other board edits that cannot account for
teardrops yet. Nothing changes, and the message says that teardrops are not
supported by the operation. See [teardrop records](teardrop-records.md).

## Agents

`pcb.set_footprint_reference_settings` is the same edit. It takes the board,
the `footprints` list, `expected_revision` and at least one of:

- `set`: the values to set, from `visible`, `font`, `height_nm`,
  `stroke_width_nm`, `rotation` and `align`.
- `reset`: the settings to return to their inherited value, from `visible`,
  `font`, `size`, `rotation` and `align`.

A setting cannot be in both, and a height or stroke width in `set` cannot be
combined with `size` in `reset`. The command schema states both rules.

An unknown footprint, or a footprint that cannot take the result, refuses the
whole request. One refusal names every such footprint: each unknown ID, and each
footprint that cannot take the result with its reason. None is left out or
counted. When the request has an unknown ID the code is `not_found`, and the
message lists the footprints that cannot take the result after the unknown IDs.

A stale `expected_revision` is a different refusal. It is checked before the
footprints, so it names none of them; it reports the current revision. Inspect
the board again and repeat the request with that revision.

A request that changes nothing adds no undo step.

```json
{"footprints": ["footprint-3", "footprint-4"], "set": {"height_nm": 800000}, "reset": ["font"], "expected_revision": 12}
```

The Properties rows and their options are live targets named
`reference_settings:{view}:{setting}`, where the setting is `visible`, `font`,
`height`, `stroke_width`, `rotation` or `align`. A dropdown option adds
`:{choice}`.

| Reset | Live target |
| --- | --- |
| Visibility, Font, Rotation, Alignment | `reference_settings:{view}:{setting}:reset` |
| Height and stroke width, on the Height row | `reference_settings:{view}:size:reset` |
| Reset all | `reference_settings:{view}:reset_all` |

Height and stroke width reset as one pair, so there is no `height:reset`
target, and the Stroke row has no Reset of its own.
