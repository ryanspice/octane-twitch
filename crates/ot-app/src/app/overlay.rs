//! Player overlay buttons, navigation and menus (bolli player.ts `LINKS`, quality.ts, follow.ts).

use super::*;

enum OvLook {
    Icon(Icon),
    Text(String),
}

impl App {
    /// The overlay's buttons for what plays (bolli player.ts LINKS): Follow (signed in, once known), then for a live
    /// stream quality, the chat button and Chat (writing), for a past broadcast quality and the chat button.
    pub(super) fn ov_buttons(&self) -> Vec<OvBtn> {
        let Some(c) = self.playing.as_ref() else { return Vec::new() };
        let mut v = Vec::new();
        // Follow only while not following: unfollowing lives on the channel page's popup, not the player.
        let follow = self.account.is_some() && self.pl_follow.as_ref().is_some_and(|(l, f)| !*f && l.eq_ignore_ascii_case(&self.play_login()));
        if c.kind == Kind::Clip {
            // bolli LINKS.clip: Watch Full Video (when the clip has its broadcast), the options, Follow.
            if self.clip_video.is_some() {
                v.push(OvBtn::Full);
            }
            v.push(OvBtn::Options);
            if follow {
                v.push(OvBtn::Follow);
            }
            return v;
        }
        if follow {
            v.push(OvBtn::Follow);
        }
        match c.kind {
            Kind::Stream => {
                v.push(OvBtn::Quality);
                v.push(OvBtn::Chat);
                if self.chat.is_some() {
                    v.push(OvBtn::Say);
                }
                v.push(OvBtn::Options);
            }
            Kind::Video => {
                if !self.vod_q.is_empty() {
                    v.push(OvBtn::Quality);
                }
                v.push(OvBtn::Chat);
                v.push(OvBtn::Options);
            }
            _ => {}
        }
        v
    }

    /// OK on one of the overlay's buttons.
    pub(super) fn press_ov(&mut self, b: OvBtn, player: &mut Player) {
        self.show_overlay();
        match b {
            OvBtn::Full => self.want_full = true,
            OvBtn::Options => {
                // bolli options.ts: the player stays under it; a video waits paused.
                if self.playing.as_ref().is_some_and(|c| c.kind != Kind::Stream) && !player.paused {
                    player.pause();
                    self.opt_paused = true;
                }
                self.opt_focus = Some(0);
                self.screen = Screen::Options;
            }
            OvBtn::Say => match self.chat.as_ref().and_then(|c| c.can_send) {
                Some(true) => {
                    self.compose = Some((String::new(), (0, 0)));
                    unsafe { crate::ffi::SDL_StartTextInput() };
                }
                Some(false) if self.account.is_some() => self.toast(tr("Sign out and in again on this TV to chat from it")),
                Some(false) => self.toast(tr("Sign in to chat")),
                None => self.toast(tr("Joining the chat…")),
            },
            OvBtn::Quality => {
                let (qs, _) = self.quality_list(player);
                crate::log(&format!("quality menu: {} qualities", qs.len()));
                if !qs.is_empty() {
                    let at = if self.qauto_max {
                        1
                    } else {
                        self.qpick.and_then(|h| qs.iter().position(|q| q.1 == h)).map(|i| i + 2).unwrap_or(0)
                    };
                    self.qmenu = Some(at);
                }
            }
            OvBtn::Chat => {
                // The chat button (bolli chat-choice.ts): shows or hides the chat, kept for every player.
                self.chat_on = !self.chat_on;
                self.prefs.chat_shown = self.chat_on;
                let _ = self.prefs.save(&self.data_dir);
            }
            OvBtn::Follow => {
                // bolli follow.ts: Follow at once, Unfollow asks first.
                match self.pl_follow.as_ref() {
                    Some((_, true)) => self.unf_box = Some(0),
                    Some((login, false)) => self.follow_ask = Some((login.clone(), true)),
                    None => {}
                }
            }
        }
    }

    /// An arrow or OK with the overlay shown and focus off a video's track (bolli player.ts LINKS, as Twitch's TV app
    /// moves it): spatial order like a web page — Go Back at the top-left, down the left edge to the avatar and
    /// the track, right across the buttons to the gear; from the track, Up to the gear and Down back to Go Back.
    pub(super) fn pl_key(&mut self, k: Key, player: &mut Player, catalog: &Catalog) {
        self.show_overlay();
        let btns = self.ov_buttons();
        if !self.ov_btn_set || !btns.contains(&self.ov_btn) {
            self.ov_btn = btns.first().copied().unwrap_or(OvBtn::Chat);
            self.ov_btn_set = true;
        }
        let at = btns.iter().position(|b| *b == self.ov_btn).unwrap_or(0);
        match (self.pl_focus, k) {
            // Down the left edge (Back, then the avatar, then the track), Right across to the buttons.
            (PlFocus::Back, Key::Down) => self.pl_focus = PlFocus::Avatar,
            (PlFocus::Back, Key::Right) if !btns.is_empty() => {
                self.pl_focus = PlFocus::Btn;
                self.ov_btn = btns[0];
                self.ov_btn_set = true;
            }
            (PlFocus::Back, Key::Ok) => self.leave_player(player),
            // From the track: Up to the gear, Down to Go Back at the top.
            (PlFocus::Knob, Key::Up) => {
                self.pl_focus = PlFocus::Btn;
                self.ov_btn = OvBtn::Options;
                self.ov_btn_set = true;
            }
            (PlFocus::Knob, Key::Down) => self.pl_focus = PlFocus::Back,
            (PlFocus::Avatar, Key::Up) => self.pl_focus = PlFocus::Back,
            (PlFocus::Avatar, Key::Down) => self.pl_focus = PlFocus::Knob,
            (PlFocus::Avatar, Key::Right) if !btns.is_empty() => {
                self.pl_focus = PlFocus::Btn;
                self.ov_btn = btns[0];
                self.ov_btn_set = true;
            }
            (PlFocus::Avatar, Key::Ok) => {
                // The profile details open over the video (like Options): playback carries on
                // underneath, and closing them (Back) returns straight to the video, no reload.
                let login = self.play_login();
                self.ch_login = login.clone();
                self.channel = None;
                self.pp_focus = if self.pp_follow_shown() { 1 } else { 0 };
                catalog.ask(Ask::Channel(login));
                self.screen = Screen::PlayerProfile;
            }
            (PlFocus::Btn, Key::Down) => self.pl_focus = PlFocus::Knob,
            (PlFocus::Btn, Key::Up) => self.pl_focus = PlFocus::Back,
            (PlFocus::Btn, Key::Left) if at == 0 => self.pl_focus = PlFocus::Avatar,
            (PlFocus::Btn, Key::Left) => self.ov_btn = btns[at - 1],
            (PlFocus::Btn, Key::Right) if at + 1 < btns.len() => self.ov_btn = btns[at + 1],
            (PlFocus::Btn, Key::Ok) if !btns.is_empty() => self.press_ov(btns[at], player),
            _ => {}
        }
        self.send_follow(catalog);
        if std::mem::take(&mut self.want_full) {
            if let (Some((id, at)), Some(c)) = (self.clip_video.clone(), self.playing.clone()) {
                // bolli watchFull: the clip's broadcast from where the clip starts.
                let login = self.pl_channel.as_ref().map(|p| p.login.clone()).filter(|l| !l.is_empty()).unwrap_or(c.login.clone());
                let card = Card { kind: Kind::Video, id, login, position: Some(at), ..Default::default() };
                player.stop();
                self.play_card(card, player, catalog);
            }
        }
    }

    /// Keys while the quality menu or the Unfollow box is open (bolli quality.ts, follow.ts); true when one was.
    pub(super) fn menu_key(&mut self, k: Key, player: &mut Player) -> bool {
        if let Some(f) = self.unf_box {
            match k {
                Key::Left => self.unf_box = Some(0),
                Key::Right => self.unf_box = Some(1),
                Key::Ok if f == 1 => {
                    if let Some((login, _)) = self.pl_follow.clone() {
                        self.follow_ask = Some((login, false));
                    }
                    self.unf_box = None;
                }
                Key::Ok | Key::Back => self.unf_box = None,
                _ => {}
            }
            self.show_overlay();
            return true;
        }
        let Some(f) = self.qmenu else { return false };
        // bolli quality.ts: Up/Down move, OK picks (the video starts again at it), Back, Left and Right close.
        let (qs, _) = self.quality_list(player);
        match k {
            Key::Up => self.qmenu = Some(f.saturating_sub(1)),
            Key::Down => self.qmenu = Some((f + 1).min(qs.len() + 1)),
            Key::Ok => {
                // Menu rows: Auto, Auto (max), then each quality best first.
                match f {
                    0 => {
                        self.qpick = None;
                        self.qauto_max = false;
                        self.prefs.remembered_quality = None;
                    }
                    1 => {
                        self.qpick = None;
                        self.qauto_max = true;
                        self.prefs.remembered_quality = Some(QualityPref::auto_max());
                    }
                    _ => {
                        self.qauto_max = false;
                        self.qpick = qs.get(f - 2).map(|q| q.1);
                        self.prefs.remembered_quality = self.qpick.map(|h| QualityPref { height: h, fps: 0 });
                    }
                }
                // bolli session.ts: the choice is remembered for the next streams (Settings forgets it).
                let _ = self.prefs.save(&self.data_dir);
                if let Some(c) = self.playing.clone() {
                    if c.kind == Kind::Stream {
                        self.stalls.high_off = None;
                        self.stalls.high_stay = false;
                        player.proxy.set_max_height(self.effective_max_height());
                        player.play(&c.id);
                    } else {
                        let url = self.vod_url(player);
                        let at = player.position;
                        player.play_url(&url, true, at);
                    }
                }
                self.qmenu = None;
            }
            _ => self.qmenu = None,
        }
        self.show_overlay();
        true
    }

    fn ov_kind(&self, b: OvBtn, playing_q: &str) -> OvLook {
        match b {
            OvBtn::Full => OvLook::Text(tr("Watch Full Video").to_string()),
            OvBtn::Options => OvLook::Icon(Icon::Gear),
            OvBtn::Follow => OvLook::Text(if self.pl_follow.as_ref().is_some_and(|f| f.1) { tr("Unfollow") } else { tr("Follow") }.to_string()),
            OvBtn::Quality => OvLook::Text(
                if self.qauto_max {
                    tr("Auto (max)").to_string()
                } else if self.qpick.is_none() {
                    tr("Auto").to_string()
                } else if playing_q == "chunked" {
                    format!("{}p", self.qpick.unwrap())
                } else {
                    playing_q.to_string()
                },
            ),
            OvBtn::Chat => OvLook::Icon(if self.chat.is_some() { Icon::ChatOff } else { Icon::Chat }),
            OvBtn::Say => OvLook::Text(tr("Chat").to_string()),
        }
    }

    fn ov_tip(&self, b: OvBtn) -> Option<&'static str> {
        match b {
            OvBtn::Options => Some(tr("Options")),
            OvBtn::Chat => Some(if self.chat.is_some() { tr("Hide Chat") } else { tr("Show Chat") }),
            _ => None,
        }
    }

    /// Right-aligned layout of the overlay's buttons: `(button, x, width)` in visual left-to-right order.
    fn ov_layout(&self, t: &mut Text, player: &Player, vr: f32) -> Vec<(OvBtn, f32, f32)> {
        let (_, playing_q) = self.quality_list(player);
        let btns = self.ov_buttons();
        let mut bx = vr - 56.0;
        let mut out = Vec::with_capacity(btns.len());
        for b in btns.iter().rev() {
            let bw = match self.ov_kind(*b, &playing_q) {
                OvLook::Icon(_) => 58.0,
                OvLook::Text(label) => t.measure(&label, 24, Weight::Bold) + 56.0,
            };
            bx -= bw;
            out.push((*b, bx, bw));
            bx -= 16.0;
        }
        out.reverse();
        out
    }

    /// How wide the overlay's buttons are together.
    pub(super) fn ov_buttons_w(&self, t: &mut Text, player: &Player) -> f32 {
        let layout = self.ov_layout(t, player, W);
        layout.first().map(|(_, x, _)| W - 56.0 - x + 16.0).unwrap_or(0.0)
    }

    /// The overlay's buttons, right-aligned at `y`, the focused one lit when `lit`; returns the row's left edge.
    pub(super) fn draw_ov_buttons(&mut self, g: &mut Gfx, t: &mut Text, player: &Player, vr: f32, y: f32, lit: bool) -> f32 {
        let acc = self.accent.cur;
        let (_, playing_q) = self.quality_list(player);
        let layout = self.ov_layout(t, player, vr);
        let left = layout.first().map(|(_, x, _)| x - 16.0).unwrap_or(vr - 56.0);
        for (b, bx, bw) in layout {
            self.hit(bx, y, bw, 58.0, Hit::Ov(b));
            let focused = lit && b == self.ov_btn && self.qmenu.is_none() && self.unf_box.is_none();
            if focused {
                theme::accent_fill(g, bx, y, bw, 58.0, theme::RADIUS, &acc);
            } else if self.lg_plus() {
                g.ring(bx, y, bw, 58.0, theme::RADIUS, 1.0, theme::BORDER);
            } else {
                theme::panel_color(g, bx, y, bw, 58.0, theme::RADIUS, theme::OVERLAY);
            }
            let fg = if focused { acc.fg } else { TEXT };
            match self.ov_kind(b, &playing_q) {
                OvLook::Icon(icon) => {
                    self.icons.draw(g, icon, bx + 14.0, y + 14.0, 30.0, fg);
                    if focused && !self.lg_plus() {
                        if let Some(tip) = self.ov_tip(b) {
                            let tw = t.measure(tip, 20, Weight::Bold) + 28.0;
                            let tx = (bx + bw / 2.0 - tw / 2.0).clamp(LEFT, vr - 56.0 - tw);
                            let ty = y - 44.0;
                            theme::panel_color(g, tx, ty, tw, 36.0, theme::RADIUS, theme::OVERLAY);
                            t.draw_centered(g, tip, tx + tw / 2.0, ty + 6.0, 20, Weight::Bold, TEXT);
                        }
                    }
                }
                OvLook::Text(label) => {
                    t.draw_centered(g, &label, bx + bw / 2.0, y + 15.0, 24, Weight::Bold, fg);
                }
            }
            if b == OvBtn::Quality {
                self.q_x.set(bx);
            }
        }
        left
    }

    /// The quality menu over its button (Auto, naming what plays, and each quality, best first, a dot on the choice)
    /// and the Unfollow box (bolli follow.ts), over the overlay; `bottom`: where the menu ends.
    pub(super) fn draw_ov_menus(&self, g: &mut Gfx, t: &mut Text, player: &Player, vr: f32, bottom: f32) {
        let acc = self.accent.cur;
        if let Some(f) = self.qmenu {
            let (qs, playing_q) = self.quality_list(player);
            let mut items = vec![if playing_q == "Auto" { tr("Auto").to_string() } else { trf("Auto ({0})", &[&playing_q]) }];
            if self.qpick.is_some() || self.qauto_max || playing_q == "chunked" || self.playing.as_ref().is_some_and(|c| c.kind != Kind::Stream) {
                items[0] = tr("Auto").into();
            }
            items.push(tr("Auto (max)").into());
            items.extend(qs.iter().map(|q| q.0.clone()));
            let (mw, rh) = (340.0, 58.0);
            let mh = items.len() as f32 * rh + 16.0;
            let (mx, my) = (self.q_x.get().min(vr - 56.0 - mw), bottom - mh);
            theme::panel_color(g, mx, my, mw, mh, theme::RADIUS, theme::OVERLAY);
            for (i, it) in items.iter().enumerate() {
                let y = my + 8.0 + i as f32 * rh;
                self.hit(mx, y, mw, rh, Hit::Quality(i));
                if i == f {
                    g.rrect(mx + 8.0, y, mw - 16.0, rh, 12.0, acc.acc);
                }
                let picked = match i {
                    0 => self.qpick.is_none() && !self.qauto_max,
                    1 => self.qauto_max,
                    _ => self.qpick == qs.get(i - 2).map(|q| q.1),
                };
                if picked {
                    g.circle(mx + 34.0, y + rh / 2.0, 6.0, if i == f { acc.fg } else { acc.acc });
                }
                t.draw(g, it, mx + 60.0, y + 14.0, 24, Weight::Bold, if i == f { acc.fg } else { TEXT });
            }
        }
        if let Some(f) = self.unf_box {
            let name = self.play_login();
            let (bw, bh) = (900.0, 330.0);
            let (bx, by) = ((vr - bw) / 2.0, (H - bh) / 2.0);
            theme::panel_color(g, bx, by, bw, bh, 16.0, theme::OVERLAY);
            t.draw_centered(g, &trf("Unfollow {0}?", &[&name]), bx + bw / 2.0, by + 36.0, 36, Weight::Bold, TEXT);
            for (i, line) in t.wrap(tr(UNFOLLOW_TEXT), 24, Weight::Regular, bw - 100.0, 3).iter().enumerate() {
                t.draw_centered(g, line, bx + bw / 2.0, by + 100.0 + i as f32 * 34.0, 24, Weight::Regular, MUTED);
            }
            for (i, label) in [tr("No, cancel"), tr("Yes, unfollow")].iter().enumerate() {
                let w = 300.0;
                let x = bx + bw / 2.0 - w - 12.0 + i as f32 * (w + 24.0);
                let y = by + bh - 90.0;
                self.hit(x, y, w, 60.0, Hit::Unfollow(i));
                if i == f {
                    theme::accent_fill(g, x, y, w, 60.0, theme::RADIUS, &acc);
                    t.draw_centered(g, label, x + w / 2.0, y + 16.0, 24, Weight::Bold, acc.fg);
                } else {
                    theme::panel_color(g, x, y, w, 60.0, theme::RADIUS, theme::OVERLAY);
                    t.draw_centered(g, label, x + w / 2.0, y + 16.0, 24, Weight::Bold, TEXT);
                }
            }
        }
    }
}
