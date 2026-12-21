# RustChat observability assets

Deploy-only examples for Prometheus and Grafana. Nothing in this directory is
wired into the application at build time or runtime; the backend only exports
metrics, it does not ship a Prometheus server, Alertmanager or Grafana.

The authoritative metric names and label sets live in
[`backend/src/telemetry/metrics.rs`](../../backend/src/telemetry/metrics.rs).
Every PromQL expression in `prometheus/rules.yml`,
`prometheus/alerts.yml` and `grafana/rustchat-dashboard.json` is checked
against that file by [`scripts/check-observability-assets.sh`](../../scripts/check-observability-assets.sh).

- SLIs, targets, error-budget policy and the alert mapping:
  [docs/operations/slo.md](../../docs/operations/slo.md)
- Operational procedures: [docs/operations/runbook.md](../../docs/operations/runbook.md)

## 1. Scrape the Prometheus endpoint

The operational endpoints are token-gated (see
[`docs/development/ci-gates.md`](../../docs/development/ci-gates.md)):

| Condition | `/api/v1/health/metrics` response |
|---|---|
| `RUSTCHAT_METRICS_TOKEN` unset or empty | `404 Not Found` (the route is not advertised) |
| Token set, `Authorization` header missing or wrong | `401 Unauthorized` with `WWW-Authenticate: Bearer` |
| Token set, `Authorization: Bearer <token>` matches | `200 OK` in Prometheus text format |

`/api/v1/health/live` and `/api/v1/health/ready` stay public and are not
scraped by this job.

Write the token to a file readable only by Prometheus. The backend owns the
value; never commit it and never inline it in `prometheus.yml`:

```bash
# On the backend/secret store: generate once, for example
#   export RUSTCHAT_METRICS_TOKEN="$(openssl rand -hex 32)"
# Copy the same value to the Prometheus host and restrict the file.
install -m 0400 /dev/stdin /etc/prometheus/secrets/rustchat_metrics_token \
  <<<"${RUSTCHAT_METRICS_TOKEN}"
```

Prometheus scrape config (preferred `bearer_token_file` form):

```yaml
scrape_configs:
  - job_name: rustchat
    metrics_path: /api/v1/health/metrics
    scheme: https
    bearer_token_file: /etc/prometheus/secrets/rustchat_metrics_token
    static_configs:
      - targets:
          - rustchat.example.com:443
        labels:
          environment: production
          service: rustchat
```

Equivalent `authorization` form, if your Prometheus version or secret tooling
prefers it:

```yaml
scrape_configs:
  - job_name: rustchat
    metrics_path: /api/v1/health/metrics
    scheme: https
    authorization:
      type: Bearer
      credentials_file: /etc/prometheus/secrets/rustchat_metrics_token
    static_configs:
      - targets:
          - rustchat.example.com:443
```

A wrong or missing token produces `401`, not a partial scrape. If the token is
unset on the backend the scrape gets `404`; treat either as a configuration
error, not as "no data".

## 2. Load recording and alerting rules

Copy `prometheus/rules.yml` and `prometheus/alerts.yml` to the Prometheus rule
directory and reference both from `prometheus.yml`:

```yaml
rule_files:
  - /etc/prometheus/rules/rustchat-rules.yml
  - /etc/prometheus/rules/rustchat-alerts.yml
```

Validate before reloading:

```bash
promtool check rules \
  deploy/observability/prometheus/rules.yml \
  deploy/observability/prometheus/alerts.yml
promtool test rules deploy/observability/prometheus/realtime-rules.test.yml
curl -X POST http://prometheus.example.com:9090/-/reload
```

`rules.yml` contains recording rules for the RED signals and realtime
delivery; `alerts.yml` contains the alerting rules. Both files use only
metrics that exist in `backend/src/telemetry/metrics.rs`. Note that the HTTP
`status` label is the bounded status class (`2xx`, `5xx`, ...), so selectors
must use `status="5xx"` rather than `status=~"5.."`.

`rules.yml` also ships the `rustchat-slo-30d` group
(`rustchat:http_5xx_ratio:30d` and
`rustchat:http_request_duration_seconds:p99_30d`), which is the 30-day SLI
source for the `RustchatSloErrorBudget*` alerts and for
[docs/operations/slo.md](../../docs/operations/slo.md). **These rules require a
Prometheus retention of at least 30 days**, for example:

```bash
--storage.tsdb.retention.time=30d   # or longer
--storage.tsdb.retention.size=...   # large enough to hold the history
```

With a shorter retention, `increase(...[30d])` and `rate(...[30d])` only see the
retained tail of the window, so the recorded ratio silently under-reports
error-budget consumption and the 50/75/100% budget alerts become unreliable.

## 3. Alertmanager route and receiver

Minimal routing example. Replace the receiver address with your own
Alertmanager endpoint; this repository ships no credentials:

```yaml
route:
  receiver: rustchat-default
  group_by: [alertname, severity, instance]
  group_wait: 30s
  group_interval: 5m
  repeat_interval: 4h
  routes:
    - matchers:
        - severity="critical"
      receiver: rustchat-pager
      repeat_interval: 1h
    - matchers:
        - severity="warning"
      receiver: rustchat-default

receivers:
  - name: rustchat-default
    webhook_configs:
      - url: https://alerts.example.invalid/rustchat/default
        send_resolved: true
  - name: rustchat-pager
    webhook_configs:
      - url: https://alerts.example.invalid/rustchat/pager
        send_resolved: true
```

Prometheus must also be told where Alertmanager is:

```yaml
alerting:
  alertmanagers:
    - static_configs:
        - targets:
            - alertmanager.example.com:9093
```

Every alert in `alerts.yml` carries `severity`, `for` and a `runbook_url`
annotation pointing at the alert mapping in
[docs/operations/slo.md](../../docs/operations/slo.md#3-alert-mapping); the three
`RustchatSloErrorBudget*` alerts point at the error-budget policy instead
([#2-error-budget-policy](../../docs/operations/slo.md#2-error-budget-policy)).
The anchors include the section number because GitHub slugs numbered headings
as `N-title`, so `#alert-mapping` would not scroll anywhere.

## 4. Import the Grafana dashboard

1. Create a Prometheus datasource in Grafana.
2. Import `grafana/rustchat-dashboard.json` and select that datasource when
   prompted.
3. The dashboard uses the stable template variable `${DS_PROMETHEUS}`; it has
   no hard-coded datasource UID, so the same JSON works in every environment.

Panels cover the RED signals (request rate, 5xx ratio, duration), in-flight
requests and rate limiting, WebSocket connections and dropped messages,
realtime replay lag/queue/resync, and database pool saturation, connections
and query latency.

## 5. Known metric gaps

The plan asks for a readiness-failure alert. The backend returns `503` from
`/api/v1/health/ready` but does **not** export a readiness metric, so
`rules.yml`/`alerts.yml` deliberately contain no derived alert: inventing a
metric name here would make the checker dishonest and the alert dead.

Documented fallback: probe `/api/v1/health/ready` with an external
`blackbox_exporter` and alert on its probe result, for example:

```yaml
groups:
  - name: rustchat-external-readiness
    rules:
      - alert: RustchatReadinessFailing
        expr: 'probe_success{job="rustchat-ready"} == 0'
        for: 2m
        labels:
          severity: critical
          service: rustchat
        annotations:
          summary: "RustChat readiness probe is failing"
          runbook_url: 'https://github.com/kubedoio/rustchat/blob/main/docs/operations/slo.md#4-known-metric-gaps'
```

This external rule is intentionally not part of `alerts.yml`: it depends on a
blackbox_exporter job, not on a metric registered by the application. The
full gap list (readiness, client-side WebSocket loss, scrape-time pool
snapshot, process-local replay lag) is maintained in
[docs/operations/slo.md](../../docs/operations/slo.md#4-known-metric-gaps).

## 6. Validate the assets

```bash
bash scripts/check-observability-assets.sh
bash scripts/test-observability-assets.sh
python3 -c 'import json; json.load(open("deploy/observability/grafana/rustchat-dashboard.json"))'
python3 -c 'import yaml; yaml.safe_load(open("deploy/observability/prometheus/rules.yml")); yaml.safe_load(open("deploy/observability/prometheus/alerts.yml"))'
```
