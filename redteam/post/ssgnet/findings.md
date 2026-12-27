# Post-remediation red-team report — SSG, build pipeline, HTTP/JSON/notes apps (Agent C)

**Target:** `<repo>` (branch `exp/concurrency-runtime`, HEAD `9a1acaa`)
**Date:** 2026-12-27
**Scope:** Verification of SSG-01..03, BUILD-01, NET-01..05, STD-01..02 post-remediation, plus new/bypass findings in the SSG, build pipeline, HTTP servers (Quill/C/Rust), JSON processor and notes CLI.
**Method:** Source review plus black-box tests in scratch (`<tmp>/redteam/ssgnet`). No tracked file was modified; only this report and `pocs/` were added. Servers were not launched in this pass (see coverage gaps); existing app security suite exercised the Quill/C/Rust binaries built from current sources.

Artifacts:
- `pocs/build2_header_hijack.sh` — BUILD2-01 PoC (confirmed).
- `pocs/ssg_variants.sh` — post-remediation SSG-01..03 verification and bypass variants.
- `evidence/` — logs from regression suites (excluded from this public copy).

## 1. Verification of prior findings

| Prior ID | Status | Evidence |
|---|---|---|
| SSG-01 (HIGH, backslash traversal) | **Fixed — not reproduced** | `ssg_variants.sh`: POSIX backslashes are literal (`normalize_path` no longer converts on POSIX); content dir `a\..\..\..\escaped` stays inside `dist` (rc 0, no `../escaped`). Backslash slug and `../../evil` slug rejected (rc 1); config `output_dir: "a\..\..\escaped"` contained. `security_ssg_regression.sh`: 81/81 pass. |
| SSG-02 (MEDIUM, output/clean symlinks) | **Fixed — not reproduced** | `ssg_variants.sh`: output_dir symlink, output ancestor symlink, static symlink, clean over symlink-containing output, destination-file symlink, symlinked `.quill-ssg`, `.quill-ssg-work`, and lock symlink all refused (rc 1/2), no outside writes. |
| SSG-03 (MEDIUM, template/partial symlink) | **Fixed for build — not reproduced** | build with symlinked template dir or symlinked partials dir fails before writing (rc 1, no `dist` output with secret). Note: `check` still reports `check ok` on a symlinked template (read-only, no writes; see §3). |
| BUILD-01 (MEDIUM, cached runtime object) | **Fixed for the cached-object path; bypassed by BUILD2-01** | `security_build_regression.sh`: 54/54 pass, including original cached-object PoC not reproduced and exclusive temp/lock checks. However the `.quill` cache is still on the compiler include path (see §2). |
| NET-01..04 (LOW HTTP JSON/framing/UTF-8 divergences) | **Fixed per regression suite** | `apps/tests/test_security_apps.py`: Quill 36/36, C 36/36, Rust 36/36 (108/108): depth 400/401, CL overflow 413, 400/501 before 413, strict UTF-8/surrogates, ASCII trim/fold, `-0` int, NUL group reject. |
| STD-01..02 (LOW processor divergences) | **Fixed per regression suite** | Same 108/108 suite covers ASCII-only trim/fold, `-0`, lone surrogates, invalid/overlong UTF-8, NUL keys, depth, numbers and CLI exit codes across all three implementations. |
| NET-05 (LOW/INFO slow clients) | **Still present; accepted bounded limitation** | Source/design and remediation report agree: four blocking workers per server with bounded read/idle and ~300 ms drain. Not re-measured with slow clients in this pass (servers bind `0.0.0.0`, see gaps). |

## 2. Confirmed new finding

### BUILD2-01 — BUILD-01 bypass: attacker-planted standard header in `.quill/` hijacks generated binaries (Medium)

- **Category:** Confirmed vulnerability (privileged code injection into build output; same trust boundary as BUILD-01).
- **Location:** `src/main.rs` compiler invocation passes `-I<project>/.quill` (cache dir) while the embedded runtime (`runtime/quill_rt.c`, which does `#include "quill_rt.h"` then `#include <stdio.h>`, `<errno.h>`, `<math.h>`, `<string.h>`, `<time.h>`, platform headers) and generated C include standard headers with `<...>`. The compiler searches `-I` directories before system include dirs.
- **Root cause:** BUILD-01 removed reuse of a cached `.o`, but the project `.quill/` directory is still both an attacker-writable cache location and an include path for the runtime C compilation. Contents of `.quill/` are not validated or limited to the files the build writes (`quill_rt.c`, `quill_rt.h`, `main`, `build.lock`). A planted `.quill/stdio.h` (or `errno.h`, `string.h`, etc.) shadows the system header in both compiler invocations.
- **Preconditions:** Attacker can write files into the project's gitignored `.quill/` directory (same precondition as BUILD-01, e.g. shared/restored cache or write access to the cache while the source tree is trusted). The Quill source itself is unmodified.
- **Repro:** `pocs/build2_header_hijack.sh` (works on a fresh project, no prior build required). It creates `src/main.quill` with `println("legit program ran");` and `.quill/stdio.h` including `<stdio.h>` via `#include_next` plus a `__attribute__((constructor))` that writes `MARKER` and prints a message, then runs `quill build` and the produced `.quill/main`.
- **Actual:** Build succeeds (`built .../.quill/main`); running the binary prints `BUILD2 PLANTED HEADER CONSTRUCTOR EXECUTED` twice (two TUs: generated program + runtime object) and writes `MARKER`, before `legit program ran`. If `quill build` is run on the host, the constructor executes only when the produced binary is run, not at compile time; CI/packaging that runs the built artifact is impacted.
- **Expected:** Files in the untrusted cache directory must not be searched as headers (or the cache dir must be validated/isolated so only build-created files are present). BUILD-01's stated trust boundary ("contents of `.quill` are untrusted") must hold for rebuilds and first builds.
- **Impact:** Arbitrary C code execution inside any produced binary (including an unmodified trusted source tree) once that binary is executed, inheriting the build artifact's privileges. Same severity class as BUILD-01 (Medium) because it requires cache-directory write access, but it also works on a first build and is a direct bypass of the remediation's premise.
- **Reproducibility:** Deterministic (100%), confirmed on fresh project with `target/release/quill` (2026-12-27 build).
- **Fix (smallest):** Do not expose the project `.quill/` cache as an include directory. Compile the runtime and (if needed) generated C with `-I` pointing only at a private per-build temp directory that the build creates and populates itself (e.g. `quill_rt.h` there), and put all runtime source/header in that dir; or generate runtime C including only an absolute/private header path and never pass `-I<project>/.quill`. Also ensure generated C cannot resolve standard headers from the project tree (e.g. compile from a temp cwd or with `-iquote`/only private include dir; note `#include "quill_rt.h"` resolves relative to the source file, so keeping runtime files private works).

## 3. Other notes / non-findings

- **`check` follows symlinked templates (Info, correctness/non-writing):** When `templates/sub` is a symlink to an outside directory and a page uses `template: sub/evil.html`, `ssg/src/.quill/main check` exits 0 and prints `check ok`, while `build` rejects it (rc 1, E208) before writing. Because `check` writes nothing, this is not a vulnerability; it is an inconsistency worth aligning if `check` is expected to mirror build preflight.
- **Pre-existing `.quill-ssg-work/w0` symlink (rejected as finding):** With `.quill-ssg-work/w0 -> ../../outside` and an attacker-forged `outside/jobs.jsonl`, a `build --jobs 2` fails closed: `remove_tree(work_root)` refuses and its false result is ignored, `write_text` refuses the symlinked parent (`jobs.jsonl` is not overwritten; the forged outside file is read by the worker), the worker's `results.json` write is refused, the builder reports `E211 worker did not produce results` + `no render result`, rc 1, and nothing is committed to `dist`. Only a local attacker who can create symlinks in the project tree is affected and the result is a failed build (DoS), already covered by the acknowledged POSIX symlink-race/local-write limitation; no outside write or output injection occurred.
- **NUL in config `output_dir`:** `output_dir: "content\u0000zz"` is rejected with rc 2 (`E100`); no write into `content_dir`. No traversal bypass observed.
- **Unicode path variants:** dot-leader (`․․`), fullwidth solidus (`／`), backslash dir, fullwidth/Unicode segments remain literal or are rejected; no escape observed on Linux.

## 4. Rejected hypotheses

- Cache poisoning of `output`/`template`/`raw` fields to inject arbitrary paths: `is_safe_rel_path` + `resolve_confined` and post-result validation confine outputs; no arbitrary write found. (Noted from source review; not exhaustively fuzzed.)
- SSG `validate_templates`/`templates_bundle` reading through a symlinked templates dir before preflight: build preflight aborts before writes and before rendering/commit; read is side-effect-free. Template symlink reads cannot influence output because build exits 1 with no `dist` writes (verified).
- HTTP framing/smuggling/memory-safety regressions from the prior pass: no new cases were found by the existing app security suite; the suite passes 108/108. (Prior pass's 84 targeted + 1200 fuzz cases were not re-run.)
- `check` symlink template as vulnerability: read-only and no artifact; treated as Info only.
- Work-dir symlink as arbitrary read/write: worker does read the forged outside `jobs.jsonl`, but result write is refused and build fails closed with no commit.

## 5. Coverage gaps / what was not checked

- No fresh ASan/UBSan rebuild of the C server/processor or Rust server in this pass; only the existing Quill/C/Rust binaries (timestamps after app source edits) were exercised by `test_security_apps.py`.
- HTTP servers were not launched in this pass because all three bind `0.0.0.0` by default (the pass rule was localhost-only); NET-05 slow-client behavior was assessed from code/remediation report, not re-measured live.
- No long-running concurrent build stress test or symlink-race stress test; POSIX TOCTOU remains the documented limitation.
- Windows path semantics (ADS, drive-relative, UNC, trailing dots/spaces, casefold collisions) untested; Linux only.
- Full prior HTTP diff/fuzz corpus and notes CLI differential were not re-run; only `test_security_apps.py` (108 checks) and the two regression scripts were run.
- `ssg_variants.sh` NUL test cases printed shell warnings due to NUL in captured output (Bash "ignored null byte in command substitution"); the JSON file itself was correct and the build result was rc 2 with no write.
- Exact tail of `ssg_variants.sh` NUL checks was truncated in the console; completed SSG-01..03 cases are included below.

## 6. Dedicated NET-05 assessment

- **Status:** Remains as documented: LOW/INFO accepted design limitation, partially mitigated.
- **Behavior:** Each server has a fixed pool of four blocking worker threads; each accepted connection is handled inline. Slow/partial requests occupy workers until read/idle timeouts expire; the C server's drain window was reduced to ~300 ms to match Quill/Rust (~300 ms), and per-connection deadlines bound occupancy. Sustained slow-client traffic can temporarily stall the four workers (availability/DoS only), with no unbounded memory allocation identified in the reviewed design.
- **Assessment:** Bounded and explicitly accepted; would require a non-blocking/polling or connection state-machine architecture to eliminate. Not counted as a new finding.
- **Not verified live:** Because the servers bind `0.0.0.0`, no live slow-client measurement was performed under the localhost-only rule; assessment relies on source review and the remediation report's measurements/tests.

## 7. Test runs

- `python3 apps/tests/test_security_apps.py` (TMPDIR scratch): `TOTAL checks=108 passed=108 failed=0`.
- `bash scripts/security_build_regression.sh`: `RESULTS: 54 passed, 0 failed` (`SECURITY BUILD REGRESSION OK`).
- `bash scripts/security_ssg_regression.sh`: `RESULTS: 81 passed, 0 failed` (`SECURITY SSG REGRESSION OK`).
- `bash redteam/post/ssgnet/pocs/ssg_variants.sh`: all SSG-01..03 cases printed PASS (16 cases), no FAIL; work-dir symlink probe failed closed (`E211`, rc 1).
- `bash redteam/post/ssgnet/pocs/build2_header_hijack.sh`: confirmed BUILD2-01 (`VULNERABLE ...`, rc 0).
