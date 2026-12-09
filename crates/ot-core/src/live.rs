//! Upstream pollers and the session that keeps a [`Timeline`] fed.

use crate::config::Way;
use crate::hls::{self, Segment};
use crate::timeline::Timeline;
use crate::twitch::Twitch;
use std::time::{Duration, Instant};

/// How many segments a fresh upstream hands out at once (joins near the live edge).
const JOIN_SEGMENTS: usize = 3;
/// No new segment for this long: the upstream is resolved again.
const STALL: Duration = Duration::from_secs(12);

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

pub struct Upstream {
    pub way: Way,
    pub max_height: u32,
    url: Option<String>,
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
    /// A re-resolve flipped the codec family with no same-family variant
    /// available: the app must restart the pipeline, not splice.
    pub codec_flipped: bool,
    /// This session was resolved before the current break (kept whole-break).
    pub(crate) resolved_before_break: bool,
    /// Consecutive transient fetch errors. A slow GET must not throw a
    /// warm pre-break session away (a mid-break resolve is stitched); the
    /// URL is only dropped after repeated failures (expired/moved edge).
    fetch_failures: u8,
    /// Last fetched batch (ads, clean) and why the last fetch failed, for /status.
    pub last_batch_ads: usize,
    pub last_batch_clean: usize,
    pub last_fetch_err: Option<String>,
    /// Test hook (issue 1): between these instants the media playlist stays as it was when they began, as a Twitch
    /// edge that stops moving; at this instant one fetch fails, as the network does.
    pub fake_stuck: Option<(Instant, Instant)>,
    stuck_text: Option<String>,
    pub fake_error: Option<Instant>,
}

impl Upstream {
    pub fn new(way: Way, max_height: u32) -> Upstream {
        Upstream {
            way,
            max_height,
            url: None,
            quality: String::new(),
            variants: Vec::new(),
            cursor: Cursor::default(),
            last_new: None,
            high: false,
            extra: 0,
            inf: String::new(),
            playing_high: false,
            codec_flipped: false,
            resolved_before_break: false,
            fetch_failures: 0,
            last_batch_ads: 0,
            last_batch_clean: 0,
            last_fetch_err: None,
            fake_stuck: None,
            stuck_text: None,
            fake_error: None,
        }
    }

    pub fn resets(&self) -> u32 {
        self.cursor.resets
    }

    pub fn resolve(&mut self, tw: &Twitch, login: &str) -> anyhow::Result<()> {
        // A new usher session: whatever age the previous token had, this
        // one was resolved now (mid-break when the break is running), so it
        // must not inherit the pre-break whole-break policy.
        self.resolved_before_break = false;
        self.fetch_failures = 0;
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
        let v = hls::pick(&vs, self.max_height).ok_or_else(|| anyhow::anyhow!("master without variants"))?;
        // Codec family must be sticky within a session's playback: splicing
        // HEVC->H.264 (or back) mid-playback stops the TV picture. If a
        // re-resolve would flip the family, keep the previous pick instead.
        let new_high = extra > 0 && v.codecs.starts_with("hev");
        if !new_high && extra > 0 && !self.playing_high && self.url.is_some() {
            // Up-flip: account list now carries HEVC above the guest pick.
            // The guest list always contains H.264, so the sticky branch
            // below would pin 1080p forever; flag for a pipeline restart
            // onto the HEVC pick instead (only when a HEVC variant exists).
            if vs.iter().any(|x| x.codecs.starts_with("hev") && x.height <= self.max_height) {
                self.codec_flipped = true;
            }
        }
        if !self.inf.is_empty() && self.playing_high != new_high && self.url.is_some() {
            // Prefer the variant matching the established family.
            let want_hevc = self.playing_high;
            if let Some(prev) = vs.iter().find(|x| x.codecs.starts_with("hev") == want_hevc && x.height <= self.max_height) {
                let v = prev;
                self.playing_high = want_hevc;
                self.extra = extra;
                self.inf = format!("BANDWIDTH={},RESOLUTION={}x{},CODECS=\"{}\",FRAME-RATE={:.3}", v.bandwidth.max(1), v.width, v.height, v.codecs, v.fps);
                self.quality = v.name.clone();
                self.variants = vs.iter().filter(|v| v.height > 0).map(|v| (v.name.clone(), v.height)).collect();
                self.url = Some(v.uri.clone());
                self.cursor.drop_cursor();
                return Ok(());
            }
            // No same-family variant: accept the flip but flag it (the app
            // restarts the pipeline instead of splicing codecs).
            self.codec_flipped = true;
        }
        self.playing_high = new_high;
        self.extra = extra;
        self.inf = format!("BANDWIDTH={},RESOLUTION={}x{},CODECS=\"{}\",FRAME-RATE={:.3}", v.bandwidth.max(1), v.width, v.height, v.codecs, v.fps);
        self.quality = v.name.clone();
        self.variants = vs.iter().filter(|v| v.height > 0).map(|v| (v.name.clone(), v.height)).collect();
        self.url = Some(v.uri.clone());
        // A new usher session numbers its own segments.
        self.cursor.drop_cursor();
        Ok(())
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

    /// Backup stall re-resolve: 6s outside a break (a stitched preroll
    /// session can flip clean). Inside a break, PRE-BREAK sessions are
    /// kept (fresh mid-break tokens are stitched), but break-born sessions
    /// re-resolve at this longer stall so they don't lock in forever.
    const BACKUP_STALL: Duration = Duration::from_secs(6);
    const BACKUP_BREAK_STALL: Duration = Duration::from_secs(45);

    /// The segments not handed out before (oldest first). The URL is only asked again on an error or
    /// a stall: a periodic re-resolve would draw a fresh preroll each time.
    pub fn fetch_new(&mut self, tw: &Twitch, login: &str) -> anyhow::Result<Vec<Segment>> {
        self.fetch_new_breaking(tw, login, false)
    }

    pub fn fetch_new_breaking(&mut self, tw: &Twitch, login: &str, breaking: bool) -> anyhow::Result<Vec<Segment>> {
        // Pre-break sessions (resolved before this break) are kept for the
        // whole break; break-born sessions get the long stall so a stitched
        // draw cannot lock in forever.
        let stall = if self.high {
            STALL
        } else if breaking && self.resolved_before_break {
            Duration::from_secs(3600)
        } else if breaking {
            Self::BACKUP_BREAK_STALL
        } else {
            Self::BACKUP_STALL
        };
        if self.last_new.is_some_and(|t| t.elapsed() > stall) {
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
        // Backups use the short-budget agent so a slow resolve can never
        // gate main publication; main keeps the patient agent.
        let get = if self.high { tw.get(&url) } else { tw.get_fast(&url) };
        let text = match self.stuck_text.clone().map(Ok).unwrap_or_else(|| get) {
            Ok(t) => t,
            Err(e) => {
                // A short-budget timeout (the backup agent is 0.9 s/1.5 s)
                // is not an expired URL: keeping the warm session and
                // retrying it next refresh preserves the only pre-break
                // token. Re-resolving here would draw a fresh stitched one.
                self.fetch_failures = self.fetch_failures.saturating_add(1);
                self.last_fetch_err = Some(format!("{e:#}"));
                if self.fetch_failures >= 3 {
                    self.url = None; // repeated failure: expired or moved edge
                }
                return Err(e);
            }
        };
        self.fetch_failures = 0;
        self.last_fetch_err = None;
        if stuck && self.stuck_text.is_none() {
            self.stuck_text = Some(text.clone());
        }
        let p = hls::parse_media(&text, &url, &tw.cfg.ad_class);
        let new = self.cursor.select(p.segments);
        self.last_batch_ads = new.iter().filter(|s| s.is_ad(&tw.cfg.live_title)).count();
        self.last_batch_clean = new.len() - self.last_batch_ads;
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

/// Main + backup upstreams of one channel feeding one timeline.
pub struct LiveSession {
    pub login: String,
    pub main: Upstream,
    pub backups: Vec<Upstream>,
    pub timeline: Timeline,
    /// Index of the backup in use (the next one is tried when it carries ads too).
    backup_at: usize,
    /// Number of backup ways already tried in the current break due to ads.
    backup_ad_rotations: usize,
    /// Full cycles through every backup way during ad breaks (each new way
    /// resolves a fresh token; see rotate_backup).
    pub backup_cycles: usize,
    /// Consecutive purely-ad backup batches from the current way; the way
    /// gets this many chances to flip clean before rotation (a mixed batch
    /// with any clean segment never counts).
    backup_ad_streak: usize,
    /// Consecutive breaking refreshes with main ads and no appended clean backup.
    starved_refreshes: usize,
    /// Last backup batch's clean segments, kept one refresh so a break that
    /// starts between polls can splice immediately instead of starving.
    warm_backup: Vec<Segment>,
    /// Ways whose pre-break sessions carry over a same-login restart
    /// (1440p break down-switch): (way, resolved URL, cursor) snapshots.
    pub pooled_backups: Vec<(Way, Option<String>, Cursor)>,
    /// Previous refresh's breaking state (pre-break marking edge detect).
    pub(crate) was_breaking: bool,
    pub last_error: Option<String>,
    /// Test hook: main segments between these instants count as a stitched break.
    pub fake_break: Option<(Instant, Instant)>,
    /// When this session was created (the entry hold's clock).
    born: Instant,
}

impl LiveSession {
    pub fn new(tw: &Twitch, login: &str, max_height: u32) -> LiveSession {
        let mut main = Upstream::new(Way { player_type: tw.cfg.main_player_type.clone(), platform: tw.cfg.platform.clone() }, max_height);
        main.high = true;
        let backups = tw.cfg.backup.iter().map(|w| Upstream::new(w.clone(), max_height)).collect();
        LiveSession { login: login.to_lowercase(), main, backups, timeline: Timeline::new(8), backup_at: 0, backup_ad_rotations: 0, backup_cycles: 0, backup_ad_streak: 0, starved_refreshes: 0, warm_backup: Vec::new(), pooled_backups: Vec::new(), was_breaking: false, last_error: None, fake_break: None, born: Instant::now() }
    }

    /// Indices fetched every refresh: the top three ways by config order
    /// (the warm pool) PLUS the active way, which may have rotated past
    /// them. Polling only the top three left a rotated-to way unfetched:
    /// its URL was never refreshed, so the active session could only
    /// starve until rotation came back around.
    fn poll_indices(&self) -> Vec<usize> {
        let n = self.backups.len();
        let mut v: Vec<usize> = (0..n.min(3)).collect();
        if n > 0 {
            let active = self.backup_at % n;
            if !v.contains(&active) {
                v.push(active);
            }
        }
        v.sort_unstable();
        v
    }

    /// The clean supply of ONE way for this push: the active way's batch
    /// first (freshest edge), then the other polled ways in config order,
    /// then last refresh's warm batch. One way at a time on purpose: ways
    /// carry different resolutions/maps, and interleaving them would switch
    /// the decoder's picture several times inside one push.
    fn warm_supply(
        active: &[Segment],
        pooled: &[(usize, Vec<Segment>)],
        prev: &[Segment],
        live_title: &str,
    ) -> Vec<Segment> {
        let clean = |b: &[Segment]| -> Vec<Segment> { b.iter().filter(|s| !s.is_ad(live_title) && !s.uri.is_empty()).cloned().collect() };
        let a = clean(active);
        if !a.is_empty() {
            return a;
        }
        let mut ways: Vec<&(usize, Vec<Segment>)> = pooled.iter().collect();
        ways.sort_by_key(|(i, _)| *i);
        for (_, b) in ways {
            let c = clean(b);
            if !c.is_empty() {
                return c;
            }
        }
        clean(prev)
    }

    fn rotate_backup(&mut self) {
        if self.backups.is_empty() {
            return;
        }
        self.backup_at = (self.backup_at + 1) % self.backups.len();
        // Keep the target way's session: a session resolved BEFORE the
        // break may still be clean, while a fresh token resolved DURING a
        // break is provably stitched (2026-12-08 sweep: all 19 ways).
        // URL/cursor are only dropped by that way's own stall/error path.
        // Reset the stall timer so a dormant way polls from its edge.
        self.backups[self.backup_at].last_new = None;
        self.backups[self.backup_at].cursor.drop_cursor();
    }

    /// Purely-ad batches needed on one way before rotating away from it.
    const BACKUP_AD_GRACE: usize = 3;

    /// How long a session born into a break (nothing published yet) holds
    /// the ads fallback off: the player stays in Loading (the traced
    /// channel name) until the pod ends and clean content arrives, instead
    /// of playing the pod from frame one. Fresh tokens resolved during a
    /// break are stitched on every way, so no clean supply can exist
    /// meanwhile; the bound (a maximal pod) still falls back to playing
    /// rather than hanging on a perpetual pod.
    const ENTRY_HOLD: Duration = Duration::from_secs(180);

    fn entry_hold_active(&self) -> bool {
        self.timeline.segments().is_empty() && self.born.elapsed() < Self::ENTRY_HOLD
    }

    /// A break just ended. Backup sessions resolved DURING it were stamped
    /// stitched at issuance (every way, measured 2026-12-08): clean now the
    /// pod is over, but the next pod would stitch them again while they
    /// keep returning new segments (the stall re-resolve never fires).
    /// Drop those URLs so the next fetch re-resolves them in clean time;
    /// pre-break sessions keep theirs. Flags reset for the clean period.
    fn on_break_end(&mut self) {
        for b in &mut self.backups {
            if b.url.is_some() && !b.resolved_before_break {
                b.url = None;
                b.last_new = None;
                b.fetch_failures = 0;
            }
            b.resolved_before_break = false;
        }
    }

    fn on_backup_result(&mut self, breaking: bool, had_ad: bool, had_clean: bool) {
        if !breaking {
            self.backup_ad_rotations = 0;
            self.backup_ad_streak = 0;
            return;
        }
        if had_clean {
            // Any clean segment: this way is (becoming) usable — stay,
            // even if the same batch also carried an ad segment.
            self.backup_ad_rotations = 0;
            self.backup_ad_streak = 0;
            return;
        }
        if had_ad {
            // Purely-ad batch: rotate NOW. With top-3 warm pooling the
            // next way already has a live pre-break session; grace only
            // burns break seconds on a provably stitched session.
            self.backup_ad_streak = 0;
            if self.backup_ad_rotations < self.backups.len().saturating_sub(1) {
                self.backup_ad_rotations += 1;
            } else {
                self.backup_ad_rotations = 0;
                self.backup_cycles += 1;
            }
            self.rotate_backup();
        }
    }

    /// One refresh of every upstream in use; then the timeline is current.
    pub fn refresh(&mut self, tw: &Twitch) -> anyhow::Result<()> {
        // Main and backup are fetched in parallel (a new session resolves two tokens: zapping time).
        let login = self.login.clone();
        let bi = if self.backups.is_empty() { None } else { Some(self.backup_at % self.backups.len()) };
        // Breaking is decided from main's batch, but the backup fetch must
        // not stall-re-resolve inside a break: peek at main first (cheap
        // when its URL is warm), then fetch both with the right policy.
        let breaking_peek = self.timeline.in_break();
        // Which sessions were already resolved BEFORE this fetch: a session
        // born during this very refresh (or restored from a pool) is judged
        // by this, so a break-born way cannot be promoted to pre-break on
        // the next refresh (K2 F4 kept happening through the late edge).
        let pre_warm: Vec<bool> = self.backups.iter().map(|b| b.url.is_some()).collect();
        // Warm pool: poll the ACTIVE way plus the top three by config order
        // in parallel, so at break start several pre-break sessions exist.
        // All fetches are media-playlist GETs on warm URLs (no resolves
        // mid-break except stall/error paths).
        let poll = self.poll_indices();
        let login2 = login.clone();
        let (main_r, backup_results) = {
            let main = &mut self.main;
            let backups = &mut self.backups;
            std::thread::scope(|sc| {
                let mut handles = Vec::with_capacity(poll.len());
                for (idx, b) in backups.iter_mut().enumerate() {
                    if !poll.contains(&idx) {
                        continue;
                    }
                    let login_ref = &login2;
                    handles.push((idx, sc.spawn(move || b.fetch_new_breaking(tw, login_ref, breaking_peek))));
                }
                let m = main.fetch_new(tw, &login2);
                let results: Vec<(usize, anyhow::Result<Vec<Segment>>)> = handles.into_iter()
                    .map(|(idx, h)| (idx, h.join().unwrap_or_else(|_| Err(anyhow::anyhow!("backup thread panicked")))))
                    .collect();
                (m, results)
            })
        };
        // Split the active way's result from every other polled way: the
        // runners-up are the supply of last resort, and a `find` would drop
        // the ones ordered before the active way.
        let mut backup_r = None;
        let mut pooled_rest: Vec<(usize, anyhow::Result<Vec<Segment>>)> = Vec::new();
        for (idx, r) in backup_results {
            if Some(idx) == bi {
                backup_r = Some(r);
            } else {
                pooled_rest.push((idx, r));
            }
        }
        let (mut main_new, main_err) = match main_r {
            Ok(m) => (m, None),
            Err(e) => {
                let msg = format!("{e:#}");
                let off = msg.contains("Can not find channel") || msg.contains("offline or no token");
                if !self.timeline.in_break() || off {
                    return Err(e);
                }
                (Vec::new(), Some(e))
            }
        };
        let live_title = tw.cfg.live_title.clone();
        if let Some((from, to)) = self.fake_break {
            let now = Instant::now();
            if now >= from && now < to {
                for s in &mut main_new {
                    s.title = "FAKE-AD".into(); // test hook: a simulated mid-roll
                }
            }
        }
        let breaking = breaking_peek || self.main_breaking(&main_new, &live_title);
        // Pre-break marking at the first observable breaking refresh: a way
        // that existed BEFORE this fetch (a surviving session, or one
        // restored from the pre-break pool) keeps the whole-break policy.
        // A way resolved during this refresh is break-born, and `was_breaking`
        // keeps it so on later refreshes (K2 F4: promotion through a late
        // false->true edge kept mid-break stitched sessions all break).
        if breaking && !self.was_breaking {
            for (i, b) in self.backups.iter_mut().enumerate() {
                if pre_warm.get(i).copied().unwrap_or(false) {
                    b.resolved_before_break = true;
                }
            }
        } else if !breaking {
            if self.was_breaking {
                self.on_break_end();
            } else {
                for b in &mut self.backups {
                    b.resolved_before_break = false;
                }
            }
        }
        self.was_breaking = breaking;
        // Take the warm batch BEFORE this refresh's fetch overwrites it:
        // the spend below needs last refresh's segments, not this one's.
        let warm_prev = std::mem::take(&mut self.warm_backup);
        // Warm-pool results (top ways): keep runners-up warm; splice pool
        // for a break-start spend. Each way stays its own batch so the
        // supply picked below never interleaves two qualities. Active way
        // result handled below.
        let mut pool_batches: Vec<(usize, Vec<Segment>)> = Vec::new();
        for (idx, r) in &pooled_rest {
            match r {
                Ok(b) => pool_batches.push((*idx, b.clone())),
                Err(e) => {
                    self.last_error = Some(format!("backup pooled: {e}"));
                }
            }
        }
        let mut active_clean: Vec<Segment> = Vec::new();
        let mut backup_new = Vec::new();
        if let (Some(i), Some(r)) = (bi, backup_r) {
            // The backup is polled every refresh so it is warm (its edge known) when a break starts.
            match r {
                Ok(b) => {
                    let had_ad = b.iter().any(|s| s.is_ad(&live_title));
                    let had_clean = b.iter().any(|s| !s.is_ad(&live_title));
                    self.on_backup_result(breaking, had_ad, had_clean);
                    active_clean = b.iter().filter(|s| !s.is_ad(&live_title)).cloned().collect();
                    backup_new = b;
                }
                Err(e) => {
                    self.last_error = Some(format!("backup {}: {e}", self.backups[i].way.player_type));
                    self.rotate_backup();
                }
            }
        }
        // Next refresh's warm supply: every clean segment seen now, active
        // way first (freshest). An all-ad active batch no longer wipes a
        // runner-up's clean batch (the old overwrite lost it until the
        // timeline starved).
        let supply_now = Self::warm_supply(&active_clean, &pool_batches, &[], &live_title);
        if !supply_now.is_empty() {
            self.warm_backup = supply_now;
        }
        // A refresh whose batches brought nothing clean still has this
        // refresh's runner-up supply and last refresh's warm batch: splice
        // with that instead of publishing nothing.
        if breaking && !backup_new.iter().any(|s| !s.is_ad(&live_title)) {
            let supply = Self::warm_supply(&active_clean, &pool_batches, &warm_prev, &live_title);
            if !supply.is_empty() {
                backup_new = supply;
            }
        }
        // Break ended: next break re-warms from the top of the order.
        if !breaking {
            self.backup_at = 0;
        }
        // Starved counting is post-dedup: only segments the timeline
        // actually appended reset the counter (a clean-but-fully-deduped
        // batch appends nothing and must not clear the fallback).
        // Arm the fallback from the CURRENT counter before pushing so a
        // session born into a break (starved seeded >= 3 by the caller)
        // publishes ads on its first refresh, not its fourth. Threshold 1:
        // once a breaking refresh appended no clean segment, a freeze
        // buys nothing — the retained pod head plays immediately instead
        // of ~6 s of still picture. (The counter still tracks depth.)
        // Exception: that same born-into-a-break session has published
        // nothing yet, so there is no picture to freeze — the entry hold
        // (ENTRY_HOLD) keeps the fallback off and the player in Loading
        // until the pod passes, instead of ads from frame one.
        let main_ads = main_new.iter().any(|s| s.is_ad(&live_title));
        if breaking && self.starved_refreshes == 0 && self.timeline.segments().is_empty() {
            self.starved_refreshes = 3;
        }
        let entry_hold = self.entry_hold_active();
        // Arm from the PROSPECTIVE count: a breaking refresh whose batch
        // carries no clean segment arms fallback for THIS push (the counter
        // only increments after push, so reading it stale costs a refresh).
        // Post-dedup outcome decides inside push() (clean-but-deduped falls
        // through to ads in the same push), so arming here is prospective
        // only — push() gates on appended == 0.
        let batch_clean = backup_new.iter().any(|s| !s.is_ad(&live_title));
        self.timeline.ads_fallback = !entry_hold && (self.starved_refreshes >= 1 || (breaking && main_ads && !batch_clean));
        let appended_clean = if let Some(e) = main_err {
            if backup_new.iter().any(|s| !s.is_ad(&live_title)) {
                self.last_error = Some(format!("main: {e:#}"));
                self.timeline.push(&[], &backup_new, &live_title)
            } else {
                return Err(e);
            }
        } else {
            self.timeline.push(&main_new, &backup_new, &live_title)
        };
        self.starved_refreshes = Self::starved_update(
            self.starved_refreshes,
            breaking,
            main_ads,
            appended_clean > 0,
        );
        // No appended clean segment this breaking refresh: play main's ads
        // (pod head retained) rather than freeze. The pre-push assignment
        // above arms it for THIS push; this one keeps it armed next push.
        // (Still held on a fresh entry: nothing published, nothing to freeze.)
        self.timeline.ads_fallback = !entry_hold && self.starved_refreshes >= 1;
        Ok(())
    }

    /// Consecutive starved refreshes: climbs only while breaking with main
    /// ads and no clean backup, holds across empty main refreshes, resets on
    /// a clean segment or when the break ends.
    fn starved_update(count: usize, breaking: bool, main_has_ads: bool, backup_clean: bool) -> usize {
        if breaking && main_has_ads && !backup_clean {
            count + 1
        } else if !breaking || backup_clean {
            0
        } else {
            count
        }
    }

    fn main_breaking(&self, main_new: &[Segment], live_title: &str) -> bool {
        main_new.iter().any(|s| s.is_ad(live_title)) || (main_new.is_empty() && self.timeline.in_break())
    }

    /// Snapshot the backup pool for a same-login restart (1440p down-switch):
    /// clean resolved URLs + cursors survive; ways already returning ads are
    /// dropped so they re-resolve fresh instead of locking in stitched.
    pub fn take_backup_pool(&mut self) -> Vec<(Way, Option<String>, Cursor)> {
        self.backups
            .iter()
            .map(|b| {
                let keep = b.last_batch_ads == 0;
                (
                    b.way.clone(),
                    if keep { b.url.clone() } else { None },
                    if keep { b.cursor.clone() } else { Cursor::default() },
                )
            })
            .collect()
    }

    /// Restore pooled backup sessions (same login only; caller checks).
    pub fn restore_backup_pool(&mut self, pool: Vec<(Way, Option<String>, Cursor)>) {
        for (way, url, cursor) in pool {
            if let Some(b) = self.backups.iter_mut().find(|b| b.way == way) {
                // The pool is the pre-break snapshot (it is never replaced
                // by a restarted session's mid-break resolves): a restored
                // way keeps the whole-break policy instead of being
                // re-resolved at the 45 s break-born stall.
                b.resolved_before_break = url.is_some();
                b.url = url;
                b.cursor = cursor;
                b.last_new = None;
                b.fetch_failures = 0;
            }
        }
        self.pooled_backups.clear();
    }

    /// Per-way state for /status: (way, polled, warm URL, pre-break,
    /// last batch ads, last batch clean, last fetch error).
    pub fn backup_report(&self) -> Vec<(String, bool, bool, bool, usize, usize, Option<String>)> {
        let poll = self.poll_indices();
        self.backups
            .iter()
            .enumerate()
            .filter(|(i, _)| poll.contains(i))
            .map(|(i, b)| {
                (
                    format!("{}/{}", b.way.player_type, b.way.platform),
                    poll.contains(&i),
                    b.url.is_some(),
                    b.resolved_before_break,
                    b.last_batch_ads,
                    b.last_batch_clean,
                    b.last_fetch_err.clone(),
                )
            })
            .collect()
    }

    /// Clean segments held for the next break-start splice.
    pub fn warm_supply_len(&self) -> usize {
        self.warm_backup.len()
    }

    /// Consecutive starved refreshes (post-dedup); exposed for /status.
    pub fn starved_refreshes(&self) -> usize {
        self.starved_refreshes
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
    fn backup_rotation_cycles_with_fresh_ways_after_ads_on_all() {
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let mut s = super::LiveSession::new(&tw, "ch", 1080);
        let n = s.backups.len();
        assert_eq!(n, tw.cfg.backup.len());
        assert_eq!(s.backup_at, 0);
        // Every rotated-to way must resolve fresh (no warm stitched session reuse).
        s.backups[1].url = Some("warm".into());

        // Immediate rotation on a purely-ad batch (top-3 pooling means the
        // next way is already warm; grace only burned break seconds).
        for expected in 1..n {
            s.on_backup_result(true, true, false);
            assert_eq!(s.backup_at, expected);
        }
        // Session kept: pre-break tokens survive rotation (fresh mid-break
        // tokens are provably stitched); only stall timer/cursor reset.
        assert_eq!(s.backups[1].url.as_deref(), Some("warm"));
        // All ways carried ads: cycle again from the first way instead of
        // parking on the last session for the rest of the break.
        s.on_backup_result(true, true, false);
        assert_eq!(s.backup_at, 0);
        assert_eq!(s.backup_cycles, 1);
        assert_eq!(s.backup_ad_rotations, 0);
        s.on_backup_result(true, true, false);
        assert_eq!(s.backup_at, 1);
        assert_eq!(s.backup_ad_rotations, 1);
        // A mixed batch (ad + clean) never rotates and resets the streak.
        s.on_backup_result(true, true, true);
        assert_eq!(s.backup_at, 1);
        assert_eq!(s.backup_ad_streak, 0);
        assert_eq!(s.backup_ad_rotations, 0);

        // Once the break ends, rotation budget resets.
        s.on_backup_result(false, false, true);
        assert_eq!(s.backup_ad_rotations, 0);
    }

    #[test]
    fn active_way_is_polled_even_after_rotating_past_the_top_three() {
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let mut s = super::LiveSession::new(&tw, "ch", 1080);
        assert_eq!(s.poll_indices(), vec![0, 1, 2]);
        s.backup_at = 5;
        // The rotated-to way must still be fetched: it used to be skipped
        // by a top-3-only poll, so the active session was never refreshed.
        assert_eq!(s.poll_indices(), vec![0, 1, 2, 5]);
        s.backup_at = 1;
        assert_eq!(s.poll_indices(), vec![0, 1, 2]);
    }

    #[test]
    fn restored_pool_keeps_the_whole_break_policy() {
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let mut s = super::LiveSession::new(&tw, "ch", 1080);
        let mut pool = s.take_backup_pool();
        pool[0].1 = Some("warm-pre-break".into());
        s.restore_backup_pool(pool);
        assert_eq!(s.backups[0].url.as_deref(), Some("warm-pre-break"));
        // A restored pre-break session must not be re-resolved at the
        // break-born 45 s stall; an unresolved way stays break-born.
        assert!(s.backups[0].resolved_before_break);
        assert!(!s.backups[1].resolved_before_break);
    }

    #[test]
    fn warm_supply_keeps_a_runner_up_batch_when_the_active_way_is_ads() {
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let live = &tw.cfg.live_title;
        let seg = |seq: u64, sec: u64, title: &str| crate::hls::Segment {
            seq,
            duration: 2.0,
            title: title.into(),
            uri: format!("https://c/{seq}.mp4"),
            map: None,
            program_date_time: Some(format!("#EXT-X-PROGRAM-DATE-TIME:2026-12-08T00:14:{sec:02}.000Z")),
            discontinuity: false,
        };
        let active_ads = vec![seg(10, 6, "Amazon|1"), seg(11, 8, "Amazon|1")];
        let runner0 = (0usize, vec![seg(50, 6, live), seg(51, 8, live)]);
        let runner2 = (2usize, vec![seg(70, 6, live)]);
        let prev = vec![seg(40, 4, live), seg(50, 6, live)];
        // The active way has only ads: the first runner-up's clean pair is
        // the supply, not an interleaving of both runners-up.
        let out = super::LiveSession::warm_supply(&active_ads, &[runner2.clone(), runner0.clone()], &prev, live);
        assert_eq!(out.iter().map(|s| s.seq).collect::<Vec<_>>(), vec![50, 51]);
        // The active way's own clean segments win (freshest edge), and one
        // way stays one way even when an older warm batch has more.
        let active_clean = vec![seg(60, 10, live)];
        let out = super::LiveSession::warm_supply(&active_clean, &[runner0], &prev, live);
        assert_eq!(out.iter().map(|s| s.seq).collect::<Vec<_>>(), vec![60]);
        // Nothing clean this refresh: the warm batch is the fallback.
        let out = super::LiveSession::warm_supply(&[], &[], &prev, live);
        assert_eq!(out.iter().map(|s| s.seq).collect::<Vec<_>>(), vec![40, 50]);
    }

    #[test]
    fn backup_report_exposes_the_supply_state() {
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let mut s = super::LiveSession::new(&tw, "ch", 1080);
        s.backups[0].url = Some("warm".into());
        s.backups[0].resolved_before_break = true;
        s.backups[0].last_batch_clean = 2;
        s.backups[0].last_batch_ads = 0;
        s.backups[1].last_batch_ads = 3;
        let r = s.backup_report();
        assert_eq!(r.len(), 3);
        assert_eq!(r[0].0, format!("{}/{}", s.backups[0].way.player_type, s.backups[0].way.platform));
        assert!(r[0].1 && r[0].2 && r[0].3);
        assert_eq!((r[0].4, r[0].5), (0, 2));
        assert_eq!((r[1].4, r[1].5), (3, 0));
        assert!(r[1].6.is_none());
    }

    #[test]
    fn starved_refreshes_climb_hold_and_reset() {
        let starved_update = super::LiveSession::starved_update;
        assert_eq!(starved_update(0, true, true, false), 1);
        assert_eq!(starved_update(2, true, true, false), 3);
        // Empty main refresh mid-break: count holds.
        assert_eq!(starved_update(3, true, false, false), 3);
        // Clean backup or break end resets.
        assert_eq!(starved_update(3, true, true, true), 0);
        assert_eq!(starved_update(3, false, false, false), 0);
    }

    #[test]
    fn entry_hold_only_while_nothing_published_and_fresh() {
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let mut s = super::LiveSession::new(&tw, "ch", 1080);
        // Fresh session, nothing published: the hold is on.
        assert!(s.entry_hold_active());
        // Past the hold bound it expires even with nothing published (a
        // perpetual pod falls back to playing instead of hanging).
        s.born = std::time::Instant::now() - super::LiveSession::ENTRY_HOLD - std::time::Duration::from_secs(1);
        assert!(!s.entry_hold_active());
        // Once anything has been published the hold never applies again,
        // however fresh the session is (mid-stream breaks keep the old
        // freeze-vs-ads behaviour).
        s.born = std::time::Instant::now();
        let live = tw.cfg.live_title.clone();
        s.timeline.push(
            &[crate::hls::Segment { seq: 1, duration: 2.0, title: live.clone(), uri: "https://c/1.mp4".into(), map: None, program_date_time: None, discontinuity: false }],
            &[],
            &live,
        );
        assert!(!s.timeline.segments().is_empty());
        assert!(!s.entry_hold_active());
    }

    #[test]
    fn break_end_drops_only_break_born_backups() {
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let mut s = super::LiveSession::new(&tw, "ch", 1080);
        // Way 0: resolved before the break (keeps its session).
        s.backups[0].url = Some("pre-break".into());
        s.backups[0].resolved_before_break = true;
        // Way 1: resolved during the break (stitched at issuance: dropped).
        s.backups[1].url = Some("break-born".into());
        s.backups[1].last_new = Some(std::time::Instant::now());
        s.backups[1].fetch_failures = 2;
        // Way 2: never resolved (untouched).
        s.on_break_end();
        assert_eq!(s.backups[0].url.as_deref(), Some("pre-break"));
        assert_eq!(s.backups[1].url, None);
        assert!(s.backups[1].last_new.is_none());
        assert_eq!(s.backups[1].fetch_failures, 0);
        assert_eq!(s.backups[2].url, None);
        // Flags reset for the clean period either way.
        assert!(s.backups.iter().all(|b| !b.resolved_before_break));
    }
}
