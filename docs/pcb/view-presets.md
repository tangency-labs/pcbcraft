# View presets

A view preset switches a PCB Layout view between ways of looking at a board in one step:
routing the top, checking the bottom, reviewing the inner copper or placing parts.

Choose **Layers → View presets** and click a name. The check mark is on the preset the view
last took, for as long as the view still shows it.

## Built-in presets

| Preset | Shows, besides the board outline | Active layer |
| --- | --- | --- |
| All layers | Every layer | Unchanged |
| Top side | Top copper, silkscreen, mask, paste and adhesive | Top copper |
| Bottom side | Bottom copper, silkscreen, mask, paste and adhesive | Bottom copper |
| Inner copper | Every inner copper layer | First inner copper layer |
| Top assembly | Top silkscreen, fabrication and courtyard | Unchanged |
| Bottom assembly | Bottom silkscreen, fabrication and courtyard | Unchanged |

Built-in presets leave overlays and selection filters as they are, and cannot be changed or
deleted. **Inner copper** is unavailable on a board without inner copper.

## Your own presets

**Save this view…** stores, under a name you choose:

- which layers are shown and which are hidden;
- the overlay choices: ratsnest, net names, net colors, dimmed inactive layers, dimensions,
  relations and test points;
- the [selection filters](../editor-guide.md);
- the active layer.

**Update from this view** replaces a saved preset with what the view shows now. **Rename** and
**Delete** are in the same menu. Up to 32 presets can be saved.

Presets are personal settings. They are stored with the app's other preferences, not in the
project, and work in every project. Applying one changes only that view: the project, its
revision and Undo stay as they were. Unfinished drawing or routing in the view is cancelled, as
with any change of visible layers.

## Presets on another board

A preset remembers what each layer is for, not one board's layer:

- Inner copper layers match by position, counted from the top.
- Other layers match by purpose and side, such as top silkscreen. If several layers share both,
  the name decides.
- User and mechanical layers match only by name.

Layers the preset does not mention keep their visibility. If the board lacks a layer the preset
shows, the rest still applies and the status message names the missing layer.

## Shortcuts and commands

**Preferences → Shortcuts → Board** lists an action for each built-in preset and for the first
four saved ones, in menu order. They have no keys until you assign them, and do nothing while a
route or drawing is in progress. An assigned key is shown in the menu.

Command search and live MCP offer `view.apply_preset`, `view.save_preset`, `view.rename_preset`
and `view.delete_preset`; see [the live commands](../automation/headless-mcp.md).
