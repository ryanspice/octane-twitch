//! Third-party emote sets (7TV, BTTV, FFZ): global + per channel, name -> image URL. Twitch's own
//! emotes come with each chat line (tags), see [`crate::chat`].

use crate::twitch::Twitch;
use anyhow::Context;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq)]
pub enum Provider {
    SevenTv,
    Bttv,
    Ffz,
}

#[derive(Debug, Clone)]
pub struct Emote {
    pub provider: Provider,
    /// 1x/2x size URL (the TV draws chat at ~28-56 px).
    pub url: String,
    pub animated: bool,
}

pub fn channel_id(tw: &Twitch, login: &str) -> anyhow::Result<String> {
    let d = tw.gql("query($l: String!) { user(login: $l) { id } }", json!({ "l": login }), true)?;
    Ok(d["user"]["id"].as_str().context("no such channel")?.to_string())
}

fn get(tw: &Twitch, url: &str) -> Option<Value> {
    tw.get(url).ok().and_then(|t| serde_json::from_str(&t).ok())
}

fn seventv_set(v: &Value, out: &mut HashMap<String, Emote>) {
    for e in v["emotes"].as_array().into_iter().flatten() {
        let (Some(name), Some(id)) = (e["name"].as_str(), e["id"].as_str()) else { continue };
        let animated = e["data"]["animated"].as_bool().unwrap_or(false);
        // 7TV serves webp and avif (animated too); webp is what the TV can decode without a new codec.
        out.insert(name.into(), Emote { provider: Provider::SevenTv, url: format!("https://cdn.7tv.app/emote/{id}/2x.webp"), animated });
    }
}

fn bttv_list(v: &Value, out: &mut HashMap<String, Emote>) {
    for e in v.as_array().into_iter().flatten() {
        let (Some(name), Some(id)) = (e["code"].as_str(), e["id"].as_str()) else { continue };
        let animated = e["animated"].as_bool().unwrap_or(false) || e["imageType"].as_str() == Some("gif");
        out.insert(name.into(), Emote { provider: Provider::Bttv, url: format!("https://cdn.betterttv.net/emote/{id}/2x.webp"), animated });
    }
}

fn ffz_sets(v: &Value, out: &mut HashMap<String, Emote>) {
    for (_, set) in v["sets"].as_object().into_iter().flatten() {
        for e in set["emoticons"].as_array().into_iter().flatten() {
            let Some(name) = e["name"].as_str() else { continue };
            let animated = e["animated"].is_object();
            let url = e["animated"]["2"].as_str().or(e["urls"]["2"].as_str()).or(e["urls"]["1"].as_str()).unwrap_or_default();
            if !url.is_empty() {
                out.insert(name.into(), Emote { provider: Provider::Ffz, url: url.to_string(), animated });
            }
        }
    }
}

type Emotes = HashMap<String, Emote>;
type GlobalCache = Mutex<[Option<(Instant, Arc<Emotes>)>; 3]>;
const GLOBAL_TTL: Duration = Duration::from_secs(15 * 60);

/// Cache each public set separately. A failed provider must not make the
/// other two download again when the viewer changes channels.
fn load_with(cache: &GlobalCache, channel_id: &str, fetch: impl Fn(&str) -> Option<Value> + Sync) -> Emotes {
    let mut cached = cache.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let ffz_c_url = format!("https://api.frankerfacez.com/v1/room/id/{channel_id}");
    let bttv_c_url = format!("https://api.betterttv.net/3/cached/users/twitch/{channel_id}");
    let stv_c_url = format!("https://7tv.io/v3/users/twitch/{channel_id}");

    std::thread::scope(|s| {
        let ffz = s.spawn(|| fetch(&ffz_c_url));
        let bttv = s.spawn(|| fetch(&bttv_c_url));
        let stv = s.spawn(|| fetch(&stv_c_url));
        let globals = [
            ("https://api.frankerfacez.com/v1/set/global", ffz_sets as fn(&Value, &mut Emotes)),
            ("https://api.betterttv.net/3/cached/emotes/global", bttv_list),
            ("https://7tv.io/v3/emote-sets/global", seventv_set),
        ];
        let fetch = &fetch;
        let mut jobs = Vec::new();
        for (i, (url, parse)) in globals.into_iter().enumerate() {
            if cached[i].as_ref().is_some_and(|(at, _)| at.elapsed() < GLOBAL_TTL) { continue; }
            cached[i] = None;
            jobs.push((i, s.spawn(move || {
                let mut set = Emotes::new();
                parse(&fetch(url)?, &mut set);
                Some(Arc::new(set))
            })));
        }
        for (i, job) in jobs {
            if let Ok(Some(set)) = job.join() {
                cached[i] = Some((Instant::now(), set));
                cache.lock().unwrap_or_else(|e| e.into_inner())[i] = cached[i].clone();
            }
        }
        // Preserve global priority regardless of arrival order. Keep all
        // channel entries private to this call and apply them last.
        let mut m = Emotes::new();
        for (_, set) in cached.into_iter().flatten() {
            m.extend(set.iter().map(|(name, e)| (name.clone(), e.clone())));
        }
        if let Ok(Some(v)) = ffz.join() {
            ffz_sets(&v, &mut m);
        }
        if let Ok(Some(v)) = bttv.join() {
            bttv_list(&v["channelEmotes"], &mut m);
            bttv_list(&v["sharedEmotes"], &mut m);
        }
        if let Ok(Some(v)) = stv.join() {
            seventv_set(&v["emote_set"], &mut m);
        }
        m
    })
}

/// Channel sets override global names and never enter the shared cache.
pub fn load(tw: &Twitch, channel_id: &str) -> HashMap<String, Emote> {
    static GLOBAL: GlobalCache = Mutex::new([None, None, None]);
    load_with(&GLOBAL, channel_id, |url| get(tw, url))
}

#[test]
fn cache_only_global_sets_and_expire_them() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let cache = Mutex::new([None, None, None]);
    let calls = AtomicUsize::new(0);
    let fetch = |url: &str| {
        calls.fetch_add(1, Ordering::Relaxed);
        Some(if url.ends_with("emotes/global") {
            json!([{"code":"Same","id":"global"}])
        } else if url.ends_with("users/twitch/1") {
            json!({"channelEmotes":[{"code":"Same","id":"local"}]})
        } else { json!({}) })
    };
    assert!(load_with(&cache, "1", fetch)["Same"].url.contains("/local/"));
    assert_eq!(calls.load(Ordering::Relaxed), 6);
    assert!(load_with(&cache, "2", fetch)["Same"].url.contains("/global/"));
    assert_eq!(calls.load(Ordering::Relaxed), 9);
    for (at, _) in cache.lock().unwrap().iter_mut().flatten() { *at -= GLOBAL_TTL; }
    load_with(&cache, "3", fetch);
    assert_eq!(calls.load(Ordering::Relaxed), 15);
}

#[test]
fn a_failed_global_retries_alone_without_changing_precedence() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let cache = Mutex::new([None, None, None]);
    let calls = AtomicUsize::new(0);
    let fetch = |url: &str| {
        if !url.ends_with("/global") { return Some(json!({})); }
        calls.fetch_add(1, Ordering::Relaxed);
        if url.contains("7tv.io") {
            return (calls.load(Ordering::Relaxed) > 3).then(|| json!({"emotes":[{"name":"Same","id":"seven"}]}));
        }
        Some(json!([{"code":"Same","id":"other"}]))
    };
    assert!(load_with(&cache, "1", fetch)["Same"].url.contains("/other/"));
    assert_eq!(calls.load(Ordering::Relaxed), 3);
    assert!(load_with(&cache, "2", fetch)["Same"].url.contains("/seven/"));
    assert_eq!(calls.load(Ordering::Relaxed), 4);
    assert!(load_with(&cache, "3", fetch)["Same"].url.contains("/seven/"));
    assert_eq!(calls.load(Ordering::Relaxed), 4);
}

/// Chat badges (bolli chat/assets.ts): Twitch's global list and the channel's own (subscriber months, bits) in one
/// query, keyed "set/version" -> picture (the channel's win over the global ones of the same key).
pub fn badges(tw: &Twitch, login: &str) -> HashMap<String, String> {
    let f = "{ setID version imageURL(size: DOUBLE) }";
    let q = format!("query ChatBadges($login: String) {{ badges {f} user(login: $login) {{ broadcastBadges {f} }} }}");
    let mut out = HashMap::new();
    if let Ok(d) = tw.gql(&q, serde_json::json!({ "login": login }), true) {
        for list in [&d["badges"], &d["user"]["broadcastBadges"]] {
            for b in list.as_array().into_iter().flatten() {
                if let (Some(s), Some(v), Some(u)) = (b["setID"].as_str(), b["version"].as_str(), b["imageURL"].as_str()) {
                    out.insert(format!("{s}/{v}"), u.to_string());
                }
            }
        }
    }
    out
}

/// An emote's kind for the live chat settings (bolli chat/emote-kinds.ts): Twitch's own (global, Prime, Turbo), the
/// watched channel's (its subscriber and follower emotes), other channels' subscriber emotes, and word emotes (7TV,
/// BetterTTV, FrankerFaceZ).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EmoteKind {
    Twitch,
    Channel,
    Other,
    Word,
}

/// The watched channel's own Twitch emotes' ids (bolli emotes.ts `OWN_QUERY`: subscriber and follower emotes).
pub fn own_emotes(tw: &Twitch, login: &str) -> anyhow::Result<std::collections::HashSet<String>> {
    let q = "query($login: String) { user(login: $login) { id subscriptionProducts { emotes { id } } channel { localEmoteSets { emotes { id } } } } }";
    let d = tw.gql(q, json!({ "login": login }), true)?;
    Ok(own_ids(&d["user"]))
}

fn own_ids(user: &Value) -> std::collections::HashSet<String> {
    let mut ids = std::collections::HashSet::new();
    for set in user["subscriptionProducts"].as_array().into_iter().flatten().chain(user["channel"]["localEmoteSets"].as_array().into_iter().flatten()) {
        for e in set["emotes"].as_array().into_iter().flatten() {
            if let Some(id) = e["id"].as_str() {
                ids.insert(id.to_string());
            }
        }
    }
    ids
}

/// bolli emote-kinds.ts `GLOBAL_LIKE`: Twitch's global emotes named like a channel's.
const GLOBAL_LIKE: [&str; 10] = ["imGlitch", "pastaThat", "copyThis", "cmonBruh", "twitchRaid", "bleedPurple", "duDudu", "riPepperonis", "mcaT", "panicBasket"];

/// bolli `CHANNEL_NAME` (`^[0-9]*[a-z][a-z0-9]*[A-Z0-9]`): a channel's prefix (small letters and digits), then a
/// capital or a digit.
fn channel_named(name: &str) -> bool {
    let b = name.as_bytes();
    let mut i = 0;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i >= b.len() || !b[i].is_ascii_lowercase() {
        return false;
    }
    i += 1;
    // [a-z0-9]* is greedy but may give back: a capital or digit must follow some run of [a-z0-9].
    let start = i;
    while i < b.len() && (b[i].is_ascii_lowercase() || b[i].is_ascii_digit()) {
        i += 1;
    }
    (i < b.len() && b[i].is_ascii_uppercase()) || b[start..i].iter().any(|c| c.is_ascii_digit())
}

/// bolli emote-kinds.ts `twitchKind`: a Twitch emote's kind from its id and name. `own`: the watched channel's own
/// emotes' ids (None: not known, so every emote counts as Twitch's); one changed with channel points (id_XX) by the
/// id it was made from.
pub fn twitch_kind(id: &str, name: &str, own: Option<&std::collections::HashSet<String>>) -> EmoteKind {
    let Some(own) = own else { return EmoteKind::Twitch };
    if own.contains(id) || (id.len() > 3 && id.as_bytes()[id.len() - 3] == b'_' && own.contains(&id[..id.len() - 3])) {
        return EmoteKind::Channel;
    }
    if channel_named(name) && !GLOBAL_LIKE.contains(&name) {
        EmoteKind::Other
    } else {
        EmoteKind::Twitch
    }
}

/// Senders' pictures for the chat's Avatars setting (bolli chat/avatars.ts): user id -> picture ('' none), asked for
/// up to 100 ids at once, as a guest.
pub fn avatars(tw: &Twitch, ids: &[String]) -> anyhow::Result<HashMap<String, String>> {
    let mut out = HashMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    for chunk in ids.chunks(100) {
        let d = tw.gql("query($ids: [ID!]) { users(ids: $ids) { id profileImageURL(width: 50) } }", json!({ "ids": chunk }), true)?;
        for id in chunk {
            out.entry(id.clone()).or_insert_with(String::new);
        }
        for u in d["users"].as_array().into_iter().flatten() {
            if let Some(id) = u["id"].as_str() {
                out.insert(id.to_string(), u["profileImageURL"].as_str().unwrap_or_default().to_string());
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod kind_tests {
    use super::*;

    #[test]
    fn kinds_like_emote_kinds() {
        let own: std::collections::HashSet<String> = ["123", "emotesv2_abc"].iter().map(|s| s.to_string()).collect();
        assert_eq!(twitch_kind("25", "Kappa", Some(&own)), EmoteKind::Twitch);
        assert_eq!(twitch_kind("123", "xqcL", Some(&own)), EmoteKind::Channel);
        assert_eq!(twitch_kind("emotesv2_abc_HF", "xqcL", Some(&own)), EmoteKind::Channel, "channel points modified");
        assert_eq!(twitch_kind("999", "lirikHYPE", Some(&own)), EmoteKind::Other);
        assert_eq!(twitch_kind("998", "pokiW", Some(&own)), EmoteKind::Other);
        assert_eq!(twitch_kind("997", "a1b2", Some(&own)), EmoteKind::Other, "a digit after the prefix");
        assert_eq!(twitch_kind("996", "cmonBruh", Some(&own)), EmoteKind::Twitch);
        assert_eq!(twitch_kind("995", "PogChamp", Some(&own)), EmoteKind::Twitch);
        assert_eq!(twitch_kind("994", "lol", Some(&own)), EmoteKind::Twitch);
        assert_eq!(twitch_kind("999", "lirikHYPE", None), EmoteKind::Twitch, "not known: Twitch's");
        let user = json!({ "subscriptionProducts": [{ "emotes": [{ "id": "1" }, { "id": "2" }] }, null], "channel": { "localEmoteSets": [{ "emotes": [{ "id": "3" }] }] } });
        assert_eq!(own_ids(&user).len(), 3);
    }

    #[test]
    fn third_party_parsers_and_empty_ffz_url() {
        let mut out = HashMap::new();
        seventv_set(&json!({ "emotes": [{ "name": "catJam", "id": "abc", "data": { "animated": true } }] }), &mut out);
        assert_eq!(out["catJam"].url, "https://cdn.7tv.app/emote/abc/2x.webp");
        assert!(out["catJam"].animated);

        bttv_list(&json!([{ "code": "bttvNice", "id": "def", "imageType": "gif" }]), &mut out);
        assert_eq!(out["bttvNice"].url, "https://cdn.betterttv.net/emote/def/2x.webp");
        assert!(out["bttvNice"].animated);

        ffz_sets(&json!({
            "sets": {
                "1": {
                    "emoticons": [
                        { "name": "KEKW", "urls": { "1": "https://ffz/1", "2": "https://ffz/2" } },
                        { "name": "Empty", "urls": {} },
                        { "name": "Anim", "animated": { "2": "https://ffz/anim2" }, "urls": { "2": "https://ffz/still2" } }
                    ]
                }
            }
        }), &mut out);
        assert_eq!(out["KEKW"].url, "https://ffz/2");
        assert!(!out.contains_key("Empty"));
        assert_eq!(out["Anim"].url, "https://ffz/anim2");
        assert!(out["Anim"].animated);
    }
}
