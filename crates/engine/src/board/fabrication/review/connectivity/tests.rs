//! Package-level connectivity cases built directly from plotted marks, without a board: how pad
//! names, polygon pads, profile marks and holes in a large plane decide contact.
use super::extract::{Island, WORK_BUDGET, extract, extract_within, loops_meet, strip_offset, touches};
use super::{Expected, GapKind, Group, NetRef, PadRef, Verdict, compare};
use crate::board::fabrication::review::{Layer, LayerRole, Mark, Package, PadMarks};
use crate::schematic::Point;
use pcbcraft_geometry::planar::{Operation, Regions};
use std::collections::BTreeSet;

const MM: i64 = 1_000_000;

fn at(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// A plot or drill layer with no tool table.
fn layer(role: LayerRole, copper: Option<u8>, marks: Vec<Mark>, pads: Vec<PadMarks>) -> Layer {
    Layer { name: String::new(), role, copper, drilled: None, panel_copies: 0, marks, tools: Vec::new(), pads }
}

/// A square board profile from the origin, drawn as four strokes.
fn profile(side: i64) -> Layer {
    let corners = [at(0, 0), at(side, 0), at(side, side), at(0, side)];
    let marks = (0..4).map(|index| Mark::Stroke { ends: [corners[index], corners[(index + 1) % 4]], diameter_nm: 100_000 }).collect();
    layer(LayerRole::Profile, None, marks, Vec::new())
}

fn package(layers: Vec<Layer>) -> Package {
    Package { generator_version: String::new(), selected_outputs: false, origin_record: None, layers, findings: Vec::new(), bounds: None }
}

fn pad(reference: &str, pin: &str, marks: std::ops::Range<usize>) -> PadMarks {
    PadMarks { reference: reference.into(), pin: pin.into(), marks }
}

fn square(center: Point, side: i64) -> Mark {
    Mark::Rectangle { center, size_nm: [side, side] }
}

fn pad_ref(reference: &str, pad: &str) -> PadRef {
    PadRef { reference: reference.into(), pad: pad.into() }
}

/// Expected nets, each a name and its pads as `(reference, pad)`.
fn expected(nets: &[(&str, &[(&str, &str)])]) -> Expected {
    let mut expected = Expected::default();
    for (group, (name, pads)) in nets.iter().enumerate() {
        expected.groups.push(Group { net: NetRef { net: Some((*name).into()), net_id: None }, is_net: true });
        for (reference, pad) in *pads {
            expected.pads.insert(((*reference).into(), (*pad).into()), group);
            expected.references.insert((*reference).into());
        }
    }
    expected
}

/// One pad name drawn as two separate pieces, of which only one reaches the net's other pad,
/// is an open: the name does not join its pieces. With both pieces on the track it matches.
#[test]
fn a_split_pad_with_one_piece_off_the_net_is_an_open() {
    let nets = expected(&[("N", &[("R1", "1"), ("R2", "1")])]);
    let plot = |second_half: Point| {
        let marks = vec![
            square(at(4 * MM, 10 * MM), MM),
            square(second_half, MM),
            square(at(16 * MM, 10 * MM), MM),
            Mark::Stroke { ends: [at(4 * MM, 10 * MM), at(16 * MM, 10 * MM)], diameter_nm: 200_000 },
        ];
        let pads = vec![pad("R1", "1", 0..2), pad("R2", "1", 2..3)];
        package(vec![profile(20 * MM), layer(LayerRole::TopCopper, Some(1), marks, pads)])
    };

    let report = compare(&nets, &extract(&plot(at(4 * MM, 14 * MM))).unwrap());
    assert_eq!(report.verdict, Verdict::Mismatch, "{report:#?}");
    let [open] = &report.opens[..] else { panic!("one open: {report:#?}") };
    assert_eq!(open.fragments, [vec![pad_ref("R1", "1")], vec![pad_ref("R1", "1"), pad_ref("R2", "1")]]);
    assert!(report.shorts.is_empty() && report.missing_pads.is_empty());

    let report = compare(&nets, &extract(&plot(at(10 * MM, 10 * MM))).unwrap());
    assert_eq!(report.verdict, Verdict::Match, "{report:#?}");
}

/// A U-shaped pad's vertex mean lies in its notch, where another net's track runs. The track
/// stays clear of the pad, so the nets are not shorted.
#[test]
fn a_track_in_a_u_shaped_pads_notch_is_not_a_short() {
    let u = [(2, 2), (8, 2), (8, 8), (6, 8), (6, 4), (4, 4), (4, 8), (2, 8)].map(|(x, y)| at(x * MM, y * MM));
    let marks = vec![
        Mark::Polygon(Box::new(u)),
        Mark::Stroke { ends: [at(5 * MM, 5 * MM + MM / 2), at(5 * MM, 18 * MM)], diameter_nm: 400_000 },
        square(at(5 * MM, 18 * MM), MM),
    ];
    let pads = vec![pad("R1", "1", 0..1), pad("R2", "1", 2..3)];
    let found = extract(&package(vec![profile(20 * MM), layer(LayerRole::TopCopper, Some(1), marks, pads)])).unwrap();
    let report = compare(&expected(&[("A", &[("R1", "1")]), ("B", &[("R2", "1")])]), &found);
    assert_eq!(report.verdict, Verdict::Match, "{report:#?}");
}

/// A profile drawn with anything but strokes leaves the board's extent unknown.
#[test]
fn a_profile_flash_is_unsupported_geometry() {
    let mut outline = profile(20 * MM);
    outline.marks.push(square(at(10 * MM, 10 * MM), MM));
    let copper = layer(LayerRole::TopCopper, Some(1), vec![square(at(5 * MM, 5 * MM), MM)], vec![pad("R1", "1", 0..1)]);
    let gap = extract(&package(vec![outline, copper])).unwrap_err();
    assert_eq!(gap.kind, GapKind::UnsupportedGeometry, "{gap:?}");
    assert!(gap.message.contains("profile"), "{}", gap.message);
}

/// A plane with a grid of round antipads: vias and slots inside the antipads, including one
/// that only touches an antipad's edge, do not meet the plane, and the boundary index decides
/// each of them without a Boolean; vias on the copper or across an antipad's edge do.
#[test]
fn holes_in_plane_antipads_are_decided_from_the_boundary_index() {
    const PITCH: i64 = 2_500_000;
    const ANTIPAD: i64 = 1_200_000;
    const VIA: i64 = 400_000;
    let centres: Vec<Point> = (0..12).flat_map(|row| (0..12).map(move |column| at(2 * MM + column * PITCH, 2 * MM + row * PITCH))).collect();
    let antipads: Vec<Regions> = centres.iter().map(|c| Regions::circle([c.x_nm, c.y_nm], ANTIPAD).unwrap()).collect();
    let plane = Regions::polygon(&[[0, 0], [32 * MM, 0], [32 * MM, 32 * MM], [0, 32 * MM]])
        .unwrap()
        .boolean(&Regions::union_all(&antipads).unwrap(), Operation::Difference)
        .unwrap();
    let island = Island::new(0, plane).unwrap().expect("plane material");
    let check = |mark: Mark| {
        let shape = match &mark {
            Mark::Stroke { ends: [a, b], diameter_nm } if a == b => Regions::circle([a.x_nm, a.y_nm], *diameter_nm).unwrap(),
            Mark::Stroke { ends: [a, b], diameter_nm } => {
                Regions::rounded_core(&[[a.x_nm, a.y_nm], [b.x_nm, b.y_nm]], *diameter_nm as f64 / 2.).unwrap()
            }
            _ => panic!("the hole test only builds strokes"),
        };
        touches(&island, &mark, &shape).unwrap()
    };
    let via = |x_nm: i64, y_nm: i64| Mark::Stroke { ends: [at(x_nm, y_nm); 2], diameter_nm: VIA };
    let tangent = ANTIPAD / 2 - VIA / 2;
    for c in &centres {
        let (x, y) = (c.x_nm, c.y_nm);
        for (mark, contact) in [
            (via(x, y), false),
            (via(x + tangent, y), false),
            (Mark::Stroke { ends: [at(x - 200_000, y), at(x + 200_000, y)], diameter_nm: 200_000 }, false),
            (via(x + PITCH / 2, y), true),
            (via(x, y + ANTIPAD / 2), true),
        ] {
            assert_eq!(check(mark.clone()), contact, "{mark:?}");
        }
        let ends = [[x as f64, y as f64]; 2];
        assert_eq!(island.outline.stroke_near(ends, VIA as f64 / 2.), Some(false), "a centred via needs no Boolean");
    }
}

/// A closed profile loop through `corners`, drawn as strokes.
fn outline_loop(corners: &[Point]) -> Vec<Mark> {
    (0..corners.len()).map(|index| Mark::Stroke { ends: [corners[index], corners[(index + 1) % corners.len()]], diameter_nm: 100_000 }).collect()
}

/// A pad whose only flash lies outside the profile has no copper left after clipping, so it is
/// missing rather than present on a piece of its own.
#[test]
fn a_pad_clipped_away_by_the_profile_is_missing() {
    let marks = vec![square(at(5 * MM, 5 * MM), MM), square(at(30 * MM, 30 * MM), MM)];
    let pads = vec![pad("R1", "1", 0..1), pad("R2", "1", 1..2)];
    let found = extract(&package(vec![profile(20 * MM), layer(LayerRole::TopCopper, Some(1), marks, pads)])).unwrap();
    assert_eq!(found.pads.get(&("R2".to_owned(), "1".to_owned())), Some(&Vec::new()), "the name is read but has no copper");

    let report = compare(&expected(&[("A", &[("R1", "1")]), ("B", &[("R2", "1")])]), &found);
    assert_eq!(report.verdict, Verdict::Mismatch, "{report:#?}");
    let [missing] = &report.missing_pads[..] else { panic!("one missing pad: {report:#?}") };
    assert_eq!(missing.pad, pad_ref("R2", "1"));
    assert!(report.opens.is_empty() && report.shorts.is_empty());
}

/// Two profile loops that cross along their edges share no vertex, but the board they bound
/// under the even-odd rule is not a nesting of cut-outs, so its extent is unsupported.
#[test]
fn crossing_profile_loops_are_unsupported_geometry() {
    let first = outline_loop(&[at(0, 0), at(10 * MM, 0), at(10 * MM, 10 * MM), at(0, 10 * MM)]);
    let second = outline_loop(&[at(5 * MM, 5 * MM), at(15 * MM, 5 * MM), at(15 * MM, 15 * MM), at(5 * MM, 15 * MM)]);
    let outline = layer(LayerRole::Profile, None, [first, second].concat(), Vec::new());
    let copper = layer(LayerRole::TopCopper, Some(1), vec![square(at(12 * MM, 12 * MM), MM)], vec![pad("R1", "1", 0..1)]);
    let gap = extract(&package(vec![outline, copper])).unwrap_err();
    assert_eq!(gap.kind, GapKind::UnsupportedGeometry, "{gap:?}");
    assert!(gap.message.contains("cross"), "{}", gap.message);
}

/// A closed loop whose strokes run back along one line encloses no board, so the check stops
/// instead of clipping every pad away.
#[test]
fn a_profile_loop_without_area_is_unsupported_geometry() {
    let outline = layer(LayerRole::Profile, None, outline_loop(&[at(0, 0), at(MM, 0), at(2 * MM, 0)]), Vec::new());
    let copper = layer(LayerRole::TopCopper, Some(1), vec![square(at(MM, 0), MM / 2)], vec![pad("R1", "1", 0..1)]);
    let gap = extract(&package(vec![outline, copper])).unwrap_err();
    assert_eq!(gap.kind, GapKind::UnsupportedGeometry, "{gap:?}");
}

/// A closed square loop at `(x, y)`, its first corner repeated at the end.
fn closed_square(x: i64, y: i64, side: i64) -> Vec<Point> {
    vec![at(x, y), at(x + side, y), at(x + side, y + side), at(x, y + side), at(x, y)]
}

/// Disjoint loops in a row are swept by their envelopes' left edges, so only neighbours are
/// compared: 100 loops fit a budget of 1,000 that every pair (4,950) would exceed.
#[test]
fn a_row_of_disjoint_profile_loops_is_checked_without_comparing_every_pair() {
    let row: Vec<_> = (0..100).map(|index| closed_square(index * MM, 0, MM / 2)).collect();
    assert_eq!(loops_meet(&row, 1_000), Some(false));
}

/// Loops whose envelopes share one column must be compared pairwise; past the budget the check
/// gives no answer, which the package check reports as unsupported geometry.
#[test]
fn a_column_of_profile_loops_past_the_budget_gives_no_answer() {
    let column: Vec<_> = (0..100).map(|index| closed_square(0, index * MM, MM / 2)).collect();
    assert_eq!(loops_meet(&column, 1_000), None);
    assert_eq!(loops_meet(&column, 1_000_000), Some(false));
    let crossing = [closed_square(0, 0, 10 * MM), closed_square(5 * MM, 5 * MM, 10 * MM)];
    assert_eq!(loops_meet(&crossing, 1_000), Some(true));
}

/// Many small separate pads whose marks together have more edges than one kernel union may take
/// (8,192) are still evaluated (#1885): marks are united in groups whose boxes meet, so each pad
/// is an island of its own and a track joins only the two pads it reaches.
#[test]
fn a_layer_of_separate_pads_past_one_unions_budget_is_evaluated() {
    // 60 × 50 squares of four edges each: 12,000 edges.
    let centre = |index: usize| at(2 * MM + (index % 60) as i64 * MM / 2, 2 * MM + (index / 60) as i64 * MM / 2);
    let mut marks: Vec<Mark> = (0..3000).map(|index| square(centre(index), MM / 5)).collect();
    marks.push(Mark::Stroke { ends: [centre(0), centre(1)], diameter_nm: 100_000 });
    let pads = (0..3000).map(|index| pad(&format!("R{index}"), "1", index..index + 1)).collect();
    let found = extract(&package(vec![profile(40 * MM), layer(LayerRole::TopCopper, Some(1), marks, pads)])).unwrap();
    assert_eq!(found.copper_layers, [1]);
    let group = |index: usize| found.pads[&(format!("R{index}"), "1".to_owned())].clone();
    assert_eq!(group(0).len(), 1, "each pad lies on one island");
    assert_eq!(group(0), group(1), "the track joins the first two pads");
    let distinct: BTreeSet<_> = (1..3000).map(group).collect();
    assert_eq!(distinct.len(), 2999, "every other pad is on an island of its own");
}

/// A pour is read back as trapezoids that tile one plane. When the tiles have more edges than
/// one kernel union may take, they are united in halves (#1885), and the plane still joins the
/// pads at its two ends.
#[test]
fn a_plane_tiled_past_one_unions_budget_joins_its_pads() {
    // 60 × 40 overlapping tiles of four edges each: 9,600 edges.
    let mut marks: Vec<Mark> =
        (0..60_i64).flat_map(|column| (0..40_i64).map(move |row| square(at(5 * MM + column * MM / 2, 5 * MM + row * MM / 2), 6 * MM / 10))).collect();
    let tiles = marks.len();
    marks.push(square(at(5 * MM, 5 * MM), MM / 5));
    marks.push(square(at(5 * MM + 59 * MM / 2, 5 * MM + 39 * MM / 2), MM / 5));
    let pads = vec![pad("R1", "1", tiles..tiles + 1), pad("R2", "1", tiles + 1..tiles + 2)];
    let found = extract(&package(vec![profile(40 * MM), layer(LayerRole::TopCopper, Some(1), marks, pads)])).unwrap();
    let report = compare(&expected(&[("N", &[("R1", "1"), ("R2", "1")])]), &found);
    assert_eq!(report.verdict, Verdict::Match, "{report:#?}");
}

/// The read-back of a whole package is bounded (#1885): a package needing more work than the
/// budget gives an `unsupported_geometry` gap, which makes the verdict incomplete, while the same
/// package within the budget is evaluated as before. A tiny budget stands in for a huge package.
#[test]
fn a_package_past_the_work_budget_is_unsupported_geometry() {
    let marks = vec![
        square(at(4 * MM, 10 * MM), MM),
        square(at(16 * MM, 10 * MM), MM),
        Mark::Stroke { ends: [at(4 * MM, 10 * MM), at(16 * MM, 10 * MM)], diameter_nm: 200_000 },
    ];
    let pads = vec![pad("R1", "1", 0..1), pad("R2", "1", 1..2)];
    let package = package(vec![profile(20 * MM), layer(LayerRole::TopCopper, Some(1), marks, pads)]);

    let gap = extract_within(&package, 2).unwrap_err();
    assert_eq!(gap.kind, GapKind::UnsupportedGeometry, "{gap:?}");
    assert!(gap.message.contains("more work than the check allows"), "{}", gap.message);

    let found = extract_within(&package, WORK_BUDGET).unwrap();
    let report = compare(&expected(&[("N", &[("R1", "1"), ("R2", "1")])]), &found);
    assert_eq!(report.verdict, Verdict::Match, "{report:#?}");
}

/// A rotated rounded rectangle draws strips whose exact half width is no whole number of
/// nanometres. Rounded to the nearest nanometre, the 30 degree pad of #1886 put every strip corner
/// 0.16 nm outside the corner circle of the same width, and the layer union split the pad from a
/// track leaving its centre. Each corner must lie on or inside that circle and stay within a
/// nanometre of the exact side.
#[test]
fn rotated_round_rectangle_strips_keep_their_corners_inside_the_corner_circles() {
    // The rotated core of the RoundRect macro in the #1886 export, drawn with a 0.3 mm stroke.
    let core = [at(-229_904, 98_205), at(29_904, 248_205), at(229_904, -98_204), at(-29_904, -248_204)];
    for index in 0..4 {
        let (a, b) = (core[index], core[(index + 1) % 4]);
        let [nx, ny] = strip_offset(a, b, 300_000);
        assert!(4 * (i128::from(nx).pow(2) + i128::from(ny).pow(2)) <= 300_000_i128.pow(2), "{a:?} to {b:?}: [{nx}, {ny}]");
        assert!((nx as f64).hypot(ny as f64) > 149_999., "{a:?} to {b:?}: [{nx}, {ny}]");
        let (dx, dy) = ((b.x_nm - a.x_nm) as f64, (b.y_nm - a.y_nm) as f64);
        assert!((nx as f64 * dx + ny as f64 * dy).abs() / dx.hypot(dy) < 1., "{a:?} to {b:?}: [{nx}, {ny}]");
    }
    // Nearest rounding gives [-75000, 129904], 150000.16 nm long.
    assert_eq!(strip_offset(core[0], core[1], 300_000), [-75_000, 129_903]);
    // Exact sides are kept, and an odd width rounds its half inward.
    assert_eq!(strip_offset(at(0, 0), at(400_000, 0), 300_000), [0, 150_000]);
    assert_eq!(strip_offset(at(0, 0), at(0, 400_000), 300_001), [-150_000, 0]);
}

/// The #1886 export: Q2 of the dual-LED example rotated 30 degrees, its rounded pad 3 flashed with
/// one track to a via and another towards C2. The plotted copper and the via's plated hole join
/// C2.1, Q2.3, D2.1 and J2.2 of net COL_B, so all four pads share one group.
#[test]
fn a_rotated_rounded_pad_joins_the_track_leaving_its_centre() {
    use crate::board::fabrication::{Archive, Output};
    let files = [
        ("board-Top.gbr", include_str!("../../../../../tests/fixtures/fabrication-rotated-round-rect/board-Top.gbr")),
        ("board-Bottom.gbr", include_str!("../../../../../tests/fixtures/fabrication-rotated-round-rect/board-Bottom.gbr")),
        ("board-Outline.gbr", include_str!("../../../../../tests/fixtures/fabrication-rotated-round-rect/board-Outline.gbr")),
        ("board-PTH.drl", include_str!("../../../../../tests/fixtures/fabrication-rotated-round-rect/board-PTH.drl")),
    ];
    let outputs: Vec<_> = files.iter().map(|(name, contents)| Output { name: (*name).into(), contents: (*contents).into() }).collect();
    let archive = Archive::new(&outputs).unwrap();
    let found = extract(&Package::read(archive.bytes()).unwrap()).unwrap();
    let group = |reference: &str, pin: &str| found.pads.get(&(reference.to_string(), pin.to_string())).cloned().unwrap_or_default();
    let q2 = group("Q2", "3");
    assert_eq!(q2.len(), 1, "{:?}", found.pads);
    for (reference, pin) in [("C2", "1"), ("D2", "1"), ("J2", "2")] {
        assert_eq!(group(reference, pin), q2, "{reference}.{pin}: {:?}", found.pads);
    }
}

/// A strip one nanometre wide cannot keep its corners inside its end circles in whole
/// nanometres; it keeps a nonzero offset, also diagonally, rather than collapsing to absent copper.
#[test]
fn a_one_nanometre_strip_keeps_its_width() {
    assert_eq!(strip_offset(at(0, 0), at(1_000_000, 0), 1), [0, 1]);
    assert_eq!(strip_offset(at(0, 0), at(1_000_000, 0), 2), [0, 1]);
    // Diagonally the rounded offset is zero too; the strip still keeps a nanometre of width.
    assert_eq!(strip_offset(at(0, 0), at(1_000_000, 1_000_000), 1), [0, 1]);
    assert_eq!(strip_offset(at(0, 0), at(-1_000_000, 1_000_000), 1), [0, -1]);
}

/// A blind via's drill joins only the copper layers its file names. Over a pad on Top and a pad of
/// another net on Bottom, a through drill is a short and a blind drill from Top to Inner 1 is not.
#[test]
fn a_blind_drill_joins_only_the_layers_it_reaches() {
    let nets = expected(&[("A", &[("R1", "1")]), ("B", &[("R2", "1")])]);
    let side = |role, copper, reference| {
        let marks = vec![square(at(10 * MM, 10 * MM), 2 * MM)];
        layer(role, Some(copper), marks, vec![pad(reference, "1", 0..1)])
    };
    let board = |drilled| {
        let mut drill = layer(LayerRole::PlatedDrill, None, vec![Mark::Stroke { ends: [at(10 * MM, 10 * MM); 2], diameter_nm: 300_000 }], Vec::new());
        drill.drilled = drilled;
        package(vec![profile(20 * MM), side(LayerRole::TopCopper, 1, "R1"), side(LayerRole::BottomCopper, 4, "R2"), drill])
    };
    let through = compare(&nets, &extract(&board(None)).unwrap());
    assert_eq!(through.verdict, Verdict::Mismatch, "{through:#?}");
    assert!(!through.shorts.is_empty(), "{through:#?}");
    let blind = compare(&nets, &extract(&board(Some([1, 2]))).unwrap());
    assert_eq!(blind.verdict, Verdict::Match, "{blind:#?}");
}

/// Grouping marks by their boxes is charged to the work budget: boxes that all overlap cost a
/// search and every candidate it returns, already grouped ones included, and the grouping stops
/// as soon as the charge is refused.
#[test]
fn grouping_overlapping_boxes_stops_when_the_work_runs_out() {
    use crate::board::layer_copper::touching_groups_within;
    let bounds: Vec<[f64; 4]> = (0..8).map(|i| [f64::from(i) * 100., 0., 20e6 + f64::from(i) * 100., 20e6]).collect();
    let mut spent = 0;
    let groups = touching_groups_within(&bounds, &mut |cost| {
        spent += cost;
        true
    });
    assert_eq!(groups, Some(vec![(0..8).collect::<Vec<usize>>()]));
    assert_eq!(spent, 8 * (1 + 8), "eight searches, each returning all eight boxes");
    let mut left = 20usize;
    let stopped = touching_groups_within(&bounds, &mut |cost| match left.checked_sub(cost) {
        Some(rest) => {
            left = rest;
            true
        }
        None => false,
    });
    assert_eq!(stopped, None);
}
