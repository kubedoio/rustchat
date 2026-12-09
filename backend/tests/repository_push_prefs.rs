//! DB-backed regression tests for push-notification preference loading.
//!
//! The pure decision matrix lives in `services::posts::posting`; these tests
//! cover the SQL that feeds it, including the active-user filter.

mod common;

use common::spawn_app;
use rustchat::repositories::{ChannelRepository, UserRepository};
use uuid::Uuid;

struct Fixture {
    app: common::TestApp,
    org_id: Uuid,
    channel_id: Uuid,
}

async fn fixture() -> Fixture {
    let app = spawn_app().await;

    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_id)
        .bind(format!("push-prefs-org-{}", &org_id.to_string()[..8]))
        .execute(&app.db_pool)
        .await
        .expect("organization should be inserted");

    let team_id = Uuid::new_v4();
    sqlx::query("INSERT INTO teams (id, org_id, name, display_name) VALUES ($1, $2, $3, $4)")
        .bind(team_id)
        .bind(org_id)
        .bind(format!("push-prefs-team-{}", &team_id.to_string()[..8]))
        .bind("Push Prefs Team")
        .execute(&app.db_pool)
        .await
        .expect("team should be inserted");

    let channel_id = Uuid::new_v4();
    sqlx::query("INSERT INTO channels (id, team_id, name, type) VALUES ($1, $2, $3, 'public')")
        .bind(channel_id)
        .bind(team_id)
        .bind(format!(
            "push-prefs-channel-{}",
            &channel_id.to_string()[..8]
        ))
        .execute(&app.db_pool)
        .await
        .expect("channel should be inserted");

    Fixture {
        app,
        org_id,
        channel_id,
    }
}

async fn insert_user(
    app: &common::TestApp,
    org_id: Uuid,
    suffix: &str,
    is_active: bool,
    deleted_at: Option<chrono::DateTime<chrono::Utc>>,
) -> Uuid {
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"
        INSERT INTO users (
            id, org_id, username, email, password_hash, is_active, deleted_at
        )
        VALUES ($1, $2, $3, $4, 'test-hash', $5, $6)
        "#,
    )
    .bind(user_id)
    .bind(org_id)
    .bind(format!("pushpref_{suffix}"))
    .bind(format!("pushpref_{suffix}@example.com"))
    .bind(is_active)
    .bind(deleted_at)
    .execute(&app.db_pool)
    .await
    .expect("user should be inserted");
    user_id
}

async fn add_member(
    app: &common::TestApp,
    channel_id: Uuid,
    user_id: Uuid,
    notify_props: serde_json::Value,
) {
    sqlx::query(
        "INSERT INTO channel_members (channel_id, user_id, role, notify_props) VALUES ($1, $2, 'member', $3)",
    )
    .bind(channel_id)
    .bind(user_id)
    .bind(notify_props)
    .execute(&app.db_pool)
    .await
    .expect("channel member should be inserted");
}

#[tokio::test]
async fn get_push_prefs_for_members_reads_all_preference_stores() {
    let fixture = fixture().await;
    let user_id = insert_user(&fixture.app, fixture.org_id, "stores", true, None).await;

    add_member(
        &fixture.app,
        fixture.channel_id,
        user_id,
        serde_json::json!({ "push": "mention", "mark_unread": "all" }),
    )
    .await;

    sqlx::query("UPDATE users SET notify_props = $2 WHERE id = $1")
        .bind(user_id)
        .bind(serde_json::json!({ "push": "all" }))
        .execute(&fixture.app.db_pool)
        .await
        .expect("user notify_props should be updated");

    sqlx::query("INSERT INTO user_preferences (user_id, notify_push) VALUES ($1, 'mentions')")
        .bind(user_id)
        .execute(&fixture.app.db_pool)
        .await
        .expect("user preferences should be inserted");

    let prefs = ChannelRepository::new(&fixture.app.db_pool)
        .get_push_prefs_for_members(fixture.channel_id, &[user_id])
        .await
        .expect("preference query should succeed");

    assert_eq!(prefs.len(), 1);
    let pref = &prefs[0];
    assert_eq!(pref.user_id, user_id);
    assert_eq!(pref.channel_push, "mention");
    assert_eq!(pref.mark_unread, "all");
    assert_eq!(pref.user_profile_push, "all");
    assert_eq!(pref.user_pref_push.as_deref(), Some("mentions"));
}

#[tokio::test]
async fn get_push_prefs_for_members_excludes_inactive_and_deleted_users() {
    let fixture = fixture().await;
    let active = insert_user(&fixture.app, fixture.org_id, "active", true, None).await;
    let inactive = insert_user(&fixture.app, fixture.org_id, "inactive", false, None).await;
    let deleted = insert_user(
        &fixture.app,
        fixture.org_id,
        "deleted",
        true,
        Some(chrono::Utc::now()),
    )
    .await;

    for user_id in [active, inactive, deleted] {
        add_member(
            &fixture.app,
            fixture.channel_id,
            user_id,
            serde_json::json!({}),
        )
        .await;
    }

    let prefs = ChannelRepository::new(&fixture.app.db_pool)
        .get_push_prefs_for_members(fixture.channel_id, &[active, inactive, deleted])
        .await
        .expect("preference query should succeed");

    assert_eq!(
        prefs.len(),
        1,
        "only the active, non-deleted member should be returned"
    );
    assert_eq!(prefs[0].user_id, active);
}

#[tokio::test]
async fn auto_created_preferences_default_to_mentions_not_all() {
    let fixture = fixture().await;
    let user_id = insert_user(&fixture.app, fixture.org_id, "autodefault", true, None).await;
    add_member(
        &fixture.app,
        fixture.channel_id,
        user_id,
        serde_json::json!({}),
    )
    .await;

    // Opening the composer fetches (and therefore auto-creates) preferences.
    let created = UserRepository::new(&fixture.app.db_pool)
        .get_or_create_preferences(user_id)
        .await
        .expect("preferences should be auto-created");
    assert_eq!(
        created.notify_push, "mentions",
        "the auto-created row must default to mentions, not all"
    );

    // An ordinary channel message resolves through the web preference. A
    // `mentions` value normalises to `mention`, which does not push for
    // ordinary messages; only `all` would.
    let prefs = ChannelRepository::new(&fixture.app.db_pool)
        .get_push_prefs_for_members(fixture.channel_id, &[user_id])
        .await
        .expect("preference query should succeed");
    assert_eq!(prefs.len(), 1);
    assert_eq!(prefs[0].channel_push, "");
    assert_eq!(prefs[0].user_profile_push, "");
    assert_eq!(
        prefs[0].user_pref_push.as_deref(),
        Some("mentions"),
        "auto-created preference must resolve to mention, not all"
    );

    // A user who explicitly opts into all activity is still authoritative.
    sqlx::query(
        "UPDATE user_preferences SET notify_push = 'all', updated_at = NOW() WHERE user_id = $1",
    )
    .bind(user_id)
    .execute(&fixture.app.db_pool)
    .await
    .expect("explicit preference update should succeed");

    let prefs = ChannelRepository::new(&fixture.app.db_pool)
        .get_push_prefs_for_members(fixture.channel_id, &[user_id])
        .await
        .expect("preference query should succeed");
    assert_eq!(prefs.len(), 1);
    assert_eq!(
        prefs[0].user_pref_push.as_deref(),
        Some("all"),
        "an explicit all preference must still resolve to all"
    );
}
