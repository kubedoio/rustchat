# Decision Note: v0.6.2 integration branch and follow-up combination

**Date:** 2026-12-16
**PR:** #593
**Risk tier:** architectural (includes elevated auth/notifications, dependency-policy, and governance-documentation paths; E7-T01 is a docs-only Proposed ADR baseline)

## What was decided

Land four independently reviewed component PRs through one `target-v0.6.2-2`
integration branch and one PR to `main`: #589 (T6 deep-link/logout follow-ups
that supersede #570), #590 (docs/frontend dependency advisory updates), #591
(production-safe/E6/v0.6.2 status reconciliation), and #592 (Proposed E7-T01
ADR and planning baseline). Also include direct #593 review-fix commit
`fb6d4ad4` (`test(notifications): restore deep-link coverage and guard detach
failures`, changing `authStore.ts`, `authStore.test.ts`,
`notifications-sync.test.ts`, and `notifications.test.ts`) plus docs review-fix
commits `f8bc77b7`, `cb3a367b`, and the final docs commit that updates this
note.

## Why

Combining the reviewed components on a target branch avoids a loop of serial
PRs to `main` while preserving each component's isolated diff and review
evidence. The combined patch exceeds routine file/line guidance because it spans
the architectural E7 ADR path and elevated runtime/dependency/governance-doc
paths, so maintainer sponsorship, independent code-owner approval, and design
review are required before merge. #570 was closed as superseded by #589. The PR
does not modify `.governance/**` or add production native-client code; ADR-011
remains Proposed.

## Scope and removal condition

Scope is limited to #589–#592, direct review-fix commit `fb6d4ad4`, and the #593
integration documentation/review-fix commits (`f8bc77b7`, `cb3a367b`, and this
note's final update); after #593 merges, follow-up work must return to bounded,
single-purpose PRs. Maintainer approval of #593 records this integration
exception under RI-C10.
