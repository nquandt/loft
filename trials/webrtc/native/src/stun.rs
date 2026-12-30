//! The two STUN messages that WebRTC address discovery needs (RFC 8489).

use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use tokio::net::UdpSocket;

const COOKIE: [u8; 4] = [0x21, 0x12, 0xa4, 0x42];
const XOR_MAPPED_ADDRESS: u16 = 0x0020;

/// Asks `server` which public address `socket` has. IPv4 only.
pub async fn public_addr(socket: &UdpSocket, server: SocketAddr) -> Result<SocketAddr> {
    let mut request = [0u8; 20];
    request[1] = 0x01;
    request[4..8].copy_from_slice(&COOKIE);
    request[8..20].copy_from_slice(&iroh::SecretKey::generate().to_bytes()[..12]);
    let mut buf = [0u8; 512];
    for _ in 0..3 {
        socket.send_to(&request, server).await?;
        let reply = tokio::time::timeout(Duration::from_millis(700), socket.recv_from(&mut buf));
        let Ok(Ok((len, from))) = reply.await else {
            continue;
        };
        let reply = &buf[..len];
        if from == server && len >= 20 && reply[..2] == [1, 1] && reply[4..20] == request[4..20] {
            return mapped_addr(&reply[20..]).context("no IPv4 address in STUN reply");
        }
    }
    bail!("no STUN reply from {server}")
}

fn mapped_addr(mut attrs: &[u8]) -> Option<SocketAddr> {
    loop {
        let kind = u16::from_be_bytes(attrs.get(..2)?.try_into().ok()?);
        let len = usize::from(u16::from_be_bytes(attrs.get(2..4)?.try_into().ok()?));
        let value = attrs.get(4..4 + len)?;
        if kind == XOR_MAPPED_ADDRESS && len == 8 && value[1] == 1 {
            let port = u16::from_be_bytes([value[2] ^ COOKIE[0], value[3] ^ COOKIE[1]]);
            let ip: [u8; 4] = std::array::from_fn(|i| value[4 + i] ^ COOKIE[i]);
            return Some(SocketAddr::new(ip.into(), port));
        }
        attrs = attrs.get(4 + len.next_multiple_of(4)..)?;
    }
}

/// A STUN server for local tests, so that no test needs a third party.
pub async fn serve(bind: SocketAddr) -> Result<()> {
    let socket = UdpSocket::bind(bind).await?;
    println!("STUN on {}", socket.local_addr()?);
    let mut buf = [0u8; 512];
    loop {
        let (len, from) = socket.recv_from(&mut buf).await?;
        let IpAddr::V4(ip) = from.ip() else { continue };
        if len < 20 || buf[..2] != [0, 1] || buf[4..8] != COOKIE {
            continue;
        }
        let mut reply = Vec::with_capacity(32);
        reply.extend([1, 1, 0, 12]);
        reply.extend(&buf[4..20]);
        reply.extend(XOR_MAPPED_ADDRESS.to_be_bytes());
        reply.extend([0, 8, 0, 1]);
        reply.extend(from.port().to_be_bytes().iter().zip(COOKIE).map(|(a, b)| a ^ b));
        reply.extend(ip.octets().iter().zip(COOKIE).map(|(a, b)| a ^ b));
        println!("STUN request from {from}");
        socket.send_to(&reply, from).await?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn client_reads_the_address_that_the_server_saw() {
        let probe = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let server = probe.local_addr().unwrap();
        drop(probe);
        tokio::spawn(serve(server));
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let seen = public_addr(&socket, server).await.unwrap();
        assert_eq!(seen, socket.local_addr().unwrap());
    }
}
