# MCP command API

## Command API version

`list_commands` returns full command descriptors, including titles, summaries
and parameter schemas, as its first text part. Use `detail: false` for a
compact list. Without `filter`, the compact list, together with the metadata
part, stays within 40,000 characters however large the catalog grows. That
leaves room for the JSON escaping of the reply under the 50,000 characters
beyond which some clients move a tool result to a file the agent cannot open
(#636). It lists commands
by static usage rank in three tiers:

1. the most used commands, with their IDs, opening summary sentences and window
   scopes; tier 1 is guaranteed half of the characters left for the list;
2. less common commands, with their IDs and titles (and window scopes);
3. every other command, folded into one line per namespace, such as
   `{"namespace": "pcb", "more": 12, "summary": "12 more pcb commands: use search"}`.
   Should those lines not fit, or crowd top commands out of tier 1, they fold
   into one `{"more": N, "summary": "N more commands: use search"}` line.

To walk the catalog, collect only entries with both `id` and `summary`.
When more summaries remain, `structuredContent.next_cursor` is an opaque
string. Pass it as `cursor` to `list_commands` (no filter, `detail: false`
or omitted). The overview's text parts do not change. Each further page
uses the same 40,000-character text budget and contains only tier-1-style
entries, starting with the title-only previews, then the folded commands.
The last page omits `next_cursor`. The cursor remembers `allowed_only`;
omit it or repeat the same value. A cursor takes precedence over
`if_none_match`. A change to the catalog revision, session scope or ordered
list of eligible command IDs (even a change in discovery order that breaks
a rank tie without changing the revision) returns
`{"catalog_changed":true,"catalog_revision":"...","message":"..."}`
instead of commands: discard the walk and restart without a cursor or
cache validator. Malformed cursors and incompatible arguments return
`invalid_params`.

Folded lines carry no `id`. Searching with `filter` (a command's ID, or for
example `"pcb."` for a namespace) finds every command, folded ones included,
and `describe_commands` describes them. While the whole catalog fits, every
command is listed as in tier 1, most used first. The ranks are a static table,
`SEEDED_USAGE_ORDER` in `crates/engine/src/command_rank.rs`, hand-seeded around
common schematic and board workflows and meant to be tuned from recorded
command usage (`usage_order_from_counts`); they sit beside the catalog, so
descriptors, their contracts, `catalog_revision` and `command_api_version` do
not change with them. With `filter`, every compact match carries its ID,
opening summary sentence and window scope. Passing a `filter` that is non-empty after trimming runs the
shared ranked keyword and EDA-synonym search across command IDs, titles and
summaries and returns the matches in ranked order in both modes. Every word must
match; for a search of three or more different words, up to ten commands that miss
only one of them follow the full matches. With `detail`
true or omitted, a filtered search returns full summaries and parameter schemas
for at most the top 5 matches and compact descriptors without a parameter
schema for any further matches, so a caller can invoke one of the top 5 in one
round trip but needs `describe_command` for a later match's parameter schema
before invoking it. With `detail: false` every match is compact. A whitespace-only `filter` counts as
absent: the unfiltered catalog comes back, honoring `detail` (full
descriptors by default, the three-tier compact list with `detail: false`),
without the top-5 cap.
In a headless session, a command its scope refuses also carries
`"allowed": false`, and `allowed_only: true` leaves those commands out (before
applying the top-5 detail cap on filtered searches); see
[read-only sessions](headless-mcp.md).
The built-in Assistant requests the compact list to stay within its tool
output limit and uses `describe_commands` in small batches (around 8–10
commands, or fewer for large schemas; the tool itself accepts up to 64 IDs in
one round trip) when inspecting multiple commands, or `describe_command` for an
individual command's full descriptor. Builds from before the `detail` option was added reject that
argument, so omit it when requesting full descriptors from those builds. A
second text part reads
`{"command_api_version": 5, "catalog_revision": "<64 hex digits>", "capabilities": ["command_api", "error_codes", "version_check", "deprecation_warnings"]}`,
plus `scope` in a headless session. The result's `structuredContent` holds the
same fields and the listed commands under `commands`, so a client that reads
only `structuredContent` gets the same list as the first text part. Both lists
honor `filter`, `allowed_only` and `detail` (the compact list ranks and folds
only the commands left after `allowed_only`). The
`catalog_revision` covers the unfiltered catalog. `describe_commands` uses the same two-part text and
`structuredContent` envelope: `commands` holds the requested descriptors in
order, with the same `"allowed": false` marks when out of scope, and per-entry
`{"id", "error"}` objects for unknown, headless-only or live-only IDs without
failing unrelated valid entries. A headless `describe_command`
likewise returns `{"command": <descriptor>, "scope": "edit"}` as
`structuredContent`; its first text part is the descriptor and its second
`{"scope": "edit"}`. A live editor's `describe_command` returns the descriptor
as text only.
These are three separate things:

- `command_api_version` is one number for the whole public command contract,
  `COMMAND_API_VERSION` in `crates/engine/src/command_api.rs`. It rises only
  when a published change breaks existing callers, by an explicit decision, and
  never falls. Version 2 raised the version for the semantic changes to
  `annotate.preview` (Browser page order, 1.27 mm grid-band sorting, lowest-unit-ID
  multi-unit representative selection) and `annotate.apply` (preserving internal
  reference numbers when writing display names). Version 3 raised it for the
  copper-zone layer selectors described [below](#version-3). Version 4 records the [reference copper selector](#version-4).
- `catalog_revision` is the SHA-256 of every command this session describes,
  sorted by id, with object keys sorted and titles, summaries and descriptions
  included. It changes whenever a command is added or removed or a description
  changes, so a client can drop cached discovery data; a new revision alone
  does not mean existing callers are incompatible. It covers the whole catalog
  of full descriptors regardless of `filter` or `detail`. A live editor
  (project, window and `ui.` commands) and a headless session (project commands)
  describe different catalogs, and
  builds differ, so each reports its own revision.
  Pass a revision you already hold as `if_none_match` to `list_commands`:
  while it is still the current revision the reply is only
  `{"unchanged": true, "catalog_revision": "..."}` (plus `scope` in a
  headless session, so you can confirm your cached list, with its
  `"allowed": false` marks, was read under the same scope), as its one text
  part and `structuredContent`, whatever `detail` or `allowed_only` say. A
  call with a non-empty `filter` always returns its search hits, because the
  revision covers the catalog's descriptors, not search ranking or synonyms.
  Any other value returns the same full or compact list as a call without it.
  The live MCP bridge keeps the editor's catalog for the connection, keyed by
  this revision: `list_commands`, `describe_command` and `describe_commands`
  ask the editor whether its revision is unchanged (raw live clients do the
  same with `{"method":"engine.commands","params":{"if_none_match":"..."}}`,
  answered by `{"result":{"unchanged":true,"catalog_revision":"..."}}`)
  and reuse the cached descriptors while it is. A new revision replaces the
  cache; a change of session scope, or a failed or lost request, drops it,
  so the next call discovers the whole catalog again. An older editor ignores `if_none_match` and always
  sends the whole catalog.
- `capabilities` names the optional protocol features this build offers; a
  feature added later is appended and none is removed. Command schemas from
  `list_commands`, `describe_command` and `describe_commands` say which commands
  and parameters the running build supports.

None of them is the MCP `protocolVersion` negotiated by `initialize`,
`serverInfo.version` (the build's version) or a native file-format version,
and none is saved in projects.

[`docs/schemas/command-contracts.json`](../schemas/command-contracts.json) is a
snapshot of every command's contract. It contains `command_api_version` and
two sorted command maps, `commands` for project commands and `window_commands`
for window and `ui.` commands. Each command is expanded across lines so changes
to different parameters can merge. Object keys are sorted. The snapshot omits
command IDs from the entry bodies and drops prose and deprecation annotations
from commands and schemas. Values of `const`, `default`, `enum` and `examples`
are kept whole. The engine and app tests compare the described commands with it
and label detected differences. If either parameter schema contains `$ref`,
`$dynamicRef` or `$recursiveRef`, every difference in it is conservatively
breaking: an unchanged reference may reach any target, including a property
or array item used under `not` elsewhere. The classifier does not resolve
reference targets or their polarity. The same conservative treatment applies
if either schema contains `unevaluatedProperties` or `unevaluatedItems`, even
nested: a locally looser alternative can stop evaluating a property or item,
so an unchanged outer restriction can refuse a formerly valid call. Both
scans also include data values, which can cause extra breaking labels. If
unequal schemas in these guarded contexts produce no child diagnostic (for
example, removing an empty map), the whole schema is reported as breaking.
Without references or unevaluated keywords, the rules are:

- compatible, when every call the old schema accepted is still accepted: a
  command added, an optional parameter added to an object that refuses
  unknown names (`additionalProperties: false` and no `patternProperties`,
  as every command's top-level parameters are), a required parameter made
  optional, enum values added, a type widened (`integer` to `number`
  included), a bound loosened, a `pattern`, `format`, `const`, `multipleOf`
  or `uniqueItems` dropped, `additionalProperties`, `items` or `propertyNames`
  loosened, `anyOf` alternatives appended, an `anyOf` added where one
  alternative is only a `required` list of names the old schema already
  required (every old call matches it), `dependentRequired` added or extended
  on a closed object while keeping existing entries unchanged and triggering
  only on parameter names absent from the old schema's `properties`, a `$defs`
  or `definitions` entry added, `examples` changed, or an equal-length
  `prefixItems` child loosened;
- breaking otherwise: a command or parameter removed, a parameter newly
  required, enum values removed, a type narrowed or added, a bound tightened or
  added, a `pattern`, `format`, `const` or `multipleOf` added or changed, a
  `default` added, changed or dropped (also by replacing a schema that
  carries one with one that accepts anything), a `$defs` or `definitions`
  entry removed or changed in any way (a definition may be used under `not`,
  where loosening it refuses calls), a property added to an object that
  accepted unknown names (a call may already pass that name with another
  value), a changed `prefixItems` length or a tightened child, any `oneOf`
  change (a value may then match two alternatives) unless no value can match
  two of them: `null` beside one other type, or objects told apart by a
  required text `const`, alone or beside one `null` arm, compare as ordinary
  schemas, so appending such an object is compatible, any
  change under a keyword compared as a whole (`not`, `allOf`, `$ref`, `if`,
  `then`, `else`, `patternProperties`, `dependentRequired`,
  `dependentSchemas`, `dependencies`), and any change under a keyword without
  a rule.

The rules apply at every depth of a schema. Against an unchanged snapshot,
a detected breaking difference fails the tests until `COMMAND_API_VERSION`
is raised. After the raise, or for other detected differences, the failing
test prints the section to copy into the snapshot. Rewriting a snapshot in
the same commit instead needs comparison with a retained prior snapshot.
The snapshot drops a removed command; an id that comes back later is an
addition.

The tests see only the described parameter schemas. Changed units, a changed
result or meaning, and a stricter check the schema does not express need the
same explicit decision with no failing test to prompt it; and they cannot tell
whether a new default keeps the old behaviour. They also compare the code with
the snapshot in the same commit, so a breaking change committed together with
a rewritten snapshot passes them. When the pull request’s target commit has a snapshot, CI on
a pull request also compares that `command-contracts.json` with the pull
request's checked-out merge result as part of the engine tests. The same
classifier is available locally with `cargo run -p pcbcraft-engine --example
command_contracts_against_base -- BASE.json HEAD.json`. The comparison fails when the
classifier detects a breaking difference in either section without a raised
`command_api_version`, or when the version falls. If the target commit has no
snapshot, the workspace tests check the first snapshot against discovery
instead. The cross-revision check sees only recorded contracts, so a changed
meaning still needs review, and it cannot tell whether a raise was the right
decision; a review must still read
every change to `command-contracts.json`.

For [class-to-class clearance](../formats/net-classes.md#class-to-class-clearance),
`net_classes.create` and `net_classes.update` accept optional `clearance_to`,
and pair results include `class_pairs` only when an entry applies.
`net_classes.remove` refuses to remove a class named by another class's
`clearance_to` even with `rebind`, which rebinds net assignments and parallel run limits. Because
the refusal applies only to these new references, the command API
version does not change.

A field added to a command's result is compatible: clients ignore result
fields they do not know, and existing fields keep their meaning. For example,
`pcb.add_tracks` returns `track_ids` (the route's segments in path order),
`via_ids` (layer-change vias, in vertex order) and `replacement_track_ids` (new
legs split from shoved tracks by `replacements`), and with `corner_radius_nm` also
`reduced_corners` and, once published, `arc_ids`; `pcb.add_via` returns `via_id`, `pcb.add_zone` returns
`zone_id` and `pcb.add_drawing` returns `drawing_id`, beside the
`revision` it already returned. The schematic commands that create a sheet, a
hierarchical label, a text note or a symbol return its ID in the same way; see
[headless MCP](headless-mcp.md). This needs
no change to the snapshot or to `COMMAND_API_VERSION`.

### Stating a version

Pass optional `version` to `execute` to pin the `command_api_version` from
`list_commands`. There is no per-command version. Omitting `version` runs
against the session’s current API. The MCP tool accepts a positive JSON
integer (for example `1`, not `1.0`, `"1"` or `null`). Check the serving
session’s `version_check` capability before pinning. Legacy MCP backends that
do not implement pinning refuse a pin without dispatching; unpinned calls
still work.

The MCP bridge and raw live clients that need a guarantee across editor versions
use `engine.execute_versioned` with a required non-null `params.version` beside
`params.command`. Use the `command_api_version` reported by the serving
editor's command discovery (`list_commands` over MCP, `engine.commands` on the
raw live endpoint). For example, if the editor reports version 4, the request looks like this.

```json
{"method":"engine.execute_versioned","params":{"command":"edit.undo","version":4}}
```

A missing or null pin on that method is `invalid_request`; an older editor
rejects the method rather than executing the command. Use plain `engine.execute`
for unpinned requests. A current editor also checks a non-null `version` on
plain `engine.execute` (omitted or `null` means unpinned), but a legacy editor
ignores it and may execute the command. A malformed pin on a known command
that reaches the version check returns `invalid_params` on the live endpoint.

A known, routable project, window or `ui.` command with a different API version
returns `version_mismatch` without running. Refresh the catalog and adapt the
call. Unknown commands and a missing live editor keep their existing refusals.
Outer admission checks still run first, including assistant approval, ordinary
project/window editor refusal and deferred-job expiry, busy and editor refusal.
The `ui.` handler's own checks, such as busy or native focus, run only after a
matching or omitted pin.

### Version 3

Version 3 publishes the copper-zone layer selectors as whole-object schema
constraints ([#1062](https://github.com/tangency-labs/pcbcraft/issues/1062)):
`pcb.add_zone` has a top-level `oneOf` requiring exactly one of `layer` or
`layers`, and `pcb.set_zone` has a top-level `not` refusing both together
(neither keeps the zone's layers). Version 2 required `layer` on
`pcb.add_zone`, and the classifier treats an added `oneOf` or `not` as breaking.
No request valid under version 2 is refused or changes meaning: a
single-layer `layer` request is still accepted by both commands, and neither
command accepted `layers` before.

### Version 4

The contract for `pcb.check_reference_copper` now requires exactly one of
`profile` and `references`. Use a saved profile or supply the references directly.
The version applies to the entire command API, so a client pinned to version 3
can receive `version_mismatch` even on unrelated commands such as `edit.undo`.
Refresh `list_commands`, check the schemas for the commands you use and update
the pin to the version the editor reports.

### Version 5

`pcb.apply_update` now refuses selected part removals above the board's limit
without `confirm_removals: true`. Check the [selected removal list](../pcb/single-board-update.md#confirming-removals)
from `pcb.preview_update` before confirming. The default limit is 10; change it
with `pcb.set_removal_limit`. Refresh discovery before updating a version pin.

### Deprecated commands and parameters

Mark a command or top-level parameter deprecated for at least one release
before removing it. Discovery annotates the command or its schema under
`params.properties` with `"deprecated": true` and
`"x-deprecation": {"since": "0.2.0", "replacement": "new_name"}`. The
replacement is a command id or parameter name, or `null` when there is none.
Marking a deprecation changes discovery and its catalog revision, not the
command contract snapshot or the API version.

A successful call that uses something deprecated still returns its ordinary
result as the first MCP text part. A second text part carries
`{"warnings": [...]}`, and `structuredContent` carries
`{"result": <the result>, "warnings": [...]}`. Each entry has `code`
(`deprecated`), `command`, `parameter` (`null` for a whole command), `since`,
`replacement` and a human-readable `message`. Passing a deprecated parameter
explicitly counts as use even when its value is `null` and the command accepts
it. The live endpoint puts `warnings` beside `result`; failures and successes
without warnings keep their previous execution reply shape. The
`deprecation_warnings` capability indicates support. No production command or
parameter is deprecated yet.

## TypeScript clients

Import [`CommandSignatures`](../schemas/pcbcraft_commands.d.ts) as a type.
The keys are command IDs, not MCP tool names. Use the single options object
as `params` for `execute`, even for an empty schema (`{}`). For example,
from the repository root:

```ts
import type { CommandSignatures } from "./docs/schemas/pcbcraft_commands";

type ListComments = CommandSignatures["comment.list"];
const params: Parameters<ListComments>[0] = { resolved: false };
const request = { name: "execute", arguments: { command: "comment.list", params } };
```

Pass `request` to your MCP client's tool caller. `ReturnType<ListComments>`
describes the command payload, not the transport promise or MCP envelope.
It is `unknown` when the snapshot supplies no response schema. The file
provides no runtime implementation. Use strict null checks and
`exactOptionalPropertyTypes` to distinguish omitted fields from `null`.

Check `list_commands` and `describe_command` for the connected session first.
The snapshot includes project and window commands; window commands require a
live editor, and the build and session permissions may further restrict calls.
The types describe structure, not runtime validation of bounds, patterns,
conditional requirements or arbitrary `oneOf` exclusivity.

Open records such as `pcb.waive_finding`'s `finding` accept both interface
values without a string index signature and object literals with extra fields.
Neither form can omit required fields. An unconstrained record with no declared
fields uses TypeScript's `object`; this also admits arrays and functions, so
send a JSON object. Maps with a declared value type still use `Record`.

After updating `docs/schemas/command-contracts.json`, run
`python scripts/generate_command_types.py` from the repository root and commit
both files. To check for drift without rewriting the file, run
`python -B scripts/generate_command_types.py --check`. CI's `library-schemas`
job discovers `test_current_catalog` in `scripts/test_command_types.py`, which
compares the generated bytes with the committed declaration.

Check the client examples separately with TypeScript 5.9.3:

```sh
tsc --strict --exactOptionalPropertyTypes --noEmit scripts/test_command_types.ts
```

## Error codes

A tool call that fails after its arguments were accepted is still a result with
`isError: true` whose first text part is the message, as before. (Argument
faults caught by the MCP tool validator, such as a missing `command`, remain a
JSON-RPC `invalid params` error without a PCBCraft code.) A second text part, also given as the result's
`structuredContent`, reads
`{"error": {"code": "stale_revision", "message": "...", "details": {"current_revision": 12}}}`.
Branch on `code`, never on the message: messages may be reworded, codes are
not. `details` is an object, empty unless the table says otherwise; its keys are
only ever added. The live editor endpoint answers a failed request with
`{"error": message, "code": ..., "details": {...}}`; a reply without a code, from
an older editor, reads as `unavailable`. A well-formed code from a newer editor
that this list does not have yet is passed through unchanged; treat a code you
do not know like `unavailable`. Missing or non-object details in a live reply
read as an empty object. The table describes failures produced by this build;
a malformed reply from another editor may omit the facts it describes.

| Code | Meaning |
| --- | --- |
| `unknown_command` | No command has the requested id. |
| `invalid_params` | The parameters are a non-null scalar or array, name a parameter the command does not describe, leave out a required one, have the wrong type or range, or fail the command's own checks. Some command checks name the rule in `details.reason`, such as the [matching-group refusals](../formats/matching-groups.md#refusals). When a board edit (adding, moving or pasting copper, moving footprints or changing a pad) is refused because it would connect two nets, `details` says where: `nets` (the two net names), `edited` (`id` and `kind` of the edited track, via, arc or pad, plus `segment` for a `pcb.add_tracks` track or `vertex` for its via), `obstacle` (`id` and `kind` of the copper it touches), `layer` (the copper layer ID, or `null` when the contact spans several layers) and `at` (a point on both objects' copper, or `null` when none was found). The nets in `details` and in the message are the two that this touch joins. A join that cannot be traced to one touch, or lies in a very large copper island, keeps empty `details`. A `pcb.reshape_tracks` drag in `highlight`, `shove` or `shove_vias` mode that also violates clearance reports its clearance `blockers` instead. A `pcb.add_via` without `target` inside zones of several nets has `details.reason` `choose_via_net` and the active nets in `details.choices` (see [via net assignments](../pcb/via-net-assignments.md)). When net assignments or part memberships block `net_classes.remove` or `part_groups.remove`, `details.references` lists those records. A `pcb.route_radius` or `pcb.route_circular_guide` request whose centerline radius is below half the track width has `details.reason` `radius_too_small` with `width_nm`, `radius_nm` and `min_radius_nm` (see [radius routing](../pcb/radius-routing.md)). Other refusals have empty details. |
| `unavailable` | The command cannot run in the current state: no project is open, nothing to undo, a dialog or file operation is open in the editor, and similar; also a headless-only command sent to an open editor. When the refusal is because the open editor is held, `details.blocker` is `dialog`, `file_operation` or `project_action`, and a dialog adds `details.dialog` (`kind`, `title`, `window`, `dismiss`, as `inspect_editor` reports it). A refusal for an earlier reason, such as an inline text edit in progress, has no `details.blocker`. |
| `stale_revision` | The request was prepared against an earlier revision. `details.current_revision` gives the current one. The one exception is the refusal of a connection-file bridge after an editor restart: it carries `details.session_changed` set to `true` and no revision, and it lasts until `inspect_project` or `inspect_editor` succeeds; a read of `pcbcraft://project` counts as one, `inspect_project_page` does not ([live MCP](../mcp.md#start-a-local-connection-from-the-command-line)). For annotation, `details.part_instances` names affected parts; preview again instead of retrying a stale token. |
| `not_found` | An ID names nothing in the project, such as a deleted wire, symbol, net label, sheet or footprint. Some commands report an ID that is not of the expected form the same way, others as `invalid_params`. |
| `cap_exceeded` | The edit would pass a fixed limit, such as 256 net labels on a sheet, the sheet or wire limit, bends on a wire, or the project's object IDs, or a live `schematic.complete_packages` report would exceed the 16 MiB reply limit (nothing is edited). |
| `needs_live_editor` | A window or `ui.` command, or `inspect_editor`, in a session without an open editor. |
| `denied` | The person declined the request in the editor's assistant. |
| `cancelled` | The request was stopped, timed out or lost its connection before it finished; nothing changed. |
| `busy` | The editor is already running a request of the same kind, such as a design check, or has reached a worker or request capacity limit; retry later. |
| `no_reply` | No usable reply came back from the editor, so the command may have run; inspect before retrying an edit. |
| `connection_failed` | Connecting or sending the request failed. A failed send may still have delivered a complete request; inspect before retrying an edit. |
| `invalid_request` | The request to the live editor is malformed: an unknown method, a missing command id or a missing required version pin. |
| `version_mismatch` | The stated command API version is older or newer than the one this session serves; the command did not run. `details` gives `command`, `stated_version` and `current_version`. |
| `out_of_scope` | A known command is not allowed in the read-only session. `details.command` names it and `details.scope` is `read_only`. The check precedes revision and command parameter validation. |

A version pin is checked before the command’s parameters, including
`expected_revision`. Once that pin matches or is omitted, the read-only scope is checked.
After that, project commands that take `expected_revision` check it before
their other parameters. A stale
edit reports `stale_revision`; a malformed revision is `invalid_params`. The read-only [`pcb.plan_route`](../pcb/route-planning.md#command)
query keeps its existing `stale` plan outcome for otherwise valid requests. The
part and library document revisions that some window commands take are reported
as `unavailable` when stale, for now.

The project `revision` that results report and `expected_revision` checks is local
to one session: a counter that advances with that session's edits and project
lifecycle steps such as opening and closing a project. It is not saved with the
project and never goes back, so two sessions can report different revisions for
the same saved file. Use it only to order edits within one
session; it does not identify a saved project version across sessions.
At direct command and live control dispatch, catalog validation treats omitted
or null parameters as an empty map; required keys still apply. Other non-object
parameter values reaching that validation are `invalid_params`. At the outer
MCP `execute` boundary, omit `arguments.params` to use the same empty-map
behavior; a supplied `arguments.params: null` is a JSON-RPC `invalid params`
error. Deferred work can be cancelled or refused by capacity or live host policy
before engine validation. Once admitted, deferred copper and matching-group
edits check stale revision, then catalog parameters, then board identity like
headless execution.
After live host policy permits a window request, its catalog reports
`unknown_command` for an unknown id and `invalid_params` for unknown keys,
missing required keys or invalid value types. A host-policy refusal remains
`unavailable`, before that classification. UI commands use their separate
input lifecycle: their catalog checks ids, parameter names and required keys;
other handler refusals, including UI value checks, are `unavailable` for now.
The list is locked in
[`docs/schemas/error-codes-v1.json`](../schemas/error-codes-v1.json): codes are
only appended, never renamed, removed or reused; the engine tests fail when the
lock and the code disagree. A code that is no longer produced stays listed. A failure may move to a more
specific code in a later version: some lookups and limits still report
`invalid_params`, and some state checks `unavailable`, so treat those two as
the general cases they are. The capability
`error_codes` says a build reports them.
