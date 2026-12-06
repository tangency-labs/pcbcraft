//! Compare physical pad geometry at the existing placement, without applying a revision.
use super::{
    Board, Footprint,
    clearance::index::Tree,
    definition::{FootprintDefinition, PadShape, RectPad},
    fabrication::pad_openings::{self, ResolvedOpening},
    geometry::Contour,
    pad_stack::PadStack,
    padstack::LayerFeature,
    setup::{BoardSetup, Side},
    view::{CopperLayers, PadView},
};
use crate::{CommandError, schematic::Point};
use serde::Serialize;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};
use uuid::Uuid;

// This is a reply budget, not a board capacity. Each compact endpoint row uses less than
// 256 bytes; the two definitions together contribute at most 256 lands (each with up to
// 64 layer IDs). That leaves headroom for metadata and the MCP JSON text wrapper.
const MAX_LOOSE_ENDS: usize = 10_240;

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
    Mask,
    Paste,
}

#[derive(Serialize)]
struct Land<'a> {
    geometry: Cow<'a, RectPad>,
    board_center: Point,
    copper_layers: CopperLayers,
    mask_sides: Vec<Side>,
    paste_sides: Vec<Side>,
    mask_openings: Vec<MaterialAperture>,
    paste_openings: Vec<MaterialAperture>,
    #[serde(skip)]
    contour: Contour,
}

#[derive(Serialize)]
struct MaterialAperture {
    side: Side,
    shape: PadShape,
    width_nm: i64,
    height_nm: i64,
    corner_radius_nm: i64,
    #[serde(skip)]
    contour: Contour,
}

impl MaterialAperture {
    /// Use the resolved land, omitting closed openings entirely. Dimensions are in pad axes.
    fn on_sides(view: &PadView, placement: &Footprint, stack: Option<(&RectPad, &PadStack)>, mask: bool) -> Result<Vec<Self>, CommandError> {
        let mut sides = Vec::new();
        for side in [Side::Front, Side::Back] {
            if stack.is_none()
                && let Some(overridden) = view.aperture_override(side, !mask)
            {
                let Some(land) = overridden else { continue };
                let (width_nm, height_nm) = land.size_nm;
                let contour = land.contour();
                sides.push(Self { side, shape: land.shape, width_nm, height_nm, corner_radius_nm: land.corner_radius_nm, contour });
                continue;
            }
            let opening = pad_openings::resolve(view, placement, stack, side, mask).map_err(CommandError::InvalidParams)?;
            let view = match &opening {
                ResolvedOpening::Default(pad) => *pad,
                ResolvedOpening::Expanded(pad) => pad.as_ref(),
                ResolvedOpening::Closed => continue,
            };
            let (width_nm, height_nm) = view.size_nm;
            let contour = land_contour(view)?;
            sides.push(Self { side, shape: view.shape.clone(), width_nm, height_nm, corner_radius_nm: view.corner_radius_nm, contour });
        }
        Ok(sides)
    }
}

/// Use board-coordinate outlines for comparison, keeping odd edges and symmetric rotations consistent.
fn land_contour(pad: &PadView) -> Result<Contour, CommandError> {
    pad.copper_contour().ok_or_else(|| CommandError::InvalidParams("Preview requires a physical pad land".into()))
}

impl<'a> Land<'a> {
    /// Project the copper outline with the board transform and resolve pad-derived materials
    /// through the fabrication resolver, without adding separate technical artwork.
    fn new(pad: Cow<'a, RectPad>, stack: Option<&PadStack>, placement: &Footprint, setup: Option<&BoardSetup>) -> Result<Self, CommandError> {
        let view = PadView::land(&pad, placement, placement.point(pad.center), setup, None, stack);
        let stack = stack.map(|stack| (pad.as_ref(), stack));
        let mask_openings = MaterialAperture::on_sides(&view, placement, stack, true)?;
        let paste_openings = MaterialAperture::on_sides(&view, placement, stack, false)?;
        let contour = land_contour(&view)?;
        let copper_layers = view.copper_layers.ok_or_else(|| CommandError::InvalidParams("Preview requires a physical pad land".into()))?;
        Ok(Self {
            board_center: view.center,
            copper_layers,
            mask_sides: mask_openings.iter().map(|opening| opening.side).collect(),
            paste_sides: paste_openings.iter().map(|opening| opening.side).collect(),
            mask_openings,
            paste_openings,
            contour,
            geometry: pad,
        })
    }

    /// A through via spans all configured copper, while a track end requires its own layer.
    fn shares_layer(&self, layer: Option<Uuid>) -> bool {
        match &self.copper_layers {
            CopperLayers::Unconfigured { .. } => false,
            CopperLayers::Resolved { layers, .. } => layer.map_or(!layers.is_empty(), |layer| layers.contains(&layer)),
        }
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum EndKind {
    TrackStart,
    TrackEnd,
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
    layer: Option<Uuid>,
    at: Point,
    radius: f64,
}

impl End {
    /// Test only the endpoint cap, not the segment shaft; drill voids use the existing copper contour convention.
    fn contour(&self) -> Contour {
        Contour::capsule(self.at, self.at, self.radius)
    }

    /// Keep a lost old contact only. A missing same-number pad or missing layer has no gap.
    fn lost_contact(&self, before: &Land<'_>, after: Option<&Land<'_>>) -> Option<LooseEnd> {
        if !before.shares_layer(self.layer) || !before.contour.overlaps_segment(self.at, self.at, self.radius) {
            return None;
        }
        let gap_nm = after.filter(|land| land.shares_layer(self.layer)).map(|land| land.contour.gap(&self.contour()));
        if gap_nm.is_some_and(|gap| gap <= 0.) {
            return None;
        }
        Some(LooseEnd { kind: self.kind, id: self.id, layer: self.layer, at: self.at, gap_nm })
    }
}

struct Ends {
    copper: Vec<End>,
    index: Tree,
}

impl Ends {
    /// Index only straight track caps and through vias. The shared bounds lookup prunes
    /// unrelated copper without a net or DRC pass; standalone arc ends are outside this preview.
    fn new(board: &Board) -> Self {
        let copper: Vec<_> = board
            .tracks
            .iter()
            .flat_map(|track| {
                [(EndKind::TrackStart, track.start), (EndKind::TrackEnd, track.end)].map(|(kind, at)| End {
                    kind,
                    id: track.id,
                    layer: Some(track.layer),
                    at,
                    radius: track.width_nm as f64 / 2.,
                })
            })
            .chain(board.vias.iter().map(|via| End { kind: EndKind::Via, id: via.id, layer: None, at: via.at, radius: via.diameter_nm as f64 / 2. }))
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
    pinned.check_project_use().map_err(CommandError::InvalidParams)?;
    candidate.check_project_use().map_err(CommandError::InvalidParams)?;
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
    let mut old: BTreeMap<_, _> = pinned.board_pads().collect();
    let mut new: BTreeMap<_, _> = candidate.board_pads().collect();
    let old_stacks: BTreeMap<_, _> = pinned.pad_stacks.iter().filter_map(|pad| Some((pad.number.as_deref()?, &pad.stack))).collect();
    let new_stacks: BTreeMap<_, _> = candidate.pad_stacks.iter().filter_map(|pad| Some((pad.number.as_deref()?, &pad.stack))).collect();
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
        let old_pad = old.remove(number);
        let new_pad = new.remove(number);
        let old_stack = old_stacks.get(number).copied();
        let new_stack = new_stacks.get(number).copied();
        if old_pad == new_pad && old_stack == new_stack {
            continue;
        }
        let before = old_pad.map(|pad| Land::new(pad, old_stack, placement, setup)).transpose()?;
        let after = new_pad.map(|pad| Land::new(pad, new_stack, placement, setup)).transpose()?;
        let (changes, center_shift_nm, check_contact) = describe(before.as_ref(), after.as_ref());
        if changes.is_empty() {
            continue;
        }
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

/// Compare open material outlines by physical side, not by the source fields that produced them.
fn same_openings(a: &[MaterialAperture], b: &[MaterialAperture]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.side == b.side && same_outline(&a.contour, &b.contour))
}

/// Distinguish copper-affecting edits from drill-only and resolved aperture changes, including any
/// `pad_stack` mask or paste override. Only copper outline or layer changes request a contact
/// check; an aperture-only edit never produces loose ends.
fn describe(before: Option<&Land<'_>>, after: Option<&Land<'_>>) -> (Vec<Change>, Option<f64>, bool) {
    let (Some(before), Some(after)) = (before, after) else {
        return if before.is_some() { (vec![Change::Removed], None, true) } else { (vec![Change::Added], None, false) };
    };
    let a = &before.geometry;
    let b = &after.geometry;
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
    let mask = mask_override || !same_openings(&before.mask_openings, &after.mask_openings);
    let paste = paste_override || !same_openings(&before.paste_openings, &after.paste_openings);
    let changes = [
        (moved, Change::Moved),
        (resized, Change::Resized),
        (rotated, Change::Rotated),
        (shape, Change::Shape),
        (layers, Change::CopperLayers),
        (a.drill_nm != b.drill_nm || a.plated_slot != b.plated_slot, Change::Drill),
        (mask, Change::Mask),
        (paste, Change::Paste),
    ]
    .into_iter()
    .filter_map(|(changed, kind)| changed.then_some(kind))
    .collect();
    let shift = ((after.board_center.x_nm - before.board_center.x_nm) as f64).hypot((after.board_center.y_nm - before.board_center.y_nm) as f64);
    (changes, Some(shift), profile || layers)
}
