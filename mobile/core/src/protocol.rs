//! Issue #575 bounded v4 protocol DTOs (`Channel`, `Post`, `PostPage`) with canonical IDs and resource caps.
//! Pure Rust + serde/serde_json, zero new deps; pin backend `v0.6.2` `9c818eb9621c9eff9f95ab01d9aaf511d9c4fecc`.
use crate::{normalize_mm_id, CoreError as E};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
macro_rules! mv {
    ($t:ident, $r:ident; $($f:ident)+) => { Ok($t { $( $f: $r.$f ),+ }) };
}
fn ensure(ok: bool, e: E) -> Result<(), E> {
    ok.then_some(()).ok_or(e)
}
fn norm_opt(s: &str) -> Result<String, E> {
    if s.is_empty() {
        Ok(String::new())
    } else {
        normalize_mm_id(s)
    }
}
fn parse_capped<T: serde::de::DeserializeOwned>(bytes: &[u8], max: usize) -> Result<T, E> {
    let actual = bytes.len();
    ensure(actual != 0, E::EmptyInput)?;
    ensure(actual <= max, E::InputTooLarge { actual, max })?;
    serde_json::from_slice(bytes).map_err(|_| E::InvalidJson)
}
#[derive(Deserialize)]
#[rustfmt::skip]
struct RawChannel {
    id: String, team_id: String, #[serde(rename = "type")] channel_type: String,
    display_name: String, name: String, header: String, purpose: String, last_post_at: i64,
}
#[derive(Deserialize)]
#[rustfmt::skip]
struct RawPost {
    id: String, channel_id: String, user_id: String, root_id: String, message: String,
    #[serde(rename = "type")] post_type: String,
    create_at: i64, update_at: i64, delete_at: i64, is_pinned: bool,
    #[serde(default)] file_ids: Vec<String>,
}
#[derive(Deserialize)]
#[rustfmt::skip]
struct RawPostPage { order: Vec<String>, posts: BTreeMap<String, RawPost> }
/// `from_json` validates/canonicalizes with a 2 MiB bound (`header`/`purpose` unbounded `TEXT`); `team_id` is `""` for D/G.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Channel {
    pub id: String,
    pub team_id: String,
    pub channel_type: String,
    pub display_name: String,
    pub name: String,
    pub header: String,
    pub purpose: String,
    pub last_post_at: i64,
}
impl Channel {
    pub fn from_json(bytes: &[u8]) -> Result<Self, E> {
        Self::try_from(parse_capped::<RawChannel>(bytes, Post::MAX_POST_BYTES)?)
    }
}
impl TryFrom<RawChannel> for Channel {
    type Error = E;
    fn try_from(mut r: RawChannel) -> Result<Self, E> {
        r.id = normalize_mm_id(&r.id)?;
        r.team_id = norm_opt(&r.team_id)?;
        let has_team = !r.team_id.is_empty();
        let ok = match r.channel_type.as_str() {
            "D" | "G" => !has_team,
            "O" | "P" => has_team,
            _ => false,
        };
        ensure(ok, E::InvalidInput)?;
        mv!(Self, r; id team_id channel_type display_name name header purpose last_post_at)
    }
}
/// `from_json` builds validated instances; `root_id` is `""` for roots, `message`/`type` byte-bounded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Post {
    pub id: String,
    pub channel_id: String,
    pub user_id: String,
    pub root_id: String,
    pub message: String,
    pub post_type: String,
    pub create_at: i64,
    pub update_at: i64,
    pub delete_at: i64,
    pub is_pinned: bool,
    pub file_ids: Vec<String>,
}
impl Post {
    /// 2 MiB single-post cap covering `props`/`edit_history` (exceeds 64 KiB `MAX_JSON_BYTES`).
    pub const MAX_POST_BYTES: usize = 2 * 1024 * 1024;
    pub fn from_json(bytes: &[u8]) -> Result<Self, E> {
        Self::try_from(parse_capped::<RawPost>(bytes, Self::MAX_POST_BYTES)?)
    }
}
impl TryFrom<RawPost> for Post {
    type Error = E;
    fn try_from(mut r: RawPost) -> Result<Self, E> {
        r.id = normalize_mm_id(&r.id)?;
        r.channel_id = normalize_mm_id(&r.channel_id)?;
        r.user_id = normalize_mm_id(&r.user_id)?;
        r.root_id = norm_opt(&r.root_id)?;
        ensure(
            r.file_ids.len() <= 100,
            E::InputTooLarge {
                actual: r.file_ids.len(),
                max: 100,
            },
        )?;
        for f in &mut r.file_ids {
            *f = normalize_mm_id(f)?;
        }
        mv!(Self, r; id channel_id user_id root_id message post_type create_at update_at delete_at is_pinned file_ids)
    }
}
/// `from_json` builds validated pages; cursors are `order.first()`/`order.last()` (next/prev ids omitted).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostPage {
    pub order: Vec<String>,
    pub posts: BTreeMap<String, Post>,
}
impl PostPage {
    /// Fail-closed 4 MiB cap: oversized valid pages intentionally return `InputTooLarge`; fetch defaults to conservative `per_page` (e.g. 60) and shrinks `per_page` on `InputTooLarge`.
    pub const MAX_PAGE_BYTES: usize = 4 * 1024 * 1024;
    /// Fail-closed 1,000-item ceiling (also bounds unbounded flagged responses -> `InputTooLarge`; shrink `per_page` on caps).
    pub const MAX_PAGE_ITEMS: usize = 1_000;
    pub fn from_json(bytes: &[u8]) -> Result<Self, E> {
        let w: RawPostPage = parse_capped(bytes, Self::MAX_PAGE_BYTES)?;
        let (actual, max) = (w.order.len().max(w.posts.len()), Self::MAX_PAGE_ITEMS);
        ensure(actual <= max, E::InputTooLarge { actual, max })?;
        let mut posts = BTreeMap::new();
        for (k, p) in w.posts {
            let p = Post::try_from(p)?;
            let k = normalize_mm_id(&k)?;
            ensure(k == p.id, E::InvalidId)?;
            ensure(posts.insert(k, p).is_none(), E::InvalidId)?;
        }
        let (mut seen, mut order) = (BTreeSet::<String>::new(), Vec::with_capacity(w.order.len()));
        for id in w.order {
            let id = normalize_mm_id(&id)?;
            let ok = seen.insert(id.clone()) && posts.contains_key(&id);
            ensure(ok, E::InvalidInput)?;
            order.push(id);
        }
        Ok(Self { order, posts })
    }
}
