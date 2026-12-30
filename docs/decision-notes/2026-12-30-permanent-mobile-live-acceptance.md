# Decision Note: Permanent mobile live acceptance with env-only secrets and loopback control

**Date:** 2026-12-30
**Tracking:** [#707](https://github.com/kubedoio/rustchat/issues/707), [#576](https://github.com/kubedoio/rustchat/issues/576), [#578](https://github.com/kubedoio/rustchat/issues/578)
**Risk tier:** elevated

## What was decided

Make `LiveBackendJourneyTests` (`test01`–`test04` from `b8f95dc1` plus new `test05` password-change/session-expiration test) and new Android `LiveAdvancedSessionReplayBackendTest` (password-change revocation, session-expiry isolation, real 128-ring replay-window exhaustion resync/snapshot convergence) permanent repo tests driven entirely by process environment and instrumentation arguments, and orchestrate them via pure-stdlib `mobile/scripts/live_acceptance.py`. Docker mode creates an isolated `lite-acc-<random>` Compose stack on dynamically allocated `127.0.0.1` ports with `REALTIME_REPLAY_ENABLED=false` and a local Dex OIDC provider (plus backend-netns socat relay recreated on every backend start/restart), so iOS `test02` runs all five tests without skips; `--mode local-process --backend-cmd` or `--mode external` supports macOS CI runners without Docker.

## Why

Broker tickets and Pinggy URLs kept live journey tests out of `main` CI and tied them to an external host; permanent tests must skip only when `LITE_LIVE_BASE_URL` is absent in ordinary non-live runs, while the live orchestrator treats any skip, failure, or unrun expected method as non-pass and exits non-zero. Password self-change (`PUT /api/v4/users/me/password`) revokes all user sessions and bumps `token_version` (HTTP 401 for all A sessions, WS close `4003`, other accounts untouched), and `user_sessions` expiry plus `DEL sess:<sid>` in Redis forces immediate PostgreSQL revalidation (401) — both verified against disposable `0.6.2` locally. Keeping all secrets in memory and passing them via `SIMCTL_CHILD_*` env or instrumentation `-e` args leaves `.xcscheme` and committed files secret-free; `--include-smoke` (`BackendTransportSmokeTest` close assertion) remains opt-in with `--backend-image` until a #696-fixed backend image is supplied.

## Security model and CI integration

Loopback control server binds only `127.0.0.1` on an ephemeral port with a per-run `secrets.token_urlsafe` capability compared via `hmac.compare_digest`, max 16 KiB JSON bodies, action allowlist, UUID regex validation, and a fixture user UUID allowlist for `expire_session`/`revoke_all_sessions` (never arbitrary user IDs, `RETURNING id` ownership check before `DEL sess:<sid>`), subprocess timeouts, and non-secret responses. All temp/secret files use mode `0600` inside `0700` dirs; Compose teardown (`down -v --remove-orphans` on only its own project), process-group stop, control-server shutdown, and temp-dir removal run in `finally`, and reports/logs pass longest-first `scrub()` plus JWT/Bearer redaction before writing (`0600`) and refuse to write residual secrets. For CI wiring (see `mobile/docs/live-acceptance.md` for copy-paste steps for parent-owned `.github/workflows/mobile-live-acceptance.yml`), secrets are generated per run with `secrets` and injected only via environment/instrumentation args, with `upload-artifact` restricted to sanitized `report.json` and never raw `.xcresult` bundles.
