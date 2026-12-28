//! Matching transport and editor authority through the native request router.
use super::*;
use pcbcraft_engine::{INITIALIZE_BOARD_SETUP, PREVIEW_BOARD_SETUP, SET_BOARD_SETUP, command_api::COMMAND_API_VERSION};
use pcbcraft_mcp::{Backend, live::Remote};

/// A valid stock configuration with many intentionally overlapping named copper groups.
fn fixture() -> (PcbApp, Value, Value, Value) {
    let mut app = PcbApp::default();
    let s = &mut app.session;
    s.apply("project.new", &json!({"create_board":true})).unwrap();
    let board = s.project().unwrap().board_target().unwrap().board;
    s.apply(INITIALIZE_BOARD_SETUP, &json!({"board":board,"copper_layers":64,"expected_revision":s.revision()})).unwrap();
    let original = s.inspect()["project"]["board"]["setup"].clone();
    let layers: Vec<_> = s.project().unwrap().board_setup().unwrap().copper_stack().map(|copper| copper.layer).collect();
    let mut candidate = original.clone();
    candidate["stackup"]["layer_groups"] =
        json!((0..64).map(|n| { json!({"id":uuid::Uuid::from_u128(n+1),"name":format!("Group {n}"),"layers":layers}) }).collect::<Vec<_>>());
    assert!(serde_json::to_vec(&candidate).unwrap().len() > craft_control::loopback::AUTH_LIMIT);
    (app, json!(board), original, candidate)
}

/// Exercise the real CLI backend and authenticated socket, and let real editor dispatch run.
fn execute(app: &mut PcbApp, ctx: &egui::Context, command: &'static str, params: Value) -> Result<Value, Failure> {
    let endpoint = app.live_control.as_ref().unwrap();
    let mut bridge = Remote::new(endpoint.port(), endpoint.secret()).unwrap();
    thread::scope(|scope| {
        let worker = scope.spawn(move || {
            bridge.execute(json!({"command":command,"params":params,"inspect":false,"version":COMMAND_API_VERSION})).map(|(value, _)| value)
        });
        let deadline = Instant::now() + Duration::from_secs(8);
        while !worker.is_finished() {
            assert!(Instant::now() < deadline, "live Setup did not answer");
            app.poll_live_control(ctx);
            app.poll_remote_block(ctx);
            thread::yield_now();
        }
        worker.join().unwrap()
    })
}

/// Without letting the editor consume its queue, wait for the socket to retire an expired upload.
/// The remaining tiny queue entry must not own either the body or the process-wide permit.
fn expired_upload_releases_queued_body(ctx: &egui::Context, params: &Value) {
    let endpoint = LiveControl::start_with_wait(ctx, Duration::from_millis(100)).unwrap();
    let mut bridge = Remote::new(endpoint.port(), endpoint.secret()).unwrap();
    let failure = bridge.execute(json!({"command":PREVIEW_BOARD_SETUP,"params":params,"inspect":false})).unwrap_err();
    assert_eq!(failure.code(), "no_reply");
    let queued = endpoint.requests.try_recv().unwrap();
    assert!(queued.expired());
    assert!(queued.body.is_null());
    assert!(!queued.authority.has_setup_upload());
    let permit = SetupUploadPermit::acquire().unwrap();
    drop((queued, permit));
}

/// Preview is read-only. A matching large Apply changes the board once; a stale one does not.
#[test]
fn large_setup_uses_existing_revision_preview_and_undo() {
    let (mut app, board, original, candidate) = fixture();
    let ctx = egui::Context::default();
    app.live_control = Some(LiveControl::start(&ctx).unwrap());
    let before = app.session.snapshot().unwrap();
    let revision = app.session.revision();
    let params = json!({"board":board,"expected_revision":revision,"setup":candidate});
    expired_upload_releases_queued_body(&ctx, &params);
    let preview = execute(&mut app, &ctx, PREVIEW_BOARD_SETUP, params.clone()).unwrap();
    assert_eq!(preview["board_setup_preview"]["can_apply"], true, "{preview}");
    assert_eq!(app.session.revision(), revision);
    assert!(Arc::ptr_eq(&before, &app.session.snapshot().unwrap()));
    let mut apply = params;
    apply["plan_token"] = preview["board_setup_preview"]["plan_token"].clone();
    let reply = execute(&mut app, &ctx, SET_BOARD_SETUP, apply.clone()).unwrap();
    assert_eq!(reply, json!({"revision":revision+1}));
    let changed = app.session.inspect()["project"]["board"]["setup"].clone();
    assert_eq!(changed["stackup"]["layer_groups"].as_array().unwrap().len(), 64);
    assert_eq!(execute(&mut app, &ctx, SET_BOARD_SETUP, apply).unwrap_err().code(), "stale_revision");
    assert_eq!(app.session.inspect()["project"]["board"]["setup"], changed);
    app.session.apply("edit.undo", &Value::Null).unwrap();
    assert_eq!(app.session.inspect()["project"]["board"]["setup"], original);
    assert_eq!(app.session.revision(), revision + 2);
    // Exercise the same process-wide upload permit sequentially, not in competing tests.
    large_block_preview_and_insert(&mut app, &ctx);
}

/// Hold the real worker closure before its first cancellation check, independently of thread
/// scheduling. Answering the cancelled request must not admit another large upload yet.
fn cancelled_block_holds_upload(app: &PcbApp, params: &Value, observed_cancel: bool) {
    let body = json!({"method":"engine.execute","params":{"command":pcbcraft_engine::clipboard::blocks::INSERT,"params":params}});
    let (mut request, reply) = Request::local(Value::Null, Instant::now() + Duration::from_secs(5), 0);
    let permit = SetupUploadPermit::acquire().unwrap();
    *request.authority.setup_upload.lock().unwrap() = Some(SetupUpload::Queued(body, permit));
    request.body = request.authority.admit_setup_upload().unwrap();
    let job = app.session.prepare_insert_block(&request.take_command_params()).unwrap();
    let worker = request.authority.block_worker(job);
    request.authority.cancel();
    request.answer(Err(Failure::new(ErrorCode::Cancelled, "Cancelled block")));
    assert_eq!(reply.try_recv().unwrap()["code"], "cancelled");
    assert!(matches!(SetupUploadPermit::acquire(), Err(error) if error.code() == ErrorCode::Busy.as_str()));
    // Cancellation can arrive on either side of the worker's last checkpoint.
    let result = worker(&AtomicBool::new(observed_cancel));
    assert_eq!(result.outcome.as_ref().unwrap().is_none(), observed_cancel);
    assert!(matches!(SetupUploadPermit::acquire(), Err(error) if error.code() == ErrorCode::Busy.as_str()));
    drop(result);
    drop(SetupUploadPermit::acquire().unwrap());
}

/// A ready expanded block result refused by a modal opened after dispatch must drop its
/// prepared payload and worker permit before `request.answer` frees the upload slot.
fn refused_ready_block_drops_payload_before_slot_release(app: &mut PcbApp, ctx: &egui::Context, params: &Value) {
    let body = json!({"method":"engine.execute","params":{"command":pcbcraft_engine::clipboard::blocks::INSERT,"params":params}});
    let generation = app.live_control.as_ref().unwrap().current();
    let port = app.live_control.as_ref().unwrap().port();
    let (mut request, reply) = Request::local(Value::Null, Instant::now() + Duration::from_secs(5), generation);
    let permit = SetupUploadPermit::acquire().unwrap();
    *request.authority.setup_upload.lock().unwrap() = Some(SetupUpload::Queued(body, permit));
    request.body = request.authority.admit_setup_upload().unwrap();
    let source = pcbcraft_engine::clipboard::blocks::BlockSource::capture(&app.session);
    let job = app.session.prepare_insert_block(&request.take_command_params()).unwrap();
    let worker = request.authority.block_worker(job);
    let ready = worker(&AtomicBool::new(false));
    let (tx, rx) = mpsc::sync_channel(1);
    tx.send(ready).unwrap();
    app.remote_block.pending = Some(PendingBlock {
        source,
        command: pcbcraft_engine::clipboard::blocks::INSERT,
        _cancel: CancelOnDrop(Arc::new(AtomicBool::new(false))),
        result: rx,
        request,
        chat: false,
        port,
    });
    assert!(matches!(SetupUploadPermit::acquire(), Err(error) if error.code() == ErrorCode::Busy.as_str()));
    app.dialog = crate::Dialog::CommandSearch(crate::command_search::CommandSearchState::default());
    app.poll_remote_block(ctx);
    app.dialog = crate::Dialog::None;
    assert_eq!(reply.try_recv().unwrap()["code"], ErrorCode::Busy.as_str());
    drop(SetupUploadPermit::acquire().unwrap());
}

/// Even an insert larger than the authentication frame is a single revision-checked edit.
fn large_block_preview_and_insert(app: &mut PcbApp, ctx: &egui::Context) {
    use pcbcraft_engine::clipboard::blocks::{CAPTURE, INSERT};
    app.session.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":app.session.revision()})).unwrap();
    let revision = app.session.revision();
    let capture = execute(app, ctx, CAPTURE, json!({"name":"Large","expected_revision":revision})).unwrap();
    let text = format!("{}{}", capture["block"].as_str().unwrap(), " ".repeat(craft_control::loopback::AUTH_LIMIT));
    let mut params = json!({"text":text,"expected_revision":revision,"x_nm":25_400_000,"y_nm":0,"dry_run":true});
    for observed in [true, false] {
        cancelled_block_holds_upload(app, &params, observed);
    }
    refused_ready_block_drops_payload_before_slot_release(app, ctx, &params);
    assert_eq!(execute(app, ctx, INSERT, params.clone()).unwrap()["block_preview"]["name"], "Large");
    assert_eq!(app.session.revision(), revision);
    params["dry_run"] = false.into();
    for observed in [true, false] {
        cancelled_block_holds_upload(app, &params, observed);
    }
    refused_ready_block_drops_payload_before_slot_release(app, ctx, &params);
    execute(app, ctx, INSERT, params).unwrap();
    assert_eq!(app.session.project().unwrap().sheet_symbols().len(), 1);
    app.session.apply("edit.undo", &Value::Null).unwrap();
    assert!(app.session.project().unwrap().sheet_symbols().is_empty());
}
