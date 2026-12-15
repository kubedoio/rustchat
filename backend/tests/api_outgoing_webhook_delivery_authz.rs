//! Outgoing webhook delivery authorization (issue #537).
//!
//! `services::webhooks::check_outgoing_triggers` POSTs message text to the
//! callback URLs of every active outgoing hook in the message's team whose
//! `channel_id` is NULL or matches the channel. The selection predicate is
//! `select_deliverable_outgoing_hooks`, which re-checks per message that the
//! hook's creator may currently read the source channel.
//!
//! The tests call that function directly. Delivery itself cannot be observed
//! from a test because `is_valid_callback_url` rejects loopback and other
//! non-public addresses (SSRF protection), so the selection predicate is the
//! observable authorization boundary: whatever it returns is what the delivery
//! loop is allowed to POST.
//!
//! Fixtures are created with the shared `common` helpers and SQL inserts. They
//! use API-neutral users with generated usernames; no password is hard-coded.

mod common;

use std::collections::BTreeSet;

use common::{
    create_test_channel, create_test_organization, create_test_team, create_test_user_in_org,
    spawn_app,
};
use reqwest::StatusCode;
use rustchat::services::webhooks::select_deliverable_outgoing_hooks;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

struct Fixture {
    app: common::TestApp,
    org: Uuid,
    team: Uuid,
    creator: Uuid,
    /// Public channel in `team`; `creator` is a channel member.
    channel_a: Uuid,
}

async fn fixture() -> Fixture {
    let app = spawn_app().await;
    let org = create_test_organization(&app.db_pool, "outgoing-delivery-authz").await;
    let creator =
        create_test_user_in_org(&app.db_pool, org.id, "delivery-authz-creator", "member").await;
    let team = create_test_team(&app.db_pool, &creator, "delivery-authz-team").await;
    let channel_a =
        create_test_channel(&app.db_pool, &team, &creator, "delivery-authz-public-a").await;

    Fixture {
        app,
        org: org.id,
        team: team.id,
        creator: creator.id,
        channel_a: channel_a.id,
    }
}

async fn selected_hook_ids(app: &common::TestApp, team: Uuid, channel: Uuid) -> BTreeSet<Uuid> {
    select_deliverable_outgoing_hooks(&app.state.db, channel, team)
        .await
        .expect("hook selection should succeed")
        .into_iter()
        .map(|hook| hook.id)
        .collect()
}

async fn insert_channel(
    db: &PgPool,
    team: Uuid,
    channel_type: &str,
    creator: Option<Uuid>,
) -> Uuid {
    let name = format!("authz-{}", Uuid::new_v4().simple());
    sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO channels (id, team_id, type, name, display_name, creator_id) \
         VALUES ($1, $2, $3::channel_type, $4, $4, $5) RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(team)
    .bind(channel_type)
    .bind(&name)
    .bind(creator)
    .fetch_one(db)
    .await
    .expect("failed to insert channel")
}

async fn add_channel_member(db: &PgPool, channel: Uuid, user: Uuid) {
    sqlx::query(
        "INSERT INTO channel_members (channel_id, user_id, role) VALUES ($1, $2, 'member')",
    )
    .bind(channel)
    .bind(user)
    .execute(db)
    .await
    .expect("failed to add channel member");
}

async fn insert_hook(
    db: &PgPool,
    team: Uuid,
    channel: Option<Uuid>,
    creator: Uuid,
    is_active: bool,
) -> Uuid {
    sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO outgoing_webhooks \
             (id, team_id, channel_id, creator_id, display_name, description, \
              trigger_words, trigger_when, callback_urls, content_type, token, is_active) \
         VALUES ($1, $2, $3, $4, 'outgoing', 'delivery-authz', \
                 ARRAY['hello']::text[], 'first_word', \
                 ARRAY['https://example.invalid/hook']::text[], \
                 'application/json', $5, $6) RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(team)
    .bind(channel)
    .bind(creator)
    .bind(Uuid::new_v4().to_string())
    .bind(is_active)
    .fetch_one(db)
    .await
    .expect("failed to insert outgoing webhook")
}

/// A team-wide hook is delivered only through channels its creator can read.
#[tokio::test]
async fn team_wide_hook_observes_only_channels_its_creator_can_read() {
    let f = fixture().await;
    let hook = insert_hook(&f.app.db_pool, f.team, None, f.creator, true).await;
    let private_b = insert_channel(&f.app.db_pool, f.team, "private", None).await;

    // Positive control: the creator is a member of public channel A.
    assert_eq!(
        selected_hook_ids(&f.app, f.team, f.channel_a).await,
        BTreeSet::from([hook])
    );

    // Non-vacuous: the pre-fix SELECT returned the team-wide hook for any
    // channel in the team, including a private channel its creator cannot read.
    assert!(
        selected_hook_ids(&f.app, f.team, private_b)
            .await
            .is_empty(),
        "team-wide hook must not observe a private channel its creator cannot read"
    );
}

/// Channel-scoped hooks are re-checked per message, not snapshotted at creation.
#[tokio::test]
async fn channel_scoped_hook_stops_when_creator_leaves_the_channel() {
    let f = fixture().await;
    let hook = insert_hook(&f.app.db_pool, f.team, Some(f.channel_a), f.creator, true).await;

    assert_eq!(
        selected_hook_ids(&f.app, f.team, f.channel_a).await,
        BTreeSet::from([hook])
    );

    sqlx::query("DELETE FROM channel_members WHERE channel_id = $1 AND user_id = $2")
        .bind(f.channel_a)
        .bind(f.creator)
        .execute(&f.app.db_pool)
        .await
        .expect("failed to remove channel membership");

    // Non-vacuous: the pre-fix SELECT only matched hook.channel_id, so it kept
    // delivering after the creator was removed from the channel.
    assert!(
        selected_hook_ids(&f.app, f.team, f.channel_a)
            .await
            .is_empty(),
        "hook must stop delivering once its creator leaves the channel"
    );
}

/// Team channels also require a live `team_members` row for the creator (#540).
#[tokio::test]
async fn delivery_requires_live_team_membership_for_team_channels() {
    let f = fixture().await;
    let private_c = insert_channel(&f.app.db_pool, f.team, "private", None).await;
    add_channel_member(&f.app.db_pool, private_c, f.creator).await;
    let hook = insert_hook(&f.app.db_pool, f.team, None, f.creator, true).await;

    // Positive control: channel rows and channel memberships are otherwise
    // sufficient for both team channel types.
    assert_eq!(
        selected_hook_ids(&f.app, f.team, f.channel_a).await,
        BTreeSet::from([hook])
    );
    assert_eq!(
        selected_hook_ids(&f.app, f.team, private_c).await,
        BTreeSet::from([hook])
    );

    // Stale channel_members rows survive after a user leaves the team.
    sqlx::query("DELETE FROM team_members WHERE team_id = $1 AND user_id = $2")
        .bind(f.team)
        .bind(f.creator)
        .execute(&f.app.db_pool)
        .await
        .expect("failed to remove team membership");

    // Non-vacuous: the channel still exists and still lists the creator, but
    // the pre-fix SELECT ignored team membership entirely.
    assert!(
        selected_hook_ids(&f.app, f.team, f.channel_a)
            .await
            .is_empty(),
        "public channel delivery requires a live team membership"
    );
    assert!(
        selected_hook_ids(&f.app, f.team, private_c)
            .await
            .is_empty(),
        "private channel delivery requires a live team membership"
    );

    // Control: restoring the team row restores delivery.
    sqlx::query("INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'member')")
        .bind(f.team)
        .bind(f.creator)
        .execute(&f.app.db_pool)
        .await
        .expect("failed to restore team membership");

    assert_eq!(
        selected_hook_ids(&f.app, f.team, f.channel_a).await,
        BTreeSet::from([hook])
    );
    assert_eq!(
        selected_hook_ids(&f.app, f.team, private_c).await,
        BTreeSet::from([hook])
    );
}

/// Deactivating the creator account stops delivery from its hooks.
#[tokio::test]
async fn deactivated_creator_hook_is_not_selected() {
    let f = fixture().await;
    let hook = insert_hook(&f.app.db_pool, f.team, None, f.creator, true).await;

    assert_eq!(
        selected_hook_ids(&f.app, f.team, f.channel_a).await,
        BTreeSet::from([hook])
    );

    sqlx::query("UPDATE users SET is_active = false WHERE id = $1")
        .bind(f.creator)
        .execute(&f.app.db_pool)
        .await
        .expect("failed to deactivate creator");

    // Non-vacuous: the pre-fix SELECT never looked at the creator account.
    assert!(
        selected_hook_ids(&f.app, f.team, f.channel_a)
            .await
            .is_empty(),
        "a deactivated creator's hook must not receive messages"
    );

    // Control: reactivating the account restores delivery.
    sqlx::query("UPDATE users SET is_active = true WHERE id = $1")
        .bind(f.creator)
        .execute(&f.app.db_pool)
        .await
        .expect("failed to reactivate creator");

    assert_eq!(
        selected_hook_ids(&f.app, f.team, f.channel_a).await,
        BTreeSet::from([hook])
    );
}

/// Direct channels skip the team floor: a DM participant need not be in the team.
#[tokio::test]
async fn dm_channel_delivery_does_not_require_team_membership() {
    let f = fixture().await;
    let direct = insert_channel(&f.app.db_pool, f.team, "direct", None).await;
    add_channel_member(&f.app.db_pool, direct, f.creator).await;
    let hook = insert_hook(&f.app.db_pool, f.team, Some(direct), f.creator, true).await;

    sqlx::query("DELETE FROM team_members WHERE team_id = $1 AND user_id = $2")
        .bind(f.team)
        .bind(f.creator)
        .execute(&f.app.db_pool)
        .await
        .expect("failed to remove team membership");

    // Positive control for the type-aware floor: the creator is a DM
    // participant (channel member) without a team row, so the hook is still
    // deliverable. This guards against over-denying with a blanket team join.
    assert_eq!(
        selected_hook_ids(&f.app, f.team, direct).await,
        BTreeSet::from([hook])
    );
}

/// Inactive, foreign, and unreadable hooks are all excluded.
#[tokio::test]
async fn inactive_and_foreign_hooks_are_ignored() {
    let f = fixture().await;
    let readable = insert_hook(&f.app.db_pool, f.team, None, f.creator, true).await;
    let _inactive = insert_hook(&f.app.db_pool, f.team, None, f.creator, false).await;

    let other_channel = insert_channel(&f.app.db_pool, f.team, "public", None).await;
    add_channel_member(&f.app.db_pool, other_channel, f.creator).await;
    let _other_channel_hook =
        insert_hook(&f.app.db_pool, f.team, Some(other_channel), f.creator, true).await;

    // An outsider with no membership in this team or channel owns a team-wide
    // hook. The pre-fix SELECT returned it; the new predicate must not.
    let outsider =
        create_test_user_in_org(&f.app.db_pool, f.org, "delivery-authz-outsider", "member").await;
    let _unreadable = insert_hook(&f.app.db_pool, f.team, None, outsider.id, true).await;

    let foreign_owner =
        create_test_user_in_org(&f.app.db_pool, f.org, "delivery-authz-foreign", "member").await;
    let foreign_team = create_test_team(
        &f.app.db_pool,
        &foreign_owner,
        "delivery-authz-foreign-team",
    )
    .await;
    let _foreign = insert_hook(
        &f.app.db_pool,
        foreign_team.id,
        None,
        foreign_owner.id,
        true,
    )
    .await;

    // Only the active, same-team hook whose creator can read channel A remains.
    assert_eq!(
        selected_hook_ids(&f.app, f.team, f.channel_a).await,
        BTreeSet::from([readable]),
        "only the readable, active, same-team hook may be selected"
    );
}

struct Session {
    access: String,
    user_id: Uuid,
}

/// Register a user, promote them to `org_admin` before login (so the signed
/// token carries the role, as a real org admin's would), and log in.
async fn register_org_admin(app: &common::TestApp, org: Uuid) -> Session {
    let suffix = Uuid::new_v4().simple().to_string();
    let username = format!("authz-admin-{suffix}");
    let email = format!("{username}@example.com");
    // Generated per test run; no fixed credential.
    let password = format!("Authz-{suffix}");

    let response = app
        .api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&json!({
            "username": username,
            "email": email,
            "password": password,
            "display_name": username,
            "org_id": org,
        }))
        .send()
        .await
        .expect("failed to register org admin");
    assert_eq!(
        StatusCode::OK,
        response.status(),
        "registration should succeed"
    );

    let user_id: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(&email)
        .fetch_one(&app.db_pool)
        .await
        .expect("failed to look up registered user");

    sqlx::query("UPDATE users SET role = 'org_admin' WHERE id = $1")
        .bind(user_id)
        .execute(&app.db_pool)
        .await
        .expect("failed to promote user to org_admin");

    let login = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({ "login_id": email, "password": password }))
        .send()
        .await
        .expect("failed to log in");
    assert_eq!(StatusCode::OK, login.status(), "login should succeed");
    let access = login
        .headers()
        .get("Token")
        .expect("login should return a Token header")
        .to_str()
        .expect("login Token header should be valid ASCII")
        .to_string();

    Session { access, user_id }
}

/// A non-member org admin may create a team-wide hook, but delivery stays
/// fail-closed until the admin can actually read a team channel.
///
/// This is a deliberate, documented narrowing (delivery observes only channels
/// the creator belongs to), not a creation-time rejection: creation keeps its
/// existing privileged contract, while delivery refuses to leak content the
/// creator cannot read.
#[tokio::test]
async fn team_wide_hook_created_by_non_member_org_admin_delivers_from_no_team_channel() {
    let f = fixture().await;
    let admin = register_org_admin(&f.app, f.org).await;

    // The admin is privileged in the organization but has no team row, so no
    // channel in this team is readable by them.
    let team_rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM team_members WHERE team_id = $1 AND user_id = $2")
            .bind(f.team)
            .bind(admin.user_id)
            .fetch_one(&f.app.db_pool)
            .await
            .expect("failed to count team memberships");
    assert_eq!(0, team_rows, "fixture admin must not be a team member");

    // The Mattermost webapp submits `channel_id: ""` for a team-wide hook.
    // Creation is accepted for an org_admin without a team row.
    let response = f
        .app
        .api_client
        .post(format!("{}/api/v4/hooks/outgoing", f.app.address))
        .header("Authorization", format!("Bearer {}", admin.access))
        .json(&json!({
            "team_id": f.team.to_string(),
            "channel_id": "",
            "display_name": "Non-member Admin Hook",
            "description": "privileged creation, fail-closed delivery",
            "trigger_words": ["hello"],
            "trigger_when": 0,
            "callback_urls": ["https://example.invalid/hook"],
            "content_type": "application/json"
        }))
        .send()
        .await
        .expect("outgoing hook create request failed");
    let status = response.status();
    let body = response
        .json::<serde_json::Value>()
        .await
        .unwrap_or(serde_json::Value::Null);
    assert_eq!(StatusCode::OK, status, "unexpected body: {body}");
    assert_eq!(
        Some(""),
        body["channel_id"].as_str(),
        "the v4 wire shape represents a team-wide hook as an empty string: {body}"
    );

    let (hook_id, stored_channel): (Uuid, Option<Uuid>) = sqlx::query_as(
        "SELECT id, channel_id FROM outgoing_webhooks WHERE team_id = $1 AND creator_id = $2",
    )
    .bind(f.team)
    .bind(admin.user_id)
    .fetch_one(&f.app.db_pool)
    .await
    .expect("failed to read the created outgoing webhook");
    assert_eq!(
        None, stored_channel,
        "the created hook must be team-wide in storage"
    );

    // Non-vacuous: the pre-fix SELECT returned this active, same-team hook for
    // every channel in the team.
    assert!(
        selected_hook_ids(&f.app, f.team, f.channel_a)
            .await
            .is_empty(),
        "a hook whose creator cannot read the channel must not deliver"
    );

    // Control: the empty selection above was the membership floor, not
    // is_active or an id mismatch. Once the admin joins both the team and the
    // channel, the same hook is selected.
    sqlx::query("INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'member')")
        .bind(f.team)
        .bind(admin.user_id)
        .execute(&f.app.db_pool)
        .await
        .expect("failed to add team membership");
    add_channel_member(&f.app.db_pool, f.channel_a, admin.user_id).await;

    assert_eq!(
        selected_hook_ids(&f.app, f.team, f.channel_a).await,
        BTreeSet::from([hook_id]),
        "joining the team and channel restores delivery for the same hook"
    );
}
