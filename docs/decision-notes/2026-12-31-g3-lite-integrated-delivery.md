# Decision Note: RustChat Lite G3 integrated delivery and native UI test target

**Date:** 2026-12-31
**Tracking:** [#572](https://github.com/kubedoio/rustchat/issues/572), [#576](https://github.com/kubedoio/rustchat/issues/576), [#577](https://github.com/kubedoio/rustchat/issues/577), [#578](https://github.com/kubedoio/rustchat/issues/578), [#579](https://github.com/kubedoio/rustchat/issues/579), [#580](https://github.com/kubedoio/rustchat/issues/580), [#582](https://github.com/kubedoio/rustchat/issues/582), [#696](https://github.com/kubedoio/rustchat/issues/696), [#702](https://github.com/kubedoio/rustchat/issues/702), [#707](https://github.com/kubedoio/rustchat/issues/707)
**Risk tier:** architectural

## What was decided

Deliver G3 messaging foundation completion and advanced native messaging in one
maintainer-directed integration PR spanning `mobile/**`, `backend/src/realtime/**`,
`backend/src/api/ws.rs`, `backend/tests/**`, dependency/audit pin files, and the
additive `.github/workflows/mobile-live-acceptance.yml` workflow. Per explicit
maintainer instruction, constituent PRs #708–#713 plus the Android, iOS, and #580
preparation branches were consolidated into a single commit on the verified
baseline `d96a1b05` (architectural tier has no hard file/line cap in
`pr-size-limits.yml`; precedent PR #705). Independent human review, maintainer
sponsorship, DCO, and protected status checks remain mandatory.

Native UI automation on iOS uses a real XCUITest bundle target
(`RustChatLiteUITests`, `com.apple.product-type.bundle.ui-testing`) added to the
shared scheme. Its offline UI journeys run against a deterministic mock model
factory (`LiteUITestSupport.swift`) compiled only under `#if DEBUG` and activated
only by `LITE_UI_TEST_MOCK=1` launch environment. Release builds contain no mock
transport or test bypass. Live XCUITest opt-in uses `LITE_UI_TEST_LIVE=1` plus
runtime environment credentials, never committed secrets.

## Why

- **One reviewable integration with preserved boundaries:** the user explicitly
  directed combining all PRs into one branch and one PR. Path changes stay inside
  their owning role scopes (`backend-agent` backend WS + tests, `mobile-agent`
  `mobile/**` + decision notes, maintainer dependency/advisory/workflow scope for
  `Cargo.lock`, `deny.toml`/audit configs, `.github/advisory-db.lock`, frontend
  `package.json`/`package-lock.json` overrides, and the new CI workflow).
- **#696 close echo:** flush tungstenite's queued peer-close echo via `flush()`
  with a 1s timeout and mark `close_written` so cleanup never sends a post-close
  `1001`; preserve server-initiated `4001`/`4002`/`4003`/`1008` closes. Also flush
  the legacy v1 close path. Server-initiated mobile WS auth semantics are unchanged.
- **#702 and npm live advisory drift:** upgrade `html2text` to 0.17.5 and
  `curve25519-dalek` to 4.1.4 and remove obsolete/unmatched ignores (net 7 removed,
  0 added), then pin advisory-db `3231c6234257742c4c9db43aa07cf9eaad7f9279` last.
  Frontend `overrides` bumped `js-yaml` 4.3.3, `postcss-selector-parser` 7.1.8,
  `minimatch@^10` 11.0.25, and `glob` 15.0.9 to clear all 8 live npm advisories
  (`npm audit` now reports 0 vulnerabilities total).
- **Permanent live acceptance (#707):** versioned stdlib orchestration in
  `mobile/scripts/` runs disposable Docker mode or native `local-process` mode
  (for Docker-less macOS GitHub runners) with ephemeral loopback ports, runtime
  random secrets and loopback capabilities, synthetic fixture accounts and local
  Dex, scoped process/DB/container cleanup, SIGTERM cleanup, and secret scrubbing.
  CI workflow uses only SHA-pinned actions, `contents: read`, no repository
  secrets, and live suites fail on any skip (`skip > 0`).
- **#579 and #582 boundaries:** server permissions remain authoritative; plain
  text only, bounded responses/caches/parsing, Bearer header only with strict
  origin checks and redirect refusal, streaming multipart and `.part` downloads
  with caps and cancellation, per-account temp cache purge on logout/switch,
  ImageIO/inSampleSize-only previews and no SVG/HTML/PDF/QuickLook/WebView active
  rendering, no new storage permissions, and no persistent message history.
  Channel `notify_props` UI is intentionally deferred (current member props must
  be fetched before safe merge); profile `notify_props` and push/status preferences
  are supported. Unsupported `/users/notifications` and `/notifications/ack` are
  never called.
- **#580 prep only:** pure local device registration body builders for the
  existing live endpoint plus a non-authorizing opaque-target gate and a
  non-ratifying decision note. ADR-012 remains Proposed; backend/proxy payload or
  log changes, migrations, and provider delivery belong to #580 ratification and
  deferred #581/#582.

## Scope and external gates

Emulator/simulator and hosted-runner live results are development acceptance
evidence only. Physical device qualification (#583), release signing and SBOM /
provenance pipelines, independent human security review (#582), managed CA and
P2/P3 staging disposition, #581 notification delivery (deferred), and #584 voice
(post-Lite) remain open external gates and are not claimed complete by this PR.
