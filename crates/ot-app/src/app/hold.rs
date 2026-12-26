//! OK held on a tile (bolli views/held-ok.ts, views/favorites/hold.ts, menu.ts and favorites.ts Move).
//!
//! OK held on a tile that stands for a channel (a live stream, a channel, a past broadcast, a clip) opens the channel's
//! menu, anywhere but in a player and on that channel's own page (its Favorite button is there). So on such a tile OK
//! acts on its release: released within the hold time it opens as ever; held, the menu opens instead and the rest of
//! the press is ignored. Another key while OK is down drops the press. A pointer click opens at once (no hold).
//! The menu, in the look of the question boxes (a panel over the dimmed screen), has the channel's name over its
//! choices: Add to Favorites (a favorite: Remove from Favorites), Go to channel, on the Favorites tab Move and Move to
//! the front, and on a Watch History row Remove from History. Up/Down move without wrapping, OK picks, Back closes.
//! Move lifts the tile: Left/Right carry it along its row, OK sets it down and the list takes that order, Back puts it
//! back. In Live Now every favorite then stands in the row in the list's order, the ones not live as ghosts.

use super::*;
use ot_core::heldok::{self, HeldOk};

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Choice {
    Add,
    Remove,
    Channel,
    Move,
    Front,
    Forget,
}

const ORDER: [Choice; 6] = [Choice::Add, Choice::Remove, Choice::Channel, Choice::Move, Choice::Front, Choice::Forget];

fn label(c: Choice) -> &'static str {
    tr(match c {
        Choice::Add => "Add to Favorites",
        Choice::Remove => "Remove from Favorites",
        Choice::Channel => "Go to channel",
        Choice::Move => "Move",
        Choice::Front => "Move to the front",
        Choice::Forget => "Remove from History",
    })
}

const MOVE_HINT: &str = "Left and Right to move \u{b7} OK to place \u{b7} Back to cancel";

/// The channel's menu, open over `over`.
pub(super) struct Menu {
    card: Card,
    name: String,
    choices: Vec<Choice>,
    pub(super) focus: usize,
    over: Screen,
}

/// A favorite being moved: its id, the row (in fav_rows) and the tile it started at.
pub(super) struct Moving {
    id: String,
    row: usize,
    from: usize,
}

#[derive(Default)]
pub(super) struct Hold {
    ok: HeldOk,
    /// The tile OK is down on, neither released nor held yet, the screen it is on and when the press began (ms).
    pressed: Option<(Card, Screen, u64)>,
    pub(super) menu: Option<Menu>,
    pub(super) moving: Option<Moving>,
}

impl App {
    /// A physical key release may go to the next foreground app.
    pub(super) fn clear_held_key(&mut self) {
        self.hold.ok.up();
        self.hold.pressed = None;
    }

    /// A keydown from the remote (not the pointer, which presses at once): OK on a channel's tile waits for its
    /// release or the hold time; a latched OK's repeats are ignored.
    pub fn key_down(&mut self, k: Key, player: &mut Player, catalog: &Catalog) {
        let now = crate::chat::now_ms();
        if k == Key::Ok {
            let repeat = self.hold.ok.down(now);
            if repeat && (self.hold.pressed.is_some() || self.hold.ok.latched()) {
                return;
            }
            if !repeat {
                if let Some(c) = self.hold_target() {
                    crate::log(&format!("hold: OK down on {}", c.login));
                    self.hold.pressed = Some((c, self.screen, now));
                    // (what it opens is asked for while OK is still down, as a rest asks it: bolli hold.ts down())
                    if let Some(t) = Instant::now().checked_sub(Duration::from_secs(1)) {
                        self.rest.1 = t;
                    }
                    return;
                }
            }
        } else {
            self.hold.ok.other();
            self.hold.pressed = None;
        }
        let (screen, menu, sfocus) = (self.screen, self.hold.menu.is_some() || self.hold.moving.is_some(), self.sfocus);
        // (bolli holdOk(): an OK that changes what the next OK does in place, as Follow, Favorite or a setting)
        let in_place = (screen == Screen::Channel && !self.ch_in_rows) || screen == Screen::Settings;
        self.key(k, player, catalog);
        // (OK opened or closed something, or the results took the keyboard's place: its repeats are not for what is
        // focused now)
        if k == Key::Ok && (self.screen != screen || menu || in_place || self.sfocus != sfocus) {
            self.hold.ok.latch();
        }
    }

    pub(super) fn cancel_tile_press(&mut self) {
        if self.hold.pressed.take().is_some() {
            self.hold.ok.latch();
        }
    }

    /// A pointer or an arriving list can move focus while a physical OK is held.
    pub(super) fn check_tile_press(&mut self) {
        if let Some((card, screen, _)) = &self.hold.pressed {
            if self.screen != *screen || !self.focused_card().is_some_and(|c| c.kind == card.kind && c.id == card.id) {
                self.cancel_tile_press();
            }
        }
    }

    /// OK released before the hold time opens the tile if it still has focus.
    pub fn key_up(&mut self, k: Key, player: &mut Player, catalog: &Catalog) {
        if k != Key::Ok {
            return;
        }
        self.check_tile_press();
        self.hold.ok.up();
        if let Some((card, _, _)) = self.hold.pressed.take() {
            crate::log(&format!("hold: OK released on {}: opens", card.login));
            self.open(card, player, catalog);
        }
    }

    /// Every frame: OK still down after the hold time opens the channel's menu; a menu open over another screen (one
    /// that took the top without a key) closes.
    pub(super) fn hold_tick(&mut self) {
        self.check_tile_press();
        if let Some((_, _, since)) = &self.hold.pressed {
            if heldok::is_held(*since, crate::chat::now_ms()) {
                let (card, _, _) = self.hold.pressed.take().unwrap();
                self.hold.ok.latch();
                self.show_menu(card);
            }
        }
        if self.hold.menu.as_ref().is_some_and(|m| m.over != self.screen) {
            self.hold.menu = None;
        }
    }

    /// The focused tile, when it stands for a channel and OK on it would open it.
    fn hold_target(&self) -> Option<Card> {
        if self.in_menu || self.hold.menu.is_some() || self.hold.moving.is_some() {
            return None;
        }
        // (not on the channel's own page: its Favorite button is there)
        let c = self.focused_card().filter(|_| self.screen != Screen::Channel)?;
        (c.kind != Kind::Category && !c.login.is_empty()).then(|| c.clone())
    }

    fn favorite_of(&self, login: &str) -> Option<&favcore::Favorite> {
        self.favs.items().iter().find(|f| f.login.eq_ignore_ascii_case(login))
    }

    /// Move can start on this favorite: focus is on its tile in Live Now or All Favorites, and there is another to
    /// move it past.
    fn can_move(&self, login: &str) -> bool {
        let row = self.fav_rows.rows.get(self.fav_rows.row);
        self.screen == Screen::Favorites
            && self.favs.len() > 1
            && row.is_some_and(|r| r.title == "Live Now" || r.title == "All Favorites")
            && self.fav_rows.focused().is_some_and(|c| c.login.eq_ignore_ascii_case(login))
    }

    fn show_menu(&mut self, card: Card) {
        let fav = self.favorite_of(&card.login).cloned();
        let mut offered = vec![Choice::Add, Choice::Channel];
        if let Some(f) = &fav {
            offered = vec![Choice::Remove, Choice::Channel];
            if self.can_move(&f.login) {
                offered.push(Choice::Move);
            }
            if self.screen == Screen::Favorites && self.favs.items().first().is_some_and(|first| first.id != f.id) {
                offered.push(Choice::Front);
            }
        }
        if !card.forget.is_empty() {
            offered.push(Choice::Forget);
        }
        let name = match &fav {
            Some(f) if !f.display_name.is_empty() => f.display_name.clone(),
            _ if matches!(card.kind, Kind::Fav | Kind::Channel) && !card.title.is_empty() => card.title.clone(),
            _ => card.login.clone(),
        };
        crate::log(&format!("hold: menu for {} ({offered:?})", card.login));
        let choices = ORDER.iter().copied().filter(|c| offered.contains(c)).collect();
        self.hold.menu = Some(Menu { card, name, choices, focus: 0, over: self.screen });
    }

    /// A key while the menu is open or a favorite moves: true when it was theirs.
    pub(super) fn hold_key(&mut self, k: Key, player: &mut Player, catalog: &Catalog) -> bool {
        if self.hold.moving.is_some() {
            self.move_key(k);
            return true;
        }
        let Some(m) = self.hold.menu.as_mut() else { return false };
        match k {
            Key::Up => m.focus = m.focus.saturating_sub(1),
            Key::Down => m.focus = (m.focus + 1).min(m.choices.len() - 1),
            Key::Back => self.hold.menu = None,
            Key::Ok => {
                let m = self.hold.menu.take().unwrap();
                self.pick(m.choices[m.focus], m.card, player, catalog);
            }
            _ => {}
        }
        true
    }

    fn pick(&mut self, choice: Choice, card: Card, player: &mut Player, catalog: &Catalog) {
        crate::log(&format!("hold: {choice:?} {}", card.login));
        match choice {
            Choice::Channel => {
                let c = Card { kind: Kind::Channel, id: card.login.clone(), login: card.login, ..Default::default() };
                self.open(c, player, catalog);
            }
            Choice::Add => catalog.ask(Ask::AddFavorite(card.login)),
            Choice::Remove => {
                if let Some(f) = self.favorite_of(&card.login).cloned() {
                    self.set_favorite(f, false);
                }
            }
            Choice::Move => self.start_move(&card.login),
            Choice::Front => {
                if let Some(id) = self.favorite_of(&card.login).map(|f| f.id.clone()) {
                    self.favs.move_to_front(&id);
                    let _ = self.favs.save(&self.data_dir);
                    self.rebuild_favorites();
                }
            }
            Choice::Forget => {
                if self.history.forget_watched(&card.forget) {
                    let _ = self.history.save(&self.data_dir);
                }
                self.rebuild_favorites();
                self.rebuild_history();
            }
        }
    }

    /// Makes the channel a favorite or takes it off the list, and says so (bolli star.ts setFavorite).
    pub(super) fn set_favorite(&mut self, f: favcore::Favorite, on: bool) {
        if !on {
            self.favs.remove(&f.id);
            self.toast(tr("Removed from Favorites"));
        } else if self.favs.add(f) {
            self.toast(tr("Added to Favorites"));
        } else {
            let max = favcore::MAX_FAVORITES.to_string();
            self.toast(&trf("Favorites is full ({0}). Remove a channel to add another.", &[&max]));
            return;
        }
        let _ = self.favs.save(&self.data_dir);
        // (Twitch is asked about the list as it is now when the tab shows next)
        self.fav_asked = None;
        self.rebuild_favorites();
    }

    /// Move: the focused tile lifted; in Live Now the favorites that are not live come in as ghosts.
    fn start_move(&mut self, login: &str) {
        if !self.can_move(login) {
            return;
        }
        let Some(id) = self.favorite_of(login).map(|f| f.id.clone()) else { return };
        let ri = self.fav_rows.row;
        if self.fav_rows.rows[ri].title == "Live Now" {
            let now = crate::chat::now_ms();
            let cards: Vec<Card> = favcore::live_with_ghosts(self.favs.items(), &self.fav_states).iter().map(|i| catalog::feed_card(i, now)).collect();
            self.fav_rows.rows[ri].cards = cards;
        }
        let from = self.fav_rows.rows[ri].cards.iter().position(|c| c.login.eq_ignore_ascii_case(login)).unwrap_or(0);
        self.fav_rows.set_col(ri, from);
        self.hold.moving = Some(Moving { id, row: ri, from });
    }

    /// A key while moving: Left/Right carry the tile, OK sets it down, Back puts it back; Up/Down do nothing.
    fn move_key(&mut self, k: Key) {
        let Some(m) = &self.hold.moving else { return };
        let ri = m.row;
        let col = self.fav_rows.col[ri];
        let n = self.fav_rows.rows[ri].cards.len();
        match k {
            Key::Left if col > 0 => {
                self.fav_rows.rows[ri].cards.swap(col, col - 1);
                self.fav_rows.set_col(ri, col - 1);
            }
            Key::Right if col + 1 < n => {
                self.fav_rows.rows[ri].cards.swap(col, col + 1);
                self.fav_rows.set_col(ri, col + 1);
            }
            Key::Ok => self.end_move(true),
            Key::Back => self.end_move(false),
            _ => {}
        }
    }

    /// Ends a move: kept, the list takes the order the tiles now stand in; else the rows come back as they were.
    fn end_move(&mut self, keep: bool) {
        let Some(m) = self.hold.moving.take() else { return };
        let to = self.fav_rows.col[m.row];
        if keep && to != m.from {
            self.favs.move_to(&m.id, to);
            let _ = self.favs.save(&self.data_dir);
            crate::log(&format!("hold: moved a favorite from {} to {to}", m.from));
        }
        // (and what came during the move)
        self.rebuild_favorites();
    }

    /// The pointer while the menu is open: over a choice focuses it, a click picks it; a click elsewhere closes it.
    pub(super) fn hold_pointer(&mut self, hit: Option<Hit>, click: bool, player: &mut Player, catalog: &Catalog) {
        match hit {
            Some(Hit::Hold(i)) => {
                if let Some(m) = self.hold.menu.as_mut() {
                    m.focus = i;
                }
                if click {
                    self.hold_key(Key::Ok, player, catalog);
                }
            }
            _ if click => self.hold.menu = None,
            _ => {}
        }
    }

    /// The menu over the screen, or the line that says Move's keys.
    pub(super) fn draw_hold(&self, g: &mut Gfx, t: &mut Text) {
        let acc = self.accent.cur;
        if self.hold.moving.is_some() {
            let hint = tr(MOVE_HINT);
            let w = t.measure(hint, 25, Weight::Bold) + 64.0;
            let (x, y) = ((W - w) / 2.0, 118.0);
            glass::lglass_liquid(g, self.glass_bg.tex_id(), x, y, w, 58.0, 29.0, 1.05, 0.25, 3, self.time_s, &acc);
            t.draw_centered(g, hint, W / 2.0, y + 14.0, 25, Weight::Bold, TEXT);
            return;
        }
        let Some(m) = &self.hold.menu else { return };
        g.rect(0.0, 0.0, W, H, rgba(0, 0, 0, 150));
        let (pw, ih) = (640.0, 72.0);
        let ph = 120.0 + m.choices.len() as f32 * (ih + 12.0) + 28.0;
        let (px, py) = ((W - pw) / 2.0, (H - ph) / 2.0);
        glass::lglass_shell(g, px, py, pw, ph, 28.0, rgba(22, 20, 34, 235), 1.0, &acc, 0.2);
        let name = t.fit(&m.name, 40, Weight::Bold, pw - 80.0);
        t.draw_centered(g, &name, W / 2.0, py + 40.0, 40, Weight::Bold, TEXT);
        for (i, c) in m.choices.iter().enumerate() {
            let (x, y, w) = (px + 40.0, py + 120.0 + i as f32 * (ih + 12.0), pw - 80.0);
            self.hit(x, y, w, ih, Hit::Hold(i));
            if i == m.focus {
                glass::lglass_accent(g, x, y, w, ih, ih / 2.0, 1.0, &acc);
                t.draw_centered(g, label(*c), W / 2.0, y + 20.0, 27, Weight::Bold, acc.fg);
            } else {
                t.draw_centered(g, label(*c), W / 2.0, y + 20.0, 27, Weight::Bold, TEXT);
            }
        }
    }

    /// Favorites' tile being moved, drawn lifted.
    pub(super) fn moving_row(&self) -> Option<usize> {
        self.hold.moving.as_ref().map(|m| m.row)
    }
}
