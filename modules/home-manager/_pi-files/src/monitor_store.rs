use crate::types::{Completion, Event, EventKind, Metadata, Outcome};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub const EVENTS_MAX: usize = 256;
pub const JOURNAL_BYTES_MAX: u64 = 1024 * 1024;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reservation {
    pub root: PathBuf,
    pub metadata: Metadata,
}

pub fn private_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
}

pub fn directory(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

pub fn atomic_json(path: &Path, data: &impl Serialize) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("Missing artifact parent"))?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(&mut temporary, data)?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|error| error.error)?;
    File::open(parent)?.sync_all()
}

pub fn log_size(path: &Path) -> io::Result<u64> {
    match fs::metadata(path) {
        Ok(metadata) => Ok(metadata.len()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(error),
    }
}

pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<T> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(JOURNAL_BYTES_MAX + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > JOURNAL_BYTES_MAX {
        return Err(io::Error::other("Artifact exceeds 1 MiB"));
    }
    serde_json::from_slice(&bytes).map_err(io::Error::other)
}

pub fn reserve(request: Reservation) -> io::Result<PathBuf> {
    let metadata = &request.metadata;
    if metadata.format_version != 1
        || metadata.owner.len() != 64
        || !metadata.owner.bytes().all(|byte| byte.is_ascii_hexdigit())
        || metadata.id.len() != 36
        || !metadata
            .id
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
        || metadata.command_preview.len() > 1024
    {
        return Err(io::Error::other("Invalid monitor identity"));
    }
    crate::conditions::Engine::new(&metadata.conditions)?;
    directory(&request.root)?;
    let registry = private_file(&request.root.join("registry.lock"))?;
    registry.lock()?;
    let mut count = 0;
    let mut owner_count = 0;
    for owner in fs::read_dir(&request.root)? {
        let owner = owner?;
        if !owner.file_type()?.is_dir() || owner.file_name().len() != 64 {
            continue;
        }
        for job in fs::read_dir(owner.path())? {
            let job = job?;
            if job.file_type()?.is_dir() && job.path().join("metadata.json").exists() {
                count += 1;
                if owner.file_name() == metadata.owner.as_str() {
                    owner_count += 1;
                }
                if count >= 128 || owner_count >= 32 {
                    return Err(io::Error::other(
                        "monitor_limit: forget retained jobs or prune old completed artifacts",
                    ));
                }
            }
        }
    }
    let path = request.root.join(&metadata.owner).join(&metadata.id);
    directory(
        path.parent()
            .ok_or_else(|| io::Error::other("Missing owner directory"))?,
    )?;
    fs::DirBuilder::new().mode(0o700).create(&path)?;
    if let Err(error) = atomic_json(&path.join("metadata.json"), metadata) {
        fs::remove_dir(&path)?;
        return Err(error);
    }
    File::open(
        path.parent()
            .ok_or_else(|| io::Error::other("Missing owner directory"))?,
    )?
    .sync_all()?;
    Ok(path)
}

pub struct Journal {
    root: PathBuf,
    _lease: File,
    file: File,
    poisoned: bool,
    pub events: Vec<Event>,
}

impl Journal {
    pub fn open(root: &Path) -> io::Result<Self> {
        let lease = private_file(&root.join("supervisor.lock"))?;
        lease.try_lock().map_err(io::Error::other)?;
        Self::with_lease(root, lease)
    }

    fn with_lease(root: &Path, lease: File) -> io::Result<Self> {
        let mut file = private_file(&root.join("events.jsonl"))?;
        let size = file.metadata()?.len();
        if size > JOURNAL_BYTES_MAX {
            return Err(io::Error::other("Monitor event journal exceeds 1 MiB"));
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        let committed = bytes
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(0, |index| index + 1);
        let mut events: Vec<Event> = Vec::new();
        for line in bytes[..committed]
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
        {
            let event: Event = serde_json::from_slice(line).map_err(io::Error::other)?;
            if event.sequence as usize != events.len() + 1
                || events.len() >= EVENTS_MAX + 2
                || (event.kind == EventKind::Completed) != event.completion.is_some()
            {
                return Err(io::Error::other("Invalid monitor event sequence"));
            }
            events.push(event);
        }
        // Only an uncommitted trailing record can be removed after a crash.
        file.set_len(committed as u64)?;
        file.seek(SeekFrom::End(0))?;
        Ok(Self {
            root: root.to_owned(),
            _lease: lease,
            file,
            poisoned: false,
            events,
        })
    }

    pub fn append(&mut self, mut event: Event) -> io::Result<()> {
        if self.poisoned {
            return Err(io::Error::other(
                "Monitor journal requires recovery after a write failure",
            ));
        }
        debug_assert_eq!(
            event.kind == EventKind::Completed,
            event.completion.is_some()
        );
        if self.events.len() >= EVENTS_MAX + 2 {
            return Err(io::Error::other("Monitor event limit reached"));
        }
        event.sequence = self.events.len() as u32 + 1;
        let mut line = serde_json::to_vec(&event)?;
        line.push(b'\n');
        if line.len() > 8192 || self.file.metadata()?.len() + line.len() as u64 > JOURNAL_BYTES_MAX
        {
            return Err(io::Error::other("Monitor event size limit reached"));
        }
        if let Err(error) = self
            .file
            .write_all(&line)
            .and_then(|()| self.file.sync_data())
        {
            // Never append another record after a possibly partial write.
            self.poisoned = true;
            return Err(error);
        }
        self.events.push(event);
        Ok(())
    }

    pub fn complete(&mut self, completion: &Completion) -> io::Result<()> {
        if self
            .events
            .last()
            .is_none_or(|event| event.kind != EventKind::Completed)
        {
            let mut event = Event::lifecycle(EventKind::Completed, completion.log_bytes);
            event.completion = Some(completion.clone());
            self.append(event)?;
        }
        atomic_json(&self.root.join("completion.json"), completion)
    }
}

pub fn inspect(root: &Path) -> io::Result<serde_json::Value> {
    if root.join("completion.json").exists() {
        return Ok(
            serde_json::json!({"completion": read_json::<Completion>(&root.join("completion.json"))?}),
        );
    }
    let lease = private_file(&root.join("supervisor.lock"))?;
    match lease.try_lock() {
        Err(TryLockError::WouldBlock) => return Ok(serde_json::json!({"running": true})),
        Err(TryLockError::Error(error)) => return Err(error),
        Ok(()) => {}
    }
    let mut journal = Journal::with_lease(root, lease)?;
    if let Some(completion) = journal
        .events
        .last()
        .and_then(|event| event.completion.clone())
    {
        atomic_json(&root.join("completion.json"), &completion)?;
        return Ok(serde_json::json!({"completion": completion}));
    }
    // A missing supervisor is never restarted and no numeric pid is signalled.
    let completion = Completion {
        outcome: if root.join("cancel").exists() {
            Outcome::Cancelled
        } else {
            Outcome::Interrupted
        },
        elapsed_ms: 0,
        log_bytes: log_size(&root.join("output.log"))?,
        log_complete: false,
    };
    journal.complete(&completion)?;
    Ok(serde_json::json!({"completion": completion}))
}

pub fn slot(root: &Path) -> io::Result<File> {
    directory(root)?;
    for index in 0..8 {
        let file = private_file(&root.join(format!("{index}.lock")))?;
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(error)) => return Err(error),
        }
    }
    Err(io::Error::other(
        "monitor_limit: eight commands are already running",
    ))
}

pub fn forget(root: &Path, path: &Path) -> io::Result<()> {
    let registry = private_file(&root.join("registry.lock"))?;
    registry.lock()?;
    let lease = private_file(&path.join("supervisor.lock"))?;
    lease.lock()?;
    let journal = Journal::with_lease(path, lease)?;
    if !path.join("completion.json").exists()
        && journal
            .events
            .last()
            .and_then(|event| event.completion.as_ref())
            .is_none()
    {
        return Err(io::Error::other("Only completed jobs can be forgotten"));
    }
    fs::remove_dir_all(path)
}

pub fn prune(root: &Path, before_ms: u64) -> io::Result<u32> {
    let registry = private_file(&root.join("registry.lock"))?;
    registry.lock()?;
    let mut removed = 0;
    for owner in fs::read_dir(root)? {
        let owner = owner?;
        if !owner.file_type()?.is_dir() || owner.file_name().len() != 64 {
            continue;
        }
        for job in fs::read_dir(owner.path())? {
            let job = job?;
            if !job.file_type()?.is_dir() || !job.path().join("completion.json").exists() {
                continue;
            }
            let metadata: Metadata = read_json(&job.path().join("metadata.json"))?;
            if metadata.created_ms >= before_ms {
                continue;
            }
            let lease = private_file(&job.path().join("supervisor.lock"))?;
            match lease.try_lock() {
                Ok(()) => {
                    fs::remove_dir_all(job.path())?;
                    removed += 1;
                }
                Err(TryLockError::WouldBlock) => {}
                Err(TryLockError::Error(error)) => return Err(error),
            }
        }
    }
    Ok(removed)
}
