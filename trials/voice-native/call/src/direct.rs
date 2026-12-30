//! Desktop to desktop: Opus packets as datagrams on an iroh connection.
//!
//! iroh finds the path, falls back to its relay, moves back, and encrypts. So this needs no
//! offer, no STUN server and no TURN server.

use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use bytes::Bytes;
use iroh::endpoint::Connection;
use serde::{Deserialize, Serialize};
use tokio::time::{sleep, sleep_until};
use voice_engine::{Audio, Outgoing, Packet};

use crate::{
    Call, Line, State,
    impair::{Delay, Impairment},
};

/// First byte of the datagram. 0 is taken: the message channel wakes a connection with it.
const VOICE: u8 = 1;
/// The other side sends 50 packets each second, also while it is muted.
const SILENT: Duration = Duration::from_secs(10);

#[derive(Serialize, Deserialize)]
struct Voice {
    /// Packets of an older call on the same connection are not played.
    call: u32,
    sequence: u64,
    timestamp: u64,
    opus: Vec<u8>,
}

/// Starts when both have agreed on `call` over the message channel. The product must have one
/// reader of datagrams for each connection. Here it is the call.
pub fn start(
    connection: Connection,
    call: u32,
    sound: (Audio, Outgoing),
    impairment: Impairment,
) -> Call {
    Call::start(sound, move |line| run(connection, call, line, impairment))
}

async fn run(connection: Connection, call: u32, line: Line, impairment: Impairment) -> Result<()> {
    let Line { audio, mut outgoing, state, mut end } = line;
    let mut delay = Delay::new(impairment);
    let mut heard = Instant::now();
    loop {
        while let Some(datagram) = delay.pop() {
            // It fails if the datagram is too large for the path. A connection that is gone
            // shows itself in `read_datagram`.
            if let Err(err) = connection.send_datagram(datagram) {
                tracing::debug!("voice packet not sent: {err}");
            }
        }
        let due = delay.next_at().unwrap_or(heard + SILENT);
        tokio::select! {
            () = Line::ended(&mut end) => return Ok(()),
            packet = outgoing.next() => {
                let Packet { sequence, timestamp, opus } = packet.context("no sound")?;
                let voice = Voice { call, sequence, timestamp, opus };
                delay.push(Bytes::from(postcard::to_extend(&voice, vec![VOICE])?));
            }
            datagram = connection.read_datagram() => {
                let datagram = datagram?;
                let Some((&VOICE, voice)) = datagram.split_first() else { continue };
                let Ok(voice) = postcard::from_bytes::<Voice>(voice) else { continue };
                if voice.call != call {
                    continue;
                }
                heard = Instant::now();
                state.send_if_modified(|state| {
                    std::mem::replace(state, State::Connected) != State::Connected
                });
                audio.receive(Packet {
                    sequence: voice.sequence,
                    timestamp: voice.timestamp,
                    opus: voice.opus,
                });
            }
            () = sleep_until(due.into()) => {}
            () = sleep(SILENT.saturating_sub(heard.elapsed())) => return Ok(()),
        }
    }
}
