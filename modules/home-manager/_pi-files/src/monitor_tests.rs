use super::*;
use std::fs;
use std::os::unix::fs::PermissionsExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn request(directory: &std::path::Path, command: &str) -> Request {
    Request {
        shell: std::env::var_os("PI_MONITOR_SHELL")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/bin/sh")),
        command: command.into(),
        cwd: directory.into(),
        log_path: directory.join("output.log"),
        timeout_seconds: 10,
        conditions: Vec::new(),
        slots_dir: directory.join("slots"),
    }
}

#[test]
fn completion_preserves_bytes_exit_status_and_private_logs() -> TestResult {
    let directory = tempfile::tempdir()?;
    let completion = supervise(request(
        directory.path(),
        "printf 'λ\\r\\n'; printf 'problem\\n' >&2; exit 7",
    ))?;
    assert!(matches!(
        completion.outcome,
        Outcome::Exited {
            exit_code: Some(7),
            signal: None
        }
    ));
    assert!(completion.log_complete);
    let content = fs::read_to_string(directory.path().join("output.log"))?;
    assert!(content.contains("λ\r\n"));
    assert!(content.contains("problem\n"));
    assert_eq!(completion.log_bytes, content.len() as u64);
    assert_eq!(
        fs::metadata(directory.path().join("output.log"))?
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    Ok(())
}

#[test]
fn exit_and_cancellation_clean_up_descendants_even_when_term_is_ignored() -> TestResult {
    let directory = tempfile::tempdir()?;
    let completion = supervise(request(
        directory.path(),
        "(sleep 0.8; printf leaked > marker) & printf done",
    ))?;
    assert!(matches!(
        completion.outcome,
        Outcome::Exited {
            exit_code: Some(0),
            ..
        }
    ));
    thread::sleep(Duration::from_millis(900));
    assert!(!directory.path().join("marker").exists());

    let directory = tempfile::tempdir()?;
    let ready = directory.path().join("ready");
    let cancel_path = directory.path().join("cancel");
    let control = thread::spawn(move || -> Result<(), String> {
        for _ in 0..2000 {
            if ready.try_exists().map_err(|error| error.to_string())? {
                fs::write(&cancel_path, b"").map_err(|error| error.to_string())?;
                return Ok(());
            }
            thread::sleep(Duration::from_millis(1));
        }
        Err("Command never became ready".into())
    });
    let completion = supervise(request(
        directory.path(),
        "trap '' TERM; : > ready; (sleep 0.8; printf leaked > marker) & wait",
    ))?;
    control.join().map_err(|_| "Control thread panicked")??;
    assert!(matches!(completion.outcome, Outcome::Cancelled));
    assert!(completion.elapsed_ms >= STOP_GRACE.as_millis() as u64);
    thread::sleep(Duration::from_millis(900));
    assert!(!directory.path().join("marker").exists());
    Ok(())
}

#[test]
fn timeout_and_output_quota_are_terminal_and_never_overrun_the_log() -> TestResult {
    let directory = tempfile::tempdir()?;
    let mut timed = request(directory.path(), "sleep 30");
    timed.timeout_seconds = 1;
    let completion = supervise(timed)?;
    assert!(matches!(completion.outcome, Outcome::TimedOut));
    let directory = tempfile::tempdir()?;
    let completion = supervise(request(
        directory.path(),
        "while :; do printf '%16384s' x; done",
    ))?;
    assert!(matches!(completion.outcome, Outcome::OutputLimit));
    assert!(!completion.log_complete);
    assert_eq!(completion.log_bytes, LOG_BYTES_MAX);
    assert_eq!(
        fs::metadata(directory.path().join("output.log"))?.len(),
        LOG_BYTES_MAX
    );
    Ok(())
}

fn condition(
    id: &str,
    kind: types::ConditionKind,
    pattern: &str,
    reset: Option<&str>,
) -> Condition {
    Condition {
        id: id.into(),
        kind,
        pattern: pattern.into(),
        reset: reset.map(str::to_owned),
        mode: types::Mode::Literal,
        stream: Stream::Either,
    }
}

#[test]
fn literal_transitions_are_chunk_invariant_and_streams_never_cross_match() -> TestResult {
    let specification = condition(
        "health",
        types::ConditionKind::Failure,
        "λBAD",
        Some("GOOD"),
    );
    let input = "λBAD λBAD GOOD λBAD GOOD".as_bytes();
    for chunk_size in 1..=input.len() {
        let mut engine = conditions::Engine::new(std::slice::from_ref(&specification))?;
        let mut transitions = Vec::new();
        for bytes in input.chunks(chunk_size) {
            transitions.extend(
                engine
                    .feed(Stream::Stdout, bytes, 0)?
                    .into_iter()
                    .map(|event| event.kind),
            );
        }
        assert_eq!(
            transitions,
            [
                EventKind::Failure,
                EventKind::Recovered,
                EventKind::Failure,
                EventKind::Recovered
            ],
            "chunk_size={chunk_size}"
        );
    }
    let mut engine = conditions::Engine::new(&[condition(
        "ready",
        types::ConditionKind::Ready,
        "READY",
        None,
    )])?;
    assert!(engine.feed(Stream::Stdout, b"REA", 3)?.is_empty());
    assert!(engine.feed(Stream::Stderr, b"DY", 5)?.is_empty());
    assert_eq!(engine.feed(Stream::Stdout, b"DY", 7)?.len(), 1);
    assert!(engine.feed(Stream::Stdout, b"READY READY", 18)?.is_empty());
    for pattern in ["a", "b", "aa", "ab", "ba", "bb", "aab", "baa"] {
        for reset in ["a", "b", "aa", "ab", "ba", "bb", "aab", "baa"] {
            if pattern == reset {
                continue;
            }
            for input_length in 1..=6 {
                for input_mask in 0_u32..(1 << input_length) {
                    let input: Vec<u8> = (0..input_length)
                        .map(|index| {
                            if input_mask & (1 << index) == 0 {
                                b'a'
                            } else {
                                b'b'
                            }
                        })
                        .collect();
                    let mut active = false;
                    let mut expected = Vec::new();
                    for end in 1..=input.len() {
                        let target = if active { reset } else { pattern };
                        if input[..end].ends_with(target.as_bytes()) {
                            active = !active;
                            expected.push(if active {
                                EventKind::Failure
                            } else {
                                EventKind::Recovered
                            });
                        }
                    }
                    for chunk_size in 1..=input.len() {
                        let mut engine = conditions::Engine::new(&[
                            condition(
                                "health",
                                types::ConditionKind::Failure,
                                pattern,
                                Some(reset),
                            ),
                            condition("padding", types::ConditionKind::Ready, "zzzzz", None),
                        ])?;
                        let mut actual = Vec::new();
                        for bytes in input.chunks(chunk_size) {
                            actual.extend(
                                engine
                                    .feed(Stream::Stdout, bytes, 0)?
                                    .into_iter()
                                    .map(|event| event.kind),
                            );
                        }
                        assert_eq!(
                            actual, expected,
                            "pattern={pattern}, reset={reset}, input={input:?}, chunk_size={chunk_size}"
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

#[test]
fn regex_conditions_commit_lines_and_eof_and_enforce_input_bounds() -> TestResult {
    let mut specification = condition("ready", types::ConditionKind::Ready, "^READY$", None);
    specification.mode = types::Mode::Regex;
    specification.stream = Stream::Stderr;
    let mut engine = conditions::Engine::new(std::slice::from_ref(&specification))?;
    assert!(engine.feed(Stream::Stdout, b"READY\n", 6)?.is_empty());
    assert!(engine.feed(Stream::Stderr, b"READY", 11)?.is_empty());
    assert_eq!(engine.finish(Stream::Stderr, 11).len(), 1);
    let mut engine = conditions::Engine::new(std::slice::from_ref(&specification))?;
    assert_eq!(engine.feed(Stream::Stderr, b"READY\r\n", 7)?.len(), 1);
    let mut engine = conditions::Engine::new(std::slice::from_ref(&specification))?;
    assert!(
        engine
            .feed(Stream::Stderr, &vec![b'x'; 65_537], 65_537)
            .is_err()
    );
    specification.pattern = "(".into();
    assert!(conditions::Engine::new(&[specification]).is_err());
    Ok(())
}

#[test]
fn supervisors_persist_conditions_and_stop_transition_floods() -> TestResult {
    let directory = tempfile::tempdir()?;
    let mut watched = request(
        directory.path(),
        "printf READY; printf 'BAD BAD GOOD BAD GOOD' >&2",
    );
    watched.conditions = vec![
        condition("ready", types::ConditionKind::Ready, "READY", None),
        condition("health", types::ConditionKind::Failure, "BAD", Some("GOOD")),
    ];
    let completion = supervise(watched)?;
    assert!(matches!(
        completion.outcome,
        Outcome::Exited {
            exit_code: Some(0),
            ..
        }
    ));
    let journal = store::Journal::open(directory.path())?;
    assert_eq!(
        journal
            .events
            .iter()
            .filter(|event| event.kind == EventKind::Ready)
            .count(),
        1
    );
    assert_eq!(
        journal
            .events
            .iter()
            .filter(|event| event.kind == EventKind::Failure)
            .count(),
        2
    );
    assert_eq!(
        journal
            .events
            .iter()
            .filter(|event| event.kind == EventKind::Recovered)
            .count(),
        2
    );
    drop(journal);
    fs::remove_file(directory.path().join("completion.json"))?;
    let repeated = supervise(request(
        directory.path(),
        "printf should-not-run >> duplicate",
    ))?;
    assert!(matches!(
        repeated.outcome,
        Outcome::Exited {
            exit_code: Some(0),
            ..
        }
    ));
    assert!(!directory.path().join("duplicate").exists());

    let directory = tempfile::tempdir()?;
    let mut flood = request(directory.path(), "while :; do printf 'BAD GOOD '; done");
    flood.conditions = vec![condition(
        "health",
        types::ConditionKind::Failure,
        "BAD",
        Some("GOOD"),
    )];
    assert!(matches!(supervise(flood)?.outcome, Outcome::EventLimit));
    assert_eq!(store::Journal::open(directory.path())?.events.len(), 258);
    let directory = tempfile::tempdir()?;
    let mut oversized = request(directory.path(), "printf '%65537s' x");
    let mut specification = condition("ready", types::ConditionKind::Ready, "^READY$", None);
    specification.mode = types::Mode::Regex;
    oversized.conditions = vec![specification];
    assert!(matches!(
        supervise(oversized)?.outcome,
        Outcome::ConditionInputLimit
    ));
    Ok(())
}

#[test]
fn recovery_uses_locks_and_committed_events_instead_of_signalling_saved_pids() -> TestResult {
    let directory = tempfile::tempdir()?;
    let mut journal = store::Journal::open(directory.path())?;
    journal.append(Event::lifecycle(EventKind::Started, 0))?;
    assert_eq!(store::inspect(directory.path())?["running"], true);
    OpenOptions::new()
        .append(true)
        .open(directory.path().join("events.jsonl"))?
        .write_all(b"{\"sequence\":")?;
    drop(journal);
    let mut recovered = store::inspect(directory.path())?;
    // Parallel tests can briefly inherit CLOEXEC descriptors between fork and exec.
    for _ in 0..100 {
        if recovered.get("completion").is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(2));
        recovered = store::inspect(directory.path())?;
    }
    assert_eq!(recovered["completion"]["state"], "interrupted");
    fs::remove_file(directory.path().join("completion.json"))?;
    assert_eq!(
        store::inspect(directory.path())?["completion"]["state"],
        "interrupted"
    );
    assert_eq!(store::Journal::open(directory.path())?.events.len(), 2);
    Ok(())
}

#[test]
fn registry_retention_and_global_running_limits_are_shared_across_sessions() -> TestResult {
    let directory = tempfile::tempdir()?;
    let mut slots = Vec::new();
    for _ in 0..8 {
        slots.push(store::slot(&directory.path().join("slots"))?);
    }
    assert!(store::slot(&directory.path().join("slots")).is_err());
    slots.pop();
    let mut released = store::slot(&directory.path().join("slots"));
    for _ in 0..100 {
        if released.is_ok() {
            break;
        }
        thread::sleep(Duration::from_millis(2));
        released = store::slot(&directory.path().join("slots"));
    }
    assert!(released.is_ok());
    drop(released);
    for index in 0..128 {
        let owner = format!("{:064x}", index / 32);
        let metadata = types::Metadata {
            format_version: 1,
            id: format!("00000000-0000-0000-0000-{index:012x}"),
            owner,
            command_preview: "test".into(),
            created_ms: 1,
            conditions: Vec::new(),
        };
        store::reserve(store::Reservation {
            root: directory.path().into(),
            metadata,
        })?;
    }
    let extra = || store::Reservation {
        root: directory.path().into(),
        metadata: types::Metadata {
            format_version: 1,
            id: "ffffffff-ffff-ffff-ffff-ffffffffffff".into(),
            owner: "f".repeat(64),
            command_preview: "test".into(),
            created_ms: 1,
            conditions: Vec::new(),
        },
    };
    assert!(store::reserve(extra()).is_err());
    let completed = directory
        .path()
        .join(format!("{:064x}", 0))
        .join("00000000-0000-0000-0000-000000000000");
    store::inspect(&completed)?;
    assert_eq!(store::prune(directory.path(), 2)?, 1);
    assert!(store::reserve(extra()).is_ok());
    Ok(())
}
