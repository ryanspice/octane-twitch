//! One request in flight per worker. Only the session commits a returned
//! cursor. A channel switch drops both ends owned by that session.

use super::{Segment, Twitch, Upstream, FRESH};
use std::sync::{mpsc, Arc};
use std::time::Instant;

type Job = (Arc<Twitch>, String, Upstream);
type Batch = anyhow::Result<Vec<Segment>>;
type Reply = (Instant, Upstream, Batch);

#[derive(Default)]
pub(super) struct Poll {
    worker: Option<Worker>,
    pending: bool,
    discard: bool,
}

struct Worker {
    jobs: mpsc::SyncSender<Job>,
    replies: mpsc::Receiver<Reply>,
}

impl Worker {
    fn spawn() -> anyhow::Result<Self> {
        let (jobs, rx) = mpsc::sync_channel::<Job>(1);
        let (tx, replies) = mpsc::sync_channel(1);
        std::thread::Builder::new().name("ot-playlist".into()).spawn(move || {
            while let Ok((tw, login, mut feed)) = rx.recv() {
                let batch = feed.fetch_new(&tw, &login);
                if tx.send((Instant::now(), feed, batch)).is_err() {
                    break;
                }
            }
        })?;
        Ok(Self { jobs, replies })
    }
}

impl Poll {
    /// A slow request can finish after its source was rotated out. Drain
    /// it before reusing this worker, without queuing behind it.
    pub(super) fn abandon(&mut self) -> bool {
        self.discard = self.pending;
        self.pending
    }

    pub(super) fn start(&mut self, tw: &Arc<Twitch>, login: &str, feed: &Upstream) -> anyhow::Result<()> {
        if self.discard {
            let w = self.worker.as_ref().unwrap();
            match w.replies.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return Ok(()),
                Err(mpsc::TryRecvError::Disconnected) => self.worker = None,
                Ok(_) => {}
            }
            self.pending = false;
            self.discard = false;
        }
        if self.pending {
            return Ok(());
        }
        if self.worker.is_none() {
            self.worker = Some(Worker::spawn()?);
        }
        let jobs = &self.worker.as_ref().unwrap().jobs;
        if jobs.try_send((tw.clone(), login.to_owned(), feed.clone())).is_err() {
            self.worker = None;
            anyhow::bail!("playlist worker stopped");
        }
        self.pending = true;
        Ok(())
    }

    /// Only the initial resolution and ordinary main polls may wait for
    /// their network timeout. In a break all polls share a single deadline.
    pub(super) fn take(&mut self, feed: &mut Upstream, deadline: Option<Instant>) -> Option<Batch> {
        if !self.pending || self.discard {
            return None;
        }
        let rx = &self.worker.as_ref()?.replies;
        let reply = match deadline {
            Some(end) => match rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Err(mpsc::RecvTimeoutError::Timeout) => return None,
                r => r.ok(),
            },
            None => rx.recv().ok(),
        };
        self.pending = false;
        let Some((finished, updated, batch)) = reply else {
            self.worker = None;
            return Some(Err(anyhow::anyhow!("playlist worker disconnected")));
        };
        if finished.elapsed() >= FRESH {
            feed.cursor.drop_cursor();
            return None;
        }
        *feed = updated;
        Some(batch)
    }

    #[cfg(test)]
    pub(super) fn pending_reply(&mut self) -> mpsc::SyncSender<Reply> {
        let (jobs, _) = mpsc::sync_channel(1);
        let (tx, replies) = mpsc::sync_channel(1);
        self.worker = Some(Worker { jobs, replies });
        self.pending = true;
        tx
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_reply_cannot_replace_a_different_cursor() {
        let mut poll = Poll::default();
        let mut active = Upstream::new(crate::config::Config::default().backup[0].clone(), 1080);
        active.cursor.next_seq = Some(75);
        let mut old = active.clone();
        old.cursor.next_seq = Some(1000);
        let tx = poll.pending_reply();
        assert!(poll.take(&mut active, Some(Instant::now())).is_none());
        assert!(poll.abandon());
        tx.send((Instant::now(), old.clone(), Ok(vec![]))).unwrap();
        assert!(poll.take(&mut active, Some(Instant::now())).is_none());
        assert_eq!(active.cursor.next_seq, Some(75));

        let mut stale = Poll::default();
        stale.pending_reply().send((Instant::now() - FRESH, old, Ok(vec![]))).unwrap();
        assert!(stale.take(&mut active, None).is_none());
        assert_eq!(active.cursor.next_seq, None);
        assert!(active.cursor.rejoin);
    }
}
