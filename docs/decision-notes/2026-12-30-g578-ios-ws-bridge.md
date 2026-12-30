# Decision Note: iOS foreground WSS sync bridge

**Date:** 2026-12-30
**Tracking:** [#578](https://github.com/kubedoio/rustchat/issues/578)
**Risk tier:** elevated

## What was decided

LiteWsSync drives FfiSyncEngine over native URLSessionWebSocketTask with bearer-token headers, cancellable receive and reconnect Tasks, stale-socket generation guards, and serial main-queue event callbacks. Disconnects close sockets, cancel timers, and clear an in-flight snapshot via engine close handling while a snapshot generation token ignores stale loader completions, and terminal close or HTTP 401 enters terminal_auth without reconnect.

## Why

Native URLSession keeps auth headers out of URLs and avoids third-party socket dependencies while preserving ADR-009 foreground-only sync. Generation checks and coalesced snapshot completion prevent background interruptions or late completions from leaving snapshot_in_flight stuck or resurrecting closed sockets.
