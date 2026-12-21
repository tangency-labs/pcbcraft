# Experimental hosted pane adapter

The `experimental-host-pane` feature adds a transient contributed surface beside
the real editor canvas. The same owned contribution descriptor supplies its
title and View-ribbon action. The basic example uses an original mock worker. A separate
[cross-process experiment](cross-process-pane.md) connects the same pane to the
upstream MockCAE stand-in; neither example embeds the SolidCraft CAD editor.

## Run the example

```sh
cargo run --locked --profile ci -p pcbcraft-app \
  --features experimental-host-pane --example hosted_pane
```

The example opens the bundled sensor-node project with independent application
settings. An optional positional argument selects another project through the
normal file worker. Start displays a disposable checkerboard texture; a click
or key in the surface changes its colors. Stop ends that generation, and Start
creates a new one. Hide removes the surface from the workspace; the View ribbon
offers Show pane to restore it. A hidden running provider retains its session
and receives a visibility request.

This first slice supports one contribution in the original native host. It
shares the existing split geometry and Craft panel/buttons/ribbon controls.
It does not persist the contribution, alter the project layout format, register
a new electrical editor view or transfer the pane between native windows.
Closing the original host withdraws its registration even if another editor
window survives. Normal builds have the feature off, and enabling the feature
without installing a contribution adds no visible controls.

## Contribution and provider boundary

`PcbApp::register_hosted_pane` takes an owned, namespaced descriptor and a bounded
port. Labels are presentation; owner/id form the runtime contribution identity.
Duplicate/replacement registration is refused without changing the existing
provider. Explicit unregister cancels that provider. Registration, input and
presentation do not mutate authored data, revision, dirty state or electrical
Undo/Redo.

The adapter owns visibility, placement, lifecycle state, focus and named controls.
A provider owns its worker/process, transport and resources. Requests and events
are bounded and nonblocking on the UI thread, and completions carry a generation.
Old completions cannot replace a restarted session or revive a stopped one.
Starting/stopping has a five-second host deadline; failure cancels the provider
and releases its presentation. Cancellation is an atomic signal: providers must
observe it and perform cleanup off the UI thread. The mock uses a bounded receive
timeout and retries lifecycle publication only outside the UI thread.

A full command queue refuses a lifecycle action before changing state. Input
queue failure cancels the session rather than leaving a silently lost key/button
release. Each pointer press is routed from its own position, with its release retaining
that owner. Foreground controls and Home keep their input. Focused surface keys
are consumed before editor shortcuts, while the
configured host Quit chord stays with PCBcraft. Pointer coordinates are relative
to the surface. Modal/file operations disable pane actions and revoke its focus.
IME, clipboard platform output, cursor negotiation, minimized/occluded pacing and
foreign GPU texture leases are not qualified by this mock adapter.

The basic frame type holds an immutable egui-managed texture. An optional
`FrameLease` also retains a provider-owned immutable renderer registration. It does not
claim to solve cross-process GPU ownership or introduce a CPU-copy fallback for
`craft-embed`. An upstream adapter must supply a qualified resource lease and
keep its synchronous IPC/teardown away from the UI. See the
[compatibility probe](embedding-probe.md) for those outstanding upstream gaps.

This boundary also anticipates [plugin contributions under #100](https://github.com/tangency-labs/pcbcraft/issues/100):
workspace placement and ribbon presentation consume the same descriptor rather
than hard-coding SolidCraft. A future plugin host can register contributions
through its capability/permission adapter and submit design edits through the
ordinary revision-checked commands. This Rust seam is not a shipped plugin ABI,
manifest format, command permission grant or arbitrary plugin UI runtime. New
workspace kinds, more contributions, arbitrary ribbon commands and persistence
need their own bounded implementation; embedding does not own those features.

## Automation and verification

For the example, stable live handles use the prefix
`hosted:pcbcraft:host-adapter-demo:` and suffixes `start`, `stop`, `hide`,
`surface` and `toggle`. The toggle is on the View ribbon and uses the shared
ribbon fitting behavior.
The same action dispatcher handles mouse input and named `ui.click` input.
The surface handle is disabled until its provider is running.

Setting `PCBCRAFT_HOST_PANE_CONNECTION` to a new file path explicitly enables
the example's ordinary authenticated live MCP connection. Keep that private
connection file out of evidence and version control. This is an example-launch
option, not a project-supplied executable or credential.

Focused checks:

```sh
cargo test --locked --profile ci -p pcbcraft-app \
  --features experimental-host-pane --lib hosted_pane
```

The lifecycle tests cover registration isolation, stale/terminal events, full
queues, timeout cancellation and focus-release failure. The live UI test uses
`ui.handles`/named input for Start, Stop, surface keys and the ribbon toggle,
and compares the native encoded project and session before/after. Native
rendering and the ordinary editor replay are separate checks; passing these
focused tests does not establish cross-process embedding or platform parity.

The retained [host evidence](../../tools/embedding-probe/host-adapter/README.md)
records eight focused tests, 83 existing editor regressions, Clippy, native
X11 lifecycle actions and both themes at wide/narrow sizes. Wayland native input
remains unqualified because its focus guard refused the automation requests.
One matched ordinary-editor replay checks compatibility with the feature enabled
and no registration; it does not measure pane overhead or establish latency tails.
