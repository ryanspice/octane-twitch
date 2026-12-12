# webOS compatibility

The original project tested a rooted **LG C5 with webOS 10.3** (32-bit ARM). This fork also ran on a rooted
**LG C3 reporting SDK 11.2.0**. Compatibility estimates for older versions come from reading the binary and
from what other native webOS apps ([Stremio Origin](https://github.com/stremio-origin/webos),
[ytnative](https://github.com/danzig666/ytnative), [plx-native](https://github.com/GLinnik21/plx-native),
[Twitch AdFree](https://github.com/adamff-dev/twitch-adfree-webos)) document. Older TVs remain untested.

## Fork playback checks

On the C3, the first 0.4.2 build with delayed replay loaded four Home rows and opened live 1080p60 video.
During a real ad break it played the recording at 720p60 for about 89 seconds with live chat, then returned
to 1080p60 automatically. The TV was muted during the check. Two later breaks triggered recording lookups
without a replay starting. Availability varies with the recording and the session.

The next 0.4.2 build adds a separate guest feed check and requires advancing video across distinct polls
before a backup replaces replay. Its ARM core passed ten targeted checks on the C3. A simulated break
on that TV confirmed two advancing segments from a public broadcast in 4.4 seconds. A full player check
of this updated handoff during a natural break is still open.

## The binary

- ELF32 ARM, PIE, soft-float calling convention with VFPv3 (`/lib/ld-linux.so.3`), as every LG webOS 4+ firmware.
- Linked against glibc **2.17** at most (`tools/zigcc.py`), so libc is not a problem on webOS 4 (glibc 2.24) and later.
  `getrandom` goes through a raw syscall (`.cargo/config.toml`), since glibc 2.24 has no wrapper for it.
- `DT_NEEDED` is checked at build time against [`ci/expected-dt-needed.txt`](../ci/expected-dt-needed.txt): libSDL2,
  libSDL2_ttf, libGLESv2, libc, libpthread, libdl and libm. No LG binary is used at build time: the TV libraries are
  linked by soname through stubs generated from [`ci/symbols`](../ci/symbols).
- Loaded at run time with `dlopen`: `libluna-service2.so.3` and `libglib-2.0.so.0` (Luna Service calls), and the
  `SDL_webOSCreateExportedWindow` / `SDL_webOSSetExportedWindow` functions of the TV's own SDL2.
- Graphics use only OpenGL ES 2.0 core (no extensions).

## What is expected per version

| webOS | Expected state | Known gaps |
|---|---|---|
| 10.x | Works (tested on 10.3). | Background Keep retains an actively playing stream or video for up to 120 seconds by default. Paused, loading and temporary replay sessions disconnect immediately. After expiry or when retention is disabled, live playback reconnects and videos resume from the saved position. Verify background transitions on your TV. |
| 22–24 (7–9) | Close to 10.x: same SDL exported window and `com.webos.media` HLS. | Same as 10.x. |
| 5–6 | Should play: exported windows exist since webOS 5. | Same as 10.x. Developer Mode TVs may need `requiredPermissions` in `appinfo.json` to call services other than `com.webos.media`. Slow GPUs may drop frames with the blur and glass effects. |
| 4.x | **Video is not expected to work.** | No `SDL_webOS*` exported windows: the video plane needs `libAcbAPI`, and `com.webos.media/load` needs other parameters (`"mediaTransportType":"HLS"` fails with error 601). On 4.0–4.4, a fullscreen SDL window may get a 1280×720 surface while the UI draws at 1920×1080. |
| 3.x | Not supported. | glibc 2.19 and `BIND_NOW` with split relocation tables stop the binary before `main()`. |

## Open work for older TVs

1. A `libAcbAPI` video path for webOS 4 (as Stremio Origin does).
2. Read the real surface size instead of assuming 1920×1080, and pass the real video size to the video plane.
3. Check foreground recovery with a live stream, a paused video and a pending content gate on each older TV.
   Recovery from pipeline errors after quick seeks also needs device testing.

## Checking an older TV

If you have one, a report helps a lot. Useful facts:

- `cat /var/run/nyx/os_info.json` and the glibc version.
- Whether `/usr/lib/libSDL2_ttf-2.0.so.0` exists, and whether the app starts (log in `/tmp/octane-twitch/app.log`).
- Whether a live stream shows picture and sound, with and without the chat beside it.
- `ui_fps` in `/tmp/octane-twitch/status.json` on Home and Browse.
- Whether the screen saver stops playback after 10 minutes without touching the remote.
