use super::*;
use crate::board::fabrication::tests::{footprint_fixture, round_trip_fixture};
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
        ["R1", "R2", "R3"].map(|reference| {
            let component = components.iter().find(|component| component.attribute("refDes") == Some(reference)).unwrap();
            component.attribute("part").unwrap().to_owned()
        })
    };
    let [first, second, third] = ids([("", false), ("", false), ("", false)]);
    assert_ne!(first, second, "the packages differ");
    assert_eq!(second, third);
    let [first, second, third] = ids([("AB:1", false), ("AB_1", false), ("", true)]);
    assert!(first != second && second != third && first != third, "{first} {second} {third}");
}

/// Plated and non-plated holes keep their position and size, and unknown stackup thicknesses are
/// written as zero with a finding.
#[test]
fn holes_and_the_stackup_are_written() {
    let hole = crate::board::definition::CircularNpth { center: Point { x_nm: 0, y_nm: 3_000_000 }, diameter_nm: 1_500_000, machining: Vec::new() };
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
    assert_eq!(renames, [["layer", "Silk:Top", "Silk_Top"], ["package", "Chip:0402", "Chip_0402"]].into());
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
