# Epic E1 — Honesty and Correctness (Phase 0)

**Goal:** remove false-success behaviour, fix the highest-impact user-visible
bugs, and make the capability surface machine-checkable.
**Depends on:** none.
**Exit gate:** P1 — every unsupported route returns 501; `/config/client` is
derived; fixed bugs have regression tests.
**Target:** 3 weeks.

## Tasks

### E1-T1a — Capability manifest core
- **Contract:** [capability-manifest](../contracts/capability-manifest.md), ADR-010.
- **Scope:** `backend/compat/capabilities.json` (features only),
  `backend/src/mattermost_compat/capabilities.rs` (new or existing module),
  `backend/src/api/v4/config_client.rs`, `backend/src/mattermost_compat/mod.rs`.
- **Deliverable:** embedded manifest with feature statuses; `/config/client`
  derives every feature boolean; `MM_VERSION` reads `mm_compat_version`.
- **Tests:** manifest parses; each feature maps to the expected config field;
  unsupported features are `"false"`; version consistency test.
- **Risk:** elevated (v4 + compat). Approvals: compat co-approval.
- **Size:** ~5 files / 250 lines + data.

### E1-T1b1 — Route inventory and CI validator
- **Contract:** capability-manifest §2, §6 (checks 1–3, 5, 7).
- **Scope:** `backend/compat/capabilities.json` (route overrides),
  `tools/mm-compat/validate_capabilities.py` (new),
  `.github/workflows/compat.yml`, `backend/compat/README.md`.
- **Deliverable:** static route inventory of `backend/src/api/v4/**`;
  stub scan (`stub_not_implemented`, `status_ok` no-ops, 501 literals,
  `stubs::unsupported`); every detected non-implemented route listed in
  `route_overrides`; CI fails on schema/override/version/config drift.
- **Tests:** deliberate-drift fixtures for each failure mode.
- **Risk:** elevated (compat tooling). Depends on T1a; stacks with T2.
- **Size:** ≤300 code lines plus the override data.

### E1-T1b2 — Contract-test and docs sync
- **Contract:** capability-manifest §6 (checks 4, 6), §7.
- **Scope:** `.github/workflows/compat.yml`,
  `docs/reference/compatibility-matrix.md`, `docs/compatibility-scope.md`,
  generator/check script.
- **Deliverable:** every `supported` feature's named contract test must exist
  and pass in CI; compatibility matrix and scope doc are generated from the
  manifest (or checked against it); no hand-typed coverage numbers.
- **Tests:** deliberately deleting a named test fails CI; docs drift fails CI.
- **Risk:** elevated (compat + docs). Depends on T1b1.
- **Size:** ≤600 docs lines.

### E1-T2 — Convert success-shaped no-ops to 501
- **Contract:** capability-manifest §2, §5.
- **Split:** conversion is staged because the v4 surface is large.
  - **E1-T2a:** `backend/src/api/v4/users/sessions.rs`,
    `backend/src/api/v4/users/tokens.rs`, `backend/src/api/v4/posts.rs`
    (acknowledgement).
  - **E1-T2b:** every remaining route flagged by the T1b1 stub scan, including
    the non-empty fake-JSON handlers (SAML certificate status, cluster status,
    remote-cluster invites, compliance, data retention, license, OAuth app
    delete, system redirect, IP filtering).
- **Deliverable:** no handler returns 200/empty for unimplemented behaviour;
  `validate_capabilities.py --strict` passes (no `enforced: false` overrides).
- **Tests:** one test per converted route asserting 501 + exact body + header.
- **Risk:** elevated. Depends on T1b1.
- **Note:** E2 later replaces the session/token 501s with real implementations.

### E1-T3 — Derive `/config/client` and `MM_VERSION`
- **Contract:** capability-manifest §3, §4.
- **Scope:** `backend/src/api/v4/config_client.rs`, `backend/src/mattermost_compat/mod.rs`.
- **Deliverable:** no hardcoded capability booleans; version from manifest.
- **Tests:** every feature flag asserted against the manifest.
- **Risk:** elevated.

### E1-T4 — Fix push `post_id` encoding
- **Contract:** mobile-light-client J7.
- **Scope:** `backend/src/services/push_notifications.rs`.
- **Deliverable:** `post_id` uses the same Mattermost encoding as `channel_id`.
- **Tests:** unit test on payload encoding; deep-link integration test in E6.
- **Risk:** standard.

### E1-T5a — Push notification preferences
- **Contract:** mobile-light-client J7.
- **Scope:** `backend/src/services/posts/posting.rs`, the channel/user
  repository methods it calls (no behaviour change elsewhere).
- **Deliverable:** push recipient selection honours channel-member `push` level
  (`default|all|mention|none`) with user-level `notify_props.push` as fallback:
  DM → notify unless `none`; mention → notify for `all|mention`; ordinary
  message → notify only for `all`; muted channel (`none`) never pushes; sender
  always excluded. No N+1 queries.
- **Tests:** preference matrix (DM, mention, all, none/muted); sender excluded.
- **Risk:** elevated (notification semantics).

### E1-T5b — Notification email delivery
- **Contract:** mobile-light-client J7.
- **Scope:** `backend/src/services/posts/posting.rs`, email enqueue path,
  `backend/migrations/` (mention template), `backend/src/services/email_service.rs`
  (read-only reuse).
- **Deliverable:** eligible recipients get an email enqueued via the existing
  workflow system (`offline_messages` for ordinary messages,
  `mention_notifications` for mentions) respecting `notify_props.email`; a
  mention template family/version exists; throttling and sender exclusion
  apply; failures are logged, never fail the post write.
- **Tests:** email outbox row created for eligible recipient; not created for
  opted-out/self; workflow-disabled path no-ops.
- **Risk:** elevated (migration + email semantics). Migration needs human review.
- **Size:** migration ≤150 lines.

### E1-T6 — Member pin/unpin
- **Contract:** mobile-light-client J4.
- **Scope:** `backend/src/api/posts.rs` (v1 pin guards).
- **Deliverable:** any channel member may pin/unpin; non-members still 403.
- **Tests:** member allowed, non-member forbidden, admin allowed.
- **Risk:** standard (v1 path, not v4).

### E1-T7 — Complete WebSocket event mapping
- **Contract:** realtime-delivery §4; mobile-light-client J2/J8.
- **Scope:** `backend/src/api/v4/websocket/connection.rs`,
  `backend/src/realtime/events.rs` (read-only if possible).
- **Deliverable:** map `channel_created`, `channel_updated`, `channel_deleted`,
  `channel_restored`, `ephemeral_message`, `call_signal`, `config_updated`,
  `unread_counts_updated`.
- **Tests:** table-driven mapping tests asserting event name and payload keys.
- **Risk:** elevated (v4 + realtime). Approvals: compat co-approval.

### E1-T8 — `posted` identity and thread fidelity
- **Contract:** mobile-light-client J3/J5.
- **Scope:** `backend/src/api/v4/websocket/connection.rs`,
  `backend/src/api/v4/threads.rs`, `backend/src/mattermost_compat/models.rs` /
  `mappers.rs`.
- **Deliverable:** `posted` carries real channel display name/name/type/team and
  sender name; threads return participants; `edit_history` present.
- **Tests:** posted event for public/private/DM; thread participants non-empty;
  edit history shape.
- **Risk:** elevated (v4/compat).

### E1-T9 — Documentation truth pass
- **Contract:** capability-manifest §7.
- **Scope:** `README.md`, `docs/admin/email.md`, `docs/admin/push-notifications.md`,
  `docs/admin/installation.md`, `docs/operations/runbook.md`,
  `docs/development/testing.md`, `docs/reference/compatibility-matrix.md`,
  `docs/compatibility-scope.md`.
- **Deliverable:** remove stale paths/versions/counts; align claims with the
  manifest and actual behaviour (video, MFA, compliance, audit).
- **Tests:** docs CI (`npm run docs:check-links`, `check-hygiene`).
- **Risk:** standard.

## Exit checklist

- [ ] T1a manifest core + derived `/config/client` and version
- [ ] T1b1 stub route inventory + CI validator
- [ ] T1b2 contract-test and docs sync
- [ ] T2a mobile-critical no-ops converted to 501
- [ ] T2b all remaining success-shaped stubs converted; `--strict` passes
- [ ] T3 config/version derived
- [ ] T4 push id fixed
- [ ] T5a push preference matrix honoured
- [ ] T5b notification email enqueued
- [ ] T6 member pinning
- [ ] T7 WS events mapped
- [ ] T8 posted/thread fidelity
- [ ] T9 docs truthful
- [ ] P1 gate demonstrated in CI
