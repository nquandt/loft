use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed},
        mpsc as std_mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow};
use tokio::sync::mpsc;

use crate::{
    Core, Devices, Packet, Settings, Stream,
    devices::{Ends, Side, Wake},
};

/// How long to wait before lost devices are opened again.
const REOPEN: Duration = Duration::from_millis(500);

/// The sound of one running call. Dropping it closes the devices.
pub struct Audio {
    shared: Arc<Shared>,
    received: std_mpsc::Sender<(Packet, Duration)>,
    started: Instant,
    thread: Option<JoinHandle<()>>,
}

/// The packets to send.
pub struct Outgoing(mpsc::Receiver<Packet>);

impl Outgoing {
    /// Waits for the next packet. `None` if the audio thread stopped.
    pub async fn next(&mut self) -> Option<Packet> {
        self.0.recv().await
    }
}

#[derive(Default)]
struct Shared {
    end: AtomicBool,
    muted: AtomicBool,
    // Loudest sample of the last 10 ms, as the bits of an f32.
    microphone: AtomicU32,
    speaker: AtomicU32,
    concealed: AtomicU64,
    played: AtomicU64,
    buffered_ms: AtomicU32,
}

/// From 0 to 1. The microphone level is measured before mute, so the app can say "you are muted".
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Levels {
    pub microphone: f32,
    pub speaker: f32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    /// Samples that were made up because a packet was missing. Silence before the first packet
    /// does not count.
    pub concealed: u64,
    pub played: u64,
    pub buffered_ms: u32,
}

impl Audio {
    /// Opens the devices. This blocks until they run, which can take a second.
    pub fn start(devices: impl Devices, settings: Settings) -> Result<(Self, Outgoing)> {
        let core = Core::new(settings)?;
        let shared = Arc::new(Shared::default());
        let (received, from_network) = std_mpsc::channel();
        // One second. If nobody takes the packets, the newest ones are dropped.
        let (to_network, to_send) = mpsc::channel(50);
        let (opened_tx, opened) = std_mpsc::sync_channel(1);
        let started = Instant::now();
        let mut worker = Worker {
            core,
            devices: Box::new(devices),
            shared: shared.clone(),
            from_network,
            to_network,
            started,
            step: Vec::new(),
        };
        let thread =
            thread::Builder::new().name("voice".into()).spawn(move || match worker.open() {
                Ok(open) => {
                    let _ = opened_tx.send(Ok(()));
                    worker.run(open);
                }
                Err(err) => {
                    let _ = opened_tx.send(Err(err));
                }
            })?;
        opened.recv().map_err(|_| anyhow!("the audio thread stopped"))??;
        Ok((Self { shared, received, started, thread: Some(thread) }, Outgoing(to_send)))
    }

    pub fn mute(&self, muted: bool) {
        self.shared.muted.store(muted, Relaxed);
    }

    /// Takes a packet from the network, in any order.
    pub fn receive(&self, packet: Packet) {
        let _ = self.received.send((packet, self.started.elapsed()));
    }

    pub fn levels(&self) -> Levels {
        let read = |level: &AtomicU32| f32::from_bits(level.load(Relaxed));
        Levels { microphone: read(&self.shared.microphone), speaker: read(&self.shared.speaker) }
    }

    pub fn stats(&self) -> Stats {
        Stats {
            concealed: self.shared.concealed.load(Relaxed),
            played: self.shared.played.load(Relaxed),
            buffered_ms: self.shared.buffered_ms.load(Relaxed),
        }
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.shared.end.store(true, Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

struct Worker {
    core: Core,
    devices: Box<dyn Devices>,
    shared: Arc<Shared>,
    from_network: std_mpsc::Receiver<(Packet, Duration)>,
    to_network: mpsc::Sender<Packet>,
    started: Instant,
    /// 10 ms of samples. Kept to save allocations.
    step: Vec<f32>,
}

struct Open {
    microphone: Side<rtrb::Consumer<f32>>,
    speaker: Side<rtrb::Producer<f32>>,
    lost: Arc<AtomicBool>,
    _stream: Stream,
}

impl Worker {
    fn open(&mut self) -> Result<Open> {
        let lost = Arc::new(AtomicBool::new(false));
        let (mut microphone, mut speaker) = (None, None);
        let stream = self.devices.open(Ends {
            wake: Wake { thread: thread::current(), lost: lost.clone() },
            microphone: &mut microphone,
            speaker: &mut speaker,
        })?;
        Ok(Open {
            microphone: microphone.context("no microphone")?,
            speaker: speaker.context("no speaker")?,
            lost,
            _stream: stream,
        })
    }

    fn run(&mut self, mut open: Open) {
        while !self.shared.end.load(Relaxed) {
            if open.lost.load(Relaxed) {
                tracing::warn!("audio device lost");
                drop(open);
                open = loop {
                    thread::park_timeout(REOPEN);
                    if self.shared.end.load(Relaxed) {
                        return;
                    }
                    match self.open() {
                        Ok(open) => break open,
                        Err(err) => tracing::warn!("no audio device: {err:#}"),
                    }
                };
            }
            if let Err(err) = self.step(&mut open) {
                tracing::error!("audio stopped: {err:#}");
                return;
            }
            // The callbacks of the devices wake this thread. The timeout is for devices that
            // are gone without an error.
            thread::park_timeout(Duration::from_millis(20));
        }
    }

    /// Does all work that is ready. The speaker comes first: the echo canceller must know what
    /// is played before it comes back through the microphone.
    fn step(&mut self, open: &mut Open) -> Result<()> {
        self.core.mute(self.shared.muted.load(Relaxed));
        while let Ok((packet, at)) = self.from_network.try_recv() {
            self.core.receive(&packet, at);
        }

        let Side { queue, rate, burst } = &mut open.speaker;
        let len = *rate as usize / 100;
        self.step.resize(len, 0.0);
        // Enough for one callback of the device, and 10 ms for the way through this thread.
        let wanted = burst.load(Relaxed) + len;
        while queue.buffer().capacity() - queue.slots() < wanted && queue.slots() >= len {
            self.core.play(&mut self.step, *rate, self.started.elapsed())?;
            self.shared.speaker.store(peak(&self.step), Relaxed);
            for sample in &self.step {
                let _ = queue.push(*sample);
            }
        }

        let Side { queue, rate, .. } = &mut open.microphone;
        let len = *rate as usize / 100;
        self.step.resize(len, 0.0);
        while queue.slots() >= len {
            self.step.fill_with(|| queue.pop().unwrap_or(0.0));
            self.shared.microphone.store(peak(&self.step), Relaxed);
            if let Some(packet) = self.core.capture(&self.step, *rate)? {
                let _ = self.to_network.try_send(packet);
            }
        }

        let (stats, buffered) = self.core.statistics();
        self.shared
            .concealed
            .store(stats.concealed_samples - stats.silent_concealed_samples, Relaxed);
        self.shared.played.store(stats.total_samples_received, Relaxed);
        self.shared.buffered_ms.store(buffered.max(0) as u32, Relaxed);
        Ok(())
    }
}

fn peak(samples: &[f32]) -> u32 {
    samples.iter().fold(0f32, |peak, sample| peak.max(sample.abs())).min(1.0).to_bits()
}
