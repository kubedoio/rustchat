#![allow(clippy::needless_borrows_for_generic_args)]
//! Focused contract tests for five admin/integration routes that received a
//! small production fix:
//!
//! - `DELETE /hooks/incoming/{hook_id}` and `DELETE /hooks/outgoing/{hook_id}`
//!   now load the hook before the ownership check, so unknown ids are 404 and
//!   foreign-owned hooks are 403 (Mattermost load-before-delete ordering).
//! - `POST`/`DELETE /teams/{team_id}/image` now 404 for an unknown team.
//! - `DELETE /groups/{group_id}` only soft-deletes live rows, so a repeated
//!   delete is 404.
//!
//! Divergences from Mattermost 9.5 that this file deliberately pins are called
//! out in the test comments and in the capability manifest.

use crate::common::spawn_app;
use rustchat::mattermost_compat::id::{encode_mm_id, parse_mm_or_uuid};
use serde_json::{json, Value};
use uuid::Uuid;

mod common;

/// A decodable 1x1 PNG (the fixture used by the team-image handler).
const PNG_1X1: &[u8] = &[
    0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
    0x42, 0x60, 0x82,
];

/// A decodable 1x1 GIF (GIF89a, one transparent pixel).
const GIF_1X1: &[u8] = &[
    0x47, 0x49, 0x46, 0x38, 0x39, 0x61, // GIF89a
    0x01, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, // logical screen descriptor
    0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, // global color table
    0x21, 0xF9, 0x04, 0x01, 0x00, 0x00, 0x00, 0x00, // graphic control extension
    0x2C, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, // image descriptor
    0x02, 0x02, 0x44, 0x01, 0x00, // LZW image data
    0x3B, // trailer
];

struct AuthSession {
    access: String,
    subject: Uuid,
}

struct Fixture {
    app: common::TestApp,
    team: Uuid,
    channel: Uuid,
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
    app.api_client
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
        .json(&json!({"login_id": email, "password": "Password123!"}))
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

fn bearer(session: &AuthSession) -> String {
    format!("Bearer {}", session.access)
}

async fn spawn_fixture() -> Fixture {
    let app = spawn_app().await;

    let org = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org)
        .bind("Hooks Teams Groups Contract Org")
        .execute(&app.db_pool)
        .await
        .expect("failed to create organization");

    let team = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO teams (id, org_id, name, display_name, allow_open_invite) \
         VALUES ($1, $2, 'hooks-teams-groups', 'Hooks Teams Groups', true)",
    )
    .bind(team)
    .bind(org)
    .execute(&app.db_pool)
    .await
    .expect("failed to create team");

    let channel = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO channels (id, team_id, name, display_name, type) \
         VALUES ($1, $2, 'hooks-teams-groups', 'Hooks Teams Groups', 'public')",
    )
    .bind(channel)
    .bind(team)
    .execute(&app.db_pool)
    .await
    .expect("failed to create channel");

    let root =
        register_and_login(&app, org, "htgroot", "htgroot@example.com", "system_admin").await;
    let member =
        register_and_login(&app, org, "htgmember", "htgmember@example.com", "member").await;
    let target =
        register_and_login(&app, org, "htgtarget", "htgtarget@example.com", "member").await;

    Fixture {
        app,
        team,
        channel,
        root,
        member,
        target,
    }
}

async fn insert_incoming_hook(
    app: &common::TestApp,
    team: Uuid,
    channel: Uuid,
    creator: Uuid,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO incoming_webhooks \
             (id, team_id, channel_id, creator_id, display_name, description, token, is_active) \
         VALUES ($1, $2, $3, $4, 'incoming', 'contract', $5, true) RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(team)
    .bind(channel)
    .bind(creator)
    .bind(Uuid::new_v4().to_string())
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to insert incoming webhook")
}

async fn insert_outgoing_hook(
    app: &common::TestApp,
    team: Uuid,
    channel: Uuid,
    creator: Uuid,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO outgoing_webhooks \
             (id, team_id, channel_id, creator_id, display_name, description, \
              trigger_words, trigger_when, callback_urls, content_type, token, is_active) \
         VALUES ($1, $2, $3, $4, 'outgoing', 'contract', \
                 ARRAY['hello']::text[], 'first_word', \
                 ARRAY['https://example.invalid/hook']::text[], \
                 'application/json', $5, true) RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(team)
    .bind(channel)
    .bind(creator)
    .bind(Uuid::new_v4().to_string())
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to insert outgoing webhook")
}

/// Creating a channel-scoped outgoing hook requires team membership plus
/// channel membership; `spawn_fixture` registers users but does not join them.
async fn join_channel(app: &common::TestApp, team: Uuid, channel: Uuid, subject: Uuid) {
    sqlx::query(
        "INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'member') \
         ON CONFLICT DO NOTHING",
    )
    .bind(team)
    .bind(subject)
    .execute(&app.db_pool)
    .await
    .expect("failed to add team member");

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

/// Create a channel-scoped outgoing hook through the API and return the create
/// response body, which is expected to carry the fresh callback token.
async fn create_outgoing_hook(
    app: &common::TestApp,
    caller: &AuthSession,
    team: Uuid,
    channel: Uuid,
    display_name: &str,
) -> Value {
    let response = app
        .api_client
        .post(format!("{}/api/v4/hooks/outgoing", app.address))
        .header("Authorization", bearer(caller))
        .json(&json!({
            "team_id": encode_mm_id(team),
            "channel_id": encode_mm_id(channel),
            "display_name": display_name,
            "description": "outgoing create-token contract",
            "trigger_words": ["hello"],
            "trigger_when": 0,
            "callback_urls": ["https://example.com/rustchat/outgoing"],
            "content_type": "application/json"
        }))
        .send()
        .await
        .expect("outgoing hook create failed");
    assert_eq!(
        200,
        response.status().as_u16(),
        "channel member should be able to create an outgoing hook"
    );
    response
        .json::<Value>()
        .await
        .expect("invalid outgoing hook create body")
}

#[derive(Clone, Copy)]
enum HookKind {
    Incoming,
    Outgoing,
}

impl HookKind {
    fn segment(self) -> &'static str {
        match self {
            HookKind::Incoming => "incoming",
            HookKind::Outgoing => "outgoing",
        }
    }
}

async fn hook_exists(app: &common::TestApp, kind: HookKind, hook: Uuid) -> bool {
    let query = match kind {
        HookKind::Incoming => "SELECT EXISTS(SELECT 1 FROM incoming_webhooks WHERE id = $1)",
        HookKind::Outgoing => "SELECT EXISTS(SELECT 1 FROM outgoing_webhooks WHERE id = $1)",
    };
    sqlx::query_scalar(query)
        .bind(hook)
        .fetch_one(&app.db_pool)
        .await
        .expect("failed to read webhook")
}

async fn upload_team_icon(
    app: &common::TestApp,
    caller: &AuthSession,
    team: Uuid,
    filename: &str,
    content_type: &str,
    bytes: &[u8],
) -> reqwest::Response {
    let part = reqwest::multipart::Part::bytes(bytes.to_vec())
        .file_name(filename.to_string())
        .mime_str(content_type)
        .expect("invalid multipart mime type");
    let form = reqwest::multipart::Form::new().part("image", part);

    app.api_client
        .post(format!(
            "{}/api/v4/teams/{}/image",
            app.address,
            encode_mm_id(team)
        ))
        .header("Authorization", bearer(caller))
        .multipart(form)
        .send()
        .await
        .expect("team icon upload failed")
}

async fn team_icon_path(app: &common::TestApp, team: Uuid) -> Option<String> {
    sqlx::query_scalar("SELECT icon_path FROM teams WHERE id = $1")
        .bind(team)
        .fetch_one(&app.db_pool)
        .await
        .expect("failed to read team icon_path")
}

async fn insert_group(app: &common::TestApp, label: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO groups (id, display_name, source, allow_reference) \
         VALUES ($1, $2, 'custom', true) RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(label)
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to insert group")
}

async fn group_is_deleted(app: &common::TestApp, group: Uuid) -> bool {
    sqlx::query_scalar("SELECT deleted_at IS NOT NULL FROM groups WHERE id = $1")
        .bind(group)
        .fetch_one(&app.db_pool)
        .await
        .expect("failed to read group deleted_at")
}

#[tokio::test]
async fn delete_incoming_hook_contract() {
    let f = spawn_fixture().await;
    assert_hook_delete_contract(&f, HookKind::Incoming).await;
}

#[tokio::test]
async fn delete_outgoing_hook_contract() {
    let f = spawn_fixture().await;
    assert_hook_delete_contract(&f, HookKind::Outgoing).await;
}

/// The regeneration response is the one place a rotated outgoing token is
/// returned; read APIs must not expose the new credential.
#[tokio::test]
async fn outgoing_hook_regen_token_returns_new_token_once() {
    let f = spawn_fixture().await;
    let hook = insert_outgoing_hook(&f.app, f.team, f.channel, f.member.subject).await;
    let encoded_id = encode_mm_id(hook);

    let old_token: String = sqlx::query_scalar("SELECT token FROM outgoing_webhooks WHERE id = $1")
        .bind(hook)
        .fetch_one(&f.app.db_pool)
        .await
        .expect("failed to read outgoing hook token");

    let regenerated = f
        .app
        .api_client
        .post(format!(
            "{}/api/v4/hooks/outgoing/{}/regen_token",
            f.app.address, encoded_id
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("regenerate outgoing hook token failed");
    assert_eq!(200, regenerated.status().as_u16());
    let body: Value = regenerated.json().await.expect("invalid regen body");
    let token = body["token"]
        .as_str()
        .expect("regen response should return the new token");
    assert!(
        !token.is_empty(),
        "the regenerated token should be non-empty"
    );
    assert_ne!(old_token, token, "regeneration must rotate the token");

    let stored_token: String =
        sqlx::query_scalar("SELECT token FROM outgoing_webhooks WHERE id = $1")
            .bind(hook)
            .fetch_one(&f.app.db_pool)
            .await
            .expect("failed to read regenerated token");
    assert_eq!(
        token, stored_token,
        "the returned token must be the persisted token"
    );

    let fetched = f
        .app
        .api_client
        .get(format!(
            "{}/api/v4/hooks/outgoing/{}",
            f.app.address, encoded_id
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("get outgoing hook failed");
    assert_eq!(200, fetched.status().as_u16());
    let fetched_body: Value = fetched.json().await.expect("invalid outgoing hook body");
    assert!(
        fetched_body.get("token").is_none(),
        "GET must not return the outgoing token"
    );
    assert!(!fetched_body.to_string().contains(token));
}

/// Mattermost returns the callback token on outgoing-hook creation. RustChat
/// fires hooks with that token, so create must hand it back once; GET and list
/// must keep omitting it.
#[tokio::test]
async fn outgoing_hook_create_returns_token_once() {
    let f = spawn_fixture().await;
    join_channel(&f.app, f.team, f.channel, f.member.subject).await;
    let created = create_outgoing_hook(
        &f.app,
        &f.member,
        f.team,
        f.channel,
        "Outgoing Create Token Hook",
    )
    .await;

    let token = created["token"]
        .as_str()
        .expect("create response should return the token as a string");
    assert!(
        !token.is_empty(),
        "the created hook token should be non-empty"
    );

    let hook_id = created["id"]
        .as_str()
        .and_then(parse_mm_or_uuid)
        .expect("create response should return a decodable hook id");
    let stored_token: String =
        sqlx::query_scalar("SELECT token FROM outgoing_webhooks WHERE id = $1")
            .bind(hook_id)
            .fetch_one(&f.app.db_pool)
            .await
            .expect("failed to read created outgoing hook token");
    assert_eq!(
        token, stored_token,
        "the returned token must be the persisted token"
    );

    let fetched = f
        .app
        .api_client
        .get(format!(
            "{}/api/v4/hooks/outgoing/{}",
            f.app.address,
            encode_mm_id(hook_id)
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("get outgoing hook failed");
    assert_eq!(200, fetched.status().as_u16());
    let fetched_body: Value = fetched.json().await.expect("invalid outgoing hook body");
    assert!(
        fetched_body.get("token").is_none(),
        "GET must not return the outgoing token"
    );
    assert!(
        !fetched_body.to_string().contains(token),
        "GET must not leak the outgoing token"
    );

    let listed = f
        .app
        .api_client
        .get(format!(
            "{}/api/v4/hooks/outgoing?team_id={}",
            f.app.address, f.team
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("list outgoing hooks failed");
    assert_eq!(200, listed.status().as_u16());
    let list_body: Value = listed.json().await.expect("invalid outgoing hook list");
    let entries = list_body
        .as_array()
        .expect("outgoing hook list should be an array");
    let entry = entries
        .iter()
        .find(|hook| hook["id"] == created["id"])
        .expect("the created hook should be listed");
    assert!(
        entry.get("token").is_none(),
        "outgoing list must not return the token key"
    );
    assert!(
        !list_body.to_string().contains(token),
        "list must not leak the outgoing token"
    );
}

/// Two hooks must not share a credential; a constant or copied incoming token
/// would make every outgoing callback indistinguishable.
#[tokio::test]
async fn outgoing_hook_create_token_is_not_shared_between_hooks() {
    let f = spawn_fixture().await;
    join_channel(&f.app, f.team, f.channel, f.member.subject).await;
    let first = create_outgoing_hook(&f.app, &f.member, f.team, f.channel, "Outgoing One").await;
    let second = create_outgoing_hook(&f.app, &f.member, f.team, f.channel, "Outgoing Two").await;

    let first_token = first["token"]
        .as_str()
        .expect("first create response should return the token");
    let second_token = second["token"]
        .as_str()
        .expect("second create response should return the token");
    assert!(!first_token.is_empty());
    assert!(!second_token.is_empty());
    assert_ne!(
        first_token, second_token,
        "each outgoing hook must get its own token"
    );
}

/// RustChat's execution URL is token-based, so only create and token
/// regeneration may return a credential. List and update responses must map it
/// to `None`.
#[tokio::test]
async fn webhook_list_and_update_responses_omit_token() {
    let f = spawn_fixture().await;

    let outgoing = insert_outgoing_hook(&f.app, f.team, f.channel, f.member.subject).await;
    let outgoing_token: String =
        sqlx::query_scalar("SELECT token FROM outgoing_webhooks WHERE id = $1")
            .bind(outgoing)
            .fetch_one(&f.app.db_pool)
            .await
            .expect("failed to read outgoing hook token");

    let list_response = f
        .app
        .api_client
        .get(format!(
            "{}/api/v4/hooks/outgoing?team_id={}",
            f.app.address, f.team
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("list outgoing hooks failed");
    assert_eq!(200, list_response.status().as_u16());
    let list_body: Value = list_response
        .json()
        .await
        .expect("invalid outgoing hook list");
    let listed = list_body
        .as_array()
        .expect("outgoing hook list should be an array");
    assert_eq!(1, listed.len(), "the fixture hook should be listed");
    assert!(
        listed[0].get("token").is_none(),
        "outgoing list must not return the token key"
    );
    assert!(!list_body.to_string().contains(&outgoing_token));

    let incoming = insert_incoming_hook(&f.app, f.team, f.channel, f.member.subject).await;
    let incoming_token: String =
        sqlx::query_scalar("SELECT token FROM incoming_webhooks WHERE id = $1")
            .bind(incoming)
            .fetch_one(&f.app.db_pool)
            .await
            .expect("failed to read incoming hook token");

    let update_response = f
        .app
        .api_client
        .put(format!(
            "{}/api/v4/hooks/incoming/{}",
            f.app.address,
            encode_mm_id(incoming)
        ))
        .header("Authorization", bearer(&f.member))
        .json(&json!({ "display_name": "renamed" }))
        .send()
        .await
        .expect("update incoming hook failed");
    assert_eq!(200, update_response.status().as_u16());
    let update_body: Value = update_response
        .json()
        .await
        .expect("invalid updated hook body");
    assert!(
        update_body.get("token").is_none(),
        "incoming update must not return the token key"
    );
    assert!(!update_body.to_string().contains(&incoming_token));
}

async fn assert_hook_delete_contract(f: &Fixture, kind: HookKind) {
    let (own, foreign) = match kind {
        HookKind::Incoming => (
            insert_incoming_hook(&f.app, f.team, f.channel, f.member.subject).await,
            insert_incoming_hook(&f.app, f.team, f.channel, f.target.subject).await,
        ),
        HookKind::Outgoing => (
            insert_outgoing_hook(&f.app, f.team, f.channel, f.member.subject).await,
            insert_outgoing_hook(&f.app, f.team, f.channel, f.target.subject).await,
        ),
    };

    let deleted = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/hooks/{}/{}",
            f.app.address,
            kind.segment(),
            encode_mm_id(own)
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("self webhook delete failed");
    assert_eq!(200, deleted.status().as_u16());
    assert_eq!(
        deleted.json::<Value>().await.expect("invalid body"),
        json!({"status": "OK"})
    );
    assert!(!hook_exists(&f.app, kind, own).await);

    let forbidden = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/hooks/{}/{}",
            f.app.address,
            kind.segment(),
            encode_mm_id(foreign)
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("foreign webhook delete failed");
    assert_eq!(403, forbidden.status().as_u16());
    assert!(hook_exists(&f.app, kind, foreign).await);

    // Mattermost loads the hook before checking ownership: unknown ids are 404
    // for every caller, known-but-foreign hooks are 403.
    let unknown = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/hooks/{}/{}",
            f.app.address,
            kind.segment(),
            Uuid::new_v4()
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("unknown webhook delete failed");
    assert_eq!(404, unknown.status().as_u16());

    // Divergence: RustChat maps a malformed hook id to 422; Mattermost's
    // RequireHookId answers 400.
    let malformed = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/hooks/{}/not-a-hook",
            f.app.address,
            kind.segment()
        ))
        .header("Authorization", bearer(&f.root))
        .send()
        .await
        .expect("malformed webhook delete failed");
    assert_eq!(422, malformed.status().as_u16());
}

#[tokio::test]
async fn set_team_icon_contract() {
    let f = spawn_fixture().await;

    // Permission is checked before the multipart body is parsed, so a member
    // with a valid, missing, or malformed image field is denied with 403.
    let forbidden =
        upload_team_icon(&f.app, &f.member, f.team, "icon.png", "image/png", PNG_1X1).await;
    assert_eq!(403, forbidden.status().as_u16());
    assert_eq!(team_icon_path(&f.app, f.team).await, None);

    let missing_field = f
        .app
        .api_client
        .post(format!(
            "{}/api/v4/teams/{}/image",
            f.app.address,
            encode_mm_id(f.team)
        ))
        .header("Authorization", bearer(&f.member))
        .multipart(reqwest::multipart::Form::new().text("note", "no image"))
        .send()
        .await
        .expect("member image-less upload failed");
    assert_eq!(403, missing_field.status().as_u16());
    assert_eq!(team_icon_path(&f.app, f.team).await, None);

    // A present-but-malformed image field is still 403 for a member: the body
    // is only validated after the permission gate.
    let malformed_field = upload_team_icon(
        &f.app,
        &f.member,
        f.team,
        "icon.png",
        "application/octet-stream",
        b"not-an-image",
    )
    .await;
    assert_eq!(403, malformed_field.status().as_u16());
    assert_eq!(team_icon_path(&f.app, f.team).await, None);

    // A system admin can upload; the handler stores the generated path.
    let uploaded =
        upload_team_icon(&f.app, &f.root, f.team, "icon.png", "image/png", PNG_1X1).await;
    assert_eq!(200, uploaded.status().as_u16());
    assert_eq!(
        uploaded.json::<Value>().await.expect("invalid body"),
        json!({"status": "OK"})
    );
    let stored = team_icon_path(&f.app, f.team)
        .await
        .expect("icon_path should be stored");
    assert!(
        stored.starts_with(&format!("teams/{}/icon.", f.team)) && stored.ends_with(".png"),
        "unexpected icon path: {stored}"
    );

    // A team admin (not a system admin) may also upload a GIF.
    sqlx::query("INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'team_admin')")
        .bind(f.team)
        .bind(f.member.subject)
        .execute(&f.app.db_pool)
        .await
        .expect("failed to promote team admin");
    let team_admin_upload =
        upload_team_icon(&f.app, &f.member, f.team, "icon.gif", "image/gif", GIF_1X1).await;
    assert_eq!(200, team_admin_upload.status().as_u16());
    let stored = team_icon_path(&f.app, f.team)
        .await
        .expect("icon_path should be stored");
    assert!(stored.ends_with(".gif"), "unexpected icon path: {stored}");

    // A non-image payload is rejected without replacing the stored path.
    let invalid = upload_team_icon(
        &f.app,
        &f.root,
        f.team,
        "icon.bin",
        "application/octet-stream",
        b"not-an-image",
    )
    .await;
    assert_eq!(400, invalid.status().as_u16());
    assert_eq!(
        team_icon_path(&f.app, f.team).await.as_deref(),
        Some(stored.as_str())
    );

    // A request with no image field is a 400 for a caller that passed the gate.
    let no_image = f
        .app
        .api_client
        .post(format!(
            "{}/api/v4/teams/{}/image",
            f.app.address,
            encode_mm_id(f.team)
        ))
        .header("Authorization", bearer(&f.root))
        .multipart(reqwest::multipart::Form::new().text("note", "missing image"))
        .send()
        .await
        .expect("image-less team icon upload failed");
    assert_eq!(400, no_image.status().as_u16());

    // Divergence: Mattermost wraps the GetTeam failure as 400; RustChat
    // deliberately returns 404 for an unknown team after the permission gate.
    let unknown = upload_team_icon(
        &f.app,
        &f.root,
        Uuid::new_v4(),
        "icon.png",
        "image/png",
        PNG_1X1,
    )
    .await;
    assert_eq!(404, unknown.status().as_u16());

    let malformed = f
        .app
        .api_client
        .post(format!("{}/api/v4/teams/not-a-team/image", f.app.address))
        .header("Authorization", bearer(&f.root))
        .multipart(
            reqwest::multipart::Form::new().part(
                "image",
                reqwest::multipart::Part::bytes(PNG_1X1.to_vec())
                    .file_name("icon.png")
                    .mime_str("image/png")
                    .expect("invalid mime type"),
            ),
        )
        .send()
        .await
        .expect("malformed team icon upload failed");
    assert_eq!(400, malformed.status().as_u16());
}

#[tokio::test]
async fn delete_team_icon_contract() {
    let f = spawn_fixture().await;

    let icon_path = format!("teams/{}/icon.1234.png", f.team);
    sqlx::query("UPDATE teams SET icon_path = $1 WHERE id = $2")
        .bind(&icon_path)
        .bind(f.team)
        .execute(&f.app.db_pool)
        .await
        .expect("failed to seed team icon_path");

    let forbidden = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/teams/{}/image",
            f.app.address,
            encode_mm_id(f.team)
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("non-admin team icon delete failed");
    assert_eq!(403, forbidden.status().as_u16());
    assert_eq!(
        team_icon_path(&f.app, f.team).await.as_deref(),
        Some(icon_path.as_str())
    );

    sqlx::query("INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'team_admin')")
        .bind(f.team)
        .bind(f.member.subject)
        .execute(&f.app.db_pool)
        .await
        .expect("failed to promote team admin");
    let cleared = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/teams/{}/image",
            f.app.address,
            encode_mm_id(f.team)
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("team admin icon delete failed");
    assert_eq!(200, cleared.status().as_u16());
    assert_eq!(
        cleared.json::<Value>().await.expect("invalid body"),
        json!({"status": "OK"})
    );
    assert_eq!(team_icon_path(&f.app, f.team).await, None);

    // Removing an already-absent icon is idempotent, like Mattermost.
    let idempotent = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/teams/{}/image",
            f.app.address,
            encode_mm_id(f.team)
        ))
        .header("Authorization", bearer(&f.root))
        .send()
        .await
        .expect("idempotent team icon delete failed");
    assert_eq!(200, idempotent.status().as_u16());
    assert_eq!(team_icon_path(&f.app, f.team).await, None);

    // Divergence: MM returns 400 for an unknown team; RustChat returns 404.
    let unknown = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/teams/{}/image",
            f.app.address,
            Uuid::new_v4()
        ))
        .header("Authorization", bearer(&f.root))
        .send()
        .await
        .expect("unknown team icon delete failed");
    assert_eq!(404, unknown.status().as_u16());

    let malformed = f
        .app
        .api_client
        .delete(format!("{}/api/v4/teams/not-a-team/image", f.app.address))
        .header("Authorization", bearer(&f.root))
        .send()
        .await
        .expect("malformed team icon delete failed");
    assert_eq!(400, malformed.status().as_u16());
}

#[tokio::test]
async fn delete_group_contract() {
    let f = spawn_fixture().await;

    // Divergence: RustChat returns the status-only envelope; Mattermost 9.5
    // returns the deleted group object.
    let group = insert_group(&f.app, "delete-me").await;
    let deleted = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/groups/{}",
            f.app.address,
            encode_mm_id(group)
        ))
        .header("Authorization", bearer(&f.root))
        .send()
        .await
        .expect("group delete failed");
    assert_eq!(200, deleted.status().as_u16());
    assert_eq!(
        deleted.json::<Value>().await.expect("invalid body"),
        json!({"status": "OK"})
    );
    assert!(group_is_deleted(&f.app, group).await);

    // The soft delete is scoped to live rows, so a repeat is 404.
    let again = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/groups/{}",
            f.app.address,
            encode_mm_id(group)
        ))
        .header("Authorization", bearer(&f.root))
        .send()
        .await
        .expect("repeated group delete failed");
    assert_eq!(404, again.status().as_u16());

    // Group management is a system-level permission.
    let other = insert_group(&f.app, "member-cannot-delete").await;
    let forbidden = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/groups/{}",
            f.app.address,
            encode_mm_id(other)
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("non-admin group delete failed");
    assert_eq!(403, forbidden.status().as_u16());
    assert!(!group_is_deleted(&f.app, other).await);

    let unknown = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/groups/{}",
            f.app.address,
            Uuid::new_v4()
        ))
        .header("Authorization", bearer(&f.root))
        .send()
        .await
        .expect("unknown group delete failed");
    assert_eq!(404, unknown.status().as_u16());

    let malformed = f
        .app
        .api_client
        .delete(format!("{}/api/v4/groups/not-a-group", f.app.address))
        .header("Authorization", bearer(&f.root))
        .send()
        .await
        .expect("malformed group delete failed");
    assert_eq!(400, malformed.status().as_u16());
}
