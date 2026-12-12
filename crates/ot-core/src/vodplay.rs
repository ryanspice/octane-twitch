//! VOD and clip playback URLs, plus pure resume-position and seek-track logic, ported from
//! bolli-twitch: `src/twitch/api/playback.ts`, `src/twitch/api/clip.ts`, `src/twitch/player/master.ts`,
//! `src/twitch/views/player/resume.ts` and `src/twitch/views/player/track.ts`.
//!
//! Tokens, signatures and signed URLs are never logged or printed.

use crate::hls::{self, MediaPlaylist, Variant};
use crate::twitch::{enc, Token, Twitch};
use anyhow::{bail, ensure, Context};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const USHER: &str = "https://usher.ttvnw.net";
/// Twitch's TV app's player type for clips (`api/clip.ts`).
pub const CLIP_PLAYER_TYPE: &str = "pulsar";
/// Default max height on webOS (`api/clip.ts`).
pub const DEFAULT_MAX_HEIGHT: u32 = 1080;

/// Resume constants from bolli `views/player/resume.ts`.
pub const RESUME_KEPT: usize = 100;
/// Within this many seconds of the end, a VOD counts as watched and is forgotten.
pub const RESUME_END_S: f64 = 30.0;
/// Positions earlier than this many seconds are not worth keeping.
pub const RESUME_MIN_S: f64 = 10.0;

/// Seek-track constants from bolli `views/player/track.ts`.
pub const SEEK_STEP_S: f64 = 10.0;
pub const SEEK_HELD_GAP_MS: u64 = 300;
pub const SEEK_SPEED_UP_MS: u64 = 400;
pub const SEEK_DOUBLE_MS: u64 = 300;

/// One downloadable MP4 quality of a clip (`api/clip.ts` `clipFiles`).
#[derive(Clone, PartialEq, Eq)]
pub struct ClipQuality {
    /// Twitch quality label, e.g. `"1080p60"`, `"720p60"`, `"480p"`, `"360p"`.
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Unsigned MP4 URL (safe to display/log).
    pub source_url: String,
    /// Signed MP4 URL carrying `sig` and `token` (never log or print).
    pub signed_url: String,
}

impl std::fmt::Debug for ClipQuality {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClipQuality")
            .field("name", &self.name)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("fps", &self.fps)
            .field("source_url", &self.source_url)
            .field("signed_url", &"<redacted>")
            .finish()
    }
}

/// Resolved clip playback bundle (`api/clip.ts` `ClipFile`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipPlayback {
    pub slug: String,
    pub title: String,
    pub duration_seconds: u64,
    pub video_id: Option<String>,
    pub video_offset: Option<u64>,
    /// All qualities, best first.
    pub files: Vec<ClipQuality>,
}

/// Summary of inspecting a VOD's master + best media playlist.
#[derive(Debug, Clone)]
pub struct VodProbe {
    pub variants: Vec<Variant>,
    pub media: MediaPlaylist,
    pub is_fmp4: bool,
    pub total_duration: f64,
    /// Segments flagged by `hls::Segment::is_ad(live_title)`.
    pub ad_segments_by_live_title: usize,
    /// Segments with a non-empty EXTINF title that is not `live_title` (actual stitched-ad marker in VODs).
    pub stitched_ad_segments: usize,
    pub muted_segments: usize,
}

/// Asks a VOD playback access token (`videoPlaybackAccessToken`) using the same client id and
/// platform as [`Twitch::live_token`] (bolli `api/playback.ts`).
///
/// `as_guest`: `true` for normal guest playback; `false` to include the signed-in account (e.g. sub-only VODs).
pub fn vod_token(tw: &Twitch, video_id: &str, player_type: &str, platform: &str, as_guest: bool) -> anyhow::Result<Token> {
    let q = "query($id: ID!, $platform: String!, $playerType: String!) { \
             videoPlaybackAccessToken(id: $id, params: {platform: $platform, playerType: $playerType}) { \
             value signature authorization { isForbidden } } }";
    let d = tw.playback_gql(q, json!({ "id": video_id, "platform": platform, "playerType": player_type }), as_guest)?;
    let t = &d["videoPlaybackAccessToken"];
    let (Some(v), Some(s)) = (t["value"].as_str(), t["signature"].as_str()) else {
        bail!("no VOD token for {video_id} ({player_type}/{platform})");
    };
    if t["authorization"]["isForbidden"].as_bool().unwrap_or(false) {
        bail!("VOD {video_id} is forbidden for this viewer");
    }
    Ok(Token { value: v.to_string(), signature: s.to_string(), player_type: player_type.to_string() })
}

/// Whether the VOD token payload itself states the viewer is forbidden / private / geoblocked
/// (bolli `api/playback.ts` `tokenRefuses`).
pub fn token_refuses(t: &Token) -> bool {
    let Ok(v) = serde_json::from_str::<Value>(&t.value) else {
        return false;
    };
    v["authorization"]["forbidden"].as_bool().unwrap_or(false)
        || v["private"]["allowed_to_view"].as_bool() == Some(false)
        || v["geoblock_reason"].as_str().is_some_and(|s| !s.is_empty())
}

/// Builds the usher v1 VOD master playlist URL `/vod/<id>.m3u8` with Twitch's TV app parameters
/// (`nauth` / `nauthsig`, without live's `transcode_mode=cbr_v1`, per bolli `api/playback.ts` `tvPairs`).
/// Never log or print the returned URL (it contains `nauth` and `nauthsig`).
pub fn vod_master_url(video_id: &str, t: &Token, high: bool) -> String {
    let mut pairs: Vec<(&str, &str)> = vec![
        ("player_type", &t.player_type),
        ("player_backend", "hlsjs"),
        ("playlist_include_framerate", "true"),
        ("allow_source", "true"),
        ("supported_codecs", if high { "h265,h264" } else { "h264" }),
    ];
    if !high {
        pairs.push(("max_width", "1920"));
    }
    pairs.push(("nauth", &t.value));
    pairs.push(("nauthsig", &t.signature));
    let q: Vec<String> = pairs.iter().map(|(k, v)| format!("{}={}", enc(k), enc(v))).collect();
    format!("{USHER}/vod/{}.m3u8?{}", enc(video_id), q.join("&"))
}

/// Fetches a VOD's master playlist and inspects its best variant's media playlist using the
/// existing `hls` parsers.
pub fn probe_vod(tw: &Twitch, video_id: &str) -> anyhow::Result<VodProbe> {
    let tok = vod_token(tw, video_id, &tw.cfg.main_player_type, &tw.cfg.platform, true)?;
    let mu = vod_master_url(video_id, &tok, false);
    let master_text = tw.get(&mu)?;
    let variants = hls::parse_master(&master_text, &mu);
    let best = variants.first().context("no VOD variants in master playlist")?;
    let media_text = tw.get(&best.uri)?;
    let media = hls::parse_media(&media_text, &best.uri, &tw.cfg.ad_class);
    let is_fmp4 = media.segments.iter().any(|s| s.map.is_some());
    let total_duration = media.segments.iter().map(|s| s.duration).sum();
    let ad_segments_by_live_title = media.segments.iter().filter(|s| s.is_ad(&tw.cfg.live_title)).count();
    let stitched_ad_segments = media
        .segments
        .iter()
        .filter(|s| !s.title.is_empty() && s.title != tw.cfg.live_title && s.title != "live")
        .count();
    let muted_segments = media.segments.iter().filter(|s| s.uri.contains("-muted.")).count();
    Ok(VodProbe { variants, media, is_fmp4, total_duration, ad_segments_by_live_title, stitched_ad_segments, muted_segments })
}

/// Quality name as Twitch's quality menu displays it: fps only above 30 (`player/master.ts` `qualityName`).
pub fn quality_name(height: u32, fps: u32) -> String {
    if fps > 30 {
        format!("{height}p{fps}")
    } else {
        format!("{height}p")
    }
}

fn sign_clip_url(source_url: &str, signature: &str, value: &str) -> String {
    let sep = if source_url.contains('?') { '&' } else { '?' };
    format!("{source_url}{sep}sig={}&token={}", enc(signature), enc(value))
}

/// Parses the `data` object returned by [`clip_playback`] (bolli `api/clip.ts` `toClipFile`).
pub fn parse_clip_playback(data: &Value) -> anyhow::Result<ClipPlayback> {
    let raw = &data["clip"];
    ensure!(!raw.is_null(), "clip not found");
    let slug = raw["slug"].as_str().filter(|s| !s.is_empty()).context("clip.slug")?.to_string();
    let title = raw["title"].as_str().unwrap_or_default().to_string();
    let duration_seconds = raw["durationSeconds"].as_u64().unwrap_or(0);
    let video_id = raw["video"]["id"].as_str().filter(|s| !s.is_empty()).map(str::to_string);
    let video_offset = video_id.as_ref().map(|_| raw["videoOffsetSeconds"].as_u64().unwrap_or(0));

    let tok = &raw["playbackAccessToken"];
    let mut files = Vec::new();
    if let (Some(sig), Some(val)) = (
        tok["signature"].as_str().filter(|s| !s.is_empty()),
        tok["value"].as_str().filter(|s| !s.is_empty()),
    ) {
        for q in raw["videoQualities"].as_array().into_iter().flatten() {
            let Some(source_url) = q["sourceURL"].as_str().filter(|s| !s.is_empty()) else { continue };
            let height: u32 = q["quality"].as_str().and_then(|s| s.parse().ok()).unwrap_or(0);
            let fps: u32 = q["frameRate"].as_f64().map(|f| f.round() as u32).unwrap_or(0);
            let width = ((height as f64) * 16.0 / 9.0).round() as u32;
            files.push(ClipQuality {
                name: quality_name(height, fps),
                width,
                height,
                fps,
                source_url: source_url.to_string(),
                signed_url: sign_clip_url(source_url, sig, val),
            });
        }
        // Best first: taller picture, then higher fps (bolli `byQuality`).
        files.sort_by(|a, b| (b.height, b.fps).cmp(&(a.height, a.fps)));
    }
    Ok(ClipPlayback { slug, title, duration_seconds, video_id, video_offset, files })
}

/// Fetches a clip's metadata and signed MP4 quality URLs in one GQL query, as Twitch's TV app does
/// (`api/clip.ts`, playerType `"pulsar"`).
pub fn clip_playback(tw: &Twitch, slug: &str) -> anyhow::Result<ClipPlayback> {
    let q = "query Clip($slug: ID!, $platform: String!, $playerType: String!) { \
             clip(slug: $slug) { \
               slug title durationSeconds videoOffsetSeconds video { id } \
               playbackAccessToken(params: { platform: $platform, playerType: $playerType }) { signature value } \
               videoQualities { quality frameRate sourceURL } \
             } }";
    let d = tw.playback_gql(q, json!({ "slug": slug, "platform": tw.cfg.platform, "playerType": CLIP_PLAYER_TYPE }), true)?;
    parse_clip_playback(&d)
}

/// Picks the best clip quality not taller than `max_height` (or the smallest if all exceed it),
/// matching bolli `api/clip.ts` `forScreen`.
pub fn pick_clip_quality(files: &[ClipQuality], max_height: u32) -> Option<&ClipQuality> {
    files.iter().find(|f| f.height <= max_height).or_else(|| files.last())
}

// ---------------------------------------------------------------------------
// Resume logic — pure data & functions ported from `views/player/resume.ts`
// ---------------------------------------------------------------------------

/// One kept VOD resume position, stored newest first (bolli `views/player/resume.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeEntry {
    pub id: String,
    pub seconds: u64,
}

/// Where the viewer stopped in `id` on this device (`0` if not kept).
pub fn resume_at(entries: &[ResumeEntry], id: &str) -> u64 {
    entries.iter().find(|e| e.id == id).map(|e| e.seconds).unwrap_or(0)
}

/// Where a past broadcast opens: local saved position if any, else Twitch's `viewingHistory.position`,
/// else `0` (bolli `resume.ts` `startOf`).
pub fn start_of(entries: &[ResumeEntry], id: &str, twitch_position: Option<u64>) -> u64 {
    let local = resume_at(entries, id);
    if local > 0 {
        local
    } else {
        twitch_position.unwrap_or(0)
    }
}

/// Fraction of a VOD watched (`0.0..1.0`); `0.0` if not started or already within `RESUME_END_S`
/// of the end (bolli `resume.ts` `watchedPart`).
pub fn watched_part(entries: &[ResumeEntry], id: &str, twitch_position: Option<u64>, length_seconds: u64) -> f64 {
    let pos = start_of(entries, id, twitch_position) as f64;
    let len = length_seconds as f64;
    if len > 0.0 && pos > 0.0 && pos < len - RESUME_END_S {
        pos / len
    } else {
        0.0
    }
}

/// Pure update of the kept resume list when the viewer is at `seconds` of a video of `length`
/// seconds (`length <= 0.0` means unknown length) — bolli `resume.ts` `keepPosition`.
///
/// - Below `RESUME_MIN_S` (10 s): not kept (removes any older entry for `id`).
/// - Within `RESUME_END_S` (30 s) of `length`: counts as watched and is forgotten.
/// - Otherwise: stored at the front with `seconds.floor() as u64`, list capped at `RESUME_KEPT` (100).
pub fn keep_position(entries: &[ResumeEntry], id: &str, seconds: f64, length: f64) -> Vec<ResumeEntry> {
    let mut next: Vec<ResumeEntry> = entries.iter().filter(|e| e.id != id).cloned().collect();
    let done = length > 0.0 && seconds >= length - RESUME_END_S;
    let keeps = seconds >= RESUME_MIN_S && !done;
    if keeps {
        next.insert(0, ResumeEntry { id: id.to_string(), seconds: seconds.floor() as u64 });
    }
    next.truncate(RESUME_KEPT);
    next
}

// ---------------------------------------------------------------------------
// Seek acceleration — pure state ported from `views/player/track.ts`
// ---------------------------------------------------------------------------

/// D-pad Left/Right seeking state for VODs and clips (`views/player/track.ts`).
#[derive(Debug, Clone, Default)]
pub struct SeekTrack {
    pub duration: f64,
    pub pending: Option<f64>,
    last_step_ms: u64,
    held_since_ms: u64,
    held_dir: i8,
}

impl SeekTrack {
    pub fn new(duration: f64) -> Self {
        Self { duration: duration.max(0.0), ..Default::default() }
    }

    /// Processes a Left (`-1`) or Right (`+1`) press at `now_ms` starting from `position` (s).
    /// Returns the new pending target position clamped to `[0, duration]`.
    pub fn step(&mut self, dir: i8, position: f64, now_ms: u64) -> f64 {
        let dir = dir.signum();
        if dir != self.held_dir || now_ms.saturating_sub(self.last_step_ms) > SEEK_HELD_GAP_MS {
            self.held_since_ms = now_ms;
            self.held_dir = dir;
        }
        self.last_step_ms = now_ms;
        let held = now_ms.saturating_sub(self.held_since_ms) as f64;
        let max_step = (3.0 * SEEK_STEP_S).max(self.duration / 20.0);
        let step = if held <= SEEK_SPEED_UP_MS as f64 {
            SEEK_STEP_S
        } else {
            max_step.min(SEEK_STEP_S * 2.0_f64.powf((held - SEEK_SPEED_UP_MS as f64) / SEEK_DOUBLE_MS as f64))
        };
        let from = self.pending.unwrap_or(position);
        let mut to = (from + (dir as f64) * step).max(0.0);
        if self.duration > 0.0 {
            to = to.min(self.duration);
        }
        self.pending = Some(to);
        to
    }

    /// Commits and clears the pending position (returns `None` when none was pending).
    pub fn commit(&mut self) -> Option<f64> {
        self.held_dir = 0;
        self.pending.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vod_master_url_uses_nauth_and_tv_params() {
        let tok = Token { value: "{\"vod_id\":123}".into(), signature: "abc123".into(), player_type: "popout".into() };
        let url = vod_master_url("9000000025", &tok, false);
        assert!(url.starts_with("https://usher.ttvnw.net/vod/9000000025.m3u8?"));
        assert!(url.contains("nauth=%7B%22vod_id%22%3A123%7D"));
        assert!(url.contains("nauthsig=abc123"));
        assert!(url.contains("supported_codecs=h264"));
        assert!(url.contains("max_width=1920"));
        assert!(!url.contains("transcode_mode"));

        let url_hi = vod_master_url("9000000025", &tok, true);
        assert!(url_hi.contains("supported_codecs=h265%2Ch264"));
        assert!(!url_hi.contains("max_width="));
    }

    #[test]
    fn parse_real_vod_master_fixture() {
        let master = include_str!("../tests/fixtures/vod_master.m3u8");
        let variants = hls::parse_master(master, "https://usher.ttvnw.net/vod/9000000025.m3u8");
        assert!(!variants.is_empty());
        // Sorted best first.
        for w in variants.windows(2) {
            assert!(w[0].height >= w[1].height);
        }
    }

    #[test]
    fn parse_real_clip_playback_fixture() {
        let raw: Value = serde_json::from_str(include_str!("../tests/fixtures/clip_playback.json")).unwrap();
        let cp = parse_clip_playback(&raw["data"]).unwrap();
        assert!(!cp.slug.is_empty());
        assert!(!cp.files.is_empty());
        assert_eq!(cp.files[0].height, 1080);
        assert!(cp.files[0].source_url.starts_with("https://"));
        assert!(cp.files[0].signed_url.contains("sig=REDACTED_SIG"));
        assert!(cp.files[0].signed_url.contains("token="));
        assert!(!cp.files[0].source_url.contains("sig="));
        let picked = pick_clip_quality(&cp.files, 720).unwrap();
        assert!(picked.height <= 720);
    }

    #[test]
    fn resume_thresholds_ordering_and_cap() {
        let mut list: Vec<ResumeEntry> = Vec::new();
        // Below MIN_S (10s): not saved.
        list = keep_position(&list, "v1", 9.9, 3600.0);
        assert!(list.is_empty());
        assert_eq!(resume_at(&list, "v1"), 0);

        // At MIN_S: saved, floored.
        list = keep_position(&list, "v1", 10.7, 3600.0);
        assert_eq!(resume_at(&list, "v1"), 10);

        // Updating moves to front.
        list = keep_position(&list, "v2", 120.4, 3600.0);
        list = keep_position(&list, "v1", 500.9, 3600.0);
        assert_eq!(list[0], ResumeEntry { id: "v1".into(), seconds: 500 });
        assert_eq!(list[1], ResumeEntry { id: "v2".into(), seconds: 120 });

        // start_of prefers local over Twitch viewingHistory; falls back to Twitch when not local.
        assert_eq!(start_of(&list, "v1", Some(200)), 500);
        assert_eq!(start_of(&list, "v3", Some(200)), 200);
        assert_eq!(start_of(&list, "v3", None), 0);

        // watched_part: normal vs within END_S of end.
        assert!((watched_part(&list, "v1", None, 1000) - 0.5).abs() < 1e-9);
        assert_eq!(watched_part(&list, "v3", Some(975), 1000), 0.0);
        assert_eq!(watched_part(&list, "v3", Some(970), 1000), 0.0);
        assert!(watched_part(&list, "v3", Some(969), 1000) > 0.96);

        // Within END_S (30s) of end: forgotten!
        list = keep_position(&list, "v1", 3570.0, 3600.0);
        assert_eq!(resume_at(&list, "v1"), 0);
        assert_eq!(list.len(), 1);

        // Unknown length (0): still kept if >= MIN_S.
        list = keep_position(&list, "v_live", 45.2, 0.0);
        assert_eq!(resume_at(&list, "v_live"), 45);

        // Cap at RESUME_KEPT (100): oldest dropped.
        let mut big = Vec::new();
        for i in 0..105 {
            big = keep_position(&big, &format!("vid{i}"), 60.0, 3600.0);
        }
        assert_eq!(big.len(), RESUME_KEPT);
        assert_eq!(big[0].id, "vid104");
        assert_eq!(resume_at(&big, "vid0"), 0);
        assert_eq!(resume_at(&big, "vid5"), 60);
    }

    #[test]
    fn seek_track_steps_accelerates_and_clamps() {
        let mut tr = SeekTrack::new(600.0);
        assert_eq!(tr.step(1, 100.0, 1000), 110.0);
        assert_eq!(tr.step(1, 100.0, 1200), 120.0);
        // Held > SPEED_UP_MS (400ms): accelerates past 10s step.
        let after = tr.step(1, 100.0, 1500);
        assert!(after - 120.0 > 10.0, "expected acceleration, got {after}");
        assert_eq!(tr.commit(), Some(after));
        assert_eq!(tr.commit(), None);

        // Clamp to 0 on left.
        assert_eq!(tr.step(-1, 5.0, 3000), 0.0);
        assert_eq!(tr.commit(), Some(0.0));
        // Clamp to duration on right.
        assert_eq!(tr.step(1, 598.0, 4000), 600.0);
    }

    #[test]
    fn clip_quality_debug_redacts_signed_url() {
        let cq = ClipQuality {
            name: "1080p60".into(),
            width: 1920,
            height: 1080,
            fps: 60,
            source_url: "https://cdn.example/clip.mp4".into(),
            signed_url: "https://cdn.example/clip.mp4?sig=secret&token=tok".into(),
        };
        let s = format!("{cq:?}");
        assert!(!s.contains("secret") && !s.contains("tok") && s.contains("https://cdn.example/clip.mp4"));
    }
}
