# Settings

Octane for Twitch follows the Settings page of [bolli-twitch](https://github.com/aktiwers/bolli-twitch): one column
of rows, each with a line that explains the chosen value. Values are saved at once to `data/prefs.json` inside the
app folder (`crates/ot-core/src/prefs.rs`). Unknown or missing keys fall back to the defaults below, so an older
`prefs.json` keeps working after an update.

## Remote control

- **Up / Down**: move between rows.
- **Left / Right**: previous or next value.
- **OK**: next value, or the row's action (open a page, forget a value, ask to confirm).
- **Back**: leave Settings.
- **Channel Up / Down**: while watching a live stream with Settings › Channel Switcher on, switch to the next
  or previous live followed channel.

## Rows

| Row | Values | Default | What it does |
|---|---|---|---|
| Your Profile | — | — | Opens the profile page to sign out, or the sign-in page (device code and QR) when signed out. |
| Start Page | Home, History, Favorites, Following, Browse, Search | Home | The page the app opens on. Following needs a signed-in account and History needs its own page; otherwise the app opens on Home. |
| Accent Color | From the artwork, Purple, Violet, Fuchsia, Pink, Rose, Red, Orange, Amber, Gold, Lime, Green, Emerald, Teal, Cyan, Sky, Blue, Indigo, Graphite | From the artwork | From the artwork follows the colors of the channel or game in focus; a fixed colour holds on every screen. The colors are Stremio Origin's. |
| Language | System, English, Español (España) | System | The language of the app's texts. System follows the TV's UI locale (`es-*` uses Spanish, everything else uses English). |
| Watch History | In Favorites, Own Page, Off | In Favorites | Where the local watch history shows: a Continue Watching row in Favorites, its own page in the menu, or hidden. It is kept on the TV in every case. |
| Clear History | action | — | Empties Watch History after a confirmation. Past broadcasts still resume where you stopped. |
| Mature Content Warning | On, Off | Off | When on, mature streams ask "Just one second..." first, once per channel. Twitch's age and region restrictions always apply. |
| Remembered Quality | Auto, or the last quality picked | Auto | The quality new streams start at. OK forgets it. |
| Background Keep | Off, 30 s, 1 min, 2 min, 5 min | 2 min | How long a playing stream stays connected while Octane is in the background (another app in front), then stops there. Coming back before the limit needs no reload; after it, the stream reloads at once. Off stops it as soon as Octane goes to the background. |
| Resume Last Stream | On, Off | On | When Octane opens again, return to the stream that was playing when it last closed — for example after it was closed unexpectedly. Leaving the player, a stream that ends or fails, and signing out forget it. |
| Loading Word | Channel Name, LOADING | Channel Name | While a stream loads, the traced wordmark spells the channel's name instead of the word LOADING. Videos and clips without a channel login still show LOADING. |
| Auto-Next on Stream End | On, Off | On | When a live stream ends while you watch it, Octane follows the channel's raid to the raid target; with no raid, it switches to the next live channel you follow (Home order). If the automatic target has also ended, Octane tries one more followed channel. Off or opening an already-ended stream manually shows the stream-ended screen. Go Back returns to and refreshes the originating list. |
| Channel Switcher (Experimental) | On, Off | Off | While watching a live stream, the Magic Remote's Channel Up/Down buttons switch through your live followed channels in Home order (Channel Up = next, Channel Down = previous). Which buttons the remote sends varies; `app.log` records unhandled keys while this is on. |
| Ads Skipped Notice | On, Off | On | Controls the brief notification. Octane filters detected ads in either setting. During a break, the player uses clean backup video or waits with the last frame and a periodically refreshed channel preview. |
| Start Dim | On, Off | On | On: a player opens with its info over a dimmed picture for a moment once the picture plays. Off: it opens on a clear picture and the first key shows its info. |
| Keep Preview on Channel Page | On, Off | Off | A channel's page plays its live stream (or its newest video) in the preview box. On: the box stays in view beside the header while you browse the channel's videos. Off: the header covers it and only its sound goes on, as in Twitch's TV app. |
| Live Chat | page | see below | Opens the chat settings page, with an example chat behind it. |
| Live Now Row | On, Off | On | The row of live favorites in Favorites. |
| All Favorites Row | On, Off | On | The row with every favorite, live or not. |
| Favorites Previews | On, Off | Off | On: in Favorites' Latest Broadcasts, a past broadcast plays in its tile, with sound, once focus rests on it; OK takes it full screen as it is. Off: pictures only. |
| Gift and Raid Notices | On, Off | On | Chat also shows gift subs and raids. |
| Channel Points Bonus | On, Off | **Off** | When signed in, claims the bonus Twitch offers while you watch a live stream. Off by default because it acts on your account (bolli turns it on). |
| Updates | — | — | OK looks for a newer release on GitHub. On a TV with the Homebrew Channel, OK on a newer version asks first, then downloads it, checks its SHA-256 and installs it; the app closes while it installs and is opened again from the TV's apps. Without the Homebrew Channel it only says a newer version is out. The app also looks once a day at start and shows a short notice. |
| Version | — | — | The installed version. OK shows what's new in it (also shown once after an update). |

## Live Chat page

Some rows only show when they apply (for example, Height only for an overlay on the left or right).

| Row | Values | Default | Shown when |
|---|---|---|---|
| Chat | On, Off | On | always |
| Mode | Beside the video, Over the video | Beside the video | always |
| Position | Right, Left, Bottom, Top (beside) / Right, Left, Bottom, Custom (over) | Right | always |
| Height | Full, Tall, Half | Tall | the chat is a column over the video (Right or Left) |
| Bottom style | Ticker, Band, One at a time | Ticker | the chat is a strip (Bottom or Top) |
| Picture | Fit, Fill | Fit | a strip beside the video, in any style but Band |
| Move and resize | action | — | Custom position, with the chat on |
| Size | Very small, Small, Medium, Large | Medium | always |
| Background | One panel, Bubbles, Text only | One panel | over the video |
| Timestamps | Off, On | Off | always |
| Avatars | Off, On | Off | always |
| Old messages | Stay, Fade after 15 s, 30 s, 1 min | Stay | always |
| Emotes | Pictures, Text, Hidden, By kind | Pictures | always |
| Twitch / This channel's / Other channels' / Word emotes | Pictures, Text, Hidden | Pictures | Emotes is By kind |

In **Move and resize**, the arrows move the chat box; OK switches to resizing (Left/Right width, Up/Down height);
OK again saves it and Back restores the previous box.

## Settings from bolli that are not here

Not done yet: **Stream Requests**.

Left out on purpose:

- **Stable Volume**: Android only; webOS TVs have their own volume levelling.
- **Need Help, Terms, Privacy, Cookies**: Twitch's own pages.
- **Check for New Versions**: replaced by Updates, which installs from this repository's Releases.
