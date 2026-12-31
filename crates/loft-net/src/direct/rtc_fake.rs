//! Data channels inside this process. A test can make them lose packets or refuse to open.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, OnceLock, Weak},
};

use n0_future::task::{self, AbortOnDropHandle};
use tokio::sync::mpsc;

use super::{Lane, News, Shared};

/// How the network treats one side of one connection.
#[derive(Clone, Copy, Default)]
pub struct Weather {
    /// Nothing that this side sends arrives, and nobody notices.
    pub loses: bool,
    /// No channel opens.
    pub blocked: bool,
    pub attempts: usize,
    /// Packets that this side sent.
    pub packets: usize,
}

struct End {
    lane: Arc<Lane>,
    shared: Arc<Shared>,
    packets: mpsc::UnboundedReceiver<Vec<u8>>,
}

#[derive(Default)]
struct World {
    /// By address. The `Weak` keeps the address from being used for another connection later.
    weather: HashMap<usize, (Weak<Shared>, Weather)>,
    ends: HashMap<String, End>,
    next: usize,
}

fn world() -> MutexGuard<'static, World> {
    static WORLD: OnceLock<Mutex<World>> = OnceLock::new();
    WORLD.get_or_init(Mutex::default).lock().unwrap()
}

pub fn weather<T>(side: &Arc<Shared>, change: impl FnOnce(&mut Weather) -> T) -> T {
    let address = Arc::as_ptr(side) as usize;
    let new = || (Arc::downgrade(side), Weather::default());
    change(&mut world().weather.entry(address).or_insert_with(new).1)
}

pub struct Rtc {
    shared: Arc<Shared>,
    /// Until the two sides know each other.
    end: Mutex<Option<End>>,
    offer: Mutex<String>,
    /// Both ways, on the side that made the offer.
    pumps: Mutex<Vec<AbortOnDropHandle<()>>>,
    /// The other side, after the channel opened.
    peer: Mutex<Option<(u32, Arc<Shared>)>>,
}

impl Rtc {
    pub const WORKS: bool = true;
    pub const NATIVE: bool = false;

    pub fn new(
        lane: Arc<Lane>,
        packets: mpsc::UnboundedReceiver<Vec<u8>>,
        shared: Arc<Shared>,
    ) -> Option<Self> {
        weather(&shared, |w| w.attempts += 1);
        let end = End { lane, shared: shared.clone(), packets };
        Some(Self {
            shared,
            end: Mutex::new(Some(end)),
            offer: Mutex::default(),
            pumps: Mutex::default(),
            peer: Mutex::default(),
        })
    }

    pub async fn offer(&self) -> Option<String> {
        let number = self.end.lock().unwrap().as_ref()?.lane.attempt;
        self.shared.tell(News::Candidate(number, "{}".into()));
        let mut world = world();
        world.next += 1;
        let name = world.next.to_string();
        self.offer.lock().unwrap().clone_from(&name);
        Some(name)
    }

    pub async fn answer(&self, offer: &str) -> Option<String> {
        let end = self.end.lock().unwrap().take()?;
        world().ends.insert(offer.into(), end);
        Some(offer.into())
    }

    pub async fn accept(&self, answer: &str) -> Option<()> {
        assert_eq!(*self.offer.lock().unwrap(), answer);
        let (mine, theirs) = (self.end.lock().unwrap().take()?, world().ends.remove(answer)?);
        if weather(&mine.shared, |w| w.blocked) {
            mine.shared.tell(News::Closed(mine.lane.attempt));
            return Some(());
        }
        let number = mine.lane.attempt;
        *self.peer.lock().unwrap() = Some((number, theirs.shared.clone()));
        for side in [&mine.shared, &theirs.shared] {
            side.tell(News::Open(number));
        }
        let pump =
            |mut from: mpsc::UnboundedReceiver<Vec<u8>>, side: Arc<Shared>, to: Arc<Lane>| {
                AbortOnDropHandle::new(task::spawn(async move {
                    while let Some(packet) = from.recv().await {
                        let lost = weather(&side, |w| {
                            w.packets += 1;
                            w.loses
                        });
                        if !lost {
                            to.arrived(&packet);
                        }
                    }
                }))
            };
        *self.pumps.lock().unwrap() = vec![
            pump(mine.packets, mine.shared, theirs.lane.clone()),
            pump(theirs.packets, theirs.shared, mine.lane),
        ];
        Some(())
    }

    pub async fn candidate(&self, _: &str) {}
}

impl Drop for Rtc {
    fn drop(&mut self) {
        // The other browser hears of it, if the network still works.
        if let Some((number, peer)) = self.peer.lock().unwrap().take()
            && !weather(&self.shared, |w| w.loses)
        {
            peer.tell(News::Closed(number));
        }
    }
}
