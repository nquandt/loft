use std::{io::Write as _, process::Stdio};

use loft_net::*;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
};

use crate::kit::*;

/// A peer in its own process.
pub struct Process(Child);

impl Process {
    pub async fn start(n: u8, target: &Address) -> Self {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "process::peer_process", "--ignored", "--nocapture"])
            .env("LOFT_NET_PEER", serde_json::to_string(&(n, target)).unwrap())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        within(20, "the peer process", async {
            while !lines.next_line().await.unwrap().unwrap().contains("peer connected") {}
        })
        .await;
        Self(child)
    }

    pub async fn signal(&mut self, signal: &str) {
        if signal == "KILL" {
            return self.0.kill().await.unwrap();
        }
        let pid = self.0.id().unwrap().to_string();
        let status = Command::new("kill").args([&format!("-{signal}"), &pid]).status().await;
        assert!(status.unwrap().success());
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "the other tests start it as a process"]
async fn peer_process() {
    let Ok(config) = std::env::var("LOFT_NET_PEER") else { return };
    let (n, target): (u8, Address) = serde_json::from_str(&config).unwrap();
    let (net, mut events) = local(n).await;
    net.keep_connected([target]);
    let mut open = Vec::new();
    while let Some(event) = events.next().await {
        if let Event::Connected(conn) = event {
            open.push(conn);
            // Nobody reads this after the first time. `println!` would end the process then.
            let _ = writeln!(std::io::stdout(), "\npeer connected");
        }
    }
}
