//! "Voltage ratings…" chooses, per part category, the field that holds the voltage rating and how
//! much of it may be used. It opens from the ERC dialog and returns there. The engine stores and
//! checks the rules; this form only edits the list.

use crate::{Dialog, PcbApp, editor_view::ViewInput, no_connect::Inspection};
use egui::Ui;
use pcbcraft_chrome::{automation, controls, properties, shell};
use pcbcraft_engine::erc::{
    Severity,
    voltage_rating::{Category, Rule, SET},
};
use serde_json::{Value, json};

/// Shown once the project changed under the form.
const STALE: &str = "The project changed. Cancel and open Voltage Ratings again.";
/// The field choice that leaves a category out of the check.
const NONE: &str = "none";

/// One category with the rule being edited.
#[derive(Debug)]
struct Row {
    category: Category,
    /// A field ID, or [`NONE`].
    field: String,
    percent: String,
}

#[derive(Debug)]
pub(super) struct Edit {
    /// The sheet view that opened the form.
    source: ViewInput,
    /// Keep the opening check's mode and lone-label severity when OK refreshes the report.
    strict: bool,
    lone_global_label: Severity,
    /// The revision the categories were read at.
    revision: u64,
    rows: Vec<Row>,
    /// Rules of categories that no part uses now. They stay as they are.
    kept: Vec<Rule>,
    /// The engine's refusal of the last OK.
    refused: Option<String>,
}

impl Edit {
    /// The live target prefix `rating_rules:<view>` of this form's controls.
    fn scope(&self) -> String {
        format!("rating_rules:{}", self.source.view().0)
    }

    /// The form's Cancel target, which `editor.inspect` reports as the dialog's dismiss.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("{}:cancel", self.scope())
    }

    /// The whole rule list the fields describe, or which percentage cannot be read.
    fn rules(&self) -> Result<Value, String> {
        let mut rules: Vec<Value> = self.kept.iter().map(|rule| json!(rule)).collect();
        for row in self.rows.iter().filter(|row| row.field != NONE) {
            let text = row.percent.trim().trim_end_matches('%').trim_end();
            let percent = text.parse::<u8>().ok().filter(|percent| (1..=100).contains(percent));
            let percent = percent.ok_or_else(|| format!("{}: enter a whole percentage from 1 to 100.", row.category.name))?;
            rules.push(json!({"category":row.category.category,"field":row.field,"percent":percent}));
        }
        Ok(json!(rules))
    }
}

impl PcbApp {
    /// Open the form over the ERC dialog of `source`, with every category that has a voltage field.
    pub(super) fn begin_rating_rules(&mut self, source: ViewInput) {
        let Some(project) = self.session.project() else { return };
        let rules = project.rating_rules();
        let categories = project.rated_categories();
        let kept = rules.iter().filter(|rule| !categories.iter().any(|category| category.category == rule.category)).cloned().collect();
        let row = |category: Category| {
            let rule = rules.rule(&category.category.library, &category.category.id);
            let field = rule.map_or_else(|| NONE.to_owned(), |rule| rule.field.clone());
            Row { category, field, percent: rule.map_or(100, |rule| rule.percent).to_string() }
        };
        let rows = categories.into_iter().map(row).collect();
        let strict = self.session.erc_report().is_some_and(|(report, _)| report.strict);
        let lone_global_label = self.session.erc_report().map_or(Severity::Ignore, |(report, _)| report.severities.lone_global_label);
        self.message = None;
        self.dialog =
            Dialog::RatingRules(Box::new(Edit { source, strict, lone_global_label, revision: self.session.revision(), rows, kept, refused: None }));
    }

    /// Render the form. OK stores the list through the shared engine command, when it changed, and
    /// runs the check again; Cancel and closing go back to the ERC dialog without a change.
    pub(super) fn rating_rules_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        let current = self.session.revision() == edit.revision;
        let scope = edit.scope();
        let (mut submit, mut cancel) = (false, false);
        let body = |ui: &mut Ui, edit: &mut Box<Edit>| fields(ui, edit, &scope);
        let closing = shell::form_dialog_width(ctx, "rating_rules_dialog", "Voltage Ratings", 440.0, &mut edit, body, |ui, edit| {
            let rules = edit.rules();
            if !current {
                ui.label(shell::error(STALE));
            } else if let Some(error) = rules.as_ref().err().or(edit.refused.as_ref()) {
                ui.label(shell::error(error.as_str()));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let ok = ui.add_enabled(current && rules.is_ok(), controls::action("OK", true));
                let dismiss = ui.add(controls::action("Cancel", false));
                automation::publish(ui, &ok, format!("{scope}:ok"));
                automation::publish(ui, &dismiss, edit.dismiss_target());
                submit = ok.clicked();
                cancel = dismiss.clicked();
            });
        });
        if closing || cancel {
            self.dialog = Dialog::NoConnects(Box::new(Inspection::new(edit.source)));
            return;
        }
        if submit
            && current
            && let Ok(rules) = edit.rules()
        {
            match self.run_project_command(SET, &json!({"rules":rules,"expected_revision":edit.revision}), None) {
                None => {
                    self.run_erc_with(edit.source, edit.strict, edit.lone_global_label);
                    return;
                }
                Some(error) => {
                    self.message = None;
                    edit.refused = Some(error.to_string());
                }
            }
        }
        self.dialog = Dialog::RatingRules(edit);
    }
}

/// One section per category: the field with the rating, and the usable percentage of it.
fn fields(ui: &mut Ui, edit: &mut Edit, scope: &str) {
    if edit.rows.is_empty() {
        ui.label(shell::dim("No part in this project is in a category with a voltage field."));
        return;
    }
    egui::ScrollArea::vertical().id_salt("rating_rules").max_height(420.0).auto_shrink([false, true]).show(ui, |ui| {
        properties::label_column(ui, ui.available_width() * 0.4, |ui| {
            for (index, Row { category, field, percent }) in edit.rows.iter_mut().enumerate() {
                let parts = if category.parts == 1 { "1 part".to_owned() } else { format!("{} parts", category.parts) };
                properties::section(ui, &format!("{} · {parts}", category.name));
                let mut options = vec![(NONE, "Not compared".to_owned())];
                options.extend(category.fields.iter().map(|(id, name)| (id.as_str(), name.clone())));
                // A stored rule can name a field that the category no longer has.
                if field != NONE && !category.fields.contains_key(field) {
                    options.push((field.as_str(), field.clone()));
                }
                let mut chosen = field.clone();
                properties::named_choice(ui, "Rating field", (scope, index), &mut chosen, &options, &format!("{scope}:{index}:field"));
                let compared = chosen != NONE;
                ui.add_enabled_ui(compared, |ui| {
                    properties::named_text(ui, "Use up to (%)", percent, format!("{scope}:{index}:percent"))
                        .on_hover_text("50 allows half of the rating; 100 allows all of it.");
                });
                *field = chosen;
            }
        });
    });
}
