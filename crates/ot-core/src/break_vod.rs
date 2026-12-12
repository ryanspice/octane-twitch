//! Short, independent live-style window on the current broadcast's recording.
//! The recording's clock, target duration and container can all differ from
//! live. Never insert these segments into the live timeline.

use crate::{favorites::parse_iso_ms, hls, http, twitch::Twitch, vod, vodplay};
use std::fmt::Write;
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) struct Recording {
    uri: String,
    lower: Option<String>,
    created_ms: u64,
    etag: Option<String>,
}

pub(crate) struct Window {
    pub last: u64,
    pub text: String,
    /// Expected segment cadence, bounded by the actual rolling tail.
    pub interval_ms: u64,
}

pub(crate) enum Poll {
    Advanced(Window),
    Unchanged,
}

fn current(info: &vod::LiveUpdate) -> Option<(&str, u64)> {
    let archive = info.archive.as_ref()?;
    let start = parse_iso_ms(&info.started_at);
    let created = parse_iso_ms(&archive.created_at);
    // LiveInfo lists the newest RECORDING separately from the live stream.
    // In particular it can still point to the previous stream after a restart.
    if start == 0 || created == 0 || start.abs_diff(created) > 60_000
        || archive.id.is_empty() || !archive.id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((&archive.id, created))
}

impl Recording {
    /// Report only fixed categories. Raw upstream messages may contain signed URLs.
    pub fn open(tw: &Twitch, login: &str, height: u32) -> Result<Self, &'static str> {
        use crate::gate::{classify_error, Failure};
        let info = vod::live_info(tw, login).map_err(|e| match classify_error(&e, false) {
            Failure::Network => "live_network",
            _ => "live_lookup",
        })?.ok_or("offline")?;
        let (id, created_ms) = current(&info).ok_or("no_current_recording")?;
        // As in normal VOD playback, ask as a guest first. A restricted
        // recording needs the viewer's own account to grant access.
        let resolve = |guest| {
            let token = vodplay::vod_token(tw, id, "popout", &tw.cfg.platform, guest)
                .map_err(|e| classify_error(&e, false))?;
            if vodplay::token_refuses(&token) {
                return Err(Failure::Forbidden);
            }
            let master = vodplay::vod_master_url(id, &token, false);
            let text = http::get_hls(tw.fast_agent(), &master).map_err(|e| classify_error(&e, false))?;
            Ok((master, text))
        };
        let (master, text) = match resolve(true) {
            Err(Failure::SubOnly | Failure::Forbidden) if tw.auth.is_some() => resolve(false),
            r => r,
        }.map_err(|reason| match reason {
            Failure::Forbidden | Failure::SubOnly | Failure::SignInRequired => "recording_restricted",
            Failure::Network => "recording_network",
            _ => "recording_lookup",
        })?;
        Self::select(&text, &master, height, created_ms).ok_or("no_compatible_quality")
    }

    fn select(text: &str, master: &str, height: u32, created_ms: u64) -> Option<Self> {
        let mut variants = hls::parse_master(text, master).into_iter().filter(|v|
            (1..=height.min(1080)).contains(&v.height) && v.uri.starts_with("https://")
                && (v.codecs.contains("avc1") || (v.height <= 720 && v.codecs.is_empty())));
        let best = variants.next()?;
        let lower = if best.height > 720 {
            variants.find(|v| v.height <= 720).map(|v| v.uri)
        } else { None };
        Some(Self { uri: best.uri, lower, created_ms, etag: None })
    }

    pub fn poll(&mut self, tw: &Twitch, previous: Option<u64>) -> anyhow::Result<Option<Poll>> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
        self.poll_with(&tw.cfg, now, previous, |url, tag| http::recording_hls(tw.fast_agent(), url, tag))
    }

    fn poll_with(&mut self, cfg: &crate::config::Config, now: u64, previous: Option<u64>,
                 mut fetch: impl FnMut(&str, Option<&str>) -> anyhow::Result<Option<(String, Option<String>)>>) -> anyhow::Result<Option<Poll>> {
        let mut read = |r: &mut Self| {
            // Revalidate only the last accepted edge. After a 304, error or
            // rollback force a full read so a bad validator cannot pin video.
            let tag = r.etag.take().filter(|_| previous.is_some());
            let Some((body, next)) = fetch(&r.uri, tag.as_deref())? else {
                return Ok(tag.map(|_| Poll::Unchanged));
            };
            let poll = r.window(cfg, &body, now, previous);
            if matches!(poll, Some(Poll::Advanced(_))) {
                r.etag = next;
            }
            Ok(poll)
        };
        let first = read(self);
        // Keep the proven 720p path if the HD playlist is unusable. Once
        // video starts, switching clocks or init maps in place is unsafe.
        if let Some(lower) = self.lower.take() {
            if !matches!(first, Ok(Some(_))) {
                self.uri = lower;
                return read(self);
            }
        }
        first
    }

    fn window(&self, cfg: &crate::config::Config, text: &str, now: u64, previous: Option<u64>) -> Option<Poll> {
        // Twitch's growing recordings are full EVENT playlists, starting at
        // sequence zero. Reject features the shortened playlist cannot retain.
        if !text.starts_with("#EXTM3U") || text.contains("BYTERANGE") || text.contains("#EXT-X-KEY:")
            || text.contains("#EXT-X-GAP") || text.contains("#EXT-X-SKIP:") || text.contains("#EXT-X-PLAYLIST-TYPE:VOD") {
            return None;
        }
        // A multi-hour recording has thousands of entries. Count their
        // durations without allocating a resolved URL and title for each.
        let (mut count, mut duration, mut longest) = (0u64, 0.0, 0.0f64);
        let (mut disc, mut pending_disc, mut pending_duration) = (0u64, false, None);
        for line in text.lines().map(str::trim) {
            if let Some(value) = line.strip_prefix("#EXTINF:") {
                if pending_duration.is_some() { return None; }
                let seconds = value.split(',').next()?.parse::<f64>().ok()?;
                if !seconds.is_finite() || seconds <= 0.0 { return None; }
                pending_duration = Some(seconds);
            } else if line == "#EXT-X-DISCONTINUITY" {
                pending_disc = true;
            } else if let Some(value) = line.strip_prefix("#EXT-X-DISCONTINUITY-SEQUENCE:") {
                disc = value.parse().ok()?;
            } else if line == "#EXT-X-ENDLIST" || line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:").is_some_and(|v| v.parse::<u64>() != Ok(0)) {
                return None;
            } else if !line.is_empty() && !line.starts_with('#') {
                let seconds = pending_duration.take()?;
                duration += seconds;
                longest = longest.max(seconds);
                count += 1;
                if std::mem::take(&mut pending_disc) { disc = disc.checked_add(1)?; }
            }
        }
        if count < 3 || pending_duration.is_some() { return None; }
        // VOD playlists often have no program dates. Bound the age using
        // the recording's creation time and its complete duration.
        let edge = self.created_ms.checked_add((duration * 1000.0).round() as u64)?;
        if now.saturating_sub(edge) > 90_000 || edge.saturating_sub(now) > 15_000 {
            return None;
        }
        // A cached or rolled-back EVENT cannot replace the published window.
        // Skip a second full scan and all URL allocations. No part of this
        // response is served, and the worker still enforces its stale limit.
        if previous.is_some_and(|seq| count - 1 <= seq) {
            return Some(Poll::Unchanged);
        }
        // Parse the full cue and map history but materialize only the tail.
        let first = count.saturating_sub(4);
        let (media, _) = hls::parse_media_since(text, &self.uri, &cfg.ad_class, Some(first));
        let tail = media.segments.as_slice();
        if media.ended || media.ad_daterange || media.media_sequence != 0 || tail.len() as u64 != count - first
            || !(1.0..=20.0).contains(&media.target_duration) || longest.round() > media.target_duration {
            return None;
        }
        let disc = disc.checked_sub(tail.iter().filter(|s| s.discontinuity).count() as u64)?;
        let mut text = format!("#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-TARGETDURATION:{}\n#EXT-X-MEDIA-SEQUENCE:{}\n#EXT-X-DISCONTINUITY-SEQUENCE:{disc}\n",
            media.target_duration.ceil() as u64, tail[0].seq);
        let mut map = None;
        for s in tail {
            // Empty titles are normal for recordings. Explicit markers win.
            if s.ad_marker || (!s.title.is_empty() && s.title != cfg.live_title) || !s.uri.starts_with("https://") {
                return None;
            }
            if s.discontinuity {
                text.push_str("#EXT-X-DISCONTINUITY\n");
            }
            if s.map.as_deref() != map {
                map = s.map.as_deref();
                let line = map.filter(|m| m.starts_with("#EXT-X-MAP:URI=\"https://"))?;
                writeln!(text, "{line}").ok()?;
            }
            writeln!(text, "#EXTINF:{:.3},\n{}", s.duration, s.uri).ok()?;
        }
        let mean = tail.iter().map(|s| s.duration).sum::<f64>() / tail.len() as f64;
        let interval_ms = (mean.min(media.target_duration) * 1000.0).round().clamp(1000.0, 10_000.0) as u64;
        Some(Poll::Advanced(Window { last: tail.last()?.seq, text, interval_ms }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAW: &str = "#EXTM3U\n#EXT-X-PLAYLIST-TYPE:EVENT\n#EXT-X-TARGETDURATION:10\n#EXT-X-DISCONTINUITY\n#EXTINF:10,\n0.ts\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:10,\n1.m4s\n#EXTINF:10,\n2.m4s\n#EXT-X-DISCONTINUITY\n#EXTINF:10,\n3.m4s\n#EXTINF:10,\n4.m4s\n";

    fn window(text: &str, now: u64) -> Option<Window> {
        match recording().window(&Default::default(), text, now, None)? {
            Poll::Advanced(w) => Some(w),
            Poll::Unchanged => panic!("no previous edge"),
        }
    }

    fn recording() -> Recording {
        Recording { uri: "https://cdn.test/v/index.m3u8".into(), lower: None, created_ms: 100_000, etag: None }
    }

    #[test]
    fn a_cached_recording_is_rechecked_and_unusable_tails_never_seed_a_validator() {
        let mut r = recording();
        let cfg = Default::default();
        let first = r.poll_with(&cfg, 180_000, None, |_, tag| {
            assert!(tag.is_none());
            Ok(Some((RAW.into(), Some("\"a\"".into()))))
        }).unwrap();
        assert!(matches!(first, Some(Poll::Advanced(_))));
        let cached = r.poll_with(&cfg, 181_000, Some(4), |_, tag| {
            assert_eq!(tag, Some("\"a\""));
            Ok(None)
        }).unwrap();
        assert!(matches!(cached, Some(Poll::Unchanged)));
        let bad = r.poll_with(&cfg, 182_000, Some(4), |_, tag| {
            assert!(tag.is_none());
            Ok(Some((format!("{RAW}#EXT-X-CUE-OUT:30\n#EXTINF:10,live\n5.m4s"), Some("\"b\"".into()))))
        }).unwrap();
        assert!(bad.is_none() && r.etag.is_none());
    }

    #[test]
    fn unchanged_event_never_rebuilds_a_window_and_new_edges_still_check_full_history() {
        let poll = |text: &str| recording().window(&Default::default(), text, 180_000, Some(4));
        assert!(matches!(poll(RAW), Some(Poll::Unchanged)));
        assert!(poll(&format!("{RAW}#EXT-X-ENDLIST")).is_none());
        assert!(poll(&format!("{RAW}#EXT-X-CUE-OUT:30\n#EXTINF:10,live\n5.m4s")).is_none());
        let Some(Poll::Advanced(next)) = poll(&format!("{RAW}#EXTINF:10,\n5.m4s")) else { panic!() };
        assert_eq!((next.last, next.interval_ms), (5, 10_000));
        let short = RAW.replace("#EXTINF:10,", "#EXTINF:2,");
        assert_eq!(window(&short, 120_000).unwrap().interval_ms, 2000);
    }

    #[test]
    fn recording_prefers_avc_hd_and_keeps_one_safe_startup_fallback() {
        let master = "#EXTM3U\n#EXT-X-STREAM-INF:RESOLUTION=2560x1440,CODECS=\"hvc1\"\nuhd.m3u8\n\
                      #EXT-X-STREAM-INF:RESOLUTION=1920x1080,CODECS=\"avc1.64002A,mp4a.40.2\"\nhd.m3u8\n\
                      #EXT-X-STREAM-INF:RESOLUTION=1280x720,CODECS=\"avc1.640020\"\nprior.m3u8\n";
        let select = |cap| Recording::select(master, "https://cdn.test/v/master.m3u8", cap, 100_000);
        assert!(select(480).is_none());
        assert!(select(720).unwrap().uri.ends_with("/prior.m3u8"));
        let mut r = select(1440).unwrap();
        let cfg = Default::default();
        assert!(r.uri.ends_with("/hd.m3u8"));
        let mut tries = 0;
        let result = r.poll_with(&cfg, 180_000, None, |url, tag| {
            assert!(tag.is_none());
            tries += 1;
            if url.ends_with("/hd.m3u8") { anyhow::bail!("expired variant"); }
            Ok(Some((RAW.into(), None)))
        }).unwrap();
        assert!(result.is_some() && r.uri.ends_with("/prior.m3u8"));
        assert_eq!(tries, 2);
        let mut hd = select(1080).unwrap();
        assert!(hd.poll_with(&cfg, 180_000, None, |_, _| Ok(Some((RAW.into(), None)))).unwrap().is_some());
        assert!(hd.poll_with(&cfg, 180_000, Some(4), |_, _| anyhow::bail!("temporary")).is_err());
        assert!(hd.uri.ends_with("/hd.m3u8") && hd.lower.is_none());
    }

    #[test]
    fn recording_rolls_forward_with_its_own_map_and_clock() {
        let w = window(RAW, 180_000).unwrap();
        assert_eq!(w.last, 4);
        assert!(w.text.contains("#EXT-X-MEDIA-SEQUENCE:1\n#EXT-X-DISCONTINUITY-SEQUENCE:1"));
        assert!(w.text.contains("#EXT-X-MAP:URI=\"https://cdn.test/v/init.mp4\""));
        assert!(!w.text.contains("0.ts") && !w.text.contains("ENDLIST"));
        assert_eq!(w.text.matches("#EXTINF:").count(), 4);
        assert!(w.text.contains("#EXT-X-DISCONTINUITY\n#EXTINF:10.000,\nhttps://cdn.test/v/3.m4s"));
        let w = window(&format!("{RAW}#EXTINF:10,\n5.m4s\n"), 190_000).unwrap();
        assert!(w.text.contains("#EXT-X-MEDIA-SEQUENCE:2\n"));
        assert!(w.text.contains("init.mp4"));
    }

    #[test]
    fn long_recording_retains_only_four_urls_and_respects_earlier_cue_state() {
        let mut text = String::from("#EXTM3U\n#EXT-X-TARGETDURATION:10\n#EXT-X-DISCONTINUITY-SEQUENCE:7\n");
        for i in 0..2200 {
            if i == 1700 { text.push_str("#EXT-X-DISCONTINUITY\n"); }
            writeln!(text, "#EXTINF:10,\n{i}.ts").unwrap();
        }
        let w = window(&text, 22_120_000).unwrap();
        assert_eq!(w.text.matches("https://").count(), 4);
        assert!(w.text.contains("#EXT-X-MEDIA-SEQUENCE:2196\n#EXT-X-DISCONTINUITY-SEQUENCE:8\n"));
        let ad = text.replace("2194.ts\n", "2194.ts\n#EXT-X-CUE-OUT:60\n");
        assert!(window(&ad, 22_120_000).is_none());
        let missing = text.replacen("#EXTINF:10,\n", "", 1);
        assert!(window(&missing, 22_120_000).is_none());
    }

    #[test]
    fn reject_stale_finished_unsupported_or_ad_windows() {
        assert!(window(RAW, 241_000).is_none());
        assert!(window(RAW, 110_000).is_none());
        for line in ["#EXT-X-ENDLIST", "#EXT-X-KEY:METHOD=AES-128", "#EXT-X-BYTERANGE:10",
            "#EXT-X-GAP", "#EXT-X-MEDIA-SEQUENCE:99", "#EXTINF:NaN,\n5.ts", "#EXTINF:10,stitched-ad\n5.ts",
            "#EXT-X-CUE-OUT:30\n#EXTINF:10,live\n5.ts"] {
            assert!(window(&format!("{RAW}{line}\n"), 175_000).is_none(), "{line}");
        }
    }

    #[test]
    fn a_previous_broadcast_is_never_a_fallback() {
        let mut info = vod::LiveUpdate { started_at: "2026-12-11T12:10:00Z".into(), ..Default::default() };
        assert!(current(&info).is_none());
        info.archive = Some(crate::history::Recording { id: "123".into(), created_at: "2026-12-11T12:00:05Z".into() });
        assert!(current(&info).is_none());
        info.started_at = "2026-12-11T12:00:00Z".into();
        assert_eq!(current(&info).unwrap().0, "123");
    }
}
