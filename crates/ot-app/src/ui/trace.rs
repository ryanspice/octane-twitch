//! Traced-wordmark animation: custom geometric single-stroke letterforms (T W I C H for the startup
//! ident, L O A D I N G for buffering) drawn as progressively revealed strokes, violet fading to
//! soft white. Renderer-independent geometry and timing (elapsed-time based, no frame counting):
//! the same definitions drive the standalone prototype in `tools/loading-animation/`.
//!
//! Letterforms live in a 100x140 unit box (y down), drawn as polylines per subpath; arcs are
//! sampled polylines. Progress walks subpaths in order, so letters trace like handwriting rather
//! than revealing behind a clipping rectangle.

use super::gfx::{alpha, Color, Gfx};
use std::time::Duration;

/// Twitch violet, the trace's starting colour (Original theme fallback).
pub const VIOLET: Color = 0xff91_46ff;
/// Soft white-lavender, the completed wordmark's colour (theme fg fallback).
pub const SOFT_WHITE: Color = 0xfff1_eaff;

/// Theme colours for a trace: start = theme accent, end = theme foreground.
/// The Gfx carries both (set from prefs accent), so LG Minimal/LG Minimal +/
/// Original all tint the ident and LOADING alike instead of always violet.
pub fn theme_colors(g: &Gfx) -> (Color, Color) {
    (g.theme_acc, g.theme_fg)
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
        _ => Vec::new(),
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
fn draw_progress(g: &mut Gfx, word: &str, cx: f32, cy: f32, target_w: f32, progresses: &[f64], col: Color, a: f32) {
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
        let p = progresses.get(i).copied().unwrap_or(1.0).clamp(0.0, 1.0) as f32;
        if p <= 0.0 {
            continue;
        }
        let gx = x0 + i as f32 * (GW + SPACING) * scale;
        let subs = glyph(ch);
        let total: f32 = subs.iter().flat_map(|s| s.windows(2)).map(|w| ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt()).sum();
        let mut budget = total * p;
        let mut done = false;
        for sub in &subs {
            if done {
                break;
            }
            for w in sub.windows(2) {
                if budget <= 0.0 {
                    done = true;
                    break;
                }
                let seg = ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt();
                let take = seg.min(budget);
                let (ex, ey) = if seg > 0.0 {
                    (w[0].0 + (w[1].0 - w[0].0) * take / seg, w[0].1 + (w[1].1 - w[0].1) * take / seg)
                } else {
                    w[1]
                };
                g.stroke(gx + w[0].0 * scale, y0 + w[0].1 * scale, gx + ex * scale, y0 + ey * scale, half, col);
                budget -= take;
            }
        }
        // Round cap where the pen currently rests (also dots single-point letters' ends).
        let _ = done;
    }
}

/// The completed wordmark, still (reduced motion): no tracing.
pub fn draw_static_word(g: &mut Gfx, word: &str, cx: f32, cy: f32, target_w: f32, col: Color, alpha: f32) {
    let ones: Vec<f64> = word.chars().map(|_| 1.0).collect();
    draw_progress(g, word, cx, cy, target_w, &ones, col, alpha);
}

/// Startup ident timing: letters trace sequentially (100 ms stagger, 900 ms each — the word is
/// complete at 1,400 ms for TWITCH) while the stroke transitions from the theme accent to the
/// theme foreground over the last 500 ms of the trace. The caller holds the completed word
/// until ready, then fades `alpha`.
pub fn draw_startup_word(g: &mut Gfx, cx: f32, cy: f32, target_w: f32, elapsed: Duration, alpha: f32) {
    let word = "TWITCH";
    let t = elapsed.as_millis() as f64;
    let progresses: Vec<f64> = word.chars().enumerate().map(|(i, _)| ((t - i as f64 * 100.0) / 900.0).clamp(0.0, 1.0)).collect();
    let (from, to) = theme_colors(g);
    let col = mix(from, to, ((t - 900.0) / 500.0) as f32);
    draw_progress(g, word, cx, cy, target_w, &progresses, col, alpha);
}

/// Buffering cycle (2,600 ms, seamless): letters trace in (65 ms stagger, 700 ms each), the colour
/// settles violet to soft white, the word holds, then letters erase in reverse order (410 ms each,
/// 65 ms stagger) back to nothing. `cycle` is the time since the animation became visible.
pub fn draw_buffering_word(g: &mut Gfx, cx: f32, cy: f32, target_w: f32, cycle: Duration, alpha: f32) {
    let word = "LOADING";
    let n = word.chars().count() as f64;
    let t = (cycle.as_millis() % 2600) as f64;
    let progresses: Vec<f64> = word
        .chars()
        .enumerate()
        .map(|(i, _)| {
            let trace = ((t - i as f64 * 65.0) / 700.0).clamp(0.0, 1.0);
            let erase_start = 1800.0 + (n - 1.0 - i as f64) * 65.0;
            let erase = ((t - erase_start) / 410.0).clamp(0.0, 1.0);
            trace * (1.0 - erase)
        })
        .collect();
    let (from, to) = theme_colors(g);
    let col = mix(from, to, ((t - 700.0) / 500.0) as f32);
    let edge = (t / 150.0).min(1.0) * if t > 2400.0 { ((2600.0 - t) / 200.0).clamp(0.0, 1.0) } else { 1.0 };
    draw_progress(g, word, cx, cy, target_w, &progresses, col, alpha * edge as f32);
}
