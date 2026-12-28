# Decision Note: RustChat Lite product design and proposed push contract

**Date:** 2026-12-28
**PR:** [#681](https://github.com/kubedoio/rustchat/pull/681)
**Risk tier:** architectural — docs-only design/contract proposal (no runtime, API, governance, or budget change)

## What was decided

PR #681's proposed mobile client design is placed in the canonical Lite plan as
[`docs/plans/rustchat-lite/product-design.md`](https://github.com/kubedoio/rustchat/blob/main/docs/plans/rustchat-lite/product-design.md)
rather than under `docs/superpowers/**` (RI-C06 analysis output). The review
adds proposed [ADR-012](../adr/ADR-012-native-mobile-push-notification-contract.md)
and [`push-notification-contract.md`](https://github.com/kubedoio/rustchat/blob/main/docs/plans/rustchat-lite/push-notification-contract.md)
for the #580/#581 generic default, opaque non-authorizing notification target,
and exclusion of message/sender/channel content and session credentials from
native provider payloads/logs, while preserving existing E6/Mattermost push
behavior. Related Lite docs now distinguish current preview/token-prefix gaps
from proposed behavior and do not claim G1/G3 completion or ADR-012
ratification.

## Why

The original location did not match the repository's canonical documentation
roles, and the proposal's push/privacy, logout, idempotency, capability, and G1
evidence claims needed alignment with ADR-008/ADR-011, the E6 contract,
existing backend behavior, and issues #574/#576/#580/#581. Keeping the proposal
explicitly non-ratifying lets maintainers review it without authorizing
backend/push-proxy changes, changing provisional budgets, or closing issue
gates.
