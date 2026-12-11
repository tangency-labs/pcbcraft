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
    host.action(&key, Request::Start).unwrap();
    let first = provider.commands.recv().unwrap().generation;
    provider.publish(Event { generation: first, update: Update::Ready }).unwrap();
    host.poll(&ctx);
    assert_eq!(host.panes[&key].phase, Phase::Running);
    host.action(&key, Request::Stop).unwrap();
    provider.commands.recv().unwrap();
    provider.publish(Event { generation: first, update: Update::Stopped }).unwrap();
    host.poll(&ctx);
    host.action(&key, Request::Start).unwrap();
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

#[test]
fn full_request_queue_refuses_start_without_consuming_session_identity() {
    let (mut host, _provider, _ctx, key) = registered();
    for _ in 0..8 {
        host.panes[&key].port.commands.try_send(Command { generation: 0, request: Request::Visibility(false) }).unwrap();
    }
    let generation = host.next_generation;
    assert!(host.action(&key, Request::Start).is_err());
    assert_eq!(host.next_generation, generation);
    assert_eq!(host.panes[&key].phase, Phase::Stopped);
}

#[test]
fn stalled_start_is_cancelled_without_waiting_for_or_joining_the_provider() {
    let (mut host, provider, ctx, key) = registered();
    host.action(&key, Request::Start).unwrap();
    host.panes.get_mut(&key).unwrap().since = Instant::now() - Duration::from_secs(6);
    host.poll(&ctx);
    assert!(matches!(host.panes[&key].phase, Phase::Failed(_)));
    assert!(provider.cancelled());
    assert!(host.action(&key, Request::Start).is_err());
    host.action(&key, Request::Visibility(false)).unwrap();
    assert!(!host.panes[&key].visible);
}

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
