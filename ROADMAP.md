# RustChat Roadmap

This roadmap describes the direction of RustChat as a continuing, independently
developed self-hosted collaboration platform. It is a living document and will
be updated as priorities evolve.

> RustChat is under active development and moving toward a supported
> self-hosted collaboration product. It is not yet production-ready for all
> organizations.

## Current Phase — Production-safe (2026-12) and v0.6.x

**Theme**: Make RustChat safe to run as a real team's communication system on the published `v0.6.2` baseline
(latest release, 2026-12-24, commit `9c818eb9`, [release evidence](docs/plans/production-safe-2026-12/releases/v0.6.2-evidence.md)). `v0.6.2`
shipped multi-arch images, digest record, SPDX SBOMs, P006 restore pass and cosign-signed images; #415/#416 closed with flag defaults off.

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
- [x] **E2 — Revocable identity and sessions** (issue #415 closed 2026-12-24) — T1–T8 and revocation hardening merged; two-node P2 verified on post-#650 images.
      `AUTH_SESSION_ENFORCEMENT` default stays `false` ([closeout](https://github.com/kubedoio/rustchat/issues/415#issuecomment-8036693589)).
      Residuals: no `user_sessions` cleanup worker; `user_sessions.ip_address` login fix merged on `main` after tag commit `9c818eb9` (#656, merge `045f2543`), NOT in `v0.6.2` images.
      Post-close revocation hardening (soft-delete, derived tombstone TTL, close-before-eviction retries, v4 password policy, role/team/group/OIDC sync) merged.
- [x] **E3 — Durable realtime delivery** (issue #416 closed 2026-12-24) — T1–T7 and singleton worker locks merged behind
      `REALTIME_REPLAY_ENABLED` (default `false`). P3 closed per maintainer disposition ([closeout](https://github.com/kubedoio/rustchat/issues/416#issuecomment-8036692673))
      on `1a68fcd8`/`a39b99e8` evidence and accepted 12h burn-in on pre-#650 `3edbe924`; no 12h burn-in ran on release image.
- [~] **E6 — Mobile light client** (issue #419 open) — automated implementation
      complete on `main` @ `2df65da9`: T1–T5, T7–T9 merged, including #603
      (T1c J5–J8 contract journeys) and #604 (T9 live CI/quarantine wiring
      added 8 mobile specs to the existing 5, making the live suite 13 specs
      total with `expectedTests=67` suite-wide, plus unread-cache/broadcast
      fixes). 29 `backend/tests/mobile/` contract tests are present and the
      live E2E suite has 67 tests wired. T6 push/deep-link code is integrated,
      but the real Android/iOS manual checklist remains open. Remaining
      external gates: P4 exit evidence and physical Android/iOS T6 device checklist (#419).
- [ ] **E7 — RustChat Lite (native Android/iOS)** (proposed, tracked separately
      in #572–#584) — only E7-T01 docs baseline is merged; ADR-011 remains
      Proposed, and G0 governance/path-ownership approval is pending, so #574+
      production code is blocked. Follow-on program separate from
      Production-safe E1–E6; does not block #419/P4 (#259 closed 2026-12-24). #351 remains an
      unplanned Feature request needing an ADR.
      G0 decision package for maintainer review: `docs/plans/rustchat-lite/g0-decision-package.md` (unratified).
- [~] **Repository integrity hardening** — Implement
      [ADR-006](docs/adr/ADR-006-repository-integrity-and-maintainability.md):
      P001–P005 (green-main gates, verified protection, persistence-boundary
      guard, module-growth guard, docs/repository hygiene) are merged. P006
      migration/restore evidence is wired into CI and the release gate
      (including the release DB+object restore drill); P007 (Buzz deterministic
      compatibility) remains planned and not enforced, and P008 (final
      convergence report) is not recorded.
- [ ] **Manual release validation (#259)** — manual clean-release-image suite executed on published `v0.6.2` images on 2026-12-24 (P006 restore also passed on tag);
      report at `docs/plans/production-safe-2026-12/releases/v0.6.2-manual-gates-evidence.md`. Positive private-HTTP Keycloak login ran in non-production mode with `oidc_allow_private_endpoints=true`
      (production SSRF/override guards verified), and default `REALTIME_REPLAY_ENABLED=false` WS reload semantics matched Known limitations;
      #259 remains open for maintainer closeout/acceptance of these caveats.
- [x] **v0.6.x releases** — `v0.6.0` and `v0.6.1` published 2026-12-14 with signed tags;
      `v0.6.2` published 2026-12-24 (**latest**, commit `9c818eb9`; multi-arch images, digest record, SPDX SBOMs, cosign-signed images; annotated tag object `eacdb714` for `v0.6.2` is unsigned — [disclosure](https://github.com/kubedoio/rustchat/issues/259#issuecomment-8036720354)).
      See [v0.6.2 evidence](docs/plans/production-safe-2026-12/releases/v0.6.2-evidence.md).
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
      and live-backend E2E checks merge-required; E6 automated mobile coverage
      is complete and merged (E6 automated work via #603/#604; 29 contract
      tests present; live E2E suite at 67 tests total wired via #604), with
      external manual P4/device gates remaining.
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
| 2026-12-24 | v0.6.2 release — multi-arch images, digest record, SPDX SBOMs, release-tag P006 restore pass and cosign-signed images; E2 (#415) and E3 (#416) closed |
| 2026-09 | Runtime/bootstrap architecture cleanup — single AppState, supervised workers, typed runtime composition |
| 2026-09 | Buzz phase-1 external integration — optional outbound bridge with durable outbox and isolated failure semantics |
| 2026-06 | AI Agents & Ecosystem — agent runtime, RAG with pgvector, Tavily tools, analytics and feedback |
| 2026-03 | Entity Foundation Complete — API keys, rate limiting, mobile compatibility (95.1%) |
| 2026-02 | VoIP Push Notifications — Mobile call ringing for Android and iOS |
| 2026-01 | V4 API Coverage — Broad Mattermost compatibility for mobile clients |
| 2025-12 | Real-time WebSocket Layer — Redis-backed pub/sub clustering |
