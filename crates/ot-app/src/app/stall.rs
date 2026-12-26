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

/// Retry history belongs to one channel and quality choice. A short
/// return to HEVC increases the delay without locking the viewer to AVC.
#[derive(Default)]
pub(super) struct HighRecovery {
    off: Option<Instant>,
    back: Option<Instant>,
    saw_break: bool,
    retry: Duration,
    stable_since: Option<Instant>,
}

impl HighRecovery {
    pub(super) fn clear(&mut self) -> bool {
        std::mem::take(self).off.is_some()
    }

    fn begin(&mut self, now: Instant) {
        self.retry = if self.back.is_some_and(|at| now.saturating_duration_since(at) < Duration::from_secs(60)) {
            (self.retry * 2).clamp(Duration::from_secs(240), Duration::from_secs(900))
        } else {
            Duration::ZERO
        };
        self.off = Some(now);
        self.saw_break = false;
        self.stable_since = None;
    }

    fn ready(&mut self, now: Instant, breaking: bool, progress: Option<Instant>) -> bool {
        let Some(start) = self.off else { return false };
        self.saw_break |= breaking;
        let Some(at) = progress.filter(|&at| !breaking && at >= start && now.saturating_duration_since(at) < SETTLE) else {
            self.stable_since = None;
            return false;
        };
        let elapsed = now.saturating_duration_since(start);
        let stable = at.saturating_duration_since(*self.stable_since.get_or_insert(at));
        if elapsed < SETTLE.max(self.retry) {
            return false;
        }
        // A guest who never saw the account's break needs a longer grace
        // period and ten seconds of actual decoder movement before retrying.
        self.saw_break || (elapsed >= Duration::from_secs(120) && stable >= Duration::from_secs(10))
    }
}

#[test]
fn guest_decoder_recovery_requires_progress_and_backs_off_per_channel() {
    let mut h = HighRecovery::default();
    let at = Instant::now();
    let t = |s| at + Duration::from_secs(s);
    h.begin(at);
    assert!(!h.ready(t(120), false, Some(t(1))));
    assert!(!h.ready(t(120), false, Some(t(120))));
    assert!(!h.ready(t(130), false, None));
    for s in 131..141 {
        assert!(!h.ready(t(s), false, Some(t(s))));
    }
    assert!(h.ready(t(141), false, Some(t(141))));
    for wait in [240, 480, 900] {
        h.back = Some(t(141));
        h.begin(t(145));
        assert!(!h.ready(t(148), true, Some(t(148))));
        assert!(!h.ready(t(144 + wait), false, Some(t(144 + wait))));
        assert!(h.ready(t(145 + wait), false, Some(t(145 + wait))));
    }
    assert!(h.clear());
    h.begin(t(146));
    assert!(!h.ready(t(149), true, Some(t(149))));
    assert!(!h.ready(t(150), false, None));
    assert!(h.ready(t(150), false, Some(t(150))));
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
    pub(super) high: HighRecovery,
    pub(super) wd: ot_core::watchdog::LiveWatchdog,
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
            high: HighRecovery::default(),
            wd: ot_core::watchdog::LiveWatchdog::new(),
        }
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
        let st = &mut self.stalls;
        if st.fake > 0 && st.settle.elapsed() >= SETTLE + Duration::from_secs(5) && st.last.is_none_or(|t| t.elapsed() >= Duration::from_secs(8)) {
            st.fake -= 1;
            player.buffering += 1;
        }
        let stalled = player.buffering > st.seen;
        st.seen = player.buffering;
        let playing = (self.screen == Screen::Player || self.pip.is_some()) && player.phase == Phase::Playing && !player.paused && player.first_frame_ms.is_some();
        // (a seek: the position jumps)
        if !playing || (player.position - st.pos).abs() > 3.0 {
            st.settle = Instant::now();
        }
        st.pos = player.position;
        let close = st.last.is_some_and(|t| t.elapsed() < STALL_WINDOW);
        if stalled && playing && st.settle.elapsed() >= SETTLE {
            st.last = Some(Instant::now());
            crate::log(&format!("stall: the picture waits{}", if close { " (twice)" } else { "" }));
            if close && self.qpick.is_none() && self.playing.as_ref().is_some_and(|c| c.kind != Kind::Clip) {
                self.stalls.last = None;
                self.step_down(player);
            }
        }
        if (self.screen == Screen::Player || self.pip.is_some())
            && self.playing.as_ref().is_some_and(|c| c.kind == Kind::Stream)
            && !player.is_vod()
            && self.gating == Gating::Open
        {
            let now_ms = self.t0.elapsed().as_millis() as u64;
            if player.seen_time && player.last_pos_at.is_some() {
                self.stalls.wd.on_time(player.position, now_ms);
            }
            let fatal = player.live_fatal.take();
            let playing_live = player.phase == Phase::Playing && !player.paused;
            match self.stalls.wd.tick(now_ms, playing_live, player.proxy.playlist_seq(), fatal.is_some(), self.qpick.is_none()) {
                ot_core::watchdog::WatchAction::None => {}
                ot_core::watchdog::WatchAction::Reload => {
                    let why = fatal.as_deref().unwrap_or("picture still");
                    player.reload_pipeline(why);
                }
                ot_core::watchdog::WatchAction::StepDownAndReload => {
                    crate::log("stall: stepping down after repeated live freezes");
                    if !self.step_down(player) {
                        let why = fatal.as_deref().unwrap_or("picture still");
                        player.reload_pipeline(why);
                    }
                }
                ot_core::watchdog::WatchAction::GiveUp => {
                    crate::log("stall: live playback failed after repeated reloads");
                    player.fail("Playback stopped responding.");
                }
            }
        }
    }

    /// webOS needs a new decoder when 1440p HEVC yields to an AVC backup.
    /// Keep a working guest picture until the live break is over.
    pub(super) fn high_tick(&mut self, player: &mut Player) {
        let high = &mut self.stalls.high;
        if (self.screen != Screen::Player && self.pip.is_none()) || player.paused || player.hold
            || player.is_vod() || self.gating != Gating::Open || !matches!(player.phase, Phase::Playing | Phase::Loading)
            || !self.playing.as_ref().is_some_and(|c| c.kind == Kind::Stream && c.id.eq_ignore_ascii_case(&player.login))
        {
            high.stable_since = None;
            return;
        }
        let now = Instant::now();
        if high.off.is_none() {
            if !player.proxy.high() || !player.in_break() {
                return;
            }
            high.begin(now);
            crate::log("high: starting the guest AVC decoder for this break");
            player.proxy.set_max_height(1080);
        } else {
            let progress = player.last_pos_at.filter(|_| player.phase == Phase::Playing && player.seen_time);
            if !high.ready(now, player.in_break(), progress) {
                return;
            }
            high.off = None;
            high.back = Some(now);
            let height = self.qpick.or(self.stalls.cap).unwrap_or(1080);
            if height <= 1080 {
                return;
            }
            crate::log("high: guest video advancing, restoring the selected quality");
            player.proxy.set_max_height(height);
        }
        let login = player.login.clone();
        player.play(&login);
    }

    /// Auto one quality below the one playing, for the rest of the run.
    fn step_down(&mut self, player: &mut Player) -> bool {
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
            let login = player.login.clone();
            player.play(&login);
        } else {
            let url = self.vod_url(player);
            let at = player.position;
            player.play_url(&url, true, at);
        }
        true
    }
}
