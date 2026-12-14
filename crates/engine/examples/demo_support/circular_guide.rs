//! Original command-built guide fixture shared by feature tests and the local demonstration.
use super::engine;
use engine::{
    Session,
    authoring::{self, Action, Item, Kind, Primitive},
    schematic::Point,
};
use serde_json::json;

/// Populate an empty board with a pinned two-terminal fixture containing a 6 mm hole and
/// a separate 6 mm circular silk guide. No project document bytes are edited by hand.
pub fn session() -> Result<Session, Box<dyn std::error::Error>> {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true}))?;
    s.apply(engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()}))?;
    let mut item = authoring::Session::new(Item::new(Kind::Footprint)?, false)?;
    item.execute(
        item.revision(),
        Action::Insert {
            primitive: Primitive::NonPlatedHole {
                hole: engine::board::definition::CircularNpth {
                    center: Point { x_nm: 20_000_000, y_nm: 20_000_000 },
                    diameter_nm: 6_000_000,
                    machining: Vec::new(),
                    finished_hole: None,
                },
            },
        },
    )?;
    item.execute(
        item.revision(),
        Action::Insert {
            primitive: Primitive::Artwork {
                artwork: engine::board::definition::Artwork::new(
                    engine::board::definition::GraphicPurpose::Silkscreen,
                    engine::library_graphics::Graphic {
                        geometry: engine::library_graphics::Geometry::Circle {
                            center: Point { x_nm: 35_000_000, y_nm: 20_000_000 },
                            radius_nm: 3_000_000,
                        },
                        stroke_nm: 100_000,
                        fill: engine::library_graphics::Fill::None,
                    },
                ),
            },
        },
    )?;
    let definition = item.snapshot().footprint()?;
    let manifest = json!({"format":engine::library::LIBRARY_FORMAT,"id":definition.library,"name":"Original circular routing fixture","license":definition.license});
    s.execute(
        "library.load_source",
        &json!({"source":"circular-guide-fixture","documents":{
        "library.json":manifest.to_string(),"footprints/guide.json":item.snapshot().export_native()?.to_string()}}),
    )?;
    s.apply(engine::PLACE_SYMBOL, &json!({"definition":"resistor","x_nm":0,"y_nm":0,"expected_revision":s.revision()}))?;
    let component = s.project().ok_or("project")?.components().last().ok_or("component")?.id();
    s.apply(
        engine::ASSIGN_FOOTPRINT,
        &json!({"component":component,"library":definition.library,"definition":definition.id,
        "definition_revision":definition.revision,"mapping":{"1":"1","2":"2"},"expected_revision":s.revision()}),
    )?;
    s.apply(engine::PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":0,"y_nm":0,"expected_revision":s.revision()}))?;
    Ok(s)
}

/// One command-built project containing the hole exercise and an exact circular outer
/// Board Outline with separate connection targets. Requires the local #1097 integration.
#[allow(dead_code)]
pub fn demo() -> Result<Session, Box<dyn std::error::Error>> {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true}))?;
    s.apply(engine::INITIALIZE_BOARD_SETUP, &json!({"copper_layers":2,"expected_revision":s.revision()}))?;
    s.apply("project.rename", &json!({"name":"Curved board and hole routing"}))?;
    let target = s.project().ok_or("project")?.board_target().ok_or("board")?;
    let layers = s.project().ok_or("project")?.board_view(target).ok_or("board")?.layers();
    let copper = layers
        .iter()
        .find(|l| l.purpose == engine::board::setup::LayerPurpose::Copper && l.side == Some(engine::board::setup::Side::Front))
        .ok_or("front copper")?
        .id;
    let outline = layers.iter().find(|l| l.purpose == engine::board::setup::LayerPurpose::Outline).ok_or("outline")?.id;
    let silk = layers
        .iter()
        .find(|l| l.purpose == engine::board::setup::LayerPurpose::Silkscreen && l.side == Some(engine::board::setup::Side::Front))
        .ok_or("front silkscreen")?
        .id;
    // These are independent board objects, never features of a dummy component.
    for (layer, center, radius) in [
        (outline, Point { x_nm: 22_000_000, y_nm: 14_000_000 }, 30_000_000),
        (outline, Point { x_nm: 20_000_000, y_nm: 20_000_000 }, 3_000_000),
        (silk, Point { x_nm: 35_000_000, y_nm: 20_000_000 }, 3_000_000),
    ] {
        s.apply(
            engine::board::drawing::ADD_DRAWING,
            &json!({"board":target.board,"expected_revision":s.revision(),"layer":layer,"closed":true,"stroke_nm":100_000,
            "points":[{"x_nm":center.x_nm-radius,"y_nm":center.y_nm},{"x_nm":center.x_nm+radius,"y_nm":center.y_nm}],
            "arcs":[{"edge":0,"center":center,"direction":"clockwise"},{"edge":1,"center":center,"direction":"clockwise"}]}),
        )?;
    }
    for [(ax, ay), (bx, by)] in [
        [(8_000_000, 20_000_000), (10_000_000, 20_000_000)],
        [(30_000_000, 20_000_000), (32_000_000, 20_000_000)],
        [(-7_500_000, 15_000_000), (-7_500_000, 14_000_000)],
        [(22_000_000, -15_500_000), (23_000_000, -15_500_000)],
    ] {
        s.apply(
            engine::ADD_TRACKS,
            &json!({"board":target.board,"layer":copper,"width_nm":250_000,
            "points":[{"x_nm":ax,"y_nm":ay},{"x_nm":bx,"y_nm":by}],"expected_revision":s.revision()}),
        )?;
    }
    Ok(s)
}
