//! Buffers that both the program and the graphics card can use.

use std::ptr::NonNull;

use anyhow::{Context, Result, ensure};
use libwebrtc::{native::yuv_helper, video_frame::BoxVideoBuffer};
use objc2_core_foundation::{CFBoolean, CFDictionary, CFNumber, CFRetained, CFType};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRowOfPlane,
    CVPixelBufferGetHeight, CVPixelBufferGetHeightOfPlane, CVPixelBufferGetPixelFormatType,
    CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferPool,
    CVPixelBufferUnlockBaseAddress, kCVPixelBufferHeightKey, kCVPixelBufferIOSurfacePropertiesKey,
    kCVPixelBufferMetalCompatibilityKey, kCVPixelBufferPixelFormatTypeKey, kCVPixelBufferWidthKey,
    kCVPixelFormatType_420YpCbCr8BiPlanarFullRange, kCVReturnSuccess,
};

use crate::Picture;

/// Keeps `middle` for colours, and moves 16 to 0 for light.
fn widen(plane: &mut [u8], from: i32, by: i32) {
    let to = if from == 16 { 0 } else { from };
    for it in plane {
        *it = (((i32::from(*it) - from) * by + 128 >> 8) + to).clamp(0, 255) as u8;
    }
}

/// Gives buffers out again after the graphics card has finished with them.
#[derive(Default)]
pub struct Buffers {
    pool: Option<(CFRetained<CVPixelBufferPool>, u32, u32)>,
    /// How many pictures needed no copy, and how many needed one.
    pub shared: u64,
    pub copied: u64,
}

// SAFETY: CoreVideo's pools and buffers may be used from any thread, and one owner uses this.
unsafe impl Send for Buffers {}

impl Buffers {
    pub fn picture(&mut self, buffer: &BoxVideoBuffer) -> Result<Picture> {
        if let Some(native) = buffer.as_native()
            && let Some(pointer) = NonNull::new(native.get_cv_pixel_buffer().cast())
        {
            // SAFETY: the bindings say that this is a CVPixelBuffer, alive as long as `buffer`.
            let decoded: CFRetained<CVPixelBuffer> = unsafe { CFRetained::retain(pointer) };
            if CVPixelBufferGetPixelFormatType(&decoded)
                == kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
                && CVPixelBufferGetWidth(&decoded) == buffer.width() as usize
                && CVPixelBufferGetHeight(&decoded) == buffer.height() as usize
            {
                self.shared += 1;
                return Ok(Picture::Surface(decoded));
            }
        }
        self.copied += 1;
        let converted;
        let from = match buffer.as_i420() {
            Some(from) => from,
            None => {
                converted = buffer.to_i420();
                &converted
            }
        };
        let (width, height) = (buffer.width(), buffer.height());
        let to = self.empty(width, height)?;
        let lock = CVPixelBufferLockFlags::empty();
        // SAFETY: the buffer is new, so nobody else uses it. The slices are its two planes, and
        // they are gone before it is unlocked.
        unsafe {
            ensure!(CVPixelBufferLockBaseAddress(&to, lock) == kCVReturnSuccess, "lock");
            let plane = |n| {
                let stride = CVPixelBufferGetBytesPerRowOfPlane(&to, n);
                let start = CVPixelBufferGetBaseAddressOfPlane(&to, n).cast::<u8>();
                let length = stride * CVPixelBufferGetHeightOfPlane(&to, n);
                (std::slice::from_raw_parts_mut(start, length), stride as u32)
            };
            let ((y, stride_y), (uv, stride_uv)) = (plane(0), plane(1));
            let (from_y, from_u, from_v) = from.data();
            let (a, b, c) = from.strides();
            yuv_helper::i420_to_nv12(
                from_y,
                a,
                from_u,
                b,
                from_v,
                c,
                y,
                stride_y,
                uv,
                stride_uv,
                width as i32,
                height as i32,
            );
            // Video uses 16 to 235, and the shader of GPUI expects 0 to 255. Without this, black
            // is grey.
            widen(y, 16, 255 * 256 / 219);
            widen(uv, 128, 255 * 256 / 224);
            CVPixelBufferUnlockBaseAddress(&to, lock);
        }
        Ok(Picture::Surface(to))
    }

    fn empty(&mut self, width: u32, height: u32) -> Result<CFRetained<CVPixelBuffer>> {
        if self.pool.as_ref().is_none_or(|(_, w, h)| (*w, *h) != (width, height)) {
            // SAFETY: constants of CoreVideo.
            let keys = unsafe {
                [
                    kCVPixelBufferIOSurfacePropertiesKey,
                    kCVPixelBufferMetalCompatibilityKey,
                    kCVPixelBufferPixelFormatTypeKey,
                    kCVPixelBufferWidthKey,
                    kCVPixelBufferHeightKey,
                ]
            };
            let nothing = CFDictionary::<CFType, CFType>::empty();
            let number = |it: u32| CFNumber::new_i64(it.into());
            let format = number(kCVPixelFormatType_420YpCbCr8BiPlanarFullRange);
            let values: [&CFType; 5] =
                [&nothing, CFBoolean::new(true), &format, &number(width), &number(height)];
            let how = CFDictionary::<_, CFType>::from_slices(&keys, &values);
            let mut pool = std::ptr::null_mut();
            // SAFETY: the dictionary has the types that CoreVideo wants, and `pool` is writable.
            let status = unsafe {
                CVPixelBufferPool::create(
                    None,
                    None,
                    Some(how.as_opaque()),
                    NonNull::from(&mut pool),
                )
            };
            ensure!(status == kCVReturnSuccess, "make a pool: {status}");
            let pool = NonNull::new(pool).context("no pool")?;
            // SAFETY: the call gave us this reference.
            self.pool = Some((unsafe { CFRetained::from_raw(pool) }, width, height));
        }
        let (pool, ..) = self.pool.as_ref().context("no pool")?;
        let mut buffer = std::ptr::null_mut();
        // SAFETY: `buffer` is writable.
        let status = unsafe {
            CVPixelBufferPool::create_pixel_buffer(None, pool, NonNull::from(&mut buffer))
        };
        ensure!(status == kCVReturnSuccess, "make a buffer: {status}");
        let buffer = NonNull::new(buffer).context("no buffer")?;
        // SAFETY: the call gave us this reference.
        Ok(unsafe { CFRetained::from_raw(buffer) })
    }
}
