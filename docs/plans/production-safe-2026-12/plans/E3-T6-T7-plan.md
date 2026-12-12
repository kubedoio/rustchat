# E3-T6 / E3-T7 Implementation Plan

**Epic:** [E3 — Durable realtime delivery](../epics/E3-durable-realtime.md)
**Contract:** [realtime-delivery](../contracts/realtime-delivery.md) §7
**Base:** `main` after E3-T1..T5 merge
**Status:** ready for implementation

## 1. Goal

Finish the P3 exit gate:

1. **E3-T6 — fan-out scoping.** Presence/status updates stop going to every
   connected user; they go to users who share at least one team with the
   subject. Unread updates stay per-user and parser-consistent.
2. **E3-T7 — failure-injection suite.** Automate every row of contract §7,
   including the rows not already covered by the T1..T5 test suites.

T6 and T7 are independent. T6 touches hot fan-out paths; T7 is test-only plus
documentation.

## 2. Audit: what already exists

Already correct before this phase:

- Unread updates are emitted with `WsBroadcast.user_id = Some(member)`
  (`backend/src/services/unreads.rs`), so they are already per-user.
- Mention counting recomputes from the shared `parse_mentions` parser
  (`count_mentions_in_messages`), not from the legacy SQL regex alone.
- The hub already routes channel-scoped, team-scoped, and single-user
  envelopes (`backend/src/realtime/hub.rs`), and cluster fan-out carries
  `WsEnvelope.broadcast`.
- E3 replay tests cover reconnect, memory loss, retention, node ownership,
  compaction gaps, seeding, and duplicate flush.

Not correct / missing:

- Presence and status changes are emitted with `broadcast: None`, i.e. to every
  connected user (`api/websocket_core.rs`, `api/preferences.rs`,
  `api/v4/status.rs`, `jobs/status_expiry.rs`).
- The hub has no multi-user audience routing.
- The contract §7 rows for Redis restart, slow client socket usability, and
  writer flush failure have no deterministic automated test.

## 3. Decisions

| # | Decision | Rationale |
|---|---|---|
| D1 | "Interested users" = users sharing at least one team with the subject, plus the subject | Matches the epic wording; team membership is the existing coarse visibility boundary. Channel-level presence is a later refinement. |
| D2 | Add `user_ids: Option<Vec<Uuid>>` to `WsBroadcast`, serialized only when set | Additive wire change, works across cluster fan-out because the audience travels in the envelope. v4 mapping ignores it (delivery happens at the hub). |
| D3 | One shared `presence_audience` helper and one shared presence broadcast helper | Prevents the four emit sites from drifting. |
| D4 | If the audience query fails, skip the presence broadcast and log; never fall back to global | Scoping is a correctness/privacy property; a missed status update is recoverable by snapshot, a global leak is not. |
| D5 | T7 simulates node kill/restart with a fresh store/writer, and Redis restart with a forced pub/sub subscriber disconnect | Deterministic in CI; no process kills or shared-service restarts. |
| D6 | No new CI job if the existing integration job already runs `cargo test` | It does (`.github/workflows/ci.yml`), so new test files are gated automatically. |

## 4. Slices

### T6a — multi-user broadcast primitive

**Files:** `backend/src/realtime/events.rs`, `backend/src/realtime/hub.rs`,
`backend/src/realtime/cluster_broadcast.rs` (only if reassembly drops fields),
hub unit tests.

- Add `user_ids` to `WsBroadcast` with `#[serde(default, skip_serializing_if =
  "Option::is_none")]`.
- `broadcast_local`: when `user_ids` is set, deliver only to those users
  (still honoring `exclude_user_id`); it takes precedence over
  `channel_id`/`team_id`/`user_id`.
- Confirm cluster serialization round-trips `user_ids`.
- Tests: only listed users receive; exclusion applies; unknown ids no-op;
  existing channel/team/user routing unchanged.

### T6b — presence audience and emit sites

**Files:** new `backend/src/services/presence_audience.rs` (or
`realtime/presence.rs`) + `api/websocket_core.rs`, `api/preferences.rs`,
`api/v4/status.rs`, `jobs/status_expiry.rs`, `api/v4/websocket/connection.rs`
(if mapping needs a no-op), integration test.

- `presence_audience(pool, user_id) -> Result<Vec<Uuid>>`:
  `SELECT DISTINCT tm2.user_id FROM team_members tm1 JOIN team_members tm2
  ON tm1.team_id = tm2.team_id WHERE tm1.user_id = $1`, union the subject.
- `broadcast_status_change_to_audience(...)` builds the existing event data and
  sets `WsBroadcast { user_ids: Some(audience), .. }`.
- Replace every global `UserPresence` / `status_change` emit site with the
  helper. Keep event names and data fields unchanged.
- Audit `user_updated`: out of scope in this phase; document why (profile
  updates are not presence, and scoping them needs a separate visibility
  decision).
- Tests: A + teammate B + unrelated C connected; A changes status; B and A
  receive it, C does not. Regression: unread update still targets its user.

### T7a — failure matrix automation

**Files:** new `backend/tests/realtime_failure_matrix.rs`, small test helpers;
production changes only if a test exposes a defect.

Map each contract row to a test:

| Contract row | Test |
|---|---|
| reconnect inside memory TTL | existing `contiguous_memory_resume_replays_exactly` |
| reconnect after memory loss | existing durable resume tests |
| disconnect past retention | existing `expired_session_resyncs_session_expired` |
| node kill with unflushed tail | existing writer-floor + foreign-owner tests; add explicit restart variant |
| Redis restart | **new**: force-close the cluster pub/sub subscriber, wait for resubscribe, then publish and receive |
| compaction trims needed prefix | existing compaction-gap tests |
| backpressure interior gap | existing gap-marker store test; add resume-level assertion |
| duplicate flush | **new**: flush the same rows twice, assert one row per `(connection_id, seq)` |
| sequence seeding | existing seeding tests |
| slow client | **new**: saturate the actor command queue; assert one coalesced `queue_full` and that a later send succeeds |
| replay races compaction | existing store/resume race tests |
| writer flush failure | **new**: close the pool under the writer, assert the assigned floor is retained and the drop metric path is taken |

Determinism rules: bounded waits with `tokio::time::timeout`, no fixed sleeps
for eventual states except short polling loops, each test isolated by unique
connection/user ids.

### T7b — docs and checklist

- Contract §7: add an "automated by" column or appendix mapping each row to the
  test file/test name.
- Epic E3: tick T1..T5 and T7, leave T6 checked only when T6b merges; note P3.
- `docs/architecture/realtime.md`: document presence scoping and the failure
  matrix.

## 5. Validation ladder

1. `cargo fmt --all -- --check`
2. `cargo clippy --all-targets --all-features -- -D warnings`
3. `cargo test --lib`
4. DB/Redis-backed:
   `cargo test --test realtime_replay_resume`,
   `realtime_replay_store`, `realtime_replay_writer`,
   `realtime_replay_retention`, `realtime_presence_scoping`,
   `realtime_failure_matrix`
5. `python3 tools/repository-integrity/check_api_direct_sql.py`
6. `python3 tools/repository-integrity/check_module_size.py`
7. Review subagent round on each slice; fix findings; re-run until clean.

## 6. PR strategy

- `prod-safe/E3/T6a-presence-audience` → `main` (this plan ships with it).
- `prod-safe/E3/T6b-presence-emit` → `main`, stacked on T6a until it merges.
- `prod-safe/E3/T7a-failure-matrix` → `main`, based on current `main` after
  E3-T1..T5 and T6 merge.
- `prod-safe/E3/T7b-failure-docs` → `main`, stacked on T7a.
- Required checks and code-owner approval per PR; no force push after approval.

## 7. Risks

- **Presence semantics change** for clients that assume global status updates.
  Mitigation: keep the event shape identical, document the audience, and treat
  a missing update as recoverable by snapshot.
- **Cluster routing gap** if a node ignores `user_ids`. Mitigation: T6a tests
  the serialization round-trip and both local/cluster paths.
- **Flaky failure tests.** Mitigation: poll with bounded timeouts, unique ids,
  and process-local fault injection instead of shared-service restarts.
