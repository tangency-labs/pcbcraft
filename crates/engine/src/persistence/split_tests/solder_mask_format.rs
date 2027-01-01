//! Board format 72: the header follows the stackup's solder mask entries, and boards saved with
//! the entries under an earlier header keep opening and move to format 72 on their next save.
use super::*;
use crate::persistence::documents::{
    COMBINED_ISLAND_AREA_BOARD_FORMAT, CURVED_DRAWING_BOARD_FORMAT, MATCHING_MULTI_LAYER_BOARD_FORMAT, MIN_WIDTH_MATCHING_GROUP_BOARD_FORMAT,
    SOLDER_MASK_BOARD_FORMAT, VIA_PROTECTION_BOARD_FORMAT,
};
use crate::{INITIALIZE_BOARD_SETUP, SET_BOARD_SETUP, SET_VIA_PROTECTION};

/// A new two-layer board created through the command catalog.
fn board_session() -> Session {
    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    apply(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2}));
    s
}

/// Synthetic front and back entries; the values are test inputs, not a supplier's data.
fn masks() -> (Value, Value) {
    (json!({"thickness_nm":20_000,"dk_millionths":3_800_000,"df_millionths":20_000}), json!({"thickness_nm":15_000,"dk_millionths":3_500_000}))
}

/// Replace both mask entries through the shared setup command; `None` leaves that side unknown.
fn set_masks(s: &mut Session, front: Option<Value>, back: Option<Value>) {
    let mut setup = s.inspect()["project"]["board"]["setup"].clone();
    let stackup = setup["stackup"].as_object_mut().unwrap();
    for (field, mask) in [("front_solder_mask", front), ("back_solder_mask", back)] {
        match mask {
            Some(mask) => stackup.insert(field.into(), mask),
            None => stackup.remove(field),
        };
    }
    apply(s, SET_BOARD_SETUP, json!({"setup":setup}));
}

/// Set or clear the board's default via protection, which needs board format 68 or later.
fn set_board_protection(s: &mut Session, protection: Value) {
    let board = s.project().unwrap().board_target().unwrap().board;
    apply(s, SET_VIA_PROTECTION, json!({"board":board,"board_default":true,"protection":protection}));
}

/// The saved board document's format tag.
fn board_format(d: &Documents) -> String {
    serde_json::from_slice::<Value>(&d[&board_path(d)]).unwrap()["format"].as_str().unwrap().to_owned()
}

/// The saved documents with the board header replaced, keeping the body's bytes.
fn with_board_header(d: &Documents, from: &str, to: &str) -> Documents {
    let path = board_path(d);
    let text = String::from_utf8(d[&path].clone()).unwrap();
    assert!(text.contains(&format!("\"format\": \"{from}\"")), "{text}");
    let mut changed = d.clone();
    changed.insert(path, text.replacen(from, to, 1).into_bytes());
    changed
}

/// Assert the documents reopen to the session's board and save back to the same bytes.
fn assert_round_trip(s: &Session, d: &Documents) {
    let reopened = decode_documents(d).unwrap();
    let project = s.project().unwrap();
    assert_eq!(reopened.board_setup(), project.board_setup());
    assert_eq!(reopened.board.via_protection, project.board.via_protection);
    assert!(has_current_write_formats(d, &reopened));
    assert_eq!(encode_documents(reopened).unwrap(), *d);
}

/// Front only, back only and both sides save under format 72 and reopen losslessly; clearing
/// both returns the board to its earlier header and bytes.
#[test]
fn solder_mask_entries_select_board_format_72() {
    let mut s = board_session();
    let plain = documents(&s);
    assert_eq!(board_format(&plain), CURRENT_BOARD_FORMAT);
    let (front, back) = masks();
    for (front, back) in [(Some(front.clone()), None), (None, Some(back.clone())), (Some(front), Some(back))] {
        set_masks(&mut s, front, back);
        let saved = documents(&s);
        assert_eq!(board_format(&saved), SOLDER_MASK_BOARD_FORMAT);
        assert_round_trip(&s, &saved);
    }
    set_masks(&mut s, None, None);
    assert_eq!(documents(&s), plain);
}

/// Boards saved with mask entries under an earlier header still open, are reported as needing
/// an upgrade, and save the same body under format 72. Format 72 without an entry is refused, and
/// a newer header is still refused as newer.
#[test]
fn earlier_headers_with_solder_mask_entries_open_and_save_as_format_72() {
    let mut s = board_session();
    let (front, back) = masks();
    set_masks(&mut s, Some(front), Some(back));
    let saved = documents(&s);
    let earlier = with_board_header(&saved, SOLDER_MASK_BOARD_FORMAT, CURRENT_BOARD_FORMAT);
    let opened = decode_documents(&earlier).unwrap();
    assert_eq!(opened.board_setup(), s.project().unwrap().board_setup());
    assert!(!has_current_write_formats(&earlier, &opened));
    assert_eq!(encode_documents(opened).unwrap(), saved);

    let path = board_path(&saved);
    let unmasked = with_board_header(&documents(&board_session()), CURRENT_BOARD_FORMAT, SOLDER_MASK_BOARD_FORMAT);
    assert!(decode_documents(&unmasked).unwrap_err().contains("format 72 requires a front or back solder mask entry"));
    assert!(decode_documents(&with_board_header(&saved, SOLDER_MASK_BOARD_FORMAT, "pcbcraft-board/43")).unwrap_err().contains("solder mask"));
    // Format 102 is the newest header, for non-default Update PCB removal limits, so the newer-release probe uses 103.
    let newer_header = with_board_header(&saved, SOLDER_MASK_BOARD_FORMAT, "pcbcraft-board/103");
    assert_eq!(decode_documents(&newer_header).unwrap_err(), newer(&path, "pcbcraft-board/103", super::super::documents::REMOVAL_LIMIT_BOARD_FORMAT));
}

/// Mask entries combine with via protection under format 72 and round-trip both. A board saved
/// with both under format 68 moves to 72, clearing the masks returns it to 68, and clearing the
/// protection too restores the original bytes.
#[test]
fn solder_mask_format_keeps_via_protection() {
    let mut s = board_session();
    let plain = documents(&s);
    set_board_protection(&mut s, json!("filled"));
    let protected = documents(&s);
    assert_eq!(board_format(&protected), VIA_PROTECTION_BOARD_FORMAT);
    let (front, back) = masks();
    set_masks(&mut s, Some(front), Some(back));
    let both = documents(&s);
    assert_eq!(board_format(&both), SOLDER_MASK_BOARD_FORMAT);
    assert_round_trip(&s, &both);

    let earlier = with_board_header(&both, SOLDER_MASK_BOARD_FORMAT, VIA_PROTECTION_BOARD_FORMAT);
    let opened = decode_documents(&earlier).unwrap();
    assert_eq!(opened.board.via_protection, s.project().unwrap().board.via_protection);
    assert!(!has_current_write_formats(&earlier, &opened));
    assert_eq!(encode_documents(opened).unwrap(), both);

    set_masks(&mut s, None, None);
    assert_eq!(documents(&s), protected);
    set_board_protection(&mut s, Value::Null);
    assert_eq!(documents(&s), plain);
}

/// A circular-arc drawing edge moves a masked board to format 85, which carries the mask entries
/// without requiring them; format 72 refuses the arcs, and removing the curved drawing returns the
/// board to format 72.
#[test]
fn curved_drawings_carry_solder_mask_entries_in_format_85() {
    use crate::{ADD_DRAWING, DELETE_DRAWING, board::setup::LayerPurpose};

    let mut s = board_session();
    let (front, back) = masks();
    set_masks(&mut s, Some(front), Some(back));
    let masked = documents(&s);
    assert_eq!(board_format(&masked), SOLDER_MASK_BOARD_FORMAT);

    let outline = s.project().unwrap().boards().next().unwrap().layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id;
    let arc = json!([{"edge":0,"center":{"x_nm":0,"y_nm":0},"direction":"clockwise"}]);
    let points = json!([{"x_nm":5_000_000,"y_nm":0},{"x_nm":0,"y_nm":5_000_000}]);
    apply(&mut s, ADD_DRAWING, json!({"layer":outline,"points":points,"closed":false,"arcs":arc}));
    let curved = documents(&s);
    assert_eq!(board_format(&curved), CURVED_DRAWING_BOARD_FORMAT);
    assert_round_trip(&s, &curved);
    let path = board_path(&curved);
    let previous_format = super::super::documents::EXACT_REFERENCE_REVIEW_BOARD_FORMAT;
    assert_eq!(
        super::super::documents::refuse_newer_format(&path, &board_format(&curved), previous_format).unwrap_err(),
        newer(&path, CURVED_DRAWING_BOARD_FORMAT, previous_format)
    );
    let error = decode_documents(&with_board_header(&curved, CURVED_DRAWING_BOARD_FORMAT, SOLDER_MASK_BOARD_FORMAT)).unwrap_err();
    assert!(error.contains("curved drawings require"), "{error}");

    set_masks(&mut s, None, None);
    let unmasked = documents(&s);
    assert_eq!(board_format(&unmasked), CURVED_DRAWING_BOARD_FORMAT);
    assert_round_trip(&s, &unmasked);

    let (front, back) = masks();
    set_masks(&mut s, Some(front), Some(back));
    let drawing = s.project().unwrap().board.drawings.as_ref().unwrap().items.iter().find(|item| !item.arcs.is_empty()).unwrap().id;
    apply(&mut s, DELETE_DRAWING, json!({"drawing":drawing}));
    let restored = documents(&s);
    assert_eq!(board_format(&restored), SOLDER_MASK_BOARD_FORMAT);
    assert_round_trip(&s, &restored);
}

/// A circular-arc drawing edge moves a masked board with a zone on both copper layers from
/// format 79 to format 85, which keeps the zone's `layers` list with or without the mask
/// entries; deleting the curved drawing from the unmasked board returns it to format 70.
#[test]
fn curved_drawing_keeps_a_multi_layer_zone_in_format_85() {
    use crate::board::zones::{ADD_ZONE, SET_ZONE};
    use crate::{ADD_DRAWING, CONNECT_PINS, DELETE_DRAWING, PLACE_RESISTOR, board::setup::LayerPurpose};

    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    for x in [0, 25_400_000, 50_800_000] {
        apply(&mut s, PLACE_RESISTOR, json!({"x_nm":x,"y_nm":0}));
    }
    apply(&mut s, CONNECT_PINS, json!({"from":{"symbol":"symbol-2","terminal":"1"},"to":{"symbol":"symbol-3","terminal":"1"}}));
    apply(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    let (mut copper, outline) = {
        let board = s.project().unwrap().boards().next().unwrap();
        let layers = board.layers();
        let copper: Vec<_> = layers.iter().filter(|layer| layer.purpose == LayerPurpose::Copper).map(|layer| layer.id).collect();
        (copper, layers.iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id)
    };
    copper.sort();
    let anchor = s.project().unwrap().inspect_net_registry().unwrap()["nets"][0]["anchor"].clone();
    let points = json!([{"x_nm":0,"y_nm":0},{"x_nm":5_000_000,"y_nm":0},{"x_nm":5_000_000,"y_nm":5_000_000},{"x_nm":0,"y_nm":5_000_000}]);
    apply(
        &mut s,
        ADD_ZONE,
        json!({"layer":copper[0],"points":points,"options":crate::board::zones::Options::default(),"target":{"kind":"derived","anchor":anchor}}),
    );
    let zone = s.project().unwrap().board.zones[0].id;
    apply(&mut s, SET_ZONE, json!({"zone":zone,"layers":copper}));
    assert_eq!(board_format(&documents(&s)), "pcbcraft-board/70");
    let (front, back) = masks();
    set_masks(&mut s, Some(front), Some(back));
    let layered = documents(&s);
    assert_eq!(board_format(&layered), MATCHING_MULTI_LAYER_BOARD_FORMAT);
    assert_round_trip(&s, &layered);

    let arc = json!([{"edge":0,"center":{"x_nm":0,"y_nm":0},"direction":"clockwise"}]);
    let arc_points = json!([{"x_nm":5_000_000,"y_nm":0},{"x_nm":0,"y_nm":5_000_000}]);
    apply(&mut s, ADD_DRAWING, json!({"layer":outline,"points":arc_points,"closed":false,"arcs":arc}));
    let curved = documents(&s);
    assert_eq!(board_format(&curved), CURVED_DRAWING_BOARD_FORMAT);
    assert_round_trip(&s, &curved);
    assert_eq!(decode_documents(&curved).unwrap().board.zones[0].layers, copper);

    set_masks(&mut s, None, None);
    let unmasked = documents(&s);
    assert_eq!(board_format(&unmasked), CURVED_DRAWING_BOARD_FORMAT);
    assert_round_trip(&s, &unmasked);
    assert_eq!(decode_documents(&unmasked).unwrap().board.zones[0].layers, copper);

    let drawing = s.project().unwrap().board.drawings.as_ref().unwrap().items.iter().find(|item| !item.arcs.is_empty()).unwrap().id;
    apply(&mut s, DELETE_DRAWING, json!({"drawing":drawing}));
    let restored = documents(&s);
    assert_eq!(board_format(&restored), "pcbcraft-board/70");
    assert_round_trip(&s, &restored);
}

/// A closed curved Board Outline on a board whose zone fills both copper layers with a minimum
/// width is written in format 85, and reopening keeps the outline arcs, the zone's layers and its
/// minimum width byte for byte. Without the curved outline the same zone is format 75, and the
/// curved outline alone keeps its own format 85.
#[test]
fn curved_outline_with_a_multi_layer_minimum_width_zone_round_trips_in_format_85() {
    use crate::board::zones::{ADD_ZONE, SET_ZONE};
    use crate::{ADD_DRAWING, CONNECT_PINS, DELETE_DRAWING, PLACE_RESISTOR, board::setup::LayerPurpose};

    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    for x in [0, 25_400_000, 50_800_000] {
        apply(&mut s, PLACE_RESISTOR, json!({"x_nm":x,"y_nm":0}));
    }
    apply(&mut s, CONNECT_PINS, json!({"from":{"symbol":"symbol-2","terminal":"1"},"to":{"symbol":"symbol-3","terminal":"1"}}));
    apply(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    let (mut copper, outline) = {
        let board = s.project().unwrap().boards().next().unwrap();
        let layers = board.layers();
        let copper: Vec<_> = layers.iter().filter(|layer| layer.purpose == LayerPurpose::Copper).map(|layer| layer.id).collect();
        (copper, layers.iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id)
    };
    copper.sort();
    let arcs: Vec<Value> = [0, 1].map(|edge| json!({"edge":edge,"center":{"x_nm":10_000_000,"y_nm":0},"direction":"clockwise"})).into();
    let circle = json!({
        "layer":outline,
        "points":[{"x_nm":0,"y_nm":0},{"x_nm":20_000_000,"y_nm":0}],
        "closed":true,
        "arcs":arcs,
    });
    apply(&mut s, ADD_DRAWING, circle.clone());
    let alone = documents(&s);
    assert_eq!(board_format(&alone), CURVED_DRAWING_BOARD_FORMAT, "a curved outline alone keeps its gated format");
    assert_round_trip(&s, &alone);
    let drawing = s.project().unwrap().board.drawings.as_ref().unwrap().items.iter().find(|item| !item.arcs.is_empty()).unwrap().id;
    apply(&mut s, DELETE_DRAWING, json!({"drawing":drawing}));

    let anchor = s.project().unwrap().inspect_net_registry().unwrap()["nets"][0]["anchor"].clone();
    let points = json!([{"x_nm":5_000_000,"y_nm":-2_000_000},{"x_nm":9_000_000,"y_nm":-2_000_000},{"x_nm":9_000_000,"y_nm":2_000_000},{"x_nm":5_000_000,"y_nm":2_000_000}]);
    apply(
        &mut s,
        ADD_ZONE,
        json!({"layer":copper[0],"points":points,"options":crate::board::zones::Options::default(),"target":{"kind":"derived","anchor":anchor}}),
    );
    let zone = s.project().unwrap().board.zones[0].clone();
    let options = crate::board::zones::Options { min_width_nm: 150_000, ..zone.options.clone() };
    apply(&mut s, SET_ZONE, json!({"zone":zone.id,"layers":copper,"options":options}));
    let flat = documents(&s);
    assert_eq!(board_format(&flat), MIN_WIDTH_MATCHING_GROUP_BOARD_FORMAT);
    assert_round_trip(&s, &flat);

    apply(&mut s, ADD_DRAWING, circle);
    let combined = documents(&s);
    assert_eq!(board_format(&combined), CURVED_DRAWING_BOARD_FORMAT);
    assert_round_trip(&s, &combined);
    let reopened = decode_documents(&combined).unwrap();
    assert_eq!(reopened.board.zones[0].layers, copper);
    assert_eq!(reopened.board.zones[0].options.min_width_nm, 150_000);
    let arcs = reopened.board.drawings.as_ref().unwrap().items.iter().find(|item| !item.arcs.is_empty()).unwrap();
    assert!(arcs.closed && arcs.arcs.len() == 2 && arcs.layer == outline);

    let drawing = s.project().unwrap().board.drawings.as_ref().unwrap().items.iter().find(|item| !item.arcs.is_empty()).unwrap().id;
    apply(&mut s, DELETE_DRAWING, json!({"drawing":drawing}));
    let restored = documents(&s);
    assert_eq!(board_format(&restored), MIN_WIDTH_MATCHING_GROUP_BOARD_FORMAT);
    assert_round_trip(&s, &restored);
}

/// A closed curved Board Outline on a board whose zone sets an unconnected-island area limit is
/// written in format 85, and reopening keeps the outline arcs and the limit byte for byte. Format
/// 73 refuses the drawing arcs. Without the curved outline the limit alone is format 73, and with a
/// minimum width as well it is format 82; adding the curved outline back moves both to 76.
#[test]
fn curved_outline_with_a_zone_island_area_limit_round_trips_in_format_85() {
    use crate::board::zones::{ADD_ZONE, SET_ZONE};
    use crate::persistence::documents::UNCONNECTED_ISLAND_AREA_BOARD_FORMAT;
    use crate::{ADD_DRAWING, CONNECT_PINS, DELETE_DRAWING, PLACE_RESISTOR, board::setup::LayerPurpose};

    let mut s = Session::default();
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    for x in [0, 25_400_000, 50_800_000] {
        apply(&mut s, PLACE_RESISTOR, json!({"x_nm":x,"y_nm":0}));
    }
    apply(&mut s, CONNECT_PINS, json!({"from":{"symbol":"symbol-2","terminal":"1"},"to":{"symbol":"symbol-3","terminal":"1"}}));
    apply(&mut s, INITIALIZE_BOARD_SETUP, json!({"copper_layers":2,"resolve_existing_footprints":true}));
    let (copper, outline) = {
        let board = s.project().unwrap().boards().next().unwrap();
        let layers = board.layers();
        let copper = layers.iter().find(|layer| layer.purpose == LayerPurpose::Copper).unwrap().id;
        (copper, layers.iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id)
    };
    let anchor = s.project().unwrap().inspect_net_registry().unwrap()["nets"][0]["anchor"].clone();
    let points = json!([{"x_nm":5_000_000,"y_nm":-2_000_000},{"x_nm":9_000_000,"y_nm":-2_000_000},{"x_nm":9_000_000,"y_nm":2_000_000},{"x_nm":5_000_000,"y_nm":2_000_000}]);
    apply(
        &mut s,
        ADD_ZONE,
        json!({"layer":copper,"points":points,"options":crate::board::zones::Options::default(),"target":{"kind":"derived","anchor":anchor}}),
    );
    let zone = s.project().unwrap().board.zones[0].clone();
    let limited = crate::board::zones::Options {
        min_unconnected_island_area_nm2: 2_000_000_000_000,
        remove_unconnected_islands: false,
        ..zone.options.clone()
    };
    apply(&mut s, SET_ZONE, json!({"zone":zone.id,"options":limited}));
    let flat = documents(&s);
    assert_eq!(board_format(&flat), UNCONNECTED_ISLAND_AREA_BOARD_FORMAT);
    assert_round_trip(&s, &flat);

    let arcs: Vec<Value> = [0, 1].map(|edge| json!({"edge":edge,"center":{"x_nm":10_000_000,"y_nm":0},"direction":"clockwise"})).into();
    let circle = json!({
        "layer":outline,
        "points":[{"x_nm":0,"y_nm":0},{"x_nm":20_000_000,"y_nm":0}],
        "closed":true,
        "arcs":arcs,
    });
    apply(&mut s, ADD_DRAWING, circle.clone());
    let combined = documents(&s);
    assert_eq!(board_format(&combined), CURVED_DRAWING_BOARD_FORMAT);
    assert_round_trip(&s, &combined);
    let reopened = decode_documents(&combined).unwrap();
    assert_eq!(reopened.board.zones[0].options.min_unconnected_island_area_nm2, 2_000_000_000_000);
    assert!(reopened.board.drawings.as_ref().unwrap().items.iter().any(|item| item.closed && item.arcs.len() == 2 && item.layer == outline));
    let as_73 = with_board_header(&combined, CURVED_DRAWING_BOARD_FORMAT, UNCONNECTED_ISLAND_AREA_BOARD_FORMAT);
    assert!(decode_documents(&as_73).unwrap_err().contains("curved drawings require"));

    // A minimum width on the same zone moves the board without the outline to format 82; the
    // curved outline keeps it at 76.
    let both = crate::board::zones::Options { min_width_nm: 150_000, ..s.project().unwrap().board.zones[0].options.clone() };
    apply(&mut s, SET_ZONE, json!({"zone":zone.id,"options":both}));
    let curved_both = documents(&s);
    assert_eq!(board_format(&curved_both), CURVED_DRAWING_BOARD_FORMAT);
    assert_round_trip(&s, &curved_both);
    let reopened = decode_documents(&curved_both).unwrap();
    assert_eq!(reopened.board.zones[0].options.min_width_nm, 150_000);
    assert_eq!(reopened.board.zones[0].options.min_unconnected_island_area_nm2, 2_000_000_000_000);

    let drawing = s.project().unwrap().board.drawings.as_ref().unwrap().items.iter().find(|item| !item.arcs.is_empty()).unwrap().id;
    apply(&mut s, DELETE_DRAWING, json!({"drawing":drawing}));
    let restored = documents(&s);
    assert_eq!(board_format(&restored), COMBINED_ISLAND_AREA_BOARD_FORMAT);
    assert_round_trip(&s, &restored);
}
