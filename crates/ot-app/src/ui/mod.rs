//! UI building blocks: renderer (port of Stremio Origin `gfx.c`), Liquid Glass (`glass.rs`),
//! dynamic cover-art palette (`palette.rs`), breathing ambient orbs (`orbs.rs`), text (`SDL2_ttf`),
//! and async image loader.

pub mod gfx;
pub use ot_core::emoji;
pub mod glass;
pub mod icons;
pub mod images;
pub mod orbs;
pub mod palette;
pub mod text;
#[cfg(feature = "traced-loading")]
pub mod trace;
