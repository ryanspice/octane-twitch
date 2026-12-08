//! UI building blocks: the flat renderer (`gfx.rs`), the LG webOS minimalism theme
//! (`theme.rs`: tokens and flat panels/buttons), the dynamic cover-art palette
//! (`palette.rs`) behind the accent colour, text (`text.rs`, SDL2_ttf), and the async
//! image loader (`images.rs`).

pub mod gfx;
pub mod glass;
pub use ot_core::emoji;
pub mod icons;
pub mod orbs;
pub mod images;
pub mod palette;
pub mod text;
pub mod theme;
pub mod trace;
