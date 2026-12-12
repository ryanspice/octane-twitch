//! Bolli's live rewind (views/player/player.ts "Behind live"): a live stream's track is its uptime with the knob at
//! its end; Left on the knob, or with the overlay hidden, goes REWIND_S back into the broadcast's recording (the
//! channel's newest past broadcast still recording, from the live line), which then plays as a past broadcast with
//! its track and its chat replayed. Choosing a position within LIVE_EDGE_S of its end, its failing, or reaching its
//! end when nothing was recorded since goes back to live. Leaving a live stream keeps where in the recording the
//! picture was, as that past broadcast's position, and notes the recording with the channel's Watch History entry
//! (its tile once the stream ended).

use super::*;
use ot_core::history::Recording;
use ot_core::vod::LiveUpdate;

/// Left goes this far back into the recording.
const REWIND_S: f64 = 10.0;
/// How far behind the broadcast the live picture is taken to be.
const BEHIND_S: f64 = 5.0;
/// A position chosen this close to the recording's end goes back to live.
const LIVE_EDGE_S: f64 = 5.0;
/// A channel Twitch said keeps no recording is asked again this long after, not at every Left.
const NO_ARCHIVE: Duration = Duration::from_secs(60);
/// The live line is asked again this often (bolli LIVE_INFO_MS, as Twitch's TV app does).
const LIVE_INFO_EVERY: Duration = Duration::from_secs(60);
const NO_REWIND: &str = "This channel does not save its broadcasts, so it cannot be rewound.";
const NO_RECORDING: &str = "Twitch does not let this broadcast be rewound. Back to live.";

#[derive(Default)]
pub(super) struct Rewind {
    /// The channel (login) whose live line this is, and the line once asked.
    login: String,
    pub(super) info: Option<LiveUpdate>,
    asked: Option<Instant>,
    asking: bool,
    /// A Left waits for the recording to be known.
    want: bool,
    retry_at: Option<Instant>,
    retried: bool,
    no_archive_at: Option<Instant>,
    /// Rewound: the live stream's card, to come back to (what plays is then the recording's).
    pub(super) behind: Option<Card>,
    /// Where the rewound recording starts (not the place kept for that past broadcast).
    pub(super) start_at: Option<f64>,
    /// The recording's end the last go on started from.
    pub(super) went_on: f64,
    /// Where in the recording the live stream was last kept.
    kept: f64,
    /// The live line's answer, taken on the next frame.
    pub(super) answer: Option<(String, Option<Option<LiveUpdate>>)>,
}

/// Seconds since an ISO date (0: unknown).
fn since(iso: &str) -> f64 {
    let at = favcore::parse_iso_ms(iso);
    if at == 0 {
        return 0.0;
    }
    (crate::chat::now_ms().saturating_sub(at)) as f64 / 1000.0
}

impl App {
    /// A live channel opens: its live line is asked at once (its uptime for the track, its recording for Left).
    pub(super) fn rewind_open(&mut self, login: &str, catalog: &Catalog) {
        self.rw = Rewind { login: login.to_string(), ..Default::default() };
        self.ask_live_info(catalog);
    }

    fn ask_live_info(&mut self, catalog: &Catalog) {
        self.rw.retry_at = None;
        self.rw.asking = true;
        self.rw.asked = Some(Instant::now());
        catalog.ask(Ask::LiveInfo(self.rw.login.clone()));
    }

    /// Every frame: the live line again every minute while the live stream plays.
    pub(super) fn rewind_tick(&mut self, player: &mut Player, catalog: &Catalog) {
        if let Some((login, u)) = self.rw.answer.take() {
            self.on_live_info(login, u, player, catalog);
        }
        let live = self.screen == Screen::Player && self.playing.as_ref().is_some_and(|c| c.kind == Kind::Stream);
        let due = self.rw.retry_at.map_or_else(
            || self.rw.asked.is_none_or(|t| t.elapsed() >= LIVE_INFO_EVERY),
            |at| Instant::now() >= at,
        );
        if live && !self.rw.asking && !self.rw.login.is_empty() && due {
            self.ask_live_info(catalog);
        }
    }

    /// The live line's answer: the card's title, category and viewers follow it; a Left waiting goes back now.
    fn on_live_info(&mut self, login: String, u: Option<Option<LiveUpdate>>, player: &mut Player, catalog: &Catalog) {
        if !login.eq_ignore_ascii_case(&self.rw.login) {
            return;
        }
        self.rw.asking = false;
        let want = std::mem::take(&mut self.rw.want);
        // The ask itself failed (distinct from "no archive"): keep the pending Left for the next
        // answer and say so, instead of swallowing the keypress in silence.
        let Some(u) = u else {
            self.rw.want = want;
            if want && !self.rw.retried {
                self.rw.retried = true;
                self.rw.retry_at = Some(Instant::now() + Duration::from_secs(2));
            }
            self.toast(&tr("Couldn't check the broadcast"));
            return;
        };
        self.rw.retried = false;
        if u.as_ref().is_none_or(|u| u.archive.is_none()) {
            self.rw.no_archive_at = Some(Instant::now());
        }
        if let (Some(u), Some(c)) = (u.as_ref(), self.playing.as_mut().filter(|c| c.kind == Kind::Stream)) {
            c.title = u.title.clone();
            c.viewers = u.viewers;
            if !u.game.is_empty() {
                c.subtitle = u.game.clone();
            }
        }
        // (offline: kept as it was, the proxy tells the stream ended; behind live the recording plays on)
        if u.is_some() || self.rw.info.is_none() {
            self.rw.info = u;
        }
        if want && self.screen == Screen::Player && self.rw.behind.is_none() {
            match self.rw.info.as_ref().and_then(|i| i.archive.clone()) {
                Some(a) => self.go_behind(a, player, catalog),
                None => self.toast(tr(NO_REWIND)),
            }
        }
    }

    /// The live stream's uptime (s), once its live line said when it began.
    pub(super) fn uptime(&self) -> Option<f64> {
        self.rw.info.as_ref().map(|i| since(&i.started_at)).filter(|s| *s > 0.0)
    }

    /// Left on a live stream: its recording, REWIND_S behind what live showed (asked first when not known yet).
    pub(super) fn rewind(&mut self, player: &mut Player, catalog: &Catalog) {
        if self.gating != Gating::Open || self.rw.behind.is_some() || !self.playing.as_ref().is_some_and(|c| c.kind == Kind::Stream) {
            return;
        }
        if let Some(a) = self.rw.info.as_ref().and_then(|i| i.archive.clone()) {
            self.go_behind(a, player, catalog);
        } else if self.rw.asking {
            self.rw.want = true;
        } else if self.rw.no_archive_at.is_some_and(|t| t.elapsed() < NO_ARCHIVE) {
            self.toast(tr(NO_REWIND));
        } else {
            self.rw.want = true;
            self.rw.retried = false;
            self.ask_live_info(catalog);
        }
    }

    /// The recording plays from REWIND_S behind the live picture, as a past broadcast (its track with focus on the
    /// knob, its chat replayed); the live stream's card is kept to come back to.
    fn go_behind(&mut self, archive: Recording, player: &mut Player, catalog: &Catalog) {
        let Some(live) = self.playing.clone() else { return };
        let recorded = since(&archive.created_at);
        let at = (recorded - BEHIND_S - REWIND_S).max(0.0).floor();
        crate::log(&format!("rewind: {} behind live, the recording {} from {at:.0} s of {recorded:.0}", live.id, archive.id));
        self.keep_live(player);
        let card = Card {
            kind: Kind::Video,
            id: archive.id.clone(),
            login: live.id.clone(),
            title: live.title.clone(),
            subtitle: live.subtitle.clone(),
            length: recorded as u64,
            position: Some(at as u64),
            ..Default::default()
        };
        player.prepare(&card.id);
        self.vod_q.clear();
        // (the recording of a live stream still records: served with an end)
        self.vod_rec = true;
        self.playing_kind_live = false;
        // (the live stream passed the gate: its recording plays without asking again, as bolli's)
        self.gating = Gating::Open;
        catalog.ask(Ask::PlayVideo(card.id.clone(), catalog::VideoRequest::Rewind));
        self.seek = SeekTrack::new(recorded);
        self.muted.clear();
        self.in_muted = false;
        self.skip_muted = None;
        self.seek_at = None;
        self.play_ready = None;
        self.kept_at = Instant::now();
        self.rw.behind = Some(live);
        self.rw.start_at = Some(at);
        self.rw.went_on = 0.0;
        self.playing = Some(card);
        self.pl_focus = PlFocus::Knob;
        self.show_overlay();
    }

    /// Live again: the live stream, its chat and live's controls (the place in the recording kept).
    pub(super) fn go_live(&mut self, player: &mut Player) {
        self.keep_live(player);
        let Some(live) = self.rw.behind.take() else { return };
        crate::log(&format!("rewind: {} live again", live.id));
        self.rw.start_at = None;
        self.vod_q.clear();
        self.vod_rec = false;
        self.muted.clear();
        self.in_muted = false;
        self.skip_muted = None;
        self.seek = SeekTrack::new(0.0);
        self.seek_at = None;
        self.play_ready = None;
        self.playing_kind_live = true;
        // (noted once, as the channel)
        self.noted = Some(live.id.clone());
        self.gating = Gating::Open;
        player.play(&live.id);
        self.playing = Some(live);
        self.pl_focus = PlFocus::Knob;
        self.show_overlay();
    }

    /// A position chosen in the recording: near its end, live again.
    pub(super) fn seek_to(&mut self, to: f64, player: &mut Player) {
        let end = if player.duration > 0.0 { player.duration } else { self.seek.duration };
        if self.rw.behind.is_some() && to >= end - LIVE_EDGE_S {
            self.go_live(player);
        } else {
            player.seek(to);
        }
    }

    /// The end of a past broadcast still recording (bolli session.ts goOn): it goes on from there with what was
    /// recorded since; when nothing was, a rewound live stream is live again. False: it really ended.
    pub(super) fn recording_end(&mut self, player: &mut Player) -> bool {
        if self.vod_rec && player.duration > self.rw.went_on + 1.0 {
            self.rw.went_on = player.duration;
            crate::log(&format!("rewind: the recording goes on from {:.0} s", player.duration));
            let url = self.vod_url(player);
            player.play_url(&url, true, player.duration);
            return true;
        }
        if self.rw.behind.is_some() {
            self.go_live(player);
            return true;
        }
        false
    }

    /// The rewound recording would not play (Twitch keeps it for subscribers, say): live again. False: not rewound.
    pub(super) fn recording_failed(&mut self, player: &mut Player) -> bool {
        if self.rw.behind.is_none() {
            return false;
        }
        self.toast(tr(NO_RECORDING));
        self.go_live(player);
        true
    }

    /// A live stream's place in its recording, kept as that past broadcast's position, and the recording noted with
    /// the channel's Watch History entry; again only when it moved KEPT_LIVE_S (bolli keepLive).
    pub(super) fn keep_live(&mut self, player: &Player) {
        // A temporary replay clock has no reliable absolute resume offset.
        if player.replaying() { return; }
        let Some(archive) = self.rw.info.as_ref().and_then(|i| i.archive.clone()) else { return };
        let into = if self.rw.behind.is_some() {
            player.position
        } else if player.first_frame_ms.is_some() && self.playing.as_ref().is_some_and(|c| c.kind == Kind::Stream) {
            since(&archive.created_at) - BEHIND_S
        } else {
            return;
        };
        if !hist::should_note_recording(into, self.rw.kept) {
            return;
        }
        self.rw.kept = into;
        self.resume = vodplay::keep_position(&self.resume, &archive.id, into, 0.0);
        self.save_resume();
        let login = self.rw.login.clone();
        let id = self
            .pl_channel
            .as_ref()
            .filter(|c| c.login.eq_ignore_ascii_case(&login))
            .map(|c| c.id.clone())
            .or_else(|| self.history.items().iter().find(|w| w.video.is_none() && w.channel.login.eq_ignore_ascii_case(&login)).map(|w| w.channel.id.clone()))
            .unwrap_or_default();
        if self.history.note_recording(&id, archive) {
            crate::log(&format!("history: {login}'s recording noted"));
            let _ = self.history.save(&self.data_dir);
            self.hist_asked = None;
            self.rebuild_favorites();
            self.rebuild_history();
        }
    }
}
