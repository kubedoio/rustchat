//! Cross-node session advisory locks for scheduled singleton passes.

use std::future::Future;
use std::time::Duration;

use sqlx::postgres::PgPoolOptions;
use sqlx::{Connection, PgConnection, PgPool};
use tokio::time::{timeout, Instant};
use tokio_util::sync::CancellationToken;

pub const STATUS_EXPIRY_LOCK_KEY: i64 = 0x5254_5354_4154_3031;
pub const KEYCLOAK_SYNC_LOCK_KEY: i64 = 0x5254_4b43_5359_3031;
pub const MEMBERSHIP_FULL_RECONCILIATION_LOCK_KEY: i64 = 0x5254_4d45_4d42_3031;

const TRY_LOCK_SQL: &str = "SELECT pg_backend_pid(), pg_try_advisory_lock($1)";
const HELD_SQL: &str = "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory' \
     AND pid = $1 AND granted \
     AND classid = ((($2 >> 32) & 4294967295)::oid) \
     AND objid = (($2 & 4294967295)::oid) AND objsubid = 1)";

/// Outcome of a scheduled pass guarded by a PostgreSQL session advisory lock.
#[derive(Debug, PartialEq, Eq)]
pub enum SessionLockOutcome<T> {
    /// This node acquired the lock and ran the pass to completion.
    Completed(T),
    /// Another node held the lock, so the pass body was never constructed.
    NotOwner,
    /// Shutdown cancelled the pass before or during execution.
    Cancelled,
}

fn protocol_error(message: &str) -> sqlx::Error {
    sqlx::Error::Protocol(message.into())
}

async fn connect_raw(pool: &PgPool) -> Result<PgConnection, sqlx::Error> {
    PgConnection::connect_with(&pool.connect_options()).await
}

async fn cancel_work(pool: &PgPool, app_name: &str, work_pool: &PgPool) {
    let close_work = timeout(Duration::from_millis(1800), work_pool.close());
    let cleanup = async {
        if let Ok(Ok(mut conn)) = timeout(Duration::from_millis(900), connect_raw(pool)).await {
            let kill = sqlx::query(
                "SELECT pg_terminate_backend(pid) FROM pg_stat_activity \
                 WHERE application_name = $1 AND pid <> pg_backend_pid()",
            )
            .bind(app_name)
            .fetch_all(&mut conn);
            let _ = timeout(Duration::from_millis(1200), kill).await;
            let _ = timeout(Duration::from_millis(200), conn.close()).await;
        }
    };
    let _ = timeout(Duration::from_secs(2), async {
        let _ = tokio::join!(cleanup, close_work);
    })
    .await;
}

async fn monitor_lock(pool: &PgPool, backend_pid: i32, lock_key: i64) {
    let mut conn: Option<PgConnection> = None;
    let mut failed_since: Option<Instant> = None;
    loop {
        tokio::time::sleep(Duration::from_millis(150)).await;
        let check = async {
            if conn.is_none() {
                let conn_fut = timeout(Duration::from_secs(1), connect_raw(pool)).await;
                conn = Some(conn_fut.map_err(|_| protocol_error("monitor connect timeout"))??);
            }
            let held = timeout(
                Duration::from_secs(1),
                sqlx::query_scalar::<_, bool>(HELD_SQL)
                    .bind(backend_pid)
                    .bind(lock_key)
                    .fetch_one(conn.as_mut().expect("just connected")),
            )
            .await
            .map_err(|_| protocol_error("monitor query timeout"))??;
            Ok::<bool, sqlx::Error>(held)
        };
        match check.await {
            Ok(true) => failed_since = None,
            Ok(false) => break,
            Err(_) => {
                conn = None;
                if failed_since.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(2)
                {
                    break;
                }
            }
        }
    }
}

/// Run `run` while holding `lock_key` on a dedicated raw lock session outside `pool`.
/// Pass SQL runs on a per-acquisition work pool (`rclock-<uuid>` `application_name`,
/// `max_connections(4)`). On shutdown or monitor-detected lock loss while the lock
/// session survives: body future is dropped, work pool closed and its backends
/// terminated BEFORE local lock release, preventing peer overlap on those paths;
/// normal completion closes work pool before explicit `pg_advisory_unlock`.
/// ABRUPT lock-session death: PostgreSQL releases the session lock immediately at
/// lock-session exit before detection (150ms poll; up to ~2s error grace + ~1s check).
/// A peer can acquire while old already-sent work SQL finishes/cancels (typical
/// ~150-350ms, worst-case ~5s; <=1 already-sent statement per sequential pass).
/// Pass DB statements are idempotent (conditional UPDATE, `ON CONFLICT DO NOTHING`,
/// upserts / `DELETE ... RETURNING`) to bound impact; human sign-off on exit condition
/// 4 is needed for this residual. External HTTP/WS effects already sent are unfenced.
/// Dropping this future detaches the spawned task which still cleans up/unlocks (and
/// exits on `shutdown` cancel). Inner task panic drops the raw lock socket (lock
/// released on session exit) and work-pool sockets close as pool refs drop (no
/// `cancel_work` on panic); caller gets `Err` from `JoinError`.
pub async fn run_session_locked<T, F, Fut, E>(
    pool: &PgPool,
    lock_key: i64,
    shutdown: &CancellationToken,
    run: F,
) -> Result<SessionLockOutcome<T>, E>
where
    F: FnOnce(PgPool) -> Fut + Send + 'static,
    Fut: Future<Output = Result<T, E>> + Send + 'static,
    T: Send + 'static,
    E: From<sqlx::Error> + Send + 'static,
{
    let task = tokio::spawn(run_session_locked_inner(
        pool.clone(),
        lock_key,
        shutdown.clone(),
        run,
    ));
    task.await
        .map_err(|_| E::from(protocol_error("lock task failed")))?
}

async fn run_session_locked_inner<T, F, Fut, E>(
    pool: PgPool,
    lock_key: i64,
    shutdown: CancellationToken,
    run: F,
) -> Result<SessionLockOutcome<T>, E>
where
    F: FnOnce(PgPool) -> Fut,
    Fut: Future<Output = Result<T, E>>,
    E: From<sqlx::Error>,
{
    let attempt = tokio::select! {
        biased;
        _ = shutdown.cancelled() => return Ok(SessionLockOutcome::Cancelled),
        res = timeout(Duration::from_secs(3), async {
            let mut conn = connect_raw(&pool).await?;
            let row = sqlx::query_as::<_, (i32, bool)>(TRY_LOCK_SQL)
                .bind(lock_key).fetch_one(&mut conn).await?;
            Ok::<_, sqlx::Error>((conn, row))
        }) => res,
    };
    let (mut connection, (backend_pid, owns_pass)) = match attempt {
        Ok(Ok(ok)) => ok,
        Ok(Err(err)) => return Err(E::from(err)),
        Err(_) => return Err(E::from(protocol_error("timed out acquiring advisory lock"))),
    };
    if !owns_pass {
        let _ = timeout(Duration::from_secs(1), connection.close()).await;
        return Ok(SessionLockOutcome::NotOwner);
    }

    let app_name = format!("rclock-{}", uuid::Uuid::new_v4().simple());
    let opts = (*pool.connect_options())
        .clone()
        .application_name(&app_name);
    let work_pool = PgPoolOptions::new()
        .max_connections(4)
        .connect_lazy_with(opts);
    let mut work = Box::pin(run(work_pool.clone()));

    let end: Result<Result<T, E>, bool> = tokio::select! {
        biased;
        _ = shutdown.cancelled() => Err(true),
        _ = monitor_lock(&pool, backend_pid, lock_key) => Err(false),
        result = &mut work => Ok(result),
    };
    drop(work);

    match end {
        Err(cancelled) => {
            cancel_work(&pool, &app_name, &work_pool).await;
            let _ = connection.close_hard().await;
            if cancelled {
                Ok(SessionLockOutcome::Cancelled)
            } else {
                Err(E::from(protocol_error("advisory lock connection was lost")))
            }
        }
        Ok(result) => {
            let _ = timeout(Duration::from_secs(2), work_pool.close()).await;
            let unlock = sqlx::query_scalar::<_, bool>("SELECT pg_advisory_unlock($1)")
                .bind(lock_key)
                .fetch_one(&mut connection);
            if matches!(timeout(Duration::from_secs(3), unlock).await, Ok(Ok(true))) {
                let _ = connection.close().await;
                result.map(SessionLockOutcome::Completed)
            } else {
                cancel_work(&pool, &app_name, &work_pool).await;
                drop(connection);
                Err(E::from(protocol_error("failed to release advisory lock")))
            }
        }
    }
}
