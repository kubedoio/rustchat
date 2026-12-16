# RustChat Roadmap

This roadmap describes the direction of RustChat as a continuing, independently
developed self-hosted collaboration platform. It is a living document and will
be updated as priorities evolve.

> RustChat is under active development and moving toward a supported
> self-hosted collaboration product. It is not yet production-ready for all
> organizations.

## Current Phase — Production-safe (2026-12) and v0.6.x

**Theme**: Make RustChat safe to run as a real team's communication system and
make the production-safe gates demonstrable on the published `v0.6.1` baseline
(latest release, 2026-12-14). `main` @ `fa17c4b5` includes the integrated E6
mobile light-client stack awaiting the `v0.6.2` release. Manual full-stack
release gates tracked in
[#259](https://github.com/kubedoio/rustchat/issues/259) remain unevidenced;
moving-alias registry evidence is tracked separately.

Priorities:

- [x] **E1 — Honesty and correctness** (issue #414 closed 2026-12-13) —
      capability manifest with strict CI validation
      (`validate_capabilities.py --strict` passes), honest 501s and
      manifest-derived `/config/client`, push preference/email delivery, member
      pinning, WebSocket event mapping, posted/thread fidelity, and docs truth
      pass; P1 gate enforced in CI (#475).
- [x] **E4 — Verification gates** (issue #417 closed 2026-12-13) — required
      integration, compatibility contract and live-backend E2E checks; release
      migration matrix; backup/restore evidence; unowned ignored tests removed;
      P5 evidence recorded in `docs/development/ci-gates.md`.
- [x] **E5 — Operability and supply chain** (issue #418 closed 2026-12-14) —
      Compose image hardening, scan/sign/attest release pipeline,
      metrics/traces/alerts/SLOs, upgrade/rollback rehearsal, DB+object DR
      drill, and runbook/executable-docs checker; P6 shipped in `v0.6.0`.
- [~] **E2 — Revocable identity and sessions** (issue #415 open) — T1–T7
      merged (durable sessions, personal tokens, WebSocket revocation and
      force-close, admin/session revocation). T8's enforcement flag is
      documented, but staging enablement and P2 evidence remain pending.
      Documented residuals: no `user_sessions` cleanup worker and no IP capture
      at issuance. Post-close fixes merged for soft-delete revocation, derived
      tombstone TTL, close-before-eviction retries, v4 password-policy
      enforcement, and role/team/group/OIDC-sync revocation including
      WebSocket unsubscribe.
- [~] **E3 — Durable realtime delivery** (issue #416 open) — T1–T7 merged
      behind `REALTIME_REPLAY_ENABLED` (default `false`): replay schema,
      writer/resume, `resync_required`, compaction, fan-out scoping and
      failure-injection suite. P3 remains open pending the 24-hour staging
      burn-in with replay enabled.
- [~] **E6 — Mobile light client** (issue #419 open) — integrated into `main`
      @ `fa17c4b5` via #588: T1a harness only (J1/J2/J10), T2, T4a, T5a/b/c,
      T6 through `be009190`, T7, T8. #570 was closed as superseded by #589;
      its follow-up commits (`01e17b93`, `9b0f6a85`, `7d6f4abb`, `c475ef53`)
      are included in integration PR #593 and are not on the `fa17c4b5`
      baseline. Remaining: T1b/T1c (J3–J9 real-backend
      journeys), T3 channels/unread/presence live behavior + E2E, T4b
      mobile-resilience/reconnect E2E, T9 live CI/quarantine wiring, E2/P2 and
      E3/P3 staging evidence, and P4. `v0.6.2` is pending.
- [ ] **E7 — RustChat Lite (native Android/iOS)** (proposed, tracked separately
      in #572–#584; #573 proposed) — follow-on program separate from
      Production-safe E1–E6; does not block #419/P4 or #259.
- [~] **Repository integrity hardening** — Implement
      [ADR-006](docs/adr/ADR-006-repository-integrity-and-maintainability.md):
      P001–P005 (green-main gates, verified protection, persistence-boundary
      guard, module-growth guard, docs/repository hygiene) are merged. P006
      migration/restore evidence is wired into CI and the release gate
      (including the release DB+object restore drill); P007 (Buzz deterministic
      compatibility) remains planned and not enforced, and P008 (final
      convergence report) is not recorded.
- [ ] **Manual release validation (#259)** — clean Docker Compose install, smoke
      flow (user, team, channel, message, file, thread, reaction), OIDC/Keycloak
      login, WebSocket reconnect/resync, and backup/restore smoke remain
      unevidenced for `v0.6.1` (and pending `v0.6.2`); moving-alias registry
      evidence is checked separately.
- [x] **v0.6.x releases** — `v0.6.0` and `v0.6.1` published 2026-12-14 with
      signed tags, digest records, and SPDX SBOMs (`v0.6.1` is latest).
      `main` @ `fa17c4b5` includes the integrated E6 stack awaiting `v0.6.2`;
      see `docs/plans/production-safe-2026-12/releases/v0.6.2-evidence.md`.
- [x] **Rate limiting coverage** — File upload and search endpoints (wired: `upload_ip_rate_limit` and `websocket_ip_rate_limit` in `backend/src/api/v4/mod.rs`, `search_ip_rate_limit` in `backend/src/api/search.rs`; the Redis-backed service tests in `backend/tests/test_rate_limiting.rs` cover the limiting service — endpoint-level middleware tests are not yet present).
- [x] **Defects** — Resolve the open compliance-export and audit-dashboard
      bugs honestly (working behavior or explicitly unsupported).
      — **Resolved (2026-09-28):** compliance export is explicitly
      unsupported in the admin UI (phantom endpoint removed; the feature is
      Phase 2); the audit-dashboard JSON export was fixed (it previously
      downloaded `{}` because a Blob was passed to `JSON.stringify`, and
      its request failed with a 400 because the raw filter object —
      empty-string params and bare `yyyy-MM-dd` dates — violated the
      backend's `AuditLogQuery` deserialization contract; both defects
      are fixed via a param builder shared with the list request, with a
      wire-format regression test); and the
      dashboard is relabeled honestly as "Membership Policy Audit" since all
      of its data (summary cards, failure stats, log table) comes from the
      membership-policy audit table. The system audit log keeps its own view.

## Next — Operational Hardening and Incremental Architecture Cleanup

- [x] **Persistence-boundary guard** — Prevent new direct SQL persistence from
      accumulating in API handlers; migrate existing debt only in bounded,
      tested slices. (RI-C04 active; pilot: `backend/src/api/site.rs`.)
- [x] **Module growth control** — Add responsibility/growth baselines and
      decompose only the highest-value oversized modules. (RI-C05 active;
      pilot: `backend/src/services/posts.rs`.)
- [~] **Test coverage** — E4 made backend integration, compatibility contract
      and live-backend E2E checks merge-required; E6 mobile journey coverage is
      partially integrated (T1a J1/J2/J10) with T1b/T1c, T3, T4b and T9
      pending.
- [x] **Migration upgrade matrix** — CI proves empty→HEAD and
      latest-published-stable→HEAD convergence with readiness checks
      (`Migration Matrix` / `scripts/migration-matrix.sh`); release
      `Restore Evidence (P006)` proves the DB+object restore on the exact tag
      (passed on the `v0.6.0` release). See `docs/development/ci-gates.md`.
- [x] **Backup & restore** — Documented and tested data protection procedures.
      (Documented: docs/operations/runbook.md "Backup Procedures" and
      "Restore Procedure and Verification". Tested: the CI **Backup Restore**
      job runs `scripts/backup-restore-check.sh` on schema/script changes,
      proving a custom-format `pg_dump` restores into a fresh database with
      identical schema objects, sqlx migration bookkeeping, row counts,
      content checksums, and referential integrity. Production backup
      scheduling remains operator-side.)
- [x] **Observability** — E5 delivered RED metrics with authenticated
      `/metrics`/`/stats`, optional OTLP trace export with request/outbox
      correlation, Prometheus alert rules, a Grafana dashboard and SLO/error
      budget documentation (`docs/operations/slo.md`).
- [ ] **Search improvements** — Better indexing, filtering, and performance
      beyond the current pragmatic `ILIKE` post search.

## Integration Ecosystem

- [x] **Buzz integration phase 1 (optional outbound bridge)** — Isolated,
      opt-in connector with a durable outbox; RustChat remains authoritative and
      Buzz availability does not affect core posting
      ([ADR-005](docs/adr/ADR-005-rustchat-core-and-buzz-integration.md)).
- [ ] **Buzz compatibility verification** — Pin and test the external protocol
      contract used by RustChat without depending on Buzz internals or latest
      upstream HEAD.
- [ ] **Plugin framework** — Move beyond compatibility stubs to a working
      plugin model.
- [ ] **RustShare deepening** — Richer permission-aware knowledge sync for
      agents.
- [ ] **Mattermost API v4 parity** — Continue expanding mobile client
      compatibility coverage where it serves users.

## Later — Scaling, Compliance, and 1.0

- [ ] **Multi-team hardening** — Team isolation and cross-team features.
- [ ] **Compliance** — Working compliance export, retention policy
      enforcement, and audit completeness.
- [ ] **Federation research** — Evaluate server-to-server messaging
      protocols and interoperability options.
- [ ] **Performance at scale** — Database query optimization, caching
      strategy, distributed SFU mesh for calls.
- [ ] **1.0 stable release** — Declare production readiness with an LTS
      support policy.

## What We Are Not Planning

To set clear expectations, the following are not on the current roadmap:

- SaaS hosting by the core team (RustChat is strictly self-hosted)
- Native desktop or mobile apps (we target Mattermost mobile app
  compatibility instead)
- Commercial plugin marketplace
- Kubernetes/Helm deployment (Compose is the only supported deployment path;
  decision 2026-12-13)
- Replacing the RustChat backend, frontend, or data model with any external
  collaboration system

Mattermost compatibility remains a supported RustChat strategy unless
explicitly changed by a future ADR.

## How to Influence the Roadmap

- Open a [feature request](https://github.com/kubedoio/rustchat/issues/new/choose)
- Start a [discussion](https://github.com/kubedoio/rustchat/discussions)
- For significant architectural proposals, write an ADR and open a PR

## Completed Milestones

| Date | Milestone |
|------|-----------|
| 2026-12 | Production-safe E1/E4/E5 — capability manifest, honest compatibility surface, verification gates, operability and signed supply chain |
| 2026-12 | v0.6.0 and v0.6.1 releases — revocable sessions, feature-flagged durable replay, signed/attested images, digest records and SPDX SBOMs |
| 2026-09 | Runtime/bootstrap architecture cleanup — single AppState, supervised workers, typed runtime composition |
| 2026-09 | Buzz phase-1 external integration — optional outbound bridge with durable outbox and isolated failure semantics |
| 2026-06 | AI Agents & Ecosystem — agent runtime, RAG with pgvector, Tavily tools, analytics and feedback |
| 2026-03 | Entity Foundation Complete — API keys, rate limiting, mobile compatibility (95.1%) |
| 2026-02 | VoIP Push Notifications — Mobile call ringing for Android and iOS |
| 2026-01 | V4 API Coverage — Broad Mattermost compatibility for mobile clients |
| 2025-12 | Real-time WebSocket Layer — Redis-backed pub/sub clustering |
