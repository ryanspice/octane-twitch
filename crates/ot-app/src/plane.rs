//! Where the video plane shows: the exported window's destination rectangle (Stremio Origin video_webos.c
//! apply_plane_now: the whole frame as the source, never NULL). The live player puts the picture at 1440 wide
//! beside the chat (bolli player.ts), full screen otherwise.

use std::ffi::{c_char, CString};
use std::sync::OnceLock;

use crate::ffi::SdlRect;

pub type SetFn = unsafe extern "C" fn(*const c_char, *mut SdlRect, *mut SdlRect) -> u32;

struct Plane {
    id: CString,
    set: SetFn,
    /// Physical surface pixels per 1920x1080 layout unit (2.0 on a 3840x2160 surface, 1.0 on 1080p).
    scale: f32,
}

static PLANE: OnceLock<Plane> = OnceLock::new();
type Rect = (i32, i32, i32, i32);
static LAST: std::sync::Mutex<Option<Rect>> = std::sync::Mutex::new(None);

/// The compositor may recreate the surface when another app takes focus or
/// a new decoder binds. Reassert even a geometrically identical placement.
pub fn invalidate() {
    *LAST.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

pub fn init(id: &str, set: SetFn, scale: f32) {
    if let Ok(id) = CString::new(id) {
        let _ = PLANE.set(Plane { id, set, scale: if scale > 0.0 { scale } else { 1.0 } });
    }
}

pub fn can_position() -> bool {
    PLANE.get().is_some()
}

/// The picture at (x, y, w, h) of the 1920x1080 screen.
pub fn set(x: i32, y: i32, w: i32, h: i32) {
    let Some(p) = PLANE.get() else { return };
    let rect = (x, y, w, h);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if *last == Some(rect) { return; }
    let mut src = SdlRect { x: 0, y: 0, w: 1920, h: 1080 };
    // The destination is in surface pixels: the same logical rect, scaled to the surface (identity at 1080p).
    let s = p.scale;
    let scaled = |v: i32| ((v as f32 * s).round() as i32).max(1);
    let mut dst = SdlRect { x: (x as f32 * s).round() as i32, y: (y as f32 * s).round() as i32, w: scaled(w), h: scaled(h) };
    unsafe {
        (p.set)(p.id.as_ptr(), &mut src, &mut dst);
    }
    *last = Some(rect);
}

pub fn full() {
    set(0, 0, 1920, 1080);
}
