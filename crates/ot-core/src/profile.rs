//! The TV's saved Twitch sign-in. Keep the existing token.json format across updates.

use serde_json::{json, Value};
use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

const FILE_NAME: &str = "token.json";

pub struct SavedSignIn {
    pub token: String,
    pub login: String,
}

pub fn load(dir: &Path) -> io::Result<Option<SavedSignIn>> {
    let bytes = match fs::read(dir.join(FILE_NAME)) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        r => r?,
    };
    let saved: Value = serde_json::from_slice(&bytes).map_err(|_| ErrorKind::InvalidData)?;
    let token = saved["token"].as_str().filter(|s| !s.is_empty()).ok_or(ErrorKind::InvalidData)?;
    // Older saves and device sign-ins where Twitch could not supply a login still have a usable token.
    let login = saved["login"].as_str().filter(|s| !s.is_empty()).unwrap_or("Profile");
    Ok(Some(SavedSignIn { token: token.into(), login: login.into() }))
}

pub fn save(dir: &Path, token: &str, login: &str) -> io::Result<()> {
    if token.is_empty() {
        return Err(ErrorKind::InvalidInput.into());
    }
    fs::create_dir_all(dir)?;
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    // Use a private file from the first byte, without truncating another writer or a prior good sign-in.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let (tmp, mut file) = loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!(".token-{}-{n}.tmp", std::process::id()));
        match opts.open(&path) {
            Ok(file) => break (path, file),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let result = (|| {
        serde_json::to_writer(&mut file, &json!({ "token": token, "login": login }))?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, dir.join(FILE_NAME))?;
        #[cfg(unix)]
        fs::File::open(dir)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

pub fn clear(dir: &Path) -> io::Result<()> {
    match fs::remove_file(dir.join(FILE_NAME)) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ot-profile-{}-{name}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn reloads_and_replaces_private_sign_in() {
        let dir = dir("roundtrip");
        let dest = dir.join(FILE_NAME);
        fs::write(&dest, br#"{"token":"old"}"#).unwrap();
        let old = load(&dir).unwrap().unwrap();
        assert_eq!(old.token, "old");
        assert_eq!(old.login, "Profile");
        save(&dir, "new", "viewer").unwrap();
        let saved = load(&dir).unwrap().unwrap();
        assert_eq!(saved.token, "new");
        assert_eq!(saved.login, "viewer");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&dest).unwrap().permissions().mode() & 0o777, 0o600);
        }
        clear(&dir).unwrap();
        clear(&dir).unwrap();
        assert!(load(&dir).unwrap().is_none());
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn reports_a_broken_save_and_keeps_it_untouched() {
        let dir = dir("invalid");
        let dest = dir.join(FILE_NAME);
        for broken in ["not json", r#"{"login":"viewer"}"#, r#"{"token":""}"#] {
            fs::write(&dest, broken).unwrap();
            assert_eq!(load(&dir).err().unwrap().kind(), ErrorKind::InvalidData);
            assert_eq!(fs::read_to_string(&dest).unwrap(), broken);
        }
        fs::remove_file(dest).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn failed_replacement_leaves_destination_intact_and_cleans_up_temp() {
        let dir = dir("blocked");
        let dest = dir.join(FILE_NAME);
        fs::create_dir(&dest).unwrap();
        assert!(save(&dir, "new", "viewer").is_err());
        assert!(dest.is_dir());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir(dest).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
