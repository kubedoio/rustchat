# Decision Note: #580 native push contract ratification package (ADR-012)

**Date:** 2026-12-31
**Tracking:** #580 / parent #572 / follow-on #581, #582 (beta qualification separately gated in #583; voice deferred to #584)
**Risk tier:** architectural
**Author:** `zoorpha` agent campaign
**ADR:** [ADR-012](../adr/ADR-012-native-mobile-push-notification-contract.md) — remains **`Proposed`** (not modified by this branch)
**Supersedes (candidates only):** the unratified candidate fields in [2026-12-30 #580 push contract preparation](./2026-12-30-issue-580-push-contract-preparation.md)

> **NON-SELF-RATIFICATION BANNER.** This package was authored by the `zoorpha` agent campaign and is **non-self-ratifying**. ADR-012 stays `Proposed` in `docs/adr/` until maintainer (`@senolcolak`, or a delegated human maintainer) **plus** an independent security reviewer **plus** an independent compat reviewer record their approvals in this note's review trail (issue #580 comment and/or GitHub review links recorded below), and an authorized human maintainer merges the approval and updates ADR-012 status. Because `zoorpha` authored both the prep note and staged campaign code, `zoorpha` cannot count as an approver. **No backend or push-proxy native push contract PR may merge while ADR-012 is `Proposed`.**

## What was decided

This note finalizes every wire, storage, lifecycle, payload, and error detail that ADR-012 and ``docs/plans/rustchat-lite/push-notification-contract.md`` left open to #580, and proposes the exact ADR-012 status edit for an authorized commit **after** human approval. Nothing in this branch ratifies ADR-012, authorizes a merge under a `Proposed` ADR, or claims unrun test evidence.

The prep note explicitly left three open question groups for maintainers (plus the Option A profile choice). Their final dispositions are:

| Prep-note open item | Final decision in this package |
|---|---|
| 1. Profile selection (Option A vs proxy-only vs `device_id` prefix) | **Option A**: explicit `AttachDeviceRequest.client_kind` persisted on `user_devices.client_kind` (`"lite"` vs default `'mattermost'`). Proxy `/send` selects payloads with a separate optional `PushRequest.profile = "native_generic_v1"`, driven **only** by stored `client_kind = 'lite'`, never by client-supplied proxy input. |
| 2. Session binding and error semantics | Lite rows bind `session_id = auth.sid` (`Some`, PAT/sid-less → `400`); Lite attach persistence failure returns `503` (`503`/`500` allowed by spec; never silent `200`); session-scoped `DELETE` with exact SQL predicate; send-time DB session guard plus same-transaction cleanup; strict `session_id = auth.sid` target resolution with uniform `404` failures and `401` unauthenticated. |
| 3. Exact wire fields, TTL, and target encoding | Generic strings fixed to `"RustChat"` / `"New RustChat activity"` (no badge, no preview opt-in); `target_ref` = 16 CSPRNG bytes → 22-char unpadded base64url; only SHA-256 hex `token_hash` stored; TTL `LEAST(NOW() + INTERVAL '20 minutes', s.expires_at)`; resolve route `POST /api/v4/push-targets/resolve` returning `channel_id`, `post_id`, `team_id`, `expires_at_ms`. |

Candidate fields from the 2026-12-30 prep note that are **superseded**: illustrative candidate title alternatives (`"RustChat"` is now the sole fixed title, no fallback title); integer `version = 1` as a top-level native profile selector (finalized selector is string `profile = "native_generic_v1"`, while backend→proxy `data.version` stays string `"1"`); optional badge discussion (finalized **no badge key** in v1); 15–30 minute illustrative TTL range (finalized **20 minutes maximum**, capped at session expiry); account/session-generation binding wording (finalized **strict `session_id` UUID binding** to `auth.sid`); and the prep note's fallback suggestion that unknown `client_kind` values select legacy — **any explicit non-null `client_kind` other than `"mattermost"` or `"lite"` returns `400`**, because silently downgrading a Lite client's misspelled profile string to legacy preview push would leak message content.

## Why

The current Mattermost push path puts sender/channel titles, message text, MM-encoded `channel_id`/`post_id`, `sender_name`, `channel_name`, and `server_url` into proxy and provider payloads, and logs 20-character token prefixes plus full push titles. RustChat Lite is a separate messaging-only native client under ADR-011 and needs generic visible alerts without breaking Mattermost clients' J7/E6 wire bytes. Keeping legacy rows and payloads default and adding an explicit persisted opt-in (`client_kind = 'lite'`) keeps per-device behavior deterministic on mixed accounts, survives restarts, and is auditable in SQL. Binding native rows to ADR-008 `user_sessions` rows (via `sid`) and checking that binding directly against Postgres at send time enforces ADR-008 revocation semantics without trusting the up-to-60-second Redis session cache. Alternatives already rejected in ADR-012 or the prep note remain rejected: global generic-only `/send` (breaks MM previews), silent/data-only push (OS background execution not guaranteed), client-controlled `device_id` prefix as the security boundary (Option C, spoofable and hard to migrate), and proxy-only profile selection without per-device storage (cannot distinguish two devices of one user).

---

## Ratification decisions

All field names, strings, routes, status codes, migration columns, TTLs, and test rules below are normative and match `/tmp/g4-push-contract-spec.md` exactly (cross-checked against verified schema and code in the worktree at `b29e1817`).

### 1. Client profile and registration (`/api/v4/users/sessions/device`)

Existing routes in `backend/src/api/v4/users/mod.rs`: `POST` and `PUT` → `attach_device`; `DELETE` → `detach_device`; authentication via `MmAuthUser` (`auth.user_id`, `auth.sid: Option<Uuid>`).

`AttachDeviceRequest` adds only:

```rust
#[serde(default)]
pub client_kind: Option<String>,
```

`AttachDeviceRequest` does **not** set `deny_unknown_fields` (legacy serde behavior preserved).

| `client_kind` JSON value | Server behavior | Stored `user_devices` row | Error / response behavior |
|---|---|---|---|
| Omitted, `null` (`None`), or `"mattermost"` | **Legacy profile.** Existing trim of `device_id`, `parse_mobile_device_id`, `resolve_device_token`, legacy `INSERT INTO user_devices (user_id, device_id, token, platform) ... ON CONFLICT (user_id, device_id) DO UPDATE SET token = $3, platform = $4, last_seen_at = NOW()` unchanged. Request and response wire bytes unchanged. | `client_kind = 'mattermost'` (column default; legacy `INSERT` lists explicit columns so default applies), `session_id = NULL`. | Existing silent DB error behavior **unchanged**: log `warn!` without token/`device_id`, still return `200 {"status":"OK"}`. Success also `200 {"status":"OK"}`. |
| `"lite"` | **Native Lite profile.** (1) Requires `auth.sid == Some(sid)`; `None` (PAT or sid-less token) → `400 Bad Request` (`"session-bound token required for native push"`), no row written. (2) Strict `device_id` check below. (3) Strict token check below. (4) Lite upsert SQL below binding `'lite'` and `sid`. | `client_kind = 'lite'`, `session_id = auth.sid`, `platform` derived from `device_id` (`"android"` or `"ios"`), `token` = trimmed body `token`, `device_id` = canonical `<base>:`. | `200 {"status":"OK"}` **only** after committed successful upsert. DB insert/upsert failure → `AppError::ServiceUnavailable` (**`503`**, spec permits `503`/`500`) — **never** silent `200`. Validation failures → **`400`**, never silent `200`, and errors never echo `device_id` or `token`. |
| Any other explicit non-null string (`""`, `"lite-v2"`, `"foo"`, typos) | Rejected immediately (fail-closed). | None. | **`400 Bad Request`** (`"Unsupported client_kind"`). Never silently downgrade an explicit unknown profile to legacy preview push. |

**Lite `device_id` and token validation (exact):**

- Trim outer whitespace of incoming `device_id` first (empty after trim → `400` as today). After trim, byte length must be `<= 255` (`VARCHAR(255)`).
- Reuse `parse_mobile_device_id` on trimmed `device_id`: derived `platform` must be `"android"` or `"ios"` (`"unknown"` → `400`). Lite client convention uses `android`/`ios` prefixes only.
- Base before the first `:` must be non-empty and contain no whitespace or control characters; there must be **no embedded token after `:`** (`parsed_token.is_empty()` and canonical stored `device_id` ends with `:` with empty suffix, i.e. exact `<base>:`). Because `parsed_token == ""`, `resolve_device_token` falls back to body `input.token`. Body `platform` field remains ignored, as in J7 tests.
- Token: resolved via `resolve_device_token(&parsed_token, input.token.as_deref())`, trimmed, must be `Some`, byte length `1..=255`, and **every byte ASCII graphic `0x21..=0x7e`** (excludes all whitespace and control characters). Otherwise `400`.
- Logs in `attach_device` / `attach_lite_device` log only `user_id`, `platform`, `body_len`/`device_id_len`, `has_token`, `rows_affected`, and non-sensitive `error` Display (SQLx error Display does not print bound parameter values). Never log raw `device_id` — legacy MM `device_id` values such as `android_rn-v2:<token>` embed the push token.

**Lite upsert SQL (exact):**

```sql
INSERT INTO user_devices (user_id, device_id, token, platform, client_kind, session_id)
VALUES ($1, $2, $3, $4, 'lite', $5)
ON CONFLICT (user_id, device_id)
DO UPDATE SET token = EXCLUDED.token, platform = EXCLUDED.platform,
              client_kind = 'lite', session_id = EXCLUDED.session_id, last_seen_at = NOW()
```

Why this upsert shape: `UNIQUE(user_id, device_id)` keeps user A and user B rows independent even if they present identical `device_id` strings; a re-login or token rotation on the same installation re-attaches the same per-install `device_id` and cleanly rotates `token`, `session_id`, `platform`, and `last_seen_at` to the new active session. Conversely, session-scoped detach (next section) guarantees session S2's logout never deletes session S1's Lite row.

**Lite client `device_id` convention:**

- Android: `android_lite_<32 lowercase hex>:`
- iOS: `ios_lite_<32 lowercase hex>:` (core also normalizes 36-char hyphenated UUID input by stripping `-` and lowercasing hex).
- `<32hex>` is a **per-install random UUID simple hex** generated once and stored locally for that device installation. It is **not** a push token or credential, never changes on token rotation, and keeps `device_id` independent of the secret push token.
- Uniqueness per app installation prevents two phones/tablets of the same user from overwriting each other under `UNIQUE(user_id, device_id)`. The `android_lite_`/`ios_lite_` namespace avoids colliding with Mattermost mobile IDs such as `android_rn-v2:<token>` (which also embed the token after `:`, whereas Lite's `<base>:` carries none).

### 2. Capability advertisement and unsupported legacy server safety (ADR-010 alignment)

- Endpoint: existing `GET /api/v4/config/client?format=old` (`legacy_config` in `backend/src/api/v4/config_client.rs`). Insert into the legacy map:
  **`"NativePushProfile": "true"`** — string `"true"` (matching the existing string flag convention parsed by `ClientCapabilities`).
- Core (`mobile/core/src/capabilities.rs`): `pub fn native_push_profile_enabled(&self) -> bool { self.flag("NativePushProfile") }`. Leave the `feature_enabled` whitelist unchanged (its test asserts unknown feature names return `false`). UniFFI exports `native_push_profile_supported(config_bytes: Vec<u8>) -> bool` returning `ClientCapabilities::from_json(...).map(|c| c.native_push_profile_enabled()).unwrap_or(false)` — any JSON parse failure returns `false`.
- **Client attach rule:** Lite attempts device attach with `client_kind = "lite"` **only** after verifying `native_push_profile_enabled()` is true on the **canonical configured server origin** (never on a redirect or push-supplied host).
  - Older servers lacking `NativePushProfile`, values other than `"true"`, or config parse failures → capability returns `false` → Lite push state becomes **`unsupported_server` (`UnsupportedServer`)** with an honest UI message that native push requires server native push support. It **disables push and makes zero attach calls**. It never falls back to legacy attach or preview pushes.
  - **Why zero attach calls is a security invariant:** pre-#580 servers ignore unknown JSON fields (`client_kind` is ignored by old `AttachDeviceRequest` serde deserialization) and would persist the row as a legacy device — which then receives sender names and message previews. Because old servers omit `NativePushProfile`, the client-side gate guarantees Lite **never sends attach to an old server in the first place**, so an old server can never register a Lite row as legacy. (For a server binary **downgrade after rows already exist**, see §4 downgrade hazard and the mandatory rollback runbook — the client gate only stops new attaches.)

**ADR-010 compatibility-honesty disposition:**

ADR-010 requires that advertised support be honest and test-backed and that Mattermost feature claims derive from `backend/compat/capabilities.json`. `NativePushProfile` complies with that rule rather than bypassing it:

| Rule / surface | Disposition | Evidence / gate |
|---|---|---|
| Nature of `NativePushProfile` | A **RustChat-native protocol-version string flag** on `legacy_config` (which already emits explicit non-MM feature strings), not a Mattermost feature-map boolean. Advertised `"true"` **only** by a server binary that includes the complete #580 native profile implementation and its contract tests. Never advertise it behind an unimplemented stub or while resolve/send paths are incomplete. | `config_client.rs` unit assertion (`config["NativePushProfile"] == "true"`) plus #580 native push contract tests (`api_v4_native_push_contract`) covering attach, lifecycle, resolve, and payload privacy before merge. |
| `backend/compat/capabilities.json` `features` map | **Unchanged — remains 16 keys.** `mm_compat_version` and `CLIENT_CONFIG_FIELDS` **unchanged**. | `cargo test` in `mattermost_compat::capabilities`; manifest validator (`validate_capabilities.py` / CI `Compatibility Complete`). |
| `feature_enabled("NativePushProfile")` in `mobile/core` | Remains **`false`** (whitelist untouched); only `native_push_profile_enabled()` reads the new string flag. | `mobile/core/tests/capabilities.rs` tests. |
| `PushNotificationContents` | Remains **`"full"`** for Mattermost clients (`config_client.rs` line ~476). Native generic content is selected per registered Lite device, never by flipping `PushNotificationContents` globally. | `config_client.rs` tests + `j7_push_contract.rs`. |
| Legacy device `route_overrides` (`POST`, `PUT`, `DELETE /users/sessions/device`) | Remain **`partial`** with **`enforced: false`** and their existing reasons/contract tests. Specifically the pinned `POST /users/sessions/device` entry stays `Partial` and unenforced (`route_overrides_parse` test in `backend/src/mattermost_compat/capabilities.rs` asserts `status == Partial`, non-empty reason, `replaces.is_none()`, `!enforced`). Their `reason` text may be updated only if needed to stay truthful about additive optional `client_kind`, without changing `status`/`enforced` or the `POST` contract-test pin. | `cargo test mattermost_compat::capabilities` (`route_overrides_parse`). |
| New `POST /push-targets/resolve` route in manifest | ADR-010 treats routes absent from `route_overrides` and present in the router as implemented **only when a contract test exists**. Either keep it as an implemented route backed by `backend/tests/api_v4_native_push_contract.rs` and regenerate/check compatibility views per CI, **or**, if `route_overrides` is touched, add an entry following exact `RouteOverride` fields: `status: "partial"` (or manifest-valid status per policy), `enforced: false`, non-empty `reason` explicitly mentioning native Lite opaque push target resolution and session binding and remaining review scope, and `contract_test` naming `api_v4_native_push_contract` resolve test. Never modify the pinned `POST /users/sessions/device` override shape. | `backend/compat` parity/golden checks, `tools/mm-compat` checks, `docs/reference/compatibility-matrix.md` consistency check if manifest/docs views are affected. Compat reviewer chooses and signs off. |

**Compat co-approval gate:** all touches to `backend/src/api/v4/**` (`config_client.rs`, `users/sessions.rs`, `mod.rs`, new `push_targets.rs` and route mount) and any touch to `backend/compat/capabilities.json` require explicit **compat-reviewer co-approval**. Per `.governance/agent-contracts.yml`, `backend/src/api/v4/**` and `backend/src/mattermost_compat/**` are gated; a `zoorpha` author identity cannot supply that approval.

### 3. Detach semantics (session-scoped for Lite, unchanged for legacy)

`DetachDeviceRequest { pub device_id: String }` is unchanged on the wire (`{"device_id":"<base>:"}`). As today, the server binds `input.device_id` without adding new trimming to the legacy path (Lite clients always send canonical `<base>:` with no outer whitespace). Handler executes:

```sql
DELETE FROM user_devices
WHERE user_id = $1 AND device_id = $2
  AND (client_kind IS DISTINCT FROM 'lite' OR session_id = $3)
```

Bindings: `$1 = auth.user_id`, `$2 = input.device_id`, `$3 = auth.sid` (`Option<Uuid>`, bound as nullable `UUID`).

| Caller / row | Outcome |
|---|---|
| Legacy row (`client_kind = 'mattermost'`, `session_id IS NULL`) | `client_kind IS DISTINCT FROM 'lite'` is true → detached by owner `user_id` exactly as today (including session-token or sid-less/PAT callers on legacy rows). Legacy detach behavior unchanged. |
| Lite row owned by session S1, caller authenticated with session S1 (`auth.sid = S1`) | `session_id = $3` true → row deleted; caller's matching `native_push_targets` cleanup happens via revocation or `ON DELETE CASCADE` / tx hooks (note: detach alone removes the device row and stops future push fan-out to it immediately). |
| Lite row owned by session S1, caller is session S2 of the **same** user | `session_id = $3` false → **row survives**. Session S2 cannot detach session S1's device. |
| Lite row owned by session S1, caller is sid-less / PAT (`auth.sid = NULL`) | `session_id = NULL` comparison is not true → **row survives**. A PAT cannot detach a user's interactive Lite session device. |
| Unknown `device_id`, wrong user, or already-detached row | 0 rows deleted → still **`200 {"status":"OK"}`** (idempotent, no existence oracle). |

Cross-account isolation also holds because `$1 = auth.user_id`: user A can never delete user B's row even with an identical `device_id` string.

### 4. Database schema, rollback safety, and downgrade hazard

New migration: **`backend/migrations/20261231000001_lite_native_push.sql`** (expand-only; code uses runtime `sqlx::query`/`query_as`, so no `.sqlx` offline cache regeneration is required). Exact DDL:

```sql
ALTER TABLE user_devices ADD COLUMN IF NOT EXISTS client_kind VARCHAR(32) NOT NULL DEFAULT 'mattermost';
ALTER TABLE user_devices ADD COLUMN IF NOT EXISTS session_id UUID NULL REFERENCES user_sessions(id);

CREATE INDEX IF NOT EXISTS idx_user_devices_session_id ON user_devices (session_id) WHERE session_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS native_push_targets (
    token_hash CHAR(64) PRIMARY KEY,
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    session_id UUID NOT NULL REFERENCES user_sessions(id) ON DELETE CASCADE,
    channel_id UUID NOT NULL,
    post_id UUID NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_native_push_targets_user_expiry ON native_push_targets (user_id, expires_at);
```

Schema notes for DB review:

- `native_push_targets` has no raw `target_ref` column and no channel/post/user names — only `token_hash` plus internal UUIDs and timestamps. `channel_id` and `post_id` intentionally have no extra FKs beyond column types (post/channel lifecycle authorization is enforced at resolve time by live queries, and rows expire within 20 minutes); `user_id` and `session_id` cascade on hard delete. `user_devices.session_id` references `user_sessions(id)` with default FK action (no cascade specified in DDL): revocation uses soft updates (`revoked_at`) and explicit in-transaction deletes remove `user_devices` rows.
- Index `(user_id, expires_at)` supports bounded opportunistic cleanup per user on mint; partial index on `user_devices (session_id) WHERE session_id IS NOT NULL` keeps session cleanup off legacy rows and out of general index size.

**Rollback/schema compatibility vs binary downgrade — honest security analysis:**

1. **What is safe:** the migration is expand-only. Legacy rows backfill `client_kind = 'mattermost'` and `session_id = NULL`, which the legacy path treats identically. Pre-#580 backend code `INSERT INTO user_devices (user_id, device_id, token, platform) VALUES ...` names explicit columns, so a new `NOT NULL` column with default `'mattermost'` does **not** break old-binary inserts. Dropping the added columns/table restores prior schema (exact DDL in the runbook section).
2. **Critical downgrade hazard (server binary rolled back to pre-#580 while DB rows remain):** pre-#580 `get_user_devices` queries `user_devices` by `user_id` with **no `client_kind` filter** (legacy query selects device `token`/`platform` for the user). Therefore, if the backend binary is downgraded to pre-#580 **while `client_kind = 'lite'` rows still exist in `user_devices`**, the old binary **will treat those Lite tokens as legacy devices and send legacy preview pushes** (title, message preview, `channel_id`, `post_id`, sender/server metadata, and even call payloads) to Lite devices! Simply dropping columns in a schema rollback makes this **worse**: dropping `client_kind` and `session_id` erases the discriminator, leaving Lite tokens indistinguishable from legacy rows permanently.
3. **Mitigation (a) — what the client capability gate does and does not do:** after downgrading the server binary, `GET /api/v4/config/client?format=old` from the old binary no longer contains `"NativePushProfile": "true"`, so Lite clients stop attaching **new** tokens on their next config sync and report `unsupported_server`. That does **not** remove Lite rows already in `user_devices`, which remain deliverable by the old binary until sessions expire or detach.
4. **Mitigation (b) — mandatory runbook step (recommended decision for maintainers):** server rollback to a pre-#580 binary **must** run the Lite row cleanup SQL **before starting the old binary against the database** (exact SQL and verification steps in the [Operator rollback and server-downgrade runbook](#operator-rollback-and-server-downgrade-runbook) below):
   `DELETE FROM user_devices WHERE client_kind = 'lite';` plus `DELETE FROM native_push_targets;`. Only legacy `'mattermost'` rows remain for the old binary, so old-binary preview behavior on legacy devices is preserved while Lite devices receive nothing from the downgraded server. Operators should also announce that Lite users must re-enable/attach native push after rolling back forward to a #580 binary.

### 5. Lifecycle and invalidation (session-bound, ADR-008 aligned)

Two defense-in-depth layers are both mandatory. Layer A alone stops unauthorized sends; Layer B bounds table growth and removes stale rows atomically with session state changes.

#### Layer A — authoritative send-time DB guard in `get_user_devices`

`DeviceInfo` extends with `pub client_kind: String` and `pub session_id: Option<Uuid>` (`backend/src/services/push_notifications.rs`). Exact query logic (spec §4A):

```sql
SELECT d.token, d.platform, d.client_kind, d.session_id
FROM user_devices d
JOIN users u ON u.id = d.user_id AND u.is_active = true AND u.deleted_at IS NULL
LEFT JOIN user_sessions s ON s.id = d.session_id
WHERE d.user_id = $1 AND d.token IS NOT NULL
  AND (
    (d.client_kind <> 'lite' AND d.session_id IS NULL)
    OR (d.client_kind = 'lite' AND d.session_id IS NOT NULL
        AND s.revoked_at IS NULL AND s.expires_at > NOW()
        AND s.token_version = u.token_version)
  )
```

(`SystemRepository::get_user_devices` stays untouched unless compile requires otherwise.) For active, non-deleted users, legacy rows (`client_kind <> 'lite' AND session_id IS NULL`) are selected and delivered **identically** to today. The shared `JOIN users` clause also stops legacy rows belonging to deactivated (`is_active = false`) or soft-deleted (`deleted_at IS NOT NULL`) users from receiving push — a deliberate ADR-008-consistent offboarding tightening (pre-#580 legacy `get_user_devices` did not join `users`); active-user J7 expectations are unchanged and J7 regression tests confirm this.

**Why the query-time DB guard is authoritative (not optional belt-and-suspenders):**

- **Natural session expiry has no background sweeper:** nothing periodically deletes or marks expired `user_sessions` rows revoked (`expires_at <= NOW()` rows simply remain in the table). Cleanup hooks on logout/revoke therefore never fire for purely expired sessions. Only checking `s.expires_at > NOW()` at send time (and at target mint/resolve) blocks natural expiry.
- **Soft revocation and version fences persist:** ADR-008 revokes by setting `revoked_at` and/or incrementing `users.token_version` (`ver`/`token_version` snapshot on `user_sessions`). Soft-revoked session rows remain in `user_sessions`; only checking `s.revoked_at IS NULL` and `s.token_version = u.token_version` excludes them. `LEFT JOIN` + `d.session_id IS NOT NULL` ensures a dangling `session_id` cannot match a native row (NULL join fields fail the native predicate).
- **Zero cleanup race and zero Redis cache staleness window:** ADR-008 HTTP session checks use Redis `sess:{sid}` and `uver:{user_id}` with a default **60 s** cache TTL when pub/sub eviction is delayed or missed. This `get_user_devices` query reads **PostgreSQL directly on every fan-out** and never consults Redis session caches, so a revoked/expired/version-bumped session or deactivated/deleted user is excluded from push fan-out **immediately (0 s push cache window, stronger than the HTTP 60 s cache window)**, even if transaction cleanup was bypassed or rows were manually re-inserted.
- **Target-mint TOCTOU closure:** native target mint uses an atomic conditional `INSERT ... SELECT` so a session revoked between device selection and target insert still produces **zero** target row and **zero** push:

```sql
INSERT INTO native_push_targets (token_hash, user_id, session_id, channel_id, post_id, expires_at)
SELECT $1, $2, $3, $4, $5, LEAST(NOW() + INTERVAL '20 minutes', s.expires_at)
FROM user_sessions s
WHERE s.id = $3 AND s.user_id = $2 AND s.revoked_at IS NULL AND s.expires_at > NOW()
```

If `rows_affected() == 0` (session concurrently revoked/expired or `sid` mismatch), native send for that device is skipped (`continue`), never sent with `target_ref = None` as a fallback.

#### Layer B — transactional row/target cleanup on session mutations

Cleanup **must** execute inside the **same PostgreSQL transaction** as the session `UPDATE` (DB repository layer), **not** in Redis publish helpers. Reason: `backend/src/services/session_revocation.rs` deliberately publishes the Redis revocation tombstone **before** writing the DB row update (lines ~35–40, so tokens cannot remain valid during an in-flight revocation if the DB write fails). Putting push-row `DELETE`s in Redis publish helpers would either run outside the DB transaction, roll back independently of the session commit, or never run when publish fails before DB commit.

Shared helper (e.g. `delete_session_bound_push_rows_tx` in `session_repository.rs`) executes, for non-empty bound `sids` (an empty slice is a no-op; legacy rows have `session_id IS NULL` so `= ANY($1)` can never match them):

```sql
DELETE FROM user_devices WHERE session_id = ANY($1);
DELETE FROM native_push_targets WHERE session_id = ANY($1);
```

| Mutation function | File | Required transactional cleanup |
|---|---|---|
| `revoke_session` | `backend/src/repositories/session_repository.rs` | Convert current autocommit single `UPDATE` into a small transaction wrapping the `UPDATE` plus `DELETE` for `[sid]` (when `rows_affected > 0`, or unconditional for `[sid]`), then commit — so logout-this-session is atomic. |
| `revoke_all_and_bump` | same | Inside existing tx, pass collected active/revoked `sids` to delete matching `user_devices` and `native_push_targets` before `tx.commit()`. |
| `bump_version_and_revoke_all_tx` | same | Caller-owned tx: add `RETURNING id` (or query active sids before `UPDATE`) to collect `revoked_sids`, then delete push rows for `revoked_sids` in the same tx. Covers password changes and admin password resets that call this helper. |
| `update_role_and_revoke_all_tx` | same | Same: collect revoked session IDs via `RETURNING id` and delete their push rows in the role-change tx (role changes also bump `token_version` and revoke sessions). |
| `deactivate_user_and_revoke_sessions` and `soft_delete_user_and_revoke_sessions` | `backend/src/repositories/admin_repository.rs` | Inside their existing transactions, delete user-wide native-bound rows: `DELETE FROM user_devices WHERE user_id = $1 AND session_id IS NOT NULL` and `DELETE FROM native_push_targets WHERE user_id = $1`. Preserves legacy `session_id IS NULL` device rows while stronger user-wide native cleanup matches admin offboarding. Send-time guard independently blocks immediately. |

Additional bounded hygiene without a background job (ADR-011 forbids background polling/new infra): on native target mint for `user_id`, run opportunistic cleanup bounded by the `(user_id, expires_at)` index:

```sql
DELETE FROM native_push_targets
WHERE user_id = $1
  AND (expires_at <= NOW()
       OR session_id IN (SELECT id FROM user_sessions WHERE revoked_at IS NOT NULL OR expires_at <= NOW()));
```

Native token invalidation cleanup on provider rejection: on `410` or recognized invalid-token response, delete only the exact dead token for that user and profile (`DELETE FROM user_devices WHERE user_id = $1 AND token = $2 AND client_kind = 'lite'`), so a concurrently rotated row with a new token is never deleted. Legacy invalid-token deletion (`delete_invalid_device`) is unchanged for legacy devices.

#### Call / VoIP exclusion for native Lite v1

- Native Lite v1 is **messaging-only** (ADR-011: "Voice is not a Lite feature. It is a separate post-Lite ADR and build profile (#584)"). Lite shells have **no CallKit / PushKit / VoIP token surface**, and legacy VoIP payloads carry caller name (`"Incoming call from <caller>"`, `caller_name`, `call_id`, etc.) and use `apns-push-type: voip`.
- Backend `send_native_to_user` skips call notifications for `client_kind = 'lite'` devices (`data.sub_type == "calls"` or `data.type == "call"`), logging only a non-sensitive skip count. In the staged fan-out flow `send_call_ringing_notification` → `send_push_to_user` partitions `get_user_devices` into native vs legacy rows; native rows route to `send_native_to_user` (which returns 0 for calls) and legacy rows run the unchanged legacy loop — verify `send_call_ringing_notification` has no separate unfiltered `user_devices` query that could bypass this partition.
- Defense in depth at proxy: `profile = "native_generic_v1"` with `type == "call"` or `data.sub_type == "calls"` returns **400** before any provider call. Legacy VoIP behavior for Mattermost devices is unchanged. Audio-only voice remains deferred to **#584** under a separate ADR.

#### Queued provider delivery limitation (mandatory honest disclosure)

Once push-proxy has handed a message to APNs or FCM, logout, revocation, password change, or account switch **cannot recall or unsend** messages already queued or delivered by Apple/Google. Native v1 mitigates the privacy impact of this unavoidable fact with three controls: (1) displayed content is always the fixed non-sensitive strings (`"RustChat"` / `"New RustChat activity"`), so a late-arriving banner leaks no message or sender data; (2) a tap after logout/revocation fails local gate or server resolve (404 / inactive session) and lands on the safe default channel list, never exposing the target; (3) new sends stop immediately via the send-time DB guard. Product and operator documentation (`push-notification-contract.md` / `docs/admin/push-notifications.md` / release notes) must state plainly that already-queued notifications may still arrive after logout and must **not** promise instant recall of delivered notifications.

### 6. Opaque routing reference and resolution

#### Reference generation, storage, and non-correlation

- Generation: **16 bytes from a CSPRNG** (`rand::rngs::OsRng.fill_bytes` via `RngCore`, backend `rand = "0.8"` already present), encoded with `base64::engine::general_purpose::URL_SAFE_NO_PAD` (`base64 = "0.22.1"` already present) → **exactly 22 characters**, strict alphabet `[A-Za-z0-9_-]`, **128 bits of entropy**. Raw refs are therefore non-sequential, unguessable, and non-enumerable.
- Storage: DB stores **only lowercase hex SHA-256** of the raw ref as `token_hash` (64 hex chars, `CHAR(64)` PRIMARY KEY, via `hex` + `sha2`). **Raw `target_ref` is never persisted in any table and never logged.** A leak of `native_push_targets` alone does not reveal raw refs that can be replayed from a captured notification.
- Fresh per push: a **fresh random ref is minted for each native push target** (not a deterministic HMAC of post/channel, and not a stable per-user or per-channel token). Two pushes about the same post carry unrelated 22-char strings, so Apple/Google and lock-screen history cannot correlate notifications by shared target ID, and payloads contain **no raw `channel_id` or `post_id`**. (Primary key is `token_hash`, not `(user_id, post_id)`; multiple active refs to the same target coexist and each expires independently.)

#### TTL: 20 minutes maximum, capped at session expiry, reusable until expiry/revoke

Exact SQL expression: **`LEAST(NOW() + INTERVAL '20 minutes', s.expires_at)`** using the bound `user_sessions` row's `expires_at`.

- **Why 20 minutes (within the prep note's 15–30 minute range):** bounds the window in which a stale notification can still resolve a thread after the user has navigated elsewhere, while comfortably surviving ordinary phone screen-lock, pocket, meeting, or notification-shade delays where a 15-minute ceiling would prematurely invalidate legitimate taps. Capping at `s.expires_at` guarantees a ref can never outlive its session's own expiry (and resolve additionally checks session expiry and revocation directly).
- **Reusable, not single-use:** resolving a ref **does not delete or burn the row**. Re-tapping the same notification after app backgrounding, rotation, or an interrupted cold start works until the 20-minute TTL/session expiry or session revocation. Single-use burning was rejected because first tap racing a cold start or a user re-tapping a notification center item would produce spurious 404s. Residual exposure of reuse is bounded: refs carry 128-bit unguessable entropy, require a live authenticated session matching **both** `user_id` and `session_id`, never authorize data access by themselves, and expire within 20 minutes.

#### Resolve endpoint: `POST /api/v4/push-targets/resolve`

Exact route is **`POST /api/v4/push-targets/resolve`** (not GET and not a query-string URL — avoiding URLs in refs also prevents scheme/host injection). Mounted under the v4 router with the small `DefaultBodyLimit` (like `push_targets::router()` merged in `backend/src/api/v4/mod.rs`), `MmAuthUser` extractor.

- **Request body:** JSON `{"target_ref": "<ref>"}` (`ResolveTargetRequest { target_ref: String }`).
- **Response `200` body (exact four keys, no `target_ref` echo):**

  ```json
  {
    "channel_id": "<encode_mm_id(channel_uuid)>",
    "post_id": "<encode_mm_id(post_uuid) or empty string>",
    "team_id": "<encode_mm_id(team_uuid) or empty string for DM/group>",
    "expires_at_ms": 1760000000000
  }
  ```

  | Key | Type | Exact value rule |
  |---|---|---|
  | `channel_id` | string | `encode_mm_id(t.channel_id)` (canonical 26-char MM ID). |
  | `post_id` | string | `encode_mm_id(post_uuid)` when `t.post_id` is `Some`; **`""`** (empty string) when `post_id` is NULL. |
  | `team_id` | string | `encode_mm_id(c.team_id)` for regular channels; **`""`** (empty string) for **DM/group** channels (`c.type` `"direct"` or `"group"`). Matches the v4 channel serializer `mappers::From<Channel> for mm::Channel` (`backend/src/mattermost_compat/mappers.rs:259-262`: `ChannelType::Direct \| ChannelType::Group => String::new()`), which keeps `team_id` aligned with MM `"D"`/`"G"` channel types and `mobile/core` `Channel::try_from` / `normalize_mm_id` semantics. (DB `channels.team_id` is `UUID NOT NULL`, so the string `""` is produced at serialization, never a DB NULL.) |
  | `expires_at_ms` | integer (`i64`) | Epoch milliseconds of `t.expires_at` (`expires_at.timestamp_millis()`). Returned from server state, never taken from the push's untrusted claims. |

- **Error semantics (no existence/account/session oracle):**

  | Condition | HTTP status | Notes |
  |---|---|---|
  | Unauthenticated (missing/invalid/expired JWT, inactive user rejected by `MmAuthUser` extractor) | **`401 Unauthorized`** | Standard v4 auth extractor rejection before handler logic. |
  | Malformed JSON syntax or missing/wrong-type `target_ref` field | **`400 Bad Request`** | Only syntactically invalid request shape (spec §5). `{"target_ref": ""}` is valid JSON shape and therefore returns **404**, not 400. |
  | `auth.sid` is `None` (sid-less token / PAT calling with otherwise valid auth) | **`404 Not Found`** | Uniform with all other ref rejections (spec §5 step 1 and §8 test 6: PAT resolve → 404). `auth.sid` must be `Some`. |
  | Malformed `target_ref`: empty (`""`), byte length `> 128`, or any byte outside ASCII alphanumeric `[A-Za-z0-9]` or `-` or `_` (e.g. `"https://evil"`, spaces, control chars) | **`404 Not Found`** | Never 400 for bad ref value — avoids distinguishing format errors from unknown refs. |
  | Unknown `token_hash` (no DB row) | **`404 Not Found`** | Lookup by lowercase hex SHA-256 of presented ref. |
  | Expired target (`t.expires_at <= NOW()`) | **`404 Not Found`** | TTL or session-cap expiry. |
  | Wrong user (`t.user_id != auth.user_id`) | **`404 Not Found`** | Cross-account ref is indistinguishable from unknown ref. |
  | Wrong session (`t.session_id != auth.sid`) | **`404 Not Found`** | Strict session binding: a different session S2 of the same user gets 404 for a ref minted under S1. |
  | Session revoked (`s.revoked_at IS NOT NULL`), session expired (`s.expires_at <= NOW()`), or session `token_version != u.token_version` | **`404 Not Found`** | Checked by direct SQL join on `user_sessions s` and `users u`. |
  | User deactivated (`u.is_active = false`) or soft-deleted (`u.deleted_at IS NOT NULL`) | **`404 Not Found`** | Also already rejected by `MmAuthUser` DB-authoritative checks in normal flow; repeated in query. |
  | Channel missing, archived (`c.is_archived = false` required), or deleted (`c.deleted_at IS NULL` required) | **`404 Not Found`** | Verified schema: `channels` has both `is_archived` and `deleted_at`. |
  | Caller not a member in `channel_members` for `t.channel_id` | **`404 Not Found`** | Membership in `channel_members` is authoritative for DM/group privacy too — never rely on team membership for DMs. |
  | `t.post_id IS NOT NULL` and post missing, `p.channel_id != t.channel_id`, or soft-deleted | **`404 Not Found`** | **Verified post soft-delete column is `posts.deleted_at TIMESTAMPTZ` (`p.deleted_at IS NULL`)**, not `delete_at` (`20260121000003_channels.sql` line 48 and later migrations use `deleted_at`). |

- **Strict session binding trade-off (explicit decision):** because `t.session_id = auth.sid` is enforced, a second active session of the same user (e.g. tablet or new login after re-auth) **cannot** resolve a ref minted for session S1. If S1 logged out or was revoked, the user must open the app and navigate normally rather than having a stale notification from an ended session deep-link into a different, newly authenticated session. This preserves ADR-008's per-session revocation boundary ("logout kills exactly one session") all the way into push routing: a tablet staying logged in never inherits routing tokens from a phone that logged out, and a logged-out phone's stale notification never routes using a different session.
- **Client-side verification chain on tap:** delivery and tap are never authorization. The client (1) checks the candidate against the configured server origin and account (never sends a ref to a different origin or after switching accounts), (2) runs local `gate_push_target` (core `evaluate_push_target`) with expected origin/account, trusted local clock, and server-returned `expires_at_ms` (before resolve it uses conservative local bounds; after resolve it re-gates with server `expires_at_ms`), (3) sends `POST /api/v4/push-targets/resolve` with its session bearer token to the configured origin, (4) parses the bounded response (`parse_resolved_push_target`, ≤16 KiB, `normalize_mm_id` on non-empty IDs, `expires_at_ms > 0`), and (5) **fetches channel/post through the normal authenticated v4 API**, where current server authorization is authoritative. Any non-200, local gate failure, or account-switch race falls back deterministically (see §9).

### 7. Proxy contract, provider payloads, HMAC, and credentials

#### Proxy `/send` request extensions and fail-closed validation

In `push-proxy/src/main.rs`:

```rust
// on PushRequest
#[serde(default)]
pub profile: Option<String>,

// on PushData
#[serde(default, skip_serializing_if = "Option::is_none")]
pub target_ref: Option<String>,
```

Legacy requests without `profile` (`None`) behave **byte-identically** to today. `fcm::PushPayload` / legacy `build_fcm_message_payload` stay untouched for legacy; native payloads use dedicated native builders.

Validation (helper in `push-proxy/src/profile.rs`, runs in `/send` handler after HMAC auth and before provider dispatch):

| Input on `profile = Some(p)` | Result |
|---|---|
| `p != "native_generic_v1"` (including `""`, `"legacy"`, `"NATIVE_GENERIC_V1"`) | **`400 Bad Request`** (`"unknown push profile"`). |
| `notification_type == "call"` **or** `request.data.sub_type.as_deref() == Some("calls")` | **`400 Bad Request`** (no call/VoIP fields on native profile). |
| `target_ref = Some(r)` with byte length outside `1..=128` or any byte outside ASCII alphanumeric / `-` / `_` | **`400 Bad Request`**. |
| `profile` absent or JSON `null` (`None`) | Legacy path, including legacy calls and preview fields. |

Backend→proxy native envelope (`NativeProxyPayload` in `backend/src/services/native_push.rs` — a **separate struct** so legacy `PushProxyPayload` serialization is 100% untouched and stays byte-identical):

- Top-level keys: `token` (device token), `title: "RustChat"`, `body: "New RustChat activity"`, `platform` (`"android"` or `"ios"`), `type: "message"`, `profile: "native_generic_v1"`, `data`.
- `data` keys: `channel_id: ""` and `post_id: ""` (always **empty strings**, never raw IDs), `type: "message"`, `version: "1"`, and `target_ref` only when a target was minted (`skip_serializing_if = "Option::is_none"`). `sender_name`, `channel_name`, and `server_url` are absent entirely.
- Proxy ignores `data.channel_id`, `data.post_id`, `data.type`, and `data.version` on the native profile and reads only validated `data.target_ref` plus hardcoded generic strings.

#### Hardcoded provider payloads (canary-proof)

Proxy builds native provider payloads **exclusively from hardcoded `"RustChat"` and `"New RustChat activity"` and optional validated `target_ref`**. It ignores incoming `request.title`, `request.body`, `request.data.channel_id`, `post_id`, `sender_name`, `channel_name`, `server_url`, `type`, `version`, etc. A canary test passes `title = "CANARY_SECRET"`, canary body, and canary sender/channel/URL strings through the native `/send` path and asserts **zero canary characters** appear anywhere in the serialized FCM HTTP v1 JSON or APNs JSON.

**Exact FCM HTTP v1 message JSON** (proxy `fcm.rs` native builder — all `data` values strings):

```json
{
  "message": {
    "token": "<device-token>",
    "notification": {"title": "RustChat", "body": "New RustChat activity"},
    "data": {"target_ref": "<ref-if-present>"},
    "android": {
      "priority": "high",
      "notification": {
        "sound": "default",
        "channel_id": "rustchat_generic",
        "visibility": "private"
      }
    }
  }
}
```

- Omit the entire `"data"` map when `target_ref` is `None` (preferred over empty `{}`). When present, `target_ref` is a JSON string (FCM HTTP v1 `data` map is string→string only).
- Omit `click_action` deliberately so a notification tap opens the app's default launcher activity `MainActivity` with `target_ref` delivered in the launch intent's `data` extras (no custom deep-link activity or URL handler surface).
- `android.notification.channel_id` is fixed to `"rustchat_generic"` (app creates this channel with default sound and no preview text), `sound` is `"default"`, `android.priority` is `"high"`, and `visibility` is `"private"` (hides notification content on secure lockscreens under Android semantics).
- Never include `badge`, `content-available`, `mutable-content`, `is_crt_enabled` booleans, or any call/VoIP keys.

**Exact APNs JSON and headers** (proxy `apns.rs` native alert builder — alert push only, no silent push):

```json
{
  "aps": {
    "alert": {"title": "RustChat", "body": "New RustChat activity"},
    "sound": "default"
  },
  "target_ref": "<ref-if-present>"
}
```

- Omit top-level `"target_ref"` when `None`.
- **NO `badge`, NO `content-available`, NO `mutable-content`, NO `thread-id`**, and no `channel_id`, `post_id`, `server_url`, `sender_name`, `type`, or `version` keys. Absence of `content-available` means iOS treats it strictly as a visible user alert, never a silent background wake.
- HTTP/2 headers: **`apns-push-type: alert`** and **`apns-priority: 10`** (visible alert with immediate priority), plus `apns-topic` resolved from server configuration only and `authorization: bearer <APNs JWT>`. Never `apns-push-type: voip` on this path.

#### Token boundary, backend send path, and fallback prohibition

- **Where the device token legitimately goes:** push-proxy requires `token` to route to APNs/FCM. It travels inside the **HMAC-signed backend→proxy JSON envelope** over TLS/internal network and in OS-level addressing only: FCM HTTP v1's required `message.token` field (HTTPS request to Google) and APNs HTTP/2 device URL path `/3/device/<token>` (HTTPS request to Apple). It must **never** appear in notification title/body, `aps` custom keys, FCM custom `data` values, deep-link URLs, app-visible extras, or logs. The OS/provider APIs require this addressing placement; putting the token in extra custom payload fields is forbidden.
- **Backend native send path:** `send_push_to_user` partitions `get_user_devices` results into legacy (`client_kind != "lite"`) and native (`client_kind == "lite"`). Legacy devices run the exact existing loop (`send_push_notification` → legacy proxy builder → legacy direct FCM fallback, existing invalid-token deletion, unchanged `PushProxyPayload` bytes). Native devices with `session_id = Some(sid)` mint a ref per session (only if channel/post IDs from `data` parse via `parse_mm_or_uuid`; if `channel_id` is missing/unparseable, send the generic native alert with `target_ref = None`) and POST `NativeProxyPayload` via the existing HMAC signing convention to `{RUSTCHAT_PUSH_PROXY_URL}/send`.
- **No legacy preview fallback for native:** native Lite devices **never** fall back to the backend's legacy direct-FCM `build_fcm_message` preview builder. Native delivery is **push-proxy only**; if `RUSTCHAT_PUSH_PROXY_URL` is unset/empty, backend logs a non-sensitive warning (user_id and device count only) and skips native delivery, returning native proxy-delivered count `0`. Inside push-proxy, native iOS (`platform = "ios"` with `profile = "native_generic_v1"`) is routed **only** to APNs when `apns_client` is configured; if APNs is **not** configured on the proxy, the proxy returns **`503` APNS not configured** and makes **zero** provider calls (it never sends raw APNs device tokens to FCM and never invokes the legacy FCM preview builder). This prevents a spurious FCM `INVALID_ARGUMENT` response from causing backend invalid-token cleanup to delete a still-valid APNs registration row. Separate `send_native_fcm_push` / `send_native_apns_push` helpers keep legacy builders unreachable from native routes.

#### HMAC authentication (preserved verbatim) and honest rate-limit / replay limits

HMAC envelope is **unchanged** from current `push-proxy/src/main.rs` and `push_notifications.rs`:

- Signed string: `"{timestamp}:{nonce}:{sha256_hex_lowercase(body_bytes)}"`, HMAC-SHA256 keyed by `PUSH_PROXY_AUTH_KEY`, hex-encoded signature.
- Header names in code are the full names **`x-push-proxy-signature`**, **`x-push-proxy-timestamp`**, and **`x-push-proxy-nonce`** (`push-proxy/src/main.rs` lines 302–310 — note `timestamp` and `nonce` are the suffixes of those `x-push-proxy-*` header names, never bare header names).
- Enforcement: timestamp parse and **±300 s** skew → `401`; nonce seen within **300 s (5 minutes)** → `401`; `seen_nonces` pruned of entries older than 300 s and capped at **`MAX_TRACKED_NONCES = 50_000`** → **`429 Too Many Requests`** when full (fail-closed; never evict live nonces to make room); HMAC comparison via **constant-time** comparison (`constant_time_eq`) → `401` on mismatch. All three headers must be present or `401`.
- Because `profile` and `target_ref` are serialized inside the signed raw body bytes, they are **automatically covered by HMAC**. Tampering `profile` after signing must fail with `401`. `profile` is an allowlisted static string and is safe to include in log fields (`profile = payload.profile.as_deref().unwrap_or("legacy")`); `target_ref` and `title`/`token` are not logged.
- Required test additions/retentions: keep `hmac_valid_request`, `hmac_expired_timestamp`, `hmac_invalid_signature`, `hmac_replayed_nonce` green; verify `profile` tamper → `401` with valid HMAC over original body; verify the previously missing **nonce capacity exhaustion (`MAX_TRACKED_NONCES` full) → `429`** case explicitly asserts `StatusCode::TOO_MANY_REQUESTS` (covered in staged `profile.rs` router/HMAC tests — reviewers verify assertion and CI run).

**Three honest pre-existing proxy security limitations disclosed for #580 acceptance and security sign-off:**

1. **No general HTTP rate limiter on push-proxy today.** Proxy `/send` has **no** per-IP, per-token, or global request-rate limiter; its only `429` source is the 50,000-entry nonce-capacity guard. Backend v4 routes separately sit behind backend `rate_limit` middleware where configured. Therefore #580's acceptance item *"proxy auth/rate limits tested"* is defined for v1 as: **test HMAC auth (including `profile` tamper/replay/expiry), the existing proxy `429` nonce-capacity guard, and existing backend v4 route rate limits** — and **do not introduce a new general HTTP rate limiter in v1**, because changing burst delivery semantics could drop legitimate fan-out pushes during notification bursts. Operators should keep `push-proxy` bound to the internal Docker network only (per `push-proxy/CONFIGURATION.md` §4, port 3000 must not be exposed publicly) and may front it with an ingress-level rate limiter if they require one. **Explicit maintainer decision point:** if maintainers require a dedicated proxy `/send` rate limiter **before** ratification, they must specify its keying (source IP vs auth key), rate, burst, and response, and land it with tests; recommendation is **defer to post-v1 hardening** to preserve burst semantics and avoid new unratified surface.
2. **Nonce cache is per-process and in-memory.** `seen_nonces` is a per-process `Mutex<HashMap<String, Instant>>`; it is neither shared across proxy replicas nor persisted across restarts. With multiple proxy replicas behind a load balancer, a replayed signed request could hit a replica that has not seen the nonce within 300 s. v1 mitigation: run a single proxy replica (or sticky routing by client) on an internal network — the backend is the only legitimate caller and generates fresh UUID nonces. A shared Redis/distributed nonce store is **not** introduced in v1 (no new infrastructure per ADR-012). Disclosed for maintainer/security acknowledgment.
3. **Nonce pre-burn (nonce inserted before HMAC signature verification).** Today `validate_hmac` runs `seen_nonces.insert(nonce.to_string(), now_instant)` (around line 383) **before** `constant_time_eq` verifies the signature. An **unauthenticated** sender (without `PUSH_PROXY_AUTH_KEY`) can therefore submit requests with garbage signatures to: (a) insert chosen nonces into `seen_nonces` for 300 s so a later legitimate request using the same nonce gets `401` (replay-DoS — nonces are UUIDv4 in normal backend flow, so targeted pre-burn requires guessing or observing a nonce, but blind capacity filling does not); and (b) **fill all 50,000 nonce slots with unsigned garbage and force `429` rejections of legitimate signed backend pushes** during a 5-minute window. This is a pre-existing weakness, unchanged by the native profile fields.
   - **Recommended optional hardening in this ratification (specific security-review question, recommendation: approve):** move only `seen_nonces.insert(nonce.to_string(), now_instant)` to **after** successful `constant_time_eq` HMAC verification, keeping prune, replay `contains_key` check, and `MAX_TRACKED_NONCES` capacity check where they are (and rejecting capacity overflow without inserting). This is a ~5-line diff that is **strictly stronger**: valid-request nonce replay protection (`hmac_replayed_nonce`) is identical — a valid nonce is still recorded on first valid send and rejected on replay — while invalid-signature requests can neither burn nonces nor consume nonce-map capacity.
   - **Verified compatibility with existing test:** `hmac_invalid_signature` in `push-proxy/src/main.rs` asserts only `result.is_err()` and `status == StatusCode::UNAUTHORIZED` (plus no assertion on `nonces` map contents — `validate_hmac` returns `Err` on bad signature either way). Moving insertion after signature verification keeps `hmac_invalid_signature`, `hmac_valid_request`, `hmac_expired_timestamp`, and `hmac_replayed_nonce` green, and a small added assertion `assert!(nonces.is_empty())` after an invalid signature locks in the fix. Reviewers decide whether this lands in the #580 proxy PR or #582; either way it must be explicitly dispositioned in security sign-off.

#### APNs topic, provider credentials, environment/tenant binding, and ownership

**APNs topic resolution (server config only, never request body):**

- New optional proxy env **`APNS_LITE_BUNDLE_ID`**. For native generic iOS pushes, `apns-topic` = `APNS_LITE_BUNDLE_ID` when set and non-empty after trim, else `APNS_BUNDLE_ID` (`build_alert_topic` behavior, which also normalizes/strips a trailing `.voip` if present).
- When Lite's iOS bundle ID (`io.rustchat.lite.ios`) differs from legacy Mattermost `APNS_BUNDLE_ID` (e.g. `com.mattermost.rnbeta`), operators set **`APNS_LITE_BUNDLE_ID=io.rustchat.lite.ios`** (and matching APNs credentials/team permission for that topic).
- **Never** read `apns-topic`, bundle ID, or environment from client/proxy request fields — prevents confused-deputy cross-app pushes from a caller trying to push into another app's bundle namespace. Document `APNS_LITE_BUNDLE_ID` in `push-proxy/CONFIGURATION.md` (table alongside `APNS_BUNDLE_ID`) and `docs/admin/push-notifications.md` proxy env block in the implementation PR (in the same style as `APNS_BUNDLE_ID`, with default fallback and example `io.rustchat.lite.ios` noted). This docs-only branch edits neither file.

**Exact credential env names (verified against `docs/admin/push-notifications.md`, `push-proxy/CONFIGURATION.md`, and `push-proxy/src/main.rs`):**

| Purpose | Exact env / config names | Where it lives | Notes for native Lite |
|---|---|---|---|
| Backend → proxy URL | `RUSTCHAT_PUSH_PROXY_URL` (backend; Compose default `http://push-proxy:3000`, documented in `docs/admin/push-notifications.md` line 105) | Backend server env | Required for native Lite; native has **no** backend direct-FCM fallback when unset. |
| Proxy HMAC shared secret | `PUSH_PROXY_AUTH_KEY` (proxy **and** backend env; documented in `push-proxy/CONFIGURATION.md` table and backend signing code) | Backend + push-proxy server env | Proxy exits at startup if unset; signs every native body including `profile` and `target_ref`. |
| Proxy FCM credentials | `FIREBASE_PROJECT_ID` and `GOOGLE_APPLICATION_CREDENTIALS` (path to Google service-account JSON; `push-proxy/CONFIGURATION.md` lines 21–23, `main.rs` lines 187–198) | Push-proxy server env / read-only secret mount (`:ro`) | FCM OAuth2 access tokens are minted by proxy from the service account and expire hourly (auto-refreshed). Project ID must include the Lite Android Firebase app. |
| Legacy backend direct FCM (non-native only) | `FCM_PROJECT_ID` and `FCM_ACCESS_TOKEN` plus `server_config.fcm_project_id` / `server_config.fcm_access_token` (documented in `docs/admin/push-notifications.md` lines 64–77; code reads `server_config`) | Backend env / DB `server_config` | **Legacy path only.** Native Lite v1 never uses backend direct-FCM fallback, so these static/manual tokens are never used to deliver native Lite pushes. |
| Proxy APNs `.p8` JWT credentials & topic/env | `APNS_KEY_PATH` (`.p8` file), `APNS_KEY_ID`, `APNS_TEAM_ID`, `APNS_BUNDLE_ID`, `APNS_USE_PRODUCTION` (`"true"` → production APNs host, default `"false"` → sandbox/development; `docs/admin/push-notifications.md` lines 97–103, `main.rs` lines 211–244) plus new **`APNS_LITE_BUNDLE_ID`** | Push-proxy server env / secret mount | APNs JWT is generated and cached/refreshed in proxy. Native topic = `APNS_LITE_BUNDLE_ID` (fallback `APNS_BUNDLE_ID`); topic never from request body. |

Provider signing keys (`GOOGLE_APPLICATION_CREDENTIALS` JSON private key, `.p8` key file, `PUSH_PROXY_AUTH_KEY`, APNs OAuth/JWT signing material) remain **server-side only** with zero presence in the Android/iOS app binary, app source, `google-services.json` misuse, or UniFFI exports. The app stores only its own user session credential (Keystore/Keychain) and its OS push registration token (handled as a secret).

**Application / provider / environment / tenant binding and self-hosted direct vs relay ownership (issue #580 scope):**

- **Application & platform binding:** `platform` column is derived from `device_id` prefix (`android`/`ios`) on attach, never trusted from a free-form body `platform` field. Backend routes `ios` rows to APNs and `android` rows to FCM. Android FCM tokens are project/application-bound to the Firebase project containing package **`io.rustchat.lite.android`** (verified `applicationId` in `mobile/android/app/build.gradle.kts`). iOS tokens are bound to the APNs **topic** (`APNS_LITE_BUNDLE_ID` = `io.rustchat.lite.ios` or fallback `APNS_BUNDLE_ID`). A token minted for another bundle ID or project is rejected by Apple/Google with a token/topic error (e.g. `DeviceTokenNotForTopic` / `BadDeviceToken` / invalid registration token) rather than delivered cross-app; recognized invalid-token errors delete that exact `client_kind='lite'` row so stale cross-app tokens self-heal on first send. Real-device proof of this binding belongs to #583.
- **Environment binding:** APNs environment is fixed server-side by `APNS_USE_PRODUCTION` (production vs sandbox APNs endpoint). Development builds using APNs sandbox tokens will fail (`BadDeviceToken`) if `push-proxy` points at production APNs — operators running Lite debug/dev builds must configure a matching proxy environment (or dedicated proxy config) with `APNS_USE_PRODUCTION=false`, and must not mix sandbox-token rows into a production APNs proxy. FCM HTTP v1 has one API host but tokens are bound to the configured `FIREBASE_PROJECT_ID`. Native topic always uses `build_alert_topic` (alert topic without `.voip`), never the VoIP topic.
- **Data flow to Apple/Google (document honestly):** Postgres `user_devices` (token, platform, `client_kind`, `session_id`) → backend `get_user_devices` (session/validity guard) → backend mints random `target_ref`, stores only SHA-256 hash → HMAC-signed HTTPS POST to `RUSTCHAT_PUSH_PROXY_URL` `/send` → push-proxy builds fixed generic payload and sends over HTTPS to **Google FCM HTTP v1** (`https://fcm.googleapis.com/v1/projects/{FIREBASE_PROJECT_ID}/messages:send` with OAuth2 bearer token) or **Apple APNs** (`https://api.push.apple.com` or `api.sandbox.push.apple.com` `/3/device/<token>` with APNs bearer JWT). Apple/Google receive the device token, fixed generic title/body, and (when present) random 22-char `target_ref`, plus connection metadata from the proxy and from the device to Apple/Google. They do not receive message text, sender/channel names, `post_id`/`channel_id` UUIDs, HMAC secret, or APNs/FCM private keys.
- **Self-hosted direct vs relay & tenant isolation (v1 single-server boundary):** this contract supports **self-hosted direct ownership only**: an operator runs their own backend and their own `push-proxy` sidecar (`RUSTCHAT_PUSH_PROXY_URL` pointing to it, shared `PUSH_PROXY_AUTH_KEY` between exactly those two services) and supplies their own Apple Team `.p8` key and Google Firebase service account. The `(RUSTCHAT_PUSH_PROXY_URL, PUSH_PROXY_AUTH_KEY)` pair plus proxy-local APNs/FCM credential configuration defines the **single-server tenant boundary**: backend A cannot push through backend B's proxy without B's HMAC key, and backend A's devices only resolve targets against backend A (origin gate + DB rows local to A). Push-proxy `CONFIGURATION.md` already instructs operators to keep port 3000 on an internal network and mount service-account keys read-only.
- **No multi-tenant shared relay in v1:** no shared multi-tenant push relay is introduced (ADR-012 / #580: reuse existing proxy, do not introduce new infrastructure without an ADR). A multi-tenant hosted relay would require separate tenant-id scoping, per-tenant credential/AAD binding, per-tenant topic allowlists, cross-tenant quota/rate limits, and a separate reviewed ADR before being proposed. Likewise no direct app-to-proxy or app-to-APNs/FCM credential path exists: apps only talk to their configured RustChat v4 API and to the OS push frameworks.

### 8. Logging and log-privacy invariants

Mandatory removals/redactions (current line anchors at `b29e1817`):

| Component & file | Current leak site(s) | Required replacement |
|---|---|---|
| Backend `backend/src/services/push_notifications.rs` | `token_prefix` (first 20 chars) at **4 sites**: ~line 128 (`notification.device_token` in `send_push_notification` / error log), ~line 405 (`delete_invalid_device` `device_token`), ~lines 472 and 482 (`device.token` invalid-token and failure logs). Full push `title` logged at **~line 425** (`info!(user_id = %user_id, title = %title, "send_push_to_user called")`). Also audit surrounding logs for `sender_name`/`body`/`sub_type` payload strings. | Remove all `token_prefix` fields and `title = %title`. Log only `user_id`, `device_platform`, `device_count`, `sent_count`, `status`/error kind, and booleans. (`sqlx::Error` Display does not include bind values — safe; do not add `?input`/`?token` Debug formatting of request structs that contain tokens.) |
| Backend `backend/src/api/v4/users/sessions.rs` | Raw `device_id` would leak embedded token if logged (`android_rn-v2:<token>`); legacy failure log must not gain `device_id` or `token`. | Log only `body_len` / `device_id_len`, `platform`, `has_token`, `rows_affected`, `user_id`, `mobile_version` (non-token version string) — never raw `device_id` or token. |
| Backend `backend/src/services/native_push.rs` | New native path. | Never log raw `target_ref`, `token_hash`, `device_id`, `token`, or proxy error response bodies that might echo payload fields (proxy does not echo tokens on error, but logging only `status` code and static strings is cleaner and already the staged pattern). Log `user_id`, `device_count`/`skipped`, and `status` only. |
| Push proxy `push-proxy/src/main.rs` | ~lines 447–448: `token_prefix` **and full `title = %payload.title`** on `/send` request handling. | Remove `token_prefix` and `title`. Log `platform`, static `type` or static allowlisted `profile` name (`"native_generic_v1"` / `"legacy"`) — never `target_ref` or caller strings. |
| Push proxy `push-proxy/src/fcm.rs` | Line ~189: `info!(token_prefix = %&payload.token[..20.min(...)], "Getting OAuth token for FCM")` (and FCM error paths must not print provider bodies containing caller-controlled strings unless verified token-free; native builders take only `token` and `target_ref`). | Remove `token_prefix`; log static message (`"Getting OAuth token for native FCM push"` / status code). Also native send removed `sub_type` Debug logging (static non-PII hygiene). |
| Push proxy `push-proxy/src/apns.rs` | Lines ~269 (VoIP success) and ~313 (standard alert success): `token_prefix`. | Remove `token_prefix` from both (and native success logs static string only; native error log uses HTTP status — audit pre-existing `body = %body` APNS error logs in #582 log review so Apple error `reason` is fine but no token can be echoed). |
| Mobile core / FFI & shells | Target dedup / gate structs deriving `Debug` over stored `target_ref` strings. | Manual `Debug` for `PushDedupTracker` prints only length (`len`), never stored refs; `TargetFallbackReason` and `ResolvedPushTarget` carry no raw `target_ref`; body-builder errors return `CoreError::InvalidInput`/`InputTooLarge` without echoing token or ref; attach body return marked secret/do-not-log. |

**Verification tests:** scoped `tracing` capture tests using `tracing_subscriber::fmt().with_writer(...)` with `tracing::subscriber::with_default` (or a thread-local scoped subscriber so parallel tests never cross-contaminate) invoke proxy `/send` and native send/invalid-token paths with a ≥64-character unique canary device token and unique `CANARY_SECRET` title/body strings. Assert formatted log output on **both success and error paths** contains **neither** the full canary token, **nor its first 20 characters** (`&token[..20]`), **nor** `CANARY_SECRET`/title. Supplement with a targeted source grep in #582 (`token_prefix` must not exist in backend/proxy push paths) — dynamic capture is the primary evidence.

### 9. Client-side contract summary (#581, binding on client implementation and #583 qualification)

All items align with ADR-011 hard constraints: messaging-only, **no silent push reliance**, **no permanent background polling**, no WebView/E2EE claim, and notification permission **only when requested**.

| Area | Exact #581 contract |
|---|---|
| Permission — Android | Request `POST_NOTIFICATIONS` on Android 13+ (API 33+) **contextually from an explicit user action** (e.g. "Enable notifications" button in settings or post-login contextual prompt). Never block app login/messaging on permission denial; show honest `UnsupportedServer` state when server lacks `NativePushProfile`. Add only `POST_NOTIFICATIONS` (+ normal network permissions) to `AndroidManifest.xml` — no camera/mic/background-location/call permissions. Create local notification channel `rustchat_generic` with default sound. |
| Permission — iOS | Request `UNAuthorizationOptions` **`[.alert, .sound]` only** (no `.badge` needed for badge-less payload, no critical-alert entitlement/request, no provisional/ephemeral silent defaults). **No `UIBackgroundModes`** `remote-notification` or background fetch mode for push (no silent push surface), no PushKit/CallKit/voip background mode. `aps.alert` visible banners do not require background execution modes. |
| Android tap delivery (`MainActivity`) | `AndroidManifest.xml` sets `android:launchMode="singleTop"` on `MainActivity` and activity overrides `onNewIntent` (calling `super.onNewIntent(intent)`, `setIntent(intent)`, and routing the new intent) so taps while warm route to the new intent instead of a stale cold-start intent. Handle both cold-start `onCreate` intent and `onNewIntent`; consume/clear the push extras once handled so configuration change/recreation does not re-navigate repeatedly. Because the native FCM payload **includes top-level FCM `notification`**, background/quit-state notifications are rendered by the FCM SDK/OS from the fixed generic `notification` block and tapping launches default launcher `MainActivity` with `target_ref` in intent `data`/`extras` (`getStringExtra("target_ref")`). Omitting `click_action` guarantees this default launcher routing. |
| Android FCM message handling (`FirebaseMessagingService`) | **`onMessageReceived` (app in foreground):** FCM SDK does not display notification messages in foreground, so app posts a **local notification** itself using hardcoded `"RustChat"` and `"New RustChat activity"`, default sound, channel `rustchat_generic`, `VISIBILITY_PRIVATE`, and pending intent to `MainActivity` carrying only validated `target_ref` extra. Never render any caller-supplied string. Also handle unexpected **data-only** messages defensively: accept only a charset-valid `target_ref` and still post the fixed generic local notification — never display data fields, and never start background sync/polling loops. |
| iOS foreground & tap | `UNUserNotificationCenterDelegate` `userNotificationCenter(_:willPresent:withCompletionHandler:)` presents the generic `aps.alert` with options **`[.banner, .sound]`** (no `.badge` mutation). `didReceive response` extracts **only** top-level `target_ref` string from `notification.request.content.userInfo` (never trusts `aps` custom fields or URLs), validates via `gate_push_target`, and routes after auth. Background taps use the OS-delivered generic `aps.alert` directly (no background fetch needed before showing alert). |
| Local target gate & resolve flow | Extracted `target_ref` never navigates directly. Client verifies configured canonical server origin and active account ID against candidate expectations, runs UniFFI `gate_push_target` (`evaluate_push_target`) with expected origin/account, trusted local `now_ms`, and conservative/server `expires_at_ms`. Only `ResolveAfterAuth` proceeds to authenticated `POST {configured_origin}/api/v4/push-targets/resolve` with `{"target_ref": ...}` (bounded timeout, bounded response size). Parse via `parse_resolved_push_target` (normalizes MM IDs, checks non-empty channel, optional empty post/team strings, `expires_at_ms > 0`), then re-check `gate_push_target` with server-returned `expires_at_ms` and fetch channel/post via normal authenticated v4 API before opening thread/post. |
| Dedup | Bounded UniFFI `FfiPushDedup` (wraps core `PushDedupTracker`, capacity **256**, FIFO-bounded, rejects invalid refs, non-panicking on poisoned mutex, manual `Debug` without refs) keyed on `target_ref` via `mark_if_new` so a single push/tap event delivered through overlapping callbacks is not processed concurrently twice. Explicit repeated user taps remain safe server-side because resolve is non-single-use within TTL; dedup state is cleared on logout, server switch, and account switch. |
| Deterministic safe fallback ("Inbox" naming clarified) | Core `TargetGateDecision` names its fallback variant `InboxFallback(TargetFallbackReason)` (`TargetFallbackReason`: `Empty`, `TooLong`, `Malformed`, `ServerMismatch`, `AccountMismatch`, `Expired`). **Neither the Android Lite app nor the iOS Lite app currently has a separate screen literally named "Inbox"** (verified: both shells navigate a workspace/channel list root plus channel thread screens). Therefore, for #581 implementation and docs, "Inbox fallback" means exactly the **workspace default channel list (channels root screen) with no thread, modal, sheet, or deep-linked post open**, plus brief **non-sensitive status text** (e.g. "Notification is no longer available" — never echoing `target_ref`, IDs, or server error bodies), and never displaying cached prior thread content from the push. This fallback triggers on: non-200 resolve (`401`, `404`, `400`, `5xx`, network failure/timeout), local `gate_push_target` rejection, `parse_resolved_push_target` failure, post-resolve channel/post fetch `403`/`404`, or **account-switch race** (account/origin changed while resolve was in flight — compare account generation/origin before applying result). |
| Logout, account switch, and `401` cleanup | On logout, account switch, server origin change, or session-ending `401`: (1) clear pending push target/navigation state and increment session/account generation so in-flight resolve callbacks from the old account are discarded; (2) call `FfiPushDedup.clear()`; (3) on **iOS** call `UNUserNotificationCenter.current().removeAllDeliveredNotifications()` (and clear pending notification requests) and `UIApplication.shared.unregisterForRemoteNotifications()` as appropriate while local token state is dropped; on **Android** cancel delivered Lite notifications (`NotificationManager.cancelAll()` / scoped cancel of Lite notification IDs) and clear local FCM/token tracking flags; (4) **best-effort detach** via `DELETE /api/v4/users/sessions/device` with `{"device_id":"<base>:"}` when server is reachable **before** clearing local session credentials (session-scoped server rule ensures it deletes only this session's Lite row); (5) clear session credentials from Keychain/Keystore and in-memory routing state. If server is unreachable, local cleanup still completes and server-side session revocation/expiry guards block delivery anyway. |
| Disclosure in UI / product docs | Lite settings/onboarding push explanation states: notifications show generic text only; tapping requires an active signed-in session on the same server; logging out stops future notifications to this session's device and clears delivered notifications locally; notifications already queued by Apple/Google may still arrive briefly and carry no message content. |

#### Threat model delta table (honest residual-risk disclosure, no E2EE claim)

| Surface | Legacy Mattermost push today (unchanged for MM rows) | Native Lite v1 after #580/#581 | Residual exposure / honest limit |
|---|---|---|---|
| Lock screen / notification shade / OS notification history | Sender name, channel title, message text preview; `badge`/call metadata. | Fixed `"RustChat"` and `"New RustChat activity"`, default sound, no badge; FCM Android `visibility: "private"`. | OS notification history and settings still record that a RustChat notification arrived, its timestamp, and how often (notification count/volume pattern). |
| APNs / FCM custom payload & provider-visible content | `channel_id`, `post_id`, `sender_name`, `channel_name`, `server_url`, preview `title`/`body`. | Only fixed generic strings and optional random 22-char `target_ref` (`FCM data.target_ref` string or APNs top-level `target_ref`). | Provider sees delivery **timing**, **frequency**, **approximate volume/pattern**, device push token, and proxy source IP. Traffic analysis by timing correlation with sender activity is **not** eliminated in v1. |
| Device network metadata to Apple/Google | Device maintains APNs/FCM push connection. | Same OS push transport; unchanged. | Device IP/network metadata exposed to Apple/Google by their push connection is **unavoidable** for APNs/FCM. (App does not connect to any third-party analytics/relay beyond OS push services and configured server.) |
| Target correlation & raw ID exposure in transit/logs | Provider payloads and logs expose linkable `channel_id`/`post_id` and 20-char token prefixes. | Fresh 16-byte CSPRNG ref per push (non-correlatable across notifications without DB access); SHA-256 hash only at rest; zero token/prefix/title logs. | An attacker with live read access to the **backend Postgres database** can read `native_push_targets` rows linking `token_hash` to internal UUID `channel_id`/`post_id`/`user_id`/`session_id` — but such a DB reader already has read access to `posts`, `channels`, and message content directly. Raw `target_ref` values are **not recoverable** from SHA-256 hashes (2^128 preimage space) and are never stored or logged. |
| Authorization & revocation | Legacy push deep-links carry direct IDs; data fetch still authenticated, device rows user-bound only. | Ref is non-authorizing; requires `user_id == auth.user_id`, `session_id == auth.sid`, active session/version/user, current `channel_members` membership, unarchived channel, undeleted post; client re-fetches via v4 API. | **Already-queued APNs/FCM messages cannot be recalled** after logout/revoke; they display generic text and fail tap resolve. Strict `session_id` binding means refs do not survive re-login into a new session by design. |
| End-to-end encryption | No E2EE. | **No E2EE claim (explicit non-goal, ADR-011).** TLS protects transport hops; RustChat server processes plaintext content and can read it server-side as before. | Native generic push protects content from Apple/Google push payloads and lock screens; it does **not** make message content opaque to the self-hosted server, and legacy Mattermost devices on the same account still receive legacy preview pushes. |

---

## Proposed exact ADR-012 text changes upon approval

**Do NOT apply this diff in this branch.** `docs/adr/ADR-012-native-mobile-push-notification-contract.md` remains byte-unchanged and `Proposed` on `docs/g580-push-ratification`.

After (and only after) maintainer (`@senolcolak` or maintainer delegate), security reviewer, and compat reviewer approvals are recorded with links on #580, an authorized human commit may make **only** the following edit to that ADR (replacing `<APPROVAL_DATE>` and `<APPROVAL_RECORD_LINKS>` with the real recorded date and review/issue-comment URLs; the note link is relative to `docs/adr/`):

```diff
--- a/docs/adr/ADR-012-native-mobile-push-notification-contract.md
+++ b/docs/adr/ADR-012-native-mobile-push-notification-contract.md
@@ -1,7 +1,8 @@
 # ADR-012: Native Mobile Push Notification Privacy Contract
 
 **Date:** 2026-12-28
-**Status:** Proposed
+**Status:** Accepted
+**Acceptance:** Maintainer, security, and compatibility review approved on <APPROVAL_DATE>; recorded at <APPROVAL_RECORD_LINKS>.
 **Risk tier:** architectural (protocol/security contract for native mobile notifications)
 **Related:** [ADR-011](../adr/ADR-011-rustchat-lite-native-client.md),
 [product design](https://github.com/kubedoio/rustchat/blob/main/docs/plans/rustchat-lite/product-design.md),
@@ -14,10 +15,15 @@
 [#582](https://github.com/kubedoio/rustchat/issues/582)
 **Baseline:** `fa17c4b5` (2026-12-16)
 
-> Proposed for #580 review only. This ADR does not ratify a payload/protocol change,
-> does not change E6/Mattermost-compatible push behavior, and authorizes no
-> backend or push-proxy implementation. Maintainer, compatibility, and security
-> review are required before implementation in #581.
+> Accepted for #580 under maintainer, security, and compatibility approvals
+> recorded on #580 (see Acceptance above). Exact wire field names, profile strings,
+> status codes, session binding, 20-minute target TTL cap, payload schemas, and
+> lifecycle rules are fixed by
+> [the #580 ratification decision note](../decision-notes/2026-12-31-g580-native-push-contract-ratification.md)
+> and #580. Existing E6/Mattermost-compatible push request, payload, and preview
+> behavior remains unchanged; native Lite behavior still lands and merges only
+> through the reviewed #580/#581 implementation PRs with passing compatibility,
+> security, and staging evidence.
 
 ## Context
 
```

If an approver requests wording changes to the decision note's rules, the note (or an amendment recorded on #580) must be updated **before** recording acceptance so the Accepted ADR never points to an unagreed wire contract. The ADR body sentence saying "The exact encoding and wire field names are finalized in #580" is consistent with this note being the #580 record of that finalization.

---

## Operator rollback and server-downgrade runbook

Applies to operators rolling back a backend deployment from a #580 native-push binary to a **pre-#580 binary**. Why this runbook exists: pre-#580 `get_user_devices` has no `client_kind` filter, so leftover `client_kind = 'lite'` rows in `user_devices` **would receive legacy preview and call pushes** from the old binary; and dropping `client_kind` without deleting Lite rows first would permanently merge Lite tokens into legacy rows.

### Procedure A — binary rollback with expand-only schema left in place (recommended)

Leaving `user_devices.client_kind`/`session_id` and `native_push_targets` in the database is safe **after** Lite device rows are removed: old binary `INSERT`s list explicit columns and default `client_kind` to `'mattermost'`, and old `SELECT`s ignore the extra columns. However, because backend startup runs `sqlx::migrate!("./migrations")` (`backend/src/db/mod.rs:41`) and SQLx validates applied migration versions against the binary's embedded migrations, **Procedure A is the safest path only if the old binary's migrator tolerates an unknown applied migration version — which sqlx by default does NOT (`VersionMismatch`/missing-migration error on startup).** Therefore operators must verify how their deployment runs migrations:

1. **Stop traffic to the new backend (or block new Lite attach during cutover)** and place backend in a maintenance/drain window so old and new binaries do not write concurrently. Lite clients whose next `config/client` sync hits the old binary will see `NativePushProfile` absent, set `unsupported_server`, and stop attaching new tokens.
2. **Before starting the pre-#580 backend binary**, connect to the primary Postgres with an operator role and execute the mandatory Lite row purge:

   ```sql
   BEGIN;

   -- Must run BEFORE dropping client_kind and BEFORE old binary serves traffic:
   -- removes Lite push tokens so pre-#580 unfiltered get_user_devices cannot send previews.
   DELETE FROM user_devices WHERE client_kind = 'lite';

   -- Remove native-only opaque target mappings (old binary never resolves them).
   DELETE FROM native_push_targets;

   COMMIT;
   ```

3. **Verify zero native-bound rows remain** before starting old binary:

   ```sql
   SELECT count(*) FROM user_devices WHERE client_kind = 'lite';   -- must return 0
   SELECT count(*) FROM user_devices WHERE session_id IS NOT NULL; -- must return 0
   SELECT count(*) FROM native_push_targets;                       -- must return 0
   SELECT count(*) FROM user_devices WHERE client_kind = 'mattermost' AND session_id IS NULL; -- legacy rows preserved
   ```

4. **Handle sqlx migration bookkeeping deliberately if the pre-#580 binary runs embedded `sqlx::migrate!` at startup** (`backend/src/db/mod.rs:41`). With Procedure A the schema columns/table still exist; deleting the `_sqlx_migrations` bookkeeping row (`version = 20261231000001`) tells the old binary's embedded migrator that `20261231000001` was not applied by this binary line, and since all DDL uses `IF NOT EXISTS` it will not re-apply on the old binary (old binary has no `20261231000001` migration in its embedded list anyway — deleting the row avoids SQLx "applied migration not found in resolved migrations" startup failure). Do this only inside the same maintenance window with backend stopped, after DB backup/snapshot:

   ```sql
   DELETE FROM _sqlx_migrations WHERE version = 20261231000001 AND success = true;
   ```

   Keep the columns/table in place (all default to legacy-safe values) or proceed to Procedure B for full schema removal. Deleting that `_sqlx_migrations` row while keeping the columns/table is safe **both ways** specifically because this migration is idempotent: the pre-#580 binary has no `20261231000001` migration in its embedded migrator so it never re-applies it, and a later roll-forward to a #580+ binary re-runs `20261231000001` once — every statement uses `ADD COLUMN IF NOT EXISTS` / `CREATE INDEX IF NOT EXISTS` / `CREATE TABLE IF NOT EXISTS`, so the re-run succeeds against the existing objects and inserts a fresh bookkeeping row. Operators using external migration jobs should follow their external runner's equivalent bookkeeping rule and never edit `_sqlx_migrations` outside a backup/snapshot.

5. **Start the pre-#580 backend binary.** Confirm:
   - Backend starts cleanly and health/migration checks pass;
   - `GET /api/v4/config/client?format=old` **does not** contain `NativePushProfile`;
   - Legacy devices (`client_kind` defaulted or legacy rows) still receive normal Mattermost preview pushes unchanged;
   - Lite apps report native push unsupported and do **not** call attach.

### Procedure B — full schema rollback to exact pre-#580 schema (only if schema downgrade is explicitly required)

Only after Steps 1–3 above (especially `DELETE FROM user_devices WHERE client_kind = 'lite'`) and while the pre-#580 binary has **not** yet started or is stopped, run:

```sql
BEGIN;

-- Safety invariant: purge Lite tokens BEFORE dropping the discriminator columns.
DELETE FROM user_devices WHERE client_kind = 'lite';
DELETE FROM native_push_targets;

DROP INDEX IF EXISTS idx_native_push_targets_user_expiry;
DROP TABLE IF EXISTS native_push_targets;

DROP INDEX IF EXISTS idx_user_devices_session_id;
ALTER TABLE user_devices DROP COLUMN IF EXISTS session_id;
ALTER TABLE user_devices DROP COLUMN IF EXISTS client_kind;

DELETE FROM _sqlx_migrations WHERE version = 20261231000001;

COMMIT;
```

After Procedure B, `user_devices` is byte-schema-identical to its pre-#580 definition and legacy devices/push previews continue unchanged. Rolling forward to the #580 binary again re-applies `20261231000001` cleanly; Lite clients see `NativePushProfile: "true"` on config fetch and may re-attach with `client_kind = "lite"` (users do not need new push tokens from FCM/APNs unless tokens changed, but Lite must attach again because old Lite rows were deliberately purged).

### Forward rollback note (rolling back a broken #581 Lite client release, server stays on #580)

Operators do **not** need a DB migration to disable native push on the server in an emergency: rolling backend back within #580+ or disabling `NativePushProfile` advertisement (config/emergency patch) causes Lite clients to stop attaching on next config fetch, and executing `DELETE FROM user_devices WHERE client_kind = 'lite';` stops all in-flight Lite fan-out immediately without touching legacy Mattermost devices. Prefer the SQL row cleanup over disabling the config key if the server stays on a #580+ binary that advertises `NativePushProfile` (otherwise Lite clients would still see the flag true and re-attach).

---

## Independent approval checklist for reviewers

Reviewers record their verdict, name/handle, date, and GitHub review/issue-comment URL on issue **#580** (and in a review comment on the ratification PR once opened by a human maintainer). **`zoorpha` cannot check any box below as an approver.** This checklist is intentionally separate from CI status: green CI does not substitute for these role sign-offs, and none of these approvals authorizes merging while ADR-012 is still `Proposed`.

1. [ ] **ADR-012 ratification and status transition — Responsible: maintainer (`@senolcolak` or explicitly delegated human maintainer).**
   Review this decision note as the finalized decision section for ADR-012; confirm ADR-012 moves **`Proposed` → `Accepted`** only via the exact authorized change (Status line, Acceptance line with approval links/date, replacement of Proposed banner) in a human-authorized commit **after** all required approvals below are recorded on #580. Confirm this branch itself did not touch `docs/adr/**` and that `zoorpha` is recorded solely as author/stager, not approver.

2. [ ] **Migration, schema, and rollback/downgrade safety — Responsible: maintainer / human DB reviewer.**
   Approve expand-only migration `20261231000001_lite_native_push.sql` (`client_kind VARCHAR(32) NOT NULL DEFAULT 'mattermost'`, nullable `session_id UUID REFERENCES user_sessions(id)`, partial session index, `native_push_targets` PK/FKs/indexes, no raw ref storage), fresh-DB and upgrade migration matrix (`scripts/migration-matrix.sh` / sqlx startup migrator), old-binary explicit-column `INSERT` compatibility, and documented operator rollback SQL (`DELETE FROM user_devices WHERE client_kind = 'lite';` plus `DELETE FROM native_push_targets;` **before** running old binary, and before any `DROP COLUMN client_kind`, including `_sqlx_migrations` handling for `backend/src/db/mod.rs:41` embedded migrator). Confirm reviewers explicitly accept the documented pre-#580 binary downgrade preview-leak hazard and mandatory runbook mitigation.

3. [ ] **Compatibility co-approval (gated `api/v4` and manifest) — Responsible: independent human compat reviewer / maintainer delegate who is NOT `zoorpha` (explicit independent human sign-off).**
   Note: the 2026-12-30 prep note referred to `@zoorpha` for `api/v4` review, but **`zoorpha` authored the staged campaign code and this package**, so **independent human compat sign-off by a non-author maintainer/compat reviewer must be recorded explicitly — no self-approval by `zoorpha`**. Reviewer co-approves:
   - `backend/src/api/v4/users/sessions.rs` optional `client_kind` (`None`/`"mattermost"` legacy byte-identical including silent DB-error `200`; `"lite"` strict session/token/device_id validation and `503` DB failure; unknown → `400`; session-scoped `DELETE` SQL);
   - `backend/src/api/v4/config_client.rs` `"NativePushProfile": "true"` string flag (and core `native_push_profile_enabled()` boundary);
   - new `POST /api/v4/push-targets/resolve` (`backend/src/api/v4/push_targets.rs` and `mod.rs` route/body-limit mount, `DefaultBodyLimit` small limit, exact response keys and error codes);
   - `backend/compat/capabilities.json` **if touched** (16-key `features` map, `mm_compat_version`, `CLIENT_CONFIG_FIELDS` unchanged; legacy `POST`/`PUT`/`DELETE /users/sessions/device` `route_overrides` remain `partial` with `enforced: false` and `route_overrides_parse` `POST` pin green; resolve route manifest entry or implemented-with-contract-test status per ADR-010, plus `docs/reference/compatibility-matrix.md` consistency if generated/checked);
   - legacy J7/Mattermost push request/response and `/send` proxy payload **bytes unchanged** (`j7_push_contract.rs`, `j7_notifications.rs`, `api_v4_device_notifications_contracts.rs` pass unchanged or with documented additive-only assertions, and `backend/tests/fixtures/mobile/notifications.json` unchanged).

4. [ ] **Security review — Responsible: independent human security reviewer (not `zoorpha`).**
   Review and record explicit verdict on:
   - session-bound registration/detach (`auth.sid` required for Lite, `503` non-silent persistence, cross-account and cross-session isolation), send-time DB guard SQL (user active/deleted, `revoked_at`, `expires_at`, `token_version`) and in-DB transaction cleanup hooks (not Redis helpers);
   - 20-minute TTL cap `LEAST(NOW() + INTERVAL '20 minutes', session.expires_at)`, 16-byte CSPRNG → 22-char base64url ref with SHA-256-only storage, non-single-use TTL-window rationale, strict `user_id` + `session_id` binding trade-off, and uniform `404` semantics (including PAT `404` vs unauthenticated `401` vs malformed JSON `400` boundary);
   - native profile VoIP exclusion (backend skip + proxy `400`) and no backend direct-FCM preview fallback for native rows;
   - exact FCM/APNs provider JSON (`"RustChat"` / `"New RustChat activity"` only, no `badge`/`content-available`/`mutable-content`/`click_action`) and canary tests proving caller strings never reach provider JSON;
   - log redaction (`token_prefix` all 4 backend sites + `fcm.rs` + `apns.rs` + `main.rs`, `title` log removal, raw legacy `device_id` never logged) and canary log-capture tests;
   - HMAC unchanged (`x-push-proxy-signature` / `x-push-proxy-timestamp` / `x-push-proxy-nonce`, ±300 s skew, constant-time compare, nonce 300 s / 50,000 cap `429` test).
   Record explicit dispositions on these **open security questions for maintainer/security sign-off**:
   - **(a) Nonce pre-burn fix:** move `seen_nonces.insert` after successful HMAC signature verification (recommended **yes** — ~5-line strictly stronger check; `hmac_invalid_signature` only asserts `401` and stays green; prevents unauthenticated nonce burning and unauthenticated 50,000-slot `429` capacity exhaustion). State whether included in #580 PR or tracked in #582 with owner and deadline.
   - **(b) Dedicated `/send` HTTP rate limiter:** confirm whether v1's "proxy auth/rate limits tested" scope (existing `429` nonce-capacity test + backend v4 route rate-limit tests, **no** new HTTP rate limiter in v1 to preserve burst delivery, internal-only proxy network + optional ingress limiter) is accepted, **or** a dedicated proxy `/send` rate limiter is a mandatory pre-ratification blocker (if blocker, specify parameters and require tests before checking box).
   - **(c) Per-process nonce cache:** acknowledge per-process nonce map across multiple proxy replicas/restarts and confirm single-replica (or sticky) + internal-network deployment assumption for v1 (or require shared nonce store via separate reviewed change).
   - **(d) Queued provider deliveries and threat-model delta:** confirm generic-only mitigation + tap-auth gate + explicit product-doc disclosure of non-recallable queued APNs/FCM deliveries, residual timing/frequency/device-IP metadata to Apple/Google, no E2EE claim, and single-server (non-multi-tenant-relay) tenant boundary for v1 are honestly stated.

5. [ ] **Scope, privacy, and release-gate confirmation — Responsible: maintainer (`@senolcolak` or maintainer delegate).**
   Confirm:
   - native Lite v1 profile **excludes VoIP/call payloads** (`sub_type == "calls"` / `type == "call"`); voice remains deferred to **#584** under a separate post-Lite ADR per ADR-011;
   - **generic-only default with NO opt-in preview mode in v1** — any preview opt-in requires a **separately reviewed ADR** and content-delivery contract, updated threat model, compatibility review, and tests per ADR-012 §1 (`Decision` item 1) and `docs/plans/rustchat-lite/push-notification-contract.md` §4 (including whether any future preference is local-only or server-synced — explicitly not decided here);
   - self-hosted direct proxy ownership (`RUSTCHAT_PUSH_PROXY_URL` + `PUSH_PROXY_AUTH_KEY`, `APNS_LITE_BUNDLE_ID` server-only topic, `GOOGLE_APPLICATION_CREDENTIALS`/`FIREBASE_PROJECT_ID` and `APNS_KEY_PATH`/`APNS_KEY_ID`/`APNS_TEAM_ID`/`APNS_BUNDLE_ID`/`APNS_USE_PRODUCTION` credentials server-only) and **no multi-tenant shared relay** in v1;
   - client #581 scope boundaries (`POST_NOTIFICATIONS` contextual permission on Android 13+, iOS `[.alert, .sound]` only, no `UIBackgroundModes`/silent push/background polling, `FfiPushDedup` 256 cleared on logout/switch, safe fallback to workspace channel list with non-sensitive status text and explicit no-"Inbox"-screen clarification);
   - **staging and physical-device APNs/FCM delivery qualification remain separate, unfulfilled gates** — staging/security-hardening and real-device delivery/lock-screen/logout qualification in **#582** and **#583** (implementation evidence in **#581**), and issue #580's own acceptance checkboxes close only when real backend/proxy test evidence with exact source revisions and commands is recorded (unrun tests are not passes). No beta claim or physical-delivery claim is made by this note.

---

## Test and compatibility evidence matrix

**Honesty rule (per issue #580 governance):** this branch changes **documentation only**. It runs **no** backend, proxy, or mobile runtime tests and claims **none** as passed by this note. The matrix maps each invariant to concrete test files and test functions; column "Evidence state at 2026-12-31 authoring" distinguishes (a) existing regression suites that must stay green, (b) pure unit tests observed present in staged worktrees during authoring (still requiring recorded CI/local runs on the exact PR head), and (c) integration/e2e suites **required before #580/#581 merge** that must not be marked complete until they exist and pass with Postgres/Redis/S3 or loopback proxy fixtures. Sibling G4 worktrees were under active concurrent staging while this note was written, so final test names/counts must be verified against the exact PR commit recorded on #580.

Commands implementers must run and record (exact SHA + env + result) on #580/#581:

- Backend: `cargo fmt --all -- --check`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo test --lib`, targeted integration tests (`api_v4_native_push_contract` or final integration target name, `j7_push_contract`, `j7_notifications`, `api_v4_device_notifications_contracts`, `api_v4_logout_revocation`, `api_v4_password_revocation`, `api_v4_session_management`) with `RUSTCHAT_TEST_DATABASE_URL`, `RUSTCHAT_TEST_REDIS_URL`, and S3 test env per `docs/development/testing.md`, plus `cargo test mattermost_compat::capabilities`.
- Push proxy: `cargo fmt --all -- --check`, `cargo clippy --all-targets --all-features -- -D warnings`, `cargo test` (in `push-proxy/` workspace).
- Mobile core/FFI: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --all-features -- -D warnings`, `cargo test --workspace --locked` (in `mobile/`), `./scripts/generate-bindings.sh` to a temp dir verifying Kotlin + Swift symbols generate cleanly.
- Repo integrity & compat: `python3 tools/repository-integrity/check_module_size.py` (RI-C05 — verify hard 1000-line ceilings: staged snapshot had `push-proxy/src/main.rs` ~940 lines and `push_notifications.rs` ~979 lines, both close to ceiling, so further edits must put helpers in `native_push.rs`/`push_targets.rs`/`profile.rs` and re-run RI-C05; also check `backend/src/api/v4/mod.rs` and exempted `admin_repository.rs` rules), `backend/compat` validation (`validate_capabilities.py` / parity & golden tests), `tools/mm-compat` checks, and `docs/reference/compatibility-matrix.md` consistency if touched. Android unit/connected tests and iOS unit tests for #581 client files (`mobile/android/app/src/androidTest/java/io/rustchat/lite/android/...` or `src/test` unit tests, `mobile/ios/RustChatLiteTests/...`).

| Contract invariant | Concrete test files / test identifiers | Evidence state at authoring |
|---|---|---|
| Migration applies cleanly on fresh DB & upgrade path; expand-only columns/defaults; partial index; `native_push_targets` schema/FKs | `backend/migrations/20261231000001_lite_native_push.sql` via `sqlx::migrate!("./migrations")` harness in `backend/tests/common/mod.rs` (and `backend/tests/session_schema.rs` pattern); `scripts/migration-matrix.sh` in CI | Required CI run on PR head with migration included (harness auto-migrates fresh DBs). |
| Legacy attach (`client_kind` omitted, `null`, `"mattermost"`) byte-identical request/`{"status":"OK"}` response, stores `client_kind='mattermost'`, `session_id IS NULL`, legacy silent SQL-error `200` unchanged | `backend/tests/api_v4_device_notifications_contracts.rs` (existing tests incl. `post_device_attach_persists_the_authenticated_users_device`, `put_device_updates_the_token_and_last_seen_at`, `delete_device_removes_only_the_named_device`); additive legacy assertions in **required new `backend/tests/api_v4_native_push_contract.rs`** (spec §8 test 1) | Existing contract files present and pinned; new native test file required before merge. |
| Legacy J7 MM push preview, `version="2"` data keys, MM-encoded `channel_id`/`post_id`, `PushNotificationContents="full"`, call/VoIP payload bytes unchanged on mixed accounts | `backend/tests/mobile/j7_push_contract.rs`, `backend/tests/mobile/j7_notifications.rs`, `backend/tests/fixtures/mobile/notifications.json`, `backend/src/api/v4/config_client.rs` unit tests; mixed legacy+Lite fan-out case in `backend/tests/api_v4_native_push_contract.rs` (spec §8 test 6) | Existing J7 suites must pass unchanged (or documented additive-only assertions approved by compat reviewer); mixed fan-out test required. |
| `NativePushProfile: "true"` advertised on `config/client?format=old`; `features` map stays 16 keys; `mm_compat_version`, `CLIENT_CONFIG_FIELDS`, `POST /users/sessions/device` `Partial`/`enforced:false` pin unchanged | `backend/src/api/v4/config_client.rs` `mod tests` (staged unit assertion `config["NativePushProfile"] == "true"` present); `backend/src/mattermost_compat/capabilities.rs` `route_overrides_parse` and manifest validation tests; `backend/compat` validator & `tools/mm-compat` parity checks | Staged config unit assertion present in worktree; run `cargo test --lib config_client` and `cargo test --lib mattermost_compat::capabilities` + CI `Compatibility Complete`. |
| Lite `native_push_profile_enabled()` true only for `"NativePushProfile": "true"`; `"false"`/missing → false; `feature_enabled("NativePushProfile")` false; FFI `native_push_profile_supported` false on bad JSON | `mobile/core/src/capabilities.rs`, `mobile/core/tests/capabilities.rs` (16 lines added in `40939bb5`); `mobile/ffi/src/push_ffi.rs` `native_push_profile_supported` unit tests (in `push_ffi.rs` `mod tests` around lines 154–254 of `40939bb5`) | Pure unit tests committed on `feat/g4-mobile-push-core` (`40939bb5`); re-run and record `cargo test --locked` on final PR head. |
| Lite attach validation: PAT/sid-less (`auth.sid = None`) → `400` and zero rows; `client_kind` `""`/`"lite-v2"`/`"foo"` → `400`; missing/empty/>255B/whitespace/control token → `400` and no row; `unknown` platform / missing base / embedded token in `device_id` / `>255B` `device_id` → `400`; valid attach stores `'lite'` and `session_id = auth.sid` | **Required `backend/tests/api_v4_native_push_contract.rs`** (spec §8 test 2: `lite_attach_requires_session_jwt`, `lite_attach_rejects_unknown_client_kind`, `lite_attach_rejects_invalid_token_and_device_id`, `lite_attach_persists_session_bound_row` — or equivalent exact-named tests); handler logic in `backend/src/api/v4/users/sessions.rs` (`attach_lite_device`) | Handler staged; integration test file must be added and run green before merge (incl. DB failure `503` case via constraint/DB fault or >column limit proof — verify strict pre-validation makes >255B return `400` before SQL). |
| Lite `device_id` builder & strict body builders (`<base>:` canonical, `android_lite_<32hex>:`/`ios_lite_<32hex>:`, no token echo in errors) | `mobile/core/tests/push_contract.rs`: `lite_attach_ids_and_paths`, `body_id` helper, `device_id_and_token_validation_and_secret_errors` (existing prep tests updated for new fields); `mobile/ffi/src/push_ffi.rs` tests | Present on `40939bb5` (`feat/g4-mobile-push-core`); must run green on final head. |
| Upsert rotation on re-attach/token change updates `token`, `platform`, `session_id`, `last_seen_at` while preserving one row per `(user_id, device_id)`; cross-account same `device_id` creates two rows | `backend/tests/api_v4_native_push_contract.rs` (spec §8 tests 2–3: token rotation re-attach + user A/B same `device_id` two rows); legacy cross-account anchor `api_v4_device_notifications_contracts.rs:436` area | Required integration tests before merge. |
| Session-scoped detach SQL: S2 cannot detach S1's Lite row; S1 detaches own; sid-less/PAT cannot detach S1's Lite row; legacy row detachable; idempotent `200 {"status":"OK"}` | `backend/tests/api_v4_native_push_contract.rs` (spec §8 tests 3–4); existing legacy detach tests in `api_v4_device_notifications_contracts.rs` | Required integration tests before merge. |
| Send-time DB guard blocks revoked/expired/`token_version`-mismatch sessions and deactivated/soft-deleted users **even when `user_devices` row cleanup is bypassed or row manually re-inserted**; zero 60s Redis cache staleness | `backend/tests/api_v4_native_push_contract.rs` (spec §8 test 5 natural-expiry and manually re-inserted revoked-row checks via mock proxy stub `0` sends); unit/integration assertions around `get_user_devices` in `backend/src/services/push_notifications.rs` | `get_user_devices` guard SQL staged; integration assertions against stub proxy required. |
| Transactional cleanup on `revoke_session`, `revoke_all_and_bump`, `bump_version_and_revoke_all_tx`, `update_role_and_revoke_all_tx` (logout current session, single-session management revoke, logout-all, password change, role change) deletes only target session's native rows and `native_push_targets`, preserves legacy rows and other sessions' Lite rows; admin `deactivate_user_and_revoke_sessions` and `soft_delete_user_and_revoke_sessions` clean user-wide native rows only | `backend/tests/api_v4_native_push_contract.rs` (spec §8 test 5); existing lifecycle suites to run green: `backend/tests/api_v4_logout_revocation.rs`, `backend/tests/api_v4_password_revocation.rs`, `backend/tests/api_v4_session_management.rs`, `backend/tests/api_v4_session_validation.rs` | Cleanup hooks staged in `session_repository.rs` and `admin_repository.rs`; native-specific cleanup integration assertions required + existing revocation suites green. |
| Call/VoIP exclusion: native `lite` rows never receive `sub_type == "calls"` or `type == "call"` payloads; proxy `native_generic_v1` rejects call types with `400`; legacy call ringing unchanged | `push-proxy/src/profile.rs` `profile_validation_is_fail_closed` (staged); `native_profile_validation_and_routing_via_router` (staged `profile.rs` tests, verify `type:"call"` and `sub_type:"calls"` → `400`); backend `send_native_to_user` call-skip test in `native_push.rs` unit tests or `api_v4_native_push_contract.rs` call fan-out stub assertion (`0` native sends, legacy call row still receives legacy call push) | Proxy unit validation tests present in staged tree; backend native call-skip e2e/stub test required to confirm. |
| Target ref entropy/format/hash-only storage/TTL cap: 16B `OsRng` → 22 chars `[A-Za-z0-9_-]`; 64-hex lowercase SHA-256 `token_hash` stored and raw ref absent from DB/logs; `expires_at <= min(now+20m, session.expires_at)`; 0-row mint on revoked session skips send | `backend/src/services/native_push.rs` `tests::minted_ref_is_22_char_urlsafe_with_64_hex_hash` (staged); `backend/tests/api_v4_native_push_contract.rs` DB row inspection (assert `token_hash` = SHA-256 hex, raw ref string not in row/DB columns, `expires_at` cap when session expires in <20 min and ~20 min otherwise) | Pure unit test present in staged `native_push.rs`; SQL TTL-cap DB assertion required in integration test. |
| Backend native `/send` envelope privacy + canary strings absent; exact keys (`profile="native_generic_v1"`, `title="RustChat"`, `body="New RustChat activity"`, `data` empty `channel_id`/`post_id`, `type`/`version` strings, optional `target_ref`, no `sender_name`/`server_url`); no backend direct-FCM preview fallback (proxy unset → skip cleanly, `0` native sends) | `backend/src/services/native_push.rs` `tests::native_proxy_payload_has_exact_generic_shape` (staged); loopback stub proxy e2e in **required `backend/tests/api_v4_native_push_contract.rs`** (spec §8 test 6 with `RUSTCHAT_PUSH_PROXY_URL` env guard, canary message `"CANARY_MESSAGE_TEXT"`, `"CANARY_SENDER"`, `"CANARY_CHANNEL"`, exact top-level and `data` key-set assertions, and proxy-unconfigured skip test) | Pure payload-shape unit test present in staged tree; loopback proxy e2e canary test required before merge. |
| Resolve endpoint `POST /api/v4/push-targets/resolve` 200 exact keys `channel_id` (`encode_mm_id`), `post_id` (`encode_mm_id` or `""`), `team_id` (`encode_mm_id` or `""` for DM/group), `expires_at_ms`; re-tap reusable (second resolve → `200`) | `backend/tests/api_v4_native_push_contract.rs` (spec §8 test 6 positive case on public and DM channel: assert exact JSON key set `{"channel_id","post_id","team_id","expires_at_ms"}`, MM ID lengths, `""` for DM `team_id` and null `post_id`, `expires_at_ms` equal to DB `expires_at` epoch ms, second resolve still `200`) | Handler staged in `backend/src/api/v4/push_targets.rs`; integration tests required before merge. |
| Resolve negative matrix: `401` unauthenticated; `400` malformed JSON body; uniform `404` for PAT/sid-less (`auth.sid=None`), `""`/URL/`>128B`/bad charset ref, unknown ref, expired ref (`UPDATE native_push_targets SET expires_at = NOW() - interval '1 second'`), user B token (cross-account), same user's session S2 token (cross-session), session revoked/logged out after mint, user removed from channel, channel archived, post soft-deleted (`posts.deleted_at` set), post moved/wrong channel | `backend/tests/api_v4_native_push_contract.rs` (spec §8 test 6 negative cases; verify SQL uses `posts.deleted_at` and `channels.is_archived`/`c.deleted_at`) | Required integration tests before merge. |
| Proxy native FCM exact HTTP v1 JSON: fixed strings, string `data.target_ref`, no `data` key when ref None, `android.priority="high"`, `android.notification` sound/channel/`visibility="private"`, no `click_action` | `push-proxy/src/fcm.rs` `payload_tests::native_fcm_payload_exact_shape_with_and_without_target_ref` (staged); caller-canary test through `profile.rs` native FCM send/handler (`native_profile_validation_and_routing_via_router` with `native_body(canary_fields = true)` — verify serialized captured FCM body has zero canary strings) | Pure builder test present in staged `fcm.rs`; handler-level canary FCM JSON assertion verify/run in proxy tests. |
| Proxy native APNs exact JSON & headers: `aps.alert` fixed strings, `sound="default"`, top-level `target_ref` only when Some, no `badge`/`content-available`/`mutable-content`/`thread-id`/IDs/`type`/`version`; headers `apns-push-type: alert`, `apns-priority: 10`; `APNS_LITE_BUNDLE_ID` override fallback to `APNS_BUNDLE_ID`, never from request; native iOS without APNs configured returns `503` APNS not configured with zero FCM calls (no FCM fallback for APNs tokens) | `push-proxy/src/apns.rs` `auth_tests::native_alert_payload_exact_shape` and `lite_alert_topic_uses_lite_override_else_bundle_id` (staged); `push-proxy/src/profile.rs` unconfigured native iOS → 503 test (replaces earlier fallback test; exact test name reported on final #718 head); verify HTTP header assertions for `apns-push-type: alert` and `apns-priority: 10` and non-default `APNS_LITE_BUNDLE_ID` env→topic wiring test | APNs body/topic unit tests present in staged `apns.rs`; unconfigured native iOS → 503 and header assertions verified on final #718 head before merge. |
| Proxy profile validation & HMAC: legacy request without `profile` unchanged; unknown `profile` → `400`; call/`calls` on native → `400`; invalid `target_ref` (`""`, URL, `>128B`, control char) → `400`; `profile` tamper after HMAC signing → `401`; replayed nonce → `401`; expired timestamp → `401`; `MAX_TRACKED_NONCES` full → `429` | `push-proxy/src/profile.rs` `profile_validation_is_fail_closed`, `native_profile_validation_and_routing_via_router`, `hmac_covers_profile_tamper_replay_expiry_and_capacity` (staged names); `push-proxy/src/main.rs` `hmac_valid_request`, `hmac_expired_timestamp`, `hmac_invalid_signature`, `hmac_replayed_nonce` | Tests present in staged tree (incl. `hmac_covers_profile_tamper_replay_expiry_and_capacity`); reviewers confirm explicit `429` capacity assertion and run `cargo test` on PR SHA. Record reviewer decision on optional post-HMAC nonce insert (and if adopted, add `assert!(nonces.is_empty())` after invalid signature). |
| Rate-limit scope honesty: existing proxy `429` nonce cap + backend v4 route rate limits tested; no new HTTP limiter claimed | Proxy `429` capacity test in `push-proxy/src/profile.rs` (and/or `main.rs`); backend existing rate-limit middleware tests (`backend/src/middleware/` rate-limit tests and v4 route rate-limit coverage) | Existing backend rate-limit tests green + new proxy `429` test green. Document in PR evidence that no new proxy HTTP limiter was added (or link maintainer blocker decision). |
| Log redaction: no full token, 20-char token prefix, or canary `title`/`body` in backend or proxy logs on success and error paths; raw legacy `device_id` never logged on attach | `push-proxy/src/profile.rs` `logs_never_contain_canary_token_prefix_or_title_on_send` (staged scoped writer test); `push-proxy/src/fcm.rs` / `apns.rs` log assertions (builder/sender paths have `token_prefix` removed — verify static grep too); backend canary log-capture or static-guard test in `backend/tests/api_v4_native_push_contract.rs` / `push_notifications.rs` unit tests covering `send_push_to_user` and `attach_device` | Proxy `logs_never_contain_canary_token_prefix_or_title_on_send` and backend `token_prefix`/`title` removals staged; backend log-capture/static check must be verified and run green. |
| Core opaque target gate, bounded resolve parse, 22/≤128 charset rules, `FfiPushDedup` 256 FIFO/dedup/clear/no-ref Debug | `mobile/core/tests/push_contract.rs` `target_gate_branches`, `target_ref_validation_and_resolve_body`, `resolved_push_target_parsing_and_bounds`, `push_dedup_tracker_fifo_capacity_clear_and_debug`; `mobile/ffi/src/push_ffi.rs` `mod tests` (`gate_push_target`, `FfiPushDedup`) | Committed on `40939bb5`; run `cargo test --workspace --locked` on final PR head + UniFFI Kotlin/Swift binding generation smoke. |
| #581 Android shell: contextual `POST_NOTIFICATIONS`, channel `rustchat_generic`, `singleTop` + `onNewIntent`, FCM background `notification` tap extras `target_ref`, foreground local generic notification, `FfiPushDedup`, non-200/gate-fail/account-switch → workspace channel list fallback | Android tests under `mobile/android/app/src/androidTest/java/io/rustchat/lite/android/` (or `src/test`): required `PushTargetRouterTest` / `PushNotificationsTest` (exact class names confirmed by #581 PR; staged source files in `android-push` worktree: `PushCoordinator.kt`, `PushTargetRouter.kt`, `PushNotifications.kt`, `LiteFirebaseMessagingService.kt`), plus existing `MainActivityTest.kt` updated for `singleTop`/`onNewIntent` push intent cases | #581 implementation in progress in sibling worktree; client unit/connected tests and emulator run required before #581 merge (not #580 merge). |
| #581 iOS shell: `[.alert, .sound]` only request, `willPresent` `[.banner, .sound]`, tap extracts only `target_ref`, `removeAllDeliveredNotifications` on logout/switch, `FfiPushDedup.clear`, workspace channel list fallback with no modal open, no `UIBackgroundModes` | iOS tests in `mobile/ios/RustChatLiteTests/` (e.g. `LitePushRoutingTests.swift` — final name per #581 PR; existing `LiteAppModelTests.swift` / `SessionControllerTests.swift` extended for logout/account-switch cleanup), plus `mobile/ios/RustChatLite/Info.plist` check (no `UIBackgroundModes` remote-notification) and release build (`xcodebuild ... CODE_SIGNING_ALLOWED=NO build`) on macOS CI | #581 implementation gate; required before #581 merge, tracked separately from #580 ratification. |
| #583 real-device qualification: physical APNs sandbox/prod and FCM delivery, bundle/application binding (`io.rustchat.lite.ios` topic via `APNS_LITE_BUNDLE_ID`, `io.rustchat.lite.android` FCM app), lock-screen/notification-history generic-only display, queued-after-logout non-recall behavior, tap resolve on real network | Real-device runbook/checklist recorded on #583 (`docs/plans/rustchat-lite/resource-benchmark-protocol.md` reference hardware + push qualification evidence attached to #583) | **Not run here and not claimed.** Separate gate before messaging-only beta; never substituted by stub proxy tests. |
