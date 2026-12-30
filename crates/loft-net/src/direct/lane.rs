use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use n0_future::time::{Duration, Instant, sleep_until, timeout};
use tokio::sync::{mpsc, watch};

/// What may be on its way over the channel or wait for the reader at the other end. If the
/// channel dies, at most this much is sent again through the relay.
const WINDOW: u64 = 512 * 1024;
/// All browsers take messages of this size.
const PIECE: usize = 16 * 1024;
/// The channel is dead if the peer confirms nothing for so long while something is on its way.
/// The browser itself needs 5 seconds and more to notice.
const PATIENCE: Duration = Duration::from_millis(2500);

/// The first byte of each packet.
const DATA: u8 = 0;
/// Then how much arrived and how much of that was read, in bytes since the start.
const ACK: u8 = 1;
/// Asks for an `ACK`.
const PING: u8 = 2;

/// Both directions of one data channel. The channel keeps the order, and loses nothing until it
/// dies. The lane then knows what the peer did not confirm.
pub struct Lane {
    pub attempt: u32,
    state: Mutex<State>,
    changed: watch::Sender<()>,
}

struct State {
    channel: mpsc::UnboundedSender<Vec<u8>>,
    closed: bool,

    // What this side sends.
    sent: u64,
    confirmed: u64,
    read_there: u64,
    unconfirmed: VecDeque<Vec<u8>>,
    /// Since when an answer is due.
    waiting: Option<Instant>,

    // What the peer sends.
    inbox: VecDeque<Vec<u8>>,
    received: u64,
    read: u64,
    read_told: u64,
    /// Before `Start` arrives nothing is confirmed: the reader may never come to this lane.
    reading: bool,
}

impl State {
    fn send(&self, kind: u8, bytes: &[u8]) {
        if !self.closed {
            let _ = self.channel.send([&[kind], bytes].concat());
        }
    }

    fn confirm(&mut self) {
        let received = if self.reading { self.received } else { 0 };
        self.read_told = self.read;
        self.send(ACK, &postcard::to_allocvec(&(received, self.read)).unwrap_or_default());
    }

    /// `None` if the peer breaks the rules.
    fn confirmed(&mut self, bytes: &[u8]) -> Option<()> {
        let (received, read): (u64, u64) = postcard::from_bytes(bytes).ok()?;
        if received > self.sent || read > received || read < self.read_there {
            return None;
        }
        while self.confirmed < received {
            self.confirmed += self.unconfirmed.pop_front()?.len() as u64;
        }
        self.read_there = read;
        self.waiting = (self.confirmed < self.sent).then(Instant::now);
        (self.confirmed == received).then_some(())
    }
}

impl Lane {
    /// The receiver holds what goes out over the channel.
    pub fn new(attempt: u32) -> (Arc<Self>, mpsc::UnboundedReceiver<Vec<u8>>) {
        let (channel, packets) = mpsc::unbounded_channel();
        let state = State {
            channel,
            closed: false,
            sent: 0,
            confirmed: 0,
            read_there: 0,
            unconfirmed: VecDeque::new(),
            waiting: None,
            inbox: VecDeque::new(),
            received: 0,
            read: 0,
            read_told: 0,
            reading: false,
        };
        (
            Arc::new(Self { attempt, state: Mutex::new(state), changed: watch::Sender::new(()) }),
            packets,
        )
    }

    fn state(&self) -> MutexGuard<'_, State> {
        // Nothing panics halfway through a change.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn until<T>(&self, mut ready: impl FnMut(&mut State) -> Option<T>) -> T {
        let mut changed = self.changed.subscribe();
        loop {
            if let Some(value) = ready(&mut self.state()) {
                return value;
            }
            let _ = changed.changed().await;
        }
    }

    /// The channel is gone. What arrived can still be read.
    pub fn close(&self) {
        self.state().closed = true;
        self.changed.send_replace(());
    }

    /// A packet from the channel.
    pub fn arrived(&self, packet: &[u8]) {
        let mut state = self.state();
        let Some((kind, bytes)) = packet.split_first().filter(|_| !state.closed) else { return };
        let fine = match *kind {
            DATA => {
                state.received += bytes.len() as u64;
                state.inbox.push_back(bytes.to_vec());
                if state.reading {
                    state.confirm();
                }
                // More than its window: it would fill the memory.
                (state.received - state.read <= WINDOW).then_some(())
            }
            ACK => state.confirmed(bytes),
            PING => {
                state.confirm();
                Some(())
            }
            _ => Some(()),
        };
        state.closed |= fine.is_none();
        drop(state);
        self.changed.send_replace(());
    }

    /// Asks for a sign of life. Without one the lane dies.
    pub fn ping(&self) {
        let mut state = self.state();
        state.send(PING, &[]);
        state.waiting.get_or_insert_with(Instant::now);
        drop(state);
        self.changed.send_replace(());
    }

    /// Waits while the window is full. After the death of the channel it only keeps the bytes.
    /// `stall` is the longest time in which the peer may read nothing.
    pub async fn write(&self, frame: &[u8], stall: Duration) {
        let len = u32::try_from(frame.len()).unwrap_or(u32::MAX).to_be_bytes();
        // One packet for a short message.
        for piece in [&len[..], frame].concat().chunks(PIECE) {
            let size = piece.len() as u64;
            let space =
                self.until(|s| (s.closed || s.sent - s.read_there + size <= WINDOW).then_some(()));
            tokio::select! {
                biased;
                space = timeout(stall, space) => if space.is_err() {
                    self.close();
                },
                () = self.died() => {}
            }
            let mut state = self.state();
            state.sent += size;
            state.unconfirmed.push_back(piece.to_vec());
            state.send(DATA, piece);
            state.waiting.get_or_insert_with(Instant::now);
        }
    }

    /// Returns when the channel is closed or the peer is silent for too long.
    pub async fn died(&self) {
        let mut changed = self.changed.subscribe();
        loop {
            let waiting = {
                let state = self.state();
                if state.closed {
                    return;
                }
                state.waiting
            };
            let Some(waiting) = waiting else {
                let _ = changed.changed().await;
                continue;
            };
            tokio::select! {
                () = sleep_until(waiting + PATIENCE) => {}
                _ = changed.changed() => continue,
            }
            if self.state().waiting == Some(waiting) {
                self.close();
            }
        }
    }

    /// Everything that the peer did not confirm, and where it begins.
    pub fn rest(&self) -> (u64, VecDeque<Vec<u8>>) {
        let mut state = self.state();
        state.closed = true;
        (state.confirmed, std::mem::take(&mut state.unconfirmed))
    }

    pub fn start_reading(&self) {
        let mut state = self.state();
        state.reading = true;
        if state.received > 0 {
            state.confirm();
        }
    }

    /// Waits for ever after the last piece of a dead channel.
    pub async fn read(&self) -> Vec<u8> {
        self.until(|state| {
            let piece = state.inbox.pop_front()?;
            state.read += piece.len() as u64;
            // The peer needs it only when its window gets small.
            if state.read - state.read_told >= WINDOW / 4 {
                state.confirm();
            }
            Some(piece)
        })
        .await
    }

    /// What arrived and was not read. Nothing arrives after it.
    pub fn take_all(&self) -> VecDeque<Vec<u8>> {
        let mut state = self.state();
        state.closed = true;
        let pieces = std::mem::take(&mut state.inbox);
        drop(state);
        self.changed.send_replace(());
        pieces
    }
}
