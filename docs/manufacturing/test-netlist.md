# Bare-board test netlist

A fabricator tests each bare board by probing it and comparing the connections
with a netlist. Without a netlist from the design, the comparison is made with
the Gerber files, so a mistake in the artwork passes. Tick **IPC-D-356A test
netlist** in [Output Setup](../editor-guide.md#pcb-layout) to add
`<name>-Netlist.d356` to the fabrication ZIP. It is off by default.

Agents set `test_netlist: true` in the `configuration` of
[`pcb.export_fabrication`](fabrication-mcp.md#generate-fabrication-files) or in
a saved recipe. The file uses the same board revision and origin as the Gerber
and drill files.

## What the file lists

| Point | Record | Side |
| --- | --- | --- |
| Drilled or slotted plated pad | `317` | Both sides, or the one side that has copper |
| Via | `317`, reference `VIA` | Both sides |
| Surface pad on an outer layer | `327` | The side it is on |
| Unplated hole or slot | `367`, net `N/C` | Both sides |

Each record has the net, the reference and pin, the position, the hole and pad
size, the pad's rotation and which sides solder mask covers. Positions are
rounded to 0.0001 inch (2.54 µm). A surface pad's position is its centre, or a
point on its copper when the centre is open. A slot's position is its middle. A
custom pad shape is given by the box around it. Sizes above 25.4 mm are written
as 25.4 mm.

Pads take their net from the schematic. A via takes the net of the copper it
belongs to, including poured zones. A point without a net is `N/C`. When copper
without a net joins several points, they share a name such as `NO_NET_1`, so a
correct board is not reported as shorted.

## Shortened names

The format has 14 characters for a net, 6 for a reference and 4 for a pin, all
plain ASCII without spaces. Other net names are replaced by `NNAME1`, `NNAME2`
and so on, and the file's `P  NNAME` records give the full names. Long
references and pins become `~1`, `~2` and so on. Comment lines starting with
`C  REF` and `C  PIN` give the originals, and `C  NNAME` lines give net names
that are too long or not plain ASCII. The same board always gets the same
short names.

## When the file is refused

No package is written when the test netlist is selected and:

- the schematic has changed and **Update PCB** has not been applied;
- copper zones have not been poured;
- a via's copper joins two or more nets, or its assigned net no longer exists;
- a position is more than 2.54 m from the origin.

**Manufacturing** checks the file when it opens the ZIP: every hole it lists
must be in the drill files, and the origin must match. When the package has no
drill file for plated or non-plated holes, **Preflight** says how many holes could
not be checked.

## Limits

- Parts that join two nets on purpose, such as net ties, are written as two
  nets. Tell the fabricator which nets they join.
- Mask openings drawn as separate artwork are not counted when the file says
  which sides are covered.
- Adjacent nets and track geometry, which the format can also carry, are not
  written.
