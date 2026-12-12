//! The live player's chat (bolli chat/panel.ts, Twitch's TV app): 480 wide at the right of the 1440-wide video,
//! "Welcome to the chat room!" first, the rows from the top and, once they fill the panel, the newest at the
//! bottom. The IRC client (ot_core::chat::ChatClient, guest: read only) and the channel's 7TV/BTTV/FFZ emotes run
//! on a worker; deleted messages and timed-out users' lines go away as Twitch says (CLEARMSG, CLEARCHAT).
//! Emoji are Twemoji pictures. Where it goes and how it looks are the live chat settings (bolli chat-choice.ts,
//! chat-settings.ts: `Look`, `chatlayout`): Twitch's column at either side, rows over the video (one panel, bubbles or
//! the text alone), a strip as a band, a ticker or one message at a time; its size, times, senders' pictures, old
//! messages fading, and each kind of emote as a picture, as its word or left out.

use crate::chatlayout::{self, ChatLayout, Flow, Rect};
use crate::prefs::{ChatBackground, ChatEmotesMode, EmoteDisplay, Prefs};
use crate::ui::gfx::{alpha, rgba, Color, Gfx};
use crate::ui::images::Images;
use crate::ui::text::{Text, Weight};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Instant;
use ot_core::emotes::EmoteKind;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{channel, sync_channel, Receiver, Sender, SyncSender};
use std::sync::Arc;
use ot_core::chat::{ChatClient, ClientEvent};
use ot_core::chatmsg::{ChatEvent, ChatMessage, Segment};
use ot_core::i18n::tr;

const PAD: f32 = 20.0;
const PX: i32 = 22;
const LINE_H: f32 = 32.0;
const EMOTE_H: f32 = 30.0;
/// bolli types.ts KEPT
const KEPT: usize = 150;
// Backpressure applies only to the chat producer. Keep moderation and
// messages in order without letting a burst monopolize the UI thread.
const UPDATES_PER_TICK: usize = 32;
const QUEUED_UPDATES: usize = 4 * UPDATES_PER_TICK;
const MAX_AVATARS: usize = 2000;
const MAX_AVATAR_PENDING: usize = 500;

const WELCOME: &str = "Welcome to the chat room!";

#[derive(Clone)]
enum Part {
    Text(String),
    /// Always a picture (Twemoji).
    Emoji(Arc<str>),
    Emote { url: Arc<str>, name: String, kind: EmoteKind },
}

#[derive(Clone)]
struct Line {
    id: String,
    login: String,
    name: String,
    color: Color,
    /// The sender's badges' pictures (bolli assets.ts), drawn before the name.
    badges: Vec<Arc<str>>,
    parts: Vec<Part>,
    /// A notice of Twitch's (subs, raids, the welcome), drawn muted without a name.
    system: bool,
    /// The sender's user id (their picture), when sent (ms: Twitch's tmi-sent-ts) and when it came (fading).
    user: String,
    at: u64,
    came: Instant,
    /// Its place in the order lines came (strips take them by it).
    seq: usize,
}

impl Line {
    /// A notice of Twitch's or the app's own, muted, without a name.
    fn system(text: &str) -> Line {
        Line {
            id: String::new(),
            login: String::new(),
            name: String::new(),
            color: 0,
            badges: Vec::new(),
            parts: if text.is_empty() { Vec::new() } else { vec![Part::Text(text.into())] },
            system: true,
            user: String::new(),
            at: now_ms(),
            came: Instant::now(),
            seq: 0,
        }
    }
}

enum Up {
    Line(Line),
    CanSend(bool),
    Delete(String),
    Clear(Option<String>),
    /// Senders' pictures (user id -> address, '' none).
    Avatars(HashMap<String, String>),
}

/// What a line looks like at the panel's width: runs of text and emotes per row.
enum Item {
    Text(String, f32, Color, Weight, i32),
    /// An emote, emoji or badge: address, x, width, height.
    Pic(Arc<str>, f32, f32, f32),
    /// The sender's picture: user id, x, size.
    Avatar(String, f32, f32),
}

struct Shown {
    line: Line,
    rows: Vec<Vec<Item>>,
    /// Its widest row.
    width: f32,
    /// Laid out with emotes not loaded yet (their width guessed): laid out again once they come.
    guessed: bool,
    measured_at: Option<u64>,
}

/// Walk only the newest drawable strip messages. A hidden/empty message
/// consumes no row, and an already ticked message cannot be picked again.
fn strip_window(shown: &mut VecDeque<Shown>, count: usize, after: Option<usize>, mut measure: impl FnMut(&mut Shown)) -> usize {
    let mut taken = 0;
    let mut first = shown.len();
    for (i, line) in shown.iter_mut().enumerate().rev() {
        if after.is_some_and(|last| line.line.seq <= last) { break; }
        measure(line);
        if line.rows.is_empty() { continue; }
        first = i;
        taken += 1;
        if taken == count { break; }
    }
    first
}

/// Walk back only as far as the panel can show. A side column allows one clipped
/// message at the top, while an overlay only shows whole messages.
fn visible_window(
    shown: &mut VecDeque<Shown>,
    height: f32,
    line_height: f32,
    gap: f32,
    column: bool,
    mut measure: impl FnMut(&mut Shown),
) -> (usize, f32) {
    let mut need = 0.0;
    let mut first = shown.len();
    for (i, line) in shown.iter_mut().enumerate().rev() {
        measure(line);
        if line.rows.is_empty() {
            first = i;
            continue;
        }
        let h = line.rows.len() as f32 * line_height + gap;
        if !column && need + h > height {
            break;
        }
        need += h;
        first = i;
        if need > height {
            break;
        }
    }
    (first, need)
}

pub struct ChatPanel {
    stop: Arc<AtomicBool>,
    rx: Receiver<Up>,
    out: Sender<String>,
    /// Whether this account can post to the chat from the TV (its token has chat:edit); None while asked.
    pub can_send: Option<bool>,
    /// A past broadcast's chat (bolli chat/replay.ts): the video's position (ms) and whether it plays.
    replay: Option<(Arc<AtomicU64>, Arc<AtomicBool>)>,
    shown: VecDeque<Shown>,
    pub channel: String,
    /// Senders' pictures known, and whether the look shows them (the worker asks for them only then).
    avatars: HashMap<String, String>,
    want_avatars: Arc<AtomicBool>,
    key: Option<LayoutKey>,
    seq: usize,
    ticker: Ticker,
    /// The last message a ticker took; one at a time: the one showing and since when.
    ticked: usize,
    one: Option<(usize, Instant)>,
    last_draw: Instant,
    static_view: bool,
}

impl ChatPanel {
    fn new(stop: Arc<AtomicBool>, rx: Receiver<Up>, out: Sender<String>, channel: &str) -> ChatPanel {
        ChatPanel {
            stop,
            rx,
            out,
            can_send: None,
            replay: None,
            shown: VecDeque::new(),
            channel: channel.to_string(),
            avatars: HashMap::new(),
            want_avatars: Arc::new(AtomicBool::new(false)),
            key: None,
            seq: 0,
            ticker: Ticker::default(),
            ticked: 0,
            one: None,
            last_draw: Instant::now(),
            static_view: false,
        }
    }
}

/// Senders' pictures asked for on a chat's worker (bolli chat/avatars.ts): the ids seen gathered and asked at most
/// every second, up to 100 at once, only while the look shows pictures.
struct AvatarAsker {
    want: Arc<AtomicBool>,
    pending: Vec<String>,
    seen: HashSet<String>,
    seen_order: VecDeque<String>,
    last: Instant,
}

impl AvatarAsker {
    fn new(want: Arc<AtomicBool>) -> AvatarAsker {
        AvatarAsker { want, pending: Vec::new(), seen: HashSet::new(), seen_order: VecDeque::new(), last: Instant::now() }
    }

    fn note(&mut self, user: &str) {
        if user.is_empty() || !self.want.load(Relaxed) || self.pending.len() >= MAX_AVATAR_PENDING {
            return;
        }
        if self.seen.insert(user.to_string()) {
            self.seen_order.push_back(user.to_string());
            self.pending.push(user.to_string());
            while self.seen_order.len() > MAX_AVATARS {
                if let Some(old) = self.seen_order.pop_front() {
                    self.seen.remove(&old);
                }
            }
        }
    }

    fn tick(&mut self, tw: &ot_core::twitch::Twitch, tx: &SyncSender<Up>) {
        if self.pending.is_empty() || !self.want.load(Relaxed) || self.last.elapsed().as_millis() < 1000 {
            return;
        }
        self.last = Instant::now();
        let ids: Vec<String> = self.pending.drain(..self.pending.len().min(100)).collect();
        match ot_core::emotes::avatars(tw, &ids) {
            Ok(mut m) => {
                for id in ids {
                    m.entry(id).or_default();
                }
                let _ = tx.send(Up::Avatars(m));
            }
            Err(e) => {
                crate::log(&format!("chat: avatars: {e:#}"));
                // Asked again later (bolli FAILED_MS).
                for id in &ids {
                    self.seen.remove(id);
                }
                self.seen_order.retain(|x| !ids.contains(x));
            }
        }
    }
}

fn line_of(m: ChatMessage, badges: &HashMap<String, String>, own: Option<&HashSet<String>>) -> Line {
    Line {
        id: m.id,
        login: m.login,
        name: if m.is_action { m.shown_name } else { format!("{}:", m.shown_name) },
        color: hex(&m.color),
        badges: m.badges.iter().filter_map(|b| badges.get(&format!("{}/{}", b.set_id, b.version)))
            .take(3).map(|url| Arc::from(url.as_str())).collect(),
        parts: parts_of(&m.parts, own),
        system: false,
        user: m.user_id.unwrap_or_default(),
        at: m.tmi_sent_ts.unwrap_or_else(now_ms),
        came: Instant::now(),
        seq: 0,
    }
}

fn hex(c: &str) -> Color {
    let h = c.trim_start_matches('#');
    u32::from_str_radix(h, 16).map(|v| 0xff00_0000 | (v & 0xff_ffff)).unwrap_or(rgba(239, 239, 241, 255))
}

/// A message's parts, each emote with its kind (bolli emote-kinds.ts: Twitch's own by `twitch_kind`, the rest words).
fn parts_of(segs: &[Segment], own: Option<&HashSet<String>>) -> Vec<Part> {
    let mut out = Vec::new();
    for s in segs {
        match s {
            Segment::Text(t) | Segment::Link(t) | Segment::Highlight(t) => with_emoji(t, &mut out),
            Segment::Emote(e) => {
                let kind = match &e.twitch_id {
                    Some(id) => ot_core::emotes::twitch_kind(id, &e.name, own),
                    None => EmoteKind::Word,
                };
                out.push(Part::Emote { url: Arc::from(e.url.as_str()), name: e.name.clone(), kind });
            }
        }
    }
    out
}

/// Emoji as Twemoji pictures (ot_core::emoji); text around them kept unless only spaces.
fn with_emoji(t: &str, out: &mut Vec<Part>) {
    for p in crate::ui::emoji::split(t) {
        match p {
            crate::ui::emoji::Piece::Text(x) if !x.trim().is_empty() => out.push(Part::Text(x)),
            crate::ui::emoji::Piece::Text(_) => {}
            crate::ui::emoji::Piece::Emoji(u) => out.push(Part::Emoji(u.into())),
        }
    }
}

struct ChatAssets {
    emotes: HashMap<String, ot_core::emotes::Emote>,
    badges: HashMap<String, String>,
    own: Option<HashSet<String>>,
}

/// The previous channel can still have a request in flight. Stop it between
/// stages so it cannot launch another round of downloads after a channel hop.
fn chat_assets(tw: &ot_core::twitch::Twitch, login: &str, stop: &AtomicBool) -> Option<ChatAssets> {
    if stop.load(Relaxed) { return None; }
    let id = ot_core::emotes::channel_id(tw, login);
    if stop.load(Relaxed) { return None; }
    let emotes = id.map(|id| ot_core::emotes::load(tw, &id)).unwrap_or_default();
    if stop.load(Relaxed) { return None; }
    let badges = ot_core::emotes::badges(tw, login);
    if stop.load(Relaxed) { return None; }
    let own = ot_core::emotes::own_emotes(tw, login).ok();
    (!stop.load(Relaxed)).then_some(ChatAssets { emotes, badges, own })
}

impl ChatPanel {
    /// `account`: (the viewer's login, token) to post as them; read only (a guest) without it.
    pub fn start(login: &str, account: Option<(String, String)>, notices: bool) -> ChatPanel {
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = sync_channel(QUEUED_UPDATES);
        let (out, out_rx) = channel::<String>();
        let (st, ch) = (stop.clone(), login.to_string());
        let want = Arc::new(AtomicBool::new(false));
        let mut asker = AvatarAsker::new(want.clone());
        let _ = tx.send(Up::Line(Line::system(tr(WELCOME))));
        if let Err(e) = std::thread::Builder::new()
            .name("ot-chat".into())
            .spawn(move || {
                let tw = ot_core::twitch::Twitch::new(Default::default(), None);
                let Some(ChatAssets { emotes, badges, own }) = chat_assets(&tw, &ch, &st) else { return };
                crate::log(&format!("chat: #{ch}, {} third-party emotes, {} badges, {} own emotes", emotes.len(), badges.len(), own.as_ref().map_or(0, |o| o.len())));
                // Posting needs the chat:edit scope (a sign-in from before it was asked for has not got it).
                let account = account.filter(|(_, token)| {
                    let mut tw = ot_core::twitch::Twitch::new(Default::default(), None);
                    tw.auth = Some(token.clone());
                    ot_core::auth::scopes(&tw).map(|s| s.iter().any(|x| x == "chat:edit")).unwrap_or(false)
                });
                let me = account.as_ref().map(|a| a.0.clone()).unwrap_or_default();
                if st.load(Relaxed) || tx.send(Up::CanSend(account.is_some())).is_err() { return; }
                let mut client = ChatClient::new(&ch, account);
                // Lines wait until the channel is joined (Twitch drops a PRIVMSG sent before the JOIN is done).
                let mut joined = false;
                while !st.load(Relaxed) {
                    while joined {
                        let Ok(text) = out_rx.try_recv() else { break };
                        // Twitch sends no echo of the viewer's own lines: shown here once posted.
                        let line = match client.send(&text) {
                            Ok(()) => Line { login: me.clone(), name: format!("{me}:"), color: rgba(191, 148, 255, 255), parts: parts_of(&[Segment::Text(text)], None), system: false, ..Line::system("") },
                            Err(e) => {
                                crate::log(&format!("chat: send: {e:#}"));
                                Line::system(tr("Your message could not be sent."))
                            }
                        };
                        let _ = tx.send(Up::Line(line));
                    }
                    asker.tick(&tw, &tx);
                    for ev in client.poll(&emotes) {
                        let up = match ev {
                            ClientEvent::Event(ChatEvent::Message(m)) => {
                                if let Some(u) = &m.user_id {
                                    asker.note(u);
                                }
                                Up::Line(line_of(m, &badges, own.as_ref()))
                            }
                            ClientEvent::Event(ChatEvent::UserNotice(n))
                                if !notices
                                    && matches!(
                                        n.kind,
                                        ot_core::chatmsg::NoticeKind::SubGift
                                            | ot_core::chatmsg::NoticeKind::AnonSubGift
                                            | ot_core::chatmsg::NoticeKind::SubMysteryGift
                                            | ot_core::chatmsg::NoticeKind::AnonSubMysteryGift
                                            | ot_core::chatmsg::NoticeKind::Raid
                                    ) =>
                            {
                                continue
                            }
                            ClientEvent::Event(ChatEvent::UserNotice(n)) => {
                                let mut parts = vec![Part::Text(n.system_msg.clone())];
                                parts.extend(parts_of(&n.parts, own.as_ref()));
                                Up::Line(Line { id: n.id, login: n.login, parts, ..Line::system("") })
                            }
                            ClientEvent::Event(ChatEvent::ClearMsg(c)) => Up::Delete(c.target_msg_id),
                            ClientEvent::Event(ChatEvent::ClearChat(c)) => Up::Clear(c.target_login),
                            ClientEvent::Event(ChatEvent::Joined(_)) | ClientEvent::Event(ChatEvent::RoomState(_)) => {
                                joined = true;
                                continue;
                            }
                            // Twitch's answers to the viewer (followers-only, slow mode, a line refused): shown as said.
                            ClientEvent::Event(ChatEvent::Notice(n)) if !n.message.is_empty() => {
                                crate::log(&format!("chat: notice {:?}", n.msg_id));
                                Up::Line(Line::system(&n.message))
                            }
                            ClientEvent::Disconnected(why) => {
                                joined = false;
                                crate::log(&format!("chat: {why}"));
                                continue;
                            }
                            _ => continue,
                        };
                        if tx.send(up).is_err() {
                            return;
                        }
                    }
                }
            }) {
            crate::log(&format!("chat: spawn failed: {e}"));
        }
        let mut p = ChatPanel::new(stop, rx, out, login);
        p.want_avatars = want;
        p
    }

    /// A past broadcast's chat played along with it (bolli chat/replay.ts, Neon's ot_core::vodchat::ChatReplay):
    /// every TICK_MS what is due at the video's position goes to the panel, pages asked ahead, a seek starts over.
    pub fn start_replay(video_id: &str, login: &str) -> ChatPanel {
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = sync_channel(QUEUED_UPDATES);
        let (out, _out_rx) = channel::<String>();
        let pos = Arc::new(AtomicU64::new(0));
        let playing = Arc::new(AtomicBool::new(false));
        let (st, ps, pl, vid, ch) = (stop.clone(), pos.clone(), playing.clone(), video_id.to_string(), login.to_string());
        let want = Arc::new(AtomicBool::new(false));
        let mut asker = AvatarAsker::new(want.clone());
        if let Err(e) = std::thread::Builder::new()
            .name("ot-replay".into())
            .spawn(move || {
                use ot_core::vodchat::{self, ChatReplay};
                let tw = ot_core::twitch::Twitch::new(Default::default(), None);
                let Some(ChatAssets { emotes, badges, own }) = chat_assets(&tw, &ch, &st) else { return };
                let t0 = std::time::Instant::now();
                let mut r = ChatReplay::new(false);
                r.open(false);
                while !st.load(Relaxed) {
                    std::thread::sleep(std::time::Duration::from_millis(vodchat::TICK_MS));
                    asker.tick(&tw, &tx);
                    if !pl.load(Relaxed) {
                        r.pause();
                        continue;
                    }
                    let at = ps.load(Relaxed) as f64 / 1000.0;
                    let now = t0.elapsed().as_millis() as u64;
                    let step = r.tick(at, now);
                    if step.reset {
                        let _ = tx.send(Up::Clear(None));
                    }
                    let mut due = step.due;
                    if let Some(f) = step.fetch {
                        match vodchat::video_comments(&tw, &vid, &ch, &f.from, &emotes) {
                            Ok(page) => due.extend(r.on_page(f.run, page, f.start_from, at)),
                            Err(e) => {
                                crate::log(&format!("replay: {e:#}"));
                                r.on_error(f.run, now);
                            }
                        }
                    }
                    for c in due {
                        if let Some(u) = &c.message.user_id {
                            asker.note(u);
                        }
                        if tx.send(Up::Line(line_of(c.message, &badges, own.as_ref()))).is_err() {
                            return;
                        }
                    }
                }
            }) {
            crate::log(&format!("chat: spawn failed: {e}"));
        }
        let mut p = ChatPanel::new(stop, rx, out, video_id);
        p.can_send = Some(false);
        p.replay = Some((pos, playing));
        p.want_avatars = want;
        p
    }

    /// The video's position for a replayed chat.
    pub fn set_position(&self, seconds: f64, playing: bool) {
        if let Some((p, pl)) = &self.replay {
            p.store((seconds.max(0.0) * 1000.0) as u64, Relaxed);
            pl.store(playing, Relaxed);
        }
    }

    /// Posts a line as the viewer (when `can_send`).
    pub fn send(&self, text: &str) {
        if !text.trim().is_empty() {
            let _ = self.out.send(text.to_string());
        }
    }

    /// Takes what came in (a few hundred at most: the oldest are skipped as Twitch's app does when too many come).
    pub fn tick(&mut self) {
        for _ in 0..UPDATES_PER_TICK {
            let Ok(up) = self.rx.try_recv() else { break };
            self.static_view = false;
            match up {
                Up::Line(l) => self.push(l),
                Up::Avatars(m) => {
                    self.avatars.extend(m);
                    if self.avatars.len() > MAX_AVATARS {
                        let active: HashSet<&str> = self.shown.iter().map(|s| s.line.user.as_str()).collect();
                        self.avatars.retain(|k, _| active.contains(k.as_str()));
                    }
                }
                Up::CanSend(b) => self.can_send = Some(b),
                Up::Delete(id) => self.shown.retain(|s| s.line.id != id),
                Up::Clear(Some(login)) => self.shown.retain(|s| s.line.login != login || s.line.system),
                Up::Clear(None) => self.shown.retain(|s| s.line.system && s.line.id.is_empty()),
            }
        }
    }

    pub fn can_reuse(&self) -> bool {
        self.static_view
    }
}

impl Drop for ChatPanel {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
    }
}

/// How the chat looks as Settings › Live Chat sets it (bolli chat-choice.ts `chatLayout`, `chatClasses`,
/// emote-kinds.ts `emoteShow`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Look {
    pub layout: ChatLayout,
    pub over: bool,
    pub background: ChatBackground,
    pub times: bool,
    pub avatars: bool,
    pub fade_s: u16,
    /// How each kind of emote shows: Twitch's, the channel's, other channels', word emotes.
    pub shows: [EmoteDisplay; 4],
}

impl Look {
    pub fn of(p: &Prefs, own: Option<Rect>) -> Look {
        let all = |d: EmoteDisplay| [d; 4];
        let shows = match p.chat_emotes {
            ChatEmotesMode::Pictures => all(EmoteDisplay::Pictures),
            ChatEmotesMode::Text => all(EmoteDisplay::Text),
            ChatEmotesMode::Hidden => all(EmoteDisplay::Hidden),
            ChatEmotesMode::Kinds => [p.chat_emotes_twitch, p.chat_emotes_channel, p.chat_emotes_other, p.chat_emotes_word],
        };
        Look {
            layout: chatlayout::layout(p, own),
            over: p.chat_over,
            background: p.chat_background,
            times: p.chat_times,
            avatars: p.chat_avatars,
            fade_s: p.chat_fade_secs,
            shows,
        }
    }

    fn strip(&self) -> bool {
        matches!(self.layout.flow, Flow::Ticker | Flow::Band | Flow::One)
    }

    fn needs_clock(&self) -> bool {
        self.fade_s != 0 || matches!(self.layout.flow, Flow::Ticker | Flow::One)
    }
}

/// The sizes at the look's scale (Medium: the panel's 22 px text, 32 px rows, 30 px emotes).
#[derive(Clone, Copy)]
struct Metrics {
    px: i32,
    line_h: f32,
    emote_h: f32,
    pad: f32,
}

impl Metrics {
    fn of(scale: f32) -> Metrics {
        Metrics { px: (PX as f32 * scale).round() as i32, line_h: LINE_H * scale, emote_h: EMOTE_H * scale, pad: PAD * scale }
    }
}

/// What a laid-out look was made for: another one lays the messages out again.
#[derive(Clone, Copy, PartialEq)]
struct LayoutKey {
    width: i32,
    px: i32,
    one_line: bool,
    times: bool,
    avatars: bool,
    shows: [EmoteDisplay; 4],
}

/// A strip's ticker (bolli panel.ts Ticker): the messages run across from the right at a pace, faster while more is
/// still to come; the next is taken once less than half the strip's width is still to come.
#[derive(Default)]
struct Ticker {
    items: VecDeque<(usize, f32)>,
    /// Where the first item starts, from the strip's left; and the items' length with their gaps.
    x: f32,
    length: f32,
    pace: f32,
}

const TICKER_PACE: f32 = 165.0;
const TICKER_CATCH_UP: f32 = 0.05;
const TICKER_FASTEST: f32 = 360.0;
const TICKER_GAP: f32 = 72.0;
/// One at a time: each message shows at least this long (bolli ONE_MS).
const ONE_MS: u128 = 3000;
/// Old messages fade out over this long once they have shown the setting's seconds (themes/chat.css bt-chat-gone).
const FADE_S: f32 = 0.6;

fn fade(look: &Look, came: Instant) -> f32 {
    if look.fade_s == 0 {
        return 1.0;
    }
    let past = came.elapsed().as_secs_f32() - look.fade_s as f32;
    1.0 - (past / FADE_S).clamp(0.0, 1.0)
}

fn kind_at(k: EmoteKind) -> usize {
    match k {
        EmoteKind::Twitch => 0,
        EmoteKind::Channel => 1,
        EmoteKind::Other => 2,
        EmoteKind::Word => 3,
    }
}

/// Borrow a fitting prefix and reuse its measured width when placing it. Only
/// oversized words need character boundaries. Keep the original shrink and
/// extend order, including one character when even that is wider than the panel.
fn fitting_prefix(word: &str, max: f32, mut measure: impl FnMut(&str) -> f32) -> (&str, f32) {
    let mut width = measure(word);
    if width <= max {
        return (word, width);
    }
    let mut count = word.chars().count();
    let mut end = word.len();
    while count > 1 && width > max {
        count = count * 3 / 4;
        end = word.char_indices().nth(count).unwrap().0;
        width = measure(&word[..end]);
    }
    for ch in word[end..].chars() {
        let next = end + ch.len_utf8();
        let expanded = measure(&word[..next]);
        if expanded > max { break; }
        end = next;
        width = expanded;
    }
    (&word[..end], width)
}

/// A time as the TV's clock shows it, HH:MM (bolli core/time.ts localClock).
pub fn local_hm(ms: u64) -> String {
    let secs = (ms / 1000) as i64;
    #[cfg(unix)]
    {
        #[repr(C)]
        struct Tm {
            tm_sec: std::ffi::c_int,
            tm_min: std::ffi::c_int,
            tm_hour: std::ffi::c_int,
            _rest: [isize; 10],
        }
        extern "C" {
            fn localtime_r(t: *const isize, out: *mut Tm) -> *mut Tm;
        }
        unsafe {
            let t = secs as isize;
            let mut tm = std::mem::zeroed::<Tm>();
            if !localtime_r(&t, &mut tm).is_null() {
                return format!("{:02}:{:02}", tm.tm_hour, tm.tm_min);
            }
        }
    }
    format!("{:02}:{:02}", (secs / 3600) % 24, (secs / 60) % 60)
}

/// The start of the TV's day (local midnight) of a time, ms (bolli history.ts dayOf).
pub fn local_midnight_ms(ms: u64) -> u64 {
    #[cfg(unix)]
    {
        let secs = (ms / 1000) as i64;
        #[repr(C)]
        struct Tm {
            tm_sec: std::ffi::c_int,
            tm_min: std::ffi::c_int,
            tm_hour: std::ffi::c_int,
            _rest: [isize; 10],
        }
        extern "C" {
            fn localtime_r(t: *const isize, out: *mut Tm) -> *mut Tm;
        }
        unsafe {
            let t = secs as isize;
            let mut tm = std::mem::zeroed::<Tm>();
            if !localtime_r(&t, &mut tm).is_null() {
                let into = tm.tm_hour as u64 * 3600 + tm.tm_min as u64 * 60 + tm.tm_sec as u64;
                return ms.saturating_sub(into * 1000 + ms % 1000);
            }
        }
    }
    ms - ms % 86_400_000
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// bolli's example senders for Settings › Live Chat (chat-settings.ts EXAMPLES): name, colour, line, picture colour.
const EXAMPLES: [(&str, &str, &str, &str); 5] = [
    ("Mia", "#ff7f50", "hello from the sofa!", "#9147ff"),
    ("nightowl_88", "#1e90ff", "that play was clean Kappa", "#00897b"),
    ("Jonas", "#9acd32", "first time catching this live", "#e65100"),
    ("aurora", "#daa520", "the picture is so sharp tonight", "#3949ab"),
    ("Sam", "#ff69b4", "GG everyone", "#c2185b"),
];

impl ChatPanel {
    /// Settings › Live Chat's example (bolli chat-settings.ts): no chat joined, lines made here, the senders' pictures
    /// drawn here (a coloured circle with the name's first letter).
    pub fn example() -> ChatPanel {
        let (_tx, rx) = channel();
        let (out, _) = channel::<String>();
        let mut p = ChatPanel::new(Arc::new(AtomicBool::new(false)), rx, out, "example");
        p.can_send = Some(false);
        for (i, e) in EXAMPLES.iter().enumerate() {
            p.avatars.insert(format!("example{i}"), e.3.to_string());
        }
        p
    }

    /// The next example line (bolli `exampleLine`: Kappa as Twitch's emote).
    pub fn push_example(&mut self, n: usize) {
        let i = n % EXAMPLES.len();
        let (name, color, text, _) = EXAMPLES[i];
        let mut parts = Vec::new();
        for (j, w) in text.split(' ').enumerate() {
            if j > 0 || !parts.is_empty() {
                parts.push(Part::Text(" ".into()));
            }
            if w == "Kappa" {
                parts.push(Part::Emote { url: ot_core::chatmsg::twitch_emote_url("25", false).into(), name: w.into(), kind: EmoteKind::Twitch });
            } else {
                parts.push(Part::Text(w.into()));
            }
        }
        let line = Line { id: format!("example{n}"), login: name.to_lowercase(), user: format!("example{i}"), name: format!("{name}:"), color: hex(color), parts, ..Line::system("") };
        self.push(Line { system: false, ..line });
    }

    fn push(&mut self, mut l: Line) {
        self.seq += 1;
        l.seq = self.seq;
        self.shown.push_back(Shown { line: l, rows: Vec::new(), width: 0.0, guessed: true, measured_at: None });
        if self.shown.len() > KEPT {
            self.shown.pop_front();
        }
    }

    /// A message as its rows at `max` wide (one row: a strip), with the look's time, picture and emotes.
    fn layout<'a>(line: &'a Line, t: &mut Text, img: &mut Images, look: &Look, m: Metrics, max: f32) -> (Vec<Vec<Item>>, f32, bool) {
        let mut rows: Vec<Vec<Item>> = vec![Vec::new()];
        let mut x = 0.0f32;
        let mut guessed = false;
        let muted = rgba(173, 173, 184, 255);
        let (body, bw) = if line.system { (muted, Weight::Regular) } else { (rgba(239, 239, 241, 255), Weight::Regular) };
        let px = m.px;
        let space = t.measure("a a", px, bw) - t.measure("aa", px, bw);
        let mut run = String::new();
        let mut run_x = 0.0f32;
        let mut run_c = body;
        let mut run_w = bw;
        fn flush(rows: &mut Vec<Vec<Item>>, run: &mut String, run_x: f32, c: Color, w: Weight, px: i32) {
            if !run.is_empty() {
                rows.last_mut().unwrap().push(Item::Text(std::mem::take(run), run_x, c, w, px));
            }
        }
        enum W<'a> {
            Word(&'a str, Color, Weight, f32),
            Pic(Arc<str>, f32),
            Avatar(String),
            Time(String),
        }
        let mut words: Vec<W> = Vec::new();
        let mut said = false;
        if !line.system {
            if look.times {
                words.push(W::Time(local_hm(line.at)));
            }
            if look.avatars && !line.user.is_empty() {
                words.push(W::Avatar(line.user.clone()));
            }
        }
        for b in &line.badges {
            words.push(W::Pic(b.clone(), m.emote_h));
        }
        if !line.name.is_empty() {
            words.push(W::Word(&line.name, line.color, Weight::Bold, t.measure(&line.name, px, Weight::Bold)));
        }
        let split = |s: &'a str, words: &mut Vec<W<'a>>, t: &mut Text| {
            for mut rest in s.split_whitespace() {
                while !rest.is_empty() {
                    let (part, width) = fitting_prefix(rest, max, |s| t.measure(s, px, bw));
                    words.push(W::Word(part, body, bw, width));
                    rest = &rest[part.len()..];
                }
            }
        };
        for p in &line.parts {
            match p {
                Part::Text(s) => {
                    if !s.trim().is_empty() {
                        said = true;
                    }
                    split(s, &mut words, t);
                }
                Part::Emoji(u) => {
                    said = true;
                    words.push(W::Pic(u.clone(), m.emote_h));
                }
                Part::Emote { url, name, kind } => match look.shows[kind_at(*kind)] {
                    EmoteDisplay::Pictures => {
                        said = true;
                        words.push(W::Pic(url.clone(), m.emote_h));
                    }
                    EmoteDisplay::Text => {
                        said = true;
                        split(name, &mut words, t);
                    }
                    EmoteDisplay::Hidden => {}
                },
            }
        }
        let mut widest = 0.0f32;
        for w in words {
            let (item_w, item) = match w {
                W::Pic(u, h) => {
                    let ew = match img.size(&u) {
                        Some((tw, th)) if th > 0.0 => (h * tw / th).min(h * 4.0),
                        _ => {
                            if !img.failed(&u) {
                                guessed = true;
                            }
                            h
                        }
                    };
                    (ew, Some(Item::Pic(u, 0.0, ew, h)))
                }
                W::Avatar(user) => {
                    let s = (px as f32 * 1.41).round();
                    (s, Some(Item::Avatar(user, 0.0, s)))
                }
                W::Time(s) => {
                    let tp = (px as f32 * 0.85).round() as i32;
                    let c = if look.over && look.background == ChatBackground::None { rgba(222, 222, 227, 255) } else { muted };
                    (t.measure(&s, tp, Weight::Regular), Some(Item::Text(s, 0.0, c, Weight::Regular, tp)))
                }
                W::Word(s, c, wt, ww) => {
                    if c != run_c || wt != run_w {
                        flush(&mut rows, &mut run, run_x, run_c, run_w, px);
                    }
                    if x > 0.0 && x + ww > max {
                        flush(&mut rows, &mut run, run_x, run_c, run_w, px);
                        rows.push(Vec::new());
                        x = 0.0;
                    }
                    if run.is_empty() {
                        run_x = x;
                        run_c = c;
                        run_w = wt;
                    } else {
                        run.push(' ');
                    }
                    run.push_str(s);
                    x += ww;
                    widest = widest.max(x);
                    x += space;
                    continue;
                }
            };
            flush(&mut rows, &mut run, run_x, run_c, run_w, px);
            if x > 0.0 && x + item_w > max {
                rows.push(Vec::new());
                x = 0.0;
            }
            if let Some(mut it) = item {
                match &mut it {
                    Item::Pic(_, ix, ..) | Item::Avatar(_, ix, _) | Item::Text(_, ix, ..) => *ix = x,
                }
                rows.last_mut().unwrap().push(it);
            }
            x += item_w;
            widest = widest.max(x);
            x += space;
        }
        flush(&mut rows, &mut run, run_x, run_c, run_w, px);
        // A chat message with nothing left (its emotes hidden) is not drawn (bolli panel.ts).
        if !line.system && !said {
            rows.clear();
        }
        (rows, widest, guessed)
    }

    fn draw_row(g: &mut Gfx, t: &mut Text, img: &mut Images, row: &[Item], x0: f32, y: f32, m: Metrics, a: f32, shadow: bool, avatars: &HashMap<String, String>) {
        for it in row {
            match it {
                Item::Text(s, x, c, w, px) => {
                    let ty = y + (m.line_h - *px as f32 * 1.25) / 2.0 + 1.0;
                    if shadow {
                        t.draw(g, s, x0 + x + 1.0, ty + 2.0, *px, *w, alpha(rgba(0, 0, 0, 255), 0.85 * a));
                    }
                    t.draw(g, s, x0 + x, ty, *px, *w, alpha(*c, a));
                }
                Item::Pic(u, x, w, h) => {
                    img.draw(g, u, x0 + x, y + (m.line_h - h) / 2.0, *w, *h, alpha(0xffff_ffff, a));
                }
                Item::Avatar(user, x, s) => {
                    let (ax, ay) = (x0 + x, y + (m.line_h - s) / 2.0);
                    match avatars.get(user).map(String::as_str) {
                        // The example's senders: a coloured circle with the first letter (bolli drawnAvatar).
                        Some(c) if c.starts_with('#') => {
                            g.rrect(ax, ay, *s, *s, s / 2.0, alpha(hex(c), a));
                        }
                        Some(u) if !u.is_empty() => match img.get(u) {
                            Some(tex) => g.image(tex, ax, ay, *s, *s, s / 2.0, alpha(0xffff_ffff, a)),
                            None => g.rrect(ax, ay, *s, *s, s / 2.0, alpha(rgba(255, 255, 255, 30), a)),
                        },
                        _ => g.rrect(ax, ay, *s, *s, s / 2.0, alpha(rgba(255, 255, 255, 30), a)),
                    }
                }
            }
        }
    }

    /// Draws the chat where the look places it (bolli panel.ts: column, rows, band, ticker, one).
    pub fn draw(&mut self, g: &mut Gfx, t: &mut Text, img: &mut Images, look: &Look) {
        // A ticker, timed single message or fade needs its own clock. The
        // image cache separately tracks animated emotes on the drawn layer.
        self.static_view = !look.needs_clock();
        self.want_avatars.store(look.avatars, Relaxed);
        let dt = self.last_draw.elapsed().as_secs_f32().min(0.1);
        self.last_draw = Instant::now();
        let l = look.layout;
        let p = l.place;
        let m = Metrics::of(l.scale);
        let strip = look.strip();
        let max = if strip { f32::INFINITY } else { p.w - 2.0 * m.pad };
        let key = LayoutKey { width: max.min(1e6) as i32, px: m.px, one_line: strip, times: look.times, avatars: look.avatars, shows: look.shows };
        if self.key != Some(key) {
            self.key = Some(key);
            for s in self.shown.iter_mut() {
                s.rows.clear();
                s.guessed = true;
                s.measured_at = None;
            }
            self.ticker = Ticker::default();
        }
        let shadow = look.over && look.background == ChatBackground::None;
        let bubbles = look.over && look.background == ChatBackground::Bubbles;
        // Its background: Twitch's panel beside the video, over it one see-through panel (bolli chat.css).
        if !look.over {
            g.rect(p.x, p.y, p.w, p.h, rgba(24, 24, 27, 255));
        } else if look.background == ChatBackground::Panel {
            g.rrect(p.x, p.y, p.w, p.h, 14.0 * l.scale, rgba(14, 14, 16, 153));
        }
        match l.flow {
            Flow::Column | Flow::Rows => {
                let column = l.flow == Flow::Column;
                let (top, bottom) = if column {
                    let edge = if p.x > 0.0 { p.x } else { p.x + p.w - 1.0 };
                    g.rect(edge, p.y, 1.0, p.h, rgba(255, 255, 255, 26));
                    t.draw(g, tr("STREAM CHAT"), p.x + PAD, p.y + 24.0, 20, Weight::Bold, rgba(173, 173, 184, 255));
                    (p.y + 70.0, p.y + p.h - 24.0)
                } else {
                    (p.y + m.pad * 0.6, p.y + p.h - m.pad * 0.6)
                };
                let gap = 8.0 * l.scale;
                let bpad = if bubbles { 6.0 * l.scale } else { 0.0 };
                // What may show, newest first, until the panel is full; over the video only whole messages show.
                let (first, need) = visible_window(&mut self.shown, bottom - top, m.line_h, gap + 2.0 * bpad, column, |s| {
                    Self::layout_if_needed(s, t, img, look, m, max);
                });
                // Twitch's column: the rows from the top until they fill it; over the video: to its bottom.
                let mut y = if column && need <= bottom - top { top } else { bottom - need };
                g.clip_push(p.x, top, p.w, bottom - top);
                for s in self.shown.iter().skip(first) {
                    if s.rows.is_empty() {
                        continue;
                    }
                    let a = fade(look, s.line.came);
                    let h = s.rows.len() as f32 * m.line_h;
                    if bubbles && a > 0.0 {
                        let c = if s.line.system { rgba(38, 38, 44, 217) } else { rgba(14, 14, 16, 191) };
                        g.rrect(p.x + m.pad - 2.0 * bpad, y, s.width + 4.0 * bpad, h + 2.0 * bpad, 10.0 * l.scale, alpha(c, a));
                    }
                    if a > 0.0 {
                        for (r, row) in s.rows.iter().enumerate() {
                            Self::draw_row(g, t, img, row, p.x + m.pad, y + bpad + r as f32 * m.line_h, m, a, shadow, &self.avatars);
                        }
                    }
                    y += h + gap + 2.0 * bpad;
                }
                g.clip_pop();
            }
            Flow::Band => {
                // A band of one-line rows, the newest at the bottom (bolli chat.css bt-chat--band: cut at its end).
                let n = ((p.h - m.pad * 0.4) / m.line_h).floor().max(1.0) as usize;
                let from = strip_window(&mut self.shown, n, None, |s| Self::layout_if_needed(s, t, img, look, m, max));
                let lines = self.shown.iter().skip(from).filter(|s| !s.rows.is_empty());
                let top = p.y + (p.h - n as f32 * m.line_h) / 2.0;
                g.clip_push(p.x + m.pad / 2.0, p.y, p.w - m.pad, p.h);
                let shown = lines.clone().count();
                for (k, s) in lines.enumerate() {
                    let a = fade(look, s.line.came);
                    let y = top + (n - shown + k) as f32 * m.line_h;
                    if bubbles && a > 0.0 {
                        g.rrect(p.x + m.pad - 6.0, y, s.width + 12.0, m.line_h, 10.0 * l.scale, alpha(rgba(14, 14, 16, 191), a));
                    }
                    if a > 0.0 {
                        Self::draw_row(g, t, img, &s.rows[0], p.x + m.pad, y, m, a, shadow, &self.avatars);
                    }
                }
                g.clip_pop();
            }
            Flow::One => {
                // The newest alone, each at least ONE_MS (meanwhile only the newest waits); it comes in from below.
                let due = self.one.is_none_or(|(_, at)| at.elapsed().as_millis() >= ONE_MS);
                if due {
                    let index = strip_window(&mut self.shown, 1, None, |s| Self::layout_if_needed(s, t, img, look, m, max));
                    if let Some(s) = self.shown.get(index) {
                        if self.one.is_none_or(|(seq, _)| seq != s.line.seq) {
                            self.one = Some((s.line.seq, Instant::now()));
                        }
                    }
                }
                if let Some((seq, at)) = self.one {
                    if let Some(s) = self.shown.iter_mut().rev().find(|s| s.line.seq == seq) {
                        Self::layout_if_needed(s, t, img, look, m, max);
                        if s.rows.is_empty() { return; }
                        let k = (at.elapsed().as_secs_f32() / 0.3).min(1.0);
                        let a = k * fade(look, at);
                        let y = p.y + (p.h - m.line_h) / 2.0 + (1.0 - k) * 18.0 * l.scale;
                        g.clip_push(p.x + m.pad / 2.0, p.y, p.w - m.pad, p.h);
                        if bubbles {
                            g.rrect(p.x + m.pad - 6.0, y, s.width.min(p.w - 2.0 * m.pad) + 12.0, m.line_h, 10.0 * l.scale, alpha(rgba(14, 14, 16, 191), a));
                        }
                        Self::draw_row(g, t, img, &s.rows[0], p.x + m.pad, y, m, a, shadow, &self.avatars);
                        g.clip_pop();
                    }
                }
            }
            Flow::Ticker => {
                let tk = &mut self.ticker;
                tk.x -= tk.pace.max(TICKER_PACE) * dt;
                while let Some(&(_, w)) = tk.items.front() {
                    if tk.x + w >= 0.0 {
                        break;
                    }
                    tk.items.pop_front();
                    tk.x += w;
                    tk.length -= w;
                }
                if tk.items.is_empty() {
                    tk.x = p.w;
                    tk.length = 0.0;
                }
                // The next once less than half its width is still to come: the newest not taken yet.
                if tk.x + tk.length <= 1.5 * p.w {
                    let last = tk.items.back().map(|i| i.0).unwrap_or(0);
                    let index = strip_window(&mut self.shown, 1, Some(last.max(self.ticked)), |s| Self::layout_if_needed(s, t, img, look, m, max));
                    if let Some(s) = self.shown.get(index) {
                        let gap = (p.w - (tk.x + tk.length)).max(0.0);
                        let w = gap + s.width + TICKER_GAP * l.scale;
                        self.ticked = s.line.seq;
                        tk.items.push_back((s.line.seq, w));
                        tk.length += w;
                        tk.pace = (TICKER_PACE + (tk.x + tk.length - p.w).max(0.0) * TICKER_CATCH_UP).min(TICKER_FASTEST);
                    }
                }
                let y = p.y + (p.h - m.line_h) / 2.0;
                g.clip_push(p.x, p.y, p.w, p.h);
                let mut x = p.x + self.ticker.x;
                for (seq, w) in &self.ticker.items {
                    if let Some(s) = self.shown.iter_mut().rev().find(|s| s.line.seq == *seq) {
                        Self::layout_if_needed(s, t, img, look, m, max);
                        if s.rows.is_empty() { x += w; continue; }
                        let start = x + (w - s.width - TICKER_GAP * l.scale);
                        if bubbles {
                            g.rrect(start - 6.0, y, s.width + 12.0, m.line_h, 10.0 * l.scale, rgba(14, 14, 16, 191));
                        }
                        Self::draw_row(g, t, img, &s.rows[0], start, y, m, 1.0, shadow, &self.avatars);
                    }
                    x += w;
                }
                g.clip_pop();
            }
        }
    }

    fn layout_if_needed(s: &mut Shown, t: &mut Text, img: &mut Images, look: &Look, m: Metrics, max: f32) {
        if s.guessed && s.measured_at != Some(img.revision) {
            let (rows, width, guessed) = Self::layout(&s.line, t, img, look, m, max);
            s.rows = rows;
            s.width = width;
            s.guessed = guessed;
            s.measured_at = Some(img.revision);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_bursts_have_a_fixed_tick_budget_and_ordered_moderation() {
        let (tx, rx) = sync_channel(QUEUED_UPDATES);
        let (out, _) = channel();
        let mut panel = ChatPanel::new(Arc::new(AtomicBool::new(false)), rx, out, "burst");
        for i in 0..QUEUED_UPDATES {
            let mut l = Line::system("hello");
            l.id = i.to_string();
            assert!(tx.try_send(Up::Line(l)).is_ok());
        }
        assert!(matches!(tx.try_send(Up::Clear(None)), Err(std::sync::mpsc::TrySendError::Full(_))));
        panel.tick();
        assert_eq!(panel.shown.len(), UPDATES_PER_TICK);
        assert!(tx.try_send(Up::Clear(None)).is_ok());
        assert!(tx.try_send(Up::Line(Line::system("new"))).is_ok());
        for _ in 0..QUEUED_UPDATES / UPDATES_PER_TICK {
            panel.tick();
        }
        assert_eq!(panel.shown.len(), 1);
        assert_eq!(panel.seq, QUEUED_UPDATES + 1);
        drop(panel);
        assert!(tx.send(Up::Clear(None)).is_err());
    }

    #[test]
    fn moderation_avatar_updates_and_timed_styles_invalidate_static_chat() {
        let (tx, rx) = channel();
        let (out, _) = channel();
        let mut panel = ChatPanel::new(Arc::new(AtomicBool::new(false)), rx, out, "test");
        assert!(!panel.can_reuse());
        for change in [Up::Clear(None), Up::Delete("msg".into()), Up::Avatars(HashMap::new())] {
            panel.static_view = true;
            panel.tick();
            assert!(panel.can_reuse());
            assert!(tx.send(change).is_ok());
            panel.tick();
            assert!(!panel.can_reuse());
        }
        let mut look = Look::of(&Prefs::default(), None);
        look.fade_s = 0;
        for flow in [Flow::Column, Flow::Rows, Flow::Band, Flow::Ticker, Flow::One] {
            look.layout.flow = flow;
            assert_eq!(look.needs_clock(), matches!(flow, Flow::Ticker | Flow::One));
        }
        look.layout.flow = Flow::Column;
        look.fade_s = 10;
        assert!(look.needs_clock());
    }

    #[test]
    fn fitting_word_is_borrowed_and_measured_once() {
        let word = String::from("café");
        let mut probes = 0;
        let (part, width) = fitting_prefix(&word, 4.0, |s| {
            probes += 1;
            s.chars().count() as f32
        });
        assert_eq!((part, width, probes), ("café", 4.0, 1));
        assert_eq!(part.as_ptr(), word.as_ptr());
    }

    #[test]
    fn chat_wrap_keeps_unicode_boundaries_and_makes_progress_on_tiny_panels() {
        for max in [0, 1, 2, 3, 6, 12] {
            let mut rest = "東京abc🎮é나다xyz";
            while !rest.is_empty() {
                let (part, width) = fitting_prefix(rest, max as f32, |s| s.chars().count() as f32);
                let expected = rest.chars().take(max.max(1)).collect::<String>();
                assert_eq!(part, expected);
                assert_eq!(width, expected.chars().count() as f32);
                rest = &rest[part.len()..];
            }
        }
    }

    #[test]
    fn strip_only_measures_visible_messages_and_skips_empty_rows() {
        let mut panel = ChatPanel::example();
        for _ in 0..KEPT { panel.push(Line::system("x")); }
        let mut measured = 0;
        let first = strip_window(&mut panel.shown, 3, None, |s| {
            measured += 1;
            if measured != 2 { s.rows.push(Vec::new()); }
        });
        assert_eq!((first, measured), (KEPT - 4, 4));
        let next = strip_window(&mut panel.shown, 1, Some(KEPT), |_| panic!("already ticked"));
        assert_eq!(next, KEPT);
    }

    #[test]
    fn visible_chat_only_measures_newest_lines_that_can_fit() {
        let mut shown: VecDeque<_> = (0..10).map(|seq| {
            let mut line = Line::system("");
            line.seq = seq;
            Shown { line, rows: Vec::new(), width: 0.0, guessed: true, measured_at: None }
        }).collect();
        for column in [false, true] {
            let mut measured = Vec::new();
            let (first, height) = visible_window(&mut shown, 25.0, 10.0, 0.0, column, |s| {
                measured.push(s.line.seq);
                s.rows = if s.line.seq == 8 { Vec::new() } else { vec![Vec::new()] };
            });
            assert_eq!(measured, [9, 8, 7, 6]);
            assert_eq!((first, height), if column { (6, 30.0) } else { (7, 20.0) });
        }
    }
}
