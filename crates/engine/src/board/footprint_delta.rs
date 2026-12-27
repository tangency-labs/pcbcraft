//! Compare physical pad geometry at the existing placement, without applying a revision.
use super::{
    Board, Footprint,
    clearance::index::Tree,
    definition::{CopperBinding, FootprintDefinition, RectPad},
    geometry::Contour,
    padstack::LayerFeature,
    setup::{BoardSetup, Side},
    view::CopperLayers,
};
use crate::{CommandError, schematic::Point};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

// This is a reply budget, not a board capacity. Each compact endpoint row uses less than
// 256 bytes; the two definitions together contribute at most 256 lands (each with up to
// 64 layer IDs). That leaves headroom for metadata and the MCP JSON text wrapper.
pub(crate) const MAX_LOOSE_ENDS: usize = 10_240;

/// Deterministic pad rows with no inferred mapping for added or removed identifiers.
#[derive(Serialize)]
pub(crate) struct Delta<'a> {
    pad_numbers_changed: bool,
    pads: Vec<PadDelta<'a>>,
}

#[derive(Serialize)]
struct PadDelta<'a> {
    number: &'a str,
    before: Option<Land<'a>>,
    after: Option<Land<'a>>,
    changes: Vec<Change>,
    center_shift_nm: Option<f64>,
    loose_ends: Vec<LooseEnd>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Change {
    Added,
    Removed,
    Moved,
    Resized,
    Rotated,
    Shape,
    CopperLayers,
    Drill,
    Castellated,
    Mask,
    Paste,
}

#[derive(Serialize)]
struct Land<'a> {
    geometry: &'a RectPad,
    board_center: Point,
    copper_layers: CopperLayers,
    mask_sides: &'static [Side],
    paste_sides: &'static [Side],
    #[serde(skip)]
    contour: Contour,
}

impl<'a> Land<'a> {
    /// Project the copper outline by the board's existing mirroring and rotation rules.
    /// Mask and paste describe the faces with an opening, not user artwork or process
    /// expansion. A `pad_stack` mask or paste override opens (shape) or closes (omitted)
    /// its face; an unspecified face keeps the opening derived from the copper binding.
    fn new(pad: &'a RectPad, placement: &Footprint, setup: Option<&BoardSetup>) -> Self {
        let center = placement.point(pad.center);
        let mounting: &[Side] = if placement.bottom { &[Side::Back] } else { &[Side::Front] };
        let (mask_sides, paste_sides): (&[Side], &[Side]) = match pad.copper {
            CopperBinding::ComponentSide => (mounting, mounting),
            CopperBinding::AllCopper => (&[Side::Front, Side::Back], &[]),
        };
        let [mounting_mask, opposite_mask, mounting_paste, opposite_paste] = overrides(pad);
        let mask_sides = opening_sides(mask_sides, placement.bottom, mounting_mask, opposite_mask);
        let paste_sides = opening_sides(paste_sides, placement.bottom, mounting_paste, opposite_paste);
        Self {
            geometry: pad,
            board_center: center,
            copper_layers: CopperLayers::resolve(setup, pad.copper, placement.bottom),
            mask_sides,
            paste_sides,
            contour: pad.land().place_on(pad.center, placement).contour(),
        }
    }

    /// Whether the land has copper on one of `layers`, or on any layer when that is `None`.
    fn shares_layer(&self, layers: Option<&[Uuid]>) -> bool {
        match &self.copper_layers {
            CopperLayers::Unconfigured { .. } => false,
            CopperLayers::Resolved { layers: own, .. } => layers.map_or(!own.is_empty(), |layers| layers.iter().any(|layer| own.contains(layer))),
        }
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum EndKind {
    TrackStart,
    TrackEnd,
    TrackShaft,
    ArcStart,
    ArcEnd,
    Via,
}

#[derive(Serialize)]
struct LooseEnd {
    kind: EndKind,
    id: Uuid,
    layer: Option<Uuid>,
    at: Point,
    gap_nm: Option<f64>,
}

struct End {
    kind: EndKind,
    id: Uuid,
    /// The layers with its copper; `None` for a through via, which has copper on all of them.
    layers: Option<Vec<Uuid>>,
    at: Point,
    shaft_end: Option<Point>,
    radius: f64,
}

impl End {
    /// A point capsule represents a cap or via; the full segment represents a straight shaft.
    fn contour(&self) -> Contour {
        Contour::capsule(self.at, self.shaft_end.unwrap_or(self.at), self.radius)
    }

    /// The layer of a track or arc; `None` for a via, whatever layers it spans.
    fn track_layer(&self) -> Option<Uuid> {
        match self.kind {
            EndKind::Via => None,
            _ => self.layers.as_ref().and_then(|layers| layers.first().copied()),
        }
    }

    /// Keep a lost old contact only. A missing same-number pad or missing layer has no gap.
    fn lost_contact(&self, before: &Land<'_>, after: Option<&Land<'_>>) -> Option<LooseEnd> {
        if !before.shares_layer(self.layers.as_deref()) || !before.contour.overlaps_segment(self.at, self.shaft_end.unwrap_or(self.at), self.radius) {
            return None;
        }
        // A cap contact already has its own row. Only report a shaft-only loss once.
        if let Some(end) = self.shaft_end
            && [self.at, end].into_iter().any(|point| before.contour.overlaps_segment(point, point, self.radius))
        {
            return None;
        }
        let gap_nm = after.filter(|land| land.shares_layer(self.layers.as_deref())).map(|land| land.contour.gap(&self.contour()));
        if gap_nm.is_some_and(|gap| gap <= 0.) {
            return None;
        }
        let at = if self.shaft_end.is_some() { before.board_center } else { self.at };
        Some(LooseEnd { kind: self.kind, id: self.id, layer: self.track_layer(), at, gap_nm })
    }
}

struct Ends {
    copper: Vec<End>,
    index: Tree,
}

#[cfg(test)]
thread_local! {
    pub(crate) static INDEX_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Ends {
    /// Index straight tracks, circular track caps and vias, each on the layers it has copper on.
    /// The shared bounds lookup prunes unrelated copper without a net or DRC pass.
    fn new(board: &Board) -> Self {
        #[cfg(test)]
        INDEX_BUILDS.set(INDEX_BUILDS.get() + 1);
        let copper: Vec<_> = board
            .tracks
            .iter()
            .flat_map(|track| {
                let cap = |kind, at, shaft_end| End {
                    kind,
                    id: track.id,
                    layers: Some(vec![track.layer]),
                    at,
                    shaft_end,
                    radius: track.width_nm as f64 / 2.,
                };
                [
                    cap(EndKind::TrackStart, track.start, None),
                    cap(EndKind::TrackEnd, track.end, None),
                    cap(EndKind::TrackShaft, track.start, Some(track.end)),
                ]
            })
            .chain(board.arcs.iter().flat_map(|arc| {
                [(EndKind::ArcStart, arc.start), (EndKind::ArcEnd, arc.end)].map(|(kind, at)| End {
                    kind,
                    id: arc.id,
                    layers: Some(vec![arc.layer]),
                    at,
                    shaft_end: None,
                    radius: arc.width_nm as f64 / 2.,
                })
            }))
            .chain(board.vias.iter().map(|via| End {
                kind: EndKind::Via,
                id: via.id,
                layers: via.span_layers(),
                at: via.at,
                shaft_end: None,
                radius: via.diameter_nm as f64 / 2.,
            }))
            .collect();
        let index = Tree::new(copper.iter().map(|end| end.contour().bounds()).collect());
        Self { copper, index }
    }
}

/// Whether a pad's copper differs by layer: an opposite-face land or any `pad_stack` copper
/// entry. Mask- and paste-only `pad_stack` overrides leave every copper layer on the shared land.
fn has_layer_specific_copper(pad: &RectPad) -> bool {
    pad.opposite_copper.is_some() || pad.pad_stack.as_ref().is_some_and(|stack| !stack.copper.is_empty())
}

/// Resolve the board faces that carry one kind of opening. `derived` is the binding's default;
/// a mounting or opposite override that supplies a shape opens that face and an omitted one closes it.
fn opening_sides(derived: &'static [Side], bottom: bool, mounting: Option<&LayerFeature>, opposite: Option<&LayerFeature>) -> &'static [Side] {
    let (mounting_side, opposite_side) = if bottom { (Side::Back, Side::Front) } else { (Side::Front, Side::Back) };
    let open = |side: Side, feature: Option<&LayerFeature>| match feature {
        Some(LayerFeature::Shape { .. }) => true,
        Some(LayerFeature::Omitted) => false,
        None => derived.contains(&side),
    };
    let faces = [(mounting_side, open(mounting_side, mounting)), (opposite_side, open(opposite_side, opposite))];
    let front = faces.iter().any(|&(side, open)| open && side == Side::Front);
    let back = faces.iter().any(|&(side, open)| open && side == Side::Back);
    match (front, back) {
        (true, true) => &[Side::Front, Side::Back],
        (true, false) => &[Side::Front],
        (false, true) => &[Side::Back],
        (false, false) => &[],
    }
}

/// List a pad's process-opening overrides as mounting mask, opposite mask, mounting paste and
/// opposite paste. A missing `pad_stack` and an unspecified opening both read as `None`.
fn overrides(pad: &RectPad) -> [Option<&LayerFeature>; 4] {
    let stack = pad.pad_stack.as_deref();
    [
        stack.and_then(|stack| stack.mounting_mask.as_ref()),
        stack.and_then(|stack| stack.opposite_mask.as_ref()),
        stack.and_then(|stack| stack.mounting_paste.as_ref()),
        stack.and_then(|stack| stack.opposite_paste.as_ref()),
    ]
}

/// Compare exact pad numbers; renumbering appears as an addition and a removal, not an inferred
/// pairing. Visit changed old lands only and do not move endpoints or report net connectivity.
/// Refuse over-budget replies without returning a partial result, even for a single pad.
/// Refuse layer-specific copper, and any pad stack on a board without a copper stackup, since
/// Apply could not encode it; the refusal names Board Setup.
/// Refuse a revision with separate paste openings on either side: the comparison cannot yet
/// describe a change to them, so preview and Apply both say so rather than report no change.
pub(crate) fn compare<'a>(
    board: &Board,
    placement: &Footprint,
    pinned: &'a FootprintDefinition,
    candidate: &'a FootprintDefinition,
    pad_filter: Option<&str>,
) -> Result<Delta<'a>, CommandError> {
    if [pinned, candidate].into_iter().flat_map(|definition| &definition.pads).any(RectPad::has_paste_openings) {
        return Err(CommandError::Unavailable(
            "Footprint revision review does not yet support pads with separate paste openings (paste windows).".into(),
        ));
    }
    if [pinned, candidate].into_iter().flat_map(|definition| &definition.pads).any(has_layer_specific_copper) {
        return Err(CommandError::Unavailable("Footprint replacement review does not yet support pads with layer-specific copper.".into()));
    }
    // A placed pad stack needs a copper stackup even when it only changes mask or paste, so a
    // legacy board without Board Setup cannot adopt such a revision; preview and Apply say so.
    if board.setup.is_none() && candidate.has_padstacks() {
        return Err(CommandError::Unavailable(
            "Initialize Board Setup (pcb.initialize_board_setup) before adopting this revision: its pad stacks need a configured copper stackup."
                .into(),
        ));
    }
    let old: BTreeMap<_, _> = pinned.pads.iter().map(|pad| (pad.number.as_str(), pad)).collect();
    let new: BTreeMap<_, _> = candidate.pads.iter().map(|pad| (pad.number.as_str(), pad)).collect();
    let pad_numbers_changed = old.keys().ne(new.keys());
    let numbers: BTreeSet<_> = old.keys().chain(new.keys()).copied().collect();
    if pad_filter.is_some_and(|pad| !numbers.contains(pad)) {
        return Err(CommandError::NotFound("Pad number not present in either footprint revision".into()));
    }
    let setup = board.setup.as_ref();
    let mut ends = None;
    let mut count = 0;
    let mut pads = Vec::new();
    for number in numbers.into_iter().filter(|&number| pad_filter.is_none_or(|pad| pad == number)) {
        let old_pad = old.get(number).copied();
        let new_pad = new.get(number).copied();
        if old_pad == new_pad {
            continue;
        }
        let before = old_pad.map(|pad| Land::new(pad, placement, setup));
        let after = new_pad.map(|pad| Land::new(pad, placement, setup));
        let (changes, center_shift_nm, check_contact) = describe(before.as_ref(), after.as_ref());
        let mut loose_ends = Vec::new();
        if let Some(before) = before.as_ref().filter(|_| check_contact && setup.is_some()) {
            let ends = ends.get_or_insert_with(|| Ends::new(board));
            for index in ends.index.candidates(before.contour.bounds(), 0.) {
                if let Some(loose) = ends.copper[index].lost_contact(before, after.as_ref()) {
                    if count == MAX_LOOSE_ENDS {
                        let recovery = if pad_filter.is_some() {
                            "This pad alone exceeds the limit; inspect its copper in the board editor."
                        } else {
                            "To narrow the preview, request one pad by number using the pad parameter."
                        };
                        return Err(CommandError::CapExceeded(format!(
                            "Preview exceeds the {MAX_LOOSE_ENDS} loose-end row limit; no partial report was returned. {recovery}"
                        )));
                    }
                    count += 1;
                    loose_ends.push(loose);
                }
            }
        }
        pads.push(PadDelta { number, before, after, changes, center_shift_nm, loose_ends });
    }
    Ok(Delta { pad_numbers_changed, pads })
}

/// Compare the resolved convex cores without depending on their starting corner or winding.
/// Equal radii then give the same outline, including point and segment cores.
fn same_outline(a: &Contour, b: &Contour) -> bool {
    let corners = |outline: &Contour| {
        let mut points: Vec<_> = outline.vertices().iter().map(|point| (point.x_nm, point.y_nm)).collect();
        points.sort_unstable();
        points
    };
    a.radius.to_bits() == b.radius.to_bits() && corners(a) == corners(b)
}

/// Distinguish copper-affecting edits from drill-only edits, and report changes in the nominal
/// apertures, including any `pad_stack` mask or paste override. Only copper outline or layer
/// changes request a contact check; an aperture-only edit never produces loose ends.
fn describe(before: Option<&Land<'_>>, after: Option<&Land<'_>>) -> (Vec<Change>, Option<f64>, bool) {
    let (Some(before), Some(after)) = (before, after) else {
        return if before.is_some() { (vec![Change::Removed], None, true) } else { (vec![Change::Added], None, false) };
    };
    let a = before.geometry;
    let b = after.geometry;
    let moved = a.center != b.center;
    let resized = (a.width_nm, a.height_nm) != (b.width_nm, b.height_nm);
    let rotated = a.rotation != b.rotation;
    let shape = (&a.shape, a.corner_radius_nm) != (&b.shape, b.corner_radius_nm);
    // Odd dimensions can move an integer edge by a nanometer even at an apparently
    // symmetric angle. The projected contour is also the one used for contact tests.
    let profile = !same_outline(&before.contour, &after.contour);
    let layers = a.copper != b.copper;
    let (old_openings, new_openings) = (overrides(a), overrides(b));
    let mask_override = old_openings[..2] != new_openings[..2];
    let paste_override = old_openings[2..] != new_openings[2..];
    let mask = profile || mask_override || before.mask_sides != after.mask_sides;
    let paste =
        (profile && (!before.paste_sides.is_empty() || !after.paste_sides.is_empty())) || paste_override || before.paste_sides != after.paste_sides;
    let changes = [
        (moved, Change::Moved),
        (resized, Change::Resized),
        (rotated, Change::Rotated),
        (shape, Change::Shape),
        (layers, Change::CopperLayers),
        (a.drill_nm != b.drill_nm || a.plated_slot != b.plated_slot, Change::Drill),
        (a.castellated != b.castellated, Change::Castellated),
        (mask, Change::Mask),
        (paste, Change::Paste),
    ]
    .into_iter()
    .filter_map(|(changed, kind)| changed.then_some(kind))
    .collect();
    let shift = ((after.board_center.x_nm - before.board_center.x_nm) as f64).hypot((after.board_center.y_nm - before.board_center.y_nm) as f64);
    (changes, Some(shift), profile || layers)
}
