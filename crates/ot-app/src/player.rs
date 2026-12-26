//! Live playback for the UI: the proxy's ad-free playlist into the TV's own HLS player (com.webos.media,
//! the default engine). `play(login)` / `stop()`; `tick()` drains the media service's replies.
//! Past broadcasts and clips go straight to the same player (`play_url`: Twitch's VOD playlists carry no ads),
//! with the position, length, seek and end the way Stremio Origin reads them (video_webos.c).

use crate::luna::Luna;
use crate::log;
use std::sync::mpsc::Receiver;
use std::time::Instant;
use ot_core::server::Proxy;

const TAG_OTHER: u64 = 1;
/// The TV's screensaver asking (bolli core/screensaver.ts).
const TAG_SAVER: u64 = 2;
/// The Homebrew Channel's replies, handed to the app (app/update.rs): its configuration, an install's steps.
pub const TAG_HB: u64 = 3;
pub const TAG_UPDATE: u64 = 4;
/// System locale lookup (com.webos.settingsservice/getSystemSettings, localeInfo).
pub const TAG_LOCALE: u64 = 5;
const TAG_LOAD_BIT: u64 = 0x4000_0000;
const TAG_EVENTS_BIT: u64 = 0x8000_0000;
const TAG_SEQ_MASK: u64 = 0x3FFF_FFFF;
const POWER: &str = "luna://com.webos.service.tvpower/power/";

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Phase {
    Idle,
    Loading,
    Playing,
    /// The stream ended (usher no longer finds the channel), or the video reached its end.
    Ended,
    /// The video could not play.
    Failed,
}

#[derive(PartialEq)]
enum Source {
    None,
    Live,
    Video { url: String, hls: bool },
}

pub struct Player {
    luna: Luna,
    replies: Receiver<(u64, String)>,
    /// The Homebrew Channel's replies (TAG_HB, TAG_UPDATE), for the app to take.
    pub hb_replies: Vec<(u64, String)>,
    pub proxy: Proxy,
    app_id: String,
    window_id: Option<String>,
    media_id: Option<String>,
    /// webOS 3/4, where there is no exported window: the picture's plane, and the video data it waits for.
    plane: Option<crate::legacy_plane::Plane>,
    video_info: Option<serde_json::Value>,
    load_seq: u32,
    sub_tok: Option<std::ffi::c_ulong>,
    generation: u64,
    load_sent: Option<Instant>,
    pub phase: Phase,
    pub login: String,
    pub video: String,
    pub first_frame_ms: Option<u128>,
    pub buffering: u32,
    pub seen_time: bool,
    pub last_pos_at: Option<Instant>,
    pub last_event_at: Option<Instant>,
    pub live_fatal: Option<String>,
    pub reloads: u32,
    #[cfg(feature = "debug-log")]
    last_clock_log: Option<Instant>,
    seen_skipped: u64,
    /// A pending catalog lookup has no source until the app accepts its address and content gate.
    source: Source,
    background: bool,
    start_at: f64,
    /// Position and length (s) as the TV reports them.
    pub position: f64,
    pub duration: f64,
    pub paused: bool,
    seek_wait: Option<Instant>,
    pub error: String,
    /// Test hook: the pipeline's own volume at 0.
    pub silent: bool,
    /// A live stream's session is built but the picture waits (Twitch's content gate shows: bolli player.ts
    /// prefetches the session meanwhile); false lets it load.
    pub hold: bool,
}

impl Player {
    pub fn new(luna: Luna, replies: Receiver<(u64, String)>, proxy: Proxy, app_id: &str, window_id: Option<String>) -> Player {
        Player {
            luna,
            hb_replies: Vec::new(),
            replies,
            proxy,
            app_id: app_id.to_string(),
            window_id,
            media_id: None,
            plane: None,
            video_info: None,
            load_seq: 0,
            sub_tok: None,
            generation: 0,
            load_sent: None,
            phase: Phase::Idle,
            login: String::new(),
            video: String::new(),
            first_frame_ms: None,
            buffering: 0,
            seen_time: false,
            last_pos_at: None,
            last_event_at: None,
            live_fatal: None,
            reloads: 0,
            #[cfg(feature = "debug-log")]
            last_clock_log: None,
            seen_skipped: 0,
            source: Source::None,
            background: false,
            start_at: 0.0,
            position: 0.0,
            duration: 0.0,
            paused: false,
            seek_wait: None,
            error: String::new(),
            silent: false,
            hold: false,
        }
    }

    /// Keeps the screensaver away while a picture runs (bolli core/screensaver.ts): LG's screensaver blacks out
    /// everything but a playing video (the chat, the overlay) after a few minutes without a key. Before it comes
    /// the TV asks the apps registered with its power service, and one "no" keeps it away; paused, or with no
    /// video, it comes as usual.
    pub fn keep_screensaver_away(&self) {
        // The power service takes it only from the app's own id (Stremio Origin), which SDL's helper library
        // already holds in this process: the request goes through that library.
        let p = format!(r#"{{"subscribe":true,"clientName":"{}"}}"#, self.app_id);
        if let Err(e) = Luna::helper_call(&format!("{POWER}registerScreenSaverRequest"), &p, TAG_SAVER, true) {
            log(&format!("screensaver: {e}"));
        }
    }

    fn saver_asked(&mut self, payload: &str) {
        let Some(ts) = ot_core::screensaver::active_timestamp(payload) else {
            if payload.contains("\"returnValue\":false") || !payload.contains("\"state\"") {
                log(&format!("screensaver: {}", payload.replace('\n', "")));
            }
            return;
        };
        // Held while a picture is loaded and not paused (a paused one lets it come, as bolli does).
        let watching = !self.background && !self.paused && self.media_id.is_some() && matches!(self.phase, Phase::Playing | Phase::Loading);
        let p = format!(r#"{{"clientName":"{}","ack":{},"timestamp":{ts}}}"#, self.app_id, !watching);
        log(&format!("screensaver: asked, {}", if watching { "held (a picture runs)" } else { "let through" }));
        if let Err(e) = Luna::helper_call(&format!("{POWER}responseScreenSaverRequest"), &p, TAG_OTHER, false) {
            log(&format!("screensaver: {e}"));
        }
    }

    pub fn is_vod(&self) -> bool {
        matches!(self.source, Source::Video { .. })
    }

    pub fn media_id_present(&self) -> bool {
        self.media_id.is_some()
    }

    /// Waiting for the address of a video or clip (asked on the catalog worker): shows Loading.
    pub fn prepare(&mut self, key: &str) {
        self.stop();
        self.login = key.to_string();
        self.phase = Phase::Loading;
        self.first_frame_ms = None;
        self.video.clear();
        self.position = 0.0;
        self.duration = 0.0;
        self.paused = false;
        self.seen_time = false;
        self.last_pos_at = None;
        self.live_fatal = None;
        self.error.clear();
    }

    /// A past broadcast (HLS) or a clip (an MP4 file), starting at `start` s.
    pub fn play_url(&mut self, url: &str, hls: bool, start: f64) {
        self.unload();
        if self.source == Source::Live {
            self.proxy.stop();
        }
        self.source = Source::Video { url: url.to_string(), hls };
        self.start_at = start;
        self.position = start;
        // (another video's length would cut the start's seek: a preview going from one tile to the next)
        self.duration = 0.0;
        self.paused = false;
        self.seek_wait = None;
        self.first_frame_ms = None;
        self.video.clear();
        self.error.clear();
        self.buffering = 0;
        self.seen_time = false;
        self.last_pos_at = None;
        self.live_fatal = None;
        self.reloads = 0;
        self.phase = Phase::Loading;
        self.load_sent = None;
        log(&format!("player: video ({}) from {start:.0} s", if hls { "hls" } else { "file" }));
        self.load();
    }

    pub fn fail(&mut self, why: &str) {
        self.unload();
        self.error = why.to_string();
        self.phase = Phase::Failed;
    }

    fn next_seq(&mut self) -> u32 {
        self.load_seq = self.load_seq.wrapping_add(1) & (TAG_SEQ_MASK as u32);
        if self.load_seq == 0 {
            self.load_seq = 1;
        }
        self.load_seq
    }

    fn load(&mut self) {
        if self.background {
            return;
        }
        let seq = self.next_seq();
        self.load_sent = Some(Instant::now());
        #[cfg(feature = "debug-log")]
        let hls_flag;
        let window_id = self.window_id.as_deref().or_else(|| crate::legacy_plane::Plane::available().then_some("window_id_dummy"));
        let win = window_id.map(|w| format!(r#","windowId":"{w}""#)).unwrap_or_default();
        let (uri, hls) = match &self.source {
            Source::Video { url, hls } => (url.clone(), *hls),
            Source::Live => (format!("{}?r={seq}", self.proxy.master_url()), true),
            Source::None => return,
        };
        #[cfg(feature = "debug-log")]
        {
            hls_flag = hls;
            log(&format!("player: load seq={seq} hls={hls_flag}"));
        }
        // As Stremio Origin loads it: the HLS name beside "option" (webOS 5+), none for a file.
        let tr = if hls { r#""mediaTransportType":"HLS","# } else { "" };
        let load = format!(
            r#"{{"uri":{},"type":"media","payload":{{{tr}"option":{{"appId":"{}"{win},"useSeekableRanges":true,"bufferControl":{{"userBufferCtrl":false}}}}}}}}"#,
            serde_json::Value::String(uri),
            self.app_id
        );
        if let Err(e) = self.luna.call("luna://com.webos.media/load", &load, TAG_LOAD_BIT | seq as u64) {
            log(&format!("player: {e:#}"));
            self.error = "This video could not be played.".into();
            self.phase = Phase::Failed;
        }
    }

    fn simple(&self, method: &str) {
        if let Some(mid) = &self.media_id {
            let _ = self.luna.call(&format!("luna://com.webos.media/{method}"), &format!(r#"{{"mediaId":"{mid}"}}"#), TAG_OTHER);
        }
    }

    pub fn pause(&mut self) {
        if !self.paused {
            self.paused = true;
            self.simple("pause");
        }
    }

    pub fn resume(&mut self) {
        if self.paused {
            self.paused = false;
            self.simple("play");
        }
    }

    /// Jumps to `to` s (videos and clips).
    pub fn seek(&mut self, to: f64) {
        self.seek_position(to);
        self.resume();
    }

    fn seek_position(&mut self, to: f64) {
        let to = if self.duration > 0.0 { to.clamp(0.0, (self.duration - 1.0).max(0.0)) } else { to.max(0.0) };
        self.position = to;
        self.seek_wait = Some(Instant::now());
        if let Some(mid) = &self.media_id {
            let _ = self.luna.call("luna://com.webos.media/seek", &format!(r#"{{"mediaId":"{mid}","position":{}}}"#, (to * 1000.0) as u64), TAG_OTHER);
        } else {
            self.start_at = to;
        }
    }

    pub fn play(&mut self, login: &str) {
        self.unload();
        self.source = Source::Live;
        self.error.clear();
        self.login = login.to_string();
        self.hold = false;
        self.paused = false;
        self.seek_wait = None;
        self.position = 0.0;
        self.duration = 0.0;
        self.buffering = 0;
        self.seen_time = false;
        self.last_pos_at = None;
        self.live_fatal = None;
        self.reloads = 0;
        self.phase = Phase::Loading;
        self.first_frame_ms = None;
        self.video.clear();
        self.seen_skipped = 0;
        if !self.background {
            self.generation = self.proxy.switch(login);
        }
        log(&format!("player: play {login}"));
    }

    /// Reloads the live `com.webos.media` pipeline without resetting the proxy session.
    pub fn reload_pipeline(&mut self, why: &str) {
        if self.source != Source::Live || self.background {
            return;
        }
        self.reloads += 1;
        log(&format!("player: reloading live pipeline ({why}, reload #{})", self.reloads));
        self.unload();
        self.phase = Phase::Loading;
        self.first_frame_ms = None;
        self.seen_time = false;
        self.last_pos_at = None;
        self.live_fatal = None;
        self.buffering = 0;
        self.paused = false;
        self.video.clear();
        self.load();
    }

    pub fn stop(&mut self) {
        self.unload();
        if self.source == Source::Live {
            self.proxy.stop();
        }
        self.source = Source::None;
        self.phase = Phase::Idle;
    }

    pub fn enter_background(&mut self) {
        if self.background {
            return;
        }
        self.background = true;
        self.unload();
        if self.source == Source::Live {
            self.proxy.stop();
        }
        if matches!(self.phase, Phase::Loading | Phase::Playing) {
            self.phase = Phase::Loading;
            self.start_at = self.position;
            self.load_sent = None;
            self.first_frame_ms = None;
            self.seen_time = false;
            self.last_pos_at = None;
            self.last_event_at = None;
            self.live_fatal = None;
            self.seek_wait = None;
        }
    }

    pub fn return_to_foreground(&mut self) {
        if !self.background {
            return;
        }
        self.drain_replies();
        self.background = false;
        crate::plane::invalidate();
        if self.phase == Phase::Loading {
            match self.source {
                Source::Live => {
                    // (the proxy counts a new session's skipped breaks from 0)
                    self.seen_skipped = 0;
                    self.generation = self.proxy.switch(&self.login);
                }
                Source::Video { .. } => self.load(),
                Source::None => {} // Still waiting for the catalog or content gate.
            }
        }
    }

    fn unload(&mut self) {
        self.next_seq();
        self.plane = None;
        self.video_info = None;
        if let Some(mid) = self.media_id.take() {
            let _ = self.luna.call("luna://com.webos.media/unload", &format!(r#"{{"mediaId":"{mid}"}}"#), TAG_OTHER);
        }
        if let Some(tok) = self.sub_tok.take() {
            self.luna.cancel(tok);
        }
    }

    /// Do not mask the plane until webOS has attached and started the
    /// matching live decoder. Recordings, paused and background sessions
    /// never own a live preview.
    pub fn break_picture(&self) -> ot_core::server::BreakPicture {
        use ot_core::server::BreakPicture;
        if self.source != Source::Live || self.hold || self.background || self.paused
            || !matches!(self.phase, Phase::Playing | Phase::Loading)
        {
            return BreakPicture::None;
        }
        match self.proxy.break_picture() {
            BreakPicture::Video { .. } if self.phase != Phase::Playing || self.media_id.is_none() => BreakPicture::None,
            picture => picture,
        }
    }

    pub fn in_break(&self) -> bool {
        self.proxy.in_break()
    }

    /// The commercial break the viewer waits out: every way has it (a recording has none).
    pub fn waiting(&self) -> Option<ot_core::live::Wait> {
        if self.is_vod() {
            return None;
        }
        self.proxy.waiting()
    }

    /// True once per ad break left behind (bolli's "commercial break skipped" notice).
    pub fn skipped_break(&mut self) -> bool {
        let b = self.proxy.skipped();
        if b > self.seen_skipped {
            self.seen_skipped = b;
            return true;
        }
        false
    }

    pub fn tick(&mut self) {
        if !self.background && self.source == Source::Live {
            self.tick_live();
        }
        self.drain_replies();
    }

    fn tick_live(&mut self) {
        if matches!(self.phase, Phase::Loading | Phase::Playing) && self.proxy.offline() {
            log(&format!("player: stream ended: {}", self.login));
            self.unload();
            self.proxy.stop();
            self.phase = Phase::Ended;
        }
        // The proxy found no session for the channel (usher refused it): the app tells why (bolli session.ts classify).
        if self.phase == Phase::Loading && !self.proxy.offline() {
            if let Some(e) = self.proxy.error() {
                log(&format!("player: live failed: {e}"));
                self.error = e;
                self.unload();
                self.proxy.stop();
                self.phase = Phase::Failed;
                return;
            }
        }
        let gen = self.proxy.generation();
        if self.phase == Phase::Loading && !self.hold && gen != self.generation && self.media_id.is_none() {
            self.generation = gen;
            self.load();
        }
    }

    fn drain_replies(&mut self) {
        while let Ok((tag, payload)) = self.replies.try_recv() {
            match tag {
                tag if tag & TAG_LOAD_BIT != 0 => {
                    let seq = (tag & TAG_SEQ_MASK) as u32;
                    let v: serde_json::Value = serde_json::from_str(&payload).unwrap_or_default();
                    match v["mediaId"].as_str() {
                        Some(mid) if !self.background && seq == self.load_seq && self.phase == Phase::Loading && self.media_id.is_none() => {
                            self.media_id = Some(mid.to_string());
                            crate::plane::invalidate();
                            self.sub_tok = self.luna.call("luna://com.webos.media/subscribe", &format!(r#"{{"mediaId":"{mid}","subscribe":true}}"#), TAG_EVENTS_BIT | seq as u64).ok();
                            let _ = self.luna.call("luna://com.webos.media/notifyForeground", &format!(r#"{{"connectionId":"{mid}"}}"#), TAG_OTHER);
                            if self.silent {
                                let _ = self.luna.call("luna://com.webos.media/setVolume", &format!(r#"{{"mediaId":"{mid}","volume":0}}"#), TAG_OTHER);
                            }
                            if !self.paused {
                                self.simple("play");
                            }
                            if self.is_vod() && self.start_at > 0.0 {
                                self.seek_position(self.start_at);
                            }
                            if self.paused {
                                self.simple("pause");
                            }
                        }
                        Some(mid) => {
                            // Left or superseded while it loaded: nobody's pipeline.
                            let _ = self.luna.call("luna://com.webos.media/unload", &format!(r#"{{"mediaId":"{mid}"}}"#), TAG_OTHER);
                        }
                        None => {
                            log(&format!("player: load refused: {}", sanitize_luna_log(&payload)));
                            if !self.background && seq == self.load_seq && self.phase == Phase::Loading {
                                self.error = "This video could not be played.".into();
                                self.phase = Phase::Failed;
                            }
                        }
                    }
                }
                tag if tag & TAG_EVENTS_BIT != 0 => {
                    let seq = (tag & TAG_SEQ_MASK) as u32;
                    if self.background || seq != self.load_seq {
                        continue;
                    }
                    let v: serde_json::Value = serde_json::from_str(&payload).unwrap_or_default();
                    if v["mediaId"].as_str().is_some_and(|m| Some(m) != self.media_id.as_deref()) {
                        continue;
                    }
                    self.last_event_at = Some(Instant::now());
                    #[cfg(feature = "debug-log")]
                    {
                        let is_clock = (payload.contains("\"currentTime\"")
                            || payload.contains("\"bufferRange\"")
                            || payload.contains("streamingInfo")
                            || payload.contains("subtitlePosition"))
                            && !payload.contains("\"error\"")
                            && !payload.contains("\"errorText\"")
                            && !payload.contains("\"returnValue\":false");
                        let due = !is_clock || self.last_clock_log.is_none_or(|t| t.elapsed().as_secs() >= 10);
                        if due {
                            if is_clock {
                                self.last_clock_log = Some(Instant::now());
                            }
                            let clean: String = sanitize_luna_log(&payload).replace('\n', " ").chars().take(400).collect();
                            log(&format!("ev[{seq}]: {clean}"));
                        }
                    }
                    if let Some(vi) = v.get("videoInfo") {
                        self.video = format!("{}x{}@{}", vi["width"], vi["height"], vi["frameRate"]);
                        if let (Some(plane), Some(mid)) = (&mut self.plane, &self.media_id) {
                            plane.update(mid, vi);
                        }
                        self.video_info = Some(vi.clone());
                    }
                    // ACB refuses the loaded state (errorCode 12) until the pipeline itself has loaded.
                    if v.get("loadCompleted").is_some() && self.window_id.is_none() && self.plane.is_none() {
                        if let Some(mid) = &self.media_id {
                            self.plane = crate::legacy_plane::Plane::attach(&self.app_id, mid);
                            if let (Some(plane), Some(vi)) = (&mut self.plane, &self.video_info) {
                                plane.update(mid, vi);
                            }
                        }
                    }
                    if v.get("playing").is_some() && self.phase == Phase::Loading {
                        self.phase = Phase::Playing;
                        self.first_frame_ms = self.load_sent.map(|t| t.elapsed().as_millis());
                        log(&format!("player: playing after {:?} ms", self.first_frame_ms));
                    }
                    if self.paused && self.phase == Phase::Loading && (v.get("loadCompleted").is_some() || v.get("paused").is_some()) {
                        self.phase = Phase::Playing;
                    }
                    if v.get("bufferingStart").is_some() {
                        self.buffering += 1;
                    }
                    if v.get("error").is_some() {
                        log(&format!("player: event {}", sanitize_luna_log(&payload)));
                    }
                    if self.is_vod() {
                        if v["returnValue"] == serde_json::Value::Bool(false) && payload.contains("is not running") && self.phase == Phase::Playing {
                            log(&format!("player: video pipeline stopped: {}", sanitize_luna_log(&payload)));
                        }
                        self.vod_event(&payload);
                    } else {
                        if let Some(ms) = ot_core::watchdog::parse_json_num(&payload, "\"currentTime\":") {
                            let s = ms / 1000.0;
                            if !self.seen_time || (s - self.position).abs() > 0.01 {
                                self.seen_time = true;
                                self.position = s;
                                self.last_pos_at = Some(Instant::now());
                            }
                        }
                        use ot_core::watchdog::{classify_live_event, LiveMediaEvent};
                        match classify_live_event(&payload) {
                            LiveMediaEvent::PipelineDied(msg) | LiveMediaEvent::FatalError(msg) => {
                                let clean = sanitize_luna_log(&msg);
                                log(&format!("player: live error: {clean}"));
                                self.live_fatal = Some(clean);
                            }
                            LiveMediaEvent::Ended => {
                                log("player: live endOfStream");
                                self.live_fatal = Some("endOfStream".into());
                            }
                            LiveMediaEvent::Paused => {
                                log("player: live paused unexpectedly");
                            }
                            _ => {}
                        }
                    }
                }
                TAG_SAVER => self.saver_asked(&payload),
                TAG_HB | TAG_UPDATE | TAG_LOCALE => self.hb_replies.push((tag, payload)),
                _ => {
                    if payload.contains("\"returnValue\":false") && !payload.contains("\"No Error\"") {
                        log(&format!("player: call failed: {}", sanitize_luna_log(&payload)));
                    }
                }
            }
        }
        if let Some(plane) = &mut self.plane {
            plane.tick();
        }
    }
}

impl Player {
    /// A video's clock and end, read as Stremio Origin reads them: the first number after a key
    /// ({"currentTime":{"currentTime":8580}} nests it), in ms.
    fn vod_event(&mut self, p: &str) {
        let waiting = self.seek_wait.is_some_and(|t| t.elapsed().as_secs() < 8);
        if p.contains("seekDone") {
            self.seek_wait = None;
        }
        if let Some(v) = ot_core::watchdog::parse_json_num(p, "\"currentTime\":") {
            if !waiting {
                self.position = v / 1000.0;
            }
        }
        if let Some(d) = ot_core::watchdog::parse_json_num(p, "\"duration\":") {
            if d > 0.0 {
                self.duration = d / 1000.0;
            }
        }
        if p.contains("endOfStream") {
            log("player: video ended");
            self.unload();
            self.phase = Phase::Ended;
        }
        if p.contains("errorText") && !p.contains("\"No Error\"") && self.phase == Phase::Loading {
            log(&format!("player: video error: {}", sanitize_luna_log(p).chars().take(300).collect::<String>()));
            self.error = "This video could not be played.".into();
            self.unload();
            self.phase = Phase::Failed;
        }
    }
}

/// Strips query strings from any HTTP(S) URLs embedded in Luna payloads before logging.
fn sanitize_luna_log(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("http://").or_else(|| rest.find("https://")) {
        out.push_str(&rest[..i]);
        let url_part = &rest[i..];
        let end = url_part.find(|c: char| c.is_whitespace() || matches!(c, '"' | '}' | '\\')).unwrap_or(url_part.len());
        let url = &url_part[..end];
        out.push_str(ot_core::http::strip_query(url));
        rest = &url_part[end..];
    }
    out.push_str(rest);
    out
}
