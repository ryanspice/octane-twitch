//! Search (bolli search.ts): the keyboard, suggestions, recent searches and results.

use super::*;

impl App {
    pub(super) fn list_items(&self) -> Vec<ListItem> {
        if self.text.is_empty() {
            let mut v: Vec<ListItem> = self.recent.iter().cloned().map(ListItem::Recent).collect();
            if !v.is_empty() {
                v.push(ListItem::Clear);
            }
            v
        } else {
            let typed = Suggestion { text: self.text.clone(), kind: SuggestKind::Term, start: 0, end: self.text.chars().count(), image: String::new() };
            std::iter::once(typed)
                .chain(self.suggestions.iter().filter(|s| s.text != self.text).cloned())
                .map(ListItem::Suggest)
                .collect()
        }
    }

    pub(super) fn typed(&mut self) {
        self.suggestions.clear();
        self.suggest_at = (!self.text.is_empty()).then(|| Instant::now() + Duration::from_millis(SUGGEST_MS));
    }

    pub(super) fn do_search(&mut self, term: &str, catalog: &Catalog) {
        let term = term.trim().to_string();
        if term.is_empty() {
            return;
        }
        if self.searching && self.results_for == term {
            self.sfocus = SearchFocus::Results;
            return;
        }
        self.text = term.clone();
        self.recent.retain(|t| !t.eq_ignore_ascii_case(&term));
        self.recent.insert(0, term.clone());
        self.recent.truncate(RECENT_MAX);
        let _ = favcore::atomic_write_json(&self.data_dir, "recent.json", &self.recent);
        self.results = Rows::default();
        self.results_for = term.clone();
        self.searching = true;
        self.sfocus = SearchFocus::Results;
        catalog.ask(Ask::Search(term));
    }

    pub(super) fn search_key(&mut self, k: Key, player: &mut Player, catalog: &Catalog) {
        match self.sfocus {
            SearchFocus::Results => match k {
                Key::Back => self.sfocus = SearchFocus::Keyboard,
                Key::Ok => {
                    if let Some(c) = self.results.focused().cloned() {
                        self.open(c, player, catalog);
                    }
                }
                _ => {
                    if !self.results.key(k) {
                        self.sfocus = SearchFocus::Keyboard;
                    }
                }
            },
            SearchFocus::List => {
                let items = self.list_items();
                match k {
                    Key::Up if self.list_focus == 0 => self.in_menu = true,
                    Key::Up => self.list_focus -= 1,
                    Key::Down if self.list_focus + 1 < items.len() => self.list_focus += 1,
                    Key::Left => self.sfocus = SearchFocus::Keyboard,
                    Key::Back => self.go(0, catalog),
                    Key::Ok => match items.get(self.list_focus).cloned() {
                        Some(ListItem::Recent(t)) => self.do_search(&t, catalog),
                        Some(ListItem::Clear) => {
                            self.recent.clear();
                            let _ = std::fs::remove_file(self.data_dir.join("recent.json"));
                            self.sfocus = SearchFocus::Keyboard;
                        }
                        Some(ListItem::Suggest(s)) => match s.kind {
                            SuggestKind::Term => self.do_search(&s.text, catalog),
                            SuggestKind::Category => {
                                let card = Card { kind: Kind::Category, id: s.text.clone(), title: s.text, ..Default::default() };
                                self.open(card, player, catalog)
                            }
                            SuggestKind::Channel { live: true } => {
                                let card = Card {
                                    kind: Kind::Stream,
                                    image: format!("https://static-cdn.jtvnw.net/previews-ttv/live_user_{}-440x248.jpg", s.text),
                                    login: s.text.clone(),
                                    id: s.text,
                                    ..Default::default()
                                };
                                self.open(card, player, catalog)
                            }
                            SuggestKind::Channel { live: false } => self.open_profile(&s.text, catalog),
                        },
                        None => {}
                    },
                    _ => {}
                }
            }
            SearchFocus::Keyboard => {
                let (r, c) = self.kb;
                let line = KB_LINES[r];
                match k {
                    Key::Left if c > 0 => self.kb.1 -= 1,
                    Key::Left => self.kb.1 = line.len() - 1,
                    Key::Right if c + 1 < line.len() => self.kb.1 += 1,
                    Key::Right if !self.list_items().is_empty() => {
                        self.sfocus = SearchFocus::List;
                        self.list_focus = 0;
                    }
                    Key::Right => self.kb.1 = 0,
                    Key::Up if r == 0 => self.in_menu = true,
                    Key::Up | Key::Down => {
                        let nr = if k == Key::Up { r - 1 } else { (r + 1).min(KB_LINES.len() - 1) };
                        if nr != r {
                            let (x0, _, w0, _) = key_rect(r, c);
                            let x = x0 + w0 / 2.0;
                            let best = (0..KB_LINES[nr].len()).min_by_key(|&i| {
                                let (xi, _, wi, _) = key_rect(nr, i);
                                (xi + wi / 2.0 - x).abs() as i32
                            });
                            self.kb = (nr, best.unwrap_or(0));
                        }
                    }
                    Key::Back => self.go(0, catalog),
                    Key::Ok => match line[c] {
                        "Delete" => {
                            self.text.pop();
                            self.typed();
                        }
                        "Clear" => {
                            self.text.clear();
                            self.typed();
                        }
                        "Space" => {
                            if !self.text.is_empty() && !self.text.ends_with(' ') {
                                self.text.push(' ');
                                self.typed();
                            }
                        }
                        "Search" => {
                            let t = self.text.clone();
                            self.do_search(&t, catalog);
                        }
                        ch => {
                            if self.text.chars().count() < 40 {
                                self.text.push_str(ch);
                                self.typed();
                            }
                        }
                    },
                    _ => {}
                }
            }
        }
    }

    pub(super) fn draw_search(&mut self, g: &mut Gfx, t: &mut Text, img: &mut Images) {
        if self.sfocus == SearchFocus::Results {
            self.draw_backdrop(g, img);
            if let Some(c) = self.results.focused().cloned() {
                self.draw_hero_text(g, t, &c, 206.0);
            }
            let hy = if self.minimal_view_on() { 118.0 } else { 144.0 };
            let heading = tr("Showing results for:");
            let lw = t.measure(heading, 25, Weight::Regular);
            t.draw(g, heading, LEFT, hy, 25, Weight::Regular, MUTED);
            t.draw(g, &format!("\u{201C}{}\u{201D}", self.results_for), LEFT + lw + 14.0, hy - 4.0, 29, Weight::Bold, self.accent.cur.acc);
            if self.results.rows.is_empty() {
                let msg = if self.searching { tr("Searching…") } else if self.failed_shown() { tr("Something went wrong") } else { tr("No results") };
                t.draw_centered(g, msg, W / 2.0, 600.0, 32, Weight::Regular, MUTED);
            } else {
                let shift = if self.minimal_view_on() { 276.0 } else { 0.0 };
                self.draw_rows(g, t, img, &self.results, !self.in_menu, 558.0 - shift, 466.0 - shift);
            }
            self.draw_menu(g, t);
            return;
        }

        let acc = self.accent.cur;
        if self.background_animation() {
            self.orbs.draw(g, 0.95, &acc);
        }

        // Heading with a flat accent magnifier badge.
        theme::accent_fill(g, LEFT, 148.0, 58.0, 58.0, theme::RADIUS, &acc);
        theme::draw_search_icon(g, LEFT + 29.0, 177.0, 28.0, acc.fg);
        t.draw(g, tr("Find your favorite category or channel:"), LEFT + 76.0, 160.0, 32, Weight::Bold, TEXT);

        // The search input: one flat panel, accent ring while it is the screen's focus.
        if !self.lg_plus() {
            theme::panel(g, LEFT, 236.0, 1040.0, 82.0, theme::RADIUS);
        }
        g.ring(LEFT, 236.0, 1040.0, 82.0, theme::RADIUS, 1.5, acc.acc);
        let shown = if self.text.is_empty() { tr("Search channels or categories…").to_string() } else { self.text.clone() };
        let tw = t.draw(g, &shown, LEFT + 30.0, 257.0, 34, Weight::Regular, if self.text.is_empty() { MUTED } else { TEXT });
        let blink = (self.time_s * 2.0) as u64 % 2 == 0;
        if !self.text.is_empty() && blink {
            g.rrect(LEFT + 34.0 + tw, 253.0, 3.5, 48.0, 1.5, acc.acc);
        }

        // Flat keyboard: one fill per key, the focused key in accent.
        for (r, line) in KB_LINES.iter().enumerate() {
            for (c, label) in line.iter().enumerate() {
                let (x, y, w, h) = key_rect(r, c);
                self.hit(x, y, w, h, Hit::Key(r, c));
                let focused = !self.in_menu && self.sfocus == SearchFocus::Keyboard && self.kb == (r, c);
                if focused {
                    theme::accent_fill(g, x, y, w, h, theme::RADIUS, &acc);
                } else if self.lg_plus() {
                    g.ring(x, y, w, h, theme::RADIUS, 1.0, theme::BORDER);
                } else {
                    let fill = if label.len() > 1 { SURFACE_HI } else { theme::KEY_FILL };
                    g.rrect(x, y, w, h, theme::RADIUS, fill);
                }
                let px = if label.len() > 1 { 25 } else { 32 };
                let shown_key = if label.len() > 1 { tr(label) } else { *label };
                t.draw_centered(g, shown_key, x + w / 2.0, y + (h - px as f32 * 1.2) / 2.0, px, Weight::Bold, if focused { acc.fg } else { TEXT });
            }
        }

        // Recent Searches / Suggestions list.
        let items = self.list_items();
        let heading = if self.text.is_empty() { tr("Recent Searches") } else { tr("Suggestions") };
        t.draw(g, heading, LIST_X, LIST_Y - 54.0, 28, Weight::Bold, TEXT);
        if items.is_empty() {
            t.draw(g, tr("No recent searches"), LIST_X, LIST_Y + 12.0, 25, Weight::Regular, MUTED);
        }
        for (i, it) in items.iter().enumerate().take(8) {
            let y = LIST_Y + i as f32 * LIST_ROW;
            self.hit(LIST_X - 18.0, y - 4.0, 540.0, 66.0, Hit::List(i));
            let focused = !self.in_menu && self.sfocus == SearchFocus::List && self.list_focus == i;
            if focused {
                theme::accent_fill(g, LIST_X - 18.0, y - 4.0, 540.0, 66.0, theme::RADIUS, &acc);
            } else if !self.lg_plus() {
                g.rrect(LIST_X - 18.0, y - 4.0, 540.0, 66.0, theme::RADIUS, rgba(255, 255, 255, 12));
            }
            let (label, tag, is_live_tag) = match it {
                ListItem::Recent(s) => (s.clone(), String::new(), false),
                ListItem::Clear => (tr("Clear Recent Searches").to_string(), String::new(), false),
                ListItem::Suggest(s) => (
                    s.text.clone(),
                    match s.kind {
                        SuggestKind::Term => String::new(),
                        SuggestKind::Category => tr("Category").into(),
                        SuggestKind::Channel { live: true } => tr("LIVE").into(),
                        SuggestKind::Channel { live: false } => tr("Channel").into(),
                    },
                    matches!(s.kind, SuggestKind::Channel { live: true }),
                ),
            };
            let mut x = LIST_X;
            if let ListItem::Suggest(s) = it {
                if !s.image.is_empty() {
                    let cat = matches!(s.kind, SuggestKind::Category);
                    let (iw, ih, r) = if cat { (36.0, 48.0, 6.0) } else { (44.0, 44.0, 22.0) };
                    match img.get(&s.image) {
                        Some(tex) => g.image(tex, x, y + (58.0 - ih) / 2.0, iw, ih, r, 0xffffffff),
                        None => g.rrect(x, y + (58.0 - ih) / 2.0, iw, ih, r, SURFACE_HI),
                    }
                    x += 60.0;
                }
            }
            let label = t.fit(&label, 25, Weight::Bold, 385.0 - (x - LIST_X));
            t.draw(g, &label, x, y + 14.0, 25, if focused { Weight::Bold } else { Weight::Regular }, if focused { acc.fg } else { TEXT });
            if !tag.is_empty() {
                let col = if is_live_tag { LIVE } else if focused { acc.fg } else { MUTED };
                let tw = t.measure(&tag, 19, Weight::Bold);
                t.draw(g, &tag, LIST_X + 500.0 - tw, y + 18.0, 19, Weight::Bold, col);
            }
        }
        self.draw_menu(g, t);
    }
}
