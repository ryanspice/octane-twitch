//! Top navigation bar drawing (Stremio Origin Liquid Glass top bar).

use super::*;

fn tab_icon(name: &str) -> Icon {
    match name {
        "Home" => Icon::Home,
        "History" => Icon::History,
        "Favorites" => Icon::Star,
        "Following" => Icon::Heart,
        "Browse" => Icon::Browse,
        "Search" => Icon::Search,
        _ => Icon::Home,
    }
}

impl App {
    fn upload_menu_logo(png: &[u8]) -> crate::ui::gfx::Texture {
        let im = image::load_from_memory(png).expect("logo").to_rgba8();
        crate::ui::gfx::Texture::upload(im.as_raw(), im.width() as i32, im.height() as i32, false, 1.0)
    }

    /// Floating Stremio Origin Liquid Glass top bar:
    /// - Left: Liquid Glass brand pill (the Octane mark and name), plus a circular refresh button on Home
    /// - Center: refractive Liquid Glass capsule (`Home · History · Favorites · Following · Browse · Search`) with elastic sliding accent pill
    /// - Right: Liquid Glass Account pill + Liquid Glass 24h live Clock pill (`23:21`)
    pub(super) fn draw_menu(&mut self, g: &mut Gfx, t: &mut Text) {
        if glass::MINIMAL_PLUS {
            return self.draw_plain_menu(g, t);
        }
        let acc = self.accent.cur;
        let btex = self.glass_bg.tex_id();
        let bar_cy = 58.0;

        // 1. Top-left sleek Liquid Glass brand pill (wider, measured against "Octane").
        let brand_w = 12.0 + 44.0 + 12.0 + t.measure("Octane", 30, Weight::Bold) + 28.0;
        let brand_h = 64.0;
        let (bx, by) = (56.0, bar_cy - brand_h / 2.0);
        glass::lglass_liquid(g, btex, bx, by, brand_w, brand_h, brand_h / 2.0, 0.92, 0.10, 1, self.time_s, &acc);
        let logo = self.logo.get_or_insert_with(|| {
            Self::upload_menu_logo(include_bytes!("../ui/logo-menu.png"))
        });
        g.image(logo, bx + 12.0, bar_cy - 22.0, 44.0, 44.0, 0.0, rgba(255, 255, 255, 255));
        t.draw(g, "Octane", bx + 68.0, bar_cy - 18.0, 30, Weight::Bold, TEXT);

        // 1b. Circular Home refresh button right of the brand pill.
        if self.screen == Screen::Home {
            let (rx, ry) = (bx + brand_w + 16.0, bar_cy - 32.0);
            let ref_focused = self.in_menu && self.menu_refresh;
            self.hit(rx, ry, 64.0, 64.0, Hit::Refresh);
            if ref_focused {
                glass::lglass_accent(g, rx, ry, 64.0, 64.0, 32.0, 1.0, &acc);
            } else {
                glass::lglass_liquid(g, btex, rx, ry, 64.0, 64.0, 32.0, 0.92, 0.08, 4, self.time_s, &acc);
            }
            let base_fg = if ref_focused { acc.fg } else { TEXT };
            let fg = if self.loading { alpha(base_fg, 0.5) } else { base_fg };
            self.icons.draw(g, Icon::Refresh, rx + 16.0, ry + 16.0, 32.0, fg);
        }

        // 2. Measure right-side PiP (when active), Clock, and Account pills first so the tab capsule centers in the free space.
        let pip_pill: Option<(String, f32, f32, f32)> = if self.pip.is_some() {
            let raw_pip = self
                .pl_channel
                .as_ref()
                .map(|c| c.display_name.clone())
                .unwrap_or_else(|| self.play_login());
            let pip_label = t.fit(&raw_pip, 22, Weight::Bold, 120.0);
            let pip_w = 24.0 + 26.0 + 8.0 + t.measure(&pip_label, 22, Weight::Bold) + 20.0;
            let pip_h = 64.0;
            Some((pip_label, W - 56.0 - pip_w, bar_cy - pip_h / 2.0, pip_w))
        } else {
            None
        };
        let clock = local_clock();
        let clock_w = t.measure(&clock, 28, Weight::Bold) + 46.0;
        let clock_h = 64.0;
        let clock_right = pip_pill.as_ref().map(|(_, px, _, _)| px - 16.0).unwrap_or(W - 56.0);
        let (clk_x, clk_y) = (clock_right - clock_w, bar_cy - clock_h / 2.0);

        let raw_label = self.account.clone().unwrap_or_else(|| tr("Sign In").into());
        let label = t.fit(&raw_label, 25, Weight::Bold, 260.0);
        let acc_w = t.measure(&label, 25, Weight::Bold) + 74.0;
        let acc_h = 64.0;
        let (ax, ay) = (clk_x - 16.0 - acc_w, bar_cy - acc_h / 2.0);

        // 3. Centered floating Liquid Glass tab capsule inside [left_bound, right_bound].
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

        // Measure translated tab labels; shrink horizontal padding to fit between the left buttons and Account pill.
        let left_bound = if self.screen == Screen::Home {
            bx + brand_w + 16.0 + 64.0 + 16.0
        } else {
            bx + brand_w + 16.0
        };
        let right_bound = ax - 16.0;
        let mut raw_w = vec![0.0f32; menu.len()];
        let mut text_sum = 0.0f32;
        for (i, m) in menu.iter().enumerate() {
            raw_w[i] = t.measure(tr(m), 28, Weight::Bold);
            text_sum += raw_w[i];
        }
        let gaps_w = 16.0 + (menu.len().saturating_sub(1) as f32) * 8.0;
        let max_total = (right_bound - left_bound).max(200.0);
        let text_overflows = text_sum + gaps_w + (menu.len() as f32) * 20.0 > max_total;
        let use_icons = self.prefs.button_style == ButtonStyle::Icons || text_overflows;

        let active_idx = if self.in_menu && !self.menu_refresh && self.menu < menu.len() { self.menu } else { current.min(menu.len() - 1) };
        let cap_h = 74.0;
        let cap_y = bar_cy - cap_h / 2.0;

        // Freeze tab widths while the pointer hovers inside the icon capsule so tabs never shift under it.
        let frozen = if use_icons && self.pointer_on {
            self.ptr_pos.and_then(|(px, py)| {
                self.tab_w_frozen.as_ref().and_then(|(fx, fy, fw, fh, ws)| {
                    if ws.len() == menu.len() && px >= *fx && px <= *fx + *fw && py >= *fy && py <= *fy + *fh {
                        Some((*fx, *fw, ws.clone()))
                    } else {
                        None
                    }
                })
            })
        } else {
            None
        };

        let (cap_x, total_w, widths) = if let Some((fx, fw, ws)) = frozen {
            (fx, fw, ws)
        } else if use_icons {
            let mut ws = vec![60.0f32; menu.len()];
            ws[active_idx] = 28.0 + 10.0 + raw_w[active_idx] + 36.0;
            let tw = 16.0 + ws.iter().sum::<f32>() + (menu.len().saturating_sub(1) as f32) * 8.0;
            let cx = left_bound + ((right_bound - left_bound - tw) * 0.5).max(0.0);
            self.tab_w_frozen = Some((cx, cap_y, tw, cap_h, ws.clone()));
            (cx, tw, ws)
        } else {
            let pad = if text_sum + gaps_w + (menu.len() as f32) * 46.0 <= max_total {
                46.0
            } else {
                ((max_total - text_sum - gaps_w) / (menu.len().max(1) as f32)).clamp(20.0, 46.0)
            };
            let mut ws = vec![0.0f32; menu.len()];
            let mut tw = 16.0;
            for i in 0..menu.len() {
                ws[i] = raw_w[i] + pad;
                tw += ws[i];
                if i + 1 < menu.len() {
                    tw += 8.0;
                }
            }
            let cx = left_bound + ((right_bound - left_bound - tw) * 0.5).max(0.0);
            self.tab_w_frozen = None;
            (cx, tw, ws)
        };
        let cap_k = if self.in_menu { 1.15 } else { 0.88 };
        glass::lglass_liquid(g, btex, cap_x, cap_y, total_w, cap_h, cap_h / 2.0, cap_k, 0.08, 0, self.time_s, &acc);

        let mut tab_x = vec![0.0f32; menu.len()];
        let mut cx = cap_x + 8.0;
        for i in 0..menu.len() {
            tab_x[i] = cx;
            cx += widths[i] + 8.0;
        }

        // Update smooth sliding liquid pill position + elastic stretch.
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

        // Current tab subtle frosted marker when focus is in content (Stremio Origin app.c line 518).
        if (!self.in_menu || self.menu_refresh) && current < menu.len() {
            let (tx, tw) = (tab_x[current], widths[current]);
            let (ty, th) = (bar_cy - 29.0, 58.0);
            let r = if glass::MINIMAL { 10.0 } else { th / 2.0 };
            g.rrect(tx, ty, tw, th, r, rgba(255, 255, 255, 22));
            g.ring(tx, ty, tw, th, r, 1.0, rgba(255, 255, 255, 52));
        }

        // Sliding elastic Liquid Accent pill when top bar has focus.
        if self.nav_pill_a > 0.01 {
            glass::lglass_nav_pill(
                g,
                btex,
                self.nav_px,
                bar_cy - 30.0,
                self.nav_pw,
                60.0,
                self.nav_stretch,
                self.nav_dir,
                self.nav_pill_a,
                self.time_s,
                &acc,
            );
        }

        // Tab icons and labels (always crisp white on the translucent Liquid Glass pill, matching Stremio Origin).
        for (i, m) in menu.iter().enumerate() {
            let focused = self.in_menu && !self.menu_refresh && i == self.menu;
            let is_cur = i == current && (!self.in_menu || self.menu_refresh);
            let col = if focused || is_cur {
                TEXT
            } else {
                rgba(255, 255, 255, 184)
            };
            if use_icons {
                let show_text = widths[i] > 80.0;
                if show_text {
                    let content_w = 28.0 + 10.0 + raw_w[i];
                    let ix = tab_x[i] + (widths[i] - content_w) / 2.0;
                    self.icons.draw(g, tab_icon(m), ix, bar_cy - 14.0, 28.0, col);
                    t.draw(g, tr(m), ix + 38.0, bar_cy - 17.0, 28, Weight::Bold, col);
                } else {
                    self.icons.draw(g, tab_icon(m), tab_x[i] + (widths[i] - 28.0) / 2.0, bar_cy - 14.0, 28.0, col);
                }
            } else {
                t.draw_centered(g, tr(m), tab_x[i] + widths[i] / 2.0, bar_cy - 17.0, 28, if focused || is_cur { Weight::Bold } else { Weight::Regular }, col);
            }
            self.hit(tab_x[i], cap_y, widths[i], cap_h, Hit::Menu(i));
        }

        // 4. Far-right: Stremio Origin Liquid Glass Clock pill (`23:21`).
        glass::lglass_liquid(g, btex, clk_x, clk_y, clock_w, clock_h, clock_h / 2.0, 0.90, 0.08, 2, self.time_s, &acc);
        t.draw_centered(g, &clock, clk_x + clock_w / 2.0, bar_cy - 17.0, 28, Weight::Bold, TEXT);

        // 5. Right-of-center (just left of Clock): Liquid Glass Account pill.
        let acc_focused = self.in_menu && !self.menu_refresh && self.menu == menu.len();
        self.hit(ax, ay, acc_w, acc_h, Hit::Menu(menu.len()));
        if acc_focused {
            glass::lglass_accent(g, ax, ay, acc_w, acc_h, acc_h / 2.0, 1.0, &acc);
        } else {
            glass::lglass_liquid(g, btex, ax, ay, acc_w, acc_h, acc_h / 2.0, 0.92, 0.08, 3, self.time_s, &acc);
        }
        let fg = if acc_focused { acc.fg } else { TEXT };
        glass::draw_user_icon(g, ax + 30.0, bar_cy, 24.0, fg);
        t.draw(g, &label, ax + 50.0, bar_cy - 15.0, 25, Weight::Bold, fg);

        // 6. Far-right (when PiP is active): Liquid Glass PiP pill (menu index `menu.len() + 1`, OK restores, Back closes).
        if let Some((pip_label, px, py, pw)) = pip_pill {
            let pip_idx = menu.len() + 1;
            let pip_focused = self.in_menu && !self.menu_refresh && self.menu == pip_idx;
            self.hit(px, py, pw, 64.0, Hit::Menu(pip_idx));
            if pip_focused {
                glass::lglass_accent(g, px, py, pw, 64.0, 32.0, 1.0, &acc);
            } else {
                glass::lglass_liquid(g, btex, px, py, pw, 64.0, 32.0, 0.92, 0.08, 4, self.time_s, &acc);
            }
            let pfg = if pip_focused { acc.fg } else { TEXT };
            self.icons.draw(g, Icon::Pip, px + 18.0, bar_cy - 13.0, 26.0, pfg);
            t.draw(g, &pip_label, px + 52.0, bar_cy - 13.0, 22, Weight::Bold, pfg);
        }
    }
}

/// LG Minimal+ reuses the same command indices as the glass menu. Only the
/// focused item has an accent. Home's mark refreshes, the clock opens Account.
impl App {
    fn draw_plain_menu(&mut self, g: &mut Gfx, t: &mut Text) {
        let acc = self.accent.cur;
        let highlight = col_mix(acc.acc2, TEXT, 0.32);
        let cy = 58.0;
        let bx = 56.0;
        let loading = self.loading;
        let logo = self.logo.get_or_insert_with(|| {
            Self::upload_menu_logo(include_bytes!("../ui/logo-menu.png"))
        });
        g.image(logo, bx + 12.0, cy - 22.0, 44.0, 44.0, 0.0, if loading { 0x80ff_ffff } else { 0xffff_ffff });
        if self.screen == Screen::Home {
            self.hit(bx, cy - 32.0, 68.0, 64.0, Hit::Refresh);
            if self.in_menu && self.menu_refresh {
                g.ring(bx + 4.0, cy - 30.0, 60.0, 60.0, 12.0, 3.0, highlight);
            }
        }

        let menu = self.menu_items();
        let selected = |i| self.in_menu && !self.menu_refresh && self.menu == i;
        let mut right = W - 56.0;
        if self.pip.is_some() {
            let i = menu.len() + 1;
            right -= 64.0;
            self.hit(right, cy - 32.0, 64.0, 64.0, Hit::Menu(i));
            self.icons.draw(g, Icon::Pip, right + 17.0, cy - 15.0, 30.0, if selected(i) { highlight } else { TEXT });
            if selected(i) {
                g.rect(right + 12.0, cy + 24.0, 40.0, 3.0, highlight);
            }
            right -= 32.0; // Leave space for the 20 px clock hit inset.
        }
        let clock = local_clock();
        let cw = t.measure(&clock, 28, Weight::Bold);
        self.hit(right - cw - 20.0, cy - 32.0, cw + 40.0, 64.0, Hit::Menu(menu.len()));
        let clock_focus = selected(menu.len());
        t.draw(g, &clock, right - cw, cy - 17.0, 28, Weight::Bold, if clock_focus { highlight } else { TEXT });
        if clock_focus {
            g.rect(right - cw, cy + 24.0, cw, 3.0, highlight);
        }

        // Reserve room on both sides for the clock and optional PiP action.
        // Keep translated labels stable under the pointer. Fall back to icons if necessary.
        let available = W - 2.0 * (W - right + cw + 42.0);
        let mut widths = [0.0; MENU_ALL.len()];
        for (w, m) in widths.iter_mut().zip(&menu) {
            *w = t.measure(tr(m), 28, Weight::Bold);
        }
        let used = widths.iter().sum::<f32>();
        let count = menu.len() as f32;
        let icons = used + 24.0 * count > available;
        let pad = ((available - used) / count).clamp(24.0, 54.0);
        let mut x = (W - if icons { 78.0 * count } else { used + pad * count }) / 2.0;
        let here = match self.screen {
            Screen::Home => "Home",
            Screen::Favorites => "Favorites",
            Screen::Following => "Following",
            Screen::History => "History",
            Screen::Browse => "Browse",
            Screen::Search => "Search",
            _ => "",
        };
        for (i, &m) in menu.iter().enumerate() {
            let focused = selected(i);
            let w = if icons { 78.0 } else { widths[i] + pad };
            let ink = if focused { highlight } else if here == m { TEXT } else { MUTED };
            let cx = x + w / 2.0;
            if icons {
                self.icons.draw(g, tab_icon(m), cx - 15.0, cy - 15.0, 30.0, ink);
            } else {
                let weight = if focused || here == m { Weight::Bold } else { Weight::Regular };
                t.draw_centered(g, tr(m), cx, cy - 17.0, 28, weight, ink);
            }
            if focused {
                let line = if icons { 40.0 } else { widths[i] };
                g.rect(cx - line / 2.0, cy + 24.0, line, 3.0, highlight);
            }
            self.hit(x, cy - 37.0, w, 74.0, Hit::Menu(i));
            x += w;
        }
    }
}
