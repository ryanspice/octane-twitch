//! Pure live-playback watchdog and `com.webos.media` event classifier.
//!
//! Detects silent live picture freezes (where `currentTime` stops advancing while the local proxy
//! continues publishing new segments), pipeline deaths (`"is not running"`), and fatal media errors,
//! deciding when to reload the pipeline, step down quality, or give up.

/// Extracts the first numeric value after `key` in a JSON payload (handles nested objects such as
/// `{"currentTime":{"currentTime":8580}}`, as Stremio Origin reads them).
pub fn parse_json_num(payload: &str, key: &str) -> Option<f64> {
    let mut from = 0;
    while let Some(i) = payload[from..].find(key) {
        let rest = payload[from + i + key.len()..].trim_start();
        let n: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        if let Ok(v) = n.parse() {
            return Some(v);
        }
        from += i + key.len();
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveMediaEvent {
    None,
    Playing,
    BufferingStart,
    BufferingEnd,
    Paused,
    Ended,
    PipelineDied(String),
    FatalError(String),
}

/// Classifies a `com.webos.media/subscribe` event payload for a live stream.
pub fn classify_live_event(payload: &str) -> LiveMediaEvent {
    if payload.contains("is not running") {
        return LiveMediaEvent::PipelineDied(short_detail(payload));
    }
    if payload.contains("endOfStream") {
        return LiveMediaEvent::Ended;
    }
    let has_no_error = payload.contains("\"No Error\"");
    let has_error_text = payload.contains("\"errorText\"") && !has_no_error;
    let has_error_obj = payload.contains("\"error\"") && !has_no_error;
    let return_false = payload.contains("\"returnValue\":false") || payload.contains("\"returnValue\": false");
    if has_error_text || has_error_obj || (return_false && !has_no_error) {
        if let Some(code) = parse_json_num(payload, "\"errorCode\":") {
            let code_i = code as i64;
            // Error 200 is unsupported audio (picture continues: Stremio Origin video_webos.c:269);
            // code 0 with "No Error" is harmless.
            if code_i == 200 || (code_i == 0 && has_no_error) {
                return LiveMediaEvent::None;
            }
        }
        return LiveMediaEvent::FatalError(short_detail(payload));
    }
    if payload.contains("\"playing\"") {
        LiveMediaEvent::Playing
    } else if payload.contains("\"bufferingStart\"") {
        LiveMediaEvent::BufferingStart
    } else if payload.contains("\"bufferingEnd\"") {
        LiveMediaEvent::BufferingEnd
    } else if payload.contains("\"paused\"") {
        LiveMediaEvent::Paused
    } else {
        LiveMediaEvent::None
    }
}

fn short_detail(payload: &str) -> String {
    payload.replace('\n', " ").chars().take(200).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchAction {
    None,
    Reload,
    StepDownAndReload,
    GiveUp,
    /// The picture is still (or stuck loading) and the proxy has published nothing for minutes:
    /// the stream itself ended without an offline verdict the proxy could name — reloading would
    /// only re-ask a dead channel. The caller lands the player in its ended handling instead.
    Ended,
}

/// Progress token (generation, seq): seq resets per session epoch, so
/// comparisons must be lexicographic on the pair — a bare seq compares a
/// new session's small numbers against the old session's latch.
type Progress = (u64, u64);

/// Watches live playback progress (`currentTime` vs proxy progress) and fatal events.
pub struct LiveWatchdog {
    seen_time: bool,
    last_pos: f64,
    last_pos_ms: u64,
    loading_since_ms: Option<u64>,
    pending_fatal: bool,
    stalled_at: Option<Progress>,
    seq_moved_at_ms: Option<u64>,
    held_for_ads: bool,
    last_progress: Progress,
    progress_changed_ms: u64,
    progress_seen: bool,
    reload_times_ms: Vec<u64>,
    pub total_reloads: u32,
}

impl Default for LiveWatchdog {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveWatchdog {
    /// Picture must remain still this long (ms) before triggering a reload.
    pub const STILL_MS: u64 = 10_000;
    /// A loaded pipeline stuck in `Loading` this long (ms) while the proxy
    /// advances segments triggers a reload (entry holds freeze progress so they
    /// never trigger).
    pub const LOAD_STALL_MS: u64 = 15_000;
    /// Window (ms) in which repeated reloads count toward stepping down / giving up.
    pub const AGAIN_MS: u64 = 60_000;
    /// Maximum reloads allowed within `AGAIN_MS` before giving up.
    pub const MAX_RELOADS_WINDOW: usize = 3;
    /// Minimum gap (ms) between fatal-event reloads.
    pub const RELOAD_COOLDOWN_MS: u64 = 5_000;
    /// Max time (ms) a still is tolerated while suppressed without fresh break evidence:
    /// past this the trigger acts normally — suppression is a grace, not
    /// an indefinite mute (a genuinely dead pipeline must still reload).
    pub const SUPPRESS_MAX_MS: u64 = 30_000;
    /// Grace period (ms) after proxy resumes advancing so the TV can recover naturally.
    pub const PROXY_RESUME_GRACE_MS: u64 = 4_000;
    /// A playing picture still this long (ms) with the proxy publishing nothing new is a stream
    /// that ended silently ([`WatchAction::Ended`]), not a stall to reload.
    pub const PROXY_DEAD_PLAYING_MS: u64 = 180_000;
    /// A pipeline stuck loading can wait longer than a previously moving picture.
    pub const PROXY_DEAD_LOADING_MS: u64 = 240_000;

    pub fn new() -> Self {
        Self {
            seen_time: false,
            last_pos: -1.0,
            last_pos_ms: 0,
            loading_since_ms: None,
            pending_fatal: false,
            stalled_at: None,
            seq_moved_at_ms: None,
            held_for_ads: false,
            last_progress: (0, 0),
            progress_changed_ms: 0,
            progress_seen: false,
            reload_times_ms: Vec::new(),
            total_reloads: 0,
        }
    }

    pub fn reset_for_load(&mut self, now_ms: u64) {
        self.seen_time = false;
        self.last_pos = -1.0;
        self.last_pos_ms = now_ms;
        self.loading_since_ms = None;
        self.pending_fatal = false;
        self.stalled_at = None;
        self.seq_moved_at_ms = None;
        self.held_for_ads = false;
        // relearned next tick: a reload must not inherit the old session's frozen-progress age
        // (and an Ended verdict must not repeat at once)
        self.progress_seen = false;
    }

    pub fn reset_for_channel(&mut self) {
        self.reset_for_load(0);
        self.reload_times_ms.clear();
        self.total_reloads = 0;
    }

    /// Tracks whether a live pipeline is loaded (`media_id.is_some()`) and still
    /// waiting in `Loading` (not paused). Cleared once playback starts or resets.
    pub fn set_loading(&mut self, loading: bool, now_ms: u64) {
        if loading {
            self.loading_since_ms.get_or_insert(now_ms);
        } else {
            self.loading_since_ms = None;
        }
    }

    pub fn has_pending_fatal(&self) -> bool {
        self.pending_fatal
    }

    /// The upstream still advances, but there is no clean video to feed the
    /// player. Do not count this as a frozen player or a silent stream. Keep
    /// pending fatal events so the first usable segment can trigger recovery.
    pub fn wait_for_clean_video(&mut self, now_ms: u64, progress: Progress) {
        self.held_for_ads = true;
        self.last_progress = progress;
        self.progress_seen = true;
        self.progress_changed_ms = now_ms;
        // A sparse backup can deliver a segment every six seconds. The
        // picture changes to Waiting after four, just as the resume grace
        // expires. Keep that evidence through a short gap only. on_time()
        // clears it immediately if the decoder actually moves.
        if !self.seq_moved_at_ms.is_some_and(|t| now_ms.saturating_sub(t) <= 2 * Self::PROXY_RESUME_GRACE_MS) {
            self.stalled_at = Some(progress);
            self.seq_moved_at_ms = None;
        }
    }

    pub fn on_time(&mut self, pos_s: f64, now_ms: u64) {
        self.seen_time = true;
        if self.last_pos < 0.0 || (pos_s - self.last_pos).abs() > 0.01 {
            self.last_pos = pos_s;
            self.last_pos_ms = now_ms;
            self.stalled_at = None;
            self.seq_moved_at_ms = None;
            self.held_for_ads = false;
        }
    }

    pub fn tick(
        &mut self,
        now_ms: u64,
        playing: bool,
        progress: Progress,
        fatal_event: bool,
        can_step_down: bool,
    ) -> WatchAction {
        self.tick_inner(now_ms, playing, progress, fatal_event, can_step_down, false, false)
    }

    /// Like tick, but a non-fatal still trigger returns None without
    /// counting a phantom reload (temporary lack of clean video). Fatal
    /// events still act; GiveUp can never be produced while suppressed.
    pub fn tick_suppressing_still(
        &mut self,
        now_ms: u64,
        playing: bool,
        progress: Progress,
        fatal_event: bool,
        can_step_down: bool,
    ) -> WatchAction {
        self.tick_inner(now_ms, playing, progress, fatal_event, can_step_down, true, false)
    }

    /// Full tick with the proxy's refresh-failure class: `proxy_network_down` means
    /// the last refresh failed network-class and none has succeeded since, so a
    /// silent proxy is an outage — never evidence the stream ended (no `Ended`).
    /// `Ended` is deliberately NOT suppressed by `suppress_still`: a latched break
    /// with a healthy proxy and minutes of silence is a dead stream, not a freeze.
    pub fn tick_full(
        &mut self,
        now_ms: u64,
        playing: bool,
        progress: Progress,
        fatal_event: bool,
        can_step_down: bool,
        suppress_still: bool,
        proxy_network_down: bool,
    ) -> WatchAction {
        self.tick_inner(now_ms, playing, progress, fatal_event, can_step_down, suppress_still, proxy_network_down)
    }

    fn tick_inner(
        &mut self,
        now_ms: u64,
        playing: bool,
        progress: Progress,
        fatal_event: bool,
        can_step_down: bool,
        suppress_still: bool,
        proxy_network_down: bool,
    ) -> WatchAction {
        self.reload_times_ms.retain(|&t| now_ms.saturating_sub(t) <= Self::AGAIN_MS);
        if !self.progress_seen || progress != self.last_progress {
            self.last_progress = progress;
            self.progress_changed_ms = now_ms;
            self.progress_seen = true;
        }
        if fatal_event {
            self.pending_fatal = true;
        }
        let fatal = self.pending_fatal;
        let loading_since = if playing {
            self.loading_since_ms = None;
            None
        } else {
            self.loading_since_ms
        };
        if !playing && loading_since.is_none() && !fatal {
            return WatchAction::None;
        }

        // A stream that ended while the proxy could not name it offline (a refresh error matching
        // no offline string, or a playlist that simply stopped growing): the picture is still and
        // the proxy has published nothing for minutes. Reloading re-asks a dead channel forever,
        // so say Ended instead. A latched fatal keeps its reload path below. Never say Ended
        // while the proxy's silence is a network outage (its last refresh failed network-class):
        // the stream may be perfectly live behind the outage, and auto-nexting away from it
        // during a Wi-Fi drop was the failure this gate exists to prevent.
        if !fatal && !proxy_network_down {
            let frozen_ms = now_ms.saturating_sub(self.progress_changed_ms);
            let dead_playing = playing && self.seen_time && now_ms.saturating_sub(self.last_pos_ms) >= Self::STILL_MS && frozen_ms >= Self::PROXY_DEAD_PLAYING_MS;
            let dead_loading = loading_since.is_some_and(|s| now_ms.saturating_sub(s) >= Self::PROXY_DEAD_LOADING_MS) && frozen_ms >= Self::PROXY_DEAD_LOADING_MS;
            if dead_playing || dead_loading {
                self.reset_for_load(now_ms);
                return WatchAction::Ended;
            }
        }

        let (trigger, since_ms) = if fatal {
            let cooling = self.reload_times_ms.last().is_some_and(|&t| now_ms.saturating_sub(t) < Self::RELOAD_COOLDOWN_MS);
            if cooling {
                return WatchAction::None;
            }
            (true, now_ms)
        } else if playing && self.seen_time && now_ms.saturating_sub(self.last_pos_ms) >= Self::STILL_MS {
            let stalled = *self.stalled_at.get_or_insert(progress);
            let ready = if progress <= stalled {
                // Proxy itself has not published new segments (e.g. starved ad break): wait.
                false
            } else {
                let moved_at = *self.seq_moved_at_ms.get_or_insert(now_ms);
                // A webOS decoder can stay in Playing with a stopped clock
                // after a long ad hold. Once two fresh segments have arrived,
                // give it one second to move. One isolated segment, a channel
                // change or an unrelated network stall keeps the usual grace.
                let sustained = self.held_for_ads && !proxy_network_down && !suppress_still
                    && now_ms.saturating_sub(self.last_pos_ms) >= Self::SUPPRESS_MAX_MS
                    && progress.0 == stalled.0 && progress.1.saturating_sub(stalled.1) >= 2;
                let grace = if sustained { 1_000 } else { Self::PROXY_RESUME_GRACE_MS };
                now_ms.saturating_sub(moved_at) >= grace
            };
            (ready, self.last_pos_ms)
        } else if let Some(started) = loading_since {
            if now_ms.saturating_sub(started) >= Self::LOAD_STALL_MS {
                let stalled = *self.stalled_at.get_or_insert(progress);
                let ready = if progress <= stalled {
                    // Proxy itself has not published new segments (e.g. entry hold / starved break): wait.
                    false
                } else {
                    let moved_at = *self.seq_moved_at_ms.get_or_insert(now_ms);
                    now_ms.saturating_sub(moved_at) >= Self::PROXY_RESUME_GRACE_MS
                };
                (ready, started)
            } else {
                (false, started)
            }
        } else {
            (false, now_ms)
        };

        if !trigger {
            return WatchAction::None;
        }
        // Suppressed stills never count and never escalate to GiveUp —
        // but only within the grace window: stillness past SUPPRESS_MAX_MS
        // is a genuinely dead pipeline and must reload normally.
        if suppress_still && !fatal
            && now_ms.saturating_sub(since_ms) < Self::SUPPRESS_MAX_MS {
            return WatchAction::None;
        }

        if self.reload_times_ms.len() >= Self::MAX_RELOADS_WINDOW {
            return WatchAction::GiveUp;
        }
        let again = !self.reload_times_ms.is_empty();
        self.reload_times_ms.push(now_ms);
        self.total_reloads += 1;
        self.reset_for_load(now_ms);
        if again && can_step_down {
            WatchAction::StepDownAndReload
        } else {
            WatchAction::Reload
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_ad_hold_waits_for_real_video_then_recovers_without_stepping_down() {
        let mut wd = LiveWatchdog::new();
        wd.on_time(330.788, 0);
        for at in (1_000..=155_000).step_by(1_000) {
            wd.wait_for_clean_video(at, (4, 166));
        }
        assert_eq!(wd.total_reloads, 0);
        assert_eq!(wd.tick(156_000, true, (4, 167), false, true), WatchAction::None);
        assert_eq!(wd.tick(157_500, true, (4, 167), false, true), WatchAction::None);
        assert_eq!(wd.tick(158_000, true, (4, 168), false, true), WatchAction::Reload);
        assert_eq!(wd.total_reloads, 1);
        wd.on_time(1.0, 159_000);
        assert_eq!(wd.tick(160_000, true, (4, 169), false, true), WatchAction::None);
    }

    #[test]
    fn sparse_clean_video_recovers_a_frozen_decoder_but_long_holds_get_fresh_grace() {
        let mut wd = LiveWatchdog::new();
        wd.on_time(1.0, 0);
        let start = LiveWatchdog::STILL_MS + 1;
        wd.wait_for_clean_video(start, (1, 5));
        assert_eq!(wd.tick(start + 1_000, true, (1, 6), false, true), WatchAction::None);
        wd.wait_for_clean_video(start + 5_000, (1, 6));
        assert_eq!(wd.tick(start + 7_000, true, (1, 7), false, true), WatchAction::Reload);

        let mut wd = LiveWatchdog::new();
        wd.on_time(1.0, 0);
        wd.wait_for_clean_video(start, (1, 5));
        wd.tick(start + 1_000, true, (1, 6), false, true);
        wd.wait_for_clean_video(start + 60_000, (1, 6));
        assert_eq!(wd.tick(start + 61_000, true, (1, 7), false, true), WatchAction::None);
    }

    #[test]
    fn fresh_ad_only_polls_can_outlast_the_dead_stream_timeout() {
        let mut wd = LiveWatchdog::new();
        wd.on_time(12.0, 1_000);
        for at in (2_000..=360_000).step_by(1_000) {
            wd.wait_for_clean_video(at, (1, 5));
        }
        assert_eq!(wd.tick(361_000, true, (1, 6), false, true), WatchAction::None);
        wd.on_time(13.0, 362_000);
        assert_eq!(wd.tick(370_000, true, (1, 7), false, true), WatchAction::None);
        assert_eq!(wd.total_reloads, 0);
        // A genuinely silent source can still end when break evidence stops.
        assert_eq!(wd.tick(560_000, true, (1, 7), false, true), WatchAction::Ended);
    }

    #[test]
    fn no_reload_without_seen_time() {
        let mut wd = LiveWatchdog::new();
        for t in (0..30_000).step_by(1_000) {
            assert_eq!(wd.tick(t, true, (0, (10 + t / 2_000) as u64), false, true), WatchAction::None);
        }
    }

    #[test]
    fn no_reload_while_proxy_is_frozen_then_reloads_after_grace() {
        let mut wd = LiveWatchdog::new();
        wd.on_time(12.0, 1_000);
        // Picture freezes at t=1_000, proxy also frozen at (0,5): must not reload.
        assert_eq!(wd.tick(11_000, true, (0, 5), false, true), WatchAction::None);
        assert_eq!(wd.tick(25_000, true, (0, 5), false, true), WatchAction::None);

        // Proxy resumes advancing at t=26_000: wait 4_000 ms grace before reloading.
        assert_eq!(wd.tick(26_000, true, (0, 6), false, true), WatchAction::None);
        assert_eq!(wd.tick(29_999, true, (0, 7), false, true), WatchAction::None);
        assert_eq!(wd.tick(30_000, true, (0, 7), false, true), WatchAction::Reload);
    }

    #[test]
    fn epoch_change_counts_as_progress_not_freeze() {
        // F2 regression: latch at old epoch seq=300; new session restarts
        // seq small under a newer generation. Bare-seq comparison would
        // compare 3 <= 300 forever and never reload. The pair must advance.
        let mut wd = LiveWatchdog::new();
        wd.on_time(12.0, 1_000);
        assert_eq!(wd.tick(11_000, true, (7, 300), false, true), WatchAction::None);
        // Epoch change mid-still: progress (8,1) > (7,300) lexicographically.
        assert_eq!(wd.tick(20_000, true, (8, 1), false, true), WatchAction::None);
        assert_eq!(wd.tick(24_000, true, (8, 2), false, true), WatchAction::Reload);
    }

    #[test]
    fn classify_live_events_handles_fatal_and_ignorable() {
        assert!(matches!(
            classify_live_event(r#"{"returnValue":false,"errorText":"com.webos.pipeline.1 is not running."}"#),
            LiveMediaEvent::PipelineDied(_)
        ));
        assert_eq!(classify_live_event(r#"{"endOfStream":{}}"#), LiveMediaEvent::Ended);
        assert!(matches!(
            classify_live_event(r#"{"errorCode":100,"errorText":"Playing error"}"#),
            LiveMediaEvent::FatalError(_)
        ));
        assert_eq!(
            classify_live_event(r#"{"errorCode":200,"errorText":"Audio codec unsupported"}"#),
            LiveMediaEvent::None
        );
        assert_eq!(classify_live_event(r#"{"errorCode":0,"errorText":"No Error"}"#), LiveMediaEvent::None);
        assert_eq!(classify_live_event(r#"{"playing":{}}"#), LiveMediaEvent::Playing);
    }

    #[test]
    fn second_freeze_steps_down_and_fourth_gives_up() {
        let mut wd = LiveWatchdog::new();
        assert_eq!(wd.tick(1_000, true, (0, 1), true, true), WatchAction::Reload);
        // Cooldown prevents immediate double reload.
        assert_eq!(wd.tick(3_000, true, (0, 2), true, true), WatchAction::None);
        assert_eq!(wd.tick(6_000, true, (0, 3), true, true), WatchAction::StepDownAndReload);
        assert_eq!(wd.tick(12_000, true, (0, 4), true, true), WatchAction::StepDownAndReload);
        assert_eq!(wd.tick(18_000, true, (0, 5), true, true), WatchAction::GiveUp);
    }

    #[test]
    fn fatal_during_cooldown_is_latched_and_fires_after_cooldown() {
        let mut wd = LiveWatchdog::new();
        // Initial fatal error triggers reload #1 at t=1_000.
        assert_eq!(wd.tick(1_000, true, (1, 10), true, true), WatchAction::Reload);
        // Reloaded pipeline dies 700ms later while still in Loading (during 5s cooldown).
        wd.set_loading(true, 1_700);
        assert_eq!(wd.tick(1_700, false, (1, 10), true, true), WatchAction::None);
        assert!(wd.has_pending_fatal());
        // Still cooling at t=5_999 (even with fatal_event=false because caller already consumed it).
        assert_eq!(wd.tick(5_999, false, (1, 12), false, true), WatchAction::None);
        // Cooldown expires at t=6_000: latched fatal fires even without a new fatal_event.
        assert_eq!(wd.tick(6_000, false, (1, 12), false, true), WatchAction::StepDownAndReload);
        assert!(!wd.has_pending_fatal());
    }

    #[test]
    fn loading_stuck_while_proxy_advances_reloads_but_entry_hold_does_not() {
        let mut wd = LiveWatchdog::new();
        // Entry hold: proxy progress stays at (1, 0) for 60s -> must NOT reload.
        for t in (0..=60_000).step_by(2_000) {
            wd.set_loading(true, t);
            assert_eq!(wd.tick(t, false, (1, 0), false, true), WatchAction::None);
        }
        // Proxy starts advancing at t=62_000 -> after 4s grace (t=66_000), reloads.
        wd.set_loading(true, 62_000);
        assert_eq!(wd.tick(62_000, false, (1, 1), false, true), WatchAction::None);
        assert_eq!(wd.tick(65_999, false, (1, 2), false, true), WatchAction::None);
        assert_eq!(wd.tick(66_000, false, (1, 3), false, true), WatchAction::Reload);
    }

    #[test]
    fn still_picture_and_silent_proxy_for_180s_reports_ended_not_reload() {
        let mut wd = LiveWatchdog::new();
        wd.on_time(12.0, 1_000);
        // Proxy frozen at (1, 9) from the first ticks; the still trigger alone never reloads
        // while the proxy does not advance — and must not either, until the dead threshold.
        assert_eq!(wd.tick(2_000, true, (1, 9), false, true), WatchAction::None);
        assert_eq!(wd.tick(30_000, true, (1, 9), false, true), WatchAction::None);
        assert_eq!(wd.tick(181_000, true, (1, 9), false, true), WatchAction::None);
        assert_eq!(wd.tick(182_000, true, (1, 9), false, true), WatchAction::Ended);
        // Once: the verdict rearms instead of repeating every tick.
        assert_eq!(wd.tick(183_000, true, (1, 9), false, true), WatchAction::None);
    }

    #[test]
    fn advancing_proxy_never_reports_ended_for_a_still_picture() {
        let mut wd = LiveWatchdog::new();
        wd.on_time(12.0, 1_000);
        assert_eq!(wd.tick(2_000, true, (1, 9), false, true), WatchAction::None);
        // Still picture, but the proxy keeps publishing: the stall path (Reload after the grace
        // period from the first observed movement), never Ended, however long the freeze lasts.
        assert_eq!(wd.tick(200_000, true, (1, 10), false, true), WatchAction::None);
        assert_eq!(wd.tick(400_000, true, (1, 11), false, true), WatchAction::None);
        assert_eq!(wd.tick(404_000, true, (1, 11), false, true), WatchAction::Reload);
    }

    #[test]
    fn network_down_proxy_never_reads_as_ended_until_the_outage_clears() {
        let mut wd = LiveWatchdog::new();
        wd.on_time(12.0, 1_000);
        assert_eq!(wd.tick_full(2_000, true, (1, 9), false, true, false, true), WatchAction::None);
        // Minutes of still picture + silent proxy: an outage, not an end.
        assert_eq!(wd.tick_full(182_000, true, (1, 9), false, true, false, true), WatchAction::None);
        assert_eq!(wd.tick_full(600_000, true, (1, 9), false, true, false, true), WatchAction::None);
        // The outage clears with the proxy still silent (the stream ended during it):
        // the aged silence now reads Ended at once.
        assert_eq!(wd.tick_full(601_000, true, (1, 9), false, true, false, false), WatchAction::Ended);
    }

    #[test]
    fn network_down_also_blocks_the_loading_dead_verdict() {
        let mut wd = LiveWatchdog::new();
        wd.set_loading(true, 0);
        assert_eq!(wd.tick_full(0, false, (1, 0), false, true, false, true), WatchAction::None);
        assert_eq!(wd.tick_full(300_000, false, (1, 0), false, true, false, true), WatchAction::None);
        assert_eq!(wd.tick_full(301_000, false, (1, 0), false, true, false, false), WatchAction::Ended);
    }

    #[test]
    fn ended_still_fires_while_still_suppressed_so_a_latched_break_can_escape() {
        // Ads-fallback suppression must not mute Ended: a break latched with a healthy
        // proxy and minutes of silence is a dead stream the caller ends (escape),
        // not a freeze to wait out forever.
        let mut wd = LiveWatchdog::new();
        wd.on_time(12.0, 1_000);
        assert_eq!(wd.tick_full(2_000, true, (1, 9), false, true, true, false), WatchAction::None);
        assert_eq!(wd.tick_full(182_000, true, (1, 9), false, true, true, false), WatchAction::Ended);
    }

    #[test]
    fn loading_dead_after_240s_when_proxy_silent_but_entry_hold_is_safe() {
        let mut wd = LiveWatchdog::new();
        wd.set_loading(true, 0);
        assert_eq!(wd.tick(0, false, (1, 0), false, true), WatchAction::None);
        // 180 s of frozen progress (an entry hold's whole budget): still just waiting.
        assert_eq!(wd.tick(180_000, false, (1, 0), false, true), WatchAction::None);
        assert_eq!(wd.tick(239_000, false, (1, 0), false, true), WatchAction::None);
        assert_eq!(wd.tick(240_000, false, (1, 0), false, true), WatchAction::Ended);
    }
}
