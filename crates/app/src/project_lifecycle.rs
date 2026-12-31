//! Explicit project lifecycle inspection and adoption; nothing is fetched or applied on a canvas frame.

use crate::{Dialog, PcbApp};
use pcbcraft_chrome::{controls, shell};
use pcbcraft_engine::{
    Project, Session,
    library::sources::lifecycle::{self, AdoptionJob, Assertion, OnPlace, PlacedRevisionState, PlacementReport, Policy, PreparedAdoption},
};
use serde_json::{Value, json};
use std::sync::Arc;

const REPORT_ROWS_PER_FRAME: usize = 64;

/// Format the project's adopted disposition and raw publisher state ID for a placed finding.
fn row_status(project: &Project, row: &PlacedRevisionState) -> String {
    match project.lifecycle().disposition(&row.revision) {
        Some(disposition) => format!("{disposition:?} (state: {})", row.state),
        None => format!("state: {}", row.state),
    }
}

/// Format one placed-revision finding for the Properties panel.
pub(super) fn property_finding(project: &Project, row: &PlacedRevisionState) -> String {
    format!("{:?} · {:?}: {}", row.severity, row.revision.kind, row_status(project, row))
}

/// Format one placed-revision finding row for the Project Lifecycle dialog list.
fn dialog_finding(project: &Project, row: &PlacedRevisionState) -> String {
    let key = &row.revision;
    let status = row_status(project, row);
    format!("{:?} · {}: {} / {:?} {} r{} — {status}", row.severity, row.reference, key.library, key.kind, key.id, key.revision)
}

/// Format one or more warning-level placement findings into a single schematic status-bar notice.
pub(super) fn placement_notice(project: &Project, findings: &[PlacedRevisionState]) -> String {
    let details = findings
        .iter()
        .map(|row| {
            let status = row_status(project, row);
            format!("{}: {} / {} r{} — {status}", row.reference, row.revision.library, row.revision.id, row.revision.revision)
        })
        .collect::<Vec<_>>()
        .join("; ");
    format!("Lifecycle warning · {details}")
}

#[derive(Debug)]
pub(super) struct View {
    revision: u64,
    source: Arc<Project>,
    policies: Vec<Arc<Policy>>,
    selected_policy: usize,
    pending: Option<Pending>,
    #[cfg(test)]
    report_visits: usize,
    #[cfg(test)]
    adoption_steps: usize,
    #[cfg(test)]
    adoption_step_work: Vec<(usize, usize)>,
    assessments: usize,
    warnings: Vec<String>,
    library: String,
    assertion: String,
    assertion_revision: String,
    draft: Option<Draft>,
    error: Option<String>,
}

#[derive(Debug)]
enum Pending {
    Report(PlacementReport, Vec<String>),
    Adopt(Adoption),
}

/// Native validation runs entirely on a worker. Web and the deterministic editor harness
/// advance the same engine job incrementally; all publication stays with the editor.
#[derive(Debug)]
enum Adoption {
    #[cfg(any(target_arch = "wasm32", test))]
    Incremental(Box<AdoptionJob>),
    #[cfg(all(not(target_arch = "wasm32"), not(test)))]
    Native(native::Adoption),
}

impl Adoption {
    /// Retain a single task, without running any storage work in the action handler.
    fn start(job: AdoptionJob, ctx: &egui::Context) -> Result<Self, String> {
        #[cfg(any(target_arch = "wasm32", test))]
        {
            let _ = ctx;
            Ok(Self::Incremental(Box::new(job)))
        }
        #[cfg(all(not(target_arch = "wasm32"), not(test)))]
        Ok(Self::Native(native::Adoption::start(job, ctx.clone())?))
    }

    /// Advance one incremental batch or receive a completed worker result without blocking.
    fn step(&mut self) -> Result<Option<PreparedAdoption>, String> {
        match self {
            #[cfg(any(target_arch = "wasm32", test))]
            Self::Incremental(job) => job.step().map_err(|error| error.to_string()),
            #[cfg(all(not(target_arch = "wasm32"), not(test)))]
            Self::Native(job) => job.poll(),
        }
    }

    /// Lifecycle `(records, policy_states)` serialized during the most recent incremental step.
    #[cfg(test)]
    fn last_step_lifecycle_work(&self) -> (usize, usize) {
        match self {
            Self::Incremental(job) => job.last_step_lifecycle_work(),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod native;

#[derive(Debug)]
struct Draft {
    assertion: Assertion,
    digest: String,
    policy: Option<Policy>,
}

impl View {
    /// Capture immutable inputs without building findings or serializing a project report.
    fn start_report(session: &Session) -> Result<Self, String> {
        let source = session.snapshot().ok_or("No project is open.")?;
        let lifecycle = source.lifecycle();
        Ok(Self {
            revision: session.revision(),
            policies: lifecycle.policies().cloned().collect(),
            selected_policy: 0,
            assessments: lifecycle.assessment_count(),
            pending: Some(Pending::Report(PlacementReport::new(source.clone()), Vec::new())),
            source,
            warnings: Vec::new(),
            #[cfg(test)]
            report_visits: 0,
            #[cfg(test)]
            adoption_steps: 0,
            #[cfg(test)]
            adoption_step_work: Vec::new(),
            library: String::new(),
            assertion: String::new(),
            assertion_revision: "1".into(),
            draft: None,
            error: None,
        })
    }

    /// Reject same-revision snapshot replacement as well as any authored edit.
    fn current(&self, session: &Session) -> bool {
        self.revision == session.revision() && session.snapshot().is_some_and(|source| Arc::ptr_eq(&self.source, &source))
    }

    /// Inspect one immutable publisher record only while this view's input is current.
    fn lookup(&mut self, session: &mut Session) -> Result<(), String> {
        self.draft = None;
        if !self.current(session) {
            return Err("The project changed. Refresh before inspecting an assertion.".into());
        }
        let revision: u32 = self.assertion_revision.trim().parse().map_err(|_| "Enter an exact assertion revision number.".to_owned())?;
        let params = json!({"library":self.library.trim(), "assertion":self.assertion.trim(), "assertion_revision":revision});
        let report = session.execute(lifecycle::LOOKUP, &params).map_err(|error| error.to_string())?;
        let assertion: Assertion = serde_json::from_value(report["assertion"].clone()).map_err(|error| error.to_string())?;
        let digest = report["digest"].as_str().ok_or("Assertion lookup returned no digest.")?.to_owned();
        let standard = Policy::standard();
        let policy = self
            .policies
            .iter()
            .find(|p| p.scheme == assertion.scheme)
            .map(|p| (**p).clone())
            .or_else(|| (standard.scheme == assertion.scheme).then_some(standard));
        self.draft = Some(Draft { assertion, digest, policy });
        Ok(())
    }

    /// Bind the proposed mapping to the inspected assertion digest and draft revision.
    fn adopt_params(&self) -> Option<Value> {
        let draft = self.draft.as_ref()?;
        let address = &draft.assertion.address;
        let mut params = json!({"library":address.library, "assertion":address.id, "assertion_revision":address.revision,
            "digest":draft.digest, "expected_revision":self.revision});
        if let Some(policy) = &draft.policy {
            params["policy"] = json!(policy);
        }
        Some(params)
    }

    /// Advance a bounded report or collect adoption validation. Only a current, complete result
    /// is installed. Dropping the dialog, Refresh, or an obsolete snapshot discards the candidate.
    fn advance(&mut self, session: &mut Session) -> Result<bool, String> {
        let Some(pending) = self.pending.take() else { return Ok(false) };
        if !self.current(session) {
            return Err("The project changed; pending lifecycle work was discarded.".into());
        }
        match pending {
            Pending::Report(mut report, mut warnings) => {
                let source = &self.source;
                let (_visits, done) = report.step(REPORT_ROWS_PER_FRAME, |row| warnings.push(dialog_finding(source, &row)));
                #[cfg(test)]
                {
                    self.report_visits += _visits;
                }
                if done {
                    self.warnings = warnings;
                    Ok(true)
                } else {
                    self.pending = Some(Pending::Report(report, warnings));
                    Ok(false)
                }
            }
            Pending::Adopt(mut job) => {
                #[cfg(test)]
                {
                    self.adoption_steps += 1;
                }
                let result = job.step();
                #[cfg(test)]
                {
                    self.adoption_step_work.push(job.last_step_lifecycle_work());
                }
                if let Some(prepared) = result? {
                    session.commit_lifecycle_adoption(prepared).map_err(|error| error.to_string())?;
                    #[cfg(test)]
                    let previous_work = std::mem::take(&mut self.adoption_step_work);
                    *self = Self::start_report(session)?;
                    #[cfg(test)]
                    {
                        self.adoption_step_work = previous_work;
                    }
                    Ok(true)
                } else {
                    self.pending = Some(Pending::Adopt(job));
                    Ok(false)
                }
            }
        }
    }
}

impl PcbApp {
    /// Open the lifecycle dialog with a pending report that can be cancelled by closing it.
    pub(super) fn open_project_lifecycle(&mut self) {
        match View::start_report(&self.session) {
            Ok(view) => self.dialog = Dialog::ProjectLifecycle(Box::new(view)),
            Err(error) => self.message = Some(error),
        }
    }

    /// Dispatch explicit dialog actions before advancing a job so Close and Refresh win over results.
    pub(super) fn project_lifecycle_dialog(&mut self, ctx: &egui::Context, mut view: View) {
        let stale = !view.current(&self.session);
        let busy = view.pending.is_some();
        let can_adopt = !stale && !busy && self.session.available(lifecycle::ADOPT);
        let (mut close, mut refresh, mut lookup, mut adopt) = (false, false, false, false);
        let dismissed = shell::dialog_width(ctx, "project_lifecycle", "Project lifecycle", 480.0, |ui| {
            match &view.pending {
                Some(Pending::Report(..)) => {
                    ui.label("Building lifecycle findings…");
                }
                Some(Pending::Adopt(_)) => {
                    ui.label("Validating lifecycle adoption…");
                }
                None => {
                    ui.label(format!("{} adopted assessment(s) · {} lifecycle finding(s)", view.assessments, view.warnings.len()));
                }
            }
            if stale {
                ui.label("The project changed. Refresh this report before adopting.");
            }
            let row_height = ui.text_style_height(&egui::TextStyle::Body);
            egui::ScrollArea::vertical().max_height(150.0).id_salt("lifecycle_warnings").show_rows(
                ui,
                row_height,
                view.warnings.len(),
                |ui, rows| {
                    for row in &view.warnings[rows] {
                        ui.add(egui::Label::new(row.as_str()).truncate()).on_hover_text(row.as_str());
                    }
                },
            );
            ui.collapsing("Current policy mappings", |ui| {
                if view.policies.is_empty() {
                    ui.label("No project lifecycle policies.");
                }
                if let Some(policy) = view.policies.get(view.selected_policy) {
                    let title = |policy: &Policy| format!("{} / {} r{}", policy.scheme.library, policy.scheme.id, policy.scheme.revision);
                    egui::ComboBox::from_id_salt("lifecycle_scheme").selected_text(title(policy)).show_ui(ui, |ui| {
                        for (index, policy) in view.policies.iter().enumerate() {
                            ui.selectable_value(&mut view.selected_policy, index, title(policy));
                        }
                    });
                    egui::ScrollArea::vertical().max_height(120.0).id_salt("lifecycle_policies").show_rows(
                        ui,
                        row_height,
                        policy.states.len(),
                        |ui, rows| {
                            for state in &policy.states[rows] {
                                let label = format!("{} ({}) — {:?}; on place: {:?}", state.label, state.id, state.disposition, state.on_place);
                                ui.add(egui::Label::new(label.as_str()).truncate()).on_hover_text(label);
                            }
                        },
                    );
                }
            });
            ui.separator();
            ui.label("Inspect an exact assertion from a loaded library before adopting it or changing its placement policy.");
            ui.horizontal(|ui| {
                let changed = ui
                    .add_enabled(!busy, egui::TextEdit::singleline(&mut view.library).hint_text("Publishing library").desired_width(140.0))
                    .changed()
                    | ui.add_enabled(!busy, egui::TextEdit::singleline(&mut view.assertion).hint_text("Assertion ID").desired_width(140.0)).changed()
                    | ui.add_enabled(!busy, egui::TextEdit::singleline(&mut view.assertion_revision).hint_text("Revision").desired_width(48.0))
                        .changed();
                if changed {
                    view.draft = None;
                    view.error = None;
                }
                lookup = ui.add_enabled(!stale && !busy, egui::Button::new("Inspect")).clicked();
            });
            if let Some(draft) = &mut view.draft {
                let status = match draft.policy.as_ref().and_then(|policy| policy.disposition(&draft.assertion.state)) {
                    Some(disposition) => format!("{disposition:?} (state: {})", draft.assertion.state),
                    None => format!("unmapped (state: {})", draft.assertion.state),
                };
                let target = &draft.assertion.target;
                let target = format!("{} / {:?} {} r{} — {status}", target.library, target.kind, target.id, target.revision);
                ui.add(egui::Label::new(target.as_str()).truncate()).on_hover_text(target.as_str());
                ui.add(egui::Label::new(draft.assertion.reason.as_str()).truncate()).on_hover_text(draft.assertion.reason.as_str());
                if let Some(policy) = &mut draft.policy {
                    ui.label("Placement actions apply to all assessments of this exact scheme revision.");
                    egui::ScrollArea::vertical().max_height(120.0).id_salt("lifecycle_draft_policy").show_rows(
                        ui,
                        row_height,
                        policy.states.len(),
                        |ui, rows| {
                            for state in &mut policy.states[rows] {
                                if matches!(state.disposition, lifecycle::Disposition::Draft | lifecycle::Disposition::Released) {
                                    ui.label(format!("{} ({}) · no placement warning", state.label, state.id));
                                    continue;
                                }
                                let label = format!("Warn when placing: {} ({})", state.label, state.id);
                                let mut warn = state.on_place == OnPlace::Warn;
                                if ui.add_enabled(can_adopt, egui::Checkbox::new(&mut warn, label.as_str())).on_hover_text(label).changed() {
                                    state.on_place = if warn { OnPlace::Warn } else { OnPlace::Allow };
                                }
                            }
                        },
                    );
                } else {
                    ui.label("No mapping for this scheme. Adoption records the assertion without a placement warning.");
                }
                adopt = ui.add_enabled(can_adopt, egui::Button::new("Adopt assertion and placement policy")).clicked();
            }
            if let Some(error) = &view.error {
                ui.label(shell::error(error));
            }
            ui.horizontal(|ui| {
                refresh = controls::button(ui, "Refresh").clicked();
                close = controls::named_button(ui, true, "Close", crate::dialog_target!("project_lifecycle", "close")).clicked();
            });
        });
        if dismissed || close {
            return;
        }
        if lookup {
            view.error = view.lookup(&mut self.session).err();
        }
        if refresh {
            match View::start_report(&self.session) {
                Ok(updated) => view = updated,
                Err(error) => {
                    view.pending = None;
                    view.error = Some(error);
                }
            }
        } else if adopt && let Some(params) = view.adopt_params() {
            #[cfg(test)]
            view.adoption_step_work.clear();
            view.error =
                match self.session.prepare_lifecycle_adoption(params).map_err(|error| error.to_string()).and_then(|job| Adoption::start(job, ctx)) {
                    Ok(job) => {
                        view.pending = Some(Pending::Adopt(job));
                        None
                    }
                    Err(error) => Some(error),
                };
            ctx.request_repaint();
        } else if ctx.current_pass_index() == 0 {
            let before = self.session.revision();
            let adopting = matches!(view.pending, Some(Pending::Adopt(_)));
            match view.advance(&mut self.session) {
                Ok(true) => {
                    if adopting {
                        self.message = None;
                    }
                    ctx.request_repaint();
                }
                Ok(false) => {}
                Err(error) => {
                    view.error = Some(error);
                    ctx.request_repaint();
                }
            }
            if self.session.revision() != before {
                self.message = None;
                self.file_notice = None;
                self.placement_notice = None;
                self.views.sync(&self.session);
            }
        }
        match &view.pending {
            Some(Pending::Report(..)) => ctx.request_repaint(),
            #[cfg(any(target_arch = "wasm32", test))]
            Some(Pending::Adopt(Adoption::Incremental(_))) => ctx.request_repaint(),
            _ => {}
        }
        self.dialog = Dialog::ProjectLifecycle(Box::new(view));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        parts_browser::Placement,
        tests::{click, click_canvas_at, harness, queue_click},
    };
    use egui_kittest::kittest::Queryable;
    use pcbcraft_engine::{
        authoring::{
            Item, Kind,
            publishing::{new_library, prepare},
        },
        library::{
            parts::{PartDefinition, Reference},
            sources::{
                Key, Kind as NativeKind, LOAD,
                lifecycle::{Provenance, State},
                part_digest,
            },
        },
        part_instances::{PLACE_PART, Selection},
        persistence::{ENTRY_POINT, decode_documents, encode_documents},
        schematic::SymbolDefinition,
    };

    /// Load two exact authoring assertions and the generic part/symbol they assess.
    pub(super) fn fixture(app: &mut PcbApp) -> (Arc<SymbolDefinition>, Selection, Assertion, Assertion) {
        let manifest = new_library("lifecycle-demo", "Lifecycle demo", "MIT OR Apache-2.0").unwrap();
        let native = prepare(Arc::new(Item::new(Kind::Symbol).unwrap()), &manifest, 0, None, false).unwrap();
        let symbol = native.item().symbol().unwrap();
        let part = PartDefinition::read(
            &json!({"format":"pcbcraft-part/1","library":symbol.library,"id":"test-part","revision":1,
            "name":"Test part","license":"MIT OR Apache-2.0","source":{"kind":"original","reference":"Lifecycle demo","locator":"Synthetic fixture"},
            "symbol":{"library":symbol.library,"id":symbol.id,"revision":symbol.revision()},"packages":{}})
            .to_string(),
        )
        .unwrap();
        let assertion = Assertion {
            format: lifecycle::FORMAT.into(),
            address: Reference { library: symbol.library.clone(), id: "drawing-review".into(), revision: 1 },
            target: Key { library: symbol.library.clone(), kind: NativeKind::Symbol, id: symbol.id.clone(), revision: symbol.revision() },
            scheme: Policy::standard().scheme,
            state: "obsolete".into(),
            reason: "Superseded drawing".into(),
            provenance: Provenance { publisher: "Lifecycle demo".into() },
        };
        let mut on_part = assertion.clone();
        on_part.address.id = "part-review".into();
        on_part.target.kind = NativeKind::Part;
        on_part.target.id = part.id.clone();
        on_part.target.revision = part.revision;
        let mut docs = native.documents().clone();
        docs.insert("library.json".into(), manifest);
        docs.insert("parts/test-part.json".into(), part.encode().unwrap());
        docs.insert("lifecycle-assertions/drawing-review.r1.json".into(), assertion.encode().unwrap());
        docs.insert("lifecycle-assertions/part-review.r1.json".into(), on_part.encode().unwrap());
        app.session.execute(LOAD, &json!({"source":"lifecycle-demo","documents":docs})).unwrap();
        let definition = app.session.libraries().symbol(&symbol.library, &symbol.id, symbol.revision()).unwrap();
        let selection = Selection {
            resolved: Arc::new(app.session.libraries().resolve_part(&part.reference()).unwrap().clone()),
            package: None,
            manufacturer: None,
            requirements: Default::default(),
        };
        (definition, selection, assertion, on_part)
    }

    /// Borrow the open Project Lifecycle dialog state, panicking if another dialog is active.
    fn view<'a>(h: &'a egui_kittest::Harness<'_, PcbApp>) -> &'a View {
        let Dialog::ProjectLifecycle(view) = &h.state().dialog else { panic!("lifecycle action did not open") };
        view
    }

    /// Open the Project Lifecycle dialog through the File menu.
    fn open(h: &mut egui_kittest::Harness<'_, PcbApp>) {
        click(h, "File");
        queue_click(h, "Project Lifecycle…");
        h.step();
    }

    /// Step the harness until the active Project Lifecycle job completes, panicking on error or timeout.
    fn finish(h: &mut egui_kittest::Harness<'_, PcbApp>) {
        for _ in 0..300 {
            if view(h).pending.is_none() {
                assert!(view(h).error.is_none(), "{:?}", view(h).error);
                h.run();
                return;
            }
            h.step();
        }
        panic!("bounded lifecycle job did not complete");
    }

    /// Fill the fixture assertion identity into the open Project Lifecycle dialog and click Inspect.
    fn inspect(h: &mut egui_kittest::Harness<'_, PcbApp>) {
        let Dialog::ProjectLifecycle(view) = &mut h.state_mut().dialog else { panic!("lifecycle action did not open") };
        view.library = "lifecycle-demo".into();
        view.assertion = "drawing-review".into();
        h.run();
        click(h, "Inspect");
    }

    /// Reach the editor policy and warning list from File, adopt through the shared command,
    /// and place both a catalog symbol and generic part using the ordinary canvas tool.
    #[test]
    fn editor_lifecycle_policy_and_canvas_placement() {
        let mut h = harness();
        click(&mut h, "File");
        click(&mut h, "New Project");
        h.state_mut().session.apply("project.new", &json!({"create_board":true})).unwrap();
        h.run();
        let (definition, selection, _, _) = fixture(h.state_mut());
        let focus_assertion = |h: &mut egui_kittest::Harness<'_, PcbApp>, disable_warning: bool| {
            open(h);
            finish(h);
            inspect(h);
            if disable_warning {
                click(h, "Warn when placing: Obsolete (obsolete)");
            }
            queue_click(h, "Adopt assertion and placement policy");
            h.step();
            finish(h);
        };
        h.state_mut().message = Some("Previous command error".into());
        h.state_mut().file_notice = Some("Project saved".into());
        focus_assertion(&mut h, false);
        assert!(h.state().message.is_none(), "successful adoption must clear a previous command error");
        assert!(h.state().file_notice.is_none(), "successful adoption must clear a stale file notice");
        h.get_by_label("1 adopted assessment(s) · 0 lifecycle finding(s)");
        click(&mut h, "Close");

        for (index, part) in [None, Some(selection)].into_iter().enumerate() {
            let app = h.state_mut();
            app.parts.set_repeat(true);
            let mut placement = Placement::new(definition.clone());
            placement.part = part;
            app.begin_template(placement);
            h.run();
            let point = h.get_by_label("Schematic canvas").rect().center() + egui::vec2(index as f32 * 80.0, 0.0);
            click_canvas_at(&mut h, point);
            let app = h.state();
            assert!(app.message.is_none());
            assert!(app.views.active.schematic.tool.is_some(), "an advisory must not stop repeated placement");
            assert_eq!(app.session.project().unwrap().components().count(), index + 1);
            let (revision, view, notice) = app.placement_notice.as_ref().unwrap();
            assert_eq!(*revision, app.session.revision());
            assert_eq!(*view, app.views.active.id());
            assert!(notice.contains("Lifecycle warning") && notice.contains("obsolete"));
            h.get_by_label(notice.as_str());
        }
        // Workspace navigation and a PCB tool neither edit the project nor suppress PCB status.
        let (revision, view, notice) = h.state().placement_notice.clone().unwrap();
        click(&mut h, "Choose workspace");
        click(&mut h, "PCB Layout");
        h.get_by_label("PCB canvas");
        assert!(h.query_by_label(notice.as_str()).is_none());
        click(&mut h, "Analyze");
        click(&mut h, "Measure distance");
        h.get_by_label("Measure · Click a start point, then an end point · Esc clears");
        assert!(h.query_by_label(notice.as_str()).is_none());
        assert_eq!(h.state().session.revision(), revision);
        assert_eq!(h.state().placement_notice.as_ref(), Some(&(revision, view, notice)));
        click(&mut h, "Choose workspace");
        click(&mut h, "Schematic");

        // Changing the policy back to Allow empties the historical warning list and keeps new
        // placements silent; the list itself was populated from the same two canvas edits.
        open(&mut h);
        finish(&mut h);
        h.get_by_label("1 adopted assessment(s) · 2 lifecycle finding(s)");
        click(&mut h, "Close");
        focus_assertion(&mut h, true);
        h.get_by_label("1 adopted assessment(s) · 0 lifecycle finding(s)");
        click(&mut h, "Close");
        h.state_mut().begin_template(Placement::new(definition));
        h.run();
        let point = h.get_by_label("Schematic canvas").rect().center() + egui::vec2(160.0, 0.0);
        click_canvas_at(&mut h, point);
        assert!(h.state().message.is_none());
        assert!(h.state().placement_notice.is_none());
        assert_eq!(h.state().session.project().unwrap().components().count(), 3);
    }

    /// Expand one command-generated generic placement to the one-sheet limit using its real
    /// native records. Copying the templates preserves pinned definitions and selected part.
    fn expand_fixture(session: &mut Session, count: u64) {
        let mut docs = encode_documents(session.snapshot().unwrap()).unwrap();
        let mut entry: Value = serde_json::from_slice(&docs[ENTRY_POINT]).unwrap();
        let sheet_path = entry["sheets"][0]["file"].as_str().unwrap().to_owned();
        let mut sheet: Value = serde_json::from_slice(&docs[&sheet_path]).unwrap();
        let component = entry["components"][0].clone();
        let drawing = sheet["symbols"][0].clone();
        let prefix = component["reference"].as_str().unwrap().trim_end_matches(|c: char| c.is_ascii_digit());
        let mut components = Vec::new();
        let mut drawings = Vec::new();
        for index in 0..count {
            let id = index + 10;
            let mut part = component.clone();
            part["id"] = json!(id);
            part["reference_number"] = json!(index + 1);
            part["reference"] = json!(format!("{prefix}{}", index + 1));
            components.push(part);
            let mut symbol = drawing.clone();
            symbol["id"] = json!(id);
            symbol["component"] = json!(id);
            symbol["x_nm"] = json!((index % 64) * 10_160_000);
            symbol["y_nm"] = json!((index / 64) * 10_160_000);
            drawings.push(symbol);
        }
        entry["components"] = json!(components);
        entry["numeric_id_high_water"] = json!(count + 9);
        sheet["symbols"] = json!(drawings);
        docs.insert(ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
        docs.insert(sheet_path, serde_json::to_vec(&sheet).unwrap());
        session.open_snapshot(decode_documents(&docs).unwrap());
    }

    /// Open, replace and cancel a full-size report; cancel or invalidate an adoption after work
    /// starts, then complete one real adoption and inspect the single Undo step.
    #[test]
    fn editor_lifecycle_batches_report_and_adoption_at_scale() {
        const PARTS: usize = 4096;
        let mut h = harness();
        click(&mut h, "File");
        click(&mut h, "New Project");
        let app = h.state_mut();
        app.session.apply("project.new", &json!({"create_board":true})).unwrap();
        let (_, selection, drawing, generic) = fixture(app);
        let mut policy = Policy::standard();
        let obsolete = policy.states.pop().unwrap();
        policy.states.extend((0..63 - policy.states.len()).map(|i| State { id: format!("state-{i}"), ..obsolete.clone() }));
        policy.states.push(State { on_place: OnPlace::Warn, ..obsolete });
        for pin in [drawing, generic] {
            app.session
                .execute(
                    lifecycle::ADOPT,
                    &json!({"library":pin.address.library,"assertion":pin.address.id,
                "assertion_revision":pin.address.revision,"digest":pin.digest().unwrap(),"policy":policy,"expected_revision":app.session.revision()}),
                )
                .unwrap();
        }
        let part = &selection.resolved.definition;
        app.session
            .execute(
                PLACE_PART,
                &json!({"library":part.library,"definition":part.id,"definition_revision":part.revision,
            "definition_digest":part_digest(&selection.resolved), "x_nm":0,"y_nm":0,"expected_revision":app.session.revision()}),
            )
            .unwrap();
        expand_fixture(&mut app.session, PARTS as u64);
        h.run();
        click(&mut h, "Choose workspace");
        click(&mut h, "PCB Layout");

        open(&mut h);
        assert!(view(&h).warnings.is_empty());
        assert!(view(&h).report_visits <= REPORT_ROWS_PER_FRAME);
        let visits = view(&h).report_visits;
        h.step();
        assert_eq!(view(&h).report_visits, visits + REPORT_ROWS_PER_FRAME);
        queue_click(&mut h, "Refresh");
        h.step();
        assert!(view(&h).report_visits <= REPORT_ROWS_PER_FRAME);
        assert!(view(&h).warnings.is_empty());
        let snapshot = h.state().session.snapshot().unwrap();
        let revision = h.state().session.revision();
        click(&mut h, "Close");
        h.run();
        assert!(matches!(h.state().dialog, Dialog::None));
        assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));

        open(&mut h);
        finish(&mut h);
        assert_eq!(view(&h).report_visits, PARTS);
        assert_eq!(view(&h).warnings.len(), PARTS * 2);
        assert!(view(&h).warnings[0].contains("test-part"));
        let change_policy = |h: &mut egui_kittest::Harness<'_, PcbApp>| {
            inspect(h);
            // Set the off-screen 64th mapping, then click the real adoption action. The ordinary
            // checkbox path is exercised separately in the four-state editor test.
            let Dialog::ProjectLifecycle(open_view) = &mut h.state_mut().dialog else { panic!("expected lifecycle dialog") };
            open_view.draft.as_mut().unwrap().policy.as_mut().unwrap().states[63].on_place = OnPlace::Allow;
            queue_click(h, "Adopt assertion and placement policy");
            h.step();
            assert!(matches!(&view(h).pending, Some(Pending::Adopt(_))));
            assert!(view(h).adoption_steps <= 1);
        };
        change_policy(&mut h);
        assert_eq!(h.state().session.revision(), revision);
        assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
        h.step();
        assert!(matches!(&view(&h).pending, Some(Pending::Adopt(_))));
        click(&mut h, "Close");
        h.run();
        assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
        assert_eq!(h.state().session.revision(), revision);
        assert!(!h.state().session.available("edit.undo"));

        // Force a revision change outside the modal to ensure the publish guard stands alone.
        open(&mut h);
        finish(&mut h);
        change_policy(&mut h);
        h.state_mut().session.apply("project.rename", &json!({"name":"Newer revision"})).unwrap();
        let renamed = h.state().session.snapshot().unwrap();
        h.run();
        assert!(view(&h).pending.is_none());
        assert!(view(&h).error.as_deref().is_some_and(|e| e.contains("discarded")));
        assert!(Arc::ptr_eq(&renamed, &h.state().session.snapshot().unwrap()));
        queue_click(&mut h, "Refresh");
        h.step();
        finish(&mut h);
        change_policy(&mut h);
        finish(&mut h);
        assert!(view(&h).warnings.is_empty());
        assert_eq!(view(&h).report_visits, 0, "allow-only report must not visit components");
        click(&mut h, "Close");
        h.state_mut().session.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&renamed, &h.state().session.snapshot().unwrap()));
    }

    /// Immediately after a warned schematic placement, the advisory remains visible (including
    /// while Repeat placement stays armed, and beside the hint of a selection made before the
    /// placement), but yields/clears at the same revision on Escape, starting another schematic
    /// tool, selecting schematic items, pasting, or running a file job.
    #[test]
    fn editor_placement_notice_yields_to_same_revision_schematic_tools_and_escape() {
        let mut h = harness();
        click(&mut h, "File");
        click(&mut h, "New Project");
        let (definition, _, drawing, _) = fixture(h.state_mut());
        let mut policy = Policy::standard();
        for state in &mut policy.states {
            if state.id == "obsolete" {
                state.on_place = OnPlace::Warn;
            }
        }
        let rev = h.state().session.revision();
        h.state_mut()
            .session
            .execute(
                lifecycle::ADOPT,
                &json!({
                    "library": drawing.address.library,
                    "assertion": drawing.address.id,
                    "assertion_revision": drawing.address.revision,
                    "digest": drawing.digest().unwrap(),
                    "policy": policy,
                    "expected_revision": rev,
                }),
            )
            .unwrap();
        h.run();

        let place_warned = |h: &mut egui_kittest::Harness<'_, PcbApp>, repeat: bool, offset_x: f32| -> (u64, String) {
            let app = h.state_mut();
            app.parts.set_repeat(repeat);
            app.begin_template(Placement::new(definition.clone()));
            h.run();
            let point = h.get_by_label("Schematic canvas").rect().center() + egui::vec2(offset_x, 0.0);
            click_canvas_at(h, point);
            let app = h.state();
            assert!(app.message.is_none());
            assert_eq!(matches!(app.views.active.schematic.tool, Some(crate::Tool::PlaceSymbol { .. })), repeat);
            let (revision, _, notice) = app.placement_notice.clone().expect("warned placement must set placement_notice");
            assert_eq!(revision, app.session.revision());
            h.get_by_label(notice.as_str());
            (revision, notice)
        };

        // 0. Another detached window holding a Wire tool must not clear the owning view's
        //    placement notice, in either direction (including when root paints before detached).
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (rev, notice) = place_warned(&mut h, true, -240.0);
            let main_view = h.state().views.active.id();
            let detached_host = h.state_mut().views.open_window(main_view).unwrap();
            let detached_view = h.state().views.hosts[&detached_host].focused;
            h.state_mut().views.bind(detached_view);
            h.state_mut().begin_wire();
            assert_eq!(h.state().placement_notice.as_ref(), Some(&(rev, main_view, notice.clone())));
            h.state_mut().select(pcbcraft_engine::selection::Selection::default());
            assert_eq!(h.state().placement_notice.as_ref(), Some(&(rev, main_view, notice.clone())));
            h.state_mut().views.bind(main_view);
            h.run();
            assert_eq!(h.state().session.revision(), rev);
            assert_eq!(h.state().placement_notice.as_ref(), Some(&(rev, main_view, notice.clone())));
            h.get_by_label(notice.as_str());

            // Reverse: detached owns the notice while root holds Wire; root paints first and must not clear it.
            h.state_mut().views.bind(detached_view);
            h.state_mut().views.active.schematic.tool = None;
            h.state_mut().views.bind(main_view);
            h.state_mut().views.active.schematic.tool = Some(crate::Tool::Wire { revision: rev, start: None });
            h.state_mut().placement_notice = Some((rev, detached_view, notice.clone()));
            h.run();
            assert_eq!(h.state().session.revision(), rev);
            assert_eq!(h.state().placement_notice.as_ref(), Some(&(rev, detached_view, notice.clone())));

            // An idle non-owning schematic window must not display another view's placement notice:
            // only the owning detached window renders it while open, and closing that host leaves
            // the idle main window without the advisory.
            h.state_mut().views.active.schematic.tool = None;
            h.run();
            assert_eq!(h.state().placement_notice.as_ref(), Some(&(rev, detached_view, notice.clone())));
            assert_eq!(h.query_all_by_label(notice.as_str()).count(), 1);

            h.state_mut().views.close_host(detached_host);
            h.run();
            assert!(h.query_by_label(notice.as_str()).is_none());
        }

        // 1. Repeat placement shows the advisory while keeping Tool::PlaceSymbol armed, and
        //    pressing W (Wire) at the same revision clears it and shows the Wire tool hint.
        let (rev, notice) = place_warned(&mut h, true, -200.0);
        h.key_press(egui::Key::W);
        h.run();
        assert_eq!(h.state().session.revision(), rev);
        assert!(matches!(h.state().views.active.schematic.tool, Some(crate::Tool::Wire { start: None, .. })));
        assert!(h.state().placement_notice.is_none());
        h.get_by_label("Wire · Click a start point");
        assert!(h.query_by_label(notice.as_str()).is_none());
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(h.state().views.active.schematic.tool.is_none());
        assert!(h.query_by_label(notice.as_str()).is_none());

        // 2. Escape dismisses the advisory both while Repeat PlaceSymbol is active and when idle.
        let (rev, notice) = place_warned(&mut h, true, -120.0);
        h.key_press(egui::Key::Escape);
        h.run();
        assert_eq!(h.state().session.revision(), rev);
        assert!(h.state().views.active.schematic.tool.is_none());
        assert!(h.state().placement_notice.is_none());
        assert!(h.query_by_label(notice.as_str()).is_none());

        let (rev, notice) = place_warned(&mut h, false, -40.0);
        h.key_press(egui::Key::Escape);
        h.run();
        assert_eq!(h.state().session.revision(), rev);
        assert!(h.state().placement_notice.is_none());
        assert!(h.query_by_label(notice.as_str()).is_none());

        // 3. Selecting a placed symbol at the same revision shows selection status instead of the notice.
        let (rev, notice) = place_warned(&mut h, false, 40.0);
        let (symbol_id, reference) = {
            let project = h.state().session.project().unwrap();
            let symbol = project.symbols().last().unwrap();
            (symbol.id(), project.reference(symbol))
        };
        h.state_mut().select(pcbcraft_engine::selection::Selection::one_symbol(symbol_id));
        h.run();
        assert_eq!(h.state().session.revision(), rev);
        assert!(h.state().placement_notice.is_none());
        h.get_by_label(format!("{reference} selected · R rotate · E edit fields · Del delete").as_str());
        assert!(h.query_by_label(notice.as_str()).is_none());

        // Capture portable clipboard text from the selected symbol, then verify same-revision Paste.
        h.event(egui::Event::Copy);
        h.step();
        let copied = h
            .output()
            .platform_output
            .commands
            .iter()
            .find_map(|command| match command {
                egui::OutputCommand::CopyText(text) => Some(text.clone()),
                _ => None,
            })
            .expect("copying the selected symbol must emit clipboard text");
        h.state_mut().select(pcbcraft_engine::selection::Selection::default());
        h.run();

        let (rev, notice) = place_warned(&mut h, false, 120.0);
        h.event(egui::Event::Paste(copied));
        h.run();
        assert_eq!(h.state().session.revision(), rev);
        assert!(h.state().views.active.schematic.clipboard.active());
        assert!(h.state().placement_notice.is_none());
        h.get_by_label("Paste · Click to place · R rotate · Esc cancel");
        assert!(h.query_by_label(notice.as_str()).is_none());
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(!h.state().views.active.schematic.clipboard.active());

        // A selection made before the placement neither hides the fresh advisory nor is hidden by
        // it: both show at the same revision, and Escape clears the advisory with the selection.
        let (symbol_id, reference) = {
            let project = h.state().session.project().unwrap();
            let symbol = project.symbols().first().unwrap();
            (symbol.id(), project.reference(symbol))
        };
        h.state_mut().select(pcbcraft_engine::selection::Selection::one_symbol(symbol_id));
        h.run();
        let selected = format!("{reference} selected · R rotate · E edit fields · Del delete");
        let (rev, notice) = place_warned(&mut h, false, -280.0);
        assert_eq!(h.state().views.active.schematic.selection.len(), 1);
        h.get_by_label(selected.as_str());
        h.get_by_label(notice.as_str());
        h.key_press(egui::Key::Escape);
        h.run();
        assert_eq!(h.state().session.revision(), rev);
        assert!(h.state().views.active.schematic.selection.is_empty());
        assert!(h.state().placement_notice.is_none());
        assert!(h.query_by_label(notice.as_str()).is_none());
        assert!(h.query_by_label(selected.as_str()).is_none());

        // 4. Another schematic tool armed without a dedicated entry point (as a canvas drag arms
        //    Move, Field, Reshape or a sheet gesture) retires the notice at the same revision, so
        //    ending that tool without an edit does not bring the advisory back.
        let (rev, notice) = place_warned(&mut h, false, 200.0);
        h.state_mut().views.active.schematic.tool = Some(crate::Tool::NoConnect { revision: rev });
        h.run();
        assert_eq!(h.state().session.revision(), rev);
        assert!(h.state().placement_notice.is_none());
        h.get_by_label("No connect · Esc cancel");
        assert!(h.query_by_label(notice.as_str()).is_none());
        h.state_mut().views.active.schematic.tool = None;
        h.run();
        assert_eq!(h.state().session.revision(), rev);
        assert!(h.query_by_label(notice.as_str()).is_none());

        // 4b. Selecting a multi-unit symbol before a warned placement keeps Properties open with
        //     both the earlier selection and the advisory at the same revision; clicking "Place
        //     unit b" in Properties (or arming PlaceSymbol with component: Some(_)) must clear the
        //     advisory and show the Place unit tool hint instead.
        h.set_size(egui::vec2(1200.0, 900.0));
        h.state_mut().parts.open = false;
        h.state_mut().properties_open = true;
        h.state_mut()
            .session
            .execute(
                LOAD,
                &json!({
                    "source": "units",
                    "documents": {
                        "library.json": include_str!("../../../examples/native-parts/library.json"),
                        "symbols/dual.json": include_str!("../../../examples/native-parts/symbols/dual-amplifier.json"),
                    },
                }),
            )
            .unwrap();
        let dual_def = h.state().session.libraries().latest_symbol("parts-demo", "dual-amplifier").unwrap();
        let dual_rev = h.state().session.revision();
        h.state_mut().place_catalog_symbol(&dual_def, json!({"x_nm": 0, "y_nm": 40_640_000, "expected_revision": dual_rev}));
        assert!(h.state().message.is_none(), "{:?}", h.state().message);
        let (dual_symbol, dual_component) = {
            let project = h.state().session.project().unwrap();
            let symbol = project.symbols().last().unwrap();
            (symbol.id(), symbol.component_id().to_owned())
        };
        h.state_mut().select(pcbcraft_engine::selection::Selection::one_symbol(dual_symbol));
        h.run();
        let (rev, notice) = place_warned(&mut h, false, 0.0);
        assert_eq!(h.state().views.active.schematic.selection.len(), 1);
        click(&mut h, "Place unit b");
        assert_eq!(h.state().session.revision(), rev);
        assert!(matches!(
            &h.state().views.active.schematic.tool,
            Some(crate::Tool::PlaceSymbol { component: Some(component), unit, .. }) if *component == dual_component && unit == "b"
        ));
        assert!(h.state().placement_notice.is_none());
        h.get_by_label("Place Illustrative dual amplifier · R rotate · Esc to cancel");
        assert!(h.query_by_label(notice.as_str()).is_none());
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(h.state().views.active.schematic.tool.is_none());
        assert!(h.query_by_label(notice.as_str()).is_none());
        h.state_mut().select(pcbcraft_engine::selection::Selection::default());
        h.run();

        let (rev, notice) = place_warned(&mut h, false, -160.0);
        h.state_mut().views.active.schematic.tool = Some(crate::Tool::PlaceSymbol {
            definition: dual_def,
            unit: "b".into(),
            component: Some(dual_component),
            part: None,
            value: "Dual amplifier".into(),
            revision: rev,
            turns: 0,
        });
        h.run();
        assert_eq!(h.state().session.revision(), rev);
        assert!(h.state().placement_notice.is_none());
        h.get_by_label("Place Illustrative dual amplifier · R rotate · Esc to cancel");
        assert!(h.query_by_label(notice.as_str()).is_none());
        h.state_mut().views.active.schematic.tool = None;
        h.run();
        assert_eq!(h.state().session.revision(), rev);
        assert!(h.query_by_label(notice.as_str()).is_none());

        // 5. While a file operation is in progress at the same revision, status_bar prefers
        //    "File operation in progress" over placement_notice even if placement_notice is set.
        #[cfg(not(target_arch = "wasm32"))]
        {
            // Repeat is still armed, but neither its hint nor its advisory may mask the file job.
            let (rev, notice) = place_warned(&mut h, true, 280.0);
            let finish_file = h.state_mut().files.stall("save", Some("/stalled/lifecycle"), rev);
            h.run();
            assert_eq!(h.state().session.revision(), rev);
            assert!(h.state().files.busy());
            h.get_by_label("File operation in progress");
            assert!(h.query_by_label(notice.as_str()).is_none());
            assert!(finish_file(None));
            h.run();
            assert!(!h.state().files.busy());
        }
    }

    /// With 32 policy mappings of 64 states bearing 256-byte ASCII labels (2,048 states and
    /// 524,288 label bytes), every incremental editor adoption frame serializes at most one
    /// lifecycle record (<= 64 states), never re-encoding all policies inside `DocumentsEncoder`,
    /// while preserving Close cancellation, canonical bytes and single-step Undo.
    #[test]
    fn editor_lifecycle_incremental_adoption_bounds_work_per_step_with_max_policies() {
        const POLICIES: usize = 32;
        const STATES: usize = 64;
        const LABEL_LEN: usize = 256;

        let mut h = harness();
        click(&mut h, "File");
        click(&mut h, "New Project");
        let app = h.state_mut();
        app.session.apply("project.new", &json!({"create_board":true})).unwrap();

        let manifest = new_library("lifecycle-scale", "Lifecycle scale", "MIT OR Apache-2.0").unwrap();
        let native = prepare(Arc::new(Item::new(Kind::Symbol).unwrap()), &manifest, 0, None, false).unwrap();
        let symbol = native.item().symbol().unwrap();
        let mut docs = native.documents().clone();
        docs.insert("library.json".into(), manifest);
        let mut assertions = Vec::with_capacity(POLICIES);
        let mut policies = Vec::with_capacity(POLICIES);
        for index in 0..POLICIES {
            let part = PartDefinition::read(
                &json!({"format":"pcbcraft-part/1","library":symbol.library,"id":format!("part-{index:02}"),"revision":1,
                "name":format!("Scale part {index:02}"),"license":"MIT OR Apache-2.0",
                "source":{"kind":"original","reference":"Lifecycle scale","locator":"Synthetic fixture"},
                "symbol":{"library":symbol.library,"id":symbol.id,"revision":symbol.revision()},"packages":{}})
                .to_string(),
            )
            .unwrap();
            docs.insert(format!("parts/part-{index:02}.r1.json"), part.encode().unwrap());
            let scheme = Reference { library: symbol.library.clone(), id: format!("scheme-{index:02}"), revision: 1 };
            let assertion = Assertion {
                format: lifecycle::FORMAT.into(),
                address: Reference { library: symbol.library.clone(), id: format!("assessment-{index:02}"), revision: 1 },
                target: Key { library: symbol.library.clone(), kind: NativeKind::Part, id: part.id, revision: part.revision },
                scheme: scheme.clone(),
                state: "state-63".into(),
                reason: format!("Scale assessment {index:02}"),
                provenance: Provenance { publisher: "Lifecycle scale".into() },
            };
            docs.insert(format!("lifecycle-assertions/assessment-{index:02}.r1.json"), assertion.encode().unwrap());
            let states = (0..STATES)
                .map(|s| {
                    let prefix = format!("P{index:02}-S{s:02}-");
                    let label = format!("{prefix}{}", "a".repeat(LABEL_LEN - prefix.len()));
                    assert_eq!(label.len(), LABEL_LEN);
                    State { id: format!("state-{s:02}"), label, disposition: lifecycle::Disposition::Obsolete, on_place: OnPlace::Allow }
                })
                .collect();
            assertions.push(assertion);
            policies.push(Policy { scheme, states });
        }
        app.session.execute(LOAD, &json!({"source":"lifecycle-scale","documents":docs})).unwrap();
        let mut seed_docs = encode_documents(app.session.snapshot().unwrap()).unwrap();
        seed_docs.insert("library/lifecycle.json".into(), serde_json::to_vec_pretty(&json!({"assertions":assertions,"policies":policies})).unwrap());
        app.session.open_snapshot(decode_documents(&seed_docs).unwrap());
        h.run();

        let start_adoption = |h: &mut egui_kittest::Harness<'_, PcbApp>| {
            open(h);
            finish(h);
            let Dialog::ProjectLifecycle(open_view) = &mut h.state_mut().dialog else { panic!("lifecycle dialog did not open") };
            open_view.library = "lifecycle-scale".into();
            open_view.assertion = "assessment-00".into();
            open_view.assertion_revision = "1".into();
            h.run();
            click(h, "Inspect");
            let Dialog::ProjectLifecycle(open_view) = &mut h.state_mut().dialog else { panic!("lifecycle dialog did not open") };
            open_view.draft.as_mut().unwrap().policy.as_mut().unwrap().states[63].on_place = OnPlace::Warn;
            queue_click(h, "Adopt assertion and placement policy");
            h.step();
            assert!(matches!(&view(h).pending, Some(Pending::Adopt(_))));
        };

        // Canceling mid-flight via Close discards the unfinished job without mutating state,
        // including right in the middle of encoding the 32 policies.
        let before_snapshot = h.state().session.snapshot().unwrap();
        let before_revision = h.state().session.revision();
        start_adoption(&mut h);
        for _ in 0..POLICIES + 5 {
            h.step();
        }
        assert!(matches!(&view(&h).pending, Some(Pending::Adopt(_))));
        assert!(view(&h).adoption_step_work.iter().any(|&(_, states)| states == STATES));
        assert!(view(&h).adoption_step_work.iter().all(|&(records, states)| records <= 1 && states <= STATES));
        click(&mut h, "Close");
        h.run();
        assert!(Arc::ptr_eq(&before_snapshot, &h.state().session.snapshot().unwrap()));
        assert_eq!(h.state().session.revision(), before_revision);
        assert!(!h.state().session.available("edit.undo"));

        // Completing the adoption records exact per-step lifecycle work across every UI frame.
        start_adoption(&mut h);
        finish(&mut h);
        let work = &view(&h).adoption_step_work;
        assert!(!work.is_empty());
        assert!(work.iter().all(|&(records, states)| records <= 1 && states <= STATES), "per-step lifecycle work exceeded bound: {work:?}");
        assert_eq!(work.iter().map(|&(records, _)| records).max(), Some(1));
        assert_eq!(work.iter().map(|&(_, states)| states).max(), Some(STATES));
        let total_records: usize = work.iter().map(|&(records, _)| records).sum();
        let total_states: usize = work.iter().map(|&(_, states)| states).sum();
        assert_eq!(total_records, POLICIES + POLICIES, "each assertion and policy must serialize once");
        assert_eq!(total_states, POLICIES * STATES, "all 2,048 states must serialize once across separate frames");

        assert_eq!(h.state().session.revision(), before_revision + 1);
        let saved = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let reopened = decode_documents(&saved).unwrap();
        assert_eq!(encode_documents(reopened).unwrap(), saved);
        click(&mut h, "Close");
        h.state_mut().session.apply("edit.undo", &Value::Null).unwrap();
        assert!(Arc::ptr_eq(&before_snapshot, &h.state().session.snapshot().unwrap()));
    }

    /// When a project policy maps misleading publisher state IDs (such as `"released"` -> Draft
    /// and `"draft"` -> Obsolete/Warn), Properties, placement notice, and File → Project Lifecycle
    /// display the adopted project disposition alongside the labeled publisher state ID, both
    /// online and after offline reopen without the library loaded, while keeping the command API
    /// `state` field unchanged.
    #[test]
    fn editor_lifecycle_renders_project_disposition_for_remapped_states_offline() {
        let mut h = harness();
        click(&mut h, "File");
        click(&mut h, "New Project");
        h.state_mut().session.apply("project.new", &json!({"create_board":true})).unwrap();
        h.run();

        let manifest = new_library("lifecycle-remap", "Lifecycle remap", "MIT OR Apache-2.0").unwrap();
        let native = prepare(Arc::new(Item::new(Kind::Symbol).unwrap()), &manifest, 0, None, false).unwrap();
        let symbol = native.item().symbol().unwrap();
        let part = PartDefinition::read(
            &json!({"format":"pcbcraft-part/1","library":symbol.library,"id":"remap-part","revision":1,
            "name":"Remap part","license":"MIT OR Apache-2.0",
            "source":{"kind":"original","reference":"Lifecycle remap","locator":"Synthetic fixture"},
            "symbol":{"library":symbol.library,"id":symbol.id,"revision":symbol.revision()},"packages":{}})
            .to_string(),
        )
        .unwrap();
        let scheme = Reference { library: symbol.library.clone(), id: "custom-lifecycle".into(), revision: 1 };
        let part_assertion = Assertion {
            format: lifecycle::FORMAT.into(),
            address: Reference { library: symbol.library.clone(), id: "part-remap".into(), revision: 1 },
            target: Key { library: symbol.library.clone(), kind: NativeKind::Part, id: part.id.clone(), revision: part.revision },
            scheme: scheme.clone(),
            state: "released".into(),
            reason: "Publisher ID released mapped to Draft by project policy".into(),
            provenance: Provenance { publisher: "Lifecycle remap".into() },
        };
        let symbol_assertion = Assertion {
            format: lifecycle::FORMAT.into(),
            address: Reference { library: symbol.library.clone(), id: "symbol-remap".into(), revision: 1 },
            target: Key { library: symbol.library.clone(), kind: NativeKind::Symbol, id: symbol.id.clone(), revision: symbol.revision() },
            scheme: scheme.clone(),
            state: "draft".into(),
            reason: "Publisher ID draft mapped to Obsolete/Warn by project policy".into(),
            provenance: Provenance { publisher: "Lifecycle remap".into() },
        };
        use lifecycle::Disposition;

        let policy = Policy {
            scheme,
            states: vec![
                State { id: "released".into(), label: "Internal Draft".into(), disposition: Disposition::Draft, on_place: OnPlace::Allow },
                State { id: "draft".into(), label: "Retired Drawing".into(), disposition: Disposition::Obsolete, on_place: OnPlace::Warn },
            ],
        };
        let mut docs = native.documents().clone();
        docs.insert("library.json".into(), manifest);
        docs.insert("parts/remap-part.json".into(), part.encode().unwrap());
        docs.insert("lifecycle-assertions/part-remap.r1.json".into(), part_assertion.encode().unwrap());
        docs.insert("lifecycle-assertions/symbol-remap.r1.json".into(), symbol_assertion.encode().unwrap());

        let app = h.state_mut();
        app.session.execute(LOAD, &json!({"source":"lifecycle-remap","documents":docs})).unwrap();
        let definition = app.session.libraries().symbol(&symbol.library, &symbol.id, symbol.revision()).unwrap();
        let selection = Selection {
            resolved: Arc::new(app.session.libraries().resolve_part(&part.reference()).unwrap().clone()),
            package: None,
            manufacturer: None,
            requirements: Default::default(),
        };
        for pin in [&part_assertion, &symbol_assertion] {
            let rev = app.session.revision();
            app.session
                .execute(
                    lifecycle::ADOPT,
                    &json!({
                        "library": pin.address.library,
                        "assertion": pin.address.id,
                        "assertion_revision": pin.address.revision,
                        "digest": pin.digest().unwrap(),
                        "policy": policy,
                        "expected_revision": rev,
                    }),
                )
                .unwrap();
        }
        h.run();

        // Place the part on the canvas: only the Obsolete/Warn symbol warns in the status bar,
        // naming the project disposition (Obsolete) alongside the labeled publisher ID (state: draft),
        // never surfacing the Draft part as a placement warning.
        let mut placement = Placement::new(definition);
        placement.part = Some(selection);
        h.state_mut().begin_template(placement);
        h.run();
        let point = h.get_by_label("Schematic canvas").rect().center();
        click_canvas_at(&mut h, point);
        let (symbol_id, reference) = {
            let app = h.state();
            assert!(app.message.is_none());
            let (revision, _, notice) = app.placement_notice.as_ref().expect("obsolete symbol must emit placement notice");
            assert_eq!(*revision, app.session.revision());
            assert!(notice.contains("Lifecycle warning"), "unexpected notice: {notice}");
            assert!(notice.contains("Obsolete (state: draft)"), "notice must show Obsolete disposition: {notice}");
            assert!(!notice.contains("Draft (state: released)"), "Draft must never appear as a placement warning: {notice}");
            let project = app.session.project().unwrap();
            let placed_symbol = project.symbols().first().unwrap();
            (placed_symbol.id(), project.reference(placed_symbol))
        };
        let notice = h.state().placement_notice.as_ref().unwrap().2.clone();
        h.get_by_label(notice.as_str());

        let expected_part_prop = "Info · Part: Draft (state: released)";
        let expected_symbol_prop = "Warning · Symbol: Obsolete (state: draft)";
        let expected_part_dialog = format!(
            "Info · {reference}: {} / Part {} r{} — Draft (state: released)",
            part_assertion.target.library, part_assertion.target.id, part_assertion.target.revision
        );
        let expected_symbol_dialog = format!(
            "Warning · {reference}: {} / Symbol {} r{} — Obsolete (state: draft)",
            symbol_assertion.target.library, symbol_assertion.target.id, symbol_assertion.target.revision
        );

        // Online inspection: Properties and File → Project Lifecycle both show project dispositions.
        h.state_mut().properties_open = true;
        h.state_mut().select(pcbcraft_engine::selection::Selection::one_symbol(symbol_id.clone()));
        h.run();
        h.get_by_label(expected_part_prop);
        h.get_by_label(expected_symbol_prop);

        open(&mut h);
        finish(&mut h);
        h.get_by_label("2 adopted assessment(s) · 2 lifecycle finding(s)");
        assert_eq!(view(&h).warnings, vec![expected_part_dialog.clone(), expected_symbol_dialog.clone()]);
        h.get_by_label(expected_part_dialog.as_str());
        h.get_by_label(expected_symbol_dialog.as_str());
        click(&mut h, "Close");

        // Save and reopen offline in a fresh editor harness with no loaded libraries.
        let saved = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
        let reopened = decode_documents(&saved).unwrap();

        let mut offline = harness();
        click(&mut offline, "File");
        click(&mut offline, "New Project");
        offline.state_mut().session.open_snapshot(reopened);
        offline.run();
        assert!(
            offline.state().session.libraries().lifecycle_assertion(&part_assertion.address).is_err(),
            "offline harness must not have the publishing library loaded"
        );

        // Public command API preserves the raw publisher state field unchanged.
        let findings_reply = offline.state_mut().session.execute(lifecycle::FINDINGS, &json!({})).unwrap();
        let findings = findings_reply["findings"].as_array().unwrap();
        assert_eq!(findings.len(), 2);
        assert_eq!(findings[0]["severity"], "info");
        assert_eq!(findings[0]["state"], "released");
        assert_eq!(findings[1]["severity"], "warning");
        assert_eq!(findings[1]["state"], "draft");

        // Offline Properties panel and Project Lifecycle dialog show the adopted project dispositions.
        offline.state_mut().properties_open = true;
        offline.state_mut().select(pcbcraft_engine::selection::Selection::one_symbol(symbol_id));
        offline.run();
        offline.get_by_label(expected_part_prop);
        offline.get_by_label(expected_symbol_prop);

        open(&mut offline);
        finish(&mut offline);
        offline.get_by_label("2 adopted assessment(s) · 2 lifecycle finding(s)");
        assert_eq!(view(&offline).warnings, vec![expected_part_dialog.clone(), expected_symbol_dialog.clone()]);
        offline.get_by_label(expected_part_dialog.as_str());
        offline.get_by_label(expected_symbol_dialog.as_str());
        click(&mut offline, "Close");
    }

    /// Selection changes routed outside `PcbApp::select` (Power Tree / Variants `reveal_component`,
    /// BOM problem rows `show_components`, Shift/Ctrl pin inspection `select_inspection`, and
    /// selection filters dropping a selected item) clear the owning view's placement advisory,
    /// while a finished schematic PDF export clears the advisory and shows `"Saved schematic PDF"`.
    #[test]
    fn editor_placement_notice_clears_on_external_selection_filters_and_exports() {
        let mut h = harness();
        click(&mut h, "File");
        click(&mut h, "New Project");
        h.state_mut().session.apply("project.new", &json!({"create_board":true})).unwrap();
        h.run();
        let (definition, _, drawing, _) = fixture(h.state_mut());
        let mut policy = Policy::standard();
        for state in &mut policy.states {
            if state.id == "obsolete" {
                state.on_place = OnPlace::Warn;
            }
        }
        let rev = h.state().session.revision();
        h.state_mut()
            .session
            .execute(
                lifecycle::ADOPT,
                &json!({
                    "library": drawing.address.library,
                    "assertion": drawing.address.id,
                    "assertion_revision": drawing.address.revision,
                    "digest": drawing.digest().unwrap(),
                    "policy": policy,
                    "expected_revision": rev,
                }),
            )
            .unwrap();
        // Place an initial resistor and sheet graphic so we have existing schematic items to select.
        let rev = h.state().session.revision();
        h.state_mut().session.execute(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm": -40_640_000, "y_nm": 0, "expected_revision": rev})).unwrap();
        let graphic_params = json!({
            "shape": {"kind": "rectangle", "start": {"x_nm": 0, "y_nm": 0}, "end": {"x_nm": 10_160_000, "y_nm": 5_080_000}},
            "expected_revision": h.state().session.revision(),
        });
        h.state_mut().session.execute(pcbcraft_engine::sheet_graphics::ADD, &graphic_params).unwrap();
        h.run();
        let (other_component, other_symbol, other_reference, pin_target) = {
            let project = h.state().session.project().unwrap();
            let symbol = project.symbols().first().unwrap();
            let sheet = project.sheet_target();
            let terminal = symbol.terminals()[0];
            let source =
                pcbcraft_engine::board::correspondence::Source::Terminal(pcbcraft_engine::board::correspondence::TerminalTarget { sheet, terminal });
            (symbol.component_id().to_owned(), symbol.id(), project.reference(symbol), source)
        };
        let other_selected = format!("{other_reference} selected · R rotate · E edit fields · Del delete");

        let place_warned = |h: &mut egui_kittest::Harness<'_, PcbApp>, offset_x: f32| -> (u64, String) {
            let app = h.state_mut();
            app.parts.set_repeat(false);
            app.begin_template(Placement::new(definition.clone()));
            h.run();
            let point = h.get_by_label("Schematic canvas").rect().center() + egui::vec2(offset_x, 0.0);
            click_canvas_at(h, point);
            let app = h.state();
            assert!(app.message.is_none());
            let (revision, _, notice) = app.placement_notice.clone().expect("warned placement must set placement_notice");
            assert_eq!(revision, app.session.revision());
            h.get_by_label(notice.as_str());
            (revision, notice)
        };

        // 1. Power Tree / Variants (`reveal_component`) clears the advisory on the same sheet.
        let (rev, notice) = place_warned(&mut h, -200.0);
        h.state_mut().reveal_component(&other_component);
        h.run();
        assert_eq!(h.state().session.revision(), rev);
        assert!(h.state().placement_notice.is_none());
        h.get_by_label(other_selected.as_str());
        assert!(h.query_by_label(notice.as_str()).is_none());
        h.state_mut().select(pcbcraft_engine::selection::Selection::default());
        h.run();

        // 2. BOM problem row (`show_components`) clears the advisory on the same sheet.
        let (rev, notice) = place_warned(&mut h, -120.0);
        let ctx = h.ctx.clone();
        let project = h.state().session.project().unwrap().clone();
        assert!(h.state_mut().show_components(&ctx, &project, &other_component));
        h.run();
        assert_eq!(h.state().session.revision(), rev);
        assert!(h.state().placement_notice.is_none());
        h.get_by_label(other_selected.as_str());
        assert!(h.query_by_label(notice.as_str()).is_none());
        h.state_mut().select(pcbcraft_engine::selection::Selection::default());
        h.run();

        // 3. Shift/Ctrl-click pin inspection (`select_inspection` add and toggle) clears the advisory.
        let active_id = h.state().views.active.id();
        h.state_mut().set_selection_filters(active_id, &json!({"pins": true})).unwrap();
        h.run();
        for mode in ["add", "toggle"] {
            let (rev, notice) = place_warned(&mut h, if mode == "add" { -40.0 } else { 40.0 });
            h.state_mut().select_inspection(active_id, vec![pin_target], mode).unwrap();
            h.run();
            assert_eq!(h.state().session.revision(), rev);
            assert!(h.state().placement_notice.is_none(), "select_inspection({mode}) must clear placement_notice");
            assert!(h.query_by_label(notice.as_str()).is_none());
        }
        h.state_mut().select(pcbcraft_engine::selection::Selection::default());
        h.run();

        // 4. A selection filter that drops a selected item clears the advisory in the owning view.
        h.state_mut().select(pcbcraft_engine::selection::Selection::one_symbol(other_symbol));
        h.run();
        let (rev, notice) = place_warned(&mut h, 120.0);
        assert_eq!(h.state().views.active.schematic.selection.len(), 1);
        h.get_by_label(other_selected.as_str());
        h.get_by_label(notice.as_str());
        h.state_mut().set_selection_filters(active_id, &json!({"symbols": false})).unwrap();
        h.run();
        assert_eq!(h.state().session.revision(), rev);
        assert!(h.state().views.active.schematic.selection.is_empty());
        assert!(h.state().placement_notice.is_none(), "filter pruning selection must clear placement_notice");
        assert!(h.query_by_label(notice.as_str()).is_none());
        h.state_mut().set_selection_filters(active_id, &json!({"symbols": true})).unwrap();
        h.run();

        // 4b. Turning off the shared Graphics filter from the Board workspace prunes a selected
        //     schematic graphic and clears the owning view's advisory, while a board-only filter
        //     change that leaves schematic selection unchanged preserves it.
        let graphic_id = h.state().session.project().unwrap().graphics()[0].id;
        h.state_mut().select(pcbcraft_engine::selection::Selection::one_graphic(graphic_id));
        h.run();
        let (rev, notice) = place_warned(&mut h, 160.0);
        assert_eq!(h.state().views.active.schematic.selection, pcbcraft_engine::selection::Selection::one_graphic(graphic_id));
        h.get_by_label(notice.as_str());
        let app = h.state_mut();
        app.views.switch_workspace(active_id, crate::Workspace::Board, &app.session);
        h.run();
        assert_eq!(h.state().session.revision(), rev);
        assert!(h.state().placement_notice.is_some());
        h.state_mut().set_selection_filters(active_id, &json!({"footprints": false})).unwrap();
        h.run();
        assert!(h.state().placement_notice.is_some(), "board-only filter change must preserve placement_notice");
        h.state_mut().set_selection_filters(active_id, &json!({"graphics": false})).unwrap();
        h.run();
        assert_eq!(h.state().session.revision(), rev);
        assert!(h.state().views.active.schematic.selection.is_empty());
        assert!(h.state().placement_notice.is_none(), "board graphics filter pruning schematic selection must clear placement_notice");
        h.state_mut().set_selection_filters(active_id, &json!({"footprints": true, "graphics": true})).unwrap();
        let app = h.state_mut();
        app.views.switch_workspace(active_id, crate::Workspace::Schematic, &app.session);
        h.run();
        assert!(h.query_by_label(notice.as_str()).is_none());

        // 5. A finished schematic PDF export with nothing selected and Repeat off clears the
        //    advisory and displays "Saved schematic PDF" in the status bar.
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (rev, notice) = place_warned(&mut h, 200.0);
            assert!(h.state().views.active.schematic.selection.is_empty());
            assert!(h.state().views.active.schematic.tool.is_none());
            h.state_mut().open_schematic_pdf();
            h.run();
            click(&mut h, "Export");
            let file = h.state_mut().fabrication_exports.captured_file.take().expect("schematic PDF export must capture the file");
            h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(file.0.into()))).unwrap();
            h.run();
            assert_eq!(h.state().session.revision(), rev);
            assert!(h.state().placement_notice.is_none(), "export completion must clear placement_notice");
            assert_eq!(h.state().file_notice.as_deref(), Some("Saved schematic PDF"));
            h.get_by_label("Saved schematic PDF");
            assert!(h.query_by_label(notice.as_str()).is_none());
        }
    }

    /// Plain-text schematic paste (Paste Text, cancelled with Repeat on or off) and a failed
    /// native schematic paste preparation that opens Paste Options both clear the owning view's
    /// placement advisory immediately, leaving no stale advisory after Cancel.
    #[test]
    fn editor_placement_notice_clears_on_plain_text_and_failed_paste_preparation() {
        let mut h = harness();
        h.set_size(egui::vec2(1400.0, 900.0));
        click(&mut h, "File");
        click(&mut h, "New Project");
        h.run();
        let (definition, _, drawing, _) = fixture(h.state_mut());
        let mut policy = Policy::standard();
        for state in &mut policy.states {
            if state.id == "obsolete" {
                state.on_place = OnPlace::Warn;
            }
        }
        let rev = h.state().session.revision();
        h.state_mut()
            .session
            .execute(
                lifecycle::ADOPT,
                &json!({
                    "library": drawing.address.library,
                    "assertion": drawing.address.id,
                    "assertion_revision": drawing.address.revision,
                    "digest": drawing.digest().unwrap(),
                    "policy": policy,
                    "expected_revision": rev,
                }),
            )
            .unwrap();
        h.run();

        let place_warned = |h: &mut egui_kittest::Harness<'_, PcbApp>, repeat: bool, offset_x: f32| -> (u64, String) {
            let app = h.state_mut();
            app.parts.set_repeat(repeat);
            app.begin_template(Placement::new(definition.clone()));
            h.run();
            let point = h.get_by_label("Schematic canvas").rect().center() + egui::vec2(offset_x, 0.0);
            click_canvas_at(h, point);
            let app = h.state();
            assert!(app.message.is_none());
            assert_eq!(matches!(app.views.active.schematic.tool, Some(crate::Tool::PlaceSymbol { .. })), repeat);
            let (revision, _, notice) = app.placement_notice.clone().expect("warned placement must set placement_notice");
            assert_eq!(revision, app.session.revision());
            h.get_by_label(notice.as_str());
            (revision, notice)
        };

        // 1. Plain-text paste opens Paste Text and clears the advisory with Repeat both on and off.
        for (repeat, offset_x) in [(true, -200.0), (false, -120.0)] {
            let (rev, notice) = place_warned(&mut h, repeat, offset_x);
            h.event(egui::Event::Paste("VCC\nGND".into()));
            h.run();
            assert!(matches!(h.state().dialog, Dialog::ExternalPasteOptions(_)));
            assert_eq!(h.state().session.revision(), rev);
            assert!(h.state().views.active.schematic.tool.is_none());
            assert!(h.state().placement_notice.is_none(), "Paste Text (repeat={repeat}) must clear placement_notice");
            assert!(h.query_by_label(notice.as_str()).is_none());
            click(&mut h, "Cancel");
            assert!(matches!(h.state().dialog, Dialog::None));
            assert_eq!(h.state().session.revision(), rev);
            assert!(h.state().placement_notice.is_none());
            assert!(h.query_by_label(notice.as_str()).is_none());
        }

        // 2. Native paste whose preparation fails (copied sheet symbol over the 64-sheet limit)
        //    opens Paste Options with its error and clears the advisory immediately.
        let root = h.state().session.project().unwrap().sheet_target();
        let rev = h.state().session.revision();
        h.state_mut()
            .session
            .execute(
                pcbcraft_engine::hierarchy::CREATE_CHILD,
                &json!({
                    "sheet": root.id(),
                    "name": "Child",
                    "x_nm": -40 * pcbcraft_engine::schematic::GRID_NM,
                    "y_nm": -20 * pcbcraft_engine::schematic::GRID_NM,
                    "expected_revision": rev,
                }),
            )
            .unwrap();
        let block_id = h.state().session.project().unwrap().sheet_symbols().first().expect("child sheet symbol").id;
        let rev = h.state().session.revision();
        let copied_subtree = h
            .state_mut()
            .session
            .execute(
                pcbcraft_engine::clipboard::COPY,
                &json!({
                    "sheet": root.id(),
                    "items": pcbcraft_engine::selection::Selection::default(),
                    "objects": [format!("sheet-symbol-{block_id}")],
                    "expected_revision": rev,
                }),
            )
            .unwrap()["clipboard"]
            .as_str()
            .expect("copied sheet symbol clipboard text")
            .to_owned();
        while h.state().session.project().unwrap().sheets().len() < pcbcraft_engine::sheets::MAX_SHEETS {
            let count = h.state().session.project().unwrap().sheets().len();
            let rev = h.state().session.revision();
            h.state_mut()
                .session
                .execute(pcbcraft_engine::sheets::CREATE_SHEET, &json!({"name": format!("Extra {count}"), "expected_revision": rev}))
                .unwrap();
        }
        h.run();

        for (repeat, offset_x) in [(true, 40.0), (false, 120.0)] {
            let (rev, notice) = place_warned(&mut h, repeat, offset_x);
            h.event(egui::Event::Paste(copied_subtree.clone()));
            h.run();
            assert!(matches!(h.state().dialog, Dialog::PasteOptions(_)));
            h.get_by_label("pasted subtree exceeds the 64-sheet limit");
            assert_eq!(h.state().session.revision(), rev);
            assert!(h.state().views.active.schematic.tool.is_none());
            assert!(h.state().placement_notice.is_none(), "failed paste preparation (repeat={repeat}) must clear placement_notice");
            assert!(h.query_by_label(notice.as_str()).is_none());
            click(&mut h, "Cancel");
            assert!(matches!(h.state().dialog, Dialog::None));
            assert_eq!(h.state().session.revision(), rev);
            assert!(h.state().placement_notice.is_none());
            assert!(h.query_by_label(notice.as_str()).is_none());
        }
    }
}
