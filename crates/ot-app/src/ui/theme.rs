//! LG webOS minimalism theme tokens and flat primitives (the default look, Settings › Theme).
//!
//! The look follows current webOS TV screens: dark neutral matte surfaces, restrained chrome,
//! modest corner radii, muted secondary text, and the user's accent colour (see
//! [`super::palette`]) reserved for focus, LIVE and playback state. Every helper below is one or
//! two flat `Shape` quads, which batch into a single draw call and cost far less fill than the
//! layered translucent pills they replace. When the Original theme is selected, the same helpers
//! dispatch to the liquid-glass primitives in [`super::glass`] instead (the app hands the current
//! theme and accent over on `Gfx` each frame), and the ambient orbs return. Colours live here
//! (`BG`, `SURFACE`, …); screens draw with the helpers.

use super::gfx::{alpha, rgba, Color, Gfx};
use super::glass;
use super::palette::Accent;

/// The current accent as the original glass helpers take it (carried on `Gfx` for the frame).
fn glass_accent(g: &Gfx) -> Accent {
    Accent { acc: g.theme_acc, acc2: g.theme_acc2, acc3: g.theme_acc, acc_d: g.theme_acc, fg: g.theme_fg }
}

/// Window background: near-black neutral (the clear colour on every non-player screen).
pub const BG: Color = rgba(10, 10, 12, 255);
/// Flat matte card/panel surface.
pub const SURFACE: Color = rgba(23, 23, 27, 255);
/// Raised flat surface (unfocused buttons, placeholders).
pub const SURFACE_HI: Color = rgba(40, 40, 46, 255);
/// Panel over video/artwork: near-opaque so text stays readable in one flat fill.
pub const OVERLAY: Color = rgba(24, 24, 28, 240);
/// Hairline border on flat surfaces (also the unfocused ring).
pub const BORDER: Color = rgba(255, 255, 255, 30);
/// Primary text.
pub const TEXT: Color = rgba(245, 245, 247, 255);
/// Secondary text (metadata, hints).
pub const MUTED: Color = rgba(167, 167, 177, 255);
/// LIVE / recording red (state, not decoration).
pub const LIVE: Color = rgba(235, 38, 48, 255);
/// Flat dark chip behind badges that sit on artwork.
pub const CHIP: Color = rgba(0, 0, 0, 190);
/// Unfocused keyboard-key fill.
pub const KEY_FILL: Color = rgba(255, 255, 255, 16);

/// Modest corner radius for cards/tiles (layout units).
pub const CARD_R: f32 = 12.0;
/// Modest corner radius for buttons and panels.
pub const RADIUS: f32 = 12.0;

/// A flat panel in the given colour with a 1-unit hairline border (in the Original theme, the frosted
/// liquid-glass shell in the same colour).
pub fn panel_color(g: &mut Gfx, x: f32, y: f32, w: f32, h: f32, r: f32, c: Color) {
    if g.original_theme {
        let a = glass_accent(g);
        glass::lglass_shell(g, x, y, w, h, r, c, 1.0, &a, 0.5);
    } else {
        g.rrect(x, y, w, h, r, c);
        g.ring(x, y, w, h, r, 1.0, BORDER);
    }
}

/// A flat matte panel ([`SURFACE`]).
pub fn panel(g: &mut Gfx, x: f32, y: f32, w: f32, h: f32, r: f32) {
    panel_color(g, x, y, w, h, r, SURFACE);
}

/// A flat panel for menus/prompts over video or artwork ([`OVERLAY`]).
pub fn panel_overlay(g: &mut Gfx, x: f32, y: f32, w: f32, h: f32, r: f32) {
    panel_color(g, x, y, w, h, r, OVERLAY);
}

/// A focused button: one flat accent fill, nothing layered over it (in the Original theme, the lit
/// liquid-glass accent pill).
pub fn accent_fill(g: &mut Gfx, x: f32, y: f32, w: f32, h: f32, r: f32, accent: &Accent) {
    if g.original_theme {
        glass::lglass_accent(g, x, y, w, h, r, 1.0, accent);
    } else {
        g.rrect(x, y, w, h, r, accent.acc);
    }
}

/// The thin crisp focus ring (accent, just outside the box; no glow, no shadow).
pub fn focus_ring(g: &mut Gfx, x: f32, y: f32, w: f32, h: f32, r: f32, accent: &Accent) {
    g.ring_out(x, y, w, h, r, 3.0, accent.acc);
}

/// The sliding top-menu pill: the same gentle stretch as the old elastic pill, as one flat fill
/// at `a` opacity (the pill fades in and out as menu focus comes and goes).
pub fn nav_pill(g: &mut Gfx, x: f32, y: f32, w: f32, h: f32, stretch: f32, a: f32, accent: &Accent) {
    if g.original_theme {
        glass::lglass_nav_pill(g, g.glass_tex, x, y, w, h, stretch, 0.0, a, g.now_s, accent);
        return;
    }
    let sw = w * (1.0 + 0.20 * stretch);
    let sh = h * (1.0 - 0.10 * stretch);
    let px = x + (w - sw) * 0.5;
    let py = y + (h - sh) * 0.5;
    g.rrect(px, py, sw, sh, (sh * 0.5).min(RADIUS + 4.0), alpha(accent.acc, a));
}

/// A small flat badge on artwork (LIVE, counts, durations): one fill, no border or pulse (in the Original
/// theme, the frosted glass shell).
pub fn chip(g: &mut Gfx, x: f32, y: f32, w: f32, h: f32, c: Color) {
    if g.original_theme {
        let a = glass_accent(g);
        glass::lglass_shell(g, x, y, w, h, 6.0, c, 1.0, &a, 0.5);
    } else {
        g.rrect(x, y, w, h, 6.0, c);
    }
}

/// Clean geometric magnifying-glass icon drawn with SDF primitives.
pub fn draw_search_icon(g: &mut Gfx, cx: f32, cy: f32, size: f32, col: Color) {
    let r = size * 0.34;
    let ox = cx - size * 0.08;
    let oy = cy - size * 0.08;
    g.ring(ox - r, oy - r, r * 2.0, r * 2.0, r, 3.0, col);
    // Diagonal handle via 4 tiny overlapping circles (clean anti-aliased stroke at 45 deg).
    let start = r * 0.72;
    let len = size * 0.24;
    for i in 0..=4 {
        let t = i as f32 / 4.0;
        let d = start + len * t;
        g.circle(ox + d * 0.707, oy + d * 0.707, 1.9, col);
    }
}

/// Clean geometric user silhouette icon.
pub fn draw_user_icon(g: &mut Gfx, cx: f32, cy: f32, size: f32, col: Color) {
    let hr = size * 0.20;
    g.ring(cx - hr, cy - size * 0.32, hr * 2.0, hr * 2.0, hr, 2.8, col);
    g.clip_push(cx - size * 0.42, cy + size * 0.02, size * 0.84, size * 0.36);
    g.ring(cx - size * 0.34, cy + size * 0.04, size * 0.68, size * 0.68, size * 0.34, 2.8, col);
    g.clip_pop();
}
