#![allow(clippy::needless_borrows_for_generic_args)]
//! Route-level contract tests for the `partial` post-activity overrides:
//! post reminders and per-user reaction deletion.
//!
//! Each test pins the Mattermost-observable status, response body, persisted
//! effect, and the authorization rule that protects the route. Where RustChat
//! deliberately hardens a response (the indistinguishable 404 for invisible
//! posts), the test says so instead of presenting it as Mattermost behavior.

use crate::common::spawn_app;
use rustchat::mattermost_compat::id::encode_mm_id;
use serde_json::{json, Value};
use uuid::Uuid;

mod common;

struct AuthSession {
    access: String,
    subject: Uuid,
}

struct Fixture {
    app: common::TestApp,
    channel_a: Uuid,
    channel_b: Uuid,
    // `root` is the only `system_admin` and is deliberately *not* a member of
    // either channel, matching Mattermost's permission fallback for admins.
    root: AuthSession,
    member: AuthSession,
    target: AuthSession,
}

async fn register_and_login(
    app: &common::TestApp,
    org: Uuid,
    username: &str,
    email: &str,
    role: &str,
) -> AuthSession {
    let user_data = json!({
        "username": username,
        "email": email,
        "password": "Password123!",
        "display_name": username,
        "org_id": org
    });

    app.api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&user_data)
        .send()
        .await
        .expect("failed to register user");

    let subject: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(email)
        .fetch_one(&app.db_pool)
        .await
        .expect("failed to look up registered user");

    if role != "member" {
        sqlx::query("UPDATE users SET role = $1 WHERE id = $2")
            .bind(role)
            .bind(subject)
            .execute(&app.db_pool)
            .await
            .expect("failed to set user role");
    }

    let login_res = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({
            "login_id": email,
            "password": "Password123!"
        }))
        .send()
        .await
        .expect("failed to log in");

    assert_eq!(200, login_res.status().as_u16(), "login should succeed");
    let access = login_res
        .headers()
        .get("Token")
        .expect("login should return a Token header")
        .to_str()
        .expect("login Token header should be valid ASCII")
        .to_string();

    AuthSession { access, subject }
}

async fn insert_channel(app: &common::TestApp, team: Uuid, name: &str, kind: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO channels (team_id, name, display_name, type) \
         VALUES ($1, $2, $3, $4::channel_type) RETURNING id",
    )
    .bind(team)
    .bind(name)
    .bind(name)
    .bind(kind)
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to insert channel")
}

async fn add_team_member(app: &common::TestApp, team: Uuid, subject: Uuid) {
    sqlx::query("INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'member')")
        .bind(team)
        .bind(subject)
        .execute(&app.db_pool)
        .await
        .expect("failed to add team member");
}

async fn add_channel_member(app: &common::TestApp, channel: Uuid, subject: Uuid) {
    sqlx::query(
        "INSERT INTO channel_members (channel_id, user_id, role, notify_props) \
         VALUES ($1, $2, 'member', '{}'::jsonb)",
    )
    .bind(channel)
    .bind(subject)
    .execute(&app.db_pool)
    .await
    .expect("failed to add channel member");
}

async fn insert_post(app: &common::TestApp, channel: Uuid, author: Uuid, message: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO posts (channel_id, user_id, message) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(channel)
    .bind(author)
    .bind(message)
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to insert post")
}

fn bearer(session: &AuthSession) -> String {
    format!("Bearer {}", session.access)
}

async fn spawn_fixture() -> Fixture {
    let app = spawn_app().await;

    let org = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org)
        .bind("Reminder Reaction Contract Org")
        .execute(&app.db_pool)
        .await
        .expect("failed to create organization");

    let team = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO teams (id, org_id, name, display_name, allow_open_invite) \
         VALUES ($1, $2, 'reminder-reaction-team', 'Reminder Reaction Team', true)",
    )
    .bind(team)
    .bind(org)
    .execute(&app.db_pool)
    .await
    .expect("failed to create team");

    let root = register_and_login(
        &app,
        org,
        "rractionroot",
        "rractionroot@example.com",
        "system_admin",
    )
    .await;
    let member = register_and_login(
        &app,
        org,
        "rractionmember",
        "rractionmember@example.com",
        "member",
    )
    .await;
    let target = register_and_login(
        &app,
        org,
        "rractiontarget",
        "rractiontarget@example.com",
        "member",
    )
    .await;

    for session in [&root, &member, &target] {
        add_team_member(&app, team, session.subject).await;
    }

    let channel_a = insert_channel(&app, team, "reminder-reaction-public", "public").await;
    let channel_b = insert_channel(&app, team, "reminder-reaction-private", "private").await;

    // `member` and `target` see channel A; only `target` belongs to channel B.
    // `root` is intentionally absent from both channels.
    add_channel_member(&app, channel_a, member.subject).await;
    add_channel_member(&app, channel_a, target.subject).await;
    add_channel_member(&app, channel_b, target.subject).await;

    Fixture {
        app,
        channel_a,
        channel_b,
        root,
        member,
        target,
    }
}

type ReminderRow = (Uuid, chrono::DateTime<chrono::Utc>);

async fn reminder_for(app: &common::TestApp, user: Uuid, post: Uuid) -> Option<ReminderRow> {
    sqlx::query_as(
        "SELECT user_id, target_at FROM post_reminders WHERE user_id = $1 AND post_id = $2",
    )
    .bind(user)
    .bind(post)
    .fetch_optional(&app.db_pool)
    .await
    .expect("failed to read reminder")
}

async fn post_reminder(
    app: &common::TestApp,
    caller: &AuthSession,
    target: Uuid,
    post: Uuid,
    body: Value,
) -> reqwest::Response {
    app.api_client
        .post(format!(
            "{}/api/v4/users/{}/posts/{}/reminder",
            app.address,
            encode_mm_id(target),
            encode_mm_id(post)
        ))
        .header("Authorization", bearer(caller))
        .json(&body)
        .send()
        .await
        .expect("failed to set post reminder")
}

async fn reaction_exists(app: &common::TestApp, user: Uuid, post: Uuid, emoji: &str) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM reactions \
         WHERE user_id = $1 AND post_id = $2 AND emoji_name = $3)",
    )
    .bind(user)
    .bind(post)
    .bind(emoji)
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to read reaction state")
}

async fn add_reaction(app: &common::TestApp, session: &AuthSession, post: Uuid, emoji: &str) {
    let response = app
        .api_client
        .post(format!("{}/api/v4/reactions", app.address))
        .header("Authorization", bearer(session))
        .json(&json!({
            "user_id": encode_mm_id(session.subject),
            "post_id": encode_mm_id(post),
            "emoji_name": emoji
        }))
        .send()
        .await
        .expect("failed to add reaction");
    assert_eq!(201, response.status().as_u16());
}

#[tokio::test]
async fn set_post_reminder_contract() {
    let f = spawn_fixture().await;
    let post = insert_post(&f.app, f.channel_a, f.target.subject, "remind me").await;

    // Mattermost's `model.PostReminder` carries `target_time` in Unix seconds.
    let seconds = (chrono::Utc::now() + chrono::Duration::minutes(5)).timestamp();
    let created = post_reminder(
        &f.app,
        &f.member,
        f.member.subject,
        post,
        json!({"target_time": seconds}),
    )
    .await;
    assert_eq!(200, created.status().as_u16());
    assert_eq!(
        created
            .json::<Value>()
            .await
            .expect("invalid reminder body"),
        json!({"status": "OK"})
    );
    let stored = reminder_for(&f.app, f.member.subject, post)
        .await
        .expect("reminder row should exist");
    assert_eq!(stored.0, f.member.subject);
    assert_eq!(stored.1.timestamp(), seconds);

    // The legacy RustChat alias stays accepted, in Unix milliseconds.
    let millis = (chrono::Utc::now() + chrono::Duration::minutes(10)).timestamp_millis();
    let legacy = post_reminder(
        &f.app,
        &f.member,
        f.member.subject,
        post,
        json!({"target_at": millis}),
    )
    .await;
    assert_eq!(200, legacy.status().as_u16());
    let stored = reminder_for(&f.app, f.member.subject, post)
        .await
        .expect("reminder row should exist");
    assert_eq!(stored.1.timestamp_millis(), millis);

    // A value that would land in 1970 if interpreted as milliseconds must be
    // stored as the intended near-future instant.
    let absurd_seconds = (chrono::Utc::now() + chrono::Duration::hours(1)).timestamp();
    let absurd = post_reminder(
        &f.app,
        &f.member,
        f.member.subject,
        post,
        json!({"target_time": absurd_seconds}),
    )
    .await;
    assert_eq!(200, absurd.status().as_u16());
    let stored = reminder_for(&f.app, f.member.subject, post)
        .await
        .expect("reminder row should exist");
    assert_eq!(stored.1.timestamp(), absurd_seconds);
    assert!(
        stored.1.timestamp() > chrono::Utc::now().timestamp(),
        "target_time must be read as seconds, not milliseconds"
    );

    // A plain member cannot set another user's reminder.
    let forbidden = post_reminder(
        &f.app,
        &f.member,
        f.target.subject,
        post,
        json!({"target_time": seconds}),
    )
    .await;
    assert_eq!(403, forbidden.status().as_u16());
    assert!(reminder_for(&f.app, f.target.subject, post).await.is_none());

    // A system admin may set a reminder for another user without holding a
    // `channel_members` row; it is stored against the target, not the caller.
    let system = post_reminder(
        &f.app,
        &f.root,
        f.target.subject,
        post,
        json!({"target_time": seconds}),
    )
    .await;
    assert_eq!(200, system.status().as_u16());
    assert_eq!(
        system.json::<Value>().await.expect("invalid reminder body"),
        json!({"status": "OK"})
    );
    let stored = reminder_for(&f.app, f.target.subject, post)
        .await
        .expect("admin reminder row should exist");
    assert_eq!(stored.0, f.target.subject);
    assert!(reminder_for(&f.app, f.root.subject, post).await.is_none());

    // RustChat hardening: a post in a channel the caller cannot see is
    // indistinguishable from a missing post (both 404, no row). Mattermost
    // answers 403 via SetPermissionError here; the 404 is intentional so the
    // response does not reveal that the post exists.
    let invisible_post = insert_post(&f.app, f.channel_b, f.target.subject, "private").await;
    let invisible = post_reminder(
        &f.app,
        &f.member,
        f.member.subject,
        invisible_post,
        json!({"target_time": seconds}),
    )
    .await;
    assert_eq!(404, invisible.status().as_u16());

    let missing_post = Uuid::new_v4();
    let missing = post_reminder(
        &f.app,
        &f.member,
        f.member.subject,
        missing_post,
        json!({"target_time": seconds}),
    )
    .await;
    assert_eq!(404, missing.status().as_u16());
    assert!(reminder_for(&f.app, f.member.subject, invisible_post)
        .await
        .is_none());
    assert!(reminder_for(&f.app, f.member.subject, missing_post)
        .await
        .is_none());

    // Malformed post ids are rejected before the other-user permission check.
    // RustChat keeps its documented 422 validation status for this route
    // (`api_v4_post_visibility_guards.rs` pins it); Mattermost uses 400.
    let malformed_post = f
        .app
        .api_client
        .post(format!(
            "{}/api/v4/users/{}/posts/not-a-post/reminder",
            f.app.address,
            encode_mm_id(f.target.subject)
        ))
        .header("Authorization", bearer(&f.member))
        .json(&json!({"target_time": seconds}))
        .send()
        .await
        .expect("malformed reminder request failed");
    assert_eq!(422, malformed_post.status().as_u16());
}

#[tokio::test]
async fn remove_own_reaction_contract() {
    let f = spawn_fixture().await;
    let post = insert_post(&f.app, f.channel_a, f.target.subject, "react to me").await;
    add_reaction(&f.app, &f.member, post, "smile").await;
    assert!(reaction_exists(&f.app, f.member.subject, post, "smile").await);

    let removed = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/users/me/posts/{}/reactions/smile",
            f.app.address,
            encode_mm_id(post)
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("self reaction removal failed");
    assert_eq!(200, removed.status().as_u16());
    assert_eq!(
        removed
            .json::<Value>()
            .await
            .expect("invalid reaction body"),
        json!({"status": "OK"})
    );
    assert!(!reaction_exists(&f.app, f.member.subject, post, "smile").await);

    // Mattermost 9.5 deletes by predicate without checking affected rows, so a
    // repeated delete of an already-absent reaction is idempotent.
    let repeated = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/users/me/posts/{}/reactions/smile",
            f.app.address,
            encode_mm_id(post)
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("idempotent reaction removal failed");
    assert_eq!(200, repeated.status().as_u16());

    // Both `/reactions/` and `/reactions` carry no emoji segment. Mattermost
    // has no route for either form and answers 404, not the global 501 fallback.
    for suffix in ["reactions/", "reactions"] {
        let missing_emoji = f
            .app
            .api_client
            .delete(format!(
                "{}/api/v4/users/me/posts/{}/{}",
                f.app.address,
                encode_mm_id(post),
                suffix
            ))
            .header("Authorization", bearer(&f.member))
            .send()
            .await
            .expect("emoji-less reaction removal failed");
        assert_eq!(404, missing_emoji.status().as_u16(), "suffix: {suffix}");
    }

    // A system admin skips the membership requirement, but the post must still
    // exist: Mattermost's `DeleteReactionForPost` loads it and returns 404.
    let missing_post = Uuid::new_v4();
    let admin_missing_post = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/users/me/posts/{}/reactions/smile",
            f.app.address,
            encode_mm_id(missing_post)
        ))
        .header("Authorization", bearer(&f.root))
        .send()
        .await
        .expect("system-admin reaction removal on missing post failed");
    assert_eq!(404, admin_missing_post.status().as_u16());

    // `RequireEmojiName` rejects over-length and out-of-charset names with 400.
    for invalid in [
        "a".repeat(65),
        "not a name".to_string(),
        ":smile:".to_string(),
    ] {
        let rejected = f
            .app
            .api_client
            .delete(format!(
                "{}/api/v4/users/me/posts/{}/reactions/{invalid}",
                f.app.address,
                encode_mm_id(post)
            ))
            .header("Authorization", bearer(&f.member))
            .send()
            .await
            .expect("invalid-emoji reaction removal failed");
        assert_eq!(400, rejected.status().as_u16(), "emoji: {invalid}");
    }

    // A caller outside the post's channel is denied before any delete happens.
    let private_post = insert_post(&f.app, f.channel_b, f.target.subject, "private").await;
    add_reaction(&f.app, &f.target, private_post, "smile").await;
    let non_member = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/users/me/posts/{}/reactions/smile",
            f.app.address,
            encode_mm_id(private_post)
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("non-member reaction removal failed");
    assert_eq!(403, non_member.status().as_u16());
    assert!(reaction_exists(&f.app, f.target.subject, private_post, "smile").await);

    // A syntactically invalid post id is a 400, matching Mattermost's
    // `RequirePostId` validation rather than a 500.
    let malformed = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/users/me/posts/not-a-post/reactions/smile",
            f.app.address
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("malformed post reaction removal failed");
    assert_eq!(400, malformed.status().as_u16());
}

#[tokio::test]
async fn remove_user_reaction_contract() {
    let f = spawn_fixture().await;
    let post = insert_post(&f.app, f.channel_a, f.target.subject, "react to me").await;
    add_reaction(&f.app, &f.member, post, "smile").await;

    // A plain member cannot remove another user's reaction.
    let forbidden = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/users/{}/posts/{}/reactions/smile",
            f.app.address,
            encode_mm_id(f.member.subject),
            encode_mm_id(post)
        ))
        .header("Authorization", bearer(&f.target))
        .send()
        .await
        .expect("foreign reaction removal failed");
    assert_eq!(403, forbidden.status().as_u16());
    assert!(reaction_exists(&f.app, f.member.subject, post, "smile").await);

    // Mattermost validates the path before permissions, so a malformed post is
    // a 400 even for a caller that could not remove the reaction.
    let malformed_post = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/users/{}/posts/not-a-post/reactions/smile",
            f.app.address,
            encode_mm_id(f.member.subject)
        ))
        .header("Authorization", bearer(&f.target))
        .send()
        .await
        .expect("malformed foreign reaction removal failed");
    assert_eq!(400, malformed_post.status().as_u16());

    // System admins hold `remove_others_reactions` and, like Mattermost's
    // `SessionHasPermissionToChannelByPost` fallback, do not need a
    // `channel_members` row.
    let system = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/users/{}/posts/{}/reactions/smile",
            f.app.address,
            encode_mm_id(f.member.subject),
            encode_mm_id(post)
        ))
        .header("Authorization", bearer(&f.root))
        .send()
        .await
        .expect("system-admin reaction removal failed");
    assert_eq!(200, system.status().as_u16());
    assert_eq!(
        system.json::<Value>().await.expect("invalid reaction body"),
        json!({"status": "OK"})
    );
    assert!(!reaction_exists(&f.app, f.member.subject, post, "smile").await);

    // As with the self route, deleting an already-absent reaction succeeds.
    let repeated = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/users/{}/posts/{}/reactions/smile",
            f.app.address,
            encode_mm_id(f.member.subject),
            encode_mm_id(post)
        ))
        .header("Authorization", bearer(&f.root))
        .send()
        .await
        .expect("idempotent foreign reaction removal failed");
    assert_eq!(200, repeated.status().as_u16());

    // Both emoji-less forms also have no route on the per-user path.
    for suffix in ["reactions/", "reactions"] {
        let missing_emoji = f
            .app
            .api_client
            .delete(format!(
                "{}/api/v4/users/{}/posts/{}/{}",
                f.app.address,
                encode_mm_id(f.member.subject),
                encode_mm_id(post),
                suffix
            ))
            .header("Authorization", bearer(&f.root))
            .send()
            .await
            .expect("emoji-less foreign reaction removal failed");
        assert_eq!(404, missing_emoji.status().as_u16(), "suffix: {suffix}");
    }

    // The admin permission fallback does not bypass post existence: an unknown
    // post is a 404, matching `DeleteReactionForPost`'s `GetSinglePost`.
    let missing_post = Uuid::new_v4();
    let admin_missing_post = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/users/{}/posts/{}/reactions/smile",
            f.app.address,
            encode_mm_id(f.member.subject),
            encode_mm_id(missing_post)
        ))
        .header("Authorization", bearer(&f.root))
        .send()
        .await
        .expect("system-admin foreign reaction removal on missing post failed");
    assert_eq!(404, admin_missing_post.status().as_u16());

    // Invalid emoji names are rejected before the permission check.
    let invalid_emoji = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/users/{}/posts/{}/reactions/{}",
            f.app.address,
            encode_mm_id(f.member.subject),
            encode_mm_id(post),
            "a".repeat(65)
        ))
        .header("Authorization", bearer(&f.target))
        .send()
        .await
        .expect("invalid-emoji foreign reaction removal failed");
    assert_eq!(400, invalid_emoji.status().as_u16());

    // A malformed user id is a 400.
    let malformed_user = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/users/not-a-user/posts/{}/reactions/smile",
            f.app.address,
            encode_mm_id(post)
        ))
        .header("Authorization", bearer(&f.root))
        .send()
        .await
        .expect("malformed user reaction removal failed");
    assert_eq!(400, malformed_user.status().as_u16());
}
