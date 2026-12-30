# Decision Note: Bounded OkHttp transport for Android shell

**Date:** 2026-12-30
**Tracking:** [#576](https://github.com/kubedoio/rustchat/issues/576)
**Risk tier:** elevated

## What was decided

`BoundedHttpClient` wraps OkHttp `5.4.0` as a synchronous blocking transport with OS trust only, redirects and connection-failure auto-retry disabled, `CookieJar.NO_COOKIES`, no HTTP cache, 10 s/15 s/15 s/30 s connect/read/write/call timeouts, and a per-call streamed byte cap (default 4 MiB ceiling) applied after gzip decompression. `Set-Cookie`/`Set-Cookie2` are stripped from results, bearer tokens go only in the `Authorization` header, and production requests reject URL userinfo. The `okhttp:5.4.0` dependency moves from `androidTestImplementation` to `implementation` so release builds carry it, and `<uses-permission android:name="android.permission.INTERNET" />` is added to `src/main/AndroidManifest.xml` (previously debug-only) so release builds can make API calls; cleartext remains debug-only.

## Why

G2 native shells own HTTPS per ADR-011 and #688, and #576 API calls need a small, bounded HTTP helper in `main` without new dependencies or coroutines. Disabling auto-retry avoids silently duplicating non-idempotent POST sends after ambiguous connection failures; deliberate retries stay with the sync layer and `client_msg_id`. Refusing redirects and cookies blocks cross-origin token forwarding and cookie persistence. Promoting OkHttp to `implementation` and adding `INTERNET` to the main manifest (merged into release; debug keeps its cleartext override for `10.0.2.2` fixtures) is required for release networking and audited in #575/#582.
