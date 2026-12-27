# Quill Benchmark Plan (Mission 01)

## 1. Objective
Establish a **reproducible, fair, multi-language baseline** before and after performance/architecture changes, comparing Quill against C, C++, Rust, and Go using equivalent algorithms, identical verified stdout, and pinned toolchain settings.

## 2. Environment & Toolchain (Pinned)
- **CPU:** 11th Gen Intel(R) Core(TM) i5-11400H @ 2.70 GHz (12 logical CPUs)
- **RAM:** 15 GiB
- **OS / Kernel:** Linux `7.3.5-2-cachyos` x86_64
- **Compilers:**
  - Quill: `target/release/quill` (`--release` → `cc -std=c11 -O3 -DNDEBUG -flto`)
  - C: `gcc (GCC) 16.2.1 20260810` (`-std=c11 -O3`)
  - C++: `g++ (GCC) 16.2.1 20260810` (`-std=c++20 -O3`)
  - Rust: `rustc 1.99.1` (`-O`)
  - Go: `go 1.27.4` (`go build`)

## 3. Workloads (`bench/suite/`)
| Workload | Algorithm | Languages | Notes |
| --- | --- | --- | --- |
| `startup` | Print `"ok"` and exit | Quill, C, C++, Rust, Go | Process startup + minimal runtime init |
| `scalar` | 200M `i % 7` loop + `fib(34)` | Quill, C, C++, Rust, Go | Measures checked vs unchecked scalar codegen |
| `mem_rc` | 3M push/pop of shared heap strings | Quill, C, C++, Rust, Go | Quill RC vs C `strdup`/free vs C++ `shared_ptr` vs Rust `Rc` vs Go GC string |
| `containers` | 2M iters: array push/pop, map set/has/get, string concat, struct update, enum match | Quill, C, C++, Rust, Go | End-to-end mixed runtime workload |
| `map_ops` | 1M insert, reserved insert, update, hit, miss, keys, remove | Quill, C++, Rust, Go | Granular hash-map comparison |
| `str_ops` | 20k append + split + replace + join | Quill, C++, Rust, Go | String allocation & builder performance |
| `json_rt` | Parse + query + stringify loop on nested JSON | Quill, Go | Stdlib-only comparison (C/C++/Rust lack stdlib JSON) |

## 4. Metrics & Methodology
- **Wall-clock time:** 1 warmup run + 5 interleaved measured rounds; report **median** and **IQR** (ms).
- **Peak RSS:** `ru_maxrss` via Python `resource.getrusage` / `os.wait4` (KiB).
- **Binary size:** exact bytes on disk (`os.path.getsize`).
- **Compile time:** cold (fresh build) and warm (second build) in ms.
- **Correctness gate:** stdout must match exactly across every language for each workload; failures abort scoring.
- **Raw artifacts:** stored in `bench/suite/results/baseline.json` (includes exact compiler versions, flags, stdout hashes, and every individual timing sample).

## 5. Historical Quick Reference (`bench/run.sh`, baseline `6ae6de9`)
From `scripts/validate.sh --fast` on `6ae6de9`:
- `scalar`: Quill `0.184 s`, C `0.170 s`, Rust `0.174 s`
- `mem_rc`: Quill `0.006 s`, C `0.013 s`, Rust `0.006 s`
- `containers`: Quill `0.051 s`, C `0.008 s`, Rust `0.039 s`
- `map_ops` (3M): Quill insert `290 ms` (reserved `172 ms`), update `141 ms`, hit `has+get` `106 ms`, `get_or` `106 ms`, miss `114 ms`, `keys()` `35 ms`, remove `111 ms`, clear `5 ms` vs Rust insert `108 ms`, update `137 ms`, hit `has+get` `223 ms`, `get_or` `157 ms`, miss `59 ms`, `keys()` `6 ms`, remove `127 ms`, clear `0 ms`.

## 6. Verified 5-Language Baseline (`bench/suite/results/baseline.json`)

Measured on branch `mission01-maturation` (`6db632f`) with **1 warmup + 5 interleaved rounds** and true child Peak RSS via a compiled C `posix_spawn` + `wait4` helper. Stdout parity verified across all languages for every workload.

| Workload | Quill (`--release`) | C (`gcc -O3`) | C++ (`g++ -O3`) | Rust (`rustc -O`) | Go (`go 1.27.4`) |
| --- | ---: | ---: | ---: | ---: | ---: |
| `startup` (median ms / RSS / bin) | **0.294 ms** / 2,032 KiB / 16.2 KB | 0.278 ms / 2,016 KiB / 16.0 KB | 0.742 ms / 4,068 KiB / 16.2 KB | 0.366 ms / 2,592 KiB / 4.54 MB | 0.675 ms / 5,608 KiB / 2.41 MB |
| `scalar` (200M + `fib(34)`) | 183.930 ms / 2,160 KiB | 168.678 ms / 2,160 KiB | 169.004 ms / 4,196 KiB | 173.325 ms / 2,416 KiB | 161.637 ms / 5,668 KiB |
| `mem_rc` (3M push/pop shared str) | **2.455 ms** / 2,152 KiB | 13.139 ms / 2,160 KiB | 8.404 ms / 4,076 KiB | 5.860 ms / 2,580 KiB | 2.664 ms / 5,608 KiB |
| `containers` (2M mixed) | 49.201 ms / 2,280 KiB | 8.359 ms / 2,312 KiB | 10.567 ms / 4,196 KiB | 39.349 ms / 2,596 KiB | 38.844 ms / 10,264 KiB |
| `str_ops` (20k append/split/replace/join) | 5.281 ms / 4,796 KiB | — | 2.726 ms / 6,656 KiB | 1.348 ms / 3,816 KiB | 1.934 ms / 9,816 KiB |
| `json_rt` (10k parse+query+stringify) | **14.458 ms** / 2,184 KiB / 26.3 KB | — | — | — | 54.122 ms / 11,368 KiB / 4.02 MB |

Key takeaways:
- **Immortal static literals (`Q_RC_IMMORTAL`)** plus LTO cut `mem_rc` from ~6 ms down to **2.455 ms** (faster than Rust `Rc`, C++ `shared_ptr`, C `strdup/free`, and Go).
- **Checked `i64` arithmetic** adds only ~9% on `scalar` vs unchecked C `-O3` (183.9 ms vs 168.7 ms).
- **`json_rt`** is **3.74× faster** and uses **5.2× less Peak RSS** than Go `encoding/json` with a 26 KB binary vs 4.0 MB.
- **Clear optimization targets:** `containers` (49.2 ms vs Rust 39.3 ms / C 8.4 ms, dominated by `QMap`) and `str_ops` (5.28 ms vs Rust 1.35 ms, because Quill `split` allocates each substring).

## 7. Phase 9 Verified 5-Language Results (`bench/suite/results/phase9.json`)

Measured on commit `619f306` with **2 warmups + 7 interleaved rounds**, true child Peak RSS (`posix_spawn` + `wait4`), extended dispersion stats (`mean`, `median`, `min`, `max`, `iqr`, `stdev`), and **100% verified stdout parity across all 5 languages on all 6 workloads**. `baseline.json` is preserved untouched.

| Workload | Quill Baseline | Quill Phase 9 | Delta (Speedup) | C (`gcc -O3`) | C++ (`g++ -O3`) | Rust (`rustc -O`) | Go (`go 1.27.4`) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `startup` | 0.294 ms | **0.288 ms** | −2.0% (1.02×) | 0.290 ms | 0.725 ms | 0.377 ms | 0.740 ms |
| `scalar` | 183.930 ms | **183.821 ms** | −0.1% (1.00×) | 168.621 ms | 168.950 ms | 173.020 ms | 161.407 ms |
| `mem_rc` | 2.455 ms | **2.441 ms** | −0.6% (1.01×) | 12.869 ms | 8.265 ms | 5.688 ms | 2.679 ms |
| `containers` | 49.201 ms | **21.806 ms** | **−55.7% (2.26×)** | 8.132 ms | 10.125 ms | 38.273 ms | 37.525 ms |
| `str_ops` | 5.281 ms | **1.976 ms** | **−62.6% (2.67×)** | 1.606 ms | 2.597 ms | 1.219 ms | 1.865 ms |
| `json_rt` | 14.458 ms | **13.122 ms** | **−9.2% (1.10×)** | 7.456 ms | 6.588 ms | 8.200 ms | 52.000 ms |

### `json_rt` Fairness Caveats
Quill (`q_json_parse`/`q_json_ser`) and Go (`encoding/json`) run full **RFC 8259 validating** parsers with hash-table objects, string escaping/unescaping, and nesting limits. The newly added `json_rt.{c,cpp,rs}` stdlib-only benchmarks are simplified non-validating DOM parsers (no float/exponent/escape validation; `json_rt.c` uses linear-scan `JField[]` lookup instead of a hash map; `json_rt.{cpp,rs}` pre-allocate 128B output buffers). Treat those three figures as lower-bound reference points, not strict apples-to-apples RFC 8259 comparisons.

### Phase 9 Granular `map_ops` (3M `int -> int`)
| Operation | Quill Baseline | Quill Phase 9 | Rust `HashMap` | Ratio (vs Rust) |
| --- | ---: | ---: | ---: | ---: |
| `insert new (3M)` | 290 ms | **79 ms** | 105 ms | **1.33× faster** |
| `insert reserved (3M)` | 172 ms | **47 ms** | — | — |
| `update existing (3M)` | 141 ms | **65 ms** | 129 ms | **1.98× faster** |
| `hit has+get (3M)` | 106 ms | **61 ms** | 212 ms | **3.48× faster** |
| `hit get_or (3M)` | 106 ms | **61 ms** | 149 ms | **2.44× faster** |
| `miss has (3M)` | 114 ms | **23 ms** | 58 ms | **2.52× faster** |
| `keys()` | 35 ms | **9 ms** | 6 ms | 1.50× slower |
| `remove (3M)` | 111 ms | **45 ms** | 122 ms | **2.71× faster** |
| `clear` | 5 ms | **0 ms** | 0 ms | tied |


## 8. Planned Phase 10B Benchmarks

`bench/suite/results/baseline.json` and `bench/suite/results/phase9.json` remain untouched reference artifacts; Phase 10B results go to a new file (e.g. `phase10b.json`).

| Workload | Purpose |
| --- | --- |
| `result_prop` | Hot loop with `?` propagation vs explicit `match` vs panic/sentinel; checks zero allocation and LTO inlining of `Result` |
| `option_container` | `[Option[int]]` and `[Option[str]]` throughput and Peak RSS; decides whether niche optimization is ever worth it |
| `hir_check_30k` | `quill check` time and RSS on the 30k-LOC stress file; compare with the 79.3 ms pre-HIR figure |

Existing workloads must not regress against `phase9.json` after the codegen cutover (M4).
