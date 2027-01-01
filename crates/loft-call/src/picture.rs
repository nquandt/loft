//! What the other side shows. Only the newest picture counts: nobody wants to see an old one.

use std::sync::Arc;

use futures_util::StreamExt;
use libwebrtc::{
    video_frame::{BoxVideoFrame, VideoFormatType},
    video_stream::native::NativeVideoStream,
    video_track::RtcVideoTrack,
};
use tokio::task::AbortHandle;

/// One decoded picture.
pub struct Picture(BoxVideoFrame);

impl Picture {
    pub fn size(&self) -> (u32, u32) {
        (self.0.buffer.width(), self.0.buffer.height())
    }

    /// Blue, green, red and alpha for each dot, row by row.
    pub fn to_bgra(&self) -> Vec<u8> {
        let (width, height) = self.size();
        let mut dots = vec![0; width as usize * height as usize * 4];
        // libyuv names the bytes from the last to the first.
        let format = VideoFormatType::ARGB;
        self.0.buffer.to_argb(format, &mut dots, width * 4, width as i32, height as i32);
        dots
    }
}

pub(crate) type See = Arc<dyn Fn(Picture) + Send + Sync>;

/// Dropping it stops the pictures.
pub(crate) struct Watch(AbortHandle);

impl Watch {
    pub fn start(track: RtcVideoTrack, see: See) -> Self {
        // The stream keeps one picture and replaces it when a newer one comes.
        let mut stream = NativeVideoStream::new(track);
        let task = tokio::spawn(async move {
            while let Some(frame) = stream.next().await {
                see(Picture(frame));
            }
        });
        Self(task.abort_handle())
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.0.abort();
    }
}
