//! One program with what loft has today (GPUI, iroh with ring, str0m with the cryptography of the
//! system) and libWebRTC with its BoringSSL. Each makes a real encrypted connection inside this
//! computer, all at the same time.

use std::{
    net::{Ipv4Addr, SocketAddr},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use iroh::{Endpoint, EndpointAddr, TransportAddr, endpoint::presets};
use libwebrtc::{
    data_channel::{DataChannelInit, DataChannelState},
    peer_connection::{AnswerOptions, OfferOptions},
    peer_connection_factory::{PeerConnectionFactory, RtcConfiguration},
};
// For its stubs in place of FFmpeg.
use call as _;
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, net::Receive};
use tokio::sync::mpsc;

const NAME: &[u8] = b"together/0";

async fn iroh() -> Result<()> {
    let (a, b) = (
        Endpoint::builder(presets::Minimal).bind().await?,
        Endpoint::builder(presets::Minimal).alpns(vec![NAME.to_vec()]).bind().await?,
    );
    let port = b.bound_sockets().iter().find(|it| it.is_ipv4()).context("no socket")?.port();
    let here = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let to = EndpointAddr::from_parts(b.id(), [TransportAddr::Ip(here)]);
    let answer = tokio::spawn(async move {
        let connection = b.accept().await.context("closed")?.await?;
        let mut stream = connection.accept_uni().await?;
        let text = stream.read_to_end(100).await?;
        anyhow::Ok((text, b))
    });
    let connection = a.connect(to, NAME).await?;
    let mut stream = connection.open_uni().await?;
    stream.write_all(b"hello").await?;
    stream.finish()?;
    ensure!(answer.await??.0 == b"hello");
    Ok(())
}

/// Two sides in memory: DTLS and a message over a data channel.
fn str0m() -> Result<()> {
    let start = Instant::now();
    let mut sides = [Rtc::new(start), Rtc::new(start)];
    let addresses = [1, 2].map(|n| SocketAddr::from((Ipv4Addr::new(10, 0, 0, n), 1000)));
    for (side, address) in sides.iter_mut().zip(addresses) {
        side.add_local_candidate(Candidate::host(address, "udp")?);
    }
    let mut change = sides[0].sdp_api();
    let channel = change.add_channel("test".into());
    let (offer, pending) = change.apply().context("no offer")?;
    let answer = sides[1].sdp_api().accept_offer(offer)?;
    sides[0].sdp_api().accept_answer(pending, answer)?;
    let mut now = start;
    while now < start + Duration::from_secs(20) {
        for n in [0, 1] {
            sides[n].handle_input(Input::Timeout(now))?;
            loop {
                match sides[n].poll_output()? {
                    Output::Timeout(_) => break,
                    Output::Transmit(it) => {
                        let input =
                            Receive::new(it.proto, it.source, it.destination, &it.contents)?;
                        sides[1 - n].handle_input(Input::Receive(now, input))?;
                    }
                    Output::Event(Event::ChannelOpen(..)) if n == 0 => {
                        sides[0].channel(channel).context("no channel")?.write(false, b"hello")?;
                    }
                    Output::Event(Event::ChannelData(it)) if n == 1 => {
                        ensure!(it.data == b"hello");
                        return Ok(());
                    }
                    Output::Event(Event::IceConnectionStateChange(
                        IceConnectionState::Disconnected,
                    )) => anyhow::bail!("disconnected"),
                    Output::Event(_) => {}
                }
            }
        }
        now += Duration::from_millis(5);
    }
    anyhow::bail!("no message in 20 s of its time")
}

async fn webrtc() -> Result<()> {
    let factory = PeerConnectionFactory::default();
    let a = factory.create_peer_connection(RtcConfiguration::default())?;
    let b = factory.create_peer_connection(RtcConfiguration::default())?;
    let (to_b, mut for_b) = mpsc::unbounded_channel();
    let (to_a, mut for_a) = mpsc::unbounded_channel();
    a.on_ice_candidate(Some(Box::new(move |it| drop(to_b.send(it)))));
    b.on_ice_candidate(Some(Box::new(move |it| drop(to_a.send(it)))));
    let (got, mut came) = mpsc::unbounded_channel();
    b.on_data_channel(Some(Box::new(move |channel| {
        let got = got.clone();
        let keep = channel.clone();
        channel.on_message(Some(Box::new(move |it| {
            let _keep = &keep;
            got.send(it.data.to_vec()).ok();
        })));
    })));
    let channel = a.create_data_channel("test", DataChannelInit::default())?;
    let offer = a.create_offer(OfferOptions::default()).await?;
    a.set_local_description(offer.clone()).await?;
    b.set_remote_description(offer).await?;
    let answer = b.create_answer(AnswerOptions::default()).await?;
    b.set_local_description(answer.clone()).await?;
    a.set_remote_description(answer).await?;
    let mut sent = false;
    loop {
        tokio::select! {
            Some(it) = for_b.recv() => b.add_ice_candidate(it).await?,
            Some(it) = for_a.recv() => a.add_ice_candidate(it).await?,
            Some(it) = came.recv() => {
                ensure!(it == b"hello");
                a.close();
                b.close();
                return Ok(());
            }
            () = tokio::time::sleep(Duration::from_millis(20)) => {
                if !sent && channel.state() == DataChannelState::Open {
                    channel.send(b"hello", true)?;
                    sent = true;
                }
            }
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    if std::env::args().nth(1).as_deref() == Some("window") {
        // Only so that the linker keeps GPUI.
        gpui_platform::application().run(|cx: &mut gpui::App| cx.quit());
    }
    let limit = Duration::from_secs(20);
    for turn in 1..=20 {
        let (a, b, c) = tokio::join!(
            tokio::time::timeout(limit, iroh()),
            tokio::task::spawn_blocking(str0m),
            tokio::time::timeout(limit, webrtc()),
        );
        a?.context("iroh")?;
        b?.context("str0m")?;
        c?.context("libWebRTC")?;
        if turn % 10 == 0 {
            println!("{turn} times: iroh, str0m and libWebRTC connected at the same time");
        }
    }
    Ok(())
}
