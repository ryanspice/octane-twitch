//! Followed channels, follow state check, and follow/unfollow mutations, ported from bolli-twitch:
//! `src/twitch/api/follow.ts`, `src/twitch/api/following.ts`, `src/twitch/views/follow.ts` and
//! `src/twitch/views/account/following.ts`.
//!
//! Note on GQL vs Helix (verified 2026-11-27 with the TV client id `ue6666qo983tsx6so1t0vnawi233wa`):
//! - GQL `user { follows / followedLiveUsers }` returns `service error` for this client id, so the
//!   full followed list uses Helix `/helix/channels/followed` + `/helix/streams/followed` with
//!   cursor pagination (covered by the existing `user:read:follows` scope in `auth.rs`).
//! - GQL `user(login: $login) { id self { follower { followedAt } } }` works for [`is_following`].
//! - Follow/unfollow use bolli's GQL mutations `followUser` / `unfollowUser` (requires
//!   `user_follows_edit`, already present in `auth.rs` `SCOPES`).

use crate::twitch::{enc, LiveStream, Twitch};
use anyhow::{bail, ensure, Context};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

const HELIX: &str = "https://api.twitch.tv/helix";

/// Refresh Following on entry (including Back from playback) or explicit selection.
#[derive(Default)]
pub struct FollowingRefresh {
    visible: bool,
    pending: bool,
    session: u64,
}

impl FollowingRefresh {
    pub fn session(&self) -> u64 {
        self.session
    }

    pub fn request(&mut self, visible: bool, selected: bool) -> Option<u64> {
        let entered = visible && !self.visible;
        self.visible = visible;
        if visible && (entered || selected) && !self.pending {
            self.pending = true;
            Some(self.session)
        } else {
            None
        }
    }

    pub fn finish(&mut self, session: u64) -> bool {
        session == self.session && std::mem::take(&mut self.pending)
    }

    pub fn change_account(&mut self) {
        self.session += 1;
        self.pending = false;
        self.visible = false;
    }
}

/// Bolli `api/follow.ts` mutations & state query.
pub const FOLLOW_CHANNEL_MUTATION: &str = "mutation Follow($id: ID!) { followUser(input: { targetID: $id, disableNotifications: true }) { follow { user { id self { follower { followedAt } } } } } }";
pub const UNFOLLOW_CHANNEL_MUTATION: &str = "mutation Unfollow($id: ID!) { unfollowUser(input: { targetID: $id }) { follow { user { id } } } }";
const FOLLOWS_QUERY: &str = "query FollowState($login: String!) { user(login: $login) { id self { follower { followedAt } } } }";

/// One channel followed by the signed-in account, merged with live stream info when online.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FollowedChannel {
    pub id: String,
    pub login: String,
    pub display_name: String,
    pub followed_at: String,
    pub live: bool,
    pub viewers: u64,
    pub game: String,
    pub title: String,
    pub started_at: Option<String>,
}

/// One page of a paginated Helix list (mirrors bolli `api/types.ts` `Page<T>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub next: Option<String>,
    pub total: Option<u64>,
}

fn current_user_id(tw: &Twitch) -> anyhow::Result<String> {
    let d = tw.gql("query { currentUser { id } }", json!({}), false)?;
    Ok(d["currentUser"]["id"].as_str().context("not signed in (currentUser.id)")?.to_string())
}

fn helix_get(tw: &Twitch, path_and_query: &str) -> anyhow::Result<Value> {
    let token = tw.auth.as_deref().context("not signed in")?;
    let url = format!("{HELIX}{path_and_query}");
    let auth_header = format!("Bearer {token}");
    let r = tw
        .agent()
        .get(&url)
        .set("Client-ID", &tw.cfg.client_id)
        .set("Authorization", &auth_header)
        .call();
    match r {
        Ok(r) => Ok(serde_json::from_str(&r.into_string()?)?),
        Err(ureq::Error::Status(c, r)) => bail!("helix HTTP {c}: {}", r.into_string().unwrap_or_default()),
        Err(e) => Err(e.into()),
    }
}

/// Parses one `/helix/channels/followed` page.
pub fn parse_followed_channels_page(v: &Value) -> anyhow::Result<Page<FollowedChannel>> {
    let arr = v["data"].as_array().context("helix data")?;
    let items = arr
        .iter()
        .filter_map(|c| {
            let id = c["broadcaster_id"].as_str()?.to_string();
            let login = c["broadcaster_login"].as_str()?.to_string();
            let display_name = c["broadcaster_name"].as_str().filter(|s| !s.is_empty()).unwrap_or(&login).to_string();
            Some(FollowedChannel {
                id,
                login,
                display_name,
                followed_at: c["followed_at"].as_str().unwrap_or_default().to_string(),
                live: false,
                viewers: 0,
                game: String::new(),
                title: String::new(),
                started_at: None,
            })
        })
        .collect();
    let next = v["pagination"]["cursor"].as_str().filter(|s| !s.is_empty()).map(str::to_string);
    let total = v["total"].as_u64();
    Ok(Page { items, next, total })
}

/// Parses one `/helix/streams/followed` page.
pub fn parse_followed_streams_page(v: &Value) -> anyhow::Result<Page<(String, LiveStream, Option<String>)>> {
    let arr = v["data"].as_array().context("helix streams data")?;
    let items = arr
        .iter()
        .filter_map(|s| {
            let id = s["user_id"].as_str()?.to_string();
            let login = s["user_login"].as_str()?.to_string();
            let stream = LiveStream {
                login,
                viewers: s["viewer_count"].as_u64().unwrap_or(0),
                game: s["game_name"].as_str().unwrap_or_default().to_string(),
                title: s["title"].as_str().unwrap_or_default().to_string(),
            };
            let started = s["started_at"].as_str().filter(|x| !x.is_empty()).map(str::to_string);
            Some((id, stream, started))
        })
        .collect();
    let next = v["pagination"]["cursor"].as_str().filter(|s| !s.is_empty()).map(str::to_string);
    Ok(Page { items, next, total: None })
}

/// Fetches one page of followed channels from Helix `/helix/channels/followed` (up to 100 per page).
pub fn followed_channels_page(tw: &Twitch, user_id: &str, first: u32, after: Option<&str>) -> anyhow::Result<Page<FollowedChannel>> {
    let mut path = format!("/channels/followed?user_id={}&first={}", enc(user_id), first.clamp(1, 100));
    if let Some(c) = after {
        path.push_str("&after=");
        path.push_str(&enc(c));
    }
    let v = helix_get(tw, &path)?;
    parse_followed_channels_page(&v)
}

/// Fetches one page of live followed streams from Helix `/helix/streams/followed` (up to 100 per page).
pub fn followed_streams_page(
    tw: &Twitch,
    user_id: &str,
    first: u32,
    after: Option<&str>,
) -> anyhow::Result<Page<(String, LiveStream, Option<String>)>> {
    let mut path = format!("/streams/followed?user_id={}&first={}", enc(user_id), first.clamp(1, 100));
    if let Some(c) = after {
        path.push_str("&after=");
        path.push_str(&enc(c));
    }
    let v = helix_get(tw, &path)?;
    parse_followed_streams_page(&v)
}

/// Merges a followed-channels list with the currently live streams, placing live channels first
/// (most viewers first) followed by offline channels in Twitch's follow order.
pub fn merge_followed(mut channels: Vec<FollowedChannel>, live: Vec<(String, LiveStream, Option<String>)>) -> Vec<FollowedChannel> {
    let mut by_id: HashMap<String, (LiveStream, Option<String>)> = HashMap::with_capacity(live.len());
    for (id, s, started) in live {
        by_id.insert(id, (s, started));
    }
    for ch in &mut channels {
        if let Some((s, started)) = by_id.remove(&ch.id) {
            ch.live = true;
            ch.viewers = s.viewers;
            ch.game = s.game;
            ch.title = s.title;
            ch.started_at = started;
        }
    }
    // Live first (viewers desc), then offline preserving Helix's reverse-chronological follow order.
    let (mut on, off): (Vec<_>, Vec<_>) = channels.into_iter().partition(|c| c.live);
    on.sort_by(|a, b| b.viewers.cmp(&a.viewers).then_with(|| a.login.cmp(&b.login)));
    on.extend(off);
    on
}

/// Follow updates can move a channel across page boundaries. Keep its first
/// occurrence and stop at any repeated cursor, including multi-page cycles.
fn collect_pages<T>(
    mut fetch: impl FnMut(Option<&str>) -> anyhow::Result<Page<T>>,
    id: impl Fn(&T) -> &str,
) -> anyhow::Result<Vec<T>> {
    let mut result = Vec::new();
    let mut ids = HashSet::new();
    let mut cursors = HashSet::new();
    let mut cursor = None;
    loop {
        let page = fetch(cursor.as_deref())?;
        result.extend(page.items.into_iter().filter(|item| ids.insert(id(item).to_owned())));
        let Some(next) = page.next.filter(|c| !c.is_empty()) else {
            ensure!(page.total.is_none_or(|total| total <= result.len() as u64), "missing remaining Following pages");
            return Ok(result);
        };
        if !cursors.insert(next.clone()) || cursors.len() >= 50 {
            // A truncated live page would label unseen live channels as offline.
            // Only accept a cycle if the service confirms we already have every ID.
            ensure!(page.total == Some(result.len() as u64), "incomplete Following pagination");
            return Ok(result);
        }
        cursor = Some(next);
    }
}

pub fn followed_all(tw: &Twitch) -> anyhow::Result<Vec<FollowedChannel>> {
    let uid = current_user_id(tw)?;
    let channels = collect_pages(|c| followed_channels_page(tw, &uid, 100, c), |channel| &channel.id)?;
    let live = collect_pages(|c| followed_streams_page(tw, &uid, 100, c), |stream| &stream.0)?;
    Ok(merge_followed(channels, live))
}

#[test]
fn following_deduplicates_overlaps_and_stops_longer_cursor_cycles() {
    let mut calls = 0;
    let items = collect_pages(|cursor| {
        calls += 1;
        let (items, next) = match cursor {
            None => (vec![("one", 1)], "a"),
            Some("a") => (vec![("one", 2), ("two", 1)], "b"),
            Some("b") => (vec![("two", 2), ("three", 1)], "a"),
            _ => unreachable!(),
        };
        Ok(Page { items, next: Some(next.into()), total: Some(3) })
    }, |entry| entry.0).unwrap();
    assert_eq!(calls, 3);
    assert_eq!(items, [("one", 1), ("two", 1), ("three", 1)]);
}

#[test]
fn partial_following_pages_do_not_replace_a_complete_snapshot() {
    for (cycle, cap) in [(true, 2), (false, 50)] {
        let mut calls = 0;
        let result = collect_pages(|_| {
            calls += 1;
            let cursor = if cycle { 1 } else { calls };
            Ok(Page { items: vec![calls.to_string()], next: Some(cursor.to_string()), total: None })
        }, |id| id);
        assert!(result.is_err());
        assert_eq!(calls, cap);
    }
    // Losing a cursor must not silently truncate a known larger channel list.
    assert!(collect_pages(|_| Ok(Page { items: vec!["one"], next: None, total: Some(2) }), |id| *id).is_err());
    let rows = collect_pages(|_| Ok(Page { items: vec!["one"], next: None, total: None }), |id| *id).unwrap();
    assert_eq!(rows, ["one"]);
}

/// Parses the `data` object returned by `FollowState` (bolli `api/follow.ts` `followsChannel`).
pub fn parse_is_following(data: &Value) -> anyhow::Result<bool> {
    let u = &data["user"];
    ensure!(!u.is_null(), "no such channel");
    Ok(u["self"]["follower"]["followedAt"].as_str().is_some_and(|s| !s.is_empty()))
}

/// Whether the signed-in account currently follows `login` (bolli `api/follow.ts` `followsChannel`). Asked of
/// Helix (`/channels/followed` for that one channel): GQL's `self { follower }` (bolli's way) came back empty now and
/// then for a channel the account follows, seen on the TV 28-11, the same query answering right a second later.
pub fn is_following(tw: &Twitch, login: &str) -> anyhow::Result<bool> {
    ensure!(tw.auth.is_some(), "not signed in");
    let d = tw.gql("query($login: String!) { currentUser { id } user(login: $login) { id } }", json!({ "login": login }), false)?;
    let me = d["currentUser"]["id"].as_str().context("not signed in (currentUser.id)")?;
    let them = d["user"]["id"].as_str().context("no such channel")?;
    let v = helix_get(tw, &format!("/channels/followed?user_id={}&broadcaster_id={}", enc(me), enc(them)))?;
    Ok(v["data"].as_array().is_some_and(|a| !a.is_empty()))
}

/// Twitch stops recommending the channel to the account, as its TV app asks it (bolli api/follow.ts notInterested).
pub fn not_interested_channel(tw: &Twitch, channel_id: &str) -> anyhow::Result<()> {
    ensure!(tw.auth.is_some(), "not signed in");
    let q = "mutation NotInterested($input: AddRecommendationFeedbackInput!) { addRecommendationFeedback(input: $input) { recommendationFeedback { id } } }";
    let input = json!({ "category": "NOT_INTERESTED", "itemID": channel_id, "itemType": "CHANNEL", "sourceItemPage": "browse", "sourceItemRequestID": "", "sourceItemTrackingID": "" });
    tw.gql(q, json!({ "input": input }), false)?;
    Ok(())
}

/// GQL's answer about following (`FOLLOWS_QUERY`), kept for its parser's tests.
#[allow(dead_code)]
fn is_following_gql(tw: &Twitch, login: &str) -> anyhow::Result<bool> {
    let d = tw.gql(FOLLOWS_QUERY, json!({ "login": login }), false)?;
    parse_is_following(&d)
}

/// Parses the `data` object returned by `FOLLOW_CHANNEL_MUTATION` (`followUser`).
pub fn parse_follow_reply(data: &Value) -> bool {
    data["followUser"]["follow"]["user"]["self"]["follower"]["followedAt"]
        .as_str()
        .is_some_and(|s| !s.is_empty())
}

/// Parses the `data` object returned by `UNFOLLOW_CHANNEL_MUTATION` (`unfollowUser`).
pub fn parse_unfollow_reply(data: &Value) -> bool {
    !data["unfollowUser"].is_null()
}

/// Follows a channel by its numeric user `channel_id` (without notifications, as Twitch's TV app
/// asks it — bolli `api/follow.ts`). Returns `true` when the reply confirms the follow.
pub fn follow_channel_by_id(tw: &Twitch, channel_id: &str) -> anyhow::Result<bool> {
    ensure!(tw.auth.is_some(), "not signed in");
    let d = tw.gql(FOLLOW_CHANNEL_MUTATION, json!({ "id": channel_id }), false)?;
    Ok(parse_follow_reply(&d))
}

/// Unfollows a channel by its numeric user `channel_id` (bolli `api/follow.ts`).
pub fn unfollow_channel_by_id(tw: &Twitch, channel_id: &str) -> anyhow::Result<bool> {
    ensure!(tw.auth.is_some(), "not signed in");
    let d = tw.gql(UNFOLLOW_CHANNEL_MUTATION, json!({ "id": channel_id }), false)?;
    Ok(parse_unfollow_reply(&d))
}

/// Resolves `login` to its numeric user id and follows it (bolli `api/follow.ts`).
pub fn follow_channel(tw: &Twitch, login: &str) -> anyhow::Result<bool> {
    let id = crate::emotes::channel_id(tw, login)?;
    follow_channel_by_id(tw, &id)
}

/// Resolves `login` to its numeric user id and unfollows it (bolli `api/follow.ts`).
pub fn unfollow_channel(tw: &Twitch, login: &str) -> anyhow::Result<bool> {
    let id = crate::emotes::channel_id(tw, login)?;
    unfollow_channel_by_id(tw, &id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn following_refreshes_on_return_and_reselection() {
        let mut refresh = FollowingRefresh::default();
        let session = refresh.request(true, true).unwrap();
        assert_eq!(refresh.request(true, true), None); // still loading
        assert!(refresh.finish(session));
        assert_eq!(refresh.request(true, false), None); // another frame on Following

        assert_eq!(refresh.request(false, false), None); // Home or playback
        assert_eq!(refresh.request(true, false), Some(session)); // Back to Following
        assert!(refresh.finish(session));
        assert_eq!(refresh.request(true, true), Some(session)); // select the same tab
    }

    #[test]
    fn a_previous_accounts_reply_cannot_finish_a_new_request() {
        let mut refresh = FollowingRefresh::default();
        let old = refresh.request(true, true).unwrap();
        refresh.change_account();
        let current = refresh.request(true, true).unwrap();
        assert!(!refresh.finish(old));
        assert_eq!(refresh.request(true, true), None);
        assert!(refresh.finish(current));
    }

    #[test]
    fn parse_helix_followed_and_merge_fixture() {
        let raw_ch: Value = serde_json::from_str(include_str!("../tests/fixtures/helix_followed_channels.json")).unwrap();
        let raw_st: Value = serde_json::from_str(include_str!("../tests/fixtures/helix_followed_streams.json")).unwrap();

        let ch_page = parse_followed_channels_page(&raw_ch).unwrap();
        assert_eq!(ch_page.total, Some(3));
        assert_eq!(ch_page.items.len(), 3);
        assert_eq!(ch_page.next.as_deref(), Some("eyJiIjpudWxsfQ"));

        let st_page = parse_followed_streams_page(&raw_st).unwrap();
        assert_eq!(st_page.items.len(), 2);
        assert_eq!(st_page.next, None);

        let merged = merge_followed(ch_page.items, st_page.items);
        assert_eq!(merged.len(), 3);
        // Live sorted by viewers desc, then offline.
        assert_eq!(merged[0].login, "channel_b");
        assert!(merged[0].live);
        assert_eq!(merged[0].viewers, 12500);
        assert_eq!(merged[0].game, "Just Chatting");
        assert_eq!(merged[1].login, "channel_a");
        assert!(merged[1].live);
        assert_eq!(merged[1].viewers, 3200);
        assert_eq!(merged[2].login, "channel_c");
        assert!(!merged[2].live);
        assert_eq!(merged[2].game, "");
    }

    #[test]
    fn parse_follow_state_and_mutations() {
        let yes = json!({ "user": { "id": "123", "self": { "follower": { "followedAt": "2025-01-02T03:04:05Z" } } } });
        let no = json!({ "user": { "id": "123", "self": { "follower": null } } });
        let missing = json!({ "user": null });
        assert!(parse_is_following(&yes).unwrap());
        assert!(!parse_is_following(&no).unwrap());
        assert!(parse_is_following(&missing).is_err());

        let f_ok = json!({ "followUser": { "follow": { "user": { "id": "123", "self": { "follower": { "followedAt": "2026-11-27T22:00:00Z" } } } } } });
        let f_no = json!({ "followUser": { "follow": null } });
        assert!(parse_follow_reply(&f_ok));
        assert!(!parse_follow_reply(&f_no));

        let u_ok = json!({ "unfollowUser": { "follow": { "user": { "id": "123" } } } });
        assert!(parse_unfollow_reply(&u_ok));
        assert!(!parse_unfollow_reply(&json!({ "unfollowUser": null })));

        // Verify mutation text matches bolli api/follow.ts exactly.
        assert!(FOLLOW_CHANNEL_MUTATION.contains("followUser(input: { targetID: $id, disableNotifications: true })"));
        assert!(UNFOLLOW_CHANNEL_MUTATION.contains("unfollowUser(input: { targetID: $id })"));
    }
}
