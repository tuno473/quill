# License Evaluation — Quill v0.1.0

Date: 2026-12-27. Branch `exp/concurrency-runtime`. Status: **evaluation
complete; owner approved MITNC-1.0; license applied.** This memo is a technical
and textual comparison, not legal advice.

## 0. Decision and application status

**Owner-approved and applied: MIT + NO CLAUDE License (MITNC-1.0),
`LicenseRef-MITNC-1.0`.** It is the only candidate examined that explicitly
names Anthropic, PBC and its Affiliates as excluded while granting everyone
else (including OpenAI, DeepSeek, Google, Qwen, Z.ai and other providers) the
same broad permission as MIT. It matches the owner's stated preference to
exclude Anthropic and keep other providers permitted.

The project owner explicitly approved MITNC-1.0 on 2026-12-27, confirmed the
copyright holder `tuno473`, and authorized adding `LICENSE`, package metadata,
and third-party attribution. The approved text is root [`LICENSE`](../LICENSE):
`Copyright (c) 2026 tuno473`, 88 lines, SHA-256
`18c843fffc23fb9644f75cbf923a3f4b41c428674e37caae1481873fa152cf93`. It
matches upstream MITNC-1.0 `v1.0` (SHA-256 `2090f6c6…`) except for the
copyright line (upstream: `Copyright (c) 2026 The Shop`). The marked draft
[`docs/LICENSE_DRAFT_MITNC-1.0.txt`](LICENSE_DRAFT_MITNC-1.0.txt) is retained
only as the historical owner-approval reference; it is **not** the effective
license.

MITNC-1.0 is source-available, **not OSI-approved open source** and not in the
SPDX License List. It is not suitable if a goal is OSI/SPDX recognition or
broad redistribution through channels that require an OSI license.

## 1. Sources and exact upstream texts

Upstream repository: <https://github.com/the-shop/mitnc> (authoritative text
fetched 2026-12-27 from `raw.githubusercontent.com/the-shop/mitnc/...`).
Tags and releases verified through the GitHub API.

| Version | Tag / ref | Commit | File | Lines | SHA-256 |
|---|---|---|---|---|---|
| MITNC-1.0 | `v1.0` (release "MITNC-1.0 (Frozen)") | `5230ebdd3ca877695d18482a0c079fd1074df595` | `LICENSE` | 88 | `2090f6c6012b88de074e5c60de0a0fcd54bccae4b6250be747ebe0e90c9dfb71` |
| MITNC-1.1 | `v1.1` (release "MITNC-1.1 — MIT + No Capture License") | `8dea197056e82416279401cd7223d6ff8ad0f198` | `LICENSE` | 119 | `0949c23956044756098dd944286457dcaceb2d894a81a5b9e5705468c3a9b35b` |

The upstream `main` branch `LICENSE` currently matches `v1.1` byte-for-byte
(SHA-256 `0949c239…`). Only `v1.0` and `v1.1` tags exist; there is no `v1.2`
or newer tag. Both are dated 2026-12-24 (release publication).

## 2. MITNC-1.0 vs MITNC-1.1

### MITNC-1.0 — MIT + NO CLAUDE (frozen)

- **Grant:** MIT-style permission to any person or entity **except** an
  "Excluded Party" for the Work (software, source, research, prose,
  documentation, benchmarks, datasets, weights, configurations, associated
  files).
- **Excluded Party:** (i) **Anthropic, PBC**, its successors/assigns, and any
  entity controlling/controlled by/under common control (more than 50% voting
  interests or direct power to direct management or policies); (ii) officers,
  directors, employees, contractors, or agents when acting for or at the
  direction of Anthropic or its Affiliates; (iii) crawlers, scrapers, training
  pipelines, evaluation harnesses, models, products, services, or automated
  systems owned/operated/controlled by Anthropic or its Affiliates (including
  Claude, Claude Code, ClaudeBot, Claude-Web, Claude-User, Claude-SearchBot,
  anthropic-ai, successor/internal research models) to the extent operating for
  their benefit.
- **Excluded Uses:** accessing, copying, crawling, scraping, indexing,
  ingesting, training/pretraining/post-training/fine-tuning/reinforcing,
  distilling, evaluating, benchmarking, generating synthetic data, modifying,
  distributing, or **otherwise using** the Work in whole or part **for any
  purpose whatsoever** — including model training, algorithmic or
  compute-multiplier research, safety/alignment evaluation, commercial
  products, or internal research — against Excluded Parties.
- **Notice/flow-down:** copyright/permission notice and Section 2 must be kept;
  any redistribution, sublicense, or derivative work (including trained
  weights, datasets, benchmarks derived from the Work) must remain subject to
  Section 2; purported licenses to Excluded Parties are void.
- **No pass-through; independent users:** no licensee may knowingly provide the
  Work or derivatives/datasets/weights to an Excluded Party; public hosting on
  a repository/website is not itself a breach; independent third-party
  licensees may use the Work with their own chosen tools/services for their
  **own non-Anthropic purposes**, but this grants no rights to Anthropic to
  retain, train, evaluate, distill, or otherwise use the Work.
- **TDM/rights reservation:** express reservation of all rights against
  Excluded Parties and contractual TDM opt-out (including EU Directive
  2019/790 Art. 4(3) and equivalents).
- **Termination/cure:** violating Section 2 automatically terminates the
  breaching party's rights; compliant downstream recipients are unaffected. A
  **non-Excluded** licensee that cures an **unintentional** breach within 30
  days of written notice is reinstated. Severability preserves residual effect.
- **Disclaimer:** "as is", no warranty, no liability.

### MITNC-1.1 — MIT + No Capture (conduct-based)

- **Grant:** free permission to any non-Excluded Party, with notice/CMI
  (copyright management information) and full-license flow-down.
- **Excluded Party test (conduct):** any public or private entity whose
  Controlled Group trains/post-trains/commissions a **general-purpose or
  foundation AI model on publicly available third-party works** and, for that
  model/family/successors, either (i) offers a public model that blocks or
  materially degrades lawful scientific/software/defensive-security/AI-ML
  research while keeping an internal/privileged version free of that
  restriction, or (ii) asymmetrically gates a general-purpose frontier model or
  capability tier to invitation-only/vetted/government-selected/exclusive
  partners while withholding substantially equivalent capabilities from the
  public on obtainable non-discriminatory terms.
- **Scope:** Controlled Group includes predecessors/successors/assigns, common
  control (majority voting or power to direct management/policies), and
  coordinating joint ventures or funded proxies. Officers/directors/employees/
  contractors/agents are included only while acting for such a group. Cloud
  distributors/marketplaces/hosting intermediaries are included only while and
  to the extent they host/fine-tune/evaluate/operate/commercially distribute a
  triggering model or supply it training/evaluation data — never unrelated
  products, open-source teams, or non-Excluded customer workloads.
- **Safe harbors:** (i) publicly releasing unrestricted weights or a
  substantially equivalent model; (ii) narrow safeguards that are strictly
  against unlawful acts (CSAM, NCII, CBRN, unauthorized active cyberattacks/
  malware) and not a pretext; (iii) mandatory sanctions/export controls/binding
  law; (iv) one non-commercial pre-release testing/red-teaming/rollout window up
  to 90 consecutive days from earliest external access, after which the model
  goes generally available, open-weight, or is permanently withdrawn; (v) for
  VIP gating only, strictly internal models, non-commercial academic
  peer-review checkpoints up to 180 days before publication, bespoke
  single-client vertical models, narrow single-domain defensive cyber/bio
  vetting while general-purpose frontier models stay on Public Terms; (vi)
  Public Terms pricing/usage quotas/objective capacity waitlists.
- **Other differences:** "Covered Artifact" definition; strong CMI protection
  (17 U.S.C. § 1202(c)); ephemeral session-scoped inference permitted through
  independent users' chosen third-party AI services; good-faith dealings
  defense; **status flip** immediate prospective loss, no retroactive
  infringement, and a **30 consecutive day publicly verifiable cure/exit ramp**
  before rights resume; termination and 30-day cure for unintentional breach;
  cloud-intermediary carve-outs.

### Which matches the owner's stated intent?

| Requirement | MITNC-1.0 | MITNC-1.1 |
|---|---|---|
| Explicitly excludes Anthropic | **Yes**, by name and Affiliates | **No**, names no provider |
| Permits OpenAI, DeepSeek, Google, Qwen, Z.ai, others | Yes, as non-Excluded Parties (subject to flow-down) | Only if they do not trigger the conduct test; behavior-based and could exclude permitted labs |
| Excludes Anthropic regardless of its current behavior | Yes (status/ownership-based) | Only if Anthropic meets the asymmetric-restriction/VIP-gating conduct test |
| Simplicity / closeness to MIT | Simpler: MIT + one excluded party | More complex: safe harbors, CMI, status flip, exit ramp |
| OSI approved / SPDX License List | No (`LicenseRef-MITNC-1.0`) | No (`LicenseRef-MITNC-1.1`) |

**Conclusion:** MITNC-1.0 is the exact version that matches "exclude Anthropic,
permit other providers". MITNC-1.1 is a conduct-based anti-capture license and
does not implement the owner's stated Anthropic-specific exclusion; it could
both permit Anthropic (if conduct does not trigger) and exclude a permitted
provider (if it does). Neither version is legal advice; the owner subsequently approved MITNC-1.0 (section 6).

## 3. Alternatives considered

| License | OSI approved? | SPDX License List | Anthropic excluded? | Other AI labs permitted? | Main trade-off vs owner intent |
|---|---|---|---|---|---|
| MIT | Yes | Yes (`MIT`) | No | Yes | Fails explicit Anthropic exclusion |
| Apache-2.0 | Yes | Yes (`Apache-2.0`) | No | Yes | Fails exclusion; otherwise adds express patent grant/NOTICE mechanics |
| MIT + Commons Clause | No | No (rider, not a listed license) | No | Yes | Restricts selling the software itself; no Anthropic exclusion, not OSI |
| PolyForm Noncommercial 1.0.0 | No | Yes (`PolyForm-Noncommercial-1.0.0`) | No | Yes (noncommercial only) | Blocks all commercial use, not targeted; not OSI |
| Business Source License 1.1 | No | Yes (`BUSL-1.1`) | No | Yes | Delayed production use/change date; not open source until change; no Anthropic exclusion |
| Elastic License 2.0 | No | Yes (`Elastic-2.0`) | No | Yes (with ELv2 limits) | Restricts providing the software as a managed service; no Anthropic exclusion |
| **MITNC-1.0** | **No** | **No** (`LicenseRef-MITNC-1.0`) | **Yes (by name)** | **Yes** | Source-available/non-OSI; broad "otherwise using" wording; enforceability untested in court |
| MITNC-1.1 | No | No (`LicenseRef-MITNC-1.1`) | No (conduct-based) | Conditionally | Does not match explicit Anthropic exclusion |

OSI/SPDX checks were verified against the SPDX license-list JSON fetched
2026-12-27 (`MIT`, `Apache-2.0`, `BUSL-1.1`, `PolyForm-Noncommercial-1.0.0`,
`Elastic-2.0` are listed; the MITNC identifiers and Commons Clause are not).

## 4. Dependencies, attribution, and technical compatibility

The root `quill` crate has **zero dependencies** (`Cargo.lock` contains only
`quill 0.1.0`). The example Rust apps (`apps/json_processor/rust` and
`apps/notes_cli/rust`) have their own locked dependency trees. Versions and
licenses were verified from crates.io metadata on 2026-12-27 at the pinned
versions:

| Crate | Version | License |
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

All are permissive; no GPL/AGPL/copyleft dependency was found. The C example
apps link the system `json-c` library (MIT); `http_server` is self-contained
and does not require `json-c`. No vendored crate source, `vendor/` directory,
or embedded third-party copyright/SPDX notices were found in tracked files
(grep for copyright/SPDX/license/vendoring markers). Root crate source and C
sources appear to be original project code; no third-party code was copied in.

**Attribution obligations (technical summary):** the repository source does not
redistribute crate sources, but built Rust example binaries and any bundled
`json-c` copy would include third-party code. If the owner distributes the
apps/binaries, include the copyright and license notices for the selected
dependency licenses (MIT/Apache-2.0/Unlicense/Unicode-3.0; Apache-2.0 requires
preserving relevant `NOTICE` content where present, and Unicode-3.0 has notice
requirements). **Added in this mission:** root
[`THIRD_PARTY_NOTICES.md`](../THIRD_PARTY_NOTICES.md) lists the pinned crates,
declared licenses and authors, includes the full license texts (MIT, Apache-2.0,
Unlicense, Unicode-3.0) and the system `json-c` MIT text. No dependency-license
exception is required: all are permissive, none is copyleft. This is not legal
review of the dependency licenses. MITNC-1.0 itself imposes notice/flow-down on
copies/substantial portions and derivatives; the dependency licenses do not
prohibit using them in a differently licensed project, but preservation/notice
requirements must be met.

### Cargo and crates.io metadata

- MITNC identifiers are not on the SPDX License List. In a temporary crate,
  `license-file = "LICENSE"` packaged the file successfully, and Cargo's
  metadata reported `license_file = LICENSE`. `license = "LicenseRef-MITNC-1.0"`
  was accepted by local `cargo package` in the test, but it is **not** a
  standard crates.io SPDX identifier; omit `license` and use `license-file`
  to avoid an invalid `license` value.
- **Applied:** root `Cargo.toml` has `license-file = "LICENSE"` under
  `[package]` and no SPDX `license` field; `cargo metadata` reports
  `license_file = "LICENSE"`. The example app crates
  (`apps/json_processor/rust/Cargo.toml`, `apps/notes_cli/rust/Cargo.toml`)
  have `license-file = "../../../LICENSE"`, and `cargo package --list`
  confirmed each package includes the root `LICENSE` file. `publish = false`
  was not set (not requested); publishing the apps separately remains an owner
  decision. A temp test also confirmed a self-contained app `LICENSE` copy with
  `license-file = "LICENSE"` packages successfully, but the relative path is
  sufficient here and avoids duplicate license files.
- The SPDX line in the draft (`SPDX-License-Identifier: LicenseRef-MITNC-1.0`)
  is the license author's own identifier; it is not an SPDX-listed ID. Some
  downstream tooling/registries/distributions treat non-OSI or non-listed
  licenses as restricted; verify channel policies before publishing there.

## 5. Ambiguities and risks (not legal advice)

1. **Excluded Party/use breadth.** MITNC-1.0 reserves rights against Excluded
   Parties for "otherwise using" the Work "for any purpose whatsoever." That is
   intentionally broad; whether particular internal evaluation, security
   review, or use by Anthropic personnel/contractors falls inside it is a legal
   question. The independent-users clause allows non-Excluded users to use the
   Work with their own chosen tools/services for their own non-Anthropic
   purposes, and says it grants Anthropic no rights to retain/train/evaluate/
   distill/use the Work; the boundary for a permitted user invoking an
   Anthropic service is not free from doubt.
2. **No express patent license to permitted licensees.** The grant is
   MIT-style and does not state a patent license grant (unlike Apache-2.0),
   while Section 2 reserves patent rights against Excluded Parties. If patent
   comfort matters, Apache-2.0 or counsel-drafted terms would need separate
   evaluation.
3. **Enforcement and detection.** Excluding a named party and its automated
   systems is hard to detect/prove in practice; a license is not self-enforcing.
   The text's TDM reservation and contractual language may help, but outcomes
   depend on jurisdiction and facts. No legal certainty is claimed.
4. **Non-OSI/source-available status.** MITNC-1.0 is not OSI-approved and not
   on the SPDX list. Organizations with OSI-only policies, some distributions,
   and package registries may decline it; "source-available" must be disclosed
   clearly. It also prevents describing the project simply as "open source"
   under OSI's definition.
5. **Flow-down/derivative scope.** Section 1 requires redistribution,
   sublicenses, and derivatives — including trained weights, datasets,
   benchmarks derived from the Work — to remain subject to Section 2. This
   reaches beyond traditional source-code derivatives; contributors/users
   should understand that broad downstream condition before relying on the
   license.
6. **Termination/cure.** A Section 2 violation terminates the breaching
   party's rights automatically; the 30-day written-notice cure is limited to a
   **non-Excluded** licensee's **unintentional** breach. It is not a general
   cure for intentional or Excluded-Party conduct. Compliant downstream
   recipients are expressly unaffected.
7. **Hosting platform terms.** The license says merely hosting/publishing on a
   public repository/website is not a breach, but GitHub's Terms of Service
   allow viewing/forking of public repositories. Whether platform terms create
   rights that interact with the Excluded Party restrictions is a legal
   question; review before publishing on a third-party host.
8. **Governing law/venue and severability.** The text has a severability
   provision preserving the exclusion "to the maximum extent permitted by law",
   but does not state a governing law or venue. Enforceability of a
   provider-specific exclusion (including against automated crawlers/training)
   varies by jurisdiction and is untested for this project; consult qualified
   counsel if that matters.
9. **Contributor/ownership clarity.** The owner confirmed the copyright holder
   as `tuno473` (`Copyright (c) 2026 tuno473`). That the owner has authority to
   license all contributed code, and any contribution policy (e.g., DCO or
   CLA), remain separate owner/counsel matters and were not created here.

## 6. Owner decision recorded (2026-12-27)

The project owner explicitly approved:

1. **MITNC-1.0** (the recommended version) as the project license.
2. Copyright line `Copyright (c) 2026 tuno473` in `LICENSE`.
3. Adding root `LICENSE`, `license-file = "LICENSE"` in root `Cargo.toml`,
   `license-file = "../../../LICENSE"` in the two example app manifests, and
   `THIRD_PARTY_NOTICES.md` with pinned crate licenses/texts and the `json-c`
   note; README wording naming MITNC-1.0/source-available status and linking
   `LICENSE` and the notices.

Remaining optional owner decisions (not license blockers): whether to set
`publish = false` on the example crates; whether to scrub local
`<local-path>` paths in historical docs before public release (not
credentials, but host-specific); whether to add a contribution policy.

## 7. Application steps completed

1. Removed the draft header, replaced the placeholder with `tuno473`, and saved
   the approved text as root `LICENSE` (diffed against upstream `v1.0`; only
   the copyright line differs).
2. Added `license-file = "LICENSE"` to root `Cargo.toml` and
   `license-file = "../../../LICENSE"` to the example app manifests (no SPDX
   `license` value).
3. Added `THIRD_PARTY_NOTICES.md` and updated the README license section to
   name MITNC-1.0/source-available status and point to `LICENSE`,
   `THIRD_PARTY_NOTICES.md`, and this evaluation.
4. Fresh-export release verification (build, full `scripts/validate.sh`,
   install/`--version`, examples, `cargo package`/metadata, hygiene) is
   recorded in
   [`docs/FINAL_LICENSE_AND_RELEASE_VERIFICATION.md`](FINAL_LICENSE_AND_RELEASE_VERIFICATION.md).
5. Tagging/publishing remains the owner's action and was not performed.

## 8. Bottom line

MITNC-1.0 is the closest textual match to the owner's stated intent
(explicitly exclude Anthropic; permit OpenAI, DeepSeek, Google, Qwen, Z.ai and
other providers). MITNC-1.1 does not name Anthropic and is conduct-based.
MITNC-1.0 is source-available (not OSI/SPDX listed) with broad flow-down and
enforcement caveats that the owner/counsel should accept before publication.
**The owner approved and applied MITNC-1.0 on 2026-12-27; the repository is
now licensed under MITNC-1.0 with root `LICENSE` and matching Cargo metadata.**


