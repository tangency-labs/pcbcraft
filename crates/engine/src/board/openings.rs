//! Board-space through openings, independent of land applicability and CAM formatting.
use super::{geometry::Contour, view::BoardView};
use crate::schematic::Point;

/// A finished plated bore or obround with board-resolved cap centers and an authored owner.
pub(super) struct PlatedOpening {
    pub(super) object: String,
    pub(super) centers: [Point; 2],
    pub(super) width_nm: i64,
    pub(super) slot: bool,
}

impl PlatedOpening {
    /// Convert even an odd width without rounding the cap radius to an integer.
    pub(super) fn contour(&self) -> Contour {
        Contour::capsule(self.centers[0], self.centers[1], self.width_nm as f64 / 2.)
    }
}

impl<'a> BoardView<'a> {
    /// Resolve all plated openings independently of the land present on any copper layer.
    /// The pinned pad and placement projection also supplies PadView; no output rounding is applied.
    pub(super) fn plated_openings(self) -> impl Iterator<Item = Result<PlatedOpening, String>> + 'a {
        let board = &self.project().board;
        let vias =
            self.vias().iter().map(|via| Ok(PlatedOpening { object: via.id.to_string(), centers: [via.at; 2], width_nm: via.drill_nm, slot: false }));
        let pads = board.footprints().iter().flat_map(move |placement| {
            placement.projected_pads(board.definition_for(placement)).filter_map(move |(number, center, pad)| {
                let pad = pad?;
                let object = || format!("footprint-{}:{}", placement.id, number.as_str());
                if let Some(slot) = pad.plated_slot {
                    let resolved = || {
                        let resolved = slot.resolve(center, placement.rotation, placement.bottom)?;
                        let centers = resolved.cap_centres();
                        (centers[0] != centers[1] || resolved.length_nm() == resolved.width_nm()).then(|| PlatedOpening {
                            object: object(),
                            centers,
                            width_nm: resolved.width_nm(),
                            slot: true,
                        })
                    };
                    return Some(resolved().ok_or_else(|| format!("Plated slot {} cannot be resolved on the board coordinate grid.", object())));
                }
                pad.drill_nm.map(|width_nm| Ok(PlatedOpening { object: object(), centers: [center; 2], width_nm, slot: false }))
            })
        });
        vias.chain(pads)
    }
}
