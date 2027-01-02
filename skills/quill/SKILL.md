---
name: quill
description: Use when writing, checking, fixing, formatting, testing or benchmarking Quill programs or projects; covers CLI, JSON diagnostics, read-only MCP tools and skills.
---

# Quill

Quill is a Rust-like source language compiled to C11 with a reference-counted
runtime. Entry: `src/main.quill`, `fn main()`. Project manifest: `quill.toml`.

## Agent loop

1. Orient: `quill context --json` prints `quill-context/1` (modules, symbols,
   tests, examples, canonical commands). `quill symbols` and `quill ast` give
   narrower views of one file.
2. Check: `quill check --json [file]` typechecks without invoking a C compiler.
3. Fix the first diagnostic by its `code`; apply `hint` when present. Do not
   rewrite unrelated code to silence errors.
4. Verify: `quill verify --json [file]` adds lints W001 (unused local),
   W002 (unreachable code), W003 (unused parameter). `--deny-warnings` makes
   warnings exit 1.
5. Test: `quill test [file|dir]` or `quill test --json` (`quill-test/1`).
6. Format: `quill fmt --check [file]` is a dry run; `quill fmt [file]` writes.

`check -> fix -> verify -> test` is the minimum loop; also run
`quill fmt --check` before finishing. Do not stop after `check` when tests
exist.

## Exit codes and diagnostics

- `0` success; `1` diagnostics, check or operation failure; `2` usage error.
- `--json` diagnostics are NDJSON on stdout, one object per line:
  `{"code","severity","file","line","col","message","hint"?}`.
- `severity` is `error` or `warning`; codes are stable (`E...` errors,
  `W001`-`W003` warnings). `hint` is optional and present on W001/W003 in
  `verify --json`.
- `quill help <command>` and `quill <command> --help` print focused help.
- `quill context --json` on a load/parse failure prints a `quill-diagnostics/1`
  object with `command:"context"` and exits 1.

## MCP (read-only)

When the host supports MCP, run `quill mcp` (stdio, newline-delimited JSON-RPC
2.0, no arguments). Relative paths resolve against the workspace root (nearest
ancestor `quill.toml` or the startup directory); all paths are confined.

| Tool | Use |
|---|---|
| `quill_context` | project map and canonical commands; start here |
| `quill_check` | typecheck diagnostics (`command:"check"`) |
| `quill_verify` | diagnostics plus lint warnings (`command:"verify"`) |
| `quill_symbols` | symbol index |
| `quill_ast` | single-file AST (`full:true` for bodies and spans) |
| `quill_format` | format preview (`written:false`; never writes) |
| `quill_skills` | bundled skill or reference text |
| `quill_dependencies` | module graph: sorted modules, imports, dependents, edges, cycles |
| `quill_impact` | reverse dependency closure; optional symbol declaration and name-match references |

Tool results carry `structuredContent.exitCode` (`0`/`1`/`null`), `report` or
`stderr`, and `isError: exitCode !== 0`. Invalid tool arguments are tool
errors. Mutating or executing commands (`fmt` write, `build`, `run`, `test`,
`new`, `clean`) are CLI-only and never exposed through MCP.

## Project and language facts

- Types: `int` (i64), `float` (f64), `bool`, `str`, `()`, `[T]`, `Map[K,V]`,
  `Json`, `Option[T]`, `Result[T,E]`, structs, enums, closures and generics.
- Imports: `import name;` or `import name as alias;`. Builtin modules include
  `json`, `fs`, `os`, `cli`, `time`, `math`, `thread`, `net`. Local modules
  resolve from the importing file's directory (`<path>.quill`,
  `<path>/mod.quill`) or `src/<path>.quill` and must stay inside the project
  root. Module identity is the file stem.
- `fn main()` returns `()` or `int` (or `Result[(), str]` /
  `Result[int, str]`). Tests are zero-argument `test_*` functions in
  `tests/*.quill`, returning `()` or `Result[(), str]`.
- `requires`/`ensures` are runtime checks, not static proofs. `match` arm
  exhaustiveness is checked statically (`E187`); cover every variant or add a
  `_` arm.
- Build artifacts go in `.quill/` (gitignored). Never commit binaries.

## Performance and evidence

- `quill build --release` is the portable release mode: `-O3 -DNDEBUG`
  (Clang adds `-flto=thin` across runtime and user modules; GCC keeps
  runtime-only `-flto`); checked integer arithmetic stays active.
- `--native` (`-march=native`) is tuned for the host and is not portable. Do
  not use it for published benchmark claims.
- Memory is managed by atomic reference counts; there is no GC and no
  `Weak`/cycle collection.
- Benchmarks need a clean tree and provenance (commit, flags, sanitized host
  facts). Label scripted agent evaluations as scripted, never as real-model
  results.

## References

| Reference | Read when |
|---|---|
| `cli.md` | exact commands, flags, JSON schemas, exit codes |
| `mcp.md` | MCP protocol, tools, envelopes, limits, confinement |
| `errors.md` | diagnostic codes and recovery |
| `testing.md` | test discovery, harness, JSON results, validation |
| `projects.md` | layout, imports, manifest, context, workspace rules |
| `language.md` | syntax, types, semantics and stdlib of the language |

Fetch with `quill skills <reference>` (or `quill skills <reference> --json`),
or read `skills/quill/references/<reference>.md`. The `language` reference
embeds `docs/LANGUAGE_REFERENCE.md`, so it works outside the Quill repository.
The normative agent-facing contract lives in `docs/AI_FIRST_CONTRACT.md`.
