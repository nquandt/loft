//! The page of the browser test in `tests/it/browser.rs`.

#![cfg(target_arch = "wasm32")]

use loft_data::SecretKey;
use loft_net::*;
use wasm_bindgen::prelude::*;

/// Sends messages to a native peer that returns them, on two connections, one after the other.
#[wasm_bindgen]
pub async fn run(relay: String, key: String) -> Result<String, String> {
    let mut server = [0; 32];
    for (byte, hex) in server.iter_mut().zip(key.as_bytes().chunks(2)) {
        let hex = std::str::from_utf8(hex).map_err(|e| e.to_string())?;
        *byte = u8::from_str_radix(hex, 16).map_err(|e| e.to_string())?;
    }
    let config = Config {
        connection_key: ConnectionSecret::from_seed([2; 32]),
        device_key: SecretKey::from_seed([102; 32]),
        relays: Relays::Custom(vec![relay]),
        limits: Limits::default(),
    };
    let (net, mut events) = Net::start(config).await.map_err(|e| e.to_string())?;
    net.keep_connected([Address::from(ConnectionKey(server))]);
    for _ in 0..2 {
        let mut conn = loop {
            match events.next().await {
                Some(Event::Connected(conn)) => break conn,
                Some(Event::Disconnected { .. }) => {}
                None => return Err("no more events".into()),
            }
        };
        if conn.peer().connection_key != ConnectionKey(server) {
            return Err("wrong peer".into());
        }
        for size in [0, 1000, 1_000_000] {
            let blob = vec![size as u8; size];
            let message =
                Message::MailboxAppend { address: MailboxAddress([1; 32]), blob: blob.clone() };
            conn.send(&message).await.map_err(|e| e.to_string())?;
            match conn.receive().await {
                Ok(Message::MailboxAppend { blob: same, .. }) if same == blob => {}
                other => return Err(format!("{:?}", other.map(|_| "another message"))),
            }
        }
        net.wake();
        conn.send(&Message::Claimed { accepted: true }).await.map_err(|e| e.to_string())?;
        // The peer closes after it has this.
        while conn.receive().await.is_ok() {}
    }
    net.close().await;
    Ok("ok".into())
}
