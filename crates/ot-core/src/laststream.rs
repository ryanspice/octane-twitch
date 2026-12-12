//! The stream that was playing when Octane last closed (`last-stream.json` in the app's `data/`
//! directory), so the next launch can return to it at once — including after an unexpected
//! close. Written when a stream or video starts, cleared when the viewer leaves the player for
//! good, when the stream ends or fails, or on sign-out. A past broadcast's place is kept
//! separately (`resume.json`, `vodplay`), as before.

use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::Path;

/// File name inside the app's `data/` directory.
pub const FILE_NAME: &str = "last-stream.json";

/// What kind of stream was playing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LastKind {
    /// A live channel: `id` and `login` are the channel login.
    Live,
    /// A past broadcast: `id` is the video id, `login` its channel.
    Video,
    /// A clip: `id` is the clip slug, `login` its channel.
    Clip,
}

/// The stream to return to on the next launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastStream {
    pub kind: LastKind,
    /// Live: the channel login. Video: the video id. Clip: the clip slug.
    pub id: String,
    /// The channel login (for a live stream, the same as `id`).
    pub login: String,
    /// The card's title, kept for the player's overlay (may be empty).
    pub title: String,
    /// The card's preview picture address, kept for the overlay (may be empty).
    pub image: String,
}

impl LastStream {
    /// A live channel's record.
    pub fn live(login: &str, title: &str, image: &str) -> Self {
        Self {
            kind: LastKind::Live,
            id: login.to_string(),
            login: login.to_string(),
            title: title.to_string(),
            image: image.to_string(),
        }
    }

    /// Loads the record from `<dir>/last-stream.json`; a missing, unreadable or invalid file
    /// means there is nothing to return to.
    pub fn load(dir: &Path) -> Option<Self> {
        let raw = fs::read_to_string(dir.join(FILE_NAME)).ok()?;
        let rec: Self = serde_json::from_str(&raw).ok()?;
        rec.valid().then_some(rec)
    }

    /// Saves the record (atomically, through `atomic_write_json`). An invalid record is refused.
    pub fn save(&self, dir: &Path) -> io::Result<()> {
        if !self.valid() {
            return Err(ErrorKind::InvalidInput.into());
        }
        crate::favorites::atomic_write_json(dir, FILE_NAME, self)
    }

    /// Drops the record; a missing file is already dropped.
    pub fn clear(dir: &Path) -> io::Result<()> {
        match fs::remove_file(dir.join(FILE_NAME)) {
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }

    /// Bounded, unusable records are dropped on load: an id or login to play from, short
    /// single-line strings, and only an HTTP(S) picture address.
    fn valid(&self) -> bool {
        let bounded = |s: &str, max: usize| s.len() <= max && !s.chars().any(|c| c.is_control());
        let id_ok = !self.id.is_empty()
            && bounded(&self.id, 128)
            && !self.id.chars().any(|c| c.is_whitespace());
        let login_ok = bounded(&self.login, 64) && !self.login.chars().any(|c| c.is_whitespace());
        let live_login = self.kind != LastKind::Live || (!self.login.is_empty() && self.login == self.id);
        bounded(&self.title, 256)
            && bounded(&self.image, 1024)
            && (self.image.is_empty() || self.image.starts_with("http://") || self.image.starts_with("https://"))
            && id_ok
            && login_ok
            && live_login
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("ot_laststream_test_{}_{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&p);
        p
    }

    #[test]
    fn roundtrip_clear_and_missing() {
        let dir = temp_dir("roundtrip");
        assert_eq!(LastStream::load(&dir), None);

        let rec = LastStream::live("channel_x", "A title", "https://img.example/x.jpg");
        rec.save(&dir).unwrap();
        assert_eq!(LastStream::load(&dir), Some(rec));

        let vod = LastStream {
            kind: LastKind::Video,
            id: "1234567890".into(),
            login: "channel_x".into(),
            title: "A broadcast".into(),
            image: String::new(),
        };
        vod.save(&dir).unwrap();
        assert_eq!(LastStream::load(&dir), Some(vod));

        LastStream::clear(&dir).unwrap();
        LastStream::clear(&dir).unwrap();
        assert_eq!(LastStream::load(&dir), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_records_are_refused() {
        let dir = temp_dir("invalid");
        let broken = [
            "{ not json",
            r#"{"kind":"live","id":"","login":"","title":"","image":""}"#,
            r#"{"kind":"live","id":"has space","login":"has space","title":"","image":""}"#,
            r#"{"kind":"live","id":"channel_x","login":"other","title":"","image":""}"#,
            r#"{"kind":"movie","id":"channel_x","login":"channel_x","title":"","image":""}"#,
        ];
        fs::create_dir_all(&dir).unwrap();
        for raw in broken {
            fs::write(dir.join(FILE_NAME), raw).unwrap();
            assert_eq!(LastStream::load(&dir), None, "{raw}");
        }
        // An overlong title is not saved either.
        let mut rec = LastStream::live("channel_x", &"x".repeat(300), "");
        assert_eq!(LastStream::load(&dir), None);
        assert!(rec.save(&dir).is_err());
        rec.title = "short".into();
        rec.save(&dir).unwrap();
        assert!(LastStream::load(&dir).is_some());
        let _ = fs::remove_dir_all(&dir);
    }
}
