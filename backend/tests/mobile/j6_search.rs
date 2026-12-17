//! J6 search: team-scoped and global post search, pagination, message matching,
//! LIKE wildcard escaping, and team/channel membership scoping.

use std::time::Duration;

use reqwest::StatusCode;
use rustchat::mattermost_compat::id::encode_mm_id;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::harness::{
    add_channel_member, assert_no_extra_top_level_keys, assert_shape, create_channel, create_post,
    create_team, fixture,
};
use crate::support::{post_json, setup_journey, Journey};

const GLOBAL_SEARCH: &str = "/api/v4/posts/search";

fn team_search_path(team_mm: &str) -> String {
    format!("/api/v4/teams/{team_mm}/posts/search")
}

fn assert_search_shape(body: &Value, context: &str) {
    let shape = fixture("search.json", "search_response");
    assert_shape(&shape, body, context);
    assert_no_extra_top_level_keys(&shape, body, context);
    let order = body["order"].as_array().expect("order array");
    let posts = body["posts"].as_object().expect("posts map");
    let matches = body["matches"].as_object().expect("matches map");
    assert_eq!(posts.len(), order.len(), "{context}: posts/order mismatch");
    assert_eq!(
        matches.len(),
        order.len(),
        "{context}: matches/order mismatch"
    );
    assert_eq!(body["next_post_id"], "");
    assert_eq!(body["prev_post_id"], "");
    let post_fixture = fixture("posts.json", "post_response");
    for id in order {
        let id = id.as_str().expect("order id string");
        let post = posts.get(id).expect("post for order id");
        assert_shape(&post_fixture, post, &format!("{context}.posts[{id}]"));
        assert_eq!(post["id"], id);
        let terms = matches
            .get(id)
            .and_then(Value::as_array)
            .expect("match terms");
        assert!(terms.is_empty(), "{context}: matches[{id}] list");
    }
    assert!(posts.keys().all(|id| order.iter().any(|v| v == id)));
    assert!(matches.keys().all(|id| order.iter().any(|v| v == id)));
}

fn order_ids(body: &Value) -> Vec<String> {
    body["order"]
        .as_array()
        .expect("search order array")
        .iter()
        .map(|id| id.as_str().expect("search order id").to_string())
        .collect()
}

fn assert_descending(body: &Value, context: &str) {
    let posts = body["posts"].as_object().expect("search posts map");
    let times: Vec<i64> = order_ids(body)
        .iter()
        .map(|id| posts[id]["create_at"].as_i64().expect("create_at"))
        .collect();
    assert!(
        times.windows(2).all(|pair| pair[0] >= pair[1]),
        "{context}: results must be newest first: {times:?}"
    );
}

async fn expect_search(
    journey: &Journey,
    token: &str,
    path: &str,
    terms: &str,
    page: i64,
    per_page: i64,
    context: &str,
) -> Value {
    let request = json!({"terms": terms, "page": page, "per_page": per_page});
    let (status, body) = post_json(&journey.app, token, path, &request).await;
    assert_eq!(StatusCode::OK, status, "{context}: {body}");
    assert_search_shape(&body, context);
    body
}

fn assert_forbidden_not_on_team(body: &Value, context: &str) {
    let shape = fixture("search.json", "not_on_team_error");
    assert_shape(&shape, body, context);
    assert_eq!(body["error"]["code"], "FORBIDDEN");
    let message = body["error"]["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("Not a member of this team"),
        "{context}: expected NotOnTeam message: {body}"
    );
}

async fn create_journey_post(
    journey: &Journey,
    token: &str,
    channel: &crate::harness::ChannelRef,
    message: String,
) -> String {
    let post = create_post(&journey.app, token, channel, &message).await;
    post["id"].as_str().expect("created post id").to_string()
}

#[tokio::test]
async fn j6_team_search_paginates_and_scopes_messages() {
    let journey = setup_journey("J6 Team Search").await;
    let token = format!("j6team-{}", Uuid::new_v4().simple());
    let second_channel = create_channel(
        &journey.app,
        &journey.token_a,
        journey.team_id,
        &format!("j6search{}", &Uuid::new_v4().simple().to_string()[..8]),
        "J6 Search Channel",
        "O",
    )
    .await;
    add_channel_member(
        &journey.app,
        &journey.token_a,
        &second_channel,
        &journey.user_b,
    )
    .await;

    let mut expected_team = Vec::new();
    let channels = [
        &journey.channel,
        &second_channel,
        &journey.channel,
        &second_channel,
        &journey.channel,
    ];
    for (index, channel) in channels.into_iter().enumerate() {
        let author = if index % 2 == 0 {
            &journey.token_a
        } else {
            &journey.token_b
        };
        let message = format!("{token} message {index}");
        expected_team.push(create_journey_post(&journey, author, channel, message).await);
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let newest_first: Vec<String> = expected_team.iter().rev().cloned().collect();
    let non_matching_id = create_journey_post(
        &journey,
        &journey.token_a,
        &journey.channel,
        format!("j6 unrelated {}", Uuid::new_v4().simple()),
    )
    .await;

    // A second team's matching post is excluded from the team-scoped search.
    let other_team = create_team(&journey.app, journey.org_id, &journey.user_a).await;
    let other_channel = create_channel(
        &journey.app,
        &journey.token_a,
        other_team,
        &format!("j6other{}", &Uuid::new_v4().simple().to_string()[..8]),
        "J6 Other Team",
        "O",
    )
    .await;
    let other_team_id = create_journey_post(
        &journey,
        &journey.token_a,
        &other_channel,
        format!("{token} other team message"),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(15)).await;

    let team_path = team_search_path(&journey.team_mm);
    let pages = [
        (0i64, newest_first[0..2].to_vec()),
        (1i64, newest_first[2..4].to_vec()),
        (2i64, newest_first[4..5].to_vec()),
        (3i64, Vec::new()),
    ];
    let mut seen = Vec::new();
    for (page, expected_ids) in pages {
        let context = format!("team search page {page}");
        let body = expect_search(
            &journey,
            &journey.token_a,
            &team_path,
            &token,
            page,
            2,
            &context,
        )
        .await;
        let ids = order_ids(&body);
        assert_eq!(ids, expected_ids, "{context}: ordered page contents");
        assert_descending(&body, &context);
        for id in &ids {
            assert!(!seen.contains(id), "{context}: duplicate id {id}");
            assert_ne!(id, &non_matching_id, "{context}: non-matching message");
            assert_ne!(id, &other_team_id, "{context}: other-team message");
            let message = body["posts"][id]["message"].as_str().unwrap_or_default();
            assert!(
                message.contains(&token),
                "{context}: unexpected message: {message}"
            );
        }
        seen.extend(ids);
    }
    seen.sort();
    let mut expected_sorted = expected_team.clone();
    expected_sorted.sort();
    assert_eq!(seen, expected_sorted, "pages cover every team match once");

    // Global search spans all teams the user belongs to but still excludes the
    // non-matching message; the team search never included the other team.
    let global = expect_search(
        &journey,
        &journey.token_a,
        GLOBAL_SEARCH,
        &token,
        0,
        50,
        "global search",
    )
    .await;
    let global_ids = order_ids(&global);
    assert_descending(&global, "global search");
    for id in &expected_team {
        assert!(
            global_ids.contains(id),
            "global search missing team post {id}"
        );
    }
    assert!(
        global_ids.contains(&other_team_id),
        "global search includes other team"
    );
    assert!(
        !global_ids.contains(&non_matching_id),
        "global excludes non-match"
    );
    assert_eq!(global_ids.len(), expected_team.len() + 1);

    // LIKE wildcards in terms are treated literally.
    let wildcard_token = format!("j6wild-{}", Uuid::new_v4().simple());
    let literal_id = create_journey_post(
        &journey,
        &journey.token_a,
        &journey.channel,
        format!("{wildcard_token} 100%_done"),
    )
    .await;
    let decoy_id = create_journey_post(
        &journey,
        &journey.token_a,
        &journey.channel,
        format!("{wildcard_token} 100XBdone"),
    )
    .await;
    let wildcard = expect_search(
        &journey,
        &journey.token_a,
        &team_path,
        &format!("{wildcard_token} 100%_done"),
        0,
        50,
        "wildcard escaped search",
    )
    .await;
    assert_eq!(
        order_ids(&wildcard),
        vec![literal_id],
        "percent/underscore match literally and exclude decoy {decoy_id}"
    );
}

#[tokio::test]
async fn j6_search_membership_isolation_and_channel_scope() {
    let journey = setup_journey("J6 Search Isolation").await;
    let token = format!("j6iso-{}", Uuid::new_v4().simple());

    let public_id = create_journey_post(
        &journey,
        &journey.token_b,
        &journey.channel,
        format!("{token} public channel message"),
    )
    .await;
    let private_channel = create_channel(
        &journey.app,
        &journey.token_a,
        journey.team_id,
        &format!("j6priv{}", &Uuid::new_v4().simple().to_string()[..8]),
        "J6 Private Channel",
        "P",
    )
    .await;
    let private_id = create_journey_post(
        &journey,
        &journey.token_a,
        &private_channel,
        format!("{token} private channel message"),
    )
    .await;

    let other_team = create_team(&journey.app, journey.org_id, &journey.user_a).await;
    let other_team_mm = encode_mm_id(other_team);
    let other_channel = create_channel(
        &journey.app,
        &journey.token_a,
        other_team,
        &format!("j6team2{}", &Uuid::new_v4().simple().to_string()[..8]),
        "J6 Other Team Channel",
        "O",
    )
    .await;
    let other_id = create_journey_post(
        &journey,
        &journey.token_a,
        &other_channel,
        format!("{token} other team message"),
    )
    .await;

    let team_path = team_search_path(&journey.team_mm);
    // A belongs to the public channel, the private channel and the second team.
    let a_team = expect_search(
        &journey,
        &journey.token_a,
        &team_path,
        &token,
        0,
        50,
        "A team search",
    )
    .await;
    let mut a_team_ids = order_ids(&a_team);
    a_team_ids.sort();
    let mut expected_team = vec![public_id.clone(), private_id.clone()];
    expected_team.sort();
    assert_eq!(
        a_team_ids, expected_team,
        "A sees team channels, not other team"
    );

    // Team member B is only in the public channel: private and other-team posts
    // stay invisible in both team-scoped and global search.
    let b_team = expect_search(
        &journey,
        &journey.token_b,
        &team_path,
        &token,
        0,
        50,
        "B team search",
    )
    .await;
    assert_eq!(order_ids(&b_team), vec![public_id.clone()]);
    let b_global = expect_search(
        &journey,
        &journey.token_b,
        GLOBAL_SEARCH,
        &token,
        0,
        50,
        "B global search",
    )
    .await;
    assert_eq!(
        order_ids(&b_global),
        vec![public_id.clone()],
        "B global search hides private-channel and other-team posts"
    );

    let a_global = expect_search(
        &journey,
        &journey.token_a,
        GLOBAL_SEARCH,
        &token,
        0,
        50,
        "A global search",
    )
    .await;
    let mut a_global_ids = order_ids(&a_global);
    a_global_ids.sort();
    let mut expected_global = vec![public_id.clone(), private_id.clone(), other_id.clone()];
    expected_global.sort();
    assert_eq!(a_global_ids, expected_global);
    assert_descending(&a_global, "A global search");

    let other_path = team_search_path(&other_team_mm);
    let a_other_team = expect_search(
        &journey,
        &journey.token_a,
        &other_path,
        &token,
        0,
        50,
        "A other team search",
    )
    .await;
    assert_eq!(order_ids(&a_other_team), vec![other_id]);

    // Non-members of a team get 403 NotOnTeam on team-scoped search.
    let forbidden_request = json!({"terms": &token, "page": 0, "per_page": 50});
    let (status, outsider_team) = post_json(
        &journey.app,
        &journey.token_outsider,
        &team_path,
        &forbidden_request,
    )
    .await;
    assert_eq!(StatusCode::FORBIDDEN, status, "outsider team search");
    assert_forbidden_not_on_team(&outsider_team, "outsider team search");
    let (status, b_other_team) = post_json(
        &journey.app,
        &journey.token_b,
        &other_path,
        &forbidden_request,
    )
    .await;
    assert_eq!(StatusCode::FORBIDDEN, status, "B other team search");
    assert_forbidden_not_on_team(&b_other_team, "B other team search");

    // Outsider global search is allowed but channel membership hides all posts.
    let outsider_global = expect_search(
        &journey,
        &journey.token_outsider,
        GLOBAL_SEARCH,
        &token,
        0,
        50,
        "outsider global search",
    )
    .await;
    assert!(
        order_ids(&outsider_global).is_empty(),
        "outsider sees no posts"
    );
    let empty_shape = fixture("search.json", "empty_search_response");
    assert_shape(&empty_shape, &outsider_global, "empty global search");
}
