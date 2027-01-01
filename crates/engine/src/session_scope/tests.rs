use super::*;
use crate::{
    ADD_DRAWING, ADD_TRACKS, DETACH_JUNCTION_BRANCH, DRAW_WIRE, INITIALIZE_BOARD_SETUP, MOVE_SYMBOL, PLACE_FOOTPRINT, PLACE_RESISTOR, Project,
    SET_ASSEMBLY_PROFILE, authoring, catalog,
    error_codes::ErrorCode,
    library::parts::{Package, Reference},
    part_authoring::Record,
    persistence::encode_documents,
    schematic::WireEndpoint,
};
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

/// Create the same board and symbol through the ordinary authoring commands used by clients.
fn fixture() -> Session {
    let mut editor = Session::default();
    editor.apply("project.new", &json!({"name":"Review fixture","create_board":true})).unwrap();
    editor.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":editor.revision()})).unwrap();
    editor.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":editor.revision()})).unwrap();
    editor
}

/// A publisher assertion for the demo resistor symbol, built through the native assertion codec.
fn resistor_assertion() -> sources::lifecycle::Assertion {
    use sources::lifecycle::{Assertion, FORMAT, Policy, Provenance};
    Assertion {
        format: FORMAT.into(),
        address: Reference { library: "parts-demo".into(), id: "resistor-assessment".into(), revision: 1 },
        target: sources::Key { library: "parts-demo".into(), kind: sources::Kind::Symbol, id: "resistor".into(), revision: 1 },
        scheme: Policy::standard().scheme,
        state: "released".into(),
        reason: "Drawing review completed".into(),
        provenance: Provenance { publisher: "Native Parts Demo".into() },
    }
}

/// Load the same validated native source into both hosts before testing the part and lifecycle readers.
fn add_native_part(reader: &mut Session, control: &mut Session) {
    let docs = sources::Documents::from([
        ("lifecycle-assertions/resistor-assessment.r1.json".into(), resistor_assertion().encode().unwrap()),
        ("library.json".into(), include_str!("../../../../examples/native-parts/library.json").into()),
        ("symbols/resistor.json".into(), include_str!("../../../../examples/native-parts/symbols/resistor.json").into()),
        ("footprints/resistor-0603.json".into(), include_str!("../../../../examples/native-parts/footprints/resistor-0603.json").into()),
        ("categories/resistor.json".into(), include_str!("../../../../examples/native-parts/categories/resistor.json").into()),
        ("parts/resistor.json".into(), include_str!("../../../../examples/native-parts/parts/resistor.json").into()),
    ]);
    let source = Arc::new(sources::NativeSource::load(&docs).unwrap());
    reader.install_library_source("scope-test", Arc::clone(&source)).unwrap();
    control.install_library_source("scope-test", source).unwrap();
}

/// Prepare original symbol and part drafts for the two dry-run publication commands.
fn publication_requests() -> (Value, Value) {
    let item = authoring::Item::new(authoring::Kind::Symbol).unwrap();
    let manifest = authoring::publishing::new_library("scope-workshop", "Scope workshop", &item.license).unwrap();
    let reference = |id: &str, revision| Reference { library: "basic-components".into(), id: id.into(), revision };
    let mut record = Record::new_part(reference("connector", 4)).unwrap();
    if let Record::Part(part) = &mut record {
        part.packages.insert(
            "header".into(),
            Package {
                model: None,
                name: "Header".into(),
                footprint: reference("header-1x02-254", 3),
                mapping: [("1".into(), vec!["1".into()]), ("2".into(), vec!["2".into()])].into(),
                unconnected_pads: Vec::new(),
            },
        );
    }
    (json!({"item":item,"documents":{"library.json":manifest}}), json!({"record":record,"documents":{"library.json":manifest}}))
}

/// Preview and cancel through both dispatch paths, using the actual token issued to each
/// session. Tokens intentionally differ, but the rest of the report must agree.
fn preview_and_cancel(reader: &mut Session, control: &mut Session, pair: (&str, &str, &str), params: &Value) {
    let (preview, cancel, key) = pair;
    let mut reports = [Value::Null, Value::Null];
    for (session, report) in [reader, control].into_iter().zip(&mut reports) {
        let before = session.inspect();
        let revision = session.revision();
        *report = session.execute(preview, params).unwrap_or_else(|error| panic!("{preview}: {error}"));
        let token = report[key].as_object_mut().unwrap().remove("plan_token").unwrap();
        assert!(token.is_string());
        if preview == PREVIEW_UPDATE {
            // The input digest is stable, but each preview captures that input under a fresh UUID.
            let capture = report[key]["source"].as_object_mut().unwrap().remove("capture_id").unwrap();
            assert!(capture.as_str().and_then(|text| uuid::Uuid::parse_str(text).ok()).is_some_and(|id| !id.is_nil()));
        }
        session.execute(cancel, &json!({"plan_token":token})).unwrap_or_else(|error| panic!("{cancel}: {error}"));
        assert_eq!(session.inspect(), before);
        assert_eq!(session.apply(preview, params).unwrap(), revision);
        let token = if preview == PREVIEW_UPDATE {
            session.board_update_report().unwrap()["plan_token"].clone()
        } else {
            json!(session.board_setup_preview().unwrap().plan_token)
        };
        assert_eq!(session.apply(cancel, &json!({"plan_token":token})).unwrap(), revision);
        assert_eq!(session.inspect(), before);
    }
    assert_eq!(reports[0], reports[1], "{preview}");
}

/// Exercise every catalog entry against an unrestricted control with applicable inputs.
/// Every authoring command must fail before stale or malformed input affects the result.
#[test]
fn catalog_reads_succeed_and_authoring_commands_are_refused() {
    let mut editor = fixture();
    let profile = uuid::Uuid::from_u128(1);
    editor.apply(SET_ASSEMBLY_PROFILE, &json!({"profile":profile,"content":{"name":"Review","revision":1,"provenance":{"kind":"authored"}},"expected_revision":editor.revision()})).unwrap();
    let edge = editor
        .project()
        .unwrap()
        .boards()
        .next()
        .unwrap()
        .layers()
        .into_iter()
        .find(|layer| layer.purpose == board::setup::LayerPurpose::Outline)
        .unwrap()
        .id;
    editor.apply(net_classes::CREATE, &json!({"name":"Review class","rules":{},"expected_revision":editor.revision()})).unwrap();
    let class = editor.project().unwrap().net_classes().definitions[0].id;
    // A named net gives the appearance query a current derived target.
    editor
        .apply(crate::net_labels::ADD, &json!({"name":"REVIEW","style":"global","x_nm":-90_000_000,"y_nm":0,"expected_revision":editor.revision()}))
        .unwrap();
    editor.apply(ADD_DRAWING, &json!({"layer":edge,"points":[{"x_nm":-20_000_000,"y_nm":-20_000_000},{"x_nm":20_000_000,"y_nm":-20_000_000},{"x_nm":20_000_000,"y_nm":20_000_000},{"x_nm":-20_000_000,"y_nm":20_000_000}],"closed":true,"expected_revision":editor.revision()})).unwrap();
    editor
        .apply(
            crate::net_labels::ADD,
            &json!({"name":"REVIEW[0..1]","style":"bus","x_nm":0,"y_nm":-90_000_000,"expected_revision":editor.revision()}),
        )
        .unwrap();
    // A free jogged wire far from the fixture's parts gives the cleanup preview work to report.
    let far = |x: i64, y: i64| json!({"x_nm":x * crate::schematic::GRID_NM,"y_nm":y * crate::schematic::GRID_NM});
    editor
        .apply(crate::DRAW_WIRE, &json!({"from":far(100, 100),"to":far(110, 100),"bends":[far(104, 100),far(104, 102),far(106, 102),far(106, 100)],"auto_heal":false,"expected_revision":editor.revision()}))
        .unwrap();
    let project = editor.snapshot().unwrap();
    let board = project.board_target().unwrap().board;
    let drawing = project.boards().next().unwrap().drawings()[0].id;
    let (item_publication, part_publication) = publication_requests();
    let remap_item = authoring::Item::new(authoring::Kind::Symbol).unwrap();
    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(project.clone());
    // Use a fresh unrestricted control so openings and runtime revisions match.
    let mut control = Session::default();
    control.open_snapshot(project.clone());
    add_native_part(&mut reader, &mut control);
    let before = reader.inspect();
    let documents = encode_documents(project.clone()).unwrap();
    let revision = reader.revision();
    let symbol = &project.symbols()[0];
    let setup = project.board_setup().unwrap();
    let copper: Vec<_> = setup.copper_stack().map(|facts| facts.layer).collect();
    let layer = copper[0];
    let where_used = symbol_where_used(&project);
    let netlist_text = control.execute(netlist::EXPORT_NETLIST, &json!({})).unwrap()["netlist"]["files"][0]["contents"].clone();
    let net = json!({"kind":"derived","anchor":project.inspect_net_registry().unwrap()["nets"][0]["anchor"]});

    for command in catalog() {
        let id = command.id;
        // These are independent expectations, not derived from the production access policy.
        let params = match id {
            board::height::CHECK_HEIGHTS => json!({"board":board,"max_nm":2_000_000,"heights":{}}),
            netlist::EXPORT_BOARD_NETLIST
            | CHECK_ASSEMBLY
            | board::fill::INSPECT_FILL
            | board::dxf::EXPORT_DXF
            | board::specctra::EXPORT_SPECCTRA_DSN
            | board::fabrication::ipc2581::EXPORT_IPC2581 => {
                json!({"board":board})
            }
            board::impedance::CALCULATE_IMPEDANCE => json!({
                "board": board,
                "signal_layer": copper[0],
                "reference_layers": [copper[1]],
                "topology": "surface_microstrip",
                "mode": "forward",
                "width_nm": 200_000,
            }),
            netlist::COMPARE_NETLIST => json!({"netlist":netlist_text}),
            board::drc::capability::CHECK_CAPABILITY => {
                json!({"board":board,"profile":{"format":"pcbcraft-fabrication-profile/1","id":"00000000-0000-0000-0000-000000000007","revision":1,"name":"Any",
                    "version_date":"2026-12-13","provenance":{"document":"Synthetic"},"units":{"length":"nm","ratio":"1"},
                    "constraints":{"holes":{"min_finished_plated_hole_nm":200_000}}}})
            }
            crate::rule_set::EXPORT => json!({"board":board,"name":"Review rules"}),
            crate::rule_set::EXPORT_TEMPLATE => json!({"board":board}),
            crate::rule_set::PREVIEW => {
                let document = control.execute(crate::rule_set::EXPORT, &json!({})).unwrap()["rule_set"].clone();
                json!({"board":board,"document":document})
            }
            crate::rule_set::DIFF => {
                let document = control.execute(crate::rule_set::EXPORT, &json!({})).unwrap()["rule_set"].clone();
                json!({"before":document,"after":document})
            }
            crate::rule_set::EXPORT_CSV => json!({"board":board,"name":"Review rules"}),
            crate::rule_set::PREVIEW_CSV => {
                let csv = control.execute(crate::rule_set::EXPORT_CSV, &json!({})).unwrap()["csv"].clone();
                json!({"board":board,"csv":csv})
            }
            board::fabrication::review::connectivity::CHECK_CONNECTIVITY => {
                // A read: both hosts check the same generated files and give the same report.
                json!({"board":board,"files":control.execute(EXPORT_FABRICATION, &json!({})).unwrap()["fabrication"]["files"].clone()})
            }
            crate::CHECK_OUTPUT_ORIGINS => {
                // A read: both hosts compare the same recorded output origins and give the same report.
                json!({"board":board,"outputs":[{"name":"placement.csv","origin":{"kind":"board_origin","at":{"x_nm":0,"y_nm":0}}}]})
            }
            crate::net_labels::bus::INSPECT => json!({"id":project.net_labels().last().unwrap().object_id()}),
            no_connect::CHECK
            | erc::RUN
            | erc::REPORT
            | erc::power_tree::POWER_TREE
            | crate::schematic::overlaps::CHECK
            | sheets::page::LIST_TEMPLATES
            | netlist::EXPORT_NETLIST
            | CHECK_DESIGN
            | net_classes::INSPECT
            | design_rules::INSPECT
            | design_rules::KINDS
            | nets::INSPECT_CLASSES
            | nets::SHEET_OVERVIEW
            | part_groups::INSPECT
            | part_groups::INSPECT_GROUPS
            | part_instances::INSPECT_FIELDS
            | INSPECT_LAYER_GROUPS
            | board::preroute::PREROUTE_CHECK
            | board::census::CENSUS
            | sources::LIST
            | sources::AVAILABLE_REVISIONS
            | sources::lifecycle::INSPECT
            | board::relations::commands::LIST
            | board::relations::commands::FEATURES
            | EXPORT_FABRICATION
            | EXPORT_ASSEMBLY
            | crate::INSPECT_VARIANTS
            | crate::buses::INSPECT
            | crate::schematic::sheet_inspect::INSPECT_SHEET
            | crate::BOM
            | crate::CHECK_BOM
            | crate::EXPORT_VARIANT_MATRIX
            | crate::COMPARE_BOM
            | crate::decoupling::INSPECT
            | crate::erc::voltage_rating::INSPECT => json!({}),
            crate::EXPORT_BOM => json!({"format":"xlsx","grouped":true}),
            clipboard_text::LABELS => json!({"text":"N1","style":"local","spacing_nm":2_540_000,"expected_revision":revision}),
            clipboard_text::OUTLINE => json!({"text":"0,0\n10,0\n10,10","units":"mm","closed":true,"expected_revision":revision}),
            clipboard::COPY => json!({"items":{"symbols":[symbol.id()],"wires":[]},"expected_revision":revision}),
            clipboard::blocks::CAPTURE => json!({"name":"Single part","items":{"symbols":[symbol.id()],"wires":[]},"expected_revision":revision}),
            board::clipboard::COPY => json!({"items":{"drawings":[drawing]},"expected_revision":revision}),
            crate::review_comments::LIST => json!({}),
            parameters::LIST => json!({"scope":"project"}),
            parameters::RESOLVE => json!({"text":"@project.Revision"}),
            annotation::PREVIEW | nets::PROPOSE_PAIRS => json!({"expected_revision":revision}),
            sheet_split::PREVIEW => json!({"items":{"symbols":[symbol.id()],"wires":[]},"name":"Split","expected_revision":revision}),
            sheet_split::PREVIEW_MERGE => {
                // A read: this one-sheet fixture has no child sheet to merge, so both hosts must
                // give the same domain refusal, never a scope refusal.
                let params = json!({"sheet":control.project().unwrap().sheet_target().id(),"expected_revision":revision});
                let expected = control.execute(id, &params).unwrap_err();
                assert_eq!(expected.code(), ErrorCode::InvalidParams, "{id}: {expected}");
                for error in [reader.execute(id, &params).unwrap_err(), reader.apply(id, &params).unwrap_err()] {
                    assert_eq!((error.code(), error.to_string()), (expected.code(), expected.to_string()), "{id}");
                }
                continue;
            }
            crate::wire::cleanup::PREVIEW => {
                json!({"items":{"symbols":[],"wires":[project.wires().last().unwrap().id()]},"expected_revision":revision})
            }
            PREVIEW_UPDATE => {
                preview_and_cancel(
                    &mut reader,
                    &mut control,
                    (PREVIEW_UPDATE, CANCEL_UPDATE, "board_update_preview"),
                    &json!({"expected_revision":revision}),
                );
                continue;
            }
            PREVIEW_BOARD_SETUP => {
                preview_and_cancel(
                    &mut reader,
                    &mut control,
                    (PREVIEW_BOARD_SETUP, CANCEL_BOARD_SETUP_PREVIEW, "board_setup_preview"),
                    &json!({"setup":setup,"expected_revision":revision}),
                );
                continue;
            }
            CANCEL_UPDATE | CANCEL_BOARD_SETUP_PREVIEW => continue, // Tested with their corresponding preview.
            EXPORT_TEST_POINTS => {
                // A read: both hosts give the same report or the same refusal, never a scope
                // refusal. The read-only report of marked points is in board::test_point_report::tests.
                let params = json!({"board":board,"purpose":"assembly"});
                // Each session has its own report opening identity; compare everything else.
                let outcome = |result: Result<Value, CommandError>| {
                    result
                        .map(|reply| {
                            let text = reply.to_string();
                            let opening = reply["test_points"]["header"]["opening"].as_str().unwrap_or("<opening>");
                            serde_json::from_str::<Value>(&text.replace(opening, "<opening>")).unwrap()
                        })
                        .map_err(|error| (error.code(), error.to_string()))
                };
                let expected = outcome(control.execute(id, &params));
                assert_eq!(outcome(reader.execute(id, &params)), expected, "{id}");
                let applied = reader.apply(id, &params).map_err(|error| (error.code(), error.to_string()));
                match &expected {
                    Ok(_) => assert_eq!(applied, Ok(revision), "{id}"),
                    Err(error) => assert_eq!(applied.err().as_ref(), Some(error), "{id}"),
                }
                continue;
            }
            board::matching_objects::FIND_MATCHING => {
                // A read: this fixture has no copper or placed footprint to compare with, so both
                // hosts give the same lookup failure. The successful runs are in the module's tests.
                let params = json!({"board":board,"object":"footprint-999","properties":["side"]});
                let expected = control.execute(id, &params).unwrap_err();
                assert_eq!(expected.code(), ErrorCode::NotFound, "{id}: {expected}");
                for error in [reader.execute(id, &params).unwrap_err(), reader.apply(id, &params).unwrap_err()] {
                    assert_eq!((error.code(), error.to_string()), (expected.code(), expected.to_string()), "{id}");
                }
                continue;
            }
            board::bus_selection::RESOLVE_BUS => {
                // A read: this fixture has no accepted board baseline yet, so both hosts give the
                // same unavailable refusal rather than a scope refusal. Successful runs are in
                // board::bus_selection::tests.
                let params = json!({"board":board,"bus":{"name":"REVIEW[0..1]"}});
                let expected = control.execute(id, &params).unwrap_err();
                assert_eq!(expected.code(), ErrorCode::Unavailable, "{id}: {expected}");
                for error in [reader.execute(id, &params).unwrap_err(), reader.apply(id, &params).unwrap_err()] {
                    assert_eq!((error.code(), error.to_string()), (expected.code(), expected.to_string()), "{id}");
                }
                continue;
            }
            board::back_annotation::PREVIEW_REFERENCE_RENUMBER => {
                let params = json!({"board":board,"expected_revision":revision});
                let expected = control.execute(id, &params);
                assert_eq!(reader.execute(id, &params).map_err(|e| e.to_string()), expected.map_err(|e| e.to_string()));
                continue;
            }
            board::back_annotation::PREVIEW_REFERENCE_RENAME => {
                // A read: this fixture has no placed footprint, so both hosts must give the same
                // lookup failure, never a scope refusal. The successful read-only preview is in
                // read_only_sessions_preview_a_board_reference_rename_without_changing_the_project.
                let params = json!({"board":board,"footprint":"footprint-999","reference":"R50","expected_revision":revision});
                let expected = control.execute(id, &params).unwrap_err();
                assert_eq!(expected.code(), ErrorCode::NotFound, "{id}: {expected}");
                for error in [reader.execute(id, &params).unwrap_err(), reader.apply(id, &params).unwrap_err()] {
                    assert_eq!((error.code(), error.to_string()), (expected.code(), expected.to_string()), "{id}");
                }
                continue;
            }
            PREVIEW_ASSEMBLY_PROFILE => json!({"board":board,"profile":profile,"revision":1,"expected_revision":revision}),
            board::plane_zone::PREVIEW_PLANE_ZONE => {
                // Without a plane default, both scopes must report the model's refusal.
                let params = json!({"board":board,"layer":layer,"expected_revision":revision});
                let expected = control.execute(id, &params).unwrap_err();
                assert_eq!(expected.code(), ErrorCode::InvalidParams, "{id}: {expected}");
                assert!(expected.to_string().contains("plane default"), "{id}: {expected}");
                for error in [reader.execute(id, &params).unwrap_err(), reader.apply(id, &params).unwrap_err()] {
                    assert_eq!((error.code(), error.to_string()), (expected.code(), expected.to_string()), "{id}");
                }
                continue;
            }
            board::circular_guide::INSPECT_GUIDES => json!({"board":board}),
            // A read over every net with authored current intent; the fixture authors none, so both
            // hosts report the same empty scan. The scans with findings are in board::power::necks::tests.
            board::power::CURRENT_NECKS => json!({"board":board}),
            crate::page_references::LIST | crate::schematic_pdf::EXPORT_PDF => json!({}),
            board::class_rules::ROUTE_RULES => json!({"at":{"x_nm":0,"y_nm":0},"layer":layer}),
            board::region::INSPECT_REGION => {
                json!({"bounds":{"min":{"x_nm":-100_000_000,"y_nm":-100_000_000},"max":{"x_nm":100_000_000,"y_nm":100_000_000}},"layer":layer})
            }
            board::fabrication::drawing::EXPORT_FABRICATION_DRAWING => json!({"board":board}),
            board::assembly::drawing::EXPORT_ASSEMBLY_DRAWING | crate::EXPORT_TEST_POINT_PLOT | board::idf::EXPORT_IDF => {
                // These reads refuse this fixture identically on both hosts: it has no placed
                // part, outline, recorded thickness or test marks. The exporters' own tests cover
                // successful reads.
                let params = if id == crate::EXPORT_TEST_POINT_PLOT { json!({"board":board,"purpose":"assembly"}) } else { json!({"board":board}) };
                let expected = control.execute(id, &params).unwrap_err();
                assert_ne!(expected.code(), ErrorCode::OutOfScope, "{id}: {expected}");
                for error in [reader.execute(id, &params).unwrap_err(), reader.apply(id, &params).unwrap_err()] {
                    assert_eq!((error.code(), error.to_string()), (expected.code(), expected.to_string()), "{id}");
                }
                continue;
            }
            board::print_set::EXPORT_PRINT_SET => {
                // A read refused the same way on both hosts: the fixture has no saved print set.
                // The successful runs are in board::print_set::tests.
                let params = json!({"board":board,"print_set":"00000000-0000-0000-0000-0000000000a1"});
                let expected = control.execute(id, &params).unwrap_err();
                assert_ne!(expected.code(), ErrorCode::OutOfScope, "{id}: {expected}");
                for error in [reader.execute(id, &params).unwrap_err(), reader.apply(id, &params).unwrap_err()] {
                    assert_eq!((error.code(), error.to_string()), (expected.code(), expected.to_string()), "{id}");
                }
                continue;
            }
            board::power::TRACK_CAPACITY => {
                // A read: the derived target resolves identically on both hosts, never by
                // scope. Here it has no board counterpart; the successful runs are in
                // board::power::tests.
                let params = json!({"target":net,"current":{"value":"1","unit":"A"},"temperature_rise":{"value":"10","unit":"K"}});
                let expected = control.execute(id, &params).unwrap_err();
                assert_ne!(expected.code(), ErrorCode::OutOfScope, "{id}: {expected}");
                for error in [reader.execute(id, &params).unwrap_err(), reader.apply(id, &params).unwrap_err()] {
                    assert_eq!((error.code(), error.to_string()), (expected.code(), expected.to_string()), "{id}");
                }
                continue;
            }
            board::power::VOLTAGE_DROP => {
                // A read with the same derivation story; the source and load pads address
                // real copper on the fixture's nets.
                let params = json!({"target":net,"source":{"footprint":"footprint-2","pad":"1"},"loads":[{"target":{"footprint":"footprint-3","pad":"1"},"current":{"value":"1","unit":"A"}}],"temperature_rise":{"value":"10","unit":"K"}});
                let expected = control.execute(id, &params).unwrap_err();
                assert_ne!(expected.code(), ErrorCode::OutOfScope, "{id}: {expected}");
                for error in [reader.execute(id, &params).unwrap_err(), reader.apply(id, &params).unwrap_err()] {
                    assert_eq!((error.code(), error.to_string()), (expected.code(), expected.to_string()), "{id}");
                }
                continue;
            }
            board::route_length::MEASURE_ROUTES => {
                // A read with the same derivation story as the power analyses; the
                // successful runs are in board::route_length::tests.
                let params = json!({"target":net,"from":{"footprint":"footprint-2","pad":"1"},"to":{"footprint":"footprint-3","pad":"1"}});
                let expected = control.execute(id, &params).unwrap_err();
                assert_ne!(expected.code(), ErrorCode::OutOfScope, "{id}: {expected}");
                for error in [reader.execute(id, &params).unwrap_err(), reader.apply(id, &params).unwrap_err()] {
                    assert_eq!((error.code(), error.to_string()), (expected.code(), expected.to_string()), "{id}");
                }
                continue;
            }
            board::route_length::MEASURE_SIGNAL_PATH => {
                // A read: both hosts give the same lookup refusal, never a scope refusal;
                // the measured runs are in board::route_length::signal_path::tests.
                let params = json!({"from":{"footprint":"footprint-2","pad":"1"},"to":{"footprint":"footprint-3","pad":"2"}});
                let expected = control.execute(id, &params).unwrap_err();
                assert_ne!(expected.code(), ErrorCode::OutOfScope, "{id}: {expected}");
                for error in [reader.execute(id, &params).unwrap_err(), reader.apply(id, &params).unwrap_err()] {
                    assert_eq!((error.code(), error.to_string()), (expected.code(), expected.to_string()), "{id}");
                }
                continue;
            }
            board::power::VOLTAGE_DROP_CONTEXT => {
                let params = json!({"board":board,"track":uuid::Uuid::from_u128(42)});
                let expected = control.execute(id, &params).unwrap_err();
                assert_eq!(expected.code(), ErrorCode::NotFound, "{id}: {expected}");
                for error in [reader.execute(id, &params).unwrap_err(), reader.apply(id, &params).unwrap_err()] {
                    assert_eq!((error.code(), error.to_string()), (expected.code(), expected.to_string()), "{id}");
                }
                continue;
            }
            // A read: without stackup thicknesses both hosts report the same missing inputs;
            // the estimates are in board::impedance::command::tests.
            board::impedance::ESTIMATE_IMPEDANCE => json!({"board":board,"side":"front","width_nm":300_000,"cover":"none"}),
            board::impedance::SOLVE_ROUTED_NET => {
                let params = json!({"board":board,"target":net});
                let expected = control.execute(id, &params).unwrap_err();
                assert_ne!(expected.code(), ErrorCode::OutOfScope, "{id}: {expected}");
                for error in [reader.execute(id, &params).unwrap_err(), reader.apply(id, &params).unwrap_err()] {
                    assert_eq!((error.code(), error.to_string()), (expected.code(), expected.to_string()), "{id}");
                }
                continue;
            }
            board::route::PLAN_ROUTE => json!({"from":{"x_nm":0,"y_nm":0},"to":{"x_nm":1_000_000,"y_nm":0},"layer":layer}),
            board::route_quality::ROUTE_QUALITY => json!({"limit":10}),
            // A read with a figure or a reason in every field, checked in board::statistics::tests.
            board::statistics::STATISTICS => json!({"board":board}),
            // The same, checked in board::mass::tests.
            board::mass::BOARD_MASS => json!({"board":board}),
            board::placement_report::PLACEMENT_REPORT | board::placement_forces::PLACEMENT_FORCES | board::swap_proposal::PROPOSE_SWAPS => {
                // A read: both hosts give the same report or the same refusal, never a scope
                // refusal. The reported figures are checked in board::placement_report::tests
                // and board::swap_proposal::tests.
                let params = json!({"board":board,"limit":5});
                let outcome = |result: Result<Value, CommandError>| result.map_err(|error| (error.code(), error.to_string()));
                let expected = outcome(control.execute(id, &params));
                assert!(expected.as_ref().err().is_none_or(|(code, _)| *code != ErrorCode::OutOfScope), "{id}: {expected:?}");
                assert_eq!(outcome(reader.execute(id, &params)), expected, "{id}");
                assert_eq!(outcome(reader.apply(id, &params).map(|revision| json!(revision))).err(), expected.err(), "{id}");
                continue;
            }
            net_classes::RESOLVE => json!({"classes":[]}),
            board::matching_groups::INSPECT => json!({"board":board}),
            board::model_states::INSPECT_MODEL_STATES => json!({"board":board}),
            board::matching_groups::report::REPORT => json!({"board":board}),
            nets::INSPECT_APPEARANCE => json!({"target":net}),
            nets::FIND_CLASS_CANDIDATES => json!({"pattern":"REV*"}),
            part_groups::FIND_GROUP_CANDIDATES => json!({"field":"Rating","pattern":"*"}),
            nets::intent::INSPECT => json!({"version":1,"target":{"kind":"net_class","project":project.id(),"class":class}}),
            sources::SEARCH => json!({"query":"resistor"}),
            sources::RESOLVE_PART => json!({"library":"parts-demo","definition":"resistor","definition_revision":1}),
            sources::PART_PIN_MAP => json!({"library":"parts-demo","definition":"resistor","definition_revision":1,"package":"0603"}),
            sources::REVIEW_PACKAGE_MAP => json!({"library":"parts-demo","definition":"resistor","definition_revision":1}),
            sources::READ_SYMBOL => json!({"symbol":symbol.id()}),
            sources::PARSE_QUANTITY => json!({"quantity":"resistance","value":"100 mΩ"}),
            sources::COMPARE_PARTS => {
                let part = json!({"kind":"part","library":"parts-demo","id":"resistor","revision":1});
                json!({"candidates":[part,part]})
            }
            sources::PREVIEW_PIN_REMAP => json!({"item":remap_item,"pins":[{"unit":"main","object":"1","number":"7"}]}),
            sources::PREVIEW_PIN_TABLE => json!({"text":"Number,Name,Type,Unit,Side\n1,VCC,power_in,main,top\n"}),
            sources::GENERATE_SYMBOL_FROM_PIN_TABLE => json!({"text":"Number,Name,Type,Unit,Side\n1,VCC,power_in,main,top\n"}),
            sources::PREVIEW_BSDL => {
                json!({"text":"entity TINY is port (TDI : in bit; TDO : out bit); constant SOT : PIN_MAP_STRING := \"TDI:1, TDO:2\"; end TINY;"})
            }
            sources::GENERATE_LAND_PATTERN_FOOTPRINT => json!({
                "input": {
                    "family": "chip",
                    "density": "b",
                    "nominal_length_nm": 1_600_000,
                    "lead_span": {"min_nm": 1_500_000, "max_nm": 1_700_000},
                    "terminal_length": {"min_nm": 200_000, "max_nm": 500_000},
                    "terminal_width": {"min_nm": 700_000, "max_nm": 900_000},
                    "fabrication_tolerance_nm": 100_000,
                    "placement_tolerance_nm": 50_000
                },
                "footprint": {"id": "r-0603-generated", "name": "R_0603_generated"}
            }),
            sources::LAND_PATTERN_PRESETS => json!({}),
            sources::CHECK_LAND_PATTERN_DEVIATION => json!({
                "library": "basic-components",
                "definition": "resistor-0603",
                "definition_revision": 4,
                "input": {
                    "family": "chip",
                    "density": "b",
                    "nominal_length_nm": 1_600_000,
                    "lead_span": {"min_nm": 1_500_000, "max_nm": 1_700_000},
                    "terminal_length": {"min_nm": 200_000, "max_nm": 500_000},
                    "terminal_width": {"min_nm": 700_000, "max_nm": 900_000},
                    "fabrication_tolerance_nm": 100_000,
                    "placement_tolerance_nm": 50_000
                },
                "tolerance_nm": 200_000
            }),
            sources::WHERE_USED => where_used.clone(),
            INSPECT_PAD_OPENINGS => {
                // A missing footprint is a lookup error in both scopes, never a scope refusal.
                let params = json!({"board":board,"target":{"footprint":"footprint-9999","pad":"1"},"side":"front"});
                let expected = control.execute(id, &params).unwrap_err();
                assert_eq!(expected.code(), ErrorCode::NotFound, "{id}: {expected}");
                for error in [reader.execute(id, &params).unwrap_err(), reader.apply(id, &params).unwrap_err()] {
                    assert_eq!((error.code(), error.to_string()), (expected.code(), expected.to_string()), "{id}");
                }
                continue;
            }
            board::replication::MATCH_BLOCK_TARGETS => {
                // A read: this fixture's board has no placed footprint, so both hosts must give the
                // same lookup failure, never a scope refusal. Successful matching is tested in
                // board::replication::tests.
                let params = json!({"board":board,"footprints":["footprint-1"]});
                let expected = control.execute(id, &params).unwrap_err();
                assert_eq!(expected.code(), ErrorCode::NotFound, "{id}: {expected}");
                for error in [reader.execute(id, &params).unwrap_err(), reader.apply(id, &params).unwrap_err()] {
                    assert_eq!((error.code(), error.to_string()), (expected.code(), expected.to_string()), "{id}");
                }
                continue;
            }
            sources::PREVIEW_FOOTPRINT_REVISION => {
                // A read: this fixture has no library placement, so both hosts must give the same
                // lookup failure, never a scope refusal. The successful read-only preview is in
                // library::sources::updates::preview_tests.
                let params = json!({"board":board,"part_instance":"absent"});
                let expected = control.execute(id, &params).unwrap_err();
                assert_eq!(expected.code(), ErrorCode::NotFound, "{id}: {expected}");
                for error in [reader.execute(id, &params).unwrap_err(), reader.apply(id, &params).unwrap_err()] {
                    assert_eq!((error.code(), error.to_string()), (expected.code(), expected.to_string()), "{id}");
                }
                continue;
            }
            EXPORT_STACKUP_IPC2581 | PREVIEW_STACKUP_IPC2581 => {
                // Reads: this fixture's stack has unspecified thicknesses and the XML is not a
                // stack, so both hosts must give the same refusal, never a scope refusal. The
                // successful read-only paths are in board::stack_exchange::command_tests.
                let params = if id == EXPORT_STACKUP_IPC2581 {
                    json!({"timestamp":"2026-01-01T00:00:00Z"})
                } else {
                    json!({"xml":"<IPC-2581/>","expected_revision":revision})
                };
                let expected = control.execute(id, &params).unwrap_err();
                assert_ne!(expected.code(), ErrorCode::OutOfScope, "{id}: {expected}");
                for error in [reader.execute(id, &params).unwrap_err(), reader.apply(id, &params).unwrap_err()] {
                    assert_eq!((error.code(), error.to_string()), (expected.code(), expected.to_string()), "{id}");
                }
                continue;
            }
            sources::PREVIEW_LOCAL_FOOTPRINT | sources::PREVIEW_LOCAL_SYMBOL => {
                // Read-only preview shares the same lookup/validation errors as edit sessions
                // without ever mutating project state or returning OutOfScope.
                let kind = if id == sources::PREVIEW_LOCAL_SYMBOL { crate::authoring::Kind::Symbol } else { crate::authoring::Kind::Footprint };
                let item = serde_json::to_value(crate::authoring::Item::new(kind).unwrap()).unwrap();
                let params = if id == sources::PREVIEW_LOCAL_SYMBOL {
                    json!({"instances":["component-999"],"item":item})
                } else {
                    json!({"part_instance":"component-999","item":item})
                };
                let expected = control.execute(id, &params).unwrap_err();
                assert_eq!(expected.code(), ErrorCode::NotFound, "{id}: {expected}");
                for error in [reader.execute(id, &params).unwrap_err(), reader.apply(id, &params).unwrap_err()] {
                    assert_eq!((error.code(), error.to_string()), (expected.code(), expected.to_string()), "{id}");
                }
                continue;
            }
            sources::PREVIEW_ADOPTION => {
                // A read: the built-in resistor has no newer loaded revision, so both hosts must give
                // the same refusal, never a scope refusal. The successful read-only preview is in
                // library::sources::updates::tests.
                let params = json!({"instances":[project.components().next().unwrap().id()],"expected_revision":revision});
                let expected = control.execute(id, &params).unwrap_err();
                assert_ne!(expected.code(), ErrorCode::OutOfScope, "{id}: {expected}");
                for error in [reader.execute(id, &params).unwrap_err(), reader.apply(id, &params).unwrap_err()] {
                    assert_eq!((error.code(), error.to_string()), (expected.code(), expected.to_string()), "{id}");
                }
                continue;
            }
            INSPECT_JUNCTION => {
                // A read: this fixture has no wires, so both hosts give the same lookup failure,
                // never a scope refusal. A successful read-only inspection is tested below.
                let params = json!({"junction":"junction-999999"});
                let expected = control.execute(id, &params).unwrap_err();
                assert_eq!(expected.code(), ErrorCode::NotFound, "{id}: {expected}");
                for error in [reader.execute(id, &params).unwrap_err(), reader.apply(id, &params).unwrap_err()] {
                    assert_eq!((error.code(), error.to_string()), (expected.code(), expected.to_string()), "{id}");
                }
                continue;
            }
            sources::PREPARE_PART_PUBLICATION => part_publication.clone(),
            sources::PREPARE_PUBLICATION => item_publication.clone(),
            sources::PREPARE_CATEGORY_PUBLICATION => {
                let mut category: Value = serde_json::from_str(include_str!("../../../../examples/native-parts/categories/resistor.json")).unwrap();
                category["library"] = json!("user");
                json!({"category":category,"documents":{"library.json":item_publication["documents"]["library.json"]}})
            }
            sources::PREPARE_MODEL_IMPORT => {
                use base64::{Engine as _, engine::general_purpose::STANDARD};
                let step = include_bytes!("../../../geometry/tests/fixtures/step/box.step");
                json!({"documents":{"library.json":item_publication["documents"]["library.json"]},"step_base64":STANDARD.encode(step),
                    "metadata":{"name":"Box","license":"CC0-1.0","redistribution":"unknown","source":{"kind":"original","reference":"pcbcraft","locator":"tests"}}})
            }
            check::CHECK => json!({"documents":part_publication["documents"],"record":part_publication["record"]}),
            board::connectivity_selection::RESOLVE => {
                let params = json!({"board":board,"target":{"kind":"copper","id":Uuid::from_u128(0x949)},"expected_revision":revision});
                let expected = control.execute(id, &params).unwrap_err();
                assert_ne!(expected.code(), ErrorCode::OutOfScope);
                for error in [reader.execute(id, &params).unwrap_err(), reader.apply(id, &params).unwrap_err()] {
                    assert_eq!((error.code(), error.to_string()), (expected.code(), expected.to_string()), "{id}");
                }
                continue;
            }
            board::via_nets::INSPECT_VIA_CONTACTS => {
                // A read: this fixture has no vias, so both hosts give the same selection
                // refusal, never a scope refusal. The successful clipped-contact inspection
                // is in via_nets' tests.
                let absent = Uuid::from_u128(0x949);
                let params = json!({"board":board,"vias":[absent],"expected_revision":revision});
                let expected = control.execute(id, &params).unwrap_err();
                for error in [reader.execute(id, &params).unwrap_err(), reader.apply(id, &params).unwrap_err()] {
                    assert_eq!((error.code(), error.to_string()), (expected.code(), expected.to_string()), "{id}");
                }
                continue;
            }
            crate::easyeda_export::EXPORT_SCHEMATIC | board::easyeda_export::EXPORT_EASYEDA_PRO => {
                // A read: whether or not this fixture can be exported, both hosts answer alike.
                // Successful exports are in each exporter's own tests.
                let params = if id == board::easyeda_export::EXPORT_EASYEDA_PRO { json!({"board":board}) } else { json!({}) };
                let answer = |result: Result<Value, CommandError>| result.map_err(|error| (error.code(), error.to_string()));
                let expected = answer(control.execute(id, &params));
                assert!(!matches!(&expected, Err((ErrorCode::OutOfScope, _))), "{id}: {expected:?}");
                assert_eq!(answer(reader.execute(id, &params)), expected, "{id}");
                continue;
            }
            board::reference_check::CHECK => {
                // A read: an absent track gives the same lookup failure on both hosts, never
                // a scope refusal. The successful zone-only check is in reference_check's tests.
                let params = json!({"board":board,"track":Uuid::from_u128(0x263),"expected_revision":revision});
                let expected = control.execute(id, &params).unwrap_err();
                assert_eq!(expected.code(), ErrorCode::NotFound, "{id}: {expected}");
                for error in [reader.execute(id, &params).unwrap_err(), reader.apply(id, &params).unwrap_err()] {
                    assert_eq!((error.code(), error.to_string()), (expected.code(), expected.to_string()), "{id}");
                }
                continue;
            }
            sources::lifecycle::LOOKUP => json!({"library":"parts-demo","assertion":"resistor-assessment","assertion_revision":1}),
            _ => {
                let invalid = json!({"expected_revision":revision + 1,"extra":true});
                let executed = reader.execute(id, &invalid).unwrap_err();
                let applied = reader.apply(id, &invalid).unwrap_err();
                for error in [executed, applied] {
                    assert_eq!(error.code(), ErrorCode::OutOfScope, "{id}: {error}");
                    assert_eq!(error.details(), json!({"command":id,"scope":"read_only"}));
                }
                continue;
            }
        };
        let mut expected = control.execute(id, &params).unwrap_or_else(|error| panic!("control {id}: {error}"));
        let mut actual = reader.execute(id, &params).unwrap_or_else(|error| panic!("reader {id}: {error}"));
        if id == annotation::PREVIEW {
            // Each session issues its own Apply token; the rest of the report must agree.
            for report in [&mut expected, &mut actual] {
                assert!(report.as_object_mut().and_then(|report| report.remove("token")).is_some_and(|token| token.is_string()));
            }
        }
        if id == sources::GENERATE_SYMBOL_FROM_PIN_TABLE {
            // Each session creates a fresh symbol. Only its authoring ID may differ.
            for report in [&mut expected, &mut actual] {
                assert!(report["item"]["id"].as_str().is_some_and(|id| id.starts_with("item-")));
                report["item"]["id"] = json!("<new-symbol>");
            }
        }
        if matches!(id, clipboard_text::LABELS | clipboard_text::OUTLINE) {
            // These readers create a disposable project to build a fragment with its own IDs.
            assert!(actual["clipboard"].as_str().is_some_and(|text| !text.is_empty()), "{id}");
            assert_eq!(actual["revision"], expected["revision"], "{id}");
        } else if id == clipboard::blocks::CAPTURE {
            // Capture allocates a fresh block UUID on each call.
            assert!(actual["block"].as_str().is_some_and(|text| !text.is_empty()), "{id}");
            assert_eq!(actual["revision"], expected["revision"], "{id}");
        } else {
            assert_eq!(actual, expected, "{id}");
        }
        if id == nets::FIND_CLASS_CANDIDATES {
            assert_eq!(actual["candidates"][0]["names"], json!(["REVIEW"]));
        }
        if id == part_groups::FIND_GROUP_CANDIDATES {
            assert!(actual["candidates"].is_array(), "{id}");
        }
        if id == annotation::PREVIEW {
            assert_eq!(actual["annotation_preview"]["rows"].as_array().map(Vec::len), Some(1));
            assert_eq!(actual["annotation_preview"]["errors"], json!([]));
        }
        if id == sheet_split::PREVIEW {
            assert_eq!(actual["split_preview"]["symbols"][0]["symbol"], json!(symbol.id()));
            assert_eq!(actual["split_preview"]["ports"], json!([]));
        }
        if id == crate::wire::cleanup::PREVIEW {
            assert_eq!(actual["wire_cleanup"]["after"]["bends"], 0);
            assert_eq!(actual["wire_cleanup"]["wires"].as_array().map(Vec::len), Some(1));
        }
        if id == sources::PART_PIN_MAP {
            assert_eq!(actual["rows"].as_array().map(Vec::len), Some(2));
            assert_eq!(actual["rows"][0]["pads"], json!(["1"]));
            assert_eq!(actual["unconnected_pads"], json!([]));
        }
        if id == sources::PREVIEW_PIN_REMAP {
            assert_eq!(actual["changes"][0]["after"], "7");
            assert_eq!(actual["saved"], false);
            assert_eq!(actual["placed_instances_changed"], false);
        }
        if id == sources::PREVIEW_PIN_TABLE {
            assert_eq!(actual["rows"].as_array().map(Vec::len), Some(1));
            assert_eq!(actual["findings"], json!([]));
            assert_eq!(actual["can_accept"], true);
            assert_eq!(actual["created"], false);
            assert_eq!(actual["saved"], false);
        }
        if id == sources::PREVIEW_BSDL {
            assert_eq!(actual["pin_count"], 2);
            assert_eq!(actual["preview"]["can_accept"], true);
            assert_eq!(actual["not_mapped"], json!(["SOT"]));
            assert_eq!(actual["created"], false);
            assert_eq!(actual["saved"], false);
        }
        if id == sources::GENERATE_SYMBOL_FROM_PIN_TABLE {
            assert_eq!(actual["findings"], json!([]));
            assert_eq!(actual["draft"]["unit_order"], json!(["main"]));
            assert_eq!(actual["draft"]["units"][0]["pins"].as_array().map(Vec::len), Some(1));
            assert_eq!(actual["created"], false);
            assert_eq!(actual["saved"], false);
        }
        if id == sources::GENERATE_LAND_PATTERN_FOOTPRINT {
            assert_eq!(actual["item"]["id"], "r-0603-generated");
            assert_eq!(actual["pattern"]["lands"].as_array().map(Vec::len), Some(2));
            assert_eq!(actual["saved"], false);
        }
        if id == sources::CHECK_LAND_PATTERN_DEVIATION {
            assert_eq!(actual["report"]["lands"].as_array().map(Vec::len), Some(2));
            assert_eq!(actual["within_tolerance"], true);
            assert_eq!(actual["saved"], false);
        }
        if id == sources::WHERE_USED {
            assert_eq!(actual["instances"].as_array().map(Vec::len), Some(1));
        }
        if id == board::relations::commands::LIST {
            assert_eq!(actual["relations"], json!([]));
        }
        if id == board::relations::commands::FEATURES {
            // The closed outline drawing supplies the native board datum.
            assert_eq!(actual["features"].as_array().map(Vec::len), Some(1), "{actual}");
        }
        // Assembly profile preview and pair suggestions return data only via execute, including in MCP.
        if id == nets::PROPOSE_PAIRS {
            let result = reader.apply(id, &params).err().map(|error| error.code());
            assert_eq!(result, Some(ErrorCode::Unavailable), "{id}");
        } else if id != PREVIEW_ASSEMBLY_PROFILE {
            assert_eq!(reader.apply(id, &params).unwrap_or_else(|error| panic!("apply {id}: {error}")), revision, "{id}");
        }
    }

    assert_eq!(reader.inspect(), before);
    assert!(Arc::ptr_eq(&project, &reader.snapshot().unwrap()));
    assert_eq!(encode_documents(reader.snapshot().unwrap()).unwrap(), documents);
    assert_eq!(reader.execute("not.a.command", &Value::Null).unwrap_err().code(), ErrorCode::UnknownCommand);
}

/// The layer-group query is a reviewed read: it matches an unrestricted session and leaves the
/// project, revision and Undo history unchanged.
#[test]
fn read_only_layer_group_query_matches_edit_session() {
    let project = fixture().snapshot().unwrap();
    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(project.clone());
    let mut control = Session::default();
    control.open_snapshot(project.clone());
    let before = reader.inspect();
    let revision = reader.revision();
    let expected = control.execute(INSPECT_LAYER_GROUPS, &json!({})).unwrap();
    assert_eq!(expected["layer_groups"]["outer"].as_array().unwrap().len(), 2);
    assert_eq!(reader.execute(INSPECT_LAYER_GROUPS, &json!({})).unwrap(), expected);
    assert_eq!(reader.apply(INSPECT_LAYER_GROUPS, &json!({})).unwrap(), revision);
    assert_eq!(reader.inspect(), before);
    assert!(Arc::ptr_eq(&project, &reader.snapshot().unwrap()));
}

/// Address the placed resistor's exact symbol revision.
fn symbol_where_used(project: &Project) -> Value {
    let symbol = &project.components().next().unwrap().definition;
    json!({"library":symbol.library,"kind":"symbol","definition":symbol.id,"definition_revision":symbol.revision()})
}

/// Where-used is a reviewed read. A read-only session reports the placed instance through
/// both dispatch paths without changing the shared snapshot, revision, history or documents.
#[test]
fn read_only_where_used_reports_uses_without_changing_project_or_history() {
    let project = fixture().snapshot().unwrap();
    let component = project.components().next().unwrap();
    let params = symbol_where_used(&project);
    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(project.clone());
    let before = reader.inspect();
    let documents = encode_documents(project.clone()).unwrap();
    let (revision, root) = (reader.revision(), reader.history_root_revision());

    let report = reader.execute(sources::WHERE_USED, &params).unwrap();
    assert_eq!(report["instances"].as_array().map(Vec::len), Some(1));
    assert_eq!(report["instances"][0]["part_instance"], component.id());
    assert_eq!(report["instances"][0]["reference"], component.reference());
    assert_eq!(report["revision"], revision);
    assert_eq!(reader.apply(sources::WHERE_USED, &params).unwrap(), revision);

    assert_eq!(reader.inspect(), before);
    assert_eq!((reader.revision(), reader.history_root_revision()), (revision, root));
    assert!(Arc::ptr_eq(&project, &reader.snapshot().unwrap()));
    assert_eq!(encode_documents(reader.snapshot().unwrap()).unwrap(), documents);
}

/// A read-only reviewer can compare an exported netlist with the open design. The comparison
/// reports a match through both dispatch paths and leaves the revision, the snapshot and the
/// encoded project documents unchanged; its reply carries no output files to write.
#[test]
fn read_only_sessions_compare_a_netlist_without_changing_the_project() {
    let project = fixture().snapshot().unwrap();
    let documents = encode_documents(project.clone()).unwrap();
    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(project.clone());
    let before = reader.inspect();
    let revision = reader.revision();
    let exported = reader.execute(netlist::EXPORT_NETLIST, &json!({})).unwrap();
    let params = json!({"netlist":exported["netlist"]["files"][0]["contents"]});

    let result = reader.execute(netlist::COMPARE_NETLIST, &params).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(result["revision"], json!(revision));
    assert_eq!(result["comparison"]["matches"], true);
    assert_eq!(result["comparison"]["identical"], true);
    let mut keys = result.as_object().unwrap().keys().map(String::as_str).collect::<Vec<_>>();
    keys.sort_unstable();
    assert_eq!(keys, ["comparison", "revision"]);
    assert!(result["comparison"].get("files").is_none());
    assert_eq!(reader.apply(netlist::COMPARE_NETLIST, &params).unwrap(), revision);

    assert_eq!(reader.revision(), revision);
    assert_eq!(reader.inspect(), before);
    assert!(Arc::ptr_eq(&project, &reader.snapshot().unwrap()));
    assert_eq!(encode_documents(reader.snapshot().unwrap()).unwrap(), documents);
}

/// Read-only sessions also support multi-input and full-tree comparisons without altering the
/// revision, snapshot or encoded project documents, and refuse invalid input combinations.
#[test]
fn read_only_sessions_compare_inputs_and_full_without_changing_the_project() {
    let project = fixture().snapshot().unwrap();
    let documents = encode_documents(project.clone()).unwrap();
    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(project.clone());
    let before = reader.inspect();
    let revision = reader.revision();
    let exported = reader.execute(netlist::EXPORT_NETLIST, &json!({})).unwrap();
    let text = exported["netlist"]["files"][0]["contents"].clone();
    let params = json!({"inputs":["open",{"netlist":text}],"report":"full"});

    let result = reader.execute(netlist::COMPARE_NETLIST, &params).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(result["revision"], json!(revision));
    assert_eq!(result["comparison"]["matches"], true);
    assert_eq!(result["comparison"]["identical"], true);
    assert_eq!(result["comparison"]["comparisons"].as_array().unwrap().len(), 1);
    assert!(result["comparison"]["nets"].is_array());
    assert_eq!(reader.apply(netlist::COMPARE_NETLIST, &params).unwrap(), revision);

    let doc: Value = serde_json::from_str(text.as_str().unwrap()).unwrap();
    let part = doc["components"][0]["id"].as_str().unwrap();
    let term = doc["components"][0]["terminals"][0]["terminal"].as_str().unwrap();
    let twin_params =
        json!({"inputs":["open",{"netlist":text}],"pin_map":[{"reference":{"part":part,"terminal":term},"twin":{"part":part,"terminal":term}}]});
    let twin = reader.execute(netlist::COMPARE_NETLIST, &twin_params).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(twin["comparison"]["matches"], true);
    assert_eq!(reader.apply(netlist::COMPARE_NETLIST, &twin_params).unwrap(), revision);

    let both = json!({"netlist":text,"inputs":["open","open"]});
    assert!(reader.execute(netlist::COMPARE_NETLIST, &both).is_err());
    assert!(reader.execute(netlist::COMPARE_NETLIST, &json!({})).is_err());
    assert_eq!(reader.revision(), revision);
    assert_eq!(reader.inspect(), before);
    assert!(Arc::ptr_eq(&project, &reader.snapshot().unwrap()));
    assert_eq!(encode_documents(reader.snapshot().unwrap()).unwrap(), documents);
}

/// Library checks only report findings, so a read-only session runs them like an unrestricted
/// one: the report agrees, carries no documents to write and leaves the project untouched.
#[test]
fn library_check_runs_read_only_without_changing_the_session() {
    let project = fixture().snapshot().unwrap();
    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(project.clone());
    let mut control = Session::default();
    control.open_snapshot(project.clone());
    let (_, mut publication) = publication_requests();
    let mapping = publication["record"]["packages"]["header"]["mapping"].as_object_mut().unwrap();
    assert!(mapping.remove("2").is_some());
    let params = json!({"documents":publication["documents"],"record":publication["record"]});
    let before = reader.inspect();
    let documents = encode_documents(project.clone()).unwrap();
    let revision = reader.revision();

    let report = reader.execute(check::CHECK, &params).unwrap();
    assert_eq!(report, control.execute(check::CHECK, &params).unwrap());
    let rules: Vec<_> = report["findings"].as_array().unwrap().iter().map(|finding| finding["rule"].as_str().unwrap()).collect();
    assert_eq!(rules, ["package.terminal.unmapped", "package.pad.unaccounted"]);
    assert!(report.get("documents").is_none(), "a check never returns documents to write");
    assert_eq!(reader.apply(check::CHECK, &params).unwrap(), revision);
    assert_eq!(reader.revision(), revision);
    assert_eq!(reader.inspect(), before);
    assert!(Arc::ptr_eq(&project, &reader.snapshot().unwrap()));
    assert_eq!(encode_documents(reader.snapshot().unwrap()).unwrap(), documents);
}

/// A read-only reviewer can inspect a junction and preview detaching a branch, matching an
/// editing session exactly, but the detach itself is refused before it changes anything.
#[test]
fn read_only_sessions_inspect_junctions_but_cannot_detach_branches() {
    let mut editor = Session::default();
    editor.apply("project.new", &json!({"name":"Junction scope"})).unwrap();
    let point = |x: i64, y: i64| json!({"x_nm":x * 1_270_000,"y_nm":y * 1_270_000});
    editor.apply(DRAW_WIRE, &json!({"from":point(0,0),"to":point(10,0),"bends":[],"expected_revision":editor.revision()})).unwrap();
    let wire = editor.project().unwrap().wires()[0].id();
    let branch = json!({"from":{"wire":wire,"at":point(5,0)},"to":point(5,6),"bends":[],"expected_revision":editor.revision()});
    editor.apply(DRAW_WIRE, &branch).unwrap();
    let project = editor.snapshot().unwrap();
    let (junction, _) = project.junctions().find(|(id, _)| project.junction_degree(*id) == 3).unwrap();
    let detached = project.wires().iter().find(|w| w.endpoints().contains(&WireEndpoint::Junction(junction))).unwrap().id();
    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(project.clone());
    let mut control = Session::default();
    control.open_snapshot(project.clone());
    let revision = reader.revision();
    let params = json!({"junction":format!("junction-{junction}"),"wire":detached,"expected_revision":revision});
    let inspected = reader.execute(INSPECT_JUNCTION, &params).unwrap();
    assert_eq!(inspected, control.execute(INSPECT_JUNCTION, &params).unwrap());
    assert_eq!(inspected["branches"].as_array().map(Vec::len), Some(3));
    assert!(inspected["detach_preview"].is_object());
    assert_eq!(reader.apply(INSPECT_JUNCTION, &params).unwrap(), revision);
    let error = reader.apply(DETACH_JUNCTION_BRANCH, &params).unwrap_err();
    assert_eq!(error.code(), ErrorCode::OutOfScope);
    assert_eq!(reader.revision(), revision);
    assert!(Arc::ptr_eq(&project, &reader.snapshot().unwrap()));
}

/// A read-only reviewer can preview a board reference rename without mutating the project.
#[test]
fn read_only_sessions_preview_a_board_reference_rename_without_changing_the_project() {
    let mut editor = fixture();
    let board = editor.project().unwrap().board_target().unwrap().board;
    let symbol = editor.project().unwrap().symbols()[0].id();
    editor
        .apply(
            PLACE_FOOTPRINT,
            &json!({"board":board,"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":0,"y_nm":0,"expected_revision":editor.revision()}),
        )
        .unwrap();
    let project = editor.snapshot().unwrap();
    let target = project.board_target().unwrap();
    let footprint = project.board_view(target).unwrap().footprint_ids().next().unwrap();
    let part = project.symbols()[0].component_id();
    let current = project.reference(&project.symbols()[0]);
    let documents = encode_documents(project.clone()).unwrap();

    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(project.clone());
    let mut control = Session::default();
    control.open_snapshot(project.clone());
    let before = reader.inspect();
    let revision = reader.revision();
    let params = json!({"board":board,"footprint":footprint,"reference":"R50","expected_revision":revision});

    let expected = control.execute(board::back_annotation::PREVIEW_REFERENCE_RENAME, &params).unwrap();
    let actual = reader.execute(board::back_annotation::PREVIEW_REFERENCE_RENAME, &params).unwrap();
    assert_eq!(actual, expected);
    assert_eq!(
        actual,
        json!({"revision":revision,"back_annotation_preview":{"board":board,"changes":[{
            "kind":"reference","part_instance":part,"footprint":footprint,"before":current,"after":"R50"
        }]}})
    );
    assert_eq!(reader.apply(board::back_annotation::PREVIEW_REFERENCE_RENAME, &params).unwrap(), revision);

    assert_eq!(reader.revision(), revision);
    assert_eq!(reader.inspect(), before);
    assert!(Arc::ptr_eq(&project, &reader.snapshot().unwrap()));
    assert_eq!(encode_documents(reader.snapshot().unwrap()).unwrap(), documents);
}

/// A valid move and its undo still work in the default scope. Reopening a snapshot does not
/// widen the restricted scope or make an otherwise valid move run there.
#[test]
fn reopening_never_widens_scope_but_default_sessions_can_edit() {
    let mut editor = fixture();
    let original = editor.snapshot().unwrap();
    let symbol = original.symbols()[0].id();
    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    for _ in 0..2 {
        reader.open_snapshot(original.clone());
        let params = json!({"symbol":symbol,"x_nm":1_000_000,"y_nm":0,"expected_revision":reader.revision()});
        assert_eq!(reader.apply(MOVE_SYMBOL, &params).unwrap_err().code(), ErrorCode::OutOfScope);
        assert_eq!(reader.scope(), SessionScope::ReadOnly);
        assert!(Arc::ptr_eq(&original, &reader.snapshot().unwrap()));
    }
    let params = json!({"symbol":symbol,"x_nm":1_000_000,"y_nm":0,"expected_revision":editor.revision()});
    let revision = editor.revision();
    assert!(editor.apply(MOVE_SYMBOL, &params).unwrap() > revision);
    assert_ne!(encode_documents(editor.snapshot().unwrap()).unwrap(), encode_documents(original.clone()).unwrap());
    editor.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(editor.snapshot().unwrap()).unwrap(), encode_documents(original).unwrap());
}

/// Prepared copper cannot get around the command dispatcher, either by preparing in the
/// reader through direct or reusable interactive contexts, or by offering it a candidate
/// that a writable session prepared.
#[test]
fn prepared_copper_uses_the_same_scope() {
    let editor = fixture();
    let project = editor.snapshot().unwrap();
    let setup = project.board_setup().unwrap();
    let layer = setup.layers().iter().find(|layer| layer.purpose == board::setup::LayerPurpose::Copper).unwrap().id;
    let params =
        |revision| json!({"layer":layer,"width_nm":250_000,"points":[{"x_nm":0,"y_nm":0},{"x_nm":1_000_000,"y_nm":0}],"expected_revision":revision});
    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(project.clone());
    let refused = reader.prepare_copper_edit(ADD_TRACKS, &params(reader.revision())).err().unwrap();
    assert_eq!(refused.code(), ErrorCode::OutOfScope);
    let context = reader.copper_preparation(project.board_target().unwrap()).unwrap();
    let refused = reader.prepare_copper_edit_with(&context, ADD_TRACKS, &params(reader.revision())).err().unwrap();
    assert_eq!(refused.code(), ErrorCode::OutOfScope);
    let refused = reader.prepare_interactive_route_with(&context, &params(reader.revision())).err().unwrap();
    assert_eq!(refused.code(), ErrorCode::OutOfScope);
    let mut job = editor.prepare_copper_edit(ADD_TRACKS, &params(editor.revision())).unwrap();
    assert!((0..100).any(|_| job.step(128)), "small fixture must finish");
    assert_eq!(reader.commit_copper_edit(job.take_result().unwrap().unwrap()).unwrap_err().code(), ErrorCode::OutOfScope);
    assert!(Arc::ptr_eq(&project, &reader.snapshot().unwrap()));
}

/// Prepared differential pair edits enforce the same read-only session scope as `Session::apply`,
/// leaving read-only state, revision, encoded documents and history completely intact.
#[test]
fn prepared_pair_edits_use_the_same_scope() {
    let mut editor = fixture();
    for (index, name) in ["DP_P", "DP_N"].iter().enumerate() {
        editor
            .apply(
                crate::net_labels::ADD,
                &json!({"name":name,"style":"local","x_nm":index as i64 * 25_400_000,"y_nm":25_400_000,"expected_revision":editor.revision()}),
            )
            .unwrap();
    }
    let project = editor.snapshot().unwrap();
    let positive = project.net_registry.records[0].id;
    let negative = project.net_registry.records[1].id;
    let pair = nets::new_pair_id().unwrap();
    let params =
        |revision, dry_run| json!({"pair":pair,"name":"DP","positive":positive,"negative":negative,"expected_revision":revision,"dry_run":dry_run});

    let mut reader = Session::with_scope(SessionScope::ReadOnly);
    reader.open_snapshot(project.clone());
    let before_revision = reader.revision();
    let before_inspect = reader.inspect();
    let before_docs = encode_documents(project.clone()).unwrap();
    let before_undo = reader.undo.len();
    let before_redo = reader.redo.len();

    for dry_run in [false, true] {
        let refused = reader.prepare_pair_edit(nets::CREATE_PAIR, &params(reader.revision(), dry_run)).err().unwrap();
        assert_eq!(refused.code(), ErrorCode::OutOfScope);
        let refused = reader.prepare_pair_edit(nets::UPDATE_PAIR, &params(reader.revision(), dry_run)).err().unwrap();
        assert_eq!(refused.code(), ErrorCode::OutOfScope);
        let refused =
            reader.prepare_pair_edit(nets::REMOVE_PAIR, &json!({"pair":pair,"expected_revision":reader.revision(),"dry_run":dry_run})).err().unwrap();
        assert_eq!(refused.code(), ErrorCode::OutOfScope);
    }

    for (dry_run, inspect) in [(false, false), (false, true), (true, false)] {
        let mut job = editor.prepare_pair_edit(nets::CREATE_PAIR, &params(editor.revision(), dry_run)).unwrap();
        assert!((0..256).any(|_| job.step(128)), "small pair fixture must finish");
        let prepared = job.take_result().unwrap().unwrap();
        assert_eq!(reader.complete_pair_edit(prepared, inspect).unwrap_err().code(), ErrorCode::OutOfScope);
    }

    editor.apply(nets::CREATE_PAIR, &params(editor.revision(), false)).unwrap();
    for (dry_run, inspect) in [(false, false), (false, true), (true, false)] {
        let update =
            json!({"pair":pair,"name":"DP_RENAMED","positive":positive,"negative":negative,"expected_revision":editor.revision(),"dry_run":dry_run});
        let remove = json!({"pair":pair,"expected_revision":editor.revision(),"dry_run":dry_run});
        for (command, edit) in [(nets::UPDATE_PAIR, update), (nets::REMOVE_PAIR, remove)] {
            let mut job = editor.prepare_pair_edit(command, &edit).unwrap();
            assert!((0..256).any(|_| job.step(128)), "small pair fixture must finish");
            let prepared = job.take_result().unwrap().unwrap();
            assert_eq!(reader.complete_pair_edit(prepared, inspect).unwrap_err().code(), ErrorCode::OutOfScope);
            assert_eq!(reader.revision(), before_revision);
            assert_eq!(reader.inspect(), before_inspect);
            assert_eq!((reader.undo.len(), reader.redo.len()), (before_undo, before_redo));
            assert!(Arc::ptr_eq(&project, &reader.snapshot().unwrap()));
        }
    }

    assert_eq!(reader.revision(), before_revision);
    assert_eq!(reader.inspect(), before_inspect);
    assert_eq!((reader.undo.len(), reader.redo.len()), (before_undo, before_redo));
    assert!(Arc::ptr_eq(&project, &reader.snapshot().unwrap()));
    assert_eq!(encode_documents(reader.snapshot().unwrap()).unwrap(), before_docs);
}
