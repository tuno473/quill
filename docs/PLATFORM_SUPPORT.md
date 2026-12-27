# Quill v0.1.0 — Platform Support Statement

Date: 2026-12-27. Branch: `exp/concurrency-runtime`.

**Quill 0.1.0 is an experimental release.** It is not a declaration of full
cross-platform compatibility, production maturity, or universal security. This
document states exactly what has been validated and what has not.

## Primary validated environment

**Arch Linux and Arch-based distributions (x86_64)** are the primary validated
environment for Quill 0.1.0.

Validation was performed on:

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

On this host, the full `bash scripts/validate.sh` gate passed from a fresh
`git archive` export: exit 0, `VALIDATION OK`, all 22 top-level steps PASS,
0 FAIL / 0 TIMEOUT / 0 SKIP (build, Rust and Quill tests, GCC and Clang
ASan+UBSan+LSan memory suites, concurrency/TSan, arithmetic/security
regressions, app and SSG suites, overflow fallbacks, Windows cross-compile +
Wine smoke, tooling/feature tests, validation meta-tests, fuzzing 20,000
frontend cases + 100,000 runtime iterations, mutation testing 17/17, and
benchmarks). This is one host with one toolchain; it is not a guarantee for
other hosts or distributions.

## Support status by platform

| Platform | Status for v0.1.0 | Notes |
|---|---|---|
| **Arch Linux and Arch-based distributions, x86_64** | **Primary validated environment** | Validated on CachyOS Linux x86_64 with the tools above; gcc and clang backends. |
| Other Linux distributions (x86_64) | Experimental, not equivalently validated | Compatibility is not guaranteed. Feedback and test results are welcome. |
| Windows (native) | Not validated, not claimed supported | No native Windows validation has been performed. The runtime contains `_WIN32` code paths and MinGW-w64 cross-compilation succeeds from Linux, but that is not native validation. |
| Windows (cross-compiled from Linux) | Cross-compile + Wine smoke only | `scripts/check_windows_cross.sh` compiles `x86_64-windows-gnu` and `x86-windows-gnu` with `zig cc`; with Wine installed it runs smoke checks under Wine 11.22 on Linux. This is cross-compilation/emulation, **not** native Windows validation. |
| macOS | Not validated, not claimed supported | No native macOS validation has been performed; compatibility is experimental. |
| Other architectures (e.g. aarch64, 32-bit Linux) | Not validated | Only x86_64 was validated. |
| Other Rust versions | Not validated | Verified with rustc/cargo 1.99.1; edition 2024 requires Rust >= 1.85. |

Quill's compatibility outside Arch Linux and Arch-based distributions is still
**experimental**. If you test on another distribution, please report your
distribution, kernel, compiler versions, command run, and result — feedback
and testing are welcome.

## Prerequisites

- Rust >= 1.85 (edition 2024); validated with 1.99.1.
- `gcc` or `clang` as the C backend.
- `python3` for the validation and application scripts (optional for plain use).
- `make` for some scripts and apps.
- `zig` optional, required for the Windows cross-compile validation step (without
  it, `scripts/validate.sh` exits 77 `VALIDATION INCOMPLETE` rather than
  pretending a skip was a pass).
- `wine` optional, to execute the Windows cross-compiled smoke binaries on
  Linux; it is not native Windows validation.

## What the local Windows cross-check is and is not

- It is: proving that the generated C for the two MinGW targets compiles with
  `zig cc` from Linux, and (when Wine is installed) that the resulting binaries
  run their smoke checks under Wine on the same Linux host.
- It is not: native Windows testing, Windows C runtime/ABI coverage beyond the
  smoke checks, Windows filesystem/console/network behavior in general, or a
  claim that Windows is supported.

## Security and platform boundaries

Quill's accepted security scope is Linux/POSIX-oriented. Documented limitations
remain in effect and are not resolved by this experimental-release notice:
SSG config TOCTOU, `--link`/`CPATH` as caller-trusted inputs, NET-05
slow-client availability, hardlink/non-UTF-8/external-symlink boundaries, and
C-API embedding assumptions. See
[`PERSISTENT_SECURITY_MISSION_REPORT.md`](PERSISTENT_SECURITY_MISSION_REPORT.md)
and [`RELEASE_READINESS_REPORT.md`](RELEASE_READINESS_REPORT.md).

## Hosted CI

GitHub Actions cannot be used by the project owner and is **not a release
requirement** for this experimental 0.1.0 release. Release verification is
performed by local validation on the primary validated environment. A workflow
file may remain in the repository for optional use, but no hosted-CI result is
required or claimed.

## License

Quill is licensed under **MIT + NO CLAUDE License (MITNC-1.0)**
(`LicenseRef-MITNC-1.0`), a source-available license that is not OSI-approved
and not on the SPDX License List. See root [`LICENSE`](../LICENSE),
[`THIRD_PARTY_NOTICES.md`](../THIRD_PARTY_NOTICES.md), and
[`LICENSE_EVALUATION.md`](LICENSE_EVALUATION.md).
