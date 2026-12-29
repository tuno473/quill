# Quill v0.1.0 — Experimental Release Verification

Date: 2026-12-27. Repository: `/path/to/quill`, branch
`exp/concurrency-runtime`. Quill v0.1.0 is an **experimental release**, not a
declaration of production maturity or full cross-platform compatibility.

## 0. Verdict

# READY (for an experimental v0.1.0 release, Arch Linux primary validated environment)

- The verified tree builds, installs, runs the documented examples, packages
  its license/notices, and passes the full local `scripts/validate.sh` gate
  from a fresh `git archive` export.
- License and attribution are applied: MITNC-1.0 (`Copyright (c) 2026 tuno473`)
  at root `LICENSE`, `license-file` Cargo metadata, and
  `THIRD_PARTY_NOTICES.md`.
- **Primary validated environment:** Arch Linux and Arch-based distributions
  (x86_64), validated on CachyOS Linux. Other Linux distributions, macOS and
  Windows have **not** received equivalent native validation and are not
  guaranteed to work. See [`PLATFORM_SUPPORT.md`](PLATFORM_SUPPORT.md).
- **Hosted GitHub Actions is not a release requirement** for this experimental
  release (GitHub Actions is unavailable to the project owner) and was not
  executed; no hosted-CI result is claimed. Local fresh-export validation is
  the release evidence.

No mandatory external condition remains. Users must understand the
experimental scope, the primary validated environment, and the documented
security/platform limitations (section 6).

## 1. Exact environment

| Component | Verified value |
|---|---|
| Distribution | CachyOS Linux x86_64 (`ID=cachyos`, `ID_LIKE=arch`, rolling) |
| Kernel | 7.3.5-2-cachyos |
| Rust | rustc/cargo 1.99.1 (edition 2024) |
| C compilers | gcc 16.2.1, clang 23.1.5 |
| Python | 3.14.10 |
| Zig (cross-compile only) | 0.17.1 |
| Wine (optional cross smoke) | wine 11.22 |
| Go (benchmarks only) | 1.27.4 |

## 2. License and attribution in the fresh export

Fresh `git archive` export of the verified commit (no `.git`, no `target/`, no
`.quill/`) contains:

- `LICENSE` — MIT + NO CLAUDE License (MITNC-1.0), `Copyright (c) 2026 tuno473`,
  88 lines, SHA-256
  `18c843fffc23fb9644f75cbf923a3f4b41c428674e37caae1481873fa152cf93`
  (matches upstream v1.0 except the copyright line).
- `THIRD_PARTY_NOTICES.md` — SHA-256
  `838433db1356458206dc882551db54eb95a524629ab01598547c2c59944d05b0`
  (11 pinned crate entries, full MIT/Apache-2.0/Unlicense/Unicode-3.0 texts,
  system `json-c` MIT text; no copyleft dependencies, no exception required).
- `docs/PLATFORM_SUPPORT.md` — SHA-256
  `b23960ac57113d873bbe9dc93c979ec3e8094e7c6c30a720adf2d787c7a1fe02`.
- Root `Cargo.toml` uses `license-file = "LICENSE"` with no SPDX `license`
  field; app manifests use `license-file = "../../../LICENSE"`;
  `cargo package` includes `LICENSE` and `THIRD_PARTY_NOTICES.md` in the root
  crate and `LICENSE` in the example app crates. No license or notice content
  changed in the experimental-release preparation.

## 3. Fresh-export full validation

- Verified tree: commit `c4f47477fea2e24085127d36c31371c8f4329e9b`
  (experimental-scope docs commit on top of the licensed tree), exported with
  `git archive --format=tar <commit> | tar -x -C /tmp/quill/exp_verify`.
- Command: `bash scripts/validate.sh` (default timeouts,
  `TEST_TIMEOUT=600`, `MUTATION_TIMEOUT=1200`, no `--fast`).
- **Result: exit 0, `VALIDATION OK`, 1265 s, all 22 top-level steps PASS,
  0 FAIL, 0 TIMEOUT, 0 SKIP.** Log: `/tmp/quill/exp_validation_full.log`
  (machine-local).
- Highlights from the log:
  - `cargo build --release` from the fresh export;
  - cargo tests: **157 passed, 0 failed, 0 ignored**;
  - Quill tests: **34 passed, 0 failed, 3 informational skips**;
  - GCC and Clang memory suites (ASan+UBSan+LSan), concurrency/TSan, arith
    panics, security runtime/SSG/build-cache/import-confinement regressions,
    apps functional+security, SSG functional+fuzzer (208 passed, 0 failed),
    portable overflow fallbacks, M5 Result probe, tooling, phase-2 feature
    tests, 18 validation meta-tests;
  - fuzzing: frontend **20,000 cases** (498 parsed, 496 accepted), runtime
    **100,000 iterations** (seed 12345);
  - mutation testing: **17/17** mutants detected;
  - Windows cross-compile with `zig cc` for `x86_64-windows-gnu` and
    `x86-windows-gnu`, plus Wine smoke under Wine 11.22 on Linux (this is
    cross-compilation/emulation, **not** native Windows validation);
  - benchmarks (`bench/run.sh`).

## 4. Fresh-export build, install, packaging, and examples

Performed from a fresh `git archive` export of the final commit (no `.git`,
no `target/`):

- `cargo build --release` — clean build; `target/release/quill --version` prints
  `quill 0.1.0`.
- `cargo install --path . --root <temp-prefix> --offline` — succeeds; the
  installed binary prints `quill 0.1.0`.
- `cargo package --offline --allow-dirty` — succeeds; the `quill-0.1.0.crate`
  contains `LICENSE` and `THIRD_PARTY_NOTICES.md`; `cargo package --list`
  includes `LICENSE` and notices; example app `cargo package --list` includes
  `LICENSE`.
- Documented examples compiled and executed with the fresh release compiler:
  `quill new my_app` (`run`, `test`, `build`), the README Point/Shape/fact
  program, all four `examples/*.quill`, and the `docs/GETTING_STARTED.md`
  hello/Option/Result examples. No runtime or compiler source was changed by
  the experimental-release preparation.

## 5. Documentation consistency

- `README.md` states Quill 0.1.0 is experimental, names Arch Linux and
  Arch-based distributions (x86_64) as the primary validated environment,
  warns that other Linux distributions, macOS and Windows have not received
  equivalent native validation, and invites compatibility feedback/testing.
- [`PLATFORM_SUPPORT.md`](PLATFORM_SUPPORT.md) is the dedicated platform
  support statement.
- `docs/RELEASE_CHECKLIST.md`, `docs/RELEASE_READINESS_REPORT.md`,
  `docs/FINAL_RELEASE_CLEARANCE_REPORT.md`,
  `docs/FINAL_LICENSE_AND_RELEASE_VERIFICATION.md`,
  `docs/GETTING_STARTED.md`, `docs/LANGUAGE_REFERENCE.md`,
  `docs/CI_RECOMMENDATIONS.md`, `docs/PERFORMANCE_REPORT.md`, and
  `examples/README.md` were updated to the experimental/Arch-primary scope; no
  stale "GitHub Actions is a mandatory release blocker" wording remains.
  Historical security reports are preserved as historical records.

## 6. Security and platform scope (unchanged)

- Verified platform: Arch-based CachyOS Linux x86_64 only. Other Linux
  distributions, native Windows, macOS, other architectures and other Rust
  versions are unvalidated/experimental.
- Windows: MinGW-w64 cross-compilation from Linux via `zig cc` plus optional
  Wine smoke on Linux only; that does not imply native Windows support.
- Accepted security/perf scope preserved: atomic reference counting (`mem_rc`
  ~2.15x tradeoff accepted; glibc fast-path prototype not applied), security
  regression suites and PoCs preserved, documented TOCTOU and NET-05
  limitations, `--link`/`CPATH` caller-trusted boundaries, Linux/POSIX scope.
  No runtime, compiler, test, or validation-script changes were made by this
  experimental-release preparation.

## 7. Remaining conditions / optional items

- No mandatory external blocker. Hosted GitHub Actions is not required and was
  not executed. Optional owner items: set `publish = false` on the example
  crates; add a contribution policy; run full native validation on other
  distributions/platforms and report results. Local paths were scrubbed in
  the 2026-12-29 public update.

## 8. Intended publication commit

- Verified executable/license tree: commit
  `c4f47477fea2e24085127d36c31371c8f4329e9b` (full validation, 1265 s;
  fresh-export build/install/examples re-verified on the freeze commit). All
  commits after `c4f4747` on `exp/concurrency-runtime` are documentation only,
  so the frozen publication commit is the branch HEAD at freeze (`git rev-parse
  HEAD`, recorded in the freeze audit report).
- Not performed: push, tag (`v0.1.0`), publish, release, merge, history rewrite.
