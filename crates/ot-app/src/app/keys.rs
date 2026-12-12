//! Key dispatch for all screens and row navigation (bolli-twitch navigation model).

use super::*;

impl App {
    pub fn key(&mut self, k: Key, player: &mut Player, catalog: &Catalog) {
        let prev_screen = self.screen;
        self.key_inner(k, player, catalog);
        if self.screen != prev_screen {
            self.hits.borrow_mut().clear();
        }
    }

    pub(super) fn key_inner(&mut self, k: Key, player: &mut Player, catalog: &Catalog) {
        if matches!(k, Key::Up | Key::Down | Key::Left | Key::Right) {
            self.pointer_on = false;
        }
        self.lift = 0.0;
        if self.background_animation() {
            let orb_k = match k {
                Key::Left | Key::Rewind => OrbPush::Left,
                Key::Right | Key::FastForward => OrbPush::Right,
                Key::Up | Key::ChannelUp => OrbPush::Up,
                Key::Down | Key::ChannelDown => OrbPush::Down,
                Key::Ok | Key::Play | Key::Pause | Key::PlayPause => OrbPush::Ok,
                Key::Back => OrbPush::Back,
            };
            self.orbs.push(orb_k, 0.55);
        }

        if self.hold_key(k, player, catalog) {
            return;
        }
        if !self.in_menu && self.failed_key(k, catalog) {
            return;
        }
        if self.in_menu && matches!(self.screen, Screen::Home | Screen::Favorites | Screen::History | Screen::Following | Screen::Browse | Screen::Search | Screen::Profile | Screen::Settings) {
            match k {
                Key::Left if self.screen == Screen::Home && self.menu == 0 && !self.menu_refresh => self.menu_refresh = true,
                Key::Left if self.menu_refresh => {}
                Key::Left => self.menu = self.menu.saturating_sub(1),
                Key::Right if self.menu_refresh => self.menu_refresh = false,
                Key::Right => self.menu = (self.menu + 1).min(self.menu_items().len()),
                Key::Ok if self.menu_refresh => self.ask_home(catalog),
                Key::Ok => self.go(self.menu, catalog),
                Key::Down => {
                    self.in_menu = false;
                    self.menu_refresh = false;
                }
                Key::Back if self.screen != Screen::Home => self.go(0, catalog),
                Key::Back => self.quit = true,
                _ => {}
            }
            return;
        }
        match self.screen {
            Screen::Home | Screen::Favorites | Screen::History | Screen::Following => self.rows_key(k, player, catalog),
            Screen::Browse => match k {
                Key::Ok => {
                    if let Some(c) = self.browse.get(self.browse_focus).cloned() {
                        self.open(c, player, catalog);
                    }
                }
                Key::Back => self.in_menu = true,
                _ => match grid_step(self.browse_focus, self.browse.len(), BROWSE_PER, k) {
                    Some(f) => self.browse_focus = f,
                    None if k == Key::Up => self.in_menu = true,
                    None => {}
                },
            },
            Screen::Search => self.search_key(k, player, catalog),
            Screen::Category => match k {
                Key::Ok if self.cat_back_focus => {
                    self.cat_back_focus = false;
                    self.screen = self.cat_back;
                    self.loading = false;
                }
                Key::Ok => {
                    if let Some(c) = self.cat_cards.get(self.cat_focus).cloned() {
                        self.open(c, player, catalog);
                    }
                }
                Key::Back => {
                    if self.cat_back_focus {
                        self.cat_back_focus = false;
                    } else {
                        self.screen = self.cat_back;
                        self.loading = false;
                    }
                }
                // Up from the top row highlights the back arrow; Down/Right return to the grid.
                Key::Up if !self.cat_back_focus && !self.cat_cards.is_empty() && self.cat_focus < CAT_PER => {
                    self.cat_back_focus = true;
                }
                Key::Down | Key::Right if self.cat_back_focus => {
                    self.cat_back_focus = false;
                }
                _ => {
                    if let Some(f) = grid_step(self.cat_focus, self.cat_cards.len(), CAT_PER, k) {
                        self.cat_focus = f;
                        self.cat_back_focus = false;
                    }
                }
            },
            Screen::PlayerProfile => match k {
                Key::Back => self.screen = Screen::Player,
                Key::Left | Key::Right | Key::Up | Key::Down => {
                    if self.pp_follow_shown() {
                        self.pp_focus = 1 - self.pp_focus;
                    }
                }
                Key::Ok => {
                    if self.pp_focus == 0 {
                        self.screen = Screen::Player;
                    } else if let Some((login, following)) = self.pl_follow.clone() {
                        self.follow_ask = Some((login, !following));
                        self.send_follow(catalog);
                    }
                }
                _ => {}
            },
            Screen::Player if player.is_vod() || player.phase == Phase::Loading && self.playing.as_ref().is_some_and(|c| c.kind != Kind::Stream) => {
                self.vod_key(k, player, catalog)
            }
            Screen::Player => self.live_key(k, player, catalog),
            Screen::Options => self.options_key(k, player),
            Screen::Qr => {
                if matches!(k, Key::Back | Key::Ok) {
                    self.qr_page = None;
                    self.screen = Screen::Options;
                }
            }
            Screen::NotInterested => match k {
                Key::Left => self.ni_focus = 0,
                Key::Right => self.ni_focus = 1,
                Key::Ok if self.ni_focus == 1 => {
                    // bolli not-interested.ts: told to Twitch, then Home.
                    if let Some(c) = &self.pl_channel {
                        catalog.ask(Ask::NotInterested(c.id.clone()));
                    }
                    self.opt_paused = false;
                    self.keep_position(player);
                    player.stop();
                    self.playing = None;
                    self.go(0, catalog);
                }
                Key::Ok | Key::Back => self.screen = Screen::Options,
                _ => {}
            },
            // (an update installing: the installer closes the app; Back leaves it to the Homebrew Channel)
            Screen::Ended if self.upd.installing => {
                if k == Key::Back {
                    self.leave_install();
                }
            }
            Screen::News => self.news_key(k),
            Screen::Ended => {
                let n = self.prompt.buttons.len();
                match k {
                    Key::Left => self.prompt.focus = self.prompt.focus.saturating_sub(1),
                    Key::Right => self.prompt.focus = (self.prompt.focus + 1).min(n.saturating_sub(1)),
                    Key::Ok => {
                        if let Some(&(_, a)) = self.prompt.buttons.get(self.prompt.focus) {
                            self.act(a, player, catalog);
                        }
                    }
                    Key::Back => {
                        // Back answers as the prompt's way out does (Cancel, Go Back, Go to home).
                        let way = self.prompt.buttons.iter().map(|b| b.1).find(|a| matches!(a, Act::Cancel | Act::BackRefresh | Act::Back | Act::Home | Act::ToSettings)).unwrap_or(Act::Home);
                        self.act(way, player, catalog);
                    }
                    _ => {}
                }
            }
            Screen::Channel if self.ch_in_rows => match k {
                Key::Ok => {
                    if let Some(c) = self.ch_rows.focused().cloned() {
                        self.open(c, player, catalog);
                    }
                }
                Key::Back => self.screen = self.ch_back,
                Key::Up if self.ch_rows.row == 0 => self.ch_in_rows = false,
                _ => {
                    self.ch_rows.key(k);
                }
            },
            Screen::Channel => {
                let btns = self.ch_buttons();
                self.ch_btn = self.ch_btn.min(btns.len() - 1);
                match k {
                    Key::Left => self.ch_btn = self.ch_btn.saturating_sub(1),
                    Key::Right => self.ch_btn = (self.ch_btn + 1).min(btns.len() - 1),
                    Key::Down if !self.ch_rows.rows.is_empty() => self.ch_in_rows = true,
                    Key::Ok => match btns[self.ch_btn] {
                        ChBtn::Follow => {
                            let (name, followed) = self.channel.as_ref().map(|c| (c.display_name.clone(), c.followed == Some(true))).unwrap_or_default();
                            if followed {
                                // bolli follow.ts: a followed channel asks first.
                                self.show_prompt(
                                    &trf("Unfollow {0}?", &[&name]),
                                    tr(UNFOLLOW_TEXT),
                                    vec![(tr("No, cancel").into(), Act::Cancel), (tr("Yes, unfollow").into(), Act::Unfollow)],
                                );
                            } else {
                                catalog.ask(Ask::Follow(self.ch_login.clone(), true));
                            }
                        }
                        ChBtn::Favorite => self.toggle_favorite(),
                        ChBtn::Watch => {
                            if self.take_preview(player, catalog) {
                                // (the box's playback goes on full screen)
                            } else if let Some(s) = self.channel.as_ref().and_then(|c| c.live.clone()) {
                                let card = catalog::stream_card(&s);
                                self.back_to = Screen::Channel;
                                self.preview = None;
                                self.record_last_stream(&card);
                                self.play_live(&card.id, player, catalog);
                                self.playing = Some(card);
                                self.screen = Screen::Player;
                                self.start_overlay();
                            } else if let Some(c) = self.ch_latest.clone() {
                                self.back_to = Screen::Channel;
                                self.play_card(c, player, catalog);
                            } else {
                                self.toast(tr("This channel has no videos"));
                            }
                        }
                    },
                    Key::Back => self.screen = self.ch_back,
                    _ => {}
                }
            }
            Screen::SignIn => {
                if k == Key::Back {
                    self.signin = None;
                    self.go(0, catalog);
                }
            }
            Screen::Settings => {
                let n = SETTINGS.len();
                match k {
                    Key::Up if self.set_focus == 0 => self.in_menu = true,
                    Key::Up => self.set_focus -= 1,
                    Key::Down => self.set_focus = (self.set_focus + 1).min(n - 1),
                    Key::Back => self.go(0, catalog),
                    Key::Left | Key::Right | Key::Ok => self.setting(SETTINGS[self.set_focus], k, catalog),
                    _ => {}
                }
            }
            Screen::ChatSettings => {
                if let Some(cs) = self.chatset.as_mut() {
                    match cs.key(k, &mut self.prefs) {
                        crate::chatset::Done::Stay => {}
                        crate::chatset::Done::Changed => {
                            self.chat_on = self.prefs.chat_shown;
                            let _ = self.prefs.save(&self.data_dir);
                        }
                        crate::chatset::Done::Close => {
                            self.chatset = None;
                            self.screen = self.chatset_back;
                            self.show_overlay();
                        }
                    }
                }
            }
            Screen::Profile => match k {
                Key::Up => self.prof_focus = 0,
                Key::Down => self.prof_focus = 1,
                Key::Ok if self.prof_focus == 0 => self.sign_out(player, catalog),
                Key::Ok | Key::Back => self.go(0, catalog),
                _ => {}
            },
        }
    }

    /// Home, Favorites, History and Following: OK opens the focused card, Back goes up to the menu and so does an
    /// arrow off the rows (Favorites and History: any arrow while they are empty).
    pub(super) fn rows_key(&mut self, k: Key, player: &mut Player, catalog: &Catalog) {
        let empty_leaves = matches!(self.screen, Screen::Favorites | Screen::History);
        let rows = match self.screen {
            Screen::Favorites => &mut self.fav_rows,
            Screen::History => &mut self.hist_rows,
            Screen::Following => &mut self.following,
            _ => &mut self.home,
        };
        match k {
            Key::Ok => {
                if let Some(c) = rows.focused().cloned() {
                    self.open(c, player, catalog);
                }
            }
            Key::Back => self.in_menu = true,
            _ => {
                if (empty_leaves && rows.rows.is_empty()) || !rows.key(k) {
                    self.in_menu = true;
                }
                if self.screen == Screen::Favorites {
                    self.fav_touched = !self.fav_rows.rows.is_empty();
                    self.latest_more(catalog);
                }
            }
        }
    }
}
