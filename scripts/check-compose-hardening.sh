#!/usr/bin/env bash
# Static production-Compose hardening checker.
#
# No Docker daemon, network, or YAML parser is required: it inspects the
# repository files directly with awk/grep so it can run in any CI job and in
# isolated fixtures. Point COMPOSE_HARDENING_ROOT at a directory that contains
# docker-compose.prod.yml, .env.example, and VERSION to test mutations.
#
# Deliberate exception: variables that prod Compose supplies with a `:-`
# default (for example RUSTCHAT_IMAGE_PREFIX, RUSTCHAT_VERSION, RUSTCHAT_S3_BUCKET,
# and the FIREBASE_/APNS_ host paths) are not required in .env.example. Only the
# fail-closed `${VAR:?...}` form must be documented there.
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="${COMPOSE_HARDENING_ROOT:-$(cd "${SCRIPT_DIR}/.." && pwd)}"
COMPOSE="${ROOT}/docker-compose.prod.yml"
ENV_EXAMPLE="${ROOT}/.env.example"
VERSION_FILE="${ROOT}/VERSION"

PASS=0
FAIL=0

pass() { echo "PASS: $1"; PASS=$((PASS + 1)); }
fail() { echo "FAIL: $1" >&2; FAIL=$((FAIL + 1)); }

if [[ ! -f "${COMPOSE}" ]]; then
  fail "missing ${COMPOSE}"
  echo "compose-hardening: ${PASS} passed, ${FAIL} failed"
  exit 1
fi
if [[ ! -f "${ENV_EXAMPLE}" ]]; then
  fail "missing ${ENV_EXAMPLE}"
fi
if [[ ! -f "${VERSION_FILE}" ]]; then
  fail "missing ${VERSION_FILE}"
fi

VERSION="$(tr -d '[:space:]' <"${VERSION_FILE}" 2>/dev/null || true)"

has_service() {
  local candidate
  for candidate in "${SERVICES[@]}"; do
    [[ "${candidate}" == "$1" ]] && return 0
  done
  return 1
}

# Print the lines belonging to one service under `services:`.
service_block() {
  local svc="$1"
  awk -v svc="${svc}" '
    /^services:[[:space:]]*$/ { in_services = 1; next }
    in_services && /^[^[:space:]]/ { in_services = 0 }
    in_services && /^  [A-Za-z0-9_.-]+:[[:space:]]*$/ {
      name = $1
      sub(/:$/, "", name)
      current = name
      next
    }
    in_services && current == svc { print }
  ' "${COMPOSE}"
}

# List service names declared directly under `services:`.
service_names() {
  awk '
    /^services:[[:space:]]*$/ { in_services = 1; next }
    in_services && /^[^[:space:]]/ { in_services = 0 }
    in_services && /^  [A-Za-z0-9_.-]+:[[:space:]]*$/ {
      name = $1
      sub(/:$/, "", name)
      print name
    }
  ' "${COMPOSE}"
}

# First `image:` value in a service block.
service_image() {
  service_block "$1" | awk '/^    image:[[:space:]]*/ { sub(/^    image:[[:space:]]*/, ""); print; exit }'
}

expected_app_image() {
  # shellcheck disable=SC2016 # Literal Compose placeholders.
  printf '%s\n' "\${RUSTCHAT_IMAGE_PREFIX:-ghcr.io/kubedoio/rustchat}-$1:\${RUSTCHAT_VERSION:-${VERSION}}"
}

mapfile -t SERVICES < <(service_names)
if [[ "${#SERVICES[@]}" -eq 0 ]]; then
  fail "no services found in ${COMPOSE}"
fi

# 1. No service may build locally.
build_hits="$(for svc in "${SERVICES[@]}"; do
  if grep -qE '^[[:space:]]+build:' <<<"$(service_block "${svc}")"; then
    echo "${svc}"
  fi
done)"
if [[ -z "${build_hits}" ]]; then
  pass "no service declares a build: block"
else
  fail "services still declare build: blocks: ${build_hits//$'\n'/, }"
fi

# 2. Application images must use the shared published-image shape.
APP_SERVICES=(backend frontend push-proxy)
for svc in "${APP_SERVICES[@]}"; do
  if ! has_service "${svc}"; then
    fail "missing application service '${svc}'"
    continue
  fi
  actual="$(service_image "${svc}")"
  expected="$(expected_app_image "${svc}")"
  if [[ "${actual}" == "${expected}" ]]; then
    pass "${svc} uses the published image ${expected}"
  else
    fail "${svc} image is '${actual}', expected '${expected}'"
  fi
done

# 3. The RUSTCHAT_VERSION default must track the repository VERSION file.
DEFAULT_VERSIONS="$(
  grep -oE '\$\{RUSTCHAT_VERSION:-[^}]+\}' "${COMPOSE}" 2>/dev/null \
    | sed -E 's/^\$\{RUSTCHAT_VERSION:-([^}]+)\}$/\1/' \
    | sort -u
)"
if [[ -z "${DEFAULT_VERSIONS}" ]]; then
  fail "no \${RUSTCHAT_VERSION:-<version>} default found in ${COMPOSE}"
elif [[ "${DEFAULT_VERSIONS}" == "${VERSION}" ]]; then
  pass "RUSTCHAT_VERSION default (${VERSION}) matches VERSION"
else
  fail "RUSTCHAT_VERSION default (${DEFAULT_VERSIONS//$'\n'/, }) does not match VERSION (${VERSION})"
fi

# 4. Every base-service image must be pinned by version tag and @sha256 digest.
BASE_SERVICES=(postgres redis rustfs)
for svc in "${BASE_SERVICES[@]}"; do
  if ! has_service "${svc}"; then
    fail "missing base service '${svc}'"
    continue
  fi
  actual="$(service_image "${svc}")"
  tag_part="${actual%@*}"
  if [[ "${tag_part}" == */* ]]; then
    tag_name="${tag_part##*/}"
  else
    tag_name="${tag_part}"
  fi
  if [[ "${actual}" =~ @sha256:[0-9a-f]{64}$ ]] && [[ "${tag_name}" == *:* ]]; then
    pass "${svc} image is pinned by tag and digest"
  else
    fail "${svc} image '${actual}' must include a version tag and @sha256:<64 hex>"
  fi
done

# 5. Every service needs a healthcheck and resource limits.
for svc in "${SERVICES[@]}"; do
  block="$(service_block "${svc}")"
  if grep -qE '^    healthcheck:$' <<<"${block}"; then
    pass "${svc} declares a healthcheck"
  else
    fail "${svc} is missing a healthcheck"
  fi
  if grep -qE '^    deploy:$' <<<"${block}" \
    && grep -qE '^      resources:$' <<<"${block}" \
    && grep -qE '^        limits:$' <<<"${block}" \
    && grep -qE '^          cpus:' <<<"${block}" \
    && grep -qE '^          memory:' <<<"${block}"; then
    pass "${svc} declares deploy.resources.limits (cpus + memory)"
  else
    fail "${svc} is missing deploy.resources.limits cpus/memory"
  fi
done

# 6. Internal data services must not publish host ports.
for svc in "${BASE_SERVICES[@]}"; do
  if has_service "${svc}" \
    && grep -qE '^    ports:' <<<"$(service_block "${svc}")"; then
    fail "${svc} publishes a host port; internal data services must stay private"
  else
    pass "${svc} publishes no host port"
  fi
done

# 7. Keep the push sidecar behind the `push` profile.
if has_service "push-proxy"; then
  block="$(service_block push-proxy)"
  if grep -qE '^    profiles:$' <<<"${block}" \
    && grep -qxE '      - push' <<<"${block}"; then
    pass "push-proxy remains behind the 'push' profile"
  else
    fail "push-proxy is not enabled by the 'push' profile"
  fi
fi

# 8. Every required ${VAR:?} must be documented in .env.example.
if [[ -f "${ENV_EXAMPLE}" ]]; then
  missing_vars=""
  while IFS= read -r var; do
    [[ -z "${var}" ]] && continue
    if ! grep -qE "^${var}=" "${ENV_EXAMPLE}"; then
      missing_vars+="${var} "
    fi
  done < <(
    grep -oE '\$\{[A-Z0-9_]+:\?' "${COMPOSE}" 2>/dev/null \
      | sed -E 's/^\$\{([A-Z0-9_]+):\?/\1/' \
      | sort -u
  )
  if [[ -z "${missing_vars}" ]]; then
    pass "every required \${VAR:?} is documented in .env.example"
  else
    fail "required variables missing from .env.example: ${missing_vars% }"
  fi
else
  fail "cannot verify required variables without .env.example"
fi

echo ""
echo "compose-hardening: ${PASS} passed, ${FAIL} failed"
[[ "${FAIL}" -eq 0 ]]
