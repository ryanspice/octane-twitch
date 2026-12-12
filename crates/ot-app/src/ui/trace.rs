//! Traced-wordmark animation: custom geometric single-stroke letterforms (T W I C H for the startup
//! ident, L O A D I N G — or the loading channel's name — for buffering) drawn as progressively
//! revealed strokes, in the theme accent settling to the theme foreground. Renderer-independent
//! geometry and timing (elapsed-time based, no frame counting): the same definitions drive the
//! standalone prototype in `tools/loading-animation/`.
//!
//! Letterforms live in a 100x140 unit box (y down), drawn as polylines per subpath; arcs are
//! sampled polylines. Progress walks subpaths in order, so letters trace like handwriting rather
//! than revealing behind a clipping rectangle.

use super::gfx::{alpha, Color, Gfx};
use std::time::Duration;

/// Theme colours for a trace: start = theme accent, end = theme foreground.
/// The Gfx carries both (set from prefs accent), so LG Minimal/LG Minimal +/
/// Original all tint the ident and LOADING alike instead of always violet.
pub fn theme_colors(g: &Gfx) -> (Color, Color) {
    (g.theme_acc, g.theme_fg)
}

/// A channel login as a traced word: uppercased, keeping only the letters and digits a login can
/// carry (plus '_'), everything else dropped, capped at 25 characters (a login's longest).
/// Empty when nothing drawable remains — the caller falls back to LOADING.
pub fn sanitize_word(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        let up = ch.to_ascii_uppercase();
        if up.is_ascii_uppercase() || up.is_ascii_digit() || up == '_' {
            out.push(up);
            if out.len() >= 25 {
                break;
            }
        }
    }
    out
}

/// The pixel width at which `word` traces with the same cap height as LOADING traced at
/// `loading_w` (the unit total grows with the letter count, the glyph box does not), so a short
/// name is not drawn huge and a long one is not squashed small. The caller clamps it to the
/// picture it draws over.
pub fn word_width(word: &str, loading_w: f32) -> f32 {
    let units = |s: &str| {
        let n = s.chars().count() as f32;
        if n == 0.0 {
            0.0
        } else {
            n * GW + (n - 1.0) * SPACING
        }
    };
    let reference = units("LOADING");
    if reference <= 0.0 {
        loading_w
    } else {
        loading_w * units(word) / reference
    }
}

/// Glyph box: width x height in drawing units (y down).
const GW: f32 = 100.0;
const GH: f32 = 140.0;
const SPACING: f32 = 16.0;
/// Stroke width in glyph units (thin, relative to the 140-unit cap height).
const STROKE_UNITS: f32 = 5.0;

fn arc(cx: f32, cy: f32, rx: f32, ry: f32, a0: f32, a1: f32, steps: usize) -> Vec<(f32, f32)> {
    (0..=steps)
        .map(|i| {
            let a = (a0 + (a1 - a0) * i as f32 / steps as f32).to_radians();
            (cx + rx * a.cos(), cy + ry * a.sin())
        })
        .collect()
}

/// One letter's stroke subpaths in the 100x140 glyph box.
fn glyph(ch: char) -> Vec<Vec<(f32, f32)>> {
    match ch {
        'T' => vec![
            vec![(0.0, 12.0), (100.0, 12.0)],
            vec![(50.0, 12.0), (50.0, 140.0)],
        ],
        'W' => vec![vec![(2.0, 12.0), (26.0, 140.0), (50.0, 66.0), (74.0, 140.0), (98.0, 12.0)]],
        'I' => vec![vec![(50.0, 12.0), (50.0, 140.0)]],
        'C' => vec![arc(52.0, 76.0, 46.0, 64.0, -52.0, -310.0, 28)],
        'H' => vec![
            vec![(22.0, 12.0), (22.0, 140.0)],
            vec![(22.0, 76.0), (78.0, 76.0)],
            vec![(78.0, 12.0), (78.0, 140.0)],
        ],
        'L' => vec![vec![(18.0, 12.0), (18.0, 140.0), (96.0, 140.0)]],
        'O' => vec![arc(52.0, 76.0, 47.0, 65.0, -90.0, 270.0, 28)],
        'A' => vec![
            vec![(4.0, 140.0), (50.0, 12.0), (96.0, 140.0)],
            vec![(27.0, 98.0), (73.0, 98.0)],
        ],
        'D' => {
            let mut bowl = vec![(26.0, 12.0), (60.0, 12.0)];
            bowl.extend(arc(60.0, 76.0, 36.0, 64.0, -90.0, 90.0, 14));
            bowl.push((26.0, 140.0));
            vec![vec![(26.0, 12.0), (26.0, 140.0)], bowl]
        }
        'N' => vec![vec![(16.0, 140.0), (16.0, 12.0), (84.0, 140.0), (84.0, 12.0)]],
        'G' => {
            let mut pts = arc(52.0, 76.0, 46.0, 64.0, -52.0, -325.0, 28);
            pts.push((50.0, 76.0));
            vec![pts]
        }
        // The rest of A-Z, 0-9 and '_' (channel logins), in the same single-stroke style and
        // 100x140 box, so a traced channel name draws in the same hand as LOADING.
        'B' => {
            let mut top = vec![(22.0, 12.0), (60.0, 12.0)];
            top.extend(arc(60.0, 44.0, 32.0, 32.0, -90.0, 90.0, 12));
            top.push((22.0, 76.0));
            let mut bot = vec![(22.0, 76.0), (64.0, 76.0)];
            bot.extend(arc(64.0, 108.0, 30.0, 32.0, -90.0, 90.0, 12));
            bot.push((22.0, 140.0));
            vec![vec![(22.0, 12.0), (22.0, 140.0)], top, bot]
        }
        'E' => vec![
            vec![(24.0, 12.0), (24.0, 140.0)],
            vec![(24.0, 12.0), (92.0, 12.0)],
            vec![(24.0, 74.0), (78.0, 74.0)],
            vec![(24.0, 140.0), (92.0, 140.0)],
        ],
        'F' => vec![
            vec![(24.0, 12.0), (24.0, 140.0)],
            vec![(24.0, 12.0), (92.0, 12.0)],
            vec![(24.0, 74.0), (78.0, 74.0)],
        ],
        'J' => {
            let mut stem = vec![(72.0, 12.0), (72.0, 106.0)];
            stem.extend(arc(50.0, 106.0, 22.0, 34.0, 0.0, 180.0, 12));
            vec![vec![(28.0, 12.0), (90.0, 12.0)], stem]
        }
        'K' => vec![
            vec![(24.0, 12.0), (24.0, 140.0)],
            vec![(80.0, 12.0), (32.0, 72.0)],
            vec![(32.0, 72.0), (82.0, 140.0)],
        ],
        'M' => vec![vec![(14.0, 140.0), (14.0, 12.0), (50.0, 80.0), (86.0, 12.0), (86.0, 140.0)]],
        'P' => {
            let mut bowl = vec![(24.0, 12.0), (60.0, 12.0)];
            bowl.extend(arc(60.0, 44.0, 32.0, 32.0, -90.0, 90.0, 12));
            bowl.push((24.0, 76.0));
            vec![vec![(24.0, 12.0), (24.0, 140.0)], bowl]
        }
        'Q' => vec![
            arc(50.0, 74.0, 45.0, 62.0, -90.0, 270.0, 28),
            vec![(66.0, 114.0), (92.0, 140.0)],
        ],
        'R' => {
            let mut bowl = vec![(24.0, 12.0), (60.0, 12.0)];
            bowl.extend(arc(60.0, 44.0, 32.0, 32.0, -90.0, 90.0, 12));
            bowl.push((24.0, 76.0));
            vec![vec![(24.0, 12.0), (24.0, 140.0)], bowl, vec![(54.0, 76.0), (84.0, 140.0)]]
        }
        'S' => {
            let mut pts = arc(52.0, 44.0, 38.0, 32.0, -50.0, -270.0, 20);
            pts.extend(arc(52.0, 108.0, 38.0, 32.0, -90.0, 140.0, 20));
            vec![pts]
        }
        'U' => {
            let mut pts = vec![(18.0, 12.0), (18.0, 102.0)];
            pts.extend(arc(50.0, 102.0, 32.0, 38.0, 180.0, 0.0, 16));
            pts.extend([(82.0, 102.0), (82.0, 12.0)]);
            vec![pts]
        }
        'V' => vec![vec![(12.0, 12.0), (50.0, 140.0), (88.0, 12.0)]],
        'X' => vec![
            vec![(14.0, 12.0), (86.0, 140.0)],
            vec![(86.0, 12.0), (14.0, 140.0)],
        ],
        'Y' => vec![
            vec![(14.0, 12.0), (50.0, 68.0), (86.0, 12.0)],
            vec![(50.0, 68.0), (50.0, 140.0)],
        ],
        'Z' => vec![vec![(14.0, 12.0), (86.0, 12.0), (14.0, 140.0), (86.0, 140.0)]],
        '0' => vec![arc(50.0, 76.0, 40.0, 64.0, -90.0, 270.0, 28)],
        '1' => vec![
            vec![(26.0, 38.0), (50.0, 12.0), (50.0, 140.0)],
            vec![(24.0, 140.0), (76.0, 140.0)],
        ],
        '2' => {
            let mut pts = arc(52.0, 44.0, 34.0, 32.0, 180.0, 360.0, 16);
            pts.extend([(80.0, 64.0), (60.0, 82.0), (20.0, 140.0), (88.0, 140.0)]);
            vec![pts]
        }
        '3' => {
            let mut top = vec![(20.0, 12.0), (60.0, 12.0)];
            top.extend(arc(60.0, 44.0, 30.0, 32.0, -90.0, 90.0, 12));
            top.push((32.0, 76.0));
            let mut bot = vec![(32.0, 76.0), (60.0, 76.0)];
            bot.extend(arc(60.0, 108.0, 30.0, 32.0, -90.0, 90.0, 12));
            bot.push((20.0, 140.0));
            vec![top, bot]
        }
        '4' => vec![vec![(70.0, 140.0), (70.0, 12.0), (16.0, 98.0), (92.0, 98.0)]],
        '5' => {
            let mut pts = vec![(86.0, 12.0), (24.0, 12.0), (24.0, 70.0), (64.0, 70.0)];
            pts.extend(arc(60.0, 105.0, 32.0, 35.0, -90.0, 125.0, 16));
            vec![pts]
        }
        '6' => {
            let mut pts = vec![(78.0, 14.0), (48.0, 28.0), (26.0, 58.0), (22.0, 96.0)];
            pts.extend(arc(52.0, 102.0, 34.0, 38.0, 180.0, 0.0, 16));
            pts.extend([(72.0, 78.0), (52.0, 68.0)]);
            vec![pts]
        }
        '7' => vec![vec![(14.0, 12.0), (90.0, 12.0), (42.0, 140.0)]],
        '8' => vec![
            arc(50.0, 44.0, 32.0, 32.0, -90.0, 270.0, 24),
            arc(50.0, 106.0, 36.0, 34.0, -90.0, 270.0, 24),
        ],
        '9' => vec![
            arc(50.0, 48.0, 36.0, 36.0, -90.0, 270.0, 24),
            vec![(74.0, 62.0), (80.0, 98.0), (64.0, 130.0), (38.0, 138.0)],
        ],
        '_' => vec![vec![(16.0, 134.0), (84.0, 134.0)]],
        _ => Vec::new(),
    }
}

struct StrokeGlyph {
    segments: Vec<((f32, f32), (f32, f32), f32)>,
    length: f32,
}

fn strokes(ch: char) -> &'static StrokeGlyph {
    use std::sync::OnceLock;
    static CACHE: [OnceLock<StrokeGlyph>; 128] = [const { OnceLock::new() }; 128];
    CACHE[if ch.is_ascii() { ch as usize } else { 0 }].get_or_init(|| {
        let mut segments = Vec::new();
        let mut length = 0.0;
        for sub in glyph(ch) {
            for w in sub.windows(2) {
                let d = ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt();
                segments.push((w[0], w[1], d));
                length += d;
            }
        }
        StrokeGlyph { segments, length }
    })
}

#[test]
fn glyph_cache_preserves_disjoint_strokes_and_reuses_geometry() {
    for ch in "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_".chars() {
        let g = strokes(ch);
        assert!(std::ptr::eq(g, strokes(ch)));
        let path = glyph(ch);
        assert!(g.segments.iter().map(|&(a, b, _)| (a, b))
            .eq(path.iter().flat_map(|s| s.windows(2).map(|w| (w[0], w[1])))));
        assert!(g.length > 0.0);
    }
}

fn mix(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    let ch = |x: Color, y: Color, s: u32| -> u32 {
        let (x, y) = (((x >> s) & 255) as f32, ((y >> s) & 255) as f32);
        (x + (y - x) * t).round() as u32
    };
    (ch(a, b, 24) << 24) | (ch(a, b, 16) << 16) | (ch(a, b, 8) << 8) | ch(a, b, 0)
}

/// Draw `word` centred at (cx, cy) with the given pixel width, each letter traced to its progress
/// fraction (0..1 over its whole path length), in `col` at `alpha`.
fn draw_progress(g: &mut Gfx, word: &str, cx: f32, cy: f32, target_w: f32, progress: impl Fn(usize) -> f64, col: Color, a: f32) {
    let n = word.chars().count();
    if n == 0 || target_w <= 0.0 || a <= 0.0 {
        return;
    }
    let total_w = n as f32 * GW + (n - 1) as f32 * SPACING;
    let scale = target_w / total_w;
    let half = STROKE_UNITS * scale / 2.0;
    let x0 = cx - total_w * scale / 2.0;
    let y0 = cy - GH * scale / 2.0;
    let col = alpha(col, a);
    for (i, ch) in word.chars().enumerate() {
        let p = progress(i).clamp(0.0, 1.0) as f32;
        if p <= 0.0 {
            continue;
        }
        let gx = x0 + i as f32 * (GW + SPACING) * scale;
        let shape = strokes(ch);
        let mut budget = shape.length * p;
        for &(start, end, len) in &shape.segments {
            if budget <= 0.0 { break; }
            let take = len.min(budget);
            let (ex, ey) = if len > 0.0 {
                (start.0 + (end.0 - start.0) * take / len, start.1 + (end.1 - start.1) * take / len)
            } else { end };
            g.stroke(gx + start.0 * scale, y0 + start.1 * scale, gx + ex * scale, y0 + ey * scale, half, col);
            budget -= take;
        }
    }
}

/// The completed wordmark, still (reduced motion): no tracing.
pub fn draw_static_word(g: &mut Gfx, word: &str, cx: f32, cy: f32, target_w: f32, col: Color, alpha: f32) {
    draw_progress(g, word, cx, cy, target_w, |_| 1.0, col, alpha);
}

/// Startup ident timing: letters trace sequentially (100 ms stagger, 900 ms each — the word is
/// complete at 1,400 ms for TWITCH) while the stroke transitions from the theme accent to the
/// theme foreground over the last 500 ms of the trace. The caller holds the completed word
/// until ready, then fades `alpha`.
pub fn draw_startup_word(g: &mut Gfx, cx: f32, cy: f32, target_w: f32, elapsed: Duration, alpha: f32) {
    let word = "TWITCH";
    let t = elapsed.as_millis() as f64;
    let progress = |i: usize| ((t - i as f64 * 100.0) / 900.0).clamp(0.0, 1.0);
    let (from, to) = theme_colors(g);
    let col = mix(from, to, ((t - 900.0) / 500.0) as f32);
    draw_progress(g, word, cx, cy, target_w, progress, col, alpha);
}

/// Buffering cycle (seamless): letters trace in (65 ms stagger, 700 ms each), the colour settles
/// from the theme accent to the theme foreground, the word holds, then letters erase in reverse
/// order (410 ms each, 65 ms stagger) back to nothing. `cycle` is the time since the animation
/// became visible. A word longer than LOADING stretches the cycle (erase base and length grow
/// with the trace) so every letter still draws complete before any erases; LOADING itself keeps
/// the original 2,600 ms cycle exactly.
pub fn draw_buffering_word(g: &mut Gfx, word: &str, cx: f32, cy: f32, target_w: f32, cycle: Duration, alpha: f32) {
    let n = word.chars().count() as f64;
    if n == 0.0 {
        return;
    }
    let trace_end = (n - 1.0) * 65.0 + 700.0;
    let erase_base = 1800.0f64.max(trace_end + 400.0);
    let cycle_len = erase_base + (n - 1.0) * 65.0 + 410.0;
    let t = (cycle.as_millis() as f64) % cycle_len;
    let progress = |i: usize| {
        let trace = ((t - i as f64 * 65.0) / 700.0).clamp(0.0, 1.0);
        let erase_start = erase_base + (n - 1.0 - i as f64) * 65.0;
        let erase = ((t - erase_start) / 410.0).clamp(0.0, 1.0);
        trace * (1.0 - erase)
    };
    let (from, to) = theme_colors(g);
    let col = mix(from, to, ((t - 700.0) / 500.0) as f32);
    let fade_out_from = cycle_len - 200.0;
    let edge = (t / 150.0).min(1.0) * if t > fade_out_from { ((cycle_len - t) / 200.0).clamp(0.0, 1.0) } else { 1.0 };
    draw_progress(g, word, cx, cy, target_w, progress, col, alpha * edge as f32);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_letter_digit_and_underscore_has_a_glyph() {
        for ch in ('A'..='Z').chain('0'..='9').chain(['_']) {
            let subs = glyph(ch);
            assert!(!subs.is_empty(), "{ch} has no glyph");
            assert!(subs.iter().all(|s| s.len() >= 2), "{ch} glyph has a degenerate subpath");
        }
    }

    #[test]
    fn sanitize_upcases_keeps_login_charset_and_caps() {
        assert_eq!(sanitize_word("theburntpeanut"), "THEBURNTPEANUT");
        assert_eq!(sanitize_word("xqc_ow!2"), "XQC_OW2");
        assert_eq!(sanitize_word("héllo→"), "HLLO");
        assert_eq!(sanitize_word("!!!"), "");
        assert_eq!(sanitize_word(""), "");
        assert_eq!(sanitize_word(&"a".repeat(40)).len(), 25);
    }

    #[test]
    fn word_width_keeps_loading_cap_height() {
        // LOADING at its own width is unchanged; the unit total scales with the letter count
        // (100 per letter + 16 spacing), so heights match at any width derived from it.
        assert_eq!(word_width("LOADING", 180.0), 180.0);
        let short = word_width("XQC", 180.0);
        assert!((short - 180.0 * 332.0 / 796.0).abs() < 0.01, "{short}");
        assert!(word_width("THEBURNTPEANUT", 180.0) > word_width("LOADING", 180.0));
    }
}
