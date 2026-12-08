//! Cover-art dominant palette extraction and smooth dynamic accent blending, ported from
//! Stremio Origin (`src/ui/palette.c` and `src/core/app.c`, GPL-3.0).

use super::gfx::{rgba, Color};

#[derive(Debug, Clone, Copy, Default)]
pub struct Swatch {
    pub h: f32,
    pub s: f32,
    pub l: f32,
    pub n: u32,
    pub ok: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Palette {
    pub vibrant: Swatch,
    pub dark: Swatch,
    pub light: Swatch,
    pub muted: Swatch,
    pub dark_muted: Swatch,
}

/// Pure-Rust f32 sqrt (avoids pulling `libm.so.6` into `DT_NEEDED` on ARMv7 softfp).
pub fn sqrt_f32(x: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    let mut y = f32::from_bits(0x1fbd_1df5 + (x.to_bits() >> 1));
    for _ in 0..4 {
        y = 0.5 * (y + x / y);
    }
    y
}

/// Pure-Rust f32 sin (7th-order Taylor on [-PI/2, PI/2], < 1e-4 error, zero `libm` dependency).
pub fn sin_f32(mut x: f32) -> f32 {
    const PI: f32 = std::f32::consts::PI;
    const TAU: f32 = std::f32::consts::TAU;
    x -= ((x + PI) / TAU).floor() * TAU;
    if x > PI * 0.5 {
        x = PI - x;
    } else if x < -PI * 0.5 {
        x = -PI - x;
    }
    let x2 = x * x;
    x * (1.0 - x2 * (1.0 / 6.0 - x2 * (1.0 / 120.0 - x2 / 5040.0)))
}

/// Pure-Rust f32 cos.
pub fn cos_f32(x: f32) -> f32 {
    sin_f32(x + std::f32::consts::FRAC_PI_2)
}

/// Active theme accent family (matching Stremio Origin's `ACC / ACC2 / ACC3 / ACC_D / ACC_FG`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Accent {
    pub acc: Color,
    pub acc2: Color,
    pub acc3: Color,
    pub acc_d: Color,
    pub fg: Color,
}

impl Accent {
    /// The fallback where no artwork is focused (Sign In, Profile, Search): Stremio Origin's Purple, the dynamic
    /// modes' default there (not Twitch's own purple: the brand rule in AGENTS.md).
    pub fn base() -> Self {
        Self::fixed(0)
    }

    /// One of Stremio Origin's fixed accents (`app.c` `ACCENTS`, `set_accent`), `i` in `prefs::ACCENTS` order
    /// less the dynamic entry: 0 purple … 17 graphite.
    pub fn fixed(i: usize) -> Self {
        let c = FIXED[i.min(FIXED.len() - 1)];
        let o = |v: u32| 0xff00_0000 | v;
        Self { acc: o(c[0]), acc2: o(c[1]), acc3: o(c[2]), acc_d: o(c[3]), fg: fg_on(o(c[0])) }
    }

    /// Derives a rich, readable UI accent family from an artwork [`Palette`] (`app.c` `accent_of`).
    pub fn from_palette(p: &Palette) -> Option<Self> {
        let w = first_ok(p, true)?;
        let s = (w.s * 1.1).clamp(0.38, 0.92);
        let h = w.h;
        let l = w.l.clamp(0.48, 0.64);
        let acc = hsl2rgb(h, s, l);
        // Optional complementary secondary swatch (e.g. vibrant + light/dark) if hues differ enough.
        let w2 = second_ok(p, w);
        let acc2 = if let Some(b) = w2 {
            if ((b.h - h + 540.0).rem_euclid(360.0) - 180.0).abs() > 20.0 {
                hsl2rgb(b.h, (b.s * 1.1).clamp(0.38, 0.92), b.l.clamp(0.55, 0.72))
            } else {
                hsl2rgb(h, s, (l + 0.15).min(0.78))
            }
        } else {
            hsl2rgb(h, s, (l + 0.15).min(0.78))
        };
        let acc3 = hsl2rgb(h, s.min(0.9), 0.86);
        let acc_d = hsl2rgb(h, s, 0.38);
        Some(Self { acc, acc2, acc3, acc_d, fg: fg_on(acc) })
    }
}

/// Stremio Origin `app.c` `ACCENTS`: accent, second, light and deep of each fixed colour (0xRRGGBB).
const FIXED: [[u32; 4]; 18] = [
    [0x8c5cff, 0xb794ff, 0xc9b8ff, 0x5b34e6],
    [0xa855f7, 0xd8b4fe, 0xe9d5ff, 0x7e22ce],
    [0xd946ef, 0xf0abfc, 0xf5d0fe, 0xa21caf],
    [0xec4899, 0xf9a8d4, 0xfbcfe8, 0xbe185d],
    [0xf43f5e, 0xfda4af, 0xfecdd3, 0xbe123c],
    [0xef4444, 0xfca5a5, 0xfecaca, 0xb91c1c],
    [0xf97316, 0xfdba74, 0xfed7aa, 0xc2410c],
    [0xf59e0b, 0xfcd34d, 0xfde68a, 0xb45309],
    [0xeab308, 0xfde047, 0xfef08a, 0xa16207],
    [0x84cc16, 0xbef264, 0xd9f99d, 0x4d7c0f],
    [0x22c55e, 0x86efac, 0xbbf7d0, 0x15803d],
    [0x10b981, 0x6ee7b7, 0xa7f3d0, 0x047857],
    [0x14b8a6, 0x5eead4, 0xb5f5ea, 0x0f766e],
    [0x06b6d4, 0x67e8f9, 0xcffafe, 0x0e7490],
    [0x0ea5e9, 0x7dd3fc, 0xbae6fd, 0x0369a1],
    [0x3b82f6, 0x93b4ff, 0xc4d6ff, 0x1d4ed8],
    [0x6366f1, 0xa5b4fc, 0xc7d2fe, 0x4338ca],
    [0x9aa3b5, 0xd3d8e2, 0xeef0f4, 0x525a6c],
];

fn first_ok(p: &Palette, with_muted: bool) -> Option<&Swatch> {
    if p.vibrant.ok {
        return Some(&p.vibrant);
    }
    if p.light.ok {
        return Some(&p.light);
    }
    if p.dark.ok {
        return Some(&p.dark);
    }
    if with_muted {
        if p.muted.ok {
            return Some(&p.muted);
        }
        if p.dark_muted.ok {
            return Some(&p.dark_muted);
        }
    }
    None
}

fn second_ok<'a>(p: &'a Palette, first: &Swatch) -> Option<&'a Swatch> {
    for cand in [&p.light, &p.vibrant, &p.dark, &p.muted] {
        if cand.ok && (cand.h - first.h).abs() > 28.0 && cand.s >= 0.35 {
            return Some(cand);
        }
    }
    None
}

pub fn col_mix(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    let mix = |s: u32| -> u8 {
        let ca = ((a >> s) & 255) as f32;
        let cb = ((b >> s) & 255) as f32;
        (ca + (cb - ca) * t + 0.5).clamp(0.0, 255.0) as u8
    };
    rgba(mix(16), mix(8), mix(0), mix(24))
}

fn lum_of(c: Color) -> f32 {
    let ch = |s: u32| -> f32 {
        let v = ((c >> s) & 255) as f32 / 255.0;
        if v <= 0.03928 { v / 12.92 } else { let t = (v + 0.055) / 1.055; t * t * sqrt_f32(t) }
    };
    0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0)
}

/// The text/icon colour on a solid accent fill: white on saturated mid-dark accents (purple, blue,
/// red…), near-black only on clearly light ones (gold, yellow, lime…). Keyed on the accent itself —
/// the fill text sits on — not its lighter secondary.
fn fg_on(a: Color) -> Color {
    if lum_of(a) < 0.35 {
        0xffff_ffff
    } else {
        0xff14_111c
    }
}

pub fn rgb2hsl(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let (r, g, b) = (r / 255.0, g / 255.0, b / 255.0);
    let mx = r.max(g.max(b));
    let mn = r.min(g.min(b));
    let l = (mx + mn) * 0.5;
    let d = mx - mn;
    let (mut h, mut s) = (0.0, 0.0);
    if d > 0.0 {
        s = d / (1.0 - (2.0 * l - 1.0).abs()).max(1e-6);
        h = if mx == r {
            ((g - b) / d).rem_euclid(6.0)
        } else if mx == g {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        } * 60.0;
        if h < 0.0 {
            h += 360.0;
        }
    }
    (h, s.min(1.0), l)
}

pub fn hsl2rgb(h: f32, s: f32, l: f32) -> Color {
    let f = |n: f32| -> u8 {
        let k = (n + h / 30.0).rem_euclid(12.0);
        let a = s * l.min(1.0 - l);
        let v = l - a * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0);
        (v * 255.0 + 0.5).clamp(0.0, 255.0) as u8
    };
    rgba(f(0.0), f(8.0), f(4.0), 255)
}

const NBOX: usize = 19 * 6 * 2;

#[derive(Clone, Copy, Default)]
struct Bucket {
    n: u32,
    r: f64,
    g: f64,
    b: f64,
}

#[allow(clippy::too_many_arguments)]
fn pick(
    sw: &[Swatch],
    max_n: u32,
    ts: f32,
    tl: f32,
    min_s: f32,
    max_s: f32,
    min_l: f32,
    max_l: f32,
    used: &mut [bool],
) -> Swatch {
    let mut best: Option<usize> = None;
    let mut best_score = -1.0f32;
    for (j, w) in sw.iter().enumerate() {
        if used[j] || w.s < min_s || w.s > max_s || w.l < min_l || w.l > max_l {
            continue;
        }
        let sc = (1.0 - (w.s - ts).abs()) * 3.0
            + (1.0 - (w.l - tl).abs()) * 6.5
            + (w.n as f32 / max_n.max(1) as f32) * 2.2;
        if sc > best_score {
            best_score = sc;
            best = Some(j);
        }
    }
    if let Some(j) = best {
        used[j] = true;
        let mut s = sw[j];
        s.ok = true;
        s
    } else {
        Swatch::default()
    }
}

impl Palette {
    /// Extracts vibrant / dark / light / muted swatches from RGBA8 image data (`palette.c` `palette_of`).
    pub fn from_rgba(px: &[u8], w: u32, h: u32, stride: u32) -> Self {
        let stride = stride.max(1) as usize;
        let (w, h) = (w as usize, h as usize);
        let mut boxes = [Bucket::default(); NBOX];
        let mut n = 0u32;
        let mut y = 0;
        while y < h {
            let mut x = 0;
            while x < w {
                let idx = (y * w + x) * 4;
                if idx + 3 < px.len() && px[idx + 3] >= 200 {
                    let (r, g, b) = (px[idx] as f32, px[idx + 1] as f32, px[idx + 2] as f32);
                    let (hh, ss, ll) = rgb2hsl(r, g, b);
                    if (0.06..=0.97).contains(&ll) {
                        n += 1;
                        let hb = if ss < 0.12 { 18 } else { ((hh / 20.0) as usize).min(18) };
                        let lb = ((ll * 5.0) as usize).min(5);
                        let sb = if ss < 0.4 { 0 } else { 1 };
                        let bk = &mut boxes[(hb * 6 + lb) * 2 + sb];
                        bk.n += 1;
                        bk.r += r as f64;
                        bk.g += g as f64;
                        bk.b += b as f64;
                    }
                }
                x += stride;
            }
            y += stride;
        }
        let min_n = ((n as f32) * 0.006).max(2.0) as u32;
        let mut sw = Vec::with_capacity(32);
        let mut max_n = 1u32;
        for bk in &boxes {
            if bk.n < min_n {
                continue;
            }
            let (hh, ss, ll) = rgb2hsl((bk.r / bk.n as f64) as f32, (bk.g / bk.n as f64) as f32, (bk.b / bk.n as f64) as f32);
            max_n = max_n.max(bk.n);
            sw.push(Swatch { h: hh, s: ss, l: ll, n: bk.n, ok: false });
        }
        let mut used = vec![false; sw.len()];
        Palette {
            vibrant: pick(&sw, max_n, 1.0, 0.5, 0.35, 1.0, 0.3, 0.7, &mut used),
            dark: pick(&sw, max_n, 1.0, 0.26, 0.35, 1.0, 0.0, 0.45, &mut used),
            light: pick(&sw, max_n, 1.0, 0.74, 0.35, 1.0, 0.55, 1.0, &mut used),
            muted: pick(&sw, max_n, 0.3, 0.5, 0.0, 0.4, 0.3, 0.7, &mut used),
            dark_muted: pick(&sw, max_n, 0.3, 0.26, 0.0, 0.4, 0.0, 0.45, &mut used),
        }
    }
}

/// Smoothly interpolated dynamic accent state (`app.c` `set_accent` / `accent_tick`, 0.75 s fade).
pub struct AccentTheme {
    from: Accent,
    to: Accent,
    pub cur: Accent,
    t: f32,
    dur: f32,
}

impl AccentTheme {
    pub fn new() -> Self {
        let d = Accent::base();
        Self { from: d, to: d, cur: d, t: 1.0, dur: 0.75 }
    }

    pub fn set_target(&mut self, next: Accent) {
        if next.acc == self.to.acc && next.acc2 == self.to.acc2 {
            return;
        }
        self.from = self.cur;
        self.to = next;
        self.t = 0.0;
    }

    pub fn tick(&mut self, dt: f32) {
        if self.t < 1.0 {
            self.t = (self.t + dt / self.dur).min(1.0);
            let k = 1.0 - (1.0 - self.t) * (1.0 - self.t);
            self.cur = Accent {
                acc: col_mix(self.from.acc, self.to.acc, k),
                acc2: col_mix(self.from.acc2, self.to.acc2, k),
                acc3: col_mix(self.from.acc3, self.to.acc3, k),
                acc_d: col_mix(self.from.acc_d, self.to.acc_d, k),
                fg: col_mix(self.from.fg, self.to.fg, k),
            };
        }
    }
}
