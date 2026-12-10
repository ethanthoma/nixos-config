use crate::{Failure, OUTPUT_BYTES_MAX, Result, operational, same_file_state, text_snapshot};
use globset::{Glob, GlobSet, GlobSetBuilder};
use ignore::WalkBuilder;
use neo_frizbee::{CaseMatching, Config, Matcher, UnicodeMatching};
use regex::RegexBuilder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::HashMap;
use std::ffi::CString;
use std::fs::{File, Metadata};
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const CACHE_ROOTS_MAX: usize = 8;

struct InotifyGuard {
    fd: i32,
}

impl InotifyGuard {
    fn new(directories: &[PathBuf]) -> Option<Self> {
        // SAFETY: Linux inotify_init1 with valid flags returns a new fd or -1.
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if fd < 0 {
            return None;
        }
        let guard = Self { fd };
        let mask = libc::IN_MODIFY
            | libc::IN_ATTRIB
            | libc::IN_MOVED_FROM
            | libc::IN_MOVED_TO
            | libc::IN_CREATE
            | libc::IN_DELETE
            | libc::IN_DELETE_SELF
            | libc::IN_MOVE_SELF;
        for dir in directories {
            let Ok(path) = CString::new(dir.as_os_str().as_bytes()) else {
                return None;
            };
            // SAFETY: fd is valid and path is a NUL-terminated C string.
            if unsafe { libc::inotify_add_watch(guard.fd, path.as_ptr(), mask) } < 0 {
                return None;
            }
        }
        Some(guard)
    }

    fn is_clean(&self) -> bool {
        let mut buffer = [0_u8; 64];
        // SAFETY: fd is valid and non-blocking; buffer is writable for 64 bytes.
        let read = unsafe { libc::read(self.fd, buffer.as_mut_ptr().cast(), buffer.len()) };
        read < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock
    }
}

impl Drop for InotifyGuard {
    fn drop(&mut self) {
        // SAFETY: fd is owned exclusively by this InotifyGuard.
        unsafe {
            libc::close(self.fd);
        }
    }
}

struct CachedWalk {
    files: Vec<Entry>,
    guard: InotifyGuard,
}

thread_local! {
    static WALK_CACHE: RefCell<HashMap<(PathBuf, bool), CachedWalk>> =
        RefCell::new(HashMap::new());
}

const ENTRIES_MAX: usize = 100_000;
const PAGE_FILES_BYTES_MAX: u64 = 128 * 1024 * 1024;
const PAGE_ENVELOPE_BYTES: usize = 128;

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Scope {
    pub root: PathBuf,
    #[serde(default)]
    pub include: Vec<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
    #[serde(default)]
    pub hidden: bool,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FindMode {
    #[default]
    Fuzzy,
    Glob,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FindRequest {
    pub scope: Scope,
    pub query: String,
    #[serde(default)]
    pub mode: FindMode,
    #[serde(default = "page_default")]
    pub limit: u32,
    #[serde(default)]
    pub cursor: Option<String>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SearchMode {
    #[default]
    Literal,
    Regex,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SearchRequest {
    pub scope: Scope,
    pub query: String,
    #[serde(default)]
    pub mode: SearchMode,
    #[serde(default = "case_sensitive_default")]
    pub case_sensitive: bool,
    #[serde(default)]
    pub context: u32,
    #[serde(default = "page_default")]
    pub limit: u32,
    #[serde(default)]
    pub cursor: Option<String>,
}

fn page_default() -> u32 {
    20
}
fn case_sensitive_default() -> bool {
    true
}

#[derive(Debug, Serialize)]
pub(crate) struct FindPage {
    pub root: PathBuf,
    pub matches: Vec<FoundPath>,
    pub next_cursor: Option<String>,
    pub complete: bool,
}

#[derive(Debug, Serialize)]
pub(crate) struct FoundPath {
    pub path: PathBuf,
    pub match_kind: PathMatchKind,
    pub score: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PathMatchKind {
    Glob,
    ExactPath,
    ExactFilename,
    PathComponent,
    Fuzzy,
}

#[derive(Debug, Default, Serialize)]
pub(crate) struct Skipped {
    pub binary: u32,
    pub oversized: u32,
}

#[derive(Debug, Serialize)]
pub(crate) struct SearchPage {
    pub root: PathBuf,
    pub matches: Vec<ContentMatch>,
    pub skipped: Skipped,
    pub next_cursor: Option<String>,
    pub complete: bool,
}

#[derive(Debug, Serialize)]
pub(crate) struct ContentMatch {
    pub path: PathBuf,
    pub revision: String,
    pub line: u32,
    pub start_line: u32,
    pub end_line: u32,
    pub content: String,
}

#[derive(Clone)]
struct Entry {
    path: PathBuf,
    relative: String,
    metadata: Metadata,
}

struct Inventory {
    root: PathBuf,
    files: Vec<Entry>,
    fingerprint: String,
}

fn validate(query: &str, limit: u32) -> Result<()> {
    if query.is_empty() || query.len() > 1024 || query.contains(['\n', '\r', '\0']) {
        return Err(Failure::new(
            "invalid_query",
            "Query must be 1..1024 UTF-8 bytes without newlines or NUL",
        ));
    }
    if !(1..=100).contains(&limit) {
        return Err(Failure::new("invalid_limit", "limit must be 1..100"));
    }
    Ok(())
}

fn globs(patterns: &[String]) -> Result<GlobSet> {
    if patterns.len() > 32 || patterns.iter().any(|pattern| pattern.len() > 1024) {
        return Err(Failure::new(
            "invalid_glob",
            "Use at most 32 glob patterns, each at most 1024 bytes",
        ));
    }
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        builder.add(
            Glob::new(pattern).map_err(|error| Failure::new("invalid_glob", error.to_string()))?,
        );
    }
    builder
        .build()
        .map_err(|error| Failure::new("invalid_glob", error.to_string()))
}

fn inventory(scope: &Scope, identity: &[u8]) -> Result<Inventory> {
    let root = std::fs::canonicalize(&scope.root).map_err(operational)?;
    if !root.is_dir() {
        return Err(Failure::new(
            "invalid_root",
            "root must be a directory. Use include to select a file.",
        ));
    }
    if root.to_str().is_none() {
        return Err(Failure::new("unsupported_path", "Root is not valid UTF-8"));
    }
    let include = globs(&scope.include)?;
    let exclude = globs(&scope.exclude)?;
    let cache_key = (root.clone(), scope.hidden);
    let all_files = WALK_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(entry) = cache.get(&cache_key)
            && entry.guard.is_clean()
        {
            return Some(entry.files.clone());
        }
        cache.remove(&cache_key);
        None
    });
    let all_files = match all_files {
        Some(files) => files,
        None => {
            let mut builder = WalkBuilder::new(&root);
            builder
                .hidden(!scope.hidden)
                .follow_links(false)
                .require_git(false)
                .git_global(false)
                .filter_entry(|entry| entry.file_name() != ".git");
            let mut walked = Vec::new();
            let mut directories = Vec::new();
            for (index, entry) in builder.build().enumerate() {
                if index >= ENTRIES_MAX {
                    return Err(Failure::new(
                        "scope_too_large",
                        "Traversal exceeds 100000 entries. Narrow root.",
                    ));
                }
                let entry =
                    entry.map_err(|error| Failure::new("discovery_failed", error.to_string()))?;
                if let Some(error) = entry.error() {
                    return Err(Failure::new("discovery_failed", error.to_string()));
                }
                if entry.file_type().is_some_and(|kind| kind.is_dir()) {
                    directories.push(entry.path().to_owned());
                    continue;
                }
                if !entry.file_type().is_some_and(|kind| kind.is_file()) {
                    continue;
                }
                let relative = entry
                    .path()
                    .strip_prefix(&root)
                    .map_err(|error| Failure::new("invalid_path", error.to_string()))?;
                let relative = relative.to_str().ok_or_else(|| {
                    Failure::new("unsupported_path", "A discovered path is not valid UTF-8")
                })?;
                let metadata = entry
                    .metadata()
                    .map_err(|error| Failure::new("discovery_failed", error.to_string()))?;
                walked.push(Entry {
                    path: entry.path().to_owned(),
                    relative: relative.to_owned(),
                    metadata,
                });
            }
            walked.sort_by(|first, second| first.relative.cmp(&second.relative));
            if let Some(guard) = InotifyGuard::new(&directories) {
                WALK_CACHE.with(|cache| {
                    let mut cache = cache.borrow_mut();
                    if cache.len() >= CACHE_ROOTS_MAX {
                        cache.clear();
                    }
                    cache.insert(
                        cache_key,
                        CachedWalk {
                            files: walked.clone(),
                            guard,
                        },
                    );
                });
            }
            walked
        }
    };
    let files: Vec<Entry> = all_files
        .into_iter()
        .filter(|entry| {
            (include.is_empty() || include.is_match(&entry.relative))
                && !exclude.is_match(&entry.relative)
        })
        .collect();
    let mut digest = Sha256::new();
    digest.update(b"pi-files-discovery\0");
    digest.update(root.as_os_str().as_encoded_bytes());
    digest.update(b"\0");
    digest.update(identity);
    digest.update(b"\0");
    digest.update(
        serde_json::to_vec(scope)
            .map_err(|error| Failure::new("invalid_request", error.to_string()))?,
    );
    digest.update(b"\0");
    for entry in &files {
        digest.update((entry.relative.len() as u64).to_le_bytes());
        digest.update(entry.relative.as_bytes());
        for value in [
            entry.metadata.dev(),
            entry.metadata.ino(),
            entry.metadata.len(),
            entry.metadata.mtime() as u64,
            entry.metadata.mtime_nsec() as u64,
            entry.metadata.ctime() as u64,
            entry.metadata.ctime_nsec() as u64,
        ] {
            digest.update(value.to_le_bytes());
        }
    }
    Ok(Inventory {
        root,
        files,
        fingerprint: format!("{:x}", digest.finalize()),
    })
}

fn cursor_parts<'a>(cursor: &'a str, fingerprint: &str, count: usize) -> Result<Vec<&'a str>> {
    if cursor.len() > 256 {
        return Err(Failure::new("invalid_cursor", "Cursor exceeds 256 bytes"));
    }
    let parts: Vec<_> = cursor.split(':').collect();
    if parts.len() != count {
        return Err(Failure::new("invalid_cursor", "Malformed cursor"));
    }
    if parts[0] != fingerprint {
        return Err(Failure::new(
            "stale_cursor",
            "Query, scope, or file inventory changed. Restart without cursor.",
        ));
    }
    Ok(parts)
}

fn cursor_number(value: &str) -> Result<usize> {
    value
        .parse::<usize>()
        .map_err(|error| Failure::new("invalid_cursor", error.to_string()))
}

fn fits(page: &impl Serialize) -> Result<bool> {
    // Reserve the response discriminator and bounded cursor/skip-counter growth.
    Ok(serde_json::to_vec(page)
        .map_err(|error| Failure::new("invalid_response", error.to_string()))?
        .len()
        + PAGE_ENVELOPE_BYTES
        <= OUTPUT_BYTES_MAX)
}

pub(crate) fn find(request: FindRequest) -> Result<FindPage> {
    validate(&request.query, request.limit)?;
    let identity = serde_json::to_vec(&("find", &request.query, &request.mode))
        .map_err(|error| Failure::new("invalid_request", error.to_string()))?;
    let query_glob = match request.mode {
        FindMode::Glob => Some(globs(std::slice::from_ref(&request.query))?),
        FindMode::Fuzzy => None,
    };
    let inventory = inventory(&request.scope, &identity)?;
    let names: Vec<_> = inventory
        .files
        .iter()
        .map(|entry| entry.relative.as_str())
        .collect();
    let candidates: Vec<(usize, u16)> = match &query_glob {
        Some(glob) => names
            .iter()
            .enumerate()
            .filter(|(_, name)| glob.is_match(name))
            .map(|(index, _)| (index, 0))
            .collect(),
        None => Matcher::new(
            request.query.as_str(),
            &Config::default()
                .casing(CaseMatching::Ignore)
                .unicode(UnicodeMatching::Always),
        )
        .match_list(&names)
        .into_iter()
        .map(|found| (found.index as usize, found.score))
        .collect(),
    };
    let query_lower = request.query.to_lowercase();
    let mut ranked: Vec<_> = candidates
        .into_iter()
        .map(|(index, score)| {
            let lower = inventory.files[index].relative.to_lowercase();
            let kind = if query_glob.is_some() {
                PathMatchKind::Glob
            } else if lower == query_lower {
                PathMatchKind::ExactPath
            } else if lower.rsplit('/').next() == Some(query_lower.as_str()) {
                PathMatchKind::ExactFilename
            } else if lower.split('/').any(|part| part == query_lower) {
                PathMatchKind::PathComponent
            } else {
                PathMatchKind::Fuzzy
            };
            (kind, Reverse(score), index)
        })
        .collect();
    ranked.sort_unstable();
    let start = match &request.cursor {
        Some(cursor) => cursor_number(cursor_parts(cursor, &inventory.fingerprint, 2)?[1])?,
        None => 0,
    };
    if start > ranked.len() {
        return Err(Failure::new(
            "invalid_cursor",
            "Cursor is past the result list",
        ));
    }
    let mut page = FindPage {
        root: inventory.root,
        matches: Vec::new(),
        next_cursor: None,
        complete: false,
    };
    for (position, &(kind, Reverse(score), index)) in ranked
        .iter()
        .enumerate()
        .skip(start)
        .take(request.limit as usize)
    {
        let next = format!("{}:{}", inventory.fingerprint, position + 1);
        page.next_cursor = Some(next);
        page.matches.push(FoundPath {
            path: inventory.files[index].path.clone(),
            score,
            match_kind: kind,
        });
        if !fits(&page)? {
            page.matches.pop();
            if page.matches.is_empty() {
                return Err(Failure::new(
                    "result_too_large",
                    "A path result exceeds the output budget",
                ));
            }
            page.next_cursor = Some(format!("{}:{position}", inventory.fingerprint));
            return Ok(page);
        }
    }
    if start + page.matches.len() == ranked.len() {
        page.next_cursor = None;
        page.complete = true;
    }
    Ok(page)
}

struct SearchPosition {
    file: usize,
    line: usize,
    skipped: Skipped,
}

impl SearchPosition {
    fn parse(cursor: Option<&str>, fingerprint: &str, file_count: usize) -> Result<Self> {
        let position = match cursor {
            Some(cursor) => {
                let parts = cursor_parts(cursor, fingerprint, 5)?;
                Self {
                    file: cursor_number(parts[1])?,
                    line: cursor_number(parts[2])?,
                    skipped: Skipped {
                        binary: cursor_number(parts[3])?
                            .try_into()
                            .map_err(|_| Failure::new("invalid_cursor", "Invalid skip count"))?,
                        oversized: cursor_number(parts[4])?
                            .try_into()
                            .map_err(|_| Failure::new("invalid_cursor", "Invalid skip count"))?,
                    },
                }
            }
            None => Self {
                file: 0,
                line: 0,
                skipped: Skipped::default(),
            },
        };
        let skipped = u64::from(position.skipped.binary) + u64::from(position.skipped.oversized);
        if position.file > file_count
            || (position.file == file_count && position.line != 0)
            || skipped > position.file as u64
        {
            return Err(Failure::new(
                "invalid_cursor",
                "Cursor is outside the inventory",
            ));
        }
        Ok(position)
    }
}

fn search_cursor(fingerprint: &str, file: usize, line: usize, skipped: &Skipped) -> String {
    format!(
        "{fingerprint}:{file}:{line}:{}:{}",
        skipped.binary, skipped.oversized
    )
}

fn binary_prefix(path: &Path) -> std::io::Result<bool> {
    let mut file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("Not a regular file"));
    }
    let mut prefix = [0; 8192];
    let count = file.read(&mut prefix)?;
    Ok(prefix[..count].contains(&0))
}

fn search_file_error(entry: &Entry, mut failure: Failure) -> Failure {
    failure.message = format!("{}: {}", entry.path.display(), failure.message);
    failure
}

pub(crate) fn search(request: SearchRequest) -> Result<SearchPage> {
    validate(&request.query, request.limit)?;
    if request.context > 5 {
        return Err(Failure::new("invalid_context", "context must be 0..5"));
    }
    let pattern = match request.mode {
        SearchMode::Literal => regex::escape(&request.query),
        SearchMode::Regex => request.query.clone(),
    };
    let matcher = RegexBuilder::new(&pattern)
        .case_insensitive(!request.case_sensitive)
        .multi_line(true)
        .crlf(true)
        .size_limit(1024 * 1024)
        .dfa_size_limit(2 * 1024 * 1024)
        .nest_limit(64)
        .build()
        .map_err(|error| Failure::new("invalid_regex", error.to_string()))?;
    let identity = serde_json::to_vec(&(
        "search",
        &request.query,
        &request.mode,
        request.case_sensitive,
        request.context,
    ))
    .map_err(|error| Failure::new("invalid_request", error.to_string()))?;
    let inventory = inventory(&request.scope, &identity)?;
    let position = SearchPosition::parse(
        request.cursor.as_deref(),
        &inventory.fingerprint,
        inventory.files.len(),
    )?;
    let mut page = SearchPage {
        root: inventory.root,
        matches: Vec::new(),
        skipped: position.skipped,
        next_cursor: None,
        complete: false,
    };
    let mut bytes = 0;
    for (file_index, entry) in inventory.files.iter().enumerate().skip(position.file) {
        let file_bytes = entry.metadata.len().min(crate::FILE_BYTES_MAX);
        if bytes + file_bytes > PAGE_FILES_BYTES_MAX {
            page.next_cursor = Some(search_cursor(
                &inventory.fingerprint,
                file_index,
                0,
                &page.skipped,
            ));
            return Ok(page);
        }
        bytes += file_bytes;
        match binary_prefix(&entry.path) {
            Ok(true) => {
                page.skipped.binary += 1;
                continue;
            }
            Ok(false) => {}
            Err(error) => return Err(search_file_error(entry, operational(error))),
        }
        if entry.metadata.len() > crate::FILE_BYTES_MAX {
            page.skipped.oversized += 1;
            continue;
        }
        let observed =
            match text_snapshot(&entry.path).map_err(|error| search_file_error(entry, error))? {
                Some(observed) => observed,
                None => {
                    page.skipped.binary += 1;
                    continue;
                }
            };
        if observed.path != entry.path || !same_file_state(&observed.metadata, &entry.metadata) {
            return Err(Failure::new(
                "stale_inventory",
                "A file changed while searching. Restart without cursor.",
            ));
        }
        let lines = crate::line_ranges(&observed.content);
        let start = if file_index == position.file {
            position.line
        } else {
            0
        };
        if start > lines.len() {
            return Err(Failure::new("invalid_cursor", "Cursor line is past EOF"));
        }
        for line_index in start..lines.len() {
            if !matcher.is_match(&observed.content[lines[line_index].clone()]) {
                continue;
            }
            let first = line_index.saturating_sub(request.context as usize);
            let end = (line_index + request.context as usize + 1).min(lines.len());
            let content = &observed.content[lines[first].start..lines[end - 1].end];
            if content.len() > OUTPUT_BYTES_MAX {
                return Err(Failure::new(
                    "result_too_large",
                    "A matching line/context exceeds 32 KiB. Reduce context or inspect that file separately.",
                ));
            }
            let (next_file, next_line) = if line_index + 1 == lines.len() {
                (file_index + 1, 0)
            } else {
                (file_index, line_index + 1)
            };
            page.next_cursor = Some(search_cursor(
                &inventory.fingerprint,
                next_file,
                next_line,
                &page.skipped,
            ));
            page.matches.push(ContentMatch {
                path: observed.path.clone(),
                revision: observed.revision.clone(),
                line: line_index as u32 + 1,
                start_line: first as u32 + 1,
                end_line: end as u32,
                content: content.to_owned(),
            });
            if !fits(&page)? {
                page.matches.pop();
                if page.matches.is_empty() {
                    return Err(Failure::new(
                        "result_too_large",
                        "A matching line/context exceeds the output budget. Reduce context or inspect that file separately.",
                    ));
                }
                page.next_cursor = Some(search_cursor(
                    &inventory.fingerprint,
                    file_index,
                    line_index,
                    &page.skipped,
                ));
                return Ok(page);
            }
            if page.matches.len() >= request.limit as usize {
                if next_file == inventory.files.len() {
                    page.next_cursor = None;
                    page.complete = page.skipped.oversized == 0;
                }
                return Ok(page);
            }
        }
    }
    page.next_cursor = None;
    page.complete = page.skipped.oversized == 0;
    Ok(page)
}

#[cfg(test)]
#[path = "discovery_tests.rs"]
mod tests;
