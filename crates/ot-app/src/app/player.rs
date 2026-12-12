//! Playing: opening what a card stands for, the gate and failures, the overlay's focus and buttons (Follow, options,
//! quality, chat), the options page's keys, where the picture goes beside the chat.

use super::*;

impl App {
    /// The player's keys for a past broadcast or a clip.
    pub(super) fn vod_key(&mut self, k: Key, player: &mut Player, catalog: &Catalog) {
        // bolli track.ts / player.ts: Left/Right pause and move a pending position, OK or resting arrows
        // commit it, OK plays/pauses, Back drops a pending position, then hides the overlay, then leaves.
        let shown = Instant::now() < self.overlay_until;
        if self.menu_key(k, player) {
            self.send_follow(catalog);
            return;
        }
        // Focus off the track (Go Back, the avatar, a button): the arrows move it, OK presses it.
        // Media keys always act on playback.
        let is_media = matches!(k, Key::Play | Key::Pause | Key::PlayPause | Key::Rewind | Key::FastForward);
        if shown && self.pl_focus != PlFocus::Knob && k != Key::Back && !is_media {
            self.pl_key(k, player, catalog);
            return;
        }
        match k {
            Key::Up | Key::Down if !shown => self.show_overlay(),
            Key::Up | Key::Down => self.pl_key(k, player, catalog),
            Key::Left | Key::Right | Key::Rewind | Key::FastForward => {
                self.pl_focus = PlFocus::Knob;
                if player.duration > 0.0 {
                    self.seek.duration = player.duration;
                }
                let now = self.t0.elapsed().as_millis() as u64;
                let dir = if matches!(k, Key::Left | Key::Rewind) { -1 } else { 1 };
                self.seek.step(dir, player.position, now);
                player.pause();
                self.seek_at = Some(Instant::now());
                self.show_overlay();
            }
            // (bolli mediaKey: Play only resumes, Pause only pauses, the play/pause key toggles; a pending seek is
            // committed by the keys that play, as OK commits it)
            Key::Play => {
                if let Some(to) = self.seek.commit() {
                    self.seek_to(to, player);
                    self.seek_at = None;
                } else if player.paused {
                    player.resume();
                }
                self.show_overlay();
            }
            Key::Pause => {
                if !player.paused {
                    player.pause();
                }
                self.show_overlay();
            }
            Key::PlayPause => {
                if let Some(to) = self.seek.commit() {
                    self.seek_to(to, player);
                    self.seek_at = None;
                } else if player.paused {
                    player.resume();
                } else {
                    player.pause();
                }
                self.show_overlay();
            }
            Key::Ok if !shown && self.seek.pending.is_none() && self.skip_muted_to().is_some() => self.skip_muted(player),
            Key::Ok => {
                if let Some(to) = self.seek.commit() {
                    self.seek_to(to, player);
                    self.seek_at = None;
                } else if !shown {
                    // the first press only shows the overlay
                } else if player.paused {
                    player.resume();
                } else {
                    player.pause();
                }
                self.show_overlay();
            }
            Key::Back if self.seek.pending.is_some() => {
                self.seek.commit();
                self.seek_at = None;
                player.resume();
            }
            Key::Back if shown && !player.paused => self.overlay_until = Instant::now(),
            Key::Back => self.leave_player(player),
            // The Channel Switcher (Settings) cycles live followed channels; a past broadcast or clip has none to cycle to.
            Key::ChannelUp | Key::ChannelDown => {}
        }
    }

    /// Where the muted stretch on offer ends, while its offer shows (not Twitch's or bolli's: Octane's own).
    pub(super) fn skip_muted_to(&self) -> Option<f64> {
        self.skip_muted.filter(|(_, until)| Instant::now() < *until).map(|(to, _)| to)
    }

    /// Goes to where the muted stretch on offer ends (its neighbours are joined: `hls::muted_ranges`); one that
    /// runs to the end of the video goes to its end, where Watch Again? asks.
    pub(super) fn skip_muted(&mut self, player: &mut Player) {
        if let Some(to) = self.skip_muted_to() {
            let end = if player.duration > 0.0 { (player.duration - 0.5).max(0.0) } else { to };
            player.seek(to.min(end));
            self.skip_muted = None;
        }
    }

    /// The player's keys for a live stream (and the chat line being written).
    pub(super) fn live_key(&mut self, k: Key, player: &mut Player, catalog: &Catalog) {
        let shown = Instant::now() < self.overlay_until;
        if self.prefs.channel_switcher && matches!(k, Key::ChannelUp | Key::ChannelDown) && self.compose.is_none() {
            let delta = if k == Key::ChannelUp { 1 } else { -1 };
            let cur = self.play_login();
            if let Some(next) = self.next_followed_card(&cur, delta) {
                crate::log(&format!("channel-switch: {cur} -> {} (delta {delta})", next.id));
                self.toast(&next.id);
                self.switch_live_card(next, player, catalog);
            } else if self.followed_live_cards().is_empty() && self.account.is_some() {
                self.ask_home(catalog);
                self.toast(tr("Loading followed channels…"));
            }
            return;
        }
        if k == Key::Back && !shown {
            self.leave_player(player);
            return;
        }
        if let Some((mut text, kb)) = self.compose.take() {
            // The TV's own keyboard (Stremio Origin search.c: SDL_StartTextInput): its letters come as text,
            // Enter (OK) sends, Backspace (Back) takes a letter off, Back with nothing written closes.
            let mut open = true;
            match k {
                Key::Ok => {
                    if let Some(c) = &self.chat {
                        c.send(&text);
                    }
                    open = false;
                }
                Key::Back if !text.is_empty() => {
                    text.pop();
                }
                Key::Back => open = false,
                _ => {}
            }
            if open {
                self.compose = Some((text, kb));
            } else {
                unsafe { crate::ffi::SDL_StopTextInput() };
            }
            self.show_overlay();
            return;
        }
        if self.menu_key(k, player) {
            self.send_follow(catalog);
            return;
        }
        match k {
            Key::Back if shown => self.overlay_until = Instant::now(),
            Key::Back => self.leave_player(player),
            // Bolli's live rewind: Left with the overlay hidden, or on the knob, goes back into the broadcast;
            // Up or Down with it hidden show it with focus on the knob.
            Key::Rewind => {
                self.show_overlay();
                self.rewind(player, catalog);
            }
            Key::Left if !shown || self.pl_focus == PlFocus::Knob => {
                self.show_overlay();
                self.rewind(player, catalog);
            }
            Key::Play | Key::Pause | Key::PlayPause | Key::FastForward => self.show_overlay(),
            Key::Right if shown && self.pl_focus == PlFocus::Knob => self.show_overlay(),
            Key::Up | Key::Down if !shown => {
                self.pl_focus = PlFocus::Knob;
                self.show_overlay();
            }
            _ if shown => self.pl_key(k, player, catalog),
            // (hidden: a key only shows the overlay)
            _ => self.show_overlay(),
        }
    }

    pub(super) fn open(&mut self, card: Card, player: &mut Player, catalog: &Catalog) {
        if self.background_animation() {
            self.orbs.push(OrbPush::Ok, 1.0);
        }
        let resumed = self.preserved.as_ref().is_some_and(|p| p.matches(&card, Instant::now()));
        if resumed && player.phase == Phase::Playing && player.media_id_present() {
            self.preserved = None;
            // Still loaded from backing out moments ago: resume it as it is, no reload (no fresh ad).
            let id = card.id.clone();
            let live = card.kind == Kind::Stream;
            self.record_last_stream(&card);
            self.back_to = self.screen;
            self.playing = Some(card);
            self.screen = Screen::Player;
            self.playing_kind_live = live;
            self.start_overlay();
            player.resume();
            if live {
                self.rewind_open(&id, catalog);
            }
            self.lift = 0.0;
            return;
        }
        match card.kind {
            Kind::Stream => {
                self.record_last_stream(&card);
                self.back_to = self.screen;
                self.play_live(&card.id, player, catalog);
                self.playing = Some(card);
                self.screen = Screen::Player;
                self.start_overlay();
            }
            Kind::Category => {
                self.cat_back = self.screen;
                self.cat_name = card.id.clone();
                self.cat_cards.clear();
                self.cat_focus = 0;
                self.cat_back_focus = false;
                self.cat_scroll = 0.0;
                self.loading = true;
                catalog.ask(Ask::Category(card.id));
                self.screen = Screen::Category;
            }
            Kind::Channel | Kind::Fav => self.open_profile(&card.id, catalog),
            // (Favorites Previews: the tile's playback goes on full screen)
            Kind::Video if self.screen == Screen::Favorites && self.preview.as_ref().is_some_and(|p| p.key == card.id) && self.take_preview(player, catalog) => {}
            Kind::Video | Kind::Clip => self.play_card(card, player, catalog),
        }
        self.lift = 0.0;
    }

    /// A past broadcast or clip: its address is asked on the worker, the player shows Loading meanwhile.
    pub(super) fn play_card(&mut self, card: Card, player: &mut Player, catalog: &Catalog) {
        if self.screen != Screen::Player && self.screen != Screen::Ended {
            self.back_to = self.screen;
        }
        self.preserved = None;
        player.prepare(&card.id);
        self.failed = None;
        self.noted = None;
        self.vod_q.clear();
        self.vod_rec = false;
        self.rw.behind = None;
        self.rw.start_at = None;
        self.rw.went_on = 0.0;
        self.playing_kind_live = false;
        self.ask_follow(&card.login, catalog);
        // The gate is asked first (the worker answers in order), the address meanwhile; it plays once the gate is passed.
        self.gating = Gating::Waiting(card.id.clone());
        catalog.ask(Ask::Gate(if card.kind == Kind::Clip { gate::Kind::Clip } else { gate::Kind::Vod }, card.id.clone()));
        catalog.ask(if card.kind == Kind::Clip {
            Ask::PlayClip(card.id.clone())
        } else {
            Ask::PlayVideo(card.id.clone(), catalog::VideoRequest::Watch(card.login.clone()))
        });
        self.seek = SeekTrack::new(card.length as f64);
        self.muted.clear();
        self.in_muted = false;
        self.skip_muted = None;
        self.seek_at = None;
        self.play_ready = None;
        self.kept_at = Instant::now();
        self.record_last_stream(&card);
        self.playing = Some(card);
        self.screen = Screen::Player;
        self.start_overlay();
    }

    /// Where the viewer is in a past broadcast, kept on the TV (bolli resume.ts).
    pub(super) fn keep_position(&mut self, player: &Player) {
        // (a live stream, or one rewound: where in its recording)
        if self.rw.behind.is_some() || self.playing.as_ref().is_some_and(|c| c.kind == Kind::Stream) {
            self.keep_live(player);
            return;
        }
        let Some(c) = self.playing.as_ref().filter(|c| c.kind == Kind::Video) else { return };
        if player.position <= 0.0 {
            return;
        }
        let len = if player.duration > 0.0 { player.duration } else { c.length as f64 };
        self.resume = vodplay::keep_position(&self.resume, &c.id, player.position, len);
        self.save_resume();
    }

    pub(super) fn save_resume(&self) {
        let _ = favcore::atomic_write_json(&self.data_dir, "resume.json", &self.resume);
    }

    /// Remembers what plays, so the next launch can return to it if Octane closes (Settings ›
    /// Resume Last Stream). Categories and channel pages have nothing to return to.
    pub(super) fn record_last_stream(&mut self, card: &Card) {
        if !self.prefs.resume_last_stream {
            return;
        }
        let rec = match card.kind {
            Kind::Stream => ot_core::laststream::LastStream::live(&card.id, &card.title, &card.image),
            Kind::Video => ot_core::laststream::LastStream {
                kind: ot_core::laststream::LastKind::Video,
                id: card.id.clone(),
                login: card.login.clone(),
                title: card.title.clone(),
                image: card.image.clone(),
            },
            Kind::Clip => ot_core::laststream::LastStream {
                kind: ot_core::laststream::LastKind::Clip,
                id: card.id.clone(),
                login: card.login.clone(),
                title: card.title.clone(),
                image: card.image.clone(),
            },
            _ => return,
        };
        if rec.save(&self.data_dir).is_ok() {
            self.last_stream = Some(rec);
        }
    }

    /// Forgets what plays: the viewer left the player, the stream ended or failed, or the
    /// account changed. The next launch then starts on the Start Page, as before.
    pub(super) fn clear_last_stream(&mut self) {
        if self.last_stream.take().is_some() {
            let _ = ot_core::laststream::LastStream::clear(&self.data_dir);
        }
    }

    /// A live channel: its session is built at once and the picture waits for Twitch's content gate (bolli player.ts
    /// prefetches the session while the gate shows).
    pub(super) fn play_live(&mut self, login: &str, player: &mut Player, catalog: &Catalog) {
        self.muted.clear();
        self.in_muted = false;
        self.skip_muted = None;
        self.preserved = None;
        self.auto_next_from = None;
        self.end_advance_for = None;
        self.end_advance_at = None;
        self.end_retried = false;
        self.raid_answer = None;
        self.play_ready = None;
        self.failed = None;
        // The chosen quality applies to every new stream (a stream left at 1080p for a 1440p's
        // break, or a Settings change since the last stream, must not leave the old ceiling).
        self.stalls.reset_high();
        self.stalls.outage_notice = Default::default();
        player.proxy.set_max_height(self.effective_max_height());
        self.stalls.wd.reset_for_channel();
        player.play(login);
        player.hold = true;
        self.noted = None;
        self.playing_kind_live = true;
        self.rewind_open(login, catalog);
        self.ask_follow(login, catalog);
        self.gating = Gating::Waiting(login.to_string());
        catalog.ask(Ask::Gate(gate::Kind::Live, login.to_string()));
    }

    /// The channel of what plays.
    pub(super) fn play_login(&self) -> String {
        self.playing.as_ref().map(|c| if c.login.is_empty() { c.id.clone() } else { c.login.clone() }).unwrap_or_default()
    }

    /// Signed in: whether the account follows the channel about to play (the player's Follow button).
    pub(super) fn ask_follow(&mut self, login: &str, catalog: &Catalog) {
        self.unf_box = None;
        self.clip_video = None;
        // bolli player.ts: a live player opens with focus on the avatar, a video's on its track.
        self.pl_focus = if self.playing_kind_live { PlFocus::Avatar } else { PlFocus::Knob };
        // (none remembered yet: the row is entered at its first button, bolli focus.ts enter)
        self.ov_btn_set = false;
        if self.pl_channel.as_ref().is_none_or(|c| !c.login.eq_ignore_ascii_case(login)) {
            self.pl_channel = None;
            self.pl_follow = None;
            if !login.is_empty() {
                catalog.ask(Ask::IsFollowing(login.to_string()));
            }
        } else if self.pl_follow.as_ref().is_none_or(|(l, _)| !l.eq_ignore_ascii_case(login)) && self.account.is_some() {
            self.pl_follow = None;
            catalog.ask(Ask::IsFollowing(login.to_string()));
        }
    }

    pub(super) fn auto_max(&self) -> bool {
        self.prefs.remembered_quality.is_some_and(|q| q.is_auto_max())
    }

    pub(super) fn fixed_quality(&self) -> Option<u32> {
        self.prefs.remembered_quality.filter(|q| !q.is_auto_max()).map(|q| q.height)
    }

    /// A channel launch can start the proxy before the first tick. Read the saved
    /// choice directly, including Auto (max)'s u32::MAX ceiling. Only Auto adapts.
    pub(super) fn effective_max_height(&self) -> u32 {
        self.prefs.remembered_quality.map(|q| q.height).or(self.stalls.cap).unwrap_or(1080)
    }

    /// The qualities of what plays, best first (name, height), and the name of the one playing.
    pub(super) fn quality_list(&self, player: &Player) -> (Vec<(String, u32)>, String) {
        if self.playing.as_ref().is_some_and(|c| c.kind == Kind::Stream) {
            return player.proxy.qualities();
        }
        let qs: Vec<(String, u32)> = self.vod_q.iter().map(|q| (q.0.clone(), q.1)).collect();
        (qs, self.playing_quality(player))
    }

    pub(super) fn playing_quality(&self, player: &Player) -> String {
        if self.playing.as_ref().is_some_and(|c| c.kind == Kind::Stream) {
            return player.proxy.current_quality();
        }
        if self.auto_max() {
            self.vod_q.first().map(|q| q.0.clone()).unwrap_or_else(|| "Auto".into())
        } else {
            self.fixed_quality().and_then(|h| self.vod_q.iter().find(|q| q.1 <= h)).map(|q| q.0.clone()).unwrap_or_else(|| "Auto".into())
        }
    }

    /// A past broadcast's address for the quality chosen: the best not above it, else its master playlist (Auto).
    /// One still recording plays a quality's own playlist through the local proxy, which adds its end (Auto: the
    /// best).
    pub(super) fn vod_url(&self, player: &Player) -> String {
        // (Auto: the best, or under the run's ceiling after stalls; Auto (max): always the best)
        let pick = if self.auto_max() {
            self.vod_q.first()
        } else {
            self.fixed_quality().or(self.stalls.cap).and_then(|h| self.vod_q.iter().find(|q| q.1 <= h))
        };
        if self.vod_rec {
            if let Some(q) = pick.or(self.vod_q.first()) {
                return player.proxy.vod_url(&q.2);
            }
        }
        match pick {
            Some(q) => q.2.clone(),
            None => self.vod_master.clone(),
        }
    }

    /// The options page's rows for what plays (bolli options.ts): Chat Settings with a chat, Report Video for a past
    /// broadcast, Report Channel, Not interested in this channel?
    pub(super) fn opt_rows(&self) -> Vec<Opt> {
        let mut v = Vec::new();
        let kind = self.playing.as_ref().map(|c| c.kind.clone()).unwrap_or_default();
        if self.chat_on && kind != Kind::Clip {
            v.push(Opt::ChatSettings);
        }
        if kind == Kind::Video {
            v.push(Opt::ReportVideo);
        }
        v.push(Opt::ReportChannel);
        v.push(Opt::NotInterested);
        v
    }

    pub(super) fn opt_text(o: Opt) -> (&'static str, &'static str) {
        match o {
            Opt::ChatSettings => (tr("Chat Settings"), tr("Where the chat shows and how it looks")),
            Opt::ReportVideo => (tr("Report Video"), tr("Is this video violating ToS? Tell us about it!")),
            Opt::ReportChannel => (tr("Report Channel"), tr("Is this channel violating ToS? Tell us about it!")),
            Opt::NotInterested => (tr("Not interested in this channel?"), tr("We won't recommend it to you anymore")),
        }
    }

    /// The options page's keys: Up/Down along the rows (Up from the first: Go Back), OK, Back to the player.
    pub(super) fn options_key(&mut self, k: Key, player: &mut Player) {
        let rows = self.opt_rows();
        match (self.opt_focus, k) {
            (Some(0), Key::Up) => self.opt_focus = None,
            (Some(i), Key::Up) => self.opt_focus = Some(i - 1),
            (Some(i), Key::Down) if i + 1 < rows.len() => self.opt_focus = Some(i + 1),
            (None, Key::Down) => self.opt_focus = Some(0),
            (None, Key::Ok) | (_, Key::Back) => self.back_to_player(player),
            (Some(i), Key::Ok) => match rows.get(i).copied() {
                None => {}
                Some(Opt::ChatSettings) => {
                    // bolli: back to the player, the chat's settings over it.
                    self.back_to_player(player);
                    self.chatset_back = Screen::Player;
                    self.chatset = Some(crate::chatset::ChatSettings::open());
                    self.screen = Screen::ChatSettings;
                }
                Some(Opt::ReportVideo) => {
                    let id = self.playing.as_ref().map(|c| c.id.clone()).unwrap_or_default();
                    self.open_qr(tr("Report Video?"), tr("Scan the QR code to report this video using the Twitch mobile app, or visit the URL in your desktop browser"), &format!("https://www.twitch.tv/videos/{id}"));
                }
                Some(Opt::ReportChannel) => {
                    let login = self.play_login();
                    self.open_qr(tr("Report Channel?"), tr("Scan the QR code to open the reporting flow on your mobile device"), &format!("https://www.twitch.tv/{login}/report"));
                }
                Some(Opt::NotInterested) => {
                    if self.account.is_none() {
                        // bolli askNotInterested: a guest signs in first.
                        self.keep_position(player);
                        self.clear_last_stream();
                        player.stop();
                        self.playing = None;
                        self.opt_paused = false;
                        self.screen = Screen::SignIn;
                        self.sign_code = None;
                        self.sign_error = None;
                        self.signin = Some(signin::SignIn::start());
                    } else if self.pl_channel.is_some() {
                        self.ni_focus = 0;
                        self.screen = Screen::NotInterested;
                    }
                }
            },
            _ => {}
        }
    }

    pub(super) fn back_to_player(&mut self, player: &mut Player) {
        if std::mem::take(&mut self.opt_paused) {
            player.resume();
        }
        self.screen = Screen::Player;
        self.show_overlay();
    }

    pub(super) fn open_qr(&mut self, title: &str, text: &str, url: &str) {
        if let Ok(q) = qrcodegen::QrCode::encode_text(url, qrcodegen::QrCodeEcc::Medium) {
            self.qr_page = Some((title.into(), text.into(), url.into(), q));
            self.screen = Screen::Qr;
        }
    }

    /// A Follow or Unfollow pressed in the player goes to Twitch (its answer updates the button and says so).
    pub(super) fn send_follow(&mut self, catalog: &Catalog) {
        if let Some((login, on)) = self.follow_ask.take() {
            crate::log(&format!("player: {} {login}", if on { "follow" } else { "unfollow" }));
            catalog.ask(Ask::Follow(login, on));
        }
    }

    /// How the chat looks and where it goes (Settings › Live Chat: bolli chat-choice.ts).
    pub(super) fn chat_look(&self) -> Look {
        Look::of(&self.prefs, None)
    }

    /// Where the picture goes with the chat shown: in the room the chat leaves it, 16:9 in its middle (bolli
    /// chat-choice.ts `video`); over the video, or zoomed past the screen (a strip's Fill), the whole screen.
    pub(super) fn video_rect(&self) -> Rect {
        self.video_rect_for(self.chat.is_some().then(|| self.chat_look()).as_ref())
    }

    pub(super) fn video_rect_for(&self, look: Option<&Look>) -> Rect {
        let Some(look) = look else { return Rect::new(0.0, 0.0, W, H) };
        let v = look.layout.video;
        if look.over || v.y < 0.0 || v.y + v.h > H {
            return Rect::new(0.0, 0.0, W, H);
        }
        let w = v.w.min(v.h * 16.0 / 9.0);
        let h = w * 9.0 / 16.0;
        Rect::new((v.x + (v.w - w) / 2.0).round(), (v.y + (v.h - h) / 2.0).round(), w.round(), h.round())
    }

    pub(super) fn break_picture(&self, player: &Player) -> BreakPicture {
        if self.screen != Screen::Player || self.gating != Gating::Open ||
            !self.playing.as_ref().is_some_and(|c| c.kind == Kind::Stream && c.id.eq_ignore_ascii_case(&player.login)) {
            return BreakPicture::Off;
        }
        match player.break_picture() {
            // Never mask a full-screen source if the TV cannot move its video plane.
            BreakPicture::Small if !crate::plane::can_position() => BreakPicture::Backup,
            picture => picture,
        }
    }

    /// Both the native plane and the transparent cutout use this same rectangle.
    pub(super) fn small_video(v: Rect) -> Rect {
        let units = (v.w * 0.55 / 16.0).min(v.h * 0.55 / 9.0).min(48.0).floor();
        let (w, h) = (16.0 * units, 9.0 * units);
        Rect::new((v.x + (v.w - w) * 0.5).round(), (v.y + (v.h - h) * 0.45).round(), w, h)
    }

    pub(super) fn place_video(&self, player: &Player) {
        let mut v = self.video_rect();
        if self.break_picture(player) == BreakPicture::Small {
            v = Self::small_video(v);
        }
        crate::plane::set(v.x as i32, v.y as i32, v.w as i32, v.h as i32);
    }

    /// The gate's answer for what plays: it plays, or Twitch's gate shows (bolli player.ts decideGate, gateModel).
    pub(super) fn decide_gate(&mut self, id: String, g: Option<GateInfo>, player: &mut Player) {
        if self.gating != Gating::Waiting(id.clone()) || !self.playing.as_ref().is_some_and(|c| c.id == id) {
            crate::log(&format!("gate: answer for {id} ignored (gating open={} playing={})", self.gating == Gating::Open, self.playing.as_ref().map(|c| c.id.as_str()).unwrap_or("none")));
            return;
        }
        if self.playing_kind_live && matches!(player.phase, Phase::Ended | Phase::Failed) {
            // Terminal live state belongs to Auto-Next or the playback failure prompt.
            self.gating = Gating::Open;
            return;
        }
        // Not asked (the network): it plays, and Twitch's refusal, if any, comes from the playback.
        let g = g.unwrap_or_default();
        let login = self.play_login();
        if gate::passes(&g, self.prefs.mature_warning, self.gate_ok.contains(&login.to_lowercase())) {
            crate::log(&format!("gate: {login} passed"));
            self.gating = Gating::Open;
            player.hold = false;
            return;
        }
        crate::log(&format!("gate: {login}: {} {:?}", if g.restricted { "restricted" } else { "mature" }, g.gate));
        let m = gate::gate_model(&g, &login);
        let lines = [(m.strong, true), (m.labels, false), (m.bottom, false)].into_iter().filter(|l| !l.0.is_empty()).collect();
        let buttons = m
            .buttons
            .into_iter()
            .map(|(label, b)| {
                let a = match b {
                    gate::Button::StartWatching | gate::Button::WatchAnyway => Act::Pass,
                    gate::Button::SignIn => Act::SignIn,
                    gate::Button::GoHome => Act::Home,
                };
                (label, a)
            })
            .collect();
        self.gating = Gating::Shown(login);
        self.enter_prompt(Prompt { title: m.title, lines, buttons, focus: 0, no_art: true });
    }

    /// What plays cannot play: Twitch's words for why (bolli player.ts failed).
    pub(super) fn show_failure(&mut self, f: Failure, watch_live: bool, player: &mut Player) {
        if self.recording_failed(player) {
            return;
        }
        self.clear_last_stream();
        player.stop();
        let live = self.playing.as_ref().is_some_and(|c| c.kind == Kind::Stream);
        let name = self.play_login();
        if live && f == Failure::Offline {
            self.show_stream_ended_prompt(&name);
            return;
        }
        let (mut title, mut lines, reload) = gate::failure_prompt(f, live, &name);
        let mut buttons = Vec::new();
        if watch_live {
            if f == Failure::SubOnly {
                lines.push("You can also try watching the live stream.".into());
            } else {
                title = "This broadcast is still live";
                lines = vec!["The recording could not be played. You can watch the live stream now.".into()];
            }
            buttons.push(("Watch Live".into(), Act::WatchLive));
        }
        if f == Failure::SignInRequired || (live && f == Failure::SubOnly && self.account.is_none()) {
            buttons.push((tr("Sign In").to_string(), Act::SignIn));
        }
        if reload {
            buttons.push((tr("Reload").to_string(), Act::Reload));
        }
        buttons.push((tr("Go Back").to_string(), Act::Back));
        self.enter_prompt(Prompt { title: title.into(), lines: lines.into_iter().map(|l| (l, false)).collect(), buttons, focus: 0, no_art: false });
    }

    pub(super) fn close_chat_input(&mut self) {
        if self.compose.take().is_some() {
            unsafe { crate::ffi::SDL_StopTextInput() };
        }
    }

    pub(super) fn leave_player(&mut self, player: &mut Player) {
        self.close_chat_input();
        self.keep_position(player);
        self.stalls.wd.reset_for_channel();
        // Leaving while a raid check for the stream that just ended is pending: never switch back in.
        self.end_advance_for = None;
        self.end_advance_at = None;
        self.end_retried = false;
        self.auto_next_from = None;
        self.rw.behind = None;
        if !self.give_back_preview(player) {
            self.stop_or_preserve(player);
        }
        self.screen = self.back_to;
        self.playing = None;
        if self.background_animation() {
            self.orbs.push(OrbPush::Back, 1.0);
        }
    }
}
