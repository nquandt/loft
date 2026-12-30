//! Makes a good network bad, for tests.

use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Default)]
pub struct Impairment {
    /// Share of packets that are lost, from 0 to 1, in each direction.
    pub loss: f32,
    /// Each packet waits a random time up to this. So packets overtake each other.
    pub jitter: Duration,
}

/// Packets that wait for their time.
pub struct Delay<T> {
    impairment: Impairment,
    waiting: BTreeMap<(Instant, u64), T>,
    count: u64,
}

impl<T> Delay<T> {
    pub fn new(impairment: Impairment) -> Self {
        Self { impairment, waiting: BTreeMap::new(), count: 0 }
    }

    pub fn push(&mut self, item: T) {
        let Impairment { loss, jitter } = self.impairment;
        if fastrand::f32() < loss {
            return;
        }
        self.count += 1;
        self.waiting.insert((Instant::now() + jitter.mul_f32(fastrand::f32()), self.count), item);
    }

    pub fn pop(&mut self) -> Option<T> {
        let first = self.waiting.first_entry()?;
        (first.key().0 <= Instant::now()).then(|| first.remove())
    }

    /// When the next packet may go.
    pub fn next_at(&self) -> Option<Instant> {
        self.waiting.first_key_value().map(|((at, _), _)| *at)
    }
}
