# Backend worker ownership

Initial inventory at start of Slice B, commit `5f4d5c3d`. This inventory
covers every task tracked by [spawn_application_workers](workers.rs).
Each eligible process starts its own task. The supervisor tracks shutdown
within one process. Cross-process exclusion must come from the work itself.

Reconciled 2026-12-23 after #613, #615, #617, #619, and #622, including the
consolidated session locks for Keycloak sync, unread-v2 reconciliation, and Buzz
dispatch, and email outcome fencing. The table below states behavior with those
changes applied and current ownership status; remaining gaps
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
| `periodic-reconciliation` | With a sender on each node, [the timer](../services/membership_reconciliation.rs) sends `FullReconciliation` to its local channel every 3600s (`MissedTickBehavior::Skip`, immediate first tick). Both the timer consumer arm and `FullReconciliation` channel messages call the locked full-sweep helper (`run_session_locked` with `MEMBERSHIP_FULL_RECONCILIATION_LOCK_KEY` on the per-pass work pool). | Cross-node full sweeps serialized by session lock (#622); local per-node channel consumers (`ApplyPolicy`, `ResyncUser`, `ResyncTeam`) intentionally run on every node. Residual: overlap window on abrupt lock-session death and possible extra membership audit rows on overlap; DB membership writes are idempotent (`ON CONFLICT DO NOTHING`). |
| `keycloak-sync` | When enabled, [the scheduled loop](../services/keycloak_sync.rs) (`interval_seconds`, min 30s, `Skip`, immediate first tick) and public `run_full_sync` (manual admin route) both run `run_full_sync_inner` under `KEYCLOAK_SYNC_LOCK_KEY` via `run_session_locked` on the work pool. Manual contention returns `AppError::Conflict` (HTTP 409) and shutdown returns `AppError::ServiceUnavailable` (HTTP 503); scheduled `NotOwner` skips at debug level. | One cross-node sync pass at a time; manual 409 policy in place. Residual: abrupt lock-death overlap window, unfenced already-sent HTTP/WS effects, and possible loss of post-commit websocket notifications if aborted after commit (re-converges on DB on next pass). |
| `unread-v2-reconciler` | Only spawned when `unread_v2_enabled` (`RUSTCHAT_UNREAD_V2_ENABLED`, default `false`). Every 30s [the locked pass](../services/unread_dirty_reconcile.rs) (`UNREAD_RECONCILER_LOCK_KEY` via `run_session_locked`) first merges leftover `rc:unread:v2:dirty-claim:*` keys back, then claims each dirty SET with Lua `EXISTS`+`RENAME` into `dirty-claim:<uid>`, rebuilds hashes, and deletes only the claim key on success or `SUNIONSTORE`s it back into `dirty:<uid>` on failure. | Dirty markers added during rebuild survive (atomic claim, not blind `DEL`) and passes are serialized across nodes under session lock. Flag default stays `false` because `api/v4` DB-only read-position writers still do not mark unread-v2 dirty. |
| `custom-status-expiry` | Always scheduled. [Pass](../jobs/status_expiry.rs) wraps [conditional UPDATE RETURNING](../repositories/user_repository.rs) in `run_session_locked` (`STATUS_EXPIRY_LOCK_KEY`) on the per-pass work pool (#622); broadcast follows after commit. | One cross-node pass per session lock; conditional UPDATE serializes conflicting rows. Residuals: post-commit broadcast can be lost on abort/crash, and abrupt lock-session death leaves a bounded overlap window before work-pool backends are terminated. |
| `retention` | Hourly loop; [run_retention_pass](../jobs/retention.rs) takes session advisory lock `RETENTION_WORKER_LOCK_KEY` before reading config. Owned SQL runs on the lock-owning session; contenders return `NotOwner`. | One owner per pass on `main` (with orphan scan disabled). Pass-level lock/cancellation/takeover tested (#619); orphan scan unqualified. |
| `realtime-replay-retention` | [The task](../jobs/realtime_replay_retention.rs) exits when durable replay is disabled. Enabled nodes run every 10 min (first tick consumed) under session lock `REALTIME_REPLAY_RETENTION_LOCK_KEY`; SQL runs on the lock session; shutdown terminates the backend and closes the socket. | One owner per enabled pass on `main` (#617). Two-pool exclusion, writer progress, owner-loss takeover and query-cancel release tested. |
| `upload-session-cleanup` | Always scheduled hourly. [Cleanup](../jobs/upload_cleanup.rs) holds transaction lock `UPLOAD_CLEANUP_LOCK_KEY` across up to 20 batches of 500 deletes in one transaction; contenders roll back and skip. | One concurrent owner per pass. Skip, rollback takeover and abrupt disconnect takeover tested (#613/#614). |

### Remaining P3 qualification notes

- `periodic-reconciliation` and `custom-status-expiry` (#622): session locks
  serialize passes across nodes and route body SQL through the per-pass work
  pool (`s.db = db`) so `cancel_work` terminates pass SQL on lock loss/shutdown.
  Exit condition 4 still needs human disposition of the abrupt lock-session
  death window: PostgreSQL releases the advisory lock on lock-backend exit before
  the local ~150ms monitor detects loss and terminates work-pool sessions, so an
  already-sent statement can overlap briefly. Status-expiry's `UPDATE` is
  conditional/idempotent but a cancel between commit and broadcast can miss a
  `status_change` notification; membership `ON CONFLICT DO NOTHING` writes are
  idempotent but overlapping passes can append extra audit rows.
- `keycloak-sync`: manual and scheduled passes now share `KEYCLOAK_SYNC_LOCK_KEY`;
  manual overlap returns HTTP 409 instead of running a second pass. Residuals are
  the shared abrupt lock-death overlap window plus unfenced external HTTP/WS side
  effects and post-commit broadcast loss on abort (DB state re-converges via
  idempotent upserts/deletes on a subsequent pass).
- `unread-v2-reconciler`: the dirty-marker loss race is closed by RENAME-claim +
  merge-back + orphan recovery under the session lock (no public unlocked pass
  entry point). Keep `RUSTCHAT_UNREAD_V2_ENABLED=false` until DB-only read
  writers under `api/v4` (channel read, view, post ack paths) are also routed to
  mark dirty or otherwise proven compatible with cache rebuilds.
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
  `sending` rows older than the 600s lease back to `queued` first. Outcome
  updates (`mark_sent`, `schedule_retry`, `mark_failed`) are fenced on
  `status = 'sending' AND updated_at = <claim timestamp>`: a stale owner cannot
  overwrite a newer claim or a requeued row and inserts no event rows on a
  missed fence. Residual: a crash after SMTP/provider acceptance before
  `mark_sent` commits can still duplicate external delivery. Disposition is
  at-least-once external delivery with documented retry/idempotency expectations,
  not exactly-once.
- `buzz-outbox-dispatcher` requires Buzz and `run_dispatcher` enabled.
  [jobs/buzz_outbox_lock.rs](../jobs/buzz_outbox_lock.rs) runs each
  [dispatch_cycle](../integrations/buzz/dispatcher.rs) (stale reclaim + claim +
  delivery) inside `run_session_locked` (`BUZZ_OUTBOX_DISPATCH_LOCK_KEY`) on the
  work pool, so `RUSTCHAT_INTEGRATIONS_BUZZ_RUN_DISPATCHER=true` on multiple
  nodes is serialized across nodes with standby takeover (`run_dispatcher=false`
  remains an explicit per-node opt-out). Unique enqueue keys and deterministic
  Nostr `event_id` (`created_at` from `record.created_at`) dedupe enqueue/relay
  retries. Caveats: keep `in_flight_lease_secs > 0` (default 300s; `0` disables
  reclaim so cancelled/crashed `in_flight` rows are never reclaimed); graceful
  shutdown cancels an active cycle leaving claimed rows until lease expiry; on
  abrupt lock-session death already-sent HTTP POSTs are unfenced (bounded by
  relay event-ID dedupe and `status = 'in_flight'` outcome guards outside lease
  re-claim).

For each coordination change, exercise two independent pools, contention,
shutdown and owner connection loss. Check the resulting database and external
effects. Losing a PostgreSQL lock cannot cancel an already issued HTTP,
mail or object storage request.
