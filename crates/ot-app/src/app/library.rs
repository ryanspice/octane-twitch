//! Favorites and Watch History (bolli favorites.ts, history.ts): asking Twitch about them and building their rows.

use super::*;

impl App {
    /// Twitch is asked about the favorites when the tab shows and its answer is older than a minute (bolli
    /// favorites-feed.ts STALE_MS); the first answer of a run starts from the one kept on the TV.
    pub(super) fn ask_favorites(&mut self, catalog: &Catalog) {
        if self.fav_asked.is_none() && self.fav_states.is_empty() {
            if let Some(kept) = FeedCache::load(&self.data_dir) {
                let (_, _, known) = kept.restore(self.favs.items());
                self.fav_states = known;
                self.latest.seed(self.favs.items(), &self.fav_states);
                self.fav_answered = !self.fav_states.is_empty();
            }
        }
        if self.favs.is_empty() {
            self.fav_answered = true;
        } else if self.fav_asked.is_none_or(|t| t.elapsed().as_millis() as u64 >= favcore::STALE_MS) {
            self.fav_asked = Some(Instant::now());
            catalog.ask(Ask::Favorites(self.favs.items().to_vec()));
        }
        self.ask_history(catalog);
        self.rebuild_favorites();
    }

    /// Watch History's channels and recordings, asked as Favorites (with Continue Watching) or its page shows.
    pub(super) fn ask_history(&mut self, catalog: &Catalog) {
        if !self.history.is_empty() && self.hist_asked.is_none_or(|t| t.elapsed().as_millis() as u64 >= hist::STALE_MS) {
            self.hist_asked = Some(Instant::now());
            catalog.ask(Ask::History(self.history.items().to_vec()));
        }
    }

    /// Favorites' rows (bolli favorites.ts draw): Continue Watching (Watch History in Favorites), Live Now and All
    /// Favorites as Settings let them show, then Latest Broadcasts.
    pub(super) fn rebuild_favorites(&mut self) {
        // (not under a favorite being moved: once it is set down)
        if self.hold.moving.is_some() {
            return;
        }
        let now = crate::chat::now_ms();
        let mut rows = Vec::new();
        if self.prefs.history_mode == HistoryMode::Favorites {
            if let Some(s) = hist::continue_row(self.history.items(), &self.hist_answer, &self.fav_states, &self.resume) {
                rows.push(catalog::feed_row(&s, now));
            }
        }
        for s in favcore::favorite_shelves(self.favs.items(), &self.fav_states) {
            if (s.id == "favorites-live" && !self.prefs.favorites_live_row) || (s.id == "favorites-all" && !self.prefs.favorites_all_row) {
                continue;
            }
            rows.push(catalog::feed_row(&s, now));
        }
        let page = self.latest.latest();
        // Latest Broadcasts: a grid of four a row (bolli favorites.ts), its rows under the first untitled.
        for (i, chunk) in page.videos.chunks(GRID_PER).enumerate() {
            let title = if i == 0 { LATEST_TITLE.to_string() } else { format!("{GRID_MARK}{i}") };
            rows.push(Row { title, cards: chunk.iter().map(catalog::video_card).collect(), ..Default::default() });
        }
        self.fav_rows.keep(rows);
        if !self.fav_touched {
            self.fav_rows.row = 0;
        }
    }

    /// Watch History's page (bolli history.ts HistoryView): rows by day, then Recently Watched Channels.
    pub(super) fn rebuild_history(&mut self) {
        let now = crate::chat::now_ms();
        let today = crate::chat::local_midnight_ms(now);
        let list = self.history.items();
        let mut shelves = hist::history_days(list, &self.hist_answer, &self.fav_states, &self.resume, today);
        if let Some(c) = hist::watched_channels(list, &self.hist_answer, &self.fav_states) {
            shelves.push(c);
        }
        self.hist_rows.keep(shelves.iter().map(|s| catalog::feed_row(s, now)).collect());
    }

    /// Near the end of Latest Broadcasts: the next page of past broadcasts, one ask at a time (bolli favorites.ts
    /// askMore, NEAR_ROWS).
    pub(super) fn latest_more(&mut self, catalog: &Catalog) {
        // (within NEAR_ROWS, 2, of the grid's last row)
        let near = self.fav_rows.rows.get(self.fav_rows.row).is_some_and(|r| is_grid(&r.title)) && self.fav_rows.row + 2 + 1 >= self.fav_rows.rows.len();
        if near && !self.latest_asking && self.latest.has_more() {
            let due = self.latest.next_due(favcore::LATEST_CHANNELS);
            if !due.is_empty() {
                self.latest_asking = true;
                crate::log(&format!("favorites: next page of Latest Broadcasts ({} channels)", due.len()));
                catalog.ask(Ask::Latest(due));
            }
        }
    }

    /// The channel page's Favorite button (bolli favorites/star.ts): OK adds or takes it off the list at once.
    pub(super) fn toggle_favorite(&mut self) {
        let Some(c) = self.channel.as_ref().filter(|c| !c.id.is_empty()) else { return };
        let on = !self.favs.contains(&c.id);
        let f = favcore::Favorite::new(c.id.clone(), c.login.clone(), c.display_name.clone(), c.avatar.clone());
        self.set_favorite(f, on);
    }
}
