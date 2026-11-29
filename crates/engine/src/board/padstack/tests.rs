use super::*;

const CENTER: Point = Point { x_nm: 1_251_003, y_nm: -933_011 };
const FRONT_LAND: LandGeometry =
    LandGeometry { width_nm: 1_500_000, height_nm: 1_500_000, rotation: 0, shape: PadShape::Circle, corner_radius_nm: 0 };
const OPPOSITE_LAND: LandGeometry =
    LandGeometry { width_nm: 2_500_000, height_nm: 2_500_000, rotation: 25, shape: PadShape::Rectangle, corner_radius_nm: 0 };
const DRILL_NM: i64 = 850_000;

/// Two independent board setups use different physical UUIDs. Flipping swaps the special land
/// while the through drill still spans the board in the same physical order.
#[test]
fn plated_stack_resolves_different_surfaces_and_one_hole_on_two_boards() {
    let pad = PlatedPadStack::new(CENTER, FRONT_LAND, Some(OPPOSITE_LAND), DRILL_NM).unwrap();
    let origin = Point { x_nm: 24_711_000, y_nm: 18_921_000 };
    let first = BoardSetup::preset(2).unwrap();
    let second = BoardSetup::preset(4).unwrap();
    let foreign = second.layers()[0].id;
    for setup in [&first, &second] {
        for bottom in [false, true] {
            let (x, y) = super::super::rotate(if bottom { -CENTER.x_nm } else { CENTER.x_nm }, CENTER.y_nm, 53);
            let expected_center = Point { x_nm: origin.x_nm + x, y_nm: origin.y_nm + y };
            let stack = pad.resolve(setup, origin, 53, bottom).unwrap();
            let order = stack.copper_layers();
            assert_eq!(order.len(), if std::ptr::eq(setup, &first) { 2 } else { 4 });
            assert_eq!(stack.drill(), (expected_center, DRILL_NM, order));
            let opposite = if bottom { order[0] } else { *order.last().unwrap() };
            for layer in order {
                let land = stack.copper_land_on(*layer).unwrap();
                let expected = if *layer == opposite { OPPOSITE_LAND } else { FRONT_LAND };
                assert_eq!(land.center, expected_center);
                assert_eq!(land.shape, expected.shape);
                assert_eq!(land.size_nm, (expected.width_nm, expected.height_nm));
                let corners = expected.local_corners(CENTER).map(|point| {
                    let (x, y) = super::super::rotate(if bottom { -point.x_nm } else { point.x_nm }, point.y_nm, 53);
                    Point { x_nm: origin.x_nm + x, y_nm: origin.y_nm + y }
                });
                assert_eq!(land.corners, corners);
            }
            let technical = setup.layers().iter().find(|layer| layer.side.is_some() && !order.contains(&layer.id)).unwrap().id;
            assert!(stack.copper_land_on(technical).is_none());
            if std::ptr::eq(setup, &first) {
                assert!(stack.copper_land_on(foreign).is_none());
            }
        }
    }
}

/// Keep a bad override from falling back to default copper or silently widening the drill.
#[test]
fn rejects_invalid_opposite_geometry_and_unsafe_placement() {
    let too_small = LandGeometry { width_nm: DRILL_NM, ..OPPOSITE_LAND };
    assert!(PlatedPadStack::new(CENTER, FRONT_LAND, Some(too_small), DRILL_NM).unwrap_err().contains("opposite"));
    assert!(PlatedPadStack::new(CENTER, too_small, Some(OPPOSITE_LAND), DRILL_NM).unwrap_err().contains("default"));
    assert!(PlatedPadStack::new(CENTER, FRONT_LAND, Some(OPPOSITE_LAND), 0).is_err());

    let stack = PlatedPadStack::new(CENTER, FRONT_LAND, None, DRILL_NM).unwrap();
    let setup = BoardSetup::preset(2).unwrap();
    assert!(stack.resolve(&setup, Point { x_nm: i64::MAX, y_nm: 0 }, 0, false).is_err());
    assert!(stack.resolve(&setup, CENTER, 360, false).is_err());
    let resolved = stack.resolve(&setup, CENTER, 0, false).unwrap();
    let [front, back] = resolved.copper_layers() else { panic!("expected two copper layers") };
    assert_eq!(resolved.copper_land_on(*front), resolved.copper_land_on(*back));
}
