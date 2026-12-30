# Decision Note: Android app state holder wiring auth, messaging, and WS
**Date:** 2026-12-30
**Tracking:** [#576](https://github.com/kubedoio/rustchat/issues/576) / [#577](https://github.com/kubedoio/rustchat/issues/577) / [#578](https://github.com/kubedoio/rustchat/issues/578)
**Risk tier:** elevated

## What was decided
`LiteAppState` owns Compose `mutableStateOf` workspace state and shares one `FfiSessionMachine` and `SecureSessionStore` across `AuthSessionController` and `PkceSessionClient`, calling `auth.restore()` after PKCE exchange so `persistedStorageKey`/`boundToken` tracking and machine state converge before `startWorkspace`. Public methods run synchronously on caller IO threads (never storing password/token in state properties), start `ForegroundWsSync` with `startForeground`/`setForeground(true)`, dedupe `posted`/`post_edited`/`post_deleted` through `MessagingController.applyIncomingPost`, and reload active page and channel list in `snapshotLoader`.

## Why
One session machine prevents divergent phase/user state between password and PKCE login, and `auth.restore()` binds auth's `persistedStorageKey` so `auth.onHttpUnauthorized()` wipes only this session's namespace via `removeIfTokenMatches`, never cross-account `clearAll()`. `MessagingController` and `ForegroundWsSync` token providers bind to `{ store.load(storageKey)?.token }` (never global `store.active()`), and every callback, `snapshotLoader`, and async page completion checks controller identity (`msg === m`) plus active channel ID before writing state; `onAuthRequired` passes its captured `m` to `handleRemoteSessionEnded(expected)` under lock so a stale bridge cannot tear down a newer workspace. Offline logout surfaces `LogoutResult.serverRevocationConfirmed == false` as an explicit local-only disclosure banner, and error banners expose only static kind strings rather than exception messages that could carry URLs or server bodies.
