//! What the screens show and ask on a worker thread: Home, Following, Favorites, History, Browse, Search,
//! channel pages, categories, VOD/clip playback, and account actions (follow, not interested).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, Sender, SyncSender, TrySendError};
use std::sync::Arc;
use std::time::{Duration, Instant};
use ot_core::i18n::{tr, trf};
use ot_core::twitch::{LiveStream, Twitch};

#[derive(Clone, Debug, PartialEq, Default)]
pub enum Kind {
    #[default]
    Stream,
    Category,
    /// An offline channel (search results, Following).
    Channel,
    /// A past broadcast, highlight or upload (id = video id).
    Video,
    /// A clip (id = slug).
    Clip,
    /// A favorite's round card (bolli tiles.ts FAVORITE_CHANNEL: All Favorites, Recently Watched Channels; id = login).
    Fav,
}

#[derive(Clone, Debug, Default)]
pub struct Card {
    pub kind: Kind,
    /// Channel login (streams) or category name.
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub viewers: u64,
    pub image: String,
    /// The channel; videos and clips: the length (s), the date (YYYY-MM-DD) and where Twitch says the viewer stopped.
    pub login: String,
    pub length: u64,
    pub date: String,
    pub position: Option<u64>,
    /// A favorite's card: live now (a red ring and LIVE).
    pub live: bool,
    /// An offline channel drawn greyed in a stream's place (bolli tiles.ts GHOST: Watch History's ended streams).
    pub ghost: bool,
    /// The Watch History entry it stands for on a row that offers Remove from History ("": none).
    pub forget: String,
}

#[derive(Clone, Debug, Default)]
pub struct Row {
    pub title: String,
    pub cards: Vec<Card>,
    pub followed_live: bool,
}

#[derive(Clone)]
pub struct HomeData {
    pub rows: Vec<Row>,
    pub followed_known: bool,
}

pub enum Msg {
    /// The newest release, or why it could not be had.
    Update(Result<Option<ot_core::update::Release>, String>),
    Home(u64, Result<HomeData, bool>),
    /// Immediately usable rows while optional game recommendations are still loading.
    HomeBase(u64, HomeData),
    Browse(Vec<Card>),
    Search(String, Vec<Row>),
    Suggest(String, Vec<ot_core::browse::Suggestion>),
    Category(String, Vec<Card>),
    Channel(ot_core::browse::ChannelInfo),
    /// A channel page's rows (bolli channel.ts: Twitch's shelves) and its latest video (Watch Latest Video).
    ChannelRows(String, Vec<Row>, Option<Card>),
    Following(u64, Vec<Row>),
    /// What to give the player for a video or clip: (card id, address, HLS or a file).
    Play(String, String, bool),
    /// A past broadcast's stretches Twitch muted for copyrighted audio ((start, end) s).
    Muted(String, Vec<(f64, f64)>),
    /// Whether a past broadcast still records (its playlist has no end: it plays through the local proxy).
    Recording(String, bool),
    /// The player's live line for a channel (login): None when the ask failed, Some(None) when it is offline.
    LiveInfo(String, Option<Option<ot_core::vod::LiveUpdate>>),
    /// The viewer follows (true) or no longer follows a channel.
    Followed(String, bool),
    /// A past broadcast's qualities from its master playlist (name, height, media playlist), best first.
    Variants(String, Vec<(String, u32, String)>),
    /// A follow (true) or unfollow Twitch did not take (bolli follow.ts).
    FollowFailed(bool),
    /// The channel of what plays: its id, login, name and picture (the player's avatar).
    PlayChannel(ot_core::favorites::Favorite),
    /// A clip's past broadcast and where in it the clip starts (Watch Full Video).
    ClipVideo(String, String, u64),
    /// Twitch did not take Not interested.
    NotInterestedFailed,
    /// Whether the account follows the channel that plays (None: Twitch did not say).
    IsFollowing(String, Option<bool>),
    /// A channel to add to the favorites (the channel menu's Add to Favorites); None: Twitch did not say who it is.
    AddFavorite(Option<ot_core::favorites::Favorite>),
    /// Twitch's answer about the favorites asked (None: it failed; the last answer stays).
    Favorites(Option<Vec<ot_core::favorites::FavoriteState>>),
    /// Older past broadcasts of the favorites asked for Latest Broadcasts: what was asked (channel, cursor), what came.
    Latest(Vec<(ot_core::favorites::Favorite, String)>, Vec<(String, Vec<ot_core::vod::Video>, Option<String>)>),
    /// Twitch's answer about Watch History's channels and recordings.
    History(Option<ot_core::history::HistoryAnswer>),
    /// What just played, for Watch History: its channel and, for a past broadcast, the video.
    Watched(ot_core::favorites::Favorite, Option<ot_core::vod::Video>),
    /// Twitch's content gate for what is about to play (its id); None when it could not be asked (it plays).
    Gate(u64, String, Option<ot_core::gate::GateInfo>),
    /// A video or clip that cannot play, and why (bolli session.ts `classify`).
    /// The video refused playback, with an optional live alternative for the same recording.
    Failed(String, ot_core::gate::Failure, bool),
    Error(String),
    /// A screen's list could not be had (bolli pager.ts): refused (Twitch answered no) or not (no answer: the
    /// network, Twitch's servers), which is asked again later.
    ListFailed(ListKey, bool),
    /// Outgoing raid target, with the request's timestamp to discard late answers.
    RaidTarget(String, Instant, Option<(String, String)>),
    /// Favorites past the first batch (bolli favorites-feed.ts: asked after it, a batch at a time).
    FavoritesMore(Vec<ot_core::favorites::FavoriteState>),
}

/// A screen's list, as asked of the worker (bolli pager.ts: one rule for every screen).
#[derive(Clone, Debug, PartialEq)]
pub enum ListKey {
    Home,
    Browse,
    Following(u64),
    Category(String),
    Channel(String),
    Search(String),
}

impl ListKey {
    fn of(a: &Ask) -> Option<ListKey> {
        Some(match a {
            Ask::Home => ListKey::Home,
            Ask::Browse => ListKey::Browse,
            Ask::Following(session) => ListKey::Following(*session),
            Ask::Category(n) => ListKey::Category(n.clone()),
            Ask::Channel(l) | Ask::ChannelRows(l) => ListKey::Channel(l.clone()),
            Ask::Search(t) => ListKey::Search(t.clone()),
            _ => return None,
        })
    }

    /// What asks it again.
    pub fn asks(&self) -> Vec<Ask> {
        match self {
            ListKey::Home => vec![Ask::Home],
            ListKey::Browse => vec![Ask::Browse],
            ListKey::Following(session) => vec![Ask::Following(*session)],
            ListKey::Category(n) => vec![Ask::Category(n.clone())],
            ListKey::Channel(l) => vec![Ask::Channel(l.clone()), Ask::ChannelRows(l.clone())],
            ListKey::Search(t) => vec![Ask::Search(t.clone())],
        }
    }
}

/// Test hooks (launch parameters `fail_lists`, `fail_refused`): the next lists asked fail, as no answer or as
/// Twitch refusing.
pub static FAIL_LISTS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
pub static FAIL_REFUSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn test_fail() -> Option<anyhow::Error> {
    use std::sync::atomic::Ordering::Relaxed;
    FAIL_LISTS.try_update(Relaxed, Relaxed, |n| n.checked_sub(1)).ok()?;
    Some(anyhow::anyhow!(if FAIL_REFUSED.load(Relaxed) { "gql: no data (test hook)" } else { "test hook: no answer" }))
}

/// Twitch answered and said no (an HTTP 4xx or a GQL answer without data), as opposed to no answer at all.
fn refused(e: &str) -> bool {
    e.contains("gql HTTP 4") || e.contains("gql: no data")
}

/// An answer asked ahead is kept this long for the ask it stands for (bolli rest.ts fetches ahead; its tokens and
/// lists are this fresh at most when OK comes).
const AHEAD_KEEP: Duration = Duration::from_secs(60);

/// The key an ask's answer asked ahead is kept under (None: never asked ahead).
fn ahead_key(a: &Ask) -> Option<String> {
    Some(match a {
        Ask::Channel(l) => format!("c:{l}"),
        Ask::ChannelRows(l) => format!("r:{l}"),
        Ask::PlayVideo(id, _) => format!("v:{id}"),
        Ask::PlayClip(s) => format!("k:{s}"),
        Ask::Category(n) => format!("g:{n}"),
        _ => return None,
    })
}

/// An answer to keep: nothing in it failed (a failure is asked again when OK comes).
fn keepable(msgs: &[Msg]) -> bool {
    !msgs.iter().any(|m| matches!(m, Msg::ListFailed(..) | Msg::Error(_) | Msg::Failed(..)))
}

/// The same archive may be opening full screen when its preview finishes.
pub enum VideoRequest {
    Preview,
    Watch(String),
    Rewind,
}

impl VideoRequest {
    fn failure(self, id: String, failure: ot_core::gate::Failure, current: impl FnOnce(&str, &str) -> bool) -> Option<Msg> {
        let watch_live = match self {
            Self::Preview => return None,
            Self::Watch(login) => current(&login, &id),
            Self::Rewind => false,
        };
        Some(Msg::Failed(id, failure, watch_live))
    }
}

pub enum Ask {
    /// What an ask would answer, fetched ahead while focus rests on a tile (bolli rest.ts): kept for that ask. The
    /// number: only the newest of these is fetched (an older one still waiting is dropped).
    Ahead(u64, Box<Ask>),
    Home,
    Browse,
    Search(String),
    Suggest(String),
    Category(String),
    Channel(String),
    ChannelRows(String),
    Following(u64),
    /// The playback address of a video. A foreground request also supplies the channel login.
    PlayVideo(String, VideoRequest),
    /// The playback address of a clip (slug).
    PlayClip(String),
    /// Twitch's content gate before a playback (bolli player.ts: decided before anything of it plays).
    Gate(ot_core::gate::Kind, String),
    /// The player's live line, with the broadcast's recording live rewind plays (bolli liveInfo).
    LiveInfo(String),
    Follow(String, bool),
    /// The channel of what plays (the player's avatar) and, signed in, whether the account follows it.
    IsFollowing(String),
    /// Not interested in this channel (its id): Twitch stops recommending it.
    NotInterested(String),
    /// Who this login is, to add it to the favorites.
    AddFavorite(String),
    /// The live states and past broadcasts of these favorites (bolli favorites-feed.ts: the first batch).
    Favorites(Vec<ot_core::favorites::Favorite>),
    /// The next page of these favorites' past broadcasts (channel, cursor) (bolli favorites-latest.ts).
    Latest(Vec<(ot_core::favorites::Favorite, String)>),
    /// The live states and recordings Watch History's tiles need (bolli api/history.ts).
    History(Vec<ot_core::history::Watched>),
    /// What plays, to note in Watch History: the channel (login) and the past broadcast (id), if one.
    Note(String, Option<String>),
    /// The account changed (signed in / out): later asks use it.
    SetToken(Option<String>),
    /// Check if a channel that just ended is raiding another channel.
    RaidTarget(String, Instant),
    /// The newest release's manifest (its address), for Settings › Updates.
    Update(String),
}

pub fn stream_card(s: &LiveStream) -> Card {
    Card {
        kind: Kind::Stream,
        id: s.login.clone(),
        title: s.title.clone(),
        subtitle: s.game.clone(),
        viewers: s.viewers,
        image: stream_thumbnail(&s.login),
        login: s.login.clone(),
        ..Default::default()
    }
}

pub fn stream_thumbnail(login: &str) -> String {
    format!("https://static-cdn.jtvnw.net/previews-ttv/live_user_{login}-440x248.jpg")
}

pub fn video_card(v: &ot_core::vod::Video) -> Card {
    Card {
        kind: Kind::Video,
        id: v.id.clone(),
        title: v.title.clone(),
        subtitle: v.game.clone(),
        viewers: v.views,
        image: ot_core::vod::sized(&v.preview, 440, 248),
        login: v.channel_login.clone(),
        length: v.length_seconds,
        date: v.published_at.get(..10).unwrap_or_default().to_string(),
        position: v.position,
        ..Default::default()
    }
}

/// A Favorites or Watch History tile as a card (bolli tiles.ts: a stream, a past broadcast, a favorite's round card
/// or a ghost: an offline channel in a stream's place).
pub fn feed_card(item: &ot_core::favorites::FeedItem, now_ms: u64) -> Card {
    use ot_core::favorites::{ago, FeedItem};
    match item {
        FeedItem::Stream(s) => stream_card(&s.to_live_stream()),
        FeedItem::Video(v) => video_card(v),
        FeedItem::Channel(c) => {
            let game = c.last_game.as_ref().map(|g| if g.display_name.is_empty() { g.name.clone() } else { g.display_name.clone() }).unwrap_or_default();
            let when = c.last_live.as_deref().map(|l| ago(l, now_ms).to_lowercase()).filter(|a| !a.is_empty());
            if c.ghost {
                Card {
                    kind: Kind::Channel,
                    id: c.channel.login.clone(),
                    login: c.channel.login.clone(),
                    title: c.channel.display_name.clone(),
                    subtitle: when.map(|a| trf("Last live {0}", &[&a])).unwrap_or_else(|| tr("Offline").into()),
                    image: c.channel.avatar.clone(),
                    ghost: true,
                    ..Default::default()
                }
            } else {
                Card {
                    kind: Kind::Fav,
                    id: c.channel.login.clone(),
                    login: c.channel.login.clone(),
                    title: c.channel.display_name.clone(),
                    subtitle: match when {
                        Some(a) if !c.live => trf("Live {0}", &[&a]),
                        _ => game,
                    },
                    image: c.channel.avatar.clone(),
                    live: c.live,
                    ..Default::default()
                }
            }
        }
    }
}

/// A Favorites or Watch History row as cards.
pub fn feed_row(shelf: &ot_core::favorites::FeedShelf, now_ms: u64) -> Row {
    let card = |i: &ot_core::favorites::FeedItem| {
        let mut c = feed_card(i, now_ms);
        c.forget = ot_core::history::forget_key(shelf, i).unwrap_or_default();
        c
    };
    Row { title: shelf.title.clone(), cards: shelf.items.iter().map(card).collect(), ..Default::default() }
}

pub fn clip_card(c: &ot_core::vod::Clip) -> Card {
    Card {
        kind: Kind::Clip,
        id: c.slug.clone(),
        title: c.title.clone(),
        subtitle: c.game.clone(),
        viewers: c.views,
        image: ot_core::vod::sized(&c.thumbnail, 440, 248),
        login: c.channel_login.clone(),
        length: c.duration_seconds,
        date: c.created_at.get(..10).unwrap_or_default().to_string(),
        position: None,
        ..Default::default()
    }
}

/// 3:40:15 / 7:05 (bolli time.ts clock).
pub fn clock(s: u64) -> String {
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// 1,234 (bolli format.ts).
pub fn count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn viewers(n: u64) -> String {
    // As Twitch's TV app writes them: 1,234 viewers (bolli format.ts).
    let c = count(n);
    if n == 1 {
        trf("{0} viewer", &[&c])
    } else {
        trf("{0} viewers", &[&c])
    }
}

pub struct Catalog {
    tx: Sender<Ask>,
    playback: Sender<Ask>,
    home: SyncSender<Ask>,
    background: Sender<Ask>,
    msg_tx: Sender<Msg>,
    auth: Arc<std::sync::Mutex<CatalogAuth>>,
    kept: Arc<std::sync::Mutex<AheadCache>>,
    pub rx: Receiver<Msg>,
    ahead: Arc<AtomicU64>,
}

type AheadCache = std::collections::HashMap<String, (u64, Instant, Vec<Msg>)>;

struct CatalogAuth {
    epoch: u64,
    token: Option<String>,
}

/// The content gate on its own thread: its answer releases the player's hold, so it must not
/// queue behind list fetches on the catalog worker.
fn spawn_gate(epoch: u64, auth: Option<String>, tx: Sender<Msg>, kind: ot_core::gate::Kind, id: String) {
    let fallback = (tx.clone(), id.clone());
    if let Err(e) = std::thread::Builder::new().name("ot-gate".into()).spawn(move || {
        let mut tw = Twitch::new(Default::default(), None);
        tw.auth = auth;
        let g = ot_core::gate::gate_info(&tw, kind, &id).map_err(|e| crate::log(&format!("catalog: gate {id}: {e:#}"))).ok();
        let _ = tx.send(Msg::Gate(epoch, id, g));
    }) {
        crate::log(&format!("catalog: gate thread spawn failed: {e}"));
        let _ = fallback.0.send(Msg::Gate(epoch, fallback.1, None));
    }
}

fn spawn_raid(tx: Sender<Msg>, login: String, asked_at: Instant) {
    let (worker_tx, from) = (tx.clone(), login.clone());
    if let Err(e) = std::thread::Builder::new().name("ot-raid".into()).spawn(move || {
        let tw = Twitch::new(Default::default(), None);
        let target = tw.raid_target(&from);
        let elapsed = asked_at.elapsed().as_millis();
        let target = match target {
            Ok(target) => {
                crate::log(&format!("catalog: raid {from} answered in {elapsed} ms (target: {})", target.is_some()));
                target
            }
            Err(e) => {
                crate::log(&format!("catalog: raid {from} failed after {elapsed} ms: {e:#}"));
                None
            }
        };
        let _ = worker_tx.send(Msg::RaidTarget(from, asked_at, target));
    }) {
        crate::log(&format!("catalog: raid thread spawn failed: {e}"));
        let _ = tx.send(Msg::RaidTarget(login, asked_at, None));
    }
}

impl Catalog {
    pub fn start(token: Option<String>) -> Catalog {
        let (tx, ask_rx) = channel::<Ask>();
        let (playback, playback_rx) = channel::<Ask>();
        // One in flight and at most one queued refresh. The UI never waits for the worker.
        let (home_tx, home_rx) = sync_channel::<Ask>(1);
        let (background, background_rx) = channel::<Ask>();
        let (main_tx, rx) = channel::<Msg>();
        let ahead = Arc::new(AtomicU64::new(0));
        let auth = Arc::new(std::sync::Mutex::new(CatalogAuth { epoch: 0, token }));
        let kept = Arc::new(std::sync::Mutex::new(AheadCache::new()));
        let device_id = ot_core::twitch::random_id(32);
        for (name, ask_rx) in [("ot-catalog", ask_rx), ("ot-catalog-home", home_rx), ("ot-catalog-bg", background_rx), ("ot-playback", playback_rx)] {
            let newest = ahead.clone();
            let worker_auth = auth.clone();
            let main_tx = main_tx.clone();
            let kept = kept.clone();
            let device_id = device_id.clone();
            if let Err(e) = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let mut tw = Twitch::new(Default::default(), Some(device_id));
                let mut worker_epoch = None;
                let releases = ot_core::http::agent(concat!("octane-twitch/", env!("CARGO_PKG_VERSION")));
                for ask in ask_rx {
                    let epoch = {
                        let auth = worker_auth.lock().unwrap();
                        if worker_epoch != Some(auth.epoch) {
                            tw.auth = auth.token.clone();
                            worker_epoch = Some(auth.epoch);
                        }
                        auth.epoch
                    };
                    // Asked ahead: answered into a list kept for the ask itself. The ask: answered from that list.
                    let (ask, sink) = match ask {
                        Ask::Ahead(n, inner) => {
                            let Some(key) = ahead_key(&inner) else { continue };
                            if n != newest.load(Ordering::Relaxed)
                                || kept.lock().unwrap().get(&key).is_some_and(|(account, at, _)| *account == epoch && at.elapsed() < AHEAD_KEEP)
                            {
                                continue;
                            }
                            let (t, r) = channel::<Msg>();
                            (*inner, Some((n, key, t, r)))
                        }
                        a => {
                            let cached = ahead_key(&a).and_then(|k| kept.lock().unwrap().remove(&k));
                            if let Some((account, at, msgs)) = cached {
                                if account == epoch && at.elapsed() < AHEAD_KEEP {
                                    crate::log(&format!("catalog: {} answered from ahead", ahead_key(&a).unwrap_or_default()));
                                    for m in msgs {
                                        let _ = main_tx.send(m);
                                    }
                                    continue;
                                }
                            }
                            (a, None)
                        }
                    };
                    let msg_tx = match &sink {
                        Some((_, _, t, _)) => t.clone(),
                        None => main_tx.clone(),
                    };
                    let list = ListKey::of(&ask);
                    // Fail the whole operation before it can publish any partial rows.
                    if let Some(key) = list.as_ref().filter(|_| sink.is_none()) {
                        if let Some(e) = test_fail() {
                            let refused = refused(&e.to_string());
                            let _ = msg_tx.send(if *key == ListKey::Home {
                                Msg::Home(epoch, Err(refused))
                            } else {
                                Msg::ListFailed(key.clone(), refused)
                            });
                            continue;
                        }
                    }
                    let r = match ask {
                        Ask::SetToken(_) => continue, // Applied synchronously by Catalog::ask.
                        // (on a thread of its own: GitHub's answer must not hold Twitch's asks back)
                        Ask::Update(url) => {
                            let (agent, tx) = (releases.clone(), msg_tx.clone());
                            let _ = std::thread::Builder::new().name("ot-update".into()).spawn(move || {
                                let r = ot_core::update::fetch_latest(&agent, &url, "io.github.andreswhr.octane.twitch", cfg!(feature = "test-hooks"));
                                let _ = tx.send(Msg::Update(r.map_err(|e| format!("{e:#}"))));
                            });
                            continue;
                        }
                        // (an ask ahead inside one: never sent)
                        Ask::Ahead(..) => continue,
                        Ask::Channel(login) => ot_core::browse::channel(&tw, &login).map(Msg::Channel),
                        Ask::ChannelRows(login) => channel_rows(&tw, &login),
                        Ask::Following(session) => following(&tw).map(|rows| Msg::Following(session, rows)),
                        Ask::LiveInfo(login) => Ok(Msg::LiveInfo(login.clone(), ot_core::vod::live_info(&tw, &login).ok())),
                        Ask::RaidTarget(..) => continue, // Dispatched directly by Catalog::ask.
                        // A failure says why (Subscribers Only, Oh bummer…), never the URL: it has the token.
                        Ask::PlayVideo(id, purpose) => match play_video(&tw, &id) {
                            Ok((url, master)) => {
                                // Its qualities first: the player starts at the one chosen.
                                let vs = ot_core::hls::parse_master(&master, &url).into_iter().filter(|v| v.height > 0).map(|v| (v.name, v.height, v.uri)).collect();
                                let _ = msg_tx.send(Msg::Variants(id.clone(), vs));
                                // Its media playlist before the address: one still recording has no end, and the
                                // TV's player cannot start it anywhere but its edge (it is served with an end).
                                // (not fetched: not known, the player's own rewind already knows it records)
                                let (ranges, recording) = muted(&tw, &url, &master);
                                if let Some(r) = recording {
                                    let _ = msg_tx.send(Msg::Recording(id.clone(), r));
                                }
                                let _ = msg_tx.send(Msg::Play(id.clone(), url.clone(), true));
                                Ok(Msg::Muted(id, ranges))
                            }
                            Err((e, f)) => {
                                crate::log(&format!("catalog: video {id}: {f:?}: {e:#}"));
                                let Some(msg) = purpose.failure(id, f, |login, id| current_recording_unavailable(&tw, login, id, f)) else {
                                    continue;
                                };
                                Ok(msg)
                            }
                        },
                        Ask::PlayClip(slug) => {
                            let u_clip = ot_core::vodplay::clip_playback(&tw, &slug);
                            let u = match &u_clip {
                                Ok(c) => ot_core::vodplay::pick_clip_quality(&c.files, 1080).map(|f| f.signed_url.clone()).ok_or_else(|| anyhow::anyhow!("no clip file")),
                                Err(e) => Err(anyhow::anyhow!("{e:#}")),
                            };
                            if let Ok(c) = &u_clip {
                                if let Some(v) = c.video_id.clone().filter(|v| !v.is_empty()) {
                                    let _ = msg_tx.send(Msg::ClipVideo(slug.clone(), v, c.video_offset.unwrap_or(0)));
                                }
                            }
                            match u {
                                Ok(url) => Ok(Msg::Play(slug, url, false)),
                                Err(e) => {
                                    crate::log(&format!("catalog: clip {slug}: {e:#}"));
                                    // bolli session.ts: a clip with no file is gone.
                                    let f = if format!("{e:#}").contains("no clip file") { ot_core::gate::Failure::Offline } else { ot_core::gate::classify_error(&e, false) };
                                    Ok(Msg::Failed(slug, f, false))
                                }
                            }
                        }
                        Ask::Gate(..) => continue, // Dispatched directly by Catalog::ask.
                        Ask::Follow(login, on) => {
                            let r = if on { ot_core::follow::follow_channel(&tw, &login) } else { ot_core::follow::unfollow_channel(&tw, &login) };
                            match r {
                                Ok(true) => Ok(Msg::Followed(login, on)),
                                Ok(false) => Ok(Msg::FollowFailed(on)),
                                Err(e) => {
                                    crate::log(&format!("catalog: follow {login} {on}: {e:#}"));
                                    Ok(Msg::FollowFailed(on))
                                }
                            }
                        }
                        Ask::Favorites(list) => {
                            let ids: Vec<String> = list.iter().take(ot_core::favorites::BATCH).map(|f| f.id.clone()).collect();
                            let per = ot_core::favorites::videos_per_channel(list.len());
                            let r = ot_core::favorites::fetch_batch(&tw, &ids, per).map_err(|e| crate::log(&format!("catalog: favorites: {e:#}"))).ok();
                            let first_ok = r.is_some();
                            if worker_auth.lock().unwrap().epoch != epoch {
                                continue;
                            }
                            let _ = msg_tx.send(Msg::Favorites(r));
                            // The rest in batches of BATCH, a pause between them (bolli favorites-feed.ts PAUSE_MS).
                            for chunk in list.chunks(ot_core::favorites::BATCH).skip(1).take_while(|_| first_ok) {
                                std::thread::sleep(std::time::Duration::from_millis(ot_core::favorites::PAUSE_MS));
                                if worker_auth.lock().unwrap().epoch != epoch {
                                    break;
                                }
                                let ids: Vec<String> = chunk.iter().map(|f| f.id.clone()).collect();
                                match ot_core::favorites::fetch_batch(&tw, &ids, per) {
                                    Ok(v) => {
                                        if worker_auth.lock().unwrap().epoch == epoch {
                                            let _ = msg_tx.send(Msg::FavoritesMore(v));
                                        }
                                    }
                                    Err(e) => {
                                        crate::log(&format!("catalog: favorites (more): {e:#}"));
                                        break;
                                    }
                                }
                            }
                            continue;
                        }
                        Ask::Latest(due) => match ot_core::favorites::fetch_latest_pages(&tw, &due) {
                            Ok(pages) => Ok(Msg::Latest(due, pages)),
                            Err(e) => {
                                crate::log(&format!("catalog: latest: {e:#}"));
                                Ok(Msg::Latest(due, Vec::new()))
                            }
                        },
                        Ask::History(list) => {
                            let r = ot_core::history::fetch_history_answer(&tw, &list).map_err(|e| crate::log(&format!("catalog: history: {e:#}"))).ok();
                            Ok(Msg::History(r))
                        }
                        Ask::Note(login, video) => {
                            let ch = ot_core::favorites::resolve_logins(&tw, std::slice::from_ref(&login)).ok().and_then(|v| v.into_iter().next());
                            let v = video.and_then(|id| ot_core::vod::video(&tw, &id).map_err(|e| crate::log(&format!("catalog: note video {id}: {e:#}"))).ok());
                            match ch {
                                Some(c) => Ok(Msg::Watched(c, v)),
                                None => {
                                    crate::log(&format!("catalog: note: no channel {login}"));
                                    continue;
                                }
                            }
                        }
                        Ask::IsFollowing(login) => {
                            if let Some(c) = ot_core::favorites::resolve_logins(&tw, std::slice::from_ref(&login)).ok().and_then(|v| v.into_iter().next()) {
                                let _ = msg_tx.send(Msg::PlayChannel(c));
                            }
                            if tw.auth.is_none() {
                                continue;
                            }
                            let r = ot_core::follow::is_following(&tw, &login).map_err(|e| crate::log(&format!("catalog: is following {login}: {e:#}"))).ok();
                            Ok(Msg::IsFollowing(login, r))
                        }
                        Ask::AddFavorite(login) => {
                            let c = ot_core::favorites::resolve_logins(&tw, std::slice::from_ref(&login))
                                .map_err(|e| crate::log(&format!("catalog: add favorite {login}: {e:#}")))
                                .ok()
                                .and_then(|v| v.into_iter().next());
                            Ok(Msg::AddFavorite(c))
                        }
                        Ask::NotInterested(id) => match ot_core::follow::not_interested_channel(&tw, &id) {
                            Ok(()) => continue,
                            Err(e) => {
                                crate::log(&format!("catalog: not interested {id}: {e:#}"));
                                Ok(Msg::NotInterestedFailed)
                            }
                        },
                        Ask::Home => home(&tw, |base| {
                            if worker_auth.lock().unwrap().epoch == epoch {
                                let _ = msg_tx.send(Msg::HomeBase(epoch, base.clone()));
                            }
                        }).map(|rows| Msg::Home(epoch, Ok(rows))),
                        // Browse: 24 then 16 more in Twitch's order (bolli browse.ts), asked as one page of 40.
                        Ask::Browse => ot_core::browse::top_categories(&tw, 40).map(|v| Msg::Browse(v.iter().map(category_card).collect())),
                        Ask::Search(term) => search(&tw, &term).map(|r| Msg::Search(term, r)),
                        Ask::Suggest(text) => ot_core::browse::suggest(&tw, &text).map(|mut v| {
                            v.truncate(7);
                            Msg::Suggest(text, v)
                        }),
                        Ask::Category(name) => ot_core::browse::category_streams(&tw, &name, 24).map(|v| Msg::Category(name, v.iter().map(stream_card).collect())),
                    };
                    if worker_auth.lock().unwrap().epoch != epoch {
                        continue;
                    }
                    let _ = msg_tx.send(r.unwrap_or_else(|e| {
                        let e = format!("{e:#}");
                        match list {
                            Some(l) => {
                                crate::log(&format!("catalog: {l:?} failed: {e}"));
                                if l == ListKey::Home { Msg::Home(epoch, Err(refused(&e))) } else { Msg::ListFailed(l, refused(&e)) }
                            }
                            None => Msg::Error(e),
                        }
                    }));
                    if let Some((n, key, t, r)) = sink {
                        drop((t, msg_tx));
                        let msgs: Vec<Msg> = r.try_iter().collect();
                        if n == newest.load(Ordering::Relaxed) && keepable(&msgs) {
                            let auth = worker_auth.lock().unwrap();
                            if auth.epoch != epoch {
                                continue;
                            }
                            crate::log(&format!("catalog: {key} asked ahead"));
                            let mut kept = kept.lock().unwrap();
                            kept.retain(|_, (account, at, _)| *account == epoch && at.elapsed() < AHEAD_KEEP);
                            kept.insert(key, (epoch, Instant::now(), msgs));
                        }
                    }
                }
            }) {
                crate::log(&format!("catalog: {name} spawn failed: {e}"));
            }
        }
        Catalog { tx, playback, home: home_tx, background, msg_tx: main_tx, auth, kept, rx, ahead }
    }

    pub fn ask(&self, a: Ask) {
        // Playback transitions cannot wait behind the catalog's list and background fetches.
        match a {
            Ask::Gate(kind, id) => {
                let (epoch, token) = {
                    let auth = self.auth.lock().unwrap();
                    (auth.epoch, auth.token.clone())
                };
                spawn_gate(epoch, token, self.msg_tx.clone(), kind, id);
            }
            Ask::RaidTarget(login, asked_at) => spawn_raid(self.msg_tx.clone(), login, asked_at),
            Ask::PlayVideo(..) | Ask::PlayClip(_) => {
                if let Err(undelivered) = self.playback.send(a) {
                    let _ = self.tx.send(undelivered.0);
                }
            }
            Ask::SetToken(token) => {
                let mut auth = self.auth.lock().unwrap();
                auth.epoch += 1;
                auth.token = token;
                self.kept.lock().unwrap().clear();
            }
            Ask::Home => {
                // Full already means a refresh will run with the latest account. A dead
                // worker falls back to the main queue, or produces a real retryable error.
                if let Err(TrySendError::Disconnected(a)) = self.home.try_send(a) {
                    if self.tx.send(a).is_err() {
                        let epoch = self.auth.lock().unwrap().epoch;
                        let _ = self.msg_tx.send(Msg::Home(epoch, Err(false)));
                    }
                }
            }
            Ask::Favorites(_) | Ask::Latest(_) | Ask::History(_) => {
                if let Err(undelivered) = self.background.send(a) {
                    let _ = self.tx.send(undelivered.0);
                }
            }
            _ => { let _ = self.tx.send(a); }
        }
    }

    /// Fetches ahead what these asks answer (focus rests on a tile): only the newest call's asks are fetched.
    pub fn ahead(&self, asks: Vec<Ask>) {
        let n = self.ahead.fetch_add(1, Ordering::Relaxed) + 1;
        for a in asks {
            let _ = self.background.send(Ask::Ahead(n, Box::new(a)));
        }
    }
}

pub fn category_card(c: &ot_core::browse::Category) -> Card {
    Card {
        kind: Kind::Category,
        id: c.name.clone(),
        title: c.display_name.clone(),
        subtitle: String::new(),
        viewers: c.viewers,
        image: c.box_art.replace("{width}x{height}", "285x380"),
        ..Default::default()
    }
}

/// Search's result rows as Twitch's results page has them (bolli search.ts): Channels (live ones as stream
/// tiles, offline ones as channel tiles), People searching for "x" also watch, Games.
fn search(tw: &Twitch, term: &str) -> anyhow::Result<Vec<Row>> {
    let r = ot_core::browse::search(tw, term)?;
    let mut rows = Vec::new();
    let channels: Vec<Card> = r
        .channels
        .iter()
        .map(|c| match &c.live {
            Some(s) => stream_card(s),
            None => Card { kind: Kind::Channel, id: c.login.clone(), login: c.login.clone(), image: c.avatar.clone(), ..Default::default() },
        })
        .collect();
    if !channels.is_empty() {
        rows.push(Row { title: "Channels".into(), cards: channels, ..Default::default() });
    }
    if !r.related.is_empty() {
        rows.push(Row { title: trf("People searching for \"{0}\" also watch", &[term]), cards: r.related.iter().map(stream_card).collect(), ..Default::default() });
    }
    if !r.categories.is_empty() {
        rows.push(Row { title: "Games".into(), cards: r.categories.iter().map(category_card).collect(), ..Default::default() });
    }
    if !r.videos.is_empty() {
        rows.push(Row { title: "Past Videos".into(), cards: r.videos.iter().map(video_card).collect(), ..Default::default() });
    }
    Ok(rows)
}

fn home(tw: &Twitch, publish: impl FnOnce(&HomeData)) -> anyhow::Result<HomeData> {
    fetch_home(
        || tw.top_streams(60),
        || ot_core::browse::top_categories(tw, 20),
        || {
            if tw.auth.is_none() {
                return Some(Default::default());
            }
            let all = match ot_core::follow::followed_all(tw) {
                Ok(all) => all,
                Err(e) => {
                    crate::log(&format!("catalog: followed: {e:#}"));
                    return None;
                }
            };
            let followed = all.iter().map(|c| c.login.to_lowercase()).collect();
            let live = all.iter().filter(|c| c.live).take(30)
                .map(|c| stream_card(&LiveStream { login: c.login.clone(), viewers: c.viewers, game: c.game.clone(), title: c.title.clone() }))
                .collect();
            Some((live, followed, for_you_games(&all)))
        },
        |base, games, followed| {
            publish(base);
            for_you_row(tw, games, followed)
        },
    )
}

type FollowedHome = (Vec<Card>, std::collections::HashSet<String>, Vec<String>);

fn fetch_home(
    top: impl FnOnce() -> anyhow::Result<Vec<LiveStream>> + Send,
    categories: impl FnOnce() -> anyhow::Result<Vec<ot_core::browse::Category>> + Send,
    followed_home: impl FnOnce() -> Option<FollowedHome>,
    recommendations: impl FnOnce(&HomeData, &[String], &std::collections::HashSet<String>) -> Option<Row>,
) -> anyhow::Result<HomeData> {
    let (top, cats, followed_home) = std::thread::scope(|scope| {
        let top = scope.spawn(top);
        let categories = scope.spawn(categories);
        let followed = followed_home();
        let top = top.join().map_err(|_| anyhow::anyhow!("top streams worker panicked"));
        let categories = categories.join().map_err(|_| anyhow::anyhow!("top categories worker panicked"));
        Ok::<_, anyhow::Error>((top?, categories?, followed))
    })?;
    let followed_known = followed_home.is_some();
    let (live, followed, games) = followed_home.unwrap_or_default();
    // One failed section must not hide every usable card on the screen.
    if live.is_empty() && top.as_ref().map_or(true, |v| v.is_empty()) && cats.as_ref().map_or(true, |v| v.is_empty()) {
        top?;
        cats?;
        anyhow::bail!("empty Home response");
    }
    let top = top.unwrap_or_default();
    let cats = cats.unwrap_or_default();
    let mut rows = Vec::new();
    if !live.is_empty() {
        rows.push(Row { title: "Live channels you follow".into(), cards: live, followed_live: true });
    }
    let discovery: Vec<Card> = top
        .iter()
        .filter(|s| !followed.contains(&s.login.to_lowercase()))
        .take(24)
        .map(stream_card)
        .collect();
    if !discovery.is_empty() {
        rows.push(Row { title: "Live channels we think you'll like".into(), cards: discovery, ..Default::default() });
    }
    if !cats.is_empty() {
        rows.push(Row {
            title: "Categories we think you'll like".into(),
            cards: cats.iter().map(category_card).collect(),
            ..Default::default()
        });
    }
    // The algorithmic row under Categories: new channels in the games the
    // account's live follows are playing (see for_you_row).
    let mut data = HomeData { rows, followed_known };
    if !games.is_empty() {
        if let Some(row) = recommendations(&data, &games, &followed) {
            data.rows.push(row);
        }
    }
    anyhow::ensure!(!data.rows.is_empty(), "no usable Home rows");
    Ok(data)
}

/// The games the account's live follows are playing, most-followed first
/// (ties: most total viewers, then name), capped at three: the seed games
/// for the algorithmic row under Categories. Offline follows carry no
/// game here (Helix's followed-channels list has none to give).
fn for_you_games(all: &[ot_core::follow::FollowedChannel]) -> Vec<String> {
    let mut by_game: std::collections::HashMap<&str, (usize, u64)> = std::collections::HashMap::new();
    for c in all {
        if c.live && !c.game.is_empty() {
            let e = by_game.entry(c.game.as_str()).or_default();
            e.0 += 1;
            e.1 += c.viewers;
        }
    }
    let mut games: Vec<(&str, usize, u64)> = by_game.into_iter().map(|(g, (n, v))| (g, n, v)).collect();
    games.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2)).then_with(|| a.0.cmp(b.0)));
    games.truncate(3);
    games.into_iter().map(|(g, _, _)| g.to_string()).collect()
}

/// Merge per-game candidate pools into the algorithmic row: nobody
/// followed, no login twice, most viewers first, at most 24 cards.
fn merge_for_you(candidates: Vec<LiveStream>, followed: &std::collections::HashSet<String>) -> Vec<Card> {
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut pool: Vec<LiveStream> = candidates
        .into_iter()
        .filter(|s| {
            let key = s.login.to_lowercase();
            !key.is_empty() && !followed.contains(&key) && seen.insert(key)
        })
        .collect();
    pool.sort_by(|a, b| b.viewers.cmp(&a.viewers).then_with(|| a.login.cmp(&b.login)));
    pool.truncate(24);
    pool.iter().map(stream_card).collect()
}

/// The algorithmic row under Categories: the top live channels in the
/// games the account's live follows are playing, excluding everyone
/// followed. Absent when there is nothing to seed it from (signed out,
/// no live follows) or no candidate survives the filter.
fn for_you_row(tw: &Twitch, games: &[String], followed: &std::collections::HashSet<String>) -> Option<Row> {
    if games.is_empty() {
        return None;
    }
    let candidates = std::thread::scope(|scope| {
        let mut jobs = Vec::with_capacity(games.len());
        for game in games {
            jobs.push((game, scope.spawn(move || ot_core::browse::category_streams(tw, game, 24))));
        }
        let mut candidates = Vec::new();
        for (game, job) in jobs {
            match job.join() {
                Ok(Ok(streams)) => candidates.extend(streams),
                Ok(Err(e)) => crate::log(&format!("catalog: for_you {game}: {e:#}")),
                Err(_) => crate::log(&format!("catalog: for_you {game}: worker panicked")),
            }
        }
        candidates
    });
    let cards = merge_for_you(candidates, followed);
    if cards.is_empty() {
        None
    } else {
        Some(Row { title: "Live in games you follow".into(), cards, ..Default::default() })
    }
}

/// A channel page's rows as Twitch has them (bolli api/channel.ts shelves, in its order and words).
fn channel_rows(tw: &Twitch, login: &str) -> anyhow::Result<Msg> {
    let v = ot_core::vod::channel_videos(tw, login)?;
    let rows = v
        .shelves
        .iter()
        .map(|s| Row {
            title: s.title.clone(),
            cards: s
                .items
                .iter()
                .map(|i| match i {
                    ot_core::vod::ShelfItem::Video(v) => video_card(v),
                    ot_core::vod::ShelfItem::Clip(c) => clip_card(c),
                })
                .collect(),
            ..Default::default()
        })
        .filter(|r| !r.cards.is_empty())
        .collect();
    Ok(Msg::ChannelRows(login.to_string(), rows, v.latest.as_ref().map(video_card)))
}

/// Following (bolli account/following.ts): Live Followed Channels, then Followed Offline Channels.
fn following(tw: &Twitch) -> anyhow::Result<Vec<Row>> {
    let all = ot_core::follow::followed_all(tw)?;
    let live: Vec<Card> = all
        .iter()
        .filter(|c| c.live)
        .map(|c| stream_card(&LiveStream { login: c.login.clone(), viewers: c.viewers, game: c.game.clone(), title: c.title.clone() }))
        .collect();
    let off: Vec<String> = all.iter().filter(|c| !c.live).map(|c| c.login.clone()).collect();
    let pics = ot_core::browse::avatars(tw, &off).unwrap_or_default();
    let offline: Vec<Card> = off
        .iter()
        .map(|l| Card { kind: Kind::Channel, id: l.clone(), login: l.clone(), image: pics.get(l).cloned().unwrap_or_default(), ..Default::default() })
        .collect();
    let mut rows = Vec::new();
    if !live.is_empty() {
        rows.push(Row { title: "Live Followed Channels".into(), cards: live, followed_live: true });
    }
    if !offline.is_empty() {
        rows.push(Row { title: "Followed Offline Channels".into(), cards: offline, ..Default::default() });
    }
    Ok(rows)
}

/// A video's playlist and its text: the TV app's token as a guest first (bolli playback.ts), usher's /vod/ address
/// asked once, and when usher or the token refuses it, again with the account (bolli session.ts, next: account:
/// subscriber-only videos). A refusal comes with what it means (bolli `classify`). Never logged (it has the token).
fn play_video(tw: &Twitch, id: &str) -> Result<(String, String), (anyhow::Error, ot_core::gate::Failure)> {
    use ot_core::gate::{classify_error, Failure};
    let ask = |guest: bool| -> Result<(String, String), (anyhow::Error, Failure)> {
        let t = ot_core::vodplay::vod_token(tw, id, "popout", &tw.cfg.platform, guest).map_err(|e| {
            let f = classify_error(&e, false);
            (e, f)
        })?;
        let explained = ot_core::vodplay::token_refuses(&t);
        let url = ot_core::vodplay::vod_master_url(id, &t, false);
        match ot_core::http::get_hls(tw.agent(), &url) {
            Ok(text) => Ok((url, text)),
            Err(e) => {
                let f = classify_error(&e, explained);
                Err((e, f))
            }
        }
    };
    match ask(true) {
        Err((_, Failure::SubOnly | Failure::Forbidden)) if tw.auth.is_some() => ask(false),
        r => r,
    }
}

/// The muted stretches of a past broadcast from its media playlist (every quality has the same timeline), and
/// whether it still records (the playlist has no end yet; None: the playlist did not come).
fn muted(tw: &Twitch, master_url: &str, master: &str) -> (Vec<(f64, f64)>, Option<bool>) {
    let vs = ot_core::hls::parse_master(master, master_url);
    let Some(v) = ot_core::hls::pick(&vs, 1080) else { return (Vec::new(), None) };
    match ot_core::http::get_hls(tw.agent(), &v.uri) {
        Ok(t) => (ot_core::hls::muted_ranges(&t), Some(!t.contains("#EXT-X-ENDLIST"))),
        Err(e) => {
            crate::log(&format!("catalog: a video's playlist: {e:#}"));
            (Vec::new(), None)
        }
    }
}

fn current_recording_unavailable(tw: &Twitch, login: &str, id: &str, failure: ot_core::gate::Failure) -> bool {
    use ot_core::gate::Failure;
    if login.is_empty() || !matches!(failure, Failure::Offline | Failure::Forbidden | Failure::SubOnly | Failure::Stream) {
        return false;
    }
    ot_core::vod::live_info(tw, login).ok().flatten()
        .and_then(|live| live.archive)
        .is_some_and(|archive| archive.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn followed(login: &str, live: bool, viewers: u64, game: &str) -> ot_core::follow::FollowedChannel {
        ot_core::follow::FollowedChannel {
            id: login.to_string(),
            login: login.to_string(),
            display_name: login.to_string(),
            followed_at: String::new(),
            live,
            viewers,
            game: game.to_string(),
            title: String::new(),
            started_at: None,
        }
    }

    fn stream(login: &str, viewers: u64) -> LiveStream {
        LiveStream { login: login.to_string(), viewers, game: "G".to_string(), title: "t".to_string() }
    }

    #[test]
    fn home_independent_requests_start_together_and_rows_keep_display_order() {
        let (started_tx, started_rx) = channel();
        let top_tx = started_tx.clone();
        let home = fetch_home(
            move || {
                top_tx.send("top").unwrap();
                Ok(vec![stream("live-follow", 5), stream("OFFLINE-FOLLOW", 20), stream("new", 6)])
            },
            move || {
                started_tx.send("categories").unwrap();
                Ok(vec![ot_core::browse::Category {
                    name: "G".into(), display_name: "G".into(), viewers: 10, box_art: String::new(),
                }])
            },
            || {
                let mut started = vec![
                    started_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                    started_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                ];
                started.sort_unstable();
                assert_eq!(started, ["categories", "top"]);
                Some((
                    vec![stream_card(&stream("live-follow", 5))],
                    ["live-follow".into(), "offline-follow".into()].into_iter().collect(),
                    vec!["G".into()],
                ))
            },
            |base, games, followed| {
                assert_eq!(base.rows.len(), 3, "all primary rows precede optional requests");
                assert_eq!(games, ["G"]);
                assert!(followed.contains("offline-follow"));
                Some(Row { title: "Suggested games".into(), ..Default::default() })
            },
        ).unwrap();
        assert!(home.followed_known);
        let rows = home.rows;
        assert!(rows[0].followed_live);
        assert_eq!(rows[1].cards.len(), 1);
        assert_eq!(rows[1].cards[0].id, "new");
        assert_eq!(rows[2].title, "Categories we think you'll like");
        assert_eq!(rows[3].title, "Suggested games");
    }

    #[test]
    fn home_can_show_discovery_when_followed_lookup_fails_without_confirming_empty_follows() {
        let home = fetch_home(|| Ok(vec![stream("discovery", 10)]), || Ok(Vec::new()), || None, |_, _, _| unreachable!()).unwrap();
        assert!(!home.followed_known);
        assert_eq!(home.rows[0].cards[0].id, "discovery");
    }

    #[test]
    fn home_retains_usable_sections_and_fails_when_none_are_available() {
        let home = fetch_home(
            || anyhow::bail!("no top streams"), || anyhow::bail!("categories unavailable"),
            || Some((vec![stream_card(&stream("online", 1))], Default::default(), Vec::new())),
            |_, _, _| unreachable!(),
        ).unwrap();
        assert_eq!(home.rows.len(), 1);
        assert_eq!(home.rows[0].cards[0].id, "online");
        assert!(fetch_home(|| anyhow::bail!("offline"), || Ok(Vec::new()), || None, |_, _, _| unreachable!()).is_err());
    }

    #[test]
    fn preview_failure_cannot_fail_a_foreground_request_for_the_same_archive() {
        use ot_core::gate::Failure;
        let fail = |request: VideoRequest| request.failure("123".into(), Failure::Offline, |login, id| {
            assert_eq!((login, id), ("channel", "123"));
            true
        });
        assert!(fail(VideoRequest::Preview).is_none());
        assert!(matches!(fail(VideoRequest::Watch("channel".into())), Some(Msg::Failed(_, Failure::Offline, true))));
        assert!(matches!(fail(VideoRequest::Rewind), Some(Msg::Failed(_, Failure::Offline, false))));
    }

    #[test]
    fn playback_requests_bypass_background_work_and_account_changes_clear_ahead() {
        let (tx, foreground_rx) = channel();
        let (playback, playback_rx) = channel();
        let (home, home_rx) = sync_channel(1);
        let (background, background_rx) = channel();
        let (msg_tx, rx) = channel();
        let kept = Arc::new(std::sync::Mutex::new(AheadCache::from([
            ("v:fixture".into(), (0, Instant::now(), Vec::new())),
        ])));
        let catalog = Catalog {
            tx, playback, home, background, msg_tx, rx, kept,
            auth: Arc::new(std::sync::Mutex::new(CatalogAuth { epoch: 0, token: None })),
            ahead: Arc::new(AtomicU64::new(0)),
        };
        catalog.ask(Ask::Favorites(Vec::new()));
        catalog.ask(Ask::Home);
        catalog.ask(Ask::Home);
        catalog.ahead(vec![Ask::PlayVideo("fixture".into(), VideoRequest::Preview)]);
        catalog.ask(Ask::Browse);
        catalog.ask(Ask::PlayVideo("foreground".into(), VideoRequest::Watch("test".into())));
        catalog.ask(Ask::PlayClip("clip".into()));
        assert!(matches!(playback_rx.try_recv().unwrap(), Ask::PlayVideo(id, _) if id == "foreground"));
        assert!(matches!(playback_rx.try_recv().unwrap(), Ask::PlayClip(id) if id == "clip"));
        assert!(matches!(foreground_rx.try_recv().unwrap(), Ask::Browse));
        drop(playback_rx);
        catalog.ask(Ask::PlayClip("fallback".into()));
        assert!(matches!(foreground_rx.try_recv().unwrap(), Ask::PlayClip(id) if id == "fallback"));
        assert!(foreground_rx.try_recv().is_err());
        assert!(matches!(home_rx.try_recv().unwrap(), Ask::Home));
        assert!(home_rx.try_recv().is_err(), "refresh taps should coalesce");
        assert!(matches!(background_rx.try_recv().unwrap(), Ask::Favorites(_)));
        assert!(matches!(background_rx.try_recv().unwrap(), Ask::Ahead(1, _)));
        catalog.ask(Ask::SetToken(Some("account fixture".into())));
        assert_eq!(catalog.auth.lock().unwrap().epoch, 1);
        assert!(catalog.kept.lock().unwrap().is_empty());
        drop((home_rx, foreground_rx));
        catalog.ask(Ask::Home);
        assert!(matches!(catalog.rx.try_recv().unwrap(), Msg::Home(1, Err(false))));
    }

    #[test]
    fn for_you_games_rank_by_follow_count_then_viewers() {
        let all = vec![
            followed("a", true, 100, "Fortnite"),
            followed("b", true, 50, "Fortnite"),
            followed("c", true, 900, "Dota 2"),
            followed("d", false, 0, "Fortnite"), // offline: no game signal
            followed("e", true, 0, ""),          // live but gameless: skipped
        ];
        assert_eq!(for_you_games(&all), vec!["Fortnite".to_string(), "Dota 2".to_string()]);
        assert!(for_you_games(&[]).is_empty());
    }

    #[test]
    fn merge_for_you_excludes_followed_dedupes_and_ranks() {
        let followed_set: std::collections::HashSet<String> = ["FOLLOWED".to_lowercase()].into_iter().collect();
        let candidates = vec![
            stream("small", 10),
            stream("followed", 9999), // followed (any case): out despite viewers
            stream("big", 500),
            stream("SMALL", 20), // duplicate login: first occurrence kept
            stream("", 9999),    // no login: out
        ];
        let cards = merge_for_you(candidates, &followed_set);
        let logins: Vec<&str> = cards.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(logins, vec!["big", "small"]);
        // Caps at 24.
        let many: Vec<LiveStream> = (0..30).map(|i| stream(&format!("ch{i}"), i)).collect();
        assert_eq!(merge_for_you(many, &std::collections::HashSet::new()).len(), 24);
    }
}
