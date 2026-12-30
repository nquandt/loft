//! A peer that does not follow the protocol. It is a plain iroh endpoint, and it builds the
//! Hello from the documentation, not from the code of the crate.

use std::time::Duration;

use iroh::{
    Endpoint, EndpointAddr, EndpointId, SecretKey as IrohKey, TransportAddr,
    endpoint::{Connection as Quic, ConnectionError, RecvStream, SendStream, presets},
};
use loft_data::{Purpose, SecretKey, Sig};
use loft_net::*;

use crate::kit::*;

const PROTOCOL_ERROR: u32 = 2;

pub struct Raw {
    endpoint: Endpoint,
    pub seed: u8,
}

pub struct RawConn {
    conn: Quic,
    send: SendStream,
    recv: RecvStream,
}

pub struct Lie<'a> {
    key: SecretKey,
    role: &'a [u8],
    version: &'a [u8],
    session: Option<[u8; 32]>,
    dialer: Option<ConnectionKey>,
}

impl Raw {
    pub async fn start(seed: u8) -> Self {
        let endpoint = Endpoint::builder(presets::Minimal)
            .secret_key(IrohKey::from_bytes(&[seed; 32]))
            .alpns(vec![ALPN.to_vec()])
            .bind()
            .await
            .unwrap();
        Self { endpoint, seed }
    }

    pub async fn dial(&self, net: &Net) -> RawConn {
        let address = address(net).await;
        let id = EndpointId::from_bytes(&address.connection_key.0).unwrap();
        let direct = address.direct.into_iter().map(TransportAddr::Ip);
        let target = EndpointAddr::from_parts(id, direct);
        let conn = self.endpoint.connect(target, ALPN).await.unwrap();
        let (send, recv) = conn.open_bi().await.unwrap();
        RawConn { conn, send, recv }
    }

    pub fn truth(&self) -> Lie<'static> {
        let key = device_key(self.seed);
        Lie { key, role: b"d", version: b"loft/1", session: None, dialer: None }
    }
}

impl RawConn {
    fn session(&self) -> [u8; 32] {
        let mut session = [0; 32];
        self.conn.export_keying_material(&mut session, b"loft/1 hello", &[]).unwrap();
        session
    }

    pub fn hello(&self, raw: &Raw, lie: Lie) -> Vec<u8> {
        let dialer = lie.dialer.unwrap_or(connection_key(raw.seed).public()).0;
        let accepter = *self.conn.remote_id().as_bytes();
        let (instance, session) = ([9u8; 16], lie.session.unwrap_or(self.session()));
        let signed = [lie.version, &dialer, &accepter, lie.role, &session, &instance].concat();
        let sig: Sig = lie.key.sign(Purpose::Hello, &signed);
        let device = device_key(raw.seed).device();
        postcard::to_allocvec(&(device, instance, sig)).unwrap()
    }

    pub async fn write(&mut self, frame: &[u8]) {
        let len = u32::try_from(frame.len()).unwrap().to_be_bytes();
        // The other side may be gone already; the test looks at the reason.
        let _ = self.send.write_all(&[&len[..], frame].concat()).await;
    }

    pub async fn read(&mut self) -> Vec<u8> {
        let mut len = [0; 4];
        self.recv.read_exact(&mut len).await.unwrap();
        let mut frame = vec![0; u32::from_be_bytes(len) as usize];
        self.recv.read_exact(&mut frame).await.unwrap();
        frame
    }

    async fn close_code(&self) -> u64 {
        match within(15, "close", self.conn.closed()).await {
            ConnectionError::ApplicationClosed(close) => close.error_code.into_inner(),
            other => panic!("{other:?}"),
        }
    }
}

/// The victim has the smaller key, so it makes the choice and the attacker only listens.
pub async fn victim_and_attacker() -> (Net, Events, Raw) {
    let (victim, attacker) = ordered(1, 2);
    let (net, events) = local(victim).await;
    (net, events, Raw::start(attacker).await)
}

async fn assert_refused(lie: impl FnOnce(&Raw, &RawConn) -> Vec<u8>) {
    let (net, mut events, raw) = victim_and_attacker().await;
    let mut conn = raw.dial(&net).await;
    let hello = lie(&raw, &conn);
    conn.write(&hello).await;
    assert_eq!(conn.close_code().await, u64::from(PROTOCOL_ERROR));
    net.close().await;
    assert!(events.next().await.is_none(), "the caller saw the peer");
}

pub async fn greeted(raw: &Raw, net: &Net, events: &mut Events) -> (RawConn, Connection) {
    let mut conn = raw.dial(net).await;
    let hello = conn.hello(raw, raw.truth());
    conn.write(&hello).await;
    // Hello, then the choice.
    conn.read().await;
    conn.read().await;
    let seen = connected(events).await;
    assert_eq!(seen.peer(), peer(raw.seed));
    (conn, seen)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_true_hello_from_the_documentation_is_accepted() {
    let (net, mut events, raw) = victim_and_attacker().await;
    greeted(&raw, &net, &mut events).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hello_signed_by_another_device_is_refused() {
    assert_refused(|raw, conn| conn.hello(raw, Lie { key: device_key(77), ..raw.truth() })).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hello_with_the_other_role_is_refused() {
    assert_refused(|raw, conn| conn.hello(raw, Lie { role: b"a", ..raw.truth() })).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hello_for_another_version_is_refused() {
    assert_refused(|raw, conn| conn.hello(raw, Lie { version: b"loft/2", ..raw.truth() })).await;
}

/// Someone in the middle passes on the Hello of another endpoint.
#[tokio::test(flavor = "multi_thread")]
async fn a_hello_for_another_connection_key_is_refused() {
    let dialer = Some(connection_key(50).public());
    assert_refused(|raw, conn| conn.hello(raw, Lie { dialer, ..raw.truth() })).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hello_that_is_no_hello_is_refused() {
    assert_refused(|_, _| vec![1, 2, 3]).await;
    assert_refused(|_, _| vec![0; 5000]).await;
}

/// The same two endpoints and the same roles: only the session differs.
#[tokio::test(flavor = "multi_thread")]
async fn a_hello_from_an_earlier_connection_is_refused() {
    let (net, mut events, raw) = victim_and_attacker().await;
    let mut first = raw.dial(&net).await;
    let recorded = first.hello(&raw, raw.truth());
    first.write(&recorded).await;
    let seen = connected(&mut events).await;
    drop(seen);
    disconnected(&mut events).await;

    let mut second = raw.dial(&net).await;
    second.write(&recorded).await;
    assert_eq!(second.close_code().await, u64::from(PROTOCOL_ERROR));
    net.close().await;
    assert!(events.next().await.is_none());
}

/// The accepter sends back what the dialer sent.
#[tokio::test(flavor = "multi_thread")]
async fn a_dialer_refuses_its_own_hello_from_the_other_side() {
    let raw = Raw::start(2).await;
    let (net, mut events) = local(1).await;
    let endpoint = raw.endpoint.clone();
    let mirror = tokio::spawn(async move {
        let conn = endpoint.accept().await.unwrap().await.unwrap();
        let (send, recv) = conn.accept_bi().await.unwrap();
        let mut conn = RawConn { conn, send, recv };
        let hello = conn.read().await;
        conn.write(&hello).await;
        conn.close_code().await
    });
    let direct = raw.endpoint.bound_sockets().into_iter().map(|mut socket| {
        if socket.ip().is_unspecified() && socket.is_ipv4() {
            socket.set_ip([127, 0, 0, 1].into());
        }
        socket
    });
    let target = Address { direct: direct.collect(), ..Address::from(connection_key(2).public()) };
    assert_eq!(net.connect(&target).await, Err(ConnectError::Refused));
    assert_eq!(mirror.await.unwrap(), u64::from(PROTOCOL_ERROR));
    net.close().await;
    assert!(events.next().await.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_frame_over_the_limit_ends_the_connection_before_its_body() {
    let (net, mut events, raw) = victim_and_attacker().await;
    let (mut conn, mut seen) = greeted(&raw, &net, &mut events).await;
    for length in [1024 * 1024 + 1, u32::MAX] {
        // Only the length. The reader may not wait for the rest.
        conn.send.write_all(&length.to_be_bytes()).await.unwrap();
        assert_eq!(within(5, "refusal", seen.receive()).await.unwrap_err(), Reason::Broken);
        assert_eq!(disconnected(&mut events).await, (seen.id(), Reason::Broken));
        assert_eq!(conn.close_code().await, u64::from(PROTOCOL_ERROR));
        (conn, seen) = greeted(&raw, &net, &mut events).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_kinds_and_added_fields_are_skipped() {
    let (net, mut events, raw) = victim_and_attacker().await;
    let (mut conn, mut seen) = greeted(&raw, &net, &mut events).await;
    conn.write(&postcard::to_allocvec(&(9999u16, "from the future")).unwrap()).await;
    conn.write(&postcard::to_allocvec(&(15u16, true, "one more field")).unwrap()).await;
    let message = within(5, "message", seen.receive()).await.unwrap();
    assert!(matches!(message, Message::Claimed { accepted: true }), "{message:?}");
    // A known kind with fields that do not decode is an error.
    conn.write(&postcard::to_allocvec(&(15u16, 7u8)).unwrap()).await;
    assert_eq!(within(5, "refusal", seen.receive()).await.unwrap_err(), Reason::Broken);
}

/// Dropping the future of `receive` in the middle of a frame loses nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_receive_continues() {
    let (net, mut events, raw) = victim_and_attacker().await;
    let (mut conn, mut seen) = greeted(&raw, &net, &mut events).await;
    let frame = postcard::to_allocvec(&(15u16, true)).unwrap();
    let bytes = [&u32::try_from(frame.len()).unwrap().to_be_bytes()[..], &frame].concat();
    for byte in bytes {
        let wait = tokio::time::timeout(Duration::from_millis(30), seen.receive()).await;
        assert!(wait.is_err());
        conn.send.write_all(&[byte]).await.unwrap();
    }
    let message = within(5, "message", seen.receive()).await.unwrap();
    assert!(matches!(message, Message::Claimed { accepted: true }));
}
