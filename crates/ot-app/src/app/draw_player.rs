//! Drawing the player: its overlay, buttons and menus, the track, the options and QR pages, the prompts.

use super::*;

/// The commercial break card's width.
const BREAK_W: f32 = 380.0;

impl App {
    pub(super) fn draw_player(&mut self, g: &mut Gfx, t: &mut Text, img: &mut Images, player: &Player) {
        if self.playing.is_none() {
            return;
        }
        let acc = self.accent.cur;
        let chat = self.chat.is_some();
        // The picture's place as the live chat settings leave it (beside the chat, or the screen), black around it.
        let v = self.video_rect();
        let (vx, vy, vw, vh) = (v.x, v.y, v.w, v.h);
        if chat {
            g.rect(0.0, 0.0, W, vy, rgba(0, 0, 0, 255));
            g.rect(0.0, vy + vh, W, H - vy - vh, rgba(0, 0, 0, 255));
            g.rect(0.0, vy, vx, vh, rgba(0, 0, 0, 255));
            g.rect(vx + vw, vy, W - vx - vw, vh, rgba(0, 0, 0, 255));
        }
        let wait = match self.break_picture {
            BreakPicture::Waiting(w) => Some(w),
            BreakPicture::Video { small: true } => {
                Self::draw_live_preview(g, t, v);
                None
            }
            _ => None,
        };
        if player.phase == Phase::Loading {
            let cover = self.playing.as_ref().map(|c| c.image.as_str()).unwrap_or("");
            if let Some(tex) = img.get(cover) {
                g.image(tex, vx, vy, vw, vh, 0.0, 0xff707070);
            } else {
                g.rect(vx, vy, vw, vh, BG);
            }
            if wait.is_none() {
                glass::lglass_shell(g, vx + vw / 2.0 - 150.0, vy + vh / 2.0 - 40.0, 300.0, 80.0, 40.0, rgba(16, 15, 24, 200), 1.0, &acc, 0.2);
                t.draw_centered(g, tr("Loading…"), vx + vw / 2.0, vy + vh / 2.0 - 18.0, 32, Weight::Bold, TEXT);
            }
        }
        if let Some(w) = wait {
            // (in Loading's place, or out of the standing picture's way, under the clock and the notices)
            let (cx, cy) = if player.phase == Phase::Loading { (vx + vw / 2.0, vy + vh / 2.0) } else { (vx + vw - 56.0 - BREAK_W / 2.0, vy + 268.0) };
            self.draw_break_card(g, t, cx, cy, w);
        }
        // The chat over everything of the picture (beside it, or over it as Settings says).
        let mut look = self.chat_look();
        if look.over && Instant::now() < self.overlay_until {
            look.layout.place = crate::chatlayout::lifted(look.layout.place);
        }
        if let Some(ch) = self.chat.as_mut() {
            ch.draw(g, t, img, &look);
        }
        let vr = vx + vw;
        if Instant::now() < self.overlay_until {
            let Some(c) = self.playing.clone() else { return };
            self.ov_drawn.set(true);
            g.grad_v(0.0, H - 340.0, vr, 340.0, rgba(0, 0, 0, 0), rgba(8, 8, 14, 225));
            g.grad_v(0.0, 0.0, vr, 150.0, rgba(8, 8, 14, 175), rgba(0, 0, 0, 0));

            // Frosted glass "Go Back" button & live Clock pill.
            self.draw_back_btn(g, t, 56.0, 38.0, tr("‹  Go Back"), self.pl_focus == PlFocus::Back, false);

            let clock = local_clock();
            let cw = t.measure(&clock, 26, Weight::Bold) + 44.0;
            glass::lglass_shell(g, vr - 56.0 - cw, 38.0, cw, 54.0, 27.0, rgba(18, 17, 28, 175), 1.0, &acc, 0.3);
            t.draw_centered(g, &clock, vr - 56.0 - cw / 2.0, 50.0, 26, Weight::Bold, TEXT);

            if c.kind == Kind::Video || c.kind == Kind::Clip {
                let left = self.draw_ov_buttons(g, t, player, vr, H - 254.0, self.pl_focus == PlFocus::Btn);
                self.draw_pl_avatar(g, t, img, LEFT, H - 262.0, 104.0, false);
                self.draw_track(g, t, &c, player, vr, left - LEFT - 32.0 - 128.0);
                self.draw_ov_menus(g, t, player, vr, H - 274.0);
                if self.pl_focus == PlFocus::Avatar {
                    self.draw_pl_bubble(g, t, LEFT, H - 262.0 - 110.0);
                }
                return;
            }
            // bolli player.ts: as a past broadcast's, the channel's avatar (LIVE under it) with its name, title and
            // "game | uptime | viewers", the buttons beside, and the track (its uptime, the knob at live) under them.
            let y = H - 250.0;
            // (beside the chat, five buttons leave the title no room: they go up over the avatar)
            let up_row = vr - 56.0 - self.ov_buttons_w(t, player) - LEFT - 128.0 - 32.0 < 640.0;
            let btn_y = if up_row { H - 350.0 } else { H - 254.0 };
            let left = if self.compose.is_none() { self.draw_ov_buttons(g, t, player, vr, btn_y, self.pl_focus == PlFocus::Btn) } else { vr - 56.0 };
            let left = if up_row { vr - 56.0 } else { left };
            self.draw_pl_avatar(g, t, img, LEFT, H - 262.0, 104.0, true);
            let tx = LEFT + 128.0;
            let text_w = (left - LEFT - 32.0 - 128.0).min(1500.0);
            let name = self.pl_channel.as_ref().map(|p| p.display_name.clone()).unwrap_or_else(|| c.id.clone());
            t.draw(g, &name, tx, y - 6.0, 42, Weight::Bold, TEXT);
            let title = t.fit(&c.title, 28, Weight::Regular, text_w);
            t.draw(g, &title, tx, y + 50.0, 28, Weight::Regular, TEXT);
            let up = self.uptime();
            let mut parts = vec![c.subtitle.clone()];
            if let Some(u) = up {
                parts.push(catalog::clock(u as u64));
            }
            if c.viewers > 0 {
                parts.push(catalog::viewers(c.viewers));
            }
            let line = t.fit(&parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("  •  "), 24, Weight::Regular, text_w);
            t.draw(g, &line, tx, y + 94.0, 24, Weight::Regular, MUTED);
            let (bx, by, bw) = (LEFT, H - 96.0, vr - 2.0 * LEFT - 150.0);
            g.rrect(bx, by, bw, 8.0, 4.0, rgba(255, 255, 255, 70));
            g.rrect(bx, by, bw, 8.0, 4.0, acc.acc2);
            let knob = self.pl_focus == PlFocus::Knob;
            if knob {
                g.circle(bx + bw, by + 4.0, 21.0, alpha(acc.acc2, 0.55));
            }
            g.circle(bx + bw, by + 4.0, if knob { 15.0 } else { 11.0 }, 0xffffffff);
            if let Some(u) = up {
                let el = catalog::clock(u as u64);
                t.draw_centered(g, &el, bx + bw, by + 22.0, 22, Weight::Bold, TEXT);
                t.draw(g, &el, bx + bw + 28.0, by - 12.0, 24, Weight::Bold, TEXT);
            }
            // The viewer's channel points (signed in).
            if let Some(b) = self.watch.as_ref().and_then(|w| w.balance) {
                let label = trn("{0} point", "{0} points", b, &[&catalog::count(b)]);
                let pw = t.measure(&label, 22, Weight::Bold) + 48.0;
                let (px, py) = (LEFT, H - 120.0 - 70.0 - 260.0);
                g.rrect(px, py, pw, 40.0, 20.0, rgba(20, 18, 28, 200));
                g.circle(px + 20.0, py + 20.0, 6.0, acc.acc2);
                t.draw(g, &label, px + 34.0, py + 8.0, 22, Weight::Bold, TEXT);
            }
            if self.pl_focus == PlFocus::Avatar {
                self.draw_pl_bubble(g, t, LEFT, if up_row { btn_y - 110.0 } else { H - 262.0 - 110.0 });
            }
            if let Some((text, kb)) = &self.compose {
                self.draw_compose(g, t, text, *kb, vr);
            }
            self.draw_ov_menus(g, t, player, vr, btn_y - 20.0);
        }
        // The offer to skip a muted stretch (overlay hidden: OK takes it), bottom right of the picture.
        if self.skip_muted_to().is_some() && self.compose.is_none() {
            let label = tr("Skip Muted Part");
            let hint = tr("OK");
            let lw = t.measure(label, 26, Weight::Bold);
            let hw = t.measure(hint, 20, Weight::Bold) + 24.0;
            let (bw, bh) = (lw + hw + 64.0, 62.0);
            let (bx, by) = (vr - 56.0 - bw, vy + vh - 56.0 - bh);
            glass::lglass_accent(g, bx, by, bw, bh, bh / 2.0, 0.96, &acc);
            t.draw(g, label, bx + 28.0, by + 15.0, 26, Weight::Bold, acc.fg);
            let hx = bx + 28.0 + lw + 16.0;
            g.rrect(hx, by + 16.0, hw, 30.0, 8.0, rgba(0, 0, 0, 70));
            t.draw_centered(g, hint, hx + hw / 2.0, by + 19.0, 20, Weight::Bold, acc.fg);
            self.hit(bx, by, bw, bh, Hit::SkipMuted);
        }
        if matches!(self.break_picture, BreakPicture::Video { small: false }) {
            glass::lglass_accent(g, vr - 250.0, H - 94.0, 194.0, 46.0, 23.0, 0.92, &acc);
            t.draw_centered(g, tr("Ad-free"), vr - 250.0 + 97.0, H - 83.0, 22, Weight::Bold, acc.fg);
        }
    }

    /// The decoder is below the transparent UI, never a scaled thumbnail.
    pub(super) fn draw_live_preview(g: &mut Gfx, t: &mut Text, v: Rect) {
        let p = Self::small_video(v);
        let (right, bottom) = (p.x + p.w, p.y + p.h);
        g.rect(v.x, v.y, v.w, p.y - v.y, BG);
        g.rect(v.x, bottom, v.w, v.y + v.h - bottom, BG);
        g.rect(v.x, p.y, p.x - v.x, p.h, BG);
        g.rect(right, p.y, v.x + v.w - right, p.h, BG);
        g.ring_out(p.x, p.y, p.w, p.h, 0.0, 2.0, rgba(225, 225, 245, 105));
        t.draw_centered(g, tr("Live preview"), p.x + p.w * 0.5, bottom + 22.0, 25, Weight::Bold, TEXT);
    }

    /// The commercial break's card (bolli break-badge.ts), centred on the picture: shown while every way has the break.
    pub(super) fn draw_break_card(&self, g: &mut Gfx, t: &mut Text, cx: f32, cy: f32, wait: Wait) {
        let (title, line) = (tr("Commercial break"), wait.line(Instant::now()));
        glass::lglass_shell(g, cx - BREAK_W / 2.0, cy - 54.0, BREAK_W, 108.0, 28.0, rgba(16, 15, 24, 220), 1.0, &self.accent.cur, 0.2);
        t.draw_centered(g, title, cx, cy - 38.0, 28, Weight::Bold, TEXT);
        t.draw_centered(g, &line, cx, cy + 6.0, 24, Weight::Regular, MUTED);
    }

    /// The channel's round picture on the player, lit while focused (LIVE under it on a live stream).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_pl_avatar(&self, g: &mut Gfx, t: &mut Text, img: &mut Images, x: f32, y: f32, d: f32, live: bool) {
        let acc = self.accent.cur;
        let r = d / 2.0;
        self.hit(x, y, d, d, Hit::PlAvatar);
        let url = self.pl_channel.as_ref().map(|c| c.avatar.clone()).unwrap_or_default();
        let fade = img.fade(&url);
        match img.get(&url) {
            Some(tex) => g.image(tex, x, y, d, d, r, alpha(0xffff_ffff, fade)),
            None => g.circle(x + r, y + r, r, SURFACE_HI),
        }
        if self.pl_focus == PlFocus::Avatar {
            g.ring_out(x, y, d, d, r, 4.0, col_mix(acc.acc2, 0xffff_ffff, 0.58));
        } else {
            g.ring(x, y, d, d, r, 1.5, rgba(255, 255, 255, 60));
        }
        if live {
            let live_lbl = tr("LIVE");
            let lw = t.measure(live_lbl, 17, Weight::Bold) + 24.0;
            g.rrect(x + (d - lw) / 2.0, y + d - 16.0, lw, 30.0, 8.0, LIVE);
            t.draw_centered(g, live_lbl, x + d / 2.0, y + d - 12.0, 17, Weight::Bold, TEXT);
        }
    }

    /// bolli player.ts: a white bubble over the avatar while it has focus, "Go to <name>'s profile...".
    pub(super) fn draw_pl_bubble(&self, g: &mut Gfx, t: &mut Text, x: f32, y: f32) {
        let name = self.pl_channel.as_ref().map(|c| c.display_name.clone()).unwrap_or_else(|| self.play_login());
        let text = trf("Go to {0}'s profile...", &[&name]);
        let w = t.measure(&name, 26, Weight::Bold).max(t.measure(&text, 22, Weight::Regular)) + 48.0;
        g.shadow(x, y + 6.0, w, 92.0, 18.0, 20.0, rgba(0, 0, 0, 120));
        g.rrect(x, y, w, 92.0, 18.0, 0xffffffff);
        t.draw(g, &name, x + 24.0, y + 12.0, 26, Weight::Bold, rgba(14, 14, 20, 255));
        t.draw(g, &text, x + 24.0, y + 50.0, 22, Weight::Regular, rgba(60, 60, 72, 255));
    }

    /// Shared Back button across player overlay, Options, QR, Category, Channel, and SignIn.
    /// Respects `prefs.button_style` (`Icons` = 54x54 circle with tooltip when focused; `Text` = text pill)
    /// and always registers `Hit::Back`.
    pub(super) fn draw_back_btn(&mut self, g: &mut Gfx, t: &mut Text, x: f32, y: f32, label: &'static str, focused: bool, liquid: bool) {
        let acc = self.accent.cur;
        let btex = self.glass_bg.tex_id();
        let h = 54.0;
        let r = h / 2.0;
        let fg = if focused { acc.fg } else { TEXT };
        match self.prefs.button_style {
            ButtonStyle::Icons => {
                self.hit(x, y, h, h, Hit::Back);
                if focused {
                    glass::lglass_accent(g, x, y, h, h, r, 1.0, &acc);
                } else if liquid {
                    glass::lglass_liquid(g, btex, x, y, h, h, r, 0.92, 0.14, 1, self.time_s, &acc);
                } else {
                    glass::lglass_shell(g, x, y, h, h, r, rgba(18, 17, 28, 175), 1.0, &acc, 0.15);
                }
                self.icons.draw(g, Icon::Back, x + 12.0, y + 12.0, 30.0, fg);
                if focused {
                    let tip = tr("Go Back");
                    let tw = t.measure(tip, 20, Weight::Bold) + 28.0;
                    glass::lglass_shell(g, x + h + 12.0, y + 9.0, tw, 36.0, 18.0, rgba(18, 17, 28, 220), 1.0, &acc, 0.25);
                    t.draw_centered(g, tip, x + h + 12.0 + tw / 2.0, y + 15.0, 20, Weight::Bold, TEXT);
                }
            }
            ButtonStyle::Text => {
                let w = (t.measure(label, 24, Weight::Bold) + 48.0).max(152.0);
                self.hit(x, y, w, h, Hit::Back);
                if focused {
                    glass::lglass_accent(g, x, y, w, h, r, 1.0, &acc);
                } else if liquid {
                    glass::lglass_liquid(g, btex, x, y, w, h, r, 0.92, 0.14, 1, self.time_s, &acc);
                } else {
                    glass::lglass_shell(g, x, y, w, h, r, rgba(18, 17, 28, 175), 1.0, &acc, 0.15);
                }
                t.draw_centered(g, label, x + w / 2.0, y + 13.0, 24, Weight::Bold, fg);
            }
        }
    }

    /// The player's options page (bolli options.ts): Go Back alone over full-width rows.
    pub(super) fn draw_options(&mut self, g: &mut Gfx, t: &mut Text) {
        let acc = self.accent.cur;
        let btex = self.glass_bg.tex_id();
        self.orbs.draw(g, 0.95, &acc);
        self.draw_back_btn(g, t, 56.0, 38.0, tr("‹  Go Back"), self.opt_focus.is_none(), false);
        let (rh, top, w) = (120.0, 180.0, W - 2.0 * LEFT);
        for (i, o) in self.opt_rows().iter().enumerate() {
            let y = top + i as f32 * rh;
            let (title, line) = Self::opt_text(*o);
            let focused = self.opt_focus == Some(i);
            self.hit(LEFT, y, w, rh - 16.0, Hit::Setting(i));
            if focused {
                glass::lglass_accent(g, LEFT, y, w, rh - 16.0, 22.0, 0.96, &acc);
            } else {
                glass::lglass_liquid(g, btex, LEFT, y, w, rh - 16.0, 22.0, 0.9, 0.25, (i % 4) as i32, self.time_s, &acc);
            }
            let fg = if focused { acc.fg } else { TEXT };
            t.draw(g, title, LEFT + 36.0, y + 16.0, 30, Weight::Bold, fg);
            t.draw(g, line, LEFT + 36.0, y + 60.0, 23, Weight::Regular, if focused { fg } else { MUTED });
            t.draw(g, "›", LEFT + w - 56.0, y + 22.0, 40, Weight::Bold, fg);
        }
    }

    /// Twitch's QR pages (bolli qr.ts): frosted glass text column at the left, shadowed white QR card at the right.
    pub(super) fn draw_qr_page(&mut self, g: &mut Gfx, t: &mut Text) {
        let acc = self.accent.cur;
        self.orbs.draw(g, 0.95, &acc);
        self.draw_back_btn(g, t, 56.0, 38.0, tr("‹  Go Back"), true, false);
        let Some((title, text, url, qr)) = &self.qr_page else { return };

        // Left frosted glass info column (Stremio Origin qrcard.c style).
        let (cx, cy, cw, ch) = (116.0, 220.0, 980.0, 640.0);
        g.shadow(cx, cy + 14.0, cw, ch, 32.0, 36.0, rgba(0, 0, 0, 140));
        glass::lglass_shell(g, cx, cy, cw, ch, 32.0, rgba(18, 17, 28, 215), 1.0, &acc, 0.22);
        glass::lglass_rim(g, cx, cy, cw, ch, 32.0, 1.0, 0.25);
        t.draw(g, title, cx + 56.0, cy + 80.0, 54, Weight::Bold, TEXT);
        for (i, line) in t.wrap(text, 28, Weight::Regular, cw - 112.0, 4).iter().enumerate() {
            t.draw(g, line, cx + 56.0, cy + 172.0 + i as f32 * 40.0, 28, Weight::Regular, MUTED);
        }
        let fit_url = t.fit(url, 26, Weight::Bold, cw - 112.0);
        t.draw(g, &fit_url, cx + 56.0, cy + ch - 110.0, 26, Weight::Bold, acc.acc2);

        // Right shadowed white QR card.
        let n = qr.size();
        let m = (440.0 / n as f32).floor();
        let side = m * n as f32;
        let (qx, qy) = (1490.0 - side / 2.0, H / 2.0 - side / 2.0);
        g.shadow(qx - 34.0, qy - 20.0, side + 68.0, side + 68.0, 28.0, 40.0, rgba(0, 0, 0, 165));
        g.rrect(qx - 34.0, qy - 34.0, side + 68.0, side + 68.0, 28.0, 0xffffffff);
        for y in 0..n {
            for x in 0..n {
                if qr.get_module(x, y) {
                    g.rect((qx + x as f32 * m).round(), (qy + y as f32 * m).round(), m, m, BG);
                }
            }
        }
    }

    /// bolli not-interested.ts: "Are you sure?" inside a centered frosted glass card.
    pub(super) fn draw_not_interested(&mut self, g: &mut Gfx, t: &mut Text) {
        let acc = self.accent.cur;
        self.orbs.draw(g, 0.95, &acc);
        let (cw, ch) = (1080.0, 400.0);
        let (cx, cy) = ((W - cw) / 2.0, (H - ch) / 2.0);
        g.shadow(cx, cy + 14.0, cw, ch, 32.0, 38.0, rgba(0, 0, 0, 150));
        glass::lglass_shell(g, cx, cy, cw, ch, 32.0, rgba(18, 17, 28, 220), 1.0, &acc, 0.24);
        glass::lglass_rim(g, cx, cy, cw, ch, 32.0, 1.0, 0.25);

        let name = self.pl_channel.as_ref().map(|c| c.display_name.clone()).unwrap_or_default();
        t.draw_centered(g, tr("Are you sure?"), W / 2.0, cy + 56.0, 50, Weight::Bold, TEXT);
        let body = trf("We will no longer recommend content by {0} to you.", &[&name]);
        for (i, line) in t.wrap(&body, 28, Weight::Regular, cw - 120.0, 2).iter().enumerate() {
            t.draw_centered(g, line, W / 2.0, cy + 142.0 + i as f32 * 40.0, 28, Weight::Regular, MUTED);
        }
        for (i, label) in [tr("Go Back"), tr("Yes, I'm sure")].iter().enumerate() {
            let w = (t.measure(label, 26, Weight::Bold) + 72.0).max(300.0);
            let x = W / 2.0 - w - 12.0 + i as f32 * (w + 24.0);
            let y = cy + ch - 110.0;
            if i == self.ni_focus {
                glass::lglass_accent(g, x, y, w, 64.0, 32.0, 1.0, &acc);
                t.draw_centered(g, label, x + w / 2.0, y + 18.0, 26, Weight::Bold, acc.fg);
            } else {
                glass::lglass_shell(g, x, y, w, 64.0, 32.0, rgba(18, 17, 28, 190), 1.0, &acc, 0.2);
                t.draw_centered(g, label, x + w / 2.0, y + 18.0, 26, Weight::Bold, TEXT);
            }
        }
    }

    /// The chat's keyboard over the picture: the line being written, Search's keys (Search sends).
    pub(super) fn draw_compose(&self, g: &mut Gfx, t: &mut Text, text: &str, _kb: (usize, usize), vr: f32) {
        // The line being written at the top of the picture (the TV's keyboard comes up at the bottom).
        let (fx, fy, fw) = (KB_X, 120.0, (vr - 2.0 * KB_X).min(1100.0));
        g.rrect(fx - 20.0, fy - 20.0, fw + 40.0, 150.0, 24.0, rgba(14, 13, 22, 225));
        g.rrect(fx, fy, fw, 72.0, 18.0, rgba(255, 255, 255, 20));
        g.ring(fx, fy, fw, 72.0, 18.0, 1.0, rgba(255, 255, 255, 50));
        let shown = if text.is_empty() { tr("Send a message").to_string() } else { t.fit(&format!("{text}|"), 30, Weight::Regular, fw - 40.0) };
        t.draw(g, &shown, fx + 20.0, fy + 18.0, 30, Weight::Regular, if text.is_empty() { MUTED } else { TEXT });
        t.draw(g, tr("Enter sends  •  Back with nothing written closes"), fx, fy + 88.0, 22, Weight::Regular, MUTED);
    }

    /// A video's lines and its track (bolli track.ts): the bar with its purple part, the white knob with the time
    /// under it, the length at the end; a pending position moves the knob, not the picture.
    pub(super) fn draw_track(&self, g: &mut Gfx, t: &mut Text, c: &Card, player: &Player, vr: f32, text_w: f32) {
        let acc = self.accent.cur;
        let y = H - 250.0;
        // (right of the channel's avatar, left of the overlay's buttons)
        let tx = LEFT + 128.0;
        let name = self.pl_channel.as_ref().map(|p| p.display_name.clone()).unwrap_or_else(|| c.login.clone());
        t.draw(g, &name, tx, y - 6.0, 42, Weight::Bold, TEXT);
        let title = t.fit(&c.title, 28, Weight::Regular, text_w.min(1500.0));
        t.draw(g, &title, tx, y + 50.0, 28, Weight::Regular, TEXT);
        // (a live stream rewound: still the live line)
        let line = match &self.rw.behind {
            Some(l) if l.viewers > 0 => format!("{}  •  {}", l.subtitle, catalog::viewers(l.viewers)),
            Some(l) => l.subtitle.clone(),
            None => format!("{}  •  {}  •  {}", c.subtitle, catalog::views(c.viewers), c.date),
        };
        let line = t.fit(&line, 24, Weight::Regular, text_w.min(1500.0));
        t.draw(g, &line, tx, y + 94.0, 24, Weight::Regular, MUTED);
        let dur = if player.duration > 0.0 { player.duration } else { c.length as f64 };
        let pos = self.seek.pending.unwrap_or(player.position).max(0.0);
        let (bx, by, bw) = (LEFT, H - 96.0, vr - 2.0 * LEFT - 150.0);
        self.hit(bx, by - 30.0, bw, 68.0, Hit::Track);
        let k = if dur > 0.0 { (pos / dur).clamp(0.0, 1.0) as f32 } else { 0.0 };
        g.rrect(bx, by, bw, 8.0, 4.0, rgba(255, 255, 255, 70));
        g.rrect(bx, by, (bw * k).max(8.0), 8.0, 4.0, acc.acc2);
        // Twitch's muted stretches in red over the bar (as SmartTwitchTV and Twitch's site mark them).
        if dur > 0.0 {
            for (a, b) in &self.muted {
                let (x0, x1) = (bx + bw * (*a / dur).clamp(0.0, 1.0) as f32, bx + bw * (*b / dur).clamp(0.0, 1.0) as f32);
                g.rect(x0, by, (x1 - x0).max(2.0), 8.0, rgba(235, 38, 48, 230));
            }
        }
        let kx = bx + bw * k;
        g.circle(kx, by + 4.0, if self.seek.pending.is_some() { 15.0 } else { 11.0 }, 0xffffffff);
        let el = catalog::clock(pos as u64);
        t.draw_centered(g, &el, kx, by + 22.0, 22, Weight::Bold, TEXT);
        t.draw(g, &catalog::clock(dur as u64), bx + bw + 28.0, by - 12.0, 24, Weight::Bold, TEXT);
        if player.paused && self.seek.pending.is_none() {
            let cx = vr / 2.0;
            g.rrect(cx - 60.0, H / 2.0 - 60.0, 120.0, 120.0, 60.0, rgba(14, 13, 22, 170));
            g.rect(cx - 22.0, H / 2.0 - 28.0, 14.0, 56.0, TEXT);
            g.rect(cx + 8.0, H / 2.0 - 28.0, 14.0, 56.0, TEXT);
        }
    }

    pub(super) fn draw_ended(&self, g: &mut Gfx, t: &mut Text, img: &mut Images) {
        let acc = self.accent.cur;
        let btex = self.glass_bg.tex_id();
        self.draw_backdrop(g, img, true, 0.85);
        self.orbs.draw(g, 0.85, &acc);

        let art = self
            .playing
            .as_ref()
            .filter(|_| !self.prompt.no_art && !self.prompt.buttons.iter().any(|b| b.1 == Act::Cancel));
        let (card_x, card_y, card_w, card_h, text_x, text_w) = if art.is_some() {
            (96.0, 260.0, W - 192.0, 560.0, 820.0, 940.0)
        } else {
            (320.0, 260.0, W - 640.0, 560.0, 390.0, W - 780.0)
        };
        g.shadow(card_x, card_y + 14.0, card_w, card_h, 32.0, 40.0, rgba(0, 0, 0, 155));
        glass::lglass_shell(g, card_x, card_y, card_w, card_h, 32.0, rgba(18, 17, 28, 220), 1.0, &acc, 0.22);
        glass::lglass_rim(g, card_x, card_y, card_w, card_h, 32.0, 1.0, 0.25);

        if let Some(c) = art {
            g.shadow(144.0, 376.0, 620.0, 348.0, 22.0, 32.0, rgba(0, 0, 0, 150));
            match img.get(&c.image) {
                Some(tex) => g.image(tex, 144.0, 366.0, 620.0, 348.0, 22.0, 0xff888888),
                None => g.rrect(144.0, 366.0, 620.0, 348.0, 22.0, SURFACE),
            }
            g.ring(144.0, 366.0, 620.0, 348.0, 22.0, 1.5, rgba(255, 255, 255, 45));
        }
        t.draw(g, &self.prompt.title, text_x, card_y + 72.0, 50, Weight::Bold, TEXT);
        let mut ly = card_y + 150.0;
        for (text, strong) in &self.prompt.lines {
            let (weight, color) = if *strong { (Weight::Bold, TEXT) } else { (Weight::Regular, MUTED) };
            for line in t.wrap(text, 27, weight, text_w, 3) {
                t.draw(g, &line, text_x, ly, 27, weight, color);
                ly += 38.0;
            }
            ly += 10.0;
        }
        let by = (ly + 32.0).max(card_y + card_h - 130.0).min(card_y + card_h - 104.0);
        self.draw_update_bar(g, text_x, by);
        let mut x = text_x;
        for (i, (label, _)) in self.prompt.buttons.iter().enumerate() {
            let w = t.measure(label, 27, Weight::Bold) + 64.0;
            self.hit(x, by, w, 66.0, Hit::Prompt(i));
            let focused = self.prompt.focus == i;
            if focused {
                glass::lglass_accent(g, x, by, w, 66.0, 33.0, 1.0, &acc);
            } else {
                glass::lglass_liquid(g, btex, x, by, w, 66.0, 33.0, 0.9, 0.25, i as i32 + 1, self.time_s, &acc);
            }
            t.draw_centered(g, label, x + w / 2.0, by + 17.0, 27, Weight::Bold, if focused { acc.fg } else { TEXT });
            x += w + 24.0;
        }
    }

    /// In-app Picture-in-Picture mini-player (480x270 bottom-right): punched hole over the video plane,
    /// glass rim, channel label, paused badge, and top-right close button for the pointer.
    pub(super) fn draw_pip(&mut self, g: &mut Gfx, t: &mut Text, player: &Player) {
        let acc = self.accent.cur;
        let (x, y, w, h) = PIP_RECT;
        g.shadow(x, y + 10.0, w, h, 20.0, 28.0, rgba(0, 0, 0, 160));
        g.punch(x, y, w, h);
        glass::lglass_rim(g, x, y, w, h, 20.0, 1.0, 0.25);
        g.ring(x, y, w, h, 20.0, 1.5, alpha(acc.acc2, 0.65));
        self.hit(x, y, w, h, Hit::Pip);

        // Channel name strip inside bottom-left of the frame.
        let raw_name = self
            .pl_channel
            .as_ref()
            .map(|c| c.display_name.clone())
            .unwrap_or_else(|| self.play_login());
        if !raw_name.is_empty() {
            let name = t.fit(&raw_name, 20, Weight::Bold, w - 80.0);
            let nw = t.measure(&name, 20, Weight::Bold) + 28.0;
            g.rrect(x + 12.0, y + h - 42.0, nw, 32.0, 16.0, rgba(14, 13, 22, 200));
            t.draw(g, &name, x + 26.0, y + h - 38.0, 20, Weight::Bold, TEXT);
        }

        // Paused icon centered over the mini-player.
        if player.paused {
            let (cx, cy) = (x + w / 2.0, y + h / 2.0);
            g.rrect(cx - 34.0, cy - 34.0, 68.0, 68.0, 34.0, rgba(14, 13, 22, 185));
            g.rect(cx - 12.0, cy - 16.0, 8.0, 32.0, TEXT);
            g.rect(cx + 4.0, cy - 16.0, 8.0, 32.0, TEXT);
        } else if let Some(wait) = player.waiting() {
            self.draw_break_card(g, t, x + w / 2.0, y + h / 2.0, wait);
        }

        // Top-right 40x40 expand and close buttons (8 px apart) for pointer and focused remote pill.
        let pip_focused = self.in_menu && !self.menu_refresh && self.menu == self.menu_items().len() + 1;
        let btn_fg = if pip_focused { acc.fg } else { TEXT };
        for (bx, icon, hit) in [
            (x + w - 96.0, Icon::Expand, Hit::PipExpand),
            (x + w - 48.0, Icon::Close, Hit::PipClose),
        ] {
            let by = y + 8.0;
            if pip_focused {
                glass::lglass_accent(g, bx, by, 40.0, 40.0, 20.0, 0.96, &acc);
            } else {
                g.rrect(bx, by, 40.0, 40.0, 20.0, rgba(14, 13, 22, 205));
                g.ring(bx, by, 40.0, 40.0, 20.0, 1.0, rgba(255, 255, 255, 70));
            }
            self.icons.draw(g, icon, bx + 8.0, by + 8.0, 24.0, btn_fg);
            self.hit(bx, by, 40.0, 40.0, hit);
        }
        if pip_focused {
            let hint = trf("OK: {0}  ·  Back: {1}", &[tr("Full Screen"), tr("Close")]);
            let hw = (t.measure(&hint, 18, Weight::Bold) + 24.0).min(w - 16.0);
            let hx = x + w - 8.0 - hw;
            let hy = y + 54.0;
            g.rrect(hx, hy, hw, 30.0, 15.0, rgba(14, 13, 22, 200));
            t.draw(g, &hint, hx + 12.0, hy + 5.0, 18, Weight::Bold, TEXT);
        }
    }
}
