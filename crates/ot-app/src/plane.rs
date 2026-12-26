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
}

static PLANE: OnceLock<Plane> = OnceLock::new();
type Destination = (i32, i32, i32, i32);
static LAST: std::sync::Mutex<Option<Destination>> = std::sync::Mutex::new(None);

/// A newly attached decoder can reset the destination to full screen.
pub fn invalidate() {
    *LAST.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

pub fn init(id: &str, set: SetFn) {
    if let Ok(id) = CString::new(id) {
        let _ = PLANE.set(Plane { id, set });
    }
}

/// True on webOS 5+ where an exported video window is available for repositioning.
pub fn available() -> bool {
    PLANE.get().is_some()
}

/// The picture at (x, y, w, h) of the 1920x1080 screen.
pub fn set(x: i32, y: i32, w: i32, h: i32) {
    let Some(p) = PLANE.get() else { return };
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if *last == Some((x, y, w, h)) {
            return;
        }
        *last = Some((x, y, w, h));
    }
    let mut src = SdlRect { x: 0, y: 0, w: 1920, h: 1080 };
    let mut dst = SdlRect { x, y, w, h };
    unsafe {
        (p.set)(p.id.as_ptr(), &mut src, &mut dst);
    }
}

pub fn full() {
    set(0, 0, 1920, 1080);
}
