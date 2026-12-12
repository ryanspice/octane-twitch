//! Text through the TV's own SDL2_ttf (as plx-native / ytnative): each (string, size, weight) is rendered once
//! into an alpha texture and kept; screens draw it tinted with `Gfx::alpha_tex`. Font: Inter (Stremio Origin's).
//! What Inter has no glyph for (Japanese, Chinese, Korean in chat and titles) is drawn with the TV's own
//! fallback font (DroidSansFallback, on every webOS) in runs, joined on one baseline.
#![allow(non_snake_case)]

use super::gfx::{Color, Gfx, Texture};
use std::borrow::Cow;
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CString};
use std::time::{Duration, Instant};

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

// Cache final layouts, never binary-search or word-wrap probes. Keep the previous
// batch on rotation so a new tile doesn't cause a full screen of cache misses.
type LayoutKey = (i32, Weight, u32, usize); // layout pixels, weight, exact width bits, line count
type Layouts<T> = HashMap<LayoutKey, HashMap<String, T>>;

#[derive(Default)]
struct LayoutCache<T> {
    recent: Layouts<T>,
    previous: Layouts<T>,
    count: usize,
}

impl<T: Clone> LayoutCache<T> {
    const BATCH: usize = 128;

    fn get_or_make(&mut self, key: LayoutKey, s: &str, make: impl FnOnce() -> T) -> T {
        // Don't retain arbitrarily large descriptions.
        if s.len() > 2048 {
            return make();
        }
        for batch in [&self.recent, &self.previous] {
            if let Some(value) = batch.get(&key).and_then(|bucket| bucket.get(s)) {
                return value.clone();
            }
        }
        let value = make();
        if self.count == Self::BATCH {
            self.previous = std::mem::take(&mut self.recent);
            self.count = 0;
        }
        self.recent.entry(key).or_default().insert(s.to_owned(), value.clone());
        self.count += 1;
        value
    }
}

#[derive(Default)]
struct WidthCache {
    buckets: HashMap<(i32, Weight), HashMap<String, (f32, u64)>>,
    len: usize,
    clock: u64,
}

impl WidthCache {
    const MAX: usize = 2000;

    fn get(&mut self, key: (i32, Weight), text: &str) -> Option<f32> {
        let (width, stamp) = self.buckets.get_mut(&key)?.get_mut(text)?;
        self.clock += 1;
        *stamp = self.clock;
        Some(*width)
    }

    fn insert(&mut self, key: (i32, Weight), text: String, width: f32) {
        if self.len >= Self::MAX {
            // A busy chat can fill a single size. Evict its cold words in
            // batches while keeping hot measurements across all sizes.
            let mut ages = Vec::with_capacity(self.len);
            for bucket in self.buckets.values() {
                ages.extend(bucket.values().map(|&(_, stamp)| stamp));
            }
            let cutoff = *ages.select_nth_unstable(Self::MAX / 4).1;
            self.buckets.retain(|_, bucket| {
                let before = bucket.len();
                bucket.retain(|_, (_, stamp)| *stamp >= cutoff);
                self.len -= before - bucket.len();
                !bucket.is_empty()
            });
        }
        self.clock += 1;
        if self.buckets.entry(key).or_default().insert(text, (width, self.clock)).is_none() {
            self.len += 1;
        }
    }
}

/// Alpha masks can range from a chat word to a full-width 4K title. Keep
/// bytes as well as counts, and expire cold masks even below both limits.
struct AlphaCache<T> {
    buckets: HashMap<(i32, Weight), HashMap<String, Mask<T>>>,
    count: usize,
    bytes: usize,
    frame: Instant,
    last_trim: Instant,
}

struct Mask<T> {
    texture: T,
    bytes: usize,
    used: Instant,
}

impl<T> AlphaCache<T> {
    fn new() -> Self {
        let frame = Instant::now();
        Self { buckets: HashMap::new(), count: 0, bytes: 0, frame, last_trim: frame }
    }

    fn get_or_render(&mut self, key: (i32, Weight), s: Cow<'_, str>,
                     render: impl FnOnce(&str) -> Option<(T, usize)>) -> Option<&T> {
        let bucket = self.buckets.entry(key).or_default();
        if bucket.contains_key(s.as_ref()) {
            let mask = bucket.get_mut(s.as_ref()).unwrap();
            mask.used = self.frame;
            return Some(&mask.texture);
        }
        let (texture, bytes) = render(&s)?;
        self.count += 1;
        self.bytes += bytes;
        let mask = bucket.entry(s.into_owned()).or_insert(Mask { texture, bytes, used: self.frame });
        Some(&mask.texture)
    }

    fn end_frame(&mut self, density: f32, now: Instant) {
        // One clock read per frame, independent of swap rate. Use the same
        // timestamp as this frame's draws, even after a lengthy background stay.
        let frame = std::mem::replace(&mut self.frame, now);
        let (count_limit, byte_limit) = if density > 1.25 {
            (400, 8 * 1024 * 1024)
        } else {
            (600, 4 * 1024 * 1024)
        };
        // Soft budgets: never evict visible text to satisfy a byte limit.
        // A sweep every retention interval bounds the lifetime of cold masks
        // to two intervals without scanning the entire cache on every frame.
        let keep = if self.count > count_limit || self.bytes > byte_limit {
            Duration::from_millis(500)
        } else {
            Duration::from_secs(8)
        };
        if self.count == 0 || frame.duration_since(self.last_trim) < keep {
            return;
        }
        self.last_trim = frame;
        self.buckets.retain(|_, bucket| {
            bucket.retain(|_, mask| {
                if frame.duration_since(mask.used) < keep {
                    return true;
                }
                self.count -= 1;
                self.bytes -= mask.bytes;
                false
            });
            !bucket.is_empty()
        });
    }
}

struct Fonts {
    /// Rasterisation scale: glyphs are rendered at `px * density` and drawn back at `px` layout units,
    /// so a 3840x2160 surface (density 2) gets native-resolution glyphs instead of a blurry 1080p upscale.
    /// Fixed once at start-up from the surface size (main.rs); changing it clears every cache.
    density: f32,
    path: CString,
    fallback: Option<CString>,
    /// (size, weight, fallback font)
    handles: HashMap<(i32, Weight, bool), *mut c_void>,
    /// Whether Inter has a character (else the fallback draws it).
    has: HashMap<char, bool>,
    widths: WidthCache,
}

pub struct Text {
    fonts: Fonts,
    fitted: LayoutCache<String>,
    wrapped: LayoutCache<Vec<String>>,
    cache: AlphaCache<Texture>,
    /// Twemoji pictures for emoji in any text (ui/emoji.rs): a small loader of their own.
    emoji: super::images::Images,
}

impl Text {
    pub fn new(font_path: &str) -> anyhow::Result<Text> {
        anyhow::ensure!(unsafe { TTF_Init() } == 0, "TTF_Init failed");
        let fallback = FALLBACKS.iter().find(|p| std::path::Path::new(p).exists()).and_then(|p| CString::new(*p).ok());
        Ok(Text {
            fonts: Fonts {
                density: 1.0,
                path: CString::new(font_path)?,
                fallback,
                handles: HashMap::new(),
                has: HashMap::new(),
                widths: WidthCache::default(),
            },
            fitted: LayoutCache::default(),
            wrapped: LayoutCache::default(),
            cache: AlphaCache::new(),
            emoji: super::images::Images::new(1),
        })
    }

    /// Sets the rasterisation scale (surface width / 1920, clamped to 1..=2) and drops all cached
    /// glyphs and widths, which were rasterised at the old scale. Called once, before the first draw.
    pub fn set_density(&mut self, density: f32) {
        let density = density.clamp(1.0, 2.0);
        if (density - self.fonts.density).abs() < f32::EPSILON {
            return;
        }
        self.fonts.density = density;
        self.fonts.handles.clear();
        self.fitted = LayoutCache::default();
        self.wrapped = LayoutCache::default();
        self.cache = AlphaCache::new();
        self.fonts.widths = WidthCache::default();
    }

    /// GL_ALPHA texture count and payload bytes. Driver padding and the
    /// separate Twemoji image loader are outside this measurement.
    pub fn cache_stats(&self) -> (usize, usize) {
        (self.cache.count, self.cache.bytes)
    }

    /// Width in layout units.
    pub fn measure(&mut self, s: &str, px: i32, w: Weight) -> f32 {
        self.fonts.measure(s, px, w, true)
    }
}

impl Fonts {
    /// A layout size as a raster size at this density.
    fn raster_px(&self, px: i32) -> i32 {
        ((px as f32 * self.density).round() as i32).max(1)
    }

    fn font_of(&mut self, px: i32, w: Weight, fb: bool) -> *mut c_void {
        if let Some(&f) = self.handles.get(&(px, w, fb)) {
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
        self.handles.insert((px, w, fb), f);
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

    /// Fit and wrap probes use the same emoji advances and spacing as the draw path,
    /// without inserting temporary prefixes into the persistent width cache.
    fn measure(&mut self, s: &str, px: i32, w: Weight, insert: bool) -> f32 {
        measure_text(s, px, |t| self.measure_inner(t, px, w, insert))
    }

    fn measure_inner(&mut self, s: &str, px: i32, w: Weight, insert: bool) -> f32 {
        let s = displayable(s);
        if s.is_empty() {
            return 0.0;
        }
        if let Some(width) = self.widths.get((px, w), s.as_ref()) {
            return width;
        }
        // Measured at the raster size, reported back in layout units (the caches key on layout `px`).
        let raster = self.raster_px(px);
        let width = (if self.fallback.is_none() || s.is_ascii() {
            self.size_of(&s, raster, w, false)
        } else {
            self.runs(&s).iter().map(|(r, fb)| self.size_of(r, raster, w, *fb)).sum::<f32>()
        }) / self.density;
        if insert {
            self.widths.insert((px, w), s.into_owned(), width);
        }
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
}

fn measure_text(s: &str, px: i32, mut plain: impl FnMut(&str) -> f32) -> f32 {
    if super::emoji::has_emoji(s) {
        pieces(s, px, plain).iter().map(|p| p.1).sum()
    } else {
        plain(s)
    }
}

fn wrap_text(s: &str, max_w: f32, max_lines: usize, mut measure: impl FnMut(&str) -> f32) -> Vec<String> {
    let mut lines = Vec::new();
    if max_lines == 0 {
        return lines;
    }
    let mut cur = String::new();
    for word in s.split_whitespace() {
        let cand = if cur.is_empty() { word.to_string() } else { format!("{cur} {word}") };
        if cur.is_empty() || measure(&cand) <= max_w {
            cur = cand;
        } else if lines.len() + 1 == max_lines {
            lines.push(fit_text(&(cur + " …"), max_w, measure));
            return lines;
        } else {
            lines.push(fit_text(&cur, max_w, &mut measure));
            cur = word.to_string();
        }
    }
    if !cur.is_empty() {
        lines.push(fit_text(&cur, max_w, measure));
    }
    lines
}

fn fit_text(s: &str, max_w: f32, mut measure: impl FnMut(&str) -> f32) -> String {
    if measure(s) <= max_w {
        return s.to_string();
    }
    if measure("…") > max_w {
        return String::new();
    }
    // Only cut between complete pictures, including joined emoji, modifiers and paired flags.
    let mut cuts = vec![0];
    let mut regional = false;
    let mut joined = false;
    for (i, c) in s.char_indices() {
        let flag = ('\u{1f1e6}'..='\u{1f1ff}').contains(&c);
        let modifier = matches!(c, '\u{fe0f}' | '\u{200d}' | '\u{20e3}' | '\u{1f3fb}'..='\u{1f3ff}');
        if i > 0 && !joined && !modifier && !(flag && regional) {
            cuts.push(i);
        }
        regional = flag && !regional;
        joined = c == '\u{200d}';
    }
    let (mut lo, mut hi) = (0, cuts.len() - 1);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if measure(&format!("{}…", &s[..cuts[mid]])) <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    format!("{}…", s[..cuts[lo]].trim_end())
}

impl Text {
    /// Word-wrapped lines of at most `max_w`, at most `max_lines` (the last one cut with an ellipsis).
    pub fn wrap(&mut self, s: &str, px: i32, w: Weight, max_w: f32, max_lines: usize) -> Vec<String> {
        self.wrapped.get_or_make((px, w, max_w.to_bits(), max_lines), s, || {
            wrap_text(s, max_w, max_lines, |t| self.fonts.measure(t, px, w, false))
        })
    }

    /// `s` cut with an ellipsis to fit `max_w`.
    pub fn fit(&mut self, s: &str, px: i32, w: Weight, max_w: f32) -> String {
        self.fitted.get_or_make((px, w, max_w.to_bits(), 1), s, || {
            fit_text(s, max_w, |t| self.fonts.measure(t, px, w, false))
        })
    }

    fn texture(&mut self, s: &str, px: i32, w: Weight) -> Option<&Texture> {
        let s = displayable(s);
        if s.is_empty() {
            return None;
        }
        self.cache.get_or_render((px, w), s, |s| {
            let raster = self.fonts.raster_px(px);
            let (a, tw, th) = if s.is_ascii() || self.fonts.fallback.is_none() {
                let (pixels, width, height, _) = self.fonts.render(s, raster, w, false)?;
                (pixels, width, height)
            } else {
                let parts = self.fonts.runs(s).iter().filter_map(|(r, fb)| self.fonts.render(r, raster, w, *fb)).collect();
                Self::join_runs(parts)?
            };
            if tw <= 0 || th <= 0 { return None; }
            Some((Texture::upload(&a, tw, th, true, self.fonts.density), a.len()))
        })
    }

    fn join_runs(mut parts: Vec<(Vec<u8>, i32, i32, i32)>) -> Option<(Vec<u8>, i32, i32)> {
        if parts.len() <= 1 {
            return parts.pop().map(|(a, w, h, _)| (a, w, h));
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
        Some((a, tw, th))
    }

    /// Draws `s` with its top-left at (x, y); returns its width.
    pub fn draw(&mut self, g: &mut Gfx, s: &str, x: f32, y: f32, px: i32, w: Weight, c: Color) -> f32 {
        if super::emoji::has_emoji(s) {
            let mut cx = x;
            let size = px as f32 * 1.08;
            for (what, width, lead) in pieces(s, px, |t| self.fonts.measure_inner(t, px, w, true)) {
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
            self.fonts.measure_inner(s, px, w, true)
        };
        self.draw(g, s, cx - tw / 2.0, y, px, w, c);
    }

    /// Once per rendered frame, after the final batch has been flushed.
    pub fn end_frame(&mut self) {
        self.emoji.pump(2);
        self.cache.end_frame(self.fonts.density, Instant::now());
    }
}

/// Text and emoji advances shared by drawing and all width probes.
fn pieces(s: &str, px: i32, mut plain: impl FnMut(&str) -> f32) -> Vec<(Option<String>, f32, f32)> {
    let gap = px as f32 * 0.28;
    let em = px as f32 * 1.2;
    let mut out = Vec::new();
    for p in super::emoji::split(s) {
        match p {
            super::emoji::Piece::Text(t) => {
                let lead = if t.starts_with(char::is_whitespace) { gap } else { 0.0 };
                let trail = if t.ends_with(char::is_whitespace) && !t.trim().is_empty() { gap } else { 0.0 };
                let inner = displayable(&t).into_owned();
                let width = if inner.is_empty() { gap } else { lead + plain(&inner) + trail };
                out.push(((!inner.is_empty()).then_some(inner), width, lead));
            }
            super::emoji::Piece::Emoji(u) => out.push((Some(u), em, -1.0)),
        }
    }
    out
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cold_titles_expire_below_the_limits_while_live_text_stays_cached() {
        let mut cache = AlphaCache::new();
        let start = cache.frame;
        let label = (22, Weight::Regular);
        let title = (46, Weight::Bold);
        cache.get_or_render(title, "old channel".into(), |_| Some((1, 72_000)));
        cache.get_or_render(label, "chat".into(), |_| Some((2, 2_400)));
        assert_eq!(cache.get_or_render(label, "failed".into(), |_| None), None);
        assert_eq!((cache.count, cache.bytes), (2, 74_400));

        // Low swap rates must not extend retention to hundreds of seconds.
        let later = start + Duration::from_secs(8);
        cache.end_frame(1.0, later);
        assert_eq!(cache.last_trim, start);
        assert_eq!(cache.get_or_render(label, "chat".into(), |_| panic!("hot miss")), Some(&2));
        cache.end_frame(1.0, later + Duration::from_millis(16));
        assert_eq!((cache.count, cache.bytes), (1, 2_400));
        assert!(!cache.buckets.contains_key(&title));
        assert_eq!(cache.last_trim, later);
    }

    #[test]
    fn alpha_budget_accelerates_expiry_without_thrashing_visible_4k_titles() {
        let mut cache = AlphaCache::new();
        let key = (48, Weight::Bold);
        let start = cache.frame;
        let size = 3200 * 100;
        for n in 0..32 {
            cache.get_or_render(key, n.to_string().into(), |_| Some((n, size)));
        }
        let trim = start + Duration::from_millis(500);
        cache.end_frame(2.0, trim);
        for n in 1..32 {
            let hit = cache.get_or_render(key, n.to_string().into(), |_| panic!("4K cache miss"));
            assert_eq!(hit, Some(&n));
        }
        cache.end_frame(2.0, trim + Duration::from_millis(16));
        assert_eq!((cache.count, cache.bytes), (31, 31 * size));
        assert!(!cache.buckets[&key].contains_key("0"));
        // Even when visible titles alone exceed the budget, an ordinary
        // frame doesn't rescan the same entries or rasterise them again.
        cache.end_frame(2.0, trim + Duration::from_secs(1));
        assert_eq!(cache.last_trim, trim);
        assert_eq!(cache.get_or_render(key, "1".into(), |_| panic!("hot miss")), Some(&1));
        cache.end_frame(2.0, trim + Duration::from_secs(2));
        assert_eq!((cache.count, cache.bytes), (1, size));
    }

    #[test]
    fn many_small_chat_masks_trigger_count_limit_without_byte_pressure() {
        let mut cache = AlphaCache::new();
        let key = (20, Weight::Regular);
        let start = cache.frame;
        for n in 0..601 {
            cache.get_or_render(key, n.to_string().into(), |_| Some(((), 64)));
        }
        let later = start + Duration::from_secs(1);
        cache.end_frame(1.0, later);
        cache.end_frame(1.0, later + Duration::from_millis(16));
        assert_eq!((cache.count, cache.bytes), (0, 0));
        assert!(cache.buckets.is_empty());
    }

    #[test]
    fn width_eviction_keeps_hot_words_from_a_full_chat_bucket() {
        let mut cache = WidthCache::default();
        let k = (24, Weight::Regular);
        cache.insert(k, "common".into(), 14.0);
        for i in 0..4000 {
            cache.insert(k, i.to_string(), 33.0);
            assert_eq!(cache.get(k, "common"), Some(14.0));
            assert!(cache.len <= WidthCache::MAX);
        }
        assert_eq!(cache.get(k, "0"), None);
        assert_eq!(cache.get(k, "3999"), Some(33.0));
    }

    #[test]
    fn single_run_reuses_its_alpha_buffer_and_fallback_runs_share_a_baseline() {
        let pixels = vec![1, 2];
        let ptr = pixels.as_ptr();
        let (out, _, _) = Text::join_runs(vec![(pixels, 2, 1, 1)]).unwrap();
        assert_eq!(out.as_ptr(), ptr);
        assert_eq!(Text::join_runs(vec![(vec![1, 2], 1, 2, 2), (vec![3], 1, 1, 1)]),
            Some((vec![1, 0, 2, 3], 2, 2)));
    }

    // A 5-unit monospace font and the actual Twemoji spacing, without the SDL runtime.
    fn width(s: &str) -> f32 {
        measure_text(s, 10, |t| t.chars().count() as f32 * 5.0)
    }

    #[test]
    fn emoji_advance_and_joined_sequences_survive_fit_and_wrap() {
        for icon in ["🔥", "🏳️‍🌈", "👍🏽", "🇪🇸", "❤️"] {
            assert_eq!(width(icon), 12.0);
            assert_eq!(fit_text(&format!("A{icon}BC"), 22.0, width), format!("A{icon}…"));
            assert_eq!(fit_text(&format!("A{icon}BC"), 21.0, width), "A…");
            assert_eq!(wrap_text(&format!("A {icon}"), 18.0, 2, width), ["A", icon]);
        }
        assert_eq!(wrap_text("🔥🔥🔥", 17.0, 2, width), ["🔥…"]);
        assert!(fit_text("🔥", 4.0, width).is_empty());
        assert!(wrap_text("A", 10.0, 0, width).is_empty());
    }

    #[test]
    fn repeated_title_layouts_need_no_more_measurements() {
        let mut fitted = LayoutCache::default();
        let mut wrapped = LayoutCache::default();
        let key = (10, Weight::Regular, 25f32.to_bits(), 1);
        let title = "Alpha Beta Gamma";
        let mut probes = 0;
        let mut cold = 0;
        for frame in 0..60 {
            let mut probe = |s: &str| {
                probes += 1;
                width(s)
            };
            assert_eq!(fitted.get_or_make(key, title, || fit_text(title, 25.0, &mut probe)), "Alph…");
            let wrap_key = (key.0, key.1, key.2, 2);
            assert_eq!(wrapped.get_or_make(wrap_key, title, || wrap_text(title, 25.0, 2, probe)), ["Alpha", "Beta…"]);
            if frame == 0 {
                cold = probes;
                assert!(cold > 0);
            }
            assert_eq!(probes, cold);
        }
    }

    #[test]
    fn layout_cache_is_bounded_and_keys_include_layout_constraints() {
        let mut cache = LayoutCache::default();
        let key = (10, Weight::Regular, 25f32.to_bits(), 2);
        cache.get_or_make(key, "A", || 1);
        for other in [(11, key.1, key.2, 2), (10, Weight::Bold, key.2, 2), (10, key.1, 25.5f32.to_bits(), 2), (10, key.1, key.2, 1)] {
            assert_eq!(cache.get_or_make(other, "A", || 2), 2);
        }
        let batch = LayoutCache::<i32>::BATCH;
        for n in 0..2 * batch {
            cache.get_or_make(key, &n.to_string(), || 3);
        }
        assert_eq!(cache.get_or_make(key, "A", || 4), 4);
        assert_eq!(cache.get_or_make(key, "0", || 5), 5);
        assert_eq!(cache.get_or_make(key, &batch.to_string(), || 5), 3);
    }
}
