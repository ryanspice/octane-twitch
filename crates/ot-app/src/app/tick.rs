//! The app's frame, one job per step: motion, starting what was asked to play, the chat and watch time beside the
//! player, the player's own state, sign-in and search suggestions, fresh Favorites and History, scrolling.

use super::*;

impl App {
    pub fn tick(&mut self, player: &mut Player, catalog: &Catalog, dt: f32) {
        self.tick_motion(dt);
        self.hold_tick();
        self.rest_tick(catalog);
        self.stall_tick(player);
        self.high_tick(player);
        self.rewind_tick(player, catalog);
        self.tick_start(player, catalog);
        self.tick_preview(player, catalog);
        self.tick_retry(catalog);
        self.tick_chat_watch(player);
        if self.screen == Screen::Player || self.pip.is_some() {
            self.tick_player(player, catalog);
        }
        self.tick_signin(catalog);
        self.tick_refresh(catalog);
        self.tick_scroll(dt);
        self.update_tick(player);
        self.place_video(player);
        if let Some(dl) = &self.dl {
            if self.screen != Screen::Qr {
                self.dl = None;
            } else if !dl.alive() {
                self.dl = None;
                self.qr_page = None;
                self.screen = self.qr_back;
                self.toast(tr("The download page closed after 10 minutes."));
            }
        }
    }

    /// True while on the player screen and no keyboard/modal expects pointer input.
    pub fn can_hide_cursor(&self) -> bool {
        self.screen == Screen::Player && self.compose.is_none() && self.qmenu.is_none() && self.unf_box.is_none()
    }

    /// Accent, orbs, the chat settings' example and the backdrop's fade.
    fn tick_motion(&mut self, dt: f32) {
        self.time_s += dt;
        self.lift = (self.lift + dt * 7.5).min(1.0);
        self.accent.tick(dt);
        let orb_layout = match self.screen {
            Screen::Browse | Screen::Search => 1,
            _ => 0,
        };
        let orb_spread = match self.screen {
            Screen::SignIn | Screen::Profile => 1.35,
            _ => 1.0,
        };
        self.orbs.step(dt, orb_layout, orb_spread);
        if let Some(cs) = self.chatset.as_mut() {
            cs.tick();
        }
        if self.bg_fade < 1.0 {
            self.bg_fade = (self.bg_fade + dt / 0.35).min(1.0);
        }
    }

    /// The gate's answer, a failure, an address to play; on the first frame, Settings' Start Page and Remembered
    /// Quality.
    fn tick_start(&mut self, player: &mut Player, catalog: &Catalog) {
        if let Some((id, g)) = self.gate_answer.take() {
            self.decide_gate(id, g, player);
        }
        // Kept while the gate shows: it is told once the gate is passed (no address follows a failure).
        if let Some((id, f, watch_live)) = self.failed.take_if(|_| self.gating == Gating::Open) {
            if self.playing.as_ref().is_some_and(|c| c.id == id) && (matches!(self.screen, Screen::Player | Screen::Ended) || self.pip.is_some()) {
                self.show_failure(f, watch_live, player);
            }
        }
        self.start_ready_video(player);
        if !self.started {
            self.started = true;
            // Settings' Start Page and Remembered Quality (bolli start-page.ts, session.ts).
            if let Some(q) = self.prefs.remembered_quality {
                self.qpick = Some(q.height);
                player.proxy.set_max_height(q.height);
            }
            if self.screen == Screen::Home {
                match self.prefs.start_page {
                    // (History without its own page, or Following signed out: Home, bolli start-page.ts)
                    StartPage::History if self.prefs.history_mode == HistoryMode::Page => self.go(self.menu_index("History"), catalog),
                    StartPage::Favorites => self.go(self.menu_index("Favorites"), catalog),
                    StartPage::Following if self.account.is_some() => self.go(self.menu_index("Following"), catalog),
                    StartPage::Browse => self.go(self.menu_index("Browse"), catalog),
                    StartPage::Search => self.go(self.menu_index("Search"), catalog),
                    _ => {}
                }
            }
            // What's new after an update, over the start page (app/update.rs).
            if let Some(notes) = self.upd.pending.take() {
                self.open_news(notes);
            }
        }
    }

    fn start_ready_video(&mut self, player: &mut Player) {
        let Some((id, url, hls)) = self.play_ready.take_if(|_| self.gating == Gating::Open) else { return };
        let kind = if hls { Kind::Video } else { Kind::Clip };
        let Some(c) = self.playing.as_ref().filter(|c| c.id == id && c.kind == kind) else { return };
        if url.is_empty() {
            player.fail("An error occurred while playing this content");
            return;
        }
        // bolli resume.ts: the place kept on the TV, else Twitch's, unless it is at the end.
        let mut at = if hls { vodplay::start_of(&self.resume, &c.id, c.position) as f64 } else { 0.0 };
        if c.length > 0 && at + vodplay::RESUME_END_S >= c.length as f64 {
            at = 0.0;
        }
        // (a live stream rewound: its recording from just behind live)
        if let Some(a) = self.rw.start_at.take() {
            at = a;
        }
        let url = if hls {
            self.vod_master = url;
            self.vod_url(player)
        } else {
            url
        };
        player.play_url(&url, hls, at);
    }

    /// Watch time and points for the live stream playing, and the chat beside the player: live, or a past
    /// broadcast's replayed with it.
    fn tick_chat_watch(&mut self, player: &Player) {
        let account = self.account.clone().zip(self.auth_token.clone());
        // (the player's own pages over it keep its chat and watch time: options, a QR page, Not interested, the chat's
        // settings opened from it)
        let in_player = self.screen == Screen::Player
            || (self.playing.is_some()
                && self.pip.is_none()
                && matches!(self.screen, Screen::Options | Screen::Qr | Screen::NotInterested | Screen::ChatSettings));
        let watching = in_player || self.pip.is_some();
        let watch_login = self.playing.as_ref().filter(|c| c.kind == Kind::Stream && watching).map(|c| c.id.clone());
        let live_login = self.playing.as_ref().filter(|c| c.kind == Kind::Stream && in_player).map(|c| c.id.clone());
        // Watch time and points for the live stream playing, signed in (watch.rs).
        match watch_login.zip(self.account.as_ref()) {
            Some((login, _)) => {
                if self.watch.as_ref().is_none_or(|w| w.channel != login) {
                    self.watch = account.as_ref().map(|(_, token)| Watch::start(&login, token.clone(), self.prefs.claim_points_bonus));
                }
                if let Some(w) = self.watch.as_mut() {
                    w.playing.store(player.phase == Phase::Playing && !player.paused, std::sync::atomic::Ordering::Relaxed);
                    w.claim.store(self.prefs.claim_points_bonus, std::sync::atomic::Ordering::Relaxed);
                    if let Some(p) = w.tick() {
                        let ps = p.to_string();
                        self.toast(&trn("+{0} channel point", "+{0} channel points", p, &[&ps]));
                    }
                }
            }
            None => self.watch = None,
        }
        // A past broadcast's chat, replayed with it (not clips: bolli shows them full width).
        let replay = self.playing.as_ref().filter(|c| c.kind == Kind::Video && in_player && self.chat_on).map(|c| (c.id.clone(), c.login.clone()));
        if let Some((id, login)) = replay {
            if self.chat.as_ref().is_none_or(|c| c.channel != id) {
                self.chat = Some(ChatPanel::start_replay(&id, &login));
            }
            if let Some(c) = self.chat.as_mut() {
                c.set_position(self.seek.pending.unwrap_or(player.position), player.phase == Phase::Playing && !player.paused);
                c.tick();
            }
            return;
        }
        match live_login.filter(|_| self.chat_on) {
            Some(login) => {
                if self.chat.as_ref().is_none_or(|c| c.channel != login) {
                    self.chat = Some(ChatPanel::start(&login, account, self.prefs.extra_notices));
                }
                if let Some(c) = self.chat.as_mut() {
                    c.tick();
                    if c.can_send == Some(true) {
                        if let Some(text) = self.say.take() {
                            crate::log("chat: posting the test line");
                            c.send(&text);
                        }
                    }
                }
            }
            None => self.chat = None,
        }
    }

    /// On the player: a resting seek, Watch History, muted stretches, the kept position, the overlay, the end or a
    /// failure, the ad break notice.
    fn tick_player(&mut self, player: &mut Player, catalog: &Catalog) {
        let vod = self.playing.as_ref().is_some_and(|c| c.kind != Kind::Stream);
        if self.seek_at.is_some_and(|t| t.elapsed().as_millis() >= SEEK_SOON_MS) {
            self.seek_at = None;
            if let Some(to) = self.seek.commit() {
                self.seek_to(to, player);
            }
        }
        // Watch History notes what plays once its picture moved (bolli player.ts note): a live stream's channel at
        // once, a past broadcast once its length is known, never a clip.
        if player.phase == Phase::Playing {
            // (a live stream rewound is noted as the channel, not its recording)
            if let Some(c) = self.playing.as_ref().filter(|c| self.noted.as_deref() != Some(c.id.as_str()) && self.rw.behind.is_none()) {
                let kind = match c.kind {
                    Kind::Stream => hist::WatchKind::Live,
                    Kind::Video => hist::WatchKind::Vod,
                    _ => hist::WatchKind::Clip,
                };
                let len = if player.duration > 0.0 { player.duration as u64 } else { c.length };
                if hist::should_note(kind, false, true, len) {
                    let login = if c.login.is_empty() { c.id.clone() } else { c.login.clone() };
                    catalog.ask(Ask::Note(login, (kind == hist::WatchKind::Vod).then(|| c.id.clone())));
                    self.noted = Some(c.id.clone());
                } else if kind == hist::WatchKind::Clip {
                    self.noted = Some(c.id.clone());
                }
            }
        }
        if self.dim_pending && player.phase == Phase::Playing && self.pip.is_none() {
            self.dim_pending = false;
            self.show_overlay();
        }
        let range = self.muted.iter().find(|(a, b)| player.position >= *a && player.position < *b).copied();
        let inside = range.is_some();
        if inside && !self.in_muted && player.phase == Phase::Playing {
            self.toast(tr("Audio for portions of this video has been muted as it appears to contain copyrighted content owned or controlled by a third party."));
            // Octane's own: the offer to skip it, for a while, unless little of it is left.
            if let Some((_, end)) = range.filter(|(_, b)| b - player.position > SKIP_MUTED_MIN_S) {
                crate::log(&format!("player: muted at {:.0} s, skip to {end:.0} s offered", player.position));
                self.skip_muted = Some((end, Instant::now() + Duration::from_secs(SKIP_MUTED_SHOW_S)));
            }
        }
        if !inside {
            self.skip_muted = None;
        }
        self.in_muted = inside;
        if vod && player.phase == Phase::Playing && self.kept_at.elapsed().as_secs() >= KEEP_EVERY_S {
            self.kept_at = Instant::now();
            self.keep_position(player);
        }
        if (player.paused || self.compose.is_some() || self.unf_box.is_some()) && self.pip.is_none() {
            self.show_overlay();
        }
        if Instant::now() >= self.overlay_until {
            self.qmenu = None;
        }
        let went_on = vod && player.phase == Phase::Ended && self.recording_end(player);
        match player.phase {
            _ if went_on => {}
            Phase::Ended if vod => {
                if let Some(c) = &self.playing {
                    let id = c.id.clone();
                    self.resume.retain(|e| e.id != id);
                    self.save_resume();
                }
                if self.pip.is_some() {
                    self.close_pip(player, Some(tr("Playback ended")));
                } else {
                    self.show_prompt(tr("Watch Again?"), "", vec![(tr("Yes, watch it again").into(), Act::Again), (tr("No, go back to profile").into(), Act::Profile)]);
                }
            }
            Phase::Ended => {
                if self.pip.is_some() {
                    self.close_pip(player, Some(tr("This stream has ended.")));
                } else {
                    let name = self.playing.as_ref().map(|c| c.id.clone()).unwrap_or_default();
                    self.show_prompt(
                        tr("This stream has ended."),
                        &trf("{0} is offline now.", &[&name]),
                        vec![(trf("Go to {0}'s profile", &[&name]), Act::Profile), (tr("Go to home").into(), Act::Home)],
                    );
                }
            }
            Phase::Failed => {
                // Live: why usher refused the channel (Subscribers Only…); a video's or clip's own failure comes from
                // the worker (Msg::Failed) and replaces this one.
                let f = if vod { Failure::Stream } else { gate::classify_error(&anyhow::anyhow!("{}", player.error), false) };
                self.show_failure(f, false, player);
            }
            _ => {}
        }
        // (told once its clean picture plays, not while it loads)
        if player.phase == Phase::Playing && player.skipped_break() && self.prefs.ads_notice {
            self.toast(tr("Ad break skipped"));
        }
    }

    /// The sign-in page's code and result, and the search suggestions once typing rests.
    fn tick_signin(&mut self, catalog: &Catalog) {
        let mut done = None;
        if let Some(si) = &self.signin {
            while let Ok(ev) = si.rx.try_recv() {
                match ev {
                    signin::Event::Code { code, uri, qr } => {
                        self.sign_code = qrcodegen::QrCode::encode_text(&qr, qrcodegen::QrCodeEcc::Medium).ok().map(|q| (code, uri, q));
                        self.sign_error = None;
                    }
                    signin::Event::SignedIn { token, login } => done = Some((token, login)),
                    signin::Event::Failed(e) => self.sign_error = Some(e),
                }
            }
        }
        if let Some((token, login)) = done {
            crate::log(&format!("signed in as {login}"));
            self.signed_in(token, login, catalog);
        }
        if self.suggest_at.is_some_and(|t| Instant::now() >= t) {
            self.suggest_at = None;
            catalog.ask(Ask::Suggest(self.text.clone()));
        }
    }

    pub(super) fn refresh_following(&mut self, catalog: &Catalog, selected: bool) {
        let visible = self.screen == Screen::Following && self.account.is_some();
        if let Some(session) = self.following_refresh.request(visible, selected) {
            self.loading = true;
            self.retry_due = None;
            catalog.ask(Ask::Following(session));
        }
    }

    /// Favorites and History ask Twitch again each time they show with an answer older than a minute (also back from
    /// a channel or a player, bolli favorites.ts show).
    fn tick_refresh(&mut self, catalog: &Catalog) {
        self.refresh_following(catalog, false);
        let stale = |t: Option<Instant>| t.is_none_or(|t| t.elapsed().as_millis() as u64 >= favcore::STALE_MS);
        if self.screen == Screen::Favorites && !self.favs.is_empty() && stale(self.fav_asked) {
            self.ask_favorites(catalog);
        }
        if matches!(self.screen, Screen::Favorites | Screen::History) && !self.history.is_empty() && stale(self.hist_asked) {
            self.ask_history(catalog);
        }
    }

    /// Rows, grids and the channel page ease towards the focus; the top bar's pill fades and settles.
    fn tick_scroll(&mut self, dt: f32) {
        let k = (dt * 12.0).min(1.0);
        if !self.pointer_on {
            self.home.tick_scroll(dt);
            self.following.tick_scroll(dt);
            self.ch_rows.tick_scroll(dt);
            self.fav_rows.tick_scroll(dt);
            self.hist_rows.tick_scroll(dt);
            self.results.tick_scroll(dt);
            let bt = (self.browse_focus / BROWSE_PER) as f32 * 414.0;
            self.browse_scroll += (bt - self.browse_scroll) * k;
            let ct = (self.cat_focus / CAT_PER) as f32 * (STREAM_H + 110.0);
            self.cat_scroll += (ct - self.cat_scroll) * k;
        }
        // (Keep Preview: the rows start under the raised box, bolli channel.ts "the band leaves it clear")
        let want = if !self.ch_in_rows { 900.0 } else if self.preview_rect().is_some() { 540.0 } else { 360.0 };
        self.ch_rows_y += (want - self.ch_rows_y) * k;
        let want_pill = if self.in_menu && !self.menu_refresh && self.menu < self.menu_items().len() { 1.0 } else { 0.0 };
        self.nav_pill_a += (want_pill - self.nav_pill_a) * (dt * 14.0).min(1.0);
        self.nav_stretch += (0.0 - self.nav_stretch) * (dt * 12.0).min(1.0);
    }
}

/// A muted stretch with less than this left (s) is not offered for skipping.
const SKIP_MUTED_MIN_S: f64 = 5.0;
/// How long the offer to skip a muted stretch shows (s).
const SKIP_MUTED_SHOW_S: u64 = 10;
