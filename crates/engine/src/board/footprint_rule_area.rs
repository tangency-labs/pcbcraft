//! Footprint-owned copper restrictions resolved in the placed footprint's coordinate frame.

use super::{
    clearance::ObjectKind,
    definition::{MAX_OFFSET_NM, valid_id},
    padstack::{CopperSelector, copper_order},
    view::BoardView,
    zones::{self, PourKeepout},
};
use crate::schematic::Point;
use serde::{Deserialize, Serialize};
use std::{
    cell::OnceCell,
    collections::{BTreeMap, BTreeSet},
};

pub const MAX_AREAS: usize = 128;

/// A reusable rule area with physical copper selectors relative to its mounting side.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuleArea {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "crate::persistence::present")]
    pub name: Option<String>,
    pub boundary: Vec<Point>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub holes: Vec<Vec<Point>>,
    pub layers: Vec<CopperSelector>,
    pub disallow: Vec<Restriction>,
    /// Pads of this footprint whose nets may put copper in the area. Each placement resolves
    /// them to the nets its own pads are on; a pad without a net allows nothing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow_pad_nets: Vec<String>,
}

impl RuleArea {
    /// Borrow the exterior followed by its enclosed openings.
    pub fn rings(&self) -> impl Iterator<Item = &[Point]> {
        std::iter::once(self.boundary.as_slice()).chain(self.holes.iter().map(Vec::as_slice))
    }
}

/// Copper exclusion evaluated by the native zone geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Restriction {
    Pours,
    Tracks,
    Vias,
    Pads,
    Footprints,
}

/// Check a footprint's local rule areas: the count and point totals, distinct valid IDs, names,
/// restrictions, layers, offsets within the footprint range, and simple rings. Rings follow
/// the simple-polygon rules of [`zones::projected_material`] but not the 1 µm² minimum of
/// stored board zones, so a saved footprint revision that met the earlier rules still opens.
///
/// # Errors
///
/// Names the geometry limit, the invalid area, or the ring rule a boundary or hole breaks.
pub(crate) fn validate(areas: &[RuleArea]) -> Result<(), String> {
    let mut ids = BTreeSet::new();
    if areas.len() > MAX_AREAS || areas.iter().map(point_count).sum::<usize>() > zones::MAX_TOTAL_POINTS {
        return Err("Footprint rule areas exceed the geometry limit.".into());
    }
    for area in areas {
        if !valid_id(&area.id)
            || !ids.insert(&area.id)
            || area
                .name
                .as_ref()
                .is_some_and(|name| name.trim() != name || name.is_empty() || name.chars().count() > 128 || name.chars().any(char::is_control))
            || area.disallow.is_empty()
            || area.disallow.iter().collect::<BTreeSet<_>>().len() != area.disallow.len()
            || area.layers.is_empty()
            || area.layers.len() > 64
            || area.layers.iter().copied().collect::<BTreeSet<_>>().len() != area.layers.len()
            || area.layers.iter().any(|layer| matches!(layer, CopperSelector::Inner { index: 0 | 63.. }))
            || area
                .boundary
                .iter()
                .chain(area.holes.iter().flatten())
                .any(|point| point.x_nm.unsigned_abs() > MAX_OFFSET_NM as u64 || point.y_nm.unsigned_abs() > MAX_OFFSET_NM as u64)
        {
            return Err(format!("Invalid footprint rule area {:?}.", area.id));
        }
        // Footprint-local rings keep the simple-polygon rules without the zone minimum area, so a
        // saved footprint revision that met them still opens.
        zones::projected_material(&area.boundary, &area.holes)?;
    }
    Ok(())
}

/// Check the pads each area names in `allow_pad_nets` against the footprint's `pads`: distinct
/// existing pads, on an area that forbids some copper. A footprint restriction has no net, so
/// an exception on an area with only that one would have no effect.
///
/// # Errors
///
/// Names the area and the pad, or the missing copper restriction.
pub(crate) fn validate_pad_nets(areas: &[RuleArea], pads: &BTreeSet<&str>) -> Result<(), String> {
    for area in areas.iter().filter(|area| !area.allow_pad_nets.is_empty()) {
        let mut seen = BTreeSet::new();
        for pad in &area.allow_pad_nets {
            if !pads.contains(pad.as_str()) {
                return Err(format!("Rule area {} allows the net of pad {pad:?}, which the footprint does not have.", area.id));
            }
            if !seen.insert(pad) {
                return Err(format!("Rule area {} names pad {pad} twice in allow_pad_nets.", area.id));
            }
        }
        if area.disallow.iter().all(|rule| *rule == Restriction::Footprints) {
            return Err(format!("Rule area {} allows pad nets but forbids no copper.", area.id));
        }
    }
    Ok(())
}

/// The pads of an exception in words, such as `the nets of pads S1, S2`. A long list is cut.
fn pad_nets_text(pads: &[String]) -> Option<String> {
    const LISTED: usize = 4;
    match pads {
        [] => None,
        [pad] => Some(format!("the net of pad {pad}")),
        pads if pads.len() <= LISTED => Some(format!("the nets of pads {}", pads.join(", "))),
        pads => Some(format!("the nets of pads {} and {} more", pads[..LISTED].join(", "), pads.len() - LISTED)),
    }
}

pub(crate) fn point_count(area: &RuleArea) -> usize {
    area.rings().map(<[Point]>::len).sum()
}

/// Check reusable selectors without projecting or building geometry.
pub(crate) fn compatible(areas: &[RuleArea], order: &[uuid::Uuid], bottom: bool) -> bool {
    areas.iter().flat_map(|area| &area.layers).all(|selector| selector.resolve(order, bottom).is_some())
}

/// Validate all saved placements without consulting unused library definitions.
pub(crate) fn validate_board(board: &super::Board) -> Result<(), String> {
    if !board.definitions.values().any(|definition| !definition.rule_areas.is_empty()) {
        return Ok(());
    }
    let order = board.setup.as_ref().map(copper_order).unwrap_or_default();
    for footprint in board.footprints() {
        validate_placement(board, footprint, &order)?;
    }
    Ok(())
}

pub(crate) fn validate_placement(board: &super::Board, footprint: &super::Footprint, order: &[uuid::Uuid]) -> Result<(), String> {
    if let Some(definition) = board.definition_for(footprint)
        && !compatible(&definition.rule_areas, order, footprint.bottom)
    {
        return Err(format!("Footprint {} rule areas require a compatible copper stackup.", footprint.id));
    }
    Ok(())
}

/// The name a placed area carries in keepout geometry and in messages.
fn placed_name(footprint: &super::Footprint, area: &RuleArea) -> String {
    format!("Footprint {} rule area {}", footprint.id, area.name.as_deref().unwrap_or(&area.id))
}

/// Refuse a placement whose turned rule areas are no longer valid rings once each vertex is
/// rounded to a whole nanometre.
///
/// A quarter turn is exact and a move shifts every vertex alike, so only a footprint that is
/// new, turned, flipped or given other rule areas since `before` is checked. A placement that
/// `before` already holds is left alone: a board saved without this check still opens, takes
/// other edits and can be repaired by turning the footprint.
///
/// # Errors
///
/// Names the footprint, the area, the angle and the side, with the ring rule that failed.
pub(crate) fn refuse_collapsed_placements(before: &super::Board, after: &super::Board) -> Result<(), String> {
    // Most edits keep the placement order, so the index by ID is built only when it is needed.
    let mut by_id: Option<BTreeMap<u64, &super::Footprint>> = None;
    for (index, footprint) in after.footprints().iter().enumerate().filter(|(_, footprint)| !footprint.rotation.is_multiple_of(90)) {
        let Some(definition) = after.definition_for(footprint).filter(|definition| !definition.rule_areas.is_empty()) else { continue };
        let earlier = before.footprints().get(index).filter(|earlier| earlier.id == footprint.id).or_else(|| {
            by_id.get_or_insert_with(|| before.footprints().iter().map(|earlier| (earlier.id, earlier)).collect()).get(&footprint.id).copied()
        });
        if earlier.is_some_and(|earlier| {
            earlier.rotation == footprint.rotation
                && earlier.bottom == footprint.bottom
                && before.definition_for(earlier).is_some_and(|earlier| earlier.rule_areas == definition.rule_areas)
        }) {
            continue;
        }
        let project = |ring: &[Point]| ring.iter().map(|point| footprint.point(*point)).collect::<Vec<_>>();
        for area in &definition.rule_areas {
            let holes: Vec<_> = area.holes.iter().map(|ring| project(ring)).collect();
            zones::projected_material(&project(&area.boundary), &holes).map_err(|why| {
                let side = if footprint.bottom { "back" } else { "front" };
                let name = placed_name(footprint, area);
                format!(
                    "{name} cannot be placed at {} degrees on the {side}: its turned outline is not valid after rounding to whole nanometres ({why})",
                    footprint.rotation
                )
            })?;
        }
    }
    Ok(())
}

/// Keep authored selectors bound to the same physical layers through a stackup edit.
pub(super) fn validate_topology_change(
    board: &super::Board,
    before: &super::setup::BoardSetup,
    after: &super::setup::BoardSetup,
) -> Result<(), String> {
    let (old, new) = (copper_order(before), copper_order(after));
    if old == new {
        return Ok(());
    }
    for footprint in board.footprints() {
        if let Some(definition) = board.definition_for(footprint)
            && definition
                .rule_areas
                .iter()
                .flat_map(|area| &area.layers)
                .any(|selector| selector.resolve(&old, footprint.bottom) != selector.resolve(&new, footprint.bottom))
        {
            return Err(format!("The stackup change would move a footprint {} rule area to a different layer.", footprint.id));
        }
    }
    Ok(())
}

/// Resolve each footprint's own exclusions on the board where it is placed.
pub(super) fn placed(view: BoardView<'_>, includes: impl Fn(&RuleArea) -> bool) -> Result<Vec<PlacedArea>, String> {
    let board = &view.project().board;
    if !board.definitions.values().any(|definition| !definition.rule_areas.is_empty()) {
        return Ok(Vec::new());
    }
    let order = board.setup.as_ref().map(copper_order).unwrap_or_default();
    let excepted = |footprint: &&super::Footprint| {
        board
            .definition_for(footprint)
            .is_some_and(|definition| definition.rule_areas.iter().any(|area| !area.allow_pad_nets.is_empty() && includes(area)))
    };
    // One traversal shares the accepted-net index, and needs none without an exception.
    let pads: BTreeMap<_, _> = view.copper_of(board.footprints().iter().filter(excepted)).map(|placed| (placed.id, placed.pads)).collect();
    let mut result = Vec::new();
    let mut vertices = 0;
    for footprint in board.footprints() {
        let Some(definition) = board.definition_for(footprint) else { continue };
        let owner = format!("footprint-{}", footprint.id);
        for area in definition.rule_areas.iter().filter(|area| includes(area)) {
            vertices += point_count(area);
            if vertices > zones::MAX_TOTAL_POINTS {
                return Err("Placed footprint rule areas exceed the board keepout geometry limit.".into());
            }
            let name = placed_name(footprint, area);
            let layers = area
                .layers
                .iter()
                .map(|selector| selector.resolve(&order, footprint.bottom))
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| format!("{name} requires a compatible copper stackup."))?;
            let project = |ring: &[Point]| ring.iter().copied().map(|point| footprint.point(point)).collect();
            let allowed = if area.allow_pad_nets.is_empty() {
                BTreeSet::new()
            } else {
                pads.get(&owner)
                    .into_iter()
                    .flatten()
                    .filter(|pad| area.allow_pad_nets.contains(&pad.number))
                    .filter_map(|pad| pad.net_membership)
                    .collect()
            };
            result.push(PlacedArea {
                owner: owner.clone(),
                disallow: area.disallow.clone(),
                exception: Exception { nets: allowed, text: pad_nets_text(&area.allow_pad_nets) },
                area: PourKeepout { name, layers, points: project(&area.boundary), holes: area.holes.iter().map(|ring| project(ring)).collect() },
            });
        }
    }
    Ok(result)
}

pub(super) struct PlacedArea {
    pub area: PourKeepout,
    pub owner: String,
    pub(super) disallow: Vec<Restriction>,
    pub exception: Exception,
}

/// The nets a placed area lets through, by the snapshot's copper net membership.
#[derive(Debug)]
pub(super) struct Exception {
    nets: BTreeSet<usize>,
    /// The authored pads in words for messages; `None` when the area names no pads.
    text: Option<String>,
}

impl Exception {
    /// Whether copper with these intended memberships may enter: exactly one net, and it is
    /// allowed. Copper without a net, or joining several, gets no exception.
    pub fn allows(&self, nets: &[usize]) -> bool {
        matches!(nets, [net] if self.nets.contains(net))
    }

    /// The memberships that may enter.
    pub fn nets(&self) -> &BTreeSet<usize> {
        &self.nets
    }
}

/// One area that forbids the tested copper.
pub(super) struct Hit<'a> {
    pub owner: &'a str,
    pub name: &'a str,
    exception: &'a Exception,
}

impl Hit<'_> {
    /// The area in words for a message, such as `Footprint 3 rule area ANT, which allows only the
    /// net of pad 1`.
    pub fn text(&self) -> String {
        self.exception.text.as_deref().map_or_else(|| self.name.to_owned(), |nets| format!("{}, which allows only {nets}", self.name))
    }

    /// Name the offending area and any pad-net exception in the command error.
    fn refusal(&self, what: &str) -> crate::CommandError {
        let except = self.exception.text.as_deref().map(|nets| format!(" except on {nets}")).unwrap_or_default();
        crate::CommandError::InvalidParams(format!("This {what} would enter {} (owner {}), which forbids {what}s{except}.", self.name, self.owner))
    }
}

/// Prebuild only the non-pour areas needed by the design checker or a route search.
#[derive(Debug)]
pub(super) struct CopperKeepouts(Vec<CopperKeepout>);

#[derive(Debug)]
struct CopperKeepout {
    owner: String,
    name: String,
    layers: Vec<uuid::Uuid>,
    disallow: Vec<Restriction>,
    exception: Exception,
    region: pcbcraft_geometry::planar::Regions,
    bounds: [f64; 4],
}

impl CopperKeepout {
    /// A rounded split can overlap by less than a nanometre. For straight tracks,
    /// measure the capsule against the material (including holes) without having
    /// to construct a sliver with sub-nanometre edges. Keep the existing Boolean
    /// for numerical tangencies, unsupported distance queries and other shapes.
    fn intersects(&self, contour: &super::geometry::Contour, restriction: Restriction) -> Result<bool, String> {
        if restriction == Restriction::Tracks
            && contour.track_centerline().is_some()
            && let Ok(gap) = contour.gap_to_region(&self.region)
            && gap.abs() > super::arc::geometry::CONTACT_TOLERANCE_NM
        {
            return Ok(gap < 0.);
        }
        super::fill::intersects_copper(&self.region, contour, 0)
    }
}

impl CopperKeepouts {
    /// Prebuild every area with a restriction other than pours, as the design check and
    /// route search need them.
    pub(super) fn new(view: BoardView<'_>) -> Result<Self, String> {
        Self::including(view, |area| area.disallow.iter().any(|rule| *rule != Restriction::Pours))
    }

    /// Prebuild only the areas that forbid one of `restrictions`. Other areas cost no work
    /// and do not count toward the placed keepout geometry limit.
    pub(super) fn forbidding(view: BoardView<'_>, restrictions: &[Restriction]) -> Result<Self, String> {
        Self::including(view, |area| area.disallow.iter().any(|rule| restrictions.contains(rule)))
    }

    /// Resolve and parse the placed areas `includes` selects. Fails when they exceed the placed
    /// geometry limit, need an incompatible stackup or have no material.
    fn including(view: BoardView<'_>, includes: impl Fn(&RuleArea) -> bool) -> Result<Self, String> {
        let areas = placed(view, includes)?;
        let mut parsed = Vec::with_capacity(areas.len());
        for placed in areas {
            let area = placed.area;
            let region = zones::projected_material(&area.points, &area.holes).map_err(|e| format!("{}: {e}", area.name))?;
            let bounds = region.bounds_nm().ok_or_else(|| format!("{} has no material", area.name))?;
            parsed.push(CopperKeepout {
                owner: placed.owner,
                name: area.name,
                layers: area.layers,
                disallow: placed.disallow,
                exception: placed.exception,
                region,
                bounds,
            });
        }
        Ok(Self(parsed))
    }

    pub(super) fn has(&self, restriction: Restriction) -> bool {
        self.0.iter().any(|area| area.disallow.contains(&restriction))
    }

    /// Return all physically intersected restricted areas on the specified layers that do not
    /// let the nets `nets` through. A footprint restriction has no net exception.
    pub(super) fn matches<'area, 'probe>(
        &'area self,
        contour: &'probe super::geometry::Contour,
        layers: &'probe [uuid::Uuid],
        restriction: Restriction,
        nets: &'probe [usize],
        exclude_owner: Option<&'probe str>,
    ) -> impl Iterator<Item = Result<Hit<'area>, String>> + 'probe
    where
        'area: 'probe,
    {
        let bounds = self.0.first().map(|_| contour.bounds());
        self.0.iter().filter_map(move |area| {
            let [sx, sy, ex, ey] = bounds?;
            let [ax, ay, bx, by] = area.bounds;
            if ex < ax
                || sx > bx
                || ey < ay
                || sy > by
                || !area.disallow.contains(&restriction)
                || exclude_owner == Some(area.owner.as_str())
                || (restriction != Restriction::Footprints && area.exception.allows(nets))
                || !area.layers.iter().any(|layer| layers.contains(layer))
            {
                return None;
            }
            match area.intersects(contour, restriction) {
                Ok(true) => Some(Ok(Hit { owner: &area.owner, name: &area.name, exception: &area.exception })),
                Ok(false) => None,
                Err(error) => Some(Err(format!("{}: {error}", area.name))),
            }
        })
    }
}

/// Refuse added straight/circular tracks and vias that enter a footprint rule area forbidding them on their
/// layer, as route planning does. The refusal names the area and its owner's footprint ID,
/// as inspection and the design check report it. Commands
/// that only move or resize existing copper leave it to the design check, so a violation
/// already on the board can still be repaired step by step.
pub(super) fn refuse_added_copper(view: BoardView<'_>, added: &BTreeSet<uuid::Uuid>) -> Result<(), crate::CommandError> {
    AddedCopper::new(view).refuse(added)
}

/// Checks copper added to one candidate board. Several checks share the candidate's nets.
pub(super) struct AddedCopper<'a> {
    view: BoardView<'a>,
    /// Intended nets of every track, via and arc, resolved when copper first enters an area
    /// that lets some nets through. Other boards and edits never prepare them.
    nets: OnceCell<Result<BTreeMap<String, Vec<usize>>, String>>,
}

impl<'a> AddedCopper<'a> {
    /// Check copper on `view`, the board with the added copper in place.
    pub(super) fn new(view: BoardView<'a>) -> Self {
        Self { view, nets: OnceCell::new() }
    }

    /// The nets the object reaches through the copper it touches, as the design check sees them.
    fn nets(&self, id: uuid::Uuid) -> Result<&[usize], crate::CommandError> {
        let nets = self.nets.get_or_init(|| {
            let geometry = super::clearance::BoardGeometry::try_with_arcs(self.view)?;
            Ok(geometry.items.into_iter().filter(|item| item.kind != ObjectKind::Pad).map(|item| (item.name, item.intended_nets)).collect())
        });
        match nets {
            Ok(nets) => Ok(nets.get(&id.to_string()).map_or(&[], Vec::as_slice)),
            Err(why) => Err(crate::CommandError::Unavailable(why.clone())),
        }
    }

    /// Check one contour against the candidate's placed restrictions. Only resolve nets
    /// if an intersected area offers a pad-net exception.
    fn refuse_contour(
        &self,
        keepouts: &CopperKeepouts,
        id: uuid::Uuid,
        contour: &super::geometry::Contour,
        layers: &[uuid::Uuid],
        restriction: Restriction,
        what: &str,
    ) -> Result<(), crate::CommandError> {
        use crate::CommandError;
        let mut hit = keepouts.matches(contour, layers, restriction, &[], None).next();
        if matches!(&hit, Some(Ok(hit)) if hit.exception.text.is_some()) {
            hit = keepouts.matches(contour, layers, restriction, self.nets(id)?, None).next();
        }
        match hit {
            Some(Ok(hit)) => Err(hit.refusal(what)),
            Some(Err(error)) => Err(CommandError::Unavailable(error)),
            None => Ok(()),
        }
    }

    /// Check one straight track, including a freshly split tail, with this board's track keepouts.
    pub(super) fn refuse_track(&self, keepouts: &CopperKeepouts, track: &super::track::Track) -> Result<(), crate::CommandError> {
        let contour = super::geometry::Contour::segment(track.start, track.end, track.width_nm)?;
        self.refuse_contour(keepouts, track.id, &contour, &[track.layer], Restriction::Tracks, "track")
    }

    /// An exact subsegment's capsule adds no copper. Its only possible new violation
    /// is losing a pad-net exception. Check each overlapping area independently:
    /// an existing violation in one cannot mask a lost exception in another.
    /// If rounding breaks containment, apply the full new-track check instead.
    pub(super) fn refuse_split_tail(
        &self,
        keepouts: &CopperKeepouts,
        tail: &super::track::Track,
        before: &AddedCopper<'_>,
        original: &super::track::Track,
    ) -> Result<(), crate::CommandError> {
        if tail.layer != original.layer
            || tail.width_nm != original.width_nm
            || ![tail.start, tail.end].into_iter().all(|p| super::geometry::point_on_segment(p, original.start, original.end))
        {
            return self.refuse_track(keepouts, tail);
        }
        if !keepouts.0.iter().any(|area| !area.exception.nets.is_empty()) {
            return Ok(());
        }
        let contour = super::geometry::Contour::segment(tail.start, tail.end, tail.width_nm)?;
        for hit in keepouts.matches(&contour, &[tail.layer], Restriction::Tracks, &[], None) {
            let hit = hit.map_err(crate::CommandError::Unavailable)?;
            if !hit.exception.nets.is_empty() && hit.exception.allows(before.nets(original.id)?) && !hit.exception.allows(self.nets(tail.id)?) {
                return Err(hit.refusal("track"));
            }
        }
        Ok(())
    }

    /// Like [`refuse_added_copper`], for the objects in `added`.
    ///
    /// # Errors
    ///
    /// The refusal, or why an area or the copper's nets could not be resolved.
    pub(super) fn refuse(&self, added: &BTreeSet<uuid::Uuid>) -> Result<(), crate::CommandError> {
        use super::geometry::Contour;
        use crate::CommandError;
        let view = self.view;
        let tracks: Vec<_> = view.tracks().iter().filter(|track| added.contains(&track.id)).collect();
        let vias: Vec<_> = view.vias().iter().filter(|via| added.contains(&via.id)).collect();
        let arcs: Vec<_> = view.arc_tracks().iter().filter(|arc| added.contains(&arc.id)).collect();
        // Only the areas restricting the added kinds count toward the geometry limit.
        let kinds: Vec<_> = [(Restriction::Tracks, !tracks.is_empty() || !arcs.is_empty()), (Restriction::Vias, !vias.is_empty())]
            .into_iter()
            .filter_map(|(kind, added)| added.then_some(kind))
            .collect();
        if kinds.is_empty() {
            return Ok(());
        }
        let keepouts = CopperKeepouts::forbidding(view, &kinds).map_err(CommandError::Unavailable)?;
        for track in tracks {
            self.refuse_track(&keepouts, track)?;
        }
        for arc in arcs {
            self.refuse_contour(&keepouts, arc.id, &Contour::circular(arc)?, &[arc.layer], Restriction::Tracks, "track")?;
        }
        if !vias.is_empty() {
            let copper: Vec<_> =
                view.layers().into_iter().filter(|layer| layer.purpose == super::setup::LayerPurpose::Copper).map(|layer| layer.id).collect();
            for via in vias {
                let reached = via.span_layers().unwrap_or_else(|| copper.clone());
                self.refuse_contour(&keepouts, via.id, &Contour::segment(via.at, via.at, via.diameter_nm)?, &reached, Restriction::Vias, "via")?;
            }
        }
        Ok(())
    }
}

impl Restriction {
    /// The restriction that covers copper of this kind; none for holes, edges and other objects.
    pub(super) fn for_copper(kind: ObjectKind) -> Option<Self> {
        match kind {
            ObjectKind::Track => Some(Self::Tracks),
            ObjectKind::Via => Some(Self::Vias),
            ObjectKind::Pad => Some(Self::Pads),
            _ => None,
        }
    }
}

#[cfg(test)]
pub(super) mod tests;
