//! Resizing a body rectangle and moving the symbol pins attached to the sides that move.
//!
//! [`plan`] is pure: it returns the replacement primitives for one resize, so the canvas can
//! preview exactly what [`Action::ResizeRectangle`](super::Action::ResizeRectangle) commits.
use super::{Item, Point, Primitive, footprint};
use crate::library_graphics::Geometry;
use crate::schematic::{GRID_NM, PinAppearance};
use std::collections::BTreeMap;

/// The corners of a resizable rectangle primitive, or `None` for any other primitive.
/// Courtyard artwork is excluded, matching the editor, which offers it no resize handles.
pub fn corners(primitive: &Primitive) -> Option<(Point, Point)> {
    let geometry = |geometry: &Geometry| match *geometry {
        Geometry::Rectangle { min, max } => Some((min, max)),
        _ => None,
    };
    match primitive {
        Primitive::Graphic { graphic } => geometry(&graphic.geometry),
        Primitive::Artwork { artwork } if artwork.purpose != footprint::GraphicPurpose::Courtyard => geometry(&artwork.graphic.geometry),
        Primitive::Rectangle { min, max } => Some((*min, *max)),
        _ => None,
    }
}

/// Rebuild a rectangle primitive with new corners, keeping its schema, stroke, fill and purpose.
fn with_corners(primitive: &Primitive, min: Point, max: Point) -> Primitive {
    match primitive {
        Primitive::Graphic { graphic } => {
            let mut graphic = graphic.clone();
            graphic.geometry = Geometry::Rectangle { min, max };
            Primitive::Graphic { graphic }
        }
        Primitive::Artwork { artwork } => {
            let mut artwork = artwork.clone();
            artwork.graphic.geometry = Geometry::Rectangle { min, max };
            Primitive::Artwork { artwork }
        }
        _ => Primitive::Rectangle { min, max },
    }
}

/// One side of a rectangle: the axis it is perpendicular to and whether it is the minimum side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Side {
    /// `true` for the left/right sides (moved along X), `false` for top/bottom.
    vertical: bool,
    /// `true` for the side at the minimum coordinate.
    low: bool,
}

/// Find the side whose edge segment one end of the pin's integrated lead lies on, with the
/// other end strictly outside that side, so the lead points outward from the body. A lead that
/// runs along a side or into the body is not attached.
fn attached_side(at: Point, appearance: &PinAppearance, min: Point, max: Point) -> Option<Side> {
    let end = appearance.end(at);
    let sides = [
        Side { vertical: true, low: true },
        Side { vertical: true, low: false },
        Side { vertical: false, low: true },
        Side { vertical: false, low: false },
    ];
    sides.into_iter().find(|side| {
        let across = |p: Point| if side.vertical { p.x_nm } else { p.y_nm };
        let along = if side.vertical { at.y_nm } else { at.x_nm };
        let span = if side.vertical { min.y_nm..=max.y_nm } else { min.x_nm..=max.x_nm };
        let edge = across(if side.low { min } else { max });
        // Outside a minimum side lies below its coordinate, outside a maximum side above it.
        let beyond = |c: i64| if side.low { c < edge } else { c > edge };
        let (a, b) = (across(at), across(end));
        span.contains(&along) && (a == edge && beyond(b) || b == edge && beyond(a))
    })
}

/// Plan the resize of rectangle `object` to `min`/`max` in the active drawing.
///
/// The result maps `object` to the resized rectangle and, unless `shape_only` is set, each
/// attached pin to its moved copy. A pin is attached to a side when one end of its integrated
/// lead lies on that edge segment (corners included) and the lead points outward from that side.
/// Each side's pins move by that side's own change along its axis, so a corner change moves the
/// pins of both sides and pins on unchanged sides stay put. A pin whose position along the side
/// falls outside the resized side is left in place; the rectangle is still resized and the usual
/// document validation judges the result. Other rectangles and other units are never touched.
/// Stored corners in either order are read as the same rectangle, so a legacy rectangle with
/// reversed corners classifies its pins like an ordered one.
///
/// # Errors
/// Refuses an unknown object, a primitive that is not a resizable rectangle, corners without
/// width or height, coordinate overflow, and a resize that would move a pin whose coordinate
/// on the moving axis lies on the schematic grid ([`GRID_NM`]) by a step off that grid; the
/// caller can then move the side by whole grid steps or resize the shape alone.
pub fn plan(item: &Item, object: u64, min: Point, max: Point, shape_only: bool) -> Result<BTreeMap<u64, Primitive>, String> {
    let original = item.objects.get(&object).ok_or("Unknown primitive ID.")?;
    let (a, b) = corners(original).ok_or("Only a rectangle can be resized by its sides.")?;
    let old_min = Point { x_nm: a.x_nm.min(b.x_nm), y_nm: a.y_nm.min(b.y_nm) };
    let old_max = Point { x_nm: a.x_nm.max(b.x_nm), y_nm: a.y_nm.max(b.y_nm) };
    if min.x_nm >= max.x_nm || min.y_nm >= max.y_nm {
        return Err("A rectangle needs a width and a height, with min below max.".into());
    }
    let mut changes = BTreeMap::from([(object, with_corners(original, min, max))]);
    if shape_only {
        return Ok(changes);
    }
    let delta = |side: Side| match (side.vertical, side.low) {
        (true, true) => min.x_nm.checked_sub(old_min.x_nm),
        (true, false) => max.x_nm.checked_sub(old_max.x_nm),
        (false, true) => min.y_nm.checked_sub(old_min.y_nm),
        (false, false) => max.y_nm.checked_sub(old_max.y_nm),
    };
    for (&id, primitive) in &item.objects {
        let Primitive::Pin { number, at, appearance: Some(appearance), .. } = primitive else { continue };
        let Some(side) = attached_side(*at, appearance, old_min, old_max) else { continue };
        let step = delta(side).ok_or("Coordinate overflow.")?;
        // Keep pins that would leave the shortened side where they are.
        let (along, span) = if side.vertical { (at.y_nm, (min.y_nm, max.y_nm)) } else { (at.x_nm, (min.x_nm, max.x_nm)) };
        if step == 0 || !(span.0..=span.1).contains(&along) {
            continue;
        }
        // A pin on the grid stays on it: an edge that started off the grid cannot carry it off.
        let across = if side.vertical { at.x_nm } else { at.y_nm };
        if across % GRID_NM == 0 && step % GRID_NM != 0 {
            return Err(format!(
                "Resizing would move pin {number} off the 1.27 mm schematic grid. Move the side by whole grid steps, or resize the shape alone."
            ));
        }
        let offset = if side.vertical { Point { x_nm: step, y_nm: 0 } } else { Point { x_nm: 0, y_nm: step } };
        changes.insert(id, primitive.translated(offset)?);
    }
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authoring::{Action, Kind, Session};
    use crate::schematic::{ElectricalType, PinOrientation};

    const STEP: i64 = 2_540_000;

    fn p(x_nm: i64, y_nm: i64) -> Point {
        Point { x_nm, y_nm }
    }

    fn pin(number: &str, at: Point, orientation: PinOrientation) -> Primitive {
        Primitive::Pin {
            number: number.into(),
            name: None,
            electrical_type: ElectricalType::Passive,
            alternates: Vec::new(),
            internal_pull: None,
            pull_resistance_range: None,
            at,
            appearance: Some(PinAppearance { orientation, ..Default::default() }),
        }
    }

    /// A body from (-2,-3) to (2,3) grid steps with three left pins, one right pin, one top pin
    /// and a second rectangle; IDs: 1 body, 2-4 left, 5 right, 6 top, 7 other rectangle.
    fn session() -> Session {
        let mut item = Item::new(Kind::Symbol).unwrap();
        item.objects = BTreeMap::from([
            (1, Primitive::Rectangle { min: p(-2 * STEP, -3 * STEP), max: p(2 * STEP, 3 * STEP) }),
            (2, pin("1", p(-3 * STEP, -2 * STEP), PinOrientation::Right)),
            (3, pin("2", p(-3 * STEP, 0), PinOrientation::Right)),
            (4, pin("3", p(-3 * STEP, 2 * STEP), PinOrientation::Right)),
            (5, pin("4", p(3 * STEP, 0), PinOrientation::Left)),
            (6, pin("5", p(0, -4 * STEP), PinOrientation::Down)),
            (7, Primitive::Rectangle { min: p(-STEP, -STEP), max: p(STEP, STEP) }),
        ]);
        item.allocation.object = 7;
        Session::new(item, false).unwrap()
    }

    fn at(session: &Session, id: u64) -> Point {
        session.snapshot().objects[&id].anchor()
    }

    /// Over `app.library_edit`, a left-side resize moves only the left pins, in one undo step.
    #[test]
    fn left_side_resize_moves_left_pins_in_one_step() {
        let mut s = session();
        let before = s.snapshot().objects.clone();
        let action: Action = serde_json::from_value(serde_json::json!({
            "operation": "resize_rectangle",
            "object": 1,
            "min": {"x_nm": -4 * STEP, "y_nm": -3 * STEP},
            "max": {"x_nm": 2 * STEP, "y_nm": 3 * STEP}
        }))
        .unwrap();
        let record = s.execute_change(s.revision(), action).unwrap();
        assert_eq!(record.operation, "resize_rectangle");
        for (id, y) in [(2, -2), (3, 0), (4, 2)] {
            assert_eq!(at(&s, id), p(-5 * STEP, y * STEP), "left pin {id} follows");
        }
        for id in [5, 6, 7] {
            assert_eq!(s.snapshot().objects[&id], before[&id], "object {id} stays");
        }
        s.execute(s.revision(), Action::Undo).unwrap();
        assert_eq!(s.snapshot().objects, before);
    }

    /// A corner change moves the pins of both sides; `shape_only` keeps every pin in place.
    #[test]
    fn corner_resize_moves_both_sides_and_shape_only_moves_none() {
        let mut s = session();
        let before = s.snapshot().objects.clone();
        let action = |shape_only| Action::ResizeRectangle { object: 1, min: p(-3 * STEP, -4 * STEP), max: p(2 * STEP, 3 * STEP), shape_only };
        s.execute(s.revision(), action(false)).unwrap();
        assert_eq!(at(&s, 3), p(-4 * STEP, 0));
        assert_eq!(at(&s, 6), p(0, -5 * STEP));
        assert_eq!(s.snapshot().objects[&5], before[&5]);
        s.execute(s.revision(), Action::Undo).unwrap();
        s.execute(s.revision(), action(true)).unwrap();
        for id in 2..=6 {
            assert_eq!(s.snapshot().objects[&id], before[&id], "pin {id} stays with shape_only");
        }
        assert_eq!(s.snapshot().objects[&1], Primitive::Rectangle { min: p(-3 * STEP, -4 * STEP), max: p(2 * STEP, 3 * STEP) });
    }

    /// Pins outside a shortened side stay; resizing an inner rectangle moves no body pin, and
    /// non-rectangles or empty sizes are refused.
    #[test]
    fn shortened_sides_other_rectangles_and_invalid_sizes() {
        let s = session();
        let item = s.snapshot();
        // The top moves down two steps, past pin 2 at y=-2, while the left side moves out.
        let changes = plan(&item, 1, p(-3 * STEP, -STEP), p(2 * STEP, 3 * STEP), false).unwrap();
        assert!(!changes.contains_key(&2), "pin above the shortened side stays");
        assert_eq!(changes[&3].anchor(), p(-4 * STEP, 0));
        let inner = plan(&item, 7, p(-2 * STEP, -STEP), p(STEP, STEP), false).unwrap();
        assert_eq!(inner.keys().copied().collect::<Vec<_>>(), vec![7]);
        assert!(plan(&item, 2, p(0, 0), p(STEP, STEP), false).is_err());
        assert!(plan(&item, 1, p(0, 0), p(0, STEP), false).is_err());
        assert!(plan(&item, 99, p(0, 0), p(STEP, STEP), false).is_err());
    }

    /// Reversed stored corners classify pins like ordered ones, and an off-grid edge step that
    /// would carry an on-grid pin off the grid is refused unless only the shape is resized.
    #[test]
    fn reversed_corners_and_off_grid_steps() {
        let s = session();
        let mut item = Item::clone(&s.snapshot());
        item.objects.insert(1, Primitive::Rectangle { min: p(2 * STEP, 3 * STEP), max: p(-2 * STEP, -3 * STEP) });
        let changes = plan(&item, 1, p(-3 * STEP, -3 * STEP), p(2 * STEP, 3 * STEP), false).unwrap();
        assert_eq!(changes[&3].anchor(), p(-4 * STEP, 0), "left pin of a reversed rectangle follows");
        let off = p(-2 * STEP - GRID_NM / 2, -3 * STEP);
        let error = plan(&item, 1, off, p(2 * STEP, 3 * STEP), false).unwrap_err();
        assert!(error.contains("off the 1.27 mm schematic grid"), "{error}");
        assert_eq!(plan(&item, 1, off, p(2 * STEP, 3 * STEP), true).unwrap().len(), 1);
    }

    /// A pin whose connection end sits on the edge with its lead pointing outward is attached;
    /// a lead into the body, along a side or beyond the edge segment is not.
    #[test]
    fn reversed_lead_on_the_edge_is_attached() {
        let (min, max) = (p(-2 * STEP, -2 * STEP), p(2 * STEP, 2 * STEP));
        let lead = |orientation| PinAppearance { orientation, length_nm: STEP, ..Default::default() };
        let left = Side { vertical: true, low: true };
        assert_eq!(attached_side(p(-2 * STEP, 0), &lead(PinOrientation::Left), min, max), Some(left));
        assert_eq!(attached_side(p(-3 * STEP, 0), &lead(PinOrientation::Right), min, max), Some(left));
        assert_eq!(attached_side(p(-2 * STEP, 0), &lead(PinOrientation::Right), min, max), None, "lead into the body");
        assert_eq!(attached_side(p(-2 * STEP, 0), &lead(PinOrientation::Down), min, max), None, "lead along the side");
        assert_eq!(attached_side(p(-3 * STEP, 5 * STEP), &lead(PinOrientation::Right), min, max), None, "beyond the edge segment");
    }
}
