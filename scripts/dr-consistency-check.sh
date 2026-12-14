#!/usr/bin/env bash
set -euo pipefail

# Object-storage disaster-recovery drill (E5-T5a, D9).
#
# The declared RPO (24h) is only true when the daily job dumps the database
# AND mirrors the object bucket. This drill proves the second half against a
# real S3 endpoint:
#
#   1. create a scratch, migration-complete database and seed a user plus two
#      deterministic files rows (key, size, sha256);
#   2. upload the matching objects and mirror the drill prefix to a backup
#      location (a local directory, or a second S3 alias);
#   3. delete the primary source object and corrupt the second source copy;
#   4. restore the drill prefix from the backup;
#   5. verify every restored object's size and sha256, then verify that the
#      database files rows describe exactly those bytes.
#
# Every mismatch fails closed: missing object, corrupt backup, empty backup,
# checksum drift, a mismatched files row, or an unreachable endpoint.
#
# Usage:
#   scripts/dr-consistency-check.sh [--dry-run] [--help]
#
# Environment:
#   RUSTCHAT_S3_ENDPOINT / RUSTCHAT_S3_BUCKET /
#   RUSTCHAT_S3_ACCESS_KEY / RUSTCHAT_S3_SECRET_KEY
#                          Source object storage (all required).
#   RUSTCHAT_MC_BIN        existing mc binary instead of the pinned download.
#   RUSTCHAT_DR_BACKUP_DIR local backup directory (default: a temp dir).
#   RUSTCHAT_DR_BACKUP_ENDPOINT / _ACCESS_KEY / _SECRET_KEY / _BUCKET
#                          second-alias backup store. Mutually exclusive with
#                          RUSTCHAT_DR_BACKUP_DIR.
#   PGHOST / PGPORT / PGUSER / PGPASSWORD
#                          Postgres connection for the scratch database.
#   MIGRATIONS_DIR         migrations directory (default: backend/migrations)
#
# Safety: never touches DATABASE_URL or an existing database. One scratch
# database and one drill object prefix are created and removed; the backup
# lives in a mktemp directory unless an alias/backup dir is configured.

DRY_RUN=false
usage() {
  cat <<'EOF'
Usage: scripts/dr-consistency-check.sh [--dry-run]

  --dry-run  validate configuration and print the plan; contact nothing.
  --help     show this help.

Required: RUSTCHAT_S3_ENDPOINT, RUSTCHAT_S3_BUCKET, RUSTCHAT_S3_ACCESS_KEY,
RUSTCHAT_S3_SECRET_KEY. Optional: RUSTCHAT_MC_BIN, RUSTCHAT_DR_BACKUP_DIR,
RUSTCHAT_DR_BACKUP_ENDPOINT/_ACCESS_KEY/_SECRET_KEY/_BUCKET, PGHOST/PGPORT/
PGUSER/PGPASSWORD, MIGRATIONS_DIR.
EOF
}
while (($#)); do
  case "$1" in
    --dry-run) DRY_RUN=true ;;
    -h | --help)
      usage
      exit 0
      ;;
    *)
      echo "dr-consistency-check: unknown argument: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
  shift
done

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
MIGRATIONS_DIR="${MIGRATIONS_DIR:-${REPO_ROOT}/backend/migrations}"
if [[ "${MIGRATIONS_DIR}" != /* ]]; then
  MIGRATIONS_DIR="${REPO_ROOT}/${MIGRATIONS_DIR}"
fi

STAMP="$$"
WORK_DIR="$(mktemp -d)"
SRC_DB="rc_dr_src_${STAMP}"
PREFIX="dr-drill/${STAMP}"

PGHOST="${PGHOST:-localhost}"
PGPORT="${PGPORT:-5432}"
PGUSER="${PGUSER:-postgres}"
export PGHOST PGPORT PGUSER
if [[ -n "${PGPASSWORD:-}" ]]; then export PGPASSWORD; fi
PSQL=(psql -v ON_ERROR_STOP=1 -q)

PASSED=0
DB_CREATED=false
fail() {
  echo "dr-consistency-check: FAIL: $*" >&2
  echo "dr-consistency-check: SUMMARY: ${PASSED} checks passed, 1 failed" >&2
  exit 1
}
note() { echo "dr-consistency-check: $*"; }
pass() {
  echo "dr-consistency-check: PASS: $*"
  PASSED=$((PASSED + 1))
}

cleanup() {
  local status=$?
  if [[ -n "${MC_BIN:-}" && -n "${S3_BUCKET:-}" ]]; then
    "${MC_BIN}" --config-dir "${WORK_DIR}/mc-config" rm --recursive --force \
      "drill/${S3_BUCKET}/${PREFIX}" >/dev/null 2>&1 || true
    if [[ "${BACKUP_MODE:-local}" == "alias" && -n "${BACKUP_TARGET:-}" ]]; then
      "${MC_BIN}" --config-dir "${WORK_DIR}/mc-config" rm --recursive --force \
        "${BACKUP_TARGET}" >/dev/null 2>&1 || true
    fi
  fi
  if [[ "${DB_CREATED}" == "true" ]]; then
    "${PSQL[@]}" postgres -c "DROP DATABASE IF EXISTS \"${SRC_DB}\";" >/dev/null 2>&1 || true
  fi
  rm -rf "${WORK_DIR}"
  return "${status}"
}
trap cleanup EXIT

require_env() {
  local name="$1"
  [[ -n "${!name:-}" ]] || fail "missing required environment variable: ${name}"
}

# ---------------------------------------------------------------------------
# Pinned object-storage client. Kept inline (rather than a shared helper) so
# both drill scripts stay self-contained; see backup-restore-check.sh for the
# rationale. The minio/mc project is archived, so the last community release
# asset is pinned by sha256 here.
# ---------------------------------------------------------------------------
MC_RELEASE="RELEASE.2025-08-13T08-35-41Z"
MC_DOWNLOAD_BASE="https://github.com/minio/mc/releases/download/${MC_RELEASE}"
MC_SHA256_AMD64="01f866e9c5f9b87c2b09116fa5d7c06695b106242d829a8bb32990c00312e891"
MC_SHA256_ARM64="14c8c9616cfce4636add161304353244e8de383b2e2752c0e9dad01d4c27c12c"

download_file() {
  local url="$1" dest="$2"
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL --retry 3 --retry-delay 2 -o "${dest}" "${url}"
  elif command -v wget >/dev/null 2>&1; then
    wget -q -O "${dest}" "${url}"
  elif [[ "$(id -u)" -eq 0 ]] && command -v apt-get >/dev/null 2>&1; then
    note "installing curl in the client container (no downloader on PATH)"
    apt-get update -qq >/dev/null
    apt-get install -y -qq --no-install-recommends curl ca-certificates >/dev/null
    curl -fsSL --retry 3 --retry-delay 2 -o "${dest}" "${url}"
  else
    fail "cannot download pinned mc: neither curl nor wget is available (set RUSTCHAT_MC_BIN)"
  fi
}

install_mc() {
  if [[ -n "${RUSTCHAT_MC_BIN:-}" ]]; then
    [[ -x "${RUSTCHAT_MC_BIN}" ]] || fail "RUSTCHAT_MC_BIN is not executable: ${RUSTCHAT_MC_BIN}"
    MC_BIN="${RUSTCHAT_MC_BIN}"
    note "using mc from RUSTCHAT_MC_BIN: ${MC_BIN}"
  else
    local arch sha url dest
    case "$(uname -m)" in
      x86_64 | amd64)
        arch="amd64"
        sha="${MC_SHA256_AMD64}"
        ;;
      aarch64 | arm64)
        arch="arm64"
        sha="${MC_SHA256_ARM64}"
        ;;
      *) fail "unsupported architecture for pinned mc: $(uname -m)" ;;
    esac
    url="${MC_DOWNLOAD_BASE}/mc.linux-${arch}.${MC_RELEASE}"
    dest="${WORK_DIR}/bin/mc"
    mkdir -p "$(dirname "${dest}")"
    note "downloading pinned mc ${MC_RELEASE} (${arch})"
    download_file "${url}" "${dest}" \
      || fail "failed to download pinned mc from ${url}"
    printf '%s  %s\n' "${sha}" "${dest}" | sha256sum -c - >/dev/null 2>&1 \
      || fail "pinned mc checksum verification failed (expected sha256 ${sha})"
    chmod +x "${dest}"
    MC_BIN="${dest}"
  fi
  MC=("${MC_BIN}" --config-dir "${WORK_DIR}/mc-config")
}

mc_wait() {
  local alias="$1" attempt
  for ((attempt = 0; attempt < 15; attempt++)); do
    if "${MC[@]}" ls "${alias}" >/dev/null 2>&1; then
      return 0
    fi
    sleep 2
  done
  fail "object storage endpoint unreachable or credentials rejected: ${alias}"
}

# ---------------------------------------------------------------------------
# Configuration validation (also used by --dry-run).
# ---------------------------------------------------------------------------
require_env RUSTCHAT_S3_ENDPOINT
require_env RUSTCHAT_S3_BUCKET
require_env RUSTCHAT_S3_ACCESS_KEY
require_env RUSTCHAT_S3_SECRET_KEY
S3_ENDPOINT="${RUSTCHAT_S3_ENDPOINT}"
S3_BUCKET="${RUSTCHAT_S3_BUCKET}"
MC_ALIAS="drill"

if [[ -n "${RUSTCHAT_DR_BACKUP_ENDPOINT:-}" ]]; then
  if [[ -n "${RUSTCHAT_DR_BACKUP_DIR:-}" ]]; then
    fail "RUSTCHAT_DR_BACKUP_DIR and RUSTCHAT_DR_BACKUP_ENDPOINT are mutually exclusive"
  fi
  require_env RUSTCHAT_DR_BACKUP_ACCESS_KEY
  require_env RUSTCHAT_DR_BACKUP_SECRET_KEY
  require_env RUSTCHAT_DR_BACKUP_BUCKET
  BACKUP_MODE="alias"
  BACKUP_TARGET="drbackup/${RUSTCHAT_DR_BACKUP_BUCKET}/${PREFIX}"
elif [[ -n "${RUSTCHAT_DR_BACKUP_DIR:-}" ]]; then
  BACKUP_MODE="local"
  BACKUP_TARGET="${RUSTCHAT_DR_BACKUP_DIR}/${PREFIX}"
else
  BACKUP_MODE="local"
  BACKUP_TARGET="${WORK_DIR}/backup/${PREFIX}"
fi

PRIMARY_KEY="${PREFIX}/primary.txt"
SECONDARY_KEY="${PREFIX}/secondary.txt"
PRIMARY_CONTENT='rustchat dr-consistency primary object v1'
SECONDARY_CONTENT='rustchat dr-consistency secondary object v1'
CORRUPT_CONTENT='rustchat dr-consistency corrupted copy v1'
UPLOADER_ID="66666666-6666-6666-6666-666666666666"

PRIMARY_FILE="${WORK_DIR}/primary.txt"
SECONDARY_FILE="${WORK_DIR}/secondary.txt"
CORRUPT_FILE="${WORK_DIR}/corrupt.txt"
printf '%s\n' "${PRIMARY_CONTENT}" > "${PRIMARY_FILE}"
printf '%s\n' "${SECONDARY_CONTENT}" > "${SECONDARY_FILE}"
printf '%s\n' "${CORRUPT_CONTENT}" > "${CORRUPT_FILE}"
PRIMARY_SIZE="$(wc -c < "${PRIMARY_FILE}" | tr -d '[:space:]')"
SECONDARY_SIZE="$(wc -c < "${SECONDARY_FILE}" | tr -d '[:space:]')"
PRIMARY_SHA256="$(sha256sum "${PRIMARY_FILE}" | cut -d' ' -f1)"
SECONDARY_SHA256="$(sha256sum "${SECONDARY_FILE}" | cut -d' ' -f1)"

if [[ "${DRY_RUN}" == "true" ]]; then
  note "DRY RUN: configuration valid, no network or database contacted"
  note "source:   ${S3_ENDPOINT} bucket ${S3_BUCKET}"
  note "backup:   ${BACKUP_MODE} ${BACKUP_TARGET}"
  note "prefix:   ${PREFIX}"
  note "database: ${PGUSER}@${PGHOST}:${PGPORT} (scratch ${SRC_DB})"
  note "plan: seed DB + objects -> mirror -> delete primary/corrupt secondary -> restore -> verify size/sha256 + files rows"
  exit 0
fi

[[ -d "${MIGRATIONS_DIR}" ]] || fail "migrations dir not found: ${MIGRATIONS_DIR}"
for f in "${MIGRATIONS_DIR}"/*.sql; do
  [[ "$(basename "$f")" =~ ^[0-9]+_[A-Za-z0-9_]+\.sql$ ]] \
    || fail "migration filename does not match the sqlx convention: $(basename "$f")"
done
# Build the apply list from the same guarded glob as the convention check
# above: using `find -type f` would drop symlinked migrations after they were
# validated, and the source and restored databases would then agree on a
# silently incomplete schema (E5-T5a review).
MIGRATION_FILES=("${MIGRATIONS_DIR}"/*.sql)

# ---------------------------------------------------------------------------
# Step 1: scratch database with the real schema and two files rows.
# ---------------------------------------------------------------------------
command -v psql >/dev/null 2>&1 || fail "psql is required to verify the files rows"
"${PSQL[@]}" postgres -c "CREATE DATABASE \"${SRC_DB}\" TEMPLATE template0;" >/dev/null \
  || fail "could not create scratch database ${SRC_DB}"
DB_CREATED=true
for f in "${MIGRATION_FILES[@]}"; do
  "${PSQL[@]}" "${SRC_DB}" -f "$f" >/dev/null \
    || fail "scratch database migration failed: $(basename "$f")"
done
"${PSQL[@]}" "${SRC_DB}" >/dev/null <<SQL \
  || fail "failed to seed scratch database files rows"
INSERT INTO organizations (id, name) VALUES
  ('66666666-6666-6666-6666-666666666660', 'DR Consistency Org');
INSERT INTO users (id, username, email, password_hash, role) VALUES
  ('${UPLOADER_ID}', 'dr_drill_user', 'dr-drill@example.test', 'seed-hash', 'member');
INSERT INTO files (uploader_id, name, key, mime_type, size, sha256, backend) VALUES
  ('${UPLOADER_ID}', 'primary.txt', '${PRIMARY_KEY}', 'text/plain',
   ${PRIMARY_SIZE}, '${PRIMARY_SHA256}', 's3'),
  ('${UPLOADER_ID}', 'secondary.txt', '${SECONDARY_KEY}', 'text/plain',
   ${SECONDARY_SIZE}, '${SECONDARY_SHA256}', 's3');
SQL
pass "scratch database seeded with two files rows (schema at ${#MIGRATION_FILES[@]} migrations)"

files_row() {
  local key="$1"
  "${PSQL[@]}" "${SRC_DB}" -tAc \
    "SELECT size||'|'||coalesce(sha256,'') FROM files WHERE key='${key}'"
}

# ---------------------------------------------------------------------------
# Step 2: source objects and the backup mirror.
# ---------------------------------------------------------------------------
install_mc
"${MC[@]}" alias set "${MC_ALIAS}" "${S3_ENDPOINT}" \
  "${RUSTCHAT_S3_ACCESS_KEY}" "${RUSTCHAT_S3_SECRET_KEY}" \
  --api S3v4 --path on >/dev/null \
  || fail "failed to configure mc alias for ${S3_ENDPOINT}"
mc_wait "${MC_ALIAS}"
"${MC[@]}" mb --ignore-existing "${MC_ALIAS}/${S3_BUCKET}" >/dev/null \
  || fail "failed to create or access bucket ${S3_BUCKET}"

if [[ "${BACKUP_MODE}" == "alias" ]]; then
  "${MC[@]}" alias set drbackup "${RUSTCHAT_DR_BACKUP_ENDPOINT}" \
    "${RUSTCHAT_DR_BACKUP_ACCESS_KEY}" "${RUSTCHAT_DR_BACKUP_SECRET_KEY}" \
    --api S3v4 --path on >/dev/null \
    || fail "failed to configure the backup mc alias"
  mc_wait drbackup
  "${MC[@]}" mb --ignore-existing "drbackup/${RUSTCHAT_DR_BACKUP_BUCKET}" >/dev/null \
    || fail "failed to create or access the backup bucket"
else
  mkdir -p "${BACKUP_TARGET}"
fi

"${MC[@]}" cp "${PRIMARY_FILE}" "${MC_ALIAS}/${S3_BUCKET}/${PRIMARY_KEY}" >/dev/null \
  || fail "failed to upload the primary drill object"
"${MC[@]}" cp "${SECONDARY_FILE}" "${MC_ALIAS}/${S3_BUCKET}/${SECONDARY_KEY}" >/dev/null \
  || fail "failed to upload the secondary drill object"
pass "seeded source objects primary and secondary"

"${MC[@]}" mirror --overwrite "${MC_ALIAS}/${S3_BUCKET}/${PREFIX}" \
  "${BACKUP_TARGET}" >/dev/null \
  || fail "failed to mirror ${PREFIX} to the backup target"
if [[ "$("${MC[@]}" ls --recursive "${BACKUP_TARGET}" 2>/dev/null | wc -l | tr -d '[:space:]')" == "0" ]]; then
  fail "backup target is empty after mirror: ${BACKUP_TARGET}"
fi

assert_file() {
  # assert_file <path> <expected-size> <expected-sha256> <description>
  local path="$1" size="$2" sha="$3" what="$4"
  [[ -f "${path}" ]] || fail "${what}: file missing (${path})"
  local actual_size actual_sha
  actual_size="$(wc -c < "${path}" | tr -d '[:space:]')"
  actual_sha="$(sha256sum "${path}" | cut -d' ' -f1)"
  [[ "${actual_size}" == "${size}" ]] \
    || fail "${what}: size mismatch (expected ${size}, got ${actual_size})"
  [[ "${actual_sha}" == "${sha}" ]] \
    || fail "${what}: checksum mismatch (expected ${sha}, got ${actual_sha})"
}

"${MC[@]}" cp "${BACKUP_TARGET}/primary.txt" "${WORK_DIR}/backup-primary.txt" >/dev/null \
  || fail "backup is empty or missing the primary object"
"${MC[@]}" cp "${BACKUP_TARGET}/secondary.txt" "${WORK_DIR}/backup-secondary.txt" >/dev/null \
  || fail "backup is empty or missing the secondary object"
assert_file "${WORK_DIR}/backup-primary.txt" "${PRIMARY_SIZE}" "${PRIMARY_SHA256}" "backup primary"
assert_file "${WORK_DIR}/backup-secondary.txt" "${SECONDARY_SIZE}" "${SECONDARY_SHA256}" "backup secondary"
pass "backup mirror contains both objects with matching size and sha256"

# ---------------------------------------------------------------------------
# Step 3: lose the primary object and corrupt the secondary source copy.
# ---------------------------------------------------------------------------
"${MC[@]}" rm --force "${MC_ALIAS}/${S3_BUCKET}/${PRIMARY_KEY}" >/dev/null \
  || fail "failed to delete the primary source object"
if "${MC[@]}" stat "${MC_ALIAS}/${S3_BUCKET}/${PRIMARY_KEY}" >/dev/null 2>&1; then
  fail "primary source object still exists after deletion"
fi
"${MC[@]}" cp "${CORRUPT_FILE}" "${MC_ALIAS}/${S3_BUCKET}/${SECONDARY_KEY}" >/dev/null \
  || fail "failed to corrupt the secondary source object"
"${MC[@]}" cp "${MC_ALIAS}/${S3_BUCKET}/${SECONDARY_KEY}" "${WORK_DIR}/source-secondary.txt" >/dev/null \
  || fail "failed to read back the corrupted secondary source object"
if [[ "$(sha256sum "${WORK_DIR}/source-secondary.txt" | cut -d' ' -f1)" == "${SECONDARY_SHA256}" ]]; then
  fail "secondary source corruption was not applied"
fi
pass "source failure injected: primary deleted, secondary corrupted"

# ---------------------------------------------------------------------------
# Step 4/5: restore from backup and verify objects plus the files rows.
# ---------------------------------------------------------------------------
"${MC[@]}" mirror --overwrite "${BACKUP_TARGET}" \
  "${MC_ALIAS}/${S3_BUCKET}/${PREFIX}" >/dev/null \
  || fail "restore from the backup location failed"

verify_restored() {
  # verify_restored <key> <name> <size> <sha256>
  local key="$1" name="$2" size="$3" sha="$4"
  local dest="${WORK_DIR}/restored-${name}"
  "${MC[@]}" cp "${MC_ALIAS}/${S3_BUCKET}/${key}" "${dest}" >/dev/null \
    || fail "object was not restored from backup: ${name} (missing)"
  assert_file "${dest}" "${size}" "${sha}" "restored ${name}"
  local row
  row="$(files_row "${key}")" || fail "failed to read the files row for ${name}"
  [[ "${row}" == "${size}|${sha}" ]] \
    || fail "restored ${name} files row mismatch (expected ${size}|${sha}, got ${row:-<missing>})"
  pass "restored ${name}: size/sha256 and files row verified"
}

verify_restored "${PRIMARY_KEY}" primary "${PRIMARY_SIZE}" "${PRIMARY_SHA256}"
verify_restored "${SECONDARY_KEY}" secondary "${SECONDARY_SIZE}" "${SECONDARY_SHA256}"

note "SUMMARY: ${PASSED} checks passed, 0 failed"
note "ALL CHECKS PASSED (source loss + corruption restored from backup, objects and DB rows consistent)"
