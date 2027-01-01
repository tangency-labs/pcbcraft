# Decoupling distance

A decoupling capacitor works only near the supply pin it serves. A **decoupling tie** stores which
pins a capacitor is for, so the board can be checked for capacitors that ended up too far away, also
after a later move.

A tie names:

- **the capacitor**;
- **the part and its pins**, by pin number. With more than one pin the nearest one counts, which
  suits a capacitor that serves a group of neighbouring pins;
- **the longest distance**, if it has its own. Otherwise the project's default applies. With
  neither, the distance is only reported.

Each capacitor has at most one tie. Nothing is tied automatically.

## In the PCB editor

1. Select the capacitors and, if you like, the part they serve.
2. Choose **Layout › Modify › Decoupling…**.
3. Choose the **Part**. It must share a net with every selected capacitor. With one capacitor,
   **Pins** shows the pins that share a net with it, other than ground pins. The supply pins are
   chosen already. With several capacitors, each one gets the supply pins on its own net. When none
   of the part's pins on those nets is a power input, every pin off the ground net is chosen,
   signal pins included, so check the choice. Ground is every net named as one, such as `GND`,
   `AGND` or `VSS`, or the net with the most pins when no net has such a name. A capacitor between
   two named grounds is offered no part. A stored pin that the part no longer offers is listed as
   unavailable so that you can remove it.
4. Enter a **Max distance**, or leave it blank to use the **Default distance**, which applies to
   every tie in the project without its own.
   **Mixed** means that the capacitors have different distances. They keep them unless you enter a
   new one.

The list shows how far each capacitor is now. **OK** stores the ties in one undo step. Part
**None** removes them.

While a tied capacitor or its part is selected or moved, a dashed line joins it to the nearest of
its pins and shows the distance. The line is red when the capacitor is too far away.

### In Properties

Select one capacitor, in the schematic or in PCB Layout, and look under **Placement constraints** in
Properties. **Decouples** names the part and pin it serves, or **Not set**, and **Distance** shows
how far it is once both parts are placed, and **not placed** until then. **Pin** lists the pins of
the parts it shares a net with, other than ground pins; choosing one ties the capacitor to that pin
and keeps its own limit. **Limit** sets the tie's own limit; blank uses the project default. **Clear
tie** removes the tie. Each change is one undo step, through the same `decoupling.edit` command as
the form above. A tie with several pins shows as it is stored until you choose one pin. Use **Layout
› Modify › Decoupling…** in the PCB editor for several capacitors at once, for several pins, or for
the default distance.

Select the part instead, and **Placement constraints** lists the capacitors tied to its pins with
their distances.

Both editors change the same ties. In the schematic the section works before the project has a
board, and shows the distance on the project's board once there is one. A tie belongs to the part,
so any unit of a multi-unit part lists its capacitors, also those on other sheets. A copied sheet's
capacitor gets its own tie when the part it serves is copied with it; a capacitor tied to a part
outside the copied sheets has no tie on the copy. While Properties holds changes that are not applied, the section
is read-only; choose **Apply changes** or **Reset changes** first.

## How the distance is measured

From pad edge to pad edge, in a straight line, between a pad of the capacitor and a pad of the pin
that are on the same net. A pad's copper on every layer counts, including a pad-stack override
that replaces its shared land. A pad whose copper is left out on every layer is not measured.
Pads that touch or overlap are at distance zero. The other side of the board counts like the
same side: the thickness of the board is not added. It is a distance for placement, not the length of the track or the inductance of the connection.

Nets come from the board's [accepted connectivity](board-ratsnest.md).

## The check

Inspect › DRC and `pcb.check_design` report:

- `decoupling_distance` when a capacitor is farther from its pin than allowed. A distance equal to
  the limit passes. The finding is marked halfway between the two pads;
- `decoupling_unavailable` when the tie cannot be checked: the part was deleted, the part no longer
  has the pin, no pad of the capacitor is on the net of the pins, or the pads' copper is too
  complex to compare, so no distance is reported.

Ties between parts that are not both placed give no finding.

## Commands

`decoupling.edit` adds, replaces and removes ties and sets the default distance, in one undo step:

```json
{"ties":[{"capacitor":"component-12","part":"component-3","pins":["5"],"max_distance_nm":1500000}],
 "default_max_distance_nm":2000000,"expected_revision":41}
```

A tie replaces the capacitor's earlier one. `remove` lists capacitors whose ties go away, and a null
`default_max_distance_nm` clears the default. With `dry_run` it reports the result without changing
anything. If one entry is wrong, nothing changes and the error names the entry.

`decoupling.inspect` lists every tie with its limit and a `state`: `measured` with `distance_nm`,
`capacitor_pad` and `pin_pad`, `no_shared_net`, `unmeasured`, `not_placed` or `part_missing`. `missing_pins` lists
pins that the part does not have. `decoupling.edit` answers with the same list.

## What happens to a tie

- Deleting the capacitor removes its tie. Deleting the part keeps it, and the check reports it.
- Replacing the part keeps the tie by pin number.
- Copying a capacitor together with its part copies the tie between the copies. A capacitor copied
  alone has none.
- Moving a cut sheet subtree with its child sheets kept keeps each kept capacitor's current tie,
  including an edit or removal made after Cut. A tie to a cut part follows that part's copy.

## Storage

Ties are project data. `project.json` holds them in `decoupling`, one tie per line, and then has
format [`pcbcraft-project/80`](../formats/native-project-storage.md#native-write-policy), `/81` with
voltage rating rules, `/82` with ERC waivers, `/83` with custom placement columns, `/84` while a net class overrides a plated drill
or slot width limit, `/85` with matching groups and no board, `/86` with current or temperature-rise targets, `/87` with panel recipes, `/88` with BOM-only parts,
`/89` with schematic routing directives, `/90` with embedded STEP bytes retained only by variant substitutions, or `/91` with saved print sets. Removing
the last tie and the default restores the format the rest of the project needs. The first tie in a
project opened from older storage also adopts current project storage, in the same undo step. On
opening, a tie must name an existing capacitor. Its part may be deleted, but a deleted part's number
must not be above the project's numeric ID watermark, so a new part can never take over the tie.
