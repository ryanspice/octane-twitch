//! Auto stepping down (bolli player/bandwidth.ts lowerTo, native-engine.ts stalled): the TV's own player cannot be
//! measured, so Auto starts at the best quality (bolli's first guess, 12 Mbit/s, fits 1080p60). A playback whose
//! picture stalls twice within a while steps one quality down, and Auto's picks stay there or below for the rest of
//! the app's run (nothing measured would raise them again). Waits right after a load or a seek are the start filling
//! up, not stalls. A quality the viewer picked, and clips, are never stepped down.

use super::*;

/// Two stalls this close together step Auto one quality down.
const STALL_WINDOW: Duration = Duration::from_secs(30);
/// A wait this soon after a load or a seek is the start filling up, not a stall.
const SETTLE: Duration = Duration::from_secs(3);

/// Count observed decoder clock movement, excluding proxy startup and
/// time spent paused, stalled, or waiting for a network response.
#[derive(Default)]
struct StablePicture {
    span: Option<(Instant, Instant, u32)>,
}

impl StablePicture {
    fn observe(&mut self, position_at: Option<Instant>, buffering: u32) -> bool {
        let Some(at) = position_at else {
            self.span = None;
            return false;
        };
        let start = match self.span {
            Some((start, last, count)) if count == buffering && at >= last && at.duration_since(last) < SETTLE => start,
            _ => at,
        };
        self.span = Some((start, at, buffering));
        at.duration_since(start) >= Duration::from_secs(10)
    }
}

#[derive(Default)]
pub(super) struct OutageNotice {
    since: Option<Instant>,
    shown: bool,
}

impl OutageNotice {
    fn update(&mut self, now: Instant, down: bool) -> bool {
        if !down {
            *self = Self::default();
            return false;
        }
        if !self.shown && now.duration_since(*self.since.get_or_insert(now)) >= Duration::from_secs(2) {
            self.shown = true;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hd_restore_needs_ten_seconds_of_moving_video_after_startup_or_stall() {
        let mut s = StablePicture::default();
        let start = Instant::now();
        let at = |t| Some(start + Duration::from_secs(t));
        assert!(!s.observe(None, 0));
        for t in 15..25 { assert!(!s.observe(at(t), 0)); }
        assert!(s.observe(at(25), 0));
        assert!(!s.observe(at(26), 1));
        for t in 27..36 { assert!(!s.observe(at(t), 1)); }
        assert!(!s.observe(at(39), 1));
        assert!(!s.observe(None, 1));
        for t in 40..50 { assert!(!s.observe(at(t), 1)); }
        assert!(s.observe(at(50), 1));
    }

    #[test]
    fn notice_waits_for_sustained_outage_and_rearms_after_recovery() {
        let mut notice = OutageNotice::default();
        let start = Instant::now();
        assert!(!notice.update(start, true));
        assert!(!notice.update(start + Duration::from_secs(1), true));
        assert!(notice.update(start + Duration::from_secs(2), true));
        assert!(!notice.update(start + Duration::from_secs(3), true));
        assert!(!notice.update(start + Duration::from_secs(4), false));
        assert!(!notice.update(start + Duration::from_secs(5), true));
        assert!(notice.update(start + Duration::from_secs(7), true));
    }
}

/// What the stalls of the playback on screen tell.
pub(super) struct Stalls {
    /// The player's stall count last seen.
    seen: u32,
    /// The last load, seek or pause (stalls right after are not counted), the position then, and the last stall.
    settle: Instant,
    pos: f64,
    last: Option<Instant>,
    /// Auto's ceiling for the run (a height; None: the best).
    pub(super) cap: Option<u32>,
    /// Test hook {"stalls":N}: N stalls made up, one every 8 s of settled playback.
    fake: u32,
    /// The account's 1440p was left for a commercial break: when, and whether the guest's playback saw the break.
    pub(super) high_off: Option<Instant>,
    saw_break: bool,
    stable_picture: StablePicture,
    /// When the 1440p came back after a break; a break again soon after: this stream stays at the guest's qualities.
    high_back: Option<Instant>,
    pub(super) high_stay: bool,
    pub(super) wd: ot_core::watchdog::LiveWatchdog,
    last_fatal: Option<String>,
    pub(super) outage_notice: OutageNotice,
}

impl Default for Stalls {
    fn default() -> Self {
        Stalls {
            seen: 0,
            settle: Instant::now(),
            pos: 0.0,
            last: None,
            cap: None,
            fake: 0,
            high_off: None,
            saw_break: false,
            stable_picture: StablePicture::default(),
            high_back: None,
            high_stay: false,
            wd: ot_core::watchdog::LiveWatchdog::new(),
            last_fatal: None,
            outage_notice: OutageNotice::default(),
        }
    }
}

impl Stalls {
    /// The "second break in a minute" rule belongs to one channel and one quality choice.
    pub(super) fn reset_high(&mut self) {
        self.high_off = None;
        self.saw_break = false;
        self.stable_picture = StablePicture::default();
        self.high_back = None;
        self.high_stay = false;
    }
}

impl App {
    /// Test hook {"stalls":N}.
    #[cfg(feature = "test-hooks")]
    pub fn fake_stalls(&mut self, n: u32) {
        self.stalls.fake = n;
    }

    /// Every frame: a stall of the playback on screen, and two close together step Auto one quality down.
    pub(super) fn stall_tick(&mut self, player: &mut Player) {
        let live = self.screen == Screen::Player && self.playing.as_ref().is_some_and(|c| c.kind == Kind::Stream)
            && !player.is_vod() && self.gating == Gating::Open;
        let playback = live.then(|| player.proxy.playback_state());
        let st = &mut self.stalls;
        if st.fake > 0 && st.settle.elapsed() >= SETTLE + Duration::from_secs(5) && st.last.is_none_or(|t| t.elapsed() >= Duration::from_secs(8)) {
            st.fake -= 1;
            player.buffering += 1;
        }
        let stalled = player.buffering > st.seen;
        st.seen = player.buffering;
        let playing = self.screen == Screen::Player && player.phase == Phase::Playing && !player.paused && player.first_frame_ms.is_some();
        // (a seek: the position jumps)
        if playback.as_ref().is_some_and(|s| s.in_break) {
            // Neither a deliberate gap nor a splice measures network capacity.
            st.settle = Instant::now();
            st.last = None;
        } else if !playing || (player.position - st.pos).abs() > 3.0 {
            st.settle = Instant::now();
        }
        st.pos = player.position;
        let close = st.last.is_some_and(|t| t.elapsed() < STALL_WINDOW);
        if stalled && playing && st.settle.elapsed() >= SETTLE {
            st.last = Some(Instant::now());
            crate::log(&format!("stall: the picture waits{}", if close { " (twice)" } else { "" }));
            if close && self.prefs.remembered_quality.is_none() && self.playing.as_ref().is_some_and(|c| c.kind != Kind::Clip) {
                self.stalls.last = None;
                self.step_down(player);
            }
        }
        if let Some(state) = playback {
            let now_ms = self.t0.elapsed().as_millis() as u64;
            // Replay has its own startup and clock timeout. Its position is
            // unrelated to the live decoder's watchdog or quality selection.
            if player.replaying() {
                self.stalls.wd.reset_for_load(now_ms);
                return;
            }
            let network_down = state.network_down;
            if self.stalls.outage_notice.update(Instant::now(), network_down) {
                self.toast(tr("Connection lost. Reconnecting…"));
            }
            if player.seen_time && player.last_pos_at.is_some() {
                self.stalls.wd.on_time(player.position, now_ms);
            }
            let waiting = state.break_picture == ot_core::server::BreakPicture::Waiting;
            if (waiting || state.prepare_replay) && state.break_advancing {
                if !network_down && self.playing.as_ref().is_some_and(|c| c.id.eq_ignore_ascii_case(&player.login)) {
                    player.try_break_replay(state.replay, state.prepare_replay);
                }
                if waiting {
                    self.stalls.wd.wait_for_clean_video(now_ms, state.progress);
                    return;
                }
            }
            let fatal = player.live_fatal.take();
            if let Some(ref msg) = fatal {
                self.stalls.last_fatal = Some(msg.clone());
            }
            let playing_live = player.phase == Phase::Playing && !player.paused;
            let loading_live = player.watch_live_load();
            self.stalls.wd.set_loading(loading_live, now_ms);
            let action = self.stalls.wd.tick_full(
                now_ms,
                playing_live,
                state.progress,
                fatal.is_some(),
                self.prefs.remembered_quality.is_none(),
                waiting,
                network_down,
            );
            if playing_live && !self.stalls.wd.has_pending_fatal() {
                self.stalls.last_fatal = None;
            }
            match action {
                ot_core::watchdog::WatchAction::None => {}
                ot_core::watchdog::WatchAction::Reload => {
                    let why = self.stalls.last_fatal.take().unwrap_or_else(|| {
                        if loading_live { "loading stuck".into() } else { "picture still".into() }
                    });
                    player.reload_pipeline(&why);
                }
                ot_core::watchdog::WatchAction::StepDownAndReload => {
                    crate::log("stall: stepping down after repeated live freezes");
                    let why = self.stalls.last_fatal.take().unwrap_or_else(|| {
                        if loading_live { "loading stuck".into() } else { "picture still".into() }
                    });
                    if !self.step_down(player) {
                        player.reload_pipeline(&why);
                    }
                }
                ot_core::watchdog::WatchAction::Ended => {
                    // Still picture, proxy silent for minutes: the stream ended without the proxy
                    // naming it offline. The watchdog only says Ended when the proxy is NOT in a
                    // network-class outage, so outside a break this ends the stream as before —
                    // and inside a break it is the latched-break escape: a break the proxy keeps
                    // refreshing (healthy class) yet has published nothing through for minutes is
                    // a dead stream, not a long pod to wait out forever. (During a real outage
                    // the watchdog never produces Ended, so this cannot eject on a Wi-Fi drop.)
                    if !player.proxy.network_down() {
                        self.stalls.last_fatal = None;
                        crate::log(if player.in_break() {
                            "stall: live stream ended in a latched break (picture still, proxy silent)"
                        } else {
                            "stall: live stream ended (picture still, proxy silent)"
                        });
                        player.mark_ended();
                    }
                }
                ot_core::watchdog::WatchAction::GiveUp => {
                    self.stalls.last_fatal = None;
                    crate::log("stall: live playback failed after repeated reloads");
                    let why = if network_down { "Twitch network unavailable" } else { "Playback stopped responding." };
                    player.fail(why);
                }
            }
        } else {
            self.stalls.outage_notice = OutageNotice::default();
        }
    }

    /// Twitch's 1440p is HEVC and a commercial break's backup is H.264: the TV's player cannot switch codec in the
    /// same playback (the picture stops). As bolli on a webOS without changeType, the stream starts again at the
    /// guest's best for the break, and at the 1440p once the guest's playback saw the break end (observed, or
    /// a stable 10s). A break again within a minute of coming back keeps the guest's (1080p) for the stream:
    /// two restarts per break otherwise ping-pong. The saw_break wait is bounded (240s) so an empty-batch
    /// in_break latch cannot pin 1080p forever.
    pub(super) fn high_tick(&mut self, player: &mut Player) {
        if self.screen != Screen::Player || player.replaying() || self.stalls.high_stay || self.gating != Gating::Open
            || !matches!(player.phase, Phase::Loading | Phase::Playing) || player.paused {
            self.stalls.stable_picture.span = None;
            return;
        }
        // (a live stream rewound plays its recording: no live session to start again)
        if !self.playing.as_ref().is_some_and(|c| c.kind == Kind::Stream) {
            self.stalls.high_off = None;
            return;
        }
        let state = player.proxy.playback_state();
        match self.stalls.high_off {
            None if state.high && state.in_break && state.break_picture != ot_core::server::BreakPicture::Waiting => {
                let again_soon = self.stalls.high_back.is_some_and(|t| t.elapsed() < Duration::from_secs(60));
                if again_soon {
                    // Repeat break soon after restoring: stay at 1080p for
                    // this stream instead of ping-ponging two restarts per
                    // break (Neon #1/#8; re-zapping or re-picking resets).
                    self.stalls.high_stay = true;
                    crate::log("high: a break soon after the 1440p came back: stays at 1080p for this stream");
                } else {
                    crate::log("high: a commercial break under the 1440p: the stream starts again at 1080p");
                }
                self.stalls.high_off = Some(Instant::now());
                self.stalls.saw_break = false;
                self.stalls.stable_picture.span = None;
                player.proxy.set_max_height(1080);
                player.restart_live();
            }
            // (the guest's session is published within a moment: what showed before is the 1440p's)
            Some(t) if !self.stalls.high_stay && t.elapsed() >= SETTLE => {
                self.stalls.saw_break |= state.in_break;
                // Restore only on observed truth: the break was seen AND has
                // ended. If the guest session never observed a break (fast
                // break missed between polls), wait until the 1080p session
                // is stable instead of a blind 60 s guess: restore after
                // 10 s of continuous no-break *with position advancing*.
                // Stable path additionally requires the picture to be
                // advancing (seen_time + a fresh position), not merely the
                // Playing phase label (Neon #8): a stalled 1080p session
                // must not blind-restart into the same break.
                let advancing = player.phase == Phase::Playing && player.seen_time
                    && player.last_pos_at.is_some_and(|p| p.elapsed() < SETTLE);
                let healthy = player.last_pos_at.filter(|_| advancing && !state.in_break && !state.network_down);
                let stable = self.stalls.stable_picture.observe(healthy, player.buffering);
                let over = if self.stalls.saw_break {
                    // Bounded: an empty-batch in_break latch cannot pin
                    // 1080p forever (240s cap — normal pods run 2-3 min), and
                    // restore needs the picture actually moving.
                    (!state.in_break && advancing) || (!state.break_advancing && t.elapsed() >= Duration::from_secs(240))
                } else {
                    stable
                };
                if over {
                    if self.stalls.saw_break {
                        crate::log("high: the break is over: back to the 1440p");
                    } else {
                        crate::log("high: no break observed on the guest session; stable 10s: back to the 1440p");
                    }
                    self.stalls.high_off = None;
                    self.stalls.high_back = Some(Instant::now());
                    player.proxy.set_max_height(self.effective_max_height());
                    player.restart_live();
                }
            }
            _ => {}
        }
    }

    /// Auto one quality below the one playing, for the rest of the run. (Auto (max) never steps down.)
    fn step_down(&mut self, player: &mut Player) -> bool {
        if self.auto_max() {
            return false;
        }
        let live = self.playing.as_ref().is_some_and(|c| c.kind == Kind::Stream);
        let heights: Vec<u32> = if live {
            player.proxy.qualities().0.iter().map(|q| q.1).collect()
        } else {
            self.vod_q.iter().map(|q| q.1).collect()
        };
        let now = if live {
            let (qs, cur) = player.proxy.qualities();
            // (the source plays as "chunked": the tallest)
            qs.iter().find(|q| q.0 == cur).map(|q| q.1).unwrap_or_else(|| heights.iter().copied().max().unwrap_or(0))
        } else {
            // (Auto on a past broadcast plays its best, or under the run's ceiling)
            self.vod_q.iter().find(|q| self.stalls.cap.is_none_or(|c| q.1 <= c)).map(|q| q.1).unwrap_or(0)
        };
        let Some(lower) = heights.iter().copied().filter(|h| *h > 0 && *h < now).max() else { return false };
        crate::log(&format!("stall: Auto steps down from {now}p to {lower}p"));
        self.stalls.cap = Some(lower);
        if live {
            player.proxy.set_max_height(lower);
            player.restart_live();
        } else {
            let url = self.vod_url(player);
            let at = player.position;
            player.play_url(&url, true, at);
        }
        true
    }
}
