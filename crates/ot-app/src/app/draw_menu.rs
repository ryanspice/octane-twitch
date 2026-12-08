//! Top navigation bar drawing: flat webOS-style bar — matte panels, hairline borders, one
//! sliding flat accent pill behind the focused tab.

use super::*;

impl App {
    /// Flat top bar: brand panel (plus Home's refresh button), the centered tab bar
    /// (`Home · History · Favorites · Following · Browse · Search`), Account and the 24h clock.
    pub(super) fn draw_menu(&mut self, g: &mut Gfx, t: &mut Text) {
        let acc = self.accent.cur;
        let bar_cy = 58.0;

        // 1. Top-left brand: the panel and wordmark, or (LG Minimal +) the logo mark alone, no chrome.
        let plus = self.lg_plus();
        let brand_w = if plus { 12.0 + 44.0 } else { 12.0 + 44.0 + 12.0 + t.measure("Octane", 30, Weight::Bold) + 28.0 };
        let brand_h = 64.0;
        let (bx, by) = (56.0, bar_cy - brand_h / 2.0);
        if !plus {
            theme::panel(g, bx, by, brand_w, brand_h, theme::RADIUS);
        }
        if plus && self.screen == Screen::Home {
            // LG Minimal + merges Home's refresh into the logo itself.
            self.hit(bx, by, brand_w, brand_h, Hit::Refresh);
            if self.in_menu && self.menu_refresh {
                theme::accent_fill(g, bx + 7.0, bar_cy - 27.0, 54.0, 54.0, theme::RADIUS, &acc);
            }
        }
        let logo = self.logo.get_or_insert_with(|| {
            let im = image::load_from_memory(include_bytes!("../ui/logo-menu.png")).expect("logo").to_rgba8();
            crate::ui::gfx::Texture::upload(im.as_raw(), im.width() as i32, im.height() as i32, false, 1.0)
        });
        let logo_tint = if plus && self.loading { alpha(0xffff_ffff, 0.5) } else { 0xffff_ffff };
        g.image(logo, bx + 12.0, bar_cy - 22.0, 44.0, 44.0, 0.0, logo_tint);
        if !plus {
            t.draw(g, "Octane", bx + 68.0, bar_cy - 18.0, 30, Weight::Bold, TEXT);
        }

        // 1b. Home's refresh button right of the brand panel (in LG Minimal + the logo itself refreshes).
        if self.screen == Screen::Home && !plus {
            let (rx, ry) = (bx + brand_w + 16.0, bar_cy - 32.0);
            let ref_focused = self.in_menu && self.menu_refresh;
            self.hit(rx, ry, 64.0, 64.0, Hit::Refresh);
            if ref_focused {
                theme::accent_fill(g, rx, ry, 64.0, 64.0, theme::RADIUS, &acc);
            } else if !plus {
                theme::panel(g, rx, ry, 64.0, 64.0, theme::RADIUS);
            }
            let base_fg = if ref_focused { acc.fg } else { TEXT };
            let fg = if self.loading { alpha(base_fg, 0.5) } else { base_fg };
            self.icons.draw(g, Icon::Refresh, rx + 16.0, ry + 16.0, 32.0, fg);
        }

        // 2. Centered flat tab bar.
        let menu = self.menu_items();
        let here = match self.screen {
            Screen::Home => Some("Home"),
            Screen::History => Some("History"),
            Screen::Favorites => Some("Favorites"),
            Screen::Following => Some("Following"),
            Screen::Browse => Some("Browse"),
            Screen::Search => Some("Search"),
            _ => None,
        };
        let current = match self.screen {
            Screen::Profile | Screen::Settings => menu.len(),
            _ => here.and_then(|n| menu.iter().position(|m| *m == n)).unwrap_or(self.menu.min(menu.len() - 1)),
        };

        // Measure translated tab labels; shrink horizontal padding only if the capsule would crowd the left buttons.
        let left_bound = if self.screen == Screen::Home && !plus {
            bx + brand_w + 16.0 + 64.0 + 16.0
        } else {
            bx + brand_w + 16.0
        };
        let mut raw_w = vec![0.0f32; menu.len()];
        let mut text_sum = 0.0f32;
        for (i, m) in menu.iter().enumerate() {
            raw_w[i] = t.measure(tr(m), 28, Weight::Bold);
            text_sum += raw_w[i];
        }
        let gaps_w = 16.0 + (menu.len().saturating_sub(1) as f32) * 8.0;
        let max_total = (W - 2.0 * left_bound).max(200.0);
        let pad = if text_sum + gaps_w + (menu.len() as f32) * 46.0 <= max_total {
            46.0
        } else {
            ((max_total - text_sum - gaps_w) / (menu.len().max(1) as f32)).clamp(20.0, 46.0)
        };
        let mut widths = vec![0.0f32; menu.len()];
        let mut total_w = 16.0;
        for i in 0..menu.len() {
            widths[i] = raw_w[i] + pad;
            total_w += widths[i];
            if i + 1 < menu.len() {
                total_w += 8.0;
            }
        }
        let cap_h = 74.0;
        let cap_x = ((W - total_w) / 2.0).max(left_bound);
        let cap_y = bar_cy - cap_h / 2.0;
        if !plus {
            theme::panel(g, cap_x, cap_y, total_w, cap_h, 18.0);
        }

        let mut tab_x = vec![0.0f32; menu.len()];
        let mut cx = cap_x + 8.0;
        for i in 0..menu.len() {
            tab_x[i] = cx;
            cx += widths[i] + 8.0;
        }

        // Smooth sliding pill position + gentle stretch.
        let active_idx = if self.in_menu && !self.menu_refresh && self.menu < menu.len() { self.menu } else { current.min(menu.len() - 1) };
        let (target_x, target_w) = (tab_x[active_idx], widths[active_idx]);
        if !self.nav_init {
            self.nav_px = target_x;
            self.nav_pw = target_w;
            self.nav_init = true;
        } else {
            let prev_x = self.nav_px;
            self.nav_px += (target_x - self.nav_px) * 0.24;
            self.nav_pw += (target_w - self.nav_pw) * 0.24;
            let vel = (self.nav_px - prev_x).abs();
            if vel > 0.3 {
                self.nav_dir = if self.nav_px > prev_x { 1.0 } else { -1.0 };
                self.nav_stretch = (self.nav_stretch + (vel / 48.0).min(1.0) * 0.45).min(1.0);
            }
        }

        // Current tab's flat marker when focus is in the content.
        if (!self.in_menu || self.menu_refresh) && current < menu.len() && !plus {
            let (tx, tw) = (tab_x[current], widths[current]);
            let (ty, th) = (bar_cy - 29.0, 58.0);
            g.rrect(tx, ty, tw, th, theme::RADIUS, rgba(255, 255, 255, 22));
        }

        // Sliding flat accent pill when the top bar has focus.
        if self.nav_pill_a > 0.01 {
            theme::nav_pill(g, self.nav_px, bar_cy - 30.0, self.nav_pw, 60.0, self.nav_stretch, self.nav_pill_a, &acc);
        }

        // Tab labels: on the accent pill, the current tab in primary text, the rest muted.
        for (i, m) in menu.iter().enumerate() {
            let focused = self.in_menu && !self.menu_refresh && i == self.menu;
            let is_cur = i == current && (!self.in_menu || self.menu_refresh);
            let col = if focused { acc.fg } else if is_cur { TEXT } else { MUTED };
            t.draw_centered(g, tr(m), tab_x[i] + widths[i] / 2.0, bar_cy - 17.0, 28, if focused || is_cur { Weight::Bold } else { Weight::Regular }, col);
            self.hit(tab_x[i], cap_y, widths[i], cap_h, Hit::Menu(i));
        }

        // 3. Far-right: the 24h clock. In LG Minimal + there is no account panel: the clock itself takes
        // its place in the menu focus (highlight it and OK opens Settings, as the account panel did).
        let clock = local_clock();
        let clock_w = t.measure(&clock, 28, Weight::Bold) + 46.0;
        let clock_h = 64.0;
        let (clk_x, clk_y) = (W - 56.0 - clock_w, bar_cy - clock_h / 2.0);
        if plus {
            let focused = self.in_menu && !self.menu_refresh && self.menu == menu.len();
            self.hit(clk_x, clk_y, clock_w, clock_h, Hit::Menu(menu.len()));
            if focused {
                theme::accent_fill(g, clk_x, clk_y, clock_w, clock_h, theme::RADIUS, &acc);
            }
            t.draw_centered(g, &clock, clk_x + clock_w / 2.0, bar_cy - 17.0, 28, Weight::Bold, if focused { acc.fg } else { TEXT });
            return;
        }
        theme::panel(g, clk_x, clk_y, clock_w, clock_h, theme::RADIUS);
        t.draw_centered(g, &clock, clk_x + clock_w / 2.0, bar_cy - 17.0, 28, Weight::Bold, TEXT);

        // 4. Right-of-center (just left of Clock): the Account panel.
        let label = self.account.clone().unwrap_or_else(|| tr("Sign In").into());
        let acc_w = t.measure(&label, 25, Weight::Bold) + 74.0;
        let acc_h = 64.0;
        let (ax, ay) = (clk_x - 16.0 - acc_w, bar_cy - acc_h / 2.0);
        let acc_focused = self.in_menu && !self.menu_refresh && self.menu == menu.len();
        self.hit(ax, ay, acc_w, acc_h, Hit::Menu(menu.len()));
        if acc_focused {
            theme::accent_fill(g, ax, ay, acc_w, acc_h, theme::RADIUS, &acc);
        } else {
            theme::panel(g, ax, ay, acc_w, acc_h, theme::RADIUS);
        }
        let fg = if acc_focused { acc.fg } else { TEXT };
        theme::draw_user_icon(g, ax + 30.0, bar_cy, 24.0, fg);
        t.draw(g, &label, ax + 50.0, bar_cy - 15.0, 25, Weight::Bold, fg);
    }
}
