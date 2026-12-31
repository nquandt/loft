use std::{
    any::Any,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    },
    thread::Thread,
};

use anyhow::Result;
use rtrb::{Consumer, Producer, RingBuffer};

/// A running microphone and speaker. Dropping it stops them.
pub type Stream = Box<dyn Any>;

/// Where sound comes from and goes to.
pub trait Devices: Send + 'static {
    /// Starts both. Called again after a device was lost, on the same thread, and the new
    /// devices may have other sample rates.
    ///
    /// The implementation calls `ends.microphone` and `ends.speaker` with the sample rates, and
    /// moves the results into its callbacks.
    fn open(&mut self, ends: Ends<'_>) -> Result<Stream>;
}

/// Makes the two ends that a device callback uses.
pub struct Ends<'a> {
    pub(crate) wake: Wake,
    pub(crate) microphone: &'a mut Option<Side<Consumer<f32>>>,
    pub(crate) speaker: &'a mut Option<Side<Producer<f32>>>,
}

/// The engine's end of a queue of samples.
pub(crate) struct Side<Q> {
    pub queue: Q,
    pub rate: u32,
    /// The largest number of samples that a callback asked for.
    pub burst: Arc<AtomicUsize>,
}

/// Wakes the audio thread, and tells it when a device is gone.
#[derive(Clone)]
pub(crate) struct Wake {
    pub thread: Thread,
    pub lost: Arc<AtomicBool>,
}

/// Holds half a second. It is never that full, unless the audio thread stands still.
fn queue(rate: u32) -> (Producer<f32>, Consumer<f32>) {
    RingBuffer::new(rate as usize / 2)
}

impl Ends<'_> {
    pub fn microphone(&mut self, rate: u32) -> Microphone {
        let (producer, consumer) = queue(rate);
        *self.microphone = Some(Side { queue: consumer, rate, burst: Default::default() });
        Microphone { queue: producer, wake: self.wake.clone() }
    }

    pub fn speaker(&mut self, rate: u32) -> Speaker {
        let (producer, consumer) = queue(rate);
        let burst = Arc::new(AtomicUsize::new(0));
        *self.speaker = Some(Side { queue: producer, rate, burst: burst.clone() });
        Speaker { queue: consumer, burst, wake: self.wake.clone() }
    }

    /// For error callbacks: the engine closes the devices and opens them again.
    pub fn lost(&self) -> impl Fn() + Send + Clone + 'static {
        let wake = self.wake.clone();
        move || {
            wake.lost.store(true, Relaxed);
            wake.thread.unpark();
        }
    }
}

/// For the callback of the microphone. It does not lock and does not allocate.
pub struct Microphone {
    queue: Producer<f32>,
    wake: Wake,
}

impl Microphone {
    /// Takes one channel of samples. If the engine is too slow, samples are dropped.
    pub fn push(&mut self, samples: impl IntoIterator<Item = f32>) {
        for sample in samples {
            if self.queue.push(sample).is_err() {
                break;
            }
        }
        self.wake.thread.unpark();
    }
}

/// For the callback of the speaker. It does not lock and does not allocate.
pub struct Speaker {
    queue: Consumer<f32>,
    burst: Arc<AtomicUsize>,
    wake: Wake,
}

impl Speaker {
    /// Gives `count` samples of one channel. If the engine is too slow, they end with silence.
    pub fn pull(&mut self, count: usize) -> impl Iterator<Item = f32> {
        self.burst.fetch_max(count, Relaxed);
        self.wake.thread.unpark();
        (0..count).map(|_| self.queue.pop().unwrap_or(0.0))
    }
}
