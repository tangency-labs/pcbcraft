# 3D board view

The 3D view shows the [board substrate solid](../design/geometry-kernel.md#board-substrate)
of one addressed board. It reads the project and never edits it: it makes no undo
step, adds nothing to the native files and changes no revision.

## In the editor

**View → Navigate → 3D view** opens a floating card on the right of the PCB
canvas, below the DRC card when that is open. The card belongs to its editor
view, like the 2D camera, so split views have separate 3D cameras.

| Input | Effect |
| --- | --- |
| `1` to `6`, with the pointer over the image | Top, bottom, front, back, left and right views |
| `0`, with the pointer over the image | Iso view, from the front, right and above |
| The view buttons | The same named views |
| Primary drag | Orbit about the view centre |
| Secondary or middle drag | Pan |
| Scroll | Zoom about the pointer |

Digit keys elsewhere in the window are left to the rest of the editor. The card
reports the current view (`Custom` after orbiting) and the substrate thickness.
A board without a declared finished thickness is drawn 1.6 mm thick and labelled
`nominal`. After an edit the scene is rebuilt from the current revision. A board
whose solid cannot be built shows the reason in place of the image; a browser
build without the optional kernel says so in the same way.

## Named views

All views are orthographic and in the shared board/1 frame: +X along board X, +Y
along board −Y and +Z out of the top side.

| View | Looking towards | Screen right |
| --- | --- | --- |
| `top` | −Z | +X |
| `bottom` | +Z, turned over about Y as in the 2D flipped view | −X |
| `front` | +Y, from the board's lower edge in the 2D view | +X |
| `back` | −Y | −X |
| `left` | +X | −Y |
| `right` | −X | +Y |
| `iso` | (−1, +1, −1)/√3 | (1, 1, 0)/√2 |

A named view frames the solid's exact bounding box, centred and filling 90% of
the viewport's tighter axis. Orbiting keeps the screen-right axis level, so the
board turns like a turntable and stops at straight down or straight up instead
of rolling over. Zoom runs from 1 nm to 10 mm per pixel.

## Snapshots

`pcbcraft-board-3d` draws with a deterministic software rasteriser, so a
headless run, the editor and CI produce the same pixels for the same scene,
camera and size. It flat-shades faces with a light fixed to the camera. The
editor card shows the same image.

```sh
pcbcraft-cli snapshot board.pc iso iso.png --size 800x600
```

`snapshot` opens the project as a preview, without a lock, and writes an 8-bit
RGBA PNG. Each side may be 1 to 4096 pixels; the default is 800 × 600.

The committed goldens in `crates/board-3d/tests/snapshots/` are 240 × 160
snapshots of a command-built fixture. A snapshot matches its golden when no
channel differs by more than 8 of 255 and at most 0.5% of pixels differ at all.
This tolerance is an estimate and will be revised once CI has rendered on more
machines. Run the tests with `UPDATE_SNAPSHOTS=1` to rewrite the goldens after
an intended change to the drawing.

## Measuring and sections

`pcbcraft-board-3d` measures and sections the same scene the view draws. Both
are read-only.

- `Scene::holes` lists the board's round through holes: via drills, circular
  pad drills and footprint non-plated holes. Each centre is the exact board
  value on the finished top surface (Z = 0), before tessellation.
- `measure::Distance` measures between two points in whole nanometres and
  reports millimetres with six decimals. Two hole centres 20 mm apart read
  `20.000000 mm`. `measure::Path` measures a chain of points leg by leg and
  gives the total.
- `section::Plane` is normal to X, Y or Z at an offset along that axis in the
  board/1 frame. It may be tilted up to 89° either way about the next axis (X
  about Y, Y about Z, Z about X), and it keeps the positive or the negative side.
  A larger tilt is refused. `section::section` lists the bodies the plane cuts,
  with the cut edges, from the drawn triangles. A Z plane at half the board
  thickness cuts the board and none of the part bodies on its sides.

## Limits

- Only the substrate is drawn. Part bodies, copper, silkscreen and the solder
  mask are not, though a scene accepts extra bodies for them.
- Measuring and sections are library calls. The card has no controls for them,
  the image is not clipped to the kept side, and live MCP has no 3D command yet.
- There is no picking in 3D, and no closest-distance or clearance check between
  bodies.
- The display chord is 10 µm, coarser on boards over 10 m. Holes are exact in the
  solid; the chord limits only how round they look.
- Every frame after a change is drawn in software on the interface thread. This
  has not been measured on large boards.
