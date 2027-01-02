# Quill CLI reference

`quill <command> [args] [flags]`. Run `quill help <command>` or
`quill <command> --help` for focused help (exit 0). `quill --version` and
`quill version` print the version. Every command uses the exit codes below.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | success (or the program's own zero exit for `quill run`) |
| `1` | diagnostics, check failure, or operation failure |
| `2` | usage error (unknown command, unknown flag/reference, missing argument, no source file) |

## Diagnostics

With `--json`, `check` and `verify` print NDJSON on stdout, one diagnostic per
line:

```json
{"code":"E135","severity":"error","file":"src/main.quill","line":12,"col":9,"message":"...","hint":"..."}
```

- `code`: stable diagnostic code (`E...` errors, `W...` warnings).
- `severity`: `error` or `warning`.
- `file`: project-relative path.
- `line`, `col`: 1-based positions; columns count characters, not UTF-8 bytes.
- `message`: human-readable description.
- `hint`: optional recovery suggestion. In `quill verify --json`, warnings
  `W001` and `W003` include an optional `hint` field.

Human diagnostics go to stderr; JSON diagnostics go to stdout. `quill test
--json` prints one valid JSON object when a run starts (never mixed lines);
when no tests are found it prints a `quill-test/1` failure row naming the
missing target or empty directory and exits 2. See `errors.md` for codes and
recovery.

## Project creation and entry resolution

`quill new <name>` creates a project directory (exit 2 without a name) and
fails with exit 1 if it exists or cannot be written. It writes `quill.toml`, `src/main.quill`, `tests/basic_test.quill`,
`AGENTS.md` (the basic agent loop: help, `check --json`, `verify --json`,
`test`, `fmt --check`, `skills`, exit codes, `.quill` ignored) and `.gitignore`
containing `.quill/`.

Commands that take `[file]` default to `./src/main.quill`. A directory argument
resolves to `<dir>/src/main.quill` (or `<dir>/main.quill`). The project root is
the nearest ancestor containing a regular `quill.toml` (walking up from the
entry file, or from the `quill test` target, or from the working directory for
the default entry); a symlinked `quill.toml`, or one reached through a symlink
that leaves the working directory, is not an anchor. Without a manifest it is
the entry file's directory (the working directory for the default entry).
Reported paths are relative to that root. For `quill test`, a file target with
no manifest above it falls back to the working directory's project root; a
directory target with no manifest uses the target directory.

## Commands

### `check [file] [--json]`

Typechecks without invoking a C compiler; `check` always uses the typed HIR
backend. Exit 0 when clean, 1 on diagnostics. `--json` emits NDJSON
diagnostics (nothing on stdout when clean).

### `verify [file] [--json] [--deny-warnings]`

Typechecks and runs static lints. Warnings:

| Code | Meaning |
|---|---|
| `W001` | unused local variable (including a loop variable) |
| `W002` | unreachable statement |
| `W003` | unused parameter |

Exit 1 on errors, or when `--deny-warnings` is set and any warning is reported;
otherwise 0. `--json` emits errors or warnings as NDJSON (nothing on stdout when
clean); W001/W003 carry an optional `hint` (prefix the name with `_` when
intentional).

### `context [file] [--json]`

With `--json`, prints one compact JSON object, schema `quill-context/1`;
without `--json`, prints a short human-readable summary. `N` below is a
number; `...` marks contract/value fields emitted by the compiler.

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

- `project`: manifest `name` and `version`, `root` `"."`, entry path.
- `counts`: project totals for modules, functions, structs, enums and tests;
  `tests` counts `.quill` files found recursively under `tests/`.
- `modules`: one entry per loaded module. The root module is `"::"`; `file` is
  project-relative; `lines` is its line count. `imports` list `path` and
  `alias`. Each function records `name`, `line`, `export`, `params`
  (`name`/`type`), return type `ret`, numeric clause counts for
  `requires`/`ensures`, and `has_body`. Each struct records `name`, `line`,
  `fields` (`name`/`type`); each enum records `name`, `line`, `variants`
  (names).
- `tests`, `examples`: arrays of project-relative `.quill` paths found
  recursively (symlinks skipped).
- `commands`: canonical agent commands, fixed strings.

With `--json`, on a load or parse failure it prints one `quill-diagnostics/1`
object and exits 1; without `--json`, errors go to stderr:

```json
{"schema":"quill-diagnostics/1","command":"context","ok":false,"entry":"src/main.quill","errors":1,"warnings":0,"diagnostics":[{"code":"E020","severity":"error","file":"src/main.quill","line":1,"col":1,"message":"cannot find module 'helper'","hint":"expected <name>.quill next to the importing file or in src/"}]}
```

Paths are project-relative and deterministic.

### `symbols [file] [--json]`

Prints the project symbol index as JSON, schema `quill-symbols/1`. File paths
are project-relative. Exit 1 on load/parse error; with `--json` the errors are
NDJSON.

### `ast [file] [--full]`

Prints the single-file AST as JSON (syntax only; imports are not loaded).
Without `--full` the output is the compact AST; with `--full` it is schema
`quill-ast/1` with spans and function bodies. Exit 1 on parse error.

### `fmt [file] --check [--json]`

Formats source in place. `--check` is a dry run: it never writes and exits 0
when the file is already formatted, or 1 when formatting would change it.
`--json` prints:

```json
{"schema":"quill-fmt/1","file":"src/main.quill","changed":false,"written":false}
```

`changed` is true when the formatter output differs from the file. `written`
is true only when the file was actually rewritten, so it is always false with
`--check`. Only `.quill` files are formatted, one file per invocation. Source is parsed before
formatting; a parse failure exits 1 and, with `--json`, emits NDJSON
diagnostics on stdout. Scope: leading indentation and blank-line normalization,
plus collapsing runs of spaces/tabs outside string literals and comments; it
does not split or join lines, so single-line/minified input may be reported
unchanged. Exit 1 on read/parse/format/write failure; 2 when no
source file is found.

### `test [file|dir] [--json] [--cc <compiler>] [--link <file|lib>]`

Runs tests discovered under `tests/` or in the given file/directory. When
tests are found, `--json` prints one valid JSON object, schema `quill-test/1`
(no mixed lines). When no tests are found and `--json` is passed, it prints a
`quill-test/1` object with one `fail` row (`tests: 0`) whose `message` names
the missing target or empty directory, and exits 2; without `--json` it prints
an error to stderr and exits 2:

```json
{"schema":"quill-test/1","passed":2,"failed":0,"skipped":0,"tests":3,
 "results":[{"file":"tests/basic_test.quill","status":"pass","tests":2}]}
```

- Top-level `passed`, `failed`, `skipped` are preserved and additionally
  accompanied by `schema` and `results`; they count files by status, not
  individual test functions.
- Top-level `tests` counts parsed `test_*` functions across pass/fail rows.
- `results[]`: `file` (relative path), `status` `pass`|`fail`|`skip`, `tests`
  (parsed `test_*` function count for pass/fail rows; 0 for skip/unreadable
  rows), optional `message` for fail/skip.
- Without a target, if `tests/` yields no files and `src/main.quill` exists, it
  is used: a file with `main` runs as a program, otherwise its `test_*`
  functions run through the harness.
- Test files build against the project root, so `import lib;` resolves
  `src/lib.quill` exactly as `quill check` does on the same file.
- Exit 0 when no test failed, 1 if any failed, 2 when no tests are found or
  usage is invalid.

See `testing.md` for discovery rules and annotations.

### `skills [list | <reference>] [--json]`

Prints the bundled agent skill:

- `quill skills` (default) or `quill skills main`: the main skill
  (`SKILL.md` is also accepted).
- `quill skills list`: lists the skill and its references.
- `quill skills <reference>`: prints one reference. Accepted forms:
  `cli`, `mcp`, `errors`, `testing`, `projects`, `language`,
  `references/<name>.md` and `<name>.md`. Unknown references or flags exit 2.

`--json` prints schema `quill-skills/1`:

```json
{"schema":"quill-skills/1","ok":true,"skill":"quill","reference":"main","path":"SKILL.md","references":[{"name":"cli","path":"references/cli.md","description":"..."}],"content":"..."}
```

- Main/default form: `reference":"main"`, `path":"SKILL.md"`, `content`.
- Reference form: sets `reference` and `path` (for example `"cli"` and
  `"references/cli.md"`) and includes `content`.
- List form: `reference:"list"`, `path:"SKILL.md"`, and omits `content`.
- `references[]` have `name`, `path` and `description`.

Skill content is embedded in the binary at build time from
`skills/quill/SKILL.md` and `skills/quill/references/*.md`; those files are the
single source of truth. The `language` reference is embedded from
`docs/LANGUAGE_REFERENCE.md` (reported as `references/language.md`), so agents
can read the language reference without the repository checkout.

### `mcp`

Runs the read-only Model Context Protocol server on stdio
(newline-delimited JSON-RPC 2.0). It accepts no arguments; any argument exits
2 (`--help`/`-h` prints help and exits 0). See `mcp.md` for protocol methods,
tools, limits and confinement.

### `run [file] [-- program-args]`, `build [file]`

`build` compiles to `.quill/<entry-stem>` (default `.quill/main`, `.exe` on
Windows). `run` compiles and executes, forwarding arguments after `--` and
exiting with the program's exit code. Build errors exit 1; usage errors exit
2. Flags:

| Flag | Effect |
|---|---|
| `--release` | portable release: `-O3 -DNDEBUG` (clang ThinLTO across runtime and user modules, gcc runtime-only `-flto`); checked arithmetic semantics unchanged |
| `--native` | enable `-march=native` for this host; not portable, not for published claims |
| `--debug` | DWARF debug info with `#line` mapping to `.quill` (`-g`) |
| `--emit-c` | keep the generated C file at `.quill/<entry-stem>.c` |
| `--cc <compiler>` | C compiler to use (default: `cc`, `gcc`, `clang`) |
| `--link <file\|lib>` | extra C/C++ object, archive or `-l` library; repeatable; caller-trusted |

`QUILL_BACKEND=legacy` selects the frozen legacy backend for `build`, `run`
and `test` (no `Option`/`Result`/`?`; test files marked
`// quill-test: hir-only` are skipped). `check` and `verify` always use the
typed HIR backend.

### `lsp`, `clean`

`quill lsp` runs the Language Server Protocol server (Content-Length framing)
on stdio; it accepts no arguments (except `--help`/`-h`), and exits 0 on clean
shutdown or 1 on protocol/IO error. It reports full-document sync, live
diagnostics, hover, completion (contextual member/imported-module completion,
builtin value/module members and workspace-relative `import` module names with
quoted `textEdit` insertions), definition, references, document symbols and
workspace symbols (`workspaceSymbolProvider:true`), confined to the workspace
root announced at initialize (`rootUri`, `workspaceFolders`, or `rootPath`; if
all are omitted it anchors once at the first accepted document's directory).
Unsaved buffers overlay canonical paths and are included in completion and
workspace symbols, and are dropped or restored on `didClose`; positions are
UTF-16 code units.
`quill clean` removes `.quill/`
and exits 0, or 1 if removal fails; unknown arguments exit 2.
