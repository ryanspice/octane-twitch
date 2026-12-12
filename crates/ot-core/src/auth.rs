//! Sign-in as Twitch's TV app does it: the OAuth device-code flow on id.twitch.tv with the TV app's
//! client id and scopes (bolli-twitch's). Codes and tokens are never logged.

use crate::twitch::{LiveStream, Twitch};
use anyhow::{bail, Context};
use serde_json::{json, Value};

const DEVICE_URL: &str = "https://id.twitch.tv/oauth2/device";
const TOKEN_URL: &str = "https://id.twitch.tv/oauth2/token";
// The TV app's scopes + user:read:follows (Helix /streams/followed: GQL's follows answers "service error"
// to this client id, measured 2026-11-27).
const SCOPES: &str = "channel_read chat:read user_blocks_edit user_blocks_read user_follows_edit user_read user:read:follows chat:edit";
const GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";

#[derive(Clone)]
pub struct DeviceCode {
    pub device_code: String,
    /// What the viewer types at `verification_uri` (XXXX-XXXX).
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    pub interval: u64,
}

impl std::fmt::Debug for DeviceCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceCode")
            .field("device_code", &"<redacted>")
            .field("user_code", &self.user_code)
            .field("verification_uri", &self.verification_uri)
            .field("expires_in", &self.expires_in)
            .field("interval", &self.interval)
            .finish()
    }
}

pub enum Poll {
    Pending,
    SlowDown,
    Token(String),
}

fn form(tw: &Twitch, url: &str, pairs: &[(&str, &str)]) -> anyhow::Result<(u16, Value)> {
    let r = tw.agent().post(url).send_form(pairs);
    let (code, text) = match r {
        Ok(r) => (r.status(), crate::http::capped_text(r, 256 * 1024)?),
        // OAuth refusals are JSON ({message, ...}) whose fields the caller acts on
        // (authorization_pending / slow_down), so keep the capped body here instead of the
        // usher error_code extraction used for signed HLS URLs. Only `message` is ever
        // surfaced, never the raw body.
        Err(ureq::Error::Status(c, r)) => (c, crate::http::capped_text(r, 256 * 1024).unwrap_or_default()),
        Err(e) => return Err(crate::http::sanitize_error(e)),
    };
    Ok((code, serde_json::from_str(&text).unwrap_or(Value::Null)))
}

pub fn device_start(tw: &Twitch) -> anyhow::Result<DeviceCode> {
    let (code, v) = form(tw, DEVICE_URL, &[("client_id", &tw.cfg.client_id), ("scopes", SCOPES)])?;
    if code != 200 {
        bail!("device code refused: HTTP {code} {}", v["message"]);
    }
    Ok(DeviceCode {
        device_code: v["device_code"].as_str().context("device_code")?.into(),
        user_code: v["user_code"].as_str().context("user_code")?.into(),
        verification_uri: v["verification_uri"].as_str().unwrap_or("https://www.twitch.tv/activate").into(),
        expires_in: v["expires_in"].as_u64().unwrap_or(1800),
        interval: v["interval"].as_u64().unwrap_or(5),
    })
}

pub fn device_poll(tw: &Twitch, device_code: &str) -> anyhow::Result<Poll> {
    let (code, v) = form(tw, TOKEN_URL, &[("client_id", &tw.cfg.client_id), ("device_code", device_code), ("grant_type", GRANT)])?;
    poll_from(code, &v)
}

/// One token-endpoint answer: the access token, the wait signals Twitch sends as non-2xx
/// JSON, or a refusal naming the status and Twitch's message (never the raw body).
fn poll_from(code: u16, v: &Value) -> anyhow::Result<Poll> {
    if let Some(t) = v["access_token"].as_str() {
        return Ok(Poll::Token(t.to_string()));
    }
    match v["message"].as_str().unwrap_or_default() {
        "authorization_pending" => Ok(Poll::Pending),
        "slow_down" => Ok(Poll::SlowDown),
        m => bail!("sign-in refused (HTTP {code}): {m}"),
    }
}

/// The signed-in account's login.
pub fn current_user(tw: &Twitch) -> anyhow::Result<String> {
    let d = tw.gql("query { currentUser { login } }", json!({}), false)?;
    Ok(d["currentUser"]["login"].as_str().context("not signed in")?.to_string())
}

/// Followed channels that are live now, most viewers first (Helix, needs user:read:follows).
pub fn followed_live(tw: &Twitch, n: u32) -> anyhow::Result<Vec<LiveStream>> {
    let token = tw.auth.clone().context("not signed in")?;
    let d = tw.gql("query { currentUser { id } }", json!({}), false)?;
    let id = d["currentUser"]["id"].as_str().context("currentUser.id")?.to_string();
    let url = format!("https://api.twitch.tv/helix/streams/followed?user_id={id}&first={}", n.clamp(1, 100));
    let r = tw.agent().get(&url).set("Client-ID", &tw.cfg.client_id).set("Authorization", &format!("Bearer {token}")).call();
    let v: Value = match r {
        Ok(r) => serde_json::from_str(&crate::http::capped_text(r, 1024 * 1024)?)?,
        Err(e) => return Err(crate::http::sanitize_error(e)),
    };
    let mut out: Vec<LiveStream> = v["data"]
        .as_array()
        .context("data")?
        .iter()
        .map(|s| LiveStream {
            login: s["user_login"].as_str().unwrap_or_default().into(),
            viewers: s["viewer_count"].as_u64().unwrap_or(0),
            game: s["game_name"].as_str().unwrap_or_default().into(),
            title: s["title"].as_str().unwrap_or_default().into(),
        })
        .collect();
    out.sort_by(|a, b| b.viewers.cmp(&a.viewers));
    Ok(out)
}

/// The scopes a token was granted (id.twitch.tv/oauth2/validate), e.g. to know whether it can post to chat.
pub fn scopes(tw: &Twitch) -> anyhow::Result<Vec<String>> {
    let t = tw.auth.as_deref().ok_or_else(|| anyhow::anyhow!("signed out"))?;
    let r = tw.agent().get("https://id.twitch.tv/oauth2/validate").set("Authorization", &format!("OAuth {t}")).call()?;
    let v: serde_json::Value = serde_json::from_str(&crate::http::capped_text(r, 256 * 1024)?)?;
    Ok(v["scopes"].as_array().into_iter().flatten().filter_map(|s| s.as_str().map(str::to_string)).collect())
}

#[cfg(test)]
mod tests {
    #[test]
    fn device_code_debug_redacts_secret() {
        let dc = super::DeviceCode {
            device_code: "secret_dev_code".into(),
            user_code: "ABCD-EFGH".into(),
            verification_uri: "https://www.twitch.tv/activate".into(),
            expires_in: 1800,
            interval: 5,
        };
        let s = format!("{dc:?}");
        assert!(!s.contains("secret_dev_code") && s.contains("ABCD-EFGH"));
    }

    #[test]
    fn poll_from_reads_pending_slow_down_and_token() {
        use serde_json::json;
        assert!(matches!(super::poll_from(400, &json!({"message": "authorization_pending"})), Ok(super::Poll::Pending)));
        assert!(matches!(super::poll_from(429, &json!({"message": "slow_down"})), Ok(super::Poll::SlowDown)));
        match super::poll_from(200, &json!({"access_token": "tok123"})) {
            Ok(super::Poll::Token(t)) => assert_eq!(t, "tok123"),
            _ => panic!("expected token"),
        }
        match super::poll_from(400, &json!({"message": "invalid_grant"})) {
            Err(e) => assert!(format!("{e:#}").contains("sign-in refused (HTTP 400): invalid_grant")),
            _ => panic!("expected refusal"),
        }
    }
}
