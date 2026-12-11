//! Process-local net identity caches for the reference check. They retain neither a project
//! snapshot nor a graph and cannot be used as electrical authority or serialized.
use crate::Project;
use crate::board::update::SourceCapture;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::{Arc, Weak};
use uuid::Uuid;

use crate::board::view::BoardView;
use crate::nets::{Record, Registry, Retirement, State};

/// Process-local cache basis for active reference net names and lineage. It retains neither a
/// project snapshot nor a graph and cannot be used as electrical authority or serialized.
#[derive(Debug)]
pub struct ReferenceNetBasis {
    board: crate::board::view::BoardTarget,
    registry: Weak<Registry>,
    components: Weak<BTreeMap<u64, crate::PartInstance>>,
    sheets: Weak<Vec<crate::sheets::SchematicSheet>>,
}

impl ReferenceNetBasis {
    /// Compare authored inputs, not the disposable graph caches (which a board-only edit can
    /// invalidate in a project with named nets). An expired old input is conservatively different.
    pub fn is_current(&self, board: BoardView<'_>) -> bool {
        let project = board.project();
        self.board == board.target
            && self.registry.as_ptr() == Arc::as_ptr(&project.net_registry)
            && self.components.as_ptr() == Arc::as_ptr(&project.components)
            && (self.sheets.as_ptr() == Arc::as_ptr(&project.sheets)
                || self.sheets.upgrade().is_some_and(|previous| {
                    previous.len() == project.sheets.len()
                        && previous.iter().zip(project.sheets.iter()).all(|(old, new)| {
                            old.sheet_id == new.sheet_id
                                && old.sheet_name == new.sheet_name
                                && old.occurrence_id == new.occurrence_id
                                && Arc::ptr_eq(&old.symbols, &new.symbols)
                                && Arc::ptr_eq(&old.wires, &new.wires)
                                && Arc::ptr_eq(&old.junctions, &new.junctions)
                                && Arc::ptr_eq(&old.labels, &new.labels)
                                && Arc::ptr_eq(&old.net_labels, &new.net_labels)
                                && Arc::ptr_eq(&old.subsheets, &new.subsheets)
                        })
                }))
    }
}

/// The current display name of an eligible registered net, not a derived or historical target.
#[derive(Clone, Copy, Debug)]
pub struct ReferenceNetName<'a> {
    pub id: Uuid,
    pub name: &'a str,
}

/// A manual reference net choice attested against the current branch identities. This belongs
/// to the view, not the board's saved per-binding reviews.
#[derive(Debug)]
pub struct ManualReferenceNet {
    id: Uuid,
    registry: Weak<Registry>,
    branches: Vec<Uuid>,
    resolution: Option<[u8; 32]>,
}

impl ManualReferenceNet {
    /// The exact chosen UUID, never a followed successor.
    pub fn id(&self) -> Uuid {
        self.id
    }

    /// Capture an active selection without resolving or following any historical UUID.
    pub fn choose(board: BoardView<'_>, id: Uuid) -> Option<Self> {
        let registry = &board.project().net_registry;
        matches!(net_state(registry, id), Some(State::Active {})).then(|| {
            let (branches, resolution) = manual_branch_evidence(registry, id);
            Self { id, registry: Arc::downgrade(registry), branches, resolution }
        })
    }

    /// Retain an active choice only if its resolution is unchanged and no new meaningful branch
    /// appeared. Undo can remove branches; advance the local attestation so redo needs a new choice.
    pub fn retain(&mut self, board: BoardView<'_>) -> bool {
        let registry = &board.project().net_registry;
        if self.registry.as_ptr() == Arc::as_ptr(registry) {
            return true;
        }
        if !matches!(net_state(registry, self.id), Some(State::Active {})) {
            return false;
        }
        let (branches, resolution) = manual_branch_evidence(registry, self.id);
        if resolution != self.resolution || branches.iter().any(|id| self.branches.binary_search(id).is_err()) {
            return false;
        }
        self.branches = branches;
        self.registry = Arc::downgrade(registry);
        true
    }
}

/// Explicit resolution retires the chosen branch in favor of the revived UUID. The branch can
/// itself be a merge result, so do not require it to be a direct descendant of that UUID.
fn resolution(record: &Record) -> Option<(&SourceCapture, &[Uuid])> {
    match &record.state {
        State::Retired { snapshot, reason: Retirement::Resolution, successors } => Some((snapshot, successors)),
        _ => None,
    }
}

/// Visit exact direct branches and reverse resolution edges in canonical source UUID order.
fn net_history(registry: &Registry, net: Uuid) -> impl Iterator<Item = (Uuid, bool, Option<&SourceCapture>)> + '_ {
    registry.records.iter().filter_map(move |record| {
        let branch = record.lineage.iter().any(|parent| parent.net == Some(net));
        let chosen = resolution(record).filter(|(_, targets)| targets.binary_search(&net).is_ok()).map(|(capture, _)| capture);
        (branch || chosen.is_some()).then_some((record.id, branch, chosen))
    })
}

/// Add the chosen branch and its immutable capture, not today's anchors or graph membership.
/// All fields have fixed widths (UUID, UUID, 64 lowercase digest bytes).
fn add_resolution(digest: &mut Option<Sha256>, parent: Uuid, branch: Uuid, capture: &SourceCapture) {
    let digest = digest.get_or_insert_with(|| {
        let mut digest = Sha256::new();
        digest.update(b"pcbcraft:reference-resolutions:1\0");
        digest.update(parent.as_bytes());
        digest
    });
    digest.update(branch.as_bytes());
    digest.update(capture.capture_id.as_bytes());
    digest.update(capture.content_digest.as_bytes());
}

/// Keep manual choices across disappearing direct branches as before, but not across resolution
/// changes skipped between observations. Storage and transient selection use the same records.
pub(crate) fn manual_branch_evidence(registry: &Registry, parent: Uuid) -> (Vec<Uuid>, Option<[u8; 32]>) {
    let mut branches = Vec::new();
    let mut resolutions = None;
    for (id, branch, chosen) in net_history(registry, parent) {
        if branch {
            branches.push(id);
        }
        if let Some(capture) = chosen {
            add_resolution(&mut resolutions, parent, id, capture);
        }
    }
    (branches, resolutions.map(|digest| digest.finalize().into()))
}

/// Collect branch and resolution evidence without keeping all registry edges or rebuilding a graph.
/// Read only canonical registry identity; never follow an ambiguity branch or successor.
pub(crate) fn net_state(registry: &Registry, net: Uuid) -> Option<&State> {
    registry.records.binary_search_by_key(&net, |record| record.id).ok().map(|i| &registry.records[i].state)
}

/// Resolve a record's display name through the shared electrical cache.
fn reference_record_name<'a>(project: &'a Project, record: &Record) -> Option<&'a str> {
    let electrical = project.borrowed_electrical_connectivity();
    record
        .anchors()
        .filter_map(|anchor| project.anchor_endpoint(anchor))
        .find_map(|endpoint| electrical.overview_net_index(endpoint))
        .and_then(|index| electrical.borrowed_net_name(index))
}

impl<'a> BoardView<'a> {
    /// Capture the source of active names without walking a graph or retaining its snapshot.
    pub fn reference_net_basis(self) -> ReferenceNetBasis {
        let project = self.project();
        ReferenceNetBasis {
            board: self.target,
            registry: Arc::downgrade(&project.net_registry),
            components: Arc::downgrade(&project.components),
            sheets: Arc::downgrade(&project.sheets),
        }
    }

    /// Enumerate active, exact reference nets. Names use the shared electrical display cache;
    /// even a missing display label cannot hide a registered net or make it ineligible.
    pub fn reference_net_names(self) -> impl Iterator<Item = ReferenceNetName<'a>> + 'a {
        let project = self.project();
        project
            .net_registry
            .records
            .iter()
            .filter(|record| matches!(record.state, State::Active {}))
            .map(move |record| ReferenceNetName { id: record.id, name: reference_record_name(project, record).unwrap_or("Unresolved net") })
    }
}

pub(crate) struct BranchFingerprint {
    parent: Uuid,
    branches: Option<(Uuid, Sha256)>,
    resolutions: Option<Sha256>,
}

impl BranchFingerprint {
    /// Keep the original domain for descendant-only reviews to avoid unnecessary re-review.
    fn new(parent: Uuid) -> Self {
        Self { parent, branches: None, resolutions: None }
    }

    /// Multiple provenance entries from the same child to the same parent are one branch.
    fn branch(&mut self, id: Uuid) {
        let (last, digest) = self.branches.get_or_insert_with(|| {
            let mut digest = Sha256::new();
            digest.update(b"pcbcraft:reference-branches:1\0");
            digest.update(self.parent.as_bytes());
            (Uuid::nil(), digest)
        });
        if *last != id {
            digest.update(id.as_bytes());
            *last = id;
        }
    }

    /// Add an immutable explicit resolution in source UUID order.
    fn resolution(&mut self, id: Uuid, capture: &SourceCapture) {
        add_resolution(&mut self.resolutions, self.parent, id, capture);
    }

    /// Resolved histories cannot match old descendant-only attestations. Keep their on-disk
    /// shape and syntax unchanged: only a deliberate review replaces an obsolete digest.
    fn finish(self) -> Option<String> {
        let branches = self.branches.map(|(_, digest)| digest.finalize());
        if let Some(resolutions) = self.resolutions {
            let mut digest = Sha256::new();
            digest.update(b"pcbcraft:reference-branches:2\0");
            digest.update([u8::from(branches.is_some())]);
            if let Some(branches) = branches {
                digest.update(branches);
            }
            digest.update(resolutions.finalize());
            Some(format!("{:x}", digest.finalize()))
        } else {
            branches.map(|hash| format!("{hash:x}"))
        }
    }
}

pub(crate) fn branch_fingerprint(registry: &Registry, parent: Uuid) -> Option<String> {
    let mut digest = BranchFingerprint::new(parent);
    for (id, branch, chosen) in net_history(registry, parent) {
        if branch {
            digest.branch(id);
        }
        if let Some(capture) = chosen {
            digest.resolution(id, capture);
        }
    }
    digest.finish()
}

pub(crate) fn branch_fingerprints(registry: &Registry) -> BTreeMap<Uuid, String> {
    let mut digests = BTreeMap::new();
    for record in registry.records.iter() {
        for parent in record.lineage.iter().filter_map(|source| source.net) {
            digests.entry(parent).or_insert_with(|| BranchFingerprint::new(parent)).branch(record.id);
        }
        if let Some((capture, targets)) = resolution(record) {
            for &parent in targets {
                digests.entry(parent).or_insert_with(|| BranchFingerprint::new(parent)).resolution(record.id, capture);
            }
        }
    }
    digests.into_iter().filter_map(|(parent, digest)| digest.finish().map(|hash| (parent, hash))).collect()
}
