//! "Choose Test Points…" marks pads and vias as test points for many nets at once. The engine
//! chooses them; this form holds the probe limits, shows the points it would add on the canvas
//! and lists the nets that stay short with the reasons. The submodules draw the marks a board has
//! and change the marks of one pad or via.

pub(super) mod marks;
pub(super) mod rings;

use crate::{Dialog, PcbApp, ViewId, Workspace, board_artwork_import::pick};
use egui::{Rect, Ui};
use pcbcraft_chrome::{
    automation, controls, properties, shell,
    units::{self, Unit},
};
use pcbcraft_engine::{
    CHOOSE_TEST_POINTS, CommandError, Project,
    board::{
        test_points::choose::{MAX_PER_NET, Remedy, covered},
        view::{BoardTarget, BoardView},
    },
    schematic::Point,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Shown in place of the result once the view shows another board.
const GONE: &str = "The view no longer shows this board. Cancel and open Choose Test Points again.";
/// Height of the list of nets that stay short before it scrolls.
const SHORT_LIST_HEIGHT: f32 = 150.0;
/// Height of the list of marked points per net before it scrolls.
const MARKED_LIST_HEIGHT: f32 = 90.0;

const PURPOSES: [(&str, &str, &str); 2] = [("assembly", "assembly", "Assembled board"), ("fabrication", "fabrication", "Bare board")];
const SIDES: [(&str, &str, &str); 2] = [("top", "top", "Top"), ("bottom", "bottom", "Bottom")];
const SCOPES: [(bool, &str, &str); 2] = [(false, "all", "All with two or more pads"), (true, "selected", "Nets of the selected parts")];

/// One length field: its parameter, its label and the round value it starts with in each unit.
struct Length {
    name: &'static str,
    label: &'static str,
    start_mm: &'static str,
    start_mil: &'static str,
}

impl Length {
    /// The text the field starts with.
    fn start(&self, unit: Unit) -> String {
        match unit {
            Unit::Mm => format!("{} {}", self.start_mm, unit.symbol()),
            Unit::Mil => format!("{} {}", self.start_mil, unit.symbol()),
        }
    }
}

/// The limits a test house states. The form starts with values common for spring probes.
const LENGTHS: [Length; 4] = [
    Length { name: "spacing_nm", label: "Probe spacing", start_mm: "2.54", start_mil: "100" },
    Length { name: "land_nm", label: "Smallest land", start_mm: "1", start_mil: "40" },
    Length { name: "part_clearance_nm", label: "To parts", start_mm: "0.5", start_mil: "20" },
    Length { name: "edge_clearance_nm", label: "To board edge", start_mm: "3", start_mil: "120" },
];

/// What a dry run found.
#[derive(Debug, Default, PartialEq)]
struct Choice {
    /// Center and land diameter of each point it would add.
    added: Vec<(Point, i64)>,
    /// What happens, in short sentences.
    summary: Vec<String>,
    /// Each net with points, and how many of them are kept and new.
    marked: Vec<String>,
    /// Each net that stays below the wanted count, with the reasons.
    short: Vec<String>,
}

#[derive(Debug)]
pub(super) struct Edit {
    pub(super) view: ViewId,
    board: BoardTarget,
    unit: Unit,
    purpose: &'static str,
    side: &'static str,
    /// Nets of the parts that were selected when the form opened; empty without any.
    selected_nets: BTreeSet<String>,
    only_selected: bool,
    per_net: String,
    /// The text of each field in [`LENGTHS`].
    lengths: [String; LENGTHS.len()],
    /// The revision, project snapshot and request the result is for. A first Save adopts the
    /// project's new name in a new snapshot at the same revision, and the name can change which
    /// nets the engine merges, so the snapshot is compared too.
    key: Option<(u64, Option<Arc<Project>>, Value)>,
    result: Result<Choice, String>,
}

impl Edit {
    /// The live target prefix `test_points:<view>` of this form's controls.
    fn scope(&self) -> String {
        format!("test_points:{}", self.view.0)
    }

    /// The form's Cancel target, which `editor.inspect` reports as the dialog's dismiss.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("{}:cancel", self.scope())
    }

    /// The command parameters of the fields, without revision.
    ///
    /// # Errors
    /// The first field that holds no usable value, with its label.
    fn request(&self) -> Result<Value, String> {
        let count = self.per_net.trim().parse::<u64>().ok().filter(|count| (1..=MAX_PER_NET).contains(count));
        let count = count.ok_or_else(|| format!("Points per net: enter 1 to {MAX_PER_NET}."))?;
        let mut params = json!({"board":self.board.board,"purpose":self.purpose,"side":self.side,"per_net":count});
        for (length, text) in LENGTHS.iter().zip(&self.lengths) {
            // Parts do not limit a bare board, and the form hides their distance.
            if length.name == "part_clearance_nm" && self.purpose != "assembly" {
                continue;
            }
            let value = units::parse_length(text.trim(), self.unit).map_err(|error| format!("{}: {error}", length.label))?;
            if value < 0 {
                return Err(format!("{}: enter zero or more.", length.label));
            }
            params[length.name] = json!(value);
        }
        if self.only_selected {
            params["nets"] = json!(self.selected_nets);
        }
        Ok(params)
    }

    /// Whether the shown result was computed from `snapshot`.
    #[cfg(test)]
    pub(crate) fn previewed(&self, snapshot: &Arc<Project>) -> bool {
        self.key.as_ref().is_some_and(|(_, shown, _)| same_snapshot(shown, &Some(snapshot.clone())))
    }

    /// Whether the last dry run adds any point.
    fn can_mark(&self) -> bool {
        self.result.as_ref().is_ok_and(|choice| !choice.added.is_empty())
    }

    /// The points shown on the canvas: those the last dry run would add.
    pub(super) fn points(&self) -> &[(Point, i64)] {
        self.result.as_ref().map_or(&[], |choice| &choice.added)
    }

    /// The test the form marks points for, as `pcb.set_test_point` names it.
    pub(super) fn purpose(&self) -> &'static str {
        self.purpose
    }

    /// Ring each point that would be added, at the size of its open copper. The dashes tell it
    /// from the points the board already has.
    pub(super) fn paint_canvas(&self, painter: &egui::Painter, rect: Rect, camera: &crate::canvas_camera::Camera) {
        for &(at, land_nm) in self.points() {
            let (center, radius) = (camera.screen(at, rect), rings::land_radius(land_nm, camera));
            if rings::in_view(center, radius, rect) {
                pcbcraft_chrome::board::test_point_ring(painter, center, radius, true);
            }
        }
    }
}

/// Whether two snapshots are the same shared value, not merely equal.
fn same_snapshot(a: &Option<Arc<Project>>, b: &Option<Arc<Project>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

/// Why pads and vias of a net were not chosen, with their number.
fn refusal(reason: &str, count: u64) -> String {
    let why = match reason {
        "covered" => "covered by solder mask or without copper on this side",
        "shared_number" => "sharing a pad number",
        "land_too_small" => "too small",
        "under_own_part" => "under their own part",
        "near_part" => "too close to a part",
        "near_edge" => "too close to the board edge",
        "near_test_point" => "too close to another test point",
        other => other,
    };
    format!("{count} {why}")
}

/// Read the engine's report of a dry run.
fn choice(reply: &Value) -> Choice {
    let report = &reply["test_points"];
    let count = |value: &Value| value.as_u64().unwrap_or_default();
    let rows = |key: &str| report[key].as_array().map(Vec::as_slice).unwrap_or_default();
    let added: Vec<_> =
        rows("added").iter().filter_map(|row| Some((serde_json::from_value(row["at"].clone()).ok()?, row["land_nm"].as_i64()?))).collect();
    let short: Vec<String> = rows("short")
        .iter()
        .map(|row| {
            let refused = row["refused"].as_array().map(Vec::as_slice).unwrap_or_default();
            let reasons: Vec<_> = refused.iter().map(|item| refusal(item["reason"].as_str().unwrap_or_default(), count(&item["count"]))).collect();
            let reasons = if reasons.is_empty() { "no other pads or vias".to_owned() } else { reasons.join(", ") };
            format!("{} has {} of {}: {reasons}", row["net"].as_str().unwrap_or_default(), count(&row["has"]), count(&report["per_net"]))
        })
        .collect();
    let marked = rows("marked")
        .iter()
        .map(|row| {
            let points = match (count(&row["kept"]), count(&row["added"])) {
                (kept, 0) => format!("{kept} kept"),
                (0, new) => format!("{new} new"),
                (kept, new) => format!("{kept} kept, {new} new"),
            };
            format!("{}: {points}", row["net"].as_str().unwrap_or_default())
        })
        .collect();
    let (nets, kept) = (count(&report["nets"]), count(&report["kept"]));
    let mut summary = vec![match added.len() {
        0 if short.is_empty() => "Every net has enough test points.".to_owned(),
        0 if kept > 0 => "No more pads or vias fit these limits.".to_owned(),
        0 => "No pad or via fits these limits.".to_owned(),
        1 => format!("Marks 1 test point. Nets checked: {nets}"),
        added => format!("Marks {added} test points. Nets checked: {nets}"),
    }];
    if kept > 0 {
        summary.push(format!("Already marked: {kept}"));
    }
    Choice { added, summary, marked, short }
}

impl PcbApp {
    /// Open the form for the board in the active view. A comparison that shows the earlier board
    /// returns to the current one, where the points are. Does nothing without a board or with
    /// another dialog open.
    pub(super) fn begin_choose_test_points(&mut self) {
        let view = &self.views.active;
        if !matches!(self.dialog, Dialog::None) || view.workspace != Workspace::Board {
            return;
        }
        let Some(board) = view.board.target else { return };
        let Some(shown) = self.session.project().and_then(|project| project.board_view(board)) else { return };
        let parts = shown.footprints().filter(|footprint| view.board.selection.contains(&footprint.id));
        let selected_nets: BTreeSet<String> = parts.flat_map(|footprint| footprint.pads).filter_map(|pad| pad.net).collect();
        let (view, unit) = (view.id(), self.preferences.units);
        self.message = None;
        #[cfg(not(target_arch = "wasm32"))]
        self.views.active.board.compare.leave_earlier();
        self.dialog = Dialog::TestPoints(Box::new(Edit {
            view,
            board,
            unit,
            purpose: "assembly",
            side: "bottom",
            only_selected: !selected_nets.is_empty(),
            selected_nets,
            per_net: "1".into(),
            lengths: LENGTHS.map(|length| length.start(unit)),
            key: None,
            result: Err(String::new()),
        }));
    }

    /// Dry-run the request again when a field, the revision or the session's project snapshot
    /// changed, and return whether it was. Never changes the project or its history.
    fn refresh_test_points(&mut self, edit: &mut Edit) -> bool {
        let revision = self.session.revision();
        let snapshot = self.session.snapshot();
        let request = match edit.request() {
            Ok(request) => request,
            Err(error) => {
                let changed = edit.result.as_ref().err() != Some(&error);
                (edit.key, edit.result) = (None, Err(error));
                return changed;
            }
        };
        if edit.key.as_ref().is_some_and(|(at, shown, asked)| *at == revision && same_snapshot(shown, &snapshot) && *asked == request) {
            return false;
        }
        let mut params = request.clone();
        params["dry_run"] = json!(true);
        params["expected_revision"] = json!(revision);
        let result = self.session.execute(CHOOSE_TEST_POINTS, &params);
        edit.result = result.map(|reply| choice(&reply)).map_err(|error| refused(&error, self.selection_is_narrower(edit)));
        edit.key = Some((revision, snapshot, request));
        true
    }

    /// Whether switching `edit` from every net to the nets of its selected parts asks for some
    /// of those nets and no other, on its board as the board is now.
    fn selection_is_narrower(&self, edit: &Edit) -> bool {
        !edit.only_selected
            && self.session.project().and_then(|project| project.board_view(edit.board)).is_some_and(|view| narrower(view, &edit.selected_nets))
    }

    /// Render the form and mark the points through the shared engine command at the checked
    /// revision. A click in the frame that changed a field is ignored, so only a result that was
    /// shown is applied. Cancel and closing change nothing.
    pub(super) fn test_points_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        let current = self.views.view(edit.view).is_some_and(|view| view.workspace == Workspace::Board && view.board.target == Some(edit.board));
        let scope = edit.scope();
        let (mut submit, mut cancel) = (false, false);
        let body = |ui: &mut Ui, edit: &mut Box<Edit>| {
            properties::label_column(ui, ui.available_width() * 0.4, |ui| fields(ui, edit, &scope));
            ui.add_space(6.0);
            if current {
                outcome(ui, &edit.result);
            } else {
                ui.label(shell::error(GONE));
            }
        };
        let closing = shell::form_dialog_width(ctx, "test_points_dialog", "Choose Test Points", 440.0, &mut edit, body, |ui, edit| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mark = ui.add_enabled(current && edit.can_mark(), controls::action("Mark Test Points", true));
                let dismiss = ui.add(controls::action("Cancel", false));
                automation::publish(ui, &mark, format!("{scope}:ok"));
                automation::publish(ui, &dismiss, edit.dismiss_target());
                submit = mark.clicked();
                cancel = dismiss.clicked();
            });
        });
        if closing || cancel {
            self.repaint_editors(ctx);
            return;
        }
        if current && self.refresh_test_points(&mut edit) {
            self.repaint_editors(ctx);
            submit = false;
        }
        if submit
            && current
            && edit.can_mark()
            && let Some((revision, _, mut params)) = edit.key.clone()
        {
            params["expected_revision"] = json!(revision);
            match self.run_project_command(CHOOSE_TEST_POINTS, &params, None) {
                None => {
                    self.repaint_editors(ctx);
                    return;
                }
                Some(error) => {
                    self.message = None;
                    edit.result = Err(refused(&error, self.selection_is_narrower(&edit)));
                }
            }
        }
        self.dialog = Dialog::TestPoints(edit);
    }
}

/// The form's fields: what is tested, from which side, which nets, and the probe limits.
fn fields(ui: &mut Ui, edit: &mut Edit, scope: &str) {
    pick(ui, "Test", &mut edit.purpose, &PURPOSES, &format!("{scope}:purpose"));
    pick(ui, "Probe from", &mut edit.side, &SIDES, &format!("{scope}:side"));
    if !edit.selected_nets.is_empty() {
        pick(ui, "Nets", &mut edit.only_selected, &SCOPES, &format!("{scope}:nets"));
    }
    properties::named_text(ui, "Points per net", &mut edit.per_net, format!("{scope}:per_net"));
    let symbol = edit.unit.symbol();
    for (length, text) in LENGTHS.iter().zip(&mut edit.lengths) {
        if length.name == "part_clearance_nm" && edit.purpose != "assembly" {
            continue;
        }
        properties::named_text(ui, &format!("{} ({symbol})", length.label), text, format!("{scope}:{}", length.name));
    }
}

/// How one pad or via is marked by hand for the test and side the form asked for. The context
/// menu's Mark as Test Point is not offered here: it marks for the assembled board only.
const BY_HAND: &str = "To mark single pads and vias by hand, select one via, or one pad with the Pads selection filter on, and set its side for this test under Test point in Properties.";

/// What the form shows for a refused request: the engine's reason and, for a request the engine
/// refused for its size, what this form can still do about it.
fn refused(error: &CommandError, narrower: bool) -> String {
    advice(error.to_string(), Remedy::of(error), narrower)
}

/// Whether setting Nets to "Nets of the selected parts" narrows the request for every net with
/// two or more pads on `view`, as the engine resolves both: the selection reaches some of those
/// nets, not all, and no other. The selection may reach every net, and then switching to it is
/// no smaller. It may reach a net with a single pad, which the request for every net leaves out,
/// and then switching to it asks for other nets and not for fewer.
pub(crate) fn narrower(view: BoardView<'_>, selected: &BTreeSet<String>) -> bool {
    let Ok(all) = covered(view, &json!({})) else { return false };
    !selected.is_empty() && covered(view, &json!({"nets":selected})).is_ok_and(|nets| within(&nets, &all))
}

/// Whether `nets` are some of `all` and not all of them: fewer nets, and none from outside.
fn within(nets: &BTreeMap<usize, String>, all: &BTreeMap<usize, String>) -> bool {
    nets.len() < all.len() && nets.keys().all(|net| all.contains_key(net))
}

/// `reason`, followed by the next steps `remedy` allows; `reason` alone without one. The engine
/// resolved the nets and knows which step ran out, so fewer nets and fewer points are offered
/// only when its remedy has them: a request for every net on a board with one connected net is
/// a request for one net. The form has no list of nets: it asks for every net, or for the nets
/// of the parts that were selected when it opened, and offers the switch to those only when it
/// is `narrower`. Marking by hand is always possible.
fn advice(reason: String, remedy: Option<Remedy>, narrower: bool) -> String {
    let Some(remedy) = remedy else {
        return reason;
    };
    let mut steps = vec![reason];
    if remedy.fewer_points {
        steps.push("To ask for fewer points here, lower Points per net.".into());
    }
    if remedy.fewer_nets {
        let offered = if narrower { "set Nets to \"Nets of the selected parts\", or " } else { "" };
        steps.push(format!(
            "To ask for fewer nets here, {offered}cancel, select parts that reach fewer nets and open Choose Test Points again. If no selection is small enough, name the nets in `pcb.choose_test_points` over MCP."
        ));
    }
    steps.push(BY_HAND.into());
    steps.join("\n\n")
}

/// What the dry run found, or why the request cannot be used.
fn outcome(ui: &mut Ui, result: &Result<Choice, String>) {
    let choice = match result {
        Ok(choice) => choice,
        Err(error) => {
            if !error.is_empty() {
                ui.label(shell::error(error.as_str()));
            }
            return;
        }
    };
    for line in &choice.summary {
        ui.label(line);
    }
    net_list(ui, "test_points_marked", "Marked nets", &choice.marked, MARKED_LIST_HEIGHT);
    net_list(ui, "test_points_short", "Nets that stay short", &choice.short, SHORT_LIST_HEIGHT);
}

/// A titled list with one line per net that scrolls beyond `height`; nothing without lines.
fn net_list(ui: &mut Ui, id: &str, title: &str, lines: &[String], height: f32) {
    if lines.is_empty() {
        return;
    }
    ui.add_space(4.0);
    ui.label(format!("{title}: {}", lines.len()));
    egui::ScrollArea::vertical().id_salt(id).max_height(height).auto_shrink([false, true]).show_rows(
        ui,
        ui.text_style_height(&egui::TextStyle::Body),
        lines.len(),
        |ui, rows| {
            for line in &lines[rows] {
                ui.add(egui::Label::new(shell::dim(line.as_str())).truncate()).on_hover_text(line);
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The report's points, counts and reasons become short lines.
    #[test]
    fn the_report_reads_as_short_lines() {
        let reply = json!({"test_points":{"nets":3,"per_net":2,"kept":1,
            "added":[{"net":"A","target":{"kind":"via"},"at":{"x_nm":5,"y_nm":7},"land_nm":900_000}],
            "marked":[{"net":"A","kept":0,"added":1},{"net":"B","kept":1,"added":0},{"net":"C","kept":1,"added":2}],
            "short":[{"net":"A","has":1,"refused":[{"reason":"covered","count":2},{"reason":"near_edge","count":1}]},
                {"net":"B","has":1,"refused":[]}]}});
        let choice = choice(&reply);
        assert_eq!(choice.added, [(Point { x_nm: 5, y_nm: 7 }, 900_000)]);
        assert_eq!(choice.summary, ["Marks 1 test point. Nets checked: 3", "Already marked: 1"]);
        assert_eq!(choice.marked, ["A: 1 new", "B: 1 kept", "C: 1 kept, 2 new"]);
        assert_eq!(
            choice.short,
            [
                "A has 1 of 2: 2 covered by solder mask or without copper on this side, 1 too close to the board edge",
                "B has 1 of 2: no other pads or vias"
            ]
        );
        let nothing = super::choice(&json!({"test_points":{"nets":3,"per_net":1,"kept":3,"added":[],"short":[]}}));
        assert_eq!(nothing.summary[0], "Every net has enough test points.");
    }

    /// A request over the work limit gets only the next steps the engine's remedy allows, and
    /// marking by hand goes through Properties, which has the test and the side. Another
    /// refusal keeps the engine's reason alone.
    #[test]
    fn a_request_over_the_work_limit_offers_only_what_can_make_it_smaller() {
        let advice = |fewer_nets, fewer_points, narrower| super::advice("Too much work.".into(), Some(Remedy { fewer_nets, fewer_points }), narrower);
        let narrow = "cancel, select parts that reach fewer nets and open Choose Test Points again";
        let all = advice(true, false, false);
        assert!(all.starts_with("Too much work.") && all.contains(narrow) && all.contains("`pcb.choose_test_points` over MCP"), "{all}");
        assert!(!all.contains("set Nets to") && !all.contains("Points per net"), "{all}");
        let offered = advice(true, false, true);
        assert!(offered.contains("set Nets to \"Nets of the selected parts\", or cancel, select parts"), "{offered}");
        let several = advice(true, true, false);
        assert!(several.contains(narrow) && several.contains("lower Points per net") && !several.contains("set Nets to"), "{several}");
        // One net, whether it was selected or is the only connected net of the board.
        for narrower in [false, true] {
            let survey = advice(false, false, narrower);
            assert_eq!(survey, format!("Too much work.\n\n{BY_HAND}"));
            let pick = advice(false, true, narrower);
            assert!(pick.contains("lower Points per net") && !pick.contains("fewer nets") && !pick.contains("over MCP"), "{pick}");
        }
        for text in [all, offered, several] {
            assert!(text.ends_with(BY_HAND) && !text.contains("Mark as Test Point"), "{text}");
        }
        assert!(BY_HAND.contains("Test point in Properties") && BY_HAND.contains("for this test"));
        let other = CommandError::InvalidParams("no placed pad is on a net named X".into());
        assert_eq!(refused(&other, true), other.to_string());
    }

    /// The nets of the selected parts narrow a request only as some of its nets. Fewer nets with
    /// one from outside, such as a net with a single pad, replace the request and do not narrow it.
    #[test]
    fn the_selected_nets_narrow_a_request_only_inside_its_nets() {
        let nets = |ids: &[usize]| ids.iter().map(|id| (*id, format!("N{id}"))).collect::<BTreeMap<usize, String>>();
        let all = nets(&[1, 2, 3]);
        assert!(within(&nets(&[1]), &all));
        assert!(within(&nets(&[1, 3]), &all));
        assert!(!within(&all, &all));
        assert!(!within(&nets(&[4]), &all), "one net from outside");
        assert!(!within(&nets(&[1, 4]), &all), "one net of the request and one from outside");
        assert!(!within(&nets(&[]), &nets(&[])));
    }
}
