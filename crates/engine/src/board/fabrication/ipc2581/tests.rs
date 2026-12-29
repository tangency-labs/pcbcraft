use super::*;
use crate::board::fabrication::tests::{build_footprint_fixture, footprint_fixture, round_trip_fixture};
use roxmltree::{Document, Node};

/// Run the command and return its report.
fn export(session: &mut Session) -> Value {
    session.execute(EXPORT_IPC2581, &json!({})).unwrap()["ipc2581"].clone()
}

/// The written XML.
fn text(report: &Value) -> &str {
    report["files"][0]["contents"].as_str().unwrap()
}

/// Every element with this tag, in document order.
fn all<'a, 'i>(document: &'a Document<'i>, tag: &'static str) -> Vec<Node<'a, 'i>> {
    document.descendants().filter(|node| node.has_tag_name((NAMESPACE, tag))).collect()
}

/// The first child with this tag.
fn child<'a, 'i>(node: Node<'a, 'i>, tag: &str) -> Node<'a, 'i> {
    node.children().find(|child| child.tag_name().name() == tag).unwrap_or_else(|| panic!("{} has no {tag}", node.tag_name().name()))
}

/// The function of the layer a drawn shape is on.
fn function<'a>(document: &'a Document<'_>, node: Node<'_, '_>) -> &'a str {
    let feature = node.ancestors().find(|node| node.has_tag_name((NAMESPACE, "LayerFeature"))).unwrap();
    let layer = all(document, "Layer").into_iter().find(|layer| layer.attribute("name") == feature.attribute("layerRef")).unwrap();
    layer.attribute("layerFunction").unwrap()
}

/// A millimetre attribute.
fn number(node: Node<'_, '_>, name: &str) -> f64 {
    node.attribute(name).unwrap().parse().unwrap()
}

/// Every reference names an object the file defines, and every name is defined once.
fn check_references(document: &Document<'_>) {
    let names = |tags: &[&'static str], attribute: &str| {
        let mut found = BTreeSet::new();
        for tag in tags {
            for node in all(document, tag) {
                let name = node.attribute(attribute).unwrap();
                assert!(!name.is_empty() && !name.contains(':'), "{tag} {name:?}");
                assert!(found.insert(name.to_owned()), "{tag} {name:?} is defined twice");
            }
        }
        found
    };
    let check = |tags: &[&'static str], attribute: &str, known: &BTreeSet<String>| {
        for node in tags.iter().flat_map(|tag| all(document, tag)) {
            if let Some(name) = node.attribute(attribute) {
                assert!(known.contains(name), "{} refers to {attribute} {name:?}", node.tag_name().name());
            }
        }
    };
    let layers = names(&["Layer"], "name");
    check(&["LayerRef"], "name", &layers);
    check(&["LayerFeature", "Component", "RefDes"], "layerRef", &layers);
    check(&["StackupLayer"], "layerOrGroupRef", &layers);
    check(&["Span"], "fromLayer", &layers);
    check(&["Span"], "toLayer", &layers);
    let parts = names(&["RefDes"], "name");
    check(&["Component"], "refDes", &parts);
    check(&["PinRef"], "componentRef", &parts);
    let packages = names(&["Package"], "name");
    check(&["Component", "RefDes"], "packageRef", &packages);
    check(&["SpecRef"], "id", &names(&["Spec"], "name"));
    check(&["BomRef"], "name", &names(&["Bom"], "name"));
    check(&["StepRef"], "name", &names(&["Step"], "name"));
    let nets = names(&["LogicalNet"], "name");
    let pins = all(document, "Pad").into_iter().filter(|pad| pad.children().any(|child| child.has_tag_name((NAMESPACE, "PinRef"))));
    for pad in pins {
        if let Some(net) = pad.parent().and_then(|set| set.attribute("net")) {
            assert!(nets.contains(net), "pad on net {net:?}");
        }
    }
    names(&["BomItem"], "OEMDesignNumberRef");
    let listed: BTreeMap<_, _> = all(document, "RefDes")
        .into_iter()
        .map(|part| (part.attribute("name").unwrap(), part.parent().unwrap().attribute("OEMDesignNumberRef").unwrap()))
        .collect();
    for component in all(document, "Component") {
        let reference = component.attribute("refDes").unwrap();
        assert_eq!(component.attribute("part"), listed.get(reference).copied(), "{reference}");
    }
}

/// Turning each package pin by its component's rotation, mirroring bottom parts and moving it to
/// the component's location lands on the pad drawn for that pin, on both sides of the board.
#[test]
fn package_pins_land_on_the_drawn_pads() {
    let mut s = round_trip_fixture().unwrap();
    let report = export(&mut s);
    let document = Document::parse(text(&report)).unwrap();
    check_references(&document);
    let mut drawn = BTreeMap::new();
    for pad in all(&document, "Pad") {
        let Some(pin) = pad.children().find(|child| child.has_tag_name((NAMESPACE, "PinRef"))) else { continue };
        let at = child(pad, "Location");
        let surface = pad.ancestors().find(|node| node.has_tag_name((NAMESPACE, "LayerFeature"))).unwrap().attribute("layerRef").unwrap();
        drawn.insert((pin.attribute("componentRef").unwrap(), pin.attribute("pin").unwrap()), (surface, number(at, "x"), number(at, "y")));
    }
    let components = all(&document, "Component");
    assert_eq!(components.len(), 3);
    let mut mirrored = 0;
    for component in components {
        let transform = component.children().find(|child| child.has_tag_name((NAMESPACE, "Xform")));
        let rotation = transform.map_or(0., |transform| number(transform, "rotation")).to_radians();
        let mirror = transform.is_some_and(|transform| transform.attribute("mirror") == Some("true"));
        mirrored += usize::from(mirror);
        let at = child(component, "Location");
        let package = all(&document, "Package").into_iter().find(|package| package.attribute("name") == component.attribute("packageRef")).unwrap();
        let pins: Vec<_> = package.children().filter(|child| child.has_tag_name((NAMESPACE, "Pin"))).collect();
        assert_eq!(pins.len(), 2);
        for pin in pins {
            let local = child(pin, "Location");
            let (x, y) = (number(local, "x"), number(local, "y"));
            let (x, y) = (x * rotation.cos() - y * rotation.sin(), x * rotation.sin() + y * rotation.cos());
            let x = if mirror { -x } else { x };
            let key = (component.attribute("refDes").unwrap(), pin.attribute("number").unwrap());
            let (surface, px, py) = drawn[&key];
            assert_eq!(Some(surface), component.attribute("layerRef"), "{key:?}");
            assert!((number(at, "x") + x - px).hypot(number(at, "y") + y - py) < 5e-6, "{key:?}");
        }
    }
    assert_eq!(mirrored, 1);
}

/// The bill of materials marks the part that is not fitted, keeps its placement, and does not
/// count it. The same board gives the same bytes.
#[test]
fn the_bom_marks_parts_that_are_not_fitted() {
    let mut s = round_trip_fixture().unwrap();
    let report = export(&mut s);
    assert_eq!(report, export(&mut s));
    let document = Document::parse(text(&report)).unwrap();
    let populated: BTreeMap<_, _> =
        all(&document, "RefDes").into_iter().map(|part| (part.attribute("name").unwrap(), part.attribute("populate").unwrap())).collect();
    assert_eq!(populated, BTreeMap::from([("R1", "true"), ("R2", "true"), ("R3", "false")]));
    for item in all(&document, "BomItem") {
        let fitted = item.children().filter(|child| child.attribute("populate") == Some("true")).count();
        assert_eq!(item.attribute("quantity").unwrap(), fitted.to_string());
    }
    assert_eq!(all(&document, "FunctionMode")[0].attribute("mode"), Some("ASSEMBLY"));
    assert_eq!(report["counts"]["components"], 3);
}

/// Four screws share one mechanical BOM line and do not replace their owner's placement.
#[test]
fn attached_screws_have_quantity_without_a_placement() {
    let mut s = round_trip_fixture().unwrap();
    let owner = s.project().unwrap().components().next().unwrap().id();
    let edit = json!({"component":owner,"reference":"J1","bom_parts":[{"value":"M3 screw","mpn":"M3-8","quantity":4}]});
    s.execute(crate::part_instances::SET_FIELDS, &json!({"expected_revision":s.revision(),"edits":[edit]})).unwrap();
    let report = export(&mut s);
    let document = Document::parse(text(&report)).unwrap();
    check_references(&document);
    let items = all(&document, "BomItem");
    let screws = items.iter().find(|item| item.attribute("OEMDesignNumberRef") == Some("M3-8")).unwrap();
    assert_eq!(screws.attribute("quantity"), Some("4"));
    assert_eq!(screws.attribute("category"), Some("MECHANICAL"));
    assert_eq!(screws.attribute("pinCount"), None);
    assert_eq!(child(*screws, "RefDes").attribute("packageRef"), None);
    let components = all(&document, "Component");
    assert_eq!(components.len(), 3);
    assert!(components.iter().all(|component| component.attribute("part") != Some("M3-8")));
}

/// An excluded-from-board part with a BOM-only attachment that shares its reference with another
/// part is refused before writing the BOM, and exports cleanly once the duplicate is repaired.
#[test]
fn duplicate_reference_on_excluded_attachment_owner_is_refused() {
    use crate::schematic::fields::{Attributes, Metadata};
    let mut s = round_trip_fixture().unwrap();
    s.apply(crate::PLACE_RESISTOR, &json!({"x_nm":-50_800_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let added_symbol = s.project().unwrap().symbols.last().unwrap().id();
    let metadata = Metadata { attributes: Attributes { exclude_from_board: true, ..Attributes::default() }, ..Metadata::default() };
    s.apply(crate::SET_SYMBOL_FIELDS, &json!({"symbol":added_symbol,"reference":"J1","metadata":metadata,"expected_revision":s.revision()})).unwrap();
    let owner = s.project().unwrap().components().find(|part| part.reference() == "J1").unwrap().id();
    let edit = json!({"component":owner,"bom_parts":[{"value":"M3 screw","mpn":"M3-8","quantity":4}]});
    s.execute(crate::part_instances::SET_FIELDS, &json!({"expected_revision":s.revision(),"edits":[edit]})).unwrap();

    // Rewrite the excluded attachment owner's reference to collide with placed R1 on disk.
    let mut docs = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    let mut entry: Value = serde_json::from_slice(&docs[crate::persistence::ENTRY_POINT]).unwrap();
    let components = entry["components"].as_array_mut().unwrap();
    let excluded = components.iter_mut().find(|component| component["reference"] == "J1").unwrap();
    excluded["reference"] = json!("R1");
    docs.insert(crate::persistence::ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
    let loaded = crate::persistence::decode_documents(&docs).unwrap();
    let mut duplicated = Session::default();
    duplicated.open_snapshot(loaded);

    let err = duplicated.execute(EXPORT_IPC2581, &json!({})).unwrap_err();
    assert!(
        matches!(&err, CommandError::Unavailable(message) if message.contains("Duplicate references in the selected output: R1.")),
        "{err:?}"
    );

    // Repairing the duplicate unblocks IPC-2581 export and preserves the attached hardware line.
    let preview = duplicated.execute(crate::annotation::PREVIEW, &json!({"options":{"reset_duplicates":true}})).unwrap();
    let token = preview["token"].as_str().unwrap().to_owned();
    duplicated.apply(crate::annotation::APPLY, &json!({"token":token})).unwrap();
    let report = export(&mut duplicated);
    let document = Document::parse(text(&report)).unwrap();
    check_references(&document);
    let screws = all(&document, "BomItem").into_iter().find(|item| item.attribute("OEMDesignNumberRef") == Some("M3-8")).unwrap();
    assert_eq!(screws.attribute("quantity"), Some("4"));
}

/// Every placement has the ID of the BOM entry that lists its reference: for equal values in
/// different packages, for MPNs that only differ in a character the format cannot hold, and for a
/// part left out of the BOM.
#[test]
fn placements_and_the_bom_agree_on_part_ids() {
    use crate::schematic::fields::{Attributes, Field, Metadata};
    let mut s = round_trip_fixture().unwrap();
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|symbol| symbol.id()).collect();
    let mut ids = |parts: [(&str, bool); 3]| {
        for (index, (mpn, excluded)) in parts.into_iter().enumerate() {
            let mut metadata = Metadata { attributes: Attributes { exclude_from_bom: excluded, ..Attributes::default() }, ..Metadata::default() };
            if !mpn.is_empty() {
                metadata
                    .fields
                    .insert("manufacturer_part_number".into(), serde_json::from_value::<Field>(json!({"name":"MPN","value":mpn})).unwrap());
            }
            let fields = json!({"symbol":symbols[index],"reference":format!("R{}", index + 1),"value":"10k","metadata":metadata,"expected_revision":s.revision()});
            s.apply(crate::SET_SYMBOL_FIELDS, &fields).unwrap();
        }
        let report = export(&mut s);
        let document = Document::parse(text(&report)).unwrap();
        check_references(&document);
        let components = all(&document, "Component");
        let parts = ["R1", "R2", "R3"].map(|reference| {
            let component = components.iter().find(|component| component.attribute("refDes") == Some(reference)).unwrap();
            component.attribute("part").unwrap().to_owned()
        });
        let findings = report["findings"].as_array().unwrap().iter().filter(|finding| finding["object"] == "part");
        (parts, findings.map(|finding| ["name", "exported"].map(|key| finding[key].as_str().unwrap().to_owned())).collect::<Vec<_>>())
    };
    let ([first, second, third], renames) = ids([("", false), ("", false), ("", false)]);
    assert!(renames.is_empty(), "{renames:?}");
    assert_ne!(first, second, "the packages differ");
    assert_eq!(second, third);
    let ([first, second, third], renames) = ids([("AB:1", false), ("AB_1", false), ("", true)]);
    assert_eq!(renames, [["AB:1", first.as_str()], ["AB_1", second.as_str()]]);
    assert!(first != second && second != third && first != third, "{first} {second} {third}");
}

/// Parts whose different footprints share a name get a line each, with their own pin count.
#[test]
fn footprints_that_share_a_name_are_ordered_apart() {
    let mut s = round_trip_fixture().unwrap();
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|symbol| symbol.id()).collect();
    for (index, symbol) in symbols.iter().enumerate() {
        let fields = json!({"symbol":symbol,"reference":format!("R{}", index + 1),"value":"10k","metadata":crate::schematic::fields::Metadata::default(),"expected_revision":s.revision()});
        s.apply(crate::SET_SYMBOL_FIELDS, &fields).unwrap();
    }
    let board = std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(s.project.as_mut().unwrap()).board);
    for definition in board.definitions.values_mut() {
        std::sync::Arc::make_mut(definition).name = "Connector".into();
    }
    let report = export(&mut s);
    let document = Document::parse(text(&report)).unwrap();
    check_references(&document);
    let lines: Vec<_> = all(&document, "BomItem")
        .into_iter()
        .map(|item| {
            all(&document, "RefDes").into_iter().filter(|part| part.parent() == Some(item)).filter_map(|part| part.attribute("name")).collect()
        })
        .collect::<Vec<Vec<_>>>();
    assert_eq!(lines, [vec!["R1"], vec!["R2", "R3"]]);
}

/// A pin whose outer lands are left out keeps its reference on the inner lands, while a pad stated
/// as unconnected has none on any layer.
#[test]
fn inner_lands_keep_their_pin() {
    use crate::board::padstack::{CopperOverride, CopperSelector, LayerFeature, PadStack};
    let land = || (PadShape::Circle, 2_000_000, 2_000_000, 0, 0);
    let pitch = Point { x_nm: 4_000_000, y_nm: 0 };
    let at = Point { x_nm: 10_000_000, y_nm: 10_000_000 };
    // The fixture states every pad after the second as unconnected.
    let mut s = footprint_fixture(&[land(), land(), land()], (0, false), (Point { x_nm: 0, y_nm: 0 }, pitch), at, Some(0), None, &[]);
    let board = std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(s.project.as_mut().unwrap()).board);
    let definition = std::sync::Arc::make_mut(board.definitions.values_mut().next().unwrap());
    let copper = [CopperSelector::Mounting, CopperSelector::Opposite].map(|layer| CopperOverride { layer, feature: LayerFeature::Omitted });
    definition.pads[0].pad_stack = Some(Box::new(PadStack { copper: copper.into(), ..PadStack::default() }));
    let report = export(&mut s);
    let document = Document::parse(text(&report)).unwrap();
    check_references(&document);
    let pins = |number: &str| {
        let drawn = all(&document, "Pad").into_iter().filter_map(|pad| pad.children().find(|child| child.has_tag_name((NAMESPACE, "PinRef"))));
        drawn.filter(|pin| pin.attribute("pin") == Some(number)).count()
    };
    assert_eq!(["1", "2", "3"].map(pins), [2, 4, 0]);
}

/// The format only accepts an oval at least as wide as it is high: a higher pad is a contour on the
/// board and a turned oval in its package. A marked pad is reported.
#[test]
fn high_ovals_and_test_points() {
    let oval = |width_nm, height_nm| (PadShape::Oval, width_nm, height_nm, 0, 0);
    let pitch = Point { x_nm: 4_000_000, y_nm: 0 };
    let at = Point { x_nm: 10_000_000, y_nm: 10_000_000 };
    let mut s =
        footprint_fixture(&[oval(400_003, 800_001), oval(800_001, 400_003)], (0, false), (Point { x_nm: 0, y_nm: 0 }, pitch), at, None, None, &[]);
    let report = export(&mut s);
    assert!(!report["findings"].to_string().contains("\"test_points\""));
    let document = Document::parse(text(&report)).unwrap();
    let ovals = all(&document, "Oval");
    assert!(!ovals.is_empty() && ovals.iter().all(|oval| number(*oval, "width") >= number(*oval, "height")));
    let pins: Vec<_> = all(&document, "Pin").into_iter().map(|pin| child(pin, "Oval").attribute("width").unwrap()).collect();
    assert_eq!(pins, ["0.800001", "0.800001"]);
    let turned: Vec<_> = all(&document, "Pin").into_iter().map(|pin| pin.children().any(|child| child.has_tag_name((NAMESPACE, "Xform")))).collect();
    assert_eq!(turned, [true, false]);
    let board = std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(s.project.as_mut().unwrap()).board);
    let flags = crate::board::test_points::Flags { assembly: Some(crate::board::test_points::Sides::Top), fabrication: None };
    board.footprints.first_mut().unwrap().test_points.insert("1".into(), flags);
    let report = export(&mut s);
    let marked = report["findings"].as_array().unwrap().iter().find(|finding| finding["kind"] == "test_points").unwrap();
    assert_eq!(marked["count"], 1);
}

/// Pin one is the pad the footprint names, and the pad numbered 1 without one.
#[test]
fn the_authored_pin_one_is_marked() {
    let land = || (PadShape::Circle, 800_000, 800_000, 0, 0);
    let pitch = Point { x_nm: 4_000_000, y_nm: 0 };
    let at = Point { x_nm: 10_000_000, y_nm: 10_000_000 };
    let mut s = footprint_fixture(&[land(), land()], (0, false), (Point { x_nm: 0, y_nm: 0 }, pitch), at, None, None, &[]);
    let pin_one = |session: &mut Session| {
        let report = export(session);
        all(&Document::parse(text(&report)).unwrap(), "Package")[0].attribute("pinOne").unwrap().to_owned()
    };
    assert_eq!(pin_one(&mut s), "1");
    let board = std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(s.project.as_mut().unwrap()).board);
    std::sync::Arc::make_mut(board.definitions.values_mut().next().unwrap()).orientation =
        Some(crate::board::definition::Orientation { polarized: true, pin_1: Some("2".into()), zero: None });
    assert_eq!(pin_one(&mut s), "2");
}

/// A part left out of the BOM keeps its fitted state, and a BOM part without a placement whose
/// reference the format cannot hold is reported.
#[test]
fn fitting_does_not_follow_the_bom_exclusion() {
    let mut s = round_trip_fixture().unwrap();
    let symbols: Vec<_> = s.project().unwrap().symbols.iter().map(|symbol| symbol.id()).collect();
    for (index, omitted) in [(0, false), (2, true)] {
        let attributes = crate::schematic::fields::Attributes { exclude_from_bom: true, do_not_populate: omitted, ..Default::default() };
        let metadata = crate::schematic::fields::Metadata { attributes, ..Default::default() };
        s.apply(crate::SET_SYMBOL_FIELDS, &json!({"symbol":symbols[index],"metadata":metadata,"expected_revision":s.revision()})).unwrap();
    }
    s.apply(crate::PLACE_RESISTOR, &json!({"x_nm":-50_800_000,"y_nm":0,"expected_revision":s.revision()})).unwrap();
    let added = s.project().unwrap().symbols.last().unwrap().id();
    s.apply(crate::SET_SYMBOL_FIELDS, &json!({"symbol":added,"reference":"R:1","expected_revision":s.revision()})).unwrap();
    let report = export(&mut s);
    let document = Document::parse(text(&report)).unwrap();
    let populated: BTreeMap<_, _> =
        all(&document, "RefDes").into_iter().map(|part| (part.attribute("name").unwrap(), part.attribute("populate").unwrap())).collect();
    assert_eq!(populated, BTreeMap::from([("R1", "true"), ("R2", "true"), ("R3", "false"), ("R_1", "true")]));
    let renames = report["findings"].as_array().unwrap().iter().filter(|finding| finding["object"] == "reference");
    assert_eq!(renames.map(|finding| finding["exported"].as_str().unwrap()).collect::<Vec<_>>(), ["R_1"]);
}

/// Plies, core glass, foil and a minimum thickness are written as texts of their layer.
#[test]
fn construction_details_are_written() {
    let mut s = round_trip_fixture().unwrap();
    let mut setup = s.inspect()["project"]["board"]["setup"].clone();
    setup["materials"] = json!([{"id":uuid::Uuid::from_u128(7),"revision":1,"name":"Bond sheet","manufacturer":"Example",
        "dielectric":[{"dk_millionths":4_200_000,"frequency_hz":1_000_000_000,"basis":"typical","source":{"document":"Data sheet"}}]}]);
    let material = json!({"id":uuid::Uuid::from_u128(7),"revision":1});
    let ply = |id: u128| json!({"id":uuid::Uuid::from_u128(id)});
    let mut known = ply(8);
    for (key, value) in
        [("material", material), ("glass_style", json!("1080")), ("resin_content_ppm", json!(625_000)), ("nominal_thickness_nm", json!(75_000))]
    {
        known[key] = value;
    }
    let strata = setup["stackup"]["strata"].as_array_mut().unwrap();
    strata[0]["base_copper"] = json!({"thickness_nm":18_000,"weight_milli_oz":500});
    (strata[0]["thickness_nm"], strata[0]["thickness_basis"]) = (json!(35_000), json!("minimum"));
    strata[1]["construction"] = json!({"kind":"prepreg","plies":[known, ply(9)]});
    s.apply(crate::SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":s.revision()})).unwrap();
    let report = export(&mut s);
    let document = Document::parse(text(&report)).unwrap();
    check_references(&document);
    let texts: Vec<_> = all(&document, "Property").into_iter().filter_map(|property| property.attribute("text")).collect();
    assert_eq!(
        texts,
        [
            "Base foil thickness 0.018 mm",
            "Base foil weight 0.5 oz/ft²",
            "The finished thickness is a minimum",
            "Ply 1: Bond sheet, Example, glass 1080, resin 62.5%, 0.075 mm",
            "Ply 2: not specified"
        ]
    );
    let loose = report["findings"].as_array().unwrap().iter().find(|finding| finding["kind"] == "unknown_tolerance").unwrap();
    assert_eq!(loose["count"], 1);
    let properties = report["findings"].as_array().unwrap().iter().find(|finding| finding["kind"] == "material_properties").unwrap();
    assert!(properties["message"].as_str().unwrap().contains("Bond sheet"), "{properties}");
}

/// A board thickness summed from the strata is written with the board tolerance, so a missing
/// board tolerance is reported even without a declared finished thickness.
#[test]
fn a_summed_board_thickness_without_a_tolerance_is_reported() {
    let mut s = round_trip_fixture().unwrap();
    let mut setup = s.inspect()["project"]["board"]["setup"].clone();
    let stackup = setup["stackup"].as_object_mut().unwrap();
    stackup.remove("finished_thickness_nm");
    stackup.remove("finished_thickness_tolerance_nm");
    for stratum in setup["stackup"]["strata"].as_array_mut().unwrap() {
        (stratum["thickness_nm"], stratum["thickness_tolerance_nm"]) = (json!(100_000), json!(10_000));
    }
    s.apply(crate::SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":s.revision()})).unwrap();
    let report = export(&mut s);
    let document = Document::parse(text(&report)).unwrap();
    let stackup = all(&document, "Stackup")[0];
    assert!(number(stackup, "overallThickness") > 0. && number(stackup, "tolPlus") == 0., "{:?}", stackup.attributes().collect::<Vec<_>>());
    let loose = report["findings"].as_array().unwrap().iter().find(|finding| finding["kind"] == "unknown_tolerance").unwrap();
    assert_eq!(loose["count"], 1, "{loose}");
}

/// Stackup requirements the file cannot state are reported.
#[test]
fn unwritten_stackup_requirements_are_reported() {
    let mut s = round_trip_fixture().unwrap();
    let kinds = |report: &Value| -> Vec<_> {
        let wanted = |finding: &&Value| finding["kind"] == "minimum_thickness" || finding["kind"] == "solder_mask_build";
        report["findings"].as_array().unwrap().iter().filter(wanted).map(|finding| (finding["kind"].clone(), finding["count"].clone())).collect()
    };
    assert_eq!(kinds(&export(&mut s)), []);
    let mut setup = s.inspect()["project"]["board"]["setup"].clone();
    setup["stackup"]["declared_minimum_thickness_nm"] = json!(1_500_000);
    setup["stackup"]["back_solder_mask"] = json!({"thickness_nm":20_000,"dk_millionths":3_500_000});
    s.apply(crate::SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":s.revision()})).unwrap();
    let report = export(&mut s);
    assert_eq!(kinds(&report), [(json!("minimum_thickness"), json!(1)), (json!("solder_mask_build"), json!(1))]);
    let messages = report["findings"].to_string();
    assert!(messages.contains("1.500000 mm") && messages.contains("the bottom solder mask"), "{messages}");
}

/// Plated and non-plated holes keep their position and size, and unknown stackup thicknesses are
/// written as zero with a finding.
#[test]
fn holes_and_the_stackup_are_written() {
    let hole: crate::board::definition::CircularNpth =
        serde_json::from_value(json!({"center":{"x_nm":0,"y_nm":3_000_000},"diameter_nm":1_500_000})).unwrap();
    let land = || (PadShape::Circle, 2_000_000, 2_000_000, 0, 0);
    let pitch = Point { x_nm: 4_000_000, y_nm: 0 };
    let at = Point { x_nm: 10_000_000, y_nm: 10_000_000 };
    let mut s = footprint_fixture(&[land(), land()], (0, false), (Point { x_nm: 0, y_nm: 0 }, pitch), at, Some(0), None, &[hole]);
    let report = export(&mut s);
    let document = Document::parse(text(&report)).unwrap();
    check_references(&document);
    let holes: Vec<_> = all(&document, "Hole")
        .into_iter()
        .map(|hole| (hole.attribute("platingStatus").unwrap(), number(hole, "diameter"), number(hole, "x"), number(hole, "y")))
        .collect();
    assert_eq!(holes, [("PLATED", 1., 10., -10.), ("PLATED", 1., 14., -10.), ("NONPLATED", 1.5, 10., -13.)]);
    assert_eq!(all(&document, "StackupLayer").len(), 7);
    let unknown = report["findings"].as_array().unwrap().iter().find(|finding| finding["kind"] == "unknown_thickness").unwrap();
    assert_eq!(unknown["count"], 7);
    // Unknown parts leave the whole build unknown, not as thick as the parts that are known.
    assert_eq!(number(all(&document, "StackupGroup")[0], "thickness"), 0.);
    let mut setup = s.inspect()["project"]["board"]["setup"].clone();
    setup["stackup"]["strata"][0]["thickness_nm"] = json!(35_000);
    s.apply(crate::SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":s.revision()})).unwrap();
    let partly = export(&mut s);
    let partly = Document::parse(text(&partly)).unwrap();
    assert_eq!(all(&partly, "StackupLayer").into_iter().filter(|layer| number(*layer, "thickness") == 0.035).count(), 1);
    assert_eq!(number(all(&partly, "StackupGroup")[0], "thickness"), 0.);
    // Both outer layers and both inner layers have the two plated lands, and each mask opens over them.
    let lands = |tag| {
        let circles = all(&document, tag).into_iter().filter(|shape| shape.children().any(|child| child.attribute("diameter") == Some("2.000000")));
        circles.map(|shape| function(&document, shape)).collect::<Vec<_>>()
    };
    assert_eq!(lands("Pad"), ["CONDUCTOR"; 4 * 2]);
    assert_eq!(lands("Features"), ["SOLDERMASK"; 2 * 2]);
}

/// A variant that does not exist is refused.
#[test]
fn an_unknown_variant_is_refused() {
    let mut s = round_trip_fixture().unwrap();
    assert!(s.execute(EXPORT_IPC2581, &json!({"variant":"2f1d5a52-29d2-4c0b-8d3c-0a4f5d0e7c11"})).is_err());
}

/// A grown outline keeps its distance from every vertex, whichever way the polygon turns.
#[test]
fn grown_outlines_surround_their_core() {
    let square = [(0, 0), (1_000, 0), (1_000, 1_000), (0, 1_000)];
    let expected = grown(&square, 200);
    assert_eq!(expected.len(), 8);
    assert_eq!(expected[..2], [((0, -100), None), ((1_000, -100), Some(((1_000, 0), false)))]);
    let reversed: Vec<_> = square.iter().rev().copied().collect();
    let corners = |outline: &Loop| outline.iter().map(|(vertex, _)| *vertex).collect::<BTreeSet<_>>();
    assert_eq!(corners(&grown(&reversed, 200)), corners(&expected));
    let slot = grown(&[(0, 0), (1_000, 0)], 200);
    assert_eq!(slot, [((0, -100), None), ((1_000, -100), Some(((1_000, 0), false))), ((1_000, 100), None), ((0, 100), Some(((0, 0), false)))]);
    assert_eq!(grown(&square, 0).len(), 4);
}

/// Names keep to what the format allows and stay apart after the change.
#[test]
fn names_are_qualified_and_unique() {
    let mut names = Names::default();
    assert_eq!(["A:B", "A_B", "", "Net"].map(|name| names.allocate(name, "Net")), ["A_B", "A_B_2", "Net", "Net_2"]);
    assert_eq!(escape("<R&\"1\">\u{1}\n"), "&lt;R&amp;&quot;1&quot;&gt;_&#10;");
    // A suffix that a name already spells out is passed over, and the count goes on after it.
    let mut names = Names::default();
    assert_eq!(["P_3", "P", "P", "P", "P", "P_3"].map(|name| names.allocate(name, "Net")), ["P_3", "P", "P_2", "P_4", "P_5", "P_3_2"]);
    // Characters the file cannot hold are replaced before names are told apart, not after.
    let mut names = Names::default();
    assert_eq!(["A\u{fffe}", "A\u{ffff}", "A_"].map(|name| escape(&names.allocate(name, "Net"))), ["A_", "A__2", "A__3"]);
}

/// A changed technical layer or package name is reported, and the stackup group keeps away from
/// every layer name, not only those of the build.
#[test]
fn changed_layer_and_package_names_are_reported() {
    let mut s = round_trip_fixture().unwrap();
    let before = export(&mut s);
    assert!(before["findings"].as_array().unwrap().iter().all(|finding| finding["kind"] != "renamed"));
    let package = all(&Document::parse(text(&before)).unwrap(), "Package")[0].attribute("name").unwrap().to_owned();
    let mut setup = s.inspect()["project"]["board"]["setup"].clone();
    for layer in setup["layers"].as_array_mut().unwrap().iter_mut().filter(|layer| layer["side"] == "front") {
        match layer["purpose"].as_str().unwrap() {
            "mask" => layer["name"] = json!("Laminate"),
            "silkscreen" => layer["name"] = json!("Silk:Top"),
            _ => {}
        }
    }
    s.apply(crate::SET_BOARD_SETUP, &json!({"setup":setup,"expected_revision":s.revision()})).unwrap();
    let project = std::sync::Arc::make_mut(s.project.as_mut().unwrap());
    let board = std::sync::Arc::make_mut(&mut project.board);
    let definition = board.definitions.values_mut().find(|definition| definition.name == package).unwrap();
    std::sync::Arc::make_mut(definition).name = "Chip:0402".into();
    let report = export(&mut s);
    let document = Document::parse(text(&report)).unwrap();
    check_references(&document);
    let renames: BTreeSet<_> = report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|finding| finding["kind"] == "renamed")
        .map(|finding| ["object", "name", "exported"].map(|key| finding[key].as_str().unwrap()))
        .collect();
    assert_eq!(renames, [["layer", "Silk:Top", "Silk_Top"], ["package", "Chip:0402", "Chip_0402"], ["part", "R Chip:0402", "R Chip_0402"]].into());
    assert!(all(&document, "Layer").iter().any(|layer| layer.attribute("name") == Some("Laminate")));
    assert_eq!(all(&document, "StackupGroup")[0].attribute("name"), Some("Laminate_2"));
}

/// Pours keep their holes as cut-outs and every net its name, and the board's drawn copper has the
/// nets and holes of its vias.
#[test]
fn poured_copper_has_cut_outs_and_nets() {
    let mut s = crate::board::fabrication::tests::zone_pours::pour_board(crate::board::zones::Connection::default());
    let before = s.revision();
    let report = export(&mut s);
    assert_eq!(s.revision(), before, "an export edits nothing");
    let document = Document::parse(text(&report)).unwrap();
    check_references(&document);
    let areas: Vec<_> = all(&document, "Contour")
        .into_iter()
        .filter(|area| area.parent().is_some_and(|parent| parent.has_tag_name((NAMESPACE, "Features"))))
        .filter(|area| function(&document, *area) == "CONDUCTOR")
        .collect();
    assert!(areas.iter().any(|area| area.children().any(|child| child.has_tag_name((NAMESPACE, "Cutout")))));
    for area in areas {
        let set = area.ancestors().find(|node| node.has_tag_name((NAMESPACE, "Set"))).unwrap();
        assert!(set.attribute("net").is_some_and(|net| !net.is_empty()));
        // Every loop ends where it began.
        for path in area.children().filter(Node::is_element) {
            let steps: Vec<_> =
                path.children().filter(Node::is_element).map(|step| (step.attribute("x").unwrap(), step.attribute("y").unwrap())).collect();
            assert_eq!(steps.first(), steps.last());
        }
    }
    let vias = all(&document, "Hole").into_iter().filter(|hole| hole.attribute("platingStatus") == Some("VIA")).count();
    assert_eq!(vias, 1);
    let profile = all(&document, "Profile")[0];
    assert_eq!(child(profile, "Polygon").children().filter(Node::is_element).count(), 9, "eight corners and the way back");
}

/// Vertices in the joined footprint outline of [`joined_ring_fixture`].
const RING_STEPS: usize = 260;

/// A board whose footprint draws a ring of [`RING_STEPS`] vertices as two outline paths, inside
/// the drawn four-corner Board Outline. Also returns the ring's vertices in footprint coordinates.
fn joined_ring_fixture() -> (Session, Vec<Point>) {
    use crate::authoring::Action;
    let ring = |step: usize| {
        let (sin, cos) = (std::f64::consts::TAU * (step % RING_STEPS) as f64 / RING_STEPS as f64).sin_cos();
        Point { x_nm: (5e6 * cos) as i64, y_nm: (5e6 * sin) as i64 + 15_000_000 }
    };
    let half = |from: usize| (from..=from + RING_STEPS / 2).map(ring).collect::<Vec<_>>();
    let land = || (crate::board::definition::PadShape::Circle, 1_000_000, 1_000_000, 0, 0);
    let (at, pitch) = (Point { x_nm: 10_000_000, y_nm: 10_000_000 }, Point { x_nm: 4_000_000, y_nm: 0 });
    let s = build_footprint_fixture(&[land(), land()], (0, false), (Point { x_nm: 0, y_nm: 0 }, pitch), (at, None), None, &[], |editor| {
        let outline = Action::SetFootprintOutline { outline_cutouts: Vec::new(), outline_segments: Some(vec![half(0), half(RING_STEPS / 2)]) };
        editor.execute(editor.revision(), outline).unwrap();
    });
    (s, (0..RING_STEPS).map(ring).collect())
}

/// The area a closed loop of points encloses, whichever way it runs.
fn loop_area_nm2(points: &[Point]) -> f64 {
    let doubled: i128 = points
        .iter()
        .zip(points.iter().cycle().skip(1))
        .map(|(a, b)| i128::from(a.x_nm) * i128::from(b.y_nm) - i128::from(b.x_nm) * i128::from(a.y_nm))
        .sum();
    doubled.abs() as f64 / 2.
}

/// Footprint outline paths can join into a contour of more than 256 vertices. It is written whole,
/// first as a cut-out of the board and, without the drawn outline, as the board itself.
#[test]
fn a_joined_outline_of_more_than_256_vertices_is_written() {
    const STEPS: usize = RING_STEPS;
    let (mut s, _) = joined_ring_fixture();
    let points = |report: &Value, tag| {
        let document = Document::parse(text(report)).unwrap();
        let profile = all(&document, "Profile")[0];
        child(profile, tag).children().filter(Node::is_element).count()
    };
    assert_eq!(points(&export(&mut s), "Cutout"), STEPS + 1);

    let drawn = s.project().unwrap().boards().next().unwrap().drawings();
    let drawn = drawn.iter().find(|drawing| drawing.closed && drawing.points.len() == 4).unwrap().id;
    s.apply(crate::DELETE_DRAWING, &json!({"drawing":drawn,"expected_revision":s.revision()})).unwrap();
    assert_eq!(points(&export(&mut s), "Polygon"), STEPS + 1);
}

/// Board statistics measure a joined contour of more than 256 vertices, first as a cut-out of
/// the board and, without the drawn outline, as the board itself.
#[test]
fn statistics_measure_a_joined_outline_of_more_than_256_vertices() {
    let (mut s, ring) = joined_ring_fixture();
    let area = |s: &mut Session| {
        let reply = s.execute(crate::board::statistics::STATISTICS, &json!({})).unwrap();
        let area = reply["statistics"]["area_nm2"].clone();
        area["value"].as_f64().unwrap_or_else(|| panic!("{area}"))
    };
    let close = |got: f64, expected: f64| assert!((got - expected).abs() < 1e-9 * expected, "{got} against {expected}");
    let drawn = s.project().unwrap().boards().next().unwrap().drawings();
    let drawn = drawn.iter().find(|drawing| drawing.closed && drawing.points.len() == 4).unwrap().clone();
    close(area(&mut s), loop_area_nm2(&drawn.points) - loop_area_nm2(&ring));
    s.apply(crate::DELETE_DRAWING, &json!({"drawing":drawn.id,"expected_revision":s.revision()})).unwrap();
    close(area(&mut s), loop_area_nm2(&ring));
}

/// Two outlines apart from each other are not one board.
#[test]
fn a_board_in_two_pieces_is_refused() {
    let mut s = round_trip_fixture().unwrap();
    let layer = s.project().unwrap().boards().next().unwrap().layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let points = [(400, 0), (410, 0), (410, 10), (400, 10)].map(|(x, y)| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 });
    s.apply(crate::ADD_DRAWING, &json!({"layer":layer,"points":points,"closed":true,"stroke_nm":100_000,"expected_revision":s.revision()})).unwrap();
    let error = s.execute(EXPORT_IPC2581, &json!({})).unwrap_err().to_string();
    assert!(error.contains("2 separate pieces"), "{error}");
}

/// The size written for pin 1 of a component's package, from its circle, oval or rectangle.
fn pin_one_width(document: &Document<'_>, component: Node<'_, '_>) -> f64 {
    let package = all(document, "Package").into_iter().find(|package| package.attribute("name") == component.attribute("packageRef")).unwrap();
    let pin = package.children().find(|child| child.has_tag_name((NAMESPACE, "Pin")) && child.attribute("number") == Some("1")).unwrap();
    let shape = pin.children().find(|child| ["Circle", "Oval", "RectCenter"].iter().any(|tag| child.has_tag_name((NAMESPACE, *tag)))).unwrap();
    number(shape, if shape.has_tag_name((NAMESPACE, "Circle")) { "diameter" } else { "width" })
}

/// A part whose pad was changed with Pad Properties gets a package of its own, named after the
/// part, whose pin has the changed size; the parts that share its definition keep the library pin.
#[test]
fn a_changed_pad_gives_its_part_its_own_package() {
    use crate::board::padstack::SET_PAD_PROPERTIES;
    let mut s = round_trip_fixture().unwrap();
    let (id, edited, mut changed) = {
        let project = s.project().unwrap();
        let view = project.board_view(project.board_target().unwrap()).unwrap();
        let footprint = view.footprints().last().unwrap();
        let (id, edited) = (footprint.id.clone(), footprint.reference.to_string());
        let changed = view.pad_properties(&id, "1").unwrap().effective.clone();
        (id, edited, changed)
    };
    changed.width_nm += 400_000;
    changed.height_nm += 400_000;
    let width = changed.width_nm as f64 / 1e6;
    let before = export(&mut s);
    let document = Document::parse(text(&before)).unwrap();
    assert!(all(&document, "Component").into_iter().all(|component| (pin_one_width(&document, component) - width).abs() > 1e-6));

    s.apply(SET_PAD_PROPERTIES, &json!({"footprint":id,"pad":"1","properties":changed,"expected_revision":s.revision()})).unwrap();
    let report = export(&mut s);
    let document = Document::parse(text(&report)).unwrap();
    check_references(&document);
    let components = all(&document, "Component");
    let widened: Vec<_> = components.iter().filter(|component| (pin_one_width(&document, **component) - width).abs() < 1e-6).collect();
    let [component] = widened.as_slice() else { panic!("one component has the changed pin: {}", widened.len()) };
    let reference = component.attribute("refDes").unwrap();
    assert_eq!(reference, edited, "the widened pin belongs to the edited part");
    assert!(component.attribute("packageRef").unwrap().ends_with(&format!("({reference})")));
    let sharing = components.iter().filter(|other| other.attribute("packageRef") == component.attribute("packageRef")).count();
    assert_eq!(sharing, 1);
}
