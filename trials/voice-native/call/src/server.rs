//! The page and its signalling. Plain HTTP on this computer stands for the message channel of
//! the product. It proves nobody's identity, so it must not be used like this elsewhere.

use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
};

use anyhow::{Context, Result};
use axum::{
    Json, Router,
    extract::{Query, State as Shared},
    http::{StatusCode, header::CONTENT_TYPE},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use voice_call::{Call, impair::Impairment, webrtc};
use voice_engine::testing::Log;

use crate::Options;

struct App {
    options: Options,
    impairment: Impairment,
    log: Log,
    offered: Mutex<Option<webrtc::Offered>>,
    call: Mutex<Option<Call>>,
}

pub async fn run(http: SocketAddr, impairment: Impairment, options: Options) -> Result<()> {
    let app = Arc::new(App {
        options,
        impairment,
        log: Log::default(),
        offered: Mutex::default(),
        call: Mutex::default(),
    });
    let script = || async { ([(CONTENT_TYPE, "text/javascript")], include_str!("probe.js")) };
    let router = Router::new()
        .route("/", get(|| async { Html(include_str!("page.html")) }))
        .route("/probe.js", get(script))
        .route("/offer", post(offer))
        .route("/call", post(call))
        .route("/answer", post(answer))
        .route("/mute", post(mute))
        .route("/clear", post(async |Shared(app): Shared<Arc<App>>| app.log.clear()))
        .route(
            "/end",
            post(async |Shared(app): Shared<Arc<App>>| drop(app.call.lock().unwrap().take())),
        )
        .route("/log", get(log))
        .with_state(app);
    let listener = tokio::net::TcpListener::bind(http).await?;
    println!("page http://{}", listener.local_addr()?);
    axum::serve(listener, router).await?;
    Ok(())
}

struct Failed(anyhow::Error);

impl<E: Into<anyhow::Error>> From<E> for Failed {
    fn from(err: E) -> Self {
        Self(err.into())
    }
}

impl IntoResponse for Failed {
    fn into_response(self) -> Response {
        (StatusCode::INTERNAL_SERVER_ERROR, format!("{:#}", self.0)).into_response()
    }
}

/// The page calls.
async fn offer(Shared(app): Shared<Arc<App>>, offer: String) -> Result<String, Failed> {
    let sound = app.options.sound(&app.log)?;
    let (call, answer) = webrtc::answer(&offer, sound, app.impairment).await?;
    *app.call.lock().unwrap() = Some(call);
    Ok(answer)
}

/// The desktop calls: it makes the offer.
async fn call(Shared(app): Shared<Arc<App>>) -> Result<String, Failed> {
    let (offered, offer) = webrtc::offer(app.impairment).await?;
    *app.offered.lock().unwrap() = Some(offered);
    Ok(offer)
}

async fn answer(Shared(app): Shared<Arc<App>>, answer: String) -> Result<(), Failed> {
    let offered = app.offered.lock().unwrap().take().context("no offer")?;
    let call = offered.answered(&answer, app.options.sound(&app.log)?)?;
    *app.call.lock().unwrap() = Some(call);
    Ok(())
}

#[derive(Deserialize)]
struct Mute {
    on: bool,
}

async fn mute(Shared(app): Shared<Arc<App>>, Query(Mute { on }): Query<Mute>) {
    if let Some(call) = &*app.call.lock().unwrap() {
        call.audio().mute(on);
    }
}

async fn log(Shared(app): Shared<Arc<App>>) -> Json<Value> {
    let record = app.log.read();
    let call = app.call.lock().unwrap();
    let stats = call.as_ref().map(|call| call.audio().stats()).unwrap_or_default();
    Json(json!({
        "sent": record.sent,
        "heard": record.heard,
        "steps": record.levels.len(),
        "state": call.as_ref().map(|call| format!("{:?}", call.state())),
        "concealed": stats.concealed as f64 / stats.played.max(1) as f64,
        "buffered": stats.buffered_ms,
    }))
}
