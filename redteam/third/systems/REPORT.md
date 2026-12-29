# Third Red-Team Audit — Systems (imports, runtime JSON, SSG, HTTP)

Date: 2026-12-27. Target: `/path/to/quill`, branch
`exp/concurrency-runtime`, HEAD `8a9cb9e6817a906f7b4af9267d68fe7a0caf6a88`.

## (a) Methodology
Static review of `src/main.rs` import confinement, `runtime/quill_rt.c` JSON
ownership/refcount, and `ssg/src/{util,builder,pages,template,config}.quill`,
followed by bounded dynamic runs of the existing regression suites, prior PoCs
and new adversarial variants. Release binary `target/release/quill`, SSG binary
`ssg/src/.quill/main`, example servers `apps/http_server/{server,server_rs,.quill/server}`.
All files created for this audit are under `redteam/third/systems/` (scratch and
logs under `/tmp/quill/redteam/third/systems/`). No protected repo or tracked
file was modified; no server processes remained after tests.

## (b) Prior finding status
| Finding | Status | Evidence |
|---|---|---|
| CMP2-03 import traversal | FIXED, not reproduced | `scripts/security_import_regression.sh` 19/19 pass. New probes all refused rc=1: absolute `/etc/passwd`, `//host/share/x`, `\\host\share\x`, `C:x`, `C:/x`, `..\..\...`, raw NUL, escaping `mod.quill` symlink, escaping `src/` fallback symlink, prefix-sibling path, symlinked-root escape. Legit relative import through a symlinked project root builds/runs rc=0. |
| RT-01/02/03, RT2-01 | FIXED, not reproduced | `scripts/test_security_runtime.sh`: 22 `ok` checks (gcc+clang; deep-release/default/ASan, cycle-release ASan/UBSan with `-DNDEBUG`, JSON null default/release/ASan, strict UTF-8/depth, TSan). `RUNTIME_RC=0`. |
| SSG-01 backslash traversal | FIXED, not reproduced | `redteam/pocs/network/ssg01_backslash_traversal.sh` NOT REPRODUCED; `security_ssg_regression.sh` 81/81 pass. |
| SSG-02 / SSG-03 symlinks | FIXED for build; accepted read-only `check` gap remains | Prior PoCs NOT REPRODUCED; `ssg_variants.sh` 17 PASS, 0 FAIL; SSG regression 81/81. `ssg check` still reports ok on symlinked template (prior accepted). |
| NET-05 | REPRODUCED as documented bounded risk (4 blocking workers) | 16 idle slow clients, 6 s. Quill: burst `/health` 1.94 s, sustained 2/3 ok max 2.00 s, recovery 0.000 s. C: burst 7.91 s, sustained 0/3, recovery 0.000 s. Rust: burst 8.09 s, sustained 0/3, recovery 0.000 s. 256-connection probe: RSS stable (2.1–2.7 MB), fd count stable (4–8), probe blocked only while workers stalled, immediate recovery after close. No crash/leak. |
| NET-01..04 / STD-01..02 | PASS | `apps/tests/test_security_apps.py`: 39+39+39 = 117 passed, 0 failed, `APPS_RC=0`. |

## (c) New findings and rejected hypotheses

### SSG-04 — Ancestor symlink of configured content/templates/static directory bypasses confinement (MEDIUM, confirmed on HEAD)
- **Precondition:** an untrusted project contains a symlink directory entry
  (e.g. `link -> ../outside`) and `site.json` references a path under it
  (`content_dir: "link/content"`, `templates_dir: "link/templates"`, or
  `static_dir: "link/static"`). No write access outside the site is needed; any
  host-readable path reachable by the symlink is read and copied into `dist/`.
- **Root cause:** `util.resolve_confined(base, rel)` checks `fs.is_symlink(base)`
  only on the complete base path plus each component of `rel`, never ancestors
  of `base` (`ssg/src/util.quill:156-173`, base check line 161). The builder
  joins `cfg.root` with the configured dirs directly
  (`ssg/src/builder.quill:450-451`, `260/291`, `ssg/src/pages.quill:186`), and
  `util.walk_files(dir)` lstat-checks only `dir` itself (`util.quill:295-298`),
  not its ancestor components. Output-dir confinement is intact
  (`ssg/src/builder.quill:45`), so impact is read/publish escape, not
  arbitrary write.
- **PoC:** `bash redteam/third/systems/ssg04_ancestor_symlink.sh`
  Output:
  ```
  build rc=0
  VULNERABLE: files from outside site root were published:
  dist/leak.txt:1:TOPSECRET_STATIC
  dist/secret/index.html:2:<p>TOPSECRET_CONTENT</p>
  ```
- **Isolated variants (all build rc=0):** content-only `content_dir:"lnk/ct"`
  -> `dist/s/index.html` contains `CT_SECRET`; templates-only
  `templates_dir:"lnk/tpl"` -> `dist/index.html`, `dist/p/index.html` contain
  `TPL_SECRET`; static-only `static_dir:"lnk/st"` -> `dist/a.txt` =
  `ST_SECRET`. `ssg check` on the PoC site prints `check ok` (rc 0).
- **Fix direction:** validate all three configured source dirs through a
  root-based confinement check that also rejects symlinked ancestors (or make
  `resolve_confined` lstat every component of `base` as well), and abort before
  reads/writes.

### Rejected — JSON setter ownership asymmetry
`q_json_obj_set` retains via `q_map_set_raw` and then releases the caller ref;
`q_json_arr_push` uses non-retaining `q_arr_push_raw`, taking ownership without
a release; the parser uses the same pair. Net ownership is identical
(`runtime/quill_rt.c:3991-4005`, `1984`, `2436`). No leak or UAF demonstrated.

### Low/informational — JSON setters dereference NULL container/key (C API misuse)
- `q_json_obj_set(NULL, ...)` and `q_json_arr_push(NULL, ...)` read `j->kind`
  before validation -> SIGSEGV (signal 11 in `-O2 -DNDEBUG`; UBSan flags
  `runtime/quill_rt.c:3992/4001`). `q_json_obj_set(o, {NULL,5}, v)` dereferences
  a NULL key pointer at `runtime/quill_rt.c:2175` -> SIGSEGV.
- Harness: `redteam/third/systems/json_null_parent.c` (compiled with gcc C11,
  `-O2 -DNDEBUG` and ASan/UBSan). Output: `clean_validations=1/4`; the three
  NULL-container/key cases die with signal 11, while double-pushing a value (API
  misuse) exits 0.
- Reachability: generated Quill code only passes non-NULL `QJson*` containers
  and valid `QStr` keys, and RT2-01 NULL children now panic cleanly. Not
  reachable from Quill source as reviewed; hardening gap only.

## (d) Validation results
- Import regression: `RESULTS: 19 passed, 0 failed`.
- SSG regression: `RESULTS: 81 passed, 0 failed`.
- Runtime security: 22 checks pass (gcc+clang), `RUNTIME_RC=0`.
- App security: `TOTAL checks=117 passed=117 failed=0`, `APPS_RC=0`.
- Prior PoCs: SSG-01/02/03 `NOT REPRODUCED`; `ssg_variants.sh` 17 PASS/0 FAIL.
- NET-05 logs: `/tmp/quill/redteam/third/systems/logs/net05_*.log`; resource
  probe `/tmp/quill/redteam/third/systems/server_resources.py`.
- Final `pgrep` / probe confirmed no lingering server processes.

## (e) Residual / unverified
- No native Windows/macOS testing (POSIX only).
- Import TOCTOU between canonicalize and read remains documented residual risk
  (theoretical; not raced).
- LSP overlay symlink handling only code-read, not dynamically tested.
- SSG preflight-to-read/write race (TOCTOU) remains theoretical; only the
  deterministic ancestor-symlink bypass (SSG-04) was demonstrated.
- Full `validate.sh` not run and no fuzzing performed.
- `ssg check` still reports ok on symlinked template/dirs (read-only, previously
  accepted; now also on SSG-04).
