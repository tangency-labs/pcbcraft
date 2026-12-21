use super::*;
use crate::tests::{board_views::board_harness, click, same_frame_click};
use egui_kittest::{Harness, kittest::Queryable};

/// Put a comment on the fixture's footprint and open the card.
fn commented<'a>() -> Harness<'a, PcbApp> {
    let mut h = board_harness();
    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    let app = h.state_mut();
    let board = app.session.project().and_then(Project::board_target).unwrap().board;
    let footprint = app.session.project().unwrap().board_view(app.views.active.board.target.unwrap()).unwrap().footprint_ids().next().unwrap();
    let params = json!({"board":board,"object":{"footprint":footprint},"text":"Move this closer","author":"Ada"});
    assert!(app.run_comment(review_comments::ADD, params), "{:?}", app.message);
    app.comments.open = true;
    h.run();
    h
}

fn only(h: &Harness<'_, PcbApp>) -> Uuid {
    *h.state().session.project().unwrap().review_comments().keys().next().unwrap()
}

/// Where the first listed comment's bubble is on the active canvas.
fn bubble(h: &Harness<'_, PcbApp>) -> egui::Pos2 {
    let camera = &h.state().views.active.camera;
    let at = camera.screen(h.state().comments.rows[0].at, camera.painted_rect().unwrap());
    pcbcraft_chrome::comment_marker::bounds(at).center()
}

#[test]
fn the_list_filters_by_state_and_resolving_is_one_undo_step() {
    let mut h = commented();
    let id = only(&h);
    let subject = h.state().comments.rows[0].subject.clone();
    click(&mut h, &format!("{subject} · Move this closer"));
    assert_eq!(h.state().comments.selected, Some(id));
    let revision = h.state().session.revision();
    click(&mut h, "Resolve");
    assert!(h.state().session.project().unwrap().review_comments()[&id].resolved);
    assert_eq!(h.state().session.revision(), revision + 1);
    h.get_by_label("Reopen");

    // The chosen thread stays in view until another is chosen, though the filter excludes it.
    h.state_mut().comments.selected = None;
    h.run();
    h.get_by_label("No open comments");
    h.state_mut().run("edit.undo", &json!({}));
    h.run();
    assert!(!h.state().session.project().unwrap().review_comments()[&id].resolved);
    assert!(h.query_by_label("No open comments").is_none());
}

#[test]
fn a_marker_opens_its_thread_without_changing_the_selection() {
    let mut h = commented();
    h.state_mut().comments.open = false;
    h.run();
    let before = h.state().views.active.board.selection.clone();
    let at = bubble(&h);
    same_frame_click(&mut h, at);
    h.run();
    assert!(h.state().comments.open);
    assert_eq!(h.state().comments.selected, Some(only(&h)));
    assert_eq!(h.state().views.active.board.selection, before);

    // Hidden markers leave the same click to the canvas.
    let state = &mut h.state_mut().comments;
    (state.markers, state.open, state.selected) = (false, false, None);
    h.run();
    let at = bubble(&h);
    same_frame_click(&mut h, at);
    assert!(!h.state().comments.open);
}

/// Comments on one object share a bubble that stays on its point. Its menu opens any of them.
#[test]
fn comments_on_one_point_open_from_a_menu() {
    let mut h = commented();
    let anchor = h.state().session.project().unwrap().review_comments()[&only(&h)].anchor.clone();
    let review_comments::Place::Board(board) = anchor.place else { panic!("{anchor:?}") };
    for n in 1..20 {
        let params = json!({"board":board,"object":anchor.object,"text":format!("Check {n}"),"author":"Lin"});
        assert!(h.state_mut().run_comment(review_comments::ADD, params), "{:?}", h.state().message);
    }
    h.state_mut().comments.open = false;
    h.run();
    let at = bubble(&h);
    same_frame_click(&mut h, at);
    h.run();
    assert!(!h.state().comments.open, "the bubble opens its menu first");
    h.get_by_label("Ada: Move this closer");
    // Comments from one second are listed in the order of their random IDs, and a long menu scrolls:
    // take the second row, which always shows.
    let (second, name) = {
        let row = &h.state().comments.rows[1];
        (row.id, format!("{}: {}", row.author, row.text))
    };
    click(&mut h, &name);
    h.run();
    assert_eq!(h.state().comments.selected, Some(second));
    assert!(h.state().comments.open && !egui::Popup::is_any_open(&h.ctx));
}

#[test]
fn a_new_comment_attaches_to_the_selection_or_the_clicked_spot() {
    let mut h = commented();
    click(&mut h, "Add comment…");
    h.get_by_label("Click an object or a spot on the canvas");
    let footprint =
        h.state().session.project().unwrap().board_view(h.state().views.active.board.target.unwrap()).unwrap().footprint_ids().next().unwrap();
    let camera = &h.state().views.active.camera;
    let canvas = camera.painted_rect().unwrap();
    // An empty part of the canvas, clear of the cards and the footprint.
    let empty = egui::pos2(canvas.center().x, canvas.bottom() - 140.);
    let spot = camera.snap(empty, canvas);
    same_frame_click(&mut h, empty);
    h.run();
    assert!(h.state().comments.subject.as_ref().is_some_and(|subject| subject.object.is_none() && subject.at == Some(spot)));

    // A click while the form is closed, or while it is collapsed, leaves the spot.
    let ctx = h.ctx.clone();
    let elsewhere = empty - egui::vec2(60., 0.);
    h.state_mut().set_panel(&ctx, crate::window_commands::Panel::Comments, false).unwrap();
    h.run();
    same_frame_click(&mut h, elsewhere);
    h.run();
    h.state_mut().set_panel(&ctx, crate::window_commands::Panel::Comments, true).unwrap();
    h.state_mut().comments.collapsed = true;
    h.run();
    same_frame_click(&mut h, elsewhere);
    h.run();
    h.state_mut().comments.collapsed = false;
    h.run();
    assert!(h.state().comments.subject.as_ref().is_some_and(|subject| subject.at == Some(spot)));

    h.state_mut().views.active.board.selection = [footprint.clone()].into();
    h.run();
    assert!(
        h.state().comments.subject.as_ref().is_some_and(|subject| matches!(&subject.object, Some(Object::Footprint(id)) if *id == footprint)),
        "a selected object comes before the spot"
    );

    h.state_mut().views.active.board.selection.clear();
    h.state_mut().preferences.comment_author = "Grace".into();
    h.state_mut().comments.draft.as_mut().unwrap().text = "Keep this clear".into();
    h.run();
    click(&mut h, "Add");
    let project = h.state().session.project().unwrap();
    let added = project.review_comments().values().find(|comment| comment.author == "Grace").unwrap();
    assert_eq!((added.text.as_str(), added.anchor.at, added.anchor.object.is_none()), ("Keep this clear", spot, true));
    assert!(h.state().comments.draft.is_none());
    assert_eq!(h.state().comments.selected, Some(added.id));
}

/// While a net is highlighted, a clicked spot is a place on that net.
#[test]
fn a_new_comment_attaches_to_the_highlighted_net() {
    let (mut h, _) = crate::tests::two_nets_harness();
    let net = h.state().session.project().unwrap().net_identity_names().into_iter().find(|(_, name)| name == "NA").unwrap().0;
    let app = h.state_mut();
    let (view, target) = (app.views.active.id(), app.views.active.board.target.unwrap());
    let board = app.session.project().unwrap().board_view(target).unwrap();
    let member = (0..).find(|&member| board.net_membership_name(member).as_deref() == Some("NA")).unwrap();
    let source = Some(crate::net_highlight::Source::Board(member));
    app.views.set_net_probe(view, &app.session, source, app.preferences.selection_follow).unwrap();
    let spot = Point { x_nm: 3_000_000, y_nm: 4_000_000 };
    app.comments.open = true;
    app.preferences.comment_author = "Ada".into();
    app.comments.draft = Some(Draft { text: "Keep this short".into(), spot: Some((Place::Board(target.board), spot)) });
    h.run();
    assert_eq!(h.state().comments.subject.as_ref().unwrap().label, "net NA");
    click(&mut h, "Add");
    let added = h.state().session.project().unwrap().review_comments().values().next().unwrap();
    assert_eq!((&added.anchor.object, added.anchor.at), (&Some(Object::Net(net)), spot));
    assert_eq!(h.state().comments.rows[0].subject, "Net NA");

    // Without the highlight the same click is only a spot.
    h.state_mut().views.clear_net_probe();
    h.state_mut().comments.draft = Some(Draft { text: "Here".into(), spot: Some((Place::Board(target.board), spot)) });
    h.run();
    assert!(h.state().comments.subject.as_ref().unwrap().object.is_none());
}

#[test]
fn a_refused_comment_keeps_the_typed_text() {
    let mut h = commented();
    let state = &mut h.state_mut().comments;
    state.draft = Some(Draft { text: "Keep me".into(), spot: None });
    state.action = Some(Action::Add(json!({"sheet":Uuid::from_u128(1),"at":{"x_nm":0,"y_nm":0},"text":"Keep me","author":"Ada"})));
    h.run();
    assert!(h.state().message.is_some());
    assert_eq!(h.state().comments.draft.as_ref().unwrap().text, "Keep me");
    assert_eq!(h.state().session.project().unwrap().review_comments().len(), 1);
}

#[test]
fn a_deleted_object_stays_listed_as_missing() {
    let mut h = commented();
    let board = h.state().views.active.board.target.unwrap();
    let footprint = h.state().session.project().unwrap().board_view(board).unwrap().footprint_ids().next().unwrap();
    let revision = h.state().session.revision();
    h.state_mut().run(pcbcraft_engine::DELETE_FOOTPRINTS, &json!({"footprints":[footprint],"expected_revision":revision}));
    h.run();
    assert_eq!(h.state().message, None);
    h.get_by_label("Deleted footprint · Move this closer");
}

/// Choosing a comment of another document opens that document in the same pane group.
#[test]
fn choosing_a_comment_on_a_sheet_shows_that_sheet() {
    let mut h = commented();
    let sheet = h.state().session.project().unwrap().sheet_target().id();
    let params = json!({"sheet":sheet,"at":{"x_nm":0,"y_nm":0},"text":"Check this net","author":"Ada"});
    assert!(h.state_mut().run_comment(review_comments::ADD, params));
    h.run();
    click(&mut h, "Spot · Check this net");
    h.run();
    assert_eq!(view_place(&h.state().views.active), Some(Place::Sheet(sheet)));
    assert!(h.state().comments.open && h.state().message.is_none());
}

/// A marker opens its thread from a collapsed card, and an unfinished comment waits meanwhile
/// with its text.
#[test]
fn a_marker_shows_its_thread_over_an_unfinished_comment() {
    let mut h = commented();
    click(&mut h, "Add comment…");
    h.state_mut().comments.draft.as_mut().unwrap().text = "Half a thought".into();
    h.state_mut().comments.collapsed = true;
    h.run();
    let at = bubble(&h);
    same_frame_click(&mut h, at);
    h.run();
    assert!(!h.state().comments.collapsed);
    h.get_by_label("Resolve");
    assert!(h.state().comments.subject.is_none(), "a waiting comment takes no clicks");
    click(&mut h, "Continue comment…");
    h.get_by_label("New comment");
    assert_eq!(h.state().comments.draft.as_ref().unwrap().text, "Half a thought");
}

/// Switching to another arrangement and back keeps the card open.
#[test]
fn an_arrangement_remembers_the_card() {
    let mut h = commented();
    let saved = h.state().arrangement_snapshot().unwrap();
    h.state_mut().comments.open = false;
    h.state_mut().restore_editor_panels(&saved);
    assert!(h.state().comments.open);
    let json = serde_json::to_value(crate::arrangements::PanelState::default()).unwrap();
    assert!(json.get("comments").is_none(), "a closed card leaves the saved form unchanged");
}

/// Comments, the Net Inspector and Properties each have their own panel, so they stay open
/// together and stack without overlapping.
#[test]
fn the_card_stays_open_beside_the_net_inspector() {
    use crate::window_commands::Panel;
    let mut h = commented();
    let ctx = h.ctx.clone();
    h.state_mut().set_panel(&ctx, Panel::Comments, true).unwrap();
    h.state_mut().set_panel(&ctx, Panel::Nets, true).unwrap();
    h.run();
    assert!(h.state().net_inspector.open && h.state().comments.open);
    let (nets, comments) = (h.state().net_inspector.rect, h.state().comments.rect);
    assert!(nets.is_positive() && comments.is_positive());
    assert!(!nets.intersects(comments), "{nets:?} {comments:?}");
    h.get_by_label("Move Properties");
    h.state_mut().set_panel(&ctx, Panel::Nets, false).unwrap();
    assert!(h.state().comments.open);
}
