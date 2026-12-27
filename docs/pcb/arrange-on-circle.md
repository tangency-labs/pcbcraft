# Arrange footprints on a circle

Place footprints at even angles around a point: LEDs on a ring, sensors around a
motor shaft, or connectors on a round board.

Select two or more footprints and choose **Layout → Modify → Arrange on
Circle…**. The form starts with the middle of the selection as the center and
the mean distance from it as the radius, and shows the new places before
anything moves.

| Field | Meaning |
| --- | --- |
| Center X, Center Y | The middle of the circle in board coordinates |
| Radius | From the center to each footprint's origin |
| Start angle | Where the first footprint goes, in degrees counterclockwise from the right |
| Spacing | **Full circle** spreads the footprints evenly over the whole turn; **Set angle** puts them a given angle apart |
| Direction | Which way the footprints follow the first |
| Rotation | Keep each rotation, or turn the side that is up at rotation 0 toward the center or outward |
| Extra turn | Whole degrees added to a turned footprint, for a part whose front is another side |
| Order | By reference (`D2` before `D10`), or the order the footprints already have around the center |

The preview draws each footprint's pads at its new place and the first one in
the selection color. The form counts the courtyard overlaps that the arrangement
would cause; they do not stop it. **Arrange** moves everything in one undo step.

## What moves and what is refused

- Positions round to the nearest nanometer and rotations to the nearest whole
  degree, each from its exact angle, so seven parts on a circle do not drift.
- Track ends follow the pads they sit on, and parts tied by
  [placement dimensions](placement-dimensions.md) follow, as for any footprint
  move. Zones are not refilled.
- A [locked](locks.md) footprint, a set angle that runs past a full turn and a
  move that would join two nets refuse the whole edit.
- Footprints stay on their side of the board.

The circle is not stored: the footprints are ordinary placements afterwards, and
moving one does not move the others.

## Through MCP

`pcb.arrange_on_circle` takes 2 to 512 `footprints`, `center` and `radius_nm`.
Optional fields are `start_mdeg` and `step_mdeg` in thousandths of a degree (omit
the step for an even full circle), `clockwise`, `facing` (`keep`, `center` or
`outward`), `rotation` in whole degrees with a `facing` other than `keep`, and
`order` (`given`, the default, follows the list; `reference`; `current`).

```json
{"footprints": ["footprint-1", "footprint-2", "footprint-3"],
 "center": {"x_nm": 50000000, "y_nm": 50000000}, "radius_nm": 20000000,
 "facing": "outward", "dry_run": true}
```

The reply's `placement.footprints` lists each footprint with its `angle_mdeg`,
position and `rotation`, beside `dragged_tracks` and `courtyard_overlaps` (see
[footprint moves](../automation/board-commands.md#footprint-moves-and-dragged-tracks)).
With `dry_run: true` nothing changes.

There is no polar snap grid yet
([#1411](https://github.com/tangency-labs/pcbcraft/issues/1411)).
