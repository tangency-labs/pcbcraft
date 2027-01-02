//! Drag handles for parameterized rectangles and circles in the definition editors.
//!
//! The functions here only compute geometry: which handles a primitive offers and the primitive
//! that results from dragging one of them. The canvas owns picking, preview and the transaction.
use super::{Point, Primitive, foot};
use pcbcraft_engine::authoring::{Action, Item, rectangle_resize};
use pcbcraft_engine::library_graphics::Geometry;
use std::collections::BTreeMap;

/// One handle of a rectangle or circle. A rectangle handle names the sides it moves: `-1` the
/// minimum side, `1` the maximum side and `0` neither, so corners move two sides and edge
/// midpoints one. A circle handle sits on the circle at one of four compass points and sets
/// the radius.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Handle {
    Rectangle { x: i8, y: i8 },
    Radius(u8),
}

/// The resizable part of a primitive, independent of its schema.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    Rectangle { min: Point, max: Point },
    Circle { center: Point, radius_nm: i64 },
}

/// The handle order: four corners, then the four edge midpoints.
const RECTANGLE: [(i8, i8); 8] = [(-1, -1), (1, -1), (1, 1), (-1, 1), (0, -1), (1, 0), (0, 1), (-1, 0)];

/// Read the resizable shape of a symbol graphic, footprint artwork or legacy primitive.
/// Courtyard artwork, pads, text, arcs, polylines and outlines have no resize handles.
fn shape(primitive: &Primitive) -> Option<Shape> {
    let geometry = |geometry: &Geometry| match *geometry {
        Geometry::Rectangle { min, max } => Some(Shape::Rectangle { min, max }),
        Geometry::Circle { center, radius_nm } => Some(Shape::Circle { center, radius_nm }),
        _ => None,
    };
    match primitive {
        Primitive::Graphic { graphic } => geometry(&graphic.geometry),
        Primitive::Artwork { artwork } if artwork.purpose != foot::GraphicPurpose::Courtyard => geometry(&artwork.graphic.geometry),
        Primitive::Rectangle { min, max } => Some(Shape::Rectangle { min: *min, max: *max }),
        Primitive::Circle { center, radius_nm } => Some(Shape::Circle { center: *center, radius_nm: *radius_nm }),
        _ => None,
    }
}

/// Rebuild `primitive` in its own schema with a new shape, keeping stroke, fill and purpose.
fn with_shape(primitive: &Primitive, shape: Shape) -> Primitive {
    let geometry = match shape {
        Shape::Rectangle { min, max } => Geometry::Rectangle { min, max },
        Shape::Circle { center, radius_nm } => Geometry::Circle { center, radius_nm },
    };
    match (primitive, shape) {
        (Primitive::Graphic { graphic }, _) => {
            let mut graphic = graphic.clone();
            graphic.geometry = geometry;
            Primitive::Graphic { graphic }
        }
        (Primitive::Artwork { artwork }, _) => {
            let mut artwork = artwork.clone();
            artwork.graphic.geometry = geometry;
            Primitive::Artwork { artwork }
        }
        (_, Shape::Rectangle { min, max }) => Primitive::Rectangle { min, max },
        (_, Shape::Circle { center, radius_nm }) => Primitive::Circle { center, radius_nm },
    }
}

/// Midpoint of two coordinates without overflow.
fn middle(a: i64, b: i64) -> i64 {
    ((i128::from(a) + i128::from(b)) / 2) as i64
}

/// Every handle of `primitive` with its model position; empty when it cannot be resized.
pub(crate) fn handles(primitive: &Primitive) -> Vec<(Handle, Point)> {
    match shape(primitive) {
        Some(Shape::Rectangle { min, max }) => RECTANGLE
            .iter()
            .map(|&(x, y)| {
                let at = |side: i8, low: i64, high: i64| match side {
                    -1 => low,
                    1 => high,
                    _ => middle(low, high),
                };
                (Handle::Rectangle { x, y }, Point { x_nm: at(x, min.x_nm, max.x_nm), y_nm: at(y, min.y_nm, max.y_nm) })
            })
            .collect(),
        Some(Shape::Circle { center, radius_nm }) => [(radius_nm, 0), (0, -radius_nm), (-radius_nm, 0), (0, radius_nm)]
            .iter()
            .enumerate()
            .map(|(index, &(dx, dy))| (Handle::Radius(index as u8), Point { x_nm: center.x_nm + dx, y_nm: center.y_nm + dy }))
            .collect(),
        None => Vec::new(),
    }
}

/// The primitive after dragging `handle` of `original` to `at`. A rectangle moves only the
/// sides the handle names; dragging past the opposite side flips it, and the result is stored
/// with `min` below `max`. A circle keeps its centre and takes the distance to `at` as radius.
/// A rectangle without width or height, a zero radius, or a handle that does not belong to
/// this primitive is refused with a message, so the caller can keep the original.
pub(crate) fn resized(original: &Primitive, handle: Handle, at: Point) -> Result<Primitive, String> {
    let shape = match (shape(original), handle) {
        (Some(Shape::Rectangle { min, max }), Handle::Rectangle { x, y }) => {
            let (mut x0, mut x1, mut y0, mut y1) = (min.x_nm, max.x_nm, min.y_nm, max.y_nm);
            match x {
                -1 => x0 = at.x_nm,
                1 => x1 = at.x_nm,
                _ => {}
            }
            match y {
                -1 => y0 = at.y_nm,
                1 => y1 = at.y_nm,
                _ => {}
            }
            if x0 == x1 || y0 == y1 {
                return Err("A rectangle needs a width and a height.".into());
            }
            Shape::Rectangle { min: Point { x_nm: x0.min(x1), y_nm: y0.min(y1) }, max: Point { x_nm: x0.max(x1), y_nm: y0.max(y1) } }
        }
        (Some(Shape::Circle { center, .. }), Handle::Radius(_)) => {
            let radius_nm = ((at.x_nm - center.x_nm) as f64).hypot((at.y_nm - center.y_nm) as f64).round() as i64;
            if radius_nm == 0 {
                return Err("A circle needs a radius.".into());
            }
            Shape::Circle { center, radius_nm }
        }
        _ => return Err("This object cannot be resized with that handle.".into()),
    };
    Ok(with_shape(original, shape))
}

/// The edit one handle drag commits and every primitive it replaces, keyed by ID, for the
/// preview. A rectangle handle uses `resize_rectangle`, so symbol pins attached to a moving side
/// follow it unless `shape_only` is set; a circle handle replaces the circle alone. A handle
/// dragged past the opposite side flips the rectangle, and the engine plan, which sees only the
/// new bounds, would assign the pin moves to the wrong sides, so a crossing drag resizes the
/// shape alone. Errors are those of [`resized`] and of the engine's resize plan, so the caller
/// keeps the original.
pub(crate) fn resize_edit(
    item: &Item,
    object: u64,
    original: &Primitive,
    handle: Handle,
    at: Point,
    shape_only: bool,
) -> Result<(Action, BTreeMap<u64, Primitive>), String> {
    let primitive = resized(original, handle, at)?;
    match (handle, rectangle_resize::corners(&primitive)) {
        (Handle::Rectangle { x, y }, Some((min, max))) => {
            let shape_only = shape_only || crosses(original, x, y, at);
            let changes = rectangle_resize::plan(item, object, min, max, shape_only)?;
            Ok((Action::ResizeRectangle { object, min, max, shape_only }, changes))
        }
        _ => Ok((Action::Replace { object, primitive: primitive.clone() }, BTreeMap::from([(object, primitive)]))),
    }
}

/// Whether dragging the rectangle handle naming sides `x`/`y` to `at` carries a moving side past
/// the opposite one of `original`. As in [`handles`] and [`resized`], `-1` moves the stored first
/// corner and `1` the second, so a rectangle stored with reversed corners is judged by the side
/// its handle actually moves. Any other primitive never crosses.
fn crosses(original: &Primitive, x: i8, y: i8, at: Point) -> bool {
    let Some((a, b)) = rectangle_resize::corners(original) else { return false };
    // The moving coordinate ends on the other side of the fixed one than it started.
    let flips = |moving: i64, fixed: i64, to: i64| to != fixed && (moving < fixed) != (to < fixed);
    let past = |side: i8, to: i64, first: i64, second: i64| match side {
        -1 => flips(first, second, to),
        1 => flips(second, first, to),
        _ => false,
    };
    past(x, at.x_nm, a.x_nm, b.x_nm) || past(y, at.y_nm, a.y_nm, b.y_nm)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcbcraft_engine::library_graphics::{Fill, Graphic};

    fn p(x_nm: i64, y_nm: i64) -> Point {
        Point { x_nm, y_nm }
    }

    fn rectangle() -> Primitive {
        Primitive::Graphic {
            graphic: Graphic { geometry: Geometry::Rectangle { min: p(0, 0), max: p(10, 20) }, stroke_nm: 7, fill: Fill::Background },
        }
    }

    /// Corners move two sides, edge midpoints one; stroke and fill are kept.
    #[test]
    fn rectangle_handles_move_only_their_sides() {
        let handles = handles(&rectangle());
        assert_eq!(handles.len(), 8);
        assert!(handles.contains(&(Handle::Rectangle { x: 1, y: 1 }, p(10, 20))));
        assert!(handles.contains(&(Handle::Rectangle { x: 0, y: -1 }, p(5, 0))));
        let corner = resized(&rectangle(), Handle::Rectangle { x: 1, y: 1 }, p(30, 40)).unwrap();
        let Primitive::Graphic { graphic } = &corner else { panic!("graphic expected") };
        assert_eq!(graphic.geometry, Geometry::Rectangle { min: p(0, 0), max: p(30, 40) });
        assert_eq!((graphic.stroke_nm, graphic.fill), (7, Fill::Background));
        let edge = resized(&rectangle(), Handle::Rectangle { x: -1, y: 0 }, p(-5, 99)).unwrap();
        let Primitive::Graphic { graphic } = edge else { panic!("graphic expected") };
        assert_eq!(graphic.geometry, Geometry::Rectangle { min: p(-5, 0), max: p(10, 20) });
    }

    /// Dragging past the opposite side flips the rectangle into normal form; a zero width is refused.
    #[test]
    fn rectangle_flips_and_refuses_zero_size() {
        let flipped = resized(&rectangle(), Handle::Rectangle { x: 1, y: 0 }, p(-10, 0)).unwrap();
        let Primitive::Graphic { graphic } = flipped else { panic!("graphic expected") };
        assert_eq!(graphic.geometry, Geometry::Rectangle { min: p(-10, 0), max: p(0, 20) });
        assert!(resized(&rectangle(), Handle::Rectangle { x: 1, y: 0 }, p(0, 5)).is_err());
        assert!(resized(&rectangle(), Handle::Radius(0), p(0, 5)).is_err());
    }

    /// A side handle carries the pins attached to its side; dragged past the opposite side, it
    /// resizes the shape alone, so no pin moves with the flipped bounds.
    #[test]
    fn crossing_drag_resizes_the_shape_alone() {
        use pcbcraft_engine::authoring::Kind;
        use pcbcraft_engine::schematic::{ElectricalType, PinAppearance, PinOrientation};
        const S: i64 = 2_540_000;
        let pin = |x_nm, orientation| Primitive::Pin {
            number: "1".into(),
            name: None,
            electrical_type: ElectricalType::Passive,
            alternates: Vec::new(),
            internal_pull: None,
            pull_resistance_range: None,
            at: p(x_nm, 0),
            appearance: Some(PinAppearance { orientation, ..Default::default() }),
        };
        let body = Primitive::Rectangle { min: p(-2 * S, -2 * S), max: p(2 * S, 2 * S) };
        let mut item = Item::new(Kind::Symbol).unwrap();
        item.objects = BTreeMap::from([(1, body.clone()), (2, pin(-3 * S, PinOrientation::Right)), (3, pin(3 * S, PinOrientation::Left))]);
        let left = Handle::Rectangle { x: -1, y: 0 };
        let (action, changes) = resize_edit(&item, 1, &body, left, p(-3 * S, 0), false).unwrap();
        assert!(matches!(action, Action::ResizeRectangle { shape_only: false, .. }));
        assert_eq!(changes[&2].anchor(), p(-4 * S, 0));
        let (action, changes) = resize_edit(&item, 1, &body, left, p(3 * S, 0), false).unwrap();
        assert!(matches!(action, Action::ResizeRectangle { shape_only: true, .. }));
        assert_eq!(changes.keys().copied().collect::<Vec<_>>(), vec![1], "no pin follows a crossing drag");

        // Stored with reversed corners, the `-1` handle sits on the right side at 2S.
        let reversed = Primitive::Rectangle { min: p(2 * S, 2 * S), max: p(-2 * S, -2 * S) };
        item.objects.insert(1, reversed.clone());
        let (action, changes) = resize_edit(&item, 1, &reversed, left, p(3 * S, 0), false).unwrap();
        assert!(matches!(action, Action::ResizeRectangle { shape_only: false, .. }), "outward drag does not cross");
        assert_eq!(changes[&3].anchor(), p(4 * S, 0), "the right pin follows its side");
        assert!(!changes.contains_key(&2), "the left pin stays");
        let (action, changes) = resize_edit(&item, 1, &reversed, left, p(-3 * S, 0), false).unwrap();
        assert!(matches!(action, Action::ResizeRectangle { shape_only: true, .. }), "drag past the left side crosses");
        assert_eq!(changes.keys().copied().collect::<Vec<_>>(), vec![1], "no pin follows a crossing drag");
    }

    /// A circle keeps its centre and takes the rounded distance as radius; zero is refused.
    #[test]
    fn circle_radius_follows_the_handle() {
        let circle = Primitive::Circle { center: p(100, 100), radius_nm: 10 };
        assert_eq!(handles(&circle)[1], (Handle::Radius(1), p(100, 90)));
        assert_eq!(resized(&circle, Handle::Radius(0), p(130, 140)).unwrap(), Primitive::Circle { center: p(100, 100), radius_nm: 50 });
        assert!(resized(&circle, Handle::Radius(2), p(100, 100)).is_err());
    }

    /// Footprint artwork keeps its purpose; courtyard artwork, lines and legacy outlines have no handles.
    #[test]
    fn only_rectangles_and_circles_outside_the_courtyard_have_handles() {
        let artwork = |purpose| Primitive::Artwork {
            artwork: foot::Artwork::new(
                purpose,
                Graphic { geometry: Geometry::Circle { center: p(0, 0), radius_nm: 5 }, stroke_nm: 1, fill: Fill::None },
            ),
        };
        let silkscreen = resized(&artwork(foot::GraphicPurpose::Silkscreen), Handle::Radius(0), p(8, 0)).unwrap();
        let Primitive::Artwork { artwork: resized_artwork } = silkscreen else { panic!("artwork expected") };
        assert_eq!(resized_artwork.purpose, foot::GraphicPurpose::Silkscreen);
        assert!(handles(&artwork(foot::GraphicPurpose::Courtyard)).is_empty());
        assert!(handles(&Primitive::Line { from: p(0, 0), to: p(1, 1) }).is_empty());
    }
}
