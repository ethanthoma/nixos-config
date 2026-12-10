use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File, Metadata};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, chown};
use std::path::{Path, PathBuf};
use std::time::Duration;
use xattr::FileExt;

mod discovery;

const FILE_BYTES_MAX: u64 = 16 * 1024 * 1024;
const REQUEST_BYTES_MAX: u64 = 2 * FILE_BYTES_MAX;
const OUTPUT_BYTES_MAX: usize = 32 * 1024;
const WINDOW_LINES_MAX: u32 = 1000;

#[derive(Debug, Deserialize)]
struct Envelope {
    id: u64,
    request: Request,
}

#[derive(Debug, Serialize)]
struct Reply {
    id: u64,
    response: Response,
}

fn serve() {
    let mut reader = BufReader::new(io::stdin().lock());
    let mut stdout = io::stdout().lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = match reader
            .by_ref()
            .take(REQUEST_BYTES_MAX + 1)
            .read_until(b'\n', &mut line)
        {
            Ok(0) => break,
            Ok(bytes) => bytes,
            Err(error) => {
                eprintln!("pi-files: {error}");
                std::process::exit(1);
            }
        };
        if read as u64 > REQUEST_BYTES_MAX {
            let reply = Reply {
                id: 0,
                response: Response::Error(Failure::new(
                    "request_too_large",
                    "Request exceeds 32 MiB",
                )),
            };
            if serde_json::to_writer(&mut stdout, &reply).is_err()
                || stdout.write_all(b"\n").is_err()
                || stdout.flush().is_err()
            {
                std::process::exit(1);
            }
            std::process::exit(1);
        }
        let reply = match serde_json::from_slice::<Envelope>(&line) {
            Ok(envelope) => Reply {
                id: envelope.id,
                response: match execute(envelope.request) {
                    Ok(response) => response,
                    Err(error) => Response::Error(error),
                },
            },
            Err(error) => Reply {
                id: 0,
                response: Response::Error(Failure::new("invalid_request", error.to_string())),
            },
        };
        if let Err(error) = serde_json::to_writer(&mut stdout, &reply)
            .and_then(|()| stdout.write_all(b"\n").map_err(serde_json::Error::io))
            .and_then(|()| stdout.flush().map_err(serde_json::Error::io))
        {
            eprintln!("pi-files: {error}");
            std::process::exit(1);
        }
    }
}

fn main() {
    if std::env::args().any(|arg| arg == "--serve") {
        serve();
        return;
    }
    let response = match read_request().and_then(execute) {
        Ok(response) => response,
        Err(error) => Response::Error(error),
    };
    if let Err(error) = serde_json::to_writer(io::stdout().lock(), &response) {
        eprintln!("pi-files: {error}");
        std::process::exit(1);
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Read {
        path: PathBuf,
        #[serde(default)]
        mode: ReadMode,
        #[serde(default = "one")]
        offset: u32,
        #[serde(default = "window_lines_default")]
        limit: u32,
        #[serde(default = "output_bytes_default")]
        max_bytes: usize,
    },
    Edit {
        path: PathBuf,
        revision: String,
        changes: Vec<Change>,
    },
    Create {
        path: PathBuf,
        content: String,
    },
    Find(discovery::FindRequest),
    Search(discovery::SearchRequest),
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ReadMode {
    #[default]
    Window,
    Complete,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum Change {
    Replace {
        start_line: u32,
        end_line: u32,
        content: String,
    },
    InsertBefore {
        line: u32,
        content: String,
    },
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Response {
    Read {
        path: PathBuf,
        revision: String,
        content: String,
        start_line: u32,
        end_line: Option<u32>,
        total_lines: u32,
        next_line: Option<u32>,
        complete: bool,
    },
    Edited {
        path: PathBuf,
        revision: String,
        diff: String,
        diff_complete: bool,
        changed: bool,
    },
    Found(discovery::FindPage),
    Searched(discovery::SearchPage),
    Error(Failure),
}

#[derive(Debug, Serialize)]
struct Failure {
    error: &'static str,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    current_revision: Option<String>,
}

type Result<T> = std::result::Result<T, Failure>;

impl std::fmt::Display for Failure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.error, self.message)
    }
}

impl std::error::Error for Failure {}

impl Failure {
    fn new(error: &'static str, message: impl Into<String>) -> Self {
        Self {
            error,
            message: message.into(),
            current_revision: None,
        }
    }
}

fn operational(error: io::Error) -> Failure {
    let kind = match error.kind() {
        io::ErrorKind::NotFound => "file_missing",
        io::ErrorKind::AlreadyExists => "file_exists",
        io::ErrorKind::PermissionDenied => "permission_denied",
        _ => "io_error",
    };
    Failure::new(kind, error.to_string())
}

fn one() -> u32 {
    1
}

fn window_lines_default() -> u32 {
    200
}

fn output_bytes_default() -> usize {
    OUTPUT_BYTES_MAX
}

fn read_request() -> Result<Request> {
    let mut bytes = Vec::new();
    io::stdin()
        .take(REQUEST_BYTES_MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(operational)?;
    if bytes.len() as u64 > REQUEST_BYTES_MAX {
        return Err(Failure::new("request_too_large", "Request exceeds 32 MiB"));
    }
    serde_json::from_slice(&bytes)
        .map_err(|error| Failure::new("invalid_request", error.to_string()))
}

fn execute(request: Request) -> Result<Response> {
    match request {
        Request::Read {
            path,
            mode,
            offset,
            limit,
            max_bytes,
        } => read_file(&path, mode, offset, limit, max_bytes),
        Request::Edit {
            path,
            revision,
            changes,
        } => edit_file(&path, &revision, &changes),
        Request::Create { path, content } => create_file(&path, &content),
        Request::Find(request) => discovery::find(request).map(Response::Found),
        Request::Search(request) => discovery::search(request).map(Response::Searched),
    }
}

struct Snapshot {
    path: PathBuf,
    content: String,
    revision: String,
    metadata: Metadata,
    file: File,
}

fn revision(path: &Path, content: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(path.as_os_str().as_encoded_bytes());
    digest.update([0]);
    digest.update(content.as_bytes());
    format!("sha256:{:x}", digest.finalize())
}

fn snapshot(path: &Path) -> Result<Snapshot> {
    text_snapshot(path)?
        .ok_or_else(|| Failure::new("unsupported_encoding", "File is not NUL-free UTF-8 text"))
}

fn text_snapshot(path: &Path) -> Result<Option<Snapshot>> {
    let path = fs::canonicalize(path).map_err(operational)?;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)
        .map_err(operational)?;
    let metadata = file.metadata().map_err(operational)?;
    if !metadata.is_file() {
        return Err(Failure::new(
            "not_regular_file",
            "Only regular files are supported",
        ));
    }
    if metadata.len() > FILE_BYTES_MAX {
        return Err(Failure::new(
            "file_too_large",
            "File exceeds the 16 MiB snapshot limit",
        ));
    }
    let mut bytes = Vec::new();
    (&file)
        .take(FILE_BYTES_MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(operational)?;
    if bytes.len() as u64 > FILE_BYTES_MAX {
        return Err(Failure::new(
            "file_too_large",
            "File grew beyond the 16 MiB snapshot limit",
        ));
    }
    let current_metadata = fs::metadata(&path).map_err(operational)?;
    if !same_file_state(&metadata, &current_metadata) {
        return Err(Failure::new(
            "file_changed",
            "File changed during the read. Retry the read.",
        ));
    }
    let content = match String::from_utf8(bytes) {
        Ok(content) if !content.contains('\0') => content,
        Ok(_) | Err(_) => return Ok(None),
    };
    let revision = revision(&path, &content);
    Ok(Some(Snapshot {
        path,
        content,
        revision,
        metadata,
        file,
    }))
}

fn same_file_state(first: &Metadata, second: &Metadata) -> bool {
    first.dev() == second.dev()
        && first.ino() == second.ino()
        && first.len() == second.len()
        && first.mtime() == second.mtime()
        && first.mtime_nsec() == second.mtime_nsec()
        && first.ctime() == second.ctime()
        && first.ctime_nsec() == second.ctime_nsec()
}

fn line_ranges(content: &str) -> Vec<std::ops::Range<usize>> {
    let mut start = 0;
    content
        .split_inclusive('\n')
        .map(|line| {
            let range = start..start + line.len();
            start = range.end;
            range
        })
        .collect()
}

fn read_file(
    path: &Path,
    mode: ReadMode,
    offset: u32,
    limit: u32,
    max_bytes: usize,
) -> Result<Response> {
    if max_bytes == 0 || max_bytes > OUTPUT_BYTES_MAX {
        return Err(Failure::new("invalid_budget", "max_bytes must be 1..32768"));
    }
    let snapshot = snapshot(path)?;
    let lines = line_ranges(&snapshot.content);
    let total_lines = lines.len() as u32;
    let (start, end) = match mode {
        ReadMode::Complete => {
            if snapshot.content.len() > max_bytes {
                return Err(Failure::new(
                    "read_too_large",
                    "Complete read exceeds max_bytes. Use a windowed read.",
                ));
            }
            (0, lines.len())
        }
        ReadMode::Window => {
            if offset == 0 || limit == 0 || limit > WINDOW_LINES_MAX {
                return Err(Failure::new(
                    "invalid_range",
                    "offset must be positive and limit must be 1..1000",
                ));
            }
            let start = (offset - 1) as usize;
            if start > lines.len() {
                return Err(Failure::new(
                    "invalid_range",
                    format!(
                        "offset is past EOF. File has {total_lines} lines, EOF is {}.",
                        total_lines + 1
                    ),
                ));
            }
            let mut end = start;
            let byte_start = lines
                .get(start)
                .map_or(snapshot.content.len(), |line| line.start);
            for line in lines.iter().skip(start).take(limit as usize) {
                if line.end - byte_start > max_bytes {
                    break;
                }
                end += 1;
            }
            if end == start && start < lines.len() {
                return Err(Failure::new(
                    "line_too_large",
                    "Next line exceeds max_bytes. Increase the budget, up to 32768 bytes.",
                ));
            }
            (start, end)
        }
    };
    let byte_start = lines
        .get(start)
        .map_or(snapshot.content.len(), |line| line.start);
    let byte_end = if end > start {
        lines[end - 1].end
    } else {
        byte_start
    };
    Ok(Response::Read {
        path: snapshot.path,
        revision: snapshot.revision,
        content: snapshot.content[byte_start..byte_end].to_owned(),
        start_line: start as u32 + 1,
        end_line: (end > start).then_some(end as u32),
        total_lines,
        next_line: (end < lines.len()).then_some(end as u32 + 1),
        complete: start == 0 && end == lines.len(),
    })
}

struct Replacement<'a> {
    start: usize,
    end: usize,
    content: &'a str,
}

fn apply_changes(content: &str, changes: &[Change]) -> Result<String> {
    if changes.is_empty() {
        return Err(Failure::new(
            "invalid_changes",
            "Provide at least one change",
        ));
    }
    let lines = line_ranges(content);
    let boundary = |line: u32| -> Result<usize> {
        if line == 0 || line as usize > lines.len() + 1 {
            return Err(Failure::new(
                "invalid_range",
                format!("Line {line} is outside 1..{}", lines.len() + 1),
            ));
        }
        Ok(lines
            .get(line as usize - 1)
            .map_or(content.len(), |range| range.start))
    };
    let mut replacements = Vec::with_capacity(changes.len());
    for change in changes {
        let replacement = match change {
            Change::Replace {
                start_line,
                end_line,
                content,
            } => {
                if start_line > end_line || *end_line as usize > lines.len() {
                    return Err(Failure::new(
                        "invalid_range",
                        "Replacement must name existing inclusive lines",
                    ));
                }
                Replacement {
                    start: boundary(*start_line)?,
                    end: boundary(end_line + 1)?,
                    content,
                }
            }
            Change::InsertBefore { line, content } => {
                if content.is_empty() {
                    return Err(Failure::new(
                        "invalid_changes",
                        "Insertion content must not be empty",
                    ));
                }
                let start = boundary(*line)?;
                Replacement {
                    start,
                    end: start,
                    content,
                }
            }
        };
        if replacement.content.contains('\0') {
            return Err(Failure::new(
                "unsupported_encoding",
                "Replacement content must not contain NUL",
            ));
        }
        replacements.push(replacement);
    }
    replacements.sort_by_key(|replacement| (replacement.start, replacement.end));
    for pair in replacements.windows(2) {
        if pair[1].start < pair[0].end || pair[1].start == pair[0].start {
            return Err(Failure::new(
                "overlapping_changes",
                "Changes overlap or share an insertion boundary. Merge them.",
            ));
        }
    }
    let mut output = String::new();
    let mut cursor = 0;
    for replacement in replacements {
        let size = output.len() + replacement.start - cursor + replacement.content.len();
        if size as u64 > FILE_BYTES_MAX {
            return Err(Failure::new("file_too_large", "Edited file exceeds 16 MiB"));
        }
        output.push_str(&content[cursor..replacement.start]);
        output.push_str(replacement.content);
        cursor = replacement.end;
    }
    if (output.len() + content.len() - cursor) as u64 > FILE_BYTES_MAX {
        return Err(Failure::new("file_too_large", "Edited file exceeds 16 MiB"));
    }
    output.push_str(&content[cursor..]);
    Ok(output)
}

fn edit_file(path: &Path, expected_revision: &str, changes: &[Change]) -> Result<Response> {
    let original = snapshot(path)?;
    original
        .file
        .try_lock()
        .map_err(|error| Failure::new("file_locked", error.to_string()))?;
    if original.revision != expected_revision {
        return Err(Failure {
            error: "stale_revision",
            message: "File changed since your read. Read it again before editing.".to_owned(),
            current_revision: Some(original.revision),
        });
    }
    if original.metadata.nlink() != 1 {
        return Err(Failure::new(
            "hardlinked_file",
            "Atomic replacement would break hard links. Edit refused.",
        ));
    }
    let updated = apply_changes(&original.content, changes)?;
    let response = edit_response(&original.path, Some(&original.content), &updated);
    if updated == original.content {
        return Ok(response);
    }
    let parent = original
        .path
        .parent()
        .ok_or_else(|| Failure::new("invalid_path", "File has no parent"))?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent).map_err(operational)?;
    temporary
        .write_all(updated.as_bytes())
        .map_err(operational)?;
    chown(
        temporary.path(),
        Some(original.metadata.uid()),
        Some(original.metadata.gid()),
    )
    .map_err(operational)?;
    for name in temporary.as_file().list_xattr().map_err(operational)? {
        temporary
            .as_file()
            .remove_xattr(&name)
            .map_err(operational)?;
    }
    for name in original.file.list_xattr().map_err(operational)? {
        let value = original
            .file
            .get_xattr(&name)
            .map_err(operational)?
            .ok_or_else(|| {
                Failure::new(
                    "file_changed",
                    "An extended attribute changed during the edit",
                )
            })?;
        temporary
            .as_file()
            .set_xattr(&name, &value)
            .map_err(operational)?;
    }
    temporary
        .as_file()
        .set_permissions(original.metadata.permissions())
        .map_err(operational)?;
    temporary.as_file().sync_all().map_err(operational)?;
    let current = snapshot(path)?;
    if current.path != original.path
        || current.revision != original.revision
        || !same_file_state(&current.metadata, &original.metadata)
    {
        return Err(Failure::new(
            "file_changed",
            "File changed while preparing the edit. Nothing was written.",
        ));
    }
    temporary
        .persist(&original.path)
        .map_err(|error| operational(error.error))?;
    Ok(response)
}

fn create_file(path: &Path, content: &str) -> Result<Response> {
    if content.len() as u64 > FILE_BYTES_MAX || content.contains('\0') {
        return Err(Failure::new(
            "invalid_content",
            "New file must be NUL-free UTF-8, at most 16 MiB",
        ));
    }
    let name = path
        .file_name()
        .ok_or_else(|| Failure::new("invalid_path", "Path must name a file"))?;
    let parent = fs::canonicalize(
        path.parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new(".")),
    )
    .map_err(operational)?;
    let path = parent.join(name);
    let mut temporary = tempfile::NamedTempFile::new_in(parent).map_err(operational)?;
    temporary
        .write_all(content.as_bytes())
        .map_err(operational)?;
    temporary.as_file().sync_all().map_err(operational)?;
    temporary
        .persist_noclobber(&path)
        .map_err(|error| operational(error.error))?;
    Ok(edit_response(&path, None, content))
}

fn edit_response(path: &Path, original: Option<&str>, updated: &str) -> Response {
    let changed = original.is_none_or(|original| original != updated);
    let original = original.unwrap_or_default();
    let diff = similar::TextDiff::configure()
        .timeout(Duration::from_millis(100))
        .diff_lines(original, updated)
        .unified_diff()
        .context_radius(3)
        .header(&path.to_string_lossy(), &path.to_string_lossy())
        .to_string();
    let mut end = diff.len().min(OUTPUT_BYTES_MAX);
    while !diff.is_char_boundary(end) {
        end -= 1;
    }
    Response::Edited {
        path: path.to_owned(),
        revision: revision(path, updated),
        diff: diff[..end].to_owned(),
        diff_complete: end == diff.len(),
        changed,
    }
}

#[cfg(test)]
mod tests;
