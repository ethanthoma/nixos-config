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
    }
}

#[test]
fn completion_preserves_bytes_exit_status_and_private_logs() -> TestResult {
    let directory = tempfile::tempdir()?;
    let (sender, cancel) = mpsc::channel();
    let completion = supervise(
        request(
            directory.path(),
            "printf 'λ\\r\\n'; printf 'problem\\n' >&2; exit 7",
        ),
        cancel,
    )?;
    drop(sender);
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
    let (sender, cancel) = mpsc::channel();
    let completion = supervise(
        request(
            directory.path(),
            "(sleep 0.8; printf leaked > marker) & printf done",
        ),
        cancel,
    )?;
    drop(sender);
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
    let (sender, cancel) = mpsc::channel();
    let control = thread::spawn(move || -> Result<(), String> {
        for _ in 0..2000 {
            if ready.try_exists().map_err(|error| error.to_string())? {
                return sender.send(()).map_err(|error| error.to_string());
            }
            thread::sleep(Duration::from_millis(1));
        }
        Err("Command never became ready".into())
    });
    let completion = supervise(
        request(
            directory.path(),
            "trap '' TERM; : > ready; (sleep 0.8; printf leaked > marker) & wait",
        ),
        cancel,
    )?;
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
    let (sender, cancel) = mpsc::channel();
    let mut timed = request(directory.path(), "sleep 30");
    timed.timeout_seconds = 1;
    let completion = supervise(timed, cancel)?;
    drop(sender);
    assert!(matches!(completion.outcome, Outcome::TimedOut));
    fs::remove_file(directory.path().join("output.log"))?;
    let (sender, cancel) = mpsc::channel();
    let completion = supervise(
        request(directory.path(), "while :; do printf '%16384s' x; done"),
        cancel,
    )?;
    drop(sender);
    assert!(matches!(completion.outcome, Outcome::OutputLimit));
    assert!(!completion.log_complete);
    assert_eq!(completion.log_bytes, LOG_BYTES_MAX);
    assert_eq!(
        fs::metadata(directory.path().join("output.log"))?.len(),
        LOG_BYTES_MAX
    );
    Ok(())
}
