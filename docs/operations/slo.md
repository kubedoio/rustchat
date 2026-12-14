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

| SLI | Definition (PromQL source) | Target | Window |
|---|---|---|---|
| Availability | `1 - (sum(rate(rustchat_http_requests_total{status="5xx"}[5m])) / sum(rate(rustchat_http_requests_total[5m])))` | 99.9% non-5xx | rolling 30 days |
| Latency | `histogram_quantile(0.99, sum by (le) (rate(rustchat_http_request_duration_seconds_bucket[5m])))` | p99 <= 500 ms | rolling 30 days |
| Readiness | External blackbox probe of `/api/v1/health/ready` (`probe_success`); no application metric exists | 99.9% probe success | rolling 30 days |
| Database pool | `max(rustchat_db_pool_saturation_ratio)` and `max(rustchat_db_connections_active)` | saturation < 0.8 for 99% of samples | rolling 30 days |
| WebSocket delivery | `sum by (reason) (rate(rustchat_websocket_dropped_messages_total[5m]))` | no sustained drops; any sustained drop is an incident | rolling 7 days |
| Realtime replay lag | `max(realtime_replay_durable_lag_events)` and `max(realtime_replay_queue_depth)` | durable lag <= 1000 events | rolling 7 days |
| Realtime resync | `sum by (reason) (rate(realtime_replay_resync_required_total[5m]))` | no `resync_required` emissions; any emission is an incident | rolling 7 days |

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

| Budget consumed | Consequence |
|---|---|
| < 50% | Normal release cadence; warnings are triaged as tickets. |
| >= 50% in the current window | Risk-reducing freeze: no risky schema, auth, realtime or deployment changes without maintainer approval; prioritise reliability fixes. |
| >= 75% | Only security fixes, rollback/forward-fix work and reliability fixes merge; release candidates require an explicit error-budget review. |
| 100% exhausted | Feature freeze until the 30-day window recovers below the threshold; open an incident review and record the contributing alerts in the next operations review. |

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
| `RustchatRealtimeReplayResyncRequired` | Realtime resync | warning | 1m | Any emission is treated as an incident; inspect the `reason` label and replay retention. |
| `RustchatRealtimeReplayDroppedTail` | Realtime delivery | critical | 5m | Page on-call; unflushed replay events were lost; verify affected clients and session retention. |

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
