use super::*;
use serde_json::json;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn queue_full_resync_is_coalesced_on_the_control_channel() {
    let (cmd_tx, _cmd_rx) = mpsc::channel(1);
    let (close_tx, _close_rx) = tokio::sync::watch::channel(None);
    let (resync_tx, resync_rx) = mpsc::channel(1);
    let (event_tx, event_rx) = mpsc::channel(1);
    let store = ConnectionStore::new(CancellationToken::new());
    let state = ConnectionState::new("test-conn".to_string(), Uuid::nil(), 1);

    let actor = WebSocketActor {
        connection_id: "test-conn".to_string(),
        user_id: Uuid::nil(),
        state,
        store,
        cmd_tx,
        close_tx,
        resync_tx,
        event_rx: Mutex::new(event_rx),
        resync_rx: Mutex::new(resync_rx),
        last_activity: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        is_closing: Arc::new(AtomicBool::new(false)),
        remote_addr: None,
    };

    // The general event queue stays empty; the resync still arrives. A
    // second saturation is coalesced while one is pending.
    actor.notify_queue_full();
    actor.notify_queue_full();
    match actor.recv().await {
        Some(WsEvent::ResyncRequired { reason }) => assert_eq!(reason, "queue_full"),
        other => panic!("expected queue_full resync, got {other:?}"),
    }
    drop(event_tx);
}

#[test]
fn test_close_codes() {
    assert_eq!(close_codes::NORMAL, 1000);
    assert_eq!(close_codes::GOING_AWAY, 1001);
    assert_eq!(close_codes::POLICY_VIOLATION, 1008);
    assert_eq!(close_codes::INTERNAL_ERROR, 1011);
}

#[test]
fn replay_message_preserves_broadcast() {
    let payload = json!({
        "event": "typing",
        "data": { "user_id": "abc" },
        "broadcast": {
            "omit_users": null,
            "user_id": "u1",
            "channel_id": "c1",
            "team_id": "t1"
        }
    });

    let msg = replay_message_to_ws_message(42, &payload);
    assert_eq!(msg.seq, Some(42));
    assert_eq!(msg.event, "typing");
    assert_eq!(msg.broadcast.user_id, "u1");
    assert_eq!(msg.broadcast.channel_id, "c1");
    assert_eq!(msg.broadcast.team_id, "t1");
}

#[test]
fn replay_message_defaults_broadcast_when_missing() {
    let payload = json!({
        "event": "posted",
        "data": { "post": "{}" }
    });

    let msg = replay_message_to_ws_message(7, &payload);
    assert_eq!(msg.seq, Some(7));
    assert_eq!(msg.broadcast.user_id, "");
    assert_eq!(msg.broadcast.channel_id, "");
    assert_eq!(msg.broadcast.team_id, "");
}

mod close_echo {
    use super::*;
    use axum::{
        extract::{ws::WebSocketUpgrade, State},
        response::IntoResponse,
        routing::get,
        Router,
    };
    use tokio_tungstenite::tungstenite::{
        protocol::CloseFrame as ClientCloseFrame, Message as ClientMessage,
    };

    async fn actor_ws_handler(
        ws: WebSocketUpgrade,
        State(store): State<Arc<ConnectionStore>>,
    ) -> axum::response::Response {
        ws.on_upgrade(move |socket| async move {
            let startup =
                WebSocketActor::new(socket, store, Uuid::new_v4(), None, None, None).await;
            let actor = startup.actor;
            while let Some(event) = actor.recv().await {
                if matches!(event, WsEvent::Closed(_)) {
                    // Keep the actor handle alive until the I/O task finishes cleanup.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    break;
                }
            }
        })
        .into_response()
    }

    async fn run_client_close_scenario(client_frame: Option<ClientCloseFrame<'static>>) {
        tokio::time::timeout(Duration::from_secs(15), async {
            let store = ConnectionStore::new(CancellationToken::new());
            let app = Router::new()
                .route("/ws", get(actor_ws_handler))
                .with_state(store);
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind loopback");
            let addr = listener.local_addr().expect("local addr");
            let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
            let server = tokio::spawn(async move {
                axum::serve(listener, app)
                    .with_graceful_shutdown(async move {
                        let _ = shutdown_rx.await;
                    })
                    .await
                    .expect("serve websocket");
            });

            let url = format!("ws://{addr}/ws");
            let (mut client, _) = tokio_tungstenite::connect_async(url)
                .await
                .expect("connect client");
            client
                .send(ClientMessage::Close(client_frame.clone()))
                .await
                .expect("send close");

            let echoed = timeout(Duration::from_secs(5), client.next())
                .await
                .expect("timed out waiting for close echo")
                .expect("EOF before close echo")
                .expect("websocket error instead of close echo");

            match (echoed, &client_frame) {
                (ClientMessage::Close(Some(frame)), Some(expected)) => {
                    assert_eq!(u16::from(frame.code), 1000);
                    assert_eq!(u16::from(expected.code), 1000);
                    assert_eq!(frame.reason, expected.reason);
                }
                (ClientMessage::Close(frame), None) => {
                    assert!(
                        frame.as_ref().map(|f| u16::from(f.code)) != Some(1001),
                        "must not fall back to 1001"
                    );
                }
                (other, _) => panic!("expected Close echo, got {other:?}"),
            }

            drop(client);
            let _ = shutdown_tx.send(());
            timeout(Duration::from_secs(5), server)
                .await
                .expect("server shutdown timed out")
                .expect("server task panicked");
        })
        .await
        .expect("scenario timed out");
    }

    #[tokio::test]
    async fn client_close_1000_with_reason_is_echoed_before_tcp_close() {
        run_client_close_scenario(Some(ClientCloseFrame {
            code: 1000.into(),
            reason: "done".into(),
        }))
        .await;
    }

    #[tokio::test]
    async fn client_close_without_payload_completes_close_handshake() {
        run_client_close_scenario(None).await;
    }
}
