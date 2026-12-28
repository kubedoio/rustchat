# Plans

This directory holds implementation plans and dated planning documents for
RustChat. Per ADR-006/RI-C06, `docs/plans/**` is the canonical home for
maintainer-approved, in-flight plans; completed designs are archived under
`docs/archive/**` when they are superseded.

## Active program

- **[Production-Safe (2026-12)](production-safe-2026-12/README.md)** — active
  program implementing the Production-safe track of the
  [maturity assessment](2026-12-08-mattermost-parity-production-readiness.md):
  honesty/correctness, revocable sessions (ADR-008), durable realtime (ADR-009),
  capability manifest (ADR-010), verification gates, operability, and a mobile
  light client. Epics E1–E6 under `production-safe-2026-12/epics/`.
- **[RustChat Lite (G0 ratified, 2026-12)](rustchat-lite/README.md)** — security-first
  native Android/iOS messaging client baseline for E7 (#572), with ADR-011
  (Accepted), compatibility baseline, threat model/MASVS mapping, resource
  benchmark protocol, and a proposed product design/native push contract for
  maintainer review. G0 ratified via PR #660; native code remains gated by #574.
- **[Repository Integrity Hardening](repository-integrity-hardening/README.md)**
  — execution prompts for
  [ADR-006](../adr/ADR-006-repository-integrity-and-maintainability.md) and the
  [implementation spec](2026-09-26-repository-integrity-hardening-spec.md),
  covering P001–P008 (green-main gates, governance, persistence/module guards,
  docs hygiene, migration evidence, Buzz compat record, release verdict).

## Dated plans and designs

- `2026-04-06-composer-enhancement-design.md` / `-implementation.md` — composer
  enhancement design and implementation (Completed).
- `2026-04-08-websocket-disconnection-ux-design.md` / `-implementation.md` —
  WebSocket disconnection UX design and implementation (Completed).
- `2026-05-30-execution-plan-analysis.md` — historical execution-plan analysis.
- `2026-05-30-rustchat-next-steps-handoff.md` — historical handoff document.
- `2026-12-08-mattermost-parity-production-readiness.md` — proposed maturity
  assessment and phased plan to Mattermost-parity production readiness
  (awaiting maintainer scope decisions in §9).

## Conventions

- Name in-flight plans `YYYY-MM-DD-<short-description>.md`.
- Move completed/superseded plans to `docs/archive/**` when they no longer
  describe active work, and repair any references that pointed at them.
