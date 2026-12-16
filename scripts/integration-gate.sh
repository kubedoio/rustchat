#!/usr/bin/env bash
set -euo pipefail

# Decide whether the stable `Backend Integration Tests` merge context passes.
#
# The heavy suite is path-filtered, but the required status check is not: a
# skipped suite is acceptable only when the suite was genuinely not required
# (a pull request whose change detection succeeded and found no backend/compose
# changes). Everything else fails closed.
#
# Usage:
#   integration-gate.sh --result <suite result> --required <true|false> \
#     [--detect-result <result>] [--event <event>]
#
# Bash 3.2 compatible; no associative arrays.

usage() {
  cat <<'EOF'
Usage: integration-gate.sh --result <result> --required <true|false> [--detect-result <result>] [--event <event>]

  --result         Backend Integration Suite job result (required)
  --required       Whether the suite is required (true|false, required)
  --detect-result  Detect Changes job result (optional)
  --event          GitHub event name (optional: pull_request, push, schedule,
                   workflow_dispatch, merge_group)

Exit 0 only when the suite succeeded, or was skipped while not required.
Missing/unknown input fails.
EOF
}

die() {
  echo "FAIL: $*" >&2
  exit 1
}

pass() {
  echo "PASS: $*"
  exit 0
}

result=""
required=""
detect_result=""
event=""

while [[ "$#" -gt 0 ]]; do
  case "$1" in
    --result)
      [[ "$#" -ge 2 ]] || die "--result requires a value"
      result="$2"
      shift 2
      ;;
    --required)
      [[ "$#" -ge 2 ]] || die "--required requires a value"
      required="$2"
      shift 2
      ;;
    --detect-result)
      [[ "$#" -ge 2 ]] || die "--detect-result requires a value"
      detect_result="$2"
      shift 2
      ;;
    --event)
      [[ "$#" -ge 2 ]] || die "--event requires a value"
      event="$2"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      die "unknown argument: $1"
      ;;
  esac
done

case "${result}" in
  success|failure|cancelled|skipped|timed_out|startup_failure) ;;
  "") die "suite result is missing (--result)" ;;
  *) die "unknown suite result '${result}'" ;;
esac

case "${required}" in
  true|false) ;;
  "") die "required flag is missing (--required true|false)" ;;
  *) die "invalid --required value '${required}' (expected true|false)" ;;
esac

if [[ -n "${detect_result}" ]]; then
  case "${detect_result}" in
    success|failure|cancelled|skipped|timed_out|startup_failure) ;;
    *) die "unknown detect-changes result '${detect_result}'" ;;
  esac
fi

if [[ -n "${event}" ]]; then
  case "${event}" in
    pull_request|push|schedule|workflow_dispatch|merge_group) ;;
    *) die "unknown event '${event}'" ;;
  esac
fi

# Fail closed independently of the caller's `required` computation:
# - every non-PR event always needs the suite;
# - a PR whose change detection did not succeed needs the suite.
effective_required="${required}"
if [[ -n "${event}" && "${event}" != "pull_request" ]]; then
  effective_required="true"
fi
if [[ "${event}" == "pull_request" && -n "${detect_result}" && "${detect_result}" != "success" ]]; then
  effective_required="true"
fi

diagnosis="result=${result} required=${effective_required}"
[[ -n "${event}" ]] && diagnosis="${diagnosis} event=${event}"
[[ -n "${detect_result}" ]] && diagnosis="${diagnosis} detect=${detect_result}"

case "${result}" in
  success)
    pass "backend integration suite succeeded (${diagnosis})"
    ;;
  skipped)
    if [[ "${effective_required}" == "true" ]]; then
      die "backend integration suite was skipped but is required (${diagnosis})"
    fi
    pass "backend integration suite was skipped and is not required (${diagnosis})"
    ;;
  *)
    die "backend integration suite did not succeed: ${result} (${diagnosis})"
    ;;
esac
