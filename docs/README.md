# Documentation

Start with a task below, then use the references for the area you are changing.
The [capability inventory](capabilities.md) records implemented support and limits;
design pages also contain planned behavior. Their scope and version notes matter
when deciding what the current application supports.

See [Build the documentation book](book/README.md) to preview the searchable
user and developer guides locally.

## Start here

| Task | Reading path |
| --- | --- |
| Try the application | [Quickstart](quickstart.md) → [Dual LED editing example](../examples/flasher.md) → [Editor guide](editor-guide.md) |
| Simulate a circuit | [Simulate a schematic](schematic/simulation.md) · [Simulation library](../libraries/simulation/README.md) |
| Edit a PCB | [PCB layout workflow](pcb-layout-workflow.md) and [Editor guide](editor-guide.md), with current limits in [Capabilities](capabilities.md) |
| Check a board or write outputs in CI | [Checks and outputs from the command line](automation/command-line-checks.md) |
| Merge two edited copies of a project, from Git or by hand | [Merge two copies of a project](automation/command-line-merge.md) |
| Connect an AI agent | [Assistant and MCP](mcp.md) ([paged inspection](mcp.md#inspecting-large-projects)) · [Headless MCP](automation/headless-mcp.md) · [Cancellable design checks](mcp.md#design-check-progress-and-cancellation) · [UI automation](automation/ui-automation.md) |
| Share a schematic as a PDF | [Schematic PDF](manufacturing/schematic-pdf.md) |
| Review or export manufacturing files | [Fabrication drill files](manufacturing/drill-files.md) · [Bare-board test netlist](manufacturing/test-netlist.md) · [IPC-2581 export](manufacturing/ipc-2581.md) · [Generate files or review a ZIP through MCP](manufacturing/fabrication-mcp.md) · [Check a package's connectivity against the schematic](manufacturing/fabrication-mcp.md#check-connectivity-against-the-schematic) · [Fabrication drawing](manufacturing/fabrication-drawing.md) · [Assembly drawings](manufacturing/assembly-drawings.md) · [DXF export](manufacturing/dxf-export.md) · [Check against a fabrication profile](manufacturing/fabrication-profile-check.md) |
| Contribute code or documentation | [Contributing](../CONTRIBUTING.md), [agent instructions](../AGENTS.md) and [Vision](../VISION.md) |
| Change project data or library formats | [Native project storage](formats/native-project-storage.md), then the applicable [format reference](#reference-and-formats) |
| Measure a changed interaction or engine path | [Performance testing](testing/performance-testing.md), [coverage](testing/performance-coverage.md) and the applicable saved workload |

Agents working on the repository should read [AGENTS.md](../AGENTS.md),
[VISION.md](../VISION.md), [README.md](../README.md),
[ATTRIBUTION.md](../ATTRIBUTION.md) and [deny.toml](../deny.toml) before selecting
the relevant area contract. [CONTRIBUTING.md](../CONTRIBUTING.md) describes code
ownership and change-appropriate checks. Inspect current code and linked issues
before treating an older plan as implemented behavior.

## Browse by topic

- [Schematic](schematic/) and [PCB layout](pcb/)
- [Libraries](libraries/) and [manufacturing](manufacturing/)
- [Automation and MCP](automation/)
- [File formats and data contracts](formats/) and [JSON schemas](schemas/)
- [Architecture and design plans](design/), [RFCs](RFC/) and [testing](testing/)

## Editing and libraries

| Topic | Guides |
| --- | --- |
| Tools, shortcuts, views and project files | [Editor guide](editor-guide.md) · [Schematic keyboard shortcuts](schematic/keyboard-shortcuts.md) · [Board keyboard shortcuts](pcb/board-keyboard-shortcuts.md) · [Library editor keyboard shortcuts](libraries/library-editor-keyboard-shortcuts.md) |
| Net names, labels and power symbols | [Named nets and power symbols](schematic/net-labels.md) |
| Sheet hierarchy and interfaces | [Hierarchical sheets](schematic/hierarchical-sheets.md) |
| Show the other pages of a signal beside its labels | [Page references](schematic/page-references.md) |
| Review reference designators | [Schematic annotation preview](schematic/annotation.md) |
| Selection exchange and reuse | [Copy and paste](schematic/clipboard.md) · [Reusable schematic blocks](schematic/reusable-blocks.md) |
| Follow a supply through converters to its loads | [Power tree](schematic/power-tree.md) |
| Part voltage ratings against net voltages | [Voltage ratings](schematic/voltage-ratings.md) |
| Accept an ERC finding with a reason | [Waived ERC findings](schematic/erc-waivers.md) |
| Intentional unused connections | [No-connect markers](schematic/no-connect-markers.md) · [ERC pin-type conflict table](schematic/erc-pin-conflict-table.md) |
| Redraw selected wires around obstacles | [Wire cleanup](schematic/wire-cleanup.md) |
| Line up or space out symbols with their wiring | [Align and distribute symbols](schematic/align-distribute.md) |
| Find and replace text across sheets | [Find and replace text](schematic/find-and-replace.md) |
| Add a wire and a label to many pins of a part | [Label pins](schematic/label-pins.md) |
| Swap two equivalent units of a part | [Swap units](schematic/swap-units.md) |
| Move reference and value text clear of parts and wires | [Place symbol fields](schematic/place-fields.md) |
| Free text on sheets | [Text notes](schematic/sheet-text.md), [document text expressions](schematic/text-expressions.md) |
| Lines and rectangles on sheets | [Sheet drawings](schematic/sheet-graphics.md) |
| DC, AC and transient analysis on the schematic | [Simulate a schematic](schematic/simulation.md) |
| Schematic-to-board review and airwires | [Single-board updates](pcb/single-board-update.md) · [Accepted board connections](pcb/board-ratsnest.md) |
| Inspect individual pins and pads | [Per-view inspection selection](schematic/pin-pad-selection.md) |
| Explicit via nets | [Placement, Properties and storage](pcb/via-net-assignments.md) · [Track current capacity](pcb/track-capacity.md) · [DC voltage drop](pcb/voltage-drop.md) |
| Group stitching vias and remove them together | [Stitch groups](pcb/stitch-groups.md) |
| Tented, plugged or filled vias | [Via protection](pcb/via-protection.md): Properties, `pcb.set_via_protection`, mask openings and the fabrication schedule |
| Choose test points for nets | [Choose test points](pcb/test-points.md) |
| QR codes on silkscreen | [QR codes](pcb/qr-codes.md) |
| Routed length per net, between two pads or through series parts | [Route length](pcb/route-length.md) · [Signal paths](pcb/route-length.md#signal-paths-through-series-parts) |
| Remove detours and needless corners from routes | [Straighten tracks](pcb/straighten-tracks.md) |
| Return necked tracks to their preferred width where it fits | [Widen necked tracks](pcb/widen-necks.md) |
| Lengthen a net with a meander on one segment | [Length tuning](pcb/length-tuning.md) |
| Lengthen a differential pair, both tracks together | [Length tuning: differential pairs](pcb/length-tuning.md#differential-pairs) |
| Add a meander from the canvas with the pointer | [Length tuning: Tune length tool](pcb/length-tuning.md#tune-length-tool) |
| Route both tracks of a differential pair along one centerline | [Differential pairs](pcb/route-planning.md#differential-pairs) |
| Route a differential pair alongside another net | [Track group walkthrough and practice board](pcb/track-group-spacing.md) |
| Outer-layer trace impedance, effective Dk and delay | [Impedance estimate](pcb/impedance.md) · [Solder mask entries](pcb/board-materials.md#solder-mask-entries) |
| Review routed copper for detours, loops and avoidable vias | [Route quality report](pcb/route-quality.md) |
| Read board size, hole and part counts and smallest features for a quote | [Board statistics](pcb/board-statistics.md) |
| Estimate what the assembled board weighs | [Board mass](pcb/board-mass.md) |
| Round track and differential-pair corners into arcs | [Round track corners](pcb/round-corners.md) |
| Leave review comments on parts, nets and tracks | [Review comments](review-comments.md) |
| Select every object like one, such as vias of one size | [Select objects that match](pcb/select-matching.md) |
| Remove one routed arm | [Unroute one connection](pcb/unroute.md#unroute-one-connection) |
| Connect pads to inner-layer planes | [Fan out pads to planes](pcb/fanout.md#fan-out-pads-to-planes) |
| Switch between saved layer views of a board | [View presets](pcb/view-presets.md) |
| Space footprints or protect placed copper | [Set-pitch distribution](pcb/set-pitch-distribution.md) · [PCB locks](pcb/locks.md) |
| Align footprints to one that stays fixed | [Align to a reference footprint](pcb/align-to-reference-footprint.md) |
| Place footprints around a circle | [Arrange footprints on a circle](pcb/arrange-on-circle.md) |
| Place a footprint by a dimension's value | [Placement dimensions](pcb/placement-dimensions.md) |
| Find copies of a placed block | [Match repeated blocks](pcb/match-repeated-blocks.md) |
| Move reference text off neighbouring pads | [Tidy reference text](pcb/tidy-reference-text.md) |
| Resize, restyle or hide the reference text of several footprints | [Edit the reference text of several footprints](pcb/bulk-reference-text.md) |
| Check retained reference copper under a track | [Reference copper check](pcb/reference-copper-check.md) · [Board reference planes](pcb/reference-planes.md) |
| Import SVG or DXF artwork or a board outline | [Artwork import](pcb/artwork-import.md) |
| Copper-zone outline authoring | [Zone drawing, editing and storage](pcb/copper-zone-outlines.md) |
| Board rules and materials | [Board rules](pcb/board-rules.md) · [Scoped design rules](pcb/design-rules.md) · [Reuse rules on another project](formats/rule-sets.md) · [Decoupling distance](pcb/decoupling.md) · [Materials and dielectric construction](pcb/board-materials.md) |
| Board design check findings | [Read rule IDs, sources and measurements](pcb/drc-findings.md) · [Waive a finding, stale waivers and commands](pcb/waivers.md) |
| Create classes, assign nets and inspect effective rules | [Shared net-class editor](pcb/net-class-editor.md) |
| Parts, sources and definition editing | [Native library sources](libraries/native-library-sources.md) · [Parts Library workspace](libraries/library-workspace.md) · [Properties and library editors](libraries/properties-and-library-editors.md) |
| Included and example definitions | [Bundled symbol libraries](libraries/builtin-symbol-libraries.md) · [Symbol libraries](libraries/symbol-library.md) · [Starter footprints](libraries/footprint-library.md) · [Native-parts example](../examples/native-parts/README.md) · [Simulation library](../libraries/simulation/README.md) |

## Reference and formats

These pages describe contracts and implemented slices. Check each document's
supported versions and deferred work before extending a format or consumer.

| Area | References |
| --- | --- |
| Native files and compatibility | [Project storage](formats/native-project-storage.md) · [Saved-version history](formats/native-project-storage.md#local-history-of-saved-versions) · [Reading a saved project](formats/reading-native-projects.md) · [Optional single-board foundation](formats/single-board-storage.md) · [Single-use sheet occurrences](formats/sheet-occurrence-storage.md) |
| Persistent net records and differential pairs | [Sparse net registry](formats/net-registry-storage.md) |
| Length-matching groups | [Board-scoped groups, commands and storage](formats/matching-groups.md) · [evaluation against routed lengths](formats/matching-groups.md#evaluating-groups) · [Matching groups window](pcb/net-class-editor.md#matching-groups) |
| KiCad interchange | [Schematic import](schematic/kicad-import.md) · [Symbol libraries](libraries/kicad-symbol-libraries.md): reader and per-symbol conversion, without UI |
| Altium interchange | [Import one ASCII schematic](altium-import.md) · [Altium ASCII reader](formats/altium-ascii-reader.md): schematic record framing, limits, property value decoders, inventory, single-sheet net membership, loss reporting and a synthetic size benchmark |
| EasyEDA Pro interchange | [Overview](formats/easyeda-pro-interchange.md) · [EasyEDA Pro board and schematic reader and import](formats/easyeda-pro-reader.md): `.epru`/`.epro2` framing, supported board/footprint and schematic conversion, reported omissions and refusals · [Board export](formats/easyeda-pro-export.md): `pcb.export_easyeda_pro` and `pcbcraft-cli export-easyeda` |
| EasyEDA Pro schematic export | [Schematic export, observed format and unverified areas](formats/easyeda-pro-schematic-export.md) |
| Specctra interchange | [DSN export for external autorouters](formats/specctra-dsn-export.md) |
| IDF interchange | [IDF 3.0 board and library export for mechanical tools](formats/idf-export.md) |
| Netlist export | [JSON netlist format](formats/netlist-format.md) · [Schema, format 1](schemas/netlist-v1.schema.json) · [Schema, format 2 (board)](schemas/netlist-v2.schema.json) |
| Physical stack exchange | [IPC-2581 stack-only commands, mappings and qualification limits](stackup-ipc2581.md) |
| Schematic document output | [Schematic PDF](manufacturing/schematic-pdf.md) |
| Object identities | [Identity inventory](formats/object-identity.md) |
| Object queries | [Syntax, diagnostics, and read-only board copper evaluation](design/object-queries.md), without UI |
| Board revision comparison | [Compare two versions of a board](pcb/board-object-diff.md) in PCB Layout or over headless MCP |
| Pin/pad correspondence | [Complete counterparts and unavailable states](formats/pin-pad-correspondence.md) |
| Dimensional net classes | [Catalog and resolver](formats/net-classes.md) · [Assignments and topology reconciliation](formats/net-class-assignments.md) · [Routing and checking consumers](formats/net-class-consumers.md) · [Authored electrical intent](formats/electrical-intent.md) |
| Insulation spacing tables | [User-supplied spacing tables](formats/spacing-tables.md) |
| Rule sets | [Portable board rules, net classes and design rules](formats/rule-sets.md) · [Rule set schema](schemas/rule-set.schema.json) · [Template schema](schemas/rule-template-v1.schema.json) |
| Part groups | [Catalog, membership and storage](formats/part-groups.md) |
| Library records | [Symbol schema](libraries/symbol-schema.md) · [Footprint and placement schema](libraries/footprint-schema.md) · [Parts, categories and manufacturer records](libraries/part-schema.md), with [format-5 descriptive metadata](libraries/part-schema.md#descriptive-metadata-and-search) · [Machine-readable schemas](schemas/) |
| Typed quantities | [Quantities and units](formats/quantity-units.md) |
| Fabrication process profiles | [Portable fabrication profile document](formats/fabrication-profiles.md) · [Check a board against one](manufacturing/fabrication-profile-check.md) |
| Cross-sheet clipboard | [Hierarchical clipboard contract](formats/hierarchical-clipboard-contract.md) |
| Shared geometry | [Snapshot copper queries](pcb/copper-clearance-query.md) · [Exact circular copper records](pcb/circular-copper-records.md) · [Straight via teardrop records](pcb/teardrop-records.md) · [Walkaround route planning](pcb/route-planning.md) · [Circular guide and radius routing](pcb/radius-routing.md) |
| Planar regions, solid bodies and STEP | [Geometry kernel and STEP library](design/geometry-kernel.md) · [3D model records, bindings and frames](design/3d-model-records.md) (proposed) · [Model record schema](schemas/model-v1.schema.json) |
| 3D board views | [Net Inspector, layer opacity, named views and headless PNG snapshots](pcb/board-3d-view.md) |
| Board assembly STEP | [Board and placed part models as one STEP assembly from the editor, CLI and MCP](pcb/step-export.md) |
| Shared interface toolkit | [Craft UI migration and current pin](design/shared-ui-migration.md) |
| Automation contracts | [MCP command API and errors](automation/command-api.md) · [Part commands](automation/part-commands.md) · [Board and connectivity commands](automation/board-commands.md) · [Craft control protocol](../crates/craft-control/README.md) |

## Architecture and plans

[Continuous integration](testing/continuous-integration.md) describes quick PR feedback,
approval and affected native checks, deferred platform coverage and build caches.
[Desktop builds and releases](testing/desktop-builds-and-releases.md) and
[Releasing PCBcraft](releasing.md) cover nightly downloads and the release
checklist.

These documents explain design decisions and staged work. Several combine
delivered foundations with proposed extensions; they do not establish feature
availability by themselves.

| Topic | Documents and scope |
| --- | --- |
| PCB hosting and physical representation | [Board workspace plan](design/board-workspace-plan.md) · [PCB representation and shared rules](design/pcb-representation.md) · [PCB layout design plan](design/pcb-layout-gaps.md) |
| Library/provider architecture | [Library sources model](design/library-sources.md); native source behavior is documented in the guide above |
| Component model libraries | [Standard packages, community libraries and manufacturer generators](design/library-sources.md#component-model-libraries), including proposed Git delivery |
| Team catalog and supplier data | [Read-only team catalog and provider records](design/team-catalog.md), a proposal for [#94](https://github.com/tangency-labs/pcbcraft/issues/94) |
| Net identity policy | [Persistent net identity](design/net-identity.md), including broader multiboard requirements |
| Earlier net-registry rollout | [Path to the registry](design/net-registry-path.md), retained as a planning record; implemented slices are linked under Reference and formats |
| Sheet paper, title blocks and parameters | [Sheet frames, parameters and templates](design/sheet-frames-and-parameters.md), a proposal for [#46](https://github.com/tangency-labs/pcbcraft/issues/46) |
| Parametric board (RFC, proposal) | [Parametric board RFC](RFC/parametric-board.md): first the board published to SolidCraft and refreshed in place in an assembly, then outlines linked over the Craft bridge, board parameters, parts held to edges and the update that carries their copper, for [#70](https://github.com/tangency-labs/pcbcraft/issues/70), [#86](https://github.com/tangency-labs/pcbcraft/issues/86) and [#153](https://github.com/tangency-labs/pcbcraft/issues/153) |
| Plugins on the shared Craft host (RFC, proposal) | [Plugin host RFC](RFC/plugin-host.md): the phase 1 design for [#100](https://github.com/tangency-labs/pcbcraft/issues/100), mapping SolidCraft's `craft-plugin` runtime onto PCBCraft's commands, session and Undo history, with the adapter boundary, first capabilities, dependency plan and PR order |
| Desktop app embedding (RFC, proposal) | [Desktop embedding RFC](RFC/desktop-embedding.md): PCBcraft host/guest boundaries, upstream protocol gaps, lifecycle and staged acceptance for [#1264](https://github.com/tangency-labs/pcbcraft/issues/1264) |
| Future multiboard and reusable circuits | [Overview](design/multiboard-and-sheet-instances.md) · [Circuit definitions and instances](design/circuit-instances.md) · [Storage and migration](design/multiboard-storage.md) · [Assembly and outputs](design/multiboard-assembly-and-outputs.md) |

## Verification and history

| Topic | Documents and scope |
| --- | --- |
| Schematic-to-board regression | [Single-board forward-update acceptance](testing/single-board-forward-acceptance.md); automated coverage, separate from owner-manual acceptance |
| Measurement method and limits | [Performance testing](testing/performance-testing.md) · [Coverage record](testing/performance-coverage.md) |
| Experimental desktop embedding | [Isolated compatibility probe](testing/embedding-probe.md): build the pinned upstream mock apps and GPU tests with PCBcraft's renderer patches; no editor integration |
| Experimental pane contributions | [Hosted pane adapter](testing/hosted-pane-adapter.md): opt-in editor pane, shared View-ribbon action, bounded provider messages and named UI controls; original mock backend |
| Experimental cross-process panes | [Cross-process pane experiment](testing/cross-process-pane.md): MockCAE in PCBcraft and the PCBcraft editor in MockCAD |
| Recorded baseline | [Initial performance baseline](testing/performance-baseline.md), with its original environment and revision |
| Via displacement and connected drag measurements | [Saved #248 fixtures, matched native replay and results](../tools/performance/baselines/issue248/README.md) |
| Releases and attribution | [Changelog](../CHANGELOG.md) · [Third-party notices](../ATTRIBUTION.md) |
| Source-boundary history | [November 7 layer-shortcut search](source-boundaries/2026-11-07-layer-shortcut-search.md); apply the current [source rules](../AGENTS.md#license-and-sources-the-rule-that-cant-be-undone) and task-specific resolution records |

The [MVP acceptance issue](https://github.com/tangency-labs/pcbcraft/issues/96)
and [milestone](https://github.com/tangency-labs/pcbcraft/milestone/1) track the
shareable preview. The [workflow index](https://github.com/tangency-labs/pcbcraft/issues/89)
also covers later work; implementation tasks and their dependencies live in GitHub.
