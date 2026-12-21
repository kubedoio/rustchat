#!/usr/bin/env bash
set -euo pipefail

# Fail-closed validator for the deploy-only observability assets.
#
# It proves that:
#   * prometheus/rules.yml, prometheus/alerts.yml and the Grafana dashboard
#     parse (YAML/JSON);
#   * every metric referenced by a rule or dashboard expression is registered
#     in backend/src/telemetry/metrics.rs (histogram suffixes map to the base
#     name; recording-rule names are allowed);
#   * PromQL shape: `status` uses an exact class value (not `status=~"5.."`),
#     histogram_quantile aggregates with `sum by (le, ...)`, selector and
#     aggregation labels exist on the referenced metric family, and annotation
#     placeholders are produced by the alert expression;
#   * the dashboard has the stable ${DS_PROMETHEUS} datasource variable and no
#     hard-coded Prometheus datasource UID;
#   * every required alert exists with severity, for and a runbook_url that
#     ends with the GitHub-rendered SLO anchor (#3-alert-mapping, or
#     #2-error-budget-policy for the budget alerts), not the un-numbered form;
#   * the 30-day SLO recording rules exist and keep their 30-day window, and the
#     error-budget alerts read rustchat:http_5xx_ratio:30d (never the 5-minute
#     rate5m rule) at the pinned 0.0005/0.00075/0.001 thresholds with for: 1h,
#     so the 50/75/100% policy cannot be silently downgraded;
#   * the scrape example carries Bearer-token guidance, the 404/401 contract,
#     Alertmanager routing and rule-loading instructions;
#   * the readiness metric gap is documented in docs/operations/slo.md and the
#     observability README instead of being faked with an invented metric.
#
# Run from anywhere:
#   scripts/check-observability-assets.sh
#
# Tests copy the assets into a fixture root and point OBSERVABILITY_ROOT at it:
#   OBSERVABILITY_ROOT=/tmp/fixture scripts/check-observability-assets.sh

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
ROOT="${OBSERVABILITY_ROOT:-$(cd -- "${SCRIPT_DIR}/.." && pwd)}"

exec python3 - "${ROOT}" <<'PY'
import json
import os
import re
import sys

root = sys.argv[1]

RULES = os.path.join(root, "deploy/observability/prometheus/rules.yml")
ALERTS = os.path.join(root, "deploy/observability/prometheus/alerts.yml")
DASHBOARD = os.path.join(root, "deploy/observability/grafana/rustchat-dashboard.json")
README = os.path.join(root, "deploy/observability/README.md")
METRICS = os.path.join(root, "backend/src/telemetry/metrics.rs")
SLO = os.path.join(root, "docs/operations/slo.md")

failures = []


def ok(message):
    print("PASS: " + message)


def bad(message):
    print("FAIL: " + message, file=sys.stderr)
    failures.append(message)


def read(path, label):
    try:
        with open(path, "r", encoding="utf-8") as handle:
            return handle.read()
    except OSError as exc:
        bad(label + ": cannot read " + path + ": " + str(exc))
        return None


try:
    import yaml  # type: ignore
    HAVE_YAML = True
except ImportError:
    HAVE_YAML = False

ok("YAML parser: PyYAML available" if HAVE_YAML
   else "YAML parser: PyYAML unavailable, using structural fallback")

ALERT_LINE_RE = re.compile(r"^\s*-\s+alert:\s*(\S+)\s*$", re.M)
RECORD_LINE_RE = re.compile(r"^\s*-\s+record:\s*(\S+)\s*$", re.M)

# PromQL functions and keywords that are not metric selectors.
PROMQL_WORDS = {
    "sum", "min", "max", "avg", "group", "stddev", "stdvar", "count",
    "count_values", "bottomk", "topk", "quantile", "limitk", "limit_ratio",
    "rate", "irate", "increase", "delta", "idelta", "deriv", "predict_linear",
    "histogram_quantile", "histogram_avg", "histogram_count", "histogram_sum",
    "histogram_stddev", "histogram_stdvar", "histogram_fraction",
    "abs", "absent", "absent_over_time", "ceil", "changes", "clamp",
    "clamp_max", "clamp_min", "day_of_month", "day_of_week", "day_of_year",
    "days_in_month", "exp", "floor", "hour", "label_join", "label_replace",
    "last_over_time", "ln", "log2", "log10", "mad", "minute", "month",
    "pi", "present_over_time", "resets", "round", "scalar", "sgn", "sort",
    "sort_desc", "sqrt", "time", "timestamp", "vector", "year",
    "avg_over_time", "max_over_time", "min_over_time", "sum_over_time",
    "count_over_time", "quantile_over_time", "stddev_over_time",
    "stdvar_over_time", "by", "without", "on", "ignoring", "group_left",
    "group_right", "bool", "offset", "and", "or", "unless", "le",
    "inf", "nan", "true", "false",
}

REQUIRED_ALERTS = [
    "RustchatHttp5xxRateWarning",
    "RustchatHttp5xxRateCritical",
    "RustchatHttpP99LatencyHigh",
    "RustchatHttpP99LatencyCritical",
    "RustchatDbPoolSaturationHigh",
    "RustchatDbPoolSaturationCritical",
    "RustchatWebSocketDroppedMessages",
    "RustchatRealtimeReplayLagHigh",
    "RustchatRealtimeReplayResyncRequired",
    "RustchatRealtimeReplayFlushP99High",
    "RustchatRealtimeReplayDroppedTail",
    "RustchatSloErrorBudget50Percent",
    "RustchatSloErrorBudget75Percent",
    "RustchatSloErrorBudgetExhausted",
]

# 30-day SLO recording rules (rules.yml group rustchat-slo-30d). They are
# required by name so a future edit cannot quietly drop the 30-day window and
# leave the error-budget alerts without an SLI source.
SLO_BUDGET_SERIES = "rustchat:http_5xx_ratio:30d"
REQUIRED_RECORDINGS = [
    ("rustchat:http_5xx_ratio:30d", ['[30d]', 'status="5xx"']),
    ("rustchat:http_request_duration_seconds:p99_30d", ["[30d]", "sum by (le)"]),
]
REQUIRED_REALTIME_RECORDINGS = {
    "rustchat:realtime_replay_resume_resync_ratio:ratio10m": [
        "sum(increase(realtime_replay_resume_resync_required_total[10m]))",
        "or vector(0)",
        "sum(increase(realtime_replay_resume_attempts_total[10m]))",
        "and sum(increase(realtime_replay_resume_attempts_total[10m])) > 0",
    ],
    "rustchat:realtime_replay_flush_duration_seconds:p99_10m": [
        "histogram_quantile(0.99",
        "sum by (le)",
        "rate(realtime_replay_flush_duration_seconds_bucket[10m])",
    ],
}

# Error-budget policy thresholds from docs/operations/slo.md section 2: the
# 99.9% availability target leaves a 0.1% error budget, i.e. a 0.001 30-day 5xx
# ratio. 0.0005, 0.00075 and 0.001 are exactly 50%, 75% and 100% of it; the
# literal thresholds are pinned here so a loosened budget alert fails closed.
SLO_BUDGET_ALERTS = [
    ("RustchatSloErrorBudget50Percent", "0.0005", "50", "warning"),
    ("RustchatSloErrorBudget75Percent", "0.00075", "75", "warning"),
    ("RustchatSloErrorBudgetExhausted", "0.001", "100", "critical"),
]

# Markers of a short alerting window. A budget alert must never read one of
# these instead of the 30-day ratio.
SHORT_WINDOW_MARKERS = ("rate5m", "rate30m", "rate1h", "[5m]", "[30m]", "[1h]", "[6h]", "[1d]")

# docs/operations/slo.md numbers its section headings ("## 3. Alert mapping"),
# and GitHub slugifies a numbered heading as `N-title`, so the rendered anchors
# are #3-alert-mapping and #2-error-budget-policy. A runbook_url without the
# number (#alert-mapping) renders but scrolls nowhere, so every alert URL must
# end with the numbered anchor. The document headings and these constants have
# to move together.
RUNBOOK_BASE = "docs/operations/slo.md"
RUNBOOK_ALERT_MAPPING = RUNBOOK_BASE + "#3-alert-mapping"
RUNBOOK_ERROR_BUDGET = RUNBOOK_BASE + "#2-error-budget-policy"
SLO_BUDGET_ALERT_NAMES = {entry[0] for entry in SLO_BUDGET_ALERTS}


def structural_yaml_check(text, label):
    problems = []
    for number, line in enumerate(text.splitlines(), 1):
        if "\t" in line:
            problems.append("line " + str(number) + ": tab indentation")
            continue
        stripped = line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        indent = len(line) - len(line.lstrip(" "))
        if indent % 2 != 0:
            problems.append("line " + str(number) + ": odd indentation")
        if not (stripped.startswith("- ") or stripped == "-" or
                re.match(r"^[A-Za-z0-9_.$/{}%+\"'-]+\s*:", stripped)):
            problems.append("line " + str(number) + ": not a mapping key or list item")
        if stripped.count("[") != stripped.count("]"):
            problems.append("line " + str(number) + ": unbalanced []")
        if stripped.count("{") != stripped.count("}"):
            problems.append("line " + str(number) + ": unbalanced {}")
    if problems:
        for problem in problems:
            bad(label + ": malformed YAML (" + problem + ")")
        return False
    return True


def load_yaml(path, label):
    text = read(path, label)
    if text is None:
        return None, ""
    if HAVE_YAML:
        try:
            document = yaml.safe_load(text)
        except Exception as exc:  # PyYAML raises several parser exceptions.
            bad(label + ": invalid YAML: " + str(exc))
            return None, text
        if not isinstance(document, dict):
            bad(label + ": top-level document must be a mapping")
            return None, text
        ok(label + ": YAML parses")
        return document, text
    if not structural_yaml_check(text, label):
        return None, text
    ok(label + ": YAML structurally valid (fallback)")
    return {"__fallback__": True}, text


def validate_rule_doc(document, label, text):
    problems = []
    if document.get("__fallback__"):
        if not re.search(r"^groups:\s*$", text, re.M):
            problems.append("missing top-level groups list")
        if not re.search(r"^\s+-\s+name:\s*\S+", text, re.M):
            problems.append("missing rule group name")
        if not re.search(r"^\s+rules:\s*$", text, re.M):
            problems.append("missing rules list")
        alerts = ALERT_LINE_RE.findall(text)
        records = RECORD_LINE_RE.findall(text)
        if label == "alerts.yml" and not alerts:
            problems.append("no alert rules found")
        if label == "rules.yml" and not records:
            problems.append("no recording rules found")
        expr_count = len(re.findall(r"^\s+expr:\s*\S", text, re.M))
        if expr_count < len(alerts) + len(records):
            problems.append("fewer expr fields than rules")
        if alerts:
            for field, pattern in (
                ("severity", r"^\s+severity:\s*\S"),
                ("for", r"^\s+for:\s*\S"),
                ("runbook_url", r"runbook_url:\s*\S"),
            ):
                if len(re.findall(pattern, text, re.M)) < len(alerts):
                    problems.append("missing " + field + " on one or more alerts")
    else:
        groups = document.get("groups")
        if not isinstance(groups, list) or not groups:
            problems.append("groups must be a non-empty list")
        else:
            for group_index, group in enumerate(groups):
                if not isinstance(group, dict):
                    problems.append("group " + str(group_index) + " is not a mapping")
                    continue
                name = group.get("name")
                if not isinstance(name, str) or not name.strip():
                    problems.append("group " + str(group_index) + " missing name")
                rules = group.get("rules")
                if not isinstance(rules, list) or not rules:
                    problems.append("group " + str(group_index) + " rules must be a non-empty list")
                    continue
                for rule_index, rule in enumerate(rules):
                    where = "group " + str(group_index) + " rule " + str(rule_index)
                    if not isinstance(rule, dict):
                        problems.append(where + " is not a mapping")
                        continue
                    expr = rule.get("expr")
                    if not isinstance(expr, str) or not expr.strip():
                        problems.append(where + " missing expr")
                    if "alert" in rule:
                        alert = rule.get("alert")
                        if not isinstance(alert, str) or not alert.strip():
                            problems.append(where + " has an empty alert name")
                            alert = "<unnamed>"
                        labels = rule.get("labels")
                        if not isinstance(labels, dict) or not labels.get("severity"):
                            problems.append("alert " + alert + " missing severity label")
                        elif labels.get("severity") not in ("warning", "critical", "info"):
                            problems.append("alert " + alert + " has an unknown severity")
                        if not isinstance(rule.get("for"), str) or not rule["for"].strip():
                            problems.append("alert " + alert + " missing for duration")
                        annotations = rule.get("annotations")
                        if not isinstance(annotations, dict) or not annotations.get("runbook_url"):
                            problems.append("alert " + alert + " missing annotations.runbook_url")
                        if not isinstance(annotations, dict) or not annotations.get("summary"):
                            problems.append("alert " + alert + " missing annotations.summary")
                    elif "record" in rule:
                        record = rule.get("record")
                        if not isinstance(record, str) or not record.strip():
                            problems.append(where + " has an empty record name")
                    else:
                        problems.append(where + " has neither alert nor record")
    if problems:
        for problem in problems:
            bad(label + ": " + problem)
        return False
    ok(label + ": rule structure is valid")
    return True


def alerts_from_doc(document):
    out = {}
    for group in document.get("groups") or []:
        if not isinstance(group, dict):
            continue
        for rule in group.get("rules") or []:
            if not isinstance(rule, dict) or not isinstance(rule.get("alert"), str):
                continue
            labels = rule.get("labels") if isinstance(rule.get("labels"), dict) else {}
            annotations = rule.get("annotations") if isinstance(rule.get("annotations"), dict) else {}
            out[rule["alert"]] = {
                "severity": labels.get("severity"),
                "for": rule.get("for"),
                "runbook_url": annotations.get("runbook_url"),
                "summary": annotations.get("summary"),
                "description": annotations.get("description"),
                "expr": rule.get("expr"),
            }
    return out


def alerts_from_text(text):
    out = {}
    matches = list(ALERT_LINE_RE.finditer(text))
    for index, match in enumerate(matches):
        end = matches[index + 1].start() if index + 1 < len(matches) else len(text)
        block = text[match.end():end]
        severity = re.search(r"^\s+severity:\s*(\S+)", block, re.M)
        duration = re.search(r"^\s+for:\s*(\S+)", block, re.M)
        runbook = re.search(r"runbook_url:\s*(\S+)", block)
        summary = re.search(r"^\s+summary:\s*(.+)$", block, re.M)
        description = re.search(r"^\s+description:\s*(.+)$", block, re.M)
        expression = re.search(r"^\s+expr:\s*(.+)$", block, re.M)
        out[match.group(1)] = {
            "severity": severity.group(1) if severity else None,
            "for": duration.group(1) if duration else None,
            "runbook_url": runbook.group(1).strip("'\"") if runbook else None,
            "summary": summary.group(1).strip("'\"") if summary else None,
            "description": description.group(1).strip("'\"") if description else None,
            "expr": expression.group(1).strip("'\"") if expression else None,
        }
    return out


def records_from_doc(document):
    out = []
    for group in document.get("groups") or []:
        if not isinstance(group, dict):
            continue
        for rule in group.get("rules") or []:
            if isinstance(rule, dict) and isinstance(rule.get("record"), str):
                out.append(rule["record"])
    return out


def exprs_from_doc(document):
    out = []
    for group in document.get("groups") or []:
        if not isinstance(group, dict):
            continue
        for rule in group.get("rules") or []:
            if isinstance(rule, dict) and isinstance(rule.get("expr"), str):
                out.append(rule["expr"])
    return out


def unquote(value):
    value = value.strip()
    if len(value) >= 2 and value[0] == value[-1] and value[0] in "'\"":
        return value[1:-1]
    return value


def exprs_from_text(text):
    return [unquote(match) for match in re.findall(r"^\s+expr:\s*(.+)$", text, re.M)]


def dashboard_exprs(value):
    out = []
    if isinstance(value, dict):
        for key, child in value.items():
            if key == "expr" and isinstance(child, str):
                out.append(child)
            elif isinstance(child, (dict, list)):
                out.extend(dashboard_exprs(child))
    elif isinstance(value, list):
        for child in value:
            out.extend(dashboard_exprs(child))
    return out


def prometheus_datasource_uids(value):
    out = []
    if isinstance(value, dict):
        if value.get("type") == "prometheus" and "uid" in value:
            out.append(value.get("uid"))
        for child in value.values():
            if isinstance(child, (dict, list)):
                out.extend(prometheus_datasource_uids(child))
    elif isinstance(value, list):
        for child in value:
            out.extend(prometheus_datasource_uids(child))
    return out


def referenced_metrics(expr):
    cleaned = re.sub(r'"[^"]*"', " ", expr)
    cleaned = re.sub(r"'[^']*'", " ", cleaned)
    cleaned = re.sub(r"\{[^{}]*\}", " ", cleaned)
    cleaned = re.sub(r"\[[^\[\]]*\]", " ", cleaned)
    cleaned = re.sub(r"\b(?:by|without)\s*\([^)]*\)", " ", cleaned)
    cleaned = re.sub(r"\b(?:on|ignoring|group_left|group_right)\s*\([^)]*\)", " ", cleaned)
    return {
        token for token in re.findall(r"\b([A-Za-z_:][A-Za-z0-9_:]*)\b", cleaned)
        if token not in PROMQL_WORDS
    }


def split_top_level(text):
    parts = []
    depth = 0
    current = ""
    for char in text:
        if char in "([{":
            depth += 1
        elif char in ")]}":
            depth -= 1
        if char == "," and depth == 0:
            parts.append(current)
            current = ""
        else:
            current += char
    parts.append(current)
    return parts


def expression_output_labels(expression):
    # Best-effort label inference for the constructs used by these assets:
    # `sum by (...)` keeps the grouping labels; every other aggregation and a
    # ratio of two aggregates produces no labels. `le` is internal to
    # histogram_quantile and is not part of the output label set.
    match = re.search(
        r"\b(?:sum|max|min|avg|count|group|stddev|stdvar|topk|bottomk)\s+by\s*\(([^)]*)\)",
        expression)
    if not match:
        return set()
    labels = {item.strip() for item in match.group(1).split(",") if item.strip()}
    labels.discard("le")
    return labels


def labels_for_metric(name):
    if name in registered_labels:
        return set(registered_labels[name])
    if name in recording_labels:
        return set(recording_labels[name])
    for suffix in ("_bucket", "_sum", "_count"):
        if name.endswith(suffix) and name[:-len(suffix)] in registered_labels:
            labels = set(registered_labels[name[:-len(suffix)]])
            if suffix == "_bucket":
                labels.add("le")
            return labels
    return None


def check_status_selectors(label, expressions):
    problems = []
    for expression in expressions:
        if re.search(r"\bstatus\s*(?:=~|!~)\s*[\"']", expression):
            problems.append(expression)
    if problems:
        for expression in problems:
            bad(label + ": status is a bounded class label; use an exact "
                "status=\"5xx\" matcher, not a regex: " + expression)
        return False
    ok(label + ": status selectors use exact class values")
    return True


def check_histogram_quantiles(label, expressions):
    problems = []
    for expression in expressions:
        for match in re.finditer(r"histogram_quantile\s*\(", expression):
            start = match.end() - 1
            depth = 0
            end = None
            for index in range(start, len(expression)):
                char = expression[index]
                if char == "(":
                    depth += 1
                elif char == ")":
                    depth -= 1
                    if depth == 0:
                        end = index
                        break
            if end is None:
                problems.append("unclosed histogram_quantile: " + expression)
                continue
            parts = split_top_level(expression[start + 1:end])
            if len(parts) < 2:
                problems.append("histogram_quantile missing its value expression: " + expression)
                continue
            grouping = re.match(r"sum\s+by\s*\(([^)]*)\)", parts[1].strip())
            if not grouping:
                problems.append("histogram_quantile must aggregate its buckets with "
                                "sum by (le, ...): " + expression)
                continue
            grouping_labels = {item.strip() for item in grouping.group(1).split(",")}
            if "le" not in grouping_labels:
                problems.append("histogram_quantile aggregation must include le: " + expression)
    if problems:
        for problem in problems:
            bad(label + ": " + problem)
        return False
    ok(label + ": histogram_quantile aggregations preserve le")
    return True


def check_promql_labels(label, expressions):
    problems = []
    for expression in expressions:
        for selector in re.finditer(r"([A-Za-z_:][A-Za-z0-9_:]*)\s*\{([^{}]*)\}", expression):
            name = selector.group(1)
            allowed = labels_for_metric(name)
            if allowed is None:
                continue
            for key in re.findall(
                    r"([A-Za-z_][A-Za-z0-9_]*)\s*(?:=~|!~|!=|=)", selector.group(2)):
                if key not in allowed:
                    problems.append(
                        "label " + key + " is not present on " + name +
                        " (labels: " + (", ".join(sorted(allowed)) or "none") + ")")
        aggregation_labels = []
        for grouping in re.finditer(r"\b(?:by|without)\s*\(([^)]*)\)", expression):
            aggregation_labels.extend(
                item.strip() for item in grouping.group(1).split(",") if item.strip())
        if aggregation_labels:
            allowed_union = set()
            for name in referenced_metrics(expression):
                allowed = labels_for_metric(name)
                if allowed:
                    allowed_union.update(allowed)
            for key in aggregation_labels:
                if key not in allowed_union:
                    problems.append(
                        "aggregation label " + key +
                        " is not present on any referenced metric")
    if problems:
        for problem in sorted(set(problems)):
            bad(label + ": " + problem)
        return False
    ok(label + ": selector and aggregation labels exist on referenced metrics")
    return True


def check_annotation_labels(label, alerts, recording_labels):
    problems = []
    for name, entry in alerts.items():
        expression = entry.get("expr") or ""
        output_labels = expression_output_labels(expression)
        if not output_labels:
            for record_name, record_labels in recording_labels.items():
                if re.search(r"(?<![A-Za-z0-9_:])" + re.escape(record_name) +
                             r"(?![A-Za-z0-9_:])", expression):
                    output_labels |= record_labels
        text = " ".join(filter(None, [entry.get("summary"), entry.get("description")]))
        for referenced in re.findall(
                r"\{\{\s*\$labels\.([A-Za-z_][A-Za-z0-9_]*)\s*\}\}", text):
            if referenced not in output_labels:
                problems.append(
                    "alert " + name + " annotation references $labels." + referenced +
                    " but its expression produces: " +
                    (", ".join(sorted(output_labels)) or "no labels"))
    if problems:
        for problem in problems:
            bad(label + ": " + problem)
        return False
    ok(label + ": annotation placeholders match expression output labels")
    return True


def check_slo_recordings(label, recording_names, recording_exprs):
    problems = []
    for name, fragments in REQUIRED_RECORDINGS:
        if name not in recording_names:
            problems.append("missing 30-day SLO recording rule: " + name)
            continue
        expression = recording_exprs.get(name)
        if expression is None:
            continue  # structural fallback without per-rule expressions
        for fragment in fragments:
            if fragment not in expression:
                problems.append(
                    "recording rule " + name + " must keep a 30-day window and "
                    "bounded labels (" + fragment + " missing): " + expression)
    if problems:
        for problem in problems:
            bad(label + ": " + problem)
        return False
    ok(label + ": 30-day SLO recording rules are present and use the 30-day window")
    return True


def check_realtime_recordings(label, recording_names, recording_exprs):
    problems = []
    for name, fragments in REQUIRED_REALTIME_RECORDINGS.items():
        if name not in recording_names:
            problems.append("missing realtime recording rule: " + name)
            continue
        expression = recording_exprs.get(name)
        if expression is None:
            continue
        for fragment in fragments:
            if fragment not in expression:
                problems.append("realtime recording rule " + name +
                                " is missing required expression fragment: " + fragment)
    if problems:
        for problem in problems:
            bad(label + ": " + problem)
        return False
    ok(label + ": replay ratio and flush p99 recording rules match contract semantics")
    return True


def check_realtime_alerts(label, alerts):
    problems = []
    lag = alerts.get("RustchatRealtimeReplayLagHigh")
    if lag:
        if (lag.get("expr") or "").strip() != \
                "max(realtime_replay_durable_lag_events) > 1000":
            problems.append("replay lag alert must fire above 1000 durable lag events")
        if lag.get("for") != "5m":
            problems.append("replay lag alert must keep for: 5m")
        if lag.get("severity") != "warning":
            problems.append("replay lag alert must use warning severity")
    resync = alerts.get("RustchatRealtimeReplayResyncRequired")
    if resync:
        if (resync.get("expr") or "").strip() != \
                "rustchat:realtime_replay_resume_resync_ratio:ratio10m > 0.01":
            problems.append("resync alert must fire above a 1 percent replay-resume resync ratio")
        if resync.get("for") != "10m":
            problems.append("resync alert must keep for: 10m")
        if resync.get("severity") != "critical":
            problems.append("resync alert must use critical severity to page")
    flush = alerts.get("RustchatRealtimeReplayFlushP99High")
    if flush:
        if (flush.get("expr") or "").strip() != \
                "rustchat:realtime_replay_flush_duration_seconds:p99_10m > 1":
            problems.append("flush alert must fire when replay flush p99 exceeds 1 second")
        if flush.get("for") != "10m":
            problems.append("flush alert must keep for: 10m")
        if flush.get("severity") != "warning":
            problems.append("flush alert must use warning severity")
    if problems:
        for problem in problems:
            bad(label + ": " + problem)
        return False
    ok(label + ": replay lag, resync, and flush alerts match their contract thresholds, durations, and severities")
    return True


def check_slo_budget_alerts(label, alerts):
    problems = []
    for name, threshold, percent, severity in SLO_BUDGET_ALERTS:
        entry = alerts.get(name)
        if not entry:
            continue  # already reported as a missing required alert
        expression = (entry.get("expr") or "").strip()
        if SLO_BUDGET_SERIES not in expression:
            problems.append(
                "alert " + name + " must be computed from the 30-day SLI " +
                SLO_BUDGET_SERIES + ": " + (expression or "<empty expr>"))
        for marker in SHORT_WINDOW_MARKERS:
            if marker in expression:
                problems.append(
                    "alert " + name + " must not read the short window " + marker +
                    " instead of the 30-day SLI: " + expression)
        match = re.fullmatch(
            re.escape(SLO_BUDGET_SERIES) +
            r"\s*>\s*([0-9]+(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?)", expression)
        if match is None:
            problems.append(
                "alert " + name + " must be a bare comparison of " +
                SLO_BUDGET_SERIES + " with one threshold, found: " +
                (expression or "<empty expr>"))
        elif abs(float(match.group(1)) - float(threshold)) > 1e-12:
            problems.append(
                "alert " + name + " threshold drifted to " + expression +
                "; expected " + SLO_BUDGET_SERIES + " > " + threshold + " (" +
                percent + " percent of the 0.1 percent error budget)")
        duration = (entry.get("for") or "").strip()
        if duration != "1h":
            problems.append("alert " + name + " must use for: 1h, found: " +
                            (duration or "<missing>"))
        actual_severity = entry.get("severity")
        if actual_severity != severity:
            problems.append("alert " + name + " must be severity " + severity +
                            ", found: " + str(actual_severity))
        runbook = entry.get("runbook_url") or ""
        if "slo.md#2-error-budget-policy" not in runbook:
            problems.append("alert " + name + " runbook_url must point at "
                            "docs/operations/slo.md#2-error-budget-policy")
    if problems:
        for problem in problems:
            bad(label + ": " + problem)
        return False
    ok(label + ": error-budget alerts read the 30-day ratio at the pinned "
       "50/75/100 percent thresholds")
    return True


rules_doc, rules_text = load_yaml(RULES, "rules.yml")
alerts_doc, alerts_text = load_yaml(ALERTS, "alerts.yml")

rules_valid = rules_doc is not None and validate_rule_doc(rules_doc, "rules.yml", rules_text)
alerts_valid = alerts_doc is not None and validate_rule_doc(alerts_doc, "alerts.yml", alerts_text)

if rules_doc is not None and not rules_doc.get("__fallback__"):
    recording_names = set(records_from_doc(rules_doc))
    rule_exprs = exprs_from_doc(rules_doc)
else:
    recording_names = set(RECORD_LINE_RE.findall(rules_text))
    rule_exprs = exprs_from_text(rules_text)

recording_labels = {}
recording_exprs = {}
if rules_doc is not None and not rules_doc.get("__fallback__"):
    for group in rules_doc.get("groups") or []:
        if not isinstance(group, dict):
            continue
        for rule in group.get("rules") or []:
            if (isinstance(rule, dict) and isinstance(rule.get("record"), str)
                    and isinstance(rule.get("expr"), str)):
                recording_labels[rule["record"]] = expression_output_labels(rule["expr"])
                recording_exprs[rule["record"]] = rule["expr"]
else:
    record_names = RECORD_LINE_RE.findall(rules_text)
    if len(record_names) == len(rule_exprs):
        for record_name, record_expr in zip(record_names, rule_exprs):
            recording_labels[record_name] = expression_output_labels(record_expr)
            recording_exprs[record_name] = record_expr

if alerts_doc is not None and not alerts_doc.get("__fallback__"):
    alerts = alerts_from_doc(alerts_doc)
    alert_exprs = exprs_from_doc(alerts_doc)
else:
    alerts = alerts_from_text(alerts_text)
    alert_exprs = exprs_from_text(alerts_text)

# ---- metrics.rs registry and PromQL references -----------------------------

metrics_text = read(METRICS, "metrics.rs") or ""


def parse_registered_metrics(text):
    names = set()
    label_sets = {}
    for match in re.finditer(
            r"register_[a-z_]+!\s*\((.*?)\)\s*\.expect", text, re.S):
        args = match.group(1)
        name_match = re.search(r'"([A-Za-z_:][A-Za-z0-9_:]*)"', args)
        if not name_match:
            continue
        name = name_match.group(1)
        names.add(name)
        label_match = re.search(r"&\s*\[([^\]]*)\]", args)
        if label_match:
            label_sets[name] = set(
                re.findall(r'"([A-Za-z_][A-Za-z0-9_]*)"', label_match.group(1)))
        else:
            label_sets[name] = set()
    return names, label_sets


registered, registered_labels = parse_registered_metrics(metrics_text)
if registered:
    ok("metrics.rs: " + str(len(registered)) + " registered metric names found")
else:
    bad("metrics.rs: no registered metric names found")


def metric_exists(name):
    if name in recording_names or name in registered:
        return True
    for suffix in ("_bucket", "_sum", "_count"):
        if name.endswith(suffix) and name[:-len(suffix)] in registered:
            return True
    return False


def check_expr_metrics(label, expressions, allow_recording=True):
    allowed = recording_names if allow_recording else set()
    references = set()
    for expression in expressions:
        references.update(referenced_metrics(expression))
    unknown = sorted(name for name in references if not (
        name in allowed or metric_exists(name)))
    if unknown:
        for name in unknown:
            bad(label + ": references metric not defined in metrics.rs: " + name)
        return False
    ok(label + ": " + str(len(references)) + " referenced metric(s) all exist")
    return True


if rules_valid:
    check_expr_metrics("rules.yml", rule_exprs)
    check_status_selectors("rules.yml", rule_exprs)
    check_histogram_quantiles("rules.yml", rule_exprs)
    check_promql_labels("rules.yml", rule_exprs)
    check_slo_recordings("rules.yml", recording_names, recording_exprs)
    check_realtime_recordings("rules.yml", recording_names, recording_exprs)
if alerts_valid:
    check_expr_metrics("alerts.yml", alert_exprs)
    check_status_selectors("alerts.yml", alert_exprs)
    check_histogram_quantiles("alerts.yml", alert_exprs)
    check_promql_labels("alerts.yml", alert_exprs)
    check_slo_budget_alerts("alerts.yml", alerts)
    check_realtime_alerts("alerts.yml", alerts)

# ---- required alert names and metadata -------------------------------------

if alerts_valid:
    for name in REQUIRED_ALERTS:
        if name in alerts:
            ok("alerts.yml: required alert present: " + name)
        else:
            bad("alerts.yml: missing required alert: " + name)
    for name in sorted(alerts):
        entry = alerts[name]
        if not entry.get("severity"):
            bad("alerts.yml: alert " + name + " has no severity label")
        if not entry.get("for"):
            bad("alerts.yml: alert " + name + " has no for duration")
        runbook = entry.get("runbook_url") or ""
        expected_runbook = (RUNBOOK_ERROR_BUDGET if name in SLO_BUDGET_ALERT_NAMES
                            else RUNBOOK_ALERT_MAPPING)
        if "docs/operations/slo.md" not in runbook:
            bad("alerts.yml: alert " + name + " runbook_url must point at docs/operations/slo.md")
        elif not runbook.rstrip().endswith(expected_runbook):
            bad("alerts.yml: alert " + name + " runbook_url must end with the "
                "rendered anchor " + expected_runbook + " (GitHub keeps the "
                "section number), found: " + runbook)
        if not entry.get("summary"):
            bad("alerts.yml: alert " + name + " has no summary annotation")
    check_annotation_labels("alerts.yml", alerts, recording_labels)

# ---- dashboard -------------------------------------------------------------

dashboard_text = read(DASHBOARD, "dashboard")
dashboard = None
if dashboard_text is not None:
    try:
        dashboard = json.loads(dashboard_text)
    except json.JSONDecodeError as exc:
        bad("dashboard: invalid JSON: " + str(exc))
    else:
        if not isinstance(dashboard, dict):
            bad("dashboard: root must be an object")
            dashboard = None
        else:
            ok("dashboard: JSON parses")

if dashboard is not None:
    if "${DS_PROMETHEUS}" not in dashboard_text:
        bad("dashboard: missing ${DS_PROMETHEUS} datasource template variable")
    else:
        ok("dashboard: uses ${DS_PROMETHEUS} datasource template variable")

    templating = dashboard.get("templating")
    template_vars = templating.get("list") if isinstance(templating, dict) else None
    datasource_vars = [
        item for item in (template_vars or [])
        if isinstance(item, dict) and item.get("name") == "DS_PROMETHEUS"
        and item.get("type") == "datasource"
    ]
    if datasource_vars:
        ok("dashboard: DS_PROMETHEUS is a datasource template variable")
    else:
        bad("dashboard: DS_PROMETHEUS must be declared as a datasource template variable")

    uids = set(prometheus_datasource_uids(dashboard))
    if uids == {"${DS_PROMETHEUS}"}:
        ok("dashboard: every Prometheus datasource uses ${DS_PROMETHEUS}")
    else:
        bad("dashboard: hard-coded or missing Prometheus datasource UID: " + ", ".join(sorted(str(uid) for uid in uids)))

    panels = dashboard.get("panels")
    if not isinstance(panels, list) or len(panels) < 8:
        bad("dashboard: expected at least 8 panels")
    else:
        ok("dashboard: " + str(len(panels)) + " panels present")
        for panel in panels:
            if not isinstance(panel, dict):
                bad("dashboard: panel is not an object")
                continue
            datasource = panel.get("datasource")
            if not isinstance(datasource, dict) or datasource.get("uid") != "${DS_PROMETHEUS}":
                bad("dashboard: panel " + str(panel.get("title", "?")) + " missing ${DS_PROMETHEUS} datasource")

    dashboard_queries = dashboard_exprs(dashboard)
    check_expr_metrics("dashboard", dashboard_queries)
    check_status_selectors("dashboard", dashboard_queries)
    check_histogram_quantiles("dashboard", dashboard_queries)
    check_promql_labels("dashboard", dashboard_queries)

# ---- README scrape/auth/Alertmanager guidance ------------------------------

readme_text = read(README, "README") or ""
readme_lower = readme_text.lower()
readme_checks = [
    ("metrics path /api/v1/health/metrics", "/api/v1/health/metrics" in readme_text),
    ("RUSTCHAT_METRICS_TOKEN guidance", "RUSTCHAT_METRICS_TOKEN" in readme_text),
    ("${RUSTCHAT_METRICS_TOKEN} example reference", "${RUSTCHAT_METRICS_TOKEN}" in readme_text),
    ("bearer_token_file or authorization.credentials_file", (
        "bearer_token_file" in readme_text or "credentials_file" in readme_text)),
    ("404 when the token is unset", "404" in readme_text),
    ("401 when the token is wrong or missing", "401" in readme_text),
    ("Alertmanager route/receiver sample", "alertmanager" in readme_lower),
    ("rules.yml loading guidance", "rules.yml" in readme_text),
    ("alerts.yml loading guidance", "alerts.yml" in readme_text),
    ("link to docs/operations/slo.md", "docs/operations/slo.md" in readme_text),
    ("RustchatReadinessFailing gap named", "RustchatReadinessFailing" in readme_text),
    ("external probe_success fallback documented", "probe_success" in readme_text),
    ("30-day SLO recording rule group documented", "rustchat-slo-30d" in readme_text),
    ("30-day retention guidance documented", "retention" in readme_lower),
]
for description, present in readme_checks:
    if present:
        ok("README: " + description)
    else:
        bad("README: missing " + description)

# ---- SLO document ----------------------------------------------------------

slo_text = read(SLO, "slo.md") or ""
slo_lower = slo_text.lower()
replay_ratio_slo_parts = [
    "realtime_replay_resume_resync_required_total[7d]",
    "or vector(0)",
    "realtime_replay_resume_attempts_total[7d]",
    "and sum(increase(realtime_replay_resume_attempts_total[7d])) > 0",
]
slo_checks = [
    ("SLIs and targets", "target" in slo_lower and "sli" in slo_lower),
    ("error-budget policy", "error budget" in slo_lower),
    ("alert mapping table", "alert mapping" in slo_lower),
    ("known metric gaps", "known metric gaps" in slo_lower),
    ("RustchatReadinessFailing gap named", "RustchatReadinessFailing" in slo_text),
    ("runbook link", "runbook.md" in slo_text),
    ("30-day recording rules named", "rustchat:http_5xx_ratio:30d" in slo_text),
    ("30-day retention requirement", "retention" in slo_lower),
    ("error-budget alerts named", "RustchatSloErrorBudgetExhausted" in slo_text),
    ("7-day replay-resume resync ratio handles an absent numerator",
     all(part in slo_text for part in replay_ratio_slo_parts)),
]
for description, present in slo_checks:
    if present:
        ok("slo.md: " + description)
    else:
        bad("slo.md: missing " + description)

# ---- result ----------------------------------------------------------------

if failures:
    print("FAIL: " + str(len(failures)) + " observability asset check(s) failed",
          file=sys.stderr)
    sys.exit(1)

print("PASS: observability assets are valid and consistent with "
      "backend/src/telemetry/metrics.rs")
PY
