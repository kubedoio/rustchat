# Decision Note: #577 iOS SwiftUI root view

**Date:** 2026-12-30
**Tracking:** [#577](https://github.com/kubedoio/rustchat/issues/577)
**Risk tier:** elevated

## What was decided

LiteRootView renders login, channel list, and channel message screens directly from LiteAppModel state with native SwiftUI controls, SecureField password entry, 44pt minimum action targets, and pure LiteUIFormat helpers for enablement and labels. Message bodies and banners use Text(verbatim:) so user content renders as plain literal text with no markdown, HTML, or link preview parsing.

## Why

Plain SwiftUI Lists keep views lightweight and virtualized for up to 500 cached messages without ViewInspector or third-party UI dependencies. Keeping validation and formatting helpers pure allows offline unit verification on CI and keeps view logic thin per ADR-011.
