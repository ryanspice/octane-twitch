//! Values Twitch can change without notice. Defaults are built in; `Config::from_json` overrides any
//! subset, so a fix can ship as a small JSON file fetched at startup instead of a new release.

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Twitch's TV app client id (a sign-in token only works with the id it was made for).
    pub client_id: String,
    /// `platform` in the token params (what Twitch's LG app sends).
    pub platform: String,
    pub user_agent: String,
    /// Player type for the main (best quality) stream, asked as a guest.
    pub main_player_type: String,
    /// Backup player types/platforms tried in order while the main one carries an ad break.
    pub backup: Vec<Way>,
    /// Extra usher query pairs (besides token/sig/player_type).
    pub usher_params: Vec<(String, String)>,
    /// A segment whose EXTINF title is not this one is stitched in (an ad).
    pub live_title: String,
    /// Substring in a DATERANGE CLASS that marks an ad.
    pub ad_class: String,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Way {
    pub player_type: String,
    pub platform: String,
}

impl Default for Config {
    fn default() -> Self {
        let p = |k: &str, v: &str| (k.to_string(), v.to_string());
        Config {
            client_id: "ue6666qo983tsx6so1t0vnawi233wa".into(),
            platform: "lg_web_tv".into(),
            user_agent: "Mozilla/5.0 (Web0S; Linux/SmartTV) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/108.0 Safari/537.36 WebAppManager".into(),
            main_player_type: "popout".into(),
            // Highest-quality clean-first order, measured 2026-12-08 (fresh guest
            // tokens on illojuan/auronplay/papaplatte): site/popout/frontpage serve
            // clean 1080p60, autoplay clean 360p30. picture-by-picture currently
            // draws stitched ad sessions, so it comes last as a low-quality
            // fallback; embed likewise stitched in the same sweep.
            backup: vec![
                Way { player_type: "site".into(), platform: "web".into() },
                Way { player_type: "popout".into(), platform: "web".into() },
                Way { player_type: "frontpage".into(), platform: "lg_web_tv".into() },
                Way { player_type: "autoplay".into(), platform: "android".into() },
                Way { player_type: "autoplay".into(), platform: "lg_web_tv".into() },
                Way { player_type: "frontpage".into(), platform: "android".into() },
                Way { player_type: "picture-by-picture".into(), platform: "lg_web_tv".into() },
                Way { player_type: "picture-by-picture".into(), platform: "android".into() },
                Way { player_type: "picture-by-picture".into(), platform: "ios".into() },
                Way { player_type: "embed".into(), platform: "web".into() },
            ],
            usher_params: vec![
                p("player_backend", "hlsjs"),
                p("playlist_include_framerate", "true"),
                p("allow_source", "true"),
                p("supported_codecs", "h264"),
                p("max_width", "1920"),
                p("transcode_mode", "cbr_v1"),
            ],
            live_title: "live".into(),
            ad_class: "twitch-stitched-ad".into(),
        }
    }
}

impl Config {
    /// Defaults overridden by whatever keys `json` has.
    pub fn from_json(json: &str) -> anyhow::Result<Config> {
        Ok(serde_json::from_str(json)?)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn partial_override_keeps_defaults() {
        let c = super::Config::from_json(r#"{"main_player_type":"embed"}"#).unwrap();
        assert_eq!(c.main_player_type, "embed");
        assert_eq!(c.platform, "lg_web_tv");
        assert!(!c.backup.is_empty());
    }
}
