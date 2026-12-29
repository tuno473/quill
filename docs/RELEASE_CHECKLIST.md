# Release Checklist — Quill v0.1.0 (Experimental Release)

Prepared: 2026-12-27 for branch `exp/concurrency-runtime`. Status: **experimental
release preparation; not published**. This mission does not push, publish,
merge, rewrite history, or tag; publishing/tagging is the project owner's
decision. Quill v0.1.0 is explicitly **experimental**; its primary validated
environment is **Arch Linux and Arch-based distributions (x86_64)** (validated
on CachyOS Linux). Other Linux distributions, macOS and Windows have not
received equivalent native validation and are not guaranteed to work. See
[`docs/PLATFORM_SUPPORT.md`](PLATFORM_SUPPORT.md) and
[`docs/FINAL_RELEASE_CLEARANCE_REPORT.md`](FINAL_RELEASE_CLEARANCE_REPORT.md).

## Blockers (must resolve before tagging or publishing)

- [x] **License / legal decision.** The repository is now licensed under **MITNC-1.0** (MIT + NO CLAUDE, source-available). Root `LICENSE` and `Cargo.toml` `license-file` metadata have been applied. Copyright attribution is set to `tuno473`. See [`docs/LICENSE_EVALUATION.md`](LICENSE_EVALUATION.md) for the detailed rationale and third-party attribution.
- [x] **Full validation evidence.** Run `bash scripts/validate.sh` (without
  `--fast`) from a fresh `git archive` export of the final commit, with `zig`
  installed, and record commit, tool versions, exit code, and log. Full
  validation adds fuzzing and mutation testing (`TEST_TIMEOUT` default 600 s,
  `MUTATION_TIMEOUT` default 1200 s). Expected exit 0 requires no skipped
  steps. Without `zig`, the Windows cross step returns 77 and validate exits
  77 (INCOMPLETE); `wine` is optional for exit 0 (cross step compiles only and
  reports `skip wine not available; compiled only`), but needed to execute the
  Wine smoke binaries.
  - **Final experimental release tree (2026-12-27):** fresh `git archive`
    export of `c4f4747`, default timeouts, `bash scripts/validate.sh` →
    **exit 0, `VALIDATION OK`, 1265 s, all 22 top-level steps PASS, 0 FAIL,
    0 TIMEOUT, 0 SKIP**; log `/tmp/quill/exp_validation_full.log`; see
    `docs/EXPERIMENTAL_RELEASE_VERIFICATION.md`. Later commits (`2c0dba8` and
    the freeze-audit commit) are documentation only.
  - **Result on the licensed tree (2026-12-27):** fresh `git archive`
    export of `38568f6`, default timeouts, `bash scripts/validate.sh` →
    **exit 0, `VALIDATION OK`, 1247 s, all 22 top-level steps PASS, 0 FAIL,
    0 TIMEOUT, 0 SKIP**; see `docs/FINAL_LICENSE_AND_RELEASE_VERIFICATION.md`.
  - **Prior result (2026-12-27):** fresh `git archive` export of `1a14a3f` (the last
    commit with code/script/bench-runner changes; later commits are docs/CI
    only) in `/tmp/quill/rc_release/final`, default timeouts,
    `bash scripts/validate.sh` → **exit 0, `VALIDATION OK`, 0 FAIL, 0 TIMEOUT,
    0 SKIP, 1276 s**. All 22 top-level steps PASS, including the new `build
    compiler (cargo build --release)` step from a tree with no `target/`, cargo
    tests (157 passed, 0 failed), quill tests (34 passed, 0 failed, 3
    informational skips), fuzzing (frontend 20,000 cases, runtime 100,000
    iterations), mutation testing (17/17 detected), Windows x86_64+x86
    cross-compile and Wine smoke, and benchmarks. Log:
    `/tmp/quill/rc_release/validate_full_final.log`. The final tree for this
    clearance differs only in docs and `.github/workflows/ci.yml`; no source,
    runtime, test, or validation-script change was made after `1a14a3f`.

## 1. Clean build from fresh checkout

- [x] Fresh `git archive HEAD` export (no `.git`, `target/`, `.quill/`)
  verified at `5e60c68` on 2026-12-27:
  - `cargo build --release`: success, 25.7 s, 7 warnings, binary 3,200,880 B.
  - `cargo build`: success, 5.2 s, 7 warnings, binary 29,794,648 B.
  - `cargo install --path . --root /tmp/quill/rc_release/install`: success;
    installed binary prints `quill 0.1.0` and compiles/runs a program.
  - Root `Cargo.toml` has no dependencies; root `Cargo.lock` contains only
    `quill 0.1.0`.
- [x] Repeat on the final release tree and record `rustc --version`,
  `cargo --version`, gcc/clang/python3 versions, build time, warnings, and
  artifact hash: `cargo build --release` succeeded from a fresh export of the
  final experimental-release tree in the full validation run (section 2);
  toolchain versions are in the readiness report. Debug build (`cargo build`) was
  verified at `5e60c68`; no code changed after that except the validation
  script and docs/hygiene.
- [x] `target/release/quill --version` → `quill 0.1.0`.
- [x] `--help` lists subcommands `new`, `run`, `build`, `check`, `test`, `fmt`,
  `ast`, `symbols`, `verify`, `lsp`, `clean` plus global options (`--json`,
  `--full`, `--release`, `--debug`, `--deny-warnings`, `--emit-c`,
  `--cc <compiler>`, `--link`) and `QUILL_BACKEND=legacy`. There is no
  per-subcommand help; `run ... -- args` is documented in the new user docs.
- [x] `quill new my_app`, `quill run` (default, `--release`, `--cc clang
  --release`), `quill test`, and `quill build` all worked; the built
  `.quill/main` ran.
- [x] Simple program and all 4 examples compiled and ran with `--cc gcc` and
  `--cc clang`, both default and `--release` (20 runs, all exit 0); one
  additional run used the fresh debug compiler binary.

## 2. Validation result and clean-checkout ordering

- [x] **Clean-checkout build-order fix:** `scripts/validate.sh` now runs
  `step "build compiler (cargo build --release)" cargo build --release` before
  `cargo tests`. Previously a clean checkout failed because `cargo test
  --release` does not build `target/release/quill` and the test
  `hir::m5_tests::m5_legacy_backend_skips_hir_only_and_default_runs_them` asserted
  the binary exists.
  - The fix is in the release commits; the fresh-export validation of the final
    tree (section 2 / `docs/EXPERIMENTAL_RELEASE_VERIFICATION.md`) confirms it.
- [x] Local `scripts/validate.sh --fast` after `cargo build --release` in a
  fresh export with default timeouts (2026-12-27, HEAD version of the script
  before the build-step edit): exit **77** with `VALIDATION INCOMPLETE: 2
  step(s) SKIPPED (not PASS)`. All 19 executed top-level steps printed `PASS`
  (cargo tests, quill tests, both memory suites, concurrency, arith panics,
  security runtime/SSG/build/import, apps, SSG functional, overflow fallbacks,
  Windows cross, M5, tooling, phase-2 features, validation meta-tests,
  benchmarks); 0 `FAIL`, 0 `TIMEOUT`, and 0 `SKIP` step lines. The only
  omissions are the two `--fast` skips (fuzzing and mutation testing). Windows
  cross-compile and Wine smoke passed for x86_64 and x86 on this host (local
  zig 0.17.1, wine 11.22). A run with artificial `TEST_TIMEOUT=120` timed out
  in arith panics; that is a too-tight timeout, not a repository failure.
- [x] `bash scripts/validate.sh` full from a fresh export of the final commit:
  **exit 0, `VALIDATION OK`, 1276 s, all 22 top-level steps PASS, 0 FAIL, 0
  TIMEOUT, 0 SKIP** (2026-12-27, fresh export of `1a14a3f`, default timeouts;
  log `/tmp/quill/rc_release/validate_full_final.log`, machine-local).
- [x] **Re-run on the final licensed tree (2026-12-27):** fresh `git archive`
  export of `38568f6` (license commit `aee4a74` + docs commit `38568f6`),
  default timeouts, `bash scripts/validate.sh` → **exit 0, `VALIDATION OK`,
  1247 s, all 22 top-level steps PASS, 0 FAIL, 0 TIMEOUT, 0 SKIP** (157 cargo
  tests; 34 Quill tests passed/0 failed/3 informational skips; fuzz
  20,000/100,000; mutation 17/17; Windows cross+Wine; benchmarks). Log:
  `/tmp/quill/final_validation_full.log` (machine-local); details in
  `docs/FINAL_LICENSE_AND_RELEASE_VERIFICATION.md`.
- [x] `scripts/test_validation_scripts.sh` ran as part of the fast validation
  (18 checks, PASS).
- [x] Windows cross-compile status: `zig cc` cross-compile of both
  `x86_64-windows-gnu` and `x86-windows-gnu`, plus Wine smoke, passed locally
  in the fast validation run. This is cross-validation under Wine, not native
  Windows testing.
- [x] CI workflow (optional, **not a release requirement**): the repository
  contains a hardened `.github/workflows/ci.yml` (SHA-pinned actions, explicit
  Rust 1.99.1, checksum-verified Zig 0.14.1 download, 60-minute timeout), but
  the project owner cannot use GitHub Actions. Hosted GitHub Actions is
  therefore **not required and not executed**; no hosted-CI result is claimed.
  Release verification is the local fresh-export validation above. Local
  Windows cross-compile + Wine smoke is recorded separately in section 8 and
  is not native Windows validation.

## 3. Security suites and PoCs preserved

- [x] Security regression suites exist and passed in validation:
  `scripts/test_security_runtime.sh`, `scripts/security_ssg_regression.sh`,
  `scripts/security_build_regression.sh`, `scripts/security_import_regression.sh`,
  `apps/tests/test_security_apps.py`, `tests/security/*`.
- [x] Red-team evidence/PoCs remain in `redteam/` (findings, mission scripts,
  PoCs, evidence logs).
- [x] No secrets/tokens/emails/private keys found in tracked files. Local
  absolute paths and unrelated host-specific details were scrubbed from
  tracked files for the public update; benchmark host/compiler metadata is
  retained only for reproducibility and is not sensitive.
- [x] Full security mission evidence is in
  `docs/PERSISTENT_SECURITY_MISSION_REPORT.md` and preserved in history.

## 4. Documentation accuracy

- [x] `README.md` rewritten in English to match current behavior, with license
  section stating MITNC-1.0 source-available status and pointing to `LICENSE`,
  `THIRD_PARTY_NOTICES.md`, and `docs/LICENSE_EVALUATION.md`, and stating
  platform scope.
- [x] Added `docs/GETTING_STARTED.md`, `docs/LANGUAGE_REFERENCE.md`,
  `docs/PERFORMANCE_REPORT.md`, `examples/README.md`.
- [x] Code snippets in README and docs were compiled and run with the release
  compiler during this mission (see `docs/RELEASE_READINESS_REPORT.md`).
- [x] Historical Spanish design docs remain; their validity notes and the new
  English docs are consistent on key facts (atomic refcounts, shared JSON
  read-only safety, `fs.write_atomic` without lock, platform scope).
- [x] Applied `LICENSE` (MITNC-1.0, `Copyright (c) 2026 tuno473`), root
  `Cargo.toml` `license-file = "LICENSE"`, app manifests
  `license-file = "../../../LICENSE"`, `THIRD_PARTY_NOTICES.md`, and updated
  README License section; evaluation in `docs/LICENSE_EVALUATION.md`.
- [x] Platform scope stated consistently in `README.md`,
  `docs/PLATFORM_SUPPORT.md` and the release documents: Quill 0.1.0 is
  **experimental**; primary validated environment is **Arch Linux and
  Arch-based distributions (x86_64)** (validated on CachyOS Linux). Other Linux
  distributions, macOS and Windows are not equivalently validated and not
  guaranteed; Windows has only MinGW-w64 cross-compile from Linux (+ optional
  Wine smoke), not native validation.
- [x] `docs/CI_RECOMMENDATIONS.md` reflects the final `validate.sh` build step
  and CI exit-code rules.
- [x] Version `0.1.0` consistent in `Cargo.toml`, `src/main.rs` (`VERSION`),
  `quill --version`, and README.

## 5. Benchmark reproducibility

- [x] Interleaved baseline-vs-current benchmark
  (`bench/suite/rc_overhead.py`, 5 reps, base built from `8ef6d49`) completed
  with stable stdout; results and analysis in `docs/PERFORMANCE_REPORT.md`.
  `mem_rc` ~2.15× regression traced to atomic refcounts (`eda209f`); kept as a
  required thread-safety tradeoff.
- [x] Narrow local reproducibility check (2026-12-27): `quill build --release`
  on the same input produced identical sha256 hashes across two builds in one
  directory (after `quill clean`) and across two different directories:
  - gcc: `a8441976eb2c430c660ab87d2ed46f21896fff3a1ca6cf8e4677cc22806b11ee`
  - clang: `a635941c444edd70d7d4cc54282a205523f3f33db24f777d97d2a5074d9cf935`
  - compiler `cargo build --release` binary: `41b5183794253e4d28a89202adbfcc11e29ffb7fbf103b408fea4ff5d479b77a`
    identical across two fresh exports, two paths, and a `cargo clean` rebuild.
  This is a same-host/same-toolchain result, not a cross-machine guarantee, and
  different C compilers produce different binary hashes.
- [x] Re-ran the benchmark scripts on this release host (CachyOS Linux x86_64,
  i5-11400H, rustc 1.99.1, gcc 16.2.1, clang 23.1.5, go 1.27.4; 2026-12-27):
  `bench/suite/run.py --rounds 7 --warmup 2` exited 0 with all six workloads
  built in Quill/C/C++/Rust/Go and matching stdout; `ssg/scripts/bench.sh`
  exited 0 (default sizes/jobs) with byte-identical determinism for
  n=100/500/1000/2000. Results and caveats are in
  `docs/PERFORMANCE_REPORT.md` sections 5-6. The atomic-refcount investigation
  is in section 4 (generated loop is minimal; glibc single-threaded fast-path
  prototype documented but not applied).
- [x] Tracked benchmark result snapshots (`apps/bench/results`,
  `bench/suite/results`, `ssg/docs/bench-results.tsv`) are retained as
  historical; README/performance report state they are historical and not
  refreshed.
- [x] Benchmark native binaries are regenerated from source by `bench/run.sh`;
  the previously tracked ELFs are removed and ignored.

## 6. Artifacts and repository hygiene

- [x] Seven tracked ELF binaries removed from git and added to `.gitignore`:
  `bench/bench_c`, `bench/bench_rs`, `bench/containers_c`,
  `bench/containers_rs`, `bench/map_ops_rs`, `bench/mem_c`, `bench/mem_rs`
  (17.41 MiB).
- [x] `git ls-files` audit: no `.quill/`, `target/`, `__pycache__/`, `.pyc`, or
  temp artifacts tracked; no tracked ELF binaries remain.
- [x] Generated snapshots deliberately retained: 10 files in
  `apps/bench/results/`, 14 in `bench/suite/results/`, `ssg/docs/bench-results.tsv`,
  31 in `ssg/demo/dist/` (deliberately committed per `ssg/.gitignore` comment),
  and red-team evidence logs. The C files in `apps/*` are hand-written
  comparison implementations.
- [x] Third-party/vendor audit: no `vendor/` directory, vendored crate source
  or embedded third-party copyright/SPDX notices; root crate dependency-free;
  `apps/*/rust` depend on permissive crates.io crates (pinned
  versions/licenses in `docs/LICENSE_EVALUATION.md`); C apps link system
  `json-c` (MIT). Attribution is recorded in `THIRD_PARTY_NOTICES.md` with the
  full license texts; retain it (or equivalent notices) if app binaries are
  distributed.
- [x] `git status --porcelain` clean after the release commits.

## 7. Version and tagging

- [x] Version consistent: `Cargo.toml` `0.1.0`, `src/main.rs` `VERSION`
  `0.1.0`, `Cargo.lock` `quill 0.1.0`, `quill --version` `quill 0.1.0`,
  README v0.1.0.
- [ ] No release blockers remain; when the owner decides to publish, create an
  annotated tag (e.g. `v0.1.0`) from the frozen release commit; only the
  owner/lead decides tag/push timing.
- [ ] No force-push, history rewrite, or unreviewed merge to a protected branch.
- [x] Release notes scope prepared: experimental 0.1.0 summary, primary
  validated environment (Arch Linux / Arch-based distributions x86_64),
  prerequisites (Rust >= 1.85 for edition 2024, gcc/clang, python3, zig for
  cross-check, wine optional), known limitations, license, and local validation
  results. Tagging/publishing remains the owner's action.

## 8. Platform scope disclosure

- [x] **Experimental release scope:** Quill 0.1.0 is explicitly experimental,
  not a statement of production maturity or full cross-platform compatibility.
  The dedicated statement is
  [`docs/PLATFORM_SUPPORT.md`](PLATFORM_SUPPORT.md).
- [x] Primary validated environment: **Arch Linux and Arch-based distributions
  (x86_64)**, validated on CachyOS Linux x86_64, kernel 7.3.5; rustc/cargo
  1.99.1, gcc 16.2.1, clang 23.1.5, python3 3.14.10, zig 0.17.1, wine 11.22,
  go 1.27.4 (optional benchmarks). Simple program + all examples × {gcc, clang}
  × {default, --release} passed.
- [x] README/docs state: other Linux distributions, macOS and Windows have not
  received equivalent native validation and are not guaranteed to work;
  compatibility outside Arch Linux is experimental and feedback/testing is
  welcome. Windows has only MinGW-w64 cross-compilation from Linux via `zig cc`
  plus optional Wine execution on Linux — that is not native Windows validation
  and is not a support claim. macOS and other architectures were not natively
  validated; other Rust versions and 32-bit Linux are unvalidated.
- [x] Hosted CI is **not a release requirement** (GitHub Actions unavailable to
  the owner); the optional workflow was not executed and no hosted-CI result is
  claimed. Release verification is local fresh-export validation.

## 9. Mission constraints and protected repository

- [x] All work performed in `/path/to/quill` and `/tmp/quill`;
  `/path/to/quill-baseline` was never modified or built by this mission.
- [x] No push, publish, merge, or history change.
- [x] Lead: re-confirm the protected original repository is unchanged (HEAD
  `8ef6d4919e729264c18dab42f7c3fc1359b09bdb`, clean status, aggregate hash
  `1852cbdcbc796e281faeef5cd8d44d9a234b010f915f21e9e903f4326b0b150c`) before
  publishing — re-verified on 2026-12-27 (identical).
- [x] New files committed in logical commits by the lead; publishing/tagging
  remains an explicit owner decision.

## Sign-off

| Item | Owner | Evidence | Status |
|---|---|---|---|
| License decision + LICENSE/metadata | Project owner | Owner approved MITNC-1.0 and copyright `tuno473`; root `LICENSE` (SHA-256 `18c843ff…`), `license-file` metadata, `THIRD_PARTY_NOTICES.md`; `docs/FINAL_LICENSE_AND_RELEASE_VERIFICATION.md` | Applied 2026-12-27; final fresh-export verification recorded in that document |
| Clean-checkout validate fix | Lead/maintainer | fresh export validation log (full exit 0) | Verified: fresh-export full run exit 0 |
| Tracked ELF removal + ignore rules | Lead | `git ls-files` clean of ELF, `.gitignore` diff | Done |
| Clean build (debug + release) | Release engineer | commands + versions + hashes | Verified locally at `5e60c68`; release build re-verified from fresh export of release tree |
| Full validation | Release engineer/CI | `validate.sh` log, exit code, skips | Verified: exit 0, 22 steps PASS, 0 FAIL/TIMEOUT/SKIP (fresh export of experimental tree `c4f4747`, 1265 s; publication commit docs-only delta) |
| Security suites/PoCs preserved | Security owner | suite logs, `redteam/` inventory | Verified in fast validation |
| Docs accuracy + platform scope | Maintainer | README/help check, platform-support statement, experimental scope | Done and reviewed in freeze audit (experimental/Arch-primary scope) |
| Benchmarks reproducible | Maintainer | host/compiler versions + interleaved, cross-language suite, and SSG results | Done in `docs/PERFORMANCE_REPORT.md` |
| CI workflow hardening + local Zig 0.14.1 check (optional) | Release engineer | SHA-pinned workflow; Zig 0.14.1 Windows cross/Wine and Wine-free compile-only checks | Done locally; hosted CI **not required** |
| Hosted GitHub Actions execution | — | Not required (GitHub Actions unavailable to the owner) | Not run; not a release requirement |
| Version/tag | Lead/owner | tag `v0.1.0` on final commit, release notes | Pending owner publication decision; no release blockers; tag not created |
| No push/publish; protected repo unchanged | Mission lead | baseline comparison, no remote writes | Confirmed for this mission |
