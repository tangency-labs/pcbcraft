//! Board-local placement dimensions. A reference row only measures; a driving row places its
//! second pick through its edit command (see `driving`). A native move or turn keeps driving
//! rows and edge-to-edge rows by moving the connected parts with it (see `follow`); a canvas drag
//! moves the whole connected group. Nothing is re-solved on any other edit. The board setting
//! [`Follow`] chooses how a turn keeps the dimensions.

pub(super) mod advisory;
mod catalog;
pub(crate) mod commands;
mod driving;
mod follow;
pub(crate) mod islands;
mod keep_layout;
#[cfg(test)]
pub(crate) mod probes;
mod transaction;
mod wire;

pub(crate) use follow::follow;
pub(crate) use transaction::{
    Base, Choice, Disclosure, Prepared, RelationInput, RelationStage, ReviewSlot, certify, choices, reason, verify_final_with_contacts,
};

use crate::schematic::{MAX_CENTER_NM, PinNumber, Point};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use uuid::Uuid;

pub(crate) const MAX_RELATIONS: usize = 2048;
// Two rotations, a bounded local center and two half dimensions fit well inside this envelope.
const MAX_WITNESS_NM: i64 = MAX_CENTER_NM + 4 * super::definition::MAX_OFFSET_NM;
/// The farthest two witnesses can lie apart across a slanted edge: the diagonal of the witness
/// envelope, `2 * sqrt(2) * MAX_WITNESS_NM`, rounded up. Axis distances and driving values keep
/// `2 * MAX_WITNESS_NM`.
const MAX_PERPENDICULAR_NM: i64 = 3 * MAX_WITNESS_NM;

/// How a native turn keeps the board's placement dimensions, a board setting. Saved only when
/// it keeps the layout, so boards with the default keep their bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Follow {
    /// Move the fewest parts: edge-to-edge partners turn, driven parts slide along their axes.
    #[default]
    LeastMovement,
    /// Turn the dimension-connected group rigidly with its driving dimensions at quarter turns.
    KeepLayout,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Relations {
    #[serde(deserialize_with = "wire::objects")]
    pub(crate) relations: Vec<Relation>,
}

impl Relations {
    /// Decode the whole stored envelope as an object before validating its records.
    pub(crate) fn decode_json(raw: &str) -> serde_json::Result<Self> {
        serde_json::from_str::<wire::Object<Self>>(raw).map(|wire::Object(value)| value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Relation {
    id: Uuid,
    kind: Kind,
    #[serde(deserialize_with = "wire::pair")]
    refs: [Reference; 2],
    datum: u8,
    #[serde(default, deserialize_with = "super::reference::present", skip_serializing_if = "Option::is_none")]
    value: Option<i64>,
    #[serde(default, deserialize_with = "super::reference::present", skip_serializing_if = "Option::is_none")]
    side: Option<i8>,
    driving: bool,
    suppressed: bool,
    #[serde(deserialize_with = "wire::object")]
    state: State,
    #[serde(default, deserialize_with = "wire::present_object", skip_serializing_if = "Option::is_none")]
    label: Option<Point>,
    // An ordered, board-space display record; never passed to resolution or measure.
    #[serde(deserialize_with = "wire::pair")]
    last_resolved: [Witness; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum State {
    Ok {},
    Lost { since_revision: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Horizontal,
    Vertical,
    Aligned,
    PointEdge,
    Gap,
    AlignH,
    AlignV,
}

/// Native pinned address, with the explicit built-in legacy marker as the only library-free case.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Definition {
    #[serde(default, deserialize_with = "super::reference::present", skip_serializing_if = "Option::is_none")]
    library: Option<String>,
    id: String,
    revision: u32,
}

/// A closed tag with only the payload belonging to that tag. Footprint tags always bind a definition.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "tag", deny_unknown_fields)]
enum Reference {
    #[serde(rename = "board.origin")]
    BoardOrigin {},
    #[serde(rename = "fp.origin")]
    Origin {
        fp: u64,
        #[serde(deserialize_with = "wire::object")]
        def: Definition,
    },
    #[serde(rename = "pad.center")]
    PadCenter {
        fp: u64,
        #[serde(deserialize_with = "wire::object")]
        def: Definition,
        pad: String,
    },
    #[serde(rename = "pad.corner")]
    PadCorner {
        fp: u64,
        #[serde(deserialize_with = "wire::object")]
        def: Definition,
        pad: String,
        corner: Corner,
    },
    #[serde(rename = "pad.edge")]
    PadEdge {
        fp: u64,
        #[serde(deserialize_with = "wire::object")]
        def: Definition,
        pad: String,
        side: Side,
    },
    #[serde(rename = "courtyard.edge")]
    CourtyardEdge {
        fp: u64,
        #[serde(deserialize_with = "wire::object")]
        def: Definition,
        rect: usize,
        side: Side,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Corner {
    Ll,
    Lr,
    Ur,
    Ul,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Witness {
    Point {
        #[serde(deserialize_with = "wire::object")]
        at: Point,
    },
    Segment {
        #[serde(deserialize_with = "wire::object")]
        a: Point,
        #[serde(deserialize_with = "wire::object")]
        b: Point,
    },
}

/// Check the coordinate envelope without signed overflow, even for malformed input.
fn bounded(point: Point, max: i64) -> bool {
    (-max..=max).contains(&point.x_nm) && (-max..=max).contains(&point.y_nm)
}

impl Witness {
    /// Display storage has a fixed arity, a native coordinate envelope and nondegenerate edges.
    fn valid_for(self, reference: &Reference) -> bool {
        match self {
            Self::Point { at } => !reference.is_edge() && bounded(at, MAX_WITNESS_NM),
            Self::Segment { a, b } => reference.is_edge() && bounded(a, MAX_WITNESS_NM) && bounded(b, MAX_WITNESS_NM) && a != b,
        }
    }

    /// An edge on neither board axis; a board that stores one needs its own board format.
    fn slanted(self) -> bool {
        matches!(self, Self::Segment { a, b } if a.x_nm != b.x_nm && a.y_nm != b.y_nm)
    }
}

impl Reference {
    /// Native placement body or `None` for the board datum.
    fn footprint(&self) -> Option<(u64, &Definition)> {
        match self {
            Self::BoardOrigin {} => None,
            Self::Origin { fp, def }
            | Self::PadCenter { fp, def, .. }
            | Self::PadCorner { fp, def, .. }
            | Self::PadEdge { fp, def, .. }
            | Self::CourtyardEdge { fp, def, .. } => Some((*fp, def)),
        }
    }

    /// Read the exact pad number; non-pad references have no electrical land identity.
    fn pad(&self) -> Option<&str> {
        match self {
            Self::PadCenter { pad, .. } | Self::PadCorner { pad, .. } | Self::PadEdge { pad, .. } => Some(pad),
            _ => None,
        }
    }

    /// Only straight offered edges are segment witnesses.
    fn is_edge(&self) -> bool {
        matches!(self, Self::PadEdge { .. } | Self::CourtyardEdge { .. })
    }

    /// Check payload invariants independent of whether the native placement still exists.
    fn valid(&self) -> bool {
        self.footprint().is_none_or(|(fp, def)| {
            (1..=crate::MAX_OBJECT_ID).contains(&fp)
                && def.revision != 0
                && super::definition::valid_id(&def.id)
                && def.library.as_ref().map_or_else(
                    || def.id == super::FOOTPRINT_DEFINITION && def.revision == super::FOOTPRINT_REVISION,
                    |library| super::definition::valid_id(library),
                )
        }) && self.pad().is_none_or(|pad| PinNumber::new(pad).is_some())
            && !matches!(self, Self::CourtyardEdge { rect, .. } if *rect >= 64)
    }
}

impl Kind {
    /// V1 requires an ordered pair from distinct bodies, with a board origin only as first pick.
    fn accepts(self, refs: &[Reference; 2]) -> bool {
        self.refusal(refs).is_none()
    }

    /// Why V1 refuses an ordered pair, in words that say what to pick instead: both picks on
    /// one body, the board origin as second pick, or features the kind does not take. `None`
    /// when the pair is accepted.
    fn refusal(self, [a, b]: &[Reference; 2]) -> Option<&'static str> {
        let Some((second, _)) = b.footprint() else {
            return Some("The board origin can only be the first pick. Pick the origin first, then a feature of a part.");
        };
        if a.footprint().is_some_and(|(first, _)| first == second) {
            return Some("Both picks are on the same part. Pick a feature of a different part.");
        }
        let edges = u8::from(a.is_edge()) + u8::from(b.is_edge());
        match self {
            Self::Gap if edges != 2 => Some("An edge-to-edge dimension takes two edges."),
            Self::PointEdge if edges != 1 => Some("A point-to-edge dimension takes one point and one edge."),
            Self::Gap | Self::PointEdge => None,
            _ if edges != 0 => Some("This dimension takes two points: a part origin, pad center or pad corner."),
            _ => None,
        }
    }
}

impl Relations {
    /// Normalize only references to a matching placed pin whose new namespace is proved by
    /// the native migration plan. Latched display history is not a live binding; leave it intact.
    pub(super) fn migrate_library_addresses(&mut self, board: &super::Board, replacements: &crate::library::compatibility::migration::Replacements) {
        for reference in self.relations.iter_mut().filter(|row| matches!(row.state, State::Ok {})).flat_map(|row| &mut row.refs) {
            let (fp, def) = match reference {
                Reference::BoardOrigin {} => continue,
                Reference::Origin { fp, def }
                | Reference::PadCenter { fp, def, .. }
                | Reference::PadCorner { fp, def, .. }
                | Reference::PadEdge { fp, def, .. }
                | Reference::CourtyardEdge { fp, def, .. } => (*fp, def),
            };
            if let Some(key) = catalog::footprint(board, fp).and_then(super::Footprint::key)
                && def.library.as_ref() == Some(&key.0)
                && def.id == key.1
                && def.revision == key.2
                && let Some(library) = replacements.footprint_library(&key)
            {
                def.library = Some(library.into());
            }
        }
    }

    /// Count each omitted authored row once if the board selection carries a named footprint
    /// or a native Outline drawing that supplies the board-origin pick. Includes lost/suppressed
    /// rows without resolving them; the counter is bounded by the persisted relation cap.
    pub(super) fn omitted_by_copy(&self, footprints: &BTreeSet<String>, carries_outline_datum: bool) -> usize {
        self.relations
            .iter()
            .filter(|row| {
                row.refs
                    .iter()
                    .any(|reference| reference.footprint().map_or(carries_outline_datum, |(fp, _)| footprints.contains(&format!("footprint-{fp}"))))
            })
            .count()
    }

    /// Whether any row, in any state, names a footprint placed on `board`. Island verification
    /// checks only final islands holding a land of a named footprint, so a board whose rows name
    /// only footprints that no longer exist has nothing for it to check.
    pub(crate) fn names_a_footprint_on(&self, board: &super::Board) -> bool {
        self.relations.iter().flat_map(|row| &row.refs).filter_map(Reference::footprint).any(|(fp, _)| catalog::footprint(board, fp).is_some())
    }

    /// Whether any row is driving; such a board needs its own board format.
    pub(crate) fn has_driving(&self) -> bool {
        self.relations.iter().any(|row| row.driving)
    }

    /// Whether any row, in any state, stores a slanted edge witness; such a board needs its own
    /// board format.
    pub(crate) fn has_slanted(&self) -> bool {
        self.relations.iter().flat_map(|row| row.last_resolved).any(Witness::slanted)
    }

    /// Strict F1 ingestion: validate saved rows structurally without resolving or settling.
    /// Driving rows must be axis kinds, one per placement axis, without a loop.
    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.relations.is_empty() || self.relations.len() > MAX_RELATIONS {
            return Err(format!("expected 1 through {MAX_RELATIONS} board relations"));
        }
        driving::validate(&self.relations)?;
        let mut ids = BTreeSet::new();
        for row in &self.relations {
            if row.id.is_nil()
                || !ids.insert(row.id)
                || row.datum != 0
                || !row.kind.accepts(&row.refs)
                || row.refs.iter().any(|r| !r.valid())
                || row.label.is_some_and(|p| !bounded(p, MAX_CENTER_NM))
                || !row.last_resolved.into_iter().zip(&row.refs).all(|(w, r)| w.valid_for(r))
                || (row.kind == Kind::Gap && !catalog::parallel(row.last_resolved[0], row.last_resolved[1]))
                || matches!(row.state, State::Lost { since_revision: 0 })
            {
                return Err("invalid board relation identity, picks, datum, label, state or display witness".into());
            }
            // A kept literal outlives the turn that made it, so the cap follows the kind, not the latest witnesses.
            let limit = if matches!(row.kind, Kind::PointEdge | Kind::Gap) { MAX_PERPENDICULAR_NM } else { 2 * MAX_WITNESS_NM };
            let valid_value = match row.kind {
                Kind::AlignH | Kind::AlignV | Kind::Aligned => row.value.is_none() && row.side.is_none(),
                _ => row.value.is_some_and(|v| (1..=limit).contains(&v)) && matches!(row.side, Some(-1 | 1)),
            };
            if !valid_value {
                return Err("invalid board relation literal or side".into());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod capacity_tests;
#[cfg(test)]
mod catalog_tests;
#[cfg(test)]
mod driving_tests;
#[cfg(test)]
mod eco_tests;
#[cfg(test)]
mod follow_tests;
#[cfg(test)]
mod keep_layout_tests;
#[cfg(test)]
mod locality_tests;
#[cfg(test)]
mod slanted_tests;
#[cfg(test)]
pub(crate) mod tests;
