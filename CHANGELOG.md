# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Fixed
- Populate `user_sessions.ip_address` and `user_agent` on all login session issuance paths (v1 login/register, v4 password and SSO code exchange, OAuth code exchange) using trusted-proxy-aware client IP extraction and validated canonical IPs; rate limiting IP extraction behavior is unchanged.

## [0.6.2] - 2026-12-24

Release covering the production-safe work merged since `v0.6.1` (`6f9ab9f3`):
the E6 mobile light client and Mattermost v4 mobile contract parity, P3 durable
realtime observability and cross-node worker coordination, runtime image
migration to Debian `bookworm-slim`, E2 session revocation hardening, the
E8/E9/E10 security hardening batch, and dependency security updates. No new SQL
migrations are added since `v0.6.1` (`backend/migrations` is unchanged), but the
operator behaviour changes below affect upgrades. Standard pre-upgrade `pg_dump`
and the maintenance-window stop/start procedure in `docs/operations/runbook.md`
still apply.

> Upgrade notes and operator warnings (read before upgrading):
> - **Feature flags remain OFF by default:** `REALTIME_REPLAY_ENABLED=false`,
>   `AUTH_SESSION_ENFORCEMENT=false`, `RUSTCHAT_UNREAD_V2_ENABLED=false` and
>   `RUSTCHAT_RETENTION_ORPHAN_SCAN_ENABLED=false` (orphan scan must stay off;
>   see `### Known limitations`).
> - **Enforcing SPA CSP and security headers:** frontend Nginx now serves static
>   SPA responses with an enforcing `Content-Security-Policy` (no longer
>   report-only), `X-Frame-Options: SAMEORIGIN` and HSTS with
>   `includeSubDomains; preload`. Outer reverse proxies must not strip or
>   overwrite them (see `### Changed` and `docs/admin/reverse-proxy.md`).
> - **OAuth/OIDC changes:** web OAuth `state` is bound to an HttpOnly browser
>   cookie, so the browser that initiates login must complete it; web OAuth
>   `redirect_uri` targets containing backslashes or malformed/encoded
>   separators fall back to the default path ("/") (invalid mobile `redirect_to`
>   values are rejected with HTTP 400); OIDC discovery/token/JWKS/userinfo
>   endpoints block private-network addresses and require HTTPS in production,
>   and setting
>   `RUSTCHAT_OIDC_ALLOW_PRIVATE_ENDPOINTS` (`oidc_allow_private_endpoints`)
>   fails startup in production. Self-hosted Keycloak on a LAN/private IP must
>   be checked against these rules before upgrade (see `### Security`).
> - **Stricter production secret validation:** hex/base64-encoded JWT/encryption
>   secrets are now validated on their decoded bytes and low character diversity
>   is a hard error, closing a bypass that previously only warned. Weak
>   secrets that passed `v0.6.1` startup checks can now fail production startup
>   (see `### Security`).
> - **Email outbox external delivery is at-least-once:** claims and outcome
>   updates are lease-fenced, but a crash after SMTP/provider acceptance before
>   `mark_sent` commits can duplicate external email after lease reclaim.
> - **Worker session locks:** scheduled passes are serialized across nodes with
>   PostgreSQL session advisory locks, but abrupt lock-session death leaves a
>   bounded overlap window before work-pool queries are terminated (150 ms
>   monitor poll; typically ~150–350 ms detection, up to ~5 s worst case on
>   monitor connection errors), and already-sent external side effects are
>   unfenced (see `backend/src/bootstrap/worker-ownership.md`).

### Security
- RustShare knowledge-base sync no longer allows server-side request forgery. A team admin could point a sync source's `base_url` at an internal address (for example cloud instance metadata) and read responses through API error messages or, by redirecting downloads, through stored knowledge-base documents. Sync requests now go through a guarded outbound client that blocks private, loopback, link-local and reserved addresses and non-80/443 ports, pins DNS, never follows redirects and bypasses proxies; `base_url` is validated on create/update and re-checked on every sync; query strings and fragments in `base_url` are rejected; and sync failures no longer echo upstream content. Operators who run RustShare on an internal network must list it in the new `RUSTCHAT_INTEGRATIONS_RUSTSHARE_TRUSTED_HOSTS` setting. Reported by Ugur Celik (ucsurf).
- Building a bare `reqwest` client in the backend library is now a clippy error. Every existing call site is annotated with the reason its destination is trusted, so new outbound code has to use the guarded client or justify the exception.
- Soft-deleting a user now revokes every session, bumps `token_version` and publishes the `auth:revoke` version fence in the same transaction as the deletion, under the shared admin guard/advisory lock with last-active-admin protection, mirroring admin deactivation. Previously a deleted user's cached token or open WebSocket could keep working for up to the 60-second auth-cache TTL. The delete response also returns the committed `token_version`. (#525)
- Revocation hardening: the Redis tombstone TTL is now derived from `jwt_expiry_hours`, so a tombstone cannot expire before a longer-lived JWT; revoked WebSockets are closed before Redis eviction retries (with a post-retry sweep) so a slow Redis no longer delays the authoritative close. (#548, #532)
- The v4 user password endpoint now enforces the configured password policy before hashing or mutating password, token version, sessions or audit state, matching the v1/registration/reset paths. (#531)
- Role, team, group and OIDC role-sync changes now revoke affected access: v4 system role changes bump `token_version` and revoke all sessions transactionally; OIDC role-sync role changes revoke sessions and session issuance signs the current database role; removing a team member removes their team-scoped channel memberships other than direct/group channels (direct and group channel memberships are unaffected); group-sync revocation likewise removes those team-scoped channel memberships and unsubscribes live WebSocket scopes after transactional cleanup. (#551, #554, #549, #556, #557)
- Webhook and slash-command authorization and token-exposure fixes: v1/v4 webhook creation requires the appropriate team/channel membership or scoped team administration; command execution authorizes the target channel and team (including `/join` and custom commands); outgoing webhook delivery checks the creator's current access; v4 webhook create/regenerate responses return the execution credential once while GET/list/update omit it; v1 webhook lists and slash-command lists omit tokens; v1 slash-command and bot creation are authorized. (#530, #535, #538, #542, #544, #545, #546, #547, #552)
- E8 authorization and session boundaries (consolidated in #650 from #641/#643, closing #624–#632):
  - Role hierarchy and last-admin guard on delegated admin user operations: role changes run under the shared admin advisory lock and target row lock inside one transaction, evaluate actor role hierarchy and organization scope against the locked row, refuse demoting the final active `system_admin` (serialized with deactivation/soft-delete), and revoke sessions with audit on v1 admin role updates. (#626, #628, #641 via #650)
  - `USER_MANAGE` and `TEAM_MANAGE` helpers are scoped to organization and self rather than applying globally. (#627 via #650)
  - Custom profile attribute reads now enforce authorization. (#629 via #650)
  - Group lifecycle events are scoped to authorized WebSocket subscribers instead of broadcast broadly. (#630 via #650)
  - Channel bookmark file references are validated against files the caller may access. (#631 via #650)
  - Legacy JWT session-enforcement migration completed (`AUTH_SESSION_ENFORCEMENT` still defaults to `false`): `sid`-less JWTs accepted during the migration window are marked `legacy_jwt` and denied privileged administrative roles (`system_admin`, `org_admin`, `team_admin`, `admin`), session-bound permissions (`SYSTEM_MANAGE`, `ADMIN_FULL`, `USER_MANAGE`, `TEAM_MANAGE`, `CHANNEL_MANAGE`) and global-admin shortcuts. Personal access tokens (`sid: None` via PAT authentication) are unaffected. Adds `LEGACY_JWT_ACCEPTED_TOTAL` and `LEGACY_JWT_PRIVILEGED_DENIED_TOTAL` metrics. (#632 via #650)
- E9 OAuth/OIDC and outbound request hardening (consolidated in #650 from #642, closing #623, #633–#635):
  - OAuth `state` is bound to the initiating browser on web flows with a random secret in an `HttpOnly; SameSite=Lax` cookie (`Secure` in production) whose hash is stored with the Redis state; the callback must present the matching cookie. The same browser (and cookie domain) must therefore complete login. Mobile flows use explicit mobile `state` plus PKCE S256 binding verified at code exchange. (#633 via #650)
  - Web OAuth `redirect_uri` sanitizer rejects raw or single/double-encoded backslashes, encoded separators (`%2f`, `%5c`), control characters/CRLF/whitespace, traversal segments, protocol-relative URLs and cross-origin targets, falling back to the default redirect path ("/") instead of reflecting a malicious target; invalid mobile `redirect_to` values are rejected with HTTP 400. (#634 via #650)
  - OIDC discovery and provider HTTP calls (issuer/discovery, token exchange, JWKS, userinfo) validate URL syntax and use hardened, DNS-pinned, redirect-disabled clients with response-size limits (256 KiB discovery/token/userinfo, 1 MiB JWKS). Production requires HTTPS and blocks loopback/private-network targets (`allow_private_networks` is forced `false` in production). `oidc_allow_private_endpoints` (env `RUSTCHAT_OIDC_ALLOW_PRIVATE_ENDPOINTS`, default `false`) opts non-production environments into loopback/private-network endpoints (HTTP is already permitted to non-private addresses outside production) for local testing and is rejected at startup in production (`backend/src/config/mod.rs`). Operators with self-hosted Keycloak on private/LAN IPs in production cannot enable that override: discovery/login against a private-IP issuer will fail and must be served through a non-private HTTPS issuer endpoint instead (or tested in non-production mode with the override). Outbound webhook URL validation/delivery paths in `services/webhooks.rs` were hardened alongside. (#635 via #650)
- E10 privacy, configuration and web hardening (consolidated in #650 from #643, closing #625, #636–#640):
  - Production secret entropy validation bypass closed for `JWT_SECRET` and `ENCRYPTION_KEY`. Production startup already failed on secrets under 32 characters or 128 bits of entropy, common weak/default values, or identical JWT and encryption secrets; it now additionally decodes hex/base64-looking secrets and checks decoded byte length, byte entropy and byte diversity, and treats low character diversity (`<50%` unique characters for secrets longer than 16 characters) as an error instead of a warning. Plain-text low-entropy secrets also fail in both cases. Replace weak or hand-crafted encoded secrets before upgrading; generate strong 32-byte keys with `openssl rand -hex 32` (64 hex characters, which decode to the required 32 bytes). (#636 via #650)
  - User status endpoint now requires authentication and enforces channel/organization visibility checks on the target user. (#637 via #650)
  - User responses are sanitized (viewer-dependent redaction of sensitive fields such as email/role) and user search/lookup paths are scoped to the viewer's organization unless global admin (`SYSTEM_MANAGE`/`ADMIN_FULL`), including channel-member search and `in_channel` searches. (#638 via #650)
  - Channel-less uploaded files (uploads not yet attached to a channel, or files without a channel reference) are restricted to the uploader or a global admin rather than any authenticated user, enforced through shared `api/file_access.rs` helpers across file download, v4 file endpoints and bookmarks. (#640 via #650)
  - Enforcing SPA Content-Security-Policy and clickjacking/browser security headers on frontend Nginx. (#639 via #650; details under `### Changed`)
- Dependency vulnerability remediation: frontend `glob` 14.0.6 and `minimatch@^10` 11.0.12 overrides and docs `vite` 7.3.8, `vue`/`@vue/server-renderer` 3.5.42 and `source-map-js` 1.2.2 resolved outstanding Dependabot alerts in those trees (#590 via #593). JWT signing/verification moved from `jsonwebtoken` 10.4.0 (`rust_crypto`) to 12.0.0 (`aws_lc_rs`) in both backend and push-proxy (#616).

### Added
- E6 mobile light client (planned in #560; integrated via #588 and #593, with follow-ups through #604):
  - Mobile journey contract test harness (`backend/tests/mobile/` cargo test target) and J1–J10 contract journey coverage, including J3/J4/J9 journeys (#597), J5–J8 thread/push/call journeys (#603), and v4 status/session shape alignment. (#563, #585, #597, #603)
  - Live mobile E2E wired into CI: E6-T9 added 8 mobile specs to the existing 5 for 13 specs and `expectedTests=67` suite-wide, plus reconnect and network-flap live E2E coverage. (#598, #604)
  - Mobile session UX: hardened session expiry and logout-all coordination and session dialog fixes. (#562, #585)
  - Mobile threads UX: thread participants and follow UX, pending-reply reconciliation in the thread panel, and stale thread mutation guards. (#566)
  - Team-scoped paged mobile search with load-more retry preserved. (#564)
  - Mobile light calls UX and accessibility: hardened mobile call controls, reachable stop-share control, modal error/accessibility fixes, and call journey coverage. (#565)
  - Mobile UX baseline: larger touch targets and accessibility fixes across mobile navigation and drawers. (#561)
  - Offline messaging resilience and light interactions: offline retry/resend delivery lifecycle for messages (including queued/failed thread replies), optimistic reaction/interaction rollback scoped to the target emoji, and member E2E coverage. (#569, superseded by #588; #587 via #588)
  - Push device registration and notification deep links, plus T6 follow-ups for deep-link lifecycle/switching, blocking device sync during manual logout, UUID v4 web device ID fallback and restored deep-link tests. (#570, closed in favor of #589; #589 via #593, integrated with #588)
  - Mattermost v4 mobile contract parity: `client_msg_id` included in post search and call-thread post responses, image decode and post cursor scoping fixes, mobile post/image contracts, status/session/channel contract alignment, and pinned posts exposed with post/reaction WebSocket events mapped. (#567, #568, #585, #596)
- Unified unread and mention state, channel lifecycle hydration over realtime and presence reconciliation in the E6-T3 combined stack. (#602)
- P3 realtime observability and upload-cleanup qualification (#613, #614):
  - Replay resume SLI metrics (`realtime_replay_resume_attempts_total`, `realtime_replay_resume_resync_required_total`), Prometheus recording rules for the 10m resume resync ratio and replay flush p99, updated `RustchatRealtimeReplayResyncRequired` alert (>1% resync ratio over 10m, critical) and new `RustchatRealtimeReplayFlushP99High` warning (>1s p99 flush over 10m), plus `realtime-rules.test.yml` unit tests and repository observability check coverage. (Handles absent replay resync metrics safely.)
  - Upload cleanup cross-node ownership, batching and worker metrics, plus integration coverage proving upload cleanup takeover after owner PostgreSQL disconnect.
- Cross-node session-lock coordination and multi-supervisor test coverage (see `### Changed` for lock semantics; #613, #615, #617, #619, #622, and #644–#649 consolidated via #650).
- Proposed E7 RustChat Lite native client baseline (documentation only, no native app code): ADR-011 architecture proposal, T01 compatibility baseline, threat model/MASVS mapping and resource benchmark protocol. Production native code remains gated on ADR acceptance and governance updates. (#592 via #593)
- Push-proxy configuration docs: `.env.example` and deployment docs aligned with required `PUSH_PROXY_AUTH_KEY` and `GOOGLE_APPLICATION_CREDENTIALS`. (#618)

### Changed
- Runtime images migrated from Alpine / OpenResty to digest-pinned Debian `bookworm-slim` (`public.ecr.aws/docker/library/debian:bookworm-slim`) for backend and frontend runtimes (#605). The frontend image now installs Debian `nginx` with `libnginx-mod-http-lua` and runs `/usr/sbin/nginx` with config at `/etc/nginx/nginx.conf`; `frontend/nginx.conf` loads `modules/ndk_http_module.so` before `modules/ngx_http_lua_module.so` at the top of the main configuration (required module order on Debian) and includes `/etc/nginx/mime.types`. This cleared the Trivy HIGH/CRITICAL scan barrier failure on Alpine busybox (`CVE-2026-124747`). Container base images (including `node:24-alpine` and builder/runtime images) moved off Docker Hub / `mirror.gcr.io` to ECR Public and other non-Docker-Hub registries with pinned digests. (#593, #594, #605, #616)
- Frontend Nginx serves enforcing CSP and security headers on `/index.html`, `/`, SPA deep links and `/assets/` (#639 via #650): `Content-Security-Policy` replaces `Content-Security-Policy-Report-Only` with `default-src 'self'`, `script-src 'self' https://challenges.cloudflare.com`, `style-src 'self' 'unsafe-inline'`, `img-src 'self' data: blob: https:`, `font-src 'self' data:`, `connect-src 'self' ws: wss: https:`, `media-src 'self' blob:`, `frame-src 'self' https:`, `frame-ancestors 'self'`, `base-uri 'self'`, `form-action 'self'`. Also sent: `X-Frame-Options: SAMEORIGIN`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: strict-origin-when-cross-origin`, `Permissions-Policy` (camera/microphone/fullscreen/display-capture/clipboard-write self, geolocation/payment/usb/sensors disabled) and `Strict-Transport-Security: max-age=63072000; includeSubDomains; preload` (browsers apply HSTS only over HTTPS). Proxied API locations continue to rely on backend security-header middleware. Operators terminating TLS at Traefik, Caddy or an outer Nginx must not strip or overwrite upstream CSP/framing headers with conflicting policies, must ensure HTTPS subdomains satisfy HSTS `includeSubDomains; preload`, and should re-test login (including Turnstile), calls (`frame-src https:`), WebSockets and media; inline scripts/styles outside the policy will be blocked.
- Cross-node worker ownership and coordination (`backend/src/bootstrap/worker-ownership.md` documents exact semantics and residuals):
  - Periodic membership full reconciliation sweeps and custom-status expiry passes run under session advisory locks (`MEMBERSHIP_FULL_RECONCILIATION_LOCK_KEY`, `STATUS_EXPIRY_LOCK_KEY`) on a per-pass work pool so lock loss/shutdown cancels pass SQL (#622). Local per-node `ApplyPolicy`/`ResyncUser`/`ResyncTeam` consumers still run on every node.
  - Generic retention passes serialize under `RETENTION_WORKER_LOCK_KEY` with lock-ownership checks, dedicated lock monitor hard-closing the owner session on lock loss, bounded retries, and cancelled/blocked DELETE termination before takeover (#619).
  - Realtime replay retention runs under `REALTIME_REPLAY_RETENTION_LOCK_KEY` on enabled nodes with shutdown interruption of row-lock-blocked DELETEs and release of the session lock (#617).
  - Upload-session cleanup holds a transaction-level advisory lock across its batched deletes (#613).
  - Keycloak scheduled and manual sync passes share `KEYCLOAK_SYNC_LOCK_KEY` under the session lock; manual sync overlap returns HTTP 409 Conflict and shutdown returns HTTP 503 Service Unavailable (#648 via #650).
  - Unread-v2 reconciler (only spawned when `RUSTCHAT_UNREAD_V2_ENABLED=true`) runs each pass under `UNREAD_RECONCILER_LOCK_KEY` and atomically claims Redis dirty sets via Lua `EXISTS`+`RENAME` into per-user claim keys (with startup/merge-back of leftover claims and merge-back on failure instead of blind `DEL`), so dirty markers written during a rebuild are no longer lost (#645 via #650).
  - Buzz outbox dispatch cycles (stale reclaim, claim, delivery) are serialized across nodes under `BUZZ_OUTBOX_DISPATCH_LOCK_KEY` with standby takeover when `run_dispatcher` is enabled (#646 via #650).
  - Added two-`RuntimeSupervisor` concurrent worker-set integration tests and abrupt lock-session kill (`pg_terminate_backend`) takeover tests, and reconciled worker-ownership documentation (#647 via #650, #614, #620, #621).
- Email outbox coordination: due `queued` messages are claimed atomically (`queued` -> `sending` via one conditional `UPDATE` rechecking schedule/send-after/next-attempt predicates) before external delivery (#615); stale `sending` rows older than the 600s lease are reclaimed to `queued`; outcome updates (`mark_sent`, `schedule_retry`, `mark_failed`) are fenced on `status = 'sending' AND updated_at = <claim timestamp>` so a stale owner cannot overwrite a newer claim or insert spurious events (#644 via #650).
- `jsonwebtoken` upgraded from 10.4.0 to 12.0.0 with the `aws_lc_rs` feature (replacing `rust_crypto`) in backend and push-proxy (#616, `1bd64052`).
- Dependabot dependency batch (#616): consolidated approved backend minor/patch group, push-proxy minor/patch group, frontend minor/patch group (including `highlight.js` 11.13.0, `match-sorter` 8.3.3, `@playwright/test` 1.66.1, Vite/TypeScript-ESLint patch bumps), GitHub Actions minor/patch group updates, and Docker base-image digest bumps. Earlier dependency security updates also landed in #590 (see `### Security`).
- Architecture, integration and security-model documentation now describes the shared membership lifecycle cleanup, session/role/group revocation behaviour, derived tombstone TTL, and one-time webhook token semantics.
- Added an explicit RI-C05 module-growth exception for the cohesive admin soft-delete/session-revocation transaction, covered by the admin revocation integration suite. (#650 later extracted search/visibility queries into `backend/src/repositories/user_repository/visibility_queries.rs` and user-bot operations into `user_bot_ops.rs` to satisfy RI-C05/RI-C04 without baseline changes.)

### Fixed
- SSO configuration create/list/get/update and public OAuth provider lookups no longer return HTTP 500 or fail row decoding when `sso_configs.org_id` is NULL (single-tenant / NULL-org admin). `SsoConfig` and `SsoConfigResponse` now expose nullable `org_id` matching the schema, and SSO configs with NULL `org_id` provision OAuth users with NULL `org_id`. (#653)
- Multipart uploads (v1 `POST /api/v1/files` and v4 `POST /api/v4/files`) now flush and close temporary files before S3 upload, fixing a Tokio async-write race where dropping an unflushed `tokio::fs::File` could store 0-byte or short objects under load for small single-chunk uploads (fixes the intermittent `j4_files` original-download integration failure on `main`).
- v4 webhook credentials are returned once from designated write responses while GET/list/update never expose them: outgoing webhook create returns the token (matching Mattermost), outgoing token regeneration returns the rotated token once, and incoming webhook create returns RustChat's execution token once (a deliberate RustChat-specific contract for its `/api/v4/hooks/{token}` execution route; Mattermost 9.5's incoming webhook has no token field and uses the hook id). Creating an incoming webhook for an unknown or soft-deleted channel returns 404 instead of 500. (#530, #547, #542)
- The composer reload E2E test now waits for the server acknowledgement before reloading, avoiding an aborted in-flight POST that intermittently failed the live-stack suite. (#527)
- Unread and broadcast correctness: repaired unread-cache increments and mark-read refresh and removed a nested Redis pool checkout on broadcast that could stall or deadlock pool checkouts. (#604, `c00ea287`, `9262eb66`)
- Realtime hydration and lookups: channel route state sync and stale lookup pruning, hardened channel hydration and presence reconciliation, and removal of dead WebSocket channel handlers. (#602)
- Mobile/API contract fixes for post/image payloads and cursor scoping (`client_msg_id` included consistently), v4 status/session shapes, and thread-panel pending reply reconciliation after integration. (#567, #568, #585)
- Frontend WebSocket status indicator now uses elapsed outage time for transitions and pins the outage clock across reconnect retries instead of resetting it. (#558, `5e4c3198`)
- CI and test reliability: nightly reusable CI granted `packages: read` (#595), required workflows support `merge_group` merge-queue checks (#571), Docker/CI image pulls avoid Docker Hub and `mirror.gcr.io` rate limits (#593, #594), integration Postgres `shared_memory` raised to reduce OOM test failures, EDB/upgrade Postgres uses UTF8 locale directly, upgrade-rehearsal secret generation avoids weak-pattern collisions (#586), and the retention worker test isolation race with `spawn_app` background retention is fixed (#650).

### Known limitations
- **Durable realtime replay remains off by default** (`REALTIME_REPLAY_ENABLED=false`). With the flag off, reconnect replay stays in-memory and bounded and events missed beyond that window or across a restart require a reload. Default stays off until P3 closeout on issue #416 (final release-digest 12-hour burn-in and human disposition of exit-condition-4 lock-overlap residuals) completes.
- **Strict session enforcement remains off by default** (`AUTH_SESSION_ENFORCEMENT=false`). Legacy `sid`-less JWTs are still accepted for non-privileged access during the migration window (though denied admin roles and session-bound management permissions as described under `### Security`); operators should plan migration to session-bound tokens and enable enforcement once clients have rotated.
- **Unread v2 remains off by default** (`RUSTCHAT_UNREAD_V2_ENABLED=false`). Even with the reconciler atomic claim and session lock, DB-only read-position writers under `api/v4` (channel read, view and post ack paths) do not mark unread-v2 dirty, so enabling the flag is not yet supported. (`unread_v2_enabled` gates the reconciler worker in `backend/src/bootstrap/workers.rs`.)
- **Retention orphan scan must remain off** (`RUSTCHAT_RETENTION_ORPHAN_SCAN_ENABLED=false`): the retention session lock does not close the race between object upload and committing the `files` row, so an orphan scan can delete a just-uploaded object before its row exists. Keep it disabled until upload reservation or a proven upper-bound delay exists.
- **E2 residual gaps:** there is no `user_sessions` cleanup worker (expired/revoked session rows accumulate until cleaned), and `user_sessions.ip_address` is still not populated at login. Issue #415 remains open for maintainer closeout.
- **Worker coordination residuals:** on abrupt lock-session death PostgreSQL releases the session advisory lock on lock-backend exit before the local monitor (150 ms poll; up to ~2 s error grace + ~1 s check timeout) detects the loss and terminates work-pool queries — typically ~150–350 ms, worst-case ~5 s per `backend/src/jobs/session_lock.rs` — so an already-sent statement can overlap briefly across nodes. DB writes for status expiry and membership sweeps are conditional/idempotent (though overlapping membership sweeps can append extra audit rows and a cancel between commit and broadcast can miss a `status_change` notification). Already-sent HTTP/WS side effects (Keycloak sync, Buzz POSTs) and S3 deletes are not fenced by a DB lock. Hourly retention/upload-cleanup and 10-minute replay-retention loops only retry on their next scheduled tick after owner loss (DB lock release itself is prompt). Graceful shutdown of Buzz cancels an active cycle leaving claimed rows until `in_flight_lease_secs` expiry; keep `in_flight_lease_secs > 0` (default 300s, `0` disables stale reclaim). `RUSTCHAT_INTEGRATIONS_BUZZ_RUN_DISPATCHER=false` remains an explicit per-node dispatcher opt-out. External email delivery is at-least-once for the reason stated in the upgrade note above.
- **Dependabot alert #108 / `RUSTSEC-2023-0071` (`GHSA-c38w-74pg-36hr`, `rsa` Marvin timing sidechannel, medium CVSS 5.9):** `rsa 0.9.10` appears in `backend/Cargo.lock` only through `sqlx-mysql 0.8.6` (an optional dependency of `sqlx` behind its disabled `mysql` feature; `sqlx` uses `postgres` only) and is **not** in the resolved build dependency graph (`cargo tree --locked --offline -i rsa` finds no path; `jsonwebtoken 12.0.0` uses `aws-lc-rs`). The first patched `rsa` release is 0.10.0 (no 0.9.x patch). `deny.toml` keeps `RUSTSEC-2023-0071` in its `ignore` list (with its explanatory comment corrected) and the GitHub alert stays open for disclosure.
- **Unsupported enterprise/parity features per ADR-010 and `backend/compat/capabilities.json`:** SAML 2.0 login, LDAP login/group sync, real MFA (TOTP/WebAuthn), the general Mattermost plugin runtime/plugin install, compliance export/reporting, Mattermost OAuth2 application management, remote cluster/shared channels, Mattermost enterprise data-retention policies and Elasticsearch-backed search remain advertised `unsupported` and return standard `501` responses. `calls` (built-in compatibility module only, no advanced plugin features), `license` (no commercial licence store), `office365_oauth` (generic OIDC issuer only, no dedicated provider type) and `post_search` (PostgreSQL subset, no Elasticsearch-only modifiers) remain `partial`.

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
