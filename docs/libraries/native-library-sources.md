# Native library sources

This slice of #92 loads native symbols, footprints, category definitions and
part definitions from personal sources.
Native parts and symbols can be searched and placed through the Parts Catalog.
Native footprints are available in the assignment chooser, and manufacturer
records can be selected with their exact generic part and package. Registering, refreshing or removing a source
does not change the project, its revision, dirty state or undo history.

Open **Parts Library** from the workspace picker or **Libraries → Sources**.
The Browser separates **Project**, **Built-in** and **Sources**, with
Symbols, Footprints, Generic parts and Orderable parts under each library.
Project shows the exact definitions saved with the open project, grouped by their
original library, with deliberate local variants under **Project-only**. Its list
retains every pinned revision and shows usage and source status. Offline or
conflicting sources do not replace the project preview. **Edit copy** opens the
pinned symbol or footprint as an independent draft; reviewed application to
existing instances remains separate work. Refresh, Relocate, Remove and Delete
operate on source registrations, not Project rows.
Library folders start collapsed, and item types with no entries are hidden.
The Browser header menu offers **Expand all branches** and **Collapse all branches**.
The adjacent chevron folds or unfolds the Browser panel. Drag the
Browser's right edge or the divider beside docked Preview to change their
widths; both use the shared splitter and support Escape cancellation. Compact hosts use the full pane and
retain that width for wider layouts. The tree does not scroll horizontally.
The central list has search and a **Type** choice. Generic parts expand to their
orderable records; Orderable parts shows the same records as a flat table.
Select an item to inspect its native drawing or summary, license, available
revisions and exact dependencies in Preview. File errors and quarantined
conflicts stay with their source. Browsing does not change project state.
Right-click a generic or orderable part row and choose **Add to comparison** to
pick it; the pick stays while you change library or type. After the second pick
a **Comparison** tab opens beside **Results**, with the same table as the
[Parts Catalog comparison](#personal-discovery-preferences). **Results** shows the items
again and keeps the pair; **Close comparison** clears it.
Compact panes expose Browser, Items and Preview through a shared choice strip.
Library supports the normal split, open-beside, detach, dock and window paths,
including beside a Symbol Editor. Like definition editor panes, Library panes
are runtime workspaces excluded from saved project arrangements.

**Add library** opens a native library folder or a `pcbcraft-library-bundle/1` bundle.
On desktop, click **+** beside **Sources** in the Library Browser, or use
**Add connection** beside **Add library** on the ribbon. Choose **Git**.
Paste a credential-free HTTPS URL or absolute path and choose **Test & preview**,
or **Browse…** to a local repository. Private repositories need no release or
index. Install Git and configure authentication in your environment first;
terminal prompts are disabled. Git URL rewrites are refused; use the destination
address directly. HTTPS certificate verification is required.

The picker starts at the repository's default branch and looks for `library.json`.
One library opens directly in preview. For several, choose by name and path.
Use **Revision** to change branch or tag, or **Back → Advanced** for a manual
ref (`refs/heads/main` or `refs/tags/release`) and optional subfolder. If the
repository has too many manifests, enter `.` to preview only the root library
or enter its subfolder to target a nested library. If a revision lookup fails,
**Test & preview** retries that revision, or you can choose another from the list.
Preview reads manifests, not item records. It shows the name, origin, path, commit and
what travels with a shared project (including a local path if used).

**Connect** fetches the selected library, checks the revision, validates the
records against the catalog and verifies the offline snapshot before registration.
If the revision changed, preview again. Errors keep your inputs for correction;
**Cancel** leaves existing sources unchanged. Never put secrets in the address.

The Library workspace and Parts Catalog read the same verified native records.
After saving, selecting the Git connection in **Parts Library** shows its origin,
current resolved revision and offline availability, with **Refresh** and
**Disconnect** actions in the Sources ribbon. If **Refresh** detects local edits to
the cached snapshot, the already-loaded catalog stays in memory while the header
reports that its cache cannot reopen offline until a later verification succeeds.
On placement, the project records
each definition's origin, exact commit, folder, file and fingerprints. **Refresh**
fetches a new offer, not a project edit. Review project updates separately. The
last snapshot reopens from the personal OS cache without contacting the remote.

Offline startup tries saved sources in registration order. Already loaded libraries
keep priority. Deferred snapshots are tried together, then individually to find
usable sources without an independently usable rival. If neither step loads
anything, restore walks the deferred source IDs in ascending text order, skipping
any snapshot that disputes one already picked. It tries those picks together.
If none load, it tries the same rule in descending order. For example, two usable
rivals left in the queue favor the earlier ID. If that choice leaves a missing
footprint and nothing loads, the reverse order can restore a mutually dependent
pair instead. Only validated batches load; this does not find every possible set.

For **D** deferred snapshots, at most **D** passes run: another pass requires a
successful load. Each pass tries at most four batches (all, uncontested individual
picks, ascending, descending), each with at most one retry after dropping failures
and their rivals, plus one individual probe per snapshot. That means at most
**9 × D²** staging attempts and as many snapshot validations per restore call.
No choices or changes to project pins are saved.

A source that stays unavailable keeps its cache and shows why. A conflict names the
record. It also names the other source when the restore can tell which one holds it,
but not when the source would break a record that already resolves. Refresh or disconnect it, or remove the source that disputes it. Each registration remembers up to 8,192 distinct
revision fingerprints, including records omitted by later commits. A full history
refuses new revisions rather than forgetting old ones. A moved tag, unverifiable branch advance, changed
revision, local cache edit or failed fetch does not replace a working library.
**Disconnect** unregisters it without modifying a checkout or previously placed
project items. Only native JSON records
are fetched into the snapshot, not external model or image payloads.
Before a fetch, cleanup can reclaim unused snapshots. It keeps the registrations
read at startup and any submitted for saving during this session. If desktop
instances overlap, cleanup waits until a later launch with no other instance.

Use **Cancel fetch** during acquisition to stop Git and its transport helpers. Live MCP clients with an enabled local connection and credential use `app.library_source`
with the required `view` ID (from `inspect_editor`), `action: git`, `origin`, `reference` and optional `folder` to register a Git source directly without the GUI preview (bounded by the desktop account's Git access and the connector's transport checks); `action: refresh` (with `view` and `source`) and `action: cancel_git` (with `view`) also require `view` to refresh a registered connection or stop the active fetch. Follow `inspect_editor.library_git`
and `library.list_sources`. One worker reads at most 128 levels of Git history,
with a 120-second Git deadline and 256 MiB pack budget. Branch updates beyond
that history window are refused rather than guessed.

A folder contains `library.json` and optional flat `symbols/`, `footprints/`,
`categories/`, `parts/`, `manufacturer-parts/`, `models/`, and `lifecycle-assertions/` directories. A
`models/assets/` folder beside the [model records](../design/3d-model-records.md)
holds their geometry files and is not read as documents. On desktop its
registration is saved in personal settings and reloaded in the background at
startup. **Refresh** rereads the selected folder; **Relocate** chooses its new
location. Missing sources remain listed with their names and errors.

If a registered folder cannot be read during **Refresh** or **Relocate**, for
example while a network share is offline or access is denied, or its content
no longer loads as a library, the library stays
as it was last loaded in this session: its items can still be searched,
previewed and placed, and the source shows the error followed by **Showing the
library as last loaded. Refresh to try again.** The project and its Undo history
are not changed. **Refresh** after the folder returns loads its current content
and clears the error; **Relocate** points the source at its new location.
The last loaded copy is read-only. You cannot publish to it, delete its items
or delete the library until a refresh or relocation succeeds. Restoring the
folder alone is not enough. A refused or discarded retry keeps the notice,
even if another library changed during the read.

If a publication or 3D model import was interrupted, you can still verify
files that already match the captured revision exactly. Verification cannot
create missing files while the last loaded copy is read-only. Refresh the
folder successfully, then retry to finish the same revision.

A live `library.load_source` that replaces the entry under the same source ID
does not inherit the old warning or the restriction. A reader that disconnects
before reporting a result still withdraws the source unless it was already
showing its last loaded copy. A folder missing at startup has no copy to show.

On desktop, choosing an empty folder in **Add library** offers **Create a library
here** instead of an error: the **New library** form opens with that folder
shown, its name prefilled from the folder name. Enter the library name, portable
ID and license, then choose **Create library here** to write `library.json` into
that folder itself and register it. **Cancel** writes nothing, and choosing a
folder through **Add library** alone never writes files. A folder that contains
other files but no `library.json` keeps the ordinary load error, and
**Relocate** does not offer creation.

On desktop a bundle is validated and installed into a new folder chosen in the
picker. Existing files/folders are never overwritten, and registration happens
only after the complete installation succeeds. A bundle whose every included
revision is already available with identical content is refused before writing.
Conflicting definitions follow the ordinary quarantine rules. A failed publication
cleans up its newly created folder where possible and reports any incomplete
folder that remains. There is no temporary bundle-loading mode on desktop.

In the browser, folder selection reads its native files once; bundle selection
reads one file. The page retains no disk handle or ongoing folder access, and
browser storage retains only registration IDs/names. After a reload each source
is listed as **Needs reopening** and supplies no items until **Refresh** chooses
its folder again. A saved project retains its pinned definitions and opens
without reopening the library. There is no separate session-upload group or
Upload bundle entry point.

**Export** (in the ribbon's Share group) writes the library selected in the tree to one
`pcbcraft-library-bundle/1` file containing its original native documents, including
`library.json` with the license. Desktop saves to a new file and never replaces an
existing one; the browser downloads the file. Export doesn't change the library or any
project and doesn't collect records from other libraries: the completion notice names
other libraries the bundle depends on and any dependency that doesn't resolve. Project
pins aren't exportable libraries.

**Remove** forgets the registration/cache and leaves its files intact. **Delete library**
is desktop-only for writable registered folders. Its confirmation names the
folder, counts native item revisions and explains that projects keep their
pinned copies. Pending editor changes from that library block deletion. The
host rechecks the source and folder before moving it to system trash; failure
retains the registration and reports an error. Linux/FreeBSD use the desktop
`gio trash` service, macOS uses Finder, and Windows uses the Shell file operation
API through Windows PowerShell. An unavailable service has no permanent-delete fallback.
On Windows, PCBcraft counts the move as done only when the Shell confirms a new
Recycle Bin entry. Where Windows would delete permanently instead (network drives,
UNC paths, folders over the Recycle Bin size limit), the folder is kept and the
error says so (#630).
Built-in libraries cannot be refreshed, relocated, removed or deleted.

For an individual generic or orderable part, return to **Browse**, select its row
in a writable folder library, and choose **Item › Delete part**. Close that
part's authoring document first, including a clean published document. The
confirmation covers every revision of that identity in the selected folder;
symbols, footprints, categories and existing project-pinned copies are retained.
Known orderable references in loaded libraries and dependent open drafts block
removal. Libraries that are not loaded cannot be checked.

A symbol is deleted the same way with **Item › Delete symbol** (#707). Close its
document in the Symbol Editor and any part drafts that use it first. A generic
part in any loaded library, writable or read-only, that references any revision
of the symbol blocks removal, and the error names those parts. The confirmation
covers every revision of the symbol in the selected folder and says that only
loaded libraries could be checked; parts, footprints, categories and existing
project-pinned copies are retained.

A footprint is deleted the same way with **Item › Delete footprint** (#707).
Close its document in the Footprint Editor and any part drafts with a package
that uses it first. A generic part in any loaded library, writable or read-only,
with a package that references any revision of the footprint blocks removal, and
the error names those parts. The confirmation covers every revision of the
footprint in the selected folder and says that only loaded libraries could be
checked. Only the footprint records are removed: parts, symbols, categories,
existing project-pinned copies, and reference images or 3D models stored in the
folder are retained, because other footprints may use them.

The host captures the native files, rechecks them under the publisher lock, and
stages the reviewed records as a small native library folder before sending that
folder to system trash. If trash fails, the host restores the reviewed bytes to
unused library paths and leaves the staged copies in the recovery folder. The
error names the folder and any revisions it could not restore. It also names
copies it detected had changed. Inspect the retained folder and move it out of
the library before retrying. If restoration was incomplete, recover the missing
revisions before moving the folder.

Source loading reports pending recovery folders, including after an
interrupted process, and blocks further publication and deletion until the
folder is moved out of the library. The library refreshes after the operation,
including failure. Per-item deletion works on the Linux, macOS and Windows
desktop apps (#707). Windows binds the library root by volume serial number and
file index, and a drive without a Recycle Bin reports an error and follows the
same recovery process. Symbol and footprint deletion use the same path. The browser does not offer it. When the tool is disabled,
its tooltip says why. A folder
restored from trash contains the original manifest and deleted native records;
there is no in-app undelete or project-Undo operation for library deletion.

Live clients prepare `app.library_delete_part`, `app.library_delete_symbol` or
`app.library_delete_footprint` in the addressed Library pane, then read `library_item_deletion` from editor
inspection. Each command acts only on its own kind and confirms or cancels only
its own review. Confirmation requires
`phase: "confirm"` and the reviewed `token`; `phase: "cancel"` dismisses the
review. The token binds the target, captured files and actual directory, and a
catalog change requires a new review. These phases share GUI validation and the
single native source-operation worker slot.

To try the original MIT OR Apache-2.0 examples, add `examples/native-library`
or `examples/native-parts`, or package one for transfer:

```sh
python3 scripts/package-native-library.py examples/native-library /tmp/workshop.pclib.json
```

The packager preserves existing output. The bundle's `documents` object maps
native relative paths to UTF-8 file contents, validated with the same engine
rules on both platforms. Press **A** in Schematic to use the existing Parts
Catalog placement picker; Library browsing itself never places an item.

The source loader accepts any number of registrations. Each source is bounded to 8,192
files, 1 MiB per file and 32 MiB of decoded UTF-8 content. Bundles are
also bounded to 16 MiB before decoding. All loaded sources together, built-in
libraries included, may retain at most 1 GiB of that decoded content (32 full
sources), in the catalog shared by the desktop app and headless sessions. A load
or refresh that would pass it is refused before the catalog changes, with the
replacement counted in place of the source it refreshes, so every loaded source
stays searchable; remove a source to make room. Folder reads reject symlinks, special
files and nested item directories. Other root files, such as a library's license
text, are not treated as native item documents; retain those notices with the
source and comply with the asset's redistribution terms when sharing it.

Definitions with the same library, kind, item ID and revision must have identical
content. Conflicting copies are reported and excluded from search and placement.
A conflicting latest revision does not silently fall back to an older one.
A registration remembers up to 8,192 distinct revisions during the session,
including revisions omitted on a refresh, so changed content at the same address
is still detected. A refresh that exceeds this limit reports the refusal and
leaves the last accepted snapshot and its availability intact. Use a new
revision for changed content. Removing and re-adding a source resets its revision
history, while projects still refuse placements that conflict with an already
pinned revision.

External symbols retain portable library-name and license attribution with their
pinned definition, alongside the existing library/item/revision identity.
Personal source IDs and machine paths are not copied into project documents.
Previously saved symbols without attribution retain their original encoding.
Opening a project never searches or refreshes a library to replace its geometry.

## Query available revisions

`library.available_revisions` takes no parameters and requires an open project.
It compares existing part instances with native revisions already loaded in the
session, without refreshing sources or accessing the network. It works through
the shared engine command, including live and headless MCP with `inspect: false`.
In the desktop app, Parts Library's **Project → Updates** ribbon tool (also
**Libraries → Updates** in Schematic) lists the instances this query reports
with a supported update; see
[adopt compatible revisions](#adopt-compatible-revisions).

The result contains `project` (UUID), runtime `revision`, `catalog_generation`,
`board` (UUID or null), `instances` and `outdated_instances`. Each instance row
has its stable `part_instance` ID, display `reference`, and `items`. Native part
instances compare their owning generic part, not independently advancing its
symbol, category or package dependencies. Plain symbol instances compare their
symbol and any standalone footprint choice, including before a board exists.
Accepted board-history geometry is not an independent instance update root.

Each item reports `pinned` and `latest` addresses (`library`, `kind`, `id`,
`revision`), `status`, `latest_digest` and `diagnostic`. `latest` is the highest
loaded revision of that exact identity and kind, or null. `latest_digest` is the
native record's content digest, not a part dependency-closure placement digest.
It is null if no candidate exists or the candidate conflicts or cannot resolve.
A diagnostic explains a conflicting or unresolved candidate or conflicting pin;
otherwise it is null. When both the pin and the candidate fail, the pin conflict
is reported first, followed by the candidate error. Rows retain exact pins;
instances and their IDs occur once, with items in address order.
`outdated_instances` contains only instances with at least one `Update available` item.

Statuses are `Matches source`, `Update available`, `Source unavailable`,
`Project-only`, `Conflict` and `Unresolved`. An absent or unavailable source does
not mean current. An older-only source is not an update; a missing exact source
pin can still have a newer loaded candidate. Deliberate project variants remain
`Project-only`. Same-address content conflicts take precedence over availability.
For a candidate part, this includes symbol, category or footprint content that
differs from a project pin at the same immutable address, even when the part
otherwise resolves.
A conflicting or unresolved highest revision is reported without falling back to
an older candidate; generic-part candidates must resolve their exact dependencies.
An unresolvable latest part is `Unresolved` even when it equals or is older than
the project pin, unless an immutable-address conflict takes precedence.
A valid newer revision means available, **not compatible or adopted**. Geometry,
pins, project revision, dirty state, source registrations and Undo/Redo are unchanged.
The pad preview below is read-only. It does not resolve the terminal map or
apply a revision.

## Preview footprint pad changes

`library.preview_footprint_revision` takes the explicit `board` UUID and one
`part_instance` ID from `library.available_revisions`. It works through the same
engine command in live and headless MCP and returns the report with `inspect: false`.
It compares the currently placed native footprint with its latest available
update. A standalone footprint follows its exact library/item identity. A native
part follows its owning part revision and retains its chosen package ID; a removed
package is not silently replaced. A conflicting or unresolved latest revision
is refused. Unplaced parts and placements whose current package choice differs
from the placed footprint cannot be previewed.

The result identifies the project, board, instance, placed footprint, project
revision, catalog generation, exact pinned and candidate roots, candidate root
digest and both footprint addresses. `delta.pads` lists changed pad numbers in
lexical order, with `before` and `after` land geometry and board positions, their
change flags, and `center_shift_nm` for a same-number pair. An added or removed
land has one absent side. Renumbering appears as an addition and removal; the
query does not pair them or resolve the pad map. `delta.pad_numbers_changed`
reports whether the complete number sets differ. The mask/paste fields list the
board faces with a pad opening, including mask and paste overrides from a
[per-layer pad stack](footprint-schema.md#per-layer-pad-stacks), not process
expansions or separate technical-layer artwork. A change to an override alone
reports `mask` or `paste` without a copper contact check. A revision whose pinned
or candidate footprint has layer-specific copper (an opposite-face land or a pad
stack copper entry), or separate paste openings
([windowed paste](footprint-schema-v14.md#windowed-paste-openings)), is refused
as `unavailable`. On a board without Board Setup,
a revision that adds any pad stack is refused as `unavailable` by both the review
and `pcb.apply_footprint_revision`, naming `pcb.initialize_board_setup`, because a
placed pad stack needs a copper stackup. A geometry-identical revision
has no pad rows.

A `loose_ends` row means a straight track, circular track cap or through via touches
the old pad on shared copper but would lose that contact with its same-number
counterpart. Each row labels the copper ID and end (`track_start`, `track_end`,
`arc_start`, `arc_end` or `via`), its existing board position and its track layer,
if applicable. When neither straight track end touched the old pad, a lost
`track_shaft` contact instead lists the old pad center and the track layer. `gap_nm` measures separation between
filled outer contours, not pad center displacement. It is null if the pad is
removed or no longer shares a copper layer. This native approximation ignores
bores in pads and vias: a cap inside a bore may count as old contact without
touching the annular copper. A drill-only change does not trigger a contact
check. This is not a net connectivity or DRC report.
On an unconfigured board no copper contact is evaluated. Each reply can report
up to 10,240 loose-end rows, independent of board capacity. An over-limit request
returns `cap_exceeded`, not a partial list. If the full report exceeds the limit,
try an exact string pad number in `pad`. If that pad also exceeds the limit,
inspect its copper in the board editor; the query cannot split one pad's list.
The query does not move copper or alter pins, saved bytes, project revision or
Undo/Redo.

## Apply a reviewed footprint revision

A successful unfiltered `library.preview_footprint_revision` returns `acceptance`,
`current_mapping`, `current_unconnected_pads`, and the `candidate_package` for an
owning native part (`null` for a standalone footprint). Filtering by `pad`
returns `acceptance: null` because the other changes were not reviewed. If the
unfiltered preview exceeds the loose-end limit, it returns an error with no
acceptance digest. Separate pad previews cannot authorize Apply.

Use `pcb.apply_footprint_revision` with the preview's `board`, `part_instance`,
`acceptance`, and `revision` as `expected_revision`. Supply a complete `mapping`
from every symbol terminal to one pad ID or an array of pad IDs. Every candidate
pad must appear once, either in that map or in `unconnected_pads`. If a revision
adds pad `9`, the old map alone no longer works. For example, use
`{"1":"1","2":["2","9"]}` if pads `2` and `9` belong to terminal `2`, or list
`9` in `unconnected_pads` if it is intentionally not connected. Removed pad IDs
cannot stay in the map. For a native part the submitted map must match the
candidate package declaration. Changes to the symbol, category or fixed values,
other package variants, and existing manufacturer selections require separate
review and are refused by this command.

After a project edit or source reload, preview again. A locked footprint or
one with a different pending package choice cannot be changed here. Apply pins
the exact new package for this one instance, retains its placement and leaves
tracks and vias where they are. Clear any pad test-point marks on this footprint
before applying; the reviewed pad map does not establish probe access on the new
package. On a board with an accepted baseline, a terminal
that gains an extra pad still needs those pads connected, even if it is unwired
in the schematic. Apply updates that connection without accepting pending
schematic changes. Desktop live Apply checks save limits on a worker and refuses
an obsolete request before editing. Run the board design checks after applying;
this command does not repair routing. One Undo restores the prior package and
mapping. Neither preview nor Apply writes to a library source.

To apply several reviewed revisions on one board at once, use
`pcb.apply_footprint_revisions` with `board`, `expected_revision` and `updates`:
1 to 1024 objects, each with the `part_instance`, `acceptance`, `mapping` and
optional `unconnected_pads` that `pcb.apply_footprint_revision` takes for that
instance, from an unfiltered preview at the current revision. Each part instance
may appear once. Every update is checked against the same project, with the same
rules as the single command; if any is refused, nothing is applied and the error
starts with `Update N (part-instance):` and keeps that update's error code. A
malformed update, such as a `mapping` of the wrong shape or one terminal mapped to
more than 128 pads, is refused the same way, with the single command's reason,
before any work starts. A copper short between the replaced footprints and their
surroundings (`affected_short`) is found only on the combined result, and its details
name the nets, not footprints. The error then names the update whose replaced
footprint carries one of those nets, or reads `Update 1 (…) and Update 2 (…)
together:` when several do, and `The batch's updates together:` when none does.
When all pass, the replacements are one edit, and one Undo
reverts the whole batch. In the live editor the batch is prepared a few updates at
a time on a worker, so a cancelled or expired request stops between updates and
leaves the project and its Undo history unchanged.
The desktop app has no menu command for footprint revisions, one or many; both
commands run through MCP, the live editor or headless sessions.

A board relation that names this footprint pins its old revision. Apply
checks relations the same way as other board edits, but the preview's
`acceptance` covers only the package change. If a relation would need a remap
or would be lost, Apply returns `unavailable` with `details.reason` set to
`remap_required` or `would_lose`. `details.rows` lists the affected relations.
The board, revision and Undo history do not change. Delete those relations,
preview and apply the revision again, then add the relations again. A relation
on another footprint whose references do not change is not a remap or a loss.
A changed pad can still short a copper island that holds any footprint named by
a relation, including another one. Apply then returns `unavailable` with
`details.reason` `affected_short`, and `details.rows.nets` names the two nets
instead of relations. Nothing changes; resolve the short before you apply again.
The desktop worker runs the same check before it checks save limits.

## Project-only footprint variants

To customize one part instance without changing any external library or sibling
instances, select a placed footprint linked to that instance in Layout and choose
**Edit copy**. A board-only footprint also opens in the Footprint Editor, but has
no part instance to apply to. Edit the linked copy's physical geometry while
keeping the exact pad identities, then choose **Apply to part instance** in the
Footprint Editor's Library menu or Library ribbon tab (or run
`app.library_apply_local_footprint` in live MCP, or `library.preview_local_footprint`
/ `library.apply_local_footprint` in headless or live MCP).

**Edit copy** records the exact source library, footprint ID and revision in the
`forked_footprint` field of the draft. Preview and Apply reject that draft if the
instance now uses another footprint, even at the current project revision. They
also reject a draft without `forked_footprint`, such as one that was not started
with **Edit copy**. The draft stays open. Renaming the instance does not invalidate the copy. Reopening
the project, even from an identical saved copy, requires a new **Edit copy**.
If this draft has an unconfirmed external publication, use **Publish** again to
verify the captured revision before applying the draft to the part instance.

If the part instance was deleted but its footprint is still on the board pending
**Update PCB**, you can edit a copy but cannot apply it to the deleted instance.
The editor previews the change before applying. If pads will lose contact with
routing, review the listed loose ends and choose **Apply anyway** to leave that
copper disconnected or **Cancel** to keep editing. The live window command
`app.library_apply_local_footprint` refuses edits that need this review without
opening a dialog. Use the Footprint Editor to review them. Preview and Apply both refuse
changes that exceed the project's document limit.

On success, **Apply to part instance** closes the draft and leaves Home,
returning to the original Layout pane even if it is detached. If that pane
closed, the editor prefers a surviving Layout pane, then a pane showing the
draft. If neither exists, it switches another open pane to Layout.

Applying a variant pins a fresh immutable footprint under `project-<project-uuid>`
at revision `1` with origin provenance recorded in `source.reference` and updates
the targeted part instance in one project undo step. For native part instances,
an orderable manufacturer part selection must be cleared first; applying then
derives a Project-only generic part revision that preserves
the symbol, category, fixed parameters, terminal mappings and unrelated packages
while pointing the selected package to the local footprint. Both records appear
under **Project-only** in the Library browser, survive offline folder and archive
round trips, and cannot be published back to external `project-*` destinations.
An independent **Edit copy** inside the Footprint Editor clears the local target
so ordinary external publishing stays separate. Locked placements, footprints with
pad test-point marks or board-local pad overrides, and placements whose pinned package or terminal map disagrees
with the current assignment or accepted baseline must be unlocked, cleared, or
reconciled before previewing or applying a local variant.

## Project-only symbol variants

To customize the schematic symbol of some part instances without changing any
external library or the other instances, right-click a placed symbol on the
schematic and choose **Edit Symbol in This Project…** (also in the symbol's
Properties). It opens a copy in the Symbol Editor, targeted at that part instance,
or at every selected part instance when all of them share the same symbol. Edit
the drawing, pin names and pin appearance; electrical types, connection points
and the terminals of each unit cannot change. Choose **Apply to part instance**
in the Symbol Editor's Library menu or Library ribbon tab, or run
`app.library_apply_local_symbol` in live MCP. `library.preview_local_symbol` and
`library.apply_local_symbol` take the same `instances` set and authoring `item`
in headless or live MCP. Closing the draft without applying it changes nothing.

The copy records the exact source library, symbol ID and revision in the
`forked_symbol` field of the draft. Preview and Apply require `forked_symbol` to
match the symbol pinned on every selected instance and refuse detached drafts or
stale drafts whose instances now use another symbol, leaving the draft open.
Start a new copy from the symbol now placed. Saving a standalone draft with
**Save Library Copy…** or **Download Library Item…** omits `forked_symbol` so
saved `.pcitem.json` drafts stay readable by older editors under their existing
`pcbcraft-library-item/*` formats; reopening a saved file never recreates a
project apply target, and direct MCP Preview/Apply refuse that detached copy.

Apply pins a fresh immutable symbol under `project-<project-uuid>` at revision
`1` in saved symbol format 13, with the origin's library, ID and revision recorded
in `provenance.origin`. The origin licence comes from the pinned symbol, not
editable draft metadata; legacy symbols without a recorded licence can still be
customized in-project (retaining their pinned attribution and inferred simulation
model), while standalone exports still require a recorded licence. For older
shipped symbols whose simulation model was inferred from their library address,
the copy saves that binding explicitly so later edits still simulate offline;
Preview and Apply refuse drafts that add, remove or change the pinned symbol's
effective simulation model. Apply updates the selected instances and their placed
units in one project undo step, and returns to the schematic. A symbol-only
instance with a footprint keeps its terminal map, which must still cover the
copy. For native part instances, an orderable manufacturer part selection names
the original part and must be cleared first; an edit that renames a terminal in a
way that breaks an existing assembly variant substitution is also refused until
that substitution is cleared or updated. Apply then derives one Project-only
generic part revision per original part that keeps the category, fixed
parameters, package footprints and terminal mappings while pointing the part's
symbol reference to the local symbol. Both records appear under **Project-only**
in the Library browser, survive offline folder and archive round trips, and
cannot be published back to external `project-*` destinations. Any refusal leaves
the project unchanged.

**Format compatibility:** Saving a project after applying a Project-only symbol
variant writes `pcbcraft-symbol/13` for the pinned variant, so builds that stop
at symbol format 12 refuse to open the saved project (including unaffected sheets
and instances) rather than discarding provenance. There is no downgrade path for
a saved format-13 project: if an older build must take over later, keep a
pre-edit project copy before saving (restoring that copy will not include later
edits) or open the project with a build that supports symbol format 13.

## Adopt compatible revisions

With a project open, choose **Project → Updates** on the Parts Library ribbon, or
**Libraries → Updates** in Schematic, which opens the same review. Select
instances, choose **Preview selected updates**, and read the exact before and
after fields. **Apply reviewed updates** uses the same command and Undo history
as the schematic editor. **Undo adoption** reverses the change directly from
its result while the adoption is the next Undo step; after a later local edit,
such as a color change, undo that edit first. A project or source change clears the current review or result;
open the review again to see the current state. A pending library folder
operation temporarily prevents review and adoption in the desktop and live
MCP editor; the pane then shows that refusal in place of the review button.
On desktop, revision discovery, reload, Preview and Apply prepare against a
captured project and catalog on a worker. In the browser, the same work-metered
preparation resumes on later frames; headless sessions drain it synchronously.
The browser checks for cancellation between steps, not during a step. Grouping
imported records, rebuilding the project’s temporary catalog, pinning Git
provenance, embedding new models and encoding a large document can each
delay a frame. **Cancel preparation**, going to Home, collapsing or hiding
the review pane, or leaving the review discards its pending action without
editing the project or replacing the last completed list or preview. Returning
from Home or restoring a collapsed pane does not restart or publish a canceled
Apply. Preview and Apply both verify native save document-count and byte limits
before publishing; Preview does not edit the project and also runs in read-only
headless sessions.

`library.preview_adoption` reviews the latest loaded symbol or generic-part root
for the chosen `instances` (a nonempty list of distinct `component-N` IDs;
`N` is a canonical positive decimal integer no greater than 18446744073709551615).
Use the `expected_revision` from project inspection. The result lists the exact
old and new pins, candidate digest, changed text and whether the drawing changed
(`drawing_changed`) per instance without making an edit. Pass the returned `preview` token with the same parameters to
`library.apply_adoption` in the same session. Starting a different review, an
intervening project edit (including Undo), adoption of new saved project
metadata, or a source change requires a new preview. A different selection also
requires its own preview. If apply refuses a stale preview, get a new preview
rather than updating the revision of the old request. A successful apply consumes
the token and makes one edit with one Undo step. Both commands return the change
record to live and headless MCP even with `inspect: false`. Live requests must
still be authorized when their prepared result is ready. A canceled, refused or
oversized live response neither replaces the last preview nor makes an edit.

For plain symbols, an update may bring a new drawing, name or default value. The
drawing includes the body, text, and each pin's lead, marker and label layout, and may
use a newer symbol format. Placed values, positions and wires stay as they are. The
connections must match exactly: units, terminal IDs, the pins each unit shows,
connection points, electrical types, alternate functions (in any order) and power behavior. Otherwise
the update is refused and names the pin or unit that differs. Changed pin names,
reference prefix, default fields, category, simulation model or attribution are refused too.
Generic-part updates allow only a new name, a newer, redrawn revision of the
part's own symbol, which follows the same rules as a plain symbol, and new 3D models or
alignments for its packages; its dependencies and
requirements otherwise stay identical. Each changed model is listed in `fields` as `model` with its
`package`, and the project pins and stores it as it does for a newly placed part. The update is refused
when a changed model's record is neither pinned by the part nor loaded, or when the project uses other
content at that record's address; a record the part already pins is kept as it is. A model that was not
loaded when the part was placed, and now is, is listed too. A different, older, added or removed
symbol or any other part change is refused. The change record then also carries
the new symbol's `symbol_digest`, so Apply refuses a different drawing loaded at
the same address after the preview. `models_digest` does the same for newly pinned model records. Explicit manufacturer selections still
pin the old generic part revision: use a separate review for those. Standalone
footprint updates, changed pin connections or names (in a plain symbol or a part's
redrawn symbol) and changed package maps are not adopted by these commands. A conflict, unresolved
candidate or ineligible selection refuses the entire batch; there is no fallback
to a different revision.

A source can supply an immutable note for a revision with both the `.pcrelease.json` suffix
and the [`pcbcraft-library-release/1` format](../schemas/library-release-v1.schema.json).
An ordinary native record remains valid with that filename suffix. The wrapper in the item's
normal directory contains the native record's UTF-8 text and `{reason, note}`. The native reader
still validates the enclosed item. Notes are one line of 1–1,024 Unicode scalars: no controls,
line or paragraph separators, or leading or trailing whitespace or U+FEFF. Changing the reason
or note at the same source address conflicts just like changing native content.
A project's own copy of a revision carries no note, so it matches a source record with the
same content whatever note that record has. Notes are always read from the registered source
record, so a revision the project already pins still shows its publisher's note. Project-scoped
KiCad-imported revisions update only from the project's own saved copies and never take notes
from a registered source.
Updates shows the publisher's notes oldest first, from just after the placed revision through
the proposed revision. Each note names its revision. Only loaded, unambiguous records with notes
are listed. A compatibility refusal includes the proposed revision's note beside the reason.
If the whole selection fails a pin or save check, the refusal lists notes by target, once per
noted revision. Live and headless commands include the first 1,024 such notes and say how many
were omitted. Preview smaller selections to read the remaining notes, or use the desktop Updates
pane for the full list. A refusal does not create a review to page through.

Preview and Apply return a zero-based `history` index on each change row into the report's
shared `publisher_notes` arrays (no per-row copy of the note). Instances sharing a target share
one history; read entries with `revision` greater than that row's `from.revision`, where the
target's own note (if present) is the entry with `revision == to.revision`. The desktop shows up
to eight changes per page and eight notes at a time per row, with controls to read the rest.

Live and headless commands return up to 1,024 `publisher_notes` entries across all histories
per reply, including target notes. For a longer review, **before applying**, repeat
`library.preview_adoption` with the same `instances` and `expected_revision`, supplying both the
returned `preview` token and `note_offset` set to `next_note_offset`. Append entries to the
corresponding history by index, including when a page has an empty array for that history. Stop
when `next_note_offset` is absent. Pages keep the same review token and check the complete
history, not just the visible entries. Paged previews include `note_offset` and `note_count`
(total shared entries). Start over if the review becomes stale.

Apply takes the original selection, revision and token without `note_offset`. If the history fits
in one page, Apply returns it in full. Otherwise, Apply reports `note_count` and `target_note_count`
(distinct adopted revisions with a note) and returns only the first 1,024 target notes in preview
traversal order, in their original history slots. Keep the preview pages for skipped revisions
and any remaining targets: Apply consumes the token. The usual live reply limit still applies to
the complete frame, including change rows and warnings.

The notes are the publisher's statements, not evidence that the checker was run. The
checker-gated authoring path and reporting are not part of this source slice.
**Save Library Copy** still saves the draft without running publication checks.

**Format compatibility:** Sources that publish only ordinary native records keep the same
cached Git snapshots and history digests as earlier builds. Once a Git registration caches a
snapshot containing a `pcbcraft-library-release/1` record, older builds that do not support
release records refuse to reopen or refresh that cached snapshot rather than discarding records
or resetting history; the refusal leaves the cache and placed project items untouched. Keep a
compatible build to preserve that registration's saved revision history, or disconnect it if
rolling back to an older build with a plain-native branch.

## Lifecycle assertions

A publisher may supply separate `lifecycle-assertions/*.json` documents in a
native source folder or bundle. [Schema](../schemas/lifecycle-v1.schema.json) format
`pcbcraft-lifecycle-assertion/1` records have
required fields `format`, `address`, `target`, `scheme`, `state`, `reason` and
`provenance`. `address` and `scheme` each contain `library`, `id` and a positive
`revision`; `target` adds the native item `kind`. The assertion and target must
belong to the publishing library. `state` is a stable lowercase ID, `reason` is a
nonempty single-line trimmed note of up to 4,096 characters (no control
characters), and `provenance` contains `publisher` (up to 256 characters)
without a personal registration or path. No fields accept null or unknown keys.
The payload, not the filename, defines the exact address. Publish a new assertion
revision to change a state; reusing an address for different content is a conflict,
even across source registrations. A refresh that omits a revision stops serving
that copy but retains its content for conflict checks until the registration is
removed.
The transfer packager and bundled-library embedding include this directory, and
`scripts/check-library-schemas.py` validates its records.

- `library.lifecycle_assertion` reads an exact `library`, `assertion` and
  `assertion_revision` from loaded sources and returns its content `digest`.
- `project.adopt_lifecycle` takes those fields, `digest` and `expected_revision`.
  Optionally pass `dry_run: true` for the before/after report without editing, or
  `policy` to supply a project mapping for that exact scheme revision. The policy
  has a `scheme` reference and one to 64 `states` with their stable `id`, display
  `label` and explicit `disposition`. Adoption or a policy change is one Undo step;
  reselecting the same pin and policy leaves history unchanged.
- `project.inspect_lifecycle` reads adopted assertions and project policy,
  including offline. Only `pcbcraft/lifecycle` revision 1 has a default policy:
  draft, released, deprecated and obsolete. Other schemes and unmapped state IDs
  remain unknown until explicitly mapped; labels do not determine release status.

These are shared engine commands accessible through MCP. A
[read-only session](../mcp.md) runs the lookup and inspection; adoption returns
`out_of_scope` there. There is no dedicated
lifecycle editor or publisher action in this slice. Source changes are never
automatically adopted. The [project storage contract](../formats/native-project-storage.md#adopted-lifecycle-assessments)
describes offline pins. Lifecycle metadata does not change placement eligibility
or emit a design finding.

## Find where a revision is used

With a project open, select an exact item revision in Parts Library and click
**Where used** in Preview. Category rows are available in **All** for loaded
sources and for categories pinned in the Project inventory. A standalone symbol
uses its exact category binding; a selected native part uses its own category,
not the symbol's default. The report lists actual instances with their reference
designators and board names where applicable. Run the query again after a project
or source change. The Project table's **Used by** column instead describes the
saved dependency inventory; it can include unselected package options and
accepted history that no longer has a placement.

`library.where_used` takes `library`, `kind`, `definition` and
`definition_revision`; `kind` is `symbol`, `footprint`, `part`, `category`,
`manufacturer_part` or `model`. This is the same read-only query in live or headless MCP,
including with `inspect: false` and in read-only headless sessions. The item
address includes its exact revision. By default only that revision matches.
Choose **All revisions** or add `"all_revisions": true` to include older and newer
uses of the same library, kind and definition. Each row gives its actual
`definition_revision`. Source comparison still describes the selected revision.
An unused or unknown item has no instances. The query does not refresh sources or change project state or Undo.

`instances` has one row per matching logical instance per revision, even when multiple units
are placed or a footprint is both assigned and placed. An old placement awaiting
replacement and its new assignment can therefore appear under different revisions. Each row includes the
stable `part_instance` ID, display `reference`, optional generic `part` address,
and optional `board` with its `id`, `name`, `footprint` placement ID (or null)
and `pending_removal` flag. For footprint queries, `assigned` distinguishes a
current exact package choice from a physical footprint still awaiting a
reviewed replacement or removal. `assignment_excluded` marks a desired package
for a component excluded from the board. It has `board: null` unless a real
placement of that revision is still pending removal. A retained placement keeps
its former instance ID and reference; a boardless assignment also has
`board: null`. Unselected package options and history with no placement do not
count as uses. For `model`, both open and saved searches count a part when its
selected package binds the exact library model revision, even before board
placement. An unbound package or one marked **No body** does not count.

The report also returns `project`, runtime `revision`, `catalog_generation` and
the requested `item`. `revision_info` follows [the loaded-source comparison
above](#query-available-revisions) for a project pin or exact loaded item; it is
null when neither can be inspected. `newest_revision` is true for `Matches
source`, false for `Update available`, and null when the loaded catalog cannot
establish either status. This is not a compatibility or adoption decision.

### Search saved projects

**Where used** still searches the open project. On desktop, expand **Search in**
in Preview and choose one or more sources, then **Search saved projects**:

- Choose up to eight project files (`project.json`, `.pc` or `.zip`) or project roots.
- Include **Recent** for up to twelve successful opens or saves, not a complete inventory.
- **Remember folders** keeps up to eight locations in desktop settings. Select them
  again on a future visit to discover immediate child project directories and `.pc`
  or `.zip` archives. Discovery is not recursive. It checks up to 4096 entries per
  folder and includes up to 128 candidates total; exceeding a limit marks the
  search incomplete. **Forget folders** removes the locations without deleting files.

Use **Expand** to give Where Used the preview width and drag its lower divider
for more room. **Collapse** returns to browsing the selected item. Filter by
project, board or reference without repeating the scan. **Clear filter** restores
the full list. Counts and completion describe the original scan, not the filtered
rows. Single boards and revisions appear directly in the parent heading.
Current project includes unsaved edits; saved results reflect files on disk.

Watch progress as the background search discovers and processes inputs. Cancel
keeps completed inputs and marks remaining work skipped; an active read may finish.
Expand a matching project, then a board (or **Schematic only**) and revision to
inspect references and counts. Unreadable or skipped inputs mean totals are partial.
Only saved data is inspected, without opening projects in the editor, saving,
migrating or changing Recent. Results are temporary.

In headless or opted-in external live MCP, add `project_paths` to the same
`library.where_used` parameters, with one to eight explicit absolute paths on
the host that runs the query (on Windows, on a local disk). Without that field
the command still searches only the open project. It never adds open or recent
projects to the list, discovers projects under a parent folder, persists a
registration, or fetches a library.
The in-app Assistant has only current-project access for this query; use the
human picker or a trusted external MCP client for other saved projects.

The saved report has `item`, `all_revisions`, `incomplete`, `cancelled`,
`instance_count` (total for searched projects) and an `inputs` array in
request order. Every input echoes its `path`: `searched` entries contain the
saved project UUID (`project`), `name`, `instance_count` and `instances` in the
same row format as above. Their `boards` contain `revisions`, both with
`instance_count`; revision `indices` address the project's zero-based `instances`.
`unreadable` and `skipped` entries give a `reason` but no count;
`duplicate` entries give the zero-based `searched_input` index and are not
counted twice. The reader compares the filesystem IDs of the opened folders and
archives. A folder and its `project.json` refer to one target, as do two names
for the same archive on a volume that supports hard links and reliable file
IDs. Distinct copies are separate even if they share a UUID. A valid project
with zero uses is still reported as searched. Saved-mode results do not compare
with loaded sources, which may differ from host to host.

On Windows, a direct UNC (network share) path refuses the whole explicit selection
before any filesystem access. Resolving the parent of a drive-letter path may
itself contact a network share. If the parent resolves to UNC, that input is
reported `unreadable` without opening the project; if resolution fails, the
input reports the resolution error. Use a local disk for saved-project searches.
On macOS and Linux, mounted network volumes are treated like other absolute
paths.

The reader accepts split folders with either `project.json` or the previous
`project.pc` entry, but not both. It reads the previous layout without migrating
it. If a Recent Projects entry still names a missing `project.pc` after migration,
the search uses that folder's `project.json`. An explicit path must exist.
A packed `project.pc` is read as an archive, not as a folder entry. Recent
Projects recognizes packed files by their contents even when named `project.json`
or `Alpha.json`. For explicit archive selections, use `.pc` or `.zip`.
The reader uses native document and byte limits, refuses linked managed
files, and does not create locks or recover an incomplete save. A project
being saved can be unreadable; retry once the save finishes. Results are not an
atomic snapshot of the set. Relative paths, parent traversal, control
characters, paths over 4096 UTF-8 bytes and lists outside the input limit are
refused before reads for explicit selections. A project that would take the report over 4096 matching
instances is marked skipped rather than silently truncated; narrow the selection. If a search is already running, wait before starting another.

## Check library items

`library.check` explains footprint and package-map defects that strict loading,
the editors and publication refuse, and checks footprint lands, courtyards,
silkscreen overlaps and pin-1 markers against the published standards
(annular-ring, paste area-ratio, courtyard enclosure, silkscreen clearance and
pin-1 identification limits by default). It also checks exposed-pad paste coverage
against a configurable project band and warns when terminals that do not
belong together share a symbol pin position, which loads and publishes. It takes transported `documents` (the same
relative-path map as `library.load_source`), an optional footprint authoring
`item` and an optional generic part draft `record`. It needs no open project,
writes no file, changes no project, source registration or history, and runs in
read-only headless MCP sessions with either `inspect` setting. Live editor MCP
and the in-app Assistant do not offer the synchronous command.

For a `.pcrelease.json` release record, the checker reads the enclosed symbol,
footprint or part and reports findings against the original file path. An invalid
reason or note is a file error, not a clean report. When the enclosed part still
declares its address, `library.resolve_part` can report that error too.

In the desktop **Parts Library**, open **Manage**, select a registered native
folder, and choose **Check library**. The report lists the rule, exact item and
pad, fabrication item, hole, terminal or symbol contact, measured value, limit and standard clause when present. Hover over a clipped row for its
full text. The desktop reads the folder on a worker and uses the same checker
with default options. **Cancel check** discards the result and stops between
bounded operations; an OS file read already in progress must return first. A
filesystem diagnostic or a source catalog change during the check produces a
notice rather than a clean report. The action is not available in the browser,
for built-in libraries, or for pinned project copies.

Paths in the command are `library.json` or one flat `.json` file in `symbols`,
`footprints`, `categories`, `parts`, `manufacturer-parts`, `models` or
`lifecycle-assertions`. Leading dots,
path separators in filenames, and control characters are not allowed. The
schema expresses the path shape and character limits; the command also checks
UTF-8 bytes (128 per filename and 1 MiB per file) and the 32 MiB aggregate
input limit. The schema requires `library.json` for every nonempty `documents`
map, including maps whose only item files are categories, manufacturer parts
or 3D model records. The manifest binds item documents to a library identity. Use
`"documents": {}` when checking only drafts.

The check reads `library.json` and decodes footprint, symbol and part
files structurally, so it can explain defects that strict loading rejects.
It checks path and size limits for every file, but does not parse the contents
of `categories/*.json`, `manufacturer-parts/*.json`, `models/*.json` or
`lifecycle-assertions/*.json`. A clean report does not
validate those files; use `library.load_source` to validate the whole source.

Every footprint format this build reads is accepted, including footprints with
plated slots, opposite-side copper (`pcbcraft-footprint/8`), per-layer pad
stacks (`pcbcraft-footprint/9`), polygon pads (`pcbcraft-footprint/10`), assembly label settings
(`pcbcraft-footprint/21`), courtyard height metadata (`pcbcraft-footprint/22`),
filled silkscreen artwork (`pcbcraft-footprint/23`), rule areas that allow pad nets (`pcbcraft-footprint/24`),
hole tolerances and press-fit (`pcbcraft-footprint/25`), and castellated pads (`pcbcraft-footprint/26`). Format `pcbcraft-footprint/7` and later accept
any supported mix of holes and optional orientation metadata;
`pcbcraft-footprint/6` refuses orientation metadata, formats 8 and 9 must
match their authored pad-stack fields, only `pcbcraft-footprint/21` to `/26`
accept `assembly_label` (with optional per-layer pad stacks), and only
`pcbcraft-footprint/22` to `/26` accept courtyard height bands and `courtyard_required`. An older format
must match the authored holes. Part documents and
drafts must meet the [native format requirements](part-schema.md#native-format-requirements),
including the format-specific rules for symbols, ratings and descriptive metadata.
A part that uses a supported format but has invalid values, such as a description
that is too long or a reversed supply range, reports the specific content error.
Transported parts must also have a valid native header, including a positive
revision; this check does not impose that requirement on draft records.
Every authored pad is kept in its authored order, with no
deduplication; slotted pads are pads, and non-plated holes are kept separately
in their authored order and are not pads. Exact symbol and footprint
references resolve in the transported documents first and then in the loaded
catalog. A map entry for an unknown symbol terminal is refused, as is any mapping
or unconnected-pad list on a package without a symbol. Missing assignments for
real terminals still produce findings. Invalid JSON, unknown fields and
repeated keys in the files the check reads are `invalid_params` errors, never a
clean report. Invalid assignments, an unsupported or mismatched format, an
unresolved reference, more than 1024 pads in one footprint, more than 128
non-plated holes, 64 technical rectangles, 256 artwork objects, 512 separate
layer artwork objects or 64 silkscreen paths in one footprint, or more than 64 packages in one part or 1024 terminals
or pads in one package also return
`invalid_params`, as does any document over the 1 MiB file limit.

One check also has an aggregate limit of 1,073,741,824 work units (32 work units
per byte of the 32 MiB native source limit). Work units account for captured
entries and text, counting every mapping occurrence, each traversal of the
symbol terminals and the geometry preparation and overlap checks. A footprint is indexed by pad number once per exact capture.
Each resolved symbol is decoded once, and its terminal list is shared by the
packages that reference it. Symbol-backed packages also account for each distinct
pad they check for coverage. The checker charges and packs the assignments of one
native part at a time before releasing that part's decoded data.
A part's identity (its reference, file path and symbol reference) is charged
once per part, not once per package. The densest element, a mapping entry with
one-character terminal and pad, costs 21.6 work units per byte, so a library's
own text costs at most 22 work units per byte, about 738 million units at
32 MiB, before the geometry checks and referenced catalog definitions. A complex
set of footprints can exhaust the work budget even when its source bytes fit.
In earlier release measurements, full 32 MiB libraries used at most
18.71 work units per byte (packages mapping each of 1,024 terminals to its own
pad) and 6.61 with the longest IDs and file names the formats allow. On the Linux
release fixtures, the dense mapping check added 91 MiB of peak resident memory,
down from 1,172 MiB with the previous representation. The largest increase
observed was 237 MiB for a fixture with 345,792 packages and long part identities.
These measurements exclude the source text and process baseline present when the
check begins. Exceeding the work budget, for example with a request that pulls
thousands of large footprints from the loaded catalog or thousands of packages
that each leave every terminal of a 1,024-pin symbol unmapped, returns
`invalid_params` with a size error and no partial report. In MCP, you can supply
a smaller set of documents while keeping the manifest and referenced definitions
available to resolve exact revisions; desktop **Check library** checks the whole
selected folder and displays that size error directly.

Findings never refuse a check. A report lists findings up to an estimated
4 MiB of compact JSON (about 1,000 bytes for an ordinary finding, so about
4,000 findings), and always the first ones in report order, whatever order the
documents were read in. Findings after them are counted but not listed:
`truncated` is true, `omitted` gives their number, and `counts`, `totals` and
`blocks_publish` still cover every finding. A registered folder of 5,000 parts
that each leave one exposed pad unaccounted lists the first findings and counts
all 5,000; desktop **Check library** shows those rows and how many more there
are. In a release build that folder lists 4,039 findings and counts 961 more;
the report is 1.9 MB, because the estimate is conservative, and the check takes
about 0.13 seconds. Fix the listed findings and check again to see the next ones. The limit
applies before `stage` and `severity` settings, which do not change which
findings are listed.

The result has `capture_digest`, the SHA-256 of the canonical capture, the
`stage` that ran, `findings`, `counts` of findings per severity (`error`,
`warning`, `info`), `blocks_publish`, `truncated`, `omitted`, `totals` (the
number of findings of each rule that ran), and when paste rules run, any
default `assumptions` and `exposed_pad_basis` (`"largest_pad_heuristic"` or
`"explicit"`). A report with no findings, listed or omitted, is clean. Findings
are sorted by rule and exact identity, independent of the order in which
documents are read. Hole identity includes its index in the authored footprint:
reordering holes can change which measurement is listed first. Each finding has
`rule`, its `severity` in this run, a `subject` (`kind` is `footprint`, `pad`,
`terminal`, `package_pad`, `hole` or `contact`, with its exact footprint, part
or symbol reference and a `source` whose `kind` is `document` with its `path`,
`draft` or `catalog`; a `hole` has its authored index and the surrounding pad
`number`; a `contact` also has the symbol `unit`, the shared position `at_nm`
and the `terminals` there, each with its pin number `terminal`, its `name` (or
null) and its `electrical_type`),
the authored pad `occurrences` it involves (`index` and 1-based `ordinal`), any
protruding `fabrication` items (`kind` is `graphic` or `artwork`; `index` is the
zero-based position in `graphics` or `artwork`, respectively, counting all purposes;
for drafts, count outlines or artwork separately in primitive-ID order), the
`measured` value, the `limit` (`value`, `unit` and `comparator`: `min` for an
inclusive minimum, `max` for an inclusive maximum or `exclusive_min` for a
strict minimum) and its `basis`. Units are `count`, `nm`, `per_mille`
(thousandths) or `ppm` (parts per million). `measured.value` is an integer
unless paste coverage exceeds the unsigned 64-bit range. In that case it is
an object such as `{"status":"overflow","decimal":"25000000000000000000"}`
with the exact ppm count, as in `pcb.inspect_pad_openings`. A `project_rule` basis names the
document and section here; a `standard` basis names the standard's `doc`,
`edition`, `clause`, `table` when there is one and the `condition` the limit
applies to.

| Rule | Reports |
| --- | --- |
| `pad.number.repeated` | A footprint has more than one pad with the same number; one finding per number lists every occurrence. |
| `package.terminal.unmapped` | A symbol terminal has no pad in a package map. |
| `package.pad.unaccounted` | A package with a symbol has a footprint pad that is neither mapped nor listed as unconnected. |
| `package.pad.not_in_footprint` | A package names a pad number its footprint does not have. |
| `package.pad.repeated` | A package assigns the same pad number more than once. |
| `symbol.contact.mixed` | Terminals share one pin position in a unit of a transported symbol (`pcbcraft-symbol/7` and later) but do not belong together: they have different names or different electrical types, for example a `power_out` with a `power_in`. The measured count is the number of groups the contact joins. Terminals with the same name and electrical type form one group and stay silent whatever their pin numbers, such as GND pins 1, 2 and 3; unnamed terminals of one type form one group of their own. |
| `pad.annular_ring.plated` | A plated through-hole land leaves less than 0.050 mm of copper around its circular drill or slot on an external face (IPC-2221A 2003, 9.1.2, Table 9-2, external supported hole). |
| `hole.annular_ring.non_plated` | A land whose copper contains the centre of a non-plated hole leaves less than 0.150 mm around it (IPC-2221A 2003, 9.1.2, Table 9-2, external unsupported hole). |
| `pad.paste.area_ratio` | A resolved paste aperture on either side of a pad has an area ratio at or below the configured threshold (default 0.66, IPC-7525 May 2000, 3.2.1.1). One finding per pad reports the lowest failing ratio. |
| `footprint.courtyard.missing` | A footprint with pads has no closed, positive-area courtyard outline, whether or not `courtyard_required` is set (IPC-7351 2005, 3.1.5.4). |
| `footprint.courtyard.enclosure` | A nominal external copper land or fabrication outline protrudes beyond the courtyard. One finding lists the affected pads and fabrication items with their worst signed margin (IPC-7351 2005, 3.1.5.4). |
| `pad.silkscreen.overlap` | Exposed mounting-side copper overlaps footprint silkscreen ink (IPC-2221A 2003, 4.6). |
| `footprint.pin1.missing` | A footprint with at least three pads and a unique pin `1` or `A1` has neither a distinct land shape nor an unambiguous orientation mark (IPC-2221A 2003, 10.2.4). |
| `paste.pad.coverage` | An exposed surface pad's mounting-side paste coverage, rounded to whole ppm, is outside the configured band (project default 50–80%, `500_000`–`800_000` ppm). Automatic selection ignores through-hole and `all_copper` pads; naming one in `paste.exposed_pads` returns `invalid_params`. |

The checker compares before rounding down reported rings to whole nanometres
and ratios to thousandths. An annular ring exactly at its minimum passes;
the paste area ratio must exceed its limit (`exclusive_min` in the report).
A plated ring is the shortest distance from the drill edge or the slot outline
(including its ends) to each external land outline (including format-8
`opposite_copper` and format-9 external copper overrides). A non-plated ring is
the copper from the hole edge to the nearest point of the land outline,
including rounded corners and the land's rotation; holes whose centre is not
strictly inside any land have no ring. Rings follow the native copper contour,
including its integer-projected corners. The minimum comparison uses squared
distances for half-nanometre contour radii, without rounding near tangency; for
analytic regions, arcs or a rotated rounded rectangle with a fractional contour
radius it uses that native floating-point contour without a tolerance. Paste
area ratio uses the pad's resolved paste apertures on a 0.125 mm foil by
default (a thickness inside the IPC-7525 Table 1 ranges for 0.5 mm pitch QFP,
0402, 0201 and fine-pitch BGA apertures): windowed paste openings
(`pcbcraft-footprint/15` and `/21` through `/26`), per-side paste overrides
(`pcbcraft-footprint/9` and later), process paste margins and ratios
(`pcbcraft-footprint/14` and later, inherited from footprint process defaults),
or the mounting land on an ordinary surface pad. Explicitly omitted or closed
paste apertures produce no area-ratio finding.

[Exposed-pad coverage](footprint-schema.md#paste-coverage) uses the pad's own
mounting-side openings (zero if omitted). The checker rounds the percentage
in ppm to the nearest integer, ties up, before comparison, without capping it
at 100%. If separate mounting-side paste artwork or a paste-only pad touches
that copper, the checker skips coverage for that land. For selection and the
coverage denominator it unites the mounting land with its pad-owned mounting-side
copper artwork. Overlaps count once. If that union fails or is disconnected,
the base land counts only for ranking. The checker does not substitute the
runner-up if the largest pad cannot be measured. Default and process-derived
paste still use the base land. Lands without the positive size the format
requires are not measured; strict loading reports them.

The courtyard check uses the union of positive-area technical rectangles,
artwork rectangles, circles and closed polylines, and measures all native land
shapes (rectangles, rounded rectangles, circles, ovals, polygons, compound,
chamfered and trapezoid lands). It skips enclosure if the courtyard is missing.
A negative reported margin indicates a protrusion; a zero margin is allowed
because the footprint does not specify an IPC-7351 density level. For compound
outlines the measured margin is an estimate. Silkscreen uses each artwork's
stroke and fill, and a nominal 0.15 mm stroke where a legacy path or rectangle
has no authored width. Circles and arcs are measured without converting them to
line segments; text strokes use the drawing paths. The
checker clips mounting copper to the pad's explicit mask opening or applies
its mask margin (inherited from the footprint unless overridden). Closed or
omitted openings expose no copper. Board-specific expansions are not used. Pin-1 marks are
inferred from a distinct mounting land shape (after copper overrides; omitted lands do not establish distinctness) or a local silkscreen or fabrication mark
nearest to pin 1; this does not recognize a symbol, glyph or annotation as pin
1 by its spelling.

Every rule has a severity (`error`, `warning` or `info`), the stages it runs at
(`edit`, `publish` and `place`) and whether it is required. The five map and
repetition rules above are required errors and the eight geometry, paste and
marking rules are optional warnings, so they do not block publication at
their default severity; every rule runs at every stage.
`symbol.contact.mixed` is an optional warning, because such a symbol loads and
publishes; symbols resolved only from the loaded catalog are not checked for it.
The optional `stage` parameter
(default `edit`) runs only the rules for that stage. `blocks_publish` is true
when a finding is an error from a rule that also runs at `publish`.

The optional `paste` parameter tunes `paste.pad.coverage` and
`pad.paste.area_ratio` for one run without changing the capture digest:
`coverage_min_ppm` (default `500_000`), `coverage_max_ppm` (default `800_000`),
`stencil_thickness_nm` (default `125_000`, 10 µm–1 mm), `area_ratio_min_per_mille`
(default `660`), and `exposed_pads` (optional map from footprint ID or
`library/id` to pad numbers, overriding the largest-pad heuristic; unknown
footprints or pads return `invalid_params`).

The optional `severity` parameter maps rule IDs to a severity for this run, for
example `{"package.pad.repeated": "warning"}`. Discovery lists each registered
rule and its allowed override values. An unknown rule or `info` for a required
rule returns `invalid_params`; required rules accept `error` or `warning`, and
optional rules accept `error`, `warning` or `info`. Overrides change only the report, never the capture digest,
loading or publication. An override applies to every finding of the rule in that run;
a single intentional contact cannot be acknowledged on its own yet. Rules are registered by ID; user-written rules are not
supported yet.

The check reports defects; it does not relax validation, repair a document or
make a refused one loadable.

## Edit and publish native items

On desktop, **New → Library** creates a native library in a folder you choose and
registers it after its manifest is durably written. Choose its name, portable
library ID and license, then **Choose folder…**. Pick an existing empty folder to
make it the library itself, or make a new folder in the picker. A folder that
already contains anything is refused and nothing is written, and so is a new library
when the saved library list or the 1 GiB catalog limit is already full. If creation fails
partway, cleanup removes the files and folders it made, including a folder it
created, so a chosen folder is usually left empty for another try. Cleanup is best
effort: anything another program made or replaced meanwhile is kept, and the error
then says what remains, so that folder must be emptied before trying again. The `user` placeholder,
`project-` IDs and bundled identities cannot be publishing destinations. External
source manifests claiming `project-` IDs are refused; existing project-pinned
records keep their addresses.

Select a symbol or footprint in a writable library and choose **Edit** to open
that exact revision in its existing editor. **Edit copy** creates a derivative
under a fresh item identity and is also available for read-only libraries.
**New → Symbol / Footprint** starts an independent draft. Generic-part authoring,
comparison, export and remote catalog connections remain separate work.
Both definition editors use the shared editor zoom range up to 102400%, with the
same pointer anchoring and pan controls as PCB layout. Fit uses the available
canvas around panels without magnifying its screen margin with tiny artwork.

In either editor, **Library → Publish…** (or Ctrl/Cmd+S) chooses a writable
registered native folder. The first successful publication binds the editor to
that library and item; later changed publications retain its identity and add
immutable revisions. A known newer revision requires confirmation because the
older draft may omit intervening changes; publishing does not merge them.
A reopened draft without a recorded published base also requires confirmation
when the item already exists. The editor status bar shows its collection and
publication state. New items inherit the writable collection selected in Parts
Library, and their Publish dialog can change that suggestion.

Choose another collection in Publish to use **Publish copy**, or select
**Save as → New item** to make a derivative within the same collection. The
original stays unchanged, and the editor continues on the copy after a successful
write. **New library…** is in the collection selector; creation returns to Publish
with that collection selected. Cancelling or failing a copy leaves the original
editor identity and all published records intact. The separate **Edit copy**
action remains available when an independent draft workspace is preferred.
Symbols inherit the manifest license, so their recorded license must match the
destination; footprint records retain their own license.

Published revisions have their own counter. A new item's first publication is
`r1`, however many draft edits preceded it, and each later publication follows
the highest revision already in the library. New symbols, footprints and parts
get readable file names from their name, such as `symbols/atmega8-r1.json`:
lowercase ASCII letters and digits, other characters joined by `-`, and `item`
when nothing remains. Later revisions reuse the stem of the item's existing file,
so an item published before readable names keeps its `item-<id>` stem. When
another item already uses a stem, a suffix such as `-2` is added. Readers never
use file names for identity, which stays in the record contents. The status bar
confirms a publication with the item's name, for example **Saved ATmega8 to the
library.**

Preparation validates captured geometry and returns native documents without
confirming a save. The host rechecks the manifest and latest disk revision before
publishing complete, synced bytes under an unused filename. Write failures leave
the draft and old revisions intact. A successful write followed by a failed
refresh is reported separately and does not republish the record. If durable
confirmation is uncertain, Publish verifies or resumes that same captured
revision before allowing another publication. Newer edits remain unsaved.
Publication and source refresh never change placed definitions or project history.

Categories use the same publication path. `library.prepare_category_publication`
creates a category or prepares its next revision from a complete category record
and the destination's documents, refusing a stale `base_revision`. It returns the
new document, such as `categories/resistor-r2.json`, with a review of the changed
fields and the parts that pin the base revision; those parts keep their pin and
are not rewritten. It has no desktop control yet. See
[creating and revising a category](part-schema.md#creating-and-revising-a-category)
for its checks.

**Save Library Copy** saves an unfinished `.pcitem.json` draft outside the catalog;
it does not publish it. Published records have no companion editor file. Opening
a published item reconstructs repeatable session primitive IDs in native record
order while preserving terminal, pad and unit IDs. Browser editing and downloads
remain available; publishing and native library creation are desktop-only.

## Shared commands

GUI source loading and MCP use the same validated catalog transaction. Native
folder reads and desktop bundle parsing run on a single background worker;
MCP supplies already transported UTF-8 document text rather than asking the
engine to read a path. A headless session can instead start with library folders,
including their 3D model files: see
[loading library folders](../automation/headless-mcp.md#load-library-folders).

| Command | Parameters and result |
| --- | --- |
| `library.load_source` | `source` is a personal portable ID; `documents` maps supported relative paths to file text. Returns source inspection. |
| `library.list_sources` | No parameters. Returns source identities, trusted `builtin` status, licenses, counts and file/conflict diagnostics. |
| `library.search` | Optional `query` and `kind` (`symbol`, `footprint`, `category`, `part`, `manufacturer_part` or `model`). Returns current unambiguous items, their exact keys, formats, provenance and content digests. |
| `library.remove_source` | `source`. Removes an external catalog source without changing pinned definitions; bundled sources are read-only. Use `app.library_source` in the live editor to also forget a personal registration. |
| `library.read_symbol` | Either `library`, `definition` and `definition_revision`, or a placed `symbol` ID. Returns one symbol definition's pins, drawings and default fields; see [reading a symbol definition](#reading-a-symbol-definition). |
| `library.prepare_category_publication` | `category` (a complete category record), destination `documents` and, to revise, `base_revision`. Returns the new category document, its `revision`, a `fields` review and the destination parts that pin the base revision, without writing. See [creating and revising a category](part-schema.md#creating-and-revising-a-category). |
| `library.prepare_model_import` | Destination `documents`, model `metadata` and `step_base64`. Returns a validated model record, its asset identity and an inspection of what the reader saw (solid count, units, model-frame bounding box) without writing; headless only. See [importing a 3D model](#importing-a-3d-model). |

Part search also matches authored description and keyword text, but not link
labels or URLs; see [descriptive metadata](part-schema.md#descriptive-metadata-and-search)
for the normalization and bounds.

With `inspect: false`, `library.load_source` and `library.remove_source` return
only the unchanged project revision; the read commands (`library.list_sources`,
`library.search`, `library.read_symbol`, `library.prepare_category_publication`,
`library.prepare_model_import` and the
focused headless `library.preview_pin_remap` query with its candidate/current-evidence
report) keep their results.
The live `app.library_pin_remap` window command instead follows normal editor
inspection suppression; use inspection to obtain its captured token/report.
See [reviewed pin renumbering](properties-and-library-editors.md#review-pin-renumbering).
For an explicit-library `schematic.place_symbol`, pass `library`, `definition`,
`definition_revision` and `definition_digest` from search, plus the usual sheet,
coordinates and `expected_revision`. Placement checks both project revision and
the exact definition content, so a source refresh during a preview cannot
substitute another symbol. Existing starter-only calls remain valid.

A removed source cannot be restored by a late worker result. A source change
through MCP while a worker is loading invalidates that delayed result. A blocked
filesystem read retains the single worker slot until it returns; removing its
registration discards the result, and application shutdown does not wait for the
reader. Project commands and editing remain independent of the reader.

Native part/category definitions and exact dependency resolution are described
in [part-schema.md](part-schema.md). Native part selection pins its complete dependency closure into project
instances. Reviewed project updates, additional library authoring tools, remote providers and
external-format imports remain separate work. The native source, assignment and
offline handoff behavior is the bounded library MVP in #92.

### Reading a symbol definition

`library.read_symbol` returns one symbol definition, so an agent can compare
pin lengths, spacing, line widths, body size and field positions without
reading the whole project. Give exactly one address:

- `library`, `definition` and `definition_revision` read an exact loaded
  catalog record. This needs no open project. The reply adds the record's
  `license`.
- `symbol`, a placed symbol ID from project inspection on any sheet, reads the
  definition pinned in the open project. This also works for imported symbols
  and for definitions whose library is no longer loaded. The reply adds
  `instance` with the `symbol`, `part_instance`, placed `unit` and the
  instance's own `field_layout`.

Every reply has the unchanged project `revision`, `source` (`library` or
`project`) and `definition`. The definition uses the native symbol fields
(`library`, `id`, `revision`, `format`, `name`, `reference_prefix`,
`default_value`, and `provenance`, `behavior`, `defaults`, `category` and the
symbol's own [`source`](symbol-schema.md#source-provenance) when present). Each entry in `units` keeps its native `id` and `drawing` and lists
its `pins` as rows:

| Field | Meaning |
| --- | --- |
| `number` | Terminal number, such as `"1"` or `"A3"`. |
| `name` | Terminal name, or null. |
| `electrical_type` | Such as `passive`, `input` or `power_in`. |
| `x_nm`, `y_nm` | Wire attachment point from the symbol center. |
| `orientation` | `right`, `down`, `left` or `up`: the direction from the attachment point toward the body. |
| `length_nm` | Drawn lead length. |
| `appearance` | The complete native pin appearance, including style and text heights. |
| `alternates` | Declared alternate functions. |

All lengths and positions are integer nanometres in symbol axes, with positive
Y pointing down. Older pins without a native appearance have null
`orientation`, `length_nm` and `appearance`; their leads are ordinary strokes
in `drawing`. Default field placement is `definition.defaults.field_layout`;
a field with no layout entry, or with a null `offset`, uses automatic
placement.

The command changes no project, revision, history or catalog. It is available
in read-only sessions and through live MCP, and keeps its reply with
`inspect: false`. A reply over 4 MiB is refused with `cap_exceeded`. An unknown
placed symbol or unavailable record gives `not_found`; a record with
conflicting loaded copies gives `unavailable`.

### Importing a 3D model

`library.prepare_model_import` turns one STEP file into a
[`pcbcraft-model/1`](../design/3d-model-records.md) record for a native library.
It takes the destination `documents` (including `library.json`, as for
`library.prepare_publication`), `metadata`, `step_base64`, and optional
`base_revision` and `allow_older`. It writes nothing and accepts no path.

| `metadata` field | Meaning |
| --- | --- |
| `name`, `license` | Required, as for other records |
| `redistribution` | Required: `allowed`, `not_allowed` or `unknown`; there is no default |
| `source` | Required provenance: `kind`, `reference`, `locator` |
| `id` | Optional portable ID. Omitted, it is derived from `name` like a file name stem, and must be new to the library |
| `up_axis` | Optional `z` (default) or `y` |
| `origin_offset` | Optional `{x_nm, y_nm, z_nm}`, each within ±100,000,000 |

- **File.** 1 byte to 8 MiB inline (about 10.7 MiB as base64). The whole
  request, `documents` and the JSON envelope included, must fit the 16 MiB MCP
  frame, so a large library can still get `request too large`; a model record allows 64 MiB, which the desktop imports from a path.
  The STEP reader must accept every solid: a file it rejects, one with no
  solid, or one with any refused solid is refused. Any refused solid is
  reported first: the error counts them and names the first refused entity
  and its geometry code. Only a file with no solid and no refused solid
  reports that it contains no solid. This is the reader the 3D views use, so a
  solid with an edge it can fit to a surface within the accuracy the file states,
  such as a pin cut at an angle, is accepted. A file that states a very fine
  accuracy can [still be refused](../design/geometry-kernel.md#known-limits-and-open-work).
- **Revisions.** A new ID is `r1`. A known ID gets the next revision and, as
  for other publications, needs a `base_revision` no older than the latest
  revision, or `allow_older`. Without either, the import is refused with an
  error that names the latest revision, the `base_revision` to pass and the
  revision the import would become; `app.library_import_model` refuses it
  before starting its worker, against the loaded catalog, so the call itself
  fails. Content identical to the latest revision is refused
  as already published; older revisions are not compared.
- **Result.** `address`, the record in `documents` under its generated path
  (`models/<stem>-r<N>.json`; a later revision keeps the existing record's
  stem when the new file name fits the 128-character limit, and otherwise
  takes the stem made from `name`; a taken name gets a `-N` suffix, so use
  the returned key rather than building it from `name`),
  `asset` with its `path` (`models/assets/<sha256>.step`), `sha256` and
  `size_bytes`, `inspection`, and `saved: false`. The bytes are not echoed; the
  result is kept with `inspect: false`.
- **Inspection.** `inspection` reports what the STEP reader saw, from the one
  read that validates the file, so the body can be checked before a package
  binds it:

  ```json
  {
    "solid_count": 1,
    "body_count": 1,
    "length_units": [{ "millimetres_per_unit": 25.4, "name": "inch" }],
    "bounding_box": {
      "min_nm": { "x_nm": -1500000, "y_nm": -800000, "z_nm": 0 },
      "max_nm": { "x_nm": 1500000, "y_nm": 800000, "z_nm": 1100000 }
    },
    "bounding_box_problem": null
  }
  ```

  | Field | Meaning |
  | --- | --- |
  | `solid_count` | Bodies as the file places them: a part an assembly places twice counts twice |
  | `body_count` | Distinct bodies read. A surface model gives one body for each closed shell and one for its remaining shells |
  | `length_units` | Each distinct length unit the bodies were read in, smallest first, as millimetres per unit. `name` is `micrometre`, `millimetre`, `centimetre`, `inch`, `foot` or `metre`, and `null` for any other scale |
  | `bounding_box` | The axis-aligned box of every placed body in the [model frame](../design/3d-model-records.md#model-frame), in nanometres |
  | `bounding_box_problem` | `null` with a box. When the kernel cannot bound a body, or a coordinate of the box lies more than 1 km from zero, the box is `null` and this names the reason; the import is still prepared. Each of `x_nm`, `y_nm` and `z_nm` is checked on its own, first in the file's frame and then in the model frame |

  The box is always in nanometres, whatever unit the file uses. It follows the
  file's assembly placements and then the record's source frame, so `up_axis`
  and `origin_offset` in `metadata` move it: a body that should sit on the
  board reports `min_nm.z_nm` of 0, and a centred body reports opposite `x_nm`
  and `y_nm` corners. It bounds the curved faces, not only the vertices, and
  each coordinate is within a nanometre. A package binding's alignment is not
  applied; it belongs to the package, not the model.

  Limits: the unit is the one the reader applied. A file that states no length
  unit, or one the reader cannot resolve, is read as millimetres and reported
  as `millimetre`, so compare the box with the expected body size. The reader
  may fit an edge trim within the accuracy the file states, so a box can differ
  from the CAD tool's by that amount. Colours, pin 1 and the body's shape are
  not reported. The measuring work is bounded: a placement that only moves a
  body, turns it by quarter turns or mirrors it is measured from the body's own
  box, and at most 1,000 other placements, each of which moves its body first,
  are measured. A file with more of those reports no box and says so. The
  measuring finishes before the reply, so a large model delays the commands
  that follow it in the same session.

It runs in headless and read-only sessions. An open editor refuses it with
`unavailable`, because reading STEP would block the editor.

In the desktop app, **Parts Library › New › 3D model** opens a file picker and
a form for the name, license, redistribution and source
([how to](library-workspace.md#how-to-import-a-3d-model)). The form derives the
ID from the name, so it imports new models only. A new revision, an explicit
ID or an orientation needs the command itself: `id`, `up_axis` and
`origin_offset` go inside `metadata`, while `base_revision` and `allow_older`
are top-level parameters beside it. The form runs `app.library_import_model`, which imports a file by path and
publishes it: `source` (a registered writable library, as for
`app.library_publish`), `path` (an absolute `.step` or `.stp` file), the same
`metadata`, and optional `base_revision` and `allow_older`. A worker thread reads
at most 64 MiB + 1 byte, runs the same preparation, writes the asset and then
the record, and refreshes the catalog, so `library.search` with `kind: "model"`
lists the model. The outcome is reported in `library_editors.notice`, and an
uncertain write in `library_editors.publication.unconfirmed` (document `0`).
By default the command replies as soon as the worker starts, and calling it
again before it finishes is refused with "Finish the current library operation
first." Pass `wait: true` to have the reply wait for the outcome instead: it
returns `model_import` with `state: "saved"`, the saved `model` (`source`,
`library`, `id`, `revision`, `name`, `sha256`, `size_bytes`) and the `notice`,
or fails with the refusal or write error as its message. The editor holds such
a reply for up to 10 minutes, so start `pcbcraft-cli mcp` with a `--wait` at
least that long (the configuration the editor copies uses 630 seconds); the
default 5-second client wait gives up first. A waiting request answered before
the import finishes, because it expired, its client disconnected or it reached
its reply time, fails with code `no_reply`: the import carries on and may still
save the model, so follow it up as below rather than assuming nothing changed.
Without `wait`, poll `inspect_editor` until `library_editors.publication.busy`
is false, then read `library_editors.notice`.
While it is unconfirmed, `app.library_verify_model_import` (no parameters)
verifies that same captured revision. It can write missing files only after
the destination has loaded successfully. A failed refresh allows confirmation
of existing files only.
In the desktop app, **New › 3D model** becomes **Verify unconfirmed 3D model
import** for this, and **Review edits** in the close prompt runs it too when no
part or library document is unsaved. Importing the captured request again (same
`source`, `metadata` and file contents) is a retry and also verifies it. Any
other import is refused with nothing written, and runs as asked once the
capture is verified. Headless MCP answers `needs_live_editor`.

## Part definitions and categories

The [native part example](../../examples/native-parts/README.md) exercises the same
folder/bundle path with a resistor, connector and IC. Part/category files are
validated independently; complete resolution checks their exact cross-library
references and typed values. Unresolved items stay inspectable and show their
diagnostics rather than silently choosing another revision.

| Command | Parameters and result |
| --- | --- |
| `library.resolve_part` | `library`, `definition`, `definition_revision`. Returns the exact part, symbol, category and package footprints after semantic validation. |
| `library.part_pin_map` | `library`, `definition`, `definition_revision`, `package`. Returns the [validated terminal rows and unconnected pads](part-schema.md#part-fields) without changing the project. |
| `library.parse_quantity` | `quantity`, `value`. Normalizes compatible unit-aware input into exact canonical base-unit JSON. |
| `library.compare_parts` | `candidates` (exactly two `part` or `manufacturer_part` keys, each with a category), optional typed `requirements` and optional `present` (field IDs that must have a value). Returns the shared `category` (or `null`), each candidate's `categories` entry, each candidate's part, manufacturer, MPN and packages, then one row per field of either category with `defined`, both values, `same`, the requirement and a `pass`, `fail` or `unknown` result per candidate. |

These are read-only shared engine operations and need no open project.
A comparison covers loaded sources only, and each candidate needs a category.
The candidates may come from different libraries and categories. Rows list the
first candidate's category fields, then the second's other fields. `defined`
says which candidates' categories define the field; the other side has no value.
A shared field ID always has one meaning across loaded categories, so its
values compare; `same` is `null` when a value is missing.
Values are canonical, so 0.1 µF and 100 nF compare as the same value.
A missing value is `null`. When that field has a requirement, its result is
`unknown` and it never satisfies the requirement; a field without a requirement
has `results: null` and does not affect `suitability`. A field named in `present`
without a typed requirement keeps `requirement: null`; its result is `pass` for any
value and `unknown` for a missing one. A candidate's
`suitability` is `fail` when any result fails, else `unknown` when any required
value is missing, else `pass`; it is `null` without requirements or `present` fields. Package names are shown as authored;
they do not establish mapping compatibility or an approved substitution. Resolving
a definition neither pins it into a project nor changes assignment/placement.
Native part Value controls normalize the explicit primary quantity. The part
selection form edits typed requirements, package and MPN; symbol-only Value
controls retain free text. Applying an MPN that misses a requirement is refused
with one sentence per unmet field, such as "Resistance 100 mΩ does not meet
4.7 kΩ to 5.1 kΩ."; `part.set_selection` keeps the structured findings in its
refusal for agents.

`schematic.place_part` accepts the exact part identity and `definition_digest`
from `library.resolve_part`, coordinates and `expected_revision`. Optional
`package`, typed `requirements`, `manufacturer` reference and
`manufacturer_digest` select the initial combination. `part.set_selection`
accepts the instance `component` ID, optional changed selection fields and
`expected_revision`. Omitting a field preserves it; null clears a package or
manufacturer. A placed footprint must be removed before its package is cleared.
Manufacturer search uses `kind: "manufacturer_part"`; item inspection includes
the record and digest. A part's digest covers all its dependencies, so refreshing
a category or footprint invalidates a pending placement too.

## Live workspace commands

`app.set_workspace` accepts `workspace: "library"`, an optional source `view`
and `placement: "here"`, `"beside"` or `"window"`. `inspect_editor` reports
`workspace: "library"` and a per-view `library_workspace` containing source,
Type, query and selected exact key. `app.library_browse` changes those view-only
choices; `type` is 0 All, 1 Symbol, 2 Footprint, 3 Generic part, 4 Orderable part.
`app.library_source` uses the same source actions as the ribbon: `add`, `refresh`,
`relocate`, `remove`, `delete`, `export`, and desktop `new` (a metadata form and folder picker). Add and relocate open a host picker only when `path` is absent (below); export always opens one, and Delete retains
the ordinary confirmation. Source folder I/O never runs on the editor thread.
Each action addresses a Library workspace `view`, except `refresh` with an
explicit `source`: omit `view` and it reloads that registered folder from disk
without a Library pane, so a script can pick up library files it wrote and then
preview or apply the new footprint revisions. That reload needs a local folder
registered on this desktop, with or without `wait`, so it never opens a folder
picker. It never fetches a Git connection: refreshing one needs its Library pane
`view`. Without `view`, refresh takes only `source`. The published parameter
schema says the same, so a generated client needs `view` for every other action
and for a refresh without `source`. The command returns when the
reload starts on a worker; pass `wait: true` (below) to have it return when the
reload has finished, or follow it in `inspect_editor`, which needs no open
project: `library_sources.reading` names the local folder source being read
(`null` when none), and `library_sources.sources` gives each registered local
folder's status (`Loading…`, `Available`, or why it didn't load). Wait until
`reading` is no longer your source, then read its status. In a project,
`library.available_revisions` is refused while the reload runs and then lists the
new revisions; `library.search` is not refused and can still return the old
catalog.

On the desktop, `new`, `add` and `relocate` accept an absolute `path` instead of
the picker, so an agent can finish the step without a person. `new` with `path`
also takes optional `name` (default: the folder name), `library_id` (default:
derived from the name, as the form does) and `license` (default:
`MIT OR Apache-2.0`). The command refuses a `name` or `library_id` longer than
64 characters and a `license` longer than 128, the library manifest's own limits.
It applies the form's ID rules and writes through the same create path as the
New library folder picker: an empty folder (or a path that does not exist yet)
becomes the library itself, with no subfolder, and a folder that already holds
anything is refused with nothing written. `add` with `path` loads the library in
that folder; an empty folder keeps the load error instead of opening **Create a
library here**, so use `new` with `path` for it. `path` is limited to 4096 UTF-8
bytes (the schema's `maxLength` counts characters, so it is only an upper bound):
a longer `path` is refused when the command is admitted, and a longer folder from
a picker is refused before it registers, because saved registrations keep at most
4096 bytes. The library is
registered when `inspect_editor` shows it as a source.

`refresh` rereads the folder on a worker and replies as soon as the read starts.
Pass `wait: true` with it to have the reply wait for the reload instead: the
usual reply then also carries `library_source` with the `source`, its `name`,
`state: "available"` and its `symbols`, `footprints`, `models` and `parts`
counts plus the number of `problems`, or the command fails (code `unavailable`)
with the source's load error. While the library stays in use as last loaded, that
error ends with the note the source row shows. `wait` applies only to `refresh` of a local folder
registered on this desktop, which never opens a picker; it is refused before
anything starts for other actions, including `git` and `cancel_git`, and for a
Git connection, whose refresh can be cancelled and keep its old snapshot. The editor holds such a
reply for up to 10 minutes, so start `pcbcraft-cli mcp` with a `--wait` at least
that long (the configuration the editor copies uses 630 seconds); the default
5-second client wait gives up first. The reply reports the outcome of the read
this refresh started, with the counts that read loaded, even if another read of
the source starts or finishes after it. A waiting request answered before the
reload finishes, because it expired, its client disconnected or it reached its
reply time, fails with code `no_reply`: the reload carries on and may still
update the source. Follow it in `inspect_editor.library_sources` as above.

`app.library_catalog_edit` addresses a Parts Library `view` and opens its selected
exact symbol/footprint/part/orderable, or switches to the open document when that
identity is already open (for symbols, footprints, parts and orderables alike); `copy: true` creates a new identity. `app.library_browse`
accepts `definition_revision` with `item` to select an older revision explicitly.
`app.library_publish` takes `document`, `expected_revision`, a registered writable
`source`, and optional `allow_older` or `copy`. A different destination library
creates a new item identity; `copy: true` does the same within one library. These live commands share the GUI handlers.
`app.library_copy` creates an independent copy of an open draft.
`app.library_import_model` imports a STEP file by path into a writable source, and
`app.library_verify_model_import` verifies an unconfirmed import
(see [importing a 3D model](#importing-a-3d-model)).

Headless or live MCP can call `library.prepare_publication` with the captured
`item` envelope, transported destination `documents` (including `library.json`),
optional `base_revision`, `allow_older` and `copy`. It returns an address, native document
text and `saved: false`, including with `inspect: false`. It accepts no filesystem
path and neither writes nor binds an editor. Destination resolution, durable
publication and catalog refresh remain host responsibilities.

`inspect_editor.library_destinations` reports writable host source IDs, and
`library_editors.publication` reports in-flight or unconfirmed save ownership
without filesystem paths. Later live edits remain unsaved when a captured
publication finishes. Save As changes the edited identity and invalidates
property drafts or gestures captured for the original, without discarding them.

## Generic and orderable part documents

In **Parts Library**, choose **New → Generic part** to open a part document in
the Items region. The Browser and Preview remain available, and the named document
tabs switch between Browse and retained part documents. A published symbol
also offers **Create part from this symbol** in its editor. **Edit** reopens an
exact published generic or orderable part; **Edit copy** gives the derivative a
new identity while preserving its licence and source provenance.

Use **Browse** beside Symbol, Footprint, Category or Generic part to open the
shared searchable chooser. Narrow results by library, inspect the native preview,
and confirm with Choose. Arrow keys move the selection and Enter confirms it;
Cancel preserves the current association. Results default to the latest revision
of each item, with **Include older revisions** for an explicit historical choice.
Opening an already selected older revision retains that exact selection. Results
are paged in sets of 50, and matching metadata is cached until the search, filter
or loaded sources change. The form itself shows only its chosen association.

Symbol and footprint associations are optional. Use **Clear** to remove a symbol;
its pin maps clear in the same undoable edit. **Add footprint…** opens the chooser
and creates a package only when Choose confirms a footprint. Cancel leaves the
part unchanged. A footprint-only part can publish without a dummy symbol. Choose
an optional category and its primary quantity field. Fixed parameters use the category's typed input parser; Apply value commits
an entered value, Reset value restores it, and applying an empty field removes
that fixed requirement. Each package selects an exact footprint revision. When a symbol is present,
explicitly assign every physical pad to a symbol terminal or to Unconnected.
Several pads can belong to one terminal. When a pad's menu lists more than twelve
choices, it opens with a filter field: type part of a terminal number or name to
narrow the list. Matches at the start of a number or name come first, then
matches inside one. Up and Down move the highlight, Enter assigns the
highlighted terminal, and Escape clears the typed text before it closes the
menu. Unassigned and Unconnected stay at the top and match their own names.
Selecting a mapping row highlights its
pad and corresponding terminal, including a terminal on another symbol unit.
Units are read-only here and remain editable in the Symbol Editor. Package
details bind the package to an exact 3D model revision, mark it as having no
body, or leave it unbound, and a bound model takes an alignment; see the
[library workspace](library-workspace.md) for the form and the
[model record contract](../design/3d-model-records.md) for the binding.

The part document also carries **Description**, **Keywords** and **Links**
fields: a one-line summary, a list of search tags and a list of label/URL
pairs. Leaving a field blank, or removing its last row, leaves that key out of
the native record entirely — no `null`, no empty array. The
[descriptive metadata contract](part-schema.md#descriptive-metadata-and-search)
defines the exact character/count bounds, case-insensitive duplicate rules,
HTTP(S) URL requirement and the rule that a loaded record never fetches a link.
Draft edits check those bounds before they are accepted; publication checks the
declared envelope and resolves the exact dependencies.

The editor prepares new generic part revisions in `pcbcraft-part/6`, whether
or not they carry device ratings or descriptive metadata. Clearing an optional
field keeps the format current. A package with a 3D model binding makes the
revision `pcbcraft-part/7`, and publication requires its exact model record to
be loaded. An edited definition has a different dependency
digest, so placement captured against the earlier content must be refreshed.
Schematic placement still requires an exact symbol.

The fixed footer has the primary **Publish…** action and publication/destination
state. It opens the destination form; choose a writable library, or use **New
library…** when none exists, then confirm Publish. The new-library form asks for
a name and folder before returning to the captured publication.

Publish validates each declared symbol, category, typed value and package
map, then uses the same native-folder destination, no-clobber write and recovery
path as drawing publication. Only resolved published records enter placement.
An incomplete map stays in the document and cannot replace a valid published
revision. Part documents have their own revision-checked Undo/Redo and are kept
only in the current application session; closing changed work requires an
explicit discard decision. They have no persistent draft-file format.

Once the generic part is published with a package, **Add orderable part** opens
its manufacturer/MPN document, with package, optional datasheet and typed
specifications. Datasheet links are saved as text and are never fetched on load.
The exact owning generic part must already resolve before its orderable record
can publish. Both records use the ordinary Parts Catalog placement and offline
project-pinning path; plain symbol placement remains available. Placement fills
the instance's Manufacturer, part number, Datasheet, Description and text
specification fields from these records; see
[library data in instance fields](part-schema.md#library-data-in-instance-fields).

Drawing editors show the loaded generic parts that use their published revision.
Publishing a later drawing revision offers those parts for review. Each selected
part opens with the exact reference advanced and its existing maps preserved;
publishing that part is a separate explicit action. Mapping problems must be
corrected before it can publish. This flow changes reusable source definitions;
reviewed adoption by already placed project instances belongs to #312.

Live MCP exposes `app.part_new`, `app.part_orderable`, `app.part_edit`,
`app.part_history`, `app.part_reference`, `app.part_pin_map` and
`app.part_focus`, using explicit
document IDs and captured revisions from `inspect_editor.library_editors.part_documents`.
`app.library_publish`, `app.library_catalog_edit` and `app.library_close` also
accept these documents. `library.prepare_part_publication` prepares validated
native part/manufacturer documents in a headless session, using already loaded
exact dependencies and transported destination documents. It accepts no host
filesystem paths and never confirms a save.

`app.part_reference` chooses a typed association field at the captured document
revision. A `new_package` field includes a new stable package ID and creates it
only when an exact footprint is confirmed. A footprint field includes its stable package ID; changing it clears
that package's old map before explicit remapping. A package's 3D model binding,
including `no_body` and its alignment, is set through `app.part_edit`; the part
form's model chooser keeps the alignment when another revision of the same model
is chosen. Category and generic-part
changes clear only their dependent values. Re-selecting the same exact address
is a no-op. `library.search` accepts `include_older: true` to browse the same
available, unambiguous exact revisions through MCP; default search stays latest-only.

In a generic part document, expand **Terminal pin map** to review the logical
terminal, name, electrical type, and mapped pads. Select a row to see its
full pad list below the table and prefill the terminal ID. Specify the current
pad and replacement pad. **Swap pads** exchanges ownership; if the
replacement was unconnected, the old pad becomes unconnected. **Mark old pad
unconnected** takes a pad only if its previous terminal still has a land.
**Preview remap** shows the changes without editing. **Apply remap** uses one
part-document history step. Apply or reset any unapplied fields before previewing
or applying a remap. A focused metadata field whose value is already saved in the
draft does not block either action. Apply or cancel a pending remap before saving
a project-local part so uncommitted remap inputs are not discarded. Use
**Pin mapping** to build or repair an incomplete map. Publishing a reusable
definition is separate from editing it; already placed parts do not change
without a reviewed adoption.

In live MCP, run `app.part_pin_map` with `document`, `expected_revision`,
`action: "preview"`, and `edit: {package, terminal, old_pad, new_pad, released}`
(`released` is `"swap"` or `"unconnected"`). Read the `pin_map_review.preview`
delta in that part document's editor inspection. Use `action: "apply"` with the
same edit and revision, or `action: "cancel"` without `edit`. Preview refuses to
overwrite pending remap input or a retained review for another edit (including a
different package); apply or cancel the pending remap first. Previewing an edit
that matches the current pending input is allowed without cancelling and
replaces any retained review in the same package (for example after editing the
replacement pad, or if the draft or loaded definitions change); when no pending
input is present, re-previewing the same retained review edit is also allowed.

Categories are optional typed specification definitions. The bundled starter
collections do not contain categories; an empty chooser reports that none are
loaded. The Native Parts Demo includes resistor, connector and IC categories and
can be loaded through Add library when testing typed fields.

## Personal discovery preferences

Preferences → Libraries has separate **Basic components** and **Power** switches.
They control available built-in sources for new choices; project-pinned symbols
and footprints remain available offline and retain their geometry. External
registrations are managed through the existing library source manager.

The same page configures optional **Parts Catalog placement filters**. Require a
manufacturer/MPN, a resolved footprint with a valid pin map, or select a category
and require typed parameters to be present or match Exact, At least, At most,
Range or One of comparisons. The existing category schema defines field identity,
type and units. Missing specifications fail a required condition; choosing an
orderable part uses that record's specifications rather than generic assumptions.
Schematic-only power symbols remain available. These personal settings filter the
placement chooser only, leaving Parts Library authoring and existing project
edits unchanged; they are not a project validation policy.

The expanded catalog starts at about 70% of the window and remembers resizing
through its lower-right corner. Its result cache tracks source and filter changes,
while the existing list renderer draws only visible rows. Search covers all
loaded libraries, part names/IDs and manufacturer/MPN metadata. The number of native
sources is not capped; each source keeps its bounds of 8,192 files and 32 MiB,
with the existing 1 MiB per-file limit, within the 1 GiB total described above.

The Parts Catalog is one list with one row per reusable part. Expanded results
use a dense table with Part, Default value and Library source columns, with the
selected symbol and package details on the right. A part's orderable
manufacturer parts are its options in the details pane's **Manufacturer part**
dropdown; parts and symbols without one stay listed and place as before. Search
also matches the MPN, manufacturer, name, package and specification text of a
part's options. When the search is exactly one option's MPN, ignoring case,
that part is selected with the option and its package chosen, and Place binds
both, as the Package and Manufacturer part dropdowns do. No column gets narrower
than its heading: when the side panel or the preview takes the room, the results
table scrolls sideways. In the details on the right, a specification value too
long for one line wraps inside the panel, and the labels keep one column.

**Filters…** opens a menu in both presentations. **Sort by library** (the
default) groups the list by library and keeps each library's order; **Sort by
part name** orders it by name. **Has manufacturer parts**
narrows it to parts with at least one orderable option; the category counts and
the categories shown follow the same rule. **P** (Power) clears it, because power
symbols have no orderable option, and keeps the saved placement filters. Below them, **Use
placement filters**, **Require manufacturer and MPN** and **Require footprint
and pin map** are the saved Preferences → Libraries placement filters above;
changing one there saves it. **Package name** and **Manufacturer name** list
every declared package name and manufacturer name of the loaded sources; choosing
one keeps only the choices whose package or orderable record has that name, as a
whole name ignoring case, and **Any package** or **Any manufacturer** clears it.
A choice with no package, or with no orderable record, never meets a set name, and
a package name never establishes mapping compatibility or an approved substitute.
**Library preferences…** opens that page for the
category and typed parameter filters. A row stays listed while at least one of
its placement choices meets the active filters, and only the orderable options
that meet them are listed, searched or selected by an exact MPN, so a search
cannot bypass them. When manufacturer and MPN are required, Place stays disabled
until an eligible orderable option is chosen.

**Add to comparison**, under the details of the selected native part, picks that
part, or its chosen manufacturer part, as a candidate. The same item in a part
row's right-click menu picks that row's generic part. After two picks, the large
catalog opens a **Comparison** tab beside **Results**: one row per category
field with both values, the requirement and whether the values are the same,
then each candidate's packages. **Results** shows the parts list again and keeps
the pair. This is the same comparison as
`library.compare_parts` (see [Part definitions and categories](#part-definitions-and-categories)),
so 0.1 µF and 100 nF are the same value and a missing value reads **Unknown**.
When **Use placement filters** is on and its category is the candidates'
category, its parameter filters are the requirements: each value shows
whether it meets or fails them, and a **Suitability** row sums each candidate up.
A **Present** filter requires only a value. A missing value never meets a requirement.
Candidates of different categories show their shared fields side by side; a
field only one category has shows **—** on the other side and no match.
**Close comparison** clears the pair and returns to the parts list. Enter on a focused comparison button presses only that button; it
does not also place the selected part. Comparing never changes the project.

A **Categories** list above **Libraries** shows **All categories**, every loaded
category name that has rows, with its row count, and, when some rows have no
category, **Uncategorized**. The list, and the **Category** dropdown of compact
and narrow catalogs, appear only when at least one loaded library has a category
record; libraries with none, such as the bundled starter symbols, show no
category choice. A category with no rows, Uncategorized included, is hidden
unless it is the current choice, and the header counts the categories shown. The
current choice stays chosen with a zero count when its rows go, also when the last
library that defines it is removed. Categories with the
same name in different libraries merge into one row. Each category and library
row stays on one line: a long name ends in an ellipsis and the count stays
beside it. The category and library choices combine. Compact and narrow
catalogs show the categories as a **Category** dropdown. The four tile-size
buttons remain confined to the compact panel. The side panel's right edge and
the preview divider are draggable, and both widths are saved independently of
the dialog size; the side panel is 180 to 640 points wide, and the initial
preview is narrower so additional results fit beside it.

Live MCP uses `app.set_preferences` for the same discovery settings:
`builtin_basic_components`, `builtin_power`, `builtin_simulation`, and an optional
complete `placement_filter` object. Its optional `package_name` (1 to 64 characters)
and `manufacturer_name` (1 to 128 characters) match the Filters menu's names,
trimmed and on one line. Missing top-level settings stay unchanged, while the
filter object replaces its prior criteria. Inspection returns
`library_preferences` including the exact saved category and typed comparisons.
Invalid criteria reject the complete settings update before changing preferences,
source availability or project state.

The right pane shows separate symbol and selected-package footprint canvases,
using the Library Manager's independent Fit/zoom controls, wheel zoom and drag
pan. Changing the selected package resets only its physical preview. Symbol-only
records and unassigned packages show their missing-footprint state without
inventing a physical association; package choice remains explicit.

Repeat placement is in the expanded catalog's bottom action bar beside Cancel
and Place. Browser folder and bundle preflight receive their bounds from the
same engine constants as native loading, including the 64 MiB escaped bundle
transport bound.

## Saving an imported project item

The desktop editor and MCP use `library.save_project_item` with the current
`expected_revision` and a `draft` object. The draft contains the owning project
UUID in `owner`, the item `kind`, its native definition in `body`, and the exact
`base` key for an existing item. Omit `base` for a new item. A successful save
returns the new `key` and project `revision` and records one undoable edit.
Placed instances keep their pinned revisions until adoption.

When opening a project, PCBcraft waits up to 500 ms for optional linked STEP
files. If a share is slow or unavailable, the electrical project opens with
the verified models that arrived in time. Reopen it to retry missing links.
