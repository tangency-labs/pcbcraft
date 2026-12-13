use super::*;
use crate::{
    ADD_DRAWING, ADD_TRACKS, ADD_VIA, REFILL_ZONES,
    board::{
        track::tests::{copper_layers, routed_fixture, view},
        zones,
    },
};

/// One drawn object as read back from the file: its type, layer and group codes.
#[derive(Debug)]
struct Entity {
    kind: String,
    layer: String,
    codes: Vec<(i32, String)>,
}

impl Entity {
    fn values(&self, code: i32) -> Vec<f64> {
        self.codes.iter().filter(|(found, _)| *found == code).map(|(_, value)| value.parse().unwrap()).collect()
    }

    /// The area a closed polyline or circle encloses, with its bulges.
    fn area(&self) -> f64 {
        if self.kind == "CIRCLE" {
            return PI * self.values(40)[0].powi(2);
        }
        let vertices = self.vertices();
        let mut area = 0.;
        for (index, [x, y, bulge]) in vertices.iter().enumerate() {
            let [next_x, next_y, _] = vertices[(index + 1) % vertices.len()];
            area += (x * next_y - next_x * y) / 2.;
            let (sweep, chord) = (4. * bulge.atan(), (next_x - x).hypot(next_y - y));
            if sweep != 0. {
                let radius = chord / 2. / (sweep / 2.).sin();
                area += radius * radius / 2. * (sweep - sweep.sin());
            }
        }
        area.abs()
    }

    fn vertices(&self) -> Vec<[f64; 3]> {
        let mut vertices: Vec<[f64; 3]> = Vec::new();
        for (code, value) in &self.codes {
            let value: f64 = value.parse().unwrap_or_default();
            match code {
                10 => vertices.push([value, 0., 0.]),
                20 => vertices.last_mut().unwrap()[1] = value,
                42 => vertices.last_mut().unwrap()[2] = value,
                _ => {}
            }
        }
        vertices
    }
}

/// Read the file as code and value pairs and return its entities. Every handle is checked to be
/// used once.
fn entities(text: &str) -> Vec<Entity> {
    let lines: Vec<_> = text.lines().collect();
    assert!(text.is_ascii() && lines.len().is_multiple_of(2));
    let pairs: Vec<(i32, String)> = lines.chunks(2).map(|pair| (pair[0].trim().parse().unwrap(), pair[1].to_owned())).collect();
    let mut handles = BTreeSet::new();
    let mut section = "";
    let mut found: Vec<Entity> = Vec::new();
    for (index, (code, value)) in pairs.iter().enumerate() {
        if *code == 2 && pairs[index - 1] == (0, "SECTION".into()) {
            section = value;
        }
        if matches!(code, 5 | 105) && section != "HEADER" {
            assert!(handles.insert(value.clone()), "handle {value} is used twice");
        }
        if section != "ENTITIES" {
            continue;
        }
        if *code == 0 {
            found.push(Entity { kind: value.clone(), layer: String::new(), codes: Vec::new() });
        } else if let Some(entity) = found.last_mut() {
            if *code == 8 {
                entity.layer.clone_from(value);
            }
            entity.codes.push((*code, value.clone()));
        }
    }
    found.retain(|entity| entity.kind != "ENDSEC");
    found
}

fn edit(s: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params).unwrap();
}

fn layer(s: &Session, purpose: LayerPurpose) -> Layer {
    view(s).layers().into_iter().find(|layer| layer.purpose == purpose).unwrap()
}

fn export(s: &Session, params: Value) -> Value {
    s.dxf_report(&params).unwrap()["dxf"].clone()
}

fn only(s: &Session, params: Value) -> Vec<Entity> {
    let reply = export(s, params);
    assert_eq!(reply["files"].as_array().unwrap().len(), 1);
    entities(reply["files"][0]["contents"].as_str().unwrap())
}

/// Draw a 20 × 10 mm slot-shaped outline: two straight sides and two half circles.
fn rounded_outline(s: &mut Session) {
    let outline = layer(s, LayerPurpose::Outline).id;
    let ids: Vec<_> = view(s).drawings().iter().filter(|drawing| drawing.layer == outline).map(|drawing| drawing.id).collect();
    for drawing in ids {
        edit(s, crate::DELETE_DRAWING, json!({"drawing":drawing}));
    }
    let point = |x: i64, y: i64| json!({"x_nm":x * 1_000_000,"y_nm":y * 1_000_000});
    edit(
        s,
        ADD_DRAWING,
        json!({"layer":outline,"closed":true,"points":[point(-5,-5),point(5,-5),point(5,5),point(-5,5)],
            "arcs":[{"edge":1,"center":point(5,0),"direction":"clockwise"},{"edge":3,"center":point(-5,0),"direction":"clockwise"}]}),
    );
}

/// The outline is one closed path with its exact arcs, holes keep their diameters, and each
/// copper layer is a drawing layer of its own.
#[test]
fn outline_holes_and_copper_are_exact_and_apart() {
    let mut s = routed_fixture();
    rounded_outline(&mut s);
    edit(&mut s, ADD_VIA, json!({"at":{"x_nm":4_000_000,"y_nm":3_000_000},"via_diameter_nm":600_000,"via_drill_nm":300_001}));
    let copper = copper_layers(&s);
    let outline = layer(&s, LayerPurpose::Outline);
    let found = only(&s, json!({"layers":[outline.id, copper[0], copper[1]]}));

    let edge: Vec<_> = found.iter().filter(|entity| entity.layer == outline.name).collect();
    let [edge] = edge.as_slice() else { panic!("{edge:?}") };
    assert_eq!((edge.kind.as_str(), edge.values(70)), ("LWPOLYLINE", vec![1.]));
    assert!((edge.area() - (100. + PI * 25.)).abs() < 1e-6, "{}", edge.area());
    // The drawing's Y points up: the arc on the right side bows out to +X.
    assert!(edge.vertices().iter().any(|[x, _, bulge]| *x == 5. && bulge.abs() == 1.));

    let via = found.iter().find(|entity| entity.layer == PLATED_HOLES && entity.values(40) == [0.1500005]).unwrap();
    assert_eq!((via.values(10), via.values(20)), (vec![4.], vec![-3.]));
    let names: BTreeSet<_> = found.iter().map(|entity| entity.layer.clone()).collect();
    for id in copper.iter().take(2) {
        assert!(names.contains(&view(&s).layers().iter().find(|layer| layer.id == *id).unwrap().name), "{names:?}");
    }
}

/// Shapes that touch are joined, so the area of the drawing is the area of the copper.
#[test]
fn overlapping_copper_is_joined() {
    let s = routed_fixture();
    let copper = copper_layers(&s)[0];
    let before: f64 = only(&s, json!({"layers":[copper],"holes":false})).iter().map(Entity::area).sum();
    let at = |x: i64, y: i64| json!({"x_nm":x,"y_nm":y});
    let mut free = routed_fixture();
    let copper_again = copper_layers(&free)[0];
    edit(
        &mut free,
        ADD_TRACKS,
        json!({"layer":copper_again,"width_nm":200_000,"points":[at(20_000_000,20_000_000),at(22_000_000,20_000_000),at(22_000_000,22_000_000)]}),
    );
    let found = only(&free, json!({"layers":[copper_again],"holes":false}));
    let after: f64 = found.iter().map(Entity::area).sum();
    // Two 2 mm strokes of 0.2 mm share a corner square; their round ends add a disc and, outside
    // the corner, a quarter of one.
    let strokes = 2. * (2. * 0.2) - 0.01 + PI * 0.01 * 1.25;
    assert!((after - before - strokes).abs() < 1e-3, "{} of {strokes}", after - before);
    assert_eq!(found.len(), only(&s, json!({"layers":[copper],"holes":false})).len() + 1);
}

/// A filled zone is written from the current fill, and refused while there is none.
#[test]
fn zones_need_a_current_fill() {
    let mut s = routed_fixture();
    let outline = layer(&s, LayerPurpose::Outline).id;
    let at = |x: i64, y: i64| json!({"x_nm":x * 1_000_000,"y_nm":y * 1_000_000});
    if view(&s).drawings().iter().all(|drawing| drawing.layer != outline) {
        edit(&mut s, ADD_DRAWING, json!({"layer":outline,"closed":true,"points":[at(-40,-40),at(40,-40),at(40,40),at(-40,40)]}));
    }
    let copper = copper_layers(&s)[0];
    let key = view(&s).footprints().find_map(|f| f.pads.iter().find(|pad| pad.net.is_some()).map(|pad| format!("{}:{}", f.id, pad.number))).unwrap();
    let target = view(&s).net_class_target_for_copper(&key).unwrap().unwrap();
    edit(
        &mut s,
        zones::ADD_ZONE,
        json!({"target":target,"layer":copper,"points":[at(-30,-30),at(30,-30),at(30,30),at(-30,30)],"options":zones::Options::default()}),
    );
    let refused = s.execute(EXPORT_DXF, &json!({"layers":[copper]})).unwrap_err().to_string();
    assert!(refused.contains("not poured") && refused.contains("Pour copper"), "{refused}");
    // Other layers do not need the fill.
    assert!(s.execute(EXPORT_DXF, &json!({"layers":[outline]})).is_ok());
    s.execute(REFILL_ZONES, &json!({})).unwrap();
    let found = only(&s, json!({"layers":[copper],"holes":false}));
    assert!(found.iter().map(Entity::area).fold(0., f64::max) > 3_000., "{}", found.len());
}

/// Inches, another origin and files per layer change the numbers and files, never the shapes.
#[test]
fn units_origin_and_separate_files_follow_the_request() {
    let mut s = routed_fixture();
    rounded_outline(&mut s);
    let outline = layer(&s, LayerPurpose::Outline);
    let params = json!({"layers":[outline.id],"holes":false,"units":"inch","origin":{"kind":"point","x_nm":-10_000_000,"y_nm":5_000_000}});
    let reply = export(&s, params.clone());
    let text = reply["files"][0]["contents"].as_str().unwrap();
    assert!(text.contains("  9\n$INSUNITS\n 70\n1\n  9\n$MEASUREMENT\n 70\n0\n"), "inch header");
    let found = entities(text);
    let xs: Vec<_> = found[0].vertices().iter().map(|vertex| vertex[0] * 25.4).collect();
    let ys: Vec<_> = found[0].vertices().iter().map(|vertex| vertex[1] * 25.4).collect();
    assert!(xs.iter().all(|x| (x - 5.).abs() < 1e-6 || (x - 15.).abs() < 1e-6), "{xs:?}");
    assert!(ys.iter().all(|y| y.abs() < 1e-6 || (y - 10.).abs() < 1e-6), "{ys:?}");
    assert_eq!(export(&s, params)["files"], reply["files"], "the same board gives the same text");

    edit(&mut s, ADD_VIA, json!({"at":{"x_nm":4_000_000,"y_nm":3_000_000},"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    let copper = copper_layers(&s)[0];
    let reply = export(&s, json!({"layers":[outline.id, copper],"separate_files":true}));
    let names: Vec<_> = reply["files"].as_array().unwrap().iter().map(|file| file["name"].as_str().unwrap().to_owned()).collect();
    assert_eq!(names.len(), 3, "{names:?}");
    assert!(names.iter().any(|name| name.ends_with("-Holes.dxf")) && names.iter().all(|name| name.ends_with(".dxf")));
    assert!(reply["layers"].as_array().unwrap().iter().all(|layer| names.iter().any(|name| layer["file"] == json!(name))));
}

/// Every supported layer exports by default, and a paste layer, an unknown layer and an empty
/// choice are refused by name.
#[test]
fn layers_are_checked_before_anything_is_written() {
    let mut s = routed_fixture();
    rounded_outline(&mut s);
    let reply = export(&s, json!({}));
    let written = reply["layers"].as_array().unwrap().iter().filter(|layer| !layer["layer"].is_null()).count();
    assert_eq!(written, view(&s).layers().iter().filter(|layer| supports_layer(layer)).count());
    let paste = layer(&s, LayerPurpose::Paste);
    let mut refusal = |params: Value| s.execute(EXPORT_DXF, &params).unwrap_err().to_string();
    assert!(refusal(json!({"layers":[paste.id]})).contains(&paste.name));
    assert!(refusal(json!({"layers":[Uuid::from_u128(5)]})).contains("not on this board"));
    assert!(refusal(json!({"layers":[],"holes":false})).contains("Choose at least one layer"));
    assert!(refusal(json!({"units":"mil"})).contains("mm or inch"));
}

/// Names keep to what a DXF layer may hold and stay apart ignoring case.
#[test]
fn layer_names_are_valid_and_distinct() {
    let mut taken = vec!["0".to_owned()];
    let names = ["Top", "top", "a/b:c", "0", "", "Översida"].map(|name| writer::layer_name(name, &mut taken));
    assert_eq!(names, ["Top", "top_2", "a_b_c", "Layer", "Layer_2", "Översida"]);
    let text = writer::write(&[writer::Layer { name: "Översida".into(), color: 1, shapes: Vec::new() }], Unit::Mm);
    assert!(text.contains("\n\\U+00D6versida\n") && text.is_ascii());
}
