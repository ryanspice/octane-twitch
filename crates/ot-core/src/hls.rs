//! HLS playlists as Twitch serves them (live: fMP4/CMAF with one EXT-X-MAP, 2 s segments).

use std::sync::Arc;

#[derive(Debug, Clone, PartialEq)]
pub struct Variant {
    pub bandwidth: u64,
    pub width: u32,
    pub height: u32,
    pub fps: f32,
    pub codecs: String,
    /// Twitch's quality name (VIDEO="1080p60"), else "<height>p".
    pub name: String,
    pub uri: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub seq: u64,
    pub duration: f64,
    /// EXTINF title: "live" for the broadcast's own segments, something else for stitched ones.
    pub title: String,
    /// Explicit cues and timed ad ranges take precedence over a generic "live" title.
    pub ad_marker: bool,
    pub uri: String,
    /// The EXT-X-MAP line in force (fMP4 init segment), as it came.
    pub map: Option<Arc<str>>,
    pub program_date_time: Option<String>,
    pub discontinuity: bool,
}

#[derive(Debug, Clone, Default)]
pub struct MediaPlaylist {
    pub media_sequence: u64,
    pub target_duration: f64,
    pub segments: Vec<Segment>,
    pub ended: bool,
    /// Whether some DATERANGE carries the ad class.
    pub ad_daterange: bool,
}

/// Value of `name` in an attribute list (`A=1,B="x,y"`).
pub fn attr<'a>(list: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = list;
    while !rest.is_empty() {
        let eq = rest.find('=')?;
        let key = rest[..eq].trim_start_matches(',').trim();
        let after = &rest[eq + 1..];
        let (val, next) = if let Some(s) = after.strip_prefix('"') {
            let end = s.find('"')?;
            (&s[..end], &s[end + 1..])
        } else {
            let end = after.find(',').unwrap_or(after.len());
            (&after[..end], &after[end..])
        };
        if key == name {
            return Some(val);
        }
        rest = next.trim_start_matches(',');
    }
    None
}

fn resolve(base: &str, uri: &str) -> String {
    if uri.starts_with("http://") || uri.starts_with("https://") {
        return uri.to_string();
    }
    let cut = base.split(['?', '#']).next().unwrap_or(base);
    if uri.starts_with("//") {
        let scheme = cut.split_once("://").map(|(s, _)| s).unwrap_or("https");
        return format!("{scheme}:{uri}");
    }
    if uri.starts_with('/') {
        if let Some(s) = cut.find("://") {
            let host_start = s + 3;
            let origin = match cut[host_start..].find('/') {
                Some(p) => &cut[..host_start + p],
                None => cut,
            };
            return format!("{origin}{uri}");
        }
        return uri.to_string();
    }
    if let Some(s) = cut.find("://") {
        return match cut.rfind('/') {
            Some(i) if i >= s + 3 => format!("{}/{uri}", &cut[..i]),
            _ => format!("{cut}/{uri}"),
        };
    }
    match cut.rfind('/') {
        Some(i) => format!("{}/{}", &cut[..i], uri),
        None => uri.to_string(),
    }
}

/// Variants, best first (height, then fps, then bandwidth). Audio-only variants are skipped.
pub fn parse_master(text: &str, base: &str) -> Vec<Variant> {
    let mut out = Vec::new();
    let mut pending: Option<&str> = None;
    for line in text.lines() {
        let line = line.trim();
        if let Some(a) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            pending = Some(a);
        } else if let (Some(a), false) = (pending, line.is_empty() || line.starts_with('#')) {
            let (w, h) = attr(a, "RESOLUTION")
                .and_then(|r| r.split_once('x'))
                .map(|(w, h)| (w.parse().unwrap_or(0), h.parse().unwrap_or(0)))
                .unwrap_or((0, 0));
            if h > 0 {
                out.push(Variant {
                    bandwidth: attr(a, "BANDWIDTH").and_then(|b| b.parse().ok()).unwrap_or(0),
                    width: w,
                    height: h,
                    fps: attr(a, "FRAME-RATE").and_then(|f| f.parse().ok()).unwrap_or(30.0),
                    codecs: attr(a, "CODECS").unwrap_or_default().to_string(),
                    name: attr(a, "VIDEO").map(str::to_string).unwrap_or_else(|| format!("{h}p")),
                    uri: resolve(base, line),
                });
            }
            pending = None;
        }
    }
    out.sort_by(|a, b| {
        (b.height, b.fps as u32, b.bandwidth).cmp(&(a.height, a.fps as u32, a.bandwidth))
    });
    out
}

/// Of the signed-in viewer's variants, those the guest's list lacks: Twitch's 1440p (bolli high.ts extraQualities).
/// Told apart by height and frame rate, not by name: both lists call their source "chunked" (the guest's a 1080p or
/// lower H.264, the account's the 1440p HEVC). Each is named by its picture ("1440p60"). Best first.
pub fn extra_variants(guest: &[Variant], account: &[Variant]) -> Vec<Variant> {
    let fps = |v: &Variant| v.fps.round() as u32;
    account
        .iter()
        .filter(|a| !guest.iter().any(|g| g.height == a.height && fps(g) == fps(a)))
        .map(|a| Variant { name: format!("{}p{}", a.height, fps(a)), ..a.clone() })
        .collect()
}

/// The guest's variants and `extra` in one list, best first.
pub fn merged(guest: &[Variant], extra: &[Variant]) -> Vec<Variant> {
    let mut all: Vec<Variant> = guest.iter().chain(extra).cloned().collect();
    all.sort_by(|a, b| (b.height, b.fps as u32, b.bandwidth).cmp(&(a.height, a.fps as u32, a.bandwidth)));
    all
}

/// The best variant not taller than `max_height` (else the smallest one).
pub fn pick(variants: &[Variant], max_height: u32) -> Option<&Variant> {
    variants.iter().find(|v| v.height <= max_height).or(variants.last())
}

pub fn parse_media(text: &str, base: &str, ad_class: &str) -> MediaPlaylist {
    parse_media_since(text, base, ad_class, None).0
}

/// A range can be declared after the media it describes. Only compare confirmed
/// time spans, since an old ad tag can outlive the ad in a sliding playlist.
fn ad_ranges(text: &str, ad_class: &str) -> (bool, Vec<(u64, u64)>) {
    let mut seen = false;
    let mut ranges = Vec::new();
    if ad_class.is_empty() || !text.contains("#EXT-X-DATERANGE:") {
        return (seen, ranges);
    }
    for attrs in text.lines().filter_map(|l| l.trim().strip_prefix("#EXT-X-DATERANGE:")) {
        if !attr(attrs, "CLASS").is_some_and(|c| c.contains(ad_class)) {
            continue;
        }
        seen = true;
        let start = attr(attrs, "START-DATE").map_or(0, crate::favorites::parse_iso_ms);
        if start == 0 {
            continue;
        }
        let end = if let Some(end) = attr(attrs, "END-DATE") {
            crate::favorites::parse_iso_ms(end)
        } else {
            let Some(secs) = attr(attrs, "DURATION").and_then(|d| d.parse::<f64>().ok()) else { continue };
            if !secs.is_finite() || secs <= 0.0 {
                continue;
            }
            let Some(end) = start.checked_add((secs * 1000.0).round() as u64) else { continue };
            end
        };
        if end > start {
            ranges.push((start, end));
        }
    }
    (seen, ranges)
}

/// Parse playlist metadata and the requested segment tail, returning the actual edge even when
/// every segment was skipped. The caller uses that edge to detect a sequence reset and rejoin.
pub(crate) fn parse_media_since(text: &str, base: &str, ad_class: &str, next: Option<u64>) -> (MediaPlaylist, Option<u64>) {
    parse_rolling_media(text, base, ad_class, next, &mut 0.0)
}

/// The cursor's cue duration belongs at the first *new* segment. Replaying
/// overlapping segments against that duration would expire it twice.
pub(crate) fn parse_rolling_media(text: &str, base: &str, ad_class: &str, next: Option<u64>, remaining: &mut f64) -> (MediaPlaylist, Option<u64>) {
    let (ad_daterange, ranges) = ad_ranges(text, ad_class);
    let mut p = MediaPlaylist { ad_daterange, ..Default::default() };
    let mut cue = None;
    let mut clock = None;
    let mut seq = 0u64;
    let mut edge = None;
    let (mut dur, mut title) = (0.0, "");
    let mut map: Option<Arc<str>> = None;
    let mut pdt = None;
    let mut disc = false;
    for line in text.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            seq = v.parse().unwrap_or(0);
            p.media_sequence = seq;
        } else if let Some(v) = line.strip_prefix("#EXT-X-TARGETDURATION:") {
            let td: f64 = v.parse().unwrap_or(6.0);
            p.target_duration = if td.is_finite() && (0.5..=600.0).contains(&td) { td } else { 6.0 };
        } else if let Some(v) = line.strip_prefix("#EXT-X-MAP:") {
            let uri = attr(v, "URI").map(|u| resolve(base, u)).unwrap_or_default();
            map = Some(format!("#EXT-X-MAP:URI=\"{uri}\"").into());
        } else if line.starts_with("#EXT-X-PROGRAM-DATE-TIME:") {
            pdt = Some(line);
        } else if line == "#EXT-X-DISCONTINUITY" {
            disc = true;
        } else if line == "#EXT-X-ENDLIST" {
            p.ended = true;
        } else if let Some(tag) = line.strip_prefix("#EXT-X-CUE-") {
            let (kind, value) = tag.split_once(':').unwrap_or((tag, ""));
            match kind {
                "OUT" | "OUT-CONT" => {
                    let seconds = |v: &str| v.parse::<f64>().ok().filter(|v| v.is_finite() && *v >= 0.0);
                    let total = seconds(value).or_else(|| attr(value, "Duration").and_then(seconds))
                        .or_else(|| attr(value, "DURATION").and_then(seconds));
                    let elapsed = attr(value, "ElapsedTime").and_then(seconds).unwrap_or(0.0);
                    cue = Some(total.filter(|&d| d > 0.0).unwrap_or(f64::INFINITY) - elapsed);
                }
                "IN" => cue = Some(0.0),
                _ => {}
            }
        } else if let Some(v) = line.strip_prefix("#EXTINF:") {
            let (d, t) = v.split_once(',').unwrap_or((v, ""));
            let parsed: f64 = d.parse().unwrap_or(0.0);
            dur = if parsed.is_finite() && (0.0..=600.0).contains(&parsed) { parsed } else { 0.0 };
            title = t;
        } else if !line.is_empty() && !line.starts_with('#') {
            // Advance through skipped segments too. Do not carry an inferred
            // program date through a discontinuity without a fresh anchor.
            if next == Some(seq) && cue.is_none() {
                cue = Some(*remaining);
            }
            let mut ad_marker = cue.is_some_and(|left| left > 0.000_001);
            if let Some(left) = &mut cue {
                *left = (*left - dur).max(0.0);
            }
            if !ranges.is_empty() {
                if let Some(date) = pdt {
                    clock = Some(crate::favorites::parse_iso_ms(date.trim_start_matches("#EXT-X-PROGRAM-DATE-TIME:")))
                        .filter(|&ms| ms > 0);
                } else if disc {
                    clock = None;
                }
                if let Some(start) = clock {
                    let end = start.saturating_add((dur * 1000.0).round() as u64);
                    ad_marker |= ranges.iter().any(|&(a, b)| start < b && end > a);
                    clock = (end > start).then_some(end);
                }
            }
            if next.is_none_or(|next| seq >= next) {
                p.segments.push(Segment {
                    seq,
                    duration: dur,
                    title: title.to_string(),
                    ad_marker,
                    uri: resolve(base, line),
                    map: map.clone(),
                    program_date_time: pdt.map(str::to_string),
                    discontinuity: disc,
                });
            }
            dur = 0.0;
            title = "";
            pdt = None;
            disc = false;
            edge = Some(seq);
            seq = seq.saturating_add(1);
        }
    }
    // A trailing cue (including CUE-IN) can precede its media by one poll.
    if !p.segments.is_empty() || cue.is_some() && edge.is_some_and(|n| Some(n.saturating_add(1)) == next) {
        *remaining = cue.unwrap_or(0.0);
    }
    (p, edge)
}

/// A past broadcast's media playlist for the TV's player (bolli master.ts pastBroadcast): its addresses made whole
/// (it is served from the local proxy), its first date tag only, and an end when it has none. A broadcast still
/// recording has no end, and the TV's player takes it for live: a start anywhere but its edge fails ("seek
/// Failure"). True: the end was added (the broadcast still records).
pub fn past_broadcast(text: &str, base: &str) -> (String, bool) {
    let mut out = String::with_capacity(text.len() + 64);
    let (mut dated, mut ended) = (false, false);
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with("#EXT-X-PROGRAM-DATE-TIME:") {
            if dated {
                continue;
            }
            dated = true;
            out.push_str(line);
        } else if line == "#EXT-X-PLAYLIST-TYPE:EVENT" {
            out.push_str("#EXT-X-PLAYLIST-TYPE:VOD");
        } else if let Some(v) = line.strip_prefix("#EXT-X-MAP:") {
            match attr(v, "URI") {
                Some(u) => out.push_str(&line.replacen(&format!("\"{u}\""), &format!("\"{}\"", resolve(base, u)), 1)),
                None => out.push_str(line),
            }
        } else if !line.is_empty() && !line.starts_with('#') {
            out.push_str(&resolve(base, line));
        } else {
            ended |= line == "#EXT-X-ENDLIST";
            out.push_str(line);
        }
        out.push('\n');
    }
    if !ended {
        out.push_str("#EXT-X-ENDLIST\n");
    }
    (out, !ended)
}

impl Segment {
    pub fn is_ad(&self, live_title: &str) -> bool {
        self.ad_marker || self.title != live_title
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MASTER: &str = "#EXTM3U\n#EXT-X-MEDIA:TYPE=VIDEO,GROUP-ID=\"chunked\",NAME=\"1080p60\"\n\
#EXT-X-STREAM-INF:BANDWIDTH=627900,RESOLUTION=640x360,CODECS=\"avc1.4D401F,mp4a.40.2\",VIDEO=\"360p30\",FRAME-RATE=30.000\nhttps://a/360.m3u8\n\
#EXT-X-STREAM-INF:BANDWIDTH=8042999,RESOLUTION=1920x1080,CODECS=\"avc1.4D401F,mp4a.40.2\",VIDEO=\"1080p60\",FRAME-RATE=60.000\nhttps://a/1080.m3u8\n\
#EXT-X-STREAM-INF:BANDWIDTH=3322199,RESOLUTION=1280x720,CODECS=\"avc1.4D401F,mp4a.40.2\",VIDEO=\"720p60\",FRAME-RATE=60.000\nhttps://a/720.m3u8\n";

    #[test]
    fn master_sorted_and_pick() {
        let v = parse_master(MASTER, "https://a/m.m3u8");
        assert_eq!(v.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), ["1080p60", "720p60", "360p30"]);
        assert_eq!(v[0].codecs, "avc1.4D401F,mp4a.40.2");
        assert_eq!(pick(&v, 720).unwrap().name, "720p60");
        assert_eq!(pick(&v, 100).unwrap().name, "360p30");
    }

    #[test]
    fn account_adds_1440p() {
        let guest = parse_master(MASTER, "https://a/m.m3u8");
        let hevc = "#EXT-X-STREAM-INF:BANDWIDTH=12000000,RESOLUTION=2560x1440,CODECS=\"hev1.1.6.L150.90,mp4a.40.2\",VIDEO=\"chunked\",FRAME-RATE=60.000
https://b/1440.m3u8
";
        let account = parse_master(&format!("{MASTER}{hevc}"), "https://b/m.m3u8");
        let extra = extra_variants(&guest, &account);
        assert_eq!(extra.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), ["1440p60"]);
        let all = merged(&guest, &extra);
        assert_eq!(all[0].name, "1440p60");
        assert_eq!(pick(&all, 1080).unwrap().name, "1080p60");
        assert_eq!(pick(&all, 1440).unwrap().uri, "https://b/1440.m3u8");
    }

    #[test]
    fn media_with_preroll() {
        let t = "#EXTM3U\n#EXT-X-TARGETDURATION:5\n#EXT-X-MEDIA-SEQUENCE:7\n\
#EXT-X-DATERANGE:ID=\"stitched-ad-1\",CLASS=\"twitch-stitched-ad\",START-DATE=\"x\",DURATION=20.3\n\
#EXT-X-DISCONTINUITY\n#EXT-X-MAP:URI=\"https://c/init-ad.mp4\"\n#EXT-X-PROGRAM-DATE-TIME:2026-11-27T18:32:33.317Z\n\
#EXTINF:2.002,Amazon|5909\nhttps://c/ad1.mp4\n#EXT-X-DISCONTINUITY\n#EXT-X-MAP:URI=\"https://c/init.mp4\"\n#EXTINF:2.000,live\nhttps://c/s8.mp4\n";
        let p = parse_media(t, "https://c/p.m3u8", "twitch-stitched-ad");
        assert!(p.ad_daterange);
        assert_eq!(p.segments.len(), 2);
        assert_eq!((p.segments[0].seq, p.segments[1].seq), (7, 8));
        assert!(p.segments[0].is_ad("live") && !p.segments[1].is_ad("live"));
        assert!(p.segments[0].discontinuity && p.segments[1].discontinuity);
        assert_eq!(p.segments[1].map.as_deref(), Some("#EXT-X-MAP:URI=\"https://c/init.mp4\""));
    }

    #[test]
    fn explicit_cues_override_live_titles_and_survive_skipping() {
        for cue in ["#EXT-X-CUE-OUT:6", "#EXT-X-CUE-OUT-CONT:ElapsedTime=2,Duration=6"] {
            let text = format!("#EXT-X-MEDIA-SEQUENCE:10\n#EXTINF:2,live\nbefore\n{cue}\n\
#EXTINF:2,live\nad1\n#EXT-X-DISCONTINUITY\n#EXTINF:2,live\nad2\n#EXT-X-CUE-IN\n#EXTINF:2,live\nafter\n");
            let (p, edge) = parse_media_since(&text, "", "twitch-stitched-ad", Some(12));
            assert_eq!(edge, Some(13));
            assert_eq!(p.segments.len(), 2);
            assert!(p.segments[0].is_ad("live") && p.segments[0].discontinuity);
            assert!(!p.segments[1].is_ad("live"));
        }
    }

    #[test]
    fn dated_ads_cover_only_overlapping_segments_including_the_cursor_tail() {
        // A single anchor precedes the cursor. The tag appears after its media.
        for end in ["DURATION=1.75", "END-DATE=\"2026-12-11T15:00:04Z\""] {
            let text = format!("#EXT-X-PROGRAM-DATE-TIME:2026-12-11T15:00:00Z\n\
#EXTINF:2,live\nbefore\n#EXTINF:2,live\nad\n#EXTINF:2,live\nafter\n\
#EXT-X-DATERANGE:ID=\"1\",CLASS=\"twitch-stitched-ad\",START-DATE=\"2026-12-11T15:00:02.250Z\",{end}\n");
            let p = parse_media(&text, "", "twitch-stitched-ad");
            assert_eq!(p.segments.iter().map(|s| s.is_ad("live")).collect::<Vec<_>>(), [false, true, false]);
            let (tail, _) = parse_media_since(&text, "", "twitch-stitched-ad", Some(1));
            assert_eq!(tail.segments, p.segments[1..]);
        }
    }

    #[test]
    fn stale_or_incomplete_ranges_do_not_poison_clean_video() {
        let text = "#EXT-X-DATERANGE:ID=\"old\",CLASS=\"ad\",START-DATE=\"2026-12-11T14:59:58Z\",DURATION=2\n\
#EXT-X-DATERANGE:ID=\"unknown\",CLASS=\"ad\",START-DATE=\"2026-12-11T15:00:00Z\",PLANNED-DURATION=60\n\
#EXT-X-DATERANGE:ID=\"other\",CLASS=\"chapter\",START-DATE=\"2026-12-11T15:00:00Z\",DURATION=30\n\
#EXT-X-DATERANGE:ID=\"later\",CLASS=\"ad\",START-DATE=\"2026-12-11T15:00:02Z\",DURATION=30\n\
#EXT-X-PROGRAM-DATE-TIME:2026-12-11T15:00:00Z\n#EXTINF:2,live\nbefore\n\
#EXT-X-DISCONTINUITY\n#EXTINF:2,live\nnew-clock\n";
        let p = parse_media(text, "", "ad");
        assert!(p.ad_daterange);
        assert_eq!(p.segments.len(), 2);
        assert!(p.segments.iter().all(|s| !s.is_ad("live")));
    }

    #[test]
    fn attr_quoted_commas() {
        assert_eq!(attr("A=1,CODECS=\"x,y\",B=2", "B"), Some("2"));
        assert_eq!(attr("A=1,CODECS=\"x,y\",B=2", "CODECS"), Some("x,y"));
    }

    #[test]
    fn resolve_relative_and_root_urls() {
        assert_eq!(resolve("https://cdn.example/a/b/p.m3u8?x=1", "seg.ts"), "https://cdn.example/a/b/seg.ts");
        assert_eq!(resolve("https://cdn.example/a/b/p.m3u8?x=1", "/root/seg.ts"), "https://cdn.example/root/seg.ts");
        assert_eq!(resolve("https://cdn.example", "seg.ts"), "https://cdn.example/seg.ts");
        assert_eq!(resolve("https://cdn.example", "/seg.ts"), "https://cdn.example/seg.ts");
        assert_eq!(resolve("https://cdn.example/p.m3u8", "//other.example/x.ts"), "https://other.example/x.ts");
        assert_eq!(resolve("https://cdn.example/p.m3u8", "https://abs.example/y.ts"), "https://abs.example/y.ts");
    }
}

/// The stretches of a past broadcast Twitch muted for copyrighted audio (bolli player/master.ts mutedRanges: its
/// segments' addresses end in `-muted.`), as (start, end) seconds on the playlist's timeline, neighbours joined.
pub fn muted_ranges(text: &str) -> Vec<(f64, f64)> {
    let mut out: Vec<(f64, f64)> = Vec::new();
    if !text.contains("-muted.") {
        return out;
    }
    let mut start = 0.0;
    let mut dur: Option<f64> = None;
    for l in text.lines() {
        let l = l.trim();
        if let Some(d) = l.strip_prefix("#EXTINF:") {
            dur = d.split(',').next().and_then(|x| x.trim().parse().ok());
        } else if !l.is_empty() && !l.starts_with('#') {
            let Some(d) = dur.take() else { continue };
            let end = start + d;
            if l.contains("-muted.") {
                match out.last_mut() {
                    Some(last) if (last.1 - start).abs() < 1e-6 => last.1 = end,
                    _ => out.push((start, end)),
                }
            }
            start = end;
        }
    }
    out
}

#[cfg(test)]
mod muted_tests {
    #[test]
    fn muted_ranges_join_neighbours() {
        let t = "#EXTM3U\n#EXTINF:10.000,\n0.ts\n#EXTINF:10.000,\n1-muted.ts\n#EXTINF:10.000,\n2-muted.ts\n#EXTINF:5.5,\n3.ts\n#EXTINF:10.000,\n4-muted.ts\n#EXT-X-ENDLIST\n";
        assert_eq!(super::muted_ranges(t), vec![(10.0, 30.0), (35.5, 45.5)]);
        assert!(super::muted_ranges("#EXTINF:10,\n0.ts\n").is_empty());
    }

    #[test]
    fn past_broadcast_whole_addresses_and_an_end() {
        let base = "https://cdn.example/abc/chunked/index-dvr.m3u8";
        let t = "#EXTM3U\n#EXT-X-PLAYLIST-TYPE:EVENT\n#EXT-X-MAP:URI=\"init-0.mp4\"\n#EXT-X-PROGRAM-DATE-TIME:a\n#EXTINF:10.000,\n0.mp4\n#EXT-X-PROGRAM-DATE-TIME:b\n#EXTINF:10.000,\n1.mp4\n";
        let (out, recording) = super::past_broadcast(t, base);
        assert!(recording);
        assert_eq!(
            out,
            "#EXTM3U\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-MAP:URI=\"https://cdn.example/abc/chunked/init-0.mp4\"\n#EXT-X-PROGRAM-DATE-TIME:a\n#EXTINF:10.000,\nhttps://cdn.example/abc/chunked/0.mp4\n#EXTINF:10.000,\nhttps://cdn.example/abc/chunked/1.mp4\n#EXT-X-ENDLIST\n"
        );
        let (out, recording) = super::past_broadcast("#EXTINF:10,\n0.ts\n#EXT-X-ENDLIST\n", base);
        assert!(!recording);
        assert_eq!(out.matches("#EXT-X-ENDLIST").count(), 1);
    }
}
