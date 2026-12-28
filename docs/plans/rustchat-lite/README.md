# RustChat Lite Plan

**Status:** Baseline ratified at G0 — contract/planning baseline (native code gated by #574 scope/review and #573 record)
**Backend baseline:** `fa17c4b5` (2026-12-16)
**Parent:** [#572](https://github.com/kubedoio/rustchat/issues/572)
**Architecture:** [ADR-011](../../adr/ADR-011-rustchat-lite-native-client.md)
(Accepted)

> Ratified at G0 with ADR-011 `Accepted` in maintainer ratification PR #660 on 2026-12-25.
> Native code remains gated by #574 scope/review; recorded on [#573](https://github.com/kubedoio/rustchat/issues/573).
> No prototype, security review or real-device qualification is claimed by G0.

## Scope and boundaries

RustChat Lite is a proposed security-first, messaging-only native Android/iOS
client for self-hosted RustChat. It is a separate follow-on program from
Production-safe E1–E6 and does not redefine #419/P4. First release reuses the v4
REST/WebSocket surface, capability manifest, ADR-008 revocation, ADR-009 replay
contract and existing push proxy. It excludes WebView/HTML/JS engines,
analytics, plugins, remote code updates, E2EE claims, persistent message
history/outbox, unnecessary permissions, permanent background polling, and
audio/video voice (post-Lite separate ADR/build profile, #584).

## Baseline documents

| Document | Purpose |
|---|---|
| [Product design (proposed)](./product-design.md) | Proposed native mobile product shape, UX, trust boundaries, scope by phase and design acceptance criteria; supplements ADR-011 and ratifies no architecture/API/push change |
| [Proposed native push contract](./push-notification-contract.md) | Proposed versioned native notification payload/privacy contract for #580/#581; preserves existing E6/Mattermost push behavior and claims no current implementation |
| [Compatibility baseline](./compatibility-baseline.md) | Pinned backend revision, J1–J10 route/event matrix, supported/partial/unsupported status, E6 gaps |
| [Threat model and MASVS mapping](./threat-model-masvs.md) | Assets, trust boundaries, attackers, controls, residual risks and no-E2EE disclosure |
| [Resource benchmark protocol](./resource-benchmark-protocol.md) | Named devices, measurement commands, provisional budgets, exception ADR process, no-polling verification |
| [Mobile light-client contract](../production-safe-2026-12/contracts/mobile-light-client.md) | Existing J1–J10 acceptance contract reused as the compatibility reference; amended at G0 for the in-repo placement — scopes E6/P4 to SPA/PWA and Mattermost clients; native Lite under ADR-011 |
| [G0 decision package](./g0-decision-package.md) | Proposes maintainer G0 review items (ADR-011 placement/ratification, E6 contract amendment, agent scope/review policy, CODEOWNERS/CI, G1 prerequisites); maintainer review items only — ratifies nothing itself |
| [Production-safe program](../production-safe-2026-12/README.md) | E1–E6/P1–P6 dependency context |

G0 ratification amended E6 contract for the in-repo placement; E6/P4 and #419 scope unchanged.

## Issue map and phase gates

| Gate | Issues | Deliverable | Exit condition |
|---|---|---|---|
| G0 | #573 (this baseline) | ADR-011, compatibility baseline, threat model/MASVS, benchmark protocol | Maintainer review of ADR and path ownership before production code |
| G1 | #574 | Dual-platform disposable prototype and benchmark | Release builds, real-device smoke, transport comparison, measured budgets/deltas |
| G2 | #575–#578 | Shared Rust core/UniFFI, native auth/storage/revocation, channels/DMs, realtime sync/dedupe | Messaging vertical slice on a pinned supported backend; fixtures/fuzz/ABI tests |
| G3 | #579–#581 | Threads/search/interactions/bounded attachments; push contract; FCM/APNs cold-start routing | Supported routes only; privacy-safe push and attachment handling |
| G4 | #582 | Mobile CI supply chain, security hardening, independent review | SBOM, dependency review, no unresolved applicable high/critical findings |
| G5 | #583 | Real-device qualification and messaging-only beta | Budgets met or exception ADR approved; install/rollback/upgrade guidance; honest compatibility matrix |
| Post-Lite | #584 | Optional native audio-only voice | Separate ADR and build profile; not a Lite exit gate |

## Dependencies and required evidence

- #573 baseline analysis was read-only; G0 ratification amends the E6 contract
  boundary wording without changing E6/P4 scope or marking P4 passed.
- #574 is an explicitly approved feasibility spike only; prototype credentials
  must be disposable and never committed.
- Production qualification requires applicable Production-safe P2 (revocable
  sessions), P3 (durable realtime/burn-in) and P4 (mobile journeys) evidence on
  a supported backend revision. At `fa17c4b5`, P2/P3 staging evidence and P4
  remain open; E6 gaps are recorded in the compatibility baseline.
- Every implementation issue follows AGENTS.md, DCO sign-off, required CI,
  human review, compat co-approval for gated v4/compat paths and no agent
  self-approval. One bounded task/PR; split when size limits require.

## Current status

- Completed for T01: docs-only ADR-011 (Accepted), this index, compatibility
  baseline, threat model/MASVS mapping and benchmark protocol.
- G0 decision package prepared for maintainer review ([g0-decision-package.md](./g0-decision-package.md)); ADR-011 `Accepted` and G0 approved via ratification PR #660 on 2026-12-25.
- Proposed for maintainer review: [product design](./product-design.md) and
  [ADR-012 native push notification contract](../../adr/ADR-012-native-mobile-push-notification-contract.md)
  plus its [proposed contract](./push-notification-contract.md); these do not
  ratify architecture/API/push changes or close G1+ gates.
- Not started/not claimed: #574 prototype and measurements (beyond merged
  disposable G1a–G1c shells, startup-marker tooling and the test-only Android
  transport probe), #575+ code, budgets validation, security review and
  real-device qualification.
