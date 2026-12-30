//! The trial's request format: one JSON line, then optional raw bytes, on a bidi stream.

use anyhow::{Context, Result};
use iroh::endpoint::{Connection, RecvStream, SendStream};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{Hub, Kind, PathKind, allow, path_kind};

pub const APP_ALPN: &[u8] = b"trial/app/0";
/// Connections that exist only to open the data channel path. See [`crate::DirectFirst`].
pub const PROBE_ALPN: &[u8] = b"trial/probe/0";

const MAX_LINE: usize = 64 * 1024;
const CHUNK: usize = 64 * 1024;

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    Offer {
        sdp: String,
    },
    Message {
        text: String,
    },
    /// Asks the other side to send `size` bytes.
    Get {
        kind: Kind,
        size: u64,
    },
    /// Announces `size` bytes from this side.
    Put {
        kind: Kind,
        size: u64,
    },
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Reply {
    /// Why the peer said no.
    pub refused: Option<String>,
    pub text: String,
    /// The path as the peer sees it.
    pub path: PathKind,
}

pub async fn write_line<T: Serialize>(send: &mut SendStream, value: &T) -> Result<()> {
    let mut line = serde_json::to_vec(value)?;
    line.push(b'\n');
    send.write_all(&line).await?;
    Ok(())
}

/// Reads byte by byte so that it takes nothing of the data after the line.
pub async fn read_line<T: DeserializeOwned>(recv: &mut RecvStream) -> Result<T> {
    let mut line = Vec::new();
    let mut byte = [0];
    loop {
        recv.read_exact(&mut byte).await?;
        if byte[0] == b'\n' {
            return serde_json::from_slice(&line).context("bad line");
        }
        line.push(byte[0]);
        anyhow::ensure!(line.len() <= MAX_LINE, "line too long");
    }
}

/// Sends `size` bytes and checks the path before each chunk, so a direct path that
/// turns into a relay stops the transfer.
pub async fn send_bulk(
    send: &mut SendStream,
    conn: &Connection,
    hub: &Hub,
    kind: Kind,
    size: u64,
    own_relays: &[String],
) -> Result<()> {
    let chunk = vec![7u8; CHUNK];
    let mut left = size;
    while left > 0 {
        if let Err(reason) = allow(kind, size, &path_kind(conn, hub), own_relays) {
            // A reset also drops data that is queued but not yet sent.
            let _ = send.reset(1u32.into());
            anyhow::bail!("stopped with {left} bytes left: {reason}");
        }
        let len = left.min(CHUNK as u64);
        send.write_all(&chunk[..len as usize]).await?;
        left -= len;
    }
    send.finish()?;
    Ok(())
}

pub async fn receive_bulk(recv: &mut RecvStream) -> Result<u64> {
    let mut total = 0;
    while let Some(chunk) = recv.read_chunk(CHUNK).await? {
        total += chunk.len() as u64;
    }
    Ok(total)
}
