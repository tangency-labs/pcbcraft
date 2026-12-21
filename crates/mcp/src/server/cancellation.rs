//! Keep reading cancellation notifications while the owning thread runs the session.
//! Only flags cross the thread boundary; requests still dispatch serially, in wire order.

use std::{
    io::{self, BufRead, BufReader, Write},
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Instant,
};

use super::{CallStart, CancelFlag, Frame, MAX_BATCH, MAX_LINE, Server, Value, read_frame, read_frame_timed};
use crate::{EXECUTE_BATCH, timing::duration_ns};

#[derive(Default)]
struct Requests(Vec<(Value, Weak<AtomicBool>)>);

impl Requests {
    /// Inspect one decoded JSON-RPC frame (single message or bounded batch) to track active
    /// `engine.execute_batch` calls and apply `notifications/cancelled` notices.
    ///
    /// Every `tools/call` for `engine.execute_batch` with an `id` receives a fresh cancellation
    /// flag whose strong [`Arc`] is returned to the dispatch loop; once that strong reference is
    /// dropped, the weak entry expires on the next call. Only JSON-RPC 2.0 notifications
    /// (`"jsonrpc": "2.0"`, no `id`, `method == "notifications/cancelled"`, `params.requestId`
    /// present) set the flag for matching live request IDs.
    fn register(&mut self, frame: &Frame) -> Vec<(Value, CancelFlag)> {
        self.0.retain(|(_, flag)| flag.strong_count() != 0);
        let Frame::Message(line) = frame else { return Vec::new() };
        // Dispatch still receives the original bytes, including duplicate keys.
        let Ok(value) = serde_json::from_slice::<Value>(line) else { return Vec::new() };
        let messages = match &value {
            Value::Array(items) if items.len() <= MAX_BATCH => items.as_slice(),
            Value::Array(_) => return Vec::new(),
            _ => std::slice::from_ref(&value),
        };
        let mut flags = Vec::new();
        for msg in messages {
            let params = &msg["params"];
            if msg["method"] == "tools/call"
                && params["name"] == EXECUTE_BATCH
                && let Some(id) = msg.get("id")
            {
                let flag = Arc::new(AtomicBool::new(false));
                self.0.push((id.clone(), Arc::downgrade(&flag)));
                flags.push((id.clone(), flag));
            } else if msg["jsonrpc"] == "2.0"
                && msg["method"] == "notifications/cancelled"
                && msg.get("id").is_none()
                && let Some(id) = params.get("requestId")
            {
                for (request, flag) in &self.0 {
                    if request == id
                        && let Some(flag) = flag.upgrade()
                    {
                        flag.store(true, Ordering::Release);
                    }
                }
            }
        }
        flags
    }
}

#[test]
fn cancellation_distinguishes_numeric_and_string_ids_and_expires_with_the_request() {
    use serde_json::json;
    let call = |id: Value| json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":EXECUTE_BATCH}});
    let frame = |v: Value| Frame::Message(serde_json::to_vec(&v).unwrap());
    let mut requests = Requests::default();
    let flags = requests.register(&frame(json!([call(json!(7)), call(json!("7"))])));
    // Non-2.0 cancellation notices are ignored.
    requests.register(&frame(json!({"jsonrpc":"1.0","method":"notifications/cancelled","params":{"requestId":"7"}})));
    assert!(!flags[1].1.load(Ordering::Acquire));
    requests.register(&frame(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":"7"}})));
    assert!(!flags[0].1.load(Ordering::Acquire));
    assert!(flags[1].1.load(Ordering::Acquire));
    drop(flags);
    let next = requests.register(&frame(call(json!("7"))));
    assert_eq!(requests.0.len(), 1);
    assert!(!next[0].1.load(Ordering::Acquire));
}

impl Server {
    /// Native CLI transport. A separate reader can stop a batch even in the middle
    /// of a synchronous command. Non-batch backends need no read-ahead.
    ///
    /// Because `std::io::stdin()` cannot be interrupted portably without closing process stdin,
    /// CLI entry points exit after an output error; library callers with interruptible inputs
    /// should use [`Self::serve_cancellable`] with an `on_shutdown` hook that unblocks `input`.
    pub fn serve_stdio(&mut self, output: impl Write) -> io::Result<()> {
        if !self.backend.supports_execute_batch() {
            return self.serve(io::stdin().lock(), output);
        }
        self.serve_cancellable_inner(BufReader::new(io::stdin()), output, None::<fn()>)
    }

    /// Like [`Self::serve`], with an owned native input stream for concurrent cancellation.
    ///
    /// On an output write error, sets the stop flag, drops the frame queue, invokes `on_shutdown`
    /// so the caller can unblock a pending `input` read (for example by shutting down a socket or
    /// closing a pipe's write end), and joins the reader thread before returning the error.
    pub fn serve_cancellable(&mut self, input: impl BufRead + Send + 'static, output: impl Write, on_shutdown: impl FnOnce()) -> io::Result<()> {
        self.serve_cancellable_inner(input, output, Some(on_shutdown))
    }

    /// Shared cancellable transport loop behind [`Self::serve_stdio`] and [`Self::serve_cancellable`].
    fn serve_cancellable_inner(
        &mut self,
        mut input: impl BufRead + Send + 'static,
        mut output: impl Write,
        on_shutdown: Option<impl FnOnce()>,
    ) -> io::Result<()> {
        let timed = self.timing.is_some();
        let stop = Arc::new(AtomicBool::new(false));
        let reader_stop = Arc::clone(&stop);
        // Bound read-ahead, including clients that pipeline large requests.
        let (send, recv) = mpsc::sync_channel(4);
        let reader = std::thread::Builder::new().name("mcp-input".into()).spawn(move || -> io::Result<()> {
            let mut requests = Requests::default();
            while !reader_stop.load(Ordering::Acquire) {
                let (frame, timing) = if timed {
                    let Some(t) = read_frame_timed(&mut input, MAX_LINE)? else { break };
                    let read_done = Instant::now();
                    let stdio_read_ns = duration_ns(read_done.saturating_duration_since(t.started_at));
                    (t.frame, Some((CallStart { instant: t.started_at, wall: t.started_wall }, read_done, stdio_read_ns, t.payload_bytes)))
                } else {
                    let Some(frame) = read_frame(&mut input, MAX_LINE)? else { break };
                    (frame, None)
                };
                if reader_stop.load(Ordering::Acquire) {
                    break;
                }
                let flags = requests.register(&frame);
                match send.try_send((frame, timing, flags)) {
                    Ok(()) => {}
                    Err(mpsc::TrySendError::Disconnected(_)) => break,
                    Err(mpsc::TrySendError::Full(pending)) => {
                        // Backpressure would hide subsequent cancellations from every
                        // outstanding batch. Fail closed before blocking, but retain
                        // the frames so each request still gets its ordered reply.
                        for (_, flag) in &requests.0 {
                            if let Some(flag) = flag.upgrade() {
                                flag.store(true, Ordering::Release);
                            }
                        }
                        if send.send(pending).is_err() {
                            break;
                        }
                    }
                }
            }
            Ok(())
        })?;
        let mut output_err = None;
        for (frame, timing, flags) in &recv {
            self.batch_flags = flags;
            let result = match timing {
                Some((started, read_done, stdio_read_ns, bytes)) => {
                    let queue_wait_ns = duration_ns(Instant::now().saturating_duration_since(read_done));
                    self.dispatch_timed_frame(frame, started, stdio_read_ns, queue_wait_ns, bytes, &mut output)
                }
                None => self.dispatch_frame(frame, &mut output),
            };
            self.batch_flags.clear();
            self.current_flag = None;
            if let Err(err) = result {
                output_err = Some(err);
                break;
            }
        }
        stop.store(true, Ordering::Release);
        drop(recv);
        if let Some(err) = output_err {
            if let Some(shutdown) = on_shutdown {
                shutdown();
                let _ = reader.join();
            } else if reader.is_finished() {
                let _ = reader.join();
            }
            return Err(err);
        }
        reader.join().map_err(|_| io::Error::other("MCP input reader panicked"))?
    }
}
