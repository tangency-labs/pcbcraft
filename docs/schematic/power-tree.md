# Power tree

The Power Tree card follows each supply from its source, through the converters, to
the parts it feeds. Choose **Analyze → Power Tree** to open it beside the schematic.
It only reads the project: opening, folding and clicking never edit it or add an undo step.

## Read the tree

Read from the top down. Each row is connected by a line to the row that feeds it.

| Marker | Row | What it tells you |
| --- | --- | --- |
| Blue bar | **Rail** | A supply net with its declared working voltage |
| Green disc | **Source** | A part that drives the rail and takes no supply itself, such as an input connector |
| Grey ring | **Power symbol** | A power symbol that names the rail |
| Orange square | **Load** | A part supplied by the rail |
| Purple diamond | **Converter** | A part supplied by the rail that drives another rail, shown beneath it |

This board has a 24 V input, a buck converter to 5 V and a regulator to 3.3 V:

[![Power Tree card: +24V has the source J1 and the converter U1, which makes +5V. +5V feeds the load U3, marked over its voltage rating, and the converter U2, which makes +3V3 for the loads U4 and U5.](../book/images/power-tree.png)](../book/images/power-tree.png)

- **What does 5 V feed?** The rows joined to `+5V`: the load U3 and the converter U2.
- **Where does U4 get its power?** Follow its line up: `+3V3`, made by U2 from `+5V`,
  made by U1 from `+24V`, which comes in at J1.
- **What stops working without U2?** Everything beneath it: `+3V3`, U4 and U5.

A rail marked `undriven` has no part that drives it. A rail or converter marked
`shared` is drawn in full elsewhere in the tree, and `cycle` marks a supply that leads
back to itself.

## Fold a branch

Click the arrow of a rail or converter, or the rail itself, to hide what is beneath it.
With `+3V3` folded, U3 and the regulator U2 stay in view. Folds stay while you edit and
when you close and reopen the card. Opening another project clears them.

## Find a part

Click a source, load, converter or power symbol to select it on the schematic and bring
it into view, on another sheet if needed. The card stays open with the same folds and
keeps the row you clicked highlighted.

## Move and resize the card

Drag the card by its title, or drag it to the left or right edge of the canvas to dock
it. Drag its edges to resize it; the tree uses the extra room. The position menu in the
title bar also has **Expand Power Tree** and **Reset Power Tree size**.

## Voltage warnings

A part over its voltage rating shows a red warning sign beside its reference, like U3 in
the picture above: **Over 4.8 V rating: 5 V applied**. Hover over the row for the full
message. Parts over their rating that are not in the tree, such as capacitors, are listed
below it.

These are the findings of the existing [voltage rating check](voltage-ratings.md). They
appear without running ERC, but only for part categories with a rating rule, and not for
findings you have [waived](erc-waivers.md). No warning therefore does not mean that a part
was checked.

## Where the tree comes from

Roles come from the electrical types of connected pins, never from net or part names. A
part with a `power_in` pin on one rail and a `power_out` pin on another is a converter.
Voltages are the [working voltages](../formats/electrical-intent.md) declared on nets and
net classes. **Reference nets** lists the nets those voltages are measured against, and
**Missing or unresolved evidence** says what the tree could not work out.

The tree itself does not calculate current or power budgets or check supply input
ranges (see [Power rail current budget and supply range](power-budget-and-supply-range.md)
for the ERC rules), and protection and back-feed analysis are separate work.

## JSON

**Copy JSON** copies the report. `schematic.power_tree` returns the same report as
`power_tree` over MCP, for the open project and without parameters. Repeated calls on
one revision return identical bytes. `roots` holds the hierarchy; `rails`, `sources`,
`converters` and `loads` list each item once. In `reference_nets` as in `rails`,
`voltage_status` distinguishes `declared`, `missing` and `conflicting_classes` even
when `voltage` is null. `voltage_warnings` holds up to 256 rating
findings, each with its `component`, and `summary.voltage_warnings` is the exact total.
