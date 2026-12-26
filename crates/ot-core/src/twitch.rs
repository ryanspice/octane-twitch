//! Twitch GQL and usher, asked as Twitch's TV app asks them (bolli-twitch's approach): plain queries,
//! the TV app's client id, a per-device id, and the LG platform name.

use crate::config::Config;
use crate::http::{self, Agent};
use anyhow::{anyhow, bail};
use serde_json::{json, Value};

const GQL_URL: &str = "https://gql.twitch.tv/gql";
const USHER: &str = "https://usher.ttvnw.net";

pub struct Twitch {
    pub cfg: Config,
    agent: Agent,
    device_id: String,
    /// OAuth token of the signed-in account (None: guest).
    pub auth: Option<String>,
}

#[derive(Clone)]
pub struct Token {
    pub value: String,
    pub signature: String,
    pub player_type: String,
}

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Token")
            .field("value", &"<redacted>")
            .field("signature", &"<redacted>")
            .field("player_type", &self.player_type)
            .finish()
    }
}

#[derive(Debug, Clone)]
pub struct LiveStream {
    pub login: String,
    pub viewers: u64,
    pub game: String,
    pub title: String,
}

impl Twitch {
    pub fn new(cfg: Config, device_id: Option<String>) -> Twitch {
        let agent = http::agent(&cfg.user_agent);
        Twitch { cfg, agent, device_id: device_id.unwrap_or_else(|| random_id(32)), auth: None }
    }

    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    pub fn agent(&self) -> &Agent {
        &self.agent
    }

    /// One GQL request; `data`, or an error with Twitch's messages. `as_guest`: without the account.
    pub fn gql(&self, query: &str, variables: Value, as_guest: bool) -> anyhow::Result<Value> {
        let (req, body) = self.gql_request(query, variables, as_guest);
        Self::gql_data(req.send_string(&body))
    }

    /// Playback lookups are read-only even though GQL uses POST. Replay once if the peer disconnects.
    pub(crate) fn playback_gql(&self, query: &str, variables: Value, as_guest: bool) -> anyhow::Result<Value> {
        let (req, body) = self.gql_request(query, variables, as_guest);
        let response = match req.clone().send_string(&body) {
            Err(e) if is_disconnect(&e) => req.send_string(&body),
            result => result,
        };
        Self::gql_data(response)
    }

    fn gql_request(&self, query: &str, variables: Value, as_guest: bool) -> (ureq::Request, String) {
        let mut req = self
            .agent
            .post(GQL_URL)
            .set("Client-ID", &self.cfg.client_id)
            .set("Device-Id", &self.device_id)
            .set("Content-Type", "text/plain;charset=UTF-8");
        let auth;
        if let (false, Some(t)) = (as_guest, &self.auth) {
            auth = format!("OAuth {t}");
            req = req.set("Authorization", &auth);
        }
        let body = json!({ "query": query, "variables": variables }).to_string();
        (req, body)
    }

    fn gql_data(response: Result<ureq::Response, ureq::Error>) -> anyhow::Result<Value> {
        let reply: Value = match response {
            Ok(r) => serde_json::from_str(&r.into_string()?)?,
            Err(ureq::Error::Status(code, r)) => bail!("gql HTTP {code}: {}", r.into_string().unwrap_or_default()),
            Err(e) => return Err(http::sanitize_error(e)),
        };
        match reply.get("data") {
            Some(d) if !d.is_null() => Ok(d.clone()),
            _ => Err(anyhow!("gql: no data ({})", reply.get("errors").map(|e| e.to_string()).unwrap_or_default())),
        }
    }

    /// The top `n` live streams (as GQL orders them). The streams connection
    /// caps `first` at 30, so larger asks page through with cursors (live
    /// rankings shift between pages, so logins are deduped keeping the first).
    pub fn top_streams(&self, n: u32) -> anyhow::Result<Vec<LiveStream>> {
        let q = "query($n: Int, $after: Cursor) { streams(first: $n, after: $after) { pageInfo { hasNextPage endCursor } edges { node { title viewersCount broadcaster { login } game { name } } } } }";
        let mut out: Vec<LiveStream> = Vec::new();
        let mut after: Option<String> = None;
        let mut cursors = std::collections::HashSet::new();
        let mut logins = std::collections::HashSet::new();
        // Live rankings can repeat pages, even under a new cursor. Allow a couple of
        // overlap pages, but never strand the catalog waiting for n distinct logins.
        for _ in 0..n.div_ceil(30).saturating_add(2) {
            if out.len() >= n as usize {
                break;
            }
            let before = out.len();
            let want = (n - out.len() as u32).min(30);
            let d = match self.gql(q, json!({ "n": want, "after": after }), true) {
                Ok(page) => page,
                Err(_) if !out.is_empty() => break, // the first page is still usable
                Err(e) => return Err(e),
            };
            let streams = &d["streams"];
            let Some(edges) = streams["edges"].as_array() else {
                if out.is_empty() {
                    bail!("streams.edges");
                }
                break; // As with a failed request, keep the earlier valid pages.
            };
            for e in edges {
                let node = &e["node"];
                let Some(login) = node["broadcaster"]["login"].as_str() else { continue };
                if login.is_empty() || !logins.insert(login.to_ascii_lowercase()) {
                    continue;
                }
                out.push(LiveStream {
                    login: login.into(),
                    viewers: node["viewersCount"].as_u64().unwrap_or(0),
                    game: node["game"]["name"].as_str().unwrap_or_default().into(),
                    title: node["title"].as_str().unwrap_or_default().into(),
                });
                if out.len() == n as usize {
                    break;
                }
            }
            if out.len() == before {
                break;
            }
            let page = &streams["pageInfo"];
            match page["endCursor"].as_str().filter(|c| !c.is_empty()).filter(|_| page["hasNextPage"].as_bool() == Some(true)) {
                Some(c) if cursors.insert(c.to_string()) => after = Some(c.to_string()),
                _ => break,
            }
        }
        Ok(out)
    }

    /// A live playback token as `player_type` / `platform`, asked as a guest (a signed-in token
    /// carried stitched ads in every player type, per bolli-twitch).
    pub fn live_token(&self, login: &str, player_type: &str, platform: &str) -> anyhow::Result<Token> {
        self.live_token_as(login, player_type, platform, true)
    }

    /// `as_guest` false: with the account (a subscribers-only stream, bolli session.ts asks it again signed in).
    pub fn live_token_as(&self, login: &str, player_type: &str, platform: &str, as_guest: bool) -> anyhow::Result<Token> {
        let q = "query($id: String!, $platform: String!, $playerType: String!) { streamPlaybackAccessToken(channelName: $id, params: {platform: $platform, playerType: $playerType}) { value signature } }";
        let d = self.playback_gql(q, json!({ "id": login, "platform": platform, "playerType": player_type }), as_guest)?;
        let t = &d["streamPlaybackAccessToken"];
        match (t["value"].as_str(), t["signature"].as_str()) {
            (Some(v), Some(s)) => Ok(Token { value: v.into(), signature: s.into(), player_type: player_type.into() }),
            _ => bail!("offline or no token for {login} ({player_type}/{platform})"),
        }
    }

    pub fn live_master_url(&self, login: &str, t: &Token) -> String {
        self.live_master_url_with(login, t, false)
    }

    /// The master as Twitch's 1440p is listed in it (bolli playback.ts codecs(high)): HEVC among the codecs and no
    /// width limit. Only a signed-in viewer's token gets the 1440p.
    pub fn live_master_url_high(&self, login: &str, t: &Token) -> String {
        self.live_master_url_with(login, t, true)
    }

    fn live_master_url_with(&self, login: &str, t: &Token, high: bool) -> String {
        let mut pairs: Vec<(String, String)> = vec![("player_type".into(), t.player_type.clone())];
        let mut has_codecs = false;
        for (k, v) in &self.cfg.usher_params {
            if high && k == "max_width" {
                continue;
            }
            if high && k == "supported_codecs" {
                pairs.push((k.clone(), "h265,h264".into()));
                has_codecs = true;
            } else {
                pairs.push((k.clone(), v.clone()));
            }
        }
        if high && !has_codecs {
            pairs.push(("supported_codecs".into(), "h265,h264".into()));
        }
        pairs.push(("token".into(), t.value.clone()));
        pairs.push(("sig".into(), t.signature.clone()));
        pairs.push(("p".into(), (rand_u64() % 10_000_000).to_string()));
        let q: Vec<String> = pairs.iter().map(|(k, v)| format!("{}={}", enc(k), enc(v))).collect();
        format!("{USHER}/api/channel/hls/{}.m3u8?{}", enc(&login.to_lowercase()), q.join("&"))
    }

    pub fn get(&self, url: &str) -> anyhow::Result<String> {
        http::get_text(&self.agent, url)
    }
}

fn is_disconnect(error: &ureq::Error) -> bool {
    use std::error::Error;
    use std::io::ErrorKind;

    error.source().and_then(|cause| cause.downcast_ref::<std::io::Error>()).is_some_and(|io| {
        matches!(io.kind(), ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted | ErrorKind::BrokenPipe)
    })
}

/// Percent-encoding for query keys/values (RFC 3986 unreserved kept).
pub fn enc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn rand_u64() -> u64 {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut h = RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    h.finish()
}

pub fn random_id(n: usize) -> String {
    const CH: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    (0..n).map(|_| CH[(rand_u64() % CH.len() as u64) as usize] as char).collect()
}

#[cfg(test)]
mod tests {
    use std::io::{Error, ErrorKind};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn mock_gql(
        respond: impl Fn(usize) -> Result<ureq::Response, ureq::Error> + Send + Sync + 'static,
    ) -> (super::Twitch, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&calls);
        let mut tw = super::Twitch::new(Default::default(), None);
        tw.agent = ureq::builder()
            .middleware(move |_: ureq::Request, _: ureq::MiddlewareNext| respond(count.fetch_add(1, Ordering::SeqCst)))
            .build();
        (tw, calls)
    }

    #[test]
    fn home_pagination_stops_on_repeated_cursors_duplicate_pages_and_late_failure() {
        for mode in ["cursor", "duplicates", "failure", "slow progress"] {
            let (tw, calls) = mock_gql(move |n| {
                assert!(n < 4, "pagination exceeded its request budget");
                if mode == "failure" && n == 1 {
                    return ureq::Response::new(503, "Service Unavailable", "");
                }
                let id = if mode == "duplicates" { 0 } else { n };
                let cursor = if mode == "cursor" { 0 } else { n };
                let body = serde_json::json!({"data":{"streams":{
                    "edges":[{"node":{"broadcaster":{"login":format!("channel{id}")}}}],
                    "pageInfo":{"hasNextPage":true,"endCursor":format!("page{cursor}")}
                }}});
                ureq::Response::new(200, "OK", &body.to_string())
            });
            let streams = tw.top_streams(60).unwrap();
            assert_eq!(calls.load(Ordering::SeqCst), if mode == "slow progress" { 4 } else { 2 });
            assert_eq!(streams.len(), match mode { "cursor" => 2, "slow progress" => 4, _ => 1 });
            assert_eq!(streams[0].login, "channel0");
        }
    }

    #[test]
    fn top_streams_keeps_a_valid_prefix_and_caps_oversized_pages() {
        let (tw, calls) = mock_gql(|n| {
            let body = match n {
                0 => r#"{"data":{"streams":{"edges":[{"node":{"broadcaster":{"login":"One"}}},{"node":{"broadcaster":{"login":"ONE"}}},{"node":{"broadcaster":{"login":"Two"}}}],"pageInfo":{"hasNextPage":true,"endCursor":"more"}}}}"#,
                _ => r#"{"data":{"streams":null}}"#,
            };
            ureq::Response::new(200, "OK", body)
        });
        assert!(tw.top_streams(0).unwrap().is_empty());
        let rows = tw.top_streams(3).unwrap();
        assert_eq!(rows.iter().map(|s| s.login.as_str()).collect::<Vec<_>>(), ["One", "Two"]);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert!(tw.top_streams(1).is_err());

        let (tw, calls) = mock_gql(|_| ureq::Response::new(200, "OK",
            r#"{"data":{"streams":{"edges":[{"node":{"broadcaster":{"login":"one"}}},{"node":{"broadcaster":{"login":"two"}}}]}}}"#));
        assert_eq!(tw.top_streams(1).unwrap().len(), 1);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn playback_recovers_after_one_connection_reset() {
        let (tw, calls) = mock_gql(|attempt| match attempt {
            0 => Err(Error::from(ErrorKind::ConnectionReset).into()),
            _ => ureq::Response::new(200, "OK", r#"{"data":{"streamPlaybackAccessToken":{"value":"v","signature":"s"}}}"#),
        });
        let token = tw.live_token("example", "site", "tv").unwrap();
        assert_eq!(token.value, "v");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn persistent_disconnects_stop_after_the_second_attempt() {
        let (tw, calls) = mock_gql(|_| Err(Error::from(ErrorKind::ConnectionReset).into()));
        assert!(tw.live_token("example", "site", "tv").is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn playback_does_not_retry_server_rejections() {
        let (tw, calls) = mock_gql(|_| Err(ureq::Error::Status(403, ureq::Response::new(403, "Forbidden", "")?)));
        assert!(tw.live_token("example", "site", "tv").is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let (tw, calls) = mock_gql(|_| ureq::Response::new(200, "OK", r#"{"errors":[{"message":"Denied"}]}"#));
        assert!(tw.live_token("example", "site", "tv").is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn ordinary_gql_does_not_replay_a_post() {
        let (tw, calls) = mock_gql(|_| Err(Error::from(ErrorKind::ConnectionReset).into()));
        assert!(tw.gql("mutation { example }", serde_json::json!({}), false).is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn enc_and_ids() {
        assert_eq!(super::enc("a b/{\"x\"}"), "a%20b%2F%7B%22x%22%7D");
        let id = super::random_id(32);
        assert_eq!(id.len(), 32);
        assert!(id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()));
        let tw = super::Twitch::new(Default::default(), None);
        let t = super::Token { value: "v".into(), signature: "s".into(), player_type: "popout".into() };
        let high = tw.live_master_url_high("x", &t);
        assert!(high.contains("supported_codecs=h265%2Ch264") && !high.contains("max_width"));
        assert!(tw.live_master_url("x", &t).contains("max_width=1920"));
    }

    #[test]
    fn live_master_url_high_handles_custom_config() {
        let mut cfg = super::Config::default();
        cfg.usher_params = vec![
            ("max_width".into(), "3840".into()),
            ("supported_codecs".into(), "av1,h264".into()),
        ];
        let tw = super::Twitch::new(cfg, None);
        let t = super::Token { value: "v".into(), signature: "s".into(), player_type: "popout".into() };
        let high = tw.live_master_url_high("x", &t);
        assert!(high.contains("supported_codecs=h265%2Ch264"));
        assert!(!high.contains("max_width"));
        assert!(!high.contains("av1"));
    }

    #[test]
    fn token_debug_redacts_secrets() {
        let t = super::Token { value: "secret_tok".into(), signature: "secret_sig".into(), player_type: "popout".into() };
        let s = format!("{t:?}");
        assert!(!s.contains("secret_tok") && !s.contains("secret_sig") && s.contains("popout"));
    }

    /// Network test: `cargo test -p ot-core -- --ignored`.
    #[test]
    #[ignore]
    fn live_token_and_master() {
        let tw = super::Twitch::new(Default::default(), None);
        let top = tw.top_streams(1).unwrap();
        let t = tw.live_token(&top[0].login, "popout", "lg_web_tv").unwrap();
        let m = tw.get(&tw.live_master_url(&top[0].login, &t)).unwrap();
        assert!(m.contains("#EXT-X-STREAM-INF"));
    }
}
