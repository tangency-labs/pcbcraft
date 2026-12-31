use super::*;
use crate::{PLACE_RESISTOR, SET_SYMBOL_FIELDS, SheetTarget, persistence::encode_documents, schematic::GRID_NM};

/// Run one edit at the current revision.
fn run(s: &mut Session, command: &str, mut params: Value) -> Result<Value, CommandError> {
    params["expected_revision"] = json!(s.revision());
    s.execute(command, &params)
}

fn done(s: &mut Session, command: &str, params: Value) -> Value {
    run(s, command, params).unwrap_or_else(|error| panic!("{command}: {error}"))
}

/// A project with three sheets.
fn session() -> (Session, Vec<SheetTarget>) {
    let mut s = Session::default();
    s.execute("project.new", &json!({})).unwrap();
    for name in ["Sensors", "Memory"] {
        done(&mut s, crate::sheets::CREATE_SHEET, json!({"name":name}));
    }
    let sheets = s.project().unwrap().sheets().map(|sheet| sheet.target).collect();
    (s, sheets)
}

/// A resistor on `sheet` with a label on its first pin; returns the label's address.
fn labelled(s: &mut Session, sheet: SheetTarget, column: i64, name: &str, style: &str) -> String {
    done(s, PLACE_RESISTOR, json!({"sheet":sheet.id(),"x_nm":column * 20 * GRID_NM,"y_nm":0}));
    let at = s.project().unwrap().for_sheet(sheet).unwrap().symbols().last().unwrap().pins()[0];
    done(s, net_labels::ADD, json!({"sheet":sheet.id(),"name":name,"style":style,"x_nm":at.x_nm,"y_nm":at.y_nm}));
    s.project().unwrap().for_sheet(sheet).unwrap().net_labels().last().unwrap().object_id()
}

fn names(s: &Session) -> Vec<String> {
    s.project().unwrap().sheets.iter().flat_map(|sheet| sheet.net_labels.iter().map(|label| label.name.clone())).collect()
}

fn search(find: &str, replace: &str) -> Search {
    Search { find: find.into(), replace: replace.into(), kinds: Kind::ALL.into(), match_case: true, whole: false, sheet: None, items: None }
}

/// The acceptance case: a prefix on labels over three sheets changes exactly the listed rows,
/// the dry run lists the same changes without editing, and one undo restores every name.
#[test]
fn a_prefix_over_three_sheets_changes_the_listed_labels_in_one_undo_step() {
    let (mut s, sheets) = session();
    let ids: Vec<_> = sheets.iter().map(|&sheet| labelled(&mut s, sheet, 0, "SPI1_CLK", "local")).collect();
    labelled(&mut s, sheets[0], 1, "SPI2_CLK", "local");
    let before = s.snapshot().unwrap();
    let revision = s.revision();

    let all = done(&mut s, REPLACE_TEXT, json!({"find":"SPI1_","replace":"FLASH_","dry_run":true}));
    assert_eq!(all["text_replacement"]["changes"].as_array().unwrap().len(), 3);
    assert_eq!(all["text_replacement"]["changes"][1]["sheet_name"], "Sensors");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));

    let items = json!([{"id":ids[0]}, {"id":ids[2]}]);
    let listed = done(&mut s, REPLACE_TEXT, json!({"find":"SPI1_","replace":"FLASH_","items":items,"dry_run":true}));
    let applied = done(&mut s, REPLACE_TEXT, json!({"find":"SPI1_","replace":"FLASH_","items":items}));
    assert_eq!(applied["text_replacement"], listed["text_replacement"]);
    assert_eq!(applied["text_replacement"]["joined"]["count"], 0);
    assert_eq!(names(&s), ["FLASH_CLK", "SPI2_CLK", "SPI1_CLK", "FLASH_CLK"]);
    assert_eq!(s.revision(), revision + 1);

    s.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), encode_documents(before).unwrap());
}

/// A new name that another net already has joins the two, on the same sheet for local labels and
/// across sheets for global ones. Both the dry run and the applied edit say so.
#[test]
fn names_that_join_nets_are_reported() {
    let (mut s, sheets) = session();
    labelled(&mut s, sheets[0], 0, "SDA", "local");
    let other = labelled(&mut s, sheets[0], 1, "SDA_A", "local");
    labelled(&mut s, sheets[1], 0, "RESET", "global");
    let request = json!({"find":"_A","replace":"","dry_run":true});
    let reply = done(&mut s, REPLACE_TEXT, request);
    let joined = &reply["text_replacement"]["joined"];
    assert_eq!((&joined["count"], &joined["nets"][0]["net"], &joined["nets"][0]["count"]), (&json!(1), &json!("SDA"), &json!(2)));

    let found = s.project().unwrap().text_matches(&Search { items: Some([Address::new(other)].into()), ..search("SDA_A", "RESET") }).unwrap();
    assert!(s.project().unwrap().review_replacements(&found).joined.is_empty(), "a local label does not reach another sheet");

    labelled(&mut s, sheets[0], 2, "nRST", "global");
    let reply = done(&mut s, REPLACE_TEXT, json!({"find":"nRST","replace":"RESET"}));
    assert_eq!(reply["text_replacement"]["joined"]["count"], 1);
}

/// Renaming one of two global labels takes its net apart; renaming both keeps it whole.
#[test]
fn names_that_split_a_net_are_reported() {
    let (mut s, sheets) = session();
    let first = labelled(&mut s, sheets[0], 0, "CLK", "global");
    labelled(&mut s, sheets[1], 0, "CLK", "global");
    let reply = done(&mut s, REPLACE_TEXT, json!({"find":"CLK","replace":"MCLK","items":[{"id":first}],"dry_run":true}));
    let split = &reply["text_replacement"]["split"];
    assert_eq!(split["count"], 1);
    assert_eq!((&split["nets"][0]["net"], &split["nets"][0]["count"]), (&json!("CLK"), &json!(2)));
    let reply = done(&mut s, REPLACE_TEXT, json!({"find":"CLK","replace":"MCLK","dry_run":true}));
    assert_eq!(reply["text_replacement"]["split"]["count"], 0);
}

/// Kinds, one sheet, case and whole-text options each narrow the search.
#[test]
fn options_narrow_the_search() {
    let (mut s, sheets) = session();
    labelled(&mut s, sheets[0], 0, "spi_clk", "local");
    labelled(&mut s, sheets[1], 0, "SPI", "local");
    done(
        &mut s,
        crate::sheet_text::ADD,
        json!({"sheet":sheets[1].id(),"text":"SPI bus\nSPI mode 3","x_nm":0,"y_nm":20 * GRID_NM,"rotation":0,"height_nm":1_270_000,"align":"start"}),
    );
    let project = s.project().unwrap();
    let found = |search: Search| project.text_matches(&search).unwrap().into_iter().map(|found| found.new).collect::<Vec<_>>();
    assert_eq!(found(search("SPI", "QSPI")), ["QSPI", "QSPI bus\nQSPI mode 3"]);
    assert_eq!(found(Search { match_case: false, ..search("SPI", "QSPI") }), ["QSPI_clk", "QSPI", "QSPI bus\nQSPI mode 3"]);
    assert_eq!(found(Search { whole: true, ..search("SPI", "QSPI") }), ["QSPI"]);
    assert_eq!(found(Search { kinds: [Kind::Notes].into(), ..search("SPI", "QSPI") }), ["QSPI bus\nQSPI mode 3"]);
    assert_eq!(found(Search { sheet: Some(sheets[0].id()), match_case: false, ..search("SPI", "QSPI") }), ["QSPI_clk"]);
    assert!(found(search("SPI", "SPI")).is_empty(), "text that stays the same is no change");
}

/// Matches do not overlap, replaced text is not searched again, and case folding keeps to
/// whole characters.
#[test]
fn matching_walks_the_text_once() {
    let folded = |find: &str, replace: &str| Search { match_case: false, ..search(find, replace) };
    assert_eq!(search("AA", "A").replaced("AAAAA").as_deref(), Some("AAA"));
    assert_eq!(search("A", "AA").replaced("BAB").as_deref(), Some("BAAB"));
    assert_eq!(folded("ΩΜ", "x").replaced("10 ωμ").as_deref(), Some("10 x"));
    assert_eq!(folded("i", "x").replaced("İ"), None, "half of a folded character is no match");
    assert_eq!(search("B", "").replaced("AC"), None);
}

/// A part's Value and fields are edited on every unit's part once; its reference is not searched.
#[test]
fn part_values_and_fields_are_replaced() {
    let (mut s, sheets) = session();
    labelled(&mut s, sheets[0], 0, "A", "local");
    let symbol = s.project().unwrap().symbols()[0].id();
    let attributes = json!({"do_not_populate":false,"exclude_from_bom":false,"exclude_from_board":false,
        "exclude_from_simulation":false,"exclude_from_position_files":false});
    done(
        &mut s,
        SET_SYMBOL_FIELDS,
        json!({"sheet":sheets[0].id(),"symbol":symbol,"value":"R-OLD","metadata":{"fields":{"manufacturer":{"name":"Manufacturer","value":"OLD Corp"}},"attributes":attributes}}),
    );
    let reply = done(&mut s, REPLACE_TEXT, json!({"find":"OLD","replace":"NEW","kinds":["fields"]}));
    let changes = &reply["text_replacement"]["changes"];
    assert_eq!((&changes[0]["field"], &changes[0]["old"], &changes[0]["new"]), (&json!("value"), &json!("R-OLD"), &json!("R-NEW")));
    assert_eq!((&changes[1]["field_name"], &changes[1]["new"]), (&json!("Manufacturer"), &json!("NEW Corp")));
    let reference = changes[0]["reference"].as_str().unwrap().to_owned();
    let found = s.project().unwrap().text_matches(&Search { whole: true, ..search(&reference, "X1") }).unwrap();
    assert!(found.is_empty(), "references are left to annotation");
    let id = changes[0]["id"].clone();
    let reply = done(&mut s, REPLACE_TEXT, json!({"find":"NEW","replace":"N","items":[{"id":id,"field":"manufacturer"}]}));
    assert_eq!(reply["text_replacement"]["changes"].as_array().unwrap().len(), 1);
}

/// Renaming a hierarchical label renames its sheet pin. Two labels of a sheet cannot get one
/// name: a dry run marks them, and applying refuses everything without an edit.
#[test]
fn hierarchical_labels_keep_distinct_names() {
    let mut s = Session::default();
    s.execute("project.new", &json!({})).unwrap();
    done(&mut s, hierarchy::CREATE_CHILD, json!({"name":"Power","x_nm":0,"y_nm":0}));
    let child = s.project().unwrap().sheets().nth(1).unwrap().target;
    for (row, name) in ["EN_A", "EN_B"].into_iter().enumerate() {
        done(&mut s, hierarchy::ADD_LABEL, json!({"sheet":child.id(),"name":name,"direction":"input","x_nm":0,"y_nm":row as i64 * 4 * GRID_NM}));
    }
    let before = s.snapshot().unwrap();
    let project = s.project().unwrap();
    let found = project.text_matches(&search("EN_B", "EN_A")).unwrap();
    assert_eq!(project.review_replacements(&found).refused.len(), 1);
    let error = run(&mut s, REPLACE_TEXT, json!({"find":"EN_B","replace":"EN_A"})).unwrap_err();
    assert!(error.to_string().contains("would be named EN_A"), "{error}");
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));

    done(&mut s, REPLACE_TEXT, json!({"find":"EN_","replace":"ON_"}));
    let project = s.project().unwrap();
    let pins: Vec<_> = project.sheet_pins(&project.sheet_symbols()[0]).map(|pin| pin.label.name.clone()).collect();
    assert_eq!(pins, ["ON_A", "ON_B"]);
}

/// Text an object cannot hold is listed with a reason in a dry run and refused when applied.
/// Unknown texts and malformed requests are refused before any search.
#[test]
fn impossible_changes_and_bad_requests_are_refused() {
    let (mut s, sheets) = session();
    let label = labelled(&mut s, sheets[0], 0, "CLK", "local");
    let before = s.snapshot().unwrap();
    let reply = done(&mut s, REPLACE_TEXT, json!({"find":"CLK","replace":"","dry_run":true}));
    assert!(reply["text_replacement"]["changes"][0]["refusal"].as_str().unwrap().starts_with("A net name needs"));
    for params in [
        json!({"find":"CLK","replace":""}),
        json!({"find":"","replace":"A"}),
        json!({"find":"C\nK","replace":"A"}),
        json!({"find":"C","replace":"A","kinds":[]}),
        json!({"find":"C","replace":"A","kinds":["notes","notes"]}),
        json!({"find":"C","replace":"A","items":[{"id":label,"field":"value"}]}),
        json!({"find":"C","replace":"A","items":[{"id":"net-label-9999"}]}),
        json!({"find":"C","replace":"A","sheet":Uuid::nil()}),
    ] {
        run(&mut s, REPLACE_TEXT, params.clone()).expect_err(&params.to_string());
    }
    assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    let revision = s.revision();
    done(&mut s, REPLACE_TEXT, json!({"find":"nothing","replace":"A"}));
    assert_eq!(s.revision(), revision, "a search without matches is no edit");
}

/// A project whose child sheet has the hierarchical labels `EN` and `OK`, and a net label `EN`
/// that an import would have repeated from the first. Returns the child sheet and the net label.
fn repeated_label() -> (Session, SheetTarget, String) {
    let mut s = Session::default();
    s.execute("project.new", &json!({})).unwrap();
    done(&mut s, hierarchy::CREATE_CHILD, json!({"name":"Power","x_nm":0,"y_nm":0}));
    let child = s.project().unwrap().sheets().nth(1).unwrap().target;
    for (row, name) in ["EN", "OK"].into_iter().enumerate() {
        done(&mut s, hierarchy::ADD_LABEL, json!({"sheet":child.id(),"name":name,"direction":"input","x_nm":0,"y_nm":row as i64 * 4 * GRID_NM}));
    }
    done(&mut s, net_labels::ADD, json!({"sheet":child.id(),"name":"EN","style":"local","x_nm":40 * GRID_NM,"y_nm":0}));
    let mut project = (*s.snapshot().unwrap()).clone();
    let sheet = &mut Arc::make_mut(&mut project.sheets)[1];
    let net = sheet.net_labels[0].clone();
    Arc::make_mut(&mut sheet.labels)[0].imported_aliases = vec![net.id];
    s.open_snapshot(Arc::new(project));
    (s, child, net.object_id())
}

/// A net label repeated from a hierarchical label is listed with it and changes with it, even
/// when the search or the listed texts leave it out. On its own it stays a label like any other.
#[test]
fn a_repeated_label_is_listed_with_its_hierarchical_label() {
    let (mut s, child, net) = repeated_label();
    let port = format!("label-{}", s.project().unwrap().for_sheet(child).unwrap().hierarchical_labels()[0].id);
    for narrowed in [json!({}), json!({"kinds":["hierarchical_labels"]}), json!({"items":[{"id":port}]})] {
        let mut params = json!({"find":"EN","replace":"ENABLE"});
        params.as_object_mut().unwrap().extend(narrowed.as_object().unwrap().clone());
        let reply = done(&mut s, REPLACE_TEXT, params);
        let changes = reply["text_replacement"]["changes"].as_array().unwrap();
        let follower = changes.iter().find(|row| row["id"] == net.as_str()).unwrap();
        assert_eq!((changes.len(), &follower["follows"], &follower["new"]), (2, &json!(port), &json!("ENABLE")), "{narrowed}");
        let project = s.project().unwrap().for_sheet(child).unwrap();
        assert_eq!((project.hierarchical_labels()[0].name.as_str(), project.net_labels()[0].name.as_str()), ("ENABLE", "ENABLE"));
        s.apply("edit.undo", &Value::Null).unwrap();
    }
    // The label it repeats cannot take a name that is in use, so neither changes.
    let project = s.project().unwrap();
    let found = project.text_matches(&search("EN", "OK")).unwrap();
    let review = project.review_replacements(&found);
    assert_eq!((found.len(), review.refused.len()), (2, 1));
    assert!(review.joined.is_empty() && review.split.is_empty());

    let reply = done(&mut s, REPLACE_TEXT, json!({"find":"EN","replace":"EN2","items":[{"id":net}]}));
    assert!(reply["text_replacement"]["changes"][0]["follows"].is_null());
    let project = s.project().unwrap().for_sheet(child).unwrap();
    assert_eq!((project.hierarchical_labels()[0].name.as_str(), project.net_labels()[0].name.as_str()), ("EN", "EN2"));
}

/// A search of the parent sheet finds the sheet pins drawn there, once each.
#[test]
fn a_sheet_search_includes_its_sheet_pins() {
    let (mut s, child, _) = repeated_label();
    let parent = s.project().unwrap().sheets().next().unwrap().target;
    let project = s.project().unwrap();
    let on = |sheet: SheetTarget, find: &str| {
        let found = project.text_matches(&Search { sheet: Some(sheet.id()), ..search(find, "X") }).unwrap();
        found.into_iter().map(|found| (found.address.id, found.sheet)).collect::<Vec<_>>()
    };
    assert_eq!(on(parent, "OK"), on(child, "OK"));
    assert_eq!((on(parent, "OK").len(), on(parent, "OK")[0].1), (1, child.id()));
    done(&mut s, REPLACE_TEXT, json!({"find":"OK","replace":"GOOD","sheet":parent.id()}));
    let project = s.project().unwrap();
    assert!(project.sheet_pins(&project.sheet_symbols()[0]).any(|pin| pin.label.name == "GOOD"));
}

/// The preview refuses the same texts as the command, so a form cannot offer them.
#[test]
fn the_preview_refuses_texts_the_command_does_not_take() {
    let (mut s, sheets) = session();
    labelled(&mut s, sheets[0], 0, "CLK", "local");
    let long = "x".repeat(MAX_SEARCH_CHARS + 1);
    let project = s.project().unwrap();
    for (find, replace) in [("CLK", long.as_str()), (long.as_str(), "A"), ("CLK", "A\tB")] {
        assert!(project.text_matches(&search(find, replace)).is_err());
    }
    assert_eq!(project.text_matches(&search("CLK", &long[1..])).unwrap().len(), 1);
}

/// Both the saved declaration and each pin's visible caption must survive a
/// replacement. Refuse bad names in the preview before changing the snapshot.
#[test]
fn replacement_preserves_bus_declarations_and_visible_names() {
    let (mut s, sheets) = session();
    for (name, bus, y) in [("D[0..3]", true, 0), ("ENABLE", false, 8 * GRID_NM)] {
        let mut args = json!({"sheet":sheets[0].id(),"name":name,"bus":bus,"direction":"input","x_nm":0,"y_nm":y});
        if bus {
            args["bus_caption"] = json!("DATA");
        }
        done(&mut s, hierarchy::ADD_LABEL, args);
    }
    let before = s.snapshot().unwrap();
    for (find, replace) in [("[0..3]", "X"), ("ENABLE", "DATA")] {
        let mut query = json!({"find":find,"replace":replace,"dry_run":true});
        let preview = done(&mut s, REPLACE_TEXT, query.clone());
        assert!(preview["text_replacement"]["changes"][0]["refusal"].is_string(), "{preview}");
        query["dry_run"] = json!(false);
        assert!(run(&mut s, REPLACE_TEXT, query).is_err());
        assert!(Arc::ptr_eq(&before, &s.snapshot().unwrap()));
    }
    done(&mut s, REPLACE_TEXT, json!({"find":"[0..3]","replace":"[0..7]"}));
    let docs = crate::persistence::encode_documents(s.snapshot().unwrap()).unwrap();
    crate::persistence::decode_documents(&docs).unwrap();
}
