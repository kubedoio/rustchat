//! E8 regression coverage for delegated-admin org boundaries, legacy v1 role
//! updates, custom-profile reads, bookmark file validation, and legacy JWT
//! privileged-route rejection.

use std::sync::Arc;
use std::time::Duration;

use reqwest::StatusCode;
use rustchat::auth::jwt::create_token_with_policy;
use rustchat::mattermost_compat::id::encode_mm_id;
use serde_json::{json, Value};
use tokio::sync::Barrier;
use uuid::Uuid;

use crate::common::{spawn_app, TestApp};

mod common;

const JWT_SECRET: &str = "test-secret";

#[derive(Clone)]
struct Account {
    id: Uuid,
    email: String,
    password: String,
}

async fn new_org(app: &TestApp, label: &str) -> Uuid {
    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_id)
        .bind(format!("{label} {org_id}"))
        .execute(&app.db_pool)
        .await
        .expect("create organization");
    org_id
}

async fn register(app: &TestApp, org_id: Option<Uuid>, username: &str, role: &str) -> Account {
    let username = format!("{username}{}", Uuid::new_v4().simple());
    let email = format!("{username}@example.com");
    let password = format!("Pass-{}!", Uuid::new_v4().simple());
    let mut body = json!({
        "username": username,
        "email": email,
        "password": password,
        "display_name": username,
    });
    if let Some(org_id) = org_id {
        body["org_id"] = json!(org_id);
    }
    let response = app
        .api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&body)
        .send()
        .await
        .expect("register user");
    assert_eq!(StatusCode::OK, response.status());
    let id: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(&email)
        .fetch_one(&app.db_pool)
        .await
        .expect("lookup registered user");
    if let Some(org_id) = org_id {
        sqlx::query("UPDATE users SET org_id = $2 WHERE id = $1")
            .bind(id)
            .bind(org_id)
            .execute(&app.db_pool)
            .await
            .expect("set org");
    } else {
        sqlx::query("UPDATE users SET org_id = NULL WHERE id = $1")
            .bind(id)
            .execute(&app.db_pool)
            .await
            .expect("clear org");
    }
    if role != "member" {
        sqlx::query("UPDATE users SET role = $2 WHERE id = $1")
            .bind(id)
            .bind(role)
            .execute(&app.db_pool)
            .await
            .expect("set role");
    }
    Account {
        id,
        email,
        password,
    }
}

async fn login(app: &TestApp, account: &Account) -> String {
    let response = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({"login_id": account.email, "password": account.password}))
        .send()
        .await
        .expect("login");
    assert_eq!(StatusCode::OK, response.status());
    response
        .headers()
        .get("Token")
        .expect("Token header")
        .to_str()
        .expect("ascii")
        .to_string()
}

async fn role_of(app: &TestApp, id: Uuid) -> String {
    sqlx::query_scalar("SELECT role FROM users WHERE id = $1")
        .bind(id)
        .fetch_one(&app.db_pool)
        .await
        .expect("read role")
}

async fn token_version(app: &TestApp, id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT token_version FROM users WHERE id = $1")
        .bind(id)
        .fetch_one(&app.db_pool)
        .await
        .expect("read token_version")
}

async fn get_me_status(app: &TestApp, token: &str) -> StatusCode {
    app.api_client
        .get(format!("{}/api/v4/users/me", app.address))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .expect("get me")
        .status()
}

async fn post_action(app: &TestApp, token: &str, target: Uuid, action: &str) -> reqwest::Response {
    app.api_client
        .post(format!(
            "{}/api/v4/users/{}/{}",
            app.address, target, action
        ))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .expect("post action")
}

async fn put_roles(app: &TestApp, token: &str, target: Uuid, roles: &str) -> reqwest::Response {
    app.api_client
        .put(format!("{}/api/v4/users/{}/roles", app.address, target))
        .header("Authorization", format!("Bearer {token}"))
        .json(&json!({"roles": roles}))
        .send()
        .await
        .expect("put roles")
}

#[tokio::test]
async fn delegated_org_admin_role_and_bot_mutations_are_org_and_hierarchy_scoped() {
    let app = spawn_app().await;
    let org_a = new_org(&app, "E8 Delegated A").await;
    let org_b = new_org(&app, "E8 Delegated B").await;

    let admin = register(&app, Some(org_a), "e8orgadmin", "org_admin").await;
    let admin_token = login(&app, &admin).await;
    let same_org = register(&app, Some(org_a), "e8sameorg", "org_admin").await;
    let same_org_token = login(&app, &same_org).await;
    let cross_org = register(&app, Some(org_b), "e8crossorg", "member").await;
    let system_target = register(&app, Some(org_a), "e8systemtarget", "system_admin").await;

    // Same-org demotion succeeds and revokes the old token.
    let response = post_action(&app, &admin_token, same_org.id, "demote").await;
    assert_eq!(StatusCode::OK, response.status());
    assert_eq!("member", role_of(&app, same_org.id).await);
    assert_eq!(
        StatusCode::UNAUTHORIZED,
        get_me_status(&app, &same_org_token).await
    );

    // Cross-org target is denied by the organization boundary.
    let response = post_action(&app, &admin_token, cross_org.id, "demote").await;
    assert_eq!(StatusCode::FORBIDDEN, response.status());
    assert_eq!("member", role_of(&app, cross_org.id).await);

    // A delegated admin may never modify a system_admin target.
    let before = role_of(&app, system_target.id).await;
    let response = post_action(&app, &admin_token, system_target.id, "demote").await;
    assert_eq!(StatusCode::FORBIDDEN, response.status());
    assert_eq!(before, role_of(&app, system_target.id).await);

    let response = post_action(&app, &admin_token, system_target.id, "convert_to_bot").await;
    assert_eq!(StatusCode::FORBIDDEN, response.status());
    let is_bot: bool = sqlx::query_scalar("SELECT is_bot FROM users WHERE id = $1")
        .bind(system_target.id)
        .fetch_one(&app.db_pool)
        .await
        .expect("read is_bot");
    assert!(!is_bot);

    // Bot conversion follows the same org boundary and records an audit row.
    let response = post_action(&app, &admin_token, cross_org.id, "convert_to_bot").await;
    assert_eq!(StatusCode::FORBIDDEN, response.status());

    let bot_target = register(&app, Some(org_a), "e8bottarget", "member").await;
    let bot_token = login(&app, &bot_target).await;
    let response = post_action(&app, &admin_token, bot_target.id, "convert_to_bot").await;
    assert_eq!(StatusCode::OK, response.status());
    let is_bot: bool = sqlx::query_scalar("SELECT is_bot FROM users WHERE id = $1")
        .bind(bot_target.id)
        .fetch_one(&app.db_pool)
        .await
        .expect("read is_bot");
    assert!(is_bot);
    let audit_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_logs WHERE actor_user_id = $1 AND target_id = $2 \
         AND metadata->>'action' = 'convert_to_bot'",
    )
    .bind(admin.id)
    .bind(bot_target.id)
    .fetch_one(&app.db_pool)
    .await
    .expect("count audit");
    assert_eq!(1, audit_count);
    // Documented policy: presentation-only bot conversion keeps sessions.
    assert_eq!(StatusCode::OK, get_me_status(&app, &bot_token).await);
}

#[tokio::test]
async fn delegated_user_helpers_require_same_non_null_org_and_never_broaden_privileges() {
    let app = spawn_app().await;
    let org_a = new_org(&app, "E8 Helpers A").await;
    let org_b = new_org(&app, "E8 Helpers B").await;
    let admin_same = register(&app, Some(org_a), "e8helperadmin", "org_admin").await;
    let admin_cross = register(&app, Some(org_b), "e8helpercross", "org_admin").await;
    let target = register(&app, Some(org_a), "e8helpertarget", "member").await;
    let unrelated = register(&app, Some(org_a), "e8helperunrelated", "member").await;
    let null_org_admin = register(&app, None, "e8helpernull", "org_admin").await;

    let same_token = login(&app, &admin_same).await;
    let cross_token = login(&app, &admin_cross).await;
    let target_token = login(&app, &target).await;
    let unrelated_token = login(&app, &unrelated).await;
    let null_token = login(&app, &null_org_admin).await;

    let path = format!("{}/api/v4/users/{}/preferences", app.address, target.id);
    let status = |token: String| {
        let client = app.api_client.clone();
        let path = path.clone();
        async move {
            client
                .get(path)
                .header("Authorization", format!("Bearer {token}"))
                .send()
                .await
                .expect("get prefs")
                .status()
        }
    };

    assert_eq!(StatusCode::OK, status(target_token.clone()).await);
    assert_eq!(StatusCode::OK, status(same_token).await);
    assert_eq!(StatusCode::FORBIDDEN, status(cross_token.clone()).await);
    assert_eq!(StatusCode::FORBIDDEN, status(unrelated_token).await);
    assert_eq!(
        StatusCode::FORBIDDEN,
        status(null_token.clone()).await,
        "null-org delegated admin cannot reach org-scoped users"
    );

    // The same org-aware guard protects sidebar categories, not only
    // preferences.
    let category_path = format!(
        "{}/api/v4/users/{}/teams/{}/channels/categories",
        app.address,
        target.id,
        Uuid::new_v4()
    );
    for token in [cross_token.clone(), null_token.clone()] {
        let status = app
            .api_client
            .get(&category_path)
            .header("Authorization", format!("Bearer {token}"))
            .send()
            .await
            .expect("get categories")
            .status();
        assert_eq!(StatusCode::FORBIDDEN, status);
    }

    // A normal user cannot read an unrelated user's profile metadata, while
    // same-org admin and global admin keep access (custom profile reads).
    let app2 = spawn_app().await;
    let org_c = new_org(&app2, "E8 Profile C").await;
    let org_d = new_org(&app2, "E8 Profile D").await;
    let prof_target = register(&app2, Some(org_c), "e8proftarget", "member").await;
    let prof_unrelated = register(&app2, Some(org_c), "e8profunrelated", "member").await;
    let prof_same_admin = register(&app2, Some(org_c), "e8profsameadmin", "org_admin").await;
    let prof_cross_admin = register(&app2, Some(org_d), "e8profcrossadmin", "org_admin").await;
    let prof_sys_admin = register(&app2, Some(org_d), "e8profsysadmin", "system_admin").await;

    let field_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO custom_profile_fields (id, group_id, name, field_type, attrs, target_id, target_type) \
         VALUES ($1, '', 'Department', 'text', '{}'::jsonb, '', 'user')",
    )
    .bind(field_id)
    .execute(&app2.db_pool)
    .await
    .expect("insert field");
    sqlx::query(
        "INSERT INTO custom_profile_attributes (field_id, user_id, value) VALUES ($1, $2, $3)",
    )
    .bind(field_id)
    .bind(prof_target.id)
    .bind(serde_json::to_string(&json!("secret")).unwrap())
    .execute(&app2.db_pool)
    .await
    .expect("insert attr");

    let prof_token = login(&app2, &prof_target).await;
    let unrel_token = login(&app2, &prof_unrelated).await;
    let same_prof_token = login(&app2, &prof_same_admin).await;
    let cross_prof_token = login(&app2, &prof_cross_admin).await;
    let sys_prof_token = login(&app2, &prof_sys_admin).await;
    let profile_path = format!(
        "{}/api/v4/users/{}/custom_profile_attributes",
        app2.address, prof_target.id
    );
    let profile_get = |token: String| {
        let client = app2.api_client.clone();
        let path = profile_path.clone();
        async move {
            client
                .get(path)
                .header("Authorization", format!("Bearer {token}"))
                .send()
                .await
                .expect("get profile attrs")
                .status()
        }
    };
    assert_eq!(StatusCode::OK, profile_get(prof_token).await);
    assert_eq!(StatusCode::OK, profile_get(same_prof_token).await);
    assert_eq!(StatusCode::FORBIDDEN, profile_get(unrel_token).await);
    assert_eq!(StatusCode::FORBIDDEN, profile_get(cross_prof_token).await);
    assert_eq!(StatusCode::OK, profile_get(sys_prof_token).await);
    let missing_path = format!(
        "{}/api/v4/users/{}/custom_profile_attributes",
        app2.address,
        Uuid::new_v4()
    );
    let missing = app2
        .api_client
        .get(missing_path)
        .header(
            "Authorization",
            format!("Bearer {}", login(&app2, &prof_unrelated).await),
        )
        .send()
        .await
        .expect("get missing attrs");
    assert_eq!(StatusCode::FORBIDDEN, missing.status());
}

#[tokio::test]
async fn v1_admin_role_updates_use_transactional_revocation_and_keep_display_name_separate() {
    let app = spawn_app().await;
    let org = new_org(&app, "E8 V1").await;
    let admin = register(&app, Some(org), "e8v1admin", "system_admin").await;
    let admin_token = login(&app, &admin).await;
    let target = register(&app, Some(org), "e8v1target", "member").await;
    let old_token = login(&app, &target).await;
    let version_before = token_version(&app, target.id).await;

    let response = app
        .api_client
        .patch(format!("{}/api/v1/admin/users/{}", app.address, target.id))
        .header("Authorization", format!("Bearer {}", admin_token))
        .json(&json!({"role": "system_admin"}))
        .send()
        .await
        .expect("v1 role patch");
    assert_eq!(StatusCode::OK, response.status());
    let body: Value = response.json().await.expect("user JSON");
    assert_eq!(body["role"], "system_admin");
    assert_eq!(
        StatusCode::UNAUTHORIZED,
        get_me_status(&app, &old_token).await
    );
    assert_eq!(version_before + 1, token_version(&app, target.id).await);
    let via: Option<String> = sqlx::query_scalar(
        "SELECT metadata->>'via' FROM audit_logs WHERE actor_user_id = $1 AND target_id = $2 \
         AND metadata->>'action' = 'role_change' ORDER BY created_at DESC LIMIT 1",
    )
    .bind(admin.id)
    .bind(target.id)
    .fetch_one(&app.db_pool)
    .await
    .expect("audit via");
    assert_eq!(Some("v1_admin".to_string()), via);

    // Repeating the same role is a no-op and must not bump or revoke.
    let fresh_token = login(&app, &target).await;
    let version_after_change = token_version(&app, target.id).await;
    let response = app
        .api_client
        .patch(format!("{}/api/v1/admin/users/{}", app.address, target.id))
        .header("Authorization", format!("Bearer {}", admin_token))
        .json(&json!({"role": "system_admin"}))
        .send()
        .await
        .expect("v1 no-op role patch");
    assert_eq!(StatusCode::OK, response.status());
    assert_eq!(version_after_change, token_version(&app, target.id).await);
    assert_eq!(StatusCode::OK, get_me_status(&app, &fresh_token).await);

    // Display-name-only updates never touch credentials.
    let response = app
        .api_client
        .patch(format!("{}/api/v1/admin/users/{}", app.address, target.id))
        .header("Authorization", format!("Bearer {}", admin_token))
        .json(&json!({"display_name": "Renamed E8"}))
        .send()
        .await
        .expect("v1 display patch");
    assert_eq!(StatusCode::OK, response.status());
    let body: Value = response.json().await.expect("user JSON");
    assert_eq!(body["display_name"], "Renamed E8");
    assert_eq!(version_after_change, token_version(&app, target.id).await);
    assert_eq!(StatusCode::OK, get_me_status(&app, &fresh_token).await);
}

#[tokio::test]
async fn last_active_system_admin_cannot_be_demoted_and_concurrent_demotions_serialize() {
    let app = Arc::new(spawn_app().await);
    let org = new_org(&app, "E8 Last Admin").await;
    let first = register(&app, Some(org), "e8lastfirst", "system_admin").await;
    let second = register(&app, Some(org), "e8lastsecond", "system_admin").await;
    let first_token = login(&app, &first).await;

    // Demoting one of two administrators succeeds.
    let response = post_action(&app, &first_token, second.id, "demote").await;
    assert_eq!(StatusCode::OK, response.status());
    assert_eq!("member", role_of(&app, second.id).await);
    assert_eq!("system_admin", role_of(&app, first.id).await);

    // With one active system administrator left, demoting that account must
    // fail atomically and leave its sessions untouched.
    let last_token = login(&app, &first).await;
    let response = post_action(&app, &last_token, first.id, "demote").await;
    assert_eq!(StatusCode::FORBIDDEN, response.status());
    assert_eq!("system_admin", role_of(&app, first.id).await);
    assert_eq!(StatusCode::OK, get_me_status(&app, &last_token).await);

    // Two administrators demoting themselves concurrently must serialize: the
    // advisory lock makes one succeed and the other observe the single
    // remaining administrator.
    let race_app = Arc::new(spawn_app().await);
    let race_org = new_org(&race_app, "E8 Last Admin Race").await;
    let race_first = register(&race_app, Some(race_org), "e8racefirst", "system_admin").await;
    let race_second = register(&race_app, Some(race_org), "e8racesecond", "system_admin").await;
    let race_first_token = login(&race_app, &race_first).await;
    let race_second_token = login(&race_app, &race_second).await;

    let start = Arc::new(Barrier::new(2));
    let first_task = {
        let app = Arc::clone(&race_app);
        let start = Arc::clone(&start);
        let token = race_first_token.clone();
        tokio::spawn(async move {
            start.wait().await;
            post_action(&app, &token, race_first.id, "demote").await
        })
    };
    let second_task = {
        let app = Arc::clone(&race_app);
        let start = Arc::clone(&start);
        let token = race_second_token.clone();
        tokio::spawn(async move {
            start.wait().await;
            post_action(&app, &token, race_second.id, "demote").await
        })
    };

    let (first_response, second_response) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(first_task, second_task)
    })
    .await
    .expect("concurrent demotions finished without deadlock");
    let statuses = [
        first_response.expect("first demotion task").status(),
        second_response.expect("second demotion task").status(),
    ];
    let successes = statuses
        .iter()
        .filter(|status| **status == StatusCode::OK)
        .count();
    let forbidden = statuses
        .iter()
        .filter(|status| **status == StatusCode::FORBIDDEN)
        .count();
    assert_eq!(
        1, successes,
        "exactly one concurrent demotion may succeed: {statuses:?}"
    );
    assert_eq!(
        1, forbidden,
        "the other concurrent demotion must hit the last-admin guard: {statuses:?}"
    );
    let active_admins: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM users WHERE is_active = true AND deleted_at IS NULL \
         AND role ~ '(^|[[:space:],])system_admin([[:space:],]|$)'",
    )
    .fetch_one(&race_app.db_pool)
    .await
    .expect("count active system admins");
    assert_eq!(1, active_admins, "at least one system admin remains");
}

#[tokio::test]
async fn bookmark_file_references_require_existing_same_channel_accessible_file() {
    let app = spawn_app().await;
    let org = new_org(&app, "E8 Bookmarks").await;
    let member = register(&app, Some(org), "e8bookmarkuser", "member").await;
    let token = login(&app, &member).await;
    let team_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO teams (id, org_id, name, display_name, allow_open_invite) \
         VALUES ($1, $2, $3, 'E8 Team', true)",
    )
    .bind(team_id)
    .bind(org)
    .bind(format!("e8-team-{}", team_id.simple()))
    .execute(&app.db_pool)
    .await
    .expect("insert team");
    let channel_a = Uuid::new_v4();
    let channel_b = Uuid::new_v4();
    for (id, name) in [(channel_a, "a"), (channel_b, "b")] {
        sqlx::query(
            "INSERT INTO channels (id, team_id, name, display_name, type) \
             VALUES ($1, $2, $3, $3, 'public')",
        )
        .bind(id)
        .bind(team_id)
        .bind(format!("e8-ch-{name}-{}", id.simple()))
        .execute(&app.db_pool)
        .await
        .expect("insert channel");
        sqlx::query(
            "INSERT INTO channel_members (channel_id, user_id, role) VALUES ($1, $2, 'member')",
        )
        .bind(id)
        .bind(member.id)
        .execute(&app.db_pool)
        .await
        .expect("add member");
    }

    async fn insert_file(app: &TestApp, uploader: Uuid, channel: Uuid, name: &str) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO files (id, uploader_id, channel_id, name, key, mime_type, size) \
             VALUES ($1, $2, $3, $4, $5, 'text/plain', 5)",
        )
        .bind(id)
        .bind(uploader)
        .bind(channel)
        .bind(name)
        .bind(format!("e8-key-{}", id.simple()))
        .execute(&app.db_pool)
        .await
        .expect("insert file");
        id
    }

    let same_channel_file = insert_file(&app, member.id, channel_a, "same.txt").await;
    let other_channel_file = insert_file(&app, member.id, channel_b, "other.txt").await;
    let create = |channel: Uuid, file_id: String| {
        let client = app.api_client.clone();
        let address = app.address.clone();
        let token = token.clone();
        async move {
            client
                .post(format!("{}/api/v4/channels/{}/bookmarks", address, channel))
                .header("Authorization", format!("Bearer {token}"))
                .json(&json!({
                    "channel_id": encode_mm_id(channel),
                    "type": "file",
                    "display_name": "File bookmark",
                    "link_url": format!("https://example.com/{}", Uuid::new_v4()),
                    "file_id": file_id,
                }))
                .send()
                .await
                .expect("create bookmark")
        }
    };

    let missing = create(channel_a, encode_mm_id(Uuid::new_v4())).await;
    assert_eq!(StatusCode::NOT_FOUND, missing.status());
    let cross_channel = create(channel_a, encode_mm_id(other_channel_file)).await;
    assert_eq!(StatusCode::NOT_FOUND, cross_channel.status());
    let valid = create(channel_a, encode_mm_id(same_channel_file)).await;
    assert_eq!(StatusCode::OK, valid.status());
    let body: Value = valid.json().await.expect("bookmark JSON");
    assert_eq!(body["file_id"], encode_mm_id(same_channel_file));
    assert_eq!(body["type"], "file");
}

#[tokio::test]
async fn legacy_admin_jwt_is_rejected_for_privileged_routes_while_enforcement_off() {
    let app = spawn_app().await;
    let org = new_org(&app, "E8 Legacy").await;
    let admin = register(&app, Some(org), "e8legacyadmin", "system_admin").await;
    let target = register(&app, Some(org), "e8legacytarget", "member").await;

    let legacy = create_token_with_policy(
        admin.id,
        &admin.email,
        "system_admin",
        Some(org),
        JWT_SECRET,
        None,
        None,
        1,
    )
    .expect("mint legacy admin token");

    // Non-privileged routes still work during the migration window.
    assert_eq!(StatusCode::OK, get_me_status(&app, &legacy).await);

    // v4 privileged role write is denied and leaves the target unchanged.
    let response = put_roles(&app, &legacy, target.id, "system_admin").await;
    assert!(
        matches!(
            response.status(),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
        ),
        "legacy JWT must not perform privileged role changes: {}",
        response.status()
    );
    assert_eq!("member", role_of(&app, target.id).await);

    // v1 admin routes reject legacy JWT with 401.
    let response = app
        .api_client
        .get(format!("{}/api/v1/admin/config", app.address))
        .header("Authorization", format!("Bearer {legacy}"))
        .send()
        .await
        .expect("v1 admin request");
    assert_eq!(StatusCode::UNAUTHORIZED, response.status());

    // A normal session-bound admin token remains accepted.
    let session_token = login(&app, &admin).await;
    let response = put_roles(&app, &session_token, target.id, "system_admin").await;
    assert_eq!(StatusCode::OK, response.status());
}
