# Geometry kernel and STEP library

`crates/geometry` (`pcbcraft-geometry`) is the one place PCBcraft clips planar
regions, builds solid bodies, reads and writes STEP (ISO 10303-21) files and measures them. It is the
shared base for 3D board inspection and STEP assembly export
([#86](https://github.com/tangency-labs/pcbcraft/issues/86)). This page records
which kernel it uses, why, how the dependency was qualified and what is still
open. The planar adapter supplies [zone fill #232](https://github.com/tangency-labs/pcbcraft/issues/232),
its canvas material, connectivity and DRC. Derived geometry stays out of native
files. The board substrate adapter also uses this crate.

## Choice

The kernel is SolidCraft's `solidcore`, a Rust port of the SMLib and SM_API parts
of NVIDIA's USD BRep. PCBcraft uses these crates from it:

| Crate | Job |
| --- | --- |
| `solidcore` | B-rep solids |
| `solidcore-ops` | Modelling calls on kernel bodies: primitives, copies and transforms, record conversion, bounding boxes, assembly placement matrices, the session's panic guard |
| `solidcore-record` | The product structure of a STEP file: parts, assemblies, occurrences and their placements, in millimetres |
| `solidcore-convert` | Private planar profile conversion |
| `solidcore-tess` | Display triangulation for analytic zone fill and the derived substrate body |
| `solidcore-step` | STEP read (AP203, AP214 and AP242 geometry and topology, units) and AP242 write with products, names and colours |

PCBcraft's geometry adapter pins all six kernel crates to
[SolidCraft v0.62.0](https://github.com/tangency-labs/solidcraft/releases/tag/v0.62.0),
commit `dd93d97dabb9425838c3523bcd2a2a827ea37c09`, together with the shared UI and
renderer dependencies. The release includes the earlier `f8c2d0d` short-edge
planar-face fix used during copper clearance subtraction. The former split UI
and kernel pins are no longer needed, so viewport and geometry adapters resolve
one set of kernel crates. SolidCore is developed in SolidCraft's `solidcore/`
folder and mirrored to `tangency-labs/solidcore`.

The v0.62.0 kernel includes the upstream
[round-face STEP import fix](https://github.com/tangency-labs/solidcraft/pull/30063).
It corrects seam handling when a round face starts a tiny angle off its reference
frame, a case upstream reports could lose the curved face or require repair.
The library model preview already calls this adapter's STEP reader, so it uses
the updated implementation. This does not add SolidCraft's broader exchange
application or its other import formats to PCBcraft.

STEP transform composition uses the upstream correction from
[SolidCraft #17776](https://github.com/tangency-labs/solidcraft/pull/17776), which the
pinned revision includes; the earlier local `solidcore-ops` backport has been removed.

Re-run the qualification below when the kernel pin changes. Before moving
to a tagged revision, replay the short-edge face case and verify a full zone
refill. Pin all six kernel crates together so their types agree.

Alternatives considered:

- `truck-stepio` 0.3.0 and `truck-modeling` 0.6.0 (Apache-2.0, crates.io) are the
  fallback kernel. They read geometry and topology only: no products, assembly
  links, names, colours or units, which PCBcraft would then have to write itself.
- `parry3d` (Apache-2.0) is the candidate for distance and overlap checks on
  meshes where an exact B-rep distance is not available. It is not a dependency
  yet. `solidcore-ops` also has boundary distance between bodies, which is not
  qualified yet.
- Open CASCADE and its bindings are LGPL and are excluded by the licence rules in
  [AGENTS.md](../../AGENTS.md#license-and-sources-the-rule-that-cant-be-undone).

## Boundary

`pcbcraft-geometry` owns the modelling, planar record/conversion and STEP
adapters. `pcbcraft-engine` uses its kernel-neutral planar API for derived zone
fill and analytic zone diagnostics; kernel types remain private to geometry.
The UI toolkit shares the same dependency revision; that does not expose kernel types through PCBcraft's geometry API.

- **Kernel-neutral API.** Callers use `Body`, `BoundingBox`, `Transform`, `Placement`,
  `StepRead`, `RefusedItem`, `planar::Regions`, `ErrorCode` and `GeometryError`, so a
  kernel swap touches only this crate.
- **Units.** Lengths are whole nanometres (`i64`), within
  `pcbcraft_units::MAX_LENGTH_NM` of zero. The kernel's millimetre floats are
  converted at the boundary, each coordinate rounded once to the nearest
  nanometre.
- **Panic guard.** Every kernel operation the crate calls (make, measure, read,
  write) runs under a guard adapted from SolidCraft's kernel boundary. When
  panics unwind, the guard turns a panic into `kernel_internal`; aborting panics
  cannot be caught. With unwinding, the reader refuses only the solid whose
  conversion panicked and keeps the others (no test reaches this: no valid input
  makes that conversion panic). `kernel_crash_test()` exercises a caught panic
  when unwinding, returns `operation_failed` without panicking when the kernel
  is present and panics abort, and returns `kernel_unavailable` without a kernel.
  Dropping a body frees its kernel data outside the guard.
- **Lints.** The crate forbids `unsafe` and denies `unwrap`, `expect` and `panic`
  outside tests.
- **Kernel availability.** Native builds always have the kernel. On `wasm32`
  it is opt-in via `wasm-kernel`. Without it, operations that require solid bodies
  return `kernel_unavailable`; arguments
  refused before the kernel keep their codes. CI runs these kernel-less tests on
  `wasm32-wasip1`. Its separate `wasm32-unknown-unknown` checks are compile-only,
  with and without the kernel.
- **No kernel data in projects.** A stored 3D model is its original STEP bytes by
  content hash, as the [3D model storage](library-sources.md#3d-model-storage)
  design proposes, or the dimensions a simple body was built from. Bodies, boxes
  and meshes are derived and rebuilt on load, so a kernel change never breaks a
  saved file.

### Board substrate

`pcbcraft-board-solid` builds a read-only solid from one addressed board, using
the solid-body adapter. It uses the centre lines of Board
Outline drawings, mapped into the board/1 frame described below. Open paths can join only at exactly
coincident endpoints. Nested contours alternate material and void regardless of
winding; crossings, touches and unfinished contours are refused. Board Outline
drawings with circular-arc edges are refused with `invalid_params` by both
exact and display substrate generation; graphics on other layers are not
substrate inputs. This limitation concerns solid generation only. The editor and
`pcb.set_outline_from_drawings` retain circular arcs, including circles drawn as
complementary arcs, when copying graphics to Board Outline.
Round through pad and via drills are removed at their resolved
board centres, using drill rather than copper-land diameters. Circular footprint
non-plated holes are removed at their resolved board centres using their
finished diameters. The substrate uses the placed profiles of both plated and
non-plated through slots. Drills and slots that overlap are joined into one
opening before they are cut. If the kernel still cannot build the board, it tries
each group of overlapping holes on its own, and the error gives the positions of
those it cannot cut.

The solid is in the shared board/1 frame: the origin at board zero, +X along
board X, +Y along board −Y, and Z = 0 at the finished top surface. The body spans
−t..0, where t is the stackup's declared nominal finished thickness, not its
minimum or the sum of stock plies. If there is no finished thickness
declaration, the result carries the explicit nominal fallback of 1.6 mm. The solid and its optional triangle mesh are derived memory objects;
no document, undo history, file format, viewport or STEP output changes. The [headless 3D board snapshot renderer](../pcb/board-3d-view.md) draws this solid without changing it. On a
build without the optional browser kernel, valid substrate inputs return
`kernel_unavailable`.

### Board assembly

`pcbcraft_board_solid::assembly::BoardAssembly::build` writes the board solid
and component models as one AP242 STEP assembly, which SolidCraft's Insert STEP
opens as a component per part. The caller supplies the models and binds each to
a placed footprint with an alignment in the model frame. The board is one
product at the identity, each used model one product written once, and each bound
footprint one occurrence named by its reference designator at the component pose
in the board/1 frame. A reference shared by another bound footprint is
followed by the footprint ID (`R? (footprint-12)`); an empty reference is
replaced by the footprint ID. `BoardAssembly::build_parts` takes models of several
bodies each, and fixed parts (such as copper) placed once at the identity after
the board:

```text
P = T(x, −y, 0) · Rz(r) · S · A
S = I                         on the top side
S = T(0, 0, −t) · Ry(180°)    on the bottom side
```

A bottom part is turned over about Y, not mirrored. A board without a Board
Outline drawing is refused first (`AssemblyError::NoOutline`). The assembly
needs a declared finished thickness; no nominal value stands in for it. A footprint
without a binding is listed and gets no body. Unused models are ignored. The
same input gives the same bytes. If a move leaves the substrate geometry
unchanged, only the moved model occurrences change geometrically. Moving a
footprint with drills can also move its openings in the substrate. Nothing is
stored: the bound-model record, the Craft bridge exchange file and refreshing a
linked board in place in SolidCraft are later work. The editor, CLI and MCP
[board STEP export](../pcb/step-export.md) supply the bound models of a project
to this builder.

### Later integrations

This crate takes bytes, dimensions and transforms; it does not open an external
application, own a project revision or choose a transport. A later live
SolidCraft or FieldCraft connection can pass a model snapshot through the same
STEP boundary without making that connection a prerequisite for standalone
inspection or editing. Simulation results and their provenance belong to that
integration, not to a kernel body.

A parametric external board outline can likewise remain authored source outside
this crate, with a derived geometry snapshot and its transform passed here for
measurement. There is no outline editor or parametric evaluator here. Applying
an imported outline to a board must go through the board's shared command and
validation path; reading or measuring the snapshot does not author it. Neither
live integration, simulation nor parametric outline import is implemented by
this change.

Current operations:

| Function | Result |
| --- | --- |
| `Body::cuboid(name, origin_nm, size_nm)` | An axis-aligned block |
| `Body::bounding_box()` | The exact box of the body's curves and surfaces, in nanometres |
| `read_step(bytes)` | Every solid and surface model of a file in its stated units, and each solid item refused with its entity number and reason |
| `write_step(part_name, bodies)` | One AP242 part; the same bodies always give the same bytes (no time stamp) |
| `write_step_assembly(name, parts, occurrences)` | One AP242 assembly: each part written once, placed by each rigid occurrence; the same input always gives the same bytes |
| `Body::transformed(transform)` | A moved copy; the body itself is unchanged |
| `StepRead::placements` | Every use of a body in the file's world frame: one entry for each body placed by an assembly occurrence (a single-body part used twice is one body placed twice), and each otherwise-unplaced body placed once where it is |
| `StepRead::placed_bodies()`, `StepRead::bounding_box()` | The placed bodies, and their box in the world frame, each body measured after it is moved |
| `kernel_crash_test()` | `kernel_internal` from a deliberate unwinding kernel panic; `operation_failed` without panicking when panics abort; `kernel_unavailable` without a kernel |

Error codes are stable snake_case names that MCP and CLI replies can carry:

| Code | Meaning |
| --- | --- |
| `invalid_params` | An argument is invalid or is refused by the kernel, including a name with an ASCII control character, which a STEP string cannot carry |
| `model_unreadable` | Not UTF-8 text, not an ISO 10303-21 exchange structure, a malformed solid, a malformed product structure (a cycle, a broken reference, nesting deeper than 32 combined occurrence/mapping levels, or an expansion past 100,000 placed bodies or its input-scaled work budget), or a placement that is not finite or moves a body more than 1 km from the origin |
| `model_unsupported_entity` | An entity or construct the reader does not support yet |
| `operation_failed` | The kernel could not complete an operation on valid input, or the crash test was refused because panics abort |
| `kernel_unavailable` | This build has no solid-body kernel (`wasm32` without `wasm-kernel`) |
| `kernel_internal` | The kernel panicked; the panic was caught |

## Qualification

### v0.62.0 follow-up

The release update passed the 100 geometry tests, 19 saved STEP cases,
standalone board STEP diagnostic and optional WebAssembly kernel compilation.
The app's 2,465 tests passed without rewriting 3D snapshots, and its hardware
board-rendering oracle passed. See the
[source fingerprints, raw results and replay limits](../../tools/performance/baselines/solidcraft-062/README.md).

### v0.61.0 consolidation

The unified release passed all 100 geometry tests and 19 saved STEP cases,
including the short-edge/zone-clearance regression and existing transform,
round-trip and refusal checks. The engine suite (3,680 tests) and app suite
(2,465 tests) passed, covering fill and model previews; committed 3D snapshots
were not rewritten. The WebAssembly kernel build also passed. The small saved
STEP replay and its limitations are recorded in
[the migration evidence](../../tools/performance/baselines/solidcraft-061/README.md).

### Initial qualification

At SolidCraft revision `73bdb6c`. This table records the initial native 3D/STEP
qualification, before the engine adopted the planar adapter. Its dependency counts
and engine boundary describe that earlier state; current planar qualification
follows below. Measured samples retain their stated scope.
Unless a target is named, runtime checks use Linux, not native Windows, macOS
or a browser runtime.

| Check | Required outcome or recorded measurement |
| --- | --- |
| Licences, from each crate's manifest | `solidcore`, `solidcore-ops`, `solidcore-step`, `solidcore-convert` and `solidcore-record` are Apache-2.0 (the `solidcore/` workspace licence). Their other dependencies (serde, serde_json, thiserror, log and their proc-macro crates) are MIT OR Apache-2.0, with `memchr` Unlicense OR MIT, `zmij` MIT and `unicode-ident` (MIT OR Apache-2.0) AND Unicode-3.0. |
| `cargo deny --locked check licenses sources bans` (cargo-deny 0.20.2, `deny.toml` unchanged) | bans ok, licenses ok, sources ok |
| Packages introduced by the initial kernel qualification | `pcbcraft-geometry`, `solidcore-ops`, `solidcore-step`; no new crates.io package |
| Dependency closure of `pcbcraft-geometry` | 20 packages |
| Dependency closure of `pcbcraft-engine` | no `solidcore` crate |
| Round trip of a synthetic block written by the kernel as AP242 and read back | bounding box within 1 µm, name kept |
| Two bodies in one part | both read back by name, in the order written |
| A surface model listing its closed shells out of entity order, beside an open shell | the shells read back in ascending entity-number order |
| Body names with an apostrophe, a backslash, non-ASCII characters and leading or trailing spaces | read back unchanged |
| An empty body name; part names `board.STEP`, `board.stp.STEP`, `board.step.stp`, `.step`, blank | the body reads back with its part's name; the part name loses its trailing `.step` suffixes and then its trailing `.stp` suffixes (any case), so `board.step.stp` becomes `board.step`; a part name left empty or blank is written as `Part` |
| 1 mm blocks touching each end of the coordinate range (±`MAX_LENGTH_NM`) | accepted, box read back exactly; one nanometre past either end refused |
| Writing the same bodies twice | identical bytes, with an empty time stamp in the header |
| The crate on `wasm32-wasip1` (no kernel) | making, reading and the crash test give `kernel_unavailable`; refused arguments keep `invalid_params` and `model_unreadable` |
| Browser-target `cargo check` of `pcbcraft-geometry`, without default features and repeated with `--features wasm-kernel` | The conditional `web` job requires both checks to pass when it runs. This is a requirement, not a recorded result; neither check links or executes a browser module. |
| Deliberate kernel panic, and a panic outside the kernel's own guard, in an unwinding build | `kernel_internal`; the kernel keeps working |
| A kernel failure while making a body's STEP record (injected: no valid body fails there) | a caught kernel panic stays `kernel_internal`; a record the kernel refuses is `operation_failed` |
| Non-UTF-8 bytes, text that is not STEP, an empty file | `model_unreadable` |
| A solid whose surfaces use an unsupported entity, beside a valid solid | that solid refused with `model_unsupported_entity`, its own entity number and the surface's name; the other read and placed |
| Non-positive sizes, coordinates out of range, names with control characters, nothing to write | `invalid_params` |
| A transform that flattens, an axis that is not finite, a move out of range | `invalid_params` |
| A file placing a part exactly 1 km out, and 1 nm further | read; `model_unreadable` |
| Thirteen synthetic STEP fixtures, read, written as one part of placed bodies and read again | every bounding box within 1 µm of the box worked out from the generator's dimensions |
| Inch and metre units | converted to nanometres within 1 µm |
| A part used twice, turned a quarter the second time | one body, two placements |
| A translated child under a quarter-turned parent; mapped descendants under a rotated/translated parent | child-local transforms apply before inherited world transforms; placement matrices and placed-body boxes match analytic expectations |
| A mapped solid with origin at x=5 mm and a quarter-turned target | the map origin lands at target zero; its inverse applies before the target and the world box matches the independent fixture oracle |
| Two placed surface models sharing one closed shell, each beside its own open shell | three bodies, four placements: the shell placed by each model, nothing left at the origin |
| A small mapped-item tree that would place a block 2^20 times; exactly 100,000 placements; 100,001 | `model_unreadable` before anything is expanded; read; `model_unreadable` |
| An expansion at its input-scaled work budget (1,233,000 steps for the synthetic file), and of one more | read; `model_unreadable` |
| 2^16 mapped placements, with no other relationship and with 10,000 unrelated relationships; 1,024 placements and 1,000 relationships at their 2,211,000-step budget, and one more | read; `model_unreadable` before anything is expanded; read; `model_unreadable` |
| Repeated mapped items with duplicate plain links to their target's companion | the companion list is counted once per target; placements keep their multiplicity and full link-scan charges retain the exact 2,173,000-step work boundary and first refusal |
| 50,000 mapped uses and 50,000 related links, below the placement cap but over the work budget | `model_unreadable` with the work-budget reason; pre-count companion iterations do not multiply by the uses |
| Alternating mapped targets and plain relationship companions at 32 and 33 levels; a 2,048-level acyclic route | read; `model_unreadable` from pre-count before dependency expansion; `model_unreadable` |
| A shared mixed tail cached shallowly then reached deeper; combined occurrence/mapping paths | accepted at combined depth 32; `model_unreadable` at 33 |
| 1,000 distinct products with the writer's two representations and two relationships per part, sharing one synthetic B-rep | one body in 1,000 placements; a small reader regression, not the body-heavy board measurement |
| Fixture construction and reader payloads with LF and CRLF endings | the intended records are inserted; identical counts and world boxes |
| A surface model of 20,000 empty closed shells beside the block, both placed 32,768 times through mapped items | read in under 30 s: one body, 32,768 placements, the model refused |
| Original qualification sample: 500 part instances of 16 pins, each part instance its own product (8,500 bodies, 21.1 MB) | read without error or refused item in 406 s, peak resident memory 944 MiB (debug build, Linux); historical measurement, not a timing bound |

The automated checks are the unit tests in `crates/geometry/src/` and
the integration tests in `crates/geometry/tests/`.
The [placement-order review evidence](../../tools/performance/baselines/issue387-review/README.md)
retains the three before-fix failures, dependency/source audit and bounded board smoke.

### STEP fixtures

`crates/geometry/tests/fixtures/step` holds the qualification set, 113,540 bytes including `expected.json`
of STEP text written by `scripts/generate-step-fixtures.py` from the geometry and
topology structures of ISO 10303-42 and the product and assembly structures of
ISO 10303-41, -43 and -44, with no CAD system involved. Running the script again
gives the same files.

| File | What it tries |
| --- | --- |
| `box.step` | A block away from the origin (AP214) |
| `cylinder.step` | A cylinder whose side is one face closed by a seam edge |
| `cylinder_x_axis_ap203.step` | A cylinder along x whose side is bounded by its two circles alone, no seam (AP203) |
| `hole_plate.step` | A 1.6 mm plate with four 3.2 mm holes and one 10 mm hole |
| `assembly.step` | A board and a part, each its own product, placed by an assembly |
| `assembly_shared_part_turned.step` | One part placed twice, the second time turned a quarter about z |
| `assembly_nested_rotated.step` | A translated child inside a quarter-turned parent |
| `mapped_offset_origin.step` | A non-zero representation-map origin placed at a rotated target |
| `assembly_mapped_rotated.step` | A mapped translation inside a rotated and translated parent |
| `box_inch.step` | A block in inches |
| `assembly_inch.step` | The board-and-part assembly in inches |
| `y_up.step` | A board placed with its thickness along y, as y-up systems write it (AP242) |
| `box_metre.step` | A block in metres |

`expected.json` beside them records, for each file, its unit, how many bodies
and placements it holds and the box of the placed bodies in nanometres. The
boxes are worked out by the generator from the dimensions it writes, not
measured by a kernel, so the same file gates any later kernel bump or swap. The
tolerance, 1 µm, is stored in the same file.

### Board-sized read

`crates/geometry/tests/step_board.rs`, adapted from SolidCraft's board fixture,
builds and reads a board whose part instances are each their own product with a
package and its own pins: a body-heavy import case with no shared parts. By default it
builds 2 part instances of 16 pins so a debug test run takes a few seconds. The
figures above are the original Linux debug measurement at the full size, not a
claim that every read has the same time or memory cost:

```sh
PCBCRAFT_STEP_BOARD_PART_INSTANCES=500 PCBCRAFT_STEP_BOARD_PINS=16 \
    cargo test -p pcbcraft-geometry --test step_board
```

For this measured debug-board workload, nearly all read time was the kernel
building bodies from their records (about 50 ms a body); parsing the file and
walking its assembly took well under a second. Release-build read times have
not been measured.

The kernel crates are Apache-2.0 only, unlike the rest of SolidCraft (MIT OR
Apache-2.0). Apache-2.0 is on the `deny.toml` allow list, so no exception is
needed. `solidcore`'s `NOTICE` is kept unchanged in
[`crates/geometry/SOLIDCORE-NOTICE`](../../crates/geometry/SOLIDCORE-NOTICE).
Apache-2.0 requires it to accompany distributed builds, so the release notices
file listed under [Dependencies](../../ATTRIBUTION.md#dependencies) must include it.

## Known limits and open work

- **Experimental API.** The `solidcore` README calls its API experimental. The
  kernel stays behind this crate, and each pin bump re-runs the qualification.
- **Not on crates.io.** `solidcore-step`, `solidcore-ops` and `solidcore-convert`
  are marked `publish = false`, and `solidcore-record` is unpublished, so the git
  pin is the only source today.
- **Reader coverage.** `read_step` refuses a solid when an edge has no
  closed-form parameter curve on its surface; the kernel can make those curves
  but is not asked to yet. `read_step_preview`, used by model import and the 3D
  views, fits them with straight segments within the accuracy the file states. It
  stops at 1,024 segments per edge, so a curved edge is still refused when that
  accuracy is very fine: a 2 mm pin cut at 30° is read at 10 nm and refused at 1 nm.
  `read_step_bounded`, used by the temporary STEP reference, fits them the same
  way and also refuses body and surface geometry it recognizes but can't decode,
  such as tessellated and extruded solids; the other two readers leave those out
  without listing them. Names of assembly occurrences and colours are not
  read yet, and the writer writes no colours.
- **Assembly size.** A STEP file whose assembly places more than 100,000 bodies,
  exceeds its work budget, or nests deeper than 32 combined occurrence/mapping
  levels, is refused as a whole. The work budget is 1,000,000 steps plus 1,000
  steps per parsed STEP entity, independent of line endings or repeated item
  references in one entity. The input allowance admits ordinary flat products
  while bounding work amplification linearly in the input entity count; the
  placement limit remains independent. A step is each part visited, each representation it
  reaches, each representation walked and each of its items, and each
  representation relationship in the file once for each mapped item walked and
  once for each representation a part reaches (the expansion scans every
  relationship then). All those scans count, including unrelated links; the
  high placement ceiling does not promise acceptance of every assembly below it.
  The reader counts the expansion from the product graph and checks the actual
  mixed-edge depth, including cached tails reached deeper, before it expands anything, so a small file that would place a body millions
  of times through mapped items, or make the expansion scan thousands of
  relationships for each of them, is refused without being expanded. Which
  bodies an item gives (a surface model can give one per closed shell) is
  worked out once for each item, not again at each of its placements. A large
  board exported with one body for each pin can come near the 100,000-body
  figure. The original measured board needed about 110 KiB for each placed body
  (944 MiB for 8,500); extrapolating that same construction to 100,000 bodies
  gives around 11 GB. This is not a measured limit or a scaling law for other
  files; shared geometry and body complexity change the cost.
- **Writing assemblies.** `write_step` writes one part. A placed read is written
  as one body per placement, so a part used twice is written twice.
  `write_step_assembly` writes a product structure one level deep; nested
  sub-assemblies are not written.
- **Qualification set.** The fixtures cover planes, cylinders, holes, assemblies
  and three units. Cones, spheres, tori, B-spline surfaces, mapped items and
  bodies with voids are read by the kernel but not in the set yet.
- **Browser 3D and STEP.** The editor uses the planar adapter for zone fill.
  Trunk builds `apps/pcbcraft-step` separately with `wasm-kernel` and an
  8 MiB stack. The preview worker imports that module on demand after
  publishing the bare board. A kernel trap can abort a Wasm call, so the
  editor discards the failed worker and retains the bare board. The
  `roundtrip` example exercises STEP export, preview import and a bounding
  box comparison in a Wasm runtime. A single cuboid does not establish a
  safe stack bound for arbitrary assemblies.
- **Input size.** `read_step` takes the whole STEP text in memory and has no size
  limit; its bodies and refusals grow with the file. The caller (the later STEP
  import command) bounds the input.
- **Size.** A probe outside this workspace measured about 9.5 MB added to a
  native release binary for a full kernel round trip. For the browser, measure the separate
  `pcbcraft-step_bg.wasm` asset under the intended optimization settings.
- **Body distance.** `pcbcraft_geometry::distance::minimum` takes two already
  placed bodies in board nanometres. `against_reference` pairs a board and
  its component occurrences with one read-only reference. Pass missing or
  unsupported entries explicitly, including partial STEP imports. Use the
  accepted occurrence transform once, not the display camera transform.
  Constructed cuboids under signed axis permutations and translation have
  analytic separation, contact or penetration and a closest pair. Other
  bodies (including STEP imports and drilled boards) return estimates only:
  10 µm chord meshes, triangle features and solid-angle containment for closed,
  oriented shells. Sheet or inconsistent shell inputs cannot establish solid
  containment. Above two million triangle pairs per query the estimate is
  refused. Run these synchronous queries off the UI thread. Neither a mesh
  estimate nor an error certifies clearance. This adds no viewer or rule UI.

## Planar adapter for zone fill

The planar adapter introduced for #232 uses SolidCore profiles for material and holes. `planar::Regions` holds immutable material regions and holes behind
an opaque API. Input polygons and circle diameters use integer nanometres,
including odd diameters with half-nanometre radii. Derived lines, arcs and
free-form intersections retain their kernel precision through repeated operations;
there is no intermediate integer polygon or project-file encoding.

The adapter exposes Union, Difference and Intersection, in-plane offsets with
round corners, analytic area with a numerical error bound, individual islands
and point containment. An on-boundary/uncertain point remains `None`, rather than
becoming a positive connectivity claim. Polygon callers supply simple outlines;
zone authoring already validates crossings. The constructor normalizes winding
and rejects repeated, degenerate, oversized or out-of-range input. Derived output
also obeys the kernel's 8,192-segment Boolean profile budget and PCBcraft's
coordinate limit. Independently enclosed and separated loops can be assembled
into one face with up to 32,768 segments in total. The kernel still validates each
loop, and worker transport and display meshing retain their own bounds.

SolidCore Boolean call recipes adapt `solidcore-ops/src/prism.rs` at the pin, using the
kernel's own profile conversion, planar-face construction, Boolean and region
reader. Each operation owns a fresh kernel and temporary bodies; it does not
use or configure the process-global ops session, so planar calculation cannot
change a later STEP operation's fix flags. Regions are joined in balanced rounds,
with each region's own holes removed before joining separate material islands.
The adapter also clips line and circle boundaries directly in two dimensions as described below.

For copper pours, the adapter intersects line and circular-arc segments with Cavalier
Contours, splits them at crossings and uses material membership on either side to
select the boundary of the result. A spatial index limits which cutter boundaries
must be intersected. Subtracting the union of clearance cuts in one operation
avoids repeatedly building and copying a solid body for the entire plane.
The adapter checks loop closure, ownership and work limits before accepting a
result. The solid kernel handles free-form curves and cases where the planar
operation cannot establish the topology. Display triangles remain separate from
the geometry used for clearance, connectivity and fabrication.

Each immutable region value retains its prepared operand, including already
constructed Boolean/union output. Clones share that disposable cache; separate
worker payloads contain only analytic profiles and prepare their own operands.
Repeated thermal/contact queries use the kernel's independent-body copy API,
rather than repeatedly rebuilding and subtracting the same holes. A mutex
protects copy-time geometry memos; Boolean and meshing work runs on the owned
copy after releasing it. An interrupted copy makes that operand unavailable,
while an independently decoded source remains usable. The cache follows the
derived value's lifetime, has no project/history reference and is excluded from
equality, diagnostics and serialization.

The pinned ops wrapper fails when a successful Boolean leaves no faces because
its public face query refuses an empty list. The adapter walks the completed
result's topology first and returns empty material only when that walk proves
there are no faces. It propagates failures from the Boolean and topology walk;
it does not translate status 1001 or a generic kernel refusal into an empty fill.
Tests cover identical/covering subtraction and disjoint/boundary-only intersection,
as well as normal holes and split material.

The same planar tests run natively and in the existing WASI CI job. WebAssembly
builds require `wasm-kernel` for 3D and STEP. Native unwinding panics are caught by
the shared guard. A browser `panic=abort` trap cannot be caught by Rust's guard,
and stack exhaustion is not certified here. Fill-job integration isolates browser
exceptions in a disposable worker and revokes obsolete authority as described below.

The engine retains analytic material through clearance, thermal and priority
operations, adds a 2 nm outward reserve to physical clearances, and publishes
only complete source-keyed results. Both profile and B-rep tolerances are set
explicitly to PCB scale. Tests sample nanometre boundaries around a rounded
clearance and check that requested forbidden material does not intersect fill;
this is a scoped numerical qualification rather than a proof over all inputs.
The mesher produces display-only triangles, rejecting capped, refused, lenient
or over-tolerance results. Copper predicates do not use these triangles.

Native fill runs on the bounded snapshot pool and samples cancellation between
kernel calls. Browser fill and analytic zone diagnostics run in disposable
same-build Web Workers. Startup errors, traps and a 30-second timeout retire the
worker; cancellation terminates it immediately. The foreground validates the
request fingerprint, geometry and display indices before publishing into the
captured source slot. Source/session/view authority separately rejects obsolete
completion. Native unwinding uses the existing guard; no hard native kernel-call
timeout or process isolation is claimed. Gerber output (#233) reads the same
authoritative fill through `Regions::boundaries`, which reports each boundary as
exact lines and circular arcs in nanometres without exposing kernel types. See the [zone guide](../pcb/copper-zone-outlines.md)
for the supported board/rule/connection behavior.
