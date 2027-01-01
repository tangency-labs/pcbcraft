//! Revision-bound window for a board's length-matching groups: the group list with the
//! selected group's routed-length report below it, beside that group's setup (members, then
//! tolerance). Each column scrolls on its own. Every edit is one
//! `matching_groups.create`, `matching_groups.update` or `matching_groups.remove` command,
//! prepared on the shared job queue as live MCP prepares it; every length shown comes from
//! `pcb.matching_group_report`. The window never measures copper.

use crate::{
    Dialog, PcbApp,
    board_drc::jobs,
    editor_view::ViewInput,
    pair_editor::{choices, chooser},
};
use pcbcraft_chrome::{automation, catalog, controls, properties, rule_form as form, shell, units};
use pcbcraft_engine::{
    Project,
    board::{
        matching_groups::{self, MatchingGroup, MatchingGroupEditJob, Member, Tolerance, report::REPORT},
        view::BoardTarget,
    },
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc, time::Duration};
use uuid::Uuid;

/// Length text that keeps its stored integer while the displayed text is unchanged, so a unit
/// that rounds the value cannot alter it on Apply.
#[derive(Clone, Debug, PartialEq, Eq)]
struct LengthText {
    original: Option<i64>,
    initial: String,
    text: String,
}

impl LengthText {
    /// Show a stored length in the display unit, or an empty field.
    fn new(nm: Option<i64>, unit: units::Unit) -> Self {
        let initial = nm.map(|nm| units::edit_label(nm, unit)).unwrap_or_default();
        Self { original: nm, initial: initial.clone(), text: initial }
    }

    /// The length in nanometres: the stored integer while the text is unchanged, otherwise the
    /// parsed text, which may name its own unit. Empty text is `None`; text that does not parse
    /// is an error the window shows beside the disabled Apply.
    fn value(&self, unit: units::Unit) -> Result<Option<i64>, String> {
        if self.text == self.initial {
            return Ok(self.original);
        }
        if self.text.trim().is_empty() {
            return Ok(None);
        }
        units::parse_length(&self.text, unit).map(Some).map_err(|error| error.to_string())
    }
}

/// The editable form of one group. Members keep the order they were listed or added in; the
/// command stores them in canonical order.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Draft {
    name: String,
    members: Vec<Member>,
    reference: Option<Member>,
    relative: bool,
    tolerance: LengthText,
    skew_enabled: bool,
    skew: LengthText,
}

impl Draft {
    /// Load a stored group unchanged, or an empty draft for a new group.
    fn new(group: Option<&MatchingGroup>, unit: units::Unit) -> Self {
        Self {
            name: group.map_or_else(String::new, |group| group.name.clone()),
            members: group.map_or_else(Vec::new, |group| group.members.clone()),
            reference: group.and_then(|group| group.reference),
            relative: group.is_some_and(|group| matches!(group.tolerance, Tolerance::RelativeToReference { .. })),
            tolerance: LengthText::new(
                group.map(|group| match group.tolerance {
                    Tolerance::Absolute { length_nm } | Tolerance::RelativeToReference { length_nm } => length_nm,
                }),
                unit,
            ),
            skew_enabled: group.is_some_and(|group| group.max_pair_skew_nm.is_some()),
            skew: LengthText::new(group.and_then(|group| group.max_pair_skew_nm), unit),
        }
    }

    /// Whether the draft lists a differential pair; only then does the window show the pair skew
    /// limit and the report's pair skew column.
    fn has_pair(&self) -> bool {
        self.members.iter().any(|member| matches!(member, Member::Pair { .. }))
    }

    /// Whether the Reference chooser is shown: while comparing to a reference member, or while
    /// the draft names a reference under the longest-member basis, so it can be cleared.
    fn shows_reference(&self) -> bool {
        self.relative || self.reference.is_some()
    }

    /// Set the tolerance basis. Going back from a reference basis to Longest member clears the
    /// reference, which that basis does not use, and so hides the Reference chooser again.
    fn set_relative(&mut self, relative: bool) {
        if self.relative && !relative {
            self.reference = None;
        }
        self.relative = relative;
    }

    /// The complete group this draft would apply under `id`, with members in canonical order.
    /// Only the length fields are checked here; names, member counts, references and limits are
    /// left to the engine, whose refusal the window shows.
    fn candidate(&self, id: Uuid, unit: units::Unit) -> Result<MatchingGroup, String> {
        let length_nm = self.tolerance.value(unit).map_err(|error| format!("Tolerance: {error}"))?.ok_or("Enter a tolerance.")?;
        let max_pair_skew_nm = if self.skew_enabled {
            Some(self.skew.value(unit).map_err(|error| format!("Max pair skew: {error}"))?.ok_or("Enter a pair skew limit.")?)
        } else {
            None
        };
        let mut members = self.members.clone();
        members.sort();
        let tolerance = if self.relative { Tolerance::RelativeToReference { length_nm } } else { Tolerance::Absolute { length_nm } };
        Ok(MatchingGroup { id, name: self.name.clone(), members, reference: self.reference, tolerance, max_pair_skew_nm })
    }
}

/// Immutable snapshot data, the report captured with it, and the disposable draft.
#[derive(Debug)]
pub(super) struct Edit {
    source: ViewInput,
    project: Arc<Project>,
    board: BoardTarget,
    unit: units::Unit,
    groups: Vec<MatchingGroup>,
    /// The evaluated groups of `pcb.matching_group_report` for `project`, or why it failed.
    report: Result<Vec<Value>, String>,
    index: Option<Arc<choices::Index>>,
    pages: Option<choices::Pages>,
    query_key: Option<String>,
    /// The draft members the last submitted filter left out of the pages.
    query_excluded: BTreeSet<Uuid>,
    choice_generation: u64,
    choices: jobs::Queue<choices::Job>,
    choice_failed: bool,
    /// A capture or filter was refused for worker capacity and runs again on a later frame.
    retry_choices: bool,
    /// Why the choices could not be prepared, kept apart from an Apply refusal in `error`.
    choice_error: Option<String>,
    search: String,
    selected: Option<Uuid>,
    draft: Draft,
    member: Option<Member>,
    error: Option<String>,
    preparation: jobs::Queue<MatchingGroupEditJob>,
    /// The command of the queued edit, which decides the selection after it commits.
    submitted: Option<&'static str>,
    /// Scroll both columns to the top on the next frame: set when the window opens, so a
    /// reopened window does not keep the scroll position it was closed at. A reload after an
    /// edit keeps the position.
    scroll_to_top: bool,
}

impl Edit {
    /// Keep the window on the view that opened it, including detached editor windows.
    pub(super) fn source(&self) -> ViewInput {
        self.source
    }

    /// Start the chooser capture on the shared queue and select `selected` when it still
    /// exists, else the first group, else a new draft.
    fn new(
        source: ViewInput,
        project: Arc<Project>,
        board: BoardTarget,
        unit: units::Unit,
        groups: Vec<MatchingGroup>,
        report: Result<Vec<Value>, String>,
        selected: Option<Uuid>,
    ) -> Self {
        let mut choices = jobs::Queue::default();
        choices.submit(jobs::Request { id: 0, job: choices::Job::capture(project.clone()) });
        let selected = selected.filter(|id| groups.iter().any(|group| group.id == *id)).or_else(|| groups.first().map(|group| group.id));
        let draft = Draft::new(selected.and_then(|id| groups.iter().find(|group| group.id == id)), unit);
        Self {
            source,
            project,
            board,
            unit,
            groups,
            report,
            index: None,
            pages: None,
            query_key: None,
            query_excluded: BTreeSet::new(),
            choice_generation: 0,
            choices,
            choice_failed: false,
            retry_choices: false,
            choice_error: None,
            search: String::new(),
            selected,
            draft,
            member: None,
            error: None,
            preparation: jobs::Queue::default(),
            submitted: None,
            scroll_to_top: false,
        }
    }

    /// The stored record of the selected group, independently of the draft.
    fn current(&self) -> Option<&MatchingGroup> {
        let id = self.selected?;
        self.groups.iter().find(|group| group.id == id)
    }

    /// Load a stored group unchanged, or clear the form for a new group.
    fn select(&mut self, selected: Option<Uuid>) {
        self.selected = selected;
        self.draft = Draft::new(self.current(), self.unit);
        self.member = None;
        self.error = None;
    }

    /// Whether the draft differs from the selected record, or a new draft has any input.
    fn changed(&self) -> bool {
        self.draft != Draft::new(self.current(), self.unit)
    }

    /// The nets and pairs already in the draft, which the choosers leave out.
    fn excluded(&self) -> BTreeSet<Uuid> {
        self.draft
            .members
            .iter()
            .filter_map(|member| match *member {
                Member::Net { net } => Some(net),
                Member::Pair { pair } => Some(pair),
                Member::Path { .. } => None,
            })
            .collect()
    }

    /// Whether the last submitted filter matches the search text and the draft's members.
    fn pages_current(&self) -> bool {
        self.query_key.as_ref() == Some(&self.search) && self.query_excluded == self.excluded()
    }

    /// Poll one choice slice and start a new filter when the query text or the draft's members
    /// change. The filter leaves the draft's members out before it limits the pages; a changed
    /// search clears the pages, a changed member list keeps them until the new ones arrive. A
    /// capture or filter refused for worker capacity runs again on a later frame; any other
    /// failure stops the choosers until the query or the members change. A result clears the
    /// chooser error, never the Apply error. A stale form cancels its pending job.
    fn poll_choices(&mut self, current: bool) {
        if !current {
            if self.choices.busy() {
                self.choices.cancel();
                let _ = self.choices.poll();
            }
            return;
        }
        if self.retry_choices && !self.choices.busy() {
            self.retry_choices = false;
            if self.index.is_none() {
                self.choice_generation += 1;
                self.choices.submit(jobs::Request { id: self.choice_generation, job: choices::Job::capture(self.project.clone()) });
            } else {
                self.query_key = None;
            }
        }
        let excluded = self.excluded();
        if let Some(index) = &self.index
            && (self.query_key.as_ref() != Some(&self.search) || self.query_excluded != excluded)
        {
            if self.query_key.as_ref() != Some(&self.search) {
                self.pages = None;
            }
            self.query_key = Some(self.search.clone());
            self.choice_generation += 1;
            let job = choices::Job::filter(index.clone(), &self.search, None, [None, None]).excluding(excluded.clone());
            self.choices.submit(jobs::Request { id: self.choice_generation, job });
            self.query_excluded = excluded;
            self.choice_failed = false;
        }
        if let Some(done) = self.choices.poll()
            && done.id == self.choice_generation
        {
            let retryable = done.retryable();
            match done.report {
                Ok(Some(choices::Output::Index(index))) => {
                    self.index = Some(index);
                    self.choice_error = None;
                }
                Ok(Some(choices::Output::Pages(pages))) => {
                    self.pages = Some(pages);
                    self.choice_error = None;
                }
                Ok(None) => {}
                Err(_) if retryable => self.retry_choices = true,
                Err(error) => {
                    self.choice_failed = true;
                    self.choice_error = Some(error);
                }
            }
        }
    }

    /// The evaluated report of one stored group.
    fn group_report(&self, id: Uuid) -> Option<&Value> {
        self.report.as_ref().ok()?.iter().find(|group| group["group"] == json!(id))
    }

    /// The report row of one member of the selected stored group. A member only in the draft
    /// has none until Apply.
    fn member_report(&self, member: &Member) -> Option<&Value> {
        let group = self.current().filter(|group| group.members.contains(member))?;
        let report = self.group_report(group.id)?;
        report["members"].as_array()?.iter().find(|row| row["member"] == json!(member))
    }

    /// A readable member name, never an ID where a name exists: a net's name from the report of
    /// the saved group, else from the net registry the choosers indexed, so a net added to the
    /// draft is named before Apply; a pair's stored name; or a path's pads. Only a net that is not
    /// yet indexed or no longer in the registry, or a removed pair, is named by UUID.
    fn member_name(&self, member: &Member) -> String {
        let named = self.member_report(member).and_then(|row| row["net_name"].as_str()).map(str::to_owned);
        match *member {
            Member::Net { net } => {
                named.or_else(|| self.index.as_ref().and_then(|index| index.name(net)).map(str::to_owned)).unwrap_or_else(|| format!("Net {net}"))
            }
            Member::Pair { pair } => {
                let pairs = self.project.differential_pairs();
                pairs
                    .binary_search_by_key(&pair, |stored| stored.id)
                    .ok()
                    .map_or_else(|| format!("Removed pair {pair}"), |index| pairs[index].name.clone())
            }
            Member::Path { .. } => {
                let path = json!(member);
                let pad = |end: &str| format!("{}:{}", path[end]["footprint"].as_str().unwrap_or("?"), path[end]["pad"].as_str().unwrap_or("?"));
                format!("{} → {}", pad("from"), pad("to"))
            }
        }
    }
}

/// A stable key for a member, used for choice keys and live targets: `net:<uuid>`,
/// `pair:<uuid>` or `path:<footprint>:<pad>:<footprint>:<pad>`.
fn member_key(member: &Member) -> String {
    match *member {
        Member::Net { net } => format!("net:{net}"),
        Member::Pair { pair } => format!("pair:{pair}"),
        Member::Path { .. } => {
            let path = json!(member);
            let end = |end: &str| format!("{}:{}", path[end]["footprint"].as_str().unwrap_or(""), path[end]["pad"].as_str().unwrap_or(""));
            format!("path:{}:{}", end("from"), end("to"))
        }
    }
}

/// The kind column's text.
fn kind_label(member: &Member) -> &'static str {
    match member {
        Member::Net { .. } => "Net",
        Member::Path { .. } => "Path",
        Member::Pair { .. } => "Pair",
    }
}

/// A group's report status for the list: Pass, Fail or Incomplete, or a dash without a report.
fn status_label(report: Option<&Value>) -> String {
    match report.and_then(|report| report["status"].as_str()) {
        Some("pass") => "Pass".into(),
        Some("fail") => "Fail".into(),
        Some("incomplete") => "Incomplete".into(),
        Some(other) => other.replace('_', " "),
        None => "—".into(),
    }
}

/// One member's short status for the table, and the details shown on hover and below the
/// table for the selected row: what failed or the measurement status, then the report's
/// reasons. A failed check reads Fail; an unmeasured member, Not measured; a measured member
/// that cannot be judged yet, Not judged. A member without a row is Not applied: it is
/// measured once the group is applied.
fn member_status(row: Option<&Value>) -> (String, Vec<String>) {
    let Some(row) = row else { return ("Not applied".into(), vec!["Apply to measure this member.".into()]) };
    let failures: Vec<String> =
        row["failures"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|failure| failure.replace('_', " ")).collect();
    let (status, detail) = if !failures.is_empty() {
        ("Fail", Some(format!("Fails: {}", failures.join(", "))))
    } else if row["status"] != "measured" {
        ("Not measured", Some(format!("Measurement: {}", row["status"].as_str().unwrap_or("unavailable").replace('_', " "))))
    } else if row["within_tolerance"] == true && (row["pair_skew"].is_null() || row["pair_skew"]["within_limit"] == true) {
        ("Pass", None)
    } else {
        ("Not judged", None)
    };
    let reasons = row["reasons"].as_array().into_iter().flatten().filter_map(|reason| reason.as_str().map(str::to_owned));
    (status.into(), detail.into_iter().chain(reasons).collect())
}

/// The table cells of one member: kind, name (marked when the report measured it as the
/// saved group's reference), routed length, deviation from the target, the pair's own skew and
/// the status. Every value but the name comes from the report of the saved group, so an edited
/// reference is not marked until it is applied. Lengths are labelled in `unit`; a missing value
/// is a dash.
fn member_cells(name: String, member: &Member, row: Option<&Value>, unit: units::Unit) -> Vec<String> {
    let length = |value: &Value| value.as_i64().map_or_else(|| "—".to_owned(), |nm| units::label(nm, unit));
    let row_value = |field: &str| row.map_or(&Value::Null, |row| &row[field]);
    let skew = if matches!(member, Member::Pair { .. }) { length(&row_value("pair")["skew_nm"]) } else { String::new() };
    let name = if row_value("reference") == &Value::Bool(true) { format!("{name} (reference)") } else { name };
    vec![kind_label(member).into(), name, length(row_value("length_nm")), length(row_value("deviation_nm")), skew, member_status(row).0]
}

/// Read the board's stored groups through the same inspection `matching_groups.inspect`
/// reports, without its `historical_members` annotation.
fn stored_groups(project: &Project, board: BoardTarget) -> Result<Vec<MatchingGroup>, String> {
    let view = project.board_view(board).ok_or("The board is unavailable.")?;
    view.inspect_matching_groups()
        .into_iter()
        .map(|mut value| {
            if let Some(object) = value.as_object_mut() {
                object.remove("historical_members");
            }
            serde_json::from_value(value).map_err(|error| error.to_string())
        })
        .collect()
}

/// What the form asked for this frame; the host applies it after drawing.
#[derive(Default)]
struct Actions {
    pick: Option<Option<Uuid>>,
    remove: bool,
    discard: bool,
    /// Close the window and mark the selected member's fault on the board.
    show_fault: bool,
}

/// One part of the window, in reading order: [`columns`] places each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Groups,
    Setup,
    Report,
}

/// Fill the space below the window's messages with the parts. When there is room, the group
/// list with the selected group's report below it sits beside the group's setup, each column
/// in its own [`form::scroll_column`], so the setup and the report are both in view when the
/// window opens and either column scrolls without moving the other. Narrow windows stack the
/// list, the setup and the report in one scroll column, as [`properties::split`] stacks its
/// sections. `to_top` scrolls every column back to the top.
fn columns(ui: &mut egui::Ui, to_top: bool, mut part: impl FnMut(&mut egui::Ui, Part)) {
    if ui.available_width() < 600. {
        form::scroll_column(ui, "matching_group_form", to_top, |ui| {
            part(ui, Part::Groups);
            ui.separator();
            part(ui, Part::Setup);
            part(ui, Part::Report);
        });
        return;
    }
    let spacing = ui.spacing().item_spacing.x * 2.;
    let width = ((ui.available_width() - spacing) / 2.).floor();
    let height = ui.available_height();
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = spacing;
        for (salt, parts) in [("matching_group_list_column", &[Part::Groups, Part::Report][..]), ("matching_group_setup_column", &[Part::Setup][..])]
        {
            ui.allocate_ui_with_layout(egui::vec2(width, height), egui::Layout::top_down_justified(egui::Align::LEFT), |ui| {
                ui.set_width(width);
                ui.set_height(height);
                form::scroll_column(ui, salt, to_top, |ui| {
                    for &which in parts {
                        part(ui, which);
                    }
                });
            });
        }
    });
}

/// Draw the group list: name and report status, then New group and Remove group. Rows and
/// actions are disabled over an unsaved draft so it is never discarded by navigation.
fn group_list(ui: &mut egui::Ui, edit: &Edit, enabled: bool, dirty: bool, scope: &str, actions: &mut Actions) {
    form::section(ui, "Groups", |ui| {
        let rows: Vec<form::TableRow> = edit
            .groups
            .iter()
            .map(|group| form::TableRow {
                name: crate::pair_editor::choice_label(&group.name, group.id),
                target: group.id.to_string(),
                cells: vec![group.name.clone(), status_label(edit.group_report(group.id))],
                selected: edit.selected == Some(group.id),
                hover: None,
            })
            .collect();
        ui.add_enabled_ui(enabled && !dirty, |ui| {
            if let Some(index) =
                form::table(ui, "matching_group_list", &[("Group", 2.), ("Status", 1.)], "No matching groups", &rows, &format!("{scope}:group"))
            {
                actions.pick = Some(edit.groups.get(index).map(|group| group.id));
            }
            ui.horizontal(|ui| {
                if controls::named_button(ui, edit.selected.is_some(), "New group", format!("{scope}:new")).clicked() {
                    actions.pick = Some(None);
                }
                let remove = controls::named_button(ui, edit.selected.is_some(), "Remove group", format!("{scope}:remove"))
                    .on_hover_text("Remove the group, not its nets or pairs. Undo restores it.");
                actions.remove = remove.clicked();
            });
        });
        if let Err(error) = &edit.report {
            ui.label(shell::error(format!("Report unavailable: {error}")));
        }
    });
}

/// Draw the selected group's setup in the order a group is built: name, the filter and the
/// choosers that add nets and pairs, the selected members, then the tolerance and Discard
/// changes, sharing one label column. The tolerance basis defaults to Longest member; the
/// Reference chooser appears only once a reference basis is chosen or the draft names a
/// reference, and the pair skew limit only while the draft lists a pair. Discard stays enabled
/// over a stale snapshot, so a changed draft can be dropped and the window reloaded; only a
/// queued edit disables it.
fn group_form(ui: &mut egui::Ui, edit: &mut Edit, enabled: bool, preparing: bool, scope: &str, actions: &mut Actions) {
    let title = if edit.selected.is_some() { "Group" } else { "New group" };
    form::section(ui, title, |ui| {
        ui.add_enabled_ui(enabled, |ui| {
            form::fields(ui, |ui| {
                properties::label_column(ui, ui.available_width() * 0.4, |ui| {
                    name_field(ui, &mut edit.draft.name, scope);
                    add_members(ui, edit, scope);
                    selected_members(ui, edit, scope);
                    tolerance_fields(ui, edit, scope);
                });
            });
        });
        // In a row, so the button keeps its own width in the justified column.
        ui.horizontal(|ui| {
            let discard = controls::named_button(ui, edit.changed() && !preparing, "Discard changes", format!("{scope}:discard"));
            actions.discard = discard.clicked();
        });
    });
}

/// The group name in the interface font, framed like the length fields below it, published as
/// `field:Group name` and `{scope}:name`.
fn name_field(ui: &mut egui::Ui, name: &mut String, scope: &str) {
    let field = properties::labelled_field(ui, "Group name", |ui| form::text_field(ui, name, true, "Group name"));
    automation::publish(ui, &field, "field:Group name");
    automation::publish(ui, &field, format!("{scope}:name"));
}

/// The draft's members by kind and name, published as `member:<key>` rows, with Remove member
/// for the selected row. Removing the reference member also clears the reference.
fn selected_members(ui: &mut egui::Ui, edit: &mut Edit, scope: &str) {
    let rows: Vec<form::TableRow> = edit
        .draft
        .members
        .iter()
        .map(|member| {
            let name = edit.member_name(member);
            form::TableRow {
                name: format!("{} {name}", kind_label(member)),
                target: member_key(member),
                cells: vec![kind_label(member).into(), name],
                selected: edit.member == Some(*member),
                hover: None,
            }
        })
        .collect();
    if let Some(index) =
        form::table(ui, "matching_group_selected", &[("Kind", 0.6), ("Member", 2.)], "No members yet", &rows, &format!("{scope}:member"))
    {
        edit.member = edit.draft.members.get(index).copied();
    }
    // In a row, so the button keeps its own width in the justified column.
    let remove = ui.horizontal(|ui| controls::named_button(ui, edit.member.is_some(), "Remove member", format!("{scope}:remove_member"))).inner;
    if remove.clicked()
        && let Some(member) = edit.member.take()
    {
        edit.draft.members.retain(|kept| *kept != member);
        if edit.draft.reference == Some(member) {
            edit.draft.reference = None;
        }
    }
}

/// Draw the selected group's report below the group list: each member's routed length,
/// deviation, status and, while the draft lists a pair, the pair's own skew, published as
/// `report:<key>` rows. Selecting a row selects that member and shows its details below the
/// table. Over a changed draft of a saved group, a note says the values are the saved group's.
/// Returns true when the designer asks to see on the board why the selected member is not measured,
/// which needs the window to have been opened from a board view (`on_board`).
fn report_section(ui: &mut egui::Ui, edit: &mut Edit, enabled: bool, on_board: bool, scope: &str) -> bool {
    let mut shown = false;
    form::section(ui, "Report", |ui| {
        if edit.changed() && edit.current().is_some() {
            ui.add(egui::Label::new(shell::dim("Length, deviation, pair skew and status are for the saved group, not these changes.")).wrap());
        }
        let pairs = edit.draft.has_pair();
        ui.add_enabled_ui(enabled, |ui| {
            let rows: Vec<form::TableRow> = edit
                .draft
                .members
                .iter()
                .map(|member| {
                    let row = edit.member_report(member);
                    let (_, details) = member_status(row);
                    let mut cells = member_cells(edit.member_name(member), member, row, edit.unit);
                    if !pairs {
                        cells.remove(4);
                    }
                    form::TableRow {
                        name: format!("{} {}", kind_label(member), edit.member_name(member)),
                        target: member_key(member),
                        cells,
                        selected: edit.member == Some(*member),
                        hover: (!details.is_empty()).then(|| details.join("\n")),
                    }
                })
                .collect();
            let mut columns = vec![("Kind", 0.6), ("Member", 2.), ("Length", 1.), ("Deviation", 1.), ("Pair skew", 1.), ("Status", 1.)];
            if !pairs {
                columns.remove(4);
            }
            if let Some(index) = form::table(ui, "matching_group_members", &columns, "No members", &rows, &format!("{scope}:report")) {
                edit.member = edit.draft.members.get(index).copied();
            }
            if let Some(member) = edit.member {
                let (_, details) = member_status(edit.member_report(&member));
                for detail in details {
                    ui.label(shell::dim(detail));
                }
                if crate::route_fault::located(edit.member_report(&member)) {
                    // Showing it closes the window, which would drop an unsaved draft.
                    let show = ui
                        .horizontal(|ui| controls::named_button(ui, on_board && !edit.changed(), "Show on board", format!("{scope}:show_fault")))
                        .inner
                        .on_hover_text("Close this window and mark where the route cannot be measured")
                        .on_disabled_hover_text(if on_board {
                            "Apply or discard the changes first"
                        } else {
                            "Open Matching groups from the board to mark the place"
                        });
                    shown = show.clicked();
                }
            }
        });
    });
    shown
}

/// The filter and the two choosers that add a net or a saved differential pair. Nets list
/// active nets that are in no pair; a pair's nets are matched through the pair. Choices
/// already in the draft are left out.
fn add_members(ui: &mut egui::Ui, edit: &mut Edit, scope: &str) {
    let filter =
        controls::search(ui, ui.scope_id().with("matching_filter"), &mut edit.search, "Filter nets or pairs by name or ID", "Filter choices");
    automation::publish(ui, &filter, format!("{scope}:filter"));
    let pages = edit.pages.as_ref().filter(|_| edit.query_key.as_ref() == Some(&edit.search));
    if pages.is_none() && !edit.choice_failed {
        ui.label(shell::dim("Preparing choices…"));
    }
    let absent = |rows: &[choices::Entry], kind: fn(Uuid) -> Member| -> Vec<choices::Entry> {
        rows.iter().filter(|(id, _)| !edit.draft.members.contains(&kind(*id))).cloned().collect()
    };
    let nets = pages.map_or_else(Vec::new, |pages| absent(&pages.positive, |net| Member::Net { net }));
    let pairs = pages.map_or_else(Vec::new, |pages| absent(&pages.pairs, |pair| Member::Pair { pair }));
    let mut net = None;
    let mut pair = None;
    properties::field(ui, "Add net", |ui| chooser(ui, "Add net", &format!("{scope}:add_net"), "Choose net", &nets, &mut net));
    properties::field(ui, "Add pair", |ui| chooser(ui, "Add pair", &format!("{scope}:add_pair"), "Choose pair", &pairs, &mut pair));
    for member in [net.map(|net| Member::Net { net }), pair.map(|pair| Member::Pair { pair })].into_iter().flatten() {
        if !edit.draft.members.contains(&member) {
            edit.draft.members.push(member);
        }
    }
}

/// Tolerance length, its basis, the reference and the pair skew limit, in the display unit.
/// The basis defaults to Longest member; Reference appears only when
/// [`Draft::shows_reference`], and the pair skew limit only when [`Draft::has_pair`]. A hidden
/// skew limit is kept as stored. The engine owns which combinations are valid.
fn tolerance_fields(ui: &mut egui::Ui, edit: &mut Edit, scope: &str) {
    let symbol = edit.unit.symbol();
    properties::field(ui, &format!("Tolerance ({symbol})"), |ui| {
        let field = form::length_field(ui, &mut edit.draft.tolerance.text, true, "Tolerance");
        automation::publish(ui, &field, format!("{scope}:tolerance"));
    });

    let mut basis = if edit.draft.relative { "reference" } else { "longest" }.to_owned();
    let options = [("longest", "Longest member".to_owned()), ("reference", "Reference member".to_owned())];
    properties::named_choice(ui, "Compare to", "matching_basis", &mut basis, &options, &format!("{scope}:basis"));
    edit.draft.set_relative(basis == "reference");

    if edit.draft.shows_reference() {
        let keys: Vec<(String, String)> = std::iter::once(("none".to_owned(), "None".to_owned()))
            .chain(edit.draft.members.iter().map(|member| (member_key(member), edit.member_name(member))))
            .collect();
        let options: Vec<(&str, String)> = keys.iter().map(|(key, name)| (key.as_str(), name.clone())).collect();
        let mut reference = edit.draft.reference.as_ref().map_or_else(|| "none".to_owned(), member_key);
        properties::named_choice(ui, "Reference", "matching_reference", &mut reference, &options, &format!("{scope}:reference"));
        edit.draft.reference = edit.draft.members.iter().copied().find(|member| member_key(member) == reference);
    }

    if edit.draft.has_pair() {
        controls::named_checkbox(ui, &mut edit.draft.skew_enabled, "Limit pair skew", format!("{scope}:skew:enabled"));
        let enabled = edit.draft.skew_enabled;
        properties::field(ui, &format!("Max skew ({symbol})"), |ui| {
            let field = form::length_field(ui, &mut edit.draft.skew.text, enabled, "Max pair skew");
            automation::publish(ui, &field, format!("{scope}:skew"));
        });
    }
}

impl PcbApp {
    /// Whether [`PcbApp::begin_matching_groups`] would open the window: a board is open, and no
    /// dialog, file job or pending project action is in the way. The ribbon enables Matching
    /// Groups by this, so it is disabled while a file job runs and enabled again after.
    pub(super) fn matching_groups_available(&self) -> bool {
        matches!(self.dialog, Dialog::None)
            && !self.files.busy()
            && !self.project_action_pending()
            && self.session.project().and_then(|project| project.board_target()).is_some()
    }

    /// Open Matching groups from the active view, as the PCB Analyze ribbon does. A busy file
    /// job, pending project action or another dialog leaves it closed; a project without a
    /// board reports why.
    pub(super) fn begin_matching_groups(&mut self) {
        if !matches!(self.dialog, Dialog::None) || self.files.busy() || self.project_action_pending() {
            return;
        }
        let Some(source) = self.views.active.input(&self.session) else { return };
        if let Err(error) = self.begin_matching_groups_from(source) {
            self.message = Some(error);
        }
    }

    /// Open the window for the board of `source`'s project, replacing the current dialog, as
    /// Rules hands off to Differential pairs. Refused when the view changed or there is no board.
    pub(super) fn begin_matching_groups_from(&mut self, source: ViewInput) -> Result<(), String> {
        let mut edit = self.capture_matching_groups(source, None)?;
        edit.scroll_to_top = true;
        self.dialog = Dialog::MatchingGroups(Box::new(edit));
        Ok(())
    }

    /// Capture the open snapshot, its stored groups and their report for `source`, selecting
    /// `selected` when it still exists. The report is the read-only `pcb.matching_group_report`
    /// command, run once per captured revision.
    fn capture_matching_groups(&mut self, source: ViewInput, selected: Option<Uuid>) -> Result<Edit, String> {
        if !self.views.view(source.view()).is_some_and(|view| view.accepts(source, &self.session)) {
            return Err("The originating view changed.".into());
        }
        let project = self.session.snapshot().ok_or("No project open.")?;
        let board = project.board_target().ok_or("Matching groups need a board.")?;
        let groups = stored_groups(&project, board)?;
        let report =
            self.session.execute(REPORT, &json!({"board": board.board})).map_err(|error| error.to_string()).and_then(|reply| {
                reply["matching_group_report"]["groups"].as_array().cloned().ok_or_else(|| "The report has no group list.".to_owned())
            });
        Ok(Edit::new(source, project, board, self.preferences.units, groups, report, selected))
    }

    /// Draw the window and apply its actions. An unchanged form reloads when the board changed
    /// elsewhere; a changed draft over a stale snapshot cannot apply. Apply and Remove queue one
    /// command; its completion commits as one Undo step and reloads the window with a fresh
    /// report, keeping the edited group selected. Refusals keep the draft and show the engine's
    /// message.
    pub(super) fn matching_groups_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        let Some(view) = self.views.view(edit.source.view()) else { return };
        let input = view.input(&self.session);
        let on_board = view.workspace == crate::editor_view::Workspace::Board;
        let mut current =
            view.accepts(edit.source, &self.session) && self.session.project().is_some_and(|project| std::ptr::eq(project, edit.project.as_ref()));
        if !current
            && !edit.changed()
            && !edit.preparation.busy()
            && let Some(source) = input
            && let Ok(mut refreshed) = self.capture_matching_groups(source, edit.selected)
        {
            refreshed.search = std::mem::take(&mut edit.search);
            edit = Box::new(refreshed);
            current = true;
        }
        edit.poll_choices(current);
        let preparing = edit.preparation.busy();
        let dirty = edit.changed();
        let candidate = edit.draft.candidate(edit.selected.unwrap_or_else(Uuid::nil), edit.unit);
        let can_apply = current && !preparing && dirty && !edit.draft.name.trim().is_empty() && candidate.is_ok();
        let scope = format!("matching_groups:{}", edit.source.view().0);
        let mut actions = Actions::default();
        let action = catalog::settings_form_width(ctx, crate::dialog_target!("matching_groups"), "Matching groups", 960., "Apply", can_apply, |ui| {
            form::body(ui, |ui| {
                // Always one child of at least a line: a message that comes and goes while the user
                // types neither moves the fields below nor changes their IDs, which hold the focus.
                ui.vertical(|ui| {
                    ui.set_min_height(ui.text_style_height(&egui::TextStyle::Body));
                    if !current {
                        ui.label(shell::error("The board changed. Discard changes or close and reopen Matching groups."));
                    }
                    if let Some(error) = &edit.error {
                        ui.label(shell::error(error));
                    }
                    if let Some(error) = &edit.choice_error {
                        ui.label(shell::error(format!("Choices unavailable: {error}")));
                    }
                    if preparing && current {
                        ui.label("Checking native document capacity…");
                    }
                    if dirty && let Err(error) = &candidate {
                        ui.label(shell::dim(error));
                    }
                });
                let enabled = current && !preparing;
                let to_top = std::mem::take(&mut edit.scroll_to_top);
                columns(ui, to_top, |ui, part| match part {
                    Part::Groups => group_list(ui, &edit, enabled, dirty, &scope, &mut actions),
                    Part::Setup => group_form(ui, &mut edit, enabled, preparing, &scope, &mut actions),
                    Part::Report => actions.show_fault |= report_section(ui, &mut edit, enabled, on_board, &scope),
                });
            });
        });
        if actions.show_fault
            && current
            && let Some(row) = edit.member.and_then(|member| edit.member_report(&member)).cloned()
        {
            edit.choices.cancel();
            self.show_route_fault(edit.source.view(), &row);
            self.repaint_editors(ctx);
            return;
        }
        if action.close {
            if edit.choices.busy() {
                edit.choices.cancel();
            }
            if edit.preparation.busy() {
                edit.preparation.cancel();
            }
            return;
        }
        if preparing {
            if !current {
                edit.preparation.cancel();
            }
            if let Some(done) = edit.preparation.poll() {
                if current && done.source.is_current(&self.session) {
                    let result = done.report.and_then(|prepared| {
                        let prepared =
                            prepared.ok_or_else(|| "Matching group preparation canceled".to_owned())?.map_err(|error| error.to_string())?;
                        self.session.commit_matching_group_edit(prepared).map_err(|error| error.to_string())
                    });
                    match result {
                        Ok((_, reply)) => {
                            let selected = match edit.submitted {
                                Some(matching_groups::REMOVE) => None,
                                _ => reply.and_then(|reply| serde_json::from_value(reply["matching_group"]["id"].clone()).ok()),
                            };
                            self.file_notice = None;
                            self.message = None;
                            self.views.sync(&self.session);
                            self.repaint_editors(ctx);
                            let source = self.views.view(edit.source.view()).and_then(|view| view.input(&self.session));
                            match source
                                .ok_or_else(|| "The originating view closed.".to_owned())
                                .and_then(|source| self.capture_matching_groups(source, selected))
                            {
                                Ok(mut refreshed) => {
                                    refreshed.search = std::mem::take(&mut edit.search);
                                    edit = Box::new(refreshed);
                                }
                                Err(error) => edit.error = Some(error),
                            }
                        }
                        Err(error) => edit.error = Some(error),
                    }
                }
                edit.submitted = None;
                ctx.request_repaint();
            }
        } else if actions.discard || (current && actions.pick.is_some()) {
            // Discard also works over a stale snapshot; the unchanged form then reloads.
            edit.select(actions.pick.unwrap_or(edit.selected));
            ctx.request_repaint();
        } else if current && ((actions.remove && !dirty) || (action.primary && can_apply)) {
            match self.prepare_matching_group(&edit, actions.remove) {
                Ok((command, job)) => {
                    edit.error = None;
                    edit.submitted = Some(command);
                    edit.preparation.submit(jobs::Request { id: 0, job });
                }
                Err(error) => edit.error = Some(error),
            }
        }
        if edit.preparation.busy() || edit.choices.busy() {
            ctx.request_repaint_after(Duration::from_millis(8));
        } else if current && edit.retry_choices {
            // Worker capacity frees as other jobs finish; try again shortly.
            ctx.request_repaint_after(Duration::from_millis(100));
        } else if current && !edit.choice_failed && !edit.pages_current() {
            ctx.request_repaint();
        }
        self.dialog = Dialog::MatchingGroups(edit);
    }

    /// Capture one revision-checked command for the window's board: remove the selected group,
    /// or create or update it from the draft. Returns the command with its job.
    fn prepare_matching_group(&self, edit: &Edit, remove: bool) -> Result<(&'static str, MatchingGroupEditJob), String> {
        let mut params = json!({"board": edit.board.board, "expected_revision": edit.source.revision});
        let command = if remove {
            params["group"] = json!(edit.selected.ok_or("Choose a group to remove.")?);
            matching_groups::REMOVE
        } else {
            let group = edit.draft.candidate(edit.selected.unwrap_or_else(Uuid::nil), edit.unit)?;
            params["name"] = json!(group.name);
            params["members"] = json!(group.members);
            params["reference"] = json!(group.reference);
            params["tolerance"] = json!(group.tolerance);
            params["max_pair_skew_nm"] = json!(group.max_pair_skew_nm);
            if let Some(id) = edit.selected {
                params["group"] = json!(id);
                matching_groups::UPDATE
            } else {
                matching_groups::CREATE
            }
        };
        let job = self.session.prepare_matching_group_edit(command, &params).map_err(|error| error.to_string())?;
        Ok((command, job))
    }
}

// Two attributes so Clippy's `allow-*-in-tests` settings recognise the module as test code.
#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests;
