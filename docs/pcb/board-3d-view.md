# 3D board snapshots and camera library

`pcbcraft-board-3d` and `pcbcraft-cli snapshot` render the
[board substrate solid](../design/geometry-kernel.md#board-substrate) of one
addressed board without a window. They read the project and never edit it: they
make no undo step, add nothing to the native files and change no revision.
Interactive 3D viewing in the desktop editor lives in the
[3D render workspace](../pcb-layout-workflow.md#preview-the-board-in-3d).

## Named views and orthographic camera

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
the viewport's tighter axis (never closer than 1 nm per pixel for sub-pixel
solids, and never clipping on tiny accepted viewports such as 1 × 1).
`Camera::orbit` keeps the screen-right axis level, so the board turns like a
turntable and stops at straight down or straight up instead of rolling over.
`Camera::pan` and `Camera::zoom` support orthographic panning and zooming
from 1 nm per pixel out to at least 10 mm per pixel (or the fitted scale when
already fitted farther out). A board without a declared finished thickness is
drawn 1.6 mm thick and reported as `Thickness::NominalFallback` (labelled
`thickness nominal` by `pcbcraft-cli snapshot`).

## Snapshots

`pcbcraft-board-3d` draws with a deterministic software rasteriser, so headless
runs and CI produce the same pixels for the same scene, camera and size. It
flat-shades faces with a light fixed to the camera.

```sh
pcbcraft-cli snapshot board.pc iso iso.png --size 800x600
```

`snapshot` opens the project as a preview, without a lock, and writes an 8-bit
RGBA PNG to a new file. It refuses an existing output path without changing it.
Give a filename, not a directory path ending in a separator or `/.`.
For a split project, choose a destination outside the project folder even when
opening it through its `project.json` entry point. Snapshot retains the folder
it read and checks the selected destination against that identity again before
creating the PNG. Windows pins the destination ancestors. On Unix it checks
the ancestry of the open destination directory, then creates the file relative
to that directory. Unix does not lock directory topology: use a destination
whose ancestry is not being rearranged concurrently and which is not a mount
alias of an input subdirectory. Each side may be 1 to 4096 pixels; the default
is 800 × 600.

The committed goldens in `crates/board-3d/tests/snapshots/` are 240 × 160
snapshots of a command-built fixture. A snapshot matches its golden when no
channel differs by more than 8 of 255 and at most 0.5% of pixels differ at all.
This tolerance is an estimate and will be revised once CI has rendered on more
machines. Run the tests with `UPDATE_SNAPSHOTS=1` to rewrite the goldens after
an intended change to the drawing.

## Limits

- Only the substrate is drawn. Part bodies, copper, silkscreen and the solder
  mask are not.
- There is no picking, measuring or sectioning in `pcbcraft-board-3d`, and no
  live MCP 3D snapshot command yet.
- The display chord is 10 µm, coarser when the board's largest extent is 10 m or more. Holes are exact in the
  solid; the chord limits only how round they look.
- `render_cancellable` checks a caller-supplied cancellation predicate during
  rasterisation so library callers can drop superseded frames cleanly. Builds
  without the optional browser kernel report `kernel_unavailable`
  (`ErrorCode::KernelUnavailable`) when constructing a scene.
- Speed depends on the board; no frame time is promised. The measured times
  for a large board are under [Measurements](#measurements).

## Measurements

Release-profile measurements on a representative 4-layer, 1.6 mm board
(200 × 150 mm, 4 rectangular cut-outs, 100 through vias — 104 openings, 20
outline points, 1 body, 6,480 vertices, 13,372 triangles), recorded with:

```sh
cargo test --release --locked -p pcbcraft-board-3d --lib tests::bench_large_board_3d -- --exact --ignored --nocapture
```

Solid construction and tessellation (`Scene::board`) took **19,820.9 ms**
(~19.8 s) once per board revision. Camera-only orbit frames reuse that cached
scene:

| Viewport | Size (px) | First frame (build + render) | Repeat orbit (median / max of 10) |
| --- | --- | --- | --- |
| Compact | `720 × 504` | 19,833.4 ms (19,820.9 + 12.5 ms) | 6.3 ms / 10.6 ms |
| Large | `1024 × 717` | 19,843.4 ms (19,820.9 + 22.5 ms) | 13.2 ms / 33.5 ms |
| CLI default (`snapshot`) | `800 × 600` | 19,834.7 ms (19,820.9 + 13.8 ms) | 9.9 ms / 13.0 ms |

Solid construction in the substrate geometry kernel dominates first-frame time,
while repeat camera renders against a cached `Scene` complete in ~6–13 ms
median.
