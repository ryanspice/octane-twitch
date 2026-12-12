//! The channel page's preview box (bolli channel/preview.ts, keep-preview.ts): a live channel plays its stream in the
//! box, an offline one its newest video, both with sound; the app's one video lies under the page and the box is cut
//! clear over it once the picture moves. Watch Live / Watch Latest Video hands the same playback to the full-screen
//! player, and Back from it hands it back. With Settings' Keep Preview the box moves up beside the shrunk header
//! while focus is in the rows; without it the header covers it and only its sound goes on (as in Twitch's TV app).
//!
//! Settings' Favorites Previews (bolli favorites/grid-preview.ts) plays the same way in a tile of Favorites' Latest
//! Broadcasts grid: once focus rests on a past broadcast there (after what OK opens was fetched ahead), from where
//! the viewer stopped in it, at full screen's quality; the tile is cut clear over the picture once it moves, any
//! move stops it at once, and OK hands it to the player as it is.

use super::*;

/// Where Favorites draws its rows (draw_favorites).
const FAV_ROW_Y: f32 = 558.0;

/// The box (1920 units) under the header, and raised beside the shrunk header (Keep Preview).
pub(super) const PV_BOX: (f32, f32, f32, f32) = (1216.0, 188.0, 576.0, 324.0);
pub(super) const PV_RAISED: (f32, f32, f32, f32) = (1216.0, 96.0, 576.0, 324.0);

/// What plays in the box.
#[derive(Debug, Clone, Default)]
pub(super) struct Preview {
    /// The channel's login (live) or the video's id.
    pub key: String,
    pub live: bool,
    /// Asked of the player (a video: once its address came).
    pub started: bool,
    /// A video's master playlist and muted stretches, handed to the player that takes it over.
    pub master: String,
    pub muted: Vec<(f64, f64)>,
    /// A video's address, come from the worker and not played yet.
    pub ready: Option<(String, bool)>,
    /// A video's qualities (the player's Quality menu).
    pub variants: Vec<(String, u32, String)>,
}

impl App {
    /// What the box should play now: the page's live stream, else its newest video (none with Mature Content
    /// Warning on: Twitch's gate would have to show in the box first, bolli preview.ts gated).
    fn preview_want(&self) -> Option<(String, bool)> {
        if self.screen == Screen::Favorites {
            return self.fav_preview_want();
        }
        if self.screen != Screen::Channel || self.prefs.mature_warning {
            return None;
        }
        let c = self.channel.as_ref()?;
        if !c.login.eq_ignore_ascii_case(&self.ch_login) {
            return None;
        }
        if c.live.is_some() {
            return Some((c.login.clone(), true));
        }
        self.ch_latest.as_ref().map(|v| (v.id.clone(), false))
    }

    /// Favorites Previews: the past broadcast focus rests on in Latest Broadcasts (none with Mature Content Warning
    /// on, as the channel page's box: its gate would have to show in the tile).
    fn fav_preview_want(&self) -> Option<(String, bool)> {
        if !self.prefs.favorite_previews || self.prefs.mature_warning || self.hold.menu.is_some() || self.hold.moving.is_some() {
            return None;
        }
        let c = self.focused_card().filter(|c| c.kind == Kind::Video)?;
        let row = self.fav_rows.rows.get(self.fav_rows.row)?;
        // (rested: what OK opens was asked ahead)
        let rested = self.rest.2 && self.rest.0 == Some((self.screen, c.id.clone(), c.kind.clone()));
        (is_grid(&row.title) && rested).then(|| (c.id.clone(), false))
    }

    /// The card of the past broadcast the box plays: the channel page's newest video, or the Favorites tile.
    fn preview_card(&self, id: &str) -> Option<Card> {
        let c = if self.screen == Screen::Favorites { self.fav_rows.focused().cloned() } else { self.ch_latest.clone() };
        c.filter(|c| c.id == id)
    }

    /// The Favorites tile focus is on, as drawn (not lifted).
    fn fav_tile_rect(&self) -> Option<(f32, f32, f32, f32)> {
        let r = &self.fav_rows;
        let row = r.rows.get(r.row)?;
        let (w, h) = row.cards.first().map(Self::card_size)?;
        let col = r.col.get(r.row).copied()?;
        let shift = r.col_scroll.get(r.row).copied().unwrap_or(0.0);
        Some((LEFT + col as f32 * (w + GAP) - shift, FAV_ROW_Y + r.row as f32 * ROW_STEP - r.scroll, w, h))
    }


    /// Each frame: start, change or stop what the box plays.
    pub(super) fn tick_preview(&mut self, player: &mut Player, catalog: &Catalog) {
        if self.screen == Screen::Player {
            // (a player took it over, or opened something else: it is the player's now)
            self.preview = None;
            return;
        }
        let want = self.preview_want();
        let same = match (&self.preview, &want) {
            (Some(p), Some((k, live))) => p.key == *k && p.live == *live,
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.discard_preserved(player);
            if self.preview.take().is_some_and(|p| p.started) {
                player.stop();
            }
            if let Some((key, live)) = want {
                if live {
                    self.stalls.reset_high();
                    player.proxy.set_max_height(self.effective_max_height());
                    player.play(&key);
                } else {
                    self.vod_rec = false;
                    catalog.ask(Ask::PlayVideo(key.clone(), catalog::VideoRequest::Preview));
                }
                crate::log(&format!("preview: {} {key}", if live { "live" } else { "video" }));
                self.preview = Some(Preview { key, live, started: live, ..Default::default() });
            }
        }
        if let Some((url, hls)) = self.preview.as_mut().and_then(|p| p.ready.take()) {
            let id = self.preview.as_ref().map(|p| p.key.clone()).unwrap_or_default();
            self.preview_address(&id, &url, hls, player);
        }
        // (the Favorites tile whose picture moves: drawn cut clear over it)
        self.fav_pv = self.preview.as_ref().filter(|p| p.started && self.screen == Screen::Favorites && player.phase == Phase::Playing).map(|p| p.key.clone());
        // A stream that ended or failed in the box: the box shows its picture again (no retry here).
        if let Some(p) = self.preview.as_ref().filter(|p| p.started) {
            if matches!(player.phase, Phase::Failed | Phase::Ended) {
                crate::log(&format!("preview: {} stopped ({:?})", p.key, player.phase));
                player.stop();
                self.preview = Some(Preview { started: false, ..p.clone() });
            }
        }
    }

    /// A video's address for the box (the worker's answer to `Ask::PlayVideo`): true when it was the box's.
    fn preview_address(&mut self, id: &str, url: &str, hls: bool, player: &mut Player) -> bool {
        if !self.preview.as_ref().is_some_and(|p| !p.live && !p.started && p.key == id) {
            return false;
        }
        if url.is_empty() {
            return true;
        }
        let card = self.preview_card(id);
        let pos = card.as_ref().and_then(|c| c.position);
        let mut at = vodplay::start_of(&self.resume, id, pos) as f64;
        if let Some(len) = card.as_ref().map(|c| c.length).filter(|l| *l > 0) {
            if at + vodplay::RESUME_END_S >= len as f64 {
                at = 0.0;
            }
        }
        let master = if hls { url.to_string() } else { String::new() };
        let mut variants = Vec::new();
        if let Some(p) = self.preview.as_mut() {
            p.master = master.clone();
            p.started = true;
            variants = p.variants.clone();
        }
        self.vod_master = master;
        self.vod_q = variants;
        // At full screen's quality (bolli preview.ts OPTIONS): the TV picks a master's first quality by the window
        // it loads in (160p in the box, and it stays there once taken full screen), so the box loads the chosen
        // quality, or the best, itself.
        let url = if !hls {
            url.to_string()
        } else if self.fixed_quality().is_some() || self.vod_rec {
            self.vod_url(player)
        } else {
            self.vod_q.first().map(|q| q.2.clone()).unwrap_or_else(|| url.to_string())
        };
        player.play_url(&url, hls, at);
        true
    }

    /// Where the box's video shows now (None: covered by the shrunk header, or nothing plays there).
    pub(super) fn preview_rect(&self) -> Option<(f32, f32, f32, f32)> {
        if !matches!(self.screen, Screen::Channel | Screen::Favorites) || self.preview.as_ref().is_none_or(|p| !p.started) {
            return None;
        }
        if self.screen == Screen::Favorites {
            return self.fav_tile_rect();
        }
        if self.ch_in_rows {
            self.prefs.keep_preview.then_some(PV_RAISED)
        } else {
            Some(PV_BOX)
        }
    }

    /// The box's video under the page (or out of sight under the shrunk header: its sound goes on).
    pub(super) fn place_preview(&self) -> bool {
        if !matches!(self.screen, Screen::Channel | Screen::Favorites) || self.preview.as_ref().is_none_or(|p| !p.started) {
            return false;
        }
        let (x, y, w, h) = self.preview_rect().unwrap_or(PV_BOX);
        crate::plane::set(x as i32, y as i32, w as i32, h as i32);
        true
    }

    /// The picture moves in the box: cut it clear.
    pub(super) fn preview_moving(&self, player: &Player) -> bool {
        self.preview.as_ref().is_some_and(|p| p.started) && player.phase == Phase::Playing
    }

    /// Watch Live / Watch Latest Video with the box already playing it: the player takes it over as it is.
    pub(super) fn take_preview(&mut self, player: &mut Player, catalog: &Catalog) -> bool {
        let Some(p) = self.preview.clone().filter(|p| p.started && !matches!(player.phase, Phase::Failed | Phase::Ended)) else { return false };
        let card = if p.live {
            match self.channel.as_ref().and_then(|c| c.live.clone()) {
                Some(s) => catalog::stream_card(&s),
                None => return false,
            }
        } else {
            match self.preview_card(&p.key) {
                Some(c) => c,
                None => return false,
            }
        };
        crate::log(&format!("preview: {} taken over", p.key));
        self.back_to = self.screen;
        self.noted = None;
        self.playing_kind_live = p.live;
        let login = if card.login.is_empty() { card.id.clone() } else { card.login.clone() };
        if p.live {
            self.stalls.wd.reset_for_channel();
            self.rewind_open(&login, catalog);
        }
        self.ask_follow(&login, catalog);
        // (nothing gated plays in the box: the gate is passed)
        self.gating = Gating::Open;
        player.hold = false;
        if !p.live {
            self.vod_q = p.variants.clone();
            self.seek = SeekTrack::new(card.length as f64);
            self.muted = p.muted.clone();
            self.in_muted = false;
            self.skip_muted = None;
            self.seek_at = None;
            self.vod_master = p.master.clone();
            self.kept_at = Instant::now();
        }
        self.play_ready = None;
        self.preview = None;
        self.record_last_stream(&card);
        self.playing = Some(card);
        self.screen = Screen::Player;
        self.start_overlay();
        true
    }

    /// Back from a player opened from the channel page: what it plays goes back into the box when it is the page's
    /// (bolli: the session hands it back), instead of stopping.
    pub(super) fn give_back_preview(&mut self, player: &Player) -> bool {
        if self.back_to != Screen::Channel || self.prefs.mature_warning || matches!(player.phase, Phase::Failed | Phase::Ended | Phase::Idle) {
            return false;
        }
        let Some(c) = self.playing.as_ref() else { return false };
        let page_live = self
            .channel
            .as_ref()
            .filter(|ch| ch.login.eq_ignore_ascii_case(&self.ch_login) && ch.live.is_some())
            .map(|ch| ch.login.clone());
        let (key, live) = match c.kind {
            Kind::Stream if page_live.as_deref().is_some_and(|l| l.eq_ignore_ascii_case(&c.id)) => (page_live.unwrap_or_default(), true),
            Kind::Video if page_live.is_none() && self.ch_latest.as_ref().is_some_and(|v| v.id == c.id) => (c.id.clone(), false),
            _ => return false,
        };
        // Back in the box is leaving the full player: the next launch starts on the Start Page.
        self.clear_last_stream();
        crate::log(&format!("preview: {key} given back"));
        self.preview = Some(Preview { key, live, started: true, master: self.vod_master.clone(), muted: self.muted.clone(), ready: None, variants: self.vod_q.clone() });
        true
    }
}
