## What does this PR do?

<!-- Describe the problem this solves or the feature it adds. -->

## Area affected

- [ ] backend
- [ ] frontend
- [ ] compat
- [ ] infra
- [ ] docs
- [ ] governance

## Does this change public behavior or API contracts?

- [ ] Yes — describe: <!-- brief description -->
- [ ] No

## Risk tier

- [ ] standard — typos, UI polish, test additions, internal refactors
- [ ] elevated — auth, permissions, API behavior, schema, compat paths
- [ ] architectural — architecture redesign, storage, protocol, security/governance model

## Outbound requests

- [ ] This PR adds no new outbound HTTP destinations
- [ ] New outbound URLs that users, tenant admins or remote servers can influence go through `services::outbound_http::guarded_client`; any new `#[allow(clippy::disallowed_methods)]` states why its URL is trusted

## Tests / evidence

- [ ] Added
- [ ] Updated
- [ ] Live/manual evidence required — describe: <!-- GitHub settings, release proof, etc. -->
- [ ] Not applicable — reason: <!-- explain -->

## Docs / ADR

- [ ] Updated
- [ ] ADR created/updated — link: <!-- link -->
- [ ] Not needed

## Source-of-truth alignment

Does this PR complete, invalidate, or materially change anything documented in
ROADMAP.md, docs/repo-current-state.md, compatibility docs, release docs, or an
ADR?

- [ ] No
- [ ] Yes — updated the affected canonical docs in this PR

If this PR changes documentation structure (moves/removes a doc, changes a
canonical author location, or creates a duplicate), run the docs hygiene and
link checks locally and confirm the docs CI gate is green:

```bash
cd docs && npm ci --ignore-scripts && npm run ci
```

## Repository integrity contracts

- [ ] No RI-Cxx contract is affected
- [ ] Contract(s) affected — IDs and evidence: <!-- RI-C01, RI-C02, ... -->
- [ ] Roadmap/current-state considered — checked `ROADMAP.md` / `docs/repo-current-state.md` for items this PR completes or invalidates

## Dependency Changes

- [ ] Frontend dependencies unchanged
- [ ] Frontend dependency policy updated — link or note: <!-- required if frontend/package.json or frontend/package-lock.json changed -->

## Decision note (required for elevated and architectural changes)

<!-- 3–5 lines: what was decided and why. -->

## DCO Sign-off

- [ ] I signed off my commits with `git commit -s`

## Agent-generated

- [ ] Yes — `Generated-by: <agent-name>`, `Skill used: <skill-name>`
- [ ] No
