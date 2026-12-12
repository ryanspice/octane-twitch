//! Launch parameters for tests (main.rs) and the channel page's opening and buttons.

use super::*;

impl App {
    /// The channel page's header buttons (bolli channel.ts: Follow when signed in, Watch under the preview).
    pub(super) fn ch_buttons(&self) -> Vec<ChBtn> {
        let mut v = Vec::new();
        if self.account.is_some() && self.channel.as_ref().is_some_and(|c| c.followed.is_some()) {
            v.push(ChBtn::Follow);
        }
        if self.channel.as_ref().is_some_and(|c| !c.id.is_empty()) {
            v.push(ChBtn::Favorite);
        }
        v.push(ChBtn::Watch);
        v
    }

    /// Test hook: settings for this run only (not saved unless changed here), as prefs.json keys.
    #[cfg(feature = "test-hooks")]
    pub fn prefs_for_run(&mut self, over: &serde_json::Value) {
        let mut v = serde_json::to_value(&self.prefs).unwrap_or_default();
        if let (Some(m), Some(o)) = (v.as_object_mut(), over.as_object()) {
            for (k, x) in o {
                m.insert(k.clone(), x.clone());
            }
        }
        if let Ok(p) = serde_json::from_value(v) {
            self.prefs = p;
            self.chat_on = self.prefs.chat_shown;
        }
    }

    /// Launch parameter: opens a top-level tab (or Settings).
    pub fn open_tab(&mut self, name: &str, catalog: &Catalog) {
        if let Some(i) = self.menu_items().iter().position(|m| m.eq_ignore_ascii_case(name)) {
            // Home is also the implicit launch screen. Honor an explicit
            // destination before first-tick resume and start-page selection.
            self.started = true;
            self.go(i, catalog);
        } else if name.eq_ignore_ascii_case("settings") {
            // (the account item, after the tabs, opens Settings)
            self.go(self.menu_items().len(), catalog);
        }
    }

    #[cfg(feature = "test-hooks")]
    pub fn open_chat_settings(&mut self) {
        self.chatset = Some(crate::chatset::ChatSettings::open());
        self.screen = Screen::ChatSettings;
    }

    /// Test hook: the Mature Content Warning on for this run (not saved).
    #[cfg(feature = "test-hooks")]
    pub fn warn_mature(&mut self) {
        self.prefs.mature_warning = true;
    }

    /// Opens a channel's player directly (launch parameter).
    pub fn open_channel(&mut self, login: &str, player: &mut Player, catalog: &Catalog) {
        let card = Card {
            kind: Kind::Stream,
            id: login.to_string(),
            title: String::new(),
            subtitle: String::new(),
            viewers: 0,
            image: format!("https://static-cdn.jtvnw.net/previews-ttv/live_user_{login}-440x248.jpg"),
            login: login.to_string(),
            ..Default::default()
        };
        self.back_to = Screen::Home;
        self.record_last_stream(&card);
        self.play_live(login, player, catalog);
        self.playing = Some(card);
        self.screen = Screen::Player;
        self.start_overlay();
    }

    /// Search results from a launch parameter (not kept in the recent searches).
    pub fn open_search(&mut self, term: &str, catalog: &Catalog) {
        self.screen = Screen::Search;
        self.menu = self.menu_index("Search");
        self.text = term.to_string();
        self.results = Rows::default();
        self.results_for = term.to_string();
        self.searching = true;
        self.sfocus = SearchFocus::Results;
        catalog.ask(Ask::Search(term.to_string()));
    }

    /// A past broadcast from a launch parameter (id, its channel), at `at` s.
    pub fn open_video(&mut self, id: &str, login: &str, at: u64, player: &mut Player, catalog: &Catalog) {
        let card = Card { kind: Kind::Video, id: id.to_string(), login: login.to_string(), title: id.to_string(), position: Some(at), ..Default::default() };
        self.resume.retain(|e| e.id != id);
        self.play_card(card, player, catalog);
    }

    /// A clip from a launch parameter (slug).
    pub fn open_clip(&mut self, slug: &str, login: &str, player: &mut Player, catalog: &Catalog) {
        let card = Card { kind: Kind::Clip, id: slug.to_string(), title: slug.to_string(), login: login.to_string(), ..Default::default() };
        self.play_card(card, player, catalog);
    }

    /// A channel's page from a launch parameter.
    pub fn open_page(&mut self, login: &str, catalog: &Catalog) {
        self.open_profile(login, catalog);
    }

    /// A channel's page (bolli channel/channel.ts).
    pub(super) fn open_profile(&mut self, login: &str, catalog: &Catalog) {
        if self.screen != Screen::Channel {
            self.ch_back = match self.screen {
                Screen::Ended | Screen::Player => {
                    if self.back_to == Screen::Channel || self.back_to == Screen::Player {
                        Screen::Home
                    } else {
                        self.back_to
                    }
                }
                s => s,
            };
        }
        self.ch_login = login.to_string();
        self.channel = None;
        self.ch_rows = Rows::default();
        self.ch_latest = None;
        self.ch_in_rows = false;
        self.ch_btn = 0;
        self.ch_rows_y = 900.0;
        catalog.ask(Ask::Channel(login.to_string()));
        catalog.ask(Ask::ChannelRows(login.to_string()));
        self.screen = Screen::Channel;
    }
}
