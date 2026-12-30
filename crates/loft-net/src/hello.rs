use iroh::endpoint::{Connection, SendStream, Side};
use loft_data::{DeviceId, Purpose, SecretKey, Sig, verify};
use n0_future::time::Duration;
use serde::{Deserialize, Serialize};

use crate::{
    ConnectionKey,
    wire::{self, Reader, WireError},
};

/// Also the protocol version that a Hello signs.
pub const ALPN: &[u8] = b"loft/1";

/// A device, and the key of the endpoint where it is reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Peer {
    pub device: DeviceId,
    pub connection_key: ConnectionKey,
}

/// A random number for each start of an endpoint. It tells a restart from a second connection.
pub type Instance = [u8; 16];

/// Without the connection key: the receiver takes that from the authenticated connection.
#[derive(Serialize, Deserialize)]
struct Hello {
    device: DeviceId,
    instance: Instance,
    sig: Sig,
}

/// What a device signs. All parts have a fixed length. `None` if TLS gives no session secret.
fn signed_bytes(
    conn: &Connection,
    me: ConnectionKey,
    signer: Side,
    instance: &Instance,
) -> Option<Vec<u8>> {
    let remote = remote_key(conn);
    let (dialer, accepter) = if conn.side() == Side::Client { (me, remote) } else { (remote, me) };
    let role: &[u8] = if signer == Side::Client { b"d" } else { b"a" };
    // A secret of this one TLS session, the same at both ends. With it, a Hello is worth nothing
    // on any other connection, even one between the same two endpoints.
    let mut session = [0; 32];
    conn.export_keying_material(&mut session, b"loft/1 hello", &[]).ok()?;
    Some([ALPN, &dialer.0, &accepter.0, role, &session, instance].concat())
}

pub fn remote_key(conn: &Connection) -> ConnectionKey {
    ConnectionKey(*conn.remote_id().as_bytes())
}

/// Both Hellos. The accepter answers only after a valid one, so a stranger who proves no device
/// does not learn which device is here.
pub async fn exchange(
    conn: &Connection,
    (me, key, my_instance): (ConnectionKey, &SecretKey, Instance),
    send: &mut SendStream,
    recv: &mut Reader,
    stall: Duration,
) -> Result<(Peer, Instance), WireError> {
    let side = conn.side();
    let signed = signed_bytes(conn, me, side, &my_instance).ok_or(WireError::Broken)?;
    let sig = key.sign(Purpose::Hello, &signed);
    let mine = wire::greeting_bytes(&Hello { device: key.device(), instance: my_instance, sig });
    if side == Side::Client {
        wire::write(send, &mine, stall).await?;
    }
    let theirs: Hello = recv.greeting().await?;
    let signed = signed_bytes(conn, me, !side, &theirs.instance).ok_or(WireError::Broken)?;
    if !verify(&theirs.device.0, Purpose::Hello, &signed, &theirs.sig) {
        return Err(WireError::Broken);
    }
    if side == Side::Server {
        wire::write(send, &mine, stall).await?;
    }
    Ok((Peer { device: theirs.device, connection_key: remote_key(conn) }, theirs.instance))
}
