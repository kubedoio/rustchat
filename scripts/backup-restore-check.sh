#!/usr/bin/env bash
set -euo pipefail

# Backup/restore evidence check (P006 recovery evidence / ROADMAP
# "Backup & restore").
#
# Proves, from a real database, that the documented backup path (pg_dump
# custom format) restores into a FRESH database with:
#   1. identical schema objects (tables, columns, indexes, constraints,
#      sequences, views, triggers, enums, extensions, functions),
#   2. identical sqlx migration bookkeeping (_sqlx_migrations),
#   3. deterministic seed data intact (per-table row counts and content
#      checksums),
#   4. referential integrity of the restored rows.
#
# The procedure mirrors what an operator runs in production (pg_dump -Fc,
# pg_restore into a new database; see docs/operations/runbook.md), so a
# green run is standing evidence that the "Backup + restore smoke test"
# release gate holds for the current schema and seed-representative data.
#
# Usage: scripts/backup-restore-check.sh [--with-objects]
#
# Environment:
#   PGHOST / PGPORT / PGUSER / PGPASSWORD
#                         Postgres connection (defaults: localhost:5432,
#                         postgres). PGHOST may be a unix socket directory
#                         for peer auth.
#   MIGRATIONS_DIR        migrations directory (default: backend/migrations)
#   RUSTCHAT_S3_ENDPOINT / RUSTCHAT_S3_BUCKET /
#   RUSTCHAT_S3_ACCESS_KEY / RUSTCHAT_S3_SECRET_KEY
#                         Object storage for --with-objects. All four are
#                         required; the bucket is created idempotently.
#   RUSTCHAT_MC_BIN       existing mc binary to use instead of downloading the
#                         pinned client (escape hatch for air-gapped hosts;
#                         the downloaded client is checksum-verified).
#
# Safety: never touches DATABASE_URL or any existing database. Two scratch
# databases are created and dropped; the dump file lives in a mktemp dir.
# --with-objects writes only under a unique drills/e5-t5a-<run-id>/ prefix in
# the configured bucket and removes that prefix on exit (success or failure),
# so the drill leaves no orphan object behind. To prove a real object restore
# it snapshots its own drill prefix to a temp directory, deletes its own drill
# object, and mirrors the snapshot back before verifying; no other object is
# read, copied or deleted.

WITH_OBJECTS=false
usage() {
  cat <<'EOF'
Usage: scripts/backup-restore-check.sh [--with-objects]

  (no flag)       database dump/restore evidence only; prints an explicit
                  SKIP line for object storage.
  --with-objects  also upload a deterministic object, insert the matching
                  files row, snapshot the bucket, delete the live object,
                  restore it from the snapshot, and fetch it back to compare
                  size and sha256 against the restored files row.
  -h, --help      show this help.

Environment: PGHOST/PGPORT/PGUSER/PGPASSWORD, MIGRATIONS_DIR,
RUSTCHAT_S3_ENDPOINT, RUSTCHAT_S3_BUCKET, RUSTCHAT_S3_ACCESS_KEY,
RUSTCHAT_S3_SECRET_KEY, RUSTCHAT_MC_BIN (see script header).
EOF
}
while (($#)); do
  case "$1" in
    --with-objects) WITH_OBJECTS=true ;;
    -h | --help)
      usage
      exit 0
      ;;
    *)
      echo "backup-restore-check: unknown argument: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
  shift
done

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
MIGRATIONS_DIR="${MIGRATIONS_DIR:-${REPO_ROOT}/backend/migrations}"
# A relative MIGRATIONS_DIR is resolved against the repo root (same rationale
# as scripts/migration-matrix.sh).
if [[ "${MIGRATIONS_DIR}" != /* ]]; then
  MIGRATIONS_DIR="${REPO_ROOT}/${MIGRATIONS_DIR}"
fi

PGHOST="${PGHOST:-localhost}"
PGPORT="${PGPORT:-5432}"
PGUSER="${PGUSER:-postgres}"
export PGHOST PGPORT PGUSER
if [[ -n "${PGPASSWORD:-}" ]]; then export PGPASSWORD; fi

PSQL=(psql -v ON_ERROR_STOP=1 -q)
STAMP="$$"
SRC_DB="rc_backup_src_${STAMP}"
DST_DB="rc_backup_restore_${STAMP}"
WORK_DIR="$(mktemp -d)"
DUMP_FILE="${WORK_DIR}/rustchat_backup.dump"
DRILL_PREFIX=""
MC_BIN=""

# The EXIT trap preserves the drill's own exit status: object cleanup is
# best-effort and warns, but never turns a failure into a pass or a pass into
# a failure when the bucket is briefly unavailable during teardown.
cleanup() {
  local status=$?
  if [[ -n "${DRILL_PREFIX}" && -n "${MC_BIN}" && -n "${S3_BUCKET:-}" ]]; then
    if ! "${MC_BIN}" --config-dir "${WORK_DIR}/mc-config" rm --recursive --force \
      "${MC_ALIAS}/${S3_BUCKET}/${DRILL_PREFIX}" >/dev/null 2>&1; then
      echo "backup-restore-check: WARN: failed to remove drill objects under ${S3_BUCKET}/${DRILL_PREFIX}" >&2
    fi
  fi
  rm -rf "${WORK_DIR}"
  "${PSQL[@]}" postgres -c "DROP DATABASE IF EXISTS \"${SRC_DB}\";" >/dev/null 2>&1 || true
  "${PSQL[@]}" postgres -c "DROP DATABASE IF EXISTS \"${DST_DB}\";" >/dev/null 2>&1 || true
  return "${status}"
}
trap cleanup EXIT

fail() { echo "backup-restore-check: FAIL: $*" >&2; exit 1; }
note() { echo "backup-restore-check: $*"; }

# ---------------------------------------------------------------------------
# Pinned object-storage client (only used with --with-objects).
# ---------------------------------------------------------------------------
# The check runs inside a pinned PostgreSQL 16 client container (Quay EDB in CI,
# upstream pgvector in operations docs), which has no mc on PATH, so the client
# is downloaded into this run's temp directory and
# verified against a hard-coded sha256 before use. The minio/mc project is
# archived (dl.min.io returns 410); the last community release is still
# published as a GitHub release asset, which is what is pinned here.
MC_RELEASE="RELEASE.2025-08-13T08-35-41Z"
MC_DOWNLOAD_BASE="https://github.com/minio/mc/releases/download/${MC_RELEASE}"
MC_SHA256_AMD64="01f866e9c5f9b87c2b09116fa5d7c06695b106242d829a8bb32990c00312e891"
MC_SHA256_ARM64="14c8c9616cfce4636add161304353244e8de383b2e2752c0e9dad01d4c27c12c"

require_env() {
  local name="$1"
  [[ -n "${!name:-}" ]] || fail "object storage: ${name} is required with --with-objects"
}

download_file() {
  local url="$1" dest="$2"
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL --retry 3 --retry-delay 2 -o "${dest}" "${url}"
  elif command -v wget >/dev/null 2>&1; then
    wget -q -O "${dest}" "${url}"
  elif [[ "$(id -u)" -eq 0 ]] && command -v apt-get >/dev/null 2>&1; then
    # Fallback for minimal Debian-based client images without curl or
    # wget: install a downloader inside this throwaway container only.
    # Fail closed otherwise.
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
  MC_CONFIG_DIR="${WORK_DIR}/mc-config"
  MC=("${MC_BIN}" --config-dir "${MC_CONFIG_DIR}")
}

# Retry the first call that actually contacts object storage: a container
# service can be healthy but not yet serving, and a wrong endpoint/credential
# must still fail closed with a clear message.
mc_wait() {
  local attempt
  for ((attempt = 0; attempt < 15; attempt++)); do
    if "${MC[@]}" ls "${MC_ALIAS}" >/dev/null 2>&1; then
      return 0
    fi
    sleep 2
  done
  fail "object storage endpoint unreachable or credentials rejected: ${S3_ENDPOINT}"
}

[[ -d "${MIGRATIONS_DIR}" ]] || fail "migrations dir not found: ${MIGRATIONS_DIR}"

# Guard: migration filenames must match the sqlx <version>_<description>.sql
# convention (digits + [A-Za-z0-9_]). Names outside it would be word-split by
# the apply loops or inject into the bookkeeping INSERT below, so they fail
# loudly here; this also fails loudly when the directory contains no
# migrations at all (a non-matching glob is passed through literally).
for f in "${MIGRATIONS_DIR}"/*.sql; do
  [[ "$(basename "$f")" =~ ^[0-9]+_[A-Za-z0-9_]+\.sql$ ]] \
    || fail "migration filename does not match the sqlx <version>_<description>.sql convention: $(basename "$f")"
done
# Build the apply list from the same guarded glob as the convention check
# above: using `find -type f` would drop symlinked migrations after they were
# validated, and the source and restored databases would then agree on a
# silently incomplete schema (E5-T5a review).
MIGRATION_FILES=("${MIGRATIONS_DIR}"/*.sql)

# Tables seeded below; row counts and content checksums are compared
# verbatim between the source and the restored database.
SEED_TABLES=(
  organizations
  users
  teams
  team_members
  channels
  channel_members
  posts
  reactions
)

# Collect a normalized inventory of everything that must survive the round
# trip, compared as TEXT so source and restored databases can be diffed.
#
# Structural facts are taken from the catalog SEMANTICALLY (names, types,
# key-column sets, FK actions, function signatures) rather than deparsed
# expression text: pg_get_constraintdef / pg_dump output can legitimately
# differ in text between a database and its own restore (semantically
# equivalent expression trees re-deparse differently). CHECK-constraint and
# column-default EXPRESSION TEXT is therefore not compared — that class of
# difference is inherited from the dump itself, not introduced by restore.
# What operators need proven is that the same objects with the same shape
# exist after restore — which these facts capture.
collect_facts() {
  local db="$1"
  local t v
  {
    echo "== tables"
    "${PSQL[@]}" "$db" -tAc "SELECT tablename FROM pg_tables WHERE schemaname='public' ORDER BY 1"
    echo "== columns"
    "${PSQL[@]}" "$db" -tAc "SELECT table_name||':'||column_name||':'||udt_name||':'||is_nullable FROM information_schema.columns WHERE table_schema='public' ORDER BY 1"
    echo "== indexes"
    "${PSQL[@]}" "$db" -tAc "
      SELECT t.relname||':'||ix.relname||':'||i.indisunique||':'||i.indisprimary||':'||
             (SELECT string_agg(a.attname,',' ORDER BY x.ord) FROM unnest(i.indkey) WITH ORDINALITY x(attnum,ord)
              JOIN pg_attribute a ON a.attrelid=i.indrelid AND a.attnum=x.attnum)
      FROM pg_index i
      JOIN pg_class ix ON ix.oid=i.indexrelid
      JOIN pg_class t ON t.oid=i.indrelid
      JOIN pg_namespace n ON n.oid=t.relnamespace
      WHERE n.nspname='public' ORDER BY 1"
    echo "== constraints"
    "${PSQL[@]}" "$db" -tAc "
      SELECT c.conname||':'||c.contype::text||':'||c.conrelid::regclass::text||':'||
             COALESCE((SELECT string_agg(a.attname,',' ORDER BY x.ord) FROM unnest(c.conkey) WITH ORDINALITY x(attnum,ord)
                       JOIN pg_attribute a ON a.attrelid=c.conrelid AND a.attnum=x.attnum),'')||':'||
             COALESCE(c.confrelid::regclass::text,'')||':'||
             COALESCE((SELECT string_agg(a.attname,',' ORDER BY x.ord) FROM unnest(c.confkey) WITH ORDINALITY x(attnum,ord)
                       JOIN pg_attribute a ON a.attrelid=c.confrelid AND a.attnum=x.attnum),'')||':'||
             c.confdeltype::text||':'||c.confupdtype::text||':'||c.confmatchtype::text
      FROM pg_constraint c
      WHERE c.connamespace='public'::regnamespace ORDER BY 1"
    echo "== sequences"
    "${PSQL[@]}" "$db" -tAc "SELECT sequencename FROM pg_sequences WHERE schemaname='public' ORDER BY 1"
    echo "== views"
    "${PSQL[@]}" "$db" -tAc "SELECT viewname FROM pg_views WHERE schemaname='public' ORDER BY 1"
    echo "== triggers"
    "${PSQL[@]}" "$db" -tAc "SELECT tgname||':'||c.relname FROM pg_trigger t JOIN pg_class c ON c.oid=t.tgrelid JOIN pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname='public' AND NOT t.tgisinternal ORDER BY 1"
    echo "== enums"
    "${PSQL[@]}" "$db" -tAc "SELECT t.typname||':'||string_agg(e.enumlabel,',' ORDER BY e.enumsortorder) FROM pg_type t JOIN pg_enum e ON e.enumtypid=t.oid JOIN pg_namespace n ON n.oid=t.typnamespace WHERE n.nspname='public' GROUP BY t.typname ORDER BY 1"
    echo "== extensions"
    "${PSQL[@]}" "$db" -tAc "SELECT extname||':'||extversion FROM pg_extension ORDER BY 1"
    echo "== functions"
    "${PSQL[@]}" "$db" -tAc "SELECT DISTINCT proname||':'||oidvectortypes(p.proargtypes) FROM pg_proc p JOIN pg_namespace n ON n.oid=p.pronamespace WHERE n.nspname='public' ORDER BY 1"
    echo "== migrations"
    "${PSQL[@]}" "$db" -tAc "SELECT version||':'||encode(checksum,'hex') FROM _sqlx_migrations ORDER BY version"
    echo "== row counts"
    for t in "${SEED_TABLES[@]}"; do
      # Captured with explicit failure propagation: a command substitution
      # inside echo would mask a failed query (e.g. after a future column
      # rename) on BOTH databases and silently compare two empty values.
      v="$("${PSQL[@]}" "$db" -tAc "SELECT count(*) FROM ${t}")" \
        || fail "row-count fact query failed for ${t} (${db})"
      echo "${t}=${v}"
    done
    echo "== content checksums"
    for t in "${SEED_TABLES[@]}"; do
      v="$("${PSQL[@]}" "$db" -tAc "SELECT coalesce(md5(string_agg(md5(t::text),'' ORDER BY md5(t::text))),'empty') FROM ${t} t")" \
        || fail "content-checksum fact query failed for ${t} (${db})"
      echo "${t}=${v}"
    done
    echo "== fk integrity (dangling child rows)"
    "${PSQL[@]}" "$db" -tAc "
      SELECT fk||'='||dangling FROM (VALUES
        ('team_members->teams',      (SELECT count(*) FROM team_members c LEFT JOIN teams p ON p.id=c.team_id WHERE p.id IS NULL)),
        ('team_members->users',      (SELECT count(*) FROM team_members c LEFT JOIN users p ON p.id=c.user_id WHERE p.id IS NULL)),
        ('channels->teams',          (SELECT count(*) FROM channels c LEFT JOIN teams p ON p.id=c.team_id WHERE p.id IS NULL)),
        ('channel_members->channels',(SELECT count(*) FROM channel_members c LEFT JOIN channels p ON p.id=c.channel_id WHERE p.id IS NULL)),
        ('channel_members->users',   (SELECT count(*) FROM channel_members c LEFT JOIN users p ON p.id=c.user_id WHERE p.id IS NULL)),
        ('posts->channels',          (SELECT count(*) FROM posts c LEFT JOIN channels p ON p.id=c.channel_id WHERE p.id IS NULL)),
        ('posts->users',             (SELECT count(*) FROM posts c LEFT JOIN users p ON p.id=c.user_id WHERE p.id IS NULL)),
        ('reactions->posts',         (SELECT count(*) FROM reactions c LEFT JOIN posts p ON p.id=c.post_id WHERE p.id IS NULL))
      ) AS f(fk, dangling) ORDER BY 1"
  }
}

# ---------------------------------------------------------------------------
# Step 1: fresh database at HEAD, seeded with deterministic data.
# ---------------------------------------------------------------------------
# TEMPLATE template0 matches the documented operator procedure
# (createdb -T template0 in docs/operations/runbook.md): a pristine base,
# immune to local template1 customization.
"${PSQL[@]}" postgres -c "CREATE DATABASE \"${SRC_DB}\" TEMPLATE template0;" >/dev/null
MIGRATION_COUNT=0
for f in "${MIGRATION_FILES[@]}"; do
  "${PSQL[@]}" "${SRC_DB}" -f "$f" >/dev/null \
    || fail "seed database: migration failed: $(basename "$f")"
  MIGRATION_COUNT=$((MIGRATION_COUNT + 1))
done
note "applied ${MIGRATION_COUNT} migrations to the source database"

# sqlx migration bookkeeping, recorded the way `sqlx migrate run` records it
# (version = filename prefix, description = filename suffix, checksum =
# sha384 of the file content). installed_on/execution_time take defaults —
# only version + checksum are load-bearing for this check (a restore must
# preserve migration state so the app knows where it stands). Applied via
# psql here, so the table is created and populated explicitly.
"${PSQL[@]}" "${SRC_DB}" >/dev/null <<'SQL'
CREATE TABLE _sqlx_migrations (
    version BIGINT NOT NULL PRIMARY KEY,
    description TEXT NOT NULL,
    installed_on TIMESTAMPTZ NOT NULL DEFAULT now(),
    success BOOLEAN NOT NULL,
    checksum BYTEA NOT NULL,
    execution_time BIGINT NOT NULL DEFAULT 0
);
SQL
for f in "${MIGRATION_FILES[@]}"; do
  base="$(basename "$f" .sql)"
  version="${base%%_*}"
  description="$(echo "${base#*_}" | tr '_' ' ')"
  checksum="$(sha384sum "$f" | cut -d' ' -f1)"
  "${PSQL[@]}" "${SRC_DB}" -c "INSERT INTO _sqlx_migrations (version, description, success, checksum) VALUES (${version}, '${description}', TRUE, decode('${checksum}', 'hex'));" >/dev/null \
    || fail "failed to record sqlx migration bookkeeping for ${base}"
done

# Deterministic seed data across the core collaboration tables (fixed UUIDs
# and timestamps so every run is reproducible). NOT NULL columns added by
# later migrations all carry defaults, so explicit columns suffice.
"${PSQL[@]}" "${SRC_DB}" >/dev/null <<'SQL'
INSERT INTO organizations (id, name) VALUES
  ('11111111-1111-1111-1111-111111111111', 'Backup Check Org');
INSERT INTO users (id, username, email, password_hash, role) VALUES
  ('22222222-2222-2222-2222-222222222221', 'brcheck_alice', 'alice@brcheck.test', 'seed-hash-1', 'admin'),
  ('22222222-2222-2222-2222-222222222222', 'brcheck_bob',   'bob@brcheck.test',   'seed-hash-2', 'member');
INSERT INTO teams (id, org_id, name) VALUES
  ('33333333-3333-3333-3333-333333333333', '11111111-1111-1111-1111-111111111111', 'brcheck-team');
INSERT INTO team_members (team_id, user_id, role) VALUES
  ('33333333-3333-3333-3333-333333333333', '22222222-2222-2222-2222-222222222221', 'admin'),
  ('33333333-3333-3333-3333-333333333333', '22222222-2222-2222-2222-222222222222', 'member');
INSERT INTO channels (id, team_id, type, name, creator_id) VALUES
  ('44444444-4444-4444-4444-444444444444', '33333333-3333-3333-3333-333333333333', 'public', 'brcheck-channel', '22222222-2222-2222-2222-222222222221');
INSERT INTO channel_members (channel_id, user_id, role) VALUES
  ('44444444-4444-4444-4444-444444444444', '22222222-2222-2222-2222-222222222221', 'admin'),
  ('44444444-4444-4444-4444-444444444444', '22222222-2222-2222-2222-222222222222', 'member');
INSERT INTO posts (id, channel_id, user_id, message, created_at) VALUES
  ('55555555-5555-5555-5555-555555555551', '44444444-4444-4444-4444-444444444444', '22222222-2222-2222-2222-222222222221', 'backup check root', '2026-01-01T00:00:00Z'),
  ('55555555-5555-5555-5555-555555555552', '44444444-4444-4444-4444-444444444444', '22222222-2222-2222-2222-222222222222', 'backup check reply', '2026-01-01T00:00:01Z');
UPDATE posts SET root_post_id = '55555555-5555-5555-5555-555555555551' WHERE id = '55555555-5555-5555-5555-555555555552';
INSERT INTO reactions (post_id, user_id, emoji_name) VALUES
  ('55555555-5555-5555-5555-555555555551', '22222222-2222-2222-2222-222222222222', 'thumbsup');
SQL
note "seeded ${#SEED_TABLES[@]} core tables with deterministic data"

# ---------------------------------------------------------------------------
# Optional object leg: deterministic upload + matching files row, carried
# through the same dump/restore as the database.
# ---------------------------------------------------------------------------
# A unique per-run prefix keeps concurrent drills from colliding; the EXIT
# trap removes everything under it.
DRILL_PREFIX="drills/e5-t5a-${STAMP}-$(date -u +%Y%m%dT%H%M%SZ)"
OBJECT_KEY="${DRILL_PREFIX}/backup-restore-check.txt"
OBJECT_NAME="backup-restore-check.txt"
# Uploaded by the seeded alice user so the files row satisfies its FK.
OBJECT_UPLOADER_ID="22222222-2222-2222-2222-222222222221"
OBJECT_FILE="${WORK_DIR}/object.txt"
printf 'rustchat backup-restore drill object v1\n' > "${OBJECT_FILE}"
OBJECT_SIZE="$(wc -c < "${OBJECT_FILE}" | tr -d '[:space:]')"
OBJECT_SHA256="$(sha256sum "${OBJECT_FILE}" | cut -d' ' -f1)"

files_row() {
  local db="$1"
  "${PSQL[@]}" "${db}" -tAc \
    "SELECT key||'|'||size||'|'||coalesce(sha256,'')||'|'||uploader_id FROM files WHERE key='${OBJECT_KEY}'"
}

setup_object_storage() {
  require_env RUSTCHAT_S3_ENDPOINT
  require_env RUSTCHAT_S3_BUCKET
  require_env RUSTCHAT_S3_ACCESS_KEY
  require_env RUSTCHAT_S3_SECRET_KEY
  S3_ENDPOINT="${RUSTCHAT_S3_ENDPOINT}"
  S3_BUCKET="${RUSTCHAT_S3_BUCKET}"
  MC_ALIAS="drill"

  install_mc
  # Dedicated config dir + alias so no host/operator mc state is read or
  # written. Path-style addressing works for RustFS and other S3 endpoints.
  "${MC[@]}" alias set "${MC_ALIAS}" "${S3_ENDPOINT}" \
    "${RUSTCHAT_S3_ACCESS_KEY}" "${RUSTCHAT_S3_SECRET_KEY}" \
    --api S3v4 --path on >/dev/null \
    || fail "failed to configure mc alias for ${S3_ENDPOINT}"
  mc_wait
  "${MC[@]}" mb --ignore-existing "${MC_ALIAS}/${S3_BUCKET}" >/dev/null \
    || fail "failed to create or access bucket ${S3_BUCKET}"
  note "object storage ready: ${S3_ENDPOINT} bucket ${S3_BUCKET}"

  "${MC[@]}" cp "${OBJECT_FILE}" "${MC_ALIAS}/${S3_BUCKET}/${OBJECT_KEY}" >/dev/null \
    || fail "failed to upload drill object ${OBJECT_KEY}"

  "${PSQL[@]}" "${SRC_DB}" >/dev/null <<SQL \
    || fail "failed to insert the object's files row"
INSERT INTO files (uploader_id, name, key, mime_type, size, sha256, backend)
VALUES ('${OBJECT_UPLOADER_ID}', '${OBJECT_NAME}', '${OBJECT_KEY}', 'text/plain',
        ${OBJECT_SIZE}, '${OBJECT_SHA256}', 's3');
SQL

  local expected="${OBJECT_KEY}|${OBJECT_SIZE}|${OBJECT_SHA256}|${OBJECT_UPLOADER_ID}"
  local row
  row="$(files_row "${SRC_DB}")" || fail "failed to read the seeded files row"
  [[ "${row}" == "${expected}" ]] \
    || fail "seeded files row does not match the uploaded object (got: ${row:-<missing>})"
  note "PASS object seeded: ${OBJECT_KEY} (${OBJECT_SIZE} bytes, sha256 ${OBJECT_SHA256})"
}

verify_object_storage() {
  local db="$1"
  local expected="${OBJECT_KEY}|${OBJECT_SIZE}|${OBJECT_SHA256}|${OBJECT_UPLOADER_ID}"
  local row
  row="$(files_row "${db}")" || fail "failed to read the restored files row"
  [[ "${row}" == "${expected}" ]] \
    || fail "restored files row does not match the source (got: ${row:-<missing>})"
  note "PASS restored files row matches uploader, key, size and sha256"

  # Deliberately destructive object restore evidence. The object leg must prove
  # a real copy, not re-read the still-live upload left behind by setup:
  #   1. snapshot the drill prefix after seeding (never the whole bucket, so
  #      running this against a populated deployment stays cheap),
  #   2. delete the live object and assert it is gone (a no-op restore would
  #      otherwise pass the fetch below),
  #   3. mirror the snapshot back into the bucket,
  #   4. verify the fetched bytes and the restored files row as before.
  # The snapshot lives in this run's temp directory; the EXIT trap removes it.
  local snapshot_dir="${WORK_DIR}/objects-snapshot"
  "${MC[@]}" mirror --overwrite \
    "${MC_ALIAS}/${S3_BUCKET}/${DRILL_PREFIX}" "${snapshot_dir}" >/dev/null \
    || fail "failed to snapshot ${S3_BUCKET}/${DRILL_PREFIX} before the destructive restore"
  [[ -f "${snapshot_dir}/${OBJECT_NAME}" ]] \
    || fail "snapshot does not contain ${OBJECT_NAME}; refusing a no-op restore"

  "${MC[@]}" rm --force "${MC_ALIAS}/${S3_BUCKET}/${OBJECT_KEY}" >/dev/null \
    || fail "failed to delete live drill object ${OBJECT_KEY}"
  if "${MC[@]}" stat "${MC_ALIAS}/${S3_BUCKET}/${OBJECT_KEY}" >/dev/null 2>&1; then
    fail "drill object ${OBJECT_KEY} still exists after delete; restore would be a no-op"
  fi
  note "PASS live object deleted before restore (a no-op restore cannot pass)"

  "${MC[@]}" mirror --overwrite \
    "${snapshot_dir}" "${MC_ALIAS}/${S3_BUCKET}/${DRILL_PREFIX}" >/dev/null \
    || fail "failed to restore ${S3_BUCKET}/${DRILL_PREFIX} from the snapshot"
  "${MC[@]}" stat "${MC_ALIAS}/${S3_BUCKET}/${OBJECT_KEY}" >/dev/null 2>&1 \
    || fail "restored object ${OBJECT_KEY} is missing after the snapshot mirror"
  note "PASS object restored from the snapshot (deleted, then mirrored back)"

  local fetched="${WORK_DIR}/object.restored"
  "${MC[@]}" cp "${MC_ALIAS}/${S3_BUCKET}/${OBJECT_KEY}" "${fetched}" >/dev/null \
    || fail "failed to fetch restored object ${OBJECT_KEY}"
  local fetched_size fetched_sha
  fetched_size="$(wc -c < "${fetched}" | tr -d '[:space:]')"
  fetched_sha="$(sha256sum "${fetched}" | cut -d' ' -f1)"
  [[ "${fetched_size}" == "${OBJECT_SIZE}" ]] \
    || fail "restored object size mismatch: expected ${OBJECT_SIZE}, got ${fetched_size}"
  [[ "${fetched_sha}" == "${OBJECT_SHA256}" ]] \
    || fail "restored object checksum mismatch: expected ${OBJECT_SHA256}, got ${fetched_sha}"
  note "PASS object restored: fetched size and sha256 match the seeded object"
}

if [[ "${WITH_OBJECTS}" == "true" ]]; then
  setup_object_storage
fi

collect_facts "${SRC_DB}" > "${WORK_DIR}/facts_source.txt"

# ---------------------------------------------------------------------------
# Step 2: the documented operator procedure — custom-format dump, restore
# into a fresh database (docs/operations/runbook.md).
# ---------------------------------------------------------------------------
pg_dump -Fc -d "${SRC_DB}" -f "${DUMP_FILE}" \
  || fail "pg_dump failed"
note "dumped source database ($(du -h "${DUMP_FILE}" | cut -f1), custom format)"

"${PSQL[@]}" postgres -c "CREATE DATABASE \"${DST_DB}\" TEMPLATE template0;" >/dev/null
pg_restore --no-owner --no-privileges -d "${DST_DB}" "${DUMP_FILE}" \
  || fail "pg_restore into a fresh database failed"
note "restored dump into a fresh database"

# ---------------------------------------------------------------------------
# Step 3: compare — structure, migration bookkeeping, data, integrity.
# ---------------------------------------------------------------------------
# Semantic structural facts, migration bookkeeping, row counts, content
# checksums and referential integrity are all captured by collect_facts; the
# source and restored inventories must match verbatim.
collect_facts "${DST_DB}" > "${WORK_DIR}/facts_restored.txt"

# Compare source and restored inventory. The pinned Quay EDB client image
# does not ship diffutils, so compare checksums first and fall back to an awk
# line-by-line report when the files differ.
compare_facts() {
  local source="$1" restored="$2" report="$3"
  if [[ "$(sha256sum "${source}" | cut -d' ' -f1)" == "$(sha256sum "${restored}" | cut -d' ' -f1)" ]]; then
    : > "${report}"
    return 0
  fi
  if command -v diff >/dev/null 2>&1; then
    diff -u "${source}" "${restored}" > "${report}" || true
    return 1
  fi
  awk '
    FNR == NR { expected[FNR] = $0; count = FNR; next }
    {
      if (FNR > count) {
        printf "+%s\n", $0
      } else if ($0 != expected[FNR]) {
        printf "-%s\n+%s\n", expected[FNR], $0
      }
    }
    END {
      for (i = FNR + 1; i <= count; i++) printf "-%s\n", expected[i]
    }
  ' "${source}" "${restored}" > "${report}"
  return 1
}
if ! compare_facts "${WORK_DIR}/facts_source.txt" "${WORK_DIR}/facts_restored.txt" "${WORK_DIR}/facts.diff"; then
  sed -n '1,60p' "${WORK_DIR}/facts.diff" >&2
  fail "restored database differs from the source (see diff above)"
fi
note "PASS schema identical: tables, columns, indexes, constraints, sequences, views, triggers, enums, extensions, functions"
note "PASS migration bookkeeping identical: ${MIGRATION_COUNT} _sqlx_migrations rows with matching checksums"
note "PASS data identical: row counts and content checksums for ${#SEED_TABLES[@]} seeded tables"
note "PASS referential integrity: no dangling child rows after restore"

if [[ "${WITH_OBJECTS}" == "true" ]]; then
  verify_object_storage "${DST_DB}"
else
  note "SKIP: object storage not configured (pass --with-objects to prove the object leg)"
fi

note "ALL CHECKS PASSED (dump -> fresh-database restore -> verified equivalence)"
