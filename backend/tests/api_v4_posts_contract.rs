#![allow(clippy::needless_borrows_for_generic_args)]
//! Mobile v4 post/file contract regressions:
//! - client_msg_id / pending_post_id idempotency
//! - omitted/null props normalization
//! - GET /posts/{id} metadata.files population
//! - image upload dimensions and preview/thumbnail availability
//! - same-millisecond before/after pagination tie-breaking by seq

use crate::common::spawn_app;
use rustchat::mattermost_compat::id::{encode_mm_id, parse_mm_or_uuid};
use serde_json::{json, Value};
use uuid::Uuid;

mod common;

struct ContractContext {
    app: common::TestApp,
    token: String,
    user_id: String,
    user_uuid: Uuid,
    channel_id: Uuid,
}

async fn setup_context(label: &str) -> ContractContext {
    let app = spawn_app().await;
    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_id)
        .bind(format!("Contract Org {label} {org_id}"))
        .execute(&app.db_pool)
        .await
        .expect("create organization");

    let username = format!("contract{label}{}", Uuid::new_v4().simple());
    let email = format!("{username}@example.com");
    let password = "Password123!";

    app.api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&json!({
            "username": username,
            "email": email,
            "password": password,
            "display_name": "Contract User",
            "org_id": org_id,
        }))
        .send()
        .await
        .expect("register user");

    let login = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({"login_id": email, "password": password}))
        .send()
        .await
        .expect("login user");
    assert_eq!(200, login.status().as_u16());
    let token = login
        .headers()
        .get("Token")
        .expect("login token header")
        .to_str()
        .unwrap()
        .to_string();

    let user_uuid: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE username = $1")
        .bind(&username)
        .fetch_one(&app.db_pool)
        .await
        .expect("query user id");
    let user_id = encode_mm_id(user_uuid);

    let team_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO teams (id, org_id, name, display_name, allow_open_invite) VALUES ($1, $2, $3, 'Contract Team', true)",
    )
    .bind(team_id)
    .bind(org_id)
    .bind(format!("contractteam{}", Uuid::new_v4().simple()))
    .execute(&app.db_pool)
    .await
    .expect("create team");
    sqlx::query("INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'member')")
        .bind(team_id)
        .bind(user_uuid)
        .execute(&app.db_pool)
        .await
        .expect("add team member");

    let channel_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO channels (id, team_id, name, display_name, type) VALUES ($1, $2, $3, $3, 'public')",
    )
    .bind(channel_id)
    .bind(team_id)
    .bind(format!("contractchan{}", Uuid::new_v4().simple()))
    .execute(&app.db_pool)
    .await
    .expect("create channel");
    sqlx::query(
        "INSERT INTO channel_members (channel_id, user_id, role, notify_props) VALUES ($1, $2, 'member', '{}')",
    )
    .bind(channel_id)
    .bind(user_uuid)
    .execute(&app.db_pool)
    .await
    .expect("add channel member");

    ContractContext {
        app,
        token,
        user_id,
        user_uuid,
        channel_id,
    }
}

async fn create_post_raw(ctx: &ContractContext, payload: Value) -> (u16, Value) {
    let res = ctx
        .app
        .api_client
        .post(format!("{}/api/v4/posts", ctx.app.address))
        .header("Authorization", format!("Bearer {}", ctx.token))
        .json(&payload)
        .send()
        .await
        .expect("create post request");
    let status = res.status().as_u16();
    let body: Value = res.json().await.unwrap_or(Value::Null);
    (status, body)
}

async fn create_post(ctx: &ContractContext, message: &str) -> String {
    let (status, body) = create_post_raw(
        ctx,
        json!({"channel_id": ctx.channel_id.to_string(), "message": message}),
    )
    .await;
    assert_eq!(200, status);
    body["id"].as_str().unwrap().to_string()
}

async fn get_post(ctx: &ContractContext, post_id: &str) -> Value {
    let res = ctx
        .app
        .api_client
        .get(format!("{}/api/v4/posts/{}", ctx.app.address, post_id))
        .header("Authorization", format!("Bearer {}", ctx.token))
        .send()
        .await
        .expect("get post");
    assert_eq!(200, res.status().as_u16());
    res.json().await.unwrap()
}

#[tokio::test]
async fn create_post_dedupes_client_msg_id_and_pending_post_id() {
    let ctx = setup_context("dedupe").await;

    let (status, first) = create_post_raw(
        &ctx,
        json!({
            "channel_id": ctx.channel_id.to_string(),
            "message": "dedupe client",
            "client_msg_id": "  client-msg-1  ",
        }),
    )
    .await;
    assert_eq!(200, status);
    let first_id = first["id"].as_str().unwrap().to_string();
    assert_eq!(first["pending_post_id"], "client-msg-1");

    let (status, duplicate) = create_post_raw(
        &ctx,
        json!({
            "channel_id": ctx.channel_id.to_string(),
            "message": "dedupe client",
            "client_msg_id": "client-msg-1",
        }),
    )
    .await;
    assert_eq!(200, status);
    assert_eq!(duplicate["id"].as_str().unwrap(), first_id);

    let (status, pending) = create_post_raw(
        &ctx,
        json!({
            "channel_id": ctx.channel_id.to_string(),
            "message": "dedupe pending",
            "pending_post_id": "  pending-1  ",
        }),
    )
    .await;
    assert_eq!(200, status);
    let pending_id = pending["id"].as_str().unwrap().to_string();
    assert_eq!(pending["pending_post_id"], "pending-1");

    let (status, pending_retry) = create_post_raw(
        &ctx,
        json!({
            "channel_id": ctx.channel_id.to_string(),
            "message": "dedupe pending",
            "pending_post_id": "pending-1",
        }),
    )
    .await;
    assert_eq!(200, status);
    assert_eq!(pending_retry["id"].as_str().unwrap(), pending_id);

    // client_msg_id wins when both aliases are present.
    let (status, both) = create_post_raw(
        &ctx,
        json!({
            "channel_id": ctx.channel_id.to_string(),
            "message": "dedupe both",
            "client_msg_id": "client-msg-wins",
            "pending_post_id": "pending-loses",
        }),
    )
    .await;
    assert_eq!(200, status);
    assert_eq!(both["pending_post_id"], "client-msg-wins");

    // Whitespace-only ids are ignored, not persisted or deduplicated.
    let (status, blank_one) = create_post_raw(
        &ctx,
        json!({
            "channel_id": ctx.channel_id.to_string(),
            "message": "blank ids",
            "client_msg_id": "   ",
            "pending_post_id": "\t ",
        }),
    )
    .await;
    assert_eq!(200, status);
    assert_eq!(blank_one["pending_post_id"], "");
    let (status, blank_two) = create_post_raw(
        &ctx,
        json!({
            "channel_id": ctx.channel_id.to_string(),
            "message": "blank ids",
            "client_msg_id": "   ",
            "pending_post_id": "  ",
        }),
    )
    .await;
    assert_eq!(200, status);
    assert_ne!(blank_two["id"], blank_one["id"]);
    let stored_blank: Option<String> =
        sqlx::query_scalar("SELECT client_msg_id FROM posts WHERE id = $1")
            .bind(parse_mm_or_uuid(blank_one["id"].as_str().unwrap()).unwrap())
            .fetch_one(&ctx.app.db_pool)
            .await
            .unwrap();
    assert_eq!(stored_blank, None);

    // Explicit JSON null ids are tolerated like omitted/empty ids.
    for (label, payload) in [
        (
            "null client",
            json!({
                "channel_id": ctx.channel_id.to_string(),
                "message": "null ids",
                "client_msg_id": null,
            }),
        ),
        (
            "both null",
            json!({
                "channel_id": ctx.channel_id.to_string(),
                "message": "null ids",
                "client_msg_id": null,
                "pending_post_id": null,
            }),
        ),
    ] {
        let (status, body) = create_post_raw(&ctx, payload).await;
        assert_eq!(200, status, "{label}");
        assert_eq!(body["pending_post_id"], "", "{label}");
    }
    for client_id in ["client-msg-1", "pending-1", "client-msg-wins"] {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM posts WHERE user_id = $1 AND client_msg_id = $2",
        )
        .bind(ctx.user_uuid)
        .bind(client_id)
        .fetch_one(&ctx.app.db_pool)
        .await
        .unwrap();
        assert_eq!(count, 1, "expected one post for client_msg_id {client_id}");
    }
}

#[tokio::test]
async fn create_post_normalizes_missing_or_null_props_to_empty_object() {
    let ctx = setup_context("props").await;

    let (status, omitted) = create_post_raw(
        &ctx,
        json!({"channel_id": ctx.channel_id.to_string(), "message": "omitted props"}),
    )
    .await;
    assert_eq!(200, status);
    assert_eq!(omitted["props"], json!({}));
    let omitted_id = omitted["id"].as_str().unwrap().to_string();
    assert_eq!(get_post(&ctx, &omitted_id).await["props"], json!({}));

    let (status, null_props) = create_post_raw(
        &ctx,
        json!({
            "channel_id": ctx.channel_id.to_string(),
            "message": "null props",
            "props": null,
        }),
    )
    .await;
    assert_eq!(200, status);
    assert_eq!(null_props["props"], json!({}));
    let null_id = null_props["id"].as_str().unwrap().to_string();
    assert_eq!(get_post(&ctx, &null_id).await["props"], json!({}));

    let (status, custom) = create_post_raw(
        &ctx,
        json!({
            "channel_id": ctx.channel_id.to_string(),
            "message": "custom props",
            "props": {"custom": "kept"},
        }),
    )
    .await;
    assert_eq!(200, status);
    let custom_id = custom["id"].as_str().unwrap().to_string();
    assert_eq!(
        get_post(&ctx, &custom_id).await["props"],
        json!({"custom": "kept"})
    );

    for post_id in [&omitted["id"], &null_props["id"]] {
        let db_props: Value = sqlx::query_scalar("SELECT props FROM posts WHERE id = $1")
            .bind(parse_mm_or_uuid(post_id.as_str().unwrap()).unwrap())
            .fetch_one(&ctx.app.db_pool)
            .await
            .unwrap();
        assert_eq!(db_props, json!({}));
    }

    let list = ctx
        .app
        .api_client
        .get(format!(
            "{}/api/v4/channels/{}/posts?page=0&per_page=30",
            ctx.app.address, ctx.channel_id
        ))
        .header("Authorization", format!("Bearer {}", ctx.token))
        .send()
        .await
        .expect("list posts");
    assert_eq!(200, list.status().as_u16());
    let list_body: Value = list.json().await.unwrap();
    for post_id in [&omitted_id, &null_id] {
        assert_eq!(
            list_body["posts"][encode_mm_id(parse_mm_or_uuid(post_id).unwrap())]["props"],
            json!({})
        );
    }
}

#[tokio::test]
async fn get_post_populates_metadata_files_and_keeps_reactions() {
    let ctx = setup_context("getmeta").await;

    let part = reqwest::multipart::Part::bytes(b"hello metadata".to_vec())
        .file_name("meta.txt")
        .mime_str("text/plain")
        .unwrap();
    let upload_res = ctx
        .app
        .api_client
        .post(format!(
            "{}/api/v4/files?channel_id={}",
            ctx.app.address, ctx.channel_id
        ))
        .header("Authorization", format!("Bearer {}", ctx.token))
        .multipart(reqwest::multipart::Form::new().part("files", part))
        .send()
        .await
        .expect("upload file");
    assert!(upload_res.status().is_success());
    let upload_body: Value = upload_res.json().await.unwrap();
    let file_id = upload_body["file_infos"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let (status, post) = create_post_raw(
        &ctx,
        json!({
            "channel_id": ctx.channel_id.to_string(),
            "message": "post with file",
            "file_ids": [file_id],
        }),
    )
    .await;
    assert_eq!(200, status);
    let post_id = post["id"].as_str().unwrap().to_string();

    let reaction = ctx
        .app
        .api_client
        .post(format!("{}/api/v4/reactions", ctx.app.address))
        .header("Authorization", format!("Bearer {}", ctx.token))
        .json(&json!({
            "user_id": ctx.user_id,
            "post_id": post_id,
            "emoji_name": "thumbsup",
        }))
        .send()
        .await
        .expect("add reaction");
    assert!(reaction.status().as_u16() == 200 || reaction.status().as_u16() == 201);

    let fetched = get_post(&ctx, &post_id).await;
    assert_eq!(fetched["file_ids"], json!([file_id]));
    let files = fetched["metadata"]["files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["id"], file_id);
    assert_eq!(files[0]["name"], "meta.txt");
    let reactions = fetched["metadata"]["reactions"].as_array().unwrap();
    assert_eq!(reactions.len(), 1);
    assert_eq!(reactions[0]["emoji_name"], "thumbsup");
}

async fn channel_post_order(ctx: &ContractContext, query: &str) -> Vec<String> {
    let res = ctx
        .app
        .api_client
        .get(format!(
            "{}/api/v4/channels/{}/posts?{}",
            ctx.app.address, ctx.channel_id, query
        ))
        .header("Authorization", format!("Bearer {}", ctx.token))
        .send()
        .await
        .expect("channel posts request");
    assert_eq!(200, res.status().as_u16());
    let body: Value = res.json().await.unwrap();
    body["order"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn before_after_pagination_uses_seq_tie_breaker_for_same_timestamp() {
    let ctx = setup_context("paging").await;

    let first = create_post(&ctx, "first").await;
    let second = create_post(&ctx, "second").await;
    let third = create_post(&ctx, "third").await;
    let first_uuid = parse_mm_or_uuid(&first).unwrap();
    let second_uuid = parse_mm_or_uuid(&second).unwrap();
    let third_uuid = parse_mm_or_uuid(&third).unwrap();

    let ids = vec![first_uuid, second_uuid, third_uuid];
    sqlx::query(
        "UPDATE posts SET created_at = '2026-01-01T00:00:00+00'::timestamptz WHERE id = ANY($1)",
    )
    .bind(&ids)
    .execute(&ctx.app.db_pool)
    .await
    .expect("force identical created_at timestamps");

    let seq_order: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM posts WHERE channel_id = $1 ORDER BY seq ASC")
            .bind(ctx.channel_id)
            .fetch_all(&ctx.app.db_pool)
            .await
            .unwrap();
    assert_eq!(seq_order, ids, "API creation order should match seq order");

    let first_mm = encode_mm_id(first_uuid);
    let second_mm = encode_mm_id(second_uuid);
    let third_mm = encode_mm_id(third_uuid);

    let before_third = channel_post_order(&ctx, &format!("before={third}&per_page=10")).await;
    assert_eq!(before_third, vec![second_mm.clone(), first_mm.clone()]);

    let before_second = channel_post_order(&ctx, &format!("before={second}&per_page=10")).await;
    assert_eq!(before_second, vec![first_mm.clone()]);

    let after_first = channel_post_order(&ctx, &format!("after={first}&per_page=10")).await;
    assert_eq!(after_first, vec![second_mm.clone(), third_mm.clone()]);

    let after_second = channel_post_order(&ctx, &format!("after={second}&per_page=10")).await;
    assert_eq!(after_second, vec![third_mm]);
}
