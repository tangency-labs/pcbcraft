//! Board capacity: the indexed island builder against an exhaustive reference, and a board
//! filled to the track and via limits through the ordinary route command.
use super::*;
use crate::{
    ADD_DRAWING, ADD_TRACKS, ADD_VIA, CHECK_DESIGN, INITIALIZE_BOARD_SETUP, SET_VIA_NET,
    board::{
        clearance::FORBID_SYNCHRONOUS_GEOMETRY,
        clipboard::{COPY, CUT, DELETE, PASTE},
        track::tests::{copper_layers, routed_fixture, view},
    },
    edits::{CommittedEdit, EditObserver},
    persistence::{MAX_ARCHIVE_BYTES, MAX_DOCUMENT_BYTES, MAX_DOCUMENTS_BYTES, decode_documents, decode_packed, encode_documents, encode_packed},
};
use serde_json::json;
use std::{
    sync::{Arc, Mutex},
    time::Instant,
};

const MM: i64 = 1_000_000;

fn at(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// Join eligible lower-numbered pairs from the builder's current node to `end`, without an index.
fn exhaustive(mut builder: IslandBuilder, end: usize) -> IslandBuilder {
    for i in builder.node..end {
        for j in 0..i {
            let layers = match (builder.layers.get(i).and_then(Option::as_ref), builder.layers.get(j).and_then(Option::as_ref)) {
                (Some(a), Some(b)) => a.iter().any(|layer| b.contains(layer)),
                (None, Some(b)) => !b.is_empty(),
                _ => true,
            };
            if layers && builder.shapes[i].touches(&builder.shapes[j]) {
                join(&mut builder.parent, i, j);
            }
        }
    }
    builder.node = end;
    builder
}

/// Square pads, front-only and through, tracks of mixed widths on both layers and vias, packed
/// closely enough that many touch. Rows one millimetre apart carry 1 mm tracks, so those rows
/// meet exactly at their edges.
/// Generate dense mixed-layer contacts for the island traversal.
fn crowded(tracks: usize) -> (Vec<Land>, Vec<Track>, Vec<Via>, [Uuid; 2]) {
    let layers = [Uuid::from_u128(1), Uuid::from_u128(2)];
    let lands = (0..tracks / 10)
        .map(|k| {
            let (x, y) = ((k as i64 * 3_100_000) % (20 * MM), (k as i64 * 7 % 20) * MM + 300_000);
            Land {
                key: (format!("footprint-{}", k + 1), "1".into()),
                corners: [at(x, y), at(x + 800_000, y), at(x + 800_000, y + 800_000), at(x, y + 800_000)],
                layers: if k % 3 == 0 { layers.to_vec() } else { vec![layers[k % 2]] },
                net: None,
                role_membership: None,
                plated_slot: None,
                group: 0,
                round_drill: None,
                center: at(x + 400_000, y + 400_000),
                shape: if k % 4 == 0 { PadShape::Circle } else { PadShape::Rectangle },
                analytic: None,
                corner_radius_nm: 0,
                size_nm: (800_000, 800_000),
            }
        })
        .collect();
    let tracks: Vec<_> = (0..tracks)
        .map(|k| {
            let (x, y) = ((k % 20) as i64 * MM, (k / 20) as i64 * MM);
            Track {
                id: Uuid::from_u128(1000 + k as u128),
                locked: false,
                layer: layers[k % 2],
                width_nm: if k % 5 == 0 { MM } else { 200_000 + (k % 7) as i64 * 50_000 },
                start: at(x, y),
                end: at(x + 500_000 * (1 + k as i64 % 3), y + if k % 11 == 0 { 700_000 } else { 0 }),
            }
        })
        .collect();
    let vias = (0..tracks.len() / 8)
        .map(|k| Via {
            test_points: Default::default(),
            id: Uuid::from_u128(100_000 + k as u128),
            stitch_group: None,
            locked: false,
            net_assignment: None,
            protection: None,
            span: None,
            at: at((k as i64 * 3_300_000) % (20 * MM), (k as i64 * 7 % 20) * MM + 500_000),
            diameter_nm: 600_000,
            drill_nm: 300_000,
        })
        .collect();
    (lands, tracks, vias, layers)
}

/// Both contact phases equal the exhaustive eligible-pair result for tangent copper, pads and
/// vias, on the direct path of a small board and the packed index of a large one, at sampled
/// resume budgets.
#[test]
fn indexed_islands_match_exhaustive_pairs() {
    for count in [30, 600] {
        let (lands, tracks, vias, _) = crowded(count);
        let nodes = lands.len() + tracks.len() + vias.len();
        let expected = exhaustive(IslandBuilder::new(&lands, &tracks, &vias), nodes).finish(&lands, &tracks, &vias);
        let pads = exhaustive(IslandBuilder::pad_contacts(&lands, &tracks, &vias, &expected.1), lands.len()).finish(&lands, &tracks, &vias);
        for budget in [1, 3, 64, usize::MAX] {
            let mut builder = IslandBuilder::new(&lands, &tracks, &vias);
            assert!(!builder.step(0), "a zero budget never completes nonempty work");
            while !builder.step(budget) {}
            let found = builder.finish(&lands, &tracks, &vias);
            assert_eq!(found, expected, "{count} tracks, budget {budget}");
            let mut builder = IslandBuilder::pad_contacts(&lands, &tracks, &vias, &found.1);
            while !builder.step_pads(lands.len(), budget) {}
            assert_eq!(builder.finish(&lands, &tracks, &vias), pads, "{count} tracks, budget {budget}");
        }
        let (copper, _) = &expected;
        assert_eq!(copper.tracks[&tracks[0].id], copper.tracks[&tracks[20].id], "tangent rows share an island");
        assert!(expected.1.len() > 1 && expected.1.len() < nodes, "the fixture has both contacts and separate islands");
    }
}

/// Exactly `items` pads, tracks and vias from the crowded pattern, with a via on a track end
/// and two overlapping pads isolated from the other copper, to distinguish the contact phases.
/// Place isolated overlapping pad pairs to exercise independent contact islands.
fn crossing(items: usize) -> (Vec<Land>, Vec<Track>, Vec<Via>) {
    let (mut lands, mut tracks, mut vias, layers) = crowded(2 * items);
    lands.truncate(items / 10);
    for k in 0..2 {
        let (x, y) = (-10 * MM + k * 200_000, -10 * MM);
        lands.push(Land {
            key: (format!("isolated-{}", k + 1), "1".into()),
            corners: [at(x, y), at(x + 800_000, y), at(x + 800_000, y + 800_000), at(x, y + 800_000)],
            layers: vec![layers[0]],
            net: None,
            role_membership: None,
            plated_slot: None,
            group: 0,
            round_drill: None,
            center: at(x + 400_000, y + 400_000),
            shape: PadShape::Rectangle,
            analytic: None,
            corner_radius_nm: 0,
            size_nm: (800_000, 800_000),
        });
    }
    vias.truncate(items / 8);
    tracks.truncate(items - lands.len() - vias.len());
    vias[0].at = tracks[3].end;
    (lands, tracks, vias)
}

/// Both island paths give the exhaustive eligible-pair result below, at and above the switch
/// size. Native pad sweeping and the reused builder preserve the separate routed-only groups
/// and match the resumable pad-contact merge at sampled budgets.
#[test]
fn pairwise_and_indexed_islands_agree_around_the_switch_size() {
    for items in [PAIRWISE_BELOW - 1, PAIRWISE_BELOW, PAIRWISE_BELOW + 1] {
        let (lands, tracks, vias) = crossing(items);
        assert_eq!(lands.len() + tracks.len() + vias.len(), items);
        assert_eq!(compares_every_pair(items), items < PAIRWISE_BELOW, "{items} items");
        let expected = exhaustive(IslandBuilder::new(&lands, &tracks, &vias), items).finish(&lands, &tracks, &vias);
        let pads = exhaustive(IslandBuilder::pad_contacts(&lands, &tracks, &vias, &expected.1), lands.len()).finish(&lands, &tracks, &vias);
        let copper_items = CopperItems { lands: &lands, tracks: &tracks, vias: &vias, arcs: &[] };
        for workers in [1, 4] {
            assert_eq!(build_islands(copper_items, None, workers), Ok(expected.clone()));
            assert_eq!(build_islands(copper_items, Some(&DirectPadTies::default()), workers), Ok(pads.clone()));
        }
        assert_eq!(IslandBuilder::complete(&lands, &tracks, &vias, None).finish(&lands, &tracks, &vias), expected);
        assert_eq!(IslandBuilder::complete(&lands, &tracks, &vias, Some(&DirectPadTies::default())).finish(&lands, &tracks, &vias), pads);
        for pairwise in [true, false] {
            for budget in [1, 7, usize::MAX] {
                let mut builder = IslandBuilder::new(&lands, &tracks, &vias).on_path(pairwise);
                assert!(!builder.step(0), "a zero budget never completes nonempty work");
                while !builder.step(budget) {}
                let found = builder.finish(&lands, &tracks, &vias);
                assert_eq!(found, expected, "{items} items, pairwise {pairwise}, budget {budget}");
                let isolated = [&lands[lands.len() - 2].key, &lands[lands.len() - 1].key];
                assert_ne!(found.0.pads[isolated[0]], found.0.pads[isolated[1]], "legacy islands keep direct pad contacts separate");
                let mut builder = IslandBuilder::pad_contacts(&lands, &tracks, &vias, &found.1).on_path(pairwise);
                while !builder.step_pads(lands.len(), budget) {}
                let joined = builder.finish(&lands, &tracks, &vias);
                assert_eq!(joined, pads, "{items} items, pairwise {pairwise}, budget {budget}");
                assert_eq!(joined.0.pads[isolated[0]], joined.0.pads[isolated[1]], "the pad-contact phase joins the isolated overlapping pads");
            }
        }
        let (copper, members) = &expected;
        assert_eq!(copper.tracks[&tracks[0].id], copper.tracks[&tracks[20].id], "tangent rows share an island");
        assert_eq!(copper.vias[&vias[0].id], copper.tracks[&tracks[3].id], "a via on a track end joins it");
        assert!(members.len() > 1 && members.len() < items, "the board has both contacts and separate islands");
    }
}

/// One more record than either limit is refused by name before any record is examined.
#[test]
fn board_validation_names_the_track_and_via_limits() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Limits","create_board":true})).unwrap();
    let project = s.project().unwrap();
    let layer = Uuid::from_u128(1);
    let track = |k: usize| Track {
        id: Uuid::from_u128(1 + k as u128),
        locked: false,
        layer,
        width_nm: DEFAULT_WIDTH_NM,
        start: at(0, k as i64 * MM),
        end: at(MM, k as i64 * MM),
    };
    let via = |k: usize| Via {
        test_points: Default::default(),
        id: Uuid::from_u128(1 << 64 | k as u128),
        stitch_group: None,
        locked: false,
        net_assignment: None,
        protection: None,
        span: None,
        at: at(0, k as i64 * MM),
        diameter_nm: 600_000,
        drill_nm: 300_000,
    };
    let mut tracks: Vec<_> = (0..=MAX_TRACKS).map(track).collect();
    let mut vias: Vec<_> = (0..=MAX_VIAS).map(via).collect();
    assert_eq!(validate(project, &mut tracks, &mut []), Err(format!("limit tracks ({MAX_TRACKS}) exceeded: count {}", MAX_TRACKS + 1)));
    assert_eq!(validate(project, &mut [], &mut vias), Err(format!("limit vias ({MAX_VIAS}) exceeded: count {}", MAX_VIAS + 1)));
}

/// Published parameter schemas let a client send a whole board's tracks and vias in one call.
#[test]
fn command_schemas_accept_a_whole_board() {
    let selection = crate::ParamKind::BoardSelection.schema();
    assert_eq!(selection["properties"]["tracks"]["maxItems"], MAX_TRACKS);
    assert_eq!(selection["properties"]["vias"]["maxItems"], MAX_VIAS);
    assert_eq!(crate::ParamKind::TrackIds.schema()["maxItems"], MAX_TRACKS);
    assert_eq!(crate::ParamKind::TrackEnds.schema()["maxItems"], MAX_TRACKS);
}

/// Track-ID, track-end and board-selection lists accept their declared bounds and refuse one more
/// with a limit-specific error; malformed IDs or points cannot stand in for the count refusal.
#[test]
fn command_lists_stop_at_the_track_and_via_limits() {
    use crate::ParamKind;
    let ids = |n: usize, kind: u128| (1..=n).map(|k| json!(Uuid::from_u128(kind << 64 | k as u128))).collect::<Vec<_>>();
    let ends = |n: usize| ids(n, 1).into_iter().map(|track| json!({"track":track,"start":at(0, 0),"end":at(MM, 0)})).collect::<Vec<_>>();
    let selection = |tracks: usize, vias: usize| json!({"tracks":ids(tracks, 1),"vias":ids(vias, 2)});

    assert_eq!(ParamKind::TrackIds.validate(&json!(ids(MAX_TRACKS, 1))), Ok(()));
    assert_eq!(ParamKind::TrackIds.validate(&json!(ids(MAX_TRACKS + 1, 1))), Err("must list at most 65536 IDs"));
    assert_eq!(ParamKind::TrackEnds.validate(&json!(ends(MAX_TRACKS))), Ok(()));
    assert_eq!(ParamKind::TrackEnds.validate(&json!(ends(MAX_TRACKS + 1))), Err("must list at most 65536 tracks"));
    assert_eq!(ParamKind::BoardSelection.validate(&selection(MAX_TRACKS, MAX_VIAS)), Ok(()));
    assert_eq!(ParamKind::BoardSelection.validate(&selection(MAX_TRACKS + 1, 0)), Err("must select at most 65536 tracks"));
    assert_eq!(ParamKind::BoardSelection.validate(&selection(0, MAX_VIAS + 1)), Err("must select at most 16384 vias"));
    // The messages are fixed text, so check that each names the constant it enforces.
    for (message, limit) in [
        ("must list at most 65536 IDs", MAX_TRACKS),
        ("must list at most 65536 tracks", MAX_TRACKS),
        ("must select at most 65536 tracks", MAX_TRACKS),
        ("must select at most 16384 vias", MAX_VIAS),
    ] {
        assert!(message.contains(&format!("at most {limit} ")), "{message}");
    }
}

/// A pasted fragment is held to the board's counts. Vias reach the count check; tracks do not,
/// because the text for one more track than the limit, even in records this short, exceeds the
/// 8 MiB text limit, which refuses the paste first.
#[test]
fn pasted_fragments_stop_at_the_via_limit_and_the_text_limit() {
    use crate::board::clipboard::{BoardFragment, PASTE};
    let fragment = |layers: Value, tracks: Vec<Value>, vias: Vec<Value>| {
        json!({
            "format":"pcbcraft-clipboard/1","kind":"board","source_project":Uuid::from_u128(7),"source_board":Uuid::from_u128(8),
            "cut":false,"anchor":at(0, 0),"circuits":[],"footprints":[],"layers":layers,"drawings":[],"tracks":tracks,"vias":vias
        })
        .to_string()
    };
    let via = |k: usize| json!({"id":Uuid::from_u128(2 << 64 | k as u128),"at":at((k % 128) as i64 * MM, (k / 128) as i64 * MM),"diameter_nm":600_000,"drill_nm":300_000});
    let track = |k: usize| json!({"id":Uuid::from_u128(1 << 64 | k as u128),"layer":Uuid::from_u128(9),"width_nm":DEFAULT_WIDTH_NM,"start":at(0, 0),"end":at(MM, 0)});

    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Paste limits","create_board":true})).unwrap();
    let mut paste = |text: String| s.apply(PASTE, &json!({"text":text,"x_nm":0,"y_nm":0,"expected_revision":s.revision()})).unwrap_err();

    assert!(BoardFragment::from_text(&fragment(json!([]), vec![], (0..MAX_VIAS).map(via).collect())).is_ok());
    let error = paste(fragment(json!([]), vec![], (0..=MAX_VIAS).map(via).collect()));
    assert!(matches!(&error, crate::CommandError::InvalidParams(_)), "{error:?}");
    assert!(error.to_string().contains("board clipboard resource limit exceeded"), "{error}");

    let text = fragment(json!([]), (0..=MAX_TRACKS).map(track).collect(), vec![]);
    assert!(text.len() > crate::clipboard::MAX_BYTES, "{} bytes", text.len());
    let error = paste(text);
    assert!(matches!(&error, crate::CommandError::InvalidParams(_)), "{error:?}");
    assert!(error.to_string().contains("8 MiB"), "{error}");
}

/// Columns of 129 vertices, 0.5 mm apart: 128 segments with a layer change every fourth vertex,
/// so each column adds 32 vias and ends on one. Sixteen pasted copies of a 32-column block, in
/// two rows of eight, make 512 columns and fill both limits exactly.
const COLUMNS: i64 = 32;
const COPIES: i64 = 16;
const VERTICES: i64 = 129;
/// Block placement: copies sit side by side, and the second row of eight starts 70 mm up.
fn block_offset(copy: i64) -> Point {
    at((copy % 8) * COLUMNS * MM, (copy / 8) * 70 * MM)
}

/// Collect committed commands and their resulting revisions, ignoring history-root notifications.
#[derive(Debug, Default)]
struct EditLog(Mutex<Vec<(String, u64)>>);

impl EditObserver for EditLog {
    /// The test measures commits, not the initial root notification.
    fn opened(&self, _: Arc<Project>) {}

    /// Record each publication so the test can distinguish zero, one or multiple transactions.
    fn committed(&self, edit: CommittedEdit) {
        self.0.lock().unwrap().push((edit.command, edit.revision));
    }
}

/// Each public Cut route publishes one edit for a small selection. Execute returns the bounded
/// cut fragment; one Undo from either route restores the removed track.
#[test]
fn small_board_cut_routes_publish_once_and_undo() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Cut","create_board":true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    let layer = copper_layers(&s)[0];
    s.apply(ADD_TRACKS, &json!({"layer":layer,"points":[at(MM, MM),at(2 * MM, MM)],"expected_revision":s.revision()})).unwrap();
    let track = view(&s).tracks()[0].id;
    for with_text in [true, false] {
        let log = Arc::new(EditLog::default());
        s.observe_edits(Some(log.clone()));
        let before = s.revision();
        let cut = json!({"items":{"tracks":[track]},"expected_revision":before});
        let revision = if with_text {
            let result = s.execute(CUT, &cut).unwrap();
            let fragment: Value = serde_json::from_str(result["clipboard"].as_str().unwrap()).unwrap();
            assert_eq!(fragment["cut"], true);
            assert_eq!(fragment["tracks"][0]["id"], json!(track));
            result["revision"].as_u64().unwrap()
        } else {
            s.apply(CUT, &cut).unwrap()
        };
        assert_eq!(revision, before + 1);
        assert!(view(&s).tracks().is_empty());
        assert_eq!(*log.0.lock().unwrap(), [(CUT.to_owned(), revision)]);
        s.apply("edit.undo", &Value::Null).unwrap();
        assert_eq!(view(&s).tracks()[0].id, track);
    }
}

/// Add 4,096 original four-pad packages through library/placement/board clipboard commands.
/// Physical and schematic copies use separate explicit anchors in a 64 by 64 grid.
fn add_envelope_footprints(s: &mut Session) {
    let terminals: Vec<_> = (1..=4).map(|n| json!({"id":n.to_string(),"electrical_type":"passive"})).collect();
    let pins: Vec<_> = (0..4).map(|i| json!({"terminal":(i+1).to_string(),"at_nm":[(i%2*2-1)*1_270_000,(i/2*2-1)*1_270_000]})).collect();
    let symbol = json!({"format":"pcbcraft-symbol/1","id":"quad","revision":1,"name":"Four terminal fixture","reference_prefix":"U","default_value":"QUAD",
        "terminals":terminals,"units":[{"id":"main","drawing":[],"pins":pins}]});
    let pads: Vec<_> = (0..4)
        .map(|i| {
            json!({"number":(i+1).to_string(),"center":{"x_nm":(i%2*2-1)*500_000,"y_nm":(i/2*2-1)*500_000},
        "width_nm":400_000,"height_nm":400_000,"rotation":0,"shape":"circle","copper":"component_side"})
        })
        .collect();
    let footprint = json!({"format":"pcbcraft-footprint/1","library":"capacity","id":"quad","revision":1,"name":"Four pad fixture","license":"MIT OR Apache-2.0",
        "source":{"kind":"original","reference":"PCBcraft capacity fixture","locator":"Synthetic four-pad square"},"pads":pads,
        "graphics":[{"purpose":"courtyard","center":{"x_nm":0,"y_nm":0},"width_nm":2*MM,"height_nm":2*MM,"rotation":0}]});
    let documents = json!({
        "library.json":json!({"format":"pcbcraft-library/1","id":"capacity","name":"Capacity fixtures","license":"MIT OR Apache-2.0"}).to_string(),
        "symbols/quad.json":symbol.to_string(),"footprints/quad.json":footprint.to_string()
    });
    let loaded = s.execute(crate::library::sources::LOAD, &json!({"source":"capacity","documents":documents})).unwrap();
    assert_eq!(loaded.as_array().unwrap().iter().find(|source| source["source"] == "capacity").unwrap()["problems"], json!([]));
    let definition = s.libraries.symbol("capacity", "quad", 1).unwrap();
    let digest = crate::library::sources::symbol_digest(&definition).unwrap();
    s.apply(
        crate::PLACE_SYMBOL,
        &json!({"library":"capacity","definition":"quad","definition_revision":1,"definition_digest":digest,
        "x_nm":-400*MM,"y_nm":-300*MM,"expected_revision":s.revision()}),
    )
    .unwrap();
    let component = s.project().unwrap().symbols()[0].component_id();
    s.apply(
        crate::ASSIGN_FOOTPRINT,
        &json!({"component":component,"library":"capacity","definition":"quad","definition_revision":1,
        "mapping":{"1":"1","2":"2","3":"3","4":"4"},"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(crate::INITIALIZE_UPDATE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();
    s.apply(crate::PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":10*MM,"y_nm":200*MM,"expected_revision":s.revision()})).unwrap();
    for step in 0..12 {
        let footprints: Vec<_> = view(s).footprints().map(|footprint| footprint.id).collect();
        let copied = s.execute(crate::board::clipboard::COPY, &json!({"items":{"footprints":footprints},"expected_revision":s.revision()})).unwrap();
        let text = copied["clipboard"].as_str().unwrap();
        let fragment = crate::board::clipboard::BoardFragment::from_text(text).unwrap();
        let anchor = fragment.anchor();
        let (columns, rows) = if step < 6 { (1_i64 << step, 0) } else { (0, 1_i64 << (step - 6)) };
        let sheet = s.project().unwrap().sheet_target().id();
        let destinations: std::collections::BTreeMap<_, _> = fragment
            .circuits()
            .iter()
            .map(|circuit| {
                let origin = circuit.anchor();
                (
                    circuit.source_sheet,
                    crate::board::clipboard::SchematicDestination {
                        sheet,
                        at: Point {
                            x_nm: origin.x_nm + columns * 10 * crate::schematic::GRID_NM,
                            y_nm: origin.y_nm + rows * 8 * crate::schematic::GRID_NM,
                        },
                    },
                )
            })
            .collect();
        s.apply(
            crate::board::clipboard::PASTE,
            &json!({"text":text,"x_nm":anchor.x_nm+columns*3*MM,"y_nm":anchor.y_nm+rows*3*MM,
            "schematic_targets":destinations,"expected_revision":s.revision()}),
        )
        .unwrap();
    }
    let board = view(s);
    assert_eq!(board.footprints().count(), 4096);
    assert_eq!(board.footprints().map(|footprint| footprint.pads.len()).sum::<usize>(), 16_384);
}

/// Fill a 64-layer board with 4,096 four-pad footprints and the full track/via limits.
/// Keep the existing edit and clipboard refusal checks, verify the board reloads identically
/// through the split and packed readers, and check the reloaded board for DRC findings.
#[test]
fn board_at_the_track_and_via_limits_saves_reloads_and_checks_clean() {
    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Capacity","create_board":true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":64,"expected_revision":s.revision()})).unwrap();
    add_envelope_footprints(&mut s);
    let outline = view(&s).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let (right, top) = (10 * MM + 8 * COLUMNS * MM + 5 * MM, 400 * MM);
    s.apply(
        ADD_DRAWING,
        &json!({"layer":outline,"points":[at(5 * MM, 5 * MM),at(right, 5 * MM),at(right, top),at(5 * MM, top)],"closed":true,"expected_revision":s.revision()}),
    )
    .unwrap();
    let copper = copper_layers(&s);
    for column in 0..COLUMNS {
        let points: Vec<_> = (0..VERTICES).map(|v| at(10 * MM + column * MM, 10 * MM + v * 500_000)).collect();
        let changes: Vec<_> = (1..VERTICES / 4 + 1).map(|k| json!({"at":k * 4,"layer":copper[k as usize % 2]})).collect();
        s.apply(
            ADD_TRACKS,
            &json!({"layer":copper[0],"width_nm":200_000,"points":points,"layer_changes":changes,"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()}),
        )
        .unwrap();
    }
    let board = &s.project().unwrap().board;
    let block = json!({
        "footprints":[],
        "drawings":[],
        "tracks":board.tracks.iter().map(|t| t.id).collect::<Vec<_>>(),
        "vias":board.vias.iter().map(|v| v.id).collect::<Vec<_>>(),
    });
    let copied = s.execute(crate::board::clipboard::COPY, &json!({"items":block,"expected_revision":s.revision()})).unwrap();
    let text = copied["clipboard"].as_str().unwrap();
    let anchor: Point = serde_json::from_value(serde_json::from_str::<Value>(text).unwrap()["anchor"].clone()).unwrap();
    for copy in 1..COPIES {
        let offset = block_offset(copy);
        let (x, y) = (anchor.x_nm + offset.x_nm, anchor.y_nm + offset.y_nm);
        s.apply(crate::board::clipboard::PASTE, &json!({"text":text,"x_nm":x,"y_nm":y,"expected_revision":s.revision()})).unwrap();
    }
    let board = &s.project().unwrap().board;
    assert_eq!((board.tracks.len(), board.vias.len()), (MAX_TRACKS, MAX_VIAS));

    let snapshot = s.snapshot().unwrap();
    let revision = s.revision();
    let history = (s.undo.len(), s.redo.len());
    let documents = encode_documents(snapshot.clone()).unwrap();
    let extra = [at(5 * MM + MM, 5 * MM + MM), at(5 * MM + 2 * MM, 5 * MM + MM)];
    for (command, params, name, maximum, count) in [
        (ADD_TRACKS, json!({"layer":copper[0],"points":extra,"expected_revision":revision}), "tracks", MAX_TRACKS, MAX_TRACKS + 1),
        (ADD_VIA, json!({"at":extra[0],"expected_revision":revision}), "vias", MAX_VIAS, MAX_VIAS + 1),
        (
            PASTE,
            json!({"text":text,"x_nm":0,"y_nm":0,"expected_revision":revision}),
            "tracks",
            MAX_TRACKS,
            MAX_TRACKS + (COLUMNS * (VERTICES - 1)) as usize,
        ),
    ] {
        let error = s.apply(command, &params).unwrap_err();
        assert!(
            matches!(&error, crate::CommandError::InvalidParams(message) if message == &format!("limit {name} ({maximum}) exceeded: count {count}")),
            "{error}"
        );
        assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
        assert_eq!(s.revision(), revision);
        assert_eq!((s.undo.len(), s.redo.len()), history);
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), documents);
    }
    drop(documents);

    let board = &s.project().unwrap().board;
    let everything = json!({
        "tracks":board.tracks.iter().map(|t| t.id).collect::<Vec<_>>(),
        "vias":board.vias.iter().map(|v| v.id).collect::<Vec<_>>(),
    });
    let snapshot = s.snapshot().unwrap();
    let revision = s.revision();
    let history = (s.undo.len(), s.redo.len());
    let log = Arc::new(EditLog::default());
    s.observe_edits(Some(log.clone()));
    let selection = json!({"items":everything,"expected_revision":revision});
    for (command, with_result) in [(COPY, true), (CUT, true), (CUT, false)] {
        let error = if with_result { s.execute(command, &selection).unwrap_err() } else { s.apply(command, &selection).unwrap_err() };
        assert!(matches!(&error, crate::CommandError::InvalidParams(reason) if reason == "clipboard exceeds the 8 MiB limit"), "{error:?}");
        assert_eq!(s.revision(), revision);
        assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &snapshot));
        assert_eq!((s.undo.len(), s.redo.len()), history);
        assert!(log.0.lock().unwrap().is_empty());
    }
    let first = s.project().unwrap().board.tracks[0].id;
    check_atomic_refusals(
        &mut s,
        &[
            (DELETE_TRACKS, json!({"tracks":[first, first]}), "unique".into()),
            (DELETE_TRACKS, json!({"tracks":[first, Uuid::from_u128(u128::MAX)]}), "existing board items".into()),
        ],
    );
    s.apply(DELETE, &selection).unwrap();
    let board = &s.project().unwrap().board;
    assert_eq!((board.tracks.len(), board.vias.len()), (0, 0));
    s.apply("edit.undo", &Value::Null).unwrap();
    let board = &s.project().unwrap().board;
    assert_eq!((board.tracks.len(), board.vias.len()), (MAX_TRACKS, MAX_VIAS));

    let encode_docs_start = Instant::now();
    let saved = encode_documents(s.snapshot().unwrap()).unwrap();
    let encode_docs_ms = encode_docs_start.elapsed().as_millis();
    let largest = saved.values().map(Vec::len).max().unwrap();
    let total = saved.values().map(Vec::len).sum::<usize>();
    let encode_packed_start = Instant::now();
    let packed = encode_packed(s.snapshot().unwrap()).unwrap();
    let encode_packed_ms = encode_packed_start.elapsed().as_millis();
    let (largest_path, _) = saved.iter().max_by_key(|(_, bytes)| bytes.len()).unwrap();
    assert_eq!(
        largest.div_ceil(1024 * 1024) * 1024 * 1024,
        MAX_DOCUMENT_BYTES,
        "the envelope sets the smallest whole-MiB budget: largest={largest} ({largest_path}), documents={total}, archive={}",
        packed.len(),
    );
    assert!(total <= MAX_DOCUMENTS_BYTES, "{total} bytes");
    assert!(packed.len() <= MAX_ARCHIVE_BYTES, "{} bytes", packed.len());
    let decode_packed_start = Instant::now();
    let packed_reopened = decode_packed(&packed).unwrap().project;
    let decode_packed_ms = decode_packed_start.elapsed().as_millis();
    assert_eq!(encode_documents(packed_reopened.clone()).unwrap(), saved);
    assert_eq!(encode_packed(packed_reopened).unwrap(), packed, "canonical packed export is byte-identical after reopen");
    let decode_docs_start = Instant::now();
    let reopened = decode_documents(&saved).unwrap();
    let decode_docs_ms = decode_docs_start.elapsed().as_millis();
    let board = reopened.board_view(reopened.board_target().unwrap()).unwrap();
    assert_eq!(board.footprints().count(), 4096);
    assert_eq!(board.footprints().map(|footprint| footprint.pads.len()).sum::<usize>(), 16_384);
    assert_eq!(board.layers().iter().filter(|layer| layer.purpose == LayerPurpose::Copper).count(), 64);
    assert_eq!((board.tracks().len(), board.vias().len()), (MAX_TRACKS, MAX_VIAS));
    assert_eq!(encode_documents(reopened.clone()).unwrap(), saved, "re-encoding reopened documents changes nothing");

    let mut loaded = Session::default();
    loaded.open_snapshot(reopened);
    let check_design_start = Instant::now();
    let result = loaded.execute(CHECK_DESIGN, &json!({})).unwrap();
    let check_design_ms = check_design_start.elapsed().as_millis();
    assert_eq!(result["design_check"]["total"], 0, "{:#}", result["design_check"]["counts"]);
    println!(
        "board_envelope_18mib layers=64 footprints=4096 pads=16384 tracks={MAX_TRACKS} vias={MAX_VIAS} largest_path={largest_path} largest_bytes={largest} total_bytes={total} archive_bytes={} encode_docs_ms={encode_docs_ms} encode_packed_ms={encode_packed_ms} decode_packed_ms={decode_packed_ms} decode_docs_ms={decode_docs_ms} check_design_ms={check_design_ms}",
        packed.len(),
    );
}

/// A real class and assigned via activate source-contact defaults. The far-away synthetic copper
/// stays sparse, uses fixed-width coordinates, and goes through the ordinary native decoder.
fn classified_capacity_board(track_count: usize) -> (Project, Value, Point, [Uuid; 2]) {
    let mut s = routed_fixture();
    let registry = s.project().unwrap().inspect_net_registry().unwrap();
    let target = json!({"kind":"derived","anchor":registry["nets"][0]["anchor"]});
    s.apply(
        crate::net_classes::CREATE,
        &json!({"name":"Capacity test", "rules":{"preferred_via_diameter_nm":900_000}, "expected_revision":s.revision()}),
    )
    .unwrap();
    let class = s.project().unwrap().net_classes().definitions.last().unwrap().id;
    s.apply(crate::nets::SET_CLASSES, &json!({"target":target,"classes":[class],"expected_revision":s.revision()})).unwrap();
    let source = at(-30 * MM, -30 * MM);
    s.apply(ADD_VIA, &json!({"at":source,"target":target,"expected_revision":s.revision()})).unwrap();
    assert_eq!(view(&s).route_rules_at(source, None).unwrap().unwrap().via_sizes(None, None).unwrap().0, 900_000);
    let [front, back] = copper_layers(&s).try_into().unwrap();
    let mut project = s.project().unwrap().clone();
    let board = Arc::make_mut(&mut project.board);
    let sparse_point = |i: usize, y: i64| at((-600 + (i % 256) as i64) * MM, (y + (i / 256) as i64) * MM);
    board.tracks.extend((0..track_count).map(|i| {
        let start = sparse_point(i, -800);
        Track { id: Uuid::from_u128(i as u128 + 1), locked: false, layer: front, width_nm: 200_000, start, end: at(start.x_nm + 200_000, start.y_nm) }
    }));
    board.vias.extend((0..MAX_VIAS - 1).map(|i| Via {
        test_points: Default::default(),
        id: Uuid::from_u128((MAX_TRACKS + i + 1) as u128),
        stitch_group: None,
        locked: false,
        at: sparse_point(i, -500),
        diameter_nm: DEFAULT_VIA_DIAMETER_NM,
        drill_nm: DEFAULT_VIA_DRILL_NM,
        net_assignment: None,
        protection: None,
        span: None,
    }));
    board.vias.sort_by_key(|via| via.id);
    (project, target, source, [front, back])
}

/// Count-limit refusals must name the bound and leave the session unchanged.
fn check_atomic_refusals(s: &mut Session, commands: &[(&str, Value, String)]) {
    check_atomic_refusals_with(s, commands, |reason, expected| reason.contains(expected.as_str()));
}

/// Refusals must not replace Arc identity, push history, raise revision or publish a committed edit.
fn check_atomic_refusals_with<T>(s: &mut Session, commands: &[(&str, Value, T)], check: impl Fn(&str, &T) -> bool) {
    let snapshot = s.snapshot().unwrap();
    let revision = s.revision();
    let history = (s.undo.len(), s.redo.len());
    let log = Arc::new(EditLog::default());
    s.observe_edits(Some(log.clone()));
    for (command, params, expected) in commands {
        let mut params = params.clone();
        params["expected_revision"] = json!(revision);
        let error = s.apply(command, &params).unwrap_err();
        assert!(matches!(&error, crate::CommandError::InvalidParams(reason) if check(reason, expected)), "{command}: {error:?}");
        assert_eq!(s.revision(), revision);
        assert!(Arc::ptr_eq(&s.snapshot().unwrap(), &snapshot));
        assert_eq!((s.undo.len(), s.redo.len()), history);
        assert!(log.0.lock().unwrap().is_empty());
    }
}

/// Count a final-vertex via as well as a standalone via, and skip source geometry on both the
/// via and track limits, even though an assigned net would supply default dimensions.
#[test]
fn count_overflows_refuse_before_classified_source_geometry() {
    let (project, _, source, [front, back]) = classified_capacity_board(MAX_TRACKS - 1);
    let mut s = Session::default();
    let saved = encode_documents(Arc::new(project.clone())).unwrap();
    s.open_snapshot(decode_documents(&saved).unwrap());
    let extra = [source, at(source.x_nm + MM, source.y_nm)];
    let via_limit = format!("limit vias ({MAX_VIAS}) exceeded: count {}", MAX_VIAS + 1);
    FORBID_SYNCHRONOUS_GEOMETRY.set(true);
    check_atomic_refusals(
        &mut s,
        &[
            (ADD_VIA, json!({"at":extra[1]}), via_limit.clone()),
            (ADD_TRACKS, json!({"layer":front,"points":extra,"layer_changes":[{"at":1,"layer":back}]}), via_limit),
            (
                ADD_TRACKS,
                json!({"layer":front,"points":[extra[0],extra[1],at(source.x_nm + 2 * MM, source.y_nm)]}),
                format!("limit tracks ({MAX_TRACKS}) exceeded: count {}", MAX_TRACKS + 1),
            ),
        ],
    );
    FORBID_SYNCHRONOUS_GEOMETRY.set(false);
}

/// A new segment fits alone, but splitting an existing segment in the same route needs one more slot,
/// and must refuse before resolving classified source defaults or cloning the board.
#[test]
fn compound_route_counts_replacement_growth_atomically() {
    let (project, _, source, [front, _]) = classified_capacity_board(MAX_TRACKS - 1);
    let original = &project.board.tracks[0];
    let path = [original.start, at(original.start.x_nm + 100_000, original.start.y_nm), original.end];
    let omitted_width = json!({"layer":front,"points":[source,at(source.x_nm + MM, source.y_nm)],
        "replacements":[{"track":original.id,"points":path}]});
    let explicit_width = json!({"layer":front,"width_nm":200_000,"points":[source,at(source.x_nm + MM, source.y_nm)],
        "replacements":[{"track":original.id,"points":path}]});
    let mut s = Session::default();
    s.open_snapshot(Arc::new(project));
    let expected = format!("limit tracks ({MAX_TRACKS}) exceeded: count {}", MAX_TRACKS + 1);
    FORBID_SYNCHRONOUS_GEOMETRY.set(true);
    check_atomic_refusals_with(
        &mut s,
        &[(ADD_TRACKS, omitted_width, expected.as_str()), (ADD_TRACKS, explicit_width, expected.as_str())],
        |reason, expected| reason == *expected,
    );
    FORBID_SYNCHRONOUS_GEOMETRY.set(false);
}

/// Fill to within one track record of the native board document ceiling. Straight-copper
/// edits and an exact arc record exhaust the remaining bytes without publishing an unsaveable board.
#[test]
fn board_document_budget_refuses_addition_locking_and_via_assignment_atomically() {
    let (mut project, target, _, [front, _]) = classified_capacity_board(MAX_TRACKS - 1);
    let path = project.board_document_path().unwrap();
    let bytes = encode_documents(Arc::new(project.clone())).unwrap()[&path].len();
    let sample = &project.board.tracks[0];
    let locked = Track { locked: true, ..sample.clone() };
    let lock_growth = serde_json::to_vec(&locked).unwrap().len() - serde_json::to_vec(sample).unwrap().len();
    let board = Arc::make_mut(&mut project.board);
    // Fill most of the remaining bytes with valid via intent, then use the smaller lock
    // records to approach the exact limit. Keep eight unlocked tracks and eight automatic vias.
    let assignment = board.vias.iter().find_map(|via| via.net_assignment).unwrap();
    let sample = board.vias.iter().find(|via| via.net_assignment.is_none()).unwrap();
    let assigned = Via { net_assignment: Some(assignment), ..sample.clone() };
    let assignment_growth = serde_json::to_vec(&assigned).unwrap().len() - serde_json::to_vec(sample).unwrap().len();
    let room = MAX_DOCUMENT_BYTES - bytes - 32;
    let assignments = room.saturating_sub((board.tracks.len() - 8) * lock_growth).div_ceil(assignment_growth);
    let unassigned = board.vias.iter().filter(|via| via.net_assignment.is_none()).count();
    assert!(assignments + 8 <= unassigned);
    for via in board.vias.iter_mut().filter(|via| via.net_assignment.is_none()).take(assignments) {
        via.net_assignment = Some(assignment);
    }
    let locks = (room - assignments * assignment_growth) / lock_growth;
    for track in &mut board.tracks[..locks] {
        track.locked = true;
    }
    let saved = encode_documents(Arc::new(project)).unwrap();
    assert_eq!(saved[&path].len(), bytes + assignments * assignment_growth + locks * lock_growth);
    assert!((32..32 + lock_growth).contains(&(MAX_DOCUMENT_BYTES - saved[&path].len())));
    let mut s = Session::default();
    s.open_snapshot(decode_documents(&saved).unwrap());
    let board = view(&s);
    let track_ids: Vec<_> = board.tracks()[locks..locks + 8].iter().map(|track| track.id).collect();
    let via_ids: Vec<_> = board.vias().iter().filter(|via| via.net_assignment.is_none()).take(8).map(|via| via.id).collect();
    let board = board.target.board;
    s.apply(SET_COPPER_LOCKED, &json!({"board":board,"tracks":[track_ids[0]],"locked":true,"expected_revision":s.revision()})).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap()[&path].len(), saved[&path].len() + lock_growth);
    s.apply("edit.undo", &Value::Null).unwrap();
    check_atomic_refusals_with(
        &mut s,
        &[
            (ADD_TRACKS, json!({"layer":front,"points":[at(-700 * MM,-900 * MM),at(-699 * MM,-900 * MM)],"width_nm":200_000}), ()),
            (SET_COPPER_LOCKED, json!({"board":board,"tracks":track_ids,"locked":true}), ()),
            (SET_VIA_NET, json!({"board":board,"vias":via_ids,"target":target}), ()),
            (
                super::super::arc::SET_ARCS,
                json!({"board":board,"arcs":[{
                    "id":Uuid::from_u128(u128::MAX),"layer":front,"width_nm":250_000,
                    "center":at(0,0),"start":at(5 * MM,0),"end":at(0,5 * MM),"direction":"clockwise"
                }]}),
                (),
            ),
        ],
        |reason, _| crate::limits::reports_document_overflow(reason),
    );
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
}

/// A pad mark must fit before publication even when the board has no routed copper.
#[test]
fn board_document_budget_refuses_pad_mark_on_unrouted_board_atomically() {
    use crate::board::{
        test_points::{Flags, Record, Sides},
        update::{DISPLAY_FORMAT, MAX_BASELINE_BYTES, NetState, TerminalKey},
    };

    let mut s = Session::default();
    s.apply("project.new", &json!({"name":"Pad mark budget","create_board":true})).unwrap();
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    add_envelope_footprints(&mut s);
    let mut project = s.project().unwrap().clone();
    let path = project.board_document_path().unwrap();
    assert!(project.board.tracks.is_empty() && project.board.vias.is_empty() && project.board.arcs.is_empty());
    let pad_id = project.board.footprints()[0].id;
    let pad = format!("footprint-{pad_id}");
    let board = project.board_target().unwrap().board;

    // Pad marks on the other terminals consume board bytes without adding routed copper
    // or running the accepted baseline past its separate 16 MiB cap.
    let flags = Flags { assembly: Some(Sides::Bottom), fabrication: Some(Sides::Bottom) };
    let marks = project
        .board
        .footprints()
        .iter()
        .flat_map(|footprint| {
            (1..=4)
                .filter(move |&number| (footprint.id, number) != (pad_id, 1))
                .map(move |number| Record::pad(footprint.id, number.to_string(), flags))
        })
        .collect();
    let data = Arc::make_mut(&mut project.board);
    data.install_test_points(marks).unwrap();
    let baseline = Arc::make_mut(data.baseline.as_mut().unwrap());
    assert!(baseline.nets.is_empty());
    baseline.format = DISPLAY_FORMAT.into();
    for (i, components) in baseline.components.keys().copied().take(4).collect::<Vec<_>>().as_chunks::<2>().0.iter().enumerate() {
        let terminals = components.iter().map(|&component| TerminalKey { component, terminal: "1".into() }).collect();
        baseline.nets.push(NetState { display_name: Some(format!("Budget {i}")), terminals, names: Vec::new(), origin: None });
    }
    let baseline_bytes = baseline.encode().unwrap().len();
    let bytes = encode_documents(Arc::new(project.clone())).unwrap()[&path].len();
    let baseline = Arc::make_mut(Arc::make_mut(&mut project.board).baseline.as_mut().unwrap());
    let suffix = "🟦".repeat(185);
    let mut remaining = MAX_DOCUMENT_BYTES.checked_sub(bytes + 32).unwrap();
    assert!(baseline_bytes + remaining <= MAX_BASELINE_BYTES);
    for i in 0.. {
        let net = &mut baseline.nets[i % 2];
        let name = format!("budget-{i:05}-{suffix}");
        let framing = if net.names.is_empty() { 2 } else { 3 }; // quotes and optional comma
        if remaining < name.len() + framing {
            if remaining >= 4 {
                let len = remaining - framing - 1;
                net.names.push(format!("z{}{}", "🟦".repeat(len / 4), "x".repeat(len % 4)));
            } else {
                net.names.last_mut().unwrap().push_str(&"x".repeat(remaining));
            }
            break;
        }
        remaining -= name.len() + framing;
        net.names.push(name);
    }
    let saved = encode_documents(Arc::new(project)).unwrap();
    assert_eq!(MAX_DOCUMENT_BYTES - saved[&path].len(), 32);
    s.open_snapshot(decode_documents(&saved).unwrap());
    check_atomic_refusals_with(
        &mut s,
        &[(
            crate::board::test_points::SET_TEST_POINT,
            json!({"board":board,"target":{"kind":"pad","footprint":pad,"pad":"1"},"purpose":"assembly","sides":"top"}),
            (),
        )],
        |reason, _| crate::limits::reports_document_overflow(reason),
    );
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), saved);
}

/// Add `footprints` far-away board-only 1,024-pad footprints with pad marks so unrouted
/// capacity tests can reach the 18 MiB board document limit without pushing the embedded
/// accepted baseline past its separate 16 MiB cap or adding routed tracks or vias.
pub(crate) fn add_unrouted_board_padding(project: &mut Project, footprints: usize) {
    use crate::board::{
        Footprint,
        definition::{CURRENT_FORMAT, CopperBinding, FootprintDefinition, MAX_PADS, PadShape, RectPad, Source},
        test_points::{Flags, Sides},
    };
    use std::collections::BTreeMap;

    let pads: Vec<RectPad> = (0..MAX_PADS)
        .map(|i| RectPad {
            number: (i + 1).to_string(),
            center: Point { x_nm: (i % 32) as i64 * MM, y_nm: (i / 32) as i64 * MM },
            width_nm: 400_000,
            height_nm: 400_000,
            rotation: 0,
            shape: PadShape::Rectangle,
            copper: CopperBinding::ComponentSide,
            corner_radius_nm: 0,
            drill_nm: None,
            plated_slot: None,
            machining: Vec::new(),
            opposite_copper: None,
            pad_stack: None,
            process: None,
            finished_hole: None,
            castellated: false,
        })
        .collect();
    let definition = Arc::new(FootprintDefinition {
        format: CURRENT_FORMAT.into(),
        library: "capacity".into(),
        id: "pad-grid".into(),
        revision: 1,
        name: "Capacity 1024-pad grid".into(),
        license: "CC0-1.0".into(),
        source: Source { kind: "original".into(), reference: "PCBcraft capacity fixture".into(), locator: "Synthetic 1024-pad grid".into() },
        pads,
        non_plated_holes: Vec::new(),
        mechanical_slots: Vec::new(),
        user_layers: Vec::new(),
        layer_artwork: Vec::new(),
        fields: Vec::new(),
        process: None,
        outline_cutouts: Vec::new(),
        outline_segments: Vec::new(),
        net_ties: Vec::new(),
        jumper_groups: Vec::new(),
        rule_areas: Vec::new(),
        assets: Vec::new(),
        imported_body_models: Vec::new(),
        reference_images: Vec::new(),
        graphics: Vec::new(),
        artwork: Vec::new(),
        silkscreen: Vec::new(),
        reference: None,
        reference_offset: None,
        orientation: None,
        assembly_label: None,
        courtyard_required: false,
    });
    definition.validate().unwrap();
    let pad_numbers: Vec<String> = (1..=MAX_PADS).map(|n| n.to_string()).collect();
    let flags = Flags { assembly: Some(Sides::Bottom), fabrication: Some(Sides::Bottom) };
    let test_points: BTreeMap<String, Flags> = pad_numbers.iter().map(|pad| (pad.clone(), flags)).collect();
    let start_id = project.highest_id().max(10_000) + 1;
    let board = Arc::make_mut(&mut project.board);
    board.definitions.insert(definition.key(), definition);
    for k in 0..footprints {
        let id = start_id + k as u64;
        let footprint = Footprint {
            id,
            component: 0,
            board_reference: Some(format!("H{}", k + 1)),
            definition: "pad-grid".into(),
            definition_revision: 1,
            library: Some("capacity".into()),
            mapping: Some(BTreeMap::new()),
            unconnected_pads: pad_numbers.clone(),
            pin_1_pad: 0,
            x_nm: -400 * MM - (k as i64 % 8) * 40 * MM,
            y_nm: -400 * MM - (k as i64 / 8) * 40 * MM,
            rotation: 0,
            bottom: false,
            locked: false,
            reference_offset: None,
            reference_text: None,
            test_points: test_points.clone(),
            pad_overrides: BTreeMap::new(),
        };
        board.append_saved(footprint).unwrap();
    }
    let highest = project.highest_id();
    if let Some(high_water) = project.numeric_id_high_water.as_mut() {
        *high_water = (*high_water).max(highest);
    }
}

/// Leave exactly `slack` bytes available in a valid board with a routed fixture baseline.
pub(crate) fn fill_board_to_slack(project: &mut Project, slack: usize) {
    add_unrouted_board_padding(project, 36);
    let path = project.board_document_path().unwrap();
    let bytes = encode_documents(Arc::new(project.clone())).unwrap()[&path].len();
    // Fill the remaining bytes with bounded historical labels, keeping the embedded baseline
    // under its separate 16 MiB cap. Two accepted multi-terminal nets share the load so
    // neither exceeds its per-net label limit.
    let baseline = Arc::make_mut(Arc::make_mut(&mut project.board).baseline.as_mut().unwrap());
    let baseline_bytes = baseline.encode().unwrap().len();
    let nets: Vec<_> = baseline.nets.iter_mut().filter(|net| net.terminals.len() >= 2).take(2).collect();
    let mut nets: [&mut crate::board::update::NetState; 2] = nets.try_into().unwrap();
    let suffix = "🟦".repeat(185);
    let mut remaining = MAX_DOCUMENT_BYTES - bytes - slack;
    assert!(baseline_bytes + remaining <= crate::board::update::MAX_BASELINE_BYTES);
    for i in 0.. {
        let net = &mut nets[i % 2];
        let name = format!("budget-{i:05}-{suffix}");
        let framing = if net.names.is_empty() { 2 } else { 3 }; // quotes and optional comma
        if remaining < name.len() + framing {
            if remaining >= 4 {
                let len = remaining - framing - 1;
                net.names.push(format!("z{}{}", "🟦".repeat(len / 4), "x".repeat(len % 4)));
            } else {
                net.names.last_mut().unwrap().push_str(&"x".repeat(remaining));
            }
            break;
        }
        remaining -= name.len() + framing;
        net.names.push(name);
    }
}

/// Six coordinates grow by 36 decimal bytes: preview and apply both admit equality and reject one over.
#[test]
fn transformed_arc_preview_and_apply_share_the_last_native_board_byte() {
    use super::super::arc::{SET_ARCS, TRANSFORM_ARCS};
    let mut s = routed_fixture();
    let board = s.project().unwrap().board_target().unwrap().board;
    let front = copper_layers(&s)[0];
    let id = Uuid::from_u128(0xa11c);
    s.apply(
        SET_ARCS,
        &json!({"board":board,"expected_revision":s.revision(),"arcs":[{"id":id,"layer":front,"width_nm":250000,
        "center":at(0,0),"start":at(MM,0),"end":at(0,MM),"direction":"clockwise"}]}),
    )
    .unwrap();
    let base = s.project().unwrap().clone();
    assert!(base.board.tracks.is_empty() && base.board.vias.is_empty());
    let path = base.board_document_path().unwrap();
    for slack in [35, 36] {
        let mut project = base.clone();
        fill_board_to_slack(&mut project, slack);
        let docs = encode_documents(Arc::new(project)).unwrap();
        assert_eq!(docs[&path].len(), MAX_DOCUMENT_BYTES - slack);
        s.open_snapshot(decode_documents(&docs).unwrap());
        let snapshot = s.snapshot().unwrap();
        let revision = s.revision();
        let history = (s.undo.len(), s.redo.len());
        let mut preview = Value::Null;
        let mut dry_error = None;
        for dry_run in [true, false] {
            let result = s.execute(
                TRANSFORM_ARCS,
                &json!({"board":board,"arcs":[id],"expected_revision":revision,
                "dx_nm":100*MM,"dy_nm":100*MM,"dry_run":dry_run}),
            );
            if slack == 35 {
                let reason = match result {
                    Err(crate::CommandError::InvalidParams(reason)) if reason.contains("limit") => reason,
                    other => panic!("expected native byte limit refusal, got {other:?}"),
                };
                if dry_run {
                    dry_error = Some(reason);
                } else {
                    assert_eq!(Some(reason), dry_error);
                }
                assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), docs);
            } else {
                let diff = result.unwrap()["arc_tracks"].clone();
                assert_eq!(diff["changed"], true);
                assert_eq!(diff["dry_run"], dry_run);
                if !dry_run {
                    assert_eq!(diff["before"], preview["before"]);
                    assert_eq!(diff["after"], preview["after"]);
                    assert_eq!(s.revision(), revision + 1);
                    assert_eq!((s.undo.len(), s.redo.len()), (history.0 + 1, 0));
                    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap()[&path].len(), MAX_DOCUMENT_BYTES);
                    continue;
                }
                preview = diff;
            }
            assert!(Arc::ptr_eq(&snapshot, &s.snapshot().unwrap()));
            assert_eq!(s.revision(), revision);
            assert_eq!((s.undo.len(), s.redo.len()), history);
        }
    }
}

/// A valid, reopened board with only a few bytes left must reject the same teardrop draft
/// and edit, without replacing the snapshot, revising history or notifying observers.
#[test]
fn teardrop_preview_and_apply_share_the_native_board_budget() {
    use super::super::{
        setup::LayerPurpose,
        teardrop::{EDIT_TEARDROPS, Length, Parameters, Record},
    };

    let (mut project, _, source, [front, _]) = classified_capacity_board(MAX_TRACKS - 1);
    let track = Uuid::from_u128((MAX_TRACKS + MAX_VIAS + 1) as u128);
    let board = Arc::make_mut(&mut project.board);
    let via = board.vias.iter().find(|via| via.at == source).unwrap().id;
    board.tracks.push(Track { id: track, locked: false, layer: front, width_nm: 200_000, start: source, end: at(source.x_nm + 2 * MM, source.y_nm) });
    board.tracks.sort_by_key(|track| track.id);
    let mut session = Session::default();
    session.open_snapshot(Arc::new(project));
    let layer = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let points = [at(-40 * MM, -40 * MM), at(30 * MM, -40 * MM), at(30 * MM, 40 * MM), at(-40 * MM, 40 * MM)];
    session.apply(ADD_DRAWING, &json!({"layer":layer,"points":points,"closed":true,"expected_revision":session.revision()})).unwrap();
    let mut project = session.project().unwrap().clone();
    let path = project.board_document_path().unwrap();
    let bytes = encode_documents(Arc::new(project.clone())).unwrap()[&path].len();
    let sample = &project.board.tracks[0];
    let locked = Track { locked: true, ..sample.clone() };
    let growth = serde_json::to_vec(&locked).unwrap().len() - serde_json::to_vec(sample).unwrap().len();
    // Track locks alone cannot fill the document limit, so first copy the source via's net
    // assignment onto automatic vias, leaving the teardrop via and track untouched.
    let board = Arc::make_mut(&mut project.board);
    let assignment = board.vias.iter().find_map(|candidate| candidate.net_assignment).unwrap();
    let automatic = board.vias.iter().find(|candidate| candidate.id != via && candidate.net_assignment.is_none()).unwrap();
    let assigned = Via { net_assignment: Some(assignment), ..automatic.clone() };
    let assignment_growth = serde_json::to_vec(&assigned).unwrap().len() - serde_json::to_vec(automatic).unwrap().len();
    let room = MAX_DOCUMENT_BYTES - bytes - 32;
    let assignments = room.saturating_sub((MAX_TRACKS - 9) * growth).div_ceil(assignment_growth);
    let unassigned = board.vias.iter().filter(|candidate| candidate.id != via && candidate.net_assignment.is_none()).count();
    assert!(assignments <= unassigned);
    for filler in board.vias.iter_mut().filter(|candidate| candidate.id != via && candidate.net_assignment.is_none()).take(assignments) {
        filler.net_assignment = Some(assignment);
    }
    let locks = (room - assignments * assignment_growth) / growth;
    assert!(locks < MAX_TRACKS - 1);
    for filler in &mut board.tracks[..locks] {
        filler.locked = true;
    }
    let mut fits = project.clone();
    let slack_tracks = 512;
    assert!(slack_tracks <= locks);
    for filler in &mut Arc::make_mut(&mut fits.board).tracks[..slack_tracks] {
        filler.locked = false;
    }
    let fits = encode_documents(Arc::new(fits)).unwrap();
    let saved = encode_documents(Arc::new(project)).unwrap();
    assert!((32..32 + growth).contains(&(MAX_DOCUMENT_BYTES - saved[&path].len())));
    assert_eq!(saved[&path].len() - fits[&path].len(), slack_tracks * growth);
    session.open_snapshot(decode_documents(&saved).unwrap());
    let target = view(&session).target;
    let snapshot = session.snapshot().unwrap();
    let revision = session.revision();
    let history = (session.undo.len(), session.redo.len());
    let log = Arc::new(EditLog::default());
    session.observe_edits(Some(log.clone()));
    let intent = Record {
        id: Uuid::from_u128(u128::MAX),
        via,
        track,
        parameters: Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 90, max_width_nm: None },
    };
    let params =
        |revision, dry_run| json!({"board":target.board,"expected_revision":revision,"dry_run":dry_run,"edits":{"add":[intent],"remove":[]}});
    let preview = session.execute(EDIT_TEARDROPS, &params(revision, true));
    let applied = session.execute(EDIT_TEARDROPS, &params(revision, false));
    assert!(matches!(&preview, Err(crate::CommandError::InvalidParams(reason)) if crate::limits::reports_document_overflow(reason)), "{preview:?}");
    assert_eq!(preview.unwrap_err(), applied.unwrap_err());
    assert!(Arc::ptr_eq(&snapshot, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert_eq!((session.undo.len(), session.redo.len()), history);
    assert!(log.0.lock().unwrap().is_empty());
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);

    // The geometry is the same; only saving enough bytes for the record changes the result.
    session.open_snapshot(decode_documents(&fits).unwrap());
    let revision = session.revision();
    let undo = session.undo.len();
    let mut preview = session.execute(EDIT_TEARDROPS, &params(revision, true)).unwrap()["teardrops"].clone();
    assert_eq!(preview["added"], json!([intent]));
    assert_eq!(session.revision(), revision);
    assert_eq!(session.undo.len(), undo);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), fits);
    let applied = session.execute(EDIT_TEARDROPS, &params(revision, false)).unwrap();
    preview["dry_run"] = json!(false);
    assert_eq!(applied["teardrops"], preview);
    assert_eq!(session.undo.len(), undo + 1);
    let edited = encode_documents(session.snapshot().unwrap()).unwrap();
    assert!(fits[&path].len() < edited[&path].len() && edited[&path].len() <= MAX_DOCUMENT_BYTES);
    let reopened = decode_documents(&edited).unwrap();
    assert_eq!(reopened.board_view(target).unwrap().teardrops(), &[intent]);
    session.execute("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), fits);
}

/// Track `k` of `n` parallel minimum-width diagonals 20 um apart along both axes, so 14 um apart
/// across their width: each runs 1 mm past the origin on both axes, so every track's bounds
/// contain the origin, while no two tracks touch.
fn diagonal(k: usize, n: usize) -> Track {
    const PITCH: i64 = 20_000;
    let c = (k as i64 - n as i64 / 2) * PITCH;
    let (start, end) = if c >= 0 { (at(-MM, c + MM), at(c + MM, -MM)) } else { (at(c - MM, MM), at(MM, c - MM)) };
    Track { id: Uuid::from_u128(1 << 64 | k as u128), locked: false, layer: Uuid::from_u128(9), width_nm: MIN_WIDTH_NM, start, end }
}

/// Common XY bounds do not force an all-pairs traversal on separated diagonal tracks.
/// Also keep the coordinate-range check at the actual supported track limit.
#[test]
fn overlapping_bounds_do_not_join_or_visit_every_isolated_track_pair() {
    let widest = diagonal(0, MAX_TRACKS);
    assert!(widest.start.x_nm.abs().max(widest.end.y_nm.abs()) <= crate::schematic::MAX_CENTER_NM);
    let n = 1024;
    let tracks: Vec<_> = (0..n).map(|k| diagonal(k, n)).collect();
    let mut builder = IslandBuilder::new(&[], &tracks, &[]);
    assert!(builder.bounds.iter().all(|b| b[0] <= 0. && b[1] <= 0. && b[2] >= 0. && b[3] >= 0.));
    assert!(builder.step(n * 64), "fewer visits than the half-million XY pairs");
    let (_, members) = builder.finish(&[], &tracks, &[]);
    assert_eq!(members, (0..n).map(|i| vec![i]).collect::<Vec<_>>());
}
