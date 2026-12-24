# RustChat Lite Plan

**Status:** Proposed baseline (2026-12-16) — docs/planning only
**Backend baseline:** `fa17c4b5` (2026-12-16)
**Parent:** [#572](https://github.com/kubedoio/rustchat/issues/572)
**Architecture:** [ADR-011](../../adr/ADR-011-rustchat-lite-native-client.md)
(Proposed)

> This directory records the E7-T01 (#573) proposed baseline. No prototype,
> production code, security review, approval or qualification is claimed.
> Maintainer acceptance of ADR-011 and an explicit
> `.governance/agent-contracts.yml` path-ownership update are required before
> production code; `.governance/**` is not edited by this baseline.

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
| [Compatibility baseline](./compatibility-baseline.md) | Pinned backend revision, J1–J10 route/event matrix, supported/partial/unsupported status, E6 gaps |
| [Threat model and MASVS mapping](./threat-model-masvs.md) | Assets, trust boundaries, attackers, controls, residual risks and no-E2EE disclosure |
| [Resource benchmark protocol](./resource-benchmark-protocol.md) | Named devices, measurement commands, provisional budgets, exception ADR process, no-polling verification |
| [Mobile light-client contract](../production-safe-2026-12/contracts/mobile-light-client.md) | Existing J1–J10 acceptance contract reused as the compatibility reference; it states no native app is built in this repo and remains unchanged/current while ADR-011 is Proposed |
| [G0 decision package](./g0-decision-package.md) | Proposes maintainer G0 review items (ADR-011 placement/ratification, E6 contract amendment, agent scope/review policy, CODEOWNERS/CI, G1 prerequisites); maintainer review items only — ratifies nothing itself |
| [Production-safe program](../production-safe-2026-12/README.md) | E1–E6/P1–P6 dependency context |

This proposed baseline does not amend the E6 mobile-light-client contract. A
maintainer-approved contract amendment or successor is required before any
native client is supported.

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

- #573 is read-only analysis/planning; it does not change E6 scope or mark P4
  passed.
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

- Completed for T01: docs-only ADR-011 (Proposed), this index, compatibility
  baseline, threat model/MASVS mapping and benchmark protocol.
- G0 decision package prepared for maintainer review ([g0-decision-package.md](./g0-decision-package.md)); ADR-011 remains `Proposed` and G0 remains unapproved.
- Not started/not claimed: #574 prototype and measurements, #575+ code, budgets
  validation, maintainer approvals, governance path updates, security review,
  real-device qualification.
