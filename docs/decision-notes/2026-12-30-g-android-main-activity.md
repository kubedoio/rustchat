# Decision Note: Android MainActivity real app shell
**Date:** 2026-12-30
**Tracking:** [#576](https://github.com/kubedoio/rustchat/issues/576) / [#577](https://github.com/kubedoio/rustchat/issues/577) / [#578](https://github.com/kubedoio/rustchat/issues/578)
**Risk tier:** elevated

## What was decided
Replace the G1 ID-normalization `MainActivity` screen with `LiteRootApp` bound to one Activity-scoped `LiteAppState` (closed in `onDestroy`), forwarding `onStart`/`onStop` to `setForeground` and preserving the `LiteStartupMarkers` frame-commit callback. Password login runs on `Dispatchers.IO` via coroutine scope, password input uses `PasswordVisualTransformation` and `remember` (not `rememberSaveable`), and SSO launches system browser via `ACTION_VIEW` (`beginSsoBrowserIntent` + `OAuthCallbackBus` worker, no WebView). Login, channels (unread/offline/banner states), and messages (composer, history, retry, inline edit/delete, logout) all render existing plain-`Text` screens with 48dp touch targets.

## Why
The shell must exercise the tested #576/#577/#578 controllers on a real emulator instead of a prototype normalizer, while keeping blocking HTTP off the main thread. `MessagesScreen` gains optional `onEdit`/`onDelete`/`selfUserId` callbacks with defaults and edit controls for `sendState == "sent"` items (`selfUserId` empty or matching sender) plus `busy`-gated Sign out buttons so existing #577 call sites and tests compile unchanged. Password fields are masked for both display and accessibility semantics (`SemanticsProperties.Password`), never saved to instance state, and offline/revocation returns land on the login screen with local-only revocation disclosure banners.
