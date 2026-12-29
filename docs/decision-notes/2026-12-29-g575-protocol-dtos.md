# Decision Note: #575 v4 protocol DTOs and bounds

**Date:** 2026-12-29
**Tracking:** [#575](https://github.com/kubedoio/rustchat/issues/575)
**Risk tier:** elevated

## What was decided

Slice 1 of #575 adds bounded v4 `Channel`/`Post`/`PostPage` DTOs to `rustchat-lite-core` with canonical MM ID normalization, `D`/`G` empty-team rules, duplicate/dangling order rejection, and fail-closed bounds (`MAX_POST_BYTES` 2 MiB single-object bound for posts and channels (unbounded `header`/`purpose` TEXT), `MAX_PAGE_BYTES` 4 MiB, `MAX_PAGE_ITEMS` 1,000). Client capability config projection (`ClientConfig`) and HTTP `classify_status` follow as a separate small slice 2 PR under #575.

## Why

Channel `header`/`purpose` (`TEXT`) and post `props`/`edit_history` can exceed 64 KiB (as can 200-post pages), so fail-closed caps intentionally return `InputTooLarge` above bounds and HTTP fetch must default to conservative `per_page` (e.g. 60) and shrink `per_page` on `InputTooLarge`. No second copy of `capabilities.json` is committed per capability-manifest contract §1. Maintainer ADR/protocol ratification for #575 remains outside `mobile-agent` scope.
