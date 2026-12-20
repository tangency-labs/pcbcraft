//! A disposable rule draft uses the shared settings modal and engine transaction.
mod parallel_runs;
use crate::{Dialog, PcbApp, ViewInput};
use pcbcraft_chrome::{automation, controls, rule_form as form, shell, units};
use pcbcraft_engine::board::{
    rules::{Field as RuleField, HoleSpacing, SolderMask, Values, set_rules_params},
    view::BoardTarget,
};
use serde_json::json;

/// Captured revision and exact source integers keep stale drafts and rounded units from editing.
#[derive(Debug)]
pub(super) struct Edit {
    source: ViewInput,
    board: BoardTarget,
    unit: units::Unit,
    builtin: bool,
    original_builtin: bool,
    fields: Vec<Field>,
    holes: Vec<HoleField>,
    /// Optional solder-mask minimums, edited like the drill-spacing ones.
    mask: Vec<HoleField>,
    parallel_runs: parallel_runs::ParallelRuns,
    error: Option<String>,
}

/// One labelled dimension retains its source precision until the user edits its text.
#[derive(Debug)]
struct Field {
    field: RuleField,
    label: &'static str,
    original: i64,
    captured: i64,
    initial: String,
    text: String,
}

/// One optional drill-spacing or solder-mask minimum. Empty text leaves the rule unchecked.
#[derive(Debug)]
struct HoleField {
    /// Stable schema field name, also the live MCP handle suffix.
    key: &'static str,
    label: &'static str,
    original: Option<i64>,
    captured: Option<i64>,
    initial: String,
    text: String,
}

impl HoleField {
    /// Capture one optional value with its exact display text, or empty text when unset.
    fn new(key: &'static str, value: Option<i64>, unit: units::Unit) -> Self {
        let text = value.map_or_else(String::new, |value| units::edit_label(value, unit));
        Self { key, label: crate::rule_diagram::optional_label(key).0, original: value, captured: value, initial: text.clone(), text }
    }

    /// Parse the edited text: empty means unchecked, untouched text keeps exact nanometres.
    fn parse(&self, unit: units::Unit) -> Result<Option<i64>, String> {
        if self.text.trim().is_empty() {
            Ok(None)
        } else if self.initial == self.text {
            Ok(self.original)
        } else {
            units::parse_length(&self.text, unit).map(Some).map_err(|e| e.to_string())
        }
    }
}

impl Edit {
    /// Capture immutable board values for either a standalone modal or an embedded setup page.
    pub(super) fn capture(source: ViewInput, board: pcbcraft_engine::board::view::BoardView<'_>, unit: units::Unit) -> Self {
        let values = board.effective_rules().values;
        let fields = RuleField::ALL
            .into_iter()
            .map(|field| {
                let original = field.value(&values);
                let text = units::edit_label(original, unit);
                Field { field, label: crate::rule_diagram::field_label(field), original, captured: original, initial: text.clone(), text }
            })
            .collect();
        let spacing = board.effective_rules().hole_spacing;
        let holes = pcbcraft_engine::board::rules::HOLE_FIELDS.iter().map(|key| HoleField::new(key, spacing.get(key), unit)).collect();
        let solder_mask = board.effective_rules().solder_mask;
        let mask = pcbcraft_engine::board::rules::MASK_FIELDS.iter().map(|key| HoleField::new(key, solder_mask.get(key), unit)).collect();
        Self {
            source,
            board: board.target,
            unit,
            builtin: board.authored_rules().is_none(),
            original_builtin: board.authored_rules().is_none(),
            fields,
            holes,
            mask,
            parallel_runs: parallel_runs::ParallelRuns::capture(board, unit),
            error: None,
        }
    }
    /// Retain the captured source for window placement and revision validation.
    pub(super) fn source(&self) -> ViewInput {
        self.source
    }
    /// Advance authority only after the containing host's own validated command; text is retained.
    /// The net classes that a limit can name are read again, because the command may have changed
    /// them.
    pub(super) fn context_after_owned_command(&mut self, source: ViewInput, board: Option<pcbcraft_engine::board::view::BoardView<'_>>) {
        self.source = source;
        if let Some(board) = board {
            self.parallel_runs.refresh(board, self.unit);
        }
    }
    /// Whether this page can publish; the containing host separately validates authority.
    pub(super) fn can_apply(&self) -> bool {
        self.builtin
            || (self.values().is_ok() && self.hole_spacing().is_ok() && self.solder_mask().is_ok() && self.parallel_runs.value(self.unit).is_ok())
    }
    /// Produce the shared command's `rules`, per-hole-kind drill limits, and, unless resetting to
    /// built-ins, its `hole_spacing`, `solder_mask` and `parallel_runs`, without publishing or
    /// changing history.
    pub(super) fn rules(&self) -> Result<serde_json::Value, String> {
        if self.builtin {
            Ok(json!({"rules":null}))
        } else {
            let mut params = set_rules_params(self.board.board, self.source.revision, Some(self.values()?));
            params["hole_spacing"] = json!(self.hole_spacing()?);
            params["solder_mask"] = json!(self.solder_mask()?);
            params["parallel_runs"] = json!(self.parallel_runs.value(self.unit)?);
            Ok(params)
        }
    }
    /// Detect edits in this page without losing exact original text at display-unit boundaries.
    pub(super) fn changed(&self) -> bool {
        self.builtin != self.original_builtin
            || self.values().map_or(true, |values| self.fields.iter().any(|field| field.field.value(&values) != field.captured))
            || self.hole_spacing().map_or(true, |spacing| self.holes.iter().any(|field| spacing.get(field.key) != field.captured))
            || self.solder_mask().map_or(true, |mask| self.mask.iter().any(|field| mask.get(field.key) != field.captured))
            || self.parallel_runs.changed(self.unit)
    }
    /// Paint editor content only; the host supplies navigation, scrolling and actions.
    pub(super) fn show(&mut self, ui: &mut egui::Ui, current: bool) {
        let edit = self;
        let value =
            edit.values().and_then(|_| edit.hole_spacing()).and_then(|_| edit.solder_mask()).and_then(|_| edit.parallel_runs.value(edit.unit));
        let handle = format!("board_rules:{}:{}", edit.source.view().0, edit.board.board);
        ui.horizontal(|ui| {
            let builtin = controls::checkbox(ui, &mut edit.builtin, "Use built-in defaults");
            automation::publish(ui, &builtin, format!("{handle}:builtin"));
            if builtin.changed() && edit.builtin {
                edit.reset_values();
            }
            if edit.changed() {
                let revert = controls::button(ui, "Revert changes");
                automation::publish(ui, &revert, format!("{handle}:revert"));
                if revert.clicked() {
                    edit.builtin = edit.original_builtin;
                    for field in &mut edit.fields {
                        field.original = field.captured;
                        field.initial = units::edit_label(field.captured, edit.unit);
                        field.text = field.initial.clone();
                    }
                    for field in edit.holes.iter_mut().chain(&mut edit.mask) {
                        *field = HoleField::new(field.key, field.captured, edit.unit);
                    }
                    edit.parallel_runs.revert(edit.unit);
                    edit.error = None;
                }
            }
        });
        for preferred in [false, true] {
            let mut fields: Vec<_> = edit.fields.iter_mut().filter(|field| field.field.is_preference() == preferred).collect();
            form::rows(
                ui,
                if preferred { "board_preferences" } else { "board_limits" },
                if preferred { "Routing preferences" } else { "Hard limits" },
                [if edit.builtin { "Built-in value" } else { "Board value" }, "Constraint"],
                &mut fields,
                |ui, field, cell| match cell {
                    form::Cell::Rule => {
                        ui.label(field.label);
                    }
                    form::Cell::Diagram => crate::rule_diagram::show_field(ui, field.field),
                    form::Cell::Value => {
                        let value = form::length_field(ui, &mut field.text, !edit.builtin, field.label);
                        automation::publish(ui, &value, format!("{handle}:{}", field.field.as_str()));
                    }
                    form::Cell::Source => {
                        ui.label(shell::dim(if preferred {
                            "Preference"
                        } else if field.field.is_maximum() {
                            "Upper limit"
                        } else {
                            "Lower limit"
                        }));
                    }
                },
            );
        }
        let builtin = edit.builtin;
        for (id, title, fields) in [("board_holes", "Drill spacing", &mut edit.holes), ("board_mask", "Solder mask", &mut edit.mask)] {
            form::rows(ui, id, title, [if builtin { "Built-in value" } else { "Board value" }, "Constraint"], fields, |ui, field, cell| match cell {
                form::Cell::Rule => {
                    ui.label(field.label);
                }
                form::Cell::Diagram => crate::rule_diagram::show_optional(ui, field.key),
                form::Cell::Value => {
                    let value = form::length_field(ui, &mut field.text, !builtin, field.label);
                    automation::publish(ui, &value, format!("{handle}:{}", field.key));
                }
                form::Cell::Source => {
                    ui.label(shell::dim(if field.text.trim().is_empty() { "Not checked" } else { "Lower limit" }));
                }
            });
        }
        edit.parallel_runs.show(ui, edit.unit, !builtin, &handle);
        if !current {
            ui.label(shell::error("The project changed. Close and reopen Rules to continue."));
        }
        if let Some(error) = edit.error.as_deref().or_else(|| if edit.builtin { None } else { value.as_ref().err().map(String::as_str) }) {
            ui.label(shell::error(error));
        }
    }
    /// Stage exact built-in dimensions when resetting intent, so disabled fields display the
    /// values Apply will restore. Cancelling still retains the original authored record.
    fn reset_values(&mut self) {
        let values = Values::default();
        for field in &mut self.fields {
            field.original = field.field.value(&values);
            field.initial = units::edit_label(field.original, self.unit);
            field.text = field.initial.clone();
        }
        for field in self.holes.iter_mut().chain(&mut self.mask) {
            *field = HoleField { captured: field.captured, ..HoleField::new(field.key, None, self.unit) };
        }
        self.parallel_runs.clear();
        self.error = None;
    }

    /// Parse the drill-spacing fields; empty ones stay unset.
    fn hole_spacing(&self) -> Result<HoleSpacing, String> {
        let mut spacing = HoleSpacing::default();
        for field in &self.holes {
            spacing.set(field.key, field.parse(self.unit)?);
        }
        spacing.validate()?;
        Ok(spacing)
    }

    /// Parse the solder-mask fields; empty ones stay unset.
    fn solder_mask(&self) -> Result<SolderMask, String> {
        let mut mask = SolderMask::default();
        for field in &self.mask {
            mask.set(field.key, field.parse(self.unit)?);
        }
        mask.validate()?;
        Ok(mask)
    }

    /// Preserve untouched integers while parsing edited fields in the captured display unit.
    fn values(&self) -> Result<Values, String> {
        let mut value = json!({});
        for Field { field, original, initial, text, .. } in &self.fields {
            value[field.as_str()] =
                json!(if initial == text { *original } else { units::parse_length(text, self.unit).map_err(|e| e.to_string())? });
        }
        let values: Values = serde_json::from_value(value).map_err(|e| e.to_string())?;
        values.validate()?;
        Ok(values)
    }
}

impl PcbApp {
    /// Open the physical board's rules from either editor without mutating the design.
    #[cfg(test)]
    pub(super) fn begin_board_rules(&mut self) {
        if !matches!(self.dialog, Dialog::None) || self.files.busy() || self.project_action_pending() {
            return;
        }
        let Some(source) = self.views.active.input(&self.session) else { return };
        self.begin_board_rules_from(source);
    }

    /// Keep a shared Rules transition bound to its original view, including split/detached hosts.
    pub(super) fn begin_board_rules_from(&mut self, source: ViewInput) {
        if !matches!(self.dialog, Dialog::None) || !self.views.view(source.view()).is_some_and(|view| view.accepts(source, &self.session)) {
            return;
        }
        let Some(project) = self.views.view(source.view()).and_then(|view| view.snapshot(&self.session)) else { return };
        let Some(board) = project.board_target().and_then(|t| project.board_view(t)) else { return };
        let unit = self.preferences.units;
        self.dialog = Dialog::BoardRules(Box::new(Edit::capture(source, board, unit)));
    }

    /// Submit board-default values for an explicitly addressed source through the shared command.
    /// `request` holds `rules`, per-hole-kind drill limits, and optionally `hole_spacing`,
    /// `solder_mask` and `parallel_runs`, as [`Edit::rules`] produces them.
    /// Both containing hosts receive errors without losing their drafts or refreshing stale input.
    pub(super) fn apply_board_rule_values(&mut self, source: ViewInput, board: BoardTarget, request: serde_json::Value) -> Result<(), String> {
        if !self.views.view(source.view()).is_some_and(|view| view.accepts(source, &self.session)) {
            return Err("The project or view changed. Close and reopen Rules to continue.".into());
        }
        let mut params = request;
        params["board"] = json!(board.board);
        params["expected_revision"] = json!(source.revision);
        self.run(pcbcraft_engine::SET_RULES, &params);
        self.message.take().map_or(Ok(()), Err)
    }

    /// Shared form chrome keeps Apply/Cancel visible while dimensions scroll at small sizes.
    /// Cancellation or stale project/view authority discards the draft without a command.
    pub(super) fn board_rules_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        if self.views.view(edit.source.view()).is_none() {
            return;
        }
        let current = self.views.view(edit.source.view()).is_some_and(|v| v.accepts(edit.source, &self.session));
        let valid = edit.can_apply();
        let action = pcbcraft_chrome::catalog::settings_form_width(
            ctx,
            crate::dialog_target!("board_rules"),
            "Board Rules",
            800.,
            "Apply",
            current && valid,
            |ui| {
                egui::ScrollArea::vertical().id_salt("board_rules_fields").auto_shrink([false, false]).show(ui, |ui| {
                    pcbcraft_chrome::workspace::describe_scroll_viewport(ui);
                    form::body(ui, |ui| {
                        edit.show(ui, current);
                    });
                });
            },
        );
        if action.close {
            return;
        }
        if action.primary && current && valid {
            let rules = match edit.rules() {
                Ok(rules) => rules,
                Err(error) => {
                    edit.error = Some(error);
                    self.dialog = Dialog::BoardRules(edit);
                    return;
                }
            };
            if let Err(error) = self.apply_board_rule_values(edit.source, edit.board, rules) {
                edit.error = Some(error);
            } else {
                self.repaint_editors(ctx);
                return;
            }
        }
        self.dialog = Dialog::BoardRules(edit);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{click, click_ribbon};
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };
    use pcbcraft_engine::persistence::encode_documents;

    /// Exercise real ribbon/modal controls at desktop and compact widths.
    fn harness(width: f32) -> Harness<'static, PcbApp> {
        let mut app = PcbApp::default();
        app.start_new_project_in(crate::Workspace::Board);
        let board = app.session.project().unwrap().board_target().unwrap().board;
        app.run(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &json!({"board":board,"copper_layers":2,"expected_revision":app.session.revision()}));
        let mut h = Harness::builder().with_size(egui::vec2(width, 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();
        h
    }

    /// Replace a field with actual editing keys instead of mutating the draft.
    fn replace(h: &mut Harness<'_, PcbApp>, label: &str, text: &str) {
        h.get_by_role_and_label(egui::Role::TextInput, label).scroll_to_me();
        h.run();
        h.get_by_role_and_label(egui::Role::TextInput, label).click();
        h.run();
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.key_press(egui::Key::Backspace);
        h.get_by_role_and_label(egui::Role::TextInput, label).type_text(text);
        h.run();
    }

    /// Applying one draft shares engine state with DRC and routing; cancellation/Undo leave no
    /// partial preferences, and unchanged mil displays retain the exact nanometres on reopen.
    #[test]
    fn board_rules_real_form_apply_cancel_history_and_units() {
        for width in [1200., 700., 400.] {
            let mut h = harness(width);
            h.state_mut().preferences.units = units::Unit::Mil;
            let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
            click(&mut h, "Analyze");
            click_ribbon(&mut h, "Edit net classes, assignments and board defaults.", "Checks", "Rules");
            click(&mut h, "Board defaults…");
            click(&mut h, "Cancel");
            assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
            h.state_mut().begin_board_rules();
            h.run();
            let diagram = h.get_by_role_and_label(egui::Role::Image, "Copper clearance diagram: Space between copper edges on different nets.");
            let field = h.get_by_role_and_label(egui::Role::TextInput, "Copper clearance");
            assert!(!diagram.accesskit_node().is_disabled(), "geometry stays legible with built-in values");
            assert!(field.accesskit_node().is_disabled());
            assert!(field.rect().width() <= 140.1 && field.rect().left() >= diagram.rect().right());
            click(&mut h, "Use built-in defaults");
            replace(&mut h, "Copper clearance", "0.35 mm");
            replace(&mut h, "Maximum plated pad drill", "5 mm");
            replace(&mut h, "Minimum non-plated drill", "0.5 mm");
            replace(&mut h, "Minimum non-plated slot width", "0.6 mm");
            replace(&mut h, "Preferred track width", "0.400001 mm");
            let revision = h.state().session.revision();
            click(&mut h, "Apply");
            assert!(matches!(h.state().dialog, Dialog::None));
            assert_eq!(h.state().session.revision(), revision + 1);
            let board = h.state().session.project().unwrap().boards().next().unwrap();
            assert_eq!(board.effective_rules().values.clearance_nm, 350_000);
            assert_eq!(board.effective_rules().values.max_plated_drill_nm, 5_000_000);
            assert_eq!(board.effective_rules().values.min_non_plated_drill_nm, 500_000);
            assert_eq!(board.effective_rules().values.min_non_plated_slot_width_nm, 600_000);
            assert_eq!(h.state().views.active.board.tracks.width_nm, 400_001);
            let saved = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
            h.state_mut().begin_board_rules();
            h.run();
            click(&mut h, "Apply");
            assert_eq!(saved, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
            assert_eq!(h.state().session.revision(), revision + 1);
            h.state_mut().run("edit.undo", &json!({}));
            h.run();
            assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
            h.state_mut().run("edit.redo", &json!({}));
            h.run();
            assert_eq!(saved, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
            h.state_mut().begin_board_rules();
            h.run();
            h.get_by_label("Use built-in defaults").scroll_to_me();
            h.run();
            click(&mut h, "Use built-in defaults");
            let Dialog::BoardRules(edit) = &h.state().dialog else { panic!("rule draft") };
            assert_eq!(edit.values().unwrap(), Values::default(), "reset preview uses exact defaults under mil display");
            click(&mut h, "Apply");
            assert_eq!(before, encode_documents(h.state().session.snapshot().unwrap()).unwrap());
        }
    }

    /// Contradictory dimensions cannot apply, and a concurrent authored edit invalidates a draft.
    #[test]
    fn board_rules_invalid_and_stale_drafts_do_not_publish() {
        let mut h = harness(1000.);
        h.state_mut().begin_board_rules();
        h.run();
        click(&mut h, "Use built-in defaults");
        let before = h.state().session.inspect();
        replace(&mut h, "Minimum track width", "1 mm");
        assert!(h.get_by_role_and_label(egui::Role::Button, "Apply").accesskit_node().is_disabled());
        assert_eq!(before, h.state().session.inspect());
        replace(&mut h, "Preferred track width", "1.1 mm");
        assert!(!h.get_by_role_and_label(egui::Role::Button, "Apply").accesskit_node().is_disabled());
        h.state_mut().run("project.rename", &json!({"name":"Concurrent edit"}));
        h.run();
        assert!(h.get_by_role_and_label(egui::Role::Button, "Apply").accesskit_node().is_disabled());
        click(&mut h, "Cancel");
        assert!(h.state().session.project().unwrap().boards().next().unwrap().authored_rules().is_none());
    }

    /// Incidental whitespace edits must retain nanometres even at via/drill bounds, both when
    /// opening saved values and after resetting/re-enabling the exact built-in draft.
    #[test]
    fn board_rules_spacing_edits_round_trip_exact_mil_values() {
        let mut h = harness(1000.);
        h.state_mut().preferences.units = units::Unit::Mil;
        for reset in [false, true] {
            h.state_mut().begin_board_rules();
            h.run();
            if reset {
                click(&mut h, "Use built-in defaults");
            }
            click(&mut h, "Use built-in defaults");
            for label in ["Minimum via diameter", "Maximum via drill"] {
                let value = h.get_by_role_and_label(egui::Role::TextInput, label).value().unwrap();
                replace(&mut h, label, &format!(" {value} "));
            }
            click(&mut h, "Apply");
            assert!(matches!(h.state().dialog, Dialog::None));
            assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().authored_rules().unwrap().values, Values::default());
        }
    }

    /// Live MCP uses the actual editor refusal policy and the shared revision/history path;
    /// an open Rules draft blocks remote mutation, and a saved rule edit stales a DRC result.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn board_rules_live_mcp_and_gui_have_one_authority() {
        let mut h = harness(1200.);
        h.state_mut().run_drc();
        for _ in 0..100 {
            h.step();
            if !h.state().views.active.board.drc.pending() {
                break;
            }
        }
        assert!(!h.state().views.active.board.drc.pending());
        let before = h.state().session.revision();
        let board = h.state().session.project().unwrap().board_target().unwrap().board;
        let request = json!({"method":"engine.execute","params":{"command":pcbcraft_engine::SET_RULES,"params":{"board":board,"expected_revision":before,"rules":Values{clearance_nm:400_000,..Default::default()}}}});
        let ctx = egui::Context::default();
        h.state_mut().begin_board_rules();
        {
            let mut editor = crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx };
            assert!(pcbcraft_mcp::live::call_editor(&mut editor, &request).is_err());
        }
        assert_eq!(h.state().session.revision(), before);
        h.state_mut().dialog = Dialog::None;
        {
            let mut editor = crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx };
            let result = pcbcraft_mcp::live::call_editor(&mut editor, &request).unwrap();
            assert_eq!(result["project"]["boards"][0]["rules"]["effective"]["values"]["clearance_nm"], 400_000);
        }
        h.run();
        assert!(h.state().views.active.board.drc.report().is_none(), "the rule edit removes the old check");
        h.state_mut().begin_board_rules();
        h.run();
        assert!(matches!(h.state().dialog, Dialog::BoardRules(_)));
    }
}
