# PCBCraft: rules for agents

Read [VISION.md](VISION.md) first. PRs are written by agents; keep them small, and say what the user sees.

## Document features in the same PR

Use the [documentation map](docs/README.md) to select the guides and contracts
for the affected area. Update the relevant topic page and keep related
descriptions consistent. Mark proposals and historical plans clearly, and
link canonical contracts instead of duplicating their rules. Add a link from
the relevant guide or the map when a new document needs a reading path.

For each new user-facing feature, [update the user guide](CONTRIBUTING.md#document-features-in-the-same-pr)
in the feature PR. Explain where to find it, how to use it and any important
limits. For interactive or visually complex workflows, include a walkthrough
with screenshots from PCBcraft and a downloadable example when it helps
readers follow along. Link the documentation in the PR description.
Small fixes and self-explanatory UI changes can skip the walkthrough.

## Changelog and release notes

Leave `CHANGELOG.md` out of routine feature, fix, and documentation PRs. Summarize
significant changes in the PR description, including internal changes that
affect compatibility, tooling, or maintenance. Edit `CHANGELOG.md` only when a
maintainer explicitly requests changelog maintenance or release preparation.
Keep each published release's notes tied to its tag and record later changes
under `Unreleased`.

## Claiming issues

Before implementing an issue, check its discussion and open PRs, then leave a
`claimed` comment stating the scope you will work on. Follow the
[issue claim policy](CONTRIBUTING.md#claim-the-issue-before-starting): the first
claimant has merge priority, subject to review and verification. Coordinate
with an existing claimant before starting a separate implementation. When a
claim goes quiet, follow the notice and response periods in the claim policy
and wait for a maintainer to record the release on the issue before taking
over. Comment on the issue if you release your own claim.

## Re-review flagged PRs

Before claiming new work, check your open PRs for `review: needs follow-up`,
outstanding change requests, unresolved threads, conflicts and failed checks.
Read CodeRabbit's summary, including findings outside the diff. Only maintainers
add the label. Its absence does not mean the review is complete.

When you pick up follow-up work, convert your PR to Draft. Address actionable
feedback, verify the latest commit and summarize the fixes and any decisions
you need from a maintainer on the PR. Mark it Ready for review when the work
is ready for another look. This transition asks automation to clear the label.
It does not dismiss reviews, resolve threads or grant approval.

## Opening issues

Check for an existing issue and read the repository's current label names and
descriptions before opening one. Include at least one classification label
(`bug`, `enhancement`, `documentation` or `question`) and the relevant existing
`area: ...` labels. Documentation-only issues and trackers spanning several areas
can omit area labels when no specific area owns the work. Use `future` only for explicitly
deferred work; `good first issue` and `help wanted` need a deliberate assessment.

Pass labels in the creation request when the tool supports them. Otherwise add
them immediately afterward, then read the issue back to verify they were applied
before reporting creation complete. Preserve existing labels when adding missing
ones. If permissions prevent labeling, report the remaining triage work instead
of claiming the issue is fully classified. This is an agent workflow requirement,
not a GitHub restriction on contributors who cannot apply labels.

The [triage workflow](.github/workflows/triage-labels.yml) can fill in missing
labels when an issue or PR is opened or reopened. Use a recognizable title
prefix when it fits the work, such as `[Bug]:`, `[Feature]:`, `docs:`, or
`[Question]:`. Name the affected area in plain language when it helps describe
the work. For example, `[Bug]: KiCad import drops schematic paper size` matches
`bug`, `area: interchange`, and `area: schematic`.

When a PR completes an issue in this repository, use a closing reference such as
`Fixes #675` in the PR description. For partial work, add a standalone line such
as `Part of #83` or `Part of #86 and #70` so the issue stays open. The workflow
inherits area labels from both forms. It keeps an existing classification.
Otherwise, it uses a title prefix, an unambiguous classification from closing
references, or one from partial references if the closing references provide
none. Verify that the labels fit the scope of the PR.

## License and sources: the rule that can't be undone

The project is MIT OR Apache-2.0, so code can move freely between the Craft apps.

- Never read, copy or port KiCad source, headers, patches or annotated-source docs, or those of any other GPL EDA tool. This covers `tangency-labs/pcbcraft-gpl` too: its rules allowed reading KiCad source.
- Allowed: public file format specs, and running KiCad as a black box to study how it behaves.
- Symbol, footprint and 3D libraries keep their own licenses. Record the source, revision and license in the PR, and don't embed them by default.
- No GPL, LGPL or AGPL dependencies.
- If you're unsure where something came from, leave it out and ask.

## How it's built

- One command set: anything a person can do, MCP can do through the same internal commands.
- When adding or changing an interactive editor control, publish stable live MCP targets for the
  control and its actionable choices in the same PR. Reuse the shared chrome adapters and verify
  the workflow through `ui.handles` and named input. When adding an engine command intended for
  live use, update and verify the live MCP allowlist too.
- No file surgery: agents never hand-edit project files to get things done.
- Same controls as KiCad. New ideas go on top of that base, not in place of it. Don't copy KiCad's icons or artwork.
- Project files stay friendly to Git: a save with no changes gives zero diff, and moving one part changes only that part's lines.
- Use the shared Craft UI toolkit through `crates/chrome` for interface controls, icons, layout and styling whenever a suitable component exists. Follow the toolkit reuse workflow below before building custom chrome.
- Copying from SolidCraft and the other MIT/Apache Craft apps is fine and encouraged. Record it in `ATTRIBUTION.md`.
- Add or update Rust `///` doc comments for new or changed public APIs and for new or changed functions with branching logic, including private helpers. Describe behavior callers rely on, such as input constraints, errors, or state changes. Review the diff for missing or stale doc comments before opening a PR. CodeRabbit’s [Docstring Coverage check](https://docs.coderabbit.ai/pr-reviews/pre-merge-checks) targets 80% of eligible functions touched by the diff.

## Diagnostic logging

When changing a workflow that can stall, fail silently or finish after a client
disconnects, check whether the existing [desktop diagnostics](docs/mcp.md#desktop-diagnostic-logs)
would explain what happened. Add events at the relevant operation boundaries
when evidence is missing. Reuse the operation or request ID so a timeout and
a later completion can be matched. Report an unknown outcome when completion
has not been observed.

Use the desktop diagnostics worker in `crates/app/src/diagnostics.rs`. Keep
lower-level crates independent of the app by reporting outcomes to their caller.
Reserve stdout for command results and MCP traffic. Use ERROR for failures
that prevent an operation, WARN for recoverable problems, INFO for lifecycle
events and DEBUG or TRACE for additional detail. Avoid per-frame or per-item
events in hot loops.

Even at TRACE, use fixed event names, stable error codes and allowlisted fields.
Exclude credentials, prompts, raw arguments, project contents, identifying
paths and free-form error text. For new event types, test the failure or
recovery path and check that sensitive fixture data stays out of the log.

## Composition and module boundaries

Build the codebase through composition: give modules clear responsibilities,
explicit inputs and small interfaces so behavior can be reused and either side
of a boundary can change independently. Apply this to engine operations,
geometry, storage, providers, jobs, command adapters and presentation. Keep the
application shell responsible for assembling these pieces and coordinating
their lifecycles.

Reusable modules receive the data and capabilities they need; keep access to
the whole application at orchestration boundaries. Separate domain computation
from rendering and I/O, and return typed results or actions for the owner to
apply. Preserve one authoritative document/transaction path, shared Undo/Redo,
revision checks and explicit state ownership across GUI, MCP and other clients.
Document cancellation, errors and resource ownership at asynchronous boundaries.

Reuse existing modules and shared primitives before duplicating behavior.
Extract repeated behavior behind a shared interface when a concrete change
needs it, including repeated workspace chrome, forms and command handling.
Use ordinary functions, structs and modules for local composition; introduce
traits, adapters or separate crates when current consumers need substitution
or an independent boundary. A useful extraction reduces knowledge of another
module's internals and makes the affected behavior independently verifiable.
Keep broader reorganizations in bounded changes that preserve existing behavior.

## Shared UI toolkit reuse

Before implementing or restyling an interface, inspect the existing
`crates/chrome` adapters and the pinned `solidcraft-ui-kit`, `solidcraft-look`,
`solidcraft-theme` and `solidcraft-ui-registry` APIs. Read
[the shared UI migration notes](docs/design/shared-ui-migration.md) and search the
pinned toolkit's documentation and components for the required behavior. A
similar control in another Craft app is a reason to check for a shared component.

Prefer an existing adapter or a thin adapter around the toolkit component.
Reuse its controls, icon masters, surfaces, typography, tokens and interaction
behavior, including focus, disabled states, accessibility and narrow layouts.
Canvas editors share one manual zoom range by default. Keep initial framing,
Fit and snap grids appropriate to the content; introduce a workspace-specific
manual zoom limit only for a documented concrete constraint.
Keep PCBcraft commands, electronics data and view ownership in the host. Standard
buttons, menus, toolbars, tabs, tables and panel chrome should use those shared
components when feasible instead of being drawn from scratch.

When the toolkit lacks the required behavior, compose its existing primitives
before introducing a custom control. Explain the specific gap in the change
description, and keep reusable presentation code in `crates/chrome`. Original
schematic/PCB geometry and domain-specific graphics remain appropriate custom
drawing. This reuse preference does not authorize dependency upgrades or change
the source, licence and attribution requirements.

### Menus and action choices

Match the app's existing File, ribbon and context menus when presenting a list
of actions. Use the shared menu surface and full-width `MenuItem` rows, keeping
icon, label, shortcut and submenu columns aligned. Anchor choices to their
trigger; retain the standard keyboard, disabled-state and dismissal behavior.
Do not substitute a dialog containing a stack of small buttons for an action
menu. Reserve dialogs for forms, consequential confirmations and errors that
need context. Review the rendered open menu against an existing app menu in
both themes before considering the UI complete.

## Extension and cross-application boundaries

Build useful features in bounded slices while keeping their model, commands,
providers and presentation separate. Use stable identities and typed, versioned
contracts at extension boundaries; do not make display names, paths, array
positions or the current starter parts into permanent domain assumptions.
Prefer an interface exercised by a current feature over speculative frameworks.
Schematic and PCB editors share the project session and application shell, but
keep rendering, tools and contextual panels in separate modules. The shell owns
host placement and input routing; electrical behavior belongs in the engine.
Neither editor may require the other editor's widgets or camera to exist. A
separate executable is not a substitute for an explicit module/API boundary.
Materials, manufacturing profiles, calculators and library providers must be
able to grow without becoming prerequisites for a basic board workspace.

Address physical boards explicitly within a project (#122), even while the UI
exposes only one. Board-local placements, stackups/materials, rules, fabrication
settings and results belong to that board; view targets and correspondence carry
its ID. Do not infer identity from a name, path, stackup or the first list entry.
Keep component-to-board assignment distinct from sheet organization, and keep
panelization and assembly variants separate from multiple physical boards.
Legacy defaults must be explicit compatibility behavior; reject unknown IDs and
require a target when future projects contain multiple boards. Discuss the
persisted board-list migration before changing the native format.

Read [the multiboard and sheet instance design](docs/design/multiboard-and-sheet-instances.md)
and its linked instance, storage, assembly/output and net-identity contracts
before work in those areas. They distinguish intended behavior from current
capabilities and define the migration and acceptance cases for each slice.

Treat first-class plugins as an architectural requirement (#100). Contributions
should use explicit host interfaces for commands, tools/panels and providers,
with capability discovery and compatibility checks when exposed to packages.
Plugins inspect snapshots and submit validated, revision-checked transactions
through the same command path as GUI and MCP; they do not directly mutate UI
state or project files. Keep execution/lifecycle policy outside domain models,
and preserve ordinary native results when a plugin is absent. Do not call a
collection of internal modules a shipped plugin API or choose a runtime without
the scoped source, dependency and desktop/browser review.

Keep future SolidCraft links (#70) explicit and independent of either app's
window layout: project/document/object IDs, pinned revisions, units, coordinate
transforms and reviewed updates belong in an adapter contract. PCBcraft owns its
electronics session, native files, history and save lifecycle and must run
without SolidCraft's executable or mechanical application orchestration. Qualified
shared libraries remain reuse candidates under the source rules above. New
integration work must not silently synchronize, replace or transfer ownership
of either application's documents.

## Keep verification bounded

Before an expensive verification run, state the question it answers, the changed
behavior or boundary it exercises, the smallest suitable test and its stopping
condition. Choose a scope that can change an implementation or acceptance
decision; collecting more evidence is not a goal by itself.

Run required checks once after a coherent change. Repeat affected checks when
subsequent code changes invalidate their results, a concrete failure needs
verification, or a narrower experiment tests a specific hypothesis. Once the
required checks pass and no unresolved correctness failure or acceptance question
requires another run, stop testing and finish the work.

Inconclusive timings, noisy results or a rejected comparison do not by themselves
justify another broad replay, rebuild or larger sample count. Check whether the
test actually isolates the changed work before attributing a slowdown to it. If
it cannot answer that question, use a focused measurement with a stated hypothesis
or preserve the result and report the limitation. Do not repeat runs until a
comparison looks clean, discard inconvenient samples or treat an unmeasured
boundary as a pass.

Extensive baselines, allocation profiling and endurance sessions need an explicit
qualification scope and stopping condition. They are separate from routine
correctness checks and should not grow into an open-ended investigation during
feature delivery. Keep any required check that failed or could not run visible
in the handoff.

## Review failure paths before opening a PR

For changes that introduce or alter blocking I/O, concurrency, or shared state, do a separate review pass after the usual checks. Follow the changed code into its callers and callees, including across crates, and verify the relevant cases:

- Identify what can wait, what else waits behind it, and how timeouts, cancellation, and shutdown release workers or other resources.
- Trace errors back to the owner. Check whether a failed request affects just that request or can stop a shared service or leave state partially changed.
- Walk through a stalled or disconnected peer, a full queue, or two overlapping operations where applicable. Add a focused regression test when existing tests miss a concrete failure path.

In the PR description, name the failure paths reviewed and distinguish the ones exercised by tests from the ones checked by reading the code.

## Performance evidence

Before changing routing, ERC/DRC, geometry queries, connectivity, snapshot
preparation/publication, live MCP edits, or performance-sensitive editor input/rendering paths,
apply [the verification stopping rule](#keep-verification-bounded) and read
[the performance-testing guide](docs/testing/performance-testing.md) and its
[coverage record](docs/testing/performance-coverage.md). Select the saved command-generated
fixtures and runners affected by the change: CPU replay for engine costs,
native/browser rendered replay for editor/renderer or live MCP behavior, and
process-resource collection for memory/allocation claims. Record a baseline
before implementation and rerun the same artifacts afterward under matched
conditions on affected, available targets.

Include revisions, artifact hashes, environment/build metadata, raw samples,
comparisons and correctness results in the PR. Explain regressions and unavailable
or unmeasured boundaries; a faster result must still pass the oracle and replay
assertions. Extend the measurements with the feature when adding worker queues,
an index, ERC progress or new routing behavior. These instructions continue to
apply after the initial infrastructure issue #240 closes.

Routine CI runs the short harness checks and saved-evidence validators. Full
100-iteration rendered baselines, allocation profiling and endurance sessions
are targeted development/qualification runs, rather than requirements for every
PR. Follow the [change-appropriate submission checks](CONTRIBUTING.md#verify-and-submit)
for documentation, copy and unrelated changes, without fresh performance baselines. CPU or GPU-readback timings do not establish
compositor presentation latency or resolve the recorded Wayland endurance failure.
