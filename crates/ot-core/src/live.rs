//! Upstream pollers and the session that keeps a [`Timeline`] fed.

use crate::config::Way;
use crate::hls::{self, Segment};
use crate::timeline::Timeline;
use crate::twitch::Twitch;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
mod fresh;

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
    cue_remaining: f64,
    /// Follows the signed playlist through a pooled decoder restart. The
    /// source name "chunked" alone cannot distinguish a preview from HD.
    rendition_height: u32,
}

impl Cursor {
    pub fn drop_cursor(&mut self) {
        if self.next_seq.is_some() {
            self.rejoin = true;
            self.resets += 1;
        }
        self.next_seq = None;
        self.cue_remaining = 0.0;
    }

    pub fn select(&mut self, mut segments: Vec<Segment>) -> Vec<Segment> {
        if let (Some(next), Some(last)) = (self.next_seq, segments.last()) {
            if last.seq.saturating_add(1) < next {
                self.drop_cursor();
            }
        }
        match self.next_seq {
            None => {
                let n = segments.len();
                segments.drain(..n.saturating_sub(JOIN_SEGMENTS));
            }
            Some(next) => segments.retain(|s| s.seq >= next),
        }
        segments.retain(|s| !s.uri.is_empty());
        if let Some(last) = segments.last() {
            self.next_seq = Some(last.seq.saturating_add(1));
            if std::mem::take(&mut self.rejoin) {
                segments[0].discontinuity = true;
            }
        }
        segments
    }

    fn select_playlist(&mut self, text: &str, url: &str, ad_class: &str) -> (Vec<Segment>, bool) {
        let (mut playlist, edge) = hls::parse_rolling_media(text, url, ad_class, self.next_seq, &mut self.cue_remaining);
        if self.next_seq.zip(edge).is_some_and(|(next, last)| last.saturating_add(1) < next) {
            self.drop_cursor();
            playlist = hls::parse_rolling_media(text, url, ad_class, None, &mut self.cue_remaining).0;
        }
        (self.select(playlist.segments), playlist.ended)
    }
}

#[derive(Clone)]
pub struct Upstream {
    pub way: Way,
    pub max_height: u32,
    url: Option<String>,
    pub quality: String,
    /// The main master's qualities (Twitch's name, height), best first: the player's quality menu.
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
    /// The picked variant uses HEVC (usually Twitch's signed-in 1440p).
    pub playing_high: bool,
    /// A re-resolve needs a new decoder. Keep the old envelope until the app restarts.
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
        self.resolve_for_decoder(tw, login, false)
    }

    fn resolve_for_decoder(&mut self, tw: &Twitch, login: &str, decoder_active: bool) -> anyhow::Result<()> {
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
                // The guest list is already sorted. Most resolves, including
                // every backup, can reuse it without copying the signed URLs.
                if extra.is_empty() { (vs, 0) } else { (hls::merged(&vs, &extra), extra.len()) }
            })
        })?;
        self.apply_master(&vs, extra, decoder_active)
    }

    fn apply_master(&mut self, vs: &[hls::Variant], extra: usize, decoder_active: bool) -> anyhow::Result<()> {
        let hevc = |v: &hls::Variant| v.codecs.split(',').any(|codec| {
            let name = codec.trim().split('.').next().unwrap_or_default();
            name.eq_ignore_ascii_case("hev1") || name.eq_ignore_ascii_case("hvc1")
        });
        let mut v = hls::pick(vs, self.max_height).ok_or_else(|| anyhow::anyhow!("master without variants"))?;
        // The URL is already gone when an edge expires. Only a published playlist binds
        // the decoder, so a failed first media GET can still retry with a different codec.
        if decoder_active && hevc(v) != self.playing_high {
            let same = vs.iter().find(|x| x.height <= self.max_height && hevc(x) == self.playing_high);
            // Stay in-family where possible, except when a better HEVC rendition returns
            // under the selected ceiling (e.g. Auto (max) can recover 1440p).
            if let Some(prev) = same.filter(|prev| self.playing_high || (prev.height, prev.fps) >= (v.height, v.fps)) {
                v = prev;
            } else {
                self.codec_flipped = true;
                return Ok(());
            }
        }
        self.playing_high = hevc(v);
        self.extra = extra;
        self.cursor.rendition_height = v.height;
        self.quality = v.name.clone();
        // Only main supplies the decoder envelope and quality menu. A warm
        // backup needs its selected rendition, not a copy of every label.
        if self.high {
            self.inf = format!("BANDWIDTH={},RESOLUTION={}x{},CODECS=\"{}\",FRAME-RATE={:.3}", v.bandwidth.max(1), v.width, v.height, v.codecs, v.fps);
            self.variants = vs.iter().filter(|v| v.height > 0).map(|v| (v.name.clone(), v.height)).collect();
        }
        self.url = Some(v.uri.clone());
        // A new usher session numbers its own segments.
        self.cursor.drop_cursor();
        Ok(())
    }

    /// The guest's master (or the account's for a subscribers-only stream): its variants.
    /// Backup upstreams (`high == false`) resolve on the short-budget agents (token and
    /// master alike): an optional backup resolve must never gate main publication
    /// behind the patient agent's 8 s/10 s budgets. Main keeps the patient agents.
    fn resolve_guest(&self, tw: &Twitch, login: &str) -> anyhow::Result<Vec<hls::Variant>> {
        let fast = !self.high;
        let guest_token = |tw: &Twitch| {
            if fast {
                tw.live_token_fast(login, &self.way.player_type, &self.way.platform)
            } else {
                tw.live_token(login, &self.way.player_type, &self.way.platform)
            }
        };
        let account_token = |tw: &Twitch| {
            if fast {
                tw.live_token_as_fast(login, &self.way.player_type, &self.way.platform, false)
            } else {
                tw.live_token_as(login, &self.way.player_type, &self.way.platform, false)
            }
        };
        let fetch = |tw: &Twitch, url: &str| if fast { tw.get_fast(url) } else { tw.get(url) };
        let t = guest_token(tw)?;
        let master_url = tw.live_master_url(login, &t);
        let (master_url, master) = match fetch(tw, &master_url) {
            Ok(m) => (master_url, m),
            // Subscribers only (usher 403 unauthorized_entitlements): the guest's token cannot have it, the
            // account's may (bolli session.ts: asked again signed in, as the past broadcasts are).
            Err(e) if tw.auth.is_some() && crate::gate::classify_error(&e, false) == crate::gate::Failure::SubOnly => {
                let t = account_token(tw)?;
                let url = tw.live_master_url(login, &t);
                let m = fetch(tw, &url)?;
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
        self.fetch_for_decoder(tw, login, breaking, false)
    }

    fn fetch_for_decoder(&mut self, tw: &Twitch, login: &str, breaking: bool, decoder_active: bool) -> anyhow::Result<Vec<Segment>> {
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
            self.resolve_for_decoder(tw, login, decoder_active)?;
            if self.codec_flipped {
                return Ok(Vec::new());
            }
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
        let get = || if self.high { tw.get(&url) } else { tw.get_fast(&url) };
        let text = match self.stuck_text.clone().map(Ok).unwrap_or_else(get) {
            Ok(t) => t,
            Err(e) => {
                // A short-budget timeout (the backup agent is 0.9 s/1.5 s)
                // is not an expired URL: keeping the warm session and
                // retrying it next refresh preserves the only pre-break
                // token. Re-resolving here would draw a fresh stitched one.
                self.fetch_failures = self.fetch_failures.saturating_add(1);
                self.last_fetch_err = Some(format!("{e:#}"));
                let status = crate::http::status(&e);
                if matches!(status, Some(401 | 404)) || self.fetch_failures >= 3 {
                    // A rejected signed media URL needs a fresh playback token, regardless of OAuth.
                    self.url = None;
                    self.last_new = None;
                }
                if status == Some(404) {
                    // A CDN edge may expire while the broadcaster is live. Re-resolve and let
                    // the playback-token or master request supply any actual offline evidence.
                    return Err(anyhow::anyhow!("signed media playlist expired"));
                }
                return Err(e);
            }
        };
        self.fetch_failures = 0;
        self.last_fetch_err = None;
        if stuck && self.stuck_text.is_none() {
            self.stuck_text = Some(text.clone());
        }
        let (new, ended) = self.cursor.select_playlist(&text, &url, &tw.cfg.ad_class);
        self.last_batch_ads = new.iter().filter(|s| s.is_ad(&tw.cfg.live_title)).count();
        self.last_batch_clean = new.len() - self.last_batch_ads;
        if ended && new.is_empty() {
            // Stream ended normally (#EXT-X-ENDLIST): re-resolve on the next refresh instead of waiting STALL.
            self.url = None;
            self.last_new = None;
        } else if !new.is_empty() || self.last_new.is_none() {
            self.last_new = Some(Instant::now());
        }
        Ok(new)
    }
}

type Batch = anyhow::Result<Vec<Segment>>;

/// A backup resolve can span several live refreshes (token, master and media).
/// Keep one job per slot. Only the session thread may commit its new cursor.
struct PendingBackup {
    reply: mpsc::Receiver<(Upstream, Batch)>,
    discard: bool,
}

/// Two CDN nodes can alternate older and newer copies of a stopped playlist.
/// Remember the furthest timestamp, or a short history when dates are absent.
#[derive(Default)]
struct AdProgress {
    newest_ms: u64,
    undated: std::collections::VecDeque<u64>,
}

impl AdProgress {
    fn observe(&mut self, ad: &Segment) -> bool {
        let at = Timeline::program_time(ad);
        if at != 0 {
            if at <= self.newest_ms { return false; }
            self.newest_ms = at;
            return true;
        }
        // Sequence numbers can restart on re-resolution. Exclude the rotating
        // URL signature, but allow a new path with the same sequence number.
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut key = DefaultHasher::new();
        ad.seq.hash(&mut key);
        crate::http::strip_query(&ad.uri).hash(&mut key);
        let key = key.finish();
        if self.undated.contains(&key) { return false; }
        if self.undated.len() >= 16 { self.undated.pop_front(); }
        self.undated.push_back(key);
        true
    }
}

/// Main + backup upstreams of one channel feeding one timeline.
pub struct LiveSession {
    pub login: String,
    pub main: Upstream,
    pub backups: Vec<Upstream>,
    pub timeline: Timeline,
    /// Only the TV app can restart its decoder in response to a codec change.
    pub(crate) guard_codec: bool,
    /// Index of the backup in use (the next one is tried when it carries ads too).
    backup_at: usize,
    /// Number of backup ways already tried in the current break due to ads.
    backup_ad_rotations: usize,
    /// Full cycles through every backup way during ad breaks (each new way
    /// resolves a fresh token; see rotate_backup).
    pub backup_cycles: usize,
    /// Empty or entirely repeated batches on the active feed during a break.
    backup_idle_polls: usize,
    /// Alternate the two secondary slots between full and small renditions.
    warm_small_turn: bool,
    /// The poll that produced the metrics, before any rotation.
    last_poll: Vec<usize>,
    pending: Vec<Option<PendingBackup>>,
    /// Consecutive active-backup fetch errors (a single short-budget timeout keeps the way).
    backup_err_streak: usize,
    /// Consecutive breaking refreshes with main ads and no appended clean backup.
    starved_refreshes: usize,
    /// One independent check per break, outside the normal rotation.
    fresh: fresh::Trial,
    /// Last backup batch's clean segments, kept one refresh so a break that
    /// starts between polls can splice immediately instead of starving.
    warm_backup: Option<(usize, Vec<Segment>)>,
    /// The actual source of the last published backup batch, including a runner-up.
    pub(crate) small_backup: bool,
    last_backup: Option<usize>,
    backup_gap: Vec<bool>,
    /// Fresh stitched media is evidence the broadcast has not ended during a hold.
    pub(crate) last_ad_at: Option<Instant>,
    ad_progress: AdProgress,
    /// Ways whose pre-break sessions carry over a same-login restart
    /// (1440p break down-switch): (way, resolved URL, cursor) snapshots.
    pub pooled_backups: Vec<(Way, Option<String>, Cursor)>,
    /// Previous refresh's breaking state (pre-break marking edge detect).
    pub(crate) was_breaking: bool,
    pub last_error: Option<String>,
    /// Test hook: main segments between these instants count as a stitched break.
    pub fake_break: Option<(Instant, Instant)>,
}

impl LiveSession {
    pub fn new(tw: &Twitch, login: &str, max_height: u32) -> LiveSession {
        let mut main = Upstream::new(Way { player_type: tw.cfg.main_player_type.clone(), platform: tw.cfg.platform.clone() }, max_height);
        main.high = true;
        let backups = tw.cfg.backup.iter().map(|w| Upstream::new(w.clone(), max_height)).collect();
        LiveSession {
            login: login.to_lowercase(), main, backups, timeline: Timeline::new(8), guard_codec: false,
            backup_at: 0, backup_ad_rotations: 0, backup_cycles: 0, backup_idle_polls: 0, backup_err_streak: 0,
            warm_small_turn: false, last_poll: Vec::new(), pending: tw.cfg.backup.iter().map(|_| None).collect(),
            starved_refreshes: 0, warm_backup: None, small_backup: false, last_backup: None,
            fresh: fresh::Trial::default(),
            backup_gap: vec![false; tw.cfg.backup.len()], last_ad_at: None, ad_progress: AdProgress::default(),
            pooled_backups: Vec::new(), was_breaking: false, last_error: None, fake_break: None,
        }
    }

    /// A new session during a break often gets only ads. Warm the small
    /// feeds before the break without adding requests to normal playback.
    fn poll_indices(&self) -> Vec<usize> {
        let n = self.backups.len();
        if n == 0 { return Vec::new(); }
        let breaking = self.timeline.in_break();
        let mut v = vec![self.backup_at % n];
        if breaking || self.warm_small_turn {
            for kind in ["autoplay", "picture-by-picture"] {
                if let Some(i) = self.backups.iter().position(|b| b.way.player_type == kind) {
                    if !v.contains(&i) { v.push(i); }
                }
            }
        }
        for i in 0..n.min(3) {
            if !breaking && self.warm_small_turn && v.len() >= 3 { break; }
            if !v.contains(&i) { v.push(i); }
        }
        v.sort_unstable();
        v
    }

    /// Pick one rendition per refresh. Mixing maps from several ways forces
    /// decoder resets. Remember a warm batch only until the first break poll.
    fn select_supply(&mut self, active: Option<(usize, Vec<Segment>)>, pooled: Vec<(usize, Vec<Segment>)>,
                     live_title: &str, breaking: bool) -> Option<(usize, Vec<Segment>)> {
        let primary = active.as_ref().map(|(i, _)| *i);
        let mut best = None;
        let mut fresh: Option<(usize, Vec<Segment>)> = None;
        for (i, mut batch) in active.into_iter().chain(pooled) {
            if batch.is_empty() { continue; }
            // The rotation slot can be a small preview even after an HD feed
            // recovers. Prefer a full picture, then the highest selected height.
            // Keep the feed already on screen on ties to avoid decoder resets.
            // Outside breaks retain the usual active-first warming order.
            let rank = (
                breaking && !self.small_rendition(i),
                if breaking { self.backups[i].cursor.rendition_height } else { 0 },
                breaking && self.last_backup == Some(i),
                primary == Some(i),
                std::cmp::Reverse(i),
            );
            // Any skipped media on this rendition breaks continuity, including
            // a trailing ad or an unused runner-up batch in the previous poll.
            let gap = &mut self.backup_gap[i];
            if best.is_some_and(|prev| prev >= rank) {
                *gap = true;
                continue;
            }
            batch.retain_mut(|s| {
                if s.is_ad(live_title) || s.uri.is_empty() {
                    *gap = true;
                    return false;
                }
                s.discontinuity |= std::mem::take(gap);
                true
            });
            // A rejoining feed may be entirely behind the last published
            // picture. It must not hide a usable runner-up from the decoder.
            if batch.is_empty() { continue; }
            if breaking && !batch.iter().any(|s| self.timeline.advances_edge(s)) {
                *gap = true;
                continue;
            }
            if let Some((skipped, _)) = fresh.replace((i, batch)) {
                self.backup_gap[skipped] = true;
            }
            best = Some(rank);
        }
        if breaking {
            fresh.or(self.warm_backup.take())
        } else {
            self.warm_backup = fresh;
            None
        }
    }

    fn small_rendition(&self, index: usize) -> bool {
        let b = &self.backups[index];
        b.way.player_type == "picture-by-picture" || (1..=480).contains(&b.cursor.rendition_height)
    }

    /// Stay well within the one-second break cadence. All ways race in the
    /// same window so the fastest preview cannot routinely beat a clean HD
    /// feed, and a slow token lookup cannot consume a timeout per way.
    const BACKUP_WINDOW: Duration = Duration::from_millis(350);

    fn start_backups(&mut self, tw: &Twitch, breaking: bool) {
        let mut context = None;
        for &i in &self.last_poll {
            if self.pending[i].is_some() { continue; }
            let shared = Arc::clone(context.get_or_insert_with(|| Arc::new((tw.clone(), self.login.clone()))));
            let mut backup = self.backups[i].clone();
            let (tx, reply) = mpsc::sync_channel(1);
            let worker = std::thread::Builder::new().name("ot-backup".into()).spawn(move || {
                let result = backup.fetch_new_breaking(&shared.0, &shared.1, breaking);
                let _ = tx.send((backup, result));
            });
            // A failed spawn disconnects the receiver just like a failed worker.
            drop(worker);
            self.pending[i] = Some(PendingBackup { reply, discard: false });
        }
    }

    fn invalidate_backup(&mut self, i: usize) {
        // Keep the slot occupied until the old job finishes. Its result must
        // never overwrite a restored warm feed or a reset cursor.
        if let Some(pending) = &mut self.pending[i] { pending.discard = true; }
    }

    fn collect_backups(&mut self, deadline: Instant, keep_hd: Option<usize>) -> Vec<(usize, Batch)> {
        let mut results = Vec::with_capacity(self.last_poll.len());
        for (i, slot) in self.pending.iter_mut().enumerate() {
            let Some(job) = slot else { continue };
            let wait = if job.discard || !self.last_poll.contains(&i) {
                Duration::ZERO
            } else {
                // Let the *currently playing* HD feed tolerate a little jitter
                // before handing the decoder to a preview. Even this deadline
                // is absolute and leaves 400 ms in the one-second break cycle.
                let grace = if keep_hd == Some(i) { Duration::from_millis(250) } else { Duration::ZERO };
                (deadline + grace).saturating_duration_since(Instant::now())
            };
            // A zero wait still receives ready results from later slots.
            let result = job.reply.recv_timeout(wait);
            if matches!(result, Err(mpsc::RecvTimeoutError::Timeout)) { continue; }
            let discard = job.discard;
            *slot = None;
            if discard { continue; }
            let batch = match result {
                Ok((mut updated, batch)) => {
                    let old = &mut self.backups[i];
                    // A slow job can straddle the first ad. Preserve the
                    // pre-break flag only if it kept the same resolved URL.
                    updated.resolved_before_break = old.resolved_before_break && old.url == updated.url;
                    *old = updated;
                    batch
                }
                Err(_) => Err(anyhow::anyhow!("backup worker stopped")),
            };
            results.push((i, batch));
        }
        results
    }

    fn rotate_backup(&mut self) {
        if self.backups.is_empty() {
            return;
        }
        self.backup_at = (self.backup_at + 1) % self.backups.len();
        // Rotation keeps established sessions. The separate, bounded
        // fresh-session trial can check for a better feed without losing one.
        // URL/cursor are only dropped by that way's own stall/error path.
        // A feed polled alongside main already has the right cursor and
        // rolling cue state. Only rejoin the edge on a dormant feed.
        let next = &mut self.backups[self.backup_at];
        if next.last_new.is_none_or(|t| t.elapsed() > Upstream::BACKUP_STALL) && next.cursor.next_seq.is_some() {
            next.last_new = None;
            next.cursor.drop_cursor();
            self.invalidate_backup(self.backup_at);
        }
        self.backup_idle_polls = 0;
    }

    /// Consecutive active-backup fetch errors before rotating away. Backups fetch on
    /// the short-budget agent, where a single timeout is routine congestion, not a
    /// dead way: rotating on the first error churned ways (each rotation drops the
    /// target's cursor and rejoins at the edge, skipping content) while the warm
    /// pool already supplies the splice for the errored refresh.
    const BACKUP_ERR_GRACE: usize = 2;

    fn on_backup_error(&mut self) {
        self.backup_err_streak += 1;
        if self.backup_err_streak >= Self::BACKUP_ERR_GRACE {
            self.backup_err_streak = 0;
            self.rotate_backup();
        }
    }


    /// Drop break-born sessions, which can carry ads again on the next break.
    /// Preserve the pre-break pool and cancel any outstanding trial.
    fn on_break_end(&mut self) {
        self.restore_warm_feed();
        self.fresh = fresh::Trial::default();
        for job in self.pending.iter_mut().flatten() { job.discard = true; }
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
        if !breaking || had_clean {
            self.backup_ad_rotations = 0;
            self.backup_idle_polls = 0;
            return;
        }
        // Allow empty one-second polls between segments. A stalled or
        // repeating playlist must not occupy the active slot indefinitely.
        if !had_ad {
            self.backup_idle_polls += 1;
            if self.backup_idle_polls < 4 { return; }
        }
        if self.backup_ad_rotations < self.backups.len().saturating_sub(1) {
            self.backup_ad_rotations += 1;
        } else {
            self.backup_ad_rotations = 0;
            self.backup_cycles += 1;
        }
        self.rotate_backup();
    }

    /// One refresh of every upstream in use; then the timeline is current.
    pub fn refresh(&mut self, tw: &Twitch) -> anyhow::Result<()> {
        self.refresh_with_main(tw, |_, _| {})
    }

    fn decoder_active(&self) -> bool {
        self.guard_codec && !self.timeline.segments().is_empty()
    }

    /// Publish an advancing clean main batch immediately. Backups that miss
    /// this refresh's deadline remain available to the next splice.
    pub(crate) fn refresh_with_main(&mut self, tw: &Twitch, publish: impl FnOnce(&Upstream, &Timeline)) -> anyhow::Result<()> {
        if self.main.codec_flipped {
            return Ok(());
        }
        self.retire_stalled_trial();
        let decoder_active = self.decoder_active();
        // Main and backup are fetched in parallel (a new session resolves two tokens: zapping time).
        let bi = if self.backups.is_empty() { None } else { Some(self.backup_at % self.backups.len()) };
        let breaking_peek = self.timeline.in_break();
        // Snapshot the pre-break pool before this fetch. A new URL resolved
        // during this refresh must not inherit a warm slot's protection.
        if !self.was_breaking {
            for b in &mut self.backups {
                b.resolved_before_break = b.url.is_some();
            }
        }
        self.last_poll = self.poll_indices();
        self.warm_small_turn = !breaking_peek && !self.warm_small_turn;
        let live_title = &tw.cfg.live_title;
        let deadline = Instant::now() + Self::BACKUP_WINDOW;
        self.start_backups(tw, breaking_peek);
        let mut main_r = self.main.fetch_for_decoder(tw, &self.login, false, decoder_active);
        let mut main_pushed = false;
        if let Ok(batch) = &mut main_r {
            let now = Instant::now();
            if self.fake_break.is_some_and(|(from, to)| now >= from && now < to) {
                for s in batch.iter_mut() {
                    s.title = "FAKE-AD".into();
                }
            }
            // On return from ads publish advancing main immediately. An
            // overlap still needs the splice path to use a clean backup.
            if !self.last_poll.is_empty() && !batch.is_empty() && batch.iter().all(|s| !s.is_ad(live_title))
                && (!breaking_peek || batch.iter().any(|s| !s.uri.is_empty() && self.timeline.advances_edge(s))) {
                let before = self.timeline.stats.main;
                self.timeline.push(batch, &[], live_title);
                main_pushed = true;
                if self.timeline.stats.main > before {
                    publish(&self.main, &self.timeline);
                }
            }
        }
        let keep_hd = if !main_pushed && breaking_peek && !self.small_backup { self.last_backup } else { None };
        let backup_results = self.collect_backups(deadline, keep_hd);
        // Keep the published decoder envelope unchanged until the restart.
        if self.main.codec_flipped {
            return Ok(());
        }
        // Split the active way's result from every other polled way: the
        // runners-up are the supply of last resort, and a `find` would drop
        // the ones ordered before the active way.
        let mut backup_r = None;
        let mut pool_batches = Vec::with_capacity(backup_results.len().saturating_sub(1));
        for (idx, r) in backup_results {
            if Some(idx) == bi {
                backup_r = Some(r);
            } else {
                match r {
                    Ok(batch) => pool_batches.push((idx, batch)),
                    Err(e) => self.last_error = Some(format!("backup pooled: {e}")),
                }
            }
        }
        let (main_new, main_err) = match main_r {
            Ok(m) => (m, None),
            Err(e) => {
                // Outside a break a main failure is the refresh failure. Inside a
                // break it is NOT short-circuited — not even offline-class errors:
                // this refresh's backup results (already fetched in parallel) may
                // still carry clean segments, and discarding them froze the picture
                // (and, via the server's offline latch, ejected the viewer). The
                // main_err path below publishes backup-only when supply exists and
                // only then propagates the error; the server confirms offline from
                // repeated refresh failures, never from this single one.
                if !self.timeline.in_break() {
                    return Err(e);
                }
                (Vec::new(), Some(e))
            }
        };
        let breaking = self.main_breaking(&main_new, live_title);
        if !breaking {
            if self.was_breaking {
                self.on_break_end();
            } else {
                for b in &mut self.backups {
                    b.resolved_before_break = false;
                }
            }
        }
        self.was_breaking = breaking;
        let mut backup_new = None;
        if let (Some(i), Some(r)) = (bi, backup_r) {
            // The backup is polled every refresh so it is warm (its edge known) when a break starts.
            match r {
                Ok(b) => {
                    self.backup_err_streak = 0;
                    let had_ad = b.iter().any(|s| s.is_ad(&live_title));
                    let had_clean = b.iter().any(|s| !s.is_ad(live_title) && !s.uri.is_empty()
                        && (!breaking || self.timeline.advances_edge(s)));
                    self.on_backup_result(breaking, had_ad, had_clean);
                    backup_new = Some((i, b));
                }
                Err(e) => {
                    self.last_error = Some(format!("backup {}: {e}", self.backups[i].way.player_type));
                    self.on_backup_error();
                }
            }
        }
        // A clean but overlapping return from main ends rotation now. Give
        // Timeline::push this poll's backup too, so it can cover the overlap
        // for one last poll while main catches up.
        let splice = breaking || (breaking_peek && !main_pushed);
        let mut supply = self.select_supply(backup_new, pool_batches, live_title, splice);
        if breaking && supply.is_none() && main_err.is_none() {
            supply = self.take_fresh_feed();
        }
        if !breaking {
            self.backup_at = 0;
        }
        if let Some(e) = main_err {
            if supply.is_none() {
                return Err(e);
            }
            self.last_error = Some(format!("main: {e:#}"));
        }
        if !main_pushed {
            self.push_clean(&main_new, supply, live_title);
            self.check_fresh_feed(tw);
        } else if breaking_peek {
            self.clear_break_supply();
        }
        Ok(())
    }

    fn clear_break_supply(&mut self) {
        self.last_ad_at = None;
        self.ad_progress = AdProgress::default();
        self.last_backup = None;
        self.small_backup = false;
        self.starved_refreshes = 0;
    }

    fn push_clean(&mut self, main: &[Segment], mut supply: Option<(usize, Vec<Segment>)>, live_title: &str) {
        if let Some((index, batch)) = &mut supply {
            if self.last_backup.is_some_and(|prev| prev != *index) {
                if let Some(first) = batch.first_mut() { first.discontinuity = true; }
            }
        }
        let backup = supply.as_ref().map_or(&[][..], |(_, batch)| batch.as_slice());
        let appended = self.timeline.push(main, backup, live_title);
        let breaking = self.timeline.in_break();
        let edge = main.iter().rfind(|s| s.is_ad(live_title));
        let has_ad = edge.is_some();
        if !breaking {
            self.clear_break_supply();
            return;
        }
        if edge.is_some_and(|ad| self.ad_progress.observe(ad)) {
            self.last_ad_at = Some(Instant::now());
        }
        if appended > 0 {
            self.last_backup = supply.as_ref().map(|(i, _)| *i);
            self.small_backup = supply.is_some_and(|(i, _)| self.small_rendition(i));
        }
        self.starved_refreshes = Self::starved_update(self.starved_refreshes, breaking, has_ad, appended > 0);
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
        main_new.last().is_some_and(|s| s.is_ad(live_title)) || (main_new.is_empty() && self.timeline.in_break())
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
            if let Some((i, b)) = self.backups.iter_mut().enumerate().find(|(_, b)| b.way == way) {
                // A quality change can lower the cap. Resolve that slot under
                // the new ceiling rather than replaying the old rendition.
                if cursor.rendition_height > b.max_height { continue; }
                // The pool is the pre-break snapshot (it is never replaced
                // by a restarted session's mid-break resolves): a restored
                // way keeps the whole-break policy instead of being
                // re-resolved at the 45 s break-born stall.
                b.resolved_before_break = url.is_some();
                b.url = url;
                b.cursor = cursor;
                b.quality.clear();
                if b.cursor.rendition_height != 0 {
                    b.quality = format!("{}p", b.cursor.rendition_height);
                }
                b.last_new = None;
                b.fetch_failures = 0;
                self.invalidate_backup(i);
            }
        }
        self.pooled_backups.clear();
    }

    /// Per-way state for /status: (way, polled, warm URL, pre-break,
    /// last batch ads, last batch clean, last fetch error).
    pub fn backup_report(&self) -> Vec<(String, bool, bool, bool, usize, usize, Option<String>)> {
        let poll = if self.last_poll.is_empty() { self.poll_indices() } else { self.last_poll.clone() };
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
        self.warm_backup.as_ref().map_or(0, |(_, batch)| batch.len())
    }

    /// Consecutive starved refreshes (post-dedup); exposed for /status.
    pub fn starved_refreshes(&self) -> usize {
        self.starved_refreshes
    }

    pub fn backup_quality(&self) -> &str {
        if self.backups.is_empty() {
            return "";
        }
        &self.backups[self.last_backup.unwrap_or(self.backup_at) % self.backups.len()].quality
    }

    pub fn backup_way(&self) -> String {
        if self.backups.is_empty() {
            return String::new();
        }
        let w = &self.backups[self.last_backup.unwrap_or(self.backup_at) % self.backups.len()].way;
        format!("{}/{}", w.player_type, w.platform)
    }
}

#[cfg(test)]
mod tests {
    use super::Cursor;
    use crate::hls::Segment;

    fn segs(from: u64, n: u64) -> Vec<Segment> {
        (from..from + n)
            .map(|q| Segment { seq: q, ad_marker: false, duration: 2.0, title: "live".into(), uri: format!("u{q}"), map: None, program_date_time: None, discontinuity: false })
            .collect()
    }

    fn pending(s: &mut super::LiveSession, i: usize) -> std::sync::mpsc::SyncSender<(super::Upstream, super::Batch)> {
        let (tx, reply) = std::sync::mpsc::sync_channel(1);
        s.pending[i] = Some(super::PendingBackup { reply, discard: false });
        tx
    }

    #[test]
    fn blocked_first_backup_does_not_hide_ready_hd_or_lose_a_late_cursor() {
        use std::time::Instant;
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let mut s = super::LiveSession::new(&tw, "ch", 1080);
        s.last_poll = vec![0, 1, 2];
        s.backups[0].url = Some("warm".into());
        let mut late = s.backups[0].clone();
        late.cursor.next_seq = Some(13);
        let first = pending(&mut s, 0);
        for (index, height) in [(1, 360), (2, 1080)] {
            let mut b = s.backups[index].clone();
            b.cursor.rendition_height = height;
            assert!(pending(&mut s, index).send((b, Ok(segs(11, 1)))).is_ok());
        }
        // Simulate the deadline expiring while the first request is still
        // blocked. Both completed feeds are eligible in this same refresh.
        let results = s.collect_backups(Instant::now(), None);
        assert_eq!(results.len(), 2);
        let pool = results.into_iter().map(|(i, r)| (i, r.unwrap())).collect();
        let supply = s.select_supply(None, pool, "live", true);
        let mut ad = segs(10, 1);
        ad[0].ad_marker = true;
        s.push_clean(&ad, supply, "live");
        assert_eq!(s.last_backup, Some(2));
        assert!(!s.small_backup);
        assert_eq!(s.timeline.stats.ads_played, 0);
        s.backups[0].resolved_before_break = true;
        s.last_poll = vec![0];
        s.start_backups(&tw, true); // no duplicate poll of the outstanding slot
        assert!(first.send((late, Ok(segs(12, 1)))).is_ok());
        let results = s.collect_backups(Instant::now(), None);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].1.as_ref().unwrap()[0].seq, 12);
        assert!(s.backups[0].resolved_before_break);
        assert_eq!(s.backups[0].cursor.next_seq, Some(13));
        assert!(s.pending[0].is_none());
    }

    #[test]
    fn late_fetch_cannot_resurrect_a_break_born_feed_or_relabel_a_new_url() {
        use std::time::Instant;
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let mut s = super::LiveSession::new(&tw, "ch", 1080);
        s.last_poll = vec![0];
        s.backups[0].url = Some("warm".into());
        s.backups[0].resolved_before_break = true;
        let mut changed = s.backups[0].clone();
        changed.url = Some("break-born".into());
        assert!(pending(&mut s, 0).send((changed.clone(), Ok(segs(12, 1)))).is_ok());
        s.collect_backups(Instant::now(), None);
        assert!(!s.backups[0].resolved_before_break);
        let late = pending(&mut s, 0);
        s.on_break_end();
        assert!(late.send((changed, Ok(segs(13, 1)))).is_ok());
        assert!(s.collect_backups(Instant::now(), None).is_empty());
        assert!(s.backups[0].url.is_none() && s.pending[0].is_none());
    }

    #[test]
    fn overlapping_main_return_still_splices_one_last_clean_backup() {
        use std::time::{Duration, Instant};
        let mut tw = crate::twitch::Twitch::new(Default::default(), None);
        tw.cfg.backup.truncate(1);
        let mut s = super::LiveSession::new(&tw, "ch", 1080);
        let mut ad = segs(10, 1);
        ad[0].ad_marker = true;
        let mut clean = segs(11, 2);
        clean[0].program_date_time = Some("2026-12-12T02:06:10.000Z".into());
        clean[1].program_date_time = Some("2026-12-12T02:06:12.000Z".into());
        s.push_clean(&ad, Some((0, clean[..1].to_vec())), "live");
        s.was_breaking = true;
        let now = Instant::now();
        s.main.fake_stuck = Some((now, now + Duration::from_secs(60)));
        s.main.url = Some("https://example.test/stream.m3u8".into());
        s.main.stuck_text = Some("#EXTM3U\n#EXT-X-PROGRAM-DATE-TIME:2026-12-12T02:06:10.000Z\n#EXTINF:2,live\noverlap.ts\n".into());
        assert!(pending(&mut s, 0).send((s.backups[0].clone(), Ok(clean[1..].to_vec()))).is_ok());
        s.refresh(&tw).unwrap();
        assert!(!s.timeline.in_break());
        assert_eq!(s.timeline.stats.main, 0);
        assert_eq!(s.timeline.stats.backup, 2);
        assert_eq!(s.timeline.segments().last().unwrap().uri, "u12");
    }

    #[test]
    fn rolling_cue_survives_overlap_expires_and_resets() {
        let mut c = Cursor::default();
        let read = |c: &mut Cursor, seq, media: &str| {
            c.select_playlist(&format!("#EXT-X-MEDIA-SEQUENCE:{seq}\n{media}"), "", "").0
                .into_iter().map(|s| s.ad_marker).collect::<Vec<_>>()
        };
        assert_eq!(read(&mut c, 1, "#EXT-X-CUE-OUT:6\n#EXTINF:2,live\na"), [true]);
        assert_eq!(read(&mut c, 1, "#EXTINF:2,live\na\n#EXTINF:2,live\nb"), [true]);
        assert!(read(&mut c, 2, "#EXTINF:2,live\nb").is_empty());
        assert_eq!(read(&mut c, 3, "#EXTINF:2,live\nc\n#EXTINF:2,live\nd"), [true, false]);
        assert_eq!(read(&mut c, 5, "#EXT-X-CUE-OUT\n#EXTINF:2,live\ne"), [true]);
        assert_eq!(read(&mut c, 6, "#EXTINF:2,live\nf\n#EXT-X-CUE-IN\n#EXTINF:2,live\ng"), [true, false]);
        assert_eq!(read(&mut c, 8, "#EXT-X-CUE-OUT\n#EXTINF:2,live\nh"), [true]);
        assert_eq!(read(&mut c, 0, "#EXTINF:2,live\nx"), [false]);
        assert_eq!(read(&mut c, 1, "#EXTINF:2,live\ny"), [false]);
    }

    #[test]
    fn backup_gaps_and_rendition_switches_are_decoder_boundaries() {
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let mut s = super::LiveSession::new(&tw, "ch", 1080);
        let mut ad = segs(0, 1).remove(0);
        ad.ad_marker = true;
        let mut mixed = segs(1, 4);
        mixed[1].ad_marker = true;
        mixed[3].ad_marker = true;
        for (index, batch) in [(0, mixed), (0, segs(5, 1)), (1, segs(6, 2))] {
            let supply = s.select_supply(Some((index, batch)), vec![], "live", true);
            s.push_clean(std::slice::from_ref(&ad), supply, "live");
        }
        assert_eq!(s.timeline.sketch(), "b|b|b|bb");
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
    fn filtered_playlists_preserve_map_and_tags_and_rejoin_after_reset() {
        use std::sync::Arc;
        let mut cursor = Cursor { next_seq: Some(102), ..Default::default() };
        let text = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:101\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXT-X-DISCONTINUITY\n#EXT-X-PROGRAM-DATE-TIME:old\n#EXTINF:2,old\n101.ts\n#EXTINF:2,live\n102.ts\n#EXTINF:2,live\n103.ts\n";
        let (new, ended) = cursor.select_playlist(text, "https://example.test/live/index.m3u8", "ads");
        assert!(!ended);
        assert_eq!(new.iter().map(|s| s.seq).collect::<Vec<_>>(), [102, 103]);
        assert!(!new[0].discontinuity && new[0].program_date_time.is_none());
        assert!(Arc::ptr_eq(new[0].map.as_ref().unwrap(), new[1].map.as_ref().unwrap()));
        let restarted = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:1\n#EXTINF:2,live\n1.ts\n#EXT-X-ENDLIST\n";
        let (new, ended) = cursor.select_playlist(restarted, "https://example.test/live/index.m3u8", "ads");
        assert!(ended);
        assert_eq!(new[0].seq, 1);
        assert!(new[0].discontinuity);
        assert_eq!(cursor.next_seq, Some(2));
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

    const AVC: &str = "#EXT-X-STREAM-INF:RESOLUTION=1920x1080,CODECS=\"avc1.4D401F,mp4a.40.2\"\nlow.m3u8\n";
    const HEVC: &str = "#EXT-X-STREAM-INF:RESOLUTION=2560x1440,CODECS=\"hev1.1.6.L150.90,mp4a.40.2\"\nhigh.m3u8\n";

    fn use_master(session: &mut super::LiveSession, text: &str, extra: usize) {
        let vs = crate::hls::parse_master(text, "https://example.test/master.m3u8");
        session.main.url = None; // re-resolution follows loss of the old signed URL
        let active = session.decoder_active();
        session.main.apply_master(&vs, extra, active).unwrap();
    }

    #[test]
    fn published_codec_changes_require_a_fresh_session_in_both_directions() {
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let both = format!("{HEVC}{AVC}");
        for (old, new, high) in [(AVC, both.as_str(), false), (both.as_str(), AVC, true)] {
            let mut s = super::LiveSession::new(&tw, "ch", u32::MAX);
            s.guard_codec = true;
            use_master(&mut s, old, usize::from(high));
            s.timeline.push(&segs(1, 3), &[], "live");
            let (inf, playlist) = (s.main.inf.clone(), s.timeline.render());

            use_master(&mut s, new, usize::from(!high));
            assert!(s.main.codec_flipped && s.main.url.is_none());
            assert_eq!(s.main.playing_high, high);
            assert_eq!(s.main.inf, inf);
            s.refresh_with_main(&tw, |_, _| panic!("must not publish while restarting")).unwrap();
            assert_eq!(s.timeline.render(), playlist);

            let mut fresh = super::LiveSession::new(&tw, "ch", u32::MAX);
            fresh.guard_codec = true;
            use_master(&mut fresh, new, usize::from(!high));
            assert!(!fresh.main.codec_flipped && fresh.main.url.is_some());
            assert_eq!(fresh.main.playing_high, !high);
        }
    }

    #[test]
    fn initial_media_failure_and_headless_refresh_do_not_bind_a_decoder() {
        let mut tw = crate::twitch::Twitch::new(Default::default(), None);
        tw.cfg.backup.clear();
        let mut s = super::LiveSession::new(&tw, "ch", u32::MAX);
        s.guard_codec = true;
        use_master(&mut s, HEVC, 1);
        s.main.fake_error = Some(std::time::Instant::now());
        assert!(s.refresh(&tw).is_err());
        assert!(s.timeline.segments().is_empty() && s.main.url.is_none());
        use_master(&mut s, AVC, 0);
        assert!(!s.main.codec_flipped && !s.main.playing_high);

        s.guard_codec = false;
        s.timeline.push(&segs(1, 3), &[], "live");
        use_master(&mut s, HEVC, 1);
        assert!(!s.main.codec_flipped && s.main.playing_high);
    }

    #[test]
    fn re_resolution_respects_the_height_cap_and_compatible_codec() {
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let mut s = super::LiveSession::new(&tw, "ch", 1080);
        s.guard_codec = true;
        use_master(&mut s, AVC, 0);
        s.timeline.push(&segs(1, 3), &[], "live");
        use_master(&mut s, &format!("{HEVC}{AVC}"), 1);
        assert!(!s.main.codec_flipped && !s.main.playing_high);
        assert_eq!(s.main.quality, "1080p");

        let mut s = super::LiveSession::new(&tw, "ch", u32::MAX);
        s.guard_codec = true;
        use_master(&mut s, HEVC, 1);
        s.timeline.push(&segs(1, 3), &[], "live");
        let compatible = "#EXT-X-STREAM-INF:RESOLUTION=1280x720,CODECS=\"mp4a.40.2, hvc1.1.6\"\nsmall.m3u8\n";
        use_master(&mut s, &format!("{AVC}{compatible}"), 1);
        assert!(!s.main.codec_flipped && s.main.playing_high);
        assert_eq!(s.main.quality, "720p");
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
        assert_eq!(s.backup_idle_polls, 0);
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
    fn small_feeds_are_warm_before_ads_with_three_normal_requests() {
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let mut s = super::LiveSession::new(&tw, "ch", 1080);
        let auto = s.backups.iter().position(|b| b.way.player_type == "autoplay").unwrap();
        let pip = s.backups.iter().position(|b| b.way.player_type == "picture-by-picture").unwrap();
        assert_eq!(s.poll_indices(), [0, 1, 2]);
        s.warm_small_turn = true;
        assert_eq!(s.poll_indices(), [0, auto, pip]);
        s.last_poll = s.poll_indices();
        s.warm_small_turn = false;
        let mut ad = segs(5, 1);
        ad[0].ad_marker = true;
        s.push_clean(&ad, None, "live");
        assert!(s.poll_indices().contains(&auto) && s.poll_indices().contains(&pip));
        assert_eq!(s.backup_report().len(), 3);
        assert!(s.backup_report().iter().any(|r| r.0.starts_with("picture-by-picture/")));
        for _ in 0..3 { s.on_backup_result(true, false, false); }
        assert_eq!(s.backup_at, 0);
        s.backups[1].cursor.next_seq = Some(67);
        s.backups[1].last_new = Some(std::time::Instant::now());
        s.on_backup_result(true, false, false);
        assert_eq!(s.backup_at, 1);
        assert_eq!(s.backups[1].cursor.next_seq, Some(67));
    }

    #[test]
    fn repeated_backup_does_not_hide_a_newer_preview() {
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        for dated in [true, false] {
            let mut s = super::LiveSession::new(&tw, "ch", 1080);
            let pip = s.backups.iter().position(|b| b.way.player_type == "picture-by-picture").unwrap();
            let mut batch = segs(8, 5);
            if dated {
                for seg in &mut batch {
                    seg.program_date_time = Some(format!("2026-12-12T02:06:{:02}.000Z", seg.seq));
                }
            }
            s.push_clean(&batch[..3], None, "live");
            let mut repeated = batch[..3].to_vec();
            if dated { for seg in &mut repeated { seg.uri.push_str("?other=1"); } }
            let supply = s.select_supply(Some((0, repeated)), vec![(pip, batch[4..].to_vec())], "live", true);
            batch[3].ad_marker = true;
            s.push_clean(&batch[3..4], supply, "live");
            assert_eq!(s.timeline.stats.backup, 1);
            assert_eq!(s.starved_refreshes(), 0);
            assert!(s.small_backup);
            assert_eq!(s.timeline.segments().last().unwrap().uri, "u12");
            assert!(s.backup_gap[0]);
        }
    }

    #[test]
    fn break_upgrades_to_advancing_hd_and_stays_on_equal_quality() {
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let mut s = super::LiveSession::new(&tw, "ch", 1080);
        for (i, height) in [360, 720, 1080, 1080].into_iter().enumerate() {
            let master = format!("#EXT-X-STREAM-INF:VIDEO=\"chunked\",RESOLUTION=1920x{height}\n{i}.m3u8\n");
            let variants = crate::hls::parse_master(&master, "https://example.test/master.m3u8");
            s.backups[i].apply_master(&variants, 0, false).unwrap();
            assert!(s.backups[i].variants.is_empty() && s.backups[i].inf.is_empty());
        }
        let mut ad = segs(0, 1);
        ad[0].ad_marker = true;
        s.push_clean(&ad, Some((0, segs(1, 1))), "live");
        assert!(s.small_backup);

        // The active 360p session and both higher renditions have a new picture.
        let supply = s.select_supply(Some((0, segs(2, 1))), vec![(1, segs(2, 1)), (2, segs(2, 1))], "live", true);
        s.push_clean(&[], supply, "live");
        assert_eq!(s.last_backup, Some(2));
        assert!(s.backup_gap[0] && s.backup_gap[1] && !s.small_backup);
        assert_eq!(s.backup_way(), "frontpage/lg_web_tv");
        assert_eq!(s.backup_quality(), "chunked");

        // An equivalent new rotation slot must not bounce the decoder back.
        let supply = s.select_supply(Some((3, segs(3, 1))), vec![(2, segs(3, 1))], "live", true);
        s.push_clean(&[], supply, "live");
        assert_eq!(s.last_backup, Some(2));
        assert_eq!(s.timeline.sketch(), "b|bb");

        // A high-ranked batch containing ads or old footage cannot hide a fresh preview.
        let supply = s.select_supply(Some((0, segs(4, 1))), vec![(2, segs(3, 1)), (3, ad)], "live", true);
        s.push_clean(&[], supply, "live");
        assert_eq!(s.last_backup, Some(0));
        assert!(s.small_backup);
        assert_eq!(s.timeline.sketch(), "b|bb|b");
        assert_eq!(s.timeline.stats.ads_played, 0);
    }

    #[test]
    fn backup_selection_keeps_the_height_cap_and_normal_warm_order() {
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let mut s = super::LiveSession::new(&tw, "ch", 720);
        let master = format!("{AVC}#EXT-X-STREAM-INF:RESOLUTION=1280x720\nmid.m3u8\n");
        let variants = crate::hls::parse_master(&master, "https://example.test/master.m3u8");
        s.backups[1].apply_master(&variants, 0, false).unwrap();
        assert_eq!(s.backups[1].cursor.rendition_height, 720);
        assert_eq!(s.backups[1].quality, "720p");
        let supply = s.select_supply(Some((0, segs(1, 1))), vec![(1, segs(2, 1))], "live", false);
        assert!(supply.is_none());
        assert_eq!(s.select_supply(None, vec![], "live", true).unwrap().0, 0);

        // A same-channel decoder restart uses a URL and cursor without
        // downloading another master. Its HD ranking must survive that hop.
        let mut next = super::LiveSession::new(&tw, "ch", 720);
        next.restore_backup_pool(s.take_backup_pool());
        assert_eq!(next.backups[1].quality, "720p");
        let supply = next.select_supply(Some((0, segs(3, 1))), vec![(1, segs(3, 1))], "live", true);
        assert_eq!(supply.unwrap().0, 1);
        let mut lower = super::LiveSession::new(&tw, "ch", 480);
        lower.restore_backup_pool(s.take_backup_pool());
        assert!(lower.backups[1].url.is_none());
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
            ad_marker: false,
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
        let mut session = super::LiveSession::new(&tw, "ch", 1080);
        let (_, out) = session.select_supply(Some((1, active_ads)), vec![runner2, runner0.clone()], live, true).unwrap();
        assert_eq!(out.iter().map(|s| s.seq).collect::<Vec<_>>(), [50, 51]);
        let active_clean = vec![seg(60, 10, live)];
        let (_, out) = session.select_supply(Some((1, active_clean)), vec![runner0], live, true).unwrap();
        assert_eq!(out.iter().map(|s| s.seq).collect::<Vec<_>>(), [60]);
        assert!(session.select_supply(Some((0, prev)), vec![], live, false).is_none());
        let (_, out) = session.select_supply(None, vec![], live, true).unwrap();
        assert_eq!(out.iter().map(|s| s.seq).collect::<Vec<_>>(), [40, 50]);
        assert!(session.select_supply(None, vec![], live, true).is_none());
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
    fn alternating_stale_ad_windows_cannot_keep_a_frozen_session_alive() {
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        for dated in [false, true] {
            let mut s = super::LiveSession::new(&tw, "ch", 1080);
            let mut batch = segs(1, 3);
            for (i, ad) in batch.iter_mut().enumerate() {
                ad.ad_marker = true;
                if dated {
                    ad.program_date_time = Some(format!("#EXT-X-PROGRAM-DATE-TIME:2026-12-01T12:00:0{i}.000Z"));
                }
            }
            s.push_clean(&batch[..1], None, "live");
            s.push_clean(&batch[..2], None, "live");
            let stale = std::time::Instant::now() - std::time::Duration::from_secs(240);
            s.last_ad_at = Some(stale);
            for i in 0..24 {
                if dated { batch[i % 2].seq += 10; }
                s.push_clean(&batch[..1 + i % 2], None, "live");
            }
            assert_eq!(s.last_ad_at, Some(stale));
            s.push_clean(&batch, None, "live");
            assert!(s.last_ad_at.unwrap() > stale);
            s.push_clean(&segs(5, 1), None, "live");
            s.push_clean(&batch, None, "live");
            assert!(s.last_ad_at.is_some(), "a new break gets its own history");
        }
    }

    #[test]
    fn rejoining_the_same_stale_ad_edge_does_not_extend_a_hold() {
        use std::time::{Duration, Instant};
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let mut s = super::LiveSession::new(&tw, "ch", 1080);
        let mut batch = segs(1, 3);
        for ad in &mut batch { ad.ad_marker = true; }
        s.push_clean(&batch, None, "live");
        assert!(s.last_ad_at.is_some());
        let stale = Instant::now() - Duration::from_secs(240);
        s.last_ad_at = Some(stale);
        batch[2].uri.push_str("?new=1");
        s.push_clean(&batch, None, "live");
        assert_eq!(s.last_ad_at, Some(stale));
        batch[2].seq += 1;
        s.push_clean(&batch, None, "live");
        assert!(s.last_ad_at.unwrap() > stale);
    }

    #[test]
    fn strict_break_uses_clean_picture_by_picture_and_never_times_out_to_ads() {
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let mut s = super::LiveSession::new(&tw, "ch", 1080);
        let pip = s.backups.iter().position(|b| b.way.player_type == "picture-by-picture").unwrap();
        let mut ad = segs(0, 1).remove(0);
        ad.title = "Amazon|1".into();
        for _ in 0..300 {
            s.push_clean(std::slice::from_ref(&ad), None, "live");
        }
        assert!(s.timeline.segments().is_empty());
        assert!(s.poll_indices().contains(&pip));
        assert_eq!(s.starved_refreshes, 300);
        let supply = s.select_supply(Some((0, vec![ad.clone()])), vec![(pip, segs(5, 1))], "live", true);
        s.push_clean(&[ad], supply, "live");
        assert!(s.small_backup && s.timeline.in_break());
        assert_eq!(s.timeline.stats.backup, 1);
        assert_eq!(s.timeline.stats.ads_played, 0);
        assert!(s.poll_indices().contains(&pip));
        s.push_clean(&[], None, "live");
        assert!(s.small_backup);
        s.push_clean(&segs(7, 1), None, "live");
        assert!(!s.small_backup && !s.timeline.in_break() && !s.poll_indices().contains(&pip));
        assert!(s.last_ad_at.is_none());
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

    #[test]
    fn backup_error_grace_keeps_the_way_on_a_single_timeout() {
        let tw = crate::twitch::Twitch::new(Default::default(), None);
        let mut s = super::LiveSession::new(&tw, "ch", 1080);
        // One short-budget timeout: stay (the warm pool supplies this refresh).
        s.on_backup_error();
        assert_eq!(s.backup_at, 0);
        assert_eq!(s.backup_err_streak, 1);
        // A second consecutive error rotates away and resets the streak.
        s.on_backup_error();
        assert_eq!(s.backup_at, 1);
        assert_eq!(s.backup_err_streak, 0);
        // A success in between resets the count (wired in refresh's Ok arm).
        s.on_backup_error();
        assert_eq!(s.backup_at, 1);
        s.backup_err_streak = 0;
        s.on_backup_error();
        assert_eq!(s.backup_at, 1);
    }
}
