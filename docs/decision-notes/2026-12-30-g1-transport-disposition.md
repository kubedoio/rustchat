# Decision Note: G1 transport disposition for native messaging

**Date:** 2026-12-30
**Tracking:** [#688](https://github.com/kubedoio/rustchat/issues/688) / [#574](https://github.com/kubedoio/rustchat/issues/574)
**Risk tier:** elevated

## What was decided

G2 production code uses the platform HTTPS/WSS transports owned by the native
shells: OkHttp on Android and `URLSession`/`URLSessionWebSocketTask` on iOS, with
tokens and sockets kept in the shells and Rust/UniFFI limited to bounded DTO and
protocol logic per ADR-011. The Rust `transport-probe` feature remains strictly
opt-in (off by default, never wired into UniFFI or UI) for regression comparison
only. This note records the G2 transport disposition under ADR-011; any formal
ADR-011 text delta replacing its pre-benchmark wording is escalated to maintainer
`senolcolak` (code owner of `docs/adr/**`, which `mobile-agent` cannot edit).

## Why

- **Certificates and enterprise CA:** OkHttp and `URLSession` validate against the
  OS trust store and platform enterprise CA policy (Android system CA policy and
  `networkSecurityConfig`; iOS ATS and OS trust evaluation). The Rust probe builds
  `RootCertStore::empty()` with only the supplied fixture CA, loads no platform
  roots, and would require new custom trust plumbing for enterprise CAs. On-device
  enterprise CA verification stays tracked in #576.
- **Authenticated WSS:** Both platform clients pass `Authorization: Bearer` in the
  upgrade request (OkHttp `Request.Builder().header`, iOS `URLRequest` header on
  `URLSessionWebSocketTask`) and support the `authentication_challenge` frame flow,
  verified in #683/#684. `probe_ws` (#685) supports the same two modes, but every
  probe test ran only against local MockWebServer/`rcgen` loopback fixtures or
  offline unit assertions — never against a live disposable `v0.6.2` (`9c818eb9`)
  backend. Backend WS auth requires a JWT session token, not a PAT.
- **Cancellation and lifecycle:** OkHttp `Call.cancel()`/`WebSocket.cancel()`
  callbacks were verified in #676 emulator instrumentation; iOS uses
  `cancel(with:)` inside task-group timeout teardown (#684, where immediate
  post-cancel state checks proved non-deterministic). The Rust probe is blocking
  synchronous I/O bounded by socket deadlines, with no async lifecycle/callback
  model and non-deterministic external-cancellation handling.
- **FFI ownership and dependency/size cost:** Keeping networking in shells avoids
  moving tokens, sockets, and cancellation callbacks across UniFFI and adds zero
  Rust production dependencies (`URLSession` is an OS framework; OkHttp `5.4.0` is
  already pinned in CI and moves from `androidTestImplementation` to production).
  The Rust probe adds optional `rustls`/`ring`: +11 strict unique normal crates
  (14→25; #682's 17→30 / +13 counts `(*)`-marked `cargo tree` lines). On this Linux
  x86_64 host (`rustc 1.97.1`, `2896ae8a`, pinned `mobile/Cargo.lock`), an external
  binary linking `fetch_me` grew by **+1,605,392 B (~1.53 MiB) stripped**
  (337,696→1,943,088 B; #682 measured +1,597,672 B ≈ 1.52 MiB), and linking
  `probe_ws` too by **+1,667,248 B (~1.59 MiB)**. Default release
  `librustchat_lite_ffi.so` (686,616 B unstripped / 502,504 B stripped) has zero
  `rustls` or `ring` symbols. These are Linux host figures, not APK/IPA or device
  budget numbers; Android/iOS size deltas on reference devices stay unmeasured.
- **Missing hardware is not a code gate:** Authenticated `LITE_SMOKE_*` runs skipped
  in hosted CI and physical-device smoke and size, memory, cold-start, idle-network,
  and battery measurements were never recorded. Those measurements are deferred
  explicitly to #583 (device lab / maintainer `senolcolak`), not marked passed, and
  do not block G2 core, auth, messaging, or realtime development.

## Scope and removal condition

This disposition governs G2 (#575–#578) implementation only; it grants no release
or beta approval (#582, #583, and #419 remain separate gates) and changes no
provisional ADR-011 budget. Remove `transport-probe` (and its optional
`rustls`/`ring` edges) once G2 platform transport tests cover equivalent auth,
timeout, and size bounds and the maintainer approves cleanup.
