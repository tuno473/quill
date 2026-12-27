# Quill v0.1.0 — Final License and Release Verification

Date: 2026-12-27. Repository: `<repo>`, branch
`exp/concurrency-runtime`. No push, publish, tag, merge, or history rewrite was
performed; those remain explicit owner actions. Work was confined to
`<repo>` and `<tmp>`.

## 0. Verdict

> **Update 2026-12-27 (experimental release scope).** Quill v0.1.0 is prepared
> as an **experimental release** with **Arch Linux and Arch-based distributions
> (x86_64)** as the primary validated environment (validated on CachyOS Linux).
> Hosted GitHub Actions is **not a release requirement** and was not executed
> (GitHub Actions is unavailable to the owner). See
> [`docs/PLATFORM_SUPPORT.md`](PLATFORM_SUPPORT.md) and
> [`docs/EXPERIMENTAL_RELEASE_VERIFICATION.md`](EXPERIMENTAL_RELEASE_VERIFICATION.md)
> for the current verification evidence.

# READY (experimental release, Arch Linux primary validated environment)

The license blocker is closed and the licensed tree was verified from a fresh
`git archive` export (build, install, examples, full validation, packaging,
hygiene). Hosted GitHub Actions is not required and no hosted run is claimed.
The experimental platform/security scope in section 7 applies: Arch Linux and
Arch-based distributions (x86_64) are the primary validated environment; other
Linux distributions, macOS and Windows have not received equivalent native
validation and are not guaranteed to work.

## 1. License applied (exact text, copyright, checksum)

- License: **MIT + NO CLAUDE License (MITNC-1.0)**, identified in docs as
  `LicenseRef-MITNC-1.0`. Source-available, **not OSI-approved** and not on the
  SPDX License List; excludes Anthropic, PBC and its Affiliates from rights and
  uses while permitting everyone else (including OpenAI, DeepSeek, Google,
  Qwen, Z.ai and other providers).
- Owner approval: the project owner explicitly approved MITNC-1.0 on
  2026-12-27 and confirmed the copyright holder as **`tuno473`** (no other
  legal name was chosen).
- Root `LICENSE`: `Copyright (c) 2026 tuno473`; 88 lines; SHA-256
  `18c843fffc23fb9644f75cbf923a3f4b41c428674e37caae1481873fa152cf93`.
- Exactness: diffed against the approved draft and against the upstream
  MITNC-1.0 `v1.0` text (the-shop/mitnc commit
  `5230ebdd3ca877695d18482a0c079fd1074df595`, SHA-256
  `2090f6c6012b88de074e5c60de0a0fcd54bccae4b6250be747ebe0e90c9dfb71`,
  88 lines). The only difference from upstream is the copyright holder line
  (upstream: `Copyright (c) 2026 The Shop`); no legal terms were altered.
  The draft's leading marker line and blank line were removed.
- Historical draft: `docs/LICENSE_DRAFT_MITNC-1.0.txt` (SHA-256
  `0c8848fc291fbc97d8319e469e00de6c48f2bb44e5e5b471f56303b6c5c667fe`) is retained
  only as the owner-approval reference and is explicitly marked in docs as not
  the effective license.

## 2. Cargo metadata and package verification

Fresh export (`git archive` of the license commit; no `.git`/`target`):

- `cargo metadata --format-version 1 --no-deps --offline`: root package `quill
  0.1.0`, `license = None`, `license_file = "LICENSE"`, `publish = None`.
  Root `Cargo.toml` uses `license-file = "LICENSE"` and deliberately omits the
  SPDX `license` field (LicenseRef is not an SPDX-list identifier).
- `cargo package --offline --allow-dirty --list` includes `Cargo.toml`,
  `LICENSE`, `README.md`, and `THIRD_PARTY_NOTICES.md`; the built crate
  `quill-0.1.0.crate` contains `quill-0.1.0/LICENSE` and
  `quill-0.1.0/THIRD_PARTY_NOTICES.md`. `cargo package` build/verify exited 0
  (7 pre-existing compiler warnings).
- Example app manifests (`apps/json_processor/rust/Cargo.toml`,
  `apps/notes_cli/rust/Cargo.toml`) use `license-file = "../../../LICENSE"`
  (no SPDX `license` field); `cargo package --offline --allow-dirty --no-verify
  --list` in each app lists `Cargo.toml`, `LICENSE`, and `src/main.rs`.
- `cargo install --path . --root <tmp>/final_meta_install --offline`
  exited 0; installed binary printed `quill 0.1.0`.
- Example crates remain compatible with the project license: all locked
  dependencies are permissive and none is copyleft; no exception is required.
  `publish = false` was not set for the example crates (not requested); it is
  an optional owner decision.

## 3. Third-party attribution and compatibility

- Root `quill` crate: zero dependencies (`Cargo.lock` contains only
  `quill 0.1.0`).
- Example Rust apps: 11 pinned crates verified against both `Cargo.lock` files
  and local crates.io package metadata/sources:

| Crate | Version | Declared license |
|---|---|---|
| serde | 1.0.230 | MIT OR Apache-2.0 |
| serde_json | 1.0.157 | MIT OR Apache-2.0 |
| serde_core | 1.0.230 | MIT OR Apache-2.0 |
| serde_derive | 1.0.230 | MIT OR Apache-2.0 |
| itoa | 1.0.19 | MIT OR Apache-2.0 |
| memchr | 2.8.4 | Unlicense OR MIT |
| proc-macro2 | 1.0.107 | MIT OR Apache-2.0 |
| quote | 1.0.47 | MIT OR Apache-2.0 |
| syn | 3.0.10 | MIT OR Apache-2.0 |
| unicode-ident | 1.0.27 | (MIT OR Apache-2.0) AND Unicode-3.0 |
| zmij | 1.0.23 | MIT |

- `THIRD_PARTY_NOTICES.md` (SHA-256
  `838433db1356458206dc882551db54eb95a524629ab01598547c2c59944d05b0`) records
  the pinned versions, declared licenses, package-declared authors, full MIT,
  Apache-2.0, Unlicense and Unicode-3.0 license texts, and the system
  `json-c` MIT text (host version 0.19). License text blocks were verified
  byte-for-byte against the local crate license files and
  `/usr/share/licenses/json-c/COPYING`.
- C example apps `apps/json_processor/processor.c` and `apps/notes_cli/cli.c`
  link system `json-c` (MIT); `apps/http_server` does not use `json-c`. The
  repository does not vendor or redistribute crate sources or `json-c`. Retain
  `THIRD_PARTY_NOTICES.md` (or equivalent notices) when distributing built
  example binaries.
- Documentation consistency: stale "no license"/"owner decision pending"
  claims were updated in `README.md`, `docs/LICENSE_EVALUATION.md`,
  `docs/RELEASE_CHECKLIST.md`, `docs/CI_RECOMMENDATIONS.md`,
  `docs/RELEASE_READINESS_REPORT.md`, and
  `docs/FINAL_RELEASE_CLEARANCE_REPORT.md`; no stale MIT/MITNC-1.1 claim as the
  project license remains (MITNC-1.1 appears only in the comparison history).

## 4. Fresh-export validation evidence

- Verified tree: commit
  `38568f62b890c4e9f061bbe63c6bb3a7166ec37a` (docs commit on top of license
  application commit `aee4a745f29a07fd84d5b36879f4d40eb5c66f98`), exported with
  `git archive --format=tar HEAD | tar -x -C <dir>`; no `.git`, `target/`, or
  `.quill/`.
- Fresh export build (`<tmp>/final_verify`):
  `cargo build --release` succeeded in 25.78 s (7 pre-existing warnings);
  `./target/release/quill --version` printed `quill 0.1.0`.
- Installed binary: `<tmp>/final_meta_install/bin/quill --version` printed
  `quill 0.1.0` (separate fresh export `<tmp>/final_meta`).
- Documented examples compiled and executed with the installed binary in
  `<tmp>/final_examples` (all exit 0):
  - `quill new my_app` + `cd my_app && quill run` (hello from Quill),
    `quill test` (1 passed, 0 failed; 2 tests), `quill build` + `.quill/main`;
  - README program (`area = 12.0`, `fact(10) = 3628800`);
  - all four `examples/*.quill`: `hello.quill`, `fibonacci.quill`,
    `json_config.quill` (writes `config_out.json` in cwd), `wordcount.quill`;
  - GETTING_STARTED `hello.quill` (`quill run`, `quill run -- a b` → args 1/3,
    `quill build`, `quill build --release --cc clang`, `quill check`,
    `quill verify` → ok, `quill fmt`, `quill ast`, `quill symbols`);
  - GETTING_STARTED Option/Result/`?` program (`12`, `odd`).
- Full validation (`bash scripts/validate.sh`, default timeouts, no `--fast`)
  from `<tmp>/final_verify` of the licensed tree: **exit 0,
  `VALIDATION OK`, 1247 s, 22 top-level steps PASS, 0 FAIL, 0 TIMEOUT,
  0 SKIP** (log `<tmp>/final_validation_full.log`, machine-local). It
  covered cargo tests (157 passed, 0 failed), Quill tests (34 passed, 0
  failed, 3 informational skips), GCC and Clang ASan+UBSan+LSan memory suites,
  concurrency/TSan, arith panics, security runtime/SSG/build/import
  regressions, apps functional+security, SSG functional+fuzzer, portable
  overflow fallbacks, Windows x86_64+x86 cross-compile with Wine smoke (host
  Zig 0.17.1, Wine 11.22), M5 probe, tooling, feature tests, 18 validation
  meta-tests, fuzzing (frontend 20,000 cases; runtime 100,000 iterations, seed
  12345), mutation testing (17/17 mutants detected), and benchmarks.
- Hosted CI was not run (section 6). Local full validation used host Zig
  (0.17.1); the CI-pinned Zig 0.14.1 was previously verified locally for
  `scripts/check_windows_cross.sh` (both Windows targets; Wine smoke with Wine
  11.22; Wine-free compile-only path exits 0).

## 5. Release hygiene

- Tracked-file audit of the release tree: 468 files; no ELF binaries, no
  `.quill/`, `target/`, `__pycache__/`, `.pyc`, `.o`, `.so`, `.dll`, `.exe`, or
  temp/bak/swap artifacts tracked. Red-team evidence `.log` files are
  intentional tracked evidence.
- Secret-pattern scan of tracked files (private key blocks, GitHub/AWS/Slack/
  OpenAI-style tokens) found no matches.
- Deliberate historical artifacts remain as before: benchmark result snapshots,
  `ssg/demo/dist/`, and red-team evidence logs. Some historical docs contain
  local absolute `<local-path>` paths and host details (not credentials);
  optional owner scrub decision remains open.
- `LICENSE` and `THIRD_PARTY_NOTICES.md` are tracked, included in the fresh
  export, and packaged in the root crate; no source, runtime, tests, validation
  scripts, or workflow were changed by the license application.

## 6. Hosted CI status (not a release requirement; not executed)

> **Update:** GitHub Actions cannot be used by the project owner and is **not a
> release requirement** for this experimental 0.1.0 release. The workflow below
> remains optional; no hosted run was executed and none is claimed. Release
> verification is the local fresh-export validation.

- Workflow `.github/workflows/ci.yml` re-parsed with PyYAML after license
  changes: one job `linux-fast`, matrix `cc: [gcc, clang]`,
  `timeout-minutes: 60`, 7 steps, `permissions: contents: read`.
- Pins/commands verified: `actions/checkout@11d5960a326750d5838078e36cf38b85af677262`
  (v4.4.0), `dtolnay/rust-toolchain@e3de266d830a87de7ef0d2a8fd0427848d6e58f1`
  with `toolchain: 1.99.1`, `actions/upload-artifact@ea165f8d65b6e75b540449e92b4886f43607fa02`
  (v4.6.2); Zig 0.14.1 downloaded from
  `https://ziglang.org/download/0.14.1/zig-x86_64-linux-0.14.1.tar.xz` and
  verified against SHA-256
  `24aeeec8af16c381934a6cd7d95c807a8cb2cf7df9fa40d359aa884195c4716c`; builds
  `cargo build`, `cargo build --release`, `./target/release/quill --version`;
  runs `bash scripts/validate.sh --fast` with default timeouts and accepts exit
  77 only when no `^(FAIL|TIMEOUT|SKIP) ` line exists; uploads
  `validate-fast-${{ matrix.cc }}`.
- **Status: unexecuted/unverified.** `git remote -v` is empty; no tags exist;
  `gh` is authenticated as `tuno473` (scopes `gist`, `read:org`, `repo`,
  `workflow`) but no `GH_TOKEN`/`GITHUB_*` environment variables are set, and
  push/dispatch is an owner action. No hosted run exists and no claim is made
  that hosted CI passed.
- Exact owner procedure once a remote is authorized/configured:

```bash
cd <repo>
git remote add origin <owner-remote-url>        # if not already configured
git push origin exp/concurrency-runtime
gh workflow run ci.yml --ref exp/concurrency-runtime
gh run list --workflow ci.yml --limit 3
gh run watch <run-id>
gh run download <run-id> -n validate-fast-gcc -D <tmp>/ci_research/artifacts
gh run download <run-id> -n validate-fast-clang -D <tmp>/ci_research/artifacts
```

  Record both matrix job results and the `validate-fast-gcc` /
  `validate-fast-clang` artifacts in the release notes. `--fast` skips fuzzing
  and mutation by design; the full release gate remains
  `bash scripts/validate.sh` (local full run recorded above).

## 7. Security and platform scope (unchanged)

- Verified host: Linux x86_64 (CachyOS, kernel 7.3.5), rustc/cargo 1.99.1,
  gcc 16.2.1, clang 23.1.5, python3 3.14.10, zig 0.17.1, wine 11.22, go 1.27.4.
- Windows is only MinGW-w64 cross-compiled from Linux via `zig cc` in
  `scripts/check_windows_cross.sh` with optional Wine smoke; it is not native
  Windows. macOS and other architectures are unverified.
- Accepted security/perf scope preserved: atomic reference counting
  (`mem_rc` ~2.15x tradeoff accepted; single-threaded glibc fast-path prototype
  documented but not applied), security regression suites and PoCs preserved,
  TOCTOU and NET-05 limitations, `--link`/`CPATH` caller-trusted boundaries, and
  the Linux/POSIX scope stated in `docs/PERSISTENT_SECURITY_MISSION_REPORT.md`
  and `docs/RELEASE_READINESS_REPORT.md`. No runtime/compiler changes were made
  in this mission.

## 8. Remaining conditions and optional owner decisions

Conditions/notes for publication:

1. **Hosted GitHub Actions CI is not required** (GitHub Actions is unavailable
   to the owner); no hosted run was executed.
2. **Experimental platform/security scope:** Quill 0.1.0 is experimental;
   primary validated environment is Arch Linux and Arch-based distributions
   (x86_64). Other Linux distributions, macOS and Windows are not equivalently
   validated and not guaranteed. MITNC-1.0 is source-available, not OSI/SPDX,
   and excludes Anthropic, PBC and Affiliates; channels requiring an OSI/SPDX
   license may reject it.

Optional (not blockers): set `publish = false` on the example crates; scrub
historical `<local-path>` paths; add a contribution policy (DCO/CLA); run a
full validation with the CI-pinned Zig 0.14.1.

## 9. Intended publication commit

- Verified executable/license tree: commit
  `38568f62b890c4e9f061bbe63c6bb3a7166ec37a` (docs commit on top of license
  application commit `aee4a745f29a07fd84d5b36879f4d40eb5c66f98`).
- This report was added in a docs-only commit on top of that tree; the frozen
  experimental publication commit is the branch HEAD at release freeze (see
  `docs/EXPERIMENTAL_RELEASE_VERIFICATION.md` and the freeze audit record). All
  commits after the validated trees are documentation only. No source, runtime,
  tests, scripts, metadata, license, or workflow changes follow the validated
  trees.
- Not performed here: push, tag (`v0.1.0`), release, publication, merge, or
  history rewrite.

## 10. Protected repository

`<baseline-repo>` re-verified unchanged after all work: HEAD
`8ef6d4919e729264c18dab42f7c3fc1359b09bdb`, clean status (0 lines), aggregate
file-tree SHA-256 (excluding `.git` and `target/`)
`1852cbdcbc796e281faeef5cd8d44d9a234b010f915f21e9e903f4326b0b150c` (same
baseline as at mission start).
