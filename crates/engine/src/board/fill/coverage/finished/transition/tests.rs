use super::*;
use crate::{
    ADD_DRAWING, INITIALIZE_BOARD_SETUP, Session,
    board::{setup::LayerPurpose, track::tests::view},
    schematic::Point,
};
use serde_json::json;

/// Clearance voids shielding plated bores cannot displace a real remote split from the
/// proof budget. The result must retain both pieces and agree with the exact split alone.
#[test]
fn already_excluded_bores_leave_budget_for_a_remote_cut() {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let board = view(&session).target.board;
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"board":board,"copper_layers":2,"expected_revision":session.revision()})).unwrap();
    let outline = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let rect = |x0, y0, x1, y1| [[x0, y0], [x1, y0], [x1, y1], [x0, y1]];
    let stock = rect(0, 0, 30_000_000, 20_000_000).map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    session.apply(ADD_DRAWING, &json!({"board":board,"layer":outline,"closed":true,"points":stock,"expected_revision":session.revision()})).unwrap();
    let view = view(&session);
    let layer = view.setup().unwrap().copper_stack().next().unwrap().layer;
    let geometry = BoardGeometry::cancellable_physical_islands(view, &|| Ok(())).unwrap();
    let canceled = AtomicBool::new(false);
    let mut material = LocalMaterial::new(view, &geometry, &canceled).unwrap_or_else(|_| panic!("expected resolved local material"));

    let plane = Regions::polygon(&rect(1_000_000, 1_000_000, 20_000_000, 12_000_000)).unwrap();
    let count = MAX_PROOF_BOOLEANS + 1;
    let centers = (0..count as i64).map(|i| [2_000_000 + i % 10 * 500_000, 2_000_000 + i / 10 * 500_000]);
    let clearance: Vec<_> = centers.clone().map(|point| Regions::circle(point, 250_000).unwrap()).collect();
    let retained = plane.subtract_enclosed(&clearance).unwrap().unwrap();
    assert_eq!(retained.region_count(), 1);
    material.plated.extend(centers.map(|[x_nm, y_nm]| {
        let at = Point { x_nm, y_nm };
        Contour::capsule(at, at, 75_000.)
    }));
    let splitter = Contour::capsule(Point { x_nm: 14_000_000, y_nm: 800_000 }, Point { x_nm: 14_000_000, y_nm: 12_200_000 }, 200_000.);
    let expected = retained.boolean(&contour_region(&splitter).map_err(Stop::message).unwrap(), Operation::Difference).unwrap();
    assert_eq!(expected.region_count(), 2);
    material.plated.push(splitter);
    let mut budget = Budget::new(MAX_PROOF_BOOLEANS, Some(&canceled));
    let result = material.finish_piece(&retained, retained.bounds_nm().unwrap(), layer, &mut budget);
    let booleans = MAX_PROOF_BOOLEANS - budget.remaining_booleans;
    let scans = MAX_SCANNED_ISLANDS - budget.remaining_candidates;
    let actual = result.unwrap_or_else(|failure| match failure {
        Failure::Unavailable(reason) | Failure::Unsupported(reason) => panic!("{reason} ({booleans} Booleans, {scans} scans)"),
    });
    assert_eq!(actual, expected);
    assert_eq!(booleans, 1, "one exact Difference for the slot; none for the excluded bores");
    assert_eq!(scans, count + 1, "all candidate checks use the existing scan budget");
}
