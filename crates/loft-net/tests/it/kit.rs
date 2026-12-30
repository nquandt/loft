use std::{future::Future, net::Ipv4Addr, time::Duration};

use iroh_relay::server::{RelayConfig, Server, ServerConfig};
use loft_data::SecretKey;
use loft_net::*;
use tokio::time::timeout;

pub async fn within<T>(seconds: u64, what: &str, future: impl Future<Output = T>) -> T {
    let result = timeout(Duration::from_secs(seconds), future).await;
    result.unwrap_or_else(|_| panic!("{what}: nothing after {seconds} s"))
}

pub fn connection_key(n: u8) -> ConnectionSecret {
    ConnectionSecret::from_seed([n; 32])
}

pub fn device_key(n: u8) -> SecretKey {
    SecretKey::from_seed([n.wrapping_add(100); 32])
}

pub fn peer(n: u8) -> Peer {
    Peer { device: device_key(n).device(), connection_key: connection_key(n).public() }
}

/// The two numbers with the smaller connection key first: that side makes the choices.
pub fn ordered(a: u8, b: u8) -> (u8, u8) {
    if connection_key(a).public() < connection_key(b).public() { (a, b) } else { (b, a) }
}

pub async fn start(n: u8, relays: Relays, limits: Limits) -> (Net, Events) {
    let (connection_key, device_key) = (connection_key(n), device_key(n));
    Net::start(Config { connection_key, device_key, relays, limits }).await.unwrap()
}

/// Without a relay, only on this machine.
pub async fn local(n: u8) -> (Net, Events) {
    start(n, Relays::None, Limits::default()).await
}

/// The address, once the endpoint knows its own.
pub async fn address(net: &Net) -> Address {
    within(10, "own address", async {
        loop {
            let address = net.address();
            if !address.direct.is_empty() {
                return address;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
}

pub async fn pair(a: u8, b: u8) -> [(Net, Events, Connection); 2] {
    let (net_a, mut events_a) = local(a).await;
    let (net_b, mut events_b) = local(b).await;
    assert_eq!(net_a.connect(&address(&net_b).await).await, Ok(peer(b)));
    let conn_a = connected(&mut events_a).await;
    let conn_b = connected(&mut events_b).await;
    assert_eq!((conn_a.peer(), conn_b.peer()), (peer(b), peer(a)));
    [(net_a, events_a, conn_a), (net_b, events_b, conn_b)]
}

pub async fn connected(events: &mut Events) -> Connection {
    match within(20, "connected", events.next()).await {
        Some(Event::Connected(conn)) => conn,
        other => panic!("{other:?}"),
    }
}

pub async fn disconnected(events: &mut Events) -> (ConnectionId, Reason) {
    match within(20, "disconnected", events.next()).await {
        Some(Event::Disconnected { id, reason, .. }) => (id, reason),
        other => panic!("{other:?}"),
    }
}

/// Plain HTTP, like `iroh-relay --dev`, so that a browser can use it too.
pub async fn relay() -> (Server, Relays) {
    let mut config = ServerConfig::default();
    config.relay = Some(RelayConfig::new((Ipv4Addr::LOCALHOST, 0)));
    let server = Server::spawn(config).await.unwrap();
    let url = format!("http://{}", server.http_addr().unwrap());
    (server, Relays::Custom(vec![url]))
}

pub fn blob(len: usize) -> Message {
    Message::MailboxAppend { address: MailboxAddress([1; 32]), blob: vec![7; len] }
}

pub fn blob_len(message: &Message) -> usize {
    match message {
        Message::MailboxAppend { blob, .. } => blob.len(),
        other => panic!("{other:?}"),
    }
}
