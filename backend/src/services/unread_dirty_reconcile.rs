//! Claim-fenced dirty-set processing and singleton lock for unread cache reconciliation.

use std::collections::HashSet;
use std::future::Future;

use deadpool_redis::redis::AsyncCommands;
use tracing::warn;
use uuid::Uuid;

use crate::api::AppState;
use crate::error::{ApiResult, AppError};
use crate::jobs::session_lock::{run_session_locked, SessionLockOutcome};

/// `RTUNRD01` session advisory lock key.
pub const UNREAD_RECONCILER_LOCK_KEY: i64 = 0x5254_554e_5244_3031;

const DIRTY_PATTERN: &str = "rc:unread:v2:dirty:*";
const CLAIM_PATTERN: &str = "rc:unread:v2:dirty-claim:*";
const CLAIM_SCRIPT: &str = "if redis.call('EXISTS', KEYS[1]) == 1 then \
     redis.call('RENAME', KEYS[1], KEYS[2]); return 1 else return 0 end";
const MERGE_BACK_SCRIPT: &str =
    "redis.call('SUNIONSTORE', KEYS[1], KEYS[1], KEYS[2]); redis.call('DEL', KEYS[2]); return 1";

fn dirty_key(user_id: Uuid) -> String {
    format!("rc:unread:v2:dirty:{user_id}")
}

fn claim_key(user_id: Uuid) -> String {
    format!("rc:unread:v2:dirty-claim:{user_id}")
}

async fn redis_conn(state: &AppState) -> ApiResult<deadpool_redis::Connection> {
    state
        .redis
        .get()
        .await
        .map_err(|e| AppError::Internal(e.to_string()))
}

async fn merge_back(conn: &mut deadpool_redis::Connection, user_id: Uuid) -> ApiResult<()> {
    let _: i64 = redis::cmd("EVAL")
        .arg(MERGE_BACK_SCRIPT)
        .arg(2)
        .arg(dirty_key(user_id))
        .arg(claim_key(user_id))
        .query_async(&mut *conn)
        .await?;
    Ok(())
}

async fn scan_keys(
    conn: &mut deadpool_redis::Connection,
    pattern: &str,
) -> ApiResult<HashSet<String>> {
    let mut cursor = 0u64;
    let mut keys = HashSet::new();
    loop {
        let (next, batch): (u64, Vec<String>) = redis::cmd("SCAN")
            .arg(cursor)
            .arg("MATCH")
            .arg(pattern)
            .arg("COUNT")
            .arg(200)
            .query_async(&mut *conn)
            .await?;
        keys.extend(batch);
        if next == 0 {
            return Ok(keys);
        }
        cursor = next;
    }
}

async fn reconcile_dirty_users_inner<F, Fut>(state: &AppState, rebuild: F) -> ApiResult<usize>
where
    F: Fn(AppState, Uuid) -> Fut,
    Fut: Future<Output = ApiResult<()>>,
{
    // Recover claims left by crashed passes; safe under the cross-node session lock.
    let mut conn = redis_conn(state).await?;
    for key in scan_keys(&mut conn, CLAIM_PATTERN).await? {
        if let Some(user_raw) = key.rsplit(':').next() {
            if let Ok(user_id) = Uuid::parse_str(user_raw) {
                merge_back(&mut conn, user_id).await?;
            }
        }
    }
    let user_ids: HashSet<Uuid> = scan_keys(&mut conn, DIRTY_PATTERN)
        .await?
        .into_iter()
        .filter_map(|key| Uuid::parse_str(key.rsplit(':').next()?).ok())
        .collect();
    drop(conn);

    let mut reconciled = 0usize;
    for user_id in user_ids {
        let mut conn = redis_conn(state).await?;
        let claimed: i64 = redis::cmd("EVAL")
            .arg(CLAIM_SCRIPT)
            .arg(2)
            .arg(dirty_key(user_id))
            .arg(claim_key(user_id))
            .query_async(&mut conn)
            .await?;
        drop(conn);
        if claimed == 0 {
            continue;
        }

        match rebuild(state.clone(), user_id).await {
            Ok(()) => {
                let mut conn = redis_conn(state).await?;
                let _: () = conn.del(claim_key(user_id)).await?;
                reconciled += 1;
            }
            Err(err) => {
                let mut conn = redis_conn(state).await?;
                if let Err(merge_err) = merge_back(&mut conn, user_id).await {
                    warn!(user_id = %user_id, error = %merge_err, "Failed to merge unread claim back");
                }
                warn!(user_id = %user_id, error = %err, "Failed to reconcile unread cache for user");
            }
        }
    }

    Ok(reconciled)
}

pub async fn run_unread_reconcile_locked_once(
    state: &AppState,
) -> ApiResult<SessionLockOutcome<usize>> {
    run_unread_reconcile_locked_with(state.clone(), |state, user_id| async move {
        super::unreads::sync_user_unread_cache(&state, user_id).await
    })
    .await
}

#[doc(hidden)]
pub async fn run_unread_reconcile_locked_with<F, Fut>(
    state: AppState,
    rebuild: F,
) -> ApiResult<SessionLockOutcome<usize>>
where
    F: Fn(AppState, Uuid) -> Fut + Send + 'static,
    Fut: Future<Output = ApiResult<()>> + Send + 'static,
{
    let pool = state.db.clone();
    let shutdown = state.shutdown.clone();
    let run = move |db| {
        let mut s = state;
        s.db = db;
        async move { reconcile_dirty_users_inner(&s, rebuild).await }
    };
    run_session_locked(&pool, UNREAD_RECONCILER_LOCK_KEY, &shutdown, run).await
}
