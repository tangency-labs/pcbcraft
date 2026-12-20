//! The rule set commands: export and preview read the project, import publishes one undo step.

use super::{
    RuleSet, UNSAVED_RULE_ID,
    plan::{Options, Plan, plan},
};
use crate::{CommandError, Session};
use serde_json::{Value, json};
use uuid::Uuid;

/// Read the two switches; an omitted one is off.
fn options(params: &Value) -> Options {
    let switch = |name: &str| params.get(name).and_then(Value::as_bool).unwrap_or(false);
    Options { remove_missing: switch("remove_missing"), apply_looser_limits: switch("apply_looser_limits") }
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

    /// Answer [`super::PREVIEW`]. Edits nothing. `acceptance` is null when the import would be
    /// refused; `unresolved` and `errors` say why.
    pub(crate) fn preview_rule_set(&self, params: &Value) -> Result<Value, CommandError> {
        self.review_rule_set(params, UNSAVED_RULE_ID).map(|(_, review)| review)
    }

    /// Compare the given document with the addressed board and describe the result. The
    /// acceptance code covers this opening of the project, its revision, the document, the
    /// options and every reported row, so it fits only an import that does the same.
    fn review_rule_set(&self, params: &Value, board_rule_id: Uuid) -> Result<(Plan, Value), CommandError> {
        use sha2::{Digest, Sha256};
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let invalid = |error: String| CommandError::InvalidParams(format!("document: {error}"));
        let set = RuleSet::from_value(&params["document"]).map_err(invalid)?;
        let options = options(params);
        let plan = plan(project, target, &set, options, board_rule_id);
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
        review["acceptance"] = if plan.refusal().is_some() {
            Value::Null
        } else {
            let mut digest = Sha256::new();
            digest.update(serde_json::to_vec(&review).map_err(|error| CommandError::InvalidParams(error.to_string()))?);
            digest.update(set.encode().map_err(invalid)?);
            json!(format!("{:x}", digest.finalize()))
        };
        Ok((plan, review))
    }

    /// Apply an accepted preview as one undo step. A stale revision or acceptance code, an
    /// unresolved reference and an invalid result change nothing. An import without any change
    /// adds no undo step.
    pub(crate) fn import_rule_set(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let (plan, review) = self.review_rule_set(params, crate::fresh_id()?)?;
        if let Some(reasons) = plan.refusal() {
            return Err(CommandError::InvalidParams(reasons));
        }
        if params.get("acceptance") != review.get("acceptance") {
            return Err(CommandError::InvalidParams("The rule set preview changed; preview again before importing.".into()));
        }
        let Some(candidate) = plan.candidate else {
            return Ok(());
        };
        let prepared = self.prepare_change(candidate)?;
        // Classes and scoped rules are saved in project.json, which the board size check leaves
        // out. Check the writer's limits first, so a saved project always opens again.
        if prepared.snapshot.layout.is_some() {
            crate::persistence::check_documents_size(prepared.snapshot.clone()).map_err(CommandError::InvalidParams)?;
        }
        self.publish(prepared);
        Ok(())
    }
}
