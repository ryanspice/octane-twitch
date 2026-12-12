//! Live playback for the UI: the proxy's ad-free playlist into the TV's own HLS player (com.webos.media,
//! the default engine). `play(login)` / `stop()`; `tick()` drains the media service's replies.
//! Past broadcasts and clips go straight to the same player (`play_url`: Twitch's VOD playlists carry no ads),
//! with the position, length, seek and end the way Stremio Origin reads them (video_webos.c).

use crate::luna::Luna;
use crate::log;
use std::sync::mpsc::Receiver;
use std::time::Instant;
use ot_core::server::{BreakPicture, Proxy, ReplayStatus};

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
    load_seq: u32,
    sub_tok: Option<std::ffi::c_ulong>,
    generation: u64,
    load_sent: Option<Instant>,
    pub phase: Phase,
    pub login: String,
    pub video: String,
    pub first_frame_ms: Option<u128>,
    pub buffering: u32,
    /// An explicit buffering event on the live pipeline, cleared by motion.
    buffering_since: Option<Instant>,
    pub seen_time: bool,
    /// This playback showed a frame or reported a position at some point. Unlike
    /// `first_frame_ms`/`seen_time` it survives a pipeline reload, so a stream that played,
    /// then died through a reload into offline, still counts as having played (the app's
    /// stream-ended handling tells the two apart). Cleared only by `play`/`play_url`.
    pub played_once: bool,
    pub last_pos_at: Option<Instant>,
    pub last_event_at: Option<Instant>,
    pub live_fatal: Option<String>,
    pub reloads: u32,
    #[cfg(feature = "debug-log")]
    last_clock_log: Option<Instant>,
    seen_breaks: u64,
    break_picture: BreakPicture,
    waiting_since: Option<Instant>,
    /// Only the decoder changes source. Live polling, chat and history stay on this channel.
    replay_url: Option<String>,
    awaiting_live: bool,
    pub preview_url: String,
    /// A pending catalog lookup has no source until the app accepts its address and content gate.
    source: Source,
    background: bool,
    /// When the picture entered the background and was kept connected (Settings › Background
    /// Keep), and for how long; `None` once it has been torn down there.
    background_since: Option<Instant>,
    bg_keep_secs: u32,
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
            load_seq: 0,
            sub_tok: None,
            generation: 0,
            load_sent: None,
            phase: Phase::Idle,
            login: String::new(),
            video: String::new(),
            first_frame_ms: None,
            buffering: 0,
            buffering_since: None,
            seen_time: false,
            played_once: false,
            last_pos_at: None,
            last_event_at: None,
            live_fatal: None,
            reloads: 0,
            #[cfg(feature = "debug-log")]
            last_clock_log: None,
            seen_breaks: 0,
            break_picture: BreakPicture::Off,
            waiting_since: None,
            replay_url: None,
            awaiting_live: false,
            preview_url: String::new(),
            source: Source::None,
            background: false,
            background_since: None,
            bg_keep_secs: 0,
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

    /// A successful Luna call can still lose its mediaId reply. Watch the
    /// current load from dispatch through the first frame, including a
    /// same-generation return from replay. A new channel awaiting its first
    /// playlist has no outstanding decoder request.
    pub fn watch_live_load(&self) -> bool {
        self.source == Source::Live && self.phase == Phase::Loading
            && !self.background && !self.paused && !self.hold && !self.replaying()
            && (self.awaiting_live || self.load_sent.is_some())
    }

    /// Waiting for the address of a video or clip (asked on the catalog worker): shows Loading.
    pub fn prepare(&mut self, key: &str) {
        self.stop();
        self.login = key.to_string();
        self.phase = Phase::Loading;
        self.first_frame_ms = None;
        self.played_once = false;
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
        self.background_since = None;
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
        self.played_once = false;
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
        self.buffering_since = None;
        if self.background {
            return;
        }
        let seq = self.next_seq();
        self.load_sent = Some(Instant::now());
        #[cfg(feature = "debug-log")]
        let hls_flag;
        let win = self.window_id.as_deref().map(|w| format!(r#","windowId":"{w}""#)).unwrap_or_default();
        let (uri, hls) = match &self.source {
            Source::Video { url, hls } => (url.clone(), *hls),
            Source::Live => (self.replay_url.clone().unwrap_or_else(|| format!("{}?r={seq}", self.proxy.master_url())), true),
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
            if self.replaying() {
                // The recording window is rolling and cannot preserve a pause.
                self.proxy.cancel_replay();
                self.leave_replay();
            }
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
        self.background_since = None;
        self.unload();
        self.source = Source::Live;
        self.preview_url = crate::catalog::stream_thumbnail(login);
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
        self.played_once = false;
        self.video.clear();
        self.seen_breaks = 0;
        if !self.background {
            self.generation = self.proxy.switch(login);
        }
        log(&format!("player: play {login}"));
    }

    /// A quality or decoder change is still the same viewing session. In particular,
    /// a restart must neither release a pending content gate nor erase playback history.
    pub fn restart_live(&mut self) {
        if self.source != Source::Live || !matches!(self.phase, Phase::Loading | Phase::Playing) {
            return;
        }
        let (played, hold, paused) = (self.played_once, self.hold, self.paused);
        let login = self.login.clone();
        self.play(&login);
        self.played_once = played;
        self.hold = hold;
        self.paused = paused;
    }

    /// Reloads the live `com.webos.media` pipeline without resetting the proxy session.
    pub fn reload_pipeline(&mut self, why: &str) {
        if self.source != Source::Live || self.background {
            return;
        }
        self.reloads += 1;
        log(&format!("player: reloading live pipeline ({why}, reload #{})", self.reloads));
        self.reset_decoder();
        self.paused = false;
        self.load();
    }

    fn reset_decoder(&mut self) {
        self.unload();
        self.phase = Phase::Loading;
        self.first_frame_ms = None;
        self.load_sent = None;
        self.seen_time = false;
        self.last_pos_at = None;
        self.live_fatal = None;
        self.buffering = 0;
        self.position = 0.0;
        self.error.clear();
        self.video.clear();
    }

    pub fn replaying(&self) -> bool {
        self.replay_url.is_some()
    }

    fn can_prepare_replay(&self, supply_stalled: bool) -> bool {
        let waiting = self.break_picture == BreakPicture::Waiting;
        let backup = matches!(self.break_picture, BreakPicture::Backup | BreakPicture::Small);
        self.source == Source::Live && (waiting || (backup && supply_stalled))
            && !self.replaying() && !self.paused && !self.hold && !self.background
            && matches!(self.phase, Phase::Playing | Phase::Loading)
            && (supply_stalled || self.break_wait_s().is_some_and(|s| s >= 1))
    }

    pub fn try_break_replay(&mut self, status: ReplayStatus, supply_stalled: bool) {
        if self.replaying() {
            return;
        }
        if status == ReplayStatus::Idle && self.can_prepare_replay(supply_stalled) {
            log("break: checking the current recording");
            self.proxy.request_replay(&self.login);
        } else if status == ReplayStatus::Ready && self.break_picture() == BreakPicture::Waiting {
            // Do not replace a moving live picture just because the archive
            // resolved early. A moving live clock retains the screen.
            if let Some(url) = self.proxy.replay_url() {
                self.start_replay(url);
            }
        }
    }

    fn start_replay(&mut self, url: String) {
        let since = self.waiting_since;
        self.reset_decoder();
        self.replay_url = Some(url);
        self.break_picture = BreakPicture::Waiting;
        self.waiting_since = since;
        log("break: loading delayed replay, keeping live chat");
        self.load();
        self.check_replay_decoder();
    }

    fn leave_replay(&mut self) {
        self.reset_decoder();
        self.awaiting_live = true;
        self.generation = self.proxy.generation();
        self.break_picture = BreakPicture::Waiting;
    }

    fn check_replay_decoder(&mut self) {
        if !self.replaying() {
            return;
        }
        let stuck = !self.paused && self.last_pos_at.or(self.load_sent).is_some_and(|at| at.elapsed().as_secs() >= 12);
        if self.phase == Phase::Failed || self.live_fatal.is_some() || stuck {
            log("break: replay decoder unavailable, waiting for live video");
            self.proxy.fail_replay();
            self.leave_replay();
        }
    }

    pub fn stop(&mut self) {
        self.background_since = None;
        self.unload();
        if self.source == Source::Live {
            self.proxy.stop();
        }
        self.source = Source::None;
        self.phase = Phase::Idle;
    }

    /// The app went to the background. A picture that is playing (not paused, pipeline loaded)
    /// stays connected for `keep_secs` (Settings › Background Keep): neither the media pipeline
    /// nor a live stream's proxy session is dropped, so coming back within the limit resumes
    /// with no reload. Anything else — or the limit passing, in `tick` — is torn down as before,
    /// and coming back reloads the stream at once. `keep_secs` of 0 keeps nothing.
    pub fn enter_background(&mut self, keep_secs: u32) {
        if self.background {
            return;
        }
        self.background = true;
        if self.source == Source::Live {
            self.proxy.cancel_replay();
        }
        self.bg_keep_secs = keep_secs;
        if keep_secs > 0 && !self.replaying() && !self.paused && self.phase == Phase::Playing && self.media_id.is_some() {
            self.background_since = Some(Instant::now());
            log(&format!("player: backgrounded, stream kept for {keep_secs} s"));
            return;
        }
        self.background_since = None;
        self.teardown_background();
    }

    /// Unloads the pipeline and stops a live stream's proxy session, leaving the source in place
    /// (`Loading`) so returning to the foreground reloads it.
    fn teardown_background(&mut self) {
        self.background_since = None;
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
        // A suspended app may have missed every background tick, including the deadline.
        self.expire_background();
        self.background = false;
        self.background_since = None;
        if self.phase == Phase::Loading {
            match self.source {
                Source::Live => self.generation = self.proxy.switch(&self.login),
                Source::Video { .. } => self.load(),
                Source::None => {} // Still waiting for the catalog or content gate.
            }
        } else if self.phase == Phase::Playing {
            // Kept connected in the background: if the pipeline stopped reporting while we were
            // away (died, ended, or was killed by the TV), reload instead of freezing on a dead
            // picture with no events ever coming again.
            let stale = self.last_event_at.is_none_or(|t| t.elapsed() > std::time::Duration::from_secs(4));
            if stale {
                match &self.source {
                    Source::Live => self.reload_pipeline("stale on foreground return"),
                    Source::Video { .. } => {
                        // A load reply is accepted only in Loading. Reuse the same transition
                        // as an expired keep window, including the last reported seek position.
                        self.teardown_background();
                        self.load();
                    }
                    Source::None => {}
                }
            } else if let Some(mid) = &self.media_id {
                let _ = self.luna.call("luna://com.webos.media/notifyForeground", &format!(r#"{{"connectionId":"{mid}"}}"#), TAG_OTHER);
            }
        }
    }

    fn unload(&mut self) {
        self.next_seq();
        self.load_sent = None;
        self.replay_url = None;
        self.awaiting_live = false;
        self.break_picture = BreakPicture::Off;
        self.waiting_since = None;
        self.last_event_at = None;
        if let Some(mid) = self.media_id.take() {
            let _ = self.luna.call("luna://com.webos.media/unload", &format!(r#"{{"mediaId":"{mid}"}}"#), TAG_OTHER);
        }
        if let Some(tok) = self.sub_tok.take() {
            self.luna.cancel(tok);
        }
    }

    pub fn in_break(&self) -> bool {
        self.proxy.in_break()
    }

    pub fn break_wait_s(&self) -> Option<u64> {
        self.waiting_since.map(|start| start.elapsed().as_secs())
    }

    pub fn has_break_frame(&self) -> bool {
        self.phase == Phase::Playing && self.media_id_present() && self.played_once
    }

    fn update_break_picture(&mut self, picture: BreakPicture, now: Instant) {
        self.break_picture = picture;
        if self.break_picture() == BreakPicture::Waiting {
            self.waiting_since.get_or_insert(now);
        } else {
            self.waiting_since = None;
        }
    }

    /// Keep the picture and the overlay on the same snapshot for this frame.
    /// Let the decoder finish clean buffered content before showing a still.
    pub fn break_picture(&self) -> BreakPicture {
        if self.source != Source::Live || self.hold || self.background || self.paused
            || !matches!(self.phase, Phase::Playing | Phase::Loading) {
            return BreakPicture::Off;
        }
        if self.replaying() {
            return if self.phase == Phase::Playing { BreakPicture::Replay } else { BreakPicture::Waiting };
        }
        // The proxy can see a low-resolution feed before webOS has drawn
        // anything. Show the channel preview until a decoder is attached
        // and playing, instead of cutting a blank hole in the UI.
        if self.break_picture == BreakPicture::Small && !self.has_break_frame() {
            return BreakPicture::Waiting;
        }
        // Sparse clock reports are normal on some TVs. Wait 1.5 seconds
        // unless the decoder also tells us it has run out of live frames.
        // Ignore brief buffer notifications that resolve within 300 ms.
        if self.break_picture == BreakPicture::Waiting && self.phase == Phase::Playing
            && self.last_pos_at.is_some_and(|at| at.elapsed().as_millis() < 1500)
            && !self.buffering_since.is_some_and(|at| at.elapsed().as_millis() >= 300) {
            return BreakPicture::Off;
        }
        self.break_picture
    }

    /// The stream itself has ended — the proxy says it is offline, or the watchdog found the
    /// picture still with the proxy silent: unload and land in `Ended`, where the app follows a
    /// raid, auto-nexts, or shows the ended screen.
    pub fn mark_ended(&mut self) {
        if matches!(self.phase, Phase::Loading | Phase::Playing) {
            log(&format!("player: stream ended: {}", self.login));
            self.unload();
            self.proxy.stop();
            self.phase = Phase::Ended;
        }
    }

    /// True once per new ad break (bolli's "commercial break skipped" notice).
    pub fn new_break(&mut self) -> bool {
        let b = self.proxy.breaks();
        if b > self.seen_breaks {
            self.seen_breaks = b;
            return true;
        }
        false
    }

    pub fn tick(&mut self) {
        if !self.background && self.source == Source::Live {
            self.tick_live();
        }
        self.drain_replies();
        self.check_replay_decoder();
        self.expire_background();
    }

    fn expire_background(&mut self) {
        if self.background_since.is_some_and(|t| t.elapsed().as_secs() >= self.bg_keep_secs as u64) {
            crate::log(&format!("player: background keep-alive of {} s reached, stopping stream", self.bg_keep_secs));
            self.teardown_background();
        }
    }

    fn tick_live(&mut self) {
        if !matches!(self.phase, Phase::Loading | Phase::Playing) {
            return;
        }
        let state = self.proxy.playback_state();
        self.update_break_picture(state.break_picture, Instant::now());
        if state.offline {
            self.mark_ended();
            return;
        }
        // The proxy publishes terminal failures: start-up refusal or expired account authorization during playback.
        if let Some(e) = state.error {
            log(&format!("player: live failed: {e}"));
            self.fail(&e);
            self.proxy.stop();
            return;
        }
        // A codec flip suspends live polling until we restart. Handle it
        // even if the delayed recording still has playable video.
        if !self.paused && !self.hold && state.codec_flipped {
            log("player: codec family changed, restarting live playback");
            self.restart_live();
            return;
        }
        if self.replaying() {
            // Main can resume before it has enough fresh video to start a
            // decoder. The proxy retires Ready once the live tail is usable.
            if self.paused || self.hold || state.replay == ReplayStatus::Ready {
                return;
            }
            self.leave_replay();
            self.update_break_picture(state.break_picture, Instant::now());
        }
        if self.phase == Phase::Loading && !self.hold && self.media_id.is_none() {
            let gen = state.progress.0;
            if self.awaiting_live {
                // The live playlist can still hold pre-break segments. Wait for
                // real supply, including same-generation recovery after a midroll.
                if self.paused || state.break_picture == BreakPicture::Waiting || state.progress.1 == 0 {
                    return;
                }
                self.awaiting_live = false;
                self.generation = gen;
                log("break: returning to live video");
                self.load();
            } else if gen != self.generation {
                self.generation = gen;
                log(&format!("player: loading live {}", self.login));
                self.load();
            }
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
                    // A kept pipeline is still ours. Its clock and terminal events determine
                    // whether it can be reused. Torn-down and superseded pipelines stay ignored.
                    if (self.background && self.background_since.is_none()) || seq != self.load_seq {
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
                    }
                    if v.get("playing").is_some() && self.phase == Phase::Loading {
                        self.phase = Phase::Playing;
                        self.first_frame_ms = self.load_sent.map(|t| t.elapsed().as_millis());
                        self.played_once = true;
                        log(&format!("player: playing after {:?} ms", self.first_frame_ms));
                    }
                    if self.paused && self.phase == Phase::Loading && (v.get("loadCompleted").is_some() || v.get("paused").is_some()) {
                        self.phase = Phase::Playing;
                    }
                    if v.get("bufferingStart").is_some() {
                        self.buffering += 1;
                        if self.source == Source::Live && self.phase == Phase::Playing && !self.replaying() {
                            self.buffering_since.get_or_insert_with(Instant::now);
                        }
                    }
                    if v.get("bufferingEnd").is_some() || v.get("playing").is_some() {
                        self.buffering_since = None;
                    }
                    if v.get("error").is_some() {
                        log(&format!("player: event {}", sanitize_luna_log(&payload)));
                    }
                    if self.is_vod() {
                        if v["returnValue"] == serde_json::Value::Bool(false) && payload.contains("is not running") && self.phase == Phase::Playing {
                            log(&format!("player: video pipeline stopped: {}", sanitize_luna_log(&payload)));
                            if self.background {
                                self.teardown_background();
                                continue;
                            }
                        }
                        self.vod_event(&payload);
                    } else {
                        if let Some(ms) = ot_core::watchdog::parse_json_num(&payload, "\"currentTime\":") {
                            let s = ms / 1000.0;
                            if !self.seen_time || (s - self.position).abs() > 0.01 {
                                self.seen_time = true;
                                self.played_once = true;
                                self.position = s;
                                self.last_pos_at = Some(Instant::now());
                                self.buffering_since = None;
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
        // Fatal media events can arrive after the first frame. Keep the
        // live player's exception for unsupported audio when video continues.
        use ot_core::watchdog::{classify_live_event, LiveMediaEvent};
        if matches!(self.phase, Phase::Loading | Phase::Playing)
            && (p.contains("errorText") || p.contains("is not running"))
            && matches!(classify_live_event(p), LiveMediaEvent::PipelineDied(_) | LiveMediaEvent::FatalError(_)) {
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
    while let Some(i) = rest.find("http://").into_iter().chain(rest.find("https://")).min() {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{mpsc, Arc};
    use std::time::Duration;

    fn playing_video() -> (Player, mpsc::Sender<(u64, String)>) {
        let (tx, rx) = mpsc::channel();
        let tw = ot_core::twitch::Twitch::new(Default::default(), None);
        let proxy = Proxy::start_for_player(tw, 0, 1080, Arc::new(|_| {})).unwrap();
        let mut player = Player::new(Luna::simulated(), rx, proxy, "test", None);
        player.play_url("https://example.test/video", true, 0.0);
        let tag = u64::from(player.load_seq);
        tx.send((TAG_LOAD_BIT | tag, r#"{"mediaId":"original"}"#.into())).unwrap();
        tx.send((TAG_EVENTS_BIT | tag, r#"{"playing":{},"currentTime":12000}"#.into())).unwrap();
        player.tick();
        assert_eq!(player.phase, Phase::Playing);
        assert_eq!(player.position, 12.0);
        (player, tx)
    }

    #[test]
    fn confirmed_buffering_shortens_replay_wait_but_motion_or_recovery_cancels_it() {
        let (mut player, tx) = playing_video();
        player.source = Source::Live;
        let tag = TAG_EVENTS_BIT | u64::from(player.load_seq);
        player.last_pos_at = Some(Instant::now());
        player.update_break_picture(BreakPicture::Waiting, Instant::now());
        for recovered in [r#"{"currentTime":13000}"#, r#"{"bufferingEnd":{}}"#, r#"{"playing":{}}"#] {
            tx.send((tag, r#"{"bufferingStart":{}}"#.into())).unwrap();
            player.drain_replies();
            assert!(player.buffering_since.is_some());
            assert_eq!(player.break_picture(), BreakPicture::Off);
            player.buffering_since = Some(Instant::now() - Duration::from_millis(400));
            assert_eq!(player.break_picture(), BreakPicture::Waiting);
            tx.send((tag, recovered.into())).unwrap();
            player.drain_replies();
            assert_eq!(player.break_picture(), BreakPicture::Off);
        }
        tx.send((tag + 1, r#"{"bufferingStart":{}}"#.into())).unwrap();
        player.drain_replies();
        assert!(player.buffering_since.is_none());
    }

    #[test]
    fn recording_can_prepare_while_clean_video_still_has_the_screen() {
        let (mut player, _) = playing_video();
        player.source = Source::Live;
        player.last_pos_at = Some(Instant::now());
        player.update_break_picture(BreakPicture::Waiting, Instant::now());
        assert!(!player.can_prepare_replay(false));
        assert!(player.can_prepare_replay(true));
        assert_eq!(player.break_picture(), BreakPicture::Off);
        player.paused = true;
        assert!(!player.can_prepare_replay(true));
        player.paused = false;
        player.last_pos_at = Some(Instant::now() - Duration::from_secs(2));
        player.update_break_picture(BreakPicture::Waiting, Instant::now());
        assert_eq!(player.break_picture(), BreakPicture::Waiting);
        player.update_break_picture(BreakPicture::Backup, Instant::now());
        assert!(!player.can_prepare_replay(false));
        assert!(player.can_prepare_replay(true));
        assert_eq!(player.break_picture(), BreakPicture::Backup);
        player.update_break_picture(BreakPicture::Off, Instant::now());
        assert!(!player.can_prepare_replay(true));
    }

    #[test]
    fn small_feed_has_no_empty_cutout_before_decoder_playback() {
        let (mut player, _) = playing_video();
        player.source = Source::Live;
        player.phase = Phase::Loading;
        player.update_break_picture(BreakPicture::Small, Instant::now());
        assert_eq!(player.break_picture(), BreakPicture::Waiting);
        player.phase = Phase::Playing;
        player.update_break_picture(BreakPicture::Small, Instant::now());
        assert_eq!(player.break_picture(), BreakPicture::Small);
        assert!(player.waiting_since.is_none());
        player.media_id = None;
        assert_eq!(player.break_picture(), BreakPicture::Waiting);
    }

    #[test]
    fn delayed_decoder_preserves_live_and_resumes_once_in_the_same_generation() {
        let (mut player, tx) = playing_video();
        player.source = Source::Live;
        player.login = "example".into();
        let original = player.load_seq;
        player.start_replay("http://127.0.0.1/break.m3u8".into());
        assert!(player.replaying() && !player.is_vod());
        assert_eq!(player.break_picture(), BreakPicture::Waiting);
        tx.send((TAG_EVENTS_BIT | u64::from(original), r#"{"currentTime":99999}"#.into())).unwrap();
        let tag = u64::from(player.load_seq);
        tx.send((TAG_LOAD_BIT | tag, r#"{"mediaId":"temporary"}"#.into())).unwrap();
        tx.send((TAG_EVENTS_BIT | tag, r#"{"playing":{},"currentTime":2000}"#.into())).unwrap();
        player.drain_replies();
        assert_eq!(player.break_picture(), BreakPicture::Replay);
        assert_eq!(player.position, 2.0);
        player.proxy.state.lock().unwrap().playlist_seq = 10;
        player.tick();
        let resumed = player.load_seq;
        assert!(player.played_once && !player.replaying() && !player.awaiting_live);
        assert_eq!(player.login, "example");
        assert_eq!(player.phase, Phase::Loading);
        assert!(player.load_sent.is_some());
        tx.send((TAG_EVENTS_BIT | tag, r#"{"endOfStream":{}}"#.into())).unwrap();
        player.tick();
        assert_eq!(player.load_seq, resumed);
        assert!(player.live_fatal.is_none());
    }

    #[test]
    fn lost_live_load_reply_after_replay_reloads_once_and_ignores_late_reply() {
        use ot_core::watchdog::{LiveWatchdog, WatchAction};
        let (mut player, tx) = playing_video();
        player.source = Source::Live;
        player.start_replay("http://127.0.0.1/break.m3u8".into());
        assert!(!player.watch_live_load());
        player.proxy.state.lock().unwrap().playlist_seq = 10;
        player.tick();
        let lost = player.load_seq;
        assert!(player.watch_live_load() && !player.media_id_present());
        let mut wd = LiveWatchdog::new();
        let end = LiveWatchdog::LOAD_STALL_MS + LiveWatchdog::PROXY_RESUME_GRACE_MS + 2_000;
        for ms in (0..=end).step_by(1000) {
            let seq = 10 + ms / 2000;
            player.proxy.state.lock().unwrap().playlist_seq = seq;
            player.tick();
            wd.set_loading(player.watch_live_load(), ms);
            match wd.tick_full(ms, false, (player.generation, seq), false, true, false, false) {
                WatchAction::None => {}
                WatchAction::Reload => player.reload_pipeline("missing reply"),
                other => panic!("unexpected recovery {other:?}"),
            }
        }
        let replacement = player.load_seq;
        assert_eq!(player.reloads, 1);
        assert_ne!(lost, replacement);
        tx.send((TAG_LOAD_BIT | u64::from(lost), r#"{"mediaId":"late"}"#.into())).unwrap();
        tx.send((TAG_LOAD_BIT | u64::from(replacement), r#"{"mediaId":"current"}"#.into())).unwrap();
        tx.send((TAG_EVENTS_BIT | u64::from(replacement), r#"{"playing":{},"currentTime":2000}"#.into())).unwrap();
        player.tick();
        assert_eq!(player.media_id.as_deref(), Some("current"));
        assert_eq!(player.phase, Phase::Playing);
        assert!(!player.watch_live_load());
        player.reset_decoder();
        assert!(!player.watch_live_load());
    }

    #[test]
    fn pausing_replay_never_autoplays_returned_live_video() {
        let (mut player, _) = playing_video();
        player.source = Source::Live;
        player.start_replay("http://127.0.0.1/break.m3u8".into());
        player.pause();
        player.proxy.state.lock().unwrap().playlist_seq = 90;
        player.tick();
        assert!(player.paused && player.awaiting_live);
        assert!(player.load_sent.is_none());
        player.resume();
        player.tick();
        assert!(!player.replaying() && !player.awaiting_live);
        assert!(player.load_sent.is_some());
    }

    #[test]
    fn broken_replay_waits_for_new_live_supply_without_ending_or_reloading() {
        let (mut player, _) = playing_video();
        player.source = Source::Live;
        player.start_replay("http://127.0.0.1/break.m3u8".into());
        player.load_sent = Some(Instant::now() - Duration::from_secs(13));
        player.check_replay_decoder();
        let seq = player.load_seq;
        assert!(player.awaiting_live && !player.replaying());
        player.tick();
        assert_eq!(player.load_seq, seq);
        assert_eq!(player.phase, Phase::Loading);
        player.stop();
        assert!(!player.awaiting_live && !player.replaying());
    }

    #[test]
    fn vod_fatal_after_first_frame_unloads_without_treating_audio_warnings_as_fatal() {
        let (mut player, tx) = playing_video();
        let tag = TAG_EVENTS_BIT | u64::from(player.load_seq);
        for event in [r#"{"errorCode":200,"errorText":"Audio codec unsupported"}"#, r#"{"errorText":"No Error"}"#] {
            tx.send((tag, event.into())).unwrap();
            player.tick();
            assert_eq!(player.phase, Phase::Playing);
        }
        tx.send((tag, r#"{"errorCode":100,"errorText":"Playing error"}"#.into())).unwrap();
        player.tick();
        assert_eq!(player.phase, Phase::Failed);
        assert!(!player.media_id_present());
        tx.send((tag, r#"{"playing":{}}"#.into())).unwrap();
        player.tick();
        assert_eq!(player.phase, Phase::Failed);
    }

    #[test]
    fn break_timer_counts_only_visible_waits_and_resets_on_recovery() {
        let (mut player, _tx) = playing_video();
        player.source = Source::Live;
        player.last_pos_at = Some(Instant::now());
        let now = Instant::now();
        player.update_break_picture(BreakPicture::Waiting, now);
        assert!(player.waiting_since.is_none());
        player.last_pos_at = Some(now - Duration::from_secs(2));
        player.update_break_picture(BreakPicture::Waiting, now);
        player.update_break_picture(BreakPicture::Waiting, now + Duration::from_secs(156));
        assert_eq!(player.waiting_since, Some(now));
        player.update_break_picture(BreakPicture::Small, now + Duration::from_secs(157));
        assert_eq!(player.break_wait_s(), None);
        player.update_break_picture(BreakPicture::Waiting, now);
        player.stop();
        assert_eq!(player.break_wait_s(), None);
    }

    #[test]
    fn preview_waits_for_buffered_video_and_respects_user_and_content_gates() {
        let (mut player, _tx) = playing_video();
        player.break_picture = BreakPicture::Waiting;
        assert_eq!(player.break_picture(), BreakPicture::Off); // VOD
        player.source = Source::Live;
        player.last_pos_at = Some(Instant::now());
        assert_eq!(player.break_picture(), BreakPicture::Off);
        player.last_pos_at = Some(Instant::now() - Duration::from_secs(2));
        assert_eq!(player.break_picture(), BreakPicture::Waiting);
        player.paused = true;
        assert_eq!(player.break_picture(), BreakPicture::Off);
        player.paused = false;
        player.hold = true;
        assert_eq!(player.break_picture(), BreakPicture::Off);
        player.hold = false;
        player.phase = Phase::Loading;
        assert_eq!(player.break_picture(), BreakPicture::Waiting);
        player.stop();
        assert_eq!(player.break_picture(), BreakPicture::Off);
    }

    #[test]
    fn background_clock_keeps_a_healthy_pipeline_and_updates_the_resume_position() {
        let (mut player, tx) = playing_video();
        let tag = u64::from(player.load_seq);
        player.enter_background(30);
        player.last_event_at = Some(Instant::now() - Duration::from_secs(6));
        tx.send((TAG_EVENTS_BIT | tag, r#"{"mediaId":"original","currentTime":18000}"#.into())).unwrap();
        tx.send((TAG_EVENTS_BIT | tag, r#"{"mediaId":"different","currentTime":99000}"#.into())).unwrap();
        player.tick();
        player.return_to_foreground();
        assert_eq!(player.position, 18.0);
        assert_eq!(player.media_id.as_deref(), Some("original"));
        assert_eq!(u64::from(player.load_seq), tag);
    }

    #[test]
    fn stale_or_expired_background_video_accepts_only_the_replacement_load() {
        for expired in [false, true] {
            let (mut player, tx) = playing_video();
            let old = u64::from(player.load_seq);
            player.enter_background(30);
            if expired {
                // No ticks while suspended. A recent event cannot extend the keep deadline.
                player.background_since = Some(Instant::now() - Duration::from_secs(31));
            } else {
                player.last_event_at = Some(Instant::now() - Duration::from_secs(6));
            }
            player.return_to_foreground();
            assert_eq!(player.phase, Phase::Loading);
            assert_eq!(player.start_at, 12.0);
            let new = u64::from(player.load_seq);
            assert_ne!(old, new);
            tx.send((TAG_LOAD_BIT | old, r#"{"mediaId":"late"}"#.into())).unwrap();
            tx.send((TAG_LOAD_BIT | new, r#"{"mediaId":"replacement"}"#.into())).unwrap();
            tx.send((TAG_EVENTS_BIT | old, r#"{"endOfStream":true}"#.into())).unwrap();
            tx.send((TAG_EVENTS_BIT | new, r#"{"playing":{}}"#.into())).unwrap();
            player.tick();
            assert_eq!(player.media_id.as_deref(), Some("replacement"));
            assert_eq!(player.phase, Phase::Playing);
            assert!(player.seek_wait.is_some());
        }
    }

    #[test]
    fn a_video_that_ended_while_kept_is_not_restarted() {
        let (mut player, tx) = playing_video();
        player.enter_background(30);
        tx.send((TAG_EVENTS_BIT | u64::from(player.load_seq), r#"{"endOfStream":true}"#.into())).unwrap();
        player.return_to_foreground();
        assert_eq!(player.phase, Phase::Ended);
        assert!(!player.media_id_present());
    }

    #[test]
    fn media_log_redacts_signed_urls_in_mixed_protocol_order() {
        let text = "https://example.test/a?sample=1 http://example.test/b?sample=2 https://example.test/c?sample=3";
        assert_eq!(sanitize_luna_log(text), "https://example.test/a http://example.test/b https://example.test/c");
    }
}
