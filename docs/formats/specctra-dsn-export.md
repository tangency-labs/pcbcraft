# Specctra DSN export

`pcb.export_specctra_dsn` writes one board as a Specctra design file (`.dsn`), the
format external autorouters read. It is the first half of the external-router
bridge in #1120; reading routes back from a Specctra session file (`.ses`) is a
later slice. The command edits nothing and works headless and live, with
`inspect: false` keeping its reply.

The file is written from the public Specctra design-language description. It
was not derived from any other EDA tool's exporter.

## Reply

```json
{"revision": 12, "specctra_dsn": {
  "board": "<board UUID>",
  "files": [{"name": "<project>-<board>.dsn", "contents": "(pcb ...)"}],
  "resolution": {"unit": "um", "steps_per_unit": 10},
  "counts": {"layers": 2, "components": 2, "images": 1, "padstacks": 2, "nets": 3, "classes": 2,
             "fixed_tracks": 0, "fixed_vias": 0},
  "findings": [{"kind": "track", "count": 1, "message": "Not exported: 1 unlocked tracks."}]
}}
```

The file name uses the project and board names made portable as for the
[netlist export](netlist-format.md). `board` is optional; omitting it uses the
single-board default. The export needs a board setup with copper layers and a
closed Board Outline, and is refused without them. It is also refused on a board with
blind or buried vias, locked or not.

## Coordinates and units

The file declares `(resolution um 10)` and `(unit um)`: every coordinate and size
is in micrometres, rounded half away from zero to 0.1 µm. Board Y grows
downward; Specctra Y grows upward, so every Y is negated. Placement points are
absolute board coordinates with Y negated; pin and shape points are relative to
their placement or pin, also with Y negated.

## What the file contains

| Section | Content |
| --- | --- |
| `parser` | `"` as the string quote, spaces allowed in quoted names, `host_cad PCBcraft` |
| `structure` | Every copper layer in stack order as a `signal` layer with its index; the largest closed Board Outline contour as the `boundary` path; the via padstacks in use; the board's preferred track width and clearance as the default `rule` |
| `placement` | One `place` per placed footprint, at its origin, on the `front` side at rotation 0 |
| `library` | One `image` per distinct pin layout, named after the footprint definition, and one `padstack` per distinct set of pad lands |
| `network` | One `net` per board net with at least two pads, listing `component-pin` references, then the `class` blocks |
| `wiring` | Locked tracks as `wire` and locked vias as `via`, each with its net and `(type fix)`; empty without locked copper |

Each placement is written at rotation 0 on the front side, and its image already
holds the pads in board orientation, with bottom-side pads on bottom copper. A
router therefore never applies its own rotation or mirroring. Identical
placements share one image; a turned or flipped copy gets its own.

### Pads

A pad's padstack has one shape on each copper layer the pad has copper on,
relative to the pin:

| Pad land | Shape |
| --- | --- |
| Circle | `circle` |
| Axis-aligned rectangle | `rect` |
| Rotated rectangle | `polygon` with zero aperture |
| Oval | `path` along the long axis, as wide as the short side |
| Rounded rectangle | `polygon` around the outer edge, with zero aperture |
| Polygon pad | `polygon` around the outer edge, including any stroke, with zero aperture |
| Chamfered, trapezoid or compound pad with straight edges only | `polygon` with zero aperture |

Every `polygon` has zero aperture, because some routers ignore the aperture width.
Straight lines replace each round corner. The lines are outside the copper by at
most 8.5 % of the corner radius. Coordinate rounding can move them by up to 0.1 µm.

A pad whose copper has curved edges outside these shapes, an opening or several
separate regions is not exported and is reported as `unsupported_pad_shape`.
Pads without copper are reported as `pad_without_copper`.

### Nets and rules

Nets are the pads' board net membership, the same membership the ratsnest and
DRC use: the accepted baseline, the schematic on a board without one, and
board-local nets. Each net's rules are resolved from its
[net classes](net-class-consumers.md) against the board defaults:

- Nets without a class go in the `default` class, with the board's preferred
  track width, clearance and via.
- Nets whose classes give the same width, clearance and via share one class,
  named after all those classes, joined with `+`. Its `rule` gives the
  preferred track width and clearance, and `use_via` names a via padstack with
  the preferred via diameter. The format has no drill size. The padstack name gives
  the diameter and the drill in micrometres, such as `Via_600_300`, and vias that
  differ only by drill keep separate padstacks.
- A net whose class rules conflict is written in the `default` class and
  reported as `class_rules`.

### Locked copper

[Lock](../pcb/locks.md) the tracks and vias that an autorouter must keep, such as a
power trunk, a crystal or a pair you routed by hand. Each locked track is written as a
two-point `path` on its layer with its width, and each locked via as a reference to a
padstack of its diameter and drill. In the Specctra language, a `fix` wire or via cannot
be altered, and the router does not route to it. It still connects to the net's pads.
Lock complete connections, therefore. An unlocked stub is left out of the file like all
unlocked copper, so the router starts again at the pad and may route across the stub.
`fixed_tracks` and `fixed_vias` in `counts` say how many were written.

The net is the one that the track or via reaches through pads and other routed copper, the
one that a via is assigned to, or the one that a board with its own net table assigns to the
track or via directly; zone fill is not considered. A net is exported only
with at least two exported pads, so a pad that cannot be written does not count. Locked
copper on any other net, on none, on several nets at once, or on a via assignment whose
net no longer exists is not written and is reported as `locked_copper`. On a board with teardrops this applies to all locked copper. The router
does not see reported copper and may route across it.

### Names

Names are written bare when they start with a letter or `_` and contain only
ASCII letters, digits and `_.+-/~$`; all others are quoted. A `"` becomes `'`
and control characters become `_`, because the format has no escape. Names are
kept unique within their kind (layers, components, images, padstacks, pins of an
image, nets and classes) by appending `_2`, `_3` and so on. A `-` in a component
name becomes `_`, so the first `-` in a `component-pin` reference always
separates the two. Every changed name is reported as a `renamed` finding with
the original and written names.

## Reported, not exported

Nothing is dropped silently. A Board Outline with arc edges is refused. These are listed in `findings`, with counts:

| Kind | Content |
| --- | --- |
| `track`, `via` | Unlocked tracks and vias, which the router is free to replace |
| `locked_copper` | Locked tracks and vias on no net with at least two exported pads, joined to pads of different nets, or on a board whose nets cannot be resolved because of teardrops |
| `arc`, `teardrop` | Circular tracks, which cannot be locked, and teardrops |
| `zone`, `pour_keepout`, `footprint_rule_area` | Zones and keepouts; Specctra keepouts are a follow-up |
| `outline_contour`, `open_outline` | Further closed outline contours (cut-outs or separate pieces) and open outline paths |
| `net_tie` | Copper bridges of net ties inside footprints, which belong to no pad |
| `rule_left_out` | Copper-to-edge clearance and hole spacing, with `rule` and `value_nm`; `nets` when a net class sets its own value |
| `non_plated_hole`, `mechanical_slot` | Footprint holes without copper |
| `single_pad_net` | Nets with one pad on the board; the pad is written without a net, since there is nothing to connect |
| `plane_layer` | A copper layer with the plane role, written as a signal layer |
| `unsupported_pad_shape`, `pad_without_copper`, `pad_copper` | Pads that could not be written |
| `class_rules`, `renamed` | Nets using the defaults because of a class conflict, and changed names |

## Determinism

The text depends only on the board: the same board gives byte-identical
output, including after saving and reopening it. Layers follow the stack order,
placements and images follow the board's footprint order, nets follow the
board's net order, classes follow their rule values, and fixed wiring follows
the board's track and via order.
