//! `ui.screenshot` pictures: taken from a settled paint, cropped to a view with its mapping,
//! refused with reasons, and held by the live host until the picture or the caller is gone.
use super::*;

/// The ready window's size in logical points, which is also its frame in pixels at scale 1.
const SIZE: [usize; 2] = [1600, 1000];

/// A frame of the ready window, as its paint would hand it back.
fn frame() -> egui::ColorImage {
    egui::ColorImage::new(SIZE, vec![egui::Color32::from_rgb(20, 30, 40); SIZE[0] * SIZE[1]])
}

/// Let the request settle and paint until its frame is asked of the window.
fn take(h: &mut Harness<'_, PcbApp>, token: u64) {
    h.state_mut().automation.shots.settle();
    for _ in 0..5 {
        h.step();
        if h.state().automation.shots.taken().contains(&token) {
            return;
        }
    }
    panic!("screenshot {token} was not taken");
}

/// Start the delivered frame's encoder and await its result through the test seam. Encoding
/// runs on a worker, so simulated paint counts and short polling delays cannot bound its work
/// on a loaded CI host. The seam still fails if no encoder finishes within its bounded wait.
fn answer(h: &mut Harness<'_, PcbApp>, token: u64) -> Result<Value, String> {
    let ctx = h.ctx.clone();
    h.state_mut().automation.shots.begin_encoding(&ctx);
    h.state_mut().automation.shots.wait_for_encoders();
    h.state_mut()
        .automation_screenshots(&ctx)
        .into_iter()
        .find(|(answered, _)| *answered == token)
        .unwrap_or_else(|| panic!("screenshot {token} was not answered"))
        .1
}

/// The token of an accepted request.
fn request(h: &mut Harness<'_, PcbApp>, params: Value) -> u64 {
    let pending = command(h, "ui.screenshot", params).unwrap();
    assert_eq!(pending["state"], "pending", "{pending}");
    pending["screenshot"].as_u64().unwrap()
}

/// A window picture comes from a paint after the request has settled, names the layout it
/// shows, and leaves the project, its history and the views as they were.
#[test]
fn a_window_screenshot_comes_from_a_settled_paint_and_changes_nothing() {
    let mut h = ready();
    let before = (h.state().session.inspect(), h.state().session.revision(), h.state().session.history_root_revision());
    let views = h.state().views.hosts[&HostId::ROOT].layout.visible_views();
    let token = request(&mut h, json!({"window":0}));
    h.step();
    assert!(h.state().automation.shots.taken().is_empty(), "taken before the views settled");
    take(&mut h, token);
    let window = command(&mut h, "ui.window", json!({"window":0})).unwrap();
    h.state().automation.shots.deliver(token, frame());
    let shot = answer(&mut h, token).unwrap();
    assert_eq!((&shot["width"], &shot["height"], &shot["window"]), (&json!(1600), &json!(1000), &json!(0)), "{shot}");
    assert_eq!((&shot["layout"], &shot["scale"]), (&window["layout"], &json!(1.0)));
    assert_eq!(shot["rect"], json!([0.0, 0.0, 1600.0, 1000.0]));
    assert!(shot["view"].is_null());
    assert_eq!(shot["mime_type"], "image/png");
    assert!(shot["png_base64"].as_str().unwrap().starts_with("iVBORw0KGgo"), "a base64 PNG");
    assert_eq!((h.state().session.inspect(), h.state().session.revision(), h.state().session.history_root_revision()), before);
    assert_eq!(h.state().views.hosts[&HostId::ROOT].layout.visible_views(), views);
}

/// A view picture is cropped to that view's canvas, and its mapping places model points where
/// `ui.project` puts them, measured from the picture's corner.
#[test]
fn a_view_screenshot_is_cropped_to_its_canvas_with_its_mapping() {
    let mut h = ready();
    let view = h.state().views.hosts[&HostId::ROOT].focused;
    let token = request(&mut h, json!({"window":0,"view":view.0,"max_side":4096}));
    take(&mut h, token);
    h.state().automation.shots.deliver(token, frame());
    let shot = answer(&mut h, token).unwrap();
    let rect: Vec<f64> = shot["rect"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    assert!(rect[2] < 1600.0 && rect[3] < 1000.0, "the canvas, not the window: {shot}");
    assert_eq!((shot["width"].as_f64(), shot["height"].as_f64()), (Some(rect[2].round()), Some(rect[3].round())));
    assert_eq!(shot["view"]["id"], view.0);
    for (x_nm, y_nm) in [(0, 0), (5_080_000, -2_540_000)] {
        let at = command(&mut h, "ui.project", json!({"view":view.0,"at":{"x_nm":x_nm,"y_nm":y_nm}})).unwrap();
        let mapping = &shot["view"];
        let sign = if mapping["mirrored"] == true { -1.0 } else { 1.0 };
        let x = mapping["origin"]["x"].as_f64().unwrap() + sign * x_nm as f64 / mapping["nm_per_pixel"]["x"].as_f64().unwrap();
        let y = mapping["origin"]["y"].as_f64().unwrap() + y_nm as f64 / mapping["nm_per_pixel"]["y"].as_f64().unwrap();
        let (want_x, want_y) = (at["x"].as_f64().unwrap() - rect[0], at["y"].as_f64().unwrap() - rect[1]);
        assert!((x - want_x).abs() <= 1.0 && (y - want_y).abs() <= 1.0, "({x}, {y}) for ({want_x}, {want_y}): {shot}");
    }
}

/// A view left out of a paint's canvases while it is still visible, as one that is navigating
/// is, keeps its request waiting instead of answering that the view is gone; the next paint
/// that publishes the canvas takes it.
#[test]
fn a_view_still_settling_keeps_its_screenshot_waiting() {
    let mut h = ready();
    let ctx = h.ctx.clone();
    let view = h.state().views.hosts[&HostId::ROOT].focused;
    let token = request(&mut h, json!({"window":0,"view":view.0}));
    h.state_mut().automation.shots.settle();
    for _ in 0..4 {
        h.state_mut().automation.snapshots.get_mut(&HostId::ROOT).unwrap().canvases.clear();
        h.state_mut().automation_issue_screenshots(&ctx, HostId::ROOT);
    }
    assert!(!h.state().automation.shots.taken().contains(&token), "waits while the view is unsettled");
    assert!(h.state_mut().automation_screenshots(&ctx).is_empty(), "not answered as a missing view");
    take(&mut h, token);
    h.state().automation.shots.deliver(token, frame());
    assert_eq!(answer(&mut h, token).unwrap()["view"]["id"], view.0);
}

/// A view that Home covers after its request was admitted is answered as no longer visible
/// when the request is due, rather than cropped from a canvas rectangle that now shows Home.
#[test]
fn a_view_covered_after_admission_is_not_captured() {
    let mut h = ready();
    let ctx = h.ctx.clone();
    let view = h.state().views.hosts[&HostId::ROOT].focused;
    let token = request(&mut h, json!({"window":0,"view":view.0}));
    h.state_mut().automation.shots.settle();
    h.state_mut().home = true;
    for _ in 0..3 {
        h.state_mut().automation_issue_screenshots(&ctx, HostId::ROOT);
    }
    assert!(!h.state().automation.shots.taken().contains(&token), "no frame is asked for a covered view");
    let answered = h.state_mut().automation_screenshots(&ctx);
    let (_, result) = answered.into_iter().find(|(answered, _)| *answered == token).expect("answered at once");
    assert_eq!(result.unwrap_err(), "The addressed view is no longer visible in this window");
}

/// An encoder whose request was forgotten keeps its admission slot until it finishes, so
/// disconnecting callers cannot run more than four encoders at once; its picture is dropped.
#[test]
fn a_forgotten_encoder_keeps_its_slot_until_it_finishes() {
    let mut h = ready();
    let ctx = h.ctx.clone();
    let token = request(&mut h, json!({"window":0}));
    take(&mut h, token);
    h.state().automation.shots.deliver(token, frame());
    h.state_mut().automation.shots.begin_encoding(&ctx);
    h.state_mut().automation_forget_screenshot(token);
    for _ in 0..3 {
        request(&mut h, json!({"window":0}));
    }
    let error = command(&mut h, "ui.screenshot", json!({"window":0})).unwrap_err();
    assert!(error.contains("already in progress"), "the running encoder holds its slot: {error}");
    h.state_mut().automation.shots.wait_for_encoders();
    assert!(h.state_mut().automation_screenshots(&ctx).iter().all(|(answered, _)| *answered != token), "its picture is dropped");
    request(&mut h, json!({"window":0}));
}

/// Requests the window cannot answer, including a detached window, are refused at once with
/// why; more than four in flight are refused; and requests whose window presents no frame are
/// answered after the deadline.
#[test]
fn screenshot_requests_are_refused_or_time_out_with_reasons() {
    let mut h = ready();
    for (params, reason) in [
        (json!({"window":9}), "Unknown editor window"),
        (json!({"window":0,"max_side":10}), "max_side must be from 64 to 4096"),
        (json!({"window":0,"max_side":5000}), "max_side must be from 64 to 4096"),
        (json!({"window":0,"view":999}), "There is no open view 999. Inspect the editor for the current view IDs."),
        (json!({"window":0,"path":"/tmp/shot.png"}), "no parameter `path`"),
        (json!({}), "needs `window`"),
    ] {
        let error = command(&mut h, "ui.screenshot", params.clone()).unwrap_err();
        assert!(error.contains(reason), "{params}: {error}");
    }
    let tokens: Vec<u64> = (0..4).map(|_| request(&mut h, json!({"window":0}))).collect();
    assert!(command(&mut h, "ui.screenshot", json!({"window":0})).unwrap_err().contains("already in progress"));
    take(&mut h, tokens[0]);
    h.state_mut().automation.shots.expire();
    // Taken and still queued requests alike are answered by the next collection.
    let ctx = h.ctx.clone();
    let mut answered = h.state_mut().automation_screenshots(&ctx);
    answered.sort_by_key(|(token, _)| *token);
    assert_eq!(answered.iter().map(|(token, _)| *token).collect::<Vec<_>>(), tokens);
    for (token, result) in answered {
        assert!(result.unwrap_err().contains("no frame in time"), "{token}");
    }
    request(&mut h, json!({"window":0}));
    // eframe never runs a Screenshot command for a detached editor's immediate viewport.
    let root = h.state().views.hosts[&HostId::ROOT].focused;
    let detached = h.state_mut().views.open_window(root).unwrap();
    h.step();
    let error = command(&mut h, "ui.screenshot", json!({"window":detached.0})).unwrap_err();
    assert!(error.contains("Detached editor windows cannot be captured yet"), "{error}");
    if !cfg!(target_os = "macos") {
        h.input_mut().viewports.get_mut(&egui::ViewportId::ROOT).unwrap().minimized = Some(true);
        h.step();
        assert!(command(&mut h, "ui.screenshot", json!({"window":0})).unwrap_err().contains("minimized"));
    }
}

/// A view that was closed, or that never existed, is refused with the reply the `view.*`
/// commands give for it: it names the ID and says where the current ones are. Nothing is
/// queued or changed, and the view that is still shown is captured as before.
#[test]
fn a_closed_or_unknown_view_is_refused_like_a_view_command() {
    let mut h = ready();
    let ctx = h.ctx.clone();
    let first = h.state().views.active.id();
    h.state_mut().run_window_command(&ctx, "view.split", &json!({"view":first.0,"split":true})).unwrap();
    h.run();
    h.run();
    let views = h.state().views.hosts[&HostId::ROOT].layout.visible_views();
    let closed = *views.iter().find(|view| **view != first).unwrap();
    h.state_mut().run_window_command(&ctx, "view.close", &json!({"view":closed.0})).unwrap();
    h.run();
    let before = (h.state().session.inspect(), h.state().session.revision(), h.state().views.hosts[&HostId::ROOT].layout.views());
    for view in [closed.0, 999] {
        let error = command(&mut h, "ui.screenshot", json!({"window":0,"view":view})).unwrap_err();
        assert!(error.contains(&format!("There is no open view {view}. Inspect the editor for the current view IDs.")), "{view}: {error}");
        assert_eq!(error, command(&mut h, "view.fit", json!({"view":view})).unwrap_err(), "{view}");
    }
    assert_eq!(h.state().automation.shots.last_token(), 0, "nothing was queued");
    assert_eq!((h.state().session.inspect(), h.state().session.revision(), h.state().views.hosts[&HostId::ROOT].layout.views()), before);
    let token = request(&mut h, json!({"window":0,"view":first.0}));
    take(&mut h, token);
    h.state().automation.shots.deliver(token, frame());
    assert_eq!(answer(&mut h, token).unwrap()["view"]["id"], first.0);
}

/// A view that is open but not shown, such as the schematic a pane keeps while it shows the
/// board, is not a missing view: its screenshot keeps the reply that it is not visible.
#[test]
fn a_kept_view_that_is_not_shown_keeps_its_own_reason() {
    let mut h = ready_board();
    let layout = &h.state().views.hosts[&HostId::ROOT].layout;
    let shown = layout.visible_views();
    let kept = layout.views().into_iter().find(|view| !shown.contains(view)).expect("the pane keeps its schematic view");
    let error = command(&mut h, "ui.screenshot", json!({"window":0,"view":kept.0})).unwrap_err();
    assert!(error.contains("The addressed view is not visible in this window"), "{error}");
    assert_eq!(h.state().automation.shots.last_token(), 0, "nothing was queued");
    request(&mut h, json!({"window":0,"view":shown[0].0}));
}

/// The live host holds an accepted request instead of sending its pending token and answers it
/// with the picture. One about to reach its connection's deadline is told why, one whose caller
/// is gone is answered as cancelled with its frame dropped, also on a pass without a paint.
#[test]
fn the_live_host_holds_a_screenshot_until_its_picture_or_its_caller_is_gone() {
    let mut h = ready();
    let ctx = h.ctx.clone();
    let generation = h.state().live_control.as_ref().unwrap().current();
    let body = json!({"method":"engine.execute","params":{"command":"ui.screenshot","params":{"window":0,"max_side":64}}});
    let send = |h: &mut Harness<'_, PcbApp>, deadline: Instant| {
        let (request, response) = crate::live_control::Request::local(body.clone(), deadline, generation);
        let result = request.dispatch(h.state_mut(), &ctx);
        h.state_mut().answer_or_hold(request, result, false);
        assert!(response.try_recv().is_err(), "the pending token is not the answer");
        response
    };
    let response = send(&mut h, Instant::now() + Duration::from_secs(60));
    let token = h.state().automation.shots.last_token();
    take(&mut h, token);
    h.state().automation.shots.deliver(token, frame());
    let reply = (0..400)
        .find_map(|_| {
            h.step();
            std::thread::sleep(Duration::from_millis(5));
            response.try_recv().ok()
        })
        .expect("the held request was answered");
    assert_eq!((&reply["result"]["width"], &reply["result"]["height"]), (&json!(64), &json!(40)), "{reply}");

    // The endpoint closes an expired request's socket without a reply, so a request inside the
    // answer margin, not yet expired, is told the stage it reached. One clock decides both.
    let deadline = Instant::now() + Duration::from_secs(60);
    let response = send(&mut h, deadline);
    let token = h.state().automation.shots.last_token();
    h.state_mut().poll_remote_screenshots_at(&ctx, deadline - Duration::from_millis(100));
    let reply = response.try_recv().unwrap();
    assert_eq!(reply["code"], "unavailable", "{reply}");
    assert!(reply["error"].as_str().unwrap().contains("presented no frame within this connection's reply time"), "{reply}");
    assert!(!h.state().automation_screenshot_awaits_frame(token), "forgotten");

    // At the deadline the request has expired: cancelled, and its frame is never taken.
    let response = send(&mut h, deadline);
    let token = h.state().automation.shots.last_token();
    h.state_mut().poll_remote_screenshots_at(&ctx, deadline);
    let reply = response.try_recv().unwrap();
    assert_eq!(reply["code"], "cancelled", "{reply}");
    assert!(!h.state().automation_screenshot_awaits_frame(token));
    h.step();
    assert!(!h.state().automation.shots.taken().contains(&token));

    // A picture that finished before the margin is delivered, not reported as unencoded.
    let response = send(&mut h, deadline);
    let token = h.state().automation.shots.last_token();
    take(&mut h, token);
    h.state().automation.shots.deliver(token, frame());
    h.state_mut().automation.shots.begin_encoding(&ctx);
    h.state_mut().automation.shots.wait_for_encoders();
    h.state_mut().poll_remote_screenshots_at(&ctx, deadline - Duration::from_millis(100));
    let reply = response.try_recv().unwrap();
    assert_eq!(reply["result"]["width"], 64, "{reply}");

    // A logic-only pass, without a paint, answers held requests too.
    let response = send(&mut h, Instant::now());
    h.state_mut().native_project_tick(&ctx, Duration::ZERO);
    assert_eq!(response.try_recv().unwrap()["code"], "cancelled");
    assert!(h.state_mut().automation_screenshots(&ctx).is_empty(), "nothing left to answer");
}

/// A 3D render or manufacturing pane draws with a camera of its own and never paints the 2D
/// one, so a screenshot addressed to it is refused at once with a reason, not left waiting for
/// a paint that never comes (#815). A whole-window screenshot is still accepted.
#[test]
fn render_and_manufacturing_panes_refuse_a_view_screenshot_at_once() {
    let mut h = ready();
    for workspace in ["render", "manufacturing"] {
        let views = crate::window_commands::inspect_editor(h.state())["views"].clone();
        let source = views.as_array().unwrap().iter().find(|entry| matches!(entry["workspace"].as_str(), Some("schematic" | "board"))).unwrap();
        let view = source["id"].as_u64().unwrap();
        command(&mut h, "app.set_workspace", json!({"view": view, "workspace": workspace, "placement": "beside"})).unwrap();
        h.run();
        let views = crate::window_commands::inspect_editor(h.state())["views"].clone();
        let pane =
            views.as_array().unwrap().iter().find(|entry| entry["workspace"] == workspace).unwrap_or_else(|| panic!("no {workspace} pane: {views}"));
        let error = command(&mut h, "ui.screenshot", json!({"window": 0, "view": pane["id"]})).unwrap_err();
        assert!(error.contains("no model canvas; capture the whole window instead"), "{workspace}: {error}");
        assert!(h.state().automation.shots.taken().is_empty(), "{workspace}");
        // Projecting a model point into the pane is refused for the same reason, not deferred.
        let projected = command(&mut h, "ui.project", json!({"view": pane["id"], "at": {"x_nm": 0, "y_nm": 0}})).unwrap_err();
        assert!(projected.contains("no model canvas"), "{workspace}: {projected}");
    }
    request(&mut h, json!({"window": 0}));
}
