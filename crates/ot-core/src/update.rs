//! Updates: the newest release's Homebrew Channel manifest (the one `tools/mkipk.py` attaches to every GitHub
//! Release under a fixed name), comparing versions, a version's notes from CHANGELOG.md, and what the app keeps
//! between runs (the last version it showed the notes of, the day it last looked). bolli has no updater: the TV's
//! store updates Twitch's app. Installing is the app's part (the Homebrew Channel service over Luna). Pure but for
//! [`fetch_latest`], so it is tested on the PC.

use crate::favorites::atomic_write_json;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// The newest release's manifest: GitHub redirects `latest` to the newest non-draft, non-prerelease release.
pub const MANIFEST_URL: &str = concat!(env!("CARGO_PKG_REPOSITORY"),
    "/releases/latest/download/io.github.andreswhr.octane.twitch.manifest.json");

/// Where the app keeps [`State`] (`data/update.json`).
pub const STATE_FILE: &str = "update.json";

/// A release as its manifest gives it.
#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub version: String,
    pub ipk_url: String,
    /// The ipk's SHA-256 (hex): the Homebrew Channel refuses a download that does not match.
    pub sha256: String,
}

/// Reads a manifest (webosbrew PackageManifest, as `tools/mkipk.py` writes it); `app_id` must match its `id`. The
/// ipk is fetched over HTTPS only; `loopback` also allows `http://127.0.0.1` (the app's test builds).
pub fn parse_manifest(json: &str, app_id: &str, loopback: bool) -> anyhow::Result<Release> {
    let v: serde_json::Value = serde_json::from_str(json)?;
    anyhow::ensure!(v["id"].as_str() == Some(app_id), "manifest is for another app");
    let version = v["version"].as_str().filter(|s| parse_version(s).is_some()).ok_or_else(|| anyhow::anyhow!("manifest has no version"))?;
    let ipk_url = v["ipkUrl"].as_str().filter(|s| s.starts_with("https://") || (loopback && s.starts_with("http://127.0.0.1:"))).ok_or_else(|| anyhow::anyhow!("manifest has no https ipkUrl"))?;
    let sha256 = v["ipkHash"]["sha256"]
        .as_str()
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| anyhow::anyhow!("manifest has no sha256"))?;
    Ok(Release { version: version.into(), ipk_url: ipk_url.into(), sha256: sha256.to_ascii_lowercase() })
}

/// `major.minor.patch` (a leading `v` allowed); anything else (pre-release tags included) is not a version here.
pub fn parse_version(s: &str) -> Option<(u64, u64, u64)> {
    let mut it = s.trim().trim_start_matches('v').split('.').map(|p| p.parse::<u64>().ok());
    let v = (it.next()??, it.next()??, it.next()??);
    it.next().is_none().then_some(v)
}

/// Whether `candidate` is strictly newer than `current` (never a downgrade, never the same version again).
pub fn is_newer(candidate: &str, current: &str) -> bool {
    matches!((parse_version(candidate), parse_version(current)), (Some(a), Some(b)) if a > b)
}

/// The points of `version`'s section in a Keep a Changelog file (`## [x.y.z]` up to the next `## `), each point's
/// wrapped lines joined into one. Empty when the section is missing.
pub fn notes(changelog: &str, version: &str) -> Vec<String> {
    let head = format!("## [{version}]");
    let mut out: Vec<String> = Vec::new();
    let mut inside = false;
    for line in changelog.lines() {
        if line.starts_with("## ") {
            if inside {
                break;
            }
            inside = line.trim_end() == head || line.starts_with(&format!("{head} "));
            continue;
        }
        if !inside {
            continue;
        }
        let l = line.trim();
        if let Some(point) = l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")) {
            out.push(point.trim().to_string());
        } else if !l.is_empty() {
            if let Some(last) = out.last_mut() {
                last.push(' ');
                last.push_str(l);
            }
        }
    }
    out
}

/// What the app keeps between runs about updates.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// The version whose notes were shown (or that was installed fresh: nothing to show).
    pub last_seen: Option<String>,
    /// The day (days since 1970, UTC) the app last looked for a newer release on its own.
    pub checked_day: u64,
}

impl State {
    /// Loads `<dir>/update.json`; None when the file is missing or unreadable.
    pub fn load(dir: &Path) -> Option<State> {
        serde_json::from_str(&std::fs::read_to_string(dir.join(STATE_FILE)).ok()?).ok()
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        atomic_write_json(dir, STATE_FILE, self)
    }
}

/// Whether the notes of `current` are due: `state` as loaded, `had_prefs` whether the app had settings saved
/// before this run. No state but settings: an update from a version before this file (show them). Neither: a fresh
/// install (nothing to show). The notes themselves must not be empty.
pub fn notes_due(state: Option<&State>, had_prefs: bool, current: &str, notes: &[String]) -> bool {
    if notes.is_empty() {
        return false;
    }
    match state.and_then(|s| s.last_seen.as_deref()) {
        Some(seen) => seen != current,
        None => state.is_none() && had_prefs,
    }
}

/// The fork shares an app ID with upstream. A matching ID alone cannot
/// tell us whether an install would replace the fork with a different build.
fn channel_release(body: &str, app_id: &str) -> anyhow::Result<Release> {
    let release = parse_manifest(body, app_id, false)?;
    let version = &release.version;
    let expected = format!("{}/releases/download/v{version}/{app_id}_{version}_arm.ipk", env!("CARGO_PKG_REPOSITORY"));
    anyhow::ensure!(release.ipk_url == expected, "unexpected release channel or package");
    Ok(release)
}

/// A fork without a published manifest yet has no downloadable release.
pub fn fetch_latest(agent: &crate::http::Agent, url: &str, app_id: &str, loopback: bool) -> anyhow::Result<Option<Release>> {
    if loopback && url.starts_with("http://127.0.0.1:") {
        return parse_manifest(&crate::http::get_text(agent, url)?, app_id, true).map(Some);
    }
    anyhow::ensure!(url == MANIFEST_URL, "unexpected update source");
    match crate::http::get_text(agent, url) {
        Ok(body) => channel_release(&body, app_id).map(Some),
        Err(e) if crate::http::status(&e) == Some(404) => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "io.github.andreswhr.octane.twitch";

    fn manifest(version: &str, hash: &str) -> String {
        format!(
            r#"{{"id":"{ID}","version":"{version}","type":"native","ipkUrl":"https://github.com/x/y/releases/download/v{version}/a.ipk","ipkHash":{{"sha256":"{hash}"}}}}"#
        )
    }

    #[test]
    fn fork_channel_accepts_only_the_matching_release_package() {
        let repo = env!("CARGO_PKG_REPOSITORY");
        assert!(MANIFEST_URL.starts_with(&format!("{repo}/releases/latest/download/")));
        let body = manifest("0.5.0", &"b".repeat(64))
            .replace("https://github.com/x/y", repo).replace("a.ipk", &format!("{ID}_0.5.0_arm.ipk"));
        assert!(channel_release(&body, ID).is_ok());
        for other in [body.replace(repo, "https://github.com/other/octane-twitch"),
                      body.replace("/v0.5.0/", "/v0.4.2/"), body.replace("_arm.ipk", "_arm-debug.ipk")] {
            assert!(channel_release(&other, ID).is_err());
        }
    }

    #[test]
    fn manifest_reads_release() {
        let h = "0952ED982048160c739175d1dd3414116bf16b629b443affcd4f895e02266877";
        let r = parse_manifest(&manifest("0.3.1", h), ID, false).unwrap();
        assert_eq!(r.version, "0.3.1");
        assert!(r.ipk_url.ends_with("/v0.3.1/a.ipk"));
        assert_eq!(r.sha256, h.to_ascii_lowercase());
    }

    #[test]
    fn manifest_refuses_bad_input() {
        let h = "a".repeat(64);
        assert!(parse_manifest(&manifest("0.3.1", &h), "other.app", false).is_err());
        assert!(parse_manifest(&manifest("0.3.1", "abc"), ID, false).is_err());
        assert!(parse_manifest(&manifest("latest", &h), ID, false).is_err());
        assert!(parse_manifest(&manifest("0.3.1", &h).replace("https://", "http://"), ID, true).is_err());
        assert!(parse_manifest("not json", ID, false).is_err());
        let local = manifest("0.3.1", &h).replace("https://github.com/x/y/releases/download/v0.3.1", "http://127.0.0.1:8097");
        assert!(parse_manifest(&local, ID, false).is_err());
        assert!(parse_manifest(&local, ID, true).is_ok());
    }

    #[test]
    fn versions_compare_numerically() {
        assert_eq!(parse_version("v1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_version("1.2"), None);
        assert_eq!(parse_version("1.2.3.4"), None);
        assert_eq!(parse_version("1.2.3-beta"), None);
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("1.0.0", "0.99.99"));
        assert!(!is_newer("0.3.0", "0.3.0"));
        assert!(!is_newer("0.2.1", "0.3.0"));
        assert!(!is_newer("junk", "0.3.0"));
        assert!(!is_newer("0.4.0", "junk"));
    }

    #[test]
    fn notes_take_one_section_and_join_wrapped_points() {
        let md = "# Changelog\n\nIntro.\n\n## [Unreleased]\n\n- Next.\n\n## [0.3.0]\n\n- One: a point that\n  wraps.\n- Two.\n\n## [0.2.1]\n\n- Old.\n";
        assert_eq!(notes(md, "0.3.0"), vec!["One: a point that wraps.", "Two."]);
        assert_eq!(notes(md, "0.2.1"), vec!["Old."]);
        assert!(notes(md, "9.9.9").is_empty());
        assert!(notes("## [0.3.0] - 2026-12-01\n- Dated.\n", "0.3.0") == vec!["Dated."]);
        assert!(notes("## [0.3.00]\n- No.\n", "0.3.0").is_empty());
    }

    #[test]
    fn notes_due_by_state() {
        let n = vec!["x".to_string()];
        let seen = |v: &str| State { last_seen: Some(v.into()), checked_day: 0 };
        assert!(!notes_due(None, false, "0.3.0", &n), "fresh install");
        assert!(notes_due(None, true, "0.3.0", &n), "update from before update.json");
        assert!(!notes_due(Some(&seen("0.3.0")), true, "0.3.0", &n));
        assert!(notes_due(Some(&seen("0.2.1")), true, "0.3.0", &n));
        assert!(!notes_due(Some(&State::default()), true, "0.3.0", &n), "state kept, nothing seen: not an update");
        assert!(!notes_due(Some(&seen("0.2.1")), true, "0.3.0", &[]), "no notes");
    }

    #[test]
    fn state_round_trips() {
        let dir = std::env::temp_dir().join(format!("ot-update-{}", std::process::id()));
        assert_eq!(State::load(&dir), None);
        let s = State { last_seen: Some("0.3.0".into()), checked_day: 20_000 };
        s.save(&dir).unwrap();
        assert_eq!(State::load(&dir), Some(s));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
