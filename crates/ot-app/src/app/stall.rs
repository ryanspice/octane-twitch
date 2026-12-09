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
    /// When the 1440p came back after a break; a break again soon after: this stream stays at the guest's qualities.
    high_back: Option<Instant>,
    pub(super) high_stay: bool,
    pub(super) wd: ot_core::watchdog::LiveWatchdog,
    last_fatal: Option<String>,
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
            high_back: None,
            high_stay: false,
            wd: ot_core::watchdog::LiveWatchdog::new(),
            last_fatal: None,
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
        let playing = self.screen == Screen::Player && player.phase == Phase::Playing && !player.paused && player.first_frame_ms.is_some();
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
        if self.screen == Screen::Player
            && self.playing.as_ref().is_some_and(|c| c.kind == Kind::Stream)
            && !player.is_vod()
            && self.gating == Gating::Open
        {
            let now_ms = self.t0.elapsed().as_millis() as u64;
            if player.seen_time && player.last_pos_at.is_some() {
                self.stalls.wd.on_time(player.position, now_ms);
            }
            let fatal = player.live_fatal.take();
            if let Some(ref msg) = fatal {
                self.stalls.last_fatal = Some(msg.clone());
            }
            let playing_live = player.phase == Phase::Playing && !player.paused;
            let loading_live = player.phase == Phase::Loading && !player.paused && player.media_id_present();
            self.stalls.wd.set_loading(loading_live, now_ms);
            // Mid-break with the ads fallback engaged the picture advancing
            // on ads is the intended degraded state: a still-reload would
            // only cut to Loading. Suppression lives inside the watchdog
            // (no phantom reload counts, no GiveUp from suppressed paths).
            let suppress = player.proxy.ads_fallback();
            let action = if suppress {
                self.stalls.wd.tick_suppressing_still(now_ms, playing_live, player.proxy.progress(), fatal.is_some(), self.qpick.is_none())
            } else {
                self.stalls.wd.tick(now_ms, playing_live, player.proxy.progress(), fatal.is_some(), self.qpick.is_none())
            };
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
                ot_core::watchdog::WatchAction::GiveUp => {
                    self.stalls.last_fatal = None;
                    crate::log("stall: live playback failed after repeated reloads");
                    player.fail("Playback stopped responding.");
                }
            }
        }
    }

    /// Twitch's 1440p is HEVC and a commercial break's backup is H.264: the TV's player cannot switch codec in the
    /// same playback (the picture stops). As bolli on a webOS without changeType, the stream starts again at the
    /// guest's best for the break, and at the 1440p once the guest's playback saw the break end (observed, or
    /// a stable 10s). A break again within a minute of coming back keeps the guest's (1080p) for the stream:
    /// two restarts per break otherwise ping-pong. The saw_break wait is bounded (90s) so an empty-batch
    /// in_break latch cannot pin 1080p forever.
    pub(super) fn high_tick(&mut self, player: &mut Player) {
        if self.screen != Screen::Player || self.stalls.high_stay {
            return;
        }
        // (a live stream rewound plays its recording: no live session to start again)
        if !self.playing.as_ref().is_some_and(|c| c.kind == Kind::Stream) {
            self.stalls.high_off = None;
            return;
        }
        let login = player.login.clone();
        // A re-resolve flipped the codec family mid-session: restart the
        // pipeline (same unload/load as a break) instead of splicing codecs.
        if player.proxy.codec_flipped() {
            crate::log("high: codec family flipped on re-resolve: restarting pipeline");
            player.play(&login);
            return;
        }
        match self.stalls.high_off {
            None if player.proxy.high() && player.in_break() => {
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
                player.proxy.set_max_height(1080);
                player.play(&login);
            }
            // (the guest's session is published within a moment: what showed before is the 1440p's)
            Some(t) if !self.stalls.high_stay && t.elapsed() >= SETTLE => {
                self.stalls.saw_break |= player.in_break();
                // Restore only on observed truth: the break was seen AND has
                // ended. If the guest session never observed a break (fast
                // break missed between polls), wait until the 1080p session
                // is stable instead of a blind 60 s guess: restore after
                // 10 s of continuous no-break *with position advancing*.
                // Stable path additionally requires the picture to be
                // advancing (seen_time + a fresh position), not merely the
                // Playing phase label (Neon #8): a stalled 1080p session
                // must not blind-restart into the same break.
                let advancing = player.seen_time
                    && player.last_pos_at.is_some_and(|p| p.elapsed() < Duration::from_secs(3));
                let over = if self.stalls.saw_break {
                    // Bounded: an empty-batch in_break latch cannot pin
                    // 1080p forever (240s cap — normal pods run 2-3 min), and
                    // restore needs the picture actually moving.
                    (!player.in_break() && advancing) || t.elapsed() >= Duration::from_secs(240)
                } else {
                    t.elapsed() >= Duration::from_secs(10)
                        && !player.in_break()
                        && advancing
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
                    player.play(&login);
                }
            }
            _ => {}
        }
    }

    /// Auto one quality below the one playing, for the rest of the run. (Auto (max) never steps down.)
    fn step_down(&mut self, player: &mut Player) -> bool {
        if self.qauto_max {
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
