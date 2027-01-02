//! Findings a designer has reviewed and accepted, saved with the board.
//!
//! A waiver accepts one finding as it was: its kind, the objects it names and how far it was
//! from the limit. It never hides a worse result. When the finding gets worse, its limit
//! changes or an object is gone, the finding counts again and the waiver is reported as stale.

use super::{Kind, ShortNet, Violation};
use crate::{
    CommandError, Session,
    board::{Board, view::BoardView},
    schematic::Point,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};
use uuid::Uuid;

/// Accept one finding of the design check with a reason.
pub const WAIVE_FINDING: &str = "pcb.waive_finding";
/// Remove one waiver, so its finding counts again.
pub const REMOVE_WAIVER: &str = "pcb.remove_waiver";

/// Most waivers one board can hold.
pub const MAX_WAIVERS: usize = 1_000;
/// Longest reason, in characters.
pub const MAX_REASON: usize = 500;
/// Most objects a waived finding can name, and the longest object name.
const MAX_ITEMS: usize = 256;
const MAX_ITEM_LEN: usize = 128;
/// Difference in a measured length or a position that is rounding, not a change.
const TOLERANCE_NM: i64 = 100;

/// What a finding measured and the limit it missed, in nanometres. For `thermal_spokes` both
/// are numbers of spokes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Measure {
    pub value: i64,
    pub limit: i64,
    /// For `parallel_run`, the gap below which the nets count as running side by side. A
    /// waiver stops applying when it changes, as when `limit` does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap_limit: Option<i64>,
    /// For `thermal_spokes`, the zone layer the spokes were counted on. A multi-layer zone
    /// reports a pad once per layer, and a waiver accepts the finding on its own layer only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<Uuid>,
    /// For `edge_clearance`, whether the copper crosses the Board Outline. Both touching the
    /// outline and crossing it measure a gap of zero, so a waiver for contact does not accept a
    /// crossing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub crosses: bool,
}

impl Measure {
    /// Round a measured length; contact and overlap may be negative.
    pub(crate) fn new(value_nm: f64, limit_nm: i64) -> Self {
        Self { value: value_nm.round() as i64, limit: limit_nm, gap_limit: None, layer: None, crosses: false }
    }

    /// How far the value is from the limit, whichever side of it is allowed.
    fn miss(self) -> i64 {
        self.limit.saturating_sub(self.value).saturating_abs()
    }
}

/// One accepted finding and why it was accepted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Waiver {
    pub id: Uuid,
    pub kind: Kind,
    /// The objects the finding names, sorted.
    pub items: Vec<String>,
    /// The accepted value; absent for findings without one, which are matched by position.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measure: Option<Measure>,
    /// Digest of the accepted jumper memberships. Older unbound records stay readable but stale.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub jumper_conflict: Option<[u8; 32]>,
    /// Where the finding was when it was accepted.
    pub at: Point,
    pub reason: String,
}

/// Why a waiver does not apply to the current board.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stale {
    /// The finding misses its limit by more than was accepted.
    Worse,
    /// The finding is measured against another limit.
    LimitChanged,
    /// A finding without a measured value is in another place.
    Moved,
    /// The jumper no longer joins the accepted nets on the same pads.
    NetsChanged,
    /// An object the waiver names is no longer on the board.
    ObjectMissing,
    /// The board no longer has the finding.
    Resolved,
    /// The check was incomplete, so the finding may be missing for that reason.
    NotChecked,
}

/// A finding that does not count, with its waiver.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Waived {
    pub waiver: Uuid,
    pub reason: String,
    pub finding: Violation,
}

/// A waiver that does not apply, and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct StaleWaiver {
    pub status: Stale,
    pub waiver: Waiver,
}

impl Kind {
    /// Whether a finding of this kind can be accepted. Findings that say a check could not be
    /// done, or that the board has no usable outline, hide other findings and cannot. Matching
    /// group findings cannot either: their objects change as the route is tuned, so they are
    /// settled by the routes or the group's own tolerance.
    pub fn can_be_waived(self) -> bool {
        match self {
            Self::ZoneDisconnected
            | Self::ThermalSpokes
            | Self::Short
            | Self::JumperNets
            | Self::SolderMaskBridge
            | Self::Clearance
            | Self::TrackWidth
            | Self::ViaDiameter
            | Self::ViaDrill
            | Self::PlatedDrill
            | Self::PlatedSlotWidth
            | Self::NonPlatedDrill
            | Self::NonPlatedSlotWidth
            | Self::AnnularRing
            | Self::HoleToHole
            | Self::HoleToCopper
            | Self::Unconnected
            | Self::OutsideBoard
            | Self::EdgeClearance
            | Self::CourtyardOverlap
            | Self::SilkscreenClearance
            | Self::MaskSliver
            | Self::ParallelRun
            | Self::DecouplingDistance
            | Self::RuleArea => true,
            Self::ZoneNetUnavailable
            | Self::ZoneFillUnavailable
            | Self::ZoneFabrication
            | Self::NetClassConflict
            | Self::ViaNetUnresolved
            | Self::UnsupportedNetClasses
            | Self::UnsupportedGeometry
            | Self::UnconnectedUnavailable
            | Self::NoOutline
            | Self::AmbiguousOutline
            | Self::SilkscreenUnavailable
            | Self::MaskSliverUnavailable
            | Self::ParallelRunUnavailable
            | Self::DecouplingUnavailable
            | Self::MatchingGroupLength
            | Self::MatchingGroupPairSkew
            | Self::MatchingGroupUnchecked => false,
        }
    }

    /// Whether findings of this kind compare a value with a limit.
    fn is_measured(self) -> bool {
        matches!(
            self,
            Self::ThermalSpokes
                | Self::Clearance
                | Self::TrackWidth
                | Self::ViaDiameter
                | Self::ViaDrill
                | Self::PlatedDrill
                | Self::PlatedSlotWidth
                | Self::NonPlatedDrill
                | Self::NonPlatedSlotWidth
                | Self::AnnularRing
                | Self::HoleToHole
                | Self::HoleToCopper
                | Self::EdgeClearance
                | Self::SilkscreenClearance
                | Self::MaskSliver
                | Self::ParallelRun
                | Self::DecouplingDistance
        )
    }

    /// Whether a finding of this kind says that part of the check could not be done.
    pub fn is_incomplete(self) -> bool {
        matches!(
            self,
            Self::ZoneFillUnavailable
                | Self::NetClassConflict
                | Self::UnsupportedNetClasses
                | Self::UnsupportedGeometry
                | Self::UnconnectedUnavailable
                | Self::NoOutline
                | Self::SilkscreenUnavailable
                | Self::MaskSliverUnavailable
                | Self::ParallelRunUnavailable
                | Self::DecouplingUnavailable
                | Self::MatchingGroupUnchecked
        )
    }

    /// Whether an incomplete finding of this kind leaves a waiver of kind `waived` unproven, so
    /// that a waiver without its finding is reported as not checked rather than resolved. An
    /// unmeasured matching group member leaves only the matching group checks open; every other
    /// incomplete kind conservatively leaves every waiver open. A kind that is not incomplete
    /// leaves none.
    pub(super) fn leaves_unchecked(self, waived: Kind) -> bool {
        match self {
            Self::MatchingGroupUnchecked => {
                matches!(waived, Self::MatchingGroupLength | Self::MatchingGroupPairSkew | Self::MatchingGroupUnchecked)
            }
            _ => self.is_incomplete(),
        }
    }
}

/// Whether one finding can be accepted. A kind with a measured value needs one, or a worse
/// result could not be told from the accepted one; the spacing of zone copper has none.
fn can_be_waived(kind: Kind, measure: Option<Measure>) -> bool {
    kind.can_be_waived() && (measure.is_some() || !kind.is_measured())
}

/// Whether a waiver can store this many object names. A finding that names more, such as a
/// large copper island, cannot be accepted.
fn storable(items: &[String]) -> bool {
    (1..=MAX_ITEMS).contains(&items.len())
}

impl Violation {
    /// Whether `pcb.waive_finding` accepts this finding: a kind that can be waived, with its
    /// measured value when the kind has one, and 1 to the most objects a waiver stores.
    pub fn can_be_waived(&self) -> bool {
        storable(&self.items) && can_be_waived(self.kind, self.measure)
    }
}

/// The objects of a finding in the order waivers compare them.
fn sorted(items: &[String]) -> Vec<String> {
    let mut items = items.to_vec();
    items.sort();
    items
}

/// Bind the full ordered report, not just net labels (which can repeat) or snapshot indices
/// (which can be reused). A renumbering alone can conservatively require fresh approval.
fn jumper_conflict(nets: &[ShortNet]) -> Option<[u8; 32]> {
    use sha2::{Digest, Sha256};
    if nets.len() < 2 || nets.len() > MAX_ITEMS || nets.iter().any(|net| net.pads.is_empty() || net.network.is_none()) {
        return None;
    }
    Some(Sha256::digest(serde_json::to_vec(nets).ok()?).into())
}

impl Waiver {
    /// Whether this waiver is about a finding of `kind` between `items` (sorted) on `layer`,
    /// whatever it measures. Only `thermal_spokes` findings have a layer.
    fn names(&self, kind: Kind, items: &[String], layer: Option<Uuid>) -> bool {
        self.kind == kind && self.items == items && self.measure.and_then(|measure| measure.layer) == layer
    }

    /// Whether the waiver covers the finding as it is now, or why not. A finding that crosses
    /// the Board Outline is worse than an accepted one that only reached it.
    fn covers(&self, finding: &Violation) -> Result<(), Stale> {
        let slack = if self.kind == Kind::ThermalSpokes { 0 } else { TOLERANCE_NM };
        match (self.measure, finding.measure) {
            (Some(accepted), Some(now)) if accepted.limit != now.limit || accepted.gap_limit != now.gap_limit => Err(Stale::LimitChanged),
            // A minimum and maximum can have the same numeric limit and absolute miss.
            (Some(accepted), Some(now))
                if matches!(self.kind, Kind::PlatedDrill | Kind::PlatedSlotWidth | Kind::NonPlatedDrill | Kind::NonPlatedSlotWidth)
                    && accepted.value.cmp(&accepted.limit) != now.value.cmp(&now.limit) =>
            {
                Err(Stale::LimitChanged)
            }
            (Some(accepted), Some(now)) if now.crosses && !accepted.crosses => Err(Stale::Worse),
            (Some(accepted), Some(now)) if now.miss() > accepted.miss().saturating_add(slack) => Err(Stale::Worse),
            (Some(_), Some(_)) => Ok(()),
            (None, None) => {
                let near = |a: i64, b: i64| a.abs_diff(b) <= TOLERANCE_NM as u64;
                if near(self.at.x_nm, finding.at.x_nm) && near(self.at.y_nm, finding.at.y_nm) { Ok(()) } else { Err(Stale::Moved) }
            }
            // Only one of them was measured, so they cannot be compared.
            _ => Err(Stale::Worse),
        }
    }

    /// Check a record's own fields. The objects it names may be gone from the board.
    ///
    /// # Errors
    /// Returns the first field out of range.
    fn validate(&self) -> Result<(), String> {
        if self.id.is_nil() {
            return Err("a waiver needs an ID".into());
        }
        if !can_be_waived(self.kind, self.measure) {
            return Err("this finding cannot be waived".into());
        }
        if self.kind != Kind::JumperNets && self.jumper_conflict.is_some() {
            return Err("only a jumper waiver can name a jumper conflict".into());
        }
        if self.items.is_empty() || self.items.len() > MAX_ITEMS || !self.items.is_sorted() {
            return Err(format!("a waiver needs 1 to {MAX_ITEMS} object names in order"));
        }
        if self.items.iter().any(|item| item.is_empty() || item.len() > MAX_ITEM_LEN || item.chars().any(char::is_control)) {
            return Err("a waiver names an invalid object".into());
        }
        if !crate::wire::valid_point(&self.at) {
            return Err("a waiver's position is outside the board range".into());
        }
        if self.reason.trim() != self.reason
            || self.reason.is_empty()
            || self.reason.chars().count() > MAX_REASON
            || self.reason.chars().any(char::is_control)
        {
            return Err(format!("a waiver needs a reason of 1 to {MAX_REASON} characters on one line"));
        }
        Ok(())
    }
}

/// Validate the saved list: unique IDs in order, within the limit.
pub(crate) fn validate(waivers: &[Waiver]) -> Result<(), String> {
    if waivers.len() > MAX_WAIVERS {
        return Err(format!("a board can hold at most {MAX_WAIVERS} waivers"));
    }
    if !waivers.is_sorted_by(|a, b| a.id < b.id) {
        return Err("waivers need unique IDs in order".into());
    }
    waivers.iter().try_for_each(Waiver::validate)
}

/// Applies the board's waivers while a check streams its findings. Each waiver covers at most
/// one finding, so a second finding between the same objects still counts.
#[derive(Default)]
pub(super) struct Applied {
    open: Vec<(Waiver, Option<Stale>)>,
    waived: Vec<Waived>,
}

impl Applied {
    pub(super) fn new(view: BoardView<'_>) -> Self {
        Self { open: view.project().board.waivers.iter().map(|waiver| (waiver.clone(), None)).collect(), waived: Vec::new() }
    }

    /// Whether any open waiver targets one of `kinds`. When false, a parallel phase that emits
    /// only those kinds cannot match or mark any waiver stale.
    pub(super) fn has_any(&self, kinds: &[Kind]) -> bool {
        self.open.iter().any(|(waiver, _)| kinds.contains(&waiver.kind))
    }

    /// Take the finding when a waiver covers it, else return it to be counted. A waiver about
    /// the same objects that does not cover it remembers why. Of several covering waivers the
    /// one that accepted the smallest miss is used, so a more lenient one stays for a worse
    /// finding between the same objects; on a tie the first in ID order is used.
    pub(super) fn take(&mut self, finding: Violation) -> Option<Violation> {
        if self.open.is_empty() || !finding.can_be_waived() {
            return Some(finding);
        }
        let items = sorted(&finding.items);
        let layer = finding.measure.and_then(|measure| measure.layer);
        // Several waivers can name these pads. Compute their common comparison key once.
        let conflict = std::cell::OnceCell::new();
        let mut covering: Option<(usize, i64)> = None;
        for (index, (waiver, stale)) in self.open.iter_mut().enumerate().filter(|(_, (waiver, _))| waiver.names(finding.kind, &items, layer)) {
            if finding.kind == Kind::JumperNets
                && (waiver.jumper_conflict.is_none() || waiver.jumper_conflict != *conflict.get_or_init(|| jumper_conflict(&finding.nets)))
            {
                *stale = Some(Stale::NetsChanged);
                continue;
            }
            match waiver.covers(&finding) {
                Ok(()) => {
                    let miss = waiver.measure.map_or(0, Measure::miss);
                    if covering.is_none_or(|(_, least)| miss < least) {
                        covering = Some((index, miss));
                    }
                }
                Err(reason) => *stale = Some(stale.map_or(reason, |known| known.min(reason))),
            }
        }
        let covering = covering.map(|(index, _)| index);
        let Some(index) = covering else { return Some(finding) };
        let (waiver, _) = self.open.remove(index);
        self.waived.push(Waived { waiver: waiver.id, reason: waiver.reason, finding });
        None
    }

    /// The covered findings in report order, and the waivers left without one. `incomplete`
    /// lists the kinds of the check's findings that say part of it could not be done, and
    /// `partial` marks a live check that skipped unselected rule groups. An unmatched waiver
    /// without a more specific mismatch becomes [`Stale::ObjectMissing`] if any of its objects
    /// is gone, [`Stale::NotChecked`] when `partial` is true or an entry in `incomplete` leaves
    /// its kind unproven ([`Kind::leaves_unchecked`]), and [`Stale::Resolved`] otherwise.
    pub(super) fn finish(mut self, view: BoardView<'_>, incomplete: &[Kind], partial: bool) -> (Vec<Waived>, Vec<StaleWaiver>) {
        self.waived.sort_by(|a, b| {
            let key = |waived: &Waived| (waived.finding.kind, waived.finding.at.x_nm, waived.finding.at.y_nm, waived.waiver);
            key(a).cmp(&key(b))
        });
        let objects = (!self.open.is_empty()).then(|| Objects::new(view));
        let stale = self
            .open
            .into_iter()
            .map(|(waiver, known)| {
                let gone = || objects.as_ref().is_some_and(|objects| waiver.items.iter().any(|item| !objects.has(item)));
                let status = known.unwrap_or_else(|| {
                    if gone() {
                        Stale::ObjectMissing
                    } else if partial || incomplete.iter().any(|kind| kind.leaves_unchecked(waiver.kind)) {
                        Stale::NotChecked
                    } else {
                        Stale::Resolved
                    }
                });
                StaleWaiver { status, waiver }
            })
            .collect();
        (self.waived, stale)
    }
}

/// The identities findings can name on one board.
struct Objects<'a> {
    board: &'a Board,
    ids: BTreeSet<Uuid>,
}

impl<'a> Objects<'a> {
    fn new(view: BoardView<'a>) -> Self {
        let board = &view.project().board;
        let ids = (board.tracks.iter().map(|track| track.id))
            .chain(board.vias.iter().map(|via| via.id))
            .chain(board.arcs.iter().map(|arc| arc.id))
            .chain(board.zones.iter().map(|zone| zone.id))
            .chain(view.drawings().iter().map(|drawing| drawing.id))
            .collect();
        Self { board, ids }
    }

    /// Whether the board still has this object. A footprint's pad, numbered hole (`npth:K`) or
    /// slot (`np_slot:K`, `slot:K`) must still be in its definition; K counts from 1. A name of
    /// another form, or a footprint whose definition is not loaded, is taken as present.
    fn has(&self, item: &str) -> bool {
        if let Ok(id) = Uuid::parse_str(item) {
            return self.ids.contains(&id);
        }
        let Some((id, part)) = item.strip_prefix("footprint-").map(|rest| rest.split_once(':').unwrap_or((rest, ""))) else { return true };
        let Some(footprint) = id.parse().ok().and_then(|id: u64| self.board.footprints().iter().find(|footprint| footprint.id == id)) else {
            return false;
        };
        if part.is_empty() {
            return true;
        }
        let Some(definition) = self.board.definition_for(footprint) else { return true };
        let indexed = |count: usize, index: &str| index.parse::<usize>().is_ok_and(|index| (1..=count).contains(&index));
        match part.split_once(':') {
            Some(("npth", index)) => indexed(definition.non_plated_holes.len(), index),
            Some(("np_slot" | "slot", index)) => indexed(definition.mechanical_slots.len(), index),
            Some(_) => true,
            None => definition.pads.iter().any(|pad| pad.number == part),
        }
    }
}

/// A finding as a design check lists it. Only jumper waivers need its net memberships.
#[derive(Deserialize)]
struct Finding {
    kind: Kind,
    items: Vec<String>,
    at: Point,
    #[serde(default)]
    nets: Vec<ShortNet>,
    #[serde(default)]
    measure: Option<Measure>,
}

/// The accepted `finding` parameter: one entry of a report's `violations`, passed back whole.
pub(crate) fn finding_schema() -> Value {
    let length = json!({"type":"integer"});
    let uuid = json!({"type":"string","format":"uuid"});
    let kinds: Vec<_> = Kind::ALL.iter().filter(|kind| kind.can_be_waived()).collect();
    json!({"type":"object","required":["kind","items","at"],"additionalProperties":true,
        "description":"One entry of the violations list of pcb.check_design, unchanged",
        "properties":{
            "kind":{"enum":kinds},
            "items":{"type":"array","minItems":1,"maxItems":MAX_ITEMS,"items":{"type":"string","minLength":1,"maxLength":MAX_ITEM_LEN}},
            "at":{"type":"object","required":["x_nm","y_nm"],"additionalProperties":false,"properties":{"x_nm":length,"y_nm":length}},
            "measure":{"type":"object","required":["value","limit"],"additionalProperties":false,"properties":{"value":length,"limit":length,"gap_limit":length,"layer":uuid,"crosses":{"type":"boolean"}}}
    }})
}

/// Whether a value has the shape [`finding_schema`] describes.
pub(crate) fn valid_finding(value: &Value) -> bool {
    value.is_object()
        && serde_json::from_value::<Finding>(value.clone()).is_ok_and(|finding| {
            can_be_waived(finding.kind, finding.measure)
                && storable(&finding.items)
                && (finding.kind != Kind::JumperNets || jumper_conflict(&finding.nets).is_some())
        })
}

impl Session {
    /// Accept one finding in one undo step. The finding comes from a report, so the check is
    /// not run again; a finding the board does not have shows up as a stale waiver. Each waiver
    /// covers one finding. `replaces` names an earlier waiver to remove in the same step, to
    /// change a reason or to accept a finding again after it changed.
    ///
    /// # Errors
    /// Refuses a stale revision, a kind that cannot be waived, an object that is not on the
    /// board, an empty or too long reason, an unknown `replaces` and a full list.
    pub(crate) fn waive_finding(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::NotFound("unknown board target".into()))?;
        let invalid = |message: String| CommandError::InvalidParams(message);
        let finding: Finding =
            serde_json::from_value(params.get("finding").cloned().unwrap_or(Value::Null)).map_err(|error| invalid(format!("finding: {error}")))?;
        let objects = Objects::new(view);
        if let Some(missing) = finding.items.iter().find(|item| !objects.has(item)) {
            return Err(CommandError::NotFound(format!("The board has no {missing}. Run the design check again.")));
        }
        let mut waivers = project.board.waivers.as_ref().clone();
        if let Some(replaced) = params.get("replaces") {
            let id = waiver_id(replaced)?;
            let index = waivers.binary_search_by_key(&id, |waiver| waiver.id).map_err(|_| unknown(id))?;
            waivers.remove(index);
        }
        let reason = params.get("reason").and_then(Value::as_str).unwrap_or_default().trim().to_owned();
        let items = sorted(&finding.items);
        let id = crate::fresh_id()?;
        let index = waivers.binary_search_by_key(&id, |waiver| waiver.id).unwrap_or_else(|index| index);
        let jumper_conflict = if finding.kind == Kind::JumperNets {
            Some(jumper_conflict(&finding.nets).ok_or_else(|| invalid("a jumper waiver needs the reported networks and pads".into()))?)
        } else {
            None
        };
        waivers.insert(index, Waiver { id, kind: finding.kind, items, measure: finding.measure, jumper_conflict, at: finding.at, reason });
        validate(&waivers).map_err(invalid)?;
        self.replace_waivers(waivers)
    }

    /// Remove one waiver in one undo step. Refuses a stale revision and an unknown waiver.
    pub(crate) fn remove_waiver(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let id = waiver_id(params.get("waiver").unwrap_or(&Value::Null))?;
        let mut waivers = project.board.waivers.as_ref().clone();
        let index = waivers.binary_search_by_key(&id, |waiver| waiver.id).map_err(|_| unknown(id))?;
        waivers.remove(index);
        self.replace_waivers(waivers)
    }

    /// Publish `waivers` as the board's list. An unchanged list returns without a new revision
    /// or undo step; a changed one goes through `self.change`, which adds one undo step
    /// and advances the revision.
    fn replace_waivers(&mut self, waivers: Vec<Waiver>) -> Result<(), CommandError> {
        let project = self.open_project()?;
        if *project.board.waivers == waivers {
            return Ok(());
        }
        let mut next = project.clone();
        Arc::make_mut(&mut next.board).waivers = Arc::new(waivers);
        self.change(next)
    }
}

fn unknown(id: Uuid) -> CommandError {
    CommandError::NotFound(format!("The board has no waiver {id}."))
}

/// Read a waiver ID parameter.
fn waiver_id(value: &Value) -> Result<Uuid, CommandError> {
    value.as_str().and_then(|text| Uuid::parse_str(text).ok()).ok_or_else(|| CommandError::InvalidParams("a waiver is named by its UUID".into()))
}

#[cfg(test)]
mod tests;
