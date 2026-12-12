use std::time::Duration;

use tokio::time::timeout;

use super::*;
use crate::realtime::{EventType, WsBroadcast, WsEnvelope};

fn dummy_cmd_tx() -> mpsc::Sender<WsCommand> {
    let (tx, _rx) = mpsc::channel(1);
    tx
}

#[tokio::test]
async fn channel_broadcast_respects_exclude_user() {
    let hub = WsHub::new();

    let user_a = Uuid::new_v4();
    let user_b = Uuid::new_v4();
    let user_c = Uuid::new_v4();
    let channel_id = Uuid::new_v4();

    let (_conn_a, mut rx_a) = hub
        .add_connection(user_a, "user-a".to_string(), dummy_cmd_tx())
        .await;
    let (_conn_b, mut rx_b) = hub
        .add_connection(user_b, "user-b".to_string(), dummy_cmd_tx())
        .await;
    let (_conn_c, mut rx_c) = hub
        .add_connection(user_c, "user-c".to_string(), dummy_cmd_tx())
        .await;

    hub.subscribe_channel(user_a, channel_id).await;
    hub.subscribe_channel(user_b, channel_id).await;

    let envelope = WsEnvelope::event(
        EventType::UserTyping,
        serde_json::json!({"channel_id": channel_id}),
        Some(channel_id),
    )
    .with_broadcast(WsBroadcast {
        channel_id: Some(channel_id),
        team_id: None,
        user_id: None,
        exclude_user_id: Some(user_a),
        user_ids: None,
    });

    hub.broadcast(envelope).await;

    let b_msg = timeout(Duration::from_millis(250), rx_b.recv()).await;
    assert!(b_msg.is_ok(), "channel subscriber should receive broadcast");

    let a_msg = timeout(Duration::from_millis(150), rx_a.recv()).await;
    assert!(a_msg.is_err(), "excluded user must not receive broadcast");

    let c_msg = timeout(Duration::from_millis(150), rx_c.recv()).await;
    assert!(
        c_msg.is_err(),
        "non-subscriber should not receive channel broadcast"
    );
}

#[tokio::test]
async fn direct_user_broadcast_targets_only_user() {
    let hub = WsHub::new();

    let target = Uuid::new_v4();
    let other = Uuid::new_v4();

    let (_target_conn, mut target_rx) = hub
        .add_connection(target, "target".to_string(), dummy_cmd_tx())
        .await;
    let (_other_conn, mut other_rx) = hub
        .add_connection(other, "other".to_string(), dummy_cmd_tx())
        .await;

    let envelope = WsEnvelope::event(
        EventType::ChannelSubscribed,
        serde_json::json!({"ok": true}),
        None,
    )
    .with_broadcast(WsBroadcast {
        user_id: Some(target),
        channel_id: None,
        team_id: None,
        exclude_user_id: None,
        user_ids: None,
    });

    hub.broadcast(envelope).await;

    let target_msg = timeout(Duration::from_millis(250), target_rx.recv()).await;
    assert!(
        target_msg.is_ok(),
        "target user should receive direct message"
    );

    let other_msg = timeout(Duration::from_millis(150), other_rx.recv()).await;
    assert!(
        other_msg.is_err(),
        "other users should not receive direct message"
    );
}

#[tokio::test]
async fn audience_broadcast_targets_only_listed_users() {
    let hub = WsHub::new();

    let user_a = Uuid::new_v4();
    let user_b = Uuid::new_v4();
    let user_c = Uuid::new_v4();
    let unknown = Uuid::new_v4();

    let (_conn_a, mut rx_a) = hub
        .add_connection(user_a, "user-a".to_string(), dummy_cmd_tx())
        .await;
    let (_conn_b, mut rx_b) = hub
        .add_connection(user_b, "user-b".to_string(), dummy_cmd_tx())
        .await;
    let (_conn_c, mut rx_c) = hub
        .add_connection(user_c, "user-c".to_string(), dummy_cmd_tx())
        .await;

    let envelope = WsEnvelope::event(
        EventType::UserPresence,
        serde_json::json!({"status": "online"}),
        None,
    )
    .with_broadcast(WsBroadcast {
        channel_id: None,
        team_id: None,
        user_id: None,
        exclude_user_id: None,
        user_ids: Some(vec![user_a, user_b, unknown]),
    });

    hub.broadcast(envelope).await;

    let a_msg = timeout(Duration::from_millis(250), rx_a.recv()).await;
    assert!(a_msg.is_ok(), "listed user should receive broadcast");

    let b_msg = timeout(Duration::from_millis(250), rx_b.recv()).await;
    assert!(b_msg.is_ok(), "listed user should receive broadcast");

    let c_msg = timeout(Duration::from_millis(150), rx_c.recv()).await;
    assert!(c_msg.is_err(), "unlisted user must not receive broadcast");
}

#[tokio::test]
async fn audience_broadcast_respects_exclude_user() {
    let hub = WsHub::new();

    let user_a = Uuid::new_v4();
    let user_b = Uuid::new_v4();

    let (_conn_a, mut rx_a) = hub
        .add_connection(user_a, "user-a".to_string(), dummy_cmd_tx())
        .await;
    let (_conn_b, mut rx_b) = hub
        .add_connection(user_b, "user-b".to_string(), dummy_cmd_tx())
        .await;

    let envelope = WsEnvelope::event(
        EventType::UserPresence,
        serde_json::json!({"status": "away"}),
        None,
    )
    .with_broadcast(WsBroadcast {
        channel_id: None,
        team_id: None,
        user_id: None,
        exclude_user_id: Some(user_b),
        user_ids: Some(vec![user_a, user_b]),
    });

    hub.broadcast(envelope).await;

    let a_msg = timeout(Duration::from_millis(250), rx_a.recv()).await;
    assert!(a_msg.is_ok(), "non-excluded audience member receives");

    let b_msg = timeout(Duration::from_millis(150), rx_b.recv()).await;
    assert!(b_msg.is_err(), "excluded audience member must not receive");
}

#[tokio::test]
async fn empty_audience_delivers_to_nobody() {
    let hub = WsHub::new();

    let channel_user = Uuid::new_v4();
    let team_user = Uuid::new_v4();
    let direct_user = Uuid::new_v4();
    let channel_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();

    let (_channel_conn, mut channel_rx) = hub
        .add_connection(channel_user, "channel-user".to_string(), dummy_cmd_tx())
        .await;
    let (_team_conn, mut team_rx) = hub
        .add_connection(team_user, "team-user".to_string(), dummy_cmd_tx())
        .await;
    let (_direct_conn, mut direct_rx) = hub
        .add_connection(direct_user, "direct-user".to_string(), dummy_cmd_tx())
        .await;

    hub.subscribe_channel(channel_user, channel_id).await;
    hub.subscribe_team(team_user, team_id).await;

    // Every fallback route is populated with a connected target. An empty
    // explicit audience must suppress all of them.
    let envelope = WsEnvelope::event(
        EventType::UserPresence,
        serde_json::json!({"status": "offline"}),
        Some(channel_id),
    )
    .with_broadcast(WsBroadcast {
        channel_id: Some(channel_id),
        team_id: Some(team_id),
        user_id: Some(direct_user),
        exclude_user_id: None,
        user_ids: Some(Vec::new()),
    });

    hub.broadcast(envelope).await;

    let channel_msg = timeout(Duration::from_millis(150), channel_rx.recv()).await;
    assert!(
        channel_msg.is_err(),
        "empty audience must suppress channel fallback routing"
    );

    let team_msg = timeout(Duration::from_millis(150), team_rx.recv()).await;
    assert!(
        team_msg.is_err(),
        "empty audience must suppress team fallback routing"
    );

    let direct_msg = timeout(Duration::from_millis(150), direct_rx.recv()).await;
    assert!(
        direct_msg.is_err(),
        "empty audience must suppress direct-user fallback routing"
    );
}

#[tokio::test]
async fn audience_takes_precedence_over_channel_subscribers() {
    let hub = WsHub::new();

    let audience_user = Uuid::new_v4();
    let excluded_audience_user = Uuid::new_v4();
    let channel_user = Uuid::new_v4();
    let team_user = Uuid::new_v4();
    let direct_user = Uuid::new_v4();
    let channel_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();

    let (_audience_conn, mut audience_rx) = hub
        .add_connection(audience_user, "audience".to_string(), dummy_cmd_tx())
        .await;
    let (_excluded_conn, mut excluded_rx) = hub
        .add_connection(
            excluded_audience_user,
            "excluded-audience".to_string(),
            dummy_cmd_tx(),
        )
        .await;
    let (_channel_conn, mut channel_rx) = hub
        .add_connection(channel_user, "channel-user".to_string(), dummy_cmd_tx())
        .await;
    let (_team_conn, mut team_rx) = hub
        .add_connection(team_user, "team-user".to_string(), dummy_cmd_tx())
        .await;
    let (_direct_conn, mut direct_rx) = hub
        .add_connection(direct_user, "direct-user".to_string(), dummy_cmd_tx())
        .await;

    hub.subscribe_channel(channel_user, channel_id).await;
    hub.subscribe_team(team_user, team_id).await;

    // Every fallback route names a connected user who would otherwise receive.
    let envelope = WsEnvelope::event(
        EventType::UserPresence,
        serde_json::json!({"status": "online"}),
        Some(channel_id),
    )
    .with_broadcast(WsBroadcast {
        channel_id: Some(channel_id),
        team_id: Some(team_id),
        user_id: Some(direct_user),
        exclude_user_id: Some(excluded_audience_user),
        user_ids: Some(vec![audience_user, excluded_audience_user]),
    });

    hub.broadcast(envelope).await;

    let audience_msg = timeout(Duration::from_millis(250), audience_rx.recv()).await;
    assert!(
        audience_msg.is_ok(),
        "audience member receives despite fallback routes"
    );

    let excluded_msg = timeout(Duration::from_millis(150), excluded_rx.recv()).await;
    assert!(
        excluded_msg.is_err(),
        "excluded audience member must not receive"
    );

    let channel_msg = timeout(Duration::from_millis(150), channel_rx.recv()).await;
    assert!(
        channel_msg.is_err(),
        "channel subscriber outside the audience must not receive"
    );

    let team_msg = timeout(Duration::from_millis(150), team_rx.recv()).await;
    assert!(
        team_msg.is_err(),
        "team subscriber outside the audience must not receive"
    );

    let direct_msg = timeout(Duration::from_millis(150), direct_rx.recv()).await;
    assert!(
        direct_msg.is_err(),
        "direct-user target outside the audience must not receive"
    );
}

#[tokio::test]
async fn audience_delivers_one_copy_per_connection() {
    let hub = WsHub::new();

    let user = Uuid::new_v4();

    let (_conn1, mut rx1) = hub
        .add_connection(user, "user".to_string(), dummy_cmd_tx())
        .await;
    let (_conn2, mut rx2) = hub
        .add_connection(user, "user".to_string(), dummy_cmd_tx())
        .await;

    // Repeating a user id in the audience must not duplicate delivery.
    let envelope = WsEnvelope::event(
        EventType::UserPresence,
        serde_json::json!({"status": "online"}),
        None,
    )
    .with_broadcast(WsBroadcast {
        channel_id: None,
        team_id: None,
        user_id: None,
        exclude_user_id: None,
        user_ids: Some(vec![user, user]),
    });

    hub.broadcast(envelope).await;

    let first = timeout(Duration::from_millis(250), rx1.recv()).await;
    assert!(first.is_ok(), "first connection receives one copy");
    let duplicate = timeout(Duration::from_millis(150), rx1.recv()).await;
    assert!(duplicate.is_err(), "first connection receives no duplicate");

    let second = timeout(Duration::from_millis(250), rx2.recv()).await;
    assert!(second.is_ok(), "second connection receives one copy");
    let duplicate = timeout(Duration::from_millis(150), rx2.recv()).await;
    assert!(
        duplicate.is_err(),
        "second connection receives no duplicate"
    );
}

#[tokio::test]
async fn channel_subscription_cleaned_on_last_disconnect() {
    let hub = WsHub::new();
    let user = Uuid::new_v4();
    let channel = Uuid::new_v4();

    let (_conn, _rx) = hub
        .add_connection(user, "u".to_string(), dummy_cmd_tx())
        .await;
    hub.subscribe_channel(user, channel).await;
    hub.remove_connection(user, _conn).await;

    let subs = hub.channel_subscriptions.read().await;
    assert!(!subs.contains_key(&channel));
}

#[tokio::test]
async fn channel_subscription_not_cleaned_when_other_connections_remain() {
    let hub = WsHub::new();
    let user = Uuid::new_v4();
    let channel = Uuid::new_v4();

    let (conn1, _rx1) = hub
        .add_connection(user, "u".to_string(), dummy_cmd_tx())
        .await;
    let (conn2, _rx2) = hub
        .add_connection(user, "u".to_string(), dummy_cmd_tx())
        .await;
    hub.subscribe_channel(user, channel).await;

    hub.remove_connection(user, conn1).await;
    {
        let subs = hub.channel_subscriptions.read().await;
        assert!(subs.get(&channel).unwrap().contains(&user));
    }

    hub.remove_connection(user, conn2).await;
    let subs = hub.channel_subscriptions.read().await;
    assert!(!subs.contains_key(&channel));
}

#[tokio::test]
async fn unsubscribe_channel_removes_empty_entry() {
    let hub = WsHub::new();
    let user = Uuid::new_v4();
    let channel = Uuid::new_v4();

    let (_conn, _rx) = hub
        .add_connection(user, "u".to_string(), dummy_cmd_tx())
        .await;
    hub.subscribe_channel(user, channel).await;
    hub.unsubscribe_channel(user, channel).await;

    let subs = hub.channel_subscriptions.read().await;
    assert!(!subs.contains_key(&channel));

    let rev = hub.user_channel_subscriptions.read().await;
    assert!(!rev.contains_key(&user));
}

#[tokio::test]
async fn team_subscription_cleaned_on_last_disconnect() {
    let hub = WsHub::new();
    let user = Uuid::new_v4();
    let team = Uuid::new_v4();

    let (_conn, _rx) = hub
        .add_connection(user, "u".to_string(), dummy_cmd_tx())
        .await;
    hub.subscribe_team(user, team).await;
    hub.remove_connection(user, _conn).await;

    let subs = hub.team_subscriptions.read().await;
    assert!(!subs.contains_key(&team));
}

#[tokio::test]
async fn unsubscribe_team_removes_empty_entry() {
    let hub = WsHub::new();
    let user = Uuid::new_v4();
    let team = Uuid::new_v4();

    let (_conn, _rx) = hub
        .add_connection(user, "u".to_string(), dummy_cmd_tx())
        .await;
    hub.subscribe_team(user, team).await;
    hub.unsubscribe_team(user, team).await;

    let subs = hub.team_subscriptions.read().await;
    assert!(!subs.contains_key(&team));

    let rev = hub.user_team_subscriptions.read().await;
    assert!(!rev.contains_key(&user));
}

#[tokio::test]
async fn close_all_with_code_does_not_hold_connections_lock() {
    let hub = WsHub::new();
    let user = Uuid::new_v4();

    // Add a normal connection and a slow connection whose command queue
    // will block, keeping the close tasks alive long enough to test lock
    // behaviour.
    let (normal_conn, _rx) = hub
        .add_connection(user, "u".to_string(), dummy_cmd_tx())
        .await;
    let (blocking_tx, _blocking_rx) = mpsc::channel(1);
    blocking_tx
        .try_send(WsCommand::Close(0, "block".to_string()))
        .ok();
    let (slow_conn, _rx2) = hub.add_connection(user, "u".to_string(), blocking_tx).await;

    let hub_clone = hub.clone();
    let close_fut = tokio::spawn(async move {
        hub_clone.close_all_with_code(1012, "shutdown").await;
    });

    // Try to add a new connection while close_all_with_code is in progress.
    // If the connections lock were still held, this would time out.
    let add_result = tokio::time::timeout(
        Duration::from_millis(500),
        hub.add_connection(Uuid::new_v4(), "new".to_string(), dummy_cmd_tx()),
    )
    .await;

    assert!(
        add_result.is_ok(),
        "add_connection should not be blocked by close_all_with_code"
    );

    let _ = close_fut.await;

    hub.remove_connection(user, normal_conn).await;
    hub.remove_connection(user, slow_conn).await;
}
