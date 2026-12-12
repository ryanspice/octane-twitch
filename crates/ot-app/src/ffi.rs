//! The few SDL2 / GLES2 / libdl entry points the app needs (linked by soname via stubs on the TV).
#![allow(non_snake_case, dead_code)]

use std::ffi::{c_char, c_int, c_void, CStr, CString};

pub const SDL_INIT_VIDEO: u32 = 0x20;
pub const SDL_WINDOW_OPENGL: u32 = 0x2;
pub const SDL_WINDOW_FULLSCREEN: u32 = 0x1;
pub const SDL_QUIT: u32 = 0x100;
pub const SDL_APP_WILLENTERBACKGROUND: u32 = 0x103;
pub const SDL_APP_DIDENTERBACKGROUND: u32 = 0x104;
pub const SDL_APP_DIDENTERFOREGROUND: u32 = 0x106;
pub const SDL_WINDOWEVENT: u32 = 0x200;
pub const SDL_WINDOWEVENT_SHOWN: u8 = 1;
pub const SDL_WINDOWEVENT_HIDDEN: u8 = 2;
pub const SDL_WINDOWEVENT_MINIMIZED: u8 = 7;
pub const SDL_WINDOWEVENT_RESTORED: u8 = 9;
pub const SDL_KEYDOWN: u32 = 0x300;
pub const SDL_KEYUP: u32 = 0x301;
pub const SDL_TEXTINPUT: u32 = 0x303;
pub const SDL_MOUSEMOTION: u32 = 0x400;
pub const SDL_MOUSEBUTTONDOWN: u32 = 0x401;
pub const SDL_MOUSEWHEEL: u32 = 0x403;
pub const SDL_GL_CONTEXT_MAJOR_VERSION: c_int = 17;
pub const SDL_GL_CONTEXT_PROFILE_MASK: c_int = 21;
pub const SDL_GL_CONTEXT_PROFILE_ES: c_int = 4;
pub const SDL_GL_ALPHA_SIZE: c_int = 3;
pub const SDL_DISABLE: c_int = 0;
pub const SDL_ENABLE: c_int = 1;

pub const GL_COLOR_BUFFER_BIT: u32 = 0x4000;
pub const GL_SCISSOR_TEST: u32 = 0x0C11;

#[repr(C)]
pub struct SdlRect {
    pub x: c_int,
    pub y: c_int,
    pub w: c_int,
    pub h: c_int,
}

/// SDL_Event is a 56-byte union; we read the type and the key fields by offset.
#[repr(C, align(8))]
pub struct SdlEvent(pub [u8; 56]);

/// SDL-webOS reports app and window transitions together. Other SDL backends may report either.
#[derive(Default)]
pub struct Visibility {
    app_background: bool,
    window_hidden: bool,
    window_minimized: bool,
}

impl Visibility {
    pub fn active(&self) -> bool {
        !(self.app_background || self.window_hidden || self.window_minimized)
    }

    /// Returns the new visibility only on a transition. Keyboard and mouse focus can change under TV overlays.
    pub fn update(&mut self, ev: &SdlEvent) -> Option<bool> {
        let was_active = self.active();
        match ev.kind() {
            SDL_APP_WILLENTERBACKGROUND | SDL_APP_DIDENTERBACKGROUND => self.app_background = true,
            SDL_APP_DIDENTERFOREGROUND => self.app_background = false,
            SDL_WINDOWEVENT => match ev.0[12] { // SDL_WindowEvent.event
                SDL_WINDOWEVENT_SHOWN => self.window_hidden = false,
                SDL_WINDOWEVENT_HIDDEN => self.window_hidden = true,
                SDL_WINDOWEVENT_MINIMIZED => self.window_minimized = true,
                SDL_WINDOWEVENT_RESTORED => self.window_minimized = false,
                _ => {}
            },
            _ => {}
        }
        (self.active() != was_active).then(|| self.active())
    }
}

/// SDL_DisplayMode (SDL_video.h): pixel format, size in pixels, refresh rate, driver data.
#[repr(C)]
pub struct SdlDisplayMode {
    pub format: u32,
    pub w: c_int,
    pub h: c_int,
    pub refresh_rate: c_int,
    pub driver_data: *mut c_void,
}

impl SdlEvent {
    pub fn kind(&self) -> u32 {
        u32::from_ne_bytes(self.0[0..4].try_into().unwrap())
    }
    pub fn u32_at(&self, off: usize) -> u32 {
        u32::from_ne_bytes(self.0[off..off + 4].try_into().unwrap())
    }
    pub fn i32_at(&self, off: usize) -> i32 {
        self.u32_at(off) as i32
    }
    /// SDL_TextInputEvent's text (char[32] at 12).
    pub fn text(&self) -> String {
        let b = &self.0[12..44];
        let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
        String::from_utf8_lossy(&b[..n]).into_owned()
    }
}

extern "C" {
    pub fn SDL_Init(flags: u32) -> c_int;
    pub fn SDL_Quit();
    pub fn SDL_GetError() -> *const c_char;
    pub fn SDL_SetHint(name: *const c_char, value: *const c_char) -> c_int;
    pub fn SDL_GL_SetAttribute(attr: c_int, value: c_int) -> c_int;
    pub fn SDL_CreateWindow(title: *const c_char, x: c_int, y: c_int, w: c_int, h: c_int, flags: u32) -> *mut c_void;
    pub fn SDL_GL_CreateContext(w: *mut c_void) -> *mut c_void;
    pub fn SDL_GL_SwapWindow(w: *mut c_void);
    pub fn SDL_GL_SetSwapInterval(i: c_int) -> c_int;
    pub fn SDL_PollEvent(e: *mut SdlEvent) -> c_int;
    pub fn SDL_GetWindowSize(w: *mut c_void, x: *mut c_int, y: *mut c_int);
    pub fn SDL_GetCurrentDisplayMode(display_index: c_int, mode: *mut SdlDisplayMode) -> c_int;
    pub fn SDL_GL_GetDrawableSize(w: *mut c_void, x: *mut c_int, y: *mut c_int);
    pub fn SDL_StartTextInput();
    pub fn SDL_StopTextInput();
    pub fn SDL_ShowCursor(toggle: c_int) -> c_int;

    pub fn glClearColor(r: f32, g: f32, b: f32, a: f32);
    pub fn glClear(mask: u32);
    pub fn glViewport(x: c_int, y: c_int, w: c_int, h: c_int);
    pub fn glScissor(x: c_int, y: c_int, w: c_int, h: c_int);
    pub fn glEnable(cap: u32);
    pub fn glDisable(cap: u32);

    pub fn dlopen(name: *const c_char, flags: c_int) -> *mut c_void;
    pub fn dlsym(h: *mut c_void, name: *const c_char) -> *mut c_void;
}

pub const RTLD_NOW: c_int = 2;

pub fn sdl_error() -> String {
    unsafe { CStr::from_ptr(SDL_GetError()).to_string_lossy().into_owned() }
}

pub fn cstr(s: &str) -> CString {
    CString::new(s).unwrap()
}

/// dlsym into a typed fn pointer (`None` when missing).
pub unsafe fn sym<T: Copy>(lib: *mut c_void, name: &str) -> Option<T> {
    let p = dlsym(lib, cstr(name).as_ptr());
    if p.is_null() {
        None
    } else {
        Some(std::mem::transmute_copy(&p))
    }
}
