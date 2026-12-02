//! Reuse a drag's disposable preview while its snapped inputs stay the same.
//!
//! A drag repaints on every pointer event, but most events land on the snapped point the
//! previous frame already previewed. Building the candidate runs the engine's drag validation
//! and optional healing, so the canvas keeps the last candidate and rebuilds it only when the
//! gesture's model inputs change. Commit on release still runs the shared command.
use pcbcraft_engine::{
    Project,
    schematic::Point,
    selection::Selection,
    wire::{Anchor, Reshape},
};

/// Everything a drag preview depends on besides the committed snapshot and revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PreviewKey {
    /// One symbol at a snapped position and orientation.
    Symbol { id: String, to: Point, turns: u8, mirrored: bool, disconnect: bool, auto_heal: bool },
    /// A selection translated by a snapped delta.
    Items { items: Selection, delta: Point, disconnect: bool, auto_heal: bool },
    /// One reshape handle at a resolved target, with the free ends allowed to join on drop.
    Reshape { edit: Reshape, to: Anchor, connection_ends: Vec<u64>, auto_heal: bool },
}

/// The last preview and the inputs it was built from. Keeping the committed snapshot alive also
/// keeps its collection addresses from being reused by a later snapshot.
#[derive(Debug, Default)]
pub(super) struct PreviewCache {
    base: Option<Project>,
    revision: u64,
    key: Option<PreviewKey>,
    preview: Option<Project>,
}

impl PreviewCache {
    /// Return the cached candidate when `base`, `revision` and `key` all match the last build;
    /// otherwise build, remember and return a fresh one. A refused candidate (`None`) is cached
    /// too, so an invalid position is not rebuilt on every repaint.
    pub(super) fn get(&mut self, base: &Project, revision: u64, key: PreviewKey, build: impl FnOnce() -> Option<Project>) -> Option<Project> {
        let same_base = self.base.as_ref().is_some_and(|cached| {
            cached.same_document(base)
                && cached.sheet_target() == base.sheet_target()
                && std::ptr::eq(cached.wires(), base.wires())
                && std::ptr::eq(cached.symbols(), base.symbols())
                && std::ptr::eq(cached.net_labels(), base.net_labels())
        });
        if same_base && self.revision == revision && self.key.as_ref() == Some(&key) {
            return self.preview.clone();
        }
        let preview = build();
        *self = Self { base: Some(base.clone()), revision, key: Some(key), preview: preview.clone() };
        preview
    }
}
