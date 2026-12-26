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
            Key::Up | Key::Down if self.seek.pending.is_none() => self.pl_key(k, player, catalog),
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
            Key::Back => self.back_out(player),
            _ => self.show_overlay(),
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
        if k == Key::Back && !shown {
            self.back_out(player);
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
            Key::Back => self.back_out(player),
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
        self.orbs.push(OrbPush::Ok, 1.0);
        match card.kind {
            Kind::Stream => {
                self.close_pip(player, None);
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
        self.close_pip(player, None);
        if self.screen != Screen::Player && self.screen != Screen::Ended {
            self.back_to = self.screen;
        }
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
            Ask::PlayVideo(card.id.clone(), Some(card.login.clone()))
        });
        self.seek = SeekTrack::new(card.length as f64);
        self.muted.clear();
        self.in_muted = false;
        self.skip_muted = None;
        self.seek_at = None;
        self.play_ready = None;
        self.kept_at = Instant::now();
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

    /// A live channel: its session is built at once and the picture waits for Twitch's content gate (bolli player.ts
    /// prefetches the session while the gate shows).
    pub(super) fn play_live(&mut self, login: &str, player: &mut Player, catalog: &Catalog) {
        self.play_ready = None;
        self.failed = None;
        // (a stream left at 1080p for a 1440p's break: the next one starts at the quality chosen)
        if self.stalls.high.clear() {
            player.proxy.set_max_height(self.qpick.or(self.stalls.cap).unwrap_or(1080));
        }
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

    /// The qualities of what plays, best first (name, height), and the name of the one playing.
    pub(super) fn quality_list(&self, player: &Player) -> (Vec<(String, u32)>, String) {
        if self.playing.as_ref().is_some_and(|c| c.kind == Kind::Stream) {
            return player.proxy.qualities();
        }
        let qs: Vec<(String, u32)> = self.vod_q.iter().map(|q| (q.0.clone(), q.1)).collect();
        let now = self.qpick.and_then(|h| self.vod_q.iter().find(|q| q.1 <= h)).map(|q| q.0.clone()).unwrap_or_else(|| "Auto".into());
        (qs, now)
    }

    /// A past broadcast's address for the quality chosen: the best not above it, else its master playlist (Auto).
    /// One still recording plays a quality's own playlist through the local proxy, which adds its end (Auto: the
    /// best).
    pub(super) fn vod_url(&self, player: &Player) -> String {
        // (Auto: the best, or under the run's ceiling after stalls)
        let pick = self.qpick.or(self.stalls.cap).and_then(|h| self.vod_q.iter().find(|q| q.1 <= h));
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
        if (kind == Kind::Video && !self.vod_rec) || kind == Kind::Clip {
            v.push(Opt::Download);
        }
        v.push(Opt::ReportChannel);
        v.push(Opt::NotInterested);
        v
    }

    pub(super) fn opt_text(o: Opt) -> (&'static str, &'static str) {
        match o {
            Opt::ChatSettings => (tr("Chat Settings"), tr("Where the chat shows and how it looks")),
            Opt::ReportVideo => (tr("Report Video"), tr("Is this video violating ToS? Tell us about it!")),
            Opt::Download => (tr("Download to Your Phone"), tr("Get this video on your phone, straight from Twitch")),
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
                    self.open_qr(
                        tr("Report Video?"),
                        tr("Scan the QR code to report this video using the Twitch mobile app, or visit the URL in your desktop browser"),
                        &format!("https://www.twitch.tv/videos/{id}"),
                        Screen::Options,
                    );
                }
                Some(Opt::Download) => {
                    let target = self.playing.as_ref().and_then(|c| match c.kind {
                        Kind::Video => Some(ot_core::dlserve::Target::Video(c.id.clone())),
                        Kind::Clip => Some(ot_core::dlserve::Target::Clip(c.id.clone())),
                        _ => None,
                    });
                    if target.is_some() {
                        self.start_dl(target);
                    }
                }
                Some(Opt::ReportChannel) => {
                    let login = self.play_login();
                    self.open_qr(
                        tr("Report Channel?"),
                        tr("Scan the QR code to open the reporting flow on your mobile device"),
                        &format!("https://www.twitch.tv/{login}/report"),
                        Screen::Options,
                    );
                }
                Some(Opt::NotInterested) => {
                    if self.account.is_none() {
                        // bolli askNotInterested: a guest signs in first.
                        self.keep_position(player);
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

    pub(super) fn open_qr(&mut self, title: &str, text: &str, url: &str, back: Screen) {
        if let Ok(q) = qrcodegen::QrCode::encode_text(url, qrcodegen::QrCodeEcc::Medium) {
            self.qr_page = Some((title.into(), text.into(), url.into(), q));
            self.qr_back = back;
            self.screen = Screen::Qr;
        }
    }

    /// Starts the ephemeral LAN download server and opens its QR page (Settings or player Options).
    pub(super) fn start_dl(&mut self, target: Option<ot_core::dlserve::Target>) {
        if ot_core::dlserve::local_ip().is_none() {
            self.toast(tr("This TV isn't on a local network."));
            return;
        }
        let dl_log: ot_core::server::Log = std::sync::Arc::new(|s| crate::log(s));
        let srv = match ot_core::dlserve::DlServer::start(self.auth_token.clone(), Duration::from_secs(600), dl_log) {
            Ok(s) => s,
            Err(e) => {
                crate::log(&format!("dl: start error: {e:#}"));
                self.toast(tr("The download page couldn't start."));
                return;
            }
        };
        let url = match &target {
            Some(ot_core::dlserve::Target::Video(id)) => format!("{}v/{id}", srv.url),
            Some(ot_core::dlserve::Target::Clip(slug)) => format!("{}c/{slug}", srv.url),
            None => srv.url.clone(),
        };
        self.dl = Some(srv);
        match target {
            None => self.open_qr(
                tr("Download a Video"),
                tr("Scan the QR code with a phone on this TV's network, then paste a Twitch video or clip link."),
                &url,
                Screen::Settings,
            ),
            Some(_) => self.open_qr(
                tr("Download to Your Phone"),
                tr("Scan the QR code with a phone on this TV's network. Keep this page open while a single file downloads."),
                &url,
                Screen::Options,
            ),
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
        if self.pip.is_some() && self.screen != Screen::Player {
            return if self.pip_visible() {
                Rect::new(PIP_RECT.0, PIP_RECT.1, PIP_RECT.2, PIP_RECT.3)
            } else {
                // Hidden behind QR/News/ChatSettings/Ended: keep audio running under a 1x1 plane.
                Rect::new(0.0, 0.0, 1.0, 1.0)
            };
        }
        let look = self.chat_look();
        let v = look.layout.video;
        if self.chat.is_none() || look.over || v.y < 0.0 || v.y + v.h > H {
            return Rect::new(0.0, 0.0, W, H);
        }
        let w = v.w.min(v.h * 16.0 / 9.0);
        let h = w * 9.0 / 16.0;
        Rect::new((v.x + (v.w - w) / 2.0).round(), (v.y + (v.h - h) / 2.0).round(), w.round(), h.round())
    }

    /// Integer 16:9 units keep the native plane and its transparent
    /// opening aligned, also with chat beside or above the picture.
    pub(super) fn small_video(v: Rect) -> Rect {
        let units = (v.w * 0.55 / 16.0).min(v.h * 0.55 / 9.0).min(48.0).floor();
        let (w, h) = (16.0 * units, 9.0 * units);
        Rect::new((v.x + (v.w - w) * 0.5).round(), (v.y + (v.h - h) * 0.45).round(), w, h)
    }

    fn player_picture(&self, player: &Player) -> BreakPicture {
        if self.screen != Screen::Player || self.pip.is_some() || self.gating != Gating::Open
            || !self.playing.as_ref().is_some_and(|c| c.kind == Kind::Stream && c.id.eq_ignore_ascii_case(&player.login))
        {
            return BreakPicture::None;
        }
        match player.break_picture() {
            BreakPicture::Video { .. } if !crate::plane::available() => BreakPicture::Video { small: false },
            picture => picture,
        }
    }

    pub(super) fn place_video(&mut self, player: &Player) {
        self.break_picture = self.player_picture(player);
        if self.pip.is_none() && self.place_preview() {
            return;
        }
        let mut v = self.video_rect();
        if self.break_picture == (BreakPicture::Video { small: true }) {
            v = Self::small_video(v);
        }
        crate::plane::set(v.x as i32, v.y as i32, v.w as i32, v.h as i32);
    }

    /// The gate's answer for what plays: it plays, or Twitch's gate shows (bolli player.ts decideGate, gateModel).
    pub(super) fn decide_gate(&mut self, id: String, g: Option<GateInfo>, player: &mut Player) {
        if self.gating != Gating::Waiting(id.clone()) || !self.playing.as_ref().is_some_and(|c| c.id == id) {
            return;
        }
        // Not asked (the network): it plays, and Twitch's refusal, if any, comes from the playback.
        let g = g.unwrap_or_default();
        let login = self.play_login();
        if gate::passes(&g, self.prefs.mature_warning, self.gate_ok.contains(&login.to_lowercase())) {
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
        if self.pip.is_some() {
            let live = self.playing.as_ref().is_some_and(|c| c.kind == Kind::Stream);
            let name = self.play_login();
            let msg = if live && f == Failure::Offline {
                tr("This stream has ended.")
            } else {
                gate::failure_prompt(f, live, &name).0
            };
            self.close_pip(player, Some(msg));
            return;
        }
        player.stop();
        let live = self.playing.as_ref().is_some_and(|c| c.kind == Kind::Stream);
        let name = self.play_login();
        if live && f == Failure::Offline {
            self.show_prompt(tr("This stream has ended."), &trf("{0} is offline now.", &[&name]), vec![(trf("Go to {0}'s profile", &[&name]), Act::Profile), (tr("Go to home").into(), Act::Home)]);
            return;
        }
        let (mut title, mut lines, reload) = gate::failure_prompt(f, live, &name);
        let mut buttons = Vec::new();
        if watch_live {
            if f == Failure::SubOnly {
                lines.push(tr("You can also try watching the live stream.").into());
            } else {
                title = tr("This broadcast is still live");
                lines = vec![tr("The recording could not be played. You can watch the live stream now.").into()];
            }
            buttons.push((tr("Watch Live").into(), Act::WatchLive));
        }
        if reload {
            buttons.push((tr("Reload").to_string(), Act::Reload));
        }
        buttons.push((tr("Go Back").to_string(), Act::Back));
        self.enter_prompt(Prompt { title: title.into(), lines: lines.into_iter().map(|l| (l, false)).collect(), buttons, focus: 0, no_art: false });
    }

    /// Shrinks the active playback into the in-app PiP mini-player and returns to `back_to`.
    pub(super) fn enter_pip(&mut self) {
        self.close_chat_input();
        self.chat = None;
        self.qmenu = None;
        self.unf_box = None;
        self.skip_muted = None;
        let from = if self.back_to == Screen::Player { Screen::Home } else { self.back_to };
        self.pip = Some(PipState { from });
        self.screen = from;
        self.orbs.push(OrbPush::Back, 1.0);
    }

    /// Restores the in-app PiP mini-player back to full-screen `Screen::Player`.
    pub(super) fn leave_pip_to_player(&mut self) {
        if self.pip.take().is_some() {
            let menu_len = self.menu_items().len();
            if self.menu > menu_len {
                self.menu = menu_len;
            }
            self.screen = Screen::Player;
            self.show_overlay();
        }
    }

    /// Stops and closes the in-app PiP mini-player without changing `self.screen`.
    pub(super) fn close_pip(&mut self, player: &mut Player, toast: Option<&str>) {
        if self.pip.is_none() {
            return;
        }
        self.keep_position(player);
        self.stalls.wd.reset_for_channel();
        self.rw.behind = None;
        player.stop();
        self.pip = None;
        self.playing = None;
        let menu_len = self.menu_items().len();
        if self.menu > menu_len {
            self.menu = menu_len;
        }
        crate::plane::full();
        if let Some(msg) = toast {
            self.toast(msg);
        }
    }

    /// The Back key's way out of a player: into the mini-player when Settings' PiP on Back is on (and this TV has the
    /// video plane), else out of it.
    pub(super) fn back_out(&mut self, player: &mut Player) {
        if self.prefs.pip_on_back && crate::plane::available() && self.playing.is_some() && self.gating == Gating::Open {
            self.enter_pip();
        } else {
            self.leave_player(player);
        }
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
        self.rw.behind = None;
        if !self.give_back_preview(player) {
            player.stop();
        }
        self.screen = self.back_to;
        self.playing = None;
        self.orbs.push(OrbPush::Back, 1.0);
    }
}

#[test]
fn small_video_fits_the_chat_adjusted_picture() {
    let whole = Rect::new(0.0, 0.0, W, H);
    assert_eq!(App::small_video(whole), Rect::new(576.0, 292.0, 768.0, 432.0));
    for v in [whole, Rect::new(480.0, 135.0, 1440.0, 810.0), Rect::new(264.0, 288.0, 1392.0, 783.0)] {
        let p = App::small_video(v);
        assert!(p.x >= v.x && p.y >= v.y && p.x + p.w <= v.x + v.w && p.y + p.h <= v.y + v.h);
        assert_eq!(p.w * 9.0, p.h * 16.0);
        assert!(p.w <= 768.0 && p.h <= 432.0 && p.w <= 0.55 * v.w && p.h <= 0.55 * v.h);
    }
}
