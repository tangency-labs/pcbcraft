//! Runtime window layouts reference view IDs; they never own project data or cameras.

use egui::{Rect, Ui};
use pcbcraft_chrome::editor;

use crate::ViewId;

/// Stable host identity. Zero is the original native window; IDs are never reused.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct HostId(pub(super) u64);

impl HostId {
    pub(super) const ROOT: Self = Self(0);
}

/// A window can contain any number of panes, with independent divider positions. `Tabs`
/// retains the saved-format name for a pane's cached documents; it has no visible tab strip.
#[derive(Clone, Debug)]
pub(super) enum Layout {
    View(ViewId),
    Tabs { views: Vec<ViewId>, active: ViewId },
    Split { first: Box<Self>, second: Box<Self>, ratio: f32, axis: editor::SplitAxis },
}

/// A moved group can split a destination pane or the entire destination window.
#[derive(Clone, Copy)]
pub(super) enum DockPlacement {
    Pane(Option<editor::DockSide>),
    Window(editor::DockSide),
}

impl DockPlacement {
    /// Apply placement after source removal; window splits wrap the remaining complete tree.
    pub(super) fn insert(self, layout: &mut Layout, target: ViewId, group: &Layout) {
        match self {
            Self::Pane(side) => {
                layout.insert_group_at(target, group, side);
            }
            Self::Window(side) => {
                let (first, second) = if side.first() { (group.clone(), layout.clone()) } else { (layout.clone(), group.clone()) };
                *layout = Layout::Split { first: Box::new(first), second: Box::new(second), ratio: 0.5, axis: side.axis() };
            }
        }
    }
}

impl Layout {
    /// Replace runtime identities with snapshot-local references for persistence.
    pub(super) fn saved_state(&self, indices: &std::collections::BTreeMap<ViewId, usize>) -> Option<crate::arrangements::SavedLayout> {
        use crate::arrangements::SavedLayout;
        Some(match self {
            Self::View(id) => SavedLayout::View { view: *indices.get(id)? },
            Self::Tabs { views, active } => SavedLayout::Tabs {
                views: views.iter().map(|id| indices.get(id).copied()).collect::<Option<Vec<_>>>()?,
                active: *indices.get(active)?,
            },
            Self::Split { first, second, ratio, axis } => SavedLayout::Split {
                first: Box::new(first.saved_state(indices)?),
                second: Box::new(second.saved_state(indices)?),
                ratio: *ratio,
                axis: *axis,
            },
        })
    }

    /// Rebuild a validated tree with fresh runtime identities.
    pub(super) fn from_state(state: &crate::arrangements::SavedLayout, ids: &[ViewId]) -> Option<Self> {
        use crate::arrangements::SavedLayout;
        Some(match state {
            SavedLayout::View { view } => Self::View(*ids.get(*view)?),
            SavedLayout::Tabs { views, active } => {
                Self::Tabs { views: views.iter().map(|index| ids.get(*index).copied()).collect::<Option<Vec<_>>>()?, active: *ids.get(*active)? }
            }
            SavedLayout::Split { first, second, ratio, axis } => Self::Split {
                first: Box::new(Self::from_state(first, ids)?),
                second: Box::new(Self::from_state(second, ids)?),
                ratio: *ratio,
                axis: *axis,
            },
        })
    }

    /// Search open documents in layout order without collecting every pane or including parked views.
    pub(super) fn find_view<T>(&self, f: &mut impl FnMut(ViewId) -> Option<T>) -> Option<T> {
        match self {
            Self::View(id) => f(*id),
            Self::Tabs { views, .. } => views.iter().copied().find_map(f),
            Self::Split { first, second, .. } => first.find_view(f).or_else(|| second.find_view(f)),
        }
    }

    /// Enumerate leaves in stable screen order, without depending on the focused view.
    pub(super) fn views(&self) -> Vec<ViewId> {
        match self {
            Self::View(id) => vec![*id],
            Self::Tabs { views, .. } => views.clone(),
            Self::Split { first, second, .. } => first.views().into_iter().chain(second.views()).collect(),
        }
    }

    /// Enumerate the active document in each pane, excluding inactive document tabs.
    pub(super) fn visible_views(&self) -> Vec<ViewId> {
        match self {
            Self::View(id) => vec![*id],
            Self::Tabs { active, .. } => vec![*active],
            Self::Split { first, second, .. } => first.visible_views().into_iter().chain(second.visible_views()).collect(),
        }
    }

    /// Find the whole pane containing a view, preserving tab order and its active document.
    pub(super) fn group(&self, id: ViewId) -> Option<&Self> {
        match self {
            Self::View(current) => (*current == id).then_some(self),
            Self::Tabs { views, .. } => views.contains(&id).then_some(self),
            Self::Split { first, second, .. } => first.group(id).or_else(|| second.group(id)),
        }
    }

    /// Move a whole pane to another pane's slot, shifting intervening panes in screen order.
    /// Split structure/ratios, cached documents and active documents are retained. Unknown IDs
    /// and two IDs in the same pane do nothing; two visible panes exchange places.
    pub(super) fn reorder(&mut self, source: ViewId, target: ViewId) -> bool {
        let mut groups = Vec::new();
        self.collect_groups(&mut groups);
        let Some(from) = groups.iter().position(|group| group.views().contains(&source)) else { return false };
        let Some(to) = groups.iter().position(|group| group.views().contains(&target)) else { return false };
        if from == to {
            return false;
        }
        let moved = groups.remove(from);
        groups.insert(to, moved);
        self.replace_groups(&mut groups.into_iter());
        true
    }

    /// Collect pane leaves in the same traversal order used by layout and hit testing.
    fn collect_groups(&self, groups: &mut Vec<Self>) {
        match self {
            Self::Split { first, second, .. } => {
                first.collect_groups(groups);
                second.collect_groups(groups);
            }
            _ => groups.push(self.clone()),
        }
    }

    /// Fill existing leaf slots from an equally sized pane sequence, retaining every divider.
    fn replace_groups(&mut self, groups: &mut std::vec::IntoIter<Self>) {
        match self {
            Self::Split { first, second, .. } => {
                first.replace_groups(groups);
                second.replace_groups(groups);
            }
            _ => {
                if let Some(group) = groups.next() {
                    *self = group;
                }
            }
        }
    }

    /// Activate a document only within its existing pane; unrelated panes retain their tabs.
    pub(super) fn activate(&mut self, id: ViewId) {
        match self {
            Self::Tabs { views, active } if views.contains(&id) => *active = id,
            Self::Split { first, second, .. } => {
                first.activate(id);
                second.activate(id);
            }
            _ => {}
        }
    }

    /// Append and activate a document tab in the addressed pane without making another split.
    pub(super) fn insert_tab(&mut self, source: ViewId, id: ViewId) -> bool {
        match self {
            Self::View(current) if *current == source => {
                *self = Self::Tabs { views: vec![source, id], active: id };
                true
            }
            Self::Tabs { views, active } if views.contains(&source) => {
                views.push(id);
                *active = id;
                true
            }
            Self::Split { first, second, .. } => first.insert_tab(source, id) || second.insert_tab(source, id),
            _ => false,
        }
    }

    /// Insert a new single-document pane beside the addressed pane.
    pub(super) fn insert(&mut self, beside: ViewId, id: ViewId) -> bool {
        self.insert_group(beside, &Self::View(id))
    }

    /// Insert a whole pane, including its cached document navigation, beside the addressed pane.
    /// Existing placements and divider ratios stay intact; an unknown source changes nothing.
    pub(super) fn insert_group(&mut self, beside: ViewId, group: &Self) -> bool {
        self.insert_group_at(beside, group, None)
    }

    /// Insert a pane at an explicit edge, or retain adaptive placement for legacy actions.
    pub(super) fn insert_group_at(&mut self, beside: ViewId, group: &Self, side: Option<editor::DockSide>) -> bool {
        match self {
            Self::View(_) | Self::Tabs { .. } if self.views().contains(&beside) => {
                let (first, second) =
                    if side.is_some_and(editor::DockSide::first) { (group.clone(), self.clone()) } else { (self.clone(), group.clone()) };
                *self = Self::Split {
                    first: Box::new(first),
                    second: Box::new(second),
                    ratio: 0.5,
                    axis: side.map_or(editor::SplitAxis::Auto, editor::DockSide::axis),
                };
                true
            }
            Self::Split { first, second, .. } => first.insert_group_at(beside, group, side) || second.insert_group_at(beside, group, side),
            _ => false,
        }
    }

    /// Remove one leaf and collapse its empty branch. An empty window has no layout.
    pub(super) fn remove(self, id: ViewId) -> Option<Self> {
        match self {
            Self::View(current) => (current != id).then_some(Self::View(current)),
            Self::Tabs { mut views, mut active } => {
                let index = views.iter().position(|current| *current == id).unwrap_or(0);
                views.retain(|current| *current != id);
                if active == id {
                    active = *views.get(index.min(views.len().saturating_sub(1)))?;
                }
                match views.as_slice() {
                    [] => None,
                    [only] => Some(Self::View(*only)),
                    _ => Some(Self::Tabs { views, active }),
                }
            }
            Self::Split { first, second, ratio, axis } => match (first.remove(id), second.remove(id)) {
                (Some(first), Some(second)) => Some(Self::Split { first: Box::new(first), second: Box::new(second), ratio, axis }),
                (remaining, None) | (None, remaining) => remaining,
            },
        }
    }

    /// Compute each pane using shared chrome dividers, scoped to the stable leaf identities.
    pub(super) fn panes(&mut self, ui: &mut Ui, gutters: &mut Vec<Rect>) -> Vec<(ViewId, Rect)> {
        match self {
            Self::View(id) => vec![(*id, ui.available_rect_before_wrap())],
            Self::Tabs { active, .. } => vec![(*active, ui.available_rect_before_wrap())],
            Self::Split { first, second, ratio, axis } => {
                let rects = editor::split(ui, ratio, *axis);
                // Collect the exposed strip once per split while its actual geometry is known.
                let [a, b] = rects;
                let gutter = if a.right() <= b.left() {
                    Rect::from_min_max(a.right_top(), b.left_bottom())
                } else {
                    Rect::from_min_max(a.left_bottom(), b.right_top())
                };
                gutters.push(gutter);
                let mut panes = Vec::new();
                for (index, (layout, rect)) in [(first, rects[0]), (second, rects[1])].into_iter().enumerate() {
                    ui.scope_builder(egui::UiBuilder::new().id_salt(index).max_rect(rect), |ui| {
                        ui.set_clip_rect(rect);
                        panes.extend(layout.panes(ui, gutters));
                    });
                }
                panes
            }
        }
    }

    /// Project a layout without rendering controls or mutating divider/navigation state.
    pub(super) fn regions(&self, area: Rect) -> Vec<(ViewId, Rect)> {
        match self {
            Self::View(id) => vec![(*id, area)],
            Self::Tabs { active, .. } => vec![(*active, area)],
            Self::Split { first, second, ratio, axis } => {
                let rects = editor::split_rects(area, *ratio, *axis);
                first.regions(rects[0]).into_iter().chain(second.regions(rects[1])).collect()
            }
        }
    }
}

/// Focus and hidden split views belong to their host, independently of other native windows.
#[derive(Debug)]
pub(super) struct ViewHost {
    pub(super) layout: Layout,
    pub(super) focused: ViewId,
    pub(super) parked: Vec<ViewId>,
    pub(super) collapsed: Option<Layout>,
    /// The first reopen of a copied collapsed split uses the cameras already forked for it.
    pub(super) keep_copied_cameras_on_reopen: bool,
    pub(super) rects: Vec<(ViewId, Rect)>,
    /// Focused workspace cards from the previous frame, in host coordinates.
    pub(super) workspace_cards: Vec<Rect>,
    /// Navigation bars of workspace panes from the previous frame, in host coordinates. A press
    /// on one leaves pane focus alone, as it does on a project pane's bar.
    pub(super) navigation_bars: Vec<Rect>,
    /// Window-edge 3D cards can cover a neighboring pane before it is painted.
    pub(super) render_window_cards: Option<(ViewId, [Rect; 3])>,
}

impl ViewHost {
    /// Start a host with one visible view and no cached pane geometry.
    pub(super) fn new(id: ViewId) -> Self {
        Self {
            layout: Layout::View(id),
            focused: id,
            parked: Vec::new(),
            collapsed: None,
            keep_copied_cameras_on_reopen: false,
            rects: Vec::new(),
            workspace_cards: Vec::new(),
            navigation_bars: Vec::new(),
            render_window_cards: None,
        }
    }

    /// Whether this host currently displays more than one pane.
    pub(super) fn split(&self) -> bool {
        matches!(self.layout, Layout::Split { .. })
    }
}

impl Layout {
    /// Reflow whole pane groups without replacing their document caches or cameras.
    pub(super) fn arrange(&mut self, preset: editor::Arrangement) {
        use editor::{Arrangement, SplitAxis};
        let mut groups = Vec::new();
        self.collect_groups(&mut groups);
        *self = match preset {
            Arrangement::Columns => Self::balanced(&groups, SplitAxis::Columns),
            Arrangement::Rows => Self::balanced(&groups, SplitAxis::Rows),
            Arrangement::Grid => {
                let count = groups.len();
                let columns = (count - 1).isqrt() + 1;
                let rows = count.div_ceil(columns);
                // Spread extra panes across the first rows, keeping row lengths within one.
                let mut remaining = groups.as_slice();
                let lines: Vec<_> = (1..=rows)
                    .rev()
                    .map(|left| {
                        let (row, rest) = remaining.split_at(remaining.len().div_ceil(left));
                        remaining = rest;
                        Self::balanced(row, SplitAxis::Columns)
                    })
                    .collect();
                Self::balanced(&lines, SplitAxis::Rows)
            }
        };
    }

    /// Divide a nonempty row or column in proportion to its child counts.
    fn balanced(groups: &[Self], axis: editor::SplitAxis) -> Self {
        if groups.len() == 1 {
            return groups[0].clone();
        }
        let mid = groups.len().div_ceil(2);
        Self::Split {
            first: Box::new(Self::balanced(&groups[..mid], axis)),
            second: Box::new(Self::balanced(&groups[mid..], axis)),
            ratio: mid as f32 / groups.len() as f32,
            axis,
        }
    }
}
