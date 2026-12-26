use super::*;
use pcbcraft_engine::Session;

const MM: i64 = 1_000_000;

/// A board with a drawn outline, a footprint with silkscreen and courtyard, a track on each outer
/// copper layer and a zone on the bottom one.
fn board() -> Session {
    board_with("", true)
}

/// The same board with more KiCad board items, and without its outline unless `outlined`.
fn board_with(items: &str, outlined: bool) -> Session {
    let schematic = r#"(kicad_sch (version 20231120)
        (lib_symbols (symbol "Test:One" (property "Reference" "U")
            (symbol "One_1_1"
                (pin passive line (at -2.54 0 0) (length 1.27) (name "~") (number "1")))))
        (symbol (lib_id "Test:One") (at 20 20 0) (unit 1) (property "Reference" "U1")))"#;
    let board = r#"(kicad_pcb (version 20260206)
        (layers (0 "F.Cu" signal) (2 "B.Cu" signal) (5 "F.SilkS" user) (25 "Edge.Cuts" user) (31 "F.CrtYd" user))
        OUTLINE
        (footprint "Test:One" (layer "F.Cu") (at 10 10) (property "Reference" "U1")
            (pad "1" smd rect (at 0 0) (size 2 2) (layers "F.Cu" "F.Mask"))
            (fp_line (start -2 3) (end 2 3) (stroke (width 0.5) (type solid)) (layer "F.SilkS"))
            (fp_rect (start -3 -3) (end 3 4) (stroke (width 0.05) (type solid)) (fill no) (layer "F.CrtYd")))
        (segment (start 10 10) (end 20 10) (width 1) (layer "F.Cu"))
        (segment (start 5 17) (end 35 17) (width 1) (layer "B.Cu"))
        ITEMS)"#;
    let outline = r#"(gr_rect (start 0 0) (end 40 20) (stroke (width 0.1) (type solid)) (fill no) (layer "Edge.Cuts"))"#;
    let board = &board.replace("OUTLINE", if outlined { outline } else { "" }).replace("ITEMS", items);
    let imported = pcbcraft_engine::kicad_import::import(schematic, "Layout picture").unwrap();
    let imported = pcbcraft_engine::kicad_import::board::import(imported, board).unwrap();
    let mut session = Session::default();
    session.open_snapshot(imported.project);
    session
}

fn view(session: &Session) -> BoardView<'_> {
    let project = session.project().unwrap();
    project.board_view(project.board_target().unwrap()).unwrap()
}

fn layer(board: BoardView<'_>, purpose: LayerPurpose, side: Option<Side>) -> Uuid {
    board.layers().into_iter().find(|layer| layer.purpose == purpose && layer.side == side).unwrap().id
}

/// The colour where the picture draws a board point.
fn at(snapshot: &LayoutSnapshot, mirrored: bool, x_mm: f64, y_mm: f64) -> [u8; 4] {
    let [min, max] = snapshot.region;
    let [x, y] = [(x_mm, min.x_nm, max.x_nm), (y_mm, min.y_nm, max.y_nm)].map(|(mm, min, max)| (mm * 1e6 - min as f64) / (max - min) as f64);
    let x = if mirrored { 1.0 - x } else { x };
    let side = |fraction: f64, pixels: u32| (fraction * f64::from(pixels)) as u32;
    snapshot.image.pixel(side(x, snapshot.image.width()), side(y, snapshot.image.height())).unwrap()
}

/// Without choices the picture is a new board view: fabrication and courtyard layers are hidden,
/// the top copper is active and the whole board is in the image.
#[test]
fn a_default_picture_shows_what_a_new_view_shows() {
    let session = board();
    let shown = render_layout(view(&session), &LayoutView::default(), [400, 300]).unwrap();
    let hidden = layer(view(&session), LayerPurpose::Courtyard, Some(Side::Front));
    assert!(shown.layers.iter().all(|layer| !matches!(layer.purpose, LayerPurpose::Courtyard | LayerPurpose::Fabrication)));
    assert!(view(&session).layers().iter().any(|layer| layer.id == hidden));
    assert_eq!(shown.active, Some(layer(view(&session), LayerPurpose::Copper, Some(Side::Front))));
    assert_eq!(shown.pours, Pours::None);
    let [min, max] = shown.region;
    assert!(min.x_nm < 0 && min.y_nm < 0 && max.x_nm > 40 * MM && max.y_nm > 20 * MM, "{:?}", shown.region);
    let background = at(&shown, false, 30.0, 5.0);
    assert_ne!(at(&shown, false, 17.0, 10.0), background, "the top track");
    assert_ne!(at(&shown, false, 30.0, 17.0), background, "the bottom track");
}

/// Only the chosen layers are drawn, and the nearest chosen copper becomes the active layer.
#[test]
fn chosen_layers_replace_the_default_ones() {
    let session = board();
    let back = layer(view(&session), LayerPurpose::Copper, Some(Side::Back));
    let choice = LayoutView { layers: Some(vec![back]), ..Default::default() };
    let shown = render_layout(view(&session), &choice, [400, 300]).unwrap();
    assert_eq!(shown.layers.iter().map(|layer| layer.id).collect::<Vec<_>>(), [back]);
    assert_eq!(shown.active, Some(back));
    let background = at(&shown, false, 30.0, 5.0);
    assert_eq!(at(&shown, false, 17.0, 10.0), background, "the top track is hidden");
    assert_ne!(at(&shown, false, 30.0, 17.0), background, "the bottom track");

    let unknown = LayoutView { layers: Some(vec![Uuid::nil()]), ..Default::default() };
    assert!(render_layout(view(&session), &unknown, [400, 300]).unwrap_err().contains("not on this board"));
}

/// Only the silk line should show by default among three layers missing from the current board.
#[test]
fn comparison_picture_respects_old_layers_and_clips_the_hollow_rim() {
    use serde_json::json;
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    let current = session.snapshot().unwrap();
    let target = current.board_target().unwrap();
    let outline = layer(view(&session), LayerPurpose::Outline, None);
    let setup = json!({"copper_layers": 2, "resolve_existing_footprints": true, "expected_revision": session.revision()});
    session.execute(pcbcraft_engine::INITIALIZE_BOARD_SETUP, &setup).unwrap();
    for (purpose, x) in [(LayerPurpose::Silkscreen, 0), (LayerPurpose::Courtyard, -16 * MM), (LayerPurpose::Fabrication, 16 * MM)] {
        let id = layer(view(&session), purpose, Some(Side::Front));
        assert!(!current.board_view(target).unwrap().layers().iter().any(|layer| layer.id == id));
        let line = json!({"layer": id, "closed": false, "stroke_nm": 100_000, "expected_revision": session.revision(),
            "points": [{"x_nm": x, "y_nm": -100_000}, {"x_nm": x, "y_nm": 100_000}]});
        session.execute(pcbcraft_engine::ADD_DRAWING, &line).unwrap();
    }
    let earlier = session.snapshot().unwrap();
    let marked = |left: i64, layers, x| {
        let region = [Point { x_nm: left * MM, y_nm: -32 * MM }, Point { x_nm: (left + 64) * MM, y_nm: 32 * MM }];
        let choice = LayoutView { region: Some(region), layers, ..Default::default() };
        let plain = render_layout(current.board_view(target).unwrap(), &choice, [64, 64]).unwrap();
        let picture = render_comparison(&earlier, &current, target, &choice, [64, 64]).unwrap();
        picture.image.pixel(x, 32) != plain.image.pixel(x, 32)
    };
    assert!(marked(-32, None, 34));
    assert!(!marked(-32, None, 18), "earlier courtyard");
    assert!(!marked(-32, None, 50), "earlier fabrication");
    assert!(!marked(-32, Some(vec![outline]), 34));
    // At one pixel per millimetre the centre is two pixels left of the picture.
    assert!(marked(2, None, 0));

    // Select just the earlier courtyard. Its rim should appear without any current layers.
    let courtyard = layer(view(&session), LayerPurpose::Courtyard, Some(Side::Front));
    let region = [Point { x_nm: -32 * MM, y_nm: -32 * MM }, Point { x_nm: 32 * MM, y_nm: 32 * MM }];
    let mut choice = LayoutView { region: Some(region), layers: Some(vec![courtyard]), ..Default::default() };
    let picture = render_comparison(&earlier, &current, target, &choice, [64, 64]).unwrap();
    assert!(picture.layers.is_empty());
    assert_eq!(picture.active, None);
    assert!(render_layout(current.board_view(target).unwrap(), &choice, [64, 64]).is_err());
    choice.layers = Some(vec![]);
    let plain = render_layout(current.board_view(target).unwrap(), &choice, [64, 64]).unwrap();
    assert_ne!(picture.image.pixel(18, 32), plain.image.pixel(18, 32));
    assert_eq!(picture.image.pixel(34, 32), plain.image.pixel(34, 32));
    choice.layers = Some(vec![outline, courtyard, Uuid::nil()]);
    let error = render_comparison(&earlier, &current, target, &choice, [64, 64]).unwrap_err();
    assert!(error.contains(&Uuid::nil().to_string()));
}

/// From below X is reversed, the reported area stays in board coordinates and the bottom copper
/// is active. A region is fitted exactly when the proportions match.
#[test]
fn a_region_can_be_seen_from_below() {
    let session = board();
    let region = [Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 24 * MM, y_nm: 18 * MM }];
    let shots = [false, true].map(|bottom| {
        let choice = LayoutView { region: Some(region), bottom, ..Default::default() };
        render_layout(view(&session), &choice, [400, 300]).unwrap()
    });
    for (shown, bottom) in shots.iter().zip([false, true]) {
        let corners = shown.region.map(|at| [at.x_nm, at.y_nm]).concat();
        let expected = region.map(|at| [at.x_nm, at.y_nm]).concat();
        assert!(corners.iter().zip(expected).all(|(a, b)| a.abs_diff(b) < 20_000), "{corners:?}");
        let background = at(shown, bottom, 22.0, 5.0);
        assert_ne!(at(shown, bottom, 18.0, 10.0), background, "the top track, bottom: {bottom}");
        assert_eq!(at(shown, bottom, 2.0, 10.0), background, "left of the pad, bottom: {bottom}");
    }
    assert_eq!(shots[1].active, Some(layer(view(&session), LayerPurpose::Copper, Some(Side::Back))));

    for region in [[region[1], region[0]], [region[0], region[0]]] {
        let choice = LayoutView { region: Some(region), ..Default::default() };
        assert!(render_layout(view(&session), &choice, [400, 300]).is_err());
    }
    let far = LayoutView { region: Some([region[0], Point { x_nm: REGION_LIMIT_NM + 1, y_nm: 1 }]), ..Default::default() };
    assert!(render_layout(view(&session), &far, [400, 300]).unwrap_err().contains("within 1000 mm"));
}

/// For one view, the picture has the same shapes, text and arcs in the same order as a live
/// editor canvas that nobody points at.
#[test]
fn a_picture_paints_what_the_editor_paints() {
    let session = board();
    let canvas = Rect::from_min_size(Pos2::ZERO, egui::vec2(1200., 800.));
    let paint_with = |source: Option<ViewInput>, enabled: bool| {
        let ctx = egui::Context::default();
        pcbcraft_chrome::install(&ctx);
        pcbcraft_chrome::theme::apply_theme(&ctx, false, None);
        ctx.begin_pass(egui::RawInput { screen_rect: Some(canvas), ..Default::default() });
        let layer = egui::UiBuilder::new().layer_id(egui::LayerId::background()).max_rect(canvas);
        let mut ui = Ui::new(ctx.clone(), egui::Id::unique("canvas"), layer);
        let (mut camera, mut state) = (Camera::board(), state(view(&session), &LayoutView::default(), None).unwrap());
        camera.request_fit();
        if source.is_some() {
            assert_eq!(paint(&mut ui, view(&session), &mut camera, &mut state, Overlays::default()), None);
        } else {
            let _ = show(
                &mut ui,
                view(&session),
                &mut camera,
                &mut state,
                None,
                &BTreeSet::new(),
                None,
                Default::default(),
                &Default::default(),
                enabled,
                enabled,
                &mut crate::nav_mode::NavToggleState::default(),
                false,
                Default::default(),
                Default::default(),
                0,
                Default::default(),
                "PCB layout",
                &[],
                Default::default(),
                Default::default(),
                &Default::default(),
                None,
                None,
                false,
            );
        }
        let mut output = ctx.end_pass();
        output.textures_delta.clear();
        output.shapes.retain(|shape| !matches!(shape.shape, egui::Shape::Noop));
        std::mem::take(&mut output.shapes)
    };
    let picture = paint_with(Some(ViewInput::picture(view(&session).target)), false);
    let editor = paint_with(None, true);
    assert!(picture.len() > 10, "{} shapes", picture.len());
    assert!(picture == editor);
}

/// However small the image is, it shows all of the board or the requested area.
#[test]
fn small_pictures_show_everything() {
    let session = board();
    let large = [Point { x_nm: -900 * MM, y_nm: -900 * MM }, Point { x_nm: 900 * MM, y_nm: 900 * MM }];
    let outline = [Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 40 * MM, y_nm: 20 * MM }];
    for size in [[64, 64], [8, 8], [1, 1]] {
        for bottom in [false, true] {
            for (region, all) in [(Some(large), large), (None, outline)] {
                let [min, max] = render_layout(view(&session), &LayoutView { region, bottom, ..Default::default() }, size).unwrap().region;
                // Single precision leaves the edges within a thousandth of the area.
                let slack = (max.x_nm - min.x_nm) / 1000;
                assert!(min.x_nm <= all[0].x_nm + slack && min.y_nm <= all[0].y_nm + slack, "{size:?} {min:?} {all:?}");
                assert!(max.x_nm >= all[1].x_nm - slack && max.y_nm >= all[1].y_nm - slack, "{size:?} {max:?} {all:?}");
            }
        }
    }
}

/// Without an outline around it, copper at the edge of the board is shown with its whole width.
#[test]
fn copper_at_the_edge_is_not_cut() {
    let session = board_with(r#"(segment (start -40 -60) (end 90 -60) (width 10) (layer "F.Cu"))"#, false);
    for size in [[400, 400], [64, 256]] {
        let [min, max] = render_layout(view(&session), &LayoutView::default(), size).unwrap().region;
        let slack = (max.x_nm - min.x_nm) / 1000;
        assert!(min.x_nm <= -45 * MM + slack && min.y_nm <= -65 * MM + slack && max.x_nm >= 95 * MM - slack, "{size:?} {min:?} {max:?}");
    }
}

/// A zone is filled for its picture, and the project's documents and revision stay the same.
#[test]
fn zones_are_filled_without_changing_the_project() {
    use serde_json::json;
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    let project = session.snapshot().unwrap();
    let mut run = |command: &str, mut params: serde_json::Value| {
        params["expected_revision"] = json!(session.revision());
        session.execute(command, &params).unwrap_or_else(|error| panic!("{command}: {error}"));
        session.snapshot().unwrap()
    };
    let package = project.footprint_catalog().into_iter().find(|package| package.id == "resistor-0402").unwrap();
    for index in 0..2 {
        let project = run(pcbcraft_engine::PLACE_RESISTOR, json!({"x_nm": index * 20 * MM, "y_nm": 0}));
        let symbol = project.symbols().last().unwrap();
        let (component, at) = (symbol.component_id(), project.terminal_position(symbol.terminals()[1]).unwrap());
        let assignment = json!({"component": component, "library": package.library, "definition": package.id,
            "definition_revision": package.revision, "mapping": {"1": "1", "2": "2"}});
        run(pcbcraft_engine::ASSIGN_FOOTPRINT, assignment);
        run(pcbcraft_engine::PLACE_ASSIGNED_FOOTPRINT, json!({"component": component, "x_nm": index * 4 * MM, "y_nm": 0}));
        run(pcbcraft_engine::net_labels::ADD, json!({"name": "GND", "style": "global", "x_nm": at.x_nm, "y_nm": at.y_nm}));
    }
    run(pcbcraft_engine::INITIALIZE_BOARD_SETUP, json!({"copper_layers": 2, "resolve_existing_footprints": true}));
    let project = run(pcbcraft_engine::INITIALIZE_UPDATE_BASELINE, json!({}));
    let layers = project.board_view(project.board_target().unwrap()).unwrap().layers();
    let find = |purpose, side| layers.iter().find(|layer| layer.purpose == purpose && layer.side == side).unwrap().id;
    let square =
        |half: i64| json!([[-half, -half], [half, -half], [half, half], [-half, half]].map(|[x, y]| json!({"x_nm": x * MM, "y_nm": y * MM})));
    let earlier = run(pcbcraft_engine::ADD_DRAWING, json!({"layer": find(LayerPurpose::Outline, None), "points": square(10), "closed": true}));
    let registry = project.inspect_net_registry().unwrap();
    let net = registry["nets"].as_array().unwrap().iter().find(|net| net["name"] == "GND").unwrap();
    let target = json!({"kind": "derived", "anchor": net["anchor"]});
    let current = run(
        "pcb.add_zone",
        json!({"layer": find(LayerPurpose::Copper, Some(Side::Front)), "target": target, "points": square(8), "holes": [square(2)]}),
    );

    let documents = |session: &Session| pcbcraft_engine::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
    let before = (session.revision(), documents(&session));
    let shown = render_layout(view(&session), &LayoutView::default(), [400, 300]).unwrap();
    assert_eq!(shown.pours, Pours::Filled);
    let marked = render_comparison(&earlier, &current, current.board_target().unwrap(), &LayoutView::default(), [400, 300]).unwrap();
    assert_ne!(at(&shown, false, 2.0, 1.0), at(&marked, false, 2.0, 1.0), "the cutout edge is marked");
    assert_eq!(at(&shown, false, 1.0, 1.0), at(&marked, false, 1.0, 1.0), "the cutout stays open");
    assert_ne!(at(&shown, false, 4.0, 5.0), at(&shown, false, 9.0, 5.0), "the fill ends inside the board");
    // Without the zone's layer the fill is there but not in the picture.
    let outline = LayoutView { layers: Some([find(LayerPurpose::Outline, None)].into()), ..Default::default() };
    assert_eq!(render_layout(view(&session), &outline, [400, 300]).unwrap().pours, Pours::Hidden);
    assert_eq!((session.revision(), documents(&session)), before);

    // Give the same fixture a finished thickness for mechanical export.
    let mut setup = session.inspect()["project"]["board"]["setup"].clone();
    setup["stackup"]["finished_thickness_nm"] = json!(1_600_000);
    session.apply(pcbcraft_engine::SET_BOARD_SETUP, &json!({"setup": setup, "expected_revision": session.revision()})).unwrap();

    // Without its net the zone has no fill on any layer, which is not a hidden one.
    let labels: Vec<_> = session.project().unwrap().net_labels().iter().map(|label| label.id).collect();
    for id in labels {
        let request = json!({"id": format!("net-label-{id}"), "expected_revision": session.revision()});
        session.execute(pcbcraft_engine::net_labels::DELETE, &request).unwrap();
    }
    for view_of in [LayoutView::default(), outline] {
        let pours = render_layout(view(&session), &view_of, [400, 300]).unwrap().pours;
        assert!(matches!(&pours, Pours::Unavailable(message) if message.contains("net")), "{pours:?}");
    }

    // A picture can report an unavailable pour, but a STEP file must not silently omit it.
    #[cfg(not(target_arch = "wasm32"))]
    {
        use crate::render_workspace::step_export::{Options, export};
        let assembly = |include_copper| {
            export(session.project().unwrap(), view(&session), None, Options { include_components: false, include_copper, ..Options::default() })
        };
        let error = assembly(true).unwrap_err().to_string();
        assert!(error.contains("zone fill failed") && error.contains("net"), "{error}");
        assembly(false).unwrap();
    }
}
