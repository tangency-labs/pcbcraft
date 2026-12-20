//! Keep reading cancellation notifications while the owning thread runs the session.
//! Only flags cross the thread boundary; requests still dispatch serially, in wire order.

use std::{
    io::{self, BufRead, BufReader, Write},
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

use super::{CallStart, CancelFlag, Frame, MAX_BATCH, MAX_LINE, Server, Value, read_frame, read_frame_timed};
use crate::EXECUTE_BATCH;

#[derive(Default)]
struct Requests(Vec<(Value, Weak<AtomicBool>)>);

impl Requests {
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
            } else if msg["method"] == "notifications/cancelled"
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
    let call = |id: Value| json!({"id":id,"method":"tools/call","params":{"name":EXECUTE_BATCH}});
    let frame = |v: Value| Frame::Message(serde_json::to_vec(&v).unwrap());
    let mut requests = Requests::default();
    let flags = requests.register(&frame(json!([call(json!(7)), call(json!("7"))])));
    requests.register(&frame(json!({"method":"notifications/cancelled","params":{"requestId":"7"}})));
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
    pub fn serve_stdio(&mut self, output: impl Write) -> io::Result<()> {
        if !self.backend.supports_execute_batch() {
            return self.serve(io::stdin().lock(), output);
        }
        self.serve_cancellable(BufReader::new(io::stdin()), output)
    }

    /// Like `serve`, with an owned native input stream for concurrent cancellation.
    pub fn serve_cancellable(&mut self, mut input: impl BufRead + Send + 'static, mut output: impl Write) -> io::Result<()> {
        let timed = self.timing.is_some();
        // Bound read-ahead, including clients that pipeline large requests.
        let (send, recv) = mpsc::sync_channel(4);
        let reader = std::thread::Builder::new().name("mcp-input".into()).spawn(move || -> io::Result<()> {
            let mut requests = Requests::default();
            loop {
                let (frame, timing) = if timed {
                    let Some(t) = read_frame_timed(&mut input, MAX_LINE)? else { break };
                    (t.frame, Some((CallStart { instant: t.started_at, wall: t.started_wall }, t.payload_bytes)))
                } else {
                    let Some(frame) = read_frame(&mut input, MAX_LINE)? else { break };
                    (frame, None)
                };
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
        for (frame, timing, flags) in recv {
            self.batch_flags = flags;
            let result = match timing {
                Some((started, bytes)) => self.dispatch_timed_frame(frame, started, bytes, &mut output),
                None => self.dispatch_frame(frame, &mut output),
            };
            self.batch_flags.clear();
            self.current_flag = None;
            result?;
        }
        reader.join().map_err(|_| io::Error::other("MCP input reader panicked"))?
    }
}
