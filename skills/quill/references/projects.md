# Quill projects reference

A Quill project has a `quill.toml` manifest, an entry file
`src/main.quill`, tests under `tests/`, and build artifacts under `.quill/`.
Agents should orient with `quill context --json` before reading many files.

## Layout

```text
my_project/
  quill.toml              [package] name/version, [build] opt
  AGENTS.md               basic agent loop written by `quill new`
  .gitignore              `.quill/`
  src/
    main.quill            default entry (fn main)
    helper.quill          local module
  tests/
    basic_test.quill      test_* functions
  examples/
    hello.quill           optional runnable examples
  .quill/                 generated build cache (never edit or commit)
```

`quill new <name>` creates this skeleton (without `examples/`). The project
name and version in `quill.toml` are reported by `quill context`; the default
entry is `src/main.quill`. A directory argument resolves to its
`src/main.quill` (or `main.quill`).

Project root discovery walks up from the entry file (or from the `quill test`
target, or from the working directory for the default entry) to the nearest
regular `quill.toml`; a symlinked manifest, or one reached through a symlink
that leaves the working directory, is ignored. Without a manifest the entry
file's directory (or the working directory for the default entry) is used; a
`quill test` file target with no manifest above it falls back to the working
directory's project root, and a directory target uses the target directory.
Reported paths are relative to that root.

## Manifest and build

`quill.toml` is generated as:

```toml
[package]
name = "my_project"
version = "0.1.0"

[build]
opt = 2
```

- Build outputs go to `.quill/<entry-stem>` (default `.quill/main`, `.exe` on
  Windows); generated C with `--emit-c` goes to `.quill/<entry-stem>.c`.
- Use `quill build --release` for portable optimized builds (`-O3 -DNDEBUG`;
  clang ThinLTO across runtime and user modules, gcc runtime-only `-flto`).
  `--native` is host-specific and not portable.
- `.quill/` also holds intermediate runtime/module objects and test build
  artifacts. Never commit it, never edit it, and never rely on its layout.
- `quill clean` removes `.quill/`.

## Imports and modules

```quill
import json;
import helper;
import helper as h;
```

Builtin modules: `json`, `fs`, `os`, `cli`, `time`, `math`, `thread`, `net`.
Use them as `json.parse(...)`, `fs.read_file(...)`, and so on.

Local module resolution for `import path;`, in order:

1. `<directory of importing file>/<path>.quill`
2. `<directory of importing file>/<path>/mod.quill`
3. `<project root>/src/<path>.quill`

Call module members as `helper.fn_name()` or `h.fn_name()`. The module's
logical name is the last path component without `.quill` (its file stem); two
different files with the same stem are an `E021` error. Each module is loaded
once. Imports are resolved inside the project root:

- Paths that are lexically unsafe (`..`/absolute) or resolve outside the
  canonical project root are rejected with `E020`.
- A direct symlinked source/test/build target, or a symlinked path component
  inside the owning project root (or the working directory when no
  `quill.toml` anchors it), is rejected by the path-safety checks. Imports are
  canonicalized and must stay inside the canonical project root.
- A missing module is `E020`; use the hint (`expected <name>.quill next to the
  importing file or in src/`).

All top-level module functions and types are reachable through the module name;
`export` marks a function for C ABI export with a C-safe symbol name (see
`E028`/`E032`) and is not an import-visibility flag.

## Project context (`quill context`)

`quill context [file] [--json]` prints one compact `quill-context/1` object
with `--json` (a short human summary otherwise):

- `project`: `name`, `version`, `root` (`"."`), `entry`.
- `counts`: totals for modules, functions, structs, enums and tests; `tests`
  counts `.quill` files found recursively under `tests/`.
- `modules[]`: `module` (`"::"` for the root), project-relative `file`,
  `lines`, `imports` (`path`, `alias`), `functions` (`name`, `line`, `export`,
  `params`, `ret`, `requires`, `ensures`, `has_body`; `requires`/`ensures` are
  numeric clause counts), `structs` (`name`, `line`, `fields`) and `enums`
  (`name`, `line`, `variants`).
- `tests`, `examples`: project-relative `.quill` paths found recursively
  (symlinks skipped).
- `commands`: canonical commands (`check`, `verify`, `test`, `format`,
  `symbols`, `ast`, `mcp`).

With `--json`, a load/parse failure prints a `quill-diagnostics/1` object with
`command:"context"` and exits 1. Paths are deterministic and project-relative.

For narrower views use `quill symbols [file]` (`quill-symbols/1`) and
`quill ast [file] [--full]`. `quill context --json` is the recommended first
call for an agent; schema details are in the AI-first contract and `cli.md`.

## Skills and agent instructions

The bundled skill is embedded in the `quill` binary at build time from
`skills/quill/SKILL.md` and `skills/quill/references/*.md`. Those files are
the single source of truth:

- `quill skills` or `quill skills main` prints the main skill.
- `quill skills list` lists the skill and references.
- `quill skills <cli|mcp|errors|testing|projects|language>` prints a reference.
- `--json` uses schema `quill-skills/1`.

The `language` reference embeds `docs/LANGUAGE_REFERENCE.md`, so the full
language reference is available from the binary in any new project.

New projects receive their own `AGENTS.md` describing the basic loop. Inside
a project, treat `quill context`, `quill help <command>` and
`quill skills <reference>` as the source of truth for flags and schemas.

## Workspace and MCP

`quill mcp` resolves relative tool paths against the workspace root: the
nearest ancestor `quill.toml` of the startup directory, or the startup
directory itself. Every tool path is confined to that root; absolute paths,
`..` traversal and symlink escapes are rejected.
The server is read-only: it cannot write files, build/run/test, spawn
processes or use the network. Only inspect commands (`quill_context`,
`quill_check`, `quill_verify`, `quill_symbols`, `quill_ast`,
`quill_format`, `quill_skills`, `quill_dependencies`, `quill_impact`) are
exposed; mutating or executing commands stay on the CLI.

## Trust boundaries

- Source imports must stay inside the project root; the compiler rejects
  escapes even through symlinks.
- `--link` arguments and the C compiler selected by `--cc` are caller-trusted;
  treat them like running the linker directly. Never pass untrusted project
  data as `--link` or `--cc`.
- `QUILL_BACKEND=legacy` is a frozen compatibility backend for `build`/`run`/
  `test` (no `Option`/`Result`/`?`). Do not use it to validate new code;
  `check` and `verify` always use the typed HIR backend.
- Do not commit binaries, `.quill/`, `__pycache__`, personal data or absolute
  host paths in project evidence. Benchmark claims need a clean tree and
  provenance; see `docs/AI_FIRST_CONTRACT.md` in the repository.
