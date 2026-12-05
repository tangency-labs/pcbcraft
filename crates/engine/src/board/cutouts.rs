//! Footprint-owned openings projected into the Board Outline.

use super::{
    Footprint,
    definition::{FootprintDefinition, MAX_OFFSET_NM},
    drawing::{Drawing, MAX_POINTS, compatibility_id},
    setup::LayerPurpose,
    view::BoardView,
};
use crate::schematic::Point;
use pcbcraft_geometry::substrate::{self, BoardPoint, OutlinePath};
use uuid::Uuid;

const MAX_CUTOUTS: usize = 16;

pub(super) fn validate(rings: &[Vec<Point>], segments: &[Vec<Point>]) -> Result<(), String> {
    if segments.len() > 256
        || segments.iter().map(Vec::len).sum::<usize>() + rings.iter().map(Vec::len).sum::<usize>() > 4096
        || segments.iter().any(|line| {
            !(2..=MAX_POINTS).contains(&line.len())
                || line.first() == line.last()
                || line.windows(2).any(|ends| ends[0] == ends[1])
                || line.iter().any(|p| !bounded(p))
        })
    {
        return Err("footprint outline segments need bounded open paths of 2–256 vertices".into());
    }
    if rings.is_empty() {
        return Ok(());
    }
    if rings.len() > MAX_CUTOUTS || rings.iter().any(|ring| !(3..=MAX_POINTS).contains(&ring.len()) || ring.iter().any(|p| !bounded(p))) {
        return Err("footprint cutouts need bounded closed contours of 3–256 vertices".into());
    }
    let paths: Vec<_> = rings.iter().map(|ring| path(ring, true)).collect();
    substrate::outline_contours(&paths).map_err(|error| format!("Invalid footprint cutout: {error}"))?;
    Ok(())
}

fn bounded(point: &Point) -> bool {
    (-MAX_OFFSET_NM..=MAX_OFFSET_NM).contains(&point.x_nm) && (-MAX_OFFSET_NM..=MAX_OFFSET_NM).contains(&point.y_nm)
}

fn path(points: &[Point], closed: bool) -> OutlinePath {
    OutlinePath { points: points.iter().map(|p| BoardPoint([p.x_nm, p.y_nm])).collect(), closed }
}

impl BoardView<'_> {
    /// Authored Board Outline paths. Footprint-owned paths are absent from the drawing editor.
    pub(super) fn authored_outline(self) -> Vec<Drawing> {
        let layers = self.layers();
        self.drawings()
            .into_iter()
            .filter(|drawing| layers.iter().any(|layer| layer.id == drawing.layer && layer.purpose == LayerPurpose::Outline))
            .collect()
    }

    /// Footprint-owned Board Outline paths projected at the current placement.
    pub fn footprint_outline(self) -> impl Iterator<Item = Drawing> {
        let layer = self.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).map(|layer| layer.id);
        let project = self.project();
        project.board.footprints().iter().flat_map(move |footprint| {
            let definition = project.board.definition_for(footprint);
            layer.into_iter().flat_map(move |layer| {
                definition.into_iter().flat_map(move |definition| {
                    let paths = definition.outline_cutouts.len() + definition.outline_segments.len();
                    (0..paths).filter_map(move |index| self.footprint_outline_path(layer, footprint, definition, index))
                })
            })
        })
    }

    /// One footprint-owned Board Outline path at the current placement, so a stepped caller can
    /// project a single path per unit. `index` counts the definition's cutouts first and then
    /// its open segments, the order [`Self::footprint_outline`] yields.
    pub(super) fn footprint_outline_path(
        self,
        layer: Uuid,
        footprint: &Footprint,
        definition: &FootprintDefinition,
        index: usize,
    ) -> Option<Drawing> {
        let (points, closed) = match definition.outline_cutouts.get(index) {
            Some(ring) => (ring, true),
            None => (definition.outline_segments.get(index - definition.outline_cutouts.len())?, false),
        };
        Some(Drawing {
            id: compatibility_id(self.target.board, format!("pcbcraft:footprint-outline:1:{}:{closed}:{index}", footprint.id).as_bytes()),
            layer,
            points: points.iter().map(|&point| footprint.point(point)).collect(),
            closed,
            filled: false,
            stroke_nm: None,
            text: None,
        })
    }

    /// Validate that projected footprint cutouts cannot become stock islands after a move.
    pub(super) fn check_footprint_cutouts(outline: &[Drawing], cutouts: &[Drawing]) -> Result<(), String> {
        if cutouts.is_empty() {
            return Ok(());
        }
        let stock: Vec<_> = outline.iter().filter(|drawing| drawing.closed).map(|drawing| path(&drawing.points, true)).collect();
        let holes: Vec<_> = cutouts.iter().map(|drawing| path(&drawing.points, true)).collect();
        substrate::validate_outline_cutouts(&stock, &holes).map_err(|error| format!("Invalid footprint cutout placement: {error}"))
    }

    /// Resolve the authored profile and footprint-owned paths without consuming either owner.
    pub(super) fn resolve_profile(self, outline: &mut Vec<Drawing>, owned: &[Drawing]) -> Result<(), String> {
        let (cutouts, segments): (Vec<_>, Vec<_>) = owned.iter().cloned().partition(|drawing| drawing.closed);
        if let Some(first) = segments.first().or_else(|| cutouts.first().filter(|_| outline.iter().any(|drawing| !drawing.closed))) {
            let paths: Vec<_> = outline.iter().chain(&segments).map(|drawing| path(&drawing.points, drawing.closed)).collect();
            let contours = match substrate::outline_contours(&paths) {
                Ok(contours) => Some(contours),
                Err(_) if segments.is_empty() && outline.iter().any(|drawing| drawing.closed) => None,
                Err(error) => return Err(format!("Footprint outline paths do not form a valid Board Outline: {error}")),
            };
            if let Some(contours) = contours {
                *outline = contours
                    .into_iter()
                    .enumerate()
                    .map(|(index, points)| Drawing {
                        id: compatibility_id(self.target.board, format!("pcbcraft:joined-outline:1:{index}").as_bytes()),
                        layer: first.layer,
                        points: points.into_iter().map(|BoardPoint([x_nm, y_nm])| Point { x_nm, y_nm }).collect(),
                        closed: true,
                        filled: false,
                        stroke_nm: None,
                        text: None,
                    })
                    .collect();
            }
        }
        Self::check_footprint_cutouts(outline, &cutouts)?;
        outline.extend(cutouts);
        Ok(())
    }

    /// Project the complete validated profile for physical outputs.
    pub fn profile_drawings(self) -> Result<Vec<Drawing>, String> {
        let mut outline = self.authored_outline();
        let owned: Vec<_> = self.footprint_outline().collect();
        self.resolve_profile(&mut outline, &owned)?;
        Ok(outline)
    }
}
