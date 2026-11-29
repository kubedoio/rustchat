#!/usr/bin/env bash

# Markdown backticks inside single-quoted printf format strings are literal
# text, not command substitution; SC2016 misfires on them.
# shellcheck disable=SC2016
set -euo pipefail

# Report RustSec advisory drift against the LIVE advisory database.
#
# Used by the scheduled .github/workflows/advisory-refresh.yml job. PR/push CI
# runs against a pinned database (scripts/ci/pin-advisory-db.sh) so it only
# reflects code changes; this helper is what notices when upstream publishes a
# new advisory or yanks a release.
#
# Prints a markdown report on stdout. Exit codes:
#   0  both workspaces are clean against the live database
#   1  drift detected (any cargo audit / cargo deny check failed)
#   2  usage / internal error
#
# It never creates issues; the workflow does that from this report.
#
# Usage: advisory-refresh-report.sh [<workspace-relative-to-repo-root> ...]
#   Default workspaces: backend push-proxy

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
REPO_ROOT="$(cd -- "$SCRIPT_DIR/../.." && pwd -P)"

if [ "$#" -gt 0 ]; then
  WORKSPACES=("$@")
else
  WORKSPACES=(backend push-proxy)
fi

SCRATCH="$(mktemp -d "${TMPDIR:-/tmp}/advisory-refresh.XXXXXX")"
trap 'rm -rf "$SCRATCH"' EXIT

DRIFT=0

printf '# RustSec advisory drift report\n\n'
printf -- '- Generated: `%s`\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
printf -- '- Database: **live** `https://github.com/rustsec/advisory-db` (unpinned)\n'
printf -- '- Workspaces: %s\n\n' "${WORKSPACES[*]}"

for ws in "${WORKSPACES[@]}"; do
  dir="$REPO_ROOT/$ws"
  safe_ws="${ws//\//_}"

  if [ ! -d "$dir" ]; then
    printf '### `%s` — workspace not found\n\n' "$ws"
    printf '> expected a directory at `%s`; nothing was checked.\n\n' "$dir"
    echo "advisory-refresh-report: missing workspace: $dir" >&2
    DRIFT=1
    continue
  fi
  if [ ! -f "$dir/Cargo.lock" ]; then
    printf '### `%s` — `Cargo.lock` not found\n\n' "$ws"
    printf '> expected `%s`; nothing was checked.\n\n' "$dir/Cargo.lock"
    echo "advisory-refresh-report: missing Cargo.lock: $dir/Cargo.lock" >&2
    DRIFT=1
    continue
  fi

  for tool in audit deny; do
    if [ "$tool" = "audit" ]; then
      label="cargo audit"
      cmd=(cargo audit)
    else
      label="cargo deny check"
      cmd=(cargo deny check)
    fi

    out="$SCRATCH/${safe_ws}-${tool}.out"
    # set +e: we need the real exit status, not an early trap exit.
    set +e
    ( cd "$dir" && "${cmd[@]}" ) >"$out" 2>&1
    status=$?
    set -e

    if [ "$status" -eq 0 ]; then
      printf '### `%s` — `%s` — clean\n\n' "$ws" "$label"
      continue
    fi

    DRIFT=1
    echo "advisory-refresh-report: $ws: $label failed (exit $status)" >&2
    printf '### `%s` — `%s` — **FAILED** (exit %s)\n\n' "$ws" "$label" "$status"

    ids="$(grep -oE 'RUSTSEC-[0-9]{4}-[0-9]{4}' "$out" | sort -u || true)"
    if [ -n "$ids" ]; then
      printf 'Advisory IDs: %s\n\n' "$(echo "$ids" | tr '\n' ' ' | sed 's/ *$//')"
    fi

    crates="$(grep -E '^[[:space:]]*(Crate|Version|Title|ID):' "$out" \
      | sed 's/^[[:space:]]*//' | sort -u | head -n 40 || true)"
    if [ -n "$crates" ]; then
      printf 'Affected crates / versions:\n\n'
      printf '%s\n' "$crates" | sed 's/^/    /'
      printf '\n'
    fi

    printf 'Output (trimmed):\n\n'
    if [ "$(wc -l <"$out")" -gt 200 ]; then
      printf '> truncated to the last 200 lines of %s\n\n' "$(wc -l <"$out")"
    fi
    tail -n 200 "$out" | sed 's/^/    /'
    printf '\n'
  done
done

if [ "$DRIFT" -eq 0 ]; then
  printf '**Result:** clean against the live advisory database.\n'
  exit 0
fi

printf '**Result:** drift detected — see `docs/development/advisory-refresh.md`.\n'
exit 1
