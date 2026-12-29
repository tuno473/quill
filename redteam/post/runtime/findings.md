# Runtime / Memory / Concurrency Post-Remediation Assessment

Target: `/path/to/quill` (branch `exp/concurrency-runtime`, hardened tree)
Assessor role: Agent B — runtime, memory, concurrency
Date: 2026-12-27

## Scope and method

Reviewed `runtime/quill_rt.c`, `runtime/quill_rt.h`, generated-code ownership/drop
patterns in `src/codegen/`, prior findings in `redteam/findings/runtime.md`, and the
remediation claims in `docs/RED_TEAM_REMEDIATION_REPORT.md`. Re-ran the runtime
security suite and executed focused release/sanitizer harnesses built from the
public PoCs below. No tracked files were modified; artifacts were added only under
`redteam/post/runtime/`.

## (a) Verification of RT-01..RT-03

### RT-01 — Deep recursive release (array/map/struct graphs)

Status: **Verified fixed — no bypass found.**

Evidence:
- `runtime/quill_rt.c` uses a per-thread release worklist (`q_rel_submit`) for
  `Q_REL_ARR`/`Q_REL_MAP`; the owning thread drains iteratively, and reentrant
  releases during drop hooks enqueue onto the same list instead of recursing.
- Generated struct drop/retain hooks (`q_drop_*`/`q_ret_*`) release arrays and maps
  through `q_arr_release`/`q_map_release`; strings and plain scalar values do not
  create recursive C frames.
- Full suite: `cd /path/to/quill && timeout 200 bash scripts/test_security_runtime.sh`
  passed all 16 checks, including GCC/Clang deep-release at depth 300000,
  default-optimized depth 300000, and ASan/UBSan deep runs at depth 40000 for both
  compilers.
- Additional Post PoC: `pocs/poc_rt01_deep_release.c`
  - release build: passed with depth 200000
  - ASan/UBSan build: passed with depth 40000

### RT-02 — JSON indirect cycles

Status: **Verified fixed — no bypass found.**

Evidence:
- `q_json_obj_set` and `q_json_arr_push` unconditionally call `q_json_reaches`
  (not gated on debug/assert); the check is an iterative DFS with a per-call
  pointer seen-set, so deep graphs and shared DAGs do not overflow the C stack or
  mutate nodes.
- Object insertion uses `q_map_set_raw` retain + release transfer-balance; array
  insertion transfers ownership to the array without retaining. Shared DAGs are
  accepted and release correctly.
- Full suite passed `cycle-release-asan` for GCC and Clang.
- Additional Post PoC: `pocs/poc_rt02_json_cycle.c` (release build) confirmed
  indirect array and object cycles abort with a `cycle:` diagnostic and a legal
  shared DAG releases cleanly.

### RT-03 — JSON UTF-8 / Unicode / depth handling

Status: **Verified fixed — no bypass found.**

Evidence:
- Strict UTF-8 decoding (`q_utf8_decode_one`) rejects overlong encodings,
  surrogates, truncated sequences, and values above U+10FFFF. Parser and validator
  reject raw invalid UTF-8 and lone `\u` surrogates.
- Serializer escapes invalid UTF-8 as `\ufffd`; no raw invalid output.
- Shared nesting limit `Q_JSON_MAX_DEPTH` (400) is enforced by parser, validator,
  and serializer.
- Full suite passed JSON/Unicode checks in default, release, and ASan modes for
  both GCC and Clang.
- Additional Post PoC: `pocs/poc_rt03_json_utf8_depth.c` passed in release and
  ASan/UBSan builds, rejecting overlong UTF-8, UTF-8 surrogate bytes, lone
  escape surrogates, truncated UTF-8, raw control bytes, and nesting depth 450,
  while accepting valid 4-byte UTF-8.

## (b) New / bypass findings

### RT2-01 — JSON setters accept C `NULL` child (API-only correctness defect)

Severity: **Low / Informational (native C API misuse; not reachable from typed Quill code)**

Location:
- `runtime/quill_rt.c`: `q_json_obj_set` / `q_json_arr_push` (~3988–4000)
- `runtime/quill_rt.c`: `q_json_ser` (~3743–3746)

Root cause: Both setters validate the parent kind and cycles but do not reject a
C `NULL` child pointer. `q_json_reaches(NULL, target)` returns false, so the
`NULL` slot is stored. The serializer and public accessors dereference the child
without a null check.

Preconditions: Native C embedding code calls the runtime C API directly with
`val == NULL`. Normal typed Quill code represents JSON null as a non-NULL `QJson`
object with `kind == QJ_NULL`, so this is not reachable through the language
surface.

Repro:
```sh
cd /path/to/quill
gcc -std=c11 -O2 -DNDEBUG -Iruntime runtime/quill_rt.c \
  redteam/post/runtime/pocs/poc_rt2_null_json.c -pthread -lm \
  -o /tmp/quill/redteam/runtime/poc_rt2_null
timeout 20 /tmp/quill/redteam/runtime/poc_rt2_null
```
Observed: `RT2-01 confirmed: child died with signal 11 (C NULL child accepted)`.
PoC: `pocs/poc_rt2_null_json.c`.

Actual vs expected: actual is a deterministic SIGSEGV when stringifying an object
containing a C-NULL child; expected is a rejected argument (panic/error) or an
explicitly documented non-NULL contract. Impact is process crash/DoS for native C
callers only; no memory corruption or language-reachable path was demonstrated.
Suggested fix: validate `if (!val) q_panic_c("json child is null", 0);` in both
setters (or map C NULL to `q_json_nullv()` with a clear ownership contract).

No other new memory-safety or concurrency vulnerability was confirmed.

## (c) Rejected hypotheses / false positives

- **RT-01 reentrant drop hooks corrupting the worklist:** rejected. The draining
  loop copies the current item to a stack local and re-reads the vector length;
  nested releases only enqueue. Guarded by deep-release tests.
- **RT-02 cycle check raced or mutated shared JSON:** rejected. The check uses
  per-call local seen state and read-only traversal; shared DAG release is tested.
- **RT-02 serializer accepting invalid UTF-8:** rejected. Serializer intentionally
  replaces invalid sequences with `U+FFFD`; parser/validator reject them.
- **JSON release stack-growth failure:** rejected as a vulnerability. On
  allocation failure the affected child node is leaked rather than recursively
  freed; this is OOM-only leak behavior, not UAF/corruption, and is documented in
  the runtime comment.
- **Map/array release-before-slot-update reentrancy:** examined and rejected as
  language-reachable. Generated drop hooks/retain hooks are runtime refcount
  operations, not arbitrary user callbacks that can re-enter and mutate the same
  container. No language path was found to exploit the ordering.
- **`q_arr_set_raw`/`q_map_set_raw` slot-versus-value pointer check for existing
  values:** harmless for the runtime's typed uses; same-value replacement retains
  then releases the same object with a net-zero refcount.
- **File/socket helper review:** `q_write_file_atomic` uses unique O_EXCL temp
  files, preserves mode/owner, fsyncs file and parent, and removes temp on error.
  No high-impact issue found in the reviewed fs/socket paths.

## (d) Coverage gaps

- Windows-native runtime paths (`Interlocked*`, Winsock branches) were not executed
  on this Linux host.
- TSan regression harnesses ran only for the targeted thread-join/refcount tests in
  `scripts/test_security_runtime.sh`; an exhaustive concurrency fuzzing campaign was
  not run.
- Shared mutable JSON graph mutation across threads remains unsupported/documented;
  read-only shared access and retain/release were reviewed, not every concurrent
  mutation interleaving.
- Parser/validator testing used regression vectors and targeted PoCs, not a
  continuous coverage-guided fuzzing run. The large Unicode case-mapping tables
  were not exhaustively validated.
- Network helpers were statically reviewed only; no live socket/network integration
  tests or adversarial peer testing were performed.
