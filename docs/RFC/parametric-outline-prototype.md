# Parametric outline prototype

This worktree exercises the PCB-to-SolidCraft direction in the
[parametric board RFC](parametric-board.md#67-the-board-in-a-solidcraft-assembly).
PCBcraft owns the outline. Width and height are inputs to a prototype command
that evaluates an axis-aligned rectangle against board zero and calls the same
revision-checked drawing edit as the editor. The fixture starts at 80 × 50 mm
with a fixed 12 × 8 mm cutout and a declared 1.6 mm thickness. A resize that
crosses the cutout leaves the saved board alone.

## Run the prototype

Build the example using the workspace's shared target directory or the
worktree's local target directory.

```sh
cargo build --locked --profile ci -p pcbcraft-board-solid --example parametric_outline
outline_tool="${CARGO_TARGET_DIR:-target}/ci/examples/parametric_outline"
demo=/absolute/path/to/a/new/demo-directory
mkdir -p "$demo"
"$outline_tool" init "$demo/board.pc"
```

Start the publisher using an absolute path to a working SolidCraft CLI. It
watches the saved archive and writes the revisioned exchange and the linked
design into the demo directory.

```sh
python3 -B scripts/parametric-outline-bridge.py watch \
  "$demo/board.pc" "$demo/board.craftx" \
  --outline-tool "$outline_tool" --solidcraft-cli /absolute/path/to/solidcraft-cli
```

In SolidCraft, use **Insert Design** to place `board.sc` in an assembly.
In a second terminal, use the same worktree, target directory and demo path:

```sh
outline_tool="${CARGO_TARGET_DIR:-target}/ci/examples/parametric_outline"
demo=/absolute/path/to/a/new/demo-directory
"$outline_tool" resize "$demo/board.pc" '85 mm' '50 mm'
```

The publisher reports revision 2. Use **Update Links** in SolidCraft to see
the width change on the same assembly component. You can also edit the Board
Outline in PCBcraft and save the project while the publisher is running. The
publisher uses the board solid builder to validate the edited outline and
reports errors in its terminal. Use **Update Links** after a new revision is
published. With `publish` in place of
`watch`, the publisher runs once. Omitting `--solidcraft-cli` writes only the
exchange. Stop a running watcher with Ctrl+C.

## Exchange boundary

The prototype adopts the RFC's `.craftx` ZIP, `craft-exchange/1` manifest,
source UUID, revision, millimetre frame and hashed parts. It uses a provisional
manifest layout and a small `board/1` JSON payload with authored outline paths
alongside the exact STEP substrate and its overall width and height in
`params.json`. An outline path with circular-arc edges lists them in `arcs`:
each entry gives the edge index (the edge from that point to the next), the
arc centre in the frame of the points and the sweep direction, so the
payload describes the same boundary as the STEP body. The direction is
`clockwise` or `counterclockwise` from the edge's first point to its second,
seen from above the board top with +X right and +Y up: a clockwise sweep is a
negative turn about +Z. The radius is the distance from the centre to the
edge's first point. As in the native board format, the second point may lie up
to 1 nm off that circle. The arc then ends where the ray from the centre
through the second point meets the circle, and a straight join of at most 1 nm
runs from there to the second point. A join of 0.1 nm or shorter is not an
edge: the planar tolerance of the solid treats its two ends as one point, so
a reader leaves it out. The exact solid is built by the same rules. The exchange keeps its source
UUID through resizes, and repeating an unchanged publish leaves the files
byte-identical.

The adapter validates the package hashes and uses the real SolidCraft CLI to
create the linked `.sc` beside the exchange. SolidCraft opens that adapter
file through its existing Insert Design and Update Links commands. The
prototype exercises the live file handoff and component refresh without
requiring a native SolidCraft `.craftx` reader. The exchange, adapter file,
and adapter stamp belong in one dedicated output directory with one publisher.

The prototype covers the PCB-driven substrate workflow. The resize command
applies to the rectangular fixture. Its width and height are command inputs,
and the saved project stores
their evaluated outline through the existing board format. Expressions,
persisted driving dimensions, face naming, footprint holds, copper updates
and enclosure-driven imports belong to later slices.
