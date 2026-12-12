//! Pictures (stream thumbnails, box art, avatars, emotes): fetched, decoded and palette-sampled on worker
//! threads, uploaded on the main thread a few per frame, kept by URL with smooth 200 ms fade-in.
//! Animated GIF / WebP (7TV, BTTV, FFZ and Twitch's animated emotes) are decoded to at most MAX_FRAMES frames of at
//! most ANIM_H px high, laid out in one sprite sheet texture; `draw` picks the frame by the clock (the browser's
//! timing: delays under 20 ms count as 100 ms). Cold pictures expire even on a quiet stream.

use super::gfx::{Gfx, Texture};
use super::palette::Palette;
use image::AnimationDecoder;
use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

const MAX_FRAMES: usize = 48;
/// Frames read at most (a longer animation is cut there).
const MAX_READ: usize = 240;
const ANIM_H: u32 = 56;
const SHEET_W: u32 = 2048;
/// Under pressure keep only recently visible pictures. Otherwise allow
/// enough time to return from a short visit to a channel without a refetch.
const MAX_SLOTS: usize = 450;
const MAX_VRAM_BYTES: usize = 64 * 1024 * 1024;
// During full-screen viewing, shelves are offscreen. Release cold art sooner
// while retaining recently drawn chat, previews and negative cache entries.
const PLAYER_PRESSURE_BYTES: usize = 8 * 1024 * 1024;
const KEEP_S: u64 = 30;
const PRESSURE_KEEP_S: u64 = 5;
const MAX_DROPS_PER_PUMP: usize = 12;
const MAX_PENDING: usize = 128;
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

impl Anim {
    fn frame_and_delay(&self, elapsed_ms: u64) -> (u32, u32) {
        // Cumulative ends are exclusive, including the loop boundary.
        let total = self.ends.last().copied().unwrap_or(0);
        if total == 0 { return (0, u32::MAX); }
        let t = (elapsed_ms % u64::from(total)) as u32;
        let i = self.ends.partition_point(|&end| end <= t);
        (i as u32, self.ends[i] - t)
    }
}

struct ReadyImg {
    tex: Texture,
    bytes: usize,
    palette: Palette,
    loaded_at: Instant,
    refresh: Refresh,
    anim: Option<Anim>,
    used: Instant,
}

enum Refresh {
    Checked(Instant),
    Pending(u64),
}

enum Slot {
    Loading(u64),
    Ready(ReadyImg),
    Failed(Instant),
}

impl Slot {
    fn bytes(&self) -> usize {
        match self {
            Slot::Ready(r) => r.bytes,
            _ => 0,
        }
    }
}

struct Decoded {
    px: Vec<u8>,
    w: u32,
    h: u32,
    palette: Palette,
    anim: Option<Anim>,
    _reservation: Option<PixelReservation>,
}

struct ImageJob {
    url: String,
    id: u64,
}

struct JobQueue {
    queue: VecDeque<ImageJob>,
    closed: bool,
    reserved: usize,
}

// A full result channel also leaves one decoded picture per blocked sender.
// Reserve *before* expanding the source, and release on upload or discard.
// This covers RGBA output only, separate from decoder scratch and GPU memory.
const OUTPUT_BYTES: usize = 16 * 1024 * 1024;
// Separate waiters so uploading a picture never wakes idle downloaders.
type Jobs = Arc<(Mutex<JobQueue>, Condvar, Condvar)>;

struct PixelReservation {
    jobs: Jobs,
    bytes: usize,
}

impl PixelReservation {
    fn acquire(jobs: &Jobs, bytes: usize) -> Option<Self> {
        if bytes > OUTPUT_BYTES { return None; }
        let (lock, _, wake) = &**jobs;
        let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
        while !q.closed && q.reserved > OUTPUT_BYTES - bytes {
            q = wake.wait(q).unwrap_or_else(|e| e.into_inner());
        }
        if q.closed { return None; }
        q.reserved += bytes;
        Some(Self { jobs: jobs.clone(), bytes })
    }

    fn shrink(&mut self, bytes: usize) {
        if self.bytes == bytes { return; }
        let (lock, _, wake) = &*self.jobs;
        let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
        q.reserved -= self.bytes - bytes;
        self.bytes = bytes;
        wake.notify_all();
    }
}

impl Drop for PixelReservation {
    fn drop(&mut self) { self.shrink(0); }
}

pub struct Images {
    slots: HashMap<String, Slot>,
    total_bytes: usize,
    next_eviction: Instant,
    under_pressure: bool,
    viewing: bool,
    next_animation: Option<Instant>,
    next_job: u64,
    pub(crate) revision: u64,
    jobs: Jobs,
    done: Receiver<(ImageJob, Option<Decoded>)>,
    _tx: SyncSender<(ImageJob, Option<Decoded>)>,
    t0: Instant,
}

/// Allow a full UHD still. Animated emotes also need canvas, disposal and
/// frame buffers, so budget them separately from a one-off thumbnail.
const STILL_MAX_PIXELS: u64 = 9 * 1024 * 1024;
const ANIM_MAX_PIXELS: u64 = 2 * 1024 * 1024;
const SHEET_PIXELS: u32 = 2 * 1024 * 1024;
// Keep the network and ordinary small emote jobs parallel. Only one worker
// at a time expands a large source, across the normal and emoji loaders.
static LARGE_DECODE: Mutex<()> = Mutex::new(());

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
    let iter = if b.starts_with(b"GIF8") {
        image::codecs::gif::GifDecoder::new(cur).ok()?.into_frames()
    } else {
        image::codecs::webp::WebPDecoder::new(cur).ok()?.into_frames()
    };
    animation_sheet(iter.map_while(Result::ok))
}

/// Downsample at ingress. When the sheet fills, double the sampling stride
/// and merge adjacent display intervals, keeping the original loop duration.
fn animation_sheet(mut iter: impl Iterator<Item = image::Frame>) -> Option<Decoded> {
    let first = iter.next()?;
    let (w0, h0) = first.buffer().dimensions();
    if w0 == 0 || h0 == 0 || u64::from(w0) * u64::from(h0) > ANIM_MAX_PIXELS {
        return None;
    }
    let palette = Palette::from_rgba(first.buffer().as_raw(), w0, h0, (w0 / 96).max(2));
    let fh = h0.min(ANIM_H);
    let fw = ((w0 as f32 * fh as f32 / h0 as f32).round() as u32).clamp(1, SHEET_W);
    let cols_max = SHEET_W / fw;
    // Limit complete rows, including padding in the last row of the sheet.
    let rows_max = (SHEET_W / fh).min(SHEET_PIXELS / (cols_max * fw * fh));
    let limit = ((cols_max * rows_max) as usize).min(MAX_FRAMES);
    // Store directly in upload order. A second full set of decoded frames
    // would sit outside the pixel reservation while building the sheet.
    let cols = cols_max.min(limit as u32);
    let sw = cols * fw;
    let mut sheet = Vec::<u8>::new();
    let row_bytes = (sw * fh * 4) as usize;
    let line = (fw * 4) as usize;
    let offset = |i: usize, y: u32| {
        let i = i as u32;
        (((i / cols * fh + y) * sw + i % cols * fw) * 4) as usize
    };
    let mut ends = Vec::with_capacity(limit);
    let mut stride = 1;
    let mut elapsed = 0u32;
    for (i, frame) in std::iter::once(first).chain(iter).take(MAX_READ).enumerate() {
        let (n, d) = frame.delay().numer_denom_ms();
        let ms = n.checked_div(d).unwrap_or(100);
        elapsed = elapsed.saturating_add(if ms < 20 { 100 } else { ms });
        if i % stride == 0 && ends.len() == limit {
            // Keep frames 0,2,4,... with the end time of the last frame in each pair.
            for dst in 1..limit.div_ceil(2) {
                for y in 0..fh {
                    let src = offset(dst * 2, y);
                    sheet.copy_within(src..src + line, offset(dst, y));
                }
            }
            ends = ends.chunks(2).map(|pair| *pair.last().unwrap()).collect();
            stride *= 2;
        }
        if i % stride != 0 {
            *ends.last_mut()? = elapsed;
            continue;
        }
        let buf = frame.into_buffer();
        if u64::from(buf.width()) * u64::from(buf.height()) > ANIM_MAX_PIXELS {
            return None;
        }
        let small = if buf.dimensions() == (fw, fh) { buf } else {
            image::imageops::resize(&buf, fw, fh, image::imageops::FilterType::Triangle)
        };
        let idx = ends.len();
        let needed = (idx / cols as usize + 1) * row_bytes;
        if needed > sheet.len() {
            sheet.try_reserve_exact(needed - sheet.len()).ok()?;
            sheet.resize(needed, 0);
        }
        for y in 0..fh {
            let d = offset(idx, y);
            let src = y as usize * line;
            sheet[d..d + line].copy_from_slice(&small.as_raw()[src..src + line]);
        }
        ends.push(elapsed);
    }
    if ends.len() < 2 {
        return None;
    }
    let cols = cols.min(ends.len() as u32);
    let sh = (ends.len() as u32).div_ceil(cols) * fh;
    let width = cols * fw;
    if width < sw {
        for y in 1..fh {
            let src = (y * sw * 4) as usize;
            sheet.copy_within(src..src + (width * 4) as usize, (y * width * 4) as usize);
        }
    }
    let sw = width;
    sheet.truncate((sw * sh * 4) as usize);
    sheet.shrink_to_fit();
    Some(Decoded { px: sheet, w: sw, h: sh, palette, anim: Some(Anim { cols, fw, fh, ends }), _reservation: None })
}

fn decode_budget(w: u32, h: u32, animated: bool) -> Option<bool> {
    let pixels = u64::from(w) * u64::from(h);
    let limit = if animated { ANIM_MAX_PIXELS } else { STILL_MAX_PIXELS };
    if pixels == 0 || pixels > limit { return None; }
    Some(pixels > if animated { 256 * 1024 } else { 1024 * 1024 })
}

fn decode(b: &[u8], jobs: &Jobs) -> Option<Decoded> {
    let animated = is_animated(b);
    let (w, h) = header_dimensions(b)?;
    let large = decode_budget(w, h, animated)?;
    let cap = DECODE_MAX_W.load(std::sync::atomic::Ordering::Relaxed);
    let pixels = if animated { SHEET_PIXELS } else { w.min(cap) * h.min(cap) };
    let mut reservation = PixelReservation::acquire(jobs, pixels as usize * 4)?;
    let _permit = large.then(|| LARGE_DECODE.lock().unwrap_or_else(|e| e.into_inner()));
    let mut d = if animated { decode_anim(b) } else { None }.or_else(|| decode_still(b, cap))?;
    if d.px.len() > reservation.bytes { return None; }
    reservation.shrink(d.px.len());
    d._reservation = Some(reservation);
    Some(d)
}

fn decode_still(b: &[u8], cap: u32) -> Option<Decoded> {
    let im = image::load_from_memory(b).ok()?;
    let im = if im.width().max(im.height()) > cap { im.thumbnail(cap, cap) } else { im };
    let rgba = im.into_rgba8();
    let (w, h) = rgba.dimensions();
    let raw = rgba.into_raw();
    let stride = (w / 96).max(2);
    let palette = Palette::from_rgba(&raw, w, h, stride);
    Some(Decoded { px: raw, w, h, palette, anim: None, _reservation: None })
}

impl Images {
    pub fn new(workers: usize) -> Images {
        let jobs = Arc::new((Mutex::new(JobQueue { queue: VecDeque::new(), closed: false, reserved: 0 }), Condvar::new(), Condvar::new()));
        // The UI stops pumping while backgrounded. Block producers outside
        // the jobs lock and let receiver teardown release any blocked sends.
        let (tx, done) = sync_channel(4);
        let pool = Arc::new(OnceLock::new());
        for i in 0..workers {
            let (jobs, tx) = (jobs.clone(), tx.clone());
            let pool = pool.clone();
            let _ = std::thread::Builder::new().name(format!("ot-img{i}")).spawn(move || {
                let agent = pool.get_or_init(|| ot_core::http::agent("Mozilla/5.0 (Web0S; Linux/SmartTV)"));
                let (lock, cvar, _) = &*jobs;
                loop {
                    let job = {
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
                    let Some(job) = job else { continue };
                    let px = ot_core::http::with_image_bytes(agent, &job.url, |b| decode(&b, &jobs)).ok().flatten();
                    if tx.send((job, px)).is_err() {
                        return;
                    }
                }
            });
        }
        let t0 = Instant::now();
        Images { slots: HashMap::new(), total_bytes: 0, next_eviction: t0, under_pressure: false,
            viewing: false, next_animation: None, next_job: 0, revision: 0, jobs, done, _tx: tx, t0 }
    }

    pub fn cache_stats(&self) -> (usize, usize) {
        (self.slots.len(), self.total_bytes)
    }

    pub fn pending_stats(&self) -> (usize, usize) {
        let q = self.jobs.0.lock().unwrap_or_else(|e| e.into_inner());
        (q.queue.len(), q.reserved)
    }

    /// Only animations drawn on the previous surface can invalidate it.
    pub fn begin_frame(&mut self) {
        self.next_animation = None;
    }

    pub fn animation_delay(&self, now: Instant) -> Option<Duration> {
        self.next_animation.map(|deadline| deadline.saturating_duration_since(now))
    }

    pub fn set_viewing(&mut self, viewing: bool) {
        self.viewing = viewing;
    }

    /// The texture if it is in; asks for it otherwise. (An animation's is its whole sheet: draw it with `draw`.)
    pub fn get(&mut self, url: &str) -> Option<&Texture> {
        self.get_at(url, None, Instant::now())
    }

    /// Poll a stable preview URL only while it is visible. The last good
    /// texture stays visible while a worker fetches it and if the fetch fails.
    pub fn get_refreshing(&mut self, url: &str, interval: Duration) -> Option<&Texture> {
        self.get_at(url, Some(interval), Instant::now())
    }

    fn get_at(&mut self, url: &str, interval: Option<Duration>, now: Instant) -> Option<&Texture> {
        if url.is_empty() {
            return None;
        }
        let due = match self.slots.get(url) {
            None => true,
            Some(Slot::Ready(ReadyImg { refresh: Refresh::Checked(at), .. }) | Slot::Failed(at)) => {
                interval.is_some_and(|delay| now.saturating_duration_since(*at) >= delay)
            }
            _ => false,
        };
        if due {
            let (lock, cvar, _) = &*self.jobs;
            let mut jobs = lock.lock().unwrap_or_else(|e| e.into_inner());
            // Don't mark an unqueued picture as Loading. Visible items can
            // try again on the next frame and existing previews stay valid.
            if jobs.queue.len() < MAX_PENDING {
                self.next_job = self.next_job.wrapping_add(1);
                let id = self.next_job;
                if let Some(Slot::Ready(r)) = self.slots.get_mut(url) {
                    r.refresh = Refresh::Pending(id);
                } else {
                    self.slots.insert(url.to_string(), Slot::Loading(id));
                }
                jobs.queue.push_back(ImageJob { url: url.to_string(), id });
                cvar.notify_one();
            }
        }
        match self.slots.get_mut(url) {
            Some(Slot::Ready(r)) => {
                r.used = now;
                Some(&r.tex)
            }
            _ => None,
        }
    }

    /// Chat reuses an emote many times per frame. Touch and read a cached
    /// picture in the same URL lookup. Only a new URL needs the request path.
    fn with_ready<R>(&mut self, url: &str, now: Instant, read: impl FnOnce(&ReadyImg) -> R) -> Option<R> {
        match self.slots.get_mut(url) {
            Some(Slot::Ready(r)) => {
                r.used = now;
                Some(read(r))
            }
            Some(_) => None,
            None => {
                self.get_at(url, None, now);
                None
            }
        }
    }

    /// The picture's size (one frame's for an animation), once in.
    pub fn size(&mut self, url: &str) -> Option<(f32, f32)> {
        self.with_ready(url, Instant::now(), |r| match &r.anim {
            Some(a) => (a.fw as f32, a.fh as f32),
            None => (r.tex.w as f32, r.tex.h as f32),
        })
    }

    /// Draws the picture stretched into the box (an animation at its current frame); false while not in.
    pub fn draw(&mut self, g: &mut Gfx, url: &str, x: f32, y: f32, w: f32, h: f32, tint: u32) -> bool {
        let now = Instant::now();
        let start = self.t0;
        let mut next = self.next_animation;
        let drawn = self.with_ready(url, now, |r| {
            let uv = if let Some(a) = &r.anim {
                let (tw, th) = (r.tex.w as f32, r.tex.h as f32);
                let elapsed = now.duration_since(start).as_millis() as u64;
                let (i, delay) = a.frame_and_delay(elapsed);
                let deadline = start + Duration::from_millis(elapsed + u64::from(delay));
                next = Some(next.map_or(deadline, |t| t.min(deadline)));
                let (cx, cy) = ((i % a.cols) * a.fw, (i / a.cols) * a.fh);
                [cx as f32 / tw, cy as f32 / th, (cx + a.fw) as f32 / tw, (cy + a.fh) as f32 / th]
            } else {
                [0.0, 0.0, 1.0, 1.0]
            };
            g.image_uv_id(r.tex.id, x, y, w, h, 0.0, tint, uv);
        }).is_some();
        self.next_animation = next;
        drawn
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

    /// Upload up to `n` decoded pictures, then expire cold textures.
    pub fn pump(&mut self, n: usize) {
        // A byte budget as well as a count: one frame must not upload a whole screen of large
        // previews (texture uploads stall the frame); the rest wait in the channel for next frame.
        let mut uploaded = 0usize;
        for _ in 0..n {
            let Ok((job, px)) = self.done.try_recv() else { break };
            let Some(slot) = self.slots.get_mut(&job.url) else { continue };
            let now = Instant::now();
            let loaded_at = match slot {
                Slot::Loading(id) if *id == job.id => now,
                Slot::Ready(r) if matches!(r.refresh, Refresh::Pending(id) if id == job.id) => {
                    if px.is_none() {
                        r.refresh = Refresh::Checked(now);
                        continue;
                    }
                    r.loaded_at // replace the texture without restarting the fade
                }
                _ => continue, // this URL was forgotten and requested again
            };
            let bytes = px.as_ref().map_or(0, |d| (d.w as usize) * (d.h as usize) * 4);
            self.total_bytes -= slot.bytes();
            *slot = match px {
                Some(d) => Slot::Ready(ReadyImg {
                    tex: Texture::upload(&d.px, d.w as i32, d.h as i32, false, 1.0),
                    bytes,
                    palette: d.palette,
                    loaded_at,
                    refresh: Refresh::Checked(now),
                    anim: d.anim,
                    used: now,
                }),
                None => Slot::Failed(now),
            };
            self.total_bytes += bytes;
            self.revision = self.revision.wrapping_add(1);
            uploaded += bytes;
            if uploaded >= 4 * 1024 * 1024 {
                break;
            }
        }
        self.evict_expired(Instant::now());
    }

    fn evict_expired(&mut self, now: Instant) {
        // Drawing an image can only postpone expiry. New loads and failures start
        // their own full retention period, so none can expire before this deadline.
        let limit = if self.viewing { PLAYER_PRESSURE_BYTES } else { MAX_VRAM_BYTES };
        let pressure = self.slots.len() > MAX_SLOTS || self.total_bytes > limit;
        if now < self.next_eviction && (!pressure || self.under_pressure) {
            return;
        }
        self.under_pressure = pressure;
        let keep = Duration::from_secs(if pressure { PRESSURE_KEEP_S } else { KEEP_S });
        let mut next = now + keep;
        let mut released = 0;
        self.slots.retain(|_, slot| {
            let expires = match slot {
                Slot::Ready(r) => r.used + keep,
                // Pressure must not cause repeated retries of dead image URLs.
                Slot::Failed(at) => *at + Duration::from_secs(KEEP_S),
                Slot::Loading(_) => return true,
            };
            if expires <= now && released < MAX_DROPS_PER_PUMP {
                self.total_bytes -= slot.bytes();
                released += 1;
                return false;
            }
            next = next.min(expires);
            true
        });
        self.next_eviction = next;
    }

    /// Let a picture go: the next ask for its URL fetches it again (a list shown again, or answered afresh).
    pub fn forget(&mut self, url: &str) {
        if let Some(slot) = self.slots.remove(url) {
            self.total_bytes -= slot.bytes();
            if let Slot::Loading(id) | Slot::Ready(ReadyImg { refresh: Refresh::Pending(id), .. }) = slot {
                self.jobs.0.lock().unwrap_or_else(|e| e.into_inner()).queue.retain(|j| j.id != id);
            }
        }
    }

    /// Keep a freshly loaded preview through brief navigation, and let active fetches finish.
    pub fn forget_stale_preview(&mut self, url: &str) {
        let at = match self.slots.get(url) {
            Some(Slot::Ready(ReadyImg { refresh: Refresh::Checked(at), .. })) => *at,
            Some(Slot::Failed(at)) => *at,
            _ => return,
        };
        if at.elapsed().as_secs() >= KEEP_S {
            self.forget(url);
        }
    }
}

impl Drop for Images {
    fn drop(&mut self) {
        let (lock, cvar, pixels) = &*self.jobs;
        lock.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
        cvar.notify_all();
        pixels.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emote_frame_selection_matches_linear_search_at_every_delay_and_wrap() {
        let anim = Anim { cols: 6, fw: 12, fh: 8, ends: (1..=48).map(|i| 30 * i + i * i).collect() };
        let total = *anim.ends.last().unwrap();
        for ms in 0..=2 * total {
            let linear = anim.ends.iter().position(|&end| ms % total < end).unwrap();
            assert_eq!(anim.frame_and_delay(ms.into()), (linear as u32, anim.ends[linear] - ms % total));
        }
    }

    #[test]
    fn repeated_emote_queries_queue_once_and_touch_one_frame_of_a_refreshing_sheet() {
        let mut img = Images::new(0);
        for _ in 0..100 { assert!(img.size("emote").is_none()); }
        assert_eq!(img.jobs.0.lock().unwrap().queue.len(), 1);
        let Slot::Ready(mut r) = ready(4, img.t0) else { unreachable!() };
        r.anim = Some(Anim { cols: 2, fw: 32, fh: 16, ends: vec![40, 100] });
        r.refresh = Refresh::Pending(2);
        img.slots.insert("emote".into(), Slot::Ready(r));
        assert_eq!(img.size("emote"), Some((32.0, 16.0)));
        let at = img.t0 + Duration::from_secs(10);
        assert_eq!(img.with_ready("emote", at, |r| r.used), Some(at));
        assert_eq!(img.jobs.0.lock().unwrap().queue.len(), 1);
    }

    #[test]
    fn decode_limits_admit_uhd_and_serialize_only_large_inputs() {
        assert_eq!(decode_budget(3840, 2160, false), Some(true));
        assert_eq!(decode_budget(1280, 720, false), Some(false));
        assert_eq!(decode_budget(512, 512, true), Some(false));
        assert_eq!(decode_budget(1024, 1024, true), Some(true));
        assert_eq!(decode_budget(4096, 4096, false), None);
        assert_eq!(decode_budget(u32::MAX, u32::MAX, true), None);
        assert_eq!(decode_budget(0, 12, false), None);
        assert!(decode(b"not an image", &Images::new(0).jobs).is_none());
    }

    #[test]
    fn output_budget_covers_workers_and_queue_and_unblocks_on_shutdown() {
        let img = Images::new(0);
        let jobs = img.jobs.clone();
        let mut full = PixelReservation::acquire(&jobs, OUTPUT_BYTES).unwrap();
        assert!(PixelReservation::acquire(&jobs, OUTPUT_BYTES + 1).is_none());
        let reserve = |jobs: Jobs| std::thread::spawn(move || PixelReservation::acquire(&jobs, 4));
        let waiting = reserve(jobs.clone());
        full.shrink(OUTPUT_BYTES - 4);
        let small = waiting.join().unwrap().unwrap();
        assert_eq!(jobs.0.lock().unwrap().reserved, OUTPUT_BYTES);
        let waiting = reserve(jobs.clone());
        drop(img);
        assert!(waiting.join().unwrap().is_none());
        drop((small, full));
        assert_eq!(jobs.0.lock().unwrap().reserved, 0);
    }

    #[test]
    fn forgotten_decoded_image_returns_its_budget_without_an_upload() {
        let mut img = Images::new(0);
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(32, 16).write_to(&mut png, image::ImageFormat::Png).unwrap();
        let result = decode(png.get_ref(), &img.jobs).unwrap();
        assert_eq!(img.jobs.0.lock().unwrap().reserved, 32 * 16 * 4);
        img._tx.send((ImageJob { url: "gone".into(), id: 1 }, Some(result))).unwrap();
        img.pump(1);
        assert_eq!(img.jobs.0.lock().unwrap().reserved, 0);
    }

    #[test]
    fn wide_animation_respects_sheet_byte_limit_and_duration() {
        let source = image::RgbaImage::new(SHEET_W, ANIM_H);
        let frames = (0..MAX_FRAMES).map(|_| image::Frame::from_parts(
            source.clone(), 0, 0, image::Delay::from_numer_denom_ms(50, 1),
        ));
        let sheet = animation_sheet(frames).unwrap();
        assert!(sheet.px.len() <= SHEET_PIXELS as usize * 4);
        assert_eq!(sheet.anim.unwrap().ends.last(), Some(&(50 * MAX_FRAMES as u32)));
    }

    #[test]
    fn pending_requests_are_bounded_and_cancelled_urls_can_be_replaced() {
        let mut img = Images::new(0);
        for i in 0..MAX_PENDING * 3 {
            assert!(img.get(&format!("x{i}")).is_none());
        }
        assert_eq!(img.slots.len(), MAX_PENDING);
        assert_eq!(img.jobs.0.lock().unwrap().queue.len(), MAX_PENDING);
        img.forget("x1");
        img.get("current");
        let queue = img.jobs.0.lock().unwrap();
        assert_eq!(queue.queue.len(), MAX_PENDING);
        assert!(!queue.queue.iter().any(|j| j.url == "x1"));
        assert_eq!(queue.queue.back().unwrap().url, "current");
    }

    #[test]
    fn compacted_animation_preserves_pixels_across_rows_and_sampling_passes() {
        for count in [2, 47, 49, 97, 240] {
            let frames = (0..count).map(|i| image::Frame::new(image::RgbaImage::from_fn(
                100, 7, |x, y| image::Rgba([i as u8, x as u8, y as u8, 255]))));
            let sheet = animation_sheet(frames).unwrap();
            let anim = sheet.anim.unwrap();
            let stride = (count as usize).div_ceil(MAX_FRAMES).next_power_of_two();
            assert_eq!(sheet.px.len(), (sheet.w * sheet.h * 4) as usize);
            for i in 0..anim.ends.len() as u32 {
                let x = i % anim.cols * 100 + 99;
                let y = i / anim.cols * 7 + 6;
                let start = ((y * sheet.w + x) * 4) as usize;
                assert_eq!(&sheet.px[start..start+4], &[(i as usize * stride) as u8, 99, 6, 255]);
            }
        }
    }

    #[test]
    fn long_emotes_keep_loop_duration_and_bounded_sheet() {
        for n in [2usize, 48, 49, 97, 240, 260] {
            let frames = (0..n).map(|i| image::Frame::from_parts(
                image::RgbaImage::from_pixel(8, 8, image::Rgba([i as u8, 0, 0, 255])),
                0, 0, image::Delay::from_numer_denom_ms(if i % 2 == 0 { 10 } else { 40 }, 1),
            ));
            let sheet = animation_sheet(frames).unwrap();
            let anim = sheet.anim.unwrap();
            assert!(anim.ends.len() <= MAX_FRAMES);
            assert!(anim.ends.windows(2).all(|pair| pair[0] < pair[1]));
            let n = n.min(MAX_READ) as u32;
            assert_eq!(anim.ends.last().copied(), Some(n.div_ceil(2) * 100 + n / 2 * 40));
            assert_eq!(sheet.px[0], 0);
            if n <= MAX_FRAMES as u32 { assert_eq!(anim.ends.len(), n as usize); }
        }
    }

    #[test]
    fn background_results_are_bounded_and_shutdown_disconnects() {
        let img = Images::new(0);
        let tx = img._tx.clone();
        let item = || (ImageJob { url: String::new(), id: 0 }, None);
        for _ in 0..4 { assert!(tx.try_send(item()).is_ok()); }
        assert!(matches!(tx.try_send(item()), Err(std::sync::mpsc::TrySendError::Full(_))));
        drop(img);
        assert!(tx.send(item()).is_err());
    }

    fn ready(bytes: usize, used: Instant) -> Slot {
        Slot::Ready(ReadyImg {
            tex: Texture { id: 0, w: 1, h: 1, density: 1.0 },
            bytes,
            palette: Palette::from_rgba(&[0, 0, 0, 255], 1, 1, 4),
            loaded_at: used,
            refresh: Refresh::Checked(used),
            anim: None,
            used,
        })
    }

    #[test]
    fn eviction_waits_for_the_first_possible_expiry_and_rechecks_use() {
        let mut img = Images::new(0);
        let start = img.t0;
        let keep = Duration::from_secs(KEEP_S);
        let later = start + Duration::from_secs(2);
        img.slots.insert("hot".into(), ready(4, start));
        img.slots.insert("failed".into(), Slot::Failed(later));
        img.slots.insert("pending".into(), Slot::Loading(1));
        img.total_bytes = 4;
        img.evict_expired(later);
        assert_eq!(img.next_eviction, start + keep);
        let touched = later + Duration::from_secs(1);
        img.get_at("hot", None, touched);
        img.evict_expired(touched);
        assert_eq!(img.next_eviction, start + keep); // no early scan
        img.evict_expired(start + keep);
        assert_eq!(img.next_eviction, later + keep);
        img.evict_expired(later + keep);
        assert!(!img.slots.contains_key("failed"));
        assert_eq!(img.total_bytes, 4);
        img.evict_expired(touched + keep);
        assert_eq!(img.total_bytes, 0);
        assert_eq!(img.slots.len(), 1);
        assert!(img.slots.contains_key("pending"));
    }

    /// Letting a picture go drops its slot, and asking for it again queues a fresh fetch.
    #[test]
    fn forget_drops_the_picture_and_the_next_ask_fetches_again() {
        let mut img = Images::new(0);
        let url = "https://example.test/preview.jpg";
        assert!(img.get(url).is_none());
        let old = img.jobs.0.lock().unwrap().queue.pop_back().unwrap();
        img.forget(url);
        assert!(!img.slots.contains_key(url));
        assert!(img.get(url).is_none());
        img._tx.send((old, None)).unwrap();
        img.pump(1);
        assert!(matches!(img.slots.get(url), Some(Slot::Loading(_))));
        assert_eq!(img.jobs.0.lock().unwrap().queue.len(), 1);
    }

    #[test]
    fn refreshing_preview_retries_cold_failure_only_after_interval() {
        let mut img = Images::new(0);
        let url = "https://example.test/preview.jpg";
        let interval = Duration::from_secs(10);
        assert!(img.get_refreshing(url, interval).is_none());
        let job = img.jobs.0.lock().unwrap().queue.pop_back().unwrap();
        img._tx.send((job, None)).unwrap();
        img.pump(1);
        let Some(&Slot::Failed(at)) = img.slots.get(url) else { panic!("missing failed slot") };
        assert!(img.get_at(url, Some(interval), at + interval - Duration::from_millis(1)).is_none());
        assert!(img.jobs.0.lock().unwrap().queue.is_empty());
        assert!(img.get_at(url, Some(interval), at + interval).is_none());
        assert!(img.get_at(url, Some(interval), at + interval * 3).is_none());
        assert_eq!(img.jobs.0.lock().unwrap().queue.len(), 1);
        assert_eq!(img.slots.len(), 1);
    }

    #[test]
    fn failed_refresh_keeps_texture_and_throttles_next_request() {
        let mut img = Images::new(0);
        let url = "https://example.test/preview.jpg";
        let interval = Duration::from_secs(10);
        let at = Instant::now() - Duration::from_secs(KEEP_S + 1);
        img.slots.insert(url.into(), ready(4, at));
        img.total_bytes = 4;
        assert!(img.get(url).is_some()); // ordinary draws don't poll
        assert!(img.get_at(url, Some(interval), at + interval - Duration::from_millis(1)).is_some());
        assert!(img.jobs.0.lock().unwrap().queue.is_empty());
        for frame in 0..60 {
            assert!(img.get_at(url, Some(interval), at + interval + Duration::from_millis(frame * 16)).is_some());
        }
        img.forget_stale_preview(url); // an active refresh survives navigation
        let job = img.jobs.0.lock().unwrap().queue.pop_back().unwrap();
        img._tx.send((job, None)).unwrap();
        img.pump(1);
        assert!(img.get_refreshing(url, interval).is_some());
        assert!(img.jobs.0.lock().unwrap().queue.is_empty());
        assert_eq!(img.total_bytes, 4);
        assert_eq!(img.slots.len(), 1);
        let Some(Slot::Ready(r)) = img.slots.remove(url) else { panic!("lost preview") };
        std::mem::forget(r.tex); // this synthetic texture owns no GL object
        assert_eq!(r.loaded_at, at);
    }

    #[test]
    fn quiet_stream_releases_cold_images_in_small_batches() {
        let mut img = Images::new(0);
        let now = img.t0;
        for i in 0..30 {
            img.slots.insert(format!("thumbnail{i}"), ready(512 * 1024, now));
        }
        let cutoff = now + Duration::from_secs(KEEP_S);
        img.slots.insert("in-chat".into(), ready(1024, cutoff));
        img.total_bytes = 30 * 512 * 1024 + 1024;
        img.evict_expired(now);
        img.evict_expired(cutoff);
        assert_eq!(img.slots.len(), 31 - MAX_DROPS_PER_PUMP);
        img.evict_expired(cutoff);
        img.evict_expired(cutoff);
        assert_eq!(img.cache_stats(), (1, 1024));
        assert!(img.slots.contains_key("in-chat"));
    }

    #[test]
    fn entering_playback_reclaims_cold_shelves_without_churning_visible_art() {
        let mut img = Images::new(0);
        let start = img.t0;
        let now = start + Duration::from_secs(PRESSURE_KEEP_S);
        img.slots.insert("shelf".into(), ready(PLAYER_PRESSURE_BYTES, start));
        img.slots.insert("chat".into(), ready(1024, now));
        img.slots.insert("missing".into(), Slot::Failed(start));
        img.total_bytes = PLAYER_PRESSURE_BYTES + 1024;
        img.evict_expired(start);
        img.evict_expired(now);
        assert_eq!(img.slots.len(), 3);
        img.set_viewing(true);
        img.evict_expired(now);
        assert_eq!(img.cache_stats(), (2, 1024));
        assert!(img.slots.contains_key("chat") && img.failed("missing"));
        img.set_viewing(false);
        img.evict_expired(now + Duration::from_secs(PRESSURE_KEEP_S));
        assert!(img.slots.contains_key("chat"));
    }

    #[test]
    fn pressure_shortens_retention_without_reloading_hot_images_or_failures() {
        let mut img = Images::new(0);
        let start = img.t0;
        img.slots.insert("shelf".into(), ready(MAX_VRAM_BYTES, start));
        img.total_bytes = MAX_VRAM_BYTES;
        img.evict_expired(start);
        let t = start + Duration::from_secs(PRESSURE_KEEP_S);
        img.slots.insert("visible".into(), ready(16, t));
        img.slots.insert("missing".into(), Slot::Failed(start));
        img.total_bytes += 16;
        img.evict_expired(t);
        assert_eq!(img.cache_stats(), (2, 16));
        assert!(!img.slots.contains_key("shelf"));
        assert!(img.failed("missing"));
        img.evict_expired(t + Duration::from_secs(PRESSURE_KEEP_S));
        assert!(img.slots.contains_key("visible"));
    }

    #[test]
    fn image_budget_tracks_eviction_and_explicit_forget() {
        let mut img = Images::new(0);
        let now = Instant::now();
        img.slots.insert("old".into(), ready(MAX_VRAM_BYTES, now - std::time::Duration::from_secs(KEEP_S + 1)));
        img.slots.insert("recent".into(), ready(4, now));
        img.total_bytes = MAX_VRAM_BYTES + 4;

        img.pump(0);
        assert!(!img.slots.contains_key("old"));
        assert_eq!(img.total_bytes, 4);
        img.forget("recent");
        assert_eq!(img.total_bytes, 0);
    }

    #[test]
    fn preview_refresh_keeps_recent_and_in_flight_slots() {
        let mut img = Images::new(0);
        let now = Instant::now();
        img.slots.insert("failed-recently".into(), Slot::Failed(now));
        img.slots.insert("failed-earlier".into(), Slot::Failed(now - std::time::Duration::from_secs(KEEP_S + 1)));
        img.slots.insert("loading".into(), Slot::Loading(1));
        for url in ["failed-recently", "failed-earlier", "loading"] {
            img.forget_stale_preview(url);
        }
        assert!(img.slots.contains_key("failed-recently"));
        assert!(img.slots.contains_key("loading"));
        assert!(!img.slots.contains_key("failed-earlier"));
    }
}
