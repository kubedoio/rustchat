# Decision Note: #576 Android system-browser OAuth callback bridge

**Date:** 2026-12-30
**Tracking:** #576
**Risk tier:** elevated

## What was decided

OAuth runs in the real system browser (`Intent.ACTION_VIEW` against the canonical HTTPS login URL), never a WebView. An exported `OAuthCallbackActivity` (`singleTop`, `Theme.Translucent.NoTitleBar`) is registered solely for `VIEW` + `DEFAULT` + `BROWSABLE` with `android:scheme="mmauth" android:host="callback"` (no wildcard path/host, no `http`/`https` filter) and preserves `android:allowBackup="false"`. On `onCreate`/`onNewIntent` it only enqueues `dataString` for `ACTION_VIEW` intents up to 8192 chars into a process-local bounded `ArrayBlockingQueue(16)` singleton and calls `finish()` immediately — it never retains an Activity context or static View, never persists tokens itself, and never handles `MainActivity`. Delivery via OS intent does not trust the callback blindly: `PkceSessionClient.handleRedirect` re-validates scheme, host, `srv` origin, and rejects token parameters before exchanging `login_code` + PKCE verifier. The end-to-end browser test is opt-in via instrumentation arg `LITE_RUN_BROWSER_PKCE=1` so hosted `connectedDebugAndroidTest` skips it cleanly.

## Why

A system-browser flow keeps cookies, TLS trust, and the Pinggy/Dex web session in Chrome rather than a WebView, while a narrow custom-scheme `mmauth://callback` filter avoids intercepting unrelated links or accepting redirects for other hosts. A small bounded queue decouples the short-lived transparent callback Activity from the test/session coroutine without leaking Activity references or dropping callbacks on rapid configuration teardown. Residual local login-DoS scope: any installed app can explicitly start the exported `OAuthCallbackActivity` with a syntactically valid `srv`-matching `mmauth://callback` link (or fill the bounded 16-slot queue), causing the first valid-shaped callback to consume `pending` and fail server exchange, which aborts the in-flight login (the user can retry). This is retryable availability-only local DoS, **not** account injection or token theft, because backend exchange cryptographically verifies stored `state` plus the PKCE S256 `code_verifier` (`exchange_code_with_sso_verification`, atomic one-time Redis code) and `state` is not echoed in backend redirect URLs (`callback.rs:294-297`).
