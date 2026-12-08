//! Breathing ambient color orbs driven by critically damped springs that react to D-pad navigation,
//! ported from Stremio Origin (`src/ui/orbs.c`, GPL-3.0).

use super::gfx::{alpha, Gfx};
use super::palette::{col_mix, cos_f32, sin_f32, Accent};

const TAU: f32 = std::f32::consts::TAU;
const BASE_W: [f32; 2] = [2100.0, 2000.0];
const ASPECT: f32 = 0.76;
const OP: [f32; 2] = [0.42, 0.34];

#[derive(Clone, Copy)]
pub enum OrbPush {
    Left,
    Right,
    Up,
    Down,
    Ok,
    Back,
    TabLeft,
    TabRight,
}

pub struct Orbs {
    t: f32,
    placed: bool,
    p: [[f32; 4]; 2],
    v: [[f32; 4]; 2],
}

impl Orbs {
    pub fn new() -> Self {
        Self { t: 0.0, placed: false, p: [[0.0; 4]; 2], v: [[0.0; 4]; 2] }
    }

    fn orbit(i: usize, t: f32, layout: usize) -> (f32, f32, f32) {
        const CORNERS: [[[f32; 2]; 2]; 2] = [
            [[-60.0, -40.0], [1980.0, 1120.0]],
            [[1980.0, -40.0], [-60.0, 1120.0]],
        ];
        let c = CORNERS[layout % 2][i];
        let sx = if c[0] < 960.0 { 1.0 } else { -1.0 };
        let sy = if c[1] < 540.0 { 1.0 } else { -1.0 };
        let fi = i as f32;
        let ph = fi * 2.1 + t * TAU / 16.0;
        let r = 300.0 + 110.0 * sin_f32(t * TAU / 13.0 + fi);
        let along = 340.0 * sin_f32(t * TAU / 19.0 + fi * 1.7);
        let down = 200.0 * sin_f32(t * TAU / 17.0 + fi * 0.6);
        let x = c[0] + r * cos_f32(ph) * 1.25 + sx * (120.0 + along);
        let y = c[1] + r * sin_f32(ph) * 0.8 + sy * (60.0 + down);
        let deg = -20.0 + 18.0 * sin_f32(t * TAU / 25.0 + fi * 1.3);
        (x, y, deg)
    }

    fn target(&self, i: usize, layout: usize, spread: f32) -> [f32; 4] {
        let (x, y, deg) = Self::orbit(i, self.t, layout);
        let sp = spread.max(1.0);
        [
            960.0 + (x - 960.0) / sp,
            540.0 + (y - 540.0) / sp,
            BASE_W[i] * (1.0 + 0.125 * (sp - 1.0)),
            deg,
        ]
    }

    pub fn step(&mut self, dt: f32, layout: usize, spread: f32) {
        let dt = dt.min(0.05);
        if !self.placed {
            for i in 0..2 {
                self.p[i] = self.target(i, layout, spread);
                self.v[i] = [0.0; 4];
            }
            self.placed = true;
        }
        self.t += dt;
        let om = 4.2f32; // critically damped spring frequency
        for i in 0..2 {
            let tg = self.target(i, layout, spread);
            for c in 0..4 {
                let acc = om * om * (tg[c] - self.p[i][c]) - 2.0 * om * self.v[i][c];
                self.v[i][c] += acc * dt;
                self.p[i][c] += self.v[i][c] * dt;
            }
        }
    }

    pub fn push(&mut self, kind: OrbPush, strength: f32) {
        let s = strength * 2.4;
        for i in 0..2 {
            let inx = 960.0 - self.p[i][0];
            let iny = 540.0 - self.p[i][1];
            let v = &mut self.v[i];
            match kind {
                OrbPush::Left => {
                    v[0] -= 520.0 * s;
                    v[3] -= 10.0 * s;
                }
                OrbPush::Right => {
                    v[0] += 520.0 * s;
                    v[3] += 10.0 * s;
                }
                OrbPush::Up => v[1] -= 420.0 * s,
                OrbPush::Down => v[1] += 420.0 * s,
                OrbPush::Ok => {
                    v[0] += inx * 1.1 * s;
                    v[1] += iny * 1.1 * s;
                    v[2] -= 500.0 * s;
                }
                OrbPush::Back => {
                    v[0] -= inx * 0.8 * s;
                    v[1] -= iny * 0.8 * s;
                    v[2] += 700.0 * s;
                }
                OrbPush::TabLeft => {
                    v[0] -= 1200.0 * s;
                    v[3] -= 32.0 * s;
                    v[2] += 260.0 * s;
                }
                OrbPush::TabRight => {
                    v[0] += 1200.0 * s;
                    v[3] += 32.0 * s;
                    v[2] += 260.0 * s;
                }
            }
        }
    }

    pub fn draw(&self, g: &mut Gfx, intensity: f32, accent: &Accent) {
        if intensity <= 0.002 {
            return;
        }
        let rad_id = g.radial_tex_id();
        for i in 0..2 {
            let w = self.p[i][2];
            let h = w * ASPECT;
            let c = if i == 0 {
                col_mix(accent.acc2, 0xffff_ffff, 0.12)
            } else {
                accent.acc
            };
            g.alpha_tex_rot_id(
                rad_id,
                self.p[i][0] - w * 0.5,
                self.p[i][1] - h * 0.5,
                w,
                h,
                self.p[i][3],
                alpha(c, OP[i] * intensity),
            );
        }
    }
}
