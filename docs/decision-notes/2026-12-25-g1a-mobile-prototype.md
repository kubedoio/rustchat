# Decision Note: G1a mobile core/UniFFI disposable prototype

**Date:** 2026-12-25
**PR:** #666
**Risk tier:** architectural

## What was decided

G1a adds the first code to the independent in-repo Cargo workspace at `mobile/` under ADR-011 (`docs/adr/ADR-011-rustchat-lite-native-client.md`, which satisfies the architecture ADR requirement): this PR lands `mobile/core` (`rustchat-lite-core`, strict v4 ID normalization, bounded JSON/input validation, and minimal `LiteUser`/`PostDraft` types) and governs the stacked G1a UniFFI boundary PR (`mobile/ffi`). Code is tested against backend `v0.6.2` commit `9c818eb9621c9eff9f95ab01d9aaf511d9c4fecc` (`backend/src/mattermost_compat/id.rs`, `models.rs`, `user.rs`, `config/mod.rs`, `services/posts/posting.rs`). Each stacked PR stays within the G0 review bound of ≤10 changed files and ≤300 hand-written changed lines counted against its base, with the committed generated `Cargo.lock` excluded from hand-written lines and reported separately (this PR's `mobile/Cargo.lock` is 128 lines and locks 14 packages for `serde` with derive, `serde_json`, and `thiserror` plus transitive proc-macro/parser crates, with no backend runtime crates). `mobile/` keeps its own `Cargo.lock`, `resolver = "2"`, and `.gitignore` (`/target`), with no backend path dependencies.

## Why

Maintainer G0 approval (PR #660, ADR-011 `Accepted`) and tested-backend pin confirmation permit starting #574's disposable feasibility prototype. Pure Rust validation and ID canonicalization can be verified on Linux without Android/iOS toolchains, tokens, storage, or transport clients. Bounding byte length before `serde_json` parsing and avoiding raw untrusted text in error `Display` strings limits memory/CPU and log-leak exposure at the untrusted JSON boundary. Pinning limits and encoding semantics to `v0.6.2` keeps smoke behavior aligned with the tested server.

## Scope and removal condition

This is disposable G1 (#574) prototype code, not the #575 production DTO/sync set: no E2EE, WebView/HTML/JS, persistent history/outbox, cleartext HTTP/WS, tokens, or network client crates are introduced, and passing Linux checks make no real-device qualification claim. The prototype scope ends at G1 exit, where types are replaced or hardened for G2 (#575) and mobile CI/transport evidence is added.
