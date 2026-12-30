# Decision Note: Combined RustChat Lite messaging integration (#575–#578)

**Date:** 2026-12-30
**Tracking:** [#572](https://github.com/kubedoio/rustchat/issues/572), [#575](https://github.com/kubedoio/rustchat/issues/575), [#576](https://github.com/kubedoio/rustchat/issues/576), [#577](https://github.com/kubedoio/rustchat/issues/577), [#578](https://github.com/kubedoio/rustchat/issues/578)
**Risk tier:** architectural

## What was decided

Consolidate the remaining #575–#578 native messaging slices (Rust core/FFI, Android and iOS auth/storage/password+PKCE, native messaging UI, foreground WSS and tests) into one `risk/architectural` PR at maintainer direction; per `.governance/risk-tiers.yml` architectural tier has no file/line hard limits and requires ADR, decision note, tests and human review. Design is governed by `ADR-011` (`Accepted`, `docs/adr/ADR-011-rustchat-lite-native-client.md`), ADR-009 replay/snapshot semantics, and the per-slice decision notes indexed below. Experimental `transport-probe` remains feature-gated off by default. No secrets are stored in GitHub; test passwords/verifiers in tests are runtime-built or env-injected; live iOS harness uses a single-use ticket broker.

## Why

Serial `strict: true` + `dismiss_stale_reviews` updates on ~25 small PRs were dominated by repeated full CodeQL builds during GitHub Actions runner degradation. Consolidating onto one branch off current `origin/main` runs the full Rust, Android and iOS checks and one human code-owner review once. Independent human security review, physical-device qualification (#583) and #582 release/SBOM gates stay separate and unclaimed. Detailed per-slice trade-offs are preserved in the indexed `2026-12-30` decision notes accompanying this commit.
