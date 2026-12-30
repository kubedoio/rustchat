# Decision Note: #579 Android advanced messaging

**Date:** 2026-12-30
**Tracking:** [#579](https://github.com/kubedoio/rustchat/issues/579)
**Risk tier:** elevated

## What was decided

Native Compose screens (`AdvancedMessagingScreens.kt`) are wired into the real channel and message shell via `MainActivity`/`MessagingScreens` and back a server-authoritative `AdvancedMessagingController` using #579 UniFFI builders/parsers and a dedicated `AdvancedMessagingTransport`. Users can open followed/active threads, reply (stable `clientMsgId` retained on ambiguous failures), follow/unfollow, mark read, run plain case-insensitive substring team search with explicit paging, add/remove curated ASCII-short-name reactions (chips show counts and self membership), pin/unpin with authoritative post re-read, set status and push/profile notification settings, and stage/upload files via `OpenDocument` (MIME-filtered, no storage permissions) with pre-upload name/size display, progress, Cancel, and attachment chips.

`AdvancedMessagingTransport` refuses redirects (`followRedirects`/`followSslRedirects` false, cookies and HTTP cache disabled, `retryOnConnectionFailure` false), accepts only relative `/api/v4/` paths without backslashes or dot segments, verifies scheme/host/port/userinfo before adding `Authorization: Bearer`, bounds every response byte read (16 MiB preview cap), streams multipart `files` directly from `openInputStream` while enforcing declared size and per-file limits, and streams explicit downloads to a `.part` file before atomic rename with `min(fileInfo.size, 50 MiB)` cap. `AdvancedCallHandle` wraps OkHttp `Call.cancel()` and closes active input streams; upload and download items have Cancel controls and late callbacks are dropped.

Per-account temp files live only under `context.cacheDir` (`adv579-<sha256>` directory), capped at 32 MiB with LRU eviction (active downloads protected), and are deleted with all in-flight calls cancelled on logout, account switch, remote session end, clear, or close. In-memory caches are bounded (200 thread posts including root, 100 search results per active query, 100 followed threads, 200 reaction-post keys and 200 file-info keys; reaction fetch only for visible messages capped at 20 per batch). Message history is never persisted to disk. Workspace generation checks prevent stale callbacks from mutating state or re-creating cleared directories.

File preview policy is strict: `filePreviewPolicy` `"image"` renders only a bounded raster preview/thumbnail from the preview endpoint after `previewDecodePlan` (1024 px target / 400 px thumbnail, `BitmapFactory.inSampleSize`, <=16 MiB fetched byte cap, decoded pixel sanity cap; GIF shows one still frame); `"text_metadata"` shows filename/size/MIME metadata only inline; `"download_only"` renders metadata plus an explicit Download button only. No WebView, PDF/office/zip/SVG/Markdown inline rendering, or URL auto-open is used, and all server strings render via plain `Text` with control characters stripped.

## Why

- Unsupported endpoints are never called: `GET/PUT /users/notifications` and `POST /notifications/ack` (all 501) are excluded. Search has no negotiated flag in `format=old` config, so direct team search is offered until a runtime `501` or `x-mm-compat: unsupported` marks `searchUnsupported` non-retryably and disables the control; plain-substring limits (no `in:`/`from:` operators) are stated in the UI hint. All other features gate UI on `parseAdvancedCapabilities` flags (`fileUpload`, `fileDownload`, `userStatuses`, `reactions`) and fail closed on runtime `501`/`x-mm-compat: unsupported`; `403` maps to a clear permission message without mutating prior server-confirmed state.
- Channel `notify_props` controls are intentionally omitted in favor of profile `notify_props` and user push preferences: profile settings cover account-wide push/email/desktop defaults without fetching and overwriting every channel member object on each visit, and profile patches always fetch current `notify_props` immediately before merging via `buildProfileNotifyPropsPatch` so `desktop`, `email`, and other keys survive server whole-object replacement. Push preference updates use `/users/me/preferences` only.

## Scope and removal condition

Applies to Android Lite `mobile/android/**` (#579) and is covered by MockWebServer/fake/Compose emulator tests plus `LiveAdvancedMessagingBackendTest` (assumption-skipped without live fixtures). Preview policy or channel `notify_props` UX can be widened only by a future issue with server contract verification and matching bounded-decoding/merge tests.
