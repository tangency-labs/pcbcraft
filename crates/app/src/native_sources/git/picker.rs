//! Disposable repository discovery, separate from the validated registration worker.
use super::*;
use pcbcraft_chrome::{controls, library_workspace as chrome};
use pcbcraft_storage::library::git::{Discovery, LibraryChoice, discover};

#[derive(Debug)]
enum Reply {
    Folder(Option<std::path::PathBuf>),
    Found(Result<Discovery, String>),
}

#[derive(Debug, Default)]
pub(in crate::native_sources) struct Picker {
    advanced: bool,
    pub(in crate::native_sources) slot: Arc<AtomicBool>,
    found: Option<Discovery>,
    selected: Option<usize>,
    task: Option<(Arc<AtomicBool>, mpsc::Receiver<Reply>)>,
}

// The worker, not the disposable dialog, owns admission until the native picker or Git returns.
struct Permit(Arc<AtomicBool>);

impl Permit {
    fn acquire(slot: &Arc<AtomicBool>) -> Result<Self, String> {
        slot.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .map_err(|_| "Finish the previous repository picker or discovery first")?;
        Ok(Self(slot.clone()))
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl Drop for Picker {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn ref_label(reference: &str) -> String {
    if let Some(tag) = reference.strip_prefix("refs/tags/") {
        format!("Tag: {tag}")
    } else if let Some(branch) = reference.strip_prefix("refs/heads/") {
        format!("Branch: {branch}")
    } else {
        "Choose a branch or tag".into()
    }
}

fn label(library: &LibraryChoice) -> String {
    let path = if library.folder.is_empty() { "/" } else { &library.folder };
    format!("{} — {path}", library.name)
}

impl Picker {
    pub(in crate::native_sources) fn busy(&self) -> bool {
        self.task.is_some()
    }
    pub(in crate::native_sources) fn can_submit(&self) -> bool {
        !self.busy() && (self.found.is_none() || self.selected.is_some() || self.retry_reference().is_some())
    }
    fn retry_reference(&self) -> Option<&str> {
        let found = self.found.as_ref()?;
        (found.commit.is_empty() && !found.reference.is_empty()).then_some(&found.reference)
    }
    pub(in crate::native_sources) fn test_input(&self, form: &Selection) -> Selection {
        let mut input = form.clone();
        if let Some(reference) = self.retry_reference() {
            input.reference = reference.into();
        }
        input
    }
    pub(in crate::native_sources) fn cancel(&mut self) {
        if let Some((cancel, _)) = self.task.take() {
            cancel.store(true, Ordering::Relaxed);
        }
    }
    pub(in crate::native_sources) fn back(&mut self) -> bool {
        self.selected = None;
        self.found.take().is_some()
    }
    pub(in crate::native_sources) fn preview(&self) -> Option<&Discovery> {
        self.selected?;
        self.found.as_ref()
    }
    pub(in crate::native_sources) fn start(&mut self, ctx: &egui::Context, selection: Option<Selection>) -> Result<(), String> {
        if self.busy() {
            return Err("Discovery is already running".into());
        }
        let permit = Permit::acquire(&self.slot)?;
        // Keep the chooser across errors and cancellation, but invalidate the old preview immediately.
        if let (Some(found), Some(input)) = (&mut self.found, &selection) {
            let references = std::mem::take(&mut found.references);
            *found = Discovery::default();
            found.references = references;
            found.reference.clone_from(&input.reference);
        }
        self.selected = None;
        let (send, receive) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker = cancel.clone();
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("pcbcraft-git-discovery".into())
            .spawn(move || {
                let result = match selection {
                    None => Reply::Folder(rfd::FileDialog::new().set_title("Choose Git repository").pick_folder()),
                    Some(selection) => Reply::Found(discover(&selection, &worker)),
                };
                drop(permit);
                let _ = send.send(result);
                ctx.request_repaint();
            })
            .map_err(|e| e.to_string())?;
        self.task = Some((cancel, receive));
        Ok(())
    }
    pub(in crate::native_sources) fn show(&mut self, ui: &mut egui::Ui, form: &mut Selection, enabled: bool, error: &mut Option<String>) {
        if let Some((_, receive)) = &self.task {
            match receive.try_recv() {
                Err(mpsc::TryRecvError::Empty) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Looking for libraries…");
                        if controls::named_button(ui, true, "Cancel fetch", "add_connection:cancel_fetch").clicked() {
                            self.cancel();
                            *error = Some("Discovery cancelled. Close any open folder picker before trying again.".into());
                        }
                    });
                    return;
                }
                result => {
                    self.task = None;
                    match result {
                        Ok(Reply::Folder(Some(path))) => {
                            if let Some(path) = path.to_str() {
                                form.origin = path.into();
                                form.folder.clear();
                                form.reference.clear();
                                *error = self.start(ui.ctx(), Some(form.clone())).err();
                            } else {
                                *error = Some("Choose a UTF-8 repository path".into());
                            }
                        }
                        Ok(Reply::Folder(None)) => (),
                        Ok(Reply::Found(Ok(mut found))) => {
                            if let Some(previous) = self.found.take() {
                                found.references = previous.references;
                            }
                            self.selected = (found.libraries.len() == 1).then_some(0);
                            self.found = Some(found);
                            *error = None;
                        }
                        Ok(Reply::Found(Err(message))) => *error = Some(message),
                        Err(_) => *error = Some("Git discovery worker disconnected".into()),
                    }
                }
            }
        }
        ui.add_enabled_ui(enabled && !self.busy(), |ui| {
            if let Some(found) = &self.found {
                chrome::detail(ui, "Origin", &form.origin);
                let mut reference = found.reference.clone();
                controls::Choice::from_label("Revision").width(310.).selected_text(ref_label(&reference)).show_ui(ui, |ui| {
                    for name in &found.references {
                        if ui.selectable_value(&mut reference, name.clone(), ref_label(name)).changed() {
                            ui.close();
                        }
                    }
                });
                if reference != found.reference {
                    let changed = Selection { origin: form.origin.clone(), reference, folder: form.folder.clone() };
                    *error = self.start(ui.ctx(), Some(changed)).err();
                    return;
                }
                if found.libraries.len() > 1 {
                    let title = self.selected.map_or_else(|| "Choose a library".into(), |i| label(&found.libraries[i]));
                    controls::Choice::from_label("Library").width(310.).selected_text(title).show_ui(ui, |ui| {
                        for (i, library) in found.libraries.iter().enumerate() {
                            if ui.selectable_value(&mut self.selected, Some(i), label(library)).changed() {
                                *error = None;
                                ui.close();
                            }
                        }
                    });
                }
                if let Some(warning) = &found.warning {
                    ui.label(warning);
                }
                if let Some(i) = self.selected {
                    let library = &found.libraries[i];
                    chrome::detail(ui, "Library", &format!("{} ({})", library.name, library.id));
                    chrome::detail(ui, "Path", if library.folder.is_empty() { "/" } else { &library.folder });
                    chrome::detail(ui, "Resolved revision", &found.commit);
                    ui.label(egui::RichText::new(SHARED_ORIGIN_NOTE).small());
                    ui.label("Connect validates the records before saving this read-only library.");
                }
            } else {
                let origin_label = ui.label("Repository URL or absolute path (no credentials)");
                let origin = controls::text(ui, &mut form.origin).labelled_by(origin_label.id);
                if origin.changed() && !self.advanced {
                    form.reference.clear();
                    form.folder.clear();
                }
                pcbcraft_chrome::automation::publish_enabled(ui, &origin, "add_connection:git:origin", enabled);
                ui.horizontal(|ui| {
                    if controls::named_button(ui, enabled, "Browse…", "add_connection:git:browse").clicked() {
                        *error = self.start(ui.ctx(), None).err();
                    }
                    if controls::named_button(ui, enabled, "Advanced", "add_connection:git:advanced").clicked() {
                        self.advanced = !self.advanced;
                    }
                });
                if self.advanced {
                    form_fields(ui, form, enabled);
                    ui.label("Enter . for the repository root only, or leave the subfolder blank to search.");
                }
                ui.label("Uses your local Git authentication. Leave the revision blank for the default branch.");
            }
        });
    }
    pub(in crate::native_sources) fn selection(&self, form: &Selection) -> Option<Selection> {
        let found = self.found.as_ref()?;
        Some(Selection {
            origin: form.origin.clone(),
            reference: found.reference.clone(),
            folder: found.libraries.get(self.selected?)?.folder.clone(),
        })
    }
}

#[test]
fn failed_revision_switch_retries_the_chosen_tag_without_a_stale_preview() {
    let mut picker = Picker::default();
    let mut initial = Discovery::default();
    initial.reference = "refs/heads/stable".into();
    initial.references = vec![initial.reference.clone(), "refs/tags/gone".into()];
    initial.commit = "a".repeat(40);
    initial.libraries.push(LibraryChoice { folder: String::new(), name: "Fixture".into(), id: "fixture".into() });
    picker.found = Some(initial);
    picker.selected = Some(0);
    let form = default_selection();
    let request = Selection { reference: "refs/tags/gone".into(), ..form.clone() };
    // An unavailable origin forces a deterministic worker error without network access.
    picker.start(&egui::Context::default(), Some(request.clone())).unwrap();
    let (_, receive) = picker.task.take().unwrap();
    assert!(matches!(receive.recv().unwrap(), Reply::Found(Err(_))));
    assert!(picker.preview().is_none() && picker.selection(&form).is_none());
    assert!(picker.found.as_ref().unwrap().libraries.is_empty());
    assert_eq!(picker.found.as_ref().unwrap().references, ["refs/heads/stable", "refs/tags/gone"]);
    assert!(picker.can_submit());
    assert_eq!(picker.test_input(&form).reference, request.reference);
    assert!(picker.back());
    assert!(picker.test_input(&form).reference.is_empty());
}

#[test]
fn cancelling_or_dropping_picker_discards_late_reply_but_retains_worker_limit() {
    let slot = Arc::new(AtomicBool::new(false));
    for close in [false, true] {
        let permit = Permit::acquire(&slot).unwrap();
        let (send, receive) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let mut picker = Picker::default();
        picker.slot.clone_from(&slot);
        picker.task = Some((cancel.clone(), receive));
        if close {
            drop(picker);
        } else {
            picker.cancel();
            assert!(!picker.busy());
        }
        assert!(cancel.load(Ordering::Relaxed));
        assert!(send.send(Reply::Folder(None)).is_err());
        assert!(Permit::acquire(&slot).is_err());
        drop(permit);
        assert!(Permit::acquire(&slot).is_ok());
    }
}
