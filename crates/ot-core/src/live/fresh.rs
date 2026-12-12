//! A new guest session sometimes carries live video when every warmed feed
//! is showing ads. Test one configured feed without blocking the refresher.

use super::{LiveSession, Segment, Timeline, Twitch, Upstream};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Default)]
pub(super) enum Trial {
    #[default]
    Idle,
    Checking {
        index: usize,
        result: Receiver<Confirmed>,
        // Dropping the sender wakes the worker on channel change or recovery.
        _cancel: Sender<()>,
    },
    Active { index: usize, original: Box<Upstream> },
    Spent,
}

pub(super) struct Confirmed {
    feed: Upstream,
    batch: Vec<Segment>,
    at: Instant,
}

/// An initial join can contain multiple cached segments. Establish a baseline
/// and require two later polls that each move the actual broadcast clock.
#[derive(Default)]
struct Progress {
    edge: u64,
    advances: u8,
    batch: Vec<Segment>,
}

impl Progress {
    fn observe(&mut self, batch: Vec<Segment>, live_title: &str, now_ms: u64) -> Option<bool> {
        if batch.is_empty() {
            return Some(false);
        }
        let previous = self.edge;
        for segment in &batch {
            let at = Timeline::program_time(segment);
            if segment.is_ad(live_title) || !segment.uri.starts_with("https://")
                || segment.duration <= 0.0 || segment.duration > 6.0 || at <= self.edge
                || now_ms.saturating_sub(at) > 90_000 || at.saturating_sub(now_ms) > 10_000 {
                return None;
            }
            self.edge = at;
        }
        if previous == 0 {
            return Some(false);
        }
        self.advances += 1;
        self.batch.extend(batch);
        Some(self.advances >= 2)
    }
}

fn confirm(tw: &Twitch, login: &str, mut feed: Upstream, cancelled: Receiver<()>) -> Option<Confirmed> {
    let mut progress = Progress::default();
    for poll in 0..5 {
        if poll != 0 && cancelled.recv_timeout(Duration::from_millis(1900)) != Err(RecvTimeoutError::Timeout) {
            return None;
        }
        let batch = feed.fetch_new_breaking(tw, login, true).ok()?;
        // No re-resolve, rollback, codec change or expired playlist in the trial.
        if feed.url.is_none() || feed.playing_high || feed.resets() > 0 || feed.cursor.next_seq.is_none() {
            return None;
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_millis() as u64;
        if progress.observe(batch, &tw.cfg.live_title, now)? {
            return Some(Confirmed { feed, batch: progress.batch, at: Instant::now() });
        }
    }
    None
}

impl LiveSession {
    pub(crate) fn fresh_status(&self) -> &'static str {
        match self.fresh {
            Trial::Idle => "idle",
            Trial::Checking { .. } => "checking",
            Trial::Active { .. } => "active",
            Trial::Spent => "finished",
        }
    }

    pub(super) fn check_fresh_feed(&mut self, tw: &Twitch) {
        if !self.timeline.in_break() || self.starved_refreshes < 3
            || !matches!(self.fresh, Trial::Idle)
            || !self.last_ad_at.is_some_and(|t| t.elapsed() < Duration::from_secs(15)) {
            return;
        }
        let Some(index) = self.backups.iter().position(|b| b.way.player_type == "site" && b.way.platform == "web") else {
            return;
        };
        let source = &self.backups[index];
        let feed = Upstream::new(source.way.clone(), source.max_height.min(1080));
        let mut guest = tw.clone();
        guest.auth = None;
        let login = self.login.clone();
        let (send, result) = mpsc::sync_channel(1);
        let (cancel, cancelled) = mpsc::channel();
        let worker = std::thread::Builder::new().name("ot-live-check".into()).spawn(move || {
            if let Some(confirmed) = confirm(&guest, &login, feed, cancelled) {
                let _ = send.send(confirmed);
            }
        });
        self.fresh = if worker.is_ok() {
            Trial::Checking { index, result, _cancel: cancel }
        } else {
            Trial::Spent
        };
    }

    pub(super) fn take_fresh_feed(&mut self) -> Option<(usize, Vec<Segment>)> {
        let Trial::Checking { index, result, .. } = &self.fresh else { return None };
        let index = *index;
        let candidate = match result.try_recv() {
            Err(TryRecvError::Empty) => return None,
            r => r.ok(),
        };
        self.fresh = Trial::Spent;
        let Confirmed { feed, mut batch, at } = candidate?;
        if self.starved_refreshes == 0 || !self.timeline.in_break() || at.elapsed() >= Duration::from_secs(4)
            || !self.last_ad_at.is_some_and(|t| t.elapsed() < Duration::from_secs(15)) {
            return None;
        }
        batch.retain(|s| self.timeline.advances_edge(s));
        batch.first_mut()?.discontinuity = true;
        self.activate_trial(index, feed);
        Some((index, batch))
    }

    fn activate_trial(&mut self, index: usize, feed: Upstream) {
        // Reuse an existing polling slot. No permanent extra GET per tick.
        // A confirmed trial must not wait for the old feed's outstanding
        // request. Dropping its receiver also makes late writes impossible.
        self.pending[index] = None;
        let original = Box::new(std::mem::replace(&mut self.backups[index], feed));
        self.fresh = Trial::Active { index, original };
        self.backup_gap[index] = false;
        self.backup_at = index;
        self.backup_idle_polls = 0;
        self.backup_err_streak = 0;
    }

    /// Only carry the feed that actually contributed the latest clean picture.
    pub(crate) fn trial_for_downshift(&self) -> Option<&Upstream> {
        let Trial::Active { index, .. } = &self.fresh else { return None };
        let feed = &self.backups[*index];
        (self.main.playing_high && self.timeline.in_break() && self.last_backup == Some(*index)
            && feed.url.is_some() && feed.last_batch_ads == 0 && feed.cursor.next_seq.is_some()
            && feed.last_new.is_some_and(|at| at.elapsed() < Upstream::BACKUP_STALL)).then_some(feed)
    }

    pub(crate) fn resume_trial(&mut self, feed: Upstream) {
        if feed.last_new.is_none_or(|at| at.elapsed() >= Upstream::BACKUP_STALL) { return; }
        let Some(index) = self.backups.iter().position(|b| b.way == feed.way) else { return };
        // The clean pool was restored first. Keep its original slot for
        // break end, even if the very first new main poll is already clean.
        self.activate_trial(index, feed);
        self.was_breaking = true;
    }

    pub(super) fn retire_stalled_trial(&mut self) {
        if let Trial::Active { index, .. } = &self.fresh {
            let feed = &self.backups[*index];
            if feed.url.is_none() || feed.last_batch_ads > 0 || feed.last_new.is_none_or(|at| at.elapsed() > Upstream::BACKUP_STALL) {
                self.restore_warm_feed();
            }
        }
    }

    pub(super) fn restore_warm_feed(&mut self) {
        if !matches!(self.fresh, Trial::Active { .. }) { return; }
        if let Trial::Active { index, original } = std::mem::replace(&mut self.fresh, Trial::Spent) {
            self.pending[index] = None;
            self.backups[index] = *original;
            self.backup_gap[index] = true;
        }
    }

    #[cfg(test)]
    pub(crate) fn simulate_trial_picture(&mut self) {
        let ad = crate::hls::parse_media("#EXTINF:2,ad\nad.ts", "https://example.test/ad.m3u8", "").segments;
        let video = crate::hls::parse_media("#EXTINF:2,live\nnext.ts", "https://example.test/fresh.m3u8", "").segments;
        let index = self.backups.iter().position(|b| b.way.player_type == "site").unwrap();
        let mut feed = Upstream::new(self.backups[index].way.clone(), 1080);
        feed.url = Some("fresh".into());
        feed.cursor.next_seq = Some(42);
        feed.last_new = Some(Instant::now());
        self.activate_trial(index, feed);
        self.push_clean(&ad, Some((index, video)), "live");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn batch(start: u64, count: u64) -> Vec<Segment> {
        let mut text = format!("#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:{start}\n");
        for i in start..start + count {
            text.push_str(&format!("#EXT-X-PROGRAM-DATE-TIME:2026-12-12T02:01:{:02}.000Z\n#EXTINF:2,live\n{i}.ts\n", i * 2));
        }
        crate::hls::parse_media(&text, "https://example.test/media.m3u8", "").segments
    }

    #[test]
    fn join_is_only_a_baseline_and_requires_two_advancing_polls() {
        let mut p = Progress::default();
        let now = Timeline::program_time(&batch(8, 1)[0]);
        assert_eq!(p.observe(batch(0, 3), "live", now), Some(false));
        assert_eq!(p.observe(batch(3, 2), "live", now), Some(false));
        assert_eq!(p.observe(Vec::new(), "live", now), Some(false));
        assert_eq!(p.observe(batch(5, 1), "live", now), Some(true));
        assert_eq!(p.batch.iter().map(|s| s.seq).collect::<Vec<_>>(), vec![3, 4, 5]);
    }

    #[test]
    fn a_new_address_cannot_turn_an_old_clock_or_ad_into_live_video() {
        let now = Timeline::program_time(&batch(8, 1)[0]);
        for defect in 0..5 {
            let mut p = Progress::default();
            assert_eq!(p.observe(batch(0, 3), "live", now), Some(false));
            let mut next = batch(3, 1);
            match defect {
                0 => next[0].title = "stitched-ad".into(),
                1 => next[0].ad_marker = true,
                2 => next[0].program_date_time = None,
                3 => next[0].program_date_time = batch(2, 1)[0].program_date_time.clone(),
                _ => next[0].duration = 0.0,
            }
            assert_eq!(p.observe(next, "live", now), None);
        }
        assert_eq!(Progress::default().observe(batch(0, 3), "live", now + 100_000), None);
    }

    fn starving(tw: &Twitch) -> LiveSession {
        let mut s = LiveSession::new(tw, "test", 1080);
        s.backups[0].url = Some("warm".into());
        s.backups[0].resolved_before_break = true;
        for i in 0..3 {
            let mut ad = batch(i, 1);
            ad[0].ad_marker = true;
            s.push_clean(&ad, None, "live");
        }
        s
    }

    #[test]
    fn promotion_is_temporary_and_cannot_reuse_the_previous_slot_clock() {
        let tw = Twitch::new(Default::default(), None);
        let mut s = starving(&tw);
        let (send, result) = mpsc::sync_channel(1);
        let (cancel, _) = mpsc::channel();
        s.fresh = Trial::Checking { index: 0, result, _cancel: cancel };
        assert!(s.take_fresh_feed().is_none());
        let mut feed = Upstream::new(s.backups[0].way.clone(), 1080);
        feed.url = Some("fresh".into());
        send.send(Confirmed { feed, batch: batch(4, 2), at: Instant::now() }).unwrap();
        let supply = s.take_fresh_feed().unwrap();
        assert!(supply.1[0].discontinuity);
        assert_eq!(s.backups[0].url.as_deref(), Some("fresh"));
        s.push_clean(&[], Some(supply), "live");
        assert_eq!(s.timeline.stats.backup, 2);
        s.on_break_end();
        assert_eq!(s.backups[0].url.as_deref(), Some("warm"));
        assert!(s.backup_gap[0]);
        assert_eq!(s.fresh_status(), "idle");
    }

    #[test]
    fn pending_trial_cannot_hold_or_replace_a_recovered_main() {
        let tw = Twitch::new(Default::default(), None);
        let mut s = starving(&tw);
        let (send, result) = mpsc::sync_channel(1);
        let (cancel, cancelled) = mpsc::channel();
        s.fresh = Trial::Checking { index: 0, result, _cancel: cancel };
        s.on_break_end();
        assert!(cancelled.recv().is_err());
        let feed = Upstream::new(s.backups[0].way.clone(), 1080);
        assert!(send.send(Confirmed { feed, batch: batch(4, 2), at: Instant::now() }).is_err());
        assert!(s.take_fresh_feed().is_none());
        assert_eq!(s.backups[0].url.as_deref(), Some("warm"));
    }

    #[test]
    fn downshift_preserves_the_warm_slot_and_rejects_stale_trials() {
        let tw = Twitch::new(Default::default(), None);
        let mut s = starving(&tw);
        s.main.playing_high = true;
        s.simulate_trial_picture();
        let feed = s.trial_for_downshift().unwrap().clone();
        let mut next = LiveSession::new(&tw, "test", 1080);
        let i = next.backups.iter().position(|b| b.way == feed.way).unwrap();
        next.backups[i].url = Some("prior".into());
        next.backups[i].resolved_before_break = true;
        next.resume_trial(feed.clone());
        assert!(next.was_breaking && next.poll_indices().contains(&i));
        assert_eq!(next.backups[i].cursor.next_seq, Some(42));
        assert!(!next.backups[i].resolved_before_break);
        next.on_break_end();
        assert_eq!(next.backups[i].url.as_deref(), Some("prior"));
        let mut expired = feed;
        expired.last_new = Some(Instant::now() - Upstream::BACKUP_STALL);
        next.resume_trial(expired);
        assert_eq!(next.fresh_status(), "idle");
    }

    #[test]
    #[ignore = "requires a live OT_RECORDING_TEST_CHANNEL and a clean guest feed"]
    fn live_guest_trial_publishes_only_after_fresh_polls() {
        let tw = Twitch::new(Default::default(), None);
        let mut s = starving(&tw);
        s.login = std::env::var("OT_RECORDING_TEST_CHANNEL").unwrap();
        s.check_fresh_feed(&tw);
        let start = Instant::now();
        while s.fresh_status() == "checking" && start.elapsed().as_secs() < 15 {
            if let Some(supply) = s.take_fresh_feed() {
                assert!(supply.1.len() >= 2 && supply.1[0].discontinuity);
                assert!(supply.1.iter().all(|item| !item.is_ad(&tw.cfg.live_title)));
                let count = supply.1.len();
                s.push_clean(&[], Some(supply), &tw.cfg.live_title);
                assert_eq!(s.timeline.stats.backup, count as u64);
                println!("confirmed {} clean new segments at {} after {} ms", count, s.backup_quality(), start.elapsed().as_millis());
                s.on_break_end();
                assert_eq!(s.backups[0].url.as_deref(), Some("warm"));
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("no qualifying guest feed");
    }
}
