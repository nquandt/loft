//! The desktop side of the trial: `serve`, a second native `peer`, and a local `stun`.

mod stun;
mod webrtc;

use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, atomic::Ordering::Relaxed},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use axum::{
    Json, Router as Http,
    extract::State,
    http::header,
    routing::{get, post},
};
use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayMode, RelayUrl, SecretKey,
    endpoint::{
        Connection, Incoming, IncomingAddr, QuicTransportConfig, RecvStream, SendStream, presets,
    },
    protocol::{AcceptError, IncomingFilterOutcome, ProtocolHandler, Router},
};
use serde_json::json;
use webrtc::Control;
use webrtc_transport::{
    DirectFirst, Hub, Kind, allow, path_kind,
    wire::{self, APP_ALPN, PROBE_ALPN, Reply, Request},
};

const USAGE: &str = "\
native serve [--relay URL]... [--own-relay URL]... [--http ADDR] [--www DIR] [--stun ADDR] [--page-stun URL]
native peer ID [--relay URL]... [--seconds N]
native stun ADDR
Without --relay, the public iroh relays are used.";

#[derive(Default)]
struct Args {
    relays: Vec<RelayUrl>,
    own_relays: Vec<String>,
    http: Option<SocketAddr>,
    www: Option<PathBuf>,
    stun: Option<String>,
    page_stun: Option<String>,
    seconds: Option<u64>,
}

impl Args {
    fn parse(mut raw: impl Iterator<Item = String>) -> Result<Self> {
        let mut args = Self::default();
        while let Some(flag) = raw.next() {
            let value = raw.next().with_context(|| format!("{flag} needs a value"))?;
            match flag.as_str() {
                "--relay" => args.relays.push(value.parse()?),
                "--own-relay" => {
                    let url: RelayUrl = value.parse()?;
                    args.own_relays.push(url.to_string());
                    args.relays.push(url);
                }
                "--http" => args.http = Some(value.parse()?),
                "--www" => args.www = Some(value.into()),
                "--stun" => args.stun = Some(value),
                "--page-stun" => args.page_stun = Some(value),
                "--seconds" => args.seconds = Some(value.parse()?),
                _ => bail!("unknown option {flag}\n{USAGE}"),
            }
        }
        Ok(args)
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .init();
    let mut raw = std::env::args().skip(1);
    match raw.next().as_deref() {
        Some("serve") => serve(Args::parse(raw)?).await,
        Some("peer") => {
            let id = raw.next().context(USAGE)?.parse()?;
            peer(id, Args::parse(raw)?).await
        }
        Some("stun") => stun::serve(raw.next().context(USAGE)?.parse()?).await,
        _ => bail!(USAGE),
    }
}

async fn bind(relays: &[RelayUrl]) -> Result<(Endpoint, Hub)> {
    let key = SecretKey::generate();
    let hub = Hub::new(key.public());
    // No address lookup: the trial must not publish this machine's addresses.
    let mode = match relays {
        [] => RelayMode::Default,
        urls => RelayMode::custom(urls.iter().cloned()),
    };
    let quic = QuicTransportConfig::builder()
        .default_path_keep_alive_interval(Duration::from_secs(2))
        .default_path_max_idle_timeout(Duration::from_secs(7))
        .build();
    let endpoint = Endpoint::builder(presets::Minimal)
        .secret_key(key)
        .relay_mode(mode)
        .transport_config(quic)
        .add_custom_transport(Arc::new(hub.clone()))
        .path_selector(Arc::new(DirectFirst))
        .bind()
        .await?;
    Ok((endpoint, hub))
}

#[derive(Debug, Clone)]
struct App {
    endpoint: Endpoint,
    hub: Hub,
    own_relays: Arc<[String]>,
    stun: Option<SocketAddr>,
    page_stun: Option<String>,
    control: Arc<Control>,
}

impl ProtocolHandler for App {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        println!("app: connection from {}", conn.remote_id().fmt_short());
        let watched = conn.clone();
        let hub = self.hub.clone();
        tokio::spawn(async move { print_path_changes(&watched, &hub).await });
        loop {
            let (send, recv) = conn.accept_bi().await?;
            let app = self.clone();
            let conn = conn.clone();
            tokio::spawn(async move {
                if let Err(err) = app.handle(&conn, send, recv).await {
                    println!("app: request failed: {err:#}");
                }
            });
        }
    }
}

async fn print_path_changes(conn: &Connection, hub: &Hub) {
    let mut last = None;
    while conn.close_reason().is_none() {
        let now = path_kind(conn, hub);
        if last.as_ref() != Some(&now) {
            println!("app: path to {} is {now:?}", conn.remote_id().fmt_short());
            last = Some(now);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    println!("app: {} left", conn.remote_id().fmt_short());
}

impl App {
    async fn handle(
        &self,
        conn: &Connection,
        mut send: SendStream,
        mut recv: RecvStream,
    ) -> Result<()> {
        let request: Request = wire::read_line(&mut recv).await?;
        let path = path_kind(conn, &self.hub);
        let mut reply = Reply { refused: None, text: String::new(), path };
        match request {
            Request::Offer { sdp } => {
                // The iroh connection authenticates the peer, so the fingerprint in the
                // SDP is authentic too.
                let peer = conn.remote_id();
                reply.text =
                    webrtc::answer(&sdp, &self.hub, peer, self.stun, self.control.clone()).await?;
                wire::write_line(&mut send, &reply).await?;
            }
            Request::Message { text } => {
                reply.text = text;
                wire::write_line(&mut send, &reply).await?;
            }
            Request::Get { kind, size } => {
                reply.refused = allow(kind, size, &reply.path, &self.own_relays).err();
                wire::write_line(&mut send, &reply).await?;
                if reply.refused.is_none() {
                    wire::send_bulk(&mut send, conn, &self.hub, kind, size, &self.own_relays)
                        .await?;
                }
            }
            Request::Put { kind, size } => {
                reply.refused = allow(kind, size, &reply.path, &self.own_relays).err();
                wire::write_line(&mut send, &reply).await?;
                if reply.refused.is_none() {
                    reply.text = wire::receive_bulk(&mut recv).await?.to_string();
                    wire::write_line(&mut send, &reply).await?;
                }
            }
        }
        let _ = send.finish();
        Ok(())
    }
}

/// Keeps probe connections open until the dialer closes them.
#[derive(Debug, Clone)]
struct Probe;

impl ProtocolHandler for Probe {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        conn.closed().await;
        Ok(())
    }
}

async fn serve(args: Args) -> Result<()> {
    let (endpoint, hub) = bind(&args.relays).await?;
    tokio::time::timeout(Duration::from_secs(15), endpoint.online())
        .await
        .context("no relay connection")?;
    let stun = match &args.stun {
        Some(host) => tokio::net::lookup_host(host).await?.find(SocketAddr::is_ipv4),
        None => None,
    };
    let app = App {
        endpoint: endpoint.clone(),
        hub,
        own_relays: args.own_relays.into(),
        stun,
        page_stun: args.page_stun,
        control: Arc::default(),
    };
    println!("id {}", endpoint.id());
    println!("relays {:?}", endpoint.addr().relay_urls().collect::<Vec<_>>());
    let channels = app.hub.clone();
    // A dial goes out over the relay and the channel at once. While the channel is up,
    // ignore the relay copy, or a fast relay wins and the probe opens nothing.
    let filter = move |incoming: &Incoming| match incoming.remote_addr() {
        IncomingAddr::Relay { endpoint_id, .. } if channels.is_up(endpoint_id) => {
            IncomingFilterOutcome::Ignore
        }
        _ => IncomingFilterOutcome::Accept,
    };
    let router = Router::builder(endpoint)
        .incoming_filter(Arc::new(filter))
        .accept(APP_ALPN, app.clone())
        .accept(PROBE_ALPN, Probe)
        .spawn();

    let http = args.http.unwrap_or(([127, 0, 0, 1], 8787).into());
    let www = args.www.unwrap_or("web/www".into());
    let file = |name: &'static str, mime: &'static str| {
        let path = www.join(name);
        get(move || async move {
            let headers = [(header::CONTENT_TYPE, mime), (header::CACHE_CONTROL, "no-store")];
            (headers, std::fs::read(&path).unwrap_or_default())
        })
    };
    let site = Http::new()
        .route("/", file("index.html", "text/html; charset=utf-8"))
        .route("/app.js", file("app.js", "text/javascript"))
        .route("/worker.js", file("worker.js", "text/javascript"))
        .route("/pkg/web.js", file("pkg/web.js", "text/javascript"))
        .route("/pkg/web_bg.wasm", file("pkg/web_bg.wasm", "application/wasm"))
        .route("/info", get(info))
        .route("/log", post(|line: String| async move { println!("page: {line}") }))
        .route("/block", get(|State(app): State<App>| async move { block(&app, true) }))
        .route("/unblock", get(|State(app): State<App>| async move { block(&app, false) }))
        .with_state(app);
    let listener = tokio::net::TcpListener::bind(http).await?;
    println!("page http://{}", listener.local_addr()?);
    axum::serve(listener, site)
        .with_graceful_shutdown(async { drop(tokio::signal::ctrl_c().await) })
        .await?;
    router.shutdown().await?;
    Ok(())
}

fn block(app: &App, blocked: bool) -> String {
    app.control.blocked.store(blocked, Relaxed);
    println!("webrtc: UDP {}", if blocked { "blocked" } else { "open" });
    format!("blocked={blocked}")
}

async fn info(State(app): State<App>) -> Json<serde_json::Value> {
    let addr = app.endpoint.addr();
    let socket = &app.endpoint.metrics().socket;
    let counters = app.hub.counters();
    Json(json!({
        "id": addr.id.to_string(),
        "relays": addr.relay_urls().map(ToString::to_string).collect::<Vec<_>>(),
        "own_relays": app.own_relays.as_ref(),
        "page_stun": app.page_stun,
        "ice_pair": *app.control.pair.lock().expect("poisoned"),
        "relay_sent": socket.send_relay.get(),
        "relay_received": socket.recv_data_relay.get(),
        "webrtc_sent": counters.sent_bytes.load(Relaxed),
        "webrtc_received": counters.received_bytes.load(Relaxed),
        "webrtc_dropped_packets": counters.dropped_packets.load(Relaxed),
        "ip_sent": socket.send_ipv4.get() + socket.send_ipv6.get(),
    }))
}

/// A second desktop: dials `id`, then measures messages and one transfer.
async fn peer(id: EndpointId, args: Args) -> Result<()> {
    let (endpoint, hub) = bind(&args.relays).await?;
    let mut addr = EndpointAddr::new(id);
    for relay in &args.relays {
        addr = addr.with_relay_url(relay.clone());
    }
    let conn = endpoint.connect(addr, APP_ALPN).await?;
    let end = Instant::now() + Duration::from_secs(args.seconds.unwrap_or(5));
    let mut transferred = false;
    while Instant::now() < end {
        let started = Instant::now();
        let (mut send, mut recv) = conn.open_bi().await?;
        wire::write_line(&mut send, &Request::Message { text: "hi".into() }).await?;
        let reply: Reply = wire::read_line(&mut recv).await?;
        let path = path_kind(&conn, &hub);
        println!("peer: {:?} in {:?}, peer sees {:?}", path, started.elapsed(), reply.path);
        if path.is_direct() && !transferred {
            transferred = true;
            let size = 50_000_000;
            let started = Instant::now();
            let (mut send, mut recv) = conn.open_bi().await?;
            wire::write_line(&mut send, &Request::Get { kind: Kind::File, size }).await?;
            let reply: Reply = wire::read_line(&mut recv).await?;
            let got = wire::receive_bulk(&mut recv).await?;
            println!(
                "peer: got {got} bytes in {:?}, refused {:?}",
                started.elapsed(),
                reply.refused
            );
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    conn.close(0u32.into(), b"done");
    endpoint.close().await;
    Ok(())
}
