# Decision Note: #575 UniFFI protocol and REST exports

**Date:** 2026-12-30
**Tracking:** [#575](https://github.com/kubedoio/rustchat/issues/575)
**Risk tier:** elevated

## What was decided

Expose owned UniFFI records and functions for #575 channel/post/page, team/unread/status/session, capability, HTTP classification, pagination helper, and WebSocket parsers. Numeric timestamps/counts/sequences use `i64`; `PostPageRecord.oldest_post_id`/`newest_post_id` are the min/max `create_at` post IDs (correct on both DESC `before`/default pages and ASC `after` pages) and `posts` is aligned with `order`. HTTP failures map exhaustively to stable `kind` strings and `parse_ws_event` returns one flat `WsEventRecord` with optional fields. `CapabilityError::IncompatibleVersion` maps to `FfiError::InvalidInput`.

## Why

Backend `before` pages order `create_at DESC, seq DESC` while `after` pages order `created_at ASC, seq ASC` without reversing `order`, so positional cursors break on `after` pages; min/max `create_at` works for both. Equal-`create_at` boundary ties can overlap because `seq` is not exposed and backend cursors break ties by `seq`, but overlap is safe/dedupable and never skips posts outside the boundary group. Shells pass `oldestPostId` as `beforeId` to `postsPageQuery` (`posts_page_query`) for older history, and a newer anchor as `afterId` (advancing with `newestPostId` as next `afterId`) for newer posts.
