//! Reading authored marks back, and which board faces of a pad or via a probe can reach.
use super::Flags;
use crate::board::{
    fabrication::aperture_copper_faces,
    setup::Side,
    track::Via,
    view::{BoardView, FootprintView, PadView},
};
use std::collections::BTreeMap;
use uuid::Uuid;

/// What one pad or via offers a probe on the board's outer faces, top first and bottom second.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProbeFaces {
    /// The object has copper on this face.
    pub copper: [bool; 2],
    /// The solder mask leaves some of that copper open.
    pub open: [bool; 2],
}

/// Whether the solder mask opening of `pad` on `side` reaches its copper there. An opening moved
/// off the copper leaves nothing to probe. `layer` is the outer copper layer of that side.
pub(super) fn exposed(pad: &PadView, side: Side, layer: Option<Uuid>) -> bool {
    match (pad.solder_mask_opening(side, layer), layer.and_then(|layer| pad.copper_land_on(layer))) {
        (Some(opening), Some(copper)) => opening.contour().touches(&copper.contour()),
        _ => false,
    }
}

impl<'a> BoardView<'a> {
    /// The marks on a placed footprint's pads by pad number, or `None` when it has none.
    pub fn pad_test_points(self, footprint: &str) -> Option<&'a BTreeMap<String, Flags>> {
        self.placement(footprint).map(|placed| &placed.test_points).filter(|marks| !marks.is_empty())
    }

    /// The faces on which a probe can reach the pads of `footprint` numbered `number`. Without a
    /// layer setup, through-hole pads count on both faces and surface pads on their part's side.
    pub fn pad_probe_faces(self, footprint: &FootprintView<'_>, number: &str) -> ProbeFaces {
        let layers = self.setup().map(aperture_copper_faces);
        let mut faces = ProbeFaces::default();
        for pad in footprint.pads.iter().filter(|pad| pad.number == number) {
            for side in [Side::Front, Side::Back] {
                let index = usize::from(side == Side::Back);
                let (copper, open) = match layers {
                    Some(layers) => {
                        let layer = layers[index];
                        (layer.is_some_and(|layer| pad.copper_land_on(layer).is_some()), exposed(pad, side, layer))
                    }
                    None => {
                        let here = pad.through_hole || footprint.bottom == (side == Side::Back);
                        (here, here)
                    }
                };
                faces.copper[index] |= copper;
                faces.open[index] |= open;
            }
        }
        faces
    }

    /// The faces on which a probe can reach `via`. A blind or buried via has
    /// copper on the faces its span reaches. Its protection decides whether the mask is open there;
    /// a via without a protection value is covered on both faces.
    pub fn via_probe_faces(self, via: &Via) -> ProbeFaces {
        let copper = [false, true].map(|bottom| self.via_on_face(via, bottom));
        let open = |bottom: bool| copper[usize::from(bottom)] && self.via_protection(via).is_some_and(|protection| protection.opens_mask(bottom));
        ProbeFaces { copper, open: [open(false), open(true)] }
    }
}
