//! Past broadcast (VOD) chat comments and replay scheduler, ported from bolli-twitch:
//! `src/twitch/api/comments.ts` and `src/twitch/chat/replay.ts`.
//!
//! Comments are converted directly into [`crate::chatmsg::ChatMessage`] using the same
//! [`crate::chatmsg::segment_text`] pipeline as live chat (Twitch emotes + 7TV/BTTV/FFZ word
//! emotes + links + readable username colors + badges), so the live chat UI renders VOD replay
//! messages unchanged.

use crate::chatmsg::{readable_color, segment_text, valid_color, Badge, ChatMessage, DEFAULT_COLOR};
use crate::emotes::Emote;
use crate::twitch::Twitch;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

/// Bolli `chat/replay.ts` timing & threshold constants.
pub const TICK_MS: u64 = 500;
/// Seconds of messages held ahead of the video before the next page is requested.
pub const AHEAD_S: f64 = 15.0;
/// Seconds before a jump/start position whose messages are shown at once.
pub const BEFORE_S: f64 = 20.0;
/// Position delta (backward, or ahead of expected playback) treated as a seek/jump.
pub const JUMP_S: f64 = 5.0;
/// Retry delay after a failed page request.
pub const RETRY_MS: u64 = 5_000;
/// Minimum interval between end-of-chat polls for an in-progress live recording (`growing`).
pub const GROWING_MS: u64 = 10_000;
/// Maximum consecutive failed page requests before pausing until the next jump.
pub const TRIES: u32 = 3;
/// Number of already-handed-over comments kept before trimming the front of the buffer.
const TRIM_THRESHOLD: usize = 200;

/// Exact bolli `api/comments.ts` GQL query.
pub const VIDEO_COMMENTS_QUERY: &str = "query VideoComments($id: ID!, $offset: Int, $cursor: Cursor) { video(id: $id) { comments(contentOffsetSeconds: $offset, after: $cursor) { edges { cursor node { id createdAt contentOffsetSeconds commenter { id login displayName } message { fragments { text emote { emoteID } } userBadges { setID version } userColor } } } pageInfo { hasNextPage } } } }";

/// Where to ask a page of VOD comments from: a second offset in the video, or a cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommentFrom {
    Offset(u64),
    Cursor(String),
}

/// One VOD chat message and the video offset (in seconds) it was sent at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VodComment {
    pub at: u64,
    pub message: ChatMessage,
}

/// One page of VOD comments in video order, plus the cursor for the next page (`None` at end).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentPage {
    pub comments: Vec<VodComment>,
    pub next: Option<String>,
}

/// Fetches one page of VOD comments from Twitch GQL (`api/comments.ts` `videoComments`).
pub fn video_comments(
    tw: &Twitch,
    video_id: &str,
    login: &str,
    from: &CommentFrom,
    third_party: &HashMap<String, Emote>,
) -> anyhow::Result<CommentPage> {
    let mut vars = Map::new();
    vars.insert("id".into(), json!(video_id));
    match from {
        CommentFrom::Cursor(c) if !c.is_empty() => {
            vars.insert("cursor".into(), json!(c));
        }
        CommentFrom::Cursor(_) => {
            vars.insert("offset".into(), json!(0));
        }
        CommentFrom::Offset(s) => {
            vars.insert("offset".into(), json!(s));
        }
    }
    let data = tw.gql(VIDEO_COMMENTS_QUERY, Value::Object(vars), true)?;
    Ok(parse_comments_page(&data, login, third_party))
}

/// Parses the `data` object returned by [`VIDEO_COMMENTS_QUERY`] into a [`CommentPage`].
pub fn parse_comments_page(
    data: &Value,
    login: &str,
    third_party: &HashMap<String, Emote>,
) -> CommentPage {
    let page = &data["video"]["comments"];
    let edges = page["edges"].as_array();
    let mut comments = Vec::new();
    let mut last_cursor = None;

    if let Some(edges) = edges {
        for edge in edges {
            if let Some(c) = edge["cursor"].as_str().filter(|s| !s.is_empty()) {
                last_cursor = Some(c.to_string());
            }
            if let Some(comment) = comment_of(&edge["node"], login, third_party) {
                comments.push(comment);
            }
        }
    }

    let has_next = page["pageInfo"]["hasNextPage"].as_bool().unwrap_or(false);
    let next = if has_next { last_cursor } else { None };
    CommentPage { comments, next }
}

/// Converts one GQL comment node into a [`VodComment`] carrying a [`ChatMessage`] (`comments.ts`
/// `commentOf`). Returns `None` when the sender was removed or the message has no text.
pub fn comment_of(
    node: &Value,
    channel_login: &str,
    third_party: &HashMap<String, Emote>,
) -> Option<VodComment> {
    let by = node.get("commenter")?;
    let sender_login = by["login"].as_str().filter(|s| !s.is_empty())?;
    let message = node.get("message")?;
    let at = node["contentOffsetSeconds"].as_u64()?;

    // Reconstruct full text and IRC-style `emotes` code-point spans so `chatmsg::segment_text`
    // handles Twitch emotes, 7TV/BTTV/FFZ word emotes and links identically to live chat.
    let mut raw_text = String::new();
    let mut cp_pos = 0usize;
    let mut spans: HashMap<String, Vec<(usize, usize)>> = HashMap::new();
    let mut order: Vec<String> = Vec::new();

    if let Some(fragments) = message["fragments"].as_array() {
        for frag in fragments {
            let words = frag["text"].as_str().unwrap_or("");
            let len_cp = words.chars().count();
            if let Some(emote_id) = frag["emote"]["emoteID"].as_str().filter(|s| !s.is_empty()) {
                if len_cp > 0 {
                    let entry = spans.entry(emote_id.to_string()).or_insert_with(|| {
                        order.push(emote_id.to_string());
                        Vec::new()
                    });
                    entry.push((cp_pos, cp_pos + len_cp - 1));
                }
            }
            raw_text.push_str(words);
            cp_pos += len_cp;
        }
    }

    if raw_text.is_empty() {
        return None;
    }

    let (is_action, text) = if let Some(inner) = raw_text.strip_prefix("\u{1}ACTION ") {
        (true, inner.strip_suffix('\u{1}').unwrap_or(inner))
    } else {
        (false, raw_text.as_str())
    };

    const ACTION_PREFIX_CP: usize = 8; // "\u{1}ACTION "
    let emotes_tag = order
        .iter()
        .filter_map(|id| {
            let list: Vec<String> = spans
                .get(id)?
                .iter()
                .filter_map(|&(s, e)| {
                    if is_action {
                        (e >= ACTION_PREFIX_CP).then(|| format!("{}-{}", s.saturating_sub(ACTION_PREFIX_CP), e - ACTION_PREFIX_CP))
                    } else {
                        Some(format!("{s}-{e}"))
                    }
                })
                .collect();
            (!list.is_empty()).then(|| format!("{id}:{}", list.join(",")))
        })
        .collect::<Vec<_>>()
        .join("/");

    let badges = message["userBadges"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|b| {
                    let set_id = b["setID"].as_str().filter(|s| !s.is_empty())?;
                    let version = b["version"].as_str().filter(|s| !s.is_empty())?;
                    Some(Badge { set_id: set_id.to_string(), version: version.to_string() })
                })
                .collect()
        })
        .unwrap_or_default();

    let display_name = {
        let d = by["displayName"].as_str().unwrap_or("").trim();
        if d.is_empty() { sender_login.to_string() } else { d.to_string() }
    };
    let shown_name = if display_name.to_lowercase() != sender_login.to_lowercase() {
        format!("{display_name} ({sender_login})")
    } else {
        display_name.clone()
    };

    let raw_color = message["userColor"].as_str().and_then(valid_color);
    let color = readable_color(raw_color.as_deref().unwrap_or(""));
    let action_color = is_action.then(|| raw_color.clone().unwrap_or_else(|| DEFAULT_COLOR.to_string()));
    let parts = segment_text(text, &emotes_tag, third_party);

    let msg = ChatMessage {
        id: node["id"].as_str().unwrap_or_default().to_string(),
        channel: channel_login.trim_start_matches('#').to_lowercase(),
        login: sender_login.to_string(),
        display_name,
        shown_name,
        color,
        raw_color,
        badges,
        parts,
        is_action,
        action_color,
        reply: None,
        bits: None,
        user_id: by["id"].as_str().filter(|s| !s.is_empty()).map(str::to_string),
        tmi_sent_ts: node["createdAt"].as_str().map(crate::favorites::parse_iso_ms).filter(|&t| t > 0),
    };

    Some(VodComment { at, message: msg })
}

// ---------------------------------------------------------------------------
// Pure VOD chat replay state machine (`chat/replay.ts`)
// ---------------------------------------------------------------------------

/// A page request emitted by [`ChatReplay::tick`]. Pass `run` and `start_from` back into
/// [`ChatReplay::on_page`] (or [`ChatReplay::on_error`]) when the request finishes.
#[derive(Debug, Clone, PartialEq)]
pub struct FetchRequest {
    pub run: u64,
    pub from: CommentFrom,
    /// Set on the initial page after a start or jump (`from >= 0` in bolli `replay.ts`).
    pub start_from: Option<f64>,
}

/// Output of one [`ChatReplay::tick`] call.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplayStep {
    /// True when a seek/jump cleared the buffer; the chat panel should clear its messages.
    pub reset: bool,
    /// Messages whose offset is now `<= pos_s`, in order, to append to the panel.
    pub due: Vec<VodComment>,
    /// Next page to fetch asynchronously, if needed.
    pub fetch: Option<FetchRequest>,
}

/// Pure, time-driven VOD chat replay engine (exact port of bolli `chat/replay.ts`).
#[derive(Debug, Clone)]
pub struct ChatReplay {
    held: Vec<VodComment>,
    index: usize,
    started: bool,
    next: Option<String>,
    last_at: Option<f64>,
    handed_to: f64,
    aim: Option<f64>,
    looked_at_ms: u64,
    complete: bool,
    asking: bool,
    run: u64,
    fails: u32,
    retry_at_ms: u64,
    growing: bool,
    again_at_ms: u64,
}

impl ChatReplay {
    pub fn new(growing: bool) -> Self {
        Self {
            held: Vec::new(),
            index: 0,
            started: false,
            next: None,
            last_at: None,
            handed_to: 0.0,
            aim: None,
            looked_at_ms: 0,
            complete: false,
            asking: false,
            run: 0,
            fails: 0,
            retry_at_ms: 0,
            growing,
            again_at_ms: 0,
        }
    }

    /// Starts (or restarts) replay for a new video (`growing = true` for a live stream rewound).
    pub fn open(&mut self, growing: bool) {
        self.growing = growing;
        self.drop_state();
    }

    /// Mirrors `running(false)`: holds buffered comments, forgets `last_at` so a seek while
    /// paused is detected against `handed_to` / `aim` on the next tick.
    pub fn pause(&mut self) {
        self.last_at = None;
    }

    /// Clears everything held and invalidates in-flight fetches.
    pub fn reset(&mut self) {
        self.drop_state();
    }

    pub fn is_started(&self) -> bool {
        self.started
    }

    pub fn is_asking(&self) -> bool {
        self.asking
    }

    pub fn run_id(&self) -> u64 {
        self.run
    }

    pub fn held_len(&self) -> usize {
        self.held.len()
    }

    fn drop_state(&mut self) {
        self.run += 1;
        self.held.clear();
        self.index = 0;
        self.started = false;
        self.handed_to = 0.0;
        self.aim = None;
        self.next = None;
        self.complete = false;
        self.asking = false;
        self.fails = 0;
        self.retry_at_ms = 0;
        self.again_at_ms = 0;
    }

    fn may_ask(&self, now_ms: u64) -> bool {
        self.fails < TRIES && now_ms >= self.retry_at_ms
    }

    /// Advances the replay state for video position `pos_s` (seconds) at wall-clock `now_ms`.
    pub fn tick(&mut self, pos_s: f64, now_ms: u64) -> ReplayStep {
        let mut reset = false;
        let was = match self.last_at {
            Some(last) => Some(last),
            None if self.started => Some(self.handed_to),
            None => self.aim,
        };
        let played = match self.last_at {
            Some(_) => now_ms.saturating_sub(self.looked_at_ms) as f64 / 1_000.0,
            None => 0.0,
        };
        if let Some(was) = was {
            if pos_s < was - JUMP_S || pos_s > was + played + JUMP_S {
                self.drop_state();
                reset = true;
            }
        }
        self.last_at = Some(pos_s);
        self.looked_at_ms = now_ms;

        let end = self.held.last().map(|c| c.at as f64).unwrap_or(-1.0);

        if !self.started {
            let fetch = if !self.asking && self.may_ask(now_ms) {
                let offset = (pos_s - BEFORE_S).max(0.0).floor() as u64;
                Some(self.begin_fetch(CommentFrom::Offset(offset), Some(pos_s)))
            } else {
                None
            };
            return ReplayStep { reset, due: Vec::new(), fetch };
        }

        let due = self.hand_over(pos_s);
        let mut fetch = None;

        if !self.complete && !self.asking && (end - pos_s) < AHEAD_S && self.may_ask(now_ms) {
            if let Some(cursor) = self.next.clone() {
                fetch = Some(self.begin_fetch(CommentFrom::Cursor(cursor), None));
            }
        } else if self.complete
            && self.growing
            && !self.asking
            && pos_s > end
            && now_ms >= self.again_at_ms
            && self.may_ask(now_ms)
        {
            self.again_at_ms = now_ms + GROWING_MS;
            let offset = end.max(pos_s - BEFORE_S).max(0.0).floor() as u64;
            fetch = Some(self.begin_fetch(CommentFrom::Offset(offset), None));
        }

        ReplayStep { reset, due, fetch }
    }

    fn begin_fetch(&mut self, from: CommentFrom, start_from: Option<f64>) -> FetchRequest {
        self.asking = true;
        if let Some(from_s) = start_from {
            self.aim = Some(from_s);
        }
        FetchRequest { run: self.run, from, start_from }
    }

    /// Delivers a fetched page back to the replay engine (`replay.ts` `take`).
    /// Returns any comments that are immediately due (non-empty after an initial start/jump page).
    pub fn on_page(
        &mut self,
        run: u64,
        page: CommentPage,
        start_from: Option<f64>,
        current_pos_s: f64,
    ) -> Vec<VodComment> {
        if run != self.run {
            return Vec::new();
        }
        self.asking = false;
        self.fails = 0;

        let last_at = self.held.last().map(|c| c.at);
        let mut had_at_last: HashSet<String> = HashSet::new();
        if let Some(last) = last_at {
            for c in self.held.iter().rev() {
                if c.at != last {
                    break;
                }
                had_at_last.insert(c.message.id.clone());
            }
        }

        for c in page.comments {
            let keep = match last_at {
                None => true,
                Some(last) => c.at > last || (c.at == last && !had_at_last.contains(&c.message.id)),
            };
            if keep {
                self.held.push(c);
            }
        }

        self.complete = page.next.is_none();
        self.next = page.next;

        if let Some(from_s) = start_from {
            let floor_s = from_s - BEFORE_S;
            while self.index < self.held.len() && (self.held[self.index].at as f64) < floor_s {
                self.index += 1;
            }
            self.started = true;
            return self.hand_over(from_s.max(current_pos_s));
        }
        Vec::new()
    }

    /// Records a failed page request (`replay.ts` rejection handler).
    pub fn on_error(&mut self, run: u64, now_ms: u64) {
        if run != self.run {
            return;
        }
        self.asking = false;
        self.fails += 1;
        self.retry_at_ms = now_ms + RETRY_MS;
    }

    fn hand_over(&mut self, pos_s: f64) -> Vec<VodComment> {
        let mut due = Vec::new();
        while self.index < self.held.len() && (self.held[self.index].at as f64) <= pos_s {
            due.push(self.held[self.index].clone());
            self.index += 1;
        }
        self.handed_to = pos_s;
        if self.index > TRIM_THRESHOLD && self.held.len() > 1 {
            let cut = self.index.min(self.held.len() - 1);
            self.held.drain(..cut);
            self.index -= cut;
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chatmsg::{EmoteProvider, Segment};
    use crate::emotes::Provider;

    fn mk_comment(id: &str, at: u64, text: &str) -> VodComment {
        VodComment {
            at,
            message: ChatMessage {
                id: id.into(),
                channel: "chan".into(),
                login: "user".into(),
                display_name: "User".into(),
                shown_name: "User".into(),
                color: DEFAULT_COLOR.into(),
                raw_color: None,
                badges: Vec::new(),
                parts: vec![Segment::Text(text.into())],
                is_action: false,
                action_color: None,
                reply: None,
                bits: None,
                user_id: None,
                tmi_sent_ts: None,
            },
        }
    }

    #[test]
    fn parse_real_vod_comments_fixture_with_twitch_and_third_party_emotes() {
        let raw: Value = serde_json::from_str(include_str!("../tests/fixtures/vod_comments_real.json")).unwrap();
        let mut third = HashMap::new();
        third.insert(
            "KEKW".to_string(),
            Emote {
                url: "https://cdn.7tv.app/emote/kekw/2x.webp".into(),
                animated: false,
                provider: Provider::SevenTv,
            },
        );

        let page = parse_comments_page(&raw, "channel_d", &third);
        assert!(!page.comments.is_empty());
        assert!(page.next.is_some(), "fixture pageInfo.hasNextPage is true");

        // Verify timestamps are monotonically non-decreasing around ~600s and fields are populated.
        let first = &page.comments[0];
        assert_eq!(first.message.channel, "channel_d");
        assert!(!first.message.login.is_empty());
        assert!(!first.message.id.is_empty());
        assert!(first.message.tmi_sent_ts.is_some());
        assert!(first.at >= 580 && first.at <= 620);

        // Verify synthetic comment combining Twitch fragment emote + 7TV word emote + emoji offset.
        let node = json!({
            "id": "c-emote-1",
            "createdAt": "2026-11-27T18:36:34.017Z",
            "contentOffsetSeconds": 605,
            "commenter": { "id": "42", "login": "alice", "displayName": "アリス" },
            "message": {
                "fragments": [
                    { "text": "🔥 ", "emote": null },
                    { "text": "Kappa", "emote": { "emoteID": "25" } },
                    { "text": " KEKW", "emote": null }
                ],
                "userBadges": [
                    { "setID": "subscriber", "version": "12" },
                    { "setID": "premium", "version": "1" }
                ],
                "userColor": "#111111"
            }
        });
        let c = comment_of(&node, "channel_d", &third).unwrap();
        assert_eq!(c.at, 605);
        assert_eq!(c.message.shown_name, "アリス (alice)");
        assert_eq!(c.message.color, "#7a7a7a"); // dark color lifted by readable_color
        assert_eq!(c.message.badges.len(), 2);
        assert_eq!(c.message.badges[0].key(), "subscriber/12");
        assert!(matches!(&c.message.parts[0], Segment::Text(t) if t == "🔥 "));
        assert!(matches!(&c.message.parts[1], Segment::Emote(e) if e.provider == EmoteProvider::Twitch && e.twitch_id.as_deref() == Some("25")));
        assert!(matches!(&c.message.parts[2], Segment::Text(t) if t == " "));
        assert!(matches!(&c.message.parts[3], Segment::Emote(e) if e.provider == EmoteProvider::SevenTv && e.name == "KEKW"));
        assert_eq!(c.message.tmi_sent_ts, Some(1_795_804_594_017));
    }

    #[test]
    fn replay_advances_requests_ahead_and_deduplicates_page_boundary() {
        let mut r = ChatReplay::new(false);
        // 1. Initial tick at 600s asks offset 600 - BEFORE_S (580).
        let s0 = r.tick(600.0, 1_000);
        assert!(!s0.reset);
        assert!(s0.due.is_empty());
        let f0 = s0.fetch.expect("initial fetch");
        assert_eq!(f0.from, CommentFrom::Offset(580));
        assert_eq!(f0.start_from, Some(600.0));

        // 2. Page arrives with messages from 575 (too old), 585..612.
        let p0 = CommentPage {
            comments: vec![
                mk_comment("old", 575, "skip me"),
                mk_comment("m1", 585, "in before window"),
                mk_comment("m2", 600, "at 600"),
                mk_comment("m3", 605, "at 605"),
                mk_comment("m4", 612, "at 612"),
            ],
            next: Some("cur1".into()),
        };
        let due0 = r.on_page(f0.run, p0, f0.start_from, 600.0);
        let ids: Vec<&str> = due0.iter().map(|c| c.message.id.as_str()).collect();
        assert_eq!(ids, vec!["m1", "m2"]);

        // 3. Advancing to 605s hands over m3 and triggers next cursor fetch (612 - 605 = 7 < AHEAD_S=15).
        let s1 = r.tick(605.0, 6_000);
        assert!(!s1.reset);
        assert_eq!(s1.due.len(), 1);
        assert_eq!(s1.due[0].message.id, "m3");
        let f1 = s1.fetch.expect("should fetch next page ahead");
        assert_eq!(f1.from, CommentFrom::Cursor("cur1".into()));
        assert_eq!(f1.start_from, None);

        // 4. Next page overlaps m4 at 612 (duplicate id) and adds m5 at 612 + m6 at 635.
        let p1 = CommentPage {
            comments: vec![
                mk_comment("m4", 612, "dup"),
                mk_comment("m5", 612, "same sec new id"),
                mk_comment("m6", 635, "later"),
            ],
            next: Some("cur2".into()),
        };
        let due1 = r.on_page(f1.run, p1, f1.start_from, 606.0);
        assert!(due1.is_empty());

        // 5. Advance to 612s -> m4 once and m5 once; end=635 -> 635 - 612 = 23 >= AHEAD_S, no fetch yet.
        let s2 = r.tick(612.0, 13_000);
        let ids2: Vec<&str> = s2.due.iter().map(|c| c.message.id.as_str()).collect();
        assert_eq!(ids2, vec!["m4", "m5"]);
        assert!(s2.fetch.is_none());
    }

    #[test]
    fn paused_wall_time_does_not_hide_a_forward_seek() {
        let mut r = ChatReplay::new(false);
        let first = r.tick(100.0, 0).fetch.unwrap();
        r.pause();
        let resumed = r.tick(130.0, 60_000);
        assert!(resumed.reset);
        let fetch = resumed.fetch.unwrap();
        assert_eq!(fetch.from, CommentFrom::Offset(110));
        assert_ne!(fetch.run, first.run);
    }

    #[test]
    fn replay_handles_backward_and_forward_jumps_and_ignores_stale_runs() {
        let mut r = ChatReplay::new(false);
        let f0 = r.tick(100.0, 0).fetch.unwrap();
        r.on_page(
            f0.run,
            CommentPage {
                comments: vec![mk_comment("a", 95, "hi"), mk_comment("b", 120, "later")],
                next: Some("c1".into()),
            },
            f0.start_from,
            100.0,
        );

        // Stationary position is NOT a jump.
        let stay = r.tick(100.0, 500);
        assert!(!stay.reset);

        // Jump backward by > JUMP_S (100 -> 90): resets and asks from 90 - 20 = 70.
        let back = r.tick(90.0, 1_000);
        assert!(back.reset);
        let f_back = back.fetch.unwrap();
        assert_eq!(f_back.from, CommentFrom::Offset(70));
        assert_ne!(f_back.run, f0.run);

        // Stale page from old run is ignored.
        let stale = r.on_page(
            f0.run,
            CommentPage { comments: vec![mk_comment("stale", 85, "old")], next: None },
            f0.start_from,
            90.0,
        );
        assert!(stale.is_empty());
        assert!(r.is_asking());

        // Deliver valid page for f_back, then jump forward past played + JUMP_S (90 -> 250 in 0.5s).
        r.on_page(
            f_back.run,
            CommentPage { comments: vec![mk_comment("k", 88, "ok")], next: None },
            f_back.start_from,
            90.0,
        );
        let fwd = r.tick(250.0, 1_500);
        assert!(fwd.reset);
        let f_fwd = fwd.fetch.unwrap();
        assert_eq!(f_fwd.from, CommentFrom::Offset(230));
    }

    #[test]
    fn replay_retries_three_times_and_growing_polls_again_after_interval() {
        let mut r = ChatReplay::new(true);
        let mut t = 0u64;
        for attempt in 0..TRIES {
            let step = r.tick(50.0, t);
            let f = step.fetch.unwrap_or_else(|| panic!("attempt {attempt} should fetch"));
            r.on_error(f.run, t + 100);
            // Before RETRY_MS elapses, should NOT fetch.
            assert!(r.tick(50.0, t + 1_000).fetch.is_none());
            t += RETRY_MS + 200;
        }
        // After TRIES failures, stops asking until a jump.
        assert!(r.tick(50.0, t + 60_000).fetch.is_none());

        // Jump resets retry budget and succeeds with an empty-next ("complete") page.
        let f = r.tick(100.0, t + 60_500).fetch.expect("jump resets tries");
        r.on_page(
            f.run,
            CommentPage { comments: vec![mk_comment("e", 99, "end")], next: None },
            f.start_from,
            100.0,
        );
        // Growing VOD: once position passes last comment (99), asks again from offset 99, then waits GROWING_MS.
        let g1 = r.tick(101.0, t + 61_500);
        let fg = g1.fetch.expect("growing asks for new comments");
        assert_eq!(fg.from, CommentFrom::Offset(99));
        r.on_page(fg.run, CommentPage { comments: Vec::new(), next: None }, None, 101.0);
        assert!(r.tick(102.0, t + 62_500).fetch.is_none(), "throttled by GROWING_MS");
        assert!(r.tick(112.0, t + 72_500).fetch.is_some(), "allowed after GROWING_MS");
    }

    #[test]
    fn vod_action_comment_keeps_emote_offsets_aligned() {
        let node = serde_json::json!({
            "id": "c1", "contentOffsetSeconds": 10,
            "commenter": { "id": "1", "login": "viewer1", "displayName": "viewer1" },
            "message": {
                "fragments": [
                    { "text": "\u{1}ACTION hello " },
                    { "text": "Kappa", "emote": { "emoteID": "25" } },
                    { "text": "\u{1}" }
                ],
                "userBadges": [], "userColor": "#FF0000"
            }
        });
        let ev = comment_of(&node, "ch", &HashMap::new()).unwrap();
        assert!(ev.message.is_action);
        assert!(ev.message.parts.iter().any(|p| matches!(p, Segment::Emote(e) if e.name == "Kappa")));
    }
}
