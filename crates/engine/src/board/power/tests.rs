use super::*;

/// Relative tolerance for the hand-derived expected values. It covers the
/// rounding of a manual derivation while still catching a wrong constant
/// or exponent, which shifts results far more than half a percent.
const TOLERANCE: f64 = 0.005;

/// Compare a calculated capacity with a value derived by hand from the
/// published relationship, using nanometre-to-mil conversion of
/// 1 mil = 25 400 nm.
fn close(actual: f64, expected: f64) -> bool {
    (actual - expected).abs() <= expected.abs() * TOLERANCE
}

/// A 0.5 mm wide, 35 µm thick outer trace at a 10 K rise carries about
/// 1.447 A: area ≈ 27.125 mil², 10^0.44 ≈ 2.7542, 27.125^0.725 ≈ 10.945.
#[test]
fn outer_half_millimetre_one_ounce_at_ten_kelvin() {
    let capacity = ipc2221_capacity_a(500_000, 35_000, 10., CopperClass::Outer);
    assert!(close(capacity, 1.4470), "capacity was {capacity}");
}

/// Inner copper uses the halved constant, so the same cross-section
/// carries half the current.
#[test]
fn inner_layer_halves_capacity() {
    let capacity = ipc2221_capacity_a(500_000, 35_000, 10., CopperClass::Inner);
    assert!(close(capacity, 0.7235), "capacity was {capacity}");
}

/// The same 27.125 mil² area from a 0.25 mm wide, 70 µm thick trace at a
/// 20 K rise carries about 1.963 A: 20^0.44 ≈ 3.7364.
#[test]
fn doubled_rise_raises_capacity() {
    let capacity = ipc2221_capacity_a(250_000, 70_000, 20., CopperClass::Outer);
    assert!(close(capacity, 1.9628), "capacity was {capacity}");
}

/// A 1 mm wide, 35 µm thick outer trace at a 10 K rise carries about
/// 2.392 A: doubling the width doubles the area but scales capacity by
/// 2^0.725 ≈ 1.653, not by two.
#[test]
fn doubled_width_scales_sublinearly() {
    let capacity = ipc2221_capacity_a(1_000_000, 35_000, 10., CopperClass::Outer);
    assert!(close(capacity, 2.3915), "capacity was {capacity}");
}

/// A request exactly equal to the calculated capacity stays within it.
#[test]
fn request_at_capacity_is_within() {
    let capacity = ipc2221_capacity_a(500_000, 35_000, 10., CopperClass::Outer);
    let evaluation = evaluate(500_000, Some(35_000), 10., CopperClass::Outer, capacity);
    assert_eq!(evaluation.status, SegmentStatus::Within);
    assert_eq!(evaluation.thickness_nm, Some(35_000));
    let reported = evaluation.capacity_a.unwrap();
    assert!(close(reported, capacity));
}

/// A request above the calculated capacity is exceeded, and the reported
/// capacity names the value it was exceeded by.
#[test]
fn request_above_capacity_is_exceeded() {
    let evaluation = evaluate(500_000, Some(35_000), 10., CopperClass::Outer, 2.0);
    assert_eq!(evaluation.status, SegmentStatus::Exceeded);
    assert!(close(evaluation.capacity_a.unwrap(), 1.4470));
}

/// An unspecified or non-positive thickness reports unknown with no
/// capacity value, never a pass.
#[test]
fn unknown_or_implausible_thickness_is_unknown() {
    for thickness in [None, Some(0), Some(-35_000)] {
        let evaluation = evaluate(500_000, thickness, 10., CopperClass::Outer, 0.001);
        assert_eq!(evaluation.status, SegmentStatus::UnknownThickness, "thickness {thickness:?}");
        assert_eq!(evaluation.capacity_a, None);
        assert_eq!(evaluation.thickness_nm, None);
    }
}

/// Command-level fixture: one track routed between two same-net pads, so the
/// addressed net's island carries exactly that track.
mod command {
    use super::super::*;
    use super::close;
    use crate::{
        ADD_TRACKS,
        board::track::tests::{copper_layers, routed_fixture, view},
        nets::State,
    };
    use serde_json::json;

    /// Route one 0.2 mm track from a placed pad into free space, and return
    /// the session with the routed board in place. The track attaches to its
    /// pad's net, which is then the one net whose report covers it.
    fn routed_net() -> crate::Session {
        let mut session = routed_fixture();
        let board = view(&session).target.board;
        let layer = copper_layers(&session)[0];
        {
            // Give both copper strata a finished 35 µm nominal thickness through the
            // shared setup command, mirroring how the editor's preset chooser does it.
            let project = session.project().unwrap();
            let mut setup = serde_json::to_value(project.board.setup.as_ref().unwrap()).unwrap();
            for stratum in setup["stackup"]["strata"].as_array_mut().unwrap() {
                if stratum["kind"] == "copper" {
                    stratum["thickness_nm"] = json!(35_000);
                    stratum["thickness_basis"] = json!("nominal");
                }
            }
            if setup["stackup"].get("layer_groups").is_none() {
                setup["stackup"]["layer_groups"] = json!([]);
            }
            session.apply(crate::SET_BOARD_SETUP, &json!({"board":board,"setup":setup,"expected_revision":session.revision()})).unwrap();
        }
        let board_view = view(&session);
        let start = board_view
            .footprints()
            .flat_map(|footprint| footprint.pads.into_iter())
            .find(|pad| pad.net_membership.is_some())
            .expect("the fixture places pads on connected nets")
            .center;
        let end = crate::schematic::Point { x_nm: start.x_nm, y_nm: start.y_nm - 3_000_000 };
        session
            .apply(ADD_TRACKS, &json!({"board":board,"layer":layer,"points":[start,end],"width_nm":200_000,"expected_revision":session.revision()}))
            .unwrap();
        session
    }

    /// Find the one active net whose capacity report covers routed tracks.
    fn query(session: &mut crate::Session, current: &str) -> serde_json::Value {
        let targets: Vec<_> = {
            let project = session.project().unwrap();
            let scope = project.net_scope();
            project
                .net_registry
                .records
                .iter()
                .filter(|record| matches!(record.state, State::Active {}))
                .map(|record| json!({"kind":"persistent","project":project.id,"scope":scope,"net":record.id}))
                .collect()
        };
        let mut found = None;
        for target in targets {
            let params = json!({
                "target":target,
                "current":{"value":current,"unit":"A"},
                "temperature_rise":{"value":"10","unit":"K"}
            });
            let Ok(reply) = session.execute(TRACK_CAPACITY, &params) else { continue };
            if !reply["track_capacity"]["segments"].as_array().is_some_and(Vec::is_empty) {
                found = Some(reply);
                break;
            }
        }
        found.expect("one net carries the routed track")
    }

    /// The command reports the routed track's width, the stackup's finished
    /// thickness, the outer class and a capacity matching the formula.
    #[test]
    fn reports_capacity_for_a_routed_net() {
        let mut session = routed_net();
        let before = crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
        let reply = query(&mut session, "0.5");
        let after = crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
        assert_eq!(before, after);
        let report = &reply["track_capacity"];
        let segments = report["segments"].as_array().unwrap();
        assert_eq!(segments.len(), 1);
        let segment = &segments[0];
        assert_eq!(segment["width_nm"], json!(200_000));
        assert_eq!(segment["thickness_nm"], json!(35_000));
        assert_eq!(segment["thickness_basis"], json!("nominal"));
        assert_eq!(segment["layer_class"], json!("outer"));
        assert_eq!(segment["status"], json!("within"));
        // 0.2 mm × 35 µm outer copper at a 10 K rise carries about 0.7446 A.
        let capacity: f64 = segment["capacity"]["value"].as_str().unwrap().parse().unwrap();
        assert!(close(capacity, 0.7446), "capacity was {capacity}");
        assert_eq!(segment["capacity"]["unit"], "A");
        assert!(report["findings"].as_array().unwrap().is_empty());
        assert_eq!(reply["revision"], json!(session.revision()));
        assert_eq!(report["version"], 1);
        assert_eq!(report["requested_current"]["provenance"], "request");
        assert_eq!(report["temperature_rise"]["provenance"], "request");
        assert!(!report["method"]["sources"].as_array().unwrap().is_empty());
        assert_eq!(report["segment_total"], 1);
        assert_eq!(report["segments_omitted"], 0);
        assert_eq!(report["finding_total"], 0);
        assert_eq!(report["findings_omitted"], 0);
    }

    /// A current above the capacity produces an exceeded status and one
    /// finding that names the segment.
    #[test]
    fn current_above_capacity_is_exceeded_with_a_finding() {
        let mut session = routed_net();
        let reply = query(&mut session, "1");
        let report = &reply["track_capacity"];
        let segment = &report["segments"].as_array().unwrap()[0];
        assert_eq!(segment["status"], json!("exceeded"));
        let findings = report["findings"].as_array().unwrap();
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0]["kind"], json!("track_capacity"));
        assert_eq!(findings[0]["items"][0], segment["id"]);
        let detail = &findings[0]["detail"];
        assert_eq!(detail["capacity"]["unit"], json!("A"));
        assert_eq!(detail["layer_class"], json!("outer"));
        assert_eq!(report["finding_total"], 1);
        assert_eq!(report["findings_omitted"], 0);
    }

    /// The query refuses a foreign unit spelling and leaves nothing changed.
    #[test]
    fn refuses_non_base_units() {
        let mut session = routed_net();
        let params = {
            let project = session.project().unwrap();
            let record = project.net_registry.records.iter().find(|record| matches!(record.state, State::Active {})).unwrap();
            json!({
                "target":{"kind":"persistent","project":project.id,"scope":project.net_scope(),"net":record.id},
                "current":{"value":"500","unit":"mA"},
                "temperature_rise":{"value":"10","unit":"K"}
            })
        };
        assert!(session.execute(TRACK_CAPACITY, &params).is_err());
    }

    /// Arc tracks on the same net are evaluated too: capacity depends only on the
    /// cross-section, and the copper presentation accounts for circular arcs, so
    /// boards with arcs stay analyzable.
    #[test]
    fn arc_tracks_on_the_net_are_evaluated() {
        let mut session = routed_net();
        let board = view(&session).target.board;
        let layer = copper_layers(&session)[0];
        let (x, y) = {
            let board_view = view(&session);
            let pad = board_view.footprints().flat_map(|footprint| footprint.pads.into_iter()).find(|pad| pad.net_membership.is_some()).unwrap();
            (pad.center.x_nm, pad.center.y_nm)
        };
        let arc = json!({
            "id": uuid::Uuid::from_u128(0x72636170_0000_4000_8000_000000000001),
            "layer": layer,
            "width_nm": 300_000,
            "center": {"x_nm": x + 1_000_000, "y_nm": y},
            "start": {"x_nm": x, "y_nm": y},
            "end": {"x_nm": x + 2_000_000, "y_nm": y},
            "direction": "clockwise"
        });
        session.apply(crate::board::arc::SET_ARCS, &json!({"board":board,"arcs":[arc],"expected_revision":session.revision()})).unwrap();
        let reply = query(&mut session, "0.5");
        let segments = reply["track_capacity"]["segments"].as_array().unwrap();
        assert_eq!(segments.len(), 2);
        let widths: Vec<_> = segments.iter().map(|segment| segment["width_nm"].as_i64().unwrap()).collect();
        assert!(widths.contains(&200_000) && widths.contains(&300_000), "widths were {widths:?}");
        for segment in segments {
            assert_eq!(segment["status"], "within");
            assert_eq!(segment["thickness_nm"], json!(35_000));
        }
        // The 0.3 mm arc carries about 0.9989 A, distinct from the 0.2 mm track.
        let arc_segment = segments.iter().find(|segment| segment["width_nm"] == json!(300_000)).unwrap();
        let capacity: f64 = arc_segment["capacity"]["value"].as_str().unwrap().parse().unwrap();
        assert!(close(capacity, 0.9989), "capacity was {capacity}");
    }

    /// The reply names the net it analyzed. With two routed nets, each query
    /// reports its own net's registry name, so a mismatched index cannot pass
    /// silently by returning the other net's segments.
    #[test]
    fn reply_names_the_addressed_net() {
        let mut session = routed_net();
        let board = view(&session).target.board;
        let layer = copper_layers(&session)[0];
        {
            // Route a second track from a pad on a different net.
            let board_view = view(&session);
            let first = board_view.footprints().flat_map(|footprint| footprint.pads.into_iter()).find(|pad| pad.net_membership.is_some()).unwrap();
            let other = board_view
                .footprints()
                .flat_map(|footprint| footprint.pads.into_iter())
                .find(|pad| pad.net_membership.is_some_and(|membership| Some(membership) != first.net_membership))
                .unwrap();
            let end = crate::schematic::Point { x_nm: other.center.x_nm, y_nm: other.center.y_nm - 3_000_000 };
            session
                .apply(
                    crate::ADD_TRACKS,
                    &json!({"board":board,"layer":layer,"points":[other.center,end],"width_nm":200_000,"expected_revision":session.revision()}),
                )
                .unwrap();
        }
        let names: std::collections::BTreeMap<uuid::Uuid, String> = {
            let project = session.project().unwrap();
            project.inspect_net_registry().unwrap()["nets"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|net| net["id"].is_string())
                .map(|net| (serde_json::from_value(net["id"].clone()).unwrap(), net["name"].as_str().unwrap().to_owned()))
                .collect()
        };
        let targets: Vec<_> = {
            let project = session.project().unwrap();
            let scope = project.net_scope();
            project
                .net_registry
                .records
                .iter()
                .filter(|record| matches!(record.state, State::Active {}))
                .map(|record| json!({"kind":"persistent","project":project.id,"scope":scope,"net":record.id}))
                .collect()
        };
        let mut analyzed = 0;
        for target in targets {
            let net: uuid::Uuid = serde_json::from_value(target["net"].clone()).unwrap();
            let params = json!({
                "target":target,
                "current":{"value":"0.5","unit":"A"},
                "temperature_rise":{"value":"10","unit":"K"}
            });
            let Ok(reply) = session.execute(TRACK_CAPACITY, &params) else { continue };
            let segments = reply["track_capacity"]["segments"].as_array().unwrap();
            if segments.is_empty() {
                continue;
            }
            analyzed += 1;
            assert_eq!(reply["track_capacity"]["net"]["name"], json!(names[&net]), "the reply for {net} named another net");
        }
        assert_eq!(analyzed, 2, "both routed nets must report segments");
    }

    /// Machine-readable capacities carry the computed value at full round-trip
    /// precision, so a near-threshold exceeded result never reports a capacity that
    /// reads back equal to the request; the human message keeps its four decimals.
    #[test]
    fn machine_capacities_carry_full_precision() {
        let mut session = routed_net();
        // 0.7447 A sits just above the 0.2 mm track's 0.7446093 A capacity.
        let reply = query(&mut session, "0.7447");
        let report = &reply["track_capacity"];
        let segment = &report["segments"].as_array().unwrap()[0];
        assert_eq!(segment["status"], json!("exceeded"));
        let text = segment["capacity"]["value"].as_str().unwrap();
        let parsed: f64 = text.parse().unwrap();
        assert!((parsed - 0.7446092505049391).abs() < 1e-9, "capacity was {parsed}");
        assert_eq!(format!("{parsed}"), text, "the capacity text must round-trip");
        let finding = &report["findings"].as_array().unwrap()[0];
        let finding_text = finding["detail"]["capacity"]["value"].as_str().unwrap();
        let finding_parsed: f64 = finding_text.parse().unwrap();
        assert!((finding_parsed - 0.7446092505049391).abs() < 1e-9, "finding capacity was {finding_parsed}");
    }

    /// A board with active teardrops refuses the analysis: the copper presentation
    /// cannot resolve them. The gate once survived an upstream merge only by manual
    /// inspection, so it is pinned here.
    #[test]
    fn teardrop_boards_are_refused() {
        use crate::board::teardrop::{EDIT_TEARDROPS, Length, Parameters, Record};
        let mut session = routed_net();
        let board = view(&session).target.board;
        let layer = copper_layers(&session)[0];
        // Teardrops require a closed Board Outline, which the routed fixture lacks.
        let edge = view(&session).layers().into_iter().find(|layer| layer.purpose == crate::board::setup::LayerPurpose::Outline).unwrap().id;
        session
            .apply(
                crate::ADD_DRAWING,
                &json!({"layer":edge,"points":[
                    {"x_nm":-20_000_000,"y_nm":-20_000_000},{"x_nm":20_000_000,"y_nm":-20_000_000},
                    {"x_nm":20_000_000,"y_nm":20_000_000},{"x_nm":-20_000_000,"y_nm":20_000_000}],
                    "closed":true,"expected_revision":session.revision()}),
            )
            .unwrap();
        let at = crate::schematic::Point { x_nm: 0, y_nm: 10_000_000 };
        let end = crate::schematic::Point { x_nm: 600_000, y_nm: 10_000_000 };
        session
            .apply(crate::ADD_VIA, &json!({"at":at,"via_diameter_nm":500_000,"via_drill_nm":300_000,"expected_revision":session.revision()}))
            .unwrap();
        session
            .apply(crate::ADD_TRACKS, &json!({"layer":layer,"points":[at,end],"width_nm":100_000,"expected_revision":session.revision()}))
            .unwrap();
        let (via, track) = {
            let board_view = view(&session);
            let via = board_view.vias().iter().find(|via| via.at == at).unwrap().id;
            let track = board_view.tracks().iter().find(|track| track.start == at).unwrap().id;
            (via, track)
        };
        let record = Record {
            id: uuid::Uuid::from_u128(0x74656172_0000_4000_8000_000000000001),
            via,
            track,
            parameters: Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None },
        };
        session
            .apply(
                EDIT_TEARDROPS,
                &json!({"board":board,"expected_revision":session.revision(),
                    "edits":{"add":[serde_json::to_value(record).unwrap()],"remove":[]}}),
            )
            .unwrap();
        // The copper-geometry gate refuses before any target resolution.
        let target = {
            let project = session.project().unwrap();
            json!({"kind":"persistent","project":project.id,"scope":project.net_scope(),"net":uuid::Uuid::from_u128(9)})
        };
        let error = session
            .execute(TRACK_CAPACITY, &json!({"target":target,"current":{"value":"1","unit":"A"},"temperature_rise":{"value":"10","unit":"K"}}))
            .unwrap_err();
        assert!(error.to_string().contains("teardrops are stored but unsupported"), "error was {error}");
    }

    /// A net with more rows than the shared listing budget reports totals and omitted
    /// counts instead of an oversized reply.
    #[test]
    fn oversized_nets_report_totals_and_omissions() {
        let mut session = routed_net();
        let board = view(&session).target.board;
        let layer = copper_layers(&session)[0];
        let (x, y) = {
            let board_view = view(&session);
            let pad = board_view.footprints().flat_map(|footprint| footprint.pads.into_iter()).find(|pad| pad.net_membership.is_some()).unwrap();
            (pad.center.x_nm, pad.center.y_nm)
        };
        for index in 0..501 {
            let end = crate::schematic::Point { x_nm: x + (index % 3) as i64 * 254_000 - 254_000, y_nm: y - 3_000_000 - index as i64 * 300 };
            session
                .apply(
                    crate::ADD_TRACKS,
                    &json!({"board":board,"layer":layer,"points":[{"x_nm":x,"y_nm":y},end],"width_nm":200_000,"expected_revision":session.revision()}),
                )
                .unwrap();
        }
        // 1 A exceeds the 0.7446 A capacity of every 0.2 mm segment, so all 501 rows
        // are findings too and both lists draw from the shared budget.
        let reply = query(&mut session, "1");
        let report = &reply["track_capacity"];
        assert_eq!(report["segment_total"], 502);
        assert_eq!(report["finding_total"], 502);
        assert_eq!(report["segments"].as_array().unwrap().len(), 500);
        assert_eq!(report["findings"].as_array().unwrap().len(), 500);
        assert_eq!(report["segments_omitted"], 2);
        assert_eq!(report["findings_omitted"], 2);
    }
}
