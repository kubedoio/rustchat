#!/usr/bin/env bash
set -uo pipefail

# Database-free mutation tests for scripts/dr-consistency-check.sh (E5-T5a).
#
# The real drill needs a PostgreSQL server, an S3 endpoint and the pinned mc
# client. These tests exercise every fail-closed branch without any of them:
# a temporary PATH provides a filesystem-backed `mc` stub and a `psql` stub,
# so no network, Docker, or database is touched. Cases cover the clean pass,
# a dry run, argument rejection, missing configuration, an unreachable
# endpoint (including the mc_wait retry branch), an empty backup, a corrupt
# source upload, a missing restored object, a checksum mismatch, a mismatched
# files row, symlinked migrations applied by both backup scripts, and the
# backup drill's object-prefix cleanup (including a cleanup failure that must
# not mask the drill result).

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REAL="${SCRIPT_DIR}/dr-consistency-check.sh"
if [[ ! -f "${REAL}" ]]; then
  echo "missing ${REAL}" >&2
  exit 1
fi

PASS=0
FAIL=0
TMP="$(mktemp -d)"
BIN="${TMP}/bin"
STORE="${TMP}/store"
mkdir -p "${BIN}" "${STORE}"
trap 'rm -rf "${TMP}"' EXIT

ok() { echo "PASS: $1"; PASS=$((PASS + 1)); }
bad() { echo "FAIL: $1" >&2; FAIL=$((FAIL + 1)); }

PRIMARY_CONTENT='rustchat dr-consistency primary object v1'
SECONDARY_CONTENT='rustchat dr-consistency secondary object v1'
STUB_PRIMARY_SHA256="$(printf '%s\n' "${PRIMARY_CONTENT}" | sha256sum | cut -d' ' -f1)"
STUB_SECONDARY_SHA256="$(printf '%s\n' "${SECONDARY_CONTENT}" | sha256sum | cut -d' ' -f1)"
STUB_PRIMARY_SIZE="$(printf '%s\n' "${PRIMARY_CONTENT}" | wc -c | tr -d '[:space:]')"
STUB_SECONDARY_SIZE="$(printf '%s\n' "${SECONDARY_CONTENT}" | wc -c | tr -d '[:space:]')"
BACKUP_CONTENT='rustchat backup-restore drill object v1'
STUB_BACKUP_SHA256="$(printf '%s\n' "${BACKUP_CONTENT}" | sha256sum | cut -d' ' -f1)"
STUB_BACKUP_SIZE="$(printf '%s\n' "${BACKUP_CONTENT}" | wc -c | tr -d '[:space:]')"
STUB_BACKUP_UPLOADER="22222222-2222-2222-2222-222222222221"
export STUB_PRIMARY_SHA256 STUB_SECONDARY_SHA256 STUB_PRIMARY_SIZE STUB_SECONDARY_SIZE
export STUB_BACKUP_SHA256 STUB_BACKUP_SIZE STUB_BACKUP_UPLOADER

# ---------------------------------------------------------------------------
# Stubs. `mc` maps `<alias>/<bucket>/...` paths into a local directory so the
# script's cp/mirror/rm/stat/ls flow is exercised end to end. Mutation knobs
# are environment variables, which keeps each failure case one line.
# ---------------------------------------------------------------------------
cat >"${BIN}/mc" <<'STUB'
#!/usr/bin/env bash
set -uo pipefail
if [[ -n "${STUB_MC_LOG:-}" ]]; then printf 'mc %s\n' "$*" >>"${STUB_MC_LOG}"; fi
while [[ "${1:-}" == "--config-dir" ]]; do shift 2; done
cmd="${1:-}"; shift || true
store="${STUB_STORE:?STUB_STORE is required}"
is_remote() { [[ "$1" == drill/* || "$1" == drbackup/* ]]; }
rel() { printf '%s' "${1#*/}"; }
corrupt_bytes() {
  local n="${STUB_PRIMARY_SIZE:-40}"
  { head -c "$((n - 1))" /dev/zero | tr '\0' 'X'; printf '\n'; } >"$1"
}
case "${cmd}" in
  alias) [[ "${STUB_MC_ALIAS_FAIL:-0}" == "1" ]] && exit 1; exit 0 ;;
  mb)
    [[ "${1:-}" == "--ignore-existing" ]] && shift
    mkdir -p "${store}/$(rel "$1")"
    exit 0
    ;;
  ls)
    [[ "${1:-}" == "--recursive" ]] && shift
    p="${1:-}"
    if [[ "${p}" == "drill" || "${p}" == "drbackup" ]]; then
      [[ "${STUB_MC_LS_FAIL:-0}" == "1" ]] && exit 1
      exit 0
    fi
    if is_remote "${p}"; then dir="${store}/$(rel "${p}")"; else dir="${p}"; fi
    [[ -d "${dir}" ]] || exit 0
    find "${dir}" -type f -print | sort
    exit 0
    ;;
  cp)
    src="$1"; dst="$2"
    if is_remote "${src}"; then
      sfile="${store}/$(rel "${src}")"
      [[ -f "${sfile}" ]] || exit 1
      if [[ "${STUB_MC_RESTORE_CORRUPT:-}" == "primary" && "${dst}" == *primary.txt ]]; then
        corrupt_bytes "${dst}"
      else
        mkdir -p "$(dirname "${dst}")"
        cp "${sfile}" "${dst}"
      fi
      exit 0
    fi
    if is_remote "${dst}"; then
      dfile="${store}/$(rel "${dst}")"
      mkdir -p "$(dirname "${dfile}")"
      if [[ "${STUB_MC_UPLOAD_CORRUPT:-}" == "primary" && "${dst}" == *primary.txt ]]; then
        corrupt_bytes "${dfile}"
      else
        cp "${src}" "${dfile}"
      fi
      exit 0
    fi
    cp "${src}" "${dst}"
    exit 0
    ;;
  mirror)
    [[ "${1:-}" == "--overwrite" ]] && shift
    src="$1"; dst="$2"
    [[ "${STUB_MC_MIRROR_NOOP:-0}" == "1" ]] && exit 0
    if is_remote "${src}"; then
      srcdir="${store}/$(rel "${src}")"
      [[ -d "${srcdir}" ]] || exit 1
      mkdir -p "${dst}"
      cp -a "${srcdir}/." "${dst}/"
    elif is_remote "${dst}"; then
      dstdir="${store}/$(rel "${dst}")"
      mkdir -p "${dstdir}"
      if [[ "${STUB_MC_RESTORE_OMIT:-}" == "primary" ]]; then
        find "${src}" -maxdepth 1 -type f ! -name primary.txt -exec cp {} "${dstdir}/" \;
      elif [[ "${STUB_MC_RESTORE_CORRUPT:-}" == "primary" ]]; then
        cp -a "${src}/." "${dstdir}/"
        corrupt_bytes "${dstdir}/primary.txt"
      else
        cp -a "${src}/." "${dstdir}/"
      fi
    else
      mkdir -p "${dst}"
      cp -a "${src}/." "${dst}/"
    fi
    exit 0
    ;;
  rm)
    recursive=0
    while [[ "${1:-}" == "--force" || "${1:-}" == "--recursive" ]]; do
      [[ "${1}" == "--recursive" ]] && recursive=1
      shift
    done
    if is_remote "$1"; then
      # STUB_MC_RM_FAIL models the EXIT-trap cleanup only. The object restore
      # evidence also deletes one object with a non-recursive `mc rm`; that
      # must still run when cleanup is made to fail.
      [[ "${STUB_MC_RM_FAIL:-0}" == "1" && "${recursive}" == "1" ]] && exit 1
      rm -rf "${store}/$(rel "$1")"
    fi
    exit 0
    ;;
  stat)
    if is_remote "$1"; then [[ -e "${store}/$(rel "$1")" ]]; else [[ -e "$1" ]]; fi
    exit
    ;;
  *) exit 0 ;;
esac
STUB

cat >"${BIN}/psql" <<'STUB'
#!/usr/bin/env bash
set -uo pipefail
if [[ -n "${STUB_PSQL_LOG:-}" ]]; then printf 'psql %s\n' "$*" >>"${STUB_PSQL_LOG}"; fi
query=""
previous=""
for arg in "$@"; do
  if [[ "${previous}" == "-tAc" ]]; then query="${arg}"; fi
  previous="${arg}"
done
if [[ -z "${query}" ]]; then
  cat >/dev/null 2>&1 || true
  exit 0
fi
if [[ "${query}" == *"FROM files"* ]]; then
  if [[ "${STUB_PSQL_MISMATCH:-0}" == "1" ]]; then
    echo "1|deadbeef"
  elif [[ "${query}" == *backup-restore-check.txt* ]]; then
    # backup-restore-check.sh selects key|size|sha256|uploader.
    key="$(printf '%s' "${query}" | sed -n "s/.*key='\([^']*\)'.*/\1/p")"
    echo "${key}|${STUB_BACKUP_SIZE}|${STUB_BACKUP_SHA256}|${STUB_BACKUP_UPLOADER}"
  elif [[ "${query}" == *primary.txt* ]]; then
    echo "${STUB_PRIMARY_SIZE}|${STUB_PRIMARY_SHA256}"
  else
    echo "${STUB_SECONDARY_SIZE}|${STUB_SECONDARY_SHA256}"
  fi
fi
exit 0
STUB
# No-op sleep keeps the reachability retry branch fast; pg_dump/pg_restore
# stubs let the symlinked-migration regression also exercise
# backup-restore-check.sh without a real server.
cat >"${BIN}/sleep" <<'STUB'
#!/usr/bin/env bash
exit 0
STUB
cat >"${BIN}/pg_dump" <<'STUB'
#!/usr/bin/env bash
out=""
while (($#)); do
  if [[ "${1:-}" == "-f" ]]; then out="${2:-}"; shift 2; else shift; fi
done
[[ -n "${out}" ]] && printf 'stub dump\n' >"${out}"
exit 0
STUB
cat >"${BIN}/pg_restore" <<'STUB'
#!/usr/bin/env bash
exit 0
STUB
chmod +x "${BIN}/mc" "${BIN}/psql" "${BIN}/sleep" "${BIN}/pg_dump" "${BIN}/pg_restore"

DR_ARGS=()
dr() {
  local out="$1"; shift
  local -a envs=(
    "PATH=${BIN}:${PATH}"
    "RUSTCHAT_MC_BIN=${BIN}/mc"
    "RUSTCHAT_S3_ENDPOINT=http://127.0.0.1:9"
    "RUSTCHAT_S3_BUCKET=rustchat"
    "RUSTCHAT_S3_ACCESS_KEY=test-access"
    "RUSTCHAT_S3_SECRET_KEY=test-secret"
    "STUB_STORE=${STORE}"
    "STUB_MC_LOG=${TMP}/mc.log"
    "STUB_PSQL_LOG=${TMP}/psql.log"
  )
  local kv
  for kv in "$@"; do envs+=("${kv}"); done
  env -u RUSTCHAT_DR_BACKUP_DIR -u RUSTCHAT_DR_BACKUP_ENDPOINT \
    -u RUSTCHAT_DR_BACKUP_ACCESS_KEY -u RUSTCHAT_DR_BACKUP_SECRET_KEY \
    -u RUSTCHAT_DR_BACKUP_BUCKET "${envs[@]}" \
    bash "${REAL}" "${DR_ARGS[@]}" >"${out}" 2>&1
}

reset() {
  rm -rf "${STORE}"
  mkdir -p "${STORE}"
  rm -f "${TMP}/mc.log" "${TMP}/psql.log"
  DR_ARGS=()
}

# Run the database/object backup drill against the same stubs.
backup_objects() {
  local out="$1"; shift
  local -a envs=(
    "PATH=${BIN}:${PATH}"
    "PGHOST=localhost" "PGPORT=5432" "PGUSER=postgres"
    "RUSTCHAT_MC_BIN=${BIN}/mc"
    "RUSTCHAT_S3_ENDPOINT=http://127.0.0.1:9"
    "RUSTCHAT_S3_BUCKET=rustchat"
    "RUSTCHAT_S3_ACCESS_KEY=test-access"
    "RUSTCHAT_S3_SECRET_KEY=test-secret"
    "STUB_STORE=${STORE}"
    "STUB_MC_LOG=${TMP}/mc.log"
    "STUB_PSQL_LOG=${TMP}/psql.log"
  )
  local kv
  for kv in "$@"; do envs+=("${kv}"); done
  env "${envs[@]}" bash "${SCRIPT_DIR}/backup-restore-check.sh" --with-objects >"${out}" 2>&1
}

expect_rc() {
  # expect_rc <expected> <actual> <description>
  if [[ "$1" -eq "$2" ]]; then ok "$3"; else bad "$3 (expected exit $1, got $2)"; fi
}

expect_grep() {
  # expect_grep <file> <fixed string> <description>
  if grep -qF -- "$2" "$1"; then ok "$3"; else bad "$3 (missing: $2)"; fi
}

expect_no_grep() {
  if grep -qF -- "$2" "$1"; then bad "$3 (unexpected: $2)"; else ok "$3"; fi
}

# ---------------------------------------------------------------------------
# 1. Clean pass: full flow against the stubbed object store and DB.
# ---------------------------------------------------------------------------
reset
dr "${TMP}/clean.log"
rc=$?
expect_rc 0 "${rc}" "clean pass exits 0"
expect_grep "${TMP}/clean.log" "ALL CHECKS PASSED" "clean pass reports success"
expect_grep "${TMP}/clean.log" "PASS: restored primary" "clean pass verifies the primary object"
expect_grep "${TMP}/clean.log" "PASS: restored secondary" "clean pass verifies the secondary object"
expect_grep "${TMP}/clean.log" "SUMMARY: 6 checks passed, 0 failed" "clean pass prints a summary"
expect_grep "${TMP}/clean.log" "source failure injected" "clean pass deletes and corrupts source objects"

# ---------------------------------------------------------------------------
# 2-3. Argument and dry-run behaviour.
# ---------------------------------------------------------------------------
reset
DR_ARGS=(--bogus)
dr "${TMP}/args.log"
rc=$?
expect_rc 2 "${rc}" "unknown argument exits 2"
expect_grep "${TMP}/args.log" "unknown argument" "unknown argument is reported"

reset
DR_ARGS=(--dry-run)
dr "${TMP}/dry.log"
rc=$?
expect_rc 0 "${rc}" "dry run exits 0"
expect_grep "${TMP}/dry.log" "DRY RUN" "dry run prints the plan"
if [[ -e "${TMP}/mc.log" || -e "${TMP}/psql.log" ]]; then
  bad "dry run contacts no client or database"
else
  ok "dry run contacts no client or database"
fi

# ---------------------------------------------------------------------------
# 4-7. Missing configuration fails closed before any I/O.
# ---------------------------------------------------------------------------
reset
dr "${TMP}/no-endpoint.log" RUSTCHAT_S3_ENDPOINT=
rc=$?
expect_rc 1 "${rc}" "missing endpoint exits 1"
expect_grep "${TMP}/no-endpoint.log" "RUSTCHAT_S3_ENDPOINT" "missing endpoint is named"

reset
dr "${TMP}/no-bucket.log" RUSTCHAT_S3_BUCKET=
rc=$?
expect_rc 1 "${rc}" "missing bucket exits 1"
expect_grep "${TMP}/no-bucket.log" "RUSTCHAT_S3_BUCKET" "missing bucket is named"

reset
dr "${TMP}/no-secret.log" RUSTCHAT_S3_SECRET_KEY=
rc=$?
expect_rc 1 "${rc}" "missing secret key exits 1"
expect_grep "${TMP}/no-secret.log" "RUSTCHAT_S3_SECRET_KEY" "missing secret key is named"

reset
dr "${TMP}/backup-alias-partial.log" RUSTCHAT_DR_BACKUP_ENDPOINT=http://backup:9000
rc=$?
expect_rc 1 "${rc}" "incomplete second-alias backup exits 1"
expect_grep "${TMP}/backup-alias-partial.log" "RUSTCHAT_DR_BACKUP_ACCESS_KEY" \
  "incomplete second-alias backup names the missing variable"

# ---------------------------------------------------------------------------
# 8. Unreachable endpoint.
# ---------------------------------------------------------------------------
reset
dr "${TMP}/unreachable.log" STUB_MC_LS_FAIL=1
rc=$?
expect_rc 1 "${rc}" "unreachable endpoint exits 1"
expect_grep "${TMP}/unreachable.log" "unreachable or credentials rejected: drill" \
  "unreachable endpoint exercises the retry branch"
expect_no_grep "${TMP}/unreachable.log" "failed to configure mc alias" \
  "unreachable endpoint fails in mc_wait, not alias setup"

# ---------------------------------------------------------------------------
# 9. Empty backup.
# ---------------------------------------------------------------------------
reset
dr "${TMP}/empty-backup.log" STUB_MC_MIRROR_NOOP=1
rc=$?
expect_rc 1 "${rc}" "empty backup exits 1"
expect_grep "${TMP}/empty-backup.log" "backup target is empty" "empty backup is reported"

# ---------------------------------------------------------------------------
# 10. Corrupt input (uploaded source object is already corrupt).
# ---------------------------------------------------------------------------
reset
dr "${TMP}/corrupt-input.log" STUB_MC_UPLOAD_CORRUPT=primary
rc=$?
expect_rc 1 "${rc}" "corrupt source input exits 1"
expect_grep "${TMP}/corrupt-input.log" "backup primary: checksum mismatch" \
  "corrupt source input is reported as a checksum mismatch"

# ---------------------------------------------------------------------------
# 11. Missing object after restore.
# ---------------------------------------------------------------------------
reset
dr "${TMP}/missing-object.log" STUB_MC_RESTORE_OMIT=primary
rc=$?
expect_rc 1 "${rc}" "missing restored object exits 1"
expect_grep "${TMP}/missing-object.log" "object was not restored from backup: primary" \
  "missing restored object is reported"

# ---------------------------------------------------------------------------
# 12. Checksum mismatch after restore.
# ---------------------------------------------------------------------------
reset
dr "${TMP}/checksum.log" STUB_MC_RESTORE_CORRUPT=primary
rc=$?
expect_rc 1 "${rc}" "restored checksum mismatch exits 1"
expect_grep "${TMP}/checksum.log" "restored primary: checksum mismatch" \
  "restored checksum mismatch is reported"

# ---------------------------------------------------------------------------
# 13. Mismatched files row.
# ---------------------------------------------------------------------------
reset
dr "${TMP}/db-mismatch.log" STUB_PSQL_MISMATCH=1
rc=$?
expect_rc 1 "${rc}" "files-row mismatch exits 1"
expect_grep "${TMP}/db-mismatch.log" "files row mismatch" "files-row mismatch is reported"

# ---------------------------------------------------------------------------
# 14-15. A symlinked migration is applied by both drills, not validated by the
# filename guard and then dropped from the apply list.
# ---------------------------------------------------------------------------
SYM_MIGRATIONS="${TMP}/symlinked-migrations"
mkdir -p "${SYM_MIGRATIONS}"
printf 'SELECT 1;\n' >"${TMP}/symlink-target.sql"
printf 'SELECT 2;\n' >"${SYM_MIGRATIONS}/0001_base.sql"
ln -sfn "${TMP}/symlink-target.sql" "${SYM_MIGRATIONS}/0002_symlinked.sql"

reset
dr "${TMP}/symlink-dr.log" "MIGRATIONS_DIR=${SYM_MIGRATIONS}"
rc=$?
expect_rc 0 "${rc}" "DR drill accepts a symlinked migration"
if grep -q -- "0002_symlinked.sql" "${TMP}/psql.log"; then
  ok "DR drill applies the symlinked migration"
else
  bad "DR drill applies the symlinked migration (psql -f not observed)"
fi

reset
env PATH="${BIN}:${PATH}" PGHOST=localhost PGPORT=5432 PGUSER=postgres \
  MIGRATIONS_DIR="${SYM_MIGRATIONS}" STUB_PSQL_LOG="${TMP}/psql.log" \
  bash "${SCRIPT_DIR}/backup-restore-check.sh" >"${TMP}/symlink-backup.log" 2>&1
rc=$?
expect_rc 0 "${rc}" "backup/restore check accepts a symlinked migration"
if grep -q -- "0002_symlinked.sql" "${TMP}/psql.log"; then
  ok "backup/restore check applies the symlinked migration"
else
  bad "backup/restore check applies the symlinked migration (psql -f not observed)"
fi

# ---------------------------------------------------------------------------
# 16-18. --with-objects removes its unique drill prefix on success and on
# failure; a cleanup failure warns without changing the drill result.
# ---------------------------------------------------------------------------
reset
backup_objects "${TMP}/backup-objects.log"
rc=$?
expect_rc 0 "${rc}" "backup --with-objects succeeds"
if grep -qF -- "rm --recursive --force drill/rustchat/drills/e5-t5a-" "${TMP}/mc.log"; then
  ok "backup drill issues mc rm for its unique drill prefix"
else
  bad "backup drill issues mc rm for its unique drill prefix"
fi
if find "${STORE}" -path '*drills/e5-t5a-*' -type f -print -quit | grep -q .; then
  bad "backup drill leaves no object under its drill prefix"
else
  ok "backup drill leaves no object under its drill prefix"
fi

reset
backup_objects "${TMP}/backup-fail-clean.log" STUB_PSQL_MISMATCH=1
rc=$?
expect_rc 1 "${rc}" "backup drill failure still exits 1 after object cleanup"
if find "${STORE}" -path '*drills/e5-t5a-*' -type f -print -quit | grep -q .; then
  bad "failed backup drill also removes its drill prefix"
else
  ok "failed backup drill also removes its drill prefix"
fi

reset
backup_objects "${TMP}/backup-cleanup-fail.log" STUB_PSQL_MISMATCH=1 STUB_MC_RM_FAIL=1
rc=$?
expect_rc 1 "${rc}" "cleanup failure does not turn a failed drill into success"
expect_grep "${TMP}/backup-cleanup-fail.log" "WARN: failed to remove drill objects" \
  "cleanup failure warns without masking the failure"

reset
backup_objects "${TMP}/backup-cleanup-warn.log" STUB_MC_RM_FAIL=1
rc=$?
expect_rc 0 "${rc}" "cleanup failure does not fail a successful drill"
expect_grep "${TMP}/backup-cleanup-warn.log" "WARN: failed to remove drill objects" \
  "successful drill reports the cleanup warning"

# ---------------------------------------------------------------------------
# 19. The DR drill must not leave its drill prefix behind either.
# ---------------------------------------------------------------------------
reset
dr "${TMP}/cleanup.log"
rc=$?
expect_rc 0 "${rc}" "cleanup run exits 0"
if find "${STORE}" -path '*dr-drill*' -type f -print -quit | grep -q .; then
  bad "cleanup removes the drill prefix from object storage"
else
  ok "cleanup removes the drill prefix from object storage"
fi

echo
echo "SUMMARY: ${PASS} passed, ${FAIL} failed"
[[ "${FAIL}" -eq 0 ]]
