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
    pub playlist: Arc<str>,
    pub playlist_seq: u64,
    replay_floor: u64,
    pub last_publish: Option<Instant>,
    pub last_status: Option<Arc<serde_json::Value>>,
    pub requests: u64,
    pub started: Instant,
    /// Channel to switch to (taken by the refresher).
    want: Option<String>,
    /// Bumped on every switch: the player must load the stream again.
    pub generation: u64,
    pub fake_break: Option<(Duration, Duration)>,
    fake_window: Option<(Instant, Instant)>,
    /// Test hooks (issue 1): main's playlist stuck (from, len) and one failed fetch (at), after each session starts;
    /// repeats appended as 0.1.0 did.
    pub fake_stuck: Option<(Duration, Duration)>,
    pub fake_error: Option<Duration>,
    pub allow_repeats: bool,
    pub error: Option<String>,
    /// Whether the published timeline is in a break (kept here: the session is lent to the refresher).
    pub in_break: bool,
    break_picture: BreakPicture,
    last_ad_at: Option<Instant>,
    // Reuse the proxy's HTTP pools and device ID. Attach the current account
    // only to a worker's private copy when the attempt actually starts.
    replay_client: Option<Twitch>,
    replay: Option<Replay>,
    replay_retried: bool,
    /// The session's codec family flipped on re-resolve (app must restart).
    pub codec_flipped: bool,
    /// The channel is not live (confirmed offline evidence, see offline_evidence): the app moves on.
    pub offline: bool,
    /// Unconfirmed offline evidence since the last successful refresh (reset on success/switch).
    pub offline_streak: u32,
    /// The last refresh failed with a network-class error: the proxy is silent because the
    /// network is down, not because the stream ended (the watchdog must not read Ended).
    pub network_down: bool,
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
    /// Bumped for each player load, including a reload of the same source.
    vod_epoch: u64,
    /// Cached transform of `vod` (body + recording flag), fetched at most
    /// once per VOD_CACHE_TTL so repeated TV polls don't re-download.
    vod_cache: Option<(Instant, Arc<str>)>,
    /// Each selection owns a separate miss lock. Slow fetches never block
    /// live playback or the first request for a newly selected recording.
    vod_fetch: Arc<Mutex<()>>,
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
    /// Temporary guest feed for a single HEVC to AVC break restart. Keep it
    /// separate from the warm pool even while the refresher owns the session.
    downshift: Option<(String, Box<crate::live::Upstream>)>,
}

/// What the last clean publication can supply during a commercial break.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BreakPicture {
    #[default]
    Off,
    Backup,
    Small,
    Waiting,
    /// A temporary recording is on the decoder. The live proxy keeps polling.
    Replay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplayStatus {
    Idle,
    Checking,
    Ready,
    Unavailable,
}

/// Each attempt has a separate, expiring loopback address. Never
/// share the normal VOD cache or overwrite the active live playlist.
struct Replay {
    key: String,
    /// Number of consecutive advancing live publications, not segments.
    live_polls: u8,
    /// Exclude any tail from before the last supply gap.
    live_segments: u64,
    /// Prepared recordings must never delay a working live decoder.
    claimed: bool,
    /// First return of main, even if its first batch only overlaps backup.
    returning: Option<Instant>,
    issue: Option<&'static str>,
    retry_at: Option<Instant>,
    status: ReplayStatus,
    body: Option<Arc<str>>,
    edge: Option<(u64, Instant)>,
}

impl Replay {
    fn new(key: String) -> Self {
        Self { key, live_polls: 0, live_segments: 0, claimed: false, returning: None,
            status: ReplayStatus::Checking, issue: None, retry_at: None, body: None, edge: None }
    }

    fn disable(&mut self, issue: &'static str) {
        self.body = None;
        self.issue = Some(issue);
        self.retry_at = match issue {
            "live_network" | "recording_network" | "playlist_network" | "break_expired" =>
                Some(Instant::now() + Duration::from_secs(15)),
            "no_current_recording" => Some(Instant::now() + Duration::from_secs(40)),
            _ => None,
        };
        self.status = ReplayStatus::Unavailable;
    }

    fn publish(&mut self, w: crate::break_vod::Window, now: Instant) {
        if self.edge.is_none_or(|(seq, _)| w.last > seq) {
            self.edge = Some((w.last, now));
            self.body = Some(w.text.into());
            self.status = ReplayStatus::Ready;
        } else {
            self.check_edge(now);
        }
    }

    fn check_edge(&mut self, now: Instant) {
        if self.edge.is_some_and(|(_, at)| now.saturating_duration_since(at) >= Duration::from_secs(25)) {
            self.disable("stale_recording");
        }
    }
}

#[derive(Default)]
struct ReplayPolls {
    previous: Option<u64>,
    interval_ms: u64,
    retry: bool,
}

impl ReplayPolls {
    /// Poll half a segment after the initial snapshot or a cached result.
    /// Once synchronized with the recording, expect one update per segment.
    fn accept(&mut self, r: &mut Replay, result: anyhow::Result<Option<crate::break_vod::Poll>>, now: Instant) -> u64 {
        use crate::break_vod::Poll;
        match result {
            Ok(Some(Poll::Advanced(w))) => {
                let first = self.previous.replace(w.last).is_none();
                self.interval_ms = w.interval_ms;
                self.retry = false;
                r.publish(w, now);
                if !first { return self.interval_ms; }
            }
            Ok(Some(Poll::Unchanged)) => {
                self.retry = false;
                r.check_edge(now);
            }
            Err(e) if matches!(crate::http::status(&e), Some(401 | 403)) => r.disable("recording_restricted"),
            // Do not discard a validated, playing tail for one failed or
            // partially written refresh. Never serve the malformed response.
            err if !self.retry && (err.is_err() || r.status == ReplayStatus::Ready) => {
                self.retry = true;
                r.check_edge(now);
                return 1000;
            }
            Err(_) => r.disable("playlist_network"),
            Ok(None) => r.disable("unusable_window"),
        }
        (self.interval_ms / 2).max(1000)
    }
}

/// The watchdog's per-tick snapshot of the proxy (see `Proxy::playback_state`).
pub struct PlaybackState {
    pub replay: ReplayStatus,
    /// Clean supply has been silent long enough to prepare the recording
    /// in parallel with the decoder's remaining live buffer.
    pub prepare_replay: bool,
    pub replay_issue: Option<&'static str>,
    pub network_down: bool,
    pub progress: (u64, u64),
    pub break_picture: BreakPicture,
    /// Fresh ad-only polls are a live broadcast, even without playable media.
    pub break_advancing: bool,
    pub in_break: bool,
    pub high: bool,
    pub codec_flipped: bool,
    pub offline: bool,
    pub error: Option<String>,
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
            playlist: Arc::from(""),
            playlist_seq: 0,
            replay_floor: 0,
            last_publish: None,
            last_status: None,
            requests: 0,
            started: Instant::now(),
            want: None,
            generation: 0,
            fake_break: None,
            fake_window: None,
            fake_stuck: None,
            fake_error: None,
            allow_repeats: false,
            error: None,
            in_break: false,
            break_picture: BreakPicture::Off,
            last_ad_at: None,
            replay_client: None,
            replay: None,
            replay_retried: false,
            codec_flipped: false,
            offline: false,
            offline_streak: 0,
            network_down: false,
            breaks: 0,
            epoch: 0,
            max_height,
            qualities: Vec::new(),
            quality: String::new(),
            inf: String::new(),
            high: false,
            auth: None,
            vod: String::new(),
            vod_epoch: 0,
            vod_cache: None,
            vod_fetch: Arc::new(Mutex::new(())),
            api_token: random_token_hex(),
            vod_recording: false,
            debug_log: None,
            debug_status: None,
            backup_pool: Vec::new(),
            pool_login: String::new(),
            downshift: None,
        }
    }

    /// Discard all published state for the old live channel, even if the next lookup fails.
    fn reset_live(&mut self, want: Option<String>) {
        if !self.high || !self.in_break || self.max_height != 1080
            || !self.downshift.as_ref().zip(want.as_ref()).is_some_and(|((login, _), next)| login.eq_ignore_ascii_case(next)) {
            self.downshift = None;
        }
        // Only an immediate restart of the same channel can reuse its signed backup URLs.
        if !want.as_ref().is_some_and(|login| login.eq_ignore_ascii_case(&self.pool_login)) {
            self.pool_login.clear();
            self.backup_pool.clear();
        }
        self.epoch += 1;
        self.want = want;
        self.session = None;
        self.playlist = Arc::from("");
        self.playlist_seq = 0;
        self.replay_floor = 0;
        self.last_publish = None;
        self.last_status = None;
        self.offline = false;
        self.offline_streak = 0;
        self.network_down = false;
        self.error = None;
        self.in_break = false;
        self.replay_retried = false;
        self.break_picture = BreakPicture::Off;
        self.last_ad_at = None;
        self.replay = None;
        self.codec_flipped = false;
        self.breaks = 0;
        self.qualities.clear();
        self.quality.clear();
        self.inf.clear();
        self.high = false;
    }

    /// Publish a terminal account refusal only for the session and credential that produced it.
    fn reject_expired_auth(&mut self, epoch: u64, auth: Option<&str>) -> bool {
        if self.epoch != epoch || self.want.is_some() || self.auth.as_deref() != auth {
            return false;
        }
        self.offline = false;
        self.offline_streak = 0;
        self.network_down = false;
        self.error = Some(crate::gate::ACCOUNT_AUTH_EXPIRED.into());
        true
    }

    fn publish_rendered(&mut self, timeline: &crate::timeline::Timeline, high: bool, floor: u64, playlist: Arc<str>) {
        // A claim can race the network poll. Only that first publication
        // needs to rebuild its bounded window under the state lock.
        let playlist = if floor == self.replay_floor { playlist } else {
            Arc::from(timeline.render_since(high, self.replay_floor))
        };
        self.publish_playlist(timeline.stats.main + timeline.stats.backup, playlist);
    }

    fn publish_playlist(&mut self, seq: u64, playlist: Arc<str>) {
        if playlist.is_empty() {
            // A backup is available for the AVC restart. Preserve the last
            // HEVC window without treating it as decoder or replay progress.
            self.last_publish = Some(Instant::now());
            return;
        }
        if let Some(r) = self.replay.as_mut().filter(|_| seq > self.playlist_seq) {
            // A newly joined feed can send three buffered segments at once.
            // Require another advancing poll before leaving a moving replay.
            let added = seq - self.playlist_seq;
            if self.last_publish.is_some_and(|t| t.elapsed() < Duration::from_secs(4)) {
                r.live_polls = r.live_polls.saturating_add(1);
                r.live_segments = r.live_segments.saturating_add(added);
            } else {
                r.live_polls = 1;
                r.live_segments = added;
            }
        }
        if self.playlist.is_empty() {
            self.generation += 1;
        }
        self.playlist = playlist;
        self.playlist_seq = seq;
        self.last_publish = Some(Instant::now());
    }

    /// The small feeds can first resolve on the second normal poll. Refresh
    /// the restart snapshot while main is clean, then freeze it through the
    /// whole break, including any same-channel decoder restarts.
    fn remember_clean_backups(&mut self) {
        if self.in_break { return; }
        let Some(s) = self.session.as_mut() else { return };
        if s.timeline.in_break() || s.timeline.stats.main == 0 { return; }
        let pool = s.take_backup_pool();
        if pool.iter().any(|(_, url, _)| url.is_some()) {
            self.pool_login.clone_from(&s.login);
            self.backup_pool = pool;
        }
    }

    fn finish_refresh(&mut self, session: LiveSession, auth: Option<&str>) {
        self.publish_break(&session);
        self.downshift = if self.auth.as_deref() == auth {
            session.trial_for_downshift().map(|feed| (session.login.clone(), Box::new(feed.clone())))
        } else {
            None
        };
        self.session = Some(session);
    }

    fn restore_backups(&mut self, session: &mut LiveSession) {
        if self.pool_login == session.login && !self.backup_pool.is_empty() {
            session.restore_backup_pool(self.backup_pool.clone());
        }
        if let Some((login, feed)) = self.downshift.take() {
            if login == session.login && session.main.max_height == 1080 {
                session.resume_trial(*feed);
            }
        }
    }

    fn publish_break(&mut self, session: &LiveSession) {
        self.in_break = session.timeline.in_break();
        self.breaks = session.timeline.stats.breaks;
        self.last_ad_at = session.last_ad_at;
        self.break_picture = if !self.in_break {
            BreakPicture::Off
        } else if !session.timeline.segments().last().is_some_and(|s| s.source == crate::timeline::Source::Backup) {
            BreakPicture::Waiting
        } else if session.small_backup {
            BreakPicture::Small
        } else {
            BreakPicture::Backup
        };
        self.handoff_replay(&session.timeline);
    }

    /// The decoder starts a live playlist several segments behind its edge.
    /// One clean main segment after a backup can start it on the wrong side
    /// of the discontinuity. Keep a playing replay until the new tail fills.
    fn handoff_replay(&mut self, timeline: &crate::timeline::Timeline) {
        if !self.in_break { self.replay_retried = false; }
        let Some(r) = self.replay.as_mut() else { return };
        if self.in_break {
            r.returning = None;
            // Keep a refusal latched through the break. A working backup
            // must advance twice before retiring a prepared recording.
            if r.status == ReplayStatus::Unavailable || r.live_polls < 2 { return; }
        }
        if r.claimed && r.status == ReplayStatus::Ready {
            if !self.in_break {
                r.returning.get_or_insert_with(Instant::now);
            }
            let segments = timeline.segments();
            let expected = if self.in_break { crate::timeline::Source::Backup } else { crate::timeline::Source::Main };
            if r.live_polls < 2 || r.live_segments < 3 || segments.len() < 3
                || segments.iter().rev().take(3).enumerate().any(|(i, s)| s.source != expected || (i < 2 && s.discontinuity)) {
                return;
            }
        }
        self.replay = None;
    }

    /// Also run on decoder ticks and requests. A stalled main refresh must
    /// not make the handoff depend on the next successful publication.
    fn expire_replay(&mut self, now: Instant) {
        if self.offline || self.error.is_some() || self.codec_flipped
            || (!self.in_break && self.replay.as_ref().is_some_and(|r|
                r.returning.is_none_or(|at| now.saturating_duration_since(at) >= Duration::from_secs(6)))) {
            self.replay = None;
        } else if !self.replay_retried && !self.network_down
            && self.replay.as_ref().and_then(|r| r.retry_at).is_some_and(|t| now >= t)
            && self.break_advancing(now) && self.picture_at(now) == BreakPicture::Waiting {
            // Retire the old key. Only the foreground player can request
            // another lookup, and only once while this break continues.
            self.replay_retried = true;
            self.replay = None;
        }
    }

    fn picture_at(&self, now: Instant) -> BreakPicture {
        // A two-second backup can have an empty poll between consecutive
        // segments. Switch to stills only once it actually stops advancing.
        if self.in_break && self.last_publish.is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(4)) {
            BreakPicture::Waiting
        } else {
            self.break_picture
        }
    }

    /// Start resolving the archive after a missed two-second segment, before
    /// the four-second presentation deadline. Never interrupt a moving feed.
    fn prepare_replay_at(&self, now: Instant) -> bool {
        self.break_advancing(now) && self.last_publish.is_some_and(|at|
            now.saturating_duration_since(at) >= Duration::from_millis(2500))
    }

    fn break_advancing(&self, now: Instant) -> bool {
        self.in_break && self.last_ad_at.is_some_and(|t| now.saturating_duration_since(t) < Duration::from_secs(15))
    }

    fn publish_envelope(&mut self, main: &crate::live::Upstream) {
        self.codec_flipped = main.codec_flipped;
        // Live polling parks until the decoder restarts. A growing replay
        // cannot observe the end of a break while the live side is parked.
        if self.codec_flipped {
            self.replay = None;
        }
        if self.qualities != main.variants {
            self.qualities.clone_from(&main.variants);
        }
        self.quality.clone_from(&main.quality);
        self.inf.clone_from(&main.inf);
        self.high = main.playing_high;
    }
}

impl Proxy {
    /// Binds 127.0.0.1:`port` and starts the refresher and the server threads.
    pub fn start(tw: Twitch, port: u16, max_height: u32, log: Log) -> anyhow::Result<Proxy> {
        Self::start_inner(tw, port, max_height, log, false)
    }

    /// The native player can restart its decoder on a codec change. Standalone proxy
    /// clients have no such handshake and must continue receiving playlist updates.
    pub fn start_for_player(tw: Twitch, port: u16, max_height: u32, log: Log) -> anyhow::Result<Proxy> {
        Self::start_inner(tw, port, max_height, log, true)
    }

    fn start_inner(tw: Twitch, port: u16, max_height: u32, log: Log, guard_codec: bool) -> anyhow::Result<Proxy> {
        let listener = TcpListener::bind(("127.0.0.1", port))?;
        let port = listener.local_addr()?.port();
        let mut initial = State::new(max_height);
        let mut client = tw.clone();
        client.auth = None;
        initial.replay_client = Some(client);
        let state = Arc::new(Mutex::new(initial));
        let wake = Arc::new(std::sync::Condvar::new());
        let agent = crate::http::agent(&tw.cfg.user_agent);
        let st = state.clone();
        let wk = wake.clone();
        let lg = log.clone();
        std::thread::Builder::new().name("ot-refresh".into()).spawn(move || refresher(tw, st, wk, lg, guard_codec))?;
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
        let mut g = self.state.lock().unwrap();
        if g.auth != token {
            g.replay = None;
            g.auth = token;
            g.pool_login.clear();
            g.backup_pool.clear();
            g.downshift = None;
            g.vod_epoch += 1;
            g.vod.clear();
            g.vod_cache = None;
            g.vod_fetch = Arc::new(Mutex::new(()));
            g.vod_recording = false;
        }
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

    pub fn current_quality(&self) -> String {
        self.state.lock().unwrap().quality.clone()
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

    /// The last refresh failed network-class and none has succeeded since: a silent proxy
    /// here is an outage, never evidence the stream ended.
    pub fn network_down(&self) -> bool {
        self.state.lock().unwrap().network_down
    }

    /// Read the decoder, break and watchdog inputs together from one publication.
    pub fn playback_state(&self) -> PlaybackState {
        let mut g = self.state.lock().unwrap();
        let now = Instant::now();
        g.expire_replay(now);
        PlaybackState {
            replay: g.replay.as_ref().map_or(ReplayStatus::Idle, |r| r.status),
            prepare_replay: g.prepare_replay_at(now),
            replay_issue: g.replay.as_ref().and_then(|r| r.issue),
            network_down: g.network_down,
            progress: (g.generation, g.playlist_seq),
            break_picture: g.picture_at(now),
            break_advancing: g.break_advancing(now),
            in_break: g.in_break,
            high: g.high,
            codec_flipped: g.codec_flipped,
            offline: g.offline,
            error: g.error.clone(),
        }
    }

    /// Only the foreground player asks. Prepare while the last clean frames play.
    /// Even a slow or refused recording lookup never blocks live polling.
    pub fn request_replay(&self, login: &str) {
        let (key, tw, height) = {
            let mut g = self.state.lock().unwrap();
            let now = Instant::now();
            if g.replay.is_some() || g.codec_flipped || g.network_down || !g.break_advancing(now)
                || (g.picture_at(now) != BreakPicture::Waiting && !g.prepare_replay_at(now)) || g.offline || g.error.is_some() {
                return;
            }
            let Some(mut tw) = g.replay_client.as_ref().map(Twitch::for_replay) else { return };
            tw.auth.clone_from(&g.auth);
            let key = random_token_hex();
            g.replay = Some(Replay::new(key.clone()));
            (key, tw, g.max_height)
        };
        let st = self.state.clone();
        let login = login.to_string();
        let worker_key = key.clone();
        let result = std::thread::Builder::new().name("ot-break-vod".into()).spawn(move || {
            let mut opened = crate::break_vod::Recording::open(&tw, &login, height);
            // One retry for a transient lookup failure only. Never repeat a
            // refusal or chase an unavailable archive with more tokens.
            if matches!(opened, Err("recording_network" | "live_network")) {
                std::thread::sleep(Duration::from_secs(2));
                if !update_replay(&st, &worker_key, |_| {}) { return; }
                opened = crate::break_vod::Recording::open(&tw, &login, height);
            }
            let mut recording = match opened {
                Ok(recording) => recording,
                Err(issue) => {
                    update_replay(&st, &worker_key, |r| r.disable(issue));
                    return;
                }
            };
            let mut polls = ReplayPolls::default();
            while update_replay(&st, &worker_key, |_| {}) {
                let started = Instant::now();
                let result = recording.poll(&tw, polls.previous);
                let mut interval_ms = 0;
                if !update_replay(&st, &worker_key, |r| {
                    interval_ms = polls.accept(r, result, Instant::now());
                }) {
                    break;
                }
                std::thread::sleep(cadence_sleep(interval_ms, Some(started.elapsed())));
            }
        });
        if result.is_err() {
            update_replay(&self.state, &key, |r| r.disable("worker_unavailable"));
        }
    }

    pub fn replay_url(&self) -> Option<String> {
        let mut g = self.state.lock().unwrap();
        let now = Instant::now();
        g.expire_replay(now);
        // A clean segment may have arrived between the UI snapshot and this
        // claim. Leave a prepared recording parked until actually needed.
        if g.picture_at(now) != BreakPicture::Waiting || !g.break_advancing(now) || g.network_down {
            return None;
        }
        let r = g.replay.as_mut().filter(|r| r.status == ReplayStatus::Ready)?;
        let url = format!("http://127.0.0.1:{}/break.m3u8?k={}", self.port, r.key);
        if !r.claimed {
            r.claimed = true;
            g.replay_floor = g.playlist_seq;
        }
        Some(url)
    }

    pub fn fail_replay(&self) {
        if let Some(r) = &mut self.state.lock().unwrap().replay {
            r.disable("decoder");
        }
    }

    pub fn cancel_replay(&self) {
        let mut g = self.state.lock().unwrap();
        if g.replay.as_ref().is_some_and(|r| r.status != ReplayStatus::Unavailable) {
            g.replay = None;
        }
    }

    /// Unconfirmed offline evidence since the last successful refresh (diagnostics).
    pub fn offline_streak(&self) -> u32 {
        self.state.lock().unwrap().offline_streak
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

    pub fn set_debug(&self, log: DebugFn, status: DebugFn) {
        let mut g = self.state.lock().unwrap();
        g.debug_log = Some(log);
        g.debug_status = Some(status);
    }
}

fn update_replay(st: &Mutex<State>, key: &str, update: impl FnOnce(&mut Replay)) -> bool {
    let mut g = st.lock().unwrap();
    // Requiring fresh ads after playback starts can cut a healthy recording
    // short on a single slow refresh. Its own edge and decoder have timeouts.
    g.expire_replay(Instant::now());
    let fresh_ads = g.break_advancing(Instant::now());
    let Some(r) = g.replay.as_mut().filter(|r| r.key == key && r.status != ReplayStatus::Unavailable) else {
        return false;
    };
    if !fresh_ads && r.status == ReplayStatus::Checking {
        r.disable("break_expired");
        return false;
    }
    update(r);
    r.status != ReplayStatus::Unavailable
}

fn session_status(s: &LiveSession) -> Arc<serde_json::Value> {
    let x = s.timeline.stats;
    Arc::new(serde_json::json!({
        "login": s.login, "sketch": s.timeline.sketch(),
        "main": x.main, "backup": x.backup, "ads_dropped": x.ads_dropped, "starved": x.starved,
        "breaks": x.breaks, "repeats": x.repeats, "main_quality": s.main.quality, "main_resets": s.main.resets(),
        "backup_quality": s.backup_quality(), "backup_way": s.backup_way(),
        "backup_cycles": s.backup_cycles, "fresh_backup": s.fresh_status(),
        "ads_played": x.ads_played, "ads_replayed": x.ads_replayed, "starved_refreshes": s.starved_refreshes(),
        "warm_supply": s.warm_supply_len(),
        "backup_sessions": s.backup_report().into_iter().map(|(way, polled, warm, pre, ads, clean, err)| serde_json::json!({
            "way": way, "polled": polled, "warm": warm, "pre_break": pre,
            "last_ads": ads, "last_clean": clean, "error": err,
        })).collect::<Vec<_>>(),
        "last_clean_pdt": s.timeline.last_clean_pdt, "first_ad_pdt": s.timeline.first_ad_pdt,
        "transition_gap_ms": s.timeline.transition_gap_ms, "ads_skipped": s.timeline.ads_skipped,
        "last_error": s.last_error,
    }))
}

#[derive(serde::Serialize)]
struct StatusCounters {
    uptime_s: u64,
    requests: u64,
    generation: u64,
    in_break: bool,
    ads_fallback: bool,
    break_picture: BreakPicture,
    playlist_seq: u64,
    last_publish_age_s: Option<u64>,
    refreshing: bool,
    error: Option<String>,
    qualities: usize,
    max_height: u32,
    offline_streak: u32,
    network_down: bool,
}

fn status_body(st: &Mutex<State>) -> std::io::Result<Arc<str>> {
    let (base, counters) = {
        let g = lock_serving_state(st)?;
        (g.last_status.clone(), StatusCounters {
            uptime_s: g.started.elapsed().as_secs(),
            requests: g.requests,
            generation: g.generation,
            in_break: g.in_break,
            ads_fallback: false,
            break_picture: g.picture_at(Instant::now()),
            playlist_seq: g.playlist_seq,
            last_publish_age_s: g.last_publish.map(|t| t.elapsed().as_secs()),
            refreshing: g.session.is_none() && g.error.is_none(),
            error: g.error.clone(),
            qualities: g.qualities.len(),
            max_height: g.max_height,
            offline_streak: g.offline_streak,
            network_down: g.network_down,
        })
    };
    let mut body = match base.as_deref().and_then(serde_json::Value::as_object) {
        Some(fields) => fields.clone(),
        None => return Ok(serde_json::json!({"session": null, "error": counters.error}).to_string().into()),
    };
    if let serde_json::Value::Object(fields) = serde_json::to_value(counters)? {
        body.extend(fields);
    }
    Ok(serde_json::Value::Object(body).to_string().into())
}

/// The clean main timeline can be served while its backup refreshes are still in flight.
fn publish_clean_main(st: &Mutex<State>, epoch: u64, floor: u64, first_login: Option<&str>, main: &crate::live::Upstream, timeline: &crate::timeline::Timeline) {
    let playlist = Arc::from(timeline.render_since(main.playing_high, floor));
    let first_status = first_login.map(|login| Arc::new(serde_json::json!({
        "login": login, "main": timeline.stats.main, "backup": timeline.stats.backup,
        "main_quality": main.quality, "breaks": timeline.stats.breaks,
    })));
    let mut g = st.lock().unwrap();
    if g.epoch != epoch || g.want.is_some() {
        return;
    }
    g.publish_rendered(timeline, main.playing_high, floor, playlist);
    g.publish_envelope(main);
    g.in_break = false;
    g.downshift = None;
    g.handoff_replay(timeline);
    g.break_picture = BreakPicture::Off;
    g.last_ad_at = None;
    g.offline_streak = 0;
    g.network_down = false;
    if g.last_status.is_none() {
        g.last_status = first_status;
    }
}

/// How strongly one refresh failure says the channel is no longer live. A bare HTTP 404
/// can come from any expired edge or transient usher/CDN reset, so on its own it never
/// latches `offline` (the old substring test ejected live viewers on a single transient
/// 404); a real end (beastyqt: HTTP 404 every ~2 s refresh) confirms within a few refreshes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OfflineEvidence {
    /// Not offline evidence (network/stream failure).
    None,
    /// HTTP 404-class (parsed status, via gate::classify_error): weakest evidence.
    Http404,
    /// Semantic miss: Twitch returned no playback token / cannot find the channel.
    Strong,
}

/// Weighted evidence needed to latch `offline`: Strong + Strong, Strong + Http404, or
/// Http404 x3 (not necessarily consecutive; any successful refresh resets the streak;
/// other-class failures neither add nor reset).
pub(crate) const OFFLINE_CONFIRM: u32 = 3;

pub(crate) fn offline_evidence(e: &anyhow::Error) -> OfflineEvidence {
    let m = format!("{e:#}");
    if m.contains("offline or no token") || m.contains("Can not find channel") {
        return OfflineEvidence::Strong;
    }
    if crate::gate::classify_error(e, false) == crate::gate::Failure::Offline {
        OfflineEvidence::Http404
    } else {
        OfflineEvidence::None
    }
}

pub(crate) fn offline_weight(evidence: OfflineEvidence) -> u32 {
    match evidence {
        OfflineEvidence::Strong => 2,
        OfflineEvidence::Http404 => 1,
        OfflineEvidence::None => 0,
    }
}

pub(crate) fn offline_streak_update(streak: u32, evidence: OfflineEvidence) -> u32 {
    streak.saturating_add(offline_weight(evidence))
}

pub(crate) fn offline_confirms(streak: u32) -> bool {
    streak >= OFFLINE_CONFIRM
}

/// Network-class failure (the network is down, not the stream): gate's Network class
/// (HTTP 5xx, DNS/connection words) widened to ureq's compact forms ("TimedOut").
fn is_network_error(e: &anyhow::Error) -> bool {
    if crate::gate::classify_error(e, false) == crate::gate::Failure::Network {
        return true;
    }
    let low = format!("{e:#}").to_ascii_lowercase();
    ["timed out", "timeout", "timedout", "dns", "connection", "network", "unreachable", "broken pipe"]
        .iter()
        .any(|n| low.contains(n))
}

/// Refresh cadence floor: a refresh that fails instantly must not spin the loop.
const REFRESH_MIN_WAIT_MS: u64 = 200;

/// Sleep until the next refresh is due `interval_ms` after the previous refresh STARTED
/// (network work counts toward the interval instead of adding a full sleep after it).
fn cadence_sleep(interval_ms: u64, since_start: Option<Duration>) -> Duration {
    let interval = Duration::from_millis(interval_ms);
    match since_start {
        None => interval,
        Some(elapsed) => interval.saturating_sub(elapsed).max(Duration::from_millis(REFRESH_MIN_WAIT_MS)),
    }
}

/// Switch and stop both advance the epoch. Test it under the same lock as the wait
/// so a change just before entering the backoff cannot lose its notification.
fn wait_for_retry(state: std::sync::MutexGuard<'_, State>, wake: &std::sync::Condvar, epoch: u64, delay: Duration) -> bool {
    let (g, _) = wake.wait_timeout_while(state, delay, |g| g.epoch == epoch).unwrap();
    g.epoch == epoch
}

fn refresher(mut tw: Twitch, st: Arc<Mutex<State>>, wake: Arc<std::sync::Condvar>, log: Log, guard_codec: bool) {
    // Start of the last mid-stream refresh's network work (cadence deadline).
    let mut cycle_start: Option<Instant> = None;
    'refresh: loop {
        let init = {
            // Idle, failed or waiting for the decoder to restart: no periodic wakeups.
            let mut g = wake.wait_while(st.lock().unwrap(), |g| {
                g.want.is_none() && (g.session.is_none() || g.codec_flipped)
            }).unwrap();
            tw.auth.clone_from(&g.auth);
            if let Some((from, len)) = g.fake_break.take() {
                // A simulated midroll is one wall-clock interval across
                // decoder restarts, just like the broadcast it represents.
                let start = Instant::now() + from;
                g.fake_window = Some((start, start + len));
            }
            g.want.take().map(|login| (login, g.epoch, g.max_height, g.fake_window, g.fake_stuck, g.fake_error, g.allow_repeats))
        };
        if let Some((login, want_epoch, max_height, fake_break, fake_stuck, fake_error, allow_repeats)) = init {
            let mut s = LiveSession::new(&tw, &login, max_height);
            s.guard_codec = guard_codec;
            // Same-login restart (1440p break down/up-switch): restore the
            // pre-break backup pool instead of resolving fresh mid-break.
            // Clone (do not take): the pool must survive multiple restarts
            // (down-switch then up-switch then down again) — taking it left
            // every later restart pool-less.
            {
                let mut g = st.lock().unwrap();
                if g.epoch != want_epoch { continue 'refresh; }
                g.restore_backups(&mut s);
            }
            s.fake_break = fake_break;
            let now = Instant::now();
            s.main.fake_stuck = fake_stuck.map(|(from, len)| (now + from, now + from + len));
            s.main.fake_error = fake_error.map(|at| now + at);
            s.timeline.allow_repeats = allow_repeats;
            // Bounded retry of the FIRST refresh: a transient GQL/usher
            // reset (connection reset by peer) must not end playback —
            // retry the same session up to 3 times with backoff before
            // declaring failure. Offline evidence must CONFIRM (weighted
            // streak, see offline_evidence) before the session is declared
            // offline; a single transient 404 latches nothing.
            let mut init_streak = 0u32;
            let init_result = {
                let mut attempt = 0u32;
                loop {
                    let mut early = false;
                    cycle_start = Some(Instant::now());
                    match s.refresh_with_main(&tw, |main, timeline| {
                        publish_clean_main(&st, want_epoch, 0, Some(&login), main, timeline);
                        early = true;
                    }) {
                        Ok(()) => break Ok(early),
                        Err(e) => {
                            attempt += 1;
                            init_streak = offline_streak_update(init_streak, offline_evidence(&e));
                            if attempt >= 3 || offline_confirms(init_streak) || e.to_string() == crate::gate::ACCOUNT_AUTH_EXPIRED {
                                break Err(e);
                            }
                            log(&format!("session {login}: init refresh attempt {attempt} failed ({e:#}); retrying"));
                            if !wait_for_retry(st.lock().unwrap(), &wake, want_epoch, Duration::from_millis(400 * attempt as u64)) {
                                continue 'refresh;
                            }
                        }
                    }
                }
            };
            match init_result {
                Ok(early) => {
                    log(&format!("session {login}: main {} {}, backup {}, [{}]", s.main.way.player_type, s.main.quality, s.backup_quality(), s.timeline.sketch()));
                    let playlist = (!early && !s.timeline.segments().is_empty()).then(|| Arc::from(s.timeline.render_for_decoder(s.main.playing_high)));
                    let status = session_status(&s);
                    let mut g = st.lock().unwrap();
                    if g.epoch == want_epoch && g.want.is_none() {
                        if let Some(playlist) = playlist {
                            g.publish_playlist(s.timeline.stats.main + s.timeline.stats.backup, playlist);
                        }
                        if !early {
                            g.publish_envelope(&s.main);
                        }
                        g.last_status = Some(status);
                        g.finish_refresh(s, tw.auth.as_deref());
                        g.error = None;
                        g.offline_streak = 0;
                        g.network_down = false;
                    }
                }
                Err(e) => {
                    log(&format!("session {login} failed: {e:#}"));
                    let mut g = st.lock().unwrap();
                    if g.epoch == want_epoch && g.want.is_none() {
                        if e.to_string() == crate::gate::ACCOUNT_AUTH_EXPIRED {
                            if !g.reject_expired_auth(want_epoch, tw.auth.as_deref()) {
                                g.want = Some(login);
                            }
                        } else {
                            g.offline = offline_confirms(init_streak);
                            g.offline_streak = init_streak;
                            g.network_down = is_network_error(&e);
                            g.error = Some(format!("{login}: {e:#}"));
                        }
                    }
                }
            }
        }
        // Inter-refresh wait: 1.9s steady-state, 1.0s in a break (Neon #10:
        // halves break detection/splice latency). Wakes instantly on switch.
        // The interval runs from the previous refresh's START, so network
        // work counts toward it instead of adding a full sleep after it.
        {
            let g = st.lock().unwrap();
            if g.session.is_none() || g.want.is_some() {
                continue;
            }
            let wait_ms = if g.in_break { 1000 } else { 1900 };
            let sleep_for = cadence_sleep(wait_ms, cycle_start.map(|t| t.elapsed()));
            let (g, _) = wake.wait_timeout_while(g, sleep_for, |g| g.session.is_some() && g.want.is_none()).unwrap();
            if g.session.is_none() || g.want.is_some() {
                continue;
            }
        }
        // Refresh outside the lock (network), then publish.
        let (mut taken, lent_at, floor) = {
            let mut g = st.lock().unwrap();
            g.remember_clean_backups();
            (g.session.take(), g.epoch, g.replay_floor)
        };
        let mut playlist = None;
        let mut status = None;
        let mut early = false;
        if let Some(s) = taken.as_mut() {
            let before = s.timeline.stats;
            cycle_start = Some(Instant::now());
            let previous_trial = s.fresh_status();
            let r = s.refresh_with_main(&tw, |main, timeline| {
                publish_clean_main(&st, lent_at, floor, None, main, timeline);
                early = true;
            });
            if previous_trial != s.fresh_status() {
                log(&format!("break: fresh live feed {}", s.fresh_status()));
            }
            let refresh_ok = r.is_ok();
            let after = s.timeline.stats;
            // Every change to the served window appends a segment and advances these counters.
            if !early && (before.main != after.main || before.backup != after.backup) {
                playlist = Some(Arc::from(s.timeline.render_since(s.main.playing_high, floor)));
            }
            match r {
                Err(e) if e.to_string() == crate::gate::ACCOUNT_AUTH_EXPIRED => {
                    let mut g = st.lock().unwrap();
                    if g.reject_expired_auth(lent_at, tw.auth.as_deref()) {
                        // Keep the last playlist available until the player consumes the error.
                        continue;
                    }
                }
                Err(e) => {
                    // Record the failure's class before deciding anything: offline
                    // evidence only latches once CONFIRMED (a single transient 404
                    // must not eject a live viewer); a network-class failure marks
                    // the proxy silent-by-outage so the watchdog never reads Ended.
                    let evidence = offline_evidence(&e);
                    let weight = offline_weight(evidence);
                    let network = is_network_error(&e);
                    let streak_now = {
                        let mut g = st.lock().unwrap();
                        if g.epoch == lent_at && g.want.is_none() {
                            // Sticky until a successful refresh: a non-network error
                            // right after an outage must not clear the mark and let
                            // the watchdog read the aged silence as Ended before
                            // offline evidence has confirmed or a success landed.
                            if network {
                                g.network_down = true;
                            }
                            if weight > 0 {
                                g.offline_streak = offline_streak_update(g.offline_streak, evidence);
                                if offline_confirms(g.offline_streak) {
                                    g.offline = true;
                                }
                            }
                            g.offline_streak
                        } else {
                            0
                        }
                    };
                    log(&format!(
                        "refresh failed: {e:#}{}",
                        if weight > 0 { format!(" (offline evidence {evidence:?}, streak {streak_now})") } else { String::new() }
                    ));
                }
                Ok(()) if after.main != before.main || after.backup != before.backup || after.ads_dropped != before.ads_dropped || after.repeats != before.repeats => {
                    log(&format!(
                        "[{}]{} main={} backup={} ads={} starved={} breaks={} repeats={} ads_played={} ads_replayed={}",
                        s.timeline.sketch(),
                        if s.timeline.in_break() { " BREAK" } else { "" },
                        after.main,
                        after.backup,
                        after.ads_dropped,
                        after.starved,
                        after.breaks,
                        after.repeats,
                        after.ads_played,
                        after.ads_replayed
                    ));
                    // While waiting for clean video, say what every polled
                    // backup way last brought (throttled to the 1st, 11th, ...
                    // starved refresh) so an "ads got through" report can be
                    // diagnosed from app.log alone, without the tokened /status.
                    let starved = s.starved_refreshes();
                    if s.timeline.in_break() && starved % 10 == 1 && after.ads_dropped > before.ads_dropped {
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
            if refresh_ok {
                // A successful refresh clears unconfirmed evidence and the outage mark.
                let mut g = st.lock().unwrap();
                if g.epoch == lent_at && g.want.is_none() {
                    g.offline_streak = 0;
                    g.network_down = false;
                }
            }
            status = Some(session_status(s));
        }
        let mut g = st.lock().unwrap();
        if g.session.is_none() && g.want.is_none() && g.epoch == lent_at {
            if let Some(s) = taken {
                if let Some(playlist) = playlist {
                    g.publish_rendered(&s.timeline, s.main.playing_high, floor, playlist);
                }
                // Republish the envelope every refresh: an in-session
                // re-resolve can change the pick (1440p HEVC <-> 1080p H.264)
                // and a stale master would strand the TV decoder.
                if !early {
                    g.publish_envelope(&s.main);
                }
                g.last_status = status;
                g.finish_refresh(s, tw.auth.as_deref());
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

fn lock_serving_state(st: &Mutex<State>) -> std::io::Result<std::sync::MutexGuard<'_, State>> {
    // A request can stop safely here. A poisoned state may contain a partially published session.
    st.lock().map_err(|_| std::io::Error::other("proxy state lock poisoned"))
}

fn vod_playlist(st: &Mutex<State>, epoch: Option<u64>, fetch: impl FnOnce(&str) -> anyhow::Result<String>) -> anyhow::Result<Option<Arc<str>>> {
    // A recording grows; refresh it at the next expiry instead of on every player poll.
    const VOD_CACHE_TTL: Duration = Duration::from_secs(30);
    let (fetch_lock, epoch) = {
        let g = lock_serving_state(st)?;
        if epoch.is_some_and(|n| n != g.vod_epoch) {
            return Ok(None);
        }
        (g.vod_fetch.clone(), g.vod_epoch)
    };
    let _fetching = fetch_lock.lock().unwrap_or_else(|e| e.into_inner());
    let src = {
        let g = lock_serving_state(st)?;
        if g.vod_epoch != epoch { return Ok(None); }
        if let Some((at, body)) = &g.vod_cache {
            if at.elapsed() < VOD_CACHE_TTL {
                return Ok(Some(body.clone()));
            }
        }
        g.vod.clone()
    };
    let (body, recording) = crate::hls::past_broadcast(&fetch(&src)?, &src);
    let body: Arc<str> = body.into();
    let mut g = lock_serving_state(st)?;
    if g.vod_epoch == epoch {
        g.vod_recording = recording;
        g.vod_cache = Some((Instant::now(), body.clone()));
    }
    Ok(Some(body))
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
        let token_ok = if path.starts_with("/status") || path.starts_with("/debug/") {
            let g = lock_serving_state(st)?;
            query.split('&').filter_map(|kv| kv.strip_prefix("t=")).any(|token| token == g.api_token)
        } else {
            false
        };
        let (status, ctype, body): (_, _, Arc<str>) = if path.starts_with("/master.m3u8") {
            // One variant, declared as the main stream's so the decoder is set up for it (the backup's 360p fits
            // inside the same envelope); until it is known, 1080p60 H.264. Twitch's 1440p is HEVC: declared as
            // H.264 the TV's player fails at once ("Playing error").
            let inf = lock_serving_state(st)?.inf.clone();
            let inf = if inf.is_empty() { "BANDWIDTH=8000000,RESOLUTION=1920x1080,CODECS=\"avc1.4D401F,mp4a.40.2\",FRAME-RATE=60.000".to_string() } else { inf };
            let b = format!("#EXTM3U\n#EXT-X-STREAM-INF:{inf}\nhttp://127.0.0.1:{port}/live.m3u8\n");
            ("200 OK", "application/vnd.apple.mpegurl", b.into())
        } else if path == "/break.m3u8" {
            let mut g = lock_serving_state(st)?;
            g.expire_replay(Instant::now());
            let replay = g.replay.as_ref().filter(|r| query.strip_prefix("k=") == Some(r.key.as_str()));
            match replay.and_then(|r| r.body.clone()) {
                Some(body) => ("200 OK", "application/vnd.apple.mpegurl", body),
                None => ("410 Gone", "text/plain", "Replay expired\n".into()),
            }
        } else if path.starts_with("/vod.m3u8") {
            let epoch = query.split('&').find_map(|kv| kv.strip_prefix("n=")).map(|n| n.parse::<u64>());
            let result = match epoch.transpose() {
                Ok(epoch) => vod_playlist(st, epoch, |src| crate::http::get_text(agent, src)),
                Err(_) => Ok(None),
            };
            match result {
                Ok(Some(body)) => ("200 OK", "application/vnd.apple.mpegurl", body),
                Ok(None) => ("410 Gone", "text/plain", "VOD selection expired\n".into()),
                Err(e) => ("502 Bad Gateway", "text/plain", format!("{e:#}\n").into()),
            }
        } else if path.starts_with("/live.m3u8") {
            let mut g = lock_serving_state(st)?;
            g.requests += 1;
            if g.playlist.is_empty() {
                ("503 Service Unavailable", "text/plain", "starting\n".into())
            } else {
                ("200 OK", "application/vnd.apple.mpegurl", g.playlist.clone())
            }
        } else if path.starts_with("/status") && token_ok {
            ("200 OK", "application/json", status_body(st)?)
        } else if path.starts_with("/debug/log") && token_ok {
            let f = lock_serving_state(st)?.debug_log.clone();
            match f {
                Some(f) => ("200 OK", "text/plain; charset=utf-8", f().into()),
                None => ("404 Not Found", "text/plain", "not found\n".into()),
            }
        } else if path.starts_with("/debug/status") && token_ok {
            let f = lock_serving_state(st)?.debug_status.clone();
            match f {
                Some(f) => ("200 OK", "application/json", f().into()),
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
        g.vod_epoch += 1;
        g.vod_cache = None;
        g.vod_fetch = Arc::new(Mutex::new(()));
        g.vod_recording = false;
        g.requests += 1;
        format!("http://127.0.0.1:{}/vod.m3u8?n={}", self.port, g.vod_epoch)
    }

    /// The current VOD was still recording when fetched (its end was added).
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
    fn replay_polls_follow_the_recording_and_survive_only_one_bad_refresh() {
        use super::{Duration, Instant, Replay, ReplayPolls, ReplayStatus};
        use crate::break_vod::{Poll, Window};
        let mut polls = ReplayPolls::default();
        let mut r = Replay::new("test".into());
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let window = |last, interval_ms| Ok(Some(Poll::Advanced(Window { last, interval_ms, text: last.to_string() })));
        assert_eq!(polls.accept(&mut r, window(5, 10_000), at(0)), 5000);
        assert_eq!(polls.accept(&mut r, Ok(Some(Poll::Unchanged)), at(5)), 5000);
        assert_eq!(polls.accept(&mut r, window(6, 10_000), at(10)), 10_000);
        assert_eq!(polls.accept(&mut r, Ok(None), at(20)), 1000);
        assert_eq!(r.body.as_deref(), Some("6"));
        assert_eq!(polls.accept(&mut r, window(7, 2000), at(21)), 2000);
        assert_eq!(r.body.as_deref(), Some("7"));
        assert_eq!(polls.accept(&mut r, Err(anyhow::anyhow!("network")), at(23)), 1000);
        assert_eq!(r.status, ReplayStatus::Ready);
        polls.accept(&mut r, Ok(None), at(24));
        assert_eq!(r.status, ReplayStatus::Unavailable);
        assert!(r.body.is_none());

        let mut initial = Replay::new("initial".into());
        ReplayPolls::default().accept(&mut initial, Ok(None), start);
        assert_eq!(initial.status, ReplayStatus::Unavailable);
        let mut r = Replay::new("stale".into());
        polls.accept(&mut r, window(10, 10_000), at(0));
        polls.accept(&mut r, Ok(Some(Poll::Unchanged)), at(25));
        assert_eq!(r.issue, Some("stale_recording"));
    }

    #[test]
    fn playing_replay_waits_for_three_contiguous_main_segments_and_has_a_hard_deadline() {
        use super::{Duration, Instant, Mutex, Replay, ReplayStatus, update_replay};
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let mut session = crate::live::LiveSession::new(&tw, "test", 1080);
        let seg = |name: &str, title: &str| crate::hls::parse_media(
            &format!("#EXTINF:2,{title}\n{name}.ts"), "https://example.test/main.m3u8", "").segments;
        let mut state = State::new(1080);
        state.in_break = true;
        let ready = || Replay { status: ReplayStatus::Ready, body: Some("cached".into()),
            claimed: true, ..Replay::new("key".into()) };
        state.replay = Some(ready());
        session.timeline.push(&seg("ad", "ad"), &seg("backup", "live"), "live");
        state.publish_playlist(1, "backup".into());
        state.replay_floor = 1;
        state.publish_break(&session);
        let st = Mutex::new(state);
        for index in 1..=3 {
            session.timeline.push(&seg(&format!("main{index}"), "live"), &[], "live");
            super::publish_clean_main(&st, 0, if index == 1 { 0 } else { 1 }, None, &session.main, &session.timeline);
            let mut g = st.lock().unwrap();
            assert!(!g.playlist.contains("backup.ts"));
            assert!(g.playlist.contains("main1.ts"));
            assert!(!g.in_break);
            assert_eq!(g.replay.is_some(), index < 3);
            g.publish_break(&session);
            assert_eq!(g.replay.is_some(), index < 3);
            if index == 1 {
                let mut bounded = State::new(1080);
                bounded.replay = Some(ready());
                bounded.handoff_replay(&session.timeline);
                let at = bounded.replay.as_ref().unwrap().returning.unwrap();
                bounded.expire_replay(at + Duration::from_secs(5));
                assert!(bounded.replay.is_some());
                bounded.expire_replay(at + Duration::from_secs(6));
                assert!(bounded.replay.is_none());
                bounded.replay = Some(Replay { claimed: false, ..ready() });
                bounded.handoff_replay(&session.timeline);
                assert!(bounded.replay.is_none());
                drop(g);
                assert!(update_replay(&st, "key", |_| {}));
            }
        }
        assert!(!update_replay(&st, "key", |_| panic!("late writer")));
        for offline in [true, false] {
            let mut g = st.lock().unwrap();
            g.in_break = true;
            g.replay = Some(ready());
            g.offline = offline;
            g.error = (!offline).then(|| "terminal".into());
            g.expire_replay(Instant::now());
            assert!(g.replay.is_none());
        }
    }

    #[test]
    fn codec_restart_retires_advancing_replay_and_rejects_its_late_writer() {
        use super::{Instant, Mutex, Replay, ReplayStatus, update_replay};
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let mut s = crate::live::LiveSession::new(&tw, "test", 1440);
        let mut state = State::new(1440);
        state.in_break = true;
        state.last_ad_at = Some(Instant::now());
        state.replay = Some(Replay { claimed: true, status: ReplayStatus::Ready,
            body: Some("playing".into()), edge: Some((12, Instant::now())), ..Replay::new("old".into()) });
        state.publish_envelope(&s.main);
        assert!(state.replay.is_some());
        s.main.codec_flipped = true;
        state.publish_envelope(&s.main);
        assert!(state.codec_flipped && state.replay.is_none());
        let st = Mutex::new(state);
        assert!(!update_replay(&st, "old", |_| panic!("stale recording")));
        let mut g = st.lock().unwrap();
        g.reset_live(Some("test".into()));
        g.publish_playlist(1, "new video".into());
        assert!(!g.codec_flipped && !g.in_break && g.playlist_seq == 1);
    }

    #[test]
    fn replay_survives_cached_bursts_and_ad_silence_then_rearms_after_a_handoff() {
        use super::{Duration, Instant, Mutex, Replay, ReplayStatus, update_replay};
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let mut s = crate::live::LiveSession::new(&tw, "test", 1080);
        let ad = crate::hls::parse_media("#EXTINF:2,ad\nad.ts", "https://example.test/main.m3u8", "").segments;
        s.timeline.push(&ad, &[], "live");
        s.last_ad_at = Some(Instant::now() - Duration::from_secs(16));
        let mut state = State::new(1080);
        state.publish_break(&s);
        state.replay = Some(Replay { claimed: true, status: ReplayStatus::Ready,
            body: Some("current".into()), edge: Some((12, Instant::now())), ..Replay::new("valid".into()) });
        let backup = |index| crate::hls::parse_media(&format!("#EXTINF:2,live\n{index}.ts"),
            "https://example.test/backup.m3u8", "").segments;
        for i in 1..=3 {
            s.timeline.push(&[], &backup(i), "live");
        }
        let st = Mutex::new(state);
        assert!(update_replay(&st, "valid", |r| {
            r.publish(crate::break_vod::Window { last: 13, text: "new".into(), interval_ms: 10_000 }, Instant::now());
        }));
        let mut g = st.lock().unwrap();
        g.publish_playlist(3, "joined".into());
        g.publish_break(&s);
        g.publish_break(&s);
        assert_eq!(g.replay.as_ref().unwrap().live_polls, 1);
        g.last_publish = Some(Instant::now() - Duration::from_secs(5));
        s.timeline.push(&[], &backup(4), "live");
        g.publish_playlist(4, "isolated".into());
        g.publish_break(&s);
        assert_eq!(g.replay.as_ref().unwrap().body.as_deref(), Some("new"));
        s.timeline.push(&[], &backup(5), "live");
        g.publish_playlist(5, "sustained".into());
        g.publish_break(&s);
        // The third-last backup segment predates the gap.
        assert_eq!(g.replay.as_ref().unwrap().live_segments, 2);
        s.timeline.push(&[], &backup(6), "live");
        g.publish_playlist(6, "ready".into());
        g.publish_break(&s);
        assert!(g.replay.is_none());
        drop(g);
        assert!(!update_replay(&st, "valid", |_| panic!("expired writer")));
    }

    #[test]
    fn withheld_backup_does_not_boot_or_advance_a_high_decoder() {
        let mut g = State::new(1440);
        let generation = g.generation;
        g.publish_playlist(2, "".into());
        assert_eq!((g.generation, g.playlist_seq), (generation, 0));
        g.publish_playlist(3, "hevc".into());
        g.publish_playlist(4, "".into());
        assert_eq!(g.playlist.as_ref(), "hevc");
        assert_eq!((g.generation, g.playlist_seq), (generation + 1, 3));
        assert!(g.last_publish.is_some());
    }

    #[test]
    fn transient_recording_failure_rearms_once_only_while_starved() {
        use super::{Duration, Instant, Replay};
        let mut g = State::new(1080);
        g.in_break = true;
        let mut r = Replay::new("a".into());
        for issue in ["decoder", "recording_restricted", "stale_recording"] {
            r.disable(issue);
            assert!(r.retry_at.is_none());
        }
        r.disable("no_current_recording");
        let due = r.retry_at.unwrap();
        assert!(due > Instant::now() + Duration::from_secs(35));
        g.replay = Some(r);
        g.expire_replay(due);
        assert!(g.replay.is_some());
        g.last_ad_at = Some(due - Duration::from_secs(1));
        g.expire_replay(due - Duration::from_millis(1));
        assert!(g.replay.is_some());
        g.network_down = true;
        g.expire_replay(due);
        assert!(g.replay.is_some());
        g.network_down = false;
        g.expire_replay(due);
        assert!(g.replay.is_none());
        let mut second = Replay::new("b".into());
        second.disable("playlist_network");
        g.replay = Some(second);
        g.expire_replay(due);
        assert!(g.replay.is_some());
        g.reset_live(None);
        assert!(!g.replay_retried);
    }

    #[test]
    fn backup_gap_prepares_early_but_recovered_video_prevents_claim() {
        use super::{BreakPicture, Duration, Instant, Replay, ReplayStatus};
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let proxy = Proxy::start_for_player(tw, 0, 1080, Arc::new(|_| {})).unwrap();
        let at = Instant::now();
        {
            let mut g = proxy.state.lock().unwrap();
            g.in_break = true;
            g.last_ad_at = Some(at);
            g.break_picture = BreakPicture::Backup;
            g.last_publish = Some(at);
            assert!(!g.prepare_replay_at(at + Duration::from_millis(2499)));
            assert!(g.prepare_replay_at(at + Duration::from_millis(2500)));
            assert_eq!(g.picture_at(at + Duration::from_secs(3)), BreakPicture::Backup);
            assert_eq!(g.picture_at(at + Duration::from_secs(4)), BreakPicture::Waiting);
            assert!(!g.prepare_replay_at(at + Duration::from_secs(16)));
            g.replay = Some(Replay { status: ReplayStatus::Ready, body: Some("prepared".into()), ..Replay::new("test".into()) });
        }
        assert!(proxy.replay_url().is_none());
        {
            let mut g = proxy.state.lock().unwrap();
            assert!(!g.replay.as_ref().unwrap().claimed);
            assert_eq!(g.replay_floor, 0);
            g.playlist_seq = 27;
            g.last_publish = Some(at - Duration::from_secs(5));
        }
        assert!(proxy.replay_url().is_some());
        let mut g = proxy.state.lock().unwrap();
        assert_eq!(g.replay_floor, 27);
        g.reset_live(None);
        assert_eq!(g.replay_floor, 0);
    }

    #[test]
    fn replay_is_scoped_to_one_break_and_only_moves_forward() {
        use super::{Duration, Instant, Replay, ReplayStatus, update_replay};
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let proxy = Proxy::start_for_player(tw, 0, 1080, Arc::new(|_| {})).unwrap();
        let now = Instant::now();
        let arm = |key: &str| {
            let mut g = proxy.state.lock().unwrap();
            g.in_break = true;
            g.last_ad_at = Some(now);
            g.replay = Some(Replay::new(key.into()));
        };
        let publish = |key: &str, last: u64, seconds| update_replay(&proxy.state, key, |r| {
            r.publish(crate::break_vod::Window { last, text: format!("window {last}"), interval_ms: 10_000 }, now + Duration::from_secs(seconds));
        });
        arm("one");
        assert!(publish("one", 12, 0));
        assert!(publish("one", 11, 5));
        assert_eq!(http_get(proxy.port, "/break.m3u8?k=one"), (200, "window 12".into()));
        assert_eq!(http_get(proxy.port, "/break.m3u8").0, 410);
        assert_eq!(http_get(proxy.port, "/live.m3u8").0, 503);
        assert!(publish("one", 13, 10));
        assert!(!publish("one", 13, 35));
        assert!(!publish("one", 14, 36));
        assert_eq!(proxy.playback_state().replay, ReplayStatus::Unavailable);
        arm("two");
        assert!(!publish("one", 15, 37));
        assert!(publish("two", 22, 38));
        assert_eq!(http_get(proxy.port, "/break.m3u8?k=one").0, 410);
        proxy.set_auth(Some("test".into()));
        assert!(!publish("two", 23, 39));
        assert_eq!(http_get(proxy.port, "/break.m3u8?k=two").0, 410);
        arm("three");
        proxy.stop();
        assert!(!publish("three", 24, 40));
        assert_eq!(proxy.playback_state().replay, ReplayStatus::Idle);
    }

    /// Opt-in integration exercise. No account or TV. A synthetic break holds
    /// the loopback window open while a real guest recording advances.
    #[test]
    #[ignore = "requires a live OT_RECORDING_TEST_CHANNEL and ffmpeg"]
    fn guest_recording_decodes_and_advances_during_simulated_break() {
        use super::{Duration, Instant, ReplayStatus};
        let login = std::env::var("OT_RECORDING_TEST_CHANNEL").unwrap();
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let proxy = Proxy::start_for_player(tw, 0, 1080, Arc::new(|_| {})).unwrap();
        let start = Instant::now();
        let mut first = None;
        loop {
            {
                let mut g = proxy.state.lock().unwrap();
                g.in_break = true;
                g.last_ad_at = Some(Instant::now());
            }
            proxy.request_replay(&login);
            assert_ne!(proxy.playback_state().replay, ReplayStatus::Unavailable);
            assert!(start.elapsed().as_secs() < 38, "no advancing recording");
            if let Some(url) = proxy.replay_url() {
                let path = url.split_once(&format!(":{}", proxy.port)).unwrap().1;
                let (code, body) = http_get(proxy.port, path);
                assert_eq!(code, 200);
                let p = crate::hls::parse_media(&body, &url, "");
                assert_eq!(p.segments.len(), 4);
                if let Some(seq) = first {
                    if p.media_sequence > seq {
                        println!("recording moved forward by {} segment(s)", p.media_sequence - seq);
                        proxy.stop();
                        assert_eq!(http_get(proxy.port, path).0, 410);
                        break;
                    }
                } else {
                    first = Some(p.media_sequence);
                    let output = std::process::Command::new("ffmpeg")
                        .args(["-v","error","-nostdin","-rw_timeout","6000000","-i",&url,"-map","0:v:0",
                            "-map","0:a:0","-t","1","-progress","pipe:1","-f","null","-"])
                        .output().unwrap();
                    // Never print ffmpeg diagnostics, which can include signed CDN URLs.
                    let decoded = String::from_utf8_lossy(&output.stdout).lines().filter_map(|s|
                        s.strip_prefix("frame=")?.trim().parse::<usize>().ok()).max().unwrap_or(0);
                    assert!(output.status.success() && decoded > 0, "recording failed to decode");
                    println!("decoded {decoded} video frames with audio from the loopback recording");
                }
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    #[test]
    fn concurrent_vod_requests_share_a_single_refresh() {
        use std::sync::{Barrier, Mutex, atomic::{AtomicUsize, Ordering}};
        let state = Mutex::new(State::new(720));
        state.lock().unwrap().vod = "https://example.test/archive/index.m3u8".into();
        let start = Barrier::new(4);
        let calls = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..4).map(|_| scope.spawn(|| {
                start.wait();
                super::vod_playlist(&state, Some(0), |_| {
                    calls.fetch_add(1, Ordering::Relaxed);
                    std::thread::sleep(std::time::Duration::from_millis(30));
                    Ok("#EXTM3U\nfirst.ts\n#EXT-X-ENDLIST\n".into())
                }).unwrap().unwrap()
            })).collect();
            let bodies: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
            assert!(bodies.iter().all(|body| Arc::ptr_eq(body, &bodies[0])));
        });
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn superseded_vod_fetch_cannot_overwrite_the_current_cache() {
        let proxy = Proxy { state: Arc::new(std::sync::Mutex::new(State::new(720))), wake: Arc::new(std::sync::Condvar::new()), port: 0 };
        let old = "https://example.test/old/index.m3u8";
        for next in ["https://example.test/new/index.m3u8", old] {
            proxy.vod_url(old);
            let old_body = super::vod_playlist(&proxy.state, None, |src| {
                assert_eq!(src, old);
                proxy.vod_url(next);
                super::vod_playlist(&proxy.state, None, |src| {
                    assert_eq!(src, next);
                    Ok("#EXTM3U\nnew.ts\n#EXT-X-ENDLIST\n".into())
                }).unwrap();
                Ok("#EXTM3U\nold.ts\n".into())
            }).unwrap().unwrap();
            assert!(old_body.contains("/old/old.ts"));
            assert!(!proxy.vod_recording());
            let current = super::vod_playlist(&proxy.state, None, |_| panic!("current playlist should be cached")).unwrap().unwrap();
            assert!(current.contains("new.ts"));
            assert!(!current.contains("old.ts"));
        }
    }

    #[test]
    fn delayed_request_for_old_vod_url_is_gone() {
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let proxy = Proxy::start(tw, 0, 720, Arc::new(|_| {})).unwrap();
        let old = proxy.vod_url("http://127.0.0.1:1/old");
        proxy.vod_url("http://127.0.0.1:1/new");
        let path = old.split_once("/vod.m3u8").unwrap().1;
        let (status, _) = http_get(proxy.port, &format!("/vod.m3u8{path}"));
        assert_eq!(status, 410);
        assert_eq!(http_get(proxy.port, "/vod.m3u8?n=invalid").0, 410);
    }

    #[test]
    fn ad_only_polls_never_reach_the_player_and_clean_video_recovers() {
        use super::{BreakPicture, Duration, Instant};
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let mut session = crate::live::LiveSession::new(&tw, "test", 1080);
        let proxy = Proxy::start_for_player(tw, 0, 1080, Arc::new(|_| {})).unwrap();
        let media = |body| crate::hls::parse_media(body, "https://example.test/media.m3u8", "twitch-stitched-ad").segments;
        let ad = media("#EXT-X-CUE-OUT:30\n#EXT-X-MAP:URI=\"commercial-init.mp4\"\n#EXTINF:2,live\ncommercial.mp4\n");
        let clean = media("#EXT-X-MAP:URI=\"picture-init.mp4\"\n#EXTINF:2,live\nbackup.mp4\n");
        let publish = |s: &crate::live::LiveSession| {
            let mut g = proxy.state.lock().unwrap();
            let seq = s.timeline.stats.main + s.timeline.stats.backup;
            if seq > g.playlist_seq {
                g.publish_playlist(seq, Arc::from(s.timeline.render()));
            }
            g.publish_break(s);
        };
        session.timeline.push(&ad, &ad, "live");
        session.last_ad_at = Some(Instant::now());
        publish(&session);
        let snapshot = proxy.playback_state();
        assert_eq!(snapshot.break_picture, BreakPicture::Waiting);
        assert!(snapshot.break_advancing);
        assert_eq!(http_get(proxy.port, "/live.m3u8").0, 503);
        session.timeline.push(&ad, &clean, "live");
        session.small_backup = true;
        publish(&session);
        let (code, body) = http_get(proxy.port, "/live.m3u8");
        assert_eq!(code, 200);
        assert!(body.contains("backup.mp4") && !body.contains("commercial"));
        let now = Instant::now();
        {
            let g = proxy.state.lock().unwrap();
            assert_eq!(g.picture_at(now + Duration::from_secs(1)), BreakPicture::Small);
            assert_eq!(g.picture_at(now + Duration::from_secs(5)), BreakPicture::Waiting);
            assert!(!g.break_advancing(now + Duration::from_secs(20)));
        }
        for _ in 0..320 {
            session.timeline.push(&ad, &ad, "live");
            publish(&session);
        }
        assert_eq!(http_get(proxy.port, "/live.m3u8").1, body);
        session.timeline.push(&media("#EXTINF:2,live\nmain.mp4\n"), &[], "live");
        publish(&session);
        assert_eq!(proxy.playback_state().break_picture, BreakPicture::Off);
        let body = http_get(proxy.port, "/live.m3u8").1;
        assert!(body.contains("main.mp4") && !body.contains("commercial"));
        proxy.stop();
        assert_eq!(proxy.playback_state().break_picture, BreakPicture::Off);
    }

    #[test]
    fn early_publication_updates_status_and_cannot_outlive_a_channel_switch() {
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let mut session = crate::live::LiveSession::new(&tw, "first", 720);
        let segments = crate::hls::parse_media("#EXTM3U\n#EXTINF:2,live\nfirst.ts\n", "https://example.test/master.m3u8", "ads").segments;
        session.timeline.push(&segments, &[], "live");
        let state = std::sync::Mutex::new(State::new(720));
        super::publish_clean_main(&state, 0, 0, Some("first"), &session.main, &session.timeline);
        state.lock().unwrap().requests = 4;
        let status = super::status_body(&state).unwrap();
        let status: serde_json::Value = serde_json::from_str(&status).unwrap();
        assert_eq!(status["requests"], 4);
        assert_eq!(status["generation"], 1);
        assert_eq!(status["playlist_seq"], 1);
        assert_eq!(status["refreshing"], true);

        state.lock().unwrap().reset_live(Some("second".into()));
        super::publish_clean_main(&state, 0, 0, Some("first"), &session.main, &session.timeline);
        let state = state.lock().unwrap();
        assert!(state.playlist.is_empty() && state.last_status.is_none());
        assert_eq!(state.generation, 1);
    }

    #[test]
    fn auth_failure_applies_only_to_the_current_live_session_and_credential() {
        use crate::gate::{classify_error, Failure};
        let mut state = State::new(720);
        state.auth = Some("new-fixture".into());
        assert!(!state.reject_expired_auth(0, Some("old-fixture")));
        state.reset_live(Some("new-channel".into()));
        assert!(!state.reject_expired_auth(0, Some("new-fixture")));
        assert!(!state.reject_expired_auth(1, Some("new-fixture")));
        state.want = None;
        state.offline_streak = 2;
        assert!(state.reject_expired_auth(1, Some("new-fixture")));
        assert_eq!(state.offline_streak, 0);
        assert!(!state.offline);
        let err = anyhow::anyhow!(state.error.unwrap());
        assert_eq!(classify_error(&err, false), Failure::SignInRequired);
    }

    #[test]
    fn poisoned_vod_state_fails_without_fetching_or_panicking_in_the_request() {
        let state = std::sync::Mutex::new(State::new(720));
        let _ = std::panic::catch_unwind(|| {
            let _guard = state.lock().unwrap();
            panic!("poison the fixture lock");
        });
        let error = super::vod_playlist(&state, None, |_| panic!("must not fetch from a poisoned state")).unwrap_err();
        assert_eq!(error.to_string(), "proxy state lock poisoned");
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
    fn retry_wait_is_cancelled_by_switch_and_stop_even_before_waiting() {
        use std::time::Duration;
        let proxy = Proxy { state: Arc::new(std::sync::Mutex::new(State::new(720))), wake: Arc::new(std::sync::Condvar::new()), port: 0 };
        assert!(super::wait_for_retry(proxy.state.lock().unwrap(), &proxy.wake, 0, Duration::ZERO));
        proxy.switch("other");
        assert!(!super::wait_for_retry(proxy.state.lock().unwrap(), &proxy.wake, 0, Duration::from_secs(1)));
        let waiting = proxy.clone();
        // Taking the state lock here lets the test force a change during the wait,
        // without depending on a timing race or a wall-clock threshold.
        let (tx, rx) = std::sync::mpsc::channel();
        let task = std::thread::spawn(move || {
            let g = waiting.state.lock().unwrap();
            tx.send(()).unwrap();
            super::wait_for_retry(g, &waiting.wake, 1, Duration::from_secs(5))
        });
        rx.recv().unwrap();
        proxy.stop();
        assert!(!task.join().unwrap());
    }

    #[test]
    fn restart_pool_learns_late_feeds_but_never_replaces_them_during_a_break() {
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let mut state = State::new(1080);
        let mut session = crate::live::LiveSession::new(&tw, "channel", 1080);
        let mut pool = session.take_backup_pool();
        pool[0].1 = Some("full".into());
        session.restore_backup_pool(pool.clone());
        session.timeline.stats.main = 1;
        state.session = Some(session);
        state.remember_clean_backups();
        assert!(state.backup_pool[1].1.is_none());
        pool[1].1 = Some("small".into());
        state.session.as_mut().unwrap().restore_backup_pool(pool.clone());
        state.remember_clean_backups();
        assert_eq!(state.backup_pool[1].1.as_deref(), Some("small"));
        state.in_break = true;
        pool[1].1 = Some("during-break".into());
        state.session.as_mut().unwrap().restore_backup_pool(pool);
        state.remember_clean_backups();
        assert_eq!(state.backup_pool[1].1.as_deref(), Some("small"));
    }

    #[test]
    fn confirmed_guest_survives_only_one_matching_codec_downshift() {
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let start = || {
            let mut state = State::new(1440);
            let mut session = crate::live::LiveSession::new(&tw, "channel", 1440);
            session.main.playing_high = true;
            session.simulate_trial_picture();
            state.publish_envelope(&session.main);
            state.finish_refresh(session, None);
            assert!(state.downshift.is_some() && state.backup_pool.is_empty());
            // The UI can request the switch while the proxy polls outside the lock.
            state.session.take();
            let proxy = Proxy { state: Arc::new(std::sync::Mutex::new(state)), wake: Arc::new(std::sync::Condvar::new()), port: 0 };
            proxy.set_max_height(1080);
            proxy
        };
        let proxy = start();
        proxy.switch("CHANNEL");
        let mut next = crate::live::LiveSession::new(&tw, "channel", 1080);
        proxy.state.lock().unwrap().restore_backups(&mut next);
        assert_eq!(next.fresh_status(), "active");
        let pool = next.take_backup_pool();
        assert!(pool.iter().any(|(_, url, cursor)| url.as_deref() == Some("fresh") && cursor.next_seq == Some(42)));
        let mut again = crate::live::LiveSession::new(&tw, "channel", 1080);
        proxy.state.lock().unwrap().restore_backups(&mut again);
        assert_eq!(again.fresh_status(), "idle");
        let other = start();
        other.switch("other");
        assert!(other.state.lock().unwrap().downshift.is_none());
        let signed = start();
        signed.switch("channel");
        signed.set_auth(Some("test".into()));
        assert!(signed.state.lock().unwrap().downshift.is_none());
        let stopped = start();
        stopped.stop();
        assert!(stopped.state.lock().unwrap().downshift.is_none());
    }

    #[test]
    fn only_same_channel_restarts_reuse_backups_and_account_changes_expire_vod() {
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let mut state = State::new(1080);
        state.pool_login = "channel".into();
        state.backup_pool = crate::live::LiveSession::new(&tw, "channel", 1080).take_backup_pool();
        let proxy = Proxy { state: Arc::new(std::sync::Mutex::new(state)), wake: Arc::new(std::sync::Condvar::new()), port: 0 };
        proxy.switch("CHANNEL");
        assert!(!proxy.state.lock().unwrap().backup_pool.is_empty());
        proxy.switch("next");
        assert!(proxy.state.lock().unwrap().backup_pool.is_empty());
        proxy.vod_url("https://example.test/vod");
        let epoch = proxy.state.lock().unwrap().vod_epoch;
        proxy.set_auth(Some("new-fixture".into()));
        assert!(super::vod_playlist(&proxy.state, Some(epoch), |_| panic!("stale VOD must not fetch")).unwrap().is_none());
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
            old.last_status = Some(Arc::new(serde_json::json!({"login": "previous_channel"})));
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

    #[test]
    fn offline_evidence_requires_confirmation() {
        use super::{offline_confirms, offline_evidence, offline_streak_update, OfflineEvidence};
        let http404 = anyhow::anyhow!("HTTP 404");
        let strong = anyhow::anyhow!("offline or no token for x (popout/lg_web_tv)");
        let network = anyhow::anyhow!("HTTP 502");
        assert_eq!(offline_evidence(&http404), OfflineEvidence::Http404);
        assert_eq!(offline_evidence(&strong), OfflineEvidence::Strong);
        assert_eq!(offline_evidence(&network), OfflineEvidence::None);
        // The old substring test latched on "HTTP 404" anywhere: a parsed status of
        // 4040 (or a 404 mentioned after a real 502) is not offline evidence.
        assert_eq!(offline_evidence(&anyhow::anyhow!("HTTP 4040")), OfflineEvidence::None);
        assert_eq!(offline_evidence(&anyhow::anyhow!("HTTP 502: see HTTP 404")), OfflineEvidence::None);

        // One transient 404 confirms nothing; the beastyqt pattern (404 every refresh)
        // confirms promptly at the third.
        let mut streak = offline_streak_update(0, OfflineEvidence::Http404);
        assert!(!offline_confirms(streak));
        streak = offline_streak_update(streak, OfflineEvidence::None);
        assert_eq!(streak, 1, "other-class failures neither add nor reset");
        streak = offline_streak_update(streak, OfflineEvidence::Http404);
        assert!(!offline_confirms(streak));
        streak = offline_streak_update(streak, OfflineEvidence::Http404);
        assert!(offline_confirms(streak));

        // Semantic misses weigh double: one alone is not enough, two confirm, and
        // Strong + Http404 confirms.
        let s1 = offline_streak_update(0, OfflineEvidence::Strong);
        assert!(!offline_confirms(s1));
        assert!(offline_confirms(offline_streak_update(s1, OfflineEvidence::Http404)));
        assert!(offline_confirms(offline_streak_update(s1, OfflineEvidence::Strong)));
    }

    #[test]
    fn network_class_errors_are_recognized() {
        use super::is_network_error;
        assert!(is_network_error(&anyhow::anyhow!("HTTP 502")));
        assert!(is_network_error(&anyhow::anyhow!("HTTP 500")));
        assert!(is_network_error(&anyhow::anyhow!("Dns Failed: lookup")));
        assert!(is_network_error(&anyhow::anyhow!("CONNECTION reset by peer")));
        assert!(is_network_error(&anyhow::anyhow!("TimedOut")));
        assert!(!is_network_error(&anyhow::anyhow!("HTTP 404")));
        assert!(!is_network_error(&anyhow::anyhow!("offline or no token for x")));
        assert!(!is_network_error(&anyhow::anyhow!("master without variants")));
    }

    #[test]
    fn cadence_sleep_counts_refresh_work_toward_the_interval() {
        use super::cadence_sleep;
        use std::time::Duration;
        assert_eq!(cadence_sleep(1900, None), Duration::from_millis(1900));
        assert_eq!(cadence_sleep(1900, Some(Duration::from_millis(500))), Duration::from_millis(1400));
        // Work longer than the interval: floor wait, never a spin.
        assert_eq!(cadence_sleep(1900, Some(Duration::from_secs(5))), Duration::from_millis(super::REFRESH_MIN_WAIT_MS));
        assert_eq!(cadence_sleep(1000, Some(Duration::from_millis(999))), Duration::from_millis(super::REFRESH_MIN_WAIT_MS));
    }

    #[test]
    fn switching_clears_offline_streak_and_network_mark() {
        let mut state = State::new(1080);
        state.offline_streak = 2;
        state.network_down = true;
        state.offline = true;
        state.reset_live(Some("next".into()));
        assert_eq!(state.offline_streak, 0);
        assert!(!state.network_down);
        assert!(!state.offline);
    }
}
