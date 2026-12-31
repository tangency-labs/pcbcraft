# RFC: Desktop app embedding

| | |
| --- | --- |
| Status | Draft, open for comment. Prototype directions are MockCAE in PCBcraft and PCBcraft in MockCAD. |
| Started | 2026-12-11 |
| Owner | @travle1 |
| Tracking | [#1264](https://github.com/tangency-labs/pcbcraft/issues/1264) |
| Related contracts | [#70: Craft Bridge](https://github.com/tangency-labs/pcbcraft/issues/70), [parametric board RFC](parametric-board.md), [board workspace ownership](../design/board-workspace-plan.md#project-and-view-ownership) |

## 1. Proposed behavior

Open SolidCraft or FieldCraft in a PCBcraft pane, and let another Craft app
host the PCBcraft editor. Each guest runs in its own process and retains its
own authored documents, commands, history and saves. PCBcraft remains usable
without either peer installed. This proposal adds optional desktop composition
to the independent-application direction in [VISION.md](../../VISION.md).

The first user workflow is editing a housing or fixture beside a board. A later
linked workflow publishes a board into a SolidCraft assembly, preserves references
when the board changes, and previews mechanical proposals before applying their
effect to the PCB. FieldCraft integration follows the same presentation pattern,
with a separately qualified study and explicit source/result provenance.

This RFC proposes PCBcraft adapter boundaries and delivery gates. It does not
define another wire protocol, exchange format, simulation engine or shared
editable document. No embedding command is available as a result of this RFC.

## 2. Evidence and dependencies

The upstream reference is [SolidCraft draft PR #30800](https://github.com/tangency-labs/solidcraft/pull/30800),
at [protocol revision 01396ffd](https://github.com/tangency-labs/solidcraft/blob/01396ffd2f4d71845a1a876ad0f589ca4caf9fd9/docs/embedding-protocol.md).
As checked on December 11, it contains a version-2 protocol proposal and is open,
draft and unmerged. The author reports a macOS two-process texture-sharing
prototype; the PR does not contain that prototype. This is not evidence of a
released crate, complete editor integration or Linux/Windows qualification.
[SolidCraft #30799](https://github.com/tangency-labs/solidcraft/issues/30799)
tracks the common work, and [FieldCraft #1476](https://github.com/tangency-labs/fieldcraft/issues/1476)
tracks its app-specific adapter. Later upstream changes require explicit review
before these assumptions are adopted.

A later inspection at upstream `e58290896d382104135a7dac1c67c860f14a9cd3`
found the prototype crate and tests on the same draft PR. The
[isolated compatibility probe](../testing/embedding-probe.md) builds that source
with PCBcraft's existing renderer pins; it leaves application dependencies
unchanged. The crate's README still identifies premature texture return and
missing Vulkan ownership transfer, so short passing tests do not qualify
embedding in the PCBcraft editor. The earlier document-only status above records
the original RFC inspection, not the later branch's implementation inventory.

The [experimental hosted pane adapter](../testing/hosted-pane-adapter.md) now
exercises a transient pane in the actual editor with an original mock provider.
It uses one owned contribution descriptor for workspace placement and the View
ribbon, preserving a seam for #100's future plugin host. A separate
[cross-process runner](../testing/cross-process-pane.md) links the pinned
prototype to this pane and GPU-copies imported MockCAE frames into immutable
host-owned textures before upstream can release their source. Normal application
dependencies remain unchanged. This experiment does not launch SolidCraft,
establish a released plugin interface or qualify Vulkan external ownership.

A separate [Craft add-in design](https://github.com/dudedagger42/craft-platform-sc/blob/craft/addins-spike-060-transport/docs/craft/PROTOCOL-DESIGN.md)
reports a reference FieldCraft study/goal demo with host-drawn described UI,
command capabilities and result overlays. It explicitly lists full UI surfaces
as unimplemented. Those are author-reported prototype capabilities, not verified
by this branch. They are relevant to #100's workspace/ribbon/command host and
future alignment with embedding; no add-in runtime or protocol is adopted here.

The draft separates shared textures and presentation/input messages from design
updates. Its host starts the guest with a private inherited channel; GPU resource
ownership and frame pacing belong to the shared crate. PCBcraft should consume
that implementation when a suitable release exists, rather than reproduce it.

The local architecture inventory below was inspected at PCBcraft
`03a952f08b556e2bc46c10de3e546f7b5b9cc0c4`. The
[workspace manifest](../../Cargo.toml) pins the Craft UI/rendering family to
SolidCraft `de3c68956eebed3aa0ac0ba26e91492fa6adaea8`, with egui/eframe 0.37
and local eframe/egui-winit patches. The
[UI migration record](../design/shared-ui-migration.md) describes this boundary.
Protocol independence from egui types does not establish Rust dependency
compatibility with a future `craft-embed` release.

Before adopting a crate, inspect its actual public API, GPU import/export
implementation, dependency graph, minimum Rust version and license. Record the
release and immutable revision, qualify it under [deny.toml](../../deny.toml),
and document adaptations in [ATTRIBUTION.md](../../ATTRIBUTION.md). Review any
UI/rendering pin migration separately; the initial documentation slice changes
neither pins nor native formats.

## 3. Current architecture and proposed adapters

| Current code | Observed responsibility | Proposed integration |
| --- | --- | --- |
| [desktop launcher](../../apps/pcbcraft/src/main.rs) | Parses startup, configures native rendering/settings, constructs `PcbApp` through `eframe::run_native` | Select native or embedded startup before creating a window; validate inherited channel and keep diagnostics off protocol stdout |
| [application](../../crates/app/src/lib.rs) | `PcbApp` owns `Session`, views, file controller, preferences, workers and live control; implements `raw_input_hook`, `logic`, `ui`, `save` and `on_exit` | Preserve one app/session; introduce only the explicit initialization and platform capabilities required by a qualified guest runner |
| [workspace routing](../../crates/app/src/app_workspace.rs) | GUI/live navigation shares `enter_workspace` with stable workspace keys | Route host presentation actions here without turning a guest into an electrical editor target |
| [views](../../crates/app/src/editor_workspace.rs), [layout](../../crates/app/src/editor_layout.rs), [windows](../../crates/app/src/editor_windows.rs) | View IDs, host IDs, split trees and input ownership belong to PCBcraft | Compose an embedded surface into host placement; retain separate guest process/instance identity |
| [live control](../../crates/app/src/live_control.rs), [automation](../automation/ui-automation.md) | Opt-in authenticated requests reach the open editor and named UI targets | Maintain guest-session routing and permission checks; expose host controls through existing automation adapters |
| [project files](../../crates/app/src/project_files.rs), [autosave](../../crates/app/src/autosave.rs), [recovery offer](../../crates/app/src/recovery_offer.rs) | File jobs, close decisions, timed recovery and recovery offers | Reuse authoritative file lifecycle; qualify forced disconnect independently from ordinary close |
| [render workspace](../../crates/app/src/render_workspace.rs) | Read-only board inspection with native GPU workers and pane state | Keep standalone inspection; test GPU callbacks in an offscreen guest before claiming feature parity |

Proposed modules are app-owned host orchestration, guest lifecycle integration
and a runner adapter at the desktop boundary. Their names and exact signatures
remain implementation decisions. Transport/GPU resources stay in qualified
`craft-embed`; generic presentation adapters stay in `crates/chrome`; electrical
commands stay in the engine. A runner must not receive unrestricted engine
internals merely to initialize presentation.

The [windowless example](../testing/cross-process-pane.md#run-pcbcraft-as-the-guest)
uses the pinned runner's egui context and PCBcraft's existing frame entry point.
The example uses session defaults and a fresh bundled project. A writable
integration needs compatible renderer state, settings storage, platform
outputs, wake and timer scheduling, and a close negotiation that can protect
unsaved changes.

## 4. Host behavior

In SolidCraft, use the panel opened by the proposed `app.embed.open` command
for PCBcraft beside the mechanical view. The PCBcraft guest opens in PCB Layout
and offers Schematic in the same pane. Each application retains its project
and Undo history. A versioned board reference for the mechanical view belongs
to the geometry exchange in [#70](https://github.com/tangency-labs/pcbcraft/issues/70).
SolidCraft's host command and panel are tracked in
[SolidCraft #30799](https://github.com/tangency-labs/solidcraft/issues/30799).

The first host slice should open one explicitly chosen peer in an ordinary
split pane. An original test guest can qualify transport before SolidCraft
guest mode is ready. Keep initial guest instances transient: restoring an
arrangement must not execute a process. Persisted embedded-pane vocabulary,
detach/redock and transfer between native hosts require later layout review.

Use the existing Craft menu/dialog/pane adapters and inspect their pinned APIs
before implementing controls. Shared chrome supplies the surface and actions;
PCBcraft supplies peer status and placement. No custom generic control is
selected by this RFC. Introduce a dedicated runtime guest identity rather than
using a project path, board ID or electrical revision as process identity.

The proposed open action follows upstream's `app.embed.open` direction, but its
schema is unresolved. It should take a registered peer and an explicit placement,
return a runtime instance identity or typed failure, and leave electrical
revision, dirty state and Undo unchanged. Status/close actions need the same
identity and one command path for GUI and live MCP. Publishing a command also
requires catalog/allowlist review and stable `ui.handles` targets for its controls.

Executable registration is a local preference chosen by the user, with an
explicit launch action. Project files and received exchange packages cannot
select a command, executable or environment. Launch by structured executable and
argument values without a shell. Pass only required environment/handles and keep
embedding credentials distinct from live MCP credentials. A guest remains a
native process with its own OS permissions; embedding is not a sandbox.

The host state progression is idle, starting, negotiating, running, stopping and
stopped, with a visible failure reason when an operation fails. Startup and
handshake deadlines, message/queue limits and restart policy must be chosen and
tested against the released API. Keep late events tied to the originating
instance so a restarted guest cannot adopt frames or completions from its
predecessor. Restart is explicit and must not repeatedly relaunch a failing peer.

## 5. Input, drawing and progress

Follow the upstream negotiated input protocol. The host routes a focused guest's
keys once, reserving only documented host window/quit shortcuts; guest Undo must
not also undo a PCBcraft edit. Focus loss, pointer capture changes and modal
transitions must end or cancel the applicable input sequence rather than leave
a pressed key or active drag behind. Inspect popup dismissal, clipboard, IME,
cursor and DPI/theme behavior using actual guest controls. Unsupported optional
features must have an explicit qualified limitation, not a claim of full parity.

Frame production follows upstream visibility/request pacing and resize serials.
Textures are released only under its GPU-completion/fence rules. The app adapter
must not replace those rules with receipt acknowledgements. Bound pending
presentation work, preserving required texture cleanup and ordered input;
coalescing pointer movement or resize is not permission to drop button releases.
Review resize/input coordinates together while an old frame is stretched, so
a click cannot edit the wrong location. This needs upstream agreement and tests.

Hiding a guest stops ordinary redraw demand. It must not stop file completions,
recovery, live requests or an explicitly running study. PCBcraft already has a
logic-only eframe hook servicing native file/timer work; the guest runner must
supply an equivalent bounded wake path independently of painted frames. Any live
operation requiring a painted window needs explicit embedded support or a useful
refusal. Do not advertise existing screenshot/input APIs as working unchanged.

## 6. Guest authority and persistence

Guest mode constructs one PCBcraft app with its normal session and shared
commands. It must not substitute the headless CLI session for an interactive
editor. Select a project and board explicitly when a workflow requires them;
follow [board addressing](../design/multiboard-and-sheet-instances.md) rather than
inferring a board from a name or first list entry. Opening a linked design and
launching the editor remain separate operations until #70 supplies their contract.

For the first guest slice, keep all PCBcraft views inside the supplied surface.
Native detached editor windows and auxiliary dialogs need either supported
platform delegation or an explicit unavailable action. File selection, Save As,
error/unsaved dialogs and recovery cannot disappear because the main window is
absent. Negotiate tool sets as presentation choices without changing command
validation or removing access to save/recovery. Recursive embedding is outside
the first slice; reject nested launches until resource and lifecycle policy is
reviewed.

Settings belong to PCBcraft. Use a separate embedded layout namespace so host
size/theme choices do not overwrite standalone window arrangements. Shared
preference writes across processes need conflict handling or isolation; reading
the same settings file does not establish safe concurrent writes. The exact
storage mapping requires runner review.

Live MCP remains opt-in and authenticated for the guest's own session. Endpoint
discovery must identify the intended process/session and board; the host does
not inherit guest edit permission by displaying its texture. Never forward an
arbitrary guest command through the embedding channel. Verify a human edit,
revision-checked MCP edit, stale refusal and shared Undo/Redo in that same guest.

Opening a project already writable in another process needs a decision before
guest editing ships. Existing external-change detection alone does not prevent
two divergent unsaved sessions. Qualify a write-ownership mechanism, or explicitly
refuse concurrent writable opening; attach/reuse would require a separate API.
Do not present independent processes as views sharing the existing in-process
session.

## 7. Close, disconnect and recovery

Ordinary pane close should first give the guest its document-level Save / Don't
Save / Cancel decision. The host must retain the guest until that decision
finishes. Upstream version 2 currently offers `Close`/`Goodbye`, treats EOF as
close, and specifies forced termination after five seconds. It provides no
document-decision acknowledgement/cancel exchange. This is an upstream design
question, not a facility this RFC assumes exists.

An explicit host close request must not discard unsaved guest changes. Before
shipping, agree either a protocol feature for close preparation/cancellation or
another peer-supported flow that preserves this behavior. A recovery-only forced
close is a separate failure path, not an ordinary Save decision. Host quit with
multiple dirty guests needs coordination without blocking its UI on each process.

PCBcraft's current autosave/recovery behavior is configurable and retains
recovery on unapproved exit. That does not prove every latest edit survives a
host crash, disabled recovery, a full disk or a five-second kill. Guest acceptance
must demonstrate a durable recovery strategy under those conditions, including
unflushed current edits, and report any unavoidable loss window. Do not send a
successful shutdown acknowledgement before required recovery completes. Failed
recovery must be visible; do not claim data preservation where it cannot be
guaranteed. Deadline/keepalive policy needs upstream resolution before writable
guest release.

Keep process waits, file writes and GPU waits off the editor thread. Cancel
owned work on shutdown, preserve recovery evidence, reap only the child started
by that host and close only its IPC/GPU resources. A crashed or stalled peer
must not stop ordinary PCBcraft editing. GPU/device loss invalidates the
presentation connection; restart must not imply a recovered document was saved.

## 8. Design exchange and assembled rendering

[#70](https://github.com/tangency-labs/pcbcraft/issues/70) owns the PCB-specific
Craft Bridge work. Its durable exchange, identities, pinned revisions/hashes,
units/transforms and acceptance rules apply equally to separate windows and
embedded panes. This RFC does not add geometry to the texture channel, reinterpret
MCP as an app event bus or define an alternate bridge. The upstream draft's
control-channel notices would only trigger work under the agreed data contract.

PCBcraft owns its electronics and accepted board geometry. SolidCraft owns the
housing, fixture and assembly. Refreshing a read-only linked representation is
distinct from accepting mechanical effects into the PCB. The latter uses a
reviewed, revision-checked native transaction, preserves local Undo and rejects
stale/invalid proposals atomically. Duplicate notices and reconnect replay must
not apply the same change twice. A missing or ambiguous feature reference cannot
silently select a nearby hole or connector.

An embedded frame does not provide shared 3D depth, picking, shadows or collision
checks. A board-in-housing render requires exchanged geometry in the receiving
scene, with correct transforms and qualified component models. Follow #86 for
standalone model binding/export and #28 for pinned assets. Missing models and
approximate envelopes remain visible limitations, and clearance claims require
a supported geometry check.

## 9. FieldCraft studies

FieldCraft owns study configuration, solver execution and results. A supported
study must be agreed with its maintainers; this proposal establishes no thermal,
mechanical, electromagnetic or circuit-solver capability. Embedding makes a
study interface accessible while #70 supplies the reviewed input/provenance
boundary. Hosting the UI does not establish simulation-quality geometry.

Choose one qualified study after input requirements are known. Mechanical work
needs appropriate solids, materials, contacts and loads/supports. Thermal or
electrical field work may additionally need heat sources, resolved copper and
dielectrics, applicable material properties, ports and boundary conditions.
Unknown values remain unknown; visual envelopes cannot silently substitute for
required physical data. Schematic-only circuit simulation does not require a
board model and is outside this desktop embedding slice.

Results identify exact source revisions/hashes, derived geometry, study/solver
version and assumptions. Relevant edits make them stale until recomputed or
explicitly requalified. Preserve historical viewing and unresolved-reference
states. A solver's design suggestion returns through PCBcraft commands; neither
an analysis result nor a peer notification silently edits native records.

## 10. Platform and delivery gates

The upstream proposal requires the same GPU and graphics API in both processes:
Metal on macOS, Vulkan on Linux and Direct3D 12 on Windows. Safe/CPU rendering
and incompatible adapters are unavailable configurations. Multi-GPU selection,
device loss, surface formats, sample resolve and existing custom GPU callbacks
need target-specific evidence. Do not add a CPU copy fallback without an upstream
decision. macOS release is blocked on secure Mach-port handle transport; the
prototype's deprecated global IOSurface-ID mechanism is not a shipping option.
Native support does not establish browser support; keep the browser app independent.

| Slice | Deliverable and evidence | Dependency/gate |
| --- | --- | --- |
| A: design | This RFC, architecture inventory, upstream questions and bounded PR sequence | Documentation review; no runtime claim |
| B: dependency/transport | Qualified released crate and original two-process guest; texture lifetime, input, resize and teardown evidence | Published API, dependency/license review and target GPU support |
| C: PCBcraft host | Explicit SolidCraft launch in one split pane; status, focus, close and live handles | Real peer guest support and safe close agreement |
| D: PCBcraft guest | Windowless editor, commands/MCP, save/recovery and hidden progress | Runner capabilities, concurrent-write policy and forced-close recovery qualified |
| E: linked housing | Board assembly refresh and one reviewed mechanical-to-PCB proposal | #70/#86 contracts and peer receiver support |
| F: FieldCraft | One qualified study with stale-result/remapping demonstration | Maintainer-verified solver/input contract; independent of B–D completion |

For B–D, test incompatible versions/backends, launch/handshake failure, late
events after restart, full/stalled queues, focus/capture transitions, hidden
progress, rapid resize, process crashes and device loss. Exercise ordinary close
with Save/Cancel, failed/pending saves, disabled/failed recovery, host EOF and
forced termination. Verify resource cleanup across repeated open/close without
touching independent app instances. Each platform/pairing needs its own report.

For E, use original command-generated fixtures with known dimensions, a cutout,
mounting holes and components on both board sides. Verify transforms, moved
connector references, removed holes, stale bases, concurrent edits, duplicate
delivery, Undo/Redo and offline pinned assets. For F, verify required-input
failures, source provenance, stale results and broken assignments. Link each
failure-path test or explicitly state that it was reviewed without execution.

Runtime work must select affected checks and matched performance evidence under
the [performance guide](../testing/performance-testing.md), with a stated
question and stopping condition. Measure startup, resource growth, input/render
cost and hidden redraw behavior; GPU readback timing is not compositor latency.
Read the workspace Wayland redraw-stall record before native performance or
endurance work. This documentation slice requires wording/link checks only.

## 11. Decisions before runtime implementation

1. Which upstream release/API can satisfy PCBcraft's renderer and runner needs
   without an unreviewed Craft dependency migration?
2. How will upstream negotiate document close/cancel, durable recovery and a
   deadline that is safe for writable guests? How will the host detect failure?
3. How will non-painted app logic, platform dialogs, accessibility and custom
   GPU callbacks run with the proposed guest runner?
4. Which first platform and host/guest pairing can be exercised on actual
   hardware, with secure handles and the required synchronization?
5. Which local settings isolation and concurrent-project write-ownership policy
   can be enforced without changing native formats or inventing session attach?

Resolve protocol questions upstream and record agreed decisions here before
adding runtime dependencies. Split implementation into independently reviewable
PRs under #1264; the broad issue remains open after this RFC.
