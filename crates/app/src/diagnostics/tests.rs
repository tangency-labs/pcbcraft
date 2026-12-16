use super::*;

fn test_logger(path: PathBuf) -> Logger {
    Logger {
        tx: mpsc::sync_channel(1).0,
        path: Some(path),
        stderr: WARN.into(),
        file: INFO.into(),
        lost: 0.into(),
        applying: false.into(),
        failed: false.into(),
        start: Instant::now(),
        beat: 0.into(),
        focused: false.into(),
        clear_epoch: Arc::default(),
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
    let text = out.disk.as_mut().unwrap().review(Review::All, "test").unwrap();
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
        let text = disk.review(Review::All, "test").unwrap();
        assert!(text.contains("event=11") && !text.contains("event=0\n") && text.len() <= 256 * 1024);
        // Drop without a shutdown record.
    }
    let log = test_logger(path.to_owned());
    {
        let mut out = Output::new(&log, WARN, INFO, Vec::new());
        out.configure(WARN, INFO, true);
        let text = out.disk.as_mut().unwrap().review(Review::All, "test").unwrap();
        assert!(text.contains("event=11") && text.contains("session.interrupted previous=1-1 cause=unknown"));
        out.configure(WARN, 0, false);
    }
    assert!(files::review_closed(path, Review::All, "test").unwrap().contains("event=11"));
    let reviewed = files::review_closed(path, Review::All, "test").unwrap();
    assert!(
        files::review_closed(path, Review::Clear { expected: reviewed, permit: test_logger(path.into()).review_permit().unwrap() }, "test")
            .unwrap()
            .is_empty()
    );
    assert!(files::review_closed(path, Review::All, "test").unwrap().is_empty());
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

/// Simulate interruption after publishing both segments and removing just the older one.
#[test]
fn rollover_retries_cleanup_without_replacing_the_complete_archive() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let older = "1 INFO session=1-1 older\n";
    let tail = "2 INFO session=1-1 tail\n";
    let complete = format!("{older}{tail}");
    std::fs::write(path.join("previous.log"), &complete).unwrap();
    std::fs::write(path.join("desktop.log"), tail).unwrap();
    std::fs::write(path.join("rollover.pending"), "").unwrap();
    let (mut disk, _) = files::Log::open(path, "2-2").unwrap();
    assert_eq!(disk.review(Review::All, "test").unwrap(), complete);
    assert!(!path.join("rollover.pending").exists());
}

/// A write failure under the old configuration cannot discard a queued retry,
/// even if the user chooses the same level again.
#[test]
fn queued_file_settings_take_effect_after_an_older_write_fails() {
    let dir = tempfile::tempdir().unwrap();
    for level in [INFO, TRACE] {
        let mut log = test_logger(dir.path().to_owned());
        let (tx, rx) = mpsc::sync_channel(3);
        log.tx = tx;
        let mut output = Output::new(&log, WARN, INFO, Vec::new());
        // This record exceeds the segment limit and fails under the old settings.
        log.tx.try_send(Message::Event(1, INFO, "x".repeat(129 * 1024))).unwrap();
        assert!(log.request_settings(WARN, level));
        assert!(log.applying.load(Ordering::Acquire));
        assert!(!log.request_settings(WARN, 0));
        assert!(!log.enabled(TRACE));
        let (done, _) = mpsc::sync_channel(1);
        log.tx.try_send(Message::Shutdown(done)).unwrap();
        output.run(rx);
        assert!(String::from_utf8_lossy(&output.console).contains("log.file_unavailable"));
        assert!(!log.applying.load(Ordering::Acquire));
        assert!(log.enabled(level));
        assert_eq!(output.file, level);
        assert!(!log.failed.load(Ordering::Relaxed));
    }
}

/// The previous archive can coexist with both segments before rollover cleanup starts.
#[test]
fn closed_review_does_not_repeat_a_published_archive() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let first = "1 INFO session=1-1 older\n";
    let last = "2 INFO session=1-1 current\n";
    let combined = format!("{first}{last}");
    std::fs::write(path.join("previous.log"), &combined).unwrap();
    std::fs::write(path.join("desktop.1.log"), first).unwrap();
    std::fs::write(path.join("desktop.log"), last).unwrap();
    assert_eq!(files::review_closed(path, Review::All, "2-2").unwrap(), combined);
    assert_eq!(files::review_closed(path, Review::Session, "1-1").unwrap(), combined);
    assert_eq!(std::fs::read_to_string(path.join("desktop.log")).unwrap(), last);
}

/// A later writer can acquire and release the directory before a queued clear runs.
#[test]
fn delayed_clear_preserves_another_sessions_logs() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let (mut first, _) = files::Log::open(path, "1-1").unwrap();
    first.append("1 INFO session=1-1 first\n").unwrap();
    first.finish().unwrap();
    drop(first);
    let snapshot = files::review_closed(path, Review::All, "1-1").unwrap();
    assert!(files::review_closed(path, Review::Session, "2-2").unwrap().is_empty());
    let (mut second, _) = files::Log::open(path, "2-2").unwrap();
    let line = "2 INFO session=2-2 second\n";
    second.append(line).unwrap();
    assert_eq!(second.review(Review::Session, "2-2").unwrap(), line);
    second.finish().unwrap();
    drop(second);
    assert_eq!(files::review_closed(path, Review::Session, "1-1").unwrap(), snapshot);
    let stale =
        files::review_closed(path, Review::Clear { expected: snapshot.clone(), permit: test_logger(path.into()).review_permit().unwrap() }, "1-1")
            .unwrap_err();
    assert_eq!(stale.kind(), std::io::ErrorKind::InvalidInput);
    assert_eq!(files::review_closed(path, Review::All, "1-1").unwrap(), format!("{snapshot}{line}"));
    assert_eq!(files::review_closed(path, Review::Session, "2-2").unwrap(), line);
}

#[test]
fn connection_revokes_delayed_clear_even_when_history_is_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let log = test_logger(path.into());
    let snapshot = "1 INFO session=1-1 retained\n";
    std::fs::write(path.join("desktop.log"), snapshot).unwrap();
    let queued = Review::Clear { expected: snapshot.into(), permit: log.review_permit().unwrap() };
    log.revoke_pending_clear().unwrap();
    let error = files::review_closed(path, queued, "1-1").unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    assert_eq!(files::review_closed(path, Review::All, "1-1").unwrap(), snapshot);
    files::review_closed(path, Review::Clear { expected: snapshot.into(), permit: log.review_permit().unwrap() }, "1-1").unwrap();
    assert!(files::review_closed(path, Review::All, "1-1").unwrap().is_empty());
}

#[test]
fn connection_cannot_open_during_deletion_or_reuse_an_old_preview() {
    let log = test_logger(PathBuf::new());
    let preview = log.review_permit().unwrap();
    log.revoke_pending_clear().unwrap();
    assert!(!preview.valid());
    assert!(preview.begin().is_err());

    let refreshed = log.review_permit().unwrap();
    let deletion = refreshed.begin().unwrap();
    assert_eq!(log.revoke_pending_clear().unwrap_err().kind(), std::io::ErrorKind::ResourceBusy);
    assert!(log.review_permit().is_none());
    drop(deletion);
    log.revoke_pending_clear().unwrap();
    assert!(!refreshed.valid());
}

#[test]
fn partial_segments_keep_sessions_separate_during_review_and_rotation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let previous = "1 INFO session=A partial";
    let older = "2 INFO session=B partial";
    let current = "3 INFO session=C event\n";
    let review = |id| files::review_closed(path, Review::Session, id).unwrap();
    std::fs::write(path.join("previous.log"), previous).unwrap();
    std::fs::write(path.join("desktop.1.log"), older).unwrap();
    std::fs::write(path.join("desktop.log"), current).unwrap();
    assert_eq!(review("A"), format!("{previous}\n"));
    assert_eq!(review("B"), format!("{older}\n"));
    assert_eq!(review("C"), current);

    let repaired = format!("{older}\n{current}");
    for archive in [format!("{older}{current}"), repaired.clone()] {
        std::fs::write(path.join("previous.log"), archive).unwrap();
        assert_eq!(files::review_closed(path, Review::All, "D").unwrap(), repaired);
        assert_eq!(review("B"), format!("{older}\n"));
        assert_eq!(review("C"), current);
    }
    let (mut disk, _) = files::Log::open(path, "D").unwrap();
    assert_eq!(disk.review(Review::Session, "B").unwrap(), format!("{older}\n"));
    assert_eq!(disk.review(Review::Session, "C").unwrap(), current);
}
