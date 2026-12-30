use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use n0_future::{
    task::{self, AbortOnDropHandle},
    time::{Duration, Instant, sleep},
};
use tokio::sync::watch;

use crate::{Address, ConnectionKey, net::Inner};

/// A connection that lived this long was good, so the delays start again from the shortest.
const GOOD: Duration = Duration::from_secs(30);
/// `wake` restarts an attempt only if it is older. Otherwise many calls would let none finish.
const FRESH: Duration = Duration::from_secs(3);

/// Runs one task for each wanted address. The tasks stop with this one.
pub async fn supervise(
    inner: Arc<Inner>,
    mut wanted: watch::Receiver<BTreeMap<ConnectionKey, Address>>,
) {
    let mut wake = inner.wake.subscribe();
    let mut tasks: HashMap<ConnectionKey, (Address, AbortOnDropHandle<()>)> = HashMap::new();
    loop {
        tokio::select! {
            changed = wanted.changed() => {
                if changed.is_err() {
                    return;
                }
                let wanted = wanted.borrow_and_update().clone();
                tasks.retain(|key, (address, _)| wanted.get(key) == Some(address));
                for (key, address) in wanted {
                    tasks.entry(key).or_insert_with(|| {
                        let task = task::spawn(keep_connected(inner.clone(), address.clone()));
                        (address, AbortOnDropHandle::new(task))
                    });
                }
            }
            _ = wake.changed() => {
                inner.network_change().await;
                inner.probe();
            }
        }
    }
}

async fn keep_connected(inner: Arc<Inner>, address: Address) {
    let key = address.connection_key;
    let mut wake = inner.wake.subscribe();
    let mut changed = inner.changed.subscribe();
    let mut attempt = 0;
    let mut first = true;
    loop {
        if inner.peer(key).is_some() {
            let since = Instant::now();
            let _ = changed.wait_for(|()| inner.peer(key).is_none()).await;
            if since.elapsed() >= GOOD {
                attempt = 0;
            }
        }
        // A new address is dialed at once.
        let wait = if first { Duration::ZERO } else { delay(attempt, inner.limits.retry) };
        first = false;
        tokio::select! {
            () = sleep(wait) => {}
            _ = wake.changed() => attempt = 0,
            _ = changed.wait_for(|()| inner.peer(key).is_some()) => continue,
        }
        attempt += 1;
        tokio::select! {
            _ = inner.dial(&address) => {}
            () = woken(&mut wake) => attempt = 0,
        }
    }
}

async fn woken(wake: &mut watch::Receiver<()>) {
    let start = Instant::now();
    loop {
        let _ = wake.changed().await;
        if start.elapsed() >= FRESH {
            return;
        }
    }
}

/// Almost none after the loss of a good connection, then doubling. The random part keeps devices that lost
/// the same peer from dialing it, or each other, at the same moment.
fn delay(attempt: u32, (first, longest): (Duration, Duration)) -> Duration {
    let mut random = [0; 4];
    // Without randomness the delays are only less spread.
    let _ = getrandom::fill(&mut random);
    let random = f64::from(u32::from_le_bytes(random)) / f64::from(u32::MAX);
    if attempt == 0 {
        return first.mul_f64(random / 4.0);
    }
    let full = first.saturating_mul(1 << (attempt - 1).min(16)).min(longest);
    full.mul_f64(0.5 + random / 2.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_grow_to_a_limit_and_differ() {
        let range = (Duration::from_secs(1), Duration::from_secs(60));
        for (attempt, longest) in [(0, 0.25), (1, 1.0), (2, 2.0), (6, 32.0), (7, 60.0), (99, 60.0)]
        {
            for _ in 0..100 {
                let delay = delay(attempt, range).as_secs_f64();
                assert!(delay <= longest);
                assert!(attempt == 0 || delay >= longest / 2.0);
            }
        }
        assert_ne!(delay(5, range), delay(5, range));
    }
}
