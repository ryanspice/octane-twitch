//! Settings (bolli account/settings.ts): its rows' keys, texts and page, signing in and out.

use super::*;

impl App {
    pub(super) fn signed_in(&mut self, token: String, login: String, catalog: &Catalog) {
        self.auth_token = Some(token.clone());
        self.proxy_auth = Some(Some(token.clone()));
        catalog.ask(Ask::SetToken(Some(token)));
        self.account = Some(login);
        self.following_refresh.change_account();
        self.following = Rows::default();
        self.signin = None;
        self.sign_code = None;
        self.go(0, catalog);
        self.save_sign_in();
    }

    /// Applies `prefs.language` (resolved against the TV's `sys_lang`) to the global translation catalog.
    pub fn apply_lang(&mut self) {
        i18n::set(self.prefs.language.resolve(self.sys_lang));
    }

    pub(super) fn save_sign_in(&mut self) {
        let Some((token, login)) = self.auth_token.as_deref().zip(self.account.as_deref()) else { return };
        if let Err(e) = ot_core::profile::save(&self.data_dir, token, login) {
            crate::log(&format!("saving sign-in failed: {:?}", e.kind()));
            self.show_prompt(
                tr("Couldn't save your sign-in"),
                tr("You're signed in for this session. Try saving again to keep your profile when Octane restarts."),
                vec![(tr("Try again").into(), Act::SaveSignIn), (tr("Continue for now").into(), Act::Home)],
            );
        }
    }

    pub(super) fn sign_out(&mut self, catalog: &Catalog) {
        if let Err(e) = ot_core::profile::clear(&self.data_dir) {
            crate::log(&format!("removing saved sign-in failed: {:?}", e.kind()));
            self.toast(tr("Signed out for this session. Octane couldn't remove the saved sign-in."));
        }
        catalog.ask(Ask::SetToken(None));
        self.proxy_auth = Some(None);
        self.auth_token = None;
        self.account = None;
        self.following_refresh.change_account();
        self.following = Rows::default();
        self.go(0, catalog);
    }

    /// A Settings row's Left/Right (value before/after) or OK (bolli settings.ts).
    pub(super) fn setting(&mut self, s: Set, k: Key, catalog: &Catalog) {
        let flip = matches!(k, Key::Left | Key::Right | Key::Ok);
        match s {
            Set::Profile if k == Key::Ok => {
                if self.account.is_some() {
                    self.screen = Screen::Profile;
                    self.prof_focus = 0;
                } else {
                    self.screen = Screen::SignIn;
                    self.sign_code = None;
                    self.sign_error = None;
                    self.signin = Some(signin::SignIn::start());
                }
                return;
            }
            Set::StartPage => {
                let i = STARTS.iter().position(|p| *p == self.prefs.start_page).unwrap_or(0) as isize;
                let d = if k == Key::Left { -1 } else { 1 };
                self.prefs.start_page = STARTS[(i + d).rem_euclid(STARTS.len() as isize) as usize];
            }
            Set::Accent if matches!(k, Key::Left | Key::Right) => self.prefs.step_accent(if k == Key::Left { -1 } else { 1 }),
            Set::Theme if flip => {
                self.prefs.ui_theme = self.prefs.ui_theme.step(if k == Key::Left { -1 } else { 1 });
            }
            Set::BackgroundAnimation if flip => {
                self.prefs.backgrounds = self.prefs.backgrounds.step(if k == Key::Left { -1 } else { 1 });
            }
            Set::PointsPos if flip => {
                self.prefs.points_pos = self.prefs.points_pos.step(if k == Key::Left { -1 } else { 1 });
            }
            Set::TextBackgrounds if flip => {
                self.prefs.text_backgrounds = self.prefs.text_backgrounds.step(if k == Key::Left { -1 } else { 1 });
            }
            Set::MinimalView if flip => {
                self.prefs.minimal_view = self.prefs.minimal_view.step(if k == Key::Left { -1 } else { 1 });
            }
            Set::StartOverlay if flip => {
                let all = crate::prefs::OVERLAY_START_MS;
                let i = all.iter().position(|v| *v == self.prefs.overlay_start_ms).unwrap_or(all.len() - 1) as isize;
                let d = if k == Key::Left { -1 } else { 1 };
                self.prefs.overlay_start_ms = all[(i + d).rem_euclid(all.len() as isize) as usize];
            }
            Set::PreserveStream if flip => {
                let all = crate::prefs::PRESERVE_SECS;
                let i = all.iter().position(|v| *v == self.prefs.preserve_secs).unwrap_or(2) as isize;
                let d = if k == Key::Left { -1 } else { 1 };
                self.prefs.preserve_secs = all[(i + d).rem_euclid(all.len() as isize) as usize];
            }
            Set::ReducedMotion if flip => {
                self.prefs.reduced_motion = !self.prefs.reduced_motion;
            }
            Set::LoadingWord if flip => {
                self.prefs.loading_word = self.prefs.loading_word.step(if k == Key::Left { -1 } else { 1 });
            }
            Set::Language if flip => {
                self.prefs.language = self.prefs.language.step(if k == Key::Left { -1 } else { 1 });
                self.apply_lang();
            }
            Set::Quality if matches!(k, Key::Left | Key::Right) => {
                // Cycle Auto, Auto (max), and the remembered height when there is one.
                let old = self.prefs.remembered_quality;
                let mut options = vec![None, Some(QualityPref::auto_max())];
                if let Some(q) = old.filter(|q| !q.is_auto_max()) {
                    options.push(Some(q));
                }
                let i = options.iter().position(|o| *o == old).unwrap_or(0) as isize;
                let d = if k == Key::Left { -1 } else { 1 };
                let next = options[(i + d).rem_euclid(options.len() as isize) as usize];
                self.prefs.remembered_quality = next;
                self.qauto_max = next.is_some_and(|q| q.is_auto_max());
                self.qpick = next.and_then(|q| (!q.is_auto_max()).then_some(q.height));
            }
            Set::Quality if k == Key::Ok => {
                self.prefs.remembered_quality = None;
                self.qpick = None;
                self.qauto_max = false;
            }
            Set::Mature if flip => self.prefs.mature_warning = !self.prefs.mature_warning,
            Set::AdsNotice if flip => self.prefs.ads_notice = !self.prefs.ads_notice,
            Set::StartDim if flip => self.prefs.start_dim = !self.prefs.start_dim,
            Set::KeepPreview if flip => self.prefs.keep_preview = !self.prefs.keep_preview,
            Set::FavPreviews if flip => self.prefs.favorite_previews = !self.prefs.favorite_previews,
            Set::Chat if k == Key::Ok => {
                self.chatset_back = Screen::Settings;
                self.chatset = Some(crate::chatset::ChatSettings::open());
                self.screen = Screen::ChatSettings;
                return;
            }
            Set::WatchHistory => {
                self.prefs.history_mode = self.prefs.history_mode.step(if k == Key::Left { -1 } else { 1 });
                // (History's item comes or goes before Settings': focus stays on Settings)
                self.menu = self.menu_items().len();
                self.rebuild_favorites();
            }
            Set::ClearHistory if k == Key::Ok => {
                if self.history.is_empty() {
                    return;
                }
                // bolli settings.ts: the confirm box's words.
                self.show_prompt(
                    tr("Clear Watch History?"),
                    tr("Everything you watched is taken out of History. Past broadcasts still resume where you stopped."),
                    vec![(tr("No, cancel").into(), Act::ToSettings), (tr("Yes, clear").into(), Act::ClearHistory)],
                );
                return;
            }
            Set::LiveRow if flip => {
                self.prefs.favorites_live_row = !self.prefs.favorites_live_row;
                self.rebuild_favorites();
            }
            Set::AllRow if flip => {
                self.prefs.favorites_all_row = !self.prefs.favorites_all_row;
                self.rebuild_favorites();
            }
            Set::Notices if flip => self.prefs.extra_notices = !self.prefs.extra_notices,
            Set::Points if flip => self.prefs.claim_points_bonus = !self.prefs.claim_points_bonus,
            Set::Updates if k == Key::Ok => {
                self.update_ok(catalog);
                return;
            }
            Set::Version if k == Key::Ok => {
                self.open_this_news();
                return;
            }
            _ => return,
        }
        let _ = self.prefs.save(&self.data_dir);
    }

    pub(super) fn setting_text(&self, s: Set) -> (&'static str, String, String) {
        let on = |b: bool| if b { tr("On").to_string() } else { tr("Off").to_string() };
        match s {
            Set::Profile => (tr("Your Profile"), String::new(), match &self.account {
                Some(a) => trf("Signed in as {0}. Visit your profile to sign out.", &[a]),
                None => tr("Visit your profile to sign in.").into(),
            }),
            Set::StartPage => {
                let raw = match self.prefs.start_page {
                    StartPage::History => "History",
                    StartPage::Favorites => "Favorites",
                    StartPage::Following => "Following",
                    StartPage::Browse => "Browse",
                    StartPage::Search => "Search",
                    _ => "Home",
                };
                let name = tr(raw);
                let desc = match raw {
                    "Home" => tr("The app opens on Home, as Twitch's TV app does.").into(),
                    "Following" => trf("The app opens on {0} (on Home when signed out).", &[name]),
                    "History" => trf("The app opens on {0} (on Home unless Watch History has its own page).", &[name]),
                    _ => trf("The app opens on {0}.", &[name]),
                };
                (tr("Start Page"), name.into(), desc)
            }
            // Stremio Origin settings.c lookS "accent".
            Set::Accent => {
                let (key, raw_name) = crate::prefs::ACCENTS[self.prefs.accent_index()];
                let name = tr(raw_name);
                (tr("Accent Color"), name.into(), if key == "dynamic" {
                    tr("Dynamic: the colors of the channel or game in focus.").into()
                } else {
                    trf("Every screen keeps {0}, whatever is in focus.", &[name])
                })
            }
            Set::Theme => match self.prefs.ui_theme {
                UiTheme::Lg => (tr("Theme"), tr("LG Minimal").into(), tr("The flat minimal look: matte surfaces, thin focus ring.").into()),
                UiTheme::LgPlus => (tr("Theme"), tr("LG Minimal +").into(), tr("LG Minimal without the chrome: no bar, tile or row backgrounds.").into()),
                UiTheme::Original => (tr("Theme"), tr("Original").into(), tr("The liquid-glass look: frosted panels, ambient orbs and glow.").into()),
            },
            Set::StartOverlay => {
                let ms = self.prefs.overlay_start_ms;
                let value = if ms == 0 {
                    tr("Off").to_string()
                } else if ms < 1000 {
                    format!("{ms} ms")
                } else {
                    format!("{} s", ms / 1000)
                };
                (tr("Start Overlay"), value, tr("How long the controls and title stay when a video starts, in milliseconds. The overlay still shows for 5 seconds when you press a key.").into())
            }
            Set::ReducedMotion => (tr("Reduced Motion"), on(self.prefs.reduced_motion), tr("Show the loading wordmark complete and still, without tracing.").into()),
            Set::LoadingWord => match self.prefs.loading_word {
                LoadingWord::Channel => (tr("Loading Word"), tr("Channel Name").into(), tr("While a stream loads, trace the channel's name instead of the word LOADING.").into()),
                LoadingWord::Loading => (tr("Loading Word"), tr("LOADING").into(), tr("While a stream loads, trace the word LOADING, whatever channel is loading.").into()),
            },
            Set::PreserveStream => {
                let secs = self.prefs.preserve_secs;
                let value = if secs == 0 {
                    tr("Off").to_string()
                } else if secs == 60 {
                    tr("1 min").to_string()
                } else {
                    format!("{secs} s")
                };
                (tr("Preserve Stream"), value, tr("Keep the stream loaded after leaving the player for this long, so going back in resumes without reloading it (no fresh ad break).").into())
            }
            Set::MinimalView => {
                let desc = tr("Hide the hero section at the top of Home, Following, Favorites and History. Theme default follows the theme (on in LG Minimal +).");
                let value = match self.prefs.minimal_view {
                    MinimalView::ThemeDefault => tr("Theme default"),
                    MinimalView::On => tr("On"),
                    MinimalView::Off => tr("Off"),
                };
                (tr("Minimal View"), value.into(), desc.into())
            }
            Set::TextBackgrounds => {
                let desc = tr("A soft dark tint behind the title text so it reads over artwork. Theme default is off in LG Minimal +.");
                let value = match self.prefs.text_backgrounds {
                    TextBackgrounds::ThemeDefault => tr("Theme default"),
                    TextBackgrounds::On => tr("On"),
                    TextBackgrounds::Off => tr("Off"),
                };
                (tr("Text Backgrounds"), value.into(), desc.into())
            }
            Set::PointsPos => {
                let desc = tr("Where the channel-points balance shows. Theme default follows the theme (beside the viewers in LG Minimal +).");
                let value = match self.prefs.points_pos {
                    PointsPos::ThemeDefault => tr("Theme default"),
                    PointsPos::Chip => tr("Chip"),
                    PointsPos::BesideViewers => tr("Beside viewers"),
                };
                (tr("Channel Points"), value.into(), desc.into())
            }
            Set::BackgroundAnimation => match self.prefs.backgrounds {
                Backgrounds::Off => (tr("Backgrounds"), tr("Off").into(), tr("Flat background: no picture and no moving light.").into()),
                Backgrounds::On => (tr("Backgrounds"), tr("On").into(), tr("Ambient moving light behind the screens, in any theme.").into()),
                Backgrounds::Enhanced => (tr("Backgrounds"), tr("Enhanced").into(), tr("The full background: backdrop picture, vignette and moving light, as authored by the selected theme.").into()),
            },
            Set::Language => {
                let val = match self.prefs.language {
                    Language::System => match self.sys_lang {
                        Lang::EsEs => tr("System (Español)").into(),
                        Lang::En => tr("System (English)").into(),
                    },
                    Language::English => "English".into(),
                    Language::Spanish => "Español (España)".into(),
                };
                (tr("Language"), val, tr("The language of the app's texts. System follows the TV.").into())
            }
            Set::Quality => match self.prefs.remembered_quality {
                None => (tr("Remembered Quality"), tr("Auto").into(), tr("New streams start at Auto: no quality is remembered.").into()),
                Some(q) if q.is_auto_max() => (tr("Remembered Quality"), tr("Auto (max)").into(), tr("New streams start at the best quality available, even after stalls. OK forgets it: they start at Auto.").into()),
                Some(q) => {
                    let h = q.height.to_string();
                    (tr("Remembered Quality"), format!("{h}p"), trf("New streams start at {0}p. OK forgets it: they start at Auto.", &[&h]))
                }
            },
            // bolli settings.ts GATE.
            Set::Mature => (tr("Mature Content Warning"), on(self.prefs.mature_warning), if self.prefs.mature_warning {
                tr("Mature content asks \"Just one second...\" first, once per channel, as Twitch's TV app does.").into()
            } else {
                tr("Mature content plays at once; Twitch's age and region restrictions still apply.").into()
            }),
            Set::AdsNotice => (tr("Ads Skipped Notice"), on(self.prefs.ads_notice), if self.prefs.ads_notice { tr("A short notice shows each time a commercial break is skipped.").into() } else { tr("Commercial breaks are skipped without a notice.").into() }),
            // bolli settings.ts DIM.
            Set::StartDim => (tr("Start Dim"), on(self.prefs.start_dim), if self.prefs.start_dim {
                tr("A player opens with its info over a dimmed picture for a moment, as in Twitch's TV app.").into()
            } else {
                // (bolli's line goes on "keys act at once": here, as ever with the info hidden, a key shows it first)
                tr("A player opens on a clear picture; the first key shows its info.").into()
            }),
            // bolli settings.ts PREVIEW.
            Set::KeepPreview => (tr("Keep Preview on Channel Page"), on(self.prefs.keep_preview), if self.prefs.keep_preview {
                tr("On a channel's page, its live preview stays in view beside the header while you browse its videos.").into()
            } else {
                tr("On a channel's page, the header covers its live preview while you browse its videos, as in Twitch's TV app.").into()
            }),
            // bolli settings.ts FAV_PREVIEWS.
            Set::FavPreviews => (tr("Favorites Previews"), on(self.prefs.favorite_previews), if self.prefs.favorite_previews {
                tr("On Favorites, a past broadcast plays in its tile, with sound, once focus rests on it.").into()
            } else {
                tr("Favorites shows pictures only; OK still starts a past broadcast at once.").into()
            }),
            Set::Chat => (tr("Live Chat"), String::new(), crate::chatset::summary(&self.prefs)),
            // bolli settings.ts HISTORY, CLEAR, LIVE_ROW, ALL_ROW (docs/SETTINGS.md).
            Set::WatchHistory => match self.prefs.history_mode {
                HistoryMode::Favorites => (tr("Watch History"), tr("In Favorites").into(), tr("What you watched, in a Continue Watching row at the top of Favorites. Kept only on this TV.").into()),
                HistoryMode::Page => (tr("Watch History"), tr("Own Page").into(), tr("What you watched, on a History page in the menu, after Home. Kept only on this TV.").into()),
                HistoryMode::Off => (tr("Watch History"), tr("Off").into(), tr("Not shown, but still kept on this TV: it is all there when you show it again.").into()),
            },
            Set::ClearHistory => (tr("Clear History"), String::new(), if self.history.is_empty() {
                tr("Watch History is empty.").into()
            } else {
                let n = self.history.len();
                let ns = n.to_string();
                if n == 1 {
                    trf("Takes everything out of Watch History ({0} item). OK asks first.", &[&ns])
                } else {
                    trf("Takes everything out of Watch History ({0} items). OK asks first.", &[&ns])
                }
            }),
            Set::LiveRow => (tr("Live Now Row"), on(self.prefs.favorites_live_row), if self.prefs.favorites_live_row {
                tr("Favorites shows the favorites that are live in a row of their own.").into()
            } else {
                tr("Favorites leaves the Live Now row out.").into()
            }),
            Set::AllRow => (tr("All Favorites Row"), on(self.prefs.favorites_all_row), if self.prefs.favorites_all_row {
                tr("Favorites shows every favorite in a row, live or not.").into()
            } else {
                tr("Favorites leaves the All Favorites row out; hold OK on a broadcast to manage its channel.").into()
            }),
            Set::Notices => (tr("Gift and Raid Notices"), on(self.prefs.extra_notices), tr("Chat shows gift subs and raids too, which Twitch's TV app leaves out.").into()),
            Set::Points => (tr("Channel Points Bonus"), on(self.prefs.claim_points_bonus), if self.prefs.claim_points_bonus { tr("Signed in, the bonus Twitch offers as you watch a live stream is claimed for you.").into() } else { tr("The bonus Twitch offers as you watch is left for you to claim elsewhere.").into() }),
            Set::Updates => self.update_text(),
            Set::Version => (
                tr("Version"),
                if cfg!(feature = "debug-log") {
                    format!("{} (debug)", env!("CARGO_PKG_VERSION"))
                } else {
                    env!("CARGO_PKG_VERSION").into()
                },
                tr("Octane for Twitch, an ad-free Twitch client for LG TVs. OK shows what's new.").into(),
            ),
        }
    }

    pub(super) fn draw_settings(&mut self, g: &mut Gfx, t: &mut Text) {
        let acc = self.accent.cur;
        if self.background_animation() {
            self.orbs.draw(g, 0.95, &acc);
        }
        t.draw(g, tr("Settings"), LEFT, 150.0, 52, Weight::Bold, TEXT);
        let (rh, top) = (104.0, 240.0);
        let scroll = (self.set_focus as f32 - 5.0).max(0.0) * rh;
        for (i, s) in SETTINGS.iter().enumerate() {
            let y = top + i as f32 * rh - scroll;
            if y < 200.0 {
                continue;
            }
            let (title, value, line) = self.setting_text(*s);
            let focused = !self.in_menu && self.set_focus == i;
            let w = 1300.0;
            self.hit(LEFT, y, w, rh - 14.0, Hit::Setting(i));
            if focused {
                theme::accent_fill(g, LEFT, y, w, rh - 14.0, theme::RADIUS, &acc);
            } else if !self.lg_plus() {
                theme::panel(g, LEFT, y, w, rh - 14.0, theme::RADIUS);
            }
            let fg = if focused { acc.fg } else { TEXT };
            t.draw(g, title, LEFT + 32.0, y + 12.0, 28, Weight::Bold, fg);
            let line = t.fit(&line, 22, Weight::Regular, w - 360.0);
            t.draw(g, &line, LEFT + 32.0, y + 52.0, 22, Weight::Regular, if focused { fg } else { MUTED });
            if !value.is_empty() {
                let v = if matches!(s, Set::Version | Set::Profile | Set::Updates) { value } else { format!("‹  {value}  ›") };
                let vw = t.measure(&v, 26, Weight::Bold);
                t.draw(g, &v, LEFT + w - 32.0 - vw, y + 28.0, 26, Weight::Bold, fg);
                if matches!(s, Set::Accent) {
                    // the colour itself beside its name (Stremio Origin draws its swatches)
                    let (cx, cy) = (LEFT + w - 32.0 - vw - 26.0, y + 45.0);
                    g.circle(cx, cy, 13.0, 0xffff_ffff);
                    g.circle(cx, cy, 11.0, acc.acc);
                }
            }
        }
        self.draw_menu(g, t);
    }
}
