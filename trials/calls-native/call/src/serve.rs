//! A page with the web app's own call.js, and the native side of its calls.

use std::{net::SocketAddr, path::PathBuf, sync::Arc};

use crate::{
    call::{Do, Handle, Input, Options, Output},
    feed::Feed,
    picture::{Seen, Shows},
    sound::{Devices, Sound},
};
use anyhow::{Context, Result, bail};
use axum::{
    Json, Router,
    extract::{
        Path, Query, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{StatusCode, header::CONTENT_TYPE},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use libwebrtc::peer_connection_factory::PeerConnectionFactory;
use serde_json::{Value, json};
use tokio::sync::{Mutex, broadcast, mpsc::UnboundedSender};

pub const HELP: &str =
    "serve [--port 8990] [--codec AV1|VP9|VP8|H264] [--processing] [--no-direct] [--look-up-names]
           [--stun stun:host:port]
  --devices          opens the REAL microphone and speaker. Without it: test tones.
  --webrtc-devices   the same, but libWebRTC opens them by itself. No relay.
  --real-screen <n>  the button Screen of this side shows the REAL screen number n.";

struct Server {
    input: UnboundedSender<Input>,
    output: broadcast::Sender<Message>,
    look: Arc<std::sync::Mutex<Value>>,
    sound: Sound,
    seen: Seen,
    screen: Shows,
    feed: Feed,
    /// Only one page at a time.
    page: Mutex<()>,
}

/// Until the program ends. `seen` can draw the pictures of the page.
pub async fn run(mut args: impl Iterator<Item = String>, seen: Seen) -> Result<()> {
    let mut options = Options { stun: vec![], codec: None, look_up_names: false, no_direct: false };
    let (mut port, mut devices, mut processing, mut screen) =
        (8990u16, Devices::Fake, false, Shows::Screen);
    while let Some(arg) = args.next() {
        let mut value = || args.next().with_context(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--port" => port = value()?.parse()?,
            "--codec" => options.codec = Some(value()?),
            "--stun" => options.stun.push(value()?),
            "--no-direct" => options.no_direct = true,
            "--look-up-names" => options.look_up_names = true,
            "--processing" => processing = true,
            "--devices" => (devices, processing) = (Devices::Card, true),
            "--webrtc-devices" => devices = Devices::WebRtc,
            "--real-screen" => screen = Shows::RealScreen(value()?.parse()?),
            _ => bail!("unknown: {arg}\n{HELP}"),
        }
    }
    let sound = Sound::new(devices, processing);
    let Handle { input, output: mut from_call, look } =
        crate::call::start(options, sound.clone(), seen.clone(), PeerConnectionFactory::default());
    let (output, _) = broadcast::channel(1024);
    let to_page = output.clone();
    tokio::spawn(async move {
        while let Some(it) = from_call.recv().await {
            let message = match it {
                Output::Signal(value) => Message::Text(value.to_string().into()),
                Output::Frame(bytes) => Message::Binary(bytes.into()),
            };
            to_page.send(message).ok();
        }
    });
    let server = Arc::new(Server {
        input,
        output,
        look,
        sound,
        seen,
        screen,
        feed: Feed::default(),
        page: Mutex::new(()),
    });
    let app = Router::new()
        .route("/", get(|| async { Html(include_str!("page.html")) }))
        .route("/web/{file}", get(web))
        .route("/ws", get(socket))
        .route("/look", get(look_at))
        .route("/do", post(act))
        .route("/feed", post(feed))
        .with_state(server);
    // Only this computer can open it.
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = tokio::net::TcpListener::bind(address).await?;
    println!("open http://{}", listener.local_addr()?);
    Ok(axum::serve(listener, app).await?)
}

/// The files of the product, as they are.
async fn web(Path(file): Path<String>) -> Response {
    let folder =
        PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../crates/loft-web/web"));
    if !["call.js", "relay-audio.js", "worklet.js", "video.js"].contains(&&*file) {
        return StatusCode::NOT_FOUND.into_response();
    }
    match std::fs::read(folder.join(file)) {
        Ok(text) => ([(CONTENT_TYPE, "text/javascript")], text).into_response(),
        Err(error) => (StatusCode::NOT_FOUND, error.to_string()).into_response(),
    }
}

async fn socket(State(server): State<Arc<Server>>, socket: WebSocketUpgrade) -> Response {
    socket.on_upgrade(move |socket| talk(server, socket))
}

async fn talk(server: Arc<Server>, mut socket: WebSocket) {
    let _only = server.page.lock().await;
    let mut output = server.output.subscribe();
    loop {
        tokio::select! {
            message = output.recv() => {
                let Ok(message) = message else { break };
                if socket.send(message).await.is_err() {
                    break;
                }
            }
            message = socket.recv() => {
                let input = match message {
                    Some(Ok(Message::Text(text))) => match serde_json::from_str(&text) {
                        Ok(value) => Input::Signal(value),
                        Err(_) => continue,
                    },
                    Some(Ok(Message::Binary(bytes))) => Input::Frame(bytes.to_vec()),
                    Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                    Some(Ok(_)) => continue,
                };
                server.input.send(input).ok();
            }
        }
    }
    // The real loft learns this from its own connection.
    server.input.send(Input::Do(Do::HangUp)).ok();
}

#[derive(serde::Deserialize)]
struct Act {
    what: String,
    #[serde(default)]
    on: bool,
}

async fn act(State(server): State<Arc<Server>>, Query(act): Query<Act>) -> StatusCode {
    let what = match (act.what.as_str(), act.on) {
        ("ring", _) => Do::Ring,
        ("answer", _) => Do::Answer,
        ("hangUp", _) => Do::HangUp,
        ("mute", on) => Do::Mute(on),
        ("camera", true) => Do::Show(Shows::Camera),
        ("screen", true) => Do::Show(server.screen),
        ("camera" | "screen", false) => Do::Show(Shows::None),
        ("restartIce", _) => Do::RestartIce,
        _ => return StatusCode::BAD_REQUEST,
    };
    server.input.send(Input::Do(what)).ok();
    StatusCode::NO_CONTENT
}

async fn feed(State(server): State<Arc<Server>>, offer: String) -> Result<String, String> {
    server.feed.connect(&offer).await.map_err(|error| format!("{error:#}"))
}

async fn look_at(State(server): State<Arc<Server>>) -> Json<Value> {
    let mut look = server.look.lock().expect("poisoned").clone();
    for (name, log) in [("sound", server.sound.log()), ("feed", server.feed.log())] {
        look[name] =
            json!({ "sent": log.sent, "heard": log.heard, "peaks": log.peaks, "steps": log.steps });
    }
    look["seen"] = server.seen.read(|it| {
        json!({
            "frames": it.frames, "width": it.size.0, "height": it.size.1, "kind": it.kind,
            "times": it.times,
        })
    });
    Json(look)
}
