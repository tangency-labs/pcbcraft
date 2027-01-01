use super::*;
use crate::library_editors::publishing::tests::{KICAD_SYMBOLS, fixture};
use crate::{Dialog, PcbApp};
use egui_kittest::Harness;
use serde_json::json;
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(20);

/// The KiCad fixture library as a file in `folder`.
fn file(folder: &Path) -> PathBuf {
    let path = folder.join("bench.kicad_sym");
    std::fs::write(&path, KICAD_SYMBOLS).unwrap();
    path
}

/// A packed library of `count` small symbols, `S0000` and up, each with its own description.
fn many(count: usize) -> String {
    let mut text = String::from("(kicad_symbol_lib (version 20251024) (generator \"pcbcraft-test\")\n");
    for index in 0..count {
        text.push_str(&format!(
            "(symbol \"S{index:04}\" (property \"Reference\" \"U\" (at 0 0 0)) (property \"Value\" \"S{index:04}\" (at 0 0 0)) \
             (property \"Description\" \"Sample number {index}\" (at 0 0 0)) (symbol \"S{index:04}_1_1\" \
             (pin passive line (at 0 3.81 270) (length 1.27) (name \"A\") (number \"1\")) \
             (pin passive line (at 0 -3.81 90) (length 1.27) (name \"B\") (number \"2\"))))\n"
        ));
    }
    text.push(')');
    text
}

/// A state showing the library `text`, without a destination.
fn opened(text: &str) -> State {
    let mut state = State::new(String::new());
    let library = KicadSymbolLibrary::packed(text).unwrap();
    state.show_library(Opened { library, file_name: "bench.kicad_sym".into(), path: "bench.kicad_sym".into() });
    state
}

fn position(state: &State, name: &str) -> usize {
    state.opened.as_ref().unwrap().library.symbols().iter().position(|symbol| symbol.name == name).unwrap()
}

fn names(state: &State) -> Vec<String> {
    let symbols = state.opened.as_ref().unwrap().library.symbols();
    state.rows.iter().map(|&row| symbols[row].name.clone()).collect()
}

/// Every word must match, in any of the searched fields; the filters follow the selection.
#[test]
fn search_and_filters_list_matching_symbols() {
    let mut state = opened(KICAD_SYMBOLS);
    let all = state.rows.len();
    assert_eq!(all, state.opened.as_ref().unwrap().library.symbols().len());
    state.query = "  PRECISE resistor ".into();
    state.list();
    assert_eq!(names(&state), ["R_TEST_1K_PRECISE"]);
    state.query = "r_0603".into();
    state.list();
    assert_eq!(names(&state), ["R_TEST_1K"], "the footprint is searched");
    state.query.clear();
    state.show = Show::Selected;
    state.list();
    assert!(state.rows.is_empty());
    let chosen = position(&state, "R_TEST");
    state.choose(chosen, true).unwrap();
    state.list();
    assert_eq!(names(&state), ["R_TEST"]);
    state.known.insert(position(&state, "GATE_DUAL"), Status::Refused("no".into()));
    state.show = Show::Refused;
    state.epoch += 1;
    state.list();
    assert_eq!(names(&state), ["GATE_DUAL"]);
    state.show = Show::All;
    state.list();
    assert_eq!(state.rows.len(), all);
}

/// Selecting everything stops at what one import takes and says so; the preview steps over
/// listed rows only.
#[test]
fn selection_is_bounded_and_the_preview_steps_through_the_listed_rows() {
    let mut state = opened(&many(MAX_CHOICES + 20));
    assert!(state.choose_listed().unwrap_err().contains("500"));
    assert_eq!(state.selected.len(), MAX_CHOICES);
    assert!(state.choose(MAX_CHOICES + 1, true).is_err());
    state.choose(0, false).unwrap();
    state.choose(MAX_CHOICES + 1, true).unwrap();
    state.choose_none();
    assert!(state.selected.is_empty());

    state.query = "S001".into();
    state.list();
    assert_eq!(state.rows.len(), 10);
    state.current = None;
    state.step(true);
    assert_eq!(state.current, Some(10));
    state.step(false);
    assert_eq!(state.current, Some(10), "stays at the first row");
    for _ in 0..30 {
        state.step(true);
    }
    assert_eq!(state.current, Some(19), "stays at the last row");
}

/// A symbol the index refuses can't be chosen and is listed with its reason.
#[test]
fn an_unreadable_symbol_cannot_be_chosen() {
    let text = "(kicad_symbol_lib (version 20251024) (symbol \"ORPHAN\" (extends \"GONE\") (property \"Value\" \"X\" (at 0 0 0))))";
    let mut state = opened(text);
    assert!(state.choose(0, true).is_err());
    state.choose_listed().unwrap();
    assert!(state.selected.is_empty());
    assert!(matches!(state.status(0), Some(Status::Refused(reason)) if !reason.is_empty()));
    state.show = Show::Refused;
    state.list();
    assert_eq!(names(&state), ["ORPHAN"]);
}

/// A check's answer with `statuses`, all of which fit into the destination.
fn checked(statuses: impl Into<Vec<Status>>) -> Checked {
    Checked { statuses: statuses.into(), overflow: None }
}

/// A selection that doesn't fit into the destination can't be imported; another selection or
/// destination is judged anew.
#[test]
fn a_selection_that_does_not_fit_is_not_importable() {
    let mut state = opened(KICAD_SYMBOLS);
    let (first, second) = (position(&state, "R_TEST"), position(&state, "R_TEST_1K"));
    let target = |source: &str| Target { source: source.into(), path: "nowhere".into(), library: source.into(), generation: Some(1) };
    state.target(Some(target("a")), |_| BTreeMap::new());
    let answer = |state: &mut State, positions: Vec<usize>, overflow: Option<String>| {
        let (send, receive) = mpsc::sync_channel(1);
        send.send(Ok(Checked { statuses: vec![Status::New; positions.len()], overflow })).unwrap();
        state.selection.pending = Some((state.question(positions), receive));
        state.take_selection();
    };
    state.choose(first, true).unwrap();
    state.choose(second, true).unwrap();
    answer(&mut state, vec![first, second], Some("too large".into()));
    assert!(state.checked() && state.importable().is_empty());
    assert_eq!(state.status(first), Some(Status::New), "the symbols themselves are fine");
    state.choose(second, false).unwrap();
    assert!(!state.checked(), "the smaller selection is checked");
    answer(&mut state, vec![first], None);
    assert_eq!(state.importable().len(), 1);
    answer(&mut state, vec![first], Some("too large".into()));
    state.target(Some(target("b")), |_| BTreeMap::new());
    assert_eq!(state.overflow, None);
}

/// A check's answer is dropped when the selection changed while it ran, and the open question is
/// asked again; an answer never makes a symbol importable that it wasn't asked about.
#[test]
fn a_stale_check_is_discarded() {
    let mut state = opened(KICAD_SYMBOLS);
    let (first, second) = (position(&state, "R_TEST"), position(&state, "R_TEST_1K"));
    state.choose(first, true).unwrap();
    let asked = state.question(vec![first]);
    let (send, receive) = mpsc::sync_channel(1);
    send.send(Ok(checked([Status::New]))).unwrap();
    state.selection.pending = Some((asked, receive));
    state.choose(second, true).unwrap();
    state.take_selection();
    assert!(state.statuses.is_empty() && !state.checked() && state.importable().is_empty());

    let (send, receive) = mpsc::sync_channel(1);
    send.send(Ok(checked([Status::New, Status::Differs]))).unwrap();
    state.selection.pending = Some((state.question(vec![first, second]), receive));
    state.take_selection();
    assert!(state.checked());
    assert_eq!(state.importable(), [Choice { name: "R_TEST".into(), copy_as: None }]);

    // A worker that dies leaves an error and isn't asked the same thing forever.
    state.choose(second, false).unwrap();
    let (send, receive) = mpsc::sync_channel::<Result<Checked, String>>(1);
    drop(send);
    state.selection.pending = Some((state.question(vec![first]), receive));
    state.take_selection();
    assert!(state.check_error.is_some() && state.checked());
}

/// A destination that can't be read shows no earlier status and is read again by the next check,
/// so the window recovers once the folder is back.
#[test]
fn a_failed_check_forgets_statuses_and_reads_the_destination_again() {
    let (_, temp) = fixture();
    let (folder, away) = (temp.path().join("workshop"), temp.path().join("away"));
    let mut state = opened(KICAD_SYMBOLS);
    let target = Target { source: "a".into(), path: folder.display().to_string(), library: "workshop".into(), generation: Some(1) };
    state.target(Some(target), |_| BTreeMap::new());
    let (first, second) = (position(&state, "R_TEST"), position(&state, "R_TEST_1K"));
    let ctx = egui::Context::default();
    let check = |state: &mut State| {
        let deadline = Instant::now() + LIMIT;
        state.update(&ctx);
        while state.selection.pending.is_some() || state.previewing.pending.is_some() {
            assert!(Instant::now() < deadline, "the check didn't end");
            std::thread::sleep(Duration::from_millis(2));
            state.update(&ctx);
        }
    };
    state.choose(first, true).unwrap();
    state.statuses.insert(first, Status::New);
    std::fs::rename(&folder, &away).unwrap();
    check(&mut state);
    assert!(state.check_error.is_some() && state.statuses.is_empty() && state.importable().is_empty());
    std::fs::rename(&away, &folder).unwrap();
    state.choose(second, true).unwrap();
    check(&mut state);
    assert_eq!(state.importable().len(), 2);
    assert_eq!(state.check_error, None);

    // Previewing another symbol finds the folder back; the unchanged selection is checked again too.
    state.choose(second, false).unwrap();
    state.read_destination_again();
    std::fs::rename(&folder, &away).unwrap();
    check(&mut state);
    assert!(state.check_error.is_some() && state.importable().is_empty());
    std::fs::rename(&away, &folder).unwrap();
    state.current = Some(second);
    check(&mut state);
    assert_eq!((state.check_error.as_deref(), state.importable().len()), (None, 1));
    assert_eq!(state.status(second), Some(Status::New));

    // An import that wrote nothing leaves the destination as it was; the preview keeps its status.
    state.finish_import("a".into(), &[json!({"name":"R_TEST","id":"r-test","status":"not_written","reason":"locked"})]);
    check(&mut state);
    assert_eq!(state.status(second), Some(Status::New));
}

/// What an import couldn't write keeps its reason beside the check that finds it still new, so
/// it can be tried again, until its choice changes or another attempt starts.
#[test]
fn a_failed_write_stays_visible_until_it_is_tried_again() {
    let mut state = opened(KICAD_SYMBOLS);
    let (first, second) = (position(&state, "R_TEST"), position(&state, "R_TEST_1K"));
    let target = Target { source: "a".into(), path: "nowhere".into(), library: "a".into(), generation: Some(1) };
    state.target(Some(target.clone()), |_| BTreeMap::new());
    let fail = |state: &mut State| {
        for position in [first, second] {
            state.choose(position, true).unwrap();
        }
        let entry = |name: &str| json!({"name":name,"id":"x","status":"not_written","reason":"locked"});
        state.finish_import("a".into(), &[entry("R_TEST"), entry("R_TEST_1K")]);
        assert!(!state.checked(), "the destination is checked again");
        state.selection.answered = Some(state.question(vec![first, second]));
        state.statuses = BTreeMap::from([(first, Status::New), (second, Status::New)]);
    };
    fail(&mut state);
    assert_eq!(state.status(first), Some(Status::NotWritten("locked".into())));
    assert!(state.summary().ends_with("2 not written"), "{}", state.summary());
    assert_eq!(state.importable().len(), 2);
    state.choose(first, false).unwrap();
    state.choose(first, true).unwrap();
    assert_eq!(state.status(first), Some(Status::New));
    assert!(state.status(second).unwrap().failed());
    state.forget_failures();
    assert_eq!(state.status(second), Some(Status::New));

    // An error of one destination says nothing about another.
    state.check_failed("unreadable".into());
    state.error = Some("not a library".into());
    state.target(Some(Target { source: "b".into(), ..target }), |_| BTreeMap::new());
    assert!(state.check_error.is_none() && state.error.is_some());
}

/// Going to another destination and back asks again rather than trusting the earlier answer.
#[test]
fn a_changed_destination_forgets_every_status() {
    let mut state = opened(KICAD_SYMBOLS);
    let target = |source: &str| Target { source: source.into(), path: "nowhere".into(), library: source.into(), generation: Some(1) };
    state.target(Some(target("a")), |_| BTreeMap::new());
    let chosen = position(&state, "R_TEST");
    state.choose(chosen, true).unwrap();
    state.selection.answered = Some(state.question(vec![chosen]));
    state.statuses.insert(chosen, Status::New);
    state.results.insert(chosen, Status::Imported);
    assert_eq!(state.importable().len(), 1);
    state.target(Some(Target { generation: Some(2), ..target("a") }), |_| BTreeMap::new());
    assert!(state.importable().is_empty() && !state.results.is_empty(), "the same library keeps what was imported");
    state.target(Some(target("b")), |_| BTreeMap::new());
    assert!(state.results.is_empty());
}

/// A harness with a writable Workshop library, drawing the whole app.
fn harness(app: PcbApp, size: egui::Vec2) -> Harness<'static, PcbApp> {
    let mut h = Harness::builder().with_size(size).with_max_steps(64).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.step();
    h
}

/// The live targets, as reported, that start with `prefix`, once the frame that publishes them is painted.
fn targets(h: &mut Harness<'_, PcbApp>, prefix: &str) -> Vec<serde_json::Value> {
    let ctx = h.ctx.clone();
    for _ in 0..32 {
        if let Ok(targets) = h.state_mut().automation_command(&ctx, "ui.handles", &json!({"window":0,"prefix":prefix})) {
            return targets["handles"].as_array().unwrap().clone();
        }
        h.step();
    }
    panic!("no live targets");
}

/// The names of the live targets that start with `prefix`.
fn handles(h: &mut Harness<'_, PcbApp>, prefix: &str) -> Vec<String> {
    targets(h, prefix).iter().map(|target| target["name"].as_str().unwrap().to_owned()).collect()
}

/// Click a control by its live target, as an MCP client does.
fn click(h: &mut Harness<'_, PcbApp>, handle: &str) {
    click_watching(h, handle, |_| {});
}

/// [`click`] that shows `watch` every frame it takes.
fn click_watching(h: &mut Harness<'_, PcbApp>, handle: &str, mut watch: impl FnMut(&Harness<'_, PcbApp>)) {
    let ctx = h.ctx.clone();
    // A menu or a changed row publishes its targets some frames after it was asked for.
    let mut shown = false;
    for _ in 0..32 {
        shown = handles(h, handle).iter().any(|found| found == handle);
        if shown {
            break;
        }
        h.step();
    }
    assert!(shown, "no live target {handle}");
    h.state_mut().automation_command(&ctx, "ui.click", &json!({"window":0,"target":{"handle":handle}})).unwrap();
    let live = h.state().live_control.as_ref().unwrap();
    let owner = live.automation_owner(false, live.current());
    h.state_mut().automation.authorize(owner);
    let deadline = Instant::now() + LIMIT;
    while Instant::now() < deadline {
        let mut raw = std::mem::take(h.input_mut());
        h.state_mut().automation_input(&ctx, &mut raw);
        *h.input_mut() = raw;
        h.step();
        watch(h);
        let status = h.state_mut().automation_command(&ctx, "ui.inspect", &json!({})).unwrap();
        if status["operation"]["state"] != "pending" {
            assert_eq!(status["operation"]["state"], "completed", "{handle}: {status}");
            return;
        }
    }
    panic!("click did not complete: {handle}");
}

/// The open window's state; panics when another dialog or none is open.
fn state<'a>(h: &'a Harness<'_, PcbApp>) -> &'a State {
    let Dialog::KicadSymbolImport(state) = &h.state().dialog else { panic!("the window is closed: {:?}", h.state().message) };
    state
}

/// Step frames until `done`, letting the workers finish.
fn wait(h: &mut Harness<'_, PcbApp>, what: &str, done: impl Fn(&PcbApp) -> bool) {
    let deadline = Instant::now() + LIMIT;
    while !done(h.state()) {
        assert!(Instant::now() < deadline, "timed out: {what}");
        h.step();
        std::thread::sleep(Duration::from_millis(2));
    }
    h.step();
    h.step();
}

/// The open window's state, or `None` when another dialog or none is open.
fn window(app: &PcbApp) -> Option<&State> {
    match &app.dialog {
        Dialog::KicadSymbolImport(state) => Some(state),
        _ => None,
    }
}

/// Wait until the library is open and the preview and the selection are checked.
fn settle(h: &mut Harness<'_, PcbApp>) {
    wait(h, "the checks", |app| {
        window(app).is_some_and(|state| {
            let previewed = state.current.is_none_or(|current| state.previewing.answered.as_ref() == Some(&state.question(vec![current])));
            state.opening.is_none() && state.importing.is_none() && state.opened.is_some() && state.checked() && previewed
        })
    });
}

/// The whole way through the real window by named input: open, preview, choose, import, see the
/// changed statuses and go to the imported symbol. Only the chosen symbol is written.
#[test]
fn chosen_symbols_import_through_the_window() {
    let (mut app, temp) = fixture();
    let ctx = egui::Context::default();
    app.run_window_command(&ctx, "app.library_open_kicad_import", &json!({"path":file(temp.path())})).unwrap();
    let mut h = harness(app, egui::vec2(1500., 900.));
    settle(&mut h);
    assert_eq!(state(&h).into, "workshop-source");

    click(&mut h, "kicad_symbol_import:symbol:R_TEST_1K");
    settle(&mut h);
    let preview = state(&h).preview.as_ref().unwrap();
    assert_eq!(preview.position, position(state(&h), "R_TEST_1K"));
    assert!(preview.converted.is_ok());
    assert!(state(&h).selected.is_empty(), "previewing chooses nothing");

    click(&mut h, "kicad_symbol_import:choose:R_TEST");
    settle(&mut h);
    assert_eq!(state(&h).importable().len(), 1);
    // The file can change meanwhile; what is shown is what is imported.
    std::fs::write(temp.path().join("bench.kicad_sym"), "changed").unwrap();
    click(&mut h, "kicad_symbol_import:primary");
    wait(&mut h, "the import", |app| window(app).is_some_and(|state| state.importing.is_none() && state.saved.is_some()));
    settle(&mut h);
    let chosen = position(state(&h), "R_TEST");
    assert_eq!(state(&h).status(chosen), Some(Status::Imported));
    assert!(state(&h).selected.is_empty() && state(&h).error.is_none(), "{:?}", state(&h).error);
    let symbols = temp.path().join("workshop/symbols");
    assert!(symbols.join("r-test-r1.json").is_file() && !symbols.join("r-test-1k-r1.json").exists());

    click(&mut h, "kicad_symbol_import:reveal");
    assert!(matches!(h.state().dialog, Dialog::None));
    let shown = h.state().views.active.library.as_ref().and_then(|library| library.selected_key()).cloned().unwrap();
    assert_eq!((shown.library.as_str(), shown.id.as_str(), shown.revision), ("workshop", "r-test", 1));
}

/// A symbol whose ID the library uses for a different one is skipped until it is imported as a
/// copy; a copy's ID that is taken refuses it, and the original keeps its content.
#[test]
fn a_different_symbol_is_imported_only_as_a_copy() {
    let (mut app, temp) = fixture();
    let ctx = egui::Context::default();
    app.run_window_command(&ctx, "app.library_open_kicad_import", &json!({"path":file(temp.path())})).unwrap();
    let mut h = harness(app, egui::vec2(1500., 900.));
    settle(&mut h);
    click(&mut h, "kicad_symbol_import:choose:R_TEST");
    settle(&mut h);
    click(&mut h, "kicad_symbol_import:primary");
    wait(&mut h, "the import", |app| window(app).is_some_and(|state| state.importing.is_none() && state.saved.is_some()));

    // The same library with a changed symbol.
    let changed = KICAD_SYMBOLS.replace("(property \"Description\" \"", "(property \"Description\" \"Changed ");
    assert_ne!(changed, KICAD_SYMBOLS);
    let other = temp.path().join("other.kicad_sym");
    std::fs::write(&other, changed).unwrap();
    let Dialog::KicadSymbolImport(state_mut) = &mut h.state_mut().dialog else { panic!() };
    state_mut.open(&ctx, other).unwrap();
    wait(&mut h, "opening", |app| window(app).is_some_and(|state| state.opened.as_ref().is_some_and(|opened| opened.file_name == "other.kicad_sym")));
    settle(&mut h);
    click(&mut h, "kicad_symbol_import:choose:R_TEST");
    settle(&mut h);
    let chosen = position(state(&h), "R_TEST");
    assert_eq!(state(&h).status(chosen), Some(Status::Differs));
    assert!(state(&h).importable().is_empty(), "a different symbol is skipped");
    assert!(handles(&mut h, "kicad_symbol_import:compare").len() >= 2, "both symbols can be looked at");
    click(&mut h, "kicad_symbol_import:compare:in_library");
    assert!(state(&h).preview.as_ref().unwrap().in_library);

    click(&mut h, "kicad_symbol_import:copy");
    settle(&mut h);
    assert_eq!(state(&h).importable(), [Choice { name: "R_TEST".into(), copy_as: Some("r-test-kicad".into()) }]);
    let Dialog::KicadSymbolImport(state_mut) = &mut h.state_mut().dialog else { panic!() };
    state_mut.copy_as(chosen, Some("connector".into())).unwrap();
    settle(&mut h);
    assert!(matches!(state(&h).status(chosen), Some(Status::Refused(reason)) if reason.contains("connector")));
    let Dialog::KicadSymbolImport(state_mut) = &mut h.state_mut().dialog else { panic!() };
    state_mut.copy_as(chosen, Some("r-other".into())).unwrap();
    settle(&mut h);
    let original = temp.path().join("workshop/symbols/r-test-r1.json");
    let before = std::fs::read(&original).unwrap();
    click(&mut h, "kicad_symbol_import:primary");
    wait(&mut h, "the copy", |app| window(app).is_some_and(|state| state.importing.is_none() && state.saved.is_some()));
    assert_eq!(state(&h).status(chosen), Some(Status::Imported));
    let copies = std::fs::read_dir(temp.path().join("workshop/symbols")).unwrap().flatten();
    let copied = copies.filter(|entry| std::fs::read_to_string(entry.path()).unwrap().contains("\"id\": \"r-other\"")).count();
    assert_eq!(copied, 1);
    assert_eq!(std::fs::read(&original).unwrap(), before);
}

/// Every control has its live target, in a wide window and in a narrow one, where the table and
/// the preview take turns.
#[test]
fn controls_publish_live_targets_in_wide_and_narrow_windows() {
    for width in [1500., 560.] {
        let (mut app, temp) = fixture();
        app.run_window_command(&egui::Context::default(), "app.library_open_kicad_import", &json!({"path":file(temp.path())})).unwrap();
        let mut h = harness(app, egui::vec2(width, 800.));
        settle(&mut h);
        let found = handles(&mut h, "kicad_symbol_import:");
        let mut wanted = vec!["source", "search", "into", "primary", "cancel", "select_all", "select_none", "symbol:R_TEST", "choose:R_TEST"];
        if width > 1000. {
            wanted.extend(["show:all", "show:selected", "show:refused"]);
        } else {
            wanted.push("show_preview");
        }
        for name in wanted {
            assert!(found.contains(&format!("kicad_symbol_import:{name}")), "{width}: {name} in {found:?}");
        }
        if width < 1000. {
            click(&mut h, "kicad_symbol_import:show_preview");
            assert_eq!(state(&h).compact, 1);
            assert!(!handles(&mut h, "kicad_symbol_import:").contains(&"kicad_symbol_import:symbol:R_TEST".to_owned()));
        }
        click(&mut h, "kicad_symbol_import:cancel");
        assert!(matches!(h.state().dialog, Dialog::None));
    }
}

/// A list longer than the window opens at its first symbol, and the rows end above the
/// destination, in a wide window and in a narrow one.
#[test]
fn a_long_list_opens_at_its_top_and_stays_clear_of_the_destination() {
    for width in [1500., 560.] {
        let (mut app, temp) = fixture();
        let path = temp.path().join("long.kicad_sym");
        std::fs::write(&path, many(60)).unwrap();
        app.run_window_command(&egui::Context::default(), "app.library_open_kicad_import", &json!({"path":path})).unwrap();
        let mut h = harness(app, egui::vec2(width, 800.));
        settle(&mut h);
        let rows = targets(&mut h, "kicad_symbol_import:symbol:");
        assert_eq!(rows[0]["name"], "kicad_symbol_import:symbol:S0000", "{width}");
        assert!(rows.len() < 60, "only visible rows are built");
        let top = |target: &serde_json::Value| target["rect"][1].as_f64().unwrap();
        let into = top(&targets(&mut h, "kicad_symbol_import:into")[0]);
        for row in &rows {
            assert!(top(row) < into, "{width}: {row} reaches the destination at {into}");
        }
    }
}

/// Without a writable library nothing can be imported, symbols still preview, and a library made
/// from the window is chosen in it afterwards. Cancelling the form brings the window back as it was.
#[test]
fn a_new_library_returns_to_the_window_with_its_selection() {
    let (mut app, temp) = fixture();
    let ctx = egui::Context::default();
    app.run_window_command(&ctx, "app.library_open_kicad_import", &json!({"path":file(temp.path())})).unwrap();
    let mut h = harness(app, egui::vec2(1500., 900.));
    settle(&mut h);
    click(&mut h, "kicad_symbol_import:choose:R_TEST");
    settle(&mut h);
    click(&mut h, "kicad_symbol_import:into");
    click(&mut h, "kicad_symbol_import:into:new");
    assert!(matches!(h.state().dialog, Dialog::NewLibrary(_)));
    click(&mut h, "new_native_library:cancel");
    wait(&mut h, "the window again", |app| window(app).is_some());
    assert_eq!((state(&h).selected.len(), state(&h).into.as_str()), (1, "workshop-source"));

    click(&mut h, "kicad_symbol_import:into");
    click(&mut h, "kicad_symbol_import:into:new");
    // Create the library as the form would after the folder picker.
    let folder = temp.path().join("fresh");
    std::fs::create_dir(&folder).unwrap();
    let manifest = pcbcraft_engine::authoring::publishing::new_library("fresh", "Fresh", "CC-BY-SA-4.0").unwrap();
    h.state_mut().dialog = Dialog::None;
    let locator = folder.to_str().unwrap().to_owned();
    h.state_mut().create_native_library(&ctx, manifest, Some(locator), None).unwrap();
    wait(&mut h, "the new library", |app| window(app).is_some());
    settle(&mut h);
    let source = state(&h).into.clone();
    assert_ne!(source, "workshop-source");
    assert_eq!(state(&h).importable().len(), 1, "the selection is checked against the new library");
    click(&mut h, "kicad_symbol_import:primary");
    wait(&mut h, "the import", |app| window(app).is_some_and(|state| state.importing.is_none() && state.saved.is_some()));
    assert!(folder.join("symbols/r-test-r1.json").is_file());
}

/// A file that isn't a KiCad symbol library leaves the open one in place and says why; the
/// command refuses other paths and a second window.
#[test]
fn a_bad_file_keeps_the_open_library() {
    let (mut app, temp) = fixture();
    let ctx = egui::Context::default();
    let refused = app.open_kicad_import(&ctx, Some(temp.path().join("notes.txt")));
    assert!(refused.unwrap_err().contains(".kicad_sym"));
    app.open_kicad_import(&ctx, Some(file(temp.path()))).unwrap();
    assert!(app.open_kicad_import(&ctx, None).is_err());
    let mut h = harness(app, egui::vec2(1500., 900.));
    settle(&mut h);
    let bad = temp.path().join("bad.kicad_sym");
    std::fs::write(&bad, "(not a library)").unwrap();
    let Dialog::KicadSymbolImport(window) = &mut h.state_mut().dialog else { panic!() };
    window.choose(0, true).unwrap();
    // An import started now would lose its outcome when the other library opens.
    let (send, receive) = mpsc::sync_channel(1);
    window.opening = Some(receive);
    wait(&mut h, "the check", |app| super::tests::window(app).is_some_and(State::checked));
    let enabled = |h: &mut Harness<'_, PcbApp>| targets(h, "kicad_symbol_import:primary")[0]["enabled"] == true;
    assert!(!state(&h).importable().is_empty() && !enabled(&mut h));
    send.send(Ok(None)).unwrap();
    wait(&mut h, "the picker", |app| super::tests::window(app).is_some_and(|state| state.opening.is_none()));
    assert!(enabled(&mut h));
    let Dialog::KicadSymbolImport(window) = &mut h.state_mut().dialog else { panic!() };
    window.open(&ctx, bad).unwrap();
    wait(&mut h, "the refusal", |app| super::tests::window(app).is_some_and(|state| state.opening.is_none()));
    assert!(state(&h).error.is_some());
    assert_eq!(state(&h).opened.as_ref().unwrap().file_name, "bench.kicad_sym");
}

/// An ordinary folder lists its libraries; a click or Enter opens one, and the list stays at hand
/// for the next. Nothing is imported from behind the list.
#[test]
fn a_folder_lists_its_libraries_to_open() {
    let (mut app, temp) = fixture();
    let folder = temp.path().join("symbols");
    std::fs::create_dir(&folder).unwrap();
    file(&folder);
    std::fs::write(folder.join("Long.kicad_sym"), many(3)).unwrap();
    std::fs::write(folder.join("broken.kicad_sym"), "(not a library)").unwrap();
    app.run_window_command(&egui::Context::default(), "app.library_open_kicad_import", &json!({"path":folder})).unwrap();
    let mut h = harness(app, egui::vec2(1500., 900.));
    let listed = |h: &mut Harness<'_, PcbApp>| handles(h, "kicad_symbol_import:library:");
    wait(&mut h, "the list", |app| window(app).is_some_and(|state| state.browsing));
    let row = |name: &str| format!("kicad_symbol_import:library:{name}.kicad_sym");
    assert_eq!(listed(&mut h), [row("bench"), row("broken"), row("Long")]);

    click(&mut h, &row("broken"));
    wait(&mut h, "the refusal", |app| window(app).is_some_and(|state| state.error.is_some()));
    assert!(state(&h).browsing && state(&h).opened.is_none());

    click(&mut h, &row("bench"));
    settle(&mut h);
    assert_eq!(state(&h).opened.as_ref().unwrap().file_name, "bench.kicad_sym");
    assert!(!state(&h).browsing && state(&h).error.is_none());
    // A click on a row takes the keyboard from the button before it, so Space reaches the table.
    click(&mut h, "kicad_symbol_import:select_all");
    click(&mut h, "kicad_symbol_import:select_none");
    click(&mut h, "kicad_symbol_import:symbol:R_TEST");
    h.key_press(egui::Key::Space);
    h.step();
    h.step();
    settle(&mut h);
    assert_eq!(state(&h).selected.len(), 1);
    click(&mut h, "kicad_symbol_import:view:libraries");
    h.step();
    h.step();
    assert_eq!(targets(&mut h, "kicad_symbol_import:primary")[0]["enabled"], false);
    click(&mut h, "kicad_symbol_import:view:symbols");
    assert_eq!(state(&h).selected.len(), 1, "looking at the list keeps the selection");

    click(&mut h, "kicad_symbol_import:view:libraries");
    click(&mut h, "kicad_symbol_import:library_search");
    h.event(egui::Event::Text("LON".into()));
    h.step();
    h.step();
    assert_eq!(listed(&mut h), [row("Long")]);
    h.key_press(egui::Key::Enter);
    h.step();
    wait(&mut h, "the other library", |app| window(app).is_some_and(|state| !state.browsing && state.opening.is_none()));
    assert_eq!(state(&h).opened.as_ref().unwrap().file_name, "Long.kicad_sym");
    assert!(state(&h).selected.is_empty());
}

/// Nothing is written while a library is being deleted: its folder stays registered until then.
#[test]
fn a_running_deletion_blocks_the_import() {
    let (mut app, temp) = fixture();
    app.open_kicad_import(&egui::Context::default(), Some(file(temp.path()))).unwrap();
    let mut h = harness(app, egui::vec2(1500., 900.));
    settle(&mut h);
    click(&mut h, "kicad_symbol_import:choose:R_TEST");
    settle(&mut h);
    let deletion = h.state_mut().hold_library_mutation();
    click(&mut h, "kicad_symbol_import:primary");
    assert!(state(&h).importing.is_none() && state(&h).error.is_some());
    assert!(!h.state().library_editors.publisher.busy());
    assert!(!temp.path().join("workshop/symbols/r-test-r1.json").exists());
    drop(deletion);
}

/// The symbol being written is kept for recovery meanwhile; that isn't reported as a problem
/// until the import has ended without confirming it.
#[test]
fn a_running_import_shows_its_progress() {
    use crate::library_editors::publishing::{Capture, Request};
    use egui_kittest::kittest::Queryable;
    let (mut app, temp) = fixture();
    app.open_kicad_import(&egui::Context::default(), Some(file(temp.path()))).unwrap();
    let mut h = harness(app, egui::vec2(1500., 900.));
    settle(&mut h);
    let (destination, opened) = (state(&h).destination.clone().unwrap(), state(&h).opened.clone().unwrap());
    let target = &destination.target;
    let (source, manifest) = open_destination(Path::new(&target.path), &target.library).unwrap();
    let choices = [Choice { name: "R_TEST".into(), copy_as: None }];
    let outcomes = publication::prepare(&opened.library, &opened.file_name, &choices, &source, &BTreeMap::new(), &manifest).unwrap();
    let publication::Outcome::New(prepared) = outcomes[0].1.clone() else { panic!("not new: {outcomes:?}") };
    let (source, path, generation) = (target.source.clone(), target.path.clone(), target.generation.unwrap());
    let request = Request { document: 0, source: source.clone(), path, generation, prepared: Capture::KicadSymbol(prepared) };
    let publisher = &mut h.state_mut().library_editors.publisher;
    let (job, writing) = (publisher.kicad_job, publisher.hold_kicad_import(request));
    let Dialog::KicadSymbolImport(state) = &mut h.state_mut().dialog else { panic!("the window is closed") };
    state.importing = Some(Import { job, source, count: 3, verifying: false });
    for _ in 0..3 {
        h.step();
    }
    assert!(h.state().library_editors.publisher.recovery.is_some(), "the symbol is kept while it is written");
    assert!(h.query_by_label_contains("Importing symbol 1 of 3").is_some());
    assert!(h.query_by_label_contains("isn't confirmed").is_none());
    drop(writing);
    wait(&mut h, "the end of the import", |app| window(app).is_some_and(|state| state.importing.is_none()));
    assert!(self::state(&h).error.is_some() && h.query_by_label_contains("Importing symbol").is_none());

    let import = |verifying| Import { job: 1, source: "a".into(), count: 3, verifying };
    assert_eq!(import(false).progress(0), "Preparing the import…");
    assert_eq!(import(false).progress(2), "Importing symbol 2 of 3…");
    assert_eq!(import(true).progress(0), "Verifying the unconfirmed symbol…");
}

/// Symbols that were written but couldn't be reloaded are reported so, without an offer to show
/// them in a catalog that doesn't have them.
#[test]
fn a_failed_reload_after_an_import_is_reported() {
    let (mut app, _temp) = fixture();
    let mut state = opened(KICAD_SYMBOLS);
    state.choose(position(&state, "R_TEST"), true).unwrap();
    state.importing = Some(Import { job: 0, source: "workshop-source".into(), count: 1, verifying: false });
    app.library_editors.publisher.kicad_import = Some(json!({"symbols":[{"name":"R_TEST","id":"r-test","status":"imported"}]}));
    app.library_editors.publisher.kicad_refresh_error = Some("Refresh failed: gone.".into());
    app.take_kicad_result(&mut state);
    assert_eq!(state.status(position(&state, "R_TEST")), Some(Status::Imported));
    assert_eq!(state.error.as_deref(), Some("Refresh failed: gone."));
    assert!(state.saved.is_none());
}

/// Closing the window while it imports doesn't stop the import; the library notice reports it.
#[test]
fn closing_the_window_lets_the_import_finish() {
    let (mut app, temp) = fixture();
    app.open_kicad_import(&egui::Context::default(), Some(file(temp.path()))).unwrap();
    let mut h = harness(app, egui::vec2(1500., 900.));
    settle(&mut h);
    click(&mut h, "kicad_symbol_import:choose:R_TEST");
    settle(&mut h);
    click(&mut h, "kicad_symbol_import:primary");
    h.state_mut().dialog = Dialog::None;
    wait(&mut h, "the import", |app| !app.library_editors.publisher.busy());
    assert!(temp.path().join("workshop/symbols/r-test-r1.json").is_file());
    assert_eq!(h.state().library_editors.notice.as_deref(), Some("KiCad symbols: 1 imported."));
}
