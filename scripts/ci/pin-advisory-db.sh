#!/usr/bin/env bash
set -euo pipefail

# Materialise a pinned RustSec advisory database and redirect cargo's hard-coded
# GitHub URLs at it.
#
# Why: cargo audit / cargo deny fetch https://github.com/RustSec/advisory-db on
# every run. A newly published (or yanked) advisory then turns a required
# security gate red on every open PR with zero code change. PR/push CI instead
# pins the database to the commit recorded in .github/advisory-db.lock so the
# gate only reflects code changes. Live-database drift is reported by the
# scheduled .github/workflows/advisory-refresh.yml job.
#
# Mechanics: cargo-deny shells out to git and always fetches from its configured
# URL, so we register git `url.<base>.insteadOf` rewrites pointing that URL at a
# local checkout. Matching is CASE-SENSITIVE and cargo-deny uses
# `https://github.com/RustSec/advisory-db` (capital R/S) while other tooling
# uses the lower-case form, so both rules are required.
#
# NOTE: this writes to the runner's global git config (~/.gitconfig) via
# `git config --global`. That is intentional and scoped to the CI job/host; the
# runbook in docs/development/advisory-refresh.md shows how to remove the rules
# again for local use.
#
# Usage: pin-advisory-db.sh [<lockfile>] [<dest>]
#   <lockfile>  file containing exactly one 40-hex commit SHA
#               (default: <repo>/.github/advisory-db.lock)
#   <dest>      directory to materialise the checkout into
#               (default: $RUNNER_TEMP/rustsec-advisory-db, else a mktemp dir)
#
# Prints the resolved database directory on stdout.

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
REPO_ROOT="$(cd -- "$SCRIPT_DIR/../.." && pwd -P)"

LOCKFILE="${1:-$REPO_ROOT/.github/advisory-db.lock}"

if [ ! -f "$LOCKFILE" ]; then
  echo "error: lock file not found: $LOCKFILE" >&2
  exit 1
fi

SHA="$(tr -d '[:space:]' <"$LOCKFILE")"
if [[ ! "$SHA" =~ ^[0-9a-f]{40}$ ]]; then
  echo "error: $LOCKFILE must contain exactly one 40-hex commit SHA (got: '$SHA')" >&2
  exit 1
fi

if [ "$#" -ge 2 ]; then
  DEST="$2"
elif [ -n "${RUNNER_TEMP:-}" ]; then
  DEST="$RUNNER_TEMP/rustsec-advisory-db"
else
  DEST="$(mktemp -d "${TMPDIR:-/tmp}/rustsec-advisory-db.XXXXXX")"
fi

mkdir -p "$(dirname -- "$DEST")"

# Remove any RustSec rewrites left by an earlier run of this script (or an
# aborted local experiment). A stale rewrite whose base is a deleted directory
# would redirect this fetch at an empty repo and fail with "not our ref".
while IFS= read -r key; do
  git config --global --unset-all "$key" >/dev/null 2>&1 || true
done < <(git config --global --get-regexp '^url\..*\.insteadof$' 2>/dev/null \
  | awk '$2 == "https://github.com/RustSec/advisory-db" || $2 == "https://github.com/rustsec/advisory-db" {print $1}')

rm -rf "$DEST"
git init -q "$DEST"
git -C "$DEST" remote add origin https://github.com/rustsec/advisory-db
# Fetch only the pinned commit: ~12 MB instead of the full history.
git -C "$DEST" fetch -q --depth 1 origin "$SHA"
git -C "$DEST" checkout -q -B main FETCH_HEAD

RESOLVED="$(git -C "$DEST" rev-parse HEAD)"
if [ "$RESOLVED" != "$SHA" ]; then
  echo "error: pinned checkout mismatch: expected $SHA, got $RESOLVED" >&2
  exit 1
fi
if [ ! -d "$DEST/crates" ]; then
  echo "error: $DEST does not look like the RustSec advisory database (no crates/)" >&2
  exit 1
fi

# Both spellings are needed; see the header. Both values share one config key,
# so clear the key first and add each value: --replace-all would keep only the
# last one, and plain `set` errors once the key has multiple values.
CONFIG_KEY="url.file://$DEST.insteadOf"
git config --global --unset-all "$CONFIG_KEY" >/dev/null 2>&1 || true
git config --global --add "$CONFIG_KEY" "https://github.com/RustSec/advisory-db"
git config --global --add "$CONFIG_KEY" "https://github.com/rustsec/advisory-db"

REWRITES="$(git config --global --get-all "$CONFIG_KEY" | wc -l)"
if [ "$REWRITES" -ne 2 ]; then
  echo "error: expected 2 insteadOf rewrites for $CONFIG_KEY, found $REWRITES" >&2
  exit 1
fi

echo "$DEST"
