//! The local playlist server: a [`LiveSession`] refreshed every ~2 s on its own thread and served on
//! http://127.0.0.1:<port>/ (master.m3u8, live.m3u8, status). The TV's media pipeline reads it; the
//! segments themselves come straight from Twitch's CDN. `Proxy::switch` changes channel in place.

use crate::live::{Handoff, LiveSession, Wait, FRESH};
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

pub type Log = Arc<dyn Fn(&str) + Send + Sync>;
pub type DebugFn = Arc<dyn Fn() -> String + Send + Sync>;

/// One snapshot for both the video plane and the overlay.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BreakPicture {
    #[default]
    None,
    Video { small: bool },
    Waiting(Wait),
}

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
    pub fake_all: bool,
    /// Test hooks (issue 1): main's playlist stuck (from, len) and one failed fetch (at), after each session starts;
    /// repeats appended as 0.1.0 did.
    pub fake_stuck: Option<(Duration, Duration)>,
    pub fake_error: Option<Duration>,
    pub allow_repeats: bool,
    pub error: Option<String>,
    /// Whether the published timeline is in a break (kept here: the session is lent to the refresher).
    pub in_break: bool,
    /// The channel is not live (usher: "Can not find channel", or no token): the app moves on.
    pub offline: bool,
    /// The break the viewer waits out: every way has it (kept here as `in_break` is).
    pub waiting: Option<Wait>,
    supply: Option<(Instant, bool)>,
    break_end: Option<Instant>,
    handoff: Option<Arc<Handoff>>,
    allow_handoff: bool,
    /// Breaks left behind with a clean picture in this session.
    pub skipped: u64,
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
    pub vod_recording: bool,
    debug_log: Option<DebugFn>,
    debug_status: Option<DebugFn>,
}

impl State {
    /// The next session starts without the last one's break.
    fn no_break(&mut self) {
        self.in_break = false;
        self.waiting = None;
        self.supply = None;
        self.break_end = None;
        self.skipped = 0;
    }

    fn set_break(&mut self, s: &LiveSession) {
        self.in_break = s.timeline.in_break();
        self.waiting = s.waiting();
        self.supply = s.supply;
        self.break_end = s.main.break_end();
        if self.allow_handoff {
            self.handoff = s.handoff.clone();
        }
        self.skipped = s.timeline.stats.skipped;
    }

    fn picture(&self, now: Instant) -> BreakPicture {
        if !self.in_break {
            return BreakPicture::None;
        }
        if let Some(w) = self.waiting {
            return BreakPicture::Waiting(w);
        }
        match self.supply {
            Some((at, small)) if now.saturating_duration_since(at) < FRESH => BreakPicture::Video { small },
            Some(_) => BreakPicture::Waiting(Wait { ends_at: self.break_end }),
            None => BreakPicture::None,
        }
    }
}

#[derive(Clone)]
pub struct Proxy {
    pub state: Arc<Mutex<State>>,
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
            fake_all: false,
            fake_stuck: None,
            fake_error: None,
            allow_repeats: false,
            error: None,
            in_break: false,
            offline: false,
            waiting: None,
            supply: None,
            break_end: None,
            handoff: None,
            allow_handoff: true,
            skipped: 0,
            epoch: 0,
            max_height,
            qualities: Vec::new(),
            quality: String::new(),
            inf: String::new(),
            high: false,
            auth: None,
            vod: String::new(),
            vod_recording: false,
            debug_log: None,
            debug_status: None,
        }
    }

    /// Discard all published state for the old live channel, even if the next lookup fails.
    fn reset_live(&mut self, want: Option<String>) {
        self.epoch += 1;
        // A switch spends the chance to resume. Only the immediate
        // same-channel HEVC -> AVC restart may keep unconsumed video.
        self.handoff = self.handoff.take().filter(|h| {
            self.allow_handoff && self.high && self.in_break && want.as_deref().is_some_and(|login| h.matches(login, self.max_height))
        });
        self.allow_handoff = true;
        self.want = want;
        self.session = None;
        self.playlist.clear();
        self.playlist_seq = 0;
        self.last_publish = None;
        self.last_status = None;
        self.offline = false;
        self.error = None;
        self.no_break();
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
        let agent = crate::http::agent(&tw.cfg.user_agent);
        let st = state.clone();
        let lg = log.clone();
        std::thread::Builder::new().name("ot-refresh".into()).spawn(move || refresher(tw, st, lg))?;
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
        Ok(Proxy { state, port })
    }

    /// Play `login` from now on (the refresher builds the new session; `generation` moves on once it has
    /// segments). Returns the generation before this switch.
    pub fn switch(&self, login: &str) -> u64 {
        let mut g = self.state.lock().unwrap();
        g.reset_live(Some(login.to_string()));
        g.generation
    }

    /// The account (None: signed out): a subscribers-only stream is asked again with it.
    pub fn set_auth(&self, token: Option<String>) {
        let mut g = self.state.lock().unwrap();
        if g.auth != token {
            g.handoff = None;
            g.allow_handoff = false;
            g.auth = token;
        }
    }

    /// Stop serving the current live channel when leaving the player.
    pub fn stop(&self) {
        self.state.lock().unwrap().reset_live(None);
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

    /// Breaks left behind in this session (the player's "ad break skipped" notice counts them).
    pub fn skipped(&self) -> u64 {
        self.state.lock().unwrap().skipped
    }

    /// The break the viewer waits out, no clean picture meanwhile.
    pub fn waiting(&self) -> Option<Wait> {
        match self.break_picture() {
            BreakPicture::Waiting(w) => Some(w),
            _ => None,
        }
    }

    pub fn break_picture(&self) -> BreakPicture {
        self.state.lock().unwrap().picture(Instant::now())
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
        "breaks": x.breaks, "skipped": x.skipped, "waiting": s.waiting().map(|w| w.line(Instant::now())),
        "repeats": x.repeats, "main_quality": s.main.quality, "main_resets": s.main.resets(),
        "backup_quality": s.backup_quality(), "backup_way": s.backup_way(),
        "playlist_seq": g.playlist_seq,
        "small_backup": matches!(g.picture(Instant::now()), BreakPicture::Video { small: true }),
        "last_publish_age_s": g.last_publish.map(|t| t.elapsed().as_secs()),
        "refreshing": refreshing,
        "last_error": s.last_error, "error": g.error, "qualities": g.qualities.len(), "max_height": g.max_height,
    })
}

fn is_offline(e: &anyhow::Error) -> bool {
    let m = format!("{e:#}");
    m.contains("Can not find channel") || m.contains("offline or no token")
}

fn refresher(mut tw: Twitch, st: Arc<Mutex<State>>, log: Log) {
    loop {
        let init = {
            let mut g = st.lock().unwrap();
            tw.auth = g.auth.clone();
            g.want.take().map(|login| (login, g.epoch, g.max_height, g.fake_break, g.fake_all, g.fake_stuck, g.fake_error, g.allow_repeats, g.handoff.take()))
        };
        if let Some((login, want_epoch, max_height, fake_break, fake_all, fake_stuck, fake_error, allow_repeats, handoff)) = init {
            let mut s = LiveSession::new(&tw, &login, max_height);
            if let Some(h) = handoff {
                s.resume(h);
            }
            if let Some((from, len)) = fake_break {
                let t = Instant::now() + from;
                s.fake_break = Some((t, t + len));
            }
            s.fake_all = fake_all;
            let now = Instant::now();
            s.main.fake_stuck = fake_stuck.map(|(from, len)| (now + from, now + from + len));
            s.main.fake_error = fake_error.map(|at| now + at);
            s.timeline.allow_repeats = allow_repeats;
            match s.refresh(&tw) {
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
                        g.set_break(&s);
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
        // ~2 s between refreshes (Twitch's segment length), but a channel switch is picked up at once.
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(1900) && st.lock().unwrap().want.is_none() {
            std::thread::sleep(Duration::from_millis(50));
        }
        if st.lock().unwrap().want.is_some() {
            continue;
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
                Ok(()) if after.main != before.main || after.backup != before.backup || after.ads_dropped != before.ads_dropped || after.repeats != before.repeats => log(&format!(
                    "[{}]{} main={} backup={} ads={} starved={} breaks={} repeats={}",
                    s.timeline.sketch(),
                    if s.timeline.in_break() { " BREAK" } else { "" },
                    after.main,
                    after.backup,
                    after.ads_dropped,
                    after.starved,
                    after.breaks,
                    after.repeats
                )),
                Ok(()) => {}
            }
        }
        let mut g = st.lock().unwrap();
        if g.session.is_none() && g.want.is_none() && g.epoch == lent_at {
            if let Some(s) = taken {
                let seq = s.timeline.stats.main + s.timeline.stats.backup;
                if seq != g.playlist_seq {
                    if g.playlist.is_empty() {
                        g.generation += 1;
                    }
                    g.playlist = s.timeline.render();
                    g.playlist_seq = seq;
                    g.last_publish = Some(Instant::now());
                }
                // A carried guest feed can start playback before main resolves.
                if g.inf.is_empty() && !s.main.inf.is_empty() {
                    g.qualities = s.main.variants.clone();
                    g.quality = s.main.quality.clone();
                    g.inf = s.main.inf.clone();
                    g.high = s.main.playing_high;
                }
                g.set_break(&s);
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
        let path = parts.next().unwrap_or("/").to_string();
        let mut headers_ok = false;
        let mut close = false;
        for _ in 0..MAX_HEADERS {
            let mut h = String::new();
            if read_line_limited(&mut reader, &mut h, MAX_LINE_BYTES)? == 0 || h == "\r\n" || h == "\n" {
                headers_ok = true;
                break;
            }
            if h.to_ascii_lowercase().starts_with("connection:") && h.to_ascii_lowercase().contains("close") {
                close = true;
            }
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
            // (fetched each time: a broadcast still recording grows, and a start again picks that up)
            let src = st.lock().unwrap().vod.clone();
            match crate::http::get_text(agent, &src) {
                Ok(text) => {
                    let (b, recording) = crate::hls::past_broadcast(&text, &src);
                    st.lock().unwrap().vod_recording = recording;
                    ("200 OK", "application/vnd.apple.mpegurl", b)
                }
                Err(e) => ("502 Bad Gateway", "text/plain", format!("{e:#}
")),
            }
        } else if path.starts_with("/live.m3u8") {
            let mut g = st.lock().unwrap();
            g.requests += 1;
            if g.playlist.is_empty() {
                ("503 Service Unavailable", "text/plain", "starting\n".to_string())
            } else {
                ("200 OK", "application/vnd.apple.mpegurl", g.playlist.clone())
            }
        } else if path.starts_with("/status") {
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
        } else if path.starts_with("/debug/log") {
            let f = st.lock().unwrap().debug_log.clone();
            match f {
                Some(f) => ("200 OK", "text/plain; charset=utf-8", f()),
                None => ("404 Not Found", "text/plain", "not found\n".into()),
            }
        } else if path.starts_with("/debug/status") {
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

    /// Test hook: the made-up break is on every way, the backups too.
    pub fn set_fake_all(&self, on: bool) {
        self.state.lock().unwrap().fake_all = on;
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
    fn stale_video_expires_even_while_the_refresher_owns_the_session() {
        use super::{BreakPicture, FRESH};
        let mut state = State::new(1080);
        let at = std::time::Instant::now();
        state.in_break = true;
        state.supply = Some((at, true));
        assert_eq!(state.picture(at), BreakPicture::Video { small: true });
        assert!(matches!(state.picture(at + FRESH), BreakPicture::Waiting(_)));
        state.supply = Some((at, false));
        assert_eq!(state.picture(at), BreakPicture::Video { small: false });
        state.reset_live(Some("another".into()));
        assert_eq!(state.picture(at), BreakPicture::None);
        assert!(state.supply.is_none());
    }

    #[test]
    fn the_carry_is_consumed_by_only_one_matching_guest_switch() {
        let make = || {
            let mut st = State::new(1080);
            st.high = true;
            st.in_break = true;
            st.handoff = Some(super::Handoff::fixture());
            Proxy { state: Arc::new(std::sync::Mutex::new(st)), port: 0 }
        };
        let proxy = make();
        proxy.switch("CHANNEL");
        assert!(proxy.state.lock().unwrap().handoff.is_some());
        proxy.switch("channel");
        assert!(proxy.state.lock().unwrap().handoff.is_none());
        let proxy = make();
        proxy.set_auth(Some("test-account".into()));
        proxy.switch("channel");
        assert!(proxy.state.lock().unwrap().handoff.is_none());
        let proxy = make();
        proxy.switch("other");
        assert!(proxy.state.lock().unwrap().handoff.is_none());
        let proxy = make();
        proxy.stop();
        assert!(proxy.state.lock().unwrap().handoff.is_none());
    }

    #[test]
    fn a_switch_forgets_the_last_channels_break() {
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let proxy = Proxy::start(tw, 0, 1080, Arc::new(|_| {})).unwrap();
        let seen = |p: &Proxy| (p.in_break(), p.waiting().is_some(), p.skipped());
        for leave in [(|p: &Proxy| p.stop()) as fn(&Proxy), |p| { p.switch(""); }] {
            {
                let mut g = proxy.state.lock().unwrap();
                (g.in_break, g.waiting, g.skipped) = (true, Some(crate::live::Wait { ends_at: None }), 2);
            }
            assert_eq!(seen(&proxy), (true, true, 2));
            leave(&proxy);
            assert_eq!(seen(&proxy), (false, false, 0));
        }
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
            old.waiting = Some(crate::live::Wait { ends_at: None });
            old.skipped = 4;
            old.offline = true;
            old.error = Some("previous error".into());
            old.qualities.push(("high".into(), 720));
            old.quality = "high".into();
            old.inf = "previous codecs".into();
            old.high = true;
            old.generation = 7;
            let proxy = Proxy { state: Arc::new(std::sync::Mutex::new(old)), port: 0 };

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
            assert!(!state.in_break && state.waiting.is_none() && state.skipped == 0);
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
        assert_eq!(http_get(proxy.port, "/debug/log"), (200, "line1\n".into()));
        assert_eq!(http_get(proxy.port, "/debug/status"), (200, r#"{"ok":true}"#.into()));
    }
}
