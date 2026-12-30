//! Tries calls by hand and in `test/run.mjs`. Without `--devices` it uses fake sound and opens
//! neither the microphone nor the speaker.

mod server;

use std::time::Duration;

use anyhow::{Context, Result, bail};
use iroh::{Endpoint, EndpointId, endpoint::presets};
use tokio::time::sleep;
use voice_call::{Call, State, direct, impair::Impairment};
use voice_engine::{
    Audio, Outgoing, Settings, SoundCard,
    testing::{FakeDevices, Log, Signal},
};

const USAGE: &str = "\
voice serve [--http 127.0.0.1:8791] [--loss 0.05] [--jitter 40]   calls with a browser page
voice listen                                                      waits for `voice dial`
voice dial <id>                                                   calls another computer
Add --devices to use the real microphone and speaker.";

const ALPN: &[u8] = b"voice-trial";
/// The desktop sends 600 Hz and listens for 1000 Hz. The page does the opposite.
const TONES: (f32, f32) = (600.0, 1000.0);

struct Options(Vec<String>);

impl Options {
    fn value(&self, name: &str) -> Option<&str> {
        let at = self.0.iter().position(|arg| arg == name)?;
        self.0.get(at + 1).map(String::as_str)
    }

    fn sound(&self, log: &Log) -> Result<(Audio, Outgoing)> {
        if self.0.iter().any(|arg| arg == "--devices") {
            return Audio::start(SoundCard, Settings::default());
        }
        let mut devices = FakeDevices::new(Signal::Bursts(TONES.0), TONES.1);
        devices.log = log.clone();
        let settings = Settings {
            // It would take the tones for noise.
            noise_suppression: false,
            automatic_gain: false,
            first_sequence: 65_450,
            ..Default::default()
        };
        Audio::start(devices, settings)
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new(
            std::env::var("RUST_LOG").unwrap_or_else(|_| "warn,voice_call=info".into()),
        ))
        .init();
    let options = Options(std::env::args().skip(1).collect());
    match options.0.first().map(String::as_str) {
        Some("serve") => {
            let impairment = Impairment {
                loss: options.value("--loss").unwrap_or("0").parse()?,
                jitter: Duration::from_millis(options.value("--jitter").unwrap_or("0").parse()?),
            };
            let http = options.value("--http").unwrap_or("127.0.0.1:8791").parse()?;
            server::run(http, impairment, options).await
        }
        Some("listen") => {
            let endpoint = bind().await?;
            println!("On the other computer: voice dial {}", endpoint.id());
            loop {
                let incoming = endpoint.accept().await.context("endpoint closed")?;
                match incoming.await {
                    Ok(connection) => talk(connection, &options).await?,
                    Err(err) => println!("no connection: {err}"),
                }
            }
        }
        Some("dial") => {
            let id: EndpointId = options.0.get(1).context(USAGE)?.parse()?;
            let endpoint = bind().await?;
            let connection = endpoint.connect(id, ALPN).await?;
            talk(connection, &options).await?;
            endpoint.close().await;
            Ok(())
        }
        _ => bail!(USAGE),
    }
}

async fn bind() -> Result<Endpoint> {
    Ok(Endpoint::builder(presets::N0).alpns(vec![ALPN.to_vec()]).bind().await?)
}

/// Until Ctrl-C or until the other side is gone.
async fn talk(connection: iroh::endpoint::Connection, options: &Options) -> Result<()> {
    let sound = options.sound(&Log::default())?;
    let call = direct::start(connection.clone(), 0, sound, Impairment::default());
    let show = async {
        while call.state() != State::Ended {
            sleep(Duration::from_secs(1)).await;
            show(&call, &connection);
        }
    };
    tokio::select! {
        () = show => println!("the other side is gone"),
        _ = tokio::signal::ctrl_c() => connection.close(0u32.into(), b"bye"),
    }
    Ok(())
}

fn show(call: &Call, connection: &iroh::endpoint::Connection) {
    let paths = connection.paths();
    let path = paths.iter().find(|path| path.is_selected());
    let (levels, stats) = (call.audio().levels(), call.audio().stats());
    println!(
        "{:?} {} {:?}, microphone {:.3}, speaker {:.3}, buffer {} ms, made up {:.1} %",
        call.state(),
        path.as_ref().map_or("no path", |p| if p.is_relay() { "relay" } else { "direct" }),
        path.as_ref().map(|p| p.rtt()).unwrap_or_default(),
        levels.microphone,
        levels.speaker,
        stats.buffered_ms,
        100.0 * stats.concealed as f64 / stats.played.max(1) as f64,
    );
}
