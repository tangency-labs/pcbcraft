//! Copy Layout to Matching Blocks through the Modify menu: the blocks it offers, Cancel, and one
//! undo step that places and routes the chosen one like the selection.
use super::*;
use pcbcraft_engine::{
    ADD_TRACKS, CONNECT_PINS, INITIALIZE_BOARD_SETUP, INITIALIZE_UPDATE_BASELINE, PLACE_FOOTPRINT, PLACE_SYMBOL, persistence::encode_documents,
};

/// Run one edit at the current revision.
fn edit(h: &mut Harness<'_, PcbApp>, command: &str, mut params: serde_json::Value) {
    params["expected_revision"] = json!(h.state().session.revision());
    h.state_mut().run(command, &params);
    assert_eq!(h.state().message, None, "{command}");
}

/// Each footprint's ID and position, in placement order.
fn places(h: &Harness<'_, PcbApp>) -> Vec<(String, i64, i64)> {
    let board = h.state().session.project().unwrap().boards().next().unwrap();
    board.footprints().map(|footprint| (footprint.id.clone(), footprint.position.x_nm, footprint.position.y_nm)).collect()
}

/// `blocks` pairs of resistors, each joined at one node. The first pair is laid out with a track
/// and selected with it in the open PCB view.
fn open_board<'a>(blocks: i64) -> Harness<'a, PcbApp> {
    let mut h = harness();
    h.set_size(egui::vec2(1400., 900.));
    h.state_mut().run("project.new", &json!({"create_board":true}));
    let mut symbols = Vec::new();
    for index in 0..blocks * 2 {
        edit(&mut h, PLACE_SYMBOL, json!({"definition":"resistor","x_nm":index * 10_000_000,"y_nm":0}));
        let symbol = h.state().session.project().unwrap().symbols().last().unwrap().id();
        let place = json!({"symbol":symbol,"definition":"resistor-0402","mapping":{"1":"1","2":"2"},"x_nm":index * 10_000_000,"y_nm":0});
        edit(&mut h, PLACE_FOOTPRINT, place);
        symbols.push(symbol);
    }
    for pair in symbols.chunks(2) {
        edit(&mut h, CONNECT_PINS, json!({"from":{"symbol":pair[0],"terminal":"2"},"to":{"symbol":pair[1],"terminal":"1"}}));
    }
    edit(&mut h, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    edit(&mut h, INITIALIZE_UPDATE_BASELINE, json!({}));
    let ids: Vec<String> = places(&h).into_iter().map(|(id, ..)| id).collect();
    edit(&mut h, pcbcraft_engine::SET_FOOTPRINT_TRANSFORM, json!({"footprint":ids[1],"x_nm":0,"y_nm":3_000_000,"rotation":0}));
    let project = h.state().session.project().unwrap();
    let board = project.boards().next().unwrap();
    let pad = |id: &str, number: &str| {
        let footprint = board.footprints().find(|footprint| footprint.id == id).unwrap();
        footprint.pads.iter().find(|pad| pad.number == number).unwrap().center
    };
    let layer = board.setup().unwrap().copper_stack().next().unwrap().layer;
    let track = json!({"layer":layer,"points":[pad(&ids[0], "2"), pad(&ids[1], "1")],"width_nm":200_000});
    edit(&mut h, ADD_TRACKS, track);
    h.run();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    let tracks: Vec<_> = h.state().session.project().unwrap().boards().next().unwrap().tracks().iter().map(|track| track.id).collect();
    let board = &mut h.state_mut().views.active.board;
    board.selection = ids[..2].iter().cloned().collect();
    board.tracks.selected = tracks.into_iter().collect();
    h.run();
    h
}

fn open_form(h: &mut Harness<'_, PcbApp>) {
    click(h, "Modify menu");
    click(h, "Copy Layout to Matching Blocks…");
    assert!(matches!(h.state().dialog, Dialog::CopyLayout(_)), "{:?}", h.state().message);
    h.run();
}

#[test]
fn the_chosen_block_takes_the_layout_in_one_undo_step() {
    let mut h = open_board(3);
    let (before, revision) = (encode_documents(h.state().session.snapshot().unwrap()).unwrap(), h.state().session.revision());
    let start = places(&h);
    open_form(&mut h);
    let result = format!("{:?}", h.state().dialog);
    assert!(h.query_by_label("Moves 2 parts and adds 2 tracks and vias.").is_some(), "{result}");
    let copy_off = |h: &Harness<'_, PcbApp>| h.get_by_label("Copy Layout").accesskit_node().is_disabled();
    assert!(!copy_off(&h));
    click(&mut h, "R5, R6");
    h.get_by_label("Moves 1 part and adds 1 track or via.");
    click(&mut h, "R3, R4");
    assert!(copy_off(&h), "nothing is chosen");
    click(&mut h, "R3, R4");
    assert_eq!(h.state().session.revision(), revision, "the form changes nothing");

    click(&mut h, "Copy Layout");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().message, None);
    assert_eq!(h.state().session.revision(), revision + 1);
    let placed = places(&h);
    assert_eq!(placed[2], start[2], "the part the block is arranged around stays");
    assert_eq!((placed[3].1, placed[3].2), (start[2].1, start[2].2 + 3_000_000));
    assert_eq!(placed[4..], start[4..], "the other block was not chosen");
    assert_eq!(h.state().session.project().unwrap().boards().next().unwrap().tracks().len(), 2);
    h.state_mut().run("edit.undo", &json!({}));
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before);
}

/// Cancel changes nothing, and while the form is open the window that shows it owns it.
#[test]
fn cancel_leaves_the_board_alone() {
    let mut h = open_board(2);
    let revision = h.state().session.revision();
    open_form(&mut h);
    assert_eq!(h.state().window_dialog_host(), Some(h.state().views.main));
    click(&mut h, "Cancel");
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().session.revision(), revision);
}

/// A block that occurs once opens no form; the status bar says why.
#[test]
fn a_block_without_copies_says_so() {
    let mut h = open_board(1);
    h.state_mut().begin_copy_layout();
    assert!(matches!(h.state().dialog, Dialog::None));
    assert_eq!(h.state().message.as_deref(), Some("No other parts on this board match the selected block."));
}
