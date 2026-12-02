//! Footprint-owned openings projected into the Board Outline.

use super::{
    definition::MAX_OFFSET_NM,
    drawing::{Drawing, MAX_POINTS, compatibility_id},
    setup::LayerPurpose,
    view::BoardView,
};
use crate::schematic::Point;
use pcbcraft_geometry::substrate::{self, BoardPoint, OutlinePath};

const MAX_CUTOUTS: usize = 16;

pub(super) fn validate(rings: &[Vec<Point>]) -> Result<(), String> {
    if rings.is_empty() {
        return Ok(());
    }
    if rings.len() > MAX_CUTOUTS
        || rings.iter().any(|ring| {
            !(3..=MAX_POINTS).contains(&ring.len())
                || ring.iter().any(|p| !(-MAX_OFFSET_NM..=MAX_OFFSET_NM).contains(&p.x_nm) || !(-MAX_OFFSET_NM..=MAX_OFFSET_NM).contains(&p.y_nm))
        })
    {
        return Err("footprint cutouts need bounded closed contours of 3–256 vertices".into());
    }
    let paths: Vec<_> = rings.iter().map(|ring| path(ring, true)).collect();
    substrate::outline_contours(&paths).map_err(|error| format!("Invalid footprint cutout: {error}"))?;
    Ok(())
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

    /// Cutouts with stable derived identities for inspection and DRC.
    pub fn footprint_cutouts(self) -> impl Iterator<Item = Drawing> {
        let layer = self.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).map(|layer| layer.id);
        let project = self.project();
        project.board.footprints().iter().flat_map(move |footprint| {
            let definition = project.board.definition_for(footprint);
            layer.into_iter().flat_map(move |layer| {
                definition.into_iter().flat_map(move |definition| {
                    definition.outline_cutouts.iter().enumerate().map(move |(index, ring)| Drawing {
                        id: compatibility_id(self.target.board, format!("pcbcraft:footprint-cutout:1:{}:{index}", footprint.id).as_bytes()),
                        layer,
                        points: ring.iter().map(|&point| footprint.point(point)).collect(),
                        closed: true,
                        filled: false,
                        stroke_nm: None,
                        text: None,
                    })
                })
            })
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

    /// Project the complete validated profile for physical outputs.
    pub fn profile_drawings(self) -> Result<Vec<Drawing>, String> {
        let mut outline = self.authored_outline();
        let cutouts: Vec<_> = self.footprint_cutouts().collect();
        Self::check_footprint_cutouts(&outline, &cutouts)?;
        outline.extend(cutouts);
        Ok(outline)
    }
}
