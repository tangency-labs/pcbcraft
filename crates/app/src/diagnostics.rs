//! Local desktop diagnostics. Producers use a bounded, nonblocking queue. Only the worker
//! touches storage, and only reviewed text can leave through the report dialog.
mod files;
mod panel;
pub(super) use panel::Panel;

use std::{
    io::Write,
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc::{self, SyncSender},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const LEVELS: [&str; 6] = ["OFF", "ERROR", "WARN", "INFO", "DEBUG", "TRACE"];
const ERROR: usize = 1;
const WARN: usize = 2;
const INFO: usize = 3;
const DEBUG: usize = 4;
const TRACE: usize = 5;

static LOGGER: OnceLock<Logger> = OnceLock::new();

#[cfg(test)]
#[cfg(unix)]
pub(crate) fn preview_validity() -> impl Fn() -> bool {
    let permit = LOGGER.get().unwrap().review_permit().unwrap();
    move || permit.valid()
}

/// Connection startup must never wait for disk I/O on the UI thread.
pub(crate) fn revoke_pending_clear() -> std::io::Result<()> {
    LOGGER.get().map_or(Ok(()), Logger::revoke_pending_clear)
}

#[derive(Debug)]
struct ClearPermit {
    epoch: u64,
    scope: Arc<Mutex<u64>>,
}

impl ClearPermit {
    fn valid(&self) -> bool {
        self.scope.try_lock().is_ok_and(|current| *current == self.epoch)
    }

    /// Hold through every destructive operation, including interrupted-session cleanup.
    fn begin(&self) -> std::io::Result<std::sync::MutexGuard<'_, u64>> {
        let mut current = self.scope.lock().map_err(|_| std::io::ErrorKind::InvalidInput)?;
        if *current != self.epoch {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        *current = current.wrapping_add(1);
        Ok(current)
    }
}

struct Logger {
    clear_epoch: Arc<Mutex<u64>>,
    tx: SyncSender<Message>,
    path: Option<PathBuf>,
    stderr: AtomicUsize,
    file: AtomicUsize,
    lost: AtomicUsize,
    applying: AtomicBool,
    failed: AtomicBool,
    start: Instant,
    beat: AtomicU64,
    focused: AtomicBool,
    backend: OnceLock<&'static str>,
}

enum Review {
    Session,
    All,
    Clear { expected: String, permit: ClearPermit },
}

enum Message {
    Event(u128, usize, String),
    Settings(usize, usize),
    Review { action: Review, reply: SyncSender<Result<String, &'static str>> },
    Shutdown(SyncSender<()>),
}

/// Flush queued events on an orderly exit, with a deadline even if a disk stops responding.
#[must_use = "keep the diagnostic worker alive until the desktop exits"]
pub struct Guard(Option<SyncSender<Message>>);
impl Drop for Guard {
    fn drop(&mut self) {
        if !std::thread::panicking()
            && let Some(worker) = &self.0
        {
            let (tx, rx) = mpsc::sync_channel(1);
            if worker.try_send(Message::Shutdown(tx)).is_ok() {
                let _ = rx.recv_timeout(Duration::from_millis(400));
            }
        }
    }
}

/// A validated desktop diagnostic threshold, including explicit OFF.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Level(usize);

impl Level {
    /// Parse the same case-insensitive choices used by the report dialog and environment.
    pub fn parse(value: &str) -> Option<Self> {
        LEVELS.iter().position(|v| v.eq_ignore_ascii_case(value.trim())).map(Self)
    }

    /// An explicit switch wins even when it turns off a destination enabled by the environment.
    fn resolve(flag: Option<Self>, env: Option<&str>, default: usize) -> usize {
        flag.or_else(|| env.and_then(Self::parse)).map_or(default, |level| level.0)
    }
}

/// Start once before creating the desktop window. No directory is created until opted in.
pub fn start(storage: Option<PathBuf>, stderr: Option<Level>, file: Option<Level>) -> Guard {
    let (tx, rx) = mpsc::sync_channel(1024);
    let stderr = Level::resolve(stderr, std::env::var("PCBCRAFT_LOG_STDERR").ok().as_deref(), WARN);
    let file = Level::resolve(file, std::env::var("PCBCRAFT_LOG_FILE").ok().as_deref(), 0);
    let logger = Logger {
        tx,
        path: storage.map(|p| p.join("diagnostics")),
        stderr: stderr.into(),
        file: file.into(),
        lost: 0.into(),
        applying: false.into(),
        failed: false.into(),
        start: Instant::now(),
        beat: 0.into(),
        focused: false.into(),
        clear_epoch: Arc::default(),
        backend: OnceLock::new(),
    };
    let worker = logger.tx.clone();
    if LOGGER.set(logger).is_err() {
        return Guard(None);
    }
    let Some(log) = LOGGER.get() else {
        return Guard(None);
    };
    if std::thread::Builder::new()
        .name("pcbcraft-diagnostics".into())
        .spawn(move || {
            let mut output = Output::new(log, stderr, file, std::io::stderr());
            output.run(rx);
        })
        .is_err()
    {
        log.failed.store(true, Ordering::Relaxed);
        eprintln!("PCBcraft could not start diagnostic logging");
    }
    Guard(Some(worker))
}

/// Preserve a failed startup in the local log without including the path from the UI error.
pub(super) fn startup_failure() -> bool {
    if LOGGER.get().is_none() {
        return false;
    }
    event(ERROR, format_args!("desktop.startup_failed"));
    true
}

/// Capture the actual window system without formatting a handle or copying environment variables.
pub fn display(backend: &'static str) {
    if let Some(log) = LOGGER.get() {
        let _ = log.backend.set(backend);
        event(INFO, format_args!("desktop.display backend={backend}"));
    }
}

/// Only an active editor callback can be late. Dropping the guard disarms the
/// watchdog even on early returns, without scheduling frames in an idle window.
#[must_use]
pub(super) struct UiPass<'a>(&'a AtomicU64);

impl Drop for UiPass<'_> {
    fn drop(&mut self) {
        self.0.store(0, Ordering::Release);
    }
}

/// Observe actual native work, including background logic passes without painting.
pub(super) fn ui_pass(ctx: &egui::Context) -> Option<UiPass<'static>> {
    LOGGER.get().filter(|log| log.enabled(WARN)).map(|log| log.begin_pass(ctx.input(|i| i.focused)))
}

fn now() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis()
}

impl Logger {
    fn revoke_pending_clear(&self) -> std::io::Result<()> {
        let mut current = self
            .clear_epoch
            .try_lock()
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::ResourceBusy, "Local logs are being cleared. Try connecting again shortly."))?;
        *current = current.wrapping_add(1);
        Ok(())
    }

    fn review_permit(&self) -> Option<ClearPermit> {
        let epoch = *self.clear_epoch.try_lock().ok()?;
        Some(ClearPermit { epoch, scope: Arc::clone(&self.clear_epoch) })
    }

    fn begin_pass(&self, focused: bool) -> UiPass<'_> {
        self.focused.store(focused, Ordering::Relaxed);
        self.beat.store(self.start.elapsed().as_millis() as u64 + 1, Ordering::Release);
        UiPass(&self.beat)
    }

    /// Only the worker publishes thresholds. A queued request remains pending even if
    /// a write under the previous configuration fails before the worker reaches it.
    fn request_settings(&self, stderr: usize, file: usize) -> bool {
        if self.applying.swap(true, Ordering::AcqRel) {
            return false;
        }
        if self.tx.try_send(Message::Settings(stderr, file)).is_err() {
            self.applying.store(false, Ordering::Release);
            return false;
        }
        true
    }

    fn enabled(&self, level: usize) -> bool {
        self.stderr.load(Ordering::Relaxed) >= level || self.file.load(Ordering::Relaxed) >= level
    }
}

/// Callers only supply fixed event names, catalog identifiers, counters and status enums.
fn event(level: usize, fields: std::fmt::Arguments<'_>) {
    if let Some(log) = LOGGER.get()
        && log.enabled(level)
        && log.tx.try_send(Message::Event(now(), level, fields.to_string())).is_err()
    {
        log.lost.fetch_add(1, Ordering::Relaxed);
    }
}

struct Output<'a, W> {
    log: &'a Logger,
    stderr: usize,
    file: usize,
    console: W,
    session: String,
    disk: Option<files::Log>,
    stalled: bool,
}

impl<'a, W: Write> Output<'a, W> {
    fn new(log: &'a Logger, stderr: usize, file: usize, console: W) -> Self {
        Self { log, stderr, file, console, session: format!("{}-{}", now(), std::process::id()), disk: None, stalled: false }
    }

    /// Keep the worker alive after I/O failures. Re-enabling the file explicitly retries it.
    fn file_error(&mut self) {
        self.disk = None;
        self.file = 0;
        self.log.file.store(0, Ordering::Relaxed);
        self.log.failed.store(true, Ordering::Relaxed);
        self.write(now(), ERROR, "log.file_unavailable");
    }

    /// Format once so a record can be matched verbatim in a terminal capture.
    fn write(&mut self, time: u128, level: usize, fields: &str) {
        let line = format!("{time} {} session={} {fields}\n", LEVELS[level], self.session);
        if level <= self.stderr {
            let _ = self.console.write_all(line.as_bytes());
        }
        if level <= self.file
            && let Some(disk) = &mut self.disk
            && disk.append(&line).is_err()
        {
            self.file_error();
        }
    }

    /// Record a fresh header when logging starts mid-session. Disabling closes the segment.
    fn configure(&mut self, stderr: usize, file: usize, startup: bool) {
        self.stderr = stderr;
        self.file = file;
        if file == 0 {
            if let Some(mut disk) = self.disk.take()
                && disk.finish().is_err()
            {
                self.file_error();
            }
        } else if self.disk.is_none() {
            match self.log.path.as_deref().and_then(|p| files::Log::open(p, &self.session).ok()) {
                Some((disk, prior)) => {
                    self.disk = Some(disk);
                    self.log.failed.store(false, Ordering::Relaxed);
                    if let Some(id) = prior {
                        self.write(now(), WARN, &format!("session.interrupted previous={id} cause=unknown"));
                    }
                }
                None => self.file_error(),
            }
        }
        self.log.stderr.store(self.stderr, Ordering::Relaxed);
        self.log.file.store(self.file, Ordering::Relaxed);
        let name = if startup { "session.start" } else { "log.settings" };
        self.write(
            now(),
            INFO,
            &format!(
                "{name} version={} revision={} os={} arch={} backend={} stderr={} file={}",
                env!("CARGO_PKG_VERSION"),
                crate::BUILD_SHA.unwrap_or("unknown"),
                std::env::consts::OS,
                std::env::consts::ARCH,
                self.log.backend.get().unwrap_or(&"pending"),
                LEVELS[stderr],
                LEVELS[self.file]
            ),
        );
    }

    /// A missed heartbeat is evidence of a delay, not evidence of a crash or deadlock.
    fn check(&mut self) {
        let beat = self.log.beat.load(Ordering::Acquire);
        let gap = if beat == 0 { 0 } else { (self.log.start.elapsed().as_millis() as u64 + 1).saturating_sub(beat) };
        let stalled = self.log.enabled(WARN) && gap >= 5000;
        if stalled != self.stalled {
            self.stalled = stalled;
            let name = if stalled { "ui.heartbeat_late" } else { "ui.recovered" };
            self.write(now(), WARN, &format!("{name} gap_ms={gap} focused={}", self.log.focused.load(Ordering::Relaxed)));
        }
        let lost = self.log.lost.swap(0, Ordering::Relaxed);
        if lost != 0 {
            self.write(now(), WARN, &format!("log.dropped count={lost}"));
        }
    }

    /// Reviews and clears run in queue order so the preview includes preceding writes.
    fn run(&mut self, rx: mpsc::Receiver<Message>) {
        self.configure(self.stderr, self.file, true);
        loop {
            self.check();
            match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(Message::Event(time, level, fields)) => self.write(time, level, &fields),
                Ok(Message::Settings(stderr, file)) => {
                    self.configure(stderr, file, false);
                    self.log.applying.store(false, Ordering::Release);
                }
                Ok(Message::Review { action, reply }) => {
                    let result = match (&mut self.disk, &self.log.path) {
                        (Some(disk), _) => disk.review(action, &self.session),
                        (_, Some(path)) => files::review_closed(path, action, &self.session),
                        _ => Err(std::io::ErrorKind::NotFound.into()),
                    };
                    let _ = reply.send(result.map_err(|e| match e.kind() {
                        std::io::ErrorKind::InvalidInput => "Logs or access changed. Review again before clearing.",
                        _ => "Could not access local logs. Check permissions and other running windows.",
                    }));
                }
                Ok(Message::Shutdown(done)) => {
                    self.write(now(), INFO, "session.shutdown");
                    if let Some(mut disk) = self.disk.take()
                        && disk.finish().is_err()
                    {
                        self.file_error();
                    }
                    let _ = done.send(());
                    break;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

mod request;
pub(super) use request::RequestTrace;

/// Report skipped occurrences once per model build, without file paths or model identifiers.
pub(super) fn skipped_models(revision: u64, skipped: usize) {
    event(WARN, format_args!("render.components revision={revision} skipped={skipped}"));
}

/// Request zero denotes an interactive edit. The resulting revision identifies the snapshot.
pub(super) fn rename(request: u64, revision: u64, success: bool) {
    event(if success { INFO } else { WARN }, format_args!("project.rename request={request} revision={revision} success={success}"));
}

/// Record the same operation number returned by editor inspection, including late results.
pub(super) fn save(operation: u64, revision: u64, kind: &'static str, status: &'static str) {
    let level = if matches!(status, "failed" | "unknown") { WARN } else { INFO };
    event(level, format_args!("file.{kind} operation={operation} revision={revision} outcome={status}"));
}

/// Keep source paths and human-readable refusal text in the local report only.
pub(super) fn import_kicad(
    operation: u64,
    path: &std::path::Path,
    board: Option<&std::path::Path>,
    root: Option<&std::path::Path>,
    models: Option<&pcbcraft_storage::kicad::ModelOptions>,
    mut update: impl FnMut(pcbcraft_storage::kicad::ImportStage),
) -> Result<pcbcraft_engine::kicad_import::Imported, String> {
    use pcbcraft_storage::kicad::{self, ImportStage};
    let source = if kicad::is_project_file(path) {
        "project"
    } else if kicad::is_board_file(path) {
        "board"
    } else {
        "schematic"
    };
    let mode = match models {
        Some(options) if options.embed => "embed",
        Some(_) => "link",
        None => "reference",
    };
    let start = Instant::now();
    let mut stage = "input";
    let mut code = "source";
    let mut reason = "read";
    let result = kicad::import_with_progress(path, board, root, models, &mut |step| {
        update(step);
        let elapsed = start.elapsed().as_millis();
        stage = match step {
            ImportStage::Work(_) => return,
            ImportStage::ProjectSettings => "project_settings",
            ImportStage::SchematicRead => "schematic_read",
            ImportStage::SchematicConvert { files, bytes, sheets } => {
                event(INFO, format_args!("file.import_kicad operation={operation} files={files} sheets={sheets} schematic_bytes={bytes}"));
                "schematic_convert"
            }
            ImportStage::BoardRead => "board_read",
            ImportStage::BoardConvert { bytes } => {
                event(INFO, format_args!("file.import_kicad operation={operation} board_bytes={bytes}"));
                "board_convert"
            }
            ImportStage::BoardDefaults => "board_defaults",
            ImportStage::Refused { code: error, reason: category } => {
                code = error.as_str();
                reason = category;
                return;
            }
        };
        event(INFO, format_args!("file.import_kicad operation={operation} source={source} models={mode} stage={stage} elapsed_ms={elapsed}"));
    });
    let elapsed = start.elapsed().as_millis();
    match &result {
        Ok(data) => {
            let notes = data.report.notes().count();
            event(INFO, format_args!("file.import_kicad operation={operation} outcome=converted note_kinds={notes} elapsed_ms={elapsed}"));
        }
        Err(_) => event(
            WARN,
            format_args!(
                "file.import_kicad operation={operation} source={source} models={mode} stage={stage} outcome=failed code={code} reason={reason} elapsed_ms={elapsed}"
            ),
        ),
    }
    result
}

#[cfg(test)]
mod tests;
