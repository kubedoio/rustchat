# Decision Note: G1 Rust HTTPS transport probe and WS frame codec

**Date:** 2026-12-28
**Tracking:** [#574](https://github.com/kubedoio/rustchat/issues/574)
**Risk tier:** elevated

## What was decided

Add a non-default `transport-probe` feature on `rustchat-lite-core` (rustls `ring` provider) probing authenticated HTTPS `GET /api/v4/users/me` plus pure `authentication_challenge`/`hello` frame helpers matching backend pin `9c818eb9621c9eff9f95ab01d9aaf511d9c4fecc`. It is a disposable probe only: it is not wired into UI, UniFFI, or runtime builds, and does not ratify the ADR-011 transport choice (ADR-011 delta remains for maintainer review). Errors never include tokens, URLs, or bodies.

## Why

Custom CA trust, unknown-CA and IP/DNS hostname-mismatch rejection, strict status/header bounds, and overall-deadline timeouts (including slow-drip) are verifiable on Linux loopback while default `rustchat-lite-ffi` release builds stay free of rustls/ring. Host Linux x86_64 size/dependency numbers are not Android APK, iOS IPA, or device budget evidence; the Rust WSS socket leg is a small follow-up after merge to stay under the 300-line PR cap (platform WSS is probed in the Android/iOS smoke PRs). Remove or fold the probe into the G2 client once #574 exits and maintainers decide transport selection.
