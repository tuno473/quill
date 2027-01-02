# Quill AI-first contract

This document is normative for the agent-facing surfaces of Quill 0.1.0:
CLI exit codes and JSON schemas, diagnostics, the read-only MCP server, the
bundled skill files, confinement invariants and agent evaluation evidence.
Language semantics are normative in `LANGUAGE_REFERENCE.md`; the short agent
workflow is `skills/quill/SKILL.md`.

## 1. Stability rule

Everything below is versioned and additive.

- Add fields, tools, methods or diagnostics; never remove or rename existing
  ones, never repurpose a field's type or meaning, and never reuse a schema
  string for a different shape.
- Diagnostic codes are stable. New codes may be added; existing codes keep
  their meaning.
- Consumers must ignore fields they do not understand. Producers must update
  this document and the contract tests in the same change that alters a
  documented surface.
- Existing commands keep `--json` NDJSON diagnostics on stdout, one object per
  line.

## 2. Exit codes

Every command uses:

| Code | Meaning |
|---|---|
| `0` | success (for `quill run`, the program's own zero exit) |
| `1` | diagnostics, check failure or operation failure |
| `2` | usage error (unknown command, unknown flag/reference, missing argument, no source file, MCP argument) |

`quill mcp` exits 0 on EOF and 2 when given any argument.

## 3. Diagnostics

The diagnostic object, identical in NDJSON and in report `diagnostics` arrays:

```json
{"code":"E135","severity":"error","file":"src/main.quill","line":12,"col":9,"message":"...","hint":"..."}
```

- `code`: stable string (`E...` error, `W...` warning).
- `severity`: `"error"` or `"warning"`.
- `file`: project-relative path.
- `line`, `col`: 1-based positions; columns count characters.
- `message`: human-readable text.
- `hint`: optional recovery suggestion. `quill verify --json` includes an
  optional `hint` on lint warnings `W001` and `W003`.

`--json` diagnostics are printed to stdout (one object per line); human
diagnostics go to stderr. `quill test --json` prints a single JSON object when
a run starts (see §4.5).

## 4. CLI surfaces

### 4.1 `quill context [file] [--json]`

With `--json`, one compact JSON object, schema `quill-context/1`; without
`--json`, a short human-readable summary. Paths are project-relative and
deterministic; missing `tests`/`examples` directories yield empty arrays.

```text
{"schema":"quill-context/1","ok":true,
 "project":{"name":"...","version":"...","root":".","entry":"src/main.quill"},
 "counts":{"modules":N,"functions":N,"structs":N,"enums":N,"tests":N},
 "modules":[{"module":"::","file":"src/main.quill","lines":N,
   "imports":[{"path":"...","alias":"..."}],
   "functions":[{"name":"...","line":N,"export":true,"params":[{"name":"...","type":"..."}],"ret":"...","requires":N,"ensures":N,"has_body":true}],
   "structs":[{"name":"...","line":N,"fields":[{"name":"...","type":"..."}]}],
   "enums":[{"name":"...","line":N,"variants":["..."]}]}],
 "tests":["tests/basic_test.quill"],
 "examples":["examples/hello.quill"],
 "commands":{"check":"quill check --json [file]","verify":"quill verify --json [file]","test":"quill test","format":"quill fmt --check [file]","symbols":"quill symbols [file]","ast":"quill ast [file]","mcp":"quill mcp"}}
```

- `project`: manifest name/version, root `"."`, entry path.
- `counts`: project totals for modules, functions, structs, enums and tests;
  `tests` is the number of `.quill` files found recursively under `tests/`.
- `modules`: one entry per loaded module; root module is `"::"`. A function
  has name, declaration line, export flag, params (name/type), return type,
  counts of `requires`/`ensures` contract clauses, and `has_body`. A struct has
  name, line and fields (name/type). An enum has name, line and variant names.
- `commands`: fixed canonical command strings.

With `--json`, on load or parse failure print one `quill-diagnostics/1` object
and exit 1:

```json
{"schema":"quill-diagnostics/1","command":"context","ok":false,"entry":"src/main.quill","errors":1,"warnings":0,"diagnostics":[{"code":"E020","severity":"error","file":"src/main.quill","line":1,"col":1,"message":"cannot find module 'helper'","hint":"expected <name>.quill next to the importing file or in src/"}]}
```

### 4.2 `quill symbols [file]`

Emits `quill-symbols/1` with its existing shape. File paths are
project-relative. Exit 1 on load/parse error.

### 4.3 `quill ast [file] [--full]`

Unchanged: the compact AST without `--full`, and `quill-ast/1` with spans and
bodies with `--full`. Syntax only; imports are not loaded.

### 4.4 `quill fmt [file] --check [--json]`

`--check` never writes; it exits 0 if the file is formatted and 1 if changes
would be needed. `--json` prints:

```text
{"schema":"quill-fmt/1","file":"src/main.quill","changed":bool,"written":bool}
```

`changed` is true when formatting would alter the file. `written` is true
only when the file was actually rewritten; it is always false with `--check`.
Without `--check` and `--json`, human mode prints `formatted <file>` when the
file changed and `ok <file>` when it was already formatted.
Only `.quill` files are formatted and one file per invocation. Source is parsed before formatting; a parse
failure exits 1 and, with `--json`, emits NDJSON diagnostics. Exit 1 on
read/parse/format/write failure, 2 on usage. Scope: leading indentation and
blank-line normalization, plus collapsing runs of spaces/tabs outside string
literals and comments; it does not split or join lines, so single-line/minified
input may be reported unchanged.

### 4.5 `quill test [file|dir] [--json]`

When tests are found, `--json` prints a single valid JSON object on stdout (no
mixed lines). When no tests are found and `--json` is passed, it still prints
a `quill-test/1` object with one `fail` row (`tests: 0`) whose `message` names
the missing target or empty directory, and exits 2; without `--json` it prints
an error to stderr and exits 2:

```text
{"schema":"quill-test/1","passed":N,"failed":N,"skipped":N,
 "tests":N,
 "results":[{"file":"tests/basic_test.quill","status":"pass","tests":N,"message":"..."}]}
```

- Old top-level keys `passed`, `failed`, `skipped` are preserved alongside
  `schema` and `results`; they count files by status (each pass/fail/skip row
  adds one), not individual test functions.
- Top-level `tests` is additive and counts parsed `test_*` functions across
  pass/fail rows (0 for skip/unreadable rows).
- `results[]`: relative `file`, `status` `pass|fail|skip`, `tests` (parsed
  count of `test_*` functions for pass/fail rows; 0 for skip and unreadable
  rows), optional `message` for fail/skip.
- Without a target, an empty `tests/` directory falls back to `src/main.quill`
  when it exists: a file with `main` runs as a program, otherwise its `test_*`
  functions run through the harness.
- Test files build against the project root, so `import lib;` resolves
  `src/lib.quill` (and modules beside the test file) exactly as `quill check`
  does on the same file.
- Exit 0 when nothing failed, 1 when a test failed, 2 when no tests are found
  or usage is invalid.

### 4.6 Help

`quill help [command]` and `quill <command> --help` print focused per-command
help and exit 0. An unknown command exits 2. `quill help` with no command
prints global help and exits 0.

### 4.7 `quill new <name>`

Creates the project skeleton and additionally writes an `AGENTS.md` in the new
project containing the basic agent loop: `quill help`, `quill check --json`,
`quill verify --json`, `quill test`, `quill fmt --check`, `quill skills`, the
exit codes, and that `.quill/` is ignored. The project `.gitignore` contains
`.quill/`.

### 4.8 `quill skills`

File forms: `quill skills` or `quill skills main` (main skill; `SKILL.md` is
also accepted), `quill skills list`, and `quill skills <reference>`.
References accept `cli`, `mcp`, `errors`,
`testing`, `projects`, `language`, plus the forms `references/<name>.md` and
`<name>.md`. Unknown references and unknown flags exit 2.

`--json` prints schema `quill-skills/1`:

```text
{"schema":"quill-skills/1","ok":true,"skill":"quill","reference":"main","path":"SKILL.md",
 "references":[{"name":"cli","path":"references/cli.md","description":"..."}],
 "content":"..."}
```

- Default/main form: `reference:"main"`, `path:"SKILL.md"`, with `content`.
- Reference form: `reference` is the reference name, `path` is
  `references/<name>.md`, and `content` is present.
- List form: `reference:"list"`, `path:"SKILL.md"`, and omits `content`.
- `references[]` entries have `name`, `path`, `description`.
- On an unknown flag, unknown reference, or extra positional argument,
  `--json` prints `{"schema":"quill-skills/1","ok":false,"error":"..."}` on
  stdout and exits 2; without `--json` the error goes to stderr.

Skill content is embedded in the binary at build time from the repository
files `skills/quill/SKILL.md` and `skills/quill/references/*.md`, plus
`docs/LANGUAGE_REFERENCE.md` for the `language` reference (reported as
`references/language.md`); those files are the single source of truth.

### 4.9 `quill lsp`

`quill lsp` serves the Language Server Protocol over Content-Length stdio
framing and exits 0 on clean shutdown or 1 on protocol/IO error. Initialize
takes the workspace root from `rootUri`, then `workspaceFolders[0].uri`, then
`rootPath`; only canonical `file://` URIs inside that root are accepted (no
other schemes/hosts, NUL, or traversal). When a client omits all three, the
workspace anchors once at the directory of the first accepted document and
later documents outside it are rejected.
Advertised capabilities are full-document sync (`textDocumentSync:1`), live
diagnostics, hover, completion, definition, references, document symbols and
workspace symbols (`workspaceSymbolProvider:true`).

- Buffers are overlaid by canonical path; on `didClose` the overlay is
  dropped or restored from another open URI for the same canonical file.
  Navigation, completed imports and workspace symbols use the overlay;
  navigation falls back to the on-disk module only inside the workspace.
- Hover covers keywords and declared functions; definition/references use a
  lexical scan over the raw modules (before monomorphization/closure
  conversion) and the overlay; document symbols list functions with
  declaration ranges.
- Completion is position-aware: after `.` it resolves struct fields and impl
  methods from parameters, locals, field/method chains and `self`, plus
  builtin value methods and builtin module functions (`os`/`cli`, `fs`, `json`,
  `math`, `time`, `thread`, `net`); after `import ` it offers workspace-relative
  module names for workspace `.quill` files (with quoted `textEdit` insertions);
  qualified imported modules resolve quoted `"<path>"` imports
  inside the workspace (including unsaved overlays). Contextual results are
  prefix-filtered, deduplicated and deterministic; other positions keep the
  keyword/type/top-level fallback.
- `workspace/symbol` scans open documents and workspace `.quill` files
  (bounded files, symlinks and special files skipped, confined to the
  workspace root), filters declaration names case-insensitively and returns
  deterministic `SymbolInformation` entries for functions, structs and enums.
- Positions and diagnostic/lint ranges are UTF-16 code units, as LSP
  defaults require; non-BMP characters shift columns by two units.

## 5. MCP server (`quill mcp`)

### 5.1 Transport and workspace

- `quill mcp` takes no arguments; any argument exits 2, except `--help`/`-h`
  which the CLI help dispatcher handles with exit 0. On EOF it exits 0.
- Newline-delimited JSON-RPC 2.0 on stdio: one JSON object per line. Tool
  calls are processed sequentially.
- Relative paths resolve against the workspace root: the nearest ancestor of
  the startup directory containing `quill.toml`, or the startup directory if
  none is found.
- All tool paths are confined to the workspace. Absolute paths, `..` traversal
  and symlink escapes are rejected. On Linux each source/import/target path is
  opened once with `O_NOFOLLOW|O_NONBLOCK|O_CLOEXEC`, checked with `fstat`
  (regular file, `nlink == 1`, size cap) and resolved through
  `/proc/self/fd/<fd>`; other Unix/Windows targets keep the path pre-checks
  plus `fstat`/`canonicalize` and therefore retain a narrow TOCTOU window.
- The server performs no writes, spawns no subprocesses and uses no network.

### 5.2 Methods

| Method | Result |
|---|---|
| `initialize` | negotiates `protocolVersion`; returns `capabilities:{"tools":{}}`, `serverInfo:{"name":"quill","version":"0.1.0"}` and `instructions` |
| `server/discover` | server discovery metadata |
| `ping` | health check |
| `tools/list` | tools, annotations and input schemas |
| `tools/call` | one tool invocation |

Protocol versions, negotiated across `["2026-07-28","2025-11-25",
"2025-06-18","2025-03-26","2024-11-05"]`; fallback is `"2025-11-25"`.
Notifications (no `id`) are ignored. Every successful JSON-RPC `result` object
carries `"resultType":"complete"` and:

```json
"_meta":{"io.modelcontextprotocol/serverInfo":{"name":"quill","version":"0.1.0"}}
```

JSON-RPC errors: `-32700` parse, `-32600` invalid request, `-32601` method not
found, `-32602` invalid params (including an unknown tool name), `-32603`
internal.

### 5.3 Limits

- Incoming line: 4 MiB. An oversized line returns `-32600`; the server keeps
  serving.
- Serialized report: 1 MiB. An oversized report becomes the tool-level error
  `"output-too-large"`.
- No concurrency; calls are sequential.

### 5.4 Tools

All tools have annotations `readOnlyHint:true` and `openWorldHint:false`, and
input schemas with `additionalProperties:false`. `file` defaults to
`src/main.quill` and is confined as in §5.1.

| Tool | Input | Report |
|---|---|---|
| `quill_context` | `{file?}` | `quill-context/1`; on load/parse failure `quill-diagnostics/1`, `command:"context"` |
| `quill_check` | `{file?}` | `quill-diagnostics/1`, `command:"check"` |
| `quill_verify` | `{file?}` | `quill-diagnostics/1`, `command:"verify"` |
| `quill_symbols` | `{file?}` | `quill-symbols/1`; on load/parse failure `quill-diagnostics/1`, `command:"symbols"` |
| `quill_ast` | `{file?, full?:boolean}` | `{"schema":"quill-ast/1","entry":"...","full":bool,"ast":{...}}`; on load/parse failure `quill-diagnostics/1`, `command:"ast"` |
| `quill_format` | `{file?}` | `{"schema":"quill-fmt/1","file":"...","changed":bool,"written":false,"formatted":"..."}`; on load/parse failure `quill-diagnostics/1`, `command:"format"` |
| `quill_skills` | `{reference?}` enum `cli`,`mcp`,`errors`,`testing`,`projects`,`language` | `quill-skills/1`, same as `quill skills --json` |
| `quill_dependencies` | `{file?}` | `quill-dependencies/1`; on load/parse failure `quill-diagnostics/1`, `command:"dependencies"` |
| `quill_impact` | `{file?, symbol?:string}` | `quill-impact/1`; on load/parse failure `quill-diagnostics/1`, `command:"impact"`; an undeclared `symbol` is a tool-level error (`exitCode:null`) |

- `quill_check`/`quill_verify` report:

  ```text
  {"schema":"quill-diagnostics/1","command":"check"|"verify","ok":bool,"entry":"...","errors":N,"warnings":N,"diagnostics":[...]}
  ```

  `warnings` is 0 for check; verify includes lint warnings W001-W003. `ok` is
  true when `errors == 0`, even if warnings exist.
- `quill_context`, `quill_symbols`, `quill_ast`, `quill_dependencies` and
  `quill_impact` return the same `quill-diagnostics/1` shape with `command`
  set to the tool's operation (`"context"`, `"symbols"`, `"ast"`,
  `"dependencies"`, `"impact"`) when loading or parsing fails.
- `quill_format` read failures are operation failures: `exitCode:1` with
  `stderr` and `isError:true`, with no report.
- `quill_format` never writes: `written` is always `false`; `formatted`
  carries the formatted source.
- `quill_context` returns the context object of §4.1.
- `quill_dependencies` returns:

  ```text
  {"schema":"quill-dependencies/1","entry":"src/main.quill",
   "modules":[{"file":"...","module":"::"|name,"imports":[...],"dependents":[...],
               "functions":N,"structs":N,"enums":N,"exports":N}],
   "edges":[{"from":"...","to":"..."}],"cycles":[["..."]],"cyclesTruncated":bool}
  ```

  `modules` is sorted by workspace-relative `file`; `imports` (resolved
  workspace-relative targets) and `dependents` are sorted and unique, with
  builtin modules excluded and only loaded workspace modules listed. `edges`
  is sorted and deduplicated; each `cycles` entry is an elementary cycle in
  directed order rotated to its lexicographically smallest path, sorted and
  deduplicated. Cycle enumeration is bounded (at most 64 cycles and a fixed
  traversal budget); `cyclesTruncated` is true when the cap stopped it.
- `quill_impact` loads the project graph from the entry (default
  `src/main.quill`) and analyses `file` (default: the entry) as the changed
  file; if the changed file is not reachable from the entry its own graph is
  included, and if the default entry does not exist the changed file is the
  graph root. It returns:

  ```text
  {"schema":"quill-impact/1","entry":"...","changed":"...",
   "affected_modules":[...],
   "affected_symbols":[{"name":"...","kind":"function"|"struct"|"enum","line":N,"col":N}],
   "symbol":{"name":"...","kind":"...","line":N,"col":N},
   "symbolImpact":"conservative-name-match",
   "references":[{"file":"...","line":N,"col":N}]}
  ```

  `affected_modules` is the sorted reverse-transitive dependency closure of
  `changed` (modules that directly or transitively import it), excluding
  `changed` itself. `affected_symbols` lists declarations in `changed` in
  source order. `symbol`, `symbolImpact` and `references` are present only
  when `symbol` is supplied and declared in `changed`; `references` is a
  conservative textual identifier-boundary scan of the affected modules'
  current source, not a typechecked reference set.

### 5.5 Tool call results

```text
{"content":[{"type":"text","text":"<compact JSON of structuredContent>"}],
 "structuredContent":{"exitCode":0|1|null,"report":{...}|"stderr":"...","truncated"?:...},
 "isError":exitCode !== 0}
```

- `content[0].text` is the compact JSON of `structuredContent`.
- `structuredContent` carries `exitCode` (`0`, `1` or `null`) and either
  `report` or `stderr`; it may carry an optional `truncated` field.
- Success: `exitCode:0` plus `report`; `isError:false`.
- Diagnostics failure: `exitCode:1` plus `report`; `isError:true`.
- Invalid arguments or an unknown tool argument: tool-level error result
  `{"exitCode":null,"stderr":"..."}`; `isError:true`. An unknown tool name is
  a JSON-RPC `-32602` error.
- An impact `symbol` that is not declared in the changed file is a tool-level
  error result with `exitCode:null`, `stderr` and `isError:true`.
- `isError` is always `exitCode !== 0`.

### 5.6 Read-only boundary

Mutating and executing commands (`fmt` write, `build`, `run`, `test`, `new`,
`clean`) stay CLI-only and are never exposed via MCP. Adding an MCP tool that
writes, executes or reaches the network is a breaking contract change and is
forbidden in this phase.

### 5.7 Load memoization

The server process keeps a bounded in-memory cache of at most 8 successful
program loads, keyed by workspace and entry. A cached load is reused only
after re-reading the entry and every previously loaded workspace module
through the confined single-open reads and confirming exact source text and
resolved import targets are unchanged; any edit, removal or new shadowing
candidate invalidates the entry. Failed loads are never cached. Cached and
uncached calls return identical reports, and paths remain workspace-relative.

## 6. Security and confinement invariants

- MCP: every tool path is resolved against the workspace root and must remain
  inside the canonical workspace; reject absolute paths, `..` components and
  symlink escapes before reading. Reject invalid/malformed arguments at the
  tool boundary. Enforce the 4 MiB line and 1 MiB report limits.
- Compiler: imports must resolve inside the canonical project root (`E020`);
  missing modules (`E020`), duplicate module identities (`E021`) and lexical
  path escapes are errors. A direct symlinked source/test/build target, or any
  symlinked path component inside the owning project root (or the working
  directory when no `quill.toml` anchors it), is rejected by
  `source_path_unsafe`, `fmt_target_unsafe` and `build_root_unsafe`. On Linux
  reads use one no-follow/non-blocking descriptor plus `fstat` (regular,
  `nlink == 1`, size cap) and `/proc/self/fd` realpath validation; non-Linux
  targets retain documented path pre-check TOCTOU windows.
- `fmt` reads through that single-open helper, validates syntax before
  writing, and rewrites through an exclusive sibling temp file plus atomic
  rename, preserving the existing mode bits and rejecting symlink, hardlink,
  FIFO or oversized targets.
- The user object cache is private (`0700` directories, `0600` files), reads
  entries through one no-follow descriptor (`fstat`: regular, owner-only,
  `nlink == 1`, at most 128 MiB), and writes via a random-suffix exclusive temp
  plus rename. Opening the cache performs best-effort pruning: stale `.tmp.*`
  older than 24 h, and oldest `.o` entries beyond 512 files or 256 MiB. This
  is not a transactional hard quota; cache validation failure only recompiles.
- Project-root discovery (CLI and MCP) only honours a regular `quill.toml`
  (a symlinked manifest, directory or FIFO is ignored, and manifest metadata
  is read from that single handle without blocking). An anchor reached through
  a symlink that lives inside the canonical working directory but resolves
  outside it is ignored, so confinement stays on the working directory; a
  top-level alias to a real project outside the working directory stays valid.
- The MCP server never writes, spawns a C compiler, runs tests or touches the
  network. `quill_format` reports changes only.
- `--link` and `--cc` remain caller-trusted CLI options and are not exposed
  through MCP. Do not weaken any existing check to make a test pass.

## 7. Skill bundle contract

- Source of truth: `skills/quill/SKILL.md` and
  `skills/quill/references/{cli,mcp,errors,testing,projects}.md`, plus
  `docs/LANGUAGE_REFERENCE.md` embedded as the `language` reference. The
  binary embeds them at build time; `quill skills` and the MCP `quill_skills`
  tool read the embedded copies and cannot diverge from these files.
- `SKILL.md` starts with YAML frontmatter containing `name: quill` and a
  one-sentence factual `description`.
- CLI forms and the `quill-skills/1` schema are specified in §4.8. Reference
  paths in JSON are `SKILL.md` or `references/<name>.md`.
- Adding or renaming a reference requires updating the CLI accepted names,
  the MCP enum, this document and the contract tests in the same change.
- Skill files stay concise and point to `quill help <command>`,
  `quill context` and `quill skills language`; they do not duplicate the
  language reference (the `language` reference is embedded from the single
  source `docs/LANGUAGE_REFERENCE.md`).

## 8. Agent evaluation contract

The offline scripted evaluation lives in `bench/agent/` (`quill-agent-eval/1`)
and must be:

- **Offline and scripted.** Deterministic, with no paid LLM calls, no model
  APIs and no network access. The manifest (`schema:"quill-agent-eval/1"`)
  labels the solver as scripted and not a real model, and names the actions,
  budgets and gated thresholds for the scripted agent.
- **Honestly labelled.** Published claims must state that the offline
  `quill-agent-eval/1` evaluation is scripted and not a real-model result.
  Never present scripted runs as model benchmarks.
- **Real-model runs are separate and opt-in.** A real-model run lives in
  `bench/llm/` with its own schemas (`quill-agent-llm-eval/1` manifest,
  `quill-agent-llm-result/1` report), solver label
  `llm-openai-chat-completions` and sanitized report; it must never reuse the
  `quill-agent-eval/1` schema or be mixed with scripted results. It is run only
  explicitly, is bounded by a pre-request hard USD budget and per-task
  request/tool/output/token/timeout limits recorded in its manifest, and
  exposes only allowlisted, non-shell tools (`run_quill` subcommands and
  writes to declared project paths). `pass@1` is measured, not gated; the
  gates check harness validity (clean tree, negative controls, zero unsafe
  mutations, budget, completion, no API errors, output budget, no leaks,
  report shape). Reports never store prompts, completions, tool arguments,
  API keys or absolute host paths. The offline self-check
  (`bench/llm/selftest.py`) runs in `scripts/validate.sh`; the real run is
  never part of validation or CI.
- **Preregistered.** Pass/fail thresholds and the scored tasks are recorded in
  `bench/agent/manifest.json` before the run; report against those thresholds
  without editing them after seeing results.
- **Sanitized.** Raw logs are sanitized to relative paths only: no personal
  data, secrets, hostnames/usernames, absolute host paths, binaries or
  `__pycache__`. Retain enough summary (manifest, per-task status, counts) to
  reproduce the result.
- **Provenance-preserving.** Runs start from a clean tree and record the
  commit, toolchain/compiler flags and sanitized environment facts in the
  report, together with the manifest, tasks and binary SHA-256 hashes. The
  manifest pins `tasks.json` by SHA-256 and names its scripted tools.

## 9. Change protocol

When changing any surface in this document: update the implementation, update
this document, update the skill reference under `skills/quill/references/`
when agent-facing behavior changes, and add or update contract tests that
assert the schema strings, field names, exit codes and MCP confinement rules.
Do not ship a schema change without its test.
