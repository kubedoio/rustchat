# Backend worker ownership

Initial inventory at start of Slice B, commit `5f4d5c3d`. This inventory
covers every task tracked by [spawn_application_workers](workers.rs).
Each eligible process starts its own task. The supervisor tracks shutdown
within one process. Cross-process exclusion must come from the work itself.

Reconciled 2026-12-23 against `main` at `f512944c` (after #613, #615, #617 and
#619, including #614 upload disconnect takeover tests). The table below states
merged behavior at that commit and current ownership status; remaining gaps
are measured against exit condition 3 of the
[E3 P3 closure plan](../../../docs/plans/production-safe-2026-12/plans/E3-P3-closure-plan.md):
each shared scheduled job must be proven safe for multiple workers via
claims/leases and retry evidence, or have exactly one owner across backend
nodes with bounded takeover after owner failure. Per-node listeners stay on
every node.

## Keep on each node

| Supervisor name | Startup and ownership evidence |
|---|---|
| `membership-reconciliation` | Always consumes this process's reconciliation channel. A remote consumer cannot drain it. |
| `voice-event-listener` | Always consumes the local SFU voice event receiver. |
| `auth-revocation` | Every backend needs the Redis revocation notification to close sockets on its own hub. |

Outside the supervisor, [dependency setup](dependencies.rs) also starts the
optional durable replay writer. Each writer drains its own node's events.
Keep local writers and hub subscribers independent of retention ownership.

## Scheduled passes

| Supervisor name | Current merged behavior | Ownership status today |
|---|---|---|
| `periodic-reconciliation` | With a sender on each node, [the timer](../services/membership_reconciliation.rs) sends `FullReconciliation` to its local channel every 3600s (`MissedTickBehavior::Skip`, immediate first tick); the local `ReconciliationWorker::run` consumes it. | Runs on every node via local channels. No cross-node exclusion or proof of concurrent sweep safety. |
| `keycloak-sync` | When enabled, [sync](../services/keycloak_sync.rs) runs `run_full_sync` on every enabled node (`interval_seconds`, min 30s, `Skip`, immediate first tick), changing memberships and broadcasting events. No advisory lock on `main`. | Unguarded scheduled pass on all enabled nodes. Not qualified under exit condition 3. |
| `unread-v2-reconciler` | Only spawned when `unread_v2_enabled` (`RUSTCHAT_UNREAD_V2_ENABLED`, default `false`). [The reconciler](../services/unreads.rs) scans `rc:unread:v2:dirty:*` every 30s, rebuilds caches from DB, then deletes the dirty key. | All-node sweep when flag is on. Redis SCAN grants no claim and newer dirty markers can be lost. Keep flag off. |
| `custom-status-expiry` | Always scheduled. [Conditional UPDATE RETURNING](../repositories/user_repository.rs) atomically clears expired rows and returns changed IDs; [broadcast](../jobs/status_expiry.rs) follows after commit. | Atomic per-row clear in DB (single clearer per row, no advisory lock), but post-commit broadcast can be lost. |
| `retention` | Hourly loop; [run_retention_pass](../jobs/retention.rs) takes session advisory lock `RETENTION_WORKER_LOCK_KEY` before reading config. Owned SQL runs on the lock-owning session; contenders return `NotOwner`. | One owner per pass on `main` (with orphan scan disabled). Pass-level lock/cancellation/takeover tested (#619); orphan scan unqualified. |
| `realtime-replay-retention` | [The task](../jobs/realtime_replay_retention.rs) exits when durable replay is disabled. Enabled nodes run every 10 min (first tick consumed) under session lock `REALTIME_REPLAY_RETENTION_LOCK_KEY`; SQL runs on the lock session; shutdown terminates the backend and closes the socket. | One owner per enabled pass on `main` (#617). Two-pool exclusion, writer progress, owner-loss takeover and query-cancel release tested. |
| `upload-session-cleanup` | Always scheduled hourly. [Cleanup](../jobs/upload_cleanup.rs) holds transaction lock `UPLOAD_CLEANUP_LOCK_KEY` across up to 20 batches of 500 deletes in one transaction; contenders roll back and skip. | One concurrent owner per pass. Skip, rollback takeover and abrupt disconnect takeover tested (#613/#614). |

### Remaining P3 qualification notes

- `periodic-reconciliation`: tokio `interval` fires its first tick immediately,
  so every node enqueues a full sweep at startup and hourly onto its own local
  `async_channel`. Gating only the producer strands or misplaces work; either
  prove concurrent local full sweeps safe/idempotent or redesign as a directly
  executed or DB-backed shared pass with singleton ownership (E3 P3 plan).
- `keycloak-sync`: scheduled `run_full_sync` has no lock, so enabled nodes run
  overlapping syncs. The manual admin route (`src/api/v4/admin.rs`) also calls
  `run_full_sync`; it is operator-triggered but can overlap any scheduled pass.
  Needs singleton ownership or proven concurrent idempotency plus a manual-run
  policy.
- `unread-v2-reconciler`: `sync_user_unread_cache` (`unreads.rs:718-754`)
  recomputes from DB and then unconditionally runs `DEL v2_dirty_key(user_id)`
  (`unreads.rs:752`). A dirty marker written during recompute is deleted without
  being reflected, and concurrent reconcilers can overwrite newer cache values.
  Keep `RUSTCHAT_UNREAD_V2_ENABLED=false` until fixed (e.g. atomic claim or
  compare-and-delete) and proven.
- `custom-status-expiry`: one conditional `UPDATE users ... WHERE
  status_expires_at <= NOW() RETURNING id` commits before `broadcast_status_change`
  runs per returned ID (`status_expiry.rs`). A crash after commit or a failed
  broadcast (warn-logged only, no retry) loses the realtime notification; API
  search/read paths also clear expired status subsets. Needs concurrent two-node
  verification and a lost-notification disposition before relying on it.
- `retention`: `ensure_retention_owner` checks lock ownership around SQL/S3
  steps and `monitor_retention_lock` (separate dedicated connection) hard-closes
  the owner session if the lock disappears. An already-issued S3 delete may
  finish after loss (missing-object retries succeed); failed primary S3 deletes
  keep the row for retry. [retention_worker_ownership.rs](../../tests/retention_worker_ownership.rs)
  covers contention/cancel, owner connection loss, cancelling a blocked DELETE
  before takeover, single-connection pool and deferred row failure, all with
  orphan scanning disabled. `RUSTCHAT_RETENTION_ORPHAN_SCAN_ENABLED` (default
  `false`) must stay off: the DB lock does not close the upload-before-`files`-row
  race. Keep it off until upload reservation or proven upper bound exists.
- `realtime-replay-retention`: [realtime_replay_retention.rs](../../tests/realtime_replay_retention.rs)
  `retention_is_exclusive_writer_stays_available_and_owner_loss_allows_takeover`
  uses two pools (contender `NotOwner`, writer continues, takeover <5s after
  owner `close_hard`); `cancellation_during_retention_query_releases_session_lock`
  proves shutdown interrupts a row-lock-blocked DELETE and frees the lock.
  Caveat for exit condition 3: for `retention` (hourly) and replay retention
  (10 min), session loss releases the DB lock promptly, but the scheduled loop
  only retries on its next tick; two-backend supervisor-loop/failover evidence
  (exit condition 4) and enabled-replay deployment proof remain open. Upload
  cleanup tests in [upload_cleanup_worker.rs](../../tests/upload_cleanup_worker.rs)
  (`...takes_over_after_release`, `upload_cleanup_takes_over_after_owner_connection_loss`)
  likewise drive pass retries within 5s, whereas its loop ticks hourly.

## Outbox consumers

- `email` starts on every node. Since #615, `pending_email_ids` selects candidate
  IDs without row locks and [claim_due_email](../jobs/email_worker.rs) claims
  `queued` -> `sending` atomically via one conditional `UPDATE` (re-checking
  schedule, `send_after` and `next_attempt_at` due predicates) before delivery.
  [email_outbox_claim.rs](../../tests/email_outbox_claim.rs)
  (`only_one_worker_can_claim_a_due_email`) proves two concurrent pools yield
  exactly one winner and respect retry/sent guards. Each batch reclaims stale
  `sending` rows older than the 600s lease back to `queued` first. Residual:
  a crash after SMTP/provider acceptance before `mark_sent` (or lease expiry
  during a slow send) can still duplicate external delivery. Disposition is
  at-least-once external delivery with documented retry/idempotency expectations,
  not exactly-once.
- `buzz-outbox-dispatcher` requires both Buzz and its dispatcher enabled.
  Retain the designated drainer override (`RUSTCHAT_INTEGRATIONS_BUZZ_RUN_DISPATCHER=false`
  on other nodes). [The dispatcher](../integrations/buzz/dispatcher.rs) claims due
  `pending` rows in one `FOR UPDATE SKIP LOCKED` update to `in_flight`, reclaims
  stale in-flight work with a positive lease (default 300s), and retries or
  dead-letters failures. Unique enqueue keys prevent duplicate inserts.
  Verify remote deduplication and late completion after lease expiry before
  enabling concurrent drainers.

For each coordination change, exercise two independent pools, contention,
shutdown and owner connection loss. Check the resulting database and external
effects. Losing a PostgreSQL lock cannot cancel an already issued HTTP,
mail or object storage request.
