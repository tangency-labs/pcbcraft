//! Read-only comparison of the objects stored on two revisions of one physical board.

use super::{
    Board, Footprint,
    arc::ArcTrack,
    drawing::Drawing,
    teardrop,
    track::{Track, Via},
    view::{BoardTarget, BoardView},
    zones::Zone,
};
use crate::Project;
use serde::{Serialize, Serializer};
use serde_json::{Map, Value};
use std::{cmp::Ordering, collections::BTreeMap, fmt};
use uuid::Uuid;

pub mod design;

pub mod electrical;

/// Maximum number of detailed changes returned by one comparison. Totals are always complete.
pub const MAX_REPORTED_CHANGES: usize = 256;

/// Compared object kinds. Variant order breaks ID ties between different kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectKind {
    Track,
    Via,
    Drawing,
    Zone,
    Arc,
    Teardrop,
    Placement,
}

/// How a compared object is identified in both revisions. Placements follow every UUID in the
/// report's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ObjectId {
    Uuid(Uuid),
    /// A placement's project counter, written as `footprint-N` like every other command does.
    Placement(u64),
}

impl fmt::Display for ObjectId {
    /// Write the address that commands accept for the object.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Uuid(id) => id.fmt(f),
            Self::Placement(id) => write!(f, "footprint-{id}"),
        }
    }
}

impl Serialize for ObjectId {
    /// Serialize the same text as [`fmt::Display`].
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

/// Counts for the entire comparison, including changes that did not fit in the report.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ChangeCounts {
    pub added: usize,
    pub removed: usize,
    pub changed: usize,
}

/// An authored object's differing top-level property. An omitted side means the property
/// was absent from that record, not a null value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PropertyChange {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<Value>,
}

/// A difference between two authored records. Property maps do not repeat the object's ID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "change", rename_all = "snake_case")]
pub enum Change {
    Added { after: Map<String, Value> },
    Removed { before: Map<String, Value> },
    Changed { properties: BTreeMap<String, PropertyChange> },
}

/// One change identified by the object's ID and kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ObjectChange {
    pub id: ObjectId,
    pub kind: ObjectKind,
    /// A placement's designator: the new one, or the old one if the placement was removed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    #[serde(flatten)]
    pub change: Change,
}

/// Stored board data that has no row of its own in the report. It is compared as a whole, so a
/// difference is named without details instead of being passed over.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardData {
    /// Layers, stackup and board materials.
    Setup,
    Rules,
    MatchingGroups,
    /// Accepted design check findings.
    Waivers,
    PourKeepouts,
    ViaProtection,
    SilkscreenStyle,
    PlacementOrigin,
    /// Placement dimensions, and how they follow a turn.
    PlacementDimensions,
    /// Plane defaults and reference profiles.
    ReferenceIntent,
    AssemblyProfiles,
    /// Nets that exist only on the board.
    BoardNets,
    /// The schematic connections the board last accepted.
    AcceptedConnections,
    RemovalLimit,
    PackageChoices,
    /// The same library footprint revision with different contents.
    FootprintDefinitions,
    /// The layers that drawings use on a board without a layer setup.
    DrawingLayers,
    BoardName,
}

/// A deterministic prefix of the object changes, ordered by ID and then kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BoardDiff {
    pub board: BoardTarget,
    pub counts: ChangeCounts,
    pub truncated: bool,
    pub changes: Vec<ObjectChange>,
    /// Other stored data that differs, without details. Empty when all of it matches.
    pub also_changed: Vec<BoardData>,
}

impl BoardDiff {
    /// Whether the revisions hold the same board: no object change and no other difference.
    pub fn is_empty(&self) -> bool {
        self.counts == ChangeCounts::default() && self.also_changed.is_empty()
    }
}

/// A comparison can fail before giving the caller any report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoardDiffError {
    LimitExceeded,
    MissingBeforeBoard,
    MissingAfterBoard,
    PropertyEncoding,
}

impl fmt::Display for BoardDiffError {
    /// Explain why no report was returned.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LimitExceeded => write!(f, "at most {MAX_REPORTED_CHANGES} detailed changes may be requested"),
            Self::MissingBeforeBoard => f.write_str("the requested board is absent from the before revision"),
            Self::MissingAfterBoard => f.write_str("the requested board is absent from the after revision"),
            Self::PropertyEncoding => f.write_str("could not encode authored board object properties"),
        }
    }
}

impl std::error::Error for BoardDiffError {}

/// Compare immutable revisions of the same explicitly addressed board. The limit caps detailed
/// rows, not counts; zero requests counts only. Neither revision is changed. Tracks, arcs, vias,
/// teardrops, drawings, zone outlines and placements are matched by ID; the retained legacy
/// rectangle uses its drawing identity. There is no geometry or net matching. Other stored board
/// data that differs is named in [`BoardDiff::also_changed`].
/// Refuses limits above [`MAX_REPORTED_CHANGES`] and a target missing from either revision.
pub fn compare(before: &Project, after: &Project, board: BoardTarget, limit: usize) -> Result<BoardDiff, BoardDiffError> {
    if limit > MAX_REPORTED_CHANGES {
        return Err(BoardDiffError::LimitExceeded);
    }
    report(before, after, board, limit)
}

/// [`compare`] with a row for every change, for a view that lists them all. The result grows with
/// the number of changes, so call it off the interface thread.
/// Refuses a target missing from either revision.
pub fn compare_all(before: &Project, after: &Project, board: BoardTarget) -> Result<BoardDiff, BoardDiffError> {
    report(before, after, board, usize::MAX)
}

/// Build the report with at most `limit` detailed rows.
fn report(before: &Project, after: &Project, board: BoardTarget, limit: usize) -> Result<BoardDiff, BoardDiffError> {
    let before = before.board_view(board).ok_or(BoardDiffError::MissingBeforeBoard)?;
    let after = after.board_view(board).ok_or(BoardDiffError::MissingAfterBoard)?;
    let also_changed = other_data(&before.project().board, &after.project().board, before.name() != after.name());
    let legacy_before = before.legacy_outline_drawing();
    let legacy_after = after.legacy_outline_drawing();
    let mut before = objects(before, &legacy_before).peekable();
    let mut after = objects(after, &legacy_after).peekable();
    let mut counts = ChangeCounts::default();
    let mut changes = Vec::new();

    loop {
        let (old, new) = match (before.peek(), after.peek()) {
            (None, None) => break,
            (Some(a), Some(b)) => match a.key().cmp(&b.key()) {
                Ordering::Less => (before.next(), None),
                Ordering::Greater => (None, after.next()),
                Ordering::Equal => (before.next(), after.next()),
            },
            (Some(_), None) => (before.next(), None),
            (None, Some(_)) => (None, after.next()),
        };
        let keep = changes.len() < limit;
        let (object, change) = match (old, new) {
            (None, Some(new)) => {
                counts.added += 1;
                (new, keep.then(|| new.properties().map(|after| Change::Added { after })).transpose()?)
            }
            (Some(old), None) => {
                counts.removed += 1;
                (old, keep.then(|| old.properties().map(|before| Change::Removed { before })).transpose()?)
            }
            (Some(old), Some(new)) if old != new => {
                counts.changed += 1;
                let change = if keep { Some(Change::Changed { properties: changed_properties(old.properties()?, new.properties()?) }) } else { None };
                (new, change)
            }
            _ => continue,
        };
        if let Some(change) = change {
            let (id, kind) = object.key();
            changes.push(ObjectChange { id, kind, reference: object.reference(), change });
        }
    }
    let truncated = counts.added + counts.removed + counts.changed > changes.len();
    Ok(BoardDiff { board, counts, truncated, changes, also_changed })
}

/// Name the stored data without rows that differs, in [`BoardData`] order. Destructures `Board`
/// so that a new field cannot be left out of the comparison by accident. `renamed` says whether the
/// names the two boards show differ.
fn other_data(before: &Board, after: &Board, renamed: bool) -> Vec<BoardData> {
    let Board {
        relations,
        dimension_follow,
        removal_limit,
        reference_intent,
        local_nets,
        pour_keepouts,
        // The caller compares the name each board shows, which an older file leaves out.
        ownership: _,
        baseline,
        assignments,
        drawings,
        setup,
        silkscreen,
        rules,
        placement_origin,
        assembly_profiles,
        via_protection,
        matching_groups,
        waivers,
        definitions,
        // Reported as objects.
        zones: _,
        outline: _,
        tracks: _,
        vias: _,
        arcs: _,
        teardrops: _,
        footprints: _,
        // A file-format marker and an index, which hold no design data of their own.
        pad_override_format: _,
        by_component: _,
    } = before;
    // A definition that exists on one side only came or went with a placement or a choice.
    let definitions_differ = definitions.iter().any(|(key, old)| after.definitions.get(key).is_some_and(|new| new != old));
    // A choice that came or went with its part's placement is part of that row; one made before
    // the part is placed has no row.
    let placed = |board: &Board, component: &u64| board.by_component.contains_key(component);
    let choices_differ =
        assignments.keys().chain(after.assignments.keys()).any(|component| match (assignments.get(component), after.assignments.get(component)) {
            (Some(old), Some(new)) => old != new,
            _ => placed(before, component) == placed(after, component),
        });
    // Converting the older rectangular outline creates the layer list; only two lists can differ.
    let drawing_layers_differ = matches!((drawings, &after.drawings), (Some(old), Some(new)) if old.layers != new.layers);
    [
        (setup != &after.setup, BoardData::Setup),
        (rules != &after.rules, BoardData::Rules),
        (matching_groups != &after.matching_groups, BoardData::MatchingGroups),
        (waivers != &after.waivers, BoardData::Waivers),
        (pour_keepouts != &after.pour_keepouts, BoardData::PourKeepouts),
        (via_protection != &after.via_protection, BoardData::ViaProtection),
        (silkscreen != &after.silkscreen, BoardData::SilkscreenStyle),
        (placement_origin != &after.placement_origin, BoardData::PlacementOrigin),
        (relations != &after.relations || dimension_follow != &after.dimension_follow, BoardData::PlacementDimensions),
        (reference_intent != &after.reference_intent, BoardData::ReferenceIntent),
        (assembly_profiles != &after.assembly_profiles, BoardData::AssemblyProfiles),
        (local_nets != &after.local_nets, BoardData::BoardNets),
        (baseline != &after.baseline, BoardData::AcceptedConnections),
        (removal_limit != &after.removal_limit, BoardData::RemovalLimit),
        (choices_differ, BoardData::PackageChoices),
        (definitions_differ, BoardData::FootprintDefinitions),
        (drawing_layers_differ, BoardData::DrawingLayers),
        (renamed, BoardData::BoardName),
    ]
    .into_iter()
    .filter_map(|(differs, data)| differs.then_some(data))
    .collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Object<'a> {
    Track(&'a Track),
    Via(&'a Via),
    Drawing(&'a Drawing),
    Zone(&'a Zone),
    Arc(&'a ArcTrack),
    Teardrop(&'a teardrop::Record),
    /// A placement with the designator it shows, which can belong to its schematic component.
    Placement(&'a Footprint, Option<&'a str>),
}

impl Object<'_> {
    /// Match by ID within each kind; legacy typed namespaces need not share one ID space.
    fn key(self) -> (ObjectId, ObjectKind) {
        match self {
            Self::Track(track) => (ObjectId::Uuid(track.id), ObjectKind::Track),
            Self::Via(via) => (ObjectId::Uuid(via.id), ObjectKind::Via),
            Self::Drawing(drawing) => (ObjectId::Uuid(drawing.id), ObjectKind::Drawing),
            Self::Zone(zone) => (ObjectId::Uuid(zone.id), ObjectKind::Zone),
            Self::Arc(arc) => (ObjectId::Uuid(arc.id), ObjectKind::Arc),
            Self::Teardrop(record) => (ObjectId::Uuid(record.id), ObjectKind::Teardrop),
            Self::Placement(footprint, _) => (ObjectId::Placement(footprint.id), ObjectKind::Placement),
        }
    }

    /// The designator that names a placement; other kinds have none.
    fn reference(self) -> Option<String> {
        match self {
            Self::Placement(_, reference) => reference.map(str::to_owned),
            _ => None,
        }
    }

    /// Project only the retained authored record, without its identity. A placement also gets its
    /// `reference`, and its component as `component-N`.
    fn properties(self) -> Result<Map<String, Value>, BoardDiffError> {
        let value = match self {
            Self::Track(track) => serde_json::to_value(track),
            Self::Via(via) => serde_json::to_value(via),
            Self::Drawing(drawing) => serde_json::to_value(drawing),
            Self::Zone(zone) => serde_json::to_value(zone),
            Self::Arc(arc) => serde_json::to_value(arc),
            Self::Teardrop(record) => serde_json::to_value(record),
            Self::Placement(footprint, _) => serde_json::to_value(footprint),
        };
        let Ok(Value::Object(mut properties)) = value else { return Err(BoardDiffError::PropertyEncoding) };
        properties.remove("id");
        // Native storage encodes these marks separately from the via and footprint records.
        // Include them here because equality does; an unmarked object has no such property.
        match self {
            Self::Via(via) if !via.test_points.is_empty() => {
                properties.insert("test_point".into(), encode(&via.test_points)?);
            }
            Self::Placement(footprint, reference) => {
                if !footprint.test_points.is_empty() {
                    properties.insert("test_points".into(), encode(&footprint.test_points)?);
                }
                if footprint.component != 0 {
                    properties.insert("component".into(), format!("component-{}", footprint.component).into());
                }
                // The designator replaces the board-only field, which holds the same text.
                properties.remove("board_reference");
                if let Some(reference) = reference {
                    properties.insert("reference".into(), reference.into());
                }
            }
            _ => {}
        }
        Ok(properties)
    }
}

/// Encode one stored value for the report.
fn encode(value: &impl Serialize) -> Result<Value, BoardDiffError> {
    serde_json::to_value(value).map_err(|_| BoardDiffError::PropertyEncoding)
}

/// Merge the board's lists in ID order. Most are stored in that order and only borrowed. A file
/// may hold placements and arcs in another order, so a list of references to those is sorted.
/// Borrow the stored drawing list, or the single projected rectangle for an older board.
fn objects<'a>(view: BoardView<'a>, legacy: &'a Option<Drawing>) -> impl Iterator<Item = Object<'a>> {
    let mut tracks = view.tracks().iter().map(Object::Track).peekable();
    let mut vias = view.vias().iter().map(Object::Via).peekable();
    let drawings = view.project().board.drawings.as_ref().map_or(legacy.as_slice(), |drawings| drawings.items.as_slice());
    let mut drawings = drawings.iter().map(Object::Drawing).peekable();
    let mut zones = view.zones().iter().map(Object::Zone).peekable();
    let mut arcs: Vec<_> = view.arc_tracks().iter().collect();
    arcs.sort_unstable_by_key(|arc| arc.id);
    let mut arcs = arcs.into_iter().map(Object::Arc).peekable();
    let mut teardrops = view.teardrops().iter().map(Object::Teardrop).peekable();
    let mut placements: Vec<_> = view.project().board.footprints().iter().collect();
    placements.sort_unstable_by_key(|footprint| footprint.id);
    let mut placements = placements.into_iter().map(move |footprint| Object::Placement(footprint, footprint.reference_on(view.project()))).peekable();
    std::iter::from_fn(move || {
        let (_, kind) = [tracks.peek(), vias.peek(), drawings.peek(), zones.peek(), arcs.peek(), teardrops.peek(), placements.peek()]
            .into_iter()
            .flatten()
            .map(|object| object.key())
            .min()?;
        match kind {
            ObjectKind::Track => tracks.next(),
            ObjectKind::Via => vias.next(),
            ObjectKind::Drawing => drawings.next(),
            ObjectKind::Zone => zones.next(),
            ObjectKind::Arc => arcs.next(),
            ObjectKind::Teardrop => teardrops.next(),
            ObjectKind::Placement => placements.next(),
        }
    })
}

/// Report only changed properties; keep missing and present values distinguishable in JSON.
fn changed_properties(before: Map<String, Value>, mut after: Map<String, Value>) -> BTreeMap<String, PropertyChange> {
    let mut properties = BTreeMap::new();
    for (name, value) in before {
        let next = after.remove(&name);
        if next.as_ref() != Some(&value) {
            properties.insert(name, PropertyChange { before: Some(value), after: next });
        }
    }
    properties.extend(after.into_iter().map(|(name, value)| (name, PropertyChange { before: None, after: Some(value) })));
    properties
}

#[cfg(test)]
mod tests;
