//! Drawing the player: its overlay, buttons and menus, the track, the options and QR pages, the prompts.

use super::*;

// Channel thumbnails are snapshots. Reuse the same cache entry and keep the
// last successful image on screen while the worker checks for a new one.
const BREAK_PREVIEW_INTERVAL: Duration = Duration::from_secs(5);

impl App {
    /// The word the buffering trace spells: the channel's name when Settings › Loading Word says
    /// so and a login is known, else LOADING. A video/clip's `id` is its video id/slug (never the
    /// channel), so only its channel login counts; a live stream's login is its `id`.
    pub(super) fn loading_word(&self) -> String {
        if self.prefs.loading_word == LoadingWord::Channel {
            if let Some(c) = &self.playing {
                let raw = if matches!(c.kind, Kind::Video | Kind::Clip) { &c.login } else { &c.id };
                let word = crate::ui::trace::sanitize_word(raw);
                if !word.is_empty() {
                    return word;
                }
            }
        }
        "LOADING".to_string()
    }

    pub(super) fn draw_player(&mut self, g: &mut Gfx, t: &mut Text, img: &mut Images, player: &Player) {
        if self.playing.is_none() {
            return;
        }
        let acc = self.accent.cur;
        let chat = self.chat.is_some();
        // The picture's place as the live chat settings leave it (beside the chat, or the screen), black around it.
        let look = chat.then(|| self.chat_look());
        let v = self.video_rect_for(look.as_ref());
        let picture = self.break_picture(player);
        let (vx, vy, vw, vh) = (v.x, v.y, v.w, v.h);
        if chat {
            g.rect(0.0, 0.0, W, vy, rgba(0, 0, 0, 255));
            g.rect(0.0, vy + vh, W, H - vy - vh, rgba(0, 0, 0, 255));
            g.rect(0.0, vy, vx, vh, rgba(0, 0, 0, 255));
            g.rect(vx + vw, vy, W - vx - vw, vh, rgba(0, 0, 0, 255));
        }
        // Buffering: the last decoded frame stays on the plane; after a short delay the traced
        // wordmark (ui/trace.rs — the channel's name by default, Settings › Loading Word) fades
        // in over it, and fades straight out on resume.
        if picture == BreakPicture::Waiting {
            self.loading_since = None;
            self.loading_fade = None;
        } else if player.phase == Phase::Loading {
            if self.loading_since.is_none() {
                self.loading_since = Some(Instant::now());
                self.loading_fade = None;
            }
        } else if let Some(t0) = self.loading_since.take() {
            self.loading_fade = Some((Instant::now(), t0.elapsed().saturating_sub(Duration::from_millis(250))));
        }
        if picture == BreakPicture::Waiting {
            self.draw_break_preview(g, t, img, player, v);
        } else if picture == BreakPicture::Small {
            // The video is on the TV's separate plane. Leave a transparent
            // window for it and keep all four surrounding areas opaque.
            let p = Self::small_video(v);
            let (right, bottom) = (p.x + p.w, p.y + p.h);
            g.rect(vx, vy, vw, p.y - vy, BG);
            g.rect(vx, bottom, vw, vy + vh - bottom, BG);
            g.rect(vx, p.y, p.x - vx, p.h, BG);
            g.rect(right, p.y, vx + vw - right, p.h, BG);
            g.ring_out(p.x, p.y, p.w, p.h, 0.0, 2.0, theme::BORDER);
            t.draw_centered(g, tr("Live preview"), p.x + p.w * 0.5, bottom + 22.0, 25, Weight::Bold, TEXT);
        } else if player.phase == Phase::Loading {
            if let Some(t0) = self.loading_since {
                let el = t0.elapsed();
                if el.as_millis() >= 250 {
                    let a = (((el.as_millis() - 250) as f32) / 120.0).min(1.0);
                    let cyc = el - Duration::from_millis(250);
                    let (cx, cy) = (vx + vw / 2.0, vy + vh / 2.0);
                    let word = self.loading_word();
                    let width = crate::ui::trace::word_width(&word, vw * 0.18).min(vw * 0.80);
                    if self.prefs.reduced_motion {
                        let (_, fg) = crate::ui::trace::theme_colors(g);
                        crate::ui::trace::draw_static_word(g, &word, cx, cy, width, fg, a);
                    } else {
                        crate::ui::trace::draw_buffering_word(g, &word, cx, cy, width, cyc, a);
                    }
                }
            }
        } else if let Some((f0, cyc)) = self.loading_fade {
            let left = 180u128.saturating_sub(f0.elapsed().as_millis());
            if left > 0 {
                let a = left as f32 / 180.0;
                let (cx, cy) = (vx + vw / 2.0, vy + vh / 2.0);
                let word = self.loading_word();
                let width = crate::ui::trace::word_width(&word, vw * 0.18).min(vw * 0.80);
                if self.prefs.reduced_motion {
                    let (_, fg) = crate::ui::trace::theme_colors(g);
                    crate::ui::trace::draw_static_word(g, &word, cx, cy, width, fg, a);
                } else {
                    crate::ui::trace::draw_buffering_word(g, &word, cx, cy, width, cyc, a);
                }
            } else {
                self.loading_fade = None;
            }
        }
        // The chat over everything of the picture (beside it, or over it as Settings says).
        if let (Some(ch), Some(mut look)) = (self.chat.as_mut(), look) {
            if look.over && Instant::now() < self.overlay_until {
                look.layout.place = crate::chatlayout::lifted(look.layout.place);
            }
            ch.draw(g, t, img, &look);
        }
        let vr = vx + vw;
        if Instant::now() < self.overlay_until {
            let Some(c) = self.playing.clone() else { return };
            self.ov_drawn.set(true);
            // One functional scrim behind the bottom controls (the top controls sit on flat
            // chips of their own, so the old top gradient goes).
            g.grad_v(0.0, H - 340.0, vr, 340.0, rgba(0, 0, 0, 0), rgba(8, 8, 14, 215));

            // Flat "Go Back" icon button and clock chip.
            self.hit(56.0, 38.0, 54.0, 54.0, Hit::Back);
            let back_focused = self.pl_focus == PlFocus::Back;
            if back_focused {
                theme::accent_fill(g, 56.0, 38.0, 54.0, 54.0, theme::RADIUS, &acc);
            } else if !self.lg_plus() {
                theme::panel_color(g, 56.0, 38.0, 54.0, 54.0, theme::RADIUS, theme::OVERLAY);
            }
            self.icons.draw(g, Icon::Back, 56.0 + 12.0, 38.0 + 12.0, 30.0, if back_focused { acc.fg } else if self.lg_plus() { acc.acc } else { TEXT });
            if back_focused && !self.lg_plus() {
                let tip = tr("Go Back");
                let tw = t.measure(tip, 20, Weight::Bold) + 28.0;
                theme::panel_color(g, 56.0 + 54.0 + 12.0, 47.0, tw, 36.0, theme::RADIUS, theme::OVERLAY);
                t.draw_centered(g, tip, 56.0 + 54.0 + 12.0 + tw / 2.0, 53.0, 20, Weight::Bold, TEXT);
            }

            let clock = local_clock();
            let cw = t.measure(&clock, 26, Weight::Bold) + 44.0;
            if self.lg_plus() {
                g.ring(vr - 56.0 - cw, 38.0, cw, 54.0, theme::RADIUS, 1.0, theme::BORDER);
            } else {
                theme::panel_color(g, vr - 56.0 - cw, 38.0, cw, 54.0, theme::RADIUS, theme::OVERLAY);
            }
            t.draw_centered(g, &clock, vr - 56.0 - cw / 2.0, 50.0, 26, Weight::Bold, TEXT);

            let quality = self.playing_quality(player);
            let buttons = self.ov_layout(t, &quality, vr);
            let left = buttons.first().map(|(_, x, _)| x - 16.0).unwrap_or(vr - 56.0);
            if c.kind == Kind::Video || c.kind == Kind::Clip {
                self.draw_ov_buttons(g, t, buttons, &quality, vr, H - 254.0);
                self.draw_pl_avatar(g, t, img, LEFT, H - 262.0, 104.0, false);
                self.draw_track(g, t, &c, player, vr, left - LEFT - 32.0 - 128.0);
                self.draw_ov_menus(g, t, player, vr, H - 274.0);
                if self.pl_focus == PlFocus::Avatar && !self.lg_plus() {
                    self.draw_pl_bubble(g, t, LEFT, H - 262.0 - 110.0);
                }
                return;
            }
            // bolli player.ts: as a past broadcast's, the channel's avatar (LIVE under it) with its name, title and
            // "game | uptime | viewers", the buttons beside, and the track (its uptime, the knob at live) under them.
            let y = H - 250.0;
            // (beside the chat, five buttons leave the title no room: they go up over the avatar)
            let up_row = left - LEFT - 128.0 - 32.0 < 640.0;
            let btn_y = if up_row { H - 350.0 } else { H - 254.0 };
            if self.compose.is_none() { self.draw_ov_buttons(g, t, buttons, &quality, vr, btn_y); }
            let left = if up_row || self.compose.is_some() { vr - 56.0 } else { left };
            self.draw_pl_avatar(g, t, img, LEFT, H - 262.0, 104.0, true);
            let tx = LEFT + 128.0;
            let text_w = (left - LEFT - 32.0 - 128.0).min(1500.0);
            if self.text_backgrounds_on() && !self.lg_plus() {
                g.rrect(tx - 14.0, y - 28.0, text_w + 28.0, 172.0, 12.0, rgba(8, 8, 14, 150));
            }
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
            if self.points_beside_viewers() {
                if let Some(b) = self.watch.as_ref().and_then(|w| w.balance) {
                    parts.push(trf("{0} points", &[&catalog::count(b)]));
                }
            }
            let line = t.fit(&parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("  •  "), 24, Weight::Regular, text_w);
            t.draw(g, &line, tx, y + 94.0, 24, Weight::Regular, MUTED);
            let (bx, by, bw) = (LEFT, H - 96.0, vr - 2.0 * LEFT - 150.0);
            g.rrect(bx, by, bw, 8.0, 4.0, rgba(255, 255, 255, 70));
            g.rrect(bx, by, bw, 8.0, 4.0, acc.acc);
            let knob = self.pl_focus == PlFocus::Knob;
            g.circle(bx + bw, by + 4.0, if knob { 15.0 } else { 11.0 }, 0xffffffff);
            if let Some(u) = up {
                let el = catalog::clock(u as u64);
                t.draw_centered(g, &el, bx + bw, by + 22.0, 22, Weight::Bold, TEXT);
                t.draw(g, &el, bx + bw + 28.0, by - 12.0, 24, Weight::Bold, TEXT);
            }
            // The viewer's channel points (signed in), as a chip unless they sit beside the viewers.
            if !self.points_beside_viewers() {
                if let Some(b) = self.watch.as_ref().and_then(|w| w.balance) {
                    let label = trf("{0} points", &[&catalog::count(b)]);
                    let pw = t.measure(&label, 22, Weight::Bold) + 48.0;
                    let (px, py) = (LEFT, H - 120.0 - 70.0 - 260.0);
                    if self.lg_plus() {
                        g.ring(px, py, pw, 40.0, 6.0, 1.0, theme::BORDER);
                    } else {
                        theme::chip(g, px, py, pw, 40.0, theme::CHIP);
                    }
                    t.draw(g, &label, px + 18.0, py + 8.0, 22, Weight::Bold, TEXT);
                }
            }
            if self.pl_focus == PlFocus::Avatar && !self.lg_plus() {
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
            theme::accent_fill(g, bx, by, bw, bh, theme::RADIUS, &acc);
            t.draw(g, label, bx + 28.0, by + 15.0, 26, Weight::Bold, acc.fg);
            let hx = bx + 28.0 + lw + 16.0;
            g.rrect(hx, by + 16.0, hw, 30.0, 8.0, rgba(0, 0, 0, 70));
            t.draw_centered(g, hint, hx + hw / 2.0, by + 19.0, 20, Weight::Bold, acc.fg);
            self.hit(bx, by, bw, bh, Hit::SkipMuted);
        }
        if picture == BreakPicture::Replay {
            let label = if chat { tr("Delayed replay · Chat is live") } else { tr("Delayed replay") };
            let width = t.measure(label, 22, Weight::Bold) + 40.0;
            let (x, y) = (vr - width - 40.0, vy + vh - 84.0);
            g.rrect(x, y, width, 46.0, theme::RADIUS, rgba(0, 0, 0, 208));
            t.draw_centered(g, label, x + width * 0.5, y + 10.0, 22, Weight::Bold, TEXT);
        } else if matches!(picture, BreakPicture::Small | BreakPicture::Backup) {
            if self.lg_plus() {
                t.draw_centered(g, tr("Ad-free"), vr - 250.0 + 97.0, H - 83.0, 22, Weight::Bold, acc.acc);
            } else {
                theme::accent_fill(g, vr - 250.0, H - 94.0, 194.0, 46.0, theme::RADIUS, &acc);
                t.draw_centered(g, tr("Ad-free"), vr - 250.0 + 97.0, H - 83.0, 22, Weight::Bold, acc.fg);
            }
        }
    }

    /// Leave the last clean frame on the decoder plane. Before the first frame
    /// there is no video to preserve, so center the thumbnail on a dark field.
    fn draw_break_preview(&self, g: &mut Gfx, t: &mut Text, img: &mut Images, player: &Player, v: Rect) {
        let has_frame = player.phase == Phase::Playing && player.media_id_present() && player.played_once;
        let preview = img.get_refreshing(&player.preview_url, BREAK_PREVIEW_INTERVAL);
        let elapsed = player.break_wait_s().unwrap_or(0);
        let caption = format!("{}  ·  {}:{:02}", tr("Ad break"), elapsed / 60, elapsed % 60);
        let w = (v.w * 0.46).min(if has_frame { 512.0 } else { 640.0 }).min(v.h * 0.8);
        let h = if preview.is_some() { w * 9.0 / 16.0 } else { 0.0 };
        let x = if has_frame { v.x + v.w - w - 44.0 } else { v.x + (v.w - w) / 2.0 };
        let y = if has_frame { v.y + (v.h * 0.16).min(138.0) } else { v.y + (v.h - h - 96.0) * 0.5 };
        if !has_frame {
            g.rect(v.x, v.y, v.w, v.h, BG);
        }
        g.rrect(x - 6.0, y - 6.0, w + 12.0, h + 102.0, 12.0, rgba(14, 14, 20, 245));
        if let Some(tex) = preview {
            g.image(tex, x, y, w, h, 7.0, 0xffff_ffff);
            let tag = tr("Channel preview");
            let tw = t.measure(tag, 19, Weight::Bold);
            g.rrect(x + 10.0, y + 10.0, tw + 24.0, 34.0, 6.0, rgba(10, 10, 16, 219));
            t.draw(g, tag, x + 22.0, y + 15.0, 19, Weight::Bold, TEXT);
        }
        let label = t.fit(&caption, 27, Weight::Bold, w - 30.0);
        t.draw_centered(g, &label, x + w * 0.5, y + h + 10.0, 27, Weight::Bold, TEXT);
        let hint = t.fit(tr("Live video resumes automatically"), 21, Weight::Regular, w - 24.0);
        t.draw_centered(g, &hint, x + w * 0.5, y + h + 50.0, 21, Weight::Regular, rgba(213, 213, 223, 255));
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
            theme::focus_ring(g, x, y, d, d, r, &acc);
        } else {
            g.ring(x, y, d, d, r, 1.0, theme::BORDER);
        }
        if live {
            let live_lbl = tr("LIVE");
            let lw = t.measure(live_lbl, 17, Weight::Bold) + 24.0;
            theme::chip(g, x + (d - lw) / 2.0, y + d - 16.0, lw, 30.0, LIVE);
            t.draw_centered(g, live_lbl, x + d / 2.0, y + d - 12.0, 17, Weight::Bold, TEXT);
        }
    }

    /// bolli player.ts: a white bubble over the avatar while it has focus, "Go to <name>'s profile...".
    pub(super) fn draw_pl_bubble(&self, g: &mut Gfx, t: &mut Text, x: f32, y: f32) {
        let name = self.pl_channel.as_ref().map(|c| c.display_name.clone()).unwrap_or_else(|| self.play_login());
        let text = trf("Go to {0}'s profile...", &[&name]);
        let w = t.measure(&name, 26, Weight::Bold).max(t.measure(&text, 22, Weight::Regular)) + 48.0;
        g.rrect(x, y, w, 92.0, theme::RADIUS, 0xffffffff);
        t.draw(g, &name, x + 24.0, y + 12.0, 26, Weight::Bold, rgba(14, 14, 20, 255));
        t.draw(g, &text, x + 24.0, y + 50.0, 22, Weight::Regular, rgba(60, 60, 72, 255));
    }

    /// The player's options page (bolli options.ts): Go Back alone over full-width rows.
    pub(super) fn draw_options(&mut self, g: &mut Gfx, t: &mut Text) {
        let acc = self.accent.cur;
        if self.background_animation() {
            self.orbs.draw(g, 0.95, &acc);
        }
        if self.lg_plus() {
            if self.opt_focus.is_none() {
                theme::accent_fill(g, 56.0, 38.0, 54.0, 54.0, theme::RADIUS, &acc);
                self.icons.draw(g, Icon::Back, 68.0, 50.0, 30.0, acc.fg);
            } else {
                self.icons.draw(g, Icon::Back, 68.0, 50.0, 30.0, acc.acc);
            }
        } else if self.opt_focus.is_none() {
            theme::accent_fill(g, 56.0, 38.0, 174.0, 54.0, theme::RADIUS, &acc);
            t.draw_centered(g, tr("‹  Go Back"), 56.0 + 87.0, 51.0, 24, Weight::Bold, acc.fg);
        } else {
            theme::panel_color(g, 56.0, 38.0, 174.0, 54.0, theme::RADIUS, theme::OVERLAY);
            t.draw_centered(g, tr("‹  Go Back"), 56.0 + 87.0, 51.0, 24, Weight::Bold, TEXT);
        }
        self.hit(56.0, 38.0, 174.0, 54.0, Hit::Back);
        let (rh, top, w) = (120.0, 180.0, W - 2.0 * LEFT);
        for (i, o) in self.opt_rows().iter().enumerate() {
            let y = top + i as f32 * rh;
            let (title, line) = Self::opt_text(*o);
            let focused = self.opt_focus == Some(i);
            self.hit(LEFT, y, w, rh - 16.0, Hit::Setting(i));
            if focused {
                theme::accent_fill(g, LEFT, y, w, rh - 16.0, theme::RADIUS, &acc);
            } else if self.lg_plus() {
                g.ring(LEFT, y, w, rh - 16.0, theme::RADIUS, 1.0, theme::BORDER);
            } else {
                theme::panel(g, LEFT, y, w, rh - 16.0, theme::RADIUS);
            }
            let fg = if focused { acc.fg } else { TEXT };
            t.draw(g, title, LEFT + 36.0, y + 16.0, 30, Weight::Bold, fg);
            t.draw(g, line, LEFT + 36.0, y + 60.0, 23, Weight::Regular, if focused { fg } else { MUTED });
            t.draw(g, "›", LEFT + w - 56.0, y + 22.0, 40, Weight::Bold, fg);
        }
    }

    /// Twitch's QR pages (bolli qr.ts): a title, its line and the address, the code at the right.
    pub(super) fn draw_qr_page(&mut self, g: &mut Gfx, t: &mut Text) {
        let acc = self.accent.cur;
        if self.background_animation() {
            self.orbs.draw(g, 0.95, &acc);
        }
        if self.lg_plus() {
            self.icons.draw(g, Icon::Back, 68.0, 50.0, 30.0, acc.acc);
        } else {
            theme::accent_fill(g, 56.0, 38.0, 174.0, 54.0, theme::RADIUS, &acc);
            t.draw_centered(g, tr("‹  Go Back"), 56.0 + 87.0, 51.0, 24, Weight::Bold, acc.fg);
        }
        let Some((title, text, url, qr)) = &self.qr_page else { return };
        t.draw(g, title, 156.0, 300.0, 56, Weight::Bold, TEXT);
        for (i, line) in t.wrap(text, 28, Weight::Regular, 900.0, 3).iter().enumerate() {
            t.draw(g, line, 156.0, 390.0 + i as f32 * 40.0, 28, Weight::Regular, MUTED);
        }
        t.draw(g, url, 156.0, 540.0, 28, Weight::Bold, acc.acc);
        let n = qr.size();
        let m = (440.0 / n as f32).floor();
        let side = m * n as f32;
        let (qx, qy) = (1450.0 - side / 2.0, H / 2.0 - side / 2.0);
        g.rrect(qx - 34.0, qy - 34.0, side + 68.0, side + 68.0, 16.0, 0xffffffff);
        for y in 0..n {
            for x in 0..n {
                if qr.get_module(x, y) {
                    g.rect((qx + x as f32 * m).round(), (qy + y as f32 * m).round(), m, m, BG);
                }
            }
        }
    }

    /// The channel's profile over the playing video (the avatar opens it, like Options): the video
    /// keeps playing underneath, and Back closes it straight back to the video, with no reload.
    pub(super) fn draw_player_profile(&mut self, g: &mut Gfx, t: &mut Text, img: &mut Images) {
        let acc = self.accent.cur;
        if self.background_animation() {
            self.orbs.draw(g, 0.95, &acc);
        }
        g.rect(0.0, 0.0, W, H, rgba(8, 8, 14, 170));
        // Back arrow (focus 0): accent fill while focused, bare arrow in LG Minimal + otherwise.
        self.hit(56.0, 38.0, 174.0, 54.0, Hit::Back);
        if self.pp_focus == 0 {
            if self.lg_plus() {
                theme::accent_fill(g, 56.0, 38.0, 54.0, 54.0, theme::RADIUS, &acc);
                self.icons.draw(g, Icon::Back, 68.0, 50.0, 30.0, acc.fg);
            } else {
                theme::accent_fill(g, 56.0, 38.0, 174.0, 54.0, theme::RADIUS, &acc);
                t.draw_centered(g, tr("‹  Go Back"), 56.0 + 87.0, 51.0, 24, Weight::Bold, acc.fg);
            }
        } else if self.lg_plus() {
            self.icons.draw(g, Icon::Back, 68.0, 50.0, 30.0, acc.acc);
        } else {
            theme::panel_color(g, 56.0, 38.0, 174.0, 54.0, theme::RADIUS, theme::OVERLAY);
            t.draw_centered(g, tr("‹  Go Back"), 56.0 + 87.0, 51.0, 24, Weight::Bold, TEXT);
        }
        let Some(c) = &self.channel else {
            t.draw_centered(g, tr("Loading…"), W / 2.0, 500.0, 32, Weight::Regular, MUTED);
            return;
        };
        let (ax, ay, d) = (128.0, 180.0, 180.0);
        match img.get(&c.avatar) {
            Some(tex) => g.image(tex, ax, ay, d, d, d / 2.0, 0xffffffff),
            None => g.circle(ax + d / 2.0, ay + d / 2.0, d / 2.0, SURFACE_HI),
        }
        g.ring(ax, ay, d, d, d / 2.0, 1.0, theme::BORDER);
        let x = ax + d + 48.0;
        if c.live.is_some() {
            let lw = t.measure(tr("LIVE"), 20, Weight::Bold) + 28.0;
            theme::chip(g, x, ay, lw, 34.0, LIVE);
            t.draw(g, tr("LIVE"), x + 14.0, ay + 6.0, 20, Weight::Bold, TEXT);
        }
        t.draw(g, &c.display_name, x, ay + 48.0, 56, Weight::Bold, TEXT);
        t.draw(g, &trf("{0} followers", &[&catalog::count(c.followers)]), x, ay + 122.0, 26, Weight::Regular, MUTED);
        if !c.description.is_empty() {
            t.draw(g, &trf("About {0}:", &[&c.display_name]), ax, ay + 228.0, 26, Weight::Bold, TEXT);
            for (i, line) in t.wrap(&c.description, 24, Weight::Regular, 1100.0, 4).iter().enumerate() {
                t.draw(g, line, ax, ay + 268.0 + i as f32 * 34.0, 24, Weight::Regular, MUTED);
            }
        }
        if self.pp_follow_shown() {
            let following = self.pl_follow.as_ref().is_some_and(|(_, f)| *f);
            let label = if following { tr("Unfollow") } else { tr("Follow") };
            let bw = t.measure(label, 27, Weight::Bold) + 72.0;
            let (bx, by) = (x, ay + 196.0);
            self.hit(bx, by, bw, 64.0, Hit::ProfileFollow);
            if self.pp_focus == 1 {
                theme::accent_fill(g, bx, by, bw, 64.0, theme::RADIUS, &acc);
                t.draw_centered(g, label, bx + bw / 2.0, by + 17.0, 27, Weight::Bold, acc.fg);
            } else if self.lg_plus() {
                g.ring(bx, by, bw, 64.0, theme::RADIUS, 1.0, theme::BORDER);
                t.draw_centered(g, label, bx + bw / 2.0, by + 17.0, 27, Weight::Bold, TEXT);
            } else {
                theme::panel(g, bx, by, bw, 64.0, theme::RADIUS);
                t.draw_centered(g, label, bx + bw / 2.0, by + 17.0, 27, Weight::Bold, TEXT);
            }
        }
    }

    /// bolli not-interested.ts: "Are you sure?" with Go Back and Yes, I'm sure.
    pub(super) fn draw_not_interested(&mut self, g: &mut Gfx, t: &mut Text) {
        let acc = self.accent.cur;
        if self.background_animation() {
            self.orbs.draw(g, 0.95, &acc);
        }
        let name = self.pl_channel.as_ref().map(|c| c.display_name.clone()).unwrap_or_default();
        t.draw_centered(g, tr("Are you sure?"), W / 2.0, 400.0, 52, Weight::Bold, TEXT);
        t.draw_centered(g, &trf("We will no longer recommend content by {0} to you.", &[&name]), W / 2.0, 480.0, 28, Weight::Regular, MUTED);
        for (i, label) in [tr("Go Back"), tr("Yes, I'm sure")].iter().enumerate() {
            let w = 300.0;
            let x = W / 2.0 - w - 12.0 + i as f32 * (w + 24.0);
            let y = 580.0;
            if i == self.ni_focus {
                theme::accent_fill(g, x, y, w, 64.0, theme::RADIUS, &acc);
                t.draw_centered(g, label, x + w / 2.0, y + 18.0, 26, Weight::Bold, acc.fg);
            } else {
                theme::panel_color(g, x, y, w, 64.0, theme::RADIUS, theme::OVERLAY);
                t.draw_centered(g, label, x + w / 2.0, y + 18.0, 26, Weight::Bold, TEXT);
            }
        }
    }

    /// The chat's keyboard over the picture: the line being written, Search's keys (Search sends).
    pub(super) fn draw_compose(&self, g: &mut Gfx, t: &mut Text, text: &str, _kb: (usize, usize), vr: f32) {
        // The line being written at the top of the picture (the TV's keyboard comes up at the bottom).
        let (fx, fy, fw) = (KB_X, 120.0, (vr - 2.0 * KB_X).min(1100.0));
        theme::panel_overlay(g, fx - 20.0, fy - 20.0, fw + 40.0, 150.0, theme::RADIUS);
        g.rrect(fx, fy, fw, 72.0, theme::RADIUS, SURFACE_HI);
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
            None => trf("{0}  •  {1} views  •  {2}", &[&c.subtitle, &catalog::count(c.viewers), &c.date]),
        };
        let line = t.fit(&line, 24, Weight::Regular, text_w.min(1500.0));
        t.draw(g, &line, tx, y + 94.0, 24, Weight::Regular, MUTED);
        let dur = if player.duration > 0.0 { player.duration } else { c.length as f64 };
        let pos = self.seek.pending.unwrap_or(player.position).max(0.0);
        let (bx, by, bw) = (LEFT, H - 96.0, vr - 2.0 * LEFT - 150.0);
        self.hit(bx, by - 30.0, bw, 68.0, Hit::Track);
        let k = if dur > 0.0 { (pos / dur).clamp(0.0, 1.0) as f32 } else { 0.0 };
        g.rrect(bx, by, bw, 8.0, 4.0, rgba(255, 255, 255, 70));
        g.rrect(bx, by, (bw * k).max(8.0), 8.0, 4.0, acc.acc);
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
            g.rrect(cx - 60.0, H / 2.0 - 60.0, 120.0, 120.0, 16.0, theme::CHIP);
            g.rect(cx - 22.0, H / 2.0 - 28.0, 14.0, 56.0, TEXT);
            g.rect(cx + 8.0, H / 2.0 - 28.0, 14.0, 56.0, TEXT);
        }
    }

    pub(super) fn draw_ended(&self, g: &mut Gfx, t: &mut Text, img: &mut Images) {
        let acc = self.accent.cur;
        self.draw_backdrop(g, img);

        if let Some(c) = self.playing.as_ref().filter(|_| !self.prompt.no_art && !self.prompt.buttons.iter().any(|b| b.1 == Act::Cancel)) {
            match img.get(&c.image) {
                Some(tex) => g.image(tex, 140.0, 340.0, 640.0, 360.0, theme::CARD_R, 0xff888888),
                None => g.rrect(140.0, 340.0, 640.0, 360.0, theme::CARD_R, SURFACE),
            }
            g.ring(140.0, 340.0, 640.0, 360.0, theme::CARD_R, 1.0, theme::BORDER);
        }
        t.draw(g, &self.prompt.title, 860.0, 400.0, 52, Weight::Bold, TEXT);
        let mut ly = 480.0;
        for (text, strong) in &self.prompt.lines {
            let (weight, color) = if *strong { (Weight::Bold, TEXT) } else { (Weight::Regular, MUTED) };
            for line in t.wrap(text, 28, weight, 900.0, 3) {
                t.draw(g, &line, 860.0, ly, 28, weight, color);
                ly += 40.0;
            }
            ly += 12.0;
        }
        let by = ly.max(520.0) + 40.0;
        self.draw_update_bar(g, 860.0, by);
        let mut x = 860.0;
        for (i, (label, _)) in self.prompt.buttons.iter().enumerate() {
            let w = t.measure(label, 27, Weight::Bold) + 64.0;
            self.hit(x, by, w, 66.0, Hit::Prompt(i));
            let focused = self.prompt.focus == i;
            if focused {
                theme::accent_fill(g, x, by, w, 66.0, theme::RADIUS, &acc);
            } else if self.lg_plus() {
                g.ring(x, by, w, 66.0, theme::RADIUS, 1.0, theme::BORDER);
            } else {
                theme::panel(g, x, by, w, 66.0, theme::RADIUS);
            }
            t.draw_centered(g, label, x + w / 2.0, by + 17.0, 27, Weight::Bold, if focused { acc.fg } else { TEXT });
            x += w + 24.0;
        }
    }
}
