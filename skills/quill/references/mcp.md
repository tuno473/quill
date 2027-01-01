# Quill MCP server reference

`quill mcp` runs a read-only Model Context Protocol server over stdio. It
takes no arguments; any other argument exits 2 (`--help`/`-h` prints CLI help
and exits 0). On EOF it exits 0. The server never
writes files, spawns subprocesses or touches the network.

## Transport and workspace

- Newline-delimited JSON-RPC 2.0: one JSON object per line in, one JSON object
  per line out. Tool calls are processed sequentially.
- Relative paths in tool arguments resolve against the workspace root. The
  workspace root is the nearest directory containing `quill.toml`, or the
  startup directory if none is found.
- Every tool path is confined to the workspace. Absolute paths, `..`
  traversal and symlink escapes are rejected.
- `file` defaults to `src/main.quill`.

## Protocol methods

| Method | Behavior |
|---|---|
| `initialize` | negotiates `protocolVersion`, returns `capabilities: {"tools":{}}`, `serverInfo: {"name":"quill","version":"0.1.0"}` and `instructions` |
| `server/discover` | server discovery metadata |
| `ping` | health check |
| `tools/list` | lists the read-only tools with annotations and input schemas |
| `tools/call` | invokes one tool by name |

Notifications (messages without an `id`) are ignored.

Protocol version negotiation picks from, in order:
`"2026-07-28"`, `"2025-11-25"`, `"2025-06-18"`, `"2025-03-26"`,
`"2024-11-05"`. If nothing matches, the fallback is `"2025-11-25"`.

Example request:

```json
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"agent","version":"1"}}}
```

Every successful JSON-RPC result object carries `"resultType":"complete"` and:

```json
"_meta":{"io.modelcontextprotocol/serverInfo":{"name":"quill","version":"0.1.0"}}
```

### JSON-RPC errors

| Code | Meaning |
|---|---|
| `-32700` | parse error (malformed JSON) |
| `-32600` | invalid request (including an incoming line over 4 MiB) |
| `-32601` | method not found |
| `-32602` | invalid params (including an unknown tool name) |
| `-32603` | internal error |

Limits:

- Incoming line: 4 MiB. An oversized line returns `-32600` and the server keeps
  serving.
- Serialized report: 1 MiB. A report over the cap is replaced by a tool-level
  error `"output-too-large"`.
- Tool calls run sequentially; no concurrency is promised.

## Tools

All tools are read-only: annotations carry `readOnlyHint: true` and
`openWorldHint: false`, and every input schema has
`additionalProperties: false`.

| Tool | Input | Report |
|---|---|---|
| `quill_context` | `{file?}` | `quill-context/1` (same as `quill context --json`); load/parse failure returns `quill-diagnostics/1`, `command:"context"` |
| `quill_check` | `{file?}` | `quill-diagnostics/1`, `command:"check"` |
| `quill_verify` | `{file?}` | `quill-diagnostics/1`, `command:"verify"` |
| `quill_symbols` | `{file?}` | `quill-symbols/1`; load/parse failure returns `quill-diagnostics/1`, `command:"symbols"` |
| `quill_ast` | `{file?, full?: boolean}` | `{"schema":"quill-ast/1","entry":"...","full":bool,"ast":{...}}`; load/parse failure returns `quill-diagnostics/1`, `command:"ast"` |
| `quill_format` | `{file?}` | `{"schema":"quill-fmt/1","file":"...","changed":bool,"written":false,"formatted":"..."}`; load/parse failure returns `quill-diagnostics/1`, `command:"format"` |
| `quill_skills` | `{reference?}` enum `cli`,`mcp`,`errors`,`testing`,`projects`,`language` | `quill-skills/1` (same as `quill skills --json`) |
| `quill_dependencies` | `{file?}` | `quill-dependencies/1`; load/parse failure returns `quill-diagnostics/1`, `command:"dependencies"` |
| `quill_impact` | `{file?, symbol?: string}` | `quill-impact/1`; load/parse failure returns `quill-diagnostics/1`, `command:"impact"`; an undeclared `symbol` is a tool-level error (`exitCode:null`) |

Notes:

- `quill_check` and `quill_verify` return:

  ```json
  {"schema":"quill-diagnostics/1","command":"check","ok":true,"entry":"src/main.quill","errors":0,"warnings":0,"diagnostics":[]}
  ```

  `warnings` is 0 for check; verify includes lint warnings (W001-W003).
  `ok` is true exactly when `errors == 0`, so a verify report can be `ok` with
  warnings present.
- `quill_context`, `quill_symbols`, `quill_ast`, `quill_dependencies` and
  `quill_impact` reuse `quill-diagnostics/1` with the matching `command`
  (`"context"`, `"symbols"`, `"ast"`, `"dependencies"`, `"impact"`) when load
  or parse fails. `quill_format` read failures return `exitCode:1` with
  `stderr` and no report.
- `quill_format` never writes: `written` is always `false`, `changed` says
  whether formatting would change the file, and `formatted` contains the
  formatted source.
- `quill_skills` returns the same JSON as `quill skills --json`; omit
  `reference` for the main skill or pass one of the five reference names.
- `quill_dependencies` returns
  `{"schema":"quill-dependencies/1","entry":...,"modules":[...],"edges":[...],"cycles":[...],"cyclesTruncated":bool}`.
  `modules` is sorted by workspace-relative file with `module` (`"::"` for the
  root), resolved sorted `imports`, sorted `dependents`, and
  `functions`/`structs`/`enums`/`exports` counts; builtin modules are
  excluded. `edges` is sorted and deduplicated `{from,to}` pairs. `cycles`
  lists elementary cycles rotated to their lexicographically smallest path
  (at most 64; `cyclesTruncated` marks a capped traversal).
- `quill_impact` analyses `file` (default: entry) against the project graph
  loaded from `src/main.quill` (or the changed file's own graph when it is not
  reachable from the entry, or when `src/main.quill` does not exist) and returns
  `{"schema":"quill-impact/1","entry":...,"changed":...,"affected_modules":[...],"affected_symbols":[...]}`.
  `affected_modules` is the sorted reverse-transitive dependent closure
  excluding `changed`; `affected_symbols` lists declarations in the changed
  file in source order. When `symbol` is supplied and declared in the changed
  file, the report adds `symbol` (`name`, `kind`, `line`, `col`),
  `"symbolImpact":"conservative-name-match"` and sorted `references` (`file`,
  `line`, `col`) from a textual identifier-boundary scan of the affected
  modules. An unknown symbol is a tool-level error with `exitCode:null`; it is
  not a report.

## Load memoization

The server caches at most 8 successful program loads per process, keyed by
workspace and entry. Before reuse it re-reads the entry and every previously
loaded workspace module through the confined single-open reads and requires
identical source text and resolved imports; edits, deletions or shadowing
files invalidate the entry. Failed loads are not cached. Reports are identical
whether a load came from the cache or the filesystem.

## Tool call result

```json
{
  "content": [{"type": "text", "text": "<compact JSON of structuredContent>"}],
  "structuredContent": {"exitCode": 0, "report": {}},
  "isError": false
}
```

- `content[0].text` is the compact JSON of `structuredContent`.
- `structuredContent` carries `exitCode` (`0`, `1` or `null`) and either
  `report` or `stderr`; it may carry an optional `truncated` field.
- Success: `exitCode: 0` with `report`; `isError` false.
- Diagnostics failure: `exitCode: 1` with `report`; `isError` true.
- Invalid arguments or an unknown tool argument: tool-level error result
  `{"exitCode": null, "stderr": "..."}`; `isError` true. An unknown tool name
  is a JSON-RPC `-32602` error instead.
- `isError` is always `exitCode !== 0`.

Tool reports are diagnostics for the agent; fix the first diagnostic and call
the tool again. Mutating or executing CLI commands (`fmt` write, `build`,
`run`, `test`, `new`, `clean`) are not exposed through MCP and remain
CLI-only.
