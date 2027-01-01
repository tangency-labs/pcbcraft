//! Project-owned library browsing shares source presentation without inventing registrations.
use super::*;
use pcbcraft_engine::{
    Project,
    library::sources::{
        inventory::{Entry, Inventory},
        where_used::{Instance, Report},
    },
};
use std::sync::{Arc, Weak};

/// Share one inventory across panes, invalidated by immutable snapshot identity (including Undo).
#[derive(Debug, Default)]
pub(crate) struct Cache {
    snapshot: Weak<Project>,
    draft: Option<(Arc<()>, Arc<pcbcraft_engine::library::sources::Catalog>)>,
    inventory: Option<Result<Arc<Inventory>, String>>,
}

/// Pane-local view of an explicit query. Copies of a pane share the immutable rows.
#[derive(Clone, Debug)]
pub(super) struct WhereUsedPreview {
    version: (u64, u64),
    report: Result<Arc<Report>, String>,
}

/// Present a logical reference and its exact board/placement state in both reports.
pub(super) fn use_label(row: &Instance) -> String {
    let reference = row.reference.as_deref().unwrap_or(&row.part_instance);
    let location = match &row.board {
        Some(board) if board.pending_removal => format!("{} (pending removal)", board.name),
        Some(board) if board.footprint.is_some() => board.name.clone(),
        Some(board) => format!("{} (assigned, not placed)", board.name),
        None if row.assignment_excluded => "Assigned, excluded from board".into(),
        None if row.assigned => "Assigned, no board".into(),
        None => "Schematic only".into(),
    };
    format!("{reference} · {location}")
}

impl PcbApp {
    pub(super) fn project_source_status(&self, inventory: &Inventory, item: &Item) -> &'static str {
        if let Some(model) = item.model()
            && self.session.project().and_then(|p| p.embedded_model_bytes(&model)).is_some()
        {
            return "Embedded";
        }
        if let Some(model) = item.model()
            && let Some(project) = self.session.project()
            && project.linked_model_size(&model.geometry.sha256).is_some()
        {
            return if project.linked_step_bytes(&model).is_some() { "Linked" } else { "Linked file missing or changed" };
        }
        if item.model().is_some() && inventory.project_collection(&item.key.library) == "KiCad import" {
            return "Embedded file unavailable";
        }
        if inventory.editable_import(&item.key)
            && let Some(catalog) = self.draft_catalog(self.session.project().map(|p| p.id()))
        {
            return inventory.status(item, &catalog);
        }
        inventory.status(item, self.session.libraries())
    }
    /// Run the shared query only on request; hide stale results after document or catalog changes.
    /// Draw only the visible rows so reopening a large result does not redraw the entire list.
    pub(super) fn where_used_preview(&self, ui: &mut egui::Ui, state: &mut State, key: &Key) {
        if self.session.project().is_none() {
            state.where_used = None;
            return;
        }
        let version = (self.session.revision(), self.session.libraries().generation());
        if state.where_used.as_ref().is_some_and(|result| result.version != version) {
            state.where_used = None;
        }
        ui.label("Current project · Live, including unsaved changes");
        if controls::small_button(ui, "Where used").clicked() {
            state.where_used = Some(WhereUsedPreview {
                version,
                report: self.session.library_item_uses(key, state.all_revisions).map(Arc::new).map_err(|error| error.to_string()),
            });
        }
        let Some(result) = &state.where_used else { return };
        let report = match &result.report {
            Ok(report) => report,
            Err(error) => {
                ui.label(egui::RichText::new(error).color(pcbcraft_chrome::Tokens::get().error));
                return;
            }
        };
        let latest = match report.newest_revision {
            Some(true) => "Yes",
            Some(false) => "No",
            None => "Unknown",
        };
        chrome::detail(ui, "Newest loaded revision", latest);
        let count = report.instances.len();
        if count == 0 {
            ui.label(if report.all_revisions { "No instances use this item" } else { "No instances use this revision" });
        } else {
            ui.label(format!("Instances: {count}"));
            let filter = state.uses_filter.trim().to_lowercase();
            let project_matches = self.session.project().is_some_and(|project| project.name().to_lowercase().contains(&filter));
            let rows: Vec<_> = report.instances.iter().filter(|row| project_matches || use_label(row).to_lowercase().contains(&filter)).collect();
            let height = ui.text_style_height(&egui::TextStyle::Body);
            // Share the preview's scroll offset with saved results. Reserve the same extent
            // in both modes, but only build labels intersecting the outer viewport.
            let stride = height + ui.spacing().item_spacing.y;
            let extent = (stride * rows.len() as f32 - ui.spacing().item_spacing.y).max(0.);
            let (_, rect) = ui.allocate_space(egui::vec2(ui.available_width(), extent));
            let visible = rect.intersect(ui.clip_rect());
            if visible.is_positive() {
                let first = ((visible.top() - rect.top()) / stride).floor() as usize;
                let end = ((visible.bottom() - rect.top()) / stride).ceil() as usize;
                for (index, row) in rows.iter().enumerate().take(end).skip(first) {
                    let mut label = use_label(row);
                    if report.all_revisions {
                        label = format!("r{} · {label}", row.definition_revision);
                    }
                    let origin = rect.min + egui::vec2(0., index as f32 * stride);
                    let bounds = egui::Rect::from_min_size(origin, egui::vec2(rect.width(), height));
                    let mut line = ui.new_child(egui::UiBuilder::new().id_salt(("live_use", index)).max_rect(bounds));
                    line.add(egui::Label::new(&label).truncate()).on_hover_text(label);
                }
            }
        }
    }

    /// Expand/collapse changes navigation only and preserves the selected pinned/source record.
    /// Collapse all also closes open kind rows; expand all opens sources but not their kind
    /// rows, so a large library does not list every item name at once.
    pub(super) fn library_tree_action(&self, state: &mut State, action: chrome::TreeAction) {
        match action {
            chrome::TreeAction::CollapseAll => {
                state.opened.clear();
                state.opened_kinds.clear();
                state.closed.extend(["Project".into(), "Built-in".into(), "Sources".into()]);
            }
            chrome::TreeAction::ExpandAll => {
                state.closed.clear();
                state.opened.extend(
                    self.session
                        .libraries()
                        .inspect()
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|source| source["source"].as_str().map(str::to_owned)),
                );
                state.opened.extend(self.library_sources.registered.iter().map(|registration| registration.source.clone()));
                state.opened.extend(self.library_sources.statuses.keys().cloned());
                if let Ok(inventory) = self.project_library_inventory() {
                    state
                        .opened
                        .extend(inventory.entries().map(|entry| format!("project/{}", inventory.project_collection(&entry.item.key.library))));
                }
            }
        }
    }
    /// Live clients inspect the same pinned rows and usage as the Project table, without host paths.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn inspect_library_workspace(&self, state: &State) -> Value {
        let mut value = state.inspect();
        if state.project.is_some() && state.project == self.session.project().map(|project| project.id()) {
            match self.project_library_inventory() {
                Ok(inventory) => {
                    value["items"] = json!(project_rows(state, &inventory).into_iter().map(|entry| {
                    json!({"item":entry.item.inspect(),"used_by":entry.used_by,"source_status":self.project_source_status(&inventory, &entry.item)})
                }).collect::<Vec<_>>())
                }
                Err(error) => value["error"] = json!(error),
            }
        }
        value
    }
    /// Validate navigation completely before replacing a pane's disposable state. Project addresses
    /// are resolved only against the current project and ambiguous unqualified selections fail.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn library_navigation(&self, view: ViewId, params: &Value) -> Result<State, String> {
        let mut state = self.views.view(view).and_then(|view| view.library.clone()).ok_or("Library pane is unavailable")?;
        let previous = (state.source.clone(), state.project, state.project_library.clone(), state.kind);
        let scope = params["scope"].as_str().unwrap_or(if params.get("source").is_some() || state.project.is_none() { "sources" } else { "project" });
        match scope {
            "project" => {
                if params.get("source").is_some() {
                    return Err("Project browsing takes a library filter, not a source registration".into());
                }
                let project = self.session.project().ok_or("Open a project first")?.id();
                if state.project != Some(project) {
                    state.project_library = None;
                    state.selected = None;
                }
                state.project = Some(project);
                state.source = None;
                if let Some(library) = params["library"].as_str() {
                    if !library.is_empty() && library != "project-only" {
                        let inventory = self.project_library_inventory()?;
                        if !inventory
                            .entries()
                            .any(|entry| entry.item.key.library == library || inventory.project_collection(&entry.item.key.library) == library)
                        {
                            return Err("Library is not pinned in this project".into());
                        }
                    }
                    state.project_library = (!library.is_empty()).then(|| library.into());
                }
            }
            "sources" => {
                if params.get("library").is_some() {
                    return Err("Use a source registration when browsing sources".into());
                }
                state.project = None;
                state.project_library = None;
                if let Some(source) = params["source"].as_str() {
                    if !self.session.libraries().inspect().as_array().into_iter().flatten().any(|entry| entry["source"] == source)
                        && !self.library_sources.registered.iter().any(|entry| entry.source == source)
                    {
                        return Err("Unknown library source".into());
                    }
                    state.source = Some(source.into());
                }
            }
            _ => return Err("Choose project or sources scope".into()),
        }
        // An implicit pane filter must not hide a command's explicit selection.
        if params.get("type").is_none() && (params.get("item").is_some() || params.get("source").is_some()) {
            state.kind = 0;
        }
        if let Some(kind) = params["type"].as_u64() {
            if kind > 5 {
                return Err("Choose Type 0 through 5".into());
            }
            state.kind = kind as usize;
        }
        if let Some(query) = params["query"].as_str() {
            if query.len() > 512 {
                return Err("Library query exceeds 512 bytes".into());
            }
            state.query = query.into();
        }
        if previous != (state.source.clone(), state.project, state.project_library.clone(), state.kind) {
            state.selected = None;
        }
        if params.get("definition_revision").is_some() && params.get("item").is_none() {
            return Err("An exact revision requires an item ID.".into());
        }
        if let Some(id) = params["item"].as_str() {
            let inventory = state.project.map(|_| self.project_library_inventory()).transpose()?;
            let items: Vec<_> = if let Some(inventory) = &inventory {
                inventory.entries().map(|entry| &entry.item).filter(|item| state.includes_project(&item.key, inventory)).collect()
            } else {
                self.session.libraries().source_items(state.source.as_deref().unwrap_or("")).iter().collect()
            };
            let matches: Vec<_> = items
                .into_iter()
                .filter(|item| {
                    item.key.id == id
                        && (state.kind == 0 || kind_index(item.key.kind) == state.kind)
                        && params["definition_revision"].as_u64().is_none_or(|revision| u64::from(item.key.revision) == revision)
                })
                .collect();
            if matches.iter().map(|item| (&item.key.library, item.key.kind)).collect::<BTreeSet<_>>().len() > 1 {
                return Err("Item is ambiguous; select its library and Type first".into());
            }
            state.selected =
                Some(matches.into_iter().max_by_key(|item| item.key.revision).ok_or("Item is unavailable for this scope and Type")?.key.clone());
        }
        Ok(state)
    }

    /// Share the read-only overlay only between copies from this exact project.
    pub(crate) fn draft_catalog(&self, project: Option<uuid::Uuid>) -> Option<Arc<pcbcraft_engine::library::sources::Catalog>> {
        if project? != self.session.project()?.id() {
            return None;
        }
        let inventory = self.project_library_inventory().ok()?;
        let base = self.session.libraries();
        let identity = base.cache_identity();
        let mut cache = self.library_inventory.borrow_mut();
        if let Some((previous, catalog)) = &cache.draft
            && Arc::ptr_eq(previous, &identity)
        {
            return Some(catalog.clone());
        }
        let catalog = Arc::new(inventory.draft_catalog(base));
        cache.draft = Some((identity, catalog.clone()));
        Some(catalog)
    }

    /// No project means no retained cache. An unchanged snapshot reuses the typed projection.
    pub(crate) fn project_library_inventory(&self) -> Result<Arc<Inventory>, String> {
        let mut cache = self.library_inventory.borrow_mut();
        let Some(snapshot) = self.session.snapshot() else {
            *cache = Cache::default();
            return Err("Open a project to browse its libraries".into());
        };
        if !cache.snapshot.upgrade().is_some_and(|previous| Arc::ptr_eq(&previous, &snapshot)) {
            cache.draft = None;
            cache.inventory = Some(Inventory::for_browser(&snapshot).map(Arc::new));
            cache.snapshot = Arc::downgrade(&snapshot);
        }
        cache.inventory.clone().ok_or_else(|| "Project inventory is unavailable".to_owned())?
    }

    /// The current project's pins occupy their own tree, grouped by original collection.
    /// Project-only is a deliberate identity namespace, never a synonym for an offline source.
    pub(super) fn project_library_tree(&self, ui: &mut egui::Ui, state: &mut State, loaded: &Value) {
        let project = self.session.project().map(|project| project.id());
        let open = !state.closed.contains("Project");
        let inventory = self.project_library_inventory();
        let count = inventory.as_ref().map(|inventory| inventory.entries().count().to_string()).unwrap_or_default();
        let (clicked, fold) = chrome::tree(
            ui,
            ui.make_persistent_id("project_libraries"),
            chrome::Node {
                label: "Project",
                depth: 0,
                fold: Some(open),
                selected: state.project.is_some() && state.project_library.is_none() && state.kind == 0,
                count: &count,
                readonly: false,
                problem: None,
                icon: ToolIcon::Shared("library"),
                accessible: "Project libraries",
                target: None,
            },
        );
        if fold {
            toggle(&mut state.closed, "Project".to_owned());
        }
        if clicked && let Some(project) = project {
            state.select_project(project, None, 0);
        }
        if !open {
            return;
        }
        let (Some(project), Ok(inventory)) = (project, inventory) else {
            ui.label(
                egui::RichText::new(if project.is_none() { "No project open" } else { "Project inventory unavailable" })
                    .small()
                    .color(pcbcraft_chrome::Tokens::get().text_dim),
            );
            return;
        };
        let libraries: BTreeSet<String> = inventory.entries().map(|entry| inventory.project_collection(&entry.item.key.library).to_owned()).collect();
        for library in libraries {
            let name = self.project_collection_name(&inventory, &library, loaded);
            let entries: Vec<_> = inventory.entries().filter(|entry| inventory.project_collection(&entry.item.key.library) == library).collect();
            let id = format!("project/{library}");
            let open = state.opened.contains(&id);
            let (clicked, fold) = chrome::tree(
                ui,
                ui.make_persistent_id(&id),
                chrome::Node {
                    label: &name,
                    depth: 1,
                    fold: (!entries.is_empty()).then_some(open),
                    selected: state.project == Some(project) && state.project_library.as_ref() == Some(&library) && (state.kind == 0 || !open),
                    count: &entries.len().to_string(),
                    readonly: false,
                    problem: None,
                    icon: ToolIcon::Shared("folder"),
                    accessible: &format!("Project library {name}"),
                    target: None,
                },
            );
            if fold {
                toggle(&mut state.opened, id.clone());
            }
            if clicked {
                let has_parts = entries.iter().any(|entry| entry.item.key.kind == Kind::Part);
                state.select_project(project, Some(library.clone()), if has_parts { kind_index(Kind::Part) } else { 0 });
            }
            if open {
                for (kind, label) in TREE_KINDS {
                    let (_, icon) = kind_slug(kind);
                    let count = entries.iter().filter(|entry| kind_index(entry.item.key.kind) == kind).count();
                    if count == 0 {
                        continue;
                    }
                    let count = count.to_string();
                    if chrome::tree(
                        ui,
                        ui.make_persistent_id((&id, kind)),
                        chrome::Node {
                            label,
                            depth: 2,
                            fold: None,
                            selected: state.project == Some(project) && state.project_library.as_ref() == Some(&library) && state.kind == kind,
                            count: &count,
                            readonly: false,
                            problem: None,
                            icon,
                            accessible: &format!("Project {label} in {name}"),
                            target: None,
                        },
                    )
                    .0
                    {
                        state.select_project(project, Some(library.clone()), kind);
                    }
                }
            }
        }
    }

    /// Prefer the registered display name, retaining saved attribution when that source is absent.
    fn project_collection_name(&self, inventory: &Inventory, library: &str, loaded: &Value) -> String {
        if library == "project-only" {
            return "Project-only".into();
        }
        loaded
            .as_array()
            .into_iter()
            .flatten()
            .find(|source| source["library"] == library)
            .and_then(|source| source["name"].as_str())
            .unwrap_or_else(|| inventory.library_name(library))
            .to_owned()
    }

    /// All exact project revisions remain visible; status compares sources without replacing pins.
    pub(super) fn project_library_items(&self, ui: &mut egui::Ui, state: &mut State, loaded: &Value) {
        let inventory = match self.project_library_inventory() {
            Ok(inventory) => inventory,
            Err(error) => {
                ui.label(error);
                return;
            }
        };
        let name = state
            .project_library
            .as_deref()
            .map(|library| self.project_collection_name(&inventory, library, loaded))
            .unwrap_or_else(|| "Project".into());
        chrome::title(ui, &name);
        if let Some(project) = self.session.project() {
            ui.label(egui::RichText::new(&project.name).small().color(pcbcraft_chrome::Tokens::get().text_dim));
        }
        let previous_kind = state.kind;
        chrome::toolbar(ui, &mut state.query, &mut state.kind);
        if state.kind != previous_kind {
            state.selected = None;
        }
        let entries = project_rows(state, &inventory);
        let rows: Vec<_> = entries
            .iter()
            .map(|entry| {
                let item = &entry.item;
                chrome::TableEntry {
                    key: format!("Project {} {}/{} r{}", kind_name(item.key.kind), item.key.library, item.key.id, item.key.revision),
                    cells: vec![
                        item.name.clone(),
                        kind_name(item.key.kind).into(),
                        self.project_collection_name(&inventory, inventory.project_collection(&item.key.library), loaded),
                        format!("r{}", item.key.revision),
                        entry.used_by.iter().cloned().collect::<Vec<_>>().join(", "),
                        // The part definition is pinned even when its original source is offline.
                        // Keep the exact source status in Preview and for live clients.
                        match (item.key.kind, self.project_source_status(&inventory, item)) {
                            (Kind::Part, "Source unavailable") => "Project copy".into(),
                            (_, status) => status.into(),
                        },
                    ],
                    selected: state.selected.as_ref() == Some(&item.key),
                    branch: None,
                    nested: false,
                }
            })
            .collect();
        ui.label(egui::RichText::new(format!("{} items", rows.len())).small().color(pcbcraft_chrome::Tokens::get().text_dim));
        let items: Vec<_> = entries.iter().map(|entry| &entry.item).collect();
        self.item_table(ui, state, &["Name", "Type", "Library", "Rev", "Used by", "Source status"], &rows, &items);
    }
}

impl State {
    /// Project selection is bound to the currently open project, independently of source IDs.
    pub(crate) fn import_owner(&self) -> Option<uuid::Uuid> {
        self.project.filter(|_| self.project_library.as_deref() == Some("KiCad import"))
    }
    pub(crate) fn project_id(&self) -> Option<uuid::Uuid> {
        self.project
    }
    /// Explicit project navigation returns to Browse and clears registration authority, even
    /// when the clicked row already represents the current project/filter.
    fn select_project(&mut self, project: uuid::Uuid, library: Option<String>, kind: usize) {
        self.project = Some(project);
        self.project_library = library;
        self.source = None;
        self.kind = kind;
        self.selected = None;
        self.compact = 1;
        self.part_document = None;
    }
    /// Exact pinned IDs and their displayed collection both select the same records.
    fn includes_project(&self, key: &Key, inventory: &Inventory) -> bool {
        self.project_library.as_deref().is_none_or(|library| key.library == library || inventory.project_collection(&key.library) == library)
    }
}

/// Share category visibility, collection/type/search filtering and row order with live inspection.
fn project_rows<'a>(state: &State, inventory: &'a Inventory) -> Vec<&'a Entry> {
    let query = state.query.trim().to_lowercase();
    let mut entries: Vec<_> = inventory
        .entries()
        .filter(|entry| {
            let item = &entry.item;
            state.includes_project(&item.key, inventory)
                && (state.kind == 0 || state.kind == kind_index(item.key.kind))
                && (inventory.imported_part(&item.key).is_some_and(|p| p.fields.values().any(|v| v.to_lowercase().contains(&query)))
                    || format!("{} {} {} {}", item.name, item.key.library, item.key.id, entry.used_by.iter().cloned().collect::<Vec<_>>().join(" "))
                        .to_lowercase()
                        .contains(&query))
        })
        .collect();
    entries.sort_by_key(|entry| (entry.item.name.to_lowercase(), entry.item.key.clone()));
    entries
}

#[cfg(test)]
mod filter_tests {
    use super::*;
    /// Explicit native variant IDs select one namespace; the tree aggregate includes both.
    #[test]
    fn exact_project_local_filters_do_not_become_empty_aggregates() {
        let inventory = Inventory::default();
        let key = |library: &str| Key { library: library.into(), kind: Kind::Symbol, id: "connector".into(), revision: 1 };
        let mut state = State { project_library: Some("project-abc".into()), ..Default::default() };
        assert!(state.includes_project(&key("project-abc"), &inventory));
        assert!(!state.includes_project(&key("project-def"), &inventory));
        state.project_library = Some("project-only".into());
        assert!(state.includes_project(&key("project-abc"), &inventory));
        assert!(state.includes_project(&key("project-def"), &inventory));
        assert!(!state.includes_project(&key("workshop"), &inventory));
    }

    /// Both the open-project and saved-project previews present every placement state exactly,
    /// including a desired package for a component excluded from the board.
    #[test]
    fn use_labels_distinguish_every_board_and_assignment_state() {
        use pcbcraft_engine::library::sources::where_used::BoardUse;
        let board = |footprint: Option<&str>, pending_removal: bool| {
            Some(BoardUse { id: uuid::Uuid::nil(), name: "Synthetic Board".into(), footprint: footprint.map(str::to_owned), pending_removal })
        };
        let row = |reference: Option<&str>, assigned: bool, assignment_excluded: bool, board: Option<BoardUse>| Instance {
            definition_revision: 1,
            part_instance: "synthetic-instance".into(),
            reference: reference.map(str::to_owned),
            part: None,
            assigned,
            assignment_excluded,
            board,
        };
        for (instance, label) in [
            (row(Some("R1"), true, true, board(Some("fp-1"), true)), "R1 · Synthetic Board (pending removal)"),
            (row(Some("R2"), true, false, board(Some("fp-2"), false)), "R2 · Synthetic Board"),
            (row(Some("R3"), true, false, board(None, false)), "R3 · Synthetic Board (assigned, not placed)"),
            (row(Some("R4"), true, true, None), "R4 · Assigned, excluded from board"),
            (row(Some("R5"), true, false, None), "R5 · Assigned, no board"),
            (row(None, false, false, None), "synthetic-instance · Schematic only"),
        ] {
            assert_eq!(use_label(&instance), label);
        }
    }
}
