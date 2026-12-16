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

# 4. Every base-service image must use the expected repository/version and be
# pinned by @sha256 digest (no floating `latest` or unknown repository).
BASE_SERVICES=(postgres redis rustfs)
for svc in "${BASE_SERVICES[@]}"; do
  if ! has_service "${svc}"; then
    fail "missing base service '${svc}'"
    continue
  fi
  actual="$(service_image "${svc}")"
  case "${svc}" in
    postgres)
      expected_pattern='^mirror\.gcr\.io/pgvector/pgvector:pg16@sha256:[0-9a-f]{64}$'
      expected_desc='mirror.gcr.io/pgvector/pgvector:pg16@sha256:<64 hex>'
      ;;
    redis)
      expected_pattern='^public\.ecr\.aws/docker/library/redis:7-alpine@sha256:[0-9a-f]{64}$'
      expected_desc='public.ecr.aws/docker/library/redis:7-alpine@sha256:<64 hex>'
      ;;
    rustfs)
      expected_pattern='^ghcr\.io/rustfs/rustfs:[0-9A-Za-z._-]+@sha256:[0-9a-f]{64}$'
      expected_desc='ghcr.io/rustfs/rustfs:<version>@sha256:<64 hex>'
      ;;
  esac
  if [[ "${actual}" =~ ${expected_pattern} ]]     && [[ "${actual%@*}" != *:latest ]]; then
    pass "${svc} image matches ${expected_desc}"
  else
    fail "${svc} image '${actual}' must match ${expected_desc} (no floating latest)"
  fi
done

# 5. Every service needs a healthcheck and resource limits.
for svc in "${SERVICES[@]}"; do
  block="$(service_block "${svc}")"
  if grep -qE '^    healthcheck:$' <<<"${block}" \
    && grep -qE '^      test:' <<<"${block}" \
    && ! grep -qE '^      test:.*NONE' <<<"${block}"; then
    pass "${svc} declares a real healthcheck"
  else
    fail "${svc} is missing a healthcheck (or uses test: NONE)"
  fi
  cpus="$(awk '/^          cpus:/ { sub(/^          cpus:[[:space:]]*/, ""); gsub(/"/, ""); gsub(/\047/, ""); print; exit }' <<<"${block}")"
  memory="$(awk '/^          memory:/ { sub(/^          memory:[[:space:]]*/, ""); gsub(/"/, ""); gsub(/\047/, ""); print; exit }' <<<"${block}")"
  if grep -qE '^    deploy:$' <<<"${block}" \
    && grep -qE '^      resources:$' <<<"${block}" \
    && grep -qE '^        limits:$' <<<"${block}" \
    && [[ "${cpus}" =~ ^[0-9]+([.][0-9]+)?$ ]] \
    && [[ "${cpus}" != "0" && "${cpus}" != "0.0" ]] \
    && [[ "${memory}" =~ ^[0-9]+[MG]$ ]] \
    && [[ "${memory}" != "0M" && "${memory}" != "0G" ]]; then
    pass "${svc} declares positive deploy.resources.limits (${cpus} CPU, ${memory})"
  else
    fail "${svc} is missing positive deploy.resources.limits cpus/memory"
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

# 8. Every required ${VAR:?} must be documented in .env.example, and the
# security-critical variables must never acquire a default (`:-`) value.
EXPECTED_REQUIRED=(
  POSTGRES_PASSWORD
  RUSTCHAT_SITE_URL
  RUSTCHAT_CORS_ALLOWED_ORIGINS
  RUSTCHAT_JWT_SECRET
  RUSTCHAT_JWT_ISSUER
  RUSTCHAT_JWT_AUDIENCE
  RUSTCHAT_ENCRYPTION_KEY
  RUSTCHAT_S3_PUBLIC_ENDPOINT
  RUSTCHAT_S3_ACCESS_KEY
  RUSTCHAT_S3_SECRET_KEY
  RUSTCHAT_ADMIN_USER
  RUSTCHAT_ADMIN_PASSWORD
  PUSH_PROXY_AUTH_KEY
  RUSTFS_ACCESS_KEY
  RUSTFS_SECRET_KEY
)
if [[ -f "${ENV_EXAMPLE}" ]]; then
  missing_vars=""
  defaulted_secrets=""
  for var in "${EXPECTED_REQUIRED[@]}"; do
    if ! grep -qF "\${${var}:?" "${COMPOSE}"; then
      missing_vars+="${var} "
    fi
    # An empty fallback (`:-}`) is allowed: it means "optional, but never
    # defaulted to a usable value". A non-empty fallback is a default secret.
    if awk -v var="${var}" '
      index($0, "${" var ":-") {
        offset = index($0, "${" var ":-") + length(var) + 4
        if (substr($0, offset) !~ /^\}/) { found = 1 }
      }
      END { exit(found ? 0 : 1) }
    ' "${COMPOSE}"; then
      defaulted_secrets+="${var} "
    fi
    if ! grep -qE "^${var}=" "${ENV_EXAMPLE}"; then
      missing_vars+="${var}(.env) "
    fi
  done
  if [[ -z "${missing_vars}" && -z "${defaulted_secrets}" ]]; then
    pass "all required variables use \${VAR:?} and are documented in .env.example"
  else
    [[ -n "${missing_vars}" ]] && fail "required variables missing (compose or .env.example): ${missing_vars% }"
    [[ -n "${defaulted_secrets}" ]] && fail "required variables must not have defaults: ${defaulted_secrets% }"
  fi
else
  fail "cannot verify required variables without .env.example"
fi

# 9. Optional operational variables must reach the container through an
# empty-default passthrough, never a baked literal and never a required
# ${VAR:?} (an unconfigured deployment must still start). A value in `.env`
# that the service does not forward silently never arrives, which turns the
# token-gated endpoints into permanent 404s.
EXPECTED_OPTIONAL_PASSTHROUGH=(
  RUSTCHAT_METRICS_TOKEN
)
backend_block="$(service_block backend)"
optional_failures=""
for var in "${EXPECTED_OPTIONAL_PASSTHROUGH[@]}"; do
  if ! grep -qF -- "- ${var}=\${${var}:-}" <<<"${backend_block}"; then
    optional_failures+="${var} "
  fi
done
if [[ -z "${optional_failures}" ]]; then
  pass "optional operational variables are forwarded with empty defaults (${EXPECTED_OPTIONAL_PASSTHROUGH[*]})"
else
  fail "backend does not forward optional variables as \${VAR:-}: ${optional_failures% }"
fi

echo ""
echo "compose-hardening: ${PASS} passed, ${FAIL} failed"
[[ "${FAIL}" -eq 0 ]]
