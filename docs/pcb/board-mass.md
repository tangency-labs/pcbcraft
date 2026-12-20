# Board mass

**Analyze → Reports → Mass** in PCB Layout estimates what a board weighs before
it is built: the total, the laminate, the copper of each layer and every part.
Parts without a mass come first, then the heaviest. Click a part to close the
window and frame it on the board. With assembly variants in the project,
**Build** chooses which one to weigh.

## Enter the mass of a part

Give the part a component field named **Mass**, with a number and a unit: `12 mg`,
`0.5 g`, `350 µg` or `0.1 kg`. The name is read without case. In the schematic,
add it with the part's other fields. For many parts at once, use the component
table or [`part.set_fields`](../automation/part-commands.md).

An assembly variant can override the field like any other. Where a variant
substitutes another part, override **Mass** for that part too: without the
override the part is listed without a mass, whether the field comes from the
Base part or from the substitute's library. A variant overrides only fields
the Base part has, so when only the substitute's library supplies **Mass**, add
a **Mass** field to the Base part first, then override it in the variant.

## Command

`pcb.board_mass` returns the same figures without changing the project. It works
headless and in the live editor.

| Parameter | Meaning |
| --- | --- |
| `board` | The board to weigh; optional while the project has one board. |
| `variant` | The assembly variant to weigh. Absent or `null` weighs Base. |
| `laminate_density_kg_m3` | Density of the laminate, 100 to 10000. The default, 1850, is common for glass-epoxy. |

The reply's `mass` holds masses in milligrams:

| Field | Meaning |
| --- | --- |
| `bare_board` | `mass_mg`, `laminate_mass_mg`, and for each copper layer its `area_nm2`, `thickness_nm` and `mass_mg`. |
| `parts` | Every fitted part, placed or not, with its `component` ID (such as `component-1`), `reference`, `value`, `mass_mg` and `source`. `source` is `"component"` when the part's **Mass** field, or the variant's override of it, supplies the mass, and `null` when the part has no usable mass. Two kinds of part are not listed: a part excluded from the board, even with a **Mass** field, and a part left out of the BOM whose **Mass** field is absent or blank (such as a test point or fiducial). |
| `parts_mass_mg` | Sum of the parts with a mass. |
| `missing` | References of the listed parts without a usable mass. |
| `total_mass_mg` | The bare board and the parts with a mass, or `null` when the bare board is not known. |
| `complete` | `true` only when the total covers the bare board and every listed part. Parts excluded from the board, and parts left out of the BOM whose **Mass** field is absent or blank, are not listed, so they never make the report incomplete. |

A figure that cannot be derived has `value` `null` and the reason in
`unavailable`.

## What is counted

- **Laminate:** the board area less its cutouts, times the thickness of the
  dielectric layers. When one of them has no thickness, the finished thickness
  less the copper is used.
- **Copper:** the joined area of tracks, pads, vias, pours and etched artwork on
  each layer, times the layer's thickness and 8960 kg/m³. Pour the zones first.
  Copper outside the board or inside a cut-out does not count, and of a track
  across the edge only the part on the board does. On a board with a curved
  outline, copper counts as drawn, so clear design check findings at the edge first.
- **Parts:** everything the build fits, placed on the board or not. A part
  excluded from the board does not count, even with a **Mass** field. A part
  left out of the BOM is skipped when its **Mass** field is absent or blank; any
  other **Mass** text lists it, and text that is not a mass makes the report
  incomplete.

Solder, solder mask, legend and coatings are left out. Drilled holes are not
subtracted, and the plating in them is not added.
