# Backup and Restore

This guide defines RustChat's recovery targets, the daily backup job that meets
them, and the restore procedure. It is the canonical disaster-recovery
document; the operational steps are repeated in the
[Operations Runbook](../operations/runbook.md#backup-and-restore).

## Scope

| Data | Backed up by | Loss impact |
|---|---|---|
| PostgreSQL | `pg_dump -Fc` (the daily job below) | Messages, channels, users, permissions, and the `files` metadata rows |
| RustFS / S3 object bucket | `mc mirror` (the daily job below) | Uploaded file bytes (attachments, avatars, knowledge documents) |
| `.env`, TLS keys, reverse-proxy config | your secret manager / configuration backup | The deployment cannot start with the wrong secrets; they are **not** inside the dumps |

Redis holds only cache, sessions and pub/sub state. It rebuilds from PostgreSQL
and needs no backup.

## Recovery targets (RPO / RTO)

| Target | Value | What it assumes |
|---|---|---|
| **RPO** | **24 hours** | The daily job in this guide runs **both** legs — the database dump **and** the object mirror — and the most recent run succeeded |
| **RTO** | **1 hour** | The restore procedure below, with the backup set already reachable from the recovery host and the pinned images pullable |

These are conditional, not automatic:

- **RPO 24 hours requires both legs.** Compose ships no backup sidecar, cron
  entry or scheduler. The 24-hour RPO holds only while the operator-supplied
  daily job below runs the `pg_dump -Fc` **and** the `mc mirror` together and
  exits successfully. A job that dumps only the database leaves uploaded file
  bytes with **no declared RPO**; a failed or skipped run extends the real RPO
  to the age of the last successful run. Alert when the last success marker is
  older than 26 hours (the job writes one).
- **RTO 1 hour covers the restore, not disaster logistics.** It is the budget for
  the documented procedure: start the dependency services, restore the database,
  restore the objects, run the reference verification, and pass
  `/api/v1/health/ready`. It assumes the backup set is already reachable from
  the recovery host and the pinned images are pullable; fetching an off-site
  copy or building a new host is
  **outside** this hour and must be measured separately in an exercise. The
  drills prove the procedure is correct, not that it fits an hour on your data
  volume: record the wall-clock restore time when you rehearse against
  production-sized data, and re-measure after large growth.
- **Database-only restores are not RPO-compliant.** Restoring PostgreSQL without
  the matching object snapshot leaves `files` rows pointing at missing bytes.

### Point-in-time recovery (PITR)

**PITR is not shipped.** The Compose files run PostgreSQL with the image defaults
(no `archive_mode`, no `archive_command`, no WAL volume), so the recovery
granularity is the last dump — at best the 24-hour RPO above.

An operator who needs a recovery point newer than the last dump must supply WAL
archiving themselves:

- `wal_level = replica` (or `logical`), `archive_mode = on`, and a durable
  `archive_command`/`archive_library` target — plus a volume for the WAL archive,
  which the shipped Compose file does not define;
- periodic base backups (`pg_basebackup`) alongside the archived WAL;
- retention for WAL segments that covers the longest recovery window you
  promise;
- a restore procedure using `restore_command` and `recovery_target_time`, which
  must be rehearsed before you claim a PITR RPO.

Until that is in place, do not claim a recovery point better than the daily
dump. Archive WAL off the host as well: WAL on the same disk as `PGDATA` does not
survive host loss.

## Reaching the data services

`docker-compose.prod.yml` publishes only the web frontend (`8080`) and the calls
media ports (`8443`). PostgreSQL, Redis and RustFS have **no host port**: they
are reachable only on the Compose network as `postgres:5432` and
`http://rustfs:9000`. A host-side `psql`/`mc` pointing at `localhost` therefore
cannot reach them.

Run every command that needs those services from a one-off client container
attached to the project network. The image is the digest-pinned PostgreSQL 16
client used by the recovery evidence:

```bash
cd /opt/rustchat
export COMPOSE_FILE="docker-compose.prod.yml"

# Project name: Compose defaults to the directory name. Container names are
# <project>-<service>-1 and the network is <project>_default.
docker compose -f "$COMPOSE_FILE" ps
docker network ls | grep -F _default

export PROJECT="${COMPOSE_PROJECT_NAME:-$(basename "$PWD")}"
export NETWORK="${PROJECT}_default"
export CLIENT_IMAGE="mirror.gcr.io/pgvector/pgvector:pg16@sha256:e6d8e5e37ceb25639628e11ca011b90ff6f2b7beb9c2698b2575f3b0038a4c30"

# Export the deployment's variables (S3 keys, bucket, Postgres password).
# Run this in an interactive shell only; the scheduled job loads them as
# described below.
set -a; . ./.env; set +a

# Inside the network the endpoint is the RustFS service, not the value in
# .env (which points at the browser/API-facing URL).
export S3_ENDPOINT_INTERNAL="http://rustfs:9000"
export BUCKET="${RUSTCHAT_S3_BUCKET:-rustchat-uploads}"
```

Every example below runs with those variables exported and uses:

- `PGHOST=postgres`, `PGPORT=5432`, `PGUSER=rustchat`,
  `PGPASSWORD="$POSTGRES_PASSWORD"` for the database;
- `RUSTCHAT_S3_ENDPOINT="$S3_ENDPOINT_INTERNAL"`, the bucket and keys from
  `.env`;
- `--entrypoint bash "$CLIENT_IMAGE"` in a one-off container on that network,
  mounting the repository at `/work` (drill scripts) or a snapshot directory at
  `/backup` (mirror/restore).

The database dump/restore commands use `docker compose exec`, which works from
the host because it enters the container. The drill scripts download and verify
their **own pinned `mc`** inside the client container, so they need no host `mc`.

## Prerequisites: the pinned `mc` client

Every object example in this repository uses **`mc`** — the single supported
object-storage tool path. Scheduled jobs and off-site copies run the same pinned
release as the drill scripts, so operators and CI behave identically:

```bash
# Same release and checksum as scripts/backup-restore-check.sh and
# scripts/dr-consistency-check.sh. Install it on the host for the daily job
# (it is bind-mounted into the client container) and for off-site copies.
MC_RELEASE="RELEASE.2025-08-13T08-35-41Z"
curl -fsSL -o /usr/local/bin/mc \
  "https://github.com/minio/mc/releases/download/${MC_RELEASE}/mc.linux-amd64.${MC_RELEASE}"
echo "01f866e9c5f9b87c2b09116fa5d7c06695b106242d829a8bb32990c00312e891  /usr/local/bin/mc" \
  | sha256sum -c -
chmod +x /usr/local/bin/mc

# arm64: use mc.linux-arm64.${MC_RELEASE} with
# 14c8c9616cfce4636add161304353244e8de383b2e2752c0e9dad01d4c27c12c
```

`RUSTCHAT_MC_BIN` points the drill scripts at an already-installed binary
instead of their download. Because the scripts run in the client container, the
path must exist **inside** it; mount the binary and set the variable:

```bash
# Air-gapped / offline drill run
docker run --rm --network "$NETWORK" \
  -v "$PWD:/work:ro" -w /work \
  -v /usr/local/bin/mc:/opt/mc:ro \
  -e RUSTCHAT_MC_BIN=/opt/mc \
  -e PGHOST=postgres -e PGPORT=5432 -e PGUSER=rustchat \
  -e PGPASSWORD="$POSTGRES_PASSWORD" \
  -e RUSTCHAT_S3_ENDPOINT="$S3_ENDPOINT_INTERNAL" \
  -e RUSTCHAT_S3_BUCKET="$BUCKET" \
  -e RUSTCHAT_S3_ACCESS_KEY -e RUSTCHAT_S3_SECRET_KEY \
  --entrypoint bash "$CLIENT_IMAGE" \
  scripts/backup-restore-check.sh --with-objects
```

## The daily backup job

Install this as a systemd timer (recommended) or a cron entry on the Compose
host. It fails closed: any failed leg exits non-zero before the success marker
is written.

### Environment loading

Compose reads `.env` itself for the containers, but it does **not** export those
variables to your shell or to cron. The job needs `RUSTCHAT_S3_ACCESS_KEY`,
`RUSTCHAT_S3_SECRET_KEY`, `RUSTCHAT_S3_BUCKET` and `POSTGRES_PASSWORD`, so load
them explicitly.

Systemd is preferred because it loads the file without a shell and supports
timers:

```ini
# /etc/systemd/system/rustchat-backup.service
[Unit]
Description=RustChat daily backup (database + objects)
Wants=docker.service
After=docker.service

[Service]
Type=oneshot
User=root
# The service reads the same file Compose uses (simple KEY=value lines).
EnvironmentFile=/opt/rustchat/.env
ExecStart=/opt/rustchat/scripts/backup.sh
```

```ini
# /etc/systemd/system/rustchat-backup.timer
[Unit]
Description=Run the RustChat backup daily

[Timer]
OnCalendar=*-*-* 02:00:00 UTC
Persistent=true

[Install]
WantedBy=timers.target
```

```bash
systemctl daemon-reload
systemctl enable --now rustchat-backup.timer
```

For cron, wrap the script so the file is exported safely (cron runs no login
shell and has a minimal `PATH`):

```bash
#!/usr/bin/env bash
# /opt/rustchat/scripts/backup-cron.sh — chmod 700
set -euo pipefail
set -a
. /opt/rustchat/.env
set +a
export PATH="/usr/local/bin:/usr/bin:/bin"
exec /opt/rustchat/scripts/backup.sh
```

```bash
# Daily at 02:00 UTC
0 2 * * * /opt/rustchat/scripts/backup-cron.sh >> /var/log/rustchat-backup.log 2>&1
```

**The `.env` file holds secrets** (`POSTGRES_PASSWORD`, S3 and JWT keys). Keep it
owner-readable only (`chmod 600 .env`, owned by the service user/root) and the
directory `chmod 700`. Do not put it in the object bucket or a world-readable
backup. If your `.env` relies on Compose `${VAR}` interpolation or multi-line
values, use the shell wrapper above — systemd's `EnvironmentFile` does not
perform interpolation.

### The job script

The default job **quiesces writes** for the duration of the dump and object
mirror: it stops the `backend` service and starts it again on exit. The frontend
and push-proxy may stay up, but API requests fail while the backend is down, so
run the job in a quiet window. A running backend can reconnect mid-dump, upload
an object after the database dump was taken, or commit a `files` row that the
mirror never sees; the resulting recovery point would not be internally
consistent.

If a nightly stop is unacceptable, set `QUIESCE=false` to run online. Online
mode is **crash-consistent, not application-consistent**: the dump and the
mirror are taken at different instants. The job therefore reconciles the
`files` keys in the dumped database against the mirrored object keys and
refuses to write `last-success` on any mismatch. A mismatch means take another
recovery point (or quiesce); it is not a snapshot to trust. Even when
reconciliation passes, a concurrent upload can be missing its bytes, which is
why quiescing is the default recommendation.

```bash
#!/usr/bin/env bash
# /opt/rustchat/scripts/backup.sh
set -euo pipefail

COMPOSE_FILE="${COMPOSE_FILE:-/opt/rustchat/docker-compose.prod.yml}"
BACKUP_ROOT="${BACKUP_ROOT:-/backups/rustchat}"
RETENTION_DAYS="${RETENTION_DAYS:-14}"
QUIESCE="${QUIESCE:-true}"
BUCKET="${RUSTCHAT_S3_BUCKET:-rustchat-uploads}"
S3_ENDPOINT_INTERNAL="${S3_ENDPOINT_INTERNAL:-http://rustfs:9000}"
PROJECT="${COMPOSE_PROJECT_NAME:-$(basename "$(cd "$(dirname "${COMPOSE_FILE}")" && pwd)")}"
NETWORK="${NETWORK:-${PROJECT}_default}"
CLIENT_IMAGE="${CLIENT_IMAGE:-mirror.gcr.io/pgvector/pgvector:pg16@sha256:e6d8e5e37ceb25639628e11ca011b90ff6f2b7beb9c2698b2575f3b0038a4c30}"
MC_BIN="${MC_BIN:-$(command -v mc || true)}"
STAMP="$(date -u +%Y%m%dT%H%M%SZ)"
DB_DIR="${BACKUP_ROOT}/db"
OBJ_DIR="${BACKUP_ROOT}/objects/${STAMP}"

[[ -n "${MC_BIN}" && -x "${MC_BIN}" ]] \
  || { echo "pinned mc not found; see the prerequisites" >&2; exit 1; }

umask 077
mkdir -p "${DB_DIR}" "${OBJ_DIR}/${BUCKET}" "${BACKUP_ROOT}"

backend_stopped=false
restart_backend() {
  local status=$?
  if [[ "${backend_stopped}" == "true" ]]; then
    # Always restore service, even when the backup itself failed, without
    # masking the backup's exit status.
    docker compose -f "${COMPOSE_FILE}" start backend >/dev/null \
      || echo "WARN: failed to restart backend after the backup" >&2
  fi
  return "${status}"
}
trap restart_backend EXIT

# 1. Quiesce application writes (default). PostgreSQL and RustFS stay up so the
#    dump and the object mirror are taken from the same quiescent state.
if [[ "${QUIESCE}" == "true" ]]; then
  if docker compose -f "${COMPOSE_FILE}" ps --services --filter status=running \
    | grep -qx backend; then
    docker compose -f "${COMPOSE_FILE}" stop backend
    backend_stopped=true
    echo "quiesced: backend stopped for the duration of the backup"
  fi
fi

# 2. Database: custom format via the Compose service. `exec` enters the
#    container, so the unpublished port is not involved.
DB_FILE="${DB_DIR}/rustchat-${STAMP}.dump"
docker compose -f "${COMPOSE_FILE}" exec -T postgres \
  pg_dump -U rustchat -Fc -d rustchat > "${DB_FILE}"
test -s "${DB_FILE}"

# 3. Objects: RustFS is not published either, so mirror from inside the
#    Compose network with the pinned mc binary bind-mounted from the host.
docker run --rm --network "${NETWORK}" \
  -v "${OBJ_DIR}:/backup" \
  -v "${MC_BIN}:/usr/local/bin/mc:ro" \
  -e RUSTCHAT_S3_ENDPOINT="${S3_ENDPOINT_INTERNAL}" \
  -e RUSTCHAT_S3_ACCESS_KEY \
  -e RUSTCHAT_S3_SECRET_KEY \
  -e BUCKET="${BUCKET}" \
  --entrypoint bash "${CLIENT_IMAGE}" -c '
    set -euo pipefail
    mc alias set rustfs "$RUSTCHAT_S3_ENDPOINT" "$RUSTCHAT_S3_ACCESS_KEY" \
      "$RUSTCHAT_S3_SECRET_KEY" --api S3v4 --path on >/dev/null
    mc mirror --overwrite "rustfs/${BUCKET}" "/backup/${BUCKET}"
    mc ls --recursive --json "rustfs/${BUCKET}" \
      | wc -l | tr -d "[:space:]" > /backup/.source-count
  '

# 4. Verify the destination against the source. An empty bucket is a valid
#    snapshot (a new deployment with no uploads yet), so 0 == 0 passes; a
#    failed transfer aborts under `set -e` before the marker.
source_count="$(cat "${OBJ_DIR}/.source-count")"
object_count="$(find "${OBJ_DIR}/${BUCKET}" -type f | wc -l | tr -d '[:space:]')"
if [[ "${object_count}" != "${source_count}" ]]; then
  echo "object mirror incomplete: ${object_count}/${source_count} files" >&2
  exit 1
fi

# 5. Reconcile the dump's files rows with the mirrored object keys. This is the
#    guard for online mode and also catches a half-empty local snapshot; a
#    matching count alone cannot detect a swapped or missing object. Every row
#    that references S3 must have its object in the snapshot. Orphan objects
#    (an interrupted upload left an object without a row) are reported, not
#    fatal: they do not make the recovery point incomplete and retention
#    cleans them up, so refusing to back up would be a self-inflicted outage.
docker compose -f "${COMPOSE_FILE}" exec -T postgres \
  psql -U rustchat -d rustchat -Atc \
  "SELECT key FROM files WHERE backend = 's3' ORDER BY key" \
  | LC_ALL=C sort > "${OBJ_DIR}/.db-keys"
( cd "${OBJ_DIR}/${BUCKET}" && find . -type f -printf '%P\n' | LC_ALL=C sort ) \
  > "${OBJ_DIR}/.object-keys"
comm -23 "${OBJ_DIR}/.db-keys" "${OBJ_DIR}/.object-keys" \
  > "${OBJ_DIR}/.missing-objects"
if [[ -s "${OBJ_DIR}/.missing-objects" ]]; then
  sed -n '1,40p' "${OBJ_DIR}/.missing-objects" >&2
  echo "files rows reference objects missing from the snapshot; refusing this recovery point" >&2
  exit 1
fi
comm -13 "${OBJ_DIR}/.db-keys" "${OBJ_DIR}/.object-keys" \
  > "${OBJ_DIR}/.orphan-objects"
orphan_count="$(wc -l < "${OBJ_DIR}/.orphan-objects" | tr -d '[:space:]')"
if [[ "${orphan_count}" != "0" ]]; then
  echo "note: ${orphan_count} object(s) have no files row (orphans; not fatal)"
fi

# 6. Manifest: the dump checksum and the reconciled destination count.
{
  echo "stamp=${STAMP}"
  echo "database=$(basename "${DB_FILE}")"
  echo "database_sha256=$(sha256sum "${DB_FILE}" | cut -d' ' -f1)"
  echo "bucket=${BUCKET}"
  echo "object_count=${object_count}"
  echo "quiesced=${QUIESCE}"
} > "${BACKUP_ROOT}/manifest-${STAMP}.txt"
cp "${BACKUP_ROOT}/manifest-${STAMP}.txt" "${BACKUP_ROOT}/manifest-latest.txt"

# 7. Off-site copy: the same database + object pairing, outside this failure
#    domain. Each recovery point gets its own timestamped prefix so an older
#    point is never overwritten. `--remove` makes the mirror authoritative for
#    that prefix, so an object deleted at the source does not linger off-site.
#    `offsite` is a second mc alias (https:// endpoint) configured on the host.
mc cp "${DB_FILE}" "offsite/rustchat-db/${STAMP}/"
mc mirror --overwrite --remove "${OBJ_DIR}/${BUCKET}" \
  "offsite/rustchat-objects/${STAMP}/${BUCKET}"
mc cp "${BACKUP_ROOT}/manifest-${STAMP}.txt" \
  "offsite/rustchat-manifests/${STAMP}.txt"

# 8. Local retention only. Off-site history is not pruned here; enforce weekly
#    and monthly retention with the target's lifecycle policy (see Retention
#    requirements). The newest point is today's and is never selected.
find "${DB_DIR}" -type f -name 'rustchat-*.dump' \
  -mtime "+${RETENTION_DAYS}" -delete
find "${BACKUP_ROOT}/objects" -mindepth 1 -maxdepth 1 -type d \
  -mtime "+${RETENTION_DAYS}" -exec rm -rf {} +

# 9. Success marker for monitoring (alert when older than 26 hours). It is
#    written only after every leg above succeeded.
date -u +%Y-%m-%dT%H:%M:%SZ > "${BACKUP_ROOT}/last-success"
```

A full object snapshot per day is simple but storage-hungry. For large buckets,
mirror RustFS directly to a second backup bucket
(`mc mirror --overwrite "rustfs/${BUCKET}" "backup/${BUCKET}"`) and rely on that
provider's versioning and lifecycle rules for retention. Either way the **same
day's database dump and object snapshot** form one recovery point; keep them in
the same retention policy.

If the job runs as a non-root user, add `--user "$(id -u):$(id -g)"` to the
`docker run` command so the mirrored files are owned by that user.

## Retention requirements

The sample job implements **local retention only**. Off-site retention is a
policy you must configure on the off-site target: the job cannot know which
daily points are your weekly/monthly keepers.

- **Implemented on the host:** the job deletes local dump files and object
  snapshot directories older than `RETENTION_DAYS` (default 14) and never
  selects today's point. Do not go below 7 days: one week covers a fault
  discovered on Monday morning after a bad Friday release.
- **Off-site recovery points are append-only:** every run writes a new
  timestamped prefix (`rustchat-db/<stamp>/`,
  `rustchat-objects/<stamp>/<bucket>/`, and `rustchat-manifests/<stamp>.txt`)
  and never overwrites an older one. The job does **not** delete off-site
  history; without a lifecycle policy that target grows without bound.
- **Weekly/monthly off-site retention must be enforced separately**, for
  example 4 weekly and 3 monthly points (12 months where regulation requires
  it). Use one of:
  - the target's lifecycle rules (for example an S3 lifecycle policy on the
    `rustchat-db/` and `rustchat-objects/` prefixes that expires non-keeper
    objects), or
  - `mc ilm` where the provider supports prefix-scoped lifecycle rules, or
  - a reviewed operator prune that keeps the newest point in each weekly and
    monthly bucket and removes the rest.
  After the first month, prove the policy with
  `mc ls --recursive offsite/rustchat-db/` and
  `mc ls --recursive offsite/rustchat-objects/`; do not claim retention the
  target does not show.
- **Never prune the newest recovery point**, even when it is older than the
  policy: an ageing backup is a signal to fix the job, not to delete evidence.
- **PostgreSQL WAL** (only if you added PITR): retain enough segments to cover
  the longest promised recovery window, in the same off-site location as the
  base backups.

## Encryption requirements

A dump contains message history, password hashes, invite tokens and file
metadata; the object snapshot contains the raw attachments. Treat both as
production secrets.

- **At rest, local:** keep `BACKUP_ROOT` on an encrypted volume (LUKS, or the
  cloud provider's encrypted block storage). The job sets `umask 077`, but file
  permissions are not encryption.
- **At rest, off-site:** use an S3-compatible target with provider-side
  encryption (SSE) enabled, or an encrypted filesystem. For file-based copies
  encrypt explicitly, for example:
  `age -r "$RUSTCHAT_BACKUP_AGE_RECIPIENT" -o rustchat-${STAMP}.dump.age rustchat-${STAMP}.dump`
  (GPG or a KMS equivalent is fine). Keep the decryption key outside the backup
  store.
- **In transit:** the off-site endpoint must be `https://` — never pass
  `--insecure` to `mc` on a backup path. Off-host copies use TLS or SSH
  (`rsync -e ssh`, or `mc mirror` to an `https://` endpoint). Inside the Compose
  network the client container talks to `rustfs:9000` on the private bridge, and
  `pg_dump` runs over the container's local socket, so neither crosses a network.
- **Keys:** the backup host holds `RUSTCHAT_S3_ACCESS_KEY` /
  `RUSTCHAT_S3_SECRET_KEY` (and the encryption recipient/key). Scope them to the
  backup bucket and rotation schedule; `.env` itself is backed up through your
  secret manager, never inside the object bucket.

## Off-site copy requirements

The host-local backup does not survive host loss, disk loss or ransomware on
that host.

- Keep **at least one copy in a different failure domain** (another host,
  provider or region), written by every successful daily run, with the same
  database + object pairing.
- The off-site copy must be **readable by the restore procedure**: same `-Fc`
  dump and same object keys, so the procedure below works unchanged.
- **Quarterly, restore from the off-site copy**, not from the local one. A copy
  that has never been read back is an assumption, not a backup.
- Record the off-site retrieval time. It is excluded from the 1-hour RTO above,
  so a disaster that needs it has a longer real recovery time — measure and
  publish that number if you rely on it.

## Verification requirements

| Frequency | Check | Command |
|---|---|---|
| Every run | Dump non-empty; the object mirror succeeds; `files` keys match the mirrored object keys (0 == 0 is a valid empty bucket); manifest written | the daily job above |
| Weekly | Dump restores into a fresh database **and** an object round trip | `scripts/backup-restore-check.sh --with-objects` |
| Quarterly | Mirror → delete source → restore from backup → verify checksums and `files` rows | `scripts/dr-consistency-check.sh` |
| Quarterly | Restore from the **off-site** copy | the restore procedure below |

Both drills create their own scratch database and a unique prefix **inside the
bucket you point them at**: `drills/e5-t5a-<pid>-<timestamp>/` for
`backup-restore-check.sh --with-objects` and `dr-drill/<pid>/` for
`dr-consistency-check.sh`. They never open or modify the live `rustchat`
database or any existing object, but the writes are real and transient: both
remove their prefix on exit (success or failure); `backup-restore-check.sh`
warns if removal fails, while `dr-consistency-check.sh` ignores teardown errors,
so check for a leftover `dr-drill/` prefix after an interrupted run. Prefer a **separate
drill/backup bucket** so a drill's transient writes never land in the
production bucket.

Run the drills through the client container on the Compose network (the service
names are `postgres` and `rustfs`):

```bash
# Weekly: dump -> fresh database + object round trip.
docker run --rm --network "$NETWORK" \
  -v "$PWD:/work:ro" -w /work \
  -e PGHOST=postgres -e PGPORT=5432 -e PGUSER=rustchat \
  -e PGPASSWORD="$POSTGRES_PASSWORD" \
  -e RUSTCHAT_S3_ENDPOINT="$S3_ENDPOINT_INTERNAL" \
  -e RUSTCHAT_S3_BUCKET="$BUCKET" \
  -e RUSTCHAT_S3_ACCESS_KEY -e RUSTCHAT_S3_SECRET_KEY \
  --entrypoint bash "$CLIENT_IMAGE" \
  scripts/backup-restore-check.sh --with-objects

# Quarterly: mirror -> delete source -> restore -> verify.
docker run --rm --network "$NETWORK" \
  -v "$PWD:/work:ro" -w /work \
  -e PGHOST=postgres -e PGPORT=5432 -e PGUSER=rustchat \
  -e PGPASSWORD="$POSTGRES_PASSWORD" \
  -e RUSTCHAT_S3_ENDPOINT="$S3_ENDPOINT_INTERNAL" \
  -e RUSTCHAT_S3_BUCKET="$BUCKET" \
  -e RUSTCHAT_S3_ACCESS_KEY -e RUSTCHAT_S3_SECRET_KEY \
  --entrypoint bash "$CLIENT_IMAGE" \
  scripts/dr-consistency-check.sh
```

The scripts install and checksum-verify their pinned `mc` and create the bucket
idempotently (`mc mb --ignore-existing`). To prove the mirror against the real
off-site store, add `RUSTCHAT_DR_BACKUP_ENDPOINT`/`..._ACCESS_KEY`/`..._SECRET_KEY`/`..._BUCKET`,
or mount a directory and set `RUSTCHAT_DR_BACKUP_DIR=/backup` with
`-v /backups/drill:/backup`.

### Measured drill result (2026-12-14)

Both drills were executed from the pinned `pgvector/pgvector:pg16` client container
(Docker Hub reference; the `mirror.gcr.io` path above resolves to the same digest),
with PostgreSQL 16.16, digest-pinned RustFS
`1.0.0-alpha.99@sha256:103dd40b84d5aa3d5ab02f3a693797eb1d14cb842554b222dfbb589f364aa47f`,
and the `mc` release the script installs itself; the schema was at 96
migrations. Docker was unavailable on the drill machine, so the run used podman
on an equivalent bridge network; podman's network DNS was disabled there and the
two service names were supplied with `--add-host` (same `PGHOST=postgres` and
`http://rustfs:9000` inside the container). Compose's own network resolves those
names without the flag:

- `scripts/dr-consistency-check.sh` — `SUMMARY: 6 checks passed, 0 failed`:
  seeded scratch database rows, seeded source objects, backup mirror with
  matching size/sha256, injected source failure (primary deleted, secondary
  corrupted), and both restored objects verified against their size/sha256 and
  `files` rows.
- `scripts/backup-restore-check.sh --with-objects` — 332K custom-format dump
  restored into a fresh database; identical schema, 96 `_sqlx_migrations` rows
  with matching checksums, identical row counts/content checksums for the 8
  seeded tables, no dangling rows; the 40-byte drill object
  (`sha256 4bce1efe6d0c6a3957474b6b6435e675b30a6b399d9108314a8318998e12fefb`)
  came back with a matching size, sha256 and `files` row —
  `ALL CHECKS PASSED`.

CI and nightly run the same drills rather than a simulation:

- `ci.yml` `Backup Restore` (path-filtered: migrations, the drill scripts or the
  workflow) runs the database-free drill tests and
  `scripts/backup-restore-check.sh --with-objects` against a tag-pinned
  PostgreSQL 16 image and the digest-pinned RustFS service container.
- `nightly.yml` `DR Drill` runs on every scheduled `main` run, without a path
  filter, and uploads the log, summary and mirrored backup as an artifact.
- `release.yml` `Restore Evidence (P006)` runs
  `scripts/backup-restore-check.sh --with-objects` on the exact tagged commit;
  image publication and the GitHub Release depend on it.

Those jobs are evidence from the workflow definitions and only count when the
run is green; this document does not assert a CI result that was not observed.
`docs/development/ci-gates.md` records the gate wiring.

## Restore procedure: database → objects → reference verification

Run the steps in this order. The live database is not touched until a scratch
restore has passed its smoke checks, and the application stays stopped for the
whole procedure: a running backend can reconnect between the drop and the
rename, and its startup migrations would race the restore.

**0. Prepare the host and preflight the recovery point**

```bash
cd /opt/rustchat
# .env restored from your secret manager; images pinned to the release you are
# recovering (RUSTCHAT_VERSION).
DUMP=/backups/rustchat/db/rustchat-YYYYMMDDTHHMMSSZ.dump
SNAPSHOT_TS=YYYYMMDDTHHMMSSZ

# Preflight BOTH legs before any destructive command. `pg_restore --list`
# reads the archive header over stdin and fails on a truncated or corrupt
# custom-format dump; it never connects to PostgreSQL.
test -s "$DUMP"
docker compose -f docker-compose.prod.yml exec -T postgres \
  pg_restore --list < "$DUMP" > /dev/null
test -d "/backups/rustchat/objects/${SNAPSHOT_TS}/${BUCKET}" \
  || { echo "object snapshot ${SNAPSHOT_TS} is missing" >&2; exit 1; }

# Stop the WHOLE application before restoring, then start only the
# dependencies. A running backend reconnects and writes mid-restore.
docker compose -f docker-compose.prod.yml pull
docker compose -f docker-compose.prod.yml stop backend frontend push-proxy
docker compose -f docker-compose.prod.yml up -d --wait postgres rustfs
```

`postgres` and `rustfs` are the Compose service names. `--wait` blocks until
both healthchecks pass, so the restore never races a booting database.

**1. Restore into a scratch database and smoke-check it**

```bash
# Never drop the live database before the dump has restored and passed its
# checks. `rustchat_restore` is scratch: replace it on every attempt.
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d postgres -c \
  "DROP DATABASE IF EXISTS rustchat_restore;"
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d postgres -c \
  "CREATE DATABASE rustchat_restore OWNER rustchat TEMPLATE template0;"
docker compose -f docker-compose.prod.yml exec -T postgres \
  pg_restore -U rustchat -d rustchat_restore --no-owner --no-privileges --exit-on-error \
  < "$DUMP"

# Smoke-check the restored copy before the swap. The counts must be non-zero
# for an existing deployment.
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d rustchat_restore -Atc "SELECT 1"
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d rustchat_restore -Atc \
  "SELECT count(*) FROM _sqlx_migrations"
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d rustchat_restore -Atc \
  "SELECT count(*) FROM users"
```

Only after the scratch restore and smoke checks pass, swap it into place. This
is the first destructive step:

```bash
# Terminate connections to the live database, drop it, and rename the verified
# scratch database into place.
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d postgres -c \
  "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = 'rustchat' AND pid <> pg_backend_pid();"
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d postgres -c \
  "DROP DATABASE IF EXISTS rustchat;"
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d postgres -c \
  "ALTER DATABASE rustchat_restore RENAME TO rustchat;"
```

**2. Objects**

```bash
# SNAPSHOT is the objects/<timestamp> directory that matches the dump. The
# preflight above already proved it exists; keep the same timestamp as the dump.
SNAPSHOT=/backups/rustchat/objects/YYYYMMDDTHHMMSSZ
docker run --rm --network "$NETWORK" \
  -v "${SNAPSHOT}:/backup:ro" \
  -v "$(command -v mc):/usr/local/bin/mc:ro" \
  -e RUSTCHAT_S3_ENDPOINT="$S3_ENDPOINT_INTERNAL" \
  -e RUSTCHAT_S3_ACCESS_KEY \
  -e RUSTCHAT_S3_SECRET_KEY \
  -e BUCKET="$BUCKET" \
  --entrypoint bash "$CLIENT_IMAGE" -c '
    set -euo pipefail
    mc alias set rustfs "$RUSTCHAT_S3_ENDPOINT" "$RUSTCHAT_S3_ACCESS_KEY" \
      "$RUSTCHAT_S3_SECRET_KEY" --api S3v4 --path on >/dev/null
    # Create the bucket before mirroring, as the drill scripts do.
    mc mb --ignore-existing "rustfs/${BUCKET}"
    mc mirror --overwrite "/backup/${BUCKET}" "rustfs/${BUCKET}"
  '
```

Use the snapshot with the **same timestamp** as the dump. `mc mirror --overwrite`
copies and compares; it exits non-zero on a failed transfer.

**3. Reference verification (checksums + `files` rows)**

```bash
# (a) Every files row has an object.
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -U rustchat -d rustchat -Atc "SELECT key FROM files ORDER BY key" \
  > /tmp/files-keys.txt
docker run --rm --network "$NETWORK" \
  -v "$(command -v mc):/usr/local/bin/mc:ro" \
  -e RUSTCHAT_S3_ENDPOINT="$S3_ENDPOINT_INTERNAL" \
  -e RUSTCHAT_S3_ACCESS_KEY \
  -e RUSTCHAT_S3_SECRET_KEY \
  -e BUCKET="$BUCKET" \
  --entrypoint bash "$CLIENT_IMAGE" -c '
    mc alias set rustfs "$RUSTCHAT_S3_ENDPOINT" "$RUSTCHAT_S3_ACCESS_KEY" \
      "$RUSTCHAT_S3_SECRET_KEY" --api S3v4 --path on >/dev/null
    mc ls --recursive --json "rustfs/${BUCKET}"' > /tmp/object-keys.json
jq -r '.key' /tmp/object-keys.json | sort > /tmp/object-keys.txt
comm -23 /tmp/files-keys.txt /tmp/object-keys.txt   # must print nothing

# (b) Spot-check bytes against the recorded checksum for the newest files.
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -U rustchat -d rustchat -AtF'|' -c \
  "SELECT key, sha256 FROM files WHERE sha256 IS NOT NULL ORDER BY created_at DESC LIMIT 20" \
  > /tmp/files-sha256.txt
docker run --rm --network "$NETWORK" \
  -v /tmp/files-sha256.txt:/keys.txt:ro \
  -v "$(command -v mc):/usr/local/bin/mc:ro" \
  -e RUSTCHAT_S3_ENDPOINT="$S3_ENDPOINT_INTERNAL" \
  -e RUSTCHAT_S3_ACCESS_KEY \
  -e RUSTCHAT_S3_SECRET_KEY \
  -e BUCKET="$BUCKET" \
  --entrypoint bash "$CLIENT_IMAGE" -c '
    set -euo pipefail
    mc alias set rustfs "$RUSTCHAT_S3_ENDPOINT" "$RUSTCHAT_S3_ACCESS_KEY" \
      "$RUSTCHAT_S3_SECRET_KEY" --api S3v4 --path on >/dev/null
    test -s /keys.txt || { echo "no files with sha256 to check" >&2; exit 1; }
    while IFS="|" read -r key sha; do
      actual="$(mc cat "rustfs/${BUCKET}/${key}" | sha256sum | cut -d" " -f1)"
      [ "${actual}" = "${sha}" ] || { echo "MISMATCH ${key}" >&2; exit 1; }
    done < /keys.txt'

# (c) Prove the whole path, not just this snapshot: run both drills on the
#     recovery host (they use their own scratch database and drill prefix).
#     Use the container invocations from "Verification requirements".
```

**4. Start the application and verify**

```bash
docker compose -f docker-compose.prod.yml up -d --wait
curl -fsS http://localhost:8080/api/v1/health/ready
```

`/api/v1/health/ready` returns 200 only when PostgreSQL, Redis, object storage,
the email outbox and the embedded migration set are healthy. Then confirm a file
download from the UI and a channel history page.

### Rehearse without replacing the live database

The procedure above already restores into `rustchat_restore` before touching
the live database. For a rehearsal, stop after the scratch restore and smoke
checks, run the verification queries against `rustchat_restore`, and do not run
the terminate/drop/rename block. Drop the scratch database when you are done:

```bash
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d postgres -c \
  "DROP DATABASE IF EXISTS rustchat_restore;"
```

## Backup checklist

- [ ] Environment loaded for the scheduler (systemd `EnvironmentFile` or the
      `set -a; . .env; set +a` wrapper), `.env` mode 600
- [ ] Daily job runs **both** the `pg_dump -Fc` and the `mc mirror` on the
      Compose network (quiesced by default), reconciles `files` keys against
      the mirrored keys, and writes a success marker only on success
- [ ] Alert when `last-success` is older than 26 hours (RPO 24h depends on it)
- [ ] Pinned `mc` installed (mounted into the client container); drills use
      their own pinned download or `RUSTCHAT_MC_BIN`
- [ ] Local retention: ≥14 daily recovery points, pruned by the job
- [ ] Off-site retention: 4 weekly + 3 monthly points enforced by a lifecycle
      policy or reviewed prune (the sample job only appends new prefixes)
- [ ] Encryption at rest on the local volume and the off-site target
- [ ] Off-site traffic over `https://`/SSH; no `mc --insecure`
- [ ] Off-site copy in a different failure domain, every successful run
- [ ] Weekly `scripts/backup-restore-check.sh --with-objects` (client container)
- [ ] Quarterly `scripts/dr-consistency-check.sh` and an off-site restore
- [ ] Drills pointed at a dedicated drill/backup bucket where possible
- [ ] Restore order rehearsed: database → objects → reference verification
- [ ] PITR either configured and rehearsed by the operator, or explicitly not
      claimed

---

*Monitoring and incident procedures: [Operations Runbook](../operations/runbook.md)*
