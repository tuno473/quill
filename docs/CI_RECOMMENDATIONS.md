# CI Recommendations

Scope: Quill release-candidate preparation at `exp/concurrency-runtime`
(verified 2026-12-27 on Linux x86_64). This document records what was actually
verified locally and recommends a conservative Linux CI baseline. It does not
claim native Windows or macOS support.

Status update after release-candidate fixes: `scripts/validate.sh` now runs
`cargo build --release` before the tests, the seven tracked benchmark ELF
binaries were removed and ignored, and English user documentation was added.
See `docs/RELEASE_READINESS_REPORT.md` for the RC status and
`docs/FINAL_RELEASE_CLEARANCE_REPORT.md` for the final clearance status. The CI
workflow was audited and hardened on 2026-12-27 (SHA-pinned actions, explicit
Rust 1.99.1, checksum-verified Zig 0.14.1 download, 60-minute timeout). Hosted
GitHub Actions is **not a release requirement** for the experimental 0.1.0
release (GitHub Actions is unavailable to the project owner) and was not
executed; the workflow file is optional and no hosted-CI result is claimed.
Release verification is local fresh-export validation on the primary validated
environment (Arch Linux / Arch-based distributions, x86_64).

## Verified local baseline

Host: CachyOS Linux (x86_64), kernel 7.3.5. Tool versions:

| Tool | Version |
|---|---|
| rustc / cargo | 1.99.1 / 1.99.1 (edition 2024; zero root crate dependencies) |
| gcc / g++ | 16.2.1 |
| clang / clang++ | 23.1.5 |
| make | GNU Make 4.4.1 |
| python3 | 3.14.10 |
| zig | 0.17.1 |
| wine | wine-11.22 |
| go | go1.27.4 (only used by some optional benchmark scripts) |

Verified from a fresh `git archive HEAD` export (no `.git`, no `target/`, no `.quill/`):

- `cargo build --release` succeeded in 25.7 s (7 compiler warnings) and produced
  `target/release/quill` (3,200,880 bytes).
- `cargo build` succeeded in 5.2 s (7 warnings), debug binary 29,794,648 bytes.
- `target/release/quill --version` prints `quill 0.1.0`.
- `target/release/quill --help` prints a one-screen help listing these commands:
  `new`, `run`, `build`, `check`, `test`, `fmt`, `ast`, `symbols`, `verify`,
  `lsp`, `clean`; plus global options (`--json`, `--full`, `--release`,
  `--debug`, `--deny-warnings`, `--emit-c`, `--cc <compiler>`,
  `--link <file|lib>`) and `QUILL_BACKEND=legacy`. Help is understandable for
  the core workflow, but there is no per-subcommand help and it does not document
  program arguments after `--` for `run` or the `quill.toml` search rules.
- Behavior matrix passed (exit 0): a simple program and all four `examples/*.quill`
  compiled and ran with `--cc gcc` and `--cc clang`, both default and
  `--release` (20 runs total), plus one `quill run` from the debug compiler binary.
- `quill new my_app` + `quill run` (default, `--release`, `--cc clang --release`),
  `quill test` (`1 passed, 0 failed`, 2 tests), and `quill build` all worked in
  `/tmp`.
- `cargo install --path . --root <tmp>/rc_release/install` succeeded; the
  installed binary reported `quill 0.1.0` and compiled/ran a test program.
- Reproducibility (same toolchain and flags): `cargo build --release` binary
  sha256 `41b5183794253e4d28a89202adbfcc11e29ffb7fbf103b408fea4ff5d479b77a`
  matched across two clean exports, two output paths, and a `cargo clean` rebuild.
  `quill build --release` output hashes matched across two builds in the same
  directory and across different directories for the same C compiler:
  gcc `a8441976eb2c430c660ab87d2ed46f21896fff3a1ca6cf8e4677cc22806b11ee`,
  clang `a635941c444edd70d7d4cc54282a205523f3f33db24f777d97d2a5074d9cf935`.
  These are narrow observations, not a cross-machine/cross-toolchain guarantee.

## `scripts/validate.sh` facts that shape CI

1. **Build the release compiler before running `validate.sh`.**
   At HEAD `5e60c68`, a clean checkout without `cargo build --release` failed:
   - `cargo test --release` did not create `target/release/quill`; one test
     (`hir::m5_tests::m5_legacy_backend_skips_hir_only_and_default_runs_them`)
     failed (156 passed, 1 failed) with
     `/tmp/.../target/release/quill not found; build the compiler first`.
   - Running `scripts/validate.sh --fast` directly from that clean tree exited 1
     (`VALIDATION FAILED`): `cargo tests` exit 101, `quill tests` exit 127,
     both memory suites exit 2, arith panics exit 2, and security SSG exit 1
     because `ssg/src/.quill/main` was missing. Later,
     `scripts/security_build_regression.sh` auto-runs `cargo build --release`,
     so some subsequent steps pass, but the overall result is still failure.
   - **Fixed during release-candidate hardening:** `scripts/validate.sh` now runs
     `step "build compiler (cargo build --release)" cargo build --release`
     before `cargo tests`. The CI workflow also builds explicitly so it does not
     depend on script order.
2. **`--fast` is always INCOMPLETE (exit 77).**
   `validate.sh --fast` skips fuzzing and mutation testing and increments
   `skipped` by 2, so even when every executed step passes it prints
   `VALIDATION INCOMPLETE` and exits 77. Exit 0 is reserved for full validation
   with no skipped steps; any failed/timed-out step makes the script exit 1.
   CI must not report exit 77 as `VALIDATION OK`. The workflow accepts exit 77
   only when the log contains no `FAIL`, `TIMEOUT`, or `SKIP` step line
   (i.e. the only omissions are the two expected `--fast` skips).
3. **Prerequisites for `validate.sh --fast`.**
   - Rust/cargo with edition 2024 support (Rust >= 1.85; stable is fine; verified
     with 1.99.1), `gcc`, `clang`, `python3`, `timeout` (coreutils), `readelf`
     and `nm` (binutils, used by tooling tests), `tar`, standard POSIX shell.
   - `zig` is required for `scripts/check_windows_cross.sh` not to return 77.
     Without zig, that step is `SKIP` and validate exits 77 (INCOMPLETE).
   - `wine` is optional for the script's exit code: `check_windows_cross.sh`
     compiles both x86_64 and x86 Windows targets with `zig cc`; if wine is
     absent it prints `skip wine not available; compiled only` and exits 0.
     With wine it additionally executes the smoke binaries. Wine smoke is still
     cross-validation, not native Windows.
   - Validate's benchmarks step runs `bench/run.sh` (needs `gcc`, `rustc`,
     and the release `quill` binary). The optional `bench/suite/run.py` suite
     additionally uses `g++` and `go` and writes results only to its work
     directory/requested output path.
4. **Full validation (no `--fast`).**
   Adds `scripts/fuzz.sh` and `scripts/mutation_check.sh` (mutation timeout
   defaults to 1200 s; per-command `TEST_TIMEOUT` defaults to 600 s). Run it as a
   release gate / nightly / manual job rather than on every pull request.

## Recommended CI matrix

| Job | Runner | Toolchain | Builds | Validation | Notes |
|---|---|---|---|---|---|
| Linux / GCC | `ubuntu-latest` | Rust 1.99.1 (pinned in workflow) | `cargo build`, `cargo build --release` | `scripts/validate.sh --fast` | `CC=gcc`; gcc+clang both installed because validate runs GCC and Clang memory suites internally |
| Linux / Clang | `ubuntu-latest` | Rust 1.99.1 (pinned in workflow) | `cargo build`, `cargo build --release` | `scripts/validate.sh --fast` | `CC=clang`; same prerequisites |
| Full validation (manual/nightly, recommended) | `ubuntu-latest` | Rust 1.99.1 / stable (edition 2024) | release | `scripts/validate.sh` | Needs zig; wine optional (compile-only if absent). Longer: fuzzing + mutation testing |
| Optional Windows cross | Linux + zig + Wine | Rust 1.99.1 / stable | release | `scripts/check_windows_cross.sh` (or via validate) | Cross-compile + Wine smoke only; not native Windows |

Do not advertise native Windows or macOS in the baseline matrix: neither was
tested here. The repository's README only claims Windows runtime paths and
Linux-verified MinGW compilation. macOS is unverified.

The ready-to-use workflow is `.github/workflows/ci.yml`. It:

- pins actions by full commit SHA:
  `actions/checkout@11d5960a326750d5838078e36cf38b85af677262` (v4.4.0),
  `actions/upload-artifact@ea165f8d65b6e75b540449e92b4886f43607fa02` (v4.6.2),
  and `dtolnay/rust-toolchain@e3de266d830a87de7ef0d2a8fd0427848d6e58f1`
  (stable branch as of 2026-12-10);
- sets up **Rust 1.99.1** explicitly (edition 2024 requires >= 1.85; 1.99.1 is
  the locally verified toolchain) instead of floating `stable`;
- installs `gcc`, `clang`, `python3`, `binutils`, `build-essential`, `curl`,
  and `xz-utils` on Ubuntu;
- downloads Zig 0.14.1 from
  `https://ziglang.org/download/0.14.1/zig-x86_64-linux-0.14.1.tar.xz`,
  verifies SHA-256
  `24aeeec8af16c381934a6cd7d95c807a8cb2cf7df9fa40d359aa884195c4716c`,
  extracts it under `$RUNNER_TEMP`, and adds it to `GITHUB_PATH` (this replaces
  the legacy mutable `goto-bus-stop/setup-zig@v2` action, which did not verify
  the tarball checksum);
- sets `timeout-minutes: 60` on the job (was the GitHub default 6 h);
- builds debug and release, then runs `bash scripts/validate.sh --fast` with
  `TEST_TIMEOUT` at its default;
- captures the output to `validate-fast.log`, accepts exit 77 only when no
  `FAIL`/`TIMEOUT`/`SKIP` step line is present, and uploads the log artifact;
- does not install Wine, so the cross step is compile-only in CI unless a Wine
  install step is added (e.g. on a dedicated cross job, accepting the larger
  package/32-bit multiarch requirement for the x86 smoke binary).

## Honest handling of exit codes in CI

```bash
set +e
bash scripts/validate.sh --fast 2>&1 | tee validate-fast.log
rc=${PIPESTATUS[0]}
set -e
if [ "$rc" -eq 0 ]; then
  exit 0
fi
if [ "$rc" -eq 77 ] && ! grep -qE '^(FAIL|TIMEOUT|SKIP) ' validate-fast.log; then
  echo "validate.sh --fast exited 77 by design (fuzzing and mutation skipped); all executed steps passed"
  exit 0
fi
exit "$rc"
```

This keeps the distinction: exit 77 with only the two `--fast` omissions is an
accepted partial signal; a missing prerequisite (`SKIP`), timeout, or failure is
not.

## Follow-ups for maintainers

- Keep the `cargo build --release` step at the start of `scripts/validate.sh`
  (and run it from a fresh export on every release).
- **License (resolved 2026-12-27):** the owner approved and applied
  **MITNC-1.0** (source-available; not OSI/SPDX listed). Root `LICENSE`
  (`Copyright (c) 2026 tuno473`) and `license-file = "LICENSE"` in root
  `Cargo.toml` are in place; the example app manifests reference the same file
  via `license-file = "../../../LICENSE"`; `THIRD_PARTY_NOTICES.md` records the
  example apps' crates.io dependencies and system `json-c`. See
  `docs/LICENSE_EVALUATION.md`. Publishing to crates.io or channels requiring
  an OSI/SPDX license may be declined; verify channel policy first.
- CI toolchain pinning is done: actions are SHA-pinned, Rust is pinned to
  1.99.1, Zig 0.14.1 is downloaded with checksum verification, and the job has
  a 60-minute timeout. Hosted CI is optional and **not a release requirement**;
  it was not executed here (GitHub Actions is unavailable to the owner).
- Optional nightly/full job: `bash scripts/validate.sh` (expects fuzzing and
  mutation; may take much longer than `--fast`). Record its exit code and
  `MUTATION_TIMEOUT`/`TEST_TIMEOUT` values.

## Verification status of this workflow

- YAML syntax was parsed with PyYAML locally after the hardening edits; it was
  re-checked after the license changes; **hosted CI is not a release
  requirement and the workflow was not run on GitHub Actions** (GitHub Actions
  is unavailable to the owner).
- Zig 0.14.1 was downloaded from ziglang.org
  (`zig-x86_64-linux-0.14.1.tar.xz`, 49,086,504 bytes, SHA-256 `24aeeec8…`)
  and extracted locally. Running `scripts/check_windows_cross.sh` with that
  Zig first on `PATH` passed both Windows targets plus Wine smoke (Wine 11.22,
  rc=0). Running it in a Wine-free `PATH` (the CI condition) printed
  `skip wine not available; compiled only` for both targets and exited 0.
- Local `validate.sh --fast` with default timeouts was run in the fresh export
  after `cargo build --release` (2026-12-27), using the HEAD version of
  `validate.sh` (before the build-step edit was committed): exit **77**
  (`VALIDATION INCOMPLETE`) because the two `--fast` skips are counted, with all
  19 executed top-level steps `PASS` and zero `FAIL`/`TIMEOUT`/`SKIP` step
  lines. Windows cross-compile plus Wine smoke passed locally for x86_64 and x86
  (zig 0.17.1, wine 11.22).
- After the fix was committed, the full `bash scripts/validate.sh` (default
  timeouts, no `--fast`) passed from a fresh `git archive` export of `1a14a3f`:
  exit 0, `VALIDATION OK`, all 22 top-level steps PASS (including the new build
  step, fuzzing, and 17/17 mutation testing), 1276 s. It was re-run after the
  license application from a fresh export of `38568f6`: exit 0, `VALIDATION OK`,
  all 22 top-level steps PASS, 1247 s (`docs/FINAL_LICENSE_AND_RELEASE_VERIFICATION.md`). The pinned CI Zig version
  (0.14.1) was verified for the Windows cross script, but not used for a full
  `validate.sh` run; Wine-free compile-only path was verified with 0.14.1.
  Hosted GitHub Actions is not required and was not executed.
- `gh auth status` is authenticated (`tuno473`, scopes include `workflow`), but
  there is no git remote and no `GH_TOKEN`/`GITHUB_*` environment variables;
  pushing/dispatching is an owner action and out of scope for this mission.
- Runner drift to note: `ubuntu-latest` currently maps to Ubuntu 26.04 (gcc
  15.2, python 3.14.4, Rust 1.100.1, clang 20/21/22), whereas local verification
  used gcc 16.2.1, clang 23.1.5, Rust 1.99.1, python 3.14.10; sanitizer/TSan
  behavior on hosted runners is untested. A hosted TSan start failure would
  make `check_concurrency.sh` return 77 → `SKIP` → CI failure (honest, untested).

## How to verify hosted CI when a remote is authorized

Owner/CI only; nothing below was executed by this mission:

```bash
cd <repo>
# Once a remote exists (e.g. origin https://github.com/<owner>/<repo>.git):
git push origin exp/concurrency-runtime
gh workflow run ci.yml --ref exp/concurrency-runtime
gh run list --workflow ci.yml --limit 3
gh run watch <run-id>
gh run download <run-id> -n validate-fast-gcc -D <tmp>/ci_research/artifacts
```

Local read-only pre-check (no GitHub write access needed):

```bash
bash scripts/validate.sh --fast; echo "rc=$?"
# Expect rc 77 with "VALIDATION INCOMPLETE: 2 step(s) SKIPPED" and no
# "FAIL "/"TIMEOUT "/"SKIP " step lines; the workflow accepts exactly that.
```

With the CI-matching Zig 0.14.1 downloaded, the local check is:

```bash
PATH=<tmp>/ci_research/zig0141/zig-x86_64-linux-0.14.1:$PATH \
  bash scripts/validate.sh --fast
```
