# Host adapter evidence — December 11, 2026

This evidence covers the original mock provider in the real PCBcraft editor.
It does not qualify SolidCraft, FieldCraft, shared external textures or plugins.
See the [adapter guide](../../../docs/testing/hosted-pane-adapter.md) for launch
commands and the contribution boundary.

Eight focused tests passed, including authenticated named UI input, unchanged
native project bytes/session state, bounded queues, generation rejection,
cancellation and normal project startup. Existing split-editor (34), editor-view
(6) and board-view (43) tests also passed. The logs retain their actual filters.
Clippy passed for app/chrome, all targets, with the feature enabled.

Native X11 on XWayland checks exercised Start, surface input, Hide/Show, Stop and
restart through named handles; project inspection remained unchanged. Screenshots
show dark/light themes at wide/narrow sizes, plus the View ribbon. These captures
used a diagnostic build with an additional environment-gated destructor trace;
that trace was removed from the submitted source. It did not alter pane behavior.
No open popup menu is claimed by these captures. Native Wayland input requests
were refused by the focus guard, so input parity there remains unqualified.

The ordinary-editor rendered replay compares base
`fb4d5a279da3b8e6548bc055bcf78b12c1656a93` with the source fingerprint in
`host-source-hashes.json`. For the first adapter slice at `c06c8f016`, only the startup regression test
changed after this fingerprint; its runtime source matched. Later cross-process
work has separate evidence and does not replace these historical samples. The candidate enables the feature but
registers no pane. Both runs use the same reference-v1 fixture, Vulkan hardware,
CI profile and one iteration. Raw reports contain artifact hashes and samples;
environment files and the comparator output are retained beside them. The
comparison passed report validation and comparability checks. A single sample cannot
establish tail latency, improvement, pane workload cost or Wayland endurance.

Failure-path tests cover rejected registration without replacing the owner,
stale and terminal completions, full request/input queues, a stalled start and
focused-key isolation. Reading the callers additionally checked nonblocking
unregister/root retirement, modal focus revocation, provider disconnection,
bounded event draining and the mock worker's cancellation/retry deadlines.
No child process, synchronous transport or foreign GPU lease exists in this
adapter; the upstream probe's corresponding gaps remain open.
