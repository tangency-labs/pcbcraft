//! The shapes behind the Gerber layers of one export, kept while the layers are written. A format
//! that names shapes, nets and pins itself describes these instead of working them out again, so
//! both outputs of a board hold the same geometry.
//!
//! Every coordinate is in output nanometres: measured from the export's origin, Y up.

use super::{
    Aperture, ApertureFunction, Gerber, Object,
    pours::{Area, Segment, Shape},
};
use crate::{
    board::{origin::Frame, setup::Side},
    schematic::Point,
};
use uuid::Uuid;

/// What a drawn shape belongs to, as the Gerber object attributes state it. The pin of an inner
/// land is kept too, although the Gerber layer leaves it out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Owner {
    /// `Some("")` is copper on no net; `None` leaves the net unstated.
    pub(super) net: Option<String>,
    /// A component reference and the pin number of a pad. An empty pin is a pad stated as
    /// unconnected.
    pub(super) component: Option<(String, Option<String>)>,
}

impl Owner {
    /// Copy the attributes of one Gerber object.
    pub(super) fn new(object: &Object<'_>) -> Self {
        Self {
            net: object.net.map(str::to_owned),
            component: object.component.map(|(reference, pin)| (reference.to_owned(), pin.map(str::to_owned))),
        }
    }
}

/// One drawn shape.
#[derive(Clone, PartialEq)]
pub(super) enum Ink {
    /// A line through `points` drawn with a round tool; a single point is a dot.
    Stroke { points: Vec<Point>, width_nm: i64 },
    /// A circular track drawn with a round tool from the first end to the second.
    Arc { ends: [Point; 2], center: Point, clockwise: bool, width_nm: i64 },
    /// An aperture flashed at a point.
    Flash { at: Point, aperture: Aperture },
    /// Filled material.
    Area(Area),
}

impl Ink {
    /// A round-tool line through board `points`.
    pub(super) fn stroke(points: &[Point], width_nm: i64, frame: Frame) -> Self {
        Self::Stroke { points: points.iter().map(|&point| frame.to_output(point)).collect(), width_nm }
    }

    /// A filled polygon through board `points`.
    pub(super) fn polygon(points: &[Point], frame: Frame) -> Self {
        let outer = points
            .iter()
            .map(|&point| {
                let Point { x_nm, y_nm } = frame.to_output(point);
                Segment { start: (x_nm, y_nm), exact: [x_nm as f64, y_nm as f64], shape: Shape::Line }
            })
            .collect();
        Self::Area(Area { outer, holes: Vec::new() })
    }
}

/// One shape with its use, owner and source board layer when authored on a specific layer UUID.
#[derive(Clone, PartialEq)]
pub(super) struct Item {
    /// The aperture function; `None` for a shape the Gerber layer leaves untagged.
    pub(super) function: Option<ApertureFunction>,
    pub(super) owner: Owner,
    /// Specific board layer UUID for layer-keyed artwork, or `None` for shared surface/copper ink.
    pub(super) layer: Option<Uuid>,
    pub(super) ink: Ink,
}

/// Shapes in drawing order, with the owner and optional source layer the next ones get.
#[derive(Default)]
pub(super) struct Record {
    items: Vec<Item>,
    pub(super) owner: Owner,
    pub(super) layer: Option<Uuid>,
}

impl Record {
    /// State the pin of the component the current owner names. Does nothing without a component.
    pub(super) fn set_pin(&mut self, pin: &str) {
        if let Some((_, stated)) = &mut self.owner.component {
            *stated = Some(pin.to_owned());
        }
    }

    /// Add one shape drawn for the current owner.
    pub(super) fn push(&mut self, function: Option<ApertureFunction>, ink: Ink) {
        self.items.push(Item { function, owner: self.owner.clone(), layer: self.layer, ink });
    }
}

/// The manufactured layer a plot describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Surface {
    Copper(Uuid),
    Mask(Side),
    Paste(Side),
    Adhesive(Side),
    Silkscreen(Side),
}

/// Everything one layer draws.
pub(super) struct Plot {
    pub(super) surface: Surface,
    pub(super) items: Vec<Item>,
}

/// Move what `gerber` recorded to `plots`, when the export keeps its shapes.
pub(super) fn keep(plots: &mut Option<&mut Vec<Plot>>, surface: Surface, gerber: &mut Gerber) {
    if let (Some(plots), Some(record)) = (plots, gerber.record.take()) {
        plots.push(Plot { surface, items: record.items });
    }
}
