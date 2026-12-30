# Decision Note: #577 Android native messaging screens

**Date:** 2026-12-30
**Tracking:** #577
**Risk tier:** elevated

## What was decided

`ChannelListScreen` and `MessagesScreen` are stateless, state-hoisted Jetpack Compose `material3` composables using only existing app dependencies (no new libraries, no `WebView`). Message text renders exclusively through plain `Text` composables with `Modifier.text` set verbatim: no HTML or Markdown parser, no clickable link annotations or auto-opening URLs, and no external image/preview loading (links and `<script>` markup remain inert literal text). Send states never claim delivery early: `sending` shows `Sending…`, and `failed` shows `Not sent — tap retry` plus an explicit `Retry` button invoking `onRetry(item)` keyed by `clientMsgId`. Offline and generic error banners are separate text nodes, and the composer uses `imePadding()` with caller-owned input state and disables Send when blank or over 4,000 characters. Interactive rows and buttons enforce `sizeIn(minWidth = 48.dp, minHeight = 48.dp)` and explicit `contentDescription` labels for screen readers. No tokens or server error bodies are passed into composables (`errorText` is caller-supplied generic text only).

## Why

Plain `Text` rendering makes HTML/script/markdown injection structurally inert without needing an HTML sanitizer or WebView sandbox, while stateless hoisted parameters keep Compose UI tests deterministic under dynamic font scale (1.5x) and offline/error combinations. Standard Compose foundation/material3 controls provide virtualized lazy lists and accessibility integration out of the box.
