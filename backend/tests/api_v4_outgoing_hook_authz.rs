#![allow(clippy::needless_borrows_for_generic_args)]
//! Authorization contract for `POST /api/v4/hooks/outgoing` (issue #536).
//!
//! Outgoing delivery is team-scoped: `services::webhooks::check_outgoing_triggers`
//! selects active hooks matching `team_id` and `channel_id IS NULL OR
//! channel_id = $2`, then POSTs the message text and author name to the
//! registered callback URLs. Before the fix any authenticated user could
//! register a team-wide hook on any team and harvest that team's traffic,
//! private channels included.
//!
//! The rules pinned here:
//!
//! - team membership is the floor for channel-scoped hooks;
//! - `channel_id: ""` (what the Mattermost webapp submits) means team-wide, and
//!   a non-empty malformed id is rejected instead of falling back to team-wide;
//! - a channel-scoped hook additionally requires the channel to exist, to
//!   belong to the requested team, and the caller to be a member of it;
//! - a team-wide hook requires `SYSTEM_MANAGE`, a team `admin`/`owner`/
//!   `team_admin` row for that specific team, or an `org_admin` (or its `admin`
//!   alias) for a team in the caller's own organization. `TEAM_MANAGE` alone is
//!   not enough because the JWT role is global.
//!
//! Authorization runs before callback-URL validation, so a non-member cannot
//! probe the SSRF validator's behaviour.
//!
//! Role sources: the org/system role used by `MmAuthUser::has_permission`
//! comes from the signed token, while the team role is read from
//! `team_members` at request time. The promotion tests pin the DB branch by
//! promoting a plain member *after* login and checking the token still carries
//! the unprivileged role.

mod common;

use crate::common::spawn_app;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use reqwest::StatusCode;
use rustchat::mattermost_compat::id::encode_mm_id;
use serde_json::{json, Value};
use uuid::Uuid;

const VALID_CALLBACK_URL: &str = "https://example.com/rustchat-outgoing-hook";

struct Session {
    access: String,
    user_id: Uuid,
}

struct Fixture {
    app: common::TestApp,
    org: Uuid,
    team: Uuid,
    other_team: Uuid,
    channel: Uuid,
    other_team_channel: Uuid,
    deleted_channel: Uuid,
    /// Authenticated user with no membership in any fixture team.
    outsider: Session,
    /// Plain member of `team`, not a member of any fixture channel.
    team_member: Session,
    /// Plain member of both teams and a member of `channel` and
    /// `other_team_channel`.
    channel_member: Session,
}

fn bearer(session: &Session) -> String {
    format!("Bearer {}", session.access)
}

/// Decode the (unsigned) JWT payload so a test can observe the claims the
/// server put in the token at login time.
fn jwt_claims(session: &Session) -> Value {
    let payload = session
        .access
        .split('.')
        .nth(1)
        .expect("session token should be a JWT with a payload segment");
    let bytes = URL_SAFE_NO_PAD
        .decode(payload)
        .expect("JWT payload should be base64url encoded");
    serde_json::from_slice(&bytes).expect("JWT payload should be valid JSON")
}

fn jwt_role(session: &Session) -> String {
    jwt_claims(session)["role"]
        .as_str()
        .expect("JWT claims should carry a role")
        .to_string()
}

async fn insert_org(app: &common::TestApp) -> Uuid {
    let org = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org)
        .bind(format!("Outgoing Authz Org {}", org.simple()))
        .execute(&app.db_pool)
        .await
        .expect("failed to create organization");
    org
}

async fn insert_team(app: &common::TestApp, org: Uuid, name: &str) -> Uuid {
    let team = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO teams (id, org_id, name, display_name, allow_open_invite) \
         VALUES ($1, $2, $3, $3, true)",
    )
    .bind(team)
    .bind(org)
    .bind(format!("{}-{}", name, team.simple()))
    .execute(&app.db_pool)
    .await
    .expect("failed to create team");
    team
}

async fn insert_channel(app: &common::TestApp, team: Uuid, name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO channels (team_id, name, display_name, type) \
         VALUES ($1, $2, $3, 'public'::channel_type) RETURNING id",
    )
    .bind(team)
    .bind(format!("{}-{}", name, Uuid::new_v4().simple()))
    .bind(name)
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to insert channel")
}

async fn add_team_member(app: &common::TestApp, team: Uuid, subject: Uuid, role: &str) {
    sqlx::query(
        "INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, $3) \
         ON CONFLICT DO NOTHING",
    )
    .bind(team)
    .bind(subject)
    .bind(role)
    .execute(&app.db_pool)
    .await
    .expect("failed to add team member");
}

async fn add_channel_member(app: &common::TestApp, channel: Uuid, subject: Uuid) {
    sqlx::query(
        "INSERT INTO channel_members (channel_id, user_id, role, notify_props) \
         VALUES ($1, $2, 'member', '{}'::jsonb) ON CONFLICT DO NOTHING",
    )
    .bind(channel)
    .bind(subject)
    .execute(&app.db_pool)
    .await
    .expect("failed to add channel member");
}

async fn register_user(
    app: &common::TestApp,
    org: Uuid,
    username: &str,
    role_before_login: Option<&str>,
) -> Uuid {
    let email = format!("{}@example.com", username);
    let response = app
        .api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&json!({
            "username": username,
            "email": email,
            "password": "Password123!",
            "display_name": username,
            "org_id": org
        }))
        .send()
        .await
        .expect("failed to register user");
    assert_eq!(
        200,
        response.status().as_u16(),
        "registration should succeed"
    );

    let subject: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(&email)
        .fetch_one(&app.db_pool)
        .await
        .expect("failed to look up registered user");

    if let Some(role) = role_before_login {
        sqlx::query("UPDATE users SET role = $1 WHERE id = $2")
            .bind(role)
            .bind(subject)
            .execute(&app.db_pool)
            .await
            .expect("failed to set user role before login");
    }

    subject
}

async fn login(app: &common::TestApp, username: &str) -> Session {
    let response = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({
            "login_id": format!("{}@example.com", username),
            "password": "Password123!"
        }))
        .send()
        .await
        .expect("failed to log in");
    assert_eq!(200, response.status().as_u16(), "login should succeed");
    let access = response
        .headers()
        .get("Token")
        .expect("login should return a Token header")
        .to_str()
        .expect("login Token header should be valid ASCII")
        .to_string();

    let user_id: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE username = $1")
        .bind(username)
        .fetch_one(&app.db_pool)
        .await
        .expect("failed to look up logged-in user");

    Session { access, user_id }
}

async fn register_and_login(
    app: &common::TestApp,
    org: Uuid,
    username: &str,
    role_before_login: Option<&str>,
) -> Session {
    register_user(app, org, username, role_before_login).await;
    login(app, username).await
}

async fn spawn_fixture() -> Fixture {
    let app = spawn_app().await;
    let org = insert_org(&app).await;

    let team = insert_team(&app, org, "outgoing-authz-team").await;
    let other_team = insert_team(&app, org, "outgoing-authz-other-team").await;
    let channel = insert_channel(&app, team, "outgoing-authz-channel").await;
    let other_team_channel = insert_channel(&app, other_team, "outgoing-authz-other-channel").await;
    let deleted_channel = insert_channel(&app, team, "outgoing-authz-deleted-channel").await;
    sqlx::query("UPDATE channels SET deleted_at = NOW() WHERE id = $1")
        .bind(deleted_channel)
        .execute(&app.db_pool)
        .await
        .expect("failed to soft-delete channel");

    let outsider = register_and_login(&app, org, "authz_outsider", None).await;
    let team_member = register_and_login(&app, org, "authz_team_member", None).await;
    add_team_member(&app, team, team_member.user_id, "member").await;

    let channel_member = register_and_login(&app, org, "authz_channel_member", None).await;
    add_team_member(&app, team, channel_member.user_id, "member").await;
    add_team_member(&app, other_team, channel_member.user_id, "member").await;
    add_channel_member(&app, channel, channel_member.user_id).await;
    add_channel_member(&app, other_team_channel, channel_member.user_id).await;

    Fixture {
        app,
        org,
        team,
        other_team,
        channel,
        other_team_channel,
        deleted_channel,
        outsider,
        team_member,
        channel_member,
    }
}

async fn post_outgoing(
    f: &Fixture,
    session: &Session,
    team_id: Uuid,
    channel_id: Option<Uuid>,
    callback_urls: &[&str],
) -> (StatusCode, Value) {
    let channel_id = channel_id.map(|id| id.to_string());
    post_outgoing_raw(f, session, team_id, channel_id.as_deref(), callback_urls).await
}

/// Version that submits the raw `channel_id` value, so tests can send the
/// empty string the Mattermost webapp sends for a team-wide hook.
async fn post_outgoing_raw(
    f: &Fixture,
    session: &Session,
    team_id: Uuid,
    channel_id: Option<&str>,
    callback_urls: &[&str],
) -> (StatusCode, Value) {
    let response = f
        .app
        .api_client
        .post(format!("{}/api/v4/hooks/outgoing", f.app.address))
        .header("Authorization", bearer(session))
        .json(&json!({
            "team_id": team_id.to_string(),
            "channel_id": channel_id,
            "display_name": "Outgoing Authz Hook",
            "description": "outgoing authorization test",
            "trigger_words": ["authz"],
            "trigger_when": 0,
            "callback_urls": callback_urls,
            "content_type": "application/json"
        }))
        .send()
        .await
        .expect("outgoing hook create request failed");
    let status = response.status();
    let body = response.json::<Value>().await.unwrap_or(Value::Null);
    (status, body)
}

fn assert_error(body: &Value, code: &str, message: &str) {
    assert_eq!(
        Some(code),
        body["error"]["code"].as_str(),
        "unexpected error body: {body}"
    );
    assert_eq!(
        Some(message),
        body["error"]["message"].as_str(),
        "unexpected error body: {body}"
    );
}

async fn hook_count(app: &common::TestApp, team: Uuid, creator: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM outgoing_webhooks WHERE team_id = $1 AND creator_id = $2",
    )
    .bind(team)
    .bind(creator)
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to count outgoing webhooks")
}

#[tokio::test]
async fn outsider_cannot_create_channel_scoped_hook() {
    let f = spawn_fixture().await;

    let (status, body) = post_outgoing(
        &f,
        &f.outsider,
        f.team,
        Some(f.channel),
        &[VALID_CALLBACK_URL],
    )
    .await;
    assert_eq!(StatusCode::FORBIDDEN, status, "unexpected body: {body}");
    assert_error(&body, "FORBIDDEN", "Forbidden: Not a member of this team");

    // Authorization must run before URL validation so a non-member cannot
    // learn whether a callback URL would be accepted.
    let (status, body) = post_outgoing(
        &f,
        &f.outsider,
        f.team,
        Some(f.channel),
        &["http://127.0.0.1/rustchat-hook"],
    )
    .await;
    assert_eq!(StatusCode::FORBIDDEN, status, "unexpected body: {body}");
    assert_error(&body, "FORBIDDEN", "Forbidden: Not a member of this team");

    assert_eq!(
        0,
        hook_count(&f.app, f.team, f.outsider.user_id).await,
        "no webhook should have been created"
    );
}

#[tokio::test]
async fn team_member_without_channel_membership_cannot_create_channel_scoped_hook() {
    let f = spawn_fixture().await;

    let is_team_member: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM team_members WHERE team_id = $1 AND user_id = $2)",
    )
    .bind(f.team)
    .bind(f.team_member.user_id)
    .fetch_one(&f.app.db_pool)
    .await
    .expect("failed to check team membership");
    assert!(is_team_member, "fixture user should be a team member");

    let is_channel_member: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM channel_members WHERE channel_id = $1 AND user_id = $2)",
    )
    .bind(f.channel)
    .bind(f.team_member.user_id)
    .fetch_one(&f.app.db_pool)
    .await
    .expect("failed to check channel membership");
    assert!(
        !is_channel_member,
        "fixture user should not be a channel member"
    );

    let (status, body) = post_outgoing(
        &f,
        &f.team_member,
        f.team,
        Some(f.channel),
        &[VALID_CALLBACK_URL],
    )
    .await;
    assert_eq!(StatusCode::FORBIDDEN, status, "unexpected body: {body}");
    assert_error(
        &body,
        "FORBIDDEN",
        "Forbidden: Not a member of this channel",
    );

    assert_eq!(
        0,
        hook_count(&f.app, f.team, f.team_member.user_id).await,
        "no webhook should have been created"
    );
}

#[tokio::test]
async fn channel_from_another_team_is_rejected_for_members_of_both_teams() {
    let f = spawn_fixture().await;

    // The caller administers neither team but belongs to both, and is a member
    // of the channel they are asking for.
    let (status, body) = post_outgoing(
        &f,
        &f.channel_member,
        f.team,
        Some(f.other_team_channel),
        &[VALID_CALLBACK_URL],
    )
    .await;
    assert_eq!(
        StatusCode::UNPROCESSABLE_ENTITY,
        status,
        "unexpected body: {body}"
    );
    assert_error(
        &body,
        "VALIDATION_ERROR",
        "Validation error: Channel does not belong to the specified team",
    );

    assert_eq!(
        0,
        hook_count(&f.app, f.team, f.channel_member.user_id).await,
        "no webhook should have been created"
    );
    assert_eq!(
        0,
        hook_count(&f.app, f.other_team, f.channel_member.user_id).await,
        "no webhook should have been created"
    );
}

#[tokio::test]
async fn channel_member_can_create_channel_scoped_hook() {
    let f = spawn_fixture().await;

    let (status, body) = post_outgoing(
        &f,
        &f.channel_member,
        f.team,
        Some(f.channel),
        &[VALID_CALLBACK_URL],
    )
    .await;
    assert_eq!(StatusCode::OK, status, "unexpected body: {body}");
    assert_eq!(
        Some(encode_mm_id(f.team).as_str()),
        body["team_id"].as_str(),
        "the hook should echo the requested team: {body}"
    );
    assert_eq!(
        Some(encode_mm_id(f.channel).as_str()),
        body["channel_id"].as_str(),
        "the hook should echo the requested channel: {body}"
    );
    assert_eq!(
        Some(VALID_CALLBACK_URL),
        body["callback_urls"][0].as_str(),
        "callback URLs should be stored unchanged: {body}"
    );

    let (stored_team, stored_channel, stored_creator): (Uuid, Option<Uuid>, Uuid) = sqlx::query_as(
        "SELECT team_id, channel_id, creator_id FROM outgoing_webhooks \
             WHERE team_id = $1 AND creator_id = $2",
    )
    .bind(f.team)
    .bind(f.channel_member.user_id)
    .fetch_one(&f.app.db_pool)
    .await
    .expect("failed to read the created outgoing webhook");
    assert_eq!(f.team, stored_team);
    assert_eq!(Some(f.channel), stored_channel);
    assert_eq!(f.channel_member.user_id, stored_creator);

    let stored_token: String = sqlx::query_scalar(
        "SELECT token FROM outgoing_webhooks WHERE team_id = $1 AND creator_id = $2",
    )
    .bind(f.team)
    .bind(f.channel_member.user_id)
    .fetch_one(&f.app.db_pool)
    .await
    .expect("failed to read the hook token");
    assert!(
        !stored_token.is_empty(),
        "a webhook token should be generated"
    );
}

#[tokio::test]
async fn plain_team_member_cannot_create_team_wide_hook() {
    let f = spawn_fixture().await;

    // Role source check: this user is a plain `member` both in the database and
    // in the token minted at login, and holds only the `member` team role.
    let db_role: String = sqlx::query_scalar("SELECT role FROM users WHERE id = $1")
        .bind(f.team_member.user_id)
        .fetch_one(&f.app.db_pool)
        .await
        .expect("failed to read user role");
    assert_eq!("member", db_role);
    assert_eq!("member", jwt_role(&f.team_member));

    let (status, body) =
        post_outgoing(&f, &f.team_member, f.team, None, &[VALID_CALLBACK_URL]).await;
    assert_eq!(StatusCode::FORBIDDEN, status, "unexpected body: {body}");
    assert_error(
        &body,
        "FORBIDDEN",
        "Forbidden: Team-wide webhooks require team administration",
    );

    assert_eq!(
        0,
        hook_count(&f.app, f.team, f.team_member.user_id).await,
        "the denied team-wide hook must not be stored"
    );
}

#[tokio::test]
async fn org_and_system_admins_can_create_team_wide_hooks() {
    let f = spawn_fixture().await;
    let org: Uuid = sqlx::query_scalar("SELECT org_id FROM teams WHERE id = $1")
        .bind(f.team)
        .fetch_one(&f.app.db_pool)
        .await
        .expect("failed to read team org");

    // Both are plain team members; only the org role in the token grants the
    // management permission that allows a team-wide hook.
    let org_admin = register_and_login(&f.app, org, "authz_org_admin", Some("org_admin")).await;
    add_team_member(&f.app, f.team, org_admin.user_id, "member").await;
    assert_eq!("org_admin", jwt_role(&org_admin));

    let system_admin =
        register_and_login(&f.app, org, "authz_system_admin", Some("system_admin")).await;
    add_team_member(&f.app, f.team, system_admin.user_id, "member").await;
    assert_eq!("system_admin", jwt_role(&system_admin));

    for (session, label) in [(&org_admin, "org_admin"), (&system_admin, "system_admin")] {
        let (status, body) = post_outgoing(&f, session, f.team, None, &[VALID_CALLBACK_URL]).await;
        assert_eq!(
            StatusCode::OK,
            status,
            "{label} should create a team-wide hook, body: {body}"
        );
        assert_eq!(
            Some(""),
            body["channel_id"].as_str(),
            "a team-wide hook has no channel: {body}"
        );

        let stored_channel: Option<Uuid> = sqlx::query_scalar(
            "SELECT channel_id FROM outgoing_webhooks WHERE team_id = $1 AND creator_id = $2",
        )
        .bind(f.team)
        .bind(session.user_id)
        .fetch_one(&f.app.db_pool)
        .await
        .expect("failed to read the created outgoing webhook");
        assert_eq!(None, stored_channel, "{label} hook should be team-wide");
    }
}

#[tokio::test]
async fn team_admin_role_from_database_can_create_team_wide_hook() {
    let f = spawn_fixture().await;

    let (status, body) =
        post_outgoing(&f, &f.team_member, f.team, None, &[VALID_CALLBACK_URL]).await;
    assert_eq!(StatusCode::FORBIDDEN, status, "unexpected body: {body}");

    // Promote only the team membership. The user record and the already-issued
    // token keep the `member` role, so a success proves the team role is read
    // from `team_members` rather than from the JWT claim.
    sqlx::query("UPDATE team_members SET role = 'admin' WHERE team_id = $1 AND user_id = $2")
        .bind(f.team)
        .bind(f.team_member.user_id)
        .execute(&f.app.db_pool)
        .await
        .expect("failed to promote team member to team admin");

    let db_role: String = sqlx::query_scalar("SELECT role FROM users WHERE id = $1")
        .bind(f.team_member.user_id)
        .fetch_one(&f.app.db_pool)
        .await
        .expect("failed to read user role");
    assert_eq!("member", db_role, "the user role must stay unprivileged");
    assert_eq!(
        "member",
        jwt_role(&f.team_member),
        "the session token must still carry the plain member role"
    );

    let (status, body) =
        post_outgoing(&f, &f.team_member, f.team, None, &[VALID_CALLBACK_URL]).await;
    assert_eq!(StatusCode::OK, status, "unexpected body: {body}");
    assert_eq!(
        Some(""),
        body["channel_id"].as_str(),
        "a team-wide hook has no channel: {body}"
    );
    assert_eq!(1, hook_count(&f.app, f.team, f.team_member.user_id).await);
}

#[tokio::test]
async fn unknown_or_deleted_channel_returns_not_found() {
    let f = spawn_fixture().await;
    let unknown_channel = Uuid::new_v4();

    for (channel_id, label) in [
        (unknown_channel, "unknown channel"),
        (f.deleted_channel, "soft-deleted channel"),
    ] {
        let (status, body) = post_outgoing(
            &f,
            &f.channel_member,
            f.team,
            Some(channel_id),
            &[VALID_CALLBACK_URL],
        )
        .await;
        assert_eq!(
            StatusCode::NOT_FOUND,
            status,
            "{label} must be a not-found error, body: {body}"
        );
        assert_error(&body, "NOT_FOUND", "Not found: Channel not found");
    }

    // `create_incoming_hook` had the same defect: `fetch_one` on an unknown
    // channel surfaced as a 500. Keep it a 404 for both hook kinds.
    let response = f
        .app
        .api_client
        .post(format!("{}/api/v4/hooks/incoming", f.app.address))
        .header("Authorization", bearer(&f.channel_member))
        .json(&json!({
            "channel_id": unknown_channel.to_string(),
            "display_name": "Outgoing Authz Incoming",
            "description": "unknown channel"
        }))
        .send()
        .await
        .expect("incoming hook create request failed");
    assert_eq!(
        StatusCode::NOT_FOUND,
        response.status(),
        "an unknown channel must not be a 500"
    );
    let body: Value = response.json().await.expect("invalid error body");
    assert_error(&body, "NOT_FOUND", "Not found: Channel not found");

    assert_eq!(
        0,
        hook_count(&f.app, f.team, f.channel_member.user_id).await,
        "no webhook should have been created"
    );
}

/// The Mattermost 9.5 webapp initializes `channel_id` to `""` and submits that
/// for a team-wide outgoing hook; the server treats empty as team-wide. This is
/// the request the official client actually sends, so it must not 422.
#[tokio::test]
async fn empty_channel_id_is_a_team_wide_hook() {
    let f = spawn_fixture().await;

    let (status, body) =
        post_outgoing_raw(&f, &f.team_member, f.team, Some(""), &[VALID_CALLBACK_URL]).await;
    assert_eq!(StatusCode::FORBIDDEN, status, "unexpected body: {body}");
    assert_error(
        &body,
        "FORBIDDEN",
        "Forbidden: Team-wide webhooks require team administration",
    );

    sqlx::query("UPDATE team_members SET role = 'admin' WHERE team_id = $1 AND user_id = $2")
        .bind(f.team)
        .bind(f.team_member.user_id)
        .execute(&f.app.db_pool)
        .await
        .expect("failed to promote team member to team admin");

    let (status, body) =
        post_outgoing_raw(&f, &f.team_member, f.team, Some(""), &[VALID_CALLBACK_URL]).await;
    assert_eq!(StatusCode::OK, status, "unexpected body: {body}");
    assert_eq!(
        Some(""),
        body["channel_id"].as_str(),
        "an empty channel id must create a team-wide hook: {body}"
    );

    let stored_channel: Option<Uuid> = sqlx::query_scalar(
        "SELECT channel_id FROM outgoing_webhooks WHERE team_id = $1 AND creator_id = $2",
    )
    .bind(f.team)
    .bind(f.team_member.user_id)
    .fetch_one(&f.app.db_pool)
    .await
    .expect("failed to read the created outgoing webhook");
    assert_eq!(
        None, stored_channel,
        "the stored hook must be team-wide, not bound to a channel"
    );
}

/// A non-empty malformed channel id must not silently fall back to team-wide
/// creation (which would widen delivery to every channel in the team).
#[tokio::test]
async fn malformed_channel_id_is_rejected_without_storing_a_hook() {
    let f = spawn_fixture().await;

    let (status, body) = post_outgoing_raw(
        &f,
        &f.channel_member,
        f.team,
        Some("not-a-mattermost-or-uuid-id"),
        &[VALID_CALLBACK_URL],
    )
    .await;
    assert_eq!(
        StatusCode::UNPROCESSABLE_ENTITY,
        status,
        "unexpected body: {body}"
    );
    assert_error(
        &body,
        "VALIDATION_ERROR",
        "Validation error: Invalid channel_id",
    );

    assert_eq!(
        0,
        hook_count(&f.app, f.team, f.channel_member.user_id).await,
        "a malformed channel id must not create a hook"
    );
}

/// v4 team removal deletes only the `team_members` row; `channel_members`
/// survives, so channel membership alone would leave a removed team member a
/// persistent external delivery path.
#[tokio::test]
async fn removed_team_member_cannot_create_channel_scoped_hook() {
    let f = spawn_fixture().await;

    // A dedicated user who belongs only to the target team: an "is a member of
    // any team" floor would not save this case.
    let removed = register_and_login(&f.app, f.org, "authz_removed_member", None).await;
    add_team_member(&f.app, f.team, removed.user_id, "member").await;
    add_channel_member(&f.app, f.channel, removed.user_id).await;

    let memberships: Vec<Uuid> =
        sqlx::query_scalar("SELECT team_id FROM team_members WHERE user_id = $1")
            .bind(removed.user_id)
            .fetch_all(&f.app.db_pool)
            .await
            .expect("failed to read team memberships");
    assert_eq!(
        vec![f.team],
        memberships,
        "fixture user must belong only to the target team"
    );

    sqlx::query("DELETE FROM team_members WHERE team_id = $1 AND user_id = $2")
        .bind(f.team)
        .bind(removed.user_id)
        .execute(&f.app.db_pool)
        .await
        .expect("failed to remove team member");

    let still_channel_member: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM channel_members WHERE channel_id = $1 AND user_id = $2)",
    )
    .bind(f.channel)
    .bind(removed.user_id)
    .fetch_one(&f.app.db_pool)
    .await
    .expect("failed to check channel membership");
    assert!(
        still_channel_member,
        "the stale channel membership is what makes this case interesting"
    );

    let (status, body) =
        post_outgoing(&f, &removed, f.team, Some(f.channel), &[VALID_CALLBACK_URL]).await;
    assert_eq!(StatusCode::FORBIDDEN, status, "unexpected body: {body}");
    assert_error(&body, "FORBIDDEN", "Forbidden: Not a member of this team");

    assert_eq!(
        0,
        hook_count(&f.app, f.team, removed.user_id).await,
        "a removed team member must not create a hook"
    );
}

/// `team_admin` is a global JWT role that grants `TEAM_MANAGE`, so it must not
/// authorize a team-wide hook on a team the caller does not administer. The
/// database team role is what grants access.
#[tokio::test]
async fn jwt_team_admin_without_team_membership_is_denied_until_team_role_exists() {
    let f = spawn_fixture().await;
    let team_admin =
        register_and_login(&f.app, f.org, "authz_jwt_team_admin", Some("team_admin")).await;
    assert_eq!("team_admin", jwt_role(&team_admin));

    let (status, body) = post_outgoing(&f, &team_admin, f.team, None, &[VALID_CALLBACK_URL]).await;
    assert_eq!(StatusCode::FORBIDDEN, status, "unexpected body: {body}");
    assert_error(
        &body,
        "FORBIDDEN",
        "Forbidden: Team-wide webhooks require team administration",
    );
    assert_eq!(0, hook_count(&f.app, f.team, team_admin.user_id).await);

    add_team_member(&f.app, f.team, team_admin.user_id, "admin").await;

    let (status, body) = post_outgoing(&f, &team_admin, f.team, None, &[VALID_CALLBACK_URL]).await;
    assert_eq!(StatusCode::OK, status, "unexpected body: {body}");
    assert_eq!(
        Some(""),
        body["channel_id"].as_str(),
        "a team-wide hook has no channel: {body}"
    );

    // The grant came from `team_members`, not from a widened token role.
    assert_eq!("team_admin", jwt_role(&team_admin));
    let db_role: String = sqlx::query_scalar("SELECT role FROM users WHERE id = $1")
        .bind(team_admin.user_id)
        .fetch_one(&f.app.db_pool)
        .await
        .expect("failed to read user role");
    assert_eq!("team_admin", db_role);
}

/// An `org_admin` token must only cover teams in its own organization; the JWT
/// role is global and both `team_admin` and `org_admin` grant `TEAM_MANAGE`.
#[tokio::test]
async fn org_admin_from_another_organization_cannot_create_team_wide_hook() {
    let f = spawn_fixture().await;
    let other_org = insert_org(&f.app).await;
    let other_org_team = insert_team(&f.app, other_org, "outgoing-authz-foreign-team").await;

    let org_admin =
        register_and_login(&f.app, f.org, "authz_foreign_org_admin", Some("org_admin")).await;
    let claims = jwt_claims(&org_admin);
    assert_eq!("org_admin", claims["role"].as_str().expect("role claim"));
    assert_eq!(
        Some(f.org.to_string().as_str()),
        claims["org_id"].as_str(),
        "the org_admin token should carry the fixture organization"
    );

    let (status, body) =
        post_outgoing(&f, &org_admin, other_org_team, None, &[VALID_CALLBACK_URL]).await;
    assert_eq!(StatusCode::FORBIDDEN, status, "unexpected body: {body}");
    assert_error(
        &body,
        "FORBIDDEN",
        "Forbidden: Team-wide webhooks require team administration",
    );
    assert_eq!(
        0,
        hook_count(&f.app, other_org_team, org_admin.user_id).await,
        "no hook should be stored on the foreign team"
    );

    // Same-organization control: the same token is accepted for a team in its
    // own organization.
    let (status, body) = post_outgoing(&f, &org_admin, f.team, None, &[VALID_CALLBACK_URL]).await;
    assert_eq!(StatusCode::OK, status, "unexpected body: {body}");
    assert_eq!(
        Some(""),
        body["channel_id"].as_str(),
        "a team-wide hook has no channel: {body}"
    );
}

/// A missing team is reported as not-found only to a system admin, who may
/// legitimately need to know. Every other caller gets the same 403 they would
/// get for an existing team they cannot manage, so the endpoint is not a
/// team-existence oracle. Resolving the team first also keeps a system admin
/// from inserting a hook whose `team_id` foreign key does not exist.
#[tokio::test]
async fn unknown_team_returns_not_found_only_for_system_admins() {
    let f = spawn_fixture().await;
    let unknown_team = Uuid::new_v4();
    let system_admin = register_and_login(
        &f.app,
        f.org,
        "authz_oracle_system_admin",
        Some("system_admin"),
    )
    .await;

    // Plain member: indistinguishable from an existing team the caller cannot
    // manage.
    let (status, body) = post_outgoing(
        &f,
        &f.team_member,
        unknown_team,
        None,
        &[VALID_CALLBACK_URL],
    )
    .await;
    assert_eq!(StatusCode::FORBIDDEN, status, "unexpected body: {body}");
    assert_error(
        &body,
        "FORBIDDEN",
        "Forbidden: Team-wide webhooks require team administration",
    );
    assert_eq!(
        0,
        hook_count(&f.app, unknown_team, f.team_member.user_id).await,
        "no hook should be stored for a missing team"
    );

    // System administrator: not-found.
    let (status, body) =
        post_outgoing(&f, &system_admin, unknown_team, None, &[VALID_CALLBACK_URL]).await;
    assert_eq!(StatusCode::NOT_FOUND, status, "unexpected body: {body}");
    assert_error(&body, "NOT_FOUND", "Not found: Team not found");
    assert_eq!(
        0,
        hook_count(&f.app, unknown_team, system_admin.user_id).await,
        "no hook should be stored for a missing team"
    );
}

/// `admin` is an explicit alias for `org_admin` in `Role::from_name` and the
/// admin user endpoints can assign it, while multi-role claims are a single
/// string: whitespace-separated by usage, and comma-separated values can be
/// copied verbatim from an SSO role mapping. All three spellings must reach the
/// same-organization org-admin branch.
#[tokio::test]
async fn same_org_admin_alias_can_create_team_wide_hook() {
    let f = spawn_fixture().await;

    let admin_alias = register_and_login(&f.app, f.org, "authz_admin_alias", Some("admin")).await;
    assert_eq!("admin", jwt_role(&admin_alias));

    let (status, body) = post_outgoing(&f, &admin_alias, f.team, None, &[VALID_CALLBACK_URL]).await;
    assert_eq!(
        StatusCode::OK,
        status,
        "the `admin` alias should be accepted, body: {body}"
    );
    assert_eq!(
        Some(""),
        body["channel_id"].as_str(),
        "a team-wide hook has no channel: {body}"
    );

    let multi_role = register_and_login(
        &f.app,
        f.org,
        "authz_multi_role_admin",
        Some("member org_admin"),
    )
    .await;
    assert_eq!("member org_admin", jwt_role(&multi_role));

    let (status, body) = post_outgoing(&f, &multi_role, f.team, None, &[VALID_CALLBACK_URL]).await;
    assert_eq!(
        StatusCode::OK,
        status,
        "a multi-role org_admin should be accepted, body: {body}"
    );
    assert_eq!(
        Some(""),
        body["channel_id"].as_str(),
        "a team-wide hook has no channel: {body}"
    );

    // SSO role mappings are copied into `users.role` verbatim, so a
    // comma-separated claim is reachable in production. `PolicyEngine` already
    // treats it as org administration; creation must agree.
    let comma_role = register_and_login(
        &f.app,
        f.org,
        "authz_comma_role_admin",
        Some("member,org_admin"),
    )
    .await;
    assert_eq!("member,org_admin", jwt_role(&comma_role));

    let (status, body) = post_outgoing(&f, &comma_role, f.team, None, &[VALID_CALLBACK_URL]).await;
    assert_eq!(
        StatusCode::OK,
        status,
        "a comma-separated org_admin should be accepted, body: {body}"
    );
    assert_eq!(
        Some(""),
        body["channel_id"].as_str(),
        "a team-wide hook has no channel: {body}"
    );
}
