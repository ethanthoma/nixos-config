# Revision-aware Pi file tools

This extension replaces Pi's text `read` and `edit` tools. File operations run
in Rust. The TypeScript adapter registers their schemas, serializes mutations
with Pi's file queue, and keeps structured data separate from model-facing
display. Pi's built-in image reader remains available through `read`.

## Use

Home Manager installs the binary and extension for both `pi` and
`pi-matterstate`. After activation, use `/reload` in existing Pi sessions.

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
verifies image attachments. It uses an in-memory session and makes no model
requests.

The bounded slice-reference test explores replacement and insertion coordinates
across empty, Unicode, CRLF, trailing-newline, and unterminated content. File
checks cover stale revisions, duplicate lines, invalid batches, symlink targets,
permission bits, hard links, lock conflicts, and no-clobber creation. Extended
attribute preservation is checked where the filesystem supports user attributes,
including the local host. Nix's build filesystem does not support setting them.
The stale-revision check was also disabled in an isolated source copy, which
made the stale-edit regression test fail as intended.

The check does not establish improved model edit success rates. Those require a
separate replay evaluation using the same tasks and models as the old tools.
