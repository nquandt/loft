use std::sync::Arc;

use loft_net::{Hub, Incoming, Limits, Relays};
use loft_push::{Outcome, Sender, Subscription, Urgency};
use loft_store::{Batch, Store};
use n0_future::time::{self, Duration, SystemTime};
use tokio::sync::mpsc;

use crate::{Attic, Effects, Push};

#[derive(Clone, Debug)]
pub struct Options {
    /// The web address in links and in pushes, without a slash at the end.
    pub site: String,
    pub relays: Relays,
}

const PUSH_LIFE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

fn now_ms() -> u64 {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    u64::try_from(now.as_millis()).unwrap_or(u64::MAX)
}

/// Runs until something fails. `ready` gets the claim link, if the attic has no owner yet.
pub async fn run(
    store: Store,
    options: Options,
    ready: impl FnOnce(&Attic),
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut attic = Attic::load(store.load(b"").await?);
    settle(&store, &mut attic, None, None).await?;
    let mut hub = Hub::start(loft_net::Config {
        connection_key: attic.connection_secret(),
        device_key: attic.device_key(),
        relays: options.relays.clone(),
        limits: Limits { connections: 256, ..Limits::default() },
    })
    .await?;
    let sender = Sender::new(&options.site).map_err(|e| format!("{e:?}"))?;
    let (gone, mut ended) = mpsc::unbounded_channel();
    let pusher = (Arc::new(sender), gone);
    let mut clock = time::interval(Duration::from_secs(1));
    ready(&attic);
    loop {
        tokio::select! {
            incoming = hub.next() => match incoming.ok_or("the network stopped")? {
                Incoming::Voice(..) => {}
                Incoming::Connected(peer) => attic.connected(peer),
                Incoming::Disconnected(device) => attic.disconnected(device),
                Incoming::Message(device, message) => attic.message(device, message, now_ms()),
            },
            Some(device) = ended.recv() => attic.push_gone(device),
            _ = clock.tick() => attic.tick(now_ms()),
        }
        settle(&store, &mut attic, Some(&hub), Some(&pusher)).await?;
    }
}

type Pusher = (Arc<Sender>, mpsc::UnboundedSender<loft_data::DeviceId>);

async fn settle(
    store: &Store,
    attic: &mut Attic,
    hub: Option<&Hub>,
    pusher: Option<&Pusher>,
) -> Result<(), loft_store::Error> {
    let Effects { puts, deletes, sends, pushes, drops } = attic.take_effects();
    let mut batch = Batch::new();
    for (key, value) in puts {
        batch.put(key, value);
    }
    for key in deletes {
        batch.delete(key);
    }
    store.commit(batch).await?;
    if let Some(hub) = hub {
        for (to, message) in sends {
            hub.send(to, message);
        }
        for device in drops {
            hub.disconnect(device);
        }
    }
    if let Some((sender, gone)) = pusher {
        for push in pushes {
            tokio::spawn(deliver(sender.clone(), push, gone.clone()));
        }
    }
    Ok(())
}

async fn deliver(
    sender: Arc<Sender>,
    push: Push,
    gone: mpsc::UnboundedSender<loft_data::DeviceId>,
) {
    let to = push.to;
    let (Ok(p256dh), Ok(auth), Ok(vapid_private)) =
        (to.p256dh.try_into(), to.auth.try_into(), to.vapid_private.try_into())
    else {
        let _ = gone.send(push.device);
        return;
    };
    let to = Subscription { endpoint: to.endpoint, p256dh, auth, vapid_private };
    let mut payload = push.payload.as_slice();
    for attempt in 0..5u32 {
        let wait = match sender.send(&to, payload, Urgency::High, PUSH_LIFE).await {
            Outcome::Accepted => return,
            Outcome::Gone | Outcome::Invalid(_) => {
                let _ = gone.send(push.device);
                return;
            }
            // The phone then only says that there is something new.
            Outcome::TooLarge if !payload.is_empty() => {
                payload = b"";
                continue;
            }
            Outcome::TryLater { after } => after.unwrap_or(Duration::from_secs(5 << (2 * attempt))),
            outcome => {
                eprintln!("a push was refused: {outcome:?}");
                return;
            }
        };
        time::sleep(wait).await;
    }
}
