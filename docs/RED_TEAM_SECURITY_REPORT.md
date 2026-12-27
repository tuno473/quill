# Quill Red-Team Security Assessment

**Target:** `<repo>` (branch `exp/concurrency-runtime`, HEAD `91db288`)
**Protected comparison repository:** `<baseline-repo>` (left untouched)
**Date:** 2026-12-27
**Type:** Authorized adversarial white-hat assessment with minimal, reproducible proofs of concept

---

## 1. Executive summary

This assessment covered the Quill compiler and C code generator, the C runtime (`runtime/quill_rt.c`), the static site generator (`ssg/`), the HTTP servers, the JSON processor and notes CLI (Quill/C/Rust variants), and the build pipeline in `src/main.rs`. Work was done by three independent attack agents with disjoint scopes plus a later blind verifier; the lead independently reproduced the serious findings and added one build-cache finding.

**Bottom line: the project is not secure against hostile build inputs or untrusted content/project trees.** The assessment confirmed **3 High**, **5 Medium**, **9 Low** findings and **1 informational design limitation**, and additionally documented one lead-discovered Medium build-cache issue. The most serious results are:

1. **CMP-01 (High)** — A module filename is copied verbatim into generated C identifiers. A file with a crafted name (newlines and C syntax) injects arbitrary C into the generated source; a blind verifier built a full native constructor payload and the resulting binary executes it after a **clean exit-0 build**. The lead independently reproduced this on a fresh copy.
2. **RT-01 (High)** — Dropping deeply nested arrays/structs recursively overflows the C stack and crashes with SIGSEGV (exit 139 at 8 MB stack; ASan reports stack-overflow). Reachable from ordinary Quill source using recursive data types.
3. **SSG-01 (High)** — A `content/` directory name containing backslashes and `..` is normalized into real traversal segments, causing the SSG to create directories and write `index.html` files outside the site root with exit 0.
4. **SSG-02 / SSG-03 (Medium, escalations confirmed)** — Output-directory and template/content symlinks are followed. Beyond the original direct-symlink PoCs, a blind verifier and the lead reproduced **symlinked ancestor directories**: `--clean` deleted a file inside an external directory while writing output there (exit 0), and external content/template directories were read and rendered with exit 0 while bypassing the symlink policy. A pre-existing output file symlink can also be overwritten to an external file.
5. **CMP-04 (Medium)** — Debug `--debug` `#line` emission does not escape newlines in the source filename, allowing preprocessor directive injection / malformed generated C (build-time failure). Full native code execution was **not** achieved on this path in tested experiments.
6. **RT-02 (Medium)** — Release builds compile out JSON indirect-cycle checks; cyclic JSON graphs are silently leaked (LSan: 304 bytes in 6 allocations). No UAF or corruption was observed.
7. **BUILD-01 (Medium, lead finding)** — The cached runtime object `.quill/quill_rt_<mode>_<cc>_<hash>.o` is accepted based on existence only. A planted object is linked into binaries built from unmodified source, executing attacker native code. Precondition: write access to the project `.quill/` cache (which is gitignored).
8. Nine Low correctness/interoperability defects (macro capture, exported-symbol collisions, invalid UTF-8 JSON acceptance, HTTP server differentials, Unicode/case/parser differences across implementations).

Several important areas held up under adversarial testing: lexer/parser fuzz cases caused no panics or hangs; targeted borrow/escape unsoundness attempts were clean under ASan/UBSan; HTTP request-smuggling/framing tests (84 targeted + 1200 structured fuzz requests) showed no framing divergence; ASan/UBSan runs over HTTP servers, C JSON processor, and C notes CLI (thousands of cases) reported nothing; TSan harnesses for concurrent join/slot reuse and shared refcount/TLS pools were clean. Those negative results are bounded by the coverage gaps in Section 9.

---

## 2. Agents, concurrency, and organization

### 2.1 Concurrency limit observed
- Three attack subagents were started on the first turn in parallel and all were accepted.
- A fourth (blind verification) subagent was accepted only after the three earlier agents completed. The observed practical concurrency cap was therefore **3 concurrent subagents**; whether a 4th would be admitted while 3 are still running was not tested.
- Total spawned: **4 subagents** (3 attack + 1 blind verifier). The lead performed independent reproduction, source review, and BUILD-01 research directly.

### 2.2 Subagent roster and scopes

| Agent | Session ID | Scope | Report |
|---|---|---|---|
| Compiler / codegen attack | `<session>` | Lexer, parser, transform/macros, HIR construction/checking/borrow analysis, C codegen, CLI compiler paths | `redteam/findings/compiler.md` |
| Runtime memory / concurrency attack | `<session>` | `runtime/quill_rt.c/.h`: strings, refcounts, pools, arrays, maps, JSON, I/O, threads, sockets, release flags | `redteam/findings/runtime.md` |
| Network / SSG / filesystem attack | `<session>` | SSG path handling/symlinks, HTTP servers (Quill/C/Rust), JSON processor and notes CLI differentials, sanitizer fuzzing | `redteam/findings/network.md` |
| Blind independent verifier | `<session>` | Fresh independent check of the three high-severity areas only; prompt gave source coordinates and PoC locations but **no conclusions**; did not read `redteam/findings/`; rebuilt compiler and SSG from source in scratch | Returned directly to lead (summary in Section 8) |
| Lead (this agent) | — | Coordination, independent reproduction of CMP-01/CMP-04/RT-01/SSG-01/SSG-02/SSG-03, build pipeline review, BUILD-01 discovery and PoC, final consolidation | This report + `redteam/findings/build.md` |

Agents were instructed not to modify `<baseline-repo>` or tracked files of `<repo>`, and to use `<tmp>` for scratch. That was observed: the only additions to the working repository are `redteam/` and this report (plus `redteam/findings/build.md`).

---

## 3. Areas inspected

- **Compiler front end:** `src/lexer.rs`, `src/parser.rs`, `src/ast.rs`, `src/transform.rs`, `src/hir/{collect,check,mono,exhaust,verify,analysis,ty}.rs`, `src/fmt.rs`, `src/lint.rs`, `src/lsp.rs`, `src/main.rs` compiler/build/test commands.
- **Code generation:** `src/codegen/{mod,hir_gen,expr,stmt}.rs` — identifier construction, signatures, `#line`/debug emission, temporary/move handling, prologue and runtime helper inclusion.
- **Runtime:** `runtime/quill_rt.c` and `runtime/quill_rt.h` — string/refcount/pool implementation, arrays, maps, JSON parse/validate/serialize/cycle/release, filesystem and atomic-write helpers, threads and TLS pools, sockets, build-mode flags.
- **SSG:** `ssg/src/{util,pages,builder,template,worker,config,markdown,frontmatter,main}.quill` — path normalization, symlink checks, template/partial resolution, output path validation, job writing, error handling.
- **Applications:** `apps/http_server` (Quill, C, Rust), `apps/json_processor` (Quill, C, Rust), `apps/notes_cli` (Quill, C, Rust), plus differential/fuzz harnesses.
- **Build pipeline:** `src/main.rs` build lock, `write_atomic`, runtime source verification, cached runtime object logic, generated C output path, `cmd_test` staging, `.gitignore`.

---

## 4. Methodology and tools

- **Source review:** line-level inspection of the components above, tracing attacker-controlled data from filenames/content/config into generated code, filesystem paths, C identifiers, and runtime calls.
- **Targeted PoCs:** minimal scripts/programs against fresh scratch directories; all compiler/build commands run with timeouts.
- **Dynamic tools:** `cargo build --release` from source; `gcc`/`clang` with `-fsanitize=address,undefined` (ASan/UBSan), LeakSanitizer (`detect_leaks=1`), ThreadSanitizer; `gdb` backtraces; raw-socket Python differential/fuzz harnesses; `timeout`; `ulimit -s 8192` for stack-limit tests.
- **Independent verification:** a blind verifier rebuilt the compiler and SSG from source in `<tmp>/verify_agent`, examined only source coordinates and PoC inputs, and reproduced or falsified each high-severity area without seeing the attack agents' conclusions. The lead then freshly re-checked the verifier's strongest new claims (CMP-01 code execution, SSG-02 ancestor-symlink `--clean`, SSG-03 ancestor-symlink read).
- **Constraints:** no production source or test files were modified to fix findings; PoCs and reports live under `redteam/`; scratch data under `<tmp>`. The protected repository `<baseline-repo>` was never modified (verified clean at `8ef6d4919e729264c18dab42f7c3fc1359b09bdb`).

---

## 5. Confirmed vulnerabilities by severity

Severity labels reflect demonstrated impact **and preconditions**. Where a finding requires an attacker-controlled filename, symlink, or writable cache directory, that precondition is stated explicitly.

### 5.1 High

#### CMP-01 — Module filename injected verbatim into generated C; arbitrary native code in built binary

- **ID / Severity:** CMP-01 / **High** (build-time C injection; requires a build that imports a module with an attacker-controlled filename).
- **Location:** `src/main.rs:314` (module stem derived via `trim_end_matches(".quill")`, no validation); `src/codegen/mod.rs:18-31` (`c_type_name`/`c_fn_name` concatenate raw module string into C identifiers); `src/hir/collect.rs:235,272,340,349` (struct/enum/function `c_name`); `src/codegen/hir_gen.rs` signature/definition emission.
- **Root cause:** The module name is treated as an opaque string and pasted into C identifiers. A newline in the filename terminates the generated declaration/definition line, letting the rest of the filename become C source or preprocessor directives.
- **Preconditions:** A project built by Quill imports a module file whose name is attacker-controlled. No special flags required; normal `quill build`. The module body itself can be benign.
- **Minimal reproduction:**
  - Existing PoCs: `redteam/pocs/compiler/cmp01-module-name-injection/hyphen/` and `.../newline/repro.py` (injects `#error PWNED_BY_MODULE_NAME`).
  - Independent verifier constructed a full payload at `<tmp>/verify_agent/cmp_tests/rce_mod2`: module stem
    `x(void);\n#ifndef Q_PWN\n#define Q_PWN\n__attribute__((constructor)) static void pwn(void) { system("touch PWNED_RCE"); }\n#endif\nstatic int64_t `
    imported normally from `main.quill`; the module body defines an ordinary `fn foo() -> int { return 7; }`.
    Running `quill build --emit-c main.quill` exits **0**, and running `.quill/main` creates `PWNED_RCE` before `main`.
  - Lead reproduced this freshly by copying the test directory, deleting `.quill` and the marker, rebuilding (rc 0) and running (marker present).
- **Expected vs actual:** Expected module names to be rejected or encoded into inert C identifiers. Actual: raw filename text appears in `.quill/<entry>.c`; gcc executes injected preprocessor directives, and crafted text yields injected C declarations/definitions with a clean exit-0 build and executable native code.
- **Security impact:** Arbitrary native code compiled into the resulting binary / during the C compile step. Most relevant when a build consumes untrusted filenames/content (CI building untrusted repos, archives, generated projects, shared module drops). Note: fully untrusted Quill source already has FFI-like surface via `extern fn` (the verifier confirmed `extern fn getpid() -> int` compiles), so in a scenario where the attacker already controls source contents this is not necessarily a new privilege boundary; it is nevertheless an unconditional, silent code-generation injection through a filename with no diagnostic and exit 0.
- **Reproducibility:** 100% deterministic; verified by attack agent, blind verifier, and lead.
- **Remediation:** Validate module names at load time (restrict to `[A-Za-z0-9_]`, reject others with a diagnostic) **and/or** apply an injective encoding of arbitrary bytes in both `c_type_name`/`c_fn_name` and all places emitting module-derived C identifiers. Add regression tests for `-`, spaces, newlines, `#`, quotes, non-ASCII names.
- **Evidence:** `redteam/findings/compiler.md` (CMP-01); generated `.quill/main.c` lines 149–164 showing `#error`; verifier `.quill/main.c` lines 151–156 and 165–170 showing injected constructor and clean build/run; lead fresh rebuild rc 0 and marker YES.

#### RT-01 — Recursive cleanup of nested arrays/structs overflows the C stack

- **ID / Severity:** RT-01 / **High** (memory-safety/availability: deterministic process crash from language-legal source).
- **Location:** `runtime/quill_rt.c:1857-1863` (`q_elem_release`), `runtime/quill_rt.c:1899-1908` (`q_arr_release`), generated struct drop hooks (e.g. `q_drop_<Struct>`).
- **Root cause:** `q_arr_release` calls `q_elem_release` for each element; for arrays and struct elements, `q_elem_release` calls `q_arr_release` or a generated drop hook that calls `q_arr_release` again. Each nesting level consumes C stack frames, with no depth limit or explicit worklist (unlike `q_json_release`, which uses an explicit stack).
- **Preconditions:** A Quill program (or C API user) creates a sufficiently deep value with a recursive struct/array type (e.g. `struct Node { child: [Node] }`) and normal scope teardown occurs with a finite C stack. Depth can be controlled by data/arguments.
- **Minimal reproduction:** `redteam/pocs/runtime/rt_deep_array_release.quill`; build with the release compiler and run under `ulimit -s 8192`:
  - `target/release/quill build redteam/pocs/runtime/rt_deep_array_release.quill`
  - depth 200,000 exits 0; depth 300,000 gets SIGSEGV (exit 139). The crash occurs after construction, during end-of-scope cleanup.
  - Verifier variant `deep_nodrop.quill`: depth 640,000 with `exit(0)` before teardown succeeds (rc 0), while depth 320,000 with normal teardown crashes (rc 139), isolating the fault to recursive drop.
  - `redteam/pocs/runtime/rt_arr_release_deep.c` reproduces the same stack overflow with the runtime alone; ASan reports `stack-overflow` in `q_arr_release` at `runtime/quill_rt.c:1902`.
- **Expected vs actual:** Expected graceful cleanup or controlled error. Actual: C stack exhaustion and SIGSEGV; ASan stack-overflow backtrace repeating `q_arr_release` → `q_elem_release` → generated `q_drop_*` cycle.
- **Security impact:** Denial of service / process abort for Quill programs that process untrusted nested input; crash occurs at teardown, potentially far from the data source. Not memory corruption beyond stack exhaustion; no code execution demonstrated.
- **Reproducibility:** Deterministic at a fixed stack limit and sufficient depth; threshold varies with compiler flags and stack size.
- **Remediation:** Replace recursive container release with an explicit worklist like `q_json_release`, including destruction of struct/array fields via a visitor/hook protocol; add an interim nesting-depth guard that panics cleanly; add regression tests for deep recursive cleanup in debug and release builds and under ASan.
- **Evidence:** `redteam/findings/runtime.md` (RT-01); lead reproduction exit 139 at 300,000 / exit 0 at 200,000; verifier gdb backtrace and ASan stack-overflow output.

#### SSG-01 — Backslash directory name in `content/` becomes `..` traversal and writes outside site root

- **ID / Severity:** SSG-01 / **High** (external directory creation and `index.html` file writes outside the site root; constrained output names as demonstrated).
- **Location:** `ssg/src/util.quill:61` (`normalize_path` does `p.replace("\\", "/")`), `ssg/src/util.quill:107` (`dir_name`), `ssg/src/pages.quill:211,143,157,261` (`output_rel` construction), `ssg/src/builder.quill:212` (join with `out_abs`). `ssg/src/config.quill:154` has `is_safe_rel_path`, but it is not applied to per-document output paths.
- **Root cause:** On POSIX, backslash is a valid filename character. `walk_files` returns a raw directory name such as `a\..\..\..\escaped`. `normalize_path` replaces backslashes with `/`, producing `a/../../../escaped` with real `..` segments. `dir_name` then yields a section path with traversal, and output joining/writing follows `..` outside the site. The hidden-file check operates on the raw segment (which does not start with `.`), so it passes.
- **Preconditions:** Build runs on Linux/POSIX; content tree contains a directory whose name includes backslashes and `..` components (e.g., from an untrusted archive/checkout/content drop). Default `output_dir` and `incremental:false` suffice.
- **Minimal reproduction:** `bash redteam/pocs/network/ssg01_backslash_traversal.sh` (self-contained; creates `site/content/a\..\..\..\escaped/pwn.md` and runs SSG). Observed: build exits **0**, and writes `<tmp>/ssg01.XXXXXX/escaped/pwn/index.html` and `.../escaped/index.html` outside `site/`. Lead reproduced the same output.
- **Expected vs actual:** Expected directory names treated literally or rejected, all output inside `output_dir`. Actual: directories created and `index.html` files written outside the site root with zero diagnostics.
- **Security impact:** A crafted content directory can create arbitrary directories and overwrite/create `index.html` (and section `index.html`) files anywhere the build user can write, using page/template-controlled content. Demonstrated file names are constrained to index/page outputs, but that is sufficient to clobber sites or plant files outside the project.
- **Reproducibility:** 100% deterministic.
- **Remediation:** Do not reinterpret filesystem names as path separators on POSIX (only normalize config paths if necessary); reject directory/page names whose normalized form contains `..` or leading `/`; validate every `output_rel` with `is_safe_rel_path` in `build_pages`; assert lexically that the final joined output path stays under `out_abs` before writing; emit a fatal error otherwise.
- **Evidence:** `redteam/findings/network.md` (SSG-01); lead run showing `build ok ... (0 errors)` and `escaped/pwn/index.html`; verifier reproduction (`site1`, exit 0, `INDEX Escaped`, `PAGE Escaped` where setup controlled page/template outputs). Note the verifier's different page output names vs. lead's PoC reflect different template frontmatter, not a different bug.

### 5.2 Medium

#### CMP-04 — Debug `#line` emission allows newline/preprocessor injection through source filename

- **ID / Severity:** CMP-04 / **Medium** (debug builds only; requires attacker-influenced entry filename; demonstrated directive execution/build failure, not code execution).
- **Location:** `src/codegen/hir_gen.rs:185-199` (`emit_debug_line` escapes `\` and `"` but emits newlines/CRs verbatim inside `#line N "..."`); `src/main.rs:575` (output C filename derived from entry stem).
- **Root cause:** A filename containing a newline closes/breaks the `#line` string literal and introduces attacker-controlled lines into the generated C preprocessed by the C compiler.
- **Preconditions:** Build invoked with `--debug` and the entry source filename contains a newline/CR (attacker-controlled in the same supply-chain scenarios as CMP-01).
- **Minimal reproduction:** `python3 redteam/pocs/compiler/cmp04-debug-line-injection/repro.py`. Creates `d\n#error DBG_INJECT\n.quill` and runs `quill build <file> --debug --emit-c`. Observed generated C emits `#line 1 "d` (unterminated string) and gcc executes `#error DBG_INJECT`; Quill reports `C backend failed (this is a compiler bug)`, exit 1.
- **Expected vs actual:** Expected filename controls escaped/rejected so `#line` stays one valid directive; actual malformed C and preprocessor directive execution. The blind verifier additionally attempted a constructor payload via a root filename with `--debug`; gcc rejected the unterminated string and **no binary was produced**, so clean code execution was not achieved on this path. Without `--debug`, the filename is not emitted and the build succeeded.
- **Security impact:** Build-time denial of service / arbitrary preprocessor directive injection into the C compiler's input during debug builds. Not shown to yield a runnable code-execution payload due to the broken string literal; still a real injection and build-failure bug.
- **Reproducibility:** 100% deterministic.
- **Remediation:** Escape `\n`, `\r`, and other control/non-printable characters in `emit_debug_line` (or filter the filename); validate the emitted `#line` is a single well-formed C directive; add regression tests with newline/CR filenames under `--debug`.
- **Evidence:** `redteam/findings/compiler.md` (CMP-04); lead run of `repro.py`; verifier root-filename debug test (exit 1, no binary).

#### RT-02 — Release builds accept cyclic JSON graphs and leak them silently

- **ID / Severity:** RT-02 / **Medium** (resource-safety in release; memory leak, no corruption observed).
- **Location:** `runtime/quill_rt.c:3841-3857` (`#ifndef NDEBUG` guards in `q_json_obj_set`/`q_json_arr_push`); release flags in `src/main.rs` (`-DNDEBUG`).
- **Root cause:** Indirect-cycle detection is compiled out with `NDEBUG`. Reference-counted JSON nodes in a cycle retain incoming references from each other, so dropping all external references never brings counts to zero; the whole cycle leaks. Serialization later hits a nesting limit and panics, but omission of serialization leaves an undetectable leak.
- **Preconditions:** Release build; program constructs an indirect JSON cycle (e.g., `a` contains `b`, `b` contains `a` via `json` API/array push).
- **Minimal reproduction:** `redteam/pocs/runtime/rt_json_cycle.quill` under `quill build --release` is accepted; debug build panics `cycle: json array would contain itself indirectly`. `redteam/pocs/runtime/rt_json_cycle_runtime.c` compiled with `-DNDEBUG` and LSan reports `304 byte(s) leaked in 6 allocation(s)`. Lead inspected release-generated C and confirmed cycle creation path; cycle leaks (refcounts stay positive), no UAF/double-free.
- **Expected vs actual:** Expected consistent cycle rejection or cycle-aware memory management; actual release-only acceptance and leak.
- **Security impact:** Long-running release services building JSON from untrusted/dynamic input can be memory-exhausted by repeated cycle creation; no crash/corruption unless serialized (which panics safely).
- **Reproducibility:** Deterministic with `-DNDEBUG`.
- **Remediation:** Keep cycle detection enabled in all builds (iterative check), or implement cycle-aware ownership; add release-mode regression test asserting rejection without leaks.
- **Evidence:** `redteam/findings/runtime.md` (RT-02); LSan report quoted; lead release build check.

#### SSG-02 — Output symlink escapes: writes outside project; `--clean` deletes through symlinked ancestors

- **ID / Severity:** SSG-02 / **Medium** (external file overwrite/deletion and writes; requires a symlink in the project/output path).
- **Location:** `ssg/src/builder.quill:32-45` (`validate_output` lexical checks only), `ssg/src/pages.quill` output joining, `ssg/src/builder.quill` job write and clean/remove-tree logic.
- **Root cause:** Path validation is lexical (`is_safe_rel_path`/`validate_output`) and never resolves symlinks or checks canonical containment. Writes follow symlinked `output_dir`, pre-existing output file symlinks, and symlinked ancestor directories. `remove_tree` unlinks a direct output symlink itself, but when an ancestor is a symlink it traverses through the symlink and removes/writes files inside the external directory.
- **Preconditions:** A symlink exists in the project tree or output path (untrusted repo/archive/copy), pointing outside the project; user runs build (and optionally `--clean`).
- **Minimal reproduction:**
  - `bash redteam/pocs/network/ssg02_out_symlink.sh`: `site/dist -> ../escaped2`; build exits 0 and writes `<tmp>/ssg02.XXXXXX/escaped2/index.html`. Lead reproduced.
  - Blind verifier case `site6`: pre-existing `dist/post.html -> outside_target.txt`; build exits 0 and overwrites the external target with rendered page content.
  - Blind verifier case `site7`: `out -> outside_parent`, config `output_dir: "out/dist"`, external `outside_parent/dist/sentinel.txt` present; `build --clean` exits 0, **deletes the external sentinel**, and writes `outside_parent/dist/index.html`. Lead freshly reproduced: sentinel_exists=NO, outside_index=YES, rc=0.
  - Direct output symlink plus `--clean`/clean unlinks the symlink itself (verifier site2), so only ancestor symlinks trigger external deletion.
- **Expected vs actual:** Expected output writes/cleanup confined to the project/output directory. Actual writes and deletions escape through symlinks with exit 0 and no diagnostics.
- **Security impact:** Arbitrary files under an attacker-chosen symlink target can be overwritten with rendered output, and files in an external directory can be deleted during `--clean`, if the build consumes a tree containing such symlinks.
- **Reproducibility:** 100% deterministic.
- **Remediation:** Resolve canonical paths for output and each existing ancestor; reject symlinks in output path components (or verify realpath stays under the canonical project root); for cleaning, refuse to traverse symlinked directories (`lstat` each component/use safe recursive-unlink semantics); fail loudly on escape instead of writing.
- **Evidence:** `redteam/findings/network.md` (SSG-02); lead runs for direct symlink and site7 ancestor-clean; verifier sites 2/6/7.

#### SSG-03 — Template/content symlink policy bypassed (direct symlinks still render; ancestor symlinks are silent)

- **ID / Severity:** SSG-03 / **Medium** (out-of-tree file read into generated output; policy bypass; fail-open writes).
- **Location:** `ssg/src/util.quill:213` (`walk_files_rec` reports symlink diagnostics), `ssg/src/worker.quill:65-73` (`read_text(join_path(templates_dir, tpl_name))` with no symlink check), `ssg/src/template.quill:163-173` (partial reads), `ssg/src/pages.quill:81` / `ssg/src/util.quill:150` (`valid_template_name` is lexical only), `ssg/src/builder.quill:630-680` (continues rendering/writing after E208).
- **Root cause:** Symlink checks cover only final entries/root while walking directories, are only diagnostics, and actual template/partial/content reads follow symlinks. Walk errors do not stop rendering; outputs are written before the build reports failure. Symlinked *ancestor* directories (e.g., `cnt -> outside_cnt`, config `content_dir: "cnt/content"`) are not checked at all.
- **Preconditions:** A symlink exists under `templates/` (or an ancestor of `templates_dir`/`content_dir`) in an untrusted site tree, and a page references it.
- **Minimal reproduction:**
  - `bash redteam/pocs/network/ssg03_template_symlink.sh`: `templates/sub -> outside_tpl`, page frontmatter `template: sub/evil.html`; build prints `error[E208] ... symbolic link is not allowed: 'sub'`, exits 1, yet still writes `dist/pwn/index.html` containing `TOP SECRET Pwn` from the external template. Lead reproduced.
  - Blind verifier cases `site3`/`site4`/`site5`: symlinked template root, `page.html` symlink, and partial symlink each produced E208 + exit 1 but wrote external-template output.
  - Blind verifier case `site8` and lead fresh reproduction: symlinked ancestors `cnt -> outside_cnt`, `tpl -> outside_tpl`; config `content_dir: "cnt/content"`, `templates_dir: "tpl/templates"`; build exits **0** with no diagnostics and reads external content/template, writing `dist/secret-page/index.html` containing external template output (lead observed `EXTERNAL Secret page <p>Secret body</p>`). This silently bypasses the symlink policy entirely.
- **Expected vs actual:** Expected refusal to read templates/content/partials outside the configured roots, with no outputs on error. Actual external files are rendered; direct symlinks fail-open (output already written despite exit 1); ancestor symlinks succeed silently with exit 0.
- **Security impact:** Files readable by the build user but outside the site root can be pulled into generated pages (information disclosure, depending on whether content parses as templates/frontmatter). The explicit security control against symlinked templates is ineffective, and callers checking only build success (exit 0) are fooled by ancestor symlinks.
- **Reproducibility:** 100% deterministic.
- **Remediation:** Resolve real paths for content, templates, and partials and verify containment within canonical site roots; check every path component (symlinked ancestors included), not just the final entry; make symlink walk errors fatal before any rendering/writes; abort jobs and avoid writing output when validation errors exist; add tests for symlinked ancestors and partials.
- **Evidence:** `redteam/findings/network.md` (SSG-03); lead runs of the PoC and the fresh site8-style reproduction; verifier sites 3/4/5/8.

#### BUILD-01 — Cached runtime object trusted by existence; planted object executes in binary built from unmodified source

- **ID / Severity:** BUILD-01 / **Medium** (build-cache poisoning; requires write access to `<project>/.quill/`).
- **Location:** `src/main.rs:485-501` (`ensure_runtime` verifies/rewrites `quill_rt.h`/`quill_rt.c` by content), `src/main.rs:587-591` (deterministic object name `quill_rt_<lto|obj>_<cc_tag>_<runtime_hash>.o`), `src/main.rs:593-632` (rebuild only `if !rt_o.exists()`), `src/main.rs:635-670` (link uses cached object).
- **Root cause:** The runtime *sources* are content-checked, but the compiled runtime *object* is accepted solely on file existence at a deterministic, publicly derivable path, with no content/integrity validation.
- **Preconditions:** Attacker can place/replace files in the project `.quill/` directory before the victim builds (copied/archived tree, shared cache, multiuser writable checkout). `.quill/` is gitignored by `quill new`, so a plain `git clone` is not affected; propagation requires archive/copy/cache access or direct write.
- **Minimal reproduction:** `bash redteam/pocs/build/cache_poison.sh`: build trivial project once to get object name; link genuine runtime object with C constructor object into the same filename; rebuild unmodified project; run binary. Observed marker `pwned` and console `POISONED RUNTIME OBJECT EXECUTED`; build exits 0. Lead verified.
- **Expected vs actual:** Expected cached objects to be rebuilt or integrity-validated; actual modified object linked into the binary and executed despite untouched source.
- **Security impact:** Arbitrary native code in all resulting binaries until the cache is cleaned or the deterministic name changes; source tree can be fully genuine, defeating source-file-only review/CI checks. Medium because of the cache-write precondition and gitignored cache in normal git workflows.
- **Reproducibility:** 100% deterministic on a fresh directory; verified by lead.
- **Remediation:** Never trust existence alone. Rebuild runtime object to temp + atomic rename on each build unless cache is explicitly trusted; store/verify a cryptographic digest under an attacker-inaccessible cache (or cache in a user-private directory such as `0700` under XDG cache); compile embedded runtime sources directly or embed object bytes; add test planting a modified object.
- **Evidence:** `redteam/findings/build.md`; `redteam/pocs/build/cache_poison.sh` output: `runtime object: .quill/quill_rt_obj_cc_ab63c3f3d9261da0.o`, `POISONED RUNTIME OBJECT EXECUTED`, `legit program ran`, `pwned`.

### 5.3 Low and informational findings

Each Low finding is a confirmed correctness/consistency defect, not memory corruption. IDs match the scoped reports.

#### CMP-02 — Macro body binders capture caller identifiers (no hygiene)
- **Location / root cause:** `src/transform.rs:55-75,160-223,331-441` — by-value macro substitution without alpha-renaming of macro-body binders.
- **Preconditions:** Macro body declares a binder with the same name as an identifier in a passed argument.
- **Minimal reproduction:** `redteam/pocs/compiler/cmp02-macro-hygiene/capture.quill`: `macro pick(x) { { let y = 100; x } }` with caller `let y = 7; pick!(y)` outputs `pick=100`.
- **Expected vs actual:** Expected `pick=7`; actual `pick=100`.
- **Security impact:** Silent semantic divergence; an imported macro can alter caller-visible results. No type-system or memory-safety bypass.
- **Reproducibility:** 100% deterministic.
- **Remediation:** Implement binder alpha-renaming (hygiene) or document/warn on capture; add regression test.
- **Evidence:** Output `pick=100` and generated C lines 154–157 in `redteam/findings/compiler.md`.

#### CMP-03 — Exported `extern fn` names collide with C keywords or runtime helpers
- **Location / root cause:** `src/hir/collect.rs:320-352` uses raw export name as C symbol without reserved-name validation; `src/codegen/hir_gen.rs:1149+` emits it; `src/codegen/mod.rs:2195` runtime prologue defines `q_add_i` etc.
- **Preconditions:** Program exports an `extern fn` named a C keyword (`int`) or runtime helper (`q_add_i`).
- **Minimal reproduction:** `redteam/pocs/compiler/cmp03-export-symbol-names/export_keyword.quill` and `export_prologue_collision.quill`; `quill build --emit-c` fails in C backend (`int64_t int(void);`, conflicting `q_add_i`).
- **Expected vs actual:** Expected front-end diagnostic; actual accepts source then fails C compilation with `C backend failed (this is a compiler bug)`.
- **Security impact:** Build failure from valid-looking source; no injection or memory safety impact.
- **Reproducibility:** 100% deterministic.
- **Remediation:** Reject/reserve C keywords, standard library symbols, and `q_`/`Q_` prefixes for exported names, or provide validated explicit export names.
- **Evidence:** GCC diagnostics in `redteam/findings/compiler.md` (CMP-03).

#### RT-03 — JSON parser/validator accept raw invalid UTF-8 and re-emit it
- **Location / root cause:** `runtime/quill_rt.c:3454-3475` (`qjv_string` used by `q_json_is_valid`), `:3237-3251` and `:3258-3260` (`qjp_string`); bytes `>=0x20` other than `"`/`\` are copied without UTF-8 validation; serializer leaves them unchanged.
- **Preconditions:** Invalid UTF-8 bytes (e.g., `0xFF`, overlong `0xC0 0x80`) inside a JSON string passed to validator/parser.
- **Minimal reproduction:** `redteam/pocs/runtime/rt_json_invalid_utf8.c`; outputs `lone_ff is_valid=1 parse=OK` and `overlong_c0_80 is_valid=1 parse=OK`, with raw bytes preserved in stringify.
- **Expected vs actual:** Expected RFC 8259 rejection (or documented byte-oriented behavior); actual accepts and round-trips invalid UTF-8.
- **Security impact:** Validator/parser differential/interoperability risk if used as input gate; no memory corruption observed.
- **Reproducibility:** 100% deterministic.
- **Remediation:** Validate UTF-8 in JSON string paths or document byte semantics explicitly; add malformed-UTF-8 tests.
- **Evidence:** Harness output quoted in `redteam/findings/runtime.md` (RT-03).

#### NET-01 — JSON nesting depth limits differ (Quill 400, C 512, Rust 128)
- **Location / root cause:** `runtime/quill_rt.c:3210` `Q_JSON_MAX_DEPTH 400`; `apps/http_server/server.c:35` `JSON_MAX_DEPTH 512`; `apps/http_server/rust_server.rs:24` `JSON_DEPTH_LIMIT 128`.
- **Preconditions:** `POST /echo` to the three HTTP server implementations with a JSON body at a boundary depth.
- **Minimal reproduction:** `redteam/pocs/network/http_diff.py` cases `json_depth_127/128/129`, etc.; depths 129/400 accepted by Quill/C but rejected by Rust; 401 accepted by C, rejected by Quill/Rust; >=513 rejected by all.
- **Expected vs actual:** Expected identical accept/reject boundaries for the same service; actual boundaries differ.
- **Security impact:** Low; inconsistent validation behind a mixed backend pool; no crash.
- **Reproducibility:** Deterministic.
- **Remediation:** Choose one documented depth limit and enforce in all three implementations.
- **Evidence:** Table in `redteam/findings/network.md` (NET-01).

#### NET-02 — Huge `Content-Length` returns 400 (Quill) vs 413 (C/Rust)
- **Location / root cause:** `apps/http_server/server.quill:12,246-252` maps i64 parse overflow to 400; `apps/http_server/server.c:501` and `apps/http_server/rust_server.rs:231` map overflow/overlimit to 413.
- **Preconditions:** Request with `Content-Length` larger than i64/u64 range.
- **Minimal reproduction:** `http_diff.py` cases `cl_huge`, `cl_u64overflow`; `Content-Length: 999...999` or `18446744073709551616`.
- **Expected vs actual:** Expected consistent 413 for numeric overflow; actual Quill 400 vs C/Rust 413.
- **Security impact:** Low status-code inconsistency; framing decisions unaffected.
- **Reproducibility:** Deterministic.
- **Remediation:** Parse digits with checked/unsigned accumulation and map overflow to 413 in all three.
- **Evidence:** `redteam/findings/network.md` (NET-02).

#### NET-03 — Header-error precedence differs when another header is malformed and Content-Length oversized
- **Location / root cause:** C `server.c:634-692`, Quill `server.quill:215-252`, Rust `rust_server.rs:195-260` validate headers in different orders and short-circuit.
- **Preconditions:** Combined malformed request-line/header plus oversized Content-Length.
- **Minimal reproduction:** `http_fuzz.py` cases 512 and 774 (e.g., `GET /%68ealth HTTP/1.0` with `CONTENT-LENGTH:8193` and odd headers) — Quill/C return 413, Rust 400.
- **Expected vs actual:** Expected consistent status; actual differs.
- **Security impact:** Low; error-precedence fingerprinting/monitoring differences only.
- **Reproducibility:** Deterministic.
- **Remediation:** Validate request-line/header syntax fully before body-size checks, consistently across implementations.
- **Evidence:** `redteam/findings/network.md` (NET-03).

#### NET-04 — Lone surrogate and invalid UTF-8 JSON bodies accepted by Quill/C, rejected by Rust
- **Location / root cause:** `runtime/quill_rt.c:3454` (`qjv_string`), C server validator (`apps/http_server/server.c` `json_validate` region) lack UTF-8/surrogate validation; `apps/http_server/rust_server.rs` validator rejects them.
- **Preconditions:** `POST /echo` body `"\ud800"`, `"\udc00"`, or raw invalid UTF-8 bytes.
- **Minimal reproduction:** `http_diff.py` cases `json_lone_high`, `json_lone_low`, `json_bad_utf8`: Quill/C return 200, Rust returns 400; valid surrogate pair accepted by all.
- **Expected vs actual:** Expected one consistent validity policy; actual differs.
- **Security impact:** Low parser differential; no memory unsafety under ASan/UBSan.
- **Reproducibility:** Deterministic.
- **Remediation:** Reject invalid UTF-8 and unpaired surrogates in Quill/C validators to match Rust.
- **Evidence:** `redteam/findings/network.md` (NET-04).

#### STD-01 — Unicode trimming/case folding differs across JSON processor implementations
- **Location / root cause:** Quill `apps/json_processor/processor.quill:60-110,151-157` uses runtime per-code-point mapping; C `processor.c:232-307` uses `towupper/towlower` under locale (single code point, no expansion); Rust `apps/json_processor/rust/src/main.rs:133-138` uses full Unicode `trim`/`to_lowercase`/`to_uppercase`.
- **Preconditions:** Input records containing Unicode whitespace or case-folding characters such as NBSP, `ß`, `İ`, `Σ`, `\x0b`, U+2003, U+3000.
- **Minimal reproduction:** `redteam/pocs/network/std_processor_diff.py`: NBSP group key kept by Quill/C, trimmed by Rust; `äöüß` uppercases to `ÄÖÜSS` in Quill/Rust but stays `ÄÖÜß` in C; `İSTANBUL` lowercases to `i̇stanbul` in Quill/Rust vs `istanbul` in C; `ΣΟΦΟΣ` differs on final sigma.
- **Expected vs actual:** Expected identical normalization/grouping across implementations; actual groups/aggregates differ.
- **Security impact:** Low; data-processing inconsistency in mixed deployments; no crash.
- **Reproducibility:** Deterministic.
- **Remediation:** Specify one normalization policy and implement identically in all three (ASCII-only or full Unicode with expansion tables).
- **Evidence:** `redteam/findings/network.md` (STD-01).

#### STD-02 — `-0`, lone-surrogate, and invalid-UTF-8 JSON handling differs across processor implementations
- **Location / root cause:** Rust serde `i64` rejects `-0` float; C json-c accepts `-0` and lone surrogates, rejects invalid UTF-8; Quill `json.try_parse` accepts `-0` and invalid UTF-8, rejects lone surrogates.
- **Preconditions:** JSON processor input with those edge values.
- **Minimal reproduction:** `std_processor_diff.py` inputs `{"id":-0,...}`, `"name":"a\ud800b"`, raw `a\xffb`; results table in `redteam/findings/network.md`.
- **Expected vs actual:** Expected identical accept/reject behavior; actual differs per implementation.
- **Security impact:** Low; differential acceptance of malformed input; no memory unsafety.
- **Reproducibility:** Deterministic.
- **Remediation:** Adopt strict RFC 8259 + Unicode scalar validation and a consistent number model across all three.
- **Evidence:** `redteam/findings/network.md` (STD-02).

#### NET-05 — Slow-connection worker exhaustion (Low / Informational design limitation)
- **Location / root cause:** `apps/http_server/server.c:28` (`WORKERS 4`, 5 s read timeout, ~3.2 s drain), `server.quill` (~4 workers, 500 ms inactivity, 4 threads), `rust_server.rs` (4 workers, ~2 s read deadline, 300 ms drain); one connection handled inline per worker.
- **Preconditions:** Four slow clients hold connections without completing a request; sustained slow traffic.
- **Minimal reproduction:** Verifier/network-agent slow-client probes: service remains bound but stops responding while four workers are occupied; C drain window up to ~3.2 s vs ~300 ms for Quill/Rust. This matches the documented simple worker design.
- **Expected vs actual:** Expected slow clients not to monopolize all workers; actual bounded exhaustion under sustained slowloris-style traffic.
- **Security impact:** Low/informational availability limitation for demo servers; bounded by timeouts, not a memory issue.
- **Reproducibility:** Deterministic (timing approximately environment-dependent).
- **Remediation:** Cap total per-connection time, shorten C drain window, or use poll/epoll per-connection state.
- **Evidence:** `redteam/findings/network.md` (NET-05).

---

## 6. Confirmed non-security defects

The Low findings above are the confirmed non-security correctness defects: **CMP-02** (macro capture), **CMP-03** (export symbol collisions), **RT-03** (invalid UTF-8 JSON), **NET-01..04** (HTTP server validation/status differentials), **STD-01/02** (JSON processor Unicode/parser differentials), and **NET-05** (worker exhaustion design limitation). The notes CLI differential found no defect beyond benign JSON key ordering (Rust serializes keys alphabetically; Quill/C fixed order). These do not show memory corruption, code execution, or authorization bypass; they matter for consistency and interoperability.

---

## 7. Potential findings, hardening items, and false positives

### 7.1 Potential findings / hardening items (not counted as confirmed vulnerabilities)
- **Build temporary-file and lock hardening** (`src/main.rs:423-468,1001`): `write_atomic` uses predictable `.{name}.tmp.{pid}.{seq}` with `fs::write` (follows symlinks, no `O_EXCL`/`O_NOFOLLOW`), `BuildLock` opens `build.lock` without `O_NOFOLLOW`, `cmd_test` uses predictable `.quill_test_{stem}_{pid}`. A concurrent writer in `.quill/` could redirect writes via pre-created symlinks. Same precondition as BUILD-01 (cache write access); not separately reproduced.
- **Import path traversal** (`src/main.rs:298`): import paths are joined as `<dir>/<path>.quill` without rejecting `..`; could load a `.quill`-suffixed file outside the project. Not treated as a standalone finding because the build compiles that source anyway and the trust boundary overlaps CMP-01.
- **LSP input bounds** (`src/lsp.rs`): JSON-RPC parser is recursive without depth limit and `Content-Length` allocates attacker-chosen size; local editor helper only, assessed by source reading.
- **Unchecked reallocations under OOM** (`runtime/quill_rt.c:2738-2752` `q_read_line`, `q_read_file`): realloc results are used without null checks before further writes; only reachable under global OOM.
- **POSIX atomic-write zero-byte write loop** (`runtime/quill_rt.c`): if `write()` returned 0 the loop would not advance; not reproduced on a normal filesystem.
- **`q_map_set_raw` aliasing** (`runtime/quill_rt.c`): `q_map_maybe_grow` runs before copying key/value; no language-level path found passing pointers into map slot storage, so not reproduced.
- **Deep map release probe**: `rt_map_release_deep.c` did not crash at tested depths (500,000 normal / 200,000 ASan); recursive design still warrants the RT-01 redesign.
- **HTTP without Host**: C/Quill accept HTTP/1.1 requests without `Host`; Rust rejects. Low/informational; not separately counted.

### 7.2 False positives / rejected hypotheses
- **Lexer/parser panics or hangs:** 3,000 random token streams and 2,000 mutated corpus files through `quill check` → 0 panics, 0 timeouts, no abnormal exits.
- **Borrow/escape analysis UAF/double-free:** targeted attempts (match payload extraction, field/index extraction, assignment, `?` propagation, iteration over owned parameters) ran clean under ASan/UBSan; generated C retains/materializes owned values appropriately on tested paths.
- **Empty enums / duplicate fields / duplicate variants / struct-literal field errors:** rejected by diagnostics E030/E025/E026/E127/E128 as expected; not compiler crashes.
- **Macro depth/budget exhaustion:** bounded to E260 diagnostics; no hang.
- **HTTP request smuggling/framing:** 84 targeted + 1,200 structured fuzz requests across all three servers showed identical framing; conflicting CL/TE rejected; `Connection: close`, one request per connection; no smuggling vector found.
- **Sanitizer fuzzing of servers and C apps:** ~900 + ~900 HTTP cases and 350 + 350 processor/tasks cases under ASan/UBSan produced zero reports.
- **Notes CLI differential:** 220 cases, only JSON key ordering differed; not a defect.
- **Concurrency (RT-04):** TSan harnesses for concurrent join/slot reuse (50 rounds × four joiners) and eight-thread shared retain/release/TLS pools exited 0 with no TSan diagnostics.
- **JSON cycle corruption:** lead checked release-mode cycle handling: the graph leaks (refcounts stay positive), no UAF/double-free observed; consistent with RT-02.
- **Direct config path traversal:** `is_safe_rel_path` rejects direct `..`/absolute paths in `content_dir`/`templates_dir`/`static_dir`/`output_dir` and `--out`; the SSG traversal comes from untrusted directory *entries* inside content, and symlink escapes come from filesystem resolution.
- **Direct output symlink + `--clean`:** `remove_tree` unlinks the direct output symlink safely; the escape persists via symlinked ancestors (SSG-02).
- **CMP-04 code execution:** verifier's constructor attempt via `--debug` root filename failed to compile; only directive execution/build failure demonstrated, not clean native code execution.

---

## 8. Independent verification

A blind verifier subagent (`<session>`) was given only source coordinates and general areas — no prior conclusions — and was instructed not to read `redteam/findings/`. It rebuilt both the compiler and SSG from source in `<tmp>/verify_agent` and reported:

1. **Compiler/codegen — CONFIRMED:** Constructed a clean-exit-0 full code-execution payload via a module filename (constructor running `system("touch PWNED_RCE")`); build succeeded, running the binary created the marker. For the root filename + `--debug` `#line` path, it reproduced a build failure (exit 1, no binary) rather than code execution.
2. **Runtime — CONFIRMED:** `deep_nodrop.quill` built iteratively; with `exit(0)` before teardown, depth 640,000 succeeded, while normal teardown crashed at 320,000 with SIGSEGV (rc 139); gdb backtrace and ASan stack-overflow identified `q_arr_release` ↔ `q_elem_release` ↔ generated `q_drop_*`.
3. **SSG — CONFIRMED all three:** backslash/`..` content-dir traversal (exit 0, external files); output symlink escapes, including pre-existing output file symlink overwrite, direct output symlink, and symlinked-ancestor `--clean` deleting an external `sentinel.txt` and writing external `dist/index.html` (exit 0); template/content symlink escapes where direct symlinks reported E208 + exit 1 but still rendered external templates, and symlinked ancestors bypassed checks with exit 0 and external reads/writes.

The lead freshly re-checked the verifier's two strongest new claims before inclusion here:
- **CMP-01:** copied the verifier's payload directory, deleted `.quill` and marker, rebuilt (`rc=0`), ran `.quill/main`, marker created (`YES`).
- **SSG-02 ancestor + `--clean`:** created fresh `out -> outside_parent`, config `output_dir: "out/dist"`, external `sentinel.txt`; ran `build --clean` (`rc=0`), observed `sentinel_exists=NO` and `outside_index=YES`.
- **SSG-03 ancestor read:** created fresh `cnt -> outside_cnt` (with `content/secret-page.md`) and `tpl -> outside_tpl` (with `templates/page.html`), config paths `cnt/content`, `tpl/templates`; ran build (`rc=0`), observed `dist/secret-page/index.html` containing `EXTERNAL Secret page <p>Secret body</p>`.

The verifier's findings did not contradict the attack agents' core conclusions, but they materially strengthened CMP-01 (from preprocessor `#error` proof to clean native code execution) and SSG-02/SSG-03 (symlinked ancestors bypass checks silently and `--clean` deletes external files), and narrowed CMP-04's demonstrated impact (build failure/directive execution, not RCE).

---

## 9. Coverage gaps

- **Platforms:** Linux only; Windows thread/file/FLS semantics, Windows path rules, and non-x86 behavior not tested.
- **Backends:** Legacy `QUILL_BACKEND=legacy` path not exercised; only default HIR backend and release-built compiler tested.
- **Compiler fuzzing:** Token-soup/mutation fuzzing drove `quill check`; it did not fuzz C emission, linking, or runtime execution. A grammar-aware build fuzzer plus sanitizer binaries would give broader coverage.
- **HIR semantics:** Exhaustiveness edge cases (nested patterns, complex guards if any), cross-module generic inference, trait dispatch, closure capture details, and thread-wrapper lowering only partially reviewed.
- **SSG:** Most reproductions used default `jobs=1`, `incremental:false`; worker-pool path, `--jobs > 1`, incremental builds, and symlinks in `static/`/`content/` beyond reported cases were not exhaustively exercised. Partial-include (`{{> ...}}`) traversal via symlinked directory shares SSG-03's root cause by inspection but was not separately PoC'd.
- **HTTP:** No real reverse proxy, HTTP/2, TLS, or production deployment hardening; only standalone servers as implemented. Slowloris timings approximate/environment-dependent. No systematic SSG/concurrency race testing beyond single-process and listed probes.
- **Language apps:** Rust and Quill `json_processor`/`notes_cli` were differential-tested, not sanitizer/Miri-tested; only C processor/tasks and C/Quill servers got sanitizer fuzzing.
- **Extreme conditions:** Multi-GB files, disk-full, permission-denied edges, malicious locales, and Windows reparse points not tested.
- **LSP:** Reviewed by reading only; no fuzzing of malformed JSON-RPC frames.
- **I/O runtime internals:** Socket helpers and map aliasing checked by inspection; no protocol-level adversarial tests beyond the app servers.

---

## 10. Reproduction and PoC index

All PoCs are under `<repo>/redteam/pocs/` and write only to temporary directories under `<tmp>` (SSG/PoC scripts clean up via traps). Detailed report per area: `redteam/findings/{compiler,runtime,network,build}.md`.

| Finding | PoC / harness |
|---|---|
| CMP-01 | `redteam/pocs/compiler/cmp01-module-name-injection/hyphen/`; `.../newline/repro.py`; verifier RCE directory `<tmp>/verify_agent/cmp_tests/rce_mod2` (description in Section 8) |
| CMP-02 | `redteam/pocs/compiler/cmp02-macro-hygiene/capture.quill` |
| CMP-03 | `redteam/pocs/compiler/cmp03-export-symbol-names/export_keyword.quill`, `export_prologue_collision.quill` |
| CMP-04 | `redteam/pocs/compiler/cmp04-debug-line-injection/repro.py` |
| RT-01 | `redteam/pocs/runtime/rt_deep_array_release.quill`, `rt_arr_release_deep.c` |
| RT-02 | `redteam/pocs/runtime/rt_json_cycle.quill`, `rt_json_cycle_runtime.c` |
| RT-03 | `redteam/pocs/runtime/rt_json_invalid_utf8.c` |
| RT-04 (negative) | `redteam/pocs/runtime/rt_thread_join_tsan.c`, `rt_refcount_tsan.c` |
| SSG-01 | `redteam/pocs/network/ssg01_backslash_traversal.sh` |
| SSG-02 | `redteam/pocs/network/ssg02_out_symlink.sh`; ancestor-`--clean` reproduction described in Section 8 |
| SSG-03 | `redteam/pocs/network/ssg03_template_symlink.sh`; ancestor-`read` reproduction described in Section 8 |
| NET-01..04 | `redteam/pocs/network/http_diff.py`, `http_fuzz.py` (expect built servers in `<tmp>/redteam_network/http`) |
| STD-01/02 | `redteam/pocs/network/std_processor_diff.py`, `std_notes_diff.py`, `std_asan_fuzz.py` |
| BUILD-01 | `redteam/pocs/build/cache_poison.sh` |

Quick start examples:

```sh
# SSG findings (self-contained temp sites, cleanup on exit)
bash <repo>/redteam/pocs/network/ssg01_backslash_traversal.sh
bash <repo>/redteam/pocs/network/ssg02_out_symlink.sh
bash <repo>/redteam/pocs/network/ssg03_template_symlink.sh

# BUILD-01 (fresh temp project)
bash <repo>/redteam/pocs/build/cache_poison.sh

# RT-01 (fresh scratch)
W=<tmp>/verify_rt01; rm -rf "$W"; mkdir -p "$W"; cd "$W"
cp <repo>/redteam/pocs/runtime/rt_deep_array_release.quill main.quill
<repo>/target/release/quill build main.quill
(ulimit -s 8192; ./.quill/main 300000; echo "exit=$?")   # SIGSEGV 139

# CMP-04
python3 <repo>/redteam/pocs/compiler/cmp04-debug-line-injection/repro.py
```

---

## 11. Remediation priorities

1. **P0 — CMP-01 / CMP-04:** Validate module/entry names and apply an injective encoding to every module-derived C identifier; escape/control-filter filenames in `emit_debug_line`. Add regressions for newline, quote, hyphen, `#`, and non-ASCII names.
2. **P0 — SSG-01 / SSG-02 / SSG-03:** Centralize path containment: canonicalize/resolve roots, reject any output/template/content path that escapes via `..` or symlink components (including ancestors), do not treat backslashes as separators on POSIX, and make symlink/path validation errors stop rendering/writing. Make `--clean` refuse symlinked components.
3. **P0 — RT-01:** Convert container destruction to an iterative worklist (including struct-field drop hooks via a protocol) or enforce a tracked depth limit with clean panic; add ASan/deep-cleanup regression tests.
4. **P1 — BUILD-01:** Validate or always rebuild cached runtime objects; use a trusted per-user cache or content-addressed verification; avoid predictable temp names/symlink-following writes and open lock files with `O_NOFOLLOW`; add planted-object regression test.
5. **P1 — RT-02:** Keep cycle checks enabled in release builds (iterative), or support cycles safely; add release-mode leak test.
6. **P2 — Low correctness:** Unify JSON depth/UTF-8/surrogate policies and HTTP error handling across Quill/C/Rust; decide and implement one Unicode normalization policy for the JSON processor; reserve exported symbol names and document/implement macro hygiene.

---

## 12. Honest posture

- **Not secure for untrusted build/content inputs:** The confirmed High issues are real and reproducible. CMP-01 now has a clean-exit-0 native code execution proof (via a crafted module filename); RT-01 crashes ordinary language-legal programs during cleanup; SSG-01 writes outside the site root; and SSG-02/SSG-03 allow symlink-based escape, including external file deletion under `--clean` and silent reads of external templates/content via symlinked ancestors.
- **Important scoping caveats:** CMP-01/CMP-04 require attacker-influenced filenames, and fully untrusted Quill source can already use `extern fn` to reach libc (confirmed `getpid` works), so the incremental boundary is strongest when filenames/content—not full source authorship—are untrusted, or when CI/archive processing assumes filenames are inert. CMP-04 is debug-only and only demonstrated build failure/directive execution. RT-01 is availability/memory-safety crash, not code execution. RT-02 is a leak, not corruption. BUILD-01 requires write access to the gitignored `.quill/` cache, so normal git clones are unaffected.
- **Strong areas observed:** The lexer/parser resisted fuzzing; borrow/escape attempts did not produce UAF/double-free; HTTP framing/smuggling probes showed no divergence; sanitizer runs on the C/Quill servers and C apps found no memory errors; concurrency probes under TSan were clean. These are bounded by the coverage gaps above—absence of evidence in those corpora is not proof of absence.
- **No production source changes were made in this assessment.** Only `redteam/` artifacts and this report were added to `<repo>`; `<baseline-repo>` remains untouched and clean at `8ef6d4919e729264c18dab42f7c3fc1359b09bdb`.

---

## 13. Protected repository and working-tree state

- `<baseline-repo>`: `git status --short` empty; HEAD `8ef6d4919e729264c18dab42f7c3fc1359b09bdb`.
- `<repo>`: no tracked source/test/doc files modified; new files are `redteam/` (findings reports + PoCs) and `docs/RED_TEAM_SECURITY_REPORT.md`. Generated scratch/cache artifacts were cleaned from the evidence tree before commit.
