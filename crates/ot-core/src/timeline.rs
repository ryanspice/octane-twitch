//! The ad-free live playlist the TV's player (or our own feeder) reads.
//!
//! Each refresh brings the new segments of the main upstream (best quality, guest token) and of a
//! backup upstream (a player type that came without ads, lower quality). The broadcast's own main
//! segments are appended; while main carries a stitched break, the backup's clean segments stand in.
//! Every change of source or init segment becomes `#EXT-X-DISCONTINUITY` (+ `#EXT-X-MAP`), and the
//! media / discontinuity sequence numbers are ours and only move forward, so the player sees one
//! well-formed live playlist. Measured on webOS 10.3 (OLED55C5): the TV's player crosses such a switch
//! (360p30 backup -> 1080p60 main) with no buffering event.
//!
//! A segment is never handed out twice: one dated no later than the last one appended is dropped. A re-resolve
//! joins a new usher session at its edge, and two of the three segments it joins with were already played (the
//! same picture, same date, measured 30-11); the backup and main ways carry the same dates, so a switch between
//! them overlaps the same way. Without this the TV plays those seconds again (issue 1: a short stretch replayed).

use crate::hls::Segment;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Main,
    Backup,
}

#[derive(Debug, Clone)]
pub struct OutSeg {
    pub uri: String,
    pub duration: f64,
    pub map: Option<String>,
    pub discontinuity: bool,
    pub source: Source,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Stats {
    pub main: u64,
    pub backup: u64,
    pub ads_dropped: u64,
    /// Refreshes during a break in which no clean segment was available (the player waits).
    pub starved: u64,
    pub breaks: u64,
    /// Segments dropped because their picture was handed out already (a rejoin, a switch of way).
    pub repeats: u64,
    /// Main ad segments actually appended via the ads fallback (played, not dropped).
    pub ads_played: u64,
    /// Pod segments replayed to fill a starved break's dead gap (the ad
    /// pod ended before the break did and no clean supply exists).
    pub ads_replayed: u64,
}

/// Maximum backward timestamp difference (ms) treated as a cross-source overlap rather than clock skew.
const MAX_CROSS_SKEW_MS: u64 = 10_000;

pub struct Timeline {
    window: usize,
    segs: Vec<OutSeg>,
    first_seq: u64,
    disc_seq: u64,
    target_duration: u64,
    last: Option<(Source, Option<String>)>,
    in_break: bool,
    /// When the last segment appended began (its program date, ms; 0: unknown).
    last_at: u64,
    last_main_at: u64,
    last_backup_at: u64,
    /// Last *live-content* segment start (main lives + clean backup);
    /// fallback ads never advance it, so post-pod content is not
    /// same-source-deduped against the ad clock.
    last_live_at: u64,
    /// A dropped repeat began a discontinuity: the next segment appended carries it.
    disc_pending: bool,
    /// Test hook (issue 1): repeats are appended as 0.1.0 did.
    pub allow_repeats: bool,
    /// Starved break (no clean backup): play main's ad segments instead of
    /// freezing the picture. Set by the session after repeated starved
    /// refreshes; counted separately from dropped ads.
    pub ads_fallback: bool,
    /// The warm splice just landed: the contiguous warm run that follows
    /// (same batch, PDTs at/ahead of the dropped ad's slot) is exempt from
    /// overlap drops until the first main-live append or a behind segment.
    warm_splice_open: bool,
    /// Ad segments dropped while starved, retained so the fallback can
    /// start the pod at its beginning instead of mid-pod.
    retained_ads: Vec<Segment>,
    /// The whole pod seen this break, in order, for the replay filler: a
    /// cold join can only reach the pod's tail, and once that tail is
    /// played main's playlist stops moving until the break ends (the
    /// 17 s still picture the watchdog reloaded). Replaying the pod keeps
    /// the picture moving instead of freezing. Cleared at every break.
    pod_ads: Vec<Segment>,
    pod_replay_at: usize,
    pod_replay_left: usize,
    /// Wall clock of the last replay append. One 2 s pod segment appended
    /// per 1 s refresh would publish at 2x real time: the TV would buffer a
    /// break-long backlog, exit the break late and stay behind live. The
    /// filler is paced at (about) the segment's own duration instead.
    filler_at: Option<Instant>,
    /// Pace override for tests (`Some(Duration::ZERO)` bursts, a long value
    /// proves the filler does not run ahead). None: the segment's duration.
    pub(crate) replay_pace: Option<Duration>,
    /// A main-live segment was appended earlier in this push (mid-refresh
    /// break): same-batch overlaps then dedupe normally, no splice entry.
    push_main_appended: bool,
    /// Per-break transition record for /status (D2 skeptic F5): set at
    /// break start, finalized as segments append; fields are ms epochs
    /// (program-date-time) or counts, never wall-clock guesses.
    pub last_clean_pdt: u64,
    pub first_ad_pdt: u64,
    pub transition_gap_ms: u64,
    pub ads_skipped: u64,
    pub stats: Stats,
}

impl Timeline {
    pub fn new(window: usize) -> Timeline {
        Timeline { window: window.max(3), segs: Vec::new(), first_seq: 0, disc_seq: 0, target_duration: 3, last: None, in_break: false, last_at: 0, last_main_at: 0, last_backup_at: 0, last_live_at: 0, disc_pending: false, allow_repeats: false, ads_fallback: false, warm_splice_open: false, push_main_appended: false, retained_ads: Vec::new(), pod_ads: Vec::new(), pod_replay_at: 0, pod_replay_left: 0, filler_at: None, replay_pace: None, last_clean_pdt: 0, first_ad_pdt: 0, transition_gap_ms: 0, ads_skipped: 0, stats: Stats::default() }
    }

    pub fn in_break(&self) -> bool {
        self.in_break
    }

    /// Output media sequence number of `segments()[0]`.
    pub fn first_seq(&self) -> u64 {
        self.first_seq
    }

    pub fn segments(&self) -> &[OutSeg] {
        &self.segs
    }

    fn append(&mut self, s: &Segment, src: Source) {
        self.append_liveflag(s, src, true)
    }

    fn append_liveflag(&mut self, s: &Segment, src: Source, live_content: bool) {
        let at = s.program_date_time.as_deref().map(|d| crate::favorites::parse_iso_ms(d.trim_start_matches("#EXT-X-PROGRAM-DATE-TIME:"))).unwrap_or(0);
        let same_src_last = match src {
            // Ads appended as "Main" are not live content: main repeats are
            // judged against the last *live* main segment, with the same
            // >10s skew escape as last_at.
            Source::Main if live_content => self.last_main_at,
            Source::Main => self.last_main_at,
            Source::Backup => self.last_backup_at,
        };
        let same_src_repeat = at > 0 && same_src_last > 0 && at <= same_src_last
            && !(src == Source::Main && self.last_at > 0 && at > 0 && (self.last_at - at) > MAX_CROSS_SKEW_MS);
        // Cross-overlap for backup is judged against the last LIVE edge,
        // not the ad pod's clock (last_at tracks ads during fallback): a
        // clean backup 1-10s behind the pod but ahead of the live picture
        // must splice, or the fallback latches with backup=0 all break.
        let cross_ref = if src == Source::Backup && self.last_live_at > 0 { self.last_live_at } else { self.last_at };
        let cross_overlap = at > 0 && cross_ref > 0 && at <= cross_ref && (cross_ref - at) <= MAX_CROSS_SKEW_MS;
        // A backup segment dated behind the picture is stale (its way lagged
        // the live edge): appending it rewinds the viewer. Only main may
        // reset the clock after a >10s skew (the skewed-backup case); backup
        // segments at/behind last_at are dropped regardless of skew — EXCEPT
        // the warm splice: the first backup segment of a fresh break may
        // sit at/behind last_at by design (it is last refresh's edge,
        // contiguous with the picture). Allow exactly that one (marked
        // discontinuity by the source change), then normal rules resume.
        // The warm splice entry is the first backup segment STRICTLY BEYOND
        // the picture (at > last_at): admitting at == last_at replays the
        // last main segment's own 2 s (verified by both DeepSeek splice
        // reviewers). Segments at/behind last_at dedupe as repeats; the
        // warm batch still supplies the at > last_at followers.
        let splice_entry = src == Source::Backup && self.in_break && at > 0 && at > self.last_at
            && matches!(self.last, Some((Source::Main, _)))
            && !self.push_main_appended;
        // Judge lag against the last LIVE picture, not the ad pod's clock:
        // during fallback last_at tracks ads, and a clean backup behind the
        // pod but ahead of the live edge must still splice (else the
        // fallback latches forever).
        let backup_behind = src == Source::Backup && at > 0 && self.last_live_at > 0 && at <= self.last_live_at && !splice_entry;
        // Once the entry lands, its contiguous warm followers share the
        // dropped ad's PDT slot: exempt until main-live or a behind segment.
        let warm_follow = self.warm_splice_open && src == Source::Backup && at > 0 && at >= self.last_backup_at;
        let splice_exempt = splice_entry || (warm_follow && !backup_behind);
        let drop = (same_src_repeat || cross_overlap || backup_behind) && !splice_exempt;
        if drop {
            self.stats.repeats += 1;
            if src == Source::Backup && at > 0 && at < self.last_backup_at {
                self.warm_splice_open = false;
            }
            // (the test hook keeps it, as 0.1.0 did: counted only)
            if !self.allow_repeats {
                self.disc_pending |= s.discontinuity;
                return;
            }
        }
        if splice_entry {
            self.warm_splice_open = true;
        }
        if src == Source::Main {
            self.warm_splice_open = false;
            self.push_main_appended = true;
        }
        if at > 0 {
            if at > self.last_at || self.last_at - at > MAX_CROSS_SKEW_MS {
                self.last_at = at;
            }
            if live_content && at > self.last_live_at {
                self.last_live_at = at;
            }
            match src {
                // Fallback ads (not live content) never write the live clocks.
                Source::Main if live_content && at > self.last_main_at => self.last_main_at = at,
                Source::Backup if at > self.last_backup_at => self.last_backup_at = at,
                _ => {}
            }
        }
        let pending = std::mem::take(&mut self.disc_pending);
        let disc = match &self.last {
            None => false,
            Some((ls, lm)) => *ls != src || *lm != s.map || s.discontinuity || pending,
        };
        self.target_duration = self.target_duration.max(s.duration.ceil() as u64);
        self.segs.push(OutSeg { uri: s.uri.clone(), duration: s.duration, map: s.map.clone(), discontinuity: disc, source: src });
        self.last = Some((src, s.map.clone()));
        match src {
            Source::Main => self.stats.main += 1,
            Source::Backup => self.stats.backup += 1,
        }
        while self.segs.len() > self.window {
            self.segs.remove(0);
            self.first_seq += 1;
            if self.segs[0].discontinuity {
                // The tag leaves the playlist with the segment before it: count it (RFC 8216 6.2.2).
                self.disc_seq += 1;
                self.segs[0].discontinuity = false;
            }
        }
    }

    /// One refresh: the new segments of each upstream (oldest first). `live_title`: see hls::Segment::is_ad.
    /// Returns how many clean backup segments were actually appended.
    pub fn push(&mut self, main_new: &[Segment], backup_new: &[Segment], live_title: &str) -> usize {
        // The warm-splice exemption is per-batch: a same-batch main-live
        // append (mid-refresh break) must dedupe normally, and a lagging
        // segment in a later push must not ride the previous exemption.
        self.warm_splice_open = false;
        self.push_main_appended = false;
        let ads = main_new.iter().filter(|s| s.is_ad(live_title)).count();
        let lives: Vec<&Segment> = main_new.iter().filter(|s| !s.is_ad(live_title)).collect();
        let ends_in_ad = main_new.last().is_some_and(|s| s.is_ad(live_title));
        if ads > 0 && !self.in_break {
            self.stats.breaks += 1;
        }
        for s in &lives {
            self.append(s, Source::Main);
        }
        // (main with nothing new during a break: still the break, and the backup's segments are its picture; the
        // backup's cursor has moved past them, so dropping them here would lose them: issue 1)
        if ends_in_ad || (main_new.is_empty() && self.in_break) {
            if !self.in_break {
                // Break start: snapshot the transition record and start a
                // fresh pod record (a cold join only reaches the pod tail;
                // the replay filler needs the segments it did see).
                self.last_clean_pdt = self.last_live_at;
                self.first_ad_pdt = 0;
                self.transition_gap_ms = 0;
                self.ads_skipped = 0;
                self.retained_ads.clear();
                self.pod_ads.clear();
                self.pod_replay_at = 0;
                self.pod_replay_left = 32; // 32 replays (~64 s at 2 s), then wait for the break end
                self.filler_at = None;
            }
            self.in_break = true;
            for s in main_new.iter().filter(|s| s.is_ad(live_title)) {
                if self.pod_ads.len() < 32 && !self.pod_ads.iter().any(|p| p.uri == s.uri) {
                    self.pod_ads.push(s.clone());
                }
            }
            let clean: Vec<&Segment> = backup_new.iter().filter(|s| !s.is_ad(live_title)).collect();
            // Try clean first (post-dedup outcome decides): a raw-clean but
            // fully-deduped batch must fall through to the ads below in the
            // SAME push, never publish nothing for a whole break.
            let before_clean = self.stats.backup;
            for s in &clean {
                self.append(s, Source::Backup);
            }
            let appended_clean = (self.stats.backup - before_clean) as usize;
            if appended_clean == 0 && self.ads_fallback && ads > 0 {
                self.stats.ads_dropped += 0; // ads below are played, not dropped
                // No clean backup anywhere: a moving picture with ads beats a
                // frozen frame for the rest of the break. Play the retained
                // pod head first so the break starts at the pod's beginning.
                let head: Vec<Segment> = std::mem::take(&mut self.retained_ads);
                if let Some(first) = head.first().or_else(|| main_new.first()) {
                    let at = first.program_date_time.as_deref().map(|d| crate::favorites::parse_iso_ms(d.trim_start_matches("#EXT-X-PROGRAM-DATE-TIME:"))).unwrap_or(0);
                    if self.first_ad_pdt == 0 && at > 0 {
                        self.first_ad_pdt = at;
                        self.transition_gap_ms = at.saturating_sub(self.last_clean_pdt);
                    }
                }
                self.ads_skipped = self.stats.ads_dropped;
                for s in &head {
                    let before = self.stats.main;
                    self.append_liveflag(s, Source::Main, false);
                    if self.stats.main > before {
                        self.stats.ads_played += 1;
                    }
                }
                for s in main_new.iter().filter(|s| s.is_ad(live_title)) {
                    let before = self.stats.main;
                    self.append_liveflag(s, Source::Main, false);
                    if self.stats.main > before {
                        self.stats.ads_played += 1;
                    }
                }
                return 0;
            }
            if appended_clean == 0 && self.ads_fallback {
                // Main's playlist has stopped at the pod's tail (no new ad
                // segments) and no clean supply exists: the pod ended before
                // the break did. Replaying it keeps the picture moving; a
                // still picture here is exactly what the watchdog reloaded.
                if self.replay_pod() > 0 {
                    self.stats.ads_dropped += ads as u64;
                    return 0;
                }
            }
            // Clean appended (or fallback not armed): ads are dropped,
            // and an empty clean supply retains the pod head.
            self.stats.ads_dropped += ads as u64;
            if clean.is_empty() && ads > 0 {
                self.stats.starved += 1;
                for s in main_new.iter().filter(|s| s.is_ad(live_title)) {
                    if self.retained_ads.len() < 16 && !self.retained_ads.iter().any(|p| p.uri == s.uri) {
                        self.retained_ads.push(s.clone());
                    }
                }
            }
            return appended_clean;
        } else {
            self.retained_ads.clear();
            self.pod_ads.clear();
            self.pod_replay_at = 0;
            self.pod_replay_left = 0;
            self.filler_at = None;
            self.stats.ads_dropped += ads as u64;
            if !lives.is_empty() {
                self.in_break = false;
            }
        }
        0
    }

    /// Append the next pod segment as a gap filler (bounded), under a
    /// discontinuity at the start of each replay pass. The live clocks are
    /// untouched: this is ads, not content, and the real main next segment
    /// must still win the splice when the break ends.
    fn replay_pod(&mut self) -> usize {
        let n = self.pod_ads.len();
        if n == 0 || self.pod_replay_left == 0 {
            return 0;
        }
        let idx = self.pod_replay_at % n;
        let s = self.pod_ads[idx].clone();
        // Pace the filler in real time: the first segment goes at once (the
        // pod's tail was just played), the rest wait for the segment's own
        // duration minus half a refresh, so a 1 s refresh cadence never
        // leaves the TV a whole duration without a segment. Publishing 2 s of
        // pod per 1 s refresh would build a break-long backlog the viewer
        // keeps playing after the break ends and stays behind live by.
        let pace = self.replay_pace.unwrap_or_else(|| Duration::from_secs_f64(s.duration.max(0.0)));
        if self.pod_replay_at > 0 {
            let lead = Duration::from_millis(500).min(pace / 2);
            if self.filler_at.is_some_and(|t| t.elapsed() + lead < pace) {
                return 0;
            }
        }
        let disc = idx == 0;
        self.pod_replay_at += 1;
        self.pod_replay_left -= 1;
        self.append_filler(&s, disc);
        self.stats.ads_replayed += 1;
        1
    }

    /// Append a repeated ad segment without the dedupe guards (it is a
    /// deliberate replay, counted in `ads_replayed`).
    fn append_filler(&mut self, s: &Segment, discontinuity: bool) {
        self.filler_at = Some(Instant::now());
        self.target_duration = self.target_duration.max(s.duration.ceil() as u64);
        self.segs.push(OutSeg { uri: s.uri.clone(), duration: s.duration, map: s.map.clone(), discontinuity, source: Source::Main });
        self.last = Some((Source::Main, s.map.clone()));
        self.stats.main += 1;
        self.stats.ads_played += 1;
        while self.segs.len() > self.window {
            self.segs.remove(0);
            self.first_seq += 1;
            if self.segs[0].discontinuity {
                self.disc_seq += 1;
                self.segs[0].discontinuity = false;
            }
        }
    }

    pub fn render(&self) -> String {
        let mut out = format!(
            "#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-TARGETDURATION:{}\n#EXT-X-MEDIA-SEQUENCE:{}\n#EXT-X-DISCONTINUITY-SEQUENCE:{}\n",
            self.target_duration, self.first_seq, self.disc_seq
        );
        let mut cur_map: Option<&String> = None;
        for (i, s) in self.segs.iter().enumerate() {
            if s.discontinuity && i > 0 {
                out.push_str("#EXT-X-DISCONTINUITY\n");
                cur_map = None;
            }
            if let Some(m) = &s.map {
                if cur_map != Some(m) || (s.discontinuity && i > 0) {
                    out.push_str(m);
                    out.push('\n');
                    cur_map = Some(m);
                }
            }
            out.push_str(&format!("#EXTINF:{:.3},live\n{}\n", s.duration, s.uri));
        }
        out
    }

    /// Compact view for logs: M = main, b = backup, | = discontinuity.
    pub fn sketch(&self) -> String {
        self.segs
            .iter()
            .map(|s| format!("{}{}", if s.discontinuity { "|" } else { "" }, if s.source == Source::Main { 'M' } else { 'b' }))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(seq: u64, title: &str, map: &str) -> Segment {
        Segment {
            seq,
            duration: 2.0,
            title: title.into(),
            uri: format!("https://c/{map}/{seq}.mp4"),
            map: Some(format!("#EXT-X-MAP:URI=\"https://c/{map}/init.mp4\"")),
            program_date_time: None,
            discontinuity: false,
        }
    }

    #[test]
    fn preroll_then_live_then_midroll() {
        let mut t = Timeline::new(6);
        // Preroll: main has ads, backup stands in.
        t.push(&[seg(0, "Amazon|1", "ad"), seg(1, "Amazon|1", "ad")], &[seg(50, "live", "b"), seg(51, "live", "b")], "live");
        assert!(t.in_break());
        assert_eq!(t.sketch(), "bb");
        // Main goes live: one discontinuity, back to main.
        t.push(&[seg(2, "live", "m"), seg(3, "live", "m")], &[seg(52, "live", "b")], "live");
        assert!(!t.in_break());
        assert_eq!(t.sketch(), "bb|MM");
        // Mid-roll.
        t.push(&[seg(4, "Amazon|2", "ad")], &[seg(53, "live", "b")], "live");
        t.push(&[seg(5, "live", "m")], &[seg(54, "live", "b")], "live");
        assert_eq!(t.sketch(), "bb|MM|b|M");
        assert_eq!(t.stats.breaks, 2);
        // Window slides: 6 kept, the tags that leave are counted.
        t.push(&[seg(6, "live", "m"), seg(7, "live", "m")], &[], "live");
        assert_eq!(t.sketch(), "MM|b|MMM");
        let r = t.render();
        assert!(r.contains("#EXT-X-MEDIA-SEQUENCE:2\n"));
        assert!(r.contains("#EXT-X-DISCONTINUITY-SEQUENCE:1\n"));
        assert_eq!(r.matches("#EXT-X-DISCONTINUITY\n").count(), 2);
        assert!(!r.contains("/ad/"));
        // Each discontinuity re-states its MAP.
        assert_eq!(r.matches("#EXT-X-MAP").count(), 3);
    }

    #[test]
    fn break_without_backup_starves() {
        let mut t = Timeline::new(6);
        t.push(&[seg(0, "live", "m")], &[], "live");
        t.push(&[seg(1, "Amazon|1", "ad")], &[seg(9, "Amazon|1", "ad")], "live");
        assert_eq!(t.stats.starved, 1);
        assert_eq!(t.sketch(), "M");
    }

    #[test]
    fn starved_break_plays_ads_only_as_fallback() {
        let mut t = Timeline::new(6);
        t.push(&[seg(0, "live", "m")], &[], "live");
        // No fallback yet: the ad is dropped and the refresh starves.
        t.push(&[seg(1, "Amazon|1", "ad")], &[seg(9, "Amazon|1", "ad")], "live");
        assert_eq!(t.stats.starved, 1);
        assert_eq!(t.sketch(), "M");
        // Fallback on: the retained pod head (seg1) plays first, then the
        // current ad — the pod starts at its beginning, not mid-pod.
        t.ads_fallback = true;
        t.push(&[seg(2, "Amazon|1", "ad")], &[seg(10, "Amazon|1", "ad")], "live");
        assert_eq!(t.sketch(), "M|MM");
        assert_eq!(t.stats.ads_played, 2);
        assert_eq!(t.stats.starved, 1);
        assert_eq!(t.stats.ads_dropped, 1);
        // A clean backup segment takes over again without dropping the ads count.
        t.push(&[seg(3, "Amazon|1", "ad")], &[seg(11, "live", "b")], "live");
        assert_eq!(t.sketch(), "M|MM|b");
        assert_eq!(t.stats.ads_dropped, 2);
        // Break over: back to main live segments.
        t.push(&[seg(4, "live", "m")], &[], "live");
        assert!(!t.in_break());
        assert_eq!(t.sketch(), "M|MM|b|M");
    }

    #[test]
    fn a_break_keeps_the_backup_when_main_brings_nothing() {
        let mut t = Timeline::new(8);
        t.push(&[seg(0, "Amazon|1", "ad")], &[seg(50, "live", "b")], "live");
        // Main's playlist did not move this refresh: the backup's segment is still the break's picture.
        t.push(&[], &[seg(51, "live", "b")], "live");
        t.push(&[], &[seg(52, "live", "b")], "live");
        t.push(&[seg(1, "Amazon|1", "ad")], &[seg(53, "live", "b")], "live");
        assert!(t.in_break());
        assert_eq!(t.sketch(), "bbbb");
        assert_eq!(t.stats.starved, 0);
        // Out of the break, an empty main adds nothing (the backup is only polled to stay warm).
        t.push(&[seg(2, "live", "m")], &[seg(54, "live", "b")], "live");
        t.push(&[], &[seg(55, "live", "b")], "live");
        assert!(!t.in_break());
        assert_eq!(t.sketch(), "bbbb|M");
    }

    #[test]
    fn a_rejoin_does_not_hand_out_a_segment_twice() {
        let dated = |seq: u64, sec: u64| Segment {
            program_date_time: Some(format!("#EXT-X-PROGRAM-DATE-TIME:2026-11-29T23:12:{sec:02}.296Z")),
            ..seg(seq, "live", "")
        };
        let mut t = Timeline::new(8);
        t.push(&[dated(10, 23), dated(11, 25), dated(12, 27)], &[], "live");
        // A re-resolve joins the new session's edge: two of its three segments were handed out already.
        let mut again = vec![dated(11, 25), dated(12, 27), dated(13, 29)];
        again[0].discontinuity = true;
        t.push(&again, &[], "live");
        assert_eq!(t.segments().iter().map(|s| s.uri.as_str()).collect::<Vec<_>>(), ["https://c//10.mp4", "https://c//11.mp4", "https://c//12.mp4", "https://c//13.mp4"]);
        assert_eq!(t.stats.repeats, 2);
        // (the rejoin's discontinuity moves to the first segment kept)
        assert!(t.segments()[3].discontinuity);
        // Undated segments are never dropped.
        t.push(&[seg(14, "live", "")], &[], "live");
        assert_eq!(t.segments().len(), 5);
    }

    #[test]
    fn break_starting_mid_refresh_keeps_backup_and_counts_once() {
        let dated = |seq: u64, sec: u64, title: &str, map: &str| Segment {
            program_date_time: Some(format!("#EXT-X-PROGRAM-DATE-TIME:2026-11-30T12:00:{sec:02}.000Z")),
            ..seg(seq, title, map)
        };
        let mut t = Timeline::new(8);
        t.push(
            &[dated(10, 20, "live", "m"), dated(11, 22, "Amazon|1", "ad")],
            &[dated(50, 20, "live", "b"), dated(51, 22, "live", "b")],
            "live",
        );
        assert!(t.in_break());
        assert_eq!(t.sketch(), "M|b");
        assert_eq!(t.stats.breaks, 1);

        t.push(&[dated(12, 24, "Amazon|1", "ad")], &[dated(52, 24, "live", "b")], "live");
        assert_eq!(t.stats.breaks, 1);
        assert_eq!(t.sketch(), "M|bb");
    }

    #[test]
    fn warm_splice_entry_lands_once_at_break_start() {
        let dated_min = |seq: u64, min: u64, sec: u64, title: &str, map: &str| Segment {
            program_date_time: Some(format!("#EXT-X-PROGRAM-DATE-TIME:2026-11-30T12:{min:02}:{sec:02}.000Z")),
            ..seg(seq, title, map)
        };
        let mut t = Timeline::new(8);
        // Live main at 12:01:00. Warm batch: one segment AT last_at (the
        // boundary duplicate — must NOT replay) and one beyond the picture.
        t.push(&[dated_min(1, 1, 0, "live", "m")], &[], "live");
        let appended = t.push(&[dated_min(2, 1, 2, "Amazon|1", "ad")], &[dated_min(50, 1, 0, "live", "b"), dated_min(51, 1, 2, "live", "b")], "live");
        // Only the beyond-picture segment lands (discontinuity via source change).
        assert_eq!(t.sketch(), "M|b");
        assert_eq!(appended, 1);
        assert_eq!(t.stats.repeats, 1);
        // A further behind segment is dropped (no rewind past the entry);
        // the at-edge follower appends same-source (no new discontinuity).
        t.push(&[dated_min(3, 1, 4, "Amazon|1", "ad")], &[dated_min(52, 0, 58, "live", "b"), dated_min(53, 1, 4, "live", "b")], "live");
        assert_eq!(t.sketch(), "M|bb");
    }

    #[test]
    fn prebreak_clean_supply_splices_mid_break() {
        let dated_min = |seq: u64, sec: u64, title: &str, map: &str| Segment {
            program_date_time: Some(format!("#EXT-X-PROGRAM-DATE-TIME:2026-11-30T12:01:{sec:02}.000Z")),
            ..seg(seq, title, map)
        };
        let mut t = Timeline::new(8);
        t.push(&[dated_min(1, 0, "live", "m")], &[], "live");
        // Break: no clean supply in the batches, the fallback plays the pod.
        t.ads_fallback = true;
        t.push(&[dated_min(2, 2, "Amazon|1", "ad")], &[dated_min(90, 2, "Amazon|1", "ad")], "live");
        assert!(t.in_break());
        assert_eq!(t.sketch(), "M|M");
        // Next refresh: the warm pre-break session is one segment ahead of
        // the live picture — it must splice, not be judged against the ad
        // clock (which is what latched backup=0 for a whole break).
        let appended = t.push(&[dated_min(3, 4, "Amazon|1", "ad")], &[dated_min(50, 2, "live", "b"), dated_min(51, 4, "live", "b")], "live");
        assert_eq!(appended, 2);
        assert_eq!(t.sketch(), "M|M|bb");
        assert_eq!(t.stats.repeats, 0);
        // The splice lands the same push the clean batch arrives: the replay
        // filler must not have inserted a pod segment at the splice entry.
        assert_eq!(t.stats.ads_replayed, 0);
        // Clean appended: the session clears the fallback (no more ad play).
        t.ads_fallback = false;
        // A segment at the picture already shown is a repeat: it must not replay.
        t.push(&[dated_min(4, 6, "Amazon|1", "ad")], &[dated_min(52, 2, "live", "b")], "live");
        assert_eq!(t.stats.repeats, 1);
        assert_eq!(t.sketch(), "M|M|bb");
    }

    #[test]
    fn deduped_clean_falls_through_to_ads_in_the_same_push() {
        let dated_min = |seq: u64, sec: u64, title: &str, map: &str| Segment {
            program_date_time: Some(format!("#EXT-X-PROGRAM-DATE-TIME:2026-11-30T12:02:{sec:02}.000Z")),
            ..seg(seq, title, map)
        };
        let mut t = Timeline::new(8);
        t.push(&[dated_min(1, 0, "live", "m"), dated_min(2, 2, "live", "m")], &[], "live");
        t.ads_fallback = true; // the session arms it when no clean batch exists
        // The batch is clean by title but only repeats the picture already shown.
        let appended = t.push(&[dated_min(3, 4, "Amazon|1", "ad")], &[dated_min(50, 2, "live", "b")], "live");
        assert_eq!(appended, 0);
        assert_eq!(t.stats.repeats, 1);
        assert_eq!(t.stats.ads_played, 1);
        assert_eq!(t.sketch(), "MM|M");
        assert!(t.in_break());
    }

    #[test]
    fn born_into_break_replays_the_pod_instead_of_freezing() {
        let dated_min = |seq: u64, sec: u64, title: &str, map: &str| Segment {
            program_date_time: Some(format!("#EXT-X-PROGRAM-DATE-TIME:2026-11-30T12:03:{sec:02}.000Z")),
            ..seg(seq, title, map)
        };
        let mut t = Timeline::new(8);
        t.ads_fallback = true; // a session born into a break arms it at once
        t.replay_pace = Some(Duration::ZERO); // burst: this test is about the gap, not pacing
        // Cold join mid-break: the first batch is only the pod's tail.
        t.push(&[dated_min(5, 6, "Amazon|1", "ad"), dated_min(6, 8, "Amazon|1", "ad")], &[], "live");
        assert!(t.in_break());
        assert_eq!(t.sketch(), "MM");
        assert_eq!(t.stats.ads_played, 2);
        // The pod ended before the break: main's playlist stops moving and
        // no clean supply exists. A frozen playlist is what the TV reloaded.
        for i in 0..6 {
            t.push(&[], &[], "live");
            assert!(t.stats.ads_replayed == i + 1, "the gap must keep appending");
            assert!(!t.segments().is_empty());
        }
        assert_eq!(t.pod_ads.len(), 2);
        // Break over: real content returns and the filler stops.
        t.push(&[dated_min(7, 20, "live", "m")], &[], "live");
        assert!(!t.in_break());
        assert_eq!(t.segments().last().unwrap().uri, "https://c/m/7.mp4");
        t.push(&[], &[], "live");
        assert_eq!(t.stats.ads_replayed, 6);
    }

    #[test]
    fn pod_replay_is_paced_in_real_time() {
        let dated_min = |seq: u64, sec: u64, title: &str, map: &str| Segment {
            program_date_time: Some(format!("#EXT-X-PROGRAM-DATE-TIME:2026-11-30T12:04:{sec:02}.000Z")),
            ..seg(seq, title, map)
        };
        let mut t = Timeline::new(8);
        t.ads_fallback = true;
        t.push(&[dated_min(5, 6, "Amazon|1", "ad")], &[], "live");
        assert_eq!(t.stats.ads_replayed, 0);
        // A pace far longer than the test: the first filler segment lands (the
        // pod's tail was just played) and the next must wait — one 2 s segment
        // per refresh would publish at 2x and leave the viewer behind live.
        t.replay_pace = Some(Duration::from_secs(3600));
        t.push(&[], &[], "live");
        assert_eq!(t.stats.ads_replayed, 1);
        t.push(&[], &[], "live");
        t.push(&[], &[], "live");
        assert_eq!(t.stats.ads_replayed, 1);
        // The break ends: the queue is dropped, nothing replays afterwards.
        t.push(&[dated_min(6, 20, "live", "m")], &[], "live");
        t.push(&[], &[], "live");
        assert_eq!(t.stats.ads_replayed, 1);
        assert!(!t.in_break());
    }

    #[test]
    fn lagging_backup_does_not_rewind_the_picture() {
        let dated_min = |seq: u64, min: u64, sec: u64, title: &str, map: &str| Segment {
            program_date_time: Some(format!("#EXT-X-PROGRAM-DATE-TIME:2026-11-30T12:{min:02}:{sec:02}.000Z")),
            ..seg(seq, title, map)
        };
        let mut t = Timeline::new(8);
        t.push(&[dated_min(1, 1, 0, "live", "m")], &[], "live");
        // Break: a backup 30 s behind the picture must not rewind it.
        t.push(&[dated_min(2, 1, 2, "Amazon|1", "ad")], &[dated_min(50, 0, 30, "live", "b")], "live");
        assert_eq!(t.sketch(), "M");
        assert_eq!(t.stats.repeats, 1);
        // A backup at the live edge still splices in.
        t.push(&[dated_min(3, 1, 4, "Amazon|1", "ad")], &[dated_min(51, 1, 2, "live", "b")], "live");
        assert_eq!(t.sketch(), "M|b");
        // Main returning behind a skewed backup still lands (clock reset).
        t.push(&[dated_min(4, 1, 6, "live", "m")], &[], "live");
        assert_eq!(t.sketch(), "M|b|M");
    }

    #[test]
    fn clock_skew_on_backup_does_not_freeze_main_after_break() {
        let dated_min = |seq: u64, min: u64, sec: u64, title: &str, map: &str| Segment {
            program_date_time: Some(format!("#EXT-X-PROGRAM-DATE-TIME:2026-11-30T12:{min:02}:{sec:02}.000Z")),
            ..seg(seq, title, map)
        };
        let mut t = Timeline::new(8);
        t.push(&[dated_min(1, 0, 10, "live", "m")], &[], "live");
        // Backup clock is skewed +60 s ahead during the break.
        t.push(&[dated_min(2, 0, 12, "Amazon|1", "ad")], &[dated_min(50, 1, 10, "live", "b")], "live");
        // Main returns at 12:00:14 (more than 10 s behind the skewed backup): must not be dropped.
        t.push(&[dated_min(3, 0, 14, "live", "m")], &[], "live");
        assert_eq!(t.sketch(), "M|b|M");
        assert_eq!(t.stats.repeats, 0);

        // A real rejoin repeat on main at 12:00:14 is still dropped.
        t.push(&[dated_min(3, 0, 14, "live", "m")], &[], "live");
        assert_eq!(t.stats.repeats, 1);
    }

    #[test]
    fn backup_discontinuity_is_emitted_even_without_map_change() {
        let ts = |seq: u64, disc: bool| Segment {
            seq, duration: 2.0, title: "live".into(), uri: format!("https://c/{seq}.ts"),
            map: None, program_date_time: None, discontinuity: disc,
        };
        let mut t = Timeline::new(8);
        t.push(&[seg(0, "Amazon|1", "ad")], &[ts(10, false)], "live");
        t.push(&[seg(1, "Amazon|1", "ad")], &[ts(500, true)], "live");
        assert_eq!(t.sketch(), "b|b");
    }

    #[test]
    fn target_duration_is_monotonic_and_does_not_oscillate() {
        let mut t = Timeline::new(3);
        let seg_d = |seq: u64, duration: f64| Segment { duration, ..seg(seq, "live", "m") };
        t.push(&[seg_d(1, 2.000), seg_d(2, 2.002)], &[], "live");
        assert!(t.render().contains("#EXT-X-TARGETDURATION:3\n"));
        t.push(&[seg_d(3, 2.000), seg_d(4, 2.000)], &[], "live");
        assert!(t.render().contains("#EXT-X-TARGETDURATION:3\n"));
        t.push(&[seg_d(5, 6.0)], &[], "live");
        assert!(t.render().contains("#EXT-X-TARGETDURATION:6\n"));
        // Even after the 6.0 s segment slides out of the 3-segment window, TARGETDURATION stays 6.
        t.push(&[seg_d(6, 2.000), seg_d(7, 2.000), seg_d(8, 2.000)], &[], "live");
        assert!(t.render().contains("#EXT-X-TARGETDURATION:6\n"));
    }

    #[test]
    fn map_resets_across_discontinuity_without_map() {
        let ts = |seq: u64| Segment {
            seq, duration: 2.0, title: "live".into(), uri: format!("https://c/{seq}.ts"),
            map: None, program_date_time: None, discontinuity: false,
        };
        let mut t = Timeline::new(6);
        t.push(&[seg(1, "live", "m")], &[], "live");
        t.push(&[seg(2, "Amazon|1", "ad")], &[ts(10)], "live");
        t.push(&[seg(3, "live", "m")], &[], "live");
        let r = t.render();
        assert_eq!(r.matches("#EXT-X-DISCONTINUITY\n").count(), 2);
        assert_eq!(r.matches("#EXT-X-MAP:URI=\"https://c/m/init.mp4\"").count(), 2);
    }
}
