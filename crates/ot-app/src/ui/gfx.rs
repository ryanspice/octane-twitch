//! The renderer, ported from Stremio Origin (`src/ui/gfx.c`, GPL-3.0): every screen draws itself
//! each frame in a 1920x1080 layout space. Quads go into one vertex stream and are flushed when
//! the shader, texture or clip changes. The vertex shader scales the layout space to the actual
//! surface (`uScale`/`uView`), so a 3840x2160 surface renders the same rects at 2x.
//!
//! Three flat GLES2 shaders only — no blur/glass post-processing any more:
//! - `Shape` (SDF rounded rectangles, rings, gradients)
//! - `Image` (SDF rounded images with cover-crop)
//! - `Alpha` (tinted text and other alpha textures)
#![allow(non_snake_case, dead_code)]
use std::ffi::{c_char, c_int, c_uint, c_void, CString};

pub type GLuint = c_uint;
type GLint = c_int;
type GLenum = c_uint;

const GL_FRAGMENT_SHADER: GLenum = 0x8B30;
const GL_VERTEX_SHADER: GLenum = 0x8B31;
const GL_COMPILE_STATUS: GLenum = 0x8B81;
const GL_LINK_STATUS: GLenum = 0x8B82;
const GL_ARRAY_BUFFER: GLenum = 0x8892;
const GL_STREAM_DRAW: GLenum = 0x88E0;
const GL_FLOAT: GLenum = 0x1406;
const GL_UNSIGNED_BYTE: GLenum = 0x1401;
const GL_TRIANGLES: GLenum = 0x0004;
const GL_BLEND: GLenum = 0x0BE2;
const GL_SRC_ALPHA: GLenum = 0x0302;
const GL_ONE_MINUS_SRC_ALPHA: GLenum = 0x0303;
const GL_ONE: GLenum = 1;
const GL_TEXTURE_2D: GLenum = 0x0DE1;
const GL_TEXTURE0: GLenum = 0x84C0;
const GL_RGBA: GLenum = 0x1908;
const GL_ALPHA: GLenum = 0x1906;
const GL_TEXTURE_MIN_FILTER: GLenum = 0x2801;
const GL_TEXTURE_MAG_FILTER: GLenum = 0x2800;
const GL_TEXTURE_WRAP_S: GLenum = 0x2802;
const GL_TEXTURE_WRAP_T: GLenum = 0x2803;
const GL_LINEAR: GLint = 0x2601;
const GL_CLAMP_TO_EDGE: GLint = 0x812F;
const GL_UNPACK_ALIGNMENT: GLenum = 0x0CF5;
const GL_COLOR_BUFFER_BIT: c_uint = 0x4000;
const GL_SCISSOR_TEST: GLenum = 0x0C11;

extern "C" {
    fn glCreateShader(t: GLenum) -> GLuint;
    fn glShaderSource(s: GLuint, n: c_int, src: *const *const c_char, len: *const GLint);
    fn glCompileShader(s: GLuint);
    fn glDeleteShader(s: GLuint);
    fn glGetShaderiv(s: GLuint, p: GLenum, out: *mut GLint);
    fn glGetShaderInfoLog(s: GLuint, n: c_int, len: *mut c_int, log: *mut c_char);
    fn glCreateProgram() -> GLuint;
    fn glDeleteProgram(p: GLuint);
    fn glAttachShader(p: GLuint, s: GLuint);
    fn glLinkProgram(p: GLuint);
    fn glGetProgramiv(p: GLuint, q: GLenum, out: *mut GLint);
    fn glGetAttribLocation(p: GLuint, n: *const c_char) -> GLint;
    fn glGetUniformLocation(p: GLuint, n: *const c_char) -> GLint;
    fn glUseProgram(p: GLuint);
    fn glUniform1f(l: GLint, v: f32);
    fn glUniform2f(l: GLint, a: f32, b: f32);
    fn glUniform1i(l: GLint, v: GLint);
    fn glGenBuffers(n: c_int, b: *mut GLuint);
    fn glDeleteBuffers(n: c_int, b: *const GLuint);
    fn glBindBuffer(t: GLenum, b: GLuint);
    fn glBufferData(t: GLenum, size: isize, data: *const c_void, usage: GLenum);
    fn glEnableVertexAttribArray(i: GLuint);
    fn glVertexAttribPointer(i: GLuint, size: GLint, t: GLenum, norm: u8, stride: c_int, off: *const c_void);
    fn glDrawArrays(mode: GLenum, first: GLint, count: c_int);
    fn glEnable(c: GLenum);
    fn glDisable(c: GLenum);
    fn glBlendFuncSeparate(a: GLenum, b: GLenum, c: GLenum, d: GLenum);
    fn glGenTextures(n: c_int, t: *mut GLuint);
    fn glBindTexture(t: GLenum, x: GLuint);
    fn glTexImage2D(t: GLenum, l: GLint, ifmt: GLint, w: c_int, h: c_int, b: GLint, fmt: GLenum, ty: GLenum, px: *const c_void);
    fn glTexParameteri(t: GLenum, p: GLenum, v: GLint);
    fn glDeleteTextures(n: c_int, t: *const GLuint);
    fn glActiveTexture(t: GLenum);
    fn glPixelStorei(p: GLenum, v: GLint);
    fn glViewport(x: c_int, y: c_int, w: c_int, h: c_int);
    fn glClearColor(r: f32, g: f32, b: f32, a: f32);
    fn glClear(m: c_uint);
    fn glScissor(x: c_int, y: c_int, w: c_int, h: c_int);
}

pub const W: f32 = 1920.0;
pub const H: f32 = 1080.0;

/// 0xAARRGGBB, as Stremio Origin.
pub type Color = u32;
pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
    (a as u32) << 24 | (r as u32) << 16 | (g as u32) << 8 | b as u32
}
pub fn alpha(c: Color, k: f32) -> Color {
    let a = (((c >> 24) & 255) as f32 * k).clamp(0.0, 255.0);
    (c & 0x00ff_ffff) | ((a + 0.5) as u32) << 24
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Vtx {
    x: f32,
    y: f32,
    u: f32,
    v: f32,
    color: [u8; 4], // r g b a (normalized in the shader)
    cx: f32,
    cy: f32,
    hw: f32,
    hh: f32,
    radius: f32,
    soft: f32,
    ring: f32,
    pad: f32,
}

const VS: &str = "attribute vec2 aPos; attribute vec2 aUv; attribute vec4 aCol; attribute vec4 aRect; attribute vec4 aPar;\n\
uniform float uScale; uniform vec2 uView;\n\
varying vec2 vUv; varying vec4 vCol; varying vec4 vRect; varying vec4 vPar; varying vec2 vPos;\n\
void main(){ vUv=aUv; vCol=aCol; vRect=aRect; vPar=aPar; vPos=aPos;\n\
  vec2 p = aPos * uScale; gl_Position = vec4(p.x / uView.x * 2.0 - 1.0, 1.0 - p.y / uView.y * 2.0, 0.0, 1.0); }\n";
const FS_COMMON: &str = "varying vec2 vUv; varying vec4 vCol; varying vec4 vRect; varying vec4 vPar; varying vec2 vPos;\n\
uniform float uScale;\n\
float sdf(){ vec2 q = abs(vPos - vRect.xy) - (vRect.zw - vec2(vPar.x)); return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - vPar.x; }\n\
float cover(float d, float soft){ return 1.0 - smoothstep(-soft, soft, d); }\n";
const FS_SHAPE: &str = "void main(){ float d = sdf(); float s = max(vPar.y, 0.5 / uScale); float a;\n\
  if (vPar.z > 0.0) { float dd = abs(d + vPar.z * 0.5) - vPar.z * 0.5; a = cover(dd, s); }\n\
  else a = cover(d, s);\n\
  gl_FragColor = vec4(vCol.rgb, vCol.a * a); }\n";
const FS_IMAGE: &str = "uniform sampler2D uTex;\n\
void main(){ float d = sdf(); float s = max(vPar.y, 0.5 / uScale); float a = cover(d, s);\n\
  vec4 t = texture2D(uTex, vUv); gl_FragColor = vec4(t.rgb * vCol.rgb, t.a * vCol.a * a); }\n";
const FS_ALPHA: &str = "uniform sampler2D uTex;\n\
void main(){ float t = texture2D(uTex, vUv).a; gl_FragColor = vec4(vCol.rgb, vCol.a * t); }\n";
const PRECISION: &str = "#ifdef GL_ES\nprecision mediump float;\n#endif\n";

#[derive(Clone, Copy, PartialEq)]
enum P {
    Shape = 0,
    Image = 1,
    Alpha = 2,
}

#[derive(Default, Clone, Copy)]
struct Prog {
    prog: GLuint,
    a_pos: GLint,
    a_uv: GLint,
    a_col: GLint,
    a_rect: GLint,
    a_par: GLint,
    u_scale: GLint,
    u_view: GLint,
    u_tex: GLint,
}

pub struct Gfx {
    progs: [Prog; 3],
    vbo: GLuint,
    vtx: Vec<Vtx>,
    cur: Option<P>,
    cur_tex: GLuint,
    bound_prog: GLuint,
    surf_w: i32,
    surf_h: i32,
    scale: f32,
    clips: Vec<[f32; 4]>,
    opacity: Vec<f32>,
    pub draw_calls: u32,
}

fn cs(s: &str) -> CString {
    CString::new(s).unwrap()
}

unsafe fn shader(ty: GLenum, parts: &[&str]) -> GLuint {
    let s = glCreateShader(ty);
    let cstrs: Vec<CString> = parts.iter().map(|p| cs(p)).collect();
    let ptrs: Vec<*const c_char> = cstrs.iter().map(|c| c.as_ptr()).collect();
    glShaderSource(s, ptrs.len() as c_int, ptrs.as_ptr(), std::ptr::null());
    glCompileShader(s);
    let mut ok = 0;
    glGetShaderiv(s, GL_COMPILE_STATUS, &mut ok);
    if ok == 0 {
        let mut log = [0 as c_char; 1024];
        glGetShaderInfoLog(s, 1024, std::ptr::null_mut(), log.as_mut_ptr());
        crate::log(&format!("gfx: shader: {}", std::ffi::CStr::from_ptr(log.as_ptr()).to_string_lossy()));
    }
    s
}

unsafe fn program(fs: &str) -> anyhow::Result<Prog> {
    let v = shader(GL_VERTEX_SHADER, &[PRECISION, VS]);
    let f = shader(GL_FRAGMENT_SHADER, &[PRECISION, FS_COMMON, fs]);
    let p = glCreateProgram();
    glAttachShader(p, v);
    glAttachShader(p, f);
    glLinkProgram(p);
    glDeleteShader(v);
    glDeleteShader(f);
    let mut ok = 0;
    glGetProgramiv(p, GL_LINK_STATUS, &mut ok);
    if ok == 0 {
        glDeleteProgram(p);
        anyhow::bail!("gfx: link failed");
    }
    let a = |n: &str| glGetAttribLocation(p, cs(n).as_ptr());
    let u = |n: &str| glGetUniformLocation(p, cs(n).as_ptr());
    Ok(Prog { prog: p, a_pos: a("aPos"), a_uv: a("aUv"), a_col: a("aCol"), a_rect: a("aRect"), a_par: a("aPar"), u_scale: u("uScale"), u_view: u("uView"), u_tex: u("uTex") })
}

impl Gfx {
    pub fn new(surf_w: i32, surf_h: i32) -> anyhow::Result<Gfx> {
        unsafe {
            let progs = [program(FS_SHAPE)?, program(FS_IMAGE)?, program(FS_ALPHA)?];
            let mut vbo = 0;
            glGenBuffers(1, &mut vbo);
            glBindBuffer(GL_ARRAY_BUFFER, vbo);
            glActiveTexture(GL_TEXTURE0);
            glEnable(GL_BLEND);
            glBlendFuncSeparate(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA, GL_ONE, GL_ONE_MINUS_SRC_ALPHA);
            glViewport(0, 0, surf_w, surf_h);
            Ok(Gfx {
                progs,
                vbo,
                vtx: Vec::with_capacity(24576),
                cur: None,
                cur_tex: 0,
                bound_prog: 0,
                surf_w,
                surf_h,
                scale: surf_w as f32 / W,
                clips: Vec::new(),
                opacity: vec![1.0],
                draw_calls: 0,
            })
        }
    }

    /// Clears (alpha 0 lets the video plane show through).
    pub fn begin(&mut self, clear: Color) {
        self.draw_calls = 0;
        self.bound_prog = 0;
        unsafe {
            glBindBuffer(GL_ARRAY_BUFFER, self.vbo);
            glActiveTexture(GL_TEXTURE0);
            glDisable(GL_SCISSOR_TEST);
            let c = |s: u32| ((clear >> s) & 255) as f32 / 255.0;
            glClearColor(c(16), c(8), c(0), c(24));
            glClear(GL_COLOR_BUFFER_BIT);
        }
    }

    pub fn end(&mut self) {
        self.flush();
    }

    fn flush(&mut self) {
        let Some(p) = self.cur else { return };
        if self.vtx.is_empty() {
            return;
        }
        let pr = self.progs[p as usize];
        let n = self.vtx.len();
        let stride = std::mem::size_of::<Vtx>();
        unsafe {
            if self.bound_prog != pr.prog {
                glUseProgram(pr.prog);
                glUniform1f(pr.u_scale, self.scale);
                glUniform2f(pr.u_view, self.surf_w as f32, self.surf_h as f32);
                if !matches!(p, P::Shape) {
                    glUniform1i(pr.u_tex, 0);
                }
                glBindBuffer(GL_ARRAY_BUFFER, self.vbo);
                let attr = |loc: GLint, cnt: GLint, ty: GLenum, norm: bool, off: usize| {
                    if loc >= 0 {
                        glEnableVertexAttribArray(loc as GLuint);
                        glVertexAttribPointer(loc as GLuint, cnt, ty, norm as u8, stride as c_int, off as *const c_void);
                    }
                };
                attr(pr.a_pos, 2, GL_FLOAT, false, 0);
                attr(pr.a_uv, 2, GL_FLOAT, false, 8);
                attr(pr.a_col, 4, GL_UNSIGNED_BYTE, true, 16);
                attr(pr.a_rect, 4, GL_FLOAT, false, 20);
                attr(pr.a_par, 4, GL_FLOAT, false, 36);
                self.bound_prog = pr.prog;
            }
            if !matches!(p, P::Shape) {
                glBindTexture(GL_TEXTURE_2D, self.cur_tex);
            }
            glBufferData(GL_ARRAY_BUFFER, (n * stride) as isize, self.vtx.as_ptr() as *const c_void, GL_STREAM_DRAW);
            glDrawArrays(GL_TRIANGLES, 0, n as c_int);
        }
        self.draw_calls += 1;
        self.vtx.clear();
    }

    fn want(&mut self, p: P, tex: GLuint) {
        let needs_tex = !matches!(p, P::Shape);
        if self.cur != Some(p) || (needs_tex && self.cur_tex != tex) || self.vtx.len() > 24000 {
            self.flush();
            self.cur = Some(p);
            self.cur_tex = tex;
        }
    }

    fn pack_col(&self, c: Color) -> [u8; 4] {
        let op = *self.opacity.last().unwrap_or(&1.0);
        let c = alpha(c, op);
        [((c >> 16) & 255) as u8, ((c >> 8) & 255) as u8, (c & 255) as u8, (c >> 24) as u8]
    }

    #[allow(clippy::too_many_arguments)]
    fn quad_cols(
        &mut self,
        p: P,
        tex: GLuint,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        c00: [u8; 4],
        c10: [u8; 4],
        c11: [u8; 4],
        c01: [u8; 4],
        radius: f32,
        soft: f32,
        ring: f32,
        pad: f32,
        uv: [f32; 4],
        grow: f32,
    ) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        self.want(p, tex);
        let (cx, cy, hw, hh) = (x + w / 2.0, y + h / 2.0, w / 2.0, h / 2.0);
        let radius = radius.min(hw).min(hh);
        let (x0, y0, x1, y1) = (x - grow, y - grow, x + w + grow, y + h + grow);
        let fu = |xx: f32| uv[0] + (xx - x) / w * (uv[2] - uv[0]);
        let fv = |yy: f32| uv[1] + (yy - y) / h * (uv[3] - uv[1]);
        let mk = |xx: f32, yy: f32, col: [u8; 4]| Vtx {
            x: xx,
            y: yy,
            u: fu(xx),
            v: fv(yy),
            color: col,
            cx,
            cy,
            hw,
            hh,
            radius,
            soft,
            ring,
            pad,
        };
        let (a, b, cc, d) = (mk(x0, y0, c00), mk(x1, y0, c10), mk(x1, y1, c11), mk(x0, y1, c01));
        self.vtx.extend_from_slice(&[a, b, cc, a, cc, d]);
    }

    #[allow(clippy::too_many_arguments)]
    fn quad(&mut self, p: P, tex: GLuint, x: f32, y: f32, w: f32, h: f32, c: Color, radius: f32, soft: f32, ring: f32, uv: [f32; 4], grow: f32) {
        let col = self.pack_col(c);
        self.quad_cols(p, tex, x, y, w, h, col, col, col, col, radius, soft, ring, 0.0, uv, grow);
    }

    /// Vertical gradient (only the player overlay's legibility scrim uses one now).
    pub fn grad_v(&mut self, x: f32, y: f32, w: f32, h: f32, top: Color, bottom: Color) {
        self.rrect_v(x, y, w, h, 0.0, top, bottom);
    }

    /// Rounded rectangle with vertical gradient (`gfx_rrect_v`).
    pub fn rrect_v(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, top: Color, bottom: Color) {
        let (ct, cb) = (self.pack_col(top), self.pack_col(bottom));
        let grow = if r > 0.0 { 1.0 } else { 0.0 };
        self.quad_cols(P::Shape, 0, x, y, w, h, ct, ct, cb, cb, r, 0.0, 0.0, 0.0, [0.0; 4], grow);
    }

    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, c: Color) {
        self.quad(P::Shape, 0, x, y, w, h, c, 0.0, 0.0, 0.0, [0.0; 4], 0.0);
    }

    pub fn rrect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, c: Color) {
        self.quad(P::Shape, 0, x, y, w, h, c, r, 0.0, 0.0, [0.0; 4], 1.0);
    }

    /// Inner outline `t` wide inside the rounded box (`gfx_ring`).
    pub fn ring(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, t: f32, c: Color) {
        self.quad(P::Shape, 0, x, y, w, h, c, r, 0.0, t, [0.0; 4], 1.0);
    }

    /// An outline `t` wide just outside the box (the focus ring).
    pub fn ring_out(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, t: f32, c: Color) {
        self.quad(P::Shape, 0, x - t, y - t, w + 2.0 * t, h + 2.0 * t, c, r + t, 0.0, t, [0.0; 4], 1.0);
    }

    pub fn circle(&mut self, cx: f32, cy: f32, r: f32, c: Color) {
        self.rrect(cx - r, cy - r, 2.0 * r, 2.0 * r, r, c);
    }

    /// An image in a rounded rectangle, cover-cropped to the box's aspect.
    pub fn image(&mut self, tex: &Texture, x: f32, y: f32, w: f32, h: f32, r: f32, tint: Color) {
        let (tw, th) = (tex.w as f32, tex.h as f32);
        let (box_a, tex_a) = (w / h, tw / th);
        let uv = if tex_a > box_a {
            let k = box_a / tex_a;
            [(1.0 - k) / 2.0, 0.0, (1.0 + k) / 2.0, 1.0]
        } else {
            let k = tex_a / box_a;
            [0.0, (1.0 - k) / 2.0, 1.0, (1.0 + k) / 2.0]
        };
        let grow = if r > 0.0 { 1.0 } else { 0.0 };
        self.quad(P::Image, tex.id, x, y, w, h, tint, r, 0.0, 0.0, uv, grow);
    }

    /// Raw GL texture drawn with explicit UVs (animated pictures' sprite sheets).
    pub fn image_uv_id(&mut self, tex_id: GLuint, x: f32, y: f32, w: f32, h: f32, r: f32, tint: Color, uv: [f32; 4]) {
        let grow = if r > 0.0 { 1.0 } else { 0.0 };
        self.quad(P::Image, tex_id, x, y, w, h, tint, r, 0.0, 0.0, uv, grow);
    }

    /// An alpha texture (text) tinted.
    pub fn alpha_tex(&mut self, tex: &Texture, x: f32, y: f32, c: Color) {
        let (w, h) = (tex.w as f32 / tex.density, tex.h as f32 / tex.density);
        self.quad(P::Alpha, tex.id, x, y, w, h, c, 0.0, 0.0, 0.0, [0.0, 0.0, 1.0, 1.0], 0.0);
    }

    /// Clears (x, y, w, h) to alpha 0: the video plane shows through there (the channel page's preview box).
    pub fn punch(&mut self, x: f32, y: f32, w: f32, h: f32) {
        self.clip_push(x, y, w, h);
        unsafe {
            glClearColor(0.0, 0.0, 0.0, 0.0);
            glClear(GL_COLOR_BUFFER_BIT);
        }
        self.clip_pop();
    }

    pub fn clip_push(&mut self, x: f32, y: f32, w: f32, h: f32) {
        self.flush();
        self.clips.push([x, y, w, h]);
        self.apply_clip();
    }

    pub fn clip_pop(&mut self) {
        self.flush();
        self.clips.pop();
        self.apply_clip();
    }

    fn apply_clip(&self) {
        unsafe {
            match self.clips.last() {
                None => glDisable(GL_SCISSOR_TEST),
                Some(&[x, y, w, h]) => {
                    glEnable(GL_SCISSOR_TEST);
                    let s = self.scale;
                    glScissor((x * s) as i32, self.surf_h - ((y + h) * s) as i32, (w * s) as i32, (h * s) as i32);
                }
            }
        }
    }

    pub fn opacity_push(&mut self, k: f32) {
        let cur = *self.opacity.last().unwrap_or(&1.0);
        self.opacity.push(cur * k);
    }

    pub fn opacity_pop(&mut self) {
        if self.opacity.len() > 1 {
            self.opacity.pop();
        }
    }
}

/// A GL texture with its size. `density`: texels per layout unit (text is rendered at the surface's scale).
pub struct Texture {
    pub id: GLuint,
    pub w: i32,
    pub h: i32,
    pub density: f32,
}

impl Texture {
    /// RGBA8 pixels (`alpha_only`: one byte per texel).
    pub fn upload(px: &[u8], w: i32, h: i32, alpha_only: bool, density: f32) -> Texture {
        let mut id = 0;
        unsafe {
            glGenTextures(1, &mut id);
            glBindTexture(GL_TEXTURE_2D, id);
            glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            let fmt = if alpha_only { GL_ALPHA } else { GL_RGBA };
            glTexImage2D(GL_TEXTURE_2D, 0, fmt as GLint, w, h, 0, fmt, GL_UNSIGNED_BYTE, px.as_ptr() as *const c_void);
        }
        Texture { id, w, h, density }
    }
}

impl Drop for Texture {
    fn drop(&mut self) {
        unsafe { glDeleteTextures(1, &self.id) };
    }
}

impl Drop for Gfx {
    fn drop(&mut self) {
        unsafe {
            if self.vbo != 0 {
                glDeleteBuffers(1, &self.vbo);
            }
            for pr in self.progs {
                if pr.prog != 0 {
                    glDeleteProgram(pr.prog);
                }
            }
        }
    }
}
