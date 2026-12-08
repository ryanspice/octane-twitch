//! Pictures (stream thumbnails, box art, avatars, emotes): fetched, decoded and palette-sampled on worker
//! threads, uploaded on the main thread a few per frame, kept by URL with smooth 200 ms fade-in.
//! Animated GIF / WebP (7TV, BTTV, FFZ and Twitch's animated emotes) are decoded to at most MAX_FRAMES frames of at
//! most ANIM_H px high, laid out in one sprite sheet texture; `draw` picks the frame by the clock (the browser's
//! timing: delays under 20 ms count as 100 ms). Pictures not drawn for KEEP_S are let go once there are many.

use super::gfx::{Gfx, Texture};
use super::palette::Palette;
use image::AnimationDecoder;
use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

const MAX_FRAMES: usize = 48;
/// Frames read at most (a longer animation is cut there).
const MAX_READ: usize = 240;
const ANIM_H: u32 = 56;
const SHEET_W: u32 = 2048;
/// Kept at most this many pictures (or bytes of RGBA8 VRAM) before the ones not drawn lately go.
const MAX_SLOTS: usize = 450;
const MAX_VRAM_BYTES: usize = 64 * 1024 * 1024;
const KEEP_S: u64 = 30;
/// Widest a still is decoded to (its height follows its aspect). 960 at 1080p; main.rs raises it to
/// 1280 on a >1080p surface so the full-screen hero backdrop is not a 960px upscale on a 4K panel.
/// Still bounded by MAX_SLOTS / MAX_VRAM_BYTES like every other picture.
static DECODE_MAX_W: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(960);

/// Sets the still decode cap (clamped to a sane range). Called once at start-up, before any fetch.
pub fn set_decode_max_w(w: u32) {
    DECODE_MAX_W.store(w.clamp(640, 1920), std::sync::atomic::Ordering::Relaxed);
}

/// A sprite sheet's layout: frames of fw x fh, `cols` to a row, each shown until its `ends` (ms, cumulative).
#[derive(Clone)]
pub struct Anim {
    cols: u32,
    fw: u32,
    fh: u32,
    ends: Vec<u32>,
}

struct ReadyImg {
    tex: Texture,
    bytes: usize,
    palette: Palette,
    loaded_at: Instant,
    anim: Option<Anim>,
    used: Instant,
}

enum Slot {
    Loading,
    Ready(ReadyImg),
    Failed(Instant),
}

struct Decoded {
    px: Vec<u8>,
    w: u32,
    h: u32,
    palette: Palette,
    anim: Option<Anim>,
}

struct JobQueue {
    queue: VecDeque<String>,
    closed: bool,
}

pub struct Images {
    slots: HashMap<String, Slot>,
    jobs: Arc<(Mutex<JobQueue>, Condvar)>,
    done: Receiver<(String, Option<Decoded>)>,
    _tx: Sender<(String, Option<Decoded>)>,
    t0: Instant,
}

/// Pixel budget for a still before decode: above this the decoder's full
/// RGBA raster alone would spike the TV's memory (finding: decode after cap).
const STILL_MAX_PIXELS: u64 = 24 * 1024 * 1024;
/// Frame pixel budget for animations; the sheet is at most 2048x2048 anyway.
const ANIM_MAX_PIXELS: u64 = 8 * 1024 * 1024;

fn header_dimensions(b: &[u8]) -> Option<(u32, u32)> {
    image::ImageReader::new(std::io::Cursor::new(b)).with_guessed_format().ok()?.into_dimensions().ok()
}

fn is_animated(b: &[u8]) -> bool {
    if b.starts_with(b"GIF8") {
        return true;
    }
    // WebP: RIFF....WEBPVP8X with the animation flag (bit 1 of the flags byte).
    b.len() > 20 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" && &b[12..16] == b"VP8X" && b[20] & 0x02 != 0
}

/// The frames of an animated picture as one sheet, or None (then it is decoded as a still).
fn decode_anim(b: &[u8]) -> Option<Decoded> {
    let cur = std::io::Cursor::new(b);
    let mut iter = if b.starts_with(b"GIF8") {
        image::codecs::gif::GifDecoder::new(cur).ok()?.into_frames()
    } else {
        image::codecs::webp::WebPDecoder::new(cur).ok()?.into_frames()
    };
    // Stream frames one at a time and discard oversized ones on arrival;
    // never materialise up to MAX_READ full-size frames at once.
    let mut frames: Vec<image::Frame> = Vec::new();
    while frames.len() < MAX_READ {
        match iter.next() {
            Some(Ok(f)) => {
                let (w, h) = f.buffer().dimensions();
                if (w as u64) * (h as u64) > ANIM_MAX_PIXELS {
                    return None; // fall back to a still (itself budget-checked)
                }
                frames.push(f);
            }
            Some(Err(_)) | None => break,
        }
    }
    // More than MAX_FRAMES: every step-th frame, shown for the time of the ones it stands for (the loop keeps its length).
    let ms_of = |f: &image::Frame| {
        let (n, d) = f.delay().numer_denom_ms();
        let ms = if d == 0 { 100 } else { n / d };
        if ms < 20 { 100 } else { ms }
    };
    let (w0, h0) = frames.first()?.buffer().dimensions();
    if w0 == 0 || h0 == 0 {
        return None;
    }
    let fh = h0.min(ANIM_H);
    let fw = ((w0 as f32 * fh as f32 / h0 as f32).round() as u32).clamp(1, SHEET_W);
    let cols_max = (SHEET_W / fw).max(1);
    let rows_max = (SHEET_W / fh).max(1);
    let max_frames = ((cols_max * rows_max) as usize).min(MAX_FRAMES).max(1);
    let step = frames.len().div_ceil(max_frames);
    let delays: Vec<u32> = frames.chunks(step).map(|c| c.iter().map(ms_of).sum()).collect();
    let frames: Vec<image::Frame> = frames.into_iter().step_by(step).collect();
    if frames.len() < 2 {
        return None;
    }
    let cols = cols_max.min(frames.len() as u32);
    let rows = (frames.len() as u32).div_ceil(cols);
    let (sw, sh) = (cols * fw, rows * fh);
    let mut sheet = vec![0u8; (sw * sh * 4) as usize];
    let mut ends = Vec::with_capacity(frames.len());
    let mut t = 0u32;
    for (i, f) in frames.iter().enumerate() {
        t += delays[i];
        ends.push(t);
        let buf = f.buffer();
        let small = if buf.dimensions() == (fw, fh) { buf.clone() } else { image::imageops::resize(buf, fw, fh, image::imageops::FilterType::Triangle) };
        let (cx, cy) = ((i as u32 % cols) * fw, (i as u32 / cols) * fh);
        for y in 0..fh {
            let src = &small.as_raw()[(y * fw * 4) as usize..((y + 1) * fw * 4) as usize];
            let d = (((cy + y) * sw + cx) * 4) as usize;
            sheet[d..d + src.len()].copy_from_slice(src);
        }
    }
    let palette = Palette::from_rgba(frames[0].buffer().as_raw(), w0, h0, (w0 / 96).max(2));
    Some(Decoded { px: sheet, w: sw, h: sh, palette, anim: Some(Anim { cols, fw, fh, ends }) })
}

fn decode(b: &[u8]) -> Option<Decoded> {
    if is_animated(b) {
        if let Some(d) = decode_anim(b) {
            return Some(d);
        }
    }
    if let Some((w, h)) = header_dimensions(b) {
        if (w as u64) * (h as u64) > STILL_MAX_PIXELS {
            return None; // refuse the giant raster instead of allocating it
        }
    }
    let im = image::load_from_memory(b).ok()?;
    let cap = DECODE_MAX_W.load(std::sync::atomic::Ordering::Relaxed);
    let im = if im.width() > cap { im.thumbnail(cap, cap) } else { im };
    let rgba = im.to_rgba8();
    let (w, h) = rgba.dimensions();
    let raw = rgba.into_raw();
    let stride = (w / 96).max(2);
    let palette = Palette::from_rgba(&raw, w, h, stride);
    Some(Decoded { px: raw, w, h, palette, anim: None })
}

impl Images {
    pub fn new(workers: usize) -> Images {
        let jobs = Arc::new((Mutex::new(JobQueue { queue: VecDeque::new(), closed: false }), Condvar::new()));
        let (tx, done) = channel();
        for i in 0..workers {
            let (jobs, tx) = (jobs.clone(), tx.clone());
            let _ = std::thread::Builder::new().name(format!("ot-img{i}")).spawn(move || {
                let agent = ot_core::http::agent("Mozilla/5.0 (Web0S; Linux/SmartTV)");
                let (lock, cvar) = &*jobs;
                loop {
                    let url = {
                        let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
                        while g.queue.is_empty() && !g.closed {
                            g = cvar.wait(g).unwrap_or_else(|e| e.into_inner());
                        }
                        if g.closed {
                            return;
                        }
                        // newest first: what the screen asks now
                        g.queue.pop_back()
                    };
                    let Some(url) = url else { continue };
                    let px = ot_core::http::get_bytes(&agent, &url).ok().and_then(|b| decode(&b));
                    if tx.send((url, px)).is_err() {
                        return;
                    }
                }
            });
        }
        Images { slots: HashMap::new(), jobs, done, _tx: tx, t0: Instant::now() }
    }

    /// The texture if it is in; asks for it otherwise. (An animation's is its whole sheet: draw it with `draw`.)
    pub fn get(&mut self, url: &str) -> Option<&Texture> {
        if url.is_empty() {
            return None;
        }
        if !self.slots.contains_key(url) {
            self.slots.insert(url.to_string(), Slot::Loading);
            let (lock, cvar) = &*self.jobs;
            lock.lock().unwrap_or_else(|e| e.into_inner()).queue.push_back(url.to_string());
            cvar.notify_one();
        }
        match self.slots.get_mut(url) {
            Some(Slot::Ready(r)) => {
                r.used = Instant::now();
                Some(&r.tex)
            }
            _ => None,
        }
    }

    /// The picture's size (one frame's for an animation), once in.
    pub fn size(&mut self, url: &str) -> Option<(f32, f32)> {
        self.get(url)?;
        match self.slots.get(url) {
            Some(Slot::Ready(r)) => Some(match &r.anim {
                Some(a) => (a.fw as f32, a.fh as f32),
                None => (r.tex.w as f32, r.tex.h as f32),
            }),
            _ => None,
        }
    }

    /// Draws the picture stretched into the box (an animation at its current frame); false while not in.
    pub fn draw(&mut self, g: &mut Gfx, url: &str, x: f32, y: f32, w: f32, h: f32, tint: u32) -> bool {
        let now = self.t0.elapsed().as_millis() as u64;
        if self.get(url).is_none() {
            return false;
        }
        let Some(Slot::Ready(r)) = self.slots.get(url) else { return false };
        let (tw, th) = (r.tex.w as f32, r.tex.h as f32);
        let uv = match &r.anim {
            Some(a) => {
                let total = *a.ends.last().unwrap_or(&100) as u64;
                let t = (now % total.max(1)) as u32;
                let i = a.ends.iter().position(|e| t < *e).unwrap_or(0) as u32;
                let (cx, cy) = ((i % a.cols) * a.fw, (i / a.cols) * a.fh);
                [cx as f32 / tw, cy as f32 / th, (cx + a.fw) as f32 / tw, (cy + a.fh) as f32 / th]
            }
            None => [0.0, 0.0, 1.0, 1.0],
        };
        g.image_uv_id(r.tex.id, x, y, w, h, 0.0, tint, uv);
        true
    }

    /// Smooth fade-in alpha (0..1 over 200 ms) once uploaded, preventing harsh popping.
    pub fn fade(&self, url: &str) -> f32 {
        match self.slots.get(url) {
            Some(Slot::Ready(r)) => {
                let x = (r.loaded_at.elapsed().as_secs_f32() / 0.20).min(1.0);
                1.0 - (1.0 - x) * (1.0 - x)
            }
            _ => 1.0,
        }
    }

    /// Extracted cover-art palette if decoded.
    pub fn palette(&self, url: &str) -> Option<&Palette> {
        match self.slots.get(url) {
            Some(Slot::Ready(r)) => Some(&r.palette),
            _ => None,
        }
    }

    pub fn failed(&self, url: &str) -> bool {
        matches!(self.slots.get(url), Some(Slot::Failed(_)))
    }

    /// Once per frame: upload up to `n` decoded pictures; past MAX_SLOTS or MAX_VRAM_BYTES, let go of those not drawn lately.
    pub fn pump(&mut self, n: usize) {
        for _ in 0..n {
            let Ok((url, px)) = self.done.try_recv() else { break };
            if !self.slots.contains_key(&url) {
                continue; // let go while it loaded
            }
            let slot = match px {
                Some(d) => Slot::Ready(ReadyImg {
                    tex: Texture::upload(&d.px, d.w as i32, d.h as i32, false, 1.0),
                    bytes: (d.w as usize) * (d.h as usize) * 4,
                    palette: d.palette,
                    loaded_at: Instant::now(),
                    anim: d.anim,
                    used: Instant::now(),
                }),
                None => Slot::Failed(Instant::now()),
            };
            self.slots.insert(url, slot);
        }
        let total_bytes: usize = self.slots.values().map(|s| match s {
            Slot::Ready(r) => r.bytes,
            _ => 0,
        }).sum();
        if self.slots.len() > MAX_SLOTS || total_bytes > MAX_VRAM_BYTES {
            self.slots.retain(|_, s| match s {
                Slot::Ready(r) => r.used.elapsed().as_secs() < KEEP_S,
                Slot::Failed(at) => at.elapsed().as_secs() < KEEP_S,
                Slot::Loading => true,
            });
        }
    }

    /// Let a picture go: the next ask for its URL fetches it again (a list shown again, or answered afresh).
    pub fn forget(&mut self, url: &str) {
        self.slots.remove(url);
    }
}

impl Drop for Images {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.jobs;
        lock.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
        cvar.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Letting a picture go drops its slot, and asking for it again queues a fresh fetch.
    #[test]
    fn forget_drops_the_picture_and_the_next_ask_fetches_again() {
        let mut img = Images::new(0);
        let url = "https://example.test/preview.jpg";
        assert!(img.get(url).is_none());
        assert!(matches!(img.slots.get(url), Some(Slot::Loading)));
        img.forget(url);
        assert!(!img.slots.contains_key(url));
        assert!(img.get(url).is_none());
        assert!(matches!(img.slots.get(url), Some(Slot::Loading)));
    }
}
