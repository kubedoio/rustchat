#!/usr/bin/env bash
set -euo pipefail

# Database-free mutation tests for scripts/check-observability-assets.sh.
#
# Each case copies the real observability assets (and the metrics registry the
# checker compares against) into a temporary fixture root, mutates one thing,
# and re-runs the checker through OBSERVABILITY_ROOT. The baseline fixture must
# pass; every mutation must fail closed.
#
# Runnable from any working directory:
#
#   scripts/test-observability-assets.sh
#
# Exit status: 0 when every case behaves as expected.

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
SRC_ROOT="$(cd -- "${SCRIPT_DIR}/.." && pwd)"
CHECKER="${SCRIPT_DIR}/check-observability-assets.sh"

PASS=0
FAIL=0

ok() {
  echo "PASS: $1"
  PASS=$((PASS + 1))
}

bad() {
  echo "FAIL: $1" >&2
  FAIL=$((FAIL + 1))
}

WORK="$(mktemp -d)"
trap 'rm -rf "${WORK}"' EXIT

new_fixture() {
  # new_fixture <name> -> prints the fixture root
  local name="$1"
  local dir="${WORK}/${name}"
  mkdir -p \
    "${dir}/deploy/observability/prometheus" \
    "${dir}/deploy/observability/grafana" \
    "${dir}/backend/src/telemetry" \
    "${dir}/docs/operations"
  cp "${SRC_ROOT}/deploy/observability/prometheus/rules.yml" \
    "${dir}/deploy/observability/prometheus/rules.yml"
  cp "${SRC_ROOT}/deploy/observability/prometheus/alerts.yml" \
    "${dir}/deploy/observability/prometheus/alerts.yml"
  cp "${SRC_ROOT}/deploy/observability/grafana/rustchat-dashboard.json" \
    "${dir}/deploy/observability/grafana/rustchat-dashboard.json"
  cp "${SRC_ROOT}/deploy/observability/README.md" \
    "${dir}/deploy/observability/README.md"
  cp "${SRC_ROOT}/backend/src/telemetry/metrics.rs" \
    "${dir}/backend/src/telemetry/metrics.rs"
  cp "${SRC_ROOT}/docs/operations/slo.md" \
    "${dir}/docs/operations/slo.md"
  printf '%s' "${dir}"
}

replace_literal() {
  # replace_literal <file> <old> <new>
  local file="$1"
  local old="$2"
  local new="$3"
  python3 - "$file" "$old" "$new" <<'PY'
import sys
from pathlib import Path

path, old, new = sys.argv[1], sys.argv[2], sys.argv[3]
text = Path(path).read_text()
if old not in text:
    raise SystemExit("literal not found in " + path + ": " + old)
Path(path).write_text(text.replace(old, new))
PY
}

run_checker() {
  local fixture="$1"
  if output="$(OBSERVABILITY_ROOT="${fixture}" bash "${CHECKER}" 2>&1)"; then
    return 0
  fi
  return 1
}

expect_pass() {
  local name="$1"
  local fixture="$2"
  if run_checker "${fixture}"; then
    ok "${name}"
  else
    bad "${name} (checker exited non-zero)"
    printf '%s\n' "${output}" | tail -n 15 >&2
  fi
}

expect_fail() {
  local name="$1"
  local fixture="$2"
  if run_checker "${fixture}"; then
    bad "${name} (checker unexpectedly passed)"
  else
    ok "${name}"
  fi
}

# ---------- baseline and positive case --------------------------------------

fixture="$(new_fixture baseline)"
expect_pass "baseline: real assets validate" "${fixture}"

# ---------- metric drift ----------------------------------------------------

fixture="$(new_fixture rules_metric_renamed)"
sed -i 's/rustchat_http_requests_total/rustchat_http_requests_totals/g' \
  "${fixture}/deploy/observability/prometheus/rules.yml"
expect_fail "rules: renamed metric is rejected" "${fixture}"

fixture="$(new_fixture dashboard_metric_renamed)"
sed -i 's/rustchat_db_connections_active/rustchat_db_connections_total/g' \
  "${fixture}/deploy/observability/grafana/rustchat-dashboard.json"
expect_fail "dashboard: renamed metric is rejected" "${fixture}"

fixture="$(new_fixture metric_registration_missing)"
sed -i '/"rustchat_db_pool_saturation_ratio",/d' \
  "${fixture}/backend/src/telemetry/metrics.rs"
expect_fail "metrics.rs: missing registration is rejected" "${fixture}"

fixture="$(new_fixture recording_rule_renamed)"
sed -i 's/record: rustchat:http_5xx_ratio:rate5m/record: rustchat:http_5xx_ratio:rate1m/' \
  "${fixture}/deploy/observability/prometheus/rules.yml"
expect_fail "alerts: reference to a renamed recording rule is rejected" "${fixture}"

fixture="$(new_fixture status_regex_selector)"
replace_literal \
  "${fixture}/deploy/observability/prometheus/rules.yml" \
  'status="5xx"' \
  'status=~"5.."'
expect_fail "rules: status=~\"5..\" regex selector is rejected" "${fixture}"

fixture="$(new_fixture histogram_quantile_without_le)"
replace_literal \
  "${fixture}/deploy/observability/prometheus/rules.yml" \
  'sum by (le) (rate(rustchat_http_request_duration_seconds_bucket[5m]))' \
  'sum(rate(rustchat_http_request_duration_seconds_bucket[5m]))'
expect_fail "rules: histogram_quantile without sum by (le) is rejected" "${fixture}"

fixture="$(new_fixture selector_label_missing)"
replace_literal \
  "${fixture}/deploy/observability/prometheus/rules.yml" \
  '{status="5xx"}' \
  '{status_code="5xx"}'
expect_fail "rules: selector label absent from the metric family is rejected" "${fixture}"

fixture="$(new_fixture aggregation_label_missing)"
replace_literal \
  "${fixture}/deploy/observability/prometheus/rules.yml" \
  'sum by (reason) (rate(realtime_replay_resync_required_total[5m]))' \
  'sum by (tenant) (rate(realtime_replay_resync_required_total[5m]))'
expect_fail "rules: aggregation label absent from the metric family is rejected" "${fixture}"

fixture="$(new_fixture replay_ratio_threshold_downgraded)"
replace_literal \
  "${fixture}/deploy/observability/prometheus/alerts.yml" \
  'rustchat:realtime_replay_resume_resync_ratio:ratio10m > 0.01' \
  'rustchat:realtime_replay_resume_resync_ratio:ratio10m > 0'
expect_fail "alerts: replay resync threshold is enforced" "${fixture}"

fixture="$(new_fixture replay_lag_threshold_downgraded)"
replace_literal \
  "${fixture}/deploy/observability/prometheus/alerts.yml" \
  'max(realtime_replay_durable_lag_events) > 1000' \
  'max(realtime_replay_durable_lag_events) > 10000'
expect_fail "alerts: replay lag threshold is enforced" "${fixture}"

fixture="$(new_fixture replay_lag_duration_downgraded)"
sed -i '/RustchatRealtimeReplayLagHigh/,/RustchatRealtimeReplayResyncRequired/ s/for: 5m/for: 4m/' \
  "${fixture}/deploy/observability/prometheus/alerts.yml"
expect_fail "alerts: replay lag duration is enforced" "${fixture}"

fixture="$(new_fixture replay_lag_severity_downgraded)"
sed -i '/RustchatRealtimeReplayLagHigh/,/RustchatRealtimeReplayResyncRequired/ s/severity: warning/severity: critical/' \
  "${fixture}/deploy/observability/prometheus/alerts.yml"
expect_fail "alerts: replay lag severity is enforced" "${fixture}"

fixture="$(new_fixture replay_flush_quantile_window_downgraded)"
replace_literal \
  "${fixture}/deploy/observability/prometheus/rules.yml" \
  'rate(realtime_replay_flush_duration_seconds_bucket[10m])' \
  'rate(realtime_replay_flush_duration_seconds_bucket[5m])'
expect_fail "rules: replay flush p99 keeps the 10-minute histogram window" "${fixture}"

fixture="$(new_fixture annotation_instance_label)"
# shellcheck disable=SC2016
replace_literal \
  "${fixture}/deploy/observability/prometheus/alerts.yml" \
  'exceeded one second for 10 minutes."' \
  'exceeded one second for 10 minutes on {{ $labels.instance }}."'
expect_fail "alerts: annotation referencing a dropped instance label is rejected" "${fixture}"

# ---------- syntax / structure ---------------------------------------------

fixture="$(new_fixture invalid_dashboard_json)"
printf '{"panels": [\n' \
  >"${fixture}/deploy/observability/grafana/rustchat-dashboard.json"
expect_fail "dashboard: invalid JSON is rejected" "${fixture}"

fixture="$(new_fixture malformed_rule_group)"
printf 'groups: [unterminated\n' \
  >>"${fixture}/deploy/observability/prometheus/rules.yml"
expect_fail "rules: malformed rule group is rejected" "${fixture}"

fixture="$(new_fixture invalid_alerts_yaml)"
printf 'groups: [unterminated\n' \
  >"${fixture}/deploy/observability/prometheus/alerts.yml"
expect_fail "alerts: invalid YAML is rejected" "${fixture}"

fixture="$(new_fixture missing_expr)"
sed -i '0,/^        expr: /s//        query: /' \
  "${fixture}/deploy/observability/prometheus/rules.yml"
expect_fail "rules: missing expr is rejected" "${fixture}"

# ---------- dashboard contract ---------------------------------------------

fixture="$(new_fixture hardcoded_datasource_uid)"
sed -i 's/DS_PROMETHEUS/grafana-prometheus-uid/g' \
  "${fixture}/deploy/observability/grafana/rustchat-dashboard.json"
expect_fail "dashboard: hard-coded datasource UID drift is rejected" "${fixture}"

# ---------- alert contract --------------------------------------------------

fixture="$(new_fixture missing_alert)"
sed -i 's/alert: RustchatWebSocketDroppedMessages$/alert: RustchatWebSocketDroppedMessagesRenamed/' \
  "${fixture}/deploy/observability/prometheus/alerts.yml"
expect_fail "alerts: missing required alert is rejected" "${fixture}"

fixture="$(new_fixture missing_severity)"
sed -i '0,/severity:/s//severity_level:/' \
  "${fixture}/deploy/observability/prometheus/alerts.yml"
expect_fail "alerts: missing severity label is rejected" "${fixture}"

fixture="$(new_fixture missing_for)"
sed -i '0,/^        for: /s//        duration: /' \
  "${fixture}/deploy/observability/prometheus/alerts.yml"
expect_fail "alerts: missing for duration is rejected" "${fixture}"

fixture="$(new_fixture missing_runbook)"
sed -i 's/runbook_url:/docs_url:/' \
  "${fixture}/deploy/observability/prometheus/alerts.yml"
expect_fail "alerts: missing runbook_url is rejected" "${fixture}"

fixture="$(new_fixture unrendered_runbook_anchor)"
sed -i 's|slo.md#3-alert-mapping|slo.md#alert-mapping|' \
  "${fixture}/deploy/observability/prometheus/alerts.yml"
expect_fail "alerts: un-numbered #alert-mapping runbook anchor is rejected" "${fixture}"

fixture="$(new_fixture unrendered_budget_anchor)"
sed -i 's|slo.md#2-error-budget-policy|slo.md#error-budget-policy|' \
  "${fixture}/deploy/observability/prometheus/alerts.yml"
expect_fail "alerts: un-numbered #error-budget-policy runbook anchor is rejected" "${fixture}"

# ---------- 30-day SLO window / error-budget contract -----------------------

fixture="$(new_fixture budget_alert_short_window)"
replace_literal \
  "${fixture}/deploy/observability/prometheus/alerts.yml" \
  'rustchat:http_5xx_ratio:30d > 0.00075' \
  'rustchat:http_5xx_ratio:rate5m > 0.00075'
expect_fail "slo: budget alert downgraded to the 5-minute ratio is rejected" "${fixture}"

fixture="$(new_fixture budget_threshold_moved)"
replace_literal \
  "${fixture}/deploy/observability/prometheus/alerts.yml" \
  'rustchat:http_5xx_ratio:30d > 0.001' \
  'rustchat:http_5xx_ratio:30d > 0.01'
expect_fail "slo: budget threshold loosened to 0.01 is rejected" "${fixture}"

fixture="$(new_fixture budget_for_downgraded)"
sed -i '0,/^        for: 1h$/s//        for: 5m/' \
  "${fixture}/deploy/observability/prometheus/alerts.yml"
expect_fail "slo: budget alert for: 5m instead of 1h is rejected" "${fixture}"

fixture="$(new_fixture slo_30d_ratio_rule_removed)"
sed -i '/record: rustchat:http_5xx_ratio:30d/,+1d' \
  "${fixture}/deploy/observability/prometheus/rules.yml"
expect_fail "slo: removing the 30d 5xx ratio recording rule is rejected" "${fixture}"

fixture="$(new_fixture slo_30d_latency_rule_removed)"
sed -i '/record: rustchat:http_request_duration_seconds:p99_30d/,+1d' \
  "${fixture}/deploy/observability/prometheus/rules.yml"
expect_fail "slo: removing the 30d p99 recording rule is rejected" "${fixture}"

fixture="$(new_fixture slo_30d_window_shortened)"
replace_literal \
  "${fixture}/deploy/observability/prometheus/rules.yml" \
  'rustchat_http_request_duration_seconds_bucket[30d]' \
  'rustchat_http_request_duration_seconds_bucket[5m]'
expect_fail "slo: 30d recording rule shortened to 5m is rejected" "${fixture}"

fixture="$(new_fixture replay_slo_missing_zero_fallback)"
replace_literal \
  "${fixture}/docs/operations/slo.md" \
  'or vector(0)' \
  'or vector(1)'
expect_fail "slo: replay resync ratio zero fallback is enforced" "${fixture}"

# ---------- scrape/auth/docs contract --------------------------------------

fixture="$(new_fixture missing_auth_guidance)"
sed -i '/RUSTCHAT_METRICS_TOKEN/d' \
  "${fixture}/deploy/observability/README.md"
expect_fail "README: missing Bearer-token guidance is rejected" "${fixture}"

fixture="$(new_fixture missing_alertmanager)"
sed -i 's/[Aa]lertmanager/alert routing/g' \
  "${fixture}/deploy/observability/README.md"
expect_fail "README: missing Alertmanager sample is rejected" "${fixture}"

fixture="$(new_fixture readiness_gap_undocumented)"
sed -i 's/RustchatReadinessFailing/ReadinessAlert/g' \
  "${fixture}/docs/operations/slo.md"
expect_fail "slo.md: undocumented readiness gap is rejected" "${fixture}"

fixture="$(new_fixture missing_rules_file)"
rm -f "${fixture}/deploy/observability/prometheus/rules.yml"
expect_fail "assets: missing rules.yml is rejected" "${fixture}"

# ---------- result ----------------------------------------------------------

echo
echo "observability asset tests: ${PASS} passed, ${FAIL} failed"
if [[ "${FAIL}" -ne 0 ]]; then
  exit 1
fi
