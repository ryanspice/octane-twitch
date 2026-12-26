//! Seven single-stroke letters for the loading overlay. Rasterize once per GL context.
//! Keep the whole word legible even when the optional accent sweep is paused.
use super::gfx::{Color, Gfx, Texture};
use super::palette::col_mix;

const WIDTH: usize = 224;
const HEIGHT: usize = 44;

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
        'I' => vec![vec![(50.0, 12.0), (50.0, 140.0)]],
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
        _ => unreachable!(),
    }
}

/// Store alpha only. For each segment, distance to the nearest point produces
/// round caps and a one-pixel antialiased edge. Overlapping strokes take max coverage.
fn mask() -> Vec<u8> {
    let mut pixels = vec![0; WIDTH * HEIGHT];
    for (i, ch) in "LOADING".chars().enumerate() {
        let map = |(x, y): (f32, f32)| (16.0 + i as f32 * 32.0 + (x - 50.0) * 0.26, 22.0 + (y - 76.0) * 0.26);
        for path in glyph(ch) {
            for pair in path.windows(2) {
                let (ax, ay) = map(pair[0]);
                let (bx, by) = map(pair[1]);
                let (dx, dy) = (bx - ax, by - ay);
                let len2 = dx * dx + dy * dy;
                if len2 <= f32::EPSILON {
                    continue;
                }
                let left = (ax.min(bx) - 2.0) as usize;
                let top = (ay.min(by) - 2.0) as usize;
                let right = ((ax.max(bx) + 2.0).ceil() as usize).min(WIDTH);
                let bottom = ((ay.max(by) + 2.0).ceil() as usize).min(HEIGHT);
                for y in top..bottom {
                    for x in left..right {
                        let (u, v) = (x as f32 + 0.5 - ax, y as f32 + 0.5 - ay);
                        let t = ((u * dx + v * dy) / len2).clamp(0.0, 1.0);
                        let d = ((u - t * dx).powi(2) + (v - t * dy).powi(2)).sqrt();
                        let alpha = ((1.9 - d).clamp(0.0, 1.0) * 255.0) as u8;
                        let p = &mut pixels[y * WIDTH + x];
                        *p = (*p).max(alpha);
                    }
                }
            }
        }
    }
    pixels
}

pub fn upload() -> Texture {
    Texture::upload(&mask(), WIDTH as i32, HEIGHT as i32, true, 1.0)
}

pub fn draw(g: &mut Gfx, word: &Texture, cx: f32, cy: f32, time_s: f32, accent: Color) {
    let (x, y) = (cx - WIDTH as f32 / 2.0, cy - HEIGHT as f32 / 2.0);
    g.alpha_tex(word, x, y, col_mix(accent, 0xffff_ffff, 0.72));
    if cfg!(feature = "loading-sweep") {
        let start = (time_s / 2.6).fract() * (WIDTH as f32 + 64.0) - 64.0;
        g.clip_push(x + start, y, 64.0, HEIGHT as f32);
        g.alpha_tex(word, x, y, col_mix(accent, 0xffff_ffff, 0.32));
        g.clip_pop();
    }
}

#[test]
fn loading_mask_has_seven_visible_letters_and_clear_edges() {
    let m = mask();
    assert_eq!(m.len(), WIDTH * HEIGHT);
    for i in 0..7 {
        assert!(m.chunks_exact(WIDTH).any(|row| row[i * 32..i * 32 + 32].contains(&255)));
    }
    assert!(m.chunks_exact(WIDTH).all(|row| row[0] == 0 && row[WIDTH - 1] == 0));
    assert!(m[..WIDTH].iter().chain(&m[m.len() - WIDTH..]).all(|&a| a == 0));
}
