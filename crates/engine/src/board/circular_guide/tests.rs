use super::*;
use crate as engine;
#[path = "../../../examples/demo_support/circular_guide.rs"]
mod fixture;
use crate::persistence::{decode_documents, encode_documents};
const MM: i64 = 1_000_000;
fn point(x: i64, y: i64) -> Point {
    Point { x_nm: x, y_nm: y }
}

/// Keep endpoint selection, guide address and board ownership explicit in each command.
fn request(s: &crate::Session) -> Value {
    let view = s.project().unwrap().boards().next().unwrap();
    let circle = circles(view).into_iter().find(|c| c.physical_hole).unwrap();
    let layer = view
        .layers()
        .into_iter()
        .find(|l| l.purpose == super::super::setup::LayerPurpose::Copper && l.side == Some(super::super::setup::Side::Front))
        .unwrap()
        .id;
    json!({"board":view.target.board,"expected_revision":s.revision(),"guide":circle.address,"layer":layer,
        "from":point(10*MM,20*MM),"to":point(30*MM,20*MM),"clearance_nm":500_000,"width_nm":250_000})
}

/// Every sweep has tangent entry/exit, a fixed concentric center and width-aware clearance.
#[test]
fn circular_guide_tangencies_and_width_offsets() {
    let s = fixture::session().unwrap();
    let view = s.project().unwrap().boards().next().unwrap();
    let hole = circles(view).into_iter().find(|c| c.physical_hole).unwrap();
    let layer = view
        .layers()
        .into_iter()
        .find(|l| l.purpose == super::super::setup::LayerPurpose::Copper && l.side == Some(super::super::setup::Side::Front))
        .unwrap()
        .id;
    for clockwise in [true, false] {
        for width_nm in [100_000, 250_000, 500_000] {
            let spec =
                Spec { from: point(10 * MM, 20 * MM), to: point(30 * MM, 20 * MM), clearance_nm: 500_000, inside: false, clockwise, layer, width_nm };
            let plan = plan(&hole, &spec).unwrap();
            assert_eq!(plan.arc.center, hole.center);
            assert_eq!(plan.leads.len(), 2);
            assert!((plan.clearance_nm - 500_000.).abs() <= 1.);
            for (i, lead) in plan.leads.iter().enumerate() {
                let touch = if i == 0 { lead.end } else { lead.start };
                let radial = ((touch.x_nm - hole.center.x_nm) as f64, (touch.y_nm - hole.center.y_nm) as f64);
                let delta = ((lead.end.x_nm - lead.start.x_nm) as f64, (lead.end.y_nm - lead.start.y_nm) as f64);
                assert!((radial.0 * delta.0 + radial.1 * delta.1).abs() / delta.0.hypot(delta.1) <= 2.);
                let cross = radial.0 * delta.1 - radial.1 * delta.0;
                assert_eq!(cross > 0., clockwise);
            }
        }
    }
    let graphic = circles(view).into_iter().find(|c| !c.physical_hole).unwrap();
    let spec = Spec {
        from: point(30 * MM, 20 * MM),
        to: point(40 * MM, 20 * MM),
        clearance_nm: 500_000,
        inside: true,
        clockwise: true,
        layer,
        width_nm: 250_000,
    };
    let inner = plan(&graphic, &spec).unwrap();
    assert!((inner.radius_nm - 2_375_000.).abs() <= 1.);
    assert!(plan(&hole, &spec).is_err());
}

/// The compound path previews without authored changes, commits once, and survives history
/// and the production codec. Atomic cancellation/staleness covers the same worker as arcs.
#[test]
fn circular_guide_command_atomicity_history_and_staleness() {
    let mut s = fixture::session().unwrap();
    let mut req = request(&s);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    req["dry_run"] = json!(true);
    let preview = s.execute(ROUTE_GUIDE, &req).unwrap();
    assert_eq!(preview["guide_route"]["tracks"].as_array().unwrap().len(), 2);
    assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap());
    req["dry_run"] = json!(false);
    s.execute(ROUTE_GUIDE, &req).unwrap();
    let after = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(encode_documents(decode_documents(&after).unwrap()).unwrap(), after);
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap());
    s.apply("edit.redo", &json!({})).unwrap();
    assert_eq!(after, encode_documents(s.snapshot().unwrap()).unwrap());
    let graphic = circles(s.project().unwrap().boards().next().unwrap()).into_iter().find(|c| !c.physical_hole).unwrap();
    let mut next = req.clone();
    next["guide"] = json!(graphic.address);
    next["from"] = json!(point(30 * MM, 20 * MM));
    next["to"] = json!(point(40 * MM, 20 * MM));
    next["expected_revision"] = json!(s.revision());
    next["dry_run"] = json!(true);
    s.apply(ROUTE_GUIDE, &next).unwrap();
    assert_eq!(after, encode_documents(s.snapshot().unwrap()).unwrap());
    let mut stale = fixture::session().unwrap();
    let req = request(&stale);
    let mut job = stale.prepare_copper_edit(ROUTE_GUIDE, &req).unwrap();
    while !job.step(32) {}
    let edit = job.take_result().unwrap().unwrap();
    stale.apply("project.rename", &json!({"name":"Changed guide source"})).unwrap();
    assert!(stale.commit_copper_edit(edit).is_err());
    assert!(stale.execute(ROUTE_GUIDE, &req).is_err());
    let mut canceled = stale.prepare_copper_edit(ROUTE_GUIDE, &request(&stale)).unwrap();
    canceled.cancellation().store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(canceled.step(1));
    assert!(canceled.take_result().unwrap().is_none());
}

/// A lead or mid-sweep obstacle, impossible side and unknown guide all refuse without edits.
#[test]
fn circular_guide_refuses_obstacles_and_invalid_sources() {
    let mut s = fixture::session().unwrap();
    let req = request(&s);
    s.apply(crate::ADD_VIA, &json!({"at":point(20*MM,16_375_000),"expected_revision":s.revision()})).unwrap();
    let mut current = req.clone();
    current["expected_revision"] = json!(s.revision());
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    assert!(s.execute(ROUTE_GUIDE, &current).is_err());
    assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap());
    let mut clear = fixture::session().unwrap();
    let known_good = request(&clear);
    let mut preview = known_good.clone();
    preview["dry_run"] = json!(true);
    clear.execute(ROUTE_GUIDE, &preview).unwrap();
    let mut inside = known_good.clone();
    inside["inside"] = json!(true);
    assert!(clear.execute(ROUTE_GUIDE, &inside).unwrap_err().to_string().contains("physical hole"));
    let mut invalid = known_good;
    invalid["guide"]["index"] = json!(254);
    assert!(clear.execute(ROUTE_GUIDE, &invalid).unwrap_err().to_string().contains("unavailable"));
}

/// Source pose is resolved analytically after rotation and bottom mirroring, not from paths.
#[test]
fn circular_guide_resolves_transformed_sources() {
    let mut s = fixture::session().unwrap();
    let id = s.project().unwrap().boards().next().unwrap().footprint_ids().next().unwrap();
    let original = circles(s.project().unwrap().boards().next().unwrap()).remove(0);
    s.apply(crate::SET_FOOTPRINT_TRANSFORM, &json!({"footprint":id,"rotation":90,"side":"back","x_nm":0,"y_nm":0,"expected_revision":s.revision()}))
        .unwrap();
    let transformed = resolve(s.project().unwrap().boards().next().unwrap(), &original.address).unwrap();
    assert_eq!(transformed.center, point(20 * MM, 20 * MM)); // mirror X then counterclockwise screen rotation
    assert_eq!(transformed.radius_nm, original.radius_nm);
}

/// A connected arc inherits the pickup's minimum width, even though only its entry lead
/// physically touches the pad that carries the class assignment.
#[test]
fn circular_guide_inherits_endpoint_class_for_the_whole_route() {
    use crate::nets::{Anchor, AnchorKind, ClassTarget};
    let mut s = fixture::session().unwrap();
    let original = s.project().unwrap().symbols().first().unwrap().id();
    s.apply(crate::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":50_000_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let other = s.project().unwrap().symbols().last().unwrap().id();
    s.apply(
        crate::CONNECT_PINS,
        &json!({"from":{"symbol":original,"terminal":"1"},"to":{"symbol":other,"terminal":"1"},"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(
        crate::PLACE_FOOTPRINT,
        &json!({"symbol":other,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},
        "x_nm":50_000_000,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(crate::board::update::INITIALIZE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();
    s.apply(crate::net_classes::CREATE, &json!({"name":"Wide","rules":{"min_track_width_nm":400_000},"expected_revision":s.revision()})).unwrap();
    let project = s.project().unwrap();
    let class = project.net_classes().definitions.last().unwrap().id;
    let anchor = Anchor {
        kind: AnchorKind::Terminal,
        project: project.id,
        scope: project.net_scope(),
        occurrence: Uuid::nil(),
        object: *project.components.keys().next().unwrap(),
        terminal: "1".into(),
    };
    s.apply(crate::nets::SET_CLASSES, &json!({"target":ClassTarget::Derived{anchor},"classes":[class],"expected_revision":s.revision()})).unwrap();
    let mut req = request(&s);
    let from = s
        .project()
        .unwrap()
        .boards()
        .next()
        .unwrap()
        .footprint(req["guide"]["footprint"].as_str().unwrap())
        .unwrap()
        .pads
        .iter()
        .find(|p| p.number == "1")
        .unwrap()
        .center;
    req["from"] = json!(from);
    let view = s.project().unwrap().boards().next().unwrap();
    let query = s.clearance_query_with_rules(view.target, &json!({})).unwrap();
    let layer = serde_json::from_value(req["layer"].clone()).unwrap();
    let policy = query.probe(&super::super::geometry::Contour::capsule(from, from, 0.), &[layer], None).unwrap().probe_rules.unwrap();
    assert!(policy.track_width(Some(250_000)).is_err(), "fixture must bind the class to accepted board copper");
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let error = s.execute(ROUTE_GUIDE, &req).unwrap_err().to_string();
    assert!(error.contains("width") || error.contains("Width"), "{error}");
    assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap());
    req["prefix"] = json!({"layer":req["layer"],"width_nm":400_000,"points":[point(from.x_nm,from.y_nm-1_000_000),from]});
    let error = s.execute(ROUTE_GUIDE, &req).unwrap_err().to_string();
    assert!(error.to_lowercase().contains("width"), "{error}");
    assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap());
}

/// Contact authority belongs to the operand attached to a picked endpoint. An entry track
/// cannot authorize a second incidental connection to that object in the middle arc.
#[test]
fn circular_guide_refuses_mid_arc_rejoin_to_the_pickup_track() {
    let mut s = fixture::session().unwrap();
    let req = request(&s);
    s.apply(
        crate::ADD_TRACKS,
        &json!({"layer":req["layer"],"width_nm":250_000,
        "points":[point(10*MM,20*MM),point(30*MM,12_750_000)],"expected_revision":s.revision()}),
    )
    .unwrap();
    let mut current = request(&s);
    current["dry_run"] = json!(true);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let error = s.execute(ROUTE_GUIDE, &current).unwrap_err().to_string();
    assert!(error.contains("blocked"), "{error}");
    assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap());
}

/// The same native demo supports both the physical hole and a true curved board perimeter,
/// with the offset forced toward material and the entire compound route edge-checked.
#[test]
fn circular_board_and_hole_share_a_validated_demo() {
    let mut s = fixture::demo().unwrap();
    let mut req = request(&s);
    let view = s.project().unwrap().boards().next().unwrap();
    assert_eq!(view.footprints().count(), 0, "demo guides must not be attached to a dummy resistor");
    let guides = circles(view);
    assert_eq!(guides.len(), 3);
    assert!(guides.iter().all(|c| matches!(c.address, Address::Drawing { .. })));
    assert_eq!(guides.iter().filter(|c| c.physical_hole).count(), 1);
    let outer = guides.into_iter().find(|c| c.material_inside == Some(true)).unwrap();
    assert_eq!(outer.material_inside, Some(true));
    req["guide"] = json!(outer.address);
    req["from"] = json!(point(-7_500_000, 14_000_000));
    req["to"] = json!(point(22_000_000, -15_500_000));
    req["inside"] = json!(true);
    req["dry_run"] = json!(true);
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let preview = s.execute(ROUTE_GUIDE, &req).unwrap();
    assert!((preview["guide_route"]["radius_nm"].as_f64().unwrap() - 29_375_000.).abs() <= 1.);
    assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap());
    req["dry_run"] = json!(false);
    s.execute(ROUTE_GUIDE, &req).unwrap();
    let after = encode_documents(s.snapshot().unwrap()).unwrap();
    assert_eq!(after, encode_documents(decode_documents(&after).unwrap()).unwrap());
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap());
    let mut hole = request(&s);
    hole["dry_run"] = json!(true);
    s.execute(ROUTE_GUIDE, &hole).unwrap();
}

/// A free pointer controls the angular endpoint without introducing an exit lead, even
/// inside the offset circle. Moving radially must not change the authored sweep.
#[test]
fn circular_guide_pointer_follows_angle_without_a_tail() {
    let s = fixture::session().unwrap();
    let view = s.project().unwrap().boards().next().unwrap();
    let circle = circles(view).into_iter().find(|c| c.physical_hole).unwrap();
    let mut spec = Spec {
        from: point(10 * MM, 20 * MM),
        to: point(30 * MM, 20 * MM),
        clearance_nm: 500_000,
        inside: false,
        clockwise: true,
        layer: view.tracks().first().map(|t| t.layer).unwrap_or(Uuid::from_u128(1)),
        width_nm: 250_000,
    };
    let a = pointer_endpoint(&circle, &spec, point(20 * MM, 19 * MM)).unwrap();
    let b = pointer_endpoint(&circle, &spec, point(20 * MM, 5 * MM)).unwrap();
    assert_eq!(a, b);
    assert_eq!(a, point(20 * MM, 16_375_000));
    spec.to = a;
    let plan = plan_best(&circle, &spec).unwrap();
    assert_eq!(plan.arc.end, a);
    assert_eq!(plan.leads.len(), 1);
    assert!(pointer_endpoint(&circle, &spec, circle.center).is_err());
}

/// A clicked straight prefix and an offset-preserving arc are one atomic candidate, not
/// two published edits. The ordinary replacement validator checks every changed operand.
#[test]
fn circular_offset_prefix_is_atomic_and_rejects_crossings() {
    for blocked in [false, true] {
        let mut s = fixture::demo().unwrap();
        let mut req = request(&s);
        if blocked {
            s.apply(
                crate::ADD_TRACKS,
                &json!({"layer":req["layer"],"width_nm":250_000,"points":[point(2*MM,6*MM),point(2*MM,10*MM)],"expected_revision":s.revision()}),
            )
            .unwrap();
            req["expected_revision"] = json!(s.revision());
        }
        let view = s.project().unwrap().boards().next().unwrap();
        let circle = circles(view).into_iter().find(|c| c.material_inside == Some(true)).unwrap();
        let head = point(4 * MM, 8 * MM);
        let radius = ((head.x_nm - circle.center.x_nm) as f64).hypot((head.y_nm - circle.center.y_nm) as f64);
        let clearance = (circle.radius_nm - radius - 125_000.).round() as i64;
        let spec = Spec {
            from: head,
            to: head,
            clearance_nm: clearance,
            inside: true,
            clockwise: true,
            layer: serde_json::from_value(req["layer"].clone()).unwrap(),
            width_nm: 250_000,
        };
        req["guide"] = json!(circle.address);
        req["inside"] = json!(true);
        req["from"] = json!(head);
        req["to"] = json!(pointer_endpoint(&circle, &spec, point(12 * MM, -6 * MM)).unwrap());
        req["clearance_nm"] = json!(clearance);
        req["prefix"] = json!({"layer":req["layer"].as_str().unwrap().to_uppercase(),"width_nm":250_000,"points":[point(0,8*MM),head]});
        let before = encode_documents(s.snapshot().unwrap()).unwrap();
        req["dry_run"] = json!(true);
        let result = s.execute(ROUTE_GUIDE, &req);
        assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap());
        if blocked {
            assert!(result.is_err(), "a new prefix must not silently join unrelated copper");
            continue;
        }
        let report = result.unwrap();
        let mut narrow = req.clone();
        narrow["width_nm"] = json!(50_000);
        narrow["clearance_nm"] = json!(clearance + 100_000);
        let error = s.execute(ROUTE_GUIDE, &narrow).unwrap_err().to_string();
        assert!(error.to_lowercase().contains("width"), "{error}");
        assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap());
        assert_eq!(report["guide_route"]["arc"]["start"], json!(head));
        assert_eq!(report["guide_route"]["tracks"].as_array().unwrap().len(), 0);
        req["dry_run"] = json!(false);
        s.execute(ROUTE_GUIDE, &req).unwrap();
        let view = s.project().unwrap().boards().next().unwrap();
        assert_eq!(view.arc_tracks().len(), 1);
        assert_eq!(view.tracks().len(), 5);
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap());
        // The fixed bend preceding automatic follow uses the selected radius in the same edit.
        req["expected_revision"] = json!(s.revision());
        req["prefix"]["points"] = json!([point(0, 6 * MM), point(0, 8 * MM), head]);
        req["prefix"]["corner_radius_nm"] = json!(MM / 2);
        s.execute(ROUTE_GUIDE, &req).unwrap();
        assert_eq!(s.project().unwrap().boards().next().unwrap().arc_tracks().len(), 2);
        s.apply("edit.undo", &json!({})).unwrap();
        assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap());
    }
}

/// Adding an arc must not prevent ordinary straight-track and via edits from using their
/// shared mixed-copper contacts and class validation. The arc record stays byte-for-byte.
#[test]
fn circular_copper_allows_ordinary_track_and_via_edits() {
    let mut s = fixture::session().unwrap();
    let req = request(&s);
    let layer = req["layer"].clone();
    s.execute(ROUTE_GUIDE, &req).unwrap();
    let arcs = s.project().unwrap().boards().next().unwrap().arc_tracks().to_vec();
    let add = s
        .execute(
            crate::ADD_TRACKS,
            &json!({"layer":layer,"width_nm":250_000,"points":[point(10*MM,5*MM),point(12*MM,5*MM)],"expected_revision":s.revision()}),
        )
        .unwrap();
    let track = add["track_ids"][0].clone();
    for (command, mut params) in
        [(crate::MOVE_TRACKS, json!({"tracks":[track],"dx_nm":0,"dy_nm":MM})), (crate::SET_TRACK_WIDTH, json!({"tracks":[track],"width_nm":300_000}))]
    {
        params["expected_revision"] = json!(s.revision());
        s.execute(command, &params).unwrap();
    }
    let via = s
        .execute(crate::ADD_VIA, &json!({"at":point(15*MM,5*MM),"via_diameter_nm":600_000,"via_drill_nm":300_000,"expected_revision":s.revision()}))
        .unwrap();
    s.execute(
        crate::SET_VIA_SIZE,
        &json!({"vias":[via["via_id"]],"via_diameter_nm":800_000,"via_drill_nm":400_000,"expected_revision":s.revision()}),
    )
    .unwrap();
    s.execute(crate::DELETE_TRACKS, &json!({"tracks":[track],"expected_revision":s.revision()})).unwrap();
    assert_eq!(s.project().unwrap().boards().next().unwrap().arc_tracks(), arcs.as_slice());
}

/// A compound route starting in free space inherits its explicit landing's accepted net,
/// without treating an unrelated contact along the middle of the prefix as authorized.
#[test]
fn circular_prefix_can_land_on_accepted_pad_copper() {
    let mut s = fixture::session().unwrap();
    let original = s.project().unwrap().symbols().first().unwrap().id();
    s.apply(crate::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":50_000_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let other = s.project().unwrap().symbols().last().unwrap().id();
    s.apply(
        crate::CONNECT_PINS,
        &json!({"from":{"symbol":original,"terminal":"1"},"to":{"symbol":other,"terminal":"1"},"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(
        crate::PLACE_FOOTPRINT,
        &json!({"symbol":other,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":50_000_000,"y_nm":0,"expected_revision":s.revision()}),
    )
    .unwrap();
    s.apply(crate::board::update::INITIALIZE_BASELINE, &json!({"expected_revision":s.revision()})).unwrap();
    let mut req = request(&s);
    let view = s.project().unwrap().boards().next().unwrap();
    let landing = view.footprint(req["guide"]["footprint"].as_str().unwrap()).unwrap().pads.iter().find(|p| p.number == "1").unwrap().center;
    let query = s.clearance_query_with_rules(view.target, &json!({})).unwrap();
    let contact = super::super::geometry::Contour::capsule(landing, landing, 0.);
    assert!(query.objects().iter().any(|o| !o.intended_nets.is_empty() && o.contour.touches(&contact)));
    req["from"] = json!(point(4 * MM, 8 * MM));
    req["to"] = json!(landing);
    req["clearance_nm"] = json!(16_875_000);
    req["prefix"] = json!({"layer":req["layer"],"width_nm":250_000,"points":[point(0,8*MM),point(4*MM,8*MM)]});
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    // The opposite exit posture physically crosses pin 2 before reaching pin 1.
    // Keep that refusal, then use the clear tangent posture to test explicit landing intent.
    req["clockwise"] = json!(false);
    assert!(s.execute(ROUTE_GUIDE, &req).is_err());
    assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap());
    req["clockwise"] = json!(true);
    s.execute(ROUTE_GUIDE, &req).unwrap();
    s.apply("edit.undo", &json!({})).unwrap();
    assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap());
}

/// Clockwise wins symmetric tangent ties regardless of the incoming posture preference.
#[test]
fn circular_guide_ties_and_native_pickup_rounding() {
    let circle = Circle {
        board: crate::board::view::BoardTarget { project: Uuid::nil(), board: Uuid::nil() },
        address: Address::Drawing { drawing: Uuid::nil() },
        center: point(0, 0),
        radius_nm: 3_000_000.,
        physical_hole: false,
        material_inside: None,
        label: String::new(),
        layer: None,
    };
    let mut spec = Spec {
        from: point(-6 * MM, 0),
        to: point(6 * MM, 0),
        clearance_nm: 500_000,
        inside: false,
        clockwise: false,
        layer: Uuid::from_u128(1),
        width_nm: 250_000,
    };
    assert_eq!(plan_best(&circle, &spec).unwrap().arc.direction, super::super::arc::Direction::Clockwise);
    spec.clockwise = true;
    assert_eq!(plan_best(&circle, &spec).unwrap().arc.direction, super::super::arc::Direction::Clockwise);
    spec.from = point(0, 0);
    assert_eq!(pointer_pickup(&circle, &spec, point(MM, 0)).unwrap(), point(3_625_000, 0));
    spec.from = point(3_625_001, 0);
    spec.to = pointer_endpoint(&circle, &spec, point(MM, MM)).unwrap();
    let plan = plan(&circle, &spec).unwrap();
    assert_eq!(plan.arc.start, spec.from);
    assert_eq!(plan.arc.end, spec.to);
}

/// Boundary intersections can miss four radial samples; outline topology is authoritative.
#[test]
fn circular_guide_excludes_intersecting_outline_drawings() {
    let mut s = crate::Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    let v = s.project().unwrap().boards().next().unwrap();
    let layer = v.layers().into_iter().find(|l| l.purpose == super::super::setup::LayerPurpose::Outline).unwrap().id;
    for (center, radius) in [(point(0, 0), 10 * MM), (point(7 * MM, 7 * MM), 2 * MM)] {
        s.apply(
            super::super::drawing::ADD_DRAWING,
            &json!({"layer":layer,"closed":true,"stroke_nm":100_000,"expected_revision":s.revision(),
        "points":[point(center.x_nm-radius,center.y_nm),point(center.x_nm+radius,center.y_nm)],
        "arcs":[{"edge":0,"center":center,"direction":"clockwise"},{"edge":1,"center":center,"direction":"clockwise"}]}),
        )
        .unwrap();
    }
    let v = s.project().unwrap().boards().next().unwrap();
    assert!(circles(v).is_empty());
    for d in v.drawings() {
        assert!(resolve(v, &Address::Drawing { drawing: d.id }).is_err());
    }
}

/// Automatic free endpoints retain the shorter counterclockwise posture even when native
/// tangent rounding gives the two starts different radii.
#[test]
fn circular_pointer_projects_each_automatic_posture_independently() {
    let s = fixture::session().unwrap();
    let req = request(&s);
    let mut circle = circles(s.project().unwrap().boards().next().unwrap()).into_iter().find(|c| c.physical_hole).unwrap();
    circle.center = point(0, 0);
    circle.radius_nm = 3_000_000.;
    circle.physical_hole = false;
    circle.material_inside = None;
    let spec = Spec {
        from: point(8_958_954, 1_857_543),
        to: point(0, 0),
        clearance_nm: 500_000,
        inside: false,
        clockwise: true,
        layer: serde_json::from_value(req["layer"].clone()).unwrap(),
        width_nm: 250_000,
    };
    let (chosen, arc) = plan_pointer(&circle, &spec, point(4 * MM, 2 * MM), true).unwrap();
    assert!(!chosen.clockwise);
    assert_eq!(chosen.to, pointer_endpoint(&circle, &chosen, point(4 * MM, 2 * MM)).unwrap());
    assert_eq!(arc.arc.end, plan(&circle, &chosen).unwrap().arc.end);
    // Exact/snapped destinations remain unchanged by the ordinary best-plan API.
    let original = point(-10 * MM, -4 * MM);
    let exact = Spec { to: original, ..spec };
    assert!(plan_best(&circle, &exact).unwrap().leads.iter().any(|t| t.end == original));
}

/// A prefix touching a stationary island cannot grant its arc permission to rejoin that
/// island mid-sweep. The same request without the incidental source stroke remains placeable.
#[test]
fn circular_prefix_does_not_authorize_mid_sweep_rejoins() {
    for variant in 0..3 {
        let blocked = variant != 0;
        let mut s = crate::Session::default();
        s.apply("project.new", &json!({"create_board":true})).unwrap();
        s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
        let view = s.project().unwrap().boards().next().unwrap();
        let target = view.target;
        let layer = view.layers().into_iter().find(|l| l.purpose == super::super::setup::LayerPurpose::Copper).unwrap().id;
        let silk = view.layers().into_iter().find(|l| l.purpose == super::super::setup::LayerPurpose::Silkscreen).unwrap().id;
        s.apply(super::super::drawing::ADD_DRAWING,&json!({"board":target.board,"layer":silk,"closed":true,"stroke_nm":100_000,"points":[point(-3*MM,0),point(3*MM,0)],"arcs":[{"edge":0,"center":point(0,0),"direction":"clockwise"},{"edge":1,"center":point(0,0),"direction":"clockwise"}],"expected_revision":s.revision()})).unwrap();
        let circle = circles(s.project().unwrap().board_view(target).unwrap()).remove(0);
        let radius = 3_625_000;
        let source_y = radius + if variant == 2 { 250_000 } else { 0 };
        if variant == 2 {
            let rules = crate::board::rules::Values { clearance_nm: 0, ..Default::default() };
            s.apply(crate::SET_RULES, &json!({"board":target.board,"rules":rules,"expected_revision":s.revision()})).unwrap();
        }
        if blocked {
            s.apply(
                crate::ADD_TRACKS,
                &json!({"layer":layer,"width_nm":250_000,"points":[point(-5*MM,source_y),point(5*MM,source_y)],"expected_revision":s.revision()}),
            )
            .unwrap();
        }
        let params = json!({"board":target.board,"guide":circle.address,"layer":layer,"from":point(radius,0),"to":point(-radius,0),"width_nm":250_000,"clearance_nm":500_000,"clockwise":true,"prefix":{"layer":layer,"width_nm":250_000,"points":[point(radius,source_y),point(radius,0)]},"expected_revision":s.revision()});
        let before = encode_documents(s.snapshot().unwrap()).unwrap();
        let result = s.execute(ROUTE_GUIDE, &params);
        if blocked {
            assert!(result.is_err(), "mid-sweep join must refuse");
            assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap());
        } else {
            result.unwrap();
            s.apply("edit.undo", &json!({})).unwrap();
            assert_eq!(before, encode_documents(s.snapshot().unwrap()).unwrap());
        }
    }
}

#[test]
fn fractional_drawing_radius_is_not_displayed_as_the_allowed_minimum() {
    let mut s = crate::Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    s.apply(crate::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()})).unwrap();
    let view = s.project().unwrap().boards().next().unwrap();
    let target = view.target;
    let silk = view.layers().into_iter().find(|l| l.purpose == super::super::setup::LayerPurpose::Silkscreen).unwrap().id;
    s.apply(
        super::super::drawing::ADD_DRAWING,
        &json!({
            "board":target.board, "layer":silk, "closed":true, "stroke_nm":100_000,
            "points":[point(-399_999,-894),point(399_999,894)],
            "arcs":[{"edge":0,"center":point(0,0),"direction":"clockwise"},{"edge":1,"center":point(0,0),"direction":"clockwise"}],
            "expected_revision":s.revision()
        }),
    )
    .unwrap();
    let circle = circles(s.project().unwrap().board_view(target).unwrap()).remove(0);
    let spec = Spec {
        from: point(200_000, 0),
        to: point(-200_000, 0),
        clearance_nm: 0,
        inside: true,
        clockwise: true,
        layer: Uuid::nil(),
        width_nm: 400_000,
    };
    let error = pointer_pickup(&circle, &spec, spec.to).unwrap_err();
    let radius = circle.radius_nm - 200_000.;
    assert!((199_999.99..200_000.).contains(&radius));
    assert!(error.to_string().contains(&format!("centerline radius {radius} nm")), "{error}");
    assert!(error.to_string().contains("at least 200000 nm"), "{error}");
}

/// An inside guide offset whose centerline radius drops below half the track width returns
/// a blocked refusal naming width, radius and minimum radius across command and pointer paths.
#[test]
fn circular_guide_blocks_radius_smaller_than_half_width() {
    let mut s = fixture::session().unwrap();
    let view = s.project().unwrap().boards().next().unwrap();
    let board = view.target.board;
    let graphic = circles(view).into_iter().find(|c| !c.physical_hole).unwrap();
    let layer = view
        .layers()
        .into_iter()
        .find(|l| l.purpose == super::super::setup::LayerPurpose::Copper && l.side == Some(super::super::setup::Side::Front))
        .unwrap()
        .id;
    let before = encode_documents(s.snapshot().unwrap()).unwrap();
    let revision = s.revision();
    // Graphic radius is 3_000_000 nm: inside with width=400_000 and clearance=2_650_000 gives radius=150_000 (< 200_000).
    let tight_clearance = (graphic.radius_nm as i64) - 200_000 - 150_000;
    for dry_run in [true, false] {
        for clockwise in [None, Some(true), Some(false)] {
            let mut req = json!({
                "board": board,
                "expected_revision": revision,
                "guide": graphic.address,
                "layer": layer,
                "from": point(30 * MM, 20 * MM),
                "to": point(40 * MM, 20 * MM),
                "clearance_nm": tight_clearance,
                "width_nm": 400_000,
                "inside": true,
                "dry_run": dry_run,
            });
            if let Some(cw) = clockwise {
                req["clockwise"] = json!(cw);
            }
            let error = s.execute(ROUTE_GUIDE, &req).unwrap_err();
            assert_eq!(error.code(), crate::error_codes::ErrorCode::InvalidParams);
            assert!(matches!(error, CommandError::RadiusTooSmall { .. }), "{error:?}");
            let message = error.to_string();
            assert!(message.contains("blocked"), "{message}");
            assert!(message.contains("400000"), "{message}");
            assert!(message.contains("150000"), "{message}");
            assert!(message.contains("200000"), "{message}");
            assert_eq!(
                error.details(),
                json!({
                    "reason": "radius_too_small",
                    "width_nm": 400_000,
                    "radius_nm": 150_000,
                    "min_radius_nm": 200_000,
                })
            );
            assert_eq!(s.revision(), revision);
            assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
        }
    }
    // Pointer pickup, pointer endpoint and plan_pointer enforce the exact same refusal.
    let tight_spec = Spec {
        from: point(30 * MM, 20 * MM),
        to: point(40 * MM, 20 * MM),
        clearance_nm: tight_clearance,
        inside: true,
        clockwise: true,
        layer,
        width_nm: 400_000,
    };
    for error in [
        pointer_pickup(&graphic, &tight_spec, point(40 * MM, 20 * MM)).unwrap_err(),
        pointer_endpoint(&graphic, &tight_spec, point(40 * MM, 20 * MM)).unwrap_err(),
        plan_pointer(&graphic, &tight_spec, point(40 * MM, 20 * MM), true).unwrap_err(),
    ] {
        assert!(matches!(error, CommandError::RadiusTooSmall { .. }), "{error:?}");
        assert_eq!(error.details()["reason"], json!("radius_too_small"));
    }
    // Odd width (250_001 nm): centerline radius 124_999.5 nm is blocked; 125_000.5 nm succeeds.
    let odd_blocked = Spec {
        from: point(30 * MM, 20 * MM),
        to: point(40 * MM, 20 * MM),
        clearance_nm: (graphic.radius_nm as i64) - 250_000,
        inside: true,
        clockwise: true,
        layer,
        width_nm: 250_001,
    };
    let odd_error = plan(&graphic, &odd_blocked).unwrap_err();
    assert!(matches!(odd_error, CommandError::RadiusTooSmall { .. }), "{odd_error:?}");
    assert_eq!(odd_error.details()["width_nm"], json!(250_001));
    assert_eq!(odd_error.details()["radius_nm"], json!(124_999.5));
    assert_eq!(odd_error.details()["min_radius_nm"], json!(125_000.5));
    // One nanometre of clearance moves the nominal centerline by one nanometre.
    // Keep endpoints within native tolerance even for the half-nanometre cases.
    for width_nm in [400_000, 250_001] {
        for delta in [-1, 0, 1] {
            let r = width_nm / 2 + delta;
            let spec = Spec {
                from: point(graphic.center.x_nm + r, graphic.center.y_nm),
                to: point(graphic.center.x_nm - r, graphic.center.y_nm),
                clearance_nm: graphic.radius_nm as i64 - width_nm - delta,
                width_nm,
                ..tight_spec
            };
            let pickup = pointer_pickup(&graphic, &spec, spec.from);
            let result = plan(&graphic, &spec);
            if delta < 0 {
                let error = result.unwrap_err();
                assert!(matches!(error, CommandError::RadiusTooSmall { .. }));
                assert_eq!(pickup.unwrap_err().details(), error.details());
                assert_eq!(error.details()["radius_nm"].as_f64(), Some(width_nm as f64 / 2. - 1.));
            } else {
                pickup.unwrap();
                let arc = result.unwrap().arc;
                assert_eq!((arc.start, arc.end), (spec.from, spec.to));
            }
        }
    }
}
