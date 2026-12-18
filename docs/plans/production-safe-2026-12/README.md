# Production-Safe Program (2026-12)

**Status:** Active
**Started:** 2026-12-08
**Owner:** maintainer (`@senolcolak`)
**Baseline:** `main` @ `1d785ddf`, v0.5.1 (program start)
**Source assessment:** `docs/plans/2026-12-08-mattermost-parity-production-readiness.md`
**Decision records:** [ADR-008](../../adr/ADR-008-revocable-identity-and-session-model.md),
[ADR-009](../../adr/ADR-009-durable-realtime-delivery-and-replay.md),
[ADR-010](../../adr/ADR-010-capability-advertisement-and-compatibility-honesty.md)


---

## Status snapshot (2026-12-18)

**Repository snapshot:** `main` @ `2df65da9` (2026-12-18), source version
`0.6.1`; latest published release `v0.6.1` (2026-12-14, signed tag `6f9ab9f3`).
`main` includes the complete automated E6 mobile light-client implementation
(#603/#604) and #605 runtime image migration, and is awaiting the `v0.6.2`
release; see the [v0.6.2 release evidence checklist](releases/v0.6.2-evidence.md).
Manual full-stack release gates tracked in
[#259](https://github.com/kubedoio/rustchat/issues/259) remain unevidenced;
post-#605 `Docker Publish` succeeded for amd64 on `2df65da9` (run
[50320859303](https://github.com/kubedoio/rustchat/actions/runs/50320859303)),
while promotion/arm64 scan confirmation and moving-alias registry evidence are
tracked separately.

| Epic | Issue | Status |
|---|---|---|
| [E1](epics/E1-honesty-and-correctness.md) | [#414](https://github.com/kubedoio/rustchat/issues/414) | **Complete** (closed 2026-12-13). P1 enforced in CI; `validate_capabilities.py --strict` passes: `600 routes, 293 overrides (233 enforced, 60 pending E1-T2)` (the 60 are `partial` routes with route-level contract tests). |
| [E2](epics/E2-identity-and-sessions.md) | [#415](https://github.com/kubedoio/rustchat/issues/415) | **In progress.** T1–T7 merged. T8 flag documented but staging enablement and P2 evidence pending. Residuals: no `user_sessions` cleanup worker, no IP capture at issuance. |
| [E3](epics/E3-durable-realtime.md) | [#416](https://github.com/kubedoio/rustchat/issues/416) | **In progress.** T1–T7 merged. P3 open pending 24h staging burn-in with `REALTIME_REPLAY_ENABLED=true`. |
| [E4](epics/E4-verification-gates.md) | [#417](https://github.com/kubedoio/rustchat/issues/417) | **Complete** (closed 2026-12-13). P5 evidence in `docs/development/ci-gates.md`. |
| [E5](epics/E5-operability-and-supply-chain.md) | [#418](https://github.com/kubedoio/rustchat/issues/418) | **Complete** (closed 2026-12-14). P6 delivered and shipped in v0.6.0. |
| [E6](epics/E6-mobile-light-client.md) | [#419](https://github.com/kubedoio/rustchat/issues/419) | **Automated implementation complete; external gates pending.** T1–T5, T7–T9 merged on `main` @ `2df65da9`, including #603 (T1c J5–J8) and #604 (T9 live CI/quarantine wiring added 8 mobile specs to the existing 5, making the live suite 13 specs total with `expectedTests=67` suite-wide, plus unread-cache/broadcast fixes); 29 `backend/tests/mobile/` contract tests are present. T6 push/deep-link code is integrated, but the manual Android/iOS checklist remains open. P4 exit evidence and E2/P2 + E3/P3 staging evidence remain pending. |
| E7 — RustChat Lite ([#572](https://github.com/kubedoio/rustchat/issues/572)) | [#572](https://github.com/kubedoio/rustchat/issues/572) | **Proposed / tracked separately.** Follow-on native Android/iOS program tracked in #572–#584; only E7-T01 docs baseline is merged, ADR-011 remains Proposed, and G0 governance/path-ownership approval is pending, so #574+ production code is blocked. Not part of the Production-safe E1–E6 milestone and does not block #419/P4 or #259. #351 remains an unplanned Feature request needing an ADR. |

---

## 1. Goal

Make RustChat safe to run as a real team's communication system, and make a
light mobile client work end-to-end against it.

This is the **Production-safe** track, not Mattermost-parity GA. Success means a
team can trust the product with real messages, real accounts and real
offboarding — not that every Mattermost feature exists.

### In scope

- No false-success API behaviour; unsupported features are advertised as such.
- Revocable sessions: logout, deactivation and password change terminate access,
  including live WebSockets.
- Durable realtime: no *silent* event loss across reconnects, restarts or node
  failures; explicit `resync_required` when replay is impossible.
- Correct notifications: push and email honour preferences, deep links resolve.
- Mobile light-client functions over the v4 surface, proven by contract tests.
- Verification and operability essentials: real E2E, required integration,
  enforced compatibility contract, signed/scanned images, traces/alerts,
  upgrade and restore evidence.

### Explicit non-goals (deferred)

SAML, LDAP, real MFA, compliance export, legal hold, plugin framework, OAuth2
apps, web video capture, call recording, i18n, full Mattermost parity,
multi-region, Kubernetes/Helm (Compose is the only supported deployment path).

These features must be **advertised as unsupported** (ADR-010), never faked.

### Scope decisions taken

| Decision | Value |
|---|---|
| Parity target | Mobile light client + existing web SPA |
| Enterprise auth | Not built in this program; remove claims |
| MFA | Not built; advertised unsupported |
| Video calls | Keep audio-only; correct the README claim |
| Deployment | Compose is the supported path; Helm/Kubernetes is **not planned** (decision 2026-12-13) |
| i18n | Later |
| Data retention | Global job only; per-team/channel deferred |

---

## 2. Definition of done

The program is complete when all of these are demonstrable, not asserted:

| Gate | Requirement | Epic |
|---|---|---|
| P1 | Every unsupported route returns 501 with the standard shape; capability manifest drives `/config/client` | E1 |
| P2 | Logout, deactivation and password change invalidate HTTP and WS access within the SLA | E2 |
| P3 | Reconnect/restart/node-failure tests show no silent loss and correct resync signalling | E3 |
| P4 | Mobile light-client journeys pass against a real backend in CI | E6 |
| P5 | Integration, compatibility contract and real E2E are merge-required | E4 |
| P6 | Images are signed and scanned; traces, alerts and dashboards exist; upgrade and restore are rehearsed | E5 |

---

## 3. Epics

| Epic | Title | Depends on | Exit gate |
|---|---|---|---|
| [E1](epics/E1-honesty-and-correctness.md) | Honesty and correctness (Phase 0) | — | P1 |
| [E2](epics/E2-identity-and-sessions.md) | Revocable identity and sessions | E1 | P2 |
| [E3](epics/E3-durable-realtime.md) | Durable realtime delivery | E1, E2 (WS revocation) | P3 |
| [E4](epics/E4-verification-gates.md) | Verification gates | E1 | P5 |
| [E5](epics/E5-operability-and-supply-chain.md) | Operability and supply chain | E1 | P6 |
| [E6](epics/E6-mobile-light-client.md) | Mobile light client | E2, E3, E4 | P4 |

E1, E4 and E5 can run in parallel. E2 follows E1's capability work. E3 follows
E2's WebSocket revocation. E6 is last because it validates the rest.

---

## 4. Contracts

Every implementation task is governed by these contracts:

| Contract | Binds |
|---|---|
| [Agent execution](contracts/agent-execution.md) | How LLM subagents work: scope, branches, tests, evidence, review |
| [Identity and sessions](contracts/identity-session.md) | Token claims, endpoints, revocation SLA, WS close semantics |
| [Realtime delivery](contracts/realtime-delivery.md) | Delivery guarantees, replay, `resync_required`, metrics, test matrix |
| [Capability manifest](contracts/capability-manifest.md) | Manifest schema, `/config/client`, 501 shape, CI checks |
| [Mobile light client](contracts/mobile-light-client.md) | Supported mobile journeys, endpoints, acceptance criteria |

If a task and a contract disagree, stop and ask. Do not silently reinterpret.

---

## 5. Execution model (LLM subagents)

All implementation is performed by LLM subagents under the
[agent execution contract](contracts/agent-execution.md). The orchestrator
(main session) owns sequencing, review and merges; subagents own one task each.

Rules, in short:

1. One task = one branch = one PR. No task spans two epics.
2. Never merge, never push to `main`, never force-push.
3. Tests are required and must actually run; record the commands and results.
4. Gated paths (`backend/src/auth/**`, `backend/src/api/v4/**`,
   `backend/src/mattermost_compat/**`, `backend/src/realtime/**`,
   `backend/migrations/**`, `docs/adr/**`, `.governance/**`) need the approvals
   listed in `.governance/agent-contracts.yml`. The orchestrator obtains them;
   a subagent must not self-approve.
5. Stop and report on ambiguity, failing tests, or scope creep.

Branch naming: `prod-safe/<epic>/<task-id>-<slug>`.
Commit format: Conventional Commits with DCO sign-off (`git commit -s`).

---

## 6. Progress tracking

GitHub milestone **Production-safe** carries one issue per epic. Task state lives
in the epic file checklists; the orchestrator updates both as work merges.

A task is done only when:

- its acceptance test exists and passes in CI;
- the contract it implements is satisfied;
- documentation affected by it is updated;
- no unrelated file changed.

---

## 7. Change log

| Date | Change |
|---|---|
| 2026-12-08 | Program created; ADR-008/009/010 accepted; E1–E6 specified |
| 2026-12-13 | E1 (#414) and E4 (#417) completed; P1 strict validation and P5 verification gates enforced |
| 2026-12-14 | E5 (#418) completed; P6 shipped in v0.6.0; v0.6.1 patch release published |
| 2026-12-15 | Status reconciled: E2/E3 await staging evidence (P2/P3), E6 pending; post-v0.6.1 revocation/authz fixes merged |
| 2026-12-16 | E6 mobile light-client implementation plan recorded (baseline `8d65a5c5`) |
| 2026-12-16 | E6 stack integrated into `main` @ `fa17c4b5` (#588); v0.6.2 release evidence checklist added; E6/E7/release status reconciled |
| 2026-12-18 | E6 automated implementation complete: #603 (T1c J5–J8 contract journeys) and #604 (T9 live CI/quarantine wiring added 8 mobile specs to the existing 5, making the live suite 13 specs total with `expectedTests=67` suite-wide, unread-cache/broadcast fixes) merged; #605 migrated runtime images to digest-pinned Debian `bookworm-slim` to fix the Alpine busybox Trivy blocker (`CVE-2026-124747`). Remaining external gates: T6 manual device checklist, E2/P2 and E3/P3 staging evidence, P4, post-#605 promotion/arm64 scan confirmation (`Docker Publish` succeeded for amd64 on `2df65da9` via run [50320859303](https://github.com/kubedoio/rustchat/actions/runs/50320859303)), #259 manual gates, and `v0.6.2` version/tag/release |
