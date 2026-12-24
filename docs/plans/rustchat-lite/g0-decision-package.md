# E7 G0 Maintainer Decision Package (#573)

**Date:** 2026-12-24 — **Parent / gate:** [#572](https://github.com/kubedoio/rustchat/issues/572) / [#573](https://github.com/kubedoio/rustchat/issues/573) (ADR-011) — G1: [#574](https://github.com/kubedoio/rustchat/issues/574)

> **Non-ratification:** Prepared for maintainer G0 review only. ADR-011 stays `Proposed`, tracked E6 contract unchanged; no `.governance/**`, `.github/**` or code edits here; no code started. G0 unapproved until maintainer records approval (ratification merge/commit plus comment on [#573](https://github.com/kubedoio/rustchat/issues/573), or merged ratification PR). Closes no issue or box.

Baseline: [compatibility](./compatibility-baseline.md), [threat model](./threat-model-masvs.md), [protocol](./resource-benchmark-protocol.md), [ADR-011](../../adr/ADR-011-rustchat-lite-native-client.md).

## Backend and release context since `fa17c4b5`
- Pin `fa17c4b5` (2026-12-16) stays baseline. Snapshot: 15 open issues (#419, #351, #572–#584), 0 PRs. `v0.6.2` at `9c818eb9621c9eff9f95ab01d9aaf511d9c4fecc` (tag object `eacdb714a8d7eb43e17a22288f47ca230f5a94d7`; OCI revision same commit); manual gates passed, #259 closed `completed`. Index digests: backend `sha256:65f38f58c8b2aeaa512b0d0badfe5b4dcb6c695ef500307deb215706e75a6ac1`, frontend `sha256:855fd598365a7145bc96c44527d5541c2630adb23fb260f05081f96e6c682e4c`, push-proxy `sha256:e66f1be505bcafc8f4a1189ae2c7fc104b13d25207f3cb91854e01241388f060` (cosign verified).
- #415/#416 closed `completed` with session/replay flags default `false` (burn-in on `3edbe924`, none on tag). #419/P4 devices open. #656 `ip_address` (`045f2543`) post-tag on `main`, not in images. G1 states tested backend (`v0.6.2` or later with #656); G2 needs maintainer-pinned backend and delta from `fa17c4b5` (`backend/compat/capabilities.json`, `GET /api/v4/config/client?format=old`).

## Decision 1 — ADR-011 ratification, placement and status sync (branched P1/P2)
- **P1 (recommended):** in-repo Cargo workspace `mobile/` (`mobile/core`, `mobile/ffi`, `mobile/android`, `mobile/ios`), own `Cargo.lock`, no backend crate path deps, independent of `backend/Cargo.toml`. Needs P1-only Decision 2 E6 amendment.
- **P2:** separate repo (`<external repo URL>` filled by maintainer). Cross-repo pinning harder per ADR-011.

**Scope rule:** All `mobile/**` main-repo agent contract, `AGENTS.md`/`agent-model.md`/`ownership.md` `mobile/**` scope, E6 contract diff and `/mobile/` CODEOWNERS snippets are **P1-only**. In Decision 1 apply block: `OLD:` + `NEW`/`NEW:` = **Common** (apply to both P1 and P2); `P1:`/`P1NEW` and `P2:`/`P2NEW` are placement branches — **apply Common + P1 pairs ONLY for P1, or Common + P2 pairs ONLY for P2 (never both branches)**. Label lines (`OLD`, `NEW`, `P1:`, `P2:`, `P1NEW`, `P2NEW`) are block delimiters: insert only the selected replacement text, never the label lines themselves. Apply Common in listed order (line 69 `(Proposed)` edit precedes `(Proposed)` pair so each `OLD` stays unique). README, `ROADMAP.md` and `repo-current-state.md` `OLD`s match **this branch's worktree files** (ratifier edits post-merge); others match `origin/main`. Leave ADR `:98` `(proposed)` title cosmetic (optional `(baseline)`). No self-SHA: `PR #NNN` and `YYYY-MM-DD` tokens filled pre-commit; post-merge `#573` decision comment records final merge commit SHA, option (P1/P2), G1 backend pin and device matrix (P2 also external URL).

```text
--- docs/adr/ADR-011-rustchat-lite-native-client.md
OLD: **Status:** Proposed
NEW: **Status:** Accepted
OLD: benchmarked. | Proposed |
NEW: benchmarked. | Accepted |
OLD: ### Proposed workspace and repository placement
NEW: ### Ratified workspace and repository placement
OLD
> Proposed baseline only. This ADR records a design proposal, not an approval or
> a completed prototype. Production code must not start until maintainers accept
> this ADR and update `.governance/agent-contracts.yml` plus matching ownership
> and CI policy for the new mobile paths. This proposal does not modify
> `.governance/**`.

> The existing E6 contract `docs/plans/production-safe-2026-12/contracts/mobile-light-client.md`
> states that no native app is built in this repository; it remains unchanged
> and current while ADR-011 is Proposed. Any native client support requires a
> maintainer-approved contract amendment or successor contract first.
P1NEW
> Accepted at G0 in PR #NNN on YYYY-MM-DD (maintainer fills PR/date; on #573). `mobile/` workspace and `mobile-agent` scope approved; G1 code follows #574 approval gates.
> E6 contract docs/plans/production-safe-2026-12/contracts/mobile-light-client.md amended at G0 for the in-repo placement scope.
P2NEW
> Accepted at G0 in PR #NNN on YYYY-MM-DD (maintainer fills PR/date; on #573). Native Lite lives in an external repository (URL in placement section); E6 contract in this repo is unchanged.
> Agent scope, CODEOWNERS and CI for native Lite are maintainer-defined in the external repo.
OLD
Propose an in-repository, independent Cargo workspace under `mobile/`
(`mobile/core`, `mobile/ffi`, `mobile/android`, `mobile/ios`), with its own
locked dependency files, independent of `backend/Cargo.toml`. Keep it in the
main repository for provenance, shared release/CI policy and compat review,
while avoiding any backend crate path dependency. A separate repository remains
a maintainer option but complicates cross-repo contract pinning and review.

This is a proposal only: before #574/#575 production code, maintainers must
approve the exact paths and update `.governance/agent-contracts.yml` (for
example a bounded `mobile-agent`/path scope), CODEOWNERS and CI triggers. Until
then only docs/planning and explicitly approved disposable spikes are allowed.
P1NEW
Adopted at G0: in-repository independent Cargo workspace at `mobile/` (`mobile/core`, `mobile/ffi`, `mobile/android`, `mobile/ios`) with own `Cargo.lock`, independent of `backend/Cargo.toml`, with no backend crate path dependencies.
Agent path scope, CODEOWNERS and ownership docs are updated in this G0 ratification change; mobile CI lands in G1.
Before #574 code starts, maintainer records G0 (or explicit G1 spike) approval on #573/#574.
P2NEW
Ratified at G0 in external repository at <external repo URL> (maintainer fills exact URL). That repository defines agent path scope, CODEOWNERS and CI under maintainer rules before code there.
Cross-repo pinning: external repo pins exact RustChat tag/commit and vendored/synced capability manifest hash from `backend/compat/capabilities.json`.
--- docs/adr/README.md
OLD:  - Proposed security-first messaging-only
NEW:  - Accepted security-first messaging-only
--- docs/plans/rustchat-lite/README.md
OLD: **Status:** Proposed baseline (2026-12-16) — docs/planning only
NEW: **Status:** Baseline ratified at G0 — contract/planning baseline (native code gated by #573/#574 record)
OLD: docs-only ADR-011 (Proposed)
NEW: docs-only ADR-011 (Accepted)
OLD: (Proposed)
NEW: (Accepted)
OLD: ADR-011 remains `Proposed` and G0 remains unapproved.
NEW: ADR-011 `Accepted` and G0 approved via ratification PR #NNN on YYYY-MM-DD (maintainer fills PR/date).
OLD:   validation, maintainer approvals, governance path updates, security review,
NEW:   validation, security review and
OLD
> This directory records the E7-T01 (#573) proposed baseline. No prototype,
> production code, security review, approval or qualification is claimed.
> Maintainer acceptance of ADR-011 and an explicit
> `.governance/agent-contracts.yml` path-ownership update are required before
> production code; `.governance/**` is not edited by this baseline.
NEW
> Ratified at G0 in maintainer ratification PR #NNN on YYYY-MM-DD (maintainer fills PR/date), ADR-011 `Accepted`.
> Native code remains gated by #574 scope/review; recorded on [#573](https://github.com/kubedoio/rustchat/issues/573).
> No prototype, security review or real-device qualification is claimed by G0.
OLD: it states no native app is built in this repo and remains unchanged/current while ADR-011 is Proposed
P1: amended at G0 for the in-repo placement — scopes E6/P4 to SPA/PWA and Mattermost clients; native Lite under ADR-011
P2: cross-references external native Lite repo ratified at G0; E6 contract for this repo unchanged
OLD
This proposed baseline does not amend the E6 mobile-light-client contract. A
maintainer-approved contract amendment or successor is required before any
native client is supported.
P1NEW
G0 ratification amended E6 contract for the in-repo placement; E6/P4 and #419 scope unchanged.
P2NEW
Native Lite is placed in an external repository under ADR-011; E6 contract in this repo is unchanged.
--- ROADMAP.md
OLD
      in #572–#584) — only E7-T01 docs baseline is merged; ADR-011 remains
      Proposed, and G0 governance/path-ownership approval is pending, so #574+
      production code is blocked. Follow-on program separate from
      Production-safe E1–E6; does not block #419/P4 (#259 closed 2026-12-24). #351 remains an
      unplanned Feature request needing an ADR.
      G0 decision package for maintainer review: `docs/plans/rustchat-lite/g0-decision-package.md` (unratified).
NEW
      in #572–#584) — E7-T01 baseline ratified: ADR-011 is Accepted and G0 approved via PR #NNN (YYYY-MM-DD).
      Native code needs G1 scope/review (#574) and #574+ is unstarted. Follow-on program separate from Production-safe E1–E6;
      does not block #419/P4 (#259 closed 2026-12-24). #351 remains an unplanned Feature request needing an ADR.
--- docs/repo-current-state.md
OLD: ADR-011 is still Proposed, and G0 governance/path-ownership approval is pending, so #574+ production code is blocked
NEW: ADR-011 is Accepted, and G0 approved via ratification PR #NNN (YYYY-MM-DD); G1 (#574) next with scope/review required and #574+ unstarted
OLD: G0 decision package drafted for maintainer review (unratified): `docs/plans/rustchat-lite/g0-decision-package.md`.
NEW: G0 decision package ratified via PR #NNN (see #573 approval record).
OLD: Proposed (separate)
NEW: G0 approved (G1 next)
```

## Decision 2 — E6 contract amendment (P1 only — never apply for P2)
P1 only: scopes E6/P4 on [E6 contract](../production-safe-2026-12/contracts/mobile-light-client.md) to SPA/PWA and Mattermost v4 clients and native Lite to ADR-011/`mobile/**` without redefining J1–J10 or #419. Apply only upon P1 approval (`git apply --check` and byte-exact apply verified):

```diff
--- a/docs/plans/production-safe-2026-12/contracts/mobile-light-client.md
+++ b/docs/plans/production-safe-2026-12/contracts/mobile-light-client.md
@@ -8,3 +8,4 @@

-- No native mobile application is built in this repository.
+- Native E6 client scope excludes native Lite: E6 delivers no native app;
+  native Lite under `mobile/**` follows ADR-011 only, outside E6 and #419.
 - The supported clients are (a) the existing responsive web SPA at a mobile
@@ -153,3 +154,3 @@

-- Native iOS/Android code.
+- Native iOS/Android E6 client code (native Lite `mobile/**` is ADR-011 scope).
 - Video capture, screen share on mobile, call recording.
```

## Decision 3 — Agent scope and review policy (all apply snippets P1 only)
Apply only upon G0 approval for **P1 only** inside `agents:` of `.governance/agent-contracts.yml` (never for P2):

```yaml
  - name: mobile-agent
    mode: bounded-write
    description: "Implements bounded native RustChat Lite workspace and mobile docs"
    notes: "Follow risk-tiers.yml policy tiers (human-review enforced today). Elevated and architectural PRs need maintainer sponsorship and decision notes; architectural also needs ADR and design review. Use any non-compat skill from .agents/skills/ as applicable. Gated v4 and compat paths stay prohibited"
    allowed_paths:
      - mobile/**
      - docs/decision-notes/**
    prohibited_paths:
      - .governance/**
      - backend/**
      - push-proxy/**
      - frontend/**
      - .github/**
      - docs/adr/**
    max_files_changed: 10
    max_lines_changed: 300
    requires_tests: true
    requires_human_review: true
```

Insert **only this data row (P1 only)** into existing `AI Agent Boundaries` table in `AGENTS.md` (no header/separator; after `compat-agent` row):

```markdown
| `mobile-agent` | `mobile/**`, `docs/decision-notes/**` (human review required; decision notes + index) | `backend/**` (incl. v4/compat — compat flow only), `push-proxy/**`, `frontend/**`, `.governance/**`, `.github/**`, `docs/adr/**`; `elevated`/`architectural` need maintainer sponsorship (human-review policy today) |
```

Apply verbatim edits below for **P1 only** in order. **`AGENTS.md` Project Overview tree entry and Build/Test mobile commands are added in PR-G1b (the G1 PR adding mobile CI), NOT in G0 and NOT in PR-G1a** (PR-G1a creates `mobile/Cargo.toml` and `mobile/Cargo.lock` only). `agent-model.md` `### mobile-agent` block inserts after `### frontend-agent` block (line 47 anchor); matrix rule: between header and last-row pairs replace trailing `' |'` with `' | ❌ |'` on the 11 middle rows. Area Map rows (`mobile/**` and `docs/decision-notes/`) are P1-only — `docs/decision-notes/` needed because P1 `mobile-agent` writes PR notes there; both default `standard` path tier with substance elevation to elevated/architectural per `risk-tiers.yml` (`mobile/**` and `docs/decision-notes/` are not in `protected-paths.yml`).

```text
SCOPE: P1_ONLY (all OLD/NEW pairs below apply to P1 only, never P2)
--- AGENTS.md
OLD: - runtime area: `backend`, `push-proxy`, `frontend`, or offline compatibility tooling;
NEW: - runtime area: `backend`, `push-proxy`, `frontend`, `mobile` (native Lite workspace once created), or offline compatibility tooling;
--- docs/development/agent-model.md
OLD: Three agents are defined for rustchat:
NEW: Four agents are defined for rustchat:
OLD
| `compat-agent` | read-only | Performs Mattermost compatibility analysis, produces design artifacts |
NEW
| `compat-agent` | read-only | Performs Mattermost compatibility analysis, produces design artifacts |
| `mobile-agent` | bounded-write | Implements bounded native RustChat Lite workspace and mobile docs |
OLD
**Tests:** Not required (explicitly set to `false` in contract).
NEW
**Tests:** Not required (explicitly set to `false` in contract).

### mobile-agent

**Allowed paths:** `mobile/**`, `docs/decision-notes/**` (decision notes and Index)
**Prohibited:** `backend/**` (incl. v4/compat), `push-proxy/**`, `frontend/**`, `.governance/**`, `.github/**`, `docs/adr/**`
**Limits:** policy bound ≤10 files / ≤300 lines (human-review enforced today). Tests required (`true`). Human review required (`true`).
**Tier / skills:** per `risk-tiers.yml` (sponsorship and note on elevated; plus ADR/design review on architectural). Any non-compat skill as applicable.
OLD: For compat-agent: only the 4 compat skills apply. For backend-agent and frontend-agent: any non-compat skill.
NEW: For compat-agent: only the 4 compat skills apply. For backend-agent, frontend-agent and mobile-agent: any non-compat skill.
OLD
| Area | backend-agent | frontend-agent | compat-agent |
|---|---|---|---|
NEW
| Area | backend-agent | frontend-agent | compat-agent | mobile-agent |
|---|---|---|---|---|
OLD
| `docs/superpowers/plans/` | ❌ | ❌ | ✅ write |
NEW
| `docs/superpowers/plans/` | ❌ | ❌ | ✅ write | ❌ |
| `mobile/` | ❌ | ❌ | ❌ | ✅ write |
| `docs/decision-notes/` | ❌ | ❌ | ❌ | ✅ write |
--- docs/development/ownership.md
OLD
| `frontend/**` | `@senolcolak` | `frontend-agent` | standard |
NEW
| `frontend/**` | `@senolcolak` | `frontend-agent` | standard |
| `mobile/**` | `@senolcolak` + `@zoorpha` | `mobile-agent` | standard |
| `docs/decision-notes/` | `@senolcolak` + `@zoorpha` | `mobile-agent` (own PR notes; others per scope) | standard |
OLD
| `compat-agent` | Read compat surface; write only configured analysis-output paths | All production code paths |
NEW
| `compat-agent` | Read compat surface; write only configured analysis-output paths | All production code paths |
| `mobile-agent` | `mobile/`, `docs/decision-notes/` (notes + index) | `backend/` (incl. v4/compat), `push-proxy/`, `frontend/`, `.governance/`, `.github/`, `docs/adr/` |
```
- Policy vs mechanical gates: `agent-contracts.yml` scopes and `max_files_changed`/`max_lines_changed` (policy bound: human-review enforced today), `risk-tiers.yml` caps/sponsorship/`decision_note_required`/`adr_required`, `protected-paths.yml` auto-elevation and `pr-size-limits.yml` caps are **policy conventions enforced via human review today** (Approach C CI enforcement deferred: `docs/development/operating-model.md` lines 27, 52). Mechanically enforced today: branch protection (1 approving review + CODEOWNERS `require_code_owner_reviews`, `scripts/verify-protection.sh` lines 54–62) and `.github/workflows/dco.yml` (`Signed-off-by`).
- Tier policy: `elevated` policy caps 10 files/300 lines (`mobile/**` not in `docs/**` 600 exception) + sponsorship/senior review/tests/note. `architectural` has `hard_limits: false` (`pr-size-limits.yml` no hard policy line cap; human judgment, never self-label to dodge caps) + sponsorship, independent/senior review, tests, note, ADR, design review (`second_independent_review` `required_when_available: false`).
- Decision notes (P1 agent scope note): `docs/decision-notes/YYYY-MM-DD-<slug>.md` (`**Date:**`, `**PR:** #NNN`, `**Risk tier:**`, `## What was decided` 2–4 sentences, `## Why` 2–4 sentences) plus `README.md` `## Index` entry plus PR template section `## Decision note (required for elevated and architectural changes)` with 3–5 line summary + link to note file. Fill real `**PR:**` once PR exists (amend/update, as #654/#656). Stricter `risk-tiers.yml` over README ADR exemption.

## Decision 4 — Ownership, CI and branch protection
CODEOWNERS snippet below is **P1 only** (apply by maintainer only for P1):

```text
SCOPE: P1_ONLY
Insert after `/frontend/                       @senolcolak @zoorpha` (under `# Frontend (Vue 3 SPA)`):
# Mobile native client (ADR-011, once ratified)
/mobile/                       @senolcolak @zoorpha
```
- `/mobile/` after `# Frontend` works via last-match-wins (`*` first); CODEOWNERS review mechanically enforced (`require_code_owner_reviews: true` per `scripts/verify-protection.sh`).
- CI proposal (NOT in G0 ratification, NOT implemented here): `.github/workflows/mobile-ci.yml` added by maintainer or explicit `.github/**` PR in PR-G1b (the G1 PR adding mobile CI). Linux (`ubuntu-latest`, pinned SDK/NDK, `aarch64-linux-android`): `cargo fmt --check`, `clippy`, `test --locked`, `cargo-deny`/SBOM, UniFFI reproducibility, `assembleRelease`/AAB + lint/unit tests. iOS `macos-latest` (runner approval needed): simulator/release builds. Required branch-protection checks added by admin only after G1 CI green.
- Policy vs mechanical enforcement for Decision 4 items: CODEOWNERS presence itself is policy configuration whose review effect is mechanically enforced by branch protection; workflow triggers/path scopes in agent contracts are human-review policy until Approach C lands.

### P2 note — what G0 changes in this main repo (P2 only)
- **P2 main-repo ratification edits only 5 files** (Decision 1 Common + P2 pairs only, never P1 pairs): ADR-011, `docs/adr/README.md`, lite README, `ROADMAP.md`, `docs/repo-current-state.md` (full backticked list in step 1 below), plus maintainer decision comment on `#573` recording external repo URL `<external repo URL>`, ratification PR/date and merge SHA.
- Under P2 there is **no** main-repo `mobile/**` agent scope, **no** `/mobile/` CODEOWNERS entry and **no** E6 amendment (skip Decisions 2 and 3 apply snippets and CODEOWNERS block entirely). Agent path/review governance and CODEOWNERS for native Lite live in the external repository, defined by maintainer there before code.
- Cross-repo work touching this repo's `backend/compat/**` or v4 routes still follows existing `backend-agent`/`compat-agent` scopes and compat co-approval in this repo; Decision 1 `ROADMAP.md` and `repo-current-state.md` Common `NEW` text is placement-neutral (no `mobile/` path or `Decision 2` reference).

## Hardware, runner and credentials prerequisites for G1 (#574)
| Deliverable | Environment today (this host / repo) | Gap and maintainer/operator action |
|---|---|---|
| `mobile/core` + `mobile/ffi` tests/UniFFI | Linux `cargo`/`rustc` via rustup for host (`x86_64-unknown-linux-gnu`) | Android cross-compile needs NDK + `aarch64-linux-android` target (not installed) |
| Android shell / AAB | `ANDROID_HOME`/`ANDROID_SDK_ROOT` unset; no `adb`/`sdkmanager`/`gradle`/`bundletool` | Pinned SDK/NDK + `bundletool` on approved host or GitHub Linux runner |
| iOS shell / archive | Linux only; no `swift`/`xcodebuild`; no `macos-*` workflows | macOS + Xcode (`macos-*` approval or Mac host); Apple Developer signing for device install |
| Device smoke/budgets | No physical devices attached | Budget + minimum-OS devices, `bundletool`/`adb`, `devicectl`/`xctrace` |
| iOS thinned size | Unreadable from IPA | record App Store Connect/TestFlight thinned size when available (human-held Apple credentials); otherwise report IPA size + installed .app size and mark thinned size unmeasured, reporting the gap explicitly |
| Backend / push smoke | Isolated disposable deployment only | Disposable credentials never committed; push creds operator-held |

Matrix ([protocol](./resource-benchmark-protocol.md); maintainers confirm devices before #574):
- Budget: Pixel 6a (Android 14 API 34, `arm64-v8a`) and iPhone SE 3rd gen (iOS 17, arm64); minimum-OS: Pixel 4a (API 29) and iPhone 8 (iOS 16); secondary Pixel 8/iPhone 15.
- Budgets: `bundletool get-size total` ≤ 10 MB; iOS thinned ≤ 15 MB (IPA separate, never equate); memory ≤ 100 MB (PSS/footprint); p95 cold start ≤ 1.5 s (20 runs via `LITE_COLD_START_BEGIN`/`LITE_FIRST_INTERACTIVE`); zero polling. Unmeasured thinned -> IPA + `.app` + unmeasured + explicit gap (never pass from IPA); budget-number exception needs maintainer ADR (separate). Simulators never substitute.

## Recommended bounded G1 (#574) sequence once G0 approved
Gate: #574 body allows spike after scope approval pre-ratification and ADR-011 allows approved disposable spikes, but `senolcolak`'s 2026-12-17 comment on #574 says "Not started — blocked on E7 G0 (#573) maintainer approval". **G0 maintainer approval (or explicit G1 spike scope approval on #573/#574)** gates #574 start (for P2 also external repo governance/scope defined there).

1. **G0 ratification (maintainer, no workflow or code edits):**
   - **P1 (11 files — apply Decision 1 Common + P1 pairs, plus P1-only Decisions 2–4 apply blocks):** `docs/adr/ADR-011-rustchat-lite-native-client.md`, `docs/adr/README.md`, `docs/plans/rustchat-lite/README.md`, `docs/plans/production-safe-2026-12/contracts/mobile-light-client.md` (P1 only), `.governance/agent-contracts.yml` (P1 only), `AGENTS.md`, `docs/development/agent-model.md` (P1 only), `docs/development/ownership.md` (P1 only), `.github/CODEOWNERS` (P1 only), `ROADMAP.md`, `docs/repo-current-state.md`. Includes `architectural` protected paths (sponsorship/review/decision note apply).
   - **P2 (5 files — apply Decision 1 Common + P2 pairs only):** `docs/adr/ADR-011-rustchat-lite-native-client.md`, `docs/adr/README.md`, `docs/plans/rustchat-lite/README.md`, `ROADMAP.md`, `docs/repo-current-state.md`, plus `#573` decision comment with external URL, PR/date and merge SHA. ADR-011/README also `architectural` paths (`docs/adr/**`).
2. **PR-G1a (`mobile/core` + `mobile/ffi`):** creates workspace manifest `mobile/Cargo.toml` and lockfile `mobile/Cargo.lock` (independent workspace), minimal Rust lib, UniFFI bindings and unit tests vs pinned disposable v4 backend (P1 in-repo `mobile/`; P2 in external repo with adjusted scope). Linux-verifiable; honest tier (`architectural` if protocol/FFI).
3. **PR-G1b (`mobile/android` + mobile CI in PR-G1b):** Compose shell + Linux CI release builds; PR-G1b is **the G1 PR adding mobile CI** (`mobile-ci.yml` Android jobs) and adds `AGENTS.md` Project Overview tree entry and Build/Test mobile commands now `mobile/` exists (P1; P2 external repo equivalent). SDK/NDK needed; emulators smoke only.
4. **PR-G1c (`mobile/ios` + macOS CI):** SwiftUI shell + macOS job in mobile CI on `macos-latest` after runner approval; device install needs Apple signing.
5. **G1 devices:** Pixel 6a/iPhone SE 3 (+ min-OS) run `/users/me` + WS and budgets on disposable backend; platform HTTPS/WSS vs Rust transport comparison (TLS validation, enterprise CA, cancellation, lifecycle, FFI ownership) feeds ADR deltas. #574 open until all 4 boxes evidenced.

## Verification of this package
- P1 and P2 separate simulations on fresh copies each: every applied OLD matched exactly once at its step; P1 ran Common plus P1 branches plus P1-only Dec3 pairs, P2 ran Common plus P2 branches only; all simulated tables had uniform pipe counts including simulated AGENTS.md table.
- P1 simulated ADR: Propose, A-separate-repo option and This-is-a-proposal-only text gone under Ratified heading, E6 referenced by real contract path with no Decision 2 label, exact G0 truth sentence present. P2 simulated ADR: external repo URL plus cross-repo manifest hash pinning and E6 contract unchanged text; P2 never touched P1-only Dec3 files, E6 diff or /mobile/ CODEOWNERS.
- OLD sources verified: README (lite), ROADMAP.md and docs/repo-current-state.md OLDs match branch worktree files; all other simulated target files byte-identical to origin/main pre-edit. YAML snippet parsed (10 keys subset of backend-agent 11, non-compat skill note included, 4 unique agents after merge, 0 overlaps); E6 diff passed git apply --check and byte-exact apply; AGENTS block is single data row only.
- Repo checks PASS: check-internal-links.mjs (108 files), check-hygiene.mjs, check-config-drift.mjs (94 files), check-runbook.mjs (11 checks), test-check-runbook.mjs (46/46), check_module_size.py (RI-C05 tripwire PASS) and git diff --check.
- VitePress build (vitepress build ., v1.6.4) exited 0 in 17.12s via temporary symlinked docs/node_modules (symlink and .vitepress/dist removed, main binary intact; plans/** is srcExcluded). Custom Python check on all 4 files: 39 links valid, uniform pipes, balanced backticks, no markdown link to plans/ in repo-current-state.md. Total diff < 285 lines across 4 docs files; ADR-011 stays Proposed and G0 unapproved here — maintainer-only apply.
