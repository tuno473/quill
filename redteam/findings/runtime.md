# Quill Runtime Red-Team Findings

**Repository:** `/path/to/quill`  
**Branch:** `exp/concurrency-runtime`  
**Commit:** `91db288`  
**Scope:** `runtime/quill_rt.c` and `runtime/quill_rt.h`, including reachability through generated Quill programs and the compiler's runtime build flags in `src/main.rs`.

No tracked source files, tests, or documentation were modified. All PoCs and harnesses are under `redteam/pocs/runtime/`.

## Summary

| ID | Class | Severity | Finding | Status |
|---|---|---|---|---|
| RT-01 | Memory safety / availability | High | Recursive release of nested arrays/structs overflows the C stack | Confirmed with Quill PoC, C harness, gdb, and ASan |
| RT-02 | Memory/resource safety | Medium | Release builds accept cyclic JSON graphs, then leak them because refcount release never reaches zero | Confirmed with Quill PoC, C harness, and LSan |
| RT-03 | Correctness (JSON conformance) | Low | JSON parser and validator accept raw invalid UTF-8 and re-emit it | Confirmed with C harness |
| RT-04 | Concurrency probes | - | Concurrent joins, slot reuse, shared retain/release, and TLS pool cleanup | No issue reproduced; TSan clean |

---

## RT-01: Nested container cleanup recurses until stack overflow

- **Severity:** High
- **Class:** Memory safety / process availability (stack exhaustion)
- **Location:** `runtime/quill_rt.c:1857-1863` (`q_elem_release`), `runtime/quill_rt.c:1899-1908` (`q_arr_release`), and generated drop hooks for recursive struct/array types.

### Root cause

`q_json_release` uses an explicit work stack so that deep trees cannot overflow the C stack (documented in `runtime/quill_rt.h`). Ordinary arrays and maps do not use an iterative release path:

- `q_arr_release` calls `q_elem_release` for every element.
- For `QK_ARR`, `q_elem_release` calls `q_arr_release` directly.
- For struct elements, the generated drop hook calls `q_arr_release` on the struct's array field.

Every nesting level therefore adds multiple C stack frames. A language-legal recursive type such as:

```quill
struct Node {
    child: [Node],
}
```

allows a loop to build arbitrary depth at runtime. Dropping the root calls the generated drop hook recursively for the whole chain. The depth is not bounded by the parser or type checker because indirection through `[Node]` is permitted.

### Preconditions

1. A Quill program constructs a sufficiently deep value using a recursive struct or nested array/container value.
2. The value is dropped normally (end of scope, assignment, or explicit release).
3. The process has a finite C stack; the default tested stack limit was 8 MB.

This is reachable from ordinary Quill source; it does not require unsafe C API calls.

### Minimal repro (Quill)

Source: `redteam/pocs/runtime/rt_deep_array_release.quill`

```quill
import os;

struct Node {
    child: [Node],
}

fn main() {
    var depth = 0;
    let args = os.args();
    if args.len() > 1 {
        depth = args[1].to_int();
    }
    var n = Node { child: [] };
    var i = 0;
    while i < depth {
        n = Node { child: [n] };
        i += 1;
    }
    println("built");
}
```

Build and run:

```sh
cd /path/to/quill
timeout 60 target/release/quill build redteam/pocs/runtime/rt_deep_array_release.quill
cd redteam/pocs/runtime
ulimit -s 8192
timeout 20 ./.quill/rt_deep_array_release 200000
timeout 20 ./.quill/rt_deep_array_release 300000
```

Observed:

```text
depth 200000: exit 0, output "built"
depth 300000: SIGSEGV, exit 139
```

The crash happens after the array has been built, during normal cleanup at the end of `main`.

### Minimal repro (runtime harness)

Source: `redteam/pocs/runtime/rt_arr_release_deep.c`. The harness mirrors the compiler-generated hook pair for `Node { child: [Node] }`.

```sh
cd /path/to/quill
clang -std=c11 -g -O2 -I runtime runtime/quill_rt.c \
  redteam/pocs/runtime/rt_arr_release_deep.c -pthread -lm \
  -o /tmp/quill/redteam_runtime/rt_arr_deep
timeout 30 /tmp/quill/redteam_runtime/rt_arr_deep 200000
```

Observed:

```text
built 200000
exit 139 (SIGSEGV)
```

Depths 100,000 and 150,000 completed and printed `freed`; 200,000 crashed. The exact threshold depends on compiler flags and stack limit.

### Sanitizer evidence

Build the harness with ASan + UBSan:

```sh
clang -std=c11 -g -O1 -fsanitize=address,undefined \
  -fno-omit-frame-pointer -I runtime runtime/quill_rt.c \
  redteam/pocs/runtime/rt_arr_release_deep.c -pthread -lm \
  -o /tmp/quill/redteam_runtime/rt_arr_deep_asan
ASAN_OPTIONS=detect_leaks=0 timeout 60 \
  /tmp/quill/redteam_runtime/rt_arr_deep_asan 100000
```

Representative output:

```text
built 100000
AddressSanitizer:DEADLYSIGNAL
==425974==ERROR: AddressSanitizer: stack-overflow on address 0x7ffe338e5ff0
    #0 0x55ce829b8540 in q_arr_release /path/to/quill/runtime/quill_rt.c:1902:12
    #1 0x55ce829b8661 in q_arr_release /path/to/quill/runtime/quill_rt.c:1904:59
    #2 0x55ce829b8661 in q_arr_release /path/to/quill/runtime/quill_rt.c:1904:59
...
SUMMARY: AddressSanitizer: stack-overflow /path/to/quill/runtime/quill_rt.c:1902:12 in q_arr_release
==425974==ABORTING
```

gdb on the Quill binary at depth 300,000 also shows a long recursive chain of `q_arr_release` frames ending in SIGSEGV.

### Expected vs actual

- **Expected:** Dropping a deeply nested container completes without corrupting the process; if unsupported, the runtime should report a controlled error before overflowing the C stack.
- **Actual:** Normal cleanup overflows the C stack and terminates the process with SIGSEGV. The depth is controlled by program data (for example, a loop bound or command-line argument).

### Impact

A Quill program can be terminated deterministically during cleanup using a language-valid recursive type and a loop. If the nesting depth is influenced by untrusted input, this becomes a denial-of-service primitive. The crash occurs after construction, so failure may happen far from the code that introduced the depth.

### Reproducibility

Deterministic at a fixed stack limit and sufficiently high depth. The C harness reproduces the failure without relying on Quill code generation, and ASan reports the exact recursive function.

### Remediation

- Replace recursive container release with an explicit work stack like `q_json_release`, or add a bounded traversal/worklist for `QArr`/`QMap` values.
- For struct elements, ensure drop hooks can be scheduled onto the worklist instead of calling back into release recursively; this may require a runtime visitor/ownership hook protocol or a depth-limited fallback.
- As an interim mitigation, enforce a language/runtime nesting-depth limit when constructing recursive containers, with a clear panic rather than stack exhaustion.
- Add regression tests for deep `struct Node { child: [Node] }` cleanup under both debug and release builds and under ASan.

---

## RT-02: Cycle checks are compiled out in release builds, leaking cyclic JSON graphs

- **Severity:** Medium
- **Class:** Memory/resource safety (reference-count cycle; leak)
- **Location:** `runtime/quill_rt.c:3841-3857` (`#ifndef NDEBUG` guards in `q_json_obj_set` and `q_json_arr_push`); build flags in `src/main.rs` add `-DNDEBUG` for `--release`.

### Root cause

The runtime checks for direct and indirect JSON cycles only inside `#ifndef NDEBUG`:

```c
#ifndef NDEBUG
    if (q_json_reaches(val, j)) q_panic_c("cycle: json array would contain itself indirectly", 0);
#endif
```

The release build compiles the runtime with `-O3 -DNDEBUG`, so indirect cycle construction is accepted. JSON values are reference-counted, and `q_json_release` only decrements child references while traversing nodes whose own count reaches zero. In a cycle, every node has an incoming reference from another node, so dropping all external references leaves each node at a positive reference count. Neither node is ever freed; the graph leaks silently.

The same guard pattern exists in `q_json_obj_set`, so object/array mixed cycles are also affected.

### Preconditions

- A release build (`--release`) of the Quill compiler, which defines `NDEBUG` for runtime compilation.
- Program code constructs an indirect JSON cycle, for example by pushing an array into one of its descendants.

### Minimal repro (Quill)

Source: `redteam/pocs/runtime/rt_json_cycle.quill`

```quill
import json;

fn main() {
    let a = json.array();
    let b = json.array();
    a.push(b);
    let b2 = a.at(0);
    b2.push(a);
    println("cycle-built");
    let s = b2.stringify();
    println(s);
}
```

Release build and run:

```sh
cd /path/to/quill
timeout 60 target/release/quill build --release \
  redteam/pocs/runtime/rt_json_cycle.quill --emit-c
cd redteam/pocs/runtime
timeout 20 ./.quill/rt_json_cycle
```

Observed with release:

```text
quill panic (line 0): json nesting too deep
exit 134
```

The cycle was accepted and only later rejected by the serializer's nesting limit. If the `stringify` call is omitted, the program exits normally and the cycle is leaked.

Default (non-release) build behavior for comparison:

```text
quill panic (line 0): cycle: json array would contain itself indirectly
exit 134
```

### Minimal repro and sanitizer evidence (C harness)

Source: `redteam/pocs/runtime/rt_json_cycle_runtime.c`.

```sh
cd /path/to/quill
clang -std=c11 -g -O1 -DNDEBUG -fsanitize=address,undefined \
  -fno-omit-frame-pointer -I runtime runtime/quill_rt.c \
  redteam/pocs/runtime/rt_json_cycle_runtime.c -pthread -lm \
  -o /tmp/quill/redteam_runtime/rt_json_cycle_ndebug
ASAN_OPTIONS=detect_leaks=1 timeout 30 \
  /tmp/quill/redteam_runtime/rt_json_cycle_ndebug
```

Representative output:

```text
built cycle: len(a)=1 len(b)=1
cycle dropped

=================================================================
==423422==ERROR: LeakSanitizer: detected memory leaks

Indirect leak of 64 byte(s) in 1 object(s) allocated from:
    #1 ... in q_arr_push_raw .../runtime/quill_rt.c:1932:20
    #2 ... in q_json_arr_push .../runtime/quill_rt.c:3856:5
...
Indirect leak of 24 byte(s) in 1 object(s) allocated from:
    #1 ... in q_json_new .../runtime/quill_rt.c:3108:22
...
SUMMARY: AddressSanitizer: 304 byte(s) leaked in 6 allocation(s).
```

Compiling the same harness without `-DNDEBUG` panic-aborts at `cycle: json array would contain itself indirectly` before the leak check.

### Expected vs actual

- **Expected:** Cycle rejection is consistent across build modes, or release builds use an iterative/cycle-safe ownership strategy that does not silently leak.
- **Actual:** Release builds accept cycles and leak all nodes in the cycle. Debug builds reject the same program. This is a build-configuration-dependent memory-safety behavior.

### Impact

Long-running release services that build JSON graphs from untrusted or dynamic input can leak memory on cycles. There is no diagnostic unless the graph is later serialized (which then panics). Repeated cycles can cause gradual memory exhaustion.

### Reproducibility

Deterministic with `-DNDEBUG`. The Quill PoC reproduces the release/debug behavior difference; the C harness gives a focused LSan report.

### Remediation

- Do not guard cycle detection with `NDEBUG`, or replace it with an iterative cycle check that is always enabled.
- If cycle support is intentionally allowed, implement cycle-aware ownership (weak references or a graph collector) instead of plain reference counting.
- Add a release-mode regression test that constructs an indirect JSON cycle and checks that it is rejected cleanly without leaking.

---

## RT-03: JSON parser and validator accept raw invalid UTF-8 and re-emit it

- **Severity:** Low
- **Class:** Correctness / JSON conformance
- **Location:** `runtime/quill_rt.c:3454-3475` (`qjv_string` used by `q_json_is_valid`), `runtime/quill_rt.c:3237-3251` and `3258-3260` (`qjp_string` fast/slow paths used by `q_json_try_parse`).

### Root cause

The JSON string parsers reject unescaped control characters below `0x20` and validate backslash escapes, including surrogate pairs in the parser, but they copy any other byte verbatim without validating UTF-8 sequences.

- The fast path copies raw bytes until `"` or `\` or a control byte.
- The slow path copies any non-control byte without calling `q_utf8_decode_one` or otherwise rejecting ill-formed UTF-8.
- `qjv_string`, used by `q_json_is_valid`, likewise accepts any byte `>= 0x20` that is not a quote or backslash.
- `qsb_json_escape` leaves bytes `>= 0x20` unchanged, so invalid bytes round-trip into output.

### Preconditions

- A string containing raw invalid UTF-8 bytes (for example `0xFF`, or an overlong sequence `0xC0 0x80`) is passed to `q_json_is_valid`, `q_json_try_parse`, or `q_json_parse`.

### Minimal repro

Source: `redteam/pocs/runtime/rt_json_invalid_utf8.c`. It probes ASCII, a lone `0xFF` byte inside a JSON string, and the overlong sequence `0xC0 0x80`.

```sh
cd /path/to/quill
clang -std=c11 -g -O1 -fsanitize=address,undefined \
  -fno-omit-frame-pointer -I runtime runtime/quill_rt.c \
  redteam/pocs/runtime/rt_json_invalid_utf8.c -pthread -lm \
  -o /tmp/quill/redteam_runtime/rt_json_invalid_utf8
timeout 20 /tmp/quill/redteam_runtime/rt_json_invalid_utf8
```

Observed (hex inspection confirms the raw bytes are preserved):

```text
ascii is_valid=1 parse=OK stringify="A"
lone_ff is_valid=1 parse=OK stringify="<raw 0xFF>"
overlong_c0_80 is_valid=1 parse=OK stringify="<raw 0xC0 0x80>"
```

### Expected vs actual

- **Expected:** A strict RFC 8259 JSON validator/parser rejects raw byte sequences that are not valid UTF-8, or the API documentation clearly states that strings are opaque bytes and UTF-8 validation is out of scope.
- **Actual:** Invalid byte sequences are accepted as valid JSON strings and emitted unchanged by the serializer.

### Impact

Applications that use `q_json_is_valid` or `q_json_try_parse` as an input gate can accept data that other JSON consumers reject or interpret differently. Serialized output can then be invalid UTF-8 JSON. No memory corruption was observed; this is a correctness/interoperability defect.

### Reproducibility

Deterministic. Both the fast path and the slow path preserve the invalid bytes.

### Remediation

- Validate UTF-8 in `qjv_string` and `qjp_string` (decode each non-ASCII sequence and reject invalid, overlong, surrogate, or out-of-range encodings), or explicitly document the byte-oriented behavior in the public header.
- Add tests for lone continuation bytes, overlong encodings, truncated sequences, and valid multi-byte UTF-8 followed by stringification.

---

## RT-04: Concurrency probes (no issue reproduced)

The following concurrency harnesses were built with ThreadSanitizer and run to completion without TSan reports.

### Concurrent join and slot reuse

Source: `redteam/pocs/runtime/rt_thread_join_tsan.c`

- 50 rounds.
- Each round spawns a Quill worker, starts four pthread joiners on the same handle, waits for them to enter `q_thread_join`, releases the worker, then performs a stale/repeated join.
- All joiners observed the worker's completion flag; exit status 0; no TSan diagnostics.

```sh
clang -std=gnu11 -g -O1 -fsanitize=thread -pthread -I runtime \
  runtime/quill_rt.c redteam/pocs/runtime/rt_thread_join_tsan.c -lm \
  -o /tmp/quill/redteam_runtime/rt_thread_join_tsan
TSAN_OPTIONS=halt_on_error=1 timeout 120 \
  /tmp/quill/redteam_runtime/rt_thread_join_tsan
```

### Shared refcounts and TLS pools

Source: `redteam/pocs/runtime/rt_refcount_tsan.c`

- Eight pthreads concurrently retain/release shared `QStr`, `QArr`, `QMap`, and `QJson` objects.
- Each pthread also allocates/releases objects through the thread-local pools and exits so the TLS cleanup destructor runs.
- Exit status 0; no TSan diagnostics.

```sh
clang -std=c11 -g -O1 -fsanitize=thread -pthread -I runtime \
  runtime/quill_rt.c redteam/pocs/runtime/rt_refcount_tsan.c -lm \
  -o /tmp/quill/redteam_runtime/rt_refcount_tsan
TSAN_OPTIONS=halt_on_error=1 timeout 120 \
  /tmp/quill/redteam_runtime/rt_refcount_tsan
```

### Other hypotheses checked

- **Concurrent `q_thread_join` on one handle / stale handles:** protected by the registry mutex and generation check; no premature return or race reproduced.
- **Thread-local pool teardown:** TSan clean in the refcount/TLS harness.
- **Deep map value release:** `redteam/pocs/runtime/rt_map_release_deep.c` was built and tested at 500,000 normal depth and 200,000 ASan depth; it did not crash in this configuration. It is retained as a coverage probe but is **not** counted as a confirmed finding. RT-01 is confirmed for the array/struct path.
- **`q_map_set_raw` key/value aliasing with rehash:** source inspection noted that `q_map_maybe_grow` runs before `key`/`val` are copied. No language-level path was found that passes pointers into map slot storage, and the public introspection APIs copy values out, so this was not reproduced as a reachable finding.
- **POSIX atomic-write `write()` returning 0:** source inspection shows the loop would not advance if `write` returned 0, but this was not reproduced on a normal filesystem and is listed as a potential hardening item only.

## Coverage and Gaps

### Reviewed

- Runtime public API and implementation for strings/refcounts/pools, arrays, maps, JSON parse/validate/serialize/cycle checks/release, file I/O, atomic writes, threads, sockets, and build flags in `src/main.rs`.
- Compiler-generated ownership patterns for JSON pushes/gets and struct drop/retain hooks to establish reachability.
- Existing memory and concurrency tests for ownership expectations and known hardening coverage.

### Verification performed

- Repro builds and runs under `timeout` with default stack limit (8 MB).
- ASan + UBSan harnesses for deep array release, JSON cycle release, and invalid UTF-8 parsing.
- gdb stack backtrace for the Quill deep-release crash.
- TSan harnesses for concurrent join/slot reuse and shared retain/release/TLS cleanup.
- LSan leak report for the release-only JSON cycle.

### Gaps

- Windows-specific thread handling, file replacement, and FLS pool cleanup were not executed (Linux-only environment).
- No full-system network/fuzzing campaign was run; socket helpers were inspected but not subjected to protocol-level adversarial tests.
- The deep-map-release probe did not reproduce a crash in the tested compiler/optimization configuration; the underlying recursive element-release helper still warrants an iterative redesign as part of RT-01.
- No claim is made about compiler type-system soundness or code generation beyond the runtime paths exercised here.
- The invalid-UTF-8 behavior is a conformance/correctness finding, not a memory-safety vulnerability.

## PoC Index

All files are under `/path/to/quill/redteam/pocs/runtime/`:

- `rt_deep_array_release.quill` — language-level recursive struct/array depth PoC (RT-01).
- `rt_arr_release_deep.c` — runtime harness mirroring generated drop/retain hooks (RT-01).
- `rt_json_cycle.quill` — release-mode JSON cycle acceptance PoC (RT-02).
- `rt_json_cycle_runtime.c` — focused JSON cycle/LSan harness (RT-02).
- `rt_json_invalid_utf8.c` — invalid UTF-8 parser/validator probes (RT-03).
- `rt_thread_join_tsan.c` — concurrent join and slot reuse TSan harness (RT-04).
- `rt_refcount_tsan.c` — shared refcount and TLS pool TSan harness (RT-04).
- `rt_map_release_deep.c` — deep map-release coverage probe (not a confirmed finding).
