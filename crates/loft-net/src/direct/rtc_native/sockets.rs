//! One UDP socket for each address of this computer, and the question to a STUN server.

use std::{
    future::poll_fn,
    io::{self, ErrorKind},
    net::SocketAddr,
    task::Poll,
    time::{Duration, Instant},
};

use netwatch::ip::LocalAddresses;
use tokio::{io::ReadBuf, net::UdpSocket, time::timeout};

use super::stun;

/// A computer with more of them has virtual ones.
const MAX_SOCKETS: usize = 10;
const LOOKUP: Duration = Duration::from_secs(5);
/// Before each question to the STUN server is repeated.
const REPEAT: [Duration; 4] = [
    Duration::from_millis(300),
    Duration::from_millis(600),
    Duration::from_millis(1200),
    Duration::from_millis(2400),
];

pub struct Datagram<'a> {
    pub from: SocketAddr,
    pub to: SocketAddr,
    pub bytes: &'a [u8],
}

pub struct Sockets(Vec<Socket>);

struct Socket {
    udp: UdpSocket,
    address: SocketAddr,
    question: Option<Question>,
}

struct Question {
    server: SocketAddr,
    message: [u8; 20],
    asked: usize,
    due: Instant,
}

/// No addresses if the name cannot be resolved. Then only the own network is left.
pub async fn lookup(server: &str) -> Vec<SocketAddr> {
    let found = timeout(LOOKUP, tokio::net::lookup_host(server)).await;
    found.ok().and_then(Result::ok).map(Iterator::collect).unwrap_or_default()
}

impl Sockets {
    /// Without the loopback addresses and those that are only good on one cable. A new attempt
    /// looks again, so a changed network needs nothing else.
    pub async fn open() -> io::Result<Self> {
        let mut addresses = tokio::task::spawn_blocking(LocalAddresses::new).await?.regular;
        addresses.sort_by_key(|ip| (ip.is_ipv6(), *ip));
        addresses.dedup();
        let mut sockets = Vec::new();
        for ip in addresses {
            // Fails for an address that is just coming or going.
            if let Ok(udp) = UdpSocket::bind((ip, 0)).await
                && let Ok(address) = udp.local_addr()
            {
                sockets.push(Socket { udp, address, question: None });
            }
            if sockets.len() == MAX_SOCKETS {
                break;
            }
        }
        if sockets.is_empty() { Err(ErrorKind::AddrNotAvailable.into()) } else { Ok(Self(sockets)) }
    }

    pub fn addresses(&self) -> impl Iterator<Item = SocketAddr> {
        self.0.iter().map(|socket| socket.address)
    }

    /// What cannot be sent is lost, as on the way.
    pub async fn send(&self, from: SocketAddr, to: SocketAddr, bytes: &[u8]) {
        if let Some(socket) = self.0.iter().find(|socket| socket.address == from) {
            let _ = socket.udp.send_to(bytes, to).await;
        }
    }

    /// Fails when no socket is left. Dropping the future loses nothing.
    pub async fn receive<'a>(&mut self, buffer: &'a mut [u8]) -> io::Result<Datagram<'a>> {
        let (from, to, len) = poll_fn(|cx| {
            let mut at = 0;
            while let Some(socket) = self.0.get(at) {
                let mut read = ReadBuf::new(buffer);
                match socket.udp.poll_recv_from(cx, &mut read) {
                    Poll::Ready(Ok(from)) => {
                        return Poll::Ready(Ok((from, socket.address, read.filled().len())));
                    }
                    // Windows says that an earlier packet did not arrive.
                    Poll::Ready(Err(error)) if error.kind() == ErrorKind::ConnectionReset => {}
                    Poll::Ready(Err(_)) => {
                        self.0.remove(at);
                    }
                    Poll::Pending => at += 1,
                }
            }
            if self.0.is_empty() {
                return Poll::Ready(Err(io::Error::from(ErrorKind::NotConnected)));
            }
            Poll::Pending
        })
        .await?;
        Ok(Datagram { from, to, bytes: &buffer[..len] })
    }

    pub fn use_stun(&mut self, servers: &[SocketAddr]) {
        for socket in &mut self.0 {
            let same = |server: &&SocketAddr| server.is_ipv4() == socket.address.is_ipv4();
            socket.question = servers.iter().find(same).map(|server| Question {
                server: *server,
                message: stun::question(),
                asked: 0,
                due: Instant::now(),
            });
        }
    }

    /// Sends the questions that are due. Returns when it wants to be called again.
    pub async fn ask_stun(&mut self, now: Instant) -> Option<Instant> {
        for socket in &mut self.0 {
            let Some(question) = socket.question.as_mut().filter(|q| q.due <= now) else {
                continue;
            };
            let Some(wait) = REPEAT.get(question.asked) else {
                socket.question = None;
                continue;
            };
            question.asked += 1;
            question.due = now + *wait;
            let _ = socket.udp.send_to(&question.message, question.server).await;
        }
        self.0.iter().filter_map(|socket| Some(socket.question.as_ref()?.due)).min()
    }

    /// The public address behind `to`, if this is the answer that `to` waits for.
    pub fn stun_answer(
        &mut self,
        from: SocketAddr,
        to: SocketAddr,
        bytes: &[u8],
    ) -> Option<SocketAddr> {
        let socket = self.0.iter_mut().find(|socket| socket.address == to)?;
        let question = socket.question.as_ref().filter(|question| question.server == from)?;
        let public = stun::read_answer(&question.message, bytes)?;
        socket.question = None;
        Some(public)
    }
}
