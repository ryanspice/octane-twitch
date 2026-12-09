//! The local playlist server: a [`LiveSession`] refreshed every ~2 s on its own thread and served on
//! http://127.0.0.1:<port>/ (master.m3u8, live.m3u8, status). The TV's media pipeline reads it; the
//! segments themselves come straight from Twitch's CDN. `Proxy::switch` changes channel in place.

use crate::live::LiveSession;
use crate::twitch::Twitch;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAX_CLIENTS: usize = 64;
const MAX_LINE_BYTES: usize = 8192;
const MAX_HEADERS: usize = 64;

struct ClientGuard(Arc<AtomicUsize>);

impl Drop for ClientGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

fn random_token_hex() -> String {
    let mut buf = [0u8; 16];
    // Best-effort entropy mix; the token only needs to stop casual local readers.
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let mut x = (nanos ^ ((std::process::id() as u128) << 64) ^ 0x9e37_79b9_7f4a_7c15u128) as u64;
    for b in buf.iter_mut() {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *b = (x >> 32) as u8;
    }
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

pub type Log = Arc<dyn Fn(&str) + Send + Sync>;
pub type DebugFn = Arc<dyn Fn() -> String + Send + Sync>;

pub struct State {
    pub session: Option<LiveSession>,
    pub playlist: String,
    pub playlist_seq: u64,
    pub last_publish: Option<Instant>,
    pub last_status: Option<serde_json::Value>,
    pub requests: u64,
    pub started: Instant,
    /// Channel to switch to (taken by the refresher).
    want: Option<String>,
    /// Bumped on every switch: the player must load the stream again.
    pub generation: u64,
    pub fake_break: Option<(Duration, Duration)>,
    /// Test hooks (issue 1): main's playlist stuck (from, len) and one failed fetch (at), after each session starts;
    /// repeats appended as 0.1.0 did.
    pub fake_stuck: Option<(Duration, Duration)>,
    pub fake_error: Option<Duration>,
    pub allow_repeats: bool,
    pub error: Option<String>,
    /// Whether the published timeline is in a break (kept here: the session is lent to the refresher).
    pub in_break: bool,
    /// Published ads-fallback flag (same lifetime rationale as in_break).
    pub ads_fallback: bool,
    /// The session's codec family flipped on re-resolve (app must restart).
    pub codec_flipped: bool,
    /// The channel is not live (usher: "Can not find channel", or no token): the app moves on.
    pub offline: bool,
    pub breaks: u64,
    /// Bumped by stop/switch: a session lent to the refresher before it is not published again.
    epoch: u64,
    /// The tallest quality the next session picks (bolli quality.ts: Auto is the best up to 1080p).
    pub max_height: u32,
    /// The playing session's qualities (name, height) and the one playing.
    pub qualities: Vec<(String, u32)>,
    pub quality: String,
    /// The playing variant as the master declares it ("": the 1080p60 H.264 envelope).
    pub inf: String,
    /// The playing variant is the account's 1440p (HEVC): a break's backup (H.264) cannot follow it in place.
    pub high: bool,
    /// The signed-in account's token, used only for a subscribers-only stream (live.rs resolve).
    auth: Option<String>,
    /// A past broadcast's media playlist served at /vod.m3u8 with an end added (live rewind: the broadcast's
    /// recording, which has none while it records), and whether the last one served still recorded.
    vod: String,
    /// Cached transform of `vod` (body + recording flag), fetched at most
    /// once per VOD_CACHE_TTL so repeated TV polls don't re-download.
    vod_cache: Option<(Instant, String, bool)>,
    /// Per-boot token required on /status and /debug/* (the TV player
    /// cannot send headers, so it stays on the URL-token playlist paths).
    pub api_token: String,
    pub vod_recording: bool,
    debug_log: Option<DebugFn>,
    debug_status: Option<DebugFn>,
    /// Pre-break backup pool carried across same-login restarts (way, URL,
    /// cursor): a session resolved before a break may stay clean while a
    /// token resolved during one is stitched.
    backup_pool: Vec<(crate::config::Way, Option<String>, crate::live::Cursor)>,
    /// Login the backup pool belongs to.
    pool_login: String,
}

#[derive(Clone)]
pub struct Proxy {
    pub state: Arc<Mutex<State>>,
    /// Wakes the refresher's inter-refresh wait (paired with `state`).
    pub wake: Arc<std::sync::Condvar>,
    pub port: u16,
}

impl State {
    fn new(max_height: u32) -> Self {
        Self {
            session: None,
            playlist: String::new(),
            playlist_seq: 0,
            last_publish: None,
            last_status: None,
            requests: 0,
            started: Instant::now(),
            want: None,
            generation: 0,
            fake_break: None,
            fake_stuck: None,
            fake_error: None,
            allow_repeats: false,
            error: None,
            in_break: false,
            ads_fallback: false,
            codec_flipped: false,
            offline: false,
            breaks: 0,
            epoch: 0,
            max_height,
            qualities: Vec::new(),
            quality: String::new(),
            inf: String::new(),
            high: false,
            auth: None,
            vod: String::new(),
            vod_cache: None,
            api_token: random_token_hex(),
            vod_recording: false,
            debug_log: None,
            debug_status: None,
            backup_pool: Vec::new(),
            pool_login: String::new(),
        }
    }

    /// Discard all published state for the old live channel, even if the next lookup fails.
    fn reset_live(&mut self, want: Option<String>) {
        self.epoch += 1;
        self.want = want;
        self.session = None;
        self.playlist.clear();
        self.playlist_seq = 0;
        self.last_publish = None;
        self.last_status = None;
        self.offline = false;
        self.error = None;
        self.in_break = false;
        self.ads_fallback = false;
        self.codec_flipped = false;
        self.breaks = 0;
        self.qualities.clear();
        self.quality.clear();
        self.inf.clear();
        self.high = false;
    }
}

impl Proxy {
    /// Binds 127.0.0.1:`port` and starts the refresher and the server threads.
    pub fn start(tw: Twitch, port: u16, max_height: u32, log: Log) -> anyhow::Result<Proxy> {
        let listener = TcpListener::bind(("127.0.0.1", port))?;
        let port = listener.local_addr()?.port();
        let state = Arc::new(Mutex::new(State::new(max_height)));
        let wake = Arc::new(std::sync::Condvar::new());
        let agent = crate::http::agent(&tw.cfg.user_agent);
        let st = state.clone();
        let wk = wake.clone();
        let lg = log.clone();
        std::thread::Builder::new().name("ot-refresh".into()).spawn(move || refresher(tw, st, wk, lg))?;
        let st = state.clone();
        let active = Arc::new(AtomicUsize::new(0));
        std::thread::Builder::new().name("ot-http".into()).spawn(move || {
            for conn in listener.incoming() {
                let Ok(mut stream) = conn else { continue };
                if active.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| (n < MAX_CLIENTS).then_some(n + 1)).is_err() {
                    let _ = stream.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    continue;
                }
                let guard = ClientGuard(active.clone());
                let st = st.clone();
                let lg = log.clone();
                let agent = agent.clone();
                let _ = std::thread::Builder::new().name("ot-client".into()).spawn(move || {
                    let _guard = guard;
                    if let Err(e) = serve(stream, &st, port, &agent) {
                        lg(&format!("http client: {e}"));
                    }
                });
            }
        })?;
        Ok(Proxy { state, wake, port })
    }

    /// Play `login` from now on (the refresher builds the new session; `generation` moves on once it has
    /// segments). Returns the generation before this switch.
    pub fn switch(&self, login: &str) -> u64 {
        let mut g = self.state.lock().unwrap();
        g.reset_live(Some(login.to_string()));
        let generation = g.generation;
        drop(g);
        self.wake.notify_all();
        generation
    }

    /// The account (None: signed out): a subscribers-only stream is asked again with it.
    pub fn set_auth(&self, token: Option<String>) {
        self.state.lock().unwrap().auth = token;
    }

    /// Stop serving the current live channel when leaving the player.
    pub fn stop(&self) {
        self.state.lock().unwrap().reset_live(None);
        self.wake.notify_all();
    }

    /// The tallest quality from the next switch on (the player switches again to apply it).
    pub fn set_max_height(&self, h: u32) {
        self.state.lock().unwrap().max_height = h;
    }

    pub fn max_height(&self) -> u32 {
        self.state.lock().unwrap().max_height
    }

    /// The playing stream's qualities (name, height), best first, and the one playing.
    pub fn qualities(&self) -> (Vec<(String, u32)>, String) {
        let g = self.state.lock().unwrap();
        (g.qualities.clone(), g.quality.clone())
    }

    /// Breaks seen in this session (the player's "ad break skipped" notice counts them).
    pub fn breaks(&self) -> u64 {
        self.state.lock().unwrap().breaks
    }

    pub fn master_url(&self) -> String {
        format!("http://127.0.0.1:{}/master.m3u8", self.port)
    }

    pub fn generation(&self) -> u64 {
        self.state.lock().unwrap().generation
    }

    pub fn offline(&self) -> bool {
        self.state.lock().unwrap().offline
    }

    /// Why the last switch found no session ('{login}: {error}'), until the next switch.
    pub fn error(&self) -> Option<String> {
        self.state.lock().unwrap().error.clone()
    }

    pub fn in_break(&self) -> bool {
        self.state.lock().unwrap().in_break
    }

    pub fn playlist_seq(&self) -> u64 {
        self.state.lock().unwrap().playlist_seq
    }

    /// (generation, playlist_seq) progress token for the watchdog: seq
    /// resets per session, generation does not.
    pub fn progress(&self) -> (u64, u64) {
        let g = self.state.lock().unwrap();
        (g.generation, g.playlist_seq)
    }

    /// A re-resolve flipped the codec family: the app must restart the
    /// pipeline (same path as a break) instead of splicing codecs.
    pub fn codec_flipped(&self) -> bool {
        self.state.lock().unwrap().codec_flipped
    }

    /// The session is playing main's ads through a starved break (known
    /// degraded state: the watchdog must not reload-cut it). Reads the
    /// published flag on State, which survives the refresher's session
    /// take (during a refresh `session` is None and this still answers).
    pub fn ads_fallback(&self) -> bool {
        let g = self.state.lock().unwrap();
        g.in_break && g.ads_fallback
    }

    pub fn set_debug(&self, log: DebugFn, status: DebugFn) {
        let mut g = self.state.lock().unwrap();
        g.debug_log = Some(log);
        g.debug_status = Some(status);
    }
}

fn status_json(g: &State, s: &LiveSession, refreshing: bool) -> serde_json::Value {
    let x = s.timeline.stats;
    serde_json::json!({
        "login": s.login, "uptime_s": g.started.elapsed().as_secs(), "requests": g.requests,
        "generation": g.generation, "in_break": s.timeline.in_break(), "sketch": s.timeline.sketch(),
        "main": x.main, "backup": x.backup, "ads_dropped": x.ads_dropped, "starved": x.starved,
        "breaks": x.breaks, "repeats": x.repeats, "main_quality": s.main.quality, "main_resets": s.main.resets(),
        "backup_quality": s.backup_quality(), "backup_way": s.backup_way(),
        "backup_cycles": s.backup_cycles, "ads_fallback": s.timeline.ads_fallback,
        "ads_played": x.ads_played, "ads_replayed": x.ads_replayed, "starved_refreshes": s.starved_refreshes(),
        "warm_supply": s.warm_supply_len(),
        "backup_sessions": s.backup_report().into_iter().map(|(way, polled, warm, pre, ads, clean, err)| serde_json::json!({
            "way": way, "polled": polled, "warm": warm, "pre_break": pre,
            "last_ads": ads, "last_clean": clean, "error": err,
        })).collect::<Vec<_>>(),
        "last_clean_pdt": s.timeline.last_clean_pdt, "first_ad_pdt": s.timeline.first_ad_pdt,
        "transition_gap_ms": s.timeline.transition_gap_ms, "ads_skipped": s.timeline.ads_skipped,
        "playlist_seq": g.playlist_seq,
        "last_publish_age_s": g.last_publish.map(|t| t.elapsed().as_secs()),
        "refreshing": refreshing,
        "last_error": s.last_error, "error": g.error, "qualities": g.qualities.len(), "max_height": g.max_height,
    })
}

fn is_offline(e: &anyhow::Error) -> bool {
    let m = format!("{e:#}");
    m.contains("Can not find channel") || m.contains("offline or no token")
}

fn refresher(mut tw: Twitch, st: Arc<Mutex<State>>, wake: Arc<std::sync::Condvar>, log: Log) {
    loop {
        let init = {
            let mut g = st.lock().unwrap();
            tw.auth = g.auth.clone();
            g.want.take().map(|login| (login, g.epoch, g.max_height, g.fake_break, g.fake_stuck, g.fake_error, g.allow_repeats))
        };
        if let Some((login, want_epoch, max_height, fake_break, fake_stuck, fake_error, allow_repeats)) = init {
            let mut s = LiveSession::new(&tw, &login, max_height);
            // Same-login restart (1440p break down/up-switch): restore the
            // pre-break backup pool instead of resolving fresh mid-break.
            // Clone (do not take): the pool must survive multiple restarts
            // (down-switch then up-switch then down again) — taking it left
            // every later restart pool-less.
            {
                let g = st.lock().unwrap();
                if g.pool_login == login.to_lowercase() && !g.backup_pool.is_empty() {
                    let pool = g.backup_pool.clone();
                    s.restore_backup_pool(pool);
                }
            }
            if let Some((from, len)) = fake_break {
                let t = Instant::now() + from;
                s.fake_break = Some((t, t + len));
            }
            let now = Instant::now();
            s.main.fake_stuck = fake_stuck.map(|(from, len)| (now + from, now + from + len));
            s.main.fake_error = fake_error.map(|at| now + at);
            s.timeline.allow_repeats = allow_repeats;
            // Bounded retry of the FIRST refresh: a transient GQL/usher
            // reset (connection reset by peer) must not end playback —
            // retry the same session up to 3 times with backoff before
            // declaring failure. True offline strings fail fast below.
            let init_result = {
                let mut attempt = 0u32;
                loop {
                    match s.refresh(&tw) {
                        Ok(()) => break Ok(()),
                        Err(e) => {
                            attempt += 1;
                            if attempt >= 3 || is_offline(&e) {
                                break Err(e);
                            }
                            log(&format!("session {login}: init refresh attempt {attempt} failed ({e:#}); retrying"));
                            std::thread::sleep(Duration::from_millis(400 * attempt as u64));
                        }
                    }
                }
            };
            match init_result {
                Ok(()) => {
                    log(&format!("session {login}: main {} {}, backup {}, [{}]", s.main.way.player_type, s.main.quality, s.backup_quality(), s.timeline.sketch()));
                    let mut g = st.lock().unwrap();
                    if g.epoch == want_epoch && g.want.is_none() {
                        if !s.timeline.segments().is_empty() {
                            g.playlist = s.timeline.render();
                            g.playlist_seq = s.timeline.stats.main + s.timeline.stats.backup;
                            g.last_publish = Some(Instant::now());
                            g.generation += 1;
                        }
                        g.in_break = s.timeline.in_break();
                        g.ads_fallback = s.timeline.ads_fallback;
                        g.codec_flipped = s.main.codec_flipped;
                        g.breaks = s.timeline.stats.breaks;
                        g.qualities = s.main.variants.clone();
                        g.quality = s.main.quality.clone();
                        g.inf = s.main.inf.clone();
                        g.high = s.main.playing_high;
                        g.last_status = Some(status_json(&g, &s, false));
                        g.session = Some(s);
                        g.error = None;
                    }
                }
                Err(e) => {
                    log(&format!("session {login} failed: {e:#}"));
                    let mut g = st.lock().unwrap();
                    if g.epoch == want_epoch && g.want.is_none() {
                        g.offline = is_offline(&e);
                        g.error = Some(format!("{login}: {e:#}"));
                    }
                }
            }
        }
        // Inter-refresh wait: 1.9s steady-state, 1.0s in a break (Neon #10:
        // halves break detection/splice latency). Wakes instantly on switch.
        let wait_ms = if st.lock().unwrap().in_break { 1000 } else { 1900 };
        {
            let g = st.lock().unwrap();
            let _ = wake.wait_timeout(g, Duration::from_millis(wait_ms));
        }
        if st.lock().unwrap().want.is_some() {
            continue;
        }
        // Keep the backup pool fresh for a possible restart: snapshot
        // resolved URLs/cursors while the session is published. NEVER
        // overwrite a pooled session with one born after a same-login
        // restart (its URLs are mid-break resolves, worthless as
        // pre-break sessions): the pre-break pool survives until a
        // different login (or a fresh non-break session) replaces it.
        {
            let mut g = st.lock().unwrap();
            let cur_login = g.session.as_ref().map(|s| s.login.clone());
            let keep_existing = match &cur_login {
                Some(l) => g.pool_login == *l && !g.backup_pool.is_empty(),
                None => false,
            };
            // Only a non-break snapshot is a pre-break pool. A session born
            // into a break resolves stitched tokens; storing them as
            // "pre-break" would hand those stitched sessions the whole-break
            // policy on restore (restore_backup_pool trusts the snapshot).
            if let (Some(login), false, false) = (cur_login, keep_existing, g.in_break) {
                let pool = g.session.as_mut().map(|s| s.take_backup_pool());
                if let Some(pool) = pool {
                    g.pool_login = login;
                    g.backup_pool = pool;
                }
            }
        }
        // Refresh outside the lock (network), then publish.
        let (mut taken, lent_at) = {
            let mut g = st.lock().unwrap();
            (g.session.take(), g.epoch)
        };
        if let Some(s) = taken.as_mut() {
            let before = s.timeline.stats;
            let r = s.refresh(&tw);
            let after = s.timeline.stats;
            match r {
                Err(e) => {
                    log(&format!("refresh failed: {e:#}"));
                    if is_offline(&e) {
                        let mut g = st.lock().unwrap();
                        if g.epoch == lent_at && g.want.is_none() {
                            g.offline = true;
                        }
                    }
                }
                Ok(()) if after.main != before.main || after.backup != before.backup || after.ads_dropped != before.ads_dropped || after.repeats != before.repeats => {
                    log(&format!(
                        "[{}]{} main={} backup={} ads={} starved={} breaks={} repeats={}",
                        s.timeline.sketch(),
                        if s.timeline.in_break() { " BREAK" } else { "" },
                        after.main,
                        after.backup,
                        after.ads_dropped,
                        after.starved,
                        after.breaks,
                        after.repeats
                    ));
                    // A starved break is playing ads: say what every polled
                    // backup way last brought (throttled to the 1st, 11th, ...
                    // starved refresh) so an "ads got through" report can be
                    // diagnosed from app.log alone, without the tokened /status.
                    let starved = s.starved_refreshes();
                    if s.timeline.in_break() && starved >= 1 && starved % 10 == 1 {
                        let ways: Vec<String> = s
                            .backup_report()
                            .iter()
                            .map(|(way, _, warm, pre, ads, clean, err)| {
                                format!("{way}[warm={warm} pre={pre} ads={ads} clean={clean} err={}]", err.as_deref().unwrap_or("-"))
                            })
                            .collect();
                        log(&format!("starved break (refresh {starved}): last_error={:?} ways: {}", s.last_error, ways.join(" ")));
                    }
                }
                Ok(()) => {}
            }
        }
        let mut g = st.lock().unwrap();
        if g.session.is_none() && g.want.is_none() && g.epoch == lent_at {
            if let Some(s) = taken {
                if !s.timeline.segments().is_empty() {
                    let was_empty = g.playlist.is_empty();
                    g.playlist = s.timeline.render();
                    g.playlist_seq = s.timeline.stats.main + s.timeline.stats.backup;
                    g.last_publish = Some(Instant::now());
                    if was_empty {
                        g.generation += 1;
                    }
                }
                g.in_break = s.timeline.in_break();
                g.ads_fallback = s.timeline.ads_fallback;
                g.codec_flipped = s.main.codec_flipped;
                g.breaks = s.timeline.stats.breaks;
                // Republish the envelope every refresh: an in-session
                // re-resolve can change the pick (1440p HEVC <-> 1080p H.264)
                // and a stale master would strand the TV decoder.
                g.qualities = s.main.variants.clone();
                g.quality = s.main.quality.clone();
                g.inf = s.main.inf.clone();
                g.high = s.main.playing_high;
                g.last_status = Some(status_json(&g, &s, false));
                g.session = Some(s);
            }
        }
    }
}

fn read_line_limited<R: BufRead>(reader: &mut R, buf: &mut String, max: usize) -> std::io::Result<usize> {
    buf.clear();
    let n = reader.take((max + 1) as u64).read_line(buf)?;
    if n > max {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "HTTP line too long"));
    }
    Ok(n)
}

fn serve(mut stream: TcpStream, st: &Arc<Mutex<State>>, port: u16, agent: &ureq::Agent) -> anyhow::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    loop {
        let mut line = String::new();
        if read_line_limited(&mut reader, &mut line, MAX_LINE_BYTES)? == 0 {
            return Ok(());
        }
        let mut parts = line.split_whitespace();
        let method = parts.next().unwrap_or("");
        let raw_path = parts.next().unwrap_or("/").to_string();
        // /status and /debug/* need ?t=<api_token>; playlist paths stay bare.
        let (path, query) = match raw_path.split_once('?') {
            Some((p, q)) => (p.to_string(), q.to_string()),
            None => (raw_path.clone(), String::new()),
        };
        let token_ok = query.split('&').any(|kv| kv == format!("t={}", st.lock().unwrap().api_token));
        let mut headers_ok = false;
        let mut close = false;
        let mut host_ok = false;
        for _ in 0..MAX_HEADERS {
            let mut h = String::new();
            if read_line_limited(&mut reader, &mut h, MAX_LINE_BYTES)? == 0 || h == "\r\n" || h == "\n" {
                headers_ok = true;
                break;
            }
            let lower = h.to_ascii_lowercase();
            if lower.starts_with("connection:") && lower.contains("close") {
                close = true;
            }
            if let Some(v) = lower.strip_prefix("host:") {
                let v = v.trim();
                host_ok = v == format!("127.0.0.1:{port}") || v == format!("localhost:{port}") || v == "127.0.0.1" || v == "localhost";
            }
        }
        // DNS-rebinding defense: only our own loopback Host is served.
        if !host_ok {
            write!(stream, "HTTP/1.1 421 Misdirected Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
            stream.flush()?;
            return Ok(());
        }
        if !headers_ok {
            write!(stream, "HTTP/1.1 431 Request Header Fields Too Large\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
            stream.flush()?;
            return Ok(());
        }
        if !matches!(method, "GET" | "HEAD") {
            write!(stream, "HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
            stream.flush()?;
            return Ok(());
        }
        let (status, ctype, body) = if path.starts_with("/master.m3u8") {
            // One variant, declared as the main stream's so the decoder is set up for it (the backup's 360p fits
            // inside the same envelope); until it is known, 1080p60 H.264. Twitch's 1440p is HEVC: declared as
            // H.264 the TV's player fails at once ("Playing error").
            let inf = st.lock().unwrap().inf.clone();
            let inf = if inf.is_empty() { "BANDWIDTH=8000000,RESOLUTION=1920x1080,CODECS=\"avc1.4D401F,mp4a.40.2\",FRAME-RATE=60.000".to_string() } else { inf };
            let b = format!("#EXTM3U\n#EXT-X-STREAM-INF:{inf}\nhttp://127.0.0.1:{port}/live.m3u8\n");
            ("200 OK", "application/vnd.apple.mpegurl", b)
        } else if path.starts_with("/vod.m3u8") {
            // Cached transform (a recording broadcast grows; the TTL picks
            // that up on the next expiry instead of per-poll re-downloads).
            const VOD_CACHE_TTL: Duration = Duration::from_secs(30);
            let cached = {
                let g = st.lock().unwrap();
                g.vod_cache.as_ref().filter(|(at, _, _)| at.elapsed() < VOD_CACHE_TTL).map(|(_, b, _)| b.clone())
            };
            if let Some(b) = cached {
                ("200 OK", "application/vnd.apple.mpegurl", b)
            } else {
            let src = st.lock().unwrap().vod.clone();
            match crate::http::get_text(agent, &src) {
                Ok(text) => {
                    let (b, recording) = crate::hls::past_broadcast(&text, &src);
                    {
                        let mut g = st.lock().unwrap();
                        g.vod_recording = recording;
                        g.vod_cache = Some((Instant::now(), b.clone(), recording));
                    }
                    ("200 OK", "application/vnd.apple.mpegurl", b)
                }
                Err(e) => ("502 Bad Gateway", "text/plain", format!("{e:#}
")),
            }
            }
        } else if path.starts_with("/live.m3u8") {
            let mut g = st.lock().unwrap();
            g.requests += 1;
            if g.playlist.is_empty() {
                ("503 Service Unavailable", "text/plain", "starting\n".to_string())
            } else {
                ("200 OK", "application/vnd.apple.mpegurl", g.playlist.clone())
            }
        } else if path.starts_with("/status") && token_ok {
            let g = st.lock().unwrap();
            let b = match &g.session {
                Some(s) => status_json(&g, s, false).to_string(),
                None => match g.last_status.clone() {
                    Some(mut v) => {
                        v["refreshing"] = serde_json::json!(true);
                        v["requests"] = serde_json::json!(g.requests);
                        v["uptime_s"] = serde_json::json!(g.started.elapsed().as_secs());
                        v["last_publish_age_s"] = serde_json::json!(g.last_publish.map(|t| t.elapsed().as_secs()));
                        v.to_string()
                    }
                    None => serde_json::json!({ "session": null, "error": g.error }).to_string(),
                },
            };
            ("200 OK", "application/json", b)
        } else if path.starts_with("/debug/log") && token_ok {
            let f = st.lock().unwrap().debug_log.clone();
            match f {
                Some(f) => ("200 OK", "text/plain; charset=utf-8", f()),
                None => ("404 Not Found", "text/plain", "not found\n".into()),
            }
        } else if path.starts_with("/debug/status") && token_ok {
            let f = st.lock().unwrap().debug_status.clone();
            match f {
                Some(f) => ("200 OK", "application/json", f()),
                None => ("404 Not Found", "text/plain", "not found\n".into()),
            }
        } else {
            ("404 Not Found", "text/plain", "not found\n".into())
        };
        let conn_hdr = if close { "close" } else { "keep-alive" };
        write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-cache\r\nConnection: {conn_hdr}\r\n\r\n",
            body.len()
        )?;
        if method != "HEAD" {
            stream.write_all(body.as_bytes())?;
        }
        stream.flush()?;
        if close {
            return Ok(());
        }
    }
}

impl Proxy {
    /// The account's 1440p (HEVC) plays.
    pub fn high(&self) -> bool {
        self.state.lock().unwrap().high
    }

    /// A past broadcast's media playlist served from here with an end added (it may still record): its local
    /// address, a new one each time so the player asks it again.
    pub fn vod_url(&self, src: &str) -> String {
        let mut g = self.state.lock().unwrap();
        g.vod = src.to_string();
        g.vod_cache = None;
        g.requests += 1;
        format!("http://127.0.0.1:{}/vod.m3u8?n={}", self.port, g.requests)
    }

    /// The last past broadcast served still recorded (its end was added).
    pub fn vod_recording(&self) -> bool {
        self.state.lock().unwrap().vod_recording
    }

    /// Test hook: a simulated break `from` after each session starts, lasting `len`.
    pub fn set_fake_break(&self, from: Duration, len: Duration) {
        self.state.lock().unwrap().fake_break = Some((from, len));
    }

    /// Test hooks (issue 1): see State.
    pub fn set_fake_stuck(&self, from: Duration, len: Duration) {
        self.state.lock().unwrap().fake_stuck = Some((from, len));
    }

    pub fn set_fake_error(&self, at: Duration) {
        self.state.lock().unwrap().fake_error = Some(at);
    }

    pub fn set_allow_repeats(&self, on: bool) {
        self.state.lock().unwrap().allow_repeats = on;
    }
}

#[cfg(test)]
mod tests {
    use super::{read_line_limited, Proxy, State};
    use std::io::{BufReader, Read, Write};
    use std::net::TcpStream;
    use std::sync::Arc;

    fn http_get(port: u16, path: &str) -> (u16, String) {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(s, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).unwrap();
        let code = resp.lines().next().and_then(|l| l.split_whitespace().nth(1)).and_then(|c| c.parse().ok()).unwrap_or(0);
        let body = resp.split_once("\r\n\r\n").map(|(_, b)| b.to_string()).unwrap_or_default();
        (code, body)
    }

    #[test]
    fn read_line_limited_rejects_oversized_line() {
        let mut ok = BufReader::new(&b"GET /live.m3u8 HTTP/1.1\r\n"[..]);
        let mut buf = String::new();
        assert!(read_line_limited(&mut ok, &mut buf, 64).unwrap() > 0);
        assert_eq!(buf, "GET /live.m3u8 HTTP/1.1\r\n");

        let long = vec![b'A'; 100];
        let mut bad = BufReader::new(&long[..]);
        assert!(read_line_limited(&mut bad, &mut buf, 64).is_err());
    }

    #[test]
    fn switching_or_stopping_discards_the_old_live_channel() {
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        for next in [Some("next_channel"), None] {
            let mut old = State::new(720);
            old.session = Some(crate::live::LiveSession::new(&tw, "previous_channel", 720));
            old.playlist = "previous playlist".into();
            old.playlist_seq = 42;
            old.last_publish = Some(std::time::Instant::now());
            old.last_status = Some(serde_json::json!({"login": "previous_channel"}));
            old.in_break = true;
            old.breaks = 4;
            old.offline = true;
            old.error = Some("previous error".into());
            old.qualities.push(("high".into(), 720));
            old.quality = "high".into();
            old.inf = "previous codecs".into();
            old.high = true;
            old.generation = 7;
            let proxy = Proxy { state: Arc::new(std::sync::Mutex::new(old)), wake: Arc::new(std::sync::Condvar::new()), port: 0 };

            if let Some(login) = next {
                assert_eq!(proxy.switch(login), 7);
            } else {
                proxy.stop();
            }
            let state = proxy.state.lock().unwrap();
            assert_eq!(state.want.as_deref(), next);
            assert_eq!(state.epoch, 1);
            assert_eq!(state.generation, 7);
            assert_eq!(state.max_height, 720);
            assert!(state.session.is_none());
            assert!(state.playlist.is_empty() && state.playlist_seq == 0);
            assert!(state.last_publish.is_none() && state.last_status.is_none());
            assert!(!state.offline && state.error.is_none());
            assert!(!state.in_break && state.breaks == 0);
            assert!(state.qualities.is_empty() && state.quality.is_empty());
            assert!(state.inf.is_empty() && !state.high);
        }
    }

    #[test]
    fn debug_endpoints_are_404_until_wired() {
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let proxy = Proxy::start(tw, 0, 1080, Arc::new(|_| {})).unwrap();
        assert_eq!(http_get(proxy.port, "/debug/log").0, 404);
        assert_eq!(http_get(proxy.port, "/debug/status").0, 404);

        proxy.set_debug(Arc::new(|| "line1\n".into()), Arc::new(|| r#"{"ok":true}"#.into()));
        // Wired but tokenless: still 404 (token forms below).
        assert_eq!(http_get(proxy.port, "/debug/log").0, 404);
        assert_eq!(http_get(proxy.port, "/debug/status").0, 404);
        let tok = proxy.state.lock().unwrap().api_token.clone();
        assert_eq!(http_get(proxy.port, &format!("/debug/log?t={tok}")), (200, "line1\n".into()));
        assert_eq!(http_get(proxy.port, &format!("/debug/status?t={tok}")), (200, r#"{"ok":true}"#.into()));
    }
}
