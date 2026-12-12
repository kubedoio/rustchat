use super::*;
use serde_json::json;

#[test]
fn test_connection_state_sequence() {
    let state = ConnectionState::new("test-123".to_string(), Uuid::new_v4(), 0);

    assert_eq!(state.current_sequence(), 0);
    assert_eq!(state.next_sequence(), 0);
    assert_eq!(state.current_sequence(), 1);
    assert_eq!(state.next_sequence(), 1);
    assert_eq!(state.current_sequence(), 2);
}

#[test]
fn test_message_buffering() {
    let state = ConnectionState::new("test-123".to_string(), Uuid::new_v4(), 0);

    // Add some messages
    for i in 0..10 {
        state.buffer_message(i, json!({"test": i}));
    }

    // Get missed messages
    let missed = state.get_missed_messages(5);
    assert_eq!(missed.len(), 4); // seq 6, 7, 8, 9
    assert_eq!(missed[0].seq, 6);
    assert_eq!(missed[3].seq, 9);
}

#[test]
fn test_buffer_size_limit() {
    let state = ConnectionState::new("test-123".to_string(), Uuid::new_v4(), 0);

    // Add more messages than buffer size
    for i in 0..(MESSAGE_BUFFER_SIZE + 10) as i64 {
        state.buffer_message(i, json!({"test": i}));
    }

    let buffer = state.message_buffer.lock().expect("mutex poisoned");
    assert_eq!(buffer.len(), MESSAGE_BUFFER_SIZE);
}

#[test]
fn replay_gap_helper_covers_empty_contiguous_evicted_and_ahead() {
    // Empty ring: a fresh stream requested at 0 is contiguous.
    let empty = ConnectionState::new("empty".to_string(), Uuid::new_v4(), 1);
    assert_eq!(empty.highest_assigned_seq(), 0);
    assert_eq!(empty.oldest_buffered_seq(), None);
    assert!(!empty.replay_gap(0));

    // Contiguous ring: seq 1..=5 assigned and buffered.
    let contiguous = ConnectionState::new("contiguous".to_string(), Uuid::new_v4(), 1);
    for _ in 0..5 {
        let seq = contiguous.next_sequence();
        contiguous.buffer_message(seq, json!({"seq": seq}));
    }
    assert_eq!(contiguous.highest_assigned_seq(), 5);
    assert_eq!(contiguous.oldest_buffered_seq(), Some(1));
    assert!(!contiguous.replay_gap(0));
    assert!(!contiguous.replay_gap(3));
    assert!(!contiguous.replay_gap(5));

    // Evicted prefix: only 11..=138 remain after 138 assignments.
    let evicted = ConnectionState::new("evicted".to_string(), Uuid::new_v4(), 1);
    for _ in 0..(MESSAGE_BUFFER_SIZE + 10) {
        let seq = evicted.next_sequence();
        evicted.buffer_message(seq, json!({"seq": seq}));
    }
    assert_eq!(evicted.highest_assigned_seq(), 138);
    assert_eq!(evicted.oldest_buffered_seq(), Some(11));
    assert!(evicted.replay_gap(5), "needed prefix was evicted");
    assert!(!evicted.replay_gap(12), "next needed seq is still buffered");

    // Client ahead of what was ever assigned.
    assert!(contiguous.replay_gap(9));
}

#[tokio::test]
async fn test_resume_or_create() {
    let store = ConnectionStore::new(tokio_util::sync::CancellationToken::new());
    let user_id = Uuid::new_v4();

    // Create new connection
    let created = store.resume_or_create(None, user_id, None).await;
    assert!(!created.is_resumed);
    assert_eq!(created.source, ResumeSource::Fresh);
    assert!(created.missed.is_empty());
    assert!(created.resync.is_none());

    let conn_id = created.state.connection_id.clone();

    // Add some messages
    for i in 0..5 {
        store.queue_message(&conn_id, json!({"msg": i}));
    }

    // Disconnect
    store.disconnect_connection(&conn_id);

    // Resume
    let resumed = store
        .resume_or_create(Some(conn_id.clone()), user_id, Some(3))
        .await;

    assert!(resumed.is_resumed);
    assert_eq!(resumed.source, ResumeSource::Memory);
    assert!(resumed.resync.is_none());
    assert_eq!(resumed.missed.len(), 2); // seq 4 and 5
    assert_eq!(resumed.missed[0].seq, 4);
    assert_eq!(resumed.missed[1].seq, 5);
    assert_eq!(resumed.state.connection_id, conn_id);
}

#[tokio::test]
async fn test_memory_gap_without_durable_returns_replay_window_resync() {
    let store = ConnectionStore::new(tokio_util::sync::CancellationToken::new());
    let user_id = Uuid::new_v4();

    let created = store.resume_or_create(None, user_id, None).await;
    let conn_id = created.state.connection_id.clone();
    for i in 0..5 {
        store.queue_message(&conn_id, json!({"msg": i}));
    }
    store.disconnect_connection(&conn_id);

    // The client claims a sequence above anything assigned; the memory ring
    // cannot satisfy it and durable replay is disabled (in-memory store).
    let outcome = store
        .resume_or_create(Some(conn_id.clone()), user_id, Some(9))
        .await;

    assert!(!outcome.is_resumed);
    assert_eq!(outcome.source, ResumeSource::Fresh);
    assert!(outcome.missed.is_empty());
    assert_ne!(outcome.state.connection_id, conn_id);

    let resync = outcome.resync.expect("gap must produce a resync notice");
    assert_eq!(resync.reason, "replay_window_exceeded");
    assert_eq!(resync.last_seq, Some(5));
    assert_eq!(resync.connection_id, outcome.state.connection_id);
}

#[tokio::test]
async fn test_new_connection_first_queued_sequence_is_one() {
    let store = ConnectionStore::new(tokio_util::sync::CancellationToken::new());
    let user_id = Uuid::new_v4();

    let created = store.resume_or_create(None, user_id, None).await;
    let first = store
        .queue_message(&created.state.connection_id, json!({"msg":"first"}))
        .expect("message should be queued");

    assert_eq!(first, 1);
}

#[tokio::test]
async fn test_remove_connection_drops_empty_user_index_entry() {
    let store = ConnectionStore::new(tokio_util::sync::CancellationToken::new());
    let user_id = Uuid::new_v4();

    let state_a = store.resume_or_create(None, user_id, None).await.state;
    let state_b = store.resume_or_create(None, user_id, None).await.state;

    store.remove_connection(&state_a.connection_id);
    // Entry survives while another connection for the user remains.
    assert!(store.user_connections.get(&user_id).is_some());
    assert_eq!(store.get_user_connections(user_id).len(), 1);

    store.remove_connection(&state_b.connection_id);
    // The per-user index entry must be removed entirely once empty, so
    // per-user Vec entries cannot accumulate unboundedly.
    assert!(store.user_connections.get(&user_id).is_none());
    assert!(store.get_user_connections(user_id).is_empty());
}

#[tokio::test]
async fn test_new_connection_with_requested_sequence_starts_at_one() {
    let store = ConnectionStore::new(tokio_util::sync::CancellationToken::new());
    let user_id = Uuid::new_v4();

    let created = store.resume_or_create(None, user_id, Some(10)).await;
    let first = store
        .queue_message(&created.state.connection_id, json!({"msg":"first"}))
        .expect("message should be queued");

    assert_eq!(first, 1);
}

#[tokio::test]
async fn test_unknown_resume_connection_id_creates_new_connection_id() {
    let store = ConnectionStore::new(tokio_util::sync::CancellationToken::new());
    let user_id = Uuid::new_v4();
    let requested_connection_id = Uuid::new_v4().to_string();

    let outcome = store
        .resume_or_create(Some(requested_connection_id.clone()), user_id, Some(10))
        .await;

    assert!(!outcome.is_resumed);
    assert_eq!(outcome.source, ResumeSource::Fresh);
    assert!(outcome.missed.is_empty());
    // Unknown id is the established reset signal: no resync notice.
    assert!(outcome.resync.is_none());
    assert_ne!(outcome.state.connection_id, requested_connection_id);

    let first = store
        .queue_message(&outcome.state.connection_id, json!({"msg":"first"}))
        .expect("message should be queued");
    assert_eq!(first, 1);
}

#[tokio::test]
async fn test_resume_rejects_connection_hijack() {
    let store = ConnectionStore::new(tokio_util::sync::CancellationToken::new());
    let owner_id = Uuid::new_v4();
    let attacker_id = Uuid::new_v4();

    let owner_conn = store.resume_or_create(None, owner_id, None).await.state;
    let owner_connection_id = owner_conn.connection_id.clone();
    store.disconnect_connection(&owner_connection_id);

    let outcome = store
        .resume_or_create(Some(owner_connection_id.clone()), attacker_id, Some(0))
        .await;

    assert!(!outcome.is_resumed);
    assert_eq!(outcome.source, ResumeSource::Fresh);
    assert!(outcome.missed.is_empty());
    assert!(outcome.resync.is_none());
    assert_ne!(outcome.state.connection_id, owner_connection_id);

    let original = store
        .get_connection(&owner_connection_id)
        .expect("original owner state should remain");
    assert_eq!(original.user_id, owner_id);
}
