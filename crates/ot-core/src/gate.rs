//! Twitch's content gate and its refusals, as bolli-twitch has them:
//! - the gate ("Just one second..." before mature or restricted content): bolli `api/channel.ts` (`gateInfo`,
//!   `GATE_LABELS`), `api/parse.ts` (`markGate`), `views/player/gate.ts` (`gatePassed`: mature content asked once per
//!   channel in a run, never with the Mature Content Warning off; Twitch's age, region and account restrictions every
//!   time) and `views/player/player.ts` (`RESTRICTIONS`, `gateModel`);
//! - what a refused playback means: bolli `player/session.ts` (`classify`, `SUB_ONLY`) and `api/playback.ts`
//!   (`usherCode`), and the prompts `views/player/player.ts` `failed` shows for them (Subscribers Only, Oh bummer…).
//!
//! One difference: bolli knows whether a stream is gated from its tile and asks the gate's query only for gated
//! content; here the query (one GQL, ~100 ms) is asked before every playback, since the tiles do not carry it.

use crate::i18n::{tr, trf};
use crate::twitch::Twitch;
use serde_json::{json, Value};

/// What is about to play: a live channel (login), a past broadcast (video id) or a clip (slug).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Live,
    Vod,
    Clip,
}

/// What Twitch says about the content before it plays.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GateInfo {
    /// Twitch's mature sign post or a content gate: the gate shows (unless passed, `passes`).
    pub mature: bool,
    /// A content gate (age, region, an account's limits): only Twitch decides it, nothing passes it here.
    pub restricted: bool,
    /// Twitch's gate kind (`CONTENT_GATE_TYPE_…`), '' when none.
    pub gate: String,
    /// The content labels' localized names ("It may contain: …").
    pub labels: Vec<String>,
}

const LABELS: &str = "contentClassificationLabels { localizedName } \
    contentClassificationLabelPolicyProperties { contentGateProperties { contentGate } signPostProperties { signPost } }";

/// The gate of a live channel, a video or a clip (bolli `gateInfo`, with `markGate`'s sign post in the same query).
/// A live channel that is offline answers no gate.
pub fn gate_info(tw: &Twitch, kind: Kind, id: &str) -> anyhow::Result<GateInfo> {
    let q = match kind {
        Kind::Live => format!("query($id: String!) {{ user(login: $id) {{ stream {{ {LABELS} }} }} }}"),
        Kind::Vod => format!("query($id: ID!) {{ video(id: $id) {{ {LABELS} }} }}"),
        Kind::Clip => format!("query($id: ID!) {{ clip(slug: $id) {{ {LABELS} }} }}"),
    };
    let d = tw.gql(&q, json!({ "id": id }), tw.auth.is_none())?;
    let item = match kind {
        Kind::Live => &d["user"]["stream"],
        Kind::Vod => &d["video"],
        Kind::Clip => &d["clip"],
    };
    Ok(parse_gate_info(item))
}

/// bolli `markGate` + `gateInfo`'s labels, from a stream, video or clip object.
pub fn parse_gate_info(item: &Value) -> GateInfo {
    let p = &item["contentClassificationLabelPolicyProperties"];
    let gate = p["contentGateProperties"]["contentGate"].as_str().unwrap_or_default().to_string();
    let sign = p["signPostProperties"]["signPost"].as_str().unwrap_or_default();
    let restricted = !gate.is_empty() && gate != "CONTENT_GATE_NOT_REQUIRED";
    let labels = item["contentClassificationLabels"]
        .as_array()
        .map(|a| a.iter().filter_map(|l| l["localizedName"].as_str()).filter(|s| !s.is_empty()).map(String::from).collect())
        .unwrap_or_default();
    GateInfo { mature: restricted || sign == "SIGN_POST_TYPE_MATURE", restricted, gate, labels }
}

/// Whether it plays without the gate (bolli `gatePassed`): not gated, or plain mature content with the warning off or
/// the channel's gate passed in this run; restricted content never.
pub fn passes(info: &GateInfo, warning_on: bool, accepted: bool) -> bool {
    !info.mature || (!info.restricted && (!warning_on || accepted))
}

/// The gate's buttons (bolli `gateModel`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    /// Plain mature content: plays, and the channel is not asked again in this run.
    StartWatching,
    /// A region that needs an account.
    SignIn,
    /// The account's own limit.
    WatchAnyway,
    GoHome,
}

/// The gate as Twitch's TV app draws it: a title, a bold line, the labels' line and a last line ('' lines are not
/// drawn), and the buttons.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GateModel {
    pub title: String,
    pub strong: String,
    pub labels: String,
    pub bottom: String,
    pub buttons: Vec<(String, Button)>,
}

struct Restriction {
    title: Option<&'static str>,
    main: Option<&'static str>,
    bottom: &'static str,
    button: Option<Button>,
}

const AGE_REGION: Restriction = Restriction { title: None, main: None, bottom: "Due to your age and/or region, you cannot access this stream.", button: None };
/// A restriction whose kind is not known: Go Home only.
const BLOCKED: Restriction = Restriction { title: None, main: None, bottom: "", button: None };

/// bolli player.ts `RESTRICTIONS`.
fn restriction(gate: &str) -> Restriction {
    match gate {
        "CONTENT_GATE_TYPE_AGE_AND_REGION" | "CONTENT_GATE_TYPE_AGE_VERIFICATION_AND_REGION" => AGE_REGION,
        "CONTENT_GATE_TYPE_REGION" => Restriction { title: None, main: None, bottom: "", button: Some(Button::SignIn) },
        "CONTENT_GATE_TYPE_GUARDIAN_LIMITED" => Restriction {
            title: Some("Content Restricted"),
            main: Some("Your linked parent or guardian account has restricted your access to this content."),
            bottom: "Visit the Family Center to learn more.",
            button: None,
        },
        "CONTENT_GATE_TYPE_USER_LIMITED" => Restriction {
            title: Some("Content Restricted"),
            main: Some("You've limited your viewing of this type of content."),
            bottom: "You can change this anytime in your content preference settings.",
            button: Some(Button::WatchAnyway),
        },
        _ => BLOCKED,
    }
}

/// bolli `gateModel`: mature content with Start Watching and Go Home; a restriction as its kind has it.
/// `name`: the channel's display name.
pub fn gate_model(info: &GateInfo, name: &str) -> GateModel {
    let r = info.restricted.then(|| restriction(&info.gate));
    let mut buttons = Vec::new();
    match r.as_ref().map(|r| r.button) {
        None => buttons.push((tr("Start Watching").to_string(), Button::StartWatching)),
        Some(Some(Button::SignIn)) => buttons.push((tr("Sign In").to_string(), Button::SignIn)),
        Some(Some(Button::WatchAnyway)) => buttons.push((tr("Watch Anyway").to_string(), Button::WatchAnyway)),
        _ => {}
    }
    buttons.push((tr("Go Home").to_string(), Button::GoHome));
    let main = r.as_ref().and_then(|r| r.main);
    GateModel {
        title: tr(r.as_ref().and_then(|r| r.title).unwrap_or("Just one second...")).to_string(),
        strong: main.map(|s| tr(s).to_string()).unwrap_or_else(|| trf("{0}'s content is intended for certain audiences.", &[name])),
        labels: if !info.labels.is_empty() && main.is_none() {
            let joined = info.labels.join(", ");
            trf("It may contain: {0}", &[&joined])
        } else {
            String::new()
        },
        bottom: match &r {
            Some(r) => if r.bottom.is_empty() { String::new() } else { tr(r.bottom).to_string() },
            None => tr("This content may not be appropriate for you to watch.").to_string(),
        },
        buttons,
    }
}

/// Why a playback was refused (bolli session.ts `classify`, the kinds its player tells apart).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// Gone: usher 404, no token (an offline channel), a video or clip that is not there.
    Offline,
    /// Kept for the channel's subscribers (usher 403 with `SUB_ONLY`'s codes).
    SubOnly,
    /// Refused for this viewer: usher 403 explained by the token, or a forbidden token.
    Forbidden,
    /// Twitch rejected the OAuth credential needed to resolve this live stream.
    SignInRequired,
    /// The network.
    Network,
    /// Anything else: "An error occurred while playing this content" with Reload.
    Stream,
}

/// bolli playback.ts `usherCode`: the error code of an usher refusal's body (a JSON list of errors), or ''.
pub fn usher_code(body: &str) -> String {
    let v: Value = serde_json::from_str(body.trim()).unwrap_or_default();
    let first = if v.is_array() { &v[0] } else { &v };
    first["error_code"].as_str().unwrap_or_default().to_string()
}

/// bolli session.ts `SUB_ONLY`.
fn sub_only(code: &str) -> bool {
    matches!(code, "vod_manifest_restricted" | "unauthorized_entitlements")
}

/// bolli session.ts `classify` for an usher answer that is not a playlist; `explained`: the token says the viewer is
/// refused (vodplay `token_refuses`).
pub fn classify_usher(status: u16, body: &str, explained: bool) -> Failure {
    match status {
        404 => Failure::Offline,
        403 if sub_only(&usher_code(body)) => Failure::SubOnly,
        403 if explained => Failure::Forbidden,
        // An unexplained 403 is a refusal, not a transient stream error: reloading would loop
        // on it forever (region locks and other non-retryable refusals land here).
        403 => Failure::Forbidden,
        0 | 500.. => Failure::Network,
        _ => Failure::Stream,
    }
}

/// A failure from an error of this crate: `http::get_text`'s "HTTP <code>: <body>", `vod_token`'s forbidden token,
/// `live_token`'s missing token (offline), else the network or the stream.
pub fn classify_error(e: &anyhow::Error, explained: bool) -> Failure {
    let m = format!("{e:#}");
    if m == ACCOUNT_AUTH_EXPIRED {
        return Failure::SignInRequired;
    }
    if let Some(i) = m.find("HTTP ") {
        let rest = &m[i + 5..];
        // Bare "HTTP 502" (no ": body") classifies by status alone, like "HTTP 502: ...".
        let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits > 0 {
            if let Ok(status) = rest[..digits].parse::<u16>() {
                let after = &rest[digits..];
                let body = after.strip_prefix(": ").unwrap_or(after.trim_start_matches(':').trim());
                // The body is cut at 200 characters: a code still read when its JSON is cut.
                let f = classify_usher(status, body, explained);
                if f != Failure::SubOnly && status == 403 && SUB_CODES.iter().any(|c| body.contains(c)) {
                    return Failure::SubOnly;
                }
                return f;
            }
        }
    }
    if m.contains("is forbidden for this viewer") {
        Failure::Forbidden
    } else if m.contains("offline or no token")
        || m.contains("Can not find channel")
        || m.contains("no VOD token")
        || m.contains("HTTP 404")
        || m.contains("status code 404")
    {
        Failure::Offline
    } else {
        let low = m.to_ascii_lowercase();
        if low.contains("timed out") || low.contains("timedout") || low.contains("dns") || low.contains("connection") || low.contains("network") {
            Failure::Network
        } else {
            Failure::Stream
        }
    }
}

const SUB_CODES: [&str; 2] = ["vod_manifest_restricted", "unauthorized_entitlements"];
pub(crate) const ACCOUNT_AUTH_EXPIRED: &str = "Twitch playback authorization expired";

/// What a failure's prompt says (bolli player.ts `failed`): title, lines and whether it offers Reload (else Go Back
/// only). A live channel's Offline is the stream-ended prompt, which the player shows itself.
pub fn failure_prompt(f: Failure, live: bool, name: &str) -> (&'static str, Vec<String>, bool) {
    match f {
        Failure::SubOnly if live => (
            tr("Subscribers Only"),
            vec![
                trf("{0} is streaming for subscribers. Subscribe from your browser to watch and support {0}.", &[name]),
                tr("Get Ad free viewing on this channel (with limited exception), ability to watch and chat during sub-only streams, Subscriber emotes, and a Subscriber badge.").into(),
            ],
            false,
        ),
        Failure::SubOnly => (tr("Subscribers Only"), vec![tr("This video is only available to subscribers. Please subscribe on Twitch.tv or your mobile device.").into()], false),
        Failure::Offline | Failure::Forbidden => (tr("Oh bummer…"), vec![tr("This content is not available.").into()], false),
        Failure::SignInRequired => (tr("Sign In"), vec![tr("Your Twitch sign-in expired. Sign in again to watch this stream.").into()], false),
        Failure::Network => (tr("Oh bummer…"), vec![tr("Octane couldn't connect to Twitch. Try Reload.").into()], true),
        Failure::Stream => (tr("Oh bummer…"), vec![tr("An error occurred while playing this content").into()], true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(gate: &str, sign: &str, labels: &[&str]) -> Value {
        json!({
            "contentClassificationLabels": labels.iter().map(|l| json!({ "localizedName": l })).collect::<Vec<_>>(),
            "contentClassificationLabelPolicyProperties": {
                "contentGateProperties": { "contentGate": gate },
                "signPostProperties": { "signPost": sign }
            }
        })
    }

    #[test]
    fn parse_like_mark_gate() {
        let plain = parse_gate_info(&item("CONTENT_GATE_NOT_REQUIRED", "SIGN_POST_TYPE_NONE", &[]));
        assert!(!plain.mature && !plain.restricted);
        let mature = parse_gate_info(&item("CONTENT_GATE_NOT_REQUIRED", "SIGN_POST_TYPE_MATURE", &["Mature-rated game", "Profanity or Vulgarity"]));
        assert!(mature.mature && !mature.restricted);
        assert_eq!(mature.labels, vec!["Mature-rated game", "Profanity or Vulgarity"]);
        let region = parse_gate_info(&item("CONTENT_GATE_TYPE_REGION", "", &[]));
        assert!(region.mature && region.restricted);
        // No policy at all (an offline channel's null stream).
        assert_eq!(parse_gate_info(&Value::Null), GateInfo::default());
    }

    #[test]
    fn passes_like_gate_passed() {
        let mature = GateInfo { mature: true, ..Default::default() };
        let restricted = GateInfo { mature: true, restricted: true, ..Default::default() };
        assert!(passes(&GateInfo::default(), true, false));
        assert!(passes(&mature, false, false), "warning off: mature plays at once");
        assert!(!passes(&mature, true, false), "warning on: asked first");
        assert!(passes(&mature, true, true), "asked once per channel in a run");
        assert!(!passes(&restricted, false, true), "restrictions always show");
    }

    #[test]
    fn models_like_gate_model() {
        let m = gate_model(&GateInfo { mature: true, labels: vec!["Drugs, Intoxication, or Excessive Tobacco Use".into()], ..Default::default() }, "Foo");
        assert_eq!(m.title, "Just one second...");
        assert_eq!(m.strong, "Foo's content is intended for certain audiences.");
        assert_eq!(m.labels, "It may contain: Drugs, Intoxication, or Excessive Tobacco Use");
        assert_eq!(m.bottom, "This content may not be appropriate for you to watch.");
        assert_eq!(m.buttons.iter().map(|b| b.1).collect::<Vec<_>>(), vec![Button::StartWatching, Button::GoHome]);

        let age = gate_model(&GateInfo { mature: true, restricted: true, gate: "CONTENT_GATE_TYPE_AGE_AND_REGION".into(), labels: vec!["Sexual Themes".into()] }, "Foo");
        assert_eq!(age.bottom, "Due to your age and/or region, you cannot access this stream.");
        assert_eq!(age.labels, "It may contain: Sexual Themes");
        assert_eq!(age.buttons.iter().map(|b| b.1).collect::<Vec<_>>(), vec![Button::GoHome]);

        let region = gate_model(&GateInfo { mature: true, restricted: true, gate: "CONTENT_GATE_TYPE_REGION".into(), labels: vec![] }, "Foo");
        assert_eq!(region.buttons.iter().map(|b| b.1).collect::<Vec<_>>(), vec![Button::SignIn, Button::GoHome]);

        let user = gate_model(&GateInfo { mature: true, restricted: true, gate: "CONTENT_GATE_TYPE_USER_LIMITED".into(), labels: vec!["Gambling".into()] }, "Foo");
        assert_eq!(user.title, "Content Restricted");
        assert_eq!(user.strong, "You've limited your viewing of this type of content.");
        assert_eq!(user.labels, "", "an account's limits name no labels");
        assert_eq!(user.buttons.iter().map(|b| b.1).collect::<Vec<_>>(), vec![Button::WatchAnyway, Button::GoHome]);

        let unknown = gate_model(&GateInfo { mature: true, restricted: true, gate: "CONTENT_GATE_TYPE_NEW".into(), labels: vec![] }, "Foo");
        assert_eq!(unknown.buttons.iter().map(|b| b.1).collect::<Vec<_>>(), vec![Button::GoHome]);
    }

    #[test]
    fn classify_like_session() {
        let sub = r#"[{"type":"error","error":"Unauthorized","error_code":"unauthorized_entitlements","url":""}]"#;
        assert_eq!(usher_code(sub), "unauthorized_entitlements");
        assert_eq!(classify_usher(403, sub, false), Failure::SubOnly);
        assert_eq!(classify_usher(403, r#"[{"error_code":"vod_manifest_restricted"}]"#, false), Failure::SubOnly);
        assert_eq!(classify_usher(403, r#"[{"error_code":"geoblocked"}]"#, true), Failure::Forbidden);
        // Deliberate deviation from bolli: an unexplained 403 is a refusal (Go Back), not a
        // reloadable stream error — reloading a permanent refusal loops forever.
        assert_eq!(classify_usher(403, "", false), Failure::Forbidden);
        assert_eq!(classify_usher(404, "", false), Failure::Offline);
        assert_eq!(classify_usher(502, "", false), Failure::Network);
        let e = anyhow::anyhow!("HTTP 403: {}", &sub[..82]);
        assert_eq!(classify_error(&e, false), Failure::SubOnly, "a cut body still reads");
        assert_eq!(classify_error(&anyhow::anyhow!("VOD 1 is forbidden for this viewer"), false), Failure::Forbidden);
        assert_eq!(classify_error(&anyhow::anyhow!("offline or no token for x (popout/lg_web_tv)"), false), Failure::Offline);
        assert_eq!(classify_error(&anyhow::anyhow!("Dns Failed: lookup"), false), Failure::Network);
        assert_eq!(classify_error(&anyhow::anyhow!("CONNECTION reset"), false), Failure::Network);
        assert_eq!(classify_error(&anyhow::anyhow!("TimedOut waiting for response"), false), Failure::Network);
        assert_eq!(classify_error(&anyhow::anyhow!("HTTP 403: {{\"error_code\":\"vod_manifest_restricted\"}}"), false), Failure::SubOnly);
        // Bare status, no ": body" suffix: classified by status alone.
        assert_eq!(classify_error(&anyhow::anyhow!("HTTP 502"), false), Failure::Network);
        assert_eq!(classify_error(&anyhow::anyhow!("HTTP 500"), false), Failure::Network);
        assert_eq!(classify_error(&anyhow::anyhow!("HTTP 404"), false), Failure::Offline);
        assert_eq!(classify_error(&anyhow::anyhow!("HTTP 403"), false), Failure::Forbidden);
        assert_eq!(failure_prompt(Failure::SubOnly, true, "Foo").0, "Subscribers Only");
        assert!(failure_prompt(Failure::Stream, false, "Foo").2);
    }
}
