# Decision Note: #577 Android messaging core controller

**Date:** 2026-12-30
**Tracking:** #577
**Risk tier:** elevated

## What was decided

`MessagingController` keeps an in-memory-only cache (no persistent history or outbox): newest-first (`createAt` DESC, oldest at end) lists bounded to 500 items per channel across at most 200 tracked channels via access-order `LinkedHashMap` eviction. Sends use core `FfiOutboxTracker` and a fresh UUID `client_msg_id`: optimistic bubbles render `sending`/`failed` and are replaced on 2xx by `parsePost` with strict `post.id` dedup (`outbox.complete` plus per-channel ID maps; WS `applyIncomingPost` never fuzzy-matches by text, and `deleteAt > 0`/DELETE evict). `retryMessage` reuses the exact original `client_msg_id` and draft so backend dedup returns the existing post without duplicates. Ambiguous failures (network `IOException`, 429/5xx, unparseable 2xx body) mark the key ambiguous, keep the bubble visibly `failed` (never claiming delivered), and record `lastErrorKind`; non-retryable 4xx rejections remove the optimistic bubble and clear the tracker once no optimistic bubbles remain (so orphaned keys never wedge the 64-entry cap). `before` pages merge by `post.id` and shrink `per_page` up to 4 times via `shrinkPerPageOnOversize` on both `PostPage` `InputTooLarge` and transport `BodyTooLargeException`; load failures preserve cached items and set `lastErrorKind`. `displayText` strips only ISO controls except `\n`/`\t` (HTML/markdown stay verbatim plain text, never interpreted). Bearer tokens come from `tokenProvider` per call and are never stored or logged.

## Why

Memory-only bounded caches avoid persisting message history on device and bound heap/UI usage, while core `client_msg_id` plus backend per-user dedup make ambiguous retries safe without a persistent local outbox. Reusing `buildPostDraft`, `FfiOutboxTracker`, `parse*` and `classifyHttpStatus` via UniFFI keeps protocol bounds and status semantics in Rust rather than duplicating them in Kotlin.
