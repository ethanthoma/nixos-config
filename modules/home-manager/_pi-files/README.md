# Revision-aware Pi file tools

This extension replaces Pi's text `read`, `edit`, and `find` tools and adds
`search`. A separate `monitor` extension runs commands with completion-triggered
wakeups. Rust handles file operations and command supervision. The TypeScript
adapters register schemas, serialize file mutations with Pi's queue, deliver
completion events, and keep structured data separate from model-facing display.
Pi's built-in image reader remains available through `read`.

## Use

Home Manager installs the binary and extension for `pi`. After activation, use
`/reload` in existing Pi sessions.

### Monitor commands

```javascript
const job = await tools.monitor({
  operation: "run",
  command: "cargo test",
  yield_ms: 0,
  timeout_seconds: 600,
});
text(job);
```

`yield_ms: 0` hands off immediately. The default foreground grace period is 1000
ms, configurable up to 10,000 ms. Commands that finish within that period return
directly without a notification. Otherwise, `state: "running"` and an ID
identify the original command, which continues without restarting. Do
independent work or end the turn instead of polling.

Handed-off completions arrive as `monitor-completion` follow-up messages. Pi
starts a turn when idle or queues delivery after the agent's current work.
Nearby completions are batched within 24 KiB. Previews are bounded, explicitly
truncated, and treated as untrusted data. States are `exited` (inspect
`exit_code` and `signal`), `cancelled`, `timed_out`, `output_limit`, and
`failed`.

```javascript
text(await tools.monitor({ operation: "status" })); // List owned monitors.
text(await tools.monitor({ operation: "status", id: job.id }));
const log = await tools.monitor({ operation: "read", id: job.id, offset: 0 });
text(log); // Continue from log.next_offset if needed.
// await tools.monitor({ operation: "cancel", id: job.id });
// await tools.monitor({ operation: "forget", id: job.id });
```

Reads return at most 4096 raw bytes. Offsets are byte positions, not line
numbers. `eof` refers to the observed file size, which can grow while `running`
is true. `lossy` reports invalid UTF-8 or a window that splits a character.
`log_path` retains the raw combined stdout/stderr bytes. Ordering is preserved
within each stream, not guaranteed between streams. Completed results include a
1024-byte tail preview and its byte offset.

The session owns at most eight running commands and 32 retained records. Forget
a completed monitor to delete its log and free a record. Private logs are capped
at 8 MiB. Exceeding the cap stops the command and reports `output_limit` with
`log_complete: false`, not silent truncation. The timeout defaults to 600
seconds and allows at most 86,400. Commands are limited to 8192 UTF-8 bytes and
run in the packaged Bash with inherited environment and optional cwd. They have
no interactive stdin or terminal.

The supervisor is isolated from Pi's terminal signals. Cancellation sends
SIGTERM to the command's process group, then SIGKILL after 500 ms if needed.
Descendants are stopped when their leader exits too. Keep services in the
foreground, for example `exec server`, rather than starting them with `&`. The
leader is not reaped until group signalling finishes, preventing pid reuse from
targeting an unrelated group. Losing the supervisor's control pipe also cancels
the command.

Normal shutdown, reload, and session replacement cancel owned commands, suppress
wakeups, and remove the private log directory. IDs and logs do not survive these
operations. A crash can leave a private temporary directory. Cancellation cannot
undo writes, and process groups cannot contain descendants that deliberately
escape them or become privileged and refuse the supervisor's signals. This
version monitors completion, not server readiness or watch-mode output
transitions.

### Find files and search content

Use fuzzy filename discovery or explicit glob matching:

```javascript
const files = await tools.find({ query: "main.rs", root: "src" });
if (files.kind !== "found") throw Error(files.message);
text(files.matches);

const rust_files = await tools.find({ query: "**/*.rs", mode: "glob" });
text(rust_files);
```

Fuzzy matching is case-insensitive and requires the query's characters in order.
Exact paths and filenames rank before path components and other fuzzy matches.
The remaining order uses the matcher score, then the relative path. Glob mode
orders paths lexically. Filename results have no content revision.

Content search is literal and case-sensitive by default. Use `mode: "regex"` or
`case_sensitive: false` explicitly when needed:

```javascript
const result = await tools.search({
  query: "#Thing: {",
  include: ["*.rs"],
  context: 2,
});
if (result.kind !== "searched") throw Error(result.message);
text(result.matches);
text({ complete: result.complete, next_cursor: result.next_cursor, skipped: result.skipped });
```

Each match contains a canonical `path`, a freshly validated `revision`, the
matching `line`, and exact `content` covering `start_line` through `end_line`.
Those bounds include any requested context. Revisions use the same contract as
`read`, so they can be passed directly to `edit`. Use the matching `line` for a
single-line edit or the context bounds when replacing the entire returned block.
CRLF and missing final newlines are preserved. Empty matches succeed.

Both tools default `root` to cwd and accept root-relative `include` and
`exclude` glob lists. Includes are ORed, then excludes remove matches. `*.rs`
also matches nested paths. Traversal honors `.gitignore`, `.ignore`, and
repository excludes, but not the user's global Git ignore file. Hidden files
require `hidden: true`. Discovered symlinks are not followed, and `.git` is
always excluded. An explicit root is canonicalized and must be a directory.
Searches are line-oriented and only cover regular, NUL-free UTF-8 text.

Follow `next_cursor` with the same query, scope, mode, case sensitivity, and
context until it is null. `limit` may change between pages. Cursors are bound to
the canonical root, query options, sorted file inventory, and file identities,
sizes, and modification/change timestamps. A changed inventory produces
`stale_cursor` rather than silently continuing at a different position. Restart
without the cursor in that case.

`complete` means all results have been returned and no oversized candidates were
skipped. A page can be empty and still have `next_cursor`. Search reports
cumulative `skipped.binary` and `skipped.oversized` counts. Binary files are
outside its text-only scope. Oversized candidates leave `complete: false` even
at the end, when `next_cursor` is null. Unreadable files and traversal errors
fail explicitly rather than becoming successful empty matches. Narrow the scope
to exclude files that cannot be searched.

Filename matching uses [Frizbee](https://github.com/dmtrKovalenko/frizbee), the
matcher used by [fff](https://github.com/dmtrKovalenko/fff.nvim). Traversal,
globs, and regular expressions use ripgrep's `ignore`, `globset`, and `regex`
libraries. Each call scans its scope afresh. The full fff SDK expects a
long-lived index and watchers, so this version does not add it, a persistent
service, or frecency tracking. Search revisions are checked against the observed
file identity and bytes, not issued from an index. The inventory is not an
atomic snapshot of the whole directory tree, and edits still reject a file that
changed after search.

### Read and edit files

A windowed read returns exact whole lines, a path-bound SHA-256 revision, and a
continuation position:

```javascript
const result = await tools.read({ path: "src/main.rs", offset: 1, limit: 200 });
if (result.kind !== "read") throw Error(result.message);
text({ revision: result.revision, content: result.content, next_line: result.next_line });
```

For parsing, explicitly request a complete file. Complete reads either return
all the bytes or a typed error, never a truncated document:

```javascript
const result = await tools.read({ path: "config.json", mode: "complete" });
if (result.kind !== "read" || !result.complete) throw Error("Complete read failed");
text(JSON.parse(result.content));
```

Edit against that revision, using original 1-based inclusive line coordinates:

```json
{
  "operation": "edit",
  "path": "src/main.rs",
  "revision": "sha256:<revision from read>",
  "changes": [
    {
      "operation": "replace",
      "start_line": 12,
      "end_line": 14,
      "content": "    replacement();\n"
    }
  ]
}
```

Replacement content is literal, including its line endings. Empty replacement
content deletes the selected lines. `insert_before` accepts a line and content.
Use `total_lines + 1` to append. No newline is implicitly inserted at EOF.

Use `operation: "create"` with a path and content to create a file. Its parent
must exist. Creation never overwrites a file, directory, or symlink. Existing
files are edited through revisions, not replaced through create.

Success returns the new revision and a bounded unified diff. Error results have
`kind: "error"`, an error code, and a message. Stale-revision errors include the
current revision, but the agent should read again before retrying. Codemode
receives these structured error values, not an exception from a file-operation
failure. Adapter failures and cancellations still reject.

## Bounds and guarantees

- Text snapshots and resulting files are limited to 16 MiB. Only regular,
  NUL-free UTF-8 files are supported.
- Discovery visits at most 100,000 entries per call. Narrow `root` after
  `scope_too_large`. Both discovery tools default to 20 results and allow at
  most 100 per page. Serialized pages stay within 32 KiB. Search pages also have
  a 128 MiB candidate-scan budget, with each candidate charged at most 16 MiB,
  and may return a continuation before filling the result limit. Binary
  candidates are detected from a bounded prefix before snapshotting.
- Queries are limited to 1024 UTF-8 bytes without newlines or NUL. Glob filter
  lists allow at most 32 patterns each. Regex compilation has size and nesting
  limits. Search context is at most five lines on either side. A matching
  line/context that cannot fit produces `result_too_large`, not partial source
  content. Reduce context or inspect that file separately.
- Read content is limited to 32 KiB. Window reads contain at most 1000 complete
  lines and default to 200. A line that cannot fit produces `line_too_large`
  instead of returning a partial line. `next_line` is null at EOF. `complete`
  means the returned content covers the entire file, not merely the requested
  range.
- Display headers, line numbers, and continuation notes never enter structured
  `content`. Complete reads display unnumbered content. Images return the same
  image-block shape codemode supports.
- Revisions cover the canonical path and exact bytes. Untouched bytes, CRLF, and
  a missing final newline are preserved. New content is not normalized.
- Every edit is validated before writing. Conflicting ranges and insertions at
  the same start boundary are rejected. All operations address the original
  snapshot, regardless of their order in the request.
- Updates use a synced same-directory temporary file and atomic rename.
  Ownership, permission bits, and extended attributes are copied before
  publication. If metadata cannot be copied, the edit fails without replacing
  the original. Hard-linked files are refused because replacement would break
  their aliases. Symlinks resolve to their targets, and the symlink itself is
  retained.
- Pi's mutation queue serializes this extension with built-in file mutations in
  the same Pi process. Advisory file locks also reject overlapping cooperating
  edits across processes. Content and file identity are rechecked immediately
  before publication.
- This is not a filesystem compare-and-swap against arbitrary external writers.
  An editor that ignores advisory locks can still write between the final check
  and rename. Atomic replacement changes the inode. This version does not
  provide multi-file atomicity or crash-durable directory publication.
- Cancellation does not roll back an edit already published. If cancellation
  races with publication, read the file to determine the result before retrying.
- `write` remains available for binary and generated artifacts. The extension's
  prompt guidance directs existing text changes through `edit`. This is not a
  sandbox or a prohibition on shell writes.

## Verify

From the NixOS configuration repository:

```console
nix develop --command check-pi-files
nix build .#pi-files --no-link
```

The same commands run in CI. The check includes Rust formatting, Clippy,
behavioral tests, Biome, TypeScript type checking, structural lint fixtures, and
an offline Pi SDK test. The SDK test loads the real extension, exercises
codemode structured results, checks error propagation and pagination, and
verifies image attachments. It also exercises structured filename/content search
through codemode, ignored files, literal braces, pagination, search-to-edit
revisions, stale cursors, and the filename call renderer at narrow and wide
terminal widths. The monitor SDK test checks single execution, foreground and
background delivery, codemode results, byte-cursor logs, binary decoding,
ownership, concurrency limits, cancellation, and shutdown cleanup. It captures
wakeup requests at Pi's runtime boundary, including follow-up delivery and turn
triggering, without making model requests. Rust monitor tests cover group
cleanup, SIGTERM-resistant descendants, timeout, exit status, private log
permissions, and the exact output quota.

The bounded slice-reference test explores replacement and insertion coordinates
across empty, Unicode, CRLF, trailing-newline, and unterminated content. File
checks cover stale revisions, duplicate lines, invalid batches, symlink targets,
permission bits, hard links, lock conflicts, and no-clobber creation. Extended
attribute preservation is checked where the filesystem supports user attributes,
including the local host. Nix's build filesystem does not support setting them.
The stale-revision check was also disabled in an isolated source copy, which
made the stale-edit regression test fail as intended.

Discovery checks compare paginated matches with a single-page reference and
cover exact filename ranking, Unicode, globs, hidden files, ignored paths,
symlink exclusion, literal/regex semantics, context bytes, missing matches,
permission errors, oversized candidates, output bounds, and cursor invalidation
after an edit.

The check does not establish improved model edit success rates. Those require a
separate replay evaluation using the same tasks and models as the old tools.
