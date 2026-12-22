# Backend worker ownership

This inventory covers every task tracked by [spawn_application_workers](workers.rs)
at the start of E3 P3 Slice B (commit `5f4d5c3d`). Each eligible process
starts its own task. The supervisor tracks shutdown within one process.
Cross-process exclusion must come from the work itself.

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

| Supervisor name | Baseline startup and effects | Ownership target |
|---|---|---|
| `periodic-reconciliation` | With a reconciliation sender, [the timer](../services/membership_reconciliation.rs) queues a full sweep locally. | Coordinate actual full sweeps across nodes. Electing only the sender leaves queued work behind after takeover. Keep ordinary local consumers running. |
| `keycloak-sync` | With Keycloak sync enabled, [sync](../services/keycloak_sync.rs) reads the identity provider, changes memberships and broadcasts events. | One scheduled pass. Check repeated changes and broadcasts after partial sync. |
| `unread-v2-reconciler` | With unread v2 enabled, [the reconciler](../services/unreads.rs) scans shared Redis dirty keys and rebuilds caches. SCAN grants no ownership. | One sweep or atomic per-user claims. Protect newer dirty markers and writes from stale completion. |
| `custom-status-expiry` | Always runs. [Conditional UPDATE RETURNING](../repositories/user_repository.rs) clears the expiry and returns only changed IDs. [Broadcast](../jobs/status_expiry.rs) follows the update. | Candidate for all-node operation after concurrent verification. A crash after commit can lose a notification. API reads also clear expired statuses. |
| `retention` | [The loop](../jobs/retention.rs) reads database retention days and separately gates the orphan scan. It deletes objects and database rows. | A due pass takes a session advisory lock before reading config and holds it through cleanup and the optional scan. Owned DB statements use that lock-owning session, so terminating it cancels an in-flight statement before takeover; an already-issued S3 delete may finish and is retried idempotently. Primary object failures preserve rows for retry. The orphan scan remains unqualified: the lock does not close the upload-before-row race, so keep it disabled until an upload reservation or proven upper bound exists. |
| `realtime-replay-retention` | [The task](../jobs/realtime_replay_retention.rs) exits when durable replay is disabled. Enabled nodes delete expired sessions and trim over-cap connections. | Coordinate database work across nodes while preserving concurrent writer progress. |
| `upload-session-cleanup` | Always scheduled. [Cleanup](../jobs/upload_cleanup.rs) already acquires a transaction advisory lock and deletes up to 20 batches of 500 in that transaction. | Keep one concurrent pass. Contenders skip and rollback releases the lock. A later tick may run on another node. |

## Outbox consumers

- `email` starts on every node. At baseline [get_pending_emails](../jobs/email_worker.rs)
  releases its SELECT locks before the separate update to sending. Two workers
  can select and send the same message. Require an atomic claim before sending.
  Stale sending rows return to the queue. A crash after provider acceptance
  and before recording success can still cause duplicate delivery.
- `buzz-outbox-dispatcher` requires both Buzz and its dispatcher enabled.
  Retain the designated drainer override (`RUSTCHAT_INTEGRATIONS_BUZZ_RUN_DISPATCHER=false`
  on other nodes). [The dispatcher](../integrations/buzz/dispatcher.rs) claims due
  rows, reclaims stale in-flight work with a positive lease, and retries or
  dead-letters failures. Unique enqueue keys prevent duplicate inserts.
  Verify remote deduplication and late completion after lease expiry before
  enabling concurrent drainers.

For each coordination change, exercise two independent pools, contention,
shutdown and owner connection loss. Check the resulting database and external
effects. Losing a PostgreSQL lock cannot cancel an already issued HTTP,
mail or object storage request.
