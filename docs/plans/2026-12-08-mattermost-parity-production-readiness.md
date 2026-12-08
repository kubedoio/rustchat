# Maturity Assessment & Mattermost-Parity Production Readiness Plan

**Date:** 2026-12-08
**Status:** Proposed — requests maintainer scope decisions (§9) before execution
**Baseline:** `main` @ `1d785ddf`, source version `0.5.1`
**Scope:** whole product (backend, realtime, Mattermost compatibility, calls, frontend, push, CI/CD, deployment)
**Method:** four independent read-only audits (backend architecture, Mattermost compatibility, operability/delivery, product features), each verifying code over docs. Contradictions were resolved against the tree; claims that could not be reproduced are marked as such.

---

## 1. Executive verdict

RustChat is a real product, not a prototype: a working Axum/SQLx/Postgres/Redis backend, a broad Mattermost v4 route table, a Vue SPA, SFU/TURN calling, a push proxy, transactional post creation, retention jobs, and unusually disciplined CI. That is a genuine achievement and the foundation is sound.

It is **not** production-ready against the bar Mattermost sets, and it is **not** yet a drop-in backend for real Mattermost clients. The gap is concentrated in five places:

1. **Identity lifecycle is not enforceable.** Logout and admin deactivation do not revoke access.
2. **Realtime delivery has no durability.** Replay is node-local and in-memory; multi-node fan-out is fire-and-forget.
3. **Some "supported" routes lie.** Sessions, tokens, post acknowledgements and several enterprise surfaces return success without doing anything.
4. **The Mattermost layer is broad but shallow.** ~84% path presence, but channel lifecycle and ephemeral events are dropped at the WebSocket boundary, push is DM/mention-only with a mis-encoded `post_id`, and MFA/SAML/LDAP are façades.
5. **CI proves compilation and 200s, not compatibility.** Integration tests are advisory for merge, E2E is mocked, and the compatibility workflow never fails.

**Maturity: 2.5 / 5** — a credible self-hosted beta / controlled public preview.

Two distinct targets must be separated, because conflating them is how plans fail:

| Target | Meaning | Phases |
|---|---|---|
| **A. Production-safe** | A real team can run its communication on it without unacceptable security/reliability risk. Not full parity. | 0–2 + ops essentials |
| **B. Mattermost-parity GA** | Real Mattermost mobile/desktop clients work end-to-end; enterprise/compliance features are real or honestly absent. | 0–6 |

A is achievable in roughly **4–6 months** with 1.5–2 FTE. B is roughly **9–12 months** with the same team. A single-maintainer, part-time cadence should expect the upper bound.

---

## 2. Maturity scorecard

Scale: 1 = prototype, 3 = usable preview, 5 = Mattermost-grade.

| Area | Score | One-line justification |
|---|---:|---|
| Core messaging | 3.5 | Channels, DMs, threads, edits, reactions, files, unread are solid; pins, search, drafts, link previews, scheduled posts are not. |
| Realtime | 2 | Membership checks and heartbeats are good; replay is 128 events / 5 min in process memory; cluster fan-out is fire-and-forget. |
| Authentication / sessions | 2 | JWTs have no `jti`/session version; logout is cookie-only; WS validates signature+expiry only. |
| Authorization / RBAC | 3 | Real policy engine and route guards; no exhaustive route-permission matrix tests; WS revalidation missing. |
| Mattermost compatibility | 2 | ~84% path presence, ~71% non-placeholder, but many user-visible behavioural gaps. |
| Calls | 2.5 | Real SFU/TURN, group voice, screen share, ringing; web capture is audio-only, no recording, media plane is instance-local. |
| Identity / enterprise admin | 1.5 | OIDC, RBAC, deactivation work; MFA, SAML, LDAP, compliance export, legal hold are stubs or absent. |
| Integrations | 2.5 | Webhooks, bots, slash commands, API/WS work; OAuth apps and plugin framework are stubs. |
| Data layer | 3 | Transactions, `client_msg_id` idempotency and attachment ownership are solid; offset pagination, English-only search, wrong totals. |
| Security | 3 | Strong headers, SSRF defenses, upload screening, rate limits, secret validation; token lifecycle is the weak point. |
| Scalability | 2 | Node-local connection state, global presence fan-out, all-node pub/sub, SQL regex unread fallback. |
| Observability | 2.5 | JSON logs, 30+ Prometheus metrics, deep readiness; no OTel traces, alert rules, dashboards or SLOs. |
| CI/CD | 4 | SHA-pinned actions, CodeQL, cargo-deny/audit with pinned advisory DB, promotion gate, SBOMs; no image scan/signing. |
| Testing | 2.5 | ~570 Rust tests and real infra integration tests; merge gate runs unit only, E2E is mocked, compat is report-only. |
| Deployment / upgrades | 2 | Non-root digest-pinned images and good readiness; Compose-only, no Helm, source-building prod compose, no zero-downtime story. |
| Documentation | 3 | Unusually candid and broad; operator-critical pages are stale and some claims overstate capability. |
| Release engineering | 3.5 | Semver, tag-driven validation, multi-arch, digests, SBOMs; unsigned images, one orphan release, no LTS policy. |
| UX / i18n / a11y | 2 | Themes and notification prefs are strong; English-only, no onboarding, partial shortcuts, no accessibility evidence. |

**Overall: 2.5 / 5.**

---

## 3. What is genuinely strong — protect it

These should not be disturbed by the plan; regressions here would be worse than the gaps being fixed.

- **Transactional post creation.** Insert, attachment association, activities, read position and optional outbox enqueue are one transaction (`backend/src/services/posts/posting.rs:429-643`).
- **Idempotency exists.** `client_msg_id` has a partial unique index and conflict handling (`backend/migrations/20260611000003_add_client_msg_id_to_posts.sql`; `posting.rs:20-26,370-500`).
- **Realtime authorization.** WS subscribe and typing validate membership (`backend/src/api/websocket_core.rs:523-544,560-597`); previously reported bypasses are fixed.
- **File access control.** Native download/content paths enforce channel membership (`backend/src/api/files.rs:28-32,317-370`); uploads enforce extension/content-type allowlists.
- **SSRF defense.** Webhooks resolve and pin DNS, forbid redirects and proxies (`backend/src/services/webhooks.rs:138-224`).
- **Readiness is real.** DB, Redis, S3, migration state and email-outbox pressure are all checked (`backend/src/api/health.rs:44-160`).
- **Supply chain discipline.** All Actions SHA-pinned, CodeQL for Rust+JS, cargo-audit/deny against a pinned advisory DB, dependency review, Dependabot, Scorecard (`security.yml`, `advisory-refresh.yml`, `.github/advisory-db.lock`).
- **Release gating.** Tag → validation → build → digest verification → SBOM → GitHub Release (`release.yml`); promotion gate has main-tip and TOCTOU guards (`promote.yml`).
- **Honest self-assessment.** `docs/audits/*` and `docs/repo-current-state.md` are more accurate than the README.

---

## 4. Blocker register

Ordered by severity. Every item is verified in code unless marked *(doc claim)*.

### P0 — must close before calling anything "production"

**B1. Sessions and deactivation cannot be revoked.**
JWTs carry no `jti`, session id or token version (`backend/src/auth/jwt.rs:12-31`); default lifetime is 24h (`backend/src/config/mod.rs:778-780`). Logout clears a cookie. Session/token endpoints are success-shaped no-ops (`backend/src/api/v4/users/sessions.rs:174-176`, `tokens.rs:6-31`). The WS handshake validates signature and expiry only (`backend/src/api/websocket_core.rs:370-392`), so a deactivated user keeps a live socket.
*Impact:* stolen token, offboarded employee, or compromised device retains access. This alone disqualifies production.

**B2. Realtime delivery is not durable.**
Replay is per-process, 128 events and a 5-minute TTL (`backend/src/realtime/connection_store.rs:20-25`); cluster distribution is Redis Pub/Sub with no ack, persistence or catch-up (`backend/src/realtime/cluster_broadcast.rs:120-145,197-218`). A restart, node loss or Redis blip silently loses events.
*Impact:* missed messages and diverging unread counts — the failure users trust least.

**B3. Success-shaped stubs.**
Sessions, tokens, post acknowledgements (`backend/src/api/v4/posts.rs:963-976`) and several admin surfaces return `OK`/empty instead of `501` or real behaviour.
*Impact:* clients believe operations succeeded; state diverges. Explicit 501s are acceptable; false success is not.

**B4. WebSocket event mapping drops core events.**
`EventType` emits `channel_created/updated/deleted/restored`, `ephemeral_message`, `call_signal`, `config_updated`, `unread_counts_updated` (`backend/src/realtime/events.rs:116-131`), but `map_envelope_to_mm` has no arms for them (`backend/src/api/v4/websocket/connection.rs:790+`). Mobile never learns of channel lifecycle changes; ephemeral responses never arrive.
*Impact:* broken channel list and slash-command UX on real clients.

**B5. Push is incorrect.**
Only DMs and mentions produce push (`backend/src/services/posts/posting.rs:239-247`); `notify_props` are not consulted for push decisions. Payload encodes `channel_id` as a Mattermost id but sends `post_id` as a raw UUID (`backend/src/services/push_notifications.rs:581-595`).
*Impact:* users who selected "all activity" get nothing; tapping a notification may fail to resolve the post.

### P1 — required for Mattermost parity or scale

**B6. Identity/enterprise façade.**
`check_user_mfa` always returns `mfa_required: false`; MFA update/secret are no-ops (`backend/src/api/v4/users/management.rs:176-210`). SAML/LDAP routes are stubs (`backend/src/api/v4/stubs.rs`). `/config/client` advertises `LDAP`, `MFA`, `SAML`, `Compliance` and `Elasticsearch` as `"true"` (`backend/src/api/v4/config_client.rs:90-105`), and `MM_VERSION` claims `10.11.10` (`backend/src/mattermost_compat/mod.rs:6`), so clients render dead features and exercise 501s.

**B7. Pinning is admin-only in the web client.**
`pin_post`/`unpin_post` require channel admin or `CHANNEL_MANAGE` (`backend/src/api/posts.rs:469,515`); the SPA calls that v1 route (`frontend/src/api/posts.ts:86`). Mattermost lets members pin.

**B8. Message and mention email is never sent.**
`enqueue_email` is called only by auth (verification, reset) and admin tooling. Post creation enqueues no notification, despite a complete outbox, worker and templates. Notification preferences are therefore cosmetic.

**B9. Search does not scale or match Mattermost semantics.**
v4 uses `message ILIKE` and returns empty `matches`, empty cursors (`backend/src/api/v4/posts/search.rs:74,94-104,130-159`); native uses English-stemmed Postgres FTS with `total` equal to page length (`backend/src/api/search.rs:56-101`). No `from:/in:/has:/before:/after:`, ranking or highlights.

**B10. Several "implemented" features are inert.**
Scheduled posts persist but no worker consumes them (absent from `backend/src/bootstrap/workers.rs:105-200`). Threads return `participants: vec![]` (`backend/src/api/v4/threads.rs:161,210,259`). `posted` events hardcode `channel_type: "O"`, empty channel/team identity, and `sender_name = user_id` (`backend/src/api/v4/websocket/connection.rs:823-829`). Link previews are preference flags only.

**B11. Verification does not prove compatibility.**
Merge gate runs `cargo test --lib`; integration is advisory (`integration.yml:9-14`). CI E2E runs only `e2e/auth.spec.ts`, fully mocked (`ci.yml:444`). `backend/compat/tests/contract_validation.rs` has no test target and never compiles. `compat.yml` uploads a report and never fails. Migration matrix upgrades from `v0.4.1`, not the current release (`scripts/migration-matrix.sh:18-52`).

**B12. Deployment is not operationally mature.**
No Helm/K8s manifests despite the admin guide claiming them. Prod Compose builds from source and leaves Postgres/Redis unpinned. Migrations run on startup and can race across replicas. No zero-downtime or rollback path, no PITR, no DR drill.

**B13. Observability stops short of operations.**
No OTLP traces, no shipped alert rules or dashboards, no SLOs, `/metrics` and `/stats` unauthenticated, no audit retention/SIEM export, no tamper-evidence.

**B14. Compliance and granular retention are absent.**
Compliance export is "Not implemented" in the UI and a no-op backend. Legal hold does not exist. Retention is a single global job; per-team/channel v4 policies are stubs.

### P2 — parity polish

Video capture (web is `video: false`, `frontend/src/features/calls/stores/callsStore.ts:669`, while README claims video), call recording, plugin framework, OAuth2 apps, channel bookmark UI, server-side drafts, i18n, onboarding, accessibility audit, keyboard shortcuts, guest lifecycle.

---

## 5. Definition of done — measurable GA gates

A release may be called production-ready only when all of the following are demonstrable, not asserted:

| # | Gate | Evidence required |
|---|---|---|
| G1 | No success-shaped stubs on any route reported as supported | Capability manifest + CI test that every unsupported route returns 501 with a stable error shape |
| G2 | Revocation is immediate | Integration test: logout/deactivate, existing JWT rejected, live WS force-closed, within 5s |
| G3 | Durable realtime | Kill a node, restart Redis, reconnect client: every durably flushed event replays and every unavoidable gap produces an explicit `resync_required`; unread counts converge; no silent loss beyond 5 min |
| G4 | Real-client compatibility | Automated suite drives MM-shaped flows against a real backend: login, switch channel, send/receive, thread, search, notification deep-link |
| G5 | CI proves it | Integration, compatibility contract and real-backend E2E are **merge-required**, not advisory |
| G6 | Deployable and upgradeable | Helm chart passes a conformance install; zero-downtime upgrade performed with expand/contract migration; rollback demonstrated |
| G7 | Recoverable | Backup/restore drill with declared RPO/RTO, executed on a schedule |
| G8 | Supply chain | Images signed (Cosign), scanned (Trivy/Grype), SBOM + provenance published; no high/critical |
| G9 | Observable | OTLP traces across HTTP→WS→jobs; alert rules, dashboards, SLOs, on-call routing |
| G10 | Governable | Compliance export and retention enforced per policy; audit log complete for defined action set and exportable |
| G11 | Scalable | Published benchmark at declared targets (e.g. 10k concurrent WS per node, 50 msg/s per channel, 10k-member channel) |
| G12 | Honest | README, `/config/client` and compatibility docs match implemented behaviour |

---

## 6. Phased roadmap

Effort assumes 1.5–2 FTE including review. Sequential durations are shown; phases 1/2 and 5/6 can overlap.

### Phase 0 — Truth and safety net (≈3 weeks)

Goal: stop lying to clients, fix user-visible correctness bugs, and make the existing test suites actually gate merges.

Work:
- Return explicit `501` (or implement) for sessions, tokens, post acknowledgements and other success-shaped stubs. Add a capability manifest.
- Make `/config/client` and `MM_VERSION` advertise only implemented capability (decision needed, §9).
- Fix push `post_id` encoding to match `channel_id`.
- Allow channel members to pin (backend; frontend already calls the route).
- Map missing WS events: channel lifecycle, `ephemeral_message`, `call_signal`, `config_updated`, `unread_counts_updated`.
- Populate `posted` identity fields and thread `participants`.
- Wire email notification enqueue for DMs/mentions, respecting `notify_props`; apply the same prefs to push.
- CI: make integration required for backend changes; run all Playwright specs against a real backend; make compat drift fail; bump migration-matrix base to `v0.5.1`.
- Documentation truth pass (email, push, installation/K8s, Redis, runbook version, testing counts).

Exit: every user-visible lie removed; the suite that proves it runs on every PR.

**Note:** most of this touches `backend/src/api/v4/**` or `mattermost_compat/**` → requires compat-reviewer co-approval per `.governance/agent-contracts.yml`.

### Phase 1 — Identity and session security (≈5 weeks)

Goal: access can be granted, limited and revoked reliably.

Work:
- ADR for the session model. Recommended: server-side session records plus `jti`/token-version in JWT, short access token + refresh, revocation list in Redis with DB source of truth.
- Real logout (all devices / this device), real session list/revoke, real personal access tokens with scopes and expiry.
- Revocation propagation: WS force-disconnect on logout, deactivation, password change, role/membership loss.
- WS handshake revalidates account state; periodic revalidation for long-lived sockets.
- Real TOTP MFA (enrol, verify, recovery codes) or explicitly remove the claim.
- Complete the audit action set for auth/admin events.

Exit: G2; authz route-permission matrix test suite green.

**Governance:** `backend/src/auth/**` requires explicit approval; migrations require human review.

### Phase 2 — Durable realtime (≈7 weeks)

Goal: no silent message loss, ever, including across nodes and restarts.

Work:
- Adopt `docs/plans/2026-09-29-tier3-durable-realtime-replay-design.md` (already design-reviewed; accepted as ADR-009).
- Durable replay shadow with per-connection sequence cursors; group-commit batched writes; `resync_required` as a real contract (the guarantee is no *silent* loss, not zero loss on crash).
- Sequence invariant `assigned_seq >= durable_seq`; prefix-only deletion; explicit resync reasons for every unavoidable gap.
- Cross-node delivery with catch-up; retention/compaction job.
- Scope presence and unread fan-out to interested users/channels instead of broadcasting to all.
- Fix unread counting to be parser-consistent and avoid SQL regex fallbacks at scale.
- Tests: reconnect+replay, node kill, Redis restart, outbox replay, duplicate suppression.

Exit: G3; benchmark shows bounded fan-out cost.

### Phase 3 — Mattermost client parity (≈8 weeks)

Goal: a real Mattermost mobile/desktop client works end-to-end.

Work:
- Close all behavioural gaps from the compatibility audit: `posted`/thread payload fidelity, `edit_history`, ephemeral posts broadcast, channel bookmarks UI, server-side drafts, scheduled-post worker + UI, reminders worker.
- Search: operators (`from:`, `in:`, `has:`, `before:`, `after:`), ranking, highlights, correct totals, cursor pagination; consider a dedicated index when dataset size demands.
- Link preview generation and rendering.
- Notification centre / mention inbox; complete push preference semantics.
- Contract tests driven by the MM OpenAPI subset actually claimed, run against a live server in CI.

Exit: G4; compatibility matrix regenerated from tests, not hand-maintained.

### Phase 4 — Enterprise and compliance (≈8 weeks)

Goal: either implement the enterprise surface or remove it from the claim set.

Work (scope decision required, §9):
- SAML 2.0 and LDAP/AD sync, **or** delete the stubs and advertise unsupported.
- Compliance export (messages, files, audit) with a stable schema; legal hold; per-team/channel retention enforcement.
- Audit log completeness, retention, export, tamper-evidence.
- OAuth2 apps and plugin framework: implement a minimal real subset, or remove from advertised surface.

Exit: G10; enterprise claims match reality.

### Phase 5 — Operability and scale (≈7 weeks)

Goal: someone else can run this in production without the author.

Work:
- Helm chart + K8s manifests, HA reference topology, resource limits, PodDisruptionBudgets, separate migrate job/initContainer.
- Zero-downtime upgrade with expand/contract migrations, documented rollback, PITR, scheduled DR drill.
- Image signing (Cosign), vulnerability scanning (Trivy/Grype), provenance/attestation, secret scanning in CI.
- OTLP tracing across HTTP/WS/jobs, RED metrics per route, alert rules, Grafana dashboards, SLOs, `/metrics` auth.
- Load, soak and chaos suites at declared targets; multi-node SFU test.
- Secrets manager/KMS integration; TLS automation.

Exit: G6–G9, G11.

### Phase 6 — GA hardening and release (≈4 weeks)

- Independent security review / penetration test; fix findings.
- Accessibility audit; i18n framework if in scope.
- LTS/support policy, upgrade guarantees, published compatibility and capability matrices.
- Release candidate soak, then GA.

Exit: G12 plus a signed, scanned, attested release with a support statement.

---

## 7. First twelve PRs (small, reviewable, ordered)

Each is scoped to be independently mergeable and mapped to its governance gate.

| # | PR | Area | Gate |
|---|---|---|---|
| 1 | Return `501` for session/token/ack no-ops; add capability manifest test | v4 | compat review |
| 2 | Fix push `post_id` encoding | push | standard |
| 3 | Allow members to pin/unpin | v4/v1 | compat review |
| 4 | Map channel lifecycle + ephemeral + call_signal WS events | realtime/v4 | compat review |
| 5 | Populate `posted` channel/team/sender identity | v4 | compat review |
| 6 | Populate thread `participants` and `edit_history` | v4 | compat review |
| 7 | Wire email enqueue for DM/mention with `notify_props` | services | standard |
| 8 | Apply `notify_props` to push decisions | push | standard |
| 9 | Run all Playwright specs against real backend in CI | CI | standard |
| 10 | Make integration + compat contract merge-required | CI | maintainer |
| 11 | Bump migration matrix base to `v0.5.1` | CI/scripts | standard |
| 12 | Operator doc truth pass | docs | standard |

---

## 8. Risks and mitigations

| Risk | Mitigation |
|---|---|
| Session/outbox changes are architectural | ADR + design review before code; feature-flag rollout; keep old path until parity proven |
| Durable outbox adds write amplification | Batch/partition, retention/compaction, measure before/after at target load |
| Compatibility changes break mobile | Contract tests from day one; capability manifest; staged rollout with telemetry on 501 rates |
| Enterprise scope explodes | Explicit build-or-drop decision per feature (§9); prefer honest absence over façade |
| Single-maintainer bottleneck | Small PRs, CODEOWNERS expansion, automated gates over manual review where safe |
| Killing the "green main" culture | Never let a phase regress existing gates; add stricter gates, don't replace them |
| Docs drift returns | Capability matrix generated from tests; docs CI checks the matrix |

---

## 9. Decisions required from the maintainer

These change the plan's size by months; they should be answered before Phase 3/4.

1. **Parity target:** mobile clients only, or mobile + desktop + web?
2. **Enterprise auth:** build SAML/LDAP, or remove the stubs and advertise unsupported?
3. **MFA:** build TOTP, or drop the claim?
4. **Plugin framework and OAuth apps:** build a minimal real subset, or remove from the advertised surface?
5. **Video calls:** implement web video capture, or correct the README claim?
6. **Compliance:** is export/legal hold required for the target market, or deferrable?
7. **Deployment target:** is Kubernetes/Helm a requirement, or is Compose the supported path?
8. **i18n:** required for GA, or later?
9. **Support policy:** will there be an LTS window and upgrade guarantee?

Default recommendation if no answer: implement **A. Production-safe** (Phases 0–2 + ops essentials), and for enterprise features prefer **honest absence** over stubs.

---

## 10. Effort summary

| Track | Phases | Duration (1.5–2 FTE) | Outcome |
|---|---|---|---|
| Production-safe | 0–2 + ops essentials | 4–6 months | Safe for a real team; still not MM-parity |
| Mattermost parity GA | 0–6 | 9–12 months | Drop-in client compatibility + enterprise surface |
| Single maintainer, part-time | 0–6 | 14–20 months | Same, slower |

Quick wins (Phase 0) deliver disproportionate value: they remove false success, fix broken notifications, and turn existing tests into real gates — without architectural risk.

---

## 11. Backlog hygiene (independent of the roadmap)

- `.github/dependabot.yml` requests `docker`, `frontend`, `ci`, `backend` labels; the repo uses `area/*`. Every Dependabot PR warns. Align the labels.
- PR CI uses `backend_target: ci-validate`, so a PR never builds the final backend image; a musl-only failure can reach `main`. Add a non-blocking PR image build or a scheduled build.
- `.github/CODEOWNERS` makes `@senolcolak` the sole owner of backend, frontend, docker and CI; this is the review bottleneck. Add a second owner per area.
- `docs/plans/README.md` should list this plan until it is executed or archived.

---

## Appendix A — Evidence index

| Topic | Path |
|---|---|
| Historical production audit | `docs/audits/rustchat-production-gap-analysis.md` |
| Historical consistency audit | `docs/audits/rustchat-implementation-consistency-and-gap-analysis.md` |
| Durable replay design (adopt) | `docs/plans/2026-09-29-tier3-durable-realtime-replay-design.md` |
| Realtime internals | `backend/src/realtime/{connection_store,cluster_broadcast,websocket_actor,events}.rs` |
| WS MM mapping | `backend/src/api/v4/websocket/connection.rs:790+` |
| Auth/JWT | `backend/src/auth/jwt.rs`, `backend/src/api/websocket_core.rs:370-392` |
| Post transaction/idempotency | `backend/src/services/posts/posting.rs:429-643` |
| Push | `backend/src/services/push_notifications.rs:581-595`, `backend/src/services/posts/posting.rs:239-247` |
| MM stubs | `backend/src/api/v4/stubs.rs`, `backend/src/api/v4/config_client.rs:90-105` |
| Search | `backend/src/api/v4/posts/search.rs`, `backend/src/api/search.rs` |
| CI gates | `.github/workflows/{ci,integration,compat,security,release,promote}.yml`, `docs/development/ci-gates.md` |
| Deployment | `docker-compose.prod.yml`, `docker/*.Dockerfile`, `docs/admin/installation.md` |
| Observability | `backend/src/api/health.rs`, `backend/src/telemetry/` |
| Compatibility claims | `docs/reference/compatibility-matrix.md`, `docs/compatibility-scope.md` |
