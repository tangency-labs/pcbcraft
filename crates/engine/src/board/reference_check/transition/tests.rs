//! Command-authored transition acceptance on one board, with an independent analytic ring area.
use super::*;
use crate::board::{fill::UNFILL_ZONES, setup::LayerPurpose, track::tests::view};

const PROFILE: Uuid = Uuid::from_u128(0x2731);
const SIGNAL_AT: (i64, i64) = (15_000_000, 10_000_000);
const RETURN_AT: (i64, i64) = (15_000_000, 11_500_000);
const ALTERNATE_AT: (i64, i64) = (21_000_000, 12_000_000);

struct Fixture {
    session: Session,
    layers: [Uuid; 4],
    nets: [Uuid; 2],
    signal: Uuid,
    ret: Uuid,
}

/// Use only the shared editable commands to create accepted routing and copper.
fn edit(session: &mut Session, command: &str, mut params: Value) -> Value {
    params["expected_revision"] = json!(session.revision());
    session.execute(command, &params).unwrap_or_else(|error| panic!("{command}: {error:?}"))
}

fn point((x_nm, y_nm): (i64, i64)) -> Value {
    json!({"x_nm":x_nm,"y_nm":y_nm})
}

fn rectangle(x0: i64, y0: i64, x1: i64, y1: i64) -> [Value; 4] {
    [(x0, y0), (x1, y0), (x1, y1), (x0, y1)].map(point)
}

/// Create front/back routed SMD endpoints and an independent reference anchor. The second return via
/// preserves graph connectivity when only the nominated return via loses one local contact.
fn fixture() -> Fixture {
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board":true})).unwrap();
    let board = view(&session).target.board;
    edit(&mut session, "pcb.initialize_board_setup", json!({"board":board,"copper_layers":4}));
    let layers: [Uuid; 4] = view(&session).setup().unwrap().copper_stack().map(|copper| copper.layer).collect::<Vec<_>>().try_into().unwrap();
    let mut symbols = Vec::new();
    for (i, (x, y, name)) in [(5_000_000, 10_000_000, "SIG"), (25_000_000, 10_000_000, "SIG"), (7_000_000, 12_000_000, "GND")].into_iter().enumerate()
    {
        edit(&mut session, "schematic.place_symbol", json!({"definition":"resistor","x_nm":0,"y_nm":i*12_700_000}));
        let symbol = &session.project().unwrap().symbols()[i];
        let id = symbol.id();
        let terminal = symbol.terminals().into_iter().find(|terminal| terminal.number() == "1").unwrap();
        let at = session.project().unwrap().terminal_position(terminal).unwrap();
        let component = symbol.component_id();
        let (definition, x_nm) =
            if i == 2 { ("header-1x02-254", x - 1_270_000) } else { ("resistor-0402", if i == 1 { x + 525_000 } else { x - 525_000 }) };
        edit(
            &mut session,
            "pcb.place_footprint",
            json!({"board":board,"symbol":id,"definition":definition,"mapping":{"1":"2","2":"1"},"x_nm":x_nm,"y_nm":y}),
        );
        if i == 1 {
            let placement = view(&session).footprints().find(|placement| placement.component == component).unwrap().id;
            edit(
                &mut session,
                "pcb.set_footprint_transform",
                json!({"board":board,"footprint":placement,"x_nm":x_nm,"y_nm":y,"rotation":0,"side":"back"}),
            );
        }
        edit(&mut session, "schematic.place_net_label", json!({"style":"local","name":name,"x_nm":at.x_nm,"y_nm":at.y_nm}));
        symbols.push(id);
    }
    for symbol in [&symbols[0], &symbols[2]] {
        edit(&mut session, "nets.promote", json!({"anchor":{"symbol":symbol,"terminal":"1"}}));
    }
    edit(&mut session, "pcb.initialize_update_baseline", json!({"board":board}));
    let project = session.project().unwrap();
    let nets = [0, 2].map(|i| {
        let component = project.symbols()[i].component;
        project.net_registry.records.iter().find(|record| record.anchors().any(|anchor| anchor.object == component)).unwrap().id
    });
    let target = json!({"kind":"persistent","project":project.id,"scope":project.net_scope(),"net":nets[1]});
    let outline = view(&session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    edit(&mut session, "pcb.add_drawing", json!({"board":board,"layer":outline,"points":rectangle(0,0,30_000_000,20_000_000),"closed":true}));
    edit(
        &mut session,
        "pcb.add_tracks",
        json!({"board":board,"layer":layers[0],"width_nm":250_000,
        "points":[point((5_000_000,10_000_000)),point(SIGNAL_AT),point((25_000_000,10_000_000))],"layer_changes":[{"at":1,"layer":layers[3]}],
        "via_diameter_nm":600_000,"via_drill_nm":300_000}),
    );
    for (layer, points) in
        [(layers[1], rectangle(4_000_000, 9_000_000, 23_000_000, 13_000_000)), (layers[2], rectangle(12_000_000, 7_000_000, 27_000_000, 13_000_000))]
    {
        edit(
            &mut session,
            "pcb.add_zone",
            json!({"board":board,"layer":layer,"target":target,"points":points,"options":{
            "connection":"solid","priority":0,"thermal_gap_nm":300_000,"spoke_width_nm":300_000,"min_island_area_nm2":0,"remove_unconnected_islands":false}}),
        );
    }
    for at in [RETURN_AT, ALTERNATE_AT] {
        edit(&mut session, "pcb.add_via", json!({"board":board,"at":point(at),"target":target,"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    }
    let setup = view(&session).setup().unwrap().clone();
    edit(
        &mut session,
        "pcb.set_board_setup",
        json!({"board":board,"setup":setup,"reference_intent":{"profiles":[{"id":PROFILE,"name":"Two legs","signals":[
            {"signal_layer":layers[0],"below":{"layer":layers[1],"net":nets[1]}},{"signal_layer":layers[3],"above":{"layer":layers[2],"net":nets[1]}}
        ]}]}}),
    );
    let vias = view(&session).vias();
    let named = |(x_nm, y_nm)| vias.iter().find(|via| via.at.x_nm == x_nm && via.at.y_nm == y_nm).unwrap().id;
    let (signal, ret) = (named(SIGNAL_AT), named(RETURN_AT));
    Fixture { session, layers, nets, signal, ret }
}

impl Fixture {
    fn request(&self) -> Value {
        json!({"board":view(&self.session).target.board,"expected_revision":self.session.revision(),"signal_via":self.signal,"return_via":self.ret,"profile":PROFILE})
    }

    /// Use the exact revision captured by both engine and external command adapters.
    fn run(&mut self) -> Value {
        let params = self.request();
        self.session.execute(CHECK, &params).unwrap()["reference_transition"].clone()
    }

    fn refill(&mut self) {
        let board = view(&self.session).target.board;
        self.session.execute("pcb.refill_zones", &json!({"board":board})).unwrap();
    }
}

/// A full-leg bore deficit must coexist with two direct positive contacts, followed by exact
/// single-via separation despite transitive connectivity and then same-revision unfill.
#[test]
fn separate_direct_witness_from_full_projection_and_global_connectivity() {
    let mut fixture = fixture();
    fixture.refill();
    let ready = fixture.run();
    assert_eq!(ready["topology"]["status"], "identified", "{ready:#}");
    assert_eq!(ready["return_contact"]["status"], "direct_both", "{ready:#}");
    assert!(ready["fill_generation"].is_u64());
    let legs = ready["legs"].as_array().unwrap();
    assert_eq!(legs.len(), 2);
    let expected_ring = std::f64::consts::PI * (300_000_f64.powi(2) - 150_000_f64.powi(2));
    for (i, layer) in [fixture.layers[0], fixture.layers[3]].into_iter().enumerate() {
        assert_eq!(legs[i]["signal_layer"], json!(layer));
        let row = &legs[i]["references"][0];
        assert_eq!(row["geometry"]["state"], "uncovered", "{row:#}");
        assert!(
            row["geometry"]["findings"].as_array().unwrap().iter().any(|f| f["kind"] == "drill_opening" && f["object"] == json!(fixture.signal)),
            "{row:#}"
        );
        let side = &ready["return_contact"]["sides"][i];
        assert_eq!(side["reference"], row["reference"]);
        assert_eq!(side["track"], legs[i]["track"]);
        assert_eq!(side["piece"]["island"], 0);
        assert_eq!(side["piece"]["piece"], 0);
        assert_eq!(side["contact"]["status"], "positive_area");
        assert!((side["contact"]["area_nm2"].as_f64().unwrap() / expected_ring - 1.0).abs() < 1e-5, "{side:#}");
    }
    let target = view(&fixture.session).target;
    let ret = fixture.ret;
    edit(&mut fixture.session, "pcb.move_tracks", json!({"board":target.board,"vias":[ret],"dx_nm":-4_000_000,"dy_nm":0}));
    fixture.refill();
    let moved = fixture.run();
    assert_eq!(moved["return_contact"]["status"], "not_bridged", "{moved:#}");
    assert_eq!(moved["return_contact"]["sides"][0]["contact"]["status"], "positive_area");
    let gap = moved["return_contact"]["sides"][1]["contact"]["gap_nm"].as_f64().unwrap();
    assert!((gap - 700_000.).abs() < 2.0, "{moved:#}");
    let (_, FillObservation::Ready { fill, .. }) = view(&fixture.session).observe_zone_fill() else { panic!("expected ready fill") };
    let l3_zone = fill.zones.iter().position(|zone| zone.layer == fixture.layers[2]).unwrap();
    assert_eq!(
        fill.copper.vias[&fixture.ret],
        fill.island_component(l3_zone, 0)
            .and_then(|component| match component {
                crate::board::fill::IslandComponent::Copper(id) => Some(id),
                _ => None,
            })
            .unwrap(),
        "alternate keeps the fill graph connected even after the nominee loses direct contact"
    );
    fixture.session.execute("edit.undo", &json!({})).unwrap();
    fixture.refill();
    assert_eq!(fixture.run()["return_contact"]["status"], "direct_both");
    let revision = fixture.session.revision();
    let mut old = fixture.session.reference_transition_job(&fixture.request()).unwrap();
    assert!(!old.step());
    fixture.session.execute(UNFILL_ZONES, &json!({"board":target.board})).unwrap();
    assert_eq!(fixture.session.revision(), revision);
    assert!(!old.source().is_current(&fixture.session));
    assert!(old.step() && old.take_report().is_none());
    let unfilled = fixture.run();
    assert_eq!(unfilled["return_contact"]["status"], "unavailable", "{unfilled:#}");
    assert!(unfilled["fill_generation"].is_null());
    assert_eq!(unfilled["legs"][0]["references"][0]["status"], "unavailable");
    fixture.refill();
    assert_eq!(fixture.run()["return_contact"]["status"], "direct_both");
}

/// An independent front counterbore above the inner zone must not hide its local contact.
/// A shallow mouth that can interfere with the nominated via itself still prevents proof.
#[test]
fn shallow_npth_recess_does_not_hide_inner_return_contact() {
    use crate::board::reference_check::tests::mechanical::place_opening;
    use crate::board::{
        definition::{CircularNpth, USER_ARTWORK_FORMAT, basic_components},
        post_machining::Operation,
        user_artwork::LocalSide,
    };
    use crate::persistence::encode_documents;
    use crate::schematic::Point;

    let mut fixture = fixture();
    let board = view(&fixture.session).target.board;
    let mut setup = json!(view(&fixture.session).setup().unwrap());
    for stratum in setup["stackup"]["strata"].as_array_mut().unwrap() {
        stratum["thickness_nm"] = json!(if stratum["kind"] == "copper" { 35_000 } else { 450_000 });
    }
    edit(&mut fixture.session, "pcb.set_board_setup", json!({"board":board,"setup":setup}));
    fixture.refill();
    let baseline = fixture.run();
    assert_eq!(baseline["return_contact"]["status"], "direct_both", "{baseline:#}");

    let mut definition = (*basic_components("resistor-0402").unwrap()).clone();
    definition.format = USER_ARTWORK_FORMAT.into();
    definition.library = "transition-shallow-recess".into();
    definition.non_plated_holes.push(CircularNpth {
        center: Point { x_nm: 0, y_nm: -1_240_000 },
        diameter_nm: 180_000,
        machining: vec![Operation::Counterbore { side: LocalSide::Mounting, diameter_nm: 900_000, depth_nm: 200_000 }],
    });
    let footprint = place_opening(&mut fixture.session, &definition, 10_000_000, 12_740_000);
    fixture.refill();
    let captured = view(&fixture.session);
    let recess = captured.machined_recesses().next().unwrap();
    assert_eq!(recess.center, Point { x_nm: 10_000_000, y_nm: 11_500_000 });
    let (fill_generation, fill) = captured.completed_zone_fill().unwrap();
    let retained = &fill.zones.iter().find(|zone| zone.layer == fixture.layers[1]).unwrap().islands;
    assert_eq!(retained.len(), 1);
    // At +420 µm: inside the virtual Ø900 µm mouth, outside Ø180 µm pilot plus 300 µm clearance.
    assert!(retained[0].region.signed_point_margin_nm([10_420_000., 11_500_000.]).unwrap().unwrap() < 0.);
    let shallow = fixture.run();
    assert_eq!(shallow["fill_generation"], json!(fill_generation));
    assert_eq!(shallow["topology"], baseline["topology"]);
    assert_eq!(shallow["legs"], baseline["legs"]);
    assert_eq!(shallow["return_contact"], baseline["return_contact"], "the wider tool only cuts above the reference layers");
    let before = encode_documents(fixture.session.snapshot().unwrap()).unwrap();
    // Move only the first inner layer into reach (35 µm copper + 100 µm laminate).
    // The same physical recess must now remove the measured point on that layer.
    setup["stackup"]["strata"][1]["thickness_nm"] = json!(100_000);
    edit(&mut fixture.session, "pcb.set_board_setup", json!({"board":board,"setup":setup}));
    fixture.refill();
    let (_, deeper) = view(&fixture.session).completed_zone_fill().unwrap();
    let inner = &deeper.zones.iter().find(|zone| zone.layer == fixture.layers[1]).unwrap().islands;
    assert_eq!(inner.len(), 1);
    assert!(inner[0].region.signed_point_margin_nm([10_420_000., 11_500_000.]).unwrap().unwrap() > 0.);
    assert_eq!(fixture.run()["return_contact"], shallow["return_contact"], "the actual cut is remote from the two contacts");
    fixture.session.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(fixture.session.snapshot().unwrap()).unwrap(), before);
    edit(
        &mut fixture.session,
        "pcb.set_footprint_transform",
        json!({"board":board,"footprint":footprint,"x_nm":15_000_000,"y_nm":13_390_000,"rotation":0,"side":"front"}),
    );
    fixture.refill();
    let near = fixture.run();
    assert_eq!(near["topology"], baseline["topology"]);
    assert_eq!(near["return_contact"]["code"], "return_via_ineligible", "{near:#}");
    assert!(near["return_contact"]["reason"].as_str().unwrap().contains("secondary recess"));
    fixture.session.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(encode_documents(fixture.session.snapshot().unwrap()).unwrap(), before);
    fixture.refill();
    assert_eq!(fixture.run()["return_contact"], shallow["return_contact"]);
}

/// A stock cut can enter the empty corner of a via's bounding box without clipping its land.
/// Keep the checked local evidence in that case, but refuse a real cut through the land.
#[test]
fn transition_checks_the_round_return_land_against_stock_cutouts() {
    let mut fixture = fixture();
    let board = view(&fixture.session).target.board;
    let ret = fixture.ret;
    let (x, y) = (16_000_000, 11_500_000);
    edit(&mut fixture.session, "pcb.move_tracks", json!({"board":board,"vias":[ret],"dx_nm":x-RETURN_AT.0,"dy_nm":y-RETURN_AT.1}));
    edit(&mut fixture.session, "pcb.set_via_size", json!({"board":board,"vias":[ret],"via_diameter_nm":2_000_000,"via_drill_nm":300_000}));
    fixture.refill();
    let baseline = fixture.run();
    assert_eq!(baseline["topology"]["status"], "identified", "{baseline:#}");
    assert_eq!(baseline["return_contact"]["status"], "direct_both", "{baseline:#}");
    assert!(baseline["fill_generation"].is_u64(), "{baseline:#}");
    let layer = view(&fixture.session).layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    // The same 100 µm square misses the box, clips the disk by ~81 µm, is exactly
    // tangent, or overlaps both box bounds by 50 µm with ~343 µm of true clearance.
    // The last gap also exceeds the default fill edge clearance (300 µm plus 2 nm reserve).
    for (dx, dy, unsafe_land) in [(1_500_000, 950_000, false), (650_000, 650_000, true), (1_000_000, -50_000, true), (950_000, 950_000, false)] {
        let points = rectangle(x + dx, y + dy, x + dx + 100_000, y + dy + 100_000);
        edit(&mut fixture.session, "pcb.add_drawing", json!({"board":board,"layer":layer,"points":points,"closed":true}));
        fixture.refill();
        let report = fixture.run();
        assert!(report["fill_generation"].is_u64(), "{report:#}");
        assert_eq!(report["topology"], baseline["topology"], "cut offset {dx},{dy}: {report:#}");
        assert_eq!(report["legs"], baseline["legs"], "cut offset {dx},{dy}: {report:#}");
        let contact = &report["return_contact"];
        if unsafe_land {
            assert_eq!(contact["status"], "unsupported", "{report:#}");
            assert_eq!(contact["code"], "return_via_ineligible", "{report:#}");
        } else {
            assert_eq!(contact["status"], "direct_both", "cut offset {dx},{dy}: {report:#}");
            for i in 0..2 {
                let after = &contact["sides"][i];
                let before = &baseline["return_contact"]["sides"][i];
                assert_eq!(after["contact"], before["contact"], "cut offset {dx},{dy}, side {i}: {report:#}");
                assert_eq!(after["piece"]["zone"], before["piece"]["zone"]);
                assert_eq!(after["piece"]["projection_bounds_nm"], before["piece"]["projection_bounds_nm"]);
            }
        }
        fixture.session.execute("edit.undo", &json!({})).unwrap();
    }
}

/// A real same-net branch through a retained pour is outside the signal-leg identification scope.
/// The command must still preserve the ordinary legs and independent nominated return contacts.
#[test]
fn filled_signal_branch_does_not_expand_topology_scope() {
    let mut fixture = fixture();
    let board = view(&fixture.session).target.board;
    let project = fixture.session.project().unwrap();
    let sig = fixture.nets[0];
    let target = json!({"kind":"persistent","project":project.id,"scope":project.net_scope(),"net":sig});
    let remote = (10_000_000, 8_000_000);
    edit(
        &mut fixture.session,
        "pcb.add_via",
        json!({"board":board,"at":point(remote),"target":target,"via_diameter_nm":600_000,"via_drill_nm":300_000}),
    );
    let remote = view(&fixture.session).vias().iter().find(|via| (via.at.x_nm, via.at.y_nm) == remote).unwrap().id;
    let remote_has_pad = |session: &Session| {
        let via = view(session).inspect_vias().into_iter().find(|row| row["id"] == json!(remote)).unwrap();
        via["connected_to_pad"].as_bool().unwrap()
    };
    fixture.refill();
    assert!(!remote_has_pad(&fixture.session));
    let before = fixture.run();
    assert_eq!(
        before["topology"],
        json!({"status":"identified","signal_net":sig,"net_basis":"accepted_board_modeled_group","scope":"ordinary_routed_copper_only"})
    );
    assert_eq!(before["return_contact"]["status"], "direct_both", "{before:#}");

    edit(
        &mut fixture.session,
        "pcb.add_zone",
        json!({"board":board,"layer":fixture.layers[0],"target":target,"points":rectangle(9_000_000,7_500_000,15_400_000,10_400_000),"options":{
            "connection":"solid","priority":0,"thermal_gap_nm":300_000,"spoke_width_nm":300_000,"min_island_area_nm2":0,"remove_unconnected_islands":false}}),
    );
    fixture.refill();
    assert!(remote_has_pad(&fixture.session), "the added pour must connect the remote SIG via to a pad");
    let after = fixture.run();
    assert_eq!(after["topology"], before["topology"]);
    assert_eq!(after["legs"], before["legs"]);
    assert_eq!(after["return_contact"], before["return_contact"]);
}

/// Names come from the exact report snapshot, not from accepted display text, nearby copper,
/// or a prior check. Headless reports remain unchanged and the name payload is one-shot.
#[test]
fn transition_names_only_reported_nets_from_current_schematic_display() {
    let mut fixture = fixture();
    let board = view(&fixture.session).target.board;
    let unrelated = edit(&mut fixture.session, crate::net_labels::ADD, json!({"style":"global","name":"UNRELATED","x_nm":-50_000_000,"y_nm":0}));
    assert!(unrelated["project"]["net_registry"]["nets"].as_array().unwrap().iter().any(|net| net["name"] == "UNRELATED"));
    let foreign = edit(&mut fixture.session, crate::net_labels::ADD, json!({"style":"global","name":"FOREIGN","x_nm":-50_000_000,"y_nm":5_000_000}));
    let foreign = foreign["project"]["net_registry"]["nets"].as_array().unwrap().iter().find(|net| net["name"] == "FOREIGN").unwrap()["id"]
        .as_str()
        .unwrap()
        .parse::<Uuid>()
        .unwrap();
    edit(
        &mut fixture.session,
        "pcb.add_zone",
        json!({"board":board,"layer":fixture.layers[1],"net":foreign,
        "points":rectangle(8_000_000,9_000_000,9_000_000,11_000_000),"options":{
            "connection":"solid","priority":10,"thermal_gap_nm":300_000,"spoke_width_nm":300_000,"min_island_area_nm2":0,"remove_unconnected_islands":false}}),
    );
    fixture.refill();
    let mut pending = fixture.session.reference_transition_job(&fixture.request()).unwrap();
    while !pending.step() {}
    let before = fixture.run();
    let (report, names) = pending.take_report_with_names().unwrap();
    assert_eq!(serde_json::to_value(report).unwrap(), before);
    let [sig, gnd] = fixture.nets;
    assert_eq!(names, BTreeMap::from([(sig, "SIG".into()), (gnd, "GND".into()), (foreign, "FOREIGN".into())]));
    assert!(pending.take_report_with_names().is_none());

    let mut stale = fixture.session.reference_transition_job(&fixture.request()).unwrap();
    while !stale.step() {}
    let gnd_label = fixture.session.project().unwrap().net_labels().iter().find(|label| label.name == "GND").unwrap().clone();
    edit(
        &mut fixture.session,
        crate::net_labels::SET,
        json!({"id":gnd_label.object_id(),"style":gnd_label.style,"name":"RETURN",
        "x_nm":gnd_label.at.x_nm,"y_nm":gnd_label.at.y_nm}),
    );
    fixture.refill();
    assert!(!stale.source().is_current(&fixture.session));
    let mut fresh = fixture.session.reference_transition_job(&fixture.request()).unwrap();
    while !fresh.step() {}
    let (report, names) = fresh.take_report_with_names().unwrap();
    let after = serde_json::to_value(report).unwrap();
    assert_eq!(after["topology"], before["topology"]);
    assert_eq!(after["legs"], before["legs"]);
    assert_eq!(after["return_contact"], before["return_contact"]);
    assert_eq!(names, BTreeMap::from([(sig, "SIG".into()), (gnd, "RETURN".into()), (foreign, "FOREIGN".into())]));

    let mut canceled = fixture.session.reference_transition_job(&fixture.request()).unwrap();
    while !canceled.step() {}
    canceled.cancellation().store(true, Ordering::Release);
    assert!(canceled.take_report_with_names().is_none());
}

/// At the exact L3 stock-side boundary and 1 nm outside it, input geometry may touch or
/// separate but must not prove positive-area contact through Boolean snap tolerance.
#[test]
fn tangent_and_one_nanometre_gap_do_not_prove_direct_return() {
    for (x_nm, expected) in [(11_700_000, "unproven"), (11_699_999, "separated"), (11_710_000, "positive_area")] {
        let mut fixture = fixture();
        let board = view(&fixture.session).target.board;
        let ret = fixture.ret;
        edit(&mut fixture.session, "pcb.move_tracks", json!({"board":board,"vias":[ret],"dx_nm":x_nm-RETURN_AT.0,"dy_nm":0}));
        fixture.refill();
        let result = fixture.run();
        let row = &result["return_contact"]["sides"][1];
        assert_eq!(row["contact"]["status"], expected, "{result:#}");
        assert_eq!(result["return_contact"]["status"] == "direct_both", expected == "positive_area", "{result:#}");
        if expected == "separated" {
            assert!((row["contact"]["gap_nm"].as_f64().unwrap() - 1.0).abs() < 0.1, "{row:#}");
        }
    }
}

/// An arc can overlap the via's search envelope without touching its circular land. Ignore that
/// arc, but never treat a tangent or intersecting arc as one of the two straight end legs.
#[test]
fn transition_ignores_an_arc_only_after_proving_nominal_land_separation() {
    let mut fixture = fixture();
    fixture.refill();
    let baseline = fixture.run();
    assert_eq!(baseline["return_contact"]["status"], "direct_both");
    let board = view(&fixture.session).target.board;
    let arc = Uuid::from_u128(0x2732);
    let (x, y) = SIGNAL_AT;
    let half_width = 125_000;
    let via_radius = 300_000;
    for radius in [1_000_000, via_radius + half_width + 1, via_radius + half_width, via_radius + half_width - 1_000] {
        edit(
            &mut fixture.session,
            crate::board::arc::SET_ARCS,
            json!({"board":board,"arcs":[{
                "id":arc,"layer":fixture.layers[0],"width_nm":2*half_width,"center":point(SIGNAL_AT),
                "start":point((x+radius,y)),"end":point((x,y-radius)),"direction":"counterclockwise"
            }]}),
        );
        fixture.refill();
        let report = fixture.run();
        // For this concentric quarter circle the material gap to the full via disk is
        // radius minus the trace half-width and the via radius, independent of the sweep.
        if radius > via_radius + half_width {
            assert_eq!(report["topology"], baseline["topology"], "radius {radius}: {report:#}");
            assert_eq!(report["legs"], baseline["legs"]);
            assert_eq!(report["return_contact"], baseline["return_contact"]);
        } else {
            assert_eq!(report["topology"]["status"], "unsupported", "radius {radius}: {report:#}");
            assert!(report["topology"]["reason"].as_str().unwrap().contains("circular track"));
            assert!(report["legs"].as_array().unwrap().is_empty());
            assert_eq!(report["return_contact"]["status"], "unavailable");
        }
    }
}

/// Adding a nominee does not change coverage or topology. Valid different target nets always
/// require a separate return model; omitting the nominee skips only the direct via contact.
#[test]
fn optional_return_contact_is_independent_of_the_two_leg_results() {
    let mut fixture = fixture();
    fixture.refill();
    let params = fixture.request();
    let same = fixture.run();
    assert_eq!(same["topology"]["status"], "identified", "{same:#}");
    assert_eq!(same["return_contact"]["status"], "direct_both", "{same:#}");
    let mut manual = params;
    manual.as_object_mut().unwrap().remove("profile");
    let [first, second] = same["legs"].as_array().unwrap().as_slice() else { panic!("two legs expected") };
    let first_id = first["track"].as_str().unwrap();
    let second_id = second["track"].as_str().unwrap();
    for (net, nominated_status) in [(fixture.nets[1], "direct_both"), (fixture.nets[0], "unsupported")] {
        manual["return_via"] = json!(fixture.ret);
        manual["references"] = json!({(first_id):{"below":{"layer":fixture.layers[1],"net":fixture.nets[1]}},
            (second_id):{"above":{"layer":fixture.layers[2],"net":net}}});
        let with_nominee = fixture.session.execute(CHECK, &manual).unwrap()["reference_transition"].clone();
        assert_eq!(with_nominee["return_contact"]["status"], nominated_status, "{with_nominee:#}");
        if net != fixture.nets[1] {
            assert_eq!(with_nominee["return_contact"]["code"], "different_reference_nets", "{with_nominee:#}");
        }
        manual.as_object_mut().unwrap().remove("return_via");
        let without = fixture.session.execute(CHECK, &manual).unwrap()["reference_transition"].clone();
        assert_eq!(without["topology"], same["topology"]);
        assert_eq!(without["fill_generation"], same["fill_generation"]);
        assert_eq!(without["legs"], with_nominee["legs"]);
        assert_eq!(without["legs"][1]["references"][0]["reference"]["net"], json!(net));
        assert!(without.get("return_via").is_none());
        if net == fixture.nets[1] {
            assert_eq!(without["return_contact"], json!({"status":"not_checked"}), "{without:#}");
        } else {
            assert_eq!(
                without["return_contact"], with_nominee["return_contact"],
                "an active different-net handoff still needs a warning without a nominee"
            );
        }
    }
}

/// Compare both identified legs, not heterogeneity within one leg. Two inner signal
/// legs can retain the same GND/VDD requirements while still needing multiple contact witnesses.
#[test]
fn dual_sided_legs_compare_reference_net_sets_without_pairing_sides() {
    let mut fixture = fixture();
    let board = view(&fixture.session).target.board;
    let [front, first, second, back] = fixture.layers;
    let tracks: Vec<_> = view(&fixture.session).tracks().iter().map(|track| track.id).collect();
    edit(&mut fixture.session, "pcb.delete_tracks", json!({"board":board,"tracks":tracks,"vias":[fixture.signal]}));
    edit(
        &mut fixture.session,
        "pcb.add_tracks",
        json!({"board":board,"layer":front,"width_nm":250_000,
            "points":[point((5_000_000,10_000_000)),point((8_000_000,10_000_000)),point(SIGNAL_AT),point((23_000_000,10_000_000)),point((25_000_000,10_000_000))],
            "layer_changes":[{"at":1,"layer":first},{"at":2,"layer":second},{"at":3,"layer":back}],
            "via_diameter_nm":600_000,"via_drill_nm":300_000}),
    );
    let view = view(&fixture.session);
    fixture.signal = view.vias().iter().find(|via| json!(via.at) == point(SIGNAL_AT)).unwrap().id;
    let setup = view.setup().unwrap().clone();
    edit(&mut fixture.session, crate::net_labels::ADD, json!({"style":"local","name":"VDD","x_nm":30_000_000,"y_nm":30_000_000}));
    let label = fixture.session.project().unwrap().net_labels().last().unwrap().object_id();
    edit(&mut fixture.session, "nets.promote", json!({"anchor":{"net_label":label}}));
    let nets = fixture.session.project().unwrap().inspect_net_registry().unwrap();
    let vdd: Uuid = serde_json::from_value(nets["nets"].as_array().unwrap().iter().find(|row| row["name"] == "VDD").unwrap()["id"].clone()).unwrap();
    let ground = fixture.nets[1];
    let above = |net| json!({"layer":front,"net":net});
    let below = |net| json!({"layer":back,"net":net});
    let mapping = |layer, above_net: Option<Uuid>, below_net: Uuid| {
        let mut signal = json!({"signal_layer":layer,"below":below(below_net)});
        if let Some(net) = above_net {
            signal["above"] = above(net);
        }
        signal
    };
    let mut last = None;
    for (a, b, c, d, warning) in [
        (Some(vdd), ground, Some(vdd), ground, false),
        (Some(vdd), ground, Some(ground), vdd, false),
        (Some(vdd), ground, Some(ground), ground, true),
        (Some(ground), ground, None, ground, false),
        (Some(vdd), ground, None, ground, true),
    ] {
        let signals = [mapping(first, a, b), mapping(second, c, d)];
        edit(
            &mut fixture.session,
            "pcb.set_board_setup",
            json!({"board":board,"setup":setup,"reference_intent":{"profiles":[{"id":PROFILE,"name":"Two legs","signals":signals}]}}),
        );
        fixture.refill();
        let with = fixture.run();
        assert_eq!(with["topology"]["status"], "identified", "{with:#}");
        assert_eq!(with["topology"]["signal_net"], json!(fixture.nets[0]));
        assert!(with["fill_generation"].is_u64());
        let legs = with["legs"].as_array().unwrap();
        assert_eq!(legs.len(), 2);
        for (layer, upper, lower) in [(first, a, b), (second, c, d)] {
            let leg = legs.iter().find(|leg| leg["signal_layer"] == json!(layer)).unwrap();
            let rows = leg["references"].as_array().unwrap();
            assert_eq!(rows.len(), 1 + usize::from(upper.is_some()));
            if let Some(net) = upper {
                assert_eq!(rows[0]["side"], "above");
                assert_eq!(rows[0]["reference"], above(net));
            }
            let row = rows.last().unwrap();
            assert_eq!(row["side"], "below");
            assert_eq!(row["reference"], below(lower));
            assert!(rows.iter().all(|row| row["status"] == "evaluated"));
        }
        if let Some(former) = last.replace(with["topology"].clone()) {
            assert_eq!(former, with["topology"]);
        }
        let mut params = fixture.request();
        params.as_object_mut().unwrap().remove("return_via");
        let without = fixture.session.execute(CHECK, &params).unwrap()["reference_transition"].clone();
        assert_eq!(without["legs"], with["legs"]);
        assert_eq!(without["topology"], with["topology"]);
        assert_eq!(without["fill_generation"], with["fill_generation"]);
        if warning {
            assert_eq!(with["return_contact"]["code"], "different_reference_nets", "{with:#}");
            assert_eq!(without["return_contact"], with["return_contact"]);
        } else {
            assert_eq!(with["return_contact"]["code"], "reference_sides", "{with:#}");
            assert_eq!(without["return_contact"], json!({"status":"not_checked"}));
        }
    }
}

/// A historical UUID cannot establish a different-net handoff. With a nominated via
/// the unresolved binding makes contact unavailable; both physical leg rows remain independent.
#[test]
fn retired_reference_binding_does_not_classify_a_different_net_handoff() {
    let mut fixture = fixture();
    let board = view(&fixture.session).target.board;
    let at = point((30_000_000, 30_000_000));
    edit(&mut fixture.session, crate::net_labels::ADD, json!({"style":"local","name":"DETACHED","x_nm":at["x_nm"],"y_nm":at["y_nm"]}));
    let label = fixture.session.project().unwrap().net_labels().last().unwrap().object_id();
    edit(&mut fixture.session, "nets.promote", json!({"board":board,"anchor":{"net_label":label}}));
    let (setup, mut intent, detached) = {
        let view = view(&fixture.session);
        let registry = view.project().inspect_net_registry().unwrap();
        let net = registry["nets"].as_array().unwrap().iter().find(|record| record["name"] == "DETACHED").unwrap()["id"].clone();
        (view.setup().unwrap().clone(), json!(view.reference_intent()), net)
    };
    let bottom =
        intent["profiles"][0]["signals"].as_array_mut().unwrap().iter_mut().find(|row| row["signal_layer"] == json!(fixture.layers[3])).unwrap();
    bottom["above"]["net"] = detached.clone();
    edit(&mut fixture.session, "pcb.set_board_setup", json!({"board":board,"setup":setup,"reference_intent":intent}));
    fixture.refill();
    let active = fixture.run();
    assert_eq!(active["return_contact"]["code"], "different_reference_nets", "{active:#}");
    assert_eq!(active["legs"][1]["references"][0]["status"], "evaluated");
    edit(&mut fixture.session, crate::net_labels::DELETE, json!({"id":label}));
    fixture.refill();
    let retired = fixture.run();
    assert_eq!(retired["topology"], active["topology"]);
    assert_eq!(retired["legs"][0], active["legs"][0]);
    let row = &retired["legs"][1]["references"][0];
    assert_eq!(row["reference"]["net"], detached);
    assert_eq!(row["status"], "unavailable");
    assert!(row["reason"].as_str().unwrap().contains("saved reference binding is retired"), "{row}");
    assert_eq!(retired["return_contact"], json!({"status":"unavailable","reason":row["reason"]}), "{retired:#}");
    let mut params = fixture.request();
    params.as_object_mut().unwrap().remove("return_via");
    let no_nominee = fixture.session.execute(CHECK, &params).unwrap()["reference_transition"].clone();
    assert_eq!(no_nominee["legs"], retired["legs"]);
    assert_eq!(no_nominee["return_contact"], json!({"status":"not_checked"}));
    fixture.session.execute("edit.undo", &json!({})).unwrap();
    fixture.refill();
    let restored = fixture.run();
    assert_eq!(restored["legs"], active["legs"]);
    assert_eq!(restored["return_contact"], active["return_contact"]);
}

/// Branched transitions never imply a stitch. Manual keys cannot hide an additional branch.
#[test]
fn unsupported_return_models_and_extra_local_leg_do_not_pass() {
    let mut fixture = fixture();
    fixture.refill();
    let board = view(&fixture.session).target.board;
    let mut params = fixture.request();
    params.as_object_mut().unwrap().remove("return_via");
    let reply = fixture.session.execute(CHECK, &params).unwrap()["reference_transition"].clone();
    assert_eq!(reply["return_contact"]["status"], "not_checked", "{reply:#}");
    assert_eq!(reply["legs"].as_array().unwrap().len(), 2);
    let (first, last) = (reply["legs"][0]["track"].as_str().unwrap(), reply["legs"][1]["track"].as_str().unwrap());
    params.as_object_mut().unwrap().remove("profile");
    params["references"] = json!({(first):{"below":{"layer":fixture.layers[1],"net":fixture.nets[1]}},
        (last):{"above":{"layer":fixture.layers[2],"net":fixture.nets[0]}}});
    let unequal = fixture.session.execute(CHECK, &params).unwrap()["reference_transition"].clone();
    assert_eq!(unequal["return_contact"]["code"], "different_reference_nets", "{unequal:#}");
    assert_eq!(unequal["legs"].as_array().unwrap().len(), 2);
    edit(
        &mut fixture.session,
        "pcb.add_tracks",
        json!({"board":board,"layer":fixture.layers[0],"width_nm":250_000,
        "points":[point(SIGNAL_AT),point((15_000_000,7_500_000))]}),
    );
    fixture.refill();
    params["expected_revision"] = json!(fixture.session.revision());
    let branch = fixture.session.execute(CHECK, &params).unwrap()["reference_transition"].clone();
    assert_eq!(branch["topology"]["status"], "unsupported", "{branch:#}");
    assert!(branch["topology"]["reason"].as_str().unwrap().contains("More than two"), "{branch:#}");
}
