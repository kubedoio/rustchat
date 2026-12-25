# Decision Note: E7 G0 ratification (P1 in-repo mobile workspace)

**Date:** 2026-12-25
**PR:** #660
**Risk tier:** architectural

## What was decided

G0 ratifies ADR-011 (`Accepted`) and selects P1, an independent in-repo Cargo workspace at `mobile/` (`mobile/core`, `mobile/ffi`, `mobile/android`, `mobile/ios`) with its own `Cargo.lock` and no backend crate path dependencies. It adds `mobile-agent` bounded-write scope (`mobile/**` and `docs/decision-notes/**` allowed; `.governance/**`, `backend/**`, `push-proxy/**`, `frontend/**`, `.github/**`, and `docs/adr/**` prohibited; policy bound of ≤10 files / ≤300 lines enforced by human review; tests and human review required). It amends the E6 mobile-light-client contract boundary wording so E6/P4 and #419 stay scoped to the SPA/PWA and Mattermost clients while native Lite follows ADR-011. It adds `/mobile/` CODEOWNERS (`@senolcolak @zoorpha`) and syncs `AGENTS.md`, `agent-model.md`, `ownership.md`, `ROADMAP.md`, `docs/repo-current-state.md`, `docs/plans/production-safe-2026-12/README.md`, `docs/plans/README.md`, and the Lite README, deferring mobile CI and `AGENTS.md` tree/build commands to PR-G1b with no `mobile/` code or workflow file created in G0.

## Why

This satisfies #573's remaining G0 acceptance criterion per ADR-011's requirement for maintainer acceptance plus `.governance/agent-contracts.yml` and ownership updates before #574 code. Maintainers chose P1 over a P2 external repository for shared provenance and CI policy, simpler cross-repo pinning of `backend/compat/capabilities.json`, and easier compatibility review, while keeping the workspace independent of `backend/Cargo.toml`. The change touches `.governance/**` and `docs/adr/**`, so the `architectural` tier applies (maintainer sponsorship, independent review, this decision note, ADR-011 as the ADR, and design review) with no agent self-approval. It leaves #419 P4 physical-device evidence and G1 device budgets unclaimed.
