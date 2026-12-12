//! User preferences persisted in `data/prefs.json`, matching bolli-twitch's Settings defaults
//! (`views/account/settings.ts`, `chat/prefs.ts`, `views/player/chat-choice.ts`, and related
//! modules). Pure: no platform code, so it is tested on the PC.

use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// File name inside the app's `data/` directory (`data/prefs.json`).
pub const FILE_NAME: &str = "prefs.json";

/// UI language preference (default: follow the TV's system locale).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    System,
    English,
    Spanish,
}

impl Default for Language {
    fn default() -> Self {
        Self::System
    }
}

impl Language {
    pub const ALL: &'static [Self] = &[Self::System, Self::English, Self::Spanish];

    pub fn step(self, delta: isize) -> Self {
        cycle(Self::ALL, self, delta)
    }

    pub fn resolve(self, system: crate::i18n::Lang) -> crate::i18n::Lang {
        match self {
            Self::System => system,
            Self::English => crate::i18n::Lang::En,
            Self::Spanish => crate::i18n::Lang::EsEs,
        }
    }
}

/// The app's look (Settings › Theme): the flat LG webOS minimalism, LG Minimal + (the same without
/// the chrome: no bar/tile/row backgrounds, logo mark only, the clock in place of the account
/// panel), or the original liquid-glass theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum UiTheme {
    #[default]
    Lg,
    LgPlus,
    Original,
}

impl UiTheme {
    pub const ALL: &'static [Self] = &[Self::Lg, Self::LgPlus, Self::Original];

    pub fn step(self, delta: isize) -> Self {
        cycle(Self::ALL, self, delta)
    }
}

/// What sits behind the screens (Settings › Backgrounds), in any theme: nothing (flat), the ambient
/// moving light alone (On), or the full backdrop picture with vignette and moving light as authored
/// by the selected theme (Enhanced).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Backgrounds {
    #[default]
    Off,
    On,
    Enhanced,
}

impl Backgrounds {
    pub const ALL: &'static [Self] = &[Self::Off, Self::On, Self::Enhanced];

    pub fn step(self, delta: isize) -> Self {
        cycle(Self::ALL, self, delta)
    }
}

/// Where the channel-points balance shows in the player (Settings › Channel Points): as a chip of
/// its own, beside the viewer count, or whichever the selected theme defaults to (a chip, except in
/// LG Minimal + where it sits beside the viewers) until the viewer picks one explicitly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PointsPos {
    #[default]
    ThemeDefault,
    Chip,
    BesideViewers,
}

impl PointsPos {
    pub const ALL: &'static [Self] = &[Self::ThemeDefault, Self::Chip, Self::BesideViewers];

    pub fn step(self, delta: isize) -> Self {
        cycle(Self::ALL, self, delta)
    }
}

/// A soft dark tint behind title text (Settings › Text Backgrounds): on, off, or following the
/// theme (on in LG Minimal +, off elsewhere) until changed explicitly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TextBackgrounds {
    #[default]
    ThemeDefault,
    On,
    Off,
}

impl TextBackgrounds {
    pub const ALL: &'static [Self] = &[Self::ThemeDefault, Self::On, Self::Off];

    pub fn step(self, delta: isize) -> Self {
        cycle(Self::ALL, self, delta)
    }
}

/// What the traced loading wordmark spells while a stream loads
/// (Settings › Loading Word): the channel's name (default) or the fixed
/// LOADING word. When no channel login is known, LOADING is traced either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum LoadingWord {
    #[default]
    Channel,
    Loading,
}

impl LoadingWord {
    pub const ALL: &'static [Self] = &[Self::Channel, Self::Loading];

    pub fn step(self, delta: isize) -> Self {
        cycle(Self::ALL, self, delta)
    }
}

/// Hiding the hero section at the top of the list screens (Settings › Minimal View): on, off, or
/// following the theme (on in LG Minimal +) until changed explicitly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum MinimalView {
    #[default]
    ThemeDefault,
    On,
    Off,
}

impl MinimalView {
    pub const ALL: &'static [Self] = &[Self::ThemeDefault, Self::On, Self::Off];

    pub fn step(self, delta: isize) -> Self {
        cycle(Self::ALL, self, delta)
    }
}

/// Screen opened on app startup (`views/start-page.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StartPage {
    Home,
    History,
    Favorites,
    Following,
    Browse,
    Search,
}

impl Default for StartPage {
    fn default() -> Self {
        Self::Home
    }
}

impl StartPage {
    pub const ALL: &'static [Self] = &[
        Self::Home,
        Self::History,
        Self::Favorites,
        Self::Following,
        Self::Browse,
        Self::Search,
    ];

    pub fn step(self, delta: isize) -> Self {
        cycle(Self::ALL, self, delta)
    }
}

/// Where local watch history is displayed (`api/history.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HistoryMode {
    Favorites,
    Page,
    Off,
}

impl Default for HistoryMode {
    fn default() -> Self {
        Self::Favorites
    }
}

impl HistoryMode {
    pub const ALL: &'static [Self] = &[Self::Favorites, Self::Page, Self::Off];

    pub fn step(self, delta: isize) -> Self {
        cycle(Self::ALL, self, delta)
    }
}

/// Remembered starting stream quality (`player/session.ts` `QUALITY_KEY`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualityPref {
    pub height: u32,
    pub fps: u32,
}

impl QualityPref {
    /// Height sentinel for remembered "Auto (max)": always the best quality the stream offers, ignoring
    /// the run's stall ceiling. (`u32::MAX` needs no schema change and survives `sanitize`, which only
    /// clears a height of 0.)
    pub const AUTO_MAX_HEIGHT: u32 = u32::MAX;

    /// The remembered choice "Auto (max)".
    pub fn auto_max() -> Self {
        Self { height: Self::AUTO_MAX_HEIGHT, fps: 0 }
    }

    pub fn is_auto_max(self) -> bool {
        self.height == Self::AUTO_MAX_HEIGHT
    }
}

/// Chat placement when shown beside the video (`chat/prefs.ts` `chatSide`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatSide {
    Right,
    Left,
    Bottom,
    Top,
}

impl Default for ChatSide {
    fn default() -> Self {
        Self::Right
    }
}

impl ChatSide {
    pub const ALL: &'static [Self] = &[Self::Right, Self::Left, Self::Bottom, Self::Top];

    pub fn step(self, delta: isize) -> Self {
        cycle(Self::ALL, self, delta)
    }
}

/// Chat placement when overlaid on top of the video (`chat/prefs.ts` `chatPosition`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatPosition {
    Right,
    Left,
    Bottom,
    Custom,
}

impl Default for ChatPosition {
    fn default() -> Self {
        Self::Right
    }
}

impl ChatPosition {
    pub const ALL: &'static [Self] = &[Self::Right, Self::Left, Self::Bottom, Self::Custom];

    pub fn step(self, delta: isize) -> Self {
        cycle(Self::ALL, self, delta)
    }
}

/// Height of a side-overlaid chat panel (`chat/prefs.ts` `chatHeight`; default `Tall`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatHeight {
    Tall,
    Full,
    Half,
}

impl Default for ChatHeight {
    fn default() -> Self {
        Self::Tall
    }
}

impl ChatHeight {
    pub const ALL: &'static [Self] = &[Self::Full, Self::Tall, Self::Half];

    pub fn step(self, delta: isize) -> Self {
        cycle(Self::ALL, self, delta)
    }
}

/// Layout style of a horizontal bottom/top chat strip (`chat/prefs.ts` `chatBottom`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatStripStyle {
    Ticker,
    Band,
    One,
}

impl Default for ChatStripStyle {
    fn default() -> Self {
        Self::Ticker
    }
}

impl ChatStripStyle {
    pub const ALL: &'static [Self] = &[Self::Ticker, Self::Band, Self::One];

    pub fn step(self, delta: isize) -> Self {
        cycle(Self::ALL, self, delta)
    }
}

/// How the video fits beside a horizontal chat strip (`chat/prefs.ts` `chatPicture`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatPicture {
    Fit,
    Fill,
}

impl Default for ChatPicture {
    fn default() -> Self {
        Self::Fit
    }
}

impl ChatPicture {
    pub const ALL: &'static [Self] = &[Self::Fit, Self::Fill];

    pub fn step(self, delta: isize) -> Self {
        cycle(Self::ALL, self, delta)
    }
}

/// Custom user-positioned chat box in UI layout coordinates (`chat-choice.ts` `chatBox`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatBox {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

/// Chat text/emote scale (`chat/prefs.ts` `chatSize`; default `Medium`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatSize {
    Tiny,
    Small,
    Medium,
    Large,
}

impl Default for ChatSize {
    fn default() -> Self {
        Self::Medium
    }
}

impl ChatSize {
    pub const ALL: &'static [Self] = &[Self::Tiny, Self::Small, Self::Medium, Self::Large];

    pub fn scale(self) -> f32 {
        match self {
            Self::Tiny => 0.70,
            Self::Small => 0.85,
            Self::Medium => 1.00,
            Self::Large => 1.20,
        }
    }

    pub fn step(self, delta: isize) -> Self {
        cycle(Self::ALL, self, delta)
    }
}

/// Background style when chat is overlaid over the video (`chat/prefs.ts` `chatBackground`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatBackground {
    Panel,
    Bubbles,
    None,
}

impl Default for ChatBackground {
    fn default() -> Self {
        Self::Panel
    }
}

impl ChatBackground {
    pub const ALL: &'static [Self] = &[Self::Panel, Self::Bubbles, Self::None];

    pub fn step(self, delta: isize) -> Self {
        cycle(Self::ALL, self, delta)
    }
}

/// Master emote display mode (`chat/prefs.ts` `chatEmotes`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatEmotesMode {
    Pictures,
    Text,
    Hidden,
    Kinds,
}

impl Default for ChatEmotesMode {
    fn default() -> Self {
        Self::Pictures
    }
}

impl ChatEmotesMode {
    pub const ALL: &'static [Self] = &[Self::Pictures, Self::Text, Self::Hidden, Self::Kinds];

    pub fn step(self, delta: isize) -> Self {
        cycle(Self::ALL, self, delta)
    }
}

/// Per-category emote rendering mode when `chat_emotes == ChatEmotesMode::Kinds`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EmoteDisplay {
    Pictures,
    Text,
    Hidden,
}

impl Default for EmoteDisplay {
    fn default() -> Self {
        Self::Pictures
    }
}

impl EmoteDisplay {
    pub const ALL: &'static [Self] = &[Self::Pictures, Self::Text, Self::Hidden];

    pub fn step(self, delta: isize) -> Self {
        cycle(Self::ALL, self, delta)
    }
}

/// Allowed `chat_fade_secs` values (`chat/prefs.ts` `chatFade`: `0` = stay).
pub const CHAT_FADE_VALUES: &[u16] = &[0, 15, 30, 60];

/// Settings' Accent Color (Stremio Origin `ACCENT_OPTS`): the stored key and its name. The first follows the
/// artwork in focus; the rest are Stremio Origin's fixed colours, in its order (round the wheel, then graphite).
pub const ACCENTS: &[(&str, &str)] = &[
    ("dynamic", "From the artwork"),
    ("purple", "Purple"),
    ("violet", "Violet"),
    ("fuchsia", "Fuchsia"),
    ("pink", "Pink"),
    ("rose", "Rose"),
    ("red", "Red"),
    ("orange", "Orange"),
    ("amber", "Amber"),
    ("gold", "Gold"),
    ("lime", "Lime"),
    ("green", "Green"),
    ("emerald", "Emerald"),
    ("teal", "Teal"),
    ("cyan", "Cyan"),
    ("sky", "Sky"),
    ("blue", "Blue"),
    ("indigo", "Indigo"),
    ("graphite", "Graphite"),
];

/// How long the overlay stays when a video starts (`Start Dim`'s moment), in milliseconds:
/// 0 shows nothing on entry. Interactive shows (any key) keep the usual 5 seconds.
pub const OVERLAY_START_MS: &[u32] = &[0, 100, 200, 300, 500, 1000, 2000, 3000, 5000];

/// How long a left stream stays loaded after backing out of the player, in seconds:
/// going straight back in then resumes it without reloading (no fresh ad break).
pub const PRESERVE_SECS: &[u32] = &[0, 15, 30, 60];

/// How long a playing stream stays connected after Octane goes to the background, in seconds
/// (Settings › Background Keep): within it the picture (and a live stream's proxy session) keeps
/// running behind the other app; past it the connection is dropped in the background. `0` stops
/// at once, as Octane always did.
pub const BACKGROUND_KEEP_SECS: &[u32] = &[0, 30, 60, 120, 300];

/// Default background keep-alive (see [`BACKGROUND_KEEP_SECS`]).
pub const DEFAULT_BACKGROUND_KEEP_SECS: u32 = 120;

/// All persisted user preferences for `octane-twitch` (`data/prefs.json`), with bolli-twitch's
/// exact default values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    // ---- General ----
    pub start_page: StartPage,
    pub history_mode: HistoryMode,
    /// A key of [`ACCENTS`]: `"dynamic"` or one fixed colour.
    pub accent: String,
    pub language: Language,
    /// The app's look (default: the LG minimal theme).
    pub ui_theme: UiTheme,
    /// What sits behind the screens (Settings › Backgrounds), in any theme.
    pub backgrounds: Backgrounds,

    // ---- Playback ----
    /// Remembered starting quality (`None` = Auto; a height of [`QualityPref::AUTO_MAX_HEIGHT`] = Auto (max)).
    pub remembered_quality: Option<QualityPref>,
    /// Show a brief toast when a commercial break is skipped (bolli default: `true`).
    pub ads_notice: bool,
    /// Show mature-content warning before playing mature channels (bolli default: `false`, i.e. `skipGate = true`).
    pub mature_warning: bool,
    /// A player opens with its overlay over a dimmed picture for a moment (bolli start-dim.ts, default `true`).
    pub start_dim: bool,
    /// On a channel's page, its preview stays in view beside the shrunk header while focus is in the rows (bolli
    /// keep-preview.ts, default `false`).
    pub keep_preview: bool,
    /// On Favorites' Latest Broadcasts, a past broadcast plays in its tile once focus rests on it (bolli
    /// favorites/grid-preview.ts, default `false`).
    pub favorite_previews: bool,

    // ---- Chat ----
    /// Open player with chat visible (bolli default: `true`, i.e. `chatHidden = false`).
    pub chat_shown: bool,
    /// Overlay chat on top of the video instead of beside it (bolli default: `false`).
    pub chat_over: bool,
    pub chat_side: ChatSide,
    pub chat_position: ChatPosition,
    pub chat_height: ChatHeight,
    pub chat_bottom: ChatStripStyle,
    pub chat_picture: ChatPicture,
    pub chat_box: Option<ChatBox>,
    pub chat_size: ChatSize,
    pub chat_background: ChatBackground,
    pub chat_times: bool,
    pub chat_avatars: bool,
    /// Seconds before old chat messages fade out (`0`, `15`, `30`, or `60`; `0` = stay).
    pub chat_fade_secs: u16,
    pub chat_emotes: ChatEmotesMode,
    pub chat_emotes_twitch: EmoteDisplay,
    pub chat_emotes_channel: EmoteDisplay,
    pub chat_emotes_other: EmoteDisplay,
    pub chat_emotes_word: EmoteDisplay,
    /// Show gift sub and raid notices in chat (bolli default: `true`).
    pub extra_notices: bool,
    /// Auto-claim channel points bonus while watching signed in (bolli default: `true`).
    pub claim_points_bonus: bool,
    /// Where the channel-points balance shows (default: following the theme).
    pub points_pos: PointsPos,
    /// A soft dark tint behind title text (default: following the theme).
    pub text_backgrounds: TextBackgrounds,
    /// Hide the hero section at the top of the list screens (default: following the theme).
    pub minimal_view: MinimalView,
    /// How long the overlay stays when a video starts, in ms (default 5000 = 5 s, as before).
    pub overlay_start_ms: u32,
    /// How long a left stream stays loaded after backing out, in seconds (0 = stop at once).
    pub preserve_secs: u32,
    /// How long a playing stream stays connected while Octane is backgrounded, in seconds
    /// (Settings › Background Keep; 0 = stop at once). Past it, the stream stops in the
    /// background; coming back reloads the stream at once.
    pub background_keep_secs: u32,
    /// Return to the previous stream on startup (Settings › Resume Last Stream): when Octane
    /// opens again, the stream that was playing when it last closed plays again — including
    /// after an unexpected close.
    pub resume_last_stream: bool,
    /// Reduced motion: the loading wordmark is drawn complete and still, without tracing.
    pub reduced_motion: bool,
    /// What the traced loading wordmark spells (Settings › Loading Word;
    /// default: the channel name, falling back to LOADING).
    pub loading_word: LoadingWord,
    /// When a live stream ends, follow its outgoing raid or switch to the next live followed channel
    /// automatically (Settings › Auto-Next on Stream End; default: `true`).
    pub auto_next_on_end: bool,
    /// Experimental: use the Magic Remote's Channel Up/Down buttons while watching to cycle through
    /// live followed channels in Home order (Settings › Channel Switcher (Experimental); default: `false`).
    pub channel_switcher: bool,

    // ---- Favorites ----
    pub favorites_live_row: bool,
    pub favorites_all_row: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            start_page: StartPage::Home,
            history_mode: HistoryMode::Favorites,
            accent: "dynamic".into(),
            language: Language::System,
            ui_theme: UiTheme::Lg,
            backgrounds: Backgrounds::Off,

            remembered_quality: None,
            ads_notice: true,
            mature_warning: false,
            start_dim: true,
            keep_preview: false,
            favorite_previews: false,

            chat_shown: true,
            chat_over: false,
            chat_side: ChatSide::Right,
            chat_position: ChatPosition::Right,
            chat_height: ChatHeight::Tall,
            chat_bottom: ChatStripStyle::Ticker,
            chat_picture: ChatPicture::Fit,
            chat_box: None,
            chat_size: ChatSize::Medium,
            chat_background: ChatBackground::Panel,
            chat_times: false,
            chat_avatars: false,
            chat_fade_secs: 0,
            chat_emotes: ChatEmotesMode::Pictures,
            chat_emotes_twitch: EmoteDisplay::Pictures,
            chat_emotes_channel: EmoteDisplay::Pictures,
            chat_emotes_other: EmoteDisplay::Pictures,
            chat_emotes_word: EmoteDisplay::Pictures,
            extra_notices: true,
            // bolli's default is on; here it waits for the viewer to switch it on (it acts on their account).
            claim_points_bonus: false,
            points_pos: PointsPos::ThemeDefault,
            text_backgrounds: TextBackgrounds::ThemeDefault,
            minimal_view: MinimalView::ThemeDefault,
            overlay_start_ms: 5000,
            preserve_secs: 30,
            background_keep_secs: DEFAULT_BACKGROUND_KEEP_SECS,
            resume_last_stream: true,
            reduced_motion: false,
            loading_word: LoadingWord::Channel,
            auto_next_on_end: true,
            channel_switcher: false,

            favorites_live_row: true,
            favorites_all_row: true,
        }
    }
}

impl Prefs {
    /// Returns `<dir>/prefs.json`.
    pub fn path(dir: &Path) -> PathBuf {
        dir.join(FILE_NAME)
    }

    /// Loads preferences from `<dir>/prefs.json`, falling back to [`Prefs::default`] if the file
    /// does not exist or cannot be parsed. Unknown or invalid individual fields fall back to their
    /// defaults without discarding the rest of the file; invalid `chat_fade_secs` snaps to `0`.
    pub fn load(dir: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(Self::path(dir)) else {
            return Self::default();
        };
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return Self::default();
        };
        // A prefs file from the On/Off Background Animation toggle (a boolean under the old key) maps
        // onto Backgrounds when the new key is absent.
        let legacy_animation = val.get("background_animation").and_then(|v| v.as_bool());
        let has_backgrounds = val.get("backgrounds").is_some();
        let mut prefs = if let Ok(p) = serde_json::from_value::<Self>(val.clone()) {
            p
        } else if let Some(map) = val.as_object() {
            let mut p = Self::default();
            macro_rules! field {
                ($name:ident) => {
                    if let Some(v) = map.get(stringify!($name)) {
                        if let Ok(parsed) = serde_json::from_value(v.clone()) {
                            p.$name = parsed;
                        }
                    }
                };
            }
            field!(start_page);
            field!(history_mode);
            field!(accent);
            field!(language);
            field!(ui_theme);
            field!(backgrounds);
            field!(remembered_quality);
            field!(ads_notice);
            field!(mature_warning);
            field!(start_dim);
            field!(keep_preview);
            field!(favorite_previews);
            field!(chat_shown);
            field!(chat_over);
            field!(chat_side);
            field!(chat_position);
            field!(chat_height);
            field!(chat_bottom);
            field!(chat_picture);
            field!(chat_box);
            field!(chat_size);
            field!(chat_background);
            field!(chat_times);
            field!(chat_avatars);
            field!(chat_fade_secs);
            field!(chat_emotes);
            field!(chat_emotes_twitch);
            field!(chat_emotes_channel);
            field!(chat_emotes_other);
            field!(chat_emotes_word);
            field!(extra_notices);
            field!(claim_points_bonus);
            field!(points_pos);
            field!(text_backgrounds);
            field!(minimal_view);
            field!(overlay_start_ms);
            field!(preserve_secs);
            field!(background_keep_secs);
            field!(resume_last_stream);
            field!(reduced_motion);
            field!(loading_word);
            field!(auto_next_on_end);
            field!(channel_switcher);
            field!(favorites_live_row);
            field!(favorites_all_row);
            p
        } else {
            Self::default()
        };
        if !has_backgrounds {
            if let Some(on) = legacy_animation {
                prefs.backgrounds = if on { Backgrounds::On } else { Backgrounds::Off };
            }
        }
        prefs.sanitize();
        prefs
    }

    /// Saves preferences as pretty JSON to `<dir>/prefs.json`, creating `dir` if needed.
    /// Writes via a temporary file and renames so a crash never leaves a truncated file.
    pub fn save(&self, dir: &Path) -> io::Result<()> {
        let mut clean = self.clone();
        clean.sanitize();
        crate::favorites::atomic_write_json(dir, FILE_NAME, &clean)
    }

    /// Index of [`Prefs::accent`] in [`ACCENTS`] (0, dynamic, for an unknown key).
    pub fn accent_index(&self) -> usize {
        ACCENTS.iter().position(|(k, _)| *k == self.accent).unwrap_or(0)
    }

    /// Moves Accent Color one choice back or on, round the list.
    pub fn step_accent(&mut self, delta: isize) {
        let n = ACCENTS.len() as isize;
        let i = (self.accent_index() as isize + delta).rem_euclid(n);
        self.accent = ACCENTS[i as usize].0.into();
    }

    fn sanitize(&mut self) {
        let i = self.accent_index();
        if ACCENTS[i].0 != self.accent {
            self.accent = ACCENTS[0].0.into();
        }
        if !CHAT_FADE_VALUES.contains(&self.chat_fade_secs) {
            self.chat_fade_secs = 0;
        }
        if let Some(q) = self.remembered_quality {
            if q.height == 0 {
                self.remembered_quality = None;
            }
        }
        if !OVERLAY_START_MS.contains(&self.overlay_start_ms) {
            self.overlay_start_ms = 5000;
        }
        if !PRESERVE_SECS.contains(&self.preserve_secs) {
            self.preserve_secs = 30;
        }
        if !BACKGROUND_KEEP_SECS.contains(&self.background_keep_secs) {
            self.background_keep_secs = DEFAULT_BACKGROUND_KEEP_SECS;
        }
        if let Some(b) = self.chat_box {
            if b.width < 200 || b.height < 100 {
                self.chat_box = None;
            }
        }
    }
}

fn cycle<T: Copy + PartialEq>(all: &[T], current: T, delta: isize) -> T {
    let idx = all.iter().position(|&v| v == current).unwrap_or(0) as isize;
    let n = all.len() as isize;
    let next = ((idx + delta) % n + n) % n;
    all[next as usize]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("ot_prefs_test_{}_{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&p);
        p
    }

    #[test]
    fn defaults_match_bolli() {
        let p = Prefs::default();
        assert_eq!(p.start_page, StartPage::Home);
        assert_eq!(p.history_mode, HistoryMode::Favorites);
        assert_eq!(p.remembered_quality, None);
        assert!(p.ads_notice);
        assert!(!p.mature_warning);
        assert!(p.start_dim);
        assert!(!p.keep_preview);
        assert!(!p.favorite_previews);
        assert!(p.chat_shown);
        assert!(!p.chat_over);
        assert_eq!(p.chat_side, ChatSide::Right);
        assert_eq!(p.chat_position, ChatPosition::Right);
        assert_eq!(p.chat_height, ChatHeight::Tall);
        assert_eq!(p.chat_bottom, ChatStripStyle::Ticker);
        assert_eq!(p.chat_picture, ChatPicture::Fit);
        assert_eq!(p.chat_box, None);
        assert_eq!(p.chat_size, ChatSize::Medium);
        assert_eq!(p.chat_background, ChatBackground::Panel);
        assert!(!p.chat_times);
        assert!(!p.chat_avatars);
        assert_eq!(p.chat_fade_secs, 0);
        assert_eq!(p.chat_emotes, ChatEmotesMode::Pictures);
        assert_eq!(p.chat_emotes_twitch, EmoteDisplay::Pictures);
        assert_eq!(p.chat_emotes_channel, EmoteDisplay::Pictures);
        assert_eq!(p.chat_emotes_other, EmoteDisplay::Pictures);
        assert_eq!(p.chat_emotes_word, EmoteDisplay::Pictures);
        assert!(p.extra_notices);
        assert!(!p.claim_points_bonus);
        assert!(p.favorites_live_row);
        assert!(p.favorites_all_row);
        assert_eq!(p.accent, "dynamic");
        assert_eq!(p.language, Language::System);
    }

    #[test]
    fn accent_steps_round_and_unknown_falls_back() {
        let mut p = Prefs::default();
        p.step_accent(-1);
        assert_eq!(p.accent, "graphite");
        p.step_accent(1);
        assert_eq!(p.accent, "dynamic");
        p.step_accent(2);
        assert_eq!(p.accent, "violet");

        let dir = temp_dir("accent");
        fs::create_dir_all(&dir).unwrap();
        fs::write(Prefs::path(&dir), r#"{"accent":"neon"}"#).unwrap();
        assert_eq!(Prefs::load(&dir).accent, "dynamic");
        fs::write(Prefs::path(&dir), r#"{"accent":"teal"}"#).unwrap();
        assert_eq!(Prefs::load(&dir).accent, "teal");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_missing_and_corrupt_returns_defaults() {
        let dir = temp_dir("missing");
        assert_eq!(Prefs::load(&dir), Prefs::default());

        fs::create_dir_all(&dir).unwrap();
        fs::write(Prefs::path(&dir), "{ not valid json").unwrap();
        assert_eq!(Prefs::load(&dir), Prefs::default());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_and_load_roundtrip_and_partial_json_fallback() {
        let dir = temp_dir("roundtrip");
        let mut p = Prefs::default();
        p.start_page = StartPage::Following;
        p.remembered_quality = Some(QualityPref { height: 1080, fps: 60 });
        p.chat_over = true;
        p.chat_position = ChatPosition::Custom;
        p.chat_box = Some(ChatBox { left: 100, top: 80, width: 360, height: 500 });
        p.chat_fade_secs = 30;
        p.chat_emotes = ChatEmotesMode::Kinds;
        p.chat_emotes_word = EmoteDisplay::Text;
        p.claim_points_bonus = false;
        p.language = Language::Spanish;

        p.save(&dir).unwrap();
        assert!(Prefs::path(&dir).exists());
        assert_eq!(Prefs::load(&dir), p);

        // Overwriting existing file works cleanly too.
        p.ads_notice = false;
        p.save(&dir).unwrap();
        assert_eq!(Prefs::load(&dir).ads_notice, false);

        // Partial JSON fills missing fields with bolli defaults and sanitizes bad fade/box values.
        fs::write(
            Prefs::path(&dir),
            r#"{"start_page":"browse","language":"klingon","chat_fade_secs":99,"chat_box":{"left":0,"top":0,"width":50,"height":50}}"#,
        )
        .unwrap();
        let loaded = Prefs::load(&dir);
        assert_eq!(loaded.start_page, StartPage::Browse);
        assert_eq!(loaded.language, Language::System);
        assert_eq!(loaded.chat_fade_secs, 0);
        assert_eq!(loaded.chat_box, None);
        assert!(loaded.ads_notice);
        assert!(!loaded.claim_points_bonus);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn enum_step_cycles_both_directions() {
        assert_eq!(StartPage::Home.step(1), StartPage::History);
        assert_eq!(StartPage::Home.step(-1), StartPage::Search);
        assert_eq!(ChatSize::Medium.scale(), 1.0);
    }

    #[test]
    fn unknown_enum_variant_preserves_other_fields() {
        let dir = temp_dir("resilient");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            Prefs::path(&dir),
            r#"{"start_page":"nonexistent_tab","ads_notice":false,"chat_fade_secs":30,"accent":"teal"}"#,
        )
        .unwrap();
        let loaded = Prefs::load(&dir);
        assert_eq!(loaded.start_page, StartPage::Home);
        assert!(!loaded.ads_notice);
        assert_eq!(loaded.chat_fade_secs, 30);
        assert_eq!(loaded.accent, "teal");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn theme_and_auto_max_quality_roundtrip() {
        let dir = temp_dir("theme-quality");
        fs::create_dir_all(&dir).unwrap();
        let mut p = Prefs::default();
        assert_eq!(p.ui_theme, UiTheme::Lg);
        assert_eq!(p.backgrounds, Backgrounds::Off);
        assert_eq!(UiTheme::Lg.step(1), UiTheme::LgPlus);
        assert_eq!(UiTheme::LgPlus.step(1), UiTheme::Original);
        assert_eq!(UiTheme::Original.step(1), UiTheme::Lg);
        p.ui_theme = UiTheme::LgPlus;
        p.backgrounds = Backgrounds::Enhanced;
        assert_eq!(p.points_pos, PointsPos::ThemeDefault);
        assert_eq!(PointsPos::ThemeDefault.step(1), PointsPos::Chip);
        assert_eq!(PointsPos::Chip.step(1), PointsPos::BesideViewers);
        p.points_pos = PointsPos::BesideViewers;
        p.remembered_quality = Some(QualityPref::auto_max());
        p.save(&dir).unwrap();
        let loaded = Prefs::load(&dir);
        assert_eq!(loaded.ui_theme, UiTheme::LgPlus);
        assert_eq!(loaded.backgrounds, Backgrounds::Enhanced);
        assert_eq!(loaded.points_pos, PointsPos::BesideViewers);
        assert_eq!(loaded.text_backgrounds, TextBackgrounds::ThemeDefault);
        assert_eq!(TextBackgrounds::ThemeDefault.step(1), TextBackgrounds::On);
        assert_eq!(loaded.overlay_start_ms, 5000);
        assert_eq!(loaded.preserve_secs, 30);
        assert_eq!(loaded.background_keep_secs, DEFAULT_BACKGROUND_KEEP_SECS);
        assert!(loaded.resume_last_stream);
        assert_eq!(loaded.minimal_view, MinimalView::ThemeDefault);
        assert_eq!(MinimalView::ThemeDefault.step(1), MinimalView::On);
        assert_eq!(loaded.remembered_quality, Some(QualityPref::auto_max()));
        assert!(loaded.remembered_quality.is_some_and(|q| q.is_auto_max()));

        // An unknown theme value falls back to the default without discarding the rest.
        fs::write(
            Prefs::path(&dir),
            r#"{"ui_theme":"neon","ads_notice":false,"remembered_quality":{"height":4294967295,"fps":0}}"#,
        )
        .unwrap();
        let loaded = Prefs::load(&dir);
        assert_eq!(loaded.ui_theme, UiTheme::Lg);
        assert!(!loaded.ads_notice);
        assert_eq!(loaded.remembered_quality, Some(QualityPref::auto_max()));

        // The old boolean Background Animation key maps onto Backgrounds.
        assert_eq!(Backgrounds::Off.step(1), Backgrounds::On);
        assert_eq!(Backgrounds::On.step(1), Backgrounds::Enhanced);
        assert_eq!(Backgrounds::Enhanced.step(1), Backgrounds::Off);
        fs::write(Prefs::path(&dir), r#"{"background_animation":true}"#).unwrap();
        assert_eq!(Prefs::load(&dir).backgrounds, Backgrounds::On);
        fs::write(Prefs::path(&dir), r#"{"background_animation":false}"#).unwrap();
        assert_eq!(Prefs::load(&dir).backgrounds, Backgrounds::Off);

        // Unknown timing values snap to the defaults; listed ones round-trip.
        fs::write(
            Prefs::path(&dir),
            r#"{"overlay_start_ms":300,"preserve_secs":60}"#,
        )
        .unwrap();
        let loaded = Prefs::load(&dir);
        assert_eq!(loaded.overlay_start_ms, 300);
        assert_eq!(loaded.preserve_secs, 60);
        fs::write(
            Prefs::path(&dir),
            r#"{"overlay_start_ms":777,"preserve_secs":45}"#,
        )
        .unwrap();
        let loaded = Prefs::load(&dir);
        assert_eq!(loaded.overlay_start_ms, 5000);
        assert_eq!(loaded.preserve_secs, 30);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn background_keep_and_resume_roundtrip_and_snap() {
        let defaults = Prefs::default();
        assert_eq!(defaults.background_keep_secs, DEFAULT_BACKGROUND_KEEP_SECS);
        assert!(defaults.resume_last_stream);

        let dir = temp_dir("background-keep");
        let mut p = Prefs::default();
        p.background_keep_secs = 300;
        p.resume_last_stream = false;
        p.save(&dir).unwrap();
        let loaded = Prefs::load(&dir);
        assert_eq!(loaded.background_keep_secs, 300);
        assert!(!loaded.resume_last_stream);

        // Listed values round-trip; unlisted ones snap to the default.
        for secs in BACKGROUND_KEEP_SECS {
            fs::write(Prefs::path(&dir), format!(r#"{{"background_keep_secs":{secs}}}"#)).unwrap();
            assert_eq!(Prefs::load(&dir).background_keep_secs, *secs);
        }
        fs::write(Prefs::path(&dir), r#"{"background_keep_secs":45,"ads_notice":false}"#).unwrap();
        let loaded = Prefs::load(&dir);
        assert_eq!(loaded.background_keep_secs, DEFAULT_BACKGROUND_KEEP_SECS);
        assert!(!loaded.ads_notice);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_next_and_channel_switcher_defaults_and_roundtrip() {
        let defaults = Prefs::default();
        assert!(defaults.auto_next_on_end);
        assert!(!defaults.channel_switcher);

        let dir = temp_dir("auto-next");
        let mut p = Prefs::default();
        p.auto_next_on_end = false;
        p.channel_switcher = true;
        p.save(&dir).unwrap();
        let loaded = Prefs::load(&dir);
        assert!(!loaded.auto_next_on_end);
        assert!(loaded.channel_switcher);

        // Missing keys keep the defaults (an older prefs.json).
        fs::write(Prefs::path(&dir), r#"{"ads_notice":false}"#).unwrap();
        let loaded = Prefs::load(&dir);
        assert!(loaded.auto_next_on_end);
        assert!(!loaded.channel_switcher);
        assert!(!loaded.ads_notice);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn loading_word_roundtrip_and_snap() {
        // The channel name is traced by default; stepping cycles through both choices.
        assert_eq!(Prefs::default().loading_word, LoadingWord::Channel);
        assert_eq!(LoadingWord::Channel.step(1), LoadingWord::Loading);
        assert_eq!(LoadingWord::Loading.step(1), LoadingWord::Channel);
        assert_eq!(LoadingWord::Channel.step(-1), LoadingWord::Loading);

        let dir = temp_dir("loading-word");
        let mut p = Prefs::default();
        p.loading_word = LoadingWord::Loading;
        p.save(&dir).unwrap();
        assert_eq!(Prefs::load(&dir).loading_word, LoadingWord::Loading);

        // An unknown value falls back to the default without discarding the rest of the file.
        fs::write(Prefs::path(&dir), r#"{"loading_word":"bogus","ads_notice":false}"#).unwrap();
        let loaded = Prefs::load(&dir);
        assert_eq!(loaded.loading_word, LoadingWord::Channel);
        assert!(!loaded.ads_notice);
        let _ = fs::remove_dir_all(&dir);
    }
}
