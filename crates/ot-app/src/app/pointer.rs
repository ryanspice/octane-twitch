//! Magic Remote pointer and wheel handling (ported from Stremio Origin `src/core/app.c` `app_pointer_*`).

use super::*;

impl App {
    /// The Magic Remote (Stremio Origin app.c app_pointer_*): moving puts the focus on what is under the pointer,
    /// a click is OK on it; while playing a click is OK (the overlay's buttons are pressed where they are).
    pub fn pointer(&mut self, x: f32, y: f32, click: bool, player: &mut Player, catalog: &Catalog) {
        self.pointer_on = true;
        self.ptr_pos = Some((x, y));
        if click {
            self.cancel_tile_press();
        }
        let hit = self.hits.borrow().iter().rev().find(|h| x >= h.0 && x < h.0 + h.2 && y >= h.1 && y < h.1 + h.3).map(|h| h.4);
        // The channel's menu takes the pointer while open; a favorite being moved goes by the keys only.
        if self.hold.menu.is_some() {
            self.hold_pointer(hit, click, player, catalog);
            return;
        }
        if self.hold.moving.is_some() {
            return;
        }
        // Chat Settings: its rows (a click is OK on one: the next value, Move and resize starts).
        if self.screen == Screen::ChatSettings {
            let on = self.chatset.as_mut().is_some_and(|cs| cs.point(x, y));
            if on && click {
                self.key(Key::Ok, player, catalog);
            }
            return;
        }
        if self.screen == Screen::Player {
            let shown = self.ov_drawn.get() && Instant::now() < self.overlay_until;
            if click {
                crate::log(&format!(
                    "pointer click {x:.0},{y:.0} hit {hit:?} shown {shown} focus {:?} vod {}",
                    self.pl_focus,
                    player.is_vod()
                ));
            }
            self.show_overlay();
            if self.unf_box.is_some() {
                if let Some(Hit::Unfollow(i)) = hit {
                    self.unf_box = Some(i);
                    if click {
                        self.key(Key::Ok, player, catalog);
                    }
                }
                return;
            }
            match hit {
                Some(Hit::Ov(b)) if shown => {
                    self.ov_btn = b;
                    self.ov_btn_set = true;
                    self.pl_focus = PlFocus::Btn;
                    if click {
                        self.key(Key::Ok, player, catalog);
                    }
                }
                Some(Hit::PlAvatar) if shown => {
                    self.pl_focus = PlFocus::Avatar;
                    if click {
                        self.key(Key::Ok, player, catalog);
                    }
                }
                Some(Hit::Quality(i)) if shown && self.qmenu.is_some() => {
                    self.qmenu = Some(i);
                    if click {
                        self.key(Key::Ok, player, catalog);
                    }
                }
                Some(Hit::Back) if shown => {
                    self.pl_focus = PlFocus::Back;
                    if click {
                        self.leave_player(player);
                    }
                }
                Some(Hit::Track) if shown && self.qmenu.is_none() => {
                    self.pl_focus = PlFocus::Knob;
                    if click && player.is_vod() {
                        self.key(Key::Ok, player, catalog);
                    }
                }
                Some(Hit::SkipMuted) if click && !shown => {
                    self.skip_muted(player);
                    self.overlay_until = Instant::now();
                }
                _ if click && self.qmenu.is_some() => self.qmenu = None,
                _ if click && shown && player.is_vod() => {
                    self.pl_focus = PlFocus::Knob;
                    self.key(Key::Ok, player, catalog);
                }
                _ => {}
            }
            self.pointer_on = true;
            return;
        }
        let Some(h) = hit else { return };
        if h == Hit::PipClose {
            if click {
                self.close_pip(player, None);
            }
            return;
        }
        if h == Hit::PipExpand {
            if click {
                self.leave_pip_to_player();
                self.hits.borrow_mut().clear();
            }
            return;
        }
        if h == Hit::Pip {
            if click {
                self.leave_pip_to_player();
                self.hits.borrow_mut().clear();
            }
            return;
        }
        match h {
            Hit::Menu(i) => {
                self.in_menu = true;
                self.menu = i;
                self.menu_refresh = false;
            }
            Hit::Refresh => {
                self.in_menu = true;
                self.menu_refresh = true;
            }
            Hit::Card(which, r, c) => {
                self.in_menu = false;
                self.menu_refresh = false;
                let rows = match which {
                    0 => &mut self.home,
                    1 => &mut self.following,
                    4 => &mut self.fav_rows,
                    5 => &mut self.hist_rows,
                    2 => {
                        self.sfocus = SearchFocus::Results;
                        &mut self.results
                    }
                    _ => {
                        self.ch_in_rows = true;
                        &mut self.ch_rows
                    }
                };
                if r < rows.rows.len() && c < rows.rows[r].cards.len() {
                    rows.row = r;
                    rows.set_col(r, c);
                }
            }
            Hit::Browse(i) => {
                self.in_menu = false;
                self.menu_refresh = false;
                self.browse_focus = i;
            }
            Hit::Cat(i) => self.cat_focus = i,
            Hit::Key(r, c) => {
                self.in_menu = false;
                self.menu_refresh = false;
                self.sfocus = SearchFocus::Keyboard;
                self.kb = (r, c);
            }
            Hit::List(i) => {
                self.in_menu = false;
                self.menu_refresh = false;
                self.sfocus = SearchFocus::List;
                self.list_focus = i;
            }
            Hit::ChBtn(i) => {
                self.ch_in_rows = false;
                self.ch_btn = i;
            }
            Hit::Prompt(i) => self.prompt.focus = i,
            Hit::Profile(i) => {
                self.in_menu = false;
                self.menu_refresh = false;
                self.prof_focus = i;
            }
            // (the player's options page has its rows as Settings has)
            Hit::Setting(i) if self.screen == Screen::Options => self.opt_focus = Some(i),
            Hit::Setting(i) => {
                self.in_menu = false;
                self.menu_refresh = false;
                self.set_focus = i;
            }
            Hit::Retry => {
                self.in_menu = false;
                self.menu_refresh = false;
            }
            Hit::Ov(_) | Hit::Quality(_) | Hit::Unfollow(_) | Hit::Back | Hit::PlAvatar | Hit::Track | Hit::SkipMuted | Hit::Hold(_) | Hit::Pip | Hit::PipExpand | Hit::PipClose => {}
        }
        self.check_tile_press();
        if click {
            let prev = self.screen;
            self.key(if h == Hit::Back { Key::Back } else { Key::Ok }, player, catalog);
            if self.screen != prev {
                self.hits.borrow_mut().clear();
            }
            self.pointer_on = true;
        }
    }

    /// A wheel turn: rows up or down, as the arrows.
    pub fn wheel(&mut self, down: bool, player: &mut Player, catalog: &Catalog) {
        self.cancel_tile_press();
        self.key(if down { Key::Down } else { Key::Up }, player, catalog);
    }
}
