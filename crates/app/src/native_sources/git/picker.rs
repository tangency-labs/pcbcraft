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
    found: Option<Discovery>,
    selected: Option<usize>,
    task: Option<(Arc<AtomicBool>, mpsc::Receiver<Reply>)>,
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
    pub(in crate::native_sources) fn cancel(&self) {
        if let Some((cancel, _)) = &self.task {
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
                let _ = send.send(result);
                ctx.request_repaint();
            })
            .map_err(|e| e.to_string())?;
        self.task = Some((cancel, receive));
        Ok(())
    }
    pub(in crate::native_sources) fn show(&mut self, ui: &mut egui::Ui, form: &mut Selection, enabled: bool, error: &mut Option<String>) {
        if let Some((cancel, receive)) = &self.task {
            match receive.try_recv() {
                Err(mpsc::TryRecvError::Empty) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Looking for libraries…");
                        if controls::named_button(ui, !cancel.load(Ordering::Relaxed), "Cancel fetch", "add_connection:cancel_fetch").clicked() {
                            self.cancel();
                        }
                    });
                    return;
                }
                result => {
                    let cancelled = cancel.load(Ordering::Relaxed);
                    self.task = None;
                    if cancelled {
                        *error = Some("Discovery cancelled".into());
                    } else {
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
                            Ok(Reply::Found(Ok(found))) => {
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
                    let changed = Selection { origin: form.origin.clone(), reference, folder: String::new() };
                    self.back();
                    *error = self.start(ui.ctx(), Some(changed)).err();
                    return;
                }
                if found.libraries.len() > 1 {
                    let title = self.selected.map_or_else(|| "Choose a library".into(), |i| label(&found.libraries[i]));
                    controls::Choice::from_label("Library").width(310.).selected_text(title).show_ui(ui, |ui| {
                        for (i, library) in found.libraries.iter().enumerate() {
                            if ui.selectable_value(&mut self.selected, Some(i), label(library)).changed() {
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
