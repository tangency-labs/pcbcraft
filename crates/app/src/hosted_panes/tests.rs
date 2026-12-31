//! Lifecycle and contribution isolation tests without a native process or GPU.
use super::*;

fn registered() -> (Host, Provider, Context, String) {
    let ctx = Context::default();
    let (port, provider) = Port::channel(&ctx);
    let mut host = Host::default();
    let key = host.register(Contribution { owner: "test-provider".into(), id: "surface".into(), title: "Test surface".into() }, port).unwrap();
    (host, provider, ctx, key)
}

#[test]
fn failed_registration_preserves_existing_owner_and_cancels_only_the_rejected_port() {
    let (mut host, first, ctx, key) = registered();
    let (port, second) = Port::channel(&ctx);
    assert!(host.register(Contribution { owner: "other-provider".into(), id: "surface".into(), title: "Other".into() }, port).is_err());
    assert_eq!(host.active.as_deref(), Some(key.as_str()));
    assert!(!first.cancelled());
    assert!(second.cancelled());
    assert!(!host.unregister("unknown:surface"));
    assert!(host.unregister(&key));
    assert!(first.cancelled());
}

#[test]
fn stale_completions_cannot_replace_a_restarted_session_or_revive_a_stopped_one() {
    let (mut host, provider, ctx, key) = registered();
    host.action(&key, Request::Start { visible: true }).unwrap();
    let first = provider.commands.recv().unwrap().generation;
    provider.publish(Event { generation: first, update: Update::Ready }).unwrap();
    host.poll(&ctx);
    assert_eq!(host.panes[&key].phase, Phase::Running);
    host.action(&key, Request::Stop).unwrap();
    provider.commands.recv().unwrap();
    provider.publish(Event { generation: first, update: Update::Stopped }).unwrap();
    host.poll(&ctx);
    host.action(&key, Request::Start { visible: true }).unwrap();
    let second = provider.commands.recv().unwrap().generation;
    assert!(second > first);
    provider.publish(Event { generation: first, update: Update::Ready }).unwrap();
    provider.publish(Event { generation: first, update: Update::Stopped }).unwrap();
    host.poll(&ctx);
    assert_eq!(host.panes[&key].phase, Phase::Starting);
    provider.publish(Event { generation: second, update: Update::Ready }).unwrap();
    host.poll(&ctx);
    host.action(&key, Request::Stop).unwrap();
    provider.commands.recv().unwrap();
    provider.publish(Event { generation: second, update: Update::Stopped }).unwrap();
    provider.publish(Event { generation: second, update: Update::Ready }).unwrap();
    host.poll(&ctx);
    assert_eq!(host.panes[&key].phase, Phase::Stopped);
}

/// Queue refusal preserves the next generation and current lifecycle state.
#[test]
fn full_request_queue_refuses_start_without_consuming_session_identity() {
    let (mut host, _provider, _ctx, key) = registered();
    for _ in 0..8 {
        host.panes[&key].port.commands.try_send(Command { generation: 0, request: Request::Visibility(false) }).unwrap();
    }
    let generation = host.next_generation;
    assert!(host.action(&key, Request::Start { visible: true }).is_err());
    assert_eq!(host.next_generation, generation);
    assert_eq!(host.panes[&key].phase, Phase::Stopped);
}

#[test]
fn stalled_start_is_cancelled_without_waiting_for_or_joining_the_provider() {
    let (mut host, provider, ctx, key) = registered();
    host.action(&key, Request::Start { visible: true }).unwrap();
    host.panes.get_mut(&key).unwrap().since = Instant::now() - Duration::from_secs(6);
    host.poll(&ctx);
    assert!(matches!(host.panes[&key].phase, Phase::Failed(_)));
    assert!(provider.cancelled());
    assert!(host.action(&key, Request::Start { visible: true }).is_err());
    host.action(&key, Request::Visibility(false)).unwrap();
    assert!(!host.panes[&key].visible);
}

/// Congestion cancels the provider instead of silently losing its focus release.
#[test]
fn input_congestion_cancels_instead_of_losing_a_focus_release() {
    let (mut host, provider, ctx, key) = registered();
    let pane = host.panes.get_mut(&key).unwrap();
    pane.phase = Phase::Running;
    pane.focused = true;
    for _ in 0..8 {
        pane.port.commands.try_send(Command { generation: 0, request: Request::Visibility(false) }).unwrap();
    }
    host.input(&ctx, false, |_, _| false);
    assert!(provider.cancelled());
    assert!(!host.panes[&key].focused);
    assert!(matches!(host.panes[&key].phase, Phase::Failed(_)));
}

#[test]
fn configured_host_shortcuts_remain_local_while_surface_keys_are_consumed() {
    let (mut host, provider, ctx, key) = registered();
    let pane = host.panes.get_mut(&key).unwrap();
    pane.phase = Phase::Running;
    pane.focused = true;
    pane.rect = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100.0, 100.0));
    let make_key = |key| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
    let mut remaining = Vec::new();
    let mut output =
        ctx.run_ui(egui::RawInput { focused: true, events: vec![make_key(egui::Key::Q), make_key(egui::Key::Delete)], ..Default::default() }, |ui| {
            host.input(ui.ctx(), true, |key, _| key == egui::Key::Q);
            remaining = ui.input(|input| input.events.clone());
        });
    output.textures_delta.clear();
    assert!(remaining.iter().any(|event| matches!(event, egui::Event::Key { key: egui::Key::Q, .. })));
    assert!(!remaining.iter().any(|event| matches!(event, egui::Event::Key { key: egui::Key::Delete, .. })));
    assert!(provider.commands.try_iter().any(|command| matches!(command.request, Request::Input { events, .. } if events.iter().any(|event| matches!(event, egui::Event::Key { key: egui::Key::Delete, .. })))));
}

/// Normal startup retains the installed contribution and its provider.
#[test]
fn registration_survives_opening_a_project_through_the_normal_startup_worker() {
    let mut h = crate::tests::startup_harness();
    let (port, provider) = Port::channel(&h.ctx);
    let key = h
        .state_mut()
        .register_hosted_pane(Contribution { owner: "test-provider".into(), id: "startup".into(), title: "Startup surface".into() }, port)
        .unwrap();
    h.state_mut().set_startup_project(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/sensor-node/project.json"));
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        h.run();
        if h.state().session.project().is_some() && !h.state().files.busy() {
            break;
        }
        assert!(Instant::now() < deadline, "startup project did not finish opening");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(h.state().hosted_panes.active.as_deref(), Some(key.as_str()));
    assert!(h.state().hosted_panes.visible());
    assert!(!provider.cancelled());
}

/// Every start carries current visibility, including Hide during stopping and Show while stopped.
#[test]
fn restart_synchronizes_visibility_after_a_stopping_hide() {
    let (mut host, provider, ctx, key) = registered();
    host.action(&key, Request::Start { visible: true }).unwrap();
    let first = provider.commands.recv().unwrap().generation;
    host.action(&key, Request::Stop).unwrap();
    host.action(&key, Request::Visibility(false)).unwrap();
    provider.publish(Event { generation: first, update: Update::Stopped }).unwrap();
    host.poll(&ctx);
    host.action(&key, Request::Visibility(true)).unwrap();
    provider.commands.try_iter().for_each(drop);
    host.action(&key, Request::Start { visible: false }).unwrap();
    assert!(matches!(provider.commands.recv().unwrap().request, Request::Start { visible: true }));
}

/// A press uses its own position, and its release follows its owner across the boundary.
#[test]
fn pointer_batches_keep_inside_presses_and_their_outside_releases() {
    let (mut host, provider, ctx, key) = registered();
    host.panes.get_mut(&key).unwrap().phase = Phase::Running;
    host.panes.get_mut(&key).unwrap().rect = Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(100.0, 100.0));
    let button = |x, pressed| egui::Event::PointerButton {
        pos: egui::pos2(x, 50.0),
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let mut output = ctx.run_ui(
        egui::RawInput { focused: true, events: vec![button(99.0, true), egui::Event::PointerMoved(egui::pos2(101.0, 50.0))], ..Default::default() },
        |ui| host.input(ui.ctx(), true, |_, _| false),
    );
    output.textures_delta.clear();
    let input = provider.commands.recv().unwrap();
    assert!(
        matches!(input.request, Request::Input { focused: true, events } if events.iter().any(|e| matches!(e, egui::Event::PointerButton { pressed: true, .. })))
    );
    let mut output = ctx.run_ui(egui::RawInput { focused: true, events: vec![button(101.0, false)], ..Default::default() }, |ui| {
        host.input(ui.ctx(), true, |_, _| false)
    });
    output.textures_delta.clear();
    assert!(
        matches!(provider.commands.recv().unwrap().request, Request::Input { events, .. } if events.iter().any(|e| matches!(e, egui::Event::PointerButton { pressed: false, .. })))
    );
    let mut output = ctx.run_ui(
        egui::RawInput { focused: true, events: vec![button(101.0, true), egui::Event::PointerMoved(egui::pos2(99.0, 50.0))], ..Default::default() },
        |ui| host.input(ui.ctx(), true, |_, _| false),
    );
    output.textures_delta.clear();
    assert!(!provider.commands.try_iter().any(|command| matches!(command.request, Request::Input { events, .. } if events.iter().any(|e| matches!(e, egui::Event::PointerButton { pressed: true, .. })))));
}

/// Foreground input over the surface remains in egui instead of leaking into the provider.
#[test]
fn foreground_widget_keeps_its_keys_and_does_not_focus_the_covered_pane() {
    let (mut host, provider, ctx, key) = registered();
    let pane = host.panes.get_mut(&key).unwrap();
    pane.phase = Phase::Running;
    pane.rect = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100.0, 100.0));
    pane.focused = true;
    pane.layer = Some(egui::LayerId::background());
    for _ in 0..2 {
        let mut output = ctx.run_ui(
            egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(500.0, 500.0))), ..Default::default() },
            |ui| {
                egui::Area::new(egui::Id::unique("foreground-test"))
                    .order(egui::Order::Foreground)
                    .fixed_pos(egui::pos2(1.0, 1.0))
                    .default_size(egui::vec2(200.0, 200.0))
                    .show(ui.ctx(), |ui| {
                        ui.set_min_size(egui::vec2(200.0, 200.0));
                        ui.label("Foreground control");
                    });
            },
        );
        output.textures_delta.clear();
    }
    assert_eq!(ctx.layer_id_at(egui::pos2(50.0, 50.0)).unwrap().order, egui::Order::Foreground);
    let mut retained = Vec::new();
    let events = vec![
        egui::Event::PointerButton {
            pos: egui::pos2(50.0, 50.0),
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        },
        egui::Event::Text("composer".into()),
    ];
    let mut output = ctx.run_ui(egui::RawInput { focused: true, events, ..Default::default() }, |ui| {
        host.input(ui.ctx(), true, |_, _| false);
        retained = ui.input(|input| input.events.clone());
    });
    output.textures_delta.clear();
    assert!(!host.panes[&key].focused);
    assert!(retained.iter().any(|event| matches!(event, egui::Event::Text(text) if text == "composer")));
    assert!(
        !provider.commands.try_iter().any(
            |command| matches!(command.request, Request::Input { events, .. } if events.iter().any(|event| matches!(event, egui::Event::Text(_))))
        )
    );
}

/// Leased resources are released on stop and when stale completions are discarded.
#[test]
fn leased_frames_follow_generation_and_stop_lifetimes() {
    struct Lease(Arc<std::sync::atomic::AtomicUsize>);
    impl FrameLease for Lease {
        fn texture_id(&self) -> egui::TextureId {
            egui::TextureId::User(42)
        }
    }
    impl Drop for Lease {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    let (mut host, provider, ctx, key) = registered();
    host.action(&key, Request::Start { visible: true }).unwrap();
    let generation = provider.commands.recv().unwrap().generation;
    let dropped = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    provider.publish(Event { generation, update: Update::Ready }).unwrap();
    provider.publish(Event { generation, update: Update::LeasedFrame(Arc::new(Lease(dropped.clone()))) }).unwrap();
    host.poll(&ctx);
    assert_eq!(dropped.load(Ordering::SeqCst), 0);
    host.action(&key, Request::Stop).unwrap();
    assert_eq!(dropped.load(Ordering::SeqCst), 1);
    provider.publish(Event { generation: generation + 1, update: Update::LeasedFrame(Arc::new(Lease(dropped.clone()))) }).unwrap();
    host.poll(&ctx);
    assert_eq!(dropped.load(Ordering::SeqCst), 2);
}

/// Focus loss cancels every owned press even when the platform never reports a release.
#[test]
fn focus_loss_releases_buttons_once() {
    let (mut host, provider, ctx, key) = registered();
    let pane = host.panes.get_mut(&key).unwrap();
    pane.phase = Phase::Running;
    pane.focused = true;
    pane.pressed = vec![egui::PointerButton::Primary, egui::PointerButton::Secondary];
    host.input(&ctx, false, |_, _| false);
    let Request::Input { events, focused } = provider.commands.try_recv().unwrap().request else { panic!("expected focus loss") };
    assert!(!focused);
    assert!(matches!(
        events.as_slice(),
        [
            egui::Event::PointerButton { button: egui::PointerButton::Primary, pressed: false, .. },
            egui::Event::PointerButton { button: egui::PointerButton::Secondary, pressed: false, .. },
            egui::Event::PointerGone
        ]
    ));
    host.input(&ctx, false, |_, _| false);
    assert!(provider.commands.try_recv().is_err());
}

/// Reserved Quit reaches the host even after the pane requests egui keyboard focus.
#[test]
fn surface_focus_allows_reserved_quit() {
    let (mut host, _provider, ctx, key) = registered();
    let pane = host.panes.get_mut(&key).unwrap();
    pane.phase = Phase::Running;
    pane.focused = true;
    let widget = egui::Id::unique("test-surface");
    pane.widget = Some(widget);
    let mut app = crate::PcbApp::default();
    app.hosted_panes = host;
    let modifiers = egui::Modifiers { command: true, ctrl: !cfg!(target_os = "macos"), mac_cmd: cfg!(target_os = "macos"), ..Default::default() };
    let event = egui::Event::Key { key: egui::Key::Q, physical_key: None, pressed: true, repeat: false, modifiers };
    let mut output = ctx.run_ui(egui::RawInput { focused: true, events: vec![event], ..Default::default() }, |ui| {
        ui.memory_mut(|m| m.request_focus(widget));
        let keymap = &app.keymap;
        app.hosted_panes.input(ui.ctx(), true, |key, mods| keymap.matches_key_event(crate::keymap::FILE_QUIT, key, mods));
        app.shortcuts(ui.ctx(), false, app.views.active.id());
    });
    output.textures_delta.clear();
    assert!(app.windows.quit_requested);
}

/// An embedded refusal must not consume one of the limited unsaved definition slots.
#[test]
fn embedded_authoring_refusal_leaves_no_document() {
    let mut app = crate::PcbApp::default();
    app.embedded_example = true;
    let kind = pcbcraft_engine::authoring::Kind::Symbol;
    assert!(app.fork_library_selection(kind).unwrap_err().contains("embedded"));
    app.new_library_item(kind);
    assert!(app.message.as_deref().unwrap().contains("embedded"));
    assert!(!app.library_editors.has_documents());
}
