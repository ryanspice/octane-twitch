//! Platform-free core of the native Twitch client: everything here builds and is tested on the PC.
//!
//! - [`config`]: the values Twitch may change (client id, player types, usher parameters, ad markers),
//!   with built-in defaults that a JSON file can override at runtime (ytnative's clients.json idea).
//! - [`twitch`]: GQL (guest or signed in) and usher (playback token -> master playlist).
//! - [`hls`]: master / media playlist parsing, Twitch's stitched-ad markers.
//! - [`timeline`]: the ad-free output playlist built from a main and a backup upstream.
//! - [`live`]: the upstream pollers that feed the timeline.

pub mod auth;
mod break_vod;
pub mod browse;
pub mod chat;
pub mod chatlayout;
pub mod chatmsg;
pub mod config;
pub mod emoji;
pub mod emotes;
pub mod favorites;
pub mod follow;
pub mod gate;
pub mod heldok;
pub mod history;
pub mod hls;
pub mod http;
pub mod i18n;
pub mod laststream;
pub mod live;
pub mod points;
pub mod pointer;
pub mod prefs;
pub mod profile;
pub mod server;
pub mod screensaver;
pub mod timeline;
pub mod twitch;
pub mod update;
pub mod vod;
pub mod vodchat;
pub mod vodplay;
pub mod watchdog;
