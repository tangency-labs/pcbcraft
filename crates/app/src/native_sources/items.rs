//! Item deletion captures a source-local revision group and shares the source-operation slot.
//! It covers generic and orderable parts (`app.library_delete_part`), symbols
//! (`app.library_delete_symbol`) and footprints (`app.library_delete_footprint`, #707).
#[cfg(not(target_arch = "wasm32"))]
use super::lifecycle::{Job, Outcome};
use super::*;
#[cfg(not(target_arch = "wasm32"))]
use crate::Dialog;
use pcbcraft_engine::library::parts::Reference;
#[cfg(not(target_arch = "wasm32"))]
use pcbcraft_engine::library::sources::ItemRemoval;
use pcbcraft_engine::library::sources::Key;
use pcbcraft_engine::part_authoring::Record;

/// The confirmed path and snapshot remain host-owned; live inspection exposes only a token
/// and item metadata, never filesystem authority supplied by a caller.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug)]
pub(crate) struct Draft {
    source: String,
    path: String,
    pub(super) generation: u64,
    plan: Arc<pcbcraft_storage::library::deletion::Plan>,
    error: Option<String>,
}
#[cfg(not(target_arch = "wasm32"))]
impl Draft {
    /// The live command that reviews, confirms and cancels this deletion; the other item
    /// deletion command neither passes its modal guard nor confirms it.
    pub(crate) fn command(&self) -> &'static str {
        delete_command(self.plan.removal().kind)
    }
}
/// The live deletion command for an item kind: symbols and footprints have their own, parts
/// share one.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn delete_command(kind: sources::Kind) -> &'static str {
    match kind {
        sources::Kind::Symbol => "app.library_delete_symbol",
        sources::Kind::Footprint => "app.library_delete_footprint",
        _ => "app.library_delete_part",
    }
}
/// Whether a generic part draft refers to a definition of `kind` that `matches` accepts: its
/// symbol, or the footprint of any of its packages. Other kinds never match.
fn part_uses(part: &pcbcraft_engine::library::parts::PartDefinition, kind: sources::Kind, matches: impl Fn(&Reference) -> bool) -> bool {
    match kind {
        sources::Kind::Symbol => part.symbol.as_ref().is_some_and(&matches),
        sources::Kind::Footprint => part.packages.values().any(|package| matches(&package.footprint)),
        _ => false,
    }
}
impl PcbApp {
    /// Block known library references and open authoring documents without affecting project
    /// pins. A part is blocked by its own open document and orderable drafts that use it; a
    /// symbol or footprint by its own open document and part drafts that use any of its
    /// deleted revisions.
    #[cfg(not(target_arch = "wasm32"))]
    fn check_item_delete_documents(&self, removal: &ItemRemoval) -> Result<(), String> {
        self.session.libraries().check_item_removal(removal)?;
        if matches!(removal.kind, sources::Kind::Symbol | sources::Kind::Footprint) {
            let identity = Key { library: removal.library.clone(), kind: removal.kind, id: removal.id.clone(), revision: 0 };
            let (noun, editor) = if removal.kind == sources::Kind::Symbol { ("symbol", "Symbol Editor") } else { ("footprint", "Footprint Editor") };
            // Any document holding the identity counts, published or opened from a saved file.
            if self.library_editors.open_definition_with_key(&identity).is_some() {
                return Err(format!("Close this {noun}'s open document in the {editor} before deleting it."));
            }
            let dependent = self.library_editors.parts.values().any(|doc| {
                matches!(doc.session.record(), Record::Part(part) if part_uses(part, removal.kind, |reference| removal.includes(removal.kind, reference)))
            });
            if dependent {
                return Err(format!("Close the open part drafts that use this {noun} before deleting it."));
            }
            return Ok(());
        }
        for doc in self.library_editors.parts.values() {
            let record = doc.session.record();
            let dependent = matches!(record,Record::Orderable(record) if removal.includes(sources::Kind::Part,&record.part));
            if removal.includes(record.kind(), &record.reference()) || dependent {
                return Err("Close this part's open authoring document and any dependent orderable drafts before deleting it.".into());
            }
        }
        Ok(())
    }
    /// Whether an open document edits the selected identity, or a draft depends on it: an
    /// orderable draft using a part, or a part draft using a symbol or footprint. Any revision
    /// counts, so the check errs toward refusing; deletion itself repeats the exact check in
    /// [`Self::check_item_delete_documents`].
    pub(crate) fn item_drafts_open(&self, key: &Key) -> bool {
        let same = |reference: &Reference| reference.library == key.library && reference.id == key.id;
        if matches!(key.kind, sources::Kind::Symbol | sources::Kind::Footprint) {
            return self.library_editors.open_definition_with_key(key).is_some()
                || self
                    .library_editors
                    .parts
                    .values()
                    .any(|doc| matches!(doc.session.record(), Record::Part(part) if part_uses(part, key.kind, same)));
        }
        self.library_editors.parts.values().any(|doc| {
            let record = doc.session.record();
            let dependent = key.kind == sources::Kind::Part && matches!(record, Record::Orderable(record) if same(&record.part));
            (record.kind() == key.kind && same(&record.reference())) || dependent
        })
    }
    /// Review actual native files on a worker. The GUI and live command enter this same path;
    /// preparing or cancelling never changes a record, registration or project history.
    pub(crate) fn begin_library_item_delete(&mut self, ctx: &egui::Context, source: &str, key: &Key) -> Result<(), String> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (ctx, source, key);
            Err("Library item deletion requires a qualified desktop host.".into())
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            if !cfg!(any(unix, windows)) {
                return Err("Safe library item deletion is not available on this platform.".into());
            }
            if self.library_sources.busy() || self.library_mutation_busy() {
                return Err("Finish the current library operation first.".into());
            }
            if !self.writable_libraries().iter().any(|(id, _)| id == source) {
                return Err("Choose a writable external folder library.".into());
            }
            let removal = self.session.libraries().item_removal(source, key)?;
            self.check_item_delete_documents(&removal)?;
            let command = delete_command(removal.kind);
            let registration =
                self.library_sources.registered.iter().find(|r| r.source == source).ok_or("Library registration disappeared.")?.clone();
            let generation = self.session.libraries().generation();
            let key = key.clone();
            let ctx = ctx.clone();
            let (send, receive) = mpsc::channel();
            std::thread::Builder::new()
                .name("pcbcraft-item-delete-check".into())
                .spawn(move || {
                    let result = pcbcraft_storage::library::deletion::prepare(std::path::Path::new(&registration.path), &key).and_then(|plan| {
                        if plan.removal() != &removal {
                            return Err("Revisions changed on disk; refresh before deleting.".into());
                        }
                        Ok(Outcome::ItemPrepared(Box::new(Draft {
                            source: registration.source,
                            path: registration.path,
                            generation,
                            plan: Arc::new(plan),
                            error: None,
                        })))
                    });
                    let _ = send.send(result);
                    ctx.request_repaint();
                })
                .map_err(|e| e.to_string())?;
            self.library_sources.item_delete_pending = true;
            self.library_sources.item_delete_canceled = false;
            self.library_sources.item_delete_command = command;
            self.library_sources.mutation = Some(Job { receive });
            Ok(())
        }
    }
    /// The token and catalog generation authorize exactly the reviewed snapshot, not the
    /// current browser selection. Disk validation and reversible staging run off the UI thread.
    #[cfg(not(target_arch = "wasm32"))]
    fn confirm_library_item_delete(&mut self, ctx: &egui::Context, draft: &Draft, token: &str) -> Result<(), String> {
        if token != draft.plan.token()
            || self.session.libraries().generation() != draft.generation
            || self.library_sources.busy()
            || self.library_mutation_busy()
            || self.library_sources.kept_last_loaded(self.session.libraries(), &draft.source)
            || !self.library_sources.registered.iter().any(|r| r.source == draft.source && r.path == draft.path && r.writable)
        {
            return Err("Library changed or deletion token is stale; review deletion again.".into());
        }
        self.check_item_delete_documents(draft.plan.removal())?;
        let draft = draft.clone();
        let ctx = ctx.clone();
        let (send, receive) = mpsc::channel();
        std::thread::Builder::new()
            .name("pcbcraft-item-trash".into())
            .spawn(move || {
                let path = std::path::Path::new(&draft.path);
                let (result, error) = match pcbcraft_storage::library::deletion::execute(path, &draft.plan) {
                    Ok(source) => (Ok(Arc::new(source)), None),
                    Err(error) => (pcbcraft_storage::library::load(path).map(Arc::new), Some(error)),
                };
                let _ = send.send(Ok(Outcome::ItemFinished { source: draft.source, path: draft.path, result, error }));
                ctx.request_repaint();
            })
            .map_err(|e| e.to_string())?;
        self.library_sources.item_delete_pending = true;
        self.library_sources.mutation = Some(Job { receive });
        Ok(())
    }
    /// Use the shared confirmation form, keeping dependency/stale errors beside the captured item.
    /// The title, form ID and text follow the reviewed kind: a symbol or footprint review says
    /// that only loaded libraries were checked for parts that use it, and a footprint review
    /// that its library-relative assets stay.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn delete_library_item_dialog(&mut self, ctx: &egui::Context, mut draft: Draft) {
        let noun = draft.plan.removal().noun();
        let title = format!("Delete {noun}");
        let form = match noun {
            "symbol" => "delete_library_symbol",
            "footprint" => "delete_library_footprint",
            _ => "delete_library_part",
        };
        let action = pcbcraft_chrome::catalog::property_form_enabled(ctx, form, &title, 520., &title, !self.library_mutation_busy(), |ui| {
            let count = draft.plan.removal().revisions.len();
            let revisions = if count == 1 { "revision" } else { "revisions" };
            ui.label(format!(
                "Move “{}” to system trash? This removes {count} published {revisions} from this library folder.",
                draft.plan.removal().name
            ));
            match noun {
                    "symbol" => ui.label("Existing projects keep their pinned copies. Parts, footprints and categories are kept."),
                    "footprint" => ui.label(
                        "Existing projects keep their pinned copies. Parts, symbols and categories are kept, as are reference images and 3D models in this folder, since other footprints may use them.",
                    ),
                    _ => ui.label("Existing projects keep their pinned copies. Symbols, footprints and categories are kept."),
                };
            if noun != "part" {
                ui.label(format!(
                        "No part in a loaded library uses this {noun}. PCBcraft can only check loaded libraries; parts in other libraries that use it will no longer find it."
                    ));
            }
            pcbcraft_chrome::controls::collapsing(ui, format!("delete_{noun}_details"), "Details", false, None, |ui| {
                ui.label(&draft.path);
                ui.label(format!("{}/{}", draft.plan.removal().library, draft.plan.removal().id));
            });
            if let Some(error) = &draft.error {
                ui.colored_label(pcbcraft_chrome::Tokens::get().error, error);
            }
        });
        if action.primary {
            match self.confirm_library_item_delete(ctx, &draft, draft.plan.token()) {
                Ok(()) => {}
                Err(error) => {
                    draft.error = Some(error);
                    self.dialog = Dialog::DeleteLibraryItem(Box::new(draft));
                }
            }
        } else if !action.close {
            self.dialog = Dialog::DeleteLibraryItem(Box::new(draft));
        } else {
            self.library_sources.item_delete_canceled = true;
        }
    }
    /// Live clients discover a confirmation token only after disk inspection completes.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn inspect_library_item_deletion(&self) -> serde_json::Value {
        if let Dialog::DeleteLibraryItem(draft) = &self.dialog {
            json!({"phase":"review","source":draft.source,"library":draft.plan.removal().library,"id":draft.plan.removal().id,"kind":draft.plan.removal().kind,"revisions":draft.plan.removal().revisions,"token":draft.plan.token(),"error":draft.error})
        } else {
            json!({"phase":if self.library_sources.item_delete_pending {"working"} else {"idle"}})
        }
    }
    /// Explicit live confirmation/cancellation shares GUI validation; a missing token cannot delete.
    /// `command` is the live command that was called: a pending or shown deletion accepts only
    /// the command for its own kind, so `app.library_delete_part` cannot confirm or cancel a
    /// symbol deletion, even while its files are still being reviewed.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn library_item_delete_phase(&mut self, ctx: &egui::Context, command: &str, phase: &str, token: Option<&str>) -> Result<(), String> {
        let owner = match &self.dialog {
            Dialog::DeleteLibraryItem(draft) => Some(draft.command()),
            _ => self.library_sources.item_delete_pending.then_some(self.library_sources.item_delete_command),
        };
        if let Some(owner) = owner
            && owner != command
            && matches!(phase, "cancel" | "confirm")
        {
            return Err(format!("This deletion belongs to {owner}; use it to confirm or cancel."));
        }
        match phase {
            "cancel" => {
                self.library_sources.item_delete_canceled = true;
                if matches!(self.dialog, Dialog::DeleteLibraryItem(_)) {
                    self.dialog = Dialog::None;
                }
                Ok(())
            }
            "confirm" => {
                let Dialog::DeleteLibraryItem(draft) = &self.dialog else { return Err("Prepare and inspect a deletion first.".into()) };
                let draft = draft.clone();
                self.confirm_library_item_delete(ctx, &draft, token.ok_or("A reviewed deletion token is required.")?)?;
                self.dialog = Dialog::None;
                Ok(())
            }
            _ => Err("Choose prepare, confirm or cancel.".into()),
        }
    }
}

#[cfg(all(test, any(unix, windows), not(target_arch = "wasm32")))]
pub(crate) mod tests {
    use super::*;
    use pcbcraft_engine::{
        authoring::publishing::Publication,
        library::sources::Kind,
        part_authoring::{Record, Session},
    };
    use std::time::{Duration, Instant};
    /// A published original native record has a writable real folder and no open authoring tab.
    #[allow(clippy::unwrap_used, clippy::panic)]
    pub(crate) fn fixture() -> (tempfile::TempDir, PcbApp, Key) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("library");
        let manifest = pcbcraft_engine::authoring::publishing::new_library("item-delete", "Item delete", "MIT OR Apache-2.0").unwrap();
        pcbcraft_storage::library::publishing::create(&root, &manifest).unwrap();
        let record =
            Session::new(Record::new_part(None).unwrap(), false).unwrap().prepare(&sources::Catalog::bundled(), &manifest, 0, false, false).unwrap();
        pcbcraft_storage::library::publishing::publish(&root, &record).unwrap();
        let address = record.reference();
        let key = Key { library: address.library, id: address.id, revision: 1, kind: Kind::Part };
        let mut app = PcbApp::default();
        app.session.apply("project.new", &json!({})).unwrap();
        app.session.install_library_source("deletable-item", Arc::new(pcbcraft_storage::library::load(&root).unwrap())).unwrap();
        app.library_sources.registered.push(Registration {
            source: "deletable-item".into(),
            path: root.to_str().unwrap().into(),
            name: "Item delete".into(),
            writable: true,
        });
        app.place_library_workspace(&egui::Context::default(), pcbcraft_chrome::workspace::Placement::Here).unwrap();
        app.run_window_command(
            &egui::Context::default(),
            "app.library_browse",
            &json!({"view":app.views.active.id().0,"source":"deletable-item","item":key.id}),
        )
        .unwrap();
        (temp, app, key)
    }
    /// Worker inspection must retire its single source-operation slot without joining the UI.
    pub(crate) fn finish(app: &mut PcbApp, ctx: &egui::Context) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.library_sources.mutating() && Instant::now() < deadline {
            app.poll_library_mutation(ctx);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(!app.library_sources.mutating());
    }
    /// Ribbon deletion opens the reviewed form and Cancel preserves every native record and
    /// project snapshot. Item deletion is distinct from the whole-library source action.
    #[test]
    fn item_delete_ribbon_review_cancel_preserves_files_and_project() {
        use egui_kittest::{Harness, kittest::Queryable};
        let (_temp, app, key) = fixture();
        let snapshot = app.session.snapshot().unwrap();
        let mut h =
            Harness::builder().with_max_steps(64).with_size(egui::vec2(1800., 1000.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();
        h.get_by_label("Delete selected part").click();
        h.run();
        let ctx = h.ctx.clone();
        finish(h.state_mut(), &ctx);
        h.run();
        let inspection = h.state().inspect_library_item_deletion();
        assert_eq!(inspection["phase"], "review");
        assert_eq!(inspection["revisions"], json!([1]));
        h.get_by_label("Cancel").click();
        h.run();
        assert!(matches!(h.state().dialog, Dialog::None));
        assert!(h.state().session.libraries().item(&key).is_ok());
        assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
    }
    /// Live confirmation needs the exact reviewed token and generation. Known open owner and
    /// dependent drafts block deletion before a file worker is launched.
    #[test]
    fn tokens_open_documents_and_catalog_changes_are_rechecked() {
        let (_temp, mut app, key) = fixture();
        let ctx = egui::Context::default();
        let record = app.session.libraries().item(&key).unwrap().part().unwrap();
        let id = app.library_editors.open_part(Record::Part((*record).clone()), true, Some("deletable-item".into())).unwrap();
        assert!(app.begin_library_item_delete(&ctx, "deletable-item", &key).unwrap_err().contains("Close"));
        assert!(!app.library_sources.mutating());
        app.library_editors.close_part(id, false).unwrap();
        app.run_window_command(&ctx, "app.library_delete_part", &json!({"view":app.views.active.id().0,"phase":"prepare"})).unwrap();
        finish(&mut app, &ctx);
        let token = app.inspect_library_item_deletion()["token"].as_str().unwrap().to_owned();
        assert!(
            app.run_window_command(&ctx, "app.library_delete_part", &json!({"view":app.views.active.id().0,"phase":"confirm","token":"wrong"}))
                .unwrap_err()
                .contains("stale")
        );
        let manifest = pcbcraft_engine::authoring::publishing::new_library("changed", "Changed", "MIT OR Apache-2.0").unwrap();
        app.session
            .install_library_source("changed", Arc::new(NativeSource::load(&sources::Documents::from([("library.json".into(), manifest)])).unwrap()))
            .unwrap();
        assert!(
            app.run_window_command(&ctx, "app.library_delete_part", &json!({"view":app.views.active.id().0,"phase":"confirm","token":token}))
                .unwrap_err()
                .contains("stale")
        );
        app.run_window_command(&ctx, "app.library_delete_part", &json!({"view":app.views.active.id().0,"phase":"cancel"})).unwrap();
        assert!(matches!(app.dialog, Dialog::None));
        assert!(app.session.libraries().item(&key).is_ok());
    }
    /// Cancellation of a pending inspection does not reopen its confirmation after completion.
    #[test]
    fn canceled_inspection_does_not_restore_a_stale_dialog() {
        let (_temp, mut app, key) = fixture();
        let ctx = egui::Context::default();
        app.begin_library_item_delete(&ctx, "deletable-item", &key).unwrap();
        app.library_item_delete_phase(&ctx, "app.library_delete_part", "cancel", None).unwrap();
        finish(&mut app, &ctx);
        assert!(matches!(app.dialog, Dialog::None));
        assert!(app.session.libraries().item(&key).is_ok());
    }
    /// The worker's refreshed snapshot removes stale row selection without touching project
    /// history, and refresh failure makes the registration unavailable rather than showing old data.
    #[test]
    fn completion_refreshes_rows_and_failed_refresh_is_unavailable() {
        use egui_kittest::Harness;
        let (_temp, app, key) = fixture();
        let snapshot = app.session.snapshot().unwrap();
        let mut h =
            Harness::builder().with_max_steps(64).with_size(egui::vec2(1800., 1000.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();
        let path = h.state().library_sources.registered[0].path.clone();
        let documents =
            sources::Documents::from([("library.json".into(), std::fs::read_to_string(std::path::Path::new(&path).join("library.json")).unwrap())]);
        let loaded = Arc::new(NativeSource::load(&documents).unwrap());
        let (send, receive) = mpsc::channel();
        send.send(Ok(Outcome::ItemFinished { source: "deletable-item".into(), path: path.clone(), result: Ok(loaded), error: None })).unwrap();
        h.state_mut().library_sources.mutation = Some(Job { receive });
        let ctx = h.ctx.clone();
        h.state_mut().poll_library_mutation(&ctx);
        h.run();
        assert!(h.state().session.libraries().item(&key).is_err());
        assert!(h.state().inspect_library_workspace(h.state().views.active.library.as_ref().unwrap())["selected"].is_null());
        assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
        let (send, receive) = mpsc::channel();
        send.send(Ok(Outcome::ItemFinished {
            source: "deletable-item".into(),
            path,
            result: Err("Refresh failed".into()),
            error: Some("Trash uncertain".into()),
        }))
        .unwrap();
        h.state_mut().library_sources.mutation = Some(Job { receive });
        h.state_mut().poll_library_mutation(&ctx);
        assert_eq!(h.state().library_sources.statuses["deletable-item"], "Refresh failed");
        assert_eq!(h.state().message.as_deref(), Some("Trash uncertain"));
        assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
    }
    /// Recheck an already reviewed item as well as new requests after a failed read.
    #[test]
    #[allow(clippy::panic)]
    fn failed_refresh_blocks_item_deletion_until_reloaded() {
        let (_temp, mut app, key) = fixture();
        let ctx = egui::Context::default();
        let prepare = |app: &mut PcbApp| app.begin_library_item_delete(&ctx, "deletable-item", &key);
        prepare(&mut app).unwrap();
        finish(&mut app, &ctx);
        let Dialog::DeleteLibraryItem(draft) = std::mem::take(&mut app.dialog) else { panic!() };
        app.refresh_test_folder(&ctx, true);
        assert!(prepare(&mut app).is_err());
        assert!(app.confirm_library_item_delete(&ctx, &draft, draft.plan.token()).is_err());
        assert!(!app.library_sources.mutating());
        app.refresh_test_folder(&ctx, false);
        prepare(&mut app).unwrap();
        finish(&mut app, &ctx);
        assert!(matches!(app.dialog, Dialog::DeleteLibraryItem(_)));
    }
    /// A deletion that rereads the folder ends an earlier failed read: the source is reported
    /// available again, so Delete library is offered without another Refresh.
    #[test]
    fn completion_after_a_failed_read_reports_the_library_available_again() {
        let (_temp, mut app, _key) = fixture();
        let ctx = egui::Context::default();
        app.refresh_test_folder(&ctx, true);
        let path = app.library_sources.registered[0].path.clone();
        let loaded = Arc::new(pcbcraft_storage::library::load(std::path::Path::new(&path)).unwrap());
        let (send, receive) = mpsc::channel();
        send.send(Ok(Outcome::ItemFinished { source: "deletable-item".into(), path, result: Ok(loaded), error: None })).unwrap();
        app.library_sources.mutation = Some(Job { receive });
        app.poll_library_mutation(&ctx);
        assert!(!app.library_sources.kept_last_loaded(app.session.libraries(), "deletable-item"));
        assert_eq!(app.library_sources.statuses["deletable-item"], "Available");
    }
    /// A writable folder library with one published original symbol, selected in Browse.
    #[allow(clippy::unwrap_used)]
    pub(crate) fn symbol_fixture() -> (tempfile::TempDir, PcbApp, Key) {
        use pcbcraft_engine::authoring::{Item, Kind as EditorKind, publishing::prepare};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("library");
        let manifest = pcbcraft_engine::authoring::publishing::new_library("symbol-delete", "Symbol delete", "MIT OR Apache-2.0").unwrap();
        pcbcraft_storage::library::publishing::create(&root, &manifest).unwrap();
        let prepared = prepare(Arc::new(Item::new(EditorKind::Symbol).unwrap()), &manifest, 0, None, false).unwrap();
        pcbcraft_storage::library::publishing::publish(&root, &prepared).unwrap();
        let address = prepared.reference();
        let key = Key { library: address.library, id: address.id, revision: 1, kind: Kind::Symbol };
        let mut app = PcbApp::default();
        app.session.apply("project.new", &json!({})).unwrap();
        app.session.install_library_source("deletable-symbol", Arc::new(pcbcraft_storage::library::load(&root).unwrap())).unwrap();
        app.library_sources.registered.push(Registration {
            source: "deletable-symbol".into(),
            path: root.to_str().unwrap().into(),
            name: "Symbol delete".into(),
            writable: true,
        });
        app.place_library_workspace(&egui::Context::default(), pcbcraft_chrome::workspace::Placement::Here).unwrap();
        app.run_window_command(
            &egui::Context::default(),
            "app.library_browse",
            &json!({"view":app.views.active.id().0,"source":"deletable-symbol","item":key.id}),
        )
        .unwrap();
        (temp, app, key)
    }
    /// **Delete symbol** opens a review titled for the symbol that says only loaded libraries
    /// were checked; Cancel keeps the symbol and the project (#707).
    #[test]
    fn symbol_delete_ribbon_review_names_the_loaded_library_limit() {
        use egui_kittest::{Harness, kittest::Queryable};
        let (_temp, app, key) = symbol_fixture();
        let snapshot = app.session.snapshot().unwrap();
        let mut h =
            Harness::builder().with_max_steps(64).with_size(egui::vec2(1800., 1000.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();
        assert!(h.query_by_label("Delete selected part").is_none(), "Delete part stays disabled for a symbol");
        h.get_by_label("Delete selected symbol").click();
        h.run();
        let ctx = h.ctx.clone();
        finish(h.state_mut(), &ctx);
        h.run();
        let inspection = h.state().inspect_library_item_deletion();
        assert_eq!(inspection["phase"], "review");
        assert_eq!(inspection["kind"], "symbol");
        assert!(h.query_by_label_contains("PCBcraft can only check loaded libraries").is_some());
        let report = h.state().dialog_report().unwrap().to_json();
        assert_eq!(report["title"], "Delete symbol");
        assert_eq!(report["dismiss"], "delete_library_symbol:cancel");
        h.get_by_label("Cancel").click();
        h.run();
        assert!(matches!(h.state().dialog, Dialog::None));
        assert!(h.state().session.libraries().item(&key).is_ok());
        assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
    }
    /// Each live command acts only on its own kind: the part command refuses a selected symbol
    /// and can't confirm or cancel a symbol review, while the symbol command can (#707).
    #[test]
    fn live_symbol_deletion_uses_its_own_command() {
        let (_temp, mut app, key) = symbol_fixture();
        let ctx = egui::Context::default();
        let view = app.views.active.id().0;
        assert!(app.run_window_command(&ctx, "app.library_delete_part", &json!({"view":view})).unwrap_err().contains("generic or orderable part"));
        app.run_window_command(&ctx, "app.library_delete_symbol", &json!({"view":view,"phase":"prepare"})).unwrap();
        finish(&mut app, &ctx);
        let token = app.inspect_library_item_deletion()["token"].as_str().unwrap().to_owned();
        for phase in ["confirm", "cancel"] {
            let error = app.run_window_command(&ctx, "app.library_delete_part", &json!({"view":view,"phase":phase,"token":token})).unwrap_err();
            assert!(error.contains("app.library_delete_symbol"), "{error}");
            assert!(matches!(app.dialog, Dialog::DeleteLibraryItem(_)));
        }
        app.run_window_command(&ctx, "app.library_delete_symbol", &json!({"view":view,"phase":"cancel"})).unwrap();
        assert!(matches!(app.dialog, Dialog::None));
        assert!(app.session.libraries().item(&key).is_ok());
    }
    /// A part draft that uses the symbol, or the symbol's own open document, blocks deletion
    /// before a file worker starts, and disables **Delete symbol** (#707).
    #[test]
    fn open_symbol_document_and_part_drafts_block_symbol_deletion() {
        let (_temp, mut app, key) = symbol_fixture();
        let ctx = egui::Context::default();
        let reference = pcbcraft_engine::library::parts::Reference { library: key.library.clone(), id: key.id.clone(), revision: 1 };
        let draft = app.library_editors.open_part(Record::new_part(Some(reference)).unwrap(), false, None).unwrap();
        assert!(app.item_drafts_open(&key));
        assert!(app.begin_library_item_delete(&ctx, "deletable-symbol", &key).unwrap_err().contains("part drafts"));
        assert!(!app.library_sources.mutating());
        app.library_editors.close_part(draft, true).unwrap();
        assert!(!app.item_drafts_open(&key));
        app.run_window_command(&ctx, "app.library_catalog_edit", &json!({"view":app.views.active.id().0})).unwrap();
        assert!(app.item_drafts_open(&key));
        assert!(app.begin_library_item_delete(&ctx, "deletable-symbol", &key).unwrap_err().contains("Symbol Editor"));
        assert!(!app.library_sources.mutating());
    }
    /// While a symbol deletion is still being reviewed on its worker, before the dialog opens,
    /// the part command can't cancel it; the symbol command still can (#707).
    #[test]
    fn pending_symbol_deletion_ignores_the_part_command() {
        let (_temp, mut app, key) = symbol_fixture();
        let ctx = egui::Context::default();
        let view = app.views.active.id().0;
        app.begin_library_item_delete(&ctx, "deletable-symbol", &key).unwrap();
        let error = app.run_window_command(&ctx, "app.library_delete_part", &json!({"view":view,"phase":"cancel"})).unwrap_err();
        assert!(error.contains("app.library_delete_symbol"), "{error}");
        assert!(!app.library_sources.item_delete_canceled);
        finish(&mut app, &ctx);
        assert!(matches!(app.dialog, Dialog::DeleteLibraryItem(_)), "the review still opens");
        app.run_window_command(&ctx, "app.library_delete_symbol", &json!({"view":view,"phase":"cancel"})).unwrap();
        assert!(matches!(app.dialog, Dialog::None));
    }
    /// `app.library_delete_symbol` refuses a selected part and starts no worker (#707).
    #[test]
    fn symbol_command_refuses_a_selected_part() {
        let (_temp, mut app, key) = fixture();
        let ctx = egui::Context::default();
        let error = app.run_window_command(&ctx, "app.library_delete_symbol", &json!({"view":app.views.active.id().0})).unwrap_err();
        assert!(error.contains("Select a symbol"), "{error}");
        assert!(!app.library_sources.mutating());
        assert!(app.session.libraries().item(&key).is_ok());
    }
    /// A writable folder library with one published original footprint, selected in Browse.
    #[allow(clippy::unwrap_used)]
    pub(crate) fn footprint_fixture() -> (tempfile::TempDir, PcbApp, Key) {
        use pcbcraft_engine::authoring::{Item, Kind as EditorKind, publishing::prepare};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("library");
        let manifest = pcbcraft_engine::authoring::publishing::new_library("footprint-delete", "Footprint delete", "MIT OR Apache-2.0").unwrap();
        pcbcraft_storage::library::publishing::create(&root, &manifest).unwrap();
        let prepared = prepare(Arc::new(Item::new(EditorKind::Footprint).unwrap()), &manifest, 0, None, false).unwrap();
        pcbcraft_storage::library::publishing::publish(&root, &prepared).unwrap();
        let address = prepared.reference();
        let key = Key { library: address.library, id: address.id, revision: 1, kind: Kind::Footprint };
        let mut app = PcbApp::default();
        app.session.apply("project.new", &json!({})).unwrap();
        app.session.install_library_source("deletable-footprint", Arc::new(pcbcraft_storage::library::load(&root).unwrap())).unwrap();
        app.library_sources.registered.push(Registration {
            source: "deletable-footprint".into(),
            path: root.to_str().unwrap().into(),
            name: "Footprint delete".into(),
            writable: true,
        });
        app.place_library_workspace(&egui::Context::default(), pcbcraft_chrome::workspace::Placement::Here).unwrap();
        app.run_window_command(
            &egui::Context::default(),
            "app.library_browse",
            &json!({"view":app.views.active.id().0,"source":"deletable-footprint","item":key.id}),
        )
        .unwrap();
        (temp, app, key)
    }
    /// **Delete footprint** opens a review titled for the footprint that says only loaded
    /// libraries were checked and that reference images and 3D models stay; the part and
    /// symbol tools stay disabled, and Cancel keeps the footprint and the project (#707).
    #[test]
    fn footprint_delete_ribbon_review_names_what_is_kept() {
        use egui_kittest::{Harness, kittest::Queryable};
        let (_temp, app, key) = footprint_fixture();
        let snapshot = app.session.snapshot().unwrap();
        let mut h =
            Harness::builder().with_max_steps(64).with_size(egui::vec2(1800., 1000.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();
        assert!(h.query_by_label("Delete selected part").is_none(), "Delete part stays disabled for a footprint");
        assert!(h.query_by_label("Delete selected symbol").is_none(), "Delete symbol stays disabled for a footprint");
        h.get_by_label("Delete selected footprint").click();
        h.run();
        let ctx = h.ctx.clone();
        finish(h.state_mut(), &ctx);
        h.run();
        let inspection = h.state().inspect_library_item_deletion();
        assert_eq!(inspection["phase"], "review");
        assert_eq!(inspection["kind"], "footprint");
        assert!(h.query_by_label_contains("PCBcraft can only check loaded libraries").is_some());
        assert!(h.query_by_label_contains("reference images and 3D models").is_some());
        let report = h.state().dialog_report().unwrap().to_json();
        assert_eq!(report["title"], "Delete footprint");
        assert_eq!(report["dismiss"], "delete_library_footprint:cancel");
        h.get_by_label("Cancel").click();
        h.run();
        assert!(matches!(h.state().dialog, Dialog::None));
        assert!(h.state().session.libraries().item(&key).is_ok());
        assert!(Arc::ptr_eq(&snapshot, &h.state().session.snapshot().unwrap()));
    }
    /// Each live command acts only on its own kind: the symbol command refuses a selected
    /// footprint, and neither the part nor the symbol command can confirm or cancel a footprint
    /// review, while the footprint command can (#707).
    #[test]
    fn live_footprint_deletion_uses_its_own_command() {
        let (_temp, mut app, key) = footprint_fixture();
        let ctx = egui::Context::default();
        let view = app.views.active.id().0;
        assert!(app.run_window_command(&ctx, "app.library_delete_symbol", &json!({"view":view})).unwrap_err().contains("Select a symbol"));
        app.run_window_command(&ctx, "app.library_delete_footprint", &json!({"view":view,"phase":"prepare"})).unwrap();
        finish(&mut app, &ctx);
        let token = app.inspect_library_item_deletion()["token"].as_str().unwrap().to_owned();
        for command in ["app.library_delete_part", "app.library_delete_symbol"] {
            for phase in ["confirm", "cancel"] {
                let error = app.run_window_command(&ctx, command, &json!({"view":view,"phase":phase,"token":token})).unwrap_err();
                assert!(error.contains("app.library_delete_footprint"), "{command} {phase}: {error}");
                assert!(matches!(app.dialog, Dialog::DeleteLibraryItem(_)));
            }
        }
        app.run_window_command(&ctx, "app.library_delete_footprint", &json!({"view":view,"phase":"cancel"})).unwrap();
        assert!(matches!(app.dialog, Dialog::None));
        assert!(app.session.libraries().item(&key).is_ok());
    }
    /// A part draft with a package using the footprint, or the footprint's own open document,
    /// blocks deletion before a file worker starts (#707). The disabled tool is covered by
    /// `delete_footprint_tooltip_names_the_refusal`.
    #[test]
    #[allow(clippy::panic)]
    fn open_footprint_document_and_part_drafts_block_footprint_deletion() {
        let (_temp, mut app, key) = footprint_fixture();
        let ctx = egui::Context::default();
        let mut record = Record::new_part(None).unwrap();
        let Record::Part(part) = &mut record else { panic!() };
        let footprint = pcbcraft_engine::library::parts::Reference { library: key.library.clone(), id: key.id.clone(), revision: 1 };
        part.packages.insert(
            "default".into(),
            pcbcraft_engine::library::parts::Package {
                name: "Default".into(),
                footprint,
                mapping: Default::default(),
                unconnected_pads: Vec::new(),
                model: None,
            },
        );
        let draft = app.library_editors.open_part(record, false, None).unwrap();
        assert!(app.item_drafts_open(&key));
        assert!(app.begin_library_item_delete(&ctx, "deletable-footprint", &key).unwrap_err().contains("part drafts that use this footprint"));
        assert!(!app.library_sources.mutating());
        app.library_editors.close_part(draft, true).unwrap();
        assert!(!app.item_drafts_open(&key));
        app.run_window_command(&ctx, "app.library_catalog_edit", &json!({"view":app.views.active.id().0})).unwrap();
        assert!(app.item_drafts_open(&key));
        assert!(app.begin_library_item_delete(&ctx, "deletable-footprint", &key).unwrap_err().contains("Footprint Editor"));
        assert!(!app.library_sources.mutating());
    }
}
