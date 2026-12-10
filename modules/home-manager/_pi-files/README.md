# Revision-aware Pi file tools

This extension replaces Pi's text `read`, `edit`, and `find` tools and adds
`search`. A separate `monitor` extension runs commands with readiness, failure,
and completion wakeups. Rust handles file operations, condition matching,
durable monitor records, and command supervision. The TypeScript adapters
register schemas, serialize file mutations with Pi's queue, deliver events to
the owning session, and keep structured data separate from model-facing display.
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

Each run starts one invocation. `yield_ms: 0` hands it off immediately with an
ID and `state: "starting"` or `"running"`. The default foreground grace is 1000
ms, configurable up to 10,000 ms. Completion or a condition transition ends the
grace early. Events included in the foreground result are consumed by that tool
call. Later events wake the agent without restarting the command. Do independent
work or end the turn instead of polling.

For a foreground service that prints readiness and health messages, declare the
messages to match:

```javascript
const server = await tools.monitor({
  operation: "run",
  command: "./server --foreground",
  yield_ms: 0,
  timeout_seconds: 3600,
  conditions: [
    { id: "listening", kind: "ready", pattern: "Listening on", stream: "stdout" },
    {
      id: "health",
      kind: "failure",
      pattern: "connection lost",
      reset: "connection restored",
      stream: "stderr",
    },
  ],
});
text(server);
```

Replace the command and patterns with your service's actual interface.
Conditions observe output, not HTTP or socket health. A failure condition
notifies the agent but does not stop or restart the process.

- A condition starts inactive. Its first match activates it and emits `ready` or
  `failure`. Repeated matches do not emit duplicates.
- An optional `reset` pattern deactivates it and rearms the original match. That
  transition emits `not_ready` or `recovered`. Without a reset, a condition is
  one-shot.
- Matching is case-sensitive and literal by default. Literal matching works
  across read boundaries and does not require a trailing newline. For each
  condition, transitions follow the order in which patterns finish, including
  overlapping matches.
- `mode: "regex"` matches complete lines or the final fragment at EOF. Regex
  conditions require lines no longer than 64 KiB. Patterns and resets use the
  same mode and stream. Each pattern is 1..1024 UTF-8 bytes without literal CR,
  LF, or NUL. Compilation size and nesting are bounded.
- `stream` defaults to `either`. Stdout and stderr have separate matching
  buffers, so fragments from different streams cannot form a false match. There
  are at most 16 conditions, with unique lowercase identifiers.
- Status reports each condition's last observed `active` flag. A flag is not a
  claim that a completed process is still healthy. Events are sequenced by
  supervisor observation, not a total ordering of concurrent streams.

Events arrive as `pi-monitor` follow-up messages. Pi starts a turn when idle or
queues delivery after the agent's current work. Events are batched within 24 KiB
and output is labelled as untrusted data. Each notification has a stable
`event_id`, formed from the job ID and event sequence.

The event journal survives reloads and restarts. Delivery receipts come from the
owning Pi session's committed messages. Foreground receipts count only after
their enclosing tool or codemode call succeeds, so a script that fails after
running a command does not silently consume its events. Undelivered events
replay when the original session resumes. Per-event receipts prevent a later
delivered event from hiding an earlier lost event. A crash at the delivery
boundary can still replay an event, so use its stable ID for idempotent handling
rather than assuming exactly-once external actions.

```javascript
text(await tools.monitor({ operation: "status" }));
text(await tools.monitor({ operation: "status", id: job.id }));
const log = await tools.monitor({ operation: "read", id: job.id, offset: 0 });
text(log);
const events = await tools.monitor({
  operation: "events",
  id: job.id,
  after_sequence: 0,
});
text(events);
// await tools.monitor({ operation: "cancel", id: job.id });
// await tools.monitor({ operation: "forget", id: job.id });
```

These operations are recovery and inspection tools, not a waiting loop. Status
lists default to eight jobs and return `next_offset`. Event pages default to
eight records and return `next_sequence`, `complete`, and `running`. Both accept
`limit` up to 16. Completion of an event page means it reached the currently
observed journal end, not that the process ended.

Log reads return at most 4096 raw bytes. Continue from `next_offset`. Offsets
are bytes, not line numbers. `eof` refers to the observed file size, which can
grow while `running` is true. `lossy` reports invalid UTF-8 or a window that
splits a character. `log_path` retains raw combined stdout/stderr. Ordering is
preserved within each stream, not guaranteed between streams. Snapshots include
a 1024-byte tail preview, byte offset, and loss/truncation flags. Condition
evidence is a 512-byte excerpt. Its `log_offset` is the combined-log size at
observation, not the match's exact byte position.

**Lifetimes and limits**

Jobs, IDs, logs, and event history live under
`${XDG_STATE_HOME:-~/.local/state}/pi-monitor`. Directories are private and
artifact files are mode 0600. `PI_MONITOR_STATE_DIR` overrides the root. A
kernel-backed lease permits one controller per owning session.

Reloading Pi, switching sessions, or quitting does not cancel running jobs.
Resume the original session to reattach and receive undelivered events. Other
sessions do not receive that session's notifications or gain ownership of its
IDs. A missing supervisor produces `interrupted` with `log_complete: false`.
Recovery never reruns the command or signals a saved numeric PID. Host reboot
also loses running processes and may lose the uncaptured or unsynced log tail.
If a tool error includes an ID, recover that invocation by ID instead of blindly
issuing another run.

There are eight supervised commands across sessions sharing a state root, 32
retained jobs per session, and 128 retained jobs across that root. These limits
are enforced across controller processes. Logs are capped at 8 MiB per job.
Exceeding that stops the command with `output_limit` and `log_complete: false`.
More than 256 condition transitions stops it with `event_limit`. An oversized
regex line stops it with `condition_input_limit`, rather than silently missing
matches. Journals are bounded to 1 MiB, encoded control requests to 64 KiB, and
tool responses to 32 KiB. Reduce page sizes if necessary.

The timeout defaults to 600 seconds and allows at most 86,400. Commands are
limited to 8192 UTF-8 bytes and run in the packaged Bash with inherited
environment and optional cwd. They have no interactive stdin or terminal.
Terminal states are `exited` (inspect `exit_code` and `signal`), `cancelled`,
`timed_out`, `output_limit`, `event_limit`, `condition_input_limit`,
`interrupted`, and `failed`. A controller-side storage failure reports
`unavailable` rather than claiming the process is still running.

Forget a completed job to delete its artifacts and free a record. For explicit
cleanup of old completed jobs across sessions:

```javascript
text(await tools.monitor({ operation: "prune", older_than_days: 7 }));
```

Age is measured from job creation. Pruning never removes an active supervisor's
job. Active controllers discard forgotten records when another session prunes
them. There is no automatic eviction of completed evidence.

The supervisor is isolated from Pi's terminal signals. Cancellation sends
SIGTERM to the command's process group, then SIGKILL after 500 ms if needed.
Descendants are stopped when their leader exits too. Keep services in the
foreground, for example `exec server`, rather than starting them with `&`. The
leader is not reaped until group signalling finishes, preventing PID reuse from
targeting an unrelated group. Cancellation cannot undo writes. Process groups
are not a sandbox. Escaped descendants and commands orphaned by the supervisor's
own death may require manual cleanup.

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
ownership, concurrency limits, cancellation, and explicit artifact cleanup. It
verifies readiness/failure/reset transitions, recovery after real reloads, and
recovery after an SDK host is killed with SIGKILL or exits normally. It also
kills a supervisor and checks interruption without command replay. Pi's built-in
faux provider verifies that a real busy agent turn receives a queued follow-up
after its current work. All provider responses are local and scripted, with no
network or paid model requests. Further checks cover failed codemode receipts,
undelivered wakeup replay, per-event acknowledgement after out-of-order
delivery, and deduplication across reloads. Rust monitor checks cover literal
matching against a byte-at-a-time reference across 35,952 combinations of
overlapping patterns, inputs, and chunk sizes, stream separation, regex EOF and
line limits, bounded event floods, durable terminal recovery, global
retention/slot limits, process-group cleanup, SIGTERM-resistant descendants,
timeout, exit status, private logs, and the exact output quota.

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
