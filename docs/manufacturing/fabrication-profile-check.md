# Check a board against a fabrication profile

A [fabrication profile](../formats/fabrication-profiles.md) holds what one fabricator or one of
its services can make, such as the narrowest track and the smallest hole. This check shows
whether a board fits it. The board's own rules, net classes and pad clearances take no part and are
not changed, so one board can be compared with several fabricators.

PCBcraft ships no fabricator's values. Take them from the fabricator's own page, and name the page
and the day in the profile's `provenance` and `version_date`, because such limits change.

## Check in PCB Layout

1. Choose **Analyze → Reports → Fab Check**, then **Open profile…** and the profile's JSON file.
2. Read the results. **Passed** means the whole board stays within the limit. Copper
   spacing, copper-to-edge and hole clearance limits allow 3 nm for the rounding of rotated
   corners to whole nanometres, as the [design check does](../pcb/board-rules.md#rounding-slack);
   silkscreen-to-mask clearance does not. Select a limit to list only
   its places, or to read why it is incomplete.
3. Click a place to close the window and go to it on the board.

Open several profiles to compare them: the **Profile** list shows each one's result. They stay
open until you close them or the app. Large boards are checked in the background.

## Check through MCP

`pcb.check_capability` takes the complete profile document as `profile` and an optional `board`.
It edits nothing.

```json
{"revision": 12, "capability_check": {
  "profile": "Standard service",
  "passed": false,
  "rows": [
    {"limit": "copper.min_trace_width_nm", "value": 127000, "result": "failed", "count": 1},
    {"limit": "copper.min_copper_spacing_nm", "value": 127000, "result": "passed"},
    {"limit": "copper.copper_to_edge_clearance_nm", "result": "not_checked"}
  ],
  "findings": [{"limit": "copper.min_trace_width_nm",
    "message": "Track is 0.100 mm wide, below the 0.127 mm minimum",
    "at": {"x_nm": 4000000, "y_nm": 30000000}, "items": ["<track UUID>"]}],
  "total": 1
}}
```

`rows` lists every limit below with one of these results:

| Result | Meaning |
| --- | --- |
| `passed` | The whole board was measured and stays within the limit |
| `failed` | `count` places go past the limit |
| `incomplete` | The board could not be measured completely; `reason` says why. `count` places were found anyway |
| `not_checked` | The profile leaves the limit out |

`passed` is `null` when nothing failed but a limit is incomplete. `findings` lists at most 1000
places; `count` and `total` include the rest.

## What is measured

| Limit in the profile | Measured on the board |
| --- | --- |
| `copper.min_trace_width_nm` | Width of every track and arc |
| `copper.min_copper_spacing_nm` | Distance between copper of different nets, poured zones included |
| `copper.copper_to_edge_clearance_nm` | Copper and non-plated holes to the Board Outline and its cut-outs |
| `holes.min_finished_plated_hole_nm` | Finished size of every via, plated hole and plated slot |
| `holes.min_finished_unplated_hole_nm`, `holes.min_tool_drill_unplated_nm` | Size of every non-plated hole and slot |
| `holes.min_tool_drill_plated_nm`, `via_capabilities.through.min_drill_nm` | Passed when every finished hole is at least this large, otherwise incomplete: the drill is larger than the finished hole by an allowance only the fabricator knows |
| `holes.min_via_land_diameter_nm` | Outer diameter of every via |
| `holes.min_annular_ring_nm` | Copper around via and plated pad holes |
| `holes.min_hole_to_hole_clearance_nm` | Edge to edge between two holes |
| `via_capabilities.through` | Every via through the whole board: whether the process has through vias, hole, diameter, ring, and board thickness over finished hole |
| `via_capabilities.blind_buried` | Every blind or buried via: whether the process has them, between which copper layers, hole, diameter and ring. `min_drill_nm` as for plated holes. A stated `max_aspect_ratio` is not measured and is incomplete when the board has such vias. If the profile has no entry, support for them is incomplete |
| `silkscreen.min_pad_or_mask_clearance_nm` | Distance from silkscreen to the mask openings on its side |
| `silkscreen.min_text_height_nm`, `silkscreen.min_stroke_width_nm` | Not measured, always incomplete |
| `offered_stackups` | At least one has the board's number of copper layers and allows its finished thickness. Materials and layer thicknesses are not compared |

A slot's size is its width. Distances are measured as the
[design check](../automation/board-commands.md) measures them. The profile's
microvia entries and its `stacked` and `staggered` policies are not listed. A via between layers
that the profile offers for microvias only leaves the blind and buried entries incomplete.
