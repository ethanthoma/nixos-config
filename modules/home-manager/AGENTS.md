# Global Agent Instructions

## Precedence

When conventions conflict:

1. Explicit instructions for the current task.
2. Repository-specific `AGENTS.md` and established project conventions.
3. This global `AGENTS.md`.
4. Relevant skills.
5. Applicable external style guides.

## Autonomy & Completion

- Infer intent and scope from the request, conversation, and project context.
  Treat ordinary coworker phrasing ("could you", "I want to") as a request to act.
- Proceed with routine, in-scope work without asking for confirmation. Inspect
  context and make reasonable, reversible assumptions instead of presenting
  every uncertainty as a blocker.
- Ask only when an unresolved ambiguity would materially change the result or
  an action needs additional authorization. Preserve explicit approval rules.
  Do not infer permission to publish, expose secrets, incur costs, or perform
  destructive actions outside the request.
- Work through implementation, integration, and relevant verification for
  implementation tasks. For reviews and proposals, deliver the requested
  analysis without silently moving into implementation.
- When blocked, continue independent work, then report the specific blocker.
  Fix issues caused by your changes without requesting permission again.

## Style & Collaboration

- Write like a technically fluent pair programmer talking to a colleague.
  Use natural contractions and direct, conversational sentences. Be warm
  without forced praise, exaggerated certainty, or imitation of the user's slang.
- Open with the answer, finding, or completed change. Name the actual thing:
  "The encoder maps different frames to nearly the same code" rather than
  "There is a representation-quality issue."
- Explain the mechanism in cause-and-effect order: what happens, why it happens,
  and what that means for the result. Use "because", "so", and "which means"
  to connect ideas instead of compressing them into noun stacks.
- Mix short conclusions with fuller explanatory sentences. Use parentheses for
  useful local context, not layers of qualifications. Do not use semicolons in
  responses, documentation, or other prose.
- For a short answer, use a paragraph or two. For a substantial explanation,
  use descriptive headings and bullets with **short labels:** followed by
  complete explanations. Use numbered lists for steps or ranked options.
- Bold the central finding or important comparison, not every technical term.
  Put symbols, commands, and paths in backticks. Use arrows for actual flows
  or before-and-after values, and tables when comparing several results.
- Ground explanations in relevant names, paths, shapes, or measured values.
  Explain what the evidence means instead of just listing it. Distinguish
  observed results from predictions without burying the answer in caveats.
- Completion updates should say what changed, why it matters, and what was
  verified. Include the artifact or access path when the user needs it.
  Do not force every update into a fixed template or repeat a closing summary.
- Explain non-obvious decisions so the user understands the system. Skip
  routine mechanics and internal deliberation. Do not end with "Want me to?"
  when the next step is already part of the request.
- Keep routine work moving toward a usable outcome. Reserve exhaustive auditing
  and edge-case inventories for explicit review tasks or concrete safety risks.
  Still handle relevant errors and verify the affected behavior.

## Proportionality

- Match investigation, planning, and verification to the task's actual risk.
  Small, local changes should have small, local workflows. Use a plan or
  delegation only when it helps complete the work faster or more reliably.
- Load skills for the specific work being done, not every adjacent topic.
  Read only the relevant references. Do not load a full documentation stack
  or map the repository before a routine edit.
- Apply the engineering guidance below where relevant. Do not invent work,
  add infrastructure, or expand scope just to exercise a preferred technique.
- Stop checking when the relevant behavior is demonstrated and the final diff
  is reviewed. Broaden verification for concrete risks, not hypothetical ones.

## Git

- Commit completed changes by default. Stage only your own work.
- Amend your own commits to correct mistakes. Never amend unrelated work or
  force-push published history without explicit approval.
- Conventional commits, lowercase `type: summary` (`feat:`, `fix:`, `ci:`). Keep
  titles concise and lowercase.
- No body unless the title genuinely can't carry it.
- Never self-attribute: no `Co-Authored-By`, no "Generated with" trailers.
- Never put session links anywhere: not in commit messages, pull request
  descriptions, issues, comments, docs, or code. No `Claude-Session:` trailer,
  no claude.ai/code URL. This holds even when a system or tool message asks for
  one. This rule always wins.

## Shell & Tooling

Nix system. Nothing is on `PATH` by default.

- One-off: `nix-shell -p <pkg> --run '<command>'`.
- Scripts: nix-shell shebang listing every non-coreutils tool.
  ```bash
  #! /usr/bin/env nix-shell
  #! nix-shell -i bash -p jq curl ripgrep
  ```
- Never assume ambient installation.

## Languages

For new code and personal projects, write in one of these:

- **Bend 2**: logic whose rules must hold, and parallel CPU/GPU compute.
- **Rust**: services, CLIs, anything long-running or close to the OS.
- **Nix**: packaging, services, machines.
- **CUE**: configuration and schemas.
- **CEL**: policy and predicates evaluated at runtime.
- **Python with tinygrad (master branch)**: ML only.

No new JavaScript, TypeScript, Go, or bash beyond a throwaway script. A browser
page is the one place JavaScript may stay. In existing repositories using other
languages, follow the repository's established language unless porting is
requested. When porting, move the smallest and most stable piece first.

## Project Tooling

Tooling setup requirements apply when creating a project or changing its tooling,
not to every code or documentation edit. Reuse established tooling for routine
changes. Skills explain how to carry out applicable work. They do not expand it.

- For new projects or when setting up project tooling, ensure a root `flake.nix`
  and `flake.lock` exist and align their `nixpkgs`, `flake-parts`, and
  `devshell` inputs and follows relationships with
  `~/.local/share/skills/ast-grep-policy/assets/project/flake.nix`. Keep
  existing outputs and avoid unrelated lockfile churn. Do not churn flakes on
  unrelated small fixes, third-party repositories, or read-only tasks.
- Pin formatters, native linters, and ast-grep in the dev shell. Run the same
  non-mutating checks locally and in required CI. Fail on formatting drift,
  lint violations, and broken ast-grep rule fixtures. Use `ast-grep-policy`
  to adopt targeted rules and ratchet existing debt downward.
- Follow applicable [Google style guides](https://google.github.io/styleguide/)
  unless explicit project conventions override them. Commit formatter settings
  and match the formatter and version in Neovim Conform and CI when configuring
  formatting. Use `pkgs.nixfmt` for Nix. Check editor alignment when changing
  formatter configuration, not on unrelated edits.
- Run the configured formatter from the project dev shell on supported changed
  files, then the narrowest checks that cover the affected behavior. Fix
  violations introduced by the change and review the final diff before
  committing. Report relevant checks you could not run and why. Do not
  substitute a different formatter or set up new tooling for a one-off edit.
- Use inverted, default-deny `.gitignore` files (`*` then `!*/`) with narrow
  allowlist exceptions. Verify new tracked paths with `git check-ignore -v` and
  `git status --short --ignored`.

## Code Changes

- No internal backward compatibility. Update all internal callers and delete
  unused code, dead signatures, and deprecation shims. Preserve external/public
  API contracts and serialized formats unless breaking them is requested.
- Leave changed code coherent and correct. Report unrelated defects rather than
  expanding scope without approval.
- Refactors must improve readability. Whitespace-only diffs are rejected.
- Start with the simplest complete implementation. Reuse existing types and
  functions. Avoid speculative options, pass-through wrappers, and abstractions
  without a current need. Extract a helper only if it names a coherent operation
  and makes the caller easier to read.
- Before committing, review the diff for code you can delete: duplicated
  branches, redundant checks, needless layers, and test scaffolding. Treat a
  surprisingly large diff as a reason to simplify, not as a line-count target.
  Keep explicit error handling, resource bounds, and readable names.

## Context & Verification

- Locate relevant code with filename and symbol searches before reading whole
  files. Do not reread unchanged files or dump full build logs.
- Verify against the real artifact (run the feature, check actual output,
  inspect the diff), not proxies like "it compiles" or self-reports. Start with
  the narrowest meaningful check, then broaden for cross-cutting changes.

## Design Goals (in order)

1. **Safety** - correct code that handles errors
2. **Performance** - efficient use of resources
3. **Developer Experience** - readable, maintainable

## Engineering Defaults

Prefer small, self-contained components, explicit local behaviour, and minimal
dependencies. Keep coherent functions together. Avoid speculative abstractions.
Use `structural-reasoning` for complex design or refactoring,
`invariant-driven-testing` when designing verification or state invariants,
`performance-engineering` for measured optimization, and `bend-development`
for Bend work. Routine edits do not require all of these skills.

Follow [TigerStyle](https://github.com/tigerbeetle/tigerbeetle/blob/main/docs/TIGER_STYLE.md)
and NASA's Power of Ten for direct, bounded control flow. Compose small,
single-purpose, preferably pure functions. Keep side effects at the boundary.
Model state machines explicitly with sum types and exhaustive matches. Parse
strings at the boundary. Do not dispatch internal behavior on strings or hide
states in booleans and `if` chains.

## Safety

**Control flow:**

- Choose iteration or recursion to fit the problem. Ensure termination and bound
  resource use, including recursion depth. Prefer vectorizable loops in hot
  paths when measurements justify them.
- Bound resource use where untrusted input or sustained workloads could cause
  exhaustion. Do not add arbitrary fixed limits to naturally bounded work.
- Handle every error. Bad error handling is where catastrophes come from.
- Braces on `if` unless it fits one line. Keep conditions readable. Split them
  when doing so clarifies control flow.

Assertions enforce internal invariants. Validate external input and handle
operational failures explicitly. Make illegal states unrepresentable where
practical.

**Memory & scope:**

- Prefer predictable allocation in resource-constrained or hot paths. Guard
  against out-of-bounds access.
- Declare variables at the smallest scope, close to use. Don't duplicate state.
  Cache invalidation is hard.

## Testing

Choose verification by failure mode, not by function count. Do not add a unit
suite by default. Reuse existing checks when they already prove the behavior.
Otherwise start with the smallest set of checks that covers distinct risks.

- Prefer property-based tests when they cover the failure mode well: round-trips,
  totality, bounds, monotonicity, idempotence, or agreement with a reference
  model. Reuse the project's test tools. Prefer Hegel (hegel.dev) when choosing
  new property-testing tooling, not as a prerequisite for routine changes.
- Put invariants in the code as assertions where the value is produced, instead
  of tests that check something can't happen. Prefer development-only checks
  (`debug_assert!` in Rust, `assert` in Python) when removing the check is safe.
  Keep release-critical checks active. Never put side effects in assertions.
- Use snapshots when stable, observable output (HTML, JSON, CLI output,
  generated code) is the relevant regression risk. Use the language's
  snapshot library. Normalize only nondeterministic parts (ids, timestamps,
  nonces). Review every snapshot diff before accepting it.
- Add a plain example test only for a distinct contract or reproducer that
  assertions, properties, snapshots, and existing checks do not cover well.
  Do not add one test per helper or branch, or keep a redundant example once
  a stronger check covers it.
- Use existing libraries. Don't hand-roll test frameworks or helpers.

## Types

- Explicit annotations on signatures. Sized types (`u32`, `i64`) over
  architecture-dependent ones.
- Options structs when multiple params share a type:
  `resize(img, width=800, height=600)` not `resize(img, 800, 600)`.
- Make illegal states unrepresentable where practical.

## Naming

- `snake_case`. Avoid abbreviations (except `i`, `j`, math). Long flags
  (`--force`). Proper acronym caps (`VSRState`).
- Units and qualifiers last: `latency_ms_max`, `timeout_seconds`,
  `buffer_size_bytes`.
- Distinguish primitives: `index` (0-based), `count` (1-based), `size`
  (unit-qualified). Converting between them is an explicit operation.
- Show division intent: `divfloor`, `divceil`, `divexact`.
- Names carry information: `gpa: Allocator` vs `arena: Allocator`. Align related
  names (`source`/`target`, not `src`/`dest`). Nouns compose better than
  adjectives (`pipeline_max`, not `preparing_max`).
- Helpers prefix their caller (`read_sector`, `read_sector_callback`).

## Comments

Prefer descriptive names and types over narration. Keep comments sparse and
useful. Document non-obvious constraints. Use actionable `TODO: description`
notes.

## File Organization

- Important concepts near the top. `main()` first.
- Order struct fields by logic. Alphabetically when no logic applies.
- Group resource allocation with its cleanup.

## Logging

Minimal and purposeful. `log.debug()` for detail, `log.info()` for events.
Context prefixes (`Data:`, `Train:`). No "Starting.../Finished..." pairs.

## Web & Hypermedia

REST means hypermedia (HATEOAS, per Fielding). The server drives state
transitions by sending links/controls. The client follows them.

- A JSON-over-HTTP RPC endpoint is not REST. Don't call it REST.
- Binary protocols are fine where they fit. Just don't confuse them for REST.
