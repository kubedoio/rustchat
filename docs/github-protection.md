# GitHub Protection Settings

This repository uses files to enforce as much as possible, but several settings
must be configured manually in the GitHub UI (or via the API).

## Verified Settings

> **2026-09-28: re-verification initially FAILED, then RESOLVED same day.**
> Running `scripts/verify-protection.sh` on 2026-09-28 showed that live
> `main` did **not** enforce the merge gate (`required_status_checks` was
> empty; `required_pull_request_reviews` was null), contradicting the
> 2026-09-27 verification record — issue #258.
>
> The merge gate was re-applied on 2026-09-28 (required contexts
> `CI Complete`, `Security Complete`, `dco-check`, strict; 1 approving
> review, CODEOWNERS review, dismiss stale approvals) and the verifier in the
> repository at that time passed all checks:
>
> ```text
> PASS: main requires the merge-gate status contexts
> PASS: main enforces admins
> PASS: main blocks force pushes for ordinary contributors
> PASS: main blocks branch deletion
> PASS: main requires conversation resolution
> PASS: main requires at least 1 approving review
> PASS: main requires CODEOWNERS review
> PASS: main dismisses stale approvals on new commits
> PASS: release-tag ruleset targets tags (id 14126218)
> PASS: release-tag ruleset includes refs/tags/v*
> ```
>
> `scripts/verify-protection.sh` now encodes the **post-RI-C06** gate set, so a
> run before the orchestrator applies `Backend Integration Tests` and
> `Compatibility Complete` is expected to fail only the `main requires the
> merge-gate status contexts` check. That is the documented pre-apply state,
> not a regression. Re-run the script after applying the change; it requires
> `GITHUB_TOKEN`.

The following reflects the **verified, live** configuration (RI-C02).
Reproduce with:

```bash
gh api repos/kubedoio/rustchat/branches/main/protection
gh api repos/kubedoio/rustchat/rulesets
```

> **Pending gate-set change (RI-C06):** the integration gate adds
> `Backend Integration Tests` (from `integration.yml`) and the compatibility
> gate adds `Compatibility Complete` (from `compat.yml`) to the merge-required
> contexts. The workflows and docs land first; the orchestrator applies the
> branch-protection update only after the changes are approved and merged.
> Until that is done and re-verified, the live setting remains the 2026-09-28
> list above and neither context may be described as enforced. The final
> post-application required set is `CI Complete`, `Security Complete`,
> `Backend Integration Tests`, `Compatibility Complete`, and `dco-check`.

### `main` branch protection (verified 2026-09-28)

- **Require a pull request before merging** — 1 approving review, CODEOWNERS review for affected paths, dismiss stale approvals on new commits.
- **Require status checks** — verified 2026-09-28 contexts `CI Complete`, `Security Complete`, `dco-check`; require branches to be up to date (`strict`). The target merge-gate set adds `Backend Integration Tests` (T1) and `Compatibility Complete` (T3) once the orchestrator applies them (pending, RI-C06; see the note above).
- **Require conversation resolution** — enabled.
- **No bypass** — `enforce_admins` on; force push and deletion blocked for ordinary contributors.

### Release tags (verified 2026-09-28)

The repository ruleset **"Protect release tags"** (active, id 14126218) targets
**`refs/tags/v*`** and blocks creation, update, deletion, and non-fast-forward
for ordinary contributors. Release versions are protected as **tags**, not
version-looking branches.

## Branch Protection

For the `main` branch, enable:

- [ ] **Require a pull request before merging**
  - [ ] Require approvals: minimum 1
  - [ ] Dismiss stale PR approvals when new commits are pushed
  - [ ] Require review from CODEOWNERS for affected paths
  - Note: Architectural changes (as defined in `GOVERNANCE.md`) require 2 approvals in practice, enforced by CODEOWNERS rules and maintainer discretion

- [ ] **Require status checks to pass before merging**
  - [ ] Require branches to be up to date before merging
  - After applying the pending RI-C06 change, the required checks will be the
    stable **merge gate** set defined in
    [`docs/development/ci-gates.md`](development/ci-gates.md):
    - `CI Complete` (from `ci.yml`)
    - `Security Complete` (from `security.yml`)
    - `Backend Integration Tests` (from `integration.yml`) — **pending
      application; add only after this gate-set change merges (RI-C06)**
    - `Compatibility Complete` (from `compat.yml`) — **pending application;
      add only after the compatibility gate-set change merges (RI-C06)**
    - `dco-check` (from `dco.yml`)
  - **Note:** These are per-workflow aggregate contexts, not individual jobs.
    Individual CI/Security jobs may be conditional/skipped; the aggregate
    propagates any required failure (RI-C01).

- [ ] **Require conversation resolution before merging**

- [ ] **Do not allow bypassing the above settings** — admins must not be able to push directly to `main` or merge without checks

## Rulesets (Recommended Alternative to Branch Protection)

If using GitHub rulesets instead of classic branch protection:

- Target branch: `main`
- Restrict creations, updates, and deletions
- Require pull requests with CODEOWNERS review
- Require status checks (list above)
- Block force pushes

## Protected Tags

Protect version tags to prevent accidental deletion or overwrite:

- Pattern: `v*` — **verified** via the "Protect release tags" ruleset targeting `refs/tags/v*` (create/update/delete/non-fast-forward blocked for ordinary contributors)
- Restrict create, update, and delete to maintainers

## CODEOWNERS

`CODEOWNERS` is already in place. Ensure the file is accurate and reviewers are active.

## DCO Requirement

The `.github/workflows/dco.yml` workflow enforces signed-off commits. In branch protection, mark the `DCO` check as **required**. Without this, unsigned commits can be merged even if the DCO workflow fails.

## Secret Scanning and Push Protection

Enable in the repository settings:

- [ ] **Secret scanning** — Detects accidentally committed secrets
- [ ] **Push protection** — Blocks pushes that contain secrets

These cannot be enabled via repository files and must be turned on in the GitHub UI under **Settings > Security > Code security and analysis**.

## Dependabot

[Dependabot configuration](../.github/dependabot.yml) is in place. Enable in the GitHub UI:

- [ ] **Dependabot alerts** — Notifications for vulnerable dependencies
- [ ] **Dependabot security updates** — Automatic PRs for security fixes

## Package Permissions

For container images published to GHCR:

- [ ] Ensure `GITHUB_TOKEN` has `packages: write` permission in workflows
- [ ] Configure package visibility (public or internal) under **Packages** settings
- [ ] Link packages to this repository

## Security Advisories

- [ ] Enable private vulnerability reporting under **Settings > Security > Reporting**
- [ ] Designate maintainers as security contacts
