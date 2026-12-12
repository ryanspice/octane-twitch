//! A screen's list that could not be had (bolli pager.ts, state.ts): with no answer (the network, Twitch's servers)
//! it is asked again later, 5 s and doubling up to a minute, and at once on Try Again; Twitch refusing is asked again
//! only by Try Again. Meanwhile the screen says "Something went wrong" with Try Again under it (focused while the
//! screen has focus).

use super::*;
use crate::catalog::ListKey;

pub(super) const RETRY_FIRST_MS: u64 = 5000;
const RETRY_MAX_MS: u64 = 60000;
const HOME_TIMEOUT: Duration = Duration::from_secs(20);

impl App {
    /// The list the screen shows now.
    pub(super) fn current_list(&self) -> Option<ListKey> {
        Some(match self.screen {
            Screen::Home => ListKey::Home,
            Screen::Browse => ListKey::Browse,
            Screen::Following => ListKey::Following(self.following_refresh.session()),
            Screen::Category => ListKey::Category(self.cat_name.clone()),
            Screen::Channel => ListKey::Channel(self.ch_login.clone()),
            Screen::Search if !self.results_for.is_empty() => ListKey::Search(self.results_for.clone()),
            _ => return None,
        })
    }

    /// The screen's list failed and it has nothing to show: the failed state is up.
    pub(super) fn failed_shown(&self) -> bool {
        let Some((k, _)) = &self.list_fail else { return false };
        if self.current_list().as_ref() != Some(k) {
            return false;
        }
        match self.screen {
            Screen::Home => self.home.rows.is_empty(),
            Screen::Browse => self.browse.is_empty(),
            Screen::Following => self.following.rows.is_empty(),
            Screen::Category => self.cat_cards.is_empty(),
            Screen::Channel => self.channel.is_none(),
            Screen::Search => self.results.rows.is_empty(),
            _ => false,
        }
    }

    pub(super) fn list_failed(&mut self, key: ListKey, refused: bool) {
        if let ListKey::Following(session) = key {
            if !self.following_refresh.finish(session) || self.screen != Screen::Following {
                return;
            }
        }
        if self.current_list().as_ref() != Some(&key) {
            return;
        }
        self.loading = false;
        self.searching = false;
        // (a page asked in two parts fails twice in one round: the wait is set once)
        if self.list_fail.as_ref().is_some_and(|(k, r)| *k == key && *r == refused) && (refused || self.retry_due.is_some()) {
            return;
        }
        self.retry_due = (!refused).then(|| Instant::now() + Duration::from_millis(self.retry_ms));
        crate::log(&format!("pager: {key:?} failed ({}), {}", if refused { "refused" } else { "no answer" }, if refused { "Try Again only".to_string() } else { format!("again in {} s", self.retry_ms / 1000) }));
        if !refused {
            self.retry_ms = (self.retry_ms * 2).min(RETRY_MAX_MS);
        }
        self.list_fail = Some((key, refused));
    }

    /// An answer came: the next failure waits the first step again.
    pub(super) fn list_answered(&mut self) {
        self.list_fail = None;
        self.retry_due = None;
        self.retry_ms = RETRY_FIRST_MS;
    }

    fn ask_list(&mut self, key: &ListKey, catalog: &Catalog) {
        if matches!(key, ListKey::Following(_)) {
            self.refresh_following(catalog, true);
            return;
        }
        self.retry_due = None;
        self.loading = true;
        if *key == ListKey::Home {
            self.ask_home(catalog);
            return;
        }
        for a in key.asks() {
            catalog.ask(a);
        }
    }

    /// Each frame: the waited-for ask, or nothing to wait for once the screen shows another list.
    pub(super) fn tick_retry(&mut self, catalog: &Catalog) {
        if matches!(self.home_load, HomeLoad::Enriching(at) if at.elapsed() >= HOME_TIMEOUT) {
            // Missing optional recommendations must not invalidate usable rows.
            self.home_load = HomeLoad::Ready;
        }
        if let HomeLoad::Pending(at) = self.home_load {
            if at.elapsed() >= HOME_TIMEOUT {
                crate::log(&format!("home: request timed out (epoch {})", self.following_refresh.session()));
                self.home_load = HomeLoad::Failed(false);
            }
        }
        if self.screen == Screen::Home {
            match self.home_load {
                // A retry keeps list_fail while in flight but consumes retry_due. Let
                // list_failed rearm it on timeout, keeping any existing deadline.
                HomeLoad::Failed(refused) => self.list_failed(ListKey::Home, refused),
                HomeLoad::Pending(_) => self.loading = true,
                HomeLoad::Ready | HomeLoad::Enriching(_) => self.loading = false,
            }
        }
        let Some((key, _)) = self.list_fail.clone() else { return };
        if self.current_list().as_ref() != Some(&key) {
            self.list_answered();
            return;
        }
        if self.retry_due.is_some_and(|t| Instant::now() >= t) {
            crate::log(&format!("pager: asking {key:?} again"));
            self.ask_list(&key, catalog);
        }
    }

    /// Try Again: asks now, from the first step.
    pub(super) fn retry_now(&mut self, catalog: &Catalog) {
        let Some((key, _)) = self.list_fail.clone() else { return };
        self.retry_ms = RETRY_FIRST_MS;
        crate::log(&format!("pager: Try Again {key:?}"));
        self.ask_list(&key, catalog);
    }

    /// The failed state (bolli state.ts): its heading and Try Again under it, centred at `y`.
    pub(super) fn draw_failed(&self, g: &mut Gfx, t: &mut Text, y: f32) {
        let acc = self.accent.cur;
        if self.loading {
            t.draw_centered(g, tr("Loading…"), W / 2.0, y + 20.0, 32, Weight::Regular, MUTED);
            return;
        }
        t.draw_centered(g, tr("Something went wrong"), W / 2.0, y, 44, Weight::Bold, TEXT);
        let label = tr("Try Again");
        let w = t.measure(label, 27, Weight::Bold) + 72.0;
        let (bx, by) = (W / 2.0 - w / 2.0, y + 84.0);
        self.hit(bx, by, w, 66.0, Hit::Retry);
        if !self.in_menu {
            theme::accent_fill(g, bx, by, w, 66.0, theme::RADIUS, &acc);
            t.draw_centered(g, label, W / 2.0, by + 17.0, 27, Weight::Bold, acc.fg);
        } else {
            if self.lg_plus() {
                g.ring(bx, by, w, 66.0, theme::RADIUS, 1.0, theme::BORDER);
            } else {
                theme::panel_color(g, bx, by, w, 66.0, theme::RADIUS, theme::OVERLAY);
            }
            t.draw_centered(g, label, W / 2.0, by + 17.0, 27, Weight::Bold, TEXT);
        }
    }

    /// Keys while the failed state is up (not on Search, whose keyboard keeps its keys): OK is Try Again, Up goes to
    /// the menu where there is one; Back goes on as ever. True when the key was taken.
    pub(super) fn failed_key(&mut self, k: Key, catalog: &Catalog) -> bool {
        if !self.failed_shown() || self.screen == Screen::Search || self.loading {
            return false;
        }
        let menu = matches!(self.screen, Screen::Home | Screen::Browse | Screen::Following);
        match k {
            Key::Ok => self.retry_now(catalog),
            Key::Up if menu => self.in_menu = true,
            Key::Back => return false,
            _ => {}
        }
        true
    }
}
