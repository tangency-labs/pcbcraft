//! Ticketed design checks share the live endpoint's existing bounded native checker queue.

use super::{LiveEditor, PcbApp, Request, snapshot_worker_failure};
use crate::ui_automation::Owner;
use pcbcraft_engine::board::drc::{CheckProgress, CheckSource};
use pcbcraft_mcp::{Failure, design_check as jobs, live::Editor as _};
use serde_json::Value;
use std::{sync::atomic::Ordering, time::Duration};

/// Keep only the authenticated claim, not the captured board or report, after invalidation.
pub(super) struct StaleTicket {
    ticket: jobs::Ticket,
    owner: Owner,
}

impl std::fmt::Debug for StaleTicket {
    /// Do not expose ticket secrets or owner state.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StaleTicket").finish_non_exhaustive()
    }
}

pub(super) struct TicketedCheck {
    ticket: jobs::Ticket,
    owner: Owner,
    source: CheckSource,
    progress: CheckProgress,
    result: Option<Result<Value, Failure>>,
}

impl std::fmt::Debug for TicketedCheck {
    /// Show completion without exposing the ticket, snapshot or report.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TicketedCheck").field("completed", &self.result.is_some()).finish_non_exhaustive()
    }
}

impl PcbApp {
    /// Handle the opt-in tool at the same authenticated boundary as blocking `pcb.check_design`.
    /// Return other requests to their existing dispatcher.
    pub(crate) fn handle_check_job(&mut self, ctx: &egui::Context, request: Request, chat: bool) -> Option<Request> {
        if request.body()["method"] != jobs::METHOD {
            return Some(request);
        }
        let result = if request.expired() {
            Err(jobs::cancelled())
        } else {
            jobs::Request::parse(&request.body()["params"]).and_then(|action| self.call_check_job(ctx, &request, chat, action))
        };
        request.answer(result);
        None
    }

    /// Attach the current authenticated endpoint (and, for Assistant, the open turn) to job access.
    fn check_owner(&self, chat: bool, generation: u64) -> Option<Owner> {
        if chat {
            (self.assistant.turn_open() && self.assistant.generation() == Some(generation))
                .then(|| self.assistant.automation_owner(generation))
                .flatten()
        } else {
            self.live_control.as_ref().filter(|live| live.current() == generation).map(|live| live.automation_owner(false, generation))
        }
    }

    /// Start captures a read-only engine job. Poll or cancel can only affect that same ticket
    /// and endpoint generation; they don't require command approval a second time.
    fn call_check_job(&mut self, ctx: &egui::Context, request: &Request, chat: bool, action: jobs::Request<'_>) -> Result<Value, Failure> {
        let owner = self.check_owner(chat, request.generation()).ok_or_else(jobs::cancelled)?;
        self.retire_check_ticket();
        let (id, cancel) = match action {
            jobs::Request::Start(params) => {
                let command = pcbcraft_engine::CHECK_DESIGN;
                if self.remote_check.queue.busy() || self.remote_check.ticketed.is_some() {
                    return Err(jobs::busy());
                }
                if let Some(failure) = (LiveEditor { app: self, ctx }).refusal_failure(command) {
                    return Err(failure);
                }
                let job = self.session.design_check_job(params)?;
                let ticket = jobs::Ticket::new()?;
                let progress = job.progress();
                let response = ticket.progress(progress);
                self.remote_check.ticketed = Some(TicketedCheck { ticket, owner, source: job.source().clone(), progress, result: None });
                let job = super::RemoteCheckJob::Design(Box::new(job));
                self.remote_check.queue.submit(crate::board_drc::jobs::Request { id: 0, job });
                ctx.request_repaint();
                return Ok(response);
            }
            jobs::Request::Poll(id) => (id, false),
            jobs::Request::Cancel(id) => (id, true),
        };
        let matches = |endpoint: &Owner, ticket: &jobs::Ticket| {
            std::sync::Arc::ptr_eq(&endpoint.stopped, &owner.stopped) && endpoint.generation == owner.generation && ticket.matches(id)
        };
        if let Some(index) = self.remote_check.stale.iter().position(|entry| matches(&entry.owner, &entry.ticket)) {
            self.remote_check.stale.remove(index);
            return Err(if cancel { jobs::cancelled() } else { jobs::stale(&self.session) });
        }
        let check = self.remote_check.ticketed.as_mut().filter(|check| matches(&check.owner, &check.ticket)).ok_or_else(jobs::not_found)?;
        if cancel || !check.source.is_current(&self.session) {
            self.remote_check.ticketed = None;
            self.remote_check.queue.cancel();
            ctx.request_repaint();
            return Err(if cancel { jobs::cancelled() } else { jobs::stale(&self.session) });
        }
        if let Some(result) = check.result.take() {
            self.remote_check.ticketed = None;
            return result;
        }
        check.ticket.renew();
        Ok(check.ticket.progress(check.progress))
    }

    /// Revocation wins over publication and immediately releases the ticket. A canceled worker
    /// retains its capacity only until it acknowledges cancellation at its next batch boundary.
    pub(super) fn retire_check_ticket(&mut self) {
        let mut stale = std::mem::take(&mut self.remote_check.stale);
        let revoked = |ticket: &jobs::Ticket, endpoint: &Owner| {
            ticket.remaining().is_zero()
                || endpoint.stopped.load(Ordering::Acquire)
                || self.check_owner(endpoint.chat, endpoint.generation).is_none_or(|owner| !std::sync::Arc::ptr_eq(&endpoint.stopped, &owner.stopped))
        };
        stale.retain(|entry| !revoked(&entry.ticket, &entry.owner));
        if let Some(check) = &self.remote_check.ticketed {
            let discard = revoked(&check.ticket, &check.owner);
            if (discard || !check.source.is_current(&self.session))
                && let Some(check) = self.remote_check.ticketed.take()
            {
                self.remote_check.queue.cancel();
                if !discard {
                    if stale.len() == 64 {
                        stale.pop_front();
                    }
                    stale.push_back(StaleTicket { ticket: check.ticket, owner: check.owner });
                }
            }
        }
        self.remote_check.stale = stale;
    }

    /// Service ticketed work without waiting or blocking the editor. Return false when the
    /// conventional request path should run (it also drains a retired ticket's worker).
    pub(super) fn poll_check_ticket(&mut self, ctx: &egui::Context) -> bool {
        self.retire_check_ticket();
        let Some(check) = &mut self.remote_check.ticketed else { return false };
        let queue = &mut self.remote_check.queue;
        if let Some(update) = queue.progress() {
            check.progress = update;
        }
        if let Some(done) = queue.poll()
            && check.result.is_none()
        {
            check.result = Some(match done.report {
                Ok(Some(super::RemoteCheckReport::Design(report))) => Ok(jobs::completed(&done.source, *report)),
                Ok(_) => Err(jobs::cancelled()),
                Err(message) => Err(snapshot_worker_failure(done.schedule_failure, message)),
            });
        }
        ctx.request_repaint_after(if queue.busy() { Duration::from_millis(8) } else { check.ticket.remaining() });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live_control::{LiveControl, RequestAuthority};
    use pcbcraft_engine::persistence::{encode_documents, encode_packed};
    use pcbcraft_mcp::{Backend, Headless};
    use serde_json::json;
    use std::{
        collections::hash_map::RandomState,
        fs,
        hash::BuildHasher,
        sync::{Arc, mpsc},
        time::Instant,
    };

    /// Cancel the same unfinished command in both backends: the live one after real progress
    /// on the app's deterministic single-batch worker host, the headless one before its first
    /// poll (a headless poll may finish this small check in its time slice). The project is
    /// command-generated and saved on disk.
    #[test]
    fn design_check_midrun_cancel_preserves_saved_file_and_history() {
        let ctx = egui::Context::default();
        let mut app = PcbApp::default();
        app.session.apply("project.new", &json!({"create_board":true})).unwrap();
        let revision = app.session.revision();
        app.session.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":revision})).unwrap();
        let revision = app.session.revision();
        let documents = encode_documents(app.session.snapshot().unwrap()).unwrap();
        let live_before = app.session.inspect();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fixture.pc");
        fs::write(&path, encode_packed(app.session.snapshot().unwrap()).unwrap()).unwrap();
        let before = fs::read(&path).unwrap();
        let hasher = RandomState::new();
        let hash = hasher.hash_one(&before);
        let mut headless = Headless::with_project(pcbcraft_storage::open(&path).unwrap());
        let headless_before = headless.call("project.inspect", json!({})).unwrap();
        app.live_control = Some(LiveControl::start(&ctx).unwrap());
        let request = |app: &PcbApp, method: &str, args: Value| {
            let (reply, receive) = mpsc::sync_channel(1);
            let request = Request {
                body: json!({"method":method,"params":args}),
                deadline: Instant::now() + Duration::from_secs(2),
                reply,
                generation: app.live_control.as_ref().unwrap().current(),
                authority: Arc::new(RequestAuthority::default()),
                timing: None,
                warnings: Vec::new(),
            };
            (request, receive)
        };
        let live = |app: &mut PcbApp, args: Value| {
            let (request, receive) = request(app, jobs::METHOD, args);
            assert!(app.handle_check_job(&ctx, request, false).is_none());
            receive.try_recv().unwrap()
        };
        let blocking_request = |app: &PcbApp| request(app, "engine.execute", json!({"command":pcbcraft_engine::CHECK_DESIGN}));
        let start = json!({"action":"start"});
        let live_start = live(&mut app, start.clone())["result"].clone();
        let headless_start = headless.call(jobs::METHOD, start.clone()).unwrap();
        let live_ticket = &live_start["job"];
        let headless_ticket = &headless_start["job"];
        assert_eq!(live(&mut app, start)["code"], "busy");
        assert_eq!(live(&mut app, json!({"action":"cancel","job":headless_ticket}))["code"], "not_found");
        app.poll_remote_check(&ctx);
        app.poll_remote_check(&ctx);
        let live_progress = live(&mut app, json!({"action":"poll","job":live_ticket}));
        assert_eq!(live_progress["result"]["state"], "running");
        assert_eq!(headless_start["state"], "running");
        assert_ne!(live_progress["result"]["progress"]["stage"], live_start["progress"]["stage"]);
        assert_eq!(live(&mut app, json!({"action":"cancel","job":live_ticket}))["code"], "cancelled");
        assert_eq!(headless.call(jobs::METHOD, json!({"action":"cancel","job":headless_ticket})).unwrap_err().code(), "cancelled");
        app.poll_remote_check(&ctx);
        assert!(!app.remote_check.queue.busy());
        assert_eq!(live(&mut app, json!({"action":"poll","job":live_ticket}))["code"], "not_found");
        assert_eq!(headless.call(jobs::METHOD, json!({"action":"poll","job":headless_ticket})).unwrap_err().code(), "not_found");
        let after = fs::read(&path).unwrap();
        assert_eq!(hasher.hash_one(&after), hash);
        assert_eq!(after, before);
        assert_eq!(app.session.revision(), revision);
        assert_eq!(encode_documents(app.session.snapshot().unwrap()).unwrap(), documents);
        assert_eq!(app.session.inspect(), live_before);
        assert_eq!(headless.call("project.inspect", json!({})).unwrap(), headless_before);

        let stale = live(&mut app, json!({"action":"start"}));
        for _ in 0..32 {
            app.poll_remote_check(&ctx);
        }
        assert!(!app.remote_check.queue.busy());
        // The worker is idle, but the uncollected ticket still owns its result slot. A refused
        // caller may not own it, so the message must not tell it to collect or cancel the job.
        let neutral_busy = "A design check is already running or waiting to be collected; retry later";
        let (blocking, reply) = blocking_request(&app);
        app.start_remote_check(&ctx, blocking, false);
        let held = reply.try_recv().unwrap();
        assert_eq!(held["code"], "busy");
        assert_eq!(held["error"], neutral_busy);
        app.session.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":20000000,"y_nm":0,"expected_revision":revision})).unwrap();
        // The stale report no longer holds admission. Collecting it must not cancel its successor.
        let (blocking, reply) = blocking_request(&app);
        app.start_remote_check(&ctx, blocking, false);
        assert!(app.remote_check.queue.busy());
        assert_eq!(live(&mut app, json!({"action":"poll","job":stale["result"]["job"]}))["code"], "stale_revision");
        assert_eq!(live(&mut app, json!({"action":"poll","job":stale["result"]["job"]}))["code"], "not_found");
        // Another caller's blocking check holds the queue without a ticket: a second blocking
        // caller keeps the plain retry message, and a ticketed start is refused neutrally.
        let (second, second_reply) = blocking_request(&app);
        app.start_remote_check(&ctx, second, false);
        let queued = second_reply.try_recv().unwrap();
        assert_eq!(queued["code"], "busy");
        assert_eq!(queued["error"], "A board check is already running; retry after it completes");
        let ticketed = live(&mut app, json!({"action":"start"}));
        assert_eq!(ticketed["code"], "busy");
        assert_eq!(ticketed["error"], neutral_busy);
        for _ in 0..32 {
            app.poll_remote_check(&ctx);
        }
        assert_eq!(reply.try_recv().unwrap()["result"]["revision"], app.session.revision());

        let running = live(&mut app, json!({"action":"start"}));
        app.poll_remote_check(&ctx);
        let revision = app.session.revision();
        app.session.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":40000000,"y_nm":0,"expected_revision":revision})).unwrap();
        for _ in 0..32 {
            app.poll_remote_check(&ctx);
        }
        let revoked = live(&mut app, json!({"action":"start"}));
        assert_eq!(revoked["result"]["state"], "running");
        assert_eq!(live(&mut app, json!({"action":"cancel","job":running["result"]["job"]}))["code"], "cancelled");
        assert!(app.remote_check.queue.busy());
        app.live_control.as_ref().unwrap().next_generation();
        assert_eq!(live(&mut app, json!({"action":"poll","job":revoked["result"]["job"]}))["code"], "not_found");
        app.poll_remote_check(&ctx);
        assert!(!app.remote_check.queue.busy());
    }

    /// Ticketed `design_check_job` calls answer in one frame (`Waits::command`, not deferred),
    /// while blocking `pcb.check_design` keeps PR #818's deferred wait, and the loopback socket
    /// serves start/poll/cancel end to end without mutating the project.
    #[test]
    fn design_check_job_uses_command_wait_and_runs_over_loopback() {
        use crate::live_control::{Waits, is_deferred_job};
        use pcbcraft_mcp::live::Remote;

        let waits = Waits { command: Duration::from_secs(2), deferred: Duration::from_secs(600) };
        let ticket = "0".repeat(64);
        for params in [json!({"action":"start"}), json!({"action":"poll","job":ticket}), json!({"action":"cancel","job":ticket})] {
            let body = json!({"method":jobs::METHOD,"params":params});
            assert!(!is_deferred_job(&body), "ticketed lifecycle must not use deferred wait: {body}");
            assert_eq!(waits.for_request(&body), waits.command);
        }
        let blocking = json!({"method":"engine.execute","params":{"command":pcbcraft_engine::CHECK_DESIGN,"params":{}}});
        assert!(is_deferred_job(&blocking));
        assert_eq!(waits.for_request(&blocking), waits.deferred);

        let ctx = egui::Context::default();
        let mut app = PcbApp::default();
        app.session.apply("project.new", &json!({"create_board":true})).unwrap();
        let revision = app.session.revision();
        app.session.apply(pcbcraft_engine::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":revision})).unwrap();
        let revision = app.session.revision();
        let before = app.session.inspect();
        let live = LiveControl::start(&ctx).unwrap();
        let port = live.port();
        let token = live.token.secret().to_owned();
        app.live_control = Some(live);

        let call_remote = |app: &mut PcbApp, args: Value| {
            let token = token.clone();
            let handle = std::thread::spawn(move || Remote::new(port, &token).unwrap().call(jobs::METHOD, args));
            while !handle.is_finished() {
                app.poll_live_control(&ctx);
                std::thread::sleep(Duration::from_millis(2));
            }
            handle.join().unwrap()
        };

        let started = call_remote(&mut app, json!({"action":"start"})).unwrap();
        assert_eq!(started["state"], "running");
        let job = started["job"].as_str().unwrap().to_owned();
        app.poll_remote_check(&ctx);
        app.poll_remote_check(&ctx);
        let polled = call_remote(&mut app, json!({"action":"poll","job":job})).unwrap();
        assert_eq!(polled["state"], "running");
        assert_ne!(polled["progress"]["stage"], started["progress"]["stage"]);
        let cancelled = call_remote(&mut app, json!({"action":"cancel","job":job})).unwrap_err();
        assert_eq!(cancelled.code(), "cancelled");
        app.poll_remote_check(&ctx);
        assert!(!app.remote_check.queue.busy());
        assert_eq!(call_remote(&mut app, json!({"action":"poll","job":job})).unwrap_err().code(), "not_found");

        let started = call_remote(&mut app, json!({"action":"start"})).unwrap();
        let job = started["job"].as_str().unwrap().to_owned();
        for _ in 0..32 {
            app.poll_remote_check(&ctx);
        }
        assert!(!app.remote_check.queue.busy());
        let completed = call_remote(&mut app, json!({"action":"poll","job":job})).unwrap();
        assert_eq!(completed["state"], "completed");
        assert_eq!(completed["revision"], revision);
        assert!(completed["design_check"].is_object());
        assert_eq!(app.session.revision(), revision);
        assert_eq!(app.session.inspect(), before);
    }
}
