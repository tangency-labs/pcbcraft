use super::*;
use crate::{
    INITIALIZE_BOARD_SETUP, SET_PLACEMENT_ORIGIN,
    board::arc::{MAX_ARCS, SET_ARCS},
    persistence::encode_documents,
};
use uuid::Uuid;

/// Construct a nanometre point without sharing coordinate transforms with the writer.
fn p(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// Author the arc list on the same board and revision path as other editor commands.
fn set_arcs(s: &mut Session, arcs: &[ArcTrack]) {
    let board = view(s).target.board;
    s.apply(SET_ARCS, &json!({"board":board,"expected_revision":s.revision(),"arcs":arcs})).unwrap();
}

/// The Ucamco Gerber 2026.05 §4.7.2 reader recovers both sweeps, signed centers, radii and
/// widths at 4.6 precision, with existing linear strokes and other fabrication members intact.
/// The catalog and archive paths agree and retain board-address and unsupported-geometry checks.
/// Manufacturing review reconstructs the arc strokes from the same archive.
#[test]
fn circular_tracks_read_back_on_their_copper_layers() {
    let mut s = routed_fixture();
    outline(&mut s);
    let [top, bottom] = copper_layers(&s)[..] else { panic!("two copper layers") };
    route_with_vias(&mut s, top, &[p(5_000_000, 20_000_000), p(7_000_000, 20_000_000), p(9_000_000, 20_000_000)], &[(1, bottom)]).unwrap();
    let board = view(&s).target.board;
    s.apply(
        SET_PLACEMENT_ORIGIN,
        &json!({"board":board,"expected_revision":s.revision(),"origin":{"kind":"point","x_nm":11_000_123,"y_nm":-7_000_321}}),
    )
    .unwrap();
    let Fabrication { files: before, drill_chart, .. } = view(&s).fabrication().unwrap();
    assert!(!drill_chart.rows.is_empty());
    let cw = ArcTrack {
        id: Uuid::from_u128(101),
        layer: top,
        width_nm: 210_000,
        center: p(8_000_000, 2_000_000),
        start: p(11_000_000, 6_000_000),
        end: p(4_000_000, 5_000_000),
        direction: Direction::Clockwise,
    };
    let ccw = ArcTrack {
        id: Uuid::from_u128(102),
        layer: top,
        width_nm: 300_000,
        center: p(20_000_000, 10_000_000),
        start: p(25_000_000, 10_000_000),
        end: p(20_000_000, 15_000_001), // inclusive 1 nm native radial deviation
        direction: Direction::Counterclockwise,
    };
    let back = ArcTrack { id: Uuid::from_u128(103), layer: bottom, ..cw.clone() };
    set_arcs(&mut s, &[ccw, back, cw]);
    let revision = s.revision();
    let documents = encode_documents(s.snapshot().unwrap()).unwrap();
    let outputs = view(&s).fabrication_outputs().unwrap();
    for (side, expected) in [
        (
            TOP_COPPER,
            vec![
                ReadArc {
                    start: p(-123, -13_000_321),
                    end: p(-7_000_123, -12_000_321),
                    center: p(-3_000_123, -9_000_321),
                    clockwise: true,
                    width: 210_000,
                },
                ReadArc {
                    start: p(13_999_877, -17_000_321),
                    end: p(8_999_877, -22_000_322),
                    center: p(8_999_877, -17_000_321),
                    clockwise: false,
                    width: 300_000,
                },
            ],
        ),
        (
            BOTTOM[0],
            vec![ReadArc {
                start: p(-123, -13_000_321),
                end: p(-7_000_123, -12_000_321),
                center: p(-3_000_123, -9_000_321),
                clockwise: true,
                width: 210_000,
            }],
        ),
    ] {
        let read = read_gerber(&outputs, side);
        let linear = read_gerber(&before, side);
        assert_eq!(read.arcs, expected);
        assert_eq!(read.strokes, linear.strokes);
        assert_eq!(read.flashes, linear.flashes);
        assert_eq!(read.regions, linear.regions);
        for arc in read.arcs {
            let radius = |at: Point| ((at.x_nm - arc.center.x_nm) as f64).hypot((at.y_nm - arc.center.y_nm) as f64);
            assert_eq!(radius(arc.start), 5_000_000.0);
            assert!((radius(arc.end) - 5_000_000.0).abs() <= 1.0);
        }
        let text = file(&outputs, side.0);
        assert_eq!(text.lines().filter(|line| *line == "G75*").count(), 1);
        assert_eq!(try_read_gerber(&text.replace("G75*\n", ""), side.1, side.2).unwrap_err(), "unsupported circular mode");
    }
    assert_eq!(outputs.len(), before.len());
    for (old, new) in before.iter().zip(&outputs) {
        assert_eq!(old.name, new.name);
        if !old.name.ends_with(TOP_COPPER.0) && !old.name.ends_with(BOTTOM[0].0) {
            assert_eq!(old, new);
        }
    }
    let addressed = json!({"board":board});
    let exported = s.execute(EXPORT_FABRICATION, &addressed).unwrap();
    assert_eq!(exported["fabrication"]["files"], json!(outputs));
    assert_eq!(s.apply(EXPORT_FABRICATION, &addressed).unwrap(), revision);
    let capture = s.export_fabrication_archive(&addressed).unwrap();
    assert_eq!(capture.bytes(), zip(&outputs).unwrap().as_slice());
    assert_eq!(exported["fabrication"]["manifest"], embedded_manifest(&capture));
    assert_eq!(exported["fabrication"]["drill_chart"], json!(drill_chart));
    let straight_review = review::Package::read(Archive::new(&before).unwrap().bytes());
    assert!(straight_review.is_ok(), "Manufacturing review could not open straight-only output: {straight_review:?}");
    let package = review::Package::read(capture.bytes()).unwrap();
    let copper = package.layers.iter().find(|layer| layer.role == review::LayerRole::TopCopper).unwrap();
    let arc_ends: Vec<_> = copper
        .marks
        .iter()
        .filter_map(|mark| match mark {
            review::Mark::Stroke { ends, diameter_nm: 210_000 } => Some(*ends),
            _ => None,
        })
        .collect();
    assert!(arc_ends.len() > 1);
    assert_eq!(arc_ends.first().unwrap()[0], p(-123, -13_000_321));
    assert_eq!(arc_ends.last().unwrap()[1], p(-7_000_123, -12_000_321));

    let foreign = json!({"board":Uuid::from_u128(999)});
    let error = s.execute(EXPORT_FABRICATION, &foreign).unwrap_err();
    assert_eq!(error.code(), crate::error_codes::ErrorCode::NotFound);
    assert_eq!(s.apply(EXPORT_FABRICATION, &foreign).unwrap_err().to_string(), error.to_string());
    let board_netlist = crate::netlist::EXPORT_BOARD_NETLIST;
    let error = s.execute(board_netlist, &addressed).unwrap_err();
    assert!(matches!(&error, CommandError::Unavailable(_)), "{error:?}");
    assert!(error.to_string().contains(crate::board::arc::UNSUPPORTED));
    assert_eq!(s.apply(board_netlist, &addressed).unwrap_err().to_string(), error.to_string());
    assert_eq!(s.revision(), revision);
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), documents);
}

/// Compare the same fail-closed diagnostic across view, command and archive entry points.
fn assert_unstable_plot_refused(s: &mut Session, id: Uuid) {
    let revision = s.revision();
    let addressed = json!({"board":view(s).target.board});
    let history = (s.undo.len(), s.redo.len());
    let snapshot = s.snapshot().unwrap();
    let error = view(s).fabrication_outputs().unwrap_err();
    assert!(error.contains(&id.to_string()) && error.contains("less than 2 µm"), "{error}");
    let archive = s.export_fabrication_archive(&addressed).unwrap_err();
    assert!(matches!(&archive, CommandError::Unavailable(_)), "{archive:?}");
    assert!(archive.to_string().contains(error.as_str()));
    assert_eq!(s.execute(EXPORT_FABRICATION, &addressed).unwrap_err().to_string(), archive.to_string());
    assert_eq!(s.apply(EXPORT_FABRICATION, &addressed).unwrap_err().to_string(), archive.to_string());
    assert_eq!(s.revision(), revision);
    assert_eq!((s.undo.len(), s.redo.len()), history);
    assert!(std::sync::Arc::ptr_eq(&s.snapshot().unwrap(), &snapshot));
}

/// Ucamco Gerber 2026.05 §4.7.2 warns against unstable short arcs. The conservative 2 µm
/// plot chord limit admits the boundary short sweep and refuses the first shorter one.
#[test]
fn circular_export_refuses_endpoint_separation_below_two_micrometres() {
    let mut s = routed_fixture();
    outline(&mut s);
    let mut arc = ArcTrack {
        id: Uuid::from_u128(104),
        layer: copper_layers(&s)[0],
        width_nm: 200_000,
        center: p(0, 0),
        start: p(5_000_000, -1_000),
        end: p(5_000_000, 1_000),
        direction: Direction::Clockwise,
    };
    set_arcs(&mut s, std::slice::from_ref(&arc));
    let outputs = view(&s).fabrication_outputs().unwrap();
    assert_eq!(
        read_gerber(&outputs, TOP_COPPER).arcs,
        [ReadArc { start: p(5_000_000, 1_000), end: p(5_000_000, -1_000), center: p(0, 0), clockwise: true, width: 200_000 }]
    );
    arc.end.y_nm -= 1;
    set_arcs(&mut s, std::slice::from_ref(&arc));
    assert_unstable_plot_refused(&mut s, arc.id);
}

/// Per Ucamco Gerber 2026.05 §4.7.2, near-full sweeps split even if the overall chord already
/// reaches 2 µm. Each native plot retains direction, center and width; the join is an exact
/// antipode. A tiny near-full arc is refused if splitting still cannot supply stable plots.
#[test]
fn near_full_tracks_split_at_the_exact_antipode_in_both_directions() {
    let mut s = routed_fixture();
    outline(&mut s);
    let layer = copper_layers(&s)[0];
    let id = Uuid::from_u128(105);
    let linear = read_gerber(&view(&s).fabrication_outputs().unwrap(), TOP_COPPER).strokes;
    for (direction, sign) in [(Direction::Clockwise, 1), (Direction::Counterclockwise, -1)] {
        for offset in [999, 1_000] {
            let arc = ArcTrack {
                id,
                layer,
                width_nm: 200_000,
                center: p(3_000_123, -1_000_321),
                start: p(8_000_123, -1_000_321 + sign * 1_000),
                end: p(8_000_123, -1_000_321 - sign * offset),
                direction,
            };
            set_arcs(&mut s, &[arc]);
            let outputs = view(&s).fabrication_outputs().unwrap();
            let first = ReadArc {
                start: p(8_000_123, 1_000_321 - sign * 1_000),
                end: p(-1_999_877, 1_000_321 + sign * 1_000),
                center: p(3_000_123, 1_000_321),
                clockwise: sign > 0,
                width: 200_000,
            };
            let second = ReadArc { start: first.end, end: p(8_000_123, 1_000_321 + sign * offset), ..first };
            let read = read_gerber(&outputs, TOP_COPPER);
            assert_eq!(read.arcs, [first, second]);
            assert_eq!(read.strokes, linear);
        }
    }
    let tiny = ArcTrack { id, layer, width_nm: 200_000, center: p(0, 0), start: p(500, -1), end: p(500, 1), direction: Direction::Counterclockwise };
    set_arcs(&mut s, &[tiny]);
    assert_unstable_plot_refused(&mut s, id);
}

/// For boards with arcs, fabrication omits routed X2 .N attributes rather than asserting
/// labels for arc-joined or arc-bridged tracks. Pads keep their board intent.
#[test]
fn circular_tracks_omit_routed_net_attributes_for_joined_and_bridged_copper() {
    // Case 1: an arc joins a pad-connected track to an otherwise free track.
    let mut s = routed_fixture();
    outline(&mut s);
    let [top, _] = copper_layers(&s)[..] else { panic!("two copper layers") };
    let pad_a = view(&s).footprints().next().unwrap().pads.into_iter().find(|pad| pad.net.as_deref() == Some("ACCEPTED")).unwrap().center;
    let a_end = p(pad_a.x_nm, 10_000_000);
    let free_start = p(pad_a.x_nm + 4_000_000, 14_000_000);
    route(&mut s, top, &[pad_a, a_end]).unwrap();
    route(&mut s, top, &[free_start, p(free_start.x_nm + 4_000_000, free_start.y_nm)]).unwrap();
    let before = read_gerber(&view(&s).fabrication_outputs().unwrap(), TOP_COPPER);
    let before_nets: BTreeSet<_> =
        before.objects.iter().filter(|(function, _)| *function == Some("Conductor")).map(|(_, object)| object.net.as_deref()).collect();
    assert_eq!(before_nets, BTreeSet::from([Some("ACCEPTED"), Some("")]));
    let join_arc = ArcTrack {
        id: Uuid::from_u128(106),
        layer: top,
        width_nm: 200_000,
        center: p(free_start.x_nm, a_end.y_nm),
        start: a_end,
        end: free_start,
        direction: Direction::Counterclockwise,
    };
    set_arcs(&mut s, &[join_arc]);
    let joined = read_gerber(&view(&s).fabrication_outputs().unwrap(), TOP_COPPER);
    assert_eq!(joined.arcs.len(), 1);
    assert_eq!(joined.strokes.len(), 2);
    let conductors: Vec<_> = joined.objects.iter().filter(|(function, _)| *function == Some("Conductor")).collect();
    assert_eq!(conductors.len(), 3);
    assert!(conductors.iter().all(|(_, object)| object.net.is_none()), "{conductors:?}");
    assert!(joined.objects.iter().filter(|(function, _)| *function == Some("SMDPad,CuDef")).all(|(_, object)| object.net.is_some()));

    // Case 2: an arc bridges two tracks attached to differently named nets.
    let mut s = routed_fixture();
    outline(&mut s);
    let [top, _] = copper_layers(&s)[..] else { panic!("two copper layers") };
    let pad_a = view(&s).footprints().next().unwrap().pads.into_iter().find(|pad| pad.net.as_deref() == Some("ACCEPTED")).unwrap().center;
    let pad_b =
        view(&s).footprints().nth(1).unwrap().pads.into_iter().find(|pad| pad.net.as_deref().is_some_and(|net| net != "ACCEPTED")).unwrap().center;
    let a_end = p(pad_a.x_nm, 10_000_000);
    let sign = if pad_b.x_nm > pad_a.x_nm { 1 } else { -1 };
    let join_b = p(pad_a.x_nm + sign * 4_000_000, 14_000_000);
    route(&mut s, top, &[pad_a, a_end]).unwrap();
    let mut path_b = vec![pad_b, p(pad_b.x_nm, join_b.y_nm)];
    if pad_b.x_nm != join_b.x_nm {
        path_b.push(join_b);
    }
    route(&mut s, top, &path_b).unwrap();
    let before = read_gerber(&view(&s).fabrication_outputs().unwrap(), TOP_COPPER);
    let before_nets: BTreeSet<_> = before
        .objects
        .iter()
        .filter(|(function, _)| *function == Some("Conductor"))
        .filter_map(|(_, object)| object.net.as_deref())
        .filter(|net| !net.is_empty())
        .collect();
    assert_eq!(before_nets.len(), 2, "{before_nets:?}");
    let bridge_arc = ArcTrack {
        id: Uuid::from_u128(107),
        layer: top,
        width_nm: 200_000,
        center: p(join_b.x_nm, a_end.y_nm),
        start: a_end,
        end: join_b,
        direction: if sign > 0 { Direction::Counterclockwise } else { Direction::Clockwise },
    };
    set_arcs(&mut s, &[bridge_arc]);
    let bridged = read_gerber(&view(&s).fabrication_outputs().unwrap(), TOP_COPPER);
    assert_eq!(bridged.arcs.len(), 1);
    let conductors: Vec<_> = bridged.objects.iter().filter(|(function, _)| *function == Some("Conductor")).collect();
    assert!(conductors.len() >= 3);
    assert!(conductors.iter().all(|(_, object)| object.net.is_none()), "{conductors:?}");
    assert!(bridged.objects.iter().filter(|(function, _)| *function == Some("SMDPad,CuDef")).all(|(_, object)| object.net.is_some()));
}

/// Enabling arc fabrication must not lift the view-level or archive-level refusal for teardrops.
#[test]
fn fabrication_refuses_boards_with_teardrops() {
    use crate::{
        ADD_VIA,
        board::teardrop::{EDIT_TEARDROPS, Length, Parameters, Record, UNSUPPORTED},
    };

    let mut s = routed_fixture();
    outline(&mut s);
    let [top, _] = copper_layers(&s)[..] else { panic!("two copper layers") };
    let center = p(5_000_000, 20_000_000);
    s.apply(ADD_VIA, &json!({"at":center,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":s.revision()})).unwrap();
    route(&mut s, top, &[center, p(8_000_000, 20_000_000)]).unwrap();
    let via = view(&s).vias().iter().find(|via| via.at == center).unwrap().id;
    let track = view(&s).tracks().iter().find(|track| track.start == center).unwrap().id;
    let record = Record {
        id: Uuid::from_u128(201),
        via,
        track,
        // This fixture's tangent chord is about 462 µm on a 500 µm via; an 80% cap rejects it.
        parameters: Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 100, max_width_nm: None },
    };
    let board = view(&s).target.board;
    let report = s.execute(EDIT_TEARDROPS, &json!({"board":board,"expected_revision":s.revision(),"edits":{"add":[record],"remove":[]}})).unwrap();
    assert_eq!(report["teardrops"]["added"], json!([record]), "teardrop edit report: {report}");
    assert_eq!(report["teardrops"]["rejected"], json!([]), "teardrop edit report: {report}");
    assert_eq!(view(&s).teardrops(), &[record]);
    assert_eq!(view(&s).fabrication().unwrap_err(), UNSUPPORTED);
    assert_eq!(view(&s).fabrication_outputs().unwrap_err(), UNSUPPORTED);
    let archive = s.export_fabrication_archive(&json!({"board":board})).unwrap_err();
    assert!(matches!(&archive, CommandError::Unavailable(_)), "{archive:?}");
    assert!(archive.to_string().contains(UNSUPPORTED));
}

/// Exporting a 64-copper-layer board at the 4,096-arc limit groups arcs once per export rather
/// than scanning every arc per layer: work stays O(A) under both single-layer concentration and
/// interleaved multi-layer dispersion, preserves ascending UUID order per layer, and emits G75
/// only on copper layers that contain arcs.
#[test]
fn circular_export_groups_arcs_once_across_sixty_four_copper_layers() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 64, "expected_revision": s.revision()})).unwrap();
    outline(&mut s);

    let board = view(&s).target.board;
    let layers: Vec<Uuid> = view(&s)
        .setup()
        .unwrap()
        .stackup()
        .strata
        .iter()
        .filter_map(|stratum| if let Stratum::Copper { layer, .. } = stratum { Some(*layer) } else { None })
        .collect();
    assert_eq!(layers.len(), 64);

    let make_arc = |index: usize, layer: Uuid| {
        let cx = (index as i64) * 1_000;
        ArcTrack {
            id: Uuid::from_u128((index + 1) as u128),
            layer,
            width_nm: 200_000,
            center: p(cx, 0),
            start: p(cx + 5_000_000, 0),
            end: p(cx, 5_000_000),
            direction: Direction::Clockwise,
        }
    };
    let copper_function = |index: usize| {
        let position = match index {
            0 => "Top",
            63 => "Bot",
            _ => "Inr",
        };
        format!("Copper,L{},{position}", index + 1)
    };

    // Concentration: all 4,096 arcs on one copper layer, submitted in reverse UUID order.
    let concentrated: Vec<_> = (0..MAX_ARCS).rev().map(|index| make_arc(index, layers[0])).collect();
    set_arcs(&mut s, &concentrated);
    let _ = super::super::take_arc_export_visits();
    let outputs = view(&s).fabrication_outputs().unwrap();
    assert_eq!(super::super::take_arc_export_visits(), 2 * MAX_ARCS);
    for (index, output) in outputs.iter().take(64).enumerate() {
        let function = copper_function(index);
        let read = try_read_gerber(&output.contents, &function, "Positive").unwrap_or_else(|e| panic!("layer {index}: {e}"));
        if index == 0 {
            assert_eq!(output.contents.lines().filter(|line| *line == "G75*").count(), 1);
            assert_eq!(read.arcs.len(), MAX_ARCS);
            assert!(read.arcs.iter().enumerate().all(|(i, arc)| arc.center == p((i as i64) * 1_000, 0)));
        } else {
            assert_eq!(output.contents.lines().filter(|line| *line == "G75*").count(), 0);
            assert!(read.arcs.is_empty());
        }
    }

    // Dispersion: 64 arcs per layer interleaved by UUID across all 64 copper layers.
    let dispersed: Vec<_> = (0..MAX_ARCS).rev().map(|index| make_arc(index, layers[index % 64])).collect();
    set_arcs(&mut s, &dispersed);
    let _ = super::super::take_arc_export_visits();
    let outputs = view(&s).fabrication_outputs().unwrap();
    assert_eq!(super::super::take_arc_export_visits(), 2 * MAX_ARCS);
    for (index, output) in outputs.iter().take(64).enumerate() {
        let function = copper_function(index);
        let read = try_read_gerber(&output.contents, &function, "Positive").unwrap_or_else(|e| panic!("layer {index}: {e}"));
        assert_eq!(output.contents.lines().filter(|line| *line == "G75*").count(), 1);
        let expected_xs: Vec<i64> = (0..(MAX_ARCS / 64)).map(|slot| ((slot * 64 + index) as i64) * 1_000).collect();
        let actual_xs: Vec<i64> = read.arcs.iter().map(|arc| arc.center.x_nm).collect();
        assert_eq!(actual_xs, expected_xs, "layer {index} keeps ascending UUID order");
    }

    // A single-layer recipe emits only its selected bucket after the shared grouping pass.
    let target_index = 17;
    let selected = json!({
        "board": board,
        "configuration": {
            "name": "SingleCopper",
            "board": board,
            "units": "mm",
            "file_stem": "single",
            "gerber_layers": [layers[target_index]],
            "drill": false,
        },
    });
    let _ = super::super::take_arc_export_visits();
    let files = s.export_fabrication(&selected).unwrap();
    assert_eq!(super::super::take_arc_export_visits(), MAX_ARCS + MAX_ARCS / 64);
    assert_eq!(files.len(), 1);
    let read = try_read_gerber(&files[0].contents, &copper_function(target_index), "Positive").unwrap();
    let expected_xs: Vec<i64> = (0..(MAX_ARCS / 64)).map(|slot| ((slot * 64 + target_index) as i64) * 1_000).collect();
    assert_eq!(read.arcs.iter().map(|arc| arc.center.x_nm).collect::<Vec<_>>(), expected_xs);
}

/// Setup edits are refused while a board has circular tracks, and SET_ARCS and project open
/// check each arc's copper layer, so no command leaves a circular track off the setup's copper
/// stack. If such a snapshot reaches export anyway, every copper export entry point refuses,
/// naming the track, instead of writing copper without it, and leaves the session unchanged.
#[test]
fn circular_export_refuses_tracks_whose_copper_layer_left_the_setup() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board": true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 4, "expected_revision": s.revision()})).unwrap();
    outline(&mut s);
    let order: Vec<Uuid> = view(&s)
        .setup()
        .unwrap()
        .stackup()
        .strata
        .iter()
        .filter_map(|stratum| if let Stratum::Copper { layer, .. } = stratum { Some(*layer) } else { None })
        .collect();
    assert_eq!(order.len(), 4);
    let arc = ArcTrack {
        id: Uuid::from_u128(105),
        layer: order[1],
        width_nm: 200_000,
        center: p(0, 0),
        start: p(5_000_000, 0),
        end: p(0, 5_000_000),
        direction: Direction::Clockwise,
    };
    set_arcs(&mut s, std::slice::from_ref(&arc));
    let outputs = view(&s).fabrication_outputs().unwrap();
    assert_eq!(try_read_gerber(&outputs[1].contents, "Copper,L2,Inr", "Positive").unwrap().arcs.len(), 1);

    // The setup command cannot remove the arc's layer on an arc board.
    let authored = s.snapshot().unwrap();
    let reduced = view(&s).setup().unwrap().with_copper_count(2).unwrap();
    let refused = s.apply(crate::SET_BOARD_SETUP, &json!({"setup":reduced,"expected_revision":s.revision()})).unwrap_err();
    assert!(matches!(&refused, CommandError::Unavailable(_)), "{refused:?}");
    assert!(refused.to_string().contains(crate::board::arc::UNSUPPORTED), "{refused}");
    assert!(std::sync::Arc::ptr_eq(&s.snapshot().unwrap(), &authored));

    // Install that otherwise unreachable snapshot directly to pin the writer's own guard.
    let mut orphaned = crate::Project::clone(&authored);
    std::sync::Arc::make_mut(&mut orphaned.board).setup = Some(reduced);
    s.project = Some(std::sync::Arc::new(orphaned));
    assert_eq!(view(&s).arc_tracks().iter().map(|track| track.id).collect::<Vec<_>>(), [arc.id]);
    assert!(!view(&s).setup().unwrap().layers().iter().any(|layer| layer.id == arc.layer));

    let board = view(&s).target.board;
    let addressed = json!({"board":board});
    let top_only = json!({
        "board": board,
        "configuration": {
            "name": "TopOnly",
            "board": board,
            "units": "mm",
            "file_stem": "top",
            "gerber_layers": [order[0]],
            "drill": false,
        },
    });
    let revision = s.revision();
    let history = (s.undo.len(), s.redo.len());
    let snapshot = s.snapshot().unwrap();
    let error = view(&s).fabrication_outputs().unwrap_err();
    assert!(error.contains(&arc.id.to_string()) && error.contains("is not a copper layer of the board setup"), "{error}");
    let archive = s.export_fabrication_archive(&addressed).unwrap_err();
    assert!(matches!(&archive, CommandError::Unavailable(_)), "{archive:?}");
    assert!(archive.to_string().contains(error.as_str()));
    assert_eq!(s.execute(EXPORT_FABRICATION, &addressed).unwrap_err().to_string(), archive.to_string());
    assert_eq!(s.apply(EXPORT_FABRICATION, &addressed).unwrap_err().to_string(), archive.to_string());
    let recipe = s.export_fabrication(&top_only).unwrap_err();
    assert!(recipe.to_string().contains(error.as_str()), "{recipe}");
    assert_eq!(s.revision(), revision);
    assert_eq!((s.undo.len(), s.redo.len()), history);
    assert!(std::sync::Arc::ptr_eq(&s.snapshot().unwrap(), &snapshot));

    s.project = Some(authored);
    assert_eq!(view(&s).fabrication_outputs().unwrap(), outputs);
}
