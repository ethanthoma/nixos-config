use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

const LOG_BYTES_MAX: u64 = 8 * 1024 * 1024;
const STOP_GRACE: Duration = Duration::from_millis(500);

fn main() {
    let result = start().unwrap_or_else(|error| Completion::failed(error.to_string()));
    if let Err(error) = serde_json::to_writer(io::stdout().lock(), &result) {
        eprintln!("Monitor: cannot publish completion: {error}");
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    shell: PathBuf,
    command: String,
    cwd: PathBuf,
    log_path: PathBuf,
    timeout_seconds: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum Outcome {
    Exited {
        exit_code: Option<i32>,
        signal: Option<i32>,
    },
    Cancelled,
    TimedOut,
    OutputLimit,
    Failed {
        message: String,
    },
}

#[derive(Debug, Serialize)]
struct Completion {
    #[serde(flatten)]
    outcome: Outcome,
    elapsed_ms: u64,
    log_bytes: u64,
    log_complete: bool,
}

impl Completion {
    fn failed(message: String) -> Self {
        Self {
            outcome: Outcome::Failed { message },
            elapsed_ms: 0,
            log_bytes: 0,
            log_complete: false,
        }
    }
}

fn start() -> io::Result<Completion> {
    let mut input = BufReader::new(io::stdin());
    let mut request = Vec::new();
    input
        .by_ref()
        .take(65_537)
        .read_until(b'\n', &mut request)?;
    if request.len() > 65_536 || request.last() != Some(&b'\n') {
        return Err(io::Error::other(
            "Expected a JSON request line within 64 KiB",
        ));
    }
    let request: Request = serde_json::from_slice(&request)?;
    let (cancel_send, cancel) = mpsc::channel();
    thread::spawn(move || {
        // Any further input or EOF relinquishes ownership and cancels the job.
        let result = input.read(&mut [0]);
        match result {
            Ok(_) => {}
            Err(error) => eprintln!("Monitor: control input failed: {error}"),
        }
        if cancel_send.send(()).is_err() {
            // The command already finished.
        }
    });
    supervise(request, cancel)
}

struct ProcessGroup(Option<Child>);

impl ProcessGroup {
    fn child(&mut self) -> io::Result<&mut Child> {
        self.0
            .as_mut()
            .ok_or_else(|| io::Error::other("Process already reaped"))
    }

    fn signal(&mut self, signal: i32) -> io::Result<()> {
        let pid = self.child()?.id() as i32;
        // The leader is not reaped until all group signalling is finished, so its
        // pid cannot be reused as an unrelated process-group identifier.
        if unsafe { libc::kill(-pid, signal) } == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            Ok(())
        } else {
            Err(error)
        }
    }

    fn exited(&mut self) -> io::Result<bool> {
        let mut information = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
        // WNOWAIT observes exit without releasing the leader's pid reservation.
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                self.child()?.id(),
                information.as_mut_ptr(),
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { information.assume_init().si_pid() } != 0)
    }

    fn finish(&mut self) -> io::Result<ExitStatus> {
        self.signal(libc::SIGKILL)?;
        let status = self.child()?.wait()?;
        self.0 = None;
        Ok(status)
    }
}

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        if self.0.is_some() {
            if let Err(error) = self.signal(libc::SIGKILL) {
                eprintln!("Monitor: cleanup signal failed: {error}");
                return;
            }
            if let Some(mut child) = self.0.take()
                && let Err(error) = child.wait()
            {
                eprintln!("Monitor: cleanup wait failed: {error}");
            }
        }
    }
}

enum Output {
    Data(Vec<u8>),
    Closed,
    Failed(io::Error),
}

fn capture(mut stream: impl Read + Send + 'static, sender: SyncSender<Output>) {
    thread::spawn(move || {
        loop {
            let mut bytes = vec![0; 8192];
            match stream.read(&mut bytes) {
                Ok(0) => break,
                Ok(count) => {
                    bytes.truncate(count);
                    if sender.send(Output::Data(bytes)).is_err() {
                        return;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => {
                    if sender.send(Output::Failed(error)).is_err() {
                        return;
                    }
                    break;
                }
            }
        }
        if sender.send(Output::Closed).is_err() {
            // The supervisor has already finished or failed.
        }
    });
}

fn append(
    log: &mut File,
    output: Output,
    open_streams: &mut u8,
    bytes: &mut u64,
) -> io::Result<bool> {
    match output {
        Output::Data(data) => {
            let count = data.len().min((LOG_BYTES_MAX - *bytes) as usize);
            log.write_all(&data[..count])?;
            *bytes += count as u64;
            Ok(count < data.len())
        }
        Output::Closed => {
            debug_assert!(*open_streams > 0);
            *open_streams -= 1;
            Ok(false)
        }
        Output::Failed(error) => Err(error),
    }
}

enum Phase {
    Running,
    Stopping { outcome: Outcome, kill_at: Instant },
}

fn supervise(request: Request, cancel: Receiver<()>) -> io::Result<Completion> {
    if request.command.is_empty()
        || request.command.len() > 8192
        || !(1..=86_400).contains(&request.timeout_seconds)
    {
        return Err(io::Error::other(
            "Command must be 1..8192 bytes and timeout_seconds 1..86400",
        ));
    }
    let mut log = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&request.log_path)?;
    let mut command = Command::new(&request.shell);
    command
        .args(["-c", &request.command])
        .current_dir(&request.cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Only async-signal-safe operations run between fork and exec.
    unsafe {
        command.pre_exec(|| {
            if libc::setpgid(0, 0) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let started = Instant::now();
    let mut group = ProcessGroup(Some(command.spawn()?));
    let (sender, output) = mpsc::sync_channel(8);
    capture(
        group
            .child()?
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("Missing stdout pipe"))?,
        sender.clone(),
    );
    capture(
        group
            .child()?
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("Missing stderr pipe"))?,
        sender,
    );
    let mut phase = Phase::Running;
    let mut open_streams = 2;
    let mut bytes = 0;
    let mut output_limited = false;
    let status = loop {
        if group.exited()? {
            break group.finish()?;
        }
        match &phase {
            Phase::Running => {
                let outcome = if output_limited {
                    Some(Outcome::OutputLimit)
                } else if matches!(cancel.try_recv(), Ok(()) | Err(TryRecvError::Disconnected)) {
                    Some(Outcome::Cancelled)
                } else if started.elapsed() >= Duration::from_secs(request.timeout_seconds.into()) {
                    Some(Outcome::TimedOut)
                } else {
                    None
                };
                if let Some(outcome) = outcome {
                    group.signal(libc::SIGTERM)?;
                    phase = Phase::Stopping {
                        outcome,
                        kill_at: Instant::now() + STOP_GRACE,
                    };
                }
            }
            Phase::Stopping { kill_at, .. } if Instant::now() >= *kill_at => {
                group.signal(libc::SIGKILL)?
            }
            Phase::Stopping { .. } => {}
        }
        match output.recv_timeout(Duration::from_millis(20)) {
            Ok(chunk) => output_limited |= append(&mut log, chunk, &mut open_streams, &mut bytes)?,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => thread::sleep(Duration::from_millis(20)),
        }
    };
    let drain_deadline = Instant::now() + Duration::from_secs(1);
    while open_streams > 0 && Instant::now() < drain_deadline {
        match output.recv_timeout(Duration::from_millis(20)) {
            Ok(chunk) => output_limited |= append(&mut log, chunk, &mut open_streams, &mut bytes)?,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    log.flush()?;
    let outcome = if output_limited {
        Outcome::OutputLimit
    } else if open_streams != 0 {
        Outcome::Failed {
            message: "Output pipes stayed open after process-group cleanup".into(),
        }
    } else {
        match phase {
            Phase::Running => Outcome::Exited {
                exit_code: status.code(),
                signal: status.signal(),
            },
            Phase::Stopping { outcome, .. } => outcome,
        }
    };
    Ok(Completion {
        outcome,
        elapsed_ms: started.elapsed().as_millis() as u64,
        log_bytes: bytes,
        log_complete: open_streams == 0 && !output_limited,
    })
}

#[cfg(test)]
#[path = "monitor_tests.rs"]
mod tests;
