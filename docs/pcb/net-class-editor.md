# Net classes in the editors

**Analyze → Rules** opens the same class and assignment form in schematic and PCB
views. Classes belong to the project, so schematic-only authoring does not need
a physical board, footprint, stackup or material catalog. The form uses the
[existing catalog](../formats/net-classes.md), [assignments](../formats/net-class-assignments.md) and
[dimensional resolver](../formats/net-class-consumers.md). Its only saved vocabulary
beyond them is the optional [class thermal settings](../formats/net-classes.md#class-thermal-settings).

On **Class definitions**, choose an existing definition or **New class**, enter its
name, and check the dimensions the class should contribute. Hard limits and routing
preferences have separate sections. An unchecked dimension reads **Not specified**
and contributes no class rule.
Enabling it starts the field from the board or built-in baseline; only saving the
class authors that value. Inputs accept the shared length syntax, including explicit `mm`,
`mil` and `in` suffixes. Untouched fields retain their exact nanometres even when
the selected display unit rounds the text. **Save class** creates or updates one
stable class identity in one undoable transaction.

**Delete class…** removes the chosen class. An unused class is deleted at once. For a class
that nets use, choose another class under **Move them to…** and then **Move and delete**, or
**Keep class**. Nets that used the class in retained history count too. Either way it is one
Undo step. The class stays, with the reason shown, while a class-to-class clearance or a
[design rule](design-rules.md) names it. Two classes may share a name; a note under
**Class name** points that out.

Routing, zone refill, clearance queries and DRC honor
[class-to-class copper spacing](../formats/net-classes.md#class-to-class-clearance)
set with `clearance_to`. A 6 mm minimum between A and B works in both directions
without raising A-to-A or B-to-B spacing. Stricter applicable limits still win.
After changing or undoing a rule, refill the zones to update their copper.

**Zone connections** sets how pads of the class's nets join zones of their net:
**Pad connection** (Thermal, Solid or None), **Thermal relief gap** and **Thermal
spoke width**. As with dimensions, check a row to give the class an opinion; an
unchecked row reads **Not specified** and leaves each zone's own setting in force.
Pad and footprint overrides still win over the class. Saving invalidates the
current pour; zones and their outlines are not changed.

Select a schematic wire or net label, or PCB tracks/vias, and use **Net rules…**
in Properties to open **Effective net rules**. Alternatively, search the chooser for a
current supported net. [Shared readable names](../schematic/net-labels.md#generated-names-and-copper-labels) help browsing; typed component, occurrence
and net identities determine the target. Select the complete set of classes and
choose **Assign classes**. Schematic Properties also lists the assigned classes of the
selected wire's or label's net below **Net rules…**. Clearing all boxes removes the assignment. A previously
derived net is promoted only when a nonempty assignment is saved.

In the standalone Rules window, **Net color…** edits the board's personal
color for a selected net with an active persistent ID. The color picker
returns to **Effective net rules** and retains any pending class choices.

**New class** puts the cursor in **Class name**. In the standalone window **Cancel** drops
the page's unsaved changes and keeps Rules open; once nothing is unsaved the same button
says **Close** and closes it. The title bar's X and Escape always close the window. Drag its
left, right or bottom edge, or a bottom corner, to resize it; it reopens at that size for
the rest of the session.

The page shows **Effective value** and **Active source**, with conflicts above the
dimension rows. Changed checkboxes show an **Unsaved assignment preview** with
preview column headings until **Assign classes** succeeds.
An unresolved preference displays **Unresolved**, rather than picking one class.
**Contributions and identities** distinguishes **Active**, **Overridden**,
**Less restrictive** and **Conflicting** sources, retaining original values, class
UUIDs and definition revisions. Equal hard limits are labelled **Matches built-in minimum/maximum**,
**Matches board minimum/maximum** or **Shared class minimum/maximum**, with the
individual source names in the tooltip and Details. They define one bound,
rather than adding their values. An explicit
class preference replaces the baseline even when their values match.
When an assigned class has thermal settings, a **Zone connections** table shows
the agreed value and the classes it comes from, **Zone setting** where no class
has an opinion, and **Classes disagree** under a conflict notice where assigned
classes differ, in which case each zone's own setting applies.
**Saved assignment origins** shows the net identities retained through topology
reconciliation. These are the same
sources available through `nets.inspect_classes`, `net_classes.resolve` and the
PCB contact query `pcb.route_rules`.

**Working voltage** declares one [working-voltage requirement](../formats/electrical-intent.md)
on a saved net or class. Choose the owner under **Declared on**; a selected net
with a saved identity is chosen already. Check **Declare working voltage**, then
enter the value in volts, a **DC** or **Peak AC** basis and an **Earth** or net
reference, and choose **Save working voltage**. Clearing the check removes only the voltage. On the same page, enter maximum **Continuous current** (A) and **Allowed rise** (K) as positive decimals, or leave either blank to clear it. **Save working voltage** saves all three together, even with no voltage declared. **Status** reports where the value was entered and that nothing has
verified it. When the net or its reference was removed, split or merged, or when
resolving a split retired its provisional identity, a **Needs review** notice
names the reason. The original value and reference stay selected until you change
them. After a split that kept the owner's identity, choose **Save working voltage** to
record the split review even if a retained voltage reference still needs review;
any remaining reference warning stays active until addressed. An ambiguous or retired net that still carries a declaration
is listed under **Declared on** as **Former net**; its declaration can be reviewed
and cleared, but not changed. If resolving a split restored the original net,
declare the voltage on that net or select it as a reference if it still applies.
Only named nets are offered as references. Each save is
one Undo step and uses
`electrical_intent.set`, and the page reads the same report as
`electrical_intent.inspect`.

Bare pins, free unnamed wire/copper groups and selections spanning distinct nets
cannot provide one assignment target. Conflicting physical copper and accepted
memberships spanning a pending logical split also refuse selection-based
assignment. A current net can still be chosen explicitly. Repeated-instance and
board-transfer qualification belongs to #307; advanced electrical and relationship
intent belongs to #305–#306, and required/prohibited pour policy to #304.

The Geometry column marks the measured span beside each dimension: copper-to-copper
and copper-to-edge gaps, track width, radial annular ring, via outside diameter and
drill diameter. These are illustrative drawings, independent of the entered value;
the hover and accessible image description identify the measured boundaries.

**Board Setup → Design rules** embeds **Board defaults** and **Net classes** as
pages in the same window, sharing these editor components and commands. Switching
pages retains pending fields, including invalid input. **Apply board defaults**,
**Save class** and **Assign classes** save their own page and keep Setup open;
other pending layer, stackup or rule drafts remain intact. **Discard class changes**,
**Revert assignment changes** and **Revert changes** reset only their own editor. **Apply board setup**
saves the physical setup and retains the window if another rule page still has
unsaved fields. Cancel/close discards remaining drafts; it does not undo edits
already explicitly saved. Opening rule pages does not apply a suggested initial
stackup. **Analyze → Rules** remains available from either workspace, including
schematic-only designs. These dialogs stay in their originating editor window.

**Board defaults…** in Rules opens the board-scoped form when a board exists, using the same
row layout and illustrations. Built-in values are read-only until **Use built-in
defaults** is cleared; labels and diagrams remain legible in either state.
Class definitions and assignment drafts remain disposable until saved; Cancel or
closing Rules changes nothing. Changed drafts prevent navigation that would
discard their edits. A project revision or originating view-target change disables
saving, and closing that view expires the form. Successful class/assignment edits
refresh the form from the same source view. Live MCP mutations are refused while
a project modal owns input; after dismissal, GUI and MCP share revision checks,
Undo/Redo and native save/reopen.

## Differential pairs

Open **Analyze → Rules → Differential pairs…** in the schematic or PCB editor.
For a new pair, enter a name and choose the positive and negative nets explicitly.
The net pickers list active nets that are not already in another pair; an existing
pair's own endpoints stay selectable even when retired. If a derived net has no
persistent ID yet, promote it before pairing. To edit or remove an existing pair,
select it from the pair picker. Wait for the chooser list to finish preparing,
then use **Filter choices** to search by name or UUID. A retained member without
a current name is shown by UUID. On a snapshot without cached net names, an
active choice shows its assigned net number when available and always shows its
UUID. A pair that needs review shows its reason. Renaming keeps it. Saving
with a changed member clears it when both members are then live, and so does
**Mark reviewed** (enabled only when both members are live). **New pair**
explains when fewer than two active unpaired nets are available.

**Save pair** and **Remove pair** each apply one edit and close the form. Removal
leaves both nets intact. Cancel discards the draft, and Undo restores the exact
previous relationship. The [MCP commands](../automation/board-commands.md#differential-pairs) use the same
validation and history. This records intent only: no pair classes, suffix
inference, split/merge repair or differential routing are applied. MCP can route
a saved pair's tracks with [`pcb.route_pair`](route-planning.md#differential-pairs).

Choose **Review pair suggestions… → Build review list** to inspect current
names without creating pairs or persistent net IDs. The defaults match `_P`/`_N`,
`+`/`-` and `_DP`/`_DN` exactly, including case. **Use custom suffixes** replaces
those defaults with one literal positive/negative suffix pair (1–32 Unicode
code points, trimmed, control-free, non-overlapping). Local labels and ports
match within the same sheet occurrence; global names can match across sheets,
and identical spellings on the same hierarchical nets count as one match. Each
result shows the exact labels to select in the pair form, even when a different
spelling matched the suffix. The list shows proposed polarity and explains
skipped nets, such as a missing partner, ambiguous name, or an existing pair.
The review builds incrementally in the background, stays cancellable via **Back
to pairs**, and is discarded when the project revision changes. To keep a
suggestion, return to the pair form and create it explicitly; there is no bulk
Apply action.

## Matching groups

Open **Analyze → Matching Groups** in the PCB editor, or **Analyze → Rules →
Matching groups…** in either editor when the project has a board. The window
edits the board's [length-matching groups](../formats/matching-groups.md), for
example a MIPI CSI interface whose clock pair and data-lane pairs must match
within a tolerance.

The left column lists the groups with their report status: **Pass**, **Fail** or
**Incomplete**, with the selected group's **Report** below the list. Select a
group to edit it, or use **New group**. **Remove group** removes the group, not
its nets or pairs.

The group's setup fills the right column, in the order a group is built, so two
nets can be picked and applied without scrolling, and the setup and the report
are both in view when the window opens at 1280 × 800. Each column scrolls on
its own, and the window opens scrolled to the top. A narrow window stacks the
list, the setup and the report in one scrolling column. Enter the group's name, then
add members with **Add net** or **Add pair**; **Filter choices** narrows both
lists by name or UUID. Both lists leave out the draft's members before they are
limited to 50 entries. The net list shows active nets that belong to no
differential pair, so a pair's nets are matched through the pair. The selected
members are listed below the choosers; select one and use **Remove member** to
drop it. Members are named by their net or pair name, including nets added
since the last Apply. Signal-path members are listed and can be removed, but are added
through the [`matching_groups` commands](../formats/matching-groups.md#commands).

Below the members, **Tolerance** uses the display length unit; a value can also
name its unit, such as `0.5 mm` or `20 mil`. An unchanged value keeps its stored
nanometres. **Compare to** defaults to **Longest member** (`absolute`). Choose
**Reference member** (`relative_to_reference`) to show **Reference** and pick
that member; going back to **Longest member** clears the reference and hides
the chooser again. A group saved with a reference under the longest-member
basis shows **Reference** so it can be cleared. **Limit pair skew** and **Max
skew** appear only while the group lists a pair; a limit stored on a group
without pairs is kept.

The **Report** table under the group list shows each member's kind, routed length,
deviation from the target, a status of **Pass**, **Fail**, **Not measured**,
**Not judged** or, for members added since the last Apply, **Not applied**,
and, while the group lists a pair, each pair's own skew. The values and the
**(reference)** mark are those of the saved group, so a changed tolerance,
limit or reference shows only after Apply; a note above the table says so while
the draft differs. Hover over a row, or select it, to read what failed and the
measurement reasons. All values come from
[`pcb.matching_group_report`](../formats/matching-groups.md#evaluating-groups).
Columns widen to fit their values; a narrow window scrolls the table sideways
rather than shortening them.

When a selected member is **Not measured** and the place is known, **Show on board**
closes the window, selects the copper and pads involved, brings them into view and
marks the spot: both open ends of a gap with a line between them, or the points where
extra copper meets the path. Escape, another selection or a board change removes the
mark. The button waits until a changed draft is applied or discarded, because closing
the window would drop it. It is also unavailable when the window was opened from a
schematic view.

**Apply** and **Remove group** each run one revision-checked
`matching_groups.create`, `matching_groups.update` or `matching_groups.remove`
command as one Undo step, prepared on the same background worker live MCP uses.
The window then reloads with a fresh report and keeps the group selected. An
engine refusal, such as a reference basis without a reference, is shown in the
window and keeps the draft. **Discard changes** restores the stored group, and
group selection waits until the draft is applied or discarded. When the board
changes elsewhere, an unchanged window reloads; a changed draft can no longer
apply, and **Discard changes** stays available to drop it and reload. If the
board changes while **Apply** is being prepared, the preparation is cancelled and
**Discard changes** becomes available once the cancelled job has finished.
**Matching Groups** on the Analyze ribbon is disabled while a file job is
running.
