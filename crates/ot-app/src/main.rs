//! octane-twitch (webOS): native Twitch client: Home, Browse, Search, channel pages, the player and its screens
//! (behaviour ported from bolli-twitch, look from Stremio Origin), playing ad-free through the local proxy and
//! the TV's own HLS player. Logs: /tmp/octane-twitch/app.log; status: /tmp/octane-twitch/status.json.
//! Launch params (JSON, argv[1], under "parameters"): {"channel":"login"} opens that channel's player at once.

mod app;
mod catalog;
#[allow(dead_code)]
mod ffi;
mod luna;
mod plane;
mod watch;
mod player;
mod chat;
mod chatset;
mod signin;
mod ui;

use ffi::*;
use ot_core::{chatlayout, prefs};
use std::ffi::c_char;
use std::io::Write;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const APP_ID: &str = "io.github.andreswhr.octane.twitch";
const DIR: &str = "/tmp/octane-twitch";
const LOG_MAX_BYTES: u64 = 2 * 1024 * 1024;

static LOG: Mutex<Option<(std::fs::File, u64)>> = Mutex::new(None);
#[cfg(feature = "debug-log")]
const LOG_RING_MAX: usize = 1000;
#[cfg(feature = "debug-log")]
static LOG_RING: Mutex<std::collections::VecDeque<String>> = Mutex::new(std::collections::VecDeque::new());
#[cfg(feature = "debug-log")]
static LAST_STATUS: Mutex<String> = Mutex::new(String::new());

fn format_log_line(msg: &str) -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    format!("{:02}:{:02}:{:02}.{:03} {msg}\n", (t / 3_600_000) % 24, (t / 60_000) % 60, (t / 1000) % 60, t % 1000)
}

#[cfg(feature = "debug-log")]
fn push_ring(line: &str) {
    if let Ok(mut r) = LOG_RING.try_lock() {
        if r.len() >= LOG_RING_MAX {
            r.pop_front();
        }
        r.push_back(line.to_string());
    }
}

fn log(msg: &str) {
    let line = format_log_line(msg);
    eprint!("{line}");
    #[cfg(feature = "debug-log")]
    push_ring(&line);
    let mut g = LOG.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((f, written)) = g.as_mut() {
        if *written + line.len() as u64 > LOG_MAX_BYTES {
            let _ = f.flush();
            let _ = std::fs::rename(format!("{DIR}/app.log"), format!("{DIR}/app.log.1"));
            *g = std::fs::File::create(format!("{DIR}/app.log")).ok().map(|nf| (nf, 0));
        }
    }
    if let Some((f, written)) = g.as_mut() {
        if f.write_all(line.as_bytes()).is_ok() {
            *written += line.len() as u64;
        }
    }
}

fn main() {
    let _ = std::fs::create_dir_all(DIR);
    *LOG.lock().unwrap_or_else(|e| e.into_inner()) = std::fs::File::create(format!("{DIR}/app.log")).ok().map(|f| (f, 0));
    std::panic::set_hook(Box::new(|p| {
        let line = format_log_line(&format!("PANIC: {p}"));
        eprint!("{line}");
        #[cfg(feature = "debug-log")]
        push_ring(&line);
        if let Ok(mut g) = LOG.try_lock() {
            if let Some((f, written)) = g.as_mut() {
                if f.write_all(line.as_bytes()).is_ok() {
                    *written += line.len() as u64;
                }
            }
        }
    }));
    if let Err(e) = run() {
        log(&format!("fatal: {e:#}"));
        std::process::exit(1);
    }
}

/// The app's own folder (fonts, the saved sign-in).
fn app_dir() -> std::path::PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())).unwrap_or_else(|| ".".into())
}

fn key_of(ev: &SdlEvent) -> Option<app::Key> {
    // webOS: scancode at +20 (D-pad 82/81/80/79, OK 40, BACK 482), SDL keysym at +24. Media keys as Stremio Origin
    // plat_webos.c reads them: LG's own Play button 450, FF 451, REW 452; Pause is SDL's PAUSE; Play (web 415) and the
    // single play/pause key both arrive as AUDIOPLAY and cannot be told apart, so that one toggles.
    let (sc, sym) = (ev.u32_at(20), ev.u32_at(24));
    Some(match (sc, sym) {
        (82, _) | (_, 0x4000_0052) => app::Key::Up,
        (81, _) | (_, 0x4000_0051) => app::Key::Down,
        (80, _) | (_, 0x4000_0050) => app::Key::Left,
        (79, _) | (_, 0x4000_004F) => app::Key::Right,
        (40, _) | (_, 13) | (_, 0x4000_0058) => app::Key::Ok,
        (482, _) | (461, _) | (_, 0x4000_010E) | (_, 27) | (_, 8) => app::Key::Back,
        (450, _) => app::Key::Play,
        (72, _) | (_, 0x4000_0048) => app::Key::Pause,
        (261, _) | (_, 0x4000_0105) => app::Key::PlayPause,
        (451, _) | (286, _) | (_, 0x4000_011E) => app::Key::FastForward,
        (452, _) | (285, _) | (_, 0x4000_011D) => app::Key::Rewind,
        // On the C3 webOS delivers CH+/CH- with a zero keysym.
        (75 | 427 | 480, _) | (_, 0x4000_004B | 427) => app::Key::ChannelUp,
        (78 | 428 | 481, _) | (_, 0x4000_004E | 428) => app::Key::ChannelDown,
        _ => return None,
    })
}

/// The current display mode's size in pixels (1920x1080 when SDL cannot say).
fn display_size() -> (i32, i32) {
    let mut mode = SdlDisplayMode { format: 0, w: 0, h: 0, refresh_rate: 0, driver_data: std::ptr::null_mut() };
    if unsafe { SDL_GetCurrentDisplayMode(0, &mut mode) } == 0 && mode.w > 0 && mode.h > 0 {
        (mode.w, mode.h)
    } else {
        (1920, 1080)
    }
}

/// The window size to ask for on a display of (w, h): the native size up to 3840x2160, else 1080p.
/// The size SDL actually gives the GL surface (SDL_GL_GetDrawableSize) decides the render scale, so a
/// backend that keeps a 1920x1080 surface on a 4K panel simply renders at scale 1 as before.
fn pick_surface(w: i32, h: i32) -> (i32, i32) {
    if w >= 3840 && h >= 2160 {
        (3840, 2160)
    } else if w >= 1920 && h >= 1080 {
        (1920, 1080)
    } else if w > 0 && h > 0 {
        (w, h)
    } else {
        (1920, 1080)
    }
}

fn splash_ready(elapsed: Duration, ready: bool, skip_ident_floor: bool) -> bool {
    elapsed >= Duration::from_secs(8) || (ready && (skip_ident_floor || elapsed >= Duration::from_millis(1400)))
}

fn run() -> anyhow::Result<()> {
    let started_at = Instant::now();
    let launch: serde_json::Value = std::env::args().nth(1).and_then(|a| serde_json::from_str(&a).ok()).unwrap_or_default();
    let params = launch.get("parameters").cloned().unwrap_or(launch.clone());
    log(&format!("start, params {params}"));

    unsafe {
        SDL_SetHint(cstr("SDL_WEBOS_ACCESS_POLICY_KEYS_BACK").as_ptr(), cstr("true").as_ptr());
        SDL_SetHint(cstr("SDL_WEBOS_ACCESS_POLICY_KEYS_EXIT").as_ptr(), cstr("true").as_ptr());
        // SDL-webOS can also register with tvpower. Let our playback-aware client decide when to veto.
        SDL_SetHint(cstr("SDL_VIDEO_ALLOW_SCREENSAVER").as_ptr(), cstr("1").as_ptr());
        anyhow::ensure!(SDL_Init(SDL_INIT_VIDEO) == 0, "SDL_Init: {}", sdl_error());
        SDL_GL_SetAttribute(SDL_GL_CONTEXT_PROFILE_MASK, SDL_GL_CONTEXT_PROFILE_ES);
        SDL_GL_SetAttribute(SDL_GL_CONTEXT_MAJOR_VERSION, 2);
        SDL_GL_SetAttribute(SDL_GL_ALPHA_SIZE, 8);
    }
    let (disp_w, disp_h) = display_size();
    let (req_w, req_h) = pick_surface(disp_w, disp_h);
    let win = unsafe { SDL_CreateWindow(cstr("octane-twitch").as_ptr(), 0, 0, req_w, req_h, SDL_WINDOW_OPENGL | SDL_WINDOW_FULLSCREEN) };
    anyhow::ensure!(!win.is_null(), "SDL_CreateWindow: {}", sdl_error());
    let ctx = unsafe { SDL_GL_CreateContext(win) };
    anyhow::ensure!(!ctx.is_null(), "SDL_GL_CreateContext: {}", sdl_error());
    unsafe { SDL_GL_SetSwapInterval(1) };
    // The GL drawable is the surface every scale below derives from: 3840x2160 on a 4K panel that
    // honours the request, 1920x1080 where it (or the display) does not. One 1920x1080 logical
    // space is scaled to it in the vertex shader, so all draw and hit rects stay as they are.
    let (mut surf_w, mut surf_h) = (req_w, req_h);
    unsafe { SDL_GL_GetDrawableSize(win, &mut surf_w, &mut surf_h) };
    if surf_w <= 0 || surf_h <= 0 {
        (surf_w, surf_h) = (req_w, req_h);
    }
    let scale = surf_w as f32 / 1920.0;
    log(&format!("display {disp_w}x{disp_h}, requested {req_w}x{req_h}, surface {surf_w}x{surf_h} (scale {scale:.2})"));
    // A larger still decode only bounds the full-screen backdrop's softness on 4K; the 64 MiB /
    // 450-slot budgets in ui/images.rs still bound every picture.
    ui::images::set_decode_max_w(if scale > 1.25 { 1280 } else { 960 });
    let window_id = exported_window(surf_w, surf_h, scale);
    log(&format!("exported window: {window_id:?}"));

    let mut gfx = ui::gfx::Gfx::new(surf_w, surf_h)?;
    let font = app_dir().join("inter.ttf");
    let mut text = ui::text::Text::new(&font.to_string_lossy())?;
    text.set_density(scale);
    let mut images = ui::images::Images::new(4);

    let (lunah, replies) = luna::Luna::open(APP_ID)?;
    log(&format!("luna registered as {}", lunah.name));
    let cfg = ot_core::config::Config::default();
    // Exercise an actual recording handoff with the real decoder, independent
    // of which backup feeds happen to be available during the test.
    #[cfg(feature = "test-hooks")]
    let cfg = {
        let mut cfg = cfg;
        if params["fake_break"].is_array() && params["no_backups"] == true {
            cfg.backup.clear();
        }
        cfg
    };
    let mut proxy = None;
    // 8089 belongs to LG's nn-proxy on this firmware; start clear of it.
    for port in 8090..8100 {
        match ot_core::server::Proxy::start_for_player(ot_core::twitch::Twitch::new(cfg.clone(), None), port, 1080, std::sync::Arc::new(|m: &str| log(m))) {
            Ok(p) => {
                proxy = Some(p);
                break;
            }
            Err(e) => log(&format!("port {port}: {e}")),
        }
    }
    let proxy = proxy.ok_or_else(|| anyhow::anyhow!("no free port for the proxy"))?;
    #[cfg(feature = "debug-log")]
    {
        let log_reader = std::sync::Arc::new(|| {
            let r = LOG_RING.lock().unwrap_or_else(|e| e.into_inner());
            let mut out = String::new();
            for line in r.iter() {
                out.push_str(line);
            }
            out
        });
        let status_reader = std::sync::Arc::new(|| LAST_STATUS.lock().unwrap_or_else(|e| e.into_inner()).clone());
        proxy.set_debug(log_reader, status_reader);
        log(&format!("debug-log enabled: http://127.0.0.1:{}/debug/log and /debug/status", proxy.port));
    }
    let mut player = player::Player::new(lunah, replies, proxy, APP_ID, window_id);
    player.keep_screensaver_away();
    #[cfg(feature = "test-hooks")]
    {
        let secs_opt = |v: Option<f64>| Duration::from_secs_f64(v.filter(|x| x.is_finite() && *x >= 0.0).unwrap_or(0.0));
        // {"fake_break":[from_s,len_s]}: a commercial break made up in the live stream (the backup fills it).
        if let Some(b) = params["fake_break"].as_array() {
            player.proxy.set_fake_break(secs_opt(b.first().and_then(|v| v.as_f64())), secs_opt(b.get(1).and_then(|v| v.as_f64())));
        }
        // Issue 1 hooks: {"fake_stuck":[from_s,len_s]} Twitch's playlist stops moving for a while; {"fake_error":at_s}
        // one fetch fails; {"allow_repeats":true} the timeline appends repeats as 0.1.0 did.
        if let Some(b) = params["fake_stuck"].as_array() {
            player.proxy.set_fake_stuck(secs_opt(b.first().and_then(|v| v.as_f64())), secs_opt(b.get(1).and_then(|v| v.as_f64())));
        }
        if let Some(at) = params["fake_error"].as_f64().filter(|x| x.is_finite() && *x >= 0.0) {
            player.proxy.set_fake_error(Duration::from_secs_f64(at));
        }
        if params["allow_repeats"].as_bool() == Some(true) {
            player.proxy.set_allow_repeats(true);
        }
    }

    // The app's writable folder (data/, shipped 0777 in the ipk: the app runs unprivileged), and a saved
    // sign-in there ({"token","login"}); else a guest.
    let data = app_dir().join("data");
    let _ = std::fs::create_dir_all(&data);
    let saved = ot_core::profile::load(&data);
    let restore_failed = saved.is_err();
    let (token, account) = match saved {
        Ok(Some(saved)) => (Some(saved.token), Some(saved.login)),
        Ok(None) => (None, None),
        Err(e) => {
            log(&format!("restoring saved sign-in failed: {:?}", e.kind()));
            (None, None)
        }
    };
    log(&format!("signed in: {}", token.is_some()));
    #[cfg(feature = "test-hooks")]
    {
        // {"fail_lists":N}: the first N lists asked fail as no answer ({"fail_refused":true}: as Twitch refusing).
        catalog::FAIL_LISTS.store(params["fail_lists"].as_u64().unwrap_or(0) as u32, std::sync::atomic::Ordering::Relaxed);
        catalog::FAIL_REFUSED.store(params["fail_refused"].as_bool().unwrap_or(false), std::sync::atomic::Ordering::Relaxed);
    }
    // (the proxy asks a subscribers-only stream again with the account)
    player.proxy.set_auth(token.clone());
    let catalog = catalog::Catalog::start(token.clone());
    let mut app = app::App::new(&catalog, &data, account, token);
    if restore_failed {
        app.toast(ot_core::i18n::tr("Octane couldn't read your saved sign-in. You can sign in again in Settings."));
    }
    // Launch parameter: {"mute":true} plays silently (the app's own pipeline, not the TV's volume);
    // {"profile":"<login>"} opens a channel's page.
    player.silent = params["mute"].as_bool().unwrap_or(false);
    // {"say":"<line>"} posts that line in the chat with the signed-in account: only in builds made with
    // `--features say-hook`, so no other app can make a release build write in someone's chat.
    #[cfg(feature = "say-hook")]
    {
        app.say = params["say"].as_str().map(str::to_string);
    }
    #[cfg(feature = "test-hooks")]
    {
        // {"mature":true}: Settings' Mature Content Warning on for this run (not saved), to see the gate.
        if params["mature"].as_bool() == Some(true) {
            app.warn_mature();
        }
        // {"prefs":{...}}: settings for this run only (prefs.json keys); {"chatsettings":true}: Settings › Live Chat.
        if params["prefs"].is_object() {
            app.prefs_for_run(&params["prefs"]);
        }
        // {"stalls":N}: N stalls made up in the playback on screen, one every 8 s (Auto steps down after two).
        app.fake_stalls(params["stalls"].as_u64().unwrap_or(0) as u32);
        if params["chatsettings"].as_bool() == Some(true) {
            app.open_chat_settings();
        }
        // {"manifest":"http://…"}: Settings › Updates asks this manifest instead of the newest release's.
        if let Some(u) = params["manifest"].as_str() {
            app.set_manifest_url(u);
        }
    }
    // Apply the persisted/override language and ask webOS for the TV's UI locale.
    app.apply_lang();
    let _ = luna::Luna::helper_call(
        "luna://com.webos.settingsservice/getSystemSettings",
        r#"{"keys":["localeInfo"]}"#,
        player::TAG_LOCALE,
        false,
    );
    // After an update, What's new once (not over something a launch parameter opens); the daily look for a newer one.
    let opens_something = ["channel", "profile", "search", "video", "clip", "tab"].iter().any(|k| !params[*k].is_null());
    app.update_start(&catalog, opens_something);
    // Test hook: {"tab":"favorites"} opens that menu item (Home, History, Favorites, Following, Browse, Search, Settings).
    if let Some(tab) = params["tab"].as_str() {
        app.open_tab(tab, &catalog);
    }
    if let Some(c) = params["channel"].as_str() {
        app.open_channel(c, &mut player, &catalog);
    }
    if let Some(c) = params["profile"].as_str() {
        app.open_page(c, &catalog);
    }
    if let Some(c) = params["search"].as_str() {
        app.open_search(c, &catalog);
    }
    if let Some(v) = params["video"].as_str() {
        app.open_video(v, params["login"].as_str().unwrap_or_default(), params["at"].as_u64().unwrap_or(0), &mut player, &catalog);
    }
    if let Some(c) = params["clip"].as_str() {
        app.open_clip(c, params["login"].as_str().unwrap_or_default(), &mut player, &catalog);
    }

    // Test hook: {"keys":"right,right,ok,back"} presses those keys one by one (every 2.5 s or "key_ms", from 8 s);
    // "wait" lets one turn pass; "okdown" and "okup" press and release OK apart (OK held: "okdown,okup" with key_ms
    // over 400); media keys: "play", "pause", "playpause", "ff", "rew"; pointer: "move:X:Y", "click:X:Y" (1920x1080).
    #[cfg(feature = "test-hooks")]
    enum Step {
        Key(app::Key, u8),
        Pointer(f32, f32, bool),
        Wait,
    }
    #[cfg(feature = "test-hooks")]
    let mut script: std::collections::VecDeque<Step> = params["keys"]
        .as_str()
        .unwrap_or_default()
        .split(',')
        .filter_map(|k| {
            let k = k.trim();
            if let Some(rest) = k.strip_prefix("move:").or_else(|| k.strip_prefix("click:")) {
                let click = k.starts_with("click:");
                let mut parts = rest.split(':');
                let x: f32 = parts.next()?.parse().ok()?;
                let y: f32 = parts.next()?.parse().ok()?;
                return Some(Step::Pointer(x, y, click));
            }
            match k {
                "up" => Some(Step::Key(app::Key::Up, 3)),
                "down" => Some(Step::Key(app::Key::Down, 3)),
                "left" => Some(Step::Key(app::Key::Left, 3)),
                "right" => Some(Step::Key(app::Key::Right, 3)),
                "ok" => Some(Step::Key(app::Key::Ok, 3)),
                "okdown" => Some(Step::Key(app::Key::Ok, 1)),
                "okup" => Some(Step::Key(app::Key::Ok, 2)),
                "back" => Some(Step::Key(app::Key::Back, 3)),
                "play" => Some(Step::Key(app::Key::Play, 3)),
                "pause" => Some(Step::Key(app::Key::Pause, 3)),
                "playpause" => Some(Step::Key(app::Key::PlayPause, 3)),
                "ff" => Some(Step::Key(app::Key::FastForward, 3)),
                "rew" => Some(Step::Key(app::Key::Rewind, 3)),
                "chup" => Some(Step::Key(app::Key::ChannelUp, 3)),
                "chdown" => Some(Step::Key(app::Key::ChannelDown, 3)),
                "wait" => Some(Step::Wait),
                _ => None,
            }
        })
        .collect();
    #[cfg(feature = "test-hooks")]
    let mut next_key = Instant::now() + Duration::from_secs(8);
    // {"shot":"name.png","shot_after_s":12}: dump the UI framebuffer to data/<name> once (test builds only).
    #[cfg(feature = "test-hooks")]
    let mut shot: Option<(String, Duration)> = params["shot"].as_str().filter(|s| !s.is_empty()).map(|s| {
        let base = std::path::Path::new(s).file_name().unwrap_or_default().to_string_lossy().into_owned();
        (base, Duration::from_secs_f64(params["shot_after_s"].as_f64().filter(|v| v.is_finite() && *v >= 0.0).unwrap_or(12.0)))
    });
    let ui_started_at = Instant::now();
    let mut last = Instant::now();
    let mut last_status = Instant::now();
    let mut last_replay_issue = None;
    // Startup ident (ui/trace.rs): traced once at launch, held until the app is ready, then faded.
    let mut splash_fade: Option<Instant> = None;
    let (mut fps_n, mut fps_t, mut fps) = (0u32, Instant::now(), 0.0f32);
    // The Magic Remote's cursor hides on the player after a while without pointer input (or on a D-pad key), as
    // Stremio Origin hides it (issue #2). While hidden, webOS sends the app no motion, so it comes back on a click,
    // the wheel or a key (which bring a motion event), not on a shake.
    const CURSOR_HIDE_AFTER: Duration = Duration::from_secs(3);
    let mut cursor_visible = true;
    let mut last_pointer_at: Option<Instant> = None;
    let mut motion = ot_core::pointer::PointerMotion::default();
    let mut visibility = Visibility::default();
    let mut last_swap = Instant::now();
    let mut idle_skips = 0u64;
    let mut settled_revision = None;
    while !app.quit {
        let mut invalidate = false;
        let mut ev = SdlEvent([0; 56]);
        while unsafe { SDL_PollEvent(&mut ev) } != 0 {
            invalidate = true;
            if let Some(active) = visibility.update(&ev) {
                if active {
                    plane::invalidate();
                    player.return_to_foreground();
                    last = Instant::now();
                } else {
                    app.enter_background(&mut player);
                    last_pointer_at = None;
                    motion = Default::default();
                    if !cursor_visible {
                        unsafe { SDL_ShowCursor(SDL_ENABLE) };
                        cursor_visible = true;
                    }
                }
            }
            match ev.kind() {
                SDL_QUIT => app.quit = true,
                _ if !visibility.active() => {}
                SDL_KEYDOWN => {
                    if ev.u32_at(20) == 505 {
                        app.quit = true; // EXIT
                    } else if let Some(k) = key_of(&ev) {
                        if app.can_hide_cursor() && cursor_visible && last_pointer_at.is_some() {
                            unsafe { SDL_ShowCursor(SDL_DISABLE) };
                            cursor_visible = false;
                        }
                        app.key_down(k, &mut player, &catalog);
                    } else if app.channel_switcher_on() {
                        log(&format!("key: unhandled sc={} sym={:#x}", ev.u32_at(20), ev.u32_at(24)));
                    }
                }
                SDL_KEYUP => {
                    if let Some(k) = key_of(&ev) {
                        app.key_up(k, &mut player, &catalog);
                    }
                }
                // The Magic Remote's pointer (in the window's pixels: scaled to the 1920x1080 layout).
                SDL_MOUSEMOTION | SDL_MOUSEBUTTONDOWN => {
                    let (mut ww, mut wh) = (0, 0);
                    unsafe { SDL_GetWindowSize(win, &mut ww, &mut wh) };
                    let (sx, sy) = (1920.0 / ww.max(1) as f32, 1080.0 / wh.max(1) as f32);
                    let click = ev.kind() == SDL_MOUSEBUTTONDOWN;
                    if click && ev.0[16] != 1 {
                        continue; // the left button only
                    }
                    let (x, y) = (ev.i32_at(20) as f32 * sx, ev.i32_at(24) as f32 * sy);
                    if !motion.accept(x, y, click) {
                        continue;
                    }
                    last_pointer_at = Some(Instant::now());
                    let wake_only = click && !cursor_visible && app.can_hide_cursor();
                    if !cursor_visible {
                        unsafe { SDL_ShowCursor(SDL_ENABLE) };
                        cursor_visible = true;
                    }
                    if wake_only {
                        app.show_overlay();
                    } else {
                        app.pointer(x, y, click, &mut player, &catalog);
                    }
                }
                SDL_MOUSEWHEEL => {
                    let dy = ev.i32_at(20);
                    if dy != 0 {
                        last_pointer_at = Some(Instant::now());
                        if !cursor_visible {
                            unsafe { SDL_ShowCursor(SDL_ENABLE) };
                            cursor_visible = true;
                        }
                        app.wheel(dy < 0, &mut player, &catalog);
                    }
                }
                SDL_TEXTINPUT => app.text(&ev.text()),
                _ => {}
            }
        }
        if !visibility.active() {
            // Late load replies still own native pipelines until we unload them.
            player.tick();
            app.drain_background_chat();
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        #[cfg(feature = "test-hooks")]
        if !script.is_empty() && Instant::now() >= next_key {
            next_key = Instant::now() + Duration::from_millis(params["key_ms"].as_u64().unwrap_or(2500));
            match script.pop_front() {
                Some(Step::Key(k, how)) => {
                    log(&format!("script key {k:?} ({})", ["", "down", "up", "tap"][how as usize]));
                    if how & 1 != 0 {
                        app.key_down(k, &mut player, &catalog);
                    }
                    if how & 2 != 0 {
                        app.key_up(k, &mut player, &catalog);
                    }
                    log(&format!("  -> {}", app.focus_state()));
                }
                Some(Step::Pointer(x, y, click)) => {
                    log(&format!("script pointer {x:.0},{y:.0} click {click}"));
                    app.pointer(x, y, click, &mut player, &catalog);
                    log(&format!("  -> {}", app.focus_state()));
                }
                Some(Step::Wait) | None => {}
            }
        }
        while let Ok(m) = catalog.rx.try_recv() {
            invalidate = true;
            app.on_msg(m);
        }
        player.tick();
        let dt = last.elapsed().as_secs_f32().min(0.1);
        last = Instant::now();
        app.tick(&mut player, &catalog, dt);
        if !app.can_hide_cursor() && !cursor_visible {
            unsafe { SDL_ShowCursor(SDL_ENABLE) };
            cursor_visible = true;
        } else if app.can_hide_cursor() && cursor_visible && last_pointer_at.is_some_and(|t| t.elapsed() >= CURSOR_HIDE_AFTER) {
            unsafe { SDL_ShowCursor(SDL_DISABLE) };
            cursor_visible = false;
        }
        images.set_viewing(app.can_hide_cursor() && player.phase == player::Phase::Playing);
        images.pump(3);

        let splash_el = ui_started_at.elapsed();
        let splash_done = splash_fade.is_some_and(|t| t.elapsed() >= Duration::from_millis(450));
        // A skipped swap leaves the compositor's UI surface in place, with
        // live video underneath. Drain input, chat and media on every tick.
        let settled = if splash_done && !cfg!(feature = "test-hooks") { app.idle_video(&player) } else { None };
        let current = settled.map(|layer| (layer, images.revision));
        if current.is_some_and(|key| reuse_video_layer(invalidate, settled_revision, key, last_swap.elapsed())
            && app.unchanged_video_layer(key.0, gfx.draw_calls)) {
            let delay = idle_delay(last_swap.elapsed(), images.animation_delay(Instant::now()));
            if !delay.is_zero() {
                idle_skips += 1;
                std::thread::sleep(delay);
                continue;
            }
        }
        settled_revision = current;
        images.begin_frame();
        if splash_done {
            gfx.begin(app.clear());
            app.draw(&mut gfx, &mut text, &mut images, &player);
        } else {
            let direct_playback = app.startup_playback();
            if splash_fade.is_none() && splash_ready(splash_el, direct_playback || app.ready_for_splash_fade(), direct_playback || app.reduced_motion()) {
                splash_fade = Some(Instant::now());
            }
            let sa = match splash_fade {
                None => 1.0,
                Some(t) => (1.0 - t.elapsed().as_millis() as f32 / 450.0).max(0.0),
            };
            gfx.begin(0xff00_0000);
            app.draw_splash(&mut gfx, splash_el, sa);
        }
        gfx.end();
        #[cfg(feature = "test-hooks")]
        if let Some((name, after)) = &shot {
            if ui_started_at.elapsed() >= *after && script.is_empty() {
                let p = app_dir().join("data").join(name);
                let ok = gfx.grab_png(&p.to_string_lossy(), surf_w, surf_h);
                log(&format!("shot {} -> {} ({})", name, p.display(), ok));
                shot = None;
            }
        }
        text.end_frame();
        unsafe { SDL_GL_SwapWindow(win) };
        last_swap = Instant::now();

        fps_n += 1;
        if fps_t.elapsed() >= Duration::from_secs(1) {
            fps = fps_n as f32 / fps_t.elapsed().as_secs_f32();
            fps_n = 0;
            fps_t = Instant::now();
        }
        if last_status.elapsed() >= Duration::from_secs(1) {
            last_status = Instant::now();
            let playback = player.proxy.playback_state();
            if playback.replay_issue != last_replay_issue {
                if let Some(issue) = playback.replay_issue {
                    log(&format!("break: delayed replay unavailable ({issue})"));
                }
                last_replay_issue = playback.replay_issue;
            }
            let (image_slots, image_bytes) = images.cache_stats();
            let (queued_images, reserved_rgba_bytes) = images.pending_stats();
            let (text_masks, text_bytes) = text.cache_stats();
            let (rss, anon, file) = resident_kib(&std::fs::read_to_string("/proc/self/status").unwrap_or_default());
            let memory = serde_json::json!({
                "rss_anon_kb": anon, "rss_file_kb": file,
                "image_slots": image_slots, "image_bytes": image_bytes,
                "queued_images": queued_images, "reserved_rgba_bytes": reserved_rgba_bytes,
                "text_masks": text_masks, "text_bytes": text_bytes,
            });
            let st = serde_json::json!({
                "version": env!("CARGO_PKG_VERSION"),
                "debug": cfg!(feature = "debug-log"),
                "t_s": started_at.elapsed().as_secs(), "screen": app.screen_name(), "phase": format!("{:?}", player.phase),
                "channel": player.login, "video": player.video, "first_frame_ms": player.first_frame_ms,
                "buffering": player.buffering, "in_break": playback.in_break, "ui_fps": fps, "draw_calls": gfx.draw_calls,
                "idle_swaps_skipped": idle_skips,
                "ads_fallback": false, "break_picture": player.break_picture(), "proxy_picture": playback.break_picture,
                "break_vod": playback.replay, "break_vod_issue": playback.replay_issue, "replaying": player.replaying(),
                "break_wait_s": player.break_wait_s(),
                "break_advancing": playback.break_advancing, "playlist_seq": playback.progress.1,
                "proxy_generation": playback.progress.0, "network_down": playback.network_down,
                "high_codec": playback.high, "test_hooks": cfg!(feature = "test-hooks"),
                "surf_w": surf_w, "surf_h": surf_h, "scale": scale,
                "rss_kb": rss, "memory": memory,
                "pos": player.position, "dur": player.duration, "paused": player.paused,
                "reloads": player.reloads, "seen_time": player.seen_time, "media_id": player.media_id_present(),
                "last_event_age_s": player.last_event_at.map(|t| t.elapsed().as_secs()),
                "last_pos_age_s": player.last_pos_at.map(|t| t.elapsed().as_secs()),
            });
            let st_s = st.to_string();
            #[cfg(feature = "debug-log")]
            {
                *LAST_STATUS.lock().unwrap_or_else(|e| e.into_inner()) = st_s.clone();
            }
            let _ = std::fs::write(format!("{DIR}/status.json"), st_s);
        }
    }
    log("quit");
    player.stop();
    std::thread::sleep(Duration::from_millis(300));
    unsafe { SDL_Quit() };
    Ok(())
}

// Only coalesce redraws caused by emotes. Input, new chat, changed video
// layers and completed images bypass this wait. Animations use absolute
// timestamps so multiple independent clocks cannot force a swap per emote.
fn idle_delay(elapsed: Duration, animation: Option<Duration>) -> Duration {
    let until_refresh = Duration::from_millis(200).saturating_sub(elapsed);
    let until_frame = Duration::from_millis(33).saturating_sub(elapsed);
    let delay = animation.map_or(Duration::from_millis(32), |d| d.max(until_frame));
    delay.min(Duration::from_millis(32)).min(until_refresh)
}

#[test]
fn settled_emotes_share_a_frame_and_maintenance_remains_bounded() {
    let ms = Duration::from_millis;
    assert_eq!(idle_delay(ms(0), None), ms(32));
    assert_eq!(idle_delay(ms(16), Some(ms(0))), ms(17));
    assert_eq!(idle_delay(ms(34), Some(ms(0))), ms(0));
    assert_eq!(idle_delay(ms(40), Some(ms(7))), ms(7));
    assert_eq!(idle_delay(ms(196), None), ms(4));
    assert_eq!(idle_delay(ms(200), Some(ms(90))), ms(0));
}

fn reuse_video_layer(invalidate: bool, settled: Option<(app::VideoLayer, u64)>, revision: (app::VideoLayer, u64), elapsed: Duration) -> bool {
    !invalidate && settled == Some(revision) && elapsed < Duration::from_millis(200)
}

#[test]
fn reuse_only_a_recent_settled_surface_until_input_or_an_image_change() {
    use app::VideoLayer::{Playing, Waiting};
    use ot_core::server::BreakPicture;
    let tick = Duration::from_millis(16);
    let live = Playing(BreakPicture::Off);
    let waiting = Waiting { elapsed_s: 3, has_frame: false };
    for layer in [live, waiting, Playing(BreakPicture::Replay), Playing(BreakPicture::Small), Playing(BreakPicture::Backup)] {
        let old = Some((layer, 2));
        assert!(reuse_video_layer(false, old, (layer, 2), tick));
        assert!(!reuse_video_layer(false, None, (layer, 2), tick));
        assert!(!reuse_video_layer(true, old, (layer, 2), tick));
        assert!(!reuse_video_layer(false, old, (layer, 3), tick));
        assert!(!reuse_video_layer(false, old, (layer, 2), Duration::from_millis(200)));
        if layer != waiting {
            assert!(!reuse_video_layer(false, old, (waiting, 2), tick));
            assert!(!reuse_video_layer(false, Some((waiting, 2)), (layer, 2), tick));
        }
    }
    for changed in [Waiting { elapsed_s: 4, has_frame: false }, Waiting { elapsed_s: 3, has_frame: true }] {
        assert!(!reuse_video_layer(false, Some((waiting, 2)), (changed, 2), tick));
    }
}

/// webOS 5+: the exported window the media pipeline renders into, covering the whole screen.
/// (surf_w, surf_h) is the GL surface in pixels; `scale` (surf_w / 1920) maps plane rects drawn in
/// the 1920x1080 layout onto it (plane.rs).
fn exported_window(surf_w: i32, surf_h: i32, scale: f32) -> Option<String> {
    type Create = unsafe extern "C" fn(i32) -> *const c_char;
    type Set = unsafe extern "C" fn(*const c_char, *mut SdlRect, *mut SdlRect) -> u32;
    unsafe {
        let me = dlopen(std::ptr::null(), RTLD_NOW);
        let create: Create = sym(me, "SDL_webOSCreateExportedWindow")?;
        let set: Option<Set> = sym(me, "SDL_webOSSetExportedWindow");
        let id = create(0);
        if id.is_null() {
            return None;
        }
        let id_s = std::ffi::CStr::from_ptr(id).to_string_lossy().into_owned();
        if let Some(set) = set {
            let mut src = SdlRect { x: 0, y: 0, w: 1920, h: 1080 };
            let mut dst = SdlRect { x: 0, y: 0, w: surf_w, h: surf_h };
            set(id, &mut src, &mut dst);
        }
        if let Some(set) = set {
            plane::init(&id_s, set, scale);
        }
        Some(id_s).filter(|s| !s.is_empty())
    }
}

// Constructing the full App and driving Player replies brings these imports into the
// Windows test binary through Drop and screensaver dispatch. There is no TV bus or GL
// context in these tests. Treat any attempt to actually use one as a test failure.
#[cfg(all(test, windows))]
mod host_imports {
    use std::ffi::{c_char, c_int, c_uint, c_void};

    #[export_name = "glDeleteFramebuffers"]
    extern "C" fn delete_framebuffers(_: c_int, _: *const c_uint) {
        unreachable!("host tests must not own a GL framebuffer")
    }

    #[export_name = "dlopen"]
    extern "C" fn open_library(_: *const c_char, _: c_int) -> *mut c_void {
        unreachable!("host tests must not load a TV library")
    }

    #[export_name = "dlsym"]
    extern "C" fn load_symbol(_: *mut c_void, _: *const c_char) -> *mut c_void {
        unreachable!("host tests must not resolve a TV symbol")
    }
}

#[cfg(test)]
mod tests {
    use super::{pick_surface, splash_ready, Duration};

    #[test]
    fn c3_channel_buttons_and_legacy_page_keys_keep_their_direction() {
        use super::{app::Key, key_of, SdlEvent};
        let key = |sc: u32, sym: u32| {
            let mut ev = SdlEvent([0; 56]);
            ev.0[20..24].copy_from_slice(&sc.to_ne_bytes());
            ev.0[24..28].copy_from_slice(&sym.to_ne_bytes());
            key_of(&ev)
        };
        for (up, down) in [(480, 481), (75, 78), (427, 428)] {
            assert_eq!(key(up, 0), Some(Key::ChannelUp));
            assert_eq!(key(down, 0), Some(Key::ChannelDown));
        }
        assert_eq!(key(0, 427), Some(Key::ChannelUp));
        assert_eq!(key(0, 0x4000_004E), Some(Key::ChannelDown));
        assert_eq!(key(482, 0), Some(Key::Back));
    }

    /// The surface asked for: native up to 3840x2160, 1080p below that, never a zero size.
    #[test]
    fn pick_surface_caps_at_4k_and_falls_back_to_1080p() {
        assert_eq!(pick_surface(3840, 2160), (3840, 2160));
        assert_eq!(pick_surface(7680, 4320), (3840, 2160));
        assert_eq!(pick_surface(1920, 1080), (1920, 1080));
        assert_eq!(pick_surface(2560, 1440), (1920, 1080));
        assert_eq!(pick_surface(1280, 720), (1280, 720));
        assert_eq!(pick_surface(0, 0), (1920, 1080));
    }

    #[test]
    fn animation_floor_can_be_skipped_but_an_unready_browse_still_waits() {
        assert!(!splash_ready(Duration::from_millis(1399), true, false));
        assert!(splash_ready(Duration::from_millis(1400), true, false));
        assert!(splash_ready(Duration::ZERO, true, true));
        assert!(!splash_ready(Duration::from_secs(7), false, true));
        assert!(splash_ready(Duration::from_secs(8), false, false));
    }
}

fn resident_kib(status: &str) -> (u64, Option<u64>, Option<u64>) {
    let value = |field: &str| status.lines().find_map(|l| l.strip_prefix(field)?.split_whitespace().next()?.parse().ok());
    (value("VmRSS:").unwrap_or(0), value("RssAnon:"), value("RssFile:"))
}

#[test]
fn missing_kernel_rss_breakdown_is_distinct_from_zero() {
    assert_eq!(resident_kib("VmRSS:\t1234 kB\n"), (1234, None, None));
    assert_eq!(resident_kib("RssAnon: 40 kB\nRssFile: 0 kB\nVmRSS: 41 kB"), (41, Some(40), Some(0)));
}
