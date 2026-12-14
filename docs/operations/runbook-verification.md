# Runbook Verification Evidence

Evidence for **E5-T7b** (executable-docs checker and verification), recorded on
2026-12-14 against branch `prod-safe/E5/T7b-docs-checker` on top of E5 T7a
(`0698228f`).

This file records what was **actually executed** for the commands in the
[operations runbook](runbook.md), what could not be executed on this machine,
and the follow-up that covers each gap. It does not report CI results: this
branch has not been pushed, so no workflow has run for it. Docker is not
installed here, so every Compose command is recorded as *not executed locally*
and is validated instead by
[`check-runbook.mjs`](../scripts/check-runbook.mjs) against the real Compose
files and by the CI jobs named below.

> Addendum (2026-12-14, after `v0.6.0`): the checker gained an `env-forwarded`
> rule, because both Compose files use explicit environment allowlists and
> `AUTH_SESSION_ENFORCEMENT` / `REALTIME_REPLAY_*` were documented yet never
> reached the backend. It now reports **PASS (11 checks, 16 documents)** and the
> mutation suite **46/46**. The table in §1 is the original T7b run.

## Environment used

| Item | Value |
|---|---|
| Host | Linux 6.8.0-155-generic (x86_64) |
| Node.js | v22.22.2 (`/tmp/opencode/node-v22.22.2-linux-x64/bin/node`); checkers also pass on the system v18.19.1 |
| npm | 10.9.7 |
| Docker / Docker Compose | **not installed** (`docker: command not found`) |
| Podman | 4.9.3, but no Compose provider (`looking up compose provider failed`; `docker-compose` not found) |
| PostgreSQL client | `psql`, `pg_dump`, `pg_restore` present; **no PostgreSQL server** |
| Redis client | `redis-cli` present; **no Redis server** |
| Object-storage client | `mc` **not installed** |
| WebSocket client | `websocat` **not installed** |
| Other tools | `jq` 1.7, `openssl`, `ss`, `sha256sum`, `comm`, `curl`, `actionlint` v1.7.12 |
| Deployed RustChat stack | none (nothing on this host runs the RustChat Compose project) |

Truthful status vocabulary used below:

- **Executed** — run on this machine; the observed output is recorded.
- **Partially executed** — a local equivalent or the non-Docker part was run;
  the deployment-dependent part was not.
- **Not executed** — cannot run here; the reason and follow-up are recorded.

## 1. Validation commands executed for this task

Run from `docs/` unless noted.

| Command | Result |
|---|---|
| `node ./scripts/check-runbook.mjs` | **PASS** — 10 checks, 16 documents; exit 0. Both allowlist notes printed (see §6). |
| `node ./scripts/test-check-runbook.mjs` | **PASS** — 45/45 mutation cases; exit 0. |
| `npm run docs:check-links` | **PASS** — `Internal markdown link check passed (102 files scanned).` |
| `npm run docs:check-config` | **PASS** — `Configuration drift check passed (89 files scanned).` |
| `npm run docs:check-hygiene` | **PASS** — `docs:check-hygiene PASS` |
| `npm run docs:build` | **PASS** — `build complete in 8.98s.` (VitePress 1.6.4; only the pre-existing `caddy` grammar and chunk-size warnings) |
| `actionlint .github/workflows/docs-ci-cd.yml` (repo root; v1.7.12) | **PASS** — exit 0, no findings |
| `bash scripts/test-gate-propagation.sh` (repo root) | **PASS** — `44 passed, 0 failed`; exit 0 (no gate membership was changed) |
| `git diff --check` | run at hand-off; no whitespace errors |
| `bash -n scripts/upgrade-rehearsal.sh scripts/backup-restore-check.sh scripts/dr-consistency-check.sh` | **PASS** for each — `bash -n OK` |

The checker was also run against the pre-T7a documentation (§5) to show it
would have caught the problems T7a fixed.

## 2. Runbook procedures: per-command evidence

### 2.1 First-time deployment (Compose)

| Commands in the runbook | Status here | Observed result / reason and follow-up |
|---|---|---|
| `export POSTGRES_PASSWORD="$(openssl rand -hex 32)"` and the other eight `openssl rand` exports | Partially executed | `openssl rand -hex 32` ran locally: exit 0, 64 hex characters. The `export`s were not applied to a deployment shell. |
| `cat > .env << EOF … EOF`, `chmod 600 .env` | Not executed | Would create host credentials; there is no deployment directory. The recipe itself is checked statically: every `${VAR:?}` in `docker-compose.prod.yml` is set by the recipe, and every `RUSTCHAT_*` it sets is in `.env.example` (one documented exception, §6). |
| `docker compose -f docker-compose.prod.yml pull` / `up -d --wait`; the commented `--profile push` variants | Not executed | Docker is unavailable. `check-runbook.mjs` validates the file reference, service names, published images and ports; `compose-smoke` in `.github/workflows/ci.yml` renders and starts the production stack in CI. |
| `curl -fsS http://localhost:8080/api/v1/health/live` and `/ready` | Not executed | No stack listens. The published frontend port is asserted by the checker (`8080:8080` is published by the Compose file); the smoke job performs the live probe in CI. |

### 2.2 Upgrade (maintenance window) and rollback

| Commands in the runbook | Status here | Observed result / reason and follow-up |
|---|---|---|
| `export RUSTCHAT_PREVIOUS_VERSION=…`, `export RUSTCHAT_VERSION=…` | Not executed | Requires a deployment state; no stack. |
| `STAMP="$(date -u +%Y%m%dT%H%M%SZ)"`, `test -s …dump` | Partially executed | `date -u +%Y%m%dT%H%M%SZ` ran: `20261214T011114Z`. `test -s` semantics are unchanged. |
| `docker compose … exec -T postgres pg_dump …`, the `pull`, `stop backend frontend push-proxy`, `up -d`, `/live` + `/ready` bounded loop, `ps`, push-proxy health `exec`, migration `logs \| grep` | Not executed | Docker/Compose unavailable. `scripts/upgrade-rehearsal.sh` rehearses these steps in CI: `.github/workflows/ci.yml` job `upgrade-rehearsal` (path-filtered) and `.github/workflows/nightly.yml` job `upgrade-rehearsal` (every scheduled run). `bash -n` passes on the script. |
| Rollback block: `set -euo pipefail`, `stop`, three `psql -v ON_ERROR_STOP=1` statements, `pg_restore --exit-on-error`, previous-version `up -d`, readiness loop | Not executed | Destructive and needs a database; no Docker. The same rehearsal script exercises rollback in CI/nightly (see previous row). |

### 2.3 Monitoring

| Commands in the runbook | Status here | Observed result / reason and follow-up |
|---|---|---|
| `curl http://localhost:8080/api/v1/health/live` and `/ready` | Not executed | No stack. Port publish asserted by the checker; live probe in `compose-smoke`. |
| `curl -H "Authorization: Bearer $RUSTCHAT_METRICS_TOKEN" … /api/v1/health/metrics` and `/stats` | Not executed | No stack and no token. Backend tests cover 401/404/200 behaviour; the checker's `metrics-auth` rule requires the `Authorization: Bearer $RUSTCHAT_METRICS_TOKEN` header on every `/metrics` and `/stats` curl example. |
| `docker compose -f docker-compose.prod.yml up -d backend` | Not executed | Docker unavailable; service name and file are validated by the checker. |
| Prometheus `scrape_configs` snippet and the backend environment-override snippet | Not executed | Configuration snippets, not commands; reviewed against the token-gated endpoints. |
| `docker compose … exec -T backend wget -qO- http://127.0.0.1:3000/api/v1/health/live` | Not executed | Container-internal probe; no container. The checker permits `3000` only with this `exec`/container context. |
| Log-query `jq` filters (`select(.level=="ERROR")`, `latency_ms > 1000`, matched-path test, request-id, agent/knowledge targets) | Partially executed | The filters were run against synthetic JSON lines on this host; outputs recorded in §3. The Compose log source requires a running stack. |

### 2.4 Incident response (P1–P9)

| Commands in the runbook | Status here | Observed result / reason and follow-up |
|---|---|---|
| P1: `docker compose … ps`, `logs --tail=100 backend`, `exec -T postgres pg_isready`, `exec -T redis redis-cli PING`, `ss -tlnp \| grep -E ':(8080\|8443)\b'`, `port frontend 8080`, `exec -T backend wget …/live`, `restart backend frontend` | Partially executed | Only `ss -tlnp \| grep -E ':(8080\|8443)\b'` ran: it printed two listeners owned by an unrelated host process (`chv-controlplan`), not RustChat — on a real deployment this probe must be read together with the Compose `ps`/`port` output. Everything else needs Docker. |
| P2: log pipeline `jq -r '.message' \| sort \| uniq -c \| sort -rn \| head -20`, `exec -T redis redis-cli --latency`, metrics `curl … \| grep circuit_breaker` | Partially executed | The `jq`/`sort`/`uniq` pipeline ran on synthetic lines (`2 a`, `1 b`); the Redis and metrics commands need a stack. |
| P3: three `exec -T postgres psql …` queries, `export DB_POOL_MAX_CONNECTIONS=100`, `up -d backend` | Not executed | Needs PostgreSQL and Docker; the SQL is read-only except the documented `pg_terminate_backend` statement. |
| P4: `curl … /stats \| jq '.websocket_connections'`, log `grep`, `exec -T redis redis-cli PUBSUB CHANNELS`, heartbeat `grep`, `websocat ws://localhost:8080/api/v4/websocket …` | Not executed | No stack; `websocat` is not installed. The documented WebSocket path (`/api/v4/websocket` through `8080`) is consistent with the topology table. |
| P5: log `grep`, `curl https://accounts.google.com/.well-known/openid-configuration \| jq '.authorization_endpoint'`, log `grep`, `restart backend` | Partially executed | The discovery `curl` ran: exit 0, printed `https://accounts.google.com/o/oauth2/v2/auth`. The log/restart commands need a deployment. |
| P6: log pipeline with `jq -r '.fields.remote_addr // .ip // empty'`, `export RUSTCHAT_SECURITY_RATE_LIMIT_AUTH_PER_MINUTE=20`, `up -d backend`, metrics `curl … \| grep rustchat_rate_limit_hits_total` | Partially executed | The `jq` pipeline ran on synthetic lines (one `10.0.0.1`, one `10.0.0.2`); the rest needs a stack. |
| P7: log `grep`, `exec backend printenv \| grep -E 'RUSTCHAT_OPENAI_API_KEY\|OPENAI_API_KEY\|TAVILY_API_KEY'`, log `grep`, `restart backend` | Not executed | Needs a running container; the variable names are documented in `.env.example`. |
| P8: `exec -T postgres psql … pg_extension`, metrics `curl … \| grep rag`, two log `grep`s | Not executed | Needs PostgreSQL/Docker. |
| P9: `logs --since 1h backend \| grep -Ei "agent\|tokens\|usage"`, `up -d backend` | Not executed | Needs a stack. |

### 2.5 Maintenance

| Commands in the runbook | Status here | Observed result / reason and follow-up |
|---|---|---|
| Secret rotation: `NEW_JWT_SECRET="$(openssl rand -hex 32)"`, `up -d backend`, `watch 'docker compose … logs … \| grep -c "Invalid token"'` | Partially executed | `openssl rand -hex 32` ran (exit 0, 64 hex characters); the Compose commands need Docker. |
| Database maintenance: four `exec -T postgres psql …` statements (bloat, `VACUUM ANALYZE`, index usage, `REINDEX … CONCURRENTLY`) | Not executed | Needs PostgreSQL; `REINDEX INDEX CONCURRENTLY` also needs a real index name, as the comment implies. |
| Redis maintenance: `redis-cli INFO memory`, `DBSIZE`, `--bigkeys`, `EVAL …` | Not executed | Needs Redis. |
| Retention/orphan-scan `RUSTCHAT_RETENTION_*` assignments | Not executed | These are `.env` values, not commands; the variable names are documented in `.env.example`. |
| `docker exec <frontend-container> id` | Not executed | Docker unavailable; the placeholder container name must be supplied by the operator. |
| Backup and restore: `cd /opt/rustchat`, `set -a; . ./.env`, exports, `docker compose ps`, `docker network ls`, `pg_dump`, `test -s`, `docker run … mc mirror`, `sha256sum`, `mc cp`/`mc mirror`, the restore `psql`/`pg_restore`/`docker run` sequence, `jq`/`sort`/`comm` reference check, both drill scripts, final `up -d` and readiness loop | Partially executed | No Docker, `mc`, deployment `.env` or data services. `psql`/`pg_dump` clients exist but cannot reach the Compose-only endpoints (`postgres:5432`, `http://rustfs:9000`), exactly as the runbook states. Local smoke checks: `sha256sum` and `comm -23` produced the expected output (§3); `bash -n` passes for `scripts/backup-restore-check.sh` and `scripts/dr-consistency-check.sh`. The drills run in `.github/workflows/ci.yml` job `Backup Restore` (path-filtered), `.github/workflows/nightly.yml` job `DR Drill`, and `.github/workflows/release.yml` job `Restore Evidence (P006)`; those jobs have not run for this branch. |
| AI-agent maintenance: `.env` `grep`, `exec -T postgres psql … CREATE EXTENSION IF NOT EXISTS vector`, log `grep` | Not executed | No deployment `.env`, PostgreSQL or container. |
| Performance tuning: SQL `CREATE INDEX …`/`pg_stat_statements` block, `export DB_POOL_*`, `UPDATE server_config …` | Not executed | Needs a database; these are operator-applied changes, not part of the shipped deployment. |
| Suspected breach: `up -d backend`, two log `jq` pipelines | Not executed | Needs a stack; the `jq` filter syntax is covered by the synthetic runs in §3. |
| Bare-metal appendix: `cargo build --release --manifest-path backend/Cargo.toml`, `npm --prefix frontend ci --ignore-scripts`, `npm --prefix frontend run build` | Not executed | The appendix is explicitly labelled **unsupported and not shipped**; it is not exercised by CI, and building the full workspace/frontend is out of scope for a docs task. |

## 3. Local behaviour smoke checks

These ran on this host and do not claim anything about a deployed stack.

### 3.1 Log-query `jq` filters

Synthetic input:

```text
{"level":"ERROR","message":"boom"}
{"level":"INFO","message":"ok"}
```

`jq 'select(.level=="ERROR")'` printed the `boom` object and exited 0.
`jq 'select(.fields.latency_ms > 1000)'` printed only the `1500` object.
`jq 'select(.span.matched_path | test("/api/(v1/ws|v4/websocket)"))'` printed
only the `/api/v4/websocket` line.
`jq 'select(.span.request_id=="abc")'` printed only the `abc` line.
On a separate three-line input (`a`, `b`, `a`),
`jq -r '.message' | sort | uniq -c | sort -rn | head -20` printed `2 a` and
`1 b`. On a three-line input with a nested and a top-level address,
`jq -r '.fields.remote_addr // .ip // empty' | sort | uniq -c | sort -rn`
printed one `10.0.0.1` and one `10.0.0.2`.

### 3.2 Reference-check primitives

`comm -23 files.txt object-keys.txt` printed only the missing key `c` when the
fixture had `a,b,c` in the database list and `a,b` in the object list.
`sha256sum` printed a full SHA-256 for a fixture file and exited 0.

### 3.3 External OIDC discovery

`curl -fsS https://accounts.google.com/.well-known/openid-configuration | jq -r
'.authorization_endpoint'` exited 0 and printed
`https://accounts.google.com/o/oauth2/v2/auth`.

### 3.4 Port diagnostic

`ss -tlnp | grep -E ':(8080|8443)\b'` found unrelated listeners on both ports
(`chv-controlplan`). This confirms the command is syntactically valid; it is
**not** evidence of a RustChat deployment and must not be read as one.

## 4. What the static checker covers instead of execution

`docs/scripts/check-runbook.mjs` fails when the runbook drifts from the shipped
inputs. It is wired into `docs/package.json` (`docs:check-runbook`,
`docs:test-check-runbook`, both in `ci`) and into the existing
`.github/workflows/docs-ci-cd.yml` job, so the same checks run on every docs
change without adding a new gate member. That workflow also triggers on changes
to `docker-compose.prod.yml`, `docker-compose.yml`, `.env.example` and `VERSION`,
so a deployment-input change re-runs the checker even when no markdown file
changed.

Host-port rules cover `docs/operations/runbook.md`, `docs/deployment.md`,
`docs/quickstart.md` and `docs/operations/README.md`. Image-name, version and
stale-identifier rules also cover every `docs/admin/**/*.md` guide (host-port
rules stay out of the admin guides because the reverse-proxy guide documents a
separate RustFS proxy hostname).

| Runbook surface | Check |
|---|---|
| `docker-compose.prod.yml` service names in the topology table and Compose commands | `service-names` (also requires every prod service in the table) |
| Published image names and the `RUSTCHAT_VERSION` default | `image-names`, `image-version` (default equals `VERSION`; `<VERSION>` is the documented placeholder) |
| Host ports `8080`/`8443` and non-published `3000`/`9000`/`5432`/`6379` | `published-ports` (internal/container/`exec`/development context allowed) |
| First-time `.env` recipe | `required-env`, `env-example` |
| `--build` on the production Compose file | `prod-build` (development `docker-compose.yml` is allowed) |
| Stale `rustchat_backend`, `systemctl restart rustchat`, `ws_handler`, `version: '3'`, `status=~"5.."`, `path=` | `stale-ids` |
| Kubernetes-unsupported notice | `k8s-notice` |
| `/metrics` and `/stats` curl examples | `metrics-auth` (requires the Bearer header) |

CI follow-ups for the Docker-dependent procedures are the jobs listed in §2:
`compose-smoke` (production stack render/start), `upgrade-rehearsal` (upgrade and
rollback with data), `Backup Restore` and `DR Drill` (database and object
restore), and `Restore Evidence (P006)` (release-tag restore). No result is
claimed for any of them here.

## 5. Pre-T7a regression detection (optional cross-check)

To show the checker would have caught the problems T7a fixed, the pre-T7a tree
(`f07c42ea`, the parent of T7a `0698228f`) was staged with `git archive` into a
temporary directory together with the current checker, and the checker was run
against it. It failed 5 of 10 checks with 45 problems:

- `service-names`: all six production services were missing from the
  shipped-topology table;
- `published-ports`: the `8080:8080`, `8443/tcp` and `8443/udp` publishes were
  undocumented, and eight `localhost:3000` production probes were present
  (four in the runbook, two in `quickstart.md`, two in
  `operations/README.md`);
- `required-env`: ten required `${VAR:?}` variables were missing from the old
  `.env` recipe;
- `stale-ids`: `status=~"5.."`, a `ws_handler` span filter, four
  `systemctl restart rustchat` commands, six `rustchat_backend` upstream
  references (`installation.md` and `reverse-proxy.md`), and `version: '3.8'`
  in the reverse-proxy example;
- `metrics-auth`: five `/metrics` or `/stats` curl examples lacked the
  `Authorization: Bearer $RUSTCHAT_METRICS_TOKEN` header.

The same inputs pass after T7a, which is the clean case in the mutation suite.

## 6. Known limitations

- **No Docker/Compose and no deployment** on this host: no command that starts,
  stops, probes or restores a stack was executed. Those rows are honestly marked
  *not executed* and point at the CI job that covers them.
- **No CI results are reported.** The branch has not been pushed; the workflow
  change is locally linted with `actionlint` only.
- The checker parses Compose structurally, not with a YAML parser. It handles the
  shapes the deployment files use (`image:`, short- and long-syntax `ports:`,
  list or mapping `environment:`, `build:`). Unknown service-level keys,
  unsupported long-syntax port keys and malformed values are hard errors rather
  than silently skipped, so a future Compose rewrite fails loudly and the parser
  must be extended with it.
- Service-name collection covers the shipped-topology table and the service
  arguments of `docker compose` commands. A service name mentioned only in free
  prose is not treated as a reference.
- Shell-command extraction understands the verbs and options the runbook uses.
  A new option that takes a value must be added to `VERB_VALUE_OPTIONS`, or the
  value can be mistaken for a service name (which fails closed, not open).
- The port-context rule allows a non-published port when the same line or the
  immediately preceding comment/command lines name `internal`, `container`,
  `exec`, `Compose network`, `loopback`, the development Compose file, `for
  debugging` or `address already in use`. A stale endpoint hidden inside such a
  sentence would not be flagged.
- Host-port rules cover the runbook, `deployment.md`, `quickstart.md` and
  `operations/README.md`, not the admin guides: the reverse-proxy guide
  intentionally documents a separate RustFS proxy hostname. Admin guides are
  still checked for image names, version defaults and stale identifiers.
- `metrics-auth` checks `curl` examples only. A non-curl client documented
  without the Bearer header would not be caught.
- `RUSTCHAT_METRICS_TOKEN` is documented by the runbook recipe but is currently
  absent from `.env.example` (T1a dropped the T3a2 block). Because `.env.example`
  is outside this task's file scope, the checker records a **single, named
  allowlist exception** with the restore follow-up; when the block returns, the
  checker prints that the exception no longer applies and it should be deleted.
- The pre-T7a cross-check uses `f07c42ea` (the parent of T7a `0698228f`), not the
  original `main` baseline, because that is the tree this branch stacked on.
