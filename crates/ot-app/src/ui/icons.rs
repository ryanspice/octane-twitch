//! White-on-transparent icon atlas (`icons.png`, 320x64, five 64x64 cells), tinted on draw.

use crate::ui::gfx::{Color, Gfx, Texture};

/// Icons packed left-to-right in `icons.png`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Icon {
    Gear = 0,
    Chat = 1,
    Back = 2,
    Refresh = 3,
    ChatOff = 4,
}

const COUNT: f32 = 5.0;

#[derive(Default)]
pub struct Icons {
    tex: Option<Texture>,
}

impl Icons {
    /// Draws `icon` inside the square `(x, y, size, size)`, multiplied by `tint`.
    pub fn draw(&mut self, g: &mut Gfx, icon: Icon, x: f32, y: f32, size: f32, tint: Color) {
        let tex = self.tex.get_or_insert_with(|| {
            let im = image::load_from_memory(include_bytes!("icons.png")).expect("icons").to_rgba8();
            Texture::upload(im.as_raw(), im.width() as i32, im.height() as i32, false, 1.0)
        });
        let i = icon as usize as f32;
        let uv = [i / COUNT, 0.0, (i + 1.0) / COUNT, 1.0];
        g.image_uv_id(tex.id, x, y, size, size, 0.0, tint, uv);
    }
}
