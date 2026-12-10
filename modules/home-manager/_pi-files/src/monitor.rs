use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::thread;
use std::time::{Duration, Instant};

#[path = "monitor_conditions.rs"]
mod conditions;
#[path = "monitor_store.rs"]
mod store;
#[path = "monitor_types.rs"]
mod types;
use types::{Completion, Condition, Event, EventKind, Outcome, Stream};

const LOG_BYTES_MAX: u64 = 8 * 1024 * 1024;
const STOP_GRACE: Duration = Duration::from_millis(500);

#[derive(Deserialize)]
struct ServeEnvelope {
    id: u64,
    request: Control,
}

fn serve() -> io::Result<()> {
    let mut reader = BufReader::new(io::stdin().lock());
    let mut stdout = io::stdout().lock();
    let mut line = Vec::new();
    let mut _lease: Option<File> = None;
    loop {
        line.clear();
        let read = reader.by_ref().take(65_537).read_until(b'\n', &mut line)?;
        if read == 0 {
            break;
        }
        let reply = if read > 65_536 || line.last() != Some(&b'\n') {
            serde_json::json!({"id": 0, "ok": false, "error": "Expected a JSON request line within 64 KiB"})
        } else {
            match serde_json::from_slice::<ServeEnvelope>(&line) {
                Ok(envelope) => {
                    let result =
                        (|| -> io::Result<serde_json::Value> {
                            match envelope.request {
                                Control::Run(request) => serde_json::to_value(supervise(request)?)
                                    .map_err(io::Error::other),
                                Control::Reserve(request) => Ok(serde_json::json!({
                                    "kind": "reserved",
                                    "directory": store::reserve(request)?
                                })),
                                Control::Inspect { directory } => {
                                    serde_json::to_value(store::inspect(&directory)?)
                                        .map_err(io::Error::other)
                                }
                                Control::Prune { root, before_ms } => Ok(serde_json::json!({
                                    "kind": "pruned",
                                    "count": store::prune(&root, before_ms)?
                                })),
                                Control::Forget { root, directory } => {
                                    store::forget(&root, &directory)?;
                                    Ok(serde_json::json!({"kind": "forgotten"}))
                                }
                                Control::Lease { path } => {
                                    store::directory(path.parent().ok_or_else(|| {
                                        io::Error::other("Missing lease parent")
                                    })?)?;
                                    let file = store::private_file(&path)?;
                                    file.try_lock().map_err(io::Error::other)?;
                                    _lease = Some(file);
                                    Ok(serde_json::json!({"kind": "leased"}))
                                }
                            }
                        })();
                    match result {
                        Ok(value) => {
                            serde_json::json!({"id": envelope.id, "ok": true, "value": value})
                        }
                        Err(error) => {
                            serde_json::json!({"id": envelope.id, "ok": false, "error": error.to_string()})
                        }
                    }
                }
                Err(error) => {
                    serde_json::json!({"id": 0, "ok": false, "error": error.to_string()})
                }
            }
        };
        serde_json::to_writer(&mut stdout, &reply)?;
        stdout.write_all(b"\n")?;
        stdout.flush()?;
    }
    Ok(())
}

fn main() {
    if std::env::args().any(|arg| arg == "--serve") {
        if let Err(error) = serve() {
            eprintln!("Monitor: serve failed: {error}");
            std::process::exit(1);
        }
        return;
    }
    if let Err(error) = start()
        && let Err(publication) =
            serde_json::to_writer(io::stdout().lock(), &Completion::failed(error.to_string()))
    {
        eprintln!("Monitor: cannot publish failure: {publication}");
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
    #[serde(default)]
    conditions: Vec<Condition>,
    slots_dir: PathBuf,
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum Control {
    Run(Request),
    Reserve(store::Reservation),
    Inspect { directory: PathBuf },
    Lease { path: PathBuf },
    Prune { root: PathBuf, before_ms: u64 },
    Forget { root: PathBuf, directory: PathBuf },
}

fn publish(data: &impl Serialize) -> io::Result<()> {
    let mut output = io::stdout().lock();
    serde_json::to_writer(&mut output, data)?;
    output.write_all(b"\n")?;
    output.flush()
}

fn start() -> io::Result<()> {
    let mut input = BufReader::new(io::stdin());
    let mut bytes = Vec::new();
    input.by_ref().take(65_537).read_until(b'\n', &mut bytes)?;
    if bytes.len() > 65_536 || bytes.last() != Some(&b'\n') {
        return Err(io::Error::other(
            "Expected a JSON request line within 64 KiB",
        ));
    }
    match serde_json::from_slice::<Control>(&bytes)? {
        Control::Run(request) => {
            // The filesystem cancellation request, not a controller pipe, owns
            // this lifetime. Reloads and controller crashes cannot kill the job.
            publish(&supervise(request)?)
        }
        Control::Reserve(request) => {
            publish(&serde_json::json!({"kind": "reserved", "directory": store::reserve(request)?}))
        }
        Control::Inspect { directory } => publish(&store::inspect(&directory)?),
        Control::Prune { root, before_ms } => publish(
            &serde_json::json!({"kind": "pruned", "count": store::prune(&root, before_ms)?}),
        ),
        Control::Forget { root, directory } => {
            store::forget(&root, &directory)?;
            publish(&serde_json::json!({"kind": "forgotten"}))
        }
        Control::Lease { path } => {
            store::directory(
                path.parent()
                    .ok_or_else(|| io::Error::other("Missing lease parent"))?,
            )?;
            let lease = store::private_file(&path)?;
            lease.try_lock().map_err(io::Error::other)?;
            publish(&serde_json::json!({"kind": "lease"}))?;
            let count = input.read(&mut [0])?;
            debug_assert!(count <= 1);
            Ok(())
        }
    }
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
    Data(Stream, Vec<u8>),
    Closed(Stream),
    Failed(io::Error),
}

fn capture(mut stream: impl Read + Send + 'static, source: Stream, sender: SyncSender<Output>) {
    thread::spawn(move || {
        loop {
            let mut bytes = vec![0; 8192];
            match stream.read(&mut bytes) {
                Ok(0) => break,
                Ok(count) => {
                    bytes.truncate(count);
                    if sender.send(Output::Data(source, bytes)).is_err() {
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
        if sender.send(Output::Closed(source)).is_err() {
            // The supervisor already completed or failed.
        }
    });
}

struct Recorder<'a> {
    log: File,
    engine: conditions::Engine,
    journal: &'a mut store::Journal,
    open_streams: u8,
    bytes: u64,
    stop: Option<Outcome>,
}

impl Recorder<'_> {
    fn events(&mut self, events: Vec<Event>) -> io::Result<()> {
        for event in events {
            if self.journal.events.len() > store::EVENTS_MAX {
                self.stop = Some(Outcome::EventLimit);
                break;
            }
            self.journal.append(event)?;
        }
        Ok(())
    }

    fn consume(&mut self, output: Output) -> io::Result<()> {
        match output {
            Output::Data(stream, data) => {
                let count = data.len().min((LOG_BYTES_MAX - self.bytes) as usize);
                self.log.write_all(&data[..count])?;
                self.bytes += count as u64;
                if count < data.len() {
                    self.stop = Some(Outcome::OutputLimit);
                }
                if self.stop.is_none() {
                    match self.engine.feed(stream, &data[..count], self.bytes) {
                        Ok(events) => self.events(events)?,
                        Err(_) => self.stop = Some(Outcome::ConditionInputLimit),
                    }
                }
            }
            Output::Closed(stream) => {
                debug_assert!(self.open_streams > 0);
                self.open_streams -= 1;
                if self.stop.is_none() {
                    let events = self.engine.finish(stream, self.bytes);
                    self.events(events)?;
                }
            }
            Output::Failed(error) => return Err(error),
        }
        Ok(())
    }
}

enum Phase {
    Running,
    Stopping { outcome: Outcome, kill_at: Instant },
}

fn supervise(request: Request) -> io::Result<Completion> {
    let root = request
        .log_path
        .parent()
        .ok_or_else(|| io::Error::other("Missing job directory"))?
        .to_owned();
    let mut journal = store::Journal::open(&root)?;
    if let Some(completion) = journal
        .events
        .last()
        .and_then(|event| event.completion.clone())
    {
        store::atomic_json(&root.join("completion.json"), &completion)?;
        return Ok(completion);
    }
    if root.join("completion.json").exists() {
        return store::read_json(&root.join("completion.json"));
    }
    if !journal.events.is_empty() || request.log_path.try_exists()? {
        let completion = Completion {
            outcome: Outcome::Interrupted,
            elapsed_ms: 0,
            log_bytes: store::log_size(&request.log_path)?,
            log_complete: false,
        };
        journal.complete(&completion)?;
        return Ok(completion);
    }
    if root.join("cancel").exists() {
        let completion = Completion {
            outcome: Outcome::Cancelled,
            elapsed_ms: 0,
            log_bytes: 0,
            log_complete: true,
        };
        journal.complete(&completion)?;
        return Ok(completion);
    }
    let completion = match supervise_inner(request, &mut journal) {
        Ok(completion) => completion,
        Err(error) => {
            let mut completion = Completion::failed(error.to_string());
            completion.log_bytes = store::log_size(&root.join("output.log"))?;
            completion
        }
    };
    journal.complete(&completion)?;
    Ok(completion)
}

fn supervise_inner(request: Request, journal: &mut store::Journal) -> io::Result<Completion> {
    if request.command.is_empty()
        || request.command.len() > 8192
        || !(1..=86_400).contains(&request.timeout_seconds)
    {
        return Err(io::Error::other(
            "Command must be 1..8192 bytes and timeout_seconds 1..86400",
        ));
    }
    let root = request
        .log_path
        .parent()
        .ok_or_else(|| io::Error::other("Missing job directory"))?;
    let _slot = store::slot(&request.slots_dir)?;
    let engine = conditions::Engine::new(&request.conditions)?;
    let log = OpenOptions::new()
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
    journal.append(Event::lifecycle(EventKind::Started, 0))?;
    let (sender, output) = mpsc::sync_channel(8);
    capture(
        group
            .child()?
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("Missing stdout pipe"))?,
        Stream::Stdout,
        sender.clone(),
    );
    capture(
        group
            .child()?
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("Missing stderr pipe"))?,
        Stream::Stderr,
        sender,
    );
    let mut recorder = Recorder {
        log,
        engine,
        journal,
        open_streams: 2,
        bytes: 0,
        stop: None,
    };
    let mut phase = Phase::Running;
    let status = loop {
        if group.exited()? {
            break group.finish()?;
        }
        match &phase {
            Phase::Running => {
                let outcome = if let Some(outcome) = &recorder.stop {
                    Some(outcome.clone())
                } else if root.join("cancel").try_exists()? {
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
            Ok(chunk) => recorder.consume(chunk)?,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => thread::sleep(Duration::from_millis(20)),
        }
    };
    let drain_deadline = Instant::now() + Duration::from_secs(1);
    while recorder.open_streams > 0 && Instant::now() < drain_deadline {
        match output.recv_timeout(Duration::from_millis(20)) {
            Ok(chunk) => recorder.consume(chunk)?,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    recorder.log.sync_data()?;
    let outcome = if let Some(outcome) = recorder.stop {
        outcome
    } else if recorder.open_streams != 0 {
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
    let log_complete = recorder.open_streams == 0 && !matches!(outcome, Outcome::OutputLimit);
    Ok(Completion {
        outcome,
        elapsed_ms: started.elapsed().as_millis() as u64,
        log_bytes: recorder.bytes,
        log_complete,
    })
}

#[cfg(test)]
#[path = "monitor_tests.rs"]
mod tests;
