//! Practical library construction and failed-batch regressions.
use super::*;
use crate::{
    library_graphics::{Fill, Geometry, Graphic, Transform},
    schematic::{PinOrientation, PinStyle},
};
fn p(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}
fn apply(s: &mut Session, action: Action) {
    s.execute(s.revision(), action).unwrap();
}
/// An eight-pin symbol can be arrayed, mirrored and saved with editable pin appearance intact.
#[test]
fn symbol_arrays_keep_unique_terminals_and_integrated_leads() {
    let mut s = Session::new(Item::new(Kind::Symbol).unwrap(), false).unwrap();
    apply(&mut s, Action::Delete { objects: vec![3] });
    let Primitive::Pin { mut appearance, number, name, electrical_type, alternates, at } = s.snapshot().objects[&1].clone() else { panic!() };
    appearance.as_mut().unwrap().style = PinStyle::InvertedClock;
    apply(&mut s, Action::Replace { object: 1, primitive: Primitive::Pin { appearance, number, name, electrical_type, alternates, at } });
    apply(&mut s, Action::Array { objects: vec![1], columns: 1, rows: 4, column_step: p(0, 0), row_step: p(0, 2_540_000), numbering: None });
    let ids: Vec<_> = s.snapshot().objects.iter().filter(|(_, v)| matches!(v, Primitive::Pin { .. })).map(|(id, _)| *id).collect();
    apply(&mut s, Action::Duplicate { objects: ids.clone(), offset: p(10_160_000, 0) });
    let right: Vec<_> = s.snapshot().objects.keys().filter(|id| !ids.contains(id) && **id != 2).copied().collect();
    apply(
        &mut s,
        Action::Transform {
            objects: right,
            transform: Transform { pivot: p(5_080_000, 0), offset: p(0, 0), quarter_turns: 0, mirror_x: true, mirror_y: false },
        },
    );
    let item = Item::decode(&s.snapshot().encode().unwrap()).unwrap();
    let definition = library::parse_symbol(&item.export_native().unwrap().to_string()).unwrap();
    assert_eq!(definition.pins().len(), 8);
    let numbers: std::collections::BTreeSet<_> = definition.pins().iter().map(|p| p.number.as_str()).collect();
    assert_eq!(numbers.len(), 8);
    for pin in definition.pins() {
        let a = pin.appearance.as_ref().unwrap();
        assert_eq!(a.style, PinStyle::InvertedClock);
        assert_eq!(a.orientation, if pin.offset.x_nm < 0 { PinOrientation::Right } else { PinOrientation::Left });
        assert!(a.graphics(pin.offset, &pin.number, pin.name.as_deref()).len() >= 4);
    }
    assert_eq!(item.encode().unwrap(), Item::decode(&item.encode().unwrap()).unwrap().encode().unwrap());
}
#[test]
fn exact_symbol_editor_accepts_the_full_native_unit_capacity() {
    let terminals: Vec<_> = (1..=crate::library::MAX_TERMINALS).map(|index| json!({"id": index.to_string(), "electrical_type": "passive"})).collect();
    let pins: Vec<_> =
        (1..=crate::library::MAX_TERMINALS).map(|index| json!({"terminal": index.to_string(), "at_nm": [index * 10_000, 0]})).collect();
    let drawing: Vec<_> =
        (1..=library::MAX_SHAPES).map(|index| json!({"type": "line", "from_nm": [0, index * 10_000], "to_nm": [100_000, index * 10_000]})).collect();
    let native = json!({
        "format": library::SYMBOL_FORMAT_V6,
        "library": "test-library",
        "id": "dense",
        "revision": 1,
        "name": "Dense symbol",
        "reference_prefix": "U",
        "default_value": "Dense",
        "terminals": terminals,
        "units": [
            {"id": "marker", "drawing": [], "pins": []},
            {"id": "dense", "drawing": drawing, "pins": pins}
        ]
    });
    let definition = library::read_saved_copy(native.clone()).unwrap();
    for open in [Item::edit_symbol, Item::from_symbol] {
        let item = open(&definition).unwrap();
        let mut editor = Session::new(item, false).unwrap();
        apply(&mut editor, Action::SelectUnit { unit: "dense".into() });
        let edited = editor.snapshot().native().unwrap();
        assert!(edited["units"] == native["units"], "editing must preserve the two units and their geometry");
        assert!(edited["terminals"] == native["terminals"], "editing must preserve all logical terminals");
    }
}

/// Alphanumeric oval plated pads and layered editable curves survive native and editor round trips.
#[test]
fn footprint_arrays_and_layered_artwork_roundtrip() {
    let mut s = Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    apply(&mut s, Action::Delete { objects: vec![2, 3] });
    let Primitive::Pad { mut pad } = s.snapshot().objects[&1].clone() else { panic!() };
    pad.number = "A1".into();
    pad.shape = footprint::PadShape::Oval;
    pad.corner_radius_nm = 0;
    pad.width_nm = 1_600_000;
    pad.height_nm = 2_000_000;
    pad.copper = footprint::CopperBinding::AllCopper;
    pad.drill_nm = Some(800_000);
    apply(&mut s, Action::Replace { object: 1, primitive: Primitive::Pad { pad } });
    apply(&mut s, Action::Array { objects: vec![1], columns: 2, rows: 4, column_step: p(7_620_000, 0), row_step: p(0, 2_540_000), numbering: None });
    let geometries = [
        Geometry::Rectangle { min: p(-2_000_000, -2_000_000), max: p(9_000_000, 10_000_000) },
        Geometry::Arc { center: p(3_000_000, 0), radius_nm: 1_000_000, start_degrees: 0, sweep_degrees: 180 },
        Geometry::Text { at: p(3_000_000, 10_000_000), text: "DIP8".into(), height_nm: 1_000_000, rotation: 0, align: TextAlign::Middle },
    ];
    for (purpose, geometry) in [footprint::GraphicPurpose::Courtyard, footprint::GraphicPurpose::Silkscreen, footprint::GraphicPurpose::Fabrication]
        .into_iter()
        .zip(geometries)
    {
        apply(
            &mut s,
            Action::Insert {
                primitive: Primitive::Artwork {
                    artwork: footprint::Artwork {
                        purpose,
                        graphic: Graphic { geometry, stroke_nm: 150_000, fill: Fill::None },
                        height_min_nm: None,
                        height_max_nm: None,
                    },
                },
            },
        );
    }
    let item = Item::decode(&s.snapshot().encode().unwrap()).unwrap();
    let definition: footprint::FootprintDefinition = serde_json::from_value(item.export_native().unwrap()).unwrap();
    definition.validate().unwrap();
    assert_eq!(definition.pads.len(), 8);
    assert_eq!(definition.artwork.len(), 3);
    assert_eq!(definition.pads.last().unwrap().number, "A8");
    assert!(definition.pads.iter().all(|p| p.shape == footprint::PadShape::Oval && p.drill_nm == Some(800_000)));
    assert_eq!(item.footprint().unwrap(), definition);
}
/// Rejected arrays (including errors after temporary allocations) consume neither IDs nor history.
#[test]
fn failed_batches_stale_edits_and_empty_drafts_are_safe() {
    let mut s = Session::new(Item::new(Kind::Symbol).unwrap(), false).unwrap();
    let before = s.snapshot();
    for (columns, step) in [(513, 2_540_000), (3, 300_000_000), (2, 0)] {
        assert!(
            s.execute(0, Action::Array { objects: vec![1], columns, rows: 1, column_step: p(step, 0), row_step: p(0, 0), numbering: None }).is_err()
        );
        assert_eq!(s.snapshot(), before);
        assert_eq!(s.revision(), 0);
        assert!(!s.can_undo());
    }
    apply(&mut s, Action::Duplicate { objects: vec![1], offset: p(0, 2_540_000) });
    assert!(s.snapshot().objects.contains_key(&4));
    assert!(s.execute(0, Action::Delete { objects: vec![4] }).is_err());
    apply(&mut s, Action::Undo);
    assert_eq!(s.snapshot().native().unwrap(), before.native().unwrap());
    apply(&mut s, Action::Delete { objects: vec![1, 2, 3] });
    let item = Item::decode(&s.snapshot().encode().unwrap()).unwrap();
    assert!(item.objects.is_empty());
    assert!(item.export_native().is_err());
    for kind in [Kind::Symbol, Kind::Footprint] {
        let mut s = Session::new(Item::new(kind).unwrap(), false).unwrap();
        apply(&mut s, Action::Delete { objects: vec![1, 2, 3] });
        assert!(Item::decode(&s.snapshot().encode().unwrap()).unwrap().objects.is_empty());
        assert!(s.snapshot().export_native().is_err());
    }
}
/// Number swaps are one atomic batch rather than a transient duplicate-terminal state.
#[test]
fn renumber_batch_and_legacy_fork_preserve_sources() {
    let mut s = Session::new(Item::new(Kind::Symbol).unwrap(), false).unwrap();
    let mut replacements = BTreeMap::new();
    for (id, number) in [(1, "2"), (3, "1")] {
        let mut pin = s.snapshot().objects[&id].clone();
        if let Primitive::Pin { number: n, .. } = &mut pin {
            *n = number.into();
        }
        replacements.insert(id, pin);
    }
    apply(&mut s, Action::ReplaceMany { primitives: replacements });
    assert!(matches!(&s.snapshot().objects[&1],Primitive::Pin { number,.. } if number == "2"));
    for source in library::basic_components().symbols() {
        let before = serde_json::to_value(library::saved_copy(source)).unwrap();
        let fork = Item::from_symbol(source).unwrap();
        assert!(
            fork.objects
                .values()
                .filter_map(|p| if let Primitive::Pin { appearance, .. } = p { Some(appearance) } else { None })
                .all(Option::is_some)
        );
        assert_eq!(serde_json::to_value(library::saved_copy(source)).unwrap(), before);
        fork.validate().unwrap();
    }
}

/// Older metadata forms omit category; only an explicit null requests removing the binding.
#[test]
fn metadata_omission_preserves_category_while_null_clears_it() {
    let definition = library::parse_symbol(include_str!("../../../../examples/native-parts/symbols/resistor.json")).unwrap();
    let mut item = Item::from_symbol(&definition).unwrap();
    item.license = "MIT OR Apache-2.0".into();
    let original = item.category.clone();
    assert!(original.is_some());
    let mut editor = Session::new(item, false).unwrap();
    for (settings, expected) in
        [(json!({"behavior":null,"defaults":null}), original), (json!({"behavior":null,"defaults":null,"category":null}), None)]
    {
        let snapshot = editor.snapshot();
        let action: Action = serde_json::from_value(json!({"operation":"metadata","name":snapshot.name,
            "license":snapshot.license,"source":snapshot.source,"reference_prefix":snapshot.reference_prefix,
            "default_value":snapshot.default_value,"symbol_settings":settings}))
        .unwrap();
        editor.execute(editor.revision(), action).unwrap();
        assert_eq!(editor.snapshot().category, expected);
        assert_eq!(Item::decode(&editor.snapshot().encode().unwrap()).unwrap().category, expected);
    }
}

/// A footprint draft with a fabrication body but no pads or holes is not exportable, but it still
/// resolves for editor previews and label defaults, centred on that body.
#[test]
fn draft_footprint_resolves_a_draft_without_pads() {
    let mut editor = Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    apply(&mut editor, Action::Delete { objects: vec![1, 2, 3] });
    let body = footprint::GraphicRect {
        purpose: footprint::GraphicPurpose::Fabrication,
        center: p(4_000_000, 0),
        width_nm: 1_600_000,
        height_nm: 800_000,
        rotation: 0,
        height_min_nm: None,
        height_max_nm: None,
    };
    apply(&mut editor, Action::Insert { primitive: Primitive::Outline { graphic: body } });
    let item = editor.snapshot();
    assert!(item.footprint().is_err(), "export still needs a pad or hole");
    let draft = item.draft_footprint().unwrap();
    assert!(draft.pads.is_empty());
    assert_eq!(draft.assembly_label().position, p(4_000_000, 0), "the default label sits on the fabrication body");
    assert!(Item::new(Kind::Symbol).unwrap().draft_footprint().is_err());
}

/// The Footprint Editor sets, changes and resets assembly label settings in one metadata edit
/// each. Omission preserves them, an empty record means the defaults, and the settings are an
/// optional record: neither the editor format nor the native format 22 changes.
#[test]
fn metadata_sets_changes_and_resets_assembly_label_settings() {
    let mut editor = Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    let edit = |editor: &mut Session, label: Option<Value>| {
        let snapshot = editor.snapshot();
        let mut action = json!({"operation":"metadata","name":snapshot.name,"license":snapshot.license,"source":snapshot.source,
            "reference_prefix":snapshot.reference_prefix,"default_value":snapshot.default_value});
        if let Some(label) = label {
            action["assembly_label"] = label;
        }
        let action: Action = serde_json::from_value(action).map_err(|error| error.to_string())?;
        editor.execute(editor.revision(), action)
    };
    assert_eq!(editor.snapshot().export_native().unwrap()["format"], "pcbcraft-footprint/22", "a new footprint uses format 22");
    edit(&mut editor, Some(json!({"rotation":90}))).unwrap();
    let added = editor.snapshot();
    assert_eq!(added.format, FORMAT);
    assert_eq!(added.assembly_label, Some(footprint::AssemblyLabel { rotation: Some(90), ..Default::default() }));
    assert_eq!(added.export_native().unwrap()["assembly_label"], json!({"rotation":90}));
    assert_eq!(Item::decode(&added.encode().unwrap()).unwrap(), *added);
    let position = Point { x_nm: 500_000, y_nm: 250_000 };
    edit(&mut editor, Some(json!({"position":position,"rotation":270,"size":{"height_nm":2_000_000,"stroke_width_nm":200_000}}))).unwrap();
    let label = editor.snapshot().assembly_label.unwrap();
    assert_eq!((label.position, label.rotation, label.size.unwrap().height_nm), (Some(position), Some(270), 2_000_000));
    edit(&mut editor, None).unwrap();
    assert_eq!(editor.snapshot().assembly_label, Some(label), "omission preserves the settings");
    let revision = editor.revision();
    for invalid in [json!({"size":{"height_nm":1_000_000,"stroke_width_nm":600_000}}), json!({"rotation":360})] {
        assert!(edit(&mut editor, Some(invalid)).is_err());
        assert_eq!(editor.revision(), revision, "refused settings leave the document unchanged");
    }
    for array in [json!([position, 90]), json!({"size":[2_000_000, 200_000]}), json!({"position":[500_000, 250_000]})] {
        let error = edit(&mut editor, Some(array)).unwrap_err();
        assert!(error.contains("expected an object"), "unexpected error: {error}");
        assert_eq!((editor.revision(), editor.snapshot().assembly_label), (revision, Some(label)), "a positional array is refused");
    }
    let mut stored: Value = serde_json::from_slice(&editor.snapshot().encode().unwrap()).unwrap();
    stored["assembly_label"]["size"] = json!([2_000_000, 200_000]);
    assert!(Item::decode(&serde_json::to_vec(&stored).unwrap()).is_err(), "the stored item refuses a positional size");
    stored["assembly_label"] = json!([position, 270]);
    assert!(Item::decode(&serde_json::to_vec(&stored).unwrap()).is_err(), "the stored item refuses a positional record");
    edit(&mut editor, Some(json!({}))).unwrap();
    assert_eq!(editor.snapshot().assembly_label, None, "empty settings are the defaults");
    edit(&mut editor, Some(json!({"rotation":90}))).unwrap();
    edit(&mut editor, Some(Value::Null)).unwrap();
    assert_eq!(editor.snapshot().format, FORMAT);
    let native = editor.snapshot().export_native().unwrap();
    assert_eq!(native["format"], "pcbcraft-footprint/22");
    assert!(native.get("assembly_label").is_none());
    let saved = String::from_utf8(editor.snapshot().encode().unwrap()).unwrap();
    assert!(!saved.contains("assembly_label"), "a reset leaves no field behind");
    editor.execute(editor.revision(), Action::Undo).unwrap();
    assert_eq!(editor.snapshot().assembly_label.and_then(|label| label.rotation), Some(90), "undo restores the settings in one step");
    editor.execute(editor.revision(), Action::Redo).unwrap();
    assert_eq!(editor.snapshot().assembly_label, None, "redo resets them again");
    let mut stored: Value = serde_json::from_slice(&editor.snapshot().encode().unwrap()).unwrap();
    stored["assembly_label"] = Value::Null;
    assert!(Item::decode(&serde_json::to_vec(&stored).unwrap()).is_err(), "the item has one spelling for no settings");
    let mut symbol = Session::new(Item::new(Kind::Symbol).unwrap(), false).unwrap();
    assert!(edit(&mut symbol, Some(json!({"rotation":90}))).is_err());
}

/// The Footprint Editor fills a closed silkscreen shape: the draft moves to item format 16 and
/// exports footprint format 23, and clearing the fill returns both to their earlier formats.
/// Fill on another layer is refused with its reason and leaves the document unchanged.
#[test]
fn footprint_editor_fills_closed_silkscreen_artwork() {
    let mut editor = Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    let triangle = |purpose, fill| Primitive::Artwork {
        artwork: footprint::Artwork::new(
            purpose,
            Graphic {
                geometry: Geometry::Polyline {
                    points: vec![p(-1_700_000, -1_500_000), p(-1_100_000, -1_500_000), p(-1_700_000, -900_000)],
                    closed: true,
                },
                stroke_nm: 120_000,
                fill,
            },
        ),
    };
    let before = editor.snapshot().format.clone();
    apply(&mut editor, Action::Insert { primitive: triangle(footprint::GraphicPurpose::Silkscreen, Fill::Solid) });
    let id = *editor.snapshot().objects.keys().next_back().unwrap();
    let filled = editor.snapshot();
    assert_eq!(filled.format, FILLED_SILK_ITEM_FORMAT);
    let native = filled.export_native().unwrap();
    assert_eq!(native["format"], footprint::FILLED_SILK_FORMAT);
    assert_eq!(native["artwork"][0]["graphic"]["fill"], "solid");
    assert_eq!(Item::decode(&filled.encode().unwrap()).unwrap(), *filled);

    let revision = editor.revision();
    let error = editor
        .execute(revision, Action::Replace { object: id, primitive: triangle(footprint::GraphicPurpose::Fabrication, Fill::Solid) })
        .unwrap_err();
    assert_eq!(error, format!("{}; this is a closed fabrication polyline", footprint::FILL_REFUSAL));
    assert_eq!(editor.revision(), revision, "a refused fill leaves the document unchanged");

    apply(&mut editor, Action::Replace { object: id, primitive: triangle(footprint::GraphicPurpose::Silkscreen, Fill::None) });
    assert_eq!(editor.snapshot().format, before);
    assert_eq!(editor.snapshot().export_native().unwrap()["format"], footprint::CURRENT_FORMAT);
}

/// The shared editor treats the role as one revision, including when another feature needs format 24.
#[test]
fn castellated_pad_history_copy_and_offline_round_trip() {
    use crate::board::{
        footprint_rule_area::{Restriction, RuleArea},
        padstack::CopperSelector,
    };
    let definition = footprint::basic_components("header-1x02-254").unwrap();
    let mut editor = Session::new(Item::edit_footprint(&definition).unwrap(), false).unwrap();
    let area = RuleArea {
        id: "shield".into(),
        name: None,
        boundary: vec![p(-1_000_000, -1_000_000), p(1_000_000, -1_000_000), p(0, 1_000_000)],
        holes: Vec::new(),
        layers: vec![CopperSelector::Mounting],
        disallow: vec![Restriction::Tracks],
        allow_pad_nets: vec!["1".into()],
    };
    apply(&mut editor, Action::SetFootprintRuleAreas { rule_areas: vec![area] });
    let before = editor.snapshot();
    let (object, mut pad) = before
        .objects
        .iter()
        .find_map(|(&id, primitive)| match primitive {
            Primitive::Pad { pad } => Some((id, pad.clone())),
            _ => None,
        })
        .expect("header has a plated pad");
    pad.castellated = true;
    let revision = editor.revision();
    assert_eq!(editor.execute(revision, Action::Replace { object, primitive: Primitive::Pad { pad } }).unwrap(), revision + 1);
    let marked = editor.snapshot();
    assert!(editor.execute(revision, Action::Undo).is_err());
    assert_eq!(editor.snapshot(), marked);
    apply(&mut editor, Action::Undo);
    // Undo restores the definition, not the draft's non-rewinding allocation watermark.
    assert_eq!(editor.snapshot().export_native().unwrap(), before.export_native().unwrap());
    assert_eq!(editor.snapshot().format, PAD_NET_AREA_ITEM_FORMAT);
    apply(&mut editor, Action::Redo);
    let bytes = marked.encode().unwrap();
    assert_eq!(editor.snapshot().encode().unwrap(), bytes);
    assert_eq!(Item::decode(&bytes).unwrap().encode().unwrap(), bytes);
    // The earlier pad-net format cannot carry the role, even when it supports the rest of the draft.
    let mut downgraded: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(downgraded["format"], CASTELLATED_ITEM_FORMAT);
    downgraded["format"] = json!(PAD_NET_AREA_ITEM_FORMAT);
    assert!(Item::decode(&serde_json::to_vec(&downgraded).unwrap()).is_err());
    let native = footprint::write_saved(&marked.footprint().unwrap()).unwrap();
    let reopened = footprint::read_saved(&native).unwrap();
    assert_eq!(footprint::write_saved(&reopened).unwrap(), native);
    assert_eq!(reopened.format, footprint::CASTELLATED_FORMAT);
    assert_eq!(Item::from_footprint(&reopened).unwrap().footprint().unwrap().pads, reopened.pads);
    apply(&mut editor, Action::Duplicate { objects: vec![object], offset: p(5_000_000, 0) });
    assert_eq!(editor.snapshot().footprint().unwrap().pads.iter().filter(|pad| pad.castellated).count(), 2);
}

/// A rule area that allows pad nets moves the draft to item format 17 and exports footprint
/// format 24. The pad it names cannot be removed while the area needs it.
#[test]
fn footprint_editor_keeps_the_pads_a_rule_area_allows() {
    use crate::board::{
        footprint_rule_area::{Restriction, RuleArea},
        padstack::CopperSelector,
    };
    let definition = footprint::basic_components("resistor-0402").unwrap();
    let mut editor = Session::new(Item::edit_footprint(&definition).unwrap(), false).unwrap();
    let before = editor.snapshot().format.clone();
    let area = |pads: &[&str]| RuleArea {
        id: "shield".into(),
        name: None,
        boundary: vec![p(-1_000_000, -1_000_000), p(1_000_000, -1_000_000), p(0, 1_000_000)],
        holes: Vec::new(),
        layers: vec![CopperSelector::Mounting],
        disallow: vec![Restriction::Tracks],
        allow_pad_nets: pads.iter().map(|pad| (*pad).to_owned()).collect(),
    };
    apply(&mut editor, Action::SetFootprintRuleAreas { rule_areas: vec![area(&["1"])] });
    let draft = editor.snapshot();
    assert_eq!(draft.format, PAD_NET_AREA_ITEM_FORMAT);
    let native = draft.export_native().unwrap();
    assert_eq!(native["format"], footprint::PAD_NET_AREA_FORMAT);
    assert_eq!(native["rule_areas"][0]["allow_pad_nets"], json!(["1"]));
    assert_eq!(Item::decode(&draft.encode().unwrap()).unwrap(), *draft);

    // An explicit null height bound means no bound, as in format 13. Older formats have no such key.
    let mut raised = (*draft).clone();
    let graphic = Graphic { geometry: Geometry::Circle { center: p(0, 0), radius_nm: 2_000_000 }, stroke_nm: 50_000, fill: Fill::None };
    let mut artwork = footprint::Artwork::new(footprint::GraphicPurpose::Courtyard, graphic);
    artwork.height_min_nm = Some(1_000_000);
    raised.allocation.object += 1;
    raised.objects.insert(raised.allocation.object, Primitive::Artwork { artwork });
    let text = serde_json::to_string(&raised).unwrap();
    let with_null = text.replace("\"height_min_nm\":1000000", "\"height_min_nm\":1000000,\"height_max_nm\":null");
    assert_ne!(with_null, text);
    let mut encoded: Value = serde_json::from_str(&with_null).unwrap();
    assert_eq!(Item::decode(&serde_json::to_vec(&encoded).unwrap()).unwrap(), raised);
    encoded["format"] = json!(WINDOWED_PASTE_ITEM_FORMAT);
    assert!(Item::decode(&serde_json::to_vec(&encoded).unwrap()).is_err());

    let revision = editor.revision();
    let error = editor.execute(revision, Action::SetFootprintRuleAreas { rule_areas: vec![area(&["1", "S1"])] }).unwrap_err();
    assert!(error.contains("allows the net of pad \"S1\""), "{error}");
    let pad = *draft.objects.iter().find(|(_, object)| matches!(object, Primitive::Pad { pad } if pad.number == "1")).unwrap().0;
    let error = editor.execute(revision, Action::Delete { objects: vec![pad] }).unwrap_err();
    assert!(error.contains("allows the net of pad \"1\""), "{error}");
    assert_eq!(editor.revision(), revision);

    apply(&mut editor, Action::SetFootprintRuleAreas { rule_areas: Vec::new() });
    assert_eq!(editor.snapshot().format, before);
}

/// Assembly label settings belong to footprints only, in every symbol editor format: a wide
/// symbol stays valid on its own and is refused once it carries label settings.
#[test]
fn wide_symbols_refuse_assembly_label_settings() {
    let mut symbol = Item::new(Kind::Symbol).unwrap();
    symbol.format = WIDE_SYMBOL_FORMAT.into();
    symbol.validate().unwrap();
    assert_eq!(Item::decode(&symbol.encode().unwrap()).unwrap().format, WIDE_SYMBOL_FORMAT);
    symbol.assembly_label = Some(footprint::AssemblyLabel { rotation: Some(90), ..Default::default() });
    assert!(symbol.validate().is_err(), "a wide symbol with assembly label settings is refused");
    assert!(symbol.encode().is_err(), "saving refuses it");
    assert!(Item::decode(&serde_json::to_vec(&symbol).unwrap()).is_err(), "reopening refuses it");
}

/// Done test: a 26 x 26 BGA (0.8 mm pitch, JEDEC skip set on per IPC-SM-782A Section 14.0 ¶4.5 / IPC-7351 §14.2.5)
/// generates A1..AF26 in one undoable step, previews via dry run, round-trips through save/reopen,
/// maps every ball to a matching terminal, and lists pads in natural order (A2 before A10, Y26 before AA1).
#[test]
fn bga_26x26_ball_grid_roundtrips_maps_and_sorts_naturally() {
    let mut s = Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    apply(&mut s, Action::Delete { objects: vec![2, 3] });
    let Primitive::Pad { mut pad } = s.snapshot().objects[&1].clone() else { panic!("seed pad expected") };
    pad.number = "1".into();
    pad.center = p(-10_000_000, -10_000_000);
    pad.width_nm = 400_000;
    pad.height_nm = 400_000;
    pad.shape = footprint::PadShape::Circle;
    pad.corner_radius_nm = 0;
    pad.copper = footprint::CopperBinding::ComponentSide;
    pad.drill_nm = None;
    apply(&mut s, Action::Replace { object: 1, primitive: Primitive::Pad { pad } });

    let before = s.snapshot();
    let before_rev = s.revision();
    let grid_action = Action::Array {
        objects: vec![1],
        columns: 26,
        rows: 26,
        column_step: p(800_000, 0),
        row_step: p(0, 800_000),
        numbering: Some(ArrayNumbering::BallGrid { skip_jedec: true }),
    };

    // Dry run returns a readable change record without mutating state or revision.
    let preview = s.preview(before_rev, grid_action.clone()).unwrap();
    assert!(preview.dry_run);
    assert!(preview.changed);
    assert_eq!(preview.before_revision, before_rev);
    assert_eq!(preview.after_revision, before_rev + 1);
    assert_eq!(preview.added_pads.len(), 675);
    assert_eq!(preview.renamed_pads, vec!["1 -> A1"]);
    assert_eq!(preview.added_pads.first().map(String::as_str), Some("A2"));
    assert_eq!(preview.added_pads.last().map(String::as_str), Some("AF26"));
    assert!(preview.summary.contains("26x26"));
    assert_eq!(s.snapshot(), before);
    assert_eq!(s.revision(), before_rev);

    // Applying commits in one undo step with the same readable record.
    let applied = s.execute_change(before_rev, grid_action).unwrap();
    assert!(!applied.dry_run);
    assert!(applied.changed);
    assert_eq!(applied.added_pads, preview.added_pads);
    assert_eq!(applied.renamed_pads, preview.renamed_pads);
    assert_eq!(s.snapshot().objects.len(), 676);

    // One undo step restores the exact pre-array document, and redo restores all 676 pads.
    apply(&mut s, Action::Undo);
    assert_eq!(s.snapshot().native().unwrap(), before.native().unwrap());
    apply(&mut s, Action::Redo);
    assert_eq!(s.snapshot().objects.len(), 676);

    // Save/reopen round-trip and native footprint export.
    let bytes = s.snapshot().encode().unwrap();
    let reopened_item = Item::decode(&bytes).unwrap();
    assert_eq!(reopened_item.encode().unwrap(), bytes);
    let mut native_fp = reopened_item.export_native().unwrap();
    native_fp["library"] = json!("bga-grid");
    native_fp["id"] = json!("bga-676");
    let definition: footprint::FootprintDefinition = serde_json::from_value(native_fp.clone()).unwrap();
    definition.validate().unwrap();
    assert_eq!(definition.pads.len(), 676);
    assert_eq!(definition.pads.first().map(|pad| pad.number.as_str()), Some("A1"));
    assert_eq!(definition.pads.last().map(|pad| pad.number.as_str()), Some("AF26"));
    for pad in &definition.pads {
        for forbidden in JEDEC_SKIP_LETTERS {
            assert!(!pad.number.contains(forbidden), "pad `{}` used skipped letter `{forbidden}`", pad.number);
        }
    }

    // Map every ball A1..AF26 to a matching terminal in a native part and verify catalog natural sort.
    let names: Vec<String> = definition.pads.iter().map(|pad| pad.number.clone()).collect();
    let units: Vec<_> = names
        .chunks(128)
        .enumerate()
        .map(|(unit, chunk)| {
            let pins: Vec<_> = chunk
                .iter()
                .enumerate()
                .map(|(index, name)| json!({"terminal":name,"at_nm":[(index as i64 % 16 - 8) * 1_270_000,(index as i64 / 16 - 4) * 1_270_000]}))
                .collect();
            json!({"id":format!("u{}", unit + 1),"drawing":[{"type":"rect","min_nm":[-11_430_000,-6_350_000],"max_nm":[10_160_000,5_080_000]}],"pins":pins})
        })
        .collect();
    let terminals: Vec<_> = names.iter().map(|name| json!({"id":name,"electrical_type":"passive"})).collect();
    let symbol = json!({"format":"pcbcraft-symbol/4","id":"bga-676","revision":1,"name":"BGA 26x26","reference_prefix":"U",
        "default_value":"BGA676","terminals":terminals,"units":units});
    let mapping: serde_json::Map<_, _> = names.iter().map(|name| (name.clone(), json!([name]))).collect();
    let part = json!({"format":"pcbcraft-part/1","library":"bga-grid","id":"bga-676","revision":1,"name":"BGA 26x26",
        "license":"MIT OR Apache-2.0","source":{"kind":"original","reference":"Synthetic BGA fixture","locator":"bga-676"},
        "symbol":{"library":"bga-grid","id":"bga-676","revision":1},
        "packages":{"bga":{"name":"BGA-676","footprint":{"library":"bga-grid","id":"bga-676","revision":definition.revision},"mapping":mapping}}});
    let documents: crate::library::sources::Documents = [
        ("library.json", r#"{"format":"pcbcraft-library/1","id":"bga-grid","name":"BGA grid","license":"MIT OR Apache-2.0"}"#.to_owned()),
        ("symbols/bga-676.json", serde_json::to_string_pretty(&symbol).unwrap()),
        ("footprints/bga-676.json", serde_json::to_string_pretty(&native_fp).unwrap()),
        ("parts/bga-676.json", part.to_string()),
    ]
    .into_iter()
    .map(|(path, text)| (path.into(), text))
    .collect();
    let mut project_session = crate::Session::default();
    project_session.apply("project.new", &json!({"create_board":true})).unwrap();
    let loaded = project_session.execute(crate::library::sources::LOAD, &json!({"source":"bga-grid","documents":documents})).unwrap();
    let problems = &loaded.as_array().unwrap().iter().find(|src| src["source"] == "bga-grid").unwrap()["problems"];
    assert_eq!(problems, &json!([]));
    let resolved = project_session
        .execute(crate::library::sources::RESOLVE_PART, &json!({"library":"bga-grid","definition":"bga-676","definition_revision":1}))
        .unwrap();
    project_session
        .apply(
            "schematic.place_part",
            &json!({"library":"bga-grid","definition":"bga-676","definition_revision":1,"definition_digest":resolved["digest"],"x_nm":0,"y_nm":0,"expected_revision":project_session.revision()}),
        )
        .unwrap();
    let catalog = project_session.inspect()["footprint_catalog"].clone();
    let fp_entry = catalog.as_array().unwrap().iter().find(|entry| entry["library"] == "bga-grid" && entry["id"] == "bga-676").unwrap();
    let listed_pads: Vec<&str> = fp_entry["pads"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert_eq!(listed_pads.len(), 676);
    let pos = |label: &str| listed_pads.iter().position(|p| *p == label).unwrap();
    assert!(pos("A2") < pos("A10"), "natural sort must place A2 before A10");
    assert!(pos("Y26") < pos("AA1"), "natural sort must place Y26 before AA1");
    assert_eq!(listed_pads.first().copied(), Some("A1"));
    assert_eq!(listed_pads.last().copied(), Some("AF26"));

    // Unchanged project saves byte-identically across reopen.
    let saved = crate::persistence::encode_documents(project_session.snapshot().unwrap()).unwrap();
    let reopened_project = crate::persistence::decode_documents(&saved).unwrap();
    assert_eq!(crate::persistence::encode_documents(reopened_project).unwrap(), saved);
}

/// Disabling JEDEC skipping retains all 26 letters A..Z before wrapping to AA, AB...
#[test]
fn ball_grid_array_wraps_past_z_when_jedec_skip_is_disabled() {
    let mut s = Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    apply(&mut s, Action::Delete { objects: vec![2, 3] });
    apply(
        &mut s,
        Action::Array {
            objects: vec![1],
            columns: 2,
            rows: 28,
            column_step: p(1_000_000, 0),
            row_step: p(0, 1_000_000),
            numbering: Some(ArrayNumbering::BallGrid { skip_jedec: false }),
        },
    );
    let def = s.snapshot().footprint().unwrap();
    let numbers: Vec<&str> = def.pads.iter().map(|pad| pad.number.as_str()).collect();
    assert_eq!(numbers.len(), 56);
    assert!(numbers.contains(&"I1"));
    assert!(numbers.contains(&"O1"));
    assert!(numbers.contains(&"Q1"));
    assert!(numbers.contains(&"S1"));
    assert!(numbers.contains(&"X1"));
    assert!(numbers.contains(&"Z2"));
    assert!(numbers.contains(&"AA1"));
    assert!(numbers.contains(&"AB2"));
}

fn largest_pair_array() -> Action {
    Action::Array { objects: vec![1, 2], columns: u16::MAX, rows: u16::MAX, column_step: p(800_000, 0), row_step: p(0, 800_000), numbering: None }
}

fn assert_array_refused(session: &mut Session, action: Action, expected: &str) {
    let before = session.snapshot();
    assert_eq!(session.preview(0, action.clone()).unwrap_err(), expected);
    assert_eq!(session.execute(0, action).unwrap_err(), expected);
    assert!(Arc::ptr_eq(&session.snapshot(), &before));
    assert_eq!(session.revision(), 0);
    assert!(!session.can_undo() && !session.can_redo());
}

/// Ball-grid and plain pad arrays enforce the pad limit before the primitive limit and report exact totals.
#[test]
fn ball_grid_append_reports_total_pads_atomically() {
    let footprint_with_pads = |count: usize| {
        let mut definition = Item::new(Kind::Footprint).unwrap().footprint().unwrap();
        let seed = definition.pads[0].clone();
        definition.pads = (0..count)
            .map(|i| footprint::RectPad {
                number: (i + 1).to_string(),
                center: p((i % 32) as i64 * 2_000_000, (i / 32) as i64 * 2_000_000),
                ..seed.clone()
            })
            .collect();
        definition.artwork.clear();
        definition.graphics.clear();
        Session::new(Item::from_footprint(&definition).unwrap(), false).unwrap()
    };

    let mut pair = footprint_with_pads(2);
    assert_array_refused(&mut pair, largest_pair_array(), "limit pads (1024) exceeded: count 8589672450");

    let mut almost_full = footprint_with_pads(1023);
    let circle = circular_array::Circle {
        center: p(0, 0),
        radius_nm: 5_000_000,
        count: 4,
        start_degrees: 0,
        direction: circular_array::Turn::Clockwise,
        rotate: true,
    };
    let action = Action::CircularArray { objects: vec![1], circle };
    assert_array_refused(&mut almost_full, action, "limit pads (1024) exceeded: count 1026");
    let action = Action::CircularArray { objects: vec![1, 2], circle };
    assert_array_refused(&mut almost_full, action, "limit pads (1024) exceeded: count 1029");

    // 1,024 existing pads + 2x1 (1,025) and 2x257 (1,537 > 1,536 primitives): both must name pads.
    let mut full = footprint_with_pads(footprint::MAX_PADS);
    let before_full = full.snapshot();
    for (columns, rows, row_step, expected) in
        [(2, 1, p(0, 0), "limit pads (1024) exceeded: count 1025"), (2, 257, p(0, 800_000), "limit pads (1024) exceeded: count 1537")]
    {
        for numbering in [Some(ArrayNumbering::BallGrid { skip_jedec: true }), None] {
            let action = Action::Array { objects: vec![1], columns, rows, column_step: p(800_000, 0), row_step, numbering };
            assert_eq!(full.preview(0, action.clone()).unwrap_err(), expected);
            assert_eq!(full.execute(0, action).unwrap_err(), expected);
            assert!(Arc::ptr_eq(&full.snapshot(), &before_full));
            assert_eq!(full.revision(), 0);
            assert!(!full.can_undo() && !full.can_redo());
        }
    }

    // 32x33 on 1 pad (1,056) and on 500 pads (1,555): BallGrid and plain Array agree on exact totals.
    for (existing, expected) in [(1, "limit pads (1024) exceeded: count 1056"), (500, "limit pads (1024) exceeded: count 1555")] {
        let mut s = footprint_with_pads(existing);
        let before = s.snapshot();
        for numbering in [Some(ArrayNumbering::BallGrid { skip_jedec: true }), None] {
            let action = Action::Array { objects: vec![1], columns: 32, rows: 33, column_step: p(800_000, 0), row_step: p(0, 800_000), numbering };
            assert_eq!(s.preview(0, action.clone()).unwrap_err(), expected);
            assert_eq!(s.execute(0, action).unwrap_err(), expected);
            assert!(Arc::ptr_eq(&s.snapshot(), &before));
            assert_eq!(s.revision(), 0);
            assert!(!s.can_undo() && !s.can_redo());
        }
    }
}

/// Invalid ball-grid requests (zero dimensions, oversized grids, zero steps, non-pad or multi-object
/// selections, symbol documents and pad-name collisions) fail atomically with zero state change.
#[test]
fn ball_grid_array_refuses_bad_grids_atomically() {
    let mut s = Session::new(Item::new(Kind::Footprint).unwrap(), false).unwrap();
    let before = s.snapshot();
    let bad_actions = [
        // Zero rows or columns
        (
            Action::Array {
                objects: vec![1],
                columns: 0,
                rows: 4,
                column_step: p(800_000, 0),
                row_step: p(0, 800_000),
                numbering: Some(ArrayNumbering::BallGrid { skip_jedec: true }),
            },
            "Ball-grid dimensions must both be at least 1.",
        ),
        (
            Action::Array {
                objects: vec![1],
                columns: 4,
                rows: 0,
                column_step: p(800_000, 0),
                row_step: p(0, 800_000),
                numbering: Some(ArrayNumbering::BallGrid { skip_jedec: true }),
            },
            "Ball-grid dimensions must both be at least 1.",
        ),
        // Exceeds 1,024 pad limit (2 existing pads + 33 * 32 - 1 = 1057)
        (
            Action::Array {
                objects: vec![1],
                columns: 32,
                rows: 33,
                column_step: p(800_000, 0),
                row_step: p(0, 800_000),
                numbering: Some(ArrayNumbering::BallGrid { skip_jedec: true }),
            },
            "limit pads (1024) exceeded: count 1057",
        ),
        // Zero step along multi-cell axis
        (
            Action::Array {
                objects: vec![1],
                columns: 2,
                rows: 2,
                column_step: p(0, 0),
                row_step: p(0, 800_000),
                numbering: Some(ArrayNumbering::BallGrid { skip_jedec: true }),
            },
            "must be nonzero along any axis",
        ),
        // Multi-object selection
        (
            Action::Array {
                objects: vec![1, 2],
                columns: 2,
                rows: 2,
                column_step: p(800_000, 0),
                row_step: p(0, 800_000),
                numbering: Some(ArrayNumbering::BallGrid { skip_jedec: true }),
            },
            "requires selecting a single pad",
        ),
        // Non-pad selection (object 3 is an outline)
        (
            Action::Array {
                objects: vec![3],
                columns: 2,
                rows: 2,
                column_step: p(800_000, 0),
                row_step: p(0, 800_000),
                numbering: Some(ArrayNumbering::BallGrid { skip_jedec: true }),
            },
            "requires selecting a single pad",
        ),
    ];
    for (action, expected) in bad_actions {
        let preview_err = s.preview(0, action.clone()).unwrap_err();
        assert!(preview_err.contains(expected), "expected `{expected}` in `{preview_err}`");
        let execute_err = s.execute(0, action).unwrap_err();
        assert!(execute_err.contains(expected), "expected `{expected}` in `{execute_err}`");
        assert_eq!(s.snapshot(), before);
        assert_eq!(s.revision(), 0);
        assert!(!s.can_undo());
    }
    // Symbol document refuses ball-grid numbering
    let mut sym = Session::new(Item::new(Kind::Symbol).unwrap(), false).unwrap();
    let sym_before = sym.snapshot();
    let sym_err = sym
        .execute(
            0,
            Action::Array {
                objects: vec![1],
                columns: 2,
                rows: 2,
                column_step: p(2_540_000, 0),
                row_step: p(0, 2_540_000),
                numbering: Some(ArrayNumbering::BallGrid { skip_jedec: true }),
            },
        )
        .unwrap_err();
    assert!(sym_err.contains("only supported for footprint definitions"), "unexpected symbol error: {sym_err}");
    assert_eq!(sym.snapshot(), sym_before);
    assert_eq!(sym.revision(), 0);

    // Collision with an existing pad named A2 is refused atomically
    let Primitive::Pad { mut pad } = s.snapshot().objects[&2].clone() else { panic!("pad 2 expected") };
    pad.number = "A2".into();
    apply(&mut s, Action::Replace { object: 2, primitive: Primitive::Pad { pad } });
    let before_collision = s.snapshot();
    let rev_before = s.revision();
    let collision_err = s
        .execute(
            rev_before,
            Action::Array {
                objects: vec![1],
                columns: 2,
                rows: 2,
                column_step: p(800_000, 0),
                row_step: p(0, 800_000),
                numbering: Some(ArrayNumbering::BallGrid { skip_jedec: true }),
            },
        )
        .unwrap_err();
    assert!(collision_err.contains("is already used by another pad"), "unexpected collision error: {collision_err}");
    assert_eq!(s.snapshot(), before_collision);
    assert_eq!(s.revision(), rev_before);
}

/// Symbol authoring enforces `MAX_TERMINALS` before `max_objects()` across Insert, Paste,
/// Duplicate, and Array (1,280-object full capacity, 0-shape large batches, and multi-unit
/// symbols with shared terminals).
#[test]
fn symbol_terminal_limits_take_precedence_atomically() {
    let assert_refused = |session: &mut Session, action: Action, expected: &str| {
        let before = session.snapshot();
        let rev = session.revision();
        let can_undo = session.can_undo();
        let can_redo = session.can_redo();
        assert_eq!(session.preview(rev, action.clone()).unwrap_err(), expected);
        assert_eq!(session.execute(rev, action).unwrap_err(), expected);
        assert!(Arc::ptr_eq(&session.snapshot(), &before));
        assert_eq!(session.revision(), rev);
        assert_eq!(session.can_undo(), can_undo);
        assert_eq!(session.can_redo(), can_redo);
    };
    let make_pin = |number: &str, at: Point| Primitive::Pin {
        number: number.into(),
        name: None,
        electrical_type: ElectricalType::Passive,
        alternates: Vec::new(),
        at,
        appearance: None,
    };
    let exact_symbol = |pin_count: usize, shape_count: usize| {
        let terminals: Vec<_> = (1..=pin_count).map(|index| json!({"id": index.to_string(), "electrical_type": "passive"})).collect();
        let pins: Vec<_> = (1..=pin_count).map(|index| json!({"terminal": index.to_string(), "at_nm": [index * 10_000, 0]})).collect();
        let drawing: Vec<_> =
            (1..=shape_count).map(|index| json!({"type": "line", "from_nm": [0, index * 10_000], "to_nm": [100_000, index * 10_000]})).collect();
        let native = json!({
            "format": library::SYMBOL_FORMAT_V6,
            "library": "test-library",
            "id": "dense",
            "revision": 1,
            "name": "Dense symbol",
            "reference_prefix": "U",
            "default_value": "Dense",
            "terminals": terminals,
            "units": [
                {"id": "dense", "drawing": drawing, "pins": pins},
                {"id": "marker", "drawing": [], "pins": []}
            ]
        });
        let definition = library::read_saved_copy(native).unwrap();
        Session::new(Item::from_symbol(&definition).unwrap(), false).unwrap()
    };

    let mut pair = exact_symbol(2, 0);
    assert_array_refused(&mut pair, largest_pair_array(), "limit terminals (1024) exceeded: count 8589672450");

    // 1. Full-capacity 1,280-object exact symbol (1,024 pins + 256 shapes).
    let mut full = exact_symbol(library::MAX_TERMINALS, library::MAX_SHAPES);
    assert_eq!(full.snapshot().objects.len(), MAX_EXACT_SYMBOL_OBJECTS);
    let first_pin_id = *full.snapshot().objects.iter().find(|(_, v)| matches!(v, Primitive::Pin { .. })).unwrap().0;
    let extra_pin = make_pin("1025", p(0, 100_000));
    let one_over = "limit terminals (1024) exceeded: count 1025";
    assert_refused(&mut full, Action::Insert { primitive: extra_pin.clone() }, one_over);
    assert_refused(&mut full, Action::Paste { primitives: vec![extra_pin.clone()], offset: p(0, 50_000) }, one_over);
    assert_refused(&mut full, Action::Duplicate { objects: vec![first_pin_id], offset: p(0, 50_000) }, one_over);
    for numbering in [None, Some(ArrayNumbering::Sequential)] {
        assert_refused(
            &mut full,
            Action::Array { objects: vec![first_pin_id], columns: 2, rows: 1, column_step: p(50_000, 0), row_step: p(0, 0), numbering },
            one_over,
        );
    }
    // Adding a non-pin shape at 1,280 objects does not claim a terminal overflow.
    assert_refused(
        &mut full,
        Action::Insert { primitive: Primitive::Line { from: p(0, -100_000), to: p(100_000, -100_000) } },
        "Invalid or oversized native library item.",
    );

    // 2. 0-shape symbols where Array / Paste / Duplicate cross both 1,024 terminals and 1,280 primitives.
    let mut bare_full = exact_symbol(library::MAX_TERMINALS, 0);
    assert_eq!(bare_full.snapshot().objects.len(), library::MAX_TERMINALS);
    let bare_pin_ids: Vec<u64> = bare_full.snapshot().objects.keys().copied().take(257).collect();
    let paste_pins: Vec<Primitive> = (0..257).map(|i| make_pin("1", p(i as i64 * 10_000, 100_000))).collect();
    let expected_1281 = "limit terminals (1024) exceeded: count 1281";
    assert_refused(
        &mut bare_full,
        Action::Array { objects: vec![bare_pin_ids[0]], columns: 2, rows: 129, column_step: p(50_000, 0), row_step: p(0, 50_000), numbering: None },
        expected_1281,
    );
    assert_refused(&mut bare_full, Action::Paste { primitives: paste_pins, offset: p(0, 50_000) }, expected_1281);
    assert_refused(&mut bare_full, Action::Duplicate { objects: bare_pin_ids, offset: p(0, 50_000) }, expected_1281);

    let mut half = exact_symbol(500, 0);
    let half_pin_id = *half.snapshot().objects.keys().next().unwrap();
    assert_refused(
        &mut half,
        Action::Array { objects: vec![half_pin_id], columns: 32, rows: 33, column_step: p(50_000, 0), row_step: p(0, 50_000), numbering: None },
        "limit terminals (1024) exceeded: count 1555",
    );

    // 3. Multi-unit symbol: 600 pins on active unit `a`, 424 distinct + 10 shared pins on unit `b` (1,024 distinct terminals).
    let terminals: Vec<_> = (1..=library::MAX_TERMINALS).map(|index| json!({"id": index.to_string(), "electrical_type": "passive"})).collect();
    let pins_a: Vec<_> = (1..=600).map(|index| json!({"terminal": index.to_string(), "at_nm": [index * 10_000, 0]})).collect();
    let pins_b: Vec<_> = (601..=library::MAX_TERMINALS)
        .map(|index| json!({"terminal": index.to_string(), "at_nm": [index * 10_000, 0]}))
        .chain((1..=10).map(|index| json!({"terminal": index.to_string(), "at_nm": [index * 10_000, 100_000]})))
        .collect();
    let multi_native = json!({
        "format": library::SYMBOL_FORMAT_V6,
        "library": "test-library",
        "id": "multi-dense",
        "revision": 1,
        "name": "Multi-unit dense symbol",
        "reference_prefix": "U",
        "default_value": "MultiDense",
        "terminals": terminals,
        "units": [
            {"id": "a", "drawing": [], "pins": pins_a},
            {"id": "b", "drawing": [], "pins": pins_b}
        ]
    });
    let mut multi = Session::new(Item::from_symbol(&library::read_saved_copy(multi_native).unwrap()).unwrap(), false).unwrap();
    let multi_pin_id = *multi.snapshot().objects.keys().next().unwrap();
    // Inserting an already-existing terminal (`601`) on unit `a` preserves 1,024 distinct terminals and succeeds in preview.
    let shared_preview = multi.preview(0, Action::Insert { primitive: make_pin("601", p(0, 100_000)) }).unwrap();
    assert!(shared_preview.changed);
    assert_refused(&mut multi, Action::Insert { primitive: extra_pin.clone() }, one_over);
    assert_refused(&mut multi, Action::Paste { primitives: vec![extra_pin], offset: p(0, 50_000) }, one_over);
    assert_refused(&mut multi, Action::Duplicate { objects: vec![multi_pin_id], offset: p(0, 50_000) }, one_over);
    assert_refused(
        &mut multi,
        Action::Array { objects: vec![multi_pin_id], columns: 2, rows: 1, column_step: p(50_000, 0), row_step: p(0, 0), numbering: None },
        one_over,
    );
}

/// Adding a pad to a full-capacity 1,536-object footprint names `pads` across Insert, Paste,
/// Duplicate, and Array, while adding a non-pad still reports the envelope primitive limit.
#[test]
fn full_capacity_footprint_insert_names_pad_limit_atomically() {
    let mut definition = Item::new(Kind::Footprint).unwrap().footprint().unwrap();
    let seed = definition.pads[0].clone();
    definition.format = footprint::CURRENT_FORMAT.into();
    definition.pads = (0..footprint::MAX_PADS)
        .map(|i| footprint::RectPad {
            number: (i + 1).to_string(),
            center: p((i % 32) as i64 * 2_000_000, (i / 32) as i64 * 2_000_000),
            ..seed.clone()
        })
        .collect();
    definition.artwork = (0..footprint::MAX_ARTWORK)
        .map(|i| footprint::Artwork {
            purpose: footprint::GraphicPurpose::Fabrication,
            height_min_nm: None,
            height_max_nm: None,
            graphic: Graphic {
                geometry: Geometry::Line { from: p(0, i as i64 * 10_000), to: p(100_000, i as i64 * 10_000) },
                stroke_nm: 150_000,
                fill: Fill::None,
            },
        })
        .collect();
    definition.non_plated_holes = (0..128)
        .map(|i| footprint::CircularNpth {
            center: p(i as i64 * 100_000, -10_000_000),
            diameter_nm: 1_000_000,
            machining: Vec::new(),
            finished_hole: None,
        })
        .collect();
    definition.graphics = (0..64)
        .map(|i| footprint::GraphicRect {
            purpose: footprint::GraphicPurpose::Fabrication,
            height_min_nm: None,
            height_max_nm: None,
            center: p(i as i64 * 100_000, -20_000_000),
            width_nm: 1_000_000,
            height_nm: 1_000_000,
            rotation: 0,
        })
        .collect();
    definition.silkscreen = (0..64)
        .map(|i| footprint::SilkPath {
            points: vec![p(0, -(30_000_000 + i as i64 * 10_000)), p(100_000, -(30_000_000 + i as i64 * 10_000))],
            closed: false,
        })
        .collect();
    let mut full = Session::new(Item::from_footprint(&definition).unwrap(), false).unwrap();
    assert_eq!(full.snapshot().objects.len(), MAX_FOOTPRINT_OBJECTS);

    let before = full.snapshot();
    let extra_pad = Primitive::Pad { pad: footprint::RectPad { number: "1025".into(), center: p(0, -40_000_000), ..seed } };
    let expected = "limit pads (1024) exceeded: count 1025";
    for action in [
        Action::Insert { primitive: extra_pad.clone() },
        Action::Paste { primitives: vec![extra_pad], offset: p(0, -1_000_000) },
        Action::Duplicate { objects: vec![1], offset: p(0, -1_000_000) },
        Action::Array { objects: vec![1], columns: 2, rows: 1, column_step: p(800_000, 0), row_step: p(0, 0), numbering: None },
        Action::Array {
            objects: vec![1],
            columns: 2,
            rows: 1,
            column_step: p(800_000, 0),
            row_step: p(0, 0),
            numbering: Some(ArrayNumbering::BallGrid { skip_jedec: true }),
        },
    ] {
        assert_eq!(full.preview(0, action.clone()).unwrap_err(), expected);
        assert_eq!(full.execute(0, action).unwrap_err(), expected);
        assert!(Arc::ptr_eq(&full.snapshot(), &before));
        assert_eq!(full.revision(), 0);
        assert!(!full.can_undo() && !full.can_redo());
    }

    // Inserting a non-pad at 1,536 objects still enforces the primitive cap without blaming pads.
    let hole = footprint::CircularNpth { center: p(0, -50_000_000), diameter_nm: 1_000_000, machining: Vec::new(), finished_hole: None };
    let extra_hole = Action::Insert { primitive: Primitive::NonPlatedHole { hole } };
    assert_eq!(full.preview(0, extra_hole.clone()).unwrap_err(), "Invalid or oversized native library item.");
    assert_eq!(full.execute(0, extra_hole).unwrap_err(), "Invalid or oversized native library item.");
    assert!(Arc::ptr_eq(&full.snapshot(), &before));
    assert_eq!(full.revision(), 0);
}
