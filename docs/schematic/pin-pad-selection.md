# Pin and pad inspection selection

Pins in schematic views and Pads in PCB views can be selected for inspection
through **Selection filters**. These two filters start off to preserve the
existing click-to-wire and footprint-selection defaults. **All items** and
**Reset** enable them with the other supported categories. With Pins enabled,
clicking a pin endpoint or drawn lead selects that exact placed appearance;
explicit W wiring still uses the existing wire tool. With Pads enabled, a click
selects the exact visible physical land using its copper contour. Hidden copper
cannot be picked; legacy center markers use their displayed pick radius.

A plain click replaces selection, Shift adds, and Ctrl/Command toggles. The
Browser exposes Pins and Pads branches under their owners when the relevant
filter is enabled. Selected pins receive an endpoint ring; selected pads highlight
their actual copper shape. Both show a read-only Properties label. Inspection
alone does not select an owner for moving, rotating,
flipping, editing or deleting; drawing tools remain available. A modifier pick
can coexist with an explicitly selected owner, whose normal edit authority is
unchanged. Ordinary selection replacement or Escape clears inspection.

Inspection belongs to one runtime view and is not saved in project documents or
arrangements. Splitting creates a fresh selection; moving a pane between hosts
retains its own selection. Switching documents/workspaces, project replacement,
an authored revision change (including Undo/Redo), or disabling its filter clears
inspection. Hiding all of a selected pad's copper layers removes that pad from
inspection. Selections never reappear from an offline reopen. Shared symbol units
retain distinct placed terminal addresses.

## Counterparts in other views

Inspecting pins or pads highlights their exact counterparts in every other visible
view of the project. A board view lights each land mapped to an inspected pin,
including every land of a pin mapped to several pads, as it lights its own
inspected lands. A schematic view rings each placed appearance of an inspected
pad's pin in the amber counterpart ink. Only lands on a shown copper layer and
pins on the displayed sheet are painted. The highlight does not move a camera,
take focus, select anything or change the project.

When a target has no exact counterpart, the status bar names it with the
[resolver's state](../formats/pin-pad-correspondence.md), for example
`Pin R2.1 counterpart: unassigned` or `Pad R1.4 counterpart: unconnected pad`.
No owner or other pad is painted in its place. Highlights clear with the source
inspection, a new source selection, an authored revision or project replacement.

## Reveal and Follow selection

**Analyze → Reveal highlighted counterpart** in a PCB view, and **Follow
selection** when it is on (**View → Preferences**), move the receiving camera to
these exact counterparts, not to their owner. With a pin inspected, a board view
centers its mapped lands on its shown copper layers when they are off screen.
With a pad inspected, a schematic pane keeps its sheet if that sheet shows the
pad's pin; otherwise it shows the first sheet in project order that holds the
pin, in the same pane, and centers the pin there. While an inspection is active,
only its counterparts are framed and decide the sheet: an edit selection kept
beside an added inspection is neither framed nor followed. Zoom, keyboard focus and every edit selection stay as they
were. A pending reveal is dropped when the project revision, the source
selection or the receiving view changes. When the counterpart is unavailable,
nothing moves and no owner is framed instead; Reveal shows the state in the
status bar, as above. Detached windows remain open #398 work.

## Reveal from live MCP

`view.reveal_counterpart` runs **Reveal highlighted counterpart** on the view
it addresses, through the handler the ribbon button uses. It takes only the
numeric view ID from `inspect_editor`, and the view need not be focused. The
ID of a cached document addresses the document its pane displays:

```json
{"view": 1}
```

A PCB view pans to the lands of the pin inspected in another view, or to the
footprints of the symbols selected there. A schematic view pans to the pins or
symbols of the other view's pads or footprints, and shows the first sheet that
holds them when its own sheet has none. Zoom, focus, every selection and
inspection, the project revision and Undo/Redo stay as they were. When the
view highlights nothing, or the counterpart is unavailable, the command
succeeds and nothing moves; for an inspected pin or pad the reply's `message`
carries the same state as the status bar. A closed or unknown view ID is
refused, as is a 3D Render, Manufacturing or library pane.

The reply does not say what moved; `inspect_editor` does. A schematic pane
shows another sheet as another view ID and keeps the addressed view as a
cached document with its own camera, so the addressed view's `center` alone
can stay the same after a successful reveal. Read the addressed view's
`displayed_view`, the ID of the document its pane displays, before and after:

- `displayed_view` changed: the pane shows another sheet. Address that ID from
  now on; its `sheet_id` names the sheet. Its pan to the counterpart lands
  with the sheet's next paint, so read its `center` from a later inspection.
  A `view.center` or `view.fit` that reaches that view before the paint drops
  the pan. A successful `view.zoom_to_selection` drops it too; a refused one
  leaves the pan queued.
- `displayed_view` is the same and that view's `center` changed: the view
  panned.
- Neither changed: nothing moved.

## Live commands

`view.select_inspection` uses the same handler as canvas and Browser picks. It is
an additive window command; existing `view.select` and `view.select_footprints`
payloads keep their meanings. From `inspect_editor`, use the project `revision`,
the addressed view's `history_root_revision` and its numeric view ID. `targets`
is a list of up to 256 distinct qualified addresses using the
[correspondence source vocabulary](../formats/pin-pad-correspondence.md). Empty targets in
replacement mode clear inspection and ordinary selection. Optional `mode` is
`replace` (default), `add` or `toggle`.

```json
{
  "view": 0,
  "expected_revision": 17,
  "history_root_revision": 1,
  "targets": [{
    "kind": "terminal",
    "project": "<project UUID>",
    "sheet": "<sheet UUID>",
    "symbol": "symbol-2",
    "terminal": "1"
  }]
}
```

A pad target uses `kind: "pad"`, `project`, `board`, `footprint` and `pad`.
Ownership, existence, filter and physical visibility validation completes before
selection changes. Foreign, missing, incompatible, closed-view and obsolete
revision/opening requests are refused atomically. `inspect_editor.views` reports
the qualified addresses in `inspection_selection`, separately from editable
owner selections. No native format, project revision, dirty state or document
Undo/Redo entry changes during inspection or filter updates.

Each schematic and PCB editor view also reports what it receives from the latest
inspection in `inspect_editor.views[].inspection_counterparts`. It is `null`
when the view receives nothing: no pin or pad is inspected, the view is the
source itself, or it is another kind of pane. Otherwise it holds:

- `source_view`: the ID of the view that holds the inspection.
- `targets`: one entry per inspected pin or pad, in selection order, with its
  `source` address, the [resolver's `status`](../formats/pin-pad-correspondence.md#unavailable-results)
  and the complete exact `terminals` and `pads` of that logical terminal on any
  sheet or board. One pin mapped to several pads lists every pad. A target whose
  status is not `resolved` has empty arrays: no owner, other pad or source-side
  endpoint stands in.
- `highlighted`: the addresses this view paints, which are the exact endpoints
  on its displayed sheet or on its board's shown copper layers, each listed
  once even when several inspected targets share it. The receiving Pins and
  Pads selection filters do not change it.

```json
{
  "source_view": 0,
  "targets": [{
    "source": {"kind": "terminal", "project": "<project UUID>", "sheet": "<sheet UUID>", "symbol": "symbol-2", "terminal": "1"},
    "status": "resolved",
    "terminals": [{"kind": "terminal", "project": "<project UUID>", "sheet": "<sheet UUID>", "symbol": "symbol-2", "terminal": "1"}],
    "pads": [
      {"kind": "pad", "project": "<project UUID>", "board": "<board UUID>", "footprint": "footprint-4", "pad": "1"},
      {"kind": "pad", "project": "<project UUID>", "board": "<board UUID>", "footprint": "footprint-4", "pad": "3"}
    ]
  }],
  "highlighted": [
    {"kind": "pad", "project": "<project UUID>", "board": "<board UUID>", "footprint": "footprint-4", "pad": "1"},
    {"kind": "pad", "project": "<project UUID>", "board": "<board UUID>", "footprint": "footprint-4", "pad": "3"}
  ]
}
```

The report uses the projection that paints the highlight, so it clears with it:
when the source inspection clears or another view becomes the source, after an
authored revision, including Undo and Redo, and when the project is replaced.
An inspection never outlives its revision, so `stale` and `missing_target` do
not appear here. Reading the report, like Reveal and Follow selection, changes
no focus, selection or inspection, and reading it moves no camera.

One edit starts the report again. When the editor changes the properties or
the test point of the one pad it inspects, it inspects that pad again at the
new revision, so the receiving views report it after that authored revision.
A view change that hides an inspected pad, such as `view.set_layer_visibility`,
ends the inspection before the command replies.

Counterpart detail takes at most 1 MiB of an editor reply, counted over all
views. Past that, the editor stops building the reports and each keeps
`source_view` and carries `"truncated": true` in place of `targets` and
`highlighted`. Read the source view's `inspection_selection` and call
`resolve_counterparts` for each target. A reply that would not fit the live
reply limit with the reports leaves them out as `null`, so they never cost
the editor state, a window command's acknowledgement or a pin remap preview.
