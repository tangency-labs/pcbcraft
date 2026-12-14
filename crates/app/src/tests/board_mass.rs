//! The board mass window: the total, a part's missing mass, the build choice and the jump to a part.
use super::{assembly_export::live_click, board_tracks::routable, *};
use pcbcraft_engine::{
    SET_SYMBOL_FIELDS,
    board::{
        assembly::variants::{CREATE_VARIANT, SET_VARIANT_POPULATION},
        mass::BOARD_MASS,
    },
    persistence::encode_documents,
};

fn run(h: &mut Harness<'_, PcbApp>, command: &str, mut params: Value) {
    params["expected_revision"] = json!(h.state().session.revision());
    h.state_mut().run(command, &params);
    assert_eq!(h.state().message, None, "{command}");
}

/// The window says which part has no mass and shows it on a click. A variant that leaves the part
/// out has a complete total. Nothing is edited.
#[test]
fn the_window_names_a_part_without_a_mass() {
    let mut h = routable();
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    let parts: Vec<_> = h.state().session.project().unwrap().symbols().iter().map(|symbol| (symbol.id(), symbol.component_id())).collect();
    let attributes = json!({"do_not_populate":false,"exclude_from_bom":false,"exclude_from_board":false,"exclude_from_simulation":false,"exclude_from_position_files":false});
    let field = json!({"00000000-0000-4000-8000-00000000a551":{"name":"Mass","value":"0.6 mg"}});
    run(&mut h, SET_SYMBOL_FIELDS, json!({"symbol":parts[0].0,"metadata":{"fields":field,"attributes":attributes}}));
    let variant = "11110000-0000-4000-8000-000000000001";
    run(&mut h, CREATE_VARIANT, json!({"variant":variant,"name":"Lite"}));
    run(&mut h, SET_VARIANT_POPULATION, json!({"variant":variant,"population":{parts[1].1.as_str():false}}));
    h.run();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let expected = h.state_mut().session.execute(BOARD_MASS, &json!({})).unwrap()["mass"].clone();
    assert_eq!(expected["missing"], json!(["R2"]));

    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:Mass");
    assert!(matches!(h.state().dialog, Dialog::Mass(_)), "{:?}", h.state().dialog);
    h.get_by_label_contains(", not counting R2, which has no mass");
    h.get_by_label("R2: No Mass field");
    h.get_by_label("R1: 600 µg");
    h.get_by_label_contains("Enter the mass of a part in a field named Mass");

    live_click(&mut h, "dialog:mass:build");
    h.get_by_label("Lite").click();
    h.run();
    assert!(h.query_by_label_contains("not counting").is_none());
    assert!(h.query_by_label_contains("R2: ").is_none(), "Lite does not fit R2");

    live_click(&mut h, &format!("dialog:mass:row:{}", parts[0].1));
    assert!(matches!(h.state().dialog, Dialog::None), "{:?}", h.state().dialog);
    let view = &h.state().views.active;
    let board = h.state().session.project().unwrap().board_view(view.board.target.unwrap()).unwrap();
    let part = board.footprints().find(|footprint| footprint.component == parts[0].1).unwrap().id;
    assert_eq!(view.board.selection.iter().cloned().collect::<Vec<_>>(), [part]);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}
