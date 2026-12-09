//! The screens. Behaviour from bolli-twitch (Twitch's TV app); the look is LG webOS minimalism
//! (`ui/theme.rs`): flat matte surfaces, restrained chrome, thin accent focus rings, and the
//! cover-art palette (`ui/palette.rs`, with Settings' fixed Accent Color) reserved for focus,
//! LIVE and playback state. Hero backdrops crossfade, muted under a flat scrim.

use crate::catalog::{self, Ask, Card, Catalog, Kind, Msg, Row};
use crate::chat::{ChatPanel, Look};
use crate::chatlayout::Rect;
use crate::prefs::{Backgrounds, Language, LoadingWord, MinimalView, PointsPos, Prefs, QualityPref, StartPage, TextBackgrounds, UiTheme};
use crate::watch::Watch;
use crate::player::{Phase, Player};
use crate::signin::{self, SignIn};
use crate::ui::gfx::{alpha, rgba, Color, Gfx, H, W};
use crate::ui::icons::{Icon, Icons};
use crate::ui::glass::GlassBackdrop;
use crate::ui::images::Images;
use crate::ui::orbs::{OrbPush, Orbs};
use crate::ui::palette::{Accent, AccentTheme};
use crate::ui::theme::{self, BG, LIVE, MUTED, SURFACE, SURFACE_HI, TEXT};
use crate::ui::text::{Text, Weight};
use std::time::{Duration, Instant};
use ot_core::browse::{ChannelInfo, SuggestKind, Suggestion};
use ot_core::gate::{self, Failure, GateInfo};
use ot_core::i18n::{self, tr, trf, Lang};
use ot_core::vodplay::{self, ResumeEntry, SeekTrack};
use ot_core::favorites::{self as favcore, FavoriteState, FavoritesList, FeedCache, LatestFeed};
use ot_core::history::{self as hist, HistoryAnswer, WatchHistory};
use crate::prefs::HistoryMode;
use std::collections::HashMap;

mod draw_menu;
mod draw_player;
mod draw_screens;
mod hold;
mod hooks;
mod keys;
mod library;
mod overlay;
mod pager;
mod player;
mod pointer;
mod preview;
mod rest;
mod rewind;
mod search;
mod stall;
mod settings;
mod tick;
mod update;


/// bolli follow.ts
const UNFOLLOW_TEXT: &str = "You will no longer receive notifications, have access to their Follower Emotes or see them in your followed channels list.";
/// bolli player.ts: the jump to a chosen position once the arrows rest.
const SEEK_SOON_MS: u128 = 700;
/// bolli player.ts: where the viewer is in a past broadcast is kept every 15 s.
const KEEP_EVERY_S: u64 = 15;

// Theme colours live in ui/theme.rs (BG, SURFACE, SURFACE_HI, TEXT, MUTED, LIVE).

/// The top menu (bolli menu.ts): Favorites after Home, and History before it with Watch History on its own page.
const MENU_ALL: [&str; 6] = ["Home", "History", "Favorites", "Following", "Browse", "Search"];
/// A favorite's round card (bolli tiles.ts FAVORITE_CHANNEL, 148 px at 1280).
const FAV_W: f32 = 222.0;
const LEFT: f32 = 96.0;
const STREAM_W: f32 = 400.0;
const STREAM_H: f32 = 225.0;
const CAT_W: f32 = 210.0;
const CAT_H: f32 = 280.0;
const GAP: f32 = 28.0;
const ROW_STEP: f32 = 400.0;

// Browse (bolli browse.ts): 8 per row, the first row at y 234, rows 414 apart.
const BROWSE_PER: usize = 8;
/// Cards to a row on a category's page.
const CAT_PER: usize = 4;
const BROWSE_W: f32 = 190.0;
const BROWSE_H: f32 = 253.0;
const BROWSE_GAP: f32 = 24.0;

// Search's keyboard (bolli search.ts LINES): Space spans 6 keys, Clear and Search 2.
const KB_LINES: [&[&str]; 5] = [
    &["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"],
    &["k", "l", "m", "n", "o", "p", "q", "r", "s", "t"],
    &["u", "v", "w", "x", "y", "z", "'", "-", "_", "Delete"],
    &["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"],
    &["Space", "Clear", "Search"],
];
const KEY_W: f32 = 92.0;
const KEY_H: f32 = 76.0;
const KEY_GAP: f32 = 12.0;
const KB_X: f32 = LEFT;
const KB_Y: f32 = 368.0;
const LIST_X: f32 = 1280.0;
const LIST_Y: f32 = 368.0;
const LIST_ROW: f32 = 82.0;
const SUGGEST_MS: u64 = 250;
const RECENT_MAX: usize = 10;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    Ok,
    Back,
    /// Media keys (bolli player.ts mediaKey): Play resumes, Pause pauses, PlayPause toggles.
    Play,
    Pause,
    PlayPause,
    Rewind,
    FastForward,
}

#[derive(PartialEq, Clone, Copy, Debug)]
enum Screen {
    Home,
    Browse,
    Search,
    Category,
    Player,
    /// A prompt over the screen (bolli prompt.ts): stream ended, Watch Again?, Oh bummer…, Unfollow?
    Ended,
    Channel,
    Following,
    /// Bolli's Favorites tab (views/favorites/favorites.ts).
    Favorites,
    /// Watch History's own page (views/history.ts HistoryView).
    History,
    SignIn,
    Profile,
    Settings,
    /// Settings › Live Chat (bolli chat-settings.ts).
    ChatSettings,
    /// The player's options page (bolli options.ts), a QR page over it, and Not interested's question.
    Options,
    /// The channel's profile details over the playing video (the avatar opens it; the video plays on).
    PlayerProfile,
    Qr,
    NotInterested,
    /// What's new in this version (app/update.rs), once after an update.
    News,
}

/// Settings' rows (bolli account/settings.ts, the ones this app has: docs/SETTINGS.md).
#[derive(Clone, Copy, PartialEq, Debug)]
enum Set {
    Profile,
    StartPage,
    Accent,
    Theme,
    BackgroundAnimation,
    PointsPos,
    TextBackgrounds,
    MinimalView,
    StartOverlay,
    PreserveStream,
    BackgroundKeep,
    ResumeStream,
    ReducedMotion,
    LoadingWord,
    Language,
    Mature,
    Quality,
    AdsNotice,
    StartDim,
    KeepPreview,
    Chat,
    WatchHistory,
    ClearHistory,
    LiveRow,
    AllRow,
    FavPreviews,
    Notices,
    Points,
    Updates,
    Version,
}
const SETTINGS: [Set; 30] = [
    Set::Profile,
    Set::StartPage,
    Set::Accent,
    Set::Theme,
    Set::BackgroundAnimation,
    Set::PointsPos,
    Set::TextBackgrounds,
    Set::MinimalView,
    Set::StartOverlay,
    Set::PreserveStream,
    Set::BackgroundKeep,
    Set::ResumeStream,
    Set::ReducedMotion,
    Set::LoadingWord,
    Set::Language,
    Set::WatchHistory,
    Set::ClearHistory,
    Set::Mature,
    Set::Quality,
    Set::AdsNotice,
    Set::StartDim,
    Set::KeepPreview,
    Set::Chat,
    Set::LiveRow,
    Set::AllRow,
    Set::FavPreviews,
    Set::Notices,
    Set::Points,
    Set::Updates,
    Set::Version,
];
/// A grid of `n` cards, `per` to a row: where an arrow moves the focus `f`, or None when it cannot move (Up on the
/// first row leaves the grid). Down on the row before a short last row lands on its last card.
fn grid_step(f: usize, n: usize, per: usize, k: Key) -> Option<usize> {
    match k {
        Key::Left if f % per > 0 => Some(f - 1),
        Key::Right if f + 1 < n && (f + 1) % per != 0 => Some(f + 1),
        Key::Up if f >= per => Some(f - per),
        Key::Down if f + per < n => Some(f + per),
        Key::Down if n > 0 && f / per < (n - 1) / per => Some(n - 1),
        _ => None,
    }
}

/// The start pages (bolli start-page.ts).
const STARTS: [StartPage; 6] = [StartPage::Home, StartPage::History, StartPage::Favorites, StartPage::Following, StartPage::Browse, StartPage::Search];

#[derive(PartialEq, Clone, Copy)]
enum SearchFocus {
    Keyboard,
    List,
    Results,
}

/// A list row of Search: a recent search, Clear Recent Searches, the typed text, or a suggestion.
#[derive(Clone)]
enum ListItem {
    Recent(String),
    Clear,
    Suggest(Suggestion),
}

/// What a prompt's button does.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Act {
    Profile,
    Home,
    SaveSignIn,
    Again,
    WatchLive,
    Back,
    Reload,
    Unfollow,
    Cancel,
    /// The gate's Start Watching / Watch Anyway (bolli player.ts passGate).
    Pass,
    /// The gate's Sign In (a region that needs an account).
    SignIn,
    /// Settings' Clear Watch History, and its No (back to Settings).
    ClearHistory,
    ToSettings,
    /// Settings › Updates' confirm box: install the newer version.
    Update,
}

/// Twitch's content gate for what is playing (bolli player.ts `gated`, `gateKnown`).
#[derive(Clone, PartialEq, Debug, Default)]
enum Gating {
    /// Decided: it plays.
    #[default]
    Open,
    /// Asked for this id; the picture waits.
    Waiting(String),
    /// The gate shows, for this channel (login).
    Shown(String),
}

#[derive(Default)]
struct Prompt {
    title: String,
    /// The lines under the title; true: the gate's bold line (bolli bt-pl-prompt-strong).
    lines: Vec<(String, bool)>,
    buttons: Vec<(String, Act)>,
    focus: usize,
    /// No picture of what was playing (the gate: mature content's still is not shown).
    no_art: bool,
}

/// What is under the Magic Remote's pointer (laid down while drawing; the last drawn is on top).
#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Menu(usize),
    /// rows (0 Home, 1 Following, 2 Search's results, 3 the channel page's), row, card
    Card(u8, usize, usize),
    Browse(usize),
    Cat(usize),
    Key(usize, usize),
    List(usize),
    ChBtn(usize),
    Prompt(usize),
    Profile(usize),
    Ov(OvBtn),
    Quality(usize),
    Unfollow(usize),
    Setting(usize),
    /// The player's avatar.
    PlAvatar,
    /// The Follow/Unfollow button of the profile drawn over the player.
    ProfileFollow,
    /// The player's seek bar.
    Track,
    /// Try Again under a list that could not be had.
    Retry,
    /// The offer to skip a past broadcast's muted stretch.
    SkipMuted,
    /// A choice of the channel's menu (OK held on a tile).
    Hold(usize),
    /// Home's circular refresh button beside the brand pill.
    Refresh,
    Back,
}

/// The player's buttons at the right of its overlay (bolli player.ts: Follow, then quality and chat).
#[derive(Clone, Copy, PartialEq, Debug)]
enum OvBtn {
    /// A clip's Watch Full Video (its past broadcast from where the clip starts).
    Full,
    Follow,
    /// The options page (bolli options.ts).
    Options,
    Quality,
    /// Hide Chat / Show Chat (bolli chat-choice.ts).
    Chat,
    /// Writing in the live chat.
    Say,
}

/// Where focus is on a player (bolli player.ts LINKS): Go Back, a video's track, the avatar, or a button.
#[derive(Clone, Copy, PartialEq, Debug)]
enum PlFocus {
    Back,
    Knob,
    Avatar,
    Btn,
}

/// A row of the player's options page (bolli options.ts).
#[derive(Clone, Copy, PartialEq, Debug)]
enum Opt {
    ChatSettings,
    ReportVideo,
    ReportChannel,
    NotInterested,
}

/// The channel page's header buttons.
#[derive(Clone, Copy, PartialEq)]
enum ChBtn {
    Follow,
    /// bolli favorites/star.ts: beside Follow, in its look.
    Favorite,
    Watch,
}

struct Toast {
    text: String,
    until: Instant,
}

/// A stream left paused by `stop_or_preserve`: still loaded until `until`, so going straight back
/// in resumes it without reloading the stream (no fresh ad break).
struct Preserved {
    id: String,
    live: bool,
    until: Instant,
}

/// Favorites' Latest Broadcasts as a grid (bolli favorites.ts: four past broadcasts a row): its first row's title, and
/// the mark that starts the title of each row under it (not drawn).
const LATEST_TITLE: &str = "Latest Broadcasts";
const GRID_MARK: char = '\u{1}';
const GRID_PER: usize = 4;

/// The preview picture URLs of these cards, to fetch again (a list answered, or its screen shown again): kept
/// by URL, a picture would otherwise stay the one from when it was first drawn, however fresh the list is.
fn push_preview_images(into: &mut Vec<String>, cards: &[Card]) {
    for card in cards {
        if !card.image.is_empty() {
            into.push(card.image.clone());
        }
    }
}

/// [`push_preview_images`] for every card of every row.
fn push_row_preview_images(into: &mut Vec<String>, rows: &[Row]) {
    for row in rows {
        push_preview_images(into, &row.cards);
    }
}

/// A row of a grid (its column carries up and down, it never scrolls sideways).
fn is_grid(title: &str) -> bool {
    title == LATEST_TITLE || title.starts_with(GRID_MARK)
}

/// Rows with smooth vertical & horizontal scrolling (Home, Search's results).
#[derive(Default)]
struct Rows {
    rows: Vec<Row>,
    row: usize,
    col: Vec<usize>,
    col_scroll: Vec<f32>,
    scroll: f32,
}

impl Rows {
    fn set(&mut self, rows: Vec<Row>) {
        self.col = vec![0; rows.len()];
        self.col_scroll = vec![0.0; rows.len()];
        self.rows = rows;
        self.row = self.row.min(self.rows.len().saturating_sub(1));
    }

    fn focused(&self) -> Option<&Card> {
        self.rows.get(self.row)?.cards.get(*self.col.get(self.row)?)
    }

    /// New rows in place (bolli favorites.ts rebuild): focus stays on its row (by title) and every row keeps its
    /// focused tile, or that tile's place where it is gone; a new row starts at its first tile.
    fn keep(&mut self, rows: Vec<Row>) {
        let was: Vec<(String, String, usize, f32)> = self
            .rows
            .iter()
            .enumerate()
            .map(|(i, r)| (r.title.clone(), r.cards.get(self.col[i]).map(|c| c.id.clone()).unwrap_or_default(), self.col[i], self.col_scroll[i]))
            .collect();
        let at = self.rows.get(self.row).map(|r| r.title.clone());
        self.col = rows
            .iter()
            .map(|r| match was.iter().find(|w| w.0 == r.title) {
                Some(w) => r.cards.iter().position(|c| c.id == w.1).unwrap_or(w.2.min(r.cards.len().saturating_sub(1))),
                None => 0,
            })
            .collect();
        self.col_scroll = rows.iter().map(|r| was.iter().find(|w| w.0 == r.title).map(|w| w.3).unwrap_or(0.0)).collect();
        self.row = at.and_then(|t| rows.iter().position(|r| r.title == t)).unwrap_or(self.row.min(rows.len().saturating_sub(1)));
        self.rows = rows;
    }

    fn tick_scroll(&mut self, dt: f32) {
        let k = (dt * 12.0).min(1.0);
        self.scroll += (self.row as f32 * ROW_STEP - self.scroll) * k;
        for (ri, r) in self.rows.iter().enumerate() {
            let (w, _) = r.cards.first().map(App::card_size).unwrap_or((STREAM_W, STREAM_H));
            let target = if is_grid(&r.title) { 0.0 } else { self.col[ri].saturating_sub(1) as f32 * (w + GAP) };
            self.col_scroll[ri] += (target - self.col_scroll[ri]) * k;
        }
    }

    /// Arrow keys; false when Up leaves the first row.
    fn key(&mut self, k: Key) -> bool {
        if self.rows.is_empty() {
            return k != Key::Up;
        }
        match k {
            Key::Up if self.row == 0 => return false,
            Key::Up | Key::Down => {
                let to = if k == Key::Up { self.row - 1 } else { self.row + 1 };
                if to >= self.rows.len() {
                    return true;
                }
                // In a grid the column goes along (the last tile of a shorter row).
                if is_grid(&self.rows[self.row].title) && is_grid(&self.rows[to].title) {
                    self.col[to] = self.col[self.row].min(self.rows[to].cards.len().saturating_sub(1));
                }
                self.row = to;
            }
            Key::Left => self.col[self.row] = self.col[self.row].saturating_sub(1),
            Key::Right if self.col[self.row] + 1 < self.rows[self.row].cards.len() => self.col[self.row] += 1,
            _ => {}
        }
        true
    }
}

pub struct App {
    /// The Octane mark in the menu's brand pill (made on first draw, once GL is up).
    logo: Option<crate::ui::gfx::Texture>,
    icons: Icons,
    sys_lang: Lang,
    menu_refresh: bool,
    home_keep: bool,
    ov_drawn: std::cell::Cell<bool>,
    screen: Screen,
    home: Rows,
    loading: bool,
    error: Option<String>,
    /// Focus in the top menu (on Home, Browse, Search and Profile).
    in_menu: bool,
    menu: usize,
    // Theme state: the (dynamic or fixed) accent and the backdrop crossfade.
    time_s: f32,
    accent: AccentTheme,
    bg_cur: String,
    bg_prev: String,
    bg_fade: f32,
    // The top bar's sliding focus pill (flat accent fill, gentle stretch)
    nav_px: f32,
    nav_pw: f32,
    nav_pill_a: f32,
    nav_stretch: f32,
    nav_dir: f32,
    nav_init: bool,
    // Browse
    browse: Vec<Card>,
    browse_focus: usize,
    browse_scroll: f32,
    // Category page
    cat_name: String,
    cat_cards: Vec<Card>,
    cat_focus: usize,
    cat_scroll: f32,
    cat_back: Screen,
    /// The category page's back arrow has focus (Up from the top row): OK goes back.
    cat_back_focus: bool,
    /// The player-profile overlay's focus: 0 the back arrow, 1 the Follow button.
    pp_focus: usize,
    /// A stream kept loaded (paused) after leaving the player, within its preservation window.
    preserved: Option<Preserved>,
    /// The stream that was playing when Octane last closed, to return to on startup
    /// (Settings › Resume Last Stream); kept in `last-stream.json`.
    last_stream: Option<ot_core::laststream::LastStream>,
    /// Buffering wordmark state: when the current loading stretch began, and the fade-out
    /// (start instant, cycle time frozen at resume) once playback resumes.
    loading_since: Option<Instant>,
    loading_fade: Option<(Instant, Duration)>,
    // Search
    text: String,
    kb: (usize, usize),
    sfocus: SearchFocus,
    list_focus: usize,
    recent: Vec<String>,
    suggestions: Vec<Suggestion>,
    suggest_at: Option<Instant>,
    results: Rows,
    results_for: String,
    searching: bool,
    // Player
    back_to: Screen,
    playing: Option<Card>,
    overlay_until: Instant,
    toast: Option<Toast>,
    lift: f32,
    data_dir: std::path::PathBuf,
    // Channel page
    channel: Option<ChannelInfo>,
    ch_login: String,
    ch_back: Screen,
    // Account
    account: Option<String>,
    signin: Option<SignIn>,
    sign_code: Option<(String, String, qrcodegen::QrCode)>,
    sign_error: Option<String>,
    prof_focus: usize,
    prompt: Prompt,
    // Following
    following: Rows,
    following_refresh: ot_core::follow::FollowingRefresh,
    /// The Original theme's ambient orbs and their blurred-backdrop bake (unused in the LG theme).
    orbs: Orbs,
    glass_bg: GlassBackdrop,
    /// The screen last drawn: arriving at a list screen again fetches its rows' preview pictures anew (draw).
    drawn_screen: Screen,
    /// Preview pictures a fresh list answer asks to fetch again (let go in `draw`, which owns the pictures).
    refresh_images: Vec<String>,
    // Channel page rows and buttons
    ch_rows: Rows,
    ch_latest: Option<Card>,
    ch_in_rows: bool,
    ch_btn: usize,
    ch_rows_y: f32,
    // Videos and clips
    play_ready: Option<(String, String, bool)>,
    /// Favorites kept on the TV (bolli api/favorites.ts), Twitch's last answer about them and when it was asked.
    favs: FavoritesList,
    fav_states: HashMap<String, FavoriteState>,
    fav_asked: Option<Instant>,
    fav_answered: bool,
    /// Latest Broadcasts (bolli favorites-latest.ts) and whether a page of it is being asked.
    latest: LatestFeed,
    latest_asking: bool,
    fav_rows: Rows,
    /// A key moved focus on Favorites: from then on it stays on its row (before, on the first: bolli favorites.ts).
    fav_touched: bool,
    /// Watch History kept on the TV (bolli api/history.ts), Twitch's answer about its channels, its page's rows.
    history: WatchHistory,
    /// OK held on a tile: the press, the channel's menu, a favorite being moved.
    hold: hold::Hold,
    /// Focus resting on a tile: its key, since when, and whether it was asked ahead.
    rest: (String, Instant, bool),
    /// Stalls of the playback on screen, and Auto's ceiling for the run.
    stalls: stall::Stalls,
    hist_answer: HistoryAnswer,
    hist_asked: Option<Instant>,
    hist_rows: Rows,
    /// What plays was noted in Watch History (its card id).
    noted: Option<String>,
    /// Settings › Live Chat while it shows.
    chatset: Option<crate::chatset::ChatSettings>,
    /// Twitch's content gate for what is playing, its answer (id, gate) and a failure told by the worker.
    gating: Gating,
    gate_answer: Option<(String, Option<GateInfo>)>,
    /// Live rewind: the live line, and the live stream to come back to while its recording plays.
    rw: rewind::Rewind,
    /// Favorites Previews: the past broadcast whose picture moves in its tile.
    fav_pv: Option<String>,
    failed: Option<(String, Failure, bool)>,
    /// Channels whose mature gate was passed in this run (bolli gate.ts `accepted`).
    gate_ok: std::collections::HashSet<String>,
    seek: SeekTrack,
    seek_at: Option<Instant>,
    resume: Vec<ResumeEntry>,
    kept_at: Instant,
    t0: Instant,
    // The live player's chat (bolli chat-choice.ts: shown or hidden as the viewer last left it, kept on the TV).
    chat: Option<ChatPanel>,
    chat_on: bool,
    /// The live overlay's buttons (0 Quality, 1 Chat) and the quality menu (bolli quality.ts): its focus
    /// (0 Auto, then the qualities) while open, and the choice (None: Auto).
    ov_btn: OvBtn,
    /// A Follow / Unfollow the viewer pressed in the player, sent to Twitch from key().
    follow_ask: Option<(String, bool)>,
    /// Where focus is on the player.
    pl_focus: PlFocus,
    /// What plays is a live stream (its focus starts on the avatar).
    playing_kind_live: bool,
    /// A button of the row was focused in this player (else the row is entered at its first).
    ov_btn_set: bool,
    /// Watch Full Video was pressed (played from key(), which has the catalog).
    want_full: bool,
    /// The options page paused the video (it plays again on Back).
    opt_paused: bool,
    /// The channel that plays as Twitch gave it (the avatar, Not interested).
    pl_channel: Option<favcore::Favorite>,
    /// A clip's past broadcast and where the clip starts in it (Watch Full Video).
    clip_video: Option<(String, u64)>,
    /// The options page: its focused row (None: Go Back), and a QR page over it (title, text, address, code).
    opt_focus: Option<usize>,
    qr_page: Option<(String, String, String, qrcodegen::QrCode)>,
    /// Not interested's "Are you sure?" (its focused button).
    ni_focus: usize,
    /// Where Settings › Live Chat goes back to (Settings, or the player from its options).
    chatset_back: Screen,
    /// Whether the account follows the channel that plays (its login), once Twitch said.
    pl_follow: Option<(String, bool)>,
    /// Where the Quality button was drawn (its menu opens over it).
    q_x: std::cell::Cell<f32>,
    /// The player's Unfollow box (bolli follow.ts confirm): its focused button.
    unf_box: Option<usize>,
    /// The past broadcast that plays: its qualities (name, height, media playlist) and its master playlist (Auto).
    vod_q: Vec<(String, u32, String)>,
    vod_master: String,
    /// The past broadcast playing still records: it plays through the local proxy, which adds its end.
    vod_rec: bool,
    /// Writing to the chat (SmartTwitchTV's chat input): the text and the keyboard's focus, while open.
    compose: Option<(String, (usize, usize))>,
    /// Test hook: a line posted once the chat may post (launch parameter "say").
    pub say: Option<String>,
    /// The pointer's places this frame, and whether it leads (arrows hand back to the focus' own scrolling).
    hits: std::cell::RefCell<Vec<(f32, f32, f32, f32, Hit)>>,
    pointer_on: bool,
    prefs: Prefs,
    set_focus: usize,
    /// Watch time and channel points of the live stream playing (signed in).
    watch: Option<Watch>,
    started: bool,
    /// The past broadcast's muted stretches (red on its track) and whether the position is in one.
    muted: Vec<(f64, f64)>,
    in_muted: bool,
    /// The offer to skip the muted stretch the position entered: where it ends, and until when it shows.
    skip_muted: Option<(f64, Instant)>,
    /// Start Dim: the overlay shows again for its moment once the picture moves.
    dim_pending: bool,
    /// What plays in the channel page's box (preview.rs).
    preview: Option<preview::Preview>,
    /// The screen's list that could not be had (pager.rs): which, and whether Twitch refused it.
    list_fail: Option<(catalog::ListKey, bool)>,
    retry_due: Option<Instant>,
    retry_ms: u64,
    /// The account changed (signed in / out): main hands it to the proxy.
    pub proxy_auth: Option<Option<String>>,
    auth_token: Option<String>,
    qmenu: Option<usize>,
    qpick: Option<u32>,
    /// Remembered "Auto (max)": no fixed height, always the best available (and no stall step-down).
    qauto_max: bool,
    pub quit: bool,
    upd: update::Upd,
}

impl App {
    pub fn new(catalog: &Catalog, data_dir: &std::path::Path, account: Option<String>, auth_token: Option<String>) -> App {
        catalog.ask(Ask::Home);
        let prefs = Prefs::load(data_dir);
        let chat_on = prefs.chat_shown;
        let recent = std::fs::read_to_string(data_dir.join("recent.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        App {
            logo: None,
            icons: Icons::default(),
            sys_lang: Lang::En,
            menu_refresh: false,
            home_keep: false,
            ov_drawn: std::cell::Cell::new(false),
            screen: Screen::Home,
            home: Rows::default(),
            loading: true,
            error: None,
            in_menu: false,
            menu: 0,
            time_s: 0.0,
            accent: AccentTheme::new(),
            bg_cur: String::new(),
            bg_prev: String::new(),
            bg_fade: 1.0,
            nav_px: 0.0,
            nav_pw: 0.0,
            nav_pill_a: 0.0,
            nav_stretch: 0.0,
            nav_dir: 1.0,
            nav_init: false,
            browse: Vec::new(),
            browse_focus: 0,
            browse_scroll: 0.0,
            cat_name: String::new(),
            cat_cards: Vec::new(),
            cat_focus: 0,
            cat_scroll: 0.0,
            cat_back: Screen::Home,
            cat_back_focus: false,
            pp_focus: 0,
            preserved: None,
            last_stream: ot_core::laststream::LastStream::load(data_dir),
            loading_since: None,
            loading_fade: None,
            text: String::new(),
            kb: (0, 0),
            sfocus: SearchFocus::Keyboard,
            list_focus: 0,
            recent,
            suggestions: Vec::new(),
            suggest_at: None,
            results: Rows::default(),
            results_for: String::new(),
            searching: false,
            back_to: Screen::Home,
            playing: None,
            overlay_until: Instant::now(),
            toast: None,
            lift: 1.0,
            data_dir: data_dir.to_path_buf(),
            channel: None,
            ch_login: String::new(),
            ch_back: Screen::Home,
            account,
            signin: None,
            sign_code: None,
            sign_error: None,
            prof_focus: 0,
            prompt: Prompt::default(),
            following: Rows::default(),
            following_refresh: Default::default(),
            orbs: Orbs::new(),
            glass_bg: GlassBackdrop::new(),
            drawn_screen: Screen::Home,
            refresh_images: Vec::new(),
            ch_rows: Rows::default(),
            ch_latest: None,
            ch_in_rows: false,
            ch_btn: 0,
            ch_rows_y: 900.0,
            play_ready: None,
            favs: FavoritesList::load(&data_dir),
            fav_states: HashMap::new(),
            fav_asked: None,
            fav_answered: false,
            latest: LatestFeed::new(),
            latest_asking: false,
            fav_rows: Rows::default(),
            fav_touched: false,
            history: WatchHistory::load(&data_dir),
            hold: Default::default(),
            rest: (String::new(), Instant::now(), false),
            stalls: Default::default(),
            hist_answer: HistoryAnswer::load(&data_dir),
            hist_asked: None,
            hist_rows: Rows::default(),
            noted: None,
            chatset: None,
            gating: Gating::Open,
            gate_answer: None,
            rw: Default::default(),
            fav_pv: None,
            failed: None,
            gate_ok: Default::default(),
            seek: SeekTrack::default(),
            seek_at: None,
            resume: std::fs::read_to_string(data_dir.join("resume.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default(),
            kept_at: Instant::now(),
            t0: Instant::now(),
            chat: None,
            ov_btn: OvBtn::Chat,
            pl_focus: PlFocus::Avatar,
            playing_kind_live: false,
            want_full: false,
            ov_btn_set: false,
            opt_paused: false,
            pl_channel: None,
            clip_video: None,
            opt_focus: Some(0),
            qr_page: None,
            ni_focus: 0,
            chatset_back: Screen::Settings,
            follow_ask: None,
            pl_follow: None,
            unf_box: None,
            q_x: std::cell::Cell::new(0.0),
            vod_q: Vec::new(),
            vod_master: String::new(),
            vod_rec: false,
            compose: None,
            say: None,
            hits: std::cell::RefCell::new(Vec::new()),
            pointer_on: false,
            prefs,
            set_focus: 0,
            watch: None,
            started: false,
            muted: Vec::new(),
            in_muted: false,
            skip_muted: None,
            dim_pending: false,
            preview: None,
            list_fail: None,
            retry_due: None,
            retry_ms: pager::RETRY_FIRST_MS,
            proxy_auth: None,
            auth_token,
            qmenu: None,
            qpick: None,
            qauto_max: false,
            chat_on,
            quit: false,
            upd: Default::default(),
        }
    }

    /// One line of focus state for logs (the scripted key test).
    #[cfg(feature = "test-hooks")]
    pub fn focus_state(&self) -> String {
        format!(
            "screen {} in_menu {} menu {} refresh {} home_row {} home_col {:?} browse {} kb {:?} sfocus {} text '{}'",
            self.screen_name(),
            self.in_menu,
            self.menu,
            self.menu_refresh,
            self.home.row,
            self.home.col.get(self.home.row),
            self.browse_focus,
            self.kb,
            match self.sfocus {
                SearchFocus::Keyboard => "kb",
                SearchFocus::List => "list",
                SearchFocus::Results => "results",
            },
            self.text
        )
    }

    pub fn screen_name(&self) -> &'static str {
        match self.screen {
            Screen::Home => "home",
            Screen::Browse => "browse",
            Screen::Search => "search",
            Screen::Category => "category",
            Screen::Player => "player",
            Screen::Ended => "ended",
            Screen::Channel => "channel",
            Screen::Following => "following",
            Screen::Favorites => "favorites",
            Screen::History => "history",
            Screen::Settings => "settings",
            Screen::ChatSettings => "chatsettings",
            Screen::Options => "options",
            Screen::PlayerProfile => "playerprofile",
            Screen::Qr => "qr",
            Screen::NotInterested => "notinterested",
            Screen::News => "news",
            Screen::SignIn => "signin",
            Screen::Profile => "profile",
        }
    }

    pub fn on_msg(&mut self, m: Msg) {
        match m {
            Msg::Update(r) => self.on_update(r),
            Msg::Home(rows) => {
                self.list_answered();
                self.home_keep = false;
                push_row_preview_images(&mut self.refresh_images, &rows);
                self.home.keep(rows);
                self.loading = false;
                self.error = None;
            }
            Msg::Browse(cards) => {
                self.list_answered();
                push_preview_images(&mut self.refresh_images, &cards);
                self.browse = cards;
                self.loading = false;
            }
            Msg::Category(name, cards) if name == self.cat_name => {
                self.list_answered();
                push_preview_images(&mut self.refresh_images, &cards);
                self.cat_cards = cards;
                self.loading = false;
            }
            Msg::Search(term, rows) if term == self.results_for => {
                self.list_answered();
                push_row_preview_images(&mut self.refresh_images, &rows);
                self.results = Rows::default();
                self.results.set(rows);
                self.searching = false;
            }
            Msg::Suggest(text, s) if text == self.text => {
                self.suggestions = s;
                self.list_focus = self.list_focus.min(self.list_items().len().saturating_sub(1));
            }
            Msg::Channel(info) if info.login.eq_ignore_ascii_case(&self.ch_login) => {
                self.list_answered();
                self.channel = Some(info);
            }
            Msg::ChannelRows(login, rows, latest) if login.eq_ignore_ascii_case(&self.ch_login) => {
                self.list_answered();
                push_row_preview_images(&mut self.refresh_images, &rows);
                self.ch_rows = Rows::default();
                self.ch_rows.set(rows);
                self.ch_latest = latest;
            }
            Msg::Following(session, rows) => {
                if !self.following_refresh.finish(session) {
                    return;
                }
                push_row_preview_images(&mut self.refresh_images, &rows);
                self.following.keep(rows);
                if self.screen == Screen::Following {
                    self.list_answered();
                    self.loading = false;
                }
            }
            Msg::Play(id, url, hls) => {
                if let Some(p) = self.preview.as_mut().filter(|p| !p.live && !p.started && p.key == id) {
                    p.ready = Some((url.clone(), hls));
                }
                if self.playing.as_ref().is_some_and(|c| c.id == id) {
                    self.play_ready = Some((id, url, hls));
                }
            }
            Msg::Gate(id, g) => self.gate_answer = Some((id, g)),
            Msg::LiveInfo(login, u) => self.rw.answer = Some((login, u)),
            Msg::Failed(id, f, watch_live) => {
                if self.playing.as_ref().is_some_and(|c| c.id == id && matches!(c.kind, Kind::Video | Kind::Clip)) {
                    self.failed = Some((id, f, watch_live));
                }
            }
            Msg::Recording(id, on) => {
                if on {
                    crate::log("player: the broadcast still records: served with an end");
                }
                if self.playing.as_ref().is_some_and(|c| c.id == id) || self.preview.as_ref().is_some_and(|p| !p.live && p.key == id) {
                    self.vod_rec = on;
                }
            }
            Msg::Muted(id, ranges) => {
                crate::log(&format!("player: {} muted stretches", ranges.len()));
                if let Some(p) = self.preview.as_mut().filter(|p| !p.live && p.key == id) {
                    p.muted = ranges.clone();
                }
                if self.playing.as_ref().is_some_and(|c| c.id == id) {
                    self.muted = ranges;
                }
            }
            Msg::Followed(login, on) => {
                if let Some(c) = self.channel.as_mut().filter(|c| c.login.eq_ignore_ascii_case(&login)) {
                    c.followed = Some(on);
                    if on {
                        c.followers += 1;
                    } else {
                        c.followers = c.followers.saturating_sub(1);
                    }
                }
                if self.pl_follow.as_ref().is_some_and(|(l, _)| l.eq_ignore_ascii_case(&login)) {
                    self.pl_follow = Some((login.clone(), on));
                }
                self.toast(&if on { trf("You are now following {0}", &[&login]) } else { trf("You unfollowed {0}", &[&login]) });
            }
            Msg::Variants(id, vs) => {
                if let Some(p) = self.preview.as_mut().filter(|p| !p.live && p.key == id) {
                    p.variants = vs.clone();
                }
                if self.playing.as_ref().is_some_and(|c| c.id == id) {
                    self.vod_q = vs;
                }
            }
            Msg::PlayChannel(c) => {
                if self.play_login().eq_ignore_ascii_case(&c.login) {
                    self.pl_channel = Some(c);
                }
            }
            Msg::ClipVideo(slug, video, at) => {
                if self.playing.as_ref().is_some_and(|c| c.id == slug) {
                    self.clip_video = Some((video, at));
                }
            }
            Msg::AddFavorite(Some(f)) => self.set_favorite(f, true),
            Msg::AddFavorite(None) => self.toast(tr("Failed to add to Favorites. Please try again.")),
            Msg::NotInterestedFailed => self.toast(tr("Failed to remove interest. Please try again.")),
            Msg::FollowFailed(on) => self.toast(if on { tr("Failed to follow. Please try again.") } else { tr("Failed to unfollow. Please try again.") }),
            Msg::IsFollowing(login, on) => {
                if let Some(on) = on.filter(|_| self.play_login().eq_ignore_ascii_case(&login)) {
                    self.pl_follow = Some((login, on));
                }
            }
            Msg::Favorites(states) => {
                self.fav_answered = true;
                if let Some(states) = states {
                    let answered: std::collections::HashSet<String> = states.iter().map(|st| st.channel.id.clone()).collect();
                    let channels: Vec<favcore::Favorite> = states.iter().map(|st| st.channel.clone()).collect();
                    for st in states {
                        self.fav_states.insert(st.channel.id.clone(), st);
                    }
                    // (a name or picture changed on Twitch: the list takes it)
                    if self.favs.note(&channels) {
                        let _ = self.favs.save(&self.data_dir);
                    }
                    let _ = FeedCache::build(self.favs.items(), &answered, &self.fav_states, crate::chat::now_ms()).save(&self.data_dir);
                    self.latest.seed(self.favs.items(), &self.fav_states);
                }
                self.rebuild_favorites();
                self.rebuild_history();
                push_row_preview_images(&mut self.refresh_images, &self.fav_rows.rows);
                push_row_preview_images(&mut self.refresh_images, &self.hist_rows.rows);
            }
            Msg::FavoritesMore(states) => {
                crate::log(&format!("favorites: {} more came", states.len()));
                let channels: Vec<favcore::Favorite> = states.iter().map(|st| st.channel.clone()).collect();
                for st in states {
                    self.fav_states.insert(st.channel.id.clone(), st);
                }
                if self.favs.note(&channels) {
                    let _ = self.favs.save(&self.data_dir);
                }
                self.latest.seed(self.favs.items(), &self.fav_states);
                self.rebuild_favorites();
                self.rebuild_history();
                push_row_preview_images(&mut self.refresh_images, &self.fav_rows.rows);
                push_row_preview_images(&mut self.refresh_images, &self.hist_rows.rows);
            }
            Msg::Latest(due, pages) => {
                self.latest_asking = false;
                crate::log(&format!("favorites: {} pages of past broadcasts came", pages.len()));
                for (id, videos, next) in pages {
                    if let Some((_, cursor)) = due.iter().find(|(f, _)| f.id == id) {
                        self.latest.apply_page(&id, cursor, videos, next);
                    }
                }
                self.rebuild_favorites();
                push_row_preview_images(&mut self.refresh_images, &self.fav_rows.rows);
            }
            Msg::History(answer) => {
                if let Some(a) = answer {
                    let _ = a.save(&self.data_dir);
                    self.hist_answer = a;
                }
                self.rebuild_favorites();
                self.rebuild_history();
                push_row_preview_images(&mut self.refresh_images, &self.fav_rows.rows);
                push_row_preview_images(&mut self.refresh_images, &self.hist_rows.rows);
            }
            Msg::Watched(channel, video) => {
                let what = video.as_ref().map(|v| format!("video {}", v.id)).unwrap_or_else(|| "live".into());
                let ok = self.history.note_watched(channel.clone(), video.as_ref(), crate::chat::now_ms());
                crate::log(&format!("history: noted {} ({what}): {ok}", channel.login));
                if ok {
                    let _ = self.history.save(&self.data_dir);
                    self.hist_asked = None;
                    self.rebuild_favorites();
                    self.rebuild_history();
                    push_row_preview_images(&mut self.refresh_images, &self.fav_rows.rows);
                    push_row_preview_images(&mut self.refresh_images, &self.hist_rows.rows);
                }
            }
            Msg::Category(..) | Msg::Search(..) | Msg::Suggest(..) | Msg::Channel(..) | Msg::ChannelRows(..) => {}
            Msg::ListFailed(key, refused) => self.list_failed(key, refused),
            Msg::Error(e) => {
                crate::log(&format!("catalog: {e}"));
                self.error = Some(e);
                self.loading = false;
                self.searching = false;
                self.home_keep = false;
            }
        }
    }

    fn show_prompt(&mut self, title: &str, line: &str, buttons: Vec<(String, Act)>) {
        let lines = if line.is_empty() { Vec::new() } else { vec![(line.to_string(), false)] };
        self.enter_prompt(Prompt { title: title.into(), lines, buttons, focus: 0, no_art: false });
    }

    fn enter_prompt(&mut self, prompt: Prompt) {
        self.close_chat_input();
        self.prompt = prompt;
        self.screen = Screen::Ended;
    }

    /// The top menu as Settings leave it (bolli menu.ts: History's item with Watch History on its own page).
    fn menu_items(&self) -> Vec<&'static str> {
        MENU_ALL.iter().copied().filter(|m| *m != "History" || self.prefs.history_mode == HistoryMode::Page).collect()
    }

    fn menu_index(&self, name: &str) -> usize {
        self.menu_items().iter().position(|m| *m == name).unwrap_or(0)
    }

    fn act(&mut self, a: Act, player: &mut Player, catalog: &Catalog) {
        match a {
            Act::Profile => {
                let login = self.playing.take().map(|c| if c.login.is_empty() { c.id } else { c.login }).unwrap_or_default();
                player.stop();
                self.open_profile(&login, catalog);
            }
            Act::Home => {
                self.stop_or_preserve(player);
                self.screen = Screen::Home;
                self.menu = 0;
                self.playing = None;
            }
            Act::SaveSignIn => {
                self.screen = Screen::Home;
                self.save_sign_in();
            }
            Act::WatchLive => {
                if let Some(c) = self.playing.as_ref().filter(|c| c.kind == Kind::Video && !c.login.is_empty()) {
                    let card = Card { kind: Kind::Stream, id: c.login.clone(), login: c.login.clone(), title: c.title.clone(), ..Default::default() };
                    self.record_last_stream(&card);
                    self.play_live(&card.id, player, catalog);
                    self.playing = Some(card);
                    self.screen = Screen::Player;
                    self.start_overlay();
                }
            }
            Act::Again | Act::Reload => {
                if let Some(mut c) = self.playing.clone() {
                    self.record_last_stream(&c);
                    if c.kind == Kind::Stream {
                        self.play_live(&c.id, player, catalog);
                        self.screen = Screen::Player;
                        self.start_overlay();
                    } else {
                        if a == Act::Again {
                            c.position = None;
                            self.resume.retain(|e| e.id != c.id);
                        }
                        self.play_card(c, player, catalog);
                    }
                }
            }
            Act::Back => {
                self.stop_or_preserve(player);
                self.screen = self.back_to;
                self.playing = None;
            }
            Act::Unfollow => {
                catalog.ask(Ask::Follow(self.ch_login.clone(), false));
                self.screen = Screen::Channel;
            }
            Act::Cancel => self.screen = Screen::Channel,
            Act::ClearHistory => {
                self.history.clear();
                let _ = self.history.save(&self.data_dir);
                self.rebuild_favorites();
                self.rebuild_history();
                self.screen = Screen::Settings;
            }
            Act::ToSettings => self.screen = Screen::Settings,
            Act::Update => self.install_update(player),
            Act::Pass => {
                if let Gating::Shown(login) = std::mem::take(&mut self.gating) {
                    self.gate_ok.insert(login.to_lowercase());
                }
                player.hold = false;
                self.screen = Screen::Player;
                self.start_overlay();
            }
            Act::SignIn => {
                self.stop_or_preserve(player);
                self.playing = None;
                self.gating = Gating::Open;
                self.screen = Screen::SignIn;
                self.sign_code = None;
                self.sign_error = None;
                self.signin = Some(signin::SignIn::start());
            }
        }
    }

    /// Text from the TV's keyboard (into the chat line being written).
    pub fn text(&mut self, s: &str) {
        if let Some((text, _)) = self.compose.as_mut() {
            if text.chars().count() < 500 {
                text.push_str(s);
            }
        }
    }

    /// The preview pictures of the rows of the screen being shown: let go, so each is fetched again instead of
    /// keeping the picture it had when the screen was left (pictures are kept by URL and never refresh by
    /// themselves, so a stream that changed or ended would look as it did).
    fn forget_screen_previews(&self, img: &mut Images) {
        let mut urls = Vec::new();
        match self.screen {
            Screen::Home => push_row_preview_images(&mut urls, &self.home.rows),
            Screen::Following => push_row_preview_images(&mut urls, &self.following.rows),
            Screen::Search => push_row_preview_images(&mut urls, &self.results.rows),
            Screen::Channel => push_row_preview_images(&mut urls, &self.ch_rows.rows),
            Screen::Favorites => push_row_preview_images(&mut urls, &self.fav_rows.rows),
            Screen::History => push_row_preview_images(&mut urls, &self.hist_rows.rows),
            Screen::Category => push_preview_images(&mut urls, &self.cat_cards),
            Screen::Browse => push_preview_images(&mut urls, &self.browse),
            _ => {}
        }
        for url in &urls {
            img.forget(url);
        }
    }

    /// Settings › Theme: the Original liquid-glass look instead of the LG minimal one.
    pub(super) fn original_theme(&self) -> bool {
        self.prefs.ui_theme == UiTheme::Original
    }

    /// Settings › Theme: LG Minimal + — the minimal look without the chrome (no bar, tile or row
    /// backgrounds; logo mark only; the clock in place of the account panel).
    pub(super) fn lg_plus(&self) -> bool {
        self.prefs.ui_theme == UiTheme::LgPlus
    }

    /// Settings › Backgrounds: the ambient moving light runs on On and Enhanced alike, in any theme.
    pub(super) fn background_animation(&self) -> bool {
        self.prefs.backgrounds != Backgrounds::Off
    }

    /// Settings › Backgrounds: Enhanced brings the full backdrop picture and vignette in every theme.
    pub(super) fn enhanced_backgrounds(&self) -> bool {
        self.prefs.backgrounds == Backgrounds::Enhanced
    }

    /// Settings › Channel Points, resolved: an explicit choice sticks across themes; Theme default
    /// follows the theme (beside the viewers in LG Minimal +, a chip elsewhere).
    /// The player-profile overlay's Follow button shows while the followed state is known.
    pub(super) fn pp_follow_shown(&self) -> bool {
        self.account.is_some() && self.pl_follow.as_ref().is_some_and(|(l, _)| l.eq_ignore_ascii_case(&self.play_login()))
    }

    pub(super) fn points_beside_viewers(&self) -> bool {
        match self.prefs.points_pos {
            PointsPos::Chip => false,
            PointsPos::BesideViewers => true,
            PointsPos::ThemeDefault => self.lg_plus(),
        }
    }

    /// Settings › Text Backgrounds, resolved: an explicit choice sticks; Theme default has no
    /// tint in any theme (in LG Minimal + the hero and player text sit bare by default).
    pub(super) fn text_backgrounds_on(&self) -> bool {
        matches!(self.prefs.text_backgrounds, TextBackgrounds::On)
    }

    /// Settings › Minimal View, resolved: an explicit choice sticks; Theme default hides the hero
    /// section in LG Minimal + only.
    pub(super) fn minimal_view_on(&self) -> bool {
        match self.prefs.minimal_view {
            MinimalView::On => true,
            MinimalView::Off => false,
            MinimalView::ThemeDefault => self.lg_plus(),
        }
    }

    /// Minimal View's row shift: the hero section's height, so rows sit flush under the top bar
    /// instead of below the hidden hero.
    pub(super) fn hero_shift(&self) -> f32 {
        if self.minimal_view_on() { 348.0 } else { 0.0 }
    }

    pub(super) fn refresh_home(&mut self, catalog: &Catalog) {
        if self.loading {
            return;
        }
        self.loading = true;
        self.home_keep = true;
        catalog.ask(Ask::Home);
    }

    fn go(&mut self, i: usize, catalog: &Catalog) {
        let prev = self.menu;
        self.menu = i;
        self.in_menu = false;
        self.menu_refresh = false;
        self.home_keep = false;
        if self.background_animation() {
            self.orbs.push(if i >= prev { OrbPush::TabRight } else { OrbPush::TabLeft }, 0.85);
        }
        let menu = self.menu_items();
        if i == menu.len() {
            self.screen = Screen::Settings;
            self.set_focus = 0;
            return;
        }
        let Some(&item) = menu.get(i) else { return };
        match item {
            "Favorites" => {
                self.screen = Screen::Favorites;
                self.ask_favorites(catalog);
            }
            "History" => {
                self.screen = Screen::History;
                self.ask_history(catalog);
                self.rebuild_history();
            }
            "Home" => {
                self.screen = Screen::Home;
                self.loading = true;
                catalog.ask(Ask::Home);
            }
            "Following" => {
                if self.account.is_none() {
                    self.menu = prev;
                    self.toast(tr("Sign in to see the channels you follow"));
                    return;
                }
                self.screen = Screen::Following;
                self.refresh_following(catalog, true);
            }
            "Browse" => {
                self.screen = Screen::Browse;
                if self.browse.is_empty() {
                    self.loading = true;
                    catalog.ask(Ask::Browse);
                }
            }
            "Search" => {
                self.screen = Screen::Search;
                if self.sfocus == SearchFocus::List && self.list_items().is_empty() {
                    self.sfocus = SearchFocus::Keyboard;
                }
            }
            _ => {}
        }
    }

    fn hit(&self, x: f32, y: f32, w: f32, h: f32, what: Hit) {
        self.hits.borrow_mut().push((x, y, w, h, what));
    }

    /// Shows the player's overlay for five more seconds.
    pub fn show_overlay(&mut self) {
        self.overlay_until = Instant::now() + Duration::from_secs(5);
    }

    /// The start overlay for its configured linger (Settings › Start Overlay).
    fn show_start_overlay(&mut self) {
        self.overlay_until = Instant::now() + Duration::from_millis(self.prefs.overlay_start_ms as u64);
    }

    /// A player's start (bolli start-dim.ts): its overlay for the configured moment, or a clear
    /// picture with Start Dim off (or a linger of 0).
    pub(super) fn start_overlay(&mut self) {
        if self.prefs.start_dim && self.prefs.overlay_start_ms > 0 {
            self.show_start_overlay();
            // (and again from the first frame: loading must not use up the moment)
            self.dim_pending = true;
        } else {
            self.overlay_until = Instant::now();
        }
    }

    /// Leaving the player: keep the feed loaded (paused) for the preservation window so going
    /// straight back in resumes without reloading the stream; otherwise stop it for real.
    pub(super) fn stop_or_preserve(&mut self, player: &mut Player) {
        // Leaving the player on purpose: the next launch starts on the Start Page, not back
        // in this stream. (Reopening it within the preservation window records it again.)
        self.clear_last_stream();
        let secs = self.prefs.preserve_secs;
        let keep = secs > 0 && self.playing.as_ref().is_some_and(|c| matches!(c.kind, Kind::Stream | Kind::Video | Kind::Clip));
        if keep {
            let c = self.playing.as_ref().unwrap();
            player.pause();
            self.preserved = Some(Preserved { id: c.id.clone(), live: c.kind == Kind::Stream, until: Instant::now() + Duration::from_secs(secs as u64) });
        } else {
            player.stop();
        }
    }

    /// The left stream is still loaded (paused) for this card: take it back without a reload.
    /// Any other card clears the preservation (its play path replaces the player anyway).
    /// The startup ident (ui/trace.rs) is ready to fade: the first frame is up and the first list
    /// has been answered (or the start page needed no ask).
    pub fn ready_for_splash_fade(&self) -> bool {
        self.started && !self.loading
    }

    pub fn reduced_motion(&self) -> bool {
        self.prefs.reduced_motion
    }

    /// The startup ident frame: the traced TWITCH wordmark on black (complete and still when
    /// reduced motion is on), at the caller's fade alpha.
    pub fn draw_splash(&mut self, g: &mut Gfx, elapsed: Duration, alpha: f32) {
        if self.prefs.reduced_motion {
            let (_, fg) = crate::ui::trace::theme_colors(g);
            crate::ui::trace::draw_static_word(g, "TWITCH", W / 2.0, H / 2.0, W * 0.30, fg, alpha);
        } else {
            crate::ui::trace::draw_startup_word(g, W / 2.0, H / 2.0, W * 0.30, elapsed, alpha);
        }
    }

    fn take_preserved(&mut self, card: &Card) -> bool {
        let Some(p) = self.preserved.take() else { return false };
        p.live == (card.kind == Kind::Stream) && p.id == card.id && Instant::now() < p.until
    }

    pub(crate) fn toast(&mut self, s: &str) {
        self.toast = Some(Toast { text: s.to_string(), until: Instant::now() + Duration::from_secs(4) });
    }

    pub fn enter_background(&mut self, player: &mut Player) {
        self.clear_held_key();
        self.stalls.wd.reset_for_channel();
        if let Some(watch) = &self.watch {
            watch.playing.store(false, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(chat) = &self.chat {
            chat.set_position(player.position, false);
        }
        if self.playing.is_some() && player.phase == Phase::Playing {
            self.keep_position(player);
        }
        player.enter_background(self.prefs.background_keep_secs);
    }

    /// A live chat worker may still be receiving lines. Keep its bounded history up to date.
    pub fn drain_background_chat(&mut self) {
        if let Some(chat) = &mut self.chat {
            chat.tick();
        }
    }

    /// The clear colour: the player screen lets the video plane show through.
    pub fn clear(&self) -> Color {
        if self.screen == Screen::Player {
            rgba(0, 0, 0, 0)
        } else {
            BG
        }
    }

    pub fn draw(&mut self, g: &mut Gfx, t: &mut Text, img: &mut Images, player: &Player) {
        self.hits.borrow_mut().clear();
        self.ov_drawn.set(false);
        // Back at a screen (from the player or a channel, or by the menu): its rows' preview pictures are
        // fetched again, and so are those of a list that was just answered while this screen stayed up.
        if self.screen != self.drawn_screen {
            self.drawn_screen = self.screen;
            self.forget_screen_previews(img);
        }
        for url in self.refresh_images.drain(..) {
            img.forget(&url);
        }
        if matches!(self.screen, Screen::Category | Screen::Channel | Screen::SignIn) {
            self.hit(56.0, 34.0, 180.0, 60.0, Hit::Back);
        }
        g.original_theme = self.original_theme();
        let acc = self.accent.cur;
        g.theme_acc = acc.acc;
        g.theme_acc2 = acc.acc2;
        g.theme_fg = acc.fg;
        g.glass_tex = self.glass_bg.tex_id();
        g.now_s = self.time_s;
        self.sync_theme(g, img);
        match self.screen {
            Screen::Home => self.draw_home(g, t, img),
            Screen::Browse => self.draw_browse(g, t, img),
            Screen::Search => self.draw_search(g, t, img),
            Screen::Category => self.draw_category(g, t, img),
            Screen::Player => self.draw_player(g, t, img, player),
            Screen::Ended => self.draw_ended(g, t, img),
            Screen::Channel => self.draw_channel(g, t, img, self.preview_moving(player)),
            Screen::Following => self.draw_following(g, t, img),
            Screen::Favorites => self.draw_favorites(g, t, img),
            Screen::Options => self.draw_options(g, t),
            Screen::PlayerProfile => self.draw_player_profile(g, t, img),
            Screen::Qr => self.draw_qr_page(g, t),
            Screen::NotInterested => self.draw_not_interested(g, t),
            Screen::News => self.draw_news(g, t),
            Screen::History => self.draw_history(g, t, img),
            Screen::Settings => self.draw_settings(g, t),
            Screen::ChatSettings => {
                let acc = self.accent.cur.acc;
                if let Some(cs) = self.chatset.as_mut() {
                    cs.draw(g, t, img, &self.prefs, acc);
                }
            }
            Screen::SignIn => self.draw_signin(g, t),
            Screen::Profile => self.draw_profile(g, t),
        }
        self.draw_hold(g, t);
        if let Some(to) = &self.toast {
            if Instant::now() < to.until {
                let right = if self.chat.is_some() && self.screen == Screen::Player { self.video_rect().x + self.video_rect().w } else { W };
                // A long notice (Twitch's muted-audio one) goes on two lines rather than losing its end.
                let max_w = (right - 112.0 - 64.0).min(1200.0);
                let lines = if t.measure(&to.text, 25, Weight::Bold) > max_w { t.wrap(&to.text, 25, Weight::Bold, max_w.min(980.0), 2) } else { vec![to.text.clone()] };
                let w = lines.iter().map(|l| t.measure(l, 25, Weight::Bold)).fold(0.0, f32::max) + 64.0;
                let th = 58.0 + 34.0 * (lines.len() as f32 - 1.0);
                let (tx, ty) = (right - w - 56.0, 114.0);
                theme::panel_overlay(g, tx, ty, w, th, theme::RADIUS);
                for (i, l) in lines.iter().enumerate() {
                    t.draw(g, l, tx + 32.0, ty + 14.0 + 34.0 * i as f32, 25, Weight::Bold, TEXT);
                }
            }
        }
    }
}

/// A key's box on Search's keyboard (Space 6 units, Clear and Search 2).
fn key_rect(r: usize, c: usize) -> (f32, f32, f32, f32) {
    let units = |label: &str| match label {
        "Space" => 6.0,
        "Clear" | "Search" => 2.0,
        _ => 1.0,
    };
    let line = KB_LINES[r];
    let x0: f32 = line[..c].iter().map(|l| units(l) * (KEY_W + KEY_GAP)).sum();
    let w = units(line[c]) * (KEY_W + KEY_GAP) - KEY_GAP;
    (KB_X + x0, KB_Y + r as f32 * (KEY_H + KEY_GAP), w, KEY_H)
}

fn ease(x: f32) -> f32 {
    1.0 - (1.0 - x).powi(3)
}

/// Local 24-hour clock `HH:MM` (reads TV timezone via glibc `localtime_r` on webOS).
fn local_clock() -> String {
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
            fn time(t: *mut isize) -> isize;
            fn localtime_r(t: *const isize, out: *mut Tm) -> *mut Tm;
        }
        unsafe {
            let now = time(std::ptr::null_mut());
            let mut tm = std::mem::zeroed::<Tm>();
            if !localtime_r(&now, &mut tm).is_null() {
                return format!("{:02}:{:02}", tm.tm_hour, tm.tm_min);
            }
        }
    }
    let s = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{:02}:{:02}", (s / 3600) % 24, (s / 60) % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(image: &str) -> Card {
        Card { image: image.to_string(), ..Default::default() }
    }

    /// Every row's cards contribute their preview picture (empty ones skipped), in row order.
    #[test]
    fn row_preview_images_cover_every_row_and_skip_empty() {
        let rows = vec![
            Row { title: "Live".into(), cards: vec![card("a.jpg"), card("")] },
            Row { title: "Later".into(), cards: vec![card("b.jpg"), card("a.jpg")] },
        ];
        let mut urls = Vec::new();
        push_row_preview_images(&mut urls, &rows);
        assert_eq!(urls, ["a.jpg", "b.jpg", "a.jpg"]);
        let mut urls = Vec::new();
        push_preview_images(&mut urls, &rows[0].cards);
        assert_eq!(urls, ["a.jpg"]);
    }
}
