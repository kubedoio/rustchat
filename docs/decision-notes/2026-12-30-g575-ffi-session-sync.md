# Decision Note: #575 UniFFI session and sync objects

**Date:** 2026-12-30
**Tracking:** [#575](https://github.com/kubedoio/rustchat/issues/575) (supports [#576](https://github.com/kubedoio/rustchat/issues/576) and [#578](https://github.com/kubedoio/rustchat/issues/578))
**Risk tier:** elevated

## What was decided

Export `SessionMachine`, `SyncEngine`, and `OutboxTracker` as thread-safe UniFFI objects (`FfiSessionMachine`, `FfiSyncEngine`, `FfiOutboxTracker`) wrapping `Mutex` interior state with `Arc<Self>` constructors. Every sync method returns a uniform `FfiSyncBatch { effects, events }` splitting non-`Event` effects from `WsEventRecord`s so shells never double-handle events. `LogoutFfiRecord` and `SessionInvalidationRecord` omit the prior `namespace` field; hostile negative/overflow `i64` inputs map to safe non-panicking defaults (`None`, `false`, `0`, or `InvalidInput`). Tokens never cross or enter these objects, and `session_expired` resync reasons remain snapshot-refresh signals rather than auth invalidation.

## Why

Shell callers track persisted namespace/storage keys and secure-storage tokens independently, so exposing cleared in-memory namespaces in logout results invites wiping the wrong key or skipping token deletion. Separating `events` from `effects` lets Kotlin/Swift run one uniform effect loop without pattern-matching an enum with associated payloads. Mutex poisoning is recovered via `into_inner()` and core validation runs before state mutation so malformed frames or extreme integers cannot panic or corrupt state across FFI.
