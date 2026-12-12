# Traced-wordmark loading animation

A premium streaming-service ident for Octane: the word is traced into existence by a thin
violet stroke that settles to soft white. Typography is the animation — no icons, spinners,
progress bars or gradients. The geometry and timing here are the reference for the native
port in `crates/ot-app/src/ui/trace.rs`; `trace.svg` holds the same authored letterforms.

## Files

- `index.html` — standalone browser prototype (no dependencies): TWITCH startup trace and the
  LOADING buffering cycle, looping for demonstration.
- `trace.svg` — the authored single-stroke glyph geometry (100x140 box, 16-unit spacing) for
  T W I C H and L O A D I N G.
- `crates/ot-app/src/ui/trace.rs` — the native renderer (custom glyph paths, elapsed-time
  timing, `Gfx::stroke` segments) used by the app itself.

## Motion

All timing is elapsed-time based (no frame counting) and scales with the logical 1920x1080
layout, so it is resolution-independent at 1080p and 4K.

### Startup ident (TWITCH, ~30% of viewport width, centred)

| Phase | Timing |
|---|---|
| Trace letters sequentially | 100 ms stagger, 900 ms per letter (complete at 1,400 ms) |
| Violet `#9146FF` to soft white `#F1EAFF` | final 500 ms of the trace |
| Hold | until the app is ready (first list answered) |
| Fade into the app | 450 ms |

State-driven, not a fixed splash duration: tracing starts at launch, the completed wordmark
holds while initialization continues, and it fades out as soon as the app is ready (after the
trace completes). A failsafe fades it out at 8 s regardless.

### Buffering (LOADING, ~18% of video width, centred over the picture)

| Phase | Timing |
|---|---|
| Visibility delay | 250 ms (short buffering never shows it) |
| Trace in | 65 ms stagger, 700 ms per letter |
| Colour settle | violet to soft white over 700-1,200 ms |
| Hold | until 1,800 ms into the cycle |
| Erase | reverse order, 65 ms stagger, 410 ms per letter, done at 2,600 ms |
| Resume | fades out immediately (180 ms) when playback resumes |

The last decoded frame stays on the video plane throughout (nothing is drawn over it except
the stroke). Startup and buffering are independent states: switching streams never restarts
the startup ident.

### Reduced motion

With Settings › Reduced Motion on (or `prefers-reduced-motion` in the prototype), the
complete wordmark is shown still in soft white — no tracing, no erase cycle.

## Integration

- `ui/trace.rs`: `draw_startup_word`, `draw_buffering_word`, `draw_static_word` over shared
  glyph geometry; `Gfx::stroke` draws round-capped segments.
- Startup: `App::draw_splash` from the main loop while `Splash` is active
  (`src/main.rs`), fading when `App::ready_for_splash_fade()`.
- Buffering: `draw_player` in `app/draw_player.rs` tracks the Loading phase
  (`loading_since`/`loading_fade` on the app) and draws the cycle over the video rect.

## Verification

1. Open `index.html` in a browser: TWITCH traces violet to white and loops; LOADING traces,
   holds, erases and loops. Enable reduced-motion emulation: both words appear complete.
2. Host tests: `cargo test -p ot-core -p ot-app` (geometry/timing are exercised indirectly
   through the prefs/i18n suite; the renderer itself is visual).
3. On the TV: cold-start Octane (ident, then Home), play a stream and stall it (ident over
   the frozen frame after ~250 ms, gone immediately on resume), switch streams (no startup
   ident replay), and check Settings › Reduced Motion.
