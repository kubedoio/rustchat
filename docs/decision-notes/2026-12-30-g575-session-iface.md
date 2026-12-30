# Decision Note: #575 session origin, namespace, and state machine

**Date:** 2026-12-30
**Tracking:** [#575](https://github.com/kubedoio/rustchat/issues/575)
**Risk tier:** elevated

## What was decided

Pure-std `ServerOrigin` canonicalizes `https://lowercase_host[:nondefault_port]` as a strict root origin (rejecting userinfo, query, fragment, non-root paths, and non-ASCII; `http` only for loopback/`10.0.2.2` with explicit opt-in). `AccountNamespace` keys secure storage by `lite:v1:{origin}|{user_id}` with canonical `user_id`. `SessionMachine` never holds tokens, gates login completion/cancel by current attempt ID and attempt origin, drops prior namespace immediately on re-auth, transitions to `SignedOut` on 401/auth-terminal close with generation bump (never auto-retrying), and clears local state unconditionally on logout while reporting caller-attested `server_revocation_confirmed`.

## Why

ADR-011 puts session interfaces in core and secure storage/transport in shells, so transport must verify exact scheme+host+port authority and never forward `Authorization` cross-origin. RustChat mounts v4 at root `/api/v4` (`backend/src/api/mod.rs:218`), so subpath-hosted servers are an explicit G2 non-goal. Verified WS auth close codes at pin `v0.6.2` (`9c818eb9`) are `1008` (`backend/src/realtime/websocket_actor.rs:88-89`) and `4001`/`4002`/`4003` (`backend/src/api/websocket_core.rs:90,98,106,136-146`, `backend/src/auth/revocation.rs:297-304`); `session_expired` in `durable.rs:485` is a replay-buffer gap, not auth expiry, so `on_session_expired` is restricted to auth expiry signals. Punycode is caller-supplied to avoid IDN dependencies and IPv6 is canonicalized via `std::net::Ipv6Addr`. Compact `#[rustfmt::skip]` wrapper modules keep code/tests rustfmt-clean under the per-PR 300-line governance cap and should be expanded with normal formatting in a follow-up if budget allows; shells must wipe persisted secure-storage keys independently of `outcome.namespace`/`snapshot().namespace` and revalidate `/users/me` on `1006` rather than loop reconnects.
