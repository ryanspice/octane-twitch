# Changelog

Each release's ipk is attached to its GitHub Release. Versions follow [Semantic Versioning](https://semver.org).

## [Unreleased]

## [0.4.10]

- After switching to a recording during a break, restart live playback with fresh segments on both AVC and HEVC streams. Preserve normal live splices when the recording was only prepared.
- Reclaim unused shelf textures sooner during playback. Group animated chat redraws and reduce wakeups while the video overlay is unchanged.

## [0.4.9]

- Start the returning HEVC decoder on fresh live segments after a recording fallback. Exclude the older video even when no backup was published and the initialization map stayed the same.

## [0.4.8]

- Keep H.264 backup segments out of the 1440p HEVC playlist while the TV changes decoders. Preserve media and discontinuity sequence numbers when main video returns.
- Write animated emotes directly into the upload buffer and compact long animations in place, preserving frame timing and avoiding a second set of frame images.
- Report codec family and test-hook status in local diagnostics. Simulated breaks now follow a single clock through decoder restarts.

## [0.4.7]

- Prepare delayed replay during a stalled backup and recheck live supply before switching. Allow one delayed retry for temporary network failures or a recording that hasn't appeared yet.
- Keep the preview visible while the small feed starts. Reapply video placement after foreground and decoder changes. Reuse static break badges with chat hidden.
- Allow only one large compressed image through download and decode at a time. Report queued artwork and reserved pixel bytes alongside the cache totals.

## [0.4.6]

- Avoid redrawing an unchanged break preview, small-video frame or recording overlay
  at TV refresh speed. Changes to the timer, preview, chat, controls and video
  placement still trigger a fresh frame.

## [0.4.5]

- Channel Up and Down now recognize the remote codes seen on the LG C3.
- During a break, a recording server that supports ETags can confirm an unchanged
  playlist without sending the entire broadcast history again. The next request
  checks the full playlist to protect playback from stale cache entries.
- Each image loader reserves up to 16 MiB in total for decoded pictures awaiting
  upload, including workers waiting for queue space. Decoder scratch buffers and
  graphics textures have separate costs.

## [0.4.4]

- When the TV reports an empty buffer during a break, a ready recording can take over sooner.
  Alternating copies of a stale ad playlist no longer keep resetting the recovery timer.
- Busy chats now process a limited batch of updates at a time and preserve moderation order.
  Changing channels skips later artwork requests for the old channel. If one emote provider
  fails, the app can still reuse global emotes from the other providers.
- Image workers share connections, limit the backlog and take turns decoding large images.
  The app still accepts 4K still pictures. Oversized animated images have tighter memory limits.

## [0.4.3]

- During an ad break, a slow backup request no longer holds up other feeds for its entire network timeout.
  A working delayed replay stays on screen briefly while the returning live feed builds a continuous buffer.
- Replay follows the recording's segment timing, avoids rebuilding unchanged playlists and can recover
  from a single bad refresh. An unavailable recording still leaves the preview or last live frame in place.
- Unused thumbnails and text textures now expire even on quiet channels. Static live chat reuses the
  screen between messages while animated emotes, timed chat styles and controls continue to update.

## [0.4.2]

- Octane favors a clean HD feed over a preview and sticks with it when other feeds offer the same quality.
  It tracks actual playback time before restoring high quality after a missed break. A codec change can
  now end a delayed replay, and a backup with a skewed clock cannot replay recently shown segments.
- The package uses Inter's default face with the full glyph set. Chat reuses text widths, emote addresses
  and image buffers, and the text cache skips scans until a texture can expire.
- If webOS loses a load reply when replay ends, Octane retries once live video is advancing again.
  Switching from 1440p to 1080p during a break now keeps the confirmed guest feed and its position.
- A failed preview can no longer interrupt opening the same recording or hide its Watch Live option.
- Larger viewer counts and more space between captions and metadata make cards easier to read.
- When the existing feeds all show ads, Octane checks one fresh live session in the background. A single
  cached playlist can no longer interrupt delayed replay. If a returning backup stalls, replay can start
  again. Playback diagnostics now distinguish recording availability, network and decoder failures.
- During a break with no clean feed, Octane can play a short rolling window from the current broadcast's
  recording at up to 1080p. Recording lookup can begin as the last live frames play. An unusable HD
  playlist falls back to 720p or below at startup. A label distinguishes replay from live chat. Live polling continues,
  and a missing or stalled recording leaves the preview available.
- Opening a channel directly now uses the saved quality from the first playlist, including Auto (max).
- Settings checks the fork's own release channel and verifies the package address before offering an update.
- When the image cache exceeds its budget, it waits until an image can expire before scanning again.
- Playback uses fewer UI redraws when live video fills the screen and chat and controls are hidden.
  Static glass backgrounds stop recomputing their blur when background animation is off.
- Chat shrinks animated emotes during decoding, limits queued images and measures only visible strip
  messages. Switching channels reuses global emotes for up to 15 minutes.
- Live playback remembers break markers across playlist refreshes, signals gaps and changes of backup
  feed to the decoder, and recovers from intermittent backup delivery without replaying old footage.
- Videos and clips can start while Browse is loading. Repeated requests for the same recording share a
  playlist fetch. Chat follows seeks made while paused, and live channels clear old muted-video notices.
- Following removes duplicate channels and stops when a page cursor repeats.
- Large shelves skip offscreen cards. The player reuses button measurements and loading animation
  geometry. Fatal playback errors in videos and clips now exit playback instead of leaving a frozen picture.
- Live playback drops identified ad segments on every feed, including during long breaks. If clean backup
  video runs out, the player holds the last frame where available and checks for a fresh channel preview
  every five seconds. A timer shows the elapsed wait. Octane prepares the small feeds before a break,
  skips backups that offer only previously played footage and recovers faster after a long hold.
  Small live feeds have a compact video window. Playback returns to the main feed
  automatically, and an active break no longer triggers a quality downgrade for buffering.
- Stream end: Settings › Auto-Next on Stream End (on by default) follows a channel's raid to the raid target,
  or switches to the next live followed channel when there is no raid. A stream opened after it ended shows a
  "stream has ended" screen whose Go Back returns to and refreshes the list it was opened from. Settings ›
  Channel Switcher (Experimental) maps the Magic Remote's Channel Up/Down to the next/previous live followed
  channel while watching.
- Settings › Loading Word: the buffering wordmark traces the channel's name (the default) or LOADING.
- Home: the "Live channels we think you'll like" row now excludes everyone you follow, and a fourth row, "Live
  in games you follow", is built from the games your live followed channels are playing.
- Backup sessions opened during an ad break refresh when it ends. Guest playback tokens use a separate Device-Id.
- Reliability: a still picture with a silent proxy now recovers instead of freezing (fatal pipeline errors
  arriving during the reload cooldown are no longer dropped); preserved streams no longer survive sign-out or
  an update install; HTTP error bodies are capped so a bad answer cannot stall the UI.

## [0.4.1]

Local build on 0.4.0 retaining draft PR #12 (player navigation and playback isolation, live playback offered when an
ongoing recording refuses to play), plus row preview pictures refreshing when returning to a screen or list.

- Interface: LG webOS minimalism — flat matte dark surfaces, restrained chrome and hairline borders instead of the
  layered glass pills, ambient orbs, vignettes and glow shadows; the Accent Color is now reserved for focus, LIVE
  and playback state, and secondary text is muted throughout (Home, Following, Browse, Search, Category, channel
  pages, Favorites, History, the player overlay, prompts and Settings).
- 4K: the app renders at the display's native resolution up to 3840×2160 (1080p fallback), with text rasterised at
  the surface resolution so it stays crisp, in the same 1920×1080 layout as before.
- Quality: a remembered "Auto (max)" choice (quality menu, and Settings › Remembered Quality with Left/Right)
  always pushes the best quality the stream offers and never steps down after stalls; the stall ceiling and the
  1440p ad-break drop still apply under plain Auto.
- Settings › Theme switches between the LG Minimal look and the original liquid-glass look (frosted panels,
  ambient orbs, glow), in the same layout. LG Minimal + goes further: no backdrop picture, tile, bar or row
  backgrounds, the logo mark without the wordmark or its panel, and no account panel — the clock takes its place
  (highlight it and OK opens Settings).
- LG Minimal + player: loading is bare text, the Ad-free badge is accent-coloured text with no fill, the overlay
  buttons, clock and points are outline-only, Go Back is a transparent highlighted arrow with no text, the gear
  sits right of the chat buttons, and Unfollow left the player (it stays on the channel page popup). From the
  scrub bar, Up goes to the gear and Down to Go Back. Settings › Channel Points chooses where the points balance
  shows (chip or beside the viewer count); Theme default follows the theme (beside the viewers in LG Minimal +)
  until changed explicitly.
- Player focus is spatial, like a web page: Go Back continues down to the avatar and the scrub bar, right across
  the buttons to the gear; from the scrub bar, Up goes to the gear and Down to Go Back, and from the buttons,
  Down to the scrub bar and Up to Go Back. On a category page, Up from the top row highlights the back arrow.
  The avatar opens the channel's profile over the playing video (it keeps playing; Back returns straight to it).
  The quality button says Auto or Auto (max) instead of the source rendition's name. Settings › Text Backgrounds
  adds a soft tint behind title text (on by default in LG Minimal +), and in LG Minimal + the logo itself is
  Home's refresh button.
- Settings › Start Overlay picks how long the controls and title stay when a video starts (0, 100, 200, 300,
  500 ms, 1, 2, 3 or 5 s; any key still shows them for 5 s). Highlighted text and chevrons now use the accent's
  contrasting foreground (white on saturated accents like blue or purple). Settings › Preserve Stream keeps a
  stream loaded (paused) for 15 s, 30 s or 1 min after backing out of the player, so going straight back in
  resumes it without reloading the stream or triggering a fresh ad break.
- Settings › Minimal View (default on in LG Minimal +) hides the whole hero section at the top of Home,
  Following, Favorites and History — no backdrop picture and no hero text above the rows, and the rows move
  up flush under the top bar into the freed space. Text Backgrounds'
  Theme default is now off in LG Minimal +, so the hero text sits bare by default there too.
- Loading and startup use a traced-wordmark animation (custom geometric single-stroke letters, violet settling
  to soft white): TWITCH traces in at launch and fades into Home once ready, and LOADING traces over the video
  while buffering (after a 250 ms delay, last frame preserved, gone the moment playback resumes). Settings ›
  Reduced Motion shows the wordmark complete and still instead.
- Settings › Backgrounds (under Theme) is Off, On or Enhanced, independent of the theme so it stays as set when
  switching between LG Minimal, LG Minimal + and Original: Off is a flat background, On is the ambient moving
  light alone, and Enhanced adds the full backdrop picture and vignette as authored by the selected theme. (The
  earlier On/Off Background Animation toggle maps onto On/Off.)

## [0.4.0]

- Player overlay: compact icon buttons for Options (gear), Show/Hide Chat (rounded speech bubble) and Go Back (`<`),
  with focus tooltips; Quality now shows only the active quality (for example `Auto` or `1080p60`).
- Languages: added Spanish (Spain) translation and a Language setting (System, English, Español (España)) that follows
  the TV's UI locale by default.
- Home top bar: wider Octane brand pill and a circular refresh button beside it to reload Home while keeping row focus.
- Magic Remote on past broadcasts: clicking the video after hovering a button or the avatar now pauses/resumes instead
  of activating the previously hovered control, and hovering the seek bar returns focus to the track.

## [0.3.2]

- Following: selecting it, or coming back to it with Back from the player or a channel, asks Twitch for a fresh
  list. Before, a stream that had ended stayed in the live row for the rest of the session (issue #6).
- Sign-in: if the profile cannot be saved, the app offers Try again or Continue for now instead of silently losing
  the sign-in at the next start. The saved sign-in is replaced atomically, and the app says when a saved profile
  cannot be read or removed at sign-out.
- Playback: a live, video or clip lookup whose connection drops is retried once before the error with Reload
  appears.
- Tested on webOS 10.3 only.

## [0.3.1]

- Player: the Magic Remote's cursor hides after 3 seconds without moving the remote, or when a D-pad key is
  pressed. A click, the wheel or a key brings it back (webOS sends no pointer movement while it is hidden, so a
  shake alone does not).

## [0.3.0]

- Settings › Updates: looks for a newer release and, on a TV with the Homebrew Channel, installs it after asking
  (it downloads from GitHub and checks the file's SHA-256). The app looks once a day at start.
- What's new: after an update, the first start shows that version's changes once; Settings › Version shows them
  again.
- Remote media keys: Play resumes, Pause pauses, the single play/pause key toggles; Fast forward and Rewind seek in
  a video, and Rewind on a live stream goes back into its recording.
- Ad breaks: a break that starts in the middle of a refresh is caught, the ad-free copy keeps playing when the main
  stream has a short network error, and the app no longer cycles through the ad-free copies when all of them carry
  ads.
- Live playback automatically recovers if the TV's player stalls silently, hits an error, or drops its pipeline, and
  uses a constant HLS target duration plus extra ad-free backup ways.
- Each GitHub Release now also attaches a `-debug.ipk` build for troubleshooting (same app ID; exposes scrubbed logs
  and `com.webos.media` player events on `127.0.0.1:8089/debug/log` and `/debug/status`, accessible from Developer Mode).
- Playback is steadier when switching channels, qualities or tiles quickly: an older video's events no longer act on
  the new one, and the TV's decoders are always freed.
- Back to live after rewinding no longer leaves playback paused; Watch Live from a channel page rewinds that
  channel's own recording.
- The 1440p quality no longer returns in the middle of an ad break longer than a minute.
- Chat: connections time out instead of hanging on a stalled network, and a broken emote no longer makes the chat
  lay itself out again every frame.
- Sign-in links and stream addresses no longer appear in the app's log or error messages.
- Long sessions: bounded caches for pictures, avatars and texts, a log that rotates at 2 MiB, and fewer
  allocations while drawing.
- A settings file with one unknown value keeps the rest of the settings.
- Tested on webOS 10.3 only.

## [0.2.1]

- Fix: during a skipped ad break, the picture could freeze (with the Ad-free badge on) while chat kept going.
  When Twitch's main playlist did not move for a moment, the live proxy dropped the ad-free copy's segments
  instead of passing them on (issue #1).
- Tested on webOS 10.3 only.

## [0.2.0]

- Live rewind: Left on a live stream goes back into the broadcast's recording, with its seek bar and chat replay;
  the live overlay now has a track with the stream's uptime.
- Broadcasts that are still recording open at any point (before, they only played from the live edge).
- Hold OK on a channel tile for its menu: add or remove a favorite, move favorites, remove from Watch History.
- Favorites Previews setting: a past broadcast in Latest Broadcasts plays in its tile; Latest Broadcasts is a grid.
- Twitch's 1440p (HEVC) when signed in; Auto steps one quality down when the picture stalls twice.
- Channel pages play a live (or latest video) preview, handed to the full-screen player without reloading; Keep
  Preview setting.
- Settings: Accent Color, Start Dim, Keep Preview, Favorites Previews.
- Past broadcasts: Skip Muted Part.
- Lists that fail retry by themselves and offer Try Again; favorites past the first 100; subscribers-only streams
  retried with the account.
- The screensaver stays away while a video plays; emoji show as Twemoji everywhere.
- Fix: the live proxy could hand the TV a few seconds it had already played after a network error or a stalled
  Twitch playlist (issue #1).
- Tested on webOS 10.3 only.

## [0.1.0]

First public version.

- Live streams without ad breaks (a local HLS proxy), past broadcasts with resume, and clips.
- Live chat and past broadcasts' chat replay, with Twitch, 7TV, BTTV and FFZ emotes, badges and Twemoji.
- Home, Following, Browse, Search, channel pages, local Favorites and Watch History.
- Device-code sign-in, Follow and Unfollow, channel points.
- Settings and Live Chat settings ported from bolli-twitch.
- Tested on webOS 10.3 only.
