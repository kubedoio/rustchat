# Mobile Permanent Live Acceptance (`live_acceptance.py`)

Tracking: [#707](https://github.com/kubedoio/rustchat/issues/707) (follow-up to #689), [#576](https://github.com/kubedoio/rustchat/issues/576), [#578](https://github.com/kubedoio/rustchat/issues/578).

`mobile/scripts/live_acceptance.py` is a pure Python 3 standard-library orchestrator for disposable mobile live acceptance. It never uses Pinggy URLs, broker tickets, or fixed shared ports. Each Docker run uses a unique Compose project `lite-acc-<random>` (matching `^lite-acc-[a-z0-9]{4,24}$`), dynamically allocated `127.0.0.1` ports, per-run `secrets` passwords/JWT/encryption keys, and tears down containers, volumes, networks, temp dirs, and its loopback control server in `finally`. Existing `lite-e2e` or `rustchat` projects are never referenced or touched.

## What runs

- **Android live suites** (via `adb shell am instrument -w -r`, parsed from raw instrumentation records):
  - `LiveAuthBackendTest`: two online methods together, then `offlineLogoutPhase1Login`, orchestrator `stop_backend`, `offlineLogoutPhase2OfflineAndRecovery` while backend is down, `start_backend` in `finally` (plus health wait), then `offlineLogoutPhase3OnlineRecoveryWorks`. Phase 1 runs alone so later online tests' `store.clearAll()` cannot wipe its persisted session.
  - `LiveMessagingBackendTest`: all 3 live methods.
  - `LiveWsSyncBackendTest`: `livePeerPostedEditDeleteEventsArriveAndDedup`, `liveReconnectReplayDedupAndOrdering`, `liveRevocationDuringActiveWssStopsWithoutReconnectLoop`, then `liveServerRestartRecovery` in a separate `am instrument` process triggered by the orchestrator calling `restart_backend` when logcat reports `LiteWsE2E: ready_for_restart` (25s fallback).
  - `LiteAppStateTest`: **only** its two live methods (`liveAppStateFullJourney`, `liveRemoteRevocationReturnsToLoginAndClearsCaches`) via explicit `Class#method` filters so non-live unit-style methods are not part of live pass/fail accounting.
  - New `LiveAdvancedSessionReplayBackendTest`:
    - `passwordChangeRevokesAllUserASessionsKeepsUserBAndRestores` (#576): two A logins + B, WS for A1; wrong `current_password` returns 4xx with tokens still 200 and zero secrets in bodies; `PUT /api/v4/users/me/password` self change -> 200, A1/A2 401, WS close `4003`, B still 200, old password login 401, new password login 200; `try/finally` restores original password via fresh new-password token and verifies original login.
    - `expiredSessionRejectedAndOtherAccountIsolated`: control `expire_session` -> A token 401, B 200, A password re-login 200; `AuthSessionController.restore()` after expiry returns `RestoreOutcome.None`, wipes `SecureSessionStore`, stays wiped with no extra state transition on repeated `onHttpUnauthorized()`.
    - `realReplayWindowExhaustionResyncReconnectAndSnapshotConvergence` (#578): requires `REALTIME_REPLAY_ENABLED=false` (orchestrator default). Socket A stays connected while user B posts 150 marker messages with 8 OkHttp threads; asserts highest sequenced event on A advances >=135 past cursor `C` (observed: 2 sequenced events/post on `0.6.2`); closes A with 1000; reconnects `GET /api/v4/websocket?connection_id=<old>&sequence_number=<C>` with `Authorization: Bearer <JWT>` header (asserts no token in URL query); asserts `resync_required` (`reason == "replay_window_exceeded"`, non-null `last_seq`, `data.connection_id == new_cid`) before `hello` (`seq == 0`, `new_cid != old_cid`) before sequenced `initial_load`; verifies typed FFI parse via `parseWsEvent`; fetches authoritative HTTP pages `GET /api/v4/channels/{id}/posts?page=N&per_page=200` until all 150 burst IDs and messages found with no duplicate post IDs; marks channel viewed and verifies team `msgCount` converges to 0; then verifies a subsequent live peer post arrives on the same socket with continuous `+1` sequenced frames and no close/failure (no reauth).
  - Optional `BackendTransportSmokeTest` live methods with `--include-smoke` (passes `LITE_SMOKE_BASE_URL` and fresh JWT `LITE_SMOKE_TOKEN`). **`0.6.2` vs #696:** stock image `ghcr.io/kubedoio/rustchat-backend:0.6.2` has the close-handshake bug (#696), so `smokeWebSocketHeaderAuthReceivesHello` fails on close without a #696-fixed backend image. Build a local image from a branch containing #696 (below) and pass `--backend-image` plus `--include-smoke`.
  - Counting: `pass`, `fail`, and `skip` are separate. Assumption skips (`INSTRUMENTATION_STATUS_CODE: -3`) count as `skip`, never `pass`; any expected method missing/unrun from output is recorded as `fail` ("unrun or missing instrumentation result"). Exit code is non-zero if any required suite has `fail > 0` or `skip > 0` (or fails `ok`).

- **iOS `LiveBackendJourneyTests`** (`mobile/ios/RustChatLiteTests/LiveBackendJourneyTests.swift`, registered in `project.pbxproj`):
  - `setUp` throws `XCTSkip` **only** when `LITE_LIVE_BASE_URL` is absent, so standard non-live CI `xcodebuild test` skips `test01`–`test05` cleanly without any broker env in `RustChatLite.xcscheme` (`.xcscheme` is unchanged from main). Live runner asserts `skip == 0`, all 5 expected method results present, and `xcodebuild` exit code 0.
  - `test01`–`test04` adapted from proven harness commit `b8f95dc1` to read `ProcessInfo.processInfo.environment` instead of `LITE_BROKER_TICKET`; all `SessionController`/`PkceSessionClient`/`LiteAppModel`/`LiteWsSync`/`FfiSyncEngine` constructions pass `allowInsecureLocal: true` for `http://127.0.0.1:<port>` (`ServerOrigin` allows cleartext only with `allow_insecure_local` and loopback/emulator host). No `acquire_env` lease is used (one orchestrator owns one disposable backend); `tearDown` calls `unpause_backend` then `start_backend` to restore backend even after failures.
  - `test02` runs all local PKCE negatives unconditionally (non-loopback HTTP origin rejected, S256/mobile URL, cancelled flow, callback carrying `token=` query rejected). It runs the real Dex form flow twice (happy path with revoke-on-logout + superseded/wrong-verifier negative) when `LITE_OIDC_USER`/`LITE_OIDC_PASS` are present; only the remote Dex network form exchange `XCTSkip`s when OIDC env is absent. Docker mode includes local Dex by default, so all 5 tests execute with 0 skips.
  - `test05PasswordChangeExpirationAndSessionIsolationOnLiveBackend` (#576):
    - Two `SessionController` keychain sessions for user A (tokens A1/A2) plus B token; `LiteWsSync` with custom `WsConnection` recording real `task.closeCode` on close.
    - Wrong `current_password` `PUT /api/v4/users/me/password` -> 4xx, A1/A2 still 200, error bodies free of tokens/passwords. Correct change -> 200, A1/A2 401, WS close `4003`, B 200, old password login 401, new password login 200.
    - Restores original password using fresh new-password token (`PUT` 200, acting new token then 401, original password login 200 again); `do/catch` restores password on any failure too. Password change assertions store `await` results in locals before `XCTAssert*` (Swift non-async autoclosure safety).
    - Fresh A session expired via control `expire_session` -> 401 within 10s, B still 200. `LiteAppModel` logged in as A has its model session expired -> `tryRestore()` handles HTTP 401 to `screen == "login"` and removes keychain item; `handleSessionEnded()` clears channels/messages; repeated `tryRestore()` stays on login with no session reconnect loop; original password login still 200.

## Control server API and security model

- Bound **only** to `127.0.0.1` on an ephemeral port (`0`), `ThreadingHTTPServer` with daemon threads. Emulator reaches it via `10.0.2.2:<port>` (Android emulator NAT maps `10.0.2.2` to host loopback).
- Per-run random `cap = secrets.token_urlsafe(32)` kept in memory; compared with `hmac.compare_digest` on UTF-8 bytes of `Authorization: Bearer <cap>`. Never written to files, reports, or logs; passed to Android via instrumentation `-e` and to iOS via `SIMCTL_CHILD_*` process env.
- `POST` JSON only, max body **16 KiB** (413 otherwise, connection closed), 10s socket timeout, action allowlist enforced. Subprocess calls use argv lists (no shell for `psql`/`docker`/`redis-cli`), explicit timeouts, and non-secret error responses (`{"ok": false, "error": "<code>"}`). Never returns tokens. `log_message` silenced.
- Verified Redis session cache key format in `backend/src/auth/revocation.rs`: `session_cache_key(sid)` is `sess:<sid>` (warm positive cache maps sid -> `user_id` UUID string, 60s TTL; `revoked` string is tombstone). Expiry therefore updates Postgres and deletes `sess:<sid>` so the next HTTP request cache-misses to `get_active_session` (`expires_at > NOW()` and `token_version` match) and gets immediate 401.

| Action (`"action"` field) | Extra payload | Effect / response |
|---|---|---|
| `health` | none | `200 {"ok": true}` if `/api/v1/health/live` is 200, else `503 {"ok": false}` |
| `restart_backend` | none | Own compose `restart backend` (or process group restart), waits healthy; recreates `dex-relay` into new backend netns and verifies backend->Dex discovery via `docker exec ... wget` -> `200 {"ok": true}` |
| `stop_backend` | none | Own compose `stop backend`, waits container no longer running -> `200 {"ok": true}` |
| `start_backend` | none | Own compose `start backend`, waits healthy, ensures Dex relay -> `200 {"ok": true}` |
| `pause_backend` / `unpause_backend` | none | `docker compose pause/unpause backend` (idempotent for unpause); process mode maps to stop/start -> `200 {"ok": true}` |
| `expire_session` | `{"session_id": "<UUID>", "user": "a"}` or `"b"`, **or** `{"token": "<its own JWT>"}`, optional `user_id` (must equal resolved fixture UUID) | `session_id` (or JWT `sid`) must match `UUID_RE`; resolved user UUID must be in fixture A/B UUID allowlist (forged JWTs with non-fixture `sub` get 403). Executes `UPDATE user_sessions SET expires_at = NOW() - INTERVAL '1 second' WHERE id = '<uuid>' AND user_id = '<uuid>' RETURNING id` via `docker exec <pg-cid> psql -X -tA -v ON_ERROR_STOP=1 -c ...` (or local `psql <pg_url>` in external mode), requires returned id to match, then `redis-cli DEL sess:<sid>`. 200 `{"ok": true}` on success; 403 outsider, 400 invalid UUID, 404 row not matched |
| `revoke_all_sessions` | `{"user": "a"}` or `"b"` (also accepts fixture MM id/UUID) | Calls backend-native `POST /api/v4/users/<fixture_mm_id>/sessions/revoke/all` with in-memory admin JWT (re-logins admin on 401). Non-fixture `user`/`user_id` gets 403 before any backend call -> `200 {"ok": true}` |
| `close` / `shutdown` | none | `200 {"ok": true}` and shuts down the control HTTP server asynchronously (does not bypass orchestrator `finally` teardown) |

## Environment variables passed to tests

Both runners pass the same logical names; Android uses `am instrument -e KEY VAL`, iOS uses `SIMCTL_CHILD_<KEY>` in `subprocess.run(env=...)` (never scheme XML or command-line arguments):

- Required core: `LITE_LIVE_BASE_URL`, `LITE_LIVE_USER_A`, `LITE_LIVE_PASS_A`, `LITE_LIVE_USER_B`, `LITE_LIVE_PASS_B`, `LITE_TEAM_ID`, `LITE_PUBLIC_CHANNEL_ID`, `LITE_PRIVATE_CHANNEL_ID`, `LITE_DM_CHANNEL_ID`, `LITE_LIVE_USER_A_ID` (MM 26-char id), `LITE_LIVE_USER_B_ID`.
- Control: `LITE_LIVE_CONTROL_URL`, `LITE_LIVE_CONTROL_CAP`.
- Android-only compatibility names: `LITE_LIVE_CHANNEL_ID` (= `LITE_PUBLIC_CHANNEL_ID`, required by `LiveWsSyncBackendTest`/`LiteAppStateTest`). For emulator the script maps `http://127.0.0.1:<port>` -> `http://10.0.2.2:<port>` automatically (override with `--android-base-url`).
- OIDC (set when local Dex or `--oidc-*` external configured): `LITE_OIDC_ISSUER`, `LITE_OIDC_USER` (Dex email used in form login), `LITE_OIDC_PASS`, `LITE_OIDC_USERNAME` (expected `preferred_username`/`/users/me` username).
- `BackendTransportSmokeTest` only (`--include-smoke`): `LITE_SMOKE_BASE_URL` (Android base URL), `LITE_SMOKE_TOKEN` (fresh JWT of user B from `POST /api/v4/users/login` `Token` header, not a PAT).

## Backend modes and OIDC

### `docker` (default on Linux; also works on macOS with Docker Desktop/OrbStack)
- Temporary `compose.yaml` and `dex.yaml` live in a `0700` `tempfile.mkdtemp` dir and have mode `0600`.
- Services: `postgres` (`pgvector/pgvector:pg16`), `redis` (`redis:7-alpine`), `s3` (`rustfs/rustfs:latest`), `backend` (default `ghcr.io/kubedoio/rustchat-backend:0.6.2`, override with `--backend-image`), plus `dex` (`ghcr.io/dexidp/dex:v2.41.1`) and `dex-relay` (`alpine/socat:1.8.0.3`) unless `--no-oidc`.
- No custom Compose network or volume `name:` is set, so Compose prefixes them with the unique project name; all published ports bind `127.0.0.1:<random_port>`.
- Backend env: `AUTH_SESSION_ENFORCEMENT=true`, `REALTIME_REPLAY_ENABLED=false` (default; `--replay-enabled` flips to `true`), `RUSTCHAT_COMPAT_MOBILE_SSO_CODE_EXCHANGE=true`, `RUSTCHAT_CALLS_ENABLED=false`, `RUSTCHAT_SECURITY_RATE_LIMIT_ENABLED=false`, `RUSTCHAT_ENVIRONMENT=development`, `RUSTCHAT_OIDC_ALLOW_PRIVATE_ENDPOINTS=true`, and `RUSTCHAT_SITE_URL=http://127.0.0.1:<backend_port>` (matches iOS loopback base URL and OAuth `srv` claim).
- Local Dex design (so backend and simulator see the exact same issuer `http://127.0.0.1:<dex_port>/dex`): Dex is published on host `127.0.0.1:<dex_port>` -> container `5556`, and `dex-relay` (`socat`) shares the backend container's network namespace (`network_mode: service:backend`) listening on `127.0.0.1:<dex_port>` inside the backend netns and forwarding to `dex:5556` on the private Compose network. Because `docker restart`/`stop`+`start` recreates a backend's network namespace, every `up`/`start`/`restart` recreates `dex-relay` with `--force-recreate --no-deps` and probes discovery from inside the backend container before returning success. Dex entrypoint runs `gomplate` and `user: "0:0"` is set on the disposable Dex container solely so it can read the root-owned mode-0600 `dex.yaml` (bcrypt static password hash is generated per run from the random OIDC password).
- `configure_local_dex_sso` registers `provider_key: "oidc"` (`provider_type: "oidc"`, `auto_provision: true`, scopes `openid profile email`) via `POST /api/v1/admin/sso`, then retries `GET /api/v1/oauth2/oidc/login?...` until backend OIDC discovery via the relay returns a 307/302 `Location` starting with `<issuer>/auth`.

### `external` and `local-process`
- `--backend-url URL` without `--backend-cmd` selects `external` (no lifecycle control: `stop_backend`/`start_backend`/`restart_backend` return 501; `expire_session` works when `--pg-url` and `--redis-url` are given and local `psql`/`redis-cli` exist).
- `--backend-cmd CMD` (with `--mode local-process`, or explicit `--backend-url`) launches `CMD` in its own session (`start_new_session=True`), inherits environment plus `RUSTCHAT_SERVER_PORT`/`RUSTCHAT_SERVER_HOST` derived from `--backend-url`, and implements `stop` (SIGTERM then SIGKILL process group) / `start` / `restart` via `ProcessBackendManager`. Migrations are embedded in the binary (`sqlx::migrate!("./migrations")`), so child cwd (`runtime_dir`) does not need to be the repo dir.
- External OIDC: pass `--oidc-issuer`, `--oidc-user` (email), `--oidc-password` (or `LIVE_ACC_OIDC_PASSWORD` env), `--oidc-username`, and optionally `--oidc-client-id` + `--oidc-client-secret` (or `LIVE_ACC_OIDC_CLIENT_ID`/`LIVE_ACC_OIDC_CLIENT_SECRET`) to auto-register/update `provider_key: "oidc"` on the backend via `/api/v1/admin/sso`. Redirect URI registered in that IdP must be `<RUSTCHAT_SITE_URL>/api/v1/oauth2/oidc/callback` (for loopback CI use `http://127.0.0.1:<backend_port>`), and `srv` must equal the iOS `LITE_LIVE_BASE_URL`.

## Prerequisites and local commands

### Pure Python unit tests (no Docker/device needed)

```bash
python3 -m py_compile mobile/scripts/live_acceptance.py mobile/scripts/live_acceptance_runners.py
python3 -m unittest mobile/scripts/test_live_acceptance.py -v
```

### Local Linux Docker + Android emulator

Prerequisites: Docker Compose v2, Python 3.10+ with bcrypt support (`python3 -m pip install bcrypt` or distro `python3-bcrypt` — falls back to `crypt` BLOWFISH on Python <=3.12), JDK 21, Android SDK 36 + NDK `29.0.14206865`, `cargo-ndk` 4.1.2, Rust Android targets `aarch64-linux-android` and `x86_64-linux-android`, and an already-running emulator you own (script never runs `adb` emulator management, never touches another agent's emulator).

1. Build Rust JNI libs, UniFFI Kotlin bindings, and APKs:
   ```bash
   export JAVA_HOME=/path/to/jdk-21
   export ANDROID_HOME=/path/to/android-sdk
   export ANDROID_NDK_HOME="$ANDROID_HOME/ndk/29.0.14206865"
   export PATH="$JAVA_HOME/bin:$ANDROID_HOME/platform-tools:$PATH"
   cd mobile
   rustup target add aarch64-linux-android x86_64-linux-android
   cargo ndk --platform 29 --target arm64-v8a --target x86_64 \
     --output-dir android/app/src/main/jniLibs build --release --locked -p rustchat-lite-ffi
   ./scripts/generate-bindings.sh "$PWD/android/app/build/generated/uniffi"
   cd android
   gradle :app:assembleDebug :app:assembleDebugAndroidTest
   cd ../..
   ```
   (`mobile/android/app/src/main/jniLibs` is generated locally and is not committed.)

2. Optional: build a backend image containing the #696 close-handshake fix (required for `--include-smoke` pass):
   ```bash
   docker build -t rustchat-backend:696-fix -f docker/backend.Dockerfile backend
   ```

3. Run the live Android suites against a fresh disposable backend:
   ```bash
   python3 mobile/scripts/live_acceptance.py run --suites android \
     --output-dir /tmp/live-acc-android-out
   # With #696-fixed image and WS close smoke included:
   #   add: --backend-image rustchat-backend:696-fix --include-smoke
   # Use a local Dex/compose image mirror or pre-pulled ghcr.io/dexidp/dex:v2.41.1 and alpine/socat:1.8.0.3.
   ```
   Pass `--no-install-apks` only if `app-debug.apk` and `app-debug-androidTest.apk` are already installed on the emulator. Inspect `report.json` (`pass`, `fail`, `skip`, `suites.android.tests`) and `android-instrumentation.log` — all secrets scrubbed, both mode `0600`. Any failure or skip exits `1` (setup/cleanup exception exits `2`).

Running `BackendTransportSmokeTest` manually (e.g. targeted check on an existing stack) also works directly:
```bash
adb shell am instrument -w -r \
  -e LITE_SMOKE_BASE_URL http://10.0.2.2:<backend_port> \
  -e LITE_SMOKE_TOKEN <user-JWT-from-login-Token-header> \
  -e class io.rustchat.lite.android.BackendTransportSmokeTest \
  io.rustchat.lite.android.test/androidx.test.runner.AndroidJUnitRunner
```
(Or via orchestrator with `--suites android --include-smoke` — the script runs just its 3 `smoke*` methods with the two env vars above.)

### Local iOS simulator against disposable Docker backend (macOS)

Prerequisites: Xcode with iOS 16+ simulator runtime, `rustup target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios`, Docker Desktop/OrbStack if using `--mode docker`, and `./scripts/build-ios-xcframework.sh` run first so `mobile/ios/build/RustChatLiteFFI.xcframework` and `mobile/ios/build/generated/rustchat_lite_ffi.swift` exist:

```bash
cd mobile && ./scripts/build-ios-xcframework.sh && cd ..
# Docker backend + local Dex + all 5 iOS tests (0 skips expected):
python3 mobile/scripts/live_acceptance.py run --suites ios \
  --output-dir /tmp/live-acc-ios-out
# Optional explicit simulator UDID:
#   --simulator-id <UDID from xcrun simctl list devices available>
```

Underlying xcodebuild command (secrets only in `SIMCTL_CHILD_*` environment; temp `DerivedData` and `resultBundlePath` deleted in `finally`):
```
xcodebuild -project mobile/ios/RustChatLite.xcodeproj -scheme RustChatLite \
  -destination platform=iOS Simulator,id=<UDID> \
  -derivedDataPath <temp>/DerivedData -resultBundlePath <temp>/LiveTests.xcresult \
  CODE_SIGNING_ALLOWED=NO test -only-testing:RustChatLiteTests/LiveBackendJourneyTests
```

Plain non-live CI (`xcodebuild test` without `LITE_LIVE_BASE_URL`) skips `LiveBackendJourneyTests` via `XCTSkip` because `.xcscheme` carries no live env.

## CI workflow wiring (`.github/workflows/mobile-live-acceptance.yml`)

Parent agent owns `.github/**`. Two patterns are supported on `macos-14`/`macos-15` GitHub runners:

### Option A — macOS runner with Docker available (simplest; includes Dex)
Build backend + XCFramework, then run:
```yaml
      - name: Build iOS XCFramework
        working-directory: mobile
        run: |
          rustup target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios
          ./scripts/build-ios-xcframework.sh
      - name: iOS live acceptance (Docker backend + local Dex)
        run: |
          python3 mobile/scripts/live_acceptance.py run --mode docker --suites ios \
            --output-dir "$RUNNER_TEMP/live-acc-ios-report"
      - name: Upload sanitized report (never upload xcresult or raw env)
        if: always()
        uses: actions/upload-artifact@v4
        with:
          name: mobile-live-acceptance-report
          path: ${{ runner.temp }}/live-acc-ios-report/report.json
          if-no-files-found: warn
```
Android on macOS Docker mode works the same with `--suites android` once emulator is booted and APKs built (`--include-smoke` only with `--backend-image` built from #696 branch).

### Option B — macOS runner without Docker (Homebrew Postgres+pgvector/Redis/MinIO + cargo-built `rustchat`)

This exact shell sequence can be pasted into a workflow `run:` step (GitHub `macos-14`/`macos-15` images include Go and Xcode; Homebrew provides `postgresql@16`, `pgvector`, `redis`, `minio`). It uses native `psql`/`redis-cli` for `expire_session`, native Dex on host loopback (no socat relay needed — native backend reaches `127.0.0.1:<dex_port>` directly), and `--mode local-process --backend-cmd` so the control server can `stop_backend`/`start_backend`/`restart_backend` the cargo-built backend process group.

```bash
set -euo pipefail
brew list postgresql@16 >/dev/null 2>&1 || brew install postgresql@16
brew list pgvector >/dev/null 2>&1 || brew install pgvector
brew list redis >/dev/null 2>&1 || brew install redis
brew list minio >/dev/null 2>&1 || brew install minio
brew link --force postgresql@16 || true

SVC_DIR="${RUNNER_TEMP:-/tmp}/lite-acc-native"
mkdir -p "$SVC_DIR/bin" && chmod 700 "$SVC_DIR"
free_port() { python3 -c 'import socket;s=socket.socket();s.bind(("127.0.0.1",0));print(s.getsockname()[1]);s.close()'; }
PG_PORT=$(free_port); REDIS_PORT=$(free_port); BACKEND_PORT=$(free_port); DEX_PORT=$(free_port); S3_PORT=$(free_port); CONSOLE_PORT=$(free_port)
printf "export REDIS_PORT=%s\nexport PG_PORT=%s\n" "$REDIS_PORT" "$PG_PORT" > "$SVC_DIR/ports.env"

PG_DATA="$SVC_DIR/pgdata"
initdb -D "$PG_DATA" -U postgres --auth=trust >/dev/null
pg_ctl -D "$PG_DATA" -o "-h 127.0.0.1 -p $PG_PORT -c listen_addresses=127.0.0.1" -l "$SVC_DIR/pg.log" start
psql "postgres://postgres@127.0.0.1:$PG_PORT/postgres" -v ON_ERROR_STOP=1 -c "CREATE DATABASE rustchat;"
psql "postgres://postgres@127.0.0.1:$PG_PORT/rustchat" -v ON_ERROR_STOP=1 -c "CREATE EXTENSION IF NOT EXISTS vector;"

redis-server --port "$REDIS_PORT" --bind 127.0.0.1 --save "" --appendonly no --daemonize yes \
  --pidfile "$SVC_DIR/redis.pid" --logfile "$SVC_DIR/redis.log"

# Random MinIO root credentials (loopback-only). Backend `ensure_bucket()` creates the bucket automatically on startup.
S3_AK="LK$(python3 -c 'import secrets;print(secrets.token_hex(10).upper())')"
S3_SK="$(python3 -c 'import secrets;print(secrets.token_hex(24))')"
MINIO_ROOT_USER="$S3_AK" MINIO_ROOT_PASSWORD="$S3_SK" nohup minio server "$SVC_DIR/minio-data" \
  --address "127.0.0.1:$S3_PORT" --console-address "127.0.0.1:$CONSOLE_PORT" >"$SVC_DIR/minio.log" 2>&1 &
echo $! > "$SVC_DIR/minio.pid"

# Build Dex v2.41.1 natively with pinned module version, and a venv with bcrypt for static password hash.
GOBIN="$SVC_DIR/bin" go install github.com/dexidp/dex/cmd/dex@v2.41.1
python3 -m venv "$SVC_DIR/venv"
"$SVC_DIR/venv/bin/pip" install -q bcrypt

# Generate random secrets and write native dex.yaml (0600) reusing the orchestrator's proven Dex config builder.
"$SVC_DIR/venv/bin/python" - "$SVC_DIR" "$DEX_PORT" "$BACKEND_PORT" "$S3_AK" "$S3_SK" > "$SVC_DIR/secrets.env" <<'PY'
import shlex, sys
from pathlib import Path
sys.path.insert(0, "mobile/scripts")
import live_acceptance as la
svc_dir, dex_port, backend_port = Path(sys.argv[1]), int(sys.argv[2]), int(sys.argv[3])
site = f"http://127.0.0.1:{backend_port}"
d = la.make_dex_settings(site, dex_port)
yaml_text = la.build_dex_yaml(d).replace('http: "0.0.0.0:5556"', f'http: "127.0.0.1:{dex_port}"')
la.write_private_text(svc_dir / "dex.yaml", yaml_text)
sec = la.make_runtime_secrets()
vals = {
    "JWT_SECRET": sec["jwt_secret"], "ENC_KEY": sec["encryption_key"],
    "JWT_ISS": sec["jwt_issuer"], "JWT_AUD": sec["jwt_audience"],
    "ADMIN_USER": sec["admin_user"], "ADMIN_PW": sec["admin_password"],
    "S3_AK": sys.argv[4], "S3_SK": sys.argv[5], "S3_BUCKET": sec["s3_bucket"],
    "OIDC_ISSUER": d["issuer"], "OIDC_EMAIL": d["email"], "OIDC_USERNAME": d["username"],
    "OIDC_PASSWORD": d["password"], "DEX_CLIENT_ID": d["client_id"], "DEX_CLIENT_SECRET": d["client_secret"],
}
for k, v in vals.items():
    print(f"export {k}={shlex.quote(v)}")
PY
chmod 600 "$SVC_DIR/secrets.env"
source "$SVC_DIR/secrets.env"

nohup "$SVC_DIR/bin/dex" serve "$SVC_DIR/dex.yaml" >"$SVC_DIR/dex.log" 2>&1 &
echo $! > "$SVC_DIR/dex.pid"
for i in $(seq 1 60); do curl -fsS "$OIDC_ISSUER/.well-known/openid-configuration" >/dev/null && break; sleep 1; done

export CARGO_TARGET_DIR="$GITHUB_WORKSPACE/.ci-target"
cargo build --release --locked --manifest-path backend/Cargo.toml --bin rustchat
BACKEND_BIN="$CARGO_TARGET_DIR/release/rustchat"
(cd mobile && ./scripts/build-ios-xcframework.sh)

# Environment inherited by ProcessBackendManager child process (`rustchat`) and scripts.
export RUSTCHAT_SERVER_HOST=127.0.0.1 RUSTCHAT_SERVER_PORT=$BACKEND_PORT \
  RUSTCHAT_ENVIRONMENT=development RUSTCHAT_SITE_URL="http://127.0.0.1:$BACKEND_PORT" \
  RUSTCHAT_DATABASE_URL="postgres://postgres@127.0.0.1:$PG_PORT/rustchat" \
  RUSTCHAT_REDIS_URL="redis://127.0.0.1:$REDIS_PORT" \
  RUSTCHAT_JWT_SECRET="$JWT_SECRET" RUSTCHAT_JWT_ISSUER="$JWT_ISS" RUSTCHAT_JWT_AUDIENCE="$JWT_AUD" \
  RUSTCHAT_ENCRYPTION_KEY="$ENC_KEY" RUSTCHAT_ADMIN_USER="$ADMIN_USER" RUSTCHAT_ADMIN_PASSWORD="$ADMIN_PW" \
  RUSTCHAT_S3_ENDPOINT="http://127.0.0.1:$S3_PORT" RUSTCHAT_S3_PUBLIC_ENDPOINT="http://127.0.0.1:$S3_PORT" \
  RUSTCHAT_S3_BUCKET="$S3_BUCKET" RUSTCHAT_S3_ACCESS_KEY="$S3_AK" RUSTCHAT_S3_SECRET_KEY="$S3_SK" RUSTCHAT_S3_REGION=us-east-1 \
  AUTH_SESSION_ENFORCEMENT=true REALTIME_REPLAY_ENABLED=false RUSTCHAT_COMPAT_MOBILE_SSO_CODE_EXCHANGE=true \
  RUSTCHAT_CALLS_ENABLED=false RUSTCHAT_SECURITY_RATE_LIMIT_ENABLED=false RUSTCHAT_OIDC_ALLOW_PRIVATE_ENDPOINTS=true

# Do NOT pre-start rustchat manually: orchestrator --backend-cmd starts and owns it via ProcessBackendManager.
set +x
"$SVC_DIR/venv/bin/python" mobile/scripts/live_acceptance.py run --mode local-process \
  --backend-cmd "$BACKEND_BIN" --backend-url "http://127.0.0.1:$BACKEND_PORT" \
  --pg-url "postgres://postgres@127.0.0.1:$PG_PORT/rustchat" --redis-url "redis://127.0.0.1:$REDIS_PORT" \
  --admin-user "$ADMIN_USER" --admin-password "$ADMIN_PW" \
  --oidc-issuer "$OIDC_ISSUER" --oidc-user "$OIDC_EMAIL" --oidc-username "$OIDC_USERNAME" \
  --oidc-client-id "$DEX_CLIENT_ID" --oidc-client-secret "$DEX_CLIENT_SECRET" \
  --suites ios --output-dir "${RUNNER_TEMP:-/tmp}/live-acc-ios-report"
```

Separate `always()` cleanup step in workflow YAML (stops native daemons that survive between steps):
```yaml
      - name: Cleanup native services
        if: always()
        shell: bash
        run: |
          SVC_DIR="${RUNNER_TEMP:-/tmp}/lite-acc-native"
          [ -f "$SVC_DIR/ports.env" ] && source "$SVC_DIR/ports.env"
          [ -f "$SVC_DIR/dex.pid" ] && kill "$(cat "$SVC_DIR/dex.pid")" 2>/dev/null || true
          [ -f "$SVC_DIR/minio.pid" ] && kill "$(cat "$SVC_DIR/minio.pid")" 2>/dev/null || true
          if [ -n "${REDIS_PORT:-}" ]; then redis-cli -p "$REDIS_PORT" shutdown nosave 2>/dev/null || true; fi
          [ -d "$SVC_DIR/pgdata" ] && pg_ctl -D "$SVC_DIR/pgdata" stop -m fast 2>/dev/null || true
          rm -rf "$SVC_DIR" "$GITHUB_WORKSPACE/.ci-target"
```

Upload only `report.json` with `if: always()` (`actions/upload-artifact@v4`, `path: ${{ runner.temp }}/live-acc-ios-report/report.json`); `report.json` and scrubbed logs are written `0600` and never contain passwords/JWTs/cap.

## Cleanup guarantees and report model

- Orchestrator `finally` runs in order: `ControlServer.stop()` (`shutdown()` only if `serve_forever` thread was started — avoids `BaseServer.shutdown()` pre-start deadlock — then `server_close()` and thread join) -> `manager.cleanup()` (`docker compose -p <project> down -v --remove-orphans` or process group `stop()`) -> `shutil.rmtree(runtime_dir)`. Temporary Xcode `DerivedData` and `.xcresult` bundle directories are deleted in `run_ios` `finally`; only scrubbed `ios-xcodebuild.log` and summary JSON are optionally written to `--output-dir`.
- `save_report` serializes only sanitized report data: `scrub()` replaces all known passwords/JWTs/cap/secrets (sorted longest-first so overlapping secrets cannot leave suffix fragments) with `<redacted>`, plus `Authorization: Bearer ...` and `eyJ...` JWT patterns. `save_report` refuses to write if any known secret string still appears in serialized output. `report.json` and logs are written with mode `0600`.
- `xcodebuild`/`gradle`/`adb` output is only persisted after `scrub()`. `--dry-run` renders Compose YAML with every secret value replaced and never invokes Docker or any subprocess (verified by unit test).

## Known limitations (as of this change)

- Docker-mode control `stop_backend`/`start_backend`/`restart_backend` and iOS/Android runners were verified for backend bring-up, fixture bootstrap, Dex OIDC discovery + host form/code-exchange flow, session expiry/401 isolation, revoke-all isolation, restart/pause/unpause, cleanup, and Rust/Gradle compilation. Android `am instrument` execution and iOS simulator `xcodebuild test` require emulator/macOS hardware and were not executed here.
- Swift sources cannot be compiled on Linux; `LiveBackendJourneyTests.swift` was checked manually against `origin/main` `SessionController`, `PkceSessionClient`, `LiteAppModel`, `LiteWsSync`, `FfiSyncEngine`, and `SessionKeychainStore` signatures (and async `XCTAssert` autoclosure rules) — run on a macOS simulator before merging.
- Local Dex uses a Python bcrypt hash; Python builds without `bcrypt` module or `crypt` BLOWFISH support must pass `--no-oidc` or external `--oidc-*` (default `docker` mode on Linux with `python3-bcrypt` or pip `bcrypt` works out of the box).
- If `--no-oidc` is used without external `--oidc-*`, iOS `test02` `XCTSkip`s its remote Dex step and the live runner reports `skip=1` and exits non-zero by design.
- `--include-smoke` (`BackendTransportSmokeTest` close assertion) requires `--backend-image` built from #696; default backend `0.6.2` fails its WS close expectation (upstream #696 bug, not an orchestrator issue).
