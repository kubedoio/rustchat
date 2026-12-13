#!/bin/bash

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

cd "${PROJECT_ROOT}"

if [ -z "${1:-}" ]; then
  echo "Usage: ./scripts/bump-version.sh <new_version>"
  exit 1
fi

NEW_VERSION=$1
# Remove 'v' prefix if present
NEW_VERSION=${NEW_VERSION#v}

# Validate before writing anything. This also prevents sed-special characters
# such as '&' or '/' from corrupting the manifests. Build metadata (`+...`) is
# rejected because container registries do not accept it in image tags.
if ! [[ "${NEW_VERSION}" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
  printf "ERROR: '%q' is not a valid release version\n" "${NEW_VERSION}" >&2
  exit 1
fi

for required in \
  VERSION \
  docker-compose.prod.yml \
  backend/Cargo.toml \
  backend/Cargo.lock \
  frontend/package.json \
  frontend/package-lock.json \
  push-proxy/Cargo.toml \
  push-proxy/Cargo.lock; do
  if [ ! -f "${required}" ]; then
    echo "ERROR: missing ${required}; run this script from a complete RustChat checkout" >&2
    exit 1
  fi
done

echo "Bumping version to ${NEW_VERSION}..."

# Preflight: the production Compose default must be updatable before any file is
# rewritten, so a failure cannot leave a half-bumped tree.
# shellcheck disable=SC2016 # the ${...} is a literal Compose expression
if ! grep -qF '${RUSTCHAT_VERSION:-' docker-compose.prod.yml; then
  echo "ERROR: docker-compose.prod.yml has no RUSTCHAT_VERSION default to update" >&2
  exit 1
fi

# Update VERSION file (the release workflow compares it to the tag).
printf '%s\n' "${NEW_VERSION}" > VERSION
echo "Updated VERSION"

# Update the published-image default in the production Compose file. The
# compose-hardening checker fails when this drifts from VERSION, so it must
# move in the same bump.
# shellcheck disable=SC2016 # the ${...} is a literal Compose expression
sed -i.bak -E 's/\$\{RUSTCHAT_VERSION:-[^}]+\}/${RUSTCHAT_VERSION:-'"${NEW_VERSION}"'}/' docker-compose.prod.yml
rm -f docker-compose.prod.yml.bak
echo "Updated docker-compose.prod.yml RUSTCHAT_VERSION default"

# Update Backend (Cargo.toml)
sed -i.bak "s/^version = \".*\"/version = \"${NEW_VERSION}\"/" backend/Cargo.toml
rm -f backend/Cargo.toml.bak
echo "Updated backend/Cargo.toml"

# Update Frontend (package.json)
sed -i.bak "s/\"version\": \".*\"/\"version\": \"${NEW_VERSION}\"/" frontend/package.json
rm -f frontend/package.json.bak
echo "Updated frontend/package.json"

# Update Push Proxy (Cargo.toml)
sed -i.bak "s/^version = \".*\"/version = \"${NEW_VERSION}\"/" push-proxy/Cargo.toml
rm -f push-proxy/Cargo.toml.bak
echo "Updated push-proxy/Cargo.toml"

# Keep lockfiles in sync. The backend and push-proxy images build with
# `cargo build --locked`, so a stale lockfile fails the release image build.
# `--workspace` updates only the workspace members, leaving external pins alone.
(cd backend && cargo update --workspace)
echo "Updated backend/Cargo.lock"
(cd push-proxy && cargo update --workspace)
echo "Updated push-proxy/Cargo.lock"
(cd frontend && npm install --package-lock-only --ignore-scripts >/dev/null)
echo "Updated frontend/package-lock.json"

echo "Successfully bumped version to ${NEW_VERSION}"
echo "Review the changes, then commit with -s and tag with: git tag -s v${NEW_VERSION}"
