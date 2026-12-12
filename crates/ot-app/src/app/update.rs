//! Updates (no bolli counterpart: Twitch's TV app is updated by the TV's store). Settings › Updates looks for the
//! newest release's manifest (ot_core::update) and, when the Homebrew Channel's service answers, installs it
//! through that service after asking; the TV's installer closes the app as it installs, so the confirm box says it
//! must be opened again. After an update, the first run shows that version's notes from CHANGELOG.md once, with a
//! line about Ko-fi.

use super::*;
use crate::luna::Luna;
use ot_core::update::{self as upd, Release, State};

const APP_ID: &str = "io.github.andreswhr.octane.twitch";
const VERSION: &str = env!("CARGO_PKG_VERSION");
/// This version's notes, from the CHANGELOG built in.
const CHANGELOG: &str = include_str!("../../../../CHANGELOG.md");
const HB: &str = "luna://org.webosbrew.hbchannel.service/";
pub(super) const KOFI: &str = "https://ko-fi.com/andreswhr";

#[derive(Default)]
pub(super) struct Upd {
    state: State,
    /// The manifest asked (a test hook may point it elsewhere).
    pub(super) manifest_url: String,
    checking: bool,
    /// The check was the daily one at start (its news is a toast, not the Settings row).
    quiet: bool,
    latest: Option<Release>,
    error: bool,
    /// A check answered (Up to date is said only then).
    checked: bool,
    no_manifest: bool,
    /// The day of a daily look under way (kept in the state only once it answers).
    day: u64,
    /// The Homebrew Channel's service answered (None: not asked yet, or no answer yet).
    hb: Option<bool>,
    pub(super) installing: bool,
    pub(super) progress: Option<f32>,
    /// When the install started or last reported progress (a stall with no reply fails the prompt).
    install_at: Option<Instant>,
    /// What's new: the points, the first one in view, and the screen it covers.
    pub(super) news: Vec<String>,
    pub(super) news_top: usize,
    pub(super) news_more: std::cell::Cell<bool>,
    pub(super) news_back: Option<Screen>,
    pub(super) kofi_qr: Option<qrcodegen::QrCode>,
    /// The notes due at start, opened over the start page on the first tick.
    pub(super) pending: Option<Vec<String>>,
}

impl App {
    /// Test hook: the manifest asked instead of the newest release's.
    #[cfg(feature = "test-hooks")]
    pub fn set_manifest_url(&mut self, url: &str) {
        self.upd.manifest_url = url.into();
    }

    /// At start: the notes, once, after an update (not when a launch parameter opens something), and the daily look
    /// for a newer version.
    pub fn update_start(&mut self, catalog: &Catalog, opens_something: bool) {
        // (anything a version before update.json kept: a setting, the account, history, positions, searches, favorites)
        let had_data = [crate::prefs::FILE_NAME, "token.json", "history.json", "resume.json", "recent.json", "favorites.json"]
            .iter()
            .any(|f| self.data_dir.join(f).exists());
        let loaded = State::load(&self.data_dir);
        let notes = upd::notes(CHANGELOG, VERSION);
        let due = upd::notes_due(loaded.as_ref(), had_data, VERSION, &notes);
        self.upd.state = loaded.unwrap_or_default();
        if self.upd.manifest_url.is_empty() {
            self.upd.manifest_url = upd::MANIFEST_URL.into();
        }
        if self.upd.state.last_seen.as_deref() != Some(VERSION) {
            if due && !opens_something {
                self.upd.pending = Some(notes);
            }
            // (a fresh install, or the notes passed over for a direct launch: they are not owed later)
            self.upd.state.last_seen = Some(VERSION.into());
        }
        let today = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() / 86_400).unwrap_or(0);
        if today != self.upd.state.checked_day {
            self.upd.day = today;
            self.upd.quiet = true;
            self.check_update(catalog);
        }
        let _ = self.upd.state.save(&self.data_dir);
    }

    /// The notes of this version over the screen (Settings › Version's OK, and after an update).
    pub(super) fn open_news(&mut self, notes: Vec<String>) {
        if notes.is_empty() {
            return;
        }
        self.upd.news = notes;
        self.upd.news_top = 0;
        if self.upd.kofi_qr.is_none() {
            self.upd.kofi_qr = qrcodegen::QrCode::encode_text(KOFI, qrcodegen::QrCodeEcc::Medium).ok();
        }
        if self.screen != Screen::News {
            self.upd.news_back = Some(self.screen);
        }
        self.screen = Screen::News;
    }

    pub(super) fn open_this_news(&mut self) {
        self.open_news(upd::notes(CHANGELOG, VERSION));
    }

    pub(super) fn news_key(&mut self, k: Key) {
        match k {
            Key::Down if self.upd.news_more.get() => self.upd.news_top += 1,
            Key::Up => self.upd.news_top = self.upd.news_top.saturating_sub(1),
            Key::Ok | Key::Back => self.screen = self.upd.news_back.take().unwrap_or(Screen::Home),
            _ => {}
        }
    }

    /// Asks for the newest manifest and whether the Homebrew Channel's service is there to install it.
    pub(super) fn check_update(&mut self, catalog: &Catalog) {
        if self.upd.checking || self.upd.installing {
            return;
        }
        self.upd.checking = true;
        self.upd.error = false;
        catalog.ask(Ask::Update(self.upd.manifest_url.clone()));
        if self.upd.hb != Some(true) {
            self.upd.hb = None;
            if Luna::helper_call(&format!("{HB}getConfiguration"), "{}", crate::player::TAG_HB, false).is_err() {
                self.upd.hb = Some(false);
            }
        }
    }

    pub(super) fn on_update(&mut self, r: Result<Option<Release>, String>) {
        self.upd.checking = false;
        self.upd.latest = None;
        self.upd.checked = false;
        self.upd.no_manifest = false;
        let quiet = std::mem::take(&mut self.upd.quiet);
        match r {
            Ok(rel) => {
                if quiet {
                    self.upd.state.checked_day = self.upd.day;
                    let _ = self.upd.state.save(&self.data_dir);
                }
                let Some(rel) = rel else {
                    self.upd.no_manifest = true;
                    return;
                };
                crate::log(&format!("update: latest {}", rel.version));
                self.upd.checked = true;
                let newer = upd::is_newer(&rel.version, VERSION);
                if newer && quiet {
                    self.toast(&trf("Version {0} is available: see Settings › Updates.", &[&rel.version]));
                }
                self.upd.latest = newer.then_some(rel);
            }
            Err(e) => {
                crate::log(&format!("update: check failed: {e}"));
                self.upd.error = !quiet;
            }
        }
    }

    /// The Homebrew Channel's replies (its configuration, an install's steps), as the player hands them on.
    pub(super) fn update_tick(&mut self, player: &mut Player) {
        // An install whose service stops reporting must not sit on its button-less prompt
        // forever: after 90 s without progress, fail it like any other refused install.
        if self.upd.installing && self.upd.install_at.is_some_and(|t| t.elapsed() >= Duration::from_secs(90)) {
            self.upd.installing = false;
            self.upd.install_at = None;
            self.upd.progress = None;
            crate::log("update: install stalled (no progress for 90 s)");
            self.prompt = Prompt {
                title: tr("Update failed").into(),
                lines: vec![
                    (tr("The install seems to have stalled.").into(), false),
                    (tr("Nothing was changed; the version you have keeps working.").into(), false),
                ],
                buttons: vec![(tr("OK").into(), Act::ToSettings)],
                focus: 0,
                no_art: true,
            };
        }
        for (tag, payload) in std::mem::take(&mut player.hb_replies) {
            let v: serde_json::Value = serde_json::from_str(&payload).unwrap_or_default();
            if tag == crate::player::TAG_LOCALE {
                if let Some(loc) = v["settings"]["localeInfo"]["locales"]["UI"].as_str() {
                    crate::log(&format!("locale: {loc}"));
                    self.sys_lang = i18n::from_locale(loc);
                    self.apply_lang();
                }
                continue;
            }
            let ok = v["returnValue"].as_bool() == Some(true);
            if tag == crate::player::TAG_HB {
                self.upd.hb = Some(ok);
                if !ok {
                    crate::log(&format!("update: no Homebrew Channel: {}", v["errorText"].as_str().unwrap_or("")));
                }
                continue;
            }
            if !self.upd.installing {
                continue;
            }
            crate::log(&format!("update: {}", payload.chars().take(200).collect::<String>()));
            if !ok {
                self.upd.installing = false;
                self.upd.progress = None;
                let why = match v["errorText"].as_str() {
                    Some(e) if e.starts_with("Invalid file checksum") => tr("The download did not match the release's checksum.").to_string(),
                    Some(e) if !e.is_empty() => e.chars().take(120).collect(),
                    _ => tr("The Homebrew Channel did not install it.").into(),
                };
                self.prompt = Prompt {
                    title: tr("Update failed").into(),
                    lines: vec![(why, false), (tr("Nothing was changed; the version you have keeps working.").into(), false)],
                    buttons: vec![(tr("OK").into(), Act::ToSettings)],
                    focus: 0,
                    no_art: true,
                };
            } else if v["finished"].as_bool() == Some(true) {
                // (the installer closes the app before this, as a rule)
                self.upd.installing = false;
                self.upd.install_at = None;
                self.upd.progress = Some(1.0);
                self.prompt.lines = vec![(tr("Installed. Open Octane for Twitch again from your TV's apps.").into(), false)];
            } else if let Some(s) = v["statusText"].as_str() {
                self.upd.install_at = Some(Instant::now());
                if let Some(p) = v["progress"].as_f64() {
                    self.upd.progress = Some((p as f32 / 100.0).clamp(0.0, 1.0));
                } else if s.starts_with("Verifying") || s.starts_with("Installing") {
                    self.upd.progress = Some(1.0);
                }
                self.prompt.lines = vec![(s.to_string(), false)];
            }
        }
    }

    /// Back on an install's steps (one that stalls): Settings again; the Homebrew Channel may still finish it.
    pub(super) fn leave_install(&mut self) {
        self.upd.installing = false;
        self.upd.install_at = None;
        self.upd.progress = None;
        self.screen = Screen::Settings;
    }

    /// Settings › Updates' OK: install what was found (asking first), else look again.
    pub(super) fn update_ok(&mut self, catalog: &Catalog) {
        match (&self.upd.latest, self.upd.hb) {
            (Some(rel), Some(true)) => {
                let v = rel.version.clone();
                self.show_prompt(
                    &trf("Update to version {0}?", &[&v]),
                    tr("Install this fork's update? Reopen Octane from your TV's apps when installation finishes."),
                    vec![(tr("Not now").into(), Act::ToSettings), (tr("Update").into(), Act::Update)],
                );
                self.prompt.no_art = true;
            }
            _ => self.check_update(catalog),
        }
    }

    /// The confirm box's Update: everything is saved as it changes, so the app may close at any moment from here.
    pub(super) fn install_update(&mut self, player: &mut Player) {
        let Some(rel) = self.upd.latest.clone() else { return };
        player.stop();
        // The preserved stream cannot resume after the app restarts into the new version.
        self.preserved = None;
        let _ = self.prefs.save(&self.data_dir);
        let p = serde_json::json!({ "id": APP_ID, "ipkUrl": rel.ipk_url, "ipkHash": rel.sha256, "subscribe": true }).to_string();
        crate::log(&format!("update: installing {}", rel.version));
        match Luna::helper_call(&format!("{HB}install"), &p, crate::player::TAG_UPDATE, true) {
            Ok(()) => {
                self.upd.installing = true;
                self.upd.install_at = Some(Instant::now());
                self.upd.progress = Some(0.0);
                self.enter_prompt(Prompt {
                    title: trf("Updating to version {0}", &[&rel.version]),
                    lines: vec![(tr("Starting…").into(), false)],
                    buttons: Vec::new(),
                    focus: 0,
                    no_art: true,
                });
            }
            Err(e) => {
                crate::log(&format!("update: install call: {e}"));
                self.show_prompt(tr("Update failed"), tr("The Homebrew Channel could not be reached."), vec![(tr("OK").into(), Act::ToSettings)]);
                self.prompt.no_art = true;
            }
        }
    }

    pub(super) fn update_text(&self) -> (&'static str, String, String) {
        let u = &self.upd;
        let (value, line) = if u.checking {
            (tr("Checking…").to_string(), tr("Looking for a newer version on GitHub.").to_string())
        } else if let Some(rel) = &u.latest {
            let line = match u.hb {
                Some(true) => trf("Version {0} is out. OK installs it through the Homebrew Channel; it asks first.", &[&rel.version]),
                _ => trf("Version {0} is out: install it from the Homebrew Channel or the GitHub Releases page.", &[&rel.version]),
            };
            (trf("{0} available", &[&rel.version]), line)
        } else if u.error {
            (String::new(), tr("GitHub could not be reached. OK tries again.").into())
        } else if u.no_manifest {
            (tr("No release available").into(), tr("No update package is available from this fork. OK checks again.").into())
        } else if u.checked {
            (tr("Up to date").into(), tr("This is the newest version. OK looks again.").into())
        } else {
            (String::new(), tr("OK looks for a newer version on GitHub.").into())
        };
        (tr("Updates"), value, line)
    }

    /// What's new: the version's points (Up and Down scroll), the Ko-fi line and its code, Continue.
    pub(super) fn draw_news(&self, g: &mut Gfx, t: &mut Text) {
        let acc = self.accent.cur;
        if self.background_animation() {
            self.orbs.draw(g, 0.95, &acc);
        }
        let (px, py, pw, ph) = (150.0, 80.0, W - 300.0, H - 160.0);
        theme::panel_color(g, px, py, pw, ph, 16.0, theme::OVERLAY);
        let tx = px + 80.0;
        t.draw(g, &trf("What's new in {0}", &[VERSION]), tx, py + 60.0, 52, Weight::Bold, TEXT);
        let (text_w, bottom) = (1000.0, py + ph - 150.0);
        let mut y = py + 160.0;
        let mut more = false;
        for (i, p) in self.upd.news.iter().enumerate().skip(self.upd.news_top) {
            let lines = t.wrap(p, 26, Weight::Regular, text_w - 36.0, 4);
            let need = lines.len() as f32 * 38.0;
            if y + need > bottom && i > self.upd.news_top {
                more = true;
                break;
            }
            g.circle(tx + 8.0, y + 18.0, 5.0, MUTED);
            for l in &lines {
                t.draw(g, l, tx + 36.0, y, 26, Weight::Regular, TEXT);
                y += 38.0;
            }
            y += 16.0;
        }
        self.upd.news_more.set(more);
        if more || self.upd.news_top > 0 {
            let hint = match (self.upd.news_top > 0, more) {
                (true, true) => tr("▲ ▼  more"),
                (true, false) => tr("▲  more"),
                _ => tr("▼  more"),
            };
            t.draw(g, hint, tx + 36.0, bottom + 6.0, 22, Weight::Bold, MUTED);
        }
        // Continue (OK or Back)
        let cont = tr("Continue");
        let (bw, by) = (t.measure(cont, 27, Weight::Bold) + 64.0, py + ph - 110.0);
        self.hit(tx, by, bw, 66.0, Hit::Prompt(0));
        theme::accent_fill(g, tx, by, bw, 66.0, theme::RADIUS, &acc);
        t.draw_centered(g, cont, tx + bw / 2.0, by + 17.0, 27, Weight::Bold, acc.fg);
        // Ko-fi, on the right
        let cx = px + pw - 290.0;
        t.draw_centered(g, tr("Enjoying Octane?"), cx, py + 170.0, 30, Weight::Bold, TEXT);
        for (i, l) in t.wrap(tr("Octane is free. If it's useful to you, you can support it with a coffee on Ko-fi."), 23, Weight::Regular, 420.0, 4).iter().enumerate() {
            t.draw_centered(g, l, cx, py + 222.0 + i as f32 * 32.0, 23, Weight::Regular, MUTED);
        }
        if let Some(qr) = &self.upd.kofi_qr {
            let n = qr.size();
            let m = (260.0 / n as f32).floor();
            let side = m * n as f32;
            let (qx, qy) = (cx - side / 2.0, py + 390.0);
            // (a quiet zone of four modules, as QR readers want)
            let q = 4.0 * m;
            g.rrect(qx - q, qy - q, side + 2.0 * q, side + 2.0 * q, 16.0, 0xffffffff);
            for yy in 0..n {
                for xx in 0..n {
                    if qr.get_module(xx, yy) {
                        g.rect((qx + xx as f32 * m).round(), (qy + yy as f32 * m).round(), m, m, BG);
                    }
                }
            }
            t.draw_centered(g, "ko-fi.com/andreswhr", cx, qy + side + q + 24.0, 26, Weight::Bold, acc.acc);
        }
    }

    /// The progress bar under an update's steps (on the prompt screen).
    pub(super) fn draw_update_bar(&self, g: &mut Gfx, x: f32, y: f32) {
        let Some(p) = self.upd.progress.filter(|_| self.upd.installing) else { return };
        let acc = self.accent.cur;
        let w = 900.0;
        g.rrect(x, y, w, 14.0, 7.0, rgba(255, 255, 255, 40));
        if p > 0.0 {
            g.rrect(x, y, (w * p).max(14.0), 14.0, 7.0, acc.acc);
        }
    }
}
