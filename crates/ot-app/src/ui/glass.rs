//! Liquid Glass & frosted glass rendering primitives, ported from Stremio Origin
//! (`src/ui/glass.c` and `src/core/app.c`, GPL-3.0).
//!
//! `GlassBackdrop` keeps a small blurred offscreen copy of the current backdrop + ambient orbs so
//! every floating Liquid Glass pill (top navigation bar, clock, search button, toasts, cards) can
//! refract the real colors behind it at 60 fps with near-zero GPU cost.

use super::gfx::{alpha, rgba, Color, GLuint, Gfx, Target, Texture, H, W};
use super::orbs::Orbs;
use super::palette::{col_mix, sin_f32, Accent};

/// Maintains a lightweight 240x135 blurred backdrop FBO for Liquid Glass refraction.
pub struct GlassBackdrop {
    down: Option<Target>,
    blur_a: Option<Target>,
    blur_b: Option<Target>,
    last_tex: GLuint,
    last_acc: Color,
    last_bake_t: f32,
    broken: bool,
    pub ready: bool,
}

impl GlassBackdrop {
    pub fn new() -> Self {
        Self {
            down: None,
            blur_a: None,
            blur_b: None,
            last_tex: 0,
            last_acc: 0,
            last_bake_t: -10.0,
            broken: false,
            ready: false,
        }
    }

    pub fn tex_id(&self) -> GLuint {
        if self.ready {
            self.blur_a.as_ref().map(|t| t.tex).unwrap_or(0)
        } else {
            0
        }
    }

    /// Re-bakes the small blurred glass backdrop when the hero image or accent changes (or every
    /// ~0.25 s while orbs drift). Runs into a tiny 240x135 FBO (~0.5 ms on TV GPU).
    pub fn update(&mut self, g: &mut Gfx, hero: Option<&Texture>, orbs: &Orbs, accent: &Accent, bg: Color, now_s: f32) {
        if self.broken {
            return;
        }
        let hero_id = hero.map(|t| t.id).unwrap_or(0);
        let dirty = !self.ready || hero_id != self.last_tex || accent.acc != self.last_acc || (now_s - self.last_bake_t) > 0.25;
        if !dirty {
            return;
        }
        if self.down.is_none() {
            self.down = Target::create(480, 270);
            self.blur_a = Target::create(240, 135);
            self.blur_b = Target::create(240, 135);
            if self.down.is_none() || self.blur_a.is_none() || self.blur_b.is_none() {
                self.broken = true;
                return;
            }
        }
        let down = self.down.as_ref().unwrap();
        let ba = self.blur_a.as_ref().unwrap();
        let bb = self.blur_b.as_ref().unwrap();

        // 1. Render backdrop + vignette + ambient orbs at quarter res (480x270).
        g.target_begin(down, bg);
        if let Some(tex) = hero {
            g.image(tex, 0.0, 0.0, W, H, 0.0, alpha(0xffff_ffff, 0.88));
            g.draw_vignette(false, bg);
        }
        orbs.draw(g, 0.85, accent);
        g.target_end();

        // 2. Downsample to 240x135 (FBO textures are bottom-up, so flip v: 1..0).
        g.target_begin(ba, bg);
        g.image_uv_id(down.tex, 0.0, 0.0, W, H, 0.0, 0xffff_ffff, [0.0, 1.0, 1.0, 0.0]);
        g.target_end();

        // 3. Three widening separable Gaussian blur passes (Stremio Origin glass.c).
        for spread in [1.0f32, 1.6, 2.4] {
            g.blur_pass(bb, ba.tex, 240, 135, false, spread);
            g.blur_pass(ba, bb.tex, 240, 135, true, spread);
        }

        self.last_tex = hero_id;
        self.last_acc = accent.acc;
        self.last_bake_t = now_s;
        self.ready = true;
    }
}

/// UV rect inside the full-screen blurred FBO texture (Y-flipped because GL FBOs are bottom-up).
pub fn backdrop_uv(x: f32, y: f32, w: f32, h: f32) -> [f32; 4] {
    [x / W, 1.0 - y / H, (x + w) / W, 1.0 - (y + h) / H]
}

/// Keep this opt-in paint treatment separate from preferences and navigation.
pub const MINIMAL: bool = cfg!(feature = "lg-minimal");
pub const MINIMAL_PLUS: bool = cfg!(feature = "lg-minimal-plus");

#[allow(clippy::too_many_arguments)]
fn matte_panel(g: &mut Gfx, x: f32, y: f32, w: f32, h: f32, r: f32, k: f32) {
    let radius = r.min(12.0);
    g.rrect(x, y, w, h, radius, alpha(rgba(23, 23, 27, 255), k));
    g.ring(x, y, w, h, radius, 1.0, alpha(rgba(255, 255, 255, 38), k));
}

/// Specular top-left glint + glass rim (`glass.c` `lglass_rim`).
pub fn lglass_rim(g: &mut Gfx, x: f32, y: f32, w: f32, h: f32, r: f32, a: f32, light_at: f32) {
    if a <= 0.004 {
        return;
    }
    g.glare_at(x, y, w, h, r, -2.0, rgba(255, 255, 255, (a.min(1.0) * 255.0) as u8), light_at);
}

/// Full refractive Liquid Glass capsule/button over the live blurred backdrop (`glass.c` `lglass_liquid`).
#[allow(clippy::too_many_arguments)]
pub fn lglass_liquid(
    g: &mut Gfx,
    backdrop_tex: GLuint,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    k: f32,
    dark: f32,
    seed: i32,
    now_s: f32,
    accent: &Accent,
) {
    if k <= 0.004 {
        return;
    }
    // Bare navigation, fields, channel panels and settings rows. Keep shells
    // for dialogs and overlays where the content behind them is still visible.
    if MINIMAL_PLUS {
        return;
    }
    if MINIMAL {
        matte_panel(g, x, y, w, h, r, k);
        return;
    }
    let small = w < 300.0;
    let n = seed as f32;
    let tm = now_s * (1.0 + 0.13 * n) + 17.0 * n;
    let p = 2.39 * n;
    let su = 0.5
        + 0.4 * (0.55 * sin_f32(tm * 0.27 + p) + 0.30 * sin_f32(tm * 0.43 + 2.0 + 1.7 * p) + 0.15 * sin_f32(tm * 0.71 + 4.4 + 2.3 * p));
    let sv = 0.32 + 0.10 * sin_f32(tm * 0.33 + 1.0 + p);
    let light_at = su - 0.12;

    if backdrop_tex == 0 {
        lglass_shell(g, x, y, w, h, r, rgba(16, 15, 24, 155), k, accent, light_at);
        return;
    }
    g.shadow(x, y + 10.0, w, h, r, 34.0, rgba(0, 0, 0, (68.0 * k.min(1.0)) as u8));
    let spot_k = (if small { 0.65 } else { 1.0 }) * (80.0 / h.max(1.0)).min(1.0);
    let pull = (h * 0.48).min(30.0);
    g.liquid(backdrop_tex, x, y, w, h, r, pull, k.min(1.0), backdrop_uv(x, y, w, h), su, sv, spot_k);
    if dark > 0.004 {
        g.rrect(x, y, w, h, r, rgba(12, 11, 17, (255.0 * dark.min(1.0)) as u8));
    }
    g.rrect(x, y, w, h, r, rgba(10, 10, 18, (22.0 * k).min(56.0) as u8));
    g.rrect(x, y, w, h, r, alpha(accent.acc, 0.09 * k));
    g.rrect_v(x, y, w, h, r, rgba(255, 255, 255, (30.0 * k).min(72.0) as u8), rgba(255, 255, 255, 0));
    g.ring(x, y, w, h, r, 1.2, rgba(255, 255, 255, (42.0 * k).min(96.0) as u8));
    lglass_rim(g, x, y, w, h, r, (if small { 0.20 } else { 0.32 }) * k.min(1.4), light_at);
}

/// Frosted glass shell when no readable backdrop exists (e.g. player overlay over hardware video plane).
#[allow(clippy::too_many_arguments)]
pub fn lglass_shell(g: &mut Gfx, x: f32, y: f32, w: f32, h: f32, r: f32, body: Color, k: f32, accent: &Accent, light_at: f32) {
    if k <= 0.004 {
        return;
    }
    if MINIMAL {
        matte_panel(g, x, y, w, h, r, k);
        return;
    }
    g.shadow(x, y + h * 0.16, w, h, r, (h * 0.55).min(36.0), rgba(0, 0, 0, (72.0 * k.min(1.0)) as u8));
    if (body >> 24) > 0 {
        g.rrect(x, y, w, h, r, alpha(body, k.min(1.0)));
    }
    g.rrect(x, y, w, h, r, alpha(accent.acc, 0.09 * k.min(1.4)));
    g.rrect_v(x, y, w, h, r, rgba(255, 255, 255, (30.0 * k).min(70.0) as u8), rgba(255, 255, 255, 0));
    g.ring(x, y, w, h, r, (h * 0.10).min(4.5), rgba(176, 128, 255, (16.0 * k).min(28.0) as u8));
    g.ring(x, y, w, h, r, 1.0, rgba(255, 255, 255, (40.0 * k).min(92.0) as u8));
    lglass_rim(g, x, y, w, h, r, 0.45 * k.min(1.3), light_at);
}

/// Lit accent Liquid Glass pill (active tab indicator, focused buttons, primary CTAs — `glass.c` `lglass_accent`).
#[allow(clippy::too_many_arguments)]
pub fn lglass_accent(g: &mut Gfx, x: f32, y: f32, w: f32, h: f32, r: f32, a: f32, accent: &Accent) {
    if a <= 0.004 {
        return;
    }
    if MINIMAL {
        g.rrect(x, y, w, h, r.min(12.0), alpha(accent.acc, a));
        return;
    }
    g.shadow(x, y + h * 0.18, w, h, r, (h * 0.55).min(36.0), rgba(0, 0, 0, (72.0 * a.min(1.0)) as u8));
    g.rrect_v(x, y, w, h, r, alpha(accent.acc2, 0.92 * a), alpha(accent.acc, 0.92 * a));
    g.rrect_h(x, y, w, h, r, rgba(255, 255, 255, (44.0 * a) as u8), rgba(255, 255, 255, 0));
    g.rrect_v(x, y, w, h, r, rgba(255, 255, 255, (36.0 * a) as u8), rgba(255, 255, 255, 0));
    // Soft specular dome along top center (Stremio Origin app.c line 526).
    let rad = g.radial_tex_id();
    g.clip_push(x, y, w, h);
    g.alpha_tex_rect_id(rad, x + w * 0.15, y - h * 0.55, w * 0.70, h, rgba(255, 255, 255, (58.0 * a) as u8));
    g.clip_pop();
    g.rrect_v(x, y + h * 0.5, w, h * 0.5, r, rgba(0, 0, 0, 0), rgba(0, 0, 0, (28.0 * a) as u8));
    let rim_col = col_mix(accent.acc2, 0xffff_ffff, 0.55);
    g.ring(x, y, w, h, r, 1.5, alpha(rim_col, 0.88 * a));
    g.ring(x + 1.5, y + 1.5, w - 3.0, h - 3.0, (r - 1.5).max(0.0), 1.0, rgba(255, 255, 255, (34.0 * a) as u8));
}

/// Translucent accent pill used inside the liquid-glass top bar (refraction shows through).
#[allow(clippy::too_many_arguments)]
pub fn lglass_nav_pill(g: &mut Gfx, backdrop_tex: GLuint, x: f32, y: f32, w: f32, h: f32, stretch: f32, dir: f32, a: f32, now_s: f32, accent: &Accent) {
    if a <= 0.004 {
        return;
    }
    if MINIMAL {
        g.rrect(x, y, w, h, 10.0, alpha(rgba(62, 62, 72, 255), a));
        g.ring(x, y, w, h, 10.0, 2.5, alpha(0xffff_ffff, a));
        return;
    }
    let sw = w * (1.0 + 0.20 * stretch);
    let sh = h * (1.0 - 0.10 * stretch);
    let px = x + (w - sw) * 0.5;
    let py = y + (h - sh) * 0.5;
    let r = sh * 0.5;

    if backdrop_tex != 0 {
        let lag = (-dir * stretch * 7.0 + 1.2 * sin_f32(now_s * 0.9)) / W;
        let wob = 0.8 * sin_f32(now_s * 0.7 + 1.0) / H;
        let mut uv = backdrop_uv(px, py, sw, sh);
        uv[0] += lag;
        uv[2] += lag;
        uv[1] -= wob;
        uv[3] -= wob;
        let pull = (sh * 0.58).min(36.0) * (1.0 + 0.25 * stretch);
        g.liquid(backdrop_tex, px, py, sw, sh, r, pull, a, uv, 0.5, 0.3, 0.6);
    }
    g.rrect(px, py, sw, sh, r, rgba(14, 12, 24, (64.0 * a) as u8));
    g.rrect_v(px, py, sw, sh, r, alpha(accent.acc2, 0.68 * a), alpha(accent.acc, 0.56 * a));
    g.rrect_v(px, py, sw, sh, r, rgba(255, 255, 255, (42.0 * a) as u8), rgba(255, 255, 255, 0));
    let rad = g.radial_tex_id();
    g.clip_push(px, py, sw, sh);
    g.alpha_tex_rect_id(rad, px + sw * 0.15, py - sh * 0.60, sw * 0.70, sh, rgba(255, 255, 255, (60.0 * a) as u8));
    g.clip_pop();
    g.rrect_h(px, py, sw, sh, r, rgba(255, 255, 255, (34.0 * a) as u8), rgba(255, 255, 255, 0));
    let rim_col = col_mix(accent.acc2, 0xffff_ffff, 0.55);
    g.ring(px, py, sw, sh, r, 1.5, alpha(rim_col, 0.88 * a));
    g.ring(px + 1.5, py + 1.5, sw - 3.0, sh - 3.0, (r - 1.5).max(0.0), 1.0, rgba(255, 255, 255, (32.0 * a) as u8));
}

/// Clean geometric user silhouette icon.
pub fn draw_user_icon(g: &mut Gfx, cx: f32, cy: f32, size: f32, col: Color) {
    let hr = size * 0.20;
    g.ring(cx - hr, cy - size * 0.32, hr * 2.0, hr * 2.0, hr, 2.8, col);
    g.clip_push(cx - size * 0.42, cy + size * 0.02, size * 0.84, size * 0.36);
    g.ring(cx - size * 0.34, cy + size * 0.04, size * 0.68, size * 0.68, size * 0.34, 2.8, col);
    g.clip_pop();
}
