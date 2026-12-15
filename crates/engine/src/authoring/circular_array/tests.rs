//! Circular pad arrays: positions, numbering, pad angles and refusals.
use super::*;
use serde_json::json;

fn p(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// A footprint with one 2 x 1 mm pad numbered 1 at the origin.
fn session() -> Session {
    let mut session = Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    let Primitive::Pad { mut pad } = session.snapshot().objects[&1].clone() else { panic!("the first object is a pad") };
    (pad.number, pad.center, pad.width_nm, pad.height_nm, pad.rotation) = ("1".into(), p(0, 0), 2_000_000, 1_000_000, 0);
    session.execute(0, Action::Delete { objects: vec![2, 3] }).unwrap();
    session.execute(1, Action::Replace { object: 1, primitive: Primitive::Pad { pad } }).unwrap();
    session
}

/// The pads in the order of their numbers.
fn pads(session: &Session) -> Vec<footprint::RectPad> {
    let mut pads: Vec<_> = session
        .snapshot()
        .objects
        .values()
        .filter_map(|primitive| match primitive {
            Primitive::Pad { pad } => Some(pad.clone()),
            _ => None,
        })
        .collect();
    pads.sort_by(|a, b| ball_grid::natural_cmp(&a.number, &b.number));
    pads
}

fn circle(count: u16, start_degrees: u16, direction: Turn) -> Circle {
    Circle { center: p(1_000_000, 2_000_000), radius_nm: 5_000_000, count, start_degrees, direction, rotate: true }
}

fn place(session: &mut Session, circle: Circle) -> Result<ChangeRecord, String> {
    session.preview(session.revision(), Action::CircularArray { objects: vec![1], circle })?;
    session.execute_change(session.revision(), Action::CircularArray { objects: vec![1], circle })
}

/// Eight pads are numbered from the start angle in the chosen direction, and one Undo removes
/// the array and puts the original back.
#[test]
fn eight_pads_are_numbered_around_the_circle() {
    for (direction, second, last) in [(Turn::Counterclockwise, 135, 45), (Turn::Clockwise, 45, 135)] {
        let mut session = session();
        let before = session.snapshot();
        let revision = session.revision();
        let planned = session.preview(revision, Action::CircularArray { objects: vec![1], circle: circle(8, 90, direction) }).unwrap();
        assert_eq!((session.revision(), session.snapshot().objects.len()), (revision, 1), "a preview changes nothing");
        let done = place(&mut session, circle(8, 90, direction)).unwrap();
        assert_eq!((&planned.added_pads, planned.after_object_count), (&done.added_pads, done.after_object_count));
        let pads = pads(&session);
        assert_eq!(pads.iter().map(|pad| pad.number.as_str()).collect::<Vec<_>>(), ["1", "2", "3", "4", "5", "6", "7", "8"]);
        // The start angle is straight up, where Y is smaller.
        assert_eq!(pads[0].center, p(1_000_000, -3_000_000));
        let at = |degrees: i32| {
            let (sin, cos) = f64::from(degrees).to_radians().sin_cos();
            p(1_000_000 + (5e6 * cos).round() as i64, 2_000_000 - (5e6 * sin).round() as i64)
        };
        assert_eq!((pads[1].center, pads[7].center), (at(second), at(last)));
        assert_eq!(pads[0].rotation, 0, "the first copy keeps its angle");
        session.execute(session.revision(), Action::Undo).unwrap();
        assert_eq!(session.snapshot().objects, before.objects);
    }
}

/// A pad that points away from the centre still does on every copy, also when the pad count does
/// not divide a turn into whole degrees.
#[test]
fn copies_turn_with_the_circle() {
    for count in [6, 7, 12] {
        let mut session = session();
        place(&mut session, circle(count, 0, Turn::Counterclockwise)).unwrap();
        for (copy, pad) in pads(&session).iter().enumerate() {
            let outward = (-(pad.center.y_nm - 2_000_000) as f64).atan2((pad.center.x_nm - 1_000_000) as f64).to_degrees();
            let off = (f64::from(pad.rotation) - outward).rem_euclid(360.);
            assert!(off.min(360. - off) <= 0.5 + 1e-3, "copy {copy} of {count}: {} and {outward}", pad.rotation);
        }
    }
    let mut session = session();
    place(&mut session, Circle { rotate: false, ..circle(7, 30, Turn::Clockwise) }).unwrap();
    assert!(pads(&session).iter().all(|pad| pad.rotation == 0));
}

/// Twelfths of a turn land on exact coordinates, whatever the count they come from.
#[test]
fn twelfths_are_exact() {
    let circle = Circle { center: p(0, 0), ..circle(24, 15, Turn::Clockwise) };
    assert_eq!(circle.position(1).unwrap(), p(5_000_000, 0));
    assert_eq!(circle.position(3).unwrap().y_nm, 2_500_000);
    assert_eq!(circle.position(5).unwrap().x_nm, 2_500_000);
    assert_eq!(circle.position(7).unwrap(), p(0, 5_000_000));
    assert_eq!(circle.position(19).unwrap(), p(0, -5_000_000));
}

/// A group keeps its shape: the second pad stays at the same distance and side of the first.
/// Slots and separate lands turn with their pad.
#[test]
fn a_group_with_slots_turns_as_one() {
    let mut session = session();
    let Primitive::Pad { mut pad } = session.snapshot().objects[&1].clone() else { panic!() };
    (pad.number, pad.center) = ("2".into(), p(3_000_000, 0));
    (pad.width_nm, pad.height_nm) = (3_000_000, 3_000_000);
    (pad.shape, pad.corner_radius_nm) = (footprint::PadShape::Circle, 0);
    pad.copper = footprint::CopperBinding::AllCopper;
    pad.plated_slot = Some(crate::board::slot::PlatedSlot::new(600_000, 1_200_000, 10_500).unwrap());
    session.execute(session.revision(), Action::Insert { primitive: Primitive::Pad { pad } }).unwrap();
    let second = session.snapshot().objects.keys().copied().find(|&id| id != 1).unwrap();
    let circle = circle(4, 0, Turn::Counterclockwise);
    session.execute(session.revision(), Action::CircularArray { objects: vec![1, second], circle }).unwrap();
    let pads = pads(&session);
    assert_eq!(pads.len(), 8);
    let slotted: Vec<_> = pads.iter().filter(|pad| pad.plated_slot.is_some()).collect();
    // Three millimetres outward of each first pad: right, up, left and down.
    assert_eq!(
        slotted.iter().map(|pad| pad.center).collect::<Vec<_>>(),
        [p(9_000_000, 2_000_000), p(1_000_000, -6_000_000), p(-7_000_000, 2_000_000), p(1_000_000, 10_000_000)]
    );
    assert_eq!(slotted.iter().map(|pad| pad.plated_slot.unwrap().dimensions().2).collect::<Vec<_>>(), [10_500, 100_500, 190_500, 280_500]);
}

/// The other pads of a group lie on their own exact circle, also when a copy's angle is not a
/// whole degree. Only the stored pad angles are rounded.
#[test]
fn a_group_keeps_its_shape_at_fractional_angles() {
    for count in [7, 11, 32] {
        let mut session = session();
        let Primitive::Pad { mut pad } = session.snapshot().objects[&1].clone() else { panic!() };
        (pad.number, pad.center) = ("2".into(), p(40_000_000, 0));
        session.execute(session.revision(), Action::Insert { primitive: Primitive::Pad { pad } }).unwrap();
        let second = session.snapshot().objects.keys().copied().find(|&id| id != 1).unwrap();
        let circle = circle(count, 0, Turn::Counterclockwise);
        session.execute(session.revision(), Action::CircularArray { objects: vec![1, second], circle }).unwrap();
        let pads = pads(&session);
        assert_eq!(pads.len(), 2 * usize::from(count));
        for (copy, pair) in pads.chunks(2).enumerate() {
            let angle = 360. * copy as f64 / f64::from(count);
            let (sin, cos) = angle.to_radians().sin_cos();
            for (pad, radius) in pair.iter().zip([5e6, 45e6]) {
                let off = (pad.center.x_nm as f64 - 1e6 - radius * cos).hypot(pad.center.y_nm as f64 - 2e6 + radius * sin);
                assert!(off < 2., "copy {copy} of {count}, pad {}: {off} nm off", pad.number);
                assert_eq!(f64::from(pad.rotation), angle.round() % 360.);
            }
        }
    }
}

/// Requests outside the limits and anything but pads are refused without a change.
#[test]
fn bad_requests_change_nothing() {
    let mut session = session();
    let outline = Item::new(Kind::Footprint).unwrap().objects[&3].clone();
    session.execute(session.revision(), Action::Insert { primitive: outline }).unwrap();
    let other = session.snapshot().objects.keys().copied().find(|&id| id != 1).unwrap();
    let before = session.snapshot();
    let good = circle(8, 0, Turn::Clockwise);
    for (objects, circle) in [
        (vec![1], Circle { count: 1, ..good }),
        (vec![1], Circle { count: u16::MAX, ..good }),
        (vec![1], Circle { start_degrees: 360, ..good }),
        (vec![1], Circle { radius_nm: 0, ..good }),
        (vec![1], Circle { radius_nm: i64::MAX, ..good }),
        (vec![1], Circle { center: p(i64::MAX, 0), ..good }),
        (vec![1, 1], good),
        (vec![1, other], good),
        (vec![], good),
        (vec![99], good),
    ] {
        let refused = session.execute(session.revision(), Action::CircularArray { objects: objects.clone(), circle });
        assert!(refused.is_err(), "{objects:?} {circle:?}");
        assert_eq!(session.snapshot(), before);
    }
    let missing = json!({"operation":"circular_array","objects":[1],"circle":{"center":p(0, 0),"radius_nm":1_000_000,"count":8,"rotate":false}});
    assert!(serde_json::from_value::<Action>(missing).is_err(), "the start angle and direction must be given");
}
