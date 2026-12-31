//! `call serve`: calls without a window. `call codecs`: what libWebRTC can send and receive here.

use anyhow::Result;
use call::{picture::Seen, serve};
use libwebrtc::{
    MediaType, peer_connection_factory::PeerConnectionFactory, rtp_sender::VideoEncoderBackend,
};

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("codecs") => codecs(),
        Some("serve") => serve::run(args, Seen::default()).await,
        _ => {
            println!("call codecs\ncall {}", serve::HELP);
            Ok(())
        }
    }
}

fn codecs() -> Result<()> {
    let factory = PeerConnectionFactory::default();
    for (name, list) in [
        ("receive", factory.get_rtp_receiver_capabilities(MediaType::Video)),
        ("send", factory.get_rtp_sender_capabilities(MediaType::Video)),
    ] {
        for codec in list.codecs {
            println!("{name} {} {}", codec.mime_type, codec.sdp_fmtp_line.unwrap_or_default());
        }
    }
    for backend in [VideoEncoderBackend::Software, VideoEncoderBackend::VideoToolbox] {
        println!("{backend:?}: {:?}", factory.video_encoder_codecs(backend));
    }
    Ok(())
}
