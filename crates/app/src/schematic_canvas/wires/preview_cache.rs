//! Reuse a drag's disposable preview while its snapped inputs stay the same.
//!
//! A drag repaints on every pointer event, but most events land on the snapped point the
//! previous frame already previewed. Building the candidate runs the engine's drag validation
//! and optional healing, so the canvas keeps the last candidate and rebuilds it only when the
//! gesture's model inputs change. Commit on release still runs the shared command.
use super::super::landing::Candidate;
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
pub(crate) struct PreviewCache {
    base: Option<Project>,
    revision: u64,
    key: Option<PreviewKey>,
    preview: Option<Candidate>,
    #[cfg(test)]
    builds: usize,
    #[cfg(test)]
    hits: usize,
}

impl PreviewCache {
    /// Drop any remembered preview snapshot without disturbing test hit/build counters.
    pub(crate) fn clear(&mut self) {
        self.base = None;
        self.revision = 0;
        self.key = None;
        self.preview = None;
    }

    /// Return the cached candidate when `base`, `revision` and `key` all match the last build;
    /// otherwise build, remember and return a fresh one. A refused candidate (`None`) is cached
    /// too, so an invalid position is not rebuilt on every repaint. The project name is compared
    /// as well: a completed save may adopt a new name without changing the revision or the
    /// compared collections, and the preview's title block must show it.
    pub(crate) fn get(&mut self, base: &Project, revision: u64, key: PreviewKey, build: impl FnOnce() -> Option<Candidate>) -> Option<Candidate> {
        let same_base = self.base.as_ref().is_some_and(|cached| {
            cached.same_document(base)
                && cached.name == base.name
                && cached.sheet_target() == base.sheet_target()
                && std::ptr::eq(cached.wires(), base.wires())
                && std::ptr::eq(cached.symbols(), base.symbols())
                && std::ptr::eq(cached.net_labels(), base.net_labels())
                && std::ptr::eq(cached.texts(), base.texts())
        });
        if same_base && self.revision == revision && self.key.as_ref() == Some(&key) {
            #[cfg(test)]
            {
                self.hits += 1;
            }
            return self.preview.clone();
        }
        let preview = build();
        #[cfg(test)]
        {
            self.builds += 1;
        }
        self.base = Some(base.clone());
        self.revision = revision;
        self.key = Some(key);
        self.preview = preview.clone();
        preview
    }

    #[cfg(test)]
    pub(crate) fn builds(&self) -> usize {
        self.builds
    }

    #[cfg(test)]
    pub(crate) fn hits(&self) -> usize {
        self.hits
    }

    /// The marks of the last candidate: pins that connect, then pins that join nets.
    #[cfg(test)]
    pub(crate) fn landing(&self) -> Option<(Vec<Point>, Vec<(Point, String)>)> {
        self.preview.as_ref().map(|candidate| (candidate.connects.clone(), candidate.joins.clone()))
    }

    #[cfg(test)]
    pub(crate) fn is_populated(&self) -> bool {
        self.base.is_some()
    }
}
