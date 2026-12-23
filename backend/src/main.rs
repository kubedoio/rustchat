use rustchat::{bootstrap, config::Config, db, realtime::WsHub, storage::S3Client, telemetry};
use std::net::SocketAddr;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Install the process-wide rustls crypto provider (required for rustls 0.23+).
    // aws-lc-rs is the provider recommended by rustls: it supports post-quantum
    // key exchange and is already linked through the AWS SDK's HTTP client.
    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .expect("Failed to install rustls aws-lc-rs crypto provider");

    // Load environment from .env file if present
    dotenvy::dotenv().ok();

    // Load configuration
    let config = Config::load()?;

    // Initialize telemetry (logging/tracing). The guard owns the optional OTLP
    // exporter and is flushed on the process exit path below.
    let telemetry_guard = telemetry::init(&config.log_level);

    // Refuse to start with a malformed capability manifest so clients never
    // receive inconsistent compatibility flags.
    if let Err(error) = rustchat::mattermost_compat::capabilities::validate() {
        tracing::error!(error = %error, "invalid capability manifest; refusing to start");
        return Err(anyhow::Error::new(error));
    }

    info!("Starting rustchat server v{}", env!("CARGO_PKG_VERSION"));

    if config.auth_session_enforcement {
        info!("AUTH_SESSION_ENFORCEMENT=on: legacy JWTs without sid/jti/ver are rejected");
    } else {
        warn!(
            "AUTH_SESSION_ENFORCEMENT=off: sid-less legacy JWTs are accepted on non-privileged routes only; privileged/admin routes reject them during the migration window (remove this escape hatch before GA, target 2027-03-31)"
        );
    }

    // Connect to database and run migrations
    let db_pool = db::connect_with_config(&config.database_url, &config.db_pool).await?;
    info!("Database connected and migrations applied");

    // Seed admin user if configured
    if let (Some(admin_email), Some(admin_password)) = (&config.admin_user, &config.admin_password)
    {
        let user_exists = sqlx::query("SELECT 1 FROM users WHERE email = $1")
            .bind(admin_email)
            .fetch_optional(&db_pool)
            .await?;

        if user_exists.is_none() {
            info!("Creating initial admin user: {}", admin_email);
            let password_hash = rustchat::auth::hash_password(admin_password)?;
            let username = admin_email.split('@').next().unwrap_or("admin");

            sqlx::query(
                r#"
                INSERT INTO users (username, email, password_hash, role, is_active, display_name, email_verified, email_verified_at)
                VALUES ($1, $2, $3, 'system_admin', true, 'System Admin', true, NOW())
                "#,
            )
            .bind(username)
            .bind(admin_email)
            .bind(password_hash)
            .execute(&db_pool)
            .await?;

            info!("Admin user created successfully");
        } else {
            info!("Admin user already exists, skipping creation");
        }
    }

    // Shutdown coordination token
    let shutdown_token = CancellationToken::new();

    // Create WebSocket hub
    let ws_hub = WsHub::new();
    info!("WebSocket hub initialized");

    // Initialize Redis Pool
    let redis_cfg = deadpool_redis::Config::from_url(&config.redis_url);
    let redis_pool = redis_cfg.create_pool(Some(deadpool_redis::Runtime::Tokio1))?;
    info!("Redis pool initialized");

    let cluster_broadcast = rustchat::realtime::ClusterBroadcast::new(
        redis_pool.clone(),
        config.redis_url.clone(),
        ws_hub.clone(),
    );
    match cluster_broadcast.start(shutdown_token.child_token()).await {
        Ok(()) => {
            ws_hub.set_cluster_broadcast(cluster_broadcast).await;
            info!("WebSocket cluster fan-out enabled");
        }
        Err(e) => {
            if config.require_cluster_fanout {
                anyhow::bail!(
                    "Failed to start websocket cluster fan-out and RUSTCHAT_REQUIRE_CLUSTER_FANOUT=true: {}",
                    e
                );
            }
            warn!(error = %e, "Failed to start websocket cluster fan-out; continuing in single-node mode");
        }
    }

    // Create S3 client
    let s3_client = S3Client::new(
        config.s3_endpoint.clone(),
        config.s3_public_endpoint.clone(),
        config.s3_bucket.clone(),
        config.s3_access_key.clone(),
        config.s3_secret_key.clone(),
        config.s3_region.clone(),
    );

    // Ensure S3 bucket exists - fail fast if storage is misconfigured
    match s3_client.ensure_bucket().await {
        Ok(()) => info!("S3 bucket verified/created successfully"),
        Err(e) => {
            // In production, storage is critical - fail startup
            if config.is_production() {
                anyhow::bail!(
                    "Failed to initialize S3 storage: {}. Check your S3 configuration.",
                    e
                );
            } else {
                // In dev, log warning but continue
                tracing::warn!("S3 bucket initialization failed (dev mode): {}", e);
            }
        }
    }

    // Build the application: shared dependencies, one AppState, supervised
    // background workers, and the pure HTTP router.
    let app = bootstrap::build_application(bootstrap::BootstrapInputs {
        db: db_pool,
        redis: redis_pool,
        s3_client,
        ws_hub,
        config: config.clone(),
        shutdown: shutdown_token.clone(),
    });
    let state = app.state.clone();

    // Start server
    let addr: SocketAddr = format!("{}:{}", config.server_host, config.server_port)
        .parse()
        .expect("Invalid server address");

    info!("Listening on http://{}", addr);

    let listener = tokio::net::TcpListener::bind(addr).await?;
    let state_for_shutdown = state.clone();
    let supervisor = app.supervisor;
    let serve_result = axum::serve(
        listener,
        app.router
            .into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        shutdown_signal().await;
        // Signal all background loops to exit cleanly before closing websockets.
        state_for_shutdown.shutdown.cancel();
        state_for_shutdown
            .ws_hub
            .close_all_with_code(1012, "Service restarting")
            .await;
        // Wait (bounded) for the supervised background workers to finish.
        supervisor.shutdown().await;
    })
    .await;

    // Flush any buffered OTLP spans. This is bounded and never prevents exit.
    telemetry_guard.shutdown().await;

    serve_result?;

    Ok(())
}

/// Wait for a shutdown signal (Ctrl+C or SIGTERM).
async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install signal handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}
