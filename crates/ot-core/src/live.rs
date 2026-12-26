//! Upstream pollers and the session that keeps a [`Timeline`] fed.

mod poll;
use std::sync::Arc;
use crate::config::Way;
use crate::hls::{self, Segment};
use crate::i18n::{tr, trf};
use crate::timeline::Timeline;
use crate::twitch::Twitch;
use std::time::{Duration, Instant};

/// How many segments a fresh upstream hands out at once (joins near the live edge).
const JOIN_SEGMENTS: usize = 3;
/// No new segment for this long: the upstream is resolved again.
const STALL: Duration = Duration::from_secs(12);

/// Two normal playlist refreshes. Do not keep advertising a stationary picture.
pub(crate) const FRESH: Duration = Duration::from_secs(4);

/// Which segments of a fetched playlist are new. Pure: see the tests.
///
/// Every re-resolve gives a new usher session whose numbering is its own (a fresh token that got a
/// preroll starts at MEDIA-SEQUENCE 0, a clean one carries the stream's), so the cursor is dropped then
/// and the next fetch joins at the edge, its first segment marked as a discontinuity. The same happens
/// when the newest sequence falls behind the cursor.
#[derive(Debug, Default, Clone)]
pub struct Cursor {
    pub next_seq: Option<u64>,
    /// Set when the cursor was dropped on a running upstream: the next join is a discontinuity.
    pub rejoin: bool,
    pub resets: u32,
}

impl Cursor {
    pub fn drop_cursor(&mut self) {
        if self.next_seq.is_some() {
            self.rejoin = true;
            self.resets += 1;
        }
        self.next_seq = None;
    }

    pub fn select(&mut self, segments: Vec<Segment>) -> Vec<Segment> {
        if let (Some(next), Some(last)) = (self.next_seq, segments.last()) {
            if last.seq + 1 < next {
                self.drop_cursor();
            }
        }
        let mut new: Vec<Segment> = match self.next_seq {
            None => {
                let n = segments.len();
                segments.into_iter().skip(n.saturating_sub(JOIN_SEGMENTS)).collect()
            }
            Some(next) => segments.into_iter().filter(|s| s.seq >= next).collect(),
        };
        new.retain(|s| !s.uri.is_empty());
        if let Some(last) = new.last() {
            self.next_seq = Some(last.seq + 1);
            if std::mem::take(&mut self.rejoin) {
                new[0].discontinuity = true;
            }
        }
        new
    }
}

#[derive(Clone)]
pub struct Upstream {
    pub way: Way,
    pub max_height: u32,
    url: Option<String>,
    height: u32,
    avc: bool,
    /// Once published the TV needs a new session to change video codecs.
    decoder_high: Option<bool>,
    pub quality: String,
    /// The master's qualities (Twitch's name, height), best first: the player's quality menu.
    pub variants: Vec<(String, u32)>,
    pub cursor: Cursor,
    /// When the last new segment arrived (a playlist that stops moving is resolved again).
    last_new: Option<Instant>,
    /// Signed in, the signed-in viewer's list is asked beside the guest's for Twitch's 1440p (the main upstream).
    pub high: bool,
    /// How many of the variants only the account's list has (Twitch's 1440p).
    pub extra: usize,
    /// The picked variant as a master declares it (codecs, picture, frame rate): the TV sets its decoder up by it.
    pub inf: String,
    /// The picked variant is one only the account's list has (Twitch's 1440p, HEVC).
    pub playing_high: bool,
    /// Test hook (issue 1): between these instants the media playlist stays as it was when they began, as a Twitch
    /// edge that stops moving; at this instant one fetch fails, as the network does.
    pub fake_stuck: Option<(Instant, Instant)>,
    stuck_text: Option<String>,
    pub fake_error: Option<Instant>,
    /// When the commercial break in the playlist ends, as its newest segments told it.
    break_ends: Option<Instant>,
}

/// A commercial break every way has, no clean picture meanwhile (bolli session.ts BreakLeft).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wait {
    /// None: Twitch does not tell.
    pub ends_at: Option<Instant>,
}

impl Wait {
    /// How long until the stream is back (bolli break-badge.ts tick).
    pub fn line(&self, now: Instant) -> String {
        match self.clock(now) {
            Some(c) => trf("Back in {0}", &[&c]),
            None => tr("Back in a moment").into(),
        }
    }

    /// The time left as m:ss, seconds rounded up (None: not told, or over).
    fn clock(&self, now: Instant) -> Option<String> {
        let s = self.ends_at?.saturating_duration_since(now).as_millis().div_ceil(1000);
        (s > 0).then(|| format!("{}:{:02}", s / 60, s % 60))
    }
}

fn is_hevc(v: &hls::Variant) -> bool {
    v.codecs.split(',').map(str::trim).any(|c| c.starts_with("hev1") || c.starts_with("hvc1"))
}

fn is_avc(v: &hls::Variant) -> bool {
    v.codecs.split(',').map(str::trim).any(|c| c.starts_with("avc1") || c.starts_with("avc3"))
}

impl Upstream {
    pub fn new(way: Way, max_height: u32) -> Upstream {
        Upstream {
            way,
            max_height,
            url: None,
            height: 0,
            avc: false,
            decoder_high: None,
            quality: String::new(),
            variants: Vec::new(),
            cursor: Cursor::default(),
            last_new: None,
            high: false,
            extra: 0,
            inf: String::new(),
            playing_high: false,
            fake_stuck: None,
            stuck_text: None,
            fake_error: None,
            break_ends: None,
        }
    }

    pub(crate) fn break_end(&self) -> Option<Instant> {
        self.break_ends
    }

    pub fn resets(&self) -> u32 {
        self.cursor.resets
    }

    pub fn resolve(&mut self, tw: &Twitch, login: &str) -> anyhow::Result<()> {
        // (the signed-in viewer's list for Twitch's 1440p, asked at the same time: bolli session.ts HighList)
        let high = self.high && tw.auth.is_some();
        let way = self.way.clone();
        let (vs, extra) = std::thread::scope(|sc| {
            let account = high.then(|| {
                sc.spawn(|| -> anyhow::Result<Vec<hls::Variant>> {
                    let t = tw.live_token_as(login, &way.player_type, &way.platform, false)?;
                    let url = tw.live_master_url_high(login, &t);
                    Ok(hls::parse_master(&tw.get(&url)?, &url))
                })
            });
            let guest = self.resolve_guest(tw, login);
            let account = account.and_then(|h| h.join().ok()).and_then(|r| r.ok()).unwrap_or_default();
            guest.map(|vs| {
                let extra = hls::extra_variants(&vs, &account);
                (hls::merged(&vs, &extra), extra.len())
            })
        })?;
        let v = self.pick_variant(&vs)?;
        self.playing_high = is_hevc(v);
        self.height = v.height;
        self.avc = is_avc(v);
        self.extra = extra;
        self.inf = format!("BANDWIDTH={},RESOLUTION={}x{},CODECS=\"{}\",FRAME-RATE={:.3}", v.bandwidth.max(1), v.width, v.height, v.codecs, v.fps);
        self.quality = v.name.clone();
        self.variants = vs.iter().filter(|v| v.height > 0).map(|v| (v.name.clone(), v.height)).collect();
        self.url = Some(v.uri.clone());
        // A new usher session numbers its own segments.
        self.cursor.drop_cursor();
        Ok(())
    }

    fn pick_variant<'a>(&self, vs: &'a [hls::Variant]) -> anyhow::Result<&'a hls::Variant> {
        // The upstream list is sorted best first. A re-resolve cannot
        // silently switch decoder families underneath the player.
        let allowed = |v: &&hls::Variant| match self.decoder_high {
            Some(true) => is_hevc(v),
            Some(false) => is_avc(v) || v.codecs.is_empty(),
            None if !self.high => is_avc(v),
            None => is_avc(v) || v.codecs.is_empty() || (self.max_height > 1080 && is_hevc(v)),
        };
        vs.iter().filter(allowed).find(|v| v.height <= self.max_height)
            .or_else(|| vs.iter().rev().find(allowed))
            .ok_or_else(|| anyhow::anyhow!("master without a compatible video variant"))
    }

    /// The guest's master (or the account's for a subscribers-only stream): its variants.
    fn resolve_guest(&self, tw: &Twitch, login: &str) -> anyhow::Result<Vec<hls::Variant>> {
        let t = tw.live_token(login, &self.way.player_type, &self.way.platform)?;
        let master_url = tw.live_master_url(login, &t);
        let (master_url, master) = match tw.get(&master_url) {
            Ok(m) => (master_url, m),
            // Subscribers only (usher 403 unauthorized_entitlements): the guest's token cannot have it, the
            // account's may (bolli session.ts: asked again signed in, as the past broadcasts are).
            Err(e) if tw.auth.is_some() && crate::gate::classify_error(&e, false) == crate::gate::Failure::SubOnly => {
                let t = tw.live_token_as(login, &self.way.player_type, &self.way.platform, false)?;
                let url = tw.live_master_url(login, &t);
                let m = tw.get(&url)?;
                (url, m)
            }
            Err(e) => return Err(e),
        };
        Ok(hls::parse_master(&master, &master_url))
    }

    /// The segments not handed out before (oldest first). The URL is only asked again on an error or
    /// a stall: a periodic re-resolve would draw a fresh preroll each time.
    pub fn fetch_new(&mut self, tw: &Twitch, login: &str) -> anyhow::Result<Vec<Segment>> {
        if self.last_new.is_some_and(|t| t.elapsed() > STALL) {
            self.url = None; // no new segment for several target durations
            self.last_new = None;
        }
        if self.url.is_none() {
            self.resolve(tw, login)?;
        }
        let url = self.url.clone().unwrap_or_default();
        let now = Instant::now();
        if self.fake_error.is_some_and(|t| now >= t) {
            self.fake_error = None;
            self.url = None;
            anyhow::bail!("test: a made-up network error");
        }
        let stuck = self.fake_stuck.is_some_and(|(a, b)| now >= a && now < b);
        if !stuck {
            self.stuck_text = None;
        }
        let text = match self.stuck_text.clone().map(Ok).unwrap_or_else(|| tw.get(&url)) {
            Ok(t) => t,
            Err(e) => {
                self.url = None; // re-resolve next time (expired URL, moved edge)
                return Err(e);
            }
        };
        if stuck && self.stuck_text.is_none() {
            self.stuck_text = Some(text.clone());
        }
        let p = hls::parse_media(&text, &url, &tw.cfg.ad_class);
        let new = self.cursor.select(p.segments);
        // (only as segments come: a playlist asked twice would push the end back)
        if !new.is_empty() {
            self.break_ends = p.break_left.map(|s| Instant::now() + Duration::from_secs_f64(s.min(3600.0)));
        }
        if p.ended && new.is_empty() {
            // Stream ended normally (#EXT-X-ENDLIST): re-resolve on the next refresh instead of waiting STALL.
            self.url = None;
            self.last_new = None;
        } else if !new.is_empty() || self.last_new.is_none() {
            self.last_new = Some(Instant::now());
        }
        Ok(new)
    }
}

/// Clean video which cannot be sent to the current HEVC decoder. The
/// matching AVC restart consumes this once, with its cursor already past it.
pub(crate) struct Handoff {
    login: String,
    feed: Upstream,
    segments: Vec<Segment>,
    at: Instant,
}

impl Handoff {
    pub(crate) fn matches(&self, login: &str, cap: u32) -> bool {
        self.login.eq_ignore_ascii_case(login) && self.at.elapsed() < FRESH
            && cap <= 1080 && self.feed.avc && (1..=cap).contains(&self.feed.height)
    }
}

/// Main and one warm backup. A second worker can take over the same polling
/// slot while an abandoned request finishes. No per-way request fan-out.
pub struct LiveSession {
    pub login: String,
    pub main: Upstream,
    pub backups: Vec<Upstream>,
    pub timeline: Timeline,
    context: Arc<Twitch>,
    main_poll: poll::Poll,
    backup_poll: poll::Poll,
    spare: poll::Poll,
    backup_at: usize,
    backup_ad_rotations: usize,
    dry_polls: u8,
    warm_misses: u8,
    backup_gap: bool,
    /// Last accepted backup segment and whether it needs a small plane.
    pub(crate) supply: Option<(Instant, bool)>,
    pub(crate) handoff: Option<Arc<Handoff>>,
    carried: Option<Arc<Handoff>>,
    pub last_error: Option<String>,
    /// Test hook: main segments between these instants count as a stitched break.
    pub fake_break: Option<(Instant, Instant)>,
    /// Test hook: the made-up break is on every way.
    pub fake_all: bool,
}

impl LiveSession {
    pub fn new(tw: &Twitch, login: &str, max_height: u32) -> LiveSession {
        let mut main = Upstream::new(Way { player_type: tw.cfg.main_player_type.clone(), platform: tw.cfg.platform.clone() }, max_height);
        main.high = true;
        let backups = tw.cfg.backup.iter().map(|w| Upstream::new(w.clone(), max_height.min(1080))).collect();
        LiveSession {
            login: login.to_lowercase(), main, backups, timeline: Timeline::new(8),
            context: Arc::new(tw.clone()), main_poll: Default::default(), backup_poll: Default::default(), spare: Default::default(),
            backup_at: 0, backup_ad_rotations: 0, dry_polls: 0, warm_misses: 0, backup_gap: false,
            supply: None, handoff: None, carried: None, last_error: None, fake_break: None, fake_all: false,
        }
    }

    pub(crate) fn resume(&mut self, feed: Arc<Handoff>) {
        if !feed.matches(&self.login, self.main.max_height) {
            return;
        }
        let Some(i) = self.backups.iter().position(|b| b.way == feed.feed.way) else { return };
        self.backups[i] = feed.feed.clone();
        self.backups[i].max_height = self.main.max_height;
        self.backup_at = i;
        self.main.decoder_high = Some(false);
        self.carried = Some(feed);
        self.timeline.resume_break();
    }

    fn rotate_backup(&mut self) {
        if self.backups.len() < 2 {
            return;
        }
        if self.backup_poll.abandon() {
            std::mem::swap(&mut self.backup_poll, &mut self.spare);
        }
        self.backup_at = (self.backup_at + 1) % self.backups.len();
        self.backup_gap = true;
        self.dry_polls = 0;
        let b = &mut self.backups[self.backup_at];
        b.last_new = None;
        b.cursor.drop_cursor();
    }

    fn on_backup_result(&mut self, breaking: bool, unusable: bool, advanced: bool) {
        if !breaking || advanced {
            self.dry_polls = 0;
            self.backup_ad_rotations = 0;
            return;
        }
        // One empty poll can just be the gap between two segments. An ad,
        // failed request or two polls without progress warrants a secondary.
        self.dry_polls = self.dry_polls.saturating_add(1);
        if (unusable || self.dry_polls >= 2) && self.backup_ad_rotations < self.backups.len().saturating_sub(1) {
            self.backup_ad_rotations += 1;
            self.rotate_backup();
        }
    }

    pub fn refresh(&mut self, tw: &Twitch) -> anyhow::Result<()> {
        if self.context.auth != tw.auth {
            // Never accept a delayed answer or a carried feed from another account.
            self.context = Arc::new(tw.clone());
            self.main_poll = Default::default();
            self.backup_poll = Default::default();
            self.spare = Default::default();
            self.handoff = None;
            self.carried = None;
            for b in self.backups.iter_mut().chain(std::iter::once(&mut self.main)) {
                b.url = None;
                b.cursor.drop_cursor();
            }
        }
        let deadline = Instant::now() + Duration::from_millis(250);
        let breaking = self.timeline.in_break();
        let main_job = self.main_poll.start(&self.context, &self.login, &self.main);
        let carried = self.carried.take().filter(|h| h.matches(&self.login, self.main.max_height));
        let backup_job = self.backups.get(self.backup_at).filter(|_| carried.is_none())
            .map(|b| self.backup_poll.start(&self.context, &self.login, b));
        let main = main_job.and_then(|_| self.main_poll.take(&mut self.main, breaking.then_some(deadline)).unwrap_or(Ok(Vec::new())));
        let backup = if let Some(h) = carried.filter(|h| h.matches(&self.login, self.main.max_height)) {
            Ok(h.segments.clone())
        } else if let Some(job) = backup_job {
            let end = if breaking { deadline } else { Instant::now() + Duration::from_millis(150) };
            job.and_then(|_| self.backup_poll.take(&mut self.backups[self.backup_at], Some(end)).unwrap_or(Ok(Vec::new())))
        } else {
            Ok(Vec::new())
        };
        self.publish(main, backup, &tw.cfg.live_title)
    }

    fn publish(&mut self, main: anyhow::Result<Vec<Segment>>, backup: anyhow::Result<Vec<Segment>>, live_title: &str) -> anyhow::Result<()> {
        self.last_error = None;
        let (mut primary, main_err) = match main {
            Ok(m) => (m, None),
            Err(e) => {
                let msg = format!("{e:#}");
                if !self.timeline.in_break() || msg.contains("Can not find channel") || msg.contains("offline or no token") {
                    self.supply = None;
                    self.handoff = None;
                    return Err(e);
                }
                (Vec::new(), Some(e))
            }
        };
        let failed = backup.is_err();
        let mut other = backup.unwrap_or_else(|e| {
            self.last_error = Some(format!("backup: {e}"));
            Vec::new()
        });
        let now = Instant::now();
        if self.fake_break.is_some_and(|(from, to)| now >= from && now < to) {
            for s in &mut primary {
                s.title = "FAKE-AD".into();
            }
            if self.fake_all {
                other.iter_mut().for_each(|s| s.title = "FAKE-AD".into());
            }
        }
        let feed = self.backups.get(self.backup_at);
        let playable = feed.is_some_and(|f| {
            f.avc && (1..=f.max_height).contains(&f.height) && f.last_new.is_some_and(|at| at.elapsed() < FRESH)
        });
        let unusable = failed || (!other.is_empty() && (!playable || other.last().is_some_and(|s| s.is_ad(live_title))));
        if self.backup_gap {
            if let Some(first) = other.first_mut() {
                first.discontinuity = true;
            }
        }
        let before = self.timeline.stats.backup;
        let high = self.main.playing_high;
        let compatible = !high && (self.main.avc || self.main.inf.is_empty());
        self.timeline.push(&primary, if playable && compatible { &other } else { &[] }, live_title);
        let advanced = self.timeline.stats.backup > before;
        if !self.timeline.segments().is_empty() {
            self.main.decoder_high = Some(high);
        }
        let breaking = self.timeline.in_break();
        if !breaking {
            self.handoff = None;
            self.supply = None;
        } else if let Some(b) = feed {
            if advanced {
                self.backup_gap = false;
                self.supply = b.last_new.map(|at| (at, b.way.player_type == "picture-by-picture" || b.height <= 480));
            }
            if high && (unusable || !other.is_empty()) {
                // Retain only a fresh, contiguous, unplayed AVC suffix. This
                // also covers an ordinary 720p/1080p feed already contributing.
                let n = other.iter().rev().take(JOIN_SEGMENTS)
                    .take_while(|s| !s.is_ad(live_title) && self.timeline.advances_backup(s)).count();
                self.handoff = (!unusable && n > 0 && b.url.is_some() && b.cursor.next_seq.is_some()).then(|| {
                    let at = b.last_new.unwrap_or(now);
                    Arc::new(Handoff { login: self.login.clone(), feed: b.clone(), segments: other.split_off(other.len() - n), at })
                });
            }
        }
        let confirmed = self.handoff.as_ref().is_some_and(|h| h.at.elapsed() < FRESH);
        self.on_backup_result(breaking, unusable, advanced || confirmed);
        // Avoid keeping a known ad-only way warm while the main picture
        // still plays. Use the existing single request slot and throttle
        // changes so one bad response does not churn through the pool.
        if breaking || advanced {
            self.warm_misses = 0;
        } else if unusable {
            self.warm_misses = self.warm_misses.saturating_add(1);
            if failed || self.warm_misses >= 2 {
                self.rotate_backup();
                self.warm_misses = 0;
            }
        } else if !other.is_empty() {
            self.warm_misses = 0;
        }
        if let Some(e) = main_err {
            self.last_error = Some(format!("main: {e:#}"));
            if !advanced && !confirmed {
                return Err(e);
            }
        }
        Ok(())
    }


    /// The break the viewer waits out (None: there is a picture).
    pub fn waiting(&self) -> Option<Wait> {
        let now = Instant::now();
        let fake = self.fake_break.filter(|(from, to)| self.fake_all && now >= *from && now < *to).map(|(_, to)| to);
        self.timeline.waiting().then(|| Wait { ends_at: fake.or(self.main.break_ends) })
    }

    pub fn backup_quality(&self) -> &str {
        if self.backups.is_empty() {
            return "";
        }
        &self.backups[self.backup_at % self.backups.len()].quality
    }

    pub fn backup_way(&self) -> String {
        if self.backups.is_empty() {
            return String::new();
        }
        let w = &self.backups[self.backup_at % self.backups.len()].way;
        format!("{}/{}", w.player_type, w.platform)
    }
}

#[cfg(test)]
mod tests {
    use super::Cursor;
    use crate::hls::Segment;

    fn segs(from: u64, n: u64) -> Vec<Segment> {
        (from..from + n)
            .map(|q| Segment { seq: q, duration: 2.0, title: "live".into(), uri: format!("u{q}"), map: None, program_date_time: None, discontinuity: false })
            .collect()
    }

    #[test]
    fn wait_counts_down() {
        // (the clock, not the line: another test changes the language meanwhile)
        let now = std::time::Instant::now();
        let at = |ms: u64| super::Wait { ends_at: Some(now + std::time::Duration::from_millis(ms)) }.clock(now);
        assert_eq!(at(20_000).as_deref(), Some("0:20"));
        assert_eq!(at(19_001).as_deref(), Some("0:20"));
        assert_eq!(at(65_000).as_deref(), Some("1:05"));
        assert_eq!(at(0), None);
        assert_eq!(super::Wait { ends_at: None }.clock(now), None);
    }

    #[test]
    fn joins_then_follows() {
        let mut c = Cursor::default();
        let a = c.select(segs(100, 10));
        assert_eq!(a.iter().map(|s| s.seq).collect::<Vec<_>>(), [107, 108, 109]);
        assert!(!a[0].discontinuity);
        assert!(c.select(segs(101, 10)).iter().map(|s| s.seq).eq([110]));
        assert!(c.select(segs(101, 10)).is_empty());
    }

    #[test]
    fn renumbered_playlist_rejoins_with_discontinuity() {
        let mut c = Cursor::default();
        c.select(segs(15900, 10));
        // A new usher session (e.g. a re-resolve that drew a preroll) numbers from 0.
        let b = c.select(segs(0, 3));
        assert_eq!(b.iter().map(|s| s.seq).collect::<Vec<_>>(), [0, 1, 2]);
        assert!(b[0].discontinuity && !b[1].discontinuity);
        assert_eq!(c.resets, 1);
        assert!(c.select(segs(1, 3)).iter().map(|s| s.seq).eq([3]));
    }

    #[test]
    fn resolve_drops_cursor_even_when_numbers_go_up() {
        let mut c = Cursor::default();
        c.select(segs(10, 5));
        c.drop_cursor(); // what Upstream::resolve does
        let b = c.select(segs(500, 8));
        assert_eq!(b.first().map(|s| (s.seq, s.discontinuity)), Some((505, true)));
    }

    #[test]
    fn backup_rotation_stops_after_trying_all_ways_with_ads() {
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let mut s = super::LiveSession::new(&tw, "ch", 1080);
        let n = s.backups.len();
        assert_eq!(n, 7);
        assert_eq!(s.backup_at, 0);

        for expected in 1..n {
            s.on_backup_result(true, true, false);
            assert_eq!(s.backup_at, expected);
        }
        // After trying all backup ways, stay on the last instead of wrapping back to 0.
        s.on_backup_result(true, true, false);
        assert_eq!(s.backup_at, n - 1);
        s.on_backup_result(true, true, false);
        assert_eq!(s.backup_at, n - 1);

        // Once the break ends, rotation budget resets.
        s.on_backup_result(false, false, true);
        assert_eq!(s.backup_ad_rotations, 0);
    }
    fn ad(seq: u64) -> Vec<Segment> {
        let mut v = segs(seq, 1);
        v[0].title = "ad".into();
        v
    }

    fn channel(cap: u32) -> (crate::twitch::Twitch, super::LiveSession) {
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let mut s = super::LiveSession::new(&tw, "channel", cap);
        for b in &mut s.backups {
            b.avc = true;
            b.url = Some("https://example.invalid/test".into());
            b.height = 720;
            b.last_new = Some(std::time::Instant::now());
            b.cursor.next_seq = Some(32);
        }
        (tw, s)
    }

    #[test]
    fn prewarm_rotates_a_known_bad_way_without_relabeling_an_empty_reply() {
        let (_, mut s) = channel(1080);
        s.publish(Ok(segs(1, 1)), Ok(ad(5)), "live").unwrap();
        s.publish(Ok(segs(2, 1)), Ok(vec![]), "live").unwrap();
        assert_eq!(s.backup_at, 0);
        s.publish(Ok(segs(3, 1)), Ok(ad(6)), "live").unwrap();
        assert_eq!(s.backup_at, 1);
        s.backups[1].last_new = Some(std::time::Instant::now());
        s.publish(Ok(ad(4)), Ok(segs(7, 1)), "live").unwrap();
        assert_eq!(s.backup_at, 1);
        assert!(s.supply.unwrap().1);
        assert_eq!(s.timeline.sketch(), "MMM|b");
    }

    #[test]
    fn an_empty_backup_list_and_unknown_primary_codec_can_still_play_main() {
        let (_, mut s) = channel(1080);
        let vs = crate::hls::parse_master("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1,RESOLUTION=640x360\na.m3u8\n", "https://example.invalid/master.m3u8");
        assert_eq!(s.main.pick_variant(&vs).unwrap().height, 360);
        assert!(s.backups[0].pick_variant(&vs).is_err());
        s.backups.clear();
        s.publish(Ok(ad(1)), Ok(vec![]), "live").unwrap();
        assert!(s.waiting().is_some());
        s.publish(Ok(segs(2, 1)), Ok(vec![]), "live").unwrap();
        assert!(s.waiting().is_none());
        assert_eq!(s.timeline.sketch(), "M");
    }

    #[test]
    fn prefer_the_contributing_feed_then_rotate_if_it_stops() {
        let (_, mut s) = channel(1080);
        s.publish(Ok(ad(3)), Ok(segs(28, 1)), "live").unwrap();
        assert!(s.supply.unwrap().1); // picture-by-picture, even if 720p
        let before = s.supply;
        s.publish(Ok(ad(4)), Ok(vec![]), "live").unwrap();
        assert_eq!(s.backup_at, 0);
        assert_eq!(s.supply, before);
        s.publish(Ok(ad(5)), Ok(vec![]), "live").unwrap();
        assert!(s.waiting().is_some());
        assert_eq!(s.backup_at, 1);
        s.publish(Ok(ad(6)), Ok(ad(30)), "live").unwrap();
        assert_eq!(s.backup_at, 2);
        s.backups[2].last_new = Some(std::time::Instant::now());
        s.publish(Ok(ad(7)), Ok(segs(31, 1)), "live").unwrap();
        assert!(!s.supply.unwrap().1); // ordinary HD stays full size
        assert!(s.waiting().is_none());
        assert_eq!(s.timeline.sketch(), "b|b");
        assert_eq!(s.backup_at, 2);
        s.backups[2].height = 480;
        s.publish(Ok(ad(8)), Ok(segs(32, 1)), "live").unwrap();
        assert!(s.supply.unwrap().1);
        s.publish(Ok(segs(9, 1)), Ok(segs(33, 1)), "live").unwrap();
        assert!(s.supply.is_none() && !s.timeline.in_break());
        assert_eq!(s.timeline.stats.skipped, 1);
    }

    #[test]
    fn a_blocked_main_cannot_hold_a_ready_backup_or_duplicate_its_cursor() {
        let (tw, mut s) = channel(1080);
        s.publish(Ok(ad(1)), Ok(segs(28, 1)), "live").unwrap();
        let main = s.main_poll.pending_reply();
        let mut next = s.backups[0].clone();
        next.cursor.next_seq = Some(30);
        s.backup_poll.pending_reply().send((std::time::Instant::now(), next, Ok(segs(29, 1)))).unwrap();
        // The held sender has not completed. A join here would deadlock.
        s.refresh(&tw).unwrap();
        assert_eq!(s.timeline.sketch(), "bb");
        assert_eq!(s.backups[0].cursor.next_seq, Some(30));
        main.send((std::time::Instant::now(), s.main.clone(), Ok(segs(3, 1)))).unwrap();
        s.backup_poll.pending_reply().send((std::time::Instant::now(), s.backups[0].clone(), Ok(vec![]))).unwrap();
        s.refresh(&tw).unwrap();
        assert_eq!(s.timeline.sketch(), "bb|M");
        assert!(s.supply.is_none());
    }

    #[test]
    fn high_decoder_never_receives_avc_and_a_guest_restart_keeps_exactly_the_ready_feed() {
        for (index, height) in [(0, 360), (2, 720), (2, 1080)] {
            let (tw, mut high) = channel(1440);
            high.main.playing_high = true;
            high.backup_at = index;
            high.backups[index].height = height;
            high.publish(Ok(segs(1, 1)), Ok(vec![]), "live").unwrap();
            high.publish(Ok(ad(2)), Ok(segs(30, 2)), "live").unwrap();
            assert_eq!(high.timeline.sketch(), "M");
            assert!(high.supply.is_none());
            let feed = high.handoff.unwrap();
            assert!(feed.matches("CHANNEL", 1080));
            assert!(!feed.matches("elsewhere", 1080));
            assert!(!feed.matches("channel", height - 1));
            let mut guest = super::LiveSession::new(&tw, "channel", 1080);
            guest.resume(feed);
            assert_eq!(guest.backup_at, index);
            assert_eq!(guest.backups[index].cursor.next_seq, Some(32));
            guest.main_poll.pending_reply().send((std::time::Instant::now(), guest.main.clone(), Err(anyhow::anyhow!("transient")))).unwrap();
            guest.refresh(&tw).unwrap();
            assert_eq!(guest.timeline.sketch(), "bb");
            assert_eq!(guest.supply.unwrap().1, index == 0);
            assert!(guest.carried.is_none());
            guest.publish(Ok(segs(4, 1)), Ok(segs(32, 1)), "live").unwrap();
            assert_eq!(guest.timeline.sketch(), "bb|M");
            assert!(!guest.timeline.in_break());
        }
    }

    #[test]
    fn ad_stale_incompatible_and_failed_feeds_are_not_carried() {
        let (_, mut s) = channel(1440);
        s.main.playing_high = true;
        s.publish(Ok(ad(0)), Ok(ad(31)), "live").unwrap();
        s.publish(Ok(ad(1)), Ok(vec![]), "live").unwrap();
        assert!(s.handoff.is_none());
        s.backups[s.backup_at].last_new = Some(std::time::Instant::now() - super::FRESH);
        s.publish(Ok(ad(2)), Ok(segs(32, 1)), "live").unwrap();
        assert!(!s.handoff.as_ref().is_some_and(|h| h.matches("channel", 1080)));
        s.backups[s.backup_at].avc = false;
        s.publish(Ok(ad(3)), Ok(segs(33, 1)), "live").unwrap();
        assert!(s.handoff.is_none());
        s.publish(Ok(ad(4)), Err(anyhow::anyhow!("timeout")), "live").unwrap();
        assert!(s.handoff.is_none() && s.waiting().is_some());
        assert!(s.publish(Err(anyhow::anyhow!("Can not find channel")), Ok(segs(36, 1)), "live").is_err());
        assert!(s.supply.is_none() && s.handoff.is_none());
    }

    impl super::Handoff {
        pub(crate) fn fixture() -> std::sync::Arc<Self> {
            let (_, mut s) = channel(1440);
            s.main.playing_high = true;
            s.publish(Ok(ad(1)), Ok(segs(31, 1)), "live").unwrap();
            s.handoff.unwrap()
        }
    }

    #[test]
    fn decoder_family_is_stable_after_the_first_publication() {
        let (_, mut s) = channel(1440);
        let input = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=30,RESOLUTION=2560x1440,CODECS=\"hvc1.1.6,mp4a.40.2\"\nh.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=25,RESOLUTION=1920x1080,CODECS=\"avc1.64002a,mp4a.40.2\"\na.m3u8\n";
        let vs = crate::hls::parse_master(input, "https://example.invalid/master.m3u8");
        assert_eq!(s.main.pick_variant(&vs).unwrap().height, 1440);
        assert_eq!(s.backups[0].pick_variant(&vs).unwrap().height, 1080);
        s.main.decoder_high = Some(true);
        assert!(s.main.pick_variant(&vs[1..]).is_err());
        s.main.decoder_high = Some(false);
        assert!(s.main.pick_variant(&vs[..1]).is_err());
        assert_eq!(s.main.pick_variant(&vs).unwrap().height, 1080);
    }
}
