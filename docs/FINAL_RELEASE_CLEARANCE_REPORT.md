# Quill v0.1.0 — Final Release Clearance Report

Date: 2026-12-27. Repository: `/path/to/quill`, branch
`exp/concurrency-runtime`, base commit `e4d83d3`. This mission did not push,
publish, merge, rewrite history, or tag; those remain owner actions.

## 0. Final verdict

> **Update 2026-12-27 (experimental release, Arch Linux primary).** Quill v0.1.0
> is prepared as an **experimental release**. Primary validated environment:
> **Arch Linux and Arch-based distributions (x86_64)** (validated on CachyOS
> Linux). Other Linux distributions, macOS and Windows have not received
> equivalent native validation and are not guaranteed to work. Hosted GitHub
> Actions is **not a release requirement** (GitHub Actions is unavailable to the
> owner) and was not executed. See
> [`docs/PLATFORM_SUPPORT.md`](PLATFORM_SUPPORT.md) and
> [`docs/EXPERIMENTAL_RELEASE_VERIFICATION.md`](EXPERIMENTAL_RELEASE_VERIFICATION.md).

# READY (for an experimental v0.1.0 release on the Arch-primary validated environment)

Quill v0.1.0 is ready for an **experimental** release from the verified tree on
the evidence below. The license blocker is **closed**: on 2026-12-27 the owner
approved and applied **MITNC-1.0** (`Copyright (c) 2026 tuno473`,
source-available, not OSI/SPDX listed), with `LICENSE`, Cargo `license-file`
metadata in root and example app manifests, and `THIRD_PARTY_NOTICES.md`.
Fresh-export verification of the licensed tree is recorded in
[`docs/FINAL_LICENSE_AND_RELEASE_VERIFICATION.md`](FINAL_LICENSE_AND_RELEASE_VERIFICATION.md)
and the experimental-release re-run in
[`docs/EXPERIMENTAL_RELEASE_VERIFICATION.md`](EXPERIMENTAL_RELEASE_VERIFICATION.md).

Scope and tradeoffs that users must accept (not remaining blockers):

1. **Experimental platform scope.** Primary validated environment is Arch Linux
   and Arch-based distributions (x86_64). Other Linux distributions, macOS and
   Windows have not received equivalent native validation and are not
   guaranteed to work; compatibility outside Arch Linux is experimental and
   feedback/testing is welcome. Windows is only MinGW-w64 cross-compiled from
   Linux via `zig cc` with optional Wine smoke on Linux, not native Windows
   validation. See [`docs/PLATFORM_SUPPORT.md`](PLATFORM_SUPPORT.md).
2. **Hosted CI is not required.** GitHub Actions is unavailable to the owner;
   no hosted run was executed or is claimed. Release evidence is local
   fresh-export validation.
3. **Accepted security/performance/license tradeoffs.** Security limitations
   remain as documented in `docs/PERSISTENT_SECURITY_MISSION_REPORT.md` and
   `docs/RELEASE_READINESS_REPORT.md`. Atomic refcounts stay enabled; the
   ~2.15x `mem_rc` regression is an accepted thread-safety tradeoff. MITNC-1.0
   is source-available, not OSI/SPDX, excludes Anthropic PBC and Affiliates,
   and is not suitable for channels requiring an OSI/SPDX license; optional
   owner decisions (`publish = false` for example crates, a contribution
   policy) remain open but are not blockers. Local paths were scrubbed in the
   2026-12-29 public update.

## 1. Basis of this clearance

The release-candidate mission already completed a full fresh-`git archive`
validation of commit `1a14a3f` in `/tmp/quill/rc_release/final` with default
timeouts: **exit 0, `VALIDATION OK`, 22/22 top-level steps PASS, 0 FAIL,
0 TIMEOUT, 0 SKIP, 1276 s** (`/tmp/quill/rc_release/validate_full_final.log`).
That run covered:

- build from a fresh export with no `target/` (build-order fix included);
- 157 Rust tests passed, 0 failed;
- Quill tests 34 passed, 0 failed (3 informational skips);
- both GCC and Clang ASan+UBSan+LSan memory suites;
- concurrency harness (including TSan), arithmetic panic/overflow/security
  regressions, app suites, SSG functional/fuzzer, tooling/feature tests,
  validation-script meta-tests;
- Windows x86_64 and x86 MinGW cross-compile plus Wine smoke (local zig 0.17.1,
  wine 11.22);
- fuzzing (frontend 20,000 cases, runtime 100,000 iterations);
- mutation testing 17/17 detected;
- benchmarks (`bench/run.sh`).

`git diff --stat 1a14a3f..e4d83d3` shows only README/docs changes after the
validated commit. This clearance mission made no changes to source, runtime,
tests, or validation scripts; its changes were documentation, CI, license,
package metadata, and notices. The full validation was **re-run from a fresh
`git archive` export of the final licensed tree** (`38568f6`) with default
timeouts: **exit 0, `VALIDATION OK`, 1247 s, 22 top-level steps PASS, 0 FAIL,
0 TIMEOUT, 0 SKIP** (157 cargo tests; 34 Quill tests passed/0 failed; fuzz
20,000/100,000; mutation 17/17; Windows cross+Wine; benchmarks). Log:
`/tmp/quill/final_validation_full.log` (machine-local); details in
[`docs/FINAL_LICENSE_AND_RELEASE_VERIFICATION.md`](FINAL_LICENSE_AND_RELEASE_VERIFICATION.md).

## 2. License evaluation summary

- Upstream authoritative texts fetched and checksum-verified from
  <https://github.com/the-shop/mitnc>:
  - **MITNC-1.0** (`v1.0`, commit `5230ebdd3ca877695d18482a0c079fd1074df595`,
    88 lines, SHA-256
    `2090f6c6012b88de074e5c60de0a0fcd54bccae4b6250be747ebe0e90c9dfb71`);
  - **MITNC-1.1** (`v1.1`, commit `8dea197056e82416279401cd7223d6ff8ad0f198`,
    119 lines, SHA-256
    `0949c23956044756098dd944286457dcaceb2d894a81a5b9e5705468c3a9b35b`); upstream
    `main` currently matches v1.1; no newer tag exists.
- **MITNC-1.0** explicitly excludes Anthropic, PBC, its Affiliates (>50%
  voting interests or power to direct management/policies), persons acting for
  it, and its owned/operated/controlled crawlers/pipelines/models/services
  (including Claude/Claude Code/ClaudeBot/etc.) from all rights and uses; it
  reserves TDM rights and requires notice/flow-down, with a 30-day cure for a
  non-Excluded licensee's unintentional breach. It is source-available, not OSI
  and not on the SPDX License List.
- **MITNC-1.1** is conduct-based ("No Capture") and names no provider; it can
  permit Anthropic if conduct does not trigger and can exclude permitted labs
  if it does, so it does not match the stated owner intent.
- Alternatives checked: MIT, Apache-2.0 (OSI; permit Anthropic), MIT + Commons
  Clause (non-OSI; no Anthropic exclusion), PolyForm Noncommercial 1.0.0
  (SPDX/non-OSI; blocks all commercial use), BUSL-1.1 (SPDX/non-OSI; delayed
  production), Elastic License 2.0 (SPDX/non-OSI; service restriction). All
  fail the stated intent or add unrelated restrictions.
- Root `quill` crate has zero dependencies. Example Rust apps' pinned crates
  are all permissive (MIT OR Apache-2.0; `memchr` Unlicense OR MIT;
  `unicode-ident` adds Unicode-3.0; `zmij` MIT). C apps link system `json-c`
  (MIT); no GPL/AGPL deps, no vendored crate source or embedded third-party
  notices found.
- **Owner decision and application (2026-12-27):** the owner approved
  **MITNC-1.0**, confirmed copyright holder `tuno473`, and authorized adding
  `LICENSE`, package metadata, and attribution. Root `LICENSE` is
  `Copyright (c) 2026 tuno473`, 88 lines, SHA-256
  `18c843fffc23fb9644f75cbf923a3f4b41c428674e37caae1481873fa152cf93`; it
  matches upstream v1.0 (`2090f6c6…`) except the copyright line.
- Root `Cargo.toml` has `license-file = "LICENSE"` and no SPDX `license` field
  (`LicenseRef-MITNC-1.0` is not an SPDX-list identifier). Example app
  manifests use `license-file = "../../../LICENSE"`; `cargo package --list`
  confirmed the root `LICENSE` is packaged for root and both app crates.
- `THIRD_PARTY_NOTICES.md` lists the 11 pinned crates, declared licenses and
  authors, full MIT/Apache-2.0/Unlicense/Unicode-3.0 texts, and `json-c`'s MIT
  text. No dependency-license exception is required. The pending draft
  `docs/LICENSE_DRAFT_MITNC-1.0.txt` is retained only as the historical
  approval reference. Not legal advice.

## 3. CI verification and status (optional; not a release requirement)

> **Update:** GitHub Actions is unavailable to the project owner and is **not a
> release requirement** for this experimental 0.1.0 release. The workflow file
> may remain for optional use; it was not executed and no hosted-CI result is
> claimed.

- **Workflow audit:** `.github/workflows/ci.yml` runs Linux fast validation on
  `ubuntu-latest` with a GCC/Clang matrix (`CC` honored for concurrency/arith/
  overflow/meta-test scripts; the two memory suites run both GCC and Clang
  inside each job), installs Rust/GCC/Clang/python3/binutils/curl/xz-utils,
  builds debug and release, runs `scripts/validate.sh --fast`, accepts exit 77
  only when no `FAIL`/`TIMEOUT`/`SKIP` step line exists (the guard regex is
  `^(FAIL|TIMEOUT|SKIP) `), and uploads `validate-fast.log`. `--fast`
  skips fuzzing and mutation by design (2 skips); full validation remains a
  release-gate/manual step.
- **Hardening applied in this mission:** actions are pinned by full commit SHA
  (`actions/checkout@11d5960a326750d5838078e36cf38b85af677262` v4.4.0,
  `actions/upload-artifact@ea165f8d65b6e75b540449e92b4886f43607fa02` v4.6.2,
  `dtolnay/rust-toolchain@e3de266d830a87de7ef0d2a8fd0427848d6e58f1` with
  explicit `toolchain: 1.99.1`); the legacy mutable
  `goto-bus-stop/setup-zig@v2` action was replaced by a direct download of
  Zig 0.14.1 from
  `https://ziglang.org/download/0.14.1/zig-x86_64-linux-0.14.1.tar.xz`
  (49,086,504 bytes, SHA-256
  `24aeeec8af16c381934a6cd7d95c807a8cb2cf7df9fa40d359aa884195c4716c`) with
  `sha256sum -c` and extraction to `$RUNNER_TEMP`, added to `GITHUB_PATH`; and
  the job now has `timeout-minutes: 60`. YAML was parsed with PyYAML after the
  edit.
- **Zig 0.14.1 verified locally:** with that Zig first on `PATH`,
  `scripts/check_windows_cross.sh` passed both Windows targets
  (`x86_64-windows-gnu`, `x86-windows-gnu`) and Wine smoke (Wine 11.22, rc=0).
  In a Wine-free `PATH` matching CI, both targets compiled, printed
  `skip wine not available; compiled only`, and the script exited 0. The full
  `validate.sh` was **not** run with Zig 0.14.1 (full validation used 0.17.1);
  only the Windows cross script was exercised with 0.14.1.
- **Hosted CI is not required and was not executed.** GitHub Actions cannot be
  used by the owner; no git remote exists and pushing/dispatching is out of
  scope. No hosted GitHub Actions run exists and none is claimed. Local
  fresh-export validation on the primary validated environment is the release
  evidence.
- **Drift/risk:** `ubuntu-latest` currently maps to Ubuntu 26.04 (gcc 15.2,
  python 3.14.4, Rust 1.100.1 preinstalled, clang 20/21/22) versus local gcc
  16.2.1 / clang 23.1.5 / Rust 1.99.1 / python 3.14.10. Wine is absent in CI,
  so Windows coverage there is compile-only. A hosted TSan start failure would
  make `check_concurrency.sh` exit 77 → `SKIP` → CI failure (honest signal,
  untested). Local evidence does not guarantee a hosted pass; run the workflow
  before publication.

## 4. Benchmarks and atomic-refcount investigation

- **`bench/suite/run.py`** (7 rounds, 2 warmups; exit 0; all six workloads
  built in Quill, C, C++, Rust and Go; stdout matched across languages and was
  stable): Quill medians in ms — startup 0.381, scalar 184.825, mem_rc 25.506,
  containers 18.456, str_ops 2.157, json_rt 8.166 (C/C++/Rust/Go comparisons
  and IQR/RSS are in `docs/PERFORMANCE_REPORT.md` section 5; scalar had high
  host variance, IQR ~108 ms for every language). Caveats: C's `mem.c` uses
  `strdup`/`free` rather than shared refcounts; Rust/Go use different ownership
  models; C++ `std::shared_ptr` in this libstdc++ checks
  `__libc_single_threaded` and does not pay locked RMWs in a single-threaded
  process.
- **`ssg/scripts/bench.sh`** (default sizes 100/500/1000/2000, jobs 1/2/4/8 in
  a temp copy so generated ignored files did not touch the repo; exit 0; every
  scenario `build ok`; determinism **identical** byte-for-byte for jobs=1 vs
  jobs=4 at all four sizes): full jobs=1 wall 53/257/486/973 ms, full jobs=8
  20/96/182/370 ms, inc-unchanged jobs=1 11/46/91/179 ms, inc-1doc jobs=1
  11/47/91/178 ms, inc-template jobs=1 54/256/502/990 ms; full table in
  `docs/PERFORMANCE_REPORT.md` section 6.
- **`mem_rc` atomic overhead:** generated C for `bench/mem.quill` contains one
  `q_str_retain` in the push branch and one `q_str_release` in the pop branch,
  with **zero** array retain/release, no receiver/condition temporary copy, and
  no avoidable allocation. Over 3M iterations that is 3M semantically required
  locked RMWs (`lock addq`/`lock xadd`) plus 3M immortal-check acquire loads;
  the generated loop is already minimal. A prototype using glibc's
  `__libc_single_threaded` fast path (guarded to glibc >= 2.32; existing atomics
  unchanged whenever multi-threaded and on non-glibc/Windows) reduced emitted
  `mem_rc` from 24.996 ms to 9.381 ms (2.66x) and passed the concurrency
  harness plus a direct `pthread_create` stress test under ASan/UBSan/LSan and
  TSan; it was **not applied**. Caveat: it relies on glibc tracking thread
  creation (raw `clone` bypassing pthreads would violate the contract). The
  release keeps unconditional atomics; no unsafe/blind optimization was made.
  Biased RC/thread-local ownership or compiler escape analysis are larger
  design changes and out of scope for this clearance.

## 5. Hygiene, security, and protected repository

- Secret/key pattern scan of tracked files (`git grep` for private keys, AWS/
  GitHub/OpenAI-style tokens, Slack tokens, certificate markers) found none.
  Tracked suspicious names are red-team evidence logs only
  (`redteam/post/.../evidence/*.log`), preserved intentionally.
- Historical tracked docs and scripts were scrubbed of local absolute paths
  and unrelated details in the 2026-12-29 public update; benchmark host
  metadata is retained for reproducibility.
- Version `0.1.0` is consistent in root `Cargo.toml`, `Cargo.lock`,
  `src/main.rs` (`VERSION`), and README. No tracked ELF binaries remain (they
  were removed and ignored earlier).
- Protected original repository `/path/to/quill-baseline` was re-verified unchanged
  during this mission: HEAD
  `8ef6d4919e729264c18dab42f7c3fc1359b09bdb`, clean status (`git status
  --porcelain` 0 lines), aggregate file-tree SHA-256 (all files except `.git`
  and `target/`)
  `1852cbdcbc796e281faeef5cd8d44d9a234b010f915f21e9e903f4326b0b150c` (same
  baseline as before; see verification command in
  `docs/RELEASE_CHECKLIST.md` context).
- No push, publish, tag, merge, or history rewrite was performed. Work was
  confined to `/path/to/quill` and `/tmp/quill`.

## 6. Changes made by this clearance mission

Documentation and CI only; no source/runtime/test/validation-script changes:

- Added `docs/LICENSE_EVALUATION.md` — exact MITNC-1.0/1.1 comparison,
  upstream provenance/checksums, alternatives, dependency-license table,
  Cargo/crates.io metadata findings, ambiguities, owner decision checklist, and
  the MITNC-1.0 recommendation.
- Added `docs/LICENSE_DRAFT_MITNC-1.0.txt` — clearly marked pending-owner-
  approval draft (not an effective license; placeholder copyright; differs
  from upstream v1.0 only by the draft notice and copyright placeholder).
- Added `docs/FINAL_RELEASE_CLEARANCE_REPORT.md` — this report.
- Updated `docs/RELEASE_CHECKLIST.md` — corrected 22-step count, license
  evaluation status/blocker, benchmark completion, CI hardening and hosted-CI
  unverified status, sign-off table.
- Updated `docs/PERFORMANCE_REPORT.md` — recorded the newly run cross-language
  and SSG benchmarks, corrected the `mem_rc` generated-code analysis, and
  documented the unapplied glibc fast-path prototype.
- Updated `docs/CI_RECOMMENDATIONS.md` — hardened workflow details, local Zig
  0.14.1 verification (Wine and Wine-free), hosted procedure, drift/risk notes.
- Updated `README.md` — license section points to the evaluation and pending
  draft; still clearly states no license exists yet.
- Updated `.github/workflows/ci.yml` — SHA-pinned actions, explicit Rust
  1.99.1, checksum-verified Zig 0.14.1 download, `timeout-minutes: 60`, added
  `curl xz-utils` to prerequisites; YAML re-parsed locally.
- Earlier clearance commits did not change root `LICENSE`, `Cargo.toml`/app
  manifests, source/runtime/tests/scripts.
- **License application mission (2026-12-27):** added root `LICENSE` and
  `THIRD_PARTY_NOTICES.md`; added `license-file` to root and both example app
  `Cargo.toml` files; updated `README.md`, `docs/LICENSE_EVALUATION.md`,
  `docs/RELEASE_CHECKLIST.md`, `docs/CI_RECOMMENDATIONS.md`,
  `docs/RELEASE_READINESS_REPORT.md`, this report, and added
  `docs/FINAL_LICENSE_AND_RELEASE_VERIFICATION.md`. No source, runtime, tests,
  validation scripts, or workflow changes.

## 7. Owner actions for publication

1. **Final publication:** from the reviewed commit, create the annotated tag
   (e.g. `v0.1.0`) and publish experimental release notes (experimental status,
   primary validated environment Arch Linux / Arch-based x86_64, prerequisites
   Rust >= 1.85, gcc/clang, python3, zig for cross-check, optional wine, known
   limitations, MITNC-1.0/source-available status, local validation results,
   artifact checksums if any). Publishing/tagging was not performed here.
2. Optional owner decisions: set `publish = false` on the example crates;
   add a contribution policy.
3. Hosted CI is **not required** (GitHub Actions unavailable to the owner) and
   was not executed.

## 8. Final statement

The verified toolchain, tests, security regressions, fuzzing/mutation, Windows
cross-smoke (cross-compile + Wine on Linux, not native Windows), benchmarks,
license application/attribution, and fresh-export validation on the primary
validated environment (Arch Linux / Arch-based, x86_64) are complete. Quill
v0.1.0 is an **experimental** release, not a claim of full cross-platform
compatibility or production maturity. **Verdict: READY (experimental release).**
