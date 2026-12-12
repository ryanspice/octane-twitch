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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Main,
    Backup,
}

#[derive(Debug, Clone)]
pub struct OutSeg {
    pub uri: String,
    pub duration: f64,
    pub map: Option<std::sync::Arc<str>>,
    pub discontinuity: bool,
    pub source: Source,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Stats {
    pub main: u64,
    pub backup: u64,
    pub ads_dropped: u64,
    /// Main ad batches for which no fresh backup video was available.
    pub starved: u64,
    pub breaks: u64,
    /// Segments dropped because their picture was handed out already (a rejoin, a switch of way).
    pub repeats: u64,
    /// Kept for status consumers. No path publishes or replays detected ad media.
    pub ads_played: u64,
    pub ads_replayed: u64,
}

/// Maximum backward timestamp difference (ms) treated as a cross-source overlap rather than clock skew.
const MAX_CROSS_SKEW_MS: u64 = 10_000;

pub struct Timeline {
    window: usize,
    segs: Vec<OutSeg>,
    first_seq: u64,
    /// First clean main sequence after the latest break. A restarted HEVC
    /// decoder must not seek into the previous broadcast clock.
    resume_seq: u64,
    disc_seq: u64,
    target_duration: u64,
    in_break: bool,
    /// Program dates of published video only. A backup can run ahead of
    /// main, so also remember the main edge across a change of source.
    last_at: u64,
    last_main_at: u64,
    // A skewed backup can be ahead of the restored main clock. Keep a
    // bounded history of actual backup frames across that reset, including
    // those already evicted from the small playlist served to the decoder.
    backup_times: [u64; 32],
    backup_edge: u64,
    /// Carry a decoder boundary past skipped segments to the next real one.
    disc_pending: bool,
    /// Test hook for overlapping live segments. Ads are always discarded.
    pub allow_repeats: bool,
    /// Most recent break, using program dates in ms (0 if unknown).
    pub last_clean_pdt: u64,
    pub first_ad_pdt: u64,
    pub transition_gap_ms: u64,
    pub ads_skipped: u64,
    pub stats: Stats,
}

impl Timeline {
    pub fn new(window: usize) -> Timeline {
        Timeline {
            window: window.max(3),
            segs: Vec::new(),
            first_seq: 0,
            resume_seq: 0,
            disc_seq: 0,
            target_duration: 3,
            in_break: false,
            last_at: 0,
            last_main_at: 0,
            backup_times: [0; 32],
            backup_edge: 0,
            disc_pending: false,
            allow_repeats: false,
            last_clean_pdt: 0,
            first_ad_pdt: 0,
            transition_gap_ms: 0,
            ads_skipped: 0,
            stats: Stats::default(),
        }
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

    pub(crate) fn program_time(s: &Segment) -> u64 {
        s.program_date_time.as_deref()
            .map(|d| crate::favorites::parse_iso_ms(d.trim_start_matches("#EXT-X-PROGRAM-DATE-TIME:")))
            .unwrap_or(0)
    }

    fn repeats(&self, s: &Segment, at: u64, src: Source) -> bool {
        if at == 0 {
            self.segs.iter().any(|prev| prev.uri == s.uri)
        } else {
            at <= self.last_at || (src == Source::Backup && at <= self.backup_edge && self.backup_times.contains(&at))
        }
    }

    /// Use the same edge as append_clean before committing to a backup feed.
    /// The clock-skew escape applies only when returning to main.
    pub(crate) fn advances_edge(&self, s: &Segment) -> bool {
        self.allow_repeats || !self.repeats(s, Self::program_time(s), Source::Backup)
    }

    fn append_clean(&mut self, s: &Segment, src: Source) {
        let at = Self::program_time(s);
        // The last emitted picture is the only edge a warm backup must beat.
        // Main may return far behind a skewed backup, but never rejoin at
        // a main frame already shown before the switch.
        let reset = src == Source::Main && at > 0 && self.last_at.saturating_sub(at) > MAX_CROSS_SKEW_MS
            && self.segs.last().is_some_and(|prev| prev.source == Source::Backup && at > self.last_main_at);
        let repeat = self.repeats(s, if reset { 0 } else { at }, src);
        if repeat {
            self.stats.repeats += 1;
            if !self.allow_repeats {
                self.disc_pending |= s.discontinuity;
                return;
            }
        }
        if at > 0 && !repeat {
            self.last_at = at;
            if src == Source::Main {
                self.last_main_at = at;
            } else {
                self.backup_edge = self.backup_edge.max(at);
                self.backup_times[self.stats.backup as usize % self.backup_times.len()] = at;
            }
        }
        // Even when the map stays the same, a gap in the main media clock
        // needs a decoder boundary.
        let resumed = src == Source::Main && std::mem::take(&mut self.in_break);
        if resumed {
            self.resume_seq = self.first_seq + self.segs.len() as u64;
        }
        let pending = std::mem::take(&mut self.disc_pending);
        let disc = self.segs.last().is_some_and(|prev| {
            prev.source != src || prev.map != s.map || s.discontinuity || pending || resumed || reset
        });
        self.target_duration = self.target_duration.max(s.duration.ceil() as u64);
        self.segs.push(OutSeg { uri: s.uri.clone(), duration: s.duration, map: s.map.clone(), discontinuity: disc, source: src });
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

    /// Apply one refresh in stream order. Only the broadcast can advance
    /// the window. If every source carries ads, leave the last clean
    /// playlist intact, including its media and discontinuity sequences.
    /// Returns the number of clean backup segments actually appended.
    pub fn push(&mut self, main_new: &[Segment], backup_new: &[Segment], live_title: &str) -> usize {
        let dropped_before = self.stats.ads_dropped;
        for s in main_new {
            if s.is_ad(live_title) {
                if !self.in_break {
                    self.in_break = true;
                    self.stats.breaks += 1;
                    self.last_clean_pdt = self.last_at;
                    self.first_ad_pdt = Self::program_time(s);
                    self.transition_gap_ms = if self.last_clean_pdt == 0 {
                        0
                    } else {
                        self.first_ad_pdt.saturating_sub(self.last_clean_pdt)
                    };
                    self.ads_skipped = 0;
                }
                self.ads_skipped += 1;
                self.stats.ads_dropped += 1;
            } else if !s.uri.is_empty() {
                self.append_clean(s, Source::Main);
            }
        }

        if !self.in_break {
            return 0;
        }
        // Empty main polls between segments still accept fresh backup
        // video. Never retain an ad URI or its map for a later refresh.
        let before = self.stats.backup;
        for s in backup_new {
            if s.is_ad(live_title) {
                self.disc_pending = true;
            } else if !s.uri.is_empty() {
                self.append_clean(s, Source::Backup);
            }
        }
        let appended = (self.stats.backup - before) as usize;
        if main_new.last().is_some_and(|s| !s.is_ad(live_title) && !s.uri.is_empty()) {
            // Main returned but overlapped the backup. We can still use
            // this poll's clean backup. Stop chasing an ahead-of-main
            // backup next poll, or main would never catch up.
            self.in_break = false;
            self.disc_pending = true;
        } else if appended == 0 && self.stats.ads_dropped > dropped_before {
            self.stats.starved += 1;
        }
        appended
    }

    pub fn render(&self) -> String {
        self.render_for_decoder(false)
    }

    /// AVC backups must never reach the HEVC decoder, even between the
    /// proxy publication and the next UI tick. On return retain the original
    /// sequence numbers of the main-only suffix, including its first splice.
    pub(crate) fn render_for_decoder(&self, high: bool) -> String {
        self.render_since(high, 0)
    }

    /// A recording takes over the decoder. On return neither codec can
    /// resume at a segment consumed before the takeover.
    pub(crate) fn render_since(&self, high: bool, floor: u64) -> String {
        let skip = if high {
            let after_backup = self.segs.iter().rposition(|s| s.source == Source::Backup).map_or(0, |i| i + 1);
            after_backup.max(self.resume_seq.saturating_sub(self.first_seq) as usize)
        } else { 0 };
        let skip = skip.max(floor.saturating_sub(self.first_seq).min(self.segs.len() as u64) as usize);
        if skip > 0 && skip == self.segs.len() { return String::new(); }
        let removed = if skip == 0 { 0 } else {
            self.segs[..=skip].iter().filter(|s| s.discontinuity).count() as u64
        };
        let mut out = format!(
            "#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-TARGETDURATION:{}\n#EXT-X-MEDIA-SEQUENCE:{}\n#EXT-X-DISCONTINUITY-SEQUENCE:{}\n",
            self.target_duration, self.first_seq + skip as u64, self.disc_seq + removed
        );
        let mut cur_map: Option<&str> = None;
        for (i, s) in self.segs[skip..].iter().enumerate() {
            if s.discontinuity && i > 0 {
                out.push_str("#EXT-X-DISCONTINUITY\n");
                cur_map = None;
            }
            if let Some(m) = s.map.as_deref() {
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
            map: Some(format!("#EXT-X-MAP:URI=\"https://c/{map}/init.mp4\"").into()),
            program_date_time: None,
            discontinuity: false,
            ad_marker: false,
        }
    }

    #[test]
    fn recording_floor_expires_with_the_window_and_preserves_sequences() {
        let mut t = Timeline::new(4);
        for i in 0..6 { t.push(&[seg(i, "live", "same")], &[], "live"); }
        t.push(&[seg(6, "Amazon", "ad")], &[], "live");
        assert!(t.render_since(false, 6).is_empty());
        for i in 10..13 {
            t.push(&[seg(i, "live", "same")], &[], "live");
            let fresh = t.render_since(false, 6);
            assert!(fresh.contains("#EXT-X-MEDIA-SEQUENCE:6\n"));
            assert!(fresh.contains("#EXT-X-DISCONTINUITY-SEQUENCE:1\n"));
            assert_eq!(fresh.matches("#EXTINF:").count(), (i - 9) as usize);
            assert_eq!(fresh, t.render_since(true, 6));
            assert_eq!(t.render().matches("#EXTINF:").count(), 4);
        }
        t.push(&[seg(13, "live", "same")], &[], "live");
        assert_eq!(t.render_since(false, 6), t.render());
    }

    #[test]
    fn hevc_recording_return_starts_at_fresh_main_even_without_a_backup() {
        let mut t = Timeline::new(8);
        for i in 0..11 { t.push(&[seg(i, "live", "same")], &[], "live"); }
        let before = t.render_for_decoder(true);
        t.push(&[seg(11, "Amazon", "ad")], &[], "live");
        assert_eq!(t.render_for_decoder(true), before);
        for i in 30..38 {
            t.push(&[seg(i, "live", "same")], &[], "live");
            let fresh = t.render_for_decoder(true);
            assert!(fresh.contains("#EXT-X-MEDIA-SEQUENCE:11\n"));
            assert!(fresh.contains("#EXT-X-DISCONTINUITY-SEQUENCE:1\n"));
            assert_eq!(fresh.matches("#EXTINF:").count(), (i - 29) as usize);
            assert!(!fresh.contains("#EXT-X-DISCONTINUITY\n"));
            assert_eq!(fresh.matches("#EXT-X-MAP:").count(), 1);
            if i == 32 { assert_eq!(t.render().matches("#EXTINF:").count(), 8); }
        }
        assert_eq!(t.render_for_decoder(true), t.render());
    }

    #[test]
    fn hevc_never_advertises_avc_even_on_an_overlapping_return() {
        let mut t = Timeline::new(4);
        t.push(&[seg(1, "live", "high")], &[], "live");
        assert_eq!(t.render_for_decoder(true), t.render());
        t.push(&[seg(2, "Amazon", "ad")], &[seg(2, "live", "low")], "live");
        assert!(t.render_for_decoder(true).is_empty());
        assert!(t.render().contains("/low/"));
        for seq in 3..=6 {
            t.push(&[seg(seq, "live", "high")], &[], "live");
            let high = t.render_for_decoder(true);
            assert!(!high.contains("/low/"));
            assert!(high.contains("#EXT-X-MEDIA-SEQUENCE:2\n"));
            assert!(high.contains("#EXT-X-DISCONTINUITY-SEQUENCE:2\n"));
            assert_eq!(high.matches("#EXT-X-MAP:").count(), 1);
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
    fn ad_only_midroll_holds_the_entire_window_until_clean_main_returns() {
        let mut t = Timeline::new(3);
        let live: Vec<_> = (0..5).map(|i| seg(i, "live", "m")).collect();
        t.push(&live, &[], "live");
        let before = t.render();
        for i in 5..325 {
            let ad = Segment { duration: 6.0, ..seg(i, "Amazon|1", "ad") };
            assert_eq!(t.push(&[ad], &[seg(i, "Amazon|1", "ad2")], "live"), 0);
            t.push(&[], &[], "live");
            assert_eq!(t.render(), before);
        }
        assert!(t.in_break());
        assert_eq!(t.stats.breaks, 1);
        assert_eq!(t.stats.starved, 320);
        assert_eq!(t.stats.ads_dropped, 320);
        assert_eq!((t.stats.ads_played, t.stats.ads_replayed), (0, 0));
        t.push(&[seg(325, "live", "m")], &[], "live");
        assert!(!t.in_break());
        assert_eq!(t.sketch(), "MM|M");
        assert_eq!(t.first_seq(), 3);
        assert_eq!(t.render().matches("#EXT-X-MAP:").count(), 2);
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
        // A fresh undated segment is still usable.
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
        // A stitched clock can be far ahead of the next broadcast frame.
        t.push(&[dated_min(2, 44, "Amazon|1", "ad")], &[dated_min(90, 44, "Amazon|1", "ad")], "live");
        assert!(t.in_break());
        assert_eq!(t.sketch(), "M");
        assert_eq!(t.transition_gap_ms, 44_000);
        assert_eq!(t.first_ad_pdt, t.last_clean_pdt + 44_000);
        let appended = t.push(&[dated_min(3, 46, "Amazon|1", "ad")], &[dated_min(50, 2, "live", "b"), dated_min(51, 4, "live", "b")], "live");
        assert_eq!(appended, 2);
        assert_eq!(t.sketch(), "M|bb");
        assert_eq!(t.stats.repeats, 0);
        assert_eq!(t.ads_skipped, 2);
        // A repeated backup is unusable. Hold the window and count starvation.
        let before = t.render();
        assert_eq!(t.push(&[dated_min(4, 48, "Amazon|1", "ad")], &[dated_min(52, 2, "live", "b")], "live"), 0);
        assert_eq!(t.stats.repeats, 1);
        assert_eq!(t.stats.starved, 2);
        assert_eq!(t.render(), before);
        t.push(&[dated_min(5, 6, "live", "m")], &[], "live");
        assert_eq!(t.sketch(), "M|bb|M");
        t.push(&[dated_min(6, 8, "Amazon|2", "ad")], &[], "live");
        assert_eq!(t.stats.breaks, 2);
        assert_eq!(t.ads_skipped, 1);
        assert_eq!(t.transition_gap_ms, 2_000);
        assert_eq!(t.stats.ads_dropped, 4);
    }

    #[test]
    fn cold_join_never_emits_ad_media_or_metadata() {
        let mut t = Timeline::new(8);
        let empty = t.render();
        // No initial content, a lengthy pod and a playlist that stops moving.
        for i in 0..200 {
            t.push(&[seg(i, "Amazon|1", "ad")], &[seg(i, "Amazon|2", "ad2")], "live");
        }
        for _ in 0..200 {
            t.push(&[], &[], "live");
        }
        assert!(t.in_break());
        assert!(t.segments().is_empty());
        assert_eq!(t.render(), empty);
        assert_eq!(t.stats.ads_dropped, 200);
        assert_eq!((t.stats.ads_played, t.stats.ads_replayed), (0, 0));
        assert_eq!(t.push(&[], &[seg(3, "live", "b")], "live"), 1);
        assert_eq!(t.sketch(), "b");
        t.push(&[seg(201, "live", "m")], &[], "live");
        assert_eq!(t.sketch(), "b|M");
        assert!(!t.render().contains("/ad"));
    }

    #[test]
    fn mixed_batches_exclude_marked_live_and_preserve_same_map_boundaries() {
        let mut t = Timeline::new(8);
        let marked = |i| Segment { ad_marker: true, ..seg(i, "live", "ad") };
        t.push(&[seg(1, "live", "m"), marked(2), seg(3, "live", "m")], &[], "live");
        assert_eq!(t.sketch(), "M|M");
        assert!(!t.in_break());
        t.allow_repeats = true;
        let backups = [marked(50), seg(51, "live", "b"), seg(52, "Amazon|1", "ad"), seg(53, "live", "b")];
        assert_eq!(t.push(&[marked(4)], &backups, "live"), 2);
        assert_eq!(t.sketch(), "M|M|b|b");
        assert!(t.in_break());
        t.push(&[marked(5), seg(6, "live", "m")], &[marked(54)], "live");
        assert_eq!(t.sketch(), "M|M|b|b|M");
        assert_eq!(t.stats.breaks, 2);
        assert_eq!(t.stats.ads_dropped, 3);
        assert_eq!((t.stats.ads_played, t.stats.ads_replayed), (0, 0));
        assert!(!t.render().contains("/ad/"));
    }

    #[test]
    fn repeated_undated_warm_batch_does_not_advance_the_player() {
        let mut t = Timeline::new(8);
        t.push(&[seg(1, "live", "m")], &[], "live");
        let backup = [seg(20, "live", "b")];
        assert_eq!(t.push(&[seg(2, "Amazon|1", "ad")], &backup, "live"), 1);
        let before = t.render();
        assert_eq!(t.push(&[seg(3, "Amazon|1", "ad")], &backup, "live"), 0);
        assert_eq!(t.stats.repeats, 1);
        assert_eq!(t.stats.starved, 1);
        assert_eq!(t.render(), before);
        assert_eq!(t.push(&[], &[seg(21, "live", "b")], "live"), 1);
        assert_eq!(t.sketch(), "M|bb");
    }

    #[test]
    fn same_map_resume_carries_gap_over_repeated_first_frame() {
        let mut t = Timeline::new(6);
        let live = |i| Segment {
            program_date_time: Some(format!("#EXT-X-PROGRAM-DATE-TIME:2026-11-30T12:03:{i:02}.000Z")),
            ..seg(i, "live", "m")
        };
        t.push(&[live(2)], &[], "live");
        t.push(&[seg(3, "Amazon|1", "ad")], &[], "live");
        t.push(&[live(2), live(4), live(6)], &[], "live");
        assert_eq!(t.stats.repeats, 1);
        assert_eq!(t.sketch(), "M|MM");
        assert!(!t.in_break());
    }

    #[test]
    fn overlapping_main_rejoin_preserves_one_last_backup_without_latching_the_break() {
        let mut t = Timeline::new(6);
        let live = |i, map: &str| Segment {
            program_date_time: Some(format!("#EXT-X-PROGRAM-DATE-TIME:2026-11-30T12:03:{i:02}.000Z")),
            ..seg(i, "live", map)
        };
        t.push(&[live(2, "m")], &[], "live");
        t.push(&[seg(3, "Amazon|1", "ad")], &[live(4, "b")], "live");
        assert_eq!(t.push(&[live(4, "m")], &[live(6, "b")], "live"), 1);
        assert!(!t.in_break());
        assert_eq!(t.sketch(), "M|bb");
        assert_eq!(t.stats.repeats, 1);
        assert_eq!(t.push(&[live(6, "m")], &[live(8, "b")], "live"), 0);
        t.push(&[live(8, "m")], &[live(8, "b")], "live");
        assert!(!t.in_break());
        assert_eq!(t.sketch(), "M|bb|M");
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
    fn evicted_main_segments_cannot_rewind_the_stream() {
        let mut t = Timeline::new(3);
        let dated = |i| Segment {
            program_date_time: Some(format!("#EXT-X-PROGRAM-DATE-TIME:2026-11-30T12:00:{i:02}.000Z")),
            ..seg(i, "live", "m")
        };
        for i in (0..=20).step_by(2) { t.push(&[dated(i)], &[], "live"); }
        let before = t.render();
        t.push(&[dated(0), dated(2), dated(4)], &[], "live");
        assert_eq!(t.render(), before);
        assert_eq!(t.stats.main, 11);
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

        // A re-resolved URL can describe the same skewed picture after
        // it left the playlist. Another backup with a normal clock is usable.
        for seq in 4..=12 {
            t.push(&[dated_min(seq, 0, seq * 2 + 8, "live", "m")], &[], "live");
        }
        let stale = dated_min(70, 1, 10, "live", "new-token");
        assert!(!t.advances_edge(&stale));
        t.push(&[dated_min(13, 0, 34, "Amazon|2", "ad")], &[stale], "live");
        assert_eq!(t.stats.backup, 1);
        let clean = dated_min(71, 0, 36, "live", "other");
        assert!(t.advances_edge(&clean));
        t.push(&[], &[clean], "live");
        assert_eq!(t.stats.backup, 2);
    }

    #[test]
    fn backup_discontinuity_is_emitted_even_without_map_change() {
        let ts = |seq: u64, disc: bool| Segment {
            seq, duration: 2.0, title: "live".into(), uri: format!("https://c/{seq}.ts"),
            map: None, program_date_time: None, discontinuity: disc, ad_marker: false,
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
            map: None, program_date_time: None, discontinuity: false, ad_marker: false,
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
