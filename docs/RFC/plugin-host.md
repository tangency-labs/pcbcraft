# RFC: PCBCraft on the shared Craft plugin host

| | |
|---|---|
| Status | Draft, open for comment. Unnumbered, like the [parametric board RFC](parametric-board.md) |
| Started | 2026-12-10 |
| Builds on | [SolidCraft RFC 0002: Plugins][rfc0002] (Decisions 1, 3, 5 and 8; sections 6 and 6b) and the `craft-plugin` and `craft-plugin-wasm` crates, all at SolidCraft revision `c8d28cfcfd7d` |
| Issues | [#100](https://github.com/tangency-labs/pcbcraft/issues/100) (this work), [#1102](https://github.com/tangency-labs/pcbcraft/issues/1102) (generated bindings, staged transactions and ordered batches on the same path) |
| Discussion | the pull request that adds this file: the phase 1 design review #100 asks for, before any phase 2 code |

Nothing here is built. This note maps the shared plugin runtime onto PCBCraft's command
catalog, session and Undo history, proposes where the adapter lives and what a first version
offers, and orders the pull requests after it. Every name below is a proposal for review.

## 1. Sources

- **SolidCraft** at [`c8d28cfcfd7d`][sc]: the `PluginHost` trait ([craft-plugin `lib.rs` L409-L548][host]),
  the WIT package `craft:plugin@0.2.0` ([`wit/plugin.wit`][wit]), the Wasmtime runtime
  ([craft-plugin-wasm `native.rs`][native]), [`docs/plugin-runtime.md`][runtime],
  [`docs/plugins.md`][plugins] and [RFC 0002][rfc0002] (Decisions, L13-L24).
- **PCBCraft** at this pull request's base, `5577a1c716d`. Paths below are relative to the
  repository root, with line numbers at that revision.

## 2. Lifecycle map

SolidCraft's lifecycle ([`plugin-runtime.md` L14-L58][runtime-life]), step by step, and the
PCBCraft piece that would serve each step.

| SolidCraft step | PCBCraft piece |
|---|---|
| `plugin.inspect`: bounded read through the caller's file scope, manifest and content approval hash, no instantiation (step 2) | A new `plugin.inspect` command under the caller's existing scope; nothing in PCBCraft does this today |
| `plugin.run` with that exact hash; the hashed bytes are the bytes compiled (step 3) | A new `plugin.run`; the hash check stays in `craft-plugin` |
| A fresh Wasmtime engine and store per call: fuel, epoch interruption, no WASI (step 4; [`native.rs` L1317][native-store]) | Runtime code unchanged; PCBCraft supplies only the host |
| `commands.run` → `PluginHost::run_command` → `Session::execute` on a scratch session (step 5) | Host allowlist check first, then `Session::execute` (`crates/engine/src/lib.rs:6412`): scope (`authorize_command`, `crates/engine/src/session_scope.rs:52`), then stale `expected_revision` (`refuse_stale`, `lib.rs:8302`) |
| The scratch session the run edits | The disposable candidate of `preview_edit` (`lib.rs:8026-8027`): a `Session` built from the committed `Arc<Project>` and revision, published nowhere |
| Results accepted as one Undo step (step 6) | The session history: `HistoryEntry` (`lib.rs:5705`), `publish_change_checked` (`lib.rs:8798`), `edit.undo`/`edit.redo` (`lib.rs:5161-5162`; `step`, `lib.rs:8846`), at most `MAX_HISTORY` = 1000 entries (`lib.rs:87`) |
| Desktop: the whole run on a worker, adopted exactly once; a changed design or Stop prevents adoption (step 7) | The live editor control channel (`crates/craft-control`; the `Editor` trait, `crates/mcp/src/live.rs:495`), whose document commands already share the editor's Undo history (`live.rs:1-2`) |
| CLI: synchronous (step 7) | The headless MCP backend (`Headless`, `crates/mcp/src/backend.rs:380`; its `Backend` impl at L485) and `apps/pcbcraft-cli` |
| `run_usage`: what a run used of its budgets ([`lib.rs` L413-L416][usage]) | #1103 per-phase timing (`crates/mcp/src/timing.rs`, `PhaseDetails` at L88), extended with plugin phases |

## 3. Adapter boundary

**Where it lives (proposal).** An engine module, `crates/engine/src/plugin_host.rs`, behind a new
`plugins` feature, implementing `craft_plugin::PluginHost` over `Session`, as SolidCraft's engine
does behind its own `plugins` feature ([`plugin-runtime.md` L371][runtime-platforms]). Runtime glue
(the worker, Stop, the `plugin.*` commands) goes in `crates/app` for the live editor and in
`crates/mcp` and `apps/pcbcraft-cli` for headless use. *Alternative:* a small `crates/plugin-host`
crate over `pcbcraft-engine` and `craft-plugin`, so the engine has no feature (question 1).

**What it owns.**

- **Catalog.** The first proof uses an explicit allowlist of reviewed read commands and ordinary
  edits scoped to the open project, enforced identically for discovery (`command_catalog`, trait
  L440, returning their existing `CommandSchema` contracts, [L317-L341][schema]) and execution
  (`run_command` refuses any unlisted id before `Session::execute`). An editable `SessionScope`
  admits every engine command (`session_scope.rs:33-35`), including `project.new`, so the host
  never relies on `SessionScope` or namespace exclusions alone. `effect` is `read` when
  `is_read_command` admits the id (`session_scope.rs:75`) and `edit` otherwise. Left out of the
  first allowlist: project-replacing commands (`replaces_project`: `project.new`,
  `project.import_kicad_schematic`, `lib.rs:5168-5170`), session history (`edit.undo`, `edit.redo`,
  `lib.rs:5161-5162`), `headless_only` commands (`lib.rs:5176-5178`), `library.load_source` and
  `library.remove_source` (`library/sources.rs:1556-1563`: they change the library catalog
  without moving the project revision, `lib.rs:6500-6506`, `sources.rs:1447-1449`, so a run
  could not adopt them as a history entry, section 5, rule 6), the window namespaces
  (`backend.rs:33`: `view.`, `window.`, `arrangement.`, `app.`, `file.`, `ui.`), and `plugin.*`.
  The allowlist expands only as commands are verified to fit the transaction; any host commands
  added later carry permission groups, as SolidCraft's `file`, `doc`, `app` and `plugin` groups
  do ([`plugin-runtime.md` L119-L135][runtime-surface]).
- **Scratch session.** `begin_transaction` (L442) builds the scratch from the committed
  `Arc<Project>` and revision, as `preview_edit` does, with the caller's `SessionScope` and the
  caller's library catalog, custom sources included: it shares the caller's `Arc<Catalog>`
  rather than taking the bundled default that `preview_edit`'s `..Self::default()` gives
  (`lib.rs:8027`, `lib.rs:5811`), so `schematic.place_symbol` resolves the same definitions in a
  run as outside it (`lib.rs:7584-7606`). A read-only caller gets a read-only scratch, so its
  edits are refused as `out_of_scope`.
- **Review tokens stay inside one run.** Runtime review state lives in the session that made it:
  the `annotate.preview` token (`annotation.rs:308-310`), the relation and board setup preview
  tokens, the ERC report. It is dropped with the scratch, so a later run's `annotate.apply`
  gets "unknown or replaced annotation preview" (`annotation/apply.rs:98-108`). Preview and
  apply must happen in the same run; a guest that wants a human to review a proposal returns it
  as its result. The editor's review opens in project scope and can repeat a project-scope preview
  with the same options (`crates/app/src/annotation_review.rs:78-116,165-174`); only its selection
  scope is one sheet's (`annotation_review.rs:151-164`): a guest's cross-sheet `part_instances` is not (question 9).
- **Adoption.** `commit_transaction` (L443) publishes the scratch's final snapshot as one history
  entry (`publish_change_checked`) only if two conditions hold. First, the candidate must keep the
  base snapshot's project identity (`Project::same_document`, `lib.rs:5647-5649`; a replacement
  such as `project.new` allocates a fresh UUID, `lib.rs:7436-7439`): a mismatch is refused and
  leaves the open project and history unchanged. Second, since `begin_transaction`, the live
  `Arc<Project>` must still be the base by `Arc::ptr_eq` (a save swaps in the saved name and
  layout without moving the revision, `adopt_saved_metadata`, `lib.rs:5924-5983`; publishing over
  it would drop them), the revision and `generation()` must be unchanged, and `cache_identity()`
  (`library/sources.rs:1110-1116`) must be the same `Arc` by `Arc::ptr_eq` (as the app's
  `parts_browser/results.rs:38`; `==` on `Arc<()>` is always true). Every live catalog change
  (source load, refresh, library publish, removal, failed refresh, bundled library off) moves the
  generation (`sources.rs:1085`, `1172`, `1208`, `1216`), not the revision. Any live mismatch
  fails `stale_revision` and changes nothing. Neither `publish_change_checked` nor the scratch
  (`lib.rs:5825`) tells an edit observer, so the host then calls `report_committed`
  (`lib.rs:7063`) once as `plugin.run` with the package hash, and recovery
  (`crates/app/src/autosave.rs:62-66`) journals the adopted documents.
- **Rollback.** `rollback_transaction` (L453) drops the scratch.
- **Cancellation.** `is_cancelled` (L512) reads a flag that Stop in the editor, or the MCP
  caller's cancellation, sets. `progress` (L497) goes to the status bar or an MCP progress
  notification.
- **`design_token`** (L437; [`DesignToken`, L48-L61][token]): `document_id` is the project UUID
  (`Project.id`, `lib.rs:5349`) joined with `history_root_revision` (`lib.rs:5992`), so a reopen
  gives a fresh identity as the contract asks; `revision` is the session revision (`lib.rs:5894`).

**What it never does.** It adds no second editing API: every guest edit is an ordinary command
through `Session::execute`. It never changes files directly. It never depends on SolidCraft's app
or engine crates, only on `craft-plugin` and `craft-plugin-wasm` (RFC 0002 6b, [L247-L251][rfc0002-6b]).

## 4. First-version capabilities

Offered: `commands@0.2`, served for `commands`, `log`, `control` (progress, cancelled) and
`clock`, plus `design@0.1` (`design-state`), all imports of world `command-plugin` ([WIT L185-L196][wit-world]).

Not yet: `files` (no folder grants, so `read-file` and `write-file` are always refused),
`storage`, `forms`, `user-storage`, and the importer, exporter, panel, dialog and screen worlds.

No network: the runtime refuses `fetch`, `wasi:sockets` and `wasi:http` imports ([`native.rs` L1054-L1062][native-net];
RFC 0002 Decision 3). No file or process access is ever inherited from the caller: the first
allowlist holds only open-project engine commands, and the engine crate does no file I/O (it has no
`std::fs` use outside tests); a later `file` group would get its own grants, never the caller's scope.

## 5. Transaction rules

1. One successful edit run = one validated transaction on the same open project
   (`Project::same_document`, section 3) = one Undo step and one Redo step; a candidate with a
   different project identity is refused and leaves the open project and history unchanged.
2. A refused call poisons the run, even if the guest catches the error and returns success
   (the runtime's `failed` slot, [`native.rs` L336-L343][native-fail]).
3. A guest error, trap, cancel, exhausted fuel, memory, host calls or deadline, or invalid result
   JSON rolls back ([`native.rs` L1240-L1262][native-commit]): project, revision and history stay as they were.
4. A human edit, a live library catalog change or a save that replaces the snapshot during the run
   fails adoption with `stale_revision` (section 3): the project is unchanged; the run is never
   repeated on the UI thread. A save that changes nothing returns and keeps the same `Arc`
   (`crates/storage/src/layout.rs:55-56`, `lib.rs:5934-5935`), so the run is still adopted.
5. Runs execute off the UI thread; only the adoption touches the live session.
6. Reads never add history: a run whose scratch revision did not move commits nothing; review
   tokens and ERC reports die with the scratch, and library source loads stay outside the allowlist.

## 6. Discovery gap

The WIT `commands` interface has only `run` ([WIT L68-L71][wit-commands]). A guest cannot list or
describe commands: it must be built against a catalog it already knows, and cannot check a
command's schema or whether the session admits it.

**Proposal.** An additive interface in the shared WIT, for example `catalog` with
`list(filter, cursor, limit)` and `describe(ids)`, bounded in count and bytes, filtered to the
host allowlist, the commands the manifest lists and the session admits, and carrying a catalog
revision so a guest can cache. PCBCraft would serve it from what MCP already has, batched `describe_commands`
(#1094; `crates/mcp/src/tools.rs:279`, at most 64 ids, L23) and `catalog_revision` (#1140;
`crates/engine/src/command_api.rs:104`), and, once it lands, from the paged compact catalog that
the still-open #1114 proposes; until then `list` pages over the filtered catalog in the adapter.
Being additive, it would be a new minor WIT version. Where should that change be reviewed: in
SolidCraft, or in the crates' own repository once they move there (RFC 0002 6b.5)? (question 5)

## 7. Dependency plan

- `craft-plugin` and `craft-plugin-wasm` as git dependencies by `rev`, like the SolidCraft crates
  today. `deny.toml` already admits them: `unknown-git = "deny"`, `required-git-spec = "rev"`,
  `allow-git` = the SolidCraft repository (`deny.toml:95-98`). No vendoring.
- Licenses: both crates are `MIT OR Apache-2.0` ([SolidCraft `Cargo.toml` L11][sc-cargo]);
  Wasmtime's `Apache-2.0 WITH LLVM-exception` is already allowed (`deny.toml:13`). No new exception.
- Wasmtime (48.0 at that revision) is a dependency of `craft-plugin-wasm` on x86-64 and AArch64
  only ([`craft-plugin-wasm/Cargo.toml` L20-L23][wasm-cargo]); PCBCraft depends on that crate only
  under the `plugins` feature. `craft-plugin`'s own dependencies are already in `Cargo.lock` at
  compatible versions (`naga` 30, `image` 0.25, `schemars` 1, `semver` 1, `url` 2). Their
  workspace-inherited features would join ours (SolidCraft's `serde_json` has `float_roundtrip`);
  the dependency PR checks that this changes no PCBCraft output.
- [ATTRIBUTION.md](../../ATTRIBUTION.md) gets an entry naming the revision and what PCBCraft adapted.
- **Open choice.** The UI, viewport, egui and `winit` pins are at `de3c68956eeb`
  (`Cargo.toml:21-34` and 88-95), and so is the app's own `solidcore-record` for the viewport's
  `Vec3` (`crates/app/Cargo.toml:60`); the workspace SolidCore pins are at `f8c2d0d9db0c`
  (`Cargo.toml:36-41`), so `solidcore-record` is locked at both revisions today. Either move the
  whole `de3c68956eeb` group, the app pin included, to one revision that also carries the plugin
  crates, or allow one more revision for the two plugin crates alone (question 3).

## 8. Web build

The wasm32 editor keeps the command descriptions and `plugin.inspect`, and refuses `plugin.run`
with a clear "no execution host" error, as SolidCraft's browser build does
([`plugin-runtime.md` L371-L375][runtime-platforms]). Running plugins in the browser's own
WebAssembly engine (RFC 0002 section 6, [L120-L122][rfc0002-web]) is a later, separate study.

## 9. Pull request sequence

Each is a focused pull request after this note is reviewed.

1. **Dependency:** the two crates at the agreed revision, the `plugins` feature, ATTRIBUTION.md,
   `cargo deny` clean, the web build unchanged.
2. **Adapter and transaction,** tested from Rust with no guest: two edits make one Undo/Redo step,
   discovery and execution enforce the same allowlist, a refused command poisons, attempting a
   project replacement (such as `project.new` through the host, or adopting a candidate with a
   different `Project.id`) is refused and leaves the open project and history unchanged, an edit
   or a snapshot-replacing save meanwhile gives `stale_revision`, a save that keeps the snapshot
   `Arc` still adopts, cancel changes nothing, a read-only scope refuses edits, reads add no
   history, recovery hears an adoption once.
3. **Proof tool:** `plugin.inspect` and `plugin.run` over MCP, the CLI and the live editor, with
   original fixture components (one read, one two-edit run; exhaustion, trap, forbidden call,
   stale hash, cancel). SolidCraft's fixtures are a model, not copied.
4. **Ordered batch** without a language: one MCP call taking `[{command, args}]` through the same
   transaction (#1102).
5. **Guest-side discovery** (section 6), once the WIT change is agreed.
6. **Matched benchmarks** (section 10).

Later, not scheduled: phase 3 (install, enable, host-drawn forms), phase 4 (a Python/WASM
interpreter, evaluated separately; none is chosen here) and phase 5 (saved procedures).

## 10. Benchmark plan

- **Workflows:** 10, 100 and 1,000 operations on original fixtures generated by commands (place,
  move, set fields, add tracks), never from third-party designs.
- **Columns:** sequential MCP calls; one ordered batch (PR 4); one Rust/WASM plugin run (PR 3);
  direct engine calls from Rust. The Python/WASM column stays empty until phase 4.
- **Measures:** all those #100 lists, recorded through the #1103 timing records where they fit:
  cold and warm start (compile, instantiate); component and interpreter reuse (interpreter
  reuse only once phase 4 adds the Python/WASM column); WIT/JSON overhead; scratch-session
  costs; geometry and connectivity recalculation; publication (adoption of the scratch result);
  memory (peak); response sizes; LLM round trips; and UI responsiveness (live editor, frame
  times during a run). Wall time per workflow and per operation is reported beside them.
- **Hypotheses, not promises:** a simple edit in 1-10 ms, a warm script start under 100 ms,
  100 edits under 1 s.

## 11. Open questions for the maintainer

Each with our proposed default.

1. **Placement.** An engine module behind `plugins`, or a separate `crates/plugin-host`?
   *Default: the engine module.*
2. **Capabilities.** Is section 4's list right for a first version? *Default: yes; `files` and
   `user-storage` wait for a real use.*
3. **Revision.** One SolidCraft revision for the `de3c68956eeb` group (the app's
   `solidcore-record` pin included) and the plugin crates, or a second revision? *Default: one revision, bumped in the dependency PR.*
4. **Adoption.** One history entry of the existing `HistoryEntry::Project` kind, requiring the
   candidate to keep the base project identity (`same_document`) and refusing when the live
   snapshot, revision or library catalog moved? *Default: yes.*
5. **Discovery.** Is an additive `catalog` interface wanted in the shared WIT, and where is it
   reviewed? *Default: yes, reviewed in SolidCraft.*
6. **Packages.** In the first version, `plugin.run` takes an explicit package path and hash, with
   no install flow? *Default: yes.*
7. **Web.** Descriptions and inspection only, with "no execution host" refusals? *Default: yes.*
8. **Batch.** The ordered-batch tool's name and step bound? *Default: `engine.execute_batch`, at
   most 256 steps.*
9. **Review across runs.** Review tokens stay inside one run; the editor can repeat a project-scope
   preview, not a guest's cross-sheet selection (section 3). Should a later version carry review
   state out of a run? *Default: no; reconsider with phase 3's host forms.*

[sc]: https://github.com/tangency-labs/solidcraft/tree/c8d28cfcfd7d682e6f6e97ad0e74e3eb128b4247
[sc-cargo]: https://github.com/tangency-labs/solidcraft/blob/c8d28cfcfd7d682e6f6e97ad0e74e3eb128b4247/Cargo.toml#L11
[host]: https://github.com/tangency-labs/solidcraft/blob/c8d28cfcfd7d682e6f6e97ad0e74e3eb128b4247/crates/craft-plugin/src/lib.rs#L409-L548
[usage]: https://github.com/tangency-labs/solidcraft/blob/c8d28cfcfd7d682e6f6e97ad0e74e3eb128b4247/crates/craft-plugin/src/lib.rs#L413-L416
[schema]: https://github.com/tangency-labs/solidcraft/blob/c8d28cfcfd7d682e6f6e97ad0e74e3eb128b4247/crates/craft-plugin/src/lib.rs#L317-L341
[token]: https://github.com/tangency-labs/solidcraft/blob/c8d28cfcfd7d682e6f6e97ad0e74e3eb128b4247/crates/craft-plugin/src/lib.rs#L48-L61
[wit]: https://github.com/tangency-labs/solidcraft/blob/c8d28cfcfd7d682e6f6e97ad0e74e3eb128b4247/crates/craft-plugin/wit/plugin.wit
[wit-commands]: https://github.com/tangency-labs/solidcraft/blob/c8d28cfcfd7d682e6f6e97ad0e74e3eb128b4247/crates/craft-plugin/wit/plugin.wit#L68-L71
[wit-world]: https://github.com/tangency-labs/solidcraft/blob/c8d28cfcfd7d682e6f6e97ad0e74e3eb128b4247/crates/craft-plugin/wit/plugin.wit#L185-L196
[native]: https://github.com/tangency-labs/solidcraft/blob/c8d28cfcfd7d682e6f6e97ad0e74e3eb128b4247/crates/craft-plugin-wasm/src/native.rs
[native-fail]: https://github.com/tangency-labs/solidcraft/blob/c8d28cfcfd7d682e6f6e97ad0e74e3eb128b4247/crates/craft-plugin-wasm/src/native.rs#L336-L343
[native-net]: https://github.com/tangency-labs/solidcraft/blob/c8d28cfcfd7d682e6f6e97ad0e74e3eb128b4247/crates/craft-plugin-wasm/src/native.rs#L1054-L1062
[native-commit]: https://github.com/tangency-labs/solidcraft/blob/c8d28cfcfd7d682e6f6e97ad0e74e3eb128b4247/crates/craft-plugin-wasm/src/native.rs#L1240-L1262
[native-store]: https://github.com/tangency-labs/solidcraft/blob/c8d28cfcfd7d682e6f6e97ad0e74e3eb128b4247/crates/craft-plugin-wasm/src/native.rs#L1317
[wasm-cargo]: https://github.com/tangency-labs/solidcraft/blob/c8d28cfcfd7d682e6f6e97ad0e74e3eb128b4247/crates/craft-plugin-wasm/Cargo.toml#L20-L23
[runtime]: https://github.com/tangency-labs/solidcraft/blob/c8d28cfcfd7d682e6f6e97ad0e74e3eb128b4247/docs/plugin-runtime.md
[runtime-life]: https://github.com/tangency-labs/solidcraft/blob/c8d28cfcfd7d682e6f6e97ad0e74e3eb128b4247/docs/plugin-runtime.md#L14-L58
[runtime-surface]: https://github.com/tangency-labs/solidcraft/blob/c8d28cfcfd7d682e6f6e97ad0e74e3eb128b4247/docs/plugin-runtime.md#L119-L135
[runtime-platforms]: https://github.com/tangency-labs/solidcraft/blob/c8d28cfcfd7d682e6f6e97ad0e74e3eb128b4247/docs/plugin-runtime.md#L369-L375
[plugins]: https://github.com/tangency-labs/solidcraft/blob/c8d28cfcfd7d682e6f6e97ad0e74e3eb128b4247/docs/plugins.md
[rfc0002]: https://github.com/tangency-labs/solidcraft/blob/c8d28cfcfd7d682e6f6e97ad0e74e3eb128b4247/docs/rfcs/0002-plugins.md
[rfc0002-web]: https://github.com/tangency-labs/solidcraft/blob/c8d28cfcfd7d682e6f6e97ad0e74e3eb128b4247/docs/rfcs/0002-plugins.md#L120-L122
[rfc0002-6b]: https://github.com/tangency-labs/solidcraft/blob/c8d28cfcfd7d682e6f6e97ad0e74e3eb128b4247/docs/rfcs/0002-plugins.md#L243-L251
