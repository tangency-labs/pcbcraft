//! Independently addressed editor views over one session, placed in per-window layouts.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    ops::Deref,
    sync::Arc,
};

use egui::{Rect, Ui};
use pcbcraft_chrome::{editor, grid, shell, workspace};
use pcbcraft_engine::{
    Session, SheetTarget,
    board::{
        clipboard::BoardSelection,
        correspondence::{Counterparts, Source, Status},
        view::{BoardTarget, BoardView},
    },
    schematic::Point,
    selection::Selection,
};

/// The exact endpoints of one resolver result: its terminals, then its lands. An unavailable
/// mapping keeps its source side in the result, which is not a counterpart, so it gives none.
fn exact_endpoints(found: Counterparts) -> impl Iterator<Item = Source> {
    let resolved = found.status == Status::Resolved;
    found.terminals.into_iter().map(Source::Terminal).chain(found.pads.into_iter().map(Source::Pad)).filter(move |_| resolved)
}

/// One receiving view's counterpart report and its encoded size, or `None` as soon as it would
/// take more than `share` bytes, so an oversized report is not built to its end. An address
/// that several inspected targets share is highlighted once.
#[cfg(not(target_arch = "wasm32"))]
fn counterpart_report(view: &EditorView, source: &EditorView, session: &Session, share: usize) -> Option<(serde_json::Value, usize)> {
    let size = |value: &serde_json::Value| serde_json::to_vec(value).map_or(usize::MAX, |bytes| bytes.len());
    let (mut targets, mut exact, mut seen, mut used) = (Vec::new(), Vec::new(), std::collections::HashSet::new(), 0_usize);
    for target in &source.inspection {
        let found = session.resolve_counterparts(*target, session.revision());
        let status = found.status;
        let (terminals, pads): (Vec<_>, Vec<_>) = exact_endpoints(found).partition(|endpoint| matches!(endpoint, Source::Terminal(_)));
        let entry = serde_json::json!({
            "source": target.inspect(),
            "status": status,
            "terminals": crate::inspection_selection::inspect(&terminals),
            "pads": crate::inspection_selection::inspect(&pads),
        });
        used = used.saturating_add(size(&entry));
        if used > share {
            return None;
        }
        targets.push(entry);
        // Targets of one logical terminal share their endpoints; the address is their identity.
        exact.extend(terminals.into_iter().chain(pads).filter(|endpoint| seen.insert(endpoint.inspect().to_string())));
    }
    let highlighted = crate::inspection_selection::shown_among(view, session, exact);
    let report = serde_json::json!({
        "source_view": source.id().0,
        "targets": targets,
        "highlighted": crate::inspection_selection::inspect(&highlighted),
    });
    let used = size(&report);
    (used <= share).then_some((report, used))
}

/// A physical click whose widget ownership cannot be inferred from egui's shared drag.
#[derive(Clone, Copy)]
pub(super) struct RoutedClick {
    owner: ViewId,
    target: ViewId,
    /// The canvas click to deliver; `None` only moves focus, as for a peer header.
    at: Option<egui::Pos2>,
    after_drop: bool,
}

/// Scope a pending click to the viewport currently painting its target pane.
pub(super) fn routed_click_key(ctx: &egui::Context) -> egui::Id {
    egui::Id::unique(("routed_split_secondary", ctx.viewport_id()))
}

/// Return the physical click in the target canvas's coordinates, only inside that canvas.
pub(super) fn routed_secondary(ui: &Ui, canvas: Rect) -> Option<egui::Pos2> {
    ui.data(|d| d.get_temp::<egui::Pos2>(routed_click_key(ui.ctx())))
        .map(|at| ui.ctx().layer_transform_from_global(ui.layer_id()).map_or(at, |transform| transform * at))
        .filter(|at| canvas.contains(*at))
}

use crate::{
    Dialog, EditorView, PcbApp, ViewId, ViewInput,
    editor_layout::{HostId, Layout, ViewHost},
    editor_view::{DocumentTarget, Workspace},
    preferences::SelectionFollow,
    schematic_canvas,
};

/// The active field is a temporary render/edit slot, not a second project or global focus.
/// Binding exchanges a registry entry with that slot; each host retains its own focus/layout.
///
/// Views are boxed: one view is large, and keeping it inline made the app state and every
/// by-value move of it during startup overflow Windows' 1 MiB main-thread stack in debug builds.
#[derive(Debug)]
pub(super) struct EditorViews {
    pub(super) active: Box<EditorView>,
    rest: BTreeMap<ViewId, Box<EditorView>>,
    pub(super) hosts: BTreeMap<HostId, ViewHost>,
    pub(super) host: HostId,
    pub(super) main: HostId,
    next_view: u64,
    next_host: u64,
    primary: ViewId,
    selection_source: Option<(ViewId, Workspace)>,
    report_probe: Option<ReportProbe>,
    pub(super) net_probe: Option<crate::net_highlight::Probe>,
    pending_reveal: BTreeMap<ViewId, PendingReveal>,
    /// The parked view created at startup until it is first shown, when it is seeded like a new view.
    spare: Option<ViewId>,
}

/// A report projects stable addresses for one board and one live source revision. Neither
/// side is a local edit selection, and a report click never broadcasts a selection event.
#[derive(Debug)]
struct ReportProbe {
    source: ViewInput,
    drc_finding: Option<(u64, usize)>,
    board: BoardTarget,
    schematic: HashMap<SheetTarget, (Point, Arc<Selection>)>,
    first_sheet: Option<SheetTarget>,
    footprints: Arc<BTreeSet<String>>,
    board_anchor: Option<Point>,
    #[cfg(test)]
    symbols_visited: usize,
}

/// Release the view registry borrow before mutably borrowing the destination camera. Reports
/// share their already projected sets; ordinary selection following keeps its existing path.
pub(super) enum PaintHighlight<T> {
    Shared(Arc<T>),
    Owned(T),
}

impl<T> Deref for PaintHighlight<T> {
    type Target = T;

    /// Borrow either highlight set without cloning it.
    fn deref(&self) -> &T {
        match self {
            Self::Shared(value) => value,
            Self::Owned(value) => value,
        }
    }
}

/// Only an edit selection can reveal components in 3D. Even removing the last inspected
/// pin or pad is an inspection event, not a new selection of the retained components.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FollowEvent {
    Selection,
    Inspection,
    Net,
}

/// A reveal addresses one live recipient and expires on input/revision or policy changes.
#[derive(Debug)]
struct PendingReveal {
    // Manual navigation while a replacement preview loads supersedes the selection.
    render_camera: Option<solidcraft_viewport::Camera>,
    waiting_for_preview: bool,
    source: ViewInput,
    target: ViewInput,
    policy: SelectionFollow,
    net: bool,
    /// A selection reveal was queued from an inspection. It ends with that inspection, so a
    /// pruned inspection never hands its camera move to a kept edit selection. Net reveals
    /// follow the net probe and never set it.
    inspection: bool,
}

impl Default for EditorViews {
    fn default() -> Self {
        let mut root = ViewHost::new(ViewId(0));
        root.parked.push(ViewId(1));
        Self {
            active: Box::new(EditorView::new(ViewId(0))),
            rest: BTreeMap::from([(ViewId(1), Box::new(EditorView::new(ViewId(1))))]),
            hosts: BTreeMap::from([(HostId::ROOT, root)]),
            host: HostId::ROOT,
            main: HostId::ROOT,
            next_view: 2,
            next_host: 1,
            primary: ViewId(0),
            selection_source: None,
            report_probe: None,
            net_probe: None,
            pending_reveal: BTreeMap::new(),
            spare: Some(ViewId(1)),
        }
    }
}

impl EditorViews {
    /// Snapshot ordering always puts the host owning project controls first.
    pub(super) fn host_order(&self) -> Vec<HostId> {
        std::iter::once(self.main).chain(self.hosts.keys().copied().filter(|id| *id != self.main)).collect()
    }

    /// Capture visible and parked views without selection, input tokens or electrical data.
    pub(super) fn saved_state(&self, session: &Session) -> Option<crate::arrangements::Snapshot> {
        use crate::arrangements::{SavedHost, Snapshot};
        let mut ids = Vec::new();
        for host in self.host_order() {
            let host = self.hosts.get(&host)?;
            ids.extend(host.layout.views());
            ids.extend(&host.parked);
        }
        let indices: BTreeMap<_, _> = ids.iter().copied().enumerate().map(|(index, id)| (id, index)).collect();
        let views = ids.iter().map(|id| self.view(*id)?.saved_state(session)).collect::<Option<Vec<_>>>()?;
        let hosts = self
            .host_order()
            .into_iter()
            .map(|id| {
                let host = self.hosts.get(&id)?;
                Some(SavedHost {
                    layout: host.layout.saved_state(&indices)?,
                    focused: *indices.get(&host.focused)?,
                    parked: host.parked.iter().map(|id| indices.get(id).copied()).collect::<Option<Vec<_>>>()?,
                    collapsed: match &host.collapsed {
                        Some(layout) => Some(layout.saved_state(&indices)?),
                        None => None,
                    },
                    panels: Default::default(),
                    bounds: None,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Snapshot { views, hosts, primary: indices.get(&self.primary).copied().unwrap_or(0) })
    }

    /// Atomically replace presentation after validating the entire snapshot. IDs are never reused,
    /// so delayed input cannot acquire authority when an arrangement is revisited.
    pub(super) fn restore_state(&mut self, state: &crate::arrangements::Snapshot, session: &Session) -> Option<()> {
        if !state.valid() {
            return None;
        }
        let next_view = self.next_view.checked_add(state.views.len() as u64)?;
        let next_host = self.next_host.checked_add(state.hosts.len().saturating_sub(1) as u64)?;
        let ids: Vec<_> = (self.next_view..next_view).map(ViewId).collect();
        let mut views: BTreeMap<_, _> =
            ids.iter().copied().zip(&state.views).map(|(id, state)| (id, Box::new(EditorView::from_state(id, state, session)))).collect();
        let host_ids: Vec<_> = std::iter::once(HostId::ROOT).chain((self.next_host..next_host).map(HostId)).collect();
        let mut hosts = BTreeMap::new();
        for (id, saved) in host_ids.into_iter().zip(&state.hosts) {
            hosts.insert(
                id,
                ViewHost {
                    layout: Layout::from_state(&saved.layout, &ids)?,
                    focused: *ids.get(saved.focused)?,
                    parked: saved.parked.iter().map(|index| ids.get(*index).copied()).collect::<Option<Vec<_>>>()?,
                    collapsed: match &saved.collapsed {
                        Some(layout) => Some(Layout::from_state(layout, &ids)?),
                        None => None,
                    },
                    keep_copied_cameras_on_reopen: false,
                    rects: Vec::new(),
                    workspace_cards: Vec::new(),
                    navigation_bars: Vec::new(),
                    render_window_cards: None,
                },
            );
        }
        let focused = hosts.get(&HostId::ROOT)?.focused;
        let active = views.remove(&focused)?;
        self.active = active;
        self.rest = views;
        self.hosts = hosts;
        self.host = HostId::ROOT;
        self.main = HostId::ROOT;
        self.primary = *ids.get(state.primary)?;
        self.next_view = next_view;
        self.next_host = next_host;
        self.selection_source = None;
        self.report_probe = None;
        self.net_probe = None;
        self.pending_reveal.clear();
        Some(())
    }

    /// Reveals still waiting for their destination's next paint.
    #[cfg(test)]
    pub(super) fn pending_reveals(&self) -> usize {
        self.pending_reveal.len()
    }

    /// The document displayed by the pane holding `id`: `id` itself, or the pane's active
    /// document while `id` is one of its cached tabs. `None` for a view no window holds.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn displayed(&self, id: ViewId) -> Option<ViewId> {
        self.hosts.get(&self.owner(id)?)?.layout.group(id)?.visible_views().first().copied()
    }

    /// Drop the reveal still waiting for `id`'s next paint, so a camera command that reaches
    /// the view first is not overridden when the view paints.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn drop_pending_reveal(&mut self, id: ViewId) {
        self.pending_reveal.remove(&id);
    }

    /// Every cached document in the pane holding a view, and the one that pane displays.
    #[cfg(test)]
    pub(super) fn pane(&self, id: ViewId) -> (Vec<ViewId>, ViewId) {
        let pane = self.hosts[&self.owner(id).unwrap()].layout.group(id).unwrap();
        (pane.views(), pane.visible_views()[0])
    }

    /// The non-active view in the existing two-view test fixtures.
    #[cfg(test)]
    pub(super) fn other_mut(&mut self) -> &mut EditorView {
        self.rest.values_mut().next().map(Box::as_mut).unwrap()
    }

    /// Borrow a live or parked view without changing its host or focus.
    pub(super) fn view(&self, id: ViewId) -> Option<&EditorView> {
        if self.active.id() == id { Some(&self.active) } else { self.rest.get(&id).map(Box::as_ref) }
    }

    /// Mutably address a view; closed or unknown IDs cannot fall back to another view.
    pub(super) fn view_mut(&mut self, id: ViewId) -> Option<&mut EditorView> {
        if self.active.id() == id { Some(&mut self.active) } else { self.rest.get_mut(&id).map(Box::as_mut) }
    }

    /// Inline drafts own text input until accepted or cancelled, including in a native host.
    pub(super) fn editing_text(&self) -> bool {
        self.active.schematic.text_edit.is_some() || self.rest.values().any(|view| view.schematic.text_edit.is_some())
    }

    /// Protect unfinished input in the active view and in other native hosts.
    pub(super) fn has_pending_input(&self, session: &Session) -> bool {
        self.active.has_pending_input(session) || self.rest.values().any(|view| view.has_pending_input(session))
    }

    /// Visit every view, including hidden panes, for shared-project invalidation and preferences.
    pub(super) fn all_mut(&mut self) -> impl Iterator<Item = &mut EditorView> {
        std::iter::once(&mut self.active).chain(self.rest.values_mut()).map(Box::as_mut)
    }

    /// Bind only the render slot. Unknown IDs leave it unchanged and cannot authorize input.
    pub(super) fn bind(&mut self, id: ViewId) {
        if let Some(view) = self.rest.remove(&id) {
            let previous = std::mem::replace(&mut self.active, view);
            self.rest.insert(previous.id(), previous);
        }
    }

    /// Resolve placement independently of a view's workspace/document target.
    pub(super) fn owner(&self, id: ViewId) -> Option<HostId> {
        self.hosts.iter().find_map(|(host, layout)| layout.layout.views().contains(&id).then_some(*host))
    }

    /// The view holding the primary role for selection following, wherever it is hosted.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn primary(&self) -> ViewId {
        self.primary
    }

    /// Whether the current render host has a visible split.
    pub(super) fn is_split(&self) -> bool {
        self.hosts.get(&self.host).is_some_and(ViewHost::split)
    }

    /// Expose stable native hosts; opening another does not move any existing view.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn detached_hosts(&self) -> Vec<HostId> {
        self.hosts.keys().copied().filter(|id| *id != HostId::ROOT).collect()
    }

    /// Allocate a distinct input identity and copy only the source's target and navigation.
    /// `replacement` retains the source's pending navigation while seeding a host left behind;
    /// ordinary copies supersede explicit navigation requests but retain first-open PCB framing.
    fn duplicate(&mut self, source: ViewId, replacement: bool) -> Option<ViewId> {
        let id = ViewId(self.next_view);
        let next = self.next_view.checked_add(1)?;
        let source = self.view_mut(source)?;
        let view = if replacement { source.fork_replacement(id) } else { source.fork(id) };
        self.next_view = next;
        self.rest.insert(id, Box::new(view));
        Some(id)
    }

    /// Create another view beside the addressed view, preserving the rest of its host layout.
    pub(super) fn open_beside(&mut self, source: ViewId) -> Option<ViewId> {
        self.open_at(source, None)
    }

    /// Divide only the addressed pane, copying its current view into the requested half.
    /// Other panes and cached documents remain in place; no project data is duplicated.
    /// Without an explicit side, retain the existing adaptive beside placement.
    pub(super) fn open_at(&mut self, source: ViewId, side: Option<pcbcraft_chrome::editor::DockSide>) -> Option<ViewId> {
        self.open_into(source, source, side)
    }

    /// Open a copy of the source's displayed document inside the destination pane.
    /// Validate both addresses before copying; retain the original source placement and cameras.
    pub(super) fn open_into(&mut self, source: ViewId, target: ViewId, side: Option<pcbcraft_chrome::editor::DockSide>) -> Option<ViewId> {
        self.owner(source)?;
        let host = self.owner(target)?;
        let id = self.duplicate(source, false)?;
        if let Some(layout) = self.hosts.get_mut(&host) {
            layout.layout.insert_group_at(target, &Layout::View(id), side);
            if let Some(collapsed) = &mut layout.collapsed {
                collapsed.insert_group_at(target, &Layout::View(id), side);
            }
            layout.rects.clear();
        }
        self.suspend();
        Some(id)
    }

    /// Open another view in its own native host without moving or focusing existing views.
    /// The new host shows that view alone; [`Self::open_window_like`] copies a whole layout.
    pub(super) fn open_window(&mut self, source: ViewId) -> Option<HostId> {
        self.owner(source)?;
        let host = HostId(self.next_host);
        let next = self.next_host.checked_add(1)?;
        let id = self.duplicate(source, false)?;
        self.next_host = next;
        self.hosts.insert(host, ViewHost::new(id));
        self.suspend();
        Some(host)
    }

    /// Open a native host laid out like the window holding `source`: the same visible and cached
    /// documents, divider positions, parked panes and remembered collapsed split. The copy of a
    /// visible `source` takes focus; addressing a cached document focuses the copy of the source
    /// window's focused pane. Every pane is a fresh view forked as [`Self::open_window`] forks
    /// one, with its own document, workspace and cameras. The first reopen of a copied
    /// collapsed split retains those cameras. Later navigation in either window leaves the
    /// other unchanged. The source window keeps every view and its focus; the startup
    /// spare is a seeding slot, not a parked pane, and is not copied. An unknown view, a layout
    /// reference that cannot be copied or an exhausted view or host ID changes nothing. Returns
    /// the new host with each copy paired with its source view in stable screen order.
    pub(super) fn open_window_like(&mut self, source: ViewId) -> Option<(HostId, Vec<(ViewId, ViewId)>)> {
        let owner = self.owner(source)?;
        let host = self.hosts.get(&owner)?;
        // Members in stable screen order, so each copy takes its source's index in the saved tree.
        let mut ids = host.layout.views();
        for id in host.parked.iter().copied().filter(|id| Some(*id) != self.spare).chain(host.collapsed.iter().flat_map(Layout::views)) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        let indices: BTreeMap<ViewId, usize> = ids.iter().copied().enumerate().map(|(index, id)| (id, index)).collect();
        let layout = host.layout.saved_state(&indices)?;
        let collapsed = match host.collapsed.as_ref() {
            None => None,
            Some(tree) => Some(tree.saved_state(&indices)?),
        };
        let parked = host.parked.iter().filter_map(|id| indices.get(id).copied()).collect::<Vec<_>>();
        let focused = if host.layout.visible_views().contains(&source) { source } else { host.focused };
        let focused = *indices.get(&focused)?;
        let new = HostId(self.next_host);
        let next_host = self.next_host.checked_add(1)?;
        self.next_view.checked_add(ids.len() as u64)?;
        let copies = ids.iter().map(|id| self.duplicate(*id, false)).collect::<Option<Vec<_>>>()?;
        let first = *copies.first()?;
        let parked = parked.iter().map(|index| copies.get(*index).copied()).collect::<Option<Vec<_>>>()?;
        // Build the whole host before touching the counters or the host map.
        let host = ViewHost {
            layout: Layout::from_state(&layout, &copies)?,
            focused: *copies.get(focused)?,
            parked,
            collapsed: match collapsed.as_ref() {
                None => None,
                Some(tree) => Some(Layout::from_state(tree, &copies)?),
            },
            keep_copied_cameras_on_reopen: collapsed.is_some(),
            ..ViewHost::new(first)
        };
        self.next_host = next_host;
        self.hosts.insert(new, host);
        self.suspend();
        Some((new, copies.into_iter().zip(ids).collect()))
    }

    /// Remove a placement and collapse only its branch. The caller retains or removes the view.
    fn unplace(&mut self, host: HostId, id: ViewId) {
        if let Some(mut layout) = self.hosts.remove(&host) {
            layout.collapsed = layout.collapsed.take().and_then(|tree| tree.remove(id));
            if let Some(remaining) = layout.layout.remove(id) {
                layout.layout = remaining;
                if layout.focused == id
                    && let Some(first) = layout.layout.visible_views().first()
                {
                    layout.focused = *first;
                }
                layout.rects.clear();
                self.hosts.insert(host, layout);
            } else {
                // Parked panes belong to this host and are discarded when its last leaf moves.
                for parked in layout.parked {
                    self.rest.remove(&parked);
                }
            }
        }
    }

    /// Move a pane and its cached documents to a new native host. A sole primary pane leaves
    /// a replacement behind without consuming the moved view's pending navigation; a sole
    /// detached pane already has the requested placement. The pane's visible document retains
    /// focus even when a cached document ID addresses the move.
    pub(super) fn detach_view(&mut self, id: ViewId) -> Option<HostId> {
        let source = self.owner(id)?;
        let group = self.hosts.get(&source)?.layout.group(id)?.clone();
        let members = group.views();
        let sole = self.hosts.get(&source)?.layout.visible_views().len() == 1;
        if source != self.main && sole {
            return Some(source);
        }
        let host = HostId(self.next_host);
        let next = self.next_host.checked_add(1)?;
        if source == self.main && sole {
            // Leave one view behind without reopening the host's previously collapsed layout.
            let parked = self.hosts.get_mut(&source)?.parked.pop();
            let replacement = if let Some(parked) = parked {
                let camera = self.view(id)?.camera.clone().fork_navigation();
                self.seed_navigation(parked, camera, self.view(id)?.workspace);
                parked
            } else {
                self.duplicate(id, true)?
            };
            if let Some(root) = self.hosts.get_mut(&source) {
                root.layout = Layout::View(replacement);
                root.focused = replacement;
                root.rects.clear();
                for member in &members {
                    root.collapsed = root.collapsed.take().and_then(|layout| layout.remove(*member));
                }
            }
        } else {
            for member in members {
                self.unplace(source, member);
            }
        }
        self.next_host = next;
        let focused = group.visible_views().first().copied().unwrap_or(id);
        self.hosts.insert(host, ViewHost { layout: group, ..ViewHost::new(focused) });
        self.suspend();
        self.bind_main();
        self.cancel_hidden_adoption(false);
        Some(host)
    }

    /// Dock a whole native pane, retaining its cached document navigation. Other panes and
    /// windows stay in place; an emptied source host and its parked views are pruned.
    pub(super) fn dock_view(&mut self, id: ViewId) {
        if self.owner(id) == Some(self.main) {
            return;
        }
        if let Some(target) = self.hosts.get(&self.main).map(|host| host.focused) {
            self.move_beside(id, target);
        }
    }

    /// Move a pane and all cached documents beside a pane in another host. Validate both
    /// placements before removing anything; the sole main pane leaves a replacement behind.
    /// Runtime IDs, cameras (including deferred navigation), document state and the remaining
    /// split trees are retained. The replacement inherits no pending navigation from the moved view.
    /// Keep that replacement in the remembered split too, so reopening preserves focus and saving.
    pub(super) fn move_beside(&mut self, id: ViewId, target: ViewId) -> bool {
        self.move_to(id, target, None)
    }

    /// Move a whole pane to the requested edge, within a host or across native hosts.
    /// Validate distinct groups before removal; adaptive moves retain the cross-host policy.
    pub(super) fn move_to(&mut self, id: ViewId, target: ViewId, side: Option<pcbcraft_chrome::editor::DockSide>) -> bool {
        self.move_group(id, target, crate::editor_layout::DockPlacement::Pane(side))
    }

    /// Move an existing pane to an outer edge of the destination window's entire layout.
    pub(super) fn move_to_window(&mut self, id: ViewId, target: ViewId, side: pcbcraft_chrome::editor::DockSide) -> bool {
        self.move_group(id, target, crate::editor_layout::DockPlacement::Window(side))
    }

    /// Validate placement before unplacing the source, sharing focus, cached groups and host cleanup.
    fn move_group(&mut self, id: ViewId, target: ViewId, placement: crate::editor_layout::DockPlacement) -> bool {
        use crate::editor_layout::DockPlacement;
        let (Some(source), Some(destination)) = (self.owner(id), self.owner(target)) else { return false };
        if source == destination && matches!(placement, DockPlacement::Pane(None)) {
            return false;
        }
        let Some(group) = self.hosts.get(&source).and_then(|host| host.layout.group(id)).cloned() else { return false };
        if matches!(placement, DockPlacement::Pane(_)) && group.views().contains(&target) {
            return false;
        }
        if matches!(placement, DockPlacement::Window(_)) && source == destination && self.hosts[&source].layout.visible_views().len() == 1 {
            return false;
        }
        if source == self.main && self.hosts.get(&source).is_some_and(|host| host.layout.visible_views().len() == 1) {
            let Some(replacement) = self.duplicate(id, true) else { return false };
            if let Some(host) = self.hosts.get_mut(&source) {
                host.layout.insert(id, replacement);
                if let Some(collapsed) = &mut host.collapsed {
                    collapsed.insert(id, replacement);
                }
            }
        }
        let focused = group.visible_views().first().copied().unwrap_or(id);
        let members = group.views();
        for member in members {
            self.unplace(source, member);
        }
        if let Some(host) = self.hosts.get_mut(&destination) {
            placement.insert(&mut host.layout, target, &group);
            if let Some(collapsed) = &mut host.collapsed {
                placement.insert(collapsed, target, &group);
            }
            host.focused = focused;
            host.rects.clear();
        }
        self.suspend();
        self.bind_main();
        self.prune_closed();
        self.cancel_hidden_adoption(false);
        true
    }

    /// Reposition a pane within its current host without creating a window or a view. Cached
    /// documents travel together; layout ratios and independent presentation state stay intact.
    /// Reject unknown IDs, different hosts and two addresses in the same pane before changing it.
    pub(super) fn reorder_view(&mut self, id: ViewId, target: ViewId) -> bool {
        let Some(owner) = self.owner(id).filter(|host| self.owner(target) == Some(*host)) else { return false };
        let Some(host) = self.hosts.get_mut(&owner) else { return false };
        if !host.layout.reorder(id, target) {
            return false;
        }
        if let Some(collapsed) = &mut host.collapsed {
            collapsed.reorder(id, target);
        }
        host.focused = host.layout.group(id).and_then(|group| group.visible_views().first().copied()).unwrap_or(id);
        host.rects.clear();
        self.suspend();
        self.bind_main();
        true
    }

    /// Restore the current main host's render slot, including after the original window closes.
    pub(super) fn bind_main(&mut self) {
        self.host = self.main;
        if let Some(root) = self.hosts.get(&self.main) {
            self.bind(root.focused);
        }
    }

    /// Dismiss any host while another survives, promoting a survivor without changing its layout.
    /// Removed IDs are never reused, so stale dialogs and delayed input cannot address a new view.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn close_host(&mut self, host: HostId) {
        if !self.hosts.contains_key(&host) || self.hosts.len() == 1 {
            return;
        }
        if host == self.main
            && let Some(next) = self.hosts.keys().copied().find(|id| *id != host)
        {
            self.main = next;
        }
        self.bind_main();
        if let Some(layout) = self.hosts.remove(&host) {
            for id in layout.layout.views().into_iter().chain(layout.parked) {
                self.rest.remove(&id);
            }
            self.prune_closed();
        }
    }

    /// Close a whole pane, including its cached documents, except the last primary pane.
    /// Other placements and navigation survive; closing never reveals an older document.
    pub(super) fn close_view(&mut self, id: ViewId) {
        let Some(host) = self.owner(id) else {
            return;
        };
        if host == self.main && self.hosts.get(&host).is_some_and(|host| host.layout.visible_views().len() == 1) {
            return;
        }
        let Some(members) = self.hosts.get(&host).and_then(|host| host.layout.group(id)).map(Layout::views) else {
            return;
        };
        for member in &members {
            self.unplace(host, *member);
        }
        self.bind_main();
        for member in members {
            self.rest.remove(&member);
        }
        self.prune_closed();
        self.cancel_hidden_adoption(false);
    }

    /// Remove selection/navigation references to closed views and choose a surviving primary
    /// role if necessary. Focus changes never change this role.
    fn prune_closed(&mut self) {
        let live: BTreeSet<_> = std::iter::once(self.active.id()).chain(self.rest.keys().copied()).collect();
        if self.report_probe.as_ref().is_some_and(|probe| !live.contains(&probe.source.view())) {
            self.report_probe = None;
        }
        self.pending_reveal.retain(|_, pending| live.contains(&pending.source.view()) && live.contains(&pending.target.view()));
        if self.selection_source.is_some_and(|(id, _)| self.view(id).is_none()) {
            self.selection_source = None;
        }
        if self.view(self.primary).is_none() {
            self.primary = self.active.id();
        }
    }

    /// Seed every live and cached view with the remembered schematic and PCB spacings. Each
    /// view's active and parked workspace cameras take their own value, so switching workspaces
    /// does not make one editor inherit the other's spacing. Invalid values leave a camera's
    /// current spacing unchanged.
    pub(super) fn set_grid_defaults(&mut self, schematic_nm: i64, board_nm: i64) {
        for view in self.all_mut() {
            view.set_grid_defaults(schematic_nm, board_nm);
        }
    }

    /// Seed every live and cached view with the remembered schematic and PCB snapping, as
    /// [`Self::set_grid_defaults`] does for the spacing.
    pub(super) fn set_snap_defaults(&mut self, schematic: bool, board: bool) {
        for view in self.all_mut() {
            view.set_snap_defaults(schematic, board);
        }
    }

    /// Bind all live and cached views after successful file adoption, preserving host placement
    /// and workspace choices. This explicit project replacement precedes saved-layout restoration;
    /// ordinary synchronization must still retain genuinely missing document placeholders.
    pub(super) fn bind_opened_project(&mut self, session: &Session) {
        for view in self.all_mut() {
            view.bind_opened_project(session);
        }
        self.selection_source = None;
        self.report_probe = None;
        self.net_probe = None;
        self.pending_reveal.clear();
    }

    /// Synchronize every visible and parked view with the authoritative project opening.
    pub(super) fn sync(&mut self, session: &Session) {
        let mut changed = false;
        for view in self.all_mut() {
            changed |= view.sync(session);
        }
        if changed {
            self.selection_source = None;
            self.pending_reveal.clear();
        }
        if self.net_probe.is_some() && !self.net_probe_current(session) {
            self.net_probe = None;
        }
        self.drop_stale_report_probe(session);
    }

    /// Clear a captured report probe whose source or DRC report is no longer current.
    pub(super) fn drop_stale_report_probe(&mut self, session: &Session) -> bool {
        if self.report_probe.as_ref().is_some_and(|probe| !self.probe_is_current(probe, session)) {
            self.report_probe = None;
            return true;
        }
        false
    }

    /// Explicit component navigation addresses all open documents, including parked board tabs.
    pub(super) fn reveal_component(&mut self, key: &str, session: &Session) {
        let Some(project) = session.project() else { return };
        let mut all = Selection::default();
        all.symbols.extend(project.all_symbols().filter(|unit| unit.component_id() == key).map(|unit| unit.id()));
        self.selection_source = None;
        self.report_probe = None;
        self.pending_reveal.clear();
        let visible: Vec<_> = self.hosts.values().flat_map(|host| host.layout.visible_views()).collect();
        for id in visible {
            let Some(view) = self.view(id) else { continue };
            if view.workspace == Workspace::Schematic
                && let Some(current) = view.snapshot(session)
            {
                let mut local = all.clone();
                local.retain(&current);
                if local.is_empty()
                    && let Some(sheet) = project.first_sheet_for_symbols(&all)
                {
                    self.show_sheet_in_pane(id, sheet, session);
                }
            }
        }
        for view in std::iter::once(self.active.as_mut()).chain(self.rest.values_mut().map(Box::as_mut)) {
            match view.target() {
                Some(DocumentTarget::Sheet(_)) => {
                    let Some(current) = view.snapshot(session) else { continue };
                    let mut local = all.clone();
                    local.retain(&current);
                    view.inspection.clear();
                    view.schematic.selected_hierarchy = None;
                    view.schematic.selected_leg = None;
                    // Frame a real unit after layout, not empty space between distant units.
                    if let Some(id) = local.symbols.iter().next() {
                        let bounds = view.camera.selection_bounds(&current, &Selection::one_symbol(id.clone()));
                        view.camera.request_frame(bounds);
                    }
                    view.filters.retain(&mut local, Some(&current));
                    view.schematic.selection = local;
                }
                Some(DocumentTarget::Board(target)) => {
                    let Some(board) = project.board_view(target) else { continue };
                    view.inspection.clear();
                    view.board.reference = Default::default();
                    view.board.tracks.selected.clear();
                    view.board.zones.select(None);
                    view.board.drawing.select(None);
                    let mut selection = BoardSelection { footprints: board.footprints_for_selection(&all), ..Default::default() };
                    let bounds = view.camera.board_selection_bounds(board, &selection);
                    view.camera.request_frame(bounds);
                    view.filters.retain_unlocked_footprints(board, &mut selection.footprints);
                    view.board.selection = if view.filters.footprints { selection.footprints } else { Default::default() };
                }
                _ => {}
            }
        }
    }

    /// Set a schematic selection, then broadcast correspondence without editing recipients.
    fn select(&mut self, mut selection: Selection, session: &Session, policy: SelectionFollow) {
        self.active.filters.retain(&mut selection, self.active.snapshot(session).as_deref());
        if self.active.workspace != Workspace::Schematic {
            return;
        }
        self.active.inspection.clear();
        self.active.schematic.selected_hierarchy = None;
        self.active.schematic.selection = selection;
        self.selection_changed(session, policy);
    }

    /// Select board placements explicitly; a highlight never calls this handler.
    pub(super) fn select_board(&mut self, mut selection: std::collections::BTreeSet<String>, session: &Session, policy: SelectionFollow) {
        if self.active.workspace != Workspace::Board {
            return;
        }
        if !self.active.filters.include_locked
            && let Some(board) = self.active.board.target.and_then(|target| session.project()?.board_view(target))
        {
            self.active.filters.retain_unlocked_footprints(board, &mut selection);
        }
        self.active.inspection.clear();
        self.active.board.reference = Default::default();
        if !selection.is_empty() {
            self.active.board.drawing.cancel();
            self.active.board.zones.cancel();
            self.active.board.zones.select(None);
            self.active.board.drawing.select(None);
            self.active.board.tracks.cancel();
            self.active.board.tracks.selected.clear();
        }
        self.active.board.selection = if self.active.filters.footprints { selection } else { Default::default() };
        self.selection_changed(session, policy);
    }

    /// Select text independently of editable footprint geometry and project its owning component to other views.
    pub(super) fn select_board_reference(&mut self, footprint: String, session: &Session, policy: SelectionFollow) {
        if self.active.workspace != Workspace::Board || !self.active.filters.footprints {
            return;
        }
        if !self.active.filters.include_locked
            && self.active.board.target.and_then(|target| session.project()?.board_view(target)?.footprint_locked(&footprint)) == Some(true)
        {
            return;
        }
        self.active.inspection.clear();
        self.active.board.selection.clear();
        self.active.board.drawing.cancel();
        self.active.board.zones.cancel();
        self.active.board.zones.select(None);
        self.active.board.drawing.select(None);
        self.active.board.tracks.cancel();
        self.active.board.tracks.selected.clear();
        self.active.board.reference.select(footprint);
        self.active.board.properties_collapsed = false;
        self.selection_changed(session, policy);
    }

    /// Remember the source workspace as well as view, so switching one view can reveal its
    /// counterpart without turning the old selection into edit authority in the new workspace.
    fn selection_changed(&mut self, session: &Session, policy: SelectionFollow) {
        self.selection_source = Some((self.active.id(), self.active.workspace));
        self.report_probe = None;
        self.pending_reveal.clear();
        let Some(source) = self.active.input(session) else {
            return;
        };
        self.schedule_follow(source, session, policy, FollowEvent::Selection);
    }

    /// Cancel the transient probe and any camera moves it queued.
    pub(super) fn clear_net_probe(&mut self) {
        self.net_probe = None;
        self.pending_reveal.retain(|_, pending| !pending.net);
    }

    /// Queue a net probe through the same directional policy and view lifetime as selection.
    pub(super) fn schedule_net_follow(&mut self, id: ViewId, session: &Session, policy: SelectionFollow) {
        self.pending_reveal.clear();
        if let Some(source) = self
            .view(id)
            .and_then(|view| if view.render.is_some() { view.layer_color_input(session).map(|(input, _)| input) } else { view.input(session) })
        {
            self.schedule_follow(source, session, policy, FollowEvent::Net);
        }
    }

    /// Queue one reveal per eligible visible pane. Editor net probes cross workspaces.
    /// Render probes and ordinary selections can also reach editors in the same workspace.
    fn schedule_follow(&mut self, source: ViewInput, session: &Session, policy: SelectionFollow, event: FollowEvent) {
        let net = event == FollowEvent::Net;
        let from_primary = self.in_primary_pane(source.view());
        for id in self.hosts.values().flat_map(|host| host.layout.visible_views()) {
            let allowed = match policy {
                SelectionFollow::Off => false,
                SelectionFollow::Both => true,
                SelectionFollow::SecondaryFollowsPrimary => from_primary,
                SelectionFollow::PrimaryFollowsSecondary => self.in_primary_pane(id),
            };
            if id != source.view()
                && allowed
                && let Some(view) = self.view(id)
                && let Some(target) = if cfg!(not(target_arch = "wasm32")) && view.render.is_some() {
                    // Read-only board token, not permission to edit through the auxiliary pane.
                    view.layer_color_input(session).filter(|_| event == FollowEvent::Selection).map(|(input, _)| input)
                } else {
                    view.input(session).filter(|_| {
                        self.view(source.view()).is_some_and(|origin| !net || origin.render.is_some() || origin.workspace != view.workspace)
                    })
                }
            {
                let inspection = !net && self.view(source.view()).is_some_and(|view| !view.inspection.is_empty());
                let render_camera = view.render.as_ref().map(|state| state.reveal_camera());
                self.pending_reveal.insert(id, PendingReveal { render_camera, waiting_for_preview: false, source, target, policy, net, inspection });
            }
        }
    }

    /// The primary role belongs to the pane holding the primary view, whichever cached document
    /// it displays, so directed following continues after the pane changes sheet.
    fn in_primary_pane(&self, id: ViewId) -> bool {
        id == self.primary
            || self
                .owner(self.primary)
                .and_then(|host| self.hosts.get(&host)?.layout.group(self.primary))
                .is_some_and(|pane| pane.views().contains(&id))
    }

    /// Project an Update PCB row's schematic and physical part instances separately, so a
    /// pre-Apply relink highlights the live schematic symbol beside its prior PCB footprint.
    pub(super) fn probe_update_parts(
        &mut self,
        source: ViewId,
        board: BoardTarget,
        schematic_parts: &BTreeSet<u64>,
        board_parts: &BTreeSet<u64>,
        session: &Session,
    ) {
        let Some(view) = session.project().and_then(|project| project.board_view(board)) else { return };
        self.show_report_probe(source, board, schematic_parts, view.footprints_for_parts(board_parts), view, session, None);
    }

    /// Project a current finding. The marker, not the owning placement, locates the fault. The
    /// owning view frames the finding itself, so peer board views keep their cameras; schematic
    /// views still reveal the linked parts.
    pub(super) fn probe_drc_finding(&mut self, source: ViewId, board: BoardTarget, index: usize, session: &Session) {
        let Some(view) = session.project().and_then(|project| project.board_view(board)) else { return };
        let Some((generation, items)) = self.view(source).and_then(|view| {
            let generation = view.board.drc.finding_generation(session, board, index)?;
            let items = view.board.drc.finding_items(session, board, index)?;
            Some((generation, items))
        }) else {
            return;
        };
        let (parts, footprints) = Self::resolve_drc_items(items, view);
        self.show_report_probe(source, board, &parts, footprints, view, session, Some((generation, index)));
    }

    /// Recognize DRC footprint and pad addresses, not track/via IDs, text or coordinates.
    fn resolve_drc_items(items: &[String], view: BoardView<'_>) -> (BTreeSet<u64>, BTreeSet<String>) {
        let owners: BTreeSet<_> = items.iter().map(|item| item.split_once(':').map_or(item.as_str(), |(owner, _)| owner)).collect();
        let mut parts = BTreeSet::new();
        let mut footprints = BTreeSet::new();
        for owner in owners {
            if let Some(part) = view.footprint_part(owner) {
                parts.insert(part);
                footprints.insert(owner.to_owned());
            }
        }
        (parts, footprints)
    }

    /// Resolve a report once. Work scales with the clicked row's addresses plus at most one
    /// pass over native symbols, not that pass multiplied by the number of open views. With
    /// a DRC finding, board views highlight the report without panning to it.
    #[allow(clippy::too_many_arguments)]
    fn show_report_probe(
        &mut self,
        source: ViewId,
        board: BoardTarget,
        parts: &BTreeSet<u64>,
        footprints: BTreeSet<String>,
        project: BoardView<'_>,
        session: &Session,
        drc_finding: Option<(u64, usize)>,
    ) {
        let Some(input) = self.view(source).and_then(|view| view.input(session)) else { return };
        if self.owner(source).is_none() {
            return;
        }
        let mut first_sheet = None;
        let mut by_sheet: HashMap<_, (_, Selection)> = HashMap::new();
        #[cfg(test)]
        let mut symbols_visited = 0;
        if !parts.is_empty() {
            for (sheet, part, unit) in project.sheet_symbols() {
                #[cfg(test)]
                {
                    symbols_visited += 1;
                }
                if parts.contains(&part) {
                    first_sheet.get_or_insert(sheet);
                    by_sheet.entry(sheet).or_insert_with(|| (unit.position, Selection::default())).1.symbols.insert(unit.id());
                }
            }
        }
        let schematic = by_sheet.into_iter().map(|(sheet, (at, selection))| (sheet, (at, Arc::new(selection)))).collect();
        let board_anchor = footprints.first().filter(|_| drc_finding.is_none()).and_then(|id| project.footprint_anchor(id));
        self.selection_source = None;
        self.pending_reveal.clear();
        self.report_probe = Some(ReportProbe {
            source: input,
            drc_finding,
            board,
            schematic,
            first_sheet,
            footprints: Arc::new(footprints),
            board_anchor,
            #[cfg(test)]
            symbols_visited,
        });
        let targets: Vec<_> = self.hosts.values().flat_map(|host| host.layout.visible_views()).collect();
        // An explicit report click reveals regardless of the automatic follow preference.
        for id in targets {
            if self.report_probe_for(id, session).is_some() {
                self.reveal_report(id, session, source);
            }
        }
    }

    /// Do not paint a captured report after an edit, reopen, report replacement or change of source document.
    fn probe_is_current(&self, probe: &ReportProbe, session: &Session) -> bool {
        let source = probe.source.view();
        self.owner(source).is_some()
            && self.view(source).is_some_and(|view| {
                // Fill authority can change without advancing the view's revision.
                view.accepts(probe.source, session)
                    && probe
                        .drc_finding
                        .is_none_or(|(generation, index)| view.board.drc.finding_generation(session, probe.board, index) == Some(generation))
            })
    }

    /// A report applies only to a live project pane in its captured opening.
    fn report_probe_for(&self, id: ViewId, session: &Session) -> Option<&ReportProbe> {
        self.report_probe.as_ref().filter(|probe| {
            self.probe_is_current(probe, session) && self.owner(id).is_some() && self.view(id).and_then(|view| view.input(session)).is_some()
        })
    }

    /// Resolve a live source and destination in this opening. A source workspace may be parked
    /// within its view after switching, but closed views or replaced projects cannot contribute.
    fn probe_source(&self, id: ViewId, session: &Session) -> Option<(&EditorView, Workspace)> {
        let (source_id, workspace) = self.selection_source?;
        let source = self.view(source_id)?;
        let target = self.view(id)?;
        if (source_id == id && target.workspace == workspace)
            || self.owner(source_id).is_none()
            || self.owner(id).is_none()
            || !source.shares_project(target, session)
        {
            return None;
        }
        Some((source, workspace))
    }

    /// Make a changed inspection the latest selection source, as an edit selection change does,
    /// so the other views paint its exact counterparts, and queue Follow selection under `policy`
    /// through the same one-shot reveals. Nothing is focused or selected.
    pub(super) fn inspection_changed(&mut self, id: ViewId, session: &Session, policy: SelectionFollow) {
        let Some(workspace) = self.view(id).map(|view| view.workspace) else { return };
        self.selection_source = Some((id, workspace));
        self.report_probe = None;
        self.pending_reveal.clear();
        if let Some(source) = self.view(id).and_then(|view| view.input(session)) {
            self.schedule_follow(source, session, policy, FollowEvent::Inspection);
        }
    }

    /// The inspection of the latest source that view `id` receives, empty when it receives none.
    pub(super) fn probe_inspection(&self, id: ViewId, session: &Session) -> &[Source] {
        self.probe_source(id, session).map_or(&[], |(source, _)| source.inspection.as_slice())
    }

    /// Exact pin/pad counterparts of the inspection view `id` receives, on any sheet or board.
    /// Only identities the resolver returns are used, so an unavailable mapping gives nothing
    /// and no owner or other pad stands in.
    fn inspection_resolved<'a>(&'a self, id: ViewId, session: &'a Session) -> impl Iterator<Item = Source> + 'a {
        self.probe_inspection(id, session).iter().flat_map(|target| exact_endpoints(session.resolve_counterparts(*target, session.revision())))
    }

    /// What each of `views` receives from the latest inspection source, for `inspect_editor`, in
    /// their order: `null` for a view that is not a schematic or PCB editor pane or receives
    /// nothing, else the `source_view`, one entry per inspected target with the resolver's
    /// `status` and its exact `terminals` and `pads` on any sheet or board, and the `highlighted`
    /// addresses that view paints. Both come from the endpoints the canvases use, so an
    /// unavailable target lists no address. The reports share `share` encoded bytes: once they
    /// would pass it, building stops and every report keeps its `source_view` and says `truncated`.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn inspect_counterparts(&self, views: &[ViewId], session: &Session, share: usize) -> Vec<serde_json::Value> {
        let marker = |source: u64| serde_json::json!({"source_view": source, "truncated": true});
        let mut left = Some(share);
        let mut reports: Vec<_> = views
            .iter()
            .map(|id| {
                let received = self.view(*id).filter(|view| !view.auxiliary()).zip(self.probe_source(*id, session));
                let Some((view, (source, _))) = received.filter(|(_, (source, _))| !source.inspection.is_empty()) else {
                    return serde_json::Value::Null;
                };
                let whole = left.and_then(|bytes| counterpart_report(view, source, session, bytes));
                left = whole.as_ref().zip(left).map(|((_, used), bytes)| bytes.saturating_sub(*used));
                whole.map_or_else(|| marker(source.id().0), |(report, _)| report)
            })
            .collect();
        if left.is_none() {
            for report in reports.iter_mut().filter(|report| !report.is_null()) {
                *report = marker(report["source_view"].as_u64().unwrap_or_default());
            }
        }
        reports
    }

    /// Exact pin/pad counterparts of the latest source's inspection that view `id` shows: its
    /// sheet's terminals or its board's visible lands.
    pub(super) fn inspection_counterparts(&self, id: ViewId, session: &Session) -> Vec<Source> {
        let Some(view) = self.view(id) else { return Vec::new() };
        crate::inspection_selection::shown_among(view, session, self.inspection_resolved(id, session))
    }

    /// Resolve an ordinary edit selection and whether it may reveal across sheets.
    fn schematic_probe(&self, id: ViewId, session: &Session) -> Option<(bool, Selection)> {
        let (source, workspace) = self.probe_source(id, session)?;
        let selection = match workspace {
            Workspace::Schematic => {
                if source.workspace == Workspace::Schematic && !self.view(id).is_some_and(|target| source.shares_sheet(target, session)) {
                    Selection::default()
                } else {
                    source.schematic.selection.clone()
                }
            }
            Workspace::Board => session
                .project()
                .and_then(|p| p.board_view(source.board.target?))
                .map_or_else(Selection::default, |board| board.selection_for_footprints(&source.board.probe_footprints())),
        };
        Some((workspace == Workspace::Board, selection))
    }

    /// Filter ordinary counterparts to the displayed sheet; share the prefiltered report set.
    pub(super) fn schematic_paint_highlight(&self, id: ViewId, session: &Session) -> PaintHighlight<Selection> {
        if let Some(probe) = self.report_probe_for(id, session) {
            if let Some(DocumentTarget::Sheet(sheet)) = self.view(id).and_then(EditorView::target)
                && let Some((_, selection)) = probe.schematic.get(&sheet)
            {
                return PaintHighlight::Shared(Arc::clone(selection));
            }
            return PaintHighlight::Owned(Selection::default());
        }
        PaintHighlight::Owned(self.selection_highlight(id, session))
    }

    /// Restrict ordinary cross-probe highlights to objects present in the target view's snapshot.
    fn selection_highlight(&self, id: ViewId, session: &Session) -> Selection {
        let Some((_, mut selection)) = self.schematic_probe(id, session) else {
            return Selection::default();
        };
        let Some(project) = self.view(id).and_then(|view| view.snapshot(session)) else {
            return Selection::default();
        };
        selection.retain(&project);
        selection
    }

    /// Share report counterparts for the captured board, retaining stable placement IDs.
    pub(super) fn board_paint_highlight(&self, id: ViewId, session: &Session) -> PaintHighlight<BTreeSet<String>> {
        if let Some(probe) = self.report_probe_for(id, session) {
            return if self.view(id).and_then(EditorView::target) == Some(DocumentTarget::Board(probe.board)) {
                PaintHighlight::Shared(Arc::clone(&probe.footprints))
            } else {
                PaintHighlight::Owned(BTreeSet::new())
            };
        }
        PaintHighlight::Owned(self.board_selection_highlight(id, session))
    }

    /// Copy the schematic highlights that would be painted in this view, not its edit selection.
    #[cfg(test)]
    pub(super) fn highlight_for(&self, id: ViewId, session: &Session) -> Selection {
        self.schematic_paint_highlight(id, session).clone()
    }

    /// Copy the footprint IDs that would be highlighted in this board view, not its edit selection.
    #[cfg(test)]
    pub(super) fn board_highlight_for(&self, id: ViewId, session: &Session) -> BTreeSet<String> {
        self.board_paint_highlight(id, session).clone()
    }

    /// Project ordinary edit selection only, separately from the captured report highlights.
    fn board_selection_highlight(&self, id: ViewId, session: &Session) -> BTreeSet<String> {
        let Some((source, workspace)) = self.probe_source(id, session) else {
            return Default::default();
        };
        footprints_on(source, workspace, self.view(id).and_then(|view| view.board.target), session)
    }

    /// Footprints 3D pane `id` highlights on the board it shows, by the rules a PCB Layout view of
    /// that board paints with: a current report's counterparts on that board, otherwise the latest
    /// PCB Layout selection on that board or the latest schematic selection projected onto it.
    /// The pane holds no project input, so its board must instead still be in this opening.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn render_highlight(&self, id: ViewId, session: &Session) -> BTreeSet<String> {
        let Some(target) = self.view(id).and_then(|view| view.render.as_ref()?.target()) else {
            return BTreeSet::new();
        };
        if self.owner(id).is_none() || session.project().and_then(|project| project.board_view(target)).is_none() {
            return BTreeSet::new();
        }
        if let Some(probe) = self.report_probe.as_ref().filter(|probe| self.probe_is_current(probe, session)) {
            return if probe.board == target { (*probe.footprints).clone() } else { BTreeSet::new() };
        }
        let Some((source_id, workspace)) = self.selection_source else {
            return BTreeSet::new();
        };
        match self.view(source_id) {
            Some(source) if source_id != id && self.owner(source_id).is_some() && source.input(session).is_some() => {
                footprints_on(source, workspace, Some(target), session)
            }
            _ => BTreeSet::new(),
        }
    }

    /// The PCB Layout view a 3D pane selects in: the latest selection source when it shows the
    /// pane's board, otherwise a visible PCB Layout view of that board, otherwise a cached one.
    #[cfg(not(target_arch = "wasm32"))]
    fn render_layout_view(&self, id: ViewId, session: &Session) -> Result<ViewId, String> {
        let target = self.view(id).and_then(|view| view.render.as_ref()?.target()).ok_or("Choose a board for this 3D view first.")?;
        let shows = |candidate: ViewId| {
            self.owner(candidate).is_some()
                && self.view(candidate).is_some_and(|view| {
                    view.render.is_none() && view.workspace == Workspace::Board && view.board.target == Some(target) && view.input(session).is_some()
                })
        };
        let source = self.selection_source.map(|(view, _)| view);
        let visible = self.hosts.values().flat_map(|host| host.layout.visible_views());
        let cached = std::iter::once(self.active.id()).chain(self.rest.keys().copied());
        source
            .into_iter()
            .chain(visible)
            .chain(cached)
            .find(|&candidate| shows(candidate))
            .ok_or_else(|| "Open PCB Layout for this board to select its parts from 3D.".to_owned())
    }

    /// Modified picks extend the receiving layout's edit selection, not a report, schematic
    /// cross-probe or selected reference that happens to highlight a body in 3D.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn render_edit_selection(&self, id: ViewId, session: &Session) -> Result<&BTreeSet<String>, String> {
        let layout = self.render_layout_view(id, session)?;
        Ok(&self.view(layout).ok_or("The addressed view closed")?.board.selection)
    }

    /// Select footprints from 3D pane `id` in the PCB Layout view of its board, through the same
    /// checks and selection change as `view.select_footprints` addressed to that view. This is view
    /// state only: the project and its history are unchanged. Returns the view that selected.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn select_from_render(
        &mut self,
        id: ViewId,
        wanted: BTreeSet<String>,
        session: &Session,
        policy: SelectionFollow,
    ) -> Result<ViewId, String> {
        let layout = self.render_layout_view(id, session)?;
        self.check_footprint_selection(layout, &wanted, session)?;
        let previous = self.active.id();
        self.bind(layout);
        self.active.cancel_gesture();
        self.select_board(wanted, session, policy);
        // The pane where the click originated must not follow its own selection.
        self.pending_reveal.remove(&id);
        self.bind(previous);
        Ok(layout)
    }

    /// Refuse footprints that view `id`'s board, Selection filters or locked-part setting leave
    /// out, before any selection changes.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn check_footprint_selection(&self, id: ViewId, wanted: &BTreeSet<String>, session: &Session) -> Result<(), String> {
        let state = self.view(id).ok_or("The addressed view closed")?;
        let board = state.board.target.and_then(|target| session.project()?.board_view(target));
        if wanted.iter().any(|id| board.and_then(|board| board.footprint_locked(id)).is_none()) {
            return Err("Some of those footprints aren't on this view's board. Inspect the project for current IDs.".to_owned());
        }
        if !wanted.is_empty() && !state.filters.footprints {
            return Err("Footprint selection is disabled in this view".into());
        }
        if !state.filters.include_locked && wanted.iter().any(|id| board.and_then(|board| board.footprint_locked(id)) == Some(true)) {
            return Err("Locked footprint selection is disabled in this view".into());
        }
        Ok(())
    }

    /// Consume a reveal once, after the target host supplies geometry. Stale inputs, changed
    /// policies, closed hosts and a pruned source inspection discard it, and each target uses
    /// its own coordinate system.
    fn reveal_for(&mut self, id: ViewId, session: &Session, policy: SelectionFollow, appearance: &crate::board_appearance::Appearance) -> bool {
        let target = self.view(id).and_then(|view| view.input(session));
        let Some(pending) = self.take_reveal(id, session, policy, target) else {
            return false;
        };
        if pending.net { self.reveal_net(id, session, pending, appearance) } else { self.reveal_highlight(id, session, policy) }
    }

    /// Consume only a current read-only board reveal; render panes have no editor input.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn take_render_reveal(&mut self, id: ViewId, session: &Session, policy: SelectionFollow) -> bool {
        let target = self.view(id).and_then(|view| view.layer_color_input(session)).map(|(input, _)| input);
        let Some(pending) = self.take_reveal(id, session, policy, target) else { return false };
        let Some(state) = self.view(id).and_then(|view| view.render.as_ref()) else { return false };
        // An additive edit can restore its inspection after scheduling the selection.
        // Do not defer or pan to the retained components in place of exact counterparts.
        if pending.net
            || pending.inspection
            || self.view(pending.source.view()).is_some_and(|source| !source.inspection.is_empty())
            || state.cancel_reveal()
        {
            return false;
        }
        if !state.preview_current(session) {
            // Only the preview worker needs to wake us. Revalidate the same token on its next paint.
            self.pending_reveal.insert(id, PendingReveal { waiting_for_preview: true, ..pending });
            return false;
        }
        true
    }

    /// A preview worker wakes its own pane. Only unvisited recipients need a cross-host wake.
    pub(super) fn reveal_needs_repaint(&self) -> bool {
        self.pending_reveal.values().any(|pending| !pending.waiting_for_preview)
    }

    /// Discard a queued pan if its source, recipient, policy or inspection has changed.
    fn take_reveal(&mut self, id: ViewId, session: &Session, policy: SelectionFollow, target: Option<ViewInput>) -> Option<PendingReveal> {
        let pending = self.pending_reveal.remove(&id)?;
        if pending.policy != policy
            || pending
                .render_camera
                .is_some_and(|pose| self.view(id).and_then(|v| v.render.as_ref()).is_none_or(|state| state.reveal_camera() != pose))
            || self.owner(id).is_none()
            || self.owner(pending.source.view()).is_none()
            || !self.view(pending.source.view()).is_some_and(|view| {
                view.accepts(pending.source, session)
                    || (pending.net && view.render.is_some() && view.layer_color_input(session).is_some_and(|(input, _)| input == pending.source))
            })
            || pending.inspection && self.view(pending.source.view()).is_some_and(|view| view.inspection.is_empty())
            || target != Some(pending.target)
        {
            return None;
        }
        Some(pending)
    }

    /// Bring a matching net into the receiving pane. If the current schematic sheet has
    /// no part of the net, show a matching sheet and defer panning until that tab paints.
    fn reveal_net(&mut self, id: ViewId, session: &Session, pending: PendingReveal, appearance: &crate::board_appearance::Appearance) -> bool {
        if !self.net_probe_current(session) {
            return false;
        }
        let Some(probe) = self.net_probe.as_ref() else { return false };
        match self.view(id).and_then(EditorView::target) {
            Some(DocumentTarget::Sheet(_)) => {
                let (Some(members), Some(current)) = (probe.schematic.clone(), self.view(id).and_then(|view| view.snapshot(session))) else {
                    return false;
                };
                if members.iter().any(|&end| current.endpoint_position(end).is_some()) {
                    if let Some(view) = self.view_mut(id) {
                        view.camera.reveal_net_segments(crate::net_highlight::schematic_segments(&current, &members));
                    }
                    return false;
                }
                let Some(sheet) = current.sheets().find_map(|sheet| {
                    let target = current.for_sheet(sheet.target)?;
                    members.iter().any(|&end| target.endpoint_position(end).is_some()).then_some(sheet.target)
                }) else {
                    return false;
                };
                let Some(shown) = self.show_sheet_in_pane(id, sheet, session) else { return false };
                if let Some(target) = self.view(shown).and_then(|view| view.input(session)) {
                    self.pending_reveal.insert(shown, PendingReveal { target, ..pending });
                }
                true
            }
            Some(DocumentTarget::Board(target)) => {
                if let Some(member) = self.net_probe_for(id, session).and_then(|probe| probe.board_membership)
                    && let Some(board) = session.project().and_then(|project| project.board_view(target))
                    && let Some(view) = self.view_mut(id)
                {
                    crate::net_highlight::reveal_board(view, board, member, pending.target, appearance);
                }
                false
            }
            _ => false,
        }
    }

    /// Reveal the counterpart without selecting it. PCB selections, inspected pads or report
    /// results may change the sheet a schematic pane displays. Report that change so the host
    /// paints the pane again. A board view frames the exact lands of an inspected pin, not their
    /// footprint, and no footprint selected beside the inspection; an inspection without lands
    /// moves nothing.
    pub(super) fn reveal_highlight(&mut self, id: ViewId, session: &Session, policy: SelectionFollow) -> bool {
        if let Some(probe) = self.report_probe_for(id, session) {
            return self.reveal_report(id, session, probe.source.view());
        }
        match self.view(id).map(|view| view.workspace) {
            Some(Workspace::Schematic) => self.reveal_schematic(id, session, policy),
            Some(Workspace::Board) => {
                let highlight =
                    if self.probe_inspection(id, session).is_empty() { self.board_selection_highlight(id, session) } else { Default::default() };
                let pads: Vec<_> = self
                    .inspection_counterparts(id, session)
                    .into_iter()
                    .filter_map(|source| match source {
                        Source::Pad(target) => {
                            let address = target.pad.inspect();
                            Some(format!("{}:{}", address["footprint"].as_str()?, address["pad"].as_str()?))
                        }
                        Source::Terminal(_) => None,
                    })
                    .collect();
                if let Some(view) = self.view_mut(id)
                    && let Some(project) = view.snapshot(session)
                    && let Some(target) = view.board.target.and_then(|target| project.board_view(target))
                {
                    view.camera.reveal_board(target, &highlight, &pads, &view.board.hidden_layers);
                }
                false
            }
            None => false,
        }
    }

    /// Keep a report match on the current sheet, or show the first matching sheet only in a peer
    /// pane, reusing its cached view of that sheet. Reveal one stable anchor per view without
    /// resolving graphics or changing zoom; a newly shown view centers once it has geometry.
    fn reveal_report(&mut self, id: ViewId, session: &Session, origin: ViewId) -> bool {
        let Some(probe) = self.report_probe.as_ref() else { return false };
        let (target, at) = match self.view(id).and_then(EditorView::target) {
            Some(DocumentTarget::Sheet(sheet)) => {
                if let Some(&(at, _)) = probe.schematic.get(&sheet) {
                    (None, at)
                } else if id != origin
                    && let Some(first) = probe.first_sheet
                    && let Some(&(at, _)) = probe.schematic.get(&first)
                {
                    (Some(first), at)
                } else {
                    return false;
                }
            }
            Some(DocumentTarget::Board(board)) if board == probe.board => {
                let Some(at) = probe.board_anchor else { return false };
                (None, at)
            }
            _ => return false,
        };
        let shown = match target {
            Some(sheet) => match self.show_sheet_in_pane(id, sheet, session) {
                Some(shown) => shown,
                None => return false,
            },
            None => id,
        };
        let Some(view) = self.view_mut(shown) else { return false };
        view.camera.reveal_report_anchor(at);
        target.is_some()
    }

    /// Keep a sheet that already contains a match; otherwise use the first matching sheet in
    /// project order. Match the resolved unit IDs, never a reference, sheet name or definition.
    /// A sheet change shows that sheet's document in the same pane and reveals there on its next
    /// paint, once the pane has supplied geometry; the matching sheet then settles in place.
    /// Exact pins of an inspected pad match the same way: by their placed terminal on a sheet.
    /// While the source has an inspection, its resolved pins alone are framed and keep or choose
    /// the sheet: an edit selection kept beside an added inspection is neither framed nor
    /// followed, and an inspection without pins moves nothing.
    fn reveal_schematic(&mut self, id: ViewId, session: &Session, policy: SelectionFollow) -> bool {
        let Some((may_change_sheet, all)) = self.schematic_probe(id, session) else {
            return false;
        };
        let Some(current) = self.view(id).and_then(|view| view.snapshot(session)) else {
            return false;
        };
        let pins: Vec<_> = self
            .inspection_resolved(id, session)
            .filter_map(|source| match source {
                Source::Terminal(target) => Some(target),
                Source::Pad(_) => None,
            })
            .collect();
        let on_sheet: Vec<_> = self.view(id).map_or_else(Vec::new, |view| {
            crate::inspection_selection::shown_among(view, session, pins.iter().copied().map(Source::Terminal))
                .into_iter()
                .filter_map(|source| match source {
                    Source::Terminal(target) => current.terminal_position(target.terminal),
                    Source::Pad(_) => None,
                })
                .collect()
        });
        let inspecting = !self.probe_inspection(id, session).is_empty();
        let mut matches = if inspecting { Default::default() } else { all.clone() };
        matches.retain(&current);
        let keep = if inspecting { !on_sheet.is_empty() } else { !matches.is_empty() };
        if keep {
            if let Some(view) = self.view_mut(id) {
                view.camera.reveal_selection(&current, &matches, &on_sheet);
            }
            return false;
        }
        if !may_change_sheet {
            return false;
        }
        let sheet = if inspecting {
            current.sheets().map(|sheet| sheet.target).find(|sheet| pins.iter().any(|pin| pin.sheet == *sheet))
        } else {
            current.first_sheet_for_symbols(&all)
        };
        let Some(sheet) = sheet else {
            return false;
        };
        let Some(shown) = self.show_sheet_in_pane(id, sheet, session) else {
            return false;
        };
        if let Some((source, _)) = self.selection_source
            && let Some(source) = self.view(source).and_then(|view| view.input(session))
            && let Some(target) = self.view(shown).and_then(|view| view.input(session))
        {
            self.pending_reveal.insert(
                shown,
                PendingReveal { render_camera: None, waiting_for_preview: false, source, target, policy, net: false, inspection: inspecting },
            );
        }
        true
    }

    /// Display a sheet in the addressed view's pane without moving focus. Reuse the pane's cached
    /// view of that sheet, or open one from the addressed view's camera as Browser navigation
    /// does, so every cached document keeps its own navigation. The previous view stays cached.
    fn show_sheet_in_pane(&mut self, id: ViewId, sheet: pcbcraft_engine::SheetTarget, session: &Session) -> Option<ViewId> {
        let target = DocumentTarget::Sheet(sheet);
        let owner = self.owner(id)?;
        let cached = self
            .hosts
            .get(&owner)?
            .layout
            .group(id)?
            .views()
            .into_iter()
            .find(|view| self.view(*view).is_some_and(|view| view.target() == Some(target)));
        let shown = match cached {
            Some(shown) if shown == id => return None,
            Some(shown) => shown,
            None => {
                let shown = self.duplicate(id, false)?;
                if self.view_mut(shown)?.reveal_sheet(sheet, session).is_none() {
                    self.rest.remove(&shown);
                    return None;
                }
                // A fresh sheet inherits this pane's preview, not the source sheet's edit state.
                let preview = self.view(id)?.schematic.variant_preview.clone();
                self.view_mut(shown)?.schematic.variant_preview = preview;
                let host = self.hosts.get_mut(&owner)?;
                host.layout.insert_tab(id, shown);
                if let Some(collapsed) = &mut host.collapsed {
                    collapsed.insert_tab(id, shown);
                }
                shown
            }
        };
        if let Some(view) = self.view_mut(id) {
            view.release_input();
        }
        let host = self.hosts.get_mut(&owner)?;
        host.layout.activate(shown);
        if let Some(collapsed) = &mut host.collapsed {
            collapsed.activate(shown);
        }
        if host.focused == id {
            host.focused = shown;
        }
        host.rects.clear();
        if self.active.id() == id {
            self.bind(shown);
        }
        self.cancel_hidden_adoption(false);
        Some(shown)
    }

    /// Change one target without moving its host or rewriting another view's camera.
    pub(super) fn switch_workspace(&mut self, id: ViewId, workspace: Workspace, session: &Session) {
        self.pending_reveal.clear();
        if let Some(view) = self.view_mut(id) {
            view.switch(workspace, session);
        }
    }

    /// Switch the originating pane's document, retaining prior navigation privately. Views in
    /// other panes stay independent; switching adds no tab strip or named arrangement.
    /// The painting host is kept, so a detached window that opens a sheet stays bound and the
    /// outer host restore still exchanges its panels.
    pub(super) fn open_document(&mut self, source: ViewId, target: DocumentTarget, session: &Session) -> Option<ViewId> {
        if !target.available(session) {
            return None;
        }
        let owner = self.owner(source)?;
        let tabs = self.hosts.get(&owner)?.layout.group(source)?.views();
        let existing = tabs.into_iter().find(|id| self.view(*id).is_some_and(|view| view.target() == Some(target)));
        let id = if let Some(id) = existing {
            id
        } else if self.view(source)?.unavailable() {
            self.view_mut(source)?.open_document(target, session);
            source
        } else {
            let id = self.duplicate(source, false)?;
            self.view_mut(id)?.open_document(target, session);
            let host = self.hosts.get_mut(&owner)?;
            host.layout.insert_tab(source, id);
            if let Some(collapsed) = &mut host.collapsed {
                collapsed.insert_tab(source, id);
            }
            id
        };
        if let Some(host) = self.hosts.get_mut(&owner) {
            host.layout.activate(id);
            if let Some(collapsed) = &mut host.collapsed {
                collapsed.activate(id);
            }
            host.focused = id;
            host.rects.clear();
        }
        if id != source {
            self.suspend();
        }
        // Keep the painting host: a detached window that opens a sheet stays bound, so the
        // outer host restore still exchanges its panels with the main window.
        if let Some(host) = self.hosts.get(&self.host) {
            self.bind(host.focused);
        }
        self.cancel_hidden_adoption(false);
        Some(id)
    }

    /// Cancel every local preview when a modal or Home takes input ownership.
    pub(super) fn cancel_gestures(&mut self) {
        self.cancel_gestures_with(EditorView::cancel_gesture);
    }

    pub(super) fn cancel_gestures_with(&mut self, cancel: fn(&mut EditorView)) {
        self.pending_reveal.clear();
        for view in self.all_mut() {
            cancel(view);
        }
    }

    /// Cancel pending library preparation on any view not currently visible in a shown host.
    /// Home hides the main editor layout while independent native windows stay visible; collapsing
    /// a split or switching a pane's document hides its parked or cached views immediately.
    pub(super) fn cancel_hidden_adoption(&mut self, home: bool) {
        let visible: BTreeSet<ViewId> =
            self.hosts.iter().filter(|(host, _)| !(home && **host == self.main)).flat_map(|(_, host)| host.layout.visible_views()).collect();
        for view in self.all_mut() {
            if !visible.contains(&view.id())
                && let Some(library) = view.library.as_mut()
            {
                library.cancel_adoption();
            }
        }
    }

    /// Invalidate captured input across focus, layout and project transitions without editing.
    pub(super) fn suspend(&mut self) {
        self.pending_reveal.clear();
        for view in self.all_mut() {
            view.release_input();
        }
    }

    /// Change only the current host's focused pane. Other hosts keep their focus and panels.
    fn activate(&mut self, id: ViewId) -> bool {
        if id == self.active.id() || self.owner(id) != Some(self.host) {
            return false;
        }
        self.suspend();
        if let Some(host) = self.hosts.get_mut(&self.host) {
            host.focused = id;
            host.layout.activate(id);
            if let Some(collapsed) = &mut host.collapsed {
                collapsed.activate(id);
            }
        }
        self.bind(id);
        self.cancel_hidden_adoption(false);
        true
    }

    /// Show a parked view, seeding it with navigation forked from a view in `workspace` when it
    /// shows the same one. The startup spare is seeded whole like a new view only the first time
    /// it is shown, whatever its workspace; a view being restored keeps its own snapping.
    fn seed_navigation(&mut self, id: ViewId, camera: crate::canvas_camera::Camera, workspace: Workspace) {
        let spare = self.spare == Some(id);
        if spare {
            self.spare = None;
        }
        if let Some(view) = self.view_mut(id).filter(|view| view.workspace == workspace) {
            if spare {
                view.camera = camera;
            } else {
                view.camera.adopt_navigation(camera);
            }
        }
    }

    /// Toggle a split within this host only. Collapsing parks the other views. Reopening
    /// normally seeds them from the active camera, while the first reopen of a copied split
    /// uses its already copied cameras. Edit selections and grid snapping stay pane-local.
    fn set_split(&mut self, split: bool) {
        if split == self.is_split() {
            return;
        }
        let source = self.active.id();
        if split {
            let (collapsed, keep_copied_cameras) = self
                .hosts
                .get_mut(&self.host)
                .map(|host| (host.collapsed.take(), std::mem::take(&mut host.keep_copied_cameras_on_reopen)))
                .unwrap_or_default();
            if let Some(layout) = collapsed.filter(|layout| matches!(layout, Layout::Split { .. })) {
                if !keep_copied_cameras {
                    for id in layout.views().into_iter().filter(|id| *id != source) {
                        let camera = self.active.camera.fork_navigation();
                        self.seed_navigation(id, camera, self.active.workspace);
                    }
                }
                if let Some(host) = self.hosts.get_mut(&self.host) {
                    host.layout = layout;
                    host.parked.clear();
                }
            } else {
                let parked = self.hosts.get_mut(&self.host).and_then(|host| host.parked.pop());
                if let Some(id) = parked {
                    let library = self.active.library.clone();
                    let manufacturing = self.active.manufacturing.as_mut().map(crate::manufacturing::State::fork);
                    let render = self.active.render.as_ref().map(crate::render_workspace::State::fork);
                    let definition = self.active.definition;
                    if let Some(view) = self.view_mut(id) {
                        view.library = library;
                        view.manufacturing = manufacturing;
                        view.render = render;
                        if view.library.is_some() || view.manufacturing.is_some() || view.render.is_some() {
                            view.definition = None;
                        } else if definition.is_some() {
                            view.definition = definition;
                        }
                    }
                    let camera = self.active.camera.fork_navigation();
                    self.seed_navigation(id, camera, self.active.workspace);
                    if let Some(host) = self.hosts.get_mut(&self.host) {
                        host.layout.insert(source, id);
                    }
                } else {
                    self.open_beside(source);
                }
            }
        } else if let Some(host) = self.hosts.get_mut(&self.host) {
            let group = host.layout.group(source).cloned().unwrap_or(Layout::View(source));
            let retained = group.views();
            let layout = std::mem::replace(&mut host.layout, group);
            let remembered = host.collapsed.take().unwrap_or(layout);
            host.parked = remembered.views().into_iter().filter(|id| !retained.contains(id)).collect();
            host.collapsed = Some(remembered);
            host.keep_copied_cameras_on_reopen = false;
        }
        if let Some(host) = self.hosts.get_mut(&self.host) {
            host.focused = source;
            host.rects.clear();
        }
        self.suspend();
        self.cancel_hidden_adoption(false);
    }
}

impl PcbApp {
    /// Continue the focused canvas behind the entire ribbon, including above peer cards.
    pub(super) fn paint_ribbon_background(&self, ribbon: Option<workspace::RibbonBackground>) {
        let Some(ribbon) = ribbon else { return };
        let shapes = self.view_background_shapes(ribbon.painter(), self.views.active.id(), ribbon.area, Rect::EVERYTHING);
        ribbon.paint(shapes);
    }

    /// Paint exposed chrome margins with the addressed view's canvas palette and settled grid.
    /// A schematic view extends its sheet's paper backdrop. Missing/library views retain a plain
    /// canvas background; no input or model state changes. `painter` lays out frame texts, kept
    /// only within `text_area`.
    fn view_background_shapes(&self, painter: &egui::Painter, id: ViewId, area: Rect, text_area: Rect) -> Vec<egui::Shape> {
        let t = pcbcraft_chrome::Tokens::get();
        let plain = || vec![egui::Shape::rect_filled(area, 0, t.backdrop)];
        let Some(view) = self.views.view(id) else { return plain() };
        if view.manufacturing.is_some() || view.render.is_some() {
            // The fabrication review and the 3D view keep their own fixed palettes, which start
            // from the classic canvas, whatever scheme the PCB canvas uses.
            return vec![egui::Shape::rect_filled(area, 0, pcbcraft_chrome::canvas_scheme::classic().background)];
        }
        if view.unavailable() || view.library.is_some() {
            return plain();
        }
        let (camera, fill, ink, opacity, style) = if let Some(definition) = view.definition {
            let Some(camera) = self.library_editors.view_camera(definition, id) else { return plain() };
            // The margin continues the editor's own grid: same colour, opacity and style.
            let kind = self.library_kind(definition).unwrap_or(pcbcraft_engine::authoring::Kind::Symbol);
            let footprint = kind == pcbcraft_engine::authoring::Kind::Footprint;
            let fill = if footprint { pcbcraft_chrome::canvas_scheme::active().background } else { t.canvas };
            let (opacity, style) = self.preferences.definition_grid();
            (camera, fill, crate::library_editors::grid_ink(kind), opacity, style)
        } else if view.workspace == Workspace::Board {
            let scheme = pcbcraft_chrome::canvas_scheme::active();
            (&view.camera, scheme.background, scheme.grid, self.preferences.grid_opacity(true), self.preferences.board_grid_style)
        } else if let Some(canvas) = view.camera.schematic_rect()
            && let Some(project) = view.snapshot(&self.session)
        {
            return crate::schematic_canvas::backdrop(painter, &project, &view.camera, canvas, area, text_area, self.preferences.schematic_display());
        } else {
            (&view.camera, t.canvas, t.canvas_grid, self.preferences.grid_opacity(false), grid::Style::Dots)
        };
        let mut shapes = vec![egui::Shape::rect_filled(area, 0, fill)];
        if let Some(canvas) = camera.schematic_rect()
            && let Some(color) = grid::color(ink, opacity)
        {
            let origin = camera.screen(pcbcraft_engine::schematic::Point { x_nm: 0, y_nm: 0 }, canvas);
            shapes.extend(grid::shapes(area, origin, camera.snap_step(), color, style));
        }
        shapes
    }

    /// Route explicit selection through the coordinator with the current follow policy. A new
    /// selection replaces the excluded-objects hint of an earlier click.
    pub(super) fn select(&mut self, selection: Selection) {
        self.views.active.schematic.filter_hint = None;
        self.views.active.schematic.selected_leg = None;
        self.views.active.schematic.whole_wire_drag = false;
        self.views.select(selection, &self.session, self.preferences.selection_follow);
    }

    /// Select one revision-bound segment while projecting its wire identity to other views.
    pub(super) fn select_leg(&mut self, leg: schematic_canvas::LegTarget) {
        self.select(Selection::one_wire(leg.wire.clone()));
        if self.views.active.filters.wires {
            self.views.active.schematic.selected_leg = Some(leg);
        }
    }

    /// Change one view's snap spacing and remember it for its workspace. This is presentation
    /// only: the project, its revision, its unsaved state and undo history stay as they are,
    /// nothing moves, and other views keep their own spacing. An in-progress gesture is left
    /// alone; its next snapped point follows the new spacing. Out-of-range values are ignored.
    /// Schematic and PCB views update separate preferences, so changing one never replaces the
    /// other workspace's startup spacing. A view whose document is unavailable keeps the choice
    /// for when the document returns.
    pub(super) fn set_view_grid(&mut self, id: ViewId, spacing_nm: i64) {
        let Some(workspace) = self.views.view(id).map(|view| view.workspace) else {
            return;
        };
        if let Some(view) = self.views.view_mut(id)
            && view.camera.set_snap_nm(spacing_nm)
        {
            view.retain_grid();
            match workspace {
                Workspace::Schematic => self.preferences.schematic_grid_nm = spacing_nm,
                Workspace::Board => self.preferences.board_grid_nm = spacing_nm,
            }
        }
    }

    /// Turn snapping on or off in one view and remember it for its workspace, as
    /// [`Self::set_view_grid`] does for the spacing: presentation only, so the project, its
    /// revision, unsaved state and undo history stay as they are, nothing moves, and other views
    /// keep their own setting.
    pub(super) fn set_view_snap(&mut self, id: ViewId, enabled: bool) {
        if let Some(view) = self.views.view_mut(id) {
            view.camera.set_snap_enabled(enabled);
            view.retain_grid();
            match view.workspace {
                Workspace::Schematic => self.preferences.schematic_grid_snap = enabled,
                Workspace::Board => self.preferences.board_grid_snap = enabled,
            }
        }
    }

    /// Step the active view to the next finer (`finer`) or coarser grid preset, wrapping.
    pub(super) fn cycle_grid(&mut self, finer: bool) {
        let current = self.views.active.camera.snap_nm();
        let presets = self.views.active.workspace.grid_presets();
        if let Some(next) = grid::cycle(current, presets, finer) {
            self.set_view_grid(self.views.active.id(), next);
        }
    }

    /// Apply the presentation action from the View ribbon. A modal owns input until it closes.
    pub(super) fn split_editors(&mut self, ctx: &egui::Context, split: bool) {
        if (self.session.project().is_none() && !self.views.active.auxiliary()) || !matches!(self.dialog, Dialog::None) {
            return;
        }
        self.views.set_split(split);
        self.sync_library_bindings();
        egui::DragAndDrop::clear_payload(ctx);
        ctx.request_repaint();
    }

    /// Whether the panes' navigation bars are blocked: Home, a pending project action, a dialog
    /// other than Preferences, or the modal Parts browser owns input. Preferences is not modal,
    /// so the bars stay usable beside it, while the project canvases still take input only with
    /// no dialog open. A dialog drawn only in another window leaves this one enabled.
    pub(super) fn navigation_blocked(&self) -> bool {
        self.home || self.project_action_pending() || !matches!(self.dialog, Dialog::None | Dialog::Preferences(_)) || self.parts.is_modal()
    }

    /// Note a workspace pane's navigation bar so a press on it next frame leaves focus alone.
    pub(super) fn note_navigation_bar(&mut self, bar: Rect) {
        if let Some(host) = self.views.hosts.get_mut(&self.views.host)
            && bar.is_positive()
        {
            host.navigation_bars.push(bar);
        }
    }

    /// The name a pane's navigation bar gives its canvas: `surface`, numbered by the pane while
    /// the window is split or another pane has focus, so each bar's buttons stay distinct.
    pub(super) fn canvas_name(&self, id: ViewId, surface: &str) -> String {
        if self.views.is_split() || self.views.active.id() != id { format!("{surface} {}", id.0 + 1) } else { surface.to_owned() }
    }

    /// Route focus without moving cameras or editing the document. Release text search and
    /// browser drag ownership when a pane takes over; dialog input remains with its owner.
    /// Focus preserves the addressed pane's project or definition binding.
    pub(super) fn activate_editor(&mut self, ctx: &egui::Context, id: ViewId) {
        if !matches!(self.dialog, Dialog::None) {
            return;
        }
        let changed = self.views.activate(id);
        if changed {
            self.cancel_library_gestures();
        }
        self.sync_library_focus();
        if !changed {
            return;
        }
        self.parts.release_focus(ctx);
        egui::DragAndDrop::clear_payload(ctx);
        ctx.request_repaint();
    }

    /// Resolve which pane in the current host a pointer event at `pointer` may focus.
    fn pointer_focus_target(&self, ctx: &egui::Context, pointer: egui::Pos2, navigating: bool) -> Option<ViewId> {
        let host = self.views.hosts.get(&self.views.host)?;
        let (id, _) = host.rects.iter().find(|(_, rect)| rect.contains(pointer))?;
        let target = *id;
        let foreground = ctx.layer_id_at(pointer).is_some_and(|layer| layer.order != egui::Order::Background);
        let workspace_card = foreground && host.workspace_cards.iter().chain(&host.navigation_bars).any(|rect| rect.contains(pointer));
        if workspace_card || (foreground || navigating) && !self.views.view(target).is_some_and(|view| view.auxiliary()) {
            return None;
        }
        Some(target)
    }

    /// Resolve a new pointer press before consuming keyboard input. A held drag crossing the
    /// divider keeps its original owner; popups and modals do not transfer editor focus.
    /// A middle press alone only navigates, so it pans or zooms a project pane without focusing it.
    /// When right-drag pans, a right press waits for its click: the click focuses the pane and
    /// opens its menu, while a drag pans it without taking focus.
    /// Route a held-drag peer click during workspace paint, before its input would expire.
    pub(super) fn editor_pointer_focus(&mut self, ctx: &egui::Context) -> Option<RoutedClick> {
        if self.parts.is_modal() || !self.views.is_split() || self.home || !matches!(self.dialog, Dialog::None) || egui::Popup::is_any_open(ctx) {
            self.views.active.board.movement.clear_split_pan();
            return None;
        }
        let owner = self.views.active.id();
        let held_group = self.views.active.board.movement.held_source().is_some_and(|source| self.views.active.accepts(source, &self.session));
        let peer_pan_releases = self.split_group_secondary_pan(ctx);
        let right_pans = self.preferences.navigation.right_drag_pan;
        let max_click_dist = ctx.options(|options| options.input_options.max_click_dist);
        // Each button event carries its own position; the frame's last pointer position may
        // already lie in another pane.
        let (actionable_press, clicks, fallback_press) = ctx.input(|input| {
            let right_click = right_pans && input.pointer.button_clicked(egui::PointerButton::Secondary);
            // A primary press decides focus whenever there is one, then another press that can
            // focus (right when right-drag does not pan), even when a navigation-only press
            // came first in the same frame.
            let navigates =
                |button: egui::PointerButton| button == egui::PointerButton::Middle || (right_pans && button == egui::PointerButton::Secondary);
            let press_of = |wanted: &dyn Fn(egui::PointerButton) -> bool| {
                input.events.iter().enumerate().find_map(|(index, event)| match event {
                    egui::Event::PointerButton { pos, button, pressed: true, .. } if wanted(*button) => Some((index, *pos, *button)),
                    _ => None,
                })
            };
            // Note whether a held move's Primary release came before the press in this frame.
            let first_press = press_of(&|button| button == egui::PointerButton::Primary).or_else(|| press_of(&|button| !navigates(button)));
            let release =
                |event: &egui::Event| matches!(event, egui::Event::PointerButton { button: egui::PointerButton::Primary, pressed: false, .. });
            let actionable_press = first_press.map(|(index, pos, button)| (pos, button, held_group && input.events[..index].iter().any(release)));
            let mut press: Option<egui::Pos2> = None;
            let mut moved = false;
            let mut follows_drop = false;
            let mut clicks = Vec::new();
            if right_click {
                for (index, event) in input.events.iter().enumerate() {
                    match *event {
                        egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed: true, .. } => {
                            press = Some(pos);
                            moved = false;
                        }
                        egui::Event::PointerMoved(pos) => moved |= press.is_some_and(|at| at.distance(pos) > max_click_dist),
                        egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed: false, .. } => {
                            if !peer_pan_releases.contains(&index) && !moved && press.is_none_or(|at| at.distance(pos) <= max_click_dist) {
                                clicks.push((pos, follows_drop));
                            }
                            press = None;
                            moved = false;
                        }
                        egui::Event::PointerButton { button: egui::PointerButton::Primary, pressed: false, .. } => follows_drop = held_group,
                        _ => {}
                    }
                }
            }
            // A completed click wins over a navigation-only press, even its own press in
            // the same frame. Only the fallback is navigation-only, not the whole frame.
            let fallback_press = press_of(&|_| true).map(|(index, pos, _)| (pos, held_group && input.events[..index].iter().any(release)));
            (actionable_press, clicks, fallback_press)
        });
        if let Some((pointer, button, after_drop)) = actionable_press {
            // A peer header becomes a compact handle when focused. Let the header own
            // the click through release so its buttons cannot move out from under a press.
            if button == egui::PointerButton::Primary
                && !held_group
                && self
                    .views
                    .hosts
                    .get(&self.views.host)
                    .is_some_and(|host| host.rects.iter().any(|(_, r)| r.contains(pointer) && pointer.y < r.top() + editor::header_height()))
            {
                return None;
            }
            if let Some(target) = self.pointer_focus_target(ctx, pointer, false) {
                if held_group && button != egui::PointerButton::Primary && target != owner {
                    if after_drop {
                        // The peer takes focus only after the owner paints its drop, and then
                        // reads its own press; no canvas click is routed.
                        return Some(RoutedClick { owner, target, at: None, after_drop: true });
                    }
                    if self.split_pan_peer(ctx, owner, pointer) != Some(target) {
                        // Before the release, a press on a peer header or a card over the
                        // peer canvas keeps the held move and its focus.
                        return None;
                    }
                }
                self.activate_editor(ctx, target);
            }
            return None;
        }
        if !clicks.is_empty() {
            // Preserve any qualifying pre-drop focus transition separately from later menu
            // delivery so a post-drop click cannot defer an earlier cancel of the held move.
            let mut pre_drop_focus = None;
            let mut delivery = None;
            for (pointer, after_drop) in clicks {
                let Some(target) = self.pointer_focus_target(ctx, pointer, false) else {
                    continue;
                };
                let peer_canvas = held_group && self.split_pan_peer(ctx, owner, pointer) == Some(target);
                if held_group && !after_drop && target != owner {
                    // Before the release, only a click on an uncovered peer canvas leaves the
                    // held move; a peer header or a card over the canvas keeps it.
                    if !peer_canvas {
                        continue;
                    }
                    pre_drop_focus.get_or_insert(target);
                }
                delivery = Some((pointer, target, after_drop, peer_canvas));
            }
            if let Some(target) = pre_drop_focus {
                self.activate_editor(ctx, target);
            }
            if let Some((pointer, target, after_drop, peer_canvas)) = delivery {
                let defer = after_drop && pre_drop_focus.is_none();
                if peer_canvas {
                    if !defer {
                        self.activate_editor(ctx, target);
                    }
                    return Some(RoutedClick { owner, target, at: Some(pointer), after_drop: defer });
                }
                if defer && target != owner {
                    // A peer header takes focus only after the owner paints its drop, and gets
                    // no canvas click.
                    return Some(RoutedClick { owner, target, at: None, after_drop: true });
                }
                self.activate_editor(ctx, target);
            }
            return None;
        }
        if let Some((pointer, after_drop)) = fallback_press
            && let Some(target) = self.pointer_focus_target(ctx, pointer, true)
        {
            if held_group && target != owner {
                // A navigation-only press can focus only an auxiliary pane, never a held move's
                // peer canvas: before the release it keeps the held move and its focus, and
                // after the release the peer takes focus once the owner paints its drop.
                return after_drop.then_some(RoutedClick { owner, target, at: None, after_drop: true });
            }
            self.activate_editor(ctx, target);
        }
        None
    }

    /// Render split and detached panes with one document header each. A single main canvas
    /// uses an overlaid breadcrumb without tab clearance, except for the boardless introduction
    /// that owns its context and scroll area. Shared project panels address the focused view.
    /// Their anchors follow the panel placement preference. Each definition pane owns its Browser and Properties.
    pub(super) fn editor_workspace(&mut self, ui: &mut Ui, workspace: Rect) {
        self.editor_workspace_with_click(ui, workspace, None);
    }

    /// Paint the source before delivering a same-frame click that followed its drop.
    /// A net picked in the Net Inspector on another sheet opens that sheet in the same pane
    /// before its net is highlighted.
    pub(super) fn editor_workspace_with_click(&mut self, ui: &mut Ui, workspace: Rect, click: Option<RoutedClick>) {
        let has_auxiliary = self
            .views
            .hosts
            .get(&self.views.host)
            .is_some_and(|host| host.layout.visible_views().iter().any(|id| self.views.view(*id).is_some_and(|view| view.auxiliary())));
        if self.session.project().is_none() && !has_auxiliary {
            self.canvas(ui);
            return;
        }
        let project_focus = !self.views.active.auxiliary();
        let board = project_focus && self.views.active.workspace == Workspace::Board;
        let area = ui.available_rect_before_wrap();
        let mut gutters = Vec::new();
        let background = self.views.is_split().then(|| (ui.painter_at(area), ui.painter().add(egui::Shape::Noop), self.views.active.id()));
        let mut panes = if let Some(host) = self.views.hosts.get_mut(&self.views.host) {
            let panes = if host.split() {
                let margin = pcbcraft_chrome::Tokens::get().space_8.min(area.width() / 4.).min(area.height() / 4.);
                let mut child = ui.new_child(egui::UiBuilder::new().id_salt("tiles").max_rect(area.shrink(margin)));
                let inner = area.shrink(margin);
                let (top, rest) = area.split_top_bottom_at_y(inner.top());
                let (middle, bottom) = rest.split_top_bottom_at_y(inner.bottom());
                let (left, rest) = middle.split_left_right_at_x(inner.left());
                let (_, right) = rest.split_left_right_at_x(inner.right());
                gutters.extend([top, bottom, left, right]);
                host.layout.panes(&mut child, &mut gutters)
            } else {
                host.layout.panes(ui, &mut gutters)
            };
            host.rects = panes.clone();
            panes
        } else {
            Vec::new()
        };
        let headers = panes.len() > 1 || (!crate::IN_BROWSER && self.views.host != self.views.main);
        if let Some((painter, _, ground)) = &background {
            gutters.extend(panes.iter().map(|(_, rect)| rect.split_top_bottom_at_y((rect.top() + editor::header_height()).min(rect.bottom())).0));
            for (_, rect) in panes.iter().filter(|(id, _)| id != ground) {
                editor::peer_card(painter, *rect);
            }
        }
        self.editor_drag_targets(ui, &panes);
        let focused_pane = self.preferences.panel_placement == crate::preferences::PanelPlacement::FocusedPane;
        let panel_rects: Vec<_> = panes.iter().filter(|(id, _)| !focused_pane || *id == self.views.active.id()).map(|(_, rect)| *rect).collect();
        let panel_bounds = if focused_pane { panel_rects.first().copied().unwrap_or(area) } else { area };
        let panel_canvas = editor::panel_area(panel_bounds, &panel_rects, headers, ui.spacing().item_spacing.y);
        let mut area = panel_canvas;
        if board && let Some(height) = self.views.active.board.drc.lower_strip(panel_canvas) {
            area.max.y -= height;
        }
        self.refresh_comments();
        use crate::workspace_panels::BROWSER;
        for panel in &mut self.views.active.panels {
            panel.begin_column(project_focus);
        }
        let defer_browser = project_focus && self.browser.open && crate::workspace_panels::deferred_browser(&self.views.active.panels);
        let board_panel = board.then(|| self.board_panels(ui, area, defer_browser));
        let mut pick = if board || !project_focus { None } else { self.editor_panels(ui, area, defer_browser) };
        // Every side card has its own dock slot. The board's were laid out by `board_panels`.
        let slot_panels = self.views.active.panels.clone();
        let catalog = if project_focus && !board { self.parts.dock_side().map(|side| (side, self.parts.rect())) } else { None };
        let slots = board_panel.as_ref().map_or_else(
            || {
                crate::workspace_panels::areas(
                    area,
                    if defer_browser { area } else { self.browser.rect() },
                    &slot_panels,
                    [false, self.properties_open, self.views.active.filters_open, false, self.net_inspector.open, self.comments.open, false],
                    true,
                    [0.; 2],
                    catalog,
                )
            },
            |drawn| drawn.slots,
        );
        let mut cards = board_panel.as_ref().map_or([Rect::NOTHING; crate::workspace_panels::PANEL_COUNT], |drawn| drawn.cards);
        let compact = self.preferences.panel_style == pcbcraft_chrome::workspace::PanelStyle::Compact;
        // In a shared stack, following a same-side neighbour could skip an opposite-side slot.
        let shared = crate::workspace_panels::shared_stack(area, !board, defer_browser);
        // A card's slot, closed up beneath the cards drawn above it in Compact style.
        let dock = |index: usize, cards: &[Rect; crate::workspace_panels::PANEL_COUNT]| {
            crate::workspace_panels::follow(slots[index], crate::workspace_panels::above(&slot_panels, index, cards), compact && !shared)
        };
        #[cfg(not(target_arch = "wasm32"))]
        let assistant = if self.views.host != self.views.main { Rect::NOTHING } else { self.assistant.covered_rect(workspace) };
        #[cfg(target_arch = "wasm32")]
        let assistant = {
            let _ = workspace;
            Rect::NOTHING
        };
        let mut covered = board_panel.as_ref().map_or_else(
            || if project_focus { vec![self.browser.rect(), self.parts.rect()] } else { vec![Rect::NOTHING; 2] },
            |drawn| drawn.covered.to_vec(),
        );
        covered.push(assistant);
        if project_focus && !board {
            use crate::workspace_panels::{COMMENTS, NETS, PROPERTIES};
            self.drop_stale_graphic_draft();
            cards[PROPERTIES] = if self.views.active.is_simulation() && !self.views.active.any_selected() {
                Rect::NOTHING
            } else {
                self.selection_properties(ui, area, dock(PROPERTIES, &cards))
            };
            let snapshot = self.views.active.snapshot(&self.session);
            let nets_dock = dock(NETS, &cards);
            let picked = self.net_inspector.show(ui, snapshot, &mut self.views.active.panels[NETS], area, nets_dock);
            cards[NETS] = self.net_inspector.rect;
            if let Some((sheet, endpoint)) = picked
                && !self.home
                && !self.project_action_pending()
                && matches!(self.dialog, Dialog::None)
            {
                // A net picked on another sheet shows that sheet in the same pane first.
                let target = crate::editor_view::DocumentTarget::Sheet(sheet);
                let active = self.views.active.id();
                let view = if self.views.active.target() == Some(target) {
                    active
                } else {
                    self.views.open_document(active, target, &self.session).unwrap_or(active)
                };
                self.message = self
                    .views
                    .set_net_probe(view, &self.session, Some(crate::net_highlight::Source::Schematic(endpoint)), self.preferences.selection_follow)
                    .err();
                self.repaint_editors(ui.ctx());
            }
            let enabled = self.comments_enabled();
            let view = self.views.active.id();
            let comments_dock = dock(COMMENTS, &cards);
            let (author, unit) = (&mut self.preferences.comment_author, self.preferences.units);
            self.comments.show(ui, view, &mut self.views.active.panels[COMMENTS], area, comments_dock, author, unit, enabled);
            cards[COMMENTS] = self.comments.rect;
            covered.extend([cards[PROPERTIES], cards[NETS], cards[COMMENTS]]);
        }
        // Pour Inspector stacks below the board's other cards and above Selection filters.
        if board && project_focus && self.views.active.board.pour_inspector.open {
            use crate::workspace_panels::POURS;
            // Consumes Up/Down stepping before the board pane's nudge handler runs in the same frame.
            cards[POURS] = self.pour_inspector_panel(ui, area, dock(POURS, &cards));
            covered.push(cards[POURS]);
        }
        // Filters always follow the last visible card. The panel frame adds the style's gap.
        let filters = crate::workspace_panels::FILTERS;
        let filters_area = crate::workspace_panels::follow(slots[filters], crate::workspace_panels::above(&slot_panels, filters, &cards), !shared);
        // Filters are drawn before DRC so a Compact DRC card can start below a right-docked
        // Selection filters card, which stacks directly under Properties.
        let filters_rect = if project_focus && self.views.active.filters_open {
            let rect = self.selection_filters(ui, area, filters_area);
            covered.push(rect);
            rect
        } else {
            Rect::NOTHING
        };
        cards[crate::workspace_panels::FILTERS] = filters_rect;
        if defer_browser {
            let side = slot_panels[BROWSER].position();
            let mut slot = slots[BROWSER];
            if !shared {
                slot.min.y = area.top();
            }
            for i in crate::workspace_panels::order(&slot_panels).into_iter().take_while(|&i| i != BROWSER) {
                if slot_panels[i].position() == side && cards[i].is_positive() {
                    slot.min.y = slot.top().max(cards[i].bottom());
                }
            }
            if let Some((edge, rect)) = catalog
                && side == edge
            {
                slot.min.y = slot.top().max(rect.bottom());
            }
            covered[0] = if board {
                self.board_browser(ui, area, slot)
            } else {
                if let Some(action) = self.schematic_browser(ui, area, slot) {
                    pick = Some(action);
                }
                self.browser.rect()
            };
        }
        cards[BROWSER] = covered[0];
        let mut docked_tree = None;
        if project_focus && !board {
            let rect = self.power_tree_card(ui, area, &covered);
            covered.push(rect);
            if self.power_tree.is_docked() && rect.is_positive() {
                docked_tree = Some(rect);
            }
        }
        // Everything appended after the movable cards is reserved workspace UI.
        let reserved_start = covered.len();

        #[cfg(not(target_arch = "wasm32"))]
        let mut reference_focus = None;
        #[cfg(not(target_arch = "wasm32"))]
        let mut compare_focus = None;
        let mut fold_relayout = false;
        if board && board_panel.is_some() {
            use crate::workspace_panels::POURS;
            use pcbcraft_chrome::workspace::panels::Position;
            // Respect the same window-edge vs focused-pane preference as the other cards.
            let drc = &mut self.views.active.board.drc;
            let previous_card = drc.rect;
            let same_canvas = drc.canvas == panel_canvas;
            let folded_last_pass = drc.manual_fold;
            drc.canvas = panel_canvas;
            let below_cards = |mut canvas: Rect, side: Position| {
                let bottom = slot_panels
                    .iter()
                    .zip(cards)
                    .filter(|(panel, rect)| panel.position() == side && side != Position::Floating && rect.is_positive())
                    .map(|(_, rect)| rect.bottom())
                    .reduce(f32::max);
                if let Some(bottom) = bottom {
                    canvas.min.y = bottom + if compact { 0. } else { 8. };
                }
                canvas
            };
            let position = drc.panel.position();
            let mut drc_area = below_cards(panel_canvas, position);
            // A right-docked Pour Inspector takes its column's spare height. When that leaves too
            // little room for DRC below it, dock DRC beside the column instead—excluding any
            // left-docked cards so the relocated DRC card never covers Browser or Layers controls.
            if position == Position::Right
                && drc.lower_strip(panel_canvas).is_none()
                && slot_panels[POURS].position() == Position::Right
                && cards[POURS].is_positive()
                && drc_area.height() < 220.
            {
                let gap = if compact { 0. } else { 8. };
                let left_bound = slot_panels
                    .iter()
                    .zip(cards)
                    .filter(|(panel, rect)| panel.position() == Position::Left && rect.is_positive())
                    .map(|(_, rect)| rect.right() + gap)
                    .fold(panel_canvas.left(), f32::max);
                let right_bound = slot_panels
                    .iter()
                    .zip(cards)
                    .filter(|(panel, rect)| panel.position() == Position::Right && rect.is_positive())
                    .map(|(_, rect)| rect.left() - gap)
                    .reduce(f32::min);
                if let Some(beside) = right_bound.filter(|right| right - left_bound >= 300.) {
                    drc_area = panel_canvas;
                    drc_area.min.x = left_bound;
                    drc_area.max.x = beside;
                }
            }
            let target = self.views.active.board.target;
            let view = self.views.active.id();
            if self.views.active.board.drc.refresh_hidden_layers_hint(
                &self.session,
                self.views.active.board.target,
                &self.views.active.board.hidden_layers,
            ) {
                ui.ctx().request_repaint();
            }
            if self.views.active.board.drc.open {
                self.refresh_pour_island_review();
            }
            let has_zones =
                self.session.project().and_then(|project| target.and_then(|t| project.board_view(t))).is_some_and(|board| !board.zones().is_empty());
            let action = {
                let board_state = &mut self.views.active.board;
                let pour_islands = crate::board_drc::PourIslandWarnings {
                    has_zones,
                    fill_state: board_state.pour_inspector.fill_state(),
                    authority: board_state.pour_inspector.current_authority(),
                    counts: board_state.pour_inspector.island_counts(),
                    entries: board_state.pour_inspector.island_entries(),
                    incomplete_zones: board_state.pour_inspector.incomplete_zones(),
                    review_epoch: board_state.pour_inspector.review_epoch(),
                    focused: board_state.pour_inspector.focused_island.as_ref(),
                };
                board_state.drc.show(ui, drc_area, &self.session, target, self.preferences.units, view, pour_islands)
            };
            let drc = &self.views.active.board.drc;
            // A manual fold can change a side card's natural height (on the next pass for
            // bulk buttons below the list). Keep the new Fit area, not a new camera position.
            fold_relayout = (drc.manual_fold || folded_last_pass)
                && matches!(action, crate::board_drc::Action::None)
                && same_canvas
                && previous_card.min == drc.rect.min
                && previous_card.right() == drc.rect.right()
                && previous_card.bottom() != drc.rect.bottom();
            match action {
                crate::board_drc::Action::Focus { at, board, index } => {
                    self.focus_drc_finding(at, board, index);
                    self.repaint_editors(ui.ctx());
                }
                crate::board_drc::Action::FocusItems { at, board, items } => {
                    self.focus_reported_items(at, board, &items);
                    // The card that listed the waived finding owns a frame that still waits, so
                    // closing, rerunning or invalidating it cancels the frame.
                    let deferred = self.views.active.board.target == Some(board) && self.views.active.camera.has_pending_frame();
                    self.views.active.board.drc.set_deferred_frame_hint(deferred);
                    self.repaint_editors(ui.ctx());
                }
                crate::board_drc::Action::FocusPourIsland(island_target) => {
                    if self.focus_pour_island(island_target, true) {
                        self.repaint_editors(ui.ctx());
                    }
                }
                crate::board_drc::Action::Waive { index } => self.open_waive(index),
                crate::board_drc::Action::RemoveWaiver { board, waiver } => self.remove_waiver(board, waiver),
                crate::board_drc::Action::Rerun => self.run_drc(),
                crate::board_drc::Action::Page { trail } => self.page_drc(trail),
                crate::board_drc::Action::Cancel { cancel_deferred_frame: true }
                | crate::board_drc::Action::Close { cancel_deferred_frame: true } => self.views.active.cancel_board_pending_frame(),
                crate::board_drc::Action::Cancel { cancel_deferred_frame: false }
                | crate::board_drc::Action::Close { cancel_deferred_frame: false }
                | crate::board_drc::Action::None => {}
            }
            covered.push(self.views.active.board.drc.rect);
            #[cfg(not(target_arch = "wasm32"))]
            let verification_area = if self.views.active.board.reference_check.open || self.views.active.board.compare.open {
                // Reference Copper and Compare dock on the right regardless of DRC's saved position.
                crate::workspace_panels::verification_area(area, below_cards(area, Position::Right), &covered)
            } else {
                area
            };
            #[cfg(not(target_arch = "wasm32"))]
            if self.views.active.board.reference_check.open
                && let Some(board) = self.views.active.board.target.and_then(|target| self.session.project()?.board_view(target))
            {
                let selection = Self::reference_check_selection(&self.views.active, board);
                if let Some(location) =
                    self.views.active.board.reference_check.show(ui, verification_area, &self.session, board, selection, self.preferences.units)
                {
                    self.views.active.board.set_layer(&location.layer.to_string(), true, Some(true));
                    reference_focus = Some((self.views.active.id(), location.frame_bounds_nm(board)));
                    self.repaint_editors(ui.ctx());
                }
                covered.push(self.views.active.board.reference_check.rect);
            }
            #[cfg(not(target_arch = "wasm32"))]
            if self.views.active.board.compare.open {
                compare_focus = self.compare_card(ui, verification_area).map(|bounds| (self.views.active.id(), bounds));
                covered.extend(self.views.active.board.compare.rect);
            }

            if self.views.active.board.voltage_drop.open {
                // Keep the trial next to the board without covering Width, Layers or DRC.
                let trial_area = crate::workspace_panels::verification_space(area, &covered).unwrap_or(area);
                covered.push(self.voltage_drop_card(ui, trial_area, self.views.active.id()));
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.views.active.is_simulation() {
            let mut simulation_area = area;
            let properties_rect = cards[crate::workspace_panels::PROPERTIES];
            let (nets, comments) = (cards[crate::workspace_panels::NETS], cards[crate::workspace_panels::COMMENTS]);
            for obstacle in [self.browser.rect(), self.parts.rect(), properties_rect, nets, comments, filters_rect] {
                if obstacle.is_positive() && obstacle.left() < area.left() + (area.width() * 0.4).min(270.0) {
                    simulation_area.min.y = simulation_area.top().max(obstacle.bottom());
                }
            }
            if simulation_area.height() < area.height().min(164.0) {
                let beside = [self.browser.rect(), self.parts.rect()]
                    .into_iter()
                    .filter(|card| card.is_positive() && card.intersects(area) && card.left() < area.center().x)
                    .map(|card| card.right())
                    .fold(area.left(), f32::max);
                simulation_area = Rect::from_min_max(egui::pos2(beside.min(area.right()), area.top()), area.max);
            }
            covered.push(self.simulation_controls(ui, simulation_area));
        }
        if project_focus {
            crate::workspace_panels::insert_card(ui, area, &mut self.views.active.panels, &cards, catalog);
            let parts = if board { Rect::NOTHING } else { self.parts.rect() };
            let reserved = std::iter::once(assistant).chain(covered[reserved_start..].iter().copied());
            for (i, panel) in self.views.active.panels.iter_mut().enumerate() {
                let others = cards.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, r)| *r).chain([parts]).chain(reserved.clone());
                panel.settle_drop(area, cards[i], others);
            }
            if !board {
                self.parts.settle_drop(area, cards.iter().copied().chain(reserved));
            }
        }
        // Floating cards still block canvas input and Fit, but never anchor canvas controls.
        let mut docked = crate::workspace_panels::docked_cards(&slot_panels, &cards).to_vec();
        docked.extend(docked_tree);
        if let Some((_, rect)) = catalog {
            docked.push(rect);
        }
        if board
            && self.views.active.board.drc.panel.position() != pcbcraft_chrome::workspace::panels::Position::Floating
            && self.views.active.board.drc.rect.is_positive()
        {
            docked.push(self.views.active.board.drc.rect);
        }
        let mut previous_render_cards = None;
        if let Some(host) = self.views.hosts.get_mut(&self.views.host) {
            previous_render_cards = host.render_window_cards.take();
            host.workspace_cards.clear();
            host.navigation_bars.clear();
            if project_focus {
                host.workspace_cards.extend(covered.iter().copied().filter(Rect::is_positive));
            }
        }
        // Use the same coverage regardless of which pane paints first.
        if !focused_pane
            && let Some((owner, cards)) = previous_render_cards
            && owner == self.views.active.id()
            && panes.iter().any(|(id, _)| *id == owner)
        {
            covered.extend(cards.into_iter().filter(Rect::is_positive));
        }
        if let Some(click) = click.filter(|click| click.after_drop) {
            // Keep the authority and actual canvas rectangle for the ordinary release path.
            // Paint the peer once afterwards with normal edit authority and its own click.
            panes.sort_by_key(|(id, _)| *id != click.owner);
        }
        for (id, rect) in panes {
            let pane_click = click.filter(|click| click.target == id);
            if let Some(click) = pane_click.filter(|click| click.after_drop && self.views.active.id() == click.owner && !self.parts.is_modal()) {
                self.activate_editor(ui.ctx(), click.target);
            }
            let click_key = routed_click_key(ui.ctx());
            if let Some(at) = pane_click.filter(|click| self.views.active.id() == click.target).and_then(|click| click.at) {
                ui.data_mut(|data| data.insert_temp(click_key, at));
            }
            let tab_ids = self.views.hosts.get(&self.views.host).and_then(|host| host.layout.group(id)).map(Layout::views).unwrap_or_default();
            let pane_id = tab_ids.first().copied().unwrap_or(id);
            let path = self.view_title(id);
            let header = (headers && background.is_none()).then(|| {
                let area = Rect::from_min_max(rect.min, egui::pos2(rect.right(), (rect.top() + editor::header_height()).min(rect.bottom())));
                let painter = ui.painter_at(area);
                let slot = painter.add(egui::Shape::Noop);
                (area, painter, slot)
            });
            ui.scope_builder(egui::UiBuilder::new().id_salt(("editor_pane", pane_id)).max_rect(rect), |ui| {
                ui.set_clip_rect(rect);
                let active = self.views.active.id() == id;
                if headers {
                    let scope = format!("pane:{}", id.0);
                    // A peer tab's menu would end a held group move before its Primary release.
                    let held_elsewhere = !active
                        && self.views.active.board.movement.held_source().is_some_and(|source| self.views.active.accepts(source, &self.session));
                    let detached = self.views.host != self.views.main;
                    let name = path.rsplit(" › ").next().unwrap_or(&path);
                    let sheet_label = self
                        .views
                        .view(id)
                        .filter(|view| !view.auxiliary() && !view.is_simulation() && view.workspace == Workspace::Schematic)
                        .map(|_| format!("Schematic · {name}"));
                    let (clicked, action) = editor::pane_header(
                        ui,
                        &path,
                        sheet_label.as_deref().unwrap_or(name),
                        &scope,
                        active,
                        !crate::IN_BROWSER,
                        detached,
                        !held_elsewhere && !pane_click.is_some_and(|c| c.after_drop),
                        self.views.is_split(),
                    );
                    if clicked {
                        self.activate_editor(ui.ctx(), id);
                    }
                    if let Some(action) = action {
                        use crate::editor_windows::ViewAction;
                        use editor::PaneAction;
                        let action = match action {
                            PaneAction::OpenBeside => Some(ViewAction::OpenBeside),
                            PaneAction::Split(side) => Some(ViewAction::OpenAt(side)),
                            PaneAction::OpenWindow => Some(ViewAction::OpenWindow),
                            PaneAction::Detach => Some(ViewAction::Detach),
                            PaneAction::Dock => Some(ViewAction::Dock),
                            PaneAction::Close => Some(ViewAction::Close),
                            PaneAction::Zoom => {
                                self.toggle_view_size(ui.ctx(), id);
                                None
                            }
                            PaneAction::Drag => {
                                self.begin_editor_drag(ui.ctx(), id);
                                None
                            }
                        };
                        if let Some(action) = action {
                            self.queue_view_action(ui.ctx(), id, action);
                        }
                    }
                }
                // Workspace painters may fill their maximum rectangle. Keep the shared
                // pane header outside their clip, including Library and definition panes.
                ui.set_clip_rect(ui.clip_rect().intersect(ui.available_rect_before_wrap()));
                if self.views.view(id).is_some_and(|view| view.render.is_some()) {
                    self.render_pane(ui, id, (!focused_pane).then_some(area), &covered);
                    return;
                }
                if self.views.view(id).is_some_and(|view| view.manufacturing.is_some()) {
                    self.manufacturing_pane(ui, id, &covered);
                    return;
                }
                if self.views.view(id).is_some_and(|view| view.library.is_some()) {
                    self.library_workspace_pane(ui, id);
                    return;
                }
                if self.views.view(id).is_some_and(|view| view.definition.is_some()) {
                    self.library_pane(ui, id, &covered);
                    return;
                }
                if self.views.view(id).is_some_and(EditorView::unavailable) {
                    shell::canvas(ui, |ui| {
                        ui.centered_and_justified(|ui| {
                            ui.label("This document is unavailable. Choose a workspace to replace this view.");
                        });
                    });
                    return;
                }
                let canvas = ui.available_rect_before_wrap();
                // A sheet or board gets the navigation bar, centred between docked cards. It
                // counts as a card itself, so Fit and Zoom to selection frame above it.
                let navigation = self
                    .views
                    .view(id)
                    .is_some_and(|view| view.workspace == Workspace::Schematic || view.board.target.is_some())
                    .then(|| pcbcraft_chrome::canvas_navigation::layout(workspace::catalog::uncovered(canvas, &docked), true));
                let covered = [covered.as_slice(), &[navigation.as_ref().map_or(Rect::NOTHING, |bar| bar.rect)]].concat();
                let uncovered = workspace::catalog::uncovered(canvas, &covered);
                if let Some(view) = self.views.view_mut(id) {
                    view.canvas_cards = covered.iter().map(|card| card.intersect(canvas)).filter(|card| card.is_positive()).collect();
                }
                pcbcraft_chrome::automation::region(ui, format!("canvas:{}", id.0), uncovered, matches!(self.dialog, Dialog::None));
                if self.views.view(id).is_some_and(|view| view.workspace == Workspace::Board) {
                    let snapshot = self.session.snapshot();
                    let opening = self.session.history_root_revision();
                    let revision = self.session.revision();
                    if let Some(view) = self.views.view_mut(id) {
                        let invalidated = view.board.drc.invalidate_stale_deferred_frame(&self.session, view.board.target);
                        if invalidated {
                            view.cancel_board_pending_frame();
                        }
                        let board_view = snapshot.as_deref().and_then(|p| view.board.target.and_then(|t| p.board_view(t)));
                        let pi_invalidated = view.discard_stale_pour_inspector_deferred_frame(opening, revision, board_view);
                        let drc = &mut view.board.drc;
                        // Match Camera::set_uncovered: a stationary floating card can leave the same
                        // clear strip on screen while a resize moves the canvas projection origin.
                        let relative = uncovered.translate(-canvas.center().to_vec2());
                        let changed = drc.uncovered.replace(relative).is_some_and(|old| old != relative);
                        // A queued Fit or center takes precedence over automatic DRC framing.
                        let pending = view.camera.navigation_pending();
                        let settled = view.camera.set_uncovered(canvas, uncovered);
                        // Reframe only when layout changes; ordinary pan and zoom stay under user control.
                        if changed
                            && !fold_relayout
                            && !pending
                            && drc.follows_layout()
                            && uncovered.is_positive()
                            && let Some(index) = drc.focused()
                            && let Some(target) = view.board.target
                            && let Some(items) = drc.finding_items(&self.session, target, index)
                            && let Some(board) = board_view
                        {
                            let bounds = view.camera.board_finding_bounds(board, items);
                            if bounds.is_finite() {
                                view.camera.frame_bounds(bounds);
                            } else if let Some((at, _)) = drc.markers(Some(target), &self.session).into_iter().find(|(_, focus)| *focus) {
                                view.camera.center_on(at);
                            }
                        }
                        let drc_cleared = !view.camera.has_pending_frame() && view.board.drc.clear_deferred_frame_hint();
                        let pi_hint_changed = view
                            .board
                            .pour_inspector
                            .sync_deferred_frame_hint(view.camera.pending_frame_token(), view.camera.pending_frame_cannot_fit());
                        if invalidated || pi_invalidated || settled || drc_cleared || pi_hint_changed {
                            ui.ctx().request_repaint();
                        }
                    }
                    if matches!(self.dialog, Dialog::None) {
                        self.views.reveal_for(id, &self.session, self.preferences.selection_follow, &self.board_appearance);
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some((owner, bounds_nm)) = reference_focus
                        && owner == id
                        && let Some(view) = self.views.view_mut(id)
                    {
                        let bounds = crate::board_canvas::reference_range_rect(&view.camera, Rect::ZERO, bounds_nm);
                        view.camera.frame_bounds(bounds);
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    // Selecting a change expands its details on the next frame. Keep the
                    // object centered as the card and uncovered canvas settle.
                    if let Some((owner, bounds)) = compare_focus
                        && owner == id
                        && let Some(view) = self.views.view_mut(id)
                        && view.camera.request_frame(bounds)
                    {
                        ui.ctx().request_repaint();
                    }
                    self.board_pane(ui, id);
                } else if self.views.active.id() == id {
                    if self.views.active.camera.set_uncovered(canvas, uncovered) {
                        ui.ctx().request_repaint();
                    }
                    if matches!(self.dialog, Dialog::None)
                        && self.views.reveal_for(id, &self.session, self.preferences.selection_follow, &self.board_appearance)
                    {
                        ui.ctx().request_repaint();
                    }
                    if let Some((source, pick)) = pick.take()
                        && self.views.active.accepts(source, &self.session)
                    {
                        self.queue_view_action(ui.ctx(), source.view(), crate::editor_windows::ViewAction::Browse(pick));
                    }
                    self.canvas(ui);
                } else {
                    if let Some(view) = self.views.view_mut(id)
                        && view.camera.set_uncovered(canvas, uncovered)
                    {
                        ui.ctx().request_repaint();
                    }
                    // A context-menu action in the earlier pane can open a modal this frame.
                    if matches!(self.dialog, Dialog::None)
                        && self.views.reveal_for(id, &self.session, self.preferences.selection_follow, &self.board_appearance)
                    {
                        ui.ctx().request_repaint();
                    }
                    // Pan and zoom follow the pointer here, without granting selection, tools or keys.
                    let navigation_enabled = ui.is_enabled()
                        && (crate::IN_BROWSER || ui.input(|input| input.focused))
                        && !self.home
                        && !self.project_action_pending()
                        && matches!(self.dialog, Dialog::None)
                        && !self.parts.is_modal()
                        && !egui::Popup::is_any_open(ui.ctx());
                    let highlight = self.views.schematic_paint_highlight(id, &self.session);
                    let counterparts = self.views.inspection_counterparts(id, &self.session);
                    let net = self.views.net_probe_for(id, &self.session).and_then(|probe| probe.schematic.clone());
                    let label = format!("Schematic canvas {}", id.0 + 1);
                    let navigation = self.group_pan_navigation();
                    let Some(view) = self.views.view_mut(id) else {
                        return;
                    };
                    ui.push_id(view.widget_id(), |ui| {
                        shell::canvas(ui, |ui| {
                            if let Some(project) = view.snapshot(&self.session) {
                                // The readout follows the pointer in either pane, focused or not.
                                if let Some(point) = super::pointer_on_canvas(ui, &view.camera) {
                                    self.pointer_next = Some(point);
                                }
                                let sources = view.source_labels(&project);
                                #[cfg(not(target_arch = "wasm32"))]
                                let flow_rect = ui.available_rect_before_wrap();
                                schematic_canvas::show(
                                    ui,
                                    &project,
                                    &sources,
                                    &view.schematic.variant_preview,
                                    self.session.revision(),
                                    view.id(),
                                    &mut view.camera,
                                    &mut view.schematic.overlap_cache,
                                    &mut view.schematic.preview_cache,
                                    None,
                                    &view.schematic.selection,
                                    view.schematic.selected_leg.as_ref(),
                                    view.schematic.whole_wire_drag,
                                    view.schematic.selected_hierarchy,
                                    &highlight,
                                    net.as_deref(),
                                    &view.inspection,
                                    &counterparts,
                                    view.filters,
                                    false,
                                    navigation_enabled,
                                    &mut view.nav_toggle,
                                    false,
                                    navigation,
                                    self.preferences.schematic_display(),
                                    self.preferences.auto_heal_wires,
                                    self.parts.repeats(),
                                    self.preferences.units,
                                    &view.schematic.wire_draft,
                                    &label,
                                    None,
                                    &self.keymap,
                                    None,
                                    false,
                                    &Default::default(),
                                );
                                #[cfg(not(target_arch = "wasm32"))]
                                if let Some(flow) = &view.simulation {
                                    flow.paint(ui, &project, &view.camera, flow_rect, self.session.revision());
                                }
                            }
                        });
                    });
                }
                self.comment_markers(ui, id);
                if let Some(view) = self.views.view(id)
                    && view.workspace == Workspace::Schematic
                    && !view.schematic.variant_preview.is_empty()
                    && let Some(project) = view.snapshot(&self.session)
                {
                    schematic_canvas::variant_preview::paint(ui, canvas, uncovered, &project, &view.camera, &view.schematic.variant_preview);
                }
                if let Some(bar) = &navigation
                    && let Some(view) = self.views.view(id)
                {
                    let sheet = view.workspace == Workspace::Schematic;
                    let name = self.canvas_name(id, if sheet { "Schematic canvas" } else { "PCB canvas" });
                    if let Some(command) = pane_navigation(ui, self.navigation_blocked(), id, bar, &name, view.any_selected(), sheet) {
                        self.navigate_view(ui.ctx(), id, command);
                    }
                    self.note_navigation_bar(bar.rect);
                }
                // The boardless introduction supplies its own context and occupies the canvas;
                // an overlaid breadcrumb would collide with its scrollable content in short panes.
                let empty_board = self.views.active.workspace == Workspace::Board && self.views.active.board.target.is_none();
                if !headers
                    && !empty_board
                    && let Some(path) = self.views.active.sheet_path(&self.session)
                {
                    let [left, right] = crate::workspace_panels::heading_edges(&slot_panels, &cards, catalog);
                    if self.views.active.workspace == Workspace::Board {
                        // Properties shows the footprint count; the heading names the board only.
                        let scheme = pcbcraft_chrome::canvas_scheme::active();
                        workspace::canvas_heading(ui.painter(), canvas, left, right, &path, "", [scheme.text; 2], Some(scheme.background));
                    } else {
                        let count = self.session.project().map_or_else(String::new, |project| {
                            let index = project
                                .sheets()
                                .position(|sheet| Some(DocumentTarget::Sheet(sheet.target)) == self.views.active.target())
                                .unwrap_or(0);
                            format!("{} / {}", index + 1, project.sheets().len())
                        });
                        let backing = self.preferences.schematic_display().appearance.canvas;
                        workspace::sheet_heading(ui.painter(), canvas, left, right, &path, &count, backing);
                    }
                }
            });
            if pane_click.is_some() {
                ui.data_mut(|data| data.remove::<egui::Pos2>(click_key));
            }
            if let Some((area, painter, slot)) = header {
                let text_area = Rect::from_x_y_ranges(area.x_range(), f32::NEG_INFINITY..=f32::INFINITY);
                painter.set(slot, egui::Shape::Vec(self.view_background_shapes(&painter, id, area, text_area)));
            }
        }
        self.apply_comment_action(ui.ctx());
        if let Some((painter, slot, ground)) = background {
            // Generate the focused grid only in the margins, gutters and header bands.
            let mut shapes = Vec::new();
            for band in gutters.into_iter().filter(Rect::is_positive) {
                shapes.extend(self.view_background_shapes(&painter, ground, band, band));
            }
            painter.set(slot, egui::Shape::Vec(shapes));
        }
        if self.views.hosts.get(&self.views.host).and_then(|host| host.render_window_cards) != previous_render_cards {
            // Coverage consumers see changed 3D card bounds on the next frame.
            ui.ctx().request_repaint();
        }
        self.sync_library_focus();
        if self.views.reveal_needs_repaint() {
            // A selection in the later-painted pane must wake the earlier target host.
            self.repaint_editors(ui.ctx());
        }
    }

    /// Keep Browser navigation attached to the originating sheet at either end of its dock.
    fn schematic_browser(&mut self, ui: &mut Ui, area: Rect, browser_area: Rect) -> Option<(crate::ViewInput, crate::project_browser::Action)> {
        let source = self.views.active.input(&self.session)?;
        let can_close_project = self.can_close_document();
        let target = self.views.active.target()?;
        let browser = &mut self.views.active.panels[crate::workspace_panels::BROWSER];
        let pick = self.browser.show(
            ui,
            browser,
            area,
            browser_area,
            &self.session,
            source.view(),
            target,
            &self.views.active.schematic.selection,
            &self.views.active.board.selection,
            self.views.active.filters,
            &self.views.active.inspection,
            &self.views.active.board.hidden_layers,
            can_close_project,
        );
        pick.map(|action| (source, action))
    }

    /// Draw shared floating panels inside the host's header-free area. Return a Browser pick
    /// with its originating view address so centering can use that pane's actual uncovered canvas.
    fn editor_panels(&mut self, ui: &mut Ui, area: Rect, defer_browser: bool) -> Option<(crate::ViewInput, crate::project_browser::Action)> {
        let source = self.views.active.input(&self.session)?;
        use pcbcraft_chrome::workspace::panels::Position;
        let side = self.views.active.panels[crate::workspace_panels::BROWSER].position();
        let browser_area = if self.parts.dock_side() == Some(side) { self.parts.browser_area(area).intersect(area) } else { area };
        let mut browser_area =
            if self.properties_open && !self.parts.open { pcbcraft_chrome::properties::browser_area(browser_area) } else { browser_area };
        use crate::workspace_panels::{COMMENTS, FILTERS, NETS, PROPERTIES};

        let adjacent = [
            (PROPERTIES, self.properties_open),
            (COMMENTS, self.comments.open),
            (NETS, self.net_inspector.open),
            (FILTERS, self.views.active.filters_open),
        ];
        let shared = adjacent.iter().any(|&(i, open)| open && self.views.active.panels[i].position() == side);
        if shared && side != pcbcraft_chrome::workspace::panels::Position::Floating {
            browser_area.max.y = pcbcraft_chrome::board::browser_bottom(browser_area);
        }
        let pick = if defer_browser { None } else { self.schematic_browser(ui, area, browser_area).map(|(_, action)| action) };
        // Panels belong to individual hosts; apply personal criteria to each bound chooser.
        self.parts.set_filter(self.library_preferences.filter.clone());
        // Leave half the space below Browser for the inspectors sharing each dock.
        let docks = [Position::Left, Position::Right].map(|edge| {
            let mut slot = area;
            if !defer_browser && side == edge && self.browser.rect().is_positive() {
                slot.min.y = self.browser.rect().bottom();
            }
            if (defer_browser && side == edge) || adjacent.iter().any(|&(i, open)| open && self.views.active.panels[i].position() == edge) {
                slot.max.y = slot.center().y;
            }
            slot
        });
        let catalog_pick = self.parts.show(ui, area, docks, source, self.session.libraries(), self.session.project());
        if let Some(filter) = self.parts.take_filter_edit() {
            self.library_preferences.filter = filter;
        }
        if let Some(pick) = catalog_pick {
            match pick {
                crate::parts_browser::Pick::Filters => {
                    self.open_preferences_with(crate::preferences::PreferencesWindow::at_libraries);
                }
                crate::parts_browser::Pick::Place(placement) => self.begin_template(placement),
                crate::parts_browser::Pick::Unit { definition, component, unit, value } => {
                    self.views.active.schematic.tool = Some(crate::schematic_canvas::Tool::PlaceSymbol {
                        definition,
                        component: Some(component),
                        part: None,
                        unit,
                        value,
                        revision: self.session.revision(),
                        turns: 0,
                    });
                }
                crate::parts_browser::Pick::Libraries => self.open_library_workspace(ui.ctx()),
                crate::parts_browser::Pick::Stale => self.message = Some("View or project changed; reopen the Parts Catalog to continue.".into()),
            }
        }
        pick.map(|pick| (source, pick))
    }
}

/// The footprints on the board `target` that a selection in `source`, made in its `workspace`,
/// corresponds to: a schematic selection's placed footprints on that board, or a board
/// selection's footprints when it was made on that same board.
fn footprints_on(source: &EditorView, workspace: Workspace, target: Option<BoardTarget>, session: &Session) -> BTreeSet<String> {
    match workspace {
        Workspace::Schematic => session
            .project()
            .and_then(|p| p.board_view(target?))
            .map_or_else(Default::default, |board| board.footprints_for_selection(&source.schematic.selection)),
        Workspace::Board if target == source.board.target => source.board.probe_footprints(),
        Workspace::Board => Default::default(),
    }
}

/// Draw pane `id`'s navigation bar named after `canvas`, inert while `blocked`, and return the
/// command clicked. Its controls are published as `canvas_navigation:{id}:{slot}`.
pub(crate) fn pane_navigation(
    ui: &mut Ui,
    blocked: bool,
    id: ViewId,
    bar: &pcbcraft_chrome::canvas_navigation::BarLayout,
    canvas: &str,
    selection: bool,
    sheet: bool,
) -> Option<pcbcraft_chrome::canvas_navigation::Command> {
    let mut host = ui.new_child(egui::UiBuilder::new());
    if blocked {
        host.disable();
    }
    let salt = ui.scope_id().with(("canvas_navigation", id));
    pcbcraft_chrome::canvas_navigation::show(&host, salt, &format!("canvas_navigation:{}", id.0), bar, canvas, selection, sheet)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// DRC item addresses identify placements and pad owners; unrelated physical items must
    /// not leave a prior report's symbol or footprint highlights on screen.
    #[test]
    fn drc_report_addresses_project_only_existing_footprint_owners() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        let mut symbols = Vec::new();
        for x in [0, 5_080_000, 10_160_000] {
            let revision = session.revision();
            session.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":x,"y_nm":0,"expected_revision":revision})).unwrap();
            let symbol = session.project().unwrap().symbols().last().unwrap().id();
            let revision = session.revision();
            session
                .apply(
                    pcbcraft_engine::PLACE_FOOTPRINT,
                    &json!({"symbol":symbol,"definition":"generic-through-hole-2","pin_1_pad":1,"x_nm":x,"y_nm":0,"expected_revision":revision}),
                )
                .unwrap();
            symbols.push(symbol);
        }
        let project = session.project().unwrap();
        let board = project.board_target().unwrap();
        let board_view = project.board_view(board).unwrap();
        let ids: Vec<_> = board_view.footprint_ids().collect();
        let track = "00000000-0000-4000-8000-000000000001";
        let via = "00000000-0000-4000-8000-000000000002";
        let cases: [(&str, Vec<String>, &[usize]); 3] = [
            ("direct footprint", vec![ids[0].clone()], &[0]),
            (
                "direct and pad duplicates mixed with unrelated IDs",
                vec![
                    ids[0].clone(),
                    format!("{}:1", ids[0]),
                    format!("{}:2", ids[0]),
                    format!("{}:1", ids[1]),
                    track.to_owned(),
                    via.to_owned(),
                    "footprint-999999".to_owned(),
                    ids[2].replacen("footprint-", "footprint-0", 1),
                ],
                &[0, 1],
            ),
            ("track and via only clear prior highlights", vec![track.to_owned(), via.to_owned()], &[]),
        ];

        let mut views = EditorViews::default();
        views.bind_opened_project(&session);
        let schematic = views.active.id();
        let pcb = views.open_beside(schematic).unwrap();
        views.switch_workspace(pcb, Workspace::Board, &session);
        for (name, items, expected) in cases {
            let (parts, footprints) = EditorViews::resolve_drc_items(&items, board_view);
            views.show_report_probe(pcb, board, &parts, footprints, board_view, &session, None);
            let expected_symbols: BTreeSet<_> = expected.iter().map(|&i| symbols[i].clone()).collect();
            let expected_placements: BTreeSet<_> = expected.iter().map(|&i| ids[i].clone()).collect();
            assert_eq!(views.schematic_paint_highlight(schematic, &session).symbols, expected_symbols, "{name}");
            assert_eq!(*views.board_paint_highlight(pcb, &session), expected_placements, "{name}");
        }
    }

    /// A large connection-style row spanning 768 of 1,024 parts must visit at most one
    /// symbol per live unit on activation, with no report-sized copies on repeat paint.
    #[test]
    fn large_report_probe_is_single_pass_and_reuses_paint_sets() {
        const UNITS: usize = 1024;
        const ENDPOINT_PARTS: usize = 768;
        const PAINTS: usize = 32;
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        for i in 0..UNITS {
            let x = (i % 32) as i64 * 5_080_000;
            let y = (i / 32) as i64 * 5_080_000;
            let revision = session.revision();
            session.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":x,"y_nm":y,"expected_revision":revision})).unwrap();
            if i < ENDPOINT_PARTS {
                let symbol = session.project().unwrap().symbols().last().unwrap().id();
                let revision = session.revision();
                session
                    .apply(
                        pcbcraft_engine::PLACE_FOOTPRINT,
                        &json!({"symbol":symbol,"definition":"generic-through-hole-2","pin_1_pad":1,"x_nm":x,"y_nm":y,"expected_revision":revision}),
                    )
                    .unwrap();
            }
        }
        let project = session.project().unwrap();
        let board = project.board_target().unwrap();
        let part_numbers: BTreeSet<_> = project.board_view(board).unwrap().sheet_symbols().take(ENDPOINT_PARTS).map(|(_, part, _)| part).collect();
        assert_eq!(project.all_symbols().count(), UNITS);
        assert_eq!(part_numbers.len(), ENDPOINT_PARTS);

        let mut views = EditorViews::default();
        views.bind_opened_project(&session);
        let schematic = views.active.id();
        let peer = views.open_beside(schematic).unwrap();
        let pcb = views.open_beside(peer).unwrap();
        views.switch_workspace(pcb, Workspace::Board, &session);
        views.probe_update_parts(schematic, board, &part_numbers, &part_numbers, &session);
        let report = views.report_probe.as_ref().unwrap();
        assert_eq!(report.symbols_visited, UNITS);
        let (_, symbol_set) = &report.schematic[&project.sheet_target()];
        assert_eq!(symbol_set.symbols.len(), ENDPOINT_PARTS);
        assert_eq!(report.footprints.len(), ENDPOINT_PARTS);
        for _ in 0..PAINTS {
            for pane in [schematic, peer] {
                let PaintHighlight::Shared(highlight) = views.schematic_paint_highlight(pane, &session) else { panic!("must reuse report symbols") };
                assert!(Arc::ptr_eq(&highlight, symbol_set));
            }
            let PaintHighlight::Shared(highlight) = views.board_paint_highlight(pcb, &session) else { panic!("must reuse report placements") };
            assert!(Arc::ptr_eq(&highlight, &report.footprints));
        }
    }

    /// Filtering out the focused DRC finding so another finding moves into row 0 without editing
    /// the board must clear the linked pane's stale highlight until the new finding is probed.
    #[test]
    fn drc_report_replacement_clears_stale_linked_pane_highlight_at_same_index() {
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board":true})).unwrap();
        // Place R1 outside the board outline (OutsideBoard) and R2/R3 overlapping inside
        // (CourtyardOverlap) so filtering between the two kinds moves a different finding into row 0.
        let mut symbols = Vec::new();
        for (sym_x, fp_x, fp_y) in [(0, -50_000_000, 20_000_000), (15_000_000, 15_000_000, 20_000_000), (30_000_000, 16_950_000, 20_000_000)] {
            let revision = session.revision();
            session.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":sym_x,"y_nm":0,"expected_revision":revision})).unwrap();
            let symbol = session.project().unwrap().symbols().last().unwrap().id();
            let revision = session.revision();
            let params = json!({
                "symbol": symbol,
                "definition": "resistor-0402",
                "mapping": {"1": "2", "2": "1"},
                "x_nm": fp_x,
                "y_nm": fp_y,
                "expected_revision": revision,
            });
            session.apply(pcbcraft_engine::PLACE_FOOTPRINT, &params).unwrap();
            symbols.push(symbol);
        }
        let revision = session.revision();
        session
            .apply(
                pcbcraft_engine::INITIALIZE_BOARD_SETUP,
                &json!({"copper_layers":2,"resolve_existing_footprints":true,"expected_revision":revision}),
            )
            .unwrap();
        let revision = session.revision();
        session.apply(pcbcraft_engine::board::update::INITIALIZE_BASELINE, &json!({"expected_revision":revision})).unwrap();
        let outline = session
            .project()
            .unwrap()
            .boards()
            .next()
            .unwrap()
            .layers()
            .into_iter()
            .find(|layer| layer.purpose == pcbcraft_engine::board::setup::LayerPurpose::Outline)
            .unwrap()
            .id;
        let points =
            [(0, 0), (40, 0), (40, 40), (0, 40)].map(|(x, y)| pcbcraft_engine::schematic::Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 });
        let revision = session.revision();
        session.apply(pcbcraft_engine::ADD_DRAWING, &json!({"layer":outline,"points":points,"closed":true,"expected_revision":revision})).unwrap();

        let board = session.project().unwrap().board_target().unwrap();
        let footprints: Vec<_> = session.project().unwrap().board_view(board).unwrap().footprint_ids().collect();
        assert_eq!(footprints.len(), 3);

        let mut views = EditorViews::default();
        views.bind_opened_project(&session);
        let schematic = views.active.id();
        let pcb = views.open_beside(schematic).unwrap();
        views.switch_workspace(pcb, Workspace::Board, &session);

        // Run unfiltered DRC on the board pane and wait for completion.
        let run_and_poll = |views: &mut EditorViews, session: &Session| {
            let started = std::time::Instant::now();
            while views.view_mut(pcb).unwrap().board.drc.poll(session, Some(board)) {
                assert!(started.elapsed() < std::time::Duration::from_secs(10), "DRC did not finish");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        views.view_mut(pcb).unwrap().board.drc.run(&session, board).unwrap();
        run_and_poll(&mut views, &session);

        // Unfiltered row 0 is R1's OutsideBoard finding; probe it and check linked highlights.
        let first_report = views.view(pcb).unwrap().board.drc.report().unwrap();
        assert_eq!(first_report.violations[0].kind, pcbcraft_engine::board::drc::Kind::OutsideBoard);
        views.probe_drc_finding(pcb, board, 0, &session);
        assert_eq!(views.schematic_paint_highlight(schematic, &session).symbols, BTreeSet::from([symbols[0].clone()]));
        assert_eq!(views.board_paint_highlight(pcb, &session).clone(), BTreeSet::from([footprints[0].clone()]));

        // Filter to CourtyardOverlap so R2/R3 becomes row 0 without editing the board.
        let mut filter = pcbcraft_engine::board::drc::Filter::default();
        filter.kinds.insert(pcbcraft_engine::board::drc::Kind::CourtyardOverlap);
        let rev_before = session.revision();
        views.view_mut(pcb).unwrap().board.drc.run_filtered(&session, board, filter).unwrap();
        run_and_poll(&mut views, &session);
        assert_eq!(session.revision(), rev_before, "filtering must not edit the board");

        let second_report = views.view(pcb).unwrap().board.drc.report().unwrap();
        assert_eq!(second_report.violations[0].kind, pcbcraft_engine::board::drc::Kind::CourtyardOverlap);

        // Before probing the new row 0, the linked pane must no longer keep R1's stale highlight.
        assert!(views.schematic_paint_highlight(schematic, &session).symbols.is_empty());
        assert!(views.board_paint_highlight(pcb, &session).is_empty());
        assert!(views.drop_stale_report_probe(&session));
        assert!(views.report_probe.is_none());

        // Probing the new row 0 binds the linked pane to R2/R3.
        views.probe_drc_finding(pcb, board, 0, &session);
        assert_eq!(views.schematic_paint_highlight(schematic, &session).symbols, BTreeSet::from([symbols[1].clone(), symbols[2].clone()]));
        assert_eq!(views.board_paint_highlight(pcb, &session).clone(), BTreeSet::from([footprints[1].clone(), footprints[2].clone()]));
    }
}
