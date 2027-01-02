# Quill Release Readiness Report — v0.1.0 Experimental Release

> Historical snapshot (2026-12-27, RC commit `1a14a3f`). Numbers below (157
> Rust / 34 Quill tests, phase-15 platform checks) describe that snapshot;
> current validation and evidence live in `docs/PERFORMANCE_REPORT.md` §19.11
> (including `docs/evidence/validation_6d86eca.log`), `docs/evidence/`, and
> `bench/*/results/phase21.json`. Later changes include
> `quill help <command>`, nonblocking `net` helpers, the additive
> `quill-test/1` `tests` field, and static `E187` match exhaustiveness checks.

Date: 2026-12-27. Repository: `/path/to/quill`, branch
`exp/concurrency-runtime`. Base commit: `5e60c68` (final persistent-security
mission report). Release-candidate commits: `bba8b2d`, `27ca663`, `dc31919`,
`6f9c6e1`, `1a14a3f`, `9fcbc69` (see [section 9](#9-deliverables-and-commits)).

## 0. Verdict

> **Update 2026-12-27 (experimental release, Arch Linux primary).** Quill
> v0.1.0 is now prepared as an **experimental release**. Its primary validated
> environment is **Arch Linux and Arch-based distributions (x86_64)**, validated
> on CachyOS Linux; other Linux distributions, macOS and Windows have not
> received equivalent native validation and are not guaranteed to work. See
> [`docs/PLATFORM_SUPPORT.md`](PLATFORM_SUPPORT.md). The license was approved
> and applied earlier (MITNC-1.0, `Copyright (c) 2026 tuno473`; root `LICENSE`,
> `license-file` metadata, `THIRD_PARTY_NOTICES.md`). Hosted GitHub Actions is
> **not a release requirement** and was not executed (the owner cannot use
> GitHub Actions); the earlier hosted-CI condition in this report is
> superseded.

**READY** for an **experimental v0.1.0 release** on the primary validated
environment (Arch Linux and Arch-based distributions, x86_64).

The toolchain builds, installs, validates, and runs on the validated Arch-based
host, and the full validation gate passed from a fresh export. No mandatory
external condition remains for this experimental release; users must accept
the explicitly experimental scope, the primary validated environment, and the
documented security/platform/performance limitations:

1. **Experimental platform scope:** primary validated environment is Arch Linux
   and Arch-based distributions (x86_64), validated on CachyOS Linux. Other
   Linux distributions, macOS and Windows are not equivalently validated;
   compatibility outside Arch Linux is experimental and feedback/testing is
   welcome. Windows is only cross-compiled from Linux via `zig cc` (+ optional
   Wine smoke), not natively validated. See
   [`docs/PLATFORM_SUPPORT.md`](PLATFORM_SUPPORT.md).
2. **Accepted security/performance scope:** TOCTOU, `--link`/`CPATH`, NET-05,
   and related boundaries remain as documented; atomic refcounts stay enabled
   (`mem_rc` ~2.15x tradeoff accepted).
3. **License:** MITNC-1.0 is source-available, not OSI/SPDX listed; channels
   requiring OSI/SPDX may reject it.

No code or security regression was found in the release work; this is an
experimental release, not a declaration of production maturity or full
cross-platform compatibility.

## 1. Scope and constraints observed

- Work was confined to `/path/to/quill`; the protected repository
  `/path/to/quill-baseline` was never modified. Re-verified at the end of the mission:
  HEAD `8ef6d4919e729264c18dab42f7c3fc1359b09bdb`, clean `git status`, aggregate
  content hash (excluding `.git`/`target`)
  `1852cbdcbc796e281faeef5cd8d44d9a234b010f915f21e9e903f4326b0b150c`, identical
  to the mission-start baseline.
- No push, package publication, merge to Stable, or history rewrite was done.
  Existing security reports, PoCs, tests, and commit history are preserved.
- All new files were committed in logical commits; the working tree is clean.

## 2. Release-candidate validation evidence

### 2.1 Prior security mission baseline

`docs/PERSISTENT_SECURITY_MISSION_REPORT.md` records full validation on
`13e7025` (code `11d40be`): `validate.sh` exit 0, 21 steps PASS, frontend fuzzing
20,000 cases, runtime fuzzing 100,000 iterations, mutation testing 17/17, and
Windows x86_64/x86 cross-compile plus Wine smoke. An independent Cycle 9
re-attack confirmed the earlier PoCs are blocked and found only the accepted
race-only SSG config TOCTOU (PoC in `redteam/mission/cycle9/ssg_config_toctou/`).

### 2.2 Clean-checkout ordering bug found and fixed

A fresh `git archive HEAD` export at `5e60c68` (no `target/`) exposed a
release-engineering bug: `cargo test --release` does not build
`target/release/quill`, so
`hir::m5_tests::m5_legacy_backend_skips_hir_only_and_default_runs_them` failed
(156 passed, 1 failed) and later `validate.sh` steps that invoke the release
binary failed. Fix (`27ca663`): `scripts/validate.sh` now runs
`cargo build --release` before the tests.

### 2.3 Fresh-export build and install (at `5e60c68`, package/build behavior unchanged by RC commits)

- `cargo build --release`: success in 25.7 s, 7 warnings, binary 3,200,880 B.
- `cargo build` (debug): success in 5.2 s, 7 warnings, binary 29,794,648 B.
- `cargo install --path . --root /tmp/quill/rc_release/install`: success;
  installed binary prints `quill 0.1.0` and compiles/runs a program.
- `target/release/quill --version` → `quill 0.1.0`; `Cargo.toml`, `Cargo.lock`,
  and `src/main.rs` `VERSION` are consistent at 0.1.0.
- Behavior matrix: one simple program plus all four `examples/*.quill`, with
  `--cc gcc` and `--cc clang`, in default and `--release` mode (20 runs), all
  exit 0 with expected output; one run with the debug compiler binary.
- `quill new` → `quill build` / `quill run` / `quill test` / the built
  `.quill/main` binary all worked.
- `--help` lists all commands and flags; there is no per-subcommand help.
  `run ... -- args` works and is now documented.

### 2.4 Reproducibility (same host/toolchain)

- Compiler `cargo build --release` sha256
  `41b5183794253e4d28a89202adbfcc11e29ffb7fbf103b408fea4ff5d479b77a` matched
  across two fresh exports, two output paths, and a `cargo clean` rebuild.
- `quill build --release` output matched across two builds in one directory and
  across two directories: gcc
  `a8441976eb2c430c660ab87d2ed46f21896fff3a1ca6cf8e4677cc22806b11ee`, clang
  `a635941c444edd70d7d4cc54282a205523f3f33db24f777d97d2a5074d9cf935`.
- Limit: different C compilers produce different binary hashes; this is a
  same-host/same-toolchain observation, not a cross-machine guarantee.

### 2.5 Validation runs

- Fast validation on `5e60c68` after a manual `cargo build --release`
  (`scripts/validate.sh --fast`, default timeouts): exit **77**
  `VALIDATION INCOMPLETE: 2 step(s) SKIPPED` because `--fast` skips fuzzing and
  mutation. All 19 executed steps printed `PASS`; 0 `FAIL`, 0 `TIMEOUT`, 0
  `SKIP` step lines. Log:
  `/tmp/quill/rc_release/validate_fast_default_timeout.log` (machine-local).
  Windows cross-compile plus Wine smoke passed for x86_64 and x86 (zig 0.17.1,
  wine 11.22). Note: an artificial `TEST_TIMEOUT=120` run timed out in the arith
  panics step; default 600 s passes (not a repository failure).
- Full validation on the release-candidate tree from a fresh `git archive`
  export of `1a14a3f` (commit after all code, script, CI, and bench changes;
  later commits changed docs only): `bash scripts/validate.sh` with default
  timeouts (`TEST_TIMEOUT=600`, `MUTATION_TIMEOUT=1200`) and no `--fast`:
  **exit 0, `VALIDATION OK`, 0 FAIL, 0 TIMEOUT, 0 SKIP**, 1276 s wall time.
  Top-level steps (21) all PASS: build compiler (`cargo build --release` from
  a tree with no `target/`), cargo tests (157 passed, 0 failed), quill tests
  (34 passed, 0 failed, 3 informational module skips), memory suites GCC and
  Clang, concurrency harness (TSan reports no races; 2 of 23 sub-checks skipped
  under TSan by design and run in the ASan/UBSan/LSan configuration), arith
  panics, security runtime/SSG/build cache/import confinement, apps, SSG
  functional + fuzzer, portable overflow fallbacks, Windows cross-compile
  (zig 0.17.1) + Wine smoke for x86_64 and x86 (wine 11.22), M5 main Result
  probe, tooling tests, phase-2 features, validation meta-tests (18 checks),
  fuzzing (frontend 20,000 cases, 498 parsed, 496 accepted; runtime 100,000
  iterations, seed end `236426043618196090`), mutation testing (17/17
  detected), benchmarks. Log: `/tmp/quill/rc_release/validate_full_final.log`
  (machine-local).

### 2.6 Host tools

CachyOS Linux x86_64, kernel 7.3.5; rustc/cargo 1.99.1 (edition 2024, root
crate zero dependencies); gcc 16.2.1; clang 23.1.5; python3 3.14.10; zig 0.17.1;
wine 11.22; go 1.27.4 (optional benchmarks only).

## 3. Security boundary assessment

- The full security regression suite is preserved and passes
  (`scripts/test_security_runtime.sh`, `security_ssg_regression.sh`,
  `security_build_regression.sh`, `security_import_regression.sh`,
  `apps/tests/test_security_apps.py`, `tests/security/*`, `redteam/` evidence).
- Accepted, documented boundaries (from
  `docs/PERSISTENT_SECURITY_MISSION_REPORT.md`):
  - **TOCTOU** between `lstat`/`readlink` and later path-based access in a
    shared, writable directory; confirmed at the SSG config boundary (requires
    concurrent write access to the site directory, which already allows
    modifying project sources). Root fix requires fd-based
    `openat`/`O_NOFOLLOW` reads across SSG/runtime and is not in this RC.
  - **`--link`** forwards compiler/linker options and **`CPATH`** selects
    headers; both are caller-trusted and not symbol-probed.
  - **NET-05:** example HTTP servers use four blocking workers; slow clients
    delay legitimate requests up to bounded timeouts (availability limitation).
  - Hardlinks are outside confinement scope; non-UTF-8 filenames were not
    fuzzed; external symlinks outside the canonical anchor are caller-trusted.
  - Native C API embedding assumes valid retained handles; indirect C-API array
    cycles and `q_json_release` OOM worklist drop are unverified (not reachable
    from typed Quill code).
- Platform scope: **experimental release; primary validated environment is Arch
  Linux and Arch-based distributions (x86_64)**, validated on CachyOS Linux.
  Other Linux distributions, macOS and Windows are not equivalently validated;
  compatibility outside Arch Linux is experimental and not guaranteed. Windows
  runtime paths target MinGW-w64; only cross-compilation from Linux via
  `zig cc` (plus optional Wine smoke on Linux, not native Windows) is checked.
  Native Windows, macOS, other architectures, and 32-bit Windows `SOCKET`
  width were not validated.
- This report makes no claim of universal/absolute security.

## 4. Performance assessment

Interleaved benchmark (`bench/suite/rc_overhead.py`, 5 reps, base built locally
from `8ef6d49`, current `5e60c68`; same host as above). Full detail in
[docs/PERFORMANCE_REPORT.md](PERFORMANCE_REPORT.md).

| Workload | base Quill | current Quill | C | C++ | Rust | Go |
|---|---:|---:|---:|---:|---:|---:|
| startup (ms) | 0.445 | 0.404 | 0.364 | 0.884 | 0.470 | 0.813 |
| scalar (ms) | 189.085 | 184.654 | 170.112 | 172.807 | 177.728 | 165.200 |
| **mem_rc (ms)** | **11.631** | **24.972** | 12.995 | 8.480 | 5.982 | 2.699 |
| containers (ms) | 65.228 | 18.703 | 8.524 | 10.633 | 39.236 | 38.639 |
| str_ops (ms) | 371.745 | 2.251 | 1.701 | 2.880 | 1.310 | 1.940 |
| json_rt (ms) | 13.761 | 8.258 | 7.758 | 6.917 | 8.669 | 54.286 |

- **`mem_rc` ~2.15× overhead:** caused by commit `eda209f` replacing non-atomic
  refcounts with `__atomic_add_fetch(..., __ATOMIC_RELAXED)` and
  `__atomic_sub_fetch(..., __ATOMIC_ACQ_REL)` in `runtime/quill_rt.c` (lines
  252–253). On x86 each retain/release emits `lock xadd`; the `mem_rc` loop
  performs several retain/release pairs per iteration, dominated by atomic RMW.
  C `strdup`/`free`, C++ and Go references do not pay this cost; Rust `Rc` is
  non-atomic single-thread.
- **Decision:** keep atomic refcounts. They back the documented guarantee that
  shared `str`/`[T]`/`Map`/`Json` values can be retained/released across threads
  and a JSON graph read concurrently. Safe reduction needs a design change
  (thread/escape analysis, ownership/Codegen elimination of redundant
  retains/releases, or a proven-unique fast path with sanitizer and concurrency
  coverage); none was attempted in this RC. No blind/risky optimization was
  applied.
- Other workloads improved vs the local base (containers ~3.5×, str_ops ~165×,
  json_rt ~1.7×) because of accompanying codegen work; RSS is comparable
  (~1.9–2.3 MiB most workloads, ~4.5 MiB str_ops).
- Historical tracked results (`bench/suite/results/`, `apps/bench/results/`)
  use a different methodology/commit pair and are retained as historical, not
  refreshed.
- Not re-run for this report: `bench/suite/run.py` full multi-language suite
  (`bench/run.sh` runs inside validation) and `ssg/scripts/bench.sh`. Results are
  single-host/single-toolchain; not a cross-machine guarantee.

## 5. Developer experience and documentation

- `README.md` rewritten in English for the v0.1.0 RC: install, CLI, language at
  a glance, stdlib/methods, memory/safety model, known limitations, tests,
  layout, docs (license section now states MITNC-1.0 and links the notices).
- Added `docs/GETTING_STARTED.md` (prerequisites, build/install, first project,
  single file, examples, stdlib, Option/Result, FFI, validation, troubleshooting),
  `docs/LANGUAGE_REFERENCE.md` (types, operators/checked arithmetic, control
  flow, functions/contracts, structs/enums/match, macros/traits/closures,
  Option/Result/`?`, modules, stdlib, memory model, FFI, CLI, error handling,
  limitations), `docs/PERFORMANCE_REPORT.md`, and `examples/README.md`.
- Verification: code snippets in README/GETTING_STARTED/LANGUAGE_REFERENCE were
  compiled and run with the release compiler in `/tmp/quill/rc_doccheck`
  (`t1`–`t7`: struct/enum/match/contracts → `area = 12.0`, `fact(10) = 3628800`;
  `?`/`Option`/`Result` → `12`, `odd`, `3`; macros → `42`, `12`; traits →
  `Point`/`Point`; closures → `15`/`17`; generics → `9`/`x`; `import os`/`args`
  → `args: 1`). All four `examples/*.quill` pass `quill check` and run.
- Factual corrections during doc review (verified against
  `src/hir/check.rs`, `src/hir/resolve.rs`, `src/hir/codegen`): `Map` keys must
  be hashable `int`/`str`/`bool`/`()` or structs/enums of those — `float` is
  rejected (E103); global `read_file` returns `""` on error (does not panic);
  `arr.get`/`arr.first`/`arr.last`/`map.get` return `T`/`V` and panic when
  missing (not `Option`); `?` in `main` works via `main() -> Result[(), E]`.
- CLI/error clarity: `quill --help` is a one-screen listing; there is no
  per-subcommand help (minor). Diagnostics have stable codes (e.g. E103, E135,
  E143/E144, E267, E269) and a JSON form via `--json`.
- Legacy docs (`docs/STDLIB.md`, `docs/MEMORY_MODEL.md`,
  `docs/COMPILER_ARCH.md`, `docs/ROADMAP.md`, etc.) remain mostly Spanish
  historical design docs; their validity notes are consistent with the new
  English reference, which takes precedence where they conflict.

## 6. Repository hygiene

- Removed 7 tracked benchmark ELF binaries (`bench/bench_c`, `bench/bench_rs`,
  `bench/containers_c`, `bench/containers_rs`, `bench/map_ops_rs`,
  `bench/mem_c`, `bench/mem_rs`; 17.41 MiB) and added ignore rules in
  `.gitignore`; `bench/run.sh` regenerates native binaries from source.
- `git ls-files` audit: no tracked ELF binaries, no `.quill/`, `target/`,
  `__pycache__/`, `.pyc`, or temp artifacts.
- Deliberately retained tracked generated/historical files: `ssg/demo/dist/`
  (committed by project design per `ssg/.gitignore`), `apps/bench/results/`,
  `bench/suite/results/`, `ssg/docs/bench-results.tsv`, and red-team evidence
  logs. Local absolute paths and unrelated details were scrubbed in the
  2026-12-29 public update; benchmark host metadata is retained for
  reproducibility.
- No secrets/tokens/private keys found in tracked files.
- Dependencies: root compiler crate has zero crate dependencies (`Cargo.lock`
  contains only `quill`); example Rust apps (`apps/json_processor/rust`,
  `apps/notes_cli/rust`) use pinned permissive crates.io crates (serde,
  serde_json and transitive crates); C apps link system `json-c`. No vendored
  source directory.
- License: **MITNC-1.0 applied** (root `LICENSE`, `Copyright (c) 2026 tuno473`,
  SHA-256 `18c843fffc23fb9644f75cbf923a3f4b41c428674e37caae1481873fa152cf93`);
  `license-file` metadata in root (`LICENSE`) and example app manifests
  (`../../../LICENSE`); attribution in `THIRD_PARTY_NOTICES.md`.
- CI: the optional `.github/workflows/ci.yml` was hardened earlier (SHA-pinned
  actions, Rust 1.99.1, checksum-verified Zig 0.14.1, 60-minute timeout); the
  Zig 0.14.1 Windows cross/Wine and Wine-free compile-only paths were verified
  locally. Hosted GitHub Actions is **not a release requirement** for this
  experimental release and was not executed (GitHub Actions is unavailable to
  the owner). Local fresh-export validation is the release evidence.

## 7. Unresolved blockers and accepted limitations

**Release blockers**

None known for an **experimental v0.1.0 release** on the primary validated
environment (Arch Linux and Arch-based distributions, x86_64). License is
resolved (MITNC-1.0 applied; see
`docs/FINAL_LICENSE_AND_RELEASE_VERIFICATION.md`). Hosted CI is **not a
requirement** (GitHub Actions is unavailable to the owner) and no hosted run is
claimed. No known code, build, test, security-regression, or documentation
blocker was found.

**Accepted limitations / residual risks (documented, not fixed)**

- Platform: **experimental release, Arch Linux and Arch-based distributions
  (x86_64) as primary validated environment** (validated on CachyOS Linux).
  Other Linux distributions, macOS and Windows are not equivalently validated
  and not guaranteed to work; native Windows/macOS, other architectures and
  other Rust versions are unverified; Windows is Linux→MinGW-w64 cross-compile
  + optional Wine smoke only (not native validation).
- Security boundaries: SSG config TOCTOU (concurrent directory writer),
  `--link`/`CPATH` caller-trusted inputs, NET-05 slow-client availability,
  hardlinks/non-UTF-8/external symlinks/C-API embedding assumptions; no absolute
  security claim.
- Memory/concurrency: RC cycles are not collected (`Weak[T]` absent); `thread.spawn`
  cannot capture variables or accept nested closures; no channels; `net` is
  blocking; mutating a shared `Json` graph concurrently is unsupported.
- Contracts: `requires`/`ensures` are runtime checks only (no formal verifier).
- Language shortcuts: no nested enum patterns; enum `match` coverage is static
  (`E187`); strings byte-indexed with Unicode-aware case functions; `float`
  not allowed as `Map` key.
- CLI: no per-subcommand `--help`; no `quill.toml` search rules documented in
  `--help`; `QUILL_BACKEND=legacy` lacks Option/Result/`?`.
- Tests/tooling not verified in this mission: native non-Arch platform
  validation (other Linux distributions, Windows, macOS); GitHub Actions is
  not used/required; `zig 0.14.1` was only checked for the Windows cross
  script; `bench/suite/run.py` full suite and
  `ssg/scripts/bench.sh`; non-UTF-8 filename fuzzing; IPv6 connect; EINTR fault
  injection; 2 GiB send-chunk path; C-API embedding OOM/indirect array cycle;
  partial full validation only in the one run recorded in section 2.5.
- Historical Spanish docs remain; some contain stale milestone notes (marked
  historical/validity notes).
- The full validation log is archived sanitized at
  `docs/evidence/validation_442d99b.log` (SHA-256 sidecar); benchmark JSON
  lives under `bench/*/results/` and the scripts reproduce both.

## 8. Assumptions

- Target deployment for this experimental release is Arch Linux and Arch-based
  distributions (x86_64) with gcc or clang and Rust >= 1.85 (edition 2024);
  verified with the tool versions in section 2.6 on CachyOS Linux. Other
  platforms are experimental/unvalidated as stated in
  `docs/PLATFORM_SUPPORT.md`.
- `git archive HEAD` from `/path/to/quill` faithfully represents the
  experimental release tree; the library/script-only validation and benchmarks
  are reproducible on the same host/toolchain.
- Historical security mission results (`13e7025`/`11d40be`) apply to the RC code
  except for release-engineering changes (build step in `validate.sh`, removed
  tracked ELF binaries, docs, CI workflow, benchmark script) — no runtime or
  compiler logic was changed by this mission.
- The documented security/performance/platform boundaries are accepted as the
  experimental release scope; publication/tagging remains the owner's action.

## 9. Deliverables and commits

| Commit | Content |
|---|---|
| `bba8b2d` | Remove 7 tracked benchmark ELF binaries; ignore build outputs |
| `27ca663` | `validate.sh`: build release compiler before running tests |
| `dc31919` | English README + GETTING_STARTED + LANGUAGE_REFERENCE + PERFORMANCE_REPORT + examples/README |
| `6f9c6e1` | CI workflow + CI recommendations + release checklist |
| `1a14a3f` | Interleaved refcount overhead benchmark runner (`bench/suite/rc_overhead.py`) |
| `9fcbc69` | Doc aliases (`fs.list`, `os.getenv`) and CI doc heading tidy |
| (this commit) | `docs/RELEASE_READINESS_REPORT.md` |

Reproduction commands:

```bash
cargo build --release
cargo build
cargo install --path . --root "$HOME/.local"
bash scripts/validate.sh            # full; requires zig for Windows cross step
bash scripts/validate.sh --fast     # skips fuzz/mutation; exits 77 (INCOMPLETE)
quill test tests/
quill run examples/hello.quill
bench/suite/rc_overhead.py --base <8ef6d49-build>/target/release/quill \
    --current ./target/release/quill --reps 5 --output /tmp/quill/rc_perf/rc_overhead.json
```

## 10. Sign-off

| Item | Status | Evidence |
|---|---|---|
| Fresh-checkout build (debug/release) | Verified | section 2.3, 2.5 |
| Install + version | Verified | `cargo install`, `quill 0.1.0` |
| Examples + behavior matrix | Verified | 20 runs gcc/clang × default/release |
| Reproducibility (same toolchain) | Verified | hashes in section 2.4 |
| Full validation (fresh export, release tree) | Verified: exit 0, 22 top-level steps PASS, 0 FAIL/TIMEOUT/SKIP | section 2.5, `validate_full_final.log` |
| Security regressions + PoCs preserved | Verified | prior mission report + suites pass |
| Performance / `mem_rc` analysis | Verified + accepted tradeoff | `PERFORMANCE_REPORT.md` |
| Docs accuracy (English) | Verified snippets | section 5 |
| Hygiene (ELFs, secrets, temp artifacts) | Verified | section 6 |
| License / legal decision | Resolved 2026-12-27 | MITNC-1.0 applied; see `docs/FINAL_LICENSE_AND_RELEASE_VERIFICATION.md` |
| Native Windows/macOS validation | Untested (documented limitation) | cross-compile only; not native |
| Hosted CI execution | Not required / not used | GitHub Actions unavailable to owner |
| Protected repo `/path/to/quill-baseline` unchanged | Verified | aggregate hash matches baseline |
