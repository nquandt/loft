//! A TURN server for `test/run.mjs`, on this computer's own network address. The password is
//! new for each run, because the network can reach it while the test runs.

use std::{net::SocketAddr, sync::Arc, time::Duration};

use anyhow::{Context, Result};
use tokio::net::UdpSocket;
use turn::{
    Error,
    auth::{AuthHandler, generate_auth_key},
    relay::relay_static::RelayAddressGeneratorStatic,
    server::{
        Server,
        config::{ConnConfig, ServerConfig},
    },
};
use webrtc_util::vnet::net::Net;

struct OneUser(Vec<u8>);

impl AuthHandler for OneUser {
    fn auth_handle(&self, name: &str, _: &str, _: SocketAddr) -> Result<Vec<u8>, Error> {
        if name == "trial" { Ok(self.0.clone()) } else { Err(Error::ErrFakeErr) }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let networks = if_addrs::get_if_addrs()?;
    let own = networks.iter().find(|n| n.ip().is_ipv4() && !n.is_loopback() && !n.is_link_local());
    let ip = own.context("no network")?.ip();
    let password: String = std::iter::repeat_with(fastrand::alphanumeric).take(24).collect();
    let conn = Arc::new(UdpSocket::bind((ip, 0)).await?);
    let address = conn.local_addr()?;
    let _server = Server::new(ServerConfig {
        conn_configs: vec![ConnConfig {
            conn,
            relay_addr_generator: Box::new(RelayAddressGeneratorStatic {
                relay_address: ip,
                address: ip.to_string(),
                net: Arc::new(Net::new(None)),
            }),
        }],
        realm: "trial".into(),
        auth_handler: Arc::new(OneUser(generate_auth_key("trial", "trial", &password))),
        channel_bind_timeout: Duration::ZERO,
        alloc_close_notify: None,
    })
    .await?;
    println!("turn:{address} {password}");
    std::future::pending().await
}
