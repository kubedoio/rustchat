# Decision Note: #577 iOS bounded messaging session

**Date:** 2026-12-30
**Tracking:** [#577](https://github.com/kubedoio/rustchat/issues/577)
**Risk tier:** elevated

## What was decided

MessagingSession wraps the Rust protocol and outbox FFI with a thread-safe, in-memory-only cache of at most 500 confirmed messages per channel and 200 channel summaries, optimistic bubbles keyed by validated `client_msg_id`, and same-key retries. Page fetches shrink `per_page` only on body or parser size-cap errors, rejections clear failed slots safely, and tokens come from a closure never persisted or interpolated into URLs or logs.

## Why

Keeping cache and idempotency state thin preserves ADR-011 while map-keyed post IDs prevent duplicate echoes and `safeDisplay` plus verbatim `MobileMessage` descriptions avoid leaking hostile controls or message text. Separating `MessagingHTTPTransport` from `LiteHTTPClient` lets simulator tests inject offline transport failures without network access.
