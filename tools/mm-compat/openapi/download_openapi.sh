#!/usr/bin/env bash
# download_openapi.sh - Download and validate the canonical MM OpenAPI spec.
#
# The spec is downloaded at CI runtime, so it is not hermetic. To make an
# upstream change an explicit review event, the SHA256 is pinned to a reviewed
# copy. If upstream intentionally changes the spec:
#
#   1. Download the new file with the curl command below.
#   2. Review the path/schema diff (especially removed or renamed paths).
#   3. Update EXPECTED_SHA256 and rerun extract_paths.py, merge_and_diff.py
#      and check_route_drift.py.
#   4. Remove only allowlist entries that the reviewed baseline made stale.
#
# Never update the pin just to make CI green without reviewing the spec diff.
# A hash mismatch is a gate failure, not a transient download problem.
set -euo pipefail

DIR="$( cd "$( dirname "${BASH_SOURCE[0]}" )" && pwd )"
SPEC_URL="https://developers.mattermost.com/mattermost-openapi-v4.yaml"
OUTPUT="$DIR/mattermost-openapi-v4.yaml"
EXPECTED_SHA256="b9bd588bc94730360d4389ce779c99a660a62089e65261482478a190e2f9030a"
MIN_PATHS=400

TMP="$(mktemp "${OUTPUT}.XXXXXX")"
trap 'rm -f "${TMP}"' EXIT

echo "Downloading Mattermost v4 OpenAPI spec..."
if ! curl --fail --show-error --silent --location \
  --retry 3 --retry-delay 2 --max-time 60 --connect-timeout 10 \
  "$SPEC_URL" -o "$TMP"; then
  echo "error: failed to download ${SPEC_URL}" >&2
  exit 1
fi

if [[ ! -s "$TMP" ]]; then
  echo "error: downloaded OpenAPI spec is empty" >&2
  exit 1
fi

if command -v sha256sum >/dev/null 2>&1; then
  ACTUAL_SHA256="$(sha256sum "$TMP" | awk '{print $1}')"
elif command -v shasum >/dev/null 2>&1; then
  ACTUAL_SHA256="$(shasum -a 256 "$TMP" | awk '{print $1}')"
else
  echo "error: sha256sum or shasum is required to verify the OpenAPI spec" >&2
  exit 1
fi

if [[ "$ACTUAL_SHA256" != "$EXPECTED_SHA256" ]]; then
  cat >&2 <<EOF
error: OpenAPI spec SHA256 mismatch
  expected: ${EXPECTED_SHA256}
  actual:   ${ACTUAL_SHA256}

The upstream spec changed. Review the new YAML, update EXPECTED_SHA256 in
tools/mm-compat/openapi/download_openapi.sh, then regenerate the compatibility
output and reconcile only the allowlist entries the reviewed baseline made
stale. Do not bypass or edit the pin without that review.
EOF
  exit 1
fi

python3 - "$TMP" "$MIN_PATHS" <<'PY'
import sys

try:
    import yaml
except ImportError:
    sys.exit(
        "error: PyYAML is required to validate the OpenAPI spec; "
        "install tools/mm-compat/requirements.txt"
    )

path = sys.argv[1]
min_paths = int(sys.argv[2])
try:
    with open(path, encoding="utf-8") as handle:
        data = yaml.safe_load(handle)
except Exception as exc:  # noqa: BLE001 - report any parser failure clearly
    sys.exit(f"error: downloaded OpenAPI spec is not valid YAML: {exc}")

if not isinstance(data, dict):
    sys.exit("error: OpenAPI spec top-level YAML must be a mapping")
paths = data.get("paths")
if not isinstance(paths, dict) or not paths:
    sys.exit("error: OpenAPI spec has no non-empty paths mapping")
if len(paths) <= min_paths:
    sys.exit(
        f"error: OpenAPI spec has only {len(paths)} paths; "
        f"expected more than {min_paths}"
    )

print(f"OpenAPI spec OK: {len(paths)} paths, SHA256 verified")
PY

mv "$TMP" "$OUTPUT"
trap - EXIT
echo "Successfully downloaded and validated $OUTPUT"
