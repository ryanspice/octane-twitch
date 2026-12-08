//! Text through the TV's own SDL2_ttf (as plx-native / ytnative): each (string, size, weight) is rendered once
//! into an alpha texture and kept; screens draw it tinted with `Gfx::alpha_tex`. Font: Inter (Stremio Origin's).
//! What Inter has no glyph for (Japanese, Chinese, Korean in chat and titles) is drawn with the TV's own
//! fallback font (DroidSansFallback, on every webOS) in runs, joined on one baseline.
#![allow(non_snake_case)]

use super::gfx::{Color, Gfx, Texture};
use std::borrow::Cow;
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CString};

#[repr(C)]
struct SdlColor {
    r: u8,
    g: u8,
    b: u8,
    a: u8,
}

extern "C" {
    fn TTF_Init() -> c_int;
    fn TTF_OpenFont(file: *const c_char, ptsize: c_int) -> *mut c_void;
    fn TTF_SetFontStyle(f: *mut c_void, style: c_int);
    fn TTF_SizeUTF8(f: *mut c_void, text: *const c_char, w: *mut c_int, h: *mut c_int) -> c_int;
    fn TTF_RenderUTF8_Blended(f: *mut c_void, text: *const c_char, fg: SdlColor) -> *mut c_void;
    fn TTF_GlyphIsProvided(f: *mut c_void, ch: u16) -> c_int;
    fn TTF_FontAscent(f: *mut c_void) -> c_int;
    fn SDL_FreeSurface(s: *mut c_void);
}

const TTF_STYLE_BOLD: c_int = 1;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Weight {
    Regular,
    Bold,
}

/// The TV's fonts for what Inter lacks, the first that exists.
const FALLBACKS: [&str; 3] = ["/usr/share/fonts/DroidSansFallback.ttf", "/usr/share/fonts/LG_Display_JP.ttf", "/usr/share/fonts/LG_Smart_UI_SC.ttf"];

pub struct Text {
    /// Rasterisation scale: glyphs are rendered at `px * density` and drawn back at `px` layout units,
    /// so a 3840x2160 surface (density 2) gets native-resolution glyphs instead of a blurry 1080p upscale.
    /// Fixed once at start-up from the surface size (main.rs); changing it clears every cache.
    density: f32,
    path: CString,
    fallback: Option<CString>,
    /// (size, weight, fallback font)
    fonts: HashMap<(i32, Weight, bool), *mut c_void>,
    /// Whether Inter has a character (else the fallback draws it).
    has: HashMap<char, bool>,
    cache: HashMap<(i32, Weight), HashMap<String, (Texture, u64)>>,
    cache_len: usize,
    widths: HashMap<(i32, Weight), HashMap<String, f32>>,
    widths_len: usize,
    frame: u64,
    /// Twemoji pictures for emoji in any text (ui/emoji.rs): a small loader of their own.
    emoji: super::images::Images,
}

impl Text {
    pub fn new(font_path: &str) -> anyhow::Result<Text> {
        anyhow::ensure!(unsafe { TTF_Init() } == 0, "TTF_Init failed");
        let fallback = FALLBACKS.iter().find(|p| std::path::Path::new(p).exists()).and_then(|p| CString::new(*p).ok());
        Ok(Text {
            density: 1.0,
            path: CString::new(font_path)?,
            fallback,
            fonts: HashMap::new(),
            has: HashMap::new(),
            cache: HashMap::new(),
            cache_len: 0,
            widths: HashMap::new(),
            widths_len: 0,
            frame: 0,
            emoji: super::images::Images::new(1),
        })
    }

    /// Sets the rasterisation scale (surface width / 1920, clamped to 1..=2) and drops all cached
    /// glyphs and widths, which were rasterised at the old scale. Called once, before the first draw.
    pub fn set_density(&mut self, density: f32) {
        let density = density.clamp(1.0, 2.0);
        if (density - self.density).abs() < f32::EPSILON {
            return;
        }
        self.density = density;
        self.fonts.clear();
        self.cache.clear();
        self.cache_len = 0;
        self.widths.clear();
        self.widths_len = 0;
    }

    /// A layout size as a raster size at this density.
    fn raster_px(&self, px: i32) -> i32 {
        ((px as f32 * self.density).round() as i32).max(1)
    }

    fn font_of(&mut self, px: i32, w: Weight, fb: bool) -> *mut c_void {
        if let Some(&f) = self.fonts.get(&(px, w, fb)) {
            return f;
        }
        let path = if fb {
            match &self.fallback {
                Some(p) => p.clone(),
                None => return std::ptr::null_mut(),
            }
        } else {
            self.path.clone()
        };
        let f = unsafe {
            let f = TTF_OpenFont(path.as_ptr(), px);
            if !f.is_null() && w == Weight::Bold {
                TTF_SetFontStyle(f, TTF_STYLE_BOLD);
            }
            f
        };
        self.fonts.insert((px, w, fb), f);
        f
    }

    /// `s` in runs of (text, drawn with the fallback font).
    fn runs(&mut self, s: &str) -> Vec<(String, bool)> {
        let mut out: Vec<(String, bool)> = Vec::new();
        if self.fallback.is_none() || s.is_ascii() {
            return vec![(s.to_string(), false)];
        }
        let inter = self.font_of(16, Weight::Regular, false);
        let fbf = self.font_of(16, Weight::Regular, true);
        for c in s.chars() {
            let fb = if c == ' ' || (c as u32) > 0xFFFF || inter.is_null() || fbf.is_null() {
                false
            } else {
                !*self.has.entry(c).or_insert_with(|| unsafe { TTF_GlyphIsProvided(inter, c as u16) != 0 || TTF_GlyphIsProvided(fbf, c as u16) == 0 })
            };
            match out.last_mut() {
                // a space keeps the run it is in
                Some((t, f)) if *f == fb || c == ' ' => t.push(c),
                _ => out.push((c.to_string(), fb)),
            }
        }
        out
    }

    fn size_of(&mut self, s: &str, px: i32, w: Weight, fb: bool) -> f32 {
        let f = self.font_of(px, w, fb);
        let Ok(c) = CString::new(s) else { return 0.0 };
        let (mut tw, mut th) = (0, 0);
        if f.is_null() || unsafe { TTF_SizeUTF8(f, c.as_ptr(), &mut tw, &mut th) } != 0 {
            return 0.0;
        }
        tw as f32
    }

    /// Width in layout units.
    pub fn measure(&mut self, s: &str, px: i32, w: Weight) -> f32 {
        if super::emoji::has_emoji(s) {
            return self.pieces(s, px, w).iter().map(|p| p.1).sum();
        }
        self.measure_plain(s, px, w)
    }

    fn measure_plain(&mut self, s: &str, px: i32, w: Weight) -> f32 {
        let s = displayable(s);
        if s.is_empty() {
            return 0.0;
        }
        if let Some(&width) = self.widths.get(&(px, w)).and_then(|m| m.get(s.as_ref())) {
            return width;
        }
        // Measured at the raster size, reported back in layout units (the caches key on layout `px`).
        let raster = self.raster_px(px);
        let width = (if self.fallback.is_none() || s.is_ascii() {
            self.size_of(&s, raster, w, false)
        } else {
            self.runs(&s).iter().map(|(r, fb)| self.size_of(r, raster, w, *fb)).sum::<f32>()
        }) / self.density;
        if self.widths_len >= 2000 {
            self.widths.clear();
            self.widths_len = 0;
        }
        self.widths.entry((px, w)).or_default().insert(s.into_owned(), width);
        self.widths_len += 1;
        width
    }

    /// One run as an alpha bitmap (w, h, ascent).
    fn render(&mut self, s: &str, px: i32, w: Weight, fb: bool) -> Option<(Vec<u8>, i32, i32, i32)> {
        let f = self.font_of(px, w, fb);
        let c = CString::new(s).ok()?;
        if f.is_null() || s.is_empty() {
            return None;
        }
        unsafe {
            let surf = TTF_RenderUTF8_Blended(f, c.as_ptr(), SdlColor { r: 255, g: 255, b: 255, a: 255 });
            if surf.is_null() {
                return None;
            }
            // SDL_Surface: flags, format*, w, h, pitch, pixels* (32-bit: offsets 0, 4, 8, 12, 16, 20).
            let p = surf as *const u8;
            let rd = |off: usize| *(p.add(off) as *const i32);
            let (sw, sh, pitch) = (rd(8), rd(12), rd(16));
            let pixels = *(p.add(4 + 4 * std::mem::size_of::<usize>()) as *const *const u8);
            let mut a = vec![0u8; (sw * sh) as usize];
            for y in 0..sh {
                let row = pixels.add((y * pitch) as usize);
                for x in 0..sw {
                    // ARGB8888, little endian: B G R A in memory.
                    a[(y * sw + x) as usize] = *row.add((x * 4 + 3) as usize);
                }
            }
            SDL_FreeSurface(surf);
            Some((a, sw, sh, TTF_FontAscent(f)))
        }
    }

    /// Word-wrapped lines of at most `max_w`, at most `max_lines` (the last one cut with an ellipsis).
    pub fn wrap(&mut self, s: &str, px: i32, w: Weight, max_w: f32, max_lines: usize) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        let mut cur = String::new();
        for word in s.split_whitespace() {
            let cand = if cur.is_empty() { word.to_string() } else { format!("{cur} {word}") };
            if self.measure(&cand, px, w) <= max_w || cur.is_empty() {
                cur = cand;
            } else {
                lines.push(std::mem::replace(&mut cur, word.to_string()));
                if lines.len() == max_lines {
                    break;
                }
            }
        }
        if lines.len() < max_lines && !cur.is_empty() {
            lines.push(cur);
        } else if lines.len() == max_lines {
            let last = lines.pop().unwrap_or_default();
            lines.push(self.fit(&(last + " …"), px, w, max_w));
        }
        lines
    }

    /// `s` cut with an ellipsis to fit `max_w`.
    pub fn fit(&mut self, s: &str, px: i32, w: Weight, max_w: f32) -> String {
        if self.measure(s, px, w) <= max_w {
            return s.to_string();
        }
        let chars: Vec<char> = s.chars().collect();
        let (mut lo, mut hi) = (0usize, chars.len());
        while lo < hi {
            let mid = (lo + hi + 1) / 2;
            let t: String = chars[..mid].iter().collect::<String>() + "…";
            if self.measure(&t, px, w) <= max_w {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        chars[..lo].iter().collect::<String>().trim_end().to_string() + "…"
    }

    fn texture(&mut self, s: &str, px: i32, w: Weight) -> Option<&Texture> {
        let s = displayable(s);
        if s.is_empty() {
            return None;
        }
        if self.cache.get(&(px, w)).is_some_and(|m| m.contains_key(s.as_ref())) {
            let entry = self.cache.get_mut(&(px, w)).unwrap().get_mut(s.as_ref()).unwrap();
            entry.1 = self.frame;
            return Some(&entry.0);
        }
        let raster = self.raster_px(px);
        let parts: Vec<(Vec<u8>, i32, i32, i32)> = self.runs(&s).iter().filter_map(|(r, fb)| self.render(r, raster, w, *fb)).collect();
        if parts.is_empty() {
            return None;
        }
        // Joined on one baseline.
        let asc = parts.iter().map(|p| p.3).max().unwrap_or(0);
        let tw: i32 = parts.iter().map(|p| p.1).sum();
        let th = parts.iter().map(|p| asc - p.3 + p.2).max().unwrap_or(0);
        if tw <= 0 || th <= 0 {
            return None;
        }
        let mut a = vec![0u8; (tw * th) as usize];
        let mut x0 = 0;
        for (px_a, pw, ph, pasc) in &parts {
            let dy = asc - pasc;
            for y in 0..*ph {
                let ty = y + dy;
                if ty < 0 || ty >= th {
                    continue;
                }
                let src = &px_a[(y * pw) as usize..((y + 1) * pw) as usize];
                let d = (ty * tw + x0) as usize;
                a[d..d + *pw as usize].copy_from_slice(src);
            }
            x0 += pw;
        }
        // `density` tells alpha_tex to draw the raster texture at layout size (texels / density).
        let tex = Texture::upload(&a, tw, th, true, self.density);
        let key = s.into_owned();
        let map = self.cache.entry((px, w)).or_default();
        map.insert(key.clone(), (tex, self.frame));
        self.cache_len += 1;
        Some(&map.get(&key).unwrap().0)
    }

    /// A string with emoji in pieces: each text (its edge spaces as gaps) or emoji with its width.
    fn pieces(&mut self, s: &str, px: i32, w: Weight) -> Vec<(Option<String>, f32, f32)> {
        let gap = px as f32 * 0.28;
        let em = px as f32 * 1.2;
        let mut out = Vec::new();
        for p in super::emoji::split(s) {
            match p {
                super::emoji::Piece::Text(t) => {
                    let lead = if t.starts_with(char::is_whitespace) { gap } else { 0.0 };
                    let trail = if t.ends_with(char::is_whitespace) && !t.trim().is_empty() { gap } else { 0.0 };
                    let inner = displayable(&t).into_owned();
                    let tw = if inner.is_empty() { 0.0 } else { self.measure_plain(&inner, px, w) };
                    // (a piece of spaces only is one gap)
                    let width = if inner.is_empty() { if t.is_empty() { 0.0 } else { gap } } else { lead + tw + trail };
                    out.push((None, width, lead));
                    if let Some(last) = out.last_mut() {
                        last.0 = (!inner.is_empty()).then_some(inner);
                    }
                }
                super::emoji::Piece::Emoji(u) => out.push((Some(u), em, -1.0)),
            }
        }
        out
    }

    /// Draws `s` with its top-left at (x, y); returns its width.
    pub fn draw(&mut self, g: &mut Gfx, s: &str, x: f32, y: f32, px: i32, w: Weight, c: Color) -> f32 {
        if super::emoji::has_emoji(s) {
            let mut cx = x;
            let size = px as f32 * 1.08;
            for (what, width, lead) in self.pieces(s, px, w) {
                match what {
                    // an emoji: its picture (white: drawn as it is), centred in its room on the text's line
                    Some(u) if lead < 0.0 => {
                        let dy = px as f32 * 0.14;
                        let a = (c >> 24) & 255;
                        self.emoji.draw(g, &u, cx + (width - size) / 2.0, y + dy, size, size, (a << 24) | 0x00ff_ffff);
                    }
                    Some(t) => {
                        self.draw_plain(g, &t, cx + lead, y, px, w, c);
                    }
                    None => {}
                }
                cx += width;
            }
            return cx - x;
        }
        self.draw_plain(g, s, x, y, px, w, c)
    }

    fn draw_plain(&mut self, g: &mut Gfx, s: &str, x: f32, y: f32, px: i32, w: Weight, c: Color) -> f32 {
        match self.texture(s, px, w) {
            Some(t) => {
                let tw = t.w as f32 / t.density;
                g.alpha_tex(t, x, y, c);
                tw
            }
            None => 0.0,
        }
    }

    /// Centred on cx.
    pub fn draw_centered(&mut self, g: &mut Gfx, s: &str, cx: f32, y: f32, px: i32, w: Weight, c: Color) {
        let tw = if super::emoji::has_emoji(s) {
            self.measure(s, px, w)
        } else if let Some(t) = self.texture(s, px, w) {
            t.w as f32 / t.density
        } else {
            self.measure_plain(s, px, w)
        };
        self.draw(g, s, cx - tw / 2.0, y, px, w, c);
    }

    /// Once per frame: forget strings not drawn for a while when the cache is big.
    pub fn end_frame(&mut self) {
        self.frame += 1;
        self.emoji.pump(2);
        // (at density 2 each glyph texture carries 4x the texels, so the cache is kept smaller)
        let limit = if self.density > 1.25 { 400 } else { 600 };
        if self.cache_len > limit {
            let now = self.frame;
            let mut n = 0usize;
            for m in self.cache.values_mut() {
                m.retain(|_, (_, f)| now.saturating_sub(*f) <= 120);
                n += m.len();
            }
            self.cache_len = n;
        }
    }
}

/// What Inter can draw: emoji and pictographs are left out (they drew as boxes) until an emoji font is bundled.
fn displayable(s: &str) -> Cow<'_, str> {
    if s.is_ascii()
        && !s.starts_with(char::is_whitespace)
        && !s.ends_with(char::is_whitespace)
        && !s.contains("  ")
        && !s.bytes().any(|b| matches!(b, b'\n' | b'\r' | b'\t'))
    {
        return Cow::Borrowed(s);
    }
    let out: String = s
        .chars()
        .filter(|&c| {
            let u = c as u32;
            !(u >= 0x1F000 || (0x2600..=0x27BF).contains(&u) || u == 0xFE0F || u == 0x200D || (0x2B00..=0x2BFF).contains(&u))
        })
        .collect();
    Cow::Owned(out.split_whitespace().collect::<Vec<_>>().join(" "))
}
