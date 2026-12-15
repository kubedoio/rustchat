# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Security
- Soft-deleting a user now revokes every session, bumps `token_version` and publishes the `auth:revoke` version fence in the same transaction as the deletion, under the shared admin guard/advisory lock with last-active-admin protection, mirroring admin deactivation. Previously a deleted user's cached token or open WebSocket could keep working for up to the 60-second auth-cache TTL. The delete response also returns the committed `token_version`. (#525)
- Revocation hardening: the Redis tombstone TTL is now derived from `jwt_expiry_hours`, so a tombstone cannot expire before a longer-lived JWT; revoked WebSockets are closed before Redis eviction retries (with a post-retry sweep) so a slow Redis no longer delays the authoritative close. (#548, #532)
- The v4 user password endpoint now enforces the configured password policy before hashing or mutating password, token version, sessions or audit state, matching the v1/registration/reset paths. (#531)
- Role, team, group and OIDC role-sync changes now revoke affected access: v4 system role changes bump `token_version` and revoke all sessions transactionally; OIDC role-sync role changes revoke sessions and session issuance signs the current database role; removing a team member removes their team channel memberships (direct/group channel membership is unaffected); group-sync revocation removes non-DM channel memberships and unsubscribes live WebSocket scopes after transactional cleanup. (#551, #554, #549, #556, #557)
- Webhook and slash-command authorization and token-exposure fixes: v1/v4 webhook creation requires the appropriate team/channel membership or scoped team administration; command execution authorizes the target channel and team (including `/join` and custom commands); outgoing webhook delivery checks the creator's current access; v4 webhook create/regenerate responses return the execution credential once while GET/list/update omit it; v1 webhook lists and slash-command lists omit tokens; v1 slash-command and bot creation are authorized. (#530, #535, #538, #542, #544, #545, #546, #547, #552)

### Fixed
- v4 webhook credentials are returned once from designated write responses while GET/list/update never expose them: outgoing webhook create returns the token (matching Mattermost), outgoing token regeneration returns the rotated token once, and incoming webhook create returns RustChat's execution token once (a deliberate RustChat-specific contract for its `/api/v4/hooks/{token}` execution route; Mattermost 9.5's incoming webhook has no token field and uses the hook id). Creating an incoming webhook for an unknown or soft-deleted channel returns 404 instead of 500. (#530, #547, #542)
- The composer reload E2E test now waits for the server acknowledgement before reloading, avoiding an aborted in-flight POST that intermittently failed the live-stack suite. (#527)

### Changed
- Architecture, integration and security-model documentation now describes the shared membership lifecycle cleanup, session/role/group revocation behaviour, derived tombstone TTL, and one-time webhook token semantics.
- Added an explicit RI-C05 module-growth exception for the cohesive admin soft-delete/session-revocation transaction, covered by the admin revocation integration suite.

## [0.6.1] - 2026-12-14

Patch release for two defects found while running the `v0.6.0` release and
preparing the realtime burn-in. No database migration, schema or API-contract
change; the backend and frontend sources are unchanged from `0.6.0` (images are
rebuilt and re-signed for the patch tag).

### Fixed
- **Documented settings now reach the backend in Compose deployments.** Both Compose files pass the backend an explicit environment allowlist, so variables documented in `.env.example` but absent from that list were silently ignored. The release's advertised opt-ins were affected: durable replay (`REALTIME_REPLAY_ENABLED` and its tuning settings) and strict session enforcement (`AUTH_SESSION_ENFORCEMENT`). JWT expiry, S3 region, log level, the unread/thread feature flags, the orphan-scan retention settings and the calls STUN/TURN TTL settings are forwarded as well. Unset defaults match the backend, so existing deployments are unchanged; only values an operator sets in `.env` now take effect.
- **Release and promotion gates wait 45 minutes instead of 30.** `CodeQL Analysis` ran 30m46s on the `v0.6.0` tagged commit and `Security Complete` arrived six seconds after the old budget expired, failing the gate on a timing race and requiring a manual rerun. The gates now pass `--wait-timeout 2700` with matching job headroom and document that a timeout remains fail-closed.
- **Configuration reference corrections.** Email delivery is documented as configured from the admin console/server configuration rather than the six `RUSTCHAT_SMTP_*` variables that no code reads; logging documents `RUST_LOG` and `RUSTCHAT_LOG_LEVEL` (the unimplemented `RUSTCHAT_LOG_FORMAT` row is gone); the unsupported `RUSTCHAT_LOCAL_EMBEDDING_MODEL` fallback is removed.
- **Executable-docs checker.** A new `env-forwarded` rule fails when a variable documented in `.env.example` is not forwarded by `docker-compose.prod.yml`, so a setting cannot be documented and silently ignored again. The runbook mutation fixtures now derive the current version from `VERSION`, so a release bump cannot turn them into harness errors.

## [0.6.0] - 2026-12-14

Production-readiness release: revocable sessions and personal access tokens,
durable realtime replay (feature-flagged), a validated Mattermost capability
manifest, real verification gates, and an operability/observability stack with
signed, attested, digest-bound release evidence.

> Upgrade note: database migrations are additive for this release. Durable
> replay and strict session enforcement are **off by default**; both are
> documented opt-ins so a burn-in can happen on staging first. Run the dump,
> object snapshot and scratch-restore procedure in
> `docs/admin/backup-restore.md` before upgrading a production deployment.

### Security
- Revocable sessions: every login mints a durable session token (`sid`/`jti`/`ver`), logout revokes the current session, password change/reset revokes all sessions, and admin deactivation revokes atomically. Claim validation uses a Redis cache with fail-closed revocation; `AUTH_SESSION_ENFORCEMENT` (default `false`) rejects legacy JWTs without the new claims during the migration window.
- Personal access tokens: CRUD, bearer authentication, admin listing/search, and per-token revocation, with the same session-revocation semantics.
- WebSocket sessions are revalidated and force-closed on revocation even under backpressure, with a five-minute authoritative backstop.
- Mattermost compatibility stubs now return the standard `501` instead of fake success payloads, and admin-only stubs are gated on `SYSTEM_MANAGE`.
- Authorization fixes: pin/unpin is authorized by the post's channel, typing and reminders require membership, and team membership is enforced on mark-all-threads-read.
- Email notifications are enqueued for posts and honour push notification preferences.
- Documented `RUSTCHAT_SECURITY_*` and `RUSTCHAT_DB_POOL_*` variables are now actually applied. Invalid values fail startup instead of being silently ignored, including `RUSTCHAT_SECURITY_OAUTH_TOKEN_DELIVERY` (only `cookie` is accepted).
- Image indexes are scanned (Trivy, HIGH/CRITICAL fixed) before any tag is applied, then signed with cosign keyless and attested (SPDX + SLSA provenance); release evidence is bound to the signed digests. Secret scanning and CodeQL cover the tree and workflows.
- Release restore evidence (P006) now proves a real object restore: the drill snapshots its own prefix, deletes its object, verifies it is gone, mirrors it back, and re-checks size/sha256 and the `files` row.
- Dependency refresh across backend, frontend, push-proxy, and GitHub Actions (grouped Dependabot updates), with `cargo deny` and npm audits kept clean.

### Added
- Durable realtime replay behind `REALTIME_REPLAY_ENABLED` (default `false`): replay schema and repository, writer with bounded retention, durable resume with an explicit `resync_required` contract and queue-full signalling, a retention backstop, multi-user broadcast audience routing, and presence updates scoped to shared-team audiences.
- Mattermost capability manifest, validated against the route inventory, with per-route contract tests and honest client configuration.
- Personal access token and session administration in the v4 API; admin PAT listing/search.
- Live-stack end-to-end tests for auth, composer, settings, DMs and WebSocket flows, plus a backend integration gate and a compatibility merge gate on pull requests.
- Observability: RED metrics with gated `/metrics` and `/stats`, OTLP trace export with email-outbox and HTTP/WebSocket request correlation, 30-day SLO recording rules, and 50/75/100% error-budget alerts.
- Production Compose runs published, digest-pinned images; CI validates the production Compose file and smoke-tests the published stack, and the upgrade rehearsal is a required gate.
- Operator tooling: quiesced daily backup with `files`-key reconciliation and per-recovery-point off-site prefixes, non-destructive scratch-database restore and rollback procedures, and `.env` release pinning.
- Release pipeline: manual backfills build the requested commit (`source_sha`), image builds are `--locked`, and the dry-run workflow rehearses scan/sign/attest with run-scoped tags.

### Changed
- Alert `runbook_url`s now point at GitHub's rendered SLO anchors; the runbook error-rate query uses the 5xx ratio and RAG latency uses histogram quantiles.
- Restore and rollback preflight the dump, restore into a scratch database and smoke-check it before the live database is touched.
- `docker-compose.prod.yml` forwards the documented pool, rate-limit, trusted-proxy, metrics-token, OpenAI and Tavily variables; unread `RUSTCHAT_OPENAI_MODEL`/`MAX_TOKENS` examples were removed.
- Release documentation now states the real backfill, evidence-binding, tag-application and consumer-identity behavior (including that dry-run signatures are rehearsal-only).
- Deployment guidance records the Compose-only decision instead of a Helm chart.

### Fixed
- WebSocket resync handling resets stale sequences, session-revocation closes are delivered under backpressure, and v4 session/ack routes no longer return fake payloads.
- Push deep links encode `post_id`; empty push device ids are rejected; notification email templates are upgrade-safe.
- v4 contract fixes for incoming webhooks, notification acks, hooks, team images, group deletion, user preferences, user images and logout links; custom emoji update triggers and emoji deletion repaired.
- Mattermost WebSocket events that were previously dropped are mapped and delivered.

### Known limitations
- **Durable replay is off by default** until a staging burn-in completes; with the flag off, reconnect replay remains in-memory and bounded, and events missed beyond that window or across a restart require a reload.
- **Strict session enforcement is off by default** (`AUTH_SESSION_ENFORCEMENT=false`) for the migration window; legacy tokens without `sid`/`jti`/`ver` are still accepted until it is enabled.
- **User deactivation does not yet revoke the deactivated user's sessions in every path** (`soft_delete_user` remains the documented gap); admin session revocation is the supported workaround.
- **No timed production-scale RTO drill** — the release evidence proves object mirror/delete/restore and the scratch-database procedure, not a measured recovery window.
- **Remaining npm advisories are dev-only** (test tooling); production dependencies (`npm audit --omit=dev`) are clean.

## [0.5.1] - 2026-12-06

> Note: `0.5.1` has been the source-tree version since 2026-06-19. This section
> was consolidated on 2026-09-29 and refreshed on 2026-12-04, ahead of the
> release. The `v0.5.0` tag was never published as a GitHub Release: its
> release run was cancelled during the backend image build, so no backend
> `0.5.0` image exists. The frontend and push-proxy `0.5.0` images had already
> been pushed and owned those services' `0.5`/`latest` aliases. `v0.5.1` is the
> first published GitHub Release in the 0.5 line, supersedes those images, and
> realigns the aliases across all three services. It includes the 0.5.0 changes
> below.

### Security
- Default environment is now `production`; permissive development CORS is gated by `RUSTCHAT_ALLOW_DEV_CORS` and rejected in production.
- Resumable file uploads now enforce the same extension/content-type allowlist as multipart uploads.
- Channel call toggles now require channel-management permission.
- Outgoing webhook and slash-command URLs are validated at creation time and resolved/validated at request time, with redirects disabled, to prevent DNS-rebinding SSRF.
- Retention cleanup now deletes S3 objects and includes an optional orphan scanner configured by `RUSTCHAT_RETENTION_ORPHAN_SCAN_*` environment variables.
- Frontend container now runs as the non-root `rustchat` user.
- Email notification bodies now HTML-escape user-controlled content (HTML injection).
- Single-use tokens (invites/password resets) are race-safe; login throttling counts only failed attempts and no longer trusts spoofable proxy IP headers.
- Admin operations are restricted by a role allowlist; retention cleanup runs are bounded.
- OIDC account linking now requires a verified email address.
- Per-user agent trigger limits and an agent-to-agent loop guard bound runaway AI-agent execution.
- Development Docker Compose services bind to loopback by default instead of all interfaces.
- SVG upload screening hardened: general event-handler pattern, active URI schemes (`javascript:`/`data:`), SMIL `href` rewrites, remote `style` `url()` fetches, `<!ENTITY>` declarations, and whitespace/namespaced-element bypasses are all rejected.
- `quinn-proto` updated to 0.11.15 (RUSTSEC-2026-0185); all other outstanding Dependabot security findings cleared.
- The RustSec advisory database is pinned for PR/push CI, with a scheduled live-drift report, so a newly published advisory cannot turn unrelated required checks red; the baseline was refreshed, RUSTSEC-2026-0620 was documented, and yanked `nostr` 0.45.7 was replaced with 0.45.8.
- `pin-project-lite` updated from the yanked 0.2.17 to 0.2.19 in both Rust lockfiles, restoring `cargo deny check`.
- Transitive `cross-spawn` (dev-only, via ESLint) forced to 7.1.2 (GHSA-ghv9-86vm-4v8m, GHSA-m6qr-m48x-3xhh); `npm audit --audit-level=high` is clean.

### Fixed
- Include `client_msg_id` in v1 channel posts list queries so message history loads instead of returning HTTP 500.
- Channel names are validated and empty-state copy improved.
- Realtime hub drops empty user index entries and logs dropped broadcasts instead of silently losing them.
- Push notifications contain the real `post_id`, redact push tokens from logs, and truncate at character boundaries.
- Push proxy refreshes APNS JWTs before expiry and caps nonce tracking.
- Calls register participants recovered via the channel-membership fallback.
- Keycloak/IdP group sync converges roles to the union of active grants (downgrades take effect), survives dangling syncables, and unlink is atomic and serialized against concurrent reconciles.
- Upload sessions are capped per user and purged when expired (database bloat).
- SMTP send time is bounded; the RAG chunker rejects degenerate overlap; `MIGRATIONS_DIR` resolves correctly.
- Knowledge uploads verify content types; mention highlighting no longer corrupts links; RustShare downloads are bounded; email sending recovers from crashes.
- Admin audit-dashboard JSON export downloads the actual entries (it previously saved `{}` because a Blob was serialized) and no longer fails with 400 on filtered exports; the dashboard is relabeled honestly as "Membership Policy Audit".
- Production `unwrap()` calls removed from the hybrid-search sort and security-header construction (fail-fast at startup with the offending field named instead).
- Repository-integrity and CI gate regressions repaired (promotion-gate pagination, migration-matrix append-only guard, CodeQL toolchain handling).
- Explicitly disconnecting a WebSocket no longer arms a ghost reconnect: close/error handlers are detached before `close()`, so a late close event cannot restart the connection after a user-initiated disconnect.
- The single live configuration store now receives `config_updated` pushes (the legacy auth-merge guard was ported during the store consolidation; feature-store consumers previously missed live config updates).
- The moving-alias promotion pipeline is repaired end to end: the promotion gate waits for pending required checks, multi-arch images build on native runners instead of timing out under QEMU, and the manifest merge applies the full tag set (`main`, `nightly`, `nightly-<sha>`) atomically.
- Frontend accessibility and interaction fixes: `BaseModal` is an accessible dialog with a working focus trap, the quick switcher keeps focus and loads teams on the Cmd+K path, custom-header dialogs are labeled, and the composer Cmd+K shortcut no longer double-opens the palette.
- Activity feed realtime events honor the active filter, and the permission/capability watchers no longer enter a retry storm.
- Static frontend responses cache hashed assets immutably, return 404 for missing files, and send `X-Content-Type-Options: nosniff`.
- Release and promotion workflows gate rolling aliases on stable tags only and serialize stable release runs through a `release-moving-aliases` concurrency group.

### Added
- AI Agents & Ecosystem feature support: Channel-participant AI agents with LLM providers (GPT models), optional tools integration (Tavily search), pgvector search for RAG knowledge bases, RustShare sync sources, and user feedback tracking (thumbs up/down).
- Backup/restore evidence in CI: a dedicated job applies all migrations, seeds core tables, round-trips a `pg_dump`/`pg_restore`, and asserts schema, migration bookkeeping, row, and referential-integrity equivalence on every schema/script change.
- Comprehensive AI Agents administration documentation and runtime integration guidance.
- Standard Bot accounts creation and management documentation.
- Docker Compose quickstart troubleshooting tips and S3 private bucket security configuration guidance.
- Repository-integrity program with CI enforcement: migration-upgrade-proof matrix (RI-C07), module-growth control (RI-C05), direct-SQL baseline with tripwire guard (RI-C04), and live branch-protection verification via `scripts/verify-protection.sh` (RI-C02).
- Buzz integration as an optional, isolated external bridge (`docs/integrations/`).
- Release-readiness tooling: `scripts/check-release-ready.sh` and `scripts/release-notes-check.sh`.
- Release evidence: an immutable image-digest record and SPDX SBOMs are attached to every GitHub Release.
- CI workflow linting (`actionlint`) plus release alias-policy regression tests, backend integration tests on backend-touching PRs, and a measured frontend unit-test coverage baseline.

### Changed
- Refactored and expanded Architecture, User, Security, and Runbook documents to detail the new AI Agents module, PGVector requirements, and optional runtime flags.
- Retired the abandoned Buzz-pivot program: removed `docs/pivot/`, ADR-004, `scripts/pivot/`, and the pivot architecture-guard workflow; ADR-005 now records that RustChat continues as an independent product with Buzz as an optional external integration target.
- Consolidated the documentation hierarchy: single canonical architecture overview, substantive realtime and integrations documentation, new `docs/integrations/` section (RustShare), and merged development guides (`docs/development.md` folded into `docs/development/`).
- Corrected stale documented facts: Rust MSRV (1.95+), Node.js requirement (24+), push-proxy default port, and the distinction between source version (0.5.1) and the latest published release (v0.4.1).
- Rewrote the roadmap around the continuing product, with verified evidence pointers for completed items.
- Fixed repository identity drift: active project links and container registry references now point to `kubedoio/rustchat`.
- Runtime/bootstrap architecture cleanup and dead-code removal (frontend thread-panel decomposition, legacy stores, generated artifacts).
- CI moved to `ubuntu-latest` runners and merge/promotion/release gate integrity restored.
- Dependency refreshes across backend, frontend, push-proxy, Docker base images, and GitHub Actions (Dependabot groups).

### Removed
- Duplicate/pointer documents: `docs/architecture.md`, `docs/architecture/architecture-overview.md`, `docs/architecture/websocket.md`, `docs/MATTERMOST_CLIENTS.md`.
- Dead frontend code: unused thread-panel decomposition, thread composer, and scaffold test.

### Known limitations
- **Compliance export is not implemented** — the admin UI labels it "Not implemented"; only a no-op compatibility stub exists on the backend.
- **No durable realtime replay** — reconnect replay is in-memory and bounded (about 5 minutes / last 128 messages per connection); events missed beyond that window, or across a server restart, are not recovered and require a reload. A durable outbox/replay is planned.
- **Message sending is not idempotent across reconnects** — `client_msg_id` is sent by the frontend but not yet enforced server-side.
- **The SPA is not yet served with an enforcing CSP** — the backend API presets no longer allow inline scripts and the built frontend ships no inline or cross-origin scripts, but nginx serves the SPA document with the target policy in `Content-Security-Policy-Report-Only` only. Promoting it to enforcing requires a manual pass to confirm the known runtime allowances (Cloudflare Turnstile script, embedded call frames).
- **The UI is English-only** — no i18n layer exists yet.
- **Five moderate npm advisories remain in dev-only test tooling** (`@vue/test-utils` → `js-beautify` → `editorconfig`/`glob`/`minimatch`); production dependencies (`npm audit --omit=dev`) are clean.

## [0.5.0] - 2026-06-10

### Added
- Channel archive and restore flows now emit Mattermost-compatible system messages and realtime events.
- Frontend support for archive and restore system messages so channel lifecycle changes are visible in conversation history.

### Changed
- Reconciled product documentation and compatibility notes with current implementation gaps and release readiness.
- Tuned dependency update policy and CI behavior for more reliable release preparation.
- Updated backend, frontend, push-proxy, Docker base image, CodeQL, and Scorecard dependencies from the post-RC dependency refresh.

### Fixed
- Synchronized channel archive state between `deleted_at` and `is_archived` to keep API responses and persistence consistent.
- Restored channels now update correctly when websocket payloads use Mattermost channel objects.
- Channel update errors now distinguish duplicate-name and not-found responses more accurately.
- Test notification requests now use the v4 API client path.
- Backend integration test, DCO, Scorecard, and nightly workflow regressions that blocked reliable validation.
- Backend release image builds now use a locked Cargo registry cache and architecture-specific target caches to avoid concurrent multi-platform BuildKit unpack races.
- Release image publishing and PR Docker image checks now run on the self-hosted runner fleet with a Docker socket access preflight.

## [0.5.0-rc.3] - 2026-06-08

### Fixed
- Release image publishing now runs on the self-hosted runner fleet to avoid GitHub-hosted Docker Hub pull timeouts during Buildx setup.

## [0.5.0-rc.2] - 2026-06-01

### Fixed
- Backend release image builds now use a locked Cargo registry cache and architecture-specific target caches to avoid concurrent multi-platform BuildKit unpack races.

## [0.5.0-rc.1] - 2026-05-31

### Added
- Channel archive and restore flows now emit Mattermost-compatible system messages and realtime events.
- Frontend support for archive and restore system messages so channel lifecycle changes are visible in conversation history.

### Changed
- Reconciled product documentation and compatibility notes with current implementation gaps and release readiness.
- Tuned dependency update policy and CI behavior for more reliable release preparation.

### Fixed
- Synchronized channel archive state between `deleted_at` and `is_archived` to keep API responses and persistence consistent.
- Restored channels now update correctly when websocket payloads use Mattermost channel objects.
- Channel update errors now distinguish duplicate-name and not-found responses more accurately.
- Test notification requests now use the v4 API client path.
- Backend integration test, DCO, Scorecard, and nightly workflow regressions that blocked reliable validation.

## [0.4.1] - 2026-05-22

### Fixed
- **DCO Conformance**: Rewrote PR branch history and successfully re-signed all 35 branch commits to satisfy Developer Certificate of Origin (`Signed-off-by`) specifications.
- **GitGuardian Scans**: Added a customized `.gitguardian.yaml` ruleset to prevent false-positive alerts on workflows, test suites, and documentation.

### Security
- **Secret Remediation**: Purged static high-entropy dummy keys from the repository's git commit history to satisfy strict GitGuardian checks.
- **CI Hardening**: Replaced static test environment variables in `.github/workflows/ci.yml` with dynamic runtime key generation (`openssl rand -hex 32`) to prevent key leaks and enhance workflow security.

## [0.4.0] - 2026-05-21

### Added
- **WebSocket Disconnection UX**: Progressive disconnection handling to prevent users from acting on stale data.
  - Three visual states: Reconnecting (< 5s), Disconnected (5-30s), Failed (> 30s).
  - Connection status banner with countdown timer and manual retry option.
  - Full-screen modal with reconnect/refresh actions for extended disconnections.
  - Header connection indicator dot (🟢🟡🟠🔴) showing real-time status.
  - Message composer disabled with tooltip during disconnections.
  - Content dimming (80% → 60%) to indicate potentially stale data.
  - Automatic sync of missed messages and unread counts on reconnect.
- **Channel Management**: Channel creators can now update and delete their channels.
  - Edit channel name, display name, and description via channel context menu.
  - Delete channels with confirmation (soft delete).
  - Real-time updates via WebSocket when channels are modified.
- **Private Channels**: Merged into main Channels sidebar section with lock icon indicator.
- **Browse Channels**: Fixed public channel discovery and joining.
- **Message Notifications**: Browser notifications now show for all new messages, not just mentions.
- **Composer Fix**: Send button now properly enables after attachment upload completes.

### Fixed
- Admin panel team members now load correctly (fixed missing `presence` column in SQL query)
- Thread view now displays replies properly (fixed API response format mismatch)
- Typing indicators now appear when other users are typing (fixed v1 WebSocket message format conversion)
- Real-time message deletion now works correctly (standardized WebSocket payload)

### Changed
- **License**: Changed from MIT to Apache-2.0 across all project metadata.
- **Governance**: Added GOVERNANCE.md, CODE_OF_CONDUCT.md, SUPPORT.md, MAINTAINERS.md, DCO.md, and CONTRIBUTING.md for community-driven development.
- **README**: Added product screenshots, improved quickstart guide, and honest capability disclosures.
- **Security**: Removed hardcoded TURN server defaults and S3 domain references from codebase and migrations.
- **Cleanup**: Removed internal AI tooling files (`.agents/`, `.kimi/skills/`, `.specify/`) from tracked files.
- **CI/CD**: Added OpenSSF Scorecard, security scanning, DCO check, and integration test workflows.

## [0.3.5] - 2026-03-09

### Added
- VoIP Push Notification support for call ringing on mobile devices.
  - Push Proxy service with FCM (Android) and APNS (iOS) support.
  - Data-only FCM messages for Android call notifications (high priority, direct boot).
  - APNS VoIP push support for iOS CallKit integration (prepared, requires credentials).
  - Backend integration with `sub_type: "calls"` for mobile app call identification.
  - Call UUID generation for VoIP session tracking.
- Documentation for mobile push notification architecture and implementation requirements.

### Changed
- Docker Compose configuration to include push-proxy service on port 3001.
- Backend push notification service to route calls through push proxy.
- Version bump to 0.3.5 reflecting significant new features and maturity.

### Security
- Fixed protobuf vulnerability (RUSTSEC-2024-0437) by upgrading prometheus 0.13 -> 0.14.
- Fixed rustls-pemfile warning (RUSTSEC-2025-0134) by upgrading yup-oauth2 11 -> 12.
- Fixed dompurify XSS vulnerability (GHSA-v2wj-7wpq-c8vv).
- Fixed rollup path traversal vulnerability (GHSA-mw96-cpmx-2vgc).
- Updated AWS-LC to latest versions (aws-lc-rs 1.15.3 -> 1.16.1, aws-lc-sys 0.36.0 -> 0.38.0).

## [0.3.1] - 2026-02-12

### Added
- Mobile compatibility analysis and verification artifacts for calls and messaging attachment flows.
- Release version bump across backend and frontend metadata to `0.3.1`.

### Fixed
- Desktop call screen sharing flow stabilization so screen-on/screen-off control paths are functional end-to-end.
- Mattermost mobile calls now start working reliably with improved call signaling/state sync behavior.
- Mobile ringing/notification lifecycle alignment (including dismissal persistence and state refresh behavior).
- Mobile message history attachment visibility after re-login by preserving file metadata in post-list responses.

## [0.3.0] - 2026-02-07

### Added
- CI quality gates for backend and frontend build/test workflows.
- Expanded Mattermost API v4 compatibility coverage and status reporting.
- Calls plugin architecture improvements (state handling, signaling path hardening).
- Stronger deployment documentation and operational guidance.

### Changed
- WebSocket stack rationalization and cleanup for more predictable runtime behavior.
- Release metadata and project versioning updated to `0.3.0`.
- Documentation updated to reflect current implementation status and compatibility scope.

### Fixed
- Multiple test suite and integration issues that blocked reliable validation.
- Semantic compatibility gaps where endpoints existed but behavior was incomplete.
- Configuration and environment drift between docs, compose, and runtime behavior.
- Various reliability and maintainability issues across API and realtime layers.

### Security
- Tighter production posture for default settings and deployment guidance.
- Better separation between development-friendly and production-safe defaults.

### Deployment
- This release is considered deployment-ready for managed environments with proper production configuration (TLS, secrets, database backups, and monitoring).

## [0.0.1] - 2026-01-24

### Added
- Initial working version of RustChat.
- Real-time messaging via WebSockets.
- Thread support.
- Unread messages system.
- S3-compatible file uploads (RustFS).
- User presence and status.
- Organization and Team structures.

### Fixed
- Disappearing messages issue (schema mismatch).
- Thread reply UI duplication.
