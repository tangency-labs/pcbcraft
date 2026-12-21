use super::*;
use crate::{
    ADD_DRAWING, ADD_TRACKS, ADD_VIA, REFILL_ZONES,
    board::{
        clearance::BoardGeometry,
        fill::region,
        slot::MechanicalSlot,
        track::tests::{copper_layers, routed_fixture, view},
        zones,
    },
};
use std::sync::Arc;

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

    /// The signed area a closed polyline or circle encloses, with its bulges.
    fn signed_area(&self) -> f64 {
        if self.kind == "CIRCLE" {
            return PI * self.values(40)[0].powi(2);
        }
        let vertices = self.closed_vertices();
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
        area
    }

    /// The area a closed polyline or circle encloses, with its bulges.
    fn area(&self) -> f64 {
        self.signed_area().abs()
    }

    /// A point on this entity's boundary, used to test containment inside other loops.
    fn sample_point(&self) -> [f64; 2] {
        if self.kind == "CIRCLE" {
            return [self.values(10)[0] + self.values(40)[0], self.values(20)[0]];
        }
        let [x, y, _] = self.closed_vertices()[0];
        [x, y]
    }

    /// Whether `point` lies strictly inside this closed circle or polyline, accounting for bulges.
    fn contains(&self, [px, py]: [f64; 2]) -> bool {
        if self.kind == "CIRCLE" {
            return (px - self.values(10)[0]).hypot(py - self.values(20)[0]) < self.values(40)[0];
        }
        let vertices = self.closed_vertices();
        let mut inside = false;
        for (index, &[ax, ay, bulge]) in vertices.iter().enumerate() {
            let [bx, by, _] = vertices[(index + 1) % vertices.len()];
            if (ay > py) != (by > py) && px < ax + (py - ay) * (bx - ax) / (by - ay) {
                inside = !inside;
            }
            if bulge != 0. {
                let (dx, dy) = (bx - ax, by - ay);
                let chord = dx.hypot(dy);
                let sweep = 4. * bulge.atan();
                let factor = (1. - bulge * bulge) / (4. * bulge);
                let cx = (ax + bx) / 2. - dy * factor;
                let cy = (ay + by) / 2. + dx * factor;
                let radius = (chord / 2. / (sweep / 2.).sin()).abs();
                let cross = dx * (py - ay) - dy * (px - ax);
                let on_arc_side = if bulge > 0. { cross < 0. } else { cross > 0. };
                if on_arc_side && (px - cx).hypot(py - cy) < radius {
                    inside = !inside;
                }
            }
        }
        inside
    }

    fn closed_vertices(&self) -> Vec<[f64; 3]> {
        assert_eq!(self.kind, "LWPOLYLINE");
        assert_eq!(self.values(70), [1.], "open boundary: {self:?}");
        let vertices = self.vertices();
        assert!(vertices.len() >= 2);
        assert_eq!(self.values(90), [vertices.len() as f64]);
        vertices
    }

    /// The X, Y and bulge of each vertex in file order. A vertex without a bulge has zero; a
    /// coordinate that is missing or is no number fails the test.
    fn vertices(&self) -> Vec<[f64; 3]> {
        let mut vertices: Vec<[f64; 3]> = Vec::new();
        for (code, value) in &self.codes {
            let number = || value.trim().parse::<f64>().unwrap_or_else(|_| panic!("code {code} holds {value:?}"));
            match code {
                10 => vertices.push([number(), f64::NAN, 0.]),
                20 => vertices.last_mut().unwrap()[1] = number(),
                42 => vertices.last_mut().unwrap()[2] = number(),
                _ => {}
            }
        }
        assert!(vertices.iter().all(|vertex| vertex[1].is_finite()), "a vertex has no Y");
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
    // The end of the section and the start of the next one are not entities.
    found.retain(|entity| !matches!(entity.kind.as_str(), "ENDSEC" | "SECTION"));
    found
}

fn edit(s: &mut Session, command: &str, mut params: Value) {
    params["expected_revision"] = json!(s.revision());
    s.apply(command, &params).unwrap();
}

/// The layer with this purpose, on the front where each side has one. The catalog is sorted by
/// random layer IDs, so its order says nothing about the side.
fn layer(s: &Session, purpose: LayerPurpose) -> Layer {
    view(s).layers().into_iter().find(|layer| layer.purpose == purpose && layer.side != Some(Side::Back)).unwrap()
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
    let slot = MechanicalSlot {
        center: Point { x_nm: 0, y_nm: -2_000_000 },
        width_nm: 700_000,
        length_nm: 2_500_000,
        rotation_mdeg: 0,
        mounting_mask: false,
        opposite_mask: false,
    };
    let mut project = s.project().unwrap().clone();
    let board = Arc::make_mut(&mut project.board);
    let key = board.footprints()[0].key().unwrap();
    Arc::make_mut(board.definitions.get_mut(&key).unwrap()).mechanical_slots.push(slot);
    s.open_snapshot(Arc::new(project));
    rounded_outline(&mut s);
    edit(&mut s, ADD_VIA, json!({"at":{"x_nm":4_000_000,"y_nm":3_000_000},"via_diameter_nm":600_000,"via_drill_nm":300_001}));
    let copper = copper_layers(&s);
    let outline = layer(&s, LayerPurpose::Outline);
    let found = only(&s, json!({"layers":[outline.id, copper[0], copper[1]]}));

    let edge: Vec<_> = found.iter().filter(|entity| entity.layer == outline.name).collect();
    let [edge] = edge.as_slice() else { panic!("{edge:?}") };
    assert_eq!((edge.kind.as_str(), edge.values(70)), ("LWPOLYLINE", vec![1.]));
    assert!((edge.area() - (100. + PI * 25.)).abs() < 1e-6, "{}", edge.area());
    // The drawing's extent reaches the far side of both arcs.
    let text = export(&s, json!({"layers":[outline.id],"holes":false}))["files"][0]["contents"].as_str().unwrap().to_owned();
    assert!(text.contains("$EXTMIN\n 10\n-10.0\n 20\n-5.0\n") && text.contains("$EXTMAX\n 10\n10.0\n 20\n5.0\n"), "{}", &text[..400]);
    // The drawing's Y points up: the arc on the right side bows out to +X.
    assert!(edge.vertices().iter().any(|[x, _, bulge]| *x == 5. && bulge.abs() == 1.));

    let via = found.iter().find(|entity| entity.layer == PLATED_HOLES && entity.values(40) == [0.1500005]).unwrap();
    assert_eq!((via.values(10), via.values(20)), (vec![4.], vec![-3.]));
    let slots: Vec<_> = found.iter().filter(|entity| entity.layer == OTHER_HOLES).collect();
    assert!(!slots.is_empty());
    assert_eq!(slots.len(), view(&s).footprints().map(|fp| fp.mechanical_slots.len()).sum::<usize>());
    for opening in slots {
        // Each semicircle's chord is the finished width. Both caps together add one width to the straight run.
        let mut vertices = opening.closed_vertices();
        assert_eq!(vertices.len(), 4);
        let first_cap = vertices.iter().position(|v| v[2] != 0.).unwrap();
        vertices.rotate_left(first_cap);
        let distance = |i: usize, j: usize| (vertices[i][0] - vertices[j][0]).hypot(vertices[i][1] - vertices[j][1]);
        for i in [0, 2] {
            assert_eq!(vertices[i][2].abs(), 1.);
            assert_eq!(vertices[i + 1][2], 0.);
            let width = distance(i, i + 1);
            let length = distance(i + 1, (i + 2) % 4) + width;
            assert!((width * 1e6 - slot.width_nm as f64).abs() < 1.);
            assert!((length * 1e6 - slot.length_nm as f64).abs() < 1.);
            // Inward-facing caps have the same chords but subtract area.
            assert!((opening.area() - (width * (length - width) + PI * width.powi(2) / 4.)).abs() < 1e-6);
        }
    }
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

/// Build a routed fixture for zone tests, adding an 80 × 80 mm outline when none is present,
/// and return the session, top copper layer ID, and a net-class target for a connected pad.
fn board_for_zone() -> (Session, Uuid, Value) {
    let mut s = routed_fixture();
    let outline = layer(&s, LayerPurpose::Outline).id;
    let at = |x: i64, y: i64| json!({"x_nm":x * 1_000_000,"y_nm":y * 1_000_000});
    if view(&s).drawings().iter().all(|drawing| drawing.layer != outline) {
        edit(&mut s, ADD_DRAWING, json!({"layer":outline,"closed":true,"points":[at(-40,-40),at(40,-40),at(40,40),at(-40,40)]}));
    }
    let copper = copper_layers(&s)[0];
    let key = view(&s).footprints().find_map(|f| f.pads.iter().find(|pad| pad.net.is_some()).map(|pad| format!("{}:{}", f.id, pad.number))).unwrap();
    let target = view(&s).net_class_target_for_copper(&key).unwrap().unwrap();
    (s, copper, json!(target))
}

/// A filled zone is written from the current fill, and refused while there is none.
#[test]
fn zones_need_a_current_fill() {
    let (mut s, copper, target) = board_for_zone();
    let outline = layer(&s, LayerPurpose::Outline).id;
    let at = |x: i64, y: i64| json!({"x_nm":x * 1_000_000,"y_nm":y * 1_000_000});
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

/// Match this fixture's disjoint boundaries independently of entity order.
/// Its only circular boundary is the isolated via.
fn matches_loop(entity: &Entity, edges: &[Edge]) -> bool {
    if entity.kind == "CIRCLE" {
        return edges.iter().all(|edge| {
            matches!(edge, Edge::Arc { center_nm, radius_nm, .. }
            if (center_nm[0] * 1e-6 - entity.values(10)[0]).abs() < 1e-6
                && (center_nm[1] * 1e-6 + entity.values(20)[0]).abs() < 1e-6
                && (radius_nm * 1e-6 - entity.values(40)[0]).abs() < 1e-6)
        });
    }
    matches_polyline(&entity.closed_vertices(), edges)
}

/// Consecutive starts determine the chord, and the signed sweep fixes the arc on it.
/// Compare in board coordinates, undoing the drawing's Y reflection and change of units.
fn matches_polyline(vertices: &[[f64; 3]], edges: &[Edge]) -> bool {
    let mut expected = Vec::new();
    for &edge in edges {
        match edge {
            Edge::Line { start_nm } => expected.push((start_nm, 0.)),
            Edge::Arc { start_nm, center_nm: [cx, cy], radius_nm, sweep_rad } if sweep_rad.abs() > PI + 1e-9 => {
                // The exporter bisects arcs longer than a semicircle.
                let half = sweep_rad / 2.;
                let angle = (start_nm[1] - cy).atan2(start_nm[0] - cx) + half;
                expected.push((start_nm, half));
                expected.push(([cx + radius_nm * angle.cos(), cy + radius_nm * angle.sin()], half));
            }
            Edge::Arc { start_nm, sweep_rad, .. } => expected.push((start_nm, sweep_rad)),
        }
    }
    vertices.len() == expected.len()
        && (0..vertices.len()).any(|offset| {
            expected.iter().enumerate().all(|(i, &([sx, sy], sweep))| {
                let [x, y, bulge] = vertices[(offset + i) % vertices.len()];
                (x * 1e6 - sx).hypot(y * 1e6 + sy) < 1. && (4. * bulge.atan() + sweep).abs() < 1e-11
            })
        })
}

#[test]
fn copper_edges_match_up_to_rotation_but_not_cancelling_bulges() {
    let mut window = [[0., 0., 0.], [4., 0., 0.], [4., 3., 0.], [0., 3., 0.]];
    let edges = window.map(|[x, y, _]| Edge::Line { start_nm: [x * 1e6, -y * 1e6] });
    window.rotate_left(1);
    assert!(matches_polyline(&window, &edges));
    let [a, b, c, d] = window;
    assert!(!matches_polyline(&[a, c, b, d], &edges));
    assert!(!matches_polyline(&[a, b, c, d, a], &edges));
    window[0][2] = 0.1;
    window[2][2] = -0.1;
    assert!(!matches_polyline(&window, &edges));

    // A 270° arc followed by its closing chord, starting the drawing at the split.
    let arc = Edge::Arc { start_nm: [1e6, 0.], center_nm: [0., 0.], radius_nm: 1e6, sweep_rad: 1.5 * PI };
    let edges = [arc, Edge::Line { start_nm: [0., -1e6] }];
    let bulge = (-3. * PI / 16.).tan();
    let mid = -std::f64::consts::FRAC_1_SQRT_2;
    let mut split = [[mid, mid, bulge], [0., 1., 0.], [1., 0., bulge]];
    assert!(matches_polyline(&split, &edges));
    split[0][2] = -bulge;
    assert!(!matches_polyline(&split, &edges));
}

/// Export poured top copper and verify the parsed DXF independently of the exporter: even-odd
/// containment separates outer loops from the single zone void, outer and void polylines carry
/// opposite non-zero winding signs, the parsed area matches the unioned board geometry within
/// 0.01%, and every outer and hole boundary matches one-to-one as a closed polyline or circle.
#[test]
fn poured_top_copper_round_trips_as_closed_boundaries() {
    let (mut s, top, target) = board_for_zone();
    let at = |x: i64, y: i64| json!({"x_nm":x * 1_000_000,"y_nm":y * 1_000_000});
    // A stroke overlapping at the elbow, a separate circle and a pour with an empty window.
    edit(&mut s, ADD_TRACKS, json!({"layer":top,"width_nm":800_000,"points":[at(20,20),at(22,20),at(22,22)]}));
    edit(&mut s, ADD_VIA, json!({"at":at(15,15),"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    edit(
        &mut s,
        zones::ADD_ZONE,
        json!({"target":target,"layer":top,"points":[at(-10,-20),at(10,-20),at(10,-10),at(-10,-10)],
            "holes":[[at(-2,-17),at(2,-17),at(2,-14),at(-2,-14)]],"options":zones::Options::default()}),
    );
    s.execute(REFILL_ZONES, &json!({})).unwrap();

    // Measure the board itself, before DXF conversion. This fixture has pads, straight tracks,
    // one via and one zone, with no etched graphics. Union removes the shared track material.
    let board = view(&s);
    let (geometry, _, _) = BoardGeometry::try_with_physical_islands(board).unwrap();
    let mut parts: Vec<_> =
        geometry.items.iter().filter(|item| !item.mechanical && item.layers.contains(&top)).map(|item| region(&item.contour, 0).unwrap()).collect();
    let bare = Regions::union_all(&parts).unwrap().area().unwrap().value_nm2;
    let fill = board.filled_zones().unwrap().unwrap();
    parts.extend(fill.zones.iter().filter(|z| z.layer == top).flat_map(|z| &z.islands).map(|island| island.region.clone()));
    let source = Regions::union_all(&parts).unwrap();
    let expected = source.area().unwrap().value_nm2;
    assert!(expected - bare > 180e12, "the pour must dominate the comparison");

    let mut outlines = only(&s, json!({"layers":[top],"holes":false}));
    let name = layer(&s, LayerPurpose::Copper).name;
    assert!(outlines.iter().all(|entity| entity.layer == name));
    assert!(outlines.iter().any(|entity| entity.kind == "CIRCLE" && entity.values(40) == [0.3]));
    // Compute total copper area from the parsed DXF entities alone, independent of source topology:
    // even-odd containment separates outer loops from voids, and polyline winding signs must agree
    // across outers and oppose them on voids.
    let mut outer_winding = None;
    let mut voids = 0usize;
    let mut drawn = 0.;
    for (index, entity) in outlines.iter().enumerate() {
        let point = entity.sample_point();
        let depth = outlines.iter().enumerate().filter(|&(other, candidate)| other != index && candidate.contains(point)).count();
        let is_void = depth % 2 == 1;
        if is_void {
            voids += 1;
        }
        if entity.kind == "CIRCLE" {
            let area = entity.area();
            drawn += if is_void { -area } else { area };
        } else {
            let signed = entity.signed_area();
            assert!(signed != 0., "degenerate boundary: {entity:?}");
            let sign = signed.signum();
            let outer = *outer_winding.get_or_insert(if is_void { -sign } else { sign });
            assert_eq!(sign, if is_void { -outer } else { outer }, "winding mismatch (void={is_void}): {entity:?}");
            drawn += outer * signed;
        }
    }
    assert_eq!(voids, 1, "expected one void loop inside the poured zone");
    let relative_error = (drawn * 1e12 - expected).abs() / expected;
    assert!(relative_error <= 0.0001, "DXF {drawn} mm², board {} mm²", expected / 1e12);

    // Require one file entity per actual loop, matching every noncircular closed polyline and circle.
    let boundaries = source.boundaries().unwrap();
    assert_eq!(boundaries.iter().map(|b| b.holes.len()).sum::<usize>(), 1);
    for Boundary { outer, holes } in boundaries {
        for edges in std::iter::once(&outer).chain(&holes) {
            let position = outlines.iter().position(|entity| matches_loop(entity, edges)).unwrap_or_else(|| panic!("missing {edges:?}"));
            outlines.swap_remove(position);
        }
    }
    assert!(outlines.is_empty(), "extra boundaries: {outlines:?}");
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
    // The board's (-5, -5), (5, -5), (5, 5) and (-5, 5) mm from an origin at (-10, 5) mm, with Y up.
    let corners = found[0].vertices();
    assert_eq!(corners.len(), 4);
    for (vertex, [x, y]) in corners.iter().zip([[5., 10.], [15., 10.], [15., 0.], [5., 0.]]) {
        assert!((vertex[0] * 25.4 - x).abs() < 1e-6 && (vertex[1] * 25.4 - y).abs() < 1e-6, "{corners:?}");
    }
    assert_eq!(export(&s, params)["files"], reply["files"], "the same board gives the same text");

    edit(&mut s, ADD_VIA, json!({"at":{"x_nm":4_000_000,"y_nm":3_000_000},"via_diameter_nm":600_000,"via_drill_nm":300_000}));
    let copper = copper_layers(&s)[0];
    let reply = export(&s, json!({"layers":[outline.id, copper],"separate_files":true}));
    let names: Vec<_> = reply["files"].as_array().unwrap().iter().map(|file| file["name"].as_str().unwrap().to_owned()).collect();
    assert_eq!(names.len(), 3, "{names:?}");
    assert!(names.iter().any(|name| name.ends_with("-Holes.dxf")) && names.iter().all(|name| name.ends_with(".dxf")));
    assert!(reply["layers"].as_array().unwrap().iter().all(|layer| names.iter().any(|name| layer["file"] == json!(name))));
}

/// Teardrops keep only the copper layer they are on from being written.
#[test]
fn teardrops_refuse_their_own_copper_layer() {
    use crate::board::teardrop::{EDIT_TEARDROPS, Length, Parameters, Record};
    let mut s = routed_fixture();
    let outline = layer(&s, LayerPurpose::Outline).id;
    let corners = [(-5, -5), (25, -5), (25, 45), (-5, 45)].map(|(x, y)| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 });
    edit(&mut s, ADD_DRAWING, json!({"layer":outline,"closed":true,"points":corners}));
    let copper = copper_layers(&s);
    let (center, end) = (Point { x_nm: 0, y_nm: 20_000_000 }, Point { x_nm: 600_000, y_nm: 20_000_000 });
    edit(&mut s, ADD_VIA, json!({"at":center,"via_diameter_nm":500_000,"via_drill_nm":300_000}));
    edit(&mut s, ADD_TRACKS, json!({"layer":copper[1],"width_nm":100_000,"points":[center,end]}));
    let via = view(&s).vias().iter().find(|via| via.at == center).unwrap().id;
    let track = view(&s).tracks().iter().find(|track| track.layer == copper[1]).unwrap().id;
    let parameters = Parameters { length: Length::Percent(20), max_length_nm: None, width_pct: 80, max_width_nm: None };
    let record = Record { id: Uuid::from_u128(7), via, track, parameters };
    let board = view(&s).target.board;
    let params = json!({"board":board,"expected_revision":s.revision(),"edits":{"add":[record],"remove":[]},"dry_run":false});
    let reply = s.execute(EDIT_TEARDROPS, &params).unwrap();
    assert_eq!(view(&s).teardrops().len(), 1, "{reply}");
    let refused = s.execute(EXPORT_DXF, &json!({"layers":[copper[1]]})).unwrap_err().to_string();
    assert!(refused.contains("teardrop"), "{refused}");
    assert!(!only(&s, json!({"layers":[copper[0]],"holes":false})).is_empty());
}

/// Many strokes on top of each other are one shape, and a stroke too small to have a length is a dot.
#[test]
fn coincident_and_tiny_strokes_keep_their_ink() {
    let mut strokes = Vec::new();
    let at = |x| Point { x_nm: x, y_nm: 0 };
    for _ in 0..40 {
        artwork_with_arcs(&mut strokes, &[at(0), at(1_000_000), at(0)], false, false, Some(200_000), &[]);
    }
    artwork_with_arcs(&mut strokes, &[at(5_000_000); 9], false, false, Some(200_000), &[]);
    let placer = Placer(Frame::BOARD_ZERO);
    let shapes = merged(placer, strokes.iter().map(|stroke| material(stroke).unwrap()).collect()).unwrap();
    assert_eq!(shapes.len(), 2);
    assert!(placer.path(&[at(1); 4], false, &[]).is_none(), "a line without length is left out");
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
    let id = paste.id.to_string();
    assert!(refusal(json!({"layers":[id.to_uppercase()]})).contains("lowercase"));

    let mut empty = Session::default();
    empty.apply("project.new", &json!({"create_board":true})).unwrap();
    edit(&mut empty, crate::INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    for apart in [false, true] {
        let refused = empty.execute(EXPORT_DXF, &json!({"layers":[],"separate_files":apart})).unwrap_err().to_string();
        assert!(refused.contains("no holes"), "{refused}");
    }
}

/// Add a layer like `like` with another name, and return its ID.
fn add_layer(s: &mut Session, like: &Layer) -> Uuid {
    let mut setup = serde_json::to_value(view(s).setup().unwrap()).unwrap();
    let id = Uuid::from_u128(0x1315);
    setup["layers"].as_array_mut().unwrap().push(json!(Layer { id, name: "Second".into(), ..like.clone() }));
    edit(s, crate::SET_BOARD_SETUP, json!({"setup":setup,"resolve_existing_footprints":true}));
    id
}

/// Two layers with one purpose each export what is drawn on them, and an outline made of
/// separate lines is written as drawn.
#[test]
fn layers_with_one_purpose_stay_apart() {
    let at = |x: i64, y: i64| json!({"x_nm":x * 1_000_000,"y_nm":y * 1_000_000});
    let mut s = routed_fixture();
    rounded_outline(&mut s);
    let outline = layer(&s, LayerPurpose::Outline);
    let second = add_layer(&mut s, &outline);
    let corners = [at(30, 0), at(40, 0), at(40, 10), at(30, 10)];
    for index in 0..4 {
        edit(&mut s, ADD_DRAWING, json!({"layer":second,"closed":false,"points":[corners[index], corners[(index + 1) % 4]]}));
    }
    assert_eq!(only(&s, json!({"layers":[outline.id],"holes":false})).len(), 1);
    let lines = only(&s, json!({"layers":[second],"holes":false}));
    assert_eq!((lines.len(), lines.iter().all(|line| line.values(70) == [0.])), (4, true));

    // The openings of the pads belong to every mask layer on their side.
    let mut s = Session::default();
    s.open_snapshot(crate::persistence::decode_packed(include_bytes!("../../../../../examples/dual-led.pc")).unwrap().project);
    let mask = layer(&s, LayerPurpose::Mask);
    let before = only(&s, json!({"layers":[mask.id],"holes":false})).len();
    assert!(before > 0);
    let second = add_layer(&mut s, &mask);
    edit(&mut s, ADD_DRAWING, json!({"layer":second,"closed":false,"stroke_nm":200_000,"points":[at(300, 300), at(305, 300)]}));
    assert_eq!(only(&s, json!({"layers":[mask.id],"holes":false})).len(), before);
    assert_eq!(only(&s, json!({"layers":[second],"holes":false})).len(), before + 1);
}

/// A footprint can close an outline that is drawn on two layers. Each layer still exports only
/// its own paths, not the joined contour.
#[test]
fn a_footprint_path_leaves_outline_layers_apart() {
    let mut s = routed_fixture();
    let outline = layer(&s, LayerPurpose::Outline);
    let drawn: Vec<_> = view(&s).drawings().iter().filter(|drawing| drawing.layer == outline.id).map(|drawing| drawing.id).collect();
    for drawing in drawn {
        edit(&mut s, crate::DELETE_DRAWING, json!({"drawing":drawing}));
    }
    let second = add_layer(&mut s, &outline);
    // The fixture's three parts stand 8 mm apart and share a definition, so their lines chain.
    let ends = [Point { x_nm: 0, y_nm: 10_000_000 }, Point { x_nm: 8_000_000, y_nm: 10_000_000 }];
    let mut project = s.project().unwrap().clone();
    let board = Arc::make_mut(&mut project.board);
    let key = board.footprints()[0].key().unwrap();
    let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    definition.format = crate::board::definition::USER_ARTWORK_FORMAT.to_owned();
    definition.outline_segments = vec![ends.to_vec()];
    s.open_snapshot(Arc::new(project));
    let lines: Vec<_> = view(&s).footprint_outline().flat_map(|line| line.points).collect();
    let a = *lines.iter().min_by_key(|at| at.x_nm).unwrap();
    let b = *lines.iter().max_by_key(|at| at.x_nm).unwrap();
    let far = |at: Point| Point { y_nm: at.y_nm + 10_000_000, ..at };
    // The board gives the lines of footprints to the first of its outline layers.
    let first = view(&s).footprint_outline().next().unwrap().layer;
    let other = if first == second { outline.id } else { second };
    for (layer, points) in [(first, vec![b, far(b)]), (other, vec![far(b), far(a), a])] {
        edit(&mut s, ADD_DRAWING, json!({"layer":layer,"closed":false,"points":points}));
    }
    let paths = |layer: Uuid| -> Vec<(usize, Vec<f64>)> {
        only(&s, json!({"layers":[layer],"holes":false})).iter().map(|path| (path.vertices().len(), path.values(70))).collect()
    };
    assert_eq!(paths(first), vec![(2, vec![0.]); 4], "its own line and those of the three parts");
    assert_eq!(paths(other), [(3, vec![0.])]);
}

/// A QR code is written as its printed squares, not as the dot of its anchor.
#[test]
fn a_code_is_written_as_printed() {
    let mut s = routed_fixture();
    let silk = layer(&s, LayerPurpose::Silkscreen).id;
    let area = |s: &Session| only(s, json!({"layers":[silk],"holes":false})).iter().map(Entity::area).fold(0., f64::max);
    let before = only(&s, json!({"layers":[silk],"holes":false})).len();
    edit(
        &mut s,
        ADD_DRAWING,
        json!({"layer":silk,"closed":false,"points":[{"x_nm":60_000_000,"y_nm":60_000_000}],
            "code":{"symbology":"qr","content":"A1","module_nm":300_000}}),
    );
    assert!(only(&s, json!({"layers":[silk],"holes":false})).len() > before + 10);
    // The outside of a finder pattern is 7 × 7 modules.
    assert!(area(&s) >= 2.1 * 2.1 - 1e-6, "{}", area(&s));
}

/// Circles and arcs of a footprint keep their exact radius, as lines and as printed ink.
#[test]
fn footprint_curves_stay_curves() {
    use crate::library_graphics::{Fill, Geometry, Graphic};
    let placer = Placer(Frame::BOARD_ZERO);
    let center = Point { x_nm: 1_000_000, y_nm: 2_000_000 };
    let graphic = |geometry| Graphic { geometry, stroke_nm: 200_000, fill: Fill::None };
    let circle = graphic(Geometry::Circle { center, radius_nm: 1_500_000 });
    let (curve, points) = (circle.curve().unwrap(), circle.paths().remove(0));
    let disc = |radius| Shape::Circle { center: [1e6, -2e6], radius };
    assert_eq!(placer.curve(curve, &points), Some(disc(1.5e6)));
    let ink = |filled| {
        let contours = curve_ink(curve, &points, filled, 200_000).unwrap();
        merged(placer, contours.iter().map(material).collect::<Result<_, _>>().unwrap()).unwrap()
    };
    assert_eq!(ink(true), [disc(1.6e6)]);
    let ring = ink(false);
    let radii: Vec<_> = ring.iter().map(|shape| if let Shape::Circle { radius, .. } = shape { *radius } else { 0. }).collect();
    assert!(ring.len() == 2 && (radii[0] - 1.6e6).abs() < 0.5 && (radii[1] - 1.4e6).abs() < 0.5, "{ring:?}");

    let arc = graphic(Geometry::Arc { center, radius_nm: 1_500_000, start_degrees: 0, sweep_degrees: -90 });
    let (curve, points) = (arc.curve().unwrap(), arc.paths().remove(0));
    let Some(Shape::Path { vertices, closed: false }) = placer.curve(curve, &points) else { panic!("{points:?}") };
    let [from, to] = vertices.as_slice() else { panic!("{vertices:?}") };
    // Y points up in the drawing, so the quarter turn runs counterclockwise there.
    assert!((from.bulge - (PI / 8.).tan()).abs() < 1e-9, "{from:?}");
    assert!((to.at[0] - 1e6).abs() < 1. && (to.at[1] + 5e5).abs() < 1., "{to:?}");
    assert_eq!(curve_ink(curve, &points, false, 200_000).map(|ink| ink.len()), Some(1));

    // The first points of a tiny arc round to one place, which says nothing about its direction.
    let tiny = graphic(Geometry::Arc { center, radius_nm: 1_000, start_degrees: 0, sweep_degrees: -1 });
    let (curve, points) = (tiny.curve().unwrap(), tiny.paths().remove(0));
    assert_eq!(points[0], points[1]);
    assert_eq!(curve_sweep(curve, &points), Some(-1f64.to_radians()));
    assert_eq!(curve_sweep(curve, &points[..2]), None);
}

/// A circle that a footprint opens in the solder mask is exported as that circle.
#[test]
fn a_footprint_mask_circle_stays_a_circle() {
    use crate::{
        board::user_artwork::{Artwork, LayerRef, LocalSide, TechnicalPurpose},
        library_graphics::{Fill, Geometry, Graphic},
    };
    let mut s = routed_fixture();
    let mut project = s.project().unwrap().clone();
    let board = Arc::make_mut(&mut project.board);
    let key = board.footprints()[0].key().unwrap();
    let definition = Arc::make_mut(board.definitions.get_mut(&key).unwrap());
    definition.format = crate::board::definition::USER_ARTWORK_FORMAT.to_owned();
    // Far from the pads, and smaller than the parts are apart, so that nothing joins it.
    let circle = Geometry::Circle { center: Point { x_nm: 0, y_nm: 50_000_000 }, radius_nm: 150_000 };
    definition.layer_artwork.push(Artwork::Shape {
        layer: LayerRef::Technical { purpose: TechnicalPurpose::Mask, side: LocalSide::Mounting },
        shape: Graphic { geometry: circle, stroke_nm: 0, fill: Fill::Solid },
    });
    s.open_snapshot(Arc::new(project));
    let placed = s.project().unwrap().board.footprints().iter().filter(|footprint| footprint.key().as_ref() == Some(&key)).count();
    let mask = layer(&s, LayerPurpose::Mask);
    let entities = only(&s, json!({"layers":[mask.id],"holes":false}));
    let circles = entities.iter().filter(|entity| entity.kind == "CIRCLE" && (entity.values(40)[0] - 0.15).abs() < 1e-6).count();
    let found: Vec<_> = entities.iter().map(|entity| (&entity.kind, entity.values(40))).collect();
    assert_eq!(circles, placed, "{found:?}");
}

/// A long project name is shortened, and the layer's name and number stay.
#[test]
fn file_names_fit_a_file_system() {
    let tail = format!("-{}_2.dxf", "b".repeat(80));
    let name = file_name(&"a".repeat(200), &tail);
    assert!(name.len() == 255 && name.starts_with("aaa") && name.ends_with(&tail), "{name}");
    assert_eq!(file_name("board", ".dxf"), "board.dxf");
}

/// Names keep to what a DXF layer may hold and stay apart ignoring case.
#[test]
fn layer_names_are_valid_and_distinct() {
    let mut taken = vec!["0".to_owned()];
    let names = ["Top", "top", "a/b:c", "0", "", "Översida", "a😀", "a_"].map(|name| writer::layer_name(name, &mut taken));
    assert_eq!(names, ["Top", "top_2", "a_b_c", "Layer", "Layer_2", "Översida", "a_", "a__2"]);
    let text = writer::write(&[writer::Layer { name: "Översida".into(), color: 1, shapes: Vec::new() }], Unit::Mm);
    assert!(text.contains("\n\\U+00D6versida\n") && text.is_ascii());
}
