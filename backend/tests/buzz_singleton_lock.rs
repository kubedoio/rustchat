//! Cross-node singleton lock tests for the Buzz outbox dispatcher.

mod common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use rustchat::integrations::buzz::connector::{
    BuzzConnectionRuntime, BuzzConnector, BuzzConnectorProvider, SignedBuzzEvent,
};
use rustchat::integrations::buzz::dispatcher::enqueue_message_created_in_tx;
use rustchat::integrations::buzz::mock::MockBuzzConnector;
use rustchat::integrations::buzz::repository::{BuzzRepository, NewBuzzConnection};
use rustchat::integrations::outbox::DeliveryOutcome;
use rustchat::jobs::buzz_outbox_lock::{
    run_buzz_outbox_cycle_locked, spawn_locked_outbox_dispatcher, BUZZ_OUTBOX_DISPATCH_LOCK_KEY,
};
use rustchat::jobs::session_lock::SessionLockOutcome;
use rustchat::state::AppState;
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use tokio::sync::{Mutex, Notify};
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

static SERIAL: Mutex<()> = Mutex::const_new(());

struct CancelOnDrop(Vec<CancellationToken>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        for token in &self.0 {
            token.cancel();
        }
    }
}

async fn isolated_states() -> (
    common::TestApp,
    AppState,
    AppState,
    CancellationToken,
    CancellationToken,
) {
    let app = common::spawn_app().await;
    app.state.shutdown.cancel();
    let opts = (*app.db_pool.connect_options()).clone();
    let p1 = PgPoolOptions::new()
        .max_connections(8)
        .connect_with(opts.clone())
        .await
        .expect("pool 1");
    let p2 = PgPoolOptions::new()
        .max_connections(8)
        .connect_with(opts)
        .await
        .expect("pool 2");
    let t1 = CancellationToken::new();
    let t2 = CancellationToken::new();
    (
        app,
        buzz_state(&p1, &t1, 1),
        buzz_state(&p2, &t2, 1),
        t1,
        t2,
    )
}

fn buzz_state(pool: &PgPool, token: &CancellationToken, poll_secs: u64) -> AppState {
    let mut state = rustchat::testsupport::minimal_app_state();
    state.db = pool.clone();
    state.shutdown = token.clone();
    state.config.integrations.buzz = rustchat::config::BuzzIntegrationConfig {
        enabled: true,
        poll_interval_secs: poll_secs,
        max_attempts: 5,
        backoff_base_secs: 1,
        backoff_max_secs: 2,
        batch_size: 20,
        in_flight_lease_secs: 2,
        run_dispatcher: false,
    };
    state
}

struct Fixture {
    channel_id: Uuid,
}

async fn fixture(pool: &PgPool, state: &AppState) -> Fixture {
    sqlx::query("DELETE FROM integration_outbox WHERE provider = 'buzz'")
        .execute(pool)
        .await
        .unwrap();

    let connection = BuzzRepository::new(pool)
        .create_connection(
            NewBuzzConnection {
                name: format!("buzz-lock-{}", Uuid::new_v4()),
                relay_url: "https://buzz.example.com".to_string(),
                private_key: nostr::key::Keys::generate().secret_key().to_secret_hex(),
                enabled: true,
            },
            &state.config.encryption_key,
        )
        .await
        .unwrap();

    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, 'Buzz Lock Org')")
        .bind(org_id)
        .execute(pool)
        .await
        .unwrap();
    let team_id: Uuid = sqlx::query_scalar(
        "INSERT INTO teams (org_id, name, display_name) VALUES ($1, 't', 'T') RETURNING id",
    )
    .bind(org_id)
    .fetch_one(pool)
    .await
    .unwrap();
    let channel_id: Uuid = sqlx::query_scalar(
        "INSERT INTO channels (team_id, name, display_name, type) \
         VALUES ($1, 'general', 'General', 'public') RETURNING id",
    )
    .bind(team_id)
    .fetch_one(pool)
    .await
    .unwrap();

    BuzzRepository::new(pool)
        .upsert_mapping(connection.id, channel_id, Uuid::new_v4(), true)
        .await
        .unwrap();

    Fixture { channel_id }
}

async fn seed_rows(pool: &PgPool, fx: &Fixture, count: usize) {
    let mut tx = pool.begin().await.unwrap();
    for _ in 0..count {
        enqueue_message_created_in_tx(
            &mut tx,
            fx.channel_id,
            Uuid::new_v4(),
            None,
            "alice",
            "hello buzz",
        )
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
}

async fn status_counts(pool: &PgPool) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT \
            COUNT(*) FILTER (WHERE status = 'delivered'), \
            COUNT(*) FILTER (WHERE status = 'in_flight'), \
            COUNT(*) FILTER (WHERE status NOT IN ('delivered', 'in_flight')) \
         FROM integration_outbox WHERE provider = 'buzz'",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

struct TestConnector {
    inner: Arc<MockBuzzConnector>,
    entered: Arc<Notify>,
    proceed: Arc<Notify>,
    hold_first: AtomicBool,
    delay_ms: u64,
}

#[async_trait]
impl BuzzConnector for TestConnector {
    async fn submit_event(&self, event: &SignedBuzzEvent) -> DeliveryOutcome {
        if self.hold_first.swap(false, Ordering::SeqCst) {
            self.entered.notify_one();
            self.proceed.notified().await;
        } else if self.delay_ms > 0 {
            sleep(Duration::from_millis(self.delay_ms)).await;
        }
        self.inner.submit_event(event).await
    }

    async fn probe(&self) -> Result<(), String> {
        self.inner.probe().await
    }
}

struct TestProvider {
    connector: Arc<TestConnector>,
}

#[async_trait]
impl BuzzConnectorProvider for TestProvider {
    async fn connector_for(
        &self,
        _conn: &BuzzConnectionRuntime,
    ) -> Result<Arc<dyn BuzzConnector>, String> {
        Ok(self.connector.clone())
    }
}

fn provider(
    mock: &Arc<MockBuzzConnector>,
    hold_first: bool,
    delay_ms: u64,
) -> (Arc<dyn BuzzConnectorProvider>, Arc<Notify>, Arc<Notify>) {
    let entered = Arc::new(Notify::new());
    let proceed = Arc::new(Notify::new());
    let p = Arc::new(TestProvider {
        connector: Arc::new(TestConnector {
            inner: mock.clone(),
            entered: entered.clone(),
            proceed: proceed.clone(),
            hold_first: AtomicBool::new(hold_first),
            delay_ms,
        }),
    });
    (p, entered, proceed)
}

async fn try_lock_holder_pid(pool: &PgPool) -> Option<i32> {
    sqlx::query_scalar(
        "SELECT pid FROM pg_locks WHERE locktype = 'advisory' AND granted \
         AND classid = ((($1 >> 32) & 4294967295)::oid) \
         AND objid = (($1 & 4294967295)::oid) AND objsubid = 1",
    )
    .bind(BUZZ_OUTBOX_DISPATCH_LOCK_KEY)
    .fetch_optional(pool)
    .await
    .expect("pg_locks holder query")
}

#[tokio::test]
async fn concurrent_drain_cycles_are_mutually_exclusive() {
    let _serial = SERIAL.lock().await;
    let (app, s1, s2, t1, t2) = isolated_states().await;
    let cleanup_pool = &app.db_pool;
    let _guard = CancelOnDrop(vec![t1.clone(), t2.clone()]);
    let fx = fixture(cleanup_pool, &s1).await;
    seed_rows(cleanup_pool, &fx, 6).await;

    let mock = MockBuzzConnector::new(vec![]);
    let (shared_provider, entered, proceed) = provider(&mock, true, 0);

    let a = tokio::spawn({
        let s1 = s1.clone();
        let shared_provider = shared_provider.clone();
        async move { run_buzz_outbox_cycle_locked(&s1, shared_provider).await }
    });
    timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("A must enter first submit");

    let b = run_buzz_outbox_cycle_locked(&s2, shared_provider.clone())
        .await
        .expect("B cycle");
    assert_eq!(b, SessionLockOutcome::NotOwner);
    assert_eq!(mock.submit_count().await, 0, "B made no submissions");
    assert_eq!(status_counts(cleanup_pool).await, (0, 6, 0));
    let attempts_sum: i64 =
        sqlx::query_scalar("SELECT COALESCE(SUM(attempts), 0) FROM integration_outbox")
            .fetch_one(cleanup_pool)
            .await
            .unwrap();
    assert_eq!(attempts_sum, 6, "B did not increment claim attempts");

    proceed.notify_one();
    let a_out = timeout(Duration::from_secs(15), a)
        .await
        .expect("A timeout")
        .expect("A join")
        .expect("A cycle");
    assert_eq!(a_out, SessionLockOutcome::Completed(()));
    assert_eq!(status_counts(cleanup_pool).await, (6, 0, 0));
    assert_eq!(mock.submit_count().await, 6);
}

#[tokio::test]
async fn dispatcher_takeover_after_lock_session_termination() {
    let _serial = SERIAL.lock().await;
    let (app, s1, s2, t1, t2) = isolated_states().await;
    let admin_pool = &app.db_pool;
    let _guard = CancelOnDrop(vec![t1.clone(), t2.clone()]);
    let fx = fixture(admin_pool, &s1).await;
    seed_rows(admin_pool, &fx, 4).await;

    let mock = MockBuzzConnector::new(vec![]);
    let (shared_provider, ..) = provider(&mock, false, 80);
    let h1 = spawn_locked_outbox_dispatcher(s1, shared_provider.clone());
    let h2 = spawn_locked_outbox_dispatcher(s2, shared_provider);

    let mut holder_pid = None;
    for _ in 0..500 {
        if let Some(pid) = try_lock_holder_pid(admin_pool).await {
            holder_pid = Some(pid);
            break;
        }
        sleep(Duration::from_millis(10)).await;
    }
    let pid = holder_pid.expect("a dispatcher acquired the session lock");
    let killed: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1)")
        .bind(pid)
        .fetch_one(admin_pool)
        .await
        .expect("terminate lock holder");
    assert!(killed, "pg_terminate_backend({pid}) returned false");

    seed_rows(admin_pool, &fx, 4).await;
    let mut converged = false;
    for _ in 0..150 {
        if status_counts(admin_pool).await == (8, 0, 0) {
            converged = true;
            break;
        }
        sleep(Duration::from_millis(100)).await;
    }
    assert!(
        converged,
        "expected all 8 rows delivered after takeover, got {:?}",
        status_counts(admin_pool).await
    );
    assert!(mock.submit_count().await >= 8);
    let distinct_ids = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(DISTINCT remote_event_id) FROM integration_outbox \
         WHERE provider = 'buzz' AND status = 'delivered'",
    )
    .fetch_one(admin_pool)
    .await
    .unwrap();
    assert_eq!(distinct_ids, 8);

    t1.cancel();
    t2.cancel();
    timeout(Duration::from_secs(5), async {
        h1.await.expect("h1 join");
        h2.await.expect("h2 join");
    })
    .await
    .expect("dispatchers stop promptly on shutdown");
}

#[tokio::test]
async fn mid_flight_shutdown_cancels_locked_cycle_promptly() {
    let _serial = SERIAL.lock().await;
    let (app, s1, _s2, t1, t2) = isolated_states().await;
    let pool = &app.db_pool;
    let _guard = CancelOnDrop(vec![t1.clone(), t2]);
    let fx = fixture(pool, &s1).await;
    seed_rows(pool, &fx, 4).await;

    let mock = MockBuzzConnector::new(vec![]);
    let (shared_provider, entered, proceed) = provider(&mock, true, 0);
    let mut handle = spawn_locked_outbox_dispatcher(s1, shared_provider);

    timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("dispatcher entered first submit_event");
    assert!(try_lock_holder_pid(pool).await.is_some());

    t1.cancel();
    timeout(Duration::from_secs(5), &mut handle)
        .await
        .expect("locked cycle cancelled promptly without connector release")
        .expect("dispatcher join");
    proceed.notify_one();

    assert_eq!(
        status_counts(pool).await,
        (0, 4, 0),
        "cancelled mid-batch leaves claimed rows in_flight"
    );
}
