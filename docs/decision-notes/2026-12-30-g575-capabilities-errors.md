# Decision Note: #575 capabilities and HTTP errors

**Date:** 2026-12-30
**Tracking:** [#575](https://github.com/kubedoio/rustchat/issues/575)
**Risk tier:** elevated

## What was decided

`ClientCapabilities` projects `format=old` config (≤64 KiB, exact `"true"`, `"Version"` ≥ 9.5.0) and enables only Lite OAuth flags; `classify_status` maps HTTP status and `x-mm-compat: unsupported` to non-leaking `ApiFailure` with bounded `Retry-After` (≤60 s).

## Why

Bare `/config/client` returns 501; backend writes `mm_compat_version` into `"Version"` and advertises partial `CallsPlugin="true"`, though calls are a Lite non-goal. Denying non-Lite features, failing closed on `unsupported` even on 2xx, and omitting server error strings from `Debug`/`Display` follow ADR-010/011 without copying `capabilities.json`.
