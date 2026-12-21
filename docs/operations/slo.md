# RustChat Service Level Objectives

This document defines the service level indicators (SLIs), targets, error
budget policy and alert mapping for the self-hosted RustChat backend. The
observable metric names and labels are the ones registered in
`backend/src/telemetry/metrics.rs`; Prometheus configuration examples and the
Grafana dashboard are in `deploy/observability/README.md`.

With one exception, the SLIs are measured from the operator's Prometheus
scrape of `/api/v1/health/metrics`: the readiness SLI is measured by an
external blackbox probe because the backend exports no readiness metric (see
section 4). The metric-based SLIs are process/instance scoped: a multi-instance
deployment must aggregate across instances, and no SLI is per-tenant or
per-channel.

## 1. SLIs and targets

The **long-window column is the SLO measurement**: 30 days for availability,
latency, readiness and the database pool, and 7 days for realtime delivery.
For availability and latency it is computed by the 30-day recording rules in
`deploy/observability/prometheus/rules.yml` (group `rustchat-slo-30d`); the
remaining SLIs are evaluated with ad hoc range queries over the retained
window. The alerting expressions are the alerting path only: most use a
5-minute window, while the replay-resync and flush-latency contract alerts use
10-minute windows. They exist so an alert fires long before a long-window
ratio visibly moves, and they are not the SLO measurement source.

| SLI | Long-window measurement | Alerting expression | Target |
|---|---|---|---|
| Availability | `1 - rustchat:http_5xx_ratio:30d` (recording rule) | `rustchat:http_5xx_ratio:rate5m` | 99.9% non-5xx |
| Latency | `rustchat:http_request_duration_seconds:p99_30d` (recording rule) | `rustchat:http_request_duration_seconds:p99_5m` | p99 <= 500 ms |
| Readiness | External blackbox probe of `/api/v1/health/ready`, e.g. `avg_over_time(probe_success[30d])`; no application metric exists | Same probe, `for: 2m` | 99.9% probe success |
| Database pool | `quantile_over_time(0.99, rustchat_db_pool_saturation_ratio[30d]) < 0.8` and `max(max_over_time(rustchat_db_connections_active[30d]))` (peak, informational; ad hoc, no recording rule) | `max(rustchat_db_pool_saturation_ratio)` | saturation < 0.8 for 99% of samples |
| WebSocket delivery | `sum by (reason) (increase(rustchat_websocket_dropped_messages_total[7d]))` (ad hoc, 7-day window) | `sum by (reason) (rate(rustchat_websocket_dropped_messages_total[5m]))` | no sustained drops; any sustained drop is an incident |
| Realtime replay lag | `max(max_over_time(realtime_replay_durable_lag_events[7d]))` and `max(max_over_time(realtime_replay_queue_depth[7d]))` (ad hoc) | `max(realtime_replay_durable_lag_events)` | durable lag <= 1000 events |
| Realtime resync | `((sum(increase(realtime_replay_resume_resync_required_total[7d])) or vector(0)) / sum(increase(realtime_replay_resume_attempts_total[7d]))) and sum(increase(realtime_replay_resume_attempts_total[7d])) > 0` (ad hoc; undefined when there were no replay-resume attempts) | `rustchat:realtime_replay_resume_resync_ratio:ratio10m` | replay-resume resync ratio <= 1% |
| Replay flush latency | `histogram_quantile(0.99, sum by (le) (rate(realtime_replay_flush_duration_seconds_bucket[7d])))` (ad hoc) | `rustchat:realtime_replay_flush_duration_seconds:p99_10m` | p99 <= 1 second |

**Retention requirement.** Every 30-day expression above (and the 7-day
realtime expressions, which share the same store) needs Prometheus to retain at
least 30 days of samples: set `--storage.tsdb.retention.time=30d` or longer,
with a `--storage.tsdb.retention.size` large enough to hold that history. With a shorter retention, `increase(...[30d])`, `rate(...[30d])` and
`max_over_time(...[30d])` silently evaluate over the retained tail of the
window only, so the recorded SLI and the error-budget alerts under-report
consumption instead of failing loudly. A deployment that cannot retain 30 days
must treat the 50/75/100% budget alerts as advisory and say so in its own
operations notes.

The 5xx SLI intentionally excludes 4xx responses. Authentication failures,
rate-limit rejections and client errors are tracked by
`rustchat_auth_attempts_total` and `rustchat_rate_limit_hits_total` but are not
part of the availability error budget: a client sending malformed requests is
not the same event as the server failing to serve a valid request.

## 2. Error budget policy

Availability target 99.9% over 30 days gives an error budget of **0.1% of
requests**. At the planning traffic rate this is equivalent to approximately
**43 minutes 12 seconds** of a 30-day window (0.001 x 30 x 24 x 60); the
time-equivalent is a planning aid, not a request-time measure. The budget is
computed from the same request-based 5xx ratio as the availability SLI.

The policy below is enforced by three Prometheus alerts in
`deploy/observability/prometheus/alerts.yml` (group `rustchat-slo-budget`) that
all read the 30-day recording rule `rustchat:http_5xx_ratio:30d` with
`for: 1h`:

| Budget consumed | Consequence | Alert |
|---|---|---|
| < 50% | Normal release cadence; warnings are triaged as tickets. | none |
| >= 50% in the current window | Risk-reducing freeze: no risky schema, auth, realtime or deployment changes without maintainer approval; prioritise reliability fixes. | `RustchatSloErrorBudget50Percent` (warning, `> 0.0005`) |
| >= 75% | Only security fixes, rollback/forward-fix work and reliability fixes merge; release candidates require an explicit error-budget review. | `RustchatSloErrorBudget75Percent` (warning, `> 0.00075`) |
| 100% exhausted | Feature freeze until the 30-day window recovers below the threshold; open an incident review and record the contributing alerts in the next operations review. | `RustchatSloErrorBudgetExhausted` (critical, `> 0.001`) |

The 0.1% budget is a 30-day 5xx ratio of **0.001**, so the alert thresholds are
exactly 50%, 75% and 100% of it: 0.001 x 0.50 = 0.0005, 0.001 x 0.75 = 0.00075,
0.001 x 1.00 = 0.001. These alerts are only meaningful when Prometheus retains
30 days of samples (see section 1); with a shorter retention the recorded ratio
covers only the retained tail and budget burn is under-reported. The 5-minute
page alerts (`RustchatHttp5xxRateWarning`/`Critical`) remain enabled: they are
the fast path, the budget alerts are the policy path.

Critical alerts page immediately and pause rollouts. Warning alerts create a
ticket but do not page. The policy applies to the deployment's own SLOs; a
single-tenant self-hosted installation may choose a stricter target, but must
keep the alert definitions and metric names identical so dashboards and
runbooks stay portable.

## 3. Alert mapping

Every rule below is implemented in
`deploy/observability/prometheus/alerts.yml` and uses only metrics that exist
in `backend/src/telemetry/metrics.rs` (or recording rules derived from them).

| Alert | SLI | Severity | `for` | Response |
|---|---|---|---|---|
| `RustchatHttp5xxRateWarning` | Availability | warning | 5m | Inspect 5xx by route, database and dependency health; see the [runbook](runbook.md). |
| `RustchatHttp5xxRateCritical` | Availability | critical | 2m | Page on-call; check readiness, DB/Redis/S3 and recent deploys; roll back if the rate started with a deploy. |
| `RustchatHttpP99LatencyHigh` | Latency | warning | 10m | Inspect slow routes and DB query latency; check pool saturation. |
| `RustchatHttpP99LatencyCritical` | Latency | critical | 5m | Page on-call; shed load or roll back; confirm database is not saturated. |
| `RustchatDbPoolSaturationHigh` | Database pool | warning | 10m | Reduce concurrency, inspect long queries, review `DB_POOL_MAX_CONNECTIONS`. |
| `RustchatDbPoolSaturationCritical` | Database pool | critical | 5m | Page on-call; expect connection timeouts; add capacity or stop non-critical work. |
| `RustchatWebSocketDroppedMessages` | WebSocket delivery | warning | 5m | Inspect the `reason` label, backpressure and per-connection buffers. |
| `RustchatRealtimeReplayLagHigh` | Realtime replay lag | warning | 5m | Inspect replay writer health, queue depth and database write latency. |
| `RustchatRealtimeReplayResyncRequired` | Realtime resync | critical | 10m | Page on-call when more than 1% of authenticated, session-valid reconnects with a non-empty `connection_id` enqueue a pre-hello resync to the connection actor over the rolling 10-minute window. |
| `RustchatRealtimeReplayFlushP99High` | Replay flush latency | warning | 10m | Inspect replay writer health and database write latency when p99 flush duration exceeds one second. |
| `RustchatRealtimeReplayDroppedTail` | Realtime delivery | critical | 5m | Page on-call; unflushed replay events were lost; verify affected clients and session retention. |
| `RustchatSloErrorBudget50Percent` | Availability (30-day error budget) | warning | 1h | Triage warnings as tickets and start the error-budget review; freeze risky schema, auth, realtime and deployment changes until the burn is understood. |
| `RustchatSloErrorBudget75Percent` | Availability (30-day error budget) | warning | 1h | Restrict merges to security, rollback/forward-fix and reliability fixes; release candidates need an explicit error-budget review. |
| `RustchatSloErrorBudgetExhausted` | Availability (30-day error budget) | critical | 1h | Page on-call, feature-freeze until the 30-day window recovers below 0.001, open an incident review and record the contributing alerts in the next operations review. |

The three `RustchatSloErrorBudget*` alerts measure budget consumption over the
30-day window (`rustchat:http_5xx_ratio:30d`); the short-window alerts above
measure the same SLI over 5 minutes and page first. Both sets are intentional:
do not disable the budget alerts to silence a burn that the page alerts have
already surfaced.

Readiness failure is intentionally absent from `alerts.yml`. The proposed
external alert name is `RustchatReadinessFailing`; see the next section.

## 4. Known metric gaps

These gaps are recorded rather than papered over with invented metric names.
The observability asset checker asserts that `rules.yml`, `alerts.yml` and the
Grafana dashboard reference only metrics that exist in
`backend/src/telemetry/metrics.rs`, so a missing signal must be documented,
not faked.

1. **Readiness failure (`RustchatReadinessFailing`).** `/api/v1/health/ready`
   returns `503` and a JSON body when a dependency (database, Redis, S3,
   migrations or the email outbox) is unhealthy, but the backend exports no
   readiness gauge or counter. `alerts.yml` therefore has no readiness rule.
   Fallback: probe the public endpoint with an external `blackbox_exporter`
   and alert on `probe_success{job="rustchat-ready"} == 0`; the example rule is
   in `deploy/observability/README.md` (section 5, "Known metric gaps").
   This external rule is deploy-only and is not part of the checked assets.
2. **Client-side WebSocket loss.** `rustchat_websocket_dropped_messages_total`
   counts server-side drops by `reason`; messages lost after the server writes
   them (client crash, network partition) are not observable here.
3. **Cross-node replay lag.** `realtime_replay_durable_lag_events` and
   `realtime_replay_queue_depth` are process-local gauges. A multi-instance
   deployment can only take `max`/`sum` across scraped instances; there is no
   cluster-wide replay lag metric.
4. **DB-pool spikes between scrapes.** `rustchat_db_pool_saturation_ratio` is
   refreshed by the `/metrics` scrape itself. A short saturation spike that
   starts and ends between two scrapes is invisible; alerts use a 5-10 minute
   `for` duration, not instantaneous spikes.
5. **WebSocket handshake failures.** `rustchat_websocket_connections_total`
   counts successful upgrades only. Rejected handshakes are visible in logs,
   not as a metric, so there is no handshake-error SLI.
6. **Email outbox health.** Readiness evaluates outbox pressure internally, but
   no metric exposes queued-old or oldest-age values. Outbox trouble surfaces
   only through the readiness gap and `rustchat_integration_outbox_*` for
   integration deliveries, which is a different queue.
7. **Per-tenant and per-channel SLIs.** All metrics use bounded labels
   (`method`, `route`, `status`, `reason`, `provider`, `outcome`), deliberately
   excluding user, channel and message identifiers. Tenant-level SLOs would
   require a separate, cardinality-reviewed metric design.
