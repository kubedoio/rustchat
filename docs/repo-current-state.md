# Repo Current State

**Last updated:** 2026-12-16<br>
**Snapshot revision:** `fa17c4b5` (2026-12-16, after tag `v0.6.1` / E6 integration)<br>
**Version:** v0.6.1 (latest published release `v0.6.1`, 2026-12-14; `main` awaits `v0.6.2`)

> This is a point-in-time snapshot, not a live status page. Statements below
> describe the repository at the snapshot revision unless they explicitly
> describe later work. For live issue tracking see GitHub Issues.

---

## 1. Version

**Current source version:** v0.6.1

> **Note:** The latest *published* GitHub release is `v0.6.1` (2026-12-14),
> signed tag `v0.6.1` -> `6f9ab9f3`. The release attaches
> `image-digests-0.6.1.txt`, three SPDX SBOMs, and the tag signing public key.
> `v0.6.0` (2026-12-14) and `v0.5.1` (2026-12-06) were previously published;
> the `v0.5.0` tag exists but no `v0.5.0` GitHub Release was published.
> Manual full-stack release gates tracked in issue #259 (clean Compose install,
> smoke test, OIDC/Keycloak login, WebSocket reconnect/resync, backup/restore
> smoke) remain unevidenced for `v0.6.1`. Moving-alias promotion status
> (`main`/`nightly`) is tracked separately and is not asserted by this snapshot.
> `main` @ `fa17c4b5` now includes the integrated E6 mobile light-client stack
> (#588); `v0.6.2` is not yet tagged or published. See
> `docs/plans/production-safe-2026-12/releases/v0.6.2-evidence.md` for the
> pending evidence checklist.

Version is synchronized across these release surfaces:
- `VERSION`
- `backend/Cargo.toml` → `[package] version`
- `frontend/package.json` → `"version"`
- `push-proxy/Cargo.toml` → `[package] version`
- root `version` entries in `backend/Cargo.lock`, `push-proxy/Cargo.lock`, and
  `frontend/package-lock.json`

To check: `cat VERSION`, `grep '^version' backend/Cargo.toml`, or
`jq .version frontend/package.json`

Versioning follows semver. Releases are cut by pushing a `v*` tag — the
`release.yml` workflow generates the GitHub Release after its configured
validation succeeds.

---

## 2. Services

| Service | Path | Port (default) | Status |
|---|---|---|---|
| Backend API | `backend/` | 3000 | ✅ Active |
| Frontend SPA | `frontend/` | 5173 (dev) / 8080 (via Nginx) | ✅ Active |
| Push Proxy | `push-proxy/` | 3000 (default; `RUSTCHAT_PUSH_PORT`) | ✅ Active |
| Nginx proxy | `frontend/nginx.conf` | 8080 | ✅ Active (Docker) |

**External services required:**
- PostgreSQL 16+ (port 5432)
- Redis 7+ (port 6379)
- S3-compatible storage (port 9000 for RustFS)

For local setup see `docs/running_environment.md`.

---

## 3. Current Architecture

Recent repository work clarified rather than replaced the core architecture.

- Runtime composition is owned by `backend/src/bootstrap/**`.
- Router construction is separated from long-lived worker/dependency startup.
- RustChat remains an independently developed backend/frontend/data model.
- Buzz is an optional external integration behind `backend/src/integrations/buzz/**`.
- The phase-1 Buzz bridge is outbound and uses RustChat-owned mapping/outbox
  state; Buzz availability is not part of the core post transaction.

See:

- `docs/architecture/overview.md`
- `docs/adr/ADR-005-rustchat-core-and-buzz-integration.md`
- `docs/adr/ADR-006-repository-integrity-and-maintainability.md`

---

## 4. Compatibility Status

- **Capability manifest command:**
  `python3 tools/mm-compat/validate_capabilities.py --strict` passes:
  `manifest OK: 600 routes, 293 overrides (233 enforced, 60 pending E1-T2)`.
  The 60 pending overrides are `partial` routes with route-level `contract_test`
  entries; `--strict` accepts them (0 untested partials and 0 unsupported
  success-shaped stubs).
- **Manifest-driven honesty:** `GET /api/v4/config/client` derives feature
  booleans from the capability manifest and `MM_VERSION` follows
  `mm_compat_version`; unsupported feature families are advertised disabled
  (ADR-010).
- **Last hand-recorded compatibility audit:** 2026-05-22. Live coverage is
  defined by `backend/compat/capabilities.json` and the generated compatibility
  matrix rather than hand-typed totals.
- **Notes:** `POST /api/v4/emoji` and `POST /api/v4/posts/search` are implemented. Post search is currently a pragmatic `ILIKE` implementation, not full Mattermost advanced search parity.

For details see `docs/compatibility-scope.md`.

---

## 5. Known Gaps

| Gap | Area | Priority |
|---|---|---|
| Manual full-stack release gates for v0.6.1 (and pending v0.6.2) (clean Compose install, smoke test, OIDC/Keycloak, WebSocket reconnect/resync, backup/restore smoke) are not yet evidenced — tracked in [#259](https://github.com/kubedoio/rustchat/issues/259) | release validation | Hardening |
| Moving-alias promotion (`main`/`nightly`) is tracked separately from release publication: the `Promote Moving Aliases` workflow succeeded on `fa17c4b5` (2026-12-16), but registry alias-digest evidence is not recorded in this snapshot | release promotion | Hardening |
| ~~Required/authoritative CI and live repository protections need convergence and evidence~~ — resolved (RI-C01/C02). Note: the merge gate was found missing on 2026-09-28 re-verification and re-applied the same day; the verifier passed at that time. The required-check set (`Backend Integration Tests`, `Compatibility Complete` added) was applied on 2026-12-13 and `scripts/verify-protection.sh` passes against the live repository | governance/release | P0 |
| ~~Promoted artifact publication must be tied to complete release/security gates~~ — resolved (RI-C03 promotion gate) | release | P0 |
| Repository integrity: P001–P005 are merged; P006 migration/restore evidence is wired into CI and the release gate (`Migration Matrix`, `Restore Evidence (P006)` with DB+object round trip); P007 Buzz deterministic compatibility is planned and not yet enforced; P008 final convergence report is not recorded. | governance/release | Incremental hardening |
| Production-safe E2: T8 `AUTH_SESSION_ENFORCEMENT` staging enablement and P2 evidence pending; strict enforcement is off by default. Documented residuals: no `user_sessions` cleanup worker and no IP capture at issuance | identity/sessions | Hardening |
| Production-safe E3: durable replay is merged behind `REALTIME_REPLAY_ENABLED` (default `false`); the 24-hour staging burn-in with replay enabled (P3) is not evidenced | realtime | Hardening |
| Production-safe E6: stack integrated on `main` @ `fa17c4b5` via #588 (T1a J1/J2/J10 harness only, T2, T4a, T5a/b/c, T6 through `be009190`, T7, T8). #570 was closed as superseded by #589; its follow-up commits (`01e17b93`, `9b0f6a85`, `7d6f4abb`, `c475ef53`) are included in integration PR #593 and are not on the `fa17c4b5` baseline. Remaining: T1b/T1c (J3–J9), T3, T4b, T9 live CI/quarantine wiring, E2/P2 and E3/P3 staging evidence, P4, and the pending `v0.6.2` release | mobile/compat | Program next |
| E7 RustChat Lite (native Android/iOS) is a proposed follow-on program tracked separately in #572–#584 (#573 proposed); not part of Production-safe E1–E6 and does not block #419/P4 or #259 | mobile/native | Proposed (separate) |
| Compliance export is not implemented and is now explicitly labeled as such in the admin UI (no phantom export button); audit-dashboard JSON export fixed (two defects: the download was `{}` because a Blob was passed to `JSON.stringify`, and the request 400'd because raw filter values — empty-string params, bare `yyyy-MM-dd` dates — violated the backend `AuditLogQuery` contract; both fixed via a shared param builder with a wire-format regression test); audit dashboard relabeled honestly as "Membership Policy Audit" (its summary/failure widgets and log table all read `auto_membership_policy_audit` — membership-policy sync runs; the system audit log has its own view). A system-wide audit summary would be a new feature | admin | compliance export feature is Phase 2 |
| Direct SQL persistence in API handlers: baselined and guarded (RI-C04); bounded migration ongoing | backend architecture | Incremental hardening |
| Large backend modules: baselined and guarded (RI-C05); targeted decomposition ongoing | maintainability | Incremental hardening |
| Advanced post search semantics beyond simple `ILIKE` | compat/search | Phase 2 |
| Plugin upload/install/enable/disable/remove flows are compatibility stubs | compat/plugins | Phase 2 |
| LDAP and SAML v4 endpoints are compatibility stubs | compat/enterprise | Phase 2 |

The repository-integrity work is specified in
`docs/plans/2026-09-26-repository-integrity-hardening-spec.md`.

---

## 6. Recently Completed Work

| Phase | Description | Date |
|---|---|---|
| Production-safe E6 integration (partial) | Integrated E6 stack merged to `main` @ `fa17c4b5` via #588: T1a J1/J2/J10 mobile journey harness, T2 session UX, T4a messaging resilience, T5a/b/c threads/search/interactions, T6 through `be009190`, T7 light calls, T8 mobile UX baseline, plus supporting v4 contract fixes (#567/#568/#585); #570 was closed as superseded by #589 and its follow-up commits (`01e17b93`, `9b0f6a85`, `7d6f4abb`, `c475ef53`) are included in integration PR #593 and are not on the `fa17c4b5` baseline; T1b/T1c, T3, T4b, T9 and P4 remain open | 2026-12 |
| Post-v0.6.1 security hardening | Revocation and authorization fixes: soft-delete session revocation, derived tombstone TTL, close-before-eviction retries, v4 password-policy enforcement, role/team/group/OIDC-sync revocation including WebSocket unsubscribe, v1/v4 webhook and slash-command token-exposure/authz fixes | 2026-12 |
| v0.6.0 / v0.6.1 releases | v0.6.0 production-readiness release (sessions/PATs, feature-flagged durable replay, capability manifest, verification gates, operability/supply chain); v0.6.1 patch with Compose env-forwarding, 45-minute gate wait budget, configuration-doc and executable-docs fixes; signed tags, digest records, SPDX SBOMs | 2026-12 |
| Production-safe E1 + E4 | Honest 501s and manifest-derived `/config/client`, push preferences/email, member pinning, WS event mapping, posted/thread fidelity; required integration/contract/E2E gates, release migration matrix, backup/restore and P5 evidence (#414, #417 closed 2026-12-13) | 2026-12 |
| Production-safe E5 | Compose image hardening, scan/sign/attest pipeline, RED metrics/OTLP/alerts/SLOs, upgrade/rollback rehearsal, DB+object DR drill, runbook/executable-docs checker; P6 shipped in v0.6.0 (#418 closed 2026-12-14) | 2026-12 |
| v0.5.1 release | Published GitHub Release (2026-12-06) with multi-arch backend/frontend/push-proxy images, digest record, and SPDX SBOMs; fixed yanked `pin-project-lite` and dev-only `cross-spawn` advisories; hardened release version/lockfile checks | 2026-12 |
| Gap-closure Tier 2 (M4–M7b) + operational fixes | CSP Report-Only header (#318), backend-integration PR gate (#319), frontend unit tests + test:coverage thresholds (#321–#324, #328), a2a governance cleanup + ADR-007 (#335), WebSocketManager deletion + calls/config store migrations (#325, #327, #334); undici override bump (#329), promotion-gate wait mode (#330), ghost-reconnect fix closing #320 (#331) | 2026-09 |
| Repository integrity P001 | Authoritative green-main/security aggregates, promotion-gated artifacts, verified protection, dependency fixes | 2026-09 |
| Repository integrity P002 | Live GitHub protection verified + documented (RI-C02) | 2026-09 |
| Repository integrity P003 | API persistence-boundary baseline + guard (RI-C04); site pilot extraction | 2026-09 |
| Repository integrity P004 | Module-growth baseline + guard (RI-C05); posts-service decomposition | 2026-09 |
| Repository integrity P005 | Docs/repository hygiene: release-doc collapse, archive moves, roadmap/current-state update, hygiene CI checks | 2026-09 |
| Runtime/bootstrap cleanup | Single AppState, explicit dependency/runtime composition, supervised long-lived workers, pure router assembly | 2026-09 |
| Buzz integration phase 1 | Optional outbound external bridge with durable outbox, retries, dead-letter handling, encrypted secrets, loop prevention, failure isolation | 2026-09 |
| Documentation direction cleanup | Retired abandoned Buzz pivot program; restored RustChat continuation and ADR-005 | 2026-09 |
| P0 Production Readiness | Security/operations hardening alignment, runbook fixes, and doc/env alignment | 2026-06 |
| AI Agents & Ecosystem | Agent runtime, RAG pgvector capabilities, Tavily web tools, feedback APIs, bot guide, and v0.5.1 alignment | 2026-06 |
| Governance Layer | `.governance/` policy files, CODEOWNERS, PR template, issue forms, branch protection documentation, GitHub labels | 2026-03 |
| Foundation Docs | Structured audience-oriented documentation hierarchy | 2026-03 |
| Entity Foundation | Entity registration, API keys, rate limiting, WebSocket JWT expiry, mobile compatibility audit | 2026-03 |

---

## 7. Quick Start

```bash
# Clone
git clone https://github.com/kubedoio/rustchat
cd rustchat

# Start infrastructure
docker compose up -d postgres redis rustfs

# Backend
cd backend
cargo run

# Frontend (separate terminal)
cd frontend
npm install
npm run dev
```

For full environment setup (env vars, config) see `docs/running_environment.md`.
