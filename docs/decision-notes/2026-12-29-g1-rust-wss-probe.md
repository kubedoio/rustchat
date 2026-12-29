# Decision Note: G1 Rust WSS transport probe

**Date:** 2026-12-29
**Tracking:** [#574](https://github.com/kubedoio/rustchat/issues/574)
**Risk tier:** elevated

## What was decided

Add the feature-gated `probe_ws` WSS leg to `rustchat-lite-core`'s `transport-probe` module with header Bearer and `authentication_challenge` auth, case-insensitive strict `Sec-WebSocket-Accept` upgrade verification, client frame masking, bounded canonical-length unfragmented frames, ping/pong handling, and an overall deadline. It completes the Rust transport comparison probe on Linux loopback. It is not wired into FFI or UI and does not ratify the ADR-011 transport choice.

## Why

Loopback WSS tests verify auth framing, ping/pong, strict upgrade rejection, size bounds, and timeout behavior against the pinned backend contract while default FFI builds stay free of rustls/ring. Errors remain unit-only and never expose tokens, URLs, or frame bodies. Physical-device runs and maintainer ratification of ADR-011 remain open on #574.
