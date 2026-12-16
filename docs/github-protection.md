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
> **2026-12-13: RI-C06 gate-set change applied.** Branch protection on `main`
> now also requires `Backend Integration Tests` (E4-T1) and
> `Compatibility Complete` (E4-T3). The live verifier passed against the
> repository:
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
> Live protection verification passed for kubedoio/rustchat.
> ```
>
> The live required contexts are `CI Complete`, `Security Complete`,
> `Backend Integration Tests`, `Compatibility Complete`, and `dco-check` with
> `strict` enabled. `scripts/verify-protection.sh` encodes exactly this set;
> re-run it with `GITHUB_TOKEN` to reproduce.

The following reflects the **verified, live** configuration (RI-C02).
Reproduce with:

```bash
gh api repos/kubedoio/rustchat/branches/main/protection
gh api repos/kubedoio/rustchat/rulesets
```

> **RI-C06 gate-set change (applied 2026-12-13):** the integration gate adds
> `Backend Integration Tests` (from `integration.yml`) and the compatibility
> gate adds `Compatibility Complete` (from `compat.yml`) to the merge-required
> contexts. Both are live on `main` and verified by
> `scripts/verify-protection.sh`. The required set is `CI Complete`,
> `Security Complete`, `Backend Integration Tests`, `Compatibility Complete`,
> and `dco-check`.

### `main` branch protection (verified 2026-12-13)

- **Require a pull request before merging** — 1 approving review, CODEOWNERS review for affected paths, dismiss stale approvals on new commits.
- **Require status checks** — verified 2026-12-13 contexts `CI Complete`, `Security Complete`, `Backend Integration Tests`, `Compatibility Complete`, `dco-check`; require branches to be up to date (`strict`).
- **Require conversation resolution** — enabled.
- **No bypass** — `enforce_admins` on; force push and deletion blocked for ordinary contributors.

### Release tags (verified 2026-09-28)

The repository ruleset **"Protect release tags"** (active, id 14126218) targets
**`refs/tags/v*`** and blocks creation, update, deletion, and non-fast-forward
for ordinary contributors. Release versions are protected as **tags**, not
version-looking branches.

### Temporary merge-queue ruleset (verified 2026-12-16)

Live repository rulesets include **"E6 temporary merge queue"** (active,
id `29695399`, target branch `refs/heads/main`, `bypass_actors: []`) enforcing
a `merge_queue` rule on `main`, so PRs targeting `main` must merge through the
merge queue. Rule parameters: merge strategy `MERGE`, `max_entries_to_build=5`,
`max_entries_to_merge=5`, `min_entries_to_merge=1`,
`min_entries_to_merge_wait_minutes=5`, grouping strategy `ALLGREEN`, and
`check_response_timeout_minutes=60`. There is no configured expiry setting; the
ruleset name marks it as intended-temporary for E6 pending a
keep/verifier/remove decision. PR #571 added `merge_group` triggers to the five
required-context workflows (`ci.yml`, `security.yml`, `dco.yml`,
`integration.yml`, `compat.yml`). `scripts/verify-protection.sh` currently
verifies classic `main` branch protection and the "Protect release tags"
ruleset, but **does not yet check this ruleset**.

## Branch Protection

For the `main` branch, enable:

- [ ] **Require a pull request before merging**
  - [ ] Require approvals: minimum 1
  - [ ] Dismiss stale PR approvals when new commits are pushed
  - [ ] Require review from CODEOWNERS for affected paths
  - Note: Architectural changes (as defined in `GOVERNANCE.md`) require 2 approvals in practice, enforced by CODEOWNERS rules and maintainer discretion

- [ ] **Require status checks to pass before merging**
  - [ ] Require branches to be up to date before merging
  - The required checks are the stable **merge gate** set defined in
    [`docs/development/ci-gates.md`](development/ci-gates.md):
    - `CI Complete` (from `ci.yml`)
    - `Security Complete` (from `security.yml`)
    - `Backend Integration Tests` (from `integration.yml`)
    - `Compatibility Complete` (from `compat.yml`)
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
