# Contract: Agent Execution

Binds every LLM subagent implementing the Production-safe program.

## 1. Non-negotiable rules

1. **One task per branch.** Branch `prod-safe/<epic>/<task-id>-<slug>` from the
   current `origin/main` (or the epic integration branch if one is designated).
2. **Never merge, never push to `main`, never force-push, never rewrite remote
   history.**
3. **Do not exceed** 10 files or 300 changed lines for standard/elevated tasks.
   Test files may reach 500 lines; docs 600; migrations 150. Split the task and
   report if it does not fit.
4. **Tests are mandatory.** Write the failing test first where practical; run it
   and record the exact command and result. "Should pass" is not evidence.
5. **No unrelated edits.** No dependency upgrades, formatting sweeps, renames or
   opportunistic refactors. If you find a bug outside scope, report it.
6. **No secrets** in code, tests, fixtures, logs or commit messages.
7. **Stop and ask** when the task is ambiguous, a contract contradicts the code,
   a test cannot be made to pass, or the change would touch a path you were not
   assigned.

## 2. Allowed paths per task

The task file in `epics/` lists its file scope. Paths outside that scope are
forbidden even if they look related. Gated paths and required approvals:

| Path | Minimum tier | Approval |
|---|---|---|
| `backend/src/auth/**` | elevated | explicit maintainer approval |
| `backend/src/api/v4/**` | elevated | compat-reviewer co-approval |
| `backend/src/mattermost_compat/**` | elevated | compat-reviewer co-approval |
| `backend/src/realtime/**` | elevated | maintainer sponsorship |
| `backend/migrations/**` | elevated | human review |
| `backend/src/integrations/**` | architectural | ADR + design review |
| `.governance/**`, `docs/adr/**` | architectural | maintainer sponsorship |

A subagent may **prepare** a change in a gated path but must not merge it and
must state which approvals are outstanding in its report.

## 3. Required workflow

```
git fetch origin
git switch -c prod-safe/<epic>/<task-id>-<slug> origin/main
# implement
# run targeted tests, then the relevant broader check
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings   # if Rust
cargo test --lib <filter>                                  # if Rust
npm run test:unit -- <filter>                              # if frontend
git add <explicit paths>
git commit -s -m "<type>(<scope>): <summary>"
git push -u origin HEAD
```

Do not open a PR until the orchestrator asks or the task file says to. Push the
branch and report the commit hash.

## 4. Evidence in the report

Every completion report must include:

- task id, branch, commit hash;
- files changed with one-line rationale each;
- tests added/changed, with exact commands and pass/fail counts;
- checks run and their results (`fmt`, `clippy`, `test`, build);
- contract clauses satisfied (reference section numbers);
- approvals still required, if any;
- known limitations, follow-ups and anything the orchestrator must verify.

Never claim a check passed that you did not run in this session.

## 5. Quality bar

- Match surrounding style; no new dependencies without explicit approval.
- Errors use the existing typed error/`ApiResult` patterns.
- SQL is parameterized; migrations are expand-only and reversible in code
  (flag-off), never destructive.
- Logs are structured and do not include tokens, secrets or full message bodies.
- New public behaviour is covered by a test that fails without the change.
- No `unwrap()`/`expect()` on request-derived data in production paths.

## 6. Orchestrator responsibilities

The main session:

- orders tasks by dependency and keeps parallel work on disjoint files;
- reviews every diff against the task and contract;
- runs the full validation ladder before merge;
- obtains required approvals;
- merges and updates epic checklists;
- never delegates merge authority to a subagent.
