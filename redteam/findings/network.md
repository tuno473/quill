# Network, SSG, and Standard-Library Runtime Red-Team Findings

**Target:** `/path/to/quill` (branch `exp/concurrency-runtime`)
**Scope:** HTTP servers (Quill, C, Rust), SSG (`ssg/src`), JSON processor and notes CLI (Quill, C, Rust), and the filesystem/JSON/network runtime used by them.
**Date:** 2026-12-27
**Method:** Independent white-hat review by source reading plus black-box differential, fuzz, and sanitizer testing in scratch (`/tmp/quill/redteam_network`). Only files under `redteam/pocs/network/` and this report were created; repository sources/tests/docs were not modified, and no other agents' findings were read.

All servers and PoCs bind only to loopback / write only inside `/tmp/quill`. Servers were rebuilt from source in scratch rather than trusting prebuilt binaries:
- C server: `gcc -O2 server.c -o server_c`; ASan: `gcc -O1 -g -fsanitize=address,undefined -fno-omit-frame-pointer server.c -o server_c_asan -pthread`
- Rust server: `rustc -O rust_server.rs -o server_rs`
- Quill server: `quill build server.quill` (ASan build via wrapper `asancc` with `--emit-c --debug`)
- C processor/tasks: gcc with `-ljson-c -lm`, plus ASan/UBSan builds.

---

## Summary

| ID | Category | Severity | Title | Status |
|----|----------|----------|-------|--------|
| SSG-01 | Confirmed vulnerability | High (write constrained to `index.html`/dirs) | Backslash directory name in `content/` becomes `..` on output and writes outside the site root | Reproduced |
| SSG-02 | Confirmed vulnerability | Medium | `output_dir` symlink is followed, writing content outside the project root | Reproduced |
| SSG-03 | Confirmed vulnerability | Medium | Template symlink check is bypassed for page templates and partials; build errors but still writes outputs | Reproduced |
| NET-01 | Correctness defect | Low | JSON nesting depth limit differs across Quill (400), C (512), Rust (128) servers | Reproduced |
| NET-02 | Correctness defect | Low | Oversized/huge `Content-Length` returns 400 (Quill) vs 413 (C, Rust) | Reproduced |
| NET-03 | Correctness defect | Low | Header-error precedence differs: malformed header + oversized CL -> 413 (Quill/C) vs 400 (Rust) | Reproduced |
| NET-04 | Correctness defect | Low | JSON string validation differs: lone surrogates and invalid UTF-8 accepted by Quill/C, rejected by Rust | Reproduced |
| NET-05 | Potential / design limitation | Low / Info | Slow-connection exhaustion: 4 blocking workers, ~0.3-5s drain behavior; sustained slow clients stall service | Confirmed behavior |
| STD-01 | Correctness defect | Low | JSON processor Unicode trim/case folding differs between Quill/C (ASCII/simple) and Rust (full Unicode), changing group aggregates | Reproduced |
| STD-02 | Correctness defect | Low | JSON processor `-0`, lone-surrogate, and invalid-UTF-8 handling differ across the three implementations | Reproduced |

Rejected/no-finding areas: HTTP request-smuggling and framing differentials (84 targeted + 1200 structured fuzz cases), memory-safety sanitizer runs (C server ~900 cases, Quill server ~900 cases, C processor/tasks 350 randomized cases each, zero reports), and notes CLI differential (220 cases; only JSON key ordering differs in written files).

---

# Confirmed Vulnerabilities

## SSG-01 - Backslash directory name in `content/` produces `..` segments and writes outside the site root

**Severity:** High (arbitrary directory creation and `index.html` overwrite anywhere the build user can write; path is attacker-influenced if untrusted content is built)
**Location:**
- `ssg/src/util.quill:61` `normalize_path` - `p.replace("\\\\", "/")`
- `ssg/src/util.quill:107` `dir_name` (normalizes before splitting)
- `ssg/src/pages.quill:211` (`var dir = util.dir_name(rel)`), `ssg/src/pages.quill:143` `index_output`, `ssg/src/pages.quill:157` `doc_output`, `ssg/src/pages.quill:261` (`out_rel`), `ssg/src/builder.quill:212` (joins `out_abs` with unvalidated `d.output_rel`)

**Root cause:** On Linux, `\` is a valid filename character. `walk_files` returns that raw filename as a relative path. `dir_name` calls `normalize_path`, which converts all backslashes to `/`, turning a single directory named `a\..\..\..\escaped` into `a/../../../escaped` - including real `..` segments. `doc_output`/`index_output` then build `output_rel` from this section string, and `build_pages`'s duplicate check (`seen_out`) and `builder.validate_output` only validate `--out`, never per-document `output_rel`. (`config.is_safe_rel_path` exists at `ssg/src/config.quill:154` but is not applied here.) `util.join_path` concatenates the path without resolving it, so `util.write_text` follows the `..` segments out of the site.

**Preconditions:** Build is run on Linux/POSIX; the content tree contains a directory whose name has backslashes and `..` components (e.g., extracted from an archive or a checkout of untrusted content). Default `output_dir: dist`, `incremental: false`.

**Minimal repro (PoC `redteam/pocs/network/ssg01_backslash_traversal.sh`):**
```bash
SSG_BIN=/path/to/quill/ssg/src/.quill/main ./ssg01_backslash_traversal.sh
```

Script creates:

```text
site/content/a\..\..\..\escaped/pwn.md
```

with `site.json`:

```json
{"title":"X","content_dir":"content","templates_dir":"templates","static_dir":"static","output_dir":"dist","incremental":false}
```

and runs `main build` from the site directory.

**Expected:** Directory names are treated as literal path components (or rejected), and all outputs stay under `output_dir`.

**Actual:** Build exits 0 and writes `../escaped/pwn/index.html` and `../escaped/index.html` relative to the site (i.e. outside the project root, next to `site/`). Verified output:

```text
build ok: 1 pages, 2 indexes, ... (0 errors, 0 warnings)
VULNERABLE: wrote outside site root: /tmp/quill/ssg01.XXXXXX/escaped/pwn/index.html
```

**Impact:** A crafted content directory name lets a build create directories and write `index.html` files (with content controlled by the page/template) outside the project root, potentially overwriting existing `index.html` files or creating structures in parent directories writable by the build user. The section auto-index also writes an `index.html` at the escaped directory (e.g. `../../escaped/index.html`).

**Reproducibility:** Deterministic (100%).

**Remediation:**
- Keep Windows path normalization only for paths that come from configuration (or not at all on POSIX); never reinterpret user/filesystem names by replacing `\` with `/`.
- Validate every `doc.output_rel` / `section.output_rel` with `config.is_safe_rel_path` in `build_pages` (emit a diagnostic and skip/reject pages whose output path escapes), and/or reject any section/dir name that normalizes to a path containing `..` or starting with `/`.
- Before writing each job, assert the joined output path is lexically under `out_abs` (e.g., `is_safe_rel_path` on the relative output path).

---

## SSG-02 - `output_dir` symlink is followed and writes outside the project root

**Severity:** Medium
**Location:**
- `ssg/src/builder.quill:32`-`45` `validate_output` (only checks `--out` string, no symlink/realpath check)
- `ssg/src/builder.quill:414` (`out_abs`), writes via `util.write_text` (`util.quill:169`) / `fs` through `dist`

**Root cause:** `validate_output` validates `opt.out_override` lexically with `is_safe_rel_path`, which only rejects absolute paths and `..` text segments. It never checks whether `out_abs` (or an ancestor within the project) is a symbolic link, and `write_text`/`ensure_dir` follow symlinks normally. `walk_files` explicitly rejects symlinks in `content/`, `templates/`, and `static/` (`util.quill:213,228`), but the output tree has no equivalent guard.

**Preconditions:** A `dist` (or configured output dir) symlink exists in the site before the build (e.g., checked into an untrusted repository/archive, or created by another build step). Build is run without `--clean`.

**Minimal repro (PoC `redteam/pocs/network/ssg02_out_symlink.sh`):**
```bash
SSG_BIN=/path/to/quill/ssg/src/.quill/main ./ssg02_out_symlink.sh
```

Creates `<work>/site/dist -> ../escaped2`, a minimal content index and templates, then runs `main build`.

**Expected:** The build refuses a symlinked output directory (or resolves and confines it to the project root).

**Actual:** Build exits 0 and writes through the symlink:

```text
build ok: 0 pages, 1 indexes, ...
VULNERABLE: wrote through dist symlink to /tmp/quill/ssg02.XXXXXX/escaped2/index.html
```

**Impact:** Builds of untrusted sites can write generated `index.html` files (and any static assets) outside the project root through a pre-existing symlink, overwriting files writable by the build user. Related outputs (cache writes, static copy) also traverse `out_abs`.

**Reproducibility:** Deterministic, given the symlink is present (the symlink is attacker-supplied in the threat model).

**Remediation:** Resolve `out_abs` (and each output destination) with `realpath`/`lstat` semantics, reject symlinked output directory or any symlink component inside the project root, and refuse to write through symlinks. At minimum, if `fs.is_symlink(out_abs)` (or a component under root is a link), emit an error and abort before creating directories/writing.

---

## SSG-03 - Template symlink check bypassed for rendering; build errors yet still writes outputs

**Severity:** Medium
**Location:**
- `ssg/src/util.quill:213` (`walk_files_rec` reports `symbolic link is not allowed` for `templates/sub`)
- `ssg/src/worker.quill:65`-`73` (`util.read_text(util.join_path(templates_dir, tpl_name))` with no symlink check)
- `ssg/src/template.quill:163`-`173` (partials: `util.read_text(partial_path)` with no symlink check)
- `ssg/src/pages.quill:81`/`ssg/src/util.quill:150` `valid_template_name` only checks lexical syntax, not filesystem resolution
- `ssg/src/builder.quill:630`-`680` (render results are processed and outputs already written; build continues after E208)

**Root cause:** The symlink walk over `templates/` is the only control preventing templates from resolving outside `templates_dir`, and its errors are only diagnostics. The worker resolves a page's `template` (and `{{> partial}}` names) directly with `util.read_text(templates_dir + "/" + name)`, which follows a symlinked subdirectory (`templates/sub -> /outside`). `valid_template_name` accepts `sub/evil.html` as lexically safe. Because the worker writes output before the build aggregates diagnostics, the out-of-tree template is rendered and written even though the build reports E208 and exits 1.

**Preconditions:** A symlinked directory exists under `templates/` pointing outside the project (e.g., from an untrusted site repo), and a page selects a template/partial inside it. No special CLI flags.

**Minimal repro (PoC `redteam/pocs/network/ssg03_template_symlink.sh`):**
```bash
SSG_BIN=/path/to/quill/ssg/src/.quill/main ./ssg03_template_symlink.sh
```

Site contains `templates/sub -> <work>/outside_tpl`, `outside_tpl/evil.html` containing `TOP SECRET {{ page.title }}`, and `content/pwn.md` with frontmatter `template: sub/evil.html`.

**Expected:** Build refuses to read templates/partials outside `templates_dir` (no output for the offending page).

**Actual:**

```text
error[E208] templates: templates: symbolic link is not allowed: 'sub'
build failed: 1 pages, 1 indexes, ... (1 errors, 0 warnings, ...)
build exit code: 1
VULNERABLE: rendered out-of-tree template into dist/pwn/index.html:
TOP SECRET Pwn
```

**Impact:** Bypasses the explicit policy that symlinks in `templates/` are not allowed, allowing files outside the project root to be read and rendered into generated pages (information disclosure of any readable file that parses as a template; also undermines expected fail-closed behavior since outputs are written despite a fatal-looking error). The same missing check applies to `{{> partial}}` resolution.

**Reproducibility:** Deterministic (100%).

**Remediation:**
- Reject a template/partial name whose resolved path contains any symlink component under `templates_dir` (e.g., check `fs.is_symlink` on each path component up to the template, or resolve with realpath and verify prefix `templates_dir`).
- Treat symlink diagnostics in `templates/` (and `static/`) as fatal before rendering, or abort job execution when walk errors exist.
- Consider running template rendering only after validating all jobs' template/partial paths.

---

# HTTP Server Findings

Two test harnesses were saved under `redteam/pocs/network/`:

- `http_diff.py` - 84 targeted raw-socket requests across the Quill, C, and Rust servers (normalization, request-line/header syntax, Content-Length/Transfer-Encoding variants, limits, JSON validity cases). Results: 78 identical, 6 divergences.
- `http_fuzz.py` - deterministic generator over method/target/version/header/framing/body fields; 1200 cases run across the three servers; 4 divergences, all error-precedence variants.

No request-smuggling vector was found: all three reject conflicting/duplicate `Content-Length`, `Transfer-Encoding`+`Content-Length`, and multiple `Transfer-Encoding` headers; all send `Connection: close` and handle one request per connection (pipelined trailing bytes ignored); all reject oversized headers/bodies and truncated bodies. Framing decisions were identical across implementations.

## NET-01 - JSON nesting depth limit differs across servers

**Severity:** Low (correctness / API-equivalence)
**Location:**
- `runtime/quill_rt.c:3210` `#define Q_JSON_MAX_DEPTH 400`; `runtime/quill_rt.c:3454`-`3510` (`qjv_string`/`qjv_value`)
- `apps/http_server/server.c:35` `#define JSON_MAX_DEPTH 512` (checked at `server.c:147,179`)
- `apps/http_server/rust_server.rs:24` `const JSON_DEPTH_LIMIT: usize = 128;` (checked at `rust_server.rs:390,425`)
- `apps/http_server/server.quill:329` calls `json.is_valid(body)`

**Root cause:** Each implementation enforces a different maximum JSON nesting depth for `POST /echo` validation.

**Minimal repro:** Send `[`*N + `0` + `]`*N as body of `POST /echo` with matching `Content-Length` to each server (see `http_diff.py` cases `json_depth_127/128/129`).

**Expected:** The three implementations of the same service agree on accept/reject boundaries.

**Actual:**

| Depth | Quill | C | Rust |
|-------|-------|---|------|
| 128 | 200 | 200 | 200 |
| 129 | 200 | 200 | 400 |
| 400 | 200 | 200 | 400 |
| 401 | 400 | 200 | 400 |
| 513 | 400 | 400 | 400 |

(Verified boundary values: Rust rejects >=129, Quill rejects >=401, C rejects >=513.)

**Impact:** Low. A client/proxy behaving consistently against one implementation sees different validation results on another. Not a memory-safety or crash issue (all bounded). Could cause inconsistent acceptance if servers are mixed behind a load balancer.

**Reproducibility:** Deterministic.

**Remediation:** Choose one documented depth limit (and behavior) and apply it in all three; e.g., set `JSON_DEPTH_LIMIT = 400` in Rust and `JSON_MAX_DEPTH = 400` in C to match the runtime, or lower all to 128.

## NET-02 - Huge Content-Length returns 400 in Quill, 413 in C and Rust

**Severity:** Low (correctness)
**Location:**
- `apps/http_server/server.quill:12` `parse_i64`, `server.quill:246`-`252` (parse failure -> 400; value > limit -> 413)
- `apps/http_server/server.c:501` (`if (value > (MAX_BODY - digit) / 10)` -> treated as over limit -> 413 at `server.c:682`)
- `apps/http_server/rust_server.rs:231` (`Err(_) => 413`)

**Root cause:** Quill rejects a `Content-Length` that overflows signed 64-bit parsing as a syntax error (400), while C and Rust saturate/overflow-check to `payload too large` (413).

**Minimal repro:** `POST /echo HTTP/1.1` with `Content-Length: 999999999999999999999999999999999999` (or `18446744073709551616`).

**Expected/Actual:** Quill `HTTP/1.1 400 Bad Request`; C and Rust `HTTP/1.1 413 Payload Too Large`.

**Impact:** Low; error code inconsistency for malformed/hostile framing.

**Reproducibility:** Deterministic (`http_diff.py` cases `cl_huge`, `cl_u64overflow`; `http_fuzz.py` cases 106, 217).

**Remediation:** Align overflow handling: treat any numeric `Content-Length` that parses as digits but exceeds the max body as 413 in all three (i.e., parse with checked/unsigned accumulation and map overflow to 413).

## NET-03 - Header-error precedence differs with an oversized Content-Length

**Severity:** Low (correctness)
**Location:** C `server.c:634`-`692`; Quill `server.quill:215`-`252`; Rust `rust_server.rs:195`-`260`

**Root cause:** Servers validate headers in order and short-circuit: when an earlier/other header is malformed and `Content-Length` is over the body limit, Quill/C return 413 while Rust returns 400.

**Minimal repro (from fuzz):**
```text
GET /%68ealth HTTP/1.0
CONTENT-LENGTH:8193
Transfer-Encoding: 0
X Y: identity, identity
```
(Quill/C: 413; Rust: 400)
and:
```text
get /health HTTP/1.1
CONTENT-LENGTH:\t8193
 : 
content-length::0002
```
(Quill/C: 413; Rust: 400)

**Expected:** Consistent status when multiple request errors are present.

**Actual:** 413 (Quill, C) vs 400 (Rust).

**Impact:** Low; no framing difference, only error precedence. Could matter for monitoring/fingerprinting or clients that branch on status.

**Reproducibility:** Deterministic (`http_fuzz.py` cases 512, 774).

**Remediation:** Validate request line + all header syntax before applying body-size limits (return 400 for syntax errors, 413 only for well-formed oversized requests), consistently in all three.

## NET-04 - JSON string validation differs: lone surrogates and invalid UTF-8

**Severity:** Low (correctness)
**Location:**
- `runtime/quill_rt.c:3454` `qjv_string` (accepts invalid UTF-8 and lone `\uD800`-style escapes; only checks closing quote/escapes)
- `apps/http_server/server.c` minimal validator (`json_validate` region, ~lines 40-230) has no UTF-8 or surrogate-pair validation
- `apps/http_server/rust_server.rs` validator rejects lone surrogates and invalid UTF-8

**Root cause:** The Quill and C validators implement only JSON grammar, not Unicode scalar-value/UTF-8 well-formedness; Rust's validator enforces both.

**Minimal repro:** `POST /echo` with body `"\ud800"`, `"\udc00"`, or raw bytes `"\xc3\x28"` (invalid UTF-8).

**Expected:** One consistent validity policy for JSON request bodies.

**Actual:** Quill and C return 200 (accept); Rust returns 400 (reject). (Valid surrogate pair `\ud83d\ude00` accepted by all.)

**Impact:** Low. Parser-differential on malformed Unicode input; could matter if one validator is relied on to sanitize/normalize before another component. Not memory-unsafe (verified under ASan/UBSan).

**Reproducibility:** Deterministic (`http_diff.py` cases `json_lone_high`, `json_lone_low`, `json_bad_utf8`).

**Remediation:** Reject invalid UTF-8 and unpaired surrogate escapes in the Quill and C validators (accept only `\uD800`-`\uDBFF` immediately followed by `\uDC00`-`\uDFFF`, and validate UTF-8 sequences).

## NET-05 - Slow-connection resource exhaustion (design limitation)

**Severity:** Low / Informational (potential DoS against the demo server design)
**Location:**
- `apps/http_server/server.c:28` `#define WORKERS 4`, `READ_TIMEOUT_SECONDS 5`, `finish_connection` drain up to ~3.2s
- `apps/http_server/server.quill` (~500 ms inactivity timeout, 4 worker threads)
- `apps/http_server/rust_server.rs` (4 workers, ~2s read deadline, 300ms drain)

**Behavior confirmed:** All three servers handle one connection inline per worker (no accept-queue offload/event loop). Four slow clients holding a connection open without completing a request occupy all four workers until their read/drain deadlines expire; repeated slow connections stall healthy requests. C's post-error drain (`finish_connection`) can block up to ~3.2s on a client that does not close, versus ~300ms for Quill/Rust. Tested with slower/interleaved connections: service remained bound but stopped responding while the four workers were held.

**Expected:** Slow/idle clients should not block all request handling; worker time should be bounded by a short inactivity timeout or connections handled with nonblocking/timeout demux.

**Actual:** Bounded concurrency held by slow clients; service unavailable under sustained 4-connection slowloris-style traffic. This matches the documented simple worker model and is bounded by timeouts, so rated potential/low rather than a vulnerability.

**Reproducibility:** Deterministic.

**Remediation:** Cap per-connection total request time (not just per-read inactivity), shrink C's drain window, or move to a poll/epoll loop with per-connection state so slow clients do not occupy a worker.

**Also noted (low/informational):** C and Quill accept `HTTP/1.1` requests without a `Host` header; Rust rejects them. All responses use HTTP/1.1 with `Connection: close`.

---

# JSON Processor and Notes CLI Findings

Harnesses saved:
- `std_processor_diff.py` - 49 input/argv cases across Quill, C (ASan build), Rust (existing release build), comparing exit code, stdout, and parsed output JSON.
- `std_notes_diff.py` - 220 sampled task-file/config/command cases across Quill, C (ASan), Rust.
- `std_asan_fuzz.py` - 350 mutated/random inputs to the C processor and 350 task-file/config/command combinations to the C notes CLI under ASan+UBSan.

## STD-01 - Unicode trimming and case folding differ across implementations, changing group keys and aggregates

**Severity:** Low (correctness; output differs by implementation)
**Location:**
- Quill: `apps/json_processor/processor.quill:60`-`110` (`valid_record`), `processor.quill:151`-`157` (`.trim().lower()`, `.trim().upper()`)
- C: `apps/json_processor/processor.c:232`-`235` `is_trim_space` (only space, `\t`, `\r`, `\n`), `processor.c:240`-`307` `transform_string` (byte fast path for ASCII; else UTF-8 decode + `towupper`/`towlower` under C.UTF-8, single code point mapping only)
- Rust: `apps/json_processor/rust/src/main.rs:133`-`138` (`str::trim()`, `to_uppercase()`, `to_lowercase()` - full Unicode whitespace, full case mapping/expansion)

**Root cause:** The three versions use different Unicode semantics for `trim` and `to_lowercase`/`to_uppercase`. Quill's runtime maps case per code point (including expansions like `ß`->`SS`, `İ`->`i̇`, Greek final sigma), C maps a single `wchar_t` per code point under the current locale (so `ß`->`ß`, `İ`->`i`, `Σ`->`σ`), and Rust applies full Unicode default case mapping and Unicode whitespace trimming. Group keys are built from the transformed `group` string, so records can aggregate into different groups.

**Minimal repro (from `std_processor_diff.py`):** Input record group `\u00a0G\u00a0` (NBSP) with score >= min_score:
- Quill: group key `\u00a0G\u00a0` (NBSP kept)
- C: group key `\u00a0G\u00a0` (NBSP kept)
- Rust: group key `G` (NBSP trimmed)

Group `äöüß`:
- Quill: `ÄÖÜSS`
- C: `ÄÖÜß` (`towupper(ß)` cannot expand)
- Rust: `ÄÖÜSS`

Name `İSTANBUL`:
- Quill/Rust: `i̇stanbul` (2-codepoint lower i + combining dot)
- C: `istanbul`

Name `ΣΟΦΟΣ`:
- Quill/Rust: `σοφος` (final sigma)
- C: `σοφοσ` (Σ->σ everywhere)

Whitespace `\x0b`, `\x0c`, U+2003, U+3000:
- Quill/C: kept (not trimmed)
- Rust: trimmed

**Expected:** All three implementations apply the same normalization so equivalent inputs produce equivalent group names, counts, sums, and `kept` results.

**Actual:** Outputs diverge as above (exit codes and framing otherwise match).

**Impact:** Low. Results differ depending on which implementation runs; grouping keys may collide or split differently in mixed environments. No crash or memory issue.

**Reproducibility:** Deterministic.

**Remediation:** Specify one normalization policy and implement it identically in Quill/C/Rust. For example, keep ASCII-only trimming/case folding and document it, or implement full Unicode matching `str::trim`/`to_lowercase`/`to_uppercase` in the runtime (expansion-aware case mapping) and C (ICU/utf8 case-mapping tables).

## STD-02 - `-0`, lone-surrogate, and invalid-UTF-8 handling differ across implementations

**Severity:** Low (correctness)
**Location:**
- Rust: `apps/json_processor/rust/src/main.rs:46`-`58` (`id: i64`, `score: i64` via serde; `-0` parses as float and fails schema; serde rejects lone surrogates and invalid UTF-8)
- C: `apps/json_processor/processor.c` uses json-c (`json_type_int` accepts `-0` as int 0; json-c rejects invalid UTF-8 but accepts lone `\ud800` escapes)
- Quill: `apps/json_processor/processor.quill:101`-`106` uses `json.try_parse` (rejects lone surrogate, accepts invalid UTF-8; accepts `-0` as int 0)

**Root cause:** Different JSON parsers/scalar validation in each implementation.

**Minimal repro inputs (`std_processor_diff.py`):**

| Input | Quill | C | Rust |
|-------|-------|---|------|
| `{"id":-0,...}` (`id`/`score` `-0`) | 0 | 0 | exit 3 (schema/type error: `-0.0` not i64) |
| `"name":"a\ud800b"` (lone surrogate) | exit 3 invalid json | accepts (record parsed/processed) | exit 3 invalid input |
| Raw invalid UTF-8 byte in string (`a\xffb`) | accepts | exit 3 invalid json | exit 3 invalid input |

**Expected:** Identical accept/reject behavior for JSON inputs across the three implementations.

**Actual:** As table. All three returned exit code 3 for clearly malformed syntax (`{bad`, trailing garbage) and rejected big/overflow numbers.

**Impact:** Low. A file accepted by Quill or C may be rejected by Rust (and vice versa), and C's lone-surrogate acceptance conflicts with the Quill parser's stricter `try_parse` comment in `processor.quill:100` (which says try_parse enforces surrogate escapes - only Quill does).

**Reproducibility:** Deterministic.

**Remediation:** Pick strict RFC 8259 + Unicode scalar validation across all three (reject lone surrogates, invalid UTF-8, and treat `-0` consistently - either always integer 0 or always non-integer), and document the number model.

## Notes CLI (`apps/notes_cli`) - no confirmed defect

The 220-case differential (`std_notes_diff.py`) found only one benign difference in written task files after `add`: Rust (`tasks_rs`) serializes object keys alphabetically (`done,id,priority,tag,title`), while Quill and C write keys in fixed order (`id,title,priority,done,tag`). JSON semantics and all compared exit codes, stdout, and file contents otherwise matched across the sampled cases (commands: add/list/done/remove/stats/validate/export, invalid file/config variants, numeric edge cases). Not reported as a finding.

---

# Sanitizer Results

| Target | Build | Inputs | Result |
|--------|-------|--------|--------|
| C HTTP server (`server.c`) | `gcc -O1 -g -fsanitize=address,undefined -fno-omit-frame-pointer` | ~900 (700 generated/mutated raw HTTP requests + 200 random byte streams) | No ASan/UBSan reports (`asan_c.log` empty) |
| Quill HTTP server (`server.quill`) | `quill build --cc asancc --debug --emit-c` (gcc ASan+UBSan wrapper) | ~900 (same corpus) | No ASan/UBSan reports (`asan_q.log` empty) |
| C `json_processor` | gcc ASan+UBSan, `-ljson-c -lm` | 350 structured mutations/truncations/random splices of JSON seeds + argv variants | No reports |
| C `notes_cli` (`tasks`) | gcc ASan+UBSan, `-ljson-c -lm` | 350 mutated task/config inputs x sampled commands | No reports |

No crashes, out-of-bounds accesses, use-after-free, or undefined-behavior diagnostics were observed. This does not prove absence of memory-safety issues, only that these corpora did not trigger any.

---

# Coverage and Gaps

**Covered:**
- HTTP: request line, method/target/version, request-target encoding, HTTP/1.0 vs 1.1, missing Host, header syntax (obs-fold, tabs, colon forms, NUL/high-byte values, oversized header 8192/8193, invalid names), Content-Length edge cases (+/-/leading zeros/whitespace/overflow/duplicates), Transfer-Encoding variants (chunked, identity, casing, lists, TE+CL), truncated bodies, pipelined/trailing bytes, 8192/8193 bodies, JSON validator boundaries, slowloris behavior, ASan/UBSan.
- SSG: content traversal via backslash directory names, output symlink, template symlink (page template and source reading), build continuation after template walk errors, basic successful build paths.
- JSON processor: schema validation, integer overflow boundaries, min_score parsing, whitespace/case Unicode behavior, escape/control chars, duplicate keys, `-0`, big numbers/floats/exponents, BOM, NUL, invalid UTF-8, lone surrogates, depth boundaries (129/400/401/1000), group ordering, atomic write behavior on write failures, ASan/UBSan fuzz.
- Notes CLI: add/list/done/remove/stats/validate/export, config/file malformed variants, numeric id/priority edges, ASan/UBSan fuzz.

**Not covered / gaps:**
- Did not test real reverse proxies, HTTP/2, TLS, or production deployment hardening; findings are for the standalone servers as implemented.
- Concurrency was probed only for slow-client worker exhaustion and the SSG worker-pool path; no systematic race testing (e.g., concurrent builds, lock contention, atomic-rename races) was performed beyond single-process runs.
- SSG tests focused on the default `jobs=1` path for reproduction; the worker-pool path shares `render_job` and `walk_files` but was not exhaustively exercised under `--jobs > 1`, `--incremental`, `--clean`, or symlinks in `static/`/`content/` other than the reported cases. Partial-include (`{{> ...}}`) traversal via symlinked directory was identified by code inspection but not separately run as a PoC (same root cause as SSG-03).
- Only `processor.c` and `cli.c` (plus both servers) were sanitizer-built; Quill and Rust `json_processor`/`notes_cli` were tested via differential runs only, not under ASan/Miri.
- Not tested: extreme file sizes (multi-GB), disk-full conditions, permission-denied edge cases, Windows path semantics, or malicious locale settings.
- Did not read other agents' findings or audit docs; any overlap with other reports is coincidental.
- Timing measurements for slowloris are approximate and environment-dependent; no packet-level measurement of the drain windows was made.

---

# Reproducing

All PoC and harness files live under `/path/to/quill/redteam/pocs/network/`:

| File | Purpose |
|------|---------|
| `ssg01_backslash_traversal.sh` | SSG-01 PoC (self-contained temp site; cleanup on exit) |
| `ssg02_out_symlink.sh` | SSG-02 PoC |
| `ssg03_template_symlink.sh` | SSG-03 PoC |
| `http_diff.py` | 84-case targeted differential across Quill/C/Rust servers (expects built servers in `/tmp/quill/redteam_network/http`) |
| `http_fuzz.py` | Structured raw-request fuzzer (1200 cases) |
| `std_processor_diff.py` | JSON processor differential |
| `std_notes_diff.py` | Notes CLI differential |
| `std_asan_fuzz.py` | ASan/UBSan fuzz of C processor and notes CLI |

The SSG PoCs default `SSG_BIN` to `/path/to/quill/ssg/src/.quill/main` (overrideable via environment). They create all files under `/tmp/quill` and remove them on exit.
