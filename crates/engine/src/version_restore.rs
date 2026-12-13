//! Return the open project to an earlier version of itself, as one edit.
//!
//! The version comes from outside the session, such as a commit of the repository the project is
//! saved in. Preparing the edit compares whole projects, so hosts with a window do that on a
//! worker and publish the result afterwards.

use std::sync::Arc;

use serde_json::{Value, json};

use crate::{CommandError, Project, Session, persistence::encode_documents};

/// The edit's name in recovery records, and the command that hosts offer for it.
pub const RESTORE_VERSION: &str = "file.restore_version";

/// A checked restore of one version over one snapshot of the open project.
#[derive(Debug)]
pub struct PreparedRestore {
    source: Arc<Project>,
    /// `None` when the version already has the content of the open project.
    candidate: Option<Arc<Project>>,
}

impl PreparedRestore {
    /// Prepare `version` to replace the content of `current`. The result takes the schematic,
    /// boards, rules, parts and name of the version. It keeps where the project is stored and
    /// every number that was ever given out, so later objects cannot repeat an ID. Fails when
    /// `version` is another project or cannot be stored.
    pub fn new(current: Arc<Project>, version: &Arc<Project>) -> Result<Self, CommandError> {
        if !current.same_document(version) {
            return Err(CommandError::InvalidParams("This version belongs to another project.".into()));
        }
        let mut next = Project::clone(version);
        next.adopt_occurrence_metadata(&current);
        if let Some(layout) = &current.layout {
            let mut layout = layout.clone();
            // The folder name carries the board's ID, so another board needs its own.
            if next.board_target() != current.board_target() {
                layout.folder = None;
            }
            next.layout = Some(layout);
            next.refresh_board_folder();
        }
        next.upgraded_from = current.upgraded_from;
        let sheet = current.sheets.get(current.sheet_index).map(|sheet| sheet.sheet_id);
        next.sheet_index = next.sheets.iter().position(|candidate| Some(candidate.sheet_id) == sheet).unwrap_or(0);
        let next = Project::with_allocation_watermark(Arc::new(next), current.numeric_id_high_water);
        let next = Project::with_assembly_profile_watermarks(next, &current);
        let encode = |project: &Arc<Project>| encode_documents(project.clone()).map_err(CommandError::InvalidParams);
        let candidate = (encode(&next)? != encode(&current)?).then_some(next);
        Ok(Self { source: current, candidate })
    }

    /// Whether publishing changes the project.
    pub fn is_effectful(&self) -> bool {
        self.candidate.is_some()
    }
}

impl Session {
    /// Publish a prepared restore as one undo step and return the revision, which stays the same
    /// when there is nothing to change. `version` names the version in recovery records. Refused
    /// in a read-only session, and when the project changed after the restore was prepared.
    pub fn restore_version(&mut self, prepared: PreparedRestore, version: &str) -> Result<u64, CommandError> {
        if self.scope() != crate::SessionScope::Edit {
            return Err(CommandError::OutOfScope { command: RESTORE_VERSION });
        }
        if !self.project.as_ref().is_some_and(|project| Arc::ptr_eq(project, &prepared.source)) {
            return Err(CommandError::StaleRevision { current: self.revision() });
        }
        if let Some(candidate) = prepared.candidate {
            let highest = candidate.highest_id();
            self.publish_change(candidate, highest);
            let params: Value = json!({ "version": version });
            self.report_committed(RESTORE_VERSION, &params);
        }
        Ok(self.revision())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PLACE_RESISTOR, SessionScope};

    fn place(session: &mut Session, x_nm: i64) {
        session.apply(PLACE_RESISTOR, &json!({"x_nm":x_nm,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    }

    fn restore(session: &mut Session, version: &Arc<Project>) -> Result<u64, CommandError> {
        let prepared = PreparedRestore::new(session.snapshot().unwrap(), version)?;
        session.restore_version(prepared, "v1")
    }

    /// A restored version replaces the whole content in one undo step, new objects never reuse
    /// the numbers of the ones it removed, and restoring it again changes nothing.
    #[test]
    fn a_version_is_restored_in_one_undo_step() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Main","create_board":true})).unwrap();
        place(&mut session, 0);
        let earlier = session.snapshot().unwrap();
        let laid_out = Arc::new(earlier.with_board_folders(".").unwrap());
        session.open_snapshot(laid_out.clone());
        place(&mut session, 10_160_000);
        place(&mut session, 20_320_000);
        session.apply("project.rename", &json!({"name":"Later","expected_revision":session.revision()})).unwrap();
        let later = session.snapshot().unwrap();
        let symbols = |project: &Project| project.symbols.iter().map(|symbol| symbol.id()).collect::<std::collections::BTreeSet<_>>();
        let before = symbols(&later);

        let revision = session.revision();
        // The version from before the project had its current storage layout.
        assert!(restore(&mut session, &earlier).unwrap() > revision);
        let restored = session.snapshot().unwrap();
        assert_eq!((restored.name.as_str(), restored.symbols.len()), ("Main", 1));
        assert_eq!(restored.layout, later.layout);
        assert_eq!(restored.boards().count(), 1);

        let revision = session.revision();
        assert_eq!(restore(&mut session, &earlier).unwrap(), revision);
        session.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(encode_documents(session.snapshot().unwrap()), encode_documents(later));
        session.apply("edit.redo", &json!({})).unwrap();
        place(&mut session, 30_480_000);
        let added = symbols(session.project().unwrap());
        assert_eq!(added.intersection(&before).count(), 1, "{added:?} repeats a number of {before:?}");
    }

    /// Another project, a project that changed meanwhile and a read-only session are refused
    /// without a change.
    #[test]
    fn a_restore_that_does_not_fit_is_refused() {
        let mut other = Session::default();
        other.apply("project.new", &json!({})).unwrap();
        let mut session = Session::default();
        session.apply("project.new", &json!({})).unwrap();
        let earlier = session.snapshot().unwrap();
        place(&mut session, 0);
        assert!(restore(&mut session, &other.snapshot().unwrap()).unwrap_err().to_string().contains("another project"));

        let prepared = PreparedRestore::new(session.snapshot().unwrap(), &earlier).unwrap();
        assert!(prepared.is_effectful());
        place(&mut session, 10_160_000);
        let before = session.snapshot().unwrap();
        assert!(matches!(session.restore_version(prepared, "v1"), Err(CommandError::StaleRevision { .. })));

        let mut reader = Session::with_scope(SessionScope::ReadOnly);
        reader.open_snapshot(before.clone());
        assert!(matches!(restore(&mut reader, &earlier), Err(CommandError::OutOfScope { command: RESTORE_VERSION })));
        assert!(Arc::ptr_eq(&session.snapshot().unwrap(), &before));
    }
}
