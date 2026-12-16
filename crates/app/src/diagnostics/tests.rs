use super::*;

fn test_logger(path: PathBuf) -> Logger {
    Logger {
        tx: mpsc::sync_channel(1).0,
        path: Some(path),
        stderr: WARN.into(),
        file: INFO.into(),
        lost: 0.into(),
        failed: false.into(),
        start: Instant::now(),
        beat: 0.into(),
        focused: false.into(),
        backend: OnceLock::new(),
    }
}

#[test]
fn independent_levels_and_identical_lines() {
    let dir = tempfile::tempdir().unwrap();
    let log = test_logger(dir.path().to_owned());
    let mut out = Output::new(&log, WARN, INFO, Vec::new());
    out.configure(WARN, INFO, true);
    out.write(1, INFO, "file_only");
    out.write(2, WARN, "both");
    out.configure(TRACE, INFO, false);
    out.write(3, TRACE, "console_only");
    out.configure(TRACE, DEBUG, false);
    out.write(4, DEBUG, "both_debug");
    let text = out.disk.as_mut().unwrap().review(false).unwrap();
    let console = String::from_utf8(out.console).unwrap();
    assert!(text.contains("file_only") && !console.contains("file_only"));
    assert!(console.contains("console_only") && !text.contains("console_only"));
    for event in ["both", "both_debug"] {
        let line = text.lines().find(|l| l.ends_with(event)).unwrap();
        assert!(console.lines().any(|l| l == line));
    }
}

#[test]
fn rotation_interruption_review_and_clear() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    {
        let (mut disk, prior) = files::Log::open(path, "1-1").unwrap();
        assert_eq!(prior, None);
        assert!(files::Log::open(path, "2-2").is_err());
        for i in 0..12 {
            disk.append(&format!("1 INFO session=1-1 {} event={i}\n", "x".repeat(60 * 1024))).unwrap();
        }
        let text = disk.review(false).unwrap();
        assert!(text.contains("event=11") && !text.contains("event=0\n") && text.len() <= 256 * 1024);
        // Drop without a shutdown record.
    }
    let log = test_logger(path.to_owned());
    {
        let mut out = Output::new(&log, WARN, INFO, Vec::new());
        out.configure(WARN, INFO, true);
        let text = out.disk.as_mut().unwrap().review(false).unwrap();
        assert!(text.contains("event=11") && text.contains("session.interrupted previous=1-1 cause=unknown"));
        out.configure(WARN, 0, false);
    }
    assert!(files::review_closed(path, false).unwrap().contains("event=11"));
    assert!(files::review_closed(path, true).unwrap().is_empty());
    assert!(files::review_closed(path, false).unwrap().is_empty());
    assert!(files::Log::open(path, "3-3").unwrap().1.is_none());
}

#[test]
fn file_failure_keeps_console_and_heartbeat_recovery() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let mut log = test_logger(file.path().to_owned());
    log.start = Instant::now() - Duration::from_secs(7);

    let mut out = Output::new(&log, WARN, INFO, Vec::new());
    out.configure(WARN, INFO, true);
    assert!(log.failed.load(Ordering::Relaxed));
    // Seven seconds since launch with no callbacks must not look like a stall.
    out.check();
    assert!(!out.stalled);
    let pass = log.begin_pass(false);
    out.check();
    assert!(!out.stalled);
    log.beat.store(1, Ordering::Release);
    out.check();
    assert!(out.stalled);
    drop(pass);
    out.check();
    assert!(!out.stalled);
    let console = String::from_utf8(out.console).unwrap();
    assert!(console.contains("log.file_unavailable"));
    assert!(console.contains("ui.heartbeat_late") && console.contains("focused=false") && console.contains("ui.recovered"));
}

#[test]
fn launch_overrides_and_invalid_environment_values() {
    assert_eq!(Level::resolve(Level::parse("off"), Some("trace"), WARN), 0);
    assert_eq!(Level::resolve(Level::parse("DeBuG"), Some("off"), 0), DEBUG);
    assert_eq!(Level::resolve(None, Some("info"), 0), INFO);
    assert_eq!(Level::resolve(None, Some("invalid"), 0), 0);
    assert_eq!(Level::resolve(None, None, WARN), WARN);
}
