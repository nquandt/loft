use std::{collections::BTreeSet, sync::Arc};

use iroh::endpoint;
use loft_data::DeviceId;
use n0_future::time::{Duration, Instant, sleep_until};
use tokio::sync::watch;

use super::{Lane, News, NewsReceiver, Order, Shared, Signal, rtc::Rtc};

/// The devices that may learn the addresses of this one.
pub type Allowed = BTreeSet<DeviceId>;

/// An attempt that takes longer has failed.
const OPEN: Duration = Duration::from_secs(20);
/// A channel that lived this long was good.
const GOOD: Duration = Duration::from_secs(30);
/// Between the starts of two attempts, whatever the peer asks for.
const APART: Duration = Duration::from_secs(3);
/// An honest peer makes its offers further apart. Each one costs sockets and a new key here.
const TOO_SOON: Duration = Duration::from_secs(1);
/// Before the next attempt, longer after each failure in a row. Where no direct path exists, trying
/// only costs battery.
const RETRY: [Duration; 6] = [
    Duration::from_secs(2),
    Duration::from_secs(10),
    Duration::from_secs(30),
    Duration::from_secs(2 * 60),
    Duration::from_secs(5 * 60),
    Duration::from_secs(15 * 60),
];

/// The longest of these waits where a channel did open, only not for long.
const WORKED: usize = 2;

struct Attempt {
    lane: Arc<Lane>,
    rtc: Rtc,
    since: Instant,
    open: bool,
}

struct Negotiation {
    shared: Arc<Shared>,
    /// One side alone makes the offers, so they never cross.
    offers: bool,
    allowed: bool,
    /// The peer allows a direct path, and iroh alone finds none.
    ready: bool,
    number: u32,
    attempt: Option<Attempt>,
    /// When the last one began.
    began: Option<Instant>,
    /// In a row.
    failures: usize,
    /// When the next attempt starts. Only on the side that makes the offers.
    next: Instant,
}

/// Opens a channel to one connected device, and again after it died, until the connection ends.
/// Does nothing in a program without WebRTC.
pub async fn negotiate(
    conn: endpoint::Connection,
    device: DeviceId,
    offers: bool,
    shared: Arc<Shared>,
    mut news: NewsReceiver,
    (mut allowed, mut wake): (watch::Receiver<Allowed>, watch::Receiver<()>),
) {
    if !Rtc::WORKS {
        return;
    }
    let mut state = Negotiation {
        shared,
        offers,
        allowed: false,
        ready: false,
        number: 0,
        attempt: None,
        began: None,
        failures: 0,
        next: Instant::now(),
    };
    loop {
        let is_allowed = allowed.borrow_and_update().contains(&device);
        state.allow(is_allowed);
        let timer = state.timer();
        let timer = async {
            match timer {
                Some(at) => sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = conn.closed() => return,
            changed = allowed.changed() => if changed.is_err() {
                return;
            },
            changed = wake.changed() => match changed {
                Ok(()) => state.wake(),
                Err(_) => return,
            },
            news = news.recv() => if let Some(news) = news {
                state.hear(news).await;
            },
            () = timer => match &state.attempt {
                Some(_) => state.over(),
                None => state.offer().await,
            },
        }
    }
}

impl Negotiation {
    fn say(&self, signal: Signal) {
        self.shared.order(Order::Say(signal));
    }

    fn ready(&self) {
        self.say(Signal::Ready { native: Rtc::NATIVE });
    }

    fn allow(&mut self, allowed: bool) {
        if std::mem::replace(&mut self.allowed, allowed) == allowed {
            return;
        }
        match (allowed, &self.attempt) {
            (true, _) => self.ready(),
            // The writer goes back to the relay, and that ends the attempt.
            (false, Some(attempt)) if attempt.open => attempt.lane.close(),
            (false, Some(_)) => self.over(),
            (false, None) => {}
        }
    }

    fn timer(&self) -> Option<Instant> {
        match &self.attempt {
            Some(attempt) => (!attempt.open).then_some(attempt.since + OPEN),
            None => (self.offers && self.allowed && self.ready).then_some(self.next),
        }
    }

    /// The person came back, or the network changed.
    fn wake(&mut self) {
        match &self.attempt {
            Some(attempt) if attempt.open => attempt.lane.ping(),
            Some(_) => {}
            None if self.offers => self.soon(),
            // Asks the other side to try.
            None if self.allowed => self.ready(),
            None => {}
        }
    }

    fn soon(&mut self) {
        self.next = self.next.min(Instant::now() + APART);
    }

    fn begin(&mut self, number: u32) -> Option<&Attempt> {
        self.number = number;
        self.attempt = None;
        self.began = Some(Instant::now());
        let (lane, packets) = Lane::new(number);
        let rtc = Rtc::new(lane.clone(), packets, self.shared.clone())?;
        self.shared.set_lane(lane.clone());
        let since = Instant::now();
        Some(self.attempt.insert(Attempt { lane, rtc, since, open: false }))
    }

    async fn offer(&mut self) {
        let number = self.number + 1;
        let offer = match self.begin(number) {
            Some(attempt) => attempt.rtc.offer().await,
            None => None,
        };
        match offer {
            Some(sdp) => self.say(Signal::Offer(number, sdp)),
            None => self.over(),
        }
    }

    /// The attempt that is not over yet and has this number.
    fn current(&mut self, number: u32) -> Option<&mut Attempt> {
        self.attempt.as_mut().filter(|attempt| attempt.lane.attempt == number)
    }

    async fn hear(&mut self, news: News) {
        match news {
            News::Signal(signal) => self.signal(signal).await,
            News::Candidate(number, json) if self.current(number).is_some() => {
                self.say(Signal::Candidate(number, json));
            }
            News::Candidate(..) => {}
            News::Open(number) => {
                if let Some(attempt) = self.current(number) {
                    attempt.open = true;
                    attempt.since = Instant::now();
                    let lane = attempt.lane.clone();
                    self.shared.order(Order::Use(lane));
                }
            }
            News::Closed(number) => self.closed(number),
            News::Lost(number) => {
                if let Some(attempt) = self.current(number) {
                    let good = attempt.since.elapsed() >= GOOD;
                    self.failures = if good { 0 } else { self.failures.min(WORKED) };
                    self.over();
                }
            }
        }
    }

    fn closed(&mut self, number: u32) {
        match self.current(number) {
            // The writer notices, goes back to the relay and says that it is lost.
            Some(attempt) if attempt.open => attempt.lane.close(),
            Some(_) => self.over(),
            None => {}
        }
    }

    fn is_too_soon(&self) -> bool {
        self.began.is_some_and(|began| began.elapsed() < TOO_SOON)
    }

    async fn signal(&mut self, signal: Signal) {
        match signal {
            // After a reconnect, the caller may need a moment to know the person again. Without an
            // answer, the peer would wait until the attempt is too old.
            Signal::Offer(number, _) if !self.allowed => self.say(Signal::End(number)),
            Signal::Offer(number, _) if self.is_too_soon() && !self.offers => {
                self.say(Signal::End(number));
            }
            Signal::Ready { native } => {
                self.ready = !(native && Rtc::NATIVE);
                if self.number > 0 {
                    self.soon();
                }
            }
            Signal::Offer(number, sdp) if !self.offers && number > self.number => {
                if let Some(attempt) = &self.attempt {
                    attempt.lane.close();
                }
                let answer = match self.begin(number) {
                    Some(attempt) => attempt.rtc.answer(&sdp).await,
                    None => None,
                };
                match answer {
                    Some(sdp) => self.say(Signal::Answer(number, sdp)),
                    None => self.over(),
                }
            }
            Signal::Answer(number, sdp) if self.offers => {
                let Some(attempt) = self.current(number) else { return };
                if attempt.rtc.accept(&sdp).await.is_none() {
                    self.over();
                }
            }
            Signal::Candidate(number, json) => {
                if let Some(attempt) = self.current(number) {
                    attempt.rtc.candidate(&json).await;
                }
            }
            Signal::End(number) => self.closed(number),
            _ => {}
        }
    }

    /// The attempt failed, or its channel died.
    fn over(&mut self) {
        self.attempt = None;
        self.say(Signal::End(self.number));
        self.next = Instant::now() + RETRY[self.failures.min(RETRY.len() - 1)];
        self.failures += 1;
    }
}
