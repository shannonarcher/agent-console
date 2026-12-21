//! The web server's fan-out of host frames to its browsers (B24). A tokio broadcast channel
//! keeps its last N frames whether anyone still needs them or not, and under routine load
//! most frames are whole tree, task or routine lists: the web server's memory grew with
//! every run until N frames were held. Here every browser has its own queue that empties
//! as its socket sends, so nothing is kept once the browsers have their frames. A browser
//! whose backlog passes `MAX_BACKLOG` is cut off (its socket closes; it reconnects and the
//! host replays what it missed, or resyncs it).
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use axum::extract::ws::Utf8Bytes;
use parking_lot::Mutex;
use tokio::sync::mpsc;

/// A browser that falls this far behind is disconnected.
pub const MAX_BACKLOG: usize = 16 << 20;

pub type Frame = (u64, Utf8Bytes);

struct Sub {
    tx: mpsc::UnboundedSender<Frame>,
    queued: Arc<AtomicUsize>,
    lagged: Arc<AtomicBool>,
}

#[derive(Clone, Default)]
pub struct Fanout {
    subs: Arc<Mutex<Vec<Sub>>>,
}

pub struct Subscriber {
    rx: mpsc::UnboundedReceiver<Frame>,
    queued: Arc<AtomicUsize>,
    lagged: Arc<AtomicBool>,
}

#[derive(Debug, PartialEq)]
pub enum RecvError {
    /// It fell more than MAX_BACKLOG behind and was cut off.
    Lagged,
    Closed,
}

impl Fanout {
    pub fn subscribe(&self) -> Subscriber {
        let (tx, rx) = mpsc::unbounded_channel();
        let queued = Arc::new(AtomicUsize::new(0));
        let lagged = Arc::new(AtomicBool::new(false));
        self.subs.lock().push(Sub { tx, queued: queued.clone(), lagged: lagged.clone() });
        Subscriber { rx, queued, lagged }
    }

    /// Hands the frame to every browser; drops the ones that are gone or too far behind.
    pub fn send(&self, f: Frame) {
        let n = f.1.len();
        self.subs.lock().retain(|s| {
            if s.queued.load(Ordering::Relaxed) + n > MAX_BACKLOG {
                s.lagged.store(true, Ordering::Relaxed);
                return false;
            }
            s.queued.fetch_add(n, Ordering::Relaxed);
            s.tx.send(f.clone()).is_ok()
        });
    }

    /// Bytes queued for browsers right now (what the fan-out holds), and how many there are.
    pub fn queued(&self) -> (usize, usize) {
        let subs = self.subs.lock();
        (subs.iter().map(|s| s.queued.load(Ordering::Relaxed)).sum(), subs.len())
    }
}

impl Subscriber {
    pub async fn recv(&mut self) -> Result<Frame, RecvError> {
        match self.rx.recv().await {
            Some(f) => {
                self.queued.fetch_sub(f.1.len(), Ordering::Relaxed);
                Ok(f)
            }
            None if self.lagged.load(Ordering::Relaxed) => Err(RecvError::Lagged),
            None => Err(RecvError::Closed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn keeps_nothing_once_delivered_and_cuts_off_a_stuck_browser() {
        let f = Fanout::default();
        let mut quick = f.subscribe();
        let frame = Utf8Bytes::from("x".repeat(100_000));
        for i in 0..1000u64 {
            f.send((i, frame.clone()));
            assert_eq!(quick.recv().await.unwrap().0, i);
        }
        assert_eq!(f.queued(), (0, 1), "nothing held for a browser that keeps up");
        // a browser that never reads is cut off at MAX_BACKLOG, the other one goes on
        let mut stuck = f.subscribe();
        for i in 0..(MAX_BACKLOG / 100_000 + 5) as u64 {
            f.send((i, frame.clone()));
            quick.recv().await.unwrap();
        }
        assert_eq!(f.queued(), (0, 1), "the stuck one was dropped, with its backlog");
        while let Ok(_) = stuck.recv().await {}
        assert_eq!(stuck.recv().await, Err(RecvError::Lagged));
        drop(quick);
        f.send((0, frame));
        assert_eq!(f.queued().1, 0, "a closed browser is dropped");
    }
}
