# Decision Note: iOS reconnect initial_load snapshot refresh

**Date:** 2026-12-30
**Tracking:** [#578](https://github.com/kubedoio/rustchat/issues/578)
**Risk tier:** elevated

## What was decided

LiteAppModel treats a WebSocket `initial_load` frame (the backend's post-reconnect snapshot hint after `hello` and replay) as a trigger to reload channels, team unread, and the open channel's latest page over HTTP through the existing generation-guarded `refreshSnapshotOnMain`, and clears stale `statusBanner` on successful `send`/`retry`. Core `SyncEngine` hello/resume and FFI contracts are unchanged.

## Why

Pinned backend `v0.6.2` assigns stream sequence numbers only to hub events forwarded while a socket is connected, so a foreground resume on the same `connection_id` receives `missed_count: 0`, `hello.seq == last_seq` (no `replaced` refresh), followed by an `initial_load` hint that carries no post page; without treating `initial_load` as an HTTP snapshot hint (as Android's live resume path already does), posts sent while backgrounded never reach iOS. Referenced by ADR-009 and ADR-011 foreground resume semantics.
