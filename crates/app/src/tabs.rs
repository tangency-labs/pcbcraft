//! Multi-tab project session management.
//!
//! Each open project tab keeps its own [`Session`], [`ProjectFiles`] project state and
//! [`EditorViews`] so multiple projects can remain open simultaneously without saving.

use std::mem;

use pcbcraft_chrome::shell::ProjectTabAction;
use pcbcraft_engine::Session;

use crate::{Dialog, EditorViews, PcbApp, project_files::ProjectFiles};

/// All open project tabs in visual order. The active tab's live state (`session`, `files`,
/// `views`) lives on [`PcbApp`] while its slot is `None`.
#[derive(Debug, Default)]
pub(super) struct ProjectTabs {
    items: Vec<TabEntry>,
    active: usize,
}

#[derive(Debug)]
struct TabEntry {
    inactive: Option<Box<InactiveTab>>,
}

#[derive(Debug)]
struct InactiveTab {
    session: Session,
    files: ProjectFiles,
    views: EditorViews,
    home: bool,
}

/// Owned presentation snapshot for one tab in the top bar.
pub(super) struct TabView {
    pub(super) name: String,
    pub(super) dirty: bool,
    pub(super) can_save: bool,
    pub(super) can_open_in_window: bool,
}

impl ProjectTabs {
    /// Whether any tab owns the supplied native editor host, including parked project views.
    pub(super) fn contains_host(&self, host: crate::editor_layout::HostId, active_views: &EditorViews) -> bool {
        active_views.hosts.contains_key(&host)
            || self.items.iter().filter_map(|entry| entry.inactive.as_ref()).any(|tab| tab.views.hosts.contains_key(&host))
    }

    /// Index of the active project tab when any project is open.
    pub(super) fn active_index(&self) -> Option<usize> {
        (!self.items.is_empty()).then_some(self.active)
    }

    /// Keep the tab list synchronized with whether `PcbApp::session` currently holds a project.
    pub(super) fn sync_active(&mut self, has_project: bool) {
        if has_project && self.items.is_empty() {
            self.items.push(TabEntry { inactive: None });
            self.active = 0;
        }
    }

    /// Collect tab titles and dirty flags for the top-bar tab strip.
    pub(super) fn bar_items(&self, active_session: &Session, active_files: &ProjectFiles) -> Vec<TabView> {
        self.items
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                if index == self.active {
                    TabView {
                        name: active_session.project().map_or_else(|| "Start".to_owned(), |project| project.name.clone()),
                        dirty: active_files.dirty(active_session),
                        can_save: active_session.project().is_some() && !active_files.busy(),
                        can_open_in_window: can_reopen_in_window(active_session, active_files),
                    }
                } else {
                    let tab = entry.inactive.as_ref().expect("inactive tab state");
                    TabView {
                        name: if tab.home {
                            "Start".to_owned()
                        } else {
                            tab.session.project().map_or_else(|| "Untitled".to_owned(), |project| project.name.clone())
                        },
                        dirty: tab.files.dirty(&tab.session),
                        can_save: tab.session.project().is_some() && !tab.files.busy(),
                        can_open_in_window: can_reopen_in_window(&tab.session, &tab.files),
                    }
                }
            })
            .collect()
    }

    /// Find the first inactive tab with unsaved changes, if any.
    pub(super) fn first_dirty_inactive(&self) -> Option<usize> {
        self.items.iter().enumerate().find_map(|(index, entry)| {
            if index == self.active {
                return None;
            }
            let tab = entry.inactive.as_ref()?;
            tab.files.dirty(&tab.session).then_some(index)
        })
    }

    /// Find the next dirty inactive tab that has not been answered during the current quit.
    pub(super) fn first_dirty_unresolved(&self, resolved: &std::collections::BTreeSet<usize>) -> Option<usize> {
        self.items.iter().enumerate().find_map(|(index, entry)| {
            if index == self.active || resolved.contains(&index) {
                return None;
            }
            let tab = entry.inactive.as_ref()?;
            tab.files.dirty(&tab.session).then_some(index)
        })
    }

    /// Reorder a tab from `from` to `to`, keeping `active` pointing at the same tab.
    fn reorder(&mut self, from: usize, to: usize) {
        if from >= self.items.len() || to >= self.items.len() || from == to {
            return;
        }
        let entry = self.items.remove(from);
        self.items.insert(to, entry);
        if self.active == from {
            self.active = to;
        } else if from < self.active && to >= self.active {
            self.active -= 1;
        } else if from > self.active && to <= self.active {
            self.active += 1;
        }
    }

    /// Remove an inactive tab by index, adjusting `active` if needed.
    fn remove_inactive(&mut self, index: usize) {
        if index >= self.items.len() || index == self.active {
            return;
        }
        self.items.remove(index);
        if index < self.active {
            self.active -= 1;
        }
    }
}

/// A project can be shown in another host while its live session is available.
fn can_reopen_in_window(session: &Session, files: &ProjectFiles) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    {
        session.project().is_some() && !files.busy()
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (session, files);
        false
    }
}

impl PcbApp {
    /// Whether any open project tab still has a file worker whose result must be polled.
    fn any_project_file_busy(&self) -> bool {
        self.files.busy() || self.tabs.items.iter().filter_map(|entry| entry.inactive.as_ref()).any(|tab| tab.files.busy())
    }

    /// Build a fresh [`EditorViews`] configured with the user's grid and snap preferences.
    pub(super) fn fresh_views(&self) -> EditorViews {
        let mut views = EditorViews::default();
        views.set_grid_defaults(self.preferences.schematic_grid_nm, self.preferences.board_grid_nm);
        views.set_snap_defaults(self.preferences.schematic_grid_snap, self.preferences.board_grid_snap);
        views
    }

    /// Apply actions collected from the top-bar project tab strip.
    pub(super) fn apply_project_tab_actions(&mut self, ctx: &egui::Context, actions: Vec<ProjectTabAction>) {
        for action in actions {
            match action {
                ProjectTabAction::New => self.open_new_tab(ctx),
                ProjectTabAction::Select(index) => self.select_tab(index, ctx),
                ProjectTabAction::Close(index) => self.close_tab(index, ctx),
                ProjectTabAction::Reorder { from, to } => self.tabs.reorder(from, to),
                ProjectTabAction::Save(index) => self.save_project_tab(index, ctx),
                ProjectTabAction::OpenInWindow(index) => {
                    #[cfg(not(target_arch = "wasm32"))]
                    self.open_project_tab_in_window(index, ctx);
                    #[cfg(target_arch = "wasm32")]
                    let _ = index;
                }
                ProjectTabAction::Maximize => {
                    let maximized = ctx.input(|input| input.viewport().maximized.unwrap_or(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
                }
            }
        }
    }

    /// Switch to the selected tab and save it through its ordinary project-file lifecycle.
    pub(super) fn save_project_tab(&mut self, index: usize, ctx: &egui::Context) {
        if index >= self.tabs.items.len() || self.any_project_file_busy() || self.project_action_pending() || !matches!(self.dialog, Dialog::None) {
            return;
        }
        if index != self.tabs.active {
            self.select_tab(index, ctx);
        }
        if self.tabs.active == index && self.session.project().is_some() && !self.files.busy() {
            self.primary_save(ctx);
        }
    }

    /// Show the selected project's live editor view in another native window.
    /// The view shares this application's session, so edits and undo history remain authoritative.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn open_project_tab_in_window(&mut self, index: usize, ctx: &egui::Context) {
        if index >= self.tabs.items.len() {
            return;
        }
        let available = if index == self.tabs.active {
            self.session.project().is_some() && !self.files.busy()
        } else {
            self.tabs.items[index].inactive.as_ref().is_some_and(|tab| tab.session.project().is_some() && !tab.files.busy())
        };
        if !available || self.any_project_file_busy() || self.project_action_pending() || !matches!(self.dialog, Dialog::None) {
            return;
        }
        if index != self.tabs.active {
            self.swap_to_tab(index);
        }
        if self.views.open_window(self.views.active.id()).is_some() {
            ctx.request_repaint();
        }
    }

    /// Open a Start page tab without prompting to save any already-open tabs.
    pub(super) fn open_new_tab(&mut self, ctx: &egui::Context) {
        if self.any_project_file_busy() || self.project_action_pending() || !matches!(self.dialog, Dialog::None) {
            return;
        }
        self.tabs.sync_active(self.session.project().is_some());
        if self.tabs.items.is_empty() {
            self.tabs.items.push(TabEntry { inactive: None });
            self.tabs.active = 0;
            self.show_home();
            self.repaint_editors(ctx);
            return;
        }
        self.views.cancel_gestures();
        self.checkpoint_arrangements();
        self.arrangements.release_project();

        let mut next_files = ProjectFiles::default();
        #[cfg(not(target_arch = "wasm32"))]
        {
            mem::swap(&mut self.files.recent, &mut next_files.recent);
            mem::swap(&mut self.files.open_picker_directory, &mut next_files.open_picker_directory);
        }
        let fresh_views = self.fresh_views();
        let old_session = mem::take(&mut self.session);
        let old_files = mem::replace(&mut self.files, next_files);
        let old_views = mem::replace(&mut self.views, fresh_views);
        let old_active = self.tabs.active;
        let was_home = self.home;
        self.tabs.items[old_active].inactive =
            Some(Box::new(InactiveTab { session: old_session, files: old_files, views: old_views, home: was_home }));
        self.tabs.items.push(TabEntry { inactive: None });
        self.tabs.active = self.tabs.items.len() - 1;
        self.session = Session::default();
        self.home = true;
        self.file_notice = None;
        self.message = None;
        self.repaint_editors(ctx);
    }

    /// Switch tabs while preserving each project's unsaved state and whether its Start page is shown.
    pub(super) fn select_tab(&mut self, index: usize, ctx: &egui::Context) {
        if index >= self.tabs.items.len() || self.any_project_file_busy() || self.project_action_pending() || !matches!(self.dialog, Dialog::None) {
            return;
        }
        if index == self.tabs.active {
            if self.home && self.session.project().is_some() {
                self.home = false;
                self.repaint_editors(ctx);
            }
            return;
        }
        self.swap_to_tab(index);
        self.repaint_editors(ctx);
    }

    /// Close a tab by index. Clean tabs close immediately; dirty tabs ask to save first.
    pub(super) fn close_tab(&mut self, index: usize, ctx: &egui::Context) {
        if index >= self.tabs.items.len() || self.any_project_file_busy() || self.project_action_pending() || !matches!(self.dialog, Dialog::None) {
            return;
        }
        let dirty = if index == self.tabs.active {
            self.files.dirty(&self.session)
        } else {
            let tab = self.tabs.items[index].inactive.as_ref().expect("inactive tab state");
            tab.files.dirty(&tab.session)
        };
        if dirty {
            if index != self.tabs.active {
                self.swap_to_tab(index);
            }
            let _ = self.request_close_document(ctx);
        } else if index == self.tabs.active {
            if self.session.project().is_none() && self.tabs.items.len() > 1 {
                let old_active = self.tabs.active;
                let next = if old_active + 1 < self.tabs.items.len() { old_active + 1 } else { old_active - 1 };
                self.swap_to_tab(next);
                self.tabs.remove_inactive(old_active);
            } else {
                self.close_active_tab_now();
            }
            self.repaint_editors(ctx);
        } else {
            self.tabs.remove_inactive(index);
            self.repaint_editors(ctx);
        }
    }

    /// Close the active tab immediately, switching to an adjacent tab if one remains or Home.
    pub(super) fn close_active_tab_now(&mut self) {
        self.tabs.sync_active(self.session.project().is_some());
        if self.tabs.items.len() <= 1 {
            self.tabs.items.clear();
            self.tabs.active = 0;
            self.unload_project_to_home();
            return;
        }
        let old_active = self.tabs.active;
        let next = if old_active + 1 < self.tabs.items.len() { old_active + 1 } else { old_active - 1 };
        self.swap_to_tab(next);
        self.tabs.remove_inactive(old_active);
    }

    /// Swap the live project, views and Start-page state with the inactive tab at `index`.
    pub(super) fn swap_to_tab(&mut self, index: usize) {
        debug_assert!(index < self.tabs.items.len() && index != self.tabs.active);
        self.views.cancel_gestures();
        self.checkpoint_arrangements();
        self.arrangements.release_project();

        let mut next = self.tabs.items[index].inactive.take().expect("inactive tab state");
        let next_home = next.home;
        #[cfg(not(target_arch = "wasm32"))]
        {
            mem::swap(&mut self.files.recent, &mut next.files.recent);
            mem::swap(&mut self.files.open_picker_directory, &mut next.files.open_picker_directory);
        }
        let old_session = mem::replace(&mut self.session, next.session);
        let old_files = mem::replace(&mut self.files, next.files);
        let old_views = mem::replace(&mut self.views, next.views);
        let old_active = self.tabs.active;
        self.tabs.items[old_active].inactive =
            Some(Box::new(InactiveTab { session: old_session, files: old_files, views: old_views, home: self.home }));
        self.tabs.active = index;
        self.home = next_home;
        self.file_notice = None;
        self.message = None;
        self.views.sync(&self.session);
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::kittest::{NodeT as _, Queryable as _};
    use serde_json::json;

    use crate::{
        Dialog,
        tests::{click, harness},
        unsaved::Then,
    };

    #[test]
    fn plus_opens_multiple_tabs_without_saving_and_close_x_closes_them() {
        let mut h = harness();
        // Start with 0 tabs on Home; clicking "+" opens a Start tab without saving.
        click(&mut h, "New tab");
        assert!(h.state().home);
        assert_eq!(h.state().tabs.items.len(), 1);
        click(&mut h, "New Schematic");
        h.state_mut().run("project.rename", &json!({"name": "Alpha"}));
        h.run();
        assert!(h.state().files.dirty(&h.state().session));

        // Clicking "+" again opens Tab 2 simultaneously without prompting to save Alpha.
        click(&mut h, "New tab");
        assert!(matches!(h.state().dialog, Dialog::None));
        assert!(h.state().home);
        assert_eq!(h.state().tabs.items.len(), 2);
        assert_eq!(h.state().tabs.active, 1);
        click(&mut h, "New Schematic");
        h.state_mut().run("project.rename", &json!({"name": "Beta"}));
        h.run();
        assert_eq!(h.state().session.project().unwrap().name, "Beta");

        // Switch back to Alpha by clicking its tab in the topbar.
        h.get_by_role_and_label(egui::Role::Tab, "Alpha").click();
        h.run();
        assert_eq!(h.state().tabs.active, 0);
        assert_eq!(h.state().session.project().unwrap().name, "Alpha");

        // Switch to Beta, undo all edits so it becomes clean, then click "Close tab" (x).
        h.get_by_role_and_label(egui::Role::Tab, "Beta").click();
        h.run();
        while h.state().session.available("edit.undo") {
            h.state_mut().run("edit.undo", &serde_json::Value::Null);
        }
        h.run();
        assert!(!h.state().files.dirty(&h.state().session));
        h.query_all_by_label("Close tab").find(|node| !node.accesskit_node().is_disabled()).unwrap().click();
        h.run();
        assert!(matches!(h.state().dialog, Dialog::None));
        assert_eq!(h.state().tabs.items.len(), 1);
        assert_eq!(h.state().session.project().unwrap().name, "Alpha");

        // Closing the remaining dirty tab prompts SaveChanges; Don't Save returns to Home.
        click(&mut h, "Close tab");
        assert!(matches!(h.state().dialog, Dialog::SaveChanges(Then::CloseProject)));
        click(&mut h, "Don't Save");
        assert!(h.state().home);
        assert!(h.state().tabs.items.is_empty());
    }

    #[test]
    fn topbar_tabs_publish_live_mcp_handles() {
        let mut h = harness();
        click(&mut h, "New tab");
        click(&mut h, "New tab");
        let ctx = h.ctx.clone();
        let _ = h.state_mut().automation_command(&ctx, "ui.handles", &json!({"window":0,"prefix":"project-"}));
        h.run();
        let result = h.state_mut().automation_command(&ctx, "ui.handles", &json!({"window":0,"prefix":"project-"})).unwrap();
        let handles: Vec<&str> = result["handles"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
        assert!(handles.contains(&"project-tab-new"), "{handles:?}");
        assert!(handles.contains(&"project-tab:0"), "{handles:?}");
        assert!(handles.contains(&"project-tab:1"), "{handles:?}");
        assert!(handles.contains(&"project-close:1"), "{handles:?}");
    }

    #[test]
    fn selecting_the_active_project_tab_from_home_returns_to_its_workspace() {
        let mut h = harness();
        click(&mut h, "New tab");
        click(&mut h, "New Schematic");
        let project = h.state().session().project().unwrap().name.clone();
        h.state_mut().show_home();
        h.run();

        h.get_by_role_and_label(egui::Role::Tab, &project).click();
        h.run();
        assert!(!h.state().home);
        assert_eq!(h.state().session().project().unwrap().name, project);
    }

    #[test]
    fn switching_away_and_back_retains_a_projects_detached_host() {
        let mut h = harness();
        click(&mut h, "New tab");
        click(&mut h, "New Schematic");
        let view = h.state().views.active.id();
        let host = h.state_mut().views.open_window(view).unwrap();
        let ctx = h.ctx.clone();
        h.state_mut().open_new_tab(&ctx);
        h.run();
        assert!(h.state().views.detached_hosts().is_empty());
        assert!(h.state().tabs.contains_host(host, &h.state().views));

        h.state_mut().select_tab(0, &ctx);
        h.run();
        assert_eq!(h.state().views.detached_hosts(), [host]);
    }
}
