//! E2-T5a admin surfaces: cross-user token listing and search.
//!
//! Both routes require `system:manage`, accept zero-based `page`/`per_page`
//! (default 60, max 200), and order by `created_at desc, id` so pages are
//! disjoint and stable.

use rustchat::mattermost_compat::id::parse_mm_or_uuid;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::common::{spawn_app, TestApp};

mod common;

struct TestUser {
    id: Uuid,
    email: String,
    password: String,
}

async fn create_user(app: &TestApp, prefix: &str) -> TestUser {
    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_id)
        .bind(format!("Admin Token Org {org_id}"))
        .execute(&app.db_pool)
        .await
        .expect("create organization");

    let username = format!("{prefix}{}", Uuid::new_v4().simple());
    let email = format!("{username}@example.com");
    let password = format!("Pass-{}!", Uuid::new_v4().simple());

    let response = app
        .api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&json!({
            "username": username,
            "email": email,
            "password": password,
            "display_name": "Token Admin User",
            "org_id": org_id,
        }))
        .send()
        .await
        .expect("register user");
    assert_eq!(200, response.status().as_u16());

    let id: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(&email)
        .fetch_one(&app.db_pool)
        .await
        .expect("read registered user");

    TestUser {
        id,
        email,
        password,
    }
}

async fn login(app: &TestApp, user: &TestUser) -> String {
    let response = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({"login_id": user.email, "password": user.password}))
        .send()
        .await
        .expect("v4 login");
    assert_eq!(200, response.status().as_u16());
    response
        .headers()
        .get("Token")
        .expect("login returns a Token header")
        .to_str()
        .expect("token header is valid ASCII")
        .to_string()
}

async fn set_system_admin(app: &TestApp, user_id: Uuid) {
    sqlx::query("UPDATE users SET role = 'system_admin' WHERE id = $1")
        .bind(user_id)
        .execute(&app.db_pool)
        .await
        .expect("update role");
}

async fn create_token(app: &TestApp, access: &str, subject: Uuid, description: &str) -> String {
    let response = app
        .api_client
        .post(format!("{}/api/v4/users/{}/tokens", app.address, subject))
        .header("Authorization", format!("Bearer {access}"))
        .json(&json!({"description": description}))
        .send()
        .await
        .expect("create token");
    assert_eq!(200, response.status().as_u16());
    let body: Value = response.json().await.expect("create token JSON");
    body["id"].as_str().expect("token id").to_string()
}

async fn get_tokens_page(
    app: &TestApp,
    access: &str,
    page: i64,
    per_page: i64,
) -> (u16, Vec<String>) {
    let response = app
        .api_client
        .get(format!(
            "{}/api/v4/users/tokens?page={page}&per_page={per_page}",
            app.address
        ))
        .header("Authorization", format!("Bearer {access}"))
        .send()
        .await
        .expect("admin token list");
    let status = response.status().as_u16();
    let body: Value = response.json().await.unwrap_or(Value::Null);
    let ids = body
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item["id"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    (status, ids)
}

async fn search_tokens(app: &TestApp, access: &str, body: Value) -> (u16, Value) {
    let response = app
        .api_client
        .post(format!("{}/api/v4/users/tokens/search", app.address))
        .header("Authorization", format!("Bearer {access}"))
        .json(&body)
        .send()
        .await
        .expect("admin token search");
    let status = response.status().as_u16();
    let body = response.json().await.unwrap_or(Value::Null);
    (status, body)
}

fn ids(body: &Value) -> Vec<String> {
    body.as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item["id"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

async fn bulk_tokens(app: &TestApp, user_id: Uuid, count: i32, description: &str) {
    sqlx::query(
        "INSERT INTO user_tokens (user_id, token_hash, token_prefix, description, created_at)
         SELECT $1,
                md5(g::text || random()::text) || md5(random()::text),
                'rct_bulk',
                $3 || g,
                NOW() - (g || ' seconds')::interval
         FROM generate_series(1, $2) g",
    )
    .bind(user_id)
    .bind(count)
    .bind(description)
    .execute(&app.db_pool)
    .await
    .expect("insert bulk tokens");
}

#[tokio::test]
async fn non_admin_cannot_list_or_search_all_tokens() {
    let app = spawn_app().await;
    let user = create_user(&app, "plainlist").await;
    let access = login(&app, &user).await;
    create_token(&app, &access, user.id, "Mine").await;

    let (status, _) = get_tokens_page(&app, &access, 0, 60).await;
    assert_eq!(status, 403, "global listing requires SYSTEM_MANAGE");
    let (status, _) = search_tokens(&app, &access, json!({"term": "mine"})).await;
    assert_eq!(status, 403, "token search requires SYSTEM_MANAGE");
}

#[tokio::test]
async fn admin_listing_paginates_across_users_and_bounds_per_page() {
    let app = spawn_app().await;
    let first = create_user(&app, "pagea").await;
    let second = create_user(&app, "pageb").await;
    let admin = create_user(&app, "pageadmin").await;
    set_system_admin(&app, admin.id).await;

    let first_access = login(&app, &first).await;
    let second_access = login(&app, &second).await;
    let admin_access = login(&app, &admin).await;

    let a = create_token(&app, &first_access, first.id, "Page A").await;
    let b = create_token(&app, &second_access, second.id, "Page B").await;

    let (status, page0) = get_tokens_page(&app, &admin_access, 0, 1).await;
    assert_eq!(status, 200);
    assert_eq!(page0.len(), 1);
    let (status, page1) = get_tokens_page(&app, &admin_access, 1, 1).await;
    assert_eq!(status, 200);
    assert_eq!(page1.len(), 1);
    assert_ne!(page0[0], page1[0], "pages must be disjoint");
    let mut seen = vec![page0[0].clone(), page1[0].clone()];
    seen.sort();
    let mut expected = vec![a, b];
    expected.sort();
    assert_eq!(seen, expected, "listing must span every user");

    let (status, trailing) = get_tokens_page(&app, &admin_access, 2, 1).await;
    assert_eq!(status, 200);
    assert!(trailing.is_empty(), "a trailing page is empty");

    // 2 tokens above plus 203 bulk rows = 205; per_page is clamped to 200.
    bulk_tokens(&app, first.id, 203, "bulk-list-").await;
    let (status, bounded) = get_tokens_page(&app, &admin_access, 0, 500).await;
    assert_eq!(status, 200);
    assert_eq!(bounded.len(), 200, "per_page must be capped at 200");
}

#[tokio::test]
async fn admin_search_paginates_and_rejects_empty_term() {
    let app = spawn_app().await;
    let first = create_user(&app, "searcha").await;
    let second = create_user(&app, "searchb").await;
    let admin = create_user(&app, "searchadmin").await;
    set_system_admin(&app, admin.id).await;

    let first_access = login(&app, &first).await;
    let second_access = login(&app, &second).await;
    let admin_access = login(&app, &admin).await;

    let a = create_token(&app, &first_access, first.id, "Alpha one").await;
    let b = create_token(&app, &second_access, second.id, "alpha two").await;
    create_token(&app, &first_access, first.id, "Beta only").await;

    let (status, page0) = search_tokens(
        &app,
        &admin_access,
        json!({"term": "alpha", "page": 0, "per_page": 1}),
    )
    .await;
    assert_eq!(status, 200);
    let page0_ids = ids(&page0);
    assert_eq!(page0_ids.len(), 1);

    let (status, page1) = search_tokens(
        &app,
        &admin_access,
        json!({"term": "alpha", "page": 1, "per_page": 1}),
    )
    .await;
    assert_eq!(status, 200);
    let page1_ids = ids(&page1);
    assert_eq!(page1_ids.len(), 1);
    assert_ne!(page0_ids[0], page1_ids[0], "search pages must be disjoint");
    let mut seen = vec![page0_ids[0].clone(), page1_ids[0].clone()];
    seen.sort();
    let mut expected = vec![a, b];
    expected.sort();
    assert_eq!(seen, expected, "search must span every user");

    let (status, trailing) = search_tokens(
        &app,
        &admin_access,
        json!({"term": "alpha", "page": 2, "per_page": 1}),
    )
    .await;
    assert_eq!(status, 200);
    assert!(ids(&trailing).is_empty(), "a trailing search page is empty");

    for term in ["", "   "] {
        let (status, _) = search_tokens(&app, &admin_access, json!({"term": term})).await;
        assert_eq!(status, 400, "an empty term is rejected");
    }

    // 205 matching rows; per_page is clamped to 200.
    bulk_tokens(&app, second.id, 205, "bulk-search-").await;
    let (status, bounded) = search_tokens(
        &app,
        &admin_access,
        json!({"term": "bulk-search-", "page": 0, "per_page": 500}),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(
        ids(&bounded).len(),
        200,
        "search per_page must be capped at 200"
    );
}

#[tokio::test]
async fn admin_search_matches_description_case_insensitively() {
    let app = spawn_app().await;
    let owner = create_user(&app, "searchcase").await;
    let admin = create_user(&app, "searchcaseadmin").await;
    set_system_admin(&app, admin.id).await;
    let owner_access = login(&app, &owner).await;
    let admin_access = login(&app, &admin).await;

    let id = create_token(&app, &owner_access, owner.id, "CI Deployment").await;
    let (status, body) = search_tokens(&app, &admin_access, json!({"term": "deployment"})).await;
    assert_eq!(status, 200);
    let found = ids(&body);
    assert_eq!(found.len(), 1);
    assert_eq!(
        parse_mm_or_uuid(&found[0]).expect("mm id"),
        parse_mm_or_uuid(&id).expect("mm id")
    );
}
