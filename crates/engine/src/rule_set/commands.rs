//! The rule set commands: export and preview read the project, import publishes one undo step.

use super::{
    RuleCsvDocument, RuleSet, RuleTemplate, TemplateBindings, TemplateDiff, UNSAVED_RULE_ID,
    plan::{Options, plan, plan_with_memberships},
    template_apply::{TemplateApplyIds, build_template_candidate, plan_template_preview},
};
use crate::{CommandError, Project, Session, board::relations::Prepared};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

/// Read the two switches; an omitted one is off.
fn options(params: &Value) -> Options {
    let switch = |name: &str| params.get(name).and_then(Value::as_bool).unwrap_or(false);
    Options { remove_missing: switch("remove_missing"), apply_looser_limits: switch("apply_looser_limits") }
}

/// Every reason a preview gives for refusing the import, as one message.
fn reasons(review: &Value) -> String {
    let list = |field: &str| review[field].as_array().map(Vec::as_slice).unwrap_or_default();
    let unresolved = list("unresolved").iter().filter_map(|entry| entry["message"].as_str());
    unresolved.chain(list("errors").iter().filter_map(Value::as_str)).collect::<Vec<_>>().join(" ")
}

impl Session {
    /// Answer [`super::EXPORT`] for the addressed board. The rule set is called `name`, or like
    /// the project when that is omitted. Edits nothing.
    ///
    /// # Errors
    ///
    /// Fails without an open project or board, for an unusable name and past the size limit.
    pub(crate) fn export_rule_set(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let name = params.get("name").and_then(Value::as_str).unwrap_or(&project.name);
        let set = view.rule_set(name).map_err(CommandError::InvalidParams)?;
        Ok(json!({"revision":self.revision(),"rule_set":set}))
    }

    /// Answer [`super::EXPORT_TEMPLATE`] without exposing names or project identifiers.
    pub(crate) fn export_rule_template(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let template = view.rule_template().map_err(CommandError::InvalidParams)?;
        Ok(json!({"revision":self.revision(),"template":template}))
    }

    /// Answer [`super::PREVIEW`]. Edits nothing. `acceptance` is null when the import would be
    /// refused; `unresolved` and `errors` say why, including what only the edit itself or the
    /// saved project's size rules out.
    pub(crate) fn preview_rule_set(&self, params: &Value) -> Result<Value, CommandError> {
        self.review_rule_set(params, UNSAVED_RULE_ID).map(|(_, review)| review)
    }

    /// Compare the given document with the addressed board and describe the result. The
    /// acceptance code covers this opening of the project, its revision, the document, the
    /// options and every reported row, so it fits only an import that does the same. Also returns
    /// the edit ready to publish, or `None` when nothing changes or the import is refused.
    fn review_rule_set(&self, params: &Value, board_rule_id: Uuid) -> Result<(Option<Prepared>, Value), CommandError> {
        use sha2::{Digest, Sha256};
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let invalid = |error: String| CommandError::InvalidParams(format!("document: {error}"));
        let set = RuleSet::from_value(&params["document"]).map_err(invalid)?;
        let options = options(params);
        let mut plan = plan(project, target, &set, options, board_rule_id);
        let prepared = plan.candidate.take().map(|candidate| self.prepare_rule_set(candidate)).transpose();
        let prepared = prepared.unwrap_or_else(|error| {
            plan.errors.push(error.to_string());
            None
        });
        let mut review = json!({
            "project": project.id(),
            "opening": self.history_root_revision(),
            "board": target.board,
            "revision": self.revision(),
            "options": options,
            "mapping": plan.mapping,
            "rows": plan.rows,
            "unresolved": plan.unresolved,
            "errors": plan.errors,
        });
        review["acceptance"] = if plan.refused() {
            Value::Null
        } else {
            let mut digest = Sha256::new();
            digest.update(serde_json::to_vec(&review).map_err(|error| CommandError::InvalidParams(error.to_string()))?);
            digest.update(set.encode().map_err(invalid)?);
            json!(format!("{:x}", digest.finalize()))
        };
        Ok((prepared, review))
    }

    /// Run the checks of an edit on the changed project, without publishing it.
    fn prepare_rule_set(&self, candidate: Project) -> Result<Prepared, CommandError> {
        let prepared = self.prepare_change(candidate)?;
        // Classes and scoped rules are saved in project.json, which the board size check leaves
        // out. Check the writer's limits too, so a saved project always opens again.
        if prepared.snapshot.layout.is_some() {
            crate::persistence::check_documents_size(prepared.snapshot.clone()).map_err(CommandError::InvalidParams)?;
        }
        Ok(prepared)
    }

    /// Apply an accepted preview as one undo step. A stale revision or acceptance code, an
    /// unresolved reference and an invalid result change nothing. An import without any change
    /// adds no undo step.
    pub(crate) fn import_rule_set(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let (prepared, review) = self.review_rule_set(params, crate::fresh_id()?)?;
        if review["acceptance"].is_null() {
            return Err(CommandError::InvalidParams(reasons(&review)));
        }
        if params.get("acceptance") != review.get("acceptance") {
            return Err(CommandError::InvalidParams("The rule set preview changed; preview again before importing.".into()));
        }
        if let Some(prepared) = prepared {
            self.publish(prepared);
        }
        Ok(())
    }

    /// Answer [`super::DIFF`]: compare two rule-set documents without opening or editing a project.
    ///
    /// # Errors
    ///
    /// Fails when either document is invalid or exceeds the rule-set size limit.
    pub(crate) fn diff_rule_sets(&self, params: &Value) -> Result<Value, CommandError> {
        let before = RuleSet::from_value(&params["before"]).map_err(|error| CommandError::InvalidParams(format!("before: {error}")))?;
        let after = RuleSet::from_value(&params["after"]).map_err(|error| CommandError::InvalidParams(format!("after: {error}")))?;
        let diff = super::diff(&before, &after);
        Ok(json!({
            "revision": self.revision(),
            "mapping": diff.mapping,
            "entries": diff.entries,
            "summary": diff.summary,
        }))
    }

    /// Answer [`super::EXPORT_CSV`] for the addressed board: board limits, net classes, scoped
    /// design rules and active net-class memberships as versioned CSV. Edits nothing.
    pub(crate) fn export_rule_csv(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let name = params.get("name").and_then(Value::as_str).unwrap_or(&project.name);
        let csv = view.rule_csv(name).and_then(|doc| doc.encode()).map_err(CommandError::InvalidParams)?;
        Ok(json!({"revision":self.revision(),"csv":csv}))
    }

    /// Answer [`super::PREVIEW_CSV`]. Edits nothing. `acceptance` is null when the import would
    /// be refused; `unresolved` and `errors` explain why.
    pub(crate) fn preview_rule_csv(&self, params: &Value) -> Result<Value, CommandError> {
        self.review_rule_csv(params, UNSAVED_RULE_ID).map(|(_, review)| review)
    }

    /// Compare a versioned rules CSV document with the addressed board and project. Returns the
    /// prepared edit (or `None` when refused or unchanged) alongside the preview report and its
    /// acceptance digest.
    fn review_rule_csv(&self, params: &Value, board_rule_id: Uuid) -> Result<(Option<Prepared>, Value), CommandError> {
        use sha2::{Digest, Sha256};
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let raw = params.get("csv").and_then(Value::as_str).ok_or_else(|| CommandError::InvalidParams("csv: expected a CSV string.".into()))?;
        let invalid = |error: String| CommandError::InvalidParams(format!("csv: {error}"));
        let doc = RuleCsvDocument::decode(raw.as_bytes()).map_err(invalid)?;
        let options = options(params);
        let mut plan = plan_with_memberships(project, target, &doc.rule_set, doc.class_memberships.as_deref(), options, board_rule_id);
        let prepared = plan.candidate.take().map(|candidate| self.prepare_rule_set(candidate)).transpose();
        let prepared = prepared.unwrap_or_else(|error| {
            plan.errors.push(error.to_string());
            None
        });
        let mut review = json!({
            "project": project.id(),
            "opening": self.history_root_revision(),
            "board": target.board,
            "revision": self.revision(),
            "options": options,
            "mapping": plan.mapping,
            "rows": plan.rows,
            "unresolved": plan.unresolved,
            "errors": plan.errors,
        });
        review["acceptance"] = if plan.refused() {
            Value::Null
        } else {
            let mut digest = Sha256::new();
            digest.update(b"pcbcraft-rules-csv-acceptance/1\0");
            digest.update(serde_json::to_vec(&review).map_err(|error| CommandError::InvalidParams(error.to_string()))?);
            digest.update(doc.encode().map_err(invalid)?.as_bytes());
            json!(format!("{:x}", digest.finalize()))
        };
        Ok((prepared, review))
    }

    /// Apply a previewed rules CSV import as one undo step. A stale revision or acceptance code,
    /// an unresolved reference or an invalid result changes nothing. A no-op adds no undo step.
    pub(crate) fn import_rule_csv(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let (prepared, review) = self.review_rule_csv(params, crate::fresh_id()?)?;
        if review["acceptance"].is_null() {
            return Err(CommandError::InvalidParams(reasons(&review)));
        }
        if params.get("acceptance") != review.get("acceptance") {
            return Err(CommandError::InvalidParams("The rule CSV preview changed; preview again before importing.".into()));
        }
        if let Some(prepared) = prepared {
            self.publish(prepared);
        }
        Ok(())
    }

    /// Answer [`super::PREVIEW_TEMPLATE`]. Edits nothing. Returns explicit slot mappings, flat
    /// change rows (including kept tighter limits), a per-rule `diff`, `unresolved` slot
    /// diagnostics, `errors`, and an `acceptance` digest (`null` when refused).
    pub(crate) fn preview_rule_template(&self, params: &Value) -> Result<Value, CommandError> {
        self.review_rule_template(params).map(|review| review.report)
    }

    /// Compare a [`RuleTemplate`] and [`TemplateBindings`] against the addressed board without
    /// allocating random UUIDs or mutating the session. Produces a deterministic preview report
    /// and domain-separated SHA-256 acceptance digest.
    fn review_rule_template(&self, params: &Value) -> Result<TemplateReview, CommandError> {
        use sha2::{Digest, Sha256};
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let invalid_template = |error: String| CommandError::InvalidParams(format!("template: {error}"));
        let invalid_bindings = |error: String| CommandError::InvalidParams(format!("bindings: {error}"));
        let template = RuleTemplate::from_value(&params["template"]).map_err(invalid_template)?;
        let bindings = match params.get("bindings") {
            Some(value) => TemplateBindings::from_value(value).map_err(invalid_bindings)?,
            None => TemplateBindings::default(),
        };
        let options = options(params);
        let mut plan = plan_template_preview(project, target, &template, &bindings, options, UNSAVED_RULE_ID);
        let has_changes = match plan.candidate.take() {
            Some(candidate) => match self.prepare_rule_set(candidate) {
                Ok(_) => true,
                Err(error) => {
                    plan.errors.push(error.to_string());
                    plan.diff = TemplateDiff::default();
                    false
                }
            },
            None => false,
        };
        let mut report = json!({
            "project": project.id(),
            "opening": self.history_root_revision(),
            "board": target.board,
            "revision": self.revision(),
            "options": options,
            "mapping": plan.mapping,
            "rows": plan.rows,
            "diff": plan.diff,
            "unresolved": plan.unresolved,
            "errors": plan.errors,
        });
        report["acceptance"] = if plan.refused() {
            Value::Null
        } else {
            let mut digest = Sha256::new();
            digest.update(b"pcbcraft-rule-template-acceptance/1\0");
            digest.update(serde_json::to_vec(&report).map_err(|error| CommandError::InvalidParams(error.to_string()))?);
            digest.update(template.encode().map_err(invalid_template)?);
            digest.update(bindings.encode().map_err(invalid_bindings)?);
            json!(format!("{:x}", digest.finalize()))
        };
        Ok(TemplateReview {
            report,
            target,
            template,
            bindings,
            options,
            has_changes,
            created_class_slots: plan.created_class_slots,
            created_rule_slots: plan.created_rule_slots,
        })
    }

    /// Apply a previewed rule template in one undo step. Validates `expected_revision` and the
    /// preview's `acceptance` digest before allocating real UUIDs for any created net classes or
    /// scoped rules. A no-op apply adds no undo step.
    pub(crate) fn apply_rule_template(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let reviewed = self.review_rule_template(params)?;
        if reviewed.report["acceptance"].is_null() {
            return Err(CommandError::InvalidParams(reasons(&reviewed.report)));
        }
        if params.get("acceptance") != reviewed.report.get("acceptance") {
            return Err(CommandError::InvalidParams("The rule template preview changed; preview again before applying.".into()));
        }
        if !reviewed.has_changes {
            return Ok(());
        }
        let board_rule_id = crate::fresh_id()?;
        let mut created_classes = BTreeMap::new();
        for slot in reviewed.created_class_slots {
            created_classes.insert(slot, crate::fresh_id()?);
        }
        let mut created_rules = BTreeMap::new();
        for slot in reviewed.created_rule_slots {
            created_rules.insert(slot, crate::fresh_id()?);
        }
        let project = self.open_project()?;
        let candidate = build_template_candidate(
            project,
            reviewed.target,
            &reviewed.template,
            &reviewed.bindings,
            reviewed.options,
            TemplateApplyIds { board_rule_id, created_classes, created_rules },
        )
        .map_err(CommandError::InvalidParams)?;
        if let Some(candidate) = candidate {
            let prepared = self.prepare_rule_set(candidate)?;
            self.publish(prepared);
        }
        Ok(())
    }
}

/// Intermediate output of [`Session::review_rule_template`] shared by preview and apply.
struct TemplateReview {
    report: Value,
    target: crate::board::view::BoardTarget,
    template: RuleTemplate,
    bindings: TemplateBindings,
    options: Options,
    has_changes: bool,
    created_class_slots: Vec<usize>,
    created_rule_slots: Vec<usize>,
}
