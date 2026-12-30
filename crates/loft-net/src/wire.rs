//! Frames: a u32 length, big-endian, then that many bytes.

use iroh::endpoint::{RecvStream, SendStream};
use n0_future::time::{Duration, timeout};
use serde::{Serialize, de::DeserializeOwned};

pub const MAX_FRAME: usize = 1024 * 1024;
/// For the frames before the peer is known.
const MAX_GREETING: usize = 1024;

const PIECE: usize = 16 * 1024;

#[derive(Debug)]
pub enum WireError {
    /// The peer ended the stream, or the connection is gone.
    Ended,
    /// The peer broke a rule of the protocol.
    Broken,
    /// The peer took no bytes for too long.
    Stalled,
}

/// Keeps a partly read frame, so that dropping the future of `frame` loses nothing.
pub struct Reader {
    stream: RecvStream,
    header: [u8; 4],
    header_len: usize,
    body: Option<(usize, Vec<u8>)>,
}

impl Reader {
    pub fn new(stream: RecvStream) -> Self {
        Self { stream, header: [0; 4], header_len: 0, body: None }
    }

    pub async fn frame(&mut self, max: usize) -> Result<Vec<u8>, WireError> {
        loop {
            if let Some((len, bytes)) = &mut self.body {
                if bytes.len() < *len {
                    let read = self.stream.read_chunk(*len - bytes.len()).await;
                    let chunk = read.ok().flatten().ok_or(WireError::Ended)?;
                    bytes.extend_from_slice(&chunk);
                    continue;
                }
                let bytes = std::mem::take(bytes);
                (self.body, self.header_len) = (None, 0);
                return Ok(bytes);
            }
            if self.header_len < 4 {
                let read = self.stream.read(&mut self.header[self.header_len..]).await;
                self.header_len += read.ok().flatten().ok_or(WireError::Ended)?;
                continue;
            }
            let len = u32::from_be_bytes(self.header) as usize;
            if len > max {
                return Err(WireError::Broken);
            }
            // Memory follows the bytes that arrive, not the length that the peer claims.
            self.body = Some((len, Vec::with_capacity(len.min(PIECE))));
        }
    }

    pub async fn greeting<T: DeserializeOwned>(&mut self) -> Result<T, WireError> {
        let bytes = self.frame(MAX_GREETING).await?;
        postcard::from_bytes(&bytes).map_err(|_| WireError::Broken)
    }
}

/// `stall` is the longest time without any progress.
pub async fn write(
    stream: &mut SendStream,
    frame: &[u8],
    stall: Duration,
) -> Result<(), WireError> {
    let len = u32::try_from(frame.len()).map_err(|_| WireError::Broken)?.to_be_bytes();
    for mut part in [&len[..], frame] {
        while !part.is_empty() {
            let piece = &part[..part.len().min(PIECE)];
            let written = timeout(stall, stream.write(piece)).await;
            let written = written.map_err(|_| WireError::Stalled)?.map_err(|_| WireError::Ended)?;
            part = &part[written..];
        }
    }
    Ok(())
}

pub fn greeting_bytes(greeting: &impl Serialize) -> Vec<u8> {
    postcard::to_allocvec(greeting).unwrap_or_default()
}
