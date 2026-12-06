//! Focus resting on a tile (bolli views/rest.ts): after a wait (a held key passes many tiles without one), what OK
//! on it needs is fetched ahead, so its screen draws or plays at once. The catalog keeps the answer for the ask OK
//! makes (`Catalog::ahead`); only the newest rest is fetched. A live stream is not asked ahead: its start is the
//! proxy's own, already under a second.

use super::*;

/// The wait before a channel, past broadcast or clip is fetched; a category's page asks more and waits longer.
const REST_MS: u128 = 600;
const REST_LONG_MS: u128 = 900;

impl App {
    /// The tile focus is on, on the screen on top (None: focus is elsewhere).
    pub(super) fn focused_card(&self) -> Option<&Card> {
        if self.in_menu {
            return None;
        }
        match self.screen {
            Screen::Home => self.home.focused(),
            Screen::Favorites => self.fav_rows.focused(),
            Screen::History => self.hist_rows.focused(),
            Screen::Following => self.following.focused(),
            Screen::Search if self.sfocus == SearchFocus::Results => self.results.focused(),
            Screen::Browse => self.browse.get(self.browse_focus),
            Screen::Category => self.cat_cards.get(self.cat_focus),
            Screen::Channel if self.ch_in_rows => self.ch_rows.focused(),
            _ => None,
        }
    }

    /// Every frame: focus resting long enough on a tile asks ahead what opening it asks.
    pub(super) fn rest_tick(&mut self, catalog: &Catalog) {
        let card = self.focused_card().filter(|_| self.hold.menu.is_none() && self.hold.moving.is_none()).cloned();
        let key = card.as_ref().map(|c| format!("{:?}:{}:{:?}", self.screen, c.id, c.kind)).unwrap_or_default();
        if self.rest.0 != key {
            self.rest = (key, Instant::now(), false);
        }
        let Some(c) = card else { return };
        let c = &c;
        let wait = if c.kind == Kind::Category { REST_LONG_MS } else { REST_MS };
        if self.rest.2 || self.rest.1.elapsed().as_millis() < wait {
            return;
        }
        self.rest.2 = true;
        let asks = match c.kind {
            Kind::Channel | Kind::Fav => vec![Ask::Channel(c.id.clone()), Ask::ChannelRows(c.id.clone())],
            Kind::Video => vec![Ask::PlayVideo(c.id.clone(), None)],
            Kind::Clip => vec![Ask::PlayClip(c.id.clone())],
            Kind::Category => vec![Ask::Category(c.id.clone())],
            Kind::Stream => return,
        };
        catalog.ahead(asks);
    }
}
