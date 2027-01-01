//! Named project arrangements coordinate presentation and user-local restoration.
//! The engine remains the sole owner of electrical data and undo history.

mod edit;
mod model;
pub(super) use edit::Edit;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
use crate::{Dialog, PcbApp};
use model::{Arrangement, ProjectArrangements};
pub(super) use model::{PanelState, SavedHost, SavedLayout, Snapshot, WindowBounds, valid_name};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub(super) const STORAGE_KEY: &str = "pcbcraft.project_arrangements.v2";
const LEGACY_STORAGE_KEY: &str = "pcbcraft.project_arrangements";

/// Older editors reject unknown panel fields. Import their layouts without overwriting them.
pub(super) fn load(storage: &dyn eframe::Storage) -> Arrangements {
    let Some(current) = storage.get_string(STORAGE_KEY) else {
        return Arrangements::from_storage(storage.get_string(LEGACY_STORAGE_KEY));
    };
    let mut layouts = Arrangements::from_storage(Some(current));
    if let Some(legacy) = storage.get_string(LEGACY_STORAGE_KEY).filter(|text| text.len() <= MAX_STORAGE) {
        if !layouts.frozen {
            // Parse the older copy only when a particular project's v2 entry fails validation.
            layouts.legacy = Some(legacy);
        } else if let fallback = Arrangements::from_storage(Some(legacy))
            && !fallback.frozen
        {
            // Keep writes disabled so neither copy can be overwritten during recovery.
            layouts.store = fallback.store;
            layouts.notice = Some("Saved arrangements could not be read. Earlier layouts are available for this session only.".into());
        }
    }
    layouts
}

const MAX_STORAGE: usize = 8 * 1024 * 1024;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Store {
    version: u32,
    projects: BTreeMap<String, Value>,
}

impl Default for Store {
    fn default() -> Self {
        Self { version: 1, projects: BTreeMap::new() }
    }
}

/// Actions are deferred until every native host has returned its render slot.
#[derive(Clone, Debug)]
pub(super) enum Action {
    Select(u64),
    Create { name: String, start: Start },
    Rename { id: u64, name: String },
    Remove(u64),
}

/// The source of a new arrangement is explicit and independent of the selected tab's name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Start {
    Current,
    SingleView,
    Copy(u64),
}

#[derive(Debug, Default)]
pub(super) struct Arrangements {
    store: Store,
    legacy: Option<String>,
    current: Option<ProjectArrangements>,
    key: Option<String>,
    project: Option<String>,
    opening: u64,
    frozen: bool,
    protected_record: bool,
    snapshot_limited: bool,
    pub(super) dirty: bool,
    pub(super) last_flush: f64,
    pending: Option<(String, u64, u64, Action)>,
    pub(super) notice: Option<String>,
}

impl Arrangements {
    /// Drop the live arrangement binding, keeping persisted layouts available on reopen.
    pub(super) fn release_project(&mut self) {
        *self = Self {
            store: std::mem::take(&mut self.store),
            legacy: self.legacy.take(),
            frozen: self.frozen,
            dirty: self.dirty,
            last_flush: self.last_flush,
            ..Self::default()
        };
    }

    /// Preserve malformed/newer storage instead of replacing it with startup defaults.
    pub(super) fn from_storage(text: Option<String>) -> Self {
        let Some(text) = text else {
            return Self::default();
        };
        let store = (text.len() <= MAX_STORAGE).then(|| serde_json::from_str::<Store>(&text).ok()).flatten();
        match store.filter(|store| store.version == 1 && store.projects.len() <= 128) {
            Some(store) => Self { store, ..Self::default() },
            None => Self {
                frozen: true,
                notice: Some("Saved arrangements could not be read; the stored record has been preserved.".into()),
                ..Self::default()
            },
        }
    }

    /// Supply a bounded store for eframe's native/browser persistence backend.
    pub(super) fn storage_text(&self) -> Option<String> {
        if self.frozen {
            return None;
        }
        serde_json::to_string(&self.store).ok().filter(|text| text.len() <= MAX_STORAGE)
    }

    /// Labels and identities for the title bar; a project name is not an arrangement identity.
    pub(super) fn tabs(&self) -> Vec<(u64, String)> {
        self.current.as_ref().map_or_else(Vec::new, |record| record.arrangements.iter().map(|a| (a.id, a.name.clone())).collect())
    }

    /// Return the selected arrangement, or zero while no project has been bound.
    pub(super) fn active(&self) -> u64 {
        self.current.as_ref().map_or(0, |record| record.active)
    }

    /// Publish only valid records, retaining unrelated projects and unsupported records.
    fn remember(&mut self) {
        if self.frozen || self.protected_record {
            return;
        }
        let (Some(key), Some(record)) = (&self.key, &self.current) else {
            return;
        };
        if !record.valid() {
            return;
        }
        if !self.store.projects.contains_key(key) && self.store.projects.len() >= 128 {
            self.notice = Some("Arrangement storage is full; this project's layout is retained only for this session.".into());
            return;
        }
        if let Ok(value) = serde_json::to_value(record)
            && self.store.projects.get(key) != Some(&value)
        {
            let previous = self.store.projects.insert(key.clone(), value);
            if self.storage_text().is_none() {
                match previous {
                    Some(value) => {
                        self.store.projects.insert(key.clone(), value);
                    }
                    None => {
                        self.store.projects.remove(key);
                    }
                }
                self.notice = Some("Arrangement storage is full; recent layout changes could not be retained.".into());
            } else {
                self.dirty = true;
            }
        }
    }
}

impl PcbApp {
    /// Capture the main host and detached hosts after their contextual panels have been returned.
    pub(super) fn arrangement_snapshot(&self) -> Option<Snapshot> {
        let mut state = self.views.saved_state(&self.session)?;
        for (host, saved) in self.views.host_order().into_iter().zip(&mut state.hosts) {
            saved.panels = self.saved_editor_panels(host);
            saved.bounds = self.windows.bounds.get(&host).cloned();
        }
        state.valid().then_some(state)
    }

    /// Runtime library panes cannot enter persisted project arrangements. Refuse layout actions
    /// until their live or parked panes return to project workspaces, preserving navigation/drafts.
    pub(super) fn arrangement_unavailable(&self) -> Option<&'static str> {
        if self.views.hosts.values().any(|host| {
            host.layout
                .views()
                .into_iter()
                .chain(host.parked.iter().copied())
                .any(|id| self.views.view(id).is_some_and(crate::editor_view::EditorView::is_simulation))
        }) {
            return Some("Return Simulation panes to schematic or PCB views before changing arrangements.");
        }
        self.views
            .hosts
            .values()
            .any(|host| {
                host.layout.views().into_iter().chain(host.parked.iter().copied()).any(|id| self.views.view(id).is_some_and(|v| v.auxiliary()))
            })
            .then_some("Return library editor panes and Library panes to project workspaces before changing arrangements.")
    }

    /// Keep the current arrangement's latest navigation without changing electrical revision.
    pub(super) fn checkpoint_arrangements(&mut self) {
        if self.arrangement_unavailable().is_some() {
            return;
        }
        let project = self.session.project().map(|project| project.id().to_string());
        if self.arrangements.project != project || self.arrangements.opening != self.session.history_root_revision() {
            return;
        }
        if self.arrangements.current.is_none() {
            return;
        }
        let Some(snapshot) = self.arrangement_snapshot() else {
            if !self.arrangements.snapshot_limited {
                self.arrangements.notice = Some("This arrangement exceeds the supported layout limits; its last saved layout has been kept.".into());
            }
            self.arrangements.snapshot_limited = true;
            return;
        };
        self.arrangements.snapshot_limited = false;
        if let Some(record) = &mut self.arrangements.current
            && let Some(current) = record.arrangements.iter_mut().find(|a| a.id == record.active)
        {
            if current.snapshot == snapshot {
                return;
            }
            current.snapshot = snapshot;
        }
        self.arrangements.remember();
    }

    /// Bind project-opening identity immediately; while library panes are present, retain them
    /// and adopt arrangement records without restoring a layout now or on a later pane close.
    /// Adopt saved UI state only after a successful project load. Save As copies the current
    /// arrangement collection to its new location while retaining the original record and
    /// preserving any unsupported or invalid record already associated with the destination.
    pub(super) fn sync_arrangements(&mut self, ctx: &egui::Context) {
        let Some(project) = self.session.project().map(|project| project.id().to_string()) else {
            return;
        };
        let key = self.files.arrangement_location(&self.session).map(|location| format!("{project}:{location}"));
        let opening = self.session.history_root_revision();
        if self.arrangements.project.as_ref() == Some(&project) && self.arrangements.opening == opening {
            if self.arrangements.key != key {
                self.checkpoint_arrangements();
                self.arrangements.key = key;
                self.arrangements.protected_record =
                    self.arrangements.key.as_ref().and_then(|key| self.arrangements.store.projects.get(key)).is_some_and(|value| {
                        serde_json::from_value::<ProjectArrangements>(value.clone()).ok().filter(ProjectArrangements::valid).is_none()
                    });
                if self.arrangements.protected_record {
                    self.arrangements.notice =
                        Some("The destination's saved arrangements are unsupported or invalid; its original record has been preserved.".into());
                }
                self.arrangements.remember();
            }
            return;
        }
        let definitions = self.arrangement_unavailable().is_some();
        let fallback = self.arrangement_snapshot().or_else(|| {
            if !definitions {
                return None;
            }
            // Bind project-opening identity now, without restoring a saved layout over independent
            // definition panes or deferring that restore until a later workspace switch.
            let mut views = crate::editor_workspace::EditorViews::default();
            views.sync(&self.session);
            views.saved_state(&self.session)
        });
        let Some(fallback) = fallback else {
            return;
        };
        let stored = key.as_ref().and_then(|key| self.arrangements.store.projects.get(key));
        let mut record =
            stored.and_then(|value| serde_json::from_value::<ProjectArrangements>(value.clone()).ok()).filter(ProjectArrangements::valid);
        self.arrangements.protected_record = stored.is_some() && record.is_none();
        if self.arrangements.protected_record {
            if let (Some(key), Some(legacy)) = (&key, &self.arrangements.legacy) {
                record = Arrangements::from_storage(Some(legacy.clone()))
                    .store
                    .projects
                    .remove(key)
                    .and_then(|value| serde_json::from_value::<ProjectArrangements>(value).ok())
                    .filter(ProjectArrangements::valid);
            }
            self.arrangements.notice = Some(
                if record.is_some() {
                    "This project's saved arrangements could not be read. Earlier layouts are available for this session only."
                } else {
                    "This project's saved arrangements are unsupported or invalid. The original record has been preserved."
                }
                .into(),
            );
        }
        if !definitions
            && let Some(saved) = &record
            && let Some(active) = saved.arrangements.iter().find(|a| a.id == saved.active)
            && !self.restore_arrangement(&active.snapshot, ctx)
        {
            self.arrangements.protected_record = true;
            self.arrangements.notice =
                Some("The saved arrangement could not be restored on this host; its original record has been preserved.".into());
            record = None;
        }
        self.arrangements.current = Some(record.unwrap_or_else(|| ProjectArrangements::new(fallback)));
        self.arrangements.project = Some(project);
        self.arrangements.opening = opening;
        self.arrangements.key = key;
        self.arrangements.pending = None;
        if matches!(self.dialog, Dialog::Arrangement(_)) {
            self.dialog = Dialog::None;
        }
        self.arrangements.remember();
    }

    /// Queue UI or future live-MCP intents against the current project opening and arrangement.
    pub(super) fn queue_arrangement(&mut self, ctx: &egui::Context, action: Action) {
        if let Some(error) = self.arrangement_unavailable() {
            self.message = Some(error.into());
            return;
        }
        if self.home || self.files.busy() || self.project_action_pending() || !matches!(self.dialog, Dialog::None) {
            return;
        }
        if let Some(project) = &self.arrangements.project {
            self.arrangements.pending = Some((project.clone(), self.arrangements.opening, self.arrangements.active(), action));
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
    }

    /// Apply one validated arrangement transition after native callbacks finish. Replacement
    /// never invokes project Close, resets history or transfers stale gesture authority. Rename
    /// and removal address the requested tab; inactive-tab metadata edits leave live views intact.
    pub(super) fn finish_arrangement_action(&mut self, ctx: &egui::Context) {
        let Some((project, opening, active, action)) = self.arrangements.pending.take() else {
            return;
        };
        if self.home
            || self.files.busy()
            || self.project_action_pending()
            || !matches!(self.dialog, Dialog::None)
            || self.arrangements.project.as_ref() != Some(&project)
            || self.arrangements.opening != opening
            || self.arrangements.active() != active
            || self.session.history_root_revision() != opening
            || self.session.project().is_none_or(|current| current.id().to_string() != project)
        {
            return;
        }
        if let Some(error) = self.arrangement_unavailable() {
            self.message = Some(error.into());
            return;
        }
        self.checkpoint_arrangements();
        let Some(mut record) = self.arrangements.current.clone() else {
            return;
        };
        let mut replacement = None;
        match action {
            Action::Select(id) => {
                if id == record.active {
                    return;
                }
                let Some(arrangement) = record.arrangements.iter().find(|a| a.id == id) else {
                    return;
                };
                replacement = Some(arrangement.snapshot.clone());
                record.active = id;
            }
            Action::Create { name, start } => {
                if let Some(error) = self.arrangements.name_error(&name, None) {
                    self.message = Some(error.into());
                    return;
                }
                if record.arrangements.len() >= 32 {
                    self.message = Some("An arrangement collection can contain up to 32 arrangements.".into());
                    return;
                }
                let Some(id) = record.arrangements.iter().map(|a| a.id).max().and_then(|id| id.checked_add(1)) else {
                    return;
                };
                let source = match start {
                    Start::Copy(id) if id != record.active => record.arrangements.iter().find(|a| a.id == id).map(|a| a.snapshot.clone()),
                    _ => self.arrangement_snapshot(),
                };
                let Some(mut snapshot) = source else {
                    self.message = Some("The source arrangement is unavailable or exceeds the supported layout limits.".into());
                    return;
                };
                if matches!(start, Start::Copy(id) if id != record.active) {
                    replacement = Some(snapshot.clone());
                }
                if start == Start::SingleView {
                    let focused = snapshot.hosts[0].focused;
                    snapshot.views = vec![snapshot.views[focused].clone()];
                    let mut host = snapshot.hosts[0].clone();
                    host.layout = SavedLayout::View { view: 0 };
                    host.focused = 0;
                    host.parked.clear();
                    host.collapsed = None;
                    snapshot.hosts = vec![host];
                    snapshot.primary = 0;
                    replacement = Some(snapshot.clone());
                }
                // Naming a copy of the current setup does not recreate its native windows
                // or invalidate views. Only an explicitly different layout is restored.
                record.arrangements.push(Arrangement { id, name: name.trim().into(), snapshot });
                record.active = id;
            }
            Action::Rename { id, name } => {
                let name = name.trim();
                if let Some(error) = self.arrangements.name_error(name, Some(id)) {
                    self.message = Some(error.into());
                    return;
                }
                if let Some(current) = record.arrangements.iter_mut().find(|a| a.id == id) {
                    current.name = name.into();
                }
            }
            Action::Remove(id) => {
                if record.arrangements.len() <= 1 || !record.arrangements.iter().any(|a| a.id == id) {
                    return;
                }
                record.arrangements.retain(|a| a.id != id);
                if record.active == id {
                    record.active = record.arrangements[0].id;
                    replacement = Some(record.arrangements[0].snapshot.clone());
                }
            }
        }
        if let Some(snapshot) = replacement
            && !self.restore_arrangement(&snapshot, ctx)
        {
            self.message = Some("The arrangement could not be activated; the current views have been kept.".into());
            return;
        }
        self.arrangements.current = Some(record);
        self.arrangements.remember();
        self.repaint_editors(ctx);
    }

    /// Restore the validated host graph and contextual panels, recreating a retired root window.
    fn restore_arrangement(&mut self, snapshot: &Snapshot, ctx: &egui::Context) -> bool {
        if crate::IN_BROWSER && snapshot.hosts.len() > 1 {
            return false;
        }
        if self.views.restore_state(snapshot, &self.session).is_none() {
            return false;
        }
        self.restore_editor_panels(snapshot);
        egui::DragAndDrop::clear_payload(ctx);
        ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Visible(true));
        ctx.request_repaint_of(egui::ViewportId::ROOT);
        true
    }
}
