//! Decoded pictures in GPUI. On a Mac a picture becomes a `surface`: the graphics card reads it
//! where it lies. Everywhere else, `surface` draws nothing (this version of GPUI has no code for
//! it on Windows), so it becomes an image, which costs two more copies.

use std::{sync::Arc, time::Duration};

use anyhow::Result;
use gpui::{App, ImageFrame, IntoElement, ObjectFit, RenderImage, Styled, StyledImage, img};
use libwebrtc::video_frame::{BoxVideoBuffer, VideoFormatType};

#[cfg(target_os = "macos")]
pub mod mac;

#[derive(Clone)]
pub enum Picture {
    #[cfg(target_os = "macos")]
    Surface(objc2_core_foundation::CFRetained<objc2_core_video::CVPixelBuffer>),
    Image(Arc<RenderImage>),
}

impl Picture {
    /// For every system. One copy here, and one more into the texture of the window.
    pub fn image(buffer: &BoxVideoBuffer) -> Result<Self> {
        let (width, height) = (buffer.width(), buffer.height());
        let mut pixels = vec![0; (width * height * 4) as usize];
        // libyuv names the bytes from the last to the first: this is blue, green, red, alpha.
        let format = VideoFormatType::ARGB;
        buffer.to_argb(format, &mut pixels, width * 4, width as i32, height as i32);
        let frame = ImageFrame::from_bgra(width, height, pixels, Duration::ZERO)?;
        Ok(Self::Image(Arc::new(RenderImage::from_frames([frame]))))
    }

    pub fn draw(&self) -> gpui::AnyElement {
        match self {
            #[cfg(target_os = "macos")]
            Self::Surface(buffer) => gpui::surface(buffer.clone())
                .object_fit(ObjectFit::Contain)
                .size_full()
                .into_any_element(),
            Self::Image(image) => {
                img(image.clone()).object_fit(ObjectFit::Contain).size_full().into_any_element()
            }
        }
    }

    /// GPUI keeps the texture of an image until it is told. Without this, each picture stays.
    pub fn forget(self, cx: &mut App) {
        if let Self::Image(image) = self {
            cx.drop_image(image, None);
        }
    }
}
