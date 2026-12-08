//! Settings › Live Chat (bolli views/player/chat-settings.ts): the chat's settings on one page, see-through and on
//! the side away from the chat, each change showing behind it at once over an example (a picture placed as the video
//! would be and Twitch-like lines made here). Up/Down pick a setting (only those that apply to the chat as set),
//! Left/Right change it in place (stopping at the ends), OK the next value (round), Back closes. Choosing Custom takes
//! the focus to Move and resize, which OK starts: the arrows move the chat, OK turns them to resizing it (Left/Right
//! its width, Up/Down its height, its bottom staying), OK again keeps it; Back puts it back.

use crate::app::Key;
use crate::chat::{ChatPanel, Look};
use crate::chatlayout::{self, Placing, Rect};
use crate::prefs::{
    ChatBackground, ChatEmotesMode, ChatHeight, ChatPicture, ChatPosition, ChatSide, ChatSize, ChatStripStyle, EmoteDisplay, Prefs,
};
use crate::ui::gfx::{alpha, rgba, Gfx, H, W};
use crate::ui::images::Images;
use crate::ui::text::{Text, Weight};
use ot_core::i18n::{tr, trf};
use std::time::{Duration, Instant};

/// The page's settings in bolli's order.
#[derive(Clone, Copy, PartialEq, Debug)]
enum S {
    Chat,
    Mode,
    PositionOver,
    PositionSide,
    Height,
    Bottom,
    Picture,
    Move,
    Size,
    Background,
    Times,
    Avatars,
    Fade,
    Emotes,
    Twitch,
    Channel,
    Other,
    Word,
}

const ALL: [S; 18] = [
    S::Chat, S::Mode, S::PositionOver, S::PositionSide, S::Height, S::Bottom, S::Picture, S::Move, S::Size, S::Background, S::Times, S::Avatars,
    S::Fade, S::Emotes, S::Twitch, S::Channel, S::Other, S::Word,
];

const OFF_ON: &[&str] = &["Off", "On"];
const EMOTES_AS: &[&str] = &["Pictures", "Text", "Hidden"];
/// An example line comes this often (ms; the first ones at once).
const EXAMPLE_MS: u64 = 2500;
const EXAMPLES_FIRST: usize = 4;
/// Move and resize: a press moves or resizes by this much (bolli STEP 20).
const STEP: f32 = 30.0;
/// Move and resize shines this long as Custom is chosen (bolli SHINE_MS).
const SHINE_MS: u64 = 2400;

fn label(s: S) -> &'static str {
    tr(match s {
        S::Chat => "Chat",
        S::Mode => "Mode",
        S::PositionOver | S::PositionSide => "Position",
        S::Height => "Height",
        S::Bottom => "Bottom style",
        S::Picture => "Picture",
        S::Move => "Move and resize",
        S::Size => "Size",
        S::Background => "Background",
        S::Times => "Timestamps",
        S::Avatars => "Avatars",
        S::Fade => "Old messages",
        S::Emotes => "Emotes",
        S::Twitch => "Twitch emotes",
        S::Channel => "This channel's emotes",
        S::Other => "Other channels' emotes",
        S::Word => "Word emotes",
    })
}

fn names(s: S) -> &'static [&'static str] {
    match s {
        S::Chat => &["On", "Off"],
        S::Mode => &["Beside the video", "Over the video"],
        S::PositionOver => &["Right", "Left", "Bottom", "Custom"],
        S::PositionSide => &["Right", "Left", "Bottom", "Top"],
        S::Height => &["Full", "Tall", "Half"],
        S::Bottom => &["Ticker", "Band", "One at a time"],
        S::Picture => &["Fit", "Fill"],
        S::Move => &[],
        S::Size => &["Very small", "Small", "Medium", "Large"],
        S::Background => &["One panel", "Bubbles", "Text only"],
        S::Times | S::Avatars => OFF_ON,
        S::Fade => &["Stay", "Fade after 15 s", "Fade after 30 s", "Fade after 1 min"],
        S::Emotes => &["Pictures", "Text", "Hidden", "By kind"],
        S::Twitch | S::Channel | S::Other | S::Word => EMOTES_AS,
    }
}

fn pos<T: PartialEq>(all: &[T], v: T) -> usize {
    all.iter().position(|x| *x == v).unwrap_or(0)
}

const SIZES: [ChatSize; 4] = [ChatSize::Tiny, ChatSize::Small, ChatSize::Medium, ChatSize::Large];
const HEIGHTS: [ChatHeight; 3] = [ChatHeight::Full, ChatHeight::Tall, ChatHeight::Half];
const SHOWS: [EmoteDisplay; 3] = [EmoteDisplay::Pictures, EmoteDisplay::Text, EmoteDisplay::Hidden];
const FADES: [u16; 4] = [0, 15, 30, 60];

/// Where a setting's value is among its names.
fn index(s: S, p: &Prefs) -> usize {
    match s {
        S::Chat => usize::from(!p.chat_shown),
        S::Mode => usize::from(p.chat_over),
        S::PositionOver => pos(ChatPosition::ALL, p.chat_position),
        S::PositionSide => pos(ChatSide::ALL, p.chat_side),
        S::Height => pos(&HEIGHTS, p.chat_height),
        S::Bottom => pos(ChatStripStyle::ALL, p.chat_bottom),
        S::Picture => pos(ChatPicture::ALL, p.chat_picture),
        S::Move => 0,
        S::Size => pos(&SIZES, p.chat_size),
        S::Background => pos(ChatBackground::ALL, p.chat_background),
        S::Times => usize::from(p.chat_times),
        S::Avatars => usize::from(p.chat_avatars),
        S::Fade => pos(&FADES, p.chat_fade_secs),
        S::Emotes => pos(ChatEmotesMode::ALL, p.chat_emotes),
        S::Twitch => pos(&SHOWS, p.chat_emotes_twitch),
        S::Channel => pos(&SHOWS, p.chat_emotes_channel),
        S::Other => pos(&SHOWS, p.chat_emotes_other),
        S::Word => pos(&SHOWS, p.chat_emotes_word),
    }
}

fn set(s: S, i: usize, p: &mut Prefs) {
    match s {
        S::Chat => p.chat_shown = i == 0,
        S::Mode => p.chat_over = i == 1,
        S::PositionOver => {
            let v = ChatPosition::ALL[i];
            // A box of its own starts where the chat is now at a side over the video (bolli step).
            if v == ChatPosition::Custom && p.chat_box.is_none() {
                let now = chatlayout::layout(p, None);
                if now.placing == Placing::Side {
                    p.chat_box = Some(now.place.to_box());
                }
            }
            p.chat_position = v;
        }
        S::PositionSide => p.chat_side = ChatSide::ALL[i],
        S::Height => p.chat_height = HEIGHTS[i],
        S::Bottom => p.chat_bottom = ChatStripStyle::ALL[i],
        S::Picture => p.chat_picture = ChatPicture::ALL[i],
        S::Move => {}
        S::Size => p.chat_size = SIZES[i],
        S::Background => p.chat_background = ChatBackground::ALL[i],
        S::Times => p.chat_times = i == 1,
        S::Avatars => p.chat_avatars = i == 1,
        S::Fade => p.chat_fade_secs = FADES[i],
        S::Emotes => p.chat_emotes = ChatEmotesMode::ALL[i],
        S::Twitch => p.chat_emotes_twitch = SHOWS[i],
        S::Channel => p.chat_emotes_channel = SHOWS[i],
        S::Other => p.chat_emotes_other = SHOWS[i],
        S::Word => p.chat_emotes_word = SHOWS[i],
    }
}

/// Which settings apply, from where the chat is as set (bolli `shown`).
fn applies(s: S, p: &Prefs) -> bool {
    let at = chatlayout::layout(p, None);
    let by_kind = p.chat_emotes == ChatEmotesMode::Kinds;
    match s {
        S::PositionOver | S::Background => p.chat_over,
        S::PositionSide => !p.chat_over,
        S::Height => at.placing == Placing::Side,
        S::Bottom => at.placing == Placing::Strip,
        S::Picture => !p.chat_over && at.placing == Placing::Strip && p.chat_bottom != ChatStripStyle::Band,
        S::Move => at.placing == Placing::Own && p.chat_shown,
        S::Twitch | S::Channel | S::Other | S::Word => by_kind,
        _ => true,
    }
}

/// The settings' values in a line, for Settings' card (bolli `chatSummary`: an on/off one by its name when on, the
/// emotes only when not all pictures).
pub fn summary(p: &Prefs) -> String {
    let mut out: Vec<String> = Vec::new();
    for s in ALL {
        if names(s).is_empty() || !applies(s, p) {
            continue;
        }
        let i = index(s, p);
        let words = match s {
            S::Times | S::Avatars => {
                if i == 1 {
                    label(s).to_string()
                } else {
                    String::new()
                }
            }
            S::Emotes => match p.chat_emotes {
                ChatEmotesMode::Text => tr("Emotes as text").into(),
                ChatEmotesMode::Hidden => tr("Emotes hidden").into(),
                ChatEmotesMode::Kinds => tr("Emotes by kind").into(),
                ChatEmotesMode::Pictures => String::new(),
            },
            S::Twitch | S::Channel | S::Other | S::Word => String::new(),
            _ => tr(names(s)[i]).to_string(),
        };
        if !words.is_empty() {
            out.push(words);
        }
    }
    out.join(" · ")
}

/// What a key did to the page.
pub enum Done {
    Stay,
    /// A setting changed (save it).
    Changed,
    Close,
}

pub struct ChatSettings {
    at: usize,
    /// Move and resize: resizing (else moving) and the box so far (kept on OK; Back: as stored).
    arranging: Option<(bool, Rect)>,
    example: ChatPanel,
    sent: usize,
    next: Instant,
    shine: Option<(usize, Instant)>,
    /// The rows' boxes as last drawn (the Magic Remote's pointer).
    rows_at: Vec<(f32, f32, f32, f32, usize)>,
}

impl ChatSettings {
    pub fn open() -> ChatSettings {
        let mut example = ChatPanel::example();
        for n in 0..EXAMPLES_FIRST {
            example.push_example(n);
        }
        ChatSettings { at: 0, arranging: None, example, sent: EXAMPLES_FIRST, next: Instant::now() + Duration::from_millis(EXAMPLE_MS), shine: None, rows_at: Vec::new() }
    }

    /// The next example line every EXAMPLE_MS.
    pub fn tick(&mut self) {
        if Instant::now() >= self.next {
            self.example.push_example(self.sent);
            self.sent += 1;
            self.next = Instant::now() + Duration::from_millis(EXAMPLE_MS);
        }
    }

    /// The setting `by` from the focused one that applies (stopping at the ends).
    fn next(&self, by: isize, p: &Prefs) -> usize {
        let mut i = self.at as isize + by;
        while i >= 0 && (i as usize) < ALL.len() {
            if applies(ALL[i as usize], p) {
                return i as usize;
            }
            i += by;
        }
        self.at
    }

    /// The Magic Remote's pointer at (x, y): focus on the row under it (none while moving or resizing); true when
    /// it is on one.
    pub fn point(&mut self, x: f32, y: f32) -> bool {
        if self.arranging.is_some() {
            return false;
        }
        match self.rows_at.iter().find(|r| x >= r.0 && x < r.0 + r.2 && y >= r.1 && y < r.1 + r.3) {
            Some(r) => {
                self.at = r.4;
                true
            }
            None => false,
        }
    }

    pub fn key(&mut self, k: Key, p: &mut Prefs) -> Done {
        if let Some((resize, b)) = self.arranging {
            return self.arrange_key(k, resize, b, p);
        }
        match k {
            Key::Up => self.at = self.next(-1, p),
            Key::Down => self.at = self.next(1, p),
            Key::Back => return Done::Close,
            Key::Left | Key::Right | Key::Ok => {
                let s = ALL[self.at];
                if s == S::Move {
                    // OK starts it (not Right, which may still be held from choosing Custom).
                    if k == Key::Ok {
                        let place = chatlayout::layout(p, None).place;
                        self.arranging = Some((false, place));
                    }
                    return Done::Stay;
                }
                let n = names(s).len();
                let now = index(s, p);
                let to = match k {
                    Key::Left => now.saturating_sub(1),
                    Key::Right => (now + 1).min(n - 1),
                    _ => (now + 1) % n,
                };
                if to == now {
                    return Done::Stay;
                }
                set(s, to, p);
                // Custom: on to Move and resize, which shines a moment, so OK starts it.
                if s == S::PositionOver && p.chat_position == ChatPosition::Custom {
                    self.at = self.next(1, p);
                    self.shine = Some((self.at, Instant::now()));
                }
                if !applies(ALL[self.at], p) {
                    self.at = self.next(-1, p);
                }
                return Done::Changed;
            }
            _ => {}
        }
        Done::Stay
    }

    /// Moving or resizing by STEP (resizing: wider to the right, taller upwards with its bottom staying), kept on the
    /// screen; OK from moving to resizing, then done; Back puts it back.
    fn arrange_key(&mut self, k: Key, resize: bool, b: Rect, p: &mut Prefs) -> Done {
        let mut n = b;
        match k {
            Key::Ok if resize => {
                p.chat_box = Some(b.to_box());
                self.arranging = None;
                return Done::Changed;
            }
            Key::Ok => {
                self.arranging = Some((true, b));
                return Done::Stay;
            }
            Key::Back => {
                self.arranging = None;
                return Done::Stay;
            }
            Key::Left | Key::Right => {
                let by = if k == Key::Left { -STEP } else { STEP };
                if resize {
                    n.w = (n.w + by).max(chatlayout::LEAST_W);
                } else {
                    n.x += by;
                }
            }
            Key::Up | Key::Down => {
                let down = if k == Key::Down { STEP } else { -STEP };
                if resize {
                    let bottom = n.y + n.h;
                    n.h = (n.h - down).max(chatlayout::LEAST_H);
                    n.y = bottom - n.h;
                } else {
                    n.y += down;
                }
            }
            _ => {}
        }
        self.arranging = Some((resize, chatlayout::fitted(n)));
        Done::Stay
    }

    pub fn draw(&mut self, g: &mut Gfx, t: &mut Text, img: &mut Images, p: &Prefs, accent: u32) {
        let own = self.arranging.map(|a| a.1);
        let look = Look::of(p, own);
        let l = look.layout;
        // The example's scene: black, a picture placed as the video would be, the chat as set.
        g.rect(0.0, 0.0, W, H, rgba(0, 0, 0, 255));
        let v = if p.chat_shown { l.video } else { chatlayout::WHOLE };
        g.rect(v.x, v.y, v.w, v.h, crate::ui::theme::SURFACE);
        t.draw(g, tr("Example messages"), v.x + 40.0, v.y + v.h - 64.0, 24, Weight::Bold, rgba(255, 255, 255, 110));
        if p.chat_shown {
            self.example.draw(g, t, img, &look);
        }
        if let Some((resize, b)) = self.arranging {
            g.ring(b.x - 3.0, b.y - 3.0, b.w + 6.0, b.h + 6.0, 10.0, 3.0, accent);
            let hint = if resize {
                let w_s = (b.w as i32).to_string();
                let h_s = (b.h as i32).to_string();
                trf("Resize the chat {0} × {1}  ·  Left / Right width  ·  Up / Down height  ·  OK done  ·  Back cancel", &[&w_s, &h_s])
            } else {
                tr("Move the chat  ·  Arrows move  ·  OK resize  ·  Back cancel").to_string()
            };
            let w = t.measure(&hint, 24, Weight::Bold) + 64.0;
            let y = if b.y + b.h / 2.0 > H / 2.0 { 60.0 } else { H - 120.0 };
            crate::ui::theme::panel_color(g, (W - w) / 2.0, y, w, 60.0, crate::ui::theme::RADIUS, crate::ui::theme::OVERLAY);
            t.draw_centered(g, &hint, W / 2.0, y + 16.0, 24, Weight::Bold, rgba(239, 239, 241, 255));
            return;
        }
        // The page on the side away from the chat (below a strip at the top).
        let rows: Vec<usize> = (0..ALL.len()).filter(|i| applies(ALL[*i], p)).collect();
        let rh = 54.0;
        let pw = 640.0;
        let ph = 110.0 + rows.len() as f32 * rh + 70.0;
        let chat_left = p.chat_shown && l.place.x + l.place.w / 2.0 < W / 2.0;
        let px = if chat_left { W - 60.0 - pw } else { 60.0 };
        // Below a strip at the top; above a chat along the bottom (bolli bt-chatset--low); else in the middle.
        let low_chat = p.chat_shown && l.place.w > W / 2.0 && l.place.y > H / 2.0;
        let py = if p.chat_shown && l.room.y > 0.0 {
            l.room.y + 30.0
        } else if low_chat {
            30.0
        } else {
            ((H - ph) / 2.0).max(30.0)
        };
        crate::ui::theme::panel_color(g, px, py, pw, ph, 16.0, crate::ui::theme::OVERLAY);
        t.draw(g, tr("Chat Settings"), px + 36.0, py + 30.0, 34, Weight::Bold, rgba(239, 239, 241, 255));
        let mut y = py + 100.0;
        self.rows_at.clear();
        for &i in &rows {
            self.rows_at.push((px + 16.0, y, pw - 32.0, rh - 6.0, i));
            let s = ALL[i];
            let focused = i == self.at;
            if focused {
                g.rrect(px + 16.0, y, pw - 32.0, rh - 6.0, 14.0, accent);
            }
            if let Some((at, since)) = self.shine {
                let e = since.elapsed().as_millis() as f32 / SHINE_MS as f32;
                if at == i && e < 1.0 {
                    let k = crate::ui::palette::sin_f32(e * std::f32::consts::PI * 2.0).abs();
                    g.rrect(px + 16.0, y, pw - 32.0, rh - 6.0, 14.0, alpha(rgba(255, 255, 255, 255), 0.25 * k));
                }
            }
            let fg = rgba(239, 239, 241, 255);
            t.draw(g, label(s), px + 40.0, y + 11.0, 24, Weight::Bold, fg);
            let (value, at, n) = if s == S::Move { (tr("Press OK").to_string(), 0, 0) } else { (tr(names(s)[index(s, p)]).to_string(), index(s, p), names(s).len()) };
            let vw = t.measure(&value, 24, Weight::Regular);
            let right = px + pw - 40.0;
            let dim = rgba(255, 255, 255, 70);
            t.draw(g, "›", right - 12.0, y + 9.0, 26, Weight::Bold, if s == S::Move || at + 1 >= n { dim } else { fg });
            t.draw(g, &value, right - 30.0 - vw, y + 11.0, 24, Weight::Regular, fg);
            t.draw(g, "‹", right - 54.0 - vw, y + 9.0, 26, Weight::Bold, if s == S::Move || at == 0 { dim } else { fg });
            y += rh;
        }
        t.draw(g, tr("Up / Down choose  ·  Left / Right change  ·  Back close"), px + 36.0, y + 24.0, 21, Weight::Regular, rgba(173, 173, 184, 255));
    }
}
