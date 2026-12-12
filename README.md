<p align="center">
  <img src="art/octane.svg" alt="Octane logo" width="140">
</p>

<h1 align="center">Octane for Twitch</h1>

<p align="center">
  <a href="https://github.com/andreswhr/octane-twitch/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/andreswhr/octane-twitch?color=7A34E6"></a>
  <a href="https://github.com/andreswhr/octane-twitch/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/andreswhr/octane-twitch/actions/workflows/ci.yml/badge.svg"></a>
  <a href="LICENSE"><img alt="License: GPL-3.0" src="https://img.shields.io/badge/license-GPL--3.0-blue"></a>
  <img alt="Platform: LG webOS" src="https://img.shields.io/badge/platform-LG%20webOS-555555">
  <img alt="Made with Rust" src="https://img.shields.io/badge/made%20with-Rust-B7410E?logo=rust&logoColor=white">
  <a href="https://ko-fi.com/andreswhr"><img alt="Support on Ko-fi" src="https://img.shields.io/badge/Ko--fi-support-FF5E5B?logo=ko-fi&logoColor=white"></a>
</p>

Native ad-free Twitch client for LG webOS TVs, written in Rust with SDL2 and OpenGL ES 2.0 (no browser or WebView). Live stream ad breaks are skipped using a local HLS proxy.

> Unofficial project. Not affiliated with, endorsed by, or sponsored by Twitch or Amazon.

## Why this over other alternatives?

**Every Twitch app I've found for webOS is a web app**, so the performance is not as good as it should be.
Octane is written in Rust and draws its own interface with OpenGL ES, for smooth performance, near-zero input lag and
low memory use (about 50 MB while browsing).

## Features

- **Live streams, VODs, and clips**: ad-free live playback via a local HLS proxy (with optional "Ad break skipped" notice), VOD playback with seek bar, resume position, muted-segment indicators and a "Skip Muted Part" shortcut, and clips with "Watch Full Video".
- **Live rewind**: press Left on a live stream to go back into the broadcast's recording, with its own seek bar and chat replay; moving to the end returns to live. Broadcasts that are still live can also be opened from their channel page at any point.
- **Stream continuity** keeps live playback connected in the background for a configurable time. Resume Last Stream can reopen the last stream on launch, Auto-Next follows raids or advances through live followed channels when a stream ends, and the experimental Channel Switcher uses Channel Up/Down to step through those channels.
- **Chat**: live chat and synchronized VOD chat replay, Twitch/7TV/BTTV/FFZ static and animated emotes, badges, Twemoji, and sending chat messages via the TV system keyboard.
- **Live Chat settings**: side-by-side or overlay layout, position and height, bottom styles (Ticker, Band, One at a time), interactive move and resize, background styles, timestamps, avatars, message fade, and per-kind emote filtering.
- **Quality**: stream and VOD quality selector (Auto and individual variants) with remembered preference, Twitch's 1440p when signed in, and Auto stepping down a quality when the picture keeps stalling.
- **Account**: device-code and QR sign-in (`twitch.tv/activate`), Following view (live and offline channels), Follow/Unfollow on channel pages and player, watch-time reporting, channel points balance, and optional bonus claiming (off by default).
- **Local Favorites and Watch History**: local Favorites tab (Continue Watching, Live Now, All Favorites, Latest Broadcasts) and an optional dedicated Watch History tab. Hold OK on any channel tile to add or remove a favorite, reorder favorites, or remove an entry from history. Optional Favorites Previews play a past broadcast in its tile.
- **Content warnings**: mature content gate (configurable in Settings) and unavailable or restricted playback notices.
- **Browse and Search**: Home, category Browse grid, channel pages (profile info, a live or latest-video preview, past broadcasts, clips), and Search with on-screen keyboard, recent searches, live suggestions, and channel/video/category results. What a tile opens is fetched ahead while focus rests on it, so it opens at once.
- **Settings and input**: configurable start page, accent color, notices, chat, and history options; supports D-pad remotes and LG Magic Remote pointer and scroll wheel. The TV's screensaver stays away while a video plays.

## FAQ

### Is this an official Twitch app?
No. It's an independent project, not affiliated with, endorsed by, or sponsored by Twitch or Amazon.

### Which TVs does it work on?
LG TVs with webOS. It has only been tested on webOS 10.3 (an LG C5). webOS 5 to 9 should be close; webOS 4 will
probably not show video. See [docs/WEBOS-COMPAT.md](docs/WEBOS-COMPAT.md). Reports from other models are very welcome.

### Have you vibecoded this?
Yes. I used Claude for most of the development, but I was always the one directing, reviewing and testing it on a
real TV.

### Do you collect any data?
No. There are no servers, analytics, crash reports or tracking of my own. Your sign-in, settings, favorites and watch
history are stored only on your TV. The app does talk to other services to work:

- **Twitch** (and so Amazon): streams, chat, your account. When you are signed in and watching a live stream, the app
  sends the same "minute watched" events as Twitch's own TV app, which is how watch time and channel points are counted.
- **7TV, BetterTTV and FrankerFaceZ**: the emotes for the channel you open.
- **jsDelivr**: emoji images.

### Can you build Octane for Twitch for Samsung or Google TV?
I would like to, and I might if I get enough requests.

### Can you build the same for YouTube, Kick or another platform?
That's the idea behind Octane: one interface, one app per service. If enough people ask, I'll gladly do it.

### How are ads skipped?
Octane drops live segments it identifies as ads, including their audio. It tries to continue from a clean
backup stream. A low-resolution or picture-by-picture feed appears in a smaller window on supported TVs.

If the warmed feeds all run out, Octane checks one new guest session during the break. The first playlist
only establishes its starting point. Two more polls have to show clean video with advancing timestamps
before Octane can use it. The check runs in parallel with normal playback and stops when live video returns.

When every feed carries ads, Octane holds the last clean frame where possible and checks for a new channel
thumbnail every five seconds. If the clean feeds stop advancing, it checks for a recording while the
last buffered frames play. **Delayed replay** can show the current broadcast at up to 1080p. If the HD
playlist fails its initial check, Octane tries an available rendition at 720p or below. You may see
something twice or see chat reactions ahead of the video. Chat stays live. Octane keeps checking the live
feeds and switches back automatically when clean video returns.

If the recording is unavailable, too old or stops advancing, the preview and elapsed timer remain available.
The thumbnail can lag behind the broadcast or stay unchanged until Twitch updates it.

Detection relies on the stream's segment titles and ad markers. An unmarked ad or a sponsorship within the
broadcast can still appear. The Ads Skipped Notice setting controls the notification only.

### Can my account get banned for using this?
I don't know of any case, but this is an unofficial client and it may go against Twitch's Terms of Service. Use it at
your own risk.

### Is signing in safe?
Sign-in uses Twitch's own device code page (twitch.tv/activate), so the app never sees your password. The resulting
token is kept only on your TV.

### Do I need a rooted TV?
It was tested on a rooted TV with the Homebrew Channel. Developer Mode should work too, but it hasn't been verified.

### How do I update?
To keep the fork's features, install the newer fork `.ipk` over the existing app. Local builds can be ahead
of [published fork releases](https://github.com/ryanspice/octane-twitch/releases).

**Settings › Updates** checks [this fork's releases](https://github.com/ryanspice/octane-twitch/releases).
Only a newer release with a matching package address can be installed. Until a manifest is published,
use the local IPK. Installing an original Octane IPK manually replaces this fork because both builds
use the same webOS app ID.

## I want to see what it looks like!

| | |
|---|---|
| ![Home: live channels and categories](docs/screenshots/home.jpg) | ![Browse: categories by viewers](docs/screenshots/browse.jpg) |
| **Home** | **Browse** |
| ![Search results](docs/screenshots/search.jpg) | ![The player with its overlay](docs/screenshots/player.jpg) |
| **Search** | **Player** |
| ![Live Chat settings with an example chat](docs/screenshots/chat-settings.jpg) | ![Settings](docs/screenshots/settings.jpg) |
| **Live Chat settings** | **Settings** |

## Compatibility

Tested only on **webOS 10.3** (LG C5).

Any testing on earlier builds is highly appreciated.

## Install

Download the `.ipk` package from Releases and install it with one of the following methods:

- **webOS Homebrew Channel** (or webOS Dev Manager): install the `.ipk` directly on a rooted or Developer Mode TV. Or add the repository as a source.
- **LG Developer Mode CLI** (`ares-install`):
  ```sh
  ares-install io.github.andreswhr.octane.twitch_<version>_arm.ipk
  ```

## Build

### Requirements

- Rust toolchain with the ARMv7 webOS target:
  ```sh
  rustup target add armv7-unknown-linux-gnueabi
  ```
  On Windows, use the MSVC host toolchain (`rustup default stable-x86_64-pc-windows-msvc`).
- Python with Zig 0.13.0 for cross-linking:
  ```sh
  python -m pip install ziglang==0.13.0
  ```

### Compile and test

```sh
sh tools/build-tv.sh
cargo test -p ot-core
cargo test -p ot-app
```

For the smaller release download, install `zopfli==0.4.3` with pip and run
`OT_COMPACT_IPK=1 sh tools/build-tv.sh`. The extra compression runs on the build machine.
Both packages use the same gzip format on webOS. The bundled Inter font contains the default
face and all glyphs. To reproduce it from the original variable font, see `tools/compact-inter.py`.

`tools/build-tv.sh` builds `out/octane-twitch-arm`, `out/otctl-arm`, and the `.ipk` package in `out/ipk/`. `CARGO_TARGET_DIR` is optional; on Windows, setting it to an ASCII-only path helps if the user directory contains accented or non-ASCII characters. On Windows the desktop `ot-app` test binary links against `opengl32.lib`, so run its tests with `RUSTFLAGS='-C link-arg=opengl32.lib'`.

### Project layout

```text
crates/ot-core    Twitch API (GQL/Usher), HLS, ad-free timeline, local proxy, chat, settings     (PC and TV)
crates/otctl      CLI utility for probing streams, search, quality, and running the proxy       (PC and TV)
crates/ot-app     webOS app: SDL2 + GLES2 UI, exported video window, Luna Service playback      (TV)
tools/            build-tv.sh, mkipk.py, gen-stubs.py, zigcc.py, tv/deploy.sh, helper scripts
art/              the Octane logo (logo.py draws the SVG and the PNG icons)
ci/               stub symbol lists and expected DT_NEEDED entries
```

## Testing on a TV

After installing the `.ipk` once, `tools/tv/deploy.sh` pushes the rebuilt binary over SSH and relaunches the app. Set `TV_HOST` to your TV's SSH host:

```sh
TV_HOST=<ssh-host> sh tools/tv/deploy.sh
TV_HOST=<ssh-host> sh tools/tv/deploy.sh '{"channel":"<login>"}'
```

Useful launch parameters:

- `{"channel":"<login>"}` — open a live stream directly
- `{"video":"<id>"}` — open a VOD directly
- `{"clip":"<slug>"}` — open a clip directly
- `{"tab":"favorites"}` — open a top-level tab directly
- `{"mute":true}` — mute the app's own media pipeline
- `{"keys":"down,right,ok"}` — replay remote key presses in sequence (requires a test build: `OT_FEATURES=ot-app/test-hooks`)
- `{"shot":"name.png","shot_after_s":12}` — save one UI framebuffer capture to the app's data directory after the delay and any scripted keys finish. The delay defaults to 12 seconds. Requires a test build with `OT_FEATURES=ot-app/test-hooks`.

Runtime status and logs are written on the TV to `/tmp/octane-twitch/status.json` and `/tmp/octane-twitch/app.log`.

## Contributing

Bug reports, TV compatibility reports and pull requests are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md).

## Support

Octane is free and always will be. If it saves you from a few ad breaks and you'd like to say thanks, you can
[buy me a coffee on Ko-fi](https://ko-fi.com/andreswhr).

## License and credits

Licensed under **GPL-3.0-only**; see [LICENSE](LICENSE).

Credits and references:

- [ytnative](https://github.com/danzig666/ytnative) — link-only build stubs and IPK packaging
- [plx-native](https://github.com/GLinnik21/plx-native) — upstream basis for ytnative's native webOS media components
- [bolli-twitch](https://github.com/aktiwers/bolli-twitch) — ported flows, screens, and UI strings (GPL-3.0)
- [Twitch AdFree for webOS](https://github.com/adamff-dev/twitch-adfree-webos) — webOS Twitch reference (GPL-3.0)
- [SmartTwitchTV](https://github.com/fgl27/SmartTwitchTV) — Twitch TV client reference (GPL-3.0)
- [Stremio Origin](https://github.com/stremio-origin/webos) — visual style and native GLES2 UI renderer reference (GPL-3.0)
- [Twemoji](https://github.com/jdecked/twemoji) — emoji graphics shown in chat (CC-BY 4.0)
- [Inter](https://github.com/rsms/inter) — bundled UI font (SIL Open Font License 1.1, [crates/ot-app/pkg/LICENSE-Inter.txt](crates/ot-app/pkg/LICENSE-Inter.txt))
