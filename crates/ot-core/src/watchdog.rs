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
    /// Max time (ms) a still is tolerated while suppressed (ads fallback):
    /// past this the trigger acts normally — suppression is a grace, not
    /// an indefinite mute (a genuinely dead pipeline must still reload).
    pub const SUPPRESS_MAX_MS: u64 = 30_000;
    /// Grace period (ms) after proxy resumes advancing so the TV can recover naturally.
    pub const PROXY_RESUME_GRACE_MS: u64 = 4_000;

    pub fn new() -> Self {
        Self {
            seen_time: false,
            last_pos: -1.0,
            last_pos_ms: 0,
            loading_since_ms: None,
            pending_fatal: false,
            stalled_at: None,
            seq_moved_at_ms: None,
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

    pub fn on_time(&mut self, pos_s: f64, now_ms: u64) {
        self.seen_time = true;
        if self.last_pos < 0.0 || (pos_s - self.last_pos).abs() > 0.01 {
            self.last_pos = pos_s;
            self.last_pos_ms = now_ms;
            self.stalled_at = None;
            self.seq_moved_at_ms = None;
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
        self.tick_inner(now_ms, playing, progress, fatal_event, can_step_down, false)
    }

    /// Like tick, but a non-fatal still trigger returns None without
    /// counting a phantom reload (ads-fallback degraded state). Fatal
    /// events still act; GiveUp can never be produced while suppressed.
    pub fn tick_suppressing_still(
        &mut self,
        now_ms: u64,
        playing: bool,
        progress: Progress,
        fatal_event: bool,
        can_step_down: bool,
    ) -> WatchAction {
        self.tick_inner(now_ms, playing, progress, fatal_event, can_step_down, true)
    }

    fn tick_inner(
        &mut self,
        now_ms: u64,
        playing: bool,
        progress: Progress,
        fatal_event: bool,
        can_step_down: bool,
        suppress_still: bool,
    ) -> WatchAction {
        self.reload_times_ms.retain(|&t| now_ms.saturating_sub(t) <= Self::AGAIN_MS);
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
                now_ms.saturating_sub(moved_at) >= Self::PROXY_RESUME_GRACE_MS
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
}
