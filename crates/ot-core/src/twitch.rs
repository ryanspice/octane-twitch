//! Twitch GQL and usher, asked as Twitch's TV app asks them (bolli-twitch's approach): plain queries,
//! the TV app's client id, a per-device id, and the LG platform name.

use crate::config::Config;
use crate::http::{self, Agent};
use anyhow::{anyhow, bail, Context};
use serde_json::{json, Value};

const GQL_URL: &str = "https://gql.twitch.tv/gql";
const USHER: &str = "https://usher.ttvnw.net";

#[derive(Clone)]
pub struct Twitch {
    pub cfg: Config,
    agent: Agent,
    fast_agent: Agent,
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
        let fast_agent = http::agent_fast(&cfg.user_agent);
        Twitch { cfg, agent, fast_agent, device_id: device_id.unwrap_or_else(|| random_id(32)), auth: None }
    }

    /// Short-budget agent for backup fetches (never gates main publication).
    pub fn fast_agent(&self) -> &Agent {
        &self.fast_agent
    }

    /// Recording lookup uses the same metadata and token helpers as ordinary
    /// VOD playback, but a slow lookup must not outlast a short break.
    pub(crate) fn for_replay(&self) -> Self {
        Self { agent: self.fast_agent.clone(), ..self.clone() }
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
    /// Guest playback tokens use a fresh random `Device-Id` so Twitch cannot link anonymous
    /// backup sessions to the signed-in account's `self.device_id` (which watch-time reports as logged in).
    pub(crate) fn playback_gql(&self, query: &str, variables: Value, as_guest: bool) -> anyhow::Result<Value> {
        self.playback_gql_with_agent(query, variables, as_guest, false)
    }

    /// `playback_gql` on the short-budget agent: backup playback-token resolves must
    /// never gate main publication behind a slow optional token/master fetch. The
    /// guest Device-Id discipline is identical (fresh random id per guest request).
    pub(crate) fn playback_gql_fast(&self, query: &str, variables: Value, as_guest: bool) -> anyhow::Result<Value> {
        self.playback_gql_with_agent(query, variables, as_guest, true)
    }

    fn playback_gql_with_agent(&self, query: &str, variables: Value, as_guest: bool, fast: bool) -> anyhow::Result<Value> {
        let dev = if as_guest { Some(random_id(32)) } else { None };
        let agent = if fast { &self.fast_agent } else { &self.agent };
        let (req, body) = self.gql_request_with_agent(query, variables, as_guest, dev.as_deref().unwrap_or(&self.device_id), agent);
        let response = match req.clone().send_string(&body) {
            Err(e) if is_disconnect(&e) => req.send_string(&body),
            result => result,
        };
        Self::gql_data(response)
    }

    fn gql_request(&self, query: &str, variables: Value, as_guest: bool) -> (ureq::Request, String) {
        self.gql_request_with_agent(query, variables, as_guest, &self.device_id, &self.agent)
    }

    fn gql_request_with_agent(&self, query: &str, variables: Value, as_guest: bool, device_id: &str, agent: &Agent) -> (ureq::Request, String) {
        let mut req = agent
            .post(GQL_URL)
            .set("Client-ID", &self.cfg.client_id)
            .set("Device-Id", device_id)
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
            Ok(r) => serde_json::from_str(&http::capped_text(r, 1024 * 1024)?)?,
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
            let edges = streams["edges"].as_array().context("streams.edges")?;
            for e in edges {
                let node = &e["node"];
                let s = LiveStream {
                    login: node["broadcaster"]["login"].as_str().unwrap_or_default().into(),
                    viewers: node["viewersCount"].as_u64().unwrap_or(0),
                    game: node["game"]["name"].as_str().unwrap_or_default().into(),
                    title: node["title"].as_str().unwrap_or_default().into(),
                };
                if !s.login.is_empty() && !out.iter().any(|o: &LiveStream| o.login.eq_ignore_ascii_case(&s.login)) {
                    out.push(s);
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

    /// If `login` is currently raiding another channel, returns `Some((target_login, display_name))`.
    pub fn raid_target(&self, login: &str) -> anyhow::Result<Option<(String, String)>> {
        let q = "query($login: String!) { user(login: $login) { raid { targetChannel { login displayName } } } }";
        let (req, body) = self.gql_request_with_agent(q, json!({ "login": login.to_lowercase() }), true, &self.device_id, &self.fast_agent);
        let d = Self::gql_data(req.send_string(&body))?;
        let tc = &d["user"]["raid"]["targetChannel"];
        let target_login = tc["login"].as_str().unwrap_or_default();
        if target_login.is_empty() {
            return Ok(None);
        }
        let display = tc["displayName"].as_str().filter(|s| !s.is_empty()).unwrap_or(target_login);
        Ok(Some((target_login.to_string(), display.to_string())))
    }

    /// A live playback token as `player_type` / `platform`, asked as a guest (a signed-in token
    /// carried stitched ads in every player type, per bolli-twitch).
    pub fn live_token(&self, login: &str, player_type: &str, platform: &str) -> anyhow::Result<Token> {
        self.live_token_as(login, player_type, platform, true)
    }

    /// `live_token` on the short-budget agent (backup upstreams only: an optional
    /// backup resolve must never gate main publication).
    pub fn live_token_fast(&self, login: &str, player_type: &str, platform: &str) -> anyhow::Result<Token> {
        self.live_token_as_fast(login, player_type, platform, true)
    }

    /// `as_guest` false: with the account (a subscribers-only stream, bolli session.ts asks it again signed in).
    pub fn live_token_as(&self, login: &str, player_type: &str, platform: &str, as_guest: bool) -> anyhow::Result<Token> {
        self.live_token_impl(login, player_type, platform, as_guest, false)
    }

    /// `live_token_as` on the short-budget agent (backup upstreams only).
    pub fn live_token_as_fast(&self, login: &str, player_type: &str, platform: &str, as_guest: bool) -> anyhow::Result<Token> {
        self.live_token_impl(login, player_type, platform, as_guest, true)
    }

    fn live_token_impl(&self, login: &str, player_type: &str, platform: &str, as_guest: bool, fast: bool) -> anyhow::Result<Token> {
        let q = "query($id: String!, $platform: String!, $playerType: String!) { streamPlaybackAccessToken(channelName: $id, params: {platform: $platform, playerType: $playerType}) { value signature } }";
        let d = if fast {
            self.playback_gql_fast(q, json!({ "id": login, "platform": platform, "playerType": player_type }), as_guest)
        } else {
            self.playback_gql(q, json!({ "id": login, "platform": platform, "playerType": player_type }), as_guest)
        }.map_err(|e| {
            if !as_guest && self.auth.is_some() && http::unauthorized(&e) {
                anyhow!(crate::gate::ACCOUNT_AUTH_EXPIRED)
            } else {
                e
            }
        })?;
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

    /// Short-budget GET for backup upstreams (see fast_agent).
    pub fn get_fast(&self, url: &str) -> anyhow::Result<String> {
        http::get_text(&self.fast_agent, url)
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
    fn fast_playback_token_uses_only_the_fast_agent_and_recovers() {
        use std::sync::Mutex;
        let patient_calls = Arc::new(AtomicUsize::new(0));
        let fast_calls = Arc::new(AtomicUsize::new(0));
        let devices: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let pc = Arc::clone(&patient_calls);
        let fc = Arc::clone(&fast_calls);
        let dc = Arc::clone(&devices);
        let mut tw = super::Twitch::new(Default::default(), Some("signed-in-device".into()));
        tw.agent = ureq::builder()
            .middleware(move |_: ureq::Request, _: ureq::MiddlewareNext| {
                pc.fetch_add(1, Ordering::SeqCst);
                ureq::Response::new(200, "OK", r#"{"data":{"streamPlaybackAccessToken":{"value":"patient","signature":"s"}}}"#)
            })
            .build();
        tw.fast_agent = ureq::builder()
            .middleware(move |req: ureq::Request, _: ureq::MiddlewareNext| {
                let n = fc.fetch_add(1, Ordering::SeqCst);
                dc.lock().unwrap().push(req.header("Device-Id").unwrap_or("").to_string());
                if n == 0 {
                    Err(Error::from(ErrorKind::ConnectionReset).into())
                } else {
                    ureq::Response::new(200, "OK", r#"{"data":{"streamPlaybackAccessToken":{"value":"fast","signature":"s"}}}"#)
                }
            })
            .build();

        // Guest fast token: recovers after one reset on the FAST agent only.
        let token = tw.live_token_fast("example", "site", "tv").unwrap();
        assert_eq!(token.value, "fast");
        assert_eq!(patient_calls.load(Ordering::SeqCst), 0);
        assert_eq!(fast_calls.load(Ordering::SeqCst), 2);

        // Guest requests carry a fresh random Device-Id each time; signed-in keeps ours.
        let _ = tw.live_token_fast("example", "site", "tv").unwrap();
        tw.auth = Some("oauth-token".into());
        let _ = tw.live_token_as_fast("example", "site", "tv", false).unwrap();
        let seen = devices.lock().unwrap().clone();
        assert_eq!(seen.len(), 4);
        assert_eq!(seen[0], seen[1], "the disconnect replay reuses the same request");
        assert_ne!(seen[0], "signed-in-device");
        assert_eq!(seen[2].len(), 32);
        assert_ne!(seen[2], seen[0], "each guest request draws a fresh Device-Id");
        assert_eq!(seen[3], "signed-in-device");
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
    fn live_refresh_recovers_expired_media_and_surfaces_account_401() {
        let media = Arc::new(AtomicUsize::new(0));
        let resolves = Arc::new(AtomicUsize::new(0));
        let (media_calls, resolve_calls) = (media.clone(), resolves.clone());
        let mut tw = super::Twitch::new(Default::default(), None);
        tw.cfg.backup.clear();
        tw.agent = ureq::builder().middleware(move |req: ureq::Request, _: ureq::MiddlewareNext| {
            let url = req.url();
            if url == super::GQL_URL {
                if req.header("Authorization").is_some() {
                    return Err(ureq::Error::Status(401, ureq::Response::new(401, "Unauthorized", "")?));
                }
                resolve_calls.fetch_add(1, Ordering::SeqCst);
                ureq::Response::new(200, "OK", r#"{"data":{"streamPlaybackAccessToken":{"value":"v","signature":"s"}}}"#)
            } else if url.starts_with(super::USHER) {
                // The next renewal must use the account once the stream goes subscriber-only.
                if media_calls.load(Ordering::SeqCst) >= 4 {
                    let response = ureq::Response::new(403, "Forbidden", r#"{"error_code":"unauthorized_entitlements"}"#)?;
                    return Err(ureq::Error::Status(403, response));
                }
                ureq::Response::new(200, "OK", "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=2000,RESOLUTION=640x360\nhttps://media.example.test/live.m3u8\n")
            } else {
                match media_calls.fetch_add(1, Ordering::SeqCst) {
                    1 => Err(ureq::Error::Status(404, ureq::Response::new(404, "Not Found", "")?)),
                    3 => Err(ureq::Error::Status(401, ureq::Response::new(401, "Unauthorized", "")?)),
                    n => ureq::Response::new(200, "OK", &format!("#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:{n}\n#EXTINF:2,live\n{n}.ts\n")),
                }
            }
        }).build();

        let mut session = crate::live::LiveSession::new(&tw, "example", 720);
        session.refresh(&tw).unwrap();
        let err = session.refresh(&tw).unwrap_err();
        assert_eq!(crate::gate::classify_error(&err, false), crate::gate::Failure::Stream);
        session.refresh(&tw).unwrap();
        assert_eq!(resolves.load(Ordering::SeqCst), 2);
        assert_eq!(session.timeline.stats.main, 2);

        tw.auth = Some("test-oauth".into());
        assert!(crate::http::unauthorized(&session.refresh(&tw).unwrap_err()));
        let err = session.refresh(&tw).unwrap_err();
        assert_eq!(crate::gate::classify_error(&err, false), crate::gate::Failure::SignInRequired);
        assert_eq!(session.timeline.stats.main, 2);
    }

    #[test]
    fn clean_main_is_served_while_backup_resolve_is_blocked() {
        use std::sync::{mpsc, Mutex};
        use std::time::{Duration, Instant};

        fn answer(req: ureq::Request, ad: bool) -> Result<ureq::Response, ureq::Error> {
            if req.url() == super::GQL_URL {
                return ureq::Response::new(200, "OK", r#"{"data":{"streamPlaybackAccessToken":{"value":"fixture","signature":"fixture"}}}"#);
            }
            if req.url().starts_with(super::USHER) {
                return ureq::Response::new(200, "OK", "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=2000,RESOLUTION=640x360\nhttps://media.example.test/live.m3u8\n");
            }
            let title = if ad { "ad" } else { "live" };
            ureq::Response::new(200, "OK", &format!("#EXTM3U\n#EXTINF:2,{title}\n{title}.ts\n"))
        }

        fn wait_playlist(agent: &ureq::Agent, url: &str, timeout: Duration) -> Option<String> {
            let start = Instant::now();
            loop {
                if let Ok(playlist) = crate::http::get_text(agent, url) {
                    return Some(playlist);
                }
                if start.elapsed() >= timeout {
                    return None;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        for main_is_ad in [false, true] {
            let mut tw = super::Twitch::new(Default::default(), None);
            tw.cfg.backup.truncate(1);
            let (started_tx, started_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            let release_rx = Mutex::new(release_rx);
            tw.agent = ureq::builder().middleware(move |req: ureq::Request, _: ureq::MiddlewareNext| answer(req, main_is_ad)).build();
            tw.fast_agent = ureq::builder().middleware(move |req: ureq::Request, _: ureq::MiddlewareNext| {
                if req.url() == super::GQL_URL {
                    let _ = started_tx.send(());
                    let _ = release_rx.lock().unwrap().recv_timeout(Duration::from_secs(4));
                }
                answer(req, false)
            }).build();
            let proxy = crate::server::Proxy::start(tw, 0, 720, Arc::new(|_| {})).unwrap();
            proxy.switch("example");
            started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let until = if main_is_ad { Duration::from_millis(150) } else { Duration::from_secs(2) };
            let agent = crate::http::agent_fast("fixture");
            let url = format!("http://127.0.0.1:{}/live.m3u8", proxy.port);
            let published = wait_playlist(&agent, &url, until);
            release_tx.send(()).unwrap();
            if main_is_ad {
                assert!(published.is_none(), "entry hold served a playlist before clean backup supply");
                let playlist = wait_playlist(&agent, &url, Duration::from_secs(2)).unwrap();
                assert!(playlist.contains("live.ts") && !playlist.contains("ad.ts"));
            } else {
                assert!(published.is_some_and(|playlist| playlist.contains("live.ts")));
            }
            proxy.stop();
        }

        // A long hold ends while the backup request is still blocked. The
        // first clean main playlist must be published before that request
        // can finish, and the old ad-hold state must not be republished.
        let mut tw = super::Twitch::new(Default::default(), None);
        tw.cfg.backup.truncate(1);
        tw.agent = ureq::builder().middleware(|req: ureq::Request, _: ureq::MiddlewareNext| answer(req, false)).build();
        let (release, blocked) = mpsc::channel();
        let blocked = Mutex::new(blocked);
        let resumed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let seen = resumed.clone();
        tw.fast_agent = ureq::builder().middleware(move |req: ureq::Request, _: ureq::MiddlewareNext| {
            if req.url() == super::GQL_URL {
                seen.store(blocked.lock().unwrap().recv_timeout(Duration::from_secs(2)).is_ok(), Ordering::SeqCst);
            }
            answer(req, true)
        }).build();
        let mut session = crate::live::LiveSession::new(&tw, "example", 720);
        let ads = crate::hls::parse_media("#EXTM3U\n#EXTINF:2,ad\nad.ts\n", "", "");
        session.timeline.push(&ads.segments, &[], "live");
        assert!(session.timeline.in_break());
        session.was_breaking = true;
        session.last_ad_at = Some(Instant::now());
        session.refresh_with_main(&tw, |_, timeline| {
            assert!(!timeline.in_break());
            assert!(timeline.render().contains("live.ts"));
            release.send(()).unwrap();
        }).unwrap();
        assert!(resumed.load(Ordering::SeqCst));
        assert!(session.last_ad_at.is_none() && !session.timeline.in_break());
        assert_eq!(session.timeline.stats.main, 1);
        assert_eq!(session.timeline.stats.backup, 0);
    }

    #[test]
    fn only_authenticated_playback_token_401_requires_sign_in() {
        use crate::gate::{classify_error, Failure};
        let (mut tw, calls) = mock_gql(|_| Err(ureq::Error::Status(401, ureq::Response::new(401, "Unauthorized", "")?)));
        tw.auth = Some("test-oauth".into());

        let guest = tw.live_token("example", "site", "tv").unwrap_err();
        assert!(crate::http::unauthorized(&guest));
        assert_eq!(classify_error(&guest, false), Failure::Stream);
        let account = tw.live_token_as("example", "site", "tv", false).unwrap_err();
        assert_eq!(classify_error(&account, false), Failure::SignInRequired);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn raid_lookup_uses_the_fast_guest_agent_and_preserves_errors() {
        let (mut tw, regular_calls) = mock_gql(|_| panic!("raid lookup should use the fast agent"));
        let fast_calls = AtomicUsize::new(0);
        tw.auth = Some("test-oauth".into());
        tw.fast_agent = ureq::builder().middleware(move |req: ureq::Request, _: ureq::MiddlewareNext| {
            assert!(req.header("Authorization").is_none());
            match fast_calls.fetch_add(1, Ordering::SeqCst) {
                0 => ureq::Response::new(200, "OK", r#"{"data":{"user":{"raid":{"targetChannel":{"login":"target","displayName":"Target"}}}}}"#),
                1 => ureq::Response::new(200, "OK", r#"{"data":{"user":{"raid":null}}}"#),
                _ => Err(ureq::Error::Status(503, ureq::Response::new(503, "Unavailable", "")?)),
            }
        }).build();
        assert_eq!(tw.raid_target("example").unwrap(), Some(("target".into(), "Target".into())));
        assert_eq!(tw.raid_target("example").unwrap(), None);
        assert!(tw.raid_target("example").is_err());
        assert_eq!(regular_calls.load(Ordering::SeqCst), 0);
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
