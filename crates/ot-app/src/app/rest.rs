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
        let focused = self.focused_card().filter(|_| self.hold.menu.is_none() && self.hold.moving.is_none());
        let unchanged = match (self.rest.0.as_ref(), focused) {
            (Some((screen, id, kind)), Some(card)) => *screen == self.screen && *id == card.id && *kind == card.kind,
            (None, None) => true,
            _ => false,
        };
        if !unchanged {
            self.rest = (focused.map(|c| (self.screen, c.id.clone(), c.kind.clone())), Instant::now(), false);
        }
        let Some((_, id, kind)) = &self.rest.0 else { return };
        let wait = if *kind == Kind::Category { REST_LONG_MS } else { REST_MS };
        if self.rest.2 || self.rest.1.elapsed().as_millis() < wait {
            return;
        }
        self.rest.2 = true;
        let asks = match kind {
            Kind::Channel | Kind::Fav => vec![Ask::Channel(id.clone()), Ask::ChannelRows(id.clone())],
            Kind::Video => vec![Ask::PlayVideo(id.clone(), catalog::VideoRequest::Preview)],
            Kind::Clip => vec![Ask::PlayClip(id.clone())],
            Kind::Category => vec![Ask::Category(id.clone())],
            Kind::Stream => return,
        };
        catalog.ahead(asks);
    }
}
