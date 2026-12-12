//! Drawing the browsing screens: menu, backdrop, cards and rows, Home, Following, Favorites, History, Browse, a
//! category, a channel, sign-in and profile.

use super::*;
use std::borrow::Cow;

// Keep consecutive captions visually separate without moving the artwork or hit targets.
fn draw_card_caption(g: &mut Gfx, t: &mut Text, caption: &str, x: f32, bottom: f32, w: f32) {
    let line = t.fit(caption, 21, Weight::Regular, w - 24.0);
    t.draw(g, &line, x, bottom + 49.0, 21, Weight::Regular, MUTED);
}

fn draw_browse_count(g: &mut Gfx, t: &mut Text, c: &Card, x: f32, y: f32, focused: bool) {
    let (weight, color) = if focused { (Weight::Bold, TEXT) } else { (Weight::Regular, MUTED) };
    let label = catalog::viewers(c.viewers);
    // Keep the number visible even when the localized suffix is long.
    let px = if t.measure(&label, 22, weight) <= BROWSE_W { 22 } else { 20 };
    let line = t.fit(&label, px, weight, BROWSE_W);
    t.draw(g, &line, x, y + BROWSE_H + 46.0, px, weight, color);
}

/// Conservative range for a uniformly spaced shelf. Keep a neighbour on
/// each side for fractional scroll and retain the exact draw/hit tests below.
fn shelf_range(origin: f32, step: f32, lo: f32, hi: f32, count: usize) -> std::ops::Range<usize> {
    let first = ((lo - origin) / step).floor() as usize;
    let end = ((hi - origin) / step).ceil() as usize;
    first.saturating_sub(1).min(count)..end.saturating_add(1).min(count)
}

#[test]
fn shelf_iteration_stays_bounded_at_both_ends_and_during_scroll() {
    for count in [0usize, 1, 100, 10_000] {
        for offset in [0.0, 3.5, 1400.1, 1_400_000.75, 3_799_000.0] {
            let origin = 90.0 - offset;
            let range = shelf_range(origin, 380.0, -400.0, 1960.0, count);
            assert!(range.len() <= 10);
            let visible = |i: &usize| (-400.0..=1960.0).contains(&(origin + *i as f32 * 380.0));
            assert!(range.filter(visible).eq((0..count).filter(visible)));
        }
    }
}

pub(super) struct HeroArtwork {
    kind: Kind,
    source: String,
    url: String,
}

impl HeroArtwork {
    fn new(kind: Kind, source: String) -> Self {
        let url = match kind {
            Kind::Stream => source.replace("440x248", "1280x720"),
            Kind::Video | Kind::Clip => ot_core::vod::sized(&source, 1280, 720),
            _ => source.clone(),
        };
        Self { kind, source, url }
    }

    fn matches(&self, kind: &Kind, source: &str) -> bool {
        &self.kind == kind && self.source == source
    }
}

type ArtUrls<'a> = (Option<(&'a Kind, Cow<'a, str>)>, Option<Cow<'a, str>>);

fn card_art(card: &Card) -> ArtUrls<'_> {
    let image = Cow::Borrowed(card.image.as_str());
    let hero = (!matches!(card.kind, Kind::Channel | Kind::Fav)).then(|| (&card.kind, image.clone()));
    (hero, Some(image))
}

/// LG Minimal + back affordance: a bare accent arrow at the top-left, no panel and no text
/// (like the player's Go Back there).
fn draw_back_arrow(icons: &mut Icons, g: &mut Gfx, col: Color) {
    icons.draw(g, Icon::Back, 68.0, 45.0, 30.0, col);
}

impl App {
    /// Determines the active artwork URL for dynamic palette & hero backdrop on the current screen.
    fn active_art(&self) -> ArtUrls<'_> {
        match self.screen {
            Screen::Home => self.home.focused().map(card_art).unwrap_or((None, None)),
            Screen::Following => self.following.focused().map(card_art).unwrap_or((None, None)),
            Screen::Favorites => self.fav_rows.focused().map(card_art).unwrap_or((None, None)),
            Screen::History => self.hist_rows.focused().map(card_art).unwrap_or((None, None)),
            Screen::Channel if self.ch_in_rows => self.ch_rows.focused().map(card_art).unwrap_or((None, None)),
            Screen::Browse => self.browse.get(self.browse_focus).map(card_art).unwrap_or((None, None)),
            Screen::Category => self.cat_cards.get(self.cat_focus).map(card_art).unwrap_or((None, None)),
            Screen::Search if self.sfocus == SearchFocus::Results => self.results.focused().map(card_art).unwrap_or((None, None)),
            Screen::Channel => {
                if let Some(ch) = &self.channel {
                    if let Some(s) = &ch.live {
                        let url = catalog::stream_thumbnail(&s.login);
                        return (Some((&Kind::Stream, Cow::Owned(url.clone()))), Some(Cow::Owned(url)));
                    }
                    return (None, Some(Cow::Borrowed(&ch.avatar)));
                }
                (None, None)
            }
            // The gate hides what it gates (bolli player.ts: its prompt covers the picture).
            Screen::Ended if self.prompt.no_art => (None, None),
            Screen::Ended => self.playing.as_ref().map(card_art).unwrap_or((None, None)),
            _ => (None, None),
        }
    }

    /// Updates the dynamic cover-art accent (or holds Settings' fixed one), the backdrop crossfade, and
    /// (in the Original theme) bakes the blurred liquid-glass backdrop the glass panels refract.
    pub(super) fn sync_theme(&mut self, g: &mut Gfx, img: &mut Images) {
        // Settings' fixed Accent Color (Stremio Origin `fixed_accent`) holds on every screen.
        let fixed = self.prefs.accent_index();
        if fixed > 0 {
            self.accent.set_target(Accent::fixed(fixed - 1));
        }
        if matches!(self.screen, Screen::Player | Screen::Qr | Screen::NotInterested | Screen::ChatSettings) {
            return;
        }
        let (hero, palette) = self.active_art();
        let accent = if fixed > 0 {
            None
        } else if let Some(url) = palette {
            let _ = img.get(&url);
            img.palette(&url).and_then(Accent::from_palette)
        } else {
            matches!(self.screen, Screen::SignIn | Screen::Profile | Screen::Search).then(Accent::base)
        };
        match hero {
            Some((kind, source)) if self.bg_request.as_ref().is_none_or(|art| !art.matches(kind, &source)) => {
                self.bg_request = Some(HeroArtwork::new(kind.clone(), source.into_owned()));
            }
            None => self.bg_request = None,
            _ => {}
        }
        if let Some(accent) = accent {
            self.accent.set_target(accent);
        }

        // Smooth hero backdrop crossfade (never snap to black while loading the next image).
        let want_bg = self.bg_request.as_ref().map_or("", |art| art.url.as_str());
        if want_bg != self.bg_cur {
            if want_bg.is_empty() {
                self.bg_cur.clear();
                self.bg_prev.clear();
                self.bg_fade = 1.0;
            } else if img.get(want_bg).is_some() {
                self.bg_prev = std::mem::replace(&mut self.bg_cur, want_bg.to_owned());
                self.bg_fade = 0.0;
            }
        }

        if self.original_theme() {
            let hero_tex_ref = if !self.bg_cur.is_empty() {
                img.get(&self.bg_cur)
            } else if !self.bg_prev.is_empty() {
                img.get(&self.bg_prev)
            } else {
                None
            };
            let acc = self.accent.cur;
            let orb_strength = if self.background_animation() { 0.85 } else { 0.0 };
            self.glass_bg.update(g, hero_tex_ref, &self.orbs, orb_strength, &acc, BG, self.time_s);
        }
    }

    /// The full-bleed crossfading backdrop: muted by one flat scrim in the LG theme, brighter with the
    /// smooth oval vignette and breathing ambient orbs in the Original theme.
    pub(super) fn draw_backdrop(&self, g: &mut Gfx, img: &mut Images) {
        let k = ease(self.bg_fade);
        let has_prev = !self.bg_prev.is_empty();
        let has_cur = !self.bg_cur.is_empty();
        if self.prefs.backgrounds == Backgrounds::Off {
            return;
        }
        if self.minimal_view_on() {
            // Minimal View hides the whole top section: flat background (orbs only), no picture.
            if self.background_animation() {
                self.orbs.draw(g, 0.85, &self.accent.cur);
            }
            return;
        }
        let enhanced = self.enhanced_backgrounds();
        if self.lg_plus() && !enhanced {
            // LG Minimal + removes the backdrop picture: the flat background carries the rows.
            if self.background_animation() {
                self.orbs.draw(g, 0.85, &self.accent.cur);
            }
            return;
        }
        let a0 = if self.original_theme() || enhanced { 0.86 } else { 0.62 };
        if has_prev && (!has_cur || k < 0.999) {
            let a = if has_cur { a0 } else { a0 * (1.0 - k) };
            if let Some(tex) = img.get(&self.bg_prev) {
                g.image(tex, 0.0, 0.0, W, H, 0.0, alpha(0xffff_ffff, a));
            }
        }
        if has_cur {
            if let Some(tex) = img.get(&self.bg_cur) {
                g.image(tex, 0.0, 0.0, W, H, 0.0, alpha(0xffff_ffff, a0 * k));
            }
        }
        if self.original_theme() || enhanced {
            if has_prev || has_cur {
                g.draw_vignette(false, BG);
            }
        } else if has_prev || has_cur {
            g.rect(0.0, 0.0, W, H, rgba(10, 10, 12, 105));
        }
        if self.background_animation() {
            self.orbs.draw(g, 0.85, &self.accent.cur);
        }
    }

    pub(super) fn card_size(c: &Card) -> (f32, f32) {
        match c.kind {
            Kind::Stream | Kind::Channel | Kind::Video | Kind::Clip => (STREAM_W, STREAM_H),
            Kind::Category => (CAT_W, CAT_H),
            Kind::Fav => (FAV_W, FAV_W),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_card(&self, g: &mut Gfx, t: &mut Text, img: &mut Images, c: &Card, x: f32, y: f32, w: f32, h: f32, focused: bool) {
        let acc = self.accent.cur;
        // Focus: a slight scale only (webOS-style); the thin accent ring below carries the rest.
        let k = if focused { 1.0 + 0.035 * ease(self.lift) } else { 1.0 };
        let (cw, ch) = (w * k, h * k);
        let (cx, cy) = (x - (cw - w) / 2.0, y - (ch - h) / 2.0 - if focused { 4.0 * ease(self.lift) } else { 0.0 });
        let rad = theme::CARD_R;
        if c.kind == Kind::Fav {
            self.draw_fav_card(g, t, img, c, x, y, w, focused, (cx, cy, cw));
            return;
        }

        let fade = img.fade(&c.image);
        if c.kind == Kind::Channel {
            if !self.lg_plus() {
                g.rrect(cx, cy, cw, ch, rad, SURFACE);
            }
            let d = ch * 0.58;
            let fade = if c.ghost { fade * 0.45 } else { fade };
            match img.get(&c.image) {
                Some(tex) => g.image(tex, cx + (cw - d) / 2.0, cy + (ch - d) / 2.0 - 8.0, d, d, d / 2.0, alpha(0xffff_ffff, fade)),
                None => g.circle(cx + cw / 2.0, cy + ch / 2.0 - 8.0, d / 2.0, SURFACE_HI),
            }
            g.ring(cx + (cw - d) / 2.0, cy + (ch - d) / 2.0 - 8.0, d, d, d / 2.0, 2.0, rgba(255, 255, 255, 40));
        } else {
            if !self.lg_plus() {
                g.rrect(cx, cy, cw, ch, rad, SURFACE);
            }
            if let Some(tex) = img.get(&c.image) {
                g.image(tex, cx, cy, cw, ch, rad, alpha(0xffff_ffff, fade));
            }
        }

        if focused {
            theme::focus_ring(g, cx, cy, cw, ch, rad, &acc);
        } else if !self.lg_plus() {
            g.ring(cx, cy, cw, ch, rad, 1.0, theme::BORDER);
        }

        match c.kind {
            Kind::Stream => {
                // Flat LIVE badge (solid red, no pulse) and a flat viewers chip.
                let live_lbl = tr("LIVE");
                let lw = t.measure(live_lbl, 17, Weight::Bold) + 24.0;
                theme::chip(g, cx + 12.0, cy + 12.0, lw, 30.0, LIVE);
                t.draw(g, live_lbl, cx + 24.0, cy + 16.0, 17, Weight::Bold, TEXT);

                if c.viewers > 0 {
                    let v = catalog::viewers(c.viewers);
                    let vw = t.measure(&v, 21, Weight::Bold) + 24.0;
                    if !self.lg_plus() {
                        theme::chip(g, cx + 12.0, cy + ch - 46.0, vw, 34.0, theme::CHIP);
                    }
                    t.draw(g, &v, cx + 24.0, cy + ch - 42.0, 21, Weight::Bold, TEXT);
                }
                let name = t.fit(&c.id, 25, Weight::Bold, w);
                t.draw(g, &name, x, y + h + 16.0, 25, Weight::Bold, TEXT);
                draw_card_caption(g, t, &c.title, x, y + h, w);
            }
            Kind::Channel => {
                let name = t.fit(if c.title.is_empty() { &c.id } else { &c.title }, 25, Weight::Bold, w);
                t.draw(g, &name, x, y + h + 16.0, 25, Weight::Bold, TEXT);
                draw_card_caption(g, t, if c.subtitle.is_empty() { tr("Offline") } else { &c.subtitle }, x, y + h, w);
            }
            Kind::Fav => {}
            Kind::Category => {
                let name = t.fit(&c.title, 23, Weight::Bold, w);
                t.draw(g, &name, x, y + h + 14.0, 23, Weight::Bold, TEXT);
            }
            Kind::Video | Kind::Clip => {
                // bolli tiles.ts videoItem: the length at the top, the views at the bottom, the watched part as a bar.
                let len = catalog::clock(c.length);
                let lw = t.measure(&len, 17, Weight::Bold) + 22.0;
                if !self.lg_plus() {
                    theme::chip(g, cx + 12.0, cy + 12.0, lw, 30.0, theme::CHIP);
                }
                t.draw(g, &len, cx + 23.0, cy + 16.0, 17, Weight::Bold, TEXT);
                let v = trf("{0} views", &[&catalog::count(c.viewers)]);
                let vw = t.measure(&v, 21, Weight::Bold) + 24.0;
                if !self.lg_plus() {
                    theme::chip(g, cx + 12.0, cy + ch - 46.0, vw, 34.0, theme::CHIP);
                }
                t.draw(g, &v, cx + 24.0, cy + ch - 42.0, 21, Weight::Bold, TEXT);
                if c.kind == Kind::Video {
                    let part = vodplay::watched_part(&self.resume, &c.id, c.position, c.length) as f32;
                    if part > 0.0 {
                        g.rect(cx, cy + ch - 6.0, cw, 6.0, rgba(255, 255, 255, 60));
                        g.rect(cx, cy + ch - 6.0, cw * part, 6.0, acc.acc);
                    }
                }
                let title = t.fit(&c.title, 23, Weight::Bold, w);
                t.draw(g, &title, x, y + h + 16.0, 23, Weight::Bold, TEXT);
                let sub = if c.kind == Kind::Clip { format!("{}  •  {}", c.login, c.date) } else { format!("{}  •  {}", c.subtitle, c.date) };
                draw_card_caption(g, t, &sub, x, y + h, w);
            }
        }
    }

    pub(super) fn draw_hero_text(&self, g: &mut Gfx, t: &mut Text, c: &Card, y0: f32) {
        if self.minimal_view_on() {
            return;
        }
        if self.text_backgrounds_on() {
            g.rrect(LEFT - 14.0, y0 - 16.0, 1040.0, 300.0, 14.0, rgba(8, 8, 14, 150));
        }
        match c.kind {
            Kind::Stream => {
                // Flat LIVE badge and a flat category chip on the top row.
                let live_lbl = tr("LIVE");
                let lw = t.measure(live_lbl, 19, Weight::Bold) + 28.0;
                theme::chip(g, LEFT, y0, lw, 34.0, LIVE);
                t.draw(g, live_lbl, LEFT + 14.0, y0 + 6.0, 19, Weight::Bold, TEXT);

                if !c.subtitle.is_empty() {
                    let gw = t.measure(&c.subtitle, 19, Weight::Bold) + 28.0;
                    let gx = LEFT + lw + 12.0;
                    if !self.lg_plus() {
                        theme::chip(g, gx, y0, gw, 34.0, theme::CHIP);
                    }
                    t.draw(g, &c.subtitle, gx + 14.0, y0 + 6.0, 19, Weight::Bold, TEXT);
                }

                t.draw(g, &c.id, LEFT, y0 + 50.0, 62, Weight::Bold, TEXT);

                if c.viewers > 0 {
                    t.draw(g, &catalog::viewers(c.viewers), LEFT, y0 + 128.0, 24, Weight::Bold, TEXT);
                }

                for (i, line) in t.wrap(&c.title, 26, Weight::Regular, 920.0, 2).iter().enumerate() {
                    t.draw(g, line, LEFT, y0 + 172.0 + i as f32 * 36.0, 26, Weight::Regular, TEXT);
                }
            }
            Kind::Category => {
                let tag = tr("CATEGORY");
                let tw = t.measure(tag, 18, Weight::Bold) + 28.0;
                if !self.lg_plus() {
                    theme::chip(g, LEFT, y0, tw, 32.0, theme::CHIP);
                }
                t.draw(g, tag, LEFT + 14.0, y0 + 6.0, 18, Weight::Bold, TEXT);

                t.draw(g, &c.title, LEFT, y0 + 50.0, 60, Weight::Bold, TEXT);
                if c.viewers > 0 {
                    t.draw(g, &catalog::viewers(c.viewers), LEFT, y0 + 130.0, 26, Weight::Bold, MUTED);
                }
            }
            Kind::Channel | Kind::Fav => {
                t.draw(g, if c.title.is_empty() { &c.id } else { &c.title }, LEFT, y0 + 50.0, 60, Weight::Bold, TEXT);
                let line = if c.live {
                    format!("{}{}", tr("Live now"), if c.subtitle.is_empty() { String::new() } else { format!("  •  {}", c.subtitle) })
                } else if c.subtitle.is_empty() {
                    tr("Offline channel").into()
                } else {
                    c.subtitle.clone()
                };
                if c.live {
                    g.circle(LEFT + 5.0, y0 + 146.0, 4.5, LIVE);
                    t.draw(g, &line, LEFT + 18.0, y0 + 132.0, 26, Weight::Bold, MUTED);
                } else {
                    t.draw(g, &line, LEFT, y0 + 132.0, 26, Weight::Regular, MUTED);
                }
            }
            Kind::Video | Kind::Clip => {
                let tag = if c.kind == Kind::Clip { tr("CLIP") } else { tr("VIDEO") };
                let tw = t.measure(tag, 18, Weight::Bold) + 28.0;
                if !self.lg_plus() {
                    theme::chip(g, LEFT, y0, tw, 32.0, theme::CHIP);
                }
                t.draw(g, tag, LEFT + 14.0, y0 + 6.0, 18, Weight::Bold, TEXT);
                for (i, line) in t.wrap(&c.title, 44, Weight::Bold, 1300.0, 2).iter().enumerate() {
                    t.draw(g, line, LEFT, y0 + 50.0 + i as f32 * 56.0, 44, Weight::Bold, TEXT);
                }
                let line = trf("{0}  •  {1}  •  {2} views  •  {3}", &[&c.login, &catalog::clock(c.length), &catalog::count(c.viewers), &c.date]);
                t.draw(g, &line, LEFT, y0 + 178.0, 25, Weight::Regular, MUTED);
            }
        }
    }

    /// Rows with the focused one kept at `row_y` (bolli rows.ts), clipped below `clip_top`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_rows(&self, g: &mut Gfx, t: &mut Text, img: &mut Images, rows: &Rows, focus: bool, row_y: f32, clip_top: f32) {
        let acc = self.accent.cur;
        let which = if std::ptr::eq(rows, &self.home) {
            0
        } else if std::ptr::eq(rows, &self.following) {
            1
        } else if std::ptr::eq(rows, &self.results) {
            2
        } else if std::ptr::eq(rows, &self.fav_rows) {
            4
        } else if std::ptr::eq(rows, &self.hist_rows) {
            5
        } else {
            3
        };
        g.clip_push(0.0, clip_top, W, H - clip_top);
        for ri in shelf_range(row_y - rows.scroll, ROW_STEP, clip_top - 320.0, H + 40.0, rows.rows.len()) {
            let r = &rows.rows[ri];
            let y = row_y + ri as f32 * ROW_STEP - rows.scroll;
            if y < clip_top - 320.0 || y > H + 40.0 {
                continue;
            }
            let frow = focus && rows.row == ri;
            let title_col = if frow { TEXT } else { MUTED };
            if r.title.starts_with(super::GRID_MARK) {
                // (a grid's row under its first: no title)
            } else {
                let title = match r.title.as_str() {
                    LATEST_TITLE => tr(LATEST_TITLE),
                    "Live Now" => tr("Live Now"),
                    "All Favorites" => tr("All Favorites"),
                    "Continue Watching" => tr("Continue Watching"),
                    "Recently Watched Channels" => tr("Recently Watched Channels"),
                    "Today" => tr("Today"),
                    "Yesterday" => tr("Yesterday"),
                    "Earlier" => tr("Earlier"),
                    "Channels" => tr("Channels"),
                    "Games" => tr("Games"),
                    "Past Videos" => tr("Past Videos"),
                    "Live channels you follow" => tr("Live channels you follow"),
                    "Live channels we think you'll like" => tr("Live channels we think you'll like"),
                    "Categories we think you'll like" => tr("Categories we think you'll like"),
                    "Live in games you follow" => tr("Live in games you follow"),
                    "Live Followed Channels" => tr("Live Followed Channels"),
                    "Followed Offline Channels" => tr("Followed Offline Channels"),
                    "Past Broadcasts" => tr("Past Broadcasts"),
                    "Recent Broadcasts" => tr("Recent Broadcasts"),
                    "Highlights" => tr("Highlights"),
                    "Uploads" => tr("Uploads"),
                    "Clips" => tr("Clips"),
                    "Popular Clips" => tr("Popular Clips"),
                    other => other,
                };
                if frow {
                    g.rrect(LEFT, y - 48.0, 5.0, 26.0, 2.5, acc.acc);
                    t.draw(g, title, LEFT + 16.0, y - 54.0, 30, Weight::Bold, title_col);
                } else {
                    t.draw(g, title, LEFT, y - 54.0, 30, Weight::Bold, title_col);
                }
            }
            let col = rows.col[ri];
            let (w, h) = r.cards.first().map(Self::card_size).unwrap_or((STREAM_W, STREAM_H));
            let shift = rows.col_scroll.get(ri).copied().unwrap_or(0.0);
            for ci in shelf_range(LEFT - shift, w + GAP, -40.0 - w, W + 40.0, r.cards.len()) {
                let c = &r.cards[ci];
                let x = LEFT + ci as f32 * (w + GAP) - shift;
                if x > W + 40.0 || x + w < -40.0 {
                    continue;
                }
                if y >= clip_top {
                    self.hit(x, y, w, h + 80.0, Hit::Card(which, ri, ci));
                }
                if frow && ci == col {
                    continue;
                }
                self.draw_card(g, t, img, c, x, y, w, h, false);
            }
            if frow {
                if let Some(c) = r.cards.get(col) {
                    // (a favorite being moved stands lifted above the others)
                    let y = if which == 4 && self.moving_row() == Some(ri) { y - 14.0 } else { y };
                    let x = LEFT + col as f32 * (w + GAP) - shift;
                    if which == 4 && self.fav_pv.as_deref() == Some(c.id.as_str()) {
                        // Favorites Previews (bolli grid-preview.ts): the tile without its lift, cut clear over the
                        // picture moving under the page, its focus frame kept.
                        g.punch(x, y, w, h);
                        theme::focus_ring(g, x, y, w, h, theme::CARD_R, &acc);
                        let title = t.fit(&c.title, 23, Weight::Bold, w);
                        t.draw(g, &title, x, y + h + 16.0, 23, Weight::Bold, TEXT);
                        draw_card_caption(g, t, &format!("{}  •  {}", c.subtitle, c.date), x, y + h, w);
                    } else {
                        self.draw_card(g, t, img, c, x, y, w, h, true);
                    }
                }
            }
        }
        g.clip_pop();
    }

    pub(super) fn draw_home(&mut self, g: &mut Gfx, t: &mut Text, img: &mut Images) {
        self.draw_backdrop(g, img);
        if let Some(c) = self.home.focused().cloned() {
            self.draw_hero_text(g, t, &c, 152.0);
        }
        if self.home.rows.is_empty() && self.failed_shown() {
            self.draw_failed(g, t, 520.0);
        } else if self.home.rows.is_empty() {
            let msg = if self.loading { tr("Loading…").to_string() } else { self.error.clone().unwrap_or_else(|| tr("Nothing to show").into()) };
            t.draw_centered(g, &msg, W / 2.0, 600.0, 32, Weight::Regular, MUTED);
        } else {
            self.draw_rows(g, t, img, &self.home, !self.in_menu, 558.0 - self.hero_shift(), 466.0 - self.hero_shift());
        }
        self.draw_menu(g, t);
    }

    /// Following (bolli account/following.ts): Home's look over the followed rows.
    pub(super) fn draw_following(&mut self, g: &mut Gfx, t: &mut Text, img: &mut Images) {
        self.draw_backdrop(g, img);
        if let Some(c) = self.following.focused().cloned() {
            self.draw_hero_text(g, t, &c, 152.0);
        }
        if self.following.rows.is_empty() {
            if self.failed_shown() {
                self.draw_failed(g, t, 520.0);
            } else if self.loading {
                t.draw_centered(g, tr("Loading…"), W / 2.0, 600.0, 32, Weight::Regular, MUTED);
            } else {
                t.draw_centered(g, tr("Follow your favorites!"), W / 2.0, 520.0, 44, Weight::Bold, TEXT);
                t.draw_centered(g, tr("They'll show up here for easy access!"), W / 2.0, 590.0, 28, Weight::Regular, MUTED);
            }
        } else {
            self.draw_rows(g, t, img, &self.following, !self.in_menu, 558.0 - self.hero_shift(), 466.0 - self.hero_shift());
        }
        self.draw_menu(g, t);
    }

    /// Bolli's Favorites tab: Home's look over its rows; with no favorites it says how to add one (focus stays on the
    /// menu).
    pub(super) fn draw_favorites(&mut self, g: &mut Gfx, t: &mut Text, img: &mut Images) {
        self.draw_backdrop(g, img);
        if let Some(c) = self.fav_rows.focused().cloned() {
            self.draw_hero_text(g, t, &c, 152.0);
        }
        if self.fav_rows.rows.is_empty() {
            if !self.favs.is_empty() && !self.fav_answered {
                t.draw_centered(g, tr("Loading…"), W / 2.0, 600.0, 32, Weight::Regular, MUTED);
            } else {
                t.draw_centered(g, tr("No favorites yet"), W / 2.0, 520.0, 44, Weight::Bold, TEXT);
                t.draw_centered(g, tr("Hold OK on a channel, or use the star on its page."), W / 2.0, 590.0, 28, Weight::Regular, MUTED);
            }
        } else {
            self.draw_rows(g, t, img, &self.fav_rows, !self.in_menu, 558.0 - self.hero_shift(), 466.0 - self.hero_shift());
        }
        self.draw_menu(g, t);
    }

    /// Watch History's own page (bolli history.ts).
    pub(super) fn draw_history(&mut self, g: &mut Gfx, t: &mut Text, img: &mut Images) {
        self.draw_backdrop(g, img);
        if let Some(c) = self.hist_rows.focused().cloned() {
            self.draw_hero_text(g, t, &c, 152.0);
        }
        if self.hist_rows.rows.is_empty() {
            t.draw_centered(g, tr("Nothing watched yet"), W / 2.0, 520.0, 44, Weight::Bold, TEXT);
            t.draw_centered(g, tr("Streams and past broadcasts you watch show here, newest first."), W / 2.0, 590.0, 28, Weight::Regular, MUTED);
        } else {
            self.draw_rows(g, t, img, &self.hist_rows, !self.in_menu, 558.0 - self.hero_shift(), 466.0 - self.hero_shift());
        }
        self.draw_menu(g, t);
    }

    /// A favorite's round card (bolli tiles.ts FAVORITE_CHANNEL): its avatar, in a red ring with LIVE while live;
    /// under it its name and what it plays, or when it was last live.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_fav_card(&self, g: &mut Gfx, t: &mut Text, img: &mut Images, c: &Card, x: f32, y: f32, w: f32, focused: bool, (cx, cy, d): (f32, f32, f32)) {
        let acc = self.accent.cur;
        let r = d / 2.0;
        let fade = img.fade(&c.image);
        match img.get(&c.image) {
            Some(tex) => g.image(tex, cx, cy, d, d, r, alpha(0xffff_ffff, fade)),
            None => g.circle(cx + r, cy + r, r, SURFACE_HI),
        }
        if c.live {
            g.ring_out(cx, cy, d, d, r, 4.0, LIVE);
            let live_lbl = tr("LIVE");
            let lw = t.measure(live_lbl, 17, Weight::Bold) + 24.0;
            g.rrect(cx + (d - lw) / 2.0, cy + d - 18.0, lw, 30.0, 8.0, LIVE);
            t.draw_centered(g, live_lbl, cx + d / 2.0, cy + d - 14.0, 17, Weight::Bold, TEXT);
        } else if !self.lg_plus() {
            g.ring(cx, cy, d, d, r, 1.5, rgba(255, 255, 255, 40));
        }
        if focused {
            // Outside the LIVE ring while live, so both state colours stay readable.
            let o = if c.live { 5.0 } else { 0.0 };
            g.ring_out(cx - o, cy - o, d + 2.0 * o, d + 2.0 * o, r + o, 3.0, acc.acc);
        }
        let name = t.fit(if c.title.is_empty() { &c.id } else { &c.title }, 23, Weight::Bold, w);
        let nw = t.measure(&name, 23, Weight::Bold);
        t.draw(g, &name, x + (w - nw) / 2.0, y + w + 22.0, 23, Weight::Bold, TEXT);
        if !c.subtitle.is_empty() {
            let line = t.fit(&c.subtitle, 19, Weight::Regular, w);
            let lw = t.measure(&line, 19, Weight::Regular);
            t.draw(g, &line, x + (w - lw) / 2.0, y + w + 54.0, 19, Weight::Regular, MUTED);
        }
    }

    pub(super) fn draw_browse(&mut self, g: &mut Gfx, t: &mut Text, img: &mut Images) {
        // Browse is a dense 8-column portrait poster wall on the flat background (the
        // posters carry it; no stretched full-screen art behind them). The focused
        // category still sets the accent colour via sync_theme.
        if self.original_theme() {
            // The blurred ambient wash from the focused category's cover art, behind the poster wall.
            let btex = self.glass_bg.tex_id();
            if btex != 0 {
                g.image_uv_id(btex, 0.0, 0.0, W, H, 0.0, alpha(0xffff_ffff, 0.62), [0.0, 1.0, 1.0, 0.0]);
                g.draw_vignette(false, BG);
            }
        }
        if self.background_animation() {
            self.orbs.draw(g, 0.88, &self.accent.cur);
        }
        if self.browse.is_empty() {
            self.draw_menu(g, t);
            if self.failed_shown() {
                self.draw_failed(g, t, 480.0);
                return;
            }
            t.draw_centered(g, if self.loading { tr("Loading…") } else { tr("Nothing to show") }, W / 2.0, 500.0, 32, Weight::Regular, MUTED);
            return;
        }
        let step = 414.0;
        let start = (W - (BROWSE_PER as f32 * (BROWSE_W + BROWSE_GAP) - BROWSE_GAP)) / 2.0;
        g.clip_push(0.0, 128.0, W, H - 128.0);
        let pos = |i: usize| (start + (i % BROWSE_PER) as f32 * (BROWSE_W + BROWSE_GAP), 210.0 + (i / BROWSE_PER) as f32 * step);
        for (i, c) in self.browse.iter().enumerate() {
            let (x, y) = pos(i);
            let y = y - self.browse_scroll;
            if y > H || y + step < 0.0 || (!self.in_menu && i == self.browse_focus) {
                continue;
            }
            self.draw_card(g, t, img, c, x, y, BROWSE_W, BROWSE_H, false);
            draw_browse_count(g, t, c, x, y, false);
            if y > 128.0 {
                self.hit(x, y, BROWSE_W, BROWSE_H + 70.0, Hit::Browse(i));
            }
        }
        if !self.in_menu {
            if let Some(c) = self.browse.get(self.browse_focus) {
                let (x, y) = pos(self.browse_focus);
                let y = y - self.browse_scroll;
                self.draw_card(g, t, img, c, x, y, BROWSE_W, BROWSE_H, true);
                draw_browse_count(g, t, c, x, y, true);
                self.hit(x, y, BROWSE_W, BROWSE_H + 70.0, Hit::Browse(self.browse_focus));
            }
        }
        g.clip_pop();
        self.draw_menu(g, t);
    }

    pub(super) fn draw_category(&mut self, g: &mut Gfx, t: &mut Text, img: &mut Images) {
        self.draw_backdrop(g, img);

        if self.cat_back_focus {
            let acc = self.accent.cur;
            if self.lg_plus() {
                theme::accent_fill(g, 56.0, 34.0, 54.0, 54.0, theme::RADIUS, &acc);
                self.icons.draw(g, Icon::Back, 68.0, 46.0, 30.0, acc.fg);
            } else {
                theme::accent_fill(g, 56.0, 34.0, 152.0, 52.0, theme::RADIUS, &acc);
                t.draw_centered(g, tr("‹  Back"), 56.0 + 76.0, 46.0, 24, Weight::Bold, acc.fg);
            }
        } else if self.lg_plus() {
            draw_back_arrow(&mut self.icons, g, self.accent.cur.acc);
        } else {
            theme::panel(g, 56.0, 34.0, 152.0, 52.0, theme::RADIUS);
            t.draw_centered(g, tr("‹  Back"), 56.0 + 76.0, 46.0, 24, Weight::Bold, TEXT);
        }

        t.draw(g, &self.cat_name, LEFT, 108.0, 52, Weight::Bold, TEXT);
        t.draw(g, tr("Live channels"), LEFT, 172.0, 25, Weight::Bold, MUTED);

        if self.cat_cards.is_empty() && self.failed_shown() {
            self.draw_failed(g, t, 500.0);
            return;
        }
        if self.cat_cards.is_empty() {
            t.draw_centered(g, if self.loading { tr("Loading…") } else { tr("No live channels") }, W / 2.0, 540.0, 32, Weight::Regular, MUTED);
            return;
        }
        g.clip_push(0.0, 212.0, W, H - 212.0);
        let row_h = STREAM_H + 114.0;
        let pos = |i: usize| (LEFT + (i % CAT_PER) as f32 * (STREAM_W + GAP), 248.0 + (i / CAT_PER) as f32 * row_h);
        for (i, c) in self.cat_cards.iter().enumerate() {
            let (x, y) = pos(i);
            let y = y - self.cat_scroll;
            if y > H || y + row_h < 0.0 {
                continue;
            }
            if y > 212.0 {
                self.hit(x, y, STREAM_W, STREAM_H + 80.0, Hit::Cat(i));
            }
            if i == self.cat_focus {
                continue;
            }
            self.draw_card(g, t, img, c, x, y, STREAM_W, STREAM_H, false);
        }
        if let Some(c) = self.cat_cards.get(self.cat_focus) {
            let (x, y) = pos(self.cat_focus);
            self.draw_card(g, t, img, c, x, y - self.cat_scroll, STREAM_W, STREAM_H, !self.cat_back_focus);
        }
        g.clip_pop();
    }

    /// The channel page's preview box (bolli preview.ts): its picture until the video moves, then cut clear over it;
    /// LIVE in its corner for a live stream.
    fn draw_preview_box(&self, g: &mut Gfx, t: &mut Text, img: &mut Images, (px, py, pw, ph): (f32, f32, f32, f32), moving: bool) {
        let Some(c) = &self.channel else { return };
        if moving {
            g.punch(px, py, pw, ph);
        } else {
            let thumb = c.live.as_ref().map(|s| catalog::stream_card(s).image).or_else(|| self.ch_latest.as_ref().map(|v| v.image.clone())).unwrap_or_default();
            match img.get(&thumb) {
                Some(tex) => g.image(tex, px, py, pw, ph, theme::CARD_R, 0xffffffff),
                None => g.rrect(px, py, pw, ph, theme::CARD_R, rgba(255, 255, 255, 16)),
            }
        }
        g.ring(px, py, pw, ph, theme::CARD_R, 1.0, theme::BORDER);
        if let Some(s) = &c.live {
            let live_lbl = tr("LIVE");
            let lw = t.measure(live_lbl, 20, Weight::Bold) + 24.0;
            g.rrect(px + 14.0, py + 14.0, lw, 32.0, 6.0, LIVE);
            t.draw(g, live_lbl, px + 26.0, py + 18.0, 20, Weight::Bold, TEXT);
            let v = catalog::viewers(s.viewers);
            let vw = t.measure(&v, 20, Weight::Bold) + 24.0;
            g.rrect(px + 14.0, py + ph - 46.0, vw, 32.0, 6.0, rgba(0, 0, 0, 170));
            t.draw(g, &v, px + 26.0, py + ph - 42.0, 20, Weight::Bold, TEXT);
        }
    }

    pub(super) fn draw_channel(&mut self, g: &mut Gfx, t: &mut Text, img: &mut Images, moving: bool) {
        let acc = self.accent.cur;
        self.draw_backdrop(g, img);
        // Focus in the rows: the header gives way to them (bolli channel.ts), the rows move up.
        let up = ((900.0 - self.ch_rows_y) / 540.0).clamp(0.0, 1.0);
        let raised = self.preview_rect().filter(|_| self.ch_in_rows);
        if up > 0.5 {
            if let Some(c) = &self.channel {
                if self.lg_plus() {
                    draw_back_arrow(&mut self.icons, g, self.accent.cur.acc);
                } else {
                    theme::panel(g, 56.0, 34.0, 174.0, 52.0, theme::RADIUS);
                    t.draw_centered(g, tr("‹  Go Back"), 56.0 + 87.0, 46.0, 24, Weight::Bold, TEXT);
                }
                if let Some(tex) = img.get(&c.avatar) {
                    g.image(tex, LEFT, 120.0, 88.0, 88.0, 44.0, 0xffffffff);
                }
                t.draw(g, &c.display_name, LEFT + 112.0, 128.0, 44, Weight::Bold, TEXT);
                if let Some(f) = self.ch_rows.focused() {
                    let room = if raised.is_some() { super::preview::PV_RAISED.0 - 32.0 - LEFT - 112.0 } else { 1500.0 };
                    let line = t.fit(&f.title, 26, Weight::Regular, room);
                    t.draw(g, &line, LEFT + 112.0, 184.0, 26, Weight::Regular, MUTED);
                }
            }
            // Keep Preview: the rows go under the raised box (cut at its end), the box clear over its video.
            if let Some(b) = raised {
                self.draw_rows(g, t, img, &self.ch_rows, true, self.ch_rows_y, b.1 + b.3 + 24.0);
                self.draw_preview_box(g, t, img, b, moving);
            } else {
                self.draw_rows(g, t, img, &self.ch_rows, true, self.ch_rows_y, 230.0);
            }
            return;
        }

        if self.lg_plus() {
            draw_back_arrow(&mut self.icons, g, self.accent.cur.acc);
        } else {
            theme::panel(g, 56.0, 34.0, 174.0, 52.0, theme::RADIUS);
            t.draw_centered(g, tr("‹  Go Back"), 56.0 + 87.0, 46.0, 24, Weight::Bold, TEXT);
        }

        let Some(c) = &self.channel else {
            if self.failed_shown() {
                self.draw_failed(g, t, 460.0);
                return;
            }
            t.draw_centered(g, tr("Loading…"), W / 2.0, 500.0, 32, Weight::Regular, MUTED);
            return;
        };

        // The channel panel: one flat matte surface.
        theme::panel(g, 72.0, 136.0, W - 144.0, 560.0, 16.0);

        let (ax, ay, d) = (128.0, 196.0, 180.0);
        match img.get(&c.avatar) {
            Some(tex) => g.image(tex, ax, ay, d, d, d / 2.0, 0xffffffff),
            None => g.circle(ax + d / 2.0, ay + d / 2.0, d / 2.0, SURFACE_HI),
        }
        g.ring(ax, ay, d, d, d / 2.0, 1.0, theme::BORDER);

        let x = ax + d + 48.0;
        let (status, is_live) = if c.live.is_some() { (tr("LIVE NOW"), true) } else { (tr("OFFLINE"), false) };
        let sw = t.measure(status, 20, Weight::Bold) + 28.0;
        if is_live || !self.lg_plus() {
            theme::chip(g, x, ay, sw, 34.0, if is_live { LIVE } else { SURFACE_HI });
        }
        t.draw(g, status, x + 14.0, ay + 6.0, 20, Weight::Bold, if is_live { TEXT } else { MUTED });

        t.draw(g, &c.display_name, x, ay + 48.0, 56, Weight::Bold, TEXT);
        let fol = trf("{0} followers", &[&catalog::count(c.followers)]);
        t.draw(g, &fol, x, ay + 122.0, 26, Weight::Regular, MUTED);

        if !c.description.is_empty() {
            t.draw(g, &trf("About {0}:", &[&c.display_name]), ax, ay + 268.0, 26, Weight::Bold, TEXT);
            for (i, line) in t.wrap(&c.description, 24, Weight::Regular, 980.0, 4).iter().enumerate() {
                t.draw(g, line, ax, ay + 308.0 + i as f32 * 34.0, 24, Weight::Regular, MUTED);
            }
        }

        let (px, py, pw, ph) = super::preview::PV_BOX;
        self.draw_preview_box(g, t, img, (px, py, pw, ph), moving);

        // The buttons: Follow (signed in) and Watch, the focused one lit.
        let btns = self.ch_buttons();
        let fi = self.ch_btn.min(btns.len() - 1);
        let fav_label = if self.favs.contains(&c.id) { tr("★  Favorited") } else { tr("☆  Favorite") };
        let follow_label = if c.followed == Some(true) { tr("Unfollow") } else { tr("Follow") };
        let fav_x = if btns.contains(&ChBtn::Follow) { x + t.measure(follow_label, 27, Weight::Bold) + 72.0 + 20.0 } else { x };
        for (i, b) in btns.iter().enumerate() {
            let (label, bx, by) = match b {
                ChBtn::Follow => (follow_label, x, ay + 176.0),
                ChBtn::Favorite => (fav_label, fav_x, ay + 176.0),
                ChBtn::Watch => (if c.live.is_some() { tr("Watch Live") } else { tr("Watch Latest Video") }, px, py + ph + 28.0),
            };
            let w = t.measure(label, 27, Weight::Bold) + 72.0;
            self.hit(bx, by, w, 66.0, Hit::ChBtn(i));
            let focused = i == fi;
            if focused {
                theme::accent_fill(g, bx, by, w, 66.0, theme::RADIUS, &acc);
            } else {
                theme::panel(g, bx, by, w, 66.0, theme::RADIUS);
            }
            t.draw_centered(g, label, bx + w / 2.0, by + 17.0, 27, Weight::Bold, if focused { acc.fg } else { TEXT });
        }

        if let Some(s) = &c.live {
            let title = t.fit(&s.title, 28, Weight::Bold, 1600.0);
            t.draw(g, &title, 128.0, 748.0, 28, Weight::Bold, TEXT);
            t.draw(g, &format!("{}  •  {}", s.game, catalog::viewers(s.viewers)), 128.0, 794.0, 25, Weight::Regular, MUTED);
        }
        if !self.ch_rows.rows.is_empty() {
            self.draw_rows(g, t, img, &self.ch_rows, false, self.ch_rows_y, 820.0);
        }
    }

    pub(super) fn draw_signin(&mut self, g: &mut Gfx, t: &mut Text) {
        let acc = self.accent.cur;
        if self.background_animation() {
            self.orbs.draw(g, 1.05, &acc);
        }

        if self.lg_plus() {
            draw_back_arrow(&mut self.icons, g, self.accent.cur.acc);
        } else {
            theme::panel(g, 56.0, 34.0, 152.0, 52.0, theme::RADIUS);
            t.draw_centered(g, tr("‹  Back"), 56.0 + 76.0, 46.0, 24, Weight::Bold, TEXT);
        }

        // The welcome + code card: one flat matte surface.
        theme::panel(g, 96.0, 160.0, 920.0, 760.0, 16.0);
        t.draw(g, tr("Join the Twitch community!"), 156.0, 224.0, 50, Weight::Bold, TEXT);
        t.draw(g, tr("Scan the QR code with your phone, or enter the code below:"), 156.0, 304.0, 26, Weight::Regular, MUTED);

        match &self.sign_code {
            Some((code, uri, qr)) => {
                t.draw(g, &trf("Go to {0}", &[uri]), 156.0, 460.0, 28, Weight::Bold, acc.acc);
                theme::panel_color(g, 156.0, 520.0, 780.0, 160.0, theme::RADIUS, SURFACE_HI);
                t.draw_centered(g, code, 156.0 + 390.0, 548.0, 92, Weight::Bold, TEXT);

                // Crisp white QR card on the right (flat, no shadow).
                let n = qr.size();
                let m = (520.0 / n as f32).floor();
                let side = m * n as f32;
                let (qx, qy) = (1450.0 - side / 2.0, H / 2.0 - side / 2.0);
                g.rrect(qx - 38.0, qy - 38.0, side + 76.0, side + 76.0, 16.0, 0xffffffff);
                g.ring(qx - 38.0, qy - 38.0, side + 76.0, side + 76.0, 16.0, 1.0, theme::BORDER);
                for y in 0..n {
                    for x in 0..n {
                        if qr.get_module(x, y) {
                            g.rect((qx + x as f32 * m).round(), (qy + y as f32 * m).round(), m, m, BG);
                        }
                    }
                }
            }
            None => {
                let msg = self.sign_error.clone().map(|e| trf("Could not get a code: {0}", &[&e])).unwrap_or_else(|| tr("Requesting code…").into());
                let msg = t.fit(&msg, 28, Weight::Regular, 800.0);
                t.draw(g, &msg, 156.0, 560.0, 28, Weight::Regular, MUTED);
            }
        }
    }

    pub(super) fn draw_profile(&mut self, g: &mut Gfx, t: &mut Text) {
        let acc = self.accent.cur;
        if self.background_animation() {
            self.orbs.draw(g, 0.95, &acc);
        }

        t.draw(g, tr("Your Profile"), LEFT, 176.0, 52, Weight::Bold, TEXT);
        if let Some(a) = &self.account {
            t.draw(g, &trf("Signed in as {0}", &[a]), LEFT, 250.0, 28, Weight::Regular, MUTED);
        }
        for (i, label) in [tr("Sign Out"), tr("Go back")].iter().enumerate() {
            let y = 340.0 + i as f32 * 124.0;
            self.hit(LEFT, y, 760.0, 96.0, Hit::Profile(i));
            let focused = !self.in_menu && self.prof_focus == i;
            if focused {
                theme::accent_fill(g, LEFT, y, 760.0, 96.0, theme::RADIUS, &acc);
            } else {
                theme::panel(g, LEFT, y, 760.0, 96.0, theme::RADIUS);
            }
            t.draw(g, label, LEFT + 40.0, y + 30.0, 30, Weight::Bold, if focused { acc.fg } else { TEXT });
        }
        self.draw_menu(g, t);
    }
}
